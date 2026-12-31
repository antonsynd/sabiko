//! Structural and type well-formedness checks for MIR.
//!
//! The validator runs after lowering and after every transformation. It never panics on
//! malformed input: every violation becomes a message, so a bug in a pass is reported as
//! a complete list rather than the first symptom. The driver turns a non-empty list into
//! an internal compiler error.

use sabiko_resolve::{Builtin, PrimTy};
use sabiko_types::{is_printable, ConstValue, Mutability, Ty, TypeckResults};

use crate::{
    AggregateKind, BasicBlock, BinOp, Body, CleanupDrop, CleanupScope, LocalKind, Operand, Place,
    PlaceElem, Rvalue, Statement, StatementKind, SubsliceKind, Terminator, TerminatorKind,
};

/// Checks one body, returning every violation found.
pub fn validate_body(body: &Body, typeck: &TypeckResults) -> Result<(), Vec<String>> {
    let mut v = Validator {
        body,
        typeck,
        errors: Vec::new(),
    };
    v.run();
    if v.errors.is_empty() {
        Ok(())
    } else {
        Err(v.errors)
    }
}

/// Checks every body; each message is prefixed with the body's name.
#[must_use]
pub fn validate_all(bodies: &[Body], typeck: &TypeckResults) -> Vec<String> {
    bodies
        .iter()
        .flat_map(|body| {
            validate_body(body, typeck)
                .err()
                .unwrap_or_default()
                .into_iter()
                .map(move |m| format!("{}: {m}", body.name))
        })
        .collect()
}

/// The operands of an uninhabited type left in `bodies`, each message prefixed with the
/// body's name. None may remain once [`crate::simplify::cut_uninhabited_reads`] ran: code
/// generation has no value to load for one (decision 103). Not part of [`validate_all`],
/// since MIR before that pass reaches such reads (the arm of a match on a `!` payload).
#[must_use]
pub fn uninhabited_operands(bodies: &[Body]) -> Vec<String> {
    let mut errors = Vec::new();
    for body in bodies {
        for (bb, data) in body.blocks.iter().enumerate() {
            let statements = data.statements.iter().filter_map(|s| match &s.kind {
                StatementKind::Assign(_, rvalue) => Some(rvalue.operands()),
                _ => None,
            });
            let terminator = match &data.terminator().kind {
                TerminatorKind::Call { args, .. } => args.iter().collect(),
                TerminatorKind::SwitchInt { discr, .. } => vec![discr],
                _ => Vec::new(),
            };
            for op in statements.chain(std::iter::once(terminator)).flatten() {
                let ty = op.ty(body);
                if ty.is_uninhabited() {
                    errors.push(format!(
                        "{}: bb{bb}: operand {op:?} of uninhabited type {ty:?} reaches code \
                         generation",
                        body.name
                    ));
                }
            }
        }
    }
    errors
}

/// Whether a value of type `from` may be written where `to` is expected: the same type, a
/// diverging value, a `&mut T` weakened to `&T`, or an error type on either side.
fn compatible(from: &Ty, to: &Ty) -> bool {
    match (from, to) {
        _ if from == to => true,
        (Ty::Never | Ty::Error, _) | (_, Ty::Error) => true,
        (Ty::Ref(Mutability::Mut, a), Ty::Ref(Mutability::Not, b)) => a == b,
        // A tuple aggregate's elements were coerced one by one (`(&mut a,)` built as an
        // `(&A,)`), and a diverging element leaves a `!` operand in dead code.
        (Ty::Tuple(a), Ty::Tuple(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| compatible(x, y))
        }
        (Ty::Array(a, n), Ty::Array(b, m)) => n == m && compatible(a, b),
        _ => false,
    }
}

fn constant_matches(value: &ConstValue, ty: &Ty) -> bool {
    match (value, ty) {
        (ConstValue::Int(_), Ty::Prim(p)) => p.is_signed_int(),
        (ConstValue::Uint(_), Ty::Prim(p)) => p.is_unsigned_int(),
        (ConstValue::Float(_), Ty::Prim(p)) => p.is_float(),
        (_, Ty::Error)
        | (ConstValue::Unevaluated(..), _)
        | (ConstValue::Bool(_), Ty::Prim(PrimTy::Bool))
        | (ConstValue::Char(_), Ty::Prim(PrimTy::Char))
        | (ConstValue::Unit, Ty::Unit) => true,
        (ConstValue::Str(_), Ty::Ref(Mutability::Not, inner)) => **inner == Ty::Prim(PrimTy::Str),
        (ConstValue::Tuple(values), Ty::Tuple(tys)) => {
            values.len() == tys.len()
                && values
                    .iter()
                    .zip(tys.iter())
                    .all(|(value, ty)| constant_matches(value, ty))
        }
        (ConstValue::Array(values), Ty::Array(elem, n)) => {
            values.len() as u64 == *n && values.iter().all(|v| constant_matches(v, elem))
        }
        (ConstValue::Repeat(value, count), Ty::Array(elem, n)) => {
            count == n && constant_matches(value, elem)
        }
        _ => false,
    }
}

struct Validator<'a> {
    body: &'a Body,
    typeck: &'a TypeckResults,
    errors: Vec<String>,
}

impl Validator<'_> {
    fn err(&mut self, bb: BasicBlock, message: impl Into<String>) {
        self.errors.push(format!("bb{}: {}", bb.0, message.into()));
    }

    fn run(&mut self) {
        if self.body.blocks.is_empty() {
            self.errors.push("body has no blocks".to_owned());
        }
        if self.body.arg_count >= self.body.locals.len() {
            self.errors.push(format!(
                "{} locals cannot hold the return place and {} arguments",
                self.body.locals.len(),
                self.body.arg_count
            ));
        }
        // An instance's types are concrete (decisions 82 and 125): code generation could
        // not name another.
        let generic = self.body.instance.is_empty();
        for (i, decl) in self.body.locals.iter().enumerate() {
            if !generic && (decl.ty.has_param() || decl.ty.has_assoc()) {
                let ty = &decl.ty;
                self.errors
                    .push(format!("_{i} of an instance has the generic type {ty:?}"));
            }
        }
        for bb in self.body.block_ids() {
            let data = self.body.block(bb);
            for stmt in &data.statements {
                self.statement(bb, stmt);
            }
            match &data.terminator {
                Some(term) => self.terminator(bb, term),
                None => self.err(bb, "block has no terminator"),
            }
        }
        self.two_phase_borrows();
        self.cleanups();
    }

    /// What cleanup `i` drops: a place with drop glue, behind a `bool` flag if any, and
    /// behind the discriminants of enums it is inside, if any.
    fn cleanup_drop(&mut self, i: usize, drop: &CleanupDrop) {
        let bb = BasicBlock::START;
        if let Some(ty) = self.place_ty(bb, &drop.place) {
            if !self.needs_drop(&ty) {
                self.errors.push(format!(
                    "cleanup c{i} drops {:?}, whose type {ty:?} has no drop glue",
                    drop.place
                ));
            }
        }
        // Each guard is an enum the dropped place is inside, paired with the discriminant
        // of the variant the place's next projection selects: a wrong pairing would skip
        // the drop when the value is there (a silent leak).
        for (enum_place, discr) in &drop.variants {
            let adt = match self.place_ty(bb, enum_place) {
                Some(Ty::Adt(def, _)) if self.typeck.items.adt(def).is_enum() => {
                    Some(self.typeck.items.adt(def))
                }
                _ => None,
            };
            let selected = (enum_place.local == drop.place.local
                && drop.place.projection.starts_with(&enum_place.projection))
            .then(|| drop.place.projection.get(enum_place.projection.len()))
            .flatten();
            let ok = match (adt, selected) {
                (Some(adt), Some(PlaceElem::Downcast(v))) => {
                    *v < adt.variants().len() && adt.variant(*v).discr == *discr
                }
                _ => false,
            };
            if !ok {
                self.errors.push(format!(
                    "cleanup c{i} drops {:?} if {enum_place:?} holds discriminant {discr}, \
                     which is not the variant of an enum the place is inside",
                    drop.place
                ));
            }
        }
        if let Some(flag) = drop.flag {
            let is_bool = self
                .body
                .locals
                .get(flag.index())
                .is_some_and(|d| d.ty.is_bool());
            if !is_bool {
                self.errors.push(format!(
                    "cleanup c{i} has a drop flag _{} that is not a bool",
                    flag.0
                ));
            }
        }
    }

    /// Cleanup scopes (decision 55): parents precede their children; every drop is of a
    /// place with drop glue, behind a `bool` flag if any; no block that returns is
    /// protected; and the reachable blocks a scope protects have a single entry, so code
    /// generation can make them one protected region.
    fn cleanups(&mut self) {
        let n = self.body.cleanups.len();
        for (i, cleanup) in self.body.cleanups.iter().enumerate() {
            if cleanup.parent.is_some_and(|p| p.index() >= i) {
                self.errors.push(format!(
                    "cleanup c{i} has a parent that does not precede it"
                ));
            }
            if cleanup.local.index() >= self.body.locals.len() {
                self.errors
                    .push(format!("cleanup c{i} protects a local that does not exist"));
            }
        }
        for i in 0..n {
            let drops = self.body.cleanups[i].drops.clone();
            for drop in &drops {
                self.cleanup_drop(i, drop);
            }
        }
        let mut chains: Vec<Vec<CleanupScope>> = Vec::with_capacity(self.body.blocks.len());
        for bb in self.body.block_ids() {
            let data = self.body.block(bb);
            let mut chain = Vec::new();
            let mut next = data.cleanup;
            while let Some(scope) = next {
                if scope.index() >= n || chain.contains(&scope) {
                    self.err(bb, format!("cleanup c{} does not exist or loops", scope.0));
                    break;
                }
                chain.push(scope);
                next = self.body.cleanups[scope.index()].parent;
            }
            if data.cleanup.is_some()
                && matches!(
                    data.terminator.as_ref().map(|t| &t.kind),
                    Some(TerminatorKind::Return)
                )
            {
                self.err(bb, "a block that returns is protected by a cleanup scope");
            }
            chains.push(chain);
        }
        // Single entry, over the reachable blocks.
        let reachable = reachable_blocks(self.body);
        let mut preds: Vec<Vec<BasicBlock>> = vec![Vec::new(); self.body.blocks.len()];
        for bb in self.body.block_ids() {
            if !reachable[bb.index()] {
                continue;
            }
            if let Some(term) = &self.body.block(bb).terminator {
                for succ in term.kind.successors() {
                    if succ.index() < preds.len() {
                        preds[succ.index()].push(bb);
                    }
                }
            }
        }
        for i in 0..n {
            let scope = CleanupScope(u32::try_from(i).expect("fewer than 2^32 cleanup scopes"));
            let inside = |bb: BasicBlock| chains[bb.index()].contains(&scope);
            let entries: Vec<BasicBlock> = self
                .body
                .block_ids()
                .filter(|&bb| reachable[bb.index()] && inside(bb))
                .filter(|&bb| {
                    bb == BasicBlock::START || preds[bb.index()].iter().any(|&p| !inside(p))
                })
                .collect();
            if entries.len() > 1 {
                let list: Vec<String> = entries.iter().map(|bb| format!("bb{}", bb.0)).collect();
                self.errors.push(format!(
                    "cleanup c{i} is entered from outside at {}",
                    list.join(", ")
                ));
            }
        }
    }

    /// A two-phase borrow is assigned to a temporary that nothing but one call reads
    /// (`move _t` among its arguments, or among a variant constructor's: its aggregate,
    /// #145): the borrow checker activates it at that use. Or nothing reads it: an operand
    /// evaluated after the borrow diverged, so the call or aggregate was never built
    /// (`s.Push(Panic(".."))`, #177), and the borrow is never activated (rustc's
    /// `TwoPhaseActivation::NotActivated`). The borrow checker's `operand_uses` counts the
    /// same uses (and also mentions, which MIR building never makes of such a temporary);
    /// keep the two in step.
    fn two_phase_borrows(&mut self) {
        fn moved_local(op: &Operand) -> Option<&Place> {
            match op {
                Operand::Move(p) if p.is_local() => Some(p),
                _ => None,
            }
        }
        let mut uses = vec![0usize; self.body.locals.len()];
        // Uses as `move _t` of a whole local by a call or a variant aggregate: the uses
        // that activate a two-phase borrow.
        let mut activating_uses = vec![0usize; self.body.locals.len()];
        let mut reservations = Vec::new();
        let count = |place: &Place, uses: &mut Vec<usize>| {
            if let Some(n) = uses.get_mut(place.local.index()) {
                *n += 1;
            }
        };
        for bb in self.body.block_ids() {
            let data = self.body.block(bb);
            for stmt in &data.statements {
                let StatementKind::Assign(dest, rvalue) = &stmt.kind else {
                    continue;
                };
                if let Rvalue::Ref(kind, _) = rvalue {
                    if kind.is_two_phase() {
                        reservations.push((bb, dest.clone()));
                    }
                }
                if let Rvalue::Aggregate(AggregateKind::Variant(..), ops) = rvalue {
                    for place in ops.iter().filter_map(moved_local) {
                        count(place, &mut activating_uses);
                    }
                }
                if !dest.is_local() {
                    count(dest, &mut uses);
                }
                for place in rvalue_places(rvalue) {
                    count(place, &mut uses);
                }
            }
            let Some(term) = &data.terminator else {
                continue;
            };
            match &term.kind {
                TerminatorKind::Call {
                    args, destination, ..
                } => {
                    for arg in args {
                        if let Some(place) = moved_local(arg) {
                            count(place, &mut activating_uses);
                        }
                        if let Some(p) = arg.place() {
                            count(p, &mut uses);
                        }
                    }
                    if !destination.is_local() {
                        count(destination, &mut uses);
                    }
                }
                TerminatorKind::SwitchInt { discr, .. } => {
                    if let Some(p) = discr.place() {
                        count(p, &mut uses);
                    }
                }
                TerminatorKind::Drop { place, .. } => count(place, &mut uses),
                TerminatorKind::Goto { .. }
                | TerminatorKind::FalseEdge { .. }
                | TerminatorKind::Return
                | TerminatorKind::Unreachable => {}
            }
        }
        for (bb, dest) in reservations {
            let local = dest.local.index();
            let is_temp = self
                .body
                .locals
                .get(local)
                .is_some_and(|d| d.kind == LocalKind::Temp);
            if !dest.is_local() || !is_temp {
                self.err(
                    bb,
                    format!("two-phase borrow into {dest:?}, not a temporary"),
                );
            } else if uses[local] > 1 || uses[local] != activating_uses[local] {
                self.err(
                    bb,
                    format!(
                        "two-phase borrow into _{local}, which is used {} times, {} of them moved into a call or a variant",
                        uses[local], activating_uses[local]
                    ),
                );
            }
        }
    }

    fn check_target(&mut self, bb: BasicBlock, target: BasicBlock) {
        if target.index() >= self.body.blocks.len() {
            self.err(bb, format!("successor bb{} does not exist", target.0));
        }
    }

    /// The type of a place, or `None` after reporting a malformed projection.
    #[allow(clippy::too_many_lines)]
    fn place_ty(&mut self, bb: BasicBlock, place: &Place) -> Option<Ty> {
        let Some(decl) = self.body.locals.get(place.local.index()) else {
            self.err(bb, format!("local _{} does not exist", place.local.0));
            return None;
        };
        let mut ty = decl.ty.clone();
        let mut variant: Option<usize> = None;
        for elem in &place.projection {
            let downcast = variant.take();
            ty = match (elem, ty) {
                (PlaceElem::Downcast(index), Ty::Adt(def, args)) => {
                    let adt = self.typeck.items.adt(def);
                    if *index >= adt.variants().len() {
                        self.err(
                            bb,
                            format!(
                                "downcast to variant {index} of `{}`, which has {}",
                                adt.name,
                                adt.variants().len()
                            ),
                        );
                        return None;
                    }
                    variant = Some(*index);
                    Ty::Adt(def, args)
                }
                (PlaceElem::Downcast(_), other) => {
                    self.err(bb, format!("downcast of non-enum type {other:?}"));
                    return None;
                }
                (PlaceElem::Field(..), Ty::Adt(def, _))
                    if self.typeck.items.adt(def).is_enum() && downcast.is_none() =>
                {
                    self.err(bb, "field of an enum without a downcast to a variant");
                    return None;
                }
                (PlaceElem::Deref, Ty::Ref(_, inner)) => *inner,
                (PlaceElem::Deref, other) => {
                    self.err(bb, format!("deref of non-reference type {other:?}"));
                    return None;
                }
                (PlaceElem::Field(index, field_ty), Ty::Adt(def, args)) => {
                    let adt = self.typeck.items.adt(def);
                    let fields = match downcast {
                        Some(v) => &adt.variant(v).fields,
                        None => &adt.fields,
                    };
                    match fields.get(*index).map(|f| adt.field_ty(&f.ty, &args)) {
                        Some(f) if f == *field_ty => field_ty.clone(),
                        Some(f) => {
                            self.err(
                                bb,
                                format!(
                                    "field {index} of `{}` has type {f:?}, projection says {field_ty:?}",
                                    adt.name
                                ),
                            );
                            return None;
                        }
                        None => {
                            self.err(
                                bb,
                                format!("field index {index} out of range for `{}`", adt.name),
                            );
                            return None;
                        }
                    }
                }
                (PlaceElem::Field(index, field_ty), Ty::Tuple(elems)) => match elems.get(*index) {
                    Some(t) if t == field_ty => field_ty.clone(),
                    Some(t) => {
                        self.err(
                            bb,
                            format!(
                                "element {index} of a tuple has type {t:?}, projection says {field_ty:?}"
                            ),
                        );
                        return None;
                    }
                    None => {
                        self.err(
                            bb,
                            format!(
                                "element index {index} out of range for a tuple of {}",
                                elems.len()
                            ),
                        );
                        return None;
                    }
                },
                (PlaceElem::Field(index, _), other) => {
                    self.err(bb, format!("field {index} of non-struct type {other:?}"));
                    return None;
                }
                (PlaceElem::Index(local), Ty::Array(elem, _) | Ty::Slice(elem)) => {
                    match self.body.locals.get(local.index()) {
                        Some(d) if d.ty == Ty::Prim(PrimTy::Usize) => {}
                        Some(d) => {
                            self.err(bb, format!("index local _{} has type {:?}", local.0, d.ty));
                        }
                        None => {
                            self.err(bb, format!("index local _{} does not exist", local.0));
                            return None;
                        }
                    }
                    *elem
                }
                (PlaceElem::Index(_), other) => {
                    self.err(bb, format!("index of non-array type {other:?}"));
                    return None;
                }
                (PlaceElem::ConstantIndex { .. } | PlaceElem::Subslice { .. }, base) => {
                    if !is_valid_slice_projection(elem, &base) {
                        self.err(bb, format!("projection {elem:?} of type {base:?}"));
                        return None;
                    }
                    elem.in_sequence(&base)?
                }
            };
        }
        Some(ty)
    }

    /// Whether values of `ty` are copied where the body's bounds hold (decision 86).
    fn is_copy(&self, ty: &Ty) -> bool {
        let env = self.typeck.items.param_env(self.body.def);
        self.typeck.items.is_copy_in(ty, env)
    }

    /// Whether a value of `ty` may have drop glue where the body's bounds hold.
    fn needs_drop(&self, ty: &Ty) -> bool {
        let env = self.typeck.items.param_env(self.body.def);
        self.typeck.items.needs_drop_in(ty, env)
    }

    fn operand_ty(&mut self, bb: BasicBlock, operand: &Operand) -> Option<Ty> {
        match operand {
            Operand::Copy(place) => {
                let ty = self.place_ty(bb, place)?;
                if !self.is_copy(&ty) {
                    self.err(bb, format!("copy of non-Copy type {ty:?}"));
                }
                Some(ty)
            }
            Operand::Move(place) => {
                let ty = self.place_ty(bb, place)?;
                if self.is_copy(&ty) {
                    self.err(bb, format!("move of Copy type {ty:?}"));
                }
                Some(ty)
            }
            Operand::Constant(c) => {
                if !constant_matches(&c.value, &c.ty) {
                    self.err(
                        bb,
                        format!("constant {:?} does not match its type {:?}", c.value, c.ty),
                    );
                }
                Some(c.ty.clone())
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn rvalue_ty(&mut self, bb: BasicBlock, rvalue: &Rvalue) -> Option<Ty> {
        match rvalue {
            Rvalue::Use(op) | Rvalue::UnaryOp(_, op) => self.operand_ty(bb, op),
            Rvalue::Ref(kind, place) => {
                let ty = self.place_ty(bb, place)?;
                Some(Ty::Ref(kind.mutability(), Box::new(ty)))
            }
            Rvalue::BinaryOp(op, lhs, rhs) => {
                if matches!(op, BinOp::And | BinOp::Or) {
                    self.err(bb, format!("{op:?} must be lowered to a branch"));
                }
                let lhs = self.operand_ty(bb, lhs);
                let rhs = self.operand_ty(bb, rhs);
                if op.is_comparison() {
                    // A comparison of references compares the referents: MIR building
                    // dereferences the operands, so a reference here would compare
                    // addresses.
                    // A `&str` is the one reference compared as itself (#10): `str` is unsized.
                    let is_ref = |t: &Option<Ty>| matches!(t, Some(Ty::Ref(_, inner)) if **inner != Ty::Prim(PrimTy::Str));
                    let diverges = |t: &Option<Ty>| matches!(t, Some(Ty::Never | Ty::Error));
                    if (is_ref(&lhs) || is_ref(&rhs)) && !(diverges(&lhs) || diverges(&rhs)) {
                        self.err(bb, format!("{op:?} of reference operands {lhs:?}, {rhs:?}"));
                    }
                    Some(Ty::BOOL)
                } else {
                    lhs
                }
            }
            Rvalue::Cast(op, ty) => {
                self.operand_ty(bb, op);
                Some(ty.clone())
            }
            Rvalue::Aggregate(AggregateKind::Tuple, operands) => {
                if operands.is_empty() {
                    self.err(bb, "tuple aggregate without elements (`()` is a constant)");
                }
                let mut tys = Vec::with_capacity(operands.len());
                for op in operands {
                    tys.push(self.operand_ty(bb, op).unwrap_or(Ty::Error));
                }
                Some(Ty::Tuple(tys.into()))
            }
            Rvalue::Aggregate(AggregateKind::Adt(def, args), operands) => {
                let adt = self.typeck.items.adt(*def);
                if operands.len() != adt.fields.len() {
                    self.err(
                        bb,
                        format!(
                            "aggregate of `{}` has {} operands for {} fields",
                            adt.name,
                            operands.len(),
                            adt.fields.len()
                        ),
                    );
                }
                let field_tys: Vec<Ty> = adt
                    .fields
                    .iter()
                    .map(|f| adt.field_ty(&f.ty, args))
                    .collect();
                for (op, field_ty) in operands.iter().zip(&field_tys) {
                    if let Some(ty) = self.operand_ty(bb, op) {
                        if !compatible(&ty, field_ty) {
                            self.err(
                                bb,
                                format!(
                                    "aggregate field of type {field_ty:?} initialised with {ty:?}"
                                ),
                            );
                        }
                    }
                }
                Some(Ty::Adt(*def, args.types.clone()))
            }
            Rvalue::Aggregate(AggregateKind::Variant(def, index, args), operands) => {
                let adt = self.typeck.items.adt(*def);
                let Some(v) = adt.variants().get(*index) else {
                    self.err(
                        bb,
                        format!("aggregate of variant {index} of `{}`", adt.name),
                    );
                    return None;
                };
                let field_tys: Vec<Ty> =
                    v.fields.iter().map(|f| adt.field_ty(&f.ty, args)).collect();
                if operands.len() != field_tys.len() {
                    self.err(
                        bb,
                        format!(
                            "aggregate of `{}::{}` has {} operands for {} fields",
                            adt.name,
                            v.name,
                            operands.len(),
                            field_tys.len()
                        ),
                    );
                }
                for (op, field_ty) in operands.iter().zip(&field_tys) {
                    if let Some(ty) = self.operand_ty(bb, op) {
                        if !compatible(&ty, field_ty) {
                            self.err(
                                bb,
                                format!(
                                    "aggregate field of type {field_ty:?} initialised with {ty:?}"
                                ),
                            );
                        }
                    }
                }
                Some(Ty::Adt(*def, args.types.clone()))
            }
            Rvalue::Discriminant(place) => {
                let ty = self.place_ty(bb, place)?;
                if self.typeck.items.as_enum(&ty).is_none() {
                    self.err(bb, format!("discriminant of non-enum type {ty:?}"));
                }
                Some(Ty::Prim(sabiko_resolve::PrimTy::Isize))
            }
            Rvalue::Aggregate(AggregateKind::Array(elem), operands) => {
                for op in operands {
                    if let Some(ty) = self.operand_ty(bb, op) {
                        if !compatible(&ty, elem) {
                            self.err(
                                bb,
                                format!("array element of type {elem:?} initialised with {ty:?}"),
                            );
                        }
                    }
                }
                let n = u64::try_from(operands.len()).expect("fewer than 2^64 elements");
                Some(Ty::Array(Box::new(elem.clone()), n))
            }
            Rvalue::Repeat(op, n) => {
                let ty = self.operand_ty(bb, op)?;
                Some(Ty::Array(Box::new(ty), *n))
            }
            Rvalue::Len(place) => {
                let ty = self.place_ty(bb, place)?;
                if !matches!(
                    ty,
                    Ty::Array(..) | Ty::Slice(_) | Ty::Prim(PrimTy::Str) | Ty::Error
                ) {
                    self.err(bb, format!("length of non-array type {ty:?}"));
                }
                Some(Ty::Prim(PrimTy::Usize))
            }
            Rvalue::PointerCoercion(op, to) => {
                let from = self.operand_ty(bb, op)?;
                let ok = match (&from, to) {
                    (Ty::Never | Ty::Error, _) => true,
                    (Ty::Ref(mf, a), Ty::Ref(mt, b)) => {
                        let mutability_ok = mf.is_mut() || !mt.is_mut();
                        let shape_ok = match (&**a, &**b) {
                            (Ty::Array(ea, _), Ty::Slice(eb)) => ea == eb,
                            (Ty::Slice(ea), Ty::Slice(eb)) => ea == eb && mf != mt,
                            _ => false,
                        };
                        mutability_ok && shape_ok
                    }
                    _ => false,
                };
                if !ok {
                    self.err(bb, format!("pointer coercion of {from:?} to {to:?}"));
                }
                Some(to.clone())
            }
            Rvalue::Subslice(base, bounds) => {
                let ty = self.operand_ty(bb, base)?;
                let shape_ok = matches!(
                    &ty,
                    Ty::Ref(_, inner) if matches!(**inner, Ty::Slice(_) | Ty::Prim(PrimTy::Str))
                );
                if !shape_ok && !matches!(ty, Ty::Never | Ty::Error) {
                    self.err(bb, format!("sub-slice of {ty:?}"));
                }
                if bounds.inclusive && bounds.hi.is_none() {
                    self.err(bb, "inclusive sub-slice without an end");
                }
                for op in bounds.operands() {
                    let bound = self.operand_ty(bb, op);
                    if !matches!(
                        bound,
                        Some(Ty::Prim(PrimTy::Usize) | Ty::Never | Ty::Error) | None
                    ) {
                        self.err(bb, format!("sub-slice bound of type {bound:?}"));
                    }
                }
                Some(ty)
            }
        }
    }

    fn statement(&mut self, bb: BasicBlock, stmt: &Statement) {
        match &stmt.kind {
            StatementKind::Assign(place, rvalue) => {
                let place_ty = self.place_ty(bb, place);
                let rvalue_ty = self.rvalue_ty(bb, rvalue);
                if let (Some(p), Some(r)) = (place_ty, rvalue_ty) {
                    if !compatible(&r, &p) {
                        self.err(bb, format!("assignment of {r:?} to a place of type {p:?}"));
                    }
                }
            }
            StatementKind::StorageLive(local) | StatementKind::StorageDead(local) => {
                match self.body.locals.get(local.index()) {
                    Some(decl) if matches!(decl.kind, LocalKind::User | LocalKind::Temp) => {}
                    Some(decl) => self.err(
                        bb,
                        format!("storage marker on {:?} local _{}", decl.kind, local.0),
                    ),
                    None => self.err(bb, format!("local _{} does not exist", local.0)),
                }
            }
            StatementKind::PlaceMention(place) | StatementKind::FakeRead(_, place) => {
                self.place_ty(bb, place);
            }
            StatementKind::Nop => {}
        }
    }

    fn terminator(&mut self, bb: BasicBlock, term: &Terminator) {
        match &term.kind {
            TerminatorKind::Goto { target } => self.check_target(bb, *target),
            TerminatorKind::FalseEdge {
                real_target,
                imaginary_target,
            } => {
                self.check_target(bb, *real_target);
                self.check_target(bb, *imaginary_target);
            }
            TerminatorKind::SwitchInt {
                discr,
                targets,
                otherwise,
            } => {
                if let Some(ty) = self.operand_ty(bb, discr) {
                    if !(ty.is_bool() || ty.is_integer() || ty.is_error()) {
                        self.err(bb, format!("switchInt on non-integer type {ty:?}"));
                    }
                }
                for (_, target) in targets {
                    self.check_target(bb, *target);
                }
                self.check_target(bb, *otherwise);
            }
            TerminatorKind::Call {
                func,
                generic_args,
                args,
                destination,
                target,
                ..
            } => {
                if let Some(builtin @ (Builtin::Print | Builtin::PrintLine)) =
                    self.typeck.items.builtin(*func)
                {
                    self.print_call(bb, builtin, args, destination, *target);
                    return;
                }
                let items = &self.typeck.items;
                let sig = items.fn_sig(*func);
                if generic_args.len() != sig.generics.len() {
                    self.err(
                        bb,
                        format!(
                            "call passes {} generic arguments to a function taking {}",
                            generic_args.len(),
                            sig.generics.len()
                        ),
                    );
                    return;
                }
                let sig = items.sig_at(*func, generic_args, items.param_env(self.body.def));
                if sig.inputs.len() != args.len() {
                    self.err(
                        bb,
                        format!(
                            "call passes {} arguments to a function taking {}",
                            args.len(),
                            sig.inputs.len()
                        ),
                    );
                }
                for (arg, input) in args.iter().zip(&sig.inputs) {
                    if let Some(ty) = self.operand_ty(bb, arg) {
                        if !compatible(&ty, input) {
                            self.err(
                                bb,
                                format!("call argument of type {ty:?} where {input:?} is expected"),
                            );
                        }
                    }
                }
                if let Some(dest_ty) = self.place_ty(bb, destination) {
                    if !compatible(&sig.output, &dest_ty) {
                        self.err(
                            bb,
                            format!(
                                "call returning {:?} into a place of type {dest_ty:?}",
                                sig.output
                            ),
                        );
                    }
                }
                if let Some(target) = target {
                    self.check_target(bb, *target);
                }
            }
            TerminatorKind::Drop { place, target } => {
                if let Some(ty) = self.place_ty(bb, place) {
                    if !self.needs_drop(&ty) {
                        self.err(
                            bb,
                            format!("drop of a place of type {ty:?}, which has no drop glue"),
                        );
                    }
                }
                self.check_target(bb, *target);
            }
            TerminatorKind::Return | TerminatorKind::Unreachable => {}
        }
    }

    /// `Print`/`PrintLine`: overloaded over the printable types, so there is no signature
    /// to compare with; one printable argument, a `()` destination.
    fn print_call(
        &mut self,
        bb: BasicBlock,
        builtin: Builtin,
        args: &[Operand],
        destination: &Place,
        target: Option<BasicBlock>,
    ) {
        if args.len() != 1 {
            self.err(
                bb,
                format!(
                    "call passes {} arguments to `{}`, which takes 1",
                    args.len(),
                    builtin.name()
                ),
            );
        }
        for arg in args {
            if let Some(ty) = self.operand_ty(bb, arg) {
                if !(is_printable(&ty) || ty.is_error() || ty.is_uninhabited()) {
                    self.err(
                        bb,
                        format!(
                            "`{}` called with a non-printable argument of type {ty:?}",
                            builtin.name()
                        ),
                    );
                }
            }
        }
        if let Some(dest_ty) = self.place_ty(bb, destination) {
            if !compatible(&Ty::Unit, &dest_ty) {
                self.err(
                    bb,
                    format!(
                        "`{}` returning () into a place of type {dest_ty:?}",
                        builtin.name()
                    ),
                );
            }
        }
        if let Some(target) = target {
            self.check_target(bb, target);
        }
    }
}

/// Which blocks the start block reaches.
fn reachable_blocks(body: &Body) -> Vec<bool> {
    let mut reachable = vec![false; body.blocks.len()];
    let mut stack = vec![BasicBlock::START];
    while let Some(bb) = stack.pop() {
        if bb.index() >= reachable.len() || reachable[bb.index()] {
            continue;
        }
        reachable[bb.index()] = true;
        if let Some(term) = &body.block(bb).terminator {
            stack.extend(term.kind.successors());
        }
    }
    reachable
}

/// The places an rvalue reads or borrows.
fn rvalue_places(rvalue: &Rvalue) -> Vec<&Place> {
    match rvalue {
        Rvalue::Use(op)
        | Rvalue::UnaryOp(_, op)
        | Rvalue::Cast(op, _)
        | Rvalue::Repeat(op, _)
        | Rvalue::PointerCoercion(op, _) => op.place().into_iter().collect(),

        Rvalue::BinaryOp(_, l, r) => l.place().into_iter().chain(r.place()).collect(),
        Rvalue::Aggregate(_, ops) => ops.iter().filter_map(Operand::place).collect(),
        Rvalue::Subslice(..) => rvalue
            .operands()
            .into_iter()
            .filter_map(Operand::place)
            .collect(),
        Rvalue::Ref(_, place) | Rvalue::Discriminant(place) | Rvalue::Len(place) => vec![place],
    }
}

/// Whether a slice pattern's projection fits the type it applies to: an array's elements
/// are counted from the front and within its length, a slice's within the length the
/// pattern asks for.
fn is_valid_slice_projection(elem: &PlaceElem, base: &Ty) -> bool {
    match (elem, base) {
        (
            PlaceElem::ConstantIndex {
                offset,
                min_length,
                from_end: false,
            },
            Ty::Array(_, len),
        ) => min_length == len && offset < len,
        (
            PlaceElem::ConstantIndex {
                offset,
                min_length,
                from_end,
            },
            Ty::Slice(_),
        ) => {
            if *from_end {
                (1..=*min_length).contains(offset)
            } else {
                offset < min_length
            }
        }
        (PlaceElem::Subslice { from, to, kind }, Ty::Array(_, len)) => {
            *kind != SubsliceKind::Slice && from <= to && to <= len
        }
        (PlaceElem::Subslice { kind, .. }, Ty::Slice(_)) => *kind == SubsliceKind::Slice,
        _ => false,
    }
}

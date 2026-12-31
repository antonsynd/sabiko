//! Shims (decision 122): the bodies of trait methods that no source has, because rustc's
//! compiler or a `#[derive]` provides the implementation. [`crate::mono`] asks for one when
//! a call reaches such a method at concrete types, and treats it as any other instance from
//! then on: its own calls are resolved and followed, drop elaboration decides what a panic
//! in it drops, and code generation emits it. A shim exists only where the type checker
//! found the implementation (`ItemTypes::implements`), so none is made for a type that
//! rustc has no implementation for.
//!
//! `Clone`: a struct, enum, tuple or array is cloned field by field (element by element) in
//! declaration order, each through its own `clone`. A clone
//! made before one that panics is dropped, as in rustc: a struct's, variant's and tuple's
//! last first (they are temporaries of one expression), an array's first to last (the
//! part made so far is dropped as a slice). A `clone` that runs no code of the program
//! ([`Shims::clone_copies`]) is a copy of the value and calls nothing.
//!
//! The comparison traits (decision 131): a struct, enum or tuple is compared field by field
//! up to the first that decides ([`Builder::compare_value`]). A derive writes `eq`,
//! `partial_cmp` and `cmp`; the others are the trait's provided methods. A tuple has all
//! eight of its own for the comparison with its own type.
//!
//! [`Builder`] holds what every shim needs: temporaries, calls, cleanup scopes.

use std::cell::RefCell;

use sabiko_diagnostics::{Diagnostic, DiagnosticSink, ErrorCode};
use sabiko_resolve::{CoreItem, DefId, LangItem, PrimTy, ResolveResults};
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_span::Span;
use sabiko_types::traits::BuiltinTrait;
use sabiko_types::{AdtDef, ConstValue, FieldDef, Mutability, Ty, TypeckResults};

use crate::{
    AggregateKind, BasicBlock, BasicBlockData, BinOp, Body, BorrowKind, CleanupData, CleanupScope,
    Constant, Local, LocalDecl, LocalKind, Operand, Place, Rvalue, Statement, StatementKind,
    Terminator, TerminatorKind,
};

/// The most elements an array may have for a shim to clone them one by one: the shim calls
/// each element's `clone` in turn rather than in a loop, so that each clone made is a value
/// drop elaboration tracks.
/// TODO(#288): a loop, which needs a cleanup that drops the first `n` elements.
pub const MAX_ARRAY_ELEMENTS: u64 = 32;

/// A trait method shims implement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShimKind {
    /// `Clone::clone`.
    Clone,
    /// A method of a comparison trait.
    Compare(Comparison),
}

/// A method of the comparison traits, by how the fields decide its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Comparison {
    /// `eq` (`ne`): each field by the same method, up to the first that is false (true).
    Equality { ne: bool },
    /// `lt`, `le`, `gt` or `ge`, the operator: the last field by the same method, each
    /// before it by `partial_cmp` up to the first that is not `Some(Equal)`, which decides.
    Order(BinOp),
    /// `partial_cmp`: each field by it, up to the first that is not `Some(Equal)`.
    PartialCmp,
    /// `cmp`: each field by it, up to the first that is not `Equal`.
    Cmp,
}

impl Comparison {
    fn of(method: &str) -> Option<Self> {
        Some(match method {
            "eq" => Self::Equality { ne: false },
            "ne" => Self::Equality { ne: true },
            "partial_cmp" => Self::PartialCmp,
            "cmp" => Self::Cmp,
            _ => Self::Order(crate::comparison_calls::operator(method)?),
        })
    }
}

/// Decides which calls need a shim, and builds the shims.
#[derive(Debug)]
pub struct Shims<'a> {
    pub(crate) resolve: &'a ResolveResults,
    typeck: &'a TypeckResults,
    /// What [`Shims::clone_copies`] found for each struct and enum: without it, a type
    /// that uses another at two fields would be walked twice for each.
    clone_copies: RefCell<HashMap<Ty, bool>>,
}

impl<'a> Shims<'a> {
    #[must_use]
    pub fn new(resolve: &'a ResolveResults, typeck: &'a TypeckResults) -> Self {
        Self {
            resolve,
            typeck,
            clone_copies: RefCell::default(),
        }
    }

    /// What a call of `func` at the generic arguments `args` needs a shim for: a method of the
    /// built-in or derived impl, where selection finds that one. A block of the program may
    /// be for a tuple too (`impl PartialEq<M> for (i32,)`), whose `ne` is the trait's
    /// provided one, as that of a derived `PartialEq` is.
    fn kind(&self, func: DefId, args: &[Ty]) -> Option<ShimKind> {
        if self.resolve.is_lang_method(func, LangItem::Clone) {
            return Some(ShimKind::Clone);
        }
        let method = self.resolve.def(func);
        let items = &self.typeck.items;
        let tr = method.parent?;
        if !items.builtin_trait(tr)?.is_comparison() {
            return None;
        }
        let comparison = Comparison::of(&method.name)?;
        let (ty, trait_args) = args.split_first()?;
        let own = match ty {
            Ty::Tuple(_) => true,
            Ty::Adt(..) => matches!(
                comparison,
                Comparison::Equality { ne: false } | Comparison::PartialCmp | Comparison::Cmp
            ),
            _ => false,
        };
        (own && items.selects_builtin(ty, tr, trait_args)).then_some(ShimKind::Compare(comparison))
    }

    /// Whether `func` at the generic arguments `args`, which a call names after its trait's
    /// `impl` blocks were consulted (`ItemTypes::resolve_trait_call`), is a method only a
    /// shim implements.
    #[must_use]
    pub fn is_shim(&self, func: DefId, args: &[Ty]) -> bool {
        self.kind(func, args).is_some()
    }

    /// Whether the built-in or derived `clone` of the concrete type `ty` gives a copy of
    /// the value and runs none of the program's code: `ty` is `Copy`, and so is each
    /// `clone` it calls. A hand-written `clone` of a `Copy` type may do anything, so a
    /// tuple, an array, or a derive that clones field by field holding such a type calls
    /// it, as in rustc.
    #[must_use]
    pub fn clone_copies(&self, ty: &Ty) -> bool {
        let items = &self.typeck.items;
        // The same impl the type checker selects; `None` is a hand-written one.
        let built_in = items
            .lang_item(LangItem::Clone)
            .and_then(|clone| items.builtin_goals(ty, clone, &[]));
        let Some(nested) = built_in else {
            return false;
        };
        // What the impl of a type of the language needs is what its `clone` clones; a
        // derive needs its type arguments, and clones the fields.
        let Ty::Adt(def, args) = ty else {
            return nested.iter().all(|goal| self.clone_copies(&goal.ty));
        };
        let adt = items.adt(*def);
        if !items.is_copy(ty) {
            return false;
        }
        if adt.derives.clone_copies() {
            return true;
        }
        if let Some(&known) = self.clone_copies.borrow().get(ty) {
            return known;
        }
        let copies = adt
            .all_field_tys()
            .all(|t| self.clone_copies(&adt.field_ty(t, args)));
        self.clone_copies.borrow_mut().insert(ty.clone(), copies);
        copies
    }

    /// Where the code of the method of `tr` for `ty` is: a `#[track_caller]` method of a
    /// field it calls reports this place when it panics. A derived one is at the trait's
    /// name in the derive, as in rustc, so that of `Option` and `Result` is in the prelude.
    /// Tuples and arrays have no source: rustc reports a place in its `core`, and Sabiko one
    /// in its own, the derive of `Option`; and so for the `eq` of an enum, whose fields rustc
    /// compares through references, by `core`'s `eq` for those. Never the call: one shim
    /// serves every call of it, and the first may be in a function that never runs.
    fn location(&self, tr: BuiltinTrait, ty: &Ty) -> Span {
        let derive = |def| self.typeck.items.adt(def).derives.span(tr);
        let own = match ty {
            Ty::Adt(def, _)
                if tr != BuiltinTrait::PartialEq || !self.typeck.items.adt(*def).is_enum() =>
            {
                derive(*def)
            }
            _ => None,
        };
        own.or_else(|| self.resolve.core_item(CoreItem::Option).and_then(derive))
            .unwrap_or_else(Span::dummy)
    }

    /// The body of the trait method `func` ([`Shims::is_shim`]) at the concrete generic
    /// arguments `args`, first called at `call`, where an error in it is reported. `None`
    /// when it cannot be built, which is reported.
    pub fn build(
        &self,
        func: DefId,
        args: &[Ty],
        call: Span,
        sink: &mut DiagnosticSink,
    ) -> Option<Body> {
        let kind = self.kind(func, args)?;
        let tr = self.resolve.def(func).parent?;
        let span = self.location(self.typeck.items.builtin_trait(tr)?, &args[0]);
        let mut b = Builder::new(self, func, args, span, call);
        match kind {
            ShimKind::Clone => b.clone_value(&args[0], call, sink)?,
            ShimKind::Compare(comparison) => b.compare_value(comparison, &args[0]),
        }
        Some(b.body)
    }
}

/// A field (element) of the value behind a shim's receiver.
struct Field {
    place: Place,
    ty: Ty,
}

/// A field (element) of the two values a comparison's shim compares.
struct FieldPair {
    places: [Place; 2],
    ty: Ty,
}

/// A shim under construction.
struct Builder<'a> {
    shims: &'a Shims<'a>,
    body: Body,
    current: BasicBlock,
    /// The innermost open cleanup scope.
    scope: Option<CleanupScope>,
}

impl<'a> Builder<'a> {
    /// The method `func` at `args`, with its parameters and an empty first block, all of it
    /// located at `span`, for the call at `call`.
    fn new(shims: &'a Shims<'a>, func: DefId, args: &[Ty], span: Span, call: Span) -> Self {
        let items = &shims.typeck.items;
        let sig = items.fn_sig(func);
        let mut locals = vec![local_decl(sig.output_with(args), LocalKind::Return, span)];
        for (i, ty) in sig.inputs_with(args).into_iter().enumerate() {
            let name = if i == 0 { "self" } else { "other" };
            locals.push(LocalDecl {
                mutability: Mutability::Not,
                name: Some(name.to_owned()),
                ..local_decl(ty, LocalKind::Arg, span)
            });
        }
        let body = Body {
            def: func,
            name: crate::mono::instance_name(shims.resolve, items, func, args),
            instance: args.to_vec(),
            instantiated_at: Some(call),
            arg_count: locals.len() - 1,
            locals,
            blocks: vec![BasicBlockData::default()],
            cleanups: Vec::new(),
            ascribed: HashMap::default(),
            replacements: HashSet::default(),
            span,
        };
        Self {
            shims,
            body,
            current: BasicBlock::START,
            scope: None,
        }
    }

    fn temp(&mut self, ty: Ty) -> Local {
        let local = Local(u32::try_from(self.body.locals.len()).expect("fewer than 2^32 locals"));
        self.body
            .locals
            .push(local_decl(ty, LocalKind::Temp, self.body.span));
        local
    }

    /// A new block, protected by the cleanup scopes open now.
    fn new_block(&mut self) -> BasicBlock {
        let bb = BasicBlock(u32::try_from(self.body.blocks.len()).expect("fewer than 2^32 blocks"));
        self.body.blocks.push(BasicBlockData {
            cleanup: self.scope,
            ..BasicBlockData::default()
        });
        bb
    }

    fn block(&mut self) -> &mut BasicBlockData {
        &mut self.body.blocks[self.current.index()]
    }

    fn push(&mut self, kind: StatementKind) {
        let span = self.body.span;
        self.block().statements.push(Statement { kind, span });
    }

    fn assign(&mut self, local: Local, rvalue: Rvalue) {
        self.push(StatementKind::Assign(Place::local(local), rvalue));
    }

    fn terminate(&mut self, kind: TerminatorKind) {
        let span = self.body.span;
        self.block().terminator = Some(Terminator { kind, span });
    }

    /// `into = func::<generic_args>(&places..)`, continuing in a new block.
    fn call_on(&mut self, func: DefId, generic_args: Vec<Ty>, places: &[&Place], into: Local) {
        let args = places
            .iter()
            .map(|&place| {
                let r = self.temp(Ty::shared_ref(place.ty(&self.body)));
                self.assign(r, Rvalue::Ref(BorrowKind::Shared, place.clone()));
                Operand::Copy(Place::local(r))
            })
            .collect();
        let target = self.new_block();
        self.terminate(TerminatorKind::Call {
            func,
            generic_args,
            args,
            destination: Place::local(into),
            target: Some(target),
            fn_span: self.body.span,
        });
        self.current = target;
    }

    /// Opens a cleanup scope for `local` if its type has drop glue: a panic from the
    /// current block on, which must still be empty, drops the value it holds.
    fn protect(&mut self, local: Local) {
        let ty = &self.body.local_decl(local).ty;
        if !self.shims.typeck.items.needs_drop(ty) {
            return;
        }
        debug_assert!(self.block().statements.is_empty());
        let scope = CleanupScope(
            u32::try_from(self.body.cleanups.len()).expect("fewer than 2^32 cleanup scopes"),
        );
        self.body.cleanups.push(CleanupData {
            parent: self.scope,
            local,
            drops: Vec::new(),
        });
        self.scope = Some(scope);
        self.block().cleanup = self.scope;
    }

    /// Closes every cleanup scope: the values they protect are about to be moved, in the
    /// current block, which must still be empty.
    fn unprotect(&mut self) {
        debug_assert!(self.block().statements.is_empty() || self.scope.is_none());
        self.scope = None;
        self.block().cleanup = None;
    }

    /// Reads the value in `local`, for the last time.
    fn take(&self, local: Local) -> Operand {
        let place = Place::local(local);
        if self.shims.typeck.items.is_copy(&place.ty(&self.body)) {
            Operand::Copy(place)
        } else {
            Operand::Move(place)
        }
    }

    /// Calls `f` for the value of the struct, enum or tuple `ty` behind the receiver, with
    /// what builds such a value and its fields: for an enum, once per variant, in a block
    /// that runs when the receiver holds that variant. Every call ends where the shim
    /// returns.
    fn for_each_variant(&mut self, ty: &Ty, mut f: impl FnMut(&mut Self, AggregateKind, &[Field])) {
        let value = Place::local(Local(1)).deref();
        let (kind, only) = match ty {
            Ty::Tuple(elems) => (AggregateKind::Tuple, fields(&value, elems.iter().cloned())),
            Ty::Adt(def, args) => {
                let adt = self.shims.typeck.items.adt(*def);
                if adt.is_enum() {
                    return self.for_each_enum_variant(*def, args, &value, f);
                }
                let tys = adt.all_field_tys().map(|t| adt.field_ty(t, args));
                (
                    AggregateKind::Adt(*def, args.clone().into()),
                    fields(&value, tys),
                )
            }
            other => unreachable!("a shim over the fields of {other:?}"),
        };
        f(self, kind, &only);
        self.terminate(TerminatorKind::Return);
    }

    /// [`Builder::for_each_variant`] for the enum `def` at `args`, in `value`.
    fn for_each_enum_variant(
        &mut self,
        def: DefId,
        args: &[Ty],
        value: &Place,
        mut f: impl FnMut(&mut Self, AggregateKind, &[Field]),
    ) {
        let adt: &AdtDef = self.shims.typeck.items.adt(def);
        let discr = self.temp(Ty::Prim(PrimTy::Isize));
        self.assign(discr, Rvalue::Discriminant(value.clone()));
        let switch = self.current;
        let ret = self.new_block();
        let mut targets = Vec::new();
        for (v, variant) in adt.variants().iter().enumerate() {
            self.current = self.new_block();
            #[allow(clippy::cast_sign_loss)]
            targets.push((variant.discr as u128, self.current));
            let tys = variant.fields.iter().map(|x| adt.field_ty(&x.ty, args));
            f(
                self,
                AggregateKind::Variant(def, v, Box::<[Ty]>::from(args).into()),
                &fields(&value.clone().downcast(v), tys),
            );
            self.terminate(TerminatorKind::Goto { target: ret });
        }
        let otherwise = self.new_block();
        self.current = otherwise;
        self.terminate(TerminatorKind::Unreachable);
        self.current = switch;
        self.terminate(TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::local(discr)),
            targets,
            otherwise,
        });
        self.current = ret;
        self.terminate(TerminatorKind::Return);
    }

    // ----- Clone -----

    /// The body of `<ty as Clone>::clone`.
    fn clone_value(&mut self, ty: &Ty, call: Span, sink: &mut DiagnosticSink) -> Option<()> {
        if let Ty::Array(elem, n) = ty {
            return self.clone_array(elem, *n, call, sink);
        }
        self.for_each_variant(ty, |b, kind, fields| {
            let clones: Vec<Operand> = fields
                .iter()
                .enumerate()
                .map(|(i, field)| {
                    if b.shims.clone_copies(&field.ty) {
                        return Operand::Copy(field.place.clone());
                    }
                    let clone = b.temp(field.ty.clone());
                    b.clone_into(field, clone);
                    // Nothing after the last clone panics.
                    if i + 1 < fields.len() {
                        b.protect(clone);
                    }
                    b.take(clone)
                })
                .collect();
            b.unprotect();
            b.assign(Local::RETURN, Rvalue::Aggregate(kind, clones));
        });
        Some(())
    }

    /// `into = field.clone()`.
    fn clone_into(&mut self, field: &Field, into: Local) {
        let func = self.body.def;
        self.call_on(func, vec![field.ty.clone()], &[&field.place], into);
    }

    /// The body of `<[elem; n] as Clone>::clone`. The clones' cleanup scopes are all open
    /// from the start, the first element's innermost, so a panic drops the clones made so
    /// far in the elements' order; a drop flag tells which were made.
    fn clone_array(
        &mut self,
        elem: &Ty,
        n: u64,
        call: Span,
        sink: &mut DiagnosticSink,
    ) -> Option<()> {
        if n > MAX_ARRAY_ELEMENTS {
            sink.emit(
                Diagnostic::error(
                    ErrorCode::UNSUPPORTED_CODEGEN,
                    format!(
                        "not yet supported: the `clone` of an array of {n} elements of type `{}`, \
                         each to be cloned",
                        elem.display(self.shims.resolve)
                    ),
                )
                .with_label(call, "cloned here")
                .with_note(format!(
                    "arrays of more than {MAX_ARRAY_ELEMENTS} elements can be cloned only when \
                     that copies them; see docs/PLAN.md"
                )),
            );
            return None;
        }
        let clones: Vec<Local> = (0..n).map(|_| self.temp(elem.clone())).collect();
        for &clone in clones.iter().rev() {
            self.protect(clone);
        }
        for &clone in &clones {
            self.push(StatementKind::StorageLive(clone));
        }
        for (i, &clone) in (0..n).zip(&clones) {
            let index = self.temp(Ty::Prim(PrimTy::Usize));
            let at = Constant {
                ty: Ty::Prim(PrimTy::Usize),
                value: ConstValue::Uint(i.into()),
                span: self.body.span,
            };
            self.assign(index, Rvalue::Use(Operand::Constant(at)));
            let field = Field {
                place: Place::local(Local(1)).deref().index(index),
                ty: elem.clone(),
            };
            self.clone_into(&field, clone);
        }
        self.unprotect();
        let elems = clones.iter().map(|&c| self.take(c)).collect();
        self.assign(
            Local::RETURN,
            Rvalue::Aggregate(AggregateKind::Array(elem.clone()), elems),
        );
        self.terminate(TerminatorKind::Return);
        Some(())
    }
}

/// The discriminants of [`CoreItem::Option`]'s and `Ordering`'s variants.
const NONE: u128 = 0;
const SOME: u128 = 1;
const EQUAL: u128 = 0;

// ----- The comparison traits -----

impl Builder<'_> {
    /// The body of the method `cmp` of `ty` compared with `ty`. Every block that decides
    /// the answer writes it to the return place.
    fn compare_value(&mut self, cmp: Comparison, ty: &Ty) {
        let values = [1, 2].map(|i| Place::local(Local(i)).deref());
        let ret = self.new_block();
        match ty {
            Ty::Tuple(elems) => {
                let fields = field_pairs(&values, elems.iter().cloned());
                self.compare_fields(cmp, &fields, ret);
            }
            Ty::Adt(def, args) => self.compare_adt(cmp, *def, args, &values, ret),
            other => unreachable!("a shim comparing {other:?}"),
        }
        self.current = ret;
        self.terminate(TerminatorKind::Return);
    }

    /// [`Builder::compare_value`] for the struct or enum `def` at `args`, by its derive.
    fn compare_adt(
        &mut self,
        cmp: Comparison,
        def: DefId,
        args: &[Ty],
        values: &[Place; 2],
        ret: BasicBlock,
    ) {
        let adt: &AdtDef = self.shims.typeck.items.adt(def);
        if cmp == Comparison::PartialCmp && adt.derives.partial_cmp_is_cmp() {
            self.partial_cmp_by_cmp(def, args, ret);
            return;
        }
        // The fields in the order they are compared in: `eq` takes those written as scalars
        // first.
        let ordered = |values: &[Place; 2], fields: &[FieldDef]| {
            let tys = fields.iter().map(|f| adt.field_ty(&f.ty, args));
            let mut pairs: Vec<(bool, FieldPair)> = fields
                .iter()
                .map(|f| matches!(cmp, Comparison::Equality { .. }) && !f.scalar_name)
                .zip(field_pairs(values, tys))
                .collect();
            pairs.sort_by_key(|(later, _)| *later);
            pairs.into_iter().map(|(_, pair)| pair).collect::<Vec<_>>()
        };
        let variant = |v: usize| {
            let places = values.clone().map(|value| value.downcast(v));
            ordered(&places, &adt.variant(v).fields)
        };
        match adt.variants() {
            [] if adt.is_enum() => {
                self.terminate(TerminatorKind::Unreachable);
                return;
            }
            [] => {
                self.compare_fields(cmp, &ordered(values, &adt.fields), ret);
                return;
            }
            [_] => {
                self.compare_fields(cmp, &variant(0), ret);
                return;
            }
            _ => {}
        }
        let isize_ = Ty::Prim(PrimTy::Isize);
        let discrs = values.clone().map(|value| {
            let discr = self.temp(isize_.clone());
            self.assign(discr, Rvalue::Discriminant(value));
            Place::local(discr)
        });
        let discr = Operand::Copy(discrs[0].clone());
        let discrs = [FieldPair {
            places: discrs,
            ty: isize_,
        }];
        if adt.all_fields().next().is_none() {
            self.compare_fields(cmp, &discrs, ret);
            return;
        }
        // Two values of different variants compare as their discriminants do; two of one
        // variant as its fields.
        let same = self.temp(Ty::BOOL);
        let [a, b] = discrs[0].places.clone().map(Operand::Copy);
        self.assign(same, Rvalue::BinaryOp(BinOp::Eq, a, b));
        let (differ, agree) = (self.new_block(), self.new_block());
        self.terminate(TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::local(same)),
            targets: vec![(0, differ)],
            otherwise: agree,
        });
        self.current = differ;
        if let Comparison::Equality { ne } = cmp {
            self.answer(bool_constant(ne, self.body.span), ret);
        } else {
            self.compare_fields(cmp, &discrs, ret);
        }
        let mut targets = Vec::new();
        for (v, data) in adt.variants().iter().enumerate() {
            if data.fields.is_empty() {
                continue;
            }
            self.current = self.new_block();
            #[allow(clippy::cast_sign_loss)]
            targets.push((data.discr as u128, self.current));
            self.compare_fields(cmp, &variant(v), ret);
        }
        let otherwise = self.new_block();
        self.current = agree;
        self.terminate(TerminatorKind::SwitchInt {
            discr,
            targets,
            otherwise,
        });
        self.current = otherwise;
        self.compare_fields(cmp, &[], ret);
    }

    /// Compares `fields` in order from the current block on, and goes to `ret` with the
    /// answer.
    fn compare_fields(&mut self, cmp: Comparison, fields: &[FieldPair], ret: BasicBlock) {
        let Some((last, before)) = fields.split_last() else {
            let equal = self.all_equal(cmp);
            self.answer(equal, ret);
            return;
        };
        // Where a field of `Comparison::Order` that is not `Some(Equal)` decides.
        let mut order: Option<(Local, BasicBlock)> = None;
        for field in before {
            let answer = Place::local(Local::RETURN);
            match cmp {
                Comparison::Equality { ne } => {
                    self.compare_by(self.method(), field, Local::RETURN);
                    self.go_on_if(Operand::Copy(answer), u128::from(!ne), ret);
                }
                Comparison::Cmp => {
                    self.compare_by(self.method(), field, Local::RETURN);
                    self.go_on_if_equal(answer, ret);
                }
                Comparison::PartialCmp => {
                    self.compare_by(self.method(), field, Local::RETURN);
                    self.go_on_if_some_equal(Local::RETURN, ret);
                }
                Comparison::Order(_) if is_scalar(&field.ty) => {
                    // Two that differ, or are unordered, decide by the operator itself.
                    let equal = self.temp(Ty::BOOL);
                    let [a, b] = field.places.clone().map(Operand::Copy);
                    self.assign(equal, Rvalue::BinaryOp(BinOp::Eq, a, b));
                    let decided = self.new_block();
                    self.go_on_if(Operand::Copy(Place::local(equal)), 1, decided);
                    let next = std::mem::replace(&mut self.current, decided);
                    self.compare_by(self.method(), field, Local::RETURN);
                    self.terminate(TerminatorKind::Goto { target: ret });
                    self.current = next;
                }
                Comparison::Order(op) => {
                    let (answer, decided) =
                        *order.get_or_insert_with(|| self.decide_by_order(op, ret));
                    let partial_cmp = self.sibling("partial_cmp");
                    self.compare_by(partial_cmp, field, answer);
                    self.go_on_if_some_equal(answer, decided);
                }
            }
        }
        self.compare_by(self.method(), last, Local::RETURN);
        self.terminate(TerminatorKind::Goto { target: ret });
    }

    /// The method this shim is the body of.
    fn method(&self) -> DefId {
        self.body.def
    }

    /// The method `name` of the trait this shim's method belongs to.
    fn sibling(&self, name: &str) -> DefId {
        let resolve = self.shims.resolve;
        let tr = resolve.def(self.body.def).parent.expect("a trait's method");
        resolve
            .trait_item(tr, name)
            .expect("a method of the prelude's trait")
    }

    /// `into = <field.ty>::method(&self.field, &other.field)`; the operator itself where
    /// the call would be one.
    fn compare_by(&mut self, method: DefId, field: &FieldPair, into: Local) {
        let name = &self.shims.resolve.def(method).name;
        if let (true, Some(op)) = (
            is_scalar(&field.ty),
            crate::comparison_calls::operator(name),
        ) {
            let [a, b] = field.places.clone().map(Operand::Copy);
            self.assign(into, Rvalue::BinaryOp(op, a, b));
            return;
        }
        // `Self`, and `Rhs` where the trait has it.
        let args = vec![field.ty.clone(); self.body.instance.len()];
        self.call_on(method, args, &field.places.each_ref(), into);
    }

    /// The current block ends with `value` as the method's answer.
    fn answer(&mut self, value: Operand, ret: BasicBlock) {
        self.assign(Local::RETURN, Rvalue::Use(value));
        self.terminate(TerminatorKind::Goto { target: ret });
    }

    /// Continues in a new block where `discr` is `value`, and goes to `otherwise` where not.
    fn go_on_if(&mut self, discr: Operand, value: u128, otherwise: BasicBlock) {
        let next = self.new_block();
        self.terminate(TerminatorKind::SwitchInt {
            discr,
            targets: vec![(value, next)],
            otherwise,
        });
        self.current = next;
    }

    /// The discriminant of the enum in `place`.
    fn discriminant(&mut self, place: Place) -> Operand {
        let discr = self.temp(Ty::Prim(PrimTy::Isize));
        self.assign(discr, Rvalue::Discriminant(place));
        Operand::Copy(Place::local(discr))
    }

    /// Continues where the `Ordering` in `place` is `Equal`; else goes to `otherwise`.
    fn go_on_if_equal(&mut self, place: Place, otherwise: BasicBlock) {
        let discr = self.discriminant(place);
        self.go_on_if(discr, EQUAL, otherwise);
    }

    /// Continues where the `Option<Ordering>` in `local` is `Some(Equal)`; else goes to
    /// `otherwise`.
    fn go_on_if_some_equal(&mut self, local: Local, otherwise: BasicBlock) {
        let place = Place::local(local);
        let discr = self.discriminant(place.clone());
        self.go_on_if(discr, SOME, otherwise);
        let ordering = self.ordering_in(place);
        self.go_on_if_equal(ordering, otherwise);
    }

    /// The `Ordering` of the `Some` in `place`.
    fn ordering_in(&self, place: Place) -> Place {
        place.downcast(1).field(0, self.ordering_ty())
    }

    fn ordering_ty(&self) -> Ty {
        let ordering = self.shims.resolve.core_item(CoreItem::Ordering);
        Ty::Adt(ordering.expect("in the prelude"), Vec::new().into())
    }

    fn option_of_ordering(&self) -> (DefId, Box<[Ty]>) {
        let option = self.shims.resolve.core_item(CoreItem::Option);
        let args = vec![self.ordering_ty()];
        (option.expect("in the prelude"), args.into())
    }

    /// A temporary for an `Option<Ordering>` that is not `Some(Equal)`, and the block that
    /// answers `op` for it: false for `None`.
    fn decide_by_order(&mut self, op: BinOp, ret: BasicBlock) -> (Local, BasicBlock) {
        let (option, args) = self.option_of_ordering();
        let compared = self.temp(Ty::Adt(option, args));
        let (decided, unordered) = (self.new_block(), self.new_block());
        let before = std::mem::replace(&mut self.current, unordered);
        self.answer(bool_constant(false, self.body.span), ret);
        self.current = decided;
        let discr = self.discriminant(Place::local(compared));
        let ordered = self.new_block();
        self.terminate(TerminatorKind::SwitchInt {
            discr,
            targets: vec![(NONE, unordered)],
            otherwise: ordered,
        });
        self.current = ordered;
        let ordering = self.ordering_in(Place::local(compared));
        // `Less` is -1, `Greater` 1.
        let discr = self.discriminant(ordering);
        let zero = Operand::Constant(Constant {
            ty: Ty::Prim(PrimTy::Isize),
            value: ConstValue::Int(0),
            span: self.body.span,
        });
        self.assign(Local::RETURN, Rvalue::BinaryOp(op, discr, zero));
        self.terminate(TerminatorKind::Goto { target: ret });
        self.current = before;
        (compared, decided)
    }

    /// What `cmp` answers for values without fields to tell them apart.
    fn all_equal(&mut self, cmp: Comparison) -> Operand {
        let equal = |b: &mut Self| {
            let Ty::Adt(ordering, args) = b.ordering_ty() else {
                unreachable!("an enum")
            };
            let equal = b.temp(b.ordering_ty());
            let kind = AggregateKind::Variant(ordering, 1, args.into());
            b.assign(equal, Rvalue::Aggregate(kind, Vec::new()));
            Operand::Copy(Place::local(equal))
        };
        match cmp {
            Comparison::Equality { ne } => bool_constant(!ne, self.body.span),
            Comparison::Order(_) => unreachable!("a method of a tuple, which has an element"),
            Comparison::Cmp => equal(self),
            Comparison::PartialCmp => {
                let ordering = equal(self);
                self.some(ordering)
            }
        }
    }

    /// `Some(ordering)`.
    fn some(&mut self, ordering: Operand) -> Operand {
        let (option, args) = self.option_of_ordering();
        let some = self.temp(Ty::Adt(option, args.clone()));
        let kind = AggregateKind::Variant(option, 1, args.into());
        self.assign(some, Rvalue::Aggregate(kind, vec![ordering]));
        Operand::Copy(Place::local(some))
    }

    /// `Some(Ord::cmp(self, other))`, for the struct or enum `def` at `args`.
    fn partial_cmp_by_cmp(&mut self, def: DefId, args: &[Ty], ret: BasicBlock) {
        let resolve = self.shims.resolve;
        let cmp = resolve
            .core_item(CoreItem::Ord)
            .and_then(|ord| resolve.trait_item(ord, "cmp"))
            .expect("in the prelude");
        let ordering = self.temp(self.ordering_ty());
        let target = self.new_block();
        self.terminate(TerminatorKind::Call {
            func: cmp,
            generic_args: vec![Ty::Adt(def, args.into())],
            args: vec![
                Operand::Copy(Place::local(Local(1))),
                Operand::Copy(Place::local(Local(2))),
            ],
            destination: Place::local(ordering),
            target: Some(target),
            fn_span: self.body.span,
        });
        self.current = target;
        let some = self.some(Operand::Copy(Place::local(ordering)));
        self.answer(some, ret);
    }
}

/// Whether two values of type `ty` compare by the MIR operators.
fn is_scalar(ty: &Ty) -> bool {
    matches!(ty, Ty::Prim(p) if *p != PrimTy::Str)
}

fn bool_constant(value: bool, span: Span) -> Operand {
    Operand::Constant(Constant {
        ty: Ty::BOOL,
        value: ConstValue::Bool(value),
        span,
    })
}

/// The fields of the two `values` with the types `tys`, in order.
fn field_pairs(values: &[Place; 2], tys: impl Iterator<Item = Ty>) -> Vec<FieldPair> {
    tys.enumerate()
        .map(|(i, ty)| FieldPair {
            places: values.clone().map(|value| value.field(i, ty.clone())),
            ty,
        })
        .collect()
}

/// A compiler-made local.
pub(crate) fn local_decl(ty: Ty, kind: LocalKind, span: Span) -> LocalDecl {
    LocalDecl {
        ty,
        mutability: Mutability::Mut,
        kind,
        name: None,
        span,
        source: None,
        match_span: None,
    }
}

/// The fields of `value` with the types `tys`, in order.
fn fields(value: &Place, tys: impl Iterator<Item = Ty>) -> Vec<Field> {
    tys.enumerate()
        .map(|(i, ty)| Field {
            place: value.clone().field(i, ty.clone()),
            ty,
        })
        .collect()
}

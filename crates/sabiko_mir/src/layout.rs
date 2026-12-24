//! Sizes of types as rustc lays them out on a 64-bit target: the estimate the
//! constant-propagation lints use, and rustc's bound on the size of a value (decision 119).

use std::cell::RefCell;

use sabiko_diagnostics::{Diagnostic, DiagnosticSink, ErrorCode};
use sabiko_resolve::{DefId, PrimTy, ResolveResults};
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_span::Span;
use sabiko_types::{ItemTypes, Ty};

use crate::{
    BasicBlock, Body, ConstValue, Operand, Place, PlaceElem, Rvalue, StatementKind, TerminatorKind,
};

/// rustc's `obj_size_bound` on a 64-bit target: no value is this many bytes or more.
const OBJECT_SIZE_BOUND: u64 = 1 << 61;

/// The sizes and alignments of types. Sizes saturate at `u64::MAX`, which is past every
/// bound anything asks about, so no sum or product of them overflows (#229).
pub(crate) struct Layouts<'a> {
    items: &'a ItemTypes,
    /// The size and alignment an enum's tag is taken to have.
    tag: (u64, u64),
    /// Structs, enums and tuples seen, which types share: `(T, T)` of `(T, T)` of ..
    memo: RefCell<HashMap<Ty, Option<(u64, u64)>>>,
}

/// `size` rounded up to `align`, saturating.
fn pad(size: u64, align: u64) -> u64 {
    size.checked_next_multiple_of(align).unwrap_or(u64::MAX)
}

impl<'a> Layouts<'a> {
    pub(crate) fn new(items: &'a ItemTypes, tag: (u64, u64)) -> Self {
        Layouts {
            items,
            tag,
            memo: RefCell::default(),
        }
    }

    /// The size and alignment of a value of `ty`, fields reordered as rustc does, so only
    /// the tail is padded; `None` when unknown (a slice, a type parameter).
    pub(crate) fn of(&self, ty: &Ty) -> Option<(u64, u64)> {
        Some(match ty {
            Ty::Prim(p) => match p {
                PrimTy::Bool | PrimTy::I8 | PrimTy::U8 => (1, 1),
                PrimTy::I16 | PrimTy::U16 => (2, 2),
                PrimTy::I32 | PrimTy::U32 | PrimTy::F32 | PrimTy::Char => (4, 4),
                PrimTy::I64 | PrimTy::U64 | PrimTy::Isize | PrimTy::Usize | PrimTy::F64 => (8, 8),
                PrimTy::I128 | PrimTy::U128 => (16, 16),
                PrimTy::Str => return None,
            },
            Ty::Unit | Ty::Never | Ty::FnDef(_) => (0, 1),
            Ty::Ref(_, inner) => match **inner {
                Ty::Slice(_) | Ty::Prim(PrimTy::Str) => (16, 8),
                _ => (8, 8),
            },
            Ty::Array(elem, n) => {
                let (size, align) = self.of(elem)?;
                (size.saturating_mul(*n), align)
            }
            Ty::Tuple(_) | Ty::Adt(..) => {
                if let Some(&known) = self.memo.borrow().get(ty) {
                    return known;
                }
                let layout = self.aggregate(ty);
                self.memo.borrow_mut().insert(ty.clone(), layout);
                return layout;
            }
            // A type parameter's layout is unknown until monomorphisation.
            Ty::Slice(_) | Ty::Param(_) | Ty::Infer(_) | Ty::Error => return None,
        })
    }

    fn aggregate(&self, ty: &Ty) -> Option<(u64, u64)> {
        let fields = |tys: &[Ty]| -> Option<(u64, u64)> {
            let mut size = 0u64;
            let mut align = 1u64;
            for ty in tys {
                let (s, a) = self.of(ty)?;
                size = size.saturating_add(s);
                align = align.max(a);
            }
            Some((pad(size, align), align))
        };
        match ty {
            Ty::Tuple(elems) => fields(elems),
            Ty::Adt(def, _) if self.items.adt(*def).is_enum() => {
                let mut size = 0u64;
                let mut align = 1u64;
                for v in 0..self.items.adt(*def).variants().len() {
                    let (s, a) = fields(&self.items.field_tys(ty, Some(v)))?;
                    size = size.max(s);
                    align = align.max(a);
                }
                let align = align.max(self.tag.1);
                Some((pad(size.saturating_add(self.tag.0), align), align))
            }
            _ => fields(&self.items.field_tys(ty, None)),
        }
    }

    fn too_big(&self, ty: &Ty) -> bool {
        self.of(ty)
            .is_some_and(|(size, _)| size >= OBJECT_SIZE_BOUND)
    }

    /// The types of the values a value of `ty` holds.
    fn parts(&self, ty: &Ty) -> Vec<Ty> {
        match ty {
            Ty::Array(elem, _) => vec![(**elem).clone()],
            Ty::Tuple(elems) => elems.to_vec(),
            Ty::Adt(def, args) => {
                let adt = self.items.adt(*def);
                adt.all_field_tys()
                    .map(|field| adt.field_ty(field, args))
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// The innermost type in the too-big `ty` that is too big itself: the one rustc names.
    fn culprit(&self, ty: &Ty) -> Ty {
        self.parts(ty)
            .iter()
            .find(|part| self.too_big(part))
            .map_or_else(|| ty.clone(), |part| self.culprit(part))
    }
}

/// Reports each type of 2^61 bytes or more that the instances in `bodies` need the layout
/// of, as rustc does when it generates code (#230): that of a local, of a value read or
/// written through a reference, and of a place a field or an index is taken of or from.
/// Only the functions the program can run are looked at, as rustc only generates code for
/// those: from `Main` for an executable (`entry_only`), from every function that is not
/// generic for a library.
pub fn check_object_sizes(
    bodies: &[Body],
    resolve: &ResolveResults,
    items: &ItemTypes,
    entry_only: bool,
    sink: &mut DiagnosticSink,
) {
    let index: HashMap<(DefId, &[Ty]), usize> = bodies
        .iter()
        .enumerate()
        .map(|(i, b)| ((b.def, b.instance.as_slice()), i))
        .collect();
    let roots: Vec<usize> = bodies
        .iter()
        .enumerate()
        .filter(|(_, b)| {
            if entry_only {
                b.name == "Main" && resolve.def(b.def).parent.is_none()
            } else {
                b.instance.is_empty()
            }
        })
        .map(|(i, _)| i)
        .collect();
    let mut check = SizeCheck {
        // No tag: an enum is at least its largest variant, so nothing rustc accepts is
        // reported, whatever niche it finds for the tag.
        layouts: Layouts::new(items, (0, 1)),
        resolve,
        index,
        seen: roots.iter().copied().collect(),
        queue: roots,
        dropped: HashSet::default(),
        reported: HashSet::default(),
        sink,
    };
    let mut next = 0;
    while next < check.queue.len() {
        check.body(&bodies[check.queue[next]]);
        next += 1;
    }
}

/// The blocks `kind` can go to: one for a switch on a constant, so that what `if false`
/// guards is not reached, as in rustc.
fn live_successors(kind: &TerminatorKind) -> Vec<BasicBlock> {
    if let TerminatorKind::SwitchInt {
        discr: Operand::Constant(c),
        targets,
        otherwise,
    } = kind
    {
        let value = match c.value {
            ConstValue::Bool(b) => Some(u128::from(b)),
            ConstValue::Uint(v) => Some(v),
            _ => None,
        };
        if let Some(value) = value {
            let taken = targets.iter().find(|(v, _)| *v == value);
            return vec![taken.map_or(*otherwise, |(_, bb)| *bb)];
        }
    }
    kind.successors()
}

struct SizeCheck<'a, 'b> {
    layouts: Layouts<'a>,
    resolve: &'a ResolveResults,
    /// Each function and instance by its definition and generic arguments.
    index: HashMap<(DefId, &'b [Ty]), usize>,
    /// The bodies reached, in the order to look at them.
    queue: Vec<usize>,
    seen: HashSet<usize>,
    /// The types whose `Drop` implementations have been followed.
    dropped: HashSet<Ty>,
    reported: HashSet<Ty>,
    sink: &'a mut DiagnosticSink,
}

impl SizeCheck<'_, '_> {
    fn body(&mut self, body: &Body) {
        for decl in &body.locals {
            self.ty(body, &decl.ty, decl.span);
        }
        // rustc also needs the element's layout to pass a slice reference itself, which is
        // two arguments; `is_empty` and `first` are rejected on one for this.
        for local in body.args() {
            let decl = body.local_decl(local);
            if let Ty::Ref(_, inner) = &decl.ty {
                if let Ty::Slice(elem) = &**inner {
                    self.ty(body, elem, decl.span);
                }
            }
        }
        let mut visited = vec![false; body.blocks.len()];
        let mut blocks = vec![BasicBlock::START];
        while let Some(bb) = blocks.pop() {
            if std::mem::replace(&mut visited[bb.index()], true) {
                continue;
            }
            let data = body.block(bb);
            for stmt in &data.statements {
                if let StatementKind::Assign(place, rvalue) = &stmt.kind {
                    self.place(body, place, true, stmt.span);
                    match rvalue {
                        // A borrow needs no layout of what it borrows.
                        Rvalue::Ref(_, p) | Rvalue::Len(p) => {
                            self.place(body, p, false, stmt.span);
                        }
                        Rvalue::Discriminant(p) => self.place(body, p, true, stmt.span),
                        _ => {
                            for op in rvalue.operands() {
                                self.operand(body, op, stmt.span);
                            }
                        }
                    }
                }
            }
            let term = data.terminator();
            match &term.kind {
                TerminatorKind::Call {
                    func,
                    generic_args,
                    args,
                    destination,
                    ..
                } => {
                    for op in args {
                        self.operand(body, op, term.span);
                    }
                    self.place(body, destination, true, term.span);
                    self.reach(*func, generic_args);
                }
                TerminatorKind::SwitchInt { discr, .. } => self.operand(body, discr, term.span),
                TerminatorKind::Drop { place, .. } => {
                    self.place(body, place, true, term.span);
                    self.drops(&place.ty(body));
                }
                _ => {}
            }
            blocks.extend(live_successors(&term.kind));
        }
    }

    fn reach(&mut self, def: DefId, args: &[Ty]) {
        if let Some(&i) = self.index.get(&(def, args)) {
            if self.seen.insert(i) {
                self.queue.push(i);
            }
        }
    }

    /// Reaches the `drop` of `ty` and of every type a value of it holds, which dropping
    /// it calls.
    fn drops(&mut self, ty: &Ty) {
        if !self.dropped.insert(ty.clone()) {
            return;
        }
        if let Ty::Adt(def, args) = ty {
            if let Some(drop_fn) = self.layouts.items.drop_impl(*def) {
                self.reach(drop_fn, args);
            }
        }
        for part in self.layouts.parts(ty) {
            self.drops(&part);
        }
    }

    fn operand(&mut self, body: &Body, op: &Operand, span: Span) {
        if let Operand::Copy(p) | Operand::Move(p) = op {
            self.place(body, p, true, span);
        }
    }

    /// Checks what reaching `place` needs the layout of, and, when it is read or written
    /// (`by_value`), the place's own.
    fn place(&mut self, body: &Body, place: &Place, by_value: bool, span: Span) {
        let mut ty = body.local_decl(place.local).ty.clone();
        for elem in &place.projection {
            if !matches!(elem, PlaceElem::Deref) {
                self.ty(body, &ty, span);
            }
            ty = elem.project(ty);
            if matches!(elem, PlaceElem::Field(..) | PlaceElem::Index(_)) {
                self.ty(body, &ty, span);
            }
        }
        if by_value {
            self.ty(body, &ty, span);
        }
    }

    fn ty(&mut self, body: &Body, ty: &Ty, span: Span) {
        if !self.layouts.too_big(ty) {
            return;
        }
        let culprit = self.layouts.culprit(ty);
        if !self.reported.insert(culprit.clone()) {
            return;
        }
        let span = if span.is_dummy() { body.span } else { span };
        let mut d = Diagnostic::error(
            ErrorCode::UNSUPPORTED_CODEGEN,
            format!(
                "values of the type `{}` are too big for the target architecture",
                culprit.display(self.resolve)
            ),
        )
        .with_label(span, "too big for the target");
        if let Some(site) = body.instantiated_at.filter(|&site| site != span) {
            d = d.with_label(site, "instantiated here");
        }
        self.sink.emit(d);
    }
}

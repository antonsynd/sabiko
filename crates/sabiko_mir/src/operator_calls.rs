//! Lowering of calls of the operators' traits' methods whose implementation is built in
//! (decisions 126, 136): the primitives have theirs as rules of the trait solver
//! (`ItemTypes::builtin_impl`), without an `impl` block to call, and for the comparison
//! traits so do references, arrays and slices. Monomorphisation, where every type is known,
//! makes each such call what that block would do. `add` and the others of `core::ops` are
//! the operator on the primitives, or on those the references point to. For a comparison it
//! is the operator for two primitives, the referents' own comparison for two
//! references, a shim for two tuples ([`crate::shims`]), and for the rest a call of a
//! private function of `library/core/cmp.sabi`. A derive is a rule of the solver too, whose
//! methods are shims or the trait's provided ones.

use sabiko_resolve::{CoreItem, DefId, OpTrait, Operator, PrimTy, ResolveResults};
use sabiko_span::Span;
use sabiko_types::traits::BuiltinTrait;
use sabiko_types::{Mutability, Ty, TypeckResults};

use crate::mono::place_ty;
use crate::{
    BinOp, BorrowKind, ConstValue, Constant, LocalDecl, LocalKind, Operand, Place, PlaceElem,
    Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
};

/// The operator the method `name` of a comparison trait is for two primitives; `None` for
/// `partial_cmp` and `cmp`.
pub(crate) fn operator(name: &str) -> Option<BinOp> {
    Some(match name {
        "eq" => BinOp::Eq,
        "ne" => BinOp::Ne,
        "lt" => BinOp::Lt,
        "le" => BinOp::Le,
        "gt" => BinOp::Gt,
        "ge" => BinOp::Ge,
        _ => return None,
    })
}

/// Lowers the terminator `term` of the block with the statements `statements` when it calls
/// a method of an operator's trait whose implementation is built in. The trait's calls are
/// resolved already ([`sabiko_types::ItemTypes::resolve_trait_call`]) and the generic
/// arguments are concrete.
pub(crate) fn lower(
    term: &mut Terminator,
    statements: &mut Vec<Statement>,
    locals: &mut Vec<LocalDecl>,
    resolve: &ResolveResults,
    typeck: &TypeckResults,
) {
    let span = term.span;
    let TerminatorKind::Call {
        func,
        generic_args,
        args,
        destination,
        target,
        ..
    } = &mut term.kind
    else {
        return;
    };
    let items = &typeck.items;
    if !is_builtin(*func, generic_args, resolve, typeck) {
        return;
    }
    let mut block = Block {
        statements,
        locals,
        span,
    };
    if let Some(op) = (resolve.def(*func).parent).and_then(|tr| items.op_trait(tr)) {
        term.kind = match *target {
            Some(target) if !generic_args[0].is_never() => {
                // A panic is located at the operator, or the call, as rustc's
                // `#[track_caller]` on these methods does.
                block.operator(op, args, destination.clone());
                TerminatorKind::Goto { target }
            }
            // `!: Not`, of which no value exists.
            _ => TerminatorKind::Unreachable,
        };
        return;
    }
    let [a, b] = args.as_slice() else {
        return;
    };
    // The two values compared: what the method's references point to.
    let mut values = [a, b].map(|r| block.place(r).deref());
    // References compare as their referents do, with the same method, except `&[T]` with
    // `[U; N]`.
    while matches!(generic_args[0], Ty::Ref(..))
        && !matches!(generic_args.get(1), Some(Ty::Array(..)))
    {
        for value in &mut values {
            value.projection.push(PlaceElem::Deref);
        }
        for ty in generic_args.iter_mut() {
            if let Ty::Ref(_, inner) = ty {
                *ty = (**inner).clone();
            }
        }
        (*func, *generic_args) = items.resolve_trait_call(resolve, *func, generic_args);
        if !is_builtin(*func, generic_args, resolve, typeck) {
            // The program's own.
            *args = values.map(|v| block.reference(v)).into();
            return;
        }
    }
    let name = resolve.def(*func).name.as_str();
    let core = |item| resolve.core_item(item).expect("in the prelude");
    match &generic_args[0] {
        // No value of `!` exists to compare.
        Ty::Never => term.kind = TerminatorKind::Unreachable,
        Ty::Prim(_) | Ty::Unit => {
            let str_ = matches!(generic_args[0], Ty::Prim(PrimTy::Str));
            if let (Some(op), Some(target)) = (operator(name), *target) {
                // `str` is unsized: two are compared through their references.
                let [l, r] = values.map(|v| {
                    if str_ {
                        block.reference(v)
                    } else {
                        Operand::Copy(v)
                    }
                });
                let destination = destination.clone();
                block.assign(destination, Rvalue::BinaryOp(op, l, r));
                term.kind = TerminatorKind::Goto { target };
                return;
            }
            *func = core(ordering_helper(name, &generic_args[0]));
            // The functions for `str` are not generic; the others are for one type.
            generic_args.truncate(usize::from(!str_));
            *args = values.map(|v| block.reference(v)).into();
        }
        // The shim, or the provided method of a derive's trait.
        Ty::Tuple(_) | Ty::Adt(..) => *args = values.map(|v| block.reference(v)).into(),
        _ => {
            let helper = match name {
                "eq" => Some(CoreItem::SliceEq),
                "partial_cmp" => Some(CoreItem::SlicePartialCmp),
                "cmp" => Some(CoreItem::SliceCmp),
                // The trait's provided method, at the array or slice, as in Rust.
                _ => None,
            };
            let Some(helper) = helper else {
                *args = values.map(|v| block.reference(v)).into();
                return;
            };
            *func = core(helper);
            let [a, b] = values.map(|v| block.slice(v));
            *generic_args = if helper == CoreItem::SliceEq {
                vec![a.1, b.1]
            } else {
                vec![a.1]
            };
            *args = vec![a.0, b.0];
        }
    }
}

/// The prelude's function for `cmp` or `partial_cmp`, whichever `name` is, of two values of
/// the primitive `ty`.
fn ordering_helper(name: &str, ty: &Ty) -> CoreItem {
    match (name, ty) {
        ("cmp", Ty::Prim(PrimTy::Str)) => CoreItem::StrCmp,
        ("cmp", _) => CoreItem::PrimCmp,
        (_, Ty::Prim(PrimTy::Str)) => CoreItem::StrPartialCmp,
        (_, Ty::Prim(p)) if p.is_float() => CoreItem::FloatPartialCmp,
        _ => CoreItem::PrimPartialCmp,
    }
}

/// Whether `func` is the method of an operator's trait that a built-in implementation
/// provides at the generic arguments `args`.
fn is_builtin(func: DefId, args: &[Ty], resolve: &ResolveResults, typeck: &TypeckResults) -> bool {
    let items = &typeck.items;
    let Some(tr) = resolve.def(func).parent else {
        return false;
    };
    let compares = (items.builtin_trait(tr)).is_some_and(BuiltinTrait::is_comparison);
    (compares || items.op_trait(tr).is_some())
        && args
            .split_first()
            .is_some_and(|(ty, rest)| items.selects_builtin(ty, tr, rest))
}

/// The block whose call is lowered: where what the call needs is computed.
struct Block<'a> {
    statements: &'a mut Vec<Statement>,
    locals: &'a mut Vec<LocalDecl>,
    span: Span,
}

impl Block<'_> {
    fn assign(&mut self, place: Place, rvalue: Rvalue) {
        self.statements.push(Statement {
            kind: StatementKind::Assign(place, rvalue),
            span: self.span,
        });
    }

    /// A new temporary holding `rvalue`, of type `ty`.
    fn temp(&mut self, ty: Ty, rvalue: Rvalue) -> Place {
        let local = crate::Local(u32::try_from(self.locals.len()).expect("fewer than 2^32 locals"));
        self.locals.push(LocalDecl {
            ty,
            mutability: Mutability::Mut,
            kind: LocalKind::Temp,
            name: None,
            span: self.span,
            source: None,
            match_span: None,
        });
        self.assign(Place::local(local), rvalue);
        Place::local(local)
    }

    /// The operator of the trait `op` on the values of `args`, each a primitive or a
    /// reference to one, with its result in `destination`.
    fn operator(&mut self, op: OpTrait, args: &[Operand], destination: Place) {
        let value = |arg: &Operand| match arg {
            Operand::Copy(place) | Operand::Move(place)
                if matches!(place_ty(place, self.locals), Ty::Ref(..)) =>
            {
                Operand::Copy(place.clone().deref())
            }
            arg => arg.clone(),
        };
        let result = match (args, op.operator()) {
            ([l, r], Operator::Binary(op)) => Rvalue::BinaryOp(op, value(l), value(r)),
            ([l, r], Operator::Assign(op)) => {
                let result = Rvalue::BinaryOp(op, value(l), value(r));
                let assigned = self.place(l).deref();
                self.assign(assigned, result);
                Rvalue::Use(Operand::Constant(Constant {
                    ty: Ty::Unit,
                    value: ConstValue::Unit,
                    span: self.span,
                }))
            }
            ([operand], Operator::Unary(op)) => Rvalue::UnaryOp(op, value(operand)),
            _ => unreachable!("{op:?} of {} operands", args.len()),
        };
        self.assign(destination, result);
    }

    /// The place holding the value of `op`: a constant (`"a"`) gets a temporary.
    fn place(&mut self, op: &Operand) -> Place {
        match op {
            Operand::Copy(place) | Operand::Move(place) => place.clone(),
            Operand::Constant(c) => self.temp(c.ty.clone(), Rvalue::Use(op.clone())),
        }
    }

    /// A shared reference to `place`: the one it is reached through, when it is reached
    /// through one.
    fn reference(&mut self, mut place: Place) -> Operand {
        if place.projection.last() == Some(&PlaceElem::Deref) {
            place.projection.pop();
            if matches!(place_ty(&place, self.locals), Ty::Ref(Mutability::Not, _)) {
                return Operand::Copy(place);
            }
            place.projection.push(PlaceElem::Deref);
        }
        let ty = Ty::shared_ref(place_ty(&place, self.locals));
        Operand::Copy(self.temp(ty, Rvalue::Ref(BorrowKind::Shared, place)))
    }

    /// The array or slice in `place`, or behind the reference in it, as a slice, with the
    /// type of its elements.
    fn slice(&mut self, mut place: Place) -> (Operand, Ty) {
        if let Ty::Ref(..) = place_ty(&place, self.locals) {
            place.projection.push(PlaceElem::Deref);
        }
        let ty = place_ty(&place, self.locals);
        let reference = self.reference(place);
        match ty {
            Ty::Array(elem, _) => {
                let slice = Ty::shared_ref(Ty::Slice(elem.clone()));
                let rvalue = Rvalue::PointerCoercion(reference, slice.clone());
                (Operand::Copy(self.temp(slice, rvalue)), *elem)
            }
            Ty::Slice(elem) => (reference, *elem),
            other => unreachable!("comparing {other:?} as a slice"),
        }
    }
}

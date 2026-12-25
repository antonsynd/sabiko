//! Lowering of calls of the comparison traits' methods whose implementation is built in
//! (decision 126): the primitives, references, arrays and slices have theirs as rules of
//! the trait solver (`ItemTypes::builtin_impl`), without an `impl` block to call.
//! Monomorphisation, where every type is known, makes each such call what that block
//! would do: the operator for two primitives, the referents' own comparison for two
//! references, and for the rest a call of a private function of `library/core/cmp.sabi`.

use sabiko_diagnostics::{Diagnostic, DiagnosticSink, ErrorCode};
use sabiko_resolve::{CoreItem, DefId, PrimTy, ResolveResults};
use sabiko_span::Span;
use sabiko_types::traits::BuiltinTrait;
use sabiko_types::{Mutability, Ty, TypeckResults};

use crate::mono::place_ty;
use crate::{
    BinOp, BorrowKind, LocalDecl, LocalKind, Operand, Place, PlaceElem, Rvalue, Statement,
    StatementKind, Terminator, TerminatorKind,
};

/// The operator the method `name` of a comparison trait is for two primitives; `None` for
/// `partial_cmp` and `cmp`.
fn operator(name: &str) -> Option<BinOp> {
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
/// a method of a comparison trait whose implementation is built in. The trait's calls are
/// resolved already ([`sabiko_types::ItemTypes::resolve_trait_call`]) and the generic
/// arguments are concrete. A tuple's comparison needs a generated body (a later part of
/// #117): E0500.
pub(crate) fn lower(
    term: &mut Terminator,
    statements: &mut Vec<Statement>,
    locals: &mut Vec<LocalDecl>,
    resolve: &ResolveResults,
    typeck: &TypeckResults,
    sink: &mut DiagnosticSink,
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
            let float = matches!(generic_args[0], Ty::Prim(p) if p.is_float());
            *func = core(match (name, str_) {
                ("cmp", true) => CoreItem::StrCmp,
                ("cmp", false) => CoreItem::PrimCmp,
                (_, true) => CoreItem::StrPartialCmp,
                (_, false) if float => CoreItem::FloatPartialCmp,
                (_, false) => CoreItem::PrimPartialCmp,
            });
            // The functions for `str` are not generic; the others are for one type.
            generic_args.truncate(usize::from(!str_));
            *args = values.map(|v| block.reference(v)).into();
        }
        Ty::Tuple(_) => {
            sink.emit(tuple_unsupported(&generic_args[0], name, resolve, span));
            term.kind = TerminatorKind::Unreachable;
        }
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

/// Whether `func` is a comparison trait's method that a built-in implementation provides
/// at the generic arguments `args`.
fn is_builtin(func: DefId, args: &[Ty], resolve: &ResolveResults, typeck: &TypeckResults) -> bool {
    let items = &typeck.items;
    let Some(tr) = resolve.def(func).parent else {
        return false;
    };
    items
        .builtin_trait(tr)
        .is_some_and(BuiltinTrait::is_comparison)
        && args
            .split_first()
            .is_some_and(|(ty, rest)| items.builtin_goals(ty, tr, rest).is_some())
}

/// E0500 for the comparison of tuples of type `ty` with the method `name` at `span`.
fn tuple_unsupported(ty: &Ty, name: &str, resolve: &ResolveResults, span: Span) -> Diagnostic {
    Diagnostic::error(
        ErrorCode::UNSUPPORTED_CODEGEN,
        format!(
            "not yet supported: comparing tuples (`{name}` of `{}`)",
            ty.display(resolve)
        ),
    )
    .with_label(span, "compared here")
    .with_note("comparing tuples element by element arrives with the comparison derives (#117); compare the elements for now")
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

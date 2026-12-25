//! Evaluation of `const` item initialisers.
//!
//! Constants are literals, arithmetic, comparisons, casts, tuples and arrays of these, their
//! elements and lengths, and references to other constants. Evaluation follows Rust's
//! compile-time semantics: overflow, division by zero and over-wide shifts are errors, casts
//! wrap or saturate like `as`.

// Two's-complement bit manipulation is the point of this module.
#![allow(
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use sabiko_ast::{BinOp, Expr, ExprKind, ItemKind, Lit, NodeId, SourceFile, Type, TypeKind, UnOp};
use sabiko_diagnostics::{Diagnostic, DiagnosticSink, ErrorCode};
use sabiko_resolve::{DefId, DefKind, PrimConst, PrimTy, Res, ResolveResults};
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_span::Span;

use crate::check::{check_trait_const_ty, strip_parens, BodyTypes, FnCtxt};
use crate::collect::{self, ArrayLens, ItemTypes};
use crate::ty::Ty;

/// A compile-time value. Signed integers use `Int`, unsigned `Uint`; the type is carried
/// alongside wherever the value is used.
#[derive(Clone, Debug, PartialEq)]
pub enum ConstValue {
    Int(i128),
    Uint(u128),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(String),
    Unit,
    /// A tuple of constants (#50), lowered to a tuple aggregate where it is used.
    Tuple(Vec<ConstValue>),
    /// An array of constants (#45, decision 124), shared by the uses of the constant.
    Array(Rc<[ConstValue]>),
    /// `[value; N]`: the element once, so that `[0; 1 << 30]` costs no more than `[0; 2]`.
    Repeat(Rc<ConstValue>, u64),
    /// A trait's associated constant at generic arguments (its `Self`) that hold a type
    /// parameter: MIR of a generic function only; monomorphisation evaluates it at each
    /// instance (#116).
    Unevaluated(DefId, Vec<Ty>),
}

/// How many values one constant may hold, a repeated element counted once. A larger one is
/// E0315: each value of a constant is instructions in the program, and constants of
/// constants grow exponentially with their source.
pub const MAX_CONST_VALUES: usize = 1 << 16;

/// The most bytes a constant may take ([`byte_size`]): the most a field may in .NET, whose
/// runtime refuses to load the type otherwise. rustc evaluates what it has memory for.
const MAX_CONST_BYTES: u128 = (1 << 27) - 8;

/// How many bytes a value of the constant's type `ty` takes at run time, at most; 0 for a
/// type no constant has a value of.
#[must_use]
pub fn byte_size(ty: &Ty) -> u128 {
    match ty {
        Ty::Prim(PrimTy::Bool) => 1,
        Ty::Prim(PrimTy::Str) | Ty::Ref(..) => 16,
        Ty::Prim(p) => p.int_bits().map_or(8, |bits| u128::from(bits / 8)),
        // Its padding depends on the elements' alignment, at most 16.
        Ty::Tuple(elems) => elems.iter().fold(0, |sum, e| {
            byte_size(e).saturating_add(15).saturating_add(sum) / 16 * 16
        }),
        Ty::Array(elem, n) => byte_size(elem).saturating_mul(u128::from(*n)),
        _ => 0,
    }
}

impl ConstValue {
    /// The number of values this one is made of, itself included and a repeated element
    /// counted once; `None` above `limit`.
    #[must_use]
    pub fn size_within(&self, limit: usize) -> Option<usize> {
        let nested: &[ConstValue] = match self {
            ConstValue::Tuple(values) => values,
            ConstValue::Array(values) => values,
            ConstValue::Repeat(value, _) => std::slice::from_ref(&**value),
            _ => &[],
        };
        let mut left = limit.checked_sub(1)?;
        for value in nested {
            left -= value.size_within(left)?;
        }
        Some(limit - left)
    }

    /// Renders the value the way the MIR printer shows constants: `1_i32`, `true`, `"s"`.
    #[must_use]
    pub fn render(&self, ty: &Ty, resolve: &ResolveResults) -> String {
        match self {
            ConstValue::Int(v) => format!("{v}_{}", ty.display(resolve)),
            ConstValue::Uint(v) => format!("{v}_{}", ty.display(resolve)),
            ConstValue::Float(v) => {
                let mut s = format!("{v:?}");
                if !s.contains(['.', 'e', 'N', 'i']) {
                    s.push_str(".0");
                }
                format!("{s}_{}", ty.display(resolve))
            }
            ConstValue::Bool(b) => b.to_string(),
            ConstValue::Char(c) => format!("{c:?}"),
            ConstValue::Str(s) => format!("{s:?}"),
            ConstValue::Unit => "()".to_owned(),
            ConstValue::Unevaluated(def, args) => {
                let tr = resolve
                    .def(*def)
                    .parent
                    .map_or(String::new(), |t| resolve.def(t).name.clone());
                let self_ty = args.first().map_or(String::new(), |t| t.display(resolve));
                format!("<{self_ty} as {tr}>::{}", resolve.def(*def).name)
            }
            ConstValue::Tuple(elems) => {
                let tys: &[Ty] = match ty {
                    Ty::Tuple(tys) => tys,
                    _ => &[],
                };
                let parts: Vec<String> = elems
                    .iter()
                    .enumerate()
                    .map(|(i, e)| e.render(tys.get(i).unwrap_or(&Ty::Error), resolve))
                    .collect();
                if parts.len() == 1 {
                    format!("({},)", parts[0])
                } else {
                    format!("({})", parts.join(", "))
                }
            }
            ConstValue::Array(values) => {
                let elem = elem_ty(ty);
                let parts: Vec<String> = values.iter().map(|v| v.render(elem, resolve)).collect();
                format!("[{}]", parts.join(", "))
            }
            ConstValue::Repeat(value, n) => {
                format!("[{}; {n}]", value.render(elem_ty(ty), resolve))
            }
        }
    }
}

struct ConstError {
    span: Span,
    code: sabiko_diagnostics::ErrorCode,
    message: String,
    /// The cause was already reported (a referenced constant failed); say nothing more.
    silent: bool,
}

fn non_const(span: Span, what: &str) -> ConstError {
    ConstError {
        span,
        code: ErrorCode::NON_CONSTANT_EXPRESSION,
        message: format!("{what} cannot be used in constants yet"),
        silent: false,
    }
}

fn failed(span: Span, message: impl Into<String>) -> ConstError {
    ConstError {
        span,
        code: ErrorCode::CONST_EVAL_FAILED,
        message: message.into(),
        silent: false,
    }
}

/// The values of the instance constants evaluated so far, `None` for one that failed.
pub(crate) type InstanceCache = HashMap<(DefId, Vec<Ty>), Option<ConstValue>>;

/// The element type of the array type `ty`.
fn elem_ty(ty: &Ty) -> &Ty {
    match ty {
        Ty::Array(elem, _) => elem,
        _ => &Ty::Error,
    }
}

/// What evaluating a constant may read: the initialisers of the constants of traits and
/// trait `impl` blocks, evaluated at each instance a use names (#116), the values evaluated
/// before, the trait `impl` blocks that select an associated constant, and, while the
/// `const` items themselves are evaluated, those not yet evaluated.
#[derive(Clone, Copy)]
pub(crate) struct ConstCx<'a, 'b> {
    pub resolve: &'a ResolveResults,
    pub items: &'a ItemTypes,
    pub bodies: &'a HashMap<DefId, (&'b Expr, &'b BodyTypes)>,
    pub values: &'a HashMap<DefId, ConstValue>,
    /// The `const` items, checked and evaluated as they are needed; `None` once they all
    /// were (`values`), when one missing there failed.
    pub queries: Option<&'a ConstQueries<'b>>,
}

/// A constant or explicit discriminant to check: its initialiser, and what gives its type.
struct Pending<'b> {
    /// `None` for a required constant of a trait.
    value: Option<&'b Expr>,
    /// The type a `const` item declares; `None` for a discriminant, an `isize`.
    ty: Option<&'b Type>,
}

/// The constants of a program on the way to their values, computed on demand (decision
/// 124), since each may need any other first: the type of `const T: [i32; N]` the value of
/// `N`, and the value of `const M: usize = T.len();` the type of `T`.
#[derive(Default)]
pub(crate) struct ConstQueries<'b> {
    pending: HashMap<DefId, Pending<'b>>,
    bodies: RefCell<HashMap<DefId, Rc<BodyTypes>>>,
    /// The bodies being checked and the lengths being evaluated, to find cycles.
    checking: RefCell<HashSet<DefId>>,
    measuring: RefCell<HashSet<NodeId>>,
    lens: RefCell<ArrayLens>,
    /// The types of the constants whose types hold arrays.
    tys: RefCell<HashMap<DefId, Ty>>,
    /// The lengths evaluated so far, those that failed included.
    measured: RefCell<HashSet<NodeId>>,
    /// The lengths that failed or are not those the signatures were collected with.
    unsettled: RefCell<Vec<Span>>,
    /// Whether the signatures' lengths are being evaluated, on signatures that are not all
    /// known ([`crate::signature_lens`]), and what is drawn from one that is not is dropped.
    provisional: bool,
    /// The constants whose type or value waits for a signature not known in this round, so
    /// that a chain of them is followed once.
    waiting: RefCell<HashSet<Instance>>,
    /// Whether a chain was reported as too deep.
    too_deep: Cell<bool>,
    waiting_tys: RefCell<HashSet<DefId>>,
    state: RefCell<EvalState>,
}

impl<'b> ConstQueries<'b> {
    /// The constants and explicit discriminants of `file`, none of them evaluated:
    /// `provisional` to evaluate the lengths of its signatures, else to check them against
    /// the signatures these gave.
    pub(crate) fn new(file: &'b SourceFile, resolve: &ResolveResults, provisional: bool) -> Self {
        let mut pending = HashMap::default();
        for top in &file.items {
            let members = match &top.kind {
                ItemKind::Impl(imp) => &imp.items[..],
                ItemKind::Trait(t) => &t.items[..],
                _ => &[][..],
            };
            for item in std::iter::once(top).chain(members) {
                match &item.kind {
                    ItemKind::Const(c) => {
                        pending.insert(
                            resolve.def_of_item(item.id),
                            Pending {
                                value: c.value.as_ref(),
                                ty: Some(&c.ty),
                            },
                        );
                    }
                    ItemKind::Enum(e) => {
                        let def = resolve.def_of_item(item.id);
                        for v in &e.variants {
                            if let (Some(value), Some(vdef)) =
                                (&v.discriminant, crate::variant_def(resolve, def, v))
                            {
                                pending.insert(
                                    vdef,
                                    Pending {
                                        value: Some(value),
                                        ty: None,
                                    },
                                );
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut state = EvalState::default();
        for (def, c) in resolve.prim_consts() {
            state.done.insert((def, Vec::new()), prim_const(c).1);
        }
        Self {
            pending,
            state: RefCell::new(state),
            provisional,
            ..Self::default()
        }
    }

    /// The constants and discriminants, in a fixed order.
    fn defs(&self) -> Vec<DefId> {
        let mut defs: Vec<DefId> = self.pending.keys().copied().collect();
        defs.sort();
        defs
    }

    /// The evaluated lengths of the signatures' arrays.
    pub(crate) fn lens(&self) -> ArrayLens {
        self.lens.borrow().clone()
    }

    /// Sets the lengths known and what `Self` names in the trait `impl` blocks of `items`,
    /// collected with them.
    pub(crate) fn set_lens(&self, mut lens: ArrayLens, items: &ItemTypes) {
        lens.set_names(items);
        self.lens.replace(lens);
        self.waiting.borrow_mut().clear();
        self.waiting_tys.borrow_mut().clear();
    }

    /// Reports, once for a program, that `what`, needed at `span`, is nested too deep. The
    /// rest of a longer chain, evaluated afterwards on its own, may be too deep again.
    fn too_deep(&self, what: &str, span: Span, sink: &mut DiagnosticSink) {
        if !self.too_deep.replace(true) {
            sink.emit(too_deep(what, span));
        }
    }

    /// Whether the evaluation of a length failed.
    pub(crate) fn has_failed_lens(&self) -> bool {
        self.measured.borrow().len() > self.lens.borrow().count()
    }

    /// Reports that the lengths `left` depend on themselves, at the first of them, and
    /// evaluates none of them.
    pub(crate) fn reject_lens(&self, left: &[(&Expr, bool)], sink: &mut DiagnosticSink) {
        if let Some((first, _)) = left.first() {
            sink.emit(signature_cycle(first.span));
        }
        let ids = left.iter().map(|(len, _)| len.id);
        self.measured.borrow_mut().extend(ids);
    }

    /// The initialisers, and the tables of the bodies checked.
    pub(crate) fn into_bodies(self) -> HashMap<DefId, (&'b Expr, BodyTypes)> {
        let pending = self.pending;
        self.bodies
            .into_inner()
            .into_iter()
            .filter_map(|(def, body)| {
                Some((def, (pending[&def].value?, Rc::unwrap_or_clone(body))))
            })
            .collect()
    }
}

impl<'b> ConstCx<'_, 'b> {
    /// The initialiser of `def` and its table, checked now if it was not yet; `None` for a
    /// constant without one, and, reported, for one whose check needs its own value.
    fn body(
        &self,
        def: DefId,
        use_span: Option<Span>,
        sink: &mut DiagnosticSink,
    ) -> Option<(&'b Expr, Body<'b>)> {
        let Some(queries) = self.queries else {
            let &(expr, body) = self.bodies.get(&def)?;
            return Some((expr, Body::Checked(body)));
        };
        let pending = queries.pending.get(&def)?;
        let value = pending.value?;
        if self.undecided() {
            return None;
        }
        if let Some(body) = queries.bodies.borrow().get(&def) {
            return Some((value, Body::Now(body.clone())));
        }
        if !queries.checking.borrow_mut().insert(def) {
            let span = use_span.unwrap_or(value.span);
            sink.emit(const_cycle(self.resolve, def, span));
            return None;
        }
        let ty = match pending.ty {
            Some(_) => self.const_ty(def, sink),
            None => Ty::Prim(PrimTy::Isize),
        };
        let cx = FnCtxt::new(self, sink, ty).for_item(def);
        let body = if is_assoc_const(self.resolve, def) {
            cx.check_assoc_const(value, def)
        } else {
            cx.check_const(value)
        };
        queries.checking.borrow_mut().remove(&def);
        if self.undecided() {
            return None;
        }
        let mut body = body;
        if !body.has_errors {
            for (span, ty) in dropped_temporaries(self, def, value, &body) {
                body.has_errors = true;
                sink.emit(
                    Diagnostic::error(
                        ErrorCode::NON_CONSTANT_EXPRESSION,
                        format!(
                            "destructor of `{}` cannot be evaluated in a constant",
                            ty.display(self.resolve)
                        ),
                    )
                    .with_label(span, "this temporary is dropped here"),
                );
            }
        }
        let body = Rc::new(body);
        queries.bodies.borrow_mut().insert(def, body.clone());
        Some((value, Body::Now(body)))
    }

    /// The type of the constant `def`. While the lengths of the signatures' arrays are being
    /// evaluated, those of this type are evaluated first.
    pub(crate) fn const_ty(&self, def: DefId, sink: &mut DiagnosticSink) -> Ty {
        let known = self.items.const_ty(def);
        let (Some(queries), true) = (self.queries, known.references_error()) else {
            return known.clone();
        };
        let Some(ty) = queries.pending.get(&def).and_then(|p| p.ty) else {
            return known.clone();
        };
        if let Some(ty) = queries.tys.borrow().get(&def) {
            return ty.clone();
        }
        if queries.waiting_tys.borrow().contains(&def) {
            self.items.note_unknown();
            return known.clone();
        }
        for len in array_lens(ty) {
            self.eval_type_len(len, self.resolve.is_prelude(def), sink);
        }
        let ty = collect::lower_sig_type(ty, self.resolve, &queries.lens.borrow());
        let env = self.items.param_env(def);
        let ty = self.items.normalize(&ty, env).unwrap_or(Ty::Error);
        if ty.references_error() {
            // Through `Self` or `Self::Item` it may be a type not known yet, not one that
            // failed.
            if let Some(parent) = self.resolve.def(def).parent {
                self.items.read_unknown_def(parent);
            }
        }
        if self.undecided() {
            queries.waiting_tys.borrow_mut().insert(def);
            return ty;
        }
        queries.tys.borrow_mut().insert(def, ty.clone());
        ty
    }

    /// Whether the lengths of the signatures are being evaluated and an answer was drawn
    /// from a signature that is not known yet: what follows from it is dropped, and the
    /// length waits until more is known.
    fn undecided(&self) -> bool {
        self.queries.is_some_and(|q| q.provisional) && self.items.read_unknown()
    }

    /// Counts `levels` more, or less, of the nesting [`MAX_CONST_DEPTH`] limits.
    pub(crate) fn nest(&self, levels: usize) {
        if let Some(queries) = self.queries {
            queries.state.borrow_mut().depth += levels;
        }
    }

    pub(crate) fn unnest(&self, levels: usize) {
        if let Some(queries) = self.queries {
            queries.state.borrow_mut().depth -= levels;
        }
    }

    /// Checks and evaluates `len`, the length of an array in the type of a signature, if it
    /// was not evaluated yet.
    pub(crate) fn eval_type_len(&self, len: &Expr, in_prelude: bool, sink: &mut DiagnosticSink) {
        let queries = self
            .queries
            .expect("signatures are measured with the constants");
        if queries.measured.borrow().contains(&len.id) || self.undecided() {
            return;
        }
        if !queries.measuring.borrow_mut().insert(len.id) {
            // Failed, whatever value it comes to: `[1; 2]` has one as the value of a constant
            // of an unknown type.
            queries.measured.borrow_mut().insert(len.id);
            sink.emit(
                Diagnostic::error(
                    ErrorCode::CONST_EVAL_FAILED,
                    "cycle detected when evaluating an array length",
                )
                .with_label(len.span, "this length depends on itself"),
            );
            return;
        }
        if queries.state.borrow().depth > MAX_CONST_DEPTH {
            queries.too_deep("an array length", len.span, sink);
            queries.measured.borrow_mut().insert(len.id);
            queries.measuring.borrow_mut().remove(&len.id);
            return;
        }
        self.nest(CONST_DEPTH);
        let body = FnCtxt::new(self, sink, Ty::Prim(PrimTy::Usize))
            .in_prelude(in_prelude)
            .check_const(len);
        let value = (!body.has_errors)
            .then(|| eval_len(self, len, &body, sink))
            .flatten();
        self.unnest(CONST_DEPTH);
        queries.measuring.borrow_mut().remove(&len.id);
        if self.undecided() {
            return;
        }
        let is_cyclic = !queries.measured.borrow_mut().insert(len.id);
        let value = value.filter(|_| !is_cyclic);
        let known = queries.lens.borrow().get(len.id).copied();
        if !queries.provisional && (value.is_none() || value != known) {
            queries.unsettled.borrow_mut().push(len.span);
        }
        if let (Some(n), None) = (value, known) {
            queries.lens.borrow_mut().insert(len.id, n);
        }
    }

    /// Reports the lengths that did not come out, on the signatures they led to, as they
    /// went in, unless an error explains it: a signature that decides the value of a length
    /// (the type or a bound of an `impl` block, by which an associated constant is
    /// selected) depends on that length.
    pub(crate) fn check_settled(&self, sink: &mut DiagnosticSink) {
        let queries = self.queries.expect("the lengths of the signatures");
        if sink.has_errors() {
            return;
        }
        for &span in queries.unsettled.borrow().iter() {
            sink.emit(signature_cycle(span));
        }
    }
}

/// The lengths of the arrays in the type `root`, in source order.
pub(crate) fn array_lens(root: &Type) -> Vec<&Expr> {
    let mut lens = Vec::new();
    let mut stack = vec![root];
    while let Some(ty) = stack.pop() {
        match &ty.kind {
            TypeKind::Array(elem, len) => {
                lens.push(&**len);
                stack.push(elem);
            }
            TypeKind::Slice(inner) | TypeKind::Ref { inner, .. } => stack.push(inner),
            TypeKind::Tuple(elems) => stack.extend(elems.iter().rev()),
            // The generic arguments of a struct or enum: `Option<[i32; 3]>` (#137).
            TypeKind::Path(path) => stack.extend(
                path.generic_args
                    .iter()
                    .rev()
                    .flat_map(|a| a.args.iter().rev()),
            ),
            TypeKind::Unit | TypeKind::Never | TypeKind::Infer => {}
        }
    }
    lens
}

/// The table of a constant's body: one checked before, or one of [`ConstQueries`].
enum Body<'b> {
    Checked(&'b BodyTypes),
    Now(Rc<BodyTypes>),
}

impl std::ops::Deref for Body<'_> {
    type Target = BodyTypes;

    fn deref(&self) -> &BodyTypes {
        match self {
            Body::Checked(body) => body,
            Body::Now(body) => body,
        }
    }
}

/// The temporaries in the constant `value` that are dropped as it is evaluated and whose
/// type has drop glue, or may have (a type parameter), which rustc rejects (E0493): an
/// array or a tuple that only an element, a field or the length is read of, whatever is
/// moved out of it, and the value of a repeat of none, unless it is a constant's path.
fn dropped_temporaries(
    cx: &ConstCx,
    def: DefId,
    value: &Expr,
    body: &BodyTypes,
) -> Vec<(Span, Ty)> {
    // A type parameter with a `Copy` bound has no drop glue: `()` stands for it.
    let env = cx.items.param_env(def);
    let mut copies = cx.resolve.generics(def).to_vec();
    copies.retain(|&p| cx.items.is_copy_in(&Ty::Param(p), env));
    let units = vec![Ty::Unit; copies.len()];
    let needs_drop = |ty: &Ty| cx.items.needs_drop(&ty.subst(&copies, &units));
    let mut found = Vec::new();
    // Each expression, and whether it is read as a place.
    let mut stack = vec![(value, false)];
    while let Some((expr, place)) = stack.pop() {
        let is_dropped = match &expr.kind {
            ExprKind::Paren(inner) => {
                stack.push((inner, place));
                false
            }
            ExprKind::Field(base, _) => {
                stack.push((base, true));
                false
            }
            ExprKind::Index(base, index) => {
                stack.extend([(&**index, false), (base, true)]);
                false
            }
            ExprKind::Tuple(elems) | ExprKind::Array(elems) => {
                stack.extend(elems.iter().rev().map(|e| (e, false)));
                place
            }
            ExprKind::Repeat(elem, _) => {
                let path = matches!(strip_parens(elem).kind, ExprKind::Path(_));
                if body.repeat_counts.get(&expr.id) == Some(&0) && !path {
                    let elem = strip_parens(elem);
                    let ty = body.expr_ty(elem.id);
                    if needs_drop(ty) {
                        found.push((elem.span, ty.clone()));
                    }
                }
                stack.push((elem, false));
                place
            }
            ExprKind::MethodCall { receiver, .. } => {
                stack.push((receiver, true));
                place
            }
            ExprKind::Unary(_, operand) | ExprKind::Cast(operand, _) => {
                stack.push((operand, false));
                place
            }
            ExprKind::Binary(_, lhs, rhs) => {
                stack.extend([(&**rhs, false), (lhs, false)]);
                place
            }
            _ => place,
        };
        // Other expressions need not have a type (the range in `A[1..]`).
        if is_dropped && needs_drop(body.expr_ty(expr.id)) {
            found.push((expr.span, body.expr_ty(expr.id).clone()));
        }
    }
    found
}

/// The length at `span` decides which signatures it is evaluated from.
fn signature_cycle(span: Span) -> Diagnostic {
    Diagnostic::error(
        ErrorCode::CONST_EVAL_FAILED,
        "cycle detected when evaluating an array length",
    )
    .with_label(
        span,
        "the signatures this length is evaluated from depend on it",
    )
}

/// `what`, needed at `span`, is nested deeper than [`MAX_CONST_DEPTH`].
fn too_deep(what: &str, span: Span) -> Diagnostic {
    Diagnostic::error(
        ErrorCode::CONST_EVAL_FAILED,
        format!("reached the depth limit while evaluating {what}"),
    )
    .with_label(span, "needed by a chain of constants that is too long")
}

/// The value of the constant `def`, used at `span`, depends on itself (rustc's E0391).
fn const_cycle(resolve: &ResolveResults, def: DefId, span: Span) -> Diagnostic {
    let name = &resolve.def(def).name;
    Diagnostic::error(
        ErrorCode::CONST_EVAL_FAILED,
        format!("cycle detected when evaluating constant `{name}`"),
    )
    .with_label(span, "cyclic reference")
    .with_label(resolve.def(def).span, format!("`{name}` defined here"))
}

/// Whether `def` is a constant evaluated at the instance a use names rather than once
/// (decision 85): one of a trait, of a trait `impl` block, or of a generic struct's or
/// enum's `impl` block.
#[must_use]
pub fn is_assoc_const(resolve: &ResolveResults, def: DefId) -> bool {
    resolve.def(def).kind == DefKind::Const
        && (matches!(
            resolve.parent_kind(def),
            Some(DefKind::Trait | DefKind::Impl)
        ) || !resolve.generics(def).is_empty())
}

/// Checks every constant and explicit discriminant of `cx.queries` and evaluates every one
/// but those of traits and trait `impl` blocks (keyed by the `const` item's `DefId`), in
/// dependency order, reporting failures once per constant.
pub(crate) fn eval_all(cx: &ConstCx, sink: &mut DiagnosticSink) -> HashMap<DefId, ConstValue> {
    let queries = cx.queries.expect("the constants are not evaluated yet");
    let defs = queries.defs();
    for &def in &defs {
        cx.body(def, None, sink);
        if let Some(ty) = queries.pending[&def].ty {
            check_trait_const_ty(
                cx.resolve,
                cx.items,
                def,
                cx.items.const_ty(def),
                ty.span,
                sink,
            );
        }
    }
    let local = RefCell::default();
    let mut ev = Evaluator::new(cx, &local, sink);
    for def in defs {
        if !is_assoc_const(cx.resolve, def) {
            ev.eval_const(def, Vec::new(), None);
        }
    }
    let mut state = queries.state.borrow_mut();
    std::mem::take(&mut state.done)
        .into_iter()
        .filter(|((def, _), _)| !is_assoc_const(cx.resolve, *def))
        .map(|((def, _), v)| (def, v))
        .collect()
}

/// The value of the trait constant `def` at the type `args[0]` (#116): the implementing
/// block's constant, or the trait's default. `None` when evaluation failed, which was
/// reported (once: `failed` remembers it).
pub(crate) fn eval_instance(
    cx: &ConstCx,
    def: DefId,
    args: Vec<Ty>,
    cache: &mut InstanceCache,
    sink: &mut DiagnosticSink,
) -> Option<ConstValue> {
    if let Some(v) = cache.get(&(def, args.clone())) {
        return v.clone();
    }
    let local = RefCell::default();
    let mut ev = Evaluator::new(cx, &local, sink);
    let v = ev.eval_instance(def, &args, None).ok();
    cache.insert((def, args), v.clone());
    v
}

/// Evaluates an array length (or repeat count), type-checked as a `usize` constant into
/// `body`. A constant that failed was reported with its item and fails this silently.
/// Reports overflow and the like at the length, and a length that depends on a type
/// parameter (E0345).
pub(crate) fn eval_len(
    cx: &ConstCx,
    expr: &Expr,
    body: &BodyTypes,
    sink: &mut DiagnosticSink,
) -> Option<u64> {
    let local = RefCell::default();
    let mut ev = Evaluator::new(cx, &local, sink);
    match ev.eval(expr, body) {
        Ok(ConstValue::Uint(v)) => u64::try_from(v).ok(),
        Ok(_) => None,
        Err(e) => {
            if !e.silent {
                ev.sink.emit(
                    Diagnostic::error(e.code, e.message).with_label(e.span, "in this array length"),
                );
            }
            None
        }
    }
}

/// A constant, keyed by its definition and, for one of a trait or a trait `impl` block,
/// the generic arguments it is evaluated at (none for any other).
type Instance = (DefId, Vec<Ty>);

/// How deep the evaluation of one constant may nest, in expressions, through the constants
/// and the array lengths it needs, each [`CONST_DEPTH`] more: a deeper one is E0316. The
/// compiler's stack bounds it (`sabiko_driver`). It is more than any program rustc 1.99.1
/// accepts nests: that stops at about 125 constants, and its stack overflows at 120 of them
/// that each nest the next 45 times in `1 * (..)`, or 60 that do 100 times.
pub const MAX_CONST_DEPTH: usize = 14_000;

/// What a constant or an array length adds to the depth, beside its expressions.
const CONST_DEPTH: usize = 8;

/// The constants evaluated, being evaluated and failed (which was reported).
#[derive(Default)]
struct EvalState {
    /// How deep the constants being checked and evaluated are nested ([`MAX_CONST_DEPTH`]).
    depth: usize,
    done: HashMap<Instance, ConstValue>,
    visiting: HashSet<Instance>,
    failed: HashSet<Instance>,
}

struct Evaluator<'a, 'b, 'c> {
    cx: &'a ConstCx<'a, 'b>,
    /// That of `cx.queries`, which the evaluations it starts share, or one of its own.
    state: &'a RefCell<EvalState>,
    /// The type parameters of the constant being evaluated and the types they stand for.
    subst: (Vec<DefId>, Vec<Ty>),
    sink: &'c mut DiagnosticSink,
}

fn silent(span: Span) -> ConstError {
    ConstError {
        span,
        code: ErrorCode::CONST_EVAL_FAILED,
        message: String::new(),
        silent: true,
    }
}

impl<'a, 'b, 'c> Evaluator<'a, 'b, 'c> {
    /// `local` is the state of an evaluation after the `const` items'.
    fn new(
        cx: &'a ConstCx<'a, 'b>,
        local: &'a RefCell<EvalState>,
        sink: &'c mut DiagnosticSink,
    ) -> Self {
        Evaluator {
            cx,
            state: cx.queries.map_or(local, |q| &q.state),
            subst: (Vec::new(), Vec::new()),
            sink,
        }
    }

    /// The value of the use of the trait constant `def` at `args` (`Self` first): the
    /// constant of the `impl` block for that type, at the block's arguments, or the
    /// trait's default at `args`.
    fn eval_instance(
        &mut self,
        def: DefId,
        args: &[Ty],
        use_span: Option<Span>,
    ) -> Result<ConstValue, ConstError> {
        let span = use_span.unwrap_or_else(|| self.cx.resolve.def(def).span);
        let resolve = self.cx.resolve;
        let mut target = (def, args.to_vec());
        if resolve.parent_kind(def) == Some(DefKind::Trait) {
            let tr = resolve.def(def).parent.expect("a trait member");
            self.cx.items.read_unknown_coherence(tr);
            let Some((imp, impl_args)) = self.cx.items.select_member_impl(tr, args) else {
                // Type checking reported the unsatisfied bound.
                return Err(silent(span));
            };
            if let Some(c) = resolve
                .impl_item(imp.def, &resolve.def(def).name)
                .filter(|&c| resolve.def(c).kind == DefKind::Const)
            {
                target = (c, impl_args);
            }
        }
        self.eval_const(target.0, target.1, use_span)
            .ok_or_else(|| silent(span))
    }

    /// `use_span`: where this constant is referenced from, for cycle errors.
    fn eval_const(
        &mut self,
        def: DefId,
        args: Vec<Ty>,
        use_span: Option<Span>,
    ) -> Option<ConstValue> {
        if args.is_empty() {
            if let Some(v) = self.cx.values.get(&def) {
                return Some(v.clone());
            }
        }
        let key = (def, args);
        if let Some(v) = self.state.borrow().done.get(&key) {
            return Some(v.clone());
        }
        if self.state.borrow().failed.contains(&key) || self.cx.undecided() {
            return None;
        }
        if let Some(queries) = self.cx.queries {
            if queries.waiting.borrow().contains(&key) {
                self.cx.items.note_unknown();
                return None;
            }
        }
        let assoc = is_assoc_const(self.cx.resolve, def);
        if self.cx.queries.is_none() && !assoc {
            // Evaluated with every `const` item: this one failed, and was reported.
            return None;
        }
        if self.state.borrow().depth > MAX_CONST_DEPTH {
            let info = self.cx.resolve.def(def);
            let what = format!("constant `{}`", info.name);
            let span = use_span.unwrap_or(info.span);
            match self.cx.queries {
                Some(queries) => queries.too_deep(&what, span, self.sink),
                None => self.sink.emit(too_deep(&what, span)),
            }
            self.state.borrow_mut().failed.insert(key);
            return None;
        }
        self.state.borrow_mut().depth += CONST_DEPTH;
        let value = self.eval_new(key.clone(), assoc, use_span);
        self.state.borrow_mut().depth -= CONST_DEPTH;
        if let Some(queries) = self.cx.queries.filter(|_| self.cx.undecided()) {
            queries.waiting.borrow_mut().insert(key);
        }
        value
    }

    /// [`Self::eval_const`] for a constant evaluated for the first time.
    fn eval_new(
        &mut self,
        key: Instance,
        assoc: bool,
        use_span: Option<Span>,
    ) -> Option<ConstValue> {
        let def = key.0;
        let Some((expr, body)) = self.cx.body(def, use_span, self.sink) else {
            if !self.cx.undecided() {
                self.state.borrow_mut().failed.insert(key);
            }
            return None;
        };
        if body.has_errors {
            self.state.borrow_mut().failed.insert(key);
            return None;
        }
        if !self.state.borrow_mut().visiting.insert(key.clone()) {
            let span = use_span.unwrap_or(expr.span);
            self.sink.emit(const_cycle(self.cx.resolve, def, span));
            self.state.borrow_mut().failed.insert(key);
            return None;
        }
        let generics = if assoc {
            self.cx.resolve.generics(def).to_vec()
        } else {
            Vec::new()
        };
        let outer = std::mem::replace(&mut self.subst, (generics, key.1.clone()));
        let result = self.eval(expr, &body);
        self.subst = outer;
        self.state.borrow_mut().visiting.remove(&key);
        if self.cx.undecided() {
            return None;
        }
        match result {
            Ok(v) => {
                self.state.borrow_mut().done.insert(key, v.clone());
                Some(v)
            }
            Err(e) => {
                if !e.silent {
                    let mut d =
                        Diagnostic::error(e.code, e.message).with_label(e.span, "in this constant");
                    if assoc {
                        d = d.with_note(format!(
                            "while evaluating `{}`",
                            self.instance_name(def, &key.1)
                        ));
                    }
                    self.sink.emit(d);
                }
                self.state.borrow_mut().failed.insert(key);
                None
            }
        }
    }

    /// `<S as Trait>::N`: the constant `def` of a trait or a trait `impl` block at `args`.
    fn instance_name(&self, def: DefId, args: &[Ty]) -> String {
        let resolve = self.cx.resolve;
        let name = &resolve.def(def).name;
        let Some(parent) = resolve.def(def).parent else {
            return name.clone();
        };
        let items = &self.cx.items;
        let (self_ty, tr, trait_args) = if resolve.def(parent).kind == DefKind::Trait {
            let n = items.trait_param_count(parent);
            let trait_args = args.get(1..=n).map_or(Vec::new(), <[Ty]>::to_vec);
            (
                args.first().cloned().unwrap_or(Ty::Error),
                Some(parent),
                trait_args,
            )
        } else {
            let generics = resolve.generics(parent);
            let ty = items.impl_self_ty(parent).subst(generics, args);
            let trait_args = items.impl_def(parent).map_or(Vec::new(), |imp| {
                imp.trait_args
                    .iter()
                    .map(|a| a.subst(generics, args))
                    .collect()
            });
            (ty, resolve.impl_trait(parent), trait_args)
        };
        let tr = tr.map_or(String::new(), |t| {
            crate::traits::trait_ref_str(resolve, t, &trait_args)
        });
        format!("<{} as {tr}>::{name}", self_ty.display(resolve))
    }

    /// The path `expr` naming the constant `def`.
    fn eval_path_const(
        &mut self,
        expr: &Expr,
        def: DefId,
        body: &BodyTypes,
    ) -> Result<ConstValue, ConstError> {
        if is_assoc_const(self.cx.resolve, def) {
            let args: Vec<Ty> = body
                .generic_args
                .get(&expr.id)
                .map(|args| args.iter().map(|t| self.instance_ty(t)).collect())
                .unwrap_or_default();
            if args.iter().any(Ty::is_error) {
                return Err(silent(expr.span));
            }
            if args.iter().any(|t| t.has_param() || t.has_infer()) {
                return Err(ConstError {
                    span: expr.span,
                    code: ErrorCode::GENERIC_CONST_EXPR,
                    message: "constant expression depends on a generic parameter".to_owned(),
                    silent: false,
                });
            }
            return self.eval_instance(def, &args, Some(expr.span));
        }
        self.eval_const(def, Vec::new(), Some(expr.span))
            .ok_or_else(|| silent(expr.span))
    }

    /// The type `ty` of the constant's body at the types it is evaluated at. An associated
    /// type that depends on a type parameter stays.
    fn instance_ty(&self, ty: &Ty) -> Ty {
        let ty = ty.subst(&self.subst.0, &self.subst.1);
        self.cx.items.normalize(&ty, &[]).unwrap_or(ty)
    }

    fn eval(&mut self, expr: &Expr, body: &BodyTypes) -> Result<ConstValue, ConstError> {
        self.state.borrow_mut().depth += 1;
        let value = self.eval_nested(expr, body);
        self.state.borrow_mut().depth -= 1;
        value
    }

    fn eval_nested(&mut self, expr: &Expr, body: &BodyTypes) -> Result<ConstValue, ConstError> {
        // A trait's constant has `Self`'s type where it is evaluated.
        let ty = self.instance_ty(body.expr_ty(expr.id));
        // An error type comes from a mistake reported elsewhere, such as an unresolved
        // declared type on a constant this one reads: fail without a second diagnostic.
        // Without such a mistake it is a signature's that is not known yet, as its array
        // lengths are being evaluated: that of a function or a struct, whose calls and
        // values are reported below.
        if ty.is_error() && (self.cx.queries.is_none() || self.sink.has_errors()) {
            return Err(silent(expr.span));
        }
        let v = self.eval_kind(expr, &ty, body)?;
        // Floats are computed in f64; an `f32` result must hold exactly what an f32 can.
        // Rounding each operation's f64 result is exact f32 arithmetic for `+ - * /`
        // (f64 has more than 2 * 24 + 2 bits) and `%` is exact in both.
        Ok(match (v, ty.as_prim()) {
            (ConstValue::Float(f), Some(PrimTy::F32)) => ConstValue::Float(f64::from(f as f32)),
            // Only where a value is put together: a constant read here was measured there.
            (v, _)
                if matches!(
                    expr.kind,
                    ExprKind::Tuple(_) | ExprKind::Array(_) | ExprKind::Repeat(..)
                ) =>
            {
                let limit = if v.size_within(MAX_CONST_VALUES).is_none() {
                    format!("{MAX_CONST_VALUES} values")
                } else if byte_size(&ty) > MAX_CONST_BYTES {
                    format!("{MAX_CONST_BYTES} bytes")
                } else {
                    return Ok(v);
                };
                return Err(ConstError {
                    span: expr.span,
                    code: ErrorCode::NON_CONSTANT_EXPRESSION,
                    message: format!("constants of more than {limit} are not supported yet"),
                    silent: false,
                });
            }
            (v, _) => v,
        })
    }

    #[allow(clippy::too_many_lines)]
    fn eval_kind(
        &mut self,
        expr: &Expr,
        ty: &Ty,
        body: &BodyTypes,
    ) -> Result<ConstValue, ConstError> {
        match &expr.kind {
            ExprKind::Lit(lit) => Ok(match lit {
                Lit::Int { value, .. } => int_from_u128(*value, ty),
                Lit::Float { text, .. } => {
                    let f = sabiko_lexer::literal::parse_float(text)
                        .map_err(|_| failed(expr.span, "invalid float literal"))?;
                    ConstValue::Float(f.value)
                }
                Lit::Bool(b) => ConstValue::Bool(*b),
                Lit::Char(c) => ConstValue::Char(*c),
                Lit::Str(s) => ConstValue::Str(s.clone()),
            }),
            ExprKind::Unit => Ok(ConstValue::Unit),
            ExprKind::Paren(inner) => self.eval(inner, body),
            ExprKind::Path(_) => match body.path_res(expr.id, self.cx.resolve.res(expr.id)) {
                Res::Def(d) if self.cx.resolve.def(d).kind == DefKind::Const => {
                    self.eval_path_const(expr, d, body)
                }
                Res::Def(d) if self.cx.resolve.def(d).kind == DefKind::Variant => {
                    Err(non_const(expr.span, "enum values"))
                }
                Res::Def(_) => Err(non_const(expr.span, "struct values")),
                Res::Local(_) => Err(non_const(expr.span, "local variables")),
                Res::Prim(_) | Res::AssocTy | Res::Err => Err(failed(expr.span, "unresolved name")),
            },
            ExprKind::Unary(op, operand) => {
                let v = self.eval(operand, body)?;
                let prim = ty.as_prim();
                match (op, v) {
                    // `-170141183460469231731687303715884105728i128`: the literal is
                    // `2^127`, read as `i128::MIN` (see `int_from_u128`), and its negation
                    // is `i128::MIN` itself.
                    (UnOp::Neg, ConstValue::Int(i128::MIN)) if is_int_literal(operand) => {
                        check_range(i128::MIN, prim, expr.span, "negate")
                    }
                    (UnOp::Neg, ConstValue::Int(i)) => {
                        let r = i
                            .checked_neg()
                            .ok_or_else(|| failed(expr.span, "attempt to negate with overflow"))?;
                        check_range(r, prim, expr.span, "negate")
                    }
                    (UnOp::Neg, ConstValue::Float(f)) => Ok(ConstValue::Float(-f)),
                    (UnOp::Not, ConstValue::Bool(b)) => Ok(ConstValue::Bool(!b)),
                    (UnOp::Not, ConstValue::Int(i)) => Ok(ConstValue::Int(!i)),
                    (UnOp::Not, ConstValue::Uint(u)) => {
                        let p = prim.ok_or_else(|| failed(expr.span, "untyped integer"))?;
                        Ok(ConstValue::Uint(truncate(!u, p)))
                    }
                    _ => Err(failed(expr.span, "invalid operand for unary operator")),
                }
            }
            ExprKind::Binary(op, lhs, rhs) => {
                let l = self.eval(lhs, body)?;
                // `&&` / `||` short-circuit.
                if let (BinOp::And, ConstValue::Bool(false)) | (BinOp::Or, ConstValue::Bool(true)) =
                    (op, &l)
                {
                    return Ok(l);
                }
                let r = self.eval(rhs, body)?;
                let operand_ty = body.expr_ty(lhs.id).as_prim();
                binary(*op, l, r, operand_ty, expr.span)
            }
            ExprKind::Cast(inner, _) => {
                let v = self.eval(inner, body)?;
                let from = body.expr_ty(inner.id).as_prim();
                let to = ty
                    .as_prim()
                    .ok_or_else(|| failed(expr.span, "invalid cast"))?;
                cast(&v, from, to).ok_or_else(|| failed(expr.span, "invalid cast"))
            }
            ExprKind::Block(_) => Err(non_const(expr.span, "blocks")),
            ExprKind::If { .. } => Err(non_const(expr.span, "`if` expressions")),
            ExprKind::Match { .. } | ExprKind::Let(..) => {
                Err(non_const(expr.span, "`match` expressions"))
            }
            // `T.len()`; `"abc".len()` counts UTF-16 code units, as at run time.
            ExprKind::MethodCall { receiver, .. } if body.len_calls.contains_key(&expr.id) => {
                let len = match self.eval(receiver, body)? {
                    ConstValue::Array(values) => values.len() as u128,
                    ConstValue::Repeat(_, n) => u128::from(n),
                    ConstValue::Str(s) => s.encode_utf16().count() as u128,
                    _ => return Err(non_const(expr.span, "function calls")),
                };
                Ok(ConstValue::Uint(len))
            }
            ExprKind::Call { .. } | ExprKind::MethodCall { .. } => {
                Err(non_const(expr.span, "function calls"))
            }
            ExprKind::Struct { .. } => Err(non_const(expr.span, "struct values")),
            ExprKind::Tuple(elems) => Ok(ConstValue::Tuple(
                elems
                    .iter()
                    .map(|e| self.eval(e, body))
                    .collect::<Result<_, _>>()?,
            )),
            ExprKind::Array(elems) => Ok(ConstValue::Array(
                elems
                    .iter()
                    .map(|e| self.eval(e, body))
                    .collect::<Result<_, _>>()?,
            )),
            ExprKind::Repeat(value, _) => {
                let value = self.eval(value, body)?;
                match body.repeat_counts.get(&expr.id) {
                    Some(&n) => Ok(ConstValue::Repeat(Rc::new(value), n)),
                    None => Err(silent(expr.span)),
                }
            }
            // `P.1` of a tuple constant; a field of a struct value cannot be reached (struct
            // values are not constants yet).
            ExprKind::Field(base, _) if matches!(body.expr_ty(base.id), Ty::Tuple(_)) => {
                match (self.eval(base, body)?, body.field_accesses.get(&expr.id)) {
                    (ConstValue::Tuple(mut elems), Some(access))
                        if access.autoderefs == 0 && access.index < elems.len() =>
                    {
                        Ok(elems.swap_remove(access.index))
                    }
                    _ => Err(non_const(expr.span, "field accesses")),
                }
            }
            ExprKind::Field(..) => Err(non_const(expr.span, "field accesses")),
            ExprKind::Ref { .. } => Err(non_const(expr.span, "references")),
            ExprKind::Deref(_) => Err(non_const(expr.span, "dereferences")),
            ExprKind::Try(_) => Err(non_const(expr.span, "the `?` operator")),
            ExprKind::Index(_, index) if matches!(index.kind, ExprKind::Range(..)) => {
                Err(non_const(expr.span, "slices"))
            }
            ExprKind::Index(base, index) => {
                let array = self.eval(base, body)?;
                let ConstValue::Uint(i) = self.eval(index, body)? else {
                    return Err(silent(index.span));
                };
                let (len, elem) = match &array {
                    ConstValue::Array(values) => (
                        values.len() as u128,
                        usize::try_from(i).ok().and_then(|i| values.get(i)),
                    ),
                    ConstValue::Repeat(value, n) => {
                        let n = u128::from(*n);
                        (n, (i < n).then_some(&**value))
                    }
                    _ => return Err(non_const(expr.span, "indexing")),
                };
                elem.cloned().ok_or_else(|| {
                    failed(
                        expr.span,
                        format!("index out of bounds: the length is {len} but the index is {i}"),
                    )
                })
            }
            ExprKind::Range(..) => unreachable!("a range is only parsed as the index of `e[..]`"),
            ExprKind::Assign(..) | ExprKind::AssignOp(..) | ExprKind::DestructuringAssign(..) => {
                Err(non_const(expr.span, "assignments"))
            }
            ExprKind::Underscore => unreachable!("the parser rejects `_` outside an assignee"),
            ExprKind::While { .. } | ExprKind::Loop { .. } => Err(non_const(expr.span, "loops")),
            ExprKind::Break(_) | ExprKind::Continue | ExprKind::Return(_) => {
                Err(non_const(expr.span, "control flow"))
            }
        }
    }
}

/// The value of an integer literal of type `ty`. A signed literal above `i128::MAX` can
/// only be `2^127` under a negation (the type checker rejects it anywhere else); it wraps
/// to `i128::MIN`, which the negation keeps. (Saturating it to `i128::MAX` evaluated
/// `-170141183460469231731687303715884105728` to `i128::MIN + 1`.)
fn int_from_u128(value: u128, ty: &Ty) -> ConstValue {
    match ty.as_prim() {
        #[allow(clippy::cast_possible_wrap)]
        Some(p) if p.is_signed_int() => ConstValue::Int(value as i128),
        _ => ConstValue::Uint(value),
    }
}

/// Whether `e` is an integer literal, through parentheses.
fn is_int_literal(mut e: &Expr) -> bool {
    while let ExprKind::Paren(inner) = &e.kind {
        e = inner;
    }
    matches!(e.kind, ExprKind::Lit(Lit::Int { .. }))
}

/// The type and value of a primitive associated constant (`i32::MAX`), as Rust's standard
/// library defines them. `char::MAX` never gets here (decision 31, see the resolver).
#[must_use]
pub fn prim_const(c: PrimConst) -> (Ty, ConstValue) {
    let own = Ty::Prim(c.ty);
    if let Some(bits) = c.ty.int_bits() {
        let (min, max) = int_bounds(c.ty);
        let signed = c.ty.is_signed_int();
        return match c.name {
            "MIN" if signed => (own, ConstValue::Int(min)),
            "MIN" => (own, ConstValue::Uint(0)),
            "MAX" if signed => (own, ConstValue::Int(i128::try_from(max).expect("fits"))),
            "MAX" => (own, ConstValue::Uint(max)),
            "BITS" => (Ty::Prim(PrimTy::U32), ConstValue::Uint(u128::from(bits))),
            _ => unreachable!("not an integer constant: {}", c.name),
        };
    }
    if c.ty == PrimTy::Char {
        return (own, ConstValue::Char(char::REPLACEMENT_CHARACTER));
    }
    // A float: `f32` values are stored widened to `f64`, as their literals are.
    let f32 = c.ty == PrimTy::F32;
    let float = |a: f32, b: f64| ConstValue::Float(if f32 { f64::from(a) } else { b });
    let uint = |a: u32, b: u32| {
        let v = if f32 { a } else { b };
        (Ty::Prim(PrimTy::U32), ConstValue::Uint(u128::from(v)))
    };
    let int = |a: i32, b: i32| {
        let v = if f32 { a } else { b };
        (Ty::Prim(PrimTy::I32), ConstValue::Int(i128::from(v)))
    };
    match c.name {
        "MIN" => (own, float(f32::MIN, f64::MIN)),
        "MAX" => (own, float(f32::MAX, f64::MAX)),
        "MIN_POSITIVE" => (own, float(f32::MIN_POSITIVE, f64::MIN_POSITIVE)),
        "EPSILON" => (own, float(f32::EPSILON, f64::EPSILON)),
        "INFINITY" => (own, float(f32::INFINITY, f64::INFINITY)),
        "NEG_INFINITY" => (own, float(f32::NEG_INFINITY, f64::NEG_INFINITY)),
        "NAN" => (own, float(f32::NAN, f64::NAN)),
        "RADIX" => uint(f32::RADIX, f64::RADIX),
        "MANTISSA_DIGITS" => uint(f32::MANTISSA_DIGITS, f64::MANTISSA_DIGITS),
        "DIGITS" => uint(f32::DIGITS, f64::DIGITS),
        "MIN_EXP" => int(f32::MIN_EXP, f64::MIN_EXP),
        "MAX_EXP" => int(f32::MAX_EXP, f64::MAX_EXP),
        "MIN_10_EXP" => int(f32::MIN_10_EXP, f64::MIN_10_EXP),
        "MAX_10_EXP" => int(f32::MAX_10_EXP, f64::MAX_10_EXP),
        _ => unreachable!("not a float constant: {}", c.name),
    }
}

/// The inclusive `(min, max)` of an integer type.
#[must_use]
pub fn int_bounds(p: PrimTy) -> (i128, u128) {
    let bits = p.int_bits().expect("integer type");
    if p.is_signed_int() {
        let max = (1u128 << (bits - 1)) - 1;
        (-(max as i128) - 1, max)
    } else if bits == 128 {
        (0, u128::MAX)
    } else {
        (0, (1u128 << bits) - 1)
    }
}

fn bounds(p: PrimTy) -> (i128, u128) {
    int_bounds(p)
}

fn check_range(
    v: i128,
    prim: Option<PrimTy>,
    span: Span,
    op: &str,
) -> Result<ConstValue, ConstError> {
    let p = prim.ok_or_else(|| failed(span, "untyped integer"))?;
    let (min, max) = bounds(p);
    if v < min || v > max as i128 {
        return Err(failed(span, format!("attempt to {op} with overflow")));
    }
    Ok(ConstValue::Int(v))
}

fn check_range_u(
    v: u128,
    prim: Option<PrimTy>,
    span: Span,
    op: &str,
) -> Result<ConstValue, ConstError> {
    let p = prim.ok_or_else(|| failed(span, "untyped integer"))?;
    let (_, max) = bounds(p);
    if v > max {
        return Err(failed(span, format!("attempt to {op} with overflow")));
    }
    Ok(ConstValue::Uint(v))
}

fn truncate(v: u128, p: PrimTy) -> u128 {
    let (_, max) = bounds(p);
    v & max
}

fn shift_amount(r: &ConstValue, bits: u32, span: Span, op: &str) -> Result<u32, ConstError> {
    let amount = match r {
        ConstValue::Int(i) => u32::try_from(*i).ok(),
        ConstValue::Uint(u) => u32::try_from(*u).ok(),
        _ => None,
    };
    match amount {
        Some(a) if a < bits => Ok(a),
        _ => Err(failed(span, format!("attempt to {op} with overflow"))),
    }
}

#[allow(clippy::too_many_lines)]
fn binary(
    op: BinOp,
    lhs: ConstValue,
    rhs: ConstValue,
    prim: Option<PrimTy>,
    span: Span,
) -> Result<ConstValue, ConstError> {
    use ConstValue as V;
    let bits = prim.and_then(PrimTy::int_bits).unwrap_or(128);
    Ok(match (op, lhs, rhs) {
        (BinOp::Add, V::Int(a), V::Int(b)) => {
            let v = a
                .checked_add(b)
                .ok_or_else(|| failed(span, "attempt to add with overflow"))?;
            check_range(v, prim, span, "add")?
        }
        (BinOp::Sub, V::Int(a), V::Int(b)) => {
            let v = a
                .checked_sub(b)
                .ok_or_else(|| failed(span, "attempt to subtract with overflow"))?;
            check_range(v, prim, span, "subtract")?
        }
        (BinOp::Mul, V::Int(a), V::Int(b)) => {
            let v = a
                .checked_mul(b)
                .ok_or_else(|| failed(span, "attempt to multiply with overflow"))?;
            check_range(v, prim, span, "multiply")?
        }
        (BinOp::Div, V::Int(a), V::Int(b)) => {
            if b == 0 {
                return Err(failed(span, "attempt to divide by zero"));
            }
            let v = a
                .checked_div(b)
                .ok_or_else(|| failed(span, "attempt to divide with overflow"))?;
            check_range(v, prim, span, "divide")?
        }
        (BinOp::Rem, V::Int(a), V::Int(b)) => {
            if b == 0 {
                return Err(failed(
                    span,
                    "attempt to calculate the remainder with a divisor of zero",
                ));
            }
            let v = a
                .checked_rem(b)
                .ok_or_else(|| failed(span, "attempt to calculate the remainder with overflow"))?;
            check_range(v, prim, span, "calculate the remainder")?
        }
        (BinOp::Add, V::Uint(a), V::Uint(b)) => {
            let v = a
                .checked_add(b)
                .ok_or_else(|| failed(span, "attempt to add with overflow"))?;
            check_range_u(v, prim, span, "add")?
        }
        (BinOp::Sub, V::Uint(a), V::Uint(b)) => {
            let v = a
                .checked_sub(b)
                .ok_or_else(|| failed(span, "attempt to subtract with overflow"))?;
            check_range_u(v, prim, span, "subtract")?
        }
        (BinOp::Mul, V::Uint(a), V::Uint(b)) => {
            let v = a
                .checked_mul(b)
                .ok_or_else(|| failed(span, "attempt to multiply with overflow"))?;
            check_range_u(v, prim, span, "multiply")?
        }
        (BinOp::Div, V::Uint(a), V::Uint(b)) => {
            if b == 0 {
                return Err(failed(span, "attempt to divide by zero"));
            }
            V::Uint(a / b)
        }
        (BinOp::Rem, V::Uint(a), V::Uint(b)) => {
            if b == 0 {
                return Err(failed(
                    span,
                    "attempt to calculate the remainder with a divisor of zero",
                ));
            }
            V::Uint(a % b)
        }
        (BinOp::BitAnd, V::Int(a), V::Int(b)) => V::Int(a & b),
        (BinOp::BitOr, V::Int(a), V::Int(b)) => V::Int(a | b),
        (BinOp::BitXor, V::Int(a), V::Int(b)) => V::Int(a ^ b),
        (BinOp::BitAnd, V::Uint(a), V::Uint(b)) => V::Uint(a & b),
        (BinOp::BitOr, V::Uint(a), V::Uint(b)) => V::Uint(a | b),
        (BinOp::BitXor, V::Uint(a), V::Uint(b)) => V::Uint(a ^ b),
        (BinOp::BitAnd | BinOp::And, V::Bool(a), V::Bool(b)) => V::Bool(a & b),
        (BinOp::BitOr | BinOp::Or, V::Bool(a), V::Bool(b)) => V::Bool(a | b),
        (BinOp::BitXor, V::Bool(a), V::Bool(b)) => V::Bool(a ^ b),
        (BinOp::Shl, V::Int(a), amount) => {
            let s = shift_amount(&amount, bits, span, "shift left")?;
            let p = prim.ok_or_else(|| failed(span, "untyped integer"))?;
            // Shift in the unsigned domain and sign-extend back.
            let (_, max) = bounds(p);
            let raw = ((a as u128) << s) & ((max << 1) | 1);
            V::Int(sign_extend(raw, bits))
        }
        (BinOp::Shr, V::Int(a), amount) => {
            let s = shift_amount(&amount, bits, span, "shift right")?;
            V::Int(a >> s)
        }
        (BinOp::Shl, V::Uint(a), amount) => {
            let s = shift_amount(&amount, bits, span, "shift left")?;
            let p = prim.ok_or_else(|| failed(span, "untyped integer"))?;
            V::Uint(truncate(a << s, p))
        }
        (BinOp::Shr, V::Uint(a), amount) => {
            let s = shift_amount(&amount, bits, span, "shift right")?;
            V::Uint(a >> s)
        }
        (BinOp::Add, V::Float(a), V::Float(b)) => V::Float(a + b),
        (BinOp::Sub, V::Float(a), V::Float(b)) => V::Float(a - b),
        (BinOp::Mul, V::Float(a), V::Float(b)) => V::Float(a * b),
        (BinOp::Div, V::Float(a), V::Float(b)) => V::Float(a / b),
        (BinOp::Rem, V::Float(a), V::Float(b)) => V::Float(a % b),
        (op, lhs, rhs) if op.is_comparison() => V::Bool(
            compare(op, &lhs, &rhs)
                .ok_or_else(|| failed(span, "invalid operands for comparison"))?,
        ),
        _ => return Err(failed(span, "invalid operands for binary operator")),
    })
}

fn sign_extend(raw: u128, bits: u32) -> i128 {
    if bits == 128 {
        return raw as i128;
    }
    let sign = 1u128 << (bits - 1);
    if raw & sign != 0 {
        (raw | !((sign << 1) - 1)) as i128
    } else {
        raw as i128
    }
}

fn compare(op: BinOp, lhs: &ConstValue, rhs: &ConstValue) -> Option<bool> {
    use std::cmp::Ordering;
    let ord = match (lhs, rhs) {
        (ConstValue::Int(a), ConstValue::Int(b)) => a.cmp(b),
        (ConstValue::Uint(a), ConstValue::Uint(b)) => a.cmp(b),
        (ConstValue::Bool(a), ConstValue::Bool(b)) => a.cmp(b),
        (ConstValue::Char(a), ConstValue::Char(b)) => a.cmp(b),
        (ConstValue::Unit, ConstValue::Unit) => Ordering::Equal,
        (ConstValue::Float(a), ConstValue::Float(b)) => match a.partial_cmp(b) {
            Some(o) => o,
            // NaN: only `!=` holds.
            None => return Some(op == BinOp::Ne),
        },
        _ => return None,
    };
    Some(match op {
        BinOp::Eq => ord == Ordering::Equal,
        BinOp::Ne => ord != Ordering::Equal,
        BinOp::Lt => ord == Ordering::Less,
        BinOp::Le => ord != Ordering::Greater,
        BinOp::Gt => ord == Ordering::Greater,
        BinOp::Ge => ord != Ordering::Less,
        _ => return None,
    })
}

/// A cast source normalised to a 128-bit two's complement pattern or a float.
enum Src {
    Bits(u128),
    Float(f64),
}

/// `v as to`, with Rust's semantics: integer casts wrap, float to int saturates. `from` is
/// the source's primitive type, which decides how an integer becomes a float.
#[must_use]
pub fn cast(v: &ConstValue, from: Option<PrimTy>, to: PrimTy) -> Option<ConstValue> {
    let src = match v {
        ConstValue::Int(i) => Src::Bits(*i as u128),
        ConstValue::Uint(u) => Src::Bits(*u),
        ConstValue::Bool(b) => Src::Bits(u128::from(*b)),
        ConstValue::Char(c) => Src::Bits(u128::from(u32::from(*c))),
        ConstValue::Float(f) => Src::Float(*f),
        ConstValue::Str(_)
        | ConstValue::Unit
        | ConstValue::Tuple(_)
        | ConstValue::Array(_)
        | ConstValue::Repeat(..)
        | ConstValue::Unevaluated(..) => return None,
    };
    Some(match (src, to) {
        (Src::Bits(b), p) if p.is_integer() => {
            let bits = p.int_bits()?;
            let raw = if bits == 128 {
                b
            } else {
                b & ((1u128 << bits) - 1)
            };
            if p.is_signed_int() {
                ConstValue::Int(sign_extend(raw, bits))
            } else {
                ConstValue::Uint(raw)
            }
        }
        (Src::Bits(b), PrimTy::Char) => ConstValue::Char(char::from_u32(u32::try_from(b).ok()?)?),
        (Src::Bits(b), PrimTy::F32) => {
            let f = if v_signed(from) {
                (b as i128) as f32
            } else {
                b as f32
            };
            ConstValue::Float(f64::from(f))
        }
        (Src::Bits(b), PrimTy::F64) => ConstValue::Float(if v_signed(from) {
            (b as i128) as f64
        } else {
            b as f64
        }),
        (Src::Float(f), PrimTy::F32) => ConstValue::Float(f64::from(f as f32)),
        (Src::Float(f), PrimTy::F64) => ConstValue::Float(f),
        // Rust's `as` already maps NaN to 0 and saturates at the 128-bit range; clamp to
        // the target's range on top.
        (Src::Float(f), p) if p.is_integer() => {
            let (min, max) = bounds(p);
            if p.is_signed_int() {
                let v = if f >= max as f64 {
                    max as i128
                } else if f <= min as f64 {
                    min
                } else {
                    f as i128
                };
                ConstValue::Int(v)
            } else {
                ConstValue::Uint(if f >= max as f64 { max } else { f as u128 })
            }
        }
        _ => return None,
    })
}

fn v_signed(from: Option<PrimTy>) -> bool {
    from.is_some_and(PrimTy::is_signed_int)
}

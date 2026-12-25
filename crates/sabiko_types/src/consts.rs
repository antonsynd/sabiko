//! Evaluation of `const` item initialisers.
//!
//! Phase 2 constants are literals, arithmetic, comparisons, casts and references to other
//! constants. Evaluation follows Rust's compile-time semantics: overflow, division by zero
//! and over-wide shifts are errors, casts wrap or saturate like `as`.

// Two's-complement bit manipulation is the point of this module.
#![allow(
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]

use sabiko_ast::{BinOp, Expr, ExprKind, Lit, UnOp};
use sabiko_diagnostics::{Diagnostic, DiagnosticSink, ErrorCode};
use sabiko_resolve::{DefId, DefKind, PrimConst, PrimTy, Res, ResolveResults};
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_span::Span;

use crate::check::BodyTypes;
use crate::collect::ItemTypes;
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
    /// A trait's associated constant at generic arguments (its `Self`) that hold a type
    /// parameter: MIR of a generic function only; monomorphisation evaluates it at each
    /// instance (#116).
    Unevaluated(DefId, Vec<Ty>),
}

impl ConstValue {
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

/// What evaluating a constant may read: the initialisers of the constants not yet
/// evaluated (every `const` item's while `eval_all` runs; afterwards, those of the traits
/// and trait `impl` blocks, evaluated at each instance a use names, #116), the values
/// evaluated before, and the trait `impl` blocks that select an associated constant.
pub(crate) struct ConstCx<'a, 'b> {
    pub resolve: &'a ResolveResults,
    pub items: &'a ItemTypes,
    pub bodies: &'a HashMap<DefId, (&'b Expr, &'b BodyTypes)>,
    pub values: &'a HashMap<DefId, ConstValue>,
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

/// Evaluates every constant in `cx.bodies` but those of traits and trait `impl` blocks
/// (keyed by the `const` item's `DefId`), in dependency order, reporting failures once
/// per constant.
pub(crate) fn eval_all(cx: &ConstCx, sink: &mut DiagnosticSink) -> HashMap<DefId, ConstValue> {
    let mut ev = Evaluator::new(cx, false, sink);
    for (def, c) in cx.resolve.prim_consts() {
        ev.done.insert((def, Vec::new()), prim_const(c).1);
    }
    let mut defs: Vec<DefId> = cx
        .bodies
        .keys()
        .copied()
        .filter(|&d| !is_assoc_const(cx.resolve, d))
        .collect();
    defs.sort();
    for def in defs {
        ev.eval_const(def, Vec::new(), None);
    }
    ev.done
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
    let mut ev = Evaluator::new(cx, true, sink);
    let v = ev.eval_instance(def, &args, None).ok();
    cache.insert((def, args), v.clone());
    v
}

/// Evaluates an array length (or repeat count), type-checked as a `usize` constant into
/// `body`, once every `const` item has been evaluated (`cx.values`). A constant that
/// failed was reported with its item and fails this silently. Reports overflow and the
/// like at the length, and a length that depends on a type parameter (E0345).
pub(crate) fn eval_len(
    cx: &ConstCx,
    expr: &Expr,
    body: &BodyTypes,
    sink: &mut DiagnosticSink,
) -> Option<u64> {
    let mut ev = Evaluator::new(cx, true, sink);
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

struct Evaluator<'a, 'b, 'c> {
    cx: &'a ConstCx<'a, 'b>,
    /// Every `const` item was evaluated (`cx.values`); one missing there failed.
    after: bool,
    done: HashMap<Instance, ConstValue>,
    visiting: HashSet<Instance>,
    failed: HashSet<Instance>,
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
    fn new(cx: &'a ConstCx<'a, 'b>, after: bool, sink: &'c mut DiagnosticSink) -> Self {
        Evaluator {
            cx,
            after,
            done: HashMap::default(),
            visiting: HashSet::default(),
            failed: HashSet::default(),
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
        if let Some(v) = self.done.get(&key) {
            return Some(v.clone());
        }
        if self.failed.contains(&key) {
            return None;
        }
        let assoc = is_assoc_const(self.cx.resolve, def);
        if self.after && !assoc {
            // Evaluated with every `const` item: this one failed, and was reported.
            return None;
        }
        let &(expr, body) = self.cx.bodies.get(&def)?;
        if body.has_errors {
            self.failed.insert(key);
            return None;
        }
        if self.visiting.contains(&key) {
            let name = self.cx.resolve.def(def).name.clone();
            let span = use_span.unwrap_or(expr.span);
            self.sink.emit(
                Diagnostic::error(
                    ErrorCode::CONST_EVAL_FAILED,
                    format!("cycle detected when evaluating constant `{name}`"),
                )
                .with_label(span, "cyclic reference")
                .with_label(
                    self.cx.resolve.def(def).span,
                    format!("`{name}` defined here"),
                ),
            );
            self.failed.insert(key);
            return None;
        }
        self.visiting.insert(key.clone());
        let generics = if assoc {
            self.cx.resolve.generics(def).to_vec()
        } else {
            Vec::new()
        };
        let outer = std::mem::replace(&mut self.subst, (generics, key.1.clone()));
        let result = self.eval(expr, body);
        self.subst = outer;
        self.visiting.remove(&key);
        match result {
            Ok(v) => {
                self.done.insert(key, v.clone());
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
                self.failed.insert(key);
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
        if let Some(v) = self.done.get(&(def, Vec::new())) {
            return Ok(v.clone());
        }
        if self.after && !self.cx.values.contains_key(&def) && !self.cx.bodies.contains_key(&def) {
            // Evaluated with every `const` item: this one failed, and was reported.
            return Err(silent(expr.span));
        }
        if !self.cx.values.contains_key(&def) && !self.cx.bodies.contains_key(&def) {
            return Err(failed(expr.span, "referenced constant has errors"));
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
        // A trait's constant has `Self`'s type where it is evaluated.
        let ty = self.instance_ty(body.expr_ty(expr.id));
        // An error type comes from a mistake reported elsewhere, such as an unresolved
        // declared type on a constant this one reads: fail without a second diagnostic.
        if ty.is_error() {
            return Err(silent(expr.span));
        }
        let v = self.eval_kind(expr, &ty, body)?;
        // Floats are computed in f64; an `f32` result must hold exactly what an f32 can.
        // Rounding each operation's f64 result is exact f32 arithmetic for `+ - * /`
        // (f64 has more than 2 * 24 + 2 bits) and `%` is exact in both.
        Ok(match (v, ty.as_prim()) {
            (ConstValue::Float(f), Some(PrimTy::F32)) => ConstValue::Float(f64::from(f as f32)),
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
            ExprKind::Array(_) | ExprKind::Repeat(..) => Err(non_const(expr.span, "array values")),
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
            ExprKind::Index(..) | ExprKind::Range(..) => Err(non_const(expr.span, "indexing")),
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

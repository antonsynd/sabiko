//! Type checking of function bodies and constant initialisers.
//!
//! Bidirectional: every expression is checked against an optional expected type, which
//! flows down from annotations, parameter types, return types and struct field types, and
//! unification flows information back up. The only coercions are `!` to anything and
//! `&mut T` to `&T`.

use sabiko_ast::{
    split_slice_pat, Arm, BinOp, Block, Expr, ExprKind, FnDecl, Lit, NodeId, Pat, PatKind, Stmt,
    StmtKind, Type, TypeKind, UnOp,
};
use sabiko_diagnostics::{Diagnostic, DiagnosticSink, ErrorCode};
use sabiko_resolve::{
    Builtin, CoreItem, DefId, DefKind, Intrinsic, LangItem, LocalId, PrimTy, Res, ResolveResults,
};
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_span::Span;
use std::collections::BTreeSet;
use std::ops::Bound::{Excluded, Unbounded};
use std::rc::Rc;

use crate::assoc::{endless_error, named_assoc};
use crate::collect::{self, DeriveSet, FieldDef, ImplDef, ItemTypes, VariantKind};
use crate::evaluate::{Evaluator, Selected};
use crate::infer::{Change, InferCtxt, VarKind};
use crate::traits::{
    instantiate_pred, overflow_error, trait_ref_str, unsatisfied_error, BuiltinImpl, BuiltinTrait,
    Goal, Predicate, Solution, Stuck, DEPTH_LIMIT,
};
use crate::ty::{Mutability, Ty, TyVid};

/// How many nested obligations of one root are confirmed one by one before each that is left
/// goes to the solver whole: blocks with two bounds that grow double them at every level.
const MAX_NESTED: usize = 1 << 10;
/// How many bounds that fail are looked at for the errors of one place in the program: two
/// bounds that fail at ever larger types have two more each at every level.
const MAX_FAILED: usize = 1 << 8;
/// In [`FnCtxt::nested_of`], instead of a number.
const ENDLESS: usize = usize::MAX;

/// A field access `e.f`: which field, and how many references were peeled off `e` first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldAccess {
    pub index: usize,
    pub autoderefs: usize,
}

/// The function a method call `e.Name(..)` calls, and how the receiver `e` becomes its
/// first argument: `autoderefs` dereferences, then a borrow (`autoref`) or, for a
/// by-value `self`, a copy or move of the place reached. A receiver reached by value
/// through a reference is reborrowed (`&*r`, `&mut *m`), as in rustc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodCallee {
    pub def: DefId,
    pub autoderefs: usize,
    pub autoref: Option<Mutability>,
    /// The borrowed receiver, an array, is unsized to a slice (`a.get(1)` for `a: [T;
    /// N]` calls `<[T]>::get(&a as &[T], 1)`); only with `autoref`.
    pub unsize: bool,
}

/// A bound a use requires: `ty` (with inference variables until the body is done) must
/// implement `trait_<args>`. Judged in `finish`. With `projection`, also what an associated
/// type of that trait reference stands for, which inference has not decided yet (#117).
#[derive(Clone)]
struct Obligation {
    ty: Ty,
    trait_: DefId,
    /// The trait's arguments after `Self`.
    args: Vec<Ty>,
    span: Span,
    cause: Cause,
    /// For a bound of an `impl` block selected for another obligation, that obligation:
    /// rustc's "required for `u8` to implement `Into<i8>`". It keeps its inference
    /// variables, shown as inference has decided them when an error is reported: a block
    /// selected while a call's arguments are checked (decision 105) is confirmed before
    /// the expected type decides its arguments.
    required_for: Option<Rc<Goal>>,
    /// How many confirmations led to it from the bound a use required
    /// (`select_obligations`): the recursion limit ([`DEPTH_LIMIT`]) counts from there,
    /// while inference confirms and when the obligation is judged, so the proof is as deep
    /// as the one the borrow checker replays from the bound.
    depth: usize,
    /// Its place in the order obligations were registered in (set by
    /// [`FnCtxt::push_obligation`]): `FnCtxt::obligations` is sorted by it, and
    /// `FnCtxt::live`, `FnCtxt::watch` and `FnCtxt::stalled` name obligations by it.
    seq: u64,
    /// The `seq` of the bound a use required that it was confirmed from; its own for that
    /// bound itself.
    root: u64,
    /// An associated type of the trait and the variable standing for its type, unified
    /// with that type once selection knows it ([`FnCtxt::select_projection`]). The bound
    /// itself is an obligation of its own.
    projection: Option<(DefId, Ty)>,
}

impl Obligation {
    /// The bound `ty: trait_<args>` a use at `span` requires, for
    /// [`FnCtxt::push_obligation`], which numbers it.
    fn new(ty: Ty, trait_: DefId, args: Vec<Ty>, span: Span, cause: Cause) -> Self {
        Self {
            ty,
            trait_,
            args,
            span,
            cause,
            required_for: None,
            depth: 0,
            seq: 0,
            root: 0,
            projection: None,
        }
    }
}

/// Why an obligation must hold, for its diagnostic: the root of rustc's obligation cause
/// chain (the nested obligations keep it, with what they are required for).
#[derive(Clone, Copy)]
enum Cause {
    /// A bound of a function, method or constant the body uses, or the trait of a trait
    /// member it names.
    Bound,
    /// The error conversion of `?`, `To: From<E>` (decision 95), with the operand's span.
    Try { operand: Span },
    /// The operand of a repeat expression, which is copied: `T: Copy`.
    Repeat,
}

/// A use of a generic function in a body: its generic arguments (inference variables
/// until the body is done), the function, and the span of the use.
type GenericUse = (Vec<Ty>, DefId, Span);

/// In a trait's provided method, where `Self` may be unsized: a use of generic parameters
/// (a call, a variant's constructor or path, a struct literal) that `check_self_sized`
/// judges, since each parameter is `Sized` (rustc's implicit bound).
struct SizedUse {
    /// The parameters (not a trait's `Self`) and the arguments the use gives them.
    params: Vec<(DefId, Ty)>,
    /// Each value operand, with the declared type of its parameter or field (`T` for
    /// `x: T`): an argument whose parameter is an operand's type is reported there.
    operands: Vec<(Span, Ty)>,
    /// Where an argument is reported otherwise: the path.
    at: Span,
    /// A call's or a path's whole span and type (not a struct literal's): a value of a
    /// struct or enum holding `Self`.
    result: Option<(Span, Ty)>,
}

/// A type inference left unknown when a body is done, as the obligation rustc leaves
/// ambiguous there (its E0282, E0283 and E0284, Sabiko's E0313), reported by
/// [`FnCtxt::report_ambiguities`].
struct Ambiguity {
    /// Where rustc registers the obligation: the reports go in this order.
    at: Span,
    /// Whether the obligation's `Self` type is known (`S: Tr<_>`): reported whatever was
    /// reported before it, where one with an unknown `Self` (`_: Sized`, `_: Add<i32>`)
    /// is reported only first.
    known_self: bool,
    /// A local's or a `let` declaration's type: it takes the class of the obligations
    /// that share its variables.
    local: bool,
    /// The types it leaves open; they become error types.
    tys: Vec<Ty>,
    /// Its report; `None` when an error reported elsewhere leaves it open (a block
    /// reported as overlapping or overflowing).
    report: Option<Diagnostic>,
}

/// How an operator's expected type reaches its operand ([`FnCtxt::check_operand_with`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OperandExpectation {
    /// The operand is checked against it: rustc's `-e` and `!e` pass their expectation on.
    Operand,
    /// It is what the operator wants of the operand, which is checked on its own and then
    /// coerced: a binary operator's operands.
    Operator,
}

/// Per-body results, with every inference variable resolved.
#[derive(Clone, Debug, Default)]
pub struct BodyTypes {
    /// Types of expressions, keyed by `Expr::id`.
    pub expr_types: HashMap<NodeId, Ty>,
    pub local_types: HashMap<LocalId, Ty>,
    /// Keyed by the `ExprKind::Field` node.
    pub field_accesses: HashMap<NodeId, FieldAccess>,
    /// How many references a tuple pattern looked through before matching (Rust's default
    /// binding modes: `let (a, b) = &t;`), keyed by the `PatKind::Tuple` node; absent
    /// for none.
    pub pat_derefs: HashMap<NodeId, usize>,
    /// Identifier patterns that bind a reference to the matched place instead of its
    /// value (`ref`/`ref mut` by default binding mode), keyed by the `PatKind::Ident`
    /// node; absent for a by-value binding.
    pub ref_bindings: HashMap<NodeId, Mutability>,
    /// References that are reborrowed where they are coerced: a `&mut T` rather than moved
    /// (`&mut *e`, or `&*e` where a `&T` is expected), and a reference to a reference
    /// where one to its referent is expected (rustc's deref coercion: `&**e`, #293); and the
    /// place a `let` with a reference type matches without binding it (`let _: &T = e;`, #322).
    /// rustc's reborrow adjustment, which its coercion inserts only when the target type
    /// is already known to be a reference at the coercion site: a parameter of type
    /// `&mut u8` reborrows its argument, one of type `T` (an inference variable then)
    /// moves it, and so do `let x = r;` and an element of a tuple nothing types (#132).
    /// Keyed by the coerced expression's node inside any parentheses; read through
    /// [`BodyTypes::reborrow`].
    pub(crate) reborrows: HashMap<NodeId, Reborrow>,
    /// The callee of every method call, keyed by the `ExprKind::MethodCall` node.
    pub method_calls: HashMap<NodeId, MethodCallee>,
    /// The trait member a path names where the type checker chose another than the
    /// resolver's: for `Type::Name`, among the traits with a member of that name, the one
    /// the type implements. It may be of the other kind, a constant where the resolver
    /// found a function (#205), so what a path names is read through
    /// [`BodyTypes::path_res`]. Keyed by the `ExprKind::Path` or `PatKind::Path` node.
    pub path_defs: HashMap<NodeId, DefId>,
    /// The generic arguments of each use of a generic function, one per type parameter:
    /// keyed by the callee's `ExprKind::Path` node for a call, by the
    /// `ExprKind::MethodCall` node for a method call. Absent for a function that is not
    /// generic.
    pub generic_args: HashMap<NodeId, Vec<Ty>>,
    /// The type of the value each pattern node is matched against, before it looks
    /// through references (see `pat_derefs`), keyed by the `Pat` node.
    pub pat_types: HashMap<NodeId, Ty>,
    /// The variant a tuple-struct, struct or path pattern names, as `(enum, index)`.
    pub pat_variants: HashMap<NodeId, (DefId, usize)>,
    /// The variant an expression builds, as `(enum, index)`: a unit variant path, a
    /// tuple-variant constructor call (keyed by the call) or a struct-variant literal.
    pub variant_exprs: HashMap<NodeId, (DefId, usize)>,
    /// The values literal, range and constant patterns compare with, keyed by the `Pat`
    /// node; filled in after constant evaluation (`crate::patterns`).
    pub pat_consts: HashMap<NodeId, PatConst>,
    /// How many references an index expression's base looks through to reach the array
    /// or slice (`r[1]` for `r: &[T; 2]`), keyed by the `ExprKind::Index` node.
    pub index_derefs: HashMap<NodeId, usize>,
    /// `e.len()` on an array or slice, with how many references `e` looks through first,
    /// keyed by the `ExprKind::MethodCall` node.
    pub len_calls: HashMap<NodeId, usize>,
    /// Expressions whose value is coerced to another pointer representation where it is
    /// used, with the target type: `&[T; N]` or `&mut [T; N]` to `&[T]` / `&mut [T]`
    /// (unsizing; `&mut [T]` to `&[T]` is a reborrow). Keyed by the expression's node inside any
    /// parentheses, or by the `Block` node of an `if`'s `then` branch, read through
    /// [`BodyTypes::coercion`] and [`BodyTypes::block_coercion`]; or by the pattern node of a
    /// destructuring assignment's assignee ([`BodyTypes::assignee_coercion`]).
    pub(crate) coercions: HashMap<NodeId, Ty>,
    /// The evaluated count of each repeat expression `[v; N]`, keyed by its node.
    pub repeat_counts: HashMap<NodeId, u64>,
    /// `e?`, keyed by the `ExprKind::Try` node: whether `e` is an `Option` or a `Result`
    /// (the function returns the same kind, decision 93).
    pub try_exprs: HashMap<NodeId, CoreItem>,
    /// The error conversion of each `e?` on a `Result`, keyed by the `ExprKind::Try`
    /// node: `From::from` and its generic arguments, the function's error type and the
    /// operand's (decision 95). Unlike the tables of types above, the two are recorded as
    /// inference left them: in a body with errors either may be an error type or still
    /// unknown. MIR building, the only reader, does not run for such a body; and the
    /// first is in the function's signature, the second in the operand's type in
    /// `expr_types`, both of which decision 94's check covers.
    pub try_conversions: HashMap<NodeId, (DefId, Vec<Ty>)>,
    /// `true` when at least one error was reported inside this body.
    pub has_errors: bool,
}

/// A reborrow `&[mut] *..*e` of a reference where it is coerced (see
/// [`BodyTypes::reborrows`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reborrow {
    pub mutability: Mutability,
    /// How many references it looks through, at least one.
    pub derefs: usize,
}

impl Reborrow {
    /// Whether it is `&mut *e`, which borrows for a value that is not a place what moving
    /// that value does.
    #[must_use]
    pub fn is_plain_mut(self) -> bool {
        self.derefs == 1 && self.mutability.is_mut()
    }
}

/// What a literal, constant or range pattern compares the matched value with.
#[derive(Clone, Debug, PartialEq)]
pub enum PatConst {
    /// Equal to the value (a literal or a constant).
    Value(crate::ConstValue),
    /// Within `lo..=hi` (`inclusive`) or `lo..hi`; a missing bound is unbounded (#49):
    /// `..=hi`, `..hi`, and `lo..`, which includes the type's maximum (`inclusive`, as
    /// rustc records it).
    Range {
        lo: Option<crate::ConstValue>,
        hi: Option<crate::ConstValue>,
        inclusive: bool,
    },
}

impl BodyTypes {
    /// What the path expression or path pattern `node` names, where the resolver found
    /// `res`: the type checker's choice among the traits' members of that name (see
    /// `path_defs`), else `res`. Anything that asks whether a path names a function or
    /// a constant asks this, not the resolver.
    #[must_use]
    pub fn path_res(&self, node: NodeId, res: Res) -> Res {
        self.path_defs.get(&node).map_or(res, |&d| Res::Def(d))
    }

    /// The pointer coercion `expr`'s value gets where it is used (see `coercions`). Side
    /// tables of adjustments are keyed by the expression inside any parentheses, so `(r)`
    /// and `r` agree (a reader keying by the parenthesised node missed them).
    #[must_use]
    pub fn coercion(&self, expr: &Expr) -> Option<&Ty> {
        self.coercions.get(&strip_parens(expr).id)
    }

    /// The pointer coercion of the value a destructuring assignment writes to the
    /// assignee pattern `pat`.
    #[must_use]
    pub fn assignee_coercion(&self, pat: NodeId) -> Option<&Ty> {
        self.coercions.get(&pat)
    }

    /// How the value written to the assignee pattern `pat` is reborrowed first.
    #[must_use]
    pub fn assignee_reborrow(&self, pat: NodeId) -> Option<Reborrow> {
        self.reborrows.get(&pat).copied()
    }

    /// How `expr` is reborrowed where it is coerced (see `reborrows`); `None` when it is
    /// moved or copied. Through parentheses, as [`BodyTypes::coercion`].
    #[must_use]
    pub fn reborrow(&self, expr: &Expr) -> Option<Reborrow> {
        self.reborrows.get(&strip_parens(expr).id).copied()
    }

    /// The adjustments of the value of `block`, an `if`'s `then` branch.
    #[must_use]
    pub fn block_coercion(&self, block: &Block) -> (Option<Reborrow>, Option<&Ty>) {
        (
            self.reborrows.get(&block.id).copied(),
            self.coercions.get(&block.id),
        )
    }

    #[must_use]
    pub fn expr_ty(&self, id: NodeId) -> &Ty {
        self.expr_types
            .get(&id)
            .unwrap_or_else(|| panic!("no type recorded for expression {id:?}"))
    }

    #[must_use]
    pub fn local_ty(&self, id: LocalId) -> &Ty {
        &self.local_types[&id]
    }
}

/// How a value is adjusted by a coercion: reborrowed, then unsized to the type given
/// (rustc's `Deref`/`Borrow` and `Unsize` adjustments).
#[derive(Clone, Default)]
struct Adjustment {
    reborrow: Option<Reborrow>,
    unsized_to: Option<Ty>,
}

/// rustc's `CoerceMany`: the values of the branches of an `if` or `match`, the elements of
/// an array or the `break` values of a `loop`, merged into one type as they are checked
/// ([`FnCtxt::coerce_site`]).
struct CoerceMany {
    /// What the first site is coerced to: what is expected of the whole, or a variable the
    /// first site decides.
    target: Ty,
    /// The least upper bound of the sites so far; `None` while every one was `!`.
    merged: Option<Ty>,
    /// Whether there was a site, `!` or not.
    started: bool,
    /// The nodes of the sites so far but the `!` ones, whose adjustments a later site may
    /// still change.
    sites: Vec<NodeId>,
}

impl CoerceMany {
    fn new(target: Ty) -> Self {
        Self {
            target,
            merged: None,
            started: false,
            sites: Vec::new(),
        }
    }

    fn merged_ty(&self) -> &Ty {
        self.merged.as_ref().unwrap_or(&self.target)
    }
}

struct LoopCtxt {
    is_loop: bool,
    /// The values of the `break`s of a `loop`.
    values: CoerceMany,
    has_break: bool,
}

struct IntLit {
    span: Span,
    value: u128,
    negated: bool,
    ty: Ty,
}

/// `e?` on a `Result<_, E1>` in a function returning `Result<_, E2>` (`from`, `to`), whose
/// error conversion is recorded in `finish` once its types are known: `E2: From<E1>` is
/// an obligation (decision 95).
struct PendingTry {
    /// The `ExprKind::Try` node.
    node: NodeId,
    from: Ty,
    to: Ty,
}

struct PendingCast {
    span: Span,
    from: Ty,
    to: Ty,
}

/// A binary operation (or compound assignment) whose impl its operand types do not select
/// where it is checked, judged later: one with an operand still a general variable (see
/// [`FnCtxt::open_operation`]), and one with an operand of type `!` (#87), or typed by a
/// diverging variable nothing has decided yet (`let y = return; y + 1`), judged in
/// `finish` once the fallback is done. rustc types an operator's right operand against a fresh variable
/// that only the operator trait's impl for the left type decides, so `!` reaches the
/// trait instead of coercing: no arithmetic, bitwise or shift trait has an impl for `!`
/// (`i32` has `Add<i32>` and `Add<&i32>`, so nothing decides the variable), and a
/// comparison takes one only when the left type is known before the literal defaults
/// and has a single impl. A variable decided by `finish` (`let _: i32 = y;`) makes the
/// operation an ordinary one, checked then.
struct DeferredOperation {
    op: BinOp,
    /// `a op= b`.
    compound: bool,
    lhs: Ty,
    rhs: Ty,
    span: Span,
    /// The right operand's span: a comparison whose right operand fails against the left
    /// operand's type is reported there.
    rhs_span: Span,
    /// The result of an arithmetic or shift operation, unknown until it is judged.
    out: Option<Ty>,
    /// Whether a comparison's left type was not decided, or did not select an impl, when
    /// the fallback ran ([`FnCtxt::fall_back`]): a `!` right operand had been coerced to a
    /// variable that fell back to `!` by then, so no impl takes it (`let x = Mk(); 1 == x;
    /// x == return` is rustc's E0277, #183).
    fallback: bool,
    /// Which operand was still a variable when the fallback ran.
    open: OpenOperand,
    /// The referents of `&a op &b`, recorded by [`FnCtxt::check_ref_comparison_types`],
    /// which leaves their comparability to `pending_comparisons`, named through the
    /// references (`&P`). Under `==`/`!=` the right referent is the parameter of the
    /// referents' impl itself, where an operand (or a referent under `<`, which `&B`
    /// coerces) is coerced to it: a comparison whose impl only the fallback selects then
    /// relates a diverging operand to it by subtyping, so `1 == x` with `x` diverging is
    /// rustc's E0308, `&1 == &x` its E0277.
    referents: bool,
}

/// The operand of a [`DeferredOperation`] still a variable when the fallback ran.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenOperand {
    None,
    /// Only the left one.
    Left,
    /// The right one, whatever the left one was.
    Right,
}

impl DeferredOperation {
    /// `lhs op rhs`, with no result recorded yet.
    fn new(op: BinOp, lhs: Ty, rhs: Ty, span: Span, rhs_span: Span) -> Self {
        Self {
            op,
            compound: false,
            lhs,
            rhs,
            span,
            rhs_span,
            out: None,
            fallback: false,
            open: OpenOperand::None,
            referents: false,
        }
    }
}

/// `base[index]` whose index type does not decide the indexing where it is checked: a
/// general variable, `!`, or a diverging variable. rustc indexes an array or a slice by
/// itself only with a `usize` or an `{integer}` index (`try_index_step`); any other index
/// goes through `[T]: Index<I>`, coerced to a fresh `I`, with the element as its `Output`.
/// Nothing unifies the index with `usize` here, then: it is judged once a later use
/// decides it (`v = 0usize;`), with the operations on `!` when it is still `!` or
/// diverging at the fallback (rustc's E0277, `!: SliceIndex<[T]>` having no impl), and
/// as an ambiguity when nothing decides it (rustc's E0283). The element is `out` until
/// then, so a use that needs its type (`a[v].F`) is E0313 (rustc's E0282; #183).
struct DeferredIndex {
    elem: Ty,
    index: Ty,
    index_span: Span,
    span: Span,
    out: Ty,
}

/// A failed coercion: where, the expected type and the type found.
type Mismatch = (Span, Ty, Ty);

#[allow(clippy::struct_excessive_bools)] // independent flags of the expression being checked
pub(crate) struct FnCtxt<'a> {
    resolve: &'a ResolveResults,
    items: &'a ItemTypes,
    sink: &'a mut DiagnosticSink,
    infer: InferCtxt,
    expr_types: HashMap<NodeId, Ty>,
    /// Expression spans, for "type annotations needed" on an expression no local holds.
    expr_spans: HashMap<NodeId, Span>,
    local_types: HashMap<LocalId, Ty>,
    /// Pattern spans of locals, for "type annotations needed".
    local_spans: HashMap<LocalId, Span>,
    /// Each `let`'s declared type, with where to report it if it stays unknown (the
    /// annotation, else the pattern) and the locals its pattern binds: `let _;` binds none
    /// that could report it.
    let_decls: Vec<(Ty, Span, bool, Vec<LocalId>)>,
    field_accesses: HashMap<NodeId, FieldAccess>,
    pat_derefs: HashMap<NodeId, usize>,
    ref_bindings: HashMap<NodeId, Mutability>,
    reborrows: HashMap<NodeId, Reborrow>,
    /// While a call argument is checked against an [`Self::expected_inputs`] hint: its
    /// node (inside any parentheses) and, once checked, its own failed coercion to the
    /// hint (where, expected, found), which [`Self::check_args`] reports instead of
    /// [`Self::coerce_to_expected`].
    deferred_mismatch: Option<(NodeId, Option<Mismatch>)>,
    method_calls: HashMap<NodeId, MethodCallee>,
    /// See [`BodyTypes::generic_args`]; with the function and the span to report an
    /// argument that inference leaves unknown at.
    generic_args: HashMap<NodeId, GenericUse>,
    pat_types: HashMap<NodeId, Ty>,
    pat_variants: HashMap<NodeId, (DefId, usize)>,
    variant_exprs: HashMap<NodeId, (DefId, usize)>,
    /// Bindings already typed by an earlier alternative of an or-pattern: a later
    /// alternative's binding of the same local must have the same type.
    or_bindings: HashSet<LocalId>,
    /// Set while checking the pattern of a destructuring assignment, which has no default
    /// binding modes (rustc: `(a, b) = &t` is a mismatch, not a look through `&`).
    in_assignee: bool,
    /// Whether a slice pattern without `..` makes a value of unknown type an array of its
    /// length: only where the pattern must be irrefutable (a plain `let`, a parameter, a
    /// destructuring assignment), as in rustc, not in a `match`, a `let`-`else` or a
    /// condition's `let`.
    pat_decides_array: bool,
    ret_ty: Ty,
    loops: Vec<LoopCtxt>,
    diverges: bool,
    /// Set while checking the operand of unary `-`, so `-128i8` is in range.
    negating: bool,
    /// Set while checking a `-` that is itself the operand of a `-`: as in rustc, only the
    /// outer negation counts, so the literal of `-(-128i8)` is `128i8`, out of range.
    double_negation: bool,
    /// Set while checking an operand that is used as a place where an unsized type is
    /// fine: the operand of `&`/`&mut`, the base of an index and the receiver of
    /// `.len()`. There `*s` for `s: &[T]` is a valid place (`&*s`, `(*s)[i]`,
    /// `(*s).len()`); only its value has no size. Consumed by the next expression checked
    /// (passed through parentheses).
    unsized_place: bool,
    /// The slice type `[T]` a `&[T]` expectation gives the arrays that are the value of a
    /// `&`'s operand (rustc's `ExpectRvalueLikeUnsized`), by the array expression's node:
    /// its elements are `T`s, but it is no `[T]` itself ([`Self::hint_slice`]).
    slice_hints: HashMap<NodeId, Ty>,
    int_lits: Vec<IntLit>,
    casts: Vec<PendingCast>,
    /// `-e` where `e` was still `{integer}`: rejected at the end if it becomes unsigned.
    pending_negs: Vec<(Span, Ty)>,
    /// Variables for `let x = <diverging>;`: unconstrained ones fall back to `!`.
    diverging_vars: HashSet<TyVid>,
    /// `Print`/`PrintLine` arguments whose type was still an unknown variable (`let v =
    /// return; PrintLine(v);`, or one a later use decides), checked once it is known, or
    /// reported in `finish` (rustc's `T: Display` obligation of the call).
    pending_prints: Vec<(Builtin, Span, Ty)>,
    /// Comparisons whose operand type was still an unknown variable: judged in `finish`.
    pending_comparisons: Vec<(BinOp, Ty, Span)>,
    never_operands: Vec<DeferredOperation>,
    /// Operations with an operand of a type still unknown where they were checked (see
    /// [`FnCtxt::open_operation`]).
    open_operations: Vec<DeferredOperation>,
    /// Indexing whose index type was still unknown or `!` where it was checked (see
    /// [`DeferredIndex`]).
    /// A slot is emptied once its index is judged.
    open_indexes: Vec<Option<DeferredIndex>>,
    /// The slots of [`Self::open_indexes`] waiting on each root, the root of their index's
    /// variable as the inference table's change log last left it (an index that is `!`
    /// itself, which nothing decides, waits on none).
    index_watch: HashMap<TyVid, Vec<usize>>,
    /// How far [`Self::judge_open_indexes`] has read the inference table's change log.
    index_cursor: usize,
    /// `&a == &b` whose right referent is `!` itself (`&x == &return`), with the left
    /// referent and the comparison's span: `!` is the parameter of the referents' impl
    /// (`A: PartialEq<!>`), which only `!` itself has, whatever `A` becomes (see
    /// [`FnCtxt::check_never_referents`]).
    never_referents: Vec<(BinOp, Ty, Span)>,
    /// The results of the open operations and indexes found ambiguous in `finish`, each
    /// with the types its ambiguity names: a result is the same problem as its ambiguity,
    /// so it becomes an error type, and a local or an operation holding it is reported no
    /// further ([`FnCtxt::bind_ambiguous_results`]).
    ambiguous_results: Vec<(Ty, Vec<Ty>)>,
    /// The constants, for array lengths and for the types of constants, which may not be
    /// known yet while the constants themselves are checked.
    consts: &'a crate::consts::ConstCx<'a, 'a>,
    index_derefs: HashMap<NodeId, usize>,
    len_calls: HashMap<NodeId, usize>,
    coercions: HashMap<NodeId, Ty>,
    repeat_counts: HashMap<NodeId, u64>,
    /// Repeat expressions with more than one element, whose operand must be `Copy`
    /// (unless it names a `const` item): obligations once the body is checked
    /// ([`Self::require_repeats_copy`]).
    pending_repeats: Vec<(Span, Ty)>,
    errors_before: usize,
    /// The types inference left unknown, found by `finish` and reported together
    /// ([`Self::report_ambiguities`]).
    ambiguities: Vec<Ambiguity>,
    /// The bounds that hold in the function being checked (`ItemTypes::param_env`).
    env: Vec<Predicate>,
    /// What `Self` names in a trait `impl` block's function: its `Self::V`, `Self { .. }`
    /// take their generic arguments from it.
    self_ty: Option<Ty>,
    obligations: Vec<Obligation>,
    /// The obligations (by [`Obligation::seq`]) `select_obligations` has to try: new ones,
    /// and ones a variable they were stalled on has changed since.
    live: BTreeSet<u64>,
    /// rustc's `stalled_on`: for each variable, the obligations selection last left as
    /// they were while it was open. Selection depends on nothing but an obligation's own
    /// types, so it tries one again only when a variable of it is bound, joined to another
    /// or given another kind (the inference table's change log, `InferCtxt::changes_since`,
    /// read from [`Self::stall_cursor`]). Selection runs at every call's
    /// arguments (decision 105): an `i64: From<{integer}>` waiting for a literal's
    /// fallback is then not re-probed against every `From` block at each call, nor an
    /// obligation without variables resolved again.
    watch: HashMap<TyVid, HashSet<u64>>,
    /// The other direction of [`Self::watch`]: the variables each waiting obligation
    /// waits on, so that waking it on one removes it from the others'. An obligation is
    /// live, waiting here, or (without variables) neither, until it is judged.
    stalled: HashMap<u64, Vec<TyVid>>,
    /// How far [`Self::wake_changed`] has read the inference table's change log (which
    /// the open indexes read too, from their own cursor).
    stall_cursor: usize,
    /// The next [`Obligation::seq`].
    next_seq: u64,
    /// The bounds of the body's uses that selection confirmed and replaced by their nested
    /// obligations, judged once more as they are when the body is done
    /// ([`Self::check_confirmed`]).
    confirmed: Vec<Obligation>,
    /// Every obligation confirmation has led to so far, by [`Obligation::root`] and its
    /// types as they were then: one is registered once for each root (rustc's obligation
    /// forest).
    nested: HashSet<(u64, Goal)>,
    /// How many of those a root has, or [`ENDLESS`] once a proof of one was seen not to end.
    nested_of: HashMap<u64, usize>,
    /// The obligations judged so far, so that one is reported once at each span.
    judged: HashSet<(Goal, Span)>,
    /// Those of them whose nested bounds are being reported ([`Self::report_failed`]).
    reporting: Vec<(Goal, Span)>,
    /// How many bounds were looked at for the errors at a span ([`MAX_FAILED`]).
    failed_at: HashMap<Span, usize>,
    /// What stands for each associated type normalised at a span, by its arguments as they
    /// were then (rustc's projection cache): a block with `type X = (T::X, T::X)` asks for
    /// that of the innermost type once, not once per path to it.
    projected: HashMap<(DefId, Vec<Ty>, Span), Ty>,
    /// The bounds reported as not satisfied, by span.
    unsatisfied: HashMap<Span, Vec<Goal>>,
    /// The roots of the obligations that failed or were left open.
    unproved_roots: HashSet<u64>,
    /// The roots of the obligations whose overflow was reported: once for each, whichever
    /// of its nested obligations overflow (rustc stops at the first).
    overflowed_roots: HashSet<u64>,
    path_defs: HashMap<NodeId, DefId>,
    try_exprs: HashMap<NodeId, CoreItem>,
    pending_tries: Vec<PendingTry>,
    /// The operand's error type of each `?` on a `Result`, keyed by the `?`'s span: what
    /// an error about a nested bound of its conversion shows.
    try_roots: HashMap<Span, Ty>,
    /// Whether a bound of the function being checked was dropped as not supported
    /// (E0107): an unsatisfied bound in its body is not reported again.
    incomplete_bounds: bool,
    /// The `Self` of the trait whose provided method is checked, while it may be unsized
    /// (`check_self_sized`), with what that method's body needs sized: uses of generic
    /// parameters, calls returning `Self` (and whether by a method), the method calls
    /// bound to a local by `let x = ..`, the types written in `let`s, and the tuple
    /// expressions and assignment targets that must be sized; then the moves
    /// of an unsized `Self` value, reported in `finish` when the body has no other error.
    unsized_self: Option<DefId>,
    sized_uses: Vec<SizedUse>,
    self_calls: Vec<(NodeId, Span, bool)>,
    let_bound_inits: HashSet<NodeId>,
    sized_annotations: Vec<(Span, Ty)>,
    sized_values: Vec<(Span, Ty)>,
    unsized_moves: Vec<Span>,
    /// The initialisers of `let`s annotated with an unsized type that are values rather
    /// than places (`let _: [i32] = return;`): a move of an unsized value, rustc's E0161
    /// from its borrow checker, reported when the body has no other error (#170).
    unsized_value_moves: Vec<(Span, Ty)>,
    /// The function's signature, from its name to its return type, while a function's
    /// body is checked; `None` for a constant.
    fn_span: Option<Span>,
    /// Whether the body is the `core` prelude's: the traits in scope are the prelude's
    /// (decision 100), so a user trait never changes what prelude code calls.
    in_prelude: bool,
}

impl<'a> FnCtxt<'a> {
    pub(crate) fn new(
        consts: &'a crate::consts::ConstCx<'a, 'a>,
        sink: &'a mut DiagnosticSink,
        ret_ty: Ty,
    ) -> Self {
        let errors_before = sink.error_count();
        Self {
            resolve: consts.resolve,
            items: consts.items,
            sink,
            infer: InferCtxt::new(),
            expr_types: HashMap::default(),
            expr_spans: HashMap::default(),
            local_types: HashMap::default(),
            local_spans: HashMap::default(),
            let_decls: Vec::new(),
            field_accesses: HashMap::default(),
            pat_derefs: HashMap::default(),
            ref_bindings: HashMap::default(),
            reborrows: HashMap::default(),
            deferred_mismatch: None,
            method_calls: HashMap::default(),
            generic_args: HashMap::default(),
            pat_types: HashMap::default(),
            pat_variants: HashMap::default(),
            variant_exprs: HashMap::default(),
            or_bindings: HashSet::default(),
            in_assignee: false,
            pat_decides_array: true,
            ret_ty,
            loops: Vec::new(),
            diverges: false,
            negating: false,
            double_negation: false,
            unsized_place: false,
            slice_hints: HashMap::default(),
            int_lits: Vec::new(),
            casts: Vec::new(),
            pending_negs: Vec::new(),
            diverging_vars: HashSet::default(),
            pending_prints: Vec::new(),
            pending_comparisons: Vec::new(),
            never_operands: Vec::new(),
            open_operations: Vec::new(),
            open_indexes: Vec::new(),
            index_watch: HashMap::default(),
            index_cursor: 0,
            never_referents: Vec::new(),
            ambiguous_results: Vec::new(),
            consts,
            index_derefs: HashMap::default(),
            len_calls: HashMap::default(),
            coercions: HashMap::default(),
            repeat_counts: HashMap::default(),
            pending_repeats: Vec::new(),
            errors_before,
            ambiguities: Vec::new(),
            env: Vec::new(),
            self_ty: None,
            obligations: Vec::new(),
            live: BTreeSet::new(),
            watch: HashMap::default(),
            stalled: HashMap::default(),
            stall_cursor: 0,
            next_seq: 0,
            confirmed: Vec::new(),
            nested: HashSet::default(),
            nested_of: HashMap::default(),
            judged: HashSet::default(),
            reporting: Vec::new(),
            failed_at: HashMap::default(),
            projected: HashMap::default(),
            unsatisfied: HashMap::default(),
            unproved_roots: HashSet::default(),
            overflowed_roots: HashSet::default(),
            path_defs: HashMap::default(),
            try_exprs: HashMap::default(),
            pending_tries: Vec::new(),
            try_roots: HashMap::default(),
            incomplete_bounds: false,
            unsized_self: None,
            sized_uses: Vec::new(),
            self_calls: Vec::new(),
            let_bound_inits: HashSet::default(),
            sized_annotations: Vec::new(),
            sized_values: Vec::new(),
            unsized_moves: Vec::new(),
            unsized_value_moves: Vec::new(),
            fn_span: None,
            in_prelude: false,
        }
    }

    /// Checks a body of the item `def`: with the traits in scope where `def` is defined,
    /// the user's file or the prelude (decision 100).
    pub(crate) fn for_item(self, def: DefId) -> Self {
        let in_prelude = self.resolve.is_prelude(def);
        self.in_prelude(in_prelude)
    }

    /// Checks a body of the prelude (`true`) or of the program: which traits are in scope
    /// (decision 100). A checker without it or [`Self::for_item`] checks a program's.
    pub(crate) fn in_prelude(mut self, in_prelude: bool) -> Self {
        self.in_prelude = in_prelude;
        self
    }

    /// Checks and evaluates an array length or repeat count, a `usize` constant of its
    /// own. `None` after an error, which was reported.
    fn array_len(&mut self, len: &Expr) -> Option<u64> {
        // The bounds of the function hold in it: `[0; T::N]` is reported as depending on
        // `T` (E0345), not as `T` lacking the bound.
        let mut cx = FnCtxt::new(self.consts, self.sink, Ty::Prim(PrimTy::Usize));
        cx.env.clone_from(&self.env);
        cx.self_ty.clone_from(&self.self_ty);
        cx.in_prelude = self.in_prelude;
        let body = cx.check_const(len);
        if body.has_errors {
            return None;
        }
        crate::consts::eval_len(self.consts, len, &body, self.sink)
    }

    /// The type of the constant `def`, which may not be known yet while a constant is
    /// checked ([`crate::consts::ConstCx::const_ty`]).
    fn const_ty(&mut self, def: DefId) -> Ty {
        self.consts.const_ty(def, self.sink)
    }

    pub(crate) fn check_fn(mut self, f: &FnDecl, def: DefId) -> BodyTypes {
        self.in_prelude = self.resolve.is_prelude(def);
        let Some(body) = &f.body else {
            // A required method of a trait has nothing to check.
            return self.finish();
        };
        self.env = self.items.param_env(def).to_vec();
        self.incomplete_bounds = self.resolve.has_incomplete_bounds(def);
        if self.resolve.parent_kind(def) == Some(DefKind::Impl) {
            let imp = self.resolve.def(def).parent.expect("a parent");
            self.self_ty = Some(self.items.impl_self_ty(imp));
        }
        let end = f.ret.as_ref().map_or(f.name.span.end, |t| t.span.end);
        self.fn_span = Some(Span::new(f.name.span.file, f.name.span.start, end));
        let sig = self.items.fn_sig(def).clone();
        let mut inputs = sig.inputs.iter();
        if let Some(sp) = &f.self_param {
            let ty = inputs
                .next()
                .expect("a method's signature starts with its receiver");
            if let Some(local) = self.resolve.local_of_pat(sp.id) {
                self.local_types.insert(local, ty.clone());
                self.local_spans.insert(local, sp.span);
            }
        }
        for (p, ty) in f.params.iter().zip(inputs) {
            self.check_pat(&p.pat, ty, None);
        }
        if self.resolve.parent_kind(def) == Some(DefKind::Trait) {
            let tr = self.resolve.def(def).parent.expect("a trait member");
            self.unsized_self = unsized_trait_self(self.resolve, self.items, tr);
        }
        let ret = self.ret_ty.clone();
        self.check_block(body, Some(&ret));
        if let Some(self_param) = self.unsized_self {
            self.check_self_sized(def, f, self_param);
        }
        self.finish()
    }

    /// The value of the constant `def` of a trait or of a trait `impl` block (#116),
    /// checked where the bounds of its trait (`Self: Trait`) or block hold.
    pub(crate) fn check_assoc_const(mut self, value: &Expr, def: DefId) -> BodyTypes {
        self.in_prelude = self.resolve.is_prelude(def);
        self.env = self.items.param_env(def).to_vec();
        if self.resolve.parent_kind(def) == Some(DefKind::Impl) {
            let imp = self.resolve.def(def).parent.expect("a parent");
            self.self_ty = Some(self.items.impl_self_ty(imp));
        }
        if self.resolve.parent_kind(def) == Some(DefKind::Trait) {
            let tr = self.resolve.def(def).parent.expect("a trait member");
            self.unsized_self = unsized_trait_self(self.resolve, self.items, tr);
        }
        self.check_const(value)
    }

    pub(crate) fn check_const(mut self, value: &Expr) -> BodyTypes {
        let ty = self.ret_ty.clone();
        self.check_expr(value, Some(&ty));
        if let Some(self_param) = self.unsized_self {
            // The declared type may be `Self` (`check_trait_const_ty`), but no value is.
            let unsized_value = is_unsized_self(&ty, self_param);
            self.check_sized_values(self_param, unsized_value.then_some(value.span).into_iter());
        }
        self.finish()
    }

    // ----- helpers -----

    fn ty_str(&mut self, ty: &Ty) -> String {
        let ty = self.infer.resolve(ty);
        match ty {
            Ty::Infer(v) => match self.infer.kind(v) {
                VarKind::Int => "{integer}".to_owned(),
                VarKind::Float => "{float}".to_owned(),
                VarKind::General => "_".to_owned(),
            },
            Ty::Ref(m, inner) => format!("&{}{}", m.prefix_str(), self.ty_str(&inner)),
            Ty::Array(elem, n) => format!("[{}; {n}]", self.ty_str(&elem)),
            Ty::Slice(elem) => format!("[{}]", self.ty_str(&elem)),
            Ty::Tuple(elems) => {
                let parts: Vec<String> = elems.iter().map(|e| self.ty_str(e)).collect();
                if parts.len() == 1 {
                    format!("({},)", parts[0])
                } else {
                    format!("({})", parts.join(", "))
                }
            }
            Ty::Adt(def, args) if !args.is_empty() => {
                let parts: Vec<String> = args.iter().map(|a| self.ty_str(a)).collect();
                format!("{}<{}>", self.resolve.def(def).name, parts.join(", "))
            }
            t => t.display(self.resolve),
        }
    }

    fn error(&mut self, d: Diagnostic) {
        self.sink.emit(d);
    }

    fn mismatch(&mut self, span: Span, expected: &Ty, found: &Ty) {
        let (e, f) = (self.ty_str(expected), self.ty_str(found));
        let mut d = Diagnostic::error(ErrorCode::TYPE_MISMATCH, "mismatched types")
            .with_label(span, format!("expected `{e}`, found `{f}`"));
        if let (Ty::Array(_, ne), Ty::Array(_, nf)) = (self.shallow(expected), self.shallow(found))
        {
            if ne != nf {
                d = d.with_note(format!(
                    "expected an array with a size of {ne}, found one with a size of {nf}"
                ));
            }
        }
        if let (Ty::Tuple(ee), Ty::Tuple(fe)) = (self.shallow(expected), self.shallow(found)) {
            if ee.len() != fe.len() {
                d = d.with_note(format!(
                    "expected a tuple with {}, found one with {}",
                    elements(ee.len()),
                    elements(fe.len())
                ));
            }
        }
        self.error(d);
    }

    fn shallow(&mut self, ty: &Ty) -> Ty {
        self.infer.shallow_resolve(ty)
    }

    /// Makes `found` acceptable where `expected` is required, reporting a mismatch at
    /// `span` if it is not.
    fn coerce(&mut self, span: Span, found: &Ty, expected: &Ty) {
        if let Some((span, expected, found)) = self.coerce_or_mismatch(span, found, expected) {
            self.mismatch(span, &expected, &found);
        }
    }

    /// [`Self::coerce`], returning a plain mismatch (where, expected, found) instead of
    /// reporting it. A cyclic type is reported here.
    fn coerce_or_mismatch(&mut self, span: Span, found: &Ty, expected: &Ty) -> Option<Mismatch> {
        self.judge_before_coercing(found);
        match self.try_coerce(found, expected) {
            Ok(()) => None,
            Err(()) => self.uncoercible(span, found, expected),
        }
    }

    /// rustc resolves a coercion's source with its obligations first when it still has
    /// variables: an index decided since it was checked is judged before its variable is
    /// coerced (`a[v]; let w: i64 = { v = 1; v };` is E0308 at `v`, #183).
    fn judge_before_coercing(&mut self, found: &Ty) {
        if !self.index_watch.is_empty() && self.infer.has_undecided(found) {
            self.judge_open_indexes();
        }
    }

    /// The mismatch of a failed coercion, unless it is a cyclic type, reported here.
    fn uncoercible(&mut self, span: Span, found: &Ty, expected: &Ty) -> Option<Mismatch> {
        if !self.infer.is_cyclic(found, expected) {
            return Some((span, expected.clone(), found.clone()));
        }
        let (e, f) = (self.ty_str(expected), self.ty_str(found));
        self.error(
            Diagnostic::error(ErrorCode::TYPE_MISMATCH, "mismatched types")
                .with_label(span, format!("expected `{e}`, found `{f}`"))
                .with_note("cyclic type of infinite size"),
        );
        // The variable stays open (`let r; r = &r;`); that is the same problem.
        self.infer.bind_error(found);
        self.infer.bind_error(expected);
        None
    }

    /// Unifies `found` with `expected` without any coercion, or reports a mismatch.
    fn demand_type(&mut self, span: Span, found: &Ty, expected: &Ty) {
        self.judge_before_coercing(found);
        if self.infer.unify_or_rollback(found, expected).is_err() {
            if let Some((span, expected, found)) = self.uncoercible(span, found, expected) {
                self.mismatch(span, &expected, &found);
            }
        }
    }

    /// [`Self::demand_type`] for the initialiser `init` of an annotated `let`. A diverging
    /// block, `if` or `match` has rustc's diverging variable for its type, which fits any
    /// annotation (`let ref z: i32 = { return };`); a `return` or a block that ends in a
    /// statement has the type `!`, which only a `_` can be.
    fn demand_annotated_type(&mut self, init: &Expr, found: &Ty, annot: &Ty) {
        let fits = self.shallow(found).is_never() && (is_merged_value(init) || self.is_open(annot));
        if !fits || self.try_coerce(found, annot).is_err() {
            self.demand_type(init.span, found, annot);
        }
    }

    /// Whether `found` coerces to `expected` without looking through a reference: for a
    /// pattern or an operand of a comparison, which are not coercion sites in rustc.
    fn try_coerce(&mut self, found: &Ty, expected: &Ty) -> Result<(), ()> {
        self.adjust(found, expected, false).map(|_| ())
    }

    /// rustc's `Coerce::coerce`: how a value of type `found` is adjusted to become an
    /// `expected`. Nothing is unified when it does not coerce. With `autoderef`, a
    /// reference to a reference coerces to one to its referent (`&&T` to `&T`, #293).
    fn adjust(&mut self, found: &Ty, expected: &Ty, autoderef: bool) -> Result<Adjustment, ()> {
        let found = self.shallow(found);
        let expected = self.shallow(expected);
        if found.is_never() {
            // rustc's `NeverToAny` adjustment: a variable it targets is diverging, and
            // falls back to `!` when nothing else decides it (edition 2024), wherever
            // the coercion is: a generic argument (`Opt::Yes(Panic(..))`, `W { V: return
            // 3 }`, `Id(loop {})`), a block's tail or an annotation's `_` (#151).
            if let Ty::Infer(v) = expected {
                if self.infer.kind(v) == VarKind::General {
                    self.diverging_vars.insert(v);
                }
            }
            return Ok(Adjustment::default());
        }
        let (Ty::Ref(from, a), Ty::Ref(to, b)) = (&found, &expected) else {
            return match self.infer.unify_or_rollback(&found, &expected) {
                Ok(()) => Ok(Adjustment::default()),
                Err(_) => Err(()),
            };
        };
        if to.is_mut() && !from.is_mut() {
            return Err(());
        }
        // A `&mut` is reborrowed; a `&` is copied (but see `reborrow_matched_place`).
        let reborrow = from.is_mut().then_some(Reborrow {
            mutability: *to,
            derefs: 1,
        });
        // Unsizing: `&[T; N]` to `&[T]`, `&mut [T; N]` to `&mut [T]` or `&[T]`.
        if let (Ty::Array(ea, _), Ty::Slice(eb)) = (self.shallow(a), self.shallow(b)) {
            return match self.infer.unify_or_rollback(&ea, &eb) {
                Ok(()) => Ok(Adjustment {
                    reborrow,
                    unsized_to: Some(expected.clone()),
                }),
                Err(_) => Err(()),
            };
        }
        if self.infer.unify_or_rollback(a, b).is_ok() {
            return Ok(Adjustment {
                reborrow,
                unsized_to: None,
            });
        }
        let mut referent = self.shallow(a);
        let mut derefs = 1;
        while let (true, Ty::Ref(_, inner)) = (autoderef, &referent) {
            derefs += 1;
            if self.infer.unify_or_rollback(inner, b).is_ok() {
                return Ok(Adjustment {
                    reborrow: Some(Reborrow {
                        mutability: *to,
                        derefs,
                    }),
                    unsized_to: None,
                });
            }
            referent = self.shallow(inner);
        }
        Err(())
    }

    /// Records the adjustment of the value of `node`, an expression inside any
    /// parentheses, a `then` block or an assignee pattern. One that only unsizes a `&`
    /// keeps the reborrow that made it one of a `&mut`.
    fn record_adjustment(&mut self, node: NodeId, adjustment: Adjustment) {
        if let Some(reborrow) = adjustment.reborrow {
            self.reborrows.insert(node, reborrow);
            self.coercions.remove(&node);
        }
        if let Some(target) = adjustment.unsized_to {
            self.coercions.insert(node, target);
        }
    }

    /// Merges the value of `node`, of type `found`, into the sites of `many` so far, as
    /// rustc's `CoerceMany`: the first is coerced to the target; a later one is coerced to
    /// the type merged so far or else, as in `try_find_coercion_lub`, every earlier one is
    /// coerced to its type, which becomes the merged one (`&mut T` then `&T`, #144). A `!`
    /// decides nothing. The error is the type it does not go with.
    fn coerce_site(&mut self, many: &mut CoerceMany, node: NodeId, found: &Ty) -> Result<(), Ty> {
        let merged = many.merged_ty().clone();
        let first = !std::mem::replace(&mut many.started, true);
        self.judge_before_coercing(found);
        self.select_for(found);
        if !first {
            self.select_for(&merged);
        }
        if self.shallow(found).is_never() {
            return self.try_coerce(found, &merged).map_err(|()| merged);
        }
        if let Ok(adjustment) = self.adjust(found, &merged, true) {
            self.record_adjustment(node, adjustment);
            many.merged = Some(merged);
        } else if first || !self.can_readjust(&many.sites) {
            return Err(merged);
        } else {
            let Ok(adjustment) = self.adjust(&merged, found, true) else {
                return Err(merged);
            };
            for &site in &many.sites {
                self.record_adjustment(site, adjustment.clone());
            }
            many.merged = Some(found.clone());
        }
        many.sites.push(node);
        Ok(())
    }

    /// Whether every site can be coerced once more. rustc composes an adjustment only
    /// with a plain reborrow (`&mut *e`, `&*e`): on a deref coercion or an unsizing it
    /// ends in an internal compiler error (`match c { 0 => a, 1 => b, _ => c }` with a
    /// `&&&T`, a `&&T` and a `&T`), so such a program is a mismatch here. A site has
    /// neither when every earlier merge was the other way round.
    fn can_readjust(&self, sites: &[NodeId]) -> bool {
        sites.iter().all(|site| {
            !self.coercions.contains_key(site)
                && self.reborrows.get(site).is_none_or(|r| r.derefs == 1)
        })
    }

    fn lower_type(&mut self, ty: &Type) -> Ty {
        let t = self.lower_type_unchecked(ty);
        collect::check_sized(&t, ty.span, self.sink);
        t
    }

    fn lower_type_unchecked(&mut self, ty: &Type) -> Ty {
        match &ty.kind {
            TypeKind::Infer => self.infer.new_var(VarKind::General),
            TypeKind::Never => Ty::Never,
            TypeKind::Ref { mutable, inner } => {
                let inner = self.lower_type_unchecked(inner);
                Ty::Ref(Mutability::from_bool(*mutable), Box::new(inner))
            }
            TypeKind::Tuple(elems) => Ty::Tuple(
                elems
                    .iter()
                    .map(|t| self.lower_type_unchecked(t))
                    .collect::<Vec<_>>()
                    .into(),
            ),
            TypeKind::Array(elem, len) => {
                let elem = self.lower_type_unchecked(elem);
                match self.array_len(len) {
                    Some(n) => Ty::Array(Box::new(elem), n),
                    None => Ty::Error,
                }
            }
            TypeKind::Slice(elem) => Ty::Slice(Box::new(self.lower_type_unchecked(elem))),
            // A struct or enum's generic arguments are types in the body too: `_` is an
            // inference variable and an array length is evaluated here (#137), as at the
            // top level.
            TypeKind::Path(path) if self.resolve.res(ty.id) == Res::AssocTy => {
                match named_assoc(self.resolve, self.items, &self.env, ty.id, path) {
                    Ok(named) => self.normalize(&named, path.span),
                    Err(d) => {
                        if let Some(d) = d {
                            self.error(d);
                        }
                        Ty::Error
                    }
                }
            }
            TypeKind::Path(path) => {
                let (resolve, items) = (self.resolve, self.items);
                collect::lower_path_type(ty, path, resolve, &items.sig_cx, &mut |t| {
                    self.lower_type_unchecked(t)
                })
            }
            TypeKind::Unit => Ty::Unit,
        }
    }

    fn record(&mut self, expr: &Expr, ty: Ty) -> Ty {
        self.expr_types.insert(expr.id, ty.clone());
        self.expr_spans.insert(expr.id, expr.span);
        ty
    }

    // ----- blocks and statements -----

    fn check_block(&mut self, block: &Block, expected: Option<&Ty>) -> Ty {
        let outer_diverges = self.diverges;
        self.diverges = false;
        for stmt in &block.stmts {
            self.check_stmt(stmt);
        }
        let ty = match &block.tail {
            // The tail's type even when an earlier statement diverges, as in rustc:
            // `{ return; 2i32 }` is `i32`, so `if c { 1u8 } else { return; 2i32 }` is a
            // mismatch, and the `else` of `if c { &a } else { &return 1 }` is `&!`.
            // A tail coerced to the expectation gives the block the expectation's type,
            // as a `match` has (rustc's coercion at the tail): `({ &a }, 1)` as `(&[i32],
            // i32)` is a `&[i32]` block, not a `&[i32; 2]` one (#94). A diverging tail
            // keeps `!`.
            Some(tail) => {
                let ty = self.check_expr(tail, expected);
                match expected {
                    Some(exp) if !self.shallow(&ty).is_never() && !ty.is_error() => exp.clone(),
                    _ => ty,
                }
            }
            None if self.diverges => {
                if let Some(exp) = expected {
                    // A variable it decides is diverging (`let x: _ = { return; };`).
                    let _ = self.try_coerce(&Ty::Never, exp);
                }
                Ty::Never
            }
            None => {
                if let Some(exp) = expected {
                    // Point at the closing brace, like rustc.
                    let close = Span::new(
                        block.span.file,
                        block.span.end.saturating_sub(1),
                        block.span.end,
                    );
                    self.coerce(close, &Ty::Unit, exp);
                }
                Ty::Unit
            }
        };
        self.diverges |= outer_diverges;
        ty
    }

    /// `let _: &T = r;`: rustc's coercion to an annotated reference reborrows a `&` too
    /// (`&*r`), so the pattern is matched against that new reference, and `r` is read
    /// whatever the pattern does with it (#322). A plain binding copies `r` anyway, and
    /// `let _: T = r;` for any other type only mentions the place.
    fn reborrow_matched_place(&mut self, pat: &Pat, init: &Expr) {
        let init = strip_parens(init);
        let is_plain_binding = matches!(
            &pat.kind,
            PatKind::Ident { by_ref: false, sub: None, .. }
                if self.resolve.local_of_pat(pat.id).is_some()
        );
        if is_place_expr(self.resolve, init)
            && !is_plain_binding
            && !self.coercions.contains_key(&init.id)
        {
            self.reborrows.entry(init.id).or_insert(Reborrow {
                mutability: Mutability::Not,
                derefs: 1,
            });
        }
    }

    fn check_stmt(&mut self, stmt: &Stmt) {
        // rustc selects its pending obligations at least once per statement, when it
        // resolves a type for a coercion: an index an earlier statement decided is
        // judged before the next can decide its variable otherwise (`v = 1; let w: i64
        // = v;` is a mismatch at `v`, not an `i64` index).
        if !self.index_watch.is_empty() {
            self.judge_open_indexes();
        }
        match &stmt.kind {
            StmtKind::Let(l) => {
                // The annotation is the type of the place the pattern matches, not of a
                // value: `let _: [i32] = *s;` binds nothing, and only a binding needs a
                // sized type (rustc's `VariableType` obligation; #170).
                let annot = l.ty.as_ref().map(|t| {
                    let ty = self.lower_type_unchecked(t);
                    collect::check_well_formed(&ty, t.span, self.sink);
                    ty
                });
                if self.unsized_self.is_some() {
                    if let (Some(t), Some(a)) = (&l.ty, &annot) {
                        self.sized_annotations.push((t.span, a.clone()));
                    }
                    if let (Some(init), PatKind::Ident { sub: None, .. }) = (&l.init, &l.pat.kind) {
                        self.let_bound_inits.insert(strip_parens(init).id);
                    }
                }
                let init_ty = l.init.as_ref().map(|init| {
                    // `let _ = *s;` only mentions the place `*s` (see
                    // `check_sized_bindings`).
                    self.unsized_place = true;
                    match &annot {
                        Some(annot) if has_explicit_ref_binding(&l.pat) => {
                            // The binding borrows the initialiser itself, which is not
                            // coerced and must have the very type (rustc's `demand_eqtype`).
                            let ty = self.check_expr(init, None);
                            self.demand_annotated_type(init, &ty, annot);
                            ty
                        }
                        Some(annot) => {
                            let is_ref = matches!(self.shallow(annot), Ty::Ref(..));
                            let ty = self.check_expr(init, Some(annot));
                            if is_ref {
                                self.reborrow_matched_place(&l.pat, init);
                            }
                            ty
                        }
                        None => self.check_scrutinee(init, [&l.pat]),
                    }
                });
                if let (Some(a), Some(init)) = (&annot, &l.init) {
                    // Only a place may be unsized: a value of an annotated unsized type
                    // (`let _: [i32] = return;`) would be moved.
                    if crate::traits::is_unsized(&self.shallow(a))
                        && !matches!(
                            strip_parens(init).kind,
                            ExprKind::Deref(_) | ExprKind::Index(..)
                        )
                    {
                        self.unsized_value_moves.push((init.span, a.clone()));
                    }
                }
                let ty = match (annot, init_ty) {
                    (Some(a), _) => a,
                    (None, Some(i)) => i,
                    (None, None) => self.infer.new_var(VarKind::General),
                };
                let mut bound = Vec::new();
                crate::patterns::walk_all_idents(&l.pat, &mut |p| {
                    bound.extend(self.resolve.local_of_pat(p.id));
                });
                let at = l.ty.as_ref().map_or(l.pat.span, |t| t.span);
                self.let_decls.push((ty.clone(), at, l.ty.is_some(), bound));
                let init_span = l.init.as_ref().map(|e| e.span);
                if let Some(els) = &l.els {
                    // The `else` block must diverge: it is checked against `!`, with the
                    // pattern's bindings not in scope.
                    let before = self.diverges;
                    self.diverges = false;
                    self.check_block(els, None);
                    if !self.diverges {
                        self.error(
                            Diagnostic::error(
                                ErrorCode::TYPE_MISMATCH,
                                "`else` clause of `let...else` does not diverge",
                            )
                            .with_label(els.span, "expected `!`, found `()`")
                            .with_note("try adding a diverging expression, such as `return` or `Panic(..)`"),
                        );
                    }
                    self.diverges = before;
                }
                self.pat_decides_array = l.els.is_none();
                self.check_pat(&l.pat, &ty, init_span);
                self.pat_decides_array = true;
                self.check_sized_bindings(&l.pat);
            }
            StmtKind::Expr { expr, semi } => {
                if *semi {
                    self.check_expr(expr, None);
                } else {
                    // A block-like expression used as a statement must be `()`.
                    self.check_expr(expr, Some(&Ty::Unit));
                }
            }
            StmtKind::Empty => {}
        }
    }

    // ----- expressions -----

    /// Checks `expr` against `expected` (coercing and reporting mismatches) and returns
    /// the expression's own type, which is also recorded.
    fn check_expr(&mut self, expr: &Expr, expected: Option<&Ty>) -> Ty {
        let ty = self.check_expr_kind(expr, expected);
        self.coerce_to_expected(expr, &ty, expected);
        self.record(expr, ty)
    }

    /// Checks `expr`, a site of a [`CoerceMany`], with `hint` as its expectation, which
    /// reaches the coercion sites inside it (a block's tail) but which its own value is
    /// not coerced to: the caller merges that. Parentheses are transparent.
    fn check_site(&mut self, expr: &Expr, hint: &Ty) -> Ty {
        let ty = match &expr.kind {
            ExprKind::Paren(inner) => {
                self.consts.nest(1);
                let ty = self.check_site(inner, hint);
                self.consts.unnest(1);
                ty
            }
            _ => self.check_expr_kind(expr, Some(hint)),
        };
        self.record(expr, ty)
    }

    /// rustc's `adjust_for_branches`: the expectation the branches of an `if` or the arms
    /// of a `match` are checked against. One that is still an inference variable says
    /// nothing and is dropped, so a branch's tail is not coerced to it: in `Id(if c { r }
    /// else { s })` the `else` block's tail `s` is moved even though `r` already decided
    /// the variable, as rustc does. The caller coerces the result to the variable.
    ///
    /// As rustc's `try_structurally_resolve_and_adjust_for_branches`, the pending
    /// obligations are selected first when the expectation still has a variable
    /// ([`Self::select_for`]), so a bound can decide it: the branches of `Two::Two(&t, if
    /// c { t } else { t })` under `T: Two<i32, i64>` are checked against an `i32`
    /// (decision 105).
    fn expectation_for_branches(&mut self, expected: Option<&Ty>) -> Option<Ty> {
        let exp = expected?;
        self.select_for(exp);
        match self.shallow(exp) {
            Ty::Infer(v) if self.infer.kind(v) == VarKind::General => None,
            _ => Some(exp.clone()),
        }
    }

    /// rustc's `expected_inputs_for_expected_output`: the types the arguments of a call
    /// whose result is expected to be `expected` are checked against, found by unifying
    /// the callee's `output` with `expected` without keeping the result. `None` without an
    /// (informative) expectation or when the two do not unify: the arguments are then
    /// checked against the parameters. So `let t: &mut u8 = Id(r);` reborrows `r`, as the
    /// parameter `T` is known to be `&mut u8` when `r` is coerced to it.
    ///
    /// As rustc's, it first selects the pending obligations when the output still has a
    /// variable (`resolve_vars_with_obligations(formal_ret)`), so a bound decides what it
    /// can before the expectation is tried: `G::<T, _>(t, t)` with `fn G<U: Into<X>,
    /// X>(u: U, x: X) -> X` under `T: Into<i64>` returns an `i64`, not the expected `T`
    /// (#181, decision 105).
    fn expected_inputs(
        &mut self,
        expected: Option<&Ty>,
        output: &Ty,
        inputs: &[Ty],
    ) -> Option<Vec<Ty>> {
        self.select_for(output);
        let exp = self.shallow(expected?);
        if matches!(exp, Ty::Infer(_) | Ty::Error | Ty::Never) {
            return None;
        }
        // Nothing to learn when the output has no variable an expectation could decide.
        if !self.has_infer_vars(output) {
            return None;
        }
        self.infer.probe(|infer| {
            infer
                .unify(output, &exp)
                .is_ok()
                .then(|| inputs.iter().map(|t| infer.resolve(t)).collect())
        })
    }

    /// rustc's `resolve_vars_with_obligations`: when `ty` still has a variable nothing has
    /// decided and obligations are pending, they are selected where they can be first.
    /// Nothing is done when no obligation could decide anything new (none is live once
    /// the variables written since are woken) and nothing else waits on inference.
    fn select_for(&mut self, ty: &Ty) {
        if self.has_infer_vars(ty) {
            self.select_pending();
        }
    }

    /// [`Self::select_for`] before the elements of a tuple or an array are checked against
    /// those of `expected`: one that an earlier argument decided, such as an associated type
    /// (`F(s, (a, 1))` with `x: (T::X, i32)`), is what the element is coerced to.
    fn select_for_elements(&mut self, expected: Option<&Ty>) {
        if let Some(expected) = expected {
            self.select_for(expected);
        }
    }

    /// [`Self::select_where_possible`] when an obligation is pending, unless none could
    /// decide anything new and nothing else waits on inference (see [`Self::select_for`]).
    fn select_pending(&mut self) {
        if self.obligations.is_empty() {
            return;
        }
        self.wake_changed(None);
        if self.live.is_empty() && self.open_operations.is_empty() && self.pending_prints.is_empty()
        {
            return;
        }
        self.select_where_possible();
    }

    /// Whether `ty` still has a variable nothing has decided.
    fn has_infer_vars(&mut self, ty: &Ty) -> bool {
        self.infer.has_undecided(ty)
    }

    /// rustc's hint for a struct literal: its type `adt` (with fresh variables for the
    /// generic arguments not written) is unified with the expected type first, when they
    /// unify, so the fields are checked against what the expectation says of them: in
    /// `let w: W<&mut u8> = W { F: r };` the field `F` is known to be a `&mut u8`, and `r`
    /// is reborrowed.
    fn unify_with_expected_adt(&mut self, adt: &Ty, expected: Option<&Ty>) {
        let Some(exp) = expected.map(|e| self.shallow(e)) else {
            return;
        };
        if !matches!(exp, Ty::Adt(..)) {
            return;
        }
        if self.has_infer_vars(adt) {
            let _ = self.infer.unify_or_rollback(adt, &exp);
        }
    }

    /// Checks the arguments of a call against the parameter types `formals`, or the
    /// [`Self::expected_inputs`] `hints` for them. With hints, several arguments may fail
    /// against the same expectation (`let c: bool = Pick(1, 2);`): their mismatches are
    /// reported as one error with a label per argument, as rustc's "arguments to this
    /// function are incorrect" (E0308), at the callee (`callee_span`).
    ///
    /// The pending obligations are selected where they can be between checking each
    /// argument and coercing it to a parameter type that still has a variable
    /// ([`Self::check_expr_selecting`]), and after the last argument, as rustc's
    /// `check_argument_types` does (`resolve_vars_with_obligations` on the coercion
    /// target, then its "opportunistic" selection before the closure arguments), so before
    /// the call's result meets its expected type: a bound on a type parameter then decides
    /// the trait's arguments before anything else can (#181, decision 105).
    /// `Into::into(t)` under `T: Into<i64>` is an `i64`, and returning it as a `T` is
    /// E0300, where the expected `T` would make it `T: Into<T>`, which the prelude's
    /// blanket block proves.
    fn check_args(
        &mut self,
        args: &[Expr],
        formals: &[Ty],
        hints: Option<&[Ty]>,
        callee_span: Span,
    ) {
        // With the wrong number of arguments (reported by the caller, rustc's E0061), the
        // arguments' own mismatches are not reported: rustc folds them into that error.
        let arity_ok = args.len() == formals.len();
        let mut failed = Vec::new();
        for (i, a) in args.iter().enumerate() {
            let formal = formals.get(i);
            let hint = hints
                .and_then(|h| h.get(i))
                .or(if arity_ok { None } else { formal });
            if let Some(m) = self.check_arg(a, formal, hint) {
                if arity_ok {
                    failed.push(m);
                }
            }
        }
        self.select_pending();
        if failed.len() < 2 {
            for (span, expected, found) in failed {
                self.mismatch(span, &expected, &found);
            }
            return;
        }
        let mut merged = Diagnostic::error(
            ErrorCode::TYPE_MISMATCH,
            "arguments to this function are incorrect",
        )
        .with_label(callee_span, "arguments to this function are incorrect");
        for (span, expected, found) in failed {
            let (e, f) = (self.ty_str(&expected), self.ty_str(&found));
            merged = merged.with_label(span, format!("expected `{e}`, found `{f}`"));
        }
        self.error(merged);
    }

    /// Checks the argument `arg` of a call against its parameter type `formal`, or the
    /// [`Self::expected_inputs`] hint for it, which the parameter is then unified with
    /// (rustc's `check_argument_types`).
    /// Its own failed coercion to the hint is returned, not reported (see
    /// `deferred_mismatch`); a mismatch inside it is reported as usual.
    fn check_arg(
        &mut self,
        arg: &Expr,
        formal: Option<&Ty>,
        hint: Option<&Ty>,
    ) -> Option<Mismatch> {
        match (formal, hint) {
            (Some(formal), Some(hint)) => {
                let outer = self.deferred_mismatch.replace((strip_parens(arg).id, None));
                self.check_expr_selecting(arg, hint);
                let own =
                    std::mem::replace(&mut self.deferred_mismatch, outer).and_then(|(_, m)| m);
                let unified = self.infer.unify(formal, hint).is_ok();
                if own.is_none() && !unified {
                    self.mismatch(arg.span, formal, hint);
                }
                own
            }
            (Some(formal), None) => {
                self.check_expr_selecting(arg, formal);
                None
            }
            (None, _) => {
                self.check_expr(arg, None);
                None
            }
        }
    }

    /// [`Self::check_expr`] for a call's argument, in rustc's order: the argument is
    /// checked against `target`, which only its coercion sites are coerced to as they are
    /// checked (a block's tail, a `loop`'s `break` value), then the pending obligations are
    /// selected when `target` still has a variable ([`Self::select_for`]), then the
    /// argument itself is coerced to `target`. Parentheses are transparent, as rustc has
    /// none. So in `Two::Two(&t, { t })` under `T: Two<i32, i64>` the parameter is a `T`
    /// when selection runs, and the bound does not apply (rustc accepts), while in
    /// `Two::Two(&t, t)` it fixes the parameter to `i32` first. Selection points inside the
    /// argument come first as usual: an `if` or a `match` selects before its branches
    /// ([`Self::expectation_for_branches`]), a call at its own arguments (decision 105).
    fn check_expr_selecting(&mut self, expr: &Expr, target: &Ty) -> Ty {
        if let ExprKind::Paren(inner) = &expr.kind {
            self.consts.nest(1);
            let ty = self.check_expr_selecting(inner, target);
            self.consts.unnest(1);
            return self.record(expr, ty);
        }
        let ty = self.check_expr_kind(expr, Some(target));
        self.select_for(target);
        self.coerce_to_expected(expr, &ty, Some(target));
        self.record(expr, ty)
    }

    fn coerce_to_expected(&mut self, expr: &Expr, ty: &Ty, expected: Option<&Ty>) {
        if let Some(exp) = expected {
            // Blocks, `if` and parentheses pass the expectation on to their tails,
            // branches and operand, which are the coercion sites.
            if !matches!(
                expr.kind,
                ExprKind::Block(_) | ExprKind::If { .. } | ExprKind::Paren(_)
            ) {
                self.coerce_expr(expr, ty, exp, true);
            }
        }
    }

    /// Coerces the value of `expr`, of type `ty`, to `expected` as a whole and records how,
    /// also for an expression whose inside did not see `expected`: an `if` whose
    /// expectation was a variable, or an operand of a binary operator
    /// ([`Self::check_operand_with`]), which is not looked through (no `autoderef`).
    fn coerce_expr(&mut self, expr: &Expr, ty: &Ty, expected: &Ty, autoderef: bool) {
        self.judge_before_coercing(ty);
        let mismatch = match self.adjust(ty, expected, autoderef) {
            Ok(adjustment) => {
                self.record_adjustment(strip_parens(expr).id, adjustment);
                None
            }
            Err(()) => self.uncoercible(expr.span, ty, expected),
        };
        match &mut self.deferred_mismatch {
            Some((id, deferred @ None)) if *id == expr.id => *deferred = mismatch,
            _ => {
                if let Some((span, expected, found)) = mismatch {
                    self.mismatch(span, &expected, &found);
                }
            }
        }
    }

    /// Checks an operand of a binary operator, also saying whether its type is `!` or a
    /// diverging variable still open (see [`DeferredOperation`]). `expected` is the type
    /// the operator wants the operand to have, not an expectation of the operand itself:
    /// rustc checks the operands on their own (the right one against a fresh variable,
    /// which only the impl decides), so `expected` reaches no coercion site inside the
    /// operand (a block's tail, a branch, a `break` value), where it would decide a
    /// variable the impl leaves open (`1 + { x }; x = return;` is rustc's E0277, #183).
    /// The operand's own type is coerced to it afterwards, unless it is `!`.
    fn check_operand(&mut self, expr: &Expr, expected: Option<&Ty>) -> (Ty, bool) {
        self.check_operand_with(expr, expected, false, OperandExpectation::Operator)
    }

    /// [`Self::check_operand`], also leaving an operand whose type is a general variable
    /// uncoerced when `open` (see [`Self::check_open_operand`]), with `expected` reaching
    /// the operand as `how` says.
    fn check_operand_with(
        &mut self,
        expr: &Expr,
        expected: Option<&Ty>,
        open: bool,
        how: OperandExpectation,
    ) -> (Ty, bool) {
        if let ExprKind::Paren(inner) = &expr.kind {
            self.consts.nest(1);
            let (ty, never) = self.check_operand_with(inner, expected, open, how);
            self.consts.unnest(1);
            return (self.record(expr, ty), never);
        }
        let inner = match how {
            OperandExpectation::Operand => expected,
            OperandExpectation::Operator => None,
        };
        let ty = self.check_expr_kind(expr, inner);
        let never = self.is_never_like(&ty);
        let leave_open = open && self.is_open(&ty);
        if !never && !leave_open {
            match (how, expected) {
                // The operand did not see `expected`: coerced as a whole, a block or an
                // `if` included.
                (OperandExpectation::Operator, Some(exp)) => {
                    self.coerce_expr(expr, &ty, exp, false);
                }
                _ => self.coerce_to_expected(expr, &ty, expected),
            }
        }
        (self.record(expr, ty), never)
    }

    /// [`Self::check_operand`] for an operand of a built-in operator: an operand whose type
    /// is still a general variable is not coerced to `expected` (the operator's impl,
    /// which its types select, decides it, see [`Self::open_operation`]).
    fn check_open_operand(&mut self, expr: &Expr, expected: Option<&Ty>) -> (Ty, bool) {
        self.check_operand_with(expr, expected, true, OperandExpectation::Operator)
    }

    /// Whether `ty` is still a general inference variable (not one of a literal).
    fn is_open(&mut self, ty: &Ty) -> bool {
        matches!(self.shallow(ty), Ty::Infer(v) if self.infer.kind(v) == VarKind::General)
    }

    /// Whether `ty` is `!` or a diverging variable nothing has decided yet: one unified
    /// with a literal's variable is that literal's (`let mut x = return; x = 5;`).
    fn is_never_like(&mut self, ty: &Ty) -> bool {
        match self.shallow(ty) {
            Ty::Never => true,
            Ty::Infer(v) => self.infer.kind(v) == VarKind::General && self.is_diverging_var(v),
            _ => false,
        }
    }

    /// The type of `expr` before any coercion. Every expression but parentheses comes
    /// through here, so here its nesting is counted.
    fn check_expr_kind(&mut self, expr: &Expr, expected: Option<&Ty>) -> Ty {
        self.consts.nest(1);
        let ty = self.check_expr_uncounted(expr, expected);
        self.consts.unnest(1);
        ty
    }

    #[allow(clippy::too_many_lines)]
    fn check_expr_uncounted(&mut self, expr: &Expr, expected: Option<&Ty>) -> Ty {
        let unsized_place = std::mem::take(&mut self.unsized_place);
        match &expr.kind {
            ExprKind::Lit(lit) => self.check_lit(lit, expr.span, expected),
            ExprKind::Unit => Ty::Unit,
            ExprKind::Tuple(elems) => {
                self.select_for_elements(expected);
                let ty = self.check_tuple(elems, expected);
                self.sized_value(expr.span, &ty);
                ty
            }
            ExprKind::Array(elems) => {
                self.select_for_elements(expected);
                let hint = self.slice_hints.remove(&expr.id);
                let ty = self.check_array(elems, expected.or(hint.as_ref()));
                self.sized_value(expr.span, &ty);
                ty
            }
            ExprKind::Repeat(value, count) => {
                self.select_for_elements(expected);
                let ty = self.check_repeat(expr, value, count, expected);
                self.sized_value(expr.span, &ty);
                ty
            }
            ExprKind::Path(_) => self.check_path(expr, false),
            ExprKind::Paren(inner) => {
                self.unsized_place = unsized_place;
                self.check_expr(inner, expected)
            }
            ExprKind::Unary(op, operand) => self.check_unary(*op, operand, expected),
            ExprKind::Binary(op, lhs, rhs) => self.check_binary(*op, lhs, rhs, expected, expr.span),
            ExprKind::Assign(lhs, rhs) => {
                let lhs_ty = self.check_place(lhs);
                self.sized_value(lhs.span, &lhs_ty);
                self.check_expr(rhs, Some(&lhs_ty));
                Ty::Unit
            }
            ExprKind::DestructuringAssign(pat, rhs) => {
                self.check_destructuring_assign(pat, rhs);
                Ty::Unit
            }
            ExprKind::Underscore => unreachable!("the parser rejects `_` outside an assignee"),
            ExprKind::AssignOp(op, lhs, rhs) => {
                let lhs_ty = self.check_place(lhs);
                let lhs_never = self.is_never_like(&lhs_ty);
                let lhs_open = self.is_open(&lhs_ty);
                let rhs_expected = if matches!(op, BinOp::Shl | BinOp::Shr) || lhs_never || lhs_open
                {
                    None
                } else {
                    Some(&lhs_ty)
                };
                let (rhs_ty, rhs_never) = self.check_open_operand(rhs, rhs_expected);
                if !lhs_never
                    && !rhs_never
                    && !lhs_open
                    && self.is_open(&rhs_ty)
                    && self.lacks_arith_impls(&lhs_ty)
                {
                    // `s += w` (rustc's E0368), as for `s + w` in `open_operation`.
                    self.binary_op_error(*op, &lhs_ty, expr.span);
                } else if !lhs_never && !rhs_never && (lhs_open || self.is_open(&rhs_ty)) {
                    self.open_operations.push(DeferredOperation {
                        compound: true,
                        ..DeferredOperation::new(*op, lhs_ty, rhs_ty, expr.span, rhs.span)
                    });
                } else if lhs_never || rhs_never {
                    self.never_operands.push(DeferredOperation {
                        compound: true,
                        ..DeferredOperation::new(*op, lhs_ty, rhs_ty, expr.span, rhs.span)
                    });
                } else if matches!(op, BinOp::Shl | BinOp::Shr) {
                    self.check_shift_operands(*op, &lhs_ty, &rhs_ty, expr.span);
                } else {
                    self.check_arith_operands(*op, &lhs_ty, &rhs_ty, expr.span);
                }
                Ty::Unit
            }
            ExprKind::Call { callee, args } => {
                self.check_call(expr.id, callee, args, expected, expr.span)
            }
            ExprKind::MethodCall {
                receiver,
                method,
                generic_args,
                args,
            } => {
                let turbofish = generic_args.as_deref();
                self.check_method_call(expr, receiver, method, turbofish, args, expected)
            }
            ExprKind::Field(base, name) => {
                let base_ty = self.check_expr(base, None);
                self.check_field(expr, base.span, &base_ty, &name.name, name.span)
            }
            ExprKind::Try(operand) => self.check_try(expr, operand),
            ExprKind::Index(base, index) => self.check_index(expr, base, index, unsized_place),
            ExprKind::Range(..) => unreachable!("a range is only parsed as the index of `e[..]`"),
            ExprKind::Ref {
                mutable,
                expr: inner,
            } => {
                let m = Mutability::from_bool(*mutable);
                let mut slice_hint = false;
                // What is pending may decide the referent (`a.Same(&Some(&[1, 2]))`, for an
                // `impl<T> Eqv<T> for T`), and the operand is then checked against that.
                let expected = expected.map(|e| self.shallow(e));
                if let Some(Ty::Ref(_, t)) = &expected {
                    self.select_for(t);
                }
                let inner_expected = match expected {
                    // Only a diverging operand fits `&!`; checking against `!` would
                    // report the operand rather than the reference (rustc: "expected
                    // `&!`, found `&{integer}`"). Where a `&[T]` is expected the operand
                    // is an array (`&[1, 2]`, `&a`), which the reference then unsizes:
                    // that coercion unifies the element types.
                    Some(Ty::Ref(_, t))
                        if !t.is_never() && !matches!(self.shallow(&t), Ty::Slice(_)) =>
                    {
                        Some(*t)
                    }
                    // An array under a `&[T]` expectation has `T` elements (rustc's rvalue
                    // hint for an unsized referent), so each element is a coercion site:
                    // `let c: &[&[i32]] = &[&[1, 2], &[3]];` (#94).
                    Some(Ty::Ref(_, t)) if !t.is_never() => {
                        self.hint_slice(inner, &t);
                        slice_hint = true;
                        None
                    }
                    _ => None,
                };
                let errors_before = self.sink.error_count();
                // A diverging operand gives `&!`, as in rustc: the borrow is not a
                // coercion site, so `let q: &Point = &loop {};` is a mismatch, while
                // `*&return 9` is `!` again. The code after it is unreachable.
                self.unsized_place = true;
                // The referent expected is only a hint: the operand is not coerced to it, the
                // reference is (`let r: &u8 = &&5;`; `&m` with `m: &mut u8` is no `&&u8`). One
                // still open is decided only by a block's tail or the first `break` value
                // of a `loop`, as in rustc: `s.lt(&[1, 2])` for a slice `s` leaves it to
                // what is pending, whose `PartialOrd<_>` can only be the slice's.
                let hinted = inner_expected.is_some() || slice_hint;
                let inner_ty = match &inner_expected {
                    Some(hint) => self.check_site(inner, hint),
                    None => self.check_expr(inner, None),
                };
                if hinted && self.sink.error_count() > errors_before {
                    // The operand already failed against the expected referent; a second
                    // report for the reference would say the same thing.
                    return Ty::Error;
                }
                Ty::Ref(m, Box::new(inner_ty))
            }
            ExprKind::Deref(inner) => {
                let inner_ty = self.check_expr(inner, None);
                match self.shallow(&inner_ty) {
                    Ty::Ref(_, t) => {
                        // A slice place is fine where it is borrowed, indexed or measured.
                        let place_ok = unsized_place
                            && matches!(self.shallow(&t), Ty::Slice(_) | Ty::Prim(PrimTy::Str));
                        if !place_ok && !collect::check_sized(&t, expr.span, self.sink) {
                            return Ty::Error;
                        }
                        *t
                    }
                    Ty::Error => Ty::Error,
                    // `*never` is rejected like rustc's E0614; accepting it would leave
                    // MIR building a deref of a non-reference.
                    other => {
                        let s = self.ty_str(&other);
                        self.error(
                            Diagnostic::error(
                                ErrorCode::INVALID_DEREF,
                                format!("type `{s}` cannot be dereferenced"),
                            )
                            .with_label(expr.span, "can't be dereferenced"),
                        );
                        Ty::Error
                    }
                }
            }
            ExprKind::Cast(inner, ty) => {
                let to = self.lower_type(ty);
                let from = self.check_expr(inner, None);
                let from_s = self.shallow(&from);
                let to_s = self.shallow(&to);
                // An unsuffixed literal operand takes the target type when the families
                // agree (`300 as u8` is out of range), like rustc's castable expectation;
                // `unify` refuses a mismatched family. A variable keeps its own type.
                if matches!((&from_s, &to_s), (Ty::Infer(_), Ty::Prim(_))) && is_cast_literal(inner)
                {
                    let _ = self.infer.unify(&from_s, &to_s);
                }
                self.casts.push(PendingCast {
                    span: expr.span,
                    from: from_s,
                    to: to.clone(),
                });
                to
            }
            ExprKind::Block(block) => self.check_block(block, expected),
            ExprKind::If { cond, then, els } => {
                self.check_if(expr, cond, then, els.as_deref(), expected)
            }
            ExprKind::While { cond, body } => {
                self.check_expr(cond, Some(&Ty::BOOL));
                let cond_diverges = self.diverges;
                self.loops.push(LoopCtxt {
                    is_loop: false,
                    values: CoerceMany::new(Ty::Unit),
                    has_break: false,
                });
                self.check_block(body, Some(&Ty::Unit));
                self.loops.pop();
                // The body may never run, so only a diverging condition diverges.
                self.diverges = cond_diverges;
                Ty::Unit
            }
            ExprKind::Loop { body } => {
                let target = match expected {
                    Some(exp) => exp.clone(),
                    None => self.infer.new_var(VarKind::General),
                };
                self.loops.push(LoopCtxt {
                    is_loop: true,
                    values: CoerceMany::new(target),
                    has_break: false,
                });
                let before = self.diverges;
                self.check_block(body, Some(&Ty::Unit));
                let ctxt = self.loops.pop().expect("loop context pushed above");
                if ctxt.has_break {
                    self.diverges = before;
                    ctxt.values.merged_ty().clone()
                } else {
                    self.diverges = true;
                    Ty::Never
                }
            }
            ExprKind::Break(value) => {
                self.check_break(value.as_deref(), expr.span);
                self.diverges = true;
                Ty::Never
            }
            ExprKind::Continue => {
                if self.loops.is_empty() {
                    self.error(
                        Diagnostic::error(
                            ErrorCode::BREAK_OUTSIDE_LOOP,
                            "`continue` outside of a loop",
                        )
                        .with_label(expr.span, "cannot `continue` outside of a loop"),
                    );
                }
                self.diverges = true;
                Ty::Never
            }
            ExprKind::Return(value) => {
                let ret = self.ret_ty.clone();
                match value {
                    Some(v) => {
                        self.check_expr(v, Some(&ret));
                    }
                    None => {
                        if self.try_coerce(&Ty::Unit, &ret).is_err() {
                            let r = self.ty_str(&ret);
                            self.error(
                                Diagnostic::error(ErrorCode::TYPE_MISMATCH, "mismatched types")
                                    .with_label(expr.span, format!("expected `{r}`, found `()`"))
                                    .with_note(
                                        "`return;` in a function whose return type is not `()`",
                                    ),
                            );
                        }
                    }
                }
                self.diverges = true;
                Ty::Never
            }
            ExprKind::Struct { fields, .. } => self.check_struct_literal(expr, fields, expected),
            ExprKind::Match { scrutinee, arms } => {
                self.check_match(expr, scrutinee, arms, expected)
            }
            ExprKind::Let(pat, scrutinee) => {
                // Only in the condition of an `if` or `while`, where it is a `bool`.
                let ty = self.check_scrutinee(scrutinee, [&**pat]);
                self.pat_decides_array = false;
                self.check_pat(pat, &ty, Some(scrutinee.span));
                self.pat_decides_array = true;
                self.check_sized_bindings(pat);
                Ty::BOOL
            }
        }
    }

    /// `(a, b, ...)`. With an expected tuple type of the same arity, each element is
    /// checked (and coerced) against its expected element type, which becomes the
    /// element's type, so the tuple as a whole matches the expectation (rustc's
    /// expectation flows into tuple elements the same way). Without an expectation each is
    /// checked against a fresh variable, which falls back to `!` when the element diverges
    /// and nothing else decides it, as for a `let` initialiser.
    fn check_tuple(&mut self, elems: &[Expr], expected: Option<&Ty>) -> Ty {
        let expected_elems = match expected.map(|e| self.shallow(e)) {
            Some(Ty::Tuple(tys)) if tys.len() == elems.len() => Some(tys),
            _ => None,
        };
        let mut tys = Vec::with_capacity(elems.len());
        for (i, e) in elems.iter().enumerate() {
            let ty = match &expected_elems {
                Some(tys) => tys[i].clone(),
                None => self.infer.new_var(VarKind::General),
            };
            self.check_expr(e, Some(&ty));
            tys.push(ty);
        }
        Ty::Tuple(tys.into())
    }

    /// The element type an array expression is checked against: that of an expected array
    /// or slice (`&[1, 2]` where `&[i32]` is expected).
    fn expected_elem(&mut self, expected: Option<&Ty>) -> Option<Ty> {
        match expected.map(|e| self.shallow(e)) {
            Some(Ty::Array(t, _) | Ty::Slice(t)) => Some(*t),
            _ => None,
        }
    }

    /// Records `slice` for the arrays that are the value of `expr`: itself, a block's tail,
    /// or the branches of an `if` or `match`. Not a repeat expression or a `loop`'s
    /// `break` values, as in rustc.
    fn hint_slice(&mut self, expr: &Expr, slice: &Ty) {
        match &expr.kind {
            ExprKind::Array(_) => {
                self.slice_hints.insert(expr.id, slice.clone());
            }
            ExprKind::Paren(inner) => self.hint_slice(inner, slice),
            ExprKind::Block(block) => self.hint_block_slice(block, slice),
            ExprKind::If {
                then,
                els: Some(els),
                ..
            } => {
                self.hint_block_slice(then, slice);
                self.hint_slice(els, slice);
            }
            ExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.hint_slice(&arm.body, slice);
                }
            }
            _ => {}
        }
    }

    fn hint_block_slice(&mut self, block: &Block, slice: &Ty) {
        if let Some(tail) = &block.tail {
            self.hint_slice(tail, slice);
        }
    }

    /// `[a, b, c]`: the elements are merged into one type ([`Self::coerce_site`]), each
    /// checked with the expected element type as its hint, or with the first one's when
    /// nothing is expected (rustc's: `[r, { &a }]` is a mismatch for `r: &mut u8`, `[r,
    /// &a]` is not).
    fn check_array(&mut self, elems: &[Expr], expected: Option<&Ty>) -> Ty {
        let target = match self.expected_elem(expected) {
            Some(elem) if !self.is_open(&elem) => elem,
            _ => self.infer.new_var(VarKind::General),
        };
        let mut many = CoerceMany::new(target);
        for e in elems {
            let found = self.check_site(e, &many.target);
            self.merge_site(&mut many, e, &found);
        }
        let n = u64::try_from(elems.len()).expect("fewer than 2^64 elements");
        Ty::Array(Box::new(many.merged_ty().clone()), n)
    }

    /// [`Self::coerce_site`] for an array element, a `break` value or an arm of a `match` of
    /// expected type, reporting a mismatch.
    fn merge_site(&mut self, many: &mut CoerceMany, expr: &Expr, found: &Ty) {
        if let Err(merged) = self.coerce_site(many, strip_parens(expr).id, found) {
            if let Some((span, expected, found)) = self.uncoercible(expr.span, found, &merged) {
                self.mismatch(span, &expected, &found);
            }
        }
    }

    /// `[value; count]`: `count` is a `usize` constant; for a count other than 0 or 1 the
    /// operand is copied, so it must be `Copy` unless it names a `const` item (judged in
    /// `finish`, once its type is known).
    fn check_repeat(
        &mut self,
        expr: &Expr,
        value: &Expr,
        count: &Expr,
        expected: Option<&Ty>,
    ) -> Ty {
        let elem = self
            .expected_elem(expected)
            .unwrap_or_else(|| self.infer.new_var(VarKind::General));
        self.check_expr(value, Some(&elem));
        let Some(n) = self.array_len(count) else {
            return Ty::Error;
        };
        self.repeat_counts.insert(expr.id, n);
        // What the operand names is the type checker's choice for a trait's member.
        let named = strip_parens(value);
        let names_const = matches!(named.kind, ExprKind::Path(_)) && {
            let def = self.path_defs.get(&named.id).copied();
            let def = def.or(match self.resolve.res(named.id) {
                Res::Def(d) => Some(d),
                _ => None,
            });
            def.is_some_and(|d| self.resolve.def(d).kind == DefKind::Const)
        };
        if n > 1 && !names_const {
            self.pending_repeats.push((value.span, elem.clone()));
        }
        Ty::Array(Box::new(elem), n)
    }

    /// `base[index]`: the base looks through references to an array or a slice, and the
    /// index is a `usize`. The result is the element, a place.
    fn check_index(&mut self, expr: &Expr, base: &Expr, index: &Expr, unsized_ok: bool) -> Ty {
        self.unsized_place = true;
        let base_ty = self.check_expr(base, None);
        let base_ty = self.structurally_resolve(&base_ty, base.span);
        if let ExprKind::Range(lo, hi, _) = &index.kind {
            return self.check_range_index(
                expr,
                &base_ty,
                lo.as_deref(),
                hi.as_deref(),
                unsized_ok,
            );
        }
        let index_ty = self.check_expr(index, None);
        let mut ty = self.shallow(&base_ty);
        let mut autoderefs = 0;
        // Each autoderef step needs its type, as the base does: the element of an index
        // judged since (`r[0]` for `r = &a[v]` once `v` is a `usize`) is known here.
        while let Ty::Ref(_, inner) = ty {
            ty = self.structurally_resolve(&inner, base.span);
            autoderefs += 1;
        }
        let elem = match ty {
            Ty::Array(elem, _) | Ty::Slice(elem) => *elem,
            Ty::Error => return Ty::Error,
            Ty::Infer(v) if self.infer.kind(v) == VarKind::General => {
                self.error(
                    Diagnostic::error(
                        ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                        "type annotations needed",
                    )
                    .with_label(base.span, "the type of the indexed value must be known"),
                );
                self.infer.bind_error(&Ty::Infer(v));
                return Ty::Error;
            }
            _ => {
                let s = self.ty_str(&base_ty);
                self.error(
                    Diagnostic::error(
                        ErrorCode::NOT_INDEXABLE,
                        format!("cannot index into a value of type `{s}`"),
                    )
                    .with_label(expr.span, "not an array or a slice")
                    .with_note("only arrays and slices can be indexed"),
                );
                return Ty::Error;
            }
        };
        self.index_derefs.insert(expr.id, autoderefs);
        if self.index_undecided(&index_ty) {
            let out = self.infer.new_var(VarKind::General);
            self.watch_index(self.open_indexes.len(), &index_ty);
            self.open_indexes.push(Some(DeferredIndex {
                elem,
                index: index_ty,
                index_span: index.span,
                span: expr.span,
                out: out.clone(),
            }));
            return out;
        }
        self.check_index_type(&elem, &index_ty, index.span);
        elem
    }

    /// An index of type `index_ty` into a slice or an array of `elem`s must be a `usize`
    /// (an `{integer}` becomes one). Returns whether it is.
    fn check_index_type(&mut self, elem: &Ty, index_ty: &Ty, span: Span) -> bool {
        let usize_ty = Ty::Prim(PrimTy::Usize);
        if self.infer.unify(index_ty, &usize_ty).is_ok() {
            return true;
        }
        let found = self.ty_str(index_ty);
        let elem = self.infer.resolve(elem);
        self.invalid_index_error(elem, &found, span, "convert the index with `as usize`");
        false
    }

    /// E0335 "the type `[T]` cannot be indexed by `found`" (rustc's E0277), at the index.
    fn invalid_index_error(&mut self, elem: Ty, found: &str, span: Span, note: &str) {
        let slice = self.ty_str(&Ty::Slice(Box::new(elem)));
        self.error(
            Diagnostic::error(
                ErrorCode::INVALID_INDEX_TYPE,
                format!("the type `{slice}` cannot be indexed by `{found}`"),
            )
            .with_label(span, "slice indices are of type `usize`")
            .with_note(note.to_owned()),
        );
    }

    /// Whether an index of type `ty` waits for a later use (see [`DeferredIndex`]): a
    /// general variable (diverging or not) or `!`.
    fn index_undecided(&mut self, ty: &Ty) -> bool {
        self.is_open(ty) || self.shallow(ty).is_never()
    }

    /// A [`DeferredIndex`] whose index a later use decided: checked as an ordinary index,
    /// its element becoming the result.
    fn check_decided_index(&mut self, n: &DeferredIndex) {
        if !self.check_index_type(&n.elem, &n.index, n.index_span) {
            self.infer.bind_error(&n.out);
            return;
        }
        if self.infer.unify(&n.out, &n.elem).is_err() {
            // The element was used as another type before the index was decided (`let
            // y: bool = a[v]; v = 0usize;`, rustc's E0271 at the index expression).
            let (out, elem) = (self.infer.resolve(&n.out), self.infer.resolve(&n.elem));
            self.mismatch(n.span, &out, &elem);
        }
    }

    /// Records that the open index in `slot`, of type `index`, waits on its variable's
    /// root, until the inference table's change log reports it decided.
    fn watch_index(&mut self, slot: usize, index: &Ty) {
        let Ty::Infer(root) = self.shallow(index) else {
            return;
        };
        if self.index_watch.is_empty() {
            // What the log holds so far concerns no index.
            self.index_cursor = self.infer.changes_len();
        }
        self.index_watch.entry(root).or_default().push(slot);
    }

    /// Judges the indexes ([`DeferredIndex`]) a later use decided. Returns whether one was.
    /// Only those whose root the change log reports decided are looked at; a join of two
    /// general variables only moves the watch (rustc selects its pending obligations at
    /// every coercion of an unresolved type, and a body may hold thousands of open
    /// indexes over thousands of statements).
    fn judge_open_indexes(&mut self) -> bool {
        let mut judged = false;
        loop {
            if self.index_watch.is_empty() {
                return judged;
            }
            let changes = self.infer.changes_since(self.index_cursor).to_vec();
            self.index_cursor = self.infer.changes_len();
            let mut woken = Vec::new();
            for change in changes {
                match change {
                    Change::Joined { from, into } => {
                        let Some(mut moved) = self.index_watch.remove(&from) else {
                            continue;
                        };
                        let waiting = self.index_watch.entry(into).or_default();
                        // The longer list stays put: moving is linear in the shorter one.
                        if waiting.len() < moved.len() {
                            std::mem::swap(waiting, &mut moved);
                        }
                        waiting.append(&mut moved);
                    }
                    Change::Decided(root) => {
                        if let Some(slots) = self.index_watch.remove(&root) {
                            woken.extend(slots);
                        }
                    }
                }
            }
            if woken.is_empty() {
                return judged;
            }
            // In the order the indexes were checked, as their reports are.
            woken.sort_unstable();
            let mut decided = false;
            for slot in woken {
                let Some(n) = self.open_indexes[slot].take() else {
                    continue;
                };
                if self.index_undecided(&n.index) {
                    let index = n.index.clone();
                    self.open_indexes[slot] = Some(n);
                    self.watch_index(slot, &index);
                    continue;
                }
                decided = true;
                self.check_decided_index(&n);
            }
            // What one judged may decide another's index (`let x = a[v]; a[x]`).
            if !decided {
                return judged;
            }
            judged = true;
        }
    }

    /// The indexes ([`DeferredIndex`]) still open when the body is done and not
    /// diverging: nothing decided the index, which is E0313 (rustc's E0283, `_:
    /// SliceIndex<[T]>`) among the body's ambiguities. The diverging ones stay for
    /// [`Self::check_never_indexes`].
    fn collect_open_indexes(&mut self) {
        self.index_watch.clear();
        for n in std::mem::take(&mut self.open_indexes).into_iter().flatten() {
            if self.is_never_like(&n.index) {
                self.open_indexes.push(Some(n));
                continue;
            }
            let report = Diagnostic::error(
                ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                "type annotations needed",
            )
            .with_label(n.index_span, "cannot infer the type of the index")
            .with_note(
                "an array or a slice is indexed by a `usize` or a range of them: give the index a type annotation",
            );
            // The element is the same problem (see `ambiguous_results`).
            self.ambiguous_results.push((n.out, vec![n.index.clone()]));
            // rustc's obligation is `_: SliceIndex<[T]>`, whose `Self` is the index: one
            // report per body however many indexes stay open. It is registered once the
            // index is checked, after the obligations of the index expression itself
            // (`a[i.into()]` is the report of `u8: Into<_>`).
            self.ambiguities.push(Ambiguity {
                at: Span {
                    start: n.index_span.end,
                    ..n.span
                },
                known_self: false,
                local: false,
                tys: vec![n.index],
                report: Some(report),
            });
        }
    }

    /// The open operations and indexes nothing decided, as ambiguities, their results
    /// made error types once all are recorded.
    fn collect_open_obligations(&mut self) {
        self.collect_open_operations();
        self.collect_open_indexes();
        self.bind_ambiguous_results();
    }

    /// Makes the [`Self::ambiguous_results`] error types, once every ambiguity of the open
    /// operations and indexes is recorded, so that one fed by another's result is not
    /// reported again (`let x = 1u8 + w; let y = 1u8 + x;` is one report, at `w`). Only a
    /// result that reaches back to its own ambiguity's types, through the results of
    /// others, stays open for its report (`v = a[v];`, `v = v + 1;`, `let x = a[v]; v =
    /// a[x];`, `v = a[w]; w = a[v];`): binding it would leave no ambiguity of the cycle
    /// anything to report. Those become error types once reported
    /// ([`Self::report_ambiguities`]).
    fn bind_ambiguous_results(&mut self) {
        let results = std::mem::take(&mut self.ambiguous_results);
        if results.is_empty() {
            return;
        }
        let outs: Vec<Vec<Ty>> = results
            .iter()
            .map(|(out, _)| self.open_vars(std::slice::from_ref(out)))
            .collect();
        let ins: Vec<Vec<Ty>> = results.iter().map(|(_, tys)| self.open_vars(tys)).collect();
        // A result feeds every ambiguity that names one of its variables.
        let mut readers: HashMap<Ty, Vec<usize>> = HashMap::default();
        for (j, vars) in ins.iter().enumerate() {
            for v in vars {
                readers.entry(v.clone()).or_default().push(j);
            }
        }
        let feeds: Vec<Vec<usize>> = outs
            .iter()
            .map(|vars| {
                let mut next: Vec<usize> = vars
                    .iter()
                    .filter_map(|v| readers.get(v))
                    .flatten()
                    .copied()
                    .collect();
                next.sort_unstable();
                next.dedup();
                next
            })
            .collect();
        let cyclic = on_cycles(&feeds);
        let kept: HashSet<Ty> = (0..results.len())
            .filter(|&i| cyclic[i])
            .flat_map(|i| ins[i].iter().chain(&outs[i]).cloned())
            .collect();
        for (i, vars) in outs.iter().enumerate() {
            if cyclic[i] {
                continue;
            }
            for v in vars {
                if !kept.contains(v) {
                    self.infer.bind_error(v);
                }
            }
        }
    }

    /// Judges the indexes [`Self::collect_open_indexes`] left, with the operations on `!`
    /// before the fallback: an index still `!` or diverging is `!`, which no `SliceIndex`
    /// impl takes (rustc's E0277). rustc coerces the index to a fresh variable, which the
    /// fallback makes an error type in a body tainted by errors (`tainted`): nothing is
    /// reported there.
    fn check_never_indexes(&mut self, tainted: bool) {
        for n in std::mem::take(&mut self.open_indexes).into_iter().flatten() {
            self.infer.bind_error(&n.out);
            if tainted {
                continue;
            }
            // Reported after the fallback, which names the element as it leaves it
            // (`[i32]`, not `[{integer}]`).
            let elem = self.infer.resolve_with_defaults(&n.elem);
            self.invalid_index_error(
                elem,
                "!",
                n.index_span,
                "`!` does not coerce to `usize` here: the index goes through `Index`, which has no implementation for `!`",
            );
        }
    }

    /// `e[a..b]` (and the other range forms, #10): `e` is a string, an array or a slice,
    /// through references, and the place is a `str` or a `[T]`, valid only where an
    /// unsized place is (borrowed, indexed, measured). Each bound is a `usize`.
    fn check_range_index(
        &mut self,
        expr: &Expr,
        base_ty: &Ty,
        lo: Option<&Expr>,
        hi: Option<&Expr>,
        unsized_ok: bool,
    ) -> Ty {
        let usize_ty = Ty::Prim(PrimTy::Usize);
        for bound in lo.into_iter().chain(hi) {
            self.check_expr(bound, Some(&usize_ty));
        }
        let mut ty = self.shallow(base_ty);
        let mut autoderefs = 0;
        while let Ty::Ref(_, inner) = ty {
            ty = self.structurally_resolve(&inner, expr.span);
            autoderefs += 1;
        }
        let place_ty = match ty {
            Ty::Prim(PrimTy::Str) => Ty::Prim(PrimTy::Str),
            Ty::Array(elem, _) | Ty::Slice(elem) => Ty::Slice(elem),
            Ty::Error => return Ty::Error,
            Ty::Infer(v) if self.infer.kind(v) == VarKind::General => {
                self.error(
                    Diagnostic::error(
                        ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                        "type annotations needed",
                    )
                    .with_label(expr.span, "the type of the indexed value must be known"),
                );
                self.infer.bind_error(&Ty::Infer(v));
                return Ty::Error;
            }
            _ => {
                let s = self.ty_str(base_ty);
                self.error(
                    Diagnostic::error(
                        ErrorCode::NOT_INDEXABLE,
                        format!("cannot index into a value of type `{s}`"),
                    )
                    .with_label(expr.span, "not a string, an array or a slice")
                    .with_note("only strings, arrays and slices can be indexed by a range"),
                );
                return Ty::Error;
            }
        };
        if !unsized_ok && !collect::check_sized(&place_ty, expr.span, self.sink) {
            return Ty::Error;
        }
        self.index_derefs.insert(expr.id, autoderefs);
        place_ty
    }

    /// `e.len()` where `e` is an array or a slice, through references: a `usize`. `None`
    /// when `e` is something else; another method of an array is reported here.
    fn check_len_call(
        &mut self,
        expr: &Expr,
        recv_ty: &Ty,
        method: &sabiko_ast::Ident,
        args: &[Expr],
    ) -> Option<Ty> {
        let mut ty = self.shallow(recv_ty);
        let mut autoderefs = 0;
        while let Ty::Ref(_, inner) = ty {
            ty = self.shallow(&inner);
            autoderefs += 1;
        }
        if !matches!(ty, Ty::Array(..) | Ty::Slice(_) | Ty::Prim(PrimTy::Str)) {
            return None;
        }
        if method.name != "len"
            && !self
                .resolve
                .trait_items_in_scope(&method.name, self.in_prelude)
                .is_empty()
        {
            // A trait's method, which the probe finds (or reports).
            return None;
        }
        let slice_like = !matches!(ty, Ty::Prim(PrimTy::Str));
        if slice_like && self.resolve.slice_method(&method.name).is_some() {
            // A method of the prelude's `impl<T> [T]` (decision 93), which the probe finds.
            return None;
        }
        for a in args {
            self.check_expr(a, None);
        }
        if method.name != "len" {
            let shown = self.ty_str(recv_ty);
            self.error(
                Diagnostic::error(
                    ErrorCode::UNKNOWN_METHOD,
                    format!("no method named `{}` found for `{shown}`", method.name),
                )
                .with_label(method.span, "method not found")
                .with_note(if slice_like {
                    "arrays and slices have `len()` and the methods of `library/core/slice.sabi` for now"
                } else {
                    "strings have one method for now, `len()`"
                }),
            );
            return Some(Ty::Error);
        }
        if !args.is_empty() {
            let d = Self::wrong_arg_count("method", 0, args.len(), expr.span);
            self.error(d);
        }
        self.len_calls.insert(expr.id, autoderefs);
        Some(Ty::Prim(PrimTy::Usize))
    }

    /// Edition 2024 reserves binding modifiers under a reference default binding mode:
    /// `let (mut a, b) = &t;` and `let (ref a, b) = &t;` are errors (rustc's
    /// "implicitly-borrowing pattern"), where 2021 bound by value again or ignored the `ref`.
    fn binding_modifier_under_ref(&mut self, pat: &Pat, explicit_ref: bool, ty: &Ty) {
        let (message, label) = if explicit_ref {
            (
                "cannot explicitly borrow within an implicitly-borrowing pattern",
                "explicit `ref` binding modifier not allowed when implicitly borrowing",
            )
        } else {
            (
                "cannot mutably bind by value within an implicitly-borrowing pattern",
                "`mut` binding modifier not allowed when implicitly borrowing",
            )
        };
        let found = self.ty_str(ty);
        self.error(
            Diagnostic::error(ErrorCode::BINDING_MODIFIER_UNDER_REF, message)
                .with_label(pat.span, label)
                .with_note(format!(
                    "`{found}` is matched through a reference here, so the binding already borrows it (edition 2024)"
                ))
                .with_note("remove the modifier, or match on the value instead of the reference"),
        );
    }

    /// Checks a binding pattern against the type of the value it binds, recording the
    /// type of every local it introduces. `init_span` points at the initialiser, for
    /// diagnostics. A tuple pattern matched against a reference to a tuple looks through
    /// the reference and binds references to the elements (default binding modes: `let (a,
    /// b) = &t;` gives `a: &A`); a `mut`/`ref` modifier in that mode is an error (edition
    /// 2024, [`Self::binding_modifier_under_ref`]).
    fn check_pat(&mut self, pat: &Pat, ty: &Ty, init_span: Option<Span>) {
        self.check_pat_in_mode(pat, ty, None, init_span);
    }

    #[allow(clippy::too_many_lines)]
    fn check_pat_in_mode(
        &mut self,
        pat: &Pat,
        ty: &Ty,
        by_ref: Option<Mutability>,
        init_span: Option<Span>,
    ) {
        self.pat_types.insert(pat.id, ty.clone());
        // A lone identifier that names a constant, a unit struct or a variant is a path
        // pattern by now (the resolver rewrote it), as is an assignee naming one.
        match &pat.kind {
            PatKind::Ident {
                by_ref: explicit_ref,
                mutable,
                name,
                sub,
            } => {
                if by_ref.is_some() && (*explicit_ref || *mutable) {
                    self.binding_modifier_under_ref(pat, *explicit_ref, ty);
                }
                if let Some(local) = self.resolve.local_of_pat(pat.id) {
                    let binding_ty = if *explicit_ref {
                        let m = Mutability::from_bool(*mutable);
                        self.ref_bindings.insert(pat.id, m);
                        Ty::Ref(m, Box::new(ty.clone()))
                    } else {
                        match by_ref {
                            Some(m) if !mutable => {
                                self.ref_bindings.insert(pat.id, m);
                                Ty::Ref(m, Box::new(ty.clone()))
                            }
                            _ => ty.clone(),
                        }
                    };
                    if self.or_bindings.contains(&local) {
                        // A later alternative of an or-pattern: the same type as before.
                        let first = self.local_types[&local].clone();
                        if self.infer.unify(&first, &binding_ty).is_err() {
                            let (f, b) = (self.ty_str(&first), self.ty_str(&binding_ty));
                            self.error(
                                Diagnostic::error(ErrorCode::TYPE_MISMATCH, "mismatched types")
                                    .with_label(name.span, format!("expected `{f}`, found `{b}`"))
                                    .with_note(
                                        "a binding must have the same type in every alternative of an or-pattern",
                                    ),
                            );
                        }
                    } else {
                        self.local_types.insert(local, binding_ty);
                        self.local_spans.insert(local, pat.span);
                    }
                }
                if let Some(sub) = sub {
                    self.check_pat_in_mode(sub, ty, by_ref, init_span);
                }
            }
            PatKind::Wild | PatKind::Rest => {}
            PatKind::Ref { pat: sub, mutable } => {
                let inner = self.check_ref_pat(pat, *mutable, ty, by_ref);
                // A `&` pattern resets the default binding mode to by-value.
                self.check_pat_in_mode(sub, &inner, None, init_span);
            }
            PatKind::Assignee(_) => {
                // A fresh local of the value's type, assigned to the place afterwards.
                if let Some(local) = self.resolve.local_of_pat(pat.id) {
                    self.local_types.insert(local, ty.clone());
                    self.local_spans.insert(local, pat.span);
                }
            }
            PatKind::Or(alts) => {
                let mut bound = Vec::new();
                for (i, alt) in alts.iter().enumerate() {
                    self.check_pat_in_mode(alt, ty, by_ref, init_span);
                    if i == 0 {
                        alt.walk_idents(&mut |p| {
                            if let Some(l) = self.resolve.local_of_pat(p.id) {
                                bound.push(l);
                            }
                        });
                        for &l in &bound {
                            self.or_bindings.insert(l);
                        }
                    }
                }
                for l in bound {
                    self.or_bindings.remove(&l);
                }
            }
            PatKind::Tuple(elems) => {
                let (ty, by_ref) = self.peel_pat_refs(pat, ty, by_ref);
                let rest = elems.iter().position(|p| matches!(p.kind, PatKind::Rest));
                let fixed = elems.len() - usize::from(rest.is_some());
                let elem_tys = match ty {
                    Ty::Tuple(tys) if rest.is_none() && tys.len() == elems.len() => *tys,
                    Ty::Tuple(tys) if rest.is_some() && tys.len() >= fixed => *tys,
                    Ty::Unit if fixed == 0 => Vec::new(),
                    Ty::Error => vec![Ty::Error; fixed],
                    Ty::Infer(v) if rest.is_none() && self.infer.kind(v) == VarKind::General => {
                        let tys: Vec<Ty> = elems
                            .iter()
                            .map(|_| self.infer.new_var(VarKind::General))
                            .collect();
                        let tuple = if tys.is_empty() {
                            Ty::Unit
                        } else {
                            Ty::Tuple(tys.clone().into())
                        };
                        let _ = self.infer.unify(&Ty::Infer(v), &tuple);
                        tys
                    }
                    other => {
                        self.pat_mismatch(pat, elems.len(), &other, init_span);
                        vec![Ty::Error; fixed]
                    }
                };
                self.check_subpats(elems, &elem_tys, by_ref, init_span);
            }
            PatKind::Slice(elems) => {
                let (ty, by_ref) = self.peel_pat_refs(pat, ty, by_ref);
                let (elem_ty, rest_ty) = self.check_slice_pat(pat, elems, &ty, init_span);
                let (before, rest, after) = split_slice_pat(elems);
                for p in before.iter().chain(after) {
                    self.check_pat_in_mode(p, &elem_ty, by_ref, init_span);
                }
                // A lone `..` binds nothing, so it needs no type.
                if let Some(rest) = rest.filter(|r| !matches!(r.kind, PatKind::Rest)) {
                    self.check_pat_in_mode(rest, &rest_ty, by_ref, init_span);
                }
            }
            PatKind::Path(path) => {
                let res = self.resolve.pat_res(pat.id).unwrap_or(Res::Err);
                let (res, trait_args) = self.select_pat_trait_member(pat, path, res);
                let ty = self.peel_unless_const(pat, res, ty, by_ref);
                self.check_path_pat(pat, res, trait_args, &ty, init_span);
            }
            PatKind::TupleStruct(path, elems) => {
                let (ty, by_ref) = self.peel_pat_refs(pat, ty, by_ref);
                let rest = elems.iter().position(|p| matches!(p.kind, PatKind::Rest));
                let fixed = elems.len() - usize::from(rest.is_some());
                // `S::N(..)` naming a trait's member is never a constructor: the error
                // names the member the type has, or says that it has none, as rustc's does.
                let res = match self.resolve.pat_res(pat.id) {
                    Some(Res::Def(def))
                        if self.resolve.parent_kind(def) == Some(DefKind::Trait) =>
                    {
                        self.select_trait_item(pat.id, path, def)
                            .map(|(chosen, _)| Res::Def(chosen))
                    }
                    res => res,
                };
                let field_tys = match res {
                    Some(Res::Def(ctor)) if self.resolve.def(ctor).kind == DefKind::Variant => {
                        let (adt_def, index) = self.variant_of(ctor);
                        let adt = self.items.adt(adt_def).clone();
                        let variant = adt.variant(index);
                        let vname = self.resolve.qualified_name(ctor);
                        match variant.kind {
                            VariantKind::Tuple => {
                                let args = self.expect_enum_pat(pat, adt_def, &ty, init_span);
                                self.pat_variants.insert(pat.id, (adt_def, index));
                                let n = variant.fields.len();
                                if (rest.is_none() && fixed != n) || fixed > n {
                                    self.error(
                                        Diagnostic::error(
                                            ErrorCode::PATTERN_ARITY,
                                            format!(
                                                "this pattern has {} field{}, but the corresponding tuple variant has {n} field{}",
                                                fixed,
                                                if fixed == 1 { "" } else { "s" },
                                                if n == 1 { "" } else { "s" }
                                            ),
                                        )
                                        .with_label(pat.span, format!("expected {n} field{}, found {fixed}", if n == 1 { "" } else { "s" }))
                                        .with_label(variant.span, "tuple variant has fields here"),
                                    );
                                    None
                                } else {
                                    Some(
                                        variant
                                            .fields
                                            .iter()
                                            .map(|f| adt.field_ty(&f.ty, &args))
                                            .collect::<Vec<_>>(),
                                    )
                                }
                            }
                            VariantKind::Unit => {
                                self.shape_error(
                                    path.span,
                                    format!("expected tuple struct or tuple variant, found unit variant `{vname}`"),
                                    "not a tuple struct or tuple variant",
                                );
                                None
                            }
                            VariantKind::Named => {
                                self.shape_error(
                                    path.span,
                                    format!("expected tuple struct or tuple variant, found struct variant `{vname}`"),
                                    "not a tuple struct or tuple variant",
                                );
                                None
                            }
                        }
                    }
                    Some(Res::Def(def)) => {
                        let info = self.resolve.def(def);
                        let what = format!(
                            "expected tuple struct or tuple variant, found {} `{}`",
                            info.kind.describe(),
                            info.name
                        );
                        self.shape_error(path.span, what, "not a tuple struct or tuple variant");
                        None
                    }
                    _ => None,
                };
                let field_tys = field_tys.unwrap_or_else(|| vec![Ty::Error; fixed]);
                self.check_subpats(elems, &field_tys, by_ref, init_span);
            }
            PatKind::Struct { fields, rest, .. } => {
                let (ty, by_ref) = self.peel_pat_refs(pat, ty, by_ref);
                let target = match self.resolve.pat_res(pat.id) {
                    Some(Res::Def(def)) if self.resolve.def(def).kind == DefKind::Variant => {
                        let (adt_def, index) = self.variant_of(def);
                        let args = self.expect_enum_pat(pat, adt_def, &ty, init_span);
                        self.pat_variants.insert(pat.id, (adt_def, index));
                        let fields = self.items.adt(adt_def).variant(index).fields.clone();
                        Some((
                            self.instance_fields(adt_def, &fields, &args),
                            format!("variant `{}`", self.resolve.qualified_name(def)),
                        ))
                    }
                    Some(Res::Def(def)) if self.resolve.def(def).kind == DefKind::Struct => {
                        let args = match pat_path(pat) {
                            Some(path) => self.adt_args(def, path),
                            None => self.fresh_adt_args(def),
                        };
                        let inst = Ty::Adt(def, args.clone().into());
                        if self.try_coerce(&inst, &ty).is_err() {
                            self.mismatch(pat.span, &ty, &inst);
                        }
                        let adt = self.items.adt(def);
                        let (fields, name) = (adt.fields.clone(), adt.name.clone());
                        Some((
                            self.instance_fields(def, &fields, &args),
                            format!("struct `{name}`"),
                        ))
                    }
                    _ => None,
                };
                let Some((defs, what)) = target else {
                    for f in fields {
                        self.check_pat_in_mode(&f.pat, &Ty::Error, by_ref, init_span);
                    }
                    return;
                };
                let mut seen = vec![false; defs.len()];
                for f in fields {
                    if let Some(i) = defs.iter().position(|d| d.name == f.name.name) {
                        if seen[i] {
                            self.error(
                                Diagnostic::error(
                                    ErrorCode::DUPLICATE_FIELD_INIT,
                                    format!(
                                        "field `{}` bound multiple times in the pattern",
                                        f.name.name
                                    ),
                                )
                                .with_label(f.name.span, "multiple uses of field"),
                            );
                        }
                        seen[i] = true;
                        let fty = defs[i].ty.clone();
                        self.check_pat_in_mode(&f.pat, &fty, by_ref, init_span);
                    } else {
                        self.error(
                            Diagnostic::error(
                                ErrorCode::UNKNOWN_FIELD,
                                format!("{what} does not have a field named `{}`", f.name.name),
                            )
                            .with_label(f.name.span, format!("{what} does not have this field")),
                        );
                        self.check_pat_in_mode(&f.pat, &Ty::Error, by_ref, init_span);
                    }
                }
                if rest.is_none() {
                    let missing: Vec<String> = defs
                        .iter()
                        .zip(&seen)
                        .filter(|(_, s)| !**s)
                        .map(|(d, _)| format!("`{}`", d.name))
                        .collect();
                    if !missing.is_empty() {
                        let list = join_and(&missing);
                        self.error(
                            Diagnostic::error(
                                ErrorCode::MISSING_FIELDS,
                                format!(
                                    "pattern does not mention field{} {list}",
                                    if missing.len() == 1 { "" } else { "s" }
                                ),
                            )
                            .with_label(
                                pat.span,
                                format!(
                                    "missing field{} {list}",
                                    if missing.len() == 1 { "" } else { "s" }
                                ),
                            )
                            .with_note("ignore the other fields with `..`"),
                        );
                    }
                }
            }
            PatKind::Lit(e) => {
                // A string literal matches a `&str` itself; any other literal looks
                // through references.
                // (rustc does not peel references for it either: `match &s { "a" => .. }`
                // with `s: &str` is a mismatch.)
                let ty = if matches!(e.kind, ExprKind::Lit(Lit::Str(_))) {
                    ty.clone()
                } else {
                    self.peel_pat_refs(pat, ty, by_ref).0
                };
                self.check_pat_expr(e, &ty);
            }
            PatKind::Range(lo, hi, _) => {
                let (ty, _) = self.peel_pat_refs(pat, ty, by_ref);
                for bound in [lo, hi].into_iter().flatten() {
                    self.check_pat_expr(bound, &ty);
                }
                let t = self.shallow(&ty);
                let ok = match &t {
                    Ty::Prim(p) => p.is_numeric() || *p == PrimTy::Char,
                    Ty::Infer(v) => matches!(self.infer.kind(*v), VarKind::Int | VarKind::Float),
                    Ty::Error => true,
                    _ => false,
                };
                if !ok {
                    let found = self.ty_str(&t);
                    self.error(
                        Diagnostic::error(
                            ErrorCode::TYPE_MISMATCH,
                            "only `char` and numeric types are allowed in range patterns",
                        )
                        .with_label(
                            pat.span,
                            format!("this is of type `{found}` but it should be `char` or numeric"),
                        ),
                    );
                }
            }
        }
    }

    /// A `&p` or `&mut p` pattern (#49) against a value of `ty`: the type its subpattern
    /// matches. The pattern does not look through references (`&p` against `&&T` matches
    /// the outer one); a non-reference type or a reference of the other mutability is a
    /// mismatch (rustc's E0308), and under a by-reference default binding mode the pattern
    /// is E0337, edition 2024's "cannot explicitly dereference within an
    /// implicitly-borrowing pattern".
    fn check_ref_pat(
        &mut self,
        pat: &Pat,
        mutable: bool,
        ty: &Ty,
        by_ref: Option<Mutability>,
    ) -> Ty {
        let m = Mutability::from_bool(mutable);
        let written = if mutable { "&mut _" } else { "&_" };
        let inner = match self.shallow(ty) {
            Ty::Ref(found, inner) if found == m => *inner,
            Ty::Error => return Ty::Error,
            Ty::Infer(v) if self.infer.kind(v) == VarKind::General => {
                let inner = self.infer.new_var(VarKind::General);
                let _ = self
                    .infer
                    .unify(&Ty::Infer(v), &Ty::Ref(m, Box::new(inner.clone())));
                inner
            }
            found @ Ty::Ref(..) => {
                let f = self.ty_str(&found);
                self.error(
                    Diagnostic::error(ErrorCode::TYPE_MISMATCH, "mismatched types")
                        .with_label(pat.span, "types differ in mutability")
                        .with_note(format!("expected `{f}`, found `{written}`")),
                );
                return Ty::Error;
            }
            found => {
                let f = self.ty_str(&found);
                let mut d = Diagnostic::error(ErrorCode::TYPE_MISMATCH, "mismatched types")
                    .with_label(pat.span, format!("expected `{f}`, found `{written}`"));
                if !matches!(found, Ty::Infer(_)) {
                    d = d.with_note(format!(
                        "a reference pattern matches a reference; `{f}` is not one"
                    ));
                }
                self.error(d);
                return Ty::Error;
            }
        };
        if by_ref.is_some() {
            let found = self.ty_str(ty);
            self.error(
                Diagnostic::error(
                    ErrorCode::BINDING_MODIFIER_UNDER_REF,
                    "cannot explicitly dereference within an implicitly-borrowing pattern",
                )
                .with_label(pat.span, "reference pattern not allowed when implicitly borrowing")
                .with_note(format!(
                    "`{found}` is matched through a reference here, so the pattern already borrows it (edition 2024)"
                ))
                .with_note("remove the `&`, or match on the value instead of the reference"),
            );
        }
        inner
    }

    /// The types of the elements and of the rest element of the slice pattern `pat`
    /// against a value of `ty` (references already peeled): `T` and `[T; N - n]` for an
    /// array `[T; N]` matched by `n` elements and a rest, `T` and `[T]` for a slice.
    fn check_slice_pat(
        &mut self,
        pat: &Pat,
        elems: &[Pat],
        ty: &Ty,
        init_span: Option<Span>,
    ) -> (Ty, Ty) {
        let (before, rest, after) = split_slice_pat(elems);
        let count = (before.len() + after.len()) as u64;
        match ty {
            Ty::Array(elem, len) => {
                let rest_ty = match len.checked_sub(count) {
                    Some(left) if rest.is_some() => Ty::Array(elem.clone(), left),
                    Some(0) => Ty::Error,
                    _ => {
                        self.array_pat_length(pat, count, rest.is_some(), *len);
                        Ty::Error
                    }
                };
                ((**elem).clone(), rest_ty)
            }
            Ty::Slice(elem) => ((**elem).clone(), ty.clone()),
            Ty::Error => (Ty::Error, Ty::Error),
            Ty::Infer(v) if self.infer.kind(*v) == VarKind::General => {
                if rest.is_none() && self.pat_decides_array {
                    let elem = self.infer.new_var(VarKind::General);
                    let array = Ty::Array(Box::new(elem.clone()), count);
                    let _ = self.infer.unify(ty, &array);
                    return (elem, Ty::Error);
                }
                self.error(
                    Diagnostic::error(
                        ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                        "type annotations needed",
                    )
                    .with_label(
                        pat.span,
                        "the type must be known to match it with this slice pattern",
                    ),
                );
                self.infer.bind_error(ty);
                (Ty::Error, Ty::Error)
            }
            other => {
                let f = self.ty_str(other);
                let mut d = Diagnostic::error(
                    ErrorCode::NOT_A_SLICE,
                    format!("expected an array or slice, found `{f}`"),
                )
                .with_label(
                    pat.span,
                    format!("pattern cannot match with input type `{f}`"),
                );
                if let Some(span) = init_span {
                    d = d.with_label(span, "in the pattern of this value");
                }
                self.error(d);
                (Ty::Error, Ty::Error)
            }
        }
    }

    /// An array pattern of `count` elements, or at least as many with a `..`, for an array
    /// of `len` (rustc's E0527 and E0528).
    fn array_pat_length(&mut self, pat: &Pat, count: u64, has_rest: bool, len: u64) {
        let s = |n: u64| if n == 1 { "" } else { "s" };
        let (at_least, label) = if has_rest {
            (
                "at least ",
                format!("pattern cannot match array of {len} element{}", s(len)),
            )
        } else {
            ("", format!("expected {len} element{}", s(len)))
        };
        self.error(
            Diagnostic::error(
                ErrorCode::ARRAY_PATTERN_LENGTH,
                format!(
                    "pattern requires {at_least}{count} element{} but array has {len}",
                    s(count)
                ),
            )
            .with_label(pat.span, label),
        );
    }

    /// Checks `pats` (with at most one `..`) against `tys`, the types of the elements or
    /// fields; `..` stands for the ones in the middle.
    fn check_subpats(
        &mut self,
        pats: &[Pat],
        tys: &[Ty],
        by_ref: Option<Mutability>,
        init_span: Option<Span>,
    ) {
        // `..` (no position) matches no one value, so it has no type: an error type would
        // break the postcondition that one implies a reported error (decision 94).
        for (p, ty) in pats.iter().zip(rest_positions(pats, tys.len())) {
            if let Some(i) = ty {
                let t = tys.get(i).cloned().unwrap_or(Ty::Error);
                self.check_pat_in_mode(p, &t, by_ref, init_span);
            }
        }
    }

    /// A pattern that is not a binding matched against a reference looks through it
    /// (default binding modes): every reference peeled makes the default
    /// binding mode `ref` (`ref mut` for `&mut`, unless a `&` was already crossed).
    fn peel_pat_refs(
        &mut self,
        pat: &Pat,
        ty: &Ty,
        by_ref: Option<Mutability>,
    ) -> (Ty, Option<Mutability>) {
        let mut ty = self.shallow(ty);
        if self.in_assignee {
            return (ty, by_ref);
        }
        let mut by_ref = by_ref;
        let mut derefs = 0;
        while let Ty::Ref(m, inner) = ty {
            by_ref = Some(match by_ref {
                Some(Mutability::Not) => Mutability::Not,
                _ => m,
            });
            derefs += 1;
            ty = self.shallow(&inner);
        }
        if derefs > 0 {
            self.pat_derefs.insert(pat.id, derefs);
        }
        (ty, by_ref)
    }

    /// A path pattern (`E::V`, a constant, a unit struct) against a value of `ty`
    /// (references already peeled).
    /// The type a path pattern is checked against. A unit struct or variant peels
    /// references off the matched type (default binding modes), a constant does not, as
    /// in rustc (`AdjustMode::Pass`): `match &mut k { Z => .. }` is E0300 for `const Z:
    /// u16`, though a literal there would peel.
    fn peel_unless_const(
        &mut self,
        pat: &Pat,
        res: Res,
        ty: &Ty,
        by_ref: Option<Mutability>,
    ) -> Ty {
        if matches!(res, Res::Def(def) if self.resolve.def(def).kind == DefKind::Const) {
            return ty.clone();
        }
        self.peel_pat_refs(pat, ty, by_ref).0
    }

    /// What the path pattern `pat` names when the resolver's `res` is a trait's member
    /// (`S::N`): the member [`Self::select_trait_member`] chooses and its trait's
    /// arguments, or nothing (reported). Any other `res` is returned as it is.
    fn select_pat_trait_member(
        &mut self,
        pat: &Pat,
        path: &sabiko_ast::Path,
        res: Res,
    ) -> (Res, Option<Vec<Ty>>) {
        match res {
            Res::Def(def) if self.resolve.parent_kind(def) == Some(DefKind::Trait) => {
                match self.select_trait_member(pat.id, path, def) {
                    Some((chosen, args)) => (Res::Def(chosen), Some(args)),
                    None => (Res::Err, None),
                }
            }
            res => (res, None),
        }
    }

    /// The path pattern `pat` naming `res`, with the trait's arguments when `res` is a
    /// trait's member ([`Self::select_pat_trait_member`]), against a value of type `ty`.
    fn check_path_pat(
        &mut self,
        pat: &Pat,
        res: Res,
        trait_args: Option<Vec<Ty>>,
        ty: &Ty,
        init_span: Option<Span>,
    ) {
        let Res::Def(def) = res else {
            return;
        };
        let info = self.resolve.def(def);
        match info.kind {
            DefKind::Variant => {
                let (adt_def, index) = self.variant_of(def);
                let kind = self.items.adt(adt_def).variant(index).kind;
                let name = self.resolve.qualified_name(def);
                match kind {
                    VariantKind::Unit => {
                        self.expect_enum_pat(pat, adt_def, ty, init_span);
                        self.pat_variants.insert(pat.id, (adt_def, index));
                    }
                    VariantKind::Tuple => self.shape_error(
                        pat.span,
                        format!("expected unit struct, unit variant or constant, found tuple variant `{name}`"),
                        "not a unit struct, unit variant or constant",
                    ),
                    VariantKind::Named => self.shape_error(
                        pat.span,
                        format!("expected unit struct, unit variant or constant, found struct variant `{name}`"),
                        "not a unit struct, unit variant or constant",
                    ),
                }
            }
            DefKind::Const => {
                let cty = match (trait_args, pat_path(pat)) {
                    (Some(args), _) => self.trait_const_ty(pat.id, pat.span, def, args),
                    (None, Some(path)) if !self.resolve.generics(def).is_empty() => {
                        self.check_generic_const_path(pat.id, pat.span, path, def)
                    }
                    _ => self.const_ty(def),
                };
                if self.try_coerce(&cty, ty).is_err() {
                    self.pat_type_mismatch(pat.span, ty, &cty, init_span);
                } else if collect::has_array(&cty) {
                    self.error(
                        Diagnostic::error(
                            ErrorCode::UNSUPPORTED_SYNTAX,
                            "constants of array type cannot be used in patterns yet",
                        )
                        .with_label(pat.span, "a constant of array type"),
                    );
                }
            }
            DefKind::Struct if self.items.adt(def).is_unit => {
                let args = match pat_path(pat) {
                    Some(path) => self.adt_args(def, path),
                    None => self.fresh_adt_args(def),
                };
                let inst = Ty::Adt(def, args.into());
                if self.try_coerce(&inst, ty).is_err() {
                    self.pat_type_mismatch(pat.span, ty, &inst, init_span);
                }
            }
            kind => {
                let name = info.name.clone();
                self.shape_error(
                    pat.span,
                    format!(
                        "expected unit struct, unit variant or constant, found {} `{name}`",
                        kind.describe()
                    ),
                    "not a unit struct, unit variant or constant",
                );
            }
        }
    }

    /// The enum and index of a variant definition.
    fn variant_of(&self, variant: DefId) -> (DefId, usize) {
        let parent = self
            .resolve
            .def(variant)
            .parent
            .expect("a variant has its enum as parent");
        (parent, self.resolve.variant_index(variant))
    }

    /// The value matched by a variant pattern must be of the variant's enum; returns the
    /// enum instance's generic arguments (see [`Self::adt_args`]).
    fn expect_enum_pat(
        &mut self,
        pat: &Pat,
        adt: DefId,
        ty: &Ty,
        init_span: Option<Span>,
    ) -> Vec<Ty> {
        let args = match pat_path(pat) {
            Some(path) => self.adt_args(adt, path),
            None => self.fresh_adt_args(adt),
        };
        let inst = Ty::Adt(adt, args.clone().into());
        if self.try_coerce(&inst, ty).is_err() {
            self.pat_type_mismatch(pat.span, ty, &inst, init_span);
        }
        args
    }

    /// The generic arguments of the struct or enum `adt` as `path` names it (in an
    /// expression or a pattern): the ones written after any segment (`Opt::<i32>::None`,
    /// `Opt::None::<i32>`), its own parameters for `Self` in its `impl` block, or else
    /// fresh inference variables. Empty for a type that is not generic.
    fn adt_args(&mut self, adt: DefId, path: &sabiko_ast::Path) -> Vec<Ty> {
        let generics = self.items.adt(adt).generics.clone();
        if generics.is_empty() {
            return Vec::new();
        }
        if path.segments[0].name == "Self" {
            // In a trait `impl` block, the arguments of its type.
            if let Some(Ty::Adt(d, args)) = &self.self_ty {
                if *d == adt && args.len() == generics.len() {
                    return args.to_vec();
                }
            }
            return generics.iter().map(|&p| Ty::Param(p)).collect();
        }
        // The resolver checked each list's length; one that does not fit was reported.
        let written = path
            .generic_args
            .iter()
            .find(|a| a.args.len() == generics.len());
        match written {
            Some(a) => a.args.iter().map(|t| self.lower_type(t)).collect(),
            None => self.fresh_adt_args(adt),
        }
    }

    /// Fresh inference variables for the generic arguments of `adt`.
    fn fresh_adt_args(&mut self, adt: DefId) -> Vec<Ty> {
        (0..self.items.adt(adt).generics.len())
            .map(|_| self.infer.new_var(VarKind::General))
            .collect()
    }

    /// The fields `fields` of `adt` at the instance with generic arguments `args`.
    fn instance_fields(&self, adt: DefId, fields: &[FieldDef], args: &[Ty]) -> Vec<FieldDef> {
        let def = self.items.adt(adt);
        fields
            .iter()
            .map(|f| FieldDef {
                ty: def.field_ty(&f.ty, args),
                ..f.clone()
            })
            .collect()
    }

    fn pat_type_mismatch(
        &mut self,
        span: Span,
        expected: &Ty,
        found: &Ty,
        init_span: Option<Span>,
    ) {
        let (e, f) = (self.ty_str(expected), self.ty_str(found));
        let mut d = Diagnostic::error(ErrorCode::TYPE_MISMATCH, "mismatched types")
            .with_label(span, format!("expected `{e}`, found `{f}`"));
        if let Some(init) = init_span {
            d = d.with_label(init, format!("this expression has type `{e}`"));
        }
        self.error(d);
    }

    fn shape_error(&mut self, span: Span, message: String, label: &str) {
        self.error(
            Diagnostic::error(ErrorCode::VARIANT_SHAPE_MISMATCH, message).with_label(span, label),
        );
    }

    /// A literal or a range bound in a pattern: an expression of the matched type.
    fn check_pat_expr(&mut self, e: &Expr, ty: &Ty) {
        self.check_expr(e, Some(ty));
    }

    /// Checks the scrutinee of a `match` (with arms) or `let` pattern, or the initialiser of
    /// a `let` without an annotation, which may be an unsized place, and returns the type
    /// the patterns are checked against: rustc's `demand_scrutinee_type`. The scrutinee is
    /// checked against a fresh variable, which the first `break` value of a `loop` decides,
    /// and which the patterns decide for a diverging one (`match return 1 { E::A(b) => b,
    /// E::B => 2 }`), or else it falls back to `!`. With an explicit `ref`/`ref mut` binding
    /// in a pattern the scrutinee's own type is used, as rustc needs the precise type there
    /// (#99).
    fn check_scrutinee<'p>(
        &mut self,
        scrutinee: &Expr,
        pats: impl IntoIterator<Item = &'p Pat>,
    ) -> Ty {
        self.unsized_place = true;
        if pats.into_iter().any(has_explicit_ref_binding) {
            return self.check_expr(scrutinee, None);
        }
        let var = self.infer.new_var(VarKind::General);
        let ty = self.check_expr(scrutinee, Some(&var));
        if self.shallow(&ty).is_never() {
            var
        } else {
            ty
        }
    }

    /// A pattern matched against a place of type `ty` (a `let`, a scrutinee, the right
    /// side of `_ = e`): only its bindings need a sized type (rustc's `VariableType`
    /// obligation, once per binding), so a pattern binding nothing, or binding by `ref`,
    /// leaves `*s` or `s[1..]` a place that is only mentioned (`let _ = *s;`, `match *s {
    /// _ => {} }`; #170). The scrutinee itself is checked with an unsized place allowed.
    /// A pattern under a `&` may bind an unsized place of a sized scrutinee (`&[x, rest @
    /// ..]`).
    fn check_sized_bindings(&mut self, pat: &Pat) {
        let mut bindings = Vec::new();
        crate::patterns::walk_all_idents(pat, &mut |p| {
            if let Some(local) = self.resolve.local_of_pat(p.id) {
                bindings.push((p.span, local));
            }
        });
        for (span, local) in bindings {
            if let Some(t) = self.local_types.get(&local).cloned() {
                // The rest of the type was checked where it was written.
                if crate::traits::is_unsized(&self.shallow(&t)) {
                    let t = self.infer.resolve(&t);
                    collect::check_sized(&t, span, self.sink);
                }
            }
        }
    }

    /// `match scrutinee { arms }`. The arms' bodies are checked against the expectation,
    /// or else against each other (the first that does not diverge decides); guards are
    /// `bool`. The match diverges when its scrutinee does or every arm's body does; a
    /// `match` without arms has type `!`.
    fn check_match(
        &mut self,
        expr: &Expr,
        scrutinee: &Expr,
        arms: &[Arm],
        expected: Option<&Ty>,
    ) -> Ty {
        let scrut_ty = if arms.is_empty() {
            self.unsized_place = true;
            self.check_expr(scrutinee, None)
        } else {
            self.check_scrutinee(scrutinee, arms.iter().map(|a| &a.pat))
        };
        let scrut_diverges = self.diverges;
        // The caller coerces the `match` to an expectation dropped here.
        let expected = self.expectation_for_branches(expected);
        let target = match &expected {
            Some(exp) => exp.clone(),
            None => self.infer.new_var(VarKind::General),
        };
        let mut many = CoerceMany::new(target);
        let mut first_span: Option<Span> = None;
        let mut all_diverge = true;
        for arm in arms {
            self.diverges = false;
            self.pat_decides_array = false;
            self.check_pat(&arm.pat, &scrut_ty, Some(scrutinee.span));
            self.pat_decides_array = true;
            self.check_sized_bindings(&arm.pat);
            if let Some(g) = &arm.guard {
                self.check_expr(g, Some(&Ty::BOOL));
            }
            self.diverges = false;
            let found = match &expected {
                Some(exp) => self.check_site(&arm.body, exp),
                None => self.check_expr(&arm.body, None),
            };
            if expected.is_some() {
                self.merge_site(&mut many, &arm.body, &found);
            } else if let Err(merged) =
                self.coerce_site(&mut many, strip_parens(&arm.body).id, &found)
            {
                let (e, f) = (self.ty_str(&merged), self.ty_str(&found));
                let mut d = Diagnostic::error(
                    ErrorCode::TYPE_MISMATCH,
                    "`match` arms have incompatible types",
                )
                .with_label(arm.body.span, format!("expected `{e}`, found `{f}`"));
                if let Some(span) = first_span {
                    d = d.with_label(span, format!("this is found to be of type `{e}`"));
                }
                self.error(d.with_label(expr.span, "`match` arms have incompatible types"));
            } else if many.sites.len() == 1 {
                first_span.get_or_insert(arm.body.span);
            }
            all_diverge &= self.diverges;
        }
        self.diverges = scrut_diverges || all_diverge;
        if arms.is_empty() {
            return Ty::Never;
        }
        match many.merged {
            // Also when every arm diverges: `[{ return; }]` is an array (#320).
            Some(t) => t,
            None if !all_diverge => many.target,
            // `!` arms only diverge.
            None => Ty::Never,
        }
    }

    /// A tuple pattern of `arity` elements against a value of type `found`.
    fn pat_mismatch(&mut self, pat: &Pat, arity: usize, found: &Ty, init_span: Option<Span>) {
        let f = self.ty_str(found);
        let pat_ty = if arity == 0 {
            "`()`".to_owned()
        } else {
            format!("a tuple with {}", elements(arity))
        };
        let mut d = Diagnostic::error(ErrorCode::TYPE_MISMATCH, "mismatched types")
            .with_label(pat.span, format!("expected `{f}`, found {pat_ty}"));
        if let Ty::Tuple(tys) = found {
            d = d.with_note(format!(
                "expected a tuple with {}, found one with {}",
                elements(tys.len()),
                elements(arity)
            ));
        }
        if let Some(span) = init_span {
            d = d.with_label(span, format!("this expression has type `{f}`"));
        }
        self.error(d);
    }

    fn check_lit(&mut self, lit: &Lit, span: Span, expected: Option<&Ty>) -> Ty {
        match lit {
            Lit::Int { value, suffix } => {
                let negated = std::mem::take(&mut self.negating);
                let ty = if let Some(s) = suffix {
                    Ty::Prim(int_suffix_prim(*s))
                } else {
                    let v = self.infer.new_var(VarKind::Int);
                    // Take the expectation eagerly so the range check sees it. One nothing is
                    // known of says nothing yet, as in rustc: what is pending on it is
                    // selected before the literal is coerced to it.
                    if let Some(e) = expected {
                        if !self.is_open(e) {
                            let _ = self.try_coerce(&v, e);
                        }
                    }
                    v
                };
                self.int_lits.push(IntLit {
                    span,
                    value: *value,
                    negated,
                    ty: ty.clone(),
                });
                ty
            }
            Lit::Float { suffix, .. } => {
                self.negating = false;
                match suffix {
                    Some(sabiko_ast::FloatSuffix::F32) => Ty::Prim(PrimTy::F32),
                    Some(sabiko_ast::FloatSuffix::F64) => Ty::Prim(PrimTy::F64),
                    None => self.infer.new_var(VarKind::Float),
                }
            }
            Lit::Bool(_) => Ty::BOOL,
            Lit::Char(c) => {
                if u32::from(*c) > 0xFFFF {
                    self.non_bmp_char(*c, span);
                }
                Ty::CHAR
            }
            Lit::Str(_) => Ty::shared_ref(Ty::Prim(PrimTy::Str)),
        }
    }

    /// A `char` is one UTF-16 code unit (decision 31), so a literal outside the Basic
    /// Multilingual Plane, which needs a surrogate pair, has no `char` value. A deliberate
    /// divergence from Rust, where `char` is a Unicode scalar value.
    fn non_bmp_char(&mut self, c: char, span: Span) {
        let code = u32::from(c);
        self.error(
            Diagnostic::error(
                ErrorCode::NON_BMP_CHAR,
                format!("character literal `U+{code:04X}` does not fit in a `char`"),
            )
            .with_label(span, "outside the Basic Multilingual Plane")
            .with_note(
                "a Sabiko `char` is one UTF-16 code unit (U+0000 to U+FFFF); this character needs two",
            )
            .with_note(format!(
                "use a string literal instead: `\"\\u{{{code:X}}}\"`"
            )),
        );
    }

    fn check_path(&mut self, expr: &Expr, callee: bool) -> Ty {
        let ExprKind::Path(path) = &expr.kind else {
            unreachable!()
        };
        match self.resolve.res(expr.id) {
            Res::Local(l) => self.local_types[&l].clone(),
            Res::Def(d) if self.resolve.parent_kind(d) == Some(DefKind::Trait) => {
                self.check_trait_member_path(expr, path, d, callee)
            }
            Res::Def(d) => {
                let info = self.resolve.def(d);
                match info.kind {
                    DefKind::Fn => self.check_fn_path(expr, path, d, callee, None),
                    DefKind::TyParam | DefKind::Trait | DefKind::AssocType => {
                        unreachable!("the resolver rejects a type or a trait as a value")
                    }
                    DefKind::Impl => {
                        self.error(
                            Diagnostic::error(
                                ErrorCode::WRONG_NAMESPACE,
                                "expected value, found `Self`",
                            )
                            .with_label(path.span, "`Self` is not a unit struct here"),
                        );
                        Ty::Error
                    }
                    DefKind::Const if !self.resolve.generics(d).is_empty() => {
                        self.check_generic_const_path(expr.id, expr.span, path, d)
                    }
                    DefKind::Const => self.const_ty(d),
                    DefKind::Variant => {
                        let (adt, index) = self.variant_of(d);
                        let kind = self.items.adt(adt).variant(index).kind;
                        let name = self.resolve.qualified_name(d);
                        match kind {
                            VariantKind::Unit => {
                                self.variant_exprs.insert(expr.id, (adt, index));
                                let args = self.adt_args(adt, path);
                                let ty = Ty::Adt(adt, args.clone().into());
                                self.sized_path(adt, &args, expr.span, &ty);
                                ty
                            }
                            VariantKind::Tuple if callee => Ty::FnDef(d),
                            VariantKind::Tuple => {
                                self.error(
                                    Diagnostic::error(
                                        ErrorCode::FN_ITEM_AS_VALUE,
                                        format!("the constructor of variant `{name}` cannot be used as a value yet"),
                                    )
                                    .with_label(expr.span, "tuple-variant constructors are only callable")
                                    .with_note("function pointers are not planned yet; see docs/PLAN.md"),
                                );
                                Ty::Error
                            }
                            VariantKind::Named => {
                                self.shape_error(
                                    path.span,
                                    format!("expected value, found struct variant `{name}`"),
                                    "not a value",
                                );
                                Ty::Error
                            }
                        }
                    }
                    DefKind::Enum => {
                        let name = info.name.clone();
                        self.error(
                            Diagnostic::error(
                                ErrorCode::WRONG_NAMESPACE,
                                format!("expected value, found enum `{name}`"),
                            )
                            .with_label(path.span, "not a value")
                            .with_note("a variant is named through its enum: `Self::Variant`"),
                        );
                        Ty::Error
                    }
                    DefKind::Struct => self.check_struct_path(path, d),
                }
            }
            Res::Prim(_) | Res::AssocTy => {
                unreachable!("the resolver rejects types in value position")
            }
            Res::Err => Ty::Error,
        }
    }

    /// A path naming the struct `def` as a value: a unit struct only.
    fn check_struct_path(&mut self, path: &sabiko_ast::Path, def: DefId) -> Ty {
        let adt = self.items.adt(def);
        if adt.is_unit {
            let args = self.adt_args(def, path);
            return Ty::Adt(def, args.into());
        }
        let name = adt.name.clone();
        self.error(
            Diagnostic::error(
                ErrorCode::WRONG_NAMESPACE,
                format!("expected value, found struct `{name}`"),
            )
            .with_label(path.span, "not a value")
            .with_note(format!(
                "use struct literal syntax instead: `{name} {{ .. }}`"
            )),
        );
        Ty::Error
    }

    /// A path naming the function `def`: callable only (E0317). `trait_args` are its
    /// trait's generic arguments when it is a trait's member
    /// ([`Self::check_trait_member_path`]).
    fn check_fn_path(
        &mut self,
        expr: &Expr,
        path: &sabiko_ast::Path,
        def: DefId,
        callee: bool,
        trait_args: Option<Vec<Ty>>,
    ) -> Ty {
        if !callee {
            let name = self.resolve.def(def).name.clone();
            self.error(
                Diagnostic::error(
                    ErrorCode::FN_ITEM_AS_VALUE,
                    format!("function `{name}` cannot be used as a value yet"),
                )
                .with_label(expr.span, "function items are only callable")
                .with_note("function pointers are not planned yet; see docs/PLAN.md"),
            );
            return Ty::Error;
        }
        self.instantiate(expr.id, def, path, expr.span, trait_args);
        Ty::FnDef(def)
    }

    /// A path expression naming a trait's member, `def` to the resolver: a function or a
    /// constant, whichever [`Self::select_trait_member`] chooses.
    fn check_trait_member_path(
        &mut self,
        expr: &Expr,
        path: &sabiko_ast::Path,
        def: DefId,
        callee: bool,
    ) -> Ty {
        let Some((chosen, args)) = self.select_trait_member(expr.id, path, def) else {
            return Ty::Error;
        };
        if self.resolve.def(chosen).kind == DefKind::Fn {
            self.check_fn_path(expr, path, chosen, callee, Some(args))
        } else {
            self.trait_const_ty(expr.id, expr.span, chosen, args)
        }
    }

    /// The trait member the path at `node` (an expression or a pattern) names, and its
    /// trait's generic arguments, `Self` first. The resolver's `def` is the first member
    /// of that name among the traits in scope; the path names the one of the trait its
    /// type implements ([`Self::select_trait_item`]), which may be of the other kind: with
    /// `fn N()` in one trait and `const N` in another, `S::N` is whichever `S` has (#205).
    /// The choice is recorded for [`BodyTypes::path_res`]. `Trait::N` naming a constant
    /// names no type to take it from (E0347, rustc's E0790).
    fn select_trait_member(
        &mut self,
        node: NodeId,
        path: &sabiko_ast::Path,
        def: DefId,
    ) -> Option<(DefId, Vec<Ty>)> {
        let by_trait = matches!(
            self.resolve.assoc_self(node),
            Some(Res::Def(d)) if self.resolve.def(d).kind == DefKind::Trait
        );
        if by_trait && self.resolve.def(def).kind == DefKind::Const {
            let name = self.resolve.def(def).name.clone();
            let tr = self.resolve.def(def).parent.expect("a trait member");
            let trait_name = self.resolve.def(tr).name.clone();
            self.error(
                Diagnostic::error(
                    ErrorCode::TRAIT_CONST_WITHOUT_TYPE,
                    "cannot refer to the associated constant on trait without specifying the corresponding `impl` type",
                )
                .with_label(path.span, "cannot refer to the associated constant of trait")
                .with_note(format!(
                    "name the type that implements `{trait_name}`: `Type::{name}`"
                )),
            );
            return None;
        }
        let (chosen, args) = self.select_trait_item(node, path, def)?;
        if chosen != def {
            self.path_defs.insert(node, chosen);
        }
        Some((chosen, args))
    }

    /// The type of the trait's associated constant `def` (#116) at the trait's generic
    /// arguments `args` (`Self` first), which `Self` must implement the trait at.
    fn trait_const_ty(&mut self, node: NodeId, span: Span, def: DefId, args: Vec<Ty>) -> Ty {
        let tr = self.resolve.def(def).parent.expect("a trait member");
        let (ty, trait_args) = (args[0].clone(), args[1..].to_vec());
        self.push_obligation(Obligation::new(ty, tr, trait_args, span, Cause::Bound));
        let ty = self.const_ty(def).subst(self.resolve.generics(tr), &args);
        let ty = self.normalize(&ty, span);
        self.generic_args.insert(node, (args, def, span));
        ty
    }

    /// `W::<i32>::N` or `Self::N` naming a constant of a generic struct's or enum's
    /// `impl` block (decision 85): at the type's generic arguments, which must satisfy
    /// the block's bounds.
    fn check_generic_const_path(
        &mut self,
        node: NodeId,
        span: Span,
        path: &sabiko_ast::Path,
        def: DefId,
    ) -> Ty {
        let adt = self
            .resolve
            .def(def)
            .parent
            .expect("an associated constant");
        let mut type_path = path.clone();
        type_path.segments.truncate(1);
        type_path.generic_args.retain(|a| a.segment == 0);
        let generics = self.resolve.generics(def).to_vec();
        let mut args = self.adt_args(adt, &type_path);
        if args.len() != generics.len() {
            args = vec![Ty::Error; generics.len()];
        }
        let items = self.items;
        for pred in items.param_env(def) {
            let (ty, pred_args) = instantiate_pred(pred, &generics, &args);
            let pred_args = self.normalize_all(&pred_args, span);
            let bound = Obligation::new(ty, pred.trait_, pred_args, span, Cause::Bound);
            self.push_obligation(bound);
        }
        if self.unsized_self.is_some() {
            self.sized_use(def, &args, std::iter::empty(), span, None);
        }
        self.generic_args.insert(node, (args.clone(), def, span));
        let ty = self.const_ty(def).subst(&generics, &args);
        self.normalize(&ty, span)
    }

    /// `e?` (decision 93): `e` is an `Option<T>` or a `Result<T, E>` of the prelude and
    /// the function returns the same kind; the expression is the `T`. A `Result`'s error
    /// converts to the function's error type with `From` (judged in `finish`). Each misuse
    /// is E0350 with rustc's E0277 message.
    #[allow(clippy::too_many_lines)]
    fn check_try(&mut self, expr: &Expr, operand: &Expr) -> Ty {
        let ty = self.check_expr(operand, None);
        let question = Span::new(expr.span.file, operand.span.end, expr.span.end);
        let ty = self.structurally_resolve(&ty, operand.span);
        let found = match &ty {
            Ty::Adt(def, args) => self.resolve.core_item_of(*def).map(|k| (k, args.clone())),
            _ => None,
        };
        let Some((kind, args)) = found else {
            match ty {
                Ty::Error => {}
                Ty::Infer(v) if self.infer.kind(v) == VarKind::General => {
                    self.error(
                        Diagnostic::error(
                            ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                            "type annotations needed",
                        )
                        .with_label(operand.span, "cannot infer type")
                        .with_note("the type of the operand of `?` must be known at this point"),
                    );
                    self.infer.bind_error(&ty);
                }
                other => {
                    let shown = self.ty_str(&other);
                    self.error(
                        Diagnostic::error(
                            ErrorCode::INVALID_TRY,
                            "the `?` operator can only be applied to values that implement `Try`",
                        )
                        .with_label(
                            expr.span,
                            format!("the `?` operator cannot be applied to type `{shown}`"),
                        )
                        .with_note("`?` applies to an `Option` or a `Result`"),
                    );
                }
            }
            return Ty::Error;
        };
        let value = args[0].clone();
        let Some(fn_span) = self.fn_span else {
            self.error(
                Diagnostic::error(
                    ErrorCode::INVALID_TRY,
                    "the `?` operator can only be used in a function",
                )
                .with_label(
                    question,
                    "cannot use the `?` operator outside a function body",
                )
                .with_note(
                    "`?` returns early from the enclosing function, and a constant has none",
                ),
            );
            return Ty::Error;
        };
        let ret = self.ret_ty.clone();
        let ret = self.shallow(&ret);
        let ret_kind = match &ret {
            Ty::Adt(def, ret_args) => self
                .resolve
                .core_item_of(*def)
                .map(|k| (k, ret_args.clone())),
            _ => None,
        };
        match ret_kind {
            Some((ret_kind, ret_args)) if ret_kind == kind => {
                let from_trait = self.resolve.core_item(CoreItem::From);
                if let (CoreItem::Result, Some(tr)) = (kind, from_trait) {
                    let (from, to) = (args[1].clone(), ret_args[1].clone());
                    self.try_roots.insert(question, from.clone());
                    // `Err(From::from(e))`: the function's error type must implement
                    // `From<E>` (decision 95).
                    self.push_obligation(Obligation::new(
                        to.clone(),
                        tr,
                        vec![from.clone()],
                        question,
                        Cause::Try {
                            operand: operand.span,
                        },
                    ));
                    self.pending_tries.push(PendingTry {
                        node: expr.id,
                        from,
                        to,
                    });
                }
                self.try_exprs.insert(expr.id, kind);
                value
            }
            Some(_) => {
                let (message, help, returns) = match kind {
                    CoreItem::Option => (
                        "the `?` operator can only be used on `Result`s, not `Option`s, in a function that returns `Result`",
                        format!(
                            "use `.ok_or(...)?` to provide an error compatible with `{}`",
                            self.ty_str(&ret)
                        ),
                        "this function returns a `Result`",
                    ),
                    _ => (
                        "the `?` operator can only be used on `Option`s, not `Result`s, in a function that returns `Option`",
                        "use `.ok()?` if you want to discard the error information".to_owned(),
                        "this function returns an `Option`",
                    ),
                };
                self.error(
                    Diagnostic::error(ErrorCode::INVALID_TRY, message)
                        .with_label(question, help)
                        .with_label(fn_span, returns),
                );
                Ty::Error
            }
            None if ret.is_error() => Ty::Error,
            None => {
                let shown = self.ty_str(&ret);
                self.error(
                    Diagnostic::error(
                        ErrorCode::INVALID_TRY,
                        "the `?` operator can only be used in a function that returns `Result` or `Option`",
                    )
                    .with_label(
                        question,
                        format!("cannot use the `?` operator in a function that returns `{shown}`"),
                    )
                    .with_label(
                        fn_span,
                        "this function should return `Result` or `Option` to accept `?`",
                    ),
                );
                Ty::Error
            }
        }
    }

    /// The error conversion of each `?` on a `Result`, once inference is done: `<To as
    /// From<E>>::from` (decision 95), whose obligation `check_obligations` judged. A type
    /// that is an error type or still unknown here is reported by the end of `finish`
    /// (decision 94; an unknown one with its expression at the latest,
    /// `report_unknown_exprs`): no later stage runs, so what is recorded for such a `?`
    /// is never read (see [`BodyTypes::try_conversions`]).
    fn check_pending_tries(&mut self) -> HashMap<NodeId, (DefId, Vec<Ty>)> {
        let mut conversions = HashMap::default();
        let from_fn = self
            .resolve
            .core_item(CoreItem::From)
            .and_then(|tr| self.resolve.trait_item(tr, "from"));
        for t in std::mem::take(&mut self.pending_tries) {
            let from = self.infer.resolve_with_defaults(&t.from);
            let to = self.infer.resolve_with_defaults(&t.to);
            // The same concrete type: the reflexive impl, the only one coherence lets
            // match, is the identity, so the error moves as it is (rustc inlines it).
            // In a generic body (`E` a type parameter) the call stays, and
            // monomorphisation resolves it.
            if from == to && !from.has_param() {
                continue;
            }
            // A `?` is pending only where `From` is (`check_try`).
            let from_fn = from_fn.expect("the prelude's `From` has `from`");
            conversions.insert(t.node, (from_fn, vec![to, from]));
        }
        conversions
    }

    fn check_unary(&mut self, op: UnOp, operand: &Expr, expected: Option<&Ty>) -> Ty {
        if op == UnOp::Neg {
            let inner = std::mem::take(&mut self.double_negation);
            let operand = &strip_parens(operand).kind;
            self.negating = !inner && matches!(operand, ExprKind::Lit(Lit::Int { .. }));
            self.double_negation = matches!(operand, ExprKind::Unary(UnOp::Neg, _));
        }
        // rustc passes the expectation of `-e` and `!e` on to `e`, into a block's tail or
        // a branch (`let y: i32 = -{ Mk() };` is accepted), but an open operand type is
        // not decided by it (`let y: i32 = -Mk();` is E0282 in rustc).
        let (ty, never) =
            self.check_operand_with(operand, expected, true, OperandExpectation::Operand);
        let ty = if never {
            ty
        } else {
            self.structurally_resolve(&ty, operand.span)
        };
        self.negating = false;
        self.double_negation = false;
        let resolved = self.shallow(&ty);
        if never && matches!(resolved, Ty::Infer(_)) {
            // `let y = return; -y`: rustc needs `y`'s type here to pick the operator's
            // impl, even if a later use would decide it (E0282).
            self.error(
                Diagnostic::error(
                    ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                    "type annotations needed",
                )
                .with_label(operand.span, "cannot infer the type of this operand"),
            );
            return Ty::Error;
        }
        let ok = match (&resolved, op) {
            // `!(return)` is `!: Not`; there is no `!: Neg` (#87).
            (Ty::Error, _) | (Ty::Never, UnOp::Not) => true,
            (Ty::Infer(v), _) if self.infer.kind(*v) == VarKind::General => {
                // rustc picks the operator's impl from the operand type here, so an
                // open one is E0282 now, even if a later use would decide it (`let y =
                // -x; x = true;`), unless the body has an error already.
                if !self.ambiguity_tainted() {
                    self.error(
                        Diagnostic::error(
                            ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                            "type annotations needed",
                        )
                        .with_label(operand.span, "type must be known at this point")
                        .with_note(
                            "the operator's implementation is chosen by its operand type: give it a type annotation",
                        ),
                    );
                }
                self.infer.bind_error(&resolved);
                return Ty::Error;
            }
            (Ty::Infer(v), _) => {
                let kind = self.infer.kind(*v);
                match op {
                    UnOp::Neg => {
                        if kind == VarKind::Int {
                            self.pending_negs.push((operand.span, ty.clone()));
                        }
                        true
                    }
                    UnOp::Not => kind != VarKind::Float,
                }
            }
            (Ty::Prim(p), UnOp::Neg) => p.is_signed_int() || p.is_float(),
            (Ty::Prim(p), UnOp::Not) => p.is_integer() || *p == PrimTy::Bool,
            _ => false,
        };
        if !ok {
            let s = self.ty_str(&resolved);
            self.error(
                Diagnostic::error(
                    ErrorCode::INVALID_UNARY_OP,
                    format!(
                        "cannot apply unary operator `{}` to type `{s}`",
                        op.as_str()
                    ),
                )
                .with_label(
                    operand.span,
                    format!("cannot apply unary operator `{}`", op.as_str()),
                ),
            );
            return Ty::Error;
        }
        ty
    }

    fn check_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        // A variable says nothing of the operands, and they do not decide it: the
        // operator's result does (`let x = 1u8 + w;` with `w` still open).
        let expected = expected.filter(|e| !self.is_open(e));
        match op {
            BinOp::And | BinOp::Or => {
                self.check_expr(lhs, Some(&Ty::BOOL));
                self.check_expr(rhs, Some(&Ty::BOOL));
                Ty::BOOL
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let (l, l_never) = self.check_open_operand(lhs, None);
                if l_never {
                    // Only `!: PartialEq<!>` and `!: PartialOrd<!>` exist.
                    let (r, _) = self.check_operand(rhs, None);
                    self.never_operand(op, l, r, span, rhs.span);
                    return Ty::BOOL;
                }
                if self.is_open(&l) {
                    let (r, r_never) = self.check_open_operand(rhs, None);
                    if r_never {
                        self.never_operand(op, l, r, span, rhs.span);
                    } else {
                        self.open_operation(op, l, r, span, rhs.span);
                    }
                    return Ty::BOOL;
                }
                if let Ty::Ref(..) = self.shallow(&l) {
                    self.check_ref_comparison(op, &l, rhs, span);
                    return Ty::BOOL;
                }
                let errors_before = self.sink.error_count();
                // A literal's left type (`{integer}: PartialEq<_>`) has an impl per
                // integer type, so an open right operand is not decided by it: the
                // comparison waits for a use of that operand, or the literal default
                // (`1 == x; x = return;` is rustc's E0308, #183).
                let (r, r_never) = if self.comparison_decided(op, &l).is_none() {
                    let (r, r_never) = self.check_open_operand(rhs, Some(&l));
                    if !r_never && self.is_open(&r) {
                        self.open_operation(op, l, r, span, rhs.span);
                        return Ty::BOOL;
                    }
                    (r, r_never)
                } else {
                    // rustc selects the operator's impl before it checks the right operand,
                    // against a variable that one impl decides: the left type is then the
                    // right operand's expectation, into its blocks and branches (`n == {
                    // x }; x = return;` is accepted for `n: i32`).
                    self.check_operand_with(rhs, Some(&l), false, OperandExpectation::Operand)
                };
                if r_never {
                    if self.comparison_decided(op, &l) != Some(true) {
                        self.never_operand(op, l, r, span, rhs.span);
                        return Ty::BOOL;
                    }
                    self.coerce(rhs.span, &r, &l);
                }
                let resolved = self.shallow(&l);
                if matches!(resolved, Ty::Tuple(_)) && self.sink.error_count() > errors_before {
                    // `(1, 2) == (1, 2, 3)`: the mismatch is the problem worth reporting.
                    return Ty::BOOL;
                }
                // A left type that is still a variable is a literal's here (an open one
                // returned above), which is comparable.
                if !is_comparable(&resolved) {
                    self.binary_op_error(op, &resolved, span);
                }
                Ty::BOOL
            }
            BinOp::Shl | BinOp::Shr => {
                let (l, l_never) = self.check_open_operand(lhs, expected);
                let (r, r_never) = self.check_open_operand(rhs, None);
                if l_never || r_never {
                    return self.never_operand(op, l, r, span, rhs.span);
                }
                if self.is_open(&l) || self.is_open(&r) {
                    return self.open_operation(op, l, r, span, rhs.span);
                }
                if self.check_shift_operands(op, &l, &r, span) {
                    l
                } else {
                    Ty::Error
                }
            }
            _ => {
                let (l, l_never) = self.check_open_operand(lhs, expected);
                let l_open = self.is_open(&l);
                let (r, r_never) =
                    self.check_open_operand(rhs, (!l_never && !l_open).then_some(&l));
                if l_never || r_never {
                    return self.never_operand(op, l, r, span, rhs.span);
                }
                if l_open || self.is_open(&r) {
                    return self.open_operation(op, l, r, span, rhs.span);
                }
                if self.check_arith_operands(op, &l, &r, span) {
                    l
                } else {
                    Ty::Error
                }
            }
        }
    }

    /// `lhs op rhs` where the left operand has reference type `l`. As in Rust, whose
    /// `PartialEq`/`PartialOrd` impls for `&A` compare the referents, both operands must be
    /// references of the same depth to a comparable type; MIR building dereferences them.
    /// `==` and `!=` accept any mix of `&` and `&mut` at every level (`impl PartialEq<&mut
    /// B> for &A` and its siblings). The ordering operators have only `impl PartialOrd<&B>
    /// for &A` and `impl PartialOrd<&mut B> for &mut A`: rustc infers the right operand's
    /// outer reference from the left one and coerces to it, so a `&mut` right operand of a
    /// `&` left one is accepted, but every inner level must match exactly.
    fn check_ref_comparison(&mut self, op: BinOp, lhs_ty: &Ty, rhs: &Expr, span: Span) {
        // rustc checks the right operand against a variable: the first `break` value of a
        // `loop` decides it.
        let var = self.infer.new_var(VarKind::General);
        let (rhs_ty, rhs_never) =
            self.check_operand_with(rhs, Some(&var), false, OperandExpectation::Operand);
        if rhs_never {
            if self.comparison_decided(op, lhs_ty) == Some(true) {
                self.coerce(rhs.span, &rhs_ty, lhs_ty);
            } else {
                self.never_operand(op, lhs_ty.clone(), rhs_ty, span, rhs.span);
            }
            return;
        }
        if self.is_open(&rhs_ty) && self.comparison_decided(op, lhs_ty) != Some(true) {
            // `&A` has `PartialEq<&B>` and `PartialEq<&mut B>`: the comparison waits for a
            // use of the right operand (`&n == x; x = return;` is rustc's E0277, and
            // nothing deciding `x` its E0283, #183).
            self.open_operation(op, lhs_ty.clone(), rhs_ty, span, rhs.span);
            return;
        }
        self.check_ref_comparison_types(op, lhs_ty, &rhs_ty, rhs.span, span);
    }

    /// The types of [`Self::check_ref_comparison`], once the right operand's is known: for
    /// a comparison judged when a later use decides its right operand too.
    fn check_ref_comparison_types(
        &mut self,
        op: BinOp,
        lhs_ty: &Ty,
        rhs_ty: &Ty,
        rhs_span: Span,
        span: Span,
    ) {
        let r_res = self.shallow(rhs_ty);
        match r_res {
            Ty::Error => return,
            // The one `PartialOrd` impl decides an open right operand.
            Ty::Infer(v) if self.infer.kind(v) == VarKind::General => {
                self.coerce(rhs_span, rhs_ty, lhs_ty);
                return;
            }
            _ => {}
        }
        let ordering = !matches!(op, BinOp::Eq | BinOp::Ne);
        let (mut left, mut right) = (self.shallow(lhs_ty), r_res);
        let mut outer = true;
        let mut mutability_ok = true;
        while let (Ty::Ref(ma, ia), Ty::Ref(mb, ib)) = (&left, &right) {
            if ordering && ma != mb && !(outer && *ma == Mutability::Not) {
                mutability_ok = false;
            }
            outer = false;
            let (na, nb) = (self.shallow(ia), self.shallow(ib));
            left = na;
            right = nb;
        }
        // An unknown referent (`let x; .. &x == r`) may still become a reference.
        let open = |this: &mut Self, ty: &Ty| matches!(ty, Ty::Infer(v) if this.infer.kind(*v) == VarKind::General);
        let depth_ok = !(matches!(left, Ty::Ref(..)) || matches!(right, Ty::Ref(..)))
            || open(self, &left)
            || open(self, &right);
        if outer || !depth_ok || !mutability_ok {
            // Different depths (`&i32 == i32`), or a mutability `PartialOrd` lacks.
            let (ls, rs) = (self.ty_str(lhs_ty), self.ty_str(rhs_ty));
            let mut diag = Diagnostic::error(
                ErrorCode::INVALID_BINARY_OP,
                format!("can't compare `{ls}` with `{rs}`"),
            )
            .with_label(
                span,
                format!("no implementation for `{ls} {} {rs}`", op.as_str()),
            );
            if depth_ok && !outer {
                diag = diag.with_note(
                    "`<`, `<=`, `>` and `>=` need references of the same mutability, except that an outermost `&mut` on the right weakens to `&`",
                );
            }
            self.error(diag);
            return;
        }
        // The referents are compared by their own impl (`&A: PartialEq<&B>` wants `A:
        // PartialEq<B>`), whose parameter is the right referent itself. A right referent
        // that is `!` itself (`&x == &return`, not a variable `!` was coerced to) is that
        // parameter whatever `A` becomes, and only `!: PartialEq<!>` takes it; judged in
        // `finish`, once `A` is known. Only an ordering comparison whose left referent
        // decides the right one wants it to be that type (rustc's E0308, below).
        if right.is_never()
            && !self.is_never_like(&left)
            && !(ordering && self.comparison_decided(op, &left) == Some(true))
        {
            // Its own report, whether `A` is comparable or not (rustc's E0277 "can't compare
            // `S` with `!`" for a struct `S` without `PartialEq`).
            self.never_referents.push((op, left.clone(), span));
            return;
        }
        // When the left referent does not decide the right one, the comparison of the
        // referents waits as an open one (`&1 == &x; x = return;` is rustc's E0277, `&x
        // == &1` with `x` never decided its E0282; #183).
        if self.comparison_decided(op, &left) != Some(true)
            && (self.is_open(&left) || self.is_open(&right))
        {
            let n = DeferredOperation {
                referents: true,
                ..DeferredOperation::new(op, left.clone(), right.clone(), span, rhs_span)
            };
            self.pending_comparisons.push((op, lhs_ty.clone(), span));
            if self.is_never_like(&left) || self.is_never_like(&right) {
                self.never_operands.push(n);
            } else {
                self.open_operations.push(n);
            }
            return;
        }
        if self.infer.unify(&left, &right).is_err() {
            self.mismatch(rhs_span, lhs_ty, rhs_ty);
            return;
        }
        // An open side unified with a reference above: peel what it became.
        let mut referent = self.shallow(&left);
        while let Ty::Ref(_, inner) = referent {
            referent = self.shallow(&inner);
        }
        if let Ty::Infer(v) = referent {
            if self.infer.kind(v) == VarKind::General {
                self.pending_comparisons.push((op, lhs_ty.clone(), span));
            }
        } else if !is_comparable(&referent) {
            let resolved = self.infer.resolve(lhs_ty);
            self.binary_op_error(op, &resolved, span);
        }
    }

    /// Records an operation with an operand whose type is still a general variable and
    /// returns its type for now (a fresh variable, or `bool` for a comparison). rustc types
    /// such an operator through its trait (`?L: Add<?R>`, with `Output` unknown), whose
    /// selection waits while the left type is a variable, and, for the arithmetic, bitwise
    /// and shift traits, also while the right one is (`i64` has `Add<i64>` and
    /// `Add<&i64>`); a comparison with a known left type has one impl, which decides the
    /// right type, and is checked at once. So nothing is unified here, whichever operand
    /// is open and whatever the expected type: the operation is judged as an ordinary one
    /// once a later use decides the operands ([`Self::select_where_possible`]), and is
    /// E0313 in `finish` if none does (rustc's E0283), before the literal defaults. When
    /// #117 brings the operator traits, this record becomes the obligation `L: Add<R>`
    /// with its `Output`, and judging it is selecting that obligation.
    fn open_operation(&mut self, op: BinOp, lhs: Ty, rhs: Ty, span: Span, rhs_span: Span) -> Ty {
        // A left type with no impl of the operator's trait at all fails at once, whatever
        // the right one becomes (`S + w`, rustc's E0369; #159).
        if !op.is_comparison() && self.lacks_arith_impls(&lhs) {
            self.binary_op_error(op, &lhs, span);
            return Ty::Error;
        }
        let out = (!op.is_comparison()).then(|| self.infer.new_var(VarKind::General));
        let ty = out.clone().unwrap_or(Ty::BOOL);
        self.open_operations.push(DeferredOperation {
            out,
            ..DeferredOperation::new(op, lhs, rhs, span, rhs_span)
        });
        ty
    }

    /// Whether the left operand type `lhs` has no impl of any arithmetic, bitwise or
    /// shift operator trait, whatever the right operand: a struct, an enum, a type
    /// parameter, `()`, a tuple or an array, or a reference to one (`&s + w`).
    /// TODO(#117): with user impls of the operator traits a struct, an enum or a bounded
    /// type parameter may have one; this becomes selecting `L: Add<_>`.
    fn lacks_arith_impls(&mut self, lhs: &Ty) -> bool {
        let mut base = self.shallow(lhs);
        while let Ty::Ref(_, inner) = base {
            base = self.shallow(&inner);
        }
        matches!(
            base,
            Ty::Adt(..)
                | Ty::Unit
                | Ty::Tuple(_)
                | Ty::Array(..)
                | Ty::Slice(_)
                | Ty::Param(_)
                | Ty::Assoc(_)
        )
    }

    /// Judges the open operations ([`Self::open_operation`]) whose impl the operand types
    /// select now: a comparison's once its left type is known, any other once both are,
    /// and a shift's result only once its left type is more than a literal's (`{integer}:
    /// Shl<i64>` has an impl per integer type, each with its own `Output`), which the
    /// fallback gives it. Returns whether one was.
    fn judge_open_operations(&mut self) -> bool {
        let mut judged = false;
        for n in std::mem::take(&mut self.open_operations) {
            let shift_out = n.out.is_some() && matches!(n.op, BinOp::Shl | BinOp::Shr);
            // The left type is still a variable (a literal's when it is not open).
            let lhs_var = matches!(self.shallow(&n.lhs), Ty::Infer(_));
            let comparison = n.op.is_comparison() && !n.compound;
            // A comparison selects its impl once its left type has a single one; the
            // other operations, and a comparison whose left type is a literal's or a
            // reference compared with `==`, once the right type is known too.
            let selects = !self.is_open(&n.lhs)
                && (comparison && self.comparison_decided(n.op, &n.lhs) == Some(true)
                    || !self.is_open(&n.rhs))
                && !(shift_out && lhs_var);
            if !selects {
                self.open_operations.push(n);
                continue;
            }
            judged = true;
            if self.is_never_like(&n.lhs) || self.is_never_like(&n.rhs) {
                // Decided as `!` by now: judged with the other operations on `!`.
                self.never_operands.push(n);
                continue;
            }
            self.check_decided_operation(&n, false);
            if comparison && !n.referents && !matches!(self.shallow(&n.lhs), Ty::Ref(..)) {
                self.pending_comparisons.push((n.op, n.lhs.clone(), n.span));
            }
        }
        judged
    }

    /// rustc's `select_obligations_where_possible`: selects the pending obligations and
    /// judges the open operations and printed values their types decide, until nothing
    /// changes.
    fn select_where_possible(&mut self) {
        loop {
            self.select_obligations();
            let ops = self.judge_open_operations();
            let indexes = self.judge_open_indexes();
            // A printed value only reports: it decides nothing to select again for.
            self.check_known_prints();
            if !ops && !indexes {
                return;
            }
        }
    }

    /// Checks the `Print`/`PrintLine` arguments recorded while their type was open whose
    /// type is known now.
    fn check_known_prints(&mut self) {
        for (builtin, span, ty) in std::mem::take(&mut self.pending_prints) {
            let t = self.infer.resolve(&ty);
            if self.printability_known(&t) {
                self.check_printable(builtin, span, &t);
            } else {
                self.pending_prints.push((builtin, span, ty));
            }
        }
    }

    /// The open operations ([`Self::open_operation`]) left when the body is done: no use
    /// decided their operand types, which is E0313 (rustc's E0283) at the operator, among
    /// the body's ambiguities ([`Self::report_ambiguities`]). The result is the same
    /// problem: it becomes an error type now, so the local holding it is no other.
    fn collect_open_operations(&mut self) {
        for n in std::mem::take(&mut self.open_operations) {
            if self.is_never_like(&n.lhs) || self.is_never_like(&n.rhs) {
                // An operand coerced from `!` later (`let y = x + 1; x = return;`) falls
                // back to `!`: the operation is one on `!` (rustc's E0277), not ambiguous.
                self.never_operands.push(n);
                continue;
            }
            let sym = format!("{}{}", n.op.as_str(), if n.compound { "=" } else { "" });
            let report = Diagnostic::error(
                ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                "type annotations needed",
            )
            .with_label(n.span, format!("cannot infer the operand types of `{sym}`"))
            .with_note(
                "the operator's implementation is chosen by its operand types, which nothing decides: give them a type annotation",
            );
            if let Some(out) = n.out {
                self.ambiguous_results
                    .push((out, vec![n.lhs.clone(), n.rhs.clone()]));
            }
            // rustc's `L: Add<R>`: its `Self` is the left operand.
            let known_self = !self.is_open(&n.lhs);
            self.ambiguities.push(Ambiguity {
                at: n.span,
                known_self,
                local: false,
                tys: vec![n.lhs, n.rhs],
                report: Some(report),
            });
        }
    }

    /// Records an operation with an operand of type `!` (see [`DeferredOperation`]) and
    /// returns its type for now.
    fn never_operand(&mut self, op: BinOp, lhs: Ty, rhs: Ty, span: Span, rhs_span: Span) -> Ty {
        let out = (!op.is_comparison()).then(|| self.infer.new_var(VarKind::General));
        let ty = out.clone().unwrap_or(Ty::BOOL);
        self.never_operands.push(DeferredOperation {
            out,
            ..DeferredOperation::new(op, lhs, rhs, span, rhs_span)
        });
        ty
    }

    /// Whether a comparison with a `!` right operand and left operand type `lhs` has an
    /// impl to take: a scalar has one (`i32: PartialEq<i32>`), `&A` has one `PartialOrd`
    /// impl (`PartialOrd<&B>`) but two `PartialEq` ones (`PartialEq<&B>` and
    /// `PartialEq<&mut B>`). `None` while `lhs` is still a variable (`{integer}` has an
    /// impl per integer type).
    fn comparison_decided(&mut self, op: BinOp, lhs: &Ty) -> Option<bool> {
        match self.shallow(lhs) {
            Ty::Infer(_) => None,
            Ty::Ref(..) => Some(!matches!(op, BinOp::Eq | BinOp::Ne)),
            // Other types are judged by the comparison itself.
            _ => Some(true),
        }
    }

    /// Judges the operations on `!` ([`Self::never_operand`]) once the fallback is done,
    /// which made a diverging variable still open `!`, or an error type in a body
    /// `tainted` by errors.
    fn check_never_operands(&mut self, tainted: bool) {
        for n in std::mem::take(&mut self.never_operands) {
            let l_never = self.is_never_like(&n.lhs);
            let r_never = self.is_never_like(&n.rhs);
            let ok = if !n.op.is_comparison() || n.compound {
                !l_never && !r_never
            } else if l_never {
                r_never
            } else if r_never {
                match self.comparison_decided(n.op, &n.lhs) {
                    // Selected only after the fallback, with the `!` already `!`.
                    _ if n.fallback => false,
                    Some(decided) => decided,
                    // An unknown type is reported with its local.
                    None => {
                        matches!(self.shallow(&n.lhs), Ty::Infer(v) if self.infer.kind(v) == VarKind::General)
                    }
                }
            } else {
                true
            };
            if ok {
                self.check_decided_operation(&n, r_never);
                continue;
            }
            if let Some(out) = &n.out {
                self.infer.bind_error(out);
            }
            let comparison = n.op.is_comparison() && !n.compound;
            // A left type the fallback decides selects its impl after it, before the
            // coercion of the right operand is processed (rustc registers the operator's
            // obligation first): one impl then wants the operand's type.
            let selected_late = n.fallback && self.comparison_decided(n.op, &n.lhs) == Some(true);
            let rhs_coerced = !n.referents || !matches!(n.op, BinOp::Eq | BinOp::Ne);
            if comparison
                && rhs_coerced
                && selected_late
                && !l_never
                && n.open == OpenOperand::Right
                && !self.infer.has_undecided(&n.lhs)
            {
                // `1 == x` with `x` diverging: rustc's fallback makes the literal `i32`,
                // whose one impl `i32: PartialEq<i32>` then wants `x`, now `!`, to be an
                // `i32` (E0308; `1 == return` has no such variable: E0277, below; nor do
                // the referents of `&1 == &x`, which are the impl's own parameters).
                self.mismatch(n.rhs_span, &n.lhs, &Ty::Never);
                continue;
            }
            // In a body tainted by errors rustc's fallback makes every open variable an
            // error type, not `!`: only an operand typed `!` itself fails.
            if (n.open != OpenOperand::None || n.fallback) && tainted {
                continue;
            }
            let mut side = |never: bool, ty: &Ty| {
                if never {
                    return Some("!".to_owned());
                }
                let ty = self.infer.resolve_with_defaults(ty);
                // Reported already, or with its local.
                (ty != Ty::Error && !ty.has_infer()).then(|| self.ty_str(&ty))
            };
            let (Some(l), Some(r)) = (side(l_never, &n.lhs), side(r_never, &n.rhs)) else {
                continue;
            };
            let sym = format!("{}{}", n.op.as_str(), if n.compound { "=" } else { "" });
            let assign = if n.compound { "-assign" } else { "" };
            let message = match n.op {
                _ if n.op.is_comparison() => format!("can't compare `{l}` with `{r}`"),
                BinOp::Add => format!("cannot add{assign} `{r}` to `{l}`"),
                BinOp::Sub => format!("cannot subtract{assign} `{r}` from `{l}`"),
                BinOp::Mul => format!("cannot multiply{assign} `{l}` by `{r}`"),
                BinOp::Div => format!("cannot divide{assign} `{l}` by `{r}`"),
                BinOp::Rem if n.compound => {
                    format!("cannot calculate and assign the remainder of `{l}` divided by `{r}`")
                }
                BinOp::Rem => format!("cannot calculate the remainder of `{l}` divided by `{r}`"),
                _ => format!("no implementation for `{l} {sym} {r}`"),
            };
            self.error(
                Diagnostic::error(ErrorCode::INVALID_BINARY_OP, message)
                    .with_label(n.span, format!("no implementation for `{l} {sym} {r}`"))
                    .with_note(
                        "`!` does not coerce to the other operand's type here: the operator needs an implementation for `!` itself",
                    ),
            );
        }
    }

    /// Judges the comparisons of a referent with `!` itself ([`Self::never_referents`]):
    /// `A: PartialEq<!>` holds only for an `A` that is `!` too. rustc rejects the
    /// obligation once `A` is known, so it is judged before the fallback, whose errors
    /// types it then taints, and those whose `A` is open then are again after it.
    fn check_never_referents(&mut self) {
        for (op, left, span) in std::mem::take(&mut self.never_referents) {
            if self.is_open(&left) {
                self.never_referents.push((op, left, span));
                continue;
            }
            if self.is_never_like(&left) {
                continue;
            }
            let defaulted = self.infer.resolve_with_defaults(&left);
            // A left referent that is a reference itself (`x = &5u8;`) has no impl for a
            // right one that is not, `!` included, whatever it refers to.
            let mut referent = &defaulted;
            while let Ty::Ref(_, inner) = referent {
                referent = inner;
            }
            // An unknown type is reported with its local.
            if *referent == Ty::Error || defaulted.has_infer() {
                continue;
            }
            // Named before the literal defaults, as rustc's obligation is (`{integer}`).
            let left = self.infer.resolve(&left);
            let l = self.ty_str(&left);
            self.error(
                Diagnostic::error(
                    ErrorCode::INVALID_BINARY_OP,
                    format!("can't compare `{l}` with `!`"),
                )
                .with_label(span, format!("no implementation for `{l} {} !`", op.as_str()))
                .with_note(
                    "`&a == &b` compares the referents with `PartialEq`, whose parameter is the right one itself: `!` does not coerce there",
                ),
            );
        }
    }

    /// A recorded operation whose operands were decided after all (`let y = return; let
    /// r = y + 1; let _: i32 = y;`): checked as an ordinary one now.
    fn check_decided_operation(&mut self, n: &DeferredOperation, r_never: bool) {
        let shift = matches!(n.op, BinOp::Shl | BinOp::Shr);
        if n.op.is_comparison() && !n.compound {
            if r_never {
                return;
            }
            if let Ty::Ref(..) = self.shallow(&n.lhs) {
                self.check_ref_comparison_types(n.op, &n.lhs, &n.rhs, n.rhs_span, n.span);
            } else {
                self.coerce(n.rhs_span, &n.rhs, &n.lhs);
            }
            return;
        }
        let ok = if shift {
            self.check_shift_operands(n.op, &n.lhs, &n.rhs, n.span)
        } else {
            self.coerce(n.rhs_span, &n.rhs, &n.lhs);
            self.check_arith_operands(n.op, &n.lhs, &n.rhs, n.span)
        };
        if let Some(out) = &n.out {
            let result = if ok { n.lhs.clone() } else { Ty::Error };
            if self.infer.unify(out, &result).is_err() {
                // The result was used as another type before the operands were decided
                // (`let r = y + 1; let _: i64 = y;` with `r` returned as an `i32`): rustc
                // reports it where the result is used, Sabiko at the operation (fuzz,
                // nightly run 23).
                let (out, result) = (self.infer.resolve(out), self.infer.resolve(&result));
                self.mismatch(n.span, &out, &result);
            }
        }
    }

    fn is_integer_like(&mut self, ty: &Ty) -> bool {
        match ty {
            Ty::Error | Ty::Never => true,
            Ty::Infer(v) => self.infer.kind(*v) != VarKind::Float,
            Ty::Prim(p) => p.is_integer(),
            _ => false,
        }
    }

    /// Checks that both operands of `<<` or `>>` (or their compound forms) are integers,
    /// each of its own type. Returns whether the left one is, so a bad right operand
    /// still leaves the result typed.
    fn check_shift_operands(&mut self, op: BinOp, lhs: &Ty, rhs: &Ty, span: Span) -> bool {
        let lr = self.shallow(lhs);
        let rr = self.shallow(rhs);
        let l_ok = self.is_integer_like(&lr);
        let r_ok = self.is_integer_like(&rr);
        if !l_ok || !r_ok {
            let (ls, rs) = (self.ty_str(&lr), self.ty_str(&rr));
            let bad = if l_ok { &rs } else { &ls };
            self.error(
                Diagnostic::error(
                    ErrorCode::INVALID_BINARY_OP,
                    format!(
                        "binary operation `{}` cannot be applied to type `{bad}`",
                        op.as_str()
                    ),
                )
                .with_label(
                    span,
                    format!("no implementation for `{ls} {} {rs}`", op.as_str()),
                ),
            );
        }
        l_ok
    }

    /// Checks that `+ - * / % & | ^` (and their compound forms) apply to `lhs`'s type.
    /// `rhs` has already been unified with `lhs`.
    fn check_arith_operands(&mut self, op: BinOp, lhs: &Ty, _rhs: &Ty, span: Span) -> bool {
        let resolved = self.shallow(lhs);
        let ok = match (&resolved, op) {
            (Ty::Infer(v), BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor) => {
                self.infer.kind(*v) != VarKind::Float
            }
            (Ty::Error | Ty::Never | Ty::Infer(_), _) => true,
            (Ty::Prim(p), BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor) => {
                p.is_integer() || *p == PrimTy::Bool
            }
            (Ty::Prim(p), _) => p.is_numeric(),
            _ => false,
        };
        if !ok {
            self.binary_op_error(op, &resolved, span);
        }
        ok
    }

    fn binary_op_error(&mut self, op: BinOp, ty: &Ty, span: Span) {
        let left = self.shallow(ty);
        let mut referent = left.clone();
        while let Ty::Ref(_, inner) = referent {
            referent = self.shallow(&inner);
        }
        if op.is_comparison() && matches!(referent, Ty::Array(..) | Ty::Slice(_)) {
            self.error(
                Diagnostic::error(
                    ErrorCode::UNSUPPORTED_SYNTAX,
                    "not yet supported: comparing arrays and slices",
                )
                .with_label(
                    span,
                    format!(
                        "`{}` on arrays and slices is not yet supported",
                        op.as_str()
                    ),
                )
                .with_note(comparison_method_note(op, &left)),
            );
            return;
        }
        if op.is_comparison() && matches!(referent, Ty::Tuple(_)) {
            // Valid Rust (tuples of comparable elements are `PartialEq`/`PartialOrd`), but
            // operators do not use the comparison traits yet (#117), as for structs.
            self.error(
                Diagnostic::error(
                    ErrorCode::UNSUPPORTED_SYNTAX,
                    "not yet supported: comparing tuples",
                )
                .with_label(
                    span,
                    format!("`{}` on tuples is not yet supported", op.as_str()),
                )
                .with_note(comparison_method_note(op, &left)),
            );
            return;
        }
        let s = self.ty_str(ty);
        self.error(
            Diagnostic::error(
                ErrorCode::INVALID_BINARY_OP,
                format!(
                    "binary operation `{}` cannot be applied to type `{s}`",
                    op.as_str()
                ),
            )
            .with_label(
                span,
                format!("no implementation for `{s} {} {s}`", op.as_str()),
            ),
        );
    }

    /// `(a, b) = rhs`, checked as what rustc desugars it to, `{ let (x, y) = rhs; a = x;
    /// b = y; }`: the right side, then the pattern against its type (without default
    /// binding modes), then each assignment of a fresh local to its place, in order. A
    /// pointer coercion of such an assignment is recorded under the assignee's pattern.
    fn check_destructuring_assign(&mut self, pat: &Pat, rhs: &Expr) {
        // rustc's desugaring is a `let` without an annotation, whose bindings are all
        // by value.
        let ty = self.check_scrutinee(rhs, []);
        let saved = std::mem::replace(&mut self.in_assignee, true);
        self.check_pat(pat, &ty, Some(rhs.span));
        self.in_assignee = saved;
        self.check_sized_bindings(pat);
        let mut assignees = Vec::new();
        pat.walk_assignees(&mut |p, place| assignees.push((p, place)));
        for (p, place) in assignees {
            // The resolver gives every assignee a local: one naming a unit struct or a
            // variant compares, and is a path pattern by now.
            let local = self
                .resolve
                .local_of_pat(p.id)
                .expect("an assignee pattern has a local");
            let value_ty = self.local_types[&local].clone();
            let place_ty = self.check_place(place);
            self.judge_before_coercing(&value_ty);
            match self.adjust(&value_ty, &place_ty, true) {
                Ok(adjustment) => self.record_adjustment(p.id, adjustment),
                Err(()) => self.coerce(place.span, &value_ty, &place_ty),
            }
        }
    }

    /// Checks an assignment target and returns its type.
    fn check_place(&mut self, expr: &Expr) -> Ty {
        let target = strip_parens(expr);
        let is_place = is_place_expr(self.resolve, target)
            || matches!(target.kind, ExprKind::Path(_))
                && matches!(self.resolve.res(target.id), Res::Err);
        let ty = if is_place || !matches!(target.kind, ExprKind::Path(_)) {
            self.check_expr(expr, None)
        } else {
            // An item path: evaluating it would only add "cannot be used as a value".
            self.record(expr, Ty::Error)
        };
        if !is_place {
            self.error(
                Diagnostic::error(
                    ErrorCode::INVALID_ASSIGN_TARGET,
                    "invalid left-hand side of assignment",
                )
                .with_label(expr.span, "cannot assign to this expression"),
            );
            return Ty::Error;
        }
        ty
    }

    /// Records the generic arguments of a use of the function `def` at node `id`: the
    /// turbofish's (`_` a fresh variable), or a fresh inference variable per type parameter.
    /// Nothing for a function that is not generic.
    /// Records the generic arguments of a use of the function `def` at the path `path`
    /// (node `id`), and the bounds they must meet. A trait's member takes `trait_args` as
    /// its `Self` and its trait's arguments (decisions 84, 95).
    fn instantiate(
        &mut self,
        id: NodeId,
        def: DefId,
        path: &sabiko_ast::Path,
        span: Span,
        trait_args: Option<Vec<Ty>>,
    ) {
        if self.items.builtin(def).is_some() {
            return;
        }
        let count = self.items.fn_sig(def).generics.len();
        if count == 0 {
            return;
        }
        // An associated function of a generic type takes the type's arguments first
        // (decision 83): `Self`'s own parameters, those after the type's segment
        // (`Pair::<i32, bool>::New`), or inference variables.
        let parent = self.resolve.parent_generic_count(def);
        let mut args: Vec<Ty> = Vec::new();
        if let Some(trait_args) = trait_args {
            args = trait_args;
            args.resize(parent, Ty::Error);
        } else if parent > 0 {
            let adt = self
                .resolve
                .def(def)
                .parent
                .expect("an associated function");
            let mut type_path = path.clone();
            type_path.segments.truncate(1);
            type_path.generic_args.retain(|a| a.segment == 0);
            args = self.adt_args(adt, &type_path);
            if args.len() != parent {
                args = vec![Ty::Error; parent];
            }
        }
        // A turbofish of the wrong length is reported (by the resolver, or by
        // `check_member_generic_args`); inference fills in, as for an empty one.
        let own = count - parent;
        match path.args_of(path.segments.len() - 1) {
            Some(written) if written.args.len() == own => {
                args.extend(written.args.iter().map(|t| self.lower_type(t)));
            }
            _ => args.extend((0..own).map(|_| self.infer.new_var(VarKind::General))),
        }
        self.require_bounds(def, &args, span);
        self.generic_args.insert(id, (args, def, span));
    }

    /// The bounds of the function `def` at the generic arguments `args` become
    /// obligations of the body, judged when it is done.
    fn require_bounds(&mut self, def: DefId, args: &[Ty], span: Span) {
        let items = self.items;
        let generics = &items.fn_sig(def).generics;
        for pred in items.param_env(def) {
            let (ty, pred_args) = instantiate_pred(pred, generics, args);
            let pred_args = self.normalize_all(&pred_args, span);
            let bound = Obligation::new(ty, pred.trait_, pred_args, span, Cause::Bound);
            self.push_obligation(bound);
        }
    }

    /// What `Self` is for the path expression `expr` naming a trait's member: the type
    /// its first segment names, or an inference variable for `Trait::Name`.
    fn assoc_self_ty(&mut self, node: NodeId, path: &sabiko_ast::Path) -> Ty {
        match self.resolve.assoc_self(node) {
            Some(Res::Def(d)) => match self.resolve.def(d).kind {
                DefKind::Trait => self.infer.new_var(VarKind::General),
                DefKind::TyParam => Ty::Param(d),
                DefKind::Impl => self.items.impl_self_ty(d),
                DefKind::Struct | DefKind::Enum => {
                    let mut type_path = path.clone();
                    type_path.segments.truncate(1);
                    type_path.generic_args.retain(|a| a.segment == 0);
                    let args = self.adt_args(d, &type_path);
                    Ty::Adt(d, args.into())
                }
                _ => Ty::Error,
            },
            Some(Res::Prim(p)) => Ty::Prim(p),
            _ => Ty::Error,
        }
    }

    /// The trait member a path `A::Name` names, and its trait's generic arguments (`Self`
    /// first): for `Trait::Name` the resolver's, at a `Self` inference finds and the
    /// arguments written after the trait (`From::<u8>::from`) or inferred; for a type `A`,
    /// the one among the traits with a member `Name` that `A` may implement at some
    /// arguments (E0319 when none does, E0342, rustc's E0034, when several do). As in
    /// rustc's probe, a type parameter's bounds come first (its inherent candidates), then
    /// the traits in scope where the body is (decision 100): in a prelude body
    /// `U::from(self)` is the bound `U: From<T>`'s, whatever traits the user's file has.
    fn select_trait_item(
        &mut self,
        node: NodeId,
        path: &sabiko_ast::Path,
        def: DefId,
    ) -> Option<(DefId, Vec<Ty>)> {
        let self_ty = self.assoc_self_ty(node, path);
        let by_trait = matches!(
            self.resolve.assoc_self(node),
            Some(Res::Def(d)) if self.resolve.def(d).kind == DefKind::Trait
        );
        if by_trait || self_ty.is_error() {
            let tr = self.resolve.def(def).parent.expect("a trait member");
            let n = self.items.trait_param_count(tr);
            // `Trait::Name` is the only path the resolver gives a trait as `Self` for: the
            // arguments after its first segment are the trait's. More of them than the
            // trait has parameters are the resolver's error; none is taken.
            let written = path.args_of(0).filter(|a| by_trait && a.args.len() <= n);
            let mut args = vec![self_ty];
            if let Some(written) = written {
                let params = self.resolve.generics(def).iter().skip(1);
                for (t, &param) in written.args.iter().zip(params) {
                    // `PartialEq::<str>::eq("a", "b")`: a comparison's `Rhs` may be unsized.
                    args.push(if self.resolve.may_be_unsized(param) {
                        let ty = self.lower_type_unchecked(t);
                        collect::check_well_formed(&ty, t.span, self.sink);
                        ty
                    } else {
                        self.lower_type(t)
                    });
                }
            }
            // Pads to `Self` and the trait's `n` parameters. No loop: a mutated `while`
            // condition pushed inference variables until the runner ran out of memory
            // (#165).
            let missing = (n + 1).saturating_sub(args.len());
            args.extend((0..missing).map(|_| self.infer.new_var(VarKind::General)));
            return Some((def, args));
        }
        let name = self.resolve.def(def).name.clone();
        let named = self.resolve.trait_items_named(&name);
        let mut found = self.bound_candidates(&named, &self_ty);
        if found.is_empty() {
            for m in named {
                let tr = self.resolve.def(m).parent.expect("a trait member");
                if !self.resolve.trait_in_scope(tr, self.in_prelude) {
                    continue;
                }
                let args = self.fresh_trait_args(tr);
                if self.may_implement(&self_ty, tr, &args) {
                    let mut all = vec![self_ty.clone()];
                    all.extend(args);
                    found.push((m, all));
                }
            }
        }
        let shown = self.ty_str(&self_ty);
        match found.as_slice() {
            [one] => {
                self.check_member_generic_args(path, one.0);
                Some(one.clone())
            }
            [] => {
                let tr = self.resolve.def(def).parent.expect("a trait member");
                let trait_name = self.resolve.def(tr).name.clone();
                self.error(
                    Diagnostic::error(
                        ErrorCode::UNKNOWN_ASSOC_ITEM,
                        format!("no function or associated item named `{name}` found for type `{shown}`"),
                    )
                    .with_label(path.last().span, format!("function or associated item not found in `{shown}`"))
                    .with_note(format!("the trait `{trait_name}` defines an item `{name}`, but `{shown}` does not implement it")),
                );
                None
            }
            many => {
                let defs: Vec<DefId> = many.iter().map(|(d, _)| *d).collect();
                self.ambiguous(path.last().span, &name, &defs, &shown);
                None
            }
        }
    }

    /// The generic arguments written after the name of the trait member `member`, the one
    /// a path through a type names ([`Self::select_trait_item`]): a function takes its
    /// own type parameters, a constant none (E0222 and E0223, rustc's E0107). The resolver
    /// leaves this path's last segment to this check, since it knows only the first
    /// member of that name (#225). An empty list `::<>` leaves them to inference, as in
    /// rustc.
    fn check_member_generic_args(&mut self, path: &sabiko_ast::Path, member: DefId) {
        let Some(written) = path.args_of(path.segments.len() - 1) else {
            return;
        };
        let want = self.resolve.own_generics(member).len();
        if written.args.is_empty() || written.args.len() == want {
            return;
        }
        let d = self.resolve.generic_arg_count_error(member, want, written);
        self.error(d);
    }

    /// The members among `members` that a bound in scope on the type parameter `self_ty`
    /// provides (elaborated through supertraits), with `Self` and fresh trait arguments:
    /// rustc's inherent candidates of a type parameter, which its probe tries before the
    /// traits in scope. Empty when `self_ty` is no type parameter. The arguments are
    /// selected as the solver selects the obligation the use registers
    /// ([`Self::select_from_bounds`]): one bound of the trait fixes them, as rustc's
    /// where-clause pick does (`T::from(t)` under `T: From<i32>` takes an `i32`, #181),
    /// and several leave them to the arguments (`T: From<u8> + From<u16>`).
    fn bound_candidates(&mut self, members: &[DefId], self_ty: &Ty) -> Vec<(DefId, Vec<Ty>)> {
        if !matches!(self_ty, Ty::Param(_)) {
            return Vec::new();
        }
        let mut found = Vec::new();
        for &m in members {
            let tr = self.resolve.def(m).parent.expect("a trait member");
            let args = self.fresh_trait_args(tr);
            if self.select_from_bounds(self_ty, tr, &args) {
                let mut all = vec![self_ty.clone()];
                all.extend(args);
                found.push((m, all));
            }
        }
        found
    }

    /// A fresh inference variable for each of the trait `tr`'s own parameters: a trait
    /// member named through a type or a method call infers them, as rustc does.
    fn fresh_trait_args(&mut self, tr: DefId) -> Vec<Ty> {
        (0..self.items.trait_param_count(tr))
            .map(|_| self.infer.new_var(VarKind::General))
            .collect()
    }

    /// Whether `ty` implements `tr<args>` or may once inference knows more: an integer
    /// variable may be any integer type an `impl` of `tr` is for, and arguments not known
    /// yet may be any that a block or a bound gives.
    fn may_implement(&mut self, ty: &Ty, tr: DefId, args: &[Ty]) -> bool {
        let goal = self.resolve_goal(ty, tr, args);
        self.evaluate(|e| e.may_hold(&goal))
    }

    /// Asks a question about traits where the bounds in scope hold and inference has decided
    /// what it has so far.
    fn evaluate<R>(&mut self, question: impl FnOnce(&mut Evaluator) -> R) -> R {
        question(&mut Evaluator::new(
            self.items,
            &self.env,
            Some(&mut self.infer),
        ))
    }

    /// rustc's `structurally_resolve_type`: the type `ty` of the expression at `span` must
    /// be known here (a unary operator's operand, a receiver, a field access's or an
    /// index's base, the operand of `?`). When it is still a variable that a pending trait
    /// obligation or an open operation mentions, they are selected and judged first, as
    /// rustc does (`S.Map()` with one `impl Map<i64> for S` is an `i64` there, and so is
    /// `w + 1` once `w` is); if that leaves it unknown, it is E0313 (rustc's E0282/E0283)
    /// instead of being decided by a later use, unless the body is tainted by errors. A
    /// variable nothing mentions is left to the caller, which defers as before. A binary
    /// operator's operands are not resolved here: see [`Self::open_operation`].
    fn structurally_resolve(&mut self, ty: &Ty, span: Span) -> Ty {
        let t = self.shallow(ty);
        let Ty::Infer(v) = t else {
            return t;
        };
        if self.infer.kind(v) != VarKind::General || !self.obligation_mentions(&t) {
            return t;
        }
        self.select_where_possible();
        let t = self.shallow(ty);
        if let Ty::Infer(v) = t {
            if self.infer.kind(v) == VarKind::General && self.obligation_mentions(&t) {
                // A bound that fails already may be what leaves the type open: it is
                // rustc's error then, reported when it was selected.
                self.check_decided_obligations();
                if self.ambiguity_tainted() {
                    self.infer.bind_error(&t);
                    return Ty::Error;
                }
                self.error(
                    Diagnostic::error(
                        ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                        "type annotations needed",
                    )
                    .with_label(span, "type must be known at this point")
                    .with_note(
                        "the trait bounds on it leave its type open: give it a type annotation",
                    ),
                );
                self.infer.bind_error(&t);
                return Ty::Error;
            }
        }
        t
    }

    /// Whether the body is tainted by errors, as rustc's inference context is when its
    /// ambiguities are judged: an error was reported in it, or a trait it has an
    /// obligation of has blocks reported as overlapping or overflowing (rustc checks a
    /// trait's coherence lazily, when a body first selects with it, so that error falls
    /// within the body). An ambiguity is then not reported.
    fn ambiguity_tainted(&self) -> bool {
        self.sink.error_count() > self.errors_before || self.uses_reported_impls(&self.obligations)
    }

    /// Whether a trait of one of `obligations` has blocks reported as overlapping or
    /// overflowing.
    fn uses_reported_impls(&self, obligations: &[Obligation]) -> bool {
        obligations.iter().any(|o| {
            self.items
                .impls_of(o.trait_)
                .any(|i| self.items.is_reported_impl(i.def))
        })
    }

    /// Whether a pending obligation or an open operation mentions the inference variable
    /// `var` (resolved).
    fn obligation_mentions(&mut self, var: &Ty) -> bool {
        let var = self.infer.resolve(var);
        let pending: Vec<Ty> = self
            .obligations
            .iter()
            .flat_map(|o| {
                let out = o.projection.as_ref().map(|(_, out)| out);
                std::iter::once(&o.ty).chain(&o.args).chain(out)
            })
            .chain(
                self.open_operations
                    .iter()
                    .flat_map(|n| [&n.lhs, &n.rhs].into_iter().chain(&n.out)),
            )
            .chain(
                self.open_indexes
                    .iter()
                    .flatten()
                    .flat_map(|n| [&n.index, &n.out]),
            )
            .cloned()
            .collect();
        pending.iter().any(|t| {
            let t = self.infer.resolve(t);
            contains_ty(&t, &var)
        })
    }

    /// Whether a block reported as overlapping or overflowing (E0215, E0353) has a header
    /// that unifies with `ty: tr<args>`: the ambiguity or overflow there is that error's,
    /// not reported again. Any other ambiguity of the trait still is.
    fn involves_reported_impl(&mut self, ty: &Ty, tr: DefId, args: &[Ty]) -> bool {
        let items = self.items;
        let tys: Vec<Ty> = std::iter::once(ty)
            .chain(args)
            .map(|t| self.infer.resolve(t))
            .collect();
        items
            .impls_of(tr)
            .filter(|imp| items.is_reported_impl(imp.def) && imp.trait_args.len() == args.len())
            .any(|imp| {
                self.infer.probe(|infer| {
                    let fresh: Vec<Ty> = imp
                        .generics
                        .iter()
                        .map(|_| infer.new_var(VarKind::General))
                        .collect();
                    std::iter::once(&imp.self_ty)
                        .chain(&imp.trait_args)
                        .zip(&tys)
                        .all(|(pat, t)| infer.unify(&pat.subst(&imp.generics, &fresh), t).is_ok())
                })
            })
    }

    /// The bounds in scope that could imply `ty: tr<args>`, each with its type and
    /// arguments: rustc's where-clause candidates, which it prefers to `impl` blocks. None
    /// for a type inference knows nothing of yet. A concrete bound (`S: Conv<i32>`, from
    /// `where Self: Conv<i32>`) is none either, as in rustc: the `impl` blocks that prove
    /// it are the candidates (where none does, it was reported, and counts).
    fn env_candidates(&mut self, ty: &Ty, tr: DefId, args: &[Ty]) -> Vec<Vec<Ty>> {
        if matches!(ty, Ty::Infer(_)) {
            return Vec::new();
        }
        let mut out: Vec<Vec<Ty>> = Vec::new();
        let env = std::mem::take(&mut self.env);
        let by_impls = |pred: &Predicate| {
            let items = self.items;
            pred.is_concrete()
                && items.implements(&pred.self_ty, pred.trait_, &pred.args, &[]) == Solution::Yes
        };
        for pred in env.iter().filter(|pred| !by_impls(pred)) {
            for (t, a) in self
                .items
                .elaborate(pred.trait_, &pred.self_ty, &pred.args)
                .iter()
            {
                if *t != tr || a.len() != args.len() {
                    continue;
                }
                let candidate: Vec<Ty> = std::iter::once(&pred.self_ty).chain(a).cloned().collect();
                let fits = self.infer.probe(|infer| {
                    candidate
                        .iter()
                        .zip(std::iter::once(ty).chain(args))
                        .all(|(x, y)| infer.unify(x, y).is_ok())
                });
                if fits && !out.contains(&candidate) {
                    out.push(candidate);
                }
            }
        }
        self.env = env;
        out
    }

    /// rustc's preference for a where-clause (#181, decision 105): when bounds in scope
    /// could prove `ty: tr<args>` ([`Self::env_candidates`]), they are its only
    /// candidates, whatever `impl` blocks could prove it too, and exactly one of them is
    /// confirmed by unifying `ty` and `args` with its own (`T: Into<?X>` under `T:
    /// Into<i64>` makes `?X` an `i64`, though the prelude's blanket block would also give
    /// `T: Into<T>`; `W<?X>: Mk` under `where Self: Mk` makes it `W<T>`).
    /// Several leave the obligation to inference until the arguments tell them apart
    /// (`T: From<u8> + From<u16>`), as rustc's selection reports such an ambiguity rather
    /// than falling back to the blocks. Returns whether any bound applies.
    fn select_from_bounds(&mut self, ty: &Ty, tr: DefId, args: &[Ty]) -> bool {
        let env = self.env_candidates(ty, tr, args);
        if let [only] = env.as_slice() {
            for (a, b) in only.iter().zip(std::iter::once(ty).chain(args)) {
                // The candidate was checked to fit.
                let _ = self.infer.unify(a, b);
            }
        }
        !env.is_empty()
    }

    /// Lets the pending bounds guide inference, as rustc's selection does: a bound whose
    /// type or trait arguments have inference variables, with exactly one candidate, is
    /// confirmed with it. A bound in scope (for a type parameter) is preferred to the
    /// `impl` blocks and unifies the arguments with its own (`T: From<U>` makes `T:
    /// From<?X>`'s `?X` a `U`). A single `impl` block whose header could match unifies
    /// the obligation with its header (`5.Show()` with only `impl Show for i64` is an
    /// `i64`; `u16: From<?E>` with `?E` an integer makes it a `u8` when no other source
    /// is an integer type), and its bounds become obligations in place of the confirmed
    /// one (rustc's confirmation: `u8: Into<?T>` through `impl<T, U: From<T>> Into<U> for
    /// T` requires `?T: From<u8>`). A bare general variable as the type decides nothing.
    /// Tries the live obligations ([`Self::live`]) in their order, round after round, until
    /// none is left: one left as it was waits for a variable of it to change
    /// ([`Self::watch`]), and one without variables is only judged at the end of the body.
    ///
    /// It terminates. An attempt that confirms nothing and writes no variable that existed
    /// before it wakes nothing, so the live set shrinks by one: what else it can write is
    /// an `impl` block's fresh parameters, which join under the obligation's older
    /// variables without changing them (`InferCtxt::unify`) and which nothing waits on,
    /// and its writes do not wake the obligation itself, which waits again only after
    /// them. Confirmation is bounded by [`DEPTH_LIMIT`], and writing the variables that
    /// existed before by their number.
    fn select_obligations(&mut self) {
        self.wake_changed(None);
        let mut cursor = None;
        loop {
            let next = match cursor {
                Some(c) => self.live.range((Excluded(c), Unbounded)).next().copied(),
                None => None,
            }
            .or_else(|| self.live.first().copied());
            let Some(seq) = next else {
                return;
            };
            self.live.remove(&seq);
            cursor = Some(seq);
            let Ok(index) = self.obligations.binary_search_by_key(&seq, |o| o.seq) else {
                // Confirmed and replaced since it was woken.
                continue;
            };
            let floor = self.infer.var_count();
            let waits_on = self.select_one(index);
            self.wake_changed(Some(floor));
            if let Some(vars) = waits_on {
                self.stall(seq, vars);
            }
        }
    }

    /// Selects the obligation at `index` once (see [`Self::select_obligations`]): it is
    /// confirmed and replaced by its block's bounds (`None`), or left in place, waiting on
    /// the variables it still has (returned).
    fn select_one(&mut self, index: usize) -> Option<Vec<TyVid>> {
        let ob = self.obligations[index].clone();
        if ob.depth >= DEPTH_LIMIT {
            // An overflow, reported when the obligation is judged.
            return Some(Vec::new());
        }
        if let Some((item, out)) = ob.projection.clone() {
            return self.select_projection(index, &ob, item, &out);
        }
        let goal = self.resolved_goal(&ob);
        let Goal { ty, args, .. } = &goal;
        let has_infer = ty.has_infer() || args.iter().any(Ty::has_infer);
        // A bound that applies leaves the impls no candidates.
        if has_infer && !self.is_open(ty) && !self.select_from_bounds(ty, ob.trait_, args) {
            let selected = self.evaluate(|e| e.select(&goal, ob.depth));
            let failed = match selected {
                Selected::Nothing => Some(Solution::No),
                Selected::Overflow => Some(Solution::Overflow),
                _ => None,
            };
            if let Some(failed) = failed {
                // Whatever is decided later. An error now, as for rustc: with more known, one
                // block whose bounds fail may be the only candidate, and be confirmed.
                let ob = self.obligations.remove(index);
                self.report_failed(ob, &goal, failed);
                return None;
            }
            if let Some((header, nested)) = self.impl_header(&goal, selected) {
                let unified = header
                    .iter()
                    .zip(std::iter::once(ty).chain(args))
                    .all(|(pat, t)| self.infer.unify(pat, t).is_ok());
                let nested: Vec<Goal> = nested
                    .into_iter()
                    .map(|n| self.resolve_goal(&n.ty, n.trait_, &n.args))
                    .collect();
                let confirmed = self.nested_of.get(&ob.root).copied().unwrap_or(0);
                if unified && confirmed < MAX_NESTED && !nested.iter().any(|n| goal.outgrown_by(n))
                {
                    self.confirm(index, nested);
                    return None;
                }
                if unified && confirmed != ENDLESS {
                    // Left whole to the solver, which stores a type that grows in little
                    // space, for what its bounds decide too.
                    let goal = self.resolved_goal(&ob);
                    let Some((decided, ends)) = self.evaluate(|e| e.decided(&goal, ob.depth))
                    else {
                        self.nested_of.insert(ob.root, ENDLESS);
                        let ob = self.obligations.remove(index);
                        self.report_failed(ob, &goal, Solution::No);
                        return None;
                    };
                    if !ends {
                        self.nested_of.insert(ob.root, ENDLESS);
                    }
                    for (v, ty) in decided {
                        let _ = self.infer.unify_or_rollback(&Ty::Infer(v), &ty);
                    }
                }
            }
        }
        Some(self.waits_on(&ob))
    }

    /// The variables of the trait reference of `ob`: selecting it again before one of them
    /// changes would decide the same.
    fn waits_on(&mut self, ob: &Obligation) -> Vec<TyVid> {
        let mut vars = Vec::new();
        for t in std::iter::once(&ob.ty).chain(&ob.args) {
            let t = self.infer.resolve(t);
            infer_vars(&t, &mut vars);
        }
        vars.sort_unstable();
        vars.dedup();
        vars
    }

    /// `ty`, which a use at `span` instantiates, with its associated types normalised
    /// (#117) as inference has decided their arguments so far: one whose arguments still
    /// have variables becomes a variable, which selection unifies with its type (rustc's
    /// `normalize`).
    fn normalize(&mut self, ty: &Ty, span: Span) -> Ty {
        self.normalize_at(ty, span, 0)
    }

    fn normalize_all(&mut self, tys: &[Ty], span: Span) -> Vec<Ty> {
        tys.iter().map(|t| self.normalize(t, span)).collect()
    }

    /// [`Self::normalize`] `depth` confirmations below the use.
    fn normalize_at(&mut self, ty: &Ty, span: Span, depth: usize) -> Ty {
        if !ty.has_assoc() {
            return ty.clone();
        }
        let mapped: Result<Ty, std::convert::Infallible> =
            ty.try_map_parts(|t| Ok(self.normalize_at(t, span, depth)));
        match mapped {
            Ok(Ty::Assoc(p)) => self.project(p.0, &p.1, span, depth),
            Ok(ty) => ty,
            Err(never) => match never {},
        }
    }

    /// The type the associated type `item` of the trait reference `args` (`Self` first,
    /// normalised) stands for. A trait reference that does not hold is the error of the
    /// bound that requires it, reported once at `span`.
    fn project(&mut self, item: DefId, args: &[Ty], span: Span, depth: usize) -> Ty {
        let args: Vec<Ty> = args.iter().map(|a| self.infer.resolve(a)).collect();
        let Some(tr) = self.items.trait_of_member(item) else {
            return Ty::Error;
        };
        let open = args.iter().any(Ty::has_infer);
        if !open {
            let whole = Ty::Assoc(Box::new((item, args.clone())));
            if let Ok(ty) = self.items.normalize_at(&whole, &self.env, depth) {
                return ty;
            }
        }
        let key = (item, args, span);
        if let Some(out) = self.projected.get(&key) {
            return self.infer.resolve(&out.clone());
        }
        let args = &key.1;
        // The same one again, waiting already.
        for i in 0..self.obligations.len() {
            let ob = &self.obligations[i];
            let (Some((other, out)), true) = (&ob.projection, ob.span == span) else {
                continue;
            };
            if *other != item {
                continue;
            }
            let (ob, out) = (ob.clone(), out.clone());
            let goal = self.resolved_goal(&ob);
            if goal.ty == args[0] && goal.args == args[1..] {
                return out;
            }
        }
        let out = if open {
            self.infer.new_var(VarKind::General)
        } else {
            Ty::Error
        };
        let mut ob = Obligation::new(args[0].clone(), tr, args[1..].to_vec(), span, Cause::Bound);
        ob.depth = depth;
        ob.projection = Some((item, out.clone()));
        self.push_obligation(ob);
        self.projected.insert(key, out.clone());
        // rustc projects at once where one candidate is left.
        let index = self.obligations.len() - 1;
        let seq = self.obligations[index].seq;
        self.live.remove(&seq);
        let floor = self.infer.var_count();
        let waits_on = self.select_one(index);
        self.wake_changed(Some(floor));
        if let Some(vars) = waits_on {
            self.stall(seq, vars);
        }
        self.infer.resolve(&out)
    }

    /// Selects the obligation `ob` at `index` whose associated type `item` the variable
    /// `out` stands for: as [`Self::select_one`] selects the trait reference, by the one
    /// bound in scope that applies, which leaves the type rigid, else by the one block,
    /// whose type it is.
    fn select_projection(
        &mut self,
        index: usize,
        ob: &Obligation,
        item: DefId,
        out: &Ty,
    ) -> Option<Vec<TyVid>> {
        let items = self.items;
        let Goal { ty, trait_, args } = self.resolved_goal(ob);
        let mut all = vec![ty.clone()];
        all.extend(args.iter().cloned());
        let found = if !all.iter().any(Ty::has_infer) {
            let whole = Ty::Assoc(Box::new((item, all)));
            items.normalize_at(&whole, &self.env, ob.depth).ok()
        } else if matches!(ty, Ty::Infer(v) if self.infer.kind(v) == VarKind::General) {
            None
        } else {
            match self.env_candidates(&ty, trait_, &args).as_slice() {
                [] => {
                    let goal = Goal { ty, trait_, args };
                    match self.evaluate(|e| e.select(&goal, ob.depth)) {
                        Selected::Block(i) => self.project_by_block(ob, item, &goal, i),
                        failed @ (Selected::Nothing | Selected::Overflow) => {
                            // Now: the error type may decide what is still open in the
                            // bound that requires the trait reference too, which then has
                            // nothing to report.
                            let solution = match failed {
                                Selected::Overflow => Solution::Overflow,
                                _ => Solution::No,
                            };
                            self.obligations.remove(index);
                            self.report_failed(ob.clone(), &goal, solution);
                            return None;
                        }
                        Selected::Builtin | Selected::Undecided => None,
                    }
                }
                [only] => {
                    for (a, b) in only.iter().zip(&all) {
                        // The candidate was checked to fit.
                        let _ = self.infer.unify(a, b);
                    }
                    Some(Ty::Assoc(Box::new((item, only.clone()))))
                }
                _ => None,
            }
        };
        let Some(found) = found else {
            return Some(self.waits_on(ob));
        };
        // The type may have led to obligations of its own, registered after this one.
        self.obligations.remove(index);
        if self.infer.unify_or_rollback(out, &found).is_err() {
            let (want, have) = (self.infer.resolve(out), self.infer.resolve(&found));
            let args = all_resolved(&mut self.infer, &ob.ty, &ob.args);
            let shown = Ty::Assoc(Box::new((item, args)));
            let (want, have) = (self.ty_str(&want), self.ty_str(&have));
            let shown = self.ty_str(&shown);
            self.error(
                Diagnostic::error(
                    ErrorCode::TYPE_MISMATCH,
                    format!("type mismatch resolving `{shown} == {want}`"),
                )
                .with_label(ob.span, format!("expected `{want}`, found `{have}`")),
            );
            self.infer.bind_error(out);
        }
        None
    }

    /// The type the `i`th block of its trait gives the associated type `item` of `goal`, the
    /// trait reference of `ob`, once that is unified with the block's header.
    fn project_by_block(
        &mut self,
        ob: &Obligation,
        item: DefId,
        goal: &Goal,
        i: usize,
    ) -> Option<Ty> {
        let (imp, params) = self.block_at(goal, i)?;
        let types = std::iter::once(&goal.ty).chain(&goal.args);
        for (pat, t) in imp.header().zip(types) {
            self.infer
                .unify(&pat.subst(&imp.generics, &params), t)
                .ok()?;
        }
        let ty = imp.assoc_ty(item).subst(&imp.generics, &params);
        Some(self.normalize_at(&ty, ob.span, ob.depth + 1))
    }

    /// The `i`th block of the trait of `goal` (resolved, with inference variables), with the
    /// types its parameters stand for as far as its header says, and new variables for the
    /// others.
    fn block_at(&mut self, goal: &Goal, i: usize) -> Option<(&'a ImplDef, Vec<Ty>)> {
        let items = self.items;
        let imp = items.impls_of(goal.trait_).nth(i).expect("a candidate");
        if items.is_reported_impl(imp.def) {
            // Its bounds may never end (E0353, reported at the block), and nothing the
            // body leaves open is reported because of it.
            return None;
        }
        let params = imp.generics.iter().map(|p| {
            // One that is all of the type or of an argument is that type, which no variable
            // stands for when it is `!`.
            let is_param = |pat: &Ty| matches!(pat, Ty::Param(q) if q == p);
            match imp.header().position(is_param) {
                Some(0) => goal.ty.clone(),
                Some(i) => goal.args[i - 1].clone(),
                None => self.infer.new_var(VarKind::General),
            }
        });
        Some((imp, params.collect()))
    }

    /// The impl `selected` for `goal` (resolved, with inference variables), as its header
    /// (the type, then the trait's arguments) and its bounds.
    fn impl_header(&mut self, goal: &Goal, selected: Selected) -> Option<(Vec<Ty>, Vec<Goal>)> {
        let items = self.items;
        let Goal { ty, trait_, args } = goal;
        let only = match selected {
            Selected::Undecided | Selected::Nothing | Selected::Overflow => return None,
            Selected::Builtin => {
                let infer = &mut self.infer;
                let literal = match ty {
                    Ty::Infer(v) => Some(infer.kind(*v)),
                    _ => None,
                };
                let mut fresh = || infer.new_var(VarKind::General);
                return match items.builtin_candidate(ty, *trait_, args, literal, &mut fresh)? {
                    BuiltinImpl::When { ty, args, nested } => {
                        Some((std::iter::once(ty).chain(args).collect(), nested))
                    }
                    BuiltinImpl::Never | BuiltinImpl::Several { .. } => None,
                };
            }
            Selected::Block(only) => only,
        };
        let (imp, params) = self.block_at(goal, only)?;
        let header = imp.header().map(|pat| pat.subst(&imp.generics, &params));
        Some((header.collect(), imp.goals(&params)))
    }

    /// Replaces the obligation at `index`, confirmed with an impl, by the impl's bounds
    /// `nested`, resolved (rustc's nested obligations). A goal the same root already led to is
    /// not registered again: `impl<T: A + B> A for W<T>` beside `impl<T: A + B> B for W<T>`
    /// would double them at every level of a nested type. That leaves out a goal that is
    /// its own ancestor too, which proves nothing (`impl<T: A> A for T`): a cycle is found
    /// when the root is judged ([`Self::check_confirmed`]).
    fn confirm(&mut self, index: usize, nested: Vec<Goal>) {
        let ob = self.obligations.remove(index);
        let required_for = Rc::new(self.resolved_goal(&ob));
        for goal in nested {
            let args: Vec<Ty> = goal
                .args
                .iter()
                .map(|a| self.normalize_at(a, ob.span, ob.depth + 1))
                .collect();
            let goal = self.resolve_goal(&goal.ty, goal.trait_, &args);
            if !self.nested.insert((ob.root, goal.clone())) {
                continue;
            }
            // No confirmation follows [`ENDLESS`].
            *self.nested_of.entry(ob.root).or_default() += 1;
            self.register(Obligation {
                required_for: Some(Rc::clone(&required_for)),
                depth: ob.depth + 1,
                root: ob.root,
                ..Obligation::new(goal.ty, goal.trait_, goal.args, ob.span, ob.cause)
            });
        }
        if ob.seq == ob.root {
            self.confirmed.push(ob);
        }
    }

    /// Registers the obligation `ob`, a bound a use requires, to be selected.
    fn push_obligation(&mut self, mut ob: Obligation) {
        ob.root = self.next_seq;
        self.register(ob);
    }

    /// Numbers the obligation `ob` and makes it live ([`Self::live`]).
    fn register(&mut self, mut ob: Obligation) {
        ob.seq = self.next_seq;
        self.next_seq += 1;
        self.live.insert(ob.seq);
        self.obligations.push(ob);
    }

    /// Makes the obligation `seq` wait on `vars` ([`Self::watch`]). Without variables it
    /// waits for nothing and is only judged at the end.
    fn stall(&mut self, seq: u64, vars: Vec<TyVid>) {
        if vars.is_empty() {
            return;
        }
        for &v in &vars {
            self.watch.entry(v).or_default().insert(seq);
        }
        self.stalled.insert(seq, vars);
    }

    /// Makes live again the obligations waiting on a variable the change log reports
    /// written since the last call (each was a root when an obligation began to wait on
    /// it, so its binding, its joining under another, or a change of its kind is logged:
    /// `Change::Decided(v)` or `Change::Joined { from: v, .. }`; a woken obligation waits
    /// again on the new root if selection leaves it), and removes them from the other
    /// variables' lists. With `floor`, the variables numbered from it on are passed over:
    /// created by the selection attempt that wrote them, nothing waited on them.
    fn wake_changed(&mut self, floor: Option<usize>) {
        // A rollback truncates the log, but none happens while a reader has read past
        // its start (probes do not select); `min` keeps the cursor within it regardless.
        let start = self.stall_cursor.min(self.infer.changes_len());
        let written: Vec<TyVid> = self
            .infer
            .changes_since(start)
            .iter()
            .map(|c| match *c {
                Change::Decided(v) | Change::Joined { from: v, .. } => v,
            })
            .collect();
        self.stall_cursor = self.infer.changes_len();
        for v in written {
            if floor.is_some_and(|f| v.0 as usize >= f) {
                continue;
            }
            let Some(seqs) = self.watch.remove(&v) else {
                continue;
            };
            for seq in seqs {
                for w in self.stalled.remove(&seq).unwrap_or_default() {
                    if let Some(others) = self.watch.get_mut(&w) {
                        others.remove(&seq);
                        if others.is_empty() {
                            self.watch.remove(&w);
                        }
                    }
                }
                self.live.insert(seq);
            }
        }
    }

    /// E0342 (rustc's E0034): several traits' methods named `name` apply to `shown`.
    fn ambiguous(&mut self, span: Span, name: &str, candidates: &[DefId], shown: &str) {
        let mut d = Diagnostic::error(
            ErrorCode::AMBIGUOUS_METHOD,
            "multiple applicable items in scope",
        )
        .with_label(span, format!("multiple `{name}` found"));
        let traits: Vec<DefId> = candidates
            .iter()
            .map(|&m| self.resolve.def(m).parent.expect("a trait member"))
            .collect();
        for (i, (&m, &tr)) in candidates.iter().zip(&traits).enumerate() {
            let trait_name = &self.resolve.def(tr).name;
            // A prelude trait beside a program trait of the same name, which hides its name
            // in the program (decision 100): Sabiko has no path to it yet.
            let hidden = !self.in_prelude
                && self.resolve.is_prelude(tr)
                && traits.iter().any(|&other| {
                    !self.resolve.is_prelude(other) && self.resolve.def(other).name == *trait_name
                });
            let (whose, note) = if hidden {
                (
                    "the prelude's trait",
                    format!(
                        "the prelude's `{trait_name}` cannot be named here: the program's `{trait_name}` hides its name"
                    ),
                )
            } else {
                (
                    "the trait",
                    format!(
                        "disambiguate it with the trait's path: `{trait_name}::{name}(..)` for `{shown}`"
                    ),
                )
            };
            d = d.with_label(
                self.resolve.def(m).span,
                format!("candidate #{} is defined in {whose} `{trait_name}`", i + 1),
            );
            d = d.with_note(note);
        }
        self.error(d);
    }

    /// The generic arguments recorded for the use at node `id` (empty when the function is
    /// not generic).
    fn args_of_use(&self, id: NodeId) -> Vec<Ty> {
        self.generic_args
            .get(&id)
            .map(|(args, _, _)| args.clone())
            .unwrap_or_default()
    }

    #[allow(clippy::too_many_lines)]
    fn check_call(
        &mut self,
        id: NodeId,
        callee: &Expr,
        args: &[Expr],
        expected: Option<&Ty>,
        span: Span,
    ) -> Ty {
        let target = strip_parens(callee);
        let callee_ty = if let ExprKind::Path(path) = &target.kind {
            let t = self.check_path(target, true);
            self.record(target, t.clone());
            if !std::ptr::eq(target, callee) {
                self.record(callee, t.clone());
            }
            // Only here does an entry of `variant_exprs` mean a unit variant's name: the
            // table also holds constructor calls (`E::V(..)`) and variant literals
            // (`E::V { .. }`), which as callees are values of the enum like any other.
            if self.variant_exprs.contains_key(&target.id) {
                // `E::Unit()`: a unit variant is a value, not a constructor.
                let name = path
                    .segments
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect::<Vec<_>>()
                    .join("::");
                self.error(
                    Diagnostic::error(
                        ErrorCode::NOT_CALLABLE,
                        format!("expected function, found enum variant `{name}`"),
                    )
                    .with_label(callee.span, "a unit variant is a value: remove the `()`"),
                );
                for a in args {
                    self.check_expr(a, None);
                }
                return Ty::Error;
            }
            t
        } else {
            self.check_expr(callee, None)
        };
        let def = match self.shallow(&callee_ty) {
            Ty::FnDef(d) => d,
            other => {
                // A callee whose type holds an error has been reported already
                // (`(undefined, 1)()`, `Some(1)(2)(3)`): rustc says nothing more.
                let other = self.infer.resolve(&other);
                if !other.references_error() {
                    let s = self.ty_str(&other);
                    self.error(
                        Diagnostic::error(
                            ErrorCode::NOT_CALLABLE,
                            format!("expected function, found `{s}`"),
                        )
                        .with_label(callee.span, "call expression requires function"),
                    );
                }
                for a in args {
                    self.check_expr(a, None);
                }
                return Ty::Error;
            }
        };
        if let Some(builtin @ (Builtin::Print | Builtin::PrintLine)) = self.items.builtin(def) {
            return self.check_print_call(builtin, args, span);
        }
        if self.resolve.def(def).kind == DefKind::Variant {
            // `E::V(a, b)`: a tuple variant's constructor.
            let (adt, index) = self.variant_of(def);
            let generic = match &target.kind {
                ExprKind::Path(path) => self.adt_args(adt, path),
                _ => self.fresh_adt_args(adt),
            };
            let mut variant = self.items.adt(adt).variant(index).clone();
            variant.fields = self.instance_fields(adt, &variant.fields, &generic);
            if variant.fields.len() != args.len() {
                let d =
                    Self::wrong_arg_count("enum variant", variant.fields.len(), args.len(), span)
                        .with_label(variant.span, "variant defined here");
                self.error(d);
            }
            let output = Ty::Adt(adt, generic.clone().into());
            let formals: Vec<Ty> = variant.fields.iter().map(|f| f.ty.clone()).collect();
            let hints = self.expected_inputs(expected, &output, &formals);
            self.check_args(args, &formals, hints.as_deref(), callee.span);
            self.variant_exprs.insert(id, (adt, index));
            if self.unsized_self.is_some() {
                let declared = self.items.adt(adt).variant(index).fields.clone();
                self.sized_use(
                    adt,
                    &generic,
                    args.iter()
                        .map(|a| a.span)
                        .zip(declared.iter().map(|f| f.ty.clone())),
                    callee.span,
                    Some((span, output.clone())),
                );
            }
            return output;
        }
        if self.is_destructor(def) {
            // `D::drop(&mut d)`, `Drop::drop(&mut d)`: nothing infers `Self` then.
            for arg in self.args_of_use(target.id) {
                self.infer.bind_error(&arg);
            }
            self.explicit_drop_call(callee.span);
            for a in args {
                self.check_expr(a, None);
            }
            return Ty::Error;
        }
        let mut sig = self.items.fn_sig(def).clone();
        let generic_args = self.args_of_use(target.id);
        // Where the use's bounds are reported.
        let at = self
            .generic_args
            .get(&target.id)
            .map_or(callee.span, |(_, _, at)| *at);
        sig.inputs = self.normalize_all(&sig.inputs_with(&generic_args), at);
        sig.output = self.normalize(&sig.output_with(&generic_args), at);
        if sig.inputs.len() != args.len() {
            let d = Self::wrong_arg_count("function", sig.inputs.len(), args.len(), span);
            let name = self.resolve.def(def).name.clone();
            // A builtin has no source to point at.
            let d = if sig.name_span.is_dummy() {
                d
            } else {
                d.with_label(sig.name_span, format!("function `{name}` defined here"))
            };
            self.error(d);
        }
        let hints = self.expected_inputs(expected, &sig.output, &sig.inputs);
        self.check_args(args, &sig.inputs, hints.as_deref(), callee.span);
        if sig.output.is_never() {
            self.diverges = true;
        }
        self.self_call(def, id, span, false);
        if self.unsized_self.is_some() {
            let declared = self.items.fn_sig(def).clone();
            self.sized_use(
                def,
                &generic_args,
                args.iter()
                    .map(|a| a.span)
                    .zip(declared.inputs.iter().cloned()),
                callee.span,
                Some((span, sig.output.clone())),
            );
        }
        sig.output
    }

    /// Records that the value at `span`, of type `ty`, needs a size.
    fn sized_value(&mut self, span: Span, ty: &Ty) {
        if self.unsized_self.is_some() {
            self.sized_values.push((span, ty.clone()));
        }
    }

    /// Records a struct literal's use of its type's parameters ([`Self::sized_use`]): its
    /// fields' values are the operands, with the fields' declared types.
    fn sized_literal(
        &mut self,
        def: DefId,
        args: &[Ty],
        adt: &collect::AdtDef,
        fields: &[sabiko_ast::FieldInit],
        at: Span,
    ) {
        if self.unsized_self.is_none() {
            return;
        }
        let operands: Vec<(Span, Ty)> = fields
            .iter()
            .filter_map(|f| {
                let i = adt.field_index(&f.name.name)?;
                Some((f.value.span, adt.fields[i].ty.clone()))
            })
            .collect();
        self.sized_use(def, args, operands.into_iter(), at, None);
    }

    /// Records a path's use of its enum's parameters (`Opt::No`, [`Self::sized_use`]).
    fn sized_path(&mut self, adt: DefId, args: &[Ty], at: Span, ty: &Ty) {
        if self.unsized_self.is_some() {
            self.sized_use(adt, args, std::iter::empty(), at, Some((at, ty.clone())));
        }
    }

    /// Records the call `id` of `def`, by a path or by a method, when `def` returns its
    /// trait's `Self`. Every body records them, without asking whether it is a provided
    /// method's: `check_self_sized` alone reads `self_calls`, and it runs only there.
    fn self_call(&mut self, def: DefId, id: NodeId, span: Span, method: bool) {
        if self.returns_trait_self(def) {
            self.self_calls.push((id, span, method));
        }
    }

    /// Whether `def` is a trait member returning its trait's `Self` (`fn Make() -> Self`).
    fn returns_trait_self(&self, def: DefId) -> bool {
        self.resolve.parent_kind(def) == Some(DefKind::Trait)
            && self.resolve.def(def).parent.is_some_and(|tr| {
                self.items.fn_sig(def).output == Ty::Param(self.resolve.trait_self(tr))
            })
    }

    /// Records a use of `def`'s generic parameters at `args` in a trait's provided method
    /// (see [`SizedUse`]); a trait member's `Self`, and the `Rhs` of a comparison, which may
    /// be unsized, are left out.
    fn sized_use(
        &mut self,
        def: DefId,
        args: &[Ty],
        operands: impl Iterator<Item = (Span, Ty)>,
        at: Span,
        result: Option<(Span, Ty)>,
    ) {
        let params = self
            .resolve
            .generics(def)
            .iter()
            .zip(args)
            .filter(|(p, _)| !self.resolve.may_be_unsized(**p))
            .map(|(p, a)| (*p, a.clone()))
            .collect();
        self.sized_uses.push(SizedUse {
            params,
            operands: operands.collect(),
            at,
            result,
        });
    }

    /// `e.Name(args)`. The receiver is checked first, then the method is found by
    /// [`Self::probe_method`], then the arguments are checked against the parameters
    /// after the receiver, as in a call.
    /// E0222 (rustc's E0107): a turbofish on a method call with another number of
    /// generic arguments than the method's `count`.
    fn wrong_method_generic_count(
        &mut self,
        written: &sabiko_ast::GenericArgs,
        count: usize,
        defined: Option<Span>,
        method: &sabiko_ast::Ident,
    ) {
        let plural = |n: usize| if n == 1 { "argument" } else { "arguments" };
        let got = written.args.len();
        let mut d = Diagnostic::error(
            ErrorCode::WRONG_GENERIC_ARG_COUNT,
            format!(
                "method takes {count} generic {} but {got} generic {} {} supplied",
                plural(count),
                plural(got),
                if got == 1 { "was" } else { "were" }
            ),
        )
        .with_label(
            written.span,
            format!("expected {count} generic {}", plural(count)),
        );
        if let Some(span) = defined {
            d = d.with_label(span, format!("method `{}` defined here", method.name));
        }
        self.error(d);
    }

    fn check_method_call(
        &mut self,
        expr: &Expr,
        receiver: &Expr,
        method: &sabiko_ast::Ident,
        turbofish: Option<&sabiko_ast::GenericArgs>,
        args: &[Expr],
        expected: Option<&Ty>,
    ) -> Ty {
        // `(*s).len()` measures a slice place; any other method of a slice is reported by
        // `check_len_call`.
        self.unsized_place = true;
        let recv_ty = self.check_expr(receiver, None);
        if let Some(ty) = self.check_len_call(expr, &recv_ty, method, args) {
            if let Some(written) = turbofish.filter(|_| !ty.is_error()) {
                // `str::len` takes no generic arguments.
                self.wrong_method_generic_count(written, 0, None, method);
            }
            return ty;
        }
        let Some((callee, parent_args)) = self.probe_method(&recv_ty, method) else {
            for a in args {
                self.check_expr(a, None);
            }
            return Ty::Error;
        };
        if self.resolve.intrinsic(callee.def) == Some(Intrinsic::SliceLen) {
            // `<[T]>::len`, found after the methods a user trait gives an array: a read of
            // the length, through the references the probe looked through.
            for a in args {
                self.check_expr(a, None);
            }
            if let Some(written) = turbofish {
                let defined = self.items.fn_sig(callee.def).name_span;
                self.wrong_method_generic_count(written, 0, Some(defined), method);
            }
            if !args.is_empty() {
                let d = Self::wrong_arg_count("method", 0, args.len(), expr.span);
                self.error(d);
            }
            self.len_calls.insert(expr.id, callee.autoderefs);
            return Ty::Prim(PrimTy::Usize);
        }
        if self.is_destructor(callee.def) {
            // `d.drop()`.
            self.explicit_drop_call(method.span);
            for a in args {
                self.check_expr(a, None);
            }
            return Ty::Error;
        }
        let mut sig = self.items.fn_sig(callee.def).clone();
        self.self_call(callee.def, expr.id, expr.span, true);
        // The arguments of the method's type (decision 83) are the receiver's own, a trait
        // method's is its `Self` (decision 84); a turbofish gives the method's.
        let parent = self.resolve.parent_generic_count(callee.def);
        let parent_args = if parent_args.len() == parent {
            parent_args
        } else {
            vec![Ty::Error; parent]
        };
        let count = sig.generics.len() - parent;
        let own_args: Vec<Ty> = match turbofish {
            Some(written) if written.args.len() == count => {
                written.args.iter().map(|t| self.lower_type(t)).collect()
            }
            written => {
                if let Some(written) = written {
                    self.wrong_method_generic_count(written, count, Some(sig.name_span), method);
                }
                (0..count)
                    .map(|_| self.infer.new_var(VarKind::General))
                    .collect()
            }
        };
        let mut generic_args = parent_args;
        generic_args.extend(own_args);
        if !generic_args.is_empty() {
            self.require_bounds(callee.def, &generic_args, method.span);
            self.generic_args
                .insert(expr.id, (generic_args.clone(), callee.def, method.span));
            sig.inputs = self.normalize_all(&sig.inputs_with(&generic_args), method.span);
            sig.output = self.normalize(&sig.output_with(&generic_args), method.span);
        }
        let params = &sig.inputs[1..];
        if params.len() != args.len() {
            let d = Self::wrong_arg_count("method", params.len(), args.len(), expr.span)
                .with_label(
                    sig.name_span,
                    format!("method `{}` defined here", method.name),
                );
            self.error(d);
        }
        let hints = self.expected_inputs(expected, &sig.output, params);
        self.check_args(args, params, hints.as_deref(), method.span);
        if self.unsized_self.is_some() {
            let declared = self.items.fn_sig(callee.def).clone();
            self.sized_use(
                callee.def,
                &generic_args,
                args.iter()
                    .map(|a| a.span)
                    .zip(declared.inputs.iter().skip(1).cloned()),
                method.span,
                Some((expr.span, sig.output.clone())),
            );
        }
        // No method returns `!`: the never type cannot be written in a signature.
        self.method_calls.insert(expr.id, callee);
        sig.output
    }

    /// Finds the method `name` for a receiver of type `recv_ty`, as rustc's probe does:
    /// the receiver is dereferenced step by step (`&&P`, `&P`, `P`), and at each step the
    /// step's type is tried by value, then as `&step`, then as `&mut step`, against the
    /// receiver type of each candidate: the inherent method of the innermost struct or
    /// enum first, then those of the bounds on a type parameter, then the methods named
    /// `name` of every trait in scope (decision 100) the candidate's `Self` implements,
    /// decision 84. Several traits at one step are E0342 (rustc's E0034). Returns the
    /// callee and the generic arguments of its block or trait: the receiver type's for an
    /// inherent method, `Self` for a trait's. Reports and returns `None` when nothing
    /// matches.
    #[allow(clippy::too_many_lines)]
    fn probe_method(
        &mut self,
        recv_ty: &Ty,
        name: &sabiko_ast::Ident,
    ) -> Option<(MethodCallee, Vec<Ty>)> {
        // Each autoderef step's type must be known (rustc's `structurally_resolve_type`).
        let mut step = self.structurally_resolve(recv_ty, name.span);
        while let Ty::Ref(_, inner) = step {
            step = self.structurally_resolve(&inner, name.span);
        }
        let mut steps = vec![self.infer.resolve(recv_ty)];
        while let Ty::Ref(_, inner) = steps.last().expect("one step").clone() {
            steps.push(*inner);
        }
        let base = steps.last().expect("one step").clone();
        // The methods of that name: of any trait for a type parameter's bounds, of the
        // traits in scope otherwise.
        let bound_methods: Vec<DefId> = self
            .resolve
            .trait_items_named(&name.name)
            .into_iter()
            .filter(|&m| {
                // A trait's constant of that name is no method (#205).
                self.resolve.def(m).kind == DefKind::Fn && self.items.fn_sig(m).self_kind.is_some()
            })
            .collect();
        let trait_methods: Vec<DefId> = bound_methods
            .iter()
            .copied()
            .filter(|&m| {
                let tr = self.resolve.def(m).parent.expect("a trait member");
                self.resolve.trait_in_scope(tr, self.in_prelude)
            })
            .collect();
        match base {
            Ty::Error => return None,
            Ty::Infer(v) if self.infer.kind(v) == VarKind::General => {
                if self.ambiguity_tainted() {
                    // A bound that failed may be what leaves it open.
                    self.infer.bind_error(&base);
                    return None;
                }
                self.error(
                    Diagnostic::error(
                        ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                        "type annotations needed",
                    )
                    .with_label(
                        name.span,
                        "the receiver's type must be known to call a method",
                    ),
                );
                // The local behind it is the same problem, not a new one.
                self.infer.bind_error(&Ty::Infer(v));
                return None;
            }
            _ => {}
        }
        let inherent = self.inherent_method(&base, &name.name);
        // An array's last step is its slice, reached by unsizing (rustc's probe does the
        // same), where the slice methods of the prelude's `impl<T> [T]` are inherent.
        let mut steps: Vec<(Ty, usize, bool)> = steps
            .into_iter()
            .enumerate()
            .map(|(autoderefs, step)| (step, autoderefs, false))
            .collect();
        if let Ty::Array(elem, _) = &base {
            steps.push((Ty::Slice(elem.clone()), steps.len() - 1, true));
        }
        for (step, autoderefs, unsize) in &steps {
            let (autoderefs, unsize) = (*autoderefs, *unsize);
            let inherent_here = if unsize {
                self.inherent_method(step, &name.name)
            } else {
                inherent.clone()
            };
            for autoref in [None, Some(Mutability::Not), Some(Mutability::Mut)] {
                let adjusted = match autoref {
                    None => step.clone(),
                    Some(m) => Ty::Ref(m, Box::new(step.clone())),
                };
                // A reference receiver taken by value is reborrowed, not copied or moved:
                // `&*r`, `&mut *m`.
                let callee = |def: DefId| match (autoref, step) {
                    (None, Ty::Ref(m, _)) => MethodCallee {
                        def,
                        autoderefs: autoderefs + 1,
                        autoref: Some(*m),
                        unsize,
                    },
                    _ => MethodCallee {
                        def,
                        autoderefs,
                        autoref,
                        unsize,
                    },
                };
                if let Some((def, self_ty, args)) = &inherent_here {
                    if *self_ty == adjusted {
                        return Some((callee(*def), args.clone()));
                    }
                }
                if unsize {
                    // Only the slice's inherent methods: a trait implemented for slices
                    // needs a block for an unsized type, which is not supported yet.
                    continue;
                }
                // A type parameter's bounds are inherent candidates in rustc's probe:
                // tried before the traits in scope at each step.
                let mut found = Vec::new();
                for &m in &bound_methods {
                    if let Some(self_ty) = self.method_self_ty(m, &adjusted) {
                        found.extend(self.bound_candidates(&[m], &self_ty));
                    }
                }
                if found.is_empty() {
                    for &m in &trait_methods {
                        let tr = self.resolve.def(m).parent.expect("a trait member");
                        let Some(self_ty) = self.method_self_ty(m, &adjusted) else {
                            continue;
                        };
                        let args = self.fresh_trait_args(tr);
                        if self.may_implement(&self_ty, tr, &args) {
                            let mut all = vec![self_ty];
                            all.extend(args);
                            found.push((m, all));
                        }
                    }
                }
                match found.as_slice() {
                    [] => {}
                    [(def, args)] => return Some((callee(*def), args.clone())),
                    many => {
                        let defs: Vec<DefId> = many.iter().map(|(d, _)| *d).collect();
                        let shown = self.ty_str(&many[0].1[0]);
                        self.ambiguous(name.span, &name.name, &defs, &shown);
                        return None;
                    }
                }
            }
        }
        self.method_not_found(recv_ty, &base, name, &trait_methods);
        None
    }

    /// The `Self` the trait method `m` has when called on a receiver of type `adjusted`:
    /// the type itself for `self`, the referent for `&self` (`&mut self`) when `adjusted`
    /// is such a reference; `None` when the receiver does not fit.
    fn method_self_ty(&self, m: DefId, adjusted: &Ty) -> Option<Ty> {
        match self.items.fn_sig(m).self_kind {
            Some(sabiko_ast::SelfKind::Ref { mutable }) => match adjusted {
                Ty::Ref(mm, inner) if *mm == Mutability::from_bool(mutable) => {
                    Some((**inner).clone())
                }
                _ => None,
            },
            _ => Some(adjusted.clone()),
        }
    }

    /// The inherent method `name` of `base` taking a receiver (`self`, `&self`, ...), with
    /// its receiver type and the generic arguments of its block: a struct's or enum's at
    /// the type's arguments, for a slice the prelude's `impl<T> [T]` at its element
    /// type (decision 93), for a primitive type the prelude's block for it (`impl i32`,
    /// decision 117).
    fn inherent_method(&self, base: &Ty, name: &str) -> Option<(DefId, Ty, Vec<Ty>)> {
        let (def, args) = match base {
            Ty::Adt(adt, base_args) => (self.resolve.assoc_fn(*adt, name)?, base_args.to_vec()),
            Ty::Slice(elem) => (self.resolve.slice_method(name)?, vec![(**elem).clone()]),
            Ty::Prim(prim) => (self.resolve.prim_method(*prim, name)?, Vec::new()),
            _ => return None,
        };
        let sig = self.items.fn_sig(def);
        sig.self_kind?;
        let parent = &sig.generics[..self.resolve.parent_generic_count(def)];
        Some((def, sig.inputs[0].subst(parent, &args), args))
    }

    /// Reports a method call nothing matched (E0319, rustc's E0599), with what may explain
    /// it: a field of that name, an associated function, a destructor, a trait that has
    /// the method but is not implemented or not a bound.
    fn method_not_found(
        &mut self,
        recv_ty: &Ty,
        base: &Ty,
        name: &sabiko_ast::Ident,
        trait_methods: &[DefId],
    ) {
        if let Ty::Adt(adt, _) = base {
            let adt = *adt;
            if name.name == "drop"
                && self.items.drop_impl(adt).is_some()
                && self.resolve.assoc_fn(adt, &name.name).is_none()
            {
                // `d.drop()`: the destructor of `impl Drop` is not callable.
                self.explicit_drop_call(name.span);
                return;
            }
            let label = if self.resolve.assoc_fn(adt, &name.name).is_some() {
                "this is an associated function, not a method"
            } else if self.items.adt(adt).field_index(&name.name).is_some() {
                "field, not a method"
            } else {
                "method not found"
            };
            self.unknown_method(recv_ty, name, Some(adt), label, trait_methods);
        } else {
            self.unknown_method(recv_ty, name, None, "method not found", trait_methods);
        }
    }

    /// Whether `def` is `Drop::drop` or an `impl Drop` block's `drop`, which no code may
    /// call (E0323).
    fn is_destructor(&self, def: DefId) -> bool {
        self.resolve.is_drop_fn(def) || self.resolve.is_lang_method(def, LangItem::Drop)
    }

    /// E0323: `d.drop()` or `D::drop(&mut d)` (rustc's E0040). Sabiko has no
    /// `std::mem::drop`; a value is dropped early by passing it to a by-value parameter.
    fn explicit_drop_call(&mut self, span: Span) {
        self.error(
            Diagnostic::error(
                ErrorCode::EXPLICIT_DROP_CALL,
                "explicit use of destructor method",
            )
            .with_label(span, "explicit destructor calls not allowed")
            .with_note("a value is dropped at the end of its scope; to drop it earlier, pass it by value to a function"),
        );
    }

    /// Whether `ty` is a type of the prelude the user's file has an `impl` block for that
    /// the orphan rule rejects.
    fn orphan_adt(&self, ty: &Ty) -> bool {
        matches!(ty, Ty::Adt(adt, _) if self.resolve.has_orphan_impl(*adt))
    }

    /// E0319: no method `name` for a receiver of type `recv_ty`.
    fn unknown_method(
        &mut self,
        recv_ty: &Ty,
        name: &sabiko_ast::Ident,
        adt: Option<DefId>,
        label: &str,
        trait_methods: &[DefId],
    ) {
        if adt.is_some_and(|a| self.resolve.has_orphan_impl(a)) {
            // The method may be one of the block the orphan rule rejected (E0211, E0214),
            // which was reported.
            return;
        }
        let shown = self.ty_str(recv_ty);
        if let Some(example) = self.ambiguous_numeric_receiver(recv_ty, &name.name) {
            // rustc's E0689: some integer or float type, or a trait, has the method, but
            // which type the receiver is has not been decided where it is called.
            self.error(
                Diagnostic::error(
                    ErrorCode::UNKNOWN_METHOD,
                    format!(
                        "can't call method `{}` on ambiguous numeric type `{shown}`",
                        name.name
                    ),
                )
                .with_label(name.span, "the receiver's type must be known here")
                .with_note(format!(
                    "specify a concrete type for the number, like `{example}`: as a suffix of the literal or as the type of the binding"
                )),
            );
            return;
        }
        let mut base = self.infer.resolve(recv_ty);
        while let Ty::Ref(_, inner) = base {
            base = *inner;
        }
        let what = match (self.shallow(recv_ty), adt, &base) {
            (Ty::Ref(..), _, _) => format!("reference `{shown}`"),
            (_, Some(adt), _) if self.items.adt(adt).is_enum() => format!("enum `{shown}`"),
            (_, Some(_), _) => format!("struct `{shown}`"),
            (_, None, Ty::Param(_)) => format!("type parameter `{shown}`"),
            _ => format!("type `{shown}`"),
        };
        let mut d = Diagnostic::error(
            ErrorCode::UNKNOWN_METHOD,
            format!("no method named `{}` found for {what}", name.name),
        )
        .with_label(name.span, label);
        if let Some(adt) = adt {
            let owner = self.items.adt(adt).name.clone();
            if self.resolve.assoc_fn(adt, &name.name).is_some() {
                d = d.with_note(format!(
                    "call it as an associated function: `{owner}::{}(..)`",
                    name.name
                ));
            }
        }
        if let Some(&m) = trait_methods.first() {
            let tr = self.resolve.def(m).parent.expect("a trait member");
            let trait_name = self.resolve.def(tr).name.clone();
            let base_shown = self.ty_str(&base);
            d = d.with_note(match base {
                Ty::Param(_) => format!(
                    "the trait `{trait_name}` defines an item `{}`: restrict type parameter `{base_shown}` with it, `{base_shown}: {trait_name}`",
                    name.name
                ),
                _ => format!(
                    "the trait `{trait_name}` defines an item `{}`, but `{base_shown}` does not implement it",
                    name.name
                ),
            });
        } else if adt.is_none() {
            d = d.with_note(
                "methods come from inherent `impl` blocks of structs and enums, from the prelude's `impl` blocks of built-in types, and from traits",
            );
        }
        self.error(d);
    }

    /// Whether a method `name` nothing matched was called on a number whose type is
    /// still open (`{integer}`, `{float}`, not a reference to one) while a primitive
    /// type's inherent block or any trait has an item of that name: what rustc reports
    /// as E0689 rather than as a missing method. `Some` of the type such a number
    /// defaults to then, to name in the advice.
    fn ambiguous_numeric_receiver(&mut self, recv_ty: &Ty, name: &str) -> Option<&'static str> {
        let Ty::Infer(v) = self.shallow(recv_ty) else {
            return None;
        };
        let example = match self.infer.kind(v) {
            VarKind::Int => "i32",
            VarKind::Float => "f64",
            VarKind::General => return None,
        };
        let known = PrimTy::ALL
            .iter()
            .any(|&p| self.resolve.prim_method(p, name).is_some())
            || !self.resolve.trait_items_named(name).is_empty();
        known.then_some(example)
    }

    fn wrong_arg_count(what: &str, expected: usize, found: usize, span: Span) -> Diagnostic {
        let plural = |n: usize, s: &str| {
            if n == 1 {
                s.to_owned()
            } else {
                format!("{s}s")
            }
        };
        Diagnostic::error(
            ErrorCode::WRONG_ARG_COUNT,
            format!(
                "this {what} takes {expected} {} but {found} {} supplied",
                plural(expected, "argument"),
                if found == 1 {
                    "argument was"
                } else {
                    "arguments were"
                }
            ),
        )
        .with_label(
            span,
            format!("expected {expected} {}", plural(expected, "argument")),
        )
    }

    /// `Print(x)` / `PrintLine(x)`: one argument of any printable type, or a reference to
    /// one (see [`collect::print_derefs`]); an unsuffixed literal takes its default later. Both
    /// return `()`.
    fn check_print_call(&mut self, builtin: Builtin, args: &[Expr], span: Span) -> Ty {
        if args.len() != 1 {
            let d = Self::wrong_arg_count("function", 1, args.len(), span);
            self.error(d);
        }
        for arg in args {
            let ty = self.check_expr(arg, None);
            // As at a call of rustc's `fn PrintLine<T: Display>(x: T)`: the argument's
            // parameter is a variable, so the pending obligations are selected before the
            // argument is coerced to it (decision 105).
            self.select_pending();
            let ty = self.infer.resolve(&ty);
            if !self.printability_known(&ty) {
                // rustc's `T: Display` obligation of the call: decided by a later use, a
                // pending obligation (`PrintLine(S.Map())`) or the never-type fallback,
                // and checked then.
                self.pending_prints.push((builtin, arg.span, ty));
                continue;
            }
            self.check_printable(builtin, arg.span, &ty);
        }
        Ty::Unit
    }

    /// Checks the `Print`/`PrintLine` arguments left after the never-type fallback.
    fn check_pending_prints(&mut self) {
        for (builtin, span, ty) in std::mem::take(&mut self.pending_prints) {
            let ty = self.infer.resolve_with_defaults(&ty);
            if self.printability_known(&ty) {
                self.check_printable(builtin, span, &ty);
            } else {
                self.unknown_print_argument(builtin, span, &ty);
            }
        }
    }

    /// E0313 for a `Print`/`PrintLine` argument whose type nothing decided (rustc's
    /// E0283 for `T: Display`), among the body's ambiguities.
    fn unknown_print_argument(&mut self, builtin: Builtin, span: Span, ty: &Ty) {
        let report = Diagnostic::error(
            ErrorCode::TYPE_ANNOTATIONS_NEEDED,
            "type annotations needed",
        )
        .with_label(
            span,
            format!(
                "cannot infer the type of this argument to `{}`",
                builtin.name()
            ),
        );
        self.ambiguities.push(Ambiguity {
            at: span,
            known_self: false,
            local: false,
            tys: vec![ty.clone()],
            report: Some(report),
        });
    }

    /// Whether the variable `v` is one of a diverging initialiser or element.
    fn is_diverging_var(&mut self, v: TyVid) -> bool {
        let vars = std::mem::take(&mut self.diverging_vars);
        let diverging = vars
            .iter()
            .any(|&d| self.infer.shallow_resolve(&Ty::Infer(d)) == Ty::Infer(v));
        self.diverging_vars = vars;
        diverging
    }

    /// Reports a `Print`/`PrintLine` argument of known type `ty` that cannot be printed.
    fn check_printable(&mut self, builtin: Builtin, span: Span, ty: &Ty) {
        // A reference prints what it points to (`&5`, `&&s`; rustc's `Display` for `&T`).
        let mut base = ty;
        while let (false, Ty::Ref(_, inner)) = (collect::is_printable(base), base) {
            base = inner;
        }
        // `&loop {}` prints like `loop {}` (rustc: `!: Display`); neither runs. A literal
        // variable takes its default later.
        if matches!(base, Ty::Infer(_) | Ty::Error)
            || base.is_uninhabited()
            || collect::is_printable(base)
        {
            return;
        }
        let s = self.ty_str(ty);
        self.error(
            Diagnostic::error(
                ErrorCode::TYPE_MISMATCH,
                format!("`{}` cannot print a value of type `{s}`", builtin.name()),
            )
            .with_label(span, format!("expected a printable value, found `{s}`"))
            .with_note("printable types are integers, floats, `bool`, `char` and `&str`, and references to them"),
        );
    }

    /// Whether it is known whether a value of type `ty` (resolved) prints:
    /// behind its references, it is not a general inference variable (a literal's
    /// variable prints, and a tuple or array never does, whatever its elements: rustc's
    /// "`(_, i32)` doesn't implement `Display`").
    fn printability_known(&mut self, ty: &Ty) -> bool {
        match ty {
            Ty::Infer(v) => self.infer.kind(*v) != VarKind::General,
            Ty::Ref(_, inner) => self.printability_known(inner),
            _ => true,
        }
    }

    fn check_field(
        &mut self,
        expr: &Expr,
        base_span: Span,
        base_ty: &Ty,
        name: &str,
        name_span: Span,
    ) -> Ty {
        let mut ty = self.structurally_resolve(base_ty, base_span);
        let mut autoderefs = 0;
        while let Ty::Ref(_, inner) = ty {
            ty = self.structurally_resolve(&inner, base_span);
            autoderefs += 1;
        }
        match ty {
            Ty::Adt(d, args) => {
                let adt = self.items.adt(d);
                if let Some(index) = adt.field_index(name) {
                    self.field_accesses
                        .insert(expr.id, FieldAccess { index, autoderefs });
                    return adt.field_ty(&adt.fields[index].ty, &args);
                }
                let available: Vec<String> =
                    adt.fields.iter().map(|f| format!("`{}`", f.name)).collect();
                // The type as written, references included (`&P`), as rustc reports it.
                let shown = self.ty_str(base_ty);
                if self.takes_self(self.resolve.assoc_fn(d, name)) {
                    self.method_as_field(name, name_span, &shown, "(..)");
                    return Ty::Error;
                }
                let mut d = Diagnostic::error(
                    ErrorCode::UNKNOWN_FIELD,
                    format!("no field `{name}` on type `{shown}`"),
                )
                .with_label(name_span, "unknown field");
                if !available.is_empty() {
                    d = d.with_note(format!("available fields are: {}", available.join(", ")));
                }
                self.error(d);
                Ty::Error
            }
            Ty::Tuple(elems) => {
                // Only a plain decimal index names an element: `t.01` and `t.0x1` do not.
                let index = name
                    .parse::<usize>()
                    .ok()
                    .filter(|i| i.to_string() == name && *i < elems.len());
                if let Some(index) = index {
                    self.field_accesses
                        .insert(expr.id, FieldAccess { index, autoderefs });
                    return elems[index].clone();
                }
                let s = self.ty_str(base_ty);
                let n = elems.len();
                self.error(
                    Diagnostic::error(
                        ErrorCode::UNKNOWN_FIELD,
                        format!("no field `{name}` on type `{s}`"),
                    )
                    .with_label(name_span, "unknown field")
                    .with_note(format!(
                        "the tuple has {}, `.0` to `.{}`",
                        elements(n),
                        n - 1
                    )),
                );
                Ty::Error
            }
            Ty::Error => Ty::Error,
            Ty::Array(..) | Ty::Slice(_) if name == "len" => {
                let shown = self.ty_str(base_ty);
                self.method_as_field(name, name_span, &shown, "()");
                Ty::Error
            }
            // A method of the prelude's block for the primitive type (`x.pow`, decision
            // 117), as for a struct's: rustc's E0615, with the type as written.
            Ty::Prim(prim) if self.takes_self(self.resolve.prim_method(prim, name)) => {
                let shown = self.ty_str(base_ty);
                self.method_as_field(name, name_span, &shown, "(..)");
                Ty::Error
            }
            // `!` has no fields (rustc's E0609); `loop {}.Y` must not reach MIR building
            // without a recorded field access.
            _ => {
                let s = self.ty_str(base_ty);
                self.error(
                    Diagnostic::error(
                        ErrorCode::UNKNOWN_FIELD,
                        format!("no field `{name}` on type `{s}`"),
                    )
                    .with_label(name_span, "unknown field"),
                );
                Ty::Error
            }
        }
    }

    /// Whether the inherent function found for a name, if any, is a method.
    fn takes_self(&self, func: Option<DefId>) -> bool {
        func.is_some_and(|m| self.items.fn_sig(m).self_kind.is_some())
    }

    /// E0320 (rustc's E0615): `name`, read as a field of a value of the type shown as
    /// `shown`, is a method of the type; `args` is how the advice writes its call.
    fn method_as_field(&mut self, name: &str, name_span: Span, shown: &str, args: &str) {
        self.error(
            Diagnostic::error(
                ErrorCode::METHOD_AS_FIELD,
                format!("attempted to take value of method `{name}` on type `{shown}`"),
            )
            .with_label(name_span, "method, not a field")
            .with_note(format!(
                "use parentheses to call the method: `{name}{args}`"
            )),
        );
    }

    fn check_if(
        &mut self,
        expr: &Expr,
        cond: &Expr,
        then: &Block,
        els: Option<&Expr>,
        expected: Option<&Ty>,
    ) -> Ty {
        let span = expr.span;
        self.check_expr(cond, Some(&Ty::BOOL));
        let cond_diverges = self.diverges;
        let Some(els) = els else {
            let needs_value = expected
                .map(|e| self.shallow(e))
                .is_some_and(|e| !matches!(e, Ty::Unit | Ty::Error | Ty::Infer(_)));
            if needs_value {
                // Check the branch against what the `if` must produce, so the real
                // problem (no `else`) is the only one reported.
                self.check_block(then, expected);
                let e = self.ty_str(expected.expect("checked above"));
                self.error(
                    Diagnostic::error(
                        ErrorCode::TYPE_MISMATCH,
                        "`if` may be missing an `else` clause",
                    )
                    .with_label(span, format!("expected `{e}`, found `()`"))
                    .with_note("`if` expressions without `else` evaluate to `()`"),
                );
            } else {
                self.check_block(then, Some(&Ty::Unit));
            }
            self.diverges = cond_diverges;
            return Ty::Unit;
        };
        let adjusted = self.expectation_for_branches(expected);
        let ty = self.check_branches(then, els, adjusted.as_ref(), cond_diverges, span);
        if let (Some(var), None) = (expected, &adjusted) {
            // The expectation was a variable, which the branches were not checked against
            // (see `expectation_for_branches`): the `if` as a whole is coerced to it.
            self.coerce_expr(expr, &ty, var, true);
        }
        ty
    }

    /// The branches of `if cond { then } else { els }`, checked against `expected`.
    fn check_branches(
        &mut self,
        then: &Block,
        els: &Expr,
        expected: Option<&Ty>,
        cond_diverges: bool,
        span: Span,
    ) -> Ty {
        let then_ty = self.check_block(then, expected);
        let then_diverges = self.diverges;
        self.diverges = cond_diverges;
        let els_ty = self.check_expr(els, expected);
        let els_diverges = self.diverges;
        self.diverges = cond_diverges || (then_diverges && els_diverges);
        if expected.is_some() {
            // Both branches were already coerced to the expectation.
            return match (self.shallow(&then_ty), self.shallow(&els_ty)) {
                (Ty::Never, e) => e,
                (t, _) => t,
            };
        }
        let mut many = CoerceMany::new(self.infer.new_var(VarKind::General));
        // The first site is coerced to a fresh variable, which cannot fail.
        let _ = self.coerce_site(&mut many, then.id, &then_ty);
        if let Err(merged) = self.coerce_site(&mut many, strip_parens(els).id, &els_ty) {
            let (t, e) = (self.ty_str(&merged), self.ty_str(&els_ty));
            self.error(
                Diagnostic::error(
                    ErrorCode::TYPE_MISMATCH,
                    "`if` and `else` have incompatible types",
                )
                .with_label(els.span, format!("expected `{t}`, found `{e}`"))
                .with_label(span, "`if` and `else` have incompatible types"),
            );
            return Ty::Error;
        }
        many.merged.unwrap_or(Ty::Never)
    }

    fn check_break(&mut self, value: Option<&Expr>, span: Span) {
        let Some(depth) = self.loops.len().checked_sub(1) else {
            if let Some(v) = value {
                self.check_expr(v, None);
            }
            self.error(
                Diagnostic::error(ErrorCode::BREAK_OUTSIDE_LOOP, "`break` outside of a loop")
                    .with_label(span, "cannot `break` outside of a loop"),
            );
            return;
        };
        if !self.loops[depth].is_loop {
            if let Some(v) = value {
                self.check_expr(v, None);
                self.error(
                    Diagnostic::error(
                        ErrorCode::BREAK_WITH_VALUE_OUTSIDE_LOOP,
                        "can only break with a value inside `loop`",
                    )
                    .with_label(span, "can only break with a value inside `loop`")
                    .with_note("`while` loops evaluate to `()`; use `loop` with `break value`"),
                );
            }
            self.loops[depth].has_break = true;
            return;
        }
        self.loops[depth].has_break = true;
        let target = self.loops[depth].values.target.clone();
        let found = match value {
            Some(v) => self.check_site(v, &target),
            None => Ty::Unit,
        };
        // Taken only now: the value may itself `break` the loop.
        let fresh = CoerceMany::new(target);
        let mut values = std::mem::replace(&mut self.loops[depth].values, fresh);
        if let Some(v) = value {
            self.merge_site(&mut values, v, &found);
        } else {
            let merged = values.merged_ty().clone();
            self.coerce(span, &found, &merged);
            values.merged = Some(merged);
        }
        self.loops[depth].values = values;
    }

    fn check_struct_literal(
        &mut self,
        expr: &Expr,
        fields: &[sabiko_ast::FieldInit],
        expected: Option<&Ty>,
    ) -> Ty {
        let ExprKind::Struct { path, .. } = &expr.kind else {
            unreachable!()
        };
        let Res::Def(def) = self.resolve.res(expr.id) else {
            for f in fields {
                self.check_expr(&f.value, None);
            }
            return Ty::Error;
        };
        let (def, adt) = if self.resolve.def(def).kind == DefKind::Variant {
            // `E::V { .. }`: the variant's fields; the value is an `E`.
            let (enum_def, index) = self.variant_of(def);
            self.variant_exprs.insert(expr.id, (enum_def, index));
            let e = self.items.adt(enum_def);
            let v = e.variant(index);
            let adt = collect::AdtDef {
                name: e.name.clone(),
                generics: e.generics.clone(),
                fields: v.fields.clone(),
                is_unit: false,
                derives: DeriveSet::default(),
                span: v.span,
                variants: None,
            };
            (enum_def, adt)
        } else {
            (def, self.items.adt(def).clone())
        };
        let generic = self.adt_args(def, path);
        self.unify_with_expected_adt(&Ty::Adt(def, generic.clone().into()), expected);
        self.sized_literal(def, &generic, &adt, fields, path.span);
        let mut adt = adt;
        adt.fields = self.instance_fields(def, &adt.fields, &generic);
        let mut seen: Vec<Option<Span>> = vec![None; adt.fields.len()];
        for f in fields {
            if let Some(i) = adt.field_index(&f.name.name) {
                if let Some(prev) = seen[i] {
                    self.error(
                        Diagnostic::error(
                            ErrorCode::DUPLICATE_FIELD_INIT,
                            format!("field `{}` specified more than once", f.name.name),
                        )
                        .with_label(f.name.span, "used more than once")
                        .with_label(prev, "first use of the field"),
                    );
                }
                seen[i] = Some(f.name.span);
                let ty = adt.fields[i].ty.clone();
                self.check_expr(&f.value, Some(&ty));
            } else {
                self.check_expr(&f.value, None);
                let mut d = Diagnostic::error(
                    ErrorCode::UNKNOWN_FIELD,
                    format!("struct `{}` has no field named `{}`", adt.name, f.name.name),
                )
                .with_label(
                    f.name.span,
                    format!("`{}` does not have this field", adt.name),
                );
                if !adt.fields.is_empty() {
                    let available: Vec<String> =
                        adt.fields.iter().map(|f| format!("`{}`", f.name)).collect();
                    d = d.with_note(format!("available fields are: {}", available.join(", ")));
                }
                self.error(d);
            }
        }
        let missing: Vec<String> = adt
            .fields
            .iter()
            .zip(&seen)
            .filter(|(_, s)| s.is_none())
            .map(|(f, _)| format!("`{}`", f.name))
            .collect();
        if !missing.is_empty() {
            let list = match missing.len() {
                1 => missing[0].clone(),
                _ => format!(
                    "{} and {}",
                    missing[..missing.len() - 1].join(", "),
                    missing[missing.len() - 1]
                ),
            };
            self.error(
                Diagnostic::error(
                    ErrorCode::MISSING_FIELDS,
                    format!(
                        "missing {} {list} in initializer of `{}`",
                        if missing.len() == 1 {
                            "field"
                        } else {
                            "fields"
                        },
                        adt.name
                    ),
                )
                .with_label(path.span, format!("missing {list}")),
            );
        }
        Ty::Adt(def, generic.into())
    }

    // ----- finalisation -----

    /// rustc's E0282 for a value no local holds (`let _ = [];`, `(_, _) = (x, [])`, #78):
    /// the innermost expression whose type is still unknown is reported, and every unknown
    /// variable becomes an error, as the expressions around it are the same problem. Only
    /// in a body without other errors, whose unknown types may be their consequence.
    fn report_unknown_exprs(&mut self) {
        if self.sink.error_count() > self.errors_before {
            return;
        }
        let mut unknown: Vec<(Span, Ty)> = Vec::new();
        for (id, ty) in &self.expr_types {
            if self.infer.resolve_with_defaults(ty).has_infer() {
                unknown.push((self.expr_spans[id], ty.clone()));
            }
        }
        // Innermost first: a sub-expression's span is no longer than its parent's.
        unknown.sort_by_key(|(span, _)| (span.end - span.start, span.start));
        // Like rustc, one report per body: the others are made errors silently.
        let mut reported = false;
        for (span, ty) in unknown {
            let t = self.infer.resolve_with_defaults(&ty);
            if t.has_infer() && !std::mem::replace(&mut reported, true) {
                self.error(
                    Diagnostic::error(
                        ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                        "type annotations needed",
                    )
                    .with_label(span, "cannot infer the type of this expression"),
                );
            }
            self.infer.bind_error(&t);
        }
    }

    /// The expressions' final types, after reporting those still unknown.
    fn resolve_expr_types(&mut self) -> HashMap<NodeId, Ty> {
        self.report_unknown_exprs();
        let mut expr_types = HashMap::default();
        for (id, ty) in std::mem::take(&mut self.expr_types) {
            let mut t = self.infer.resolve_with_defaults(&ty);
            // Anything still unknown was reported (with a local, or above).
            if t.has_infer() {
                t = Ty::Error;
            }
            expr_types.insert(id, t);
        }
        expr_types
    }

    /// The generic arguments of the uses of generic items that inference left unknown,
    /// among the body's ambiguities: E0313 (rustc's E0282) at the use. A trait's
    /// parameter (`T` of `S.Mk()` for `trait Tr<T>`) with `Self` known is rustc's E0283
    /// for `S: Tr<_>`.
    fn collect_unknown_generic_args(&mut self) {
        let mut uses: Vec<GenericUse> = self.generic_args.values().cloned().collect();
        uses.sort_by_key(|(_, _, span)| (span.start, span.end));
        for (args, def, span) in uses {
            let trait_params = self.items.trait_of_member(def).map(|tr| {
                let n = 1 + self.items.trait_param_count(tr);
                (tr, n.min(args.len()))
            });
            // The trait's parameters of a known `Self` are one obligation (`S: Tr2<_,
            // _>`), reported once.
            let mut trait_obligation: Option<Ambiguity> = None;
            for (i, arg) in args.iter().enumerate() {
                let t = self.infer.resolve_with_defaults(arg);
                if !t.has_infer() {
                    continue;
                }
                if let Some(a) = trait_obligation.as_mut() {
                    if trait_params.is_some_and(|(_, n)| (1..n).contains(&i)) {
                        a.tys.push(t);
                        continue;
                    }
                }
                let conflicting = trait_params
                    .is_some_and(|(tr, n)| self.involves_reported_impl(&args[0], tr, &args[1..n]));
                let known_self = trait_params
                    .is_some_and(|(_, n)| (1..n).contains(&i) && !self.is_open(&args[0]));
                let report = (!conflicting).then(|| {
                    let param = self.resolve.generics(def)[i];
                    let param_name = self.resolve.def(param).name.clone();
                    let fn_name = self.resolve.def(def).name.clone();
                    // A trait's parameter (`T` of `trait Scale<T>`) is declared on the
                    // trait, as rustc says.
                    let on_trait = self
                        .resolve
                        .def(param)
                        .parent
                        .filter(|&p| self.resolve.def(p).kind == DefKind::Trait);
                    let (label, note) = match on_trait {
                        Some(tr) => {
                            let trait_name = self.resolve.def(tr).name.clone();
                            (
                                format!("cannot infer type for type parameter `{param_name}` declared on the trait `{trait_name}`"),
                                "several `impl` blocks of the trait could apply: give the type an annotation".to_owned(),
                            )
                        }
                        None => (
                            format!("cannot infer type of the type parameter `{param_name}` declared on the function `{fn_name}`"),
                            format!("specify it with a turbofish: `{fn_name}::<..>`"),
                        ),
                    };
                    Diagnostic::error(ErrorCode::TYPE_ANNOTATIONS_NEEDED, "type annotations needed")
                        .with_label(span, label)
                        .with_note(note)
                });
                let a = Ambiguity {
                    at: span,
                    known_self,
                    local: false,
                    tys: vec![t],
                    report,
                };
                if known_self {
                    trait_obligation = Some(a);
                } else {
                    self.ambiguities.push(a);
                }
            }
            self.ambiguities.extend(trait_obligation);
        }
    }

    /// The generic arguments of every use of a generic item, resolved, after the unknown
    /// ones were reported ([`Self::collect_unknown_generic_args`]).
    fn resolve_generic_args(&mut self) -> HashMap<NodeId, Vec<Ty>> {
        let mut uses: Vec<(NodeId, GenericUse)> =
            std::mem::take(&mut self.generic_args).into_iter().collect();
        uses.sort_by_key(|(_, (_, _, span))| (span.start, span.end));
        let mut out = HashMap::default();
        for (id, (args, def, span)) in uses {
            let mut resolved = Vec::new();
            for (i, arg) in args.iter().enumerate() {
                let mut t = self.infer.resolve_with_defaults(arg);
                if t.has_infer() {
                    // Reported as an ambiguity, or the same problem as one.
                    self.infer.bind_error(&t);
                    t = Ty::Error;
                }
                // Every type parameter but a trait's `Self` and the `Rhs` of a comparison
                // is `Sized` (rustc's E0277).
                let param = self.resolve.generics(def)[i];
                if crate::traits::is_unsized(&t) && !self.resolve.may_be_unsized(param) {
                    let param_name = self.resolve.def(param).name.clone();
                    let shown = self.ty_str(&t);
                    self.error(
                        Diagnostic::error(
                            ErrorCode::UNSIZED_TYPE,
                            format!("the size for values of type `{shown}` cannot be known at compilation time"),
                        )
                        .with_label(span, "doesn't have a size known at compile-time")
                        .with_note(format!("the type parameter `{param_name}` stands for sized types only; pass a reference instead")),
                    );
                    t = Ty::Error;
                }
                resolved.push(t);
            }
            out.insert(id, resolved);
        }
        out
    }

    /// Reports the obligations that fail whatever inference may still decide, and drops
    /// those that hold: rustc reports a failed obligation when it selects, so the error
    /// taints the body before its fallback.
    fn check_decided_obligations(&mut self) {
        let mut open = Vec::new();
        for ob in std::mem::take(&mut self.obligations) {
            let goal = self.resolved_goal(&ob);
            match self.judge(&goal, ob.depth) {
                Solution::Yes if ob.projection.is_none() => {}
                Solution::Yes if !self.report_endless(&ob, &goal) => open.push(ob),
                Solution::Yes => {}
                Solution::Ambiguous => open.push(ob),
                failed => {
                    self.report_failed(ob, &goal, failed);
                }
            }
        }
        self.obligations = open;
    }

    /// Judges the bounds the body's uses require (E0341, rustc's E0277; E0351 for the
    /// error conversion of `?`), once inference is done. One whose types inference left
    /// open is among the body's ambiguities ([`Self::report_ambiguities`]).
    fn check_obligations(&mut self) {
        for ob in std::mem::take(&mut self.obligations) {
            let goal = self.resolved_goal(&ob);
            match self.judge(&goal, ob.depth) {
                Solution::Yes if ob.projection.is_none() => {}
                Solution::Yes if self.report_endless(&ob, &goal) => {}
                // An associated type nothing decided is as open as its trait reference.
                Solution::Yes | Solution::Ambiguous => self.ambiguous_obligation(&ob, goal),
                failed => {
                    self.report_failed(ob, &goal, failed);
                }
            }
        }
        self.live.clear();
        self.watch.clear();
        self.stalled.clear();
        self.stall_cursor = self.infer.changes_len();
        self.check_confirmed();
    }

    /// Reports the associated type of `ob`, whose trait reference `goal` holds, when the
    /// type it stands for is never reached or too large (E0353, rustc's E0275); `false`
    /// for one inference has not decided.
    fn report_endless(&mut self, ob: &Obligation, goal: &Goal) -> bool {
        let Some((item, out)) = &ob.projection else {
            return false;
        };
        let mut args = vec![goal.ty.clone()];
        args.extend(goal.args.iter().cloned());
        let whole = Ty::Assoc(Box::new((*item, args.clone())));
        if self.items.normalize_at(&whole, &self.env, ob.depth) != Err(Stuck::Overflow) {
            return false;
        }
        self.infer.bind_error(out);
        if self.judged.insert((goal.clone(), ob.span)) {
            let d = endless_error(self.resolve, *item, args, ob.span);
            self.error(d);
        }
        true
    }

    /// Judges once more the uses' bounds that selection confirmed ([`Self::confirm`]) and
    /// whose nested obligations all held: only a proof that leads back to itself fails
    /// here, an overflow (E0353, as rustc's E0275 for a cycle).
    fn check_confirmed(&mut self) {
        for ob in std::mem::take(&mut self.confirmed) {
            if self.unproved_roots.contains(&ob.root) {
                continue;
            }
            let goal = self.resolved_goal(&ob);
            match self.judge(&goal, 0) {
                Solution::Yes | Solution::Ambiguous => {}
                failed => {
                    self.report_failed(ob, &goal, failed);
                }
            }
        }
    }

    /// The trait reference of `ob`, as inference has decided it.
    fn resolved_goal(&mut self, ob: &Obligation) -> Goal {
        self.resolve_goal(&ob.ty, ob.trait_, &ob.args)
    }

    /// `ty: trait_<args>`, as inference has decided its types.
    fn resolve_goal(&mut self, ty: &Ty, trait_: DefId, args: &[Ty]) -> Goal {
        Goal {
            ty: self.infer.resolve(ty),
            trait_,
            args: args.iter().map(|a| self.infer.resolve(a)).collect(),
        }
    }

    /// Whether `goal` (resolved) holds, `depth` confirmations below the bound it proves:
    /// one with inference variables that nothing could prove whatever they become fails
    /// (rustc's selection without a candidate).
    fn judge(&mut self, goal: &Goal, depth: usize) -> Solution {
        let Goal { ty, trait_, args } = goal;
        if ty.has_infer() || args.iter().any(Ty::has_infer) {
            return self.evaluate(|e| e.hold(std::slice::from_ref(goal), depth));
        }
        self.items
            .implements_at(ty, *trait_, args, &self.env, depth)
    }

    /// Records the obligation `ob`, `goal` as inference left it, as an ambiguity.
    fn ambiguous_obligation(&mut self, ob: &Obligation, goal: Goal) {
        self.unproved_roots.insert(ob.root);
        if let Some((_, out)) = &ob.projection {
            self.infer.bind_error(out);
        }
        if !self.judged.insert((goal.clone(), ob.span)) {
            return;
        }
        let Goal { ty, trait_, args } = goal;
        // As rustc: an ambiguity that a block reported as overlapping or overflowing
        // (E0353, E0215) causes is not reported again.
        let caused = self.involves_reported_impl(&ty, trait_, &args);
        let try_root = matches!((ob.cause, &ob.required_for), (Cause::Try { .. }, None));
        let report = Diagnostic::error(
            ErrorCode::TYPE_ANNOTATIONS_NEEDED,
            "type annotations needed",
        );
        let report = if let (Cause::Try { operand }, true) = (ob.cause, try_root) {
            // An unknown error type (`Ok(1)?`), as rustc reports it (E0282).
            report.with_label(operand, "cannot infer the error type of this `Result`")
        } else {
            let shown = self.ty_str(&ty);
            let trait_name = trait_ref_str(self.resolve, trait_, &args);
            report
                .with_label(ob.span, "cannot infer type")
                .with_note(format!("cannot satisfy `{shown}: {trait_name}`"))
        };
        let known_self = !caused && !try_root && !self.is_open(&ty);
        self.ambiguities.push(Ambiguity {
            at: ob.span,
            known_self,
            local: false,
            tys: std::iter::once(ty).chain(args).collect(),
            report: (!caused).then_some(report),
        });
    }

    /// Reports the obligation `ob`, `goal` as inference has decided it, which does not hold
    /// (`solution`). Where one impl could prove it, the errors are those of that impl's
    /// bounds that fail, required for it (rustc's confirmation of the one candidate and
    /// its nested obligations), recursively; the root cause (`?`, a repeat or a bound)
    /// stays. `false` when it adds no error and none explains it: a proof that led back to
    /// one being reported, or one too many to look at.
    fn report_failed(&mut self, mut ob: Obligation, goal: &Goal, solution: Solution) -> bool {
        self.unproved_roots.insert(ob.root);
        if let Some((_, out)) = ob.projection.take() {
            self.infer.bind_error(&out);
        }
        let key = (goal.clone(), ob.span);
        if !self.judged.insert(key.clone()) {
            return !self.reporting.contains(&key);
        }
        let failed_at = self.failed_at.entry(ob.span).or_default();
        *failed_at += 1;
        if *failed_at > MAX_FAILED && ob.required_for.is_some() {
            return self.unsatisfied.contains_key(&ob.span);
        }
        let Goal { ty, trait_, args } = goal;
        if solution == Solution::Overflow {
            // An overflow that a reported block causes is not reported again.
            if !self.involves_reported_impl(ty, *trait_, args)
                && self.overflowed_roots.insert(ob.root)
            {
                let shown = self.ty_str(ty);
                let trait_name = trait_ref_str(self.resolve, *trait_, args);
                self.error(overflow_error(ob.span, &shown, &trait_name));
            }
            return true;
        }
        // Reported already: what gave a type of it as the error type, a dropped bound of
        // this function (E0107), which may be the missing one, or a block the orphan rule
        // rejected (E0214), whose bound it may be.
        if self.incomplete_bounds
            || self.orphan_adt(ty)
            || ty.references_error()
            || args.iter().any(Ty::references_error)
        {
            return true;
        }
        // Below an associated type that stands for no type, each block asks for one of that
        // one again, without an end.
        let nested = if self.names_no_type(goal) {
            None
        } else {
            self.items.nested_goals(ty, *trait_, args, &self.env)
        };
        let (mut failed, mut nameless) = (Vec::new(), Vec::new());
        for goal in nested
            .into_iter()
            .flatten()
            .filter(|n| !goal.outgrown_by(n))
        {
            match self.judge(&goal, ob.depth + 1) {
                s @ (Solution::No | Solution::Overflow) if self.names_no_type(&goal) => {
                    nameless.push((goal, s));
                }
                s @ (Solution::No | Solution::Overflow) => failed.push((goal, s)),
                Solution::Yes | Solution::Ambiguous => {}
            }
        }
        if failed.is_empty() {
            failed = nameless;
        }
        let mut reported = false;
        let mut nested = ob.clone();
        nested.depth += 1;
        nested.required_for = Some(Rc::new(goal.clone()));
        self.reporting.push(key);
        for (goal, solution) in failed {
            nested.trait_ = goal.trait_;
            reported |= self.report_failed(nested.clone(), &goal, solution);
        }
        self.reporting.pop();
        if !reported && !self.repeats_unsatisfied(ob.span, goal) {
            self.unsatisfied(&ob, goal);
        }
        true
    }

    /// Whether an associated type in `goal` stands for no type, as its trait reference fails.
    fn names_no_type(&self, goal: &Goal) -> bool {
        std::iter::once(&goal.ty)
            .chain(&goal.args)
            .any(|t| self.items.normalize(t, &self.env).is_err())
    }

    /// Whether a bound reported at `span` as not satisfied could be `goal`, which is not
    /// reported then, as in rustc: `W<{float}>: Clone` says nothing beside `W<f32>: Clone`
    /// for `(W { V: 1.5 }, W { V: 1f32 })`. Records `goal` when none is.
    fn repeats_unsatisfied(&mut self, span: Span, goal: &Goal) -> bool {
        let reported = self.unsatisfied.entry(span).or_default();
        let repeats = reported.iter().any(|r| {
            r.trait_ == goal.trait_
                && self.infer.probe(|infer| {
                    std::iter::once((&r.ty, &goal.ty))
                        .chain(r.args.iter().zip(&goal.args))
                        .all(|(a, b)| infer.unify(a, b).is_ok())
                })
        });
        if !repeats {
            reported.push(goal.clone());
        }
        repeats
    }

    /// Whether `tr` is the prelude's `From` or `Into`.
    fn is_convert_trait(&self, tr: DefId) -> bool {
        self.resolve.core_item(CoreItem::From) == Some(tr)
            || (self.resolve.is_prelude(tr) && self.resolve.def(tr).name == "Into")
    }

    /// Whether `tr` is `PartialEq`, `Eq`, `PartialOrd` or `Ord`.
    fn is_comparison_trait(&self, tr: DefId) -> bool {
        self.items
            .builtin_trait(tr)
            .is_some_and(BuiltinTrait::is_comparison)
    }

    /// Reports the obligation `ob`, `goal` as inference has decided it, as not satisfied.
    fn unsatisfied(&mut self, ob: &Obligation, goal: &Goal) {
        let Goal { ty, trait_, args } = goal;
        let trait_name = self.items.trait_ref_for(self.resolve, ty, *trait_, args);
        let shown = self.ty_str(ty);
        if let Cause::Try { operand } = ob.cause {
            // The root `To: From<E>`, whose error type the operand's label shows; a
            // nested bound that fails is named in the message, as rustc does.
            let (message, from) = match (&ob.required_for, self.try_roots.get(&ob.span)) {
                (Some(required_for), Some(root)) => {
                    let root = root.clone();
                    let root = self.infer.resolve(&root);
                    let root = self.ty_str(&root);
                    (
                        format!("`?` couldn't convert the error: `{shown}: {trait_name}` is not satisfied"),
                        (root, Some(self.required_for_str(required_for))),
                    )
                }
                _ => (
                    format!("`?` couldn't convert the error to `{shown}`"),
                    (
                        args.first().map_or_else(String::new, |a| self.ty_str(a)),
                        None,
                    ),
                ),
            };
            let (from, required_for) = from;
            let mut d = Diagnostic::error(ErrorCode::TRY_ERROR_CONVERSION, message)
                .with_label(
                    ob.span,
                    format!("the trait `{trait_name}` is not implemented for `{shown}`"),
                )
                .with_label(
                    operand,
                    format!("this can't be annotated with `?` because it has type `Result<_, {from}>`"),
                )
                .with_note("the question mark operation (`?`) implicitly performs a conversion on the error value using the `From` trait");
            if let Some(required_for) = required_for {
                d = d.with_note(format!("required for {required_for}"));
            }
            self.error(d);
            return;
        }
        let repeat = matches!(ob.cause, Cause::Repeat);
        let mut d = unsatisfied_error(ob.span, &shown, &trait_name);
        if repeat {
            d.code = ErrorCode::REPEAT_NEEDS_COPY;
        }
        let prelude = self.resolve.is_prelude(ob.trait_);
        if repeat {
            d = d.with_note("the operand of a repeat expression `[x; N]` with `N` other than 0 or 1 is copied, so it must be `Copy` (or name a `const` item)");
        } else if let (Ty::Param(_), false) = (ty, prelude) {
            d = d.with_note(format!(
                "consider restricting type parameter `{shown}`: `{shown}: {trait_name}`"
            ));
        } else if let (Ty::Param(_), Some(_)) = (ty, self.resolve.core_item_of(ob.trait_)) {
            d = d.with_note(format!(
                "consider restricting type parameter `{shown}`: `{shown}: {trait_name}`"
            ));
        } else if let Ty::Param(_) = ty {
            // The prelude's private traits are its own (Rust's `std::fmt::Debug` is
            // outside its prelude), and a path cannot name one yet.
            d = d.with_note(format!(
                "a bound cannot name `{}` yet: it is not in the prelude, and paths to other modules arrive with Phase 9",
                self.resolve.def(ob.trait_).name
            ));
        } else if self.is_comparison_trait(ob.trait_) {
            // `core` has every impl for the language's types (decision 126).
            let to_implement = match ty {
                Ty::Adt(adt, _) if !self.resolve.is_prelude(*adt) => true,
                Ty::Adt(..) => false,
                _ => args
                    .iter()
                    .any(|a| matches!(a, Ty::Adt(adt, _) if !self.resolve.is_prelude(*adt))),
            };
            if to_implement {
                let block = if args.iter().any(Ty::has_infer) {
                    format!("implement it for `{shown}`")
                } else {
                    format!("write `impl {trait_name} for {shown}`")
                };
                d = d.with_note(format!(
                    "{block}: deriving the comparison traits is not supported yet (#117)"
                ));
            } else if let Ty::Adt(adt, _) = ty {
                d = d.with_note(format!(
                    "`{}` does not implement the comparison traits yet (#117)",
                    self.resolve.def(*adt).name
                ));
            }
        } else if prelude && !self.is_convert_trait(ob.trait_) {
            // rustc's standard library implements its traits for more types than
            // Sabiko's `core` prelude does so far (decision 90); `From` and `Into` have
            // every impl of std that Sabiko's types allow (decision 95).
            d = d.with_note(format!(
                "Sabiko's `core` library implements `{}` only for some types so far (see `library/core`)",
                self.resolve.def(ob.trait_).name
            ));
        }
        if let Some(required_for) = &ob.required_for {
            d = d.with_note(format!(
                "required for {}",
                self.required_for_str(required_for)
            ));
        }
        self.error(d);
    }

    /// What an obligation is required for, as inference has decided it by now: "`u8` to
    /// implement `Into<i8>`".
    fn required_for_str(&mut self, r: &Goal) -> String {
        let Goal { ty, args, .. } = self.resolve_goal(&r.ty, r.trait_, &r.args);
        format!(
            "`{}` to implement `{}`",
            self.ty_str(&ty),
            self.items.trait_ref_for(self.resolve, &ty, r.trait_, &args)
        )
    }

    /// In a trait's provided method `Self` may be unsized, as in rustc: each place rustc
    /// needs it sized is E0208 (rustc's E0277), once per span (#159). A parameter or the
    /// return type holding a `Self` by value or naming a struct or enum of it (`&W<Self>`),
    /// a `let` type naming one, a local of type `Self`, a call returning `Self` (a method
    /// call's only when not bound to a local), a generic argument holding `Self` (at the
    /// operand of that type, else at the path), and a call or path building a struct or
    /// enum holding `Self` (not a struct literal, whose fields are its operands). rustc
    /// accepts them under `where Self: Sized`, which is not supported yet.
    fn check_self_sized(&mut self, def: DefId, f: &FnDecl, self_param: DefId) {
        let sig = self.items.fn_sig(def).clone();
        let needs = |ty: &Ty| holds_by_value(ty, self_param) || needs_sized_arg(ty, self_param);
        let mut spans: Vec<Span> = Vec::new();
        for (ty, span) in sig.inputs.iter().zip(&sig.param_spans) {
            if needs(ty) {
                spans.push(*span);
            }
        }
        if needs(&sig.output) {
            spans.push(f.ret.as_ref().map_or(sig.name_span, |t| t.span));
        }
        self.check_sized_values(self_param, spans.into_iter());
    }

    /// The part of [`Self::check_self_sized`] that a constant of a trait shares: what in
    /// the body needs a sized `Self`, reported with `spans`.
    fn check_sized_values(&mut self, self_param: DefId, spans: impl Iterator<Item = Span>) {
        let mut spans: Vec<Span> = spans.collect();
        // A type written in a `let` with a struct or an enum of `Self` (`let w:
        // &W<Self>`), as rustc's well-formedness check.
        for (span, ty) in std::mem::take(&mut self.sized_annotations) {
            if needs_sized_arg(&self.infer.resolve(&ty), self_param) {
                spans.push(span);
            }
        }
        // A local of an unsized type, `Self` or a tuple ending in one (a local holding a
        // `W<Self>` is reported where that type is written or built, as in rustc), and a
        // tuple expression or an assignment's left side of such a type.
        let mut locals: Vec<(LocalId, Ty)> = self
            .local_types
            .iter()
            .map(|(l, t)| (*l, t.clone()))
            .collect();
        locals.sort_by_key(|(l, _)| *l);
        for (local, ty) in locals {
            let info = self.resolve.local(local);
            if !info.is_param && is_unsized_self(&self.infer.resolve(&ty), self_param) {
                spans.push(info.span);
            }
        }
        let mut values: Vec<Span> = Vec::new();
        for (span, ty) in std::mem::take(&mut self.sized_values) {
            let ty = self.infer.resolve(&ty);
            if is_unsized_self(&ty, self_param) || needs_sized_arg(&ty, self_param) {
                values.push(span);
            }
        }
        // A call's `Self` result (rustc's sized return value): the obligation `Self:
        // Sized` is one, so only the first call is reported. A method call's is a move
        // of an unsized value (rustc's E0161, found by the borrow checker, which does
        // not run on a body with errors), reported when it is not bound to a local and
        // nothing else is.
        let bound = std::mem::take(&mut self.let_bound_inits);
        let mut calls: Vec<Span> = Vec::new();
        let mut moves: Vec<Span> = Vec::new();
        for (id, span, method) in std::mem::take(&mut self.self_calls) {
            // The callee returns its trait's `Self`, which is this trait's here (not
            // `x.Merge(y)` on a `T: Merge`).
            let is_self = self
                .expr_types
                .get(&id)
                .is_some_and(|t| self.infer.resolve(t) == Ty::Param(self_param));
            if !is_self {
                continue;
            }
            if !method {
                calls.push(span);
            } else if !bound.contains(&id) {
                moves.push(span);
            }
        }
        spans.extend(calls.into_iter().min_by_key(|s| (s.start, s.end)));
        // A generic argument holding `Self`, at the operand of that parameter's type or
        // else at the path, and a call or path whose value is a struct or an enum
        // holding `Self`.
        for u in std::mem::take(&mut self.sized_uses) {
            for (param, arg) in &u.params {
                let arg = self.infer.resolve(arg);
                if holds_by_value(&arg, self_param) {
                    let at = u
                        .operands
                        .iter()
                        .find(|(_, t)| *t == Ty::Param(*param))
                        .map_or(u.at, |(s, _)| *s);
                    spans.push(at);
                }
            }
            if let Some((span, ty)) = &u.result {
                let ty = self.infer.resolve(ty);
                if matches!(ty, Ty::Adt(..)) && holds_by_value(&ty, self_param) {
                    spans.push(*span);
                }
            }
        }
        // Of a tuple or an array and what it is made of, the innermost is reported, as in rustc.
        let encloses = |a: Span, b: Span| a != b && a.start <= b.start && b.end <= a.end;
        let inner = [spans.as_slice(), values.as_slice()].concat();
        spans.extend(
            values
                .iter()
                .filter(|&&v| !inner.iter().any(|&s| encloses(v, s))),
        );
        if spans.is_empty() {
            // Reported by `finish`, once no other error can come.
            self.unsized_moves = moves;
        }
        spans.sort_by_key(|s| (s.start, s.end));
        spans.dedup();
        for span in spans {
            self.unsized_self_error(span);
        }
    }

    fn unsized_self_error(&mut self, span: Span) {
        self.error(
            Diagnostic::error(
                ErrorCode::UNSIZED_TYPE,
                "the size for values of type `Self` cannot be known at compilation time",
            )
            .with_label(span, "doesn't have a size known at compile-time")
            .with_note("in a trait's provided method, `Self` is taken and returned behind a reference; `where Self: Sized` is not supported yet"),
        );
    }

    /// `-e` where `e` was still `{integer}` and became unsigned (E0307).
    fn check_pending_negs(&mut self) {
        for (span, ty) in std::mem::take(&mut self.pending_negs) {
            let t = self.infer.resolve_with_defaults(&ty);
            if let Ty::Prim(p) = t {
                if p.is_unsigned_int() {
                    self.error(
                        Diagnostic::error(
                            ErrorCode::INVALID_UNARY_OP,
                            format!("cannot apply unary operator `-` to type `{}`", p.name()),
                        )
                        .with_label(span, "cannot apply unary operator `-`")
                        .with_note("unsigned values cannot be negated"),
                    );
                }
            }
        }
    }

    /// The locals whose type is still unknown, and the declarations whose type is
    /// (`let _;`, `let (_, x): (_, i32);`, as rustc's E0282), among the body's
    /// ambiguities. A declaration with a local of unknown type is that local's problem.
    fn collect_unknown_locals(&mut self) {
        let mut locals: Vec<(LocalId, Ty)> = self
            .local_types
            .iter()
            .map(|(l, t)| (*l, t.clone()))
            .collect();
        locals.sort_by_key(|(l, _)| *l);
        let mut unknown = HashSet::default();
        for (id, ty) in locals {
            let t = self.infer.resolve_with_defaults(&ty);
            if !t.has_infer() {
                continue;
            }
            unknown.insert(id);
            let name = self.resolve.local(id).name.clone();
            let span = self.local_spans[&id];
            // Not reported in a body with errors, or with an obligation of a trait with
            // blocks reported as overlapping or overflowing, which may be what leaves it
            // open: `report_ambiguities` is told so (`tainted`).
            let report = Diagnostic::error(
                ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                "type annotations needed",
            )
            .with_label(span, format!("consider giving `{name}` an explicit type"));
            self.ambiguities.push(Ambiguity {
                at: span,
                known_self: false,
                local: true,
                tys: vec![t],
                report: Some(report),
            });
        }
        for (ty, span, annotated, bound) in std::mem::take(&mut self.let_decls) {
            let t = self.infer.resolve_with_defaults(&ty);
            if !t.has_infer() || bound.iter().any(|l| unknown.contains(l)) {
                continue;
            }
            let label = if annotated {
                "cannot infer type"
            } else {
                "consider giving this pattern a type"
            };
            let report = Diagnostic::error(
                ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                "type annotations needed",
            )
            .with_label(span, label);
            self.ambiguities.push(Ambiguity {
                at: span,
                known_self: false,
                local: true,
                tys: vec![t],
                report: Some(report),
            });
        }
    }

    /// The unbound general variables in `tys`, resolved, with the literal defaults.
    fn open_vars(&mut self, tys: &[Ty]) -> Vec<Ty> {
        fn walk(ty: &Ty, out: &mut Vec<Ty>) {
            match ty {
                Ty::Infer(_) => {
                    if !out.contains(ty) {
                        out.push(ty.clone());
                    }
                }
                Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => walk(inner, out),
                Ty::Tuple(elems) => elems.iter().for_each(|e| walk(e, out)),
                Ty::Adt(_, args) => args.iter().for_each(|a| walk(a, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for t in tys {
            let t = self.infer.resolve_with_defaults(t);
            walk(&t, &mut out);
        }
        out
    }

    /// Reports the types inference left unknown ([`Ambiguity`]), as rustc reports the
    /// obligations left ambiguous when a body is done (`report_ambiguity_errors`): none in
    /// a body `tainted` by errors; else, in the order rustc registers them, every one
    /// whose `Self` type is known (`S: Tr<_>`, its E0283) and, of those whose `Self` is
    /// unknown (`_: Sized` for a local, `_: Add<i32>`, `_: Display`), only one that comes
    /// before any other report: rustc skips them once its inference context is tainted.
    /// So a body reports one E0282 however many locals stay unknown (#159). A local
    /// stands for the obligation that leaves it open: one with a known `Self` sharing its
    /// variables makes it that obligation's report, at the local, and the obligation is
    /// not reported again. Every type left open becomes an error type.
    fn report_ambiguities(&mut self, tainted: bool) {
        let ambiguities = std::mem::take(&mut self.ambiguities);
        let mut found: Vec<(Ambiguity, Vec<Ty>)> = ambiguities
            .into_iter()
            .map(|a| {
                let vars = self.open_vars(&a.tys);
                (a, vars)
            })
            .collect();
        found.sort_by_key(|(a, _)| (a.at.start, a.at.end));
        // What each report covers: its own variables, or for a local those of the first
        // obligation with a known `Self` it shares one with, which it stands for
        // (`let w = (S.Mk(), S.Mk());` is two reports, at `w` and the second call).
        let obligations: Vec<Vec<Ty>> = found
            .iter()
            .filter(|(a, _)| a.known_self && !a.local)
            .map(|(_, vars)| vars.clone())
            .collect();
        let mut covers: Vec<Vec<Ty>> = Vec::with_capacity(found.len());
        for (a, vars) in &mut found {
            if a.local {
                let first = obligations
                    .iter()
                    .find(|o| o.iter().any(|v| vars.contains(v)));
                a.known_self = first.is_some();
                covers.push(first.cloned().unwrap_or_else(|| vars.clone()));
            } else {
                covers.push(vars.clone());
            }
        }
        let mut reported_any = false;
        let mut reported_known: HashSet<Ty> = HashSet::default();
        for ((a, vars), cover) in found.iter().zip(&covers) {
            let Some(report) = &a.report else {
                continue;
            };
            if tainted || vars.is_empty() {
                continue;
            }
            if a.known_self {
                if cover.iter().all(|v| reported_known.contains(v)) {
                    continue;
                }
                reported_known.extend(cover.iter().cloned());
            } else if reported_any {
                continue;
            }
            reported_any = true;
            self.error(report.clone());
        }
        for (a, _) in found {
            for t in &a.tys {
                let t = self.infer.resolve(t);
                self.infer.bind_error(&t);
            }
        }
    }

    /// `[x; N]` with `N` other than 0 or 1 copies `x`: its type must be `Copy`, unless it
    /// names a `const` item (rustc's E0277, Sabiko's E0334). An obligation like any other,
    /// registered when the body is checked, before the fallback, as rustc's
    /// `check_repeat_exprs` does: a block it is proved by may decide a literal (`impl Copy
    /// for W<i64>` in `[W { V: 5 }; 2]`), but nothing in the body sees that.
    fn require_repeats_copy(&mut self) {
        let Some(copy) = self.items.lang_item(LangItem::Copy) else {
            return;
        };
        for (span, ty) in std::mem::take(&mut self.pending_repeats) {
            self.push_obligation(Obligation::new(ty, copy, Vec::new(), span, Cause::Repeat));
        }
    }

    /// The operations recorded for an operand of type `!` ([`Self::never_operand`]) that a
    /// later use decided to be something else (`let y = return; let r = y + 1; let _: i32 =
    /// y;`) are open operations like any other, so that their results take part in the
    /// selection.
    fn reopen_decided_operands(&mut self) {
        for n in std::mem::take(&mut self.never_operands) {
            if self.is_never_like(&n.lhs) || self.is_never_like(&n.rhs) {
                self.never_operands.push(n);
            } else {
                self.open_operations.push(n);
            }
        }
    }

    /// rustc's fallback of the variables still open when a body is checked
    /// (`fallback_types`), all at once: a literal's to `i32` or `f64`, a diverging one to
    /// `!` (edition 2024, #85: `let x = return;` leaves `x` unconstrained). In a body
    /// tainted by errors nothing more is reported about them ([`InferCtxt::fall_back`]).
    /// Returns whether the body is tainted.
    fn fall_back(&mut self) -> bool {
        let tainted = self.sink.error_count() > self.errors_before;
        let mut never_operands = std::mem::take(&mut self.never_operands);
        let mut open_operations = std::mem::take(&mut self.open_operations);
        for n in never_operands.iter_mut().chain(&mut open_operations) {
            n.fallback =
                n.op.is_comparison() && self.comparison_decided(n.op, &n.lhs) != Some(true);
            n.open = if matches!(self.shallow(&n.rhs), Ty::Infer(_)) {
                OpenOperand::Right
            } else if matches!(self.shallow(&n.lhs), Ty::Infer(_)) {
                OpenOperand::Left
            } else {
                OpenOperand::None
            };
        }
        self.never_operands = never_operands;
        self.open_operations = open_operations;
        let diverging = std::mem::take(&mut self.diverging_vars);
        self.infer.fall_back(&diverging, tainted);
        tainted
    }

    fn finish(mut self) -> BodyTypes {
        self.require_repeats_copy();
        self.reopen_decided_operands();
        self.select_where_possible();
        // rustc reports a failed obligation when it selects: what fails now taints the
        // body before the fallback.
        let mut reported_impls = self.uses_reported_impls(&self.obligations);
        self.check_decided_obligations();
        self.check_never_referents();
        // The operations on `!` are rustc's obligations, reported after its fallback: they
        // do not taint it.
        let tainted = self.fall_back();
        // What the fallback decides may select more (`W<i32>: Tr<_>`, #206), before
        // anything still open is an ambiguity.
        self.select_where_possible();
        self.collect_open_obligations();
        self.check_never_operands(tainted);
        self.check_never_referents();
        self.check_never_indexes(tainted);
        self.check_pending_prints();
        // The types still unknown, reported together as rustc reports its ambiguities,
        // after the errors that taint the body (failed bounds among them); an earlier
        // error may be what left a type unknown (`let x = F(1, 2);` with the wrong
        // argument count), and then nothing more is reported.
        self.collect_unknown_locals();
        self.collect_unknown_generic_args();
        // rustc checks the casts after the fallback: they are reported before the
        // ambiguities, and taint them.
        self.check_casts();
        reported_impls |= self.uses_reported_impls(&self.obligations);
        self.check_obligations();
        let tainted = reported_impls || self.sink.error_count() > self.errors_before;
        self.report_ambiguities(tainted);
        let mut local_types = HashMap::default();
        for (id, ty) in std::mem::take(&mut self.local_types) {
            let mut t = self.infer.resolve_with_defaults(&ty);
            if t.has_infer() {
                // Reported as an ambiguity, or the same problem as one.
                self.infer.bind_error(&t);
                t = Ty::Error;
            }
            local_types.insert(id, t);
        }
        let generic_args = self.resolve_generic_args();
        let try_conversions = self.check_pending_tries();
        let mut pat_types = HashMap::default();
        for (id, ty) in std::mem::take(&mut self.pat_types) {
            let t = self.infer.resolve_with_defaults(&ty);
            // A pattern of a type nothing constrains was reported above, with its local
            // or its `let` (`let _;`); it keeps no type rather than an error type.
            if !t.has_infer() {
                pat_types.insert(id, t);
            }
        }
        let expr_types = self.resolve_expr_types();
        self.check_pending_negs();

        for (op, ty, span) in std::mem::take(&mut self.pending_comparisons) {
            let t = self.infer.resolve_with_defaults(&ty);
            let mut referent = &t;
            while let Ty::Ref(_, inner) = referent {
                referent = inner;
            }
            // An unknown type was reported with its local.
            if !t.has_infer() && !is_comparable(referent) {
                self.binary_op_error(op, &t, span);
            }
        }

        let lits = std::mem::take(&mut self.int_lits);
        for lit in lits {
            let ty = self.infer.resolve_with_defaults(&lit.ty);
            if let Ty::Prim(p) = ty {
                self.check_int_range(&lit, p);
            }
        }
        // A move of an unsized `Self` (rustc's E0161) is the borrow checker's, which
        // does not run on a body with errors.
        if self.sink.error_count() == self.errors_before {
            for span in std::mem::take(&mut self.unsized_moves) {
                self.unsized_self_error(span);
            }
            for (span, ty) in std::mem::take(&mut self.unsized_value_moves) {
                let ty = self.infer.resolve(&ty);
                collect::check_sized(&ty, span, self.sink);
            }
        }

        let has_errors = self.sink.error_count() > self.errors_before;
        BodyTypes {
            expr_types,
            local_types,
            field_accesses: self.field_accesses,
            pat_derefs: self.pat_derefs,
            ref_bindings: self.ref_bindings,
            reborrows: self.reborrows,
            method_calls: self.method_calls,
            generic_args,
            pat_types,
            pat_variants: self.pat_variants,
            variant_exprs: self.variant_exprs,
            pat_consts: HashMap::default(),
            index_derefs: self.index_derefs,
            len_calls: self.len_calls,
            coercions: Self::resolved_coercions(&mut self.infer, self.coercions),
            repeat_counts: self.repeat_counts,
            path_defs: self.path_defs,
            try_exprs: self.try_exprs,
            try_conversions,
            has_errors,
        }
    }

    /// The pointer coercions with their targets resolved: the target of `let s: &[_] = &a;`
    /// is only known once `_` is. Anything still unknown was reported with its local.
    fn resolved_coercions(
        infer: &mut InferCtxt,
        coercions: HashMap<NodeId, Ty>,
    ) -> HashMap<NodeId, Ty> {
        coercions
            .into_iter()
            .map(|(id, ty)| {
                let t = infer.resolve_with_defaults(&ty);
                (id, if t.has_infer() { Ty::Error } else { t })
            })
            .collect()
    }

    /// The casts, in order, once the fallback is done (rustc's `check_casts`): an operand
    /// type still unknown is E0282 there, in a body without errors so far.
    fn check_casts(&mut self) {
        for cast in std::mem::take(&mut self.casts) {
            let from = self.infer.resolve_with_defaults(&cast.from);
            let to = self.infer.resolve_with_defaults(&cast.to);
            if matches!(from, Ty::Infer(_)) || to.has_infer() {
                if self.sink.error_count() == self.errors_before {
                    self.error(
                        Diagnostic::error(
                            ErrorCode::TYPE_ANNOTATIONS_NEEDED,
                            "type annotations needed",
                        )
                        .with_label(cast.span, "type must be known at this point")
                        .with_note("a cast needs its operand's type: give it a type annotation"),
                    );
                }
                self.infer.bind_error(&from);
                self.infer.bind_error(&to);
                continue;
            }
            self.check_cast(cast.span, &from, &to);
        }
    }

    fn check_int_range(&mut self, lit: &IntLit, p: PrimTy) {
        let Some(bits) = p.int_bits() else {
            return;
        };
        let _ = bits;
        if lit.negated && !p.is_signed_int() {
            // `-1u8`: the unary operator check already reported.
            return;
        }
        let (min, max) = crate::consts::int_bounds(p);
        let fits = if lit.negated {
            // `-v` must be >= min, i.e. v <= |min|.
            lit.value <= min.unsigned_abs()
        } else {
            lit.value <= max
        };
        if !fits {
            let shown = if lit.negated {
                format!("-{}", lit.value)
            } else {
                lit.value.to_string()
            };
            self.error(
                Diagnostic::error(
                    ErrorCode::LITERAL_OUT_OF_RANGE,
                    format!("literal out of range for `{}`", p.name()),
                )
                .with_label(lit.span, format!("does not fit in `{}`", p.name()))
                .with_note(format!(
                    "the literal `{shown}` does not fit into the type `{}` whose range is `{min}..={max}`",
                    p.name()
                )),
            );
        }
    }

    fn check_cast(&mut self, span: Span, from: &Ty, to: &Ty) {
        if from.is_error() || to.is_error() || from.is_never() || from == to {
            return;
        }
        let fieldless = self
            .items
            .as_enum(from)
            .is_some_and(crate::collect::AdtDef::is_fieldless_enum);
        // rustc rejects casting an enum that implements `Drop` (formerly the
        // `cenum_impl_drop_cast` lint): the cast would read a value whose drop then runs.
        let drop_impl = matches!(from, Ty::Adt(d, _) if self.items.drop_impl(*d).is_some());
        let ok = match (from, to) {
            (Ty::Prim(f), Ty::Prim(t)) => {
                (f.is_numeric() && t.is_numeric())
                    || (*f == PrimTy::Bool && t.is_integer())
                    || (*f == PrimTy::Char && t.is_integer())
                    || (*f == PrimTy::U8 && *t == PrimTy::Char)
            }
            // A fieldless enum casts to its discriminant.
            (Ty::Adt(..), Ty::Prim(t)) if fieldless => t.is_integer() && !drop_impl,
            _ => false,
        };
        if ok {
            return;
        }
        let (f, t) = (self.ty_str(from), self.ty_str(to));
        let d = match (from, to) {
            (Ty::Adt(..), Ty::Prim(p)) if fieldless && drop_impl && p.is_integer() => {
                Diagnostic::error(
                    ErrorCode::INVALID_CAST,
                    format!(
                        "cannot cast enum `{f}` into integer `{t}` because it implements `Drop`"
                    ),
                )
                .with_label(span, "invalid cast")
            }
            (Ty::Adt(..), Ty::Prim(PrimTy::Bool)) if fieldless => Diagnostic::error(
                ErrorCode::INVALID_CAST,
                format!("cannot cast `{f}` as `bool`"),
            )
            .with_label(span, "invalid cast")
            .with_note("compare the discriminant instead: `e as i32 != 0`"),
            (Ty::Adt(..), Ty::Prim(_)) if fieldless => Diagnostic::error(
                ErrorCode::INVALID_CAST,
                format!("casting `{f}` as `{t}` is invalid"),
            )
            .with_label(span, "invalid cast")
            .with_note("an enum casts to an integer type only"),
            (Ty::Prim(PrimTy::Char), _) | (_, Ty::Prim(PrimTy::Char))
                if from.is_integer() || to.is_integer() =>
            {
                Diagnostic::error(
                    ErrorCode::INVALID_CAST,
                    format!("only `u8` can be cast as `char`, not `{f}`"),
                )
                .with_label(span, "invalid cast")
            }
            (Ty::Prim(_), Ty::Prim(_)) => Diagnostic::error(
                ErrorCode::INVALID_CAST,
                format!("casting `{f}` as `{t}` is invalid"),
            )
            .with_label(span, "invalid cast"),
            _ => Diagnostic::error(
                ErrorCode::INVALID_CAST,
                format!("non-primitive cast: `{f}` as `{t}`"),
            )
            .with_label(span, "invalid cast")
            .with_note("only primitive types can be cast with `as`"),
        };
        self.error(d);
    }
}

/// Pushes the inference variables of the resolved `ty` onto `out`.
fn infer_vars(ty: &Ty, out: &mut Vec<TyVid>) {
    match ty {
        Ty::Infer(v) => out.push(*v),
        Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => infer_vars(inner, out),
        Ty::Tuple(elems) => elems.iter().for_each(|e| infer_vars(e, out)),
        Ty::Adt(_, args) => args.iter().for_each(|a| infer_vars(a, out)),
        _ => {}
    }
}

/// Whether the value of `expr` is the merged one of a block's tail, of branches or of arms.
fn is_merged_value(expr: &Expr) -> bool {
    match &strip_parens(expr).kind {
        ExprKind::Block(block) => block.tail.is_some(),
        ExprKind::If { els, .. } => els.is_some(),
        ExprKind::Match { arms, .. } => !arms.is_empty(),
        _ => false,
    }
}

/// `ty` and `args`, as inference has decided them.
fn all_resolved(infer: &mut InferCtxt, ty: &Ty, args: &[Ty]) -> Vec<Ty> {
    std::iter::once(ty)
        .chain(args)
        .map(|t| infer.resolve(t))
        .collect()
}

/// Whether `needle` occurs in `ty`.
fn contains_ty(ty: &Ty, needle: &Ty) -> bool {
    ty == needle
        || match ty {
            Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => {
                contains_ty(inner, needle)
            }
            Ty::Tuple(elems) => elems.iter().any(|e| contains_ty(e, needle)),
            Ty::Adt(_, args) => args.iter().any(|a| contains_ty(a, needle)),
            _ => false,
        }
}

/// Which nodes of the graph whose successors `next` lists lie on a cycle: a node with an
/// edge to itself, or in a strongly connected component of more than one (Kosaraju's
/// algorithm, iterative: a body may hold thousands of nodes in a chain).
fn on_cycles(next: &[Vec<usize>]) -> Vec<bool> {
    let n = next.len();
    let mut seen = vec![false; n];
    let mut finished = Vec::with_capacity(n);
    for start in 0..n {
        if seen[start] {
            continue;
        }
        seen[start] = true;
        let mut stack = vec![(start, 0)];
        while let Some(top) = stack.last_mut() {
            let v = top.0;
            if let Some(&w) = next[v].get(top.1) {
                top.1 += 1;
                if !seen[w] {
                    seen[w] = true;
                    stack.push((w, 0));
                }
            } else {
                finished.push(v);
                stack.pop();
            }
        }
    }
    let mut prev = vec![Vec::new(); n];
    for (v, ws) in next.iter().enumerate() {
        for &w in ws {
            prev[w].push(v);
        }
    }
    let mut component = vec![usize::MAX; n];
    let mut sizes = Vec::new();
    for &start in finished.iter().rev() {
        if component[start] != usize::MAX {
            continue;
        }
        let c = sizes.len();
        component[start] = c;
        let mut size = 0;
        let mut stack = vec![start];
        while let Some(v) = stack.pop() {
            size += 1;
            for &w in &prev[v] {
                if component[w] == usize::MAX {
                    component[w] = c;
                    stack.push(w);
                }
            }
        }
        sizes.push(size);
    }
    (0..n)
        .map(|v| sizes[component[v]] > 1 || next[v].contains(&v))
        .collect()
}

/// The note of a comparison operator on a tuple, an array or a slice: the comparison
/// traits' methods work (decisions 126 and 131), the operators do not yet (#117). A left
/// operand of type `&T` is the method's receiver as it is, and then the right one is the
/// argument as it is; any other left operand is borrowed, and so must the right one be.
fn comparison_method_note(op: BinOp, left: &Ty) -> String {
    let method = match op {
        BinOp::Eq => "eq",
        BinOp::Ne => "ne",
        BinOp::Lt => "lt",
        BinOp::Le => "le",
        BinOp::Gt => "gt",
        _ => "ge",
    };
    let borrow = if matches!(left, Ty::Ref(Mutability::Not, _)) {
        ""
    } else {
        "&"
    };
    format!(
        "planned for Phase 6; see docs/PLAN.md. Where the elements can be compared, the \
         comparison trait's method works: `a.{method}({borrow}b)` for `a {} b`",
        op.as_str()
    )
}

/// Whether `==`, `<` and the other comparisons apply to values of type `ty` (resolved at
/// the top level): the primitives but `str`, and `()`.
fn is_comparable(ty: &Ty) -> bool {
    // `str` is compared behind its reference (#10): `s == t` for `s, t: &str`.
    matches!(
        ty,
        Ty::Error | Ty::Never | Ty::Infer(_) | Ty::Unit | Ty::Prim(_)
    )
}

/// Whether the cast target reaches a literal in `expr`, as rustc's expectation does:
/// through parentheses, `-`, `!` and a block's tail, but not into `if` branches.
fn is_cast_literal(expr: &Expr) -> bool {
    match &strip_parens(expr).kind {
        ExprKind::Lit(_) => true,
        ExprKind::Unary(_, inner) => is_cast_literal(inner),
        ExprKind::Block(b) => b.tail.as_deref().is_some_and(is_cast_literal),
        _ => false,
    }
}

/// The path a path, tuple-struct or struct pattern names.
fn pat_path(pat: &Pat) -> Option<&sabiko_ast::Path> {
    match &pat.kind {
        PatKind::Path(path) | PatKind::TupleStruct(path, _) | PatKind::Struct { path, .. } => {
            Some(path)
        }
        _ => None,
    }
}

pub(crate) fn strip_parens(mut e: &Expr) -> &Expr {
    while let ExprKind::Paren(inner) = &e.kind {
        e = inner;
    }
    e
}

/// Whether `expr` denotes a place (a local, a field of a place, a dereference) rather than
/// a value to evaluate.
#[must_use]
pub fn is_place_expr(resolve: &ResolveResults, expr: &Expr) -> bool {
    let expr = strip_parens(expr);
    match &expr.kind {
        ExprKind::Path(_) => matches!(resolve.res(expr.id), Res::Local(_)),
        ExprKind::Field(..) | ExprKind::Deref(_) | ExprKind::Index(..) => true,
        _ => false,
    }
}

/// The `Self` of the trait `tr`, if it may be unsized: that of `Clone` (and so of `Copy`),
/// `From` and `Into` has a size, as in rustc, and so has a subtrait's.
fn unsized_trait_self(resolve: &ResolveResults, items: &ItemTypes, tr: DefId) -> Option<DefId> {
    let mut closure = items.trait_closure(tr).into_iter();
    let sized = closure.any(|t| resolve.is_sized_trait(t));
    (!sized).then(|| resolve.trait_self(tr))
}

/// Reports the type `ty`, written at `span`, of the trait constant `def` when it is
/// well-formed only for a sized `Self` (`[Self; 2]`), which the trait's may not be. `Self`
/// itself is fine, as in rustc.
pub(crate) fn check_trait_const_ty(
    resolve: &ResolveResults,
    items: &ItemTypes,
    def: DefId,
    ty: &Ty,
    span: Span,
    sink: &mut DiagnosticSink,
) {
    if resolve.parent_kind(def) != Some(DefKind::Trait) {
        return;
    }
    let tr = resolve.def(def).parent.expect("a trait member");
    if unsized_trait_self(resolve, items, tr).is_some_and(|param| needs_sized_arg(ty, param)) {
        sink.emit(
            Diagnostic::error(
                ErrorCode::UNSIZED_TYPE,
                "the size for values of type `Self` cannot be known at compilation time",
            )
            .with_label(span, "doesn't have a size known at compile-time")
            .with_note("a trait's `Self` may be unsized; `Self: Sized` is not supported yet"),
        );
    }
}

/// Whether `ty` is unsized because of the type parameter `param`: `param` itself, or a
/// tuple whose last element is.
fn is_unsized_self(ty: &Ty, param: DefId) -> bool {
    match ty {
        Ty::Param(p) => *p == param,
        Ty::Tuple(elems) => elems.last().is_some_and(|e| is_unsized_self(e, param)),
        _ => false,
    }
}

/// Whether `ty` names, anywhere (behind references too), a struct or enum, an array or
/// a slice with an element or argument that holds a value of the type parameter
/// `param`: what is well-formed only for a sized `param` (`&W<Self>`).
fn needs_sized_arg(ty: &Ty, param: DefId) -> bool {
    match ty {
        Ty::Ref(_, inner) => needs_sized_arg(inner, param),
        Ty::Array(inner, _) | Ty::Slice(inner) => {
            holds_by_value(inner, param) || needs_sized_arg(inner, param)
        }
        // Every element but the last needs a size, behind a reference too (`&(Self,
        // i32)`); the last may be unsized (`&(i32, Self)`).
        Ty::Tuple(elems) => elems.iter().enumerate().any(|(i, e)| {
            i + 1 < elems.len() && holds_by_value(e, param) || needs_sized_arg(e, param)
        }),
        Ty::Adt(_, args) => args
            .iter()
            .any(|a| holds_by_value(a, param) || needs_sized_arg(a, param)),
        _ => false,
    }
}

/// Whether `ty` holds a value of the type parameter `param` itself (not behind a
/// reference): what needs it to be sized.
fn holds_by_value(ty: &Ty, param: DefId) -> bool {
    match ty {
        Ty::Param(p) => *p == param,
        Ty::Array(inner, _) | Ty::Slice(inner) => holds_by_value(inner, param),
        Ty::Tuple(elems) => elems.iter().any(|e| holds_by_value(e, param)),
        Ty::Adt(_, args) => args.iter().any(|a| holds_by_value(a, param)),
        _ => false,
    }
}

/// For each of `pats` (at most one `..` among them), the index of the element or field
/// it matches among `len`; `None` for the `..` itself.
pub fn rest_positions(pats: &[Pat], len: usize) -> Vec<Option<usize>> {
    let rest = pats.iter().position(|p| matches!(p.kind, PatKind::Rest));
    let after = rest.map_or(0, |r| pats.len() - r - 1);
    pats.iter()
        .enumerate()
        .map(|(i, _)| match rest {
            Some(r) if i == r => None,
            Some(r) if i > r => Some(len.saturating_sub(after) + (i - r - 1)),
            _ => Some(i),
        })
        .collect()
}

/// `a`, `a and b`, `a, b and c`.
fn join_and(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        n => format!("{} and {}", items[..n - 1].join(", "), items[n - 1]),
    }
}

/// `1 element`, `3 elements`.
fn elements(n: usize) -> String {
    if n == 1 {
        "1 element".to_owned()
    } else {
        format!("{n} elements")
    }
}

pub(crate) fn int_suffix_prim(s: sabiko_ast::IntSuffix) -> PrimTy {
    use sabiko_ast::IntSuffix as S;
    match s {
        S::I8 => PrimTy::I8,
        S::I16 => PrimTy::I16,
        S::I32 => PrimTy::I32,
        S::I64 => PrimTy::I64,
        S::I128 => PrimTy::I128,
        S::Isize => PrimTy::Isize,
        S::U8 => PrimTy::U8,
        S::U16 => PrimTy::U16,
        S::U32 => PrimTy::U32,
        S::U64 => PrimTy::U64,
        S::U128 => PrimTy::U128,
        S::Usize => PrimTy::Usize,
    }
}

/// Whether `pat` binds a name with an explicit `ref` or `ref mut` (rustc's
/// `contains_explicit_ref_binding`; not a by-reference default binding mode).
fn has_explicit_ref_binding(pat: &Pat) -> bool {
    let mut found = false;
    pat.walk_idents(&mut |p| {
        if let PatKind::Ident { by_ref: true, .. } = p.kind {
            found = true;
        }
    });
    found
}

//! Abstract syntax tree for Sabiko.
//!
//! The tree is a faithful record of the source after parsing: no desugaring, no name
//! resolution. Every node that later passes attach information to (items, expressions,
//! patterns, types, blocks, statements) carries a [`NodeId`] that is unique within a
//! parsed file, so side tables can be keyed on it without storing pointers.
//!
//! Two printers live here: [`dump`] renders the tree structurally for snapshot tests and
//! `--emit=ast`; [`pretty`] renders it back to source form for round-trip tests.

pub mod dump;
pub mod pretty;
mod visit_mut;

pub use sabiko_lexer::literal::{FloatSuffix, IntSuffix};
use sabiko_span::Span;

/// Identifies an AST node within one parsed file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

impl NodeId {
    pub const DUMMY: NodeId = NodeId(u32::MAX);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

/// A `::`-separated path such as `Point` or `Geometry::Scale`, with generic arguments
/// on any of its segments (`Id::<i32>`, `Pair<i32, bool>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path {
    pub segments: Vec<Ident>,
    /// The generic arguments written in the path, by segment, in segment order; at most
    /// one list per segment.
    pub generic_args: Vec<GenericArgs>,
    pub span: Span,
}

/// `<A, B, Item = C>` after a path segment: `::<A, B>` in an expression, `<A, B>` in a
/// type, with bindings in a bound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenericArgs {
    /// The index of the segment the arguments follow.
    pub segment: usize,
    pub args: Vec<Type>,
    /// What it says of associated types, after the arguments; only a bound or a supertrait
    /// may (rustc's associated item constraints).
    pub bindings: Vec<AssocBinding>,
    /// From the `<` (or the `::` before it) to the `>`.
    pub span: Span,
}

impl GenericArgs {
    /// Every type written in it: the arguments, then those of the bindings.
    pub fn types(&self) -> impl Iterator<Item = &Type> {
        self.args.iter().chain(self.bindings.iter().map(|b| &b.ty))
    }
}

/// `Item = C` in a bound `T: Trait<Item = C>`: what `T::Item` is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssocBinding {
    pub name: Ident,
    pub ty: Type,
    pub span: Span,
}

/// A generic type parameter `T` of a function (`fn Id<T>(x: T) -> T`), with its bounds
/// (`T: Show + Eq`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenericParam {
    pub id: NodeId,
    pub name: Ident,
    /// The traits after `:`; empty for a parameter without bounds.
    pub bounds: Vec<TraitRef>,
    /// `= Type`: a default, only on a trait's parameters (`trait Add<Rhs = Self>`).
    pub default: Option<Type>,
}

/// A trait named in a bound, a supertrait list or an `impl Trait for Type` header. The
/// resolver records what its path names under its own [`NodeId`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraitRef {
    pub id: NodeId,
    pub path: Path,
}

impl TraitRef {
    /// The trait's arguments (decision 95), and the types the associated types of a bound
    /// are (decision 138).
    pub fn types(&self) -> impl Iterator<Item = &Type> {
        self.path.generic_args.iter().flat_map(GenericArgs::types)
    }

    /// What a bound says of associated types.
    pub fn bindings(&self) -> impl Iterator<Item = &AssocBinding> {
        self.path.generic_args.iter().flat_map(|a| &a.bindings)
    }
}

/// `T: A + B` in a `where` clause.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WherePredicate {
    pub ty: Type,
    pub bounds: Vec<TraitRef>,
    pub span: Span,
}

impl Path {
    /// The last segment, which names the item.
    #[must_use]
    pub fn last(&self) -> &Ident {
        self.segments
            .last()
            .expect("paths have at least one segment")
    }

    #[must_use]
    pub fn is_single(&self) -> bool {
        self.segments.len() == 1
    }

    /// A path of one segment and no generic arguments.
    #[must_use]
    pub fn single(name: Ident) -> Self {
        let span = name.span;
        Self {
            segments: vec![name],
            generic_args: Vec::new(),
            span,
        }
    }

    /// The generic arguments written after segment `index`.
    #[must_use]
    pub fn args_of(&self, index: usize) -> Option<&GenericArgs> {
        self.generic_args.iter().find(|a| a.segment == index)
    }
}

/// `#[path(tokens)]`. The token text is kept verbatim; attributes are interpreted by
/// later phases.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribute {
    pub path: Path,
    /// Everything after the path inside the brackets, trimmed, e.g. `(name = "x")`.
    pub args: String,
    /// The place of `args`, empty where there are none.
    pub args_span: Span,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Private,
    Public,
}

/// A parsed source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFile {
    /// `//!` doc lines at the top of the file.
    pub docs: Vec<String>,
    pub items: Vec<Item>,
    pub span: Span,
}

impl SourceFile {
    /// Every item in source order, the members of an `impl` block or a trait right after
    /// the block itself.
    pub fn all_items(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().flat_map(|item| {
            let members: &[Item] = match &item.kind {
                ItemKind::Impl(imp) => &imp.items,
                ItemKind::Trait(t) => &t.items,
                _ => &[],
            };
            std::iter::once(item).chain(members)
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: NodeId,
    pub attrs: Vec<Attribute>,
    /// `///` doc lines, with the `///` stripped.
    pub docs: Vec<String>,
    pub vis: Visibility,
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Fn(FnDecl),
    Struct(StructDecl),
    Const(ConstDecl),
    /// `impl Type { fn ... }`: an inherent impl block; `impl Drop for Type { .. }`.
    Impl(ImplDecl),
    /// `enum Name { A, B(T), C { F: T } }`
    Enum(EnumDecl),
    /// `trait Name: Super { fn Required(&self); fn Provided(&self) { .. } }`
    Trait(TraitDecl),
    /// `type Item;` in a trait, `type Item = i32;` in a trait `impl` block (#117).
    AssocType(AssocTypeDecl),
    /// `use Option::{None, Some};`: only library files (the `core` prelude, decision 90)
    /// may contain one until modules arrive (Phase 9).
    Use(UseDecl),
}

/// `use Prefix::Name;` or `use Prefix::{A, B};`: brings the items `Prefix::A`, ... into
/// the file's namespace under their own names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UseDecl {
    /// The path before the last `::`.
    pub prefix: Path,
    /// The names imported from it; more than one only when written in braces.
    pub names: Vec<Ident>,
    /// Whether the names were written in braces.
    pub braced: bool,
}

impl Item {
    /// The item's name; `None` for an `impl` block and a `use` declaration.
    #[must_use]
    pub fn name(&self) -> Option<&Ident> {
        match &self.kind {
            ItemKind::Fn(f) => Some(&f.name),
            ItemKind::Struct(s) => Some(&s.name),
            ItemKind::Const(c) => Some(&c.name),
            ItemKind::Enum(e) => Some(&e.name),
            ItemKind::Trait(t) => Some(&t.name),
            ItemKind::AssocType(a) => Some(&a.name),
            ItemKind::Impl(_) | ItemKind::Use(_) => None,
        }
    }
}

/// An associated type: `type Name;` declares it in a trait, `type Name = Type;` gives it in
/// a trait `impl` block. The parser lets each stand only where it belongs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssocTypeDecl {
    pub name: Ident,
    /// The type a block gives; `None` for a trait's declaration.
    pub ty: Option<Type>,
}

/// `impl Type { ... }`, or `impl Drop for Type { ... }`. Its members are items of their
/// own (each with a [`NodeId`]); only functions are allowed, with or without a `self`
/// parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImplDecl {
    /// `impl<T, U>`: the block's type parameters, which its type names in order
    /// (`impl<T> Pair<T, T>` is not supported: each must be one of the type's own,
    /// decision 83). Empty for a block that is not generic.
    pub generics: Vec<GenericParam>,
    /// The trait of a trait impl (`impl Show for i32`, `impl Drop for S`); `None` for an
    /// inherent impl.
    pub trait_ref: Option<TraitRef>,
    /// The implemented type as written: a path naming a struct (or `Self`) in a valid
    /// program.
    pub self_ty: Type,
    /// `where T: Show`.
    pub where_clause: Vec<WherePredicate>,
    /// The associated items: functions ([`ItemKind::Fn`]), constants ([`ItemKind::Const`],
    /// #48) and, for a trait's block, types ([`ItemKind::AssocType`], #117).
    pub items: Vec<Item>,
}

/// `trait Name: Super { .. }`. Its members are functions ([`ItemKind::Fn`]), with a body
/// (a provided method) or without (a required one), constants ([`ItemKind::Const`]) and
/// associated types ([`ItemKind::AssocType`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraitDecl {
    pub name: Ident,
    /// `<T, U = Self>` after the name; empty for a trait that is not generic.
    pub generics: Vec<GenericParam>,
    /// The supertraits after `:`.
    pub supertraits: Vec<TraitRef>,
    pub items: Vec<Item>,
}

/// `self`, `mut self`, `&self` or `&mut self`, the first parameter of a method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelfParam {
    /// The node the resolver records the `self` binding under.
    pub id: NodeId,
    pub kind: SelfKind,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SelfKind {
    /// `self` or `mut self`: the receiver by value, the binding mutable with `mut`.
    Value { mutable: bool },
    /// `&self` or `&mut self`.
    Ref { mutable: bool },
}

impl SelfKind {
    /// The parameter as written: `self`, `mut self`, `&self`, `&mut self`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Value { mutable: false } => "self",
            Self::Value { mutable: true } => "mut self",
            Self::Ref { mutable: false } => "&self",
            Self::Ref { mutable: true } => "&mut self",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnDecl {
    pub name: Ident,
    /// `<T, U>` after the name; empty for a function that is not generic.
    pub generics: Vec<GenericParam>,
    /// The receiver of a method; only inside an `impl` block.
    pub self_param: Option<SelfParam>,
    /// The parameters after the receiver.
    pub params: Vec<Param>,
    /// `None` means the function returns `()`.
    pub ret: Option<Type>,
    /// `where T: Show`.
    pub where_clause: Vec<WherePredicate>,
    /// `None` for a required method of a trait (`fn Name(&self);`), and only there.
    pub body: Option<Block>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub id: NodeId,
    pub pat: Pat,
    pub ty: Type,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructDecl {
    pub name: Ident,
    /// `<T, U>` after the name; empty for a struct that is not generic.
    pub generics: Vec<GenericParam>,
    pub kind: StructKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StructKind {
    /// `struct Name { field: Type, ... }`
    Named(Vec<FieldDef>),
    /// `struct Name;`
    Unit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldDef {
    pub id: NodeId,
    pub docs: Vec<String>,
    pub vis: Visibility,
    pub name: Ident,
    pub ty: Type,
    pub span: Span,
}

/// `enum Name { .. }`: non-generic, with unit, tuple and struct variants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumDecl {
    pub name: Ident,
    /// `<T, U>` after the name; empty for an enum that is not generic.
    pub generics: Vec<GenericParam>,
    pub variants: Vec<Variant>,
}

/// One variant of an enum: `A`, `A = 3`, `B(i32, bool)` or `C { X: i32 }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variant {
    pub id: NodeId,
    pub attrs: Vec<Attribute>,
    pub docs: Vec<String>,
    pub name: Ident,
    pub data: VariantData,
    /// `= expr`, an explicit discriminant.
    pub discriminant: Option<Expr>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VariantData {
    /// `A`
    Unit,
    /// `B(T, U)`: the field types, named `0`, `1`, ...
    Tuple(Vec<Type>),
    /// `C { X: T }`
    Named(Vec<FieldDef>),
}

impl VariantData {
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::Unit => 0,
            Self::Tuple(tys) => tys.len(),
            Self::Named(fields) => fields.len(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstDecl {
    pub name: Ident,
    pub ty: Type,
    /// `None` only for a trait's required constant (`const N: i32;`).
    pub value: Option<Expr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Type {
    pub id: NodeId,
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeKind {
    /// `i32`, `Point`, `Geometry::Vector`. Primitive types are paths until resolution.
    Path(Path),
    /// `&T` or `&mut T`.
    Ref { mutable: bool, inner: Box<Type> },
    /// `()`
    Unit,
    /// `(A,)`, `(A, B)`, ...: at least one element (`()` is [`TypeKind::Unit`]). A
    /// parenthesised type without a comma, `(A)`, is just `A`.
    Tuple(Vec<Type>),
    /// `[T; N]`: the length is a constant expression of type `usize`.
    Array(Box<Type>, Box<Expr>),
    /// `[T]`: unsized, only valid behind a reference (`&[T]`, `&mut [T]`).
    Slice(Box<Type>),
    /// `_` in a type position: ask inference.
    Infer,
    /// `!`, the never type: only library files (the `core` prelude, decision 90) may
    /// write it for now.
    Never,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pat {
    pub id: NodeId,
    pub kind: PatKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatKind {
    /// `x`, `mut x`, `ref x`, `ref mut x`, each optionally `@ subpattern`. A lone
    /// identifier that names a constant or a unit struct is a path pattern, which the
    /// resolver decides (it binds nothing then).
    Ident {
        by_ref: bool,
        mutable: bool,
        name: Ident,
        sub: Option<Box<Pat>>,
    },
    /// `_`
    Wild,
    /// `..` inside a tuple, tuple-variant or slice pattern: any number of elements. In a
    /// slice pattern it is also the subpattern of a binding (`rest @ ..`).
    Rest,
    /// `(a, (b, _))`, `(a,)`, `()`, `(a, ..)`. `(p)` without a comma is just `p`.
    Tuple(Vec<Pat>),
    /// `[a, .., b]`, `[first, rest @ ..]`: an array or a slice (#45). See
    /// [`split_slice_pat`].
    Slice(Vec<Pat>),
    /// `E::V`, `Self::V`: a unit variant (or another path with `::`).
    Path(Path),
    /// `E::V(a, ..)`
    TupleStruct(Path, Vec<Pat>),
    /// `E::V { X, Y: p, .. }`, `S { X, .. }`; `rest` is the span of a trailing `..`.
    Struct {
        path: Path,
        fields: Vec<FieldPat>,
        rest: Option<Span>,
    },
    /// A literal, possibly negated: the expression is an `ExprKind::Lit` or a
    /// `ExprKind::Unary(Neg, Lit)`.
    Lit(Box<Expr>),
    /// `a..=b`, `a..b`, and the half-open `a..`, `..=b` and `..b` (#49): at least one
    /// bound, each a (possibly negated) literal or a path. The end is as written: `a..` is
    /// [`RangeEnd::Excluded`], though it includes the type's maximum.
    Range(Option<Box<Expr>>, Option<Box<Expr>>, RangeEnd),
    /// `&p` or `&mut p` (#49): matches a reference of that mutability and continues with
    /// `p` against the referent.
    Ref { pat: Box<Pat>, mutable: bool },
    /// `p | q | ..`, at least two alternatives.
    Or(Vec<Pat>),
    /// A place on the left of a destructuring assignment (`a`, `s.F`, `*r`, `v[i]` in
    /// `(a, s.F) = e`; only in [`ExprKind::DestructuringAssign`]): it binds a fresh local,
    /// which is then assigned to the place. A path that names a unit struct or a unit
    /// variant is a path pattern instead, which the resolver decides, as in rustc.
    Assignee(Box<Expr>),
}

/// `Name: pat` or the shorthand `Name` (also `ref Name`, `mut Name`) in a struct pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldPat {
    pub name: Ident,
    pub pat: Pat,
    /// Written as `Name` (the pattern is a binding of that name).
    pub shorthand: bool,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RangeEnd {
    /// `..=`
    Included,
    /// `..`
    Excluded,
}

impl RangeEnd {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Included => "..=",
            Self::Excluded => "..",
        }
    }
}

/// The elements of a slice pattern: those before its rest element (`..` or `x @ ..`), the
/// rest element, and those after it. Without a rest element, all are before.
#[must_use]
pub fn split_slice_pat(elems: &[Pat]) -> (&[Pat], Option<&Pat>, &[Pat]) {
    match elems.iter().position(Pat::is_slice_rest) {
        Some(i) => (&elems[..i], Some(&elems[i]), &elems[i + 1..]),
        None => (elems, None, &[]),
    }
}

impl Pat {
    /// Whether this element of a slice pattern stands for any number of elements: `..`, or
    /// a binding of them, `x @ ..`.
    #[must_use]
    pub fn is_slice_rest(&self) -> bool {
        match &self.kind {
            PatKind::Rest => true,
            PatKind::Ident { sub: Some(sub), .. } => matches!(sub.kind, PatKind::Rest),
            _ => false,
        }
    }

    /// Calls `f` for every identifier pattern in `self` that may introduce a binding, in
    /// the order they are bound, the reverse of which they are dropped in (the first
    /// alternative of an or-pattern only): source order, but the elements after the `..`
    /// of a slice pattern from the last to the first, as in rustc (`[a, .., b, c]` binds
    /// `a`, `c`, `b`). Likewise for every [`PatKind::Assignee`], which binds a fresh local unless it names a unit struct.
    pub fn walk_idents<'a>(&'a self, f: &mut impl FnMut(&'a Pat)) {
        match &self.kind {
            PatKind::Ident { sub, .. } => {
                f(self);
                if let Some(sub) = sub {
                    sub.walk_idents(f);
                }
            }
            PatKind::Assignee(_) => f(self),
            PatKind::Tuple(elems) | PatKind::TupleStruct(_, elems) => {
                for p in elems {
                    p.walk_idents(f);
                }
            }
            PatKind::Slice(elems) => {
                let (before, rest, after) = split_slice_pat(elems);
                for p in before.iter().chain(rest).chain(after.iter().rev()) {
                    p.walk_idents(f);
                }
            }
            PatKind::Struct { fields, .. } => {
                for fp in fields {
                    fp.pat.walk_idents(f);
                }
            }
            PatKind::Or(alts) => {
                if let Some(first) = alts.first() {
                    first.walk_idents(f);
                }
            }
            PatKind::Ref { pat, .. } => pat.walk_idents(f),
            PatKind::Wild
            | PatKind::Rest
            | PatKind::Path(_)
            | PatKind::Lit(_)
            | PatKind::Range(..) => {}
        }
    }

    /// Calls `f` for every [`PatKind::Assignee`] in `self`, in source order: the places a
    /// destructuring assignment assigns, in the order it assigns them.
    pub fn walk_assignees<'a>(&'a self, f: &mut impl FnMut(&'a Pat, &'a Expr)) {
        match &self.kind {
            PatKind::Assignee(e) => f(self, e),
            PatKind::Tuple(elems) | PatKind::TupleStruct(_, elems) | PatKind::Slice(elems) => {
                for p in elems {
                    p.walk_assignees(f);
                }
            }
            PatKind::Struct { fields, .. } => {
                for fp in fields {
                    fp.pat.walk_assignees(f);
                }
            }
            PatKind::Ident { .. }
            | PatKind::Or(_)
            | PatKind::Ref { .. }
            | PatKind::Wild
            | PatKind::Rest
            | PatKind::Path(_)
            | PatKind::Lit(_)
            | PatKind::Range(..) => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub id: NodeId,
    pub stmts: Vec<Stmt>,
    /// Trailing expression without `;`, the block's value.
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stmt {
    pub id: NodeId,
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StmtKind {
    Let(Box<LetStmt>),
    /// An expression statement; `semi` records whether it ended with `;`. Block-like
    /// expressions (`if`, `while`, `loop`, `{}`) may omit it.
    Expr {
        expr: Expr,
        semi: bool,
    },
    /// A lone `;`.
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LetStmt {
    pub pat: Pat,
    pub ty: Option<Type>,
    pub init: Option<Expr>,
    /// `let p = e else { .. };`: the block that runs when `p` does not match; it must
    /// diverge.
    pub els: Option<Box<Block>>,
}

/// `pat if guard => body` in a `match`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arm {
    pub id: NodeId,
    pub pat: Pat,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expr {
    pub id: NodeId,
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExprKind {
    Lit(Lit),
    /// A variable or item reference.
    Path(Path),
    /// `()`
    Unit,
    /// `(a,)`, `(a, b)`, ...: at least one element (`()` is [`ExprKind::Unit`]).
    Tuple(Vec<Expr>),
    /// `[a, b, c]`, `[]`
    Array(Vec<Expr>),
    /// `[value; count]`: `count` is a constant expression of type `usize`.
    Repeat(Box<Expr>, Box<Expr>),
    Paren(Box<Expr>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    /// `lhs = rhs`
    Assign(Box<Expr>, Box<Expr>),
    /// `(a, b) = rhs`, `S { X: a, .. } = rhs`, `E::V(a, _) = rhs`, `_ = rhs`: an
    /// assignment whose left side destructures (rustc's destructuring assignment). The
    /// parser reads the left side as a pattern whose places are [`PatKind::Assignee`]s; it
    /// means what rustc desugars it to, `{ let (x, y) = rhs; a = x; b = y; }`.
    DestructuringAssign(Box<Pat>, Box<Expr>),
    /// `_`: only on the left of a destructuring assignment, where the parser turns it into
    /// a pattern; anywhere else it is a syntax error, so no later pass sees one.
    Underscore,
    /// `lhs op= rhs`
    AssignOp(BinOp, Box<Expr>, Box<Expr>),
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    MethodCall {
        receiver: Box<Expr>,
        method: Ident,
        /// `::<A, B>` after the method's name (its segment index is 0).
        generic_args: Option<Box<GenericArgs>>,
        args: Vec<Expr>,
    },
    /// `e.Name`, or `e.0` on a tuple: the name is the index as written (`0`, `01`, `0x1`;
    /// only a plain decimal one names a tuple field).
    Field(Box<Expr>, Ident),
    /// `e?`: the value inside an `Option`'s `Some` or a `Result`'s `Ok`, or an early
    /// return of `None` or of the `Err` (decision 93).
    Try(Box<Expr>),
    Index(Box<Expr>, Box<Expr>),
    /// `a..b`, `a..`, `..b`, `..`, `a..=b`, `..=b` (an inclusive range always has an end).
    /// Only the whole index of an [`ExprKind::Index`] is parsed as a range (#10); its span
    /// starts at the index's `[`, where rustc locates a panic of the slicing. A lone `..`
    /// element of a tuple or of call arguments is parsed too, for the rest pattern of a
    /// destructuring assignment (`(a, ..) = t`); anywhere else it is a syntax error.
    Range(Option<Box<Expr>>, Option<Box<Expr>>, RangeEnd),
    /// `&e` or `&mut e`
    Ref {
        mutable: bool,
        expr: Box<Expr>,
    },
    /// `*e`
    Deref(Box<Expr>),
    Cast(Box<Expr>, Type),
    Block(Block),
    If {
        cond: Box<Expr>,
        then: Block,
        els: Option<Box<Expr>>,
    },
    While {
        cond: Box<Expr>,
        body: Block,
    },
    Loop {
        body: Block,
    },
    Break(Option<Box<Expr>>),
    Continue,
    Return(Option<Box<Expr>>),
    Struct {
        path: Path,
        fields: Vec<FieldInit>,
        /// The span of a trailing `..` with no base expression: only on the left of a
        /// destructuring assignment (`S { X: a, .. } = s`); anywhere else it is a syntax
        /// error.
        rest: Option<Span>,
    },
    /// `match scrutinee { arms }`
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<Arm>,
    },
    /// `let pat = expr`: only in the condition of an `if` or `while` or in a match guard,
    /// as the whole of it (`if let`, `while let`, `p if let q = e =>`) or as an operand of
    /// its `&&` chain (a let chain, edition 2024: [`Expr::let_chain`]).
    Let(Box<Pat>, Box<Expr>),
}

impl Expr {
    /// The operands of this `if`/`while` condition when it is a let chain (edition 2024): a
    /// `&&` chain with a `let` among its operands, `if let Some(x) = a && x > 0 && let
    /// Ok(y) = F(x)`, left to right. `None` for any other condition, a lone `let`
    /// included. The parser allows a `let` only on the outermost `&&` chain of a
    /// condition, so the operands are found without looking through parentheses.
    #[must_use]
    pub fn let_chain(&self) -> Option<Vec<&Expr>> {
        fn flatten<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>) {
            if let ExprKind::Binary(BinOp::And, l, r) = &e.kind {
                flatten(l, out);
                flatten(r, out);
            } else {
                out.push(e);
            }
        }
        if !matches!(self.kind, ExprKind::Binary(BinOp::And, ..)) {
            return None;
        }
        let mut operands = Vec::new();
        flatten(self, &mut operands);
        operands
            .iter()
            .any(|e| matches!(e.kind, ExprKind::Let(..)))
            .then_some(operands)
    }

    /// Block-like expressions end a statement without needing `;`.
    #[must_use]
    pub fn is_block_like(&self) -> bool {
        matches!(
            self.kind,
            ExprKind::Block(_)
                | ExprKind::If { .. }
                | ExprKind::While { .. }
                | ExprKind::Loop { .. }
                | ExprKind::Match { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldInit {
    pub name: Ident,
    pub value: Expr,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lit {
    Int {
        value: u128,
        suffix: Option<IntSuffix>,
    },
    /// The source text is kept so printing is exact; the value is decoded by later phases.
    Float {
        text: String,
        suffix: Option<FloatSuffix>,
    },
    Bool(bool),
    Char(char),
    Str(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnOp {
    /// `-`
    Neg,
    /// `!`
    Not,
}

impl UnOp {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Neg => "-",
            Self::Not => "!",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl BinOp {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Rem => "%",
            Self::And => "&&",
            Self::Or => "||",
            Self::BitAnd => "&",
            Self::BitOr => "|",
            Self::BitXor => "^",
            Self::Shl => "<<",
            Self::Shr => ">>",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
        }
    }

    #[must_use]
    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge
        )
    }

    /// Whether it is `<<` or `>>`, whose operands may be of two types.
    #[must_use]
    pub fn is_shift(self) -> bool {
        matches!(self, Self::Shl | Self::Shr)
    }

    /// Binding power, higher binds tighter. Mirrors Rust's precedence table.
    #[must_use]
    pub fn precedence(self) -> u8 {
        match self {
            Self::Or => 1,
            Self::And => 2,
            Self::Eq | Self::Ne | Self::Lt | Self::Le | Self::Gt | Self::Ge => 3,
            Self::BitOr => 4,
            Self::BitXor => 5,
            Self::BitAnd => 6,
            Self::Shl | Self::Shr => 7,
            Self::Add | Self::Sub => 8,
            Self::Mul | Self::Div | Self::Rem => 9,
        }
    }
}

/// Precedence of `as`, above every binary operator.
pub const CAST_PRECEDENCE: u8 = 10;
/// Precedence of prefix operators, above `as`.
pub const UNARY_PRECEDENCE: u8 = 11;

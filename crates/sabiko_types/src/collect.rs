//! Collects item signatures: function types, struct shapes and constant types. Runs
//! before any body is checked so bodies may refer to items in any order.

use sabiko_ast::{ItemKind, NodeId, SelfKind, SourceFile, StructKind, Type, TypeKind, VariantData};
use sabiko_diagnostics::{Diagnostic, DiagnosticSink, ErrorCode};
use sabiko_resolve::{
    Builtin, CoreItem, DefId, DefKind, LangItem, OpTrait, PrimTy, Res, ResolveResults,
};
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_span::Span;

use crate::assoc::BoundPaths;
use crate::traits::{
    may_be_same, meet, Binding, BuiltinTrait, Goal, Meet, Predicate, Solution, Stuck,
};
use crate::ty::{Mutability, Ty};

/// What lowering a type written in a signature needs besides the resolver's tables: the
/// evaluated lengths of its array types, keyed by the length expression's node (a length
/// missing here failed to evaluate, and was reported), the type each trait `impl` block
/// is for, which `Self` names in it, and what each associated type path (`T::Item`)
/// names, keyed by the type's node ([`crate::assoc`]).
#[derive(Clone, Debug, Default)]
pub(crate) struct ArrayLens {
    lens: HashMap<NodeId, u64>,
    impl_self: HashMap<DefId, Ty>,
    assoc: HashMap<NodeId, Ty>,
    missing: MissingLen,
}

/// What an array whose length is missing in [`ArrayLens`] is lowered to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum MissingLen {
    #[default]
    Error,
    /// An array of [`UNKNOWN_LEN`] elements: the header of a block that may match a type once
    /// the length is known.
    Unknown,
    /// The same, and so is every length but a literal: what is known of a header before any
    /// constant is evaluated.
    UnknownButLiterals,
}

/// The length that stands for one not known yet in [`Unknowns`], and only there.
pub(crate) const UNKNOWN_LEN: u64 = u64::MAX;

impl ArrayLens {
    pub(crate) fn get(&self, len: &sabiko_ast::Expr) -> Option<u64> {
        let literal = matches!(
            crate::check::strip_parens(len).kind,
            sabiko_ast::ExprKind::Lit(_)
        );
        match (self.missing, self.lens.get(&len.id)) {
            (MissingLen::UnknownButLiterals, _) if !literal => Some(UNKNOWN_LEN),
            (MissingLen::Error, None) => None,
            (_, n) => Some(n.copied().unwrap_or(UNKNOWN_LEN)),
        }
    }

    pub(crate) fn insert(&mut self, len: NodeId, n: u64) {
        self.lens.insert(len, n);
    }

    /// How many lengths there are.
    pub(crate) fn count(&self) -> usize {
        self.lens.len()
    }

    /// Takes from `items` the types `Self` names in the trait `impl` blocks, and what the
    /// associated type paths name.
    pub(crate) fn set_names(&mut self, items: &ItemTypes) {
        self.impl_self.clone_from(&items.sig_cx.impl_self);
        self.assoc.clone_from(&items.sig_cx.assoc);
    }

    pub(crate) fn has_assoc(&self, node: NodeId) -> bool {
        self.assoc.contains_key(&node)
    }

    pub(crate) fn insert_assoc(&mut self, node: NodeId, ty: Ty) {
        self.assoc.insert(node, ty);
    }

    /// The type of the trait `impl` block `def`; an error type for one without.
    pub(crate) fn impl_self(&self, def: DefId) -> Ty {
        self.impl_self.get(&def).cloned().unwrap_or(Ty::Error)
    }
}

/// The type parameters of a trait `impl` block, then its type and its trait's arguments.
type Header = (Vec<DefId>, Vec<Ty>);

/// A trait `impl` block while lengths are unknown.
struct Block {
    /// Whether its header and bounds hold no unknown length.
    known: bool,
    generics: Vec<DefId>,
    header: Vec<Ty>,
    /// The header with every length unknown that is not written as a literal.
    written: Vec<Ty>,
}

/// Whether two of `blocks`, of one trait, may overlap by a length that is not known: whether
/// rustc's coherence check needs the length. It first compares the headers as written and,
/// where they may be the same, relates them.
fn overlap_is_unknown(blocks: &[Block]) -> bool {
    // Two structs are never the same, so the blocks are compared by theirs.
    let head = |b: &Block| match &b.header[0] {
        Ty::Adt(def, _) => Some(*def),
        _ => None,
    };
    let mut by_head: HashMap<Option<DefId>, Vec<&Block>> = HashMap::default();
    for block in blocks {
        by_head.entry(head(block)).or_default().push(block);
    }
    let of = |key| by_head.get(&key).map_or(&[][..], Vec::as_slice);
    blocks.iter().filter(|a| !a.known).any(|a| {
        let own = head(a);
        let others = if own.is_none() {
            blocks.iter().collect()
        } else {
            [of(own), of(None)].concat()
        };
        others.into_iter().any(|b| {
            let any = |p: DefId| a.generics.contains(&p) || b.generics.contains(&p);
            let mut written = a.written.iter().zip(&b.written);
            if std::ptr::eq(a, b) || !written.all(|(x, y)| may_be_same(x, y, &any)) {
                return false;
            }
            let vars = [a.generics.as_slice(), &b.generics].concat();
            let mut subst = HashMap::default();
            let each = a.header.iter().zip(&b.header);
            let first = each
                .map(|(x, y)| meet(x, y, &vars, &mut subst))
                .find(|m| *m != Meet::Same);
            first == Some(Meet::Unknown)
        })
    })
}

/// The signatures that hold the type of an array whose length is still to be evaluated (or
/// failed), while [`crate::signature_lens`] evaluates the lengths, and whether an answer
/// was drawn from one of them: it may be another once the length is known, so nothing that
/// depends on it is kept. Empty in the signatures the program is checked against.
#[derive(Clone, Debug, Default)]
struct Unknowns {
    /// The traits (defaults and supertraits), the trait `impl` blocks (their type) and the
    /// functions and constants (the bounds in scope).
    defs: HashSet<DefId>,
    /// The headers of the trait `impl` blocks, by trait, an array of unknown length being
    /// one of [`UNKNOWN_LEN`] elements.
    impls: HashMap<DefId, Vec<Header>>,
    /// The traits with two blocks whose headers may be the same by an unknown length:
    /// whether they overlap is not known, so the value of none of its constants is. (rustc
    /// checks a trait's coherence before it reads one, E0391 where that needs the value;
    /// not before it proves a bound.)
    incoherent: HashSet<DefId>,
    read: std::cell::Cell<bool>,
}

/// Whether `Print`/`PrintLine` accept a value of type `ty`: every integer and float
/// primitive, `bool`, `char` and `&str` (either mutability). The runtime library has one
/// overload per printable type.
#[must_use]
pub fn is_printable(ty: &Ty) -> bool {
    match ty {
        Ty::Prim(p) => *p != PrimTy::Str,
        Ty::Ref(_, inner) => **inner == Ty::Prim(PrimTy::Str),
        _ => false,
    }
}

/// How many references a `Print`/`PrintLine` argument of type `ty` is printed through:
/// `Some(0)` for a printable value, `Some(n)` for `n` references to one (`&i32`, `&&str`,
/// `&mut f64`: rustc's `impl<T: Display> Display for &T` and `&mut T`, #26), `None` when
/// nothing printable is behind it. The argument is dereferenced that many times when the
/// call is lowered.
#[must_use]
pub fn print_derefs(ty: &Ty) -> Option<usize> {
    let mut ty = ty;
    let mut n = 0;
    loop {
        if is_printable(ty) {
            return Some(n);
        }
        let Ty::Ref(_, inner) = ty else {
            return None;
        };
        ty = inner;
        n += 1;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnSig {
    /// The type parameters, in declaration order; empty unless the function is generic.
    /// `inputs` and `output` mention them as `Ty::Param`.
    pub generics: Vec<DefId>,
    /// The parameter types, the receiver's (`P`, `&P` or `&mut P`) first for a method.
    pub inputs: Vec<Ty>,
    pub output: Ty,
    /// How a method takes its receiver, `inputs[0]`; `None` for a function without a
    /// `self` parameter.
    pub self_kind: Option<SelfKind>,
    /// Span of the whole `fn` header's name, for "function defined here" labels.
    pub name_span: Span,
    /// Spans of the parameters, for arity diagnostics.
    pub param_spans: Vec<Span>,
}

impl FnSig {
    /// The parameter types with the type parameters replaced by `args`, the generic
    /// arguments of a call (one per parameter in `generics`).
    #[must_use]
    pub fn inputs_with(&self, args: &[Ty]) -> Vec<Ty> {
        self.inputs
            .iter()
            .map(|t| t.subst(&self.generics, args))
            .collect()
    }

    /// The return type with the type parameters replaced by `args`.
    #[must_use]
    pub fn output_with(&self, args: &[Ty]) -> Ty {
        self.output.subst(&self.generics, args)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldDef {
    pub name: String,
    pub ty: Ty,
    /// Whether its type is written as the name of a scalar type but `isize` and `usize`:
    /// a derived `eq` compares such fields before the others (decision 131).
    pub scalar_name: bool,
    pub span: Span,
}

/// The traits a struct or enum derives (decisions 122, 131).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeriveSet {
    /// Where each trait is named in the derive, by [`BuiltinTrait`].
    spans: [Option<Span>; BuiltinTrait::ALL.len()],
    clone_copies: bool,
    partial_cmp_is_cmp: bool,
}

impl DeriveSet {
    #[must_use]
    pub fn contains(self, tr: BuiltinTrait) -> bool {
        self.span(tr).is_some()
    }

    /// The name of `tr` in the derive, where rustc locates the calls its method makes;
    /// `None` when it is not derived.
    #[must_use]
    pub fn span(self, tr: BuiltinTrait) -> Option<Span> {
        self.spans[tr as usize]
    }

    /// Whether the derived `clone` is `*self` and calls no field's `clone`: rustc's, for a
    /// type without type parameters whose `Copy` derive is in the attribute of its `Clone`
    /// derive or in one before it.
    #[must_use]
    pub fn clone_copies(self) -> bool {
        self.clone_copies
    }

    /// Whether the derived `partial_cmp` is `Some(self.cmp(other))` and calls no field's
    /// `partial_cmp`: rustc's, for a type without type parameters whose `Ord` derive is in
    /// the attribute of its `PartialOrd` derive or in one before it.
    #[must_use]
    pub fn partial_cmp_is_cmp(self) -> bool {
        self.partial_cmp_is_cmp
    }
}

/// A struct, or an enum (`variants` is `Some`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdtDef {
    pub name: String,
    /// The type parameters, in order; empty unless the type is generic. Field types
    /// mention them as `Ty::Param`: [`AdtDef::field_ty`] substitutes an instance's
    /// arguments.
    pub generics: Vec<DefId>,
    /// A struct's fields; empty for an enum, whose fields are its variants'.
    pub fields: Vec<FieldDef>,
    /// `struct S;`
    pub is_unit: bool,
    /// The traits it derives, each implemented when its type arguments implement it too
    /// (decision 86).
    pub derives: DeriveSet,
    pub span: Span,
    /// The variants of an enum, in declaration order; `None` for a struct.
    pub variants: Option<Vec<VariantDef>>,
}

impl AdtDef {
    /// The type `ty` of one of this type's fields, in the instance with generic arguments
    /// `args` (empty for a type that is not generic).
    #[must_use]
    pub fn field_ty(&self, ty: &Ty, args: &[Ty]) -> Ty {
        if self.generics.len() == args.len() {
            ty.subst(&self.generics, args)
        } else {
            // An error type's arguments (or a generic type named without them, already
            // reported).
            ty.subst(&self.generics, &vec![Ty::Error; self.generics.len()])
        }
    }

    /// The type itself at its own parameters, `def` its definition: what `Self` is in an
    /// inherent `impl` block.
    #[must_use]
    pub fn own_ty(&self, def: DefId) -> Ty {
        Ty::Adt(def, self.generics.iter().map(|&p| Ty::Param(p)).collect())
    }

    #[must_use]
    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }

    #[must_use]
    pub fn is_enum(&self) -> bool {
        self.variants.is_some()
    }

    /// The variants of an enum; empty for a struct.
    #[must_use]
    pub fn variants(&self) -> &[VariantDef] {
        self.variants.as_deref().unwrap_or(&[])
    }

    /// The variant at `index` of an enum.
    #[must_use]
    pub fn variant(&self, index: usize) -> &VariantDef {
        &self.variants()[index]
    }

    /// Every field of the value: a struct's fields, or every variant's fields.
    pub fn all_fields(&self) -> impl Iterator<Item = &FieldDef> {
        self.fields
            .iter()
            .chain(self.variants().iter().flat_map(|v| v.fields.iter()))
    }

    /// The type of every field ([`AdtDef::all_fields`]).
    pub fn all_field_tys(&self) -> impl Iterator<Item = &Ty> {
        self.all_fields().map(|f| &f.ty)
    }

    /// Whether every variant is a unit variant (and there is at least one): `as` casts the
    /// value to its discriminant.
    #[must_use]
    pub fn is_fieldless_enum(&self) -> bool {
        self.variants
            .as_ref()
            .is_some_and(|vs| vs.iter().all(|v| v.kind == VariantKind::Unit))
    }
}

/// How a variant is written: `A`, `B(T)` or `C { F: T }` (or a struct: unit or named).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VariantKind {
    Unit,
    Tuple,
    Named,
}

/// A trait of the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraitDef {
    pub name: String,
    /// Its `Self` type parameter, which its members' signatures mention.
    pub self_param: DefId,
    /// Its own type parameters, after `Self` (`T` of `trait From<T>`).
    pub params: Vec<DefId>,
    /// The default of each of `params`, if it has one (`Rhs = Self`), in terms of `Self`
    /// and the parameters before it.
    pub defaults: Vec<Option<Ty>>,
    /// The supertraits, as written: bounds of `Self`, in terms of it and `params`.
    pub supertraits: Vec<Predicate>,
    pub span: Span,
}

impl TraitDef {
    /// What its supertraits say of associated types of `Self` (`trait Sub: Sup<X = i32>`).
    pub(crate) fn bindings(&self) -> impl Iterator<Item = &Binding> {
        self.supertraits.iter().flat_map(|s| &s.bindings)
    }

    /// The trait's `Self` and own parameters, and what they stand for where `Self` is
    /// `self_ty` and the parameters are `args`.
    pub(crate) fn at(&self, self_ty: &Ty, args: &[Ty]) -> (Vec<DefId>, Vec<Ty>) {
        let params: Vec<DefId> = [self.self_param]
            .iter()
            .chain(&self.params)
            .copied()
            .collect();
        let mut subst: Vec<Ty> = std::iter::once(self_ty).chain(args).cloned().collect();
        subst.resize(params.len(), Ty::Error);
        (params, subst)
    }
}

/// A trait `impl` block whose trait resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImplDef {
    /// The block's definition (`DefKind::Impl`), its members' parent.
    pub def: DefId,
    pub trait_: DefId,
    /// The trait's arguments after `Self` (`A` of `impl From<A> for C`), defaults filled
    /// in.
    pub trait_args: Vec<Ty>,
    /// Its own type parameters, which `self_ty`, `trait_args` and `preds` mention.
    pub generics: Vec<DefId>,
    /// The type it implements the trait for.
    pub self_ty: Ty,
    /// Its bounds.
    pub preds: Vec<Predicate>,
    /// The places of the bounds' bindings, the bound's in `preds` and its own there, in the
    /// order of [`ImplDef::bindings`].
    pub(crate) binding_order: Vec<(usize, usize)>,
    /// The types it gives its trait's associated types (#117), normalised.
    pub types: Vec<BlockType>,
    /// From `impl` to the end of its type.
    pub span: Span,
}

/// `type Item = i32;` in a trait `impl` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockType {
    /// The trait's associated type.
    pub item: DefId,
    pub ty: Ty,
    /// The type as written.
    pub span: Span,
}

/// One variant of an enum.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantDef {
    /// The variant's own definition (`DefKind::Variant`).
    pub def: DefId,
    pub name: String,
    pub kind: VariantKind,
    /// Its fields; a tuple variant's are named `0`, `1`, ...
    pub fields: Vec<FieldDef>,
    /// The discriminant value, filled in after constant evaluation (decision 15): explicit,
    /// or one more than the previous variant's (0 for the first).
    pub discr: i128,
    /// Whether the discriminant derives from an explicit one (this variant's or an earlier
    /// variant's `= value`): rustc then computes a cast's value with a checked addition,
    /// which its constant-propagation lints see (decision 73).
    pub explicit_base: bool,
    pub span: Span,
}

/// Signatures of every item in the file, plus the compiler builtins.
#[derive(Clone, Debug, Default)]
pub struct ItemTypes {
    fn_sigs: HashMap<DefId, FnSig>,
    adts: HashMap<DefId, AdtDef>,
    const_tys: HashMap<DefId, Ty>,
    /// The builtins that were not shadowed by a user item (see
    /// [`sabiko_resolve::ResolveResults::builtin`]).
    builtins: HashMap<DefId, Builtin>,
    /// The `drop` method of the `impl Drop` block of each struct or enum (decision 86).
    drop_impls: HashMap<DefId, DefId>,
    /// The structs with drop glue: an `impl Drop` of their own or a field that has drop
    /// glue (decision 55).
    needs_drop: HashSet<DefId>,
    /// The fields through which each struct or enum holds itself by value ([`recursive_fields`]):
    /// empty in a program without E0206.
    recursive_fields: HashMap<DefId, HashSet<usize>>,
    traits: HashMap<DefId, TraitDef>,
    /// The trait of each trait member (function or constant).
    member_traits: HashMap<DefId, DefId>,
    /// The blocks reported as overlapping another (E0215) or as overflowing at a bound
    /// (E0353): an ambiguity or overflow they make is not reported again, as in rustc.
    conflicting: HashSet<DefId>,
    /// The trait `impl` blocks, in source order.
    impls: Vec<ImplDef>,
    /// Each block's index in `impls`, by its definition.
    impl_index: HashMap<DefId, usize>,
    /// The indices in `impls` of each trait's blocks, in source order.
    trait_impls: HashMap<DefId, Vec<usize>>,
    /// The traits with an `impl` block for a scalar ([`Self::has_scalar_impl`]).
    scalar_impls: HashSet<DefId>,
    /// The language traits (decision 86).
    lang: HashMap<LangItem, DefId>,
    /// The traits with impls that are rules of the solver, but the operators'.
    builtin_traits: HashMap<DefId, BuiltinTrait>,
    /// The operators' traits, whose impls for the primitives are rules of the solver too.
    op_traits: HashMap<DefId, OpTrait>,
    /// The bounds that hold in each function's signature and body: its own, its block's,
    /// and for a trait's member `Self: Trait<P..>`. Absent when there are none.
    param_envs: HashMap<DefId, Vec<Predicate>>,
    /// The bounds written on each function (and its inherent `impl` block), trait `impl`
    /// block and trait method, lowered (`sabiko_resolve::ResolveResults::predicates`).
    predicates: HashMap<DefId, Vec<Predicate>>,
    /// The bounds written in inherent `impl` blocks and their functions, each once
    /// (`sabiko_resolve::ResolveResults::inherent_bounds`).
    inherent_bounds: Vec<Predicate>,
    /// The lengths and `impl` types to lower the types written in bodies with.
    pub(crate) sig_cx: ArrayLens,
    /// What each trait reference elaborated so far implies (`ItemTypes::elaborate`).
    pub(crate) elaborated: crate::traits::ElaborationCache,
    /// Whether a trait says what an associated type of a supertrait is (`trait Sub: Sup<X =
    /// i32>`).
    pub(crate) supertraits_say_types: bool,
    /// A trait whose elaboration reached [`crate::traits::ELABORATION_BOUND`], which an
    /// acyclic supertrait graph cannot realistically reach: reported as an internal
    /// error rather than hanging.
    pub(crate) elaboration_cut: std::cell::Cell<Option<DefId>>,
    unknowns: Unknowns,
}

impl ItemTypes {
    /// The signature of a user function or of `Panic`. `Print` and `PrintLine` are
    /// overloaded over every printable type and have no signature: check
    /// [`ItemTypes::builtin`] first and use [`is_printable`] for their argument.
    #[must_use]
    pub fn fn_sig(&self, def: DefId) -> &FnSig {
        self.fn_sigs
            .get(&def)
            .unwrap_or_else(|| match self.builtins.get(&def) {
                Some(b) => panic!(
                "builtin `{}` is overloaded and has no `FnSig`; check `ItemTypes::builtin` first",
                b.name()
            ),
                None => panic!("no signature recorded for {def:?}"),
            })
    }

    /// `Some` when `def` is a compiler builtin. Same answer as
    /// `ResolveResults::builtin`, available to the phases that only hold the type tables.
    #[must_use]
    pub fn builtin(&self, def: DefId) -> Option<Builtin> {
        self.builtins.get(&def).copied()
    }

    #[must_use]
    pub fn adt(&self, def: DefId) -> &AdtDef {
        &self.adts[&def]
    }

    /// The field types of the struct `ty`, or of its variant `variant` when it is an enum,
    /// at `ty`'s generic arguments. Empty for any other type.
    #[must_use]
    pub fn field_tys(&self, ty: &Ty, variant: Option<usize>) -> Vec<Ty> {
        let Ty::Adt(def, args) = ty else {
            return Vec::new();
        };
        let adt = self.adt(*def);
        let fields = match variant {
            Some(v) => &adt.variant(v).fields,
            None => &adt.fields,
        };
        fields.iter().map(|f| adt.field_ty(&f.ty, args)).collect()
    }

    /// The enum a type names, if it is one.
    #[must_use]
    pub fn as_enum(&self, ty: &Ty) -> Option<&AdtDef> {
        match ty {
            Ty::Adt(def, _) => self.adts.get(def).filter(|a| a.is_enum()),
            _ => None,
        }
    }

    pub(crate) fn set_discriminants(&mut self, adt: DefId, discrs: &[i128]) {
        if let Some(variants) = self.adts.get_mut(&adt).and_then(|a| a.variants.as_mut()) {
            for (v, &d) in variants.iter_mut().zip(discrs) {
                v.discr = d;
            }
        }
    }

    #[must_use]
    pub fn const_ty(&self, def: DefId) -> &Ty {
        &self.const_tys[&def]
    }

    /// The `drop` function of the struct `adt`'s `impl Drop`, if it has one.
    #[must_use]
    pub fn drop_impl(&self, adt: DefId) -> Option<DefId> {
        self.drop_impls.get(&adt).copied()
    }

    /// The trait `def`, if it is one.
    #[must_use]
    pub fn trait_def(&self, def: DefId) -> Option<&TraitDef> {
        self.read_unknown_def(def);
        self.traits.get(&def)
    }

    /// The number of the trait `tr`'s own parameters, after `Self`.
    #[must_use]
    pub fn trait_param_count(&self, tr: DefId) -> usize {
        // Known whatever its defaults are, so no read of a type not known yet.
        self.traits.get(&tr).map_or(0, |t| t.params.len())
    }

    /// Whether the block `def` was reported as overlapping or overflowing (E0215,
    /// E0353).
    #[must_use]
    pub fn is_reported_impl(&self, def: DefId) -> bool {
        self.conflicting.contains(&def)
    }

    /// The trait whose member `def` is, if it is one.
    #[must_use]
    pub fn trait_of_member(&self, def: DefId) -> Option<DefId> {
        self.member_traits.get(&def).copied()
    }

    /// The trait `impl` blocks of the trait `tr`, in source order.
    pub fn impls_of(&self, tr: DefId) -> impl Iterator<Item = &ImplDef> {
        self.trait_impls
            .get(&tr)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|&i| &self.impls[i])
    }

    /// Whether an `impl` block of the trait `tr` is for a scalar (`impl PartialEq<K> for
    /// i32`), which then has more than its built-in impl.
    #[must_use]
    pub fn has_scalar_impl(&self, tr: DefId) -> bool {
        self.scalar_impls.contains(&tr)
    }

    /// The trait `impl` block `def`, if it was collected (its trait resolved and its
    /// header was accepted).
    #[must_use]
    pub fn impl_def(&self, def: DefId) -> Option<&ImplDef> {
        self.impl_index.get(&def).map(|&i| &self.impls[i])
    }

    /// The type `Self` names in the trait `impl` block `def` (an error type when its trait
    /// did not resolve, or it is not one).
    #[must_use]
    pub fn impl_self_ty(&self, def: DefId) -> Ty {
        self.read_unknown_def(def);
        self.sig_cx.impl_self(def)
    }

    /// Finds the signatures with types not known yet and starts to record the answers
    /// drawn from them ([`ItemTypes::read_unknown`]).
    pub(crate) fn track_unknowns(
        &mut self,
        file: &SourceFile,
        resolve: &ResolveResults,
        lens: &ArrayLens,
    ) {
        let unknown = |preds: &[Predicate]| {
            preds
                .iter()
                .any(|p| p.self_ty.references_error() || p.types().any(Ty::references_error))
        };
        let mut unknowns = Unknowns::default();
        for (&def, tr) in &self.traits {
            let mut types = tr.supertraits.iter().flat_map(Predicate::types);
            if types.any(Ty::references_error)
                || tr.defaults.iter().flatten().any(Ty::references_error)
            {
                unknowns.defs.insert(def);
            }
        }
        for (&def, env) in &self.param_envs {
            if unknown(env) {
                unknowns.defs.insert(def);
            }
        }
        let mut shapes = lens.clone();
        shapes.missing = MissingLen::Unknown;
        let mut written = lens.clone();
        written.missing = MissingLen::UnknownButLiterals;
        // Every trait `impl` block, by trait, and which of them are not known.
        let mut blocks: HashMap<DefId, Vec<Block>> = HashMap::default();
        for item in &file.items {
            let (ItemKind::Impl(imp), Some(def)) = (&item.kind, resolve.item_def(item.id)) else {
                continue;
            };
            let self_ty = self.sig_cx.impl_self.get(&def).unwrap_or(&Ty::Error);
            if self_ty.references_error() {
                unknowns.defs.insert(def);
            }
            let (Some(tr), Some(tr_ref)) = (resolve.impl_trait(def), &imp.trait_ref) else {
                continue;
            };
            // A block with an error type may have been left out.
            let known = self.impl_def(def).is_some_and(|imp| {
                !imp.self_ty.references_error()
                    && !imp.trait_args.iter().any(Ty::references_error)
                    && !unknown(&imp.preds)
            });
            let header = |shapes: &mut ArrayLens| -> Vec<Ty> {
                let self_ty = lower_sig_type(&imp.self_ty, resolve, shapes);
                shapes.impl_self.insert(def, self_ty.clone());
                let args = lower_trait_args(self, tr, tr_ref, &self_ty, resolve, shapes);
                std::iter::once(self_ty).chain(args).collect()
            };
            blocks.entry(tr).or_default().push(Block {
                known,
                generics: resolve.generics(def).to_vec(),
                header: header(&mut shapes),
                written: header(&mut written),
            });
        }
        for (tr, mut blocks) in blocks {
            if blocks.iter().all(|b| b.known) {
                continue;
            }
            if overlap_is_unknown(&blocks) {
                unknowns.incoherent.insert(tr);
            }
            blocks.retain(|b| !b.known);
            let headers = blocks.into_iter().map(|b| (b.generics, b.header));
            unknowns.impls.insert(tr, headers.collect());
        }
        self.unknowns = unknowns;
    }

    /// Whether an answer was drawn from a signature not known yet since
    /// [`ItemTypes::forget_unknown_reads`].
    pub(crate) fn read_unknown(&self) -> bool {
        self.unknowns.read.get()
    }

    pub(crate) fn forget_unknown_reads(&self) {
        self.unknowns.read.set(false);
    }

    /// Records an answer drawn from a type not known yet.
    pub(crate) fn note_unknown(&self) {
        self.unknowns.read.set(true);
    }

    pub(crate) fn read_unknown_def(&self, def: DefId) {
        if self.unknowns.defs.contains(&def) {
            self.note_unknown();
        }
    }

    /// Whether `tr` has `impl` blocks whose header or bounds are not known yet.
    pub(crate) fn has_unknown_impls(&self, tr: DefId) -> bool {
        self.unknowns.impls.contains_key(&tr)
    }

    /// Records that the `impl` blocks of `tr` are searched for one that matches `header`
    /// (the type, then the trait's arguments), whose parameters `vars` stand for any type:
    /// the answer is not known when one of them may, by what is known of its header.
    pub(crate) fn read_unknown_impls(&self, tr: DefId, header: &[&Ty], vars: &[DefId]) {
        let Some(blocks) = self.unknowns.impls.get(&tr) else {
            return;
        };
        let may_match = |(generics, block): &Header| {
            let any = |p: DefId| generics.contains(&p) || vars.contains(&p);
            block
                .iter()
                .zip(header)
                .all(|(a, b)| may_be_same(a, b, &any))
        };
        if blocks.iter().any(may_match) {
            self.note_unknown();
        }
    }

    /// Records that the value of a constant of the trait `tr` is read.
    pub(crate) fn read_unknown_coherence(&self, tr: DefId) {
        if self.unknowns.incoherent.contains(&tr) {
            self.note_unknown();
        }
    }

    /// The definitions with an associated type in the types of a bound in scope, in
    /// order.
    pub(crate) fn assoc_bounded(&self) -> Vec<DefId> {
        let mut out: Vec<DefId> = self
            .param_envs
            .iter()
            .filter(|(_, env)| env.iter().any(|p| p.types().any(Ty::has_assoc)))
            .map(|(&def, _)| def)
            .collect();
        out.sort_unstable();
        out
    }

    /// Replaces the bounds in scope of `def`, and with them its own, which come first.
    pub(crate) fn set_param_env(&mut self, def: DefId, env: Vec<Predicate>) {
        if let Some(own) = self.predicates.get_mut(&def) {
            let count = own.len();
            own.clone_from_slice(&env[..count]);
            if let Some(&i) = self.impl_index.get(&def) {
                self.impls[i].preds.clone_from(own);
            }
        }
        self.param_envs.insert(def, env);
    }

    /// The type each trait `impl` block gives each associated type: the block, the
    /// trait's item, the type and its span.
    pub(crate) fn block_types(&self) -> impl Iterator<Item = (DefId, &BlockType)> {
        self.impls
            .iter()
            .flat_map(|imp| imp.types.iter().map(|t| (imp.def, t)))
    }

    /// Sets the type of an associated type in the trait `impl` block `block`, which was
    /// left out if it is unknown here (reported).
    pub(crate) fn set_block_type(&mut self, block: DefId, new: BlockType) {
        let Some(&i) = self.impl_index.get(&block) else {
            return;
        };
        let types = &mut self.impls[i].types;
        match types.iter_mut().find(|t| t.item == new.item) {
            Some(old) => *old = new,
            None => types.push(new),
        }
    }

    pub(crate) fn sig_mut(&mut self, def: DefId) -> Option<&mut FnSig> {
        self.fn_sigs.get_mut(&def)
    }

    pub(crate) fn const_ty_mut(&mut self, def: DefId) -> Option<&mut Ty> {
        self.const_tys.get_mut(&def)
    }

    /// The bounds that hold in the signature and body of the function `def`, or in the
    /// trait `impl` block `def` and its types.
    #[must_use]
    pub fn param_env(&self, def: DefId) -> &[Predicate] {
        self.read_unknown_def(def);
        self.param_envs.get(&def).map_or(&[], Vec::as_slice)
    }

    /// The bounds written on a function (and its inherent `impl` block), a trait `impl`
    /// block or a trait method; not the implied `Self: Trait` of a trait's members.
    #[must_use]
    pub fn predicates(&self, def: DefId) -> &[Predicate] {
        self.predicates.get(&def).map_or(&[], Vec::as_slice)
    }

    /// Whether a value of `ty` has drop glue: a struct or enum with an `impl Drop`, or a
    /// struct, enum or tuple with a field (element) that has drop glue. References,
    /// primitives, `()` and `Copy` types never do. A field through which a type holds
    /// itself (E0206) is passed over: its instances may never end (`enum L<T> {
    /// A(L<W<T>>) }`, #199), and without those fields no type reaches itself. A type
    /// parameter counts as having drop glue; [`Self::needs_drop_in`] looks at its bounds.
    #[must_use]
    pub fn needs_drop(&self, ty: &Ty) -> bool {
        self.needs_drop_where(ty, &|_| true)
    }

    /// Whether a value of `ty` may have drop glue where the bounds `env` hold: a type
    /// parameter with a `Copy` bound has none.
    #[must_use]
    pub fn needs_drop_in(&self, ty: &Ty, env: &[Predicate]) -> bool {
        self.needs_drop_where(ty, &|open| !self.is_copy_in(open, env))
    }

    /// [`Self::needs_drop`], with `open` for type parameters and associated types.
    fn needs_drop_where(&self, ty: &Ty, open: &dyn Fn(&Ty) -> bool) -> bool {
        match ty {
            Ty::Adt(def, args) if args.is_empty() => self.needs_drop.contains(def),
            // An instance of a generic type: its own `impl Drop`, or a field that needs drop
            // at these arguments.
            Ty::Adt(def, args) => {
                if self.drop_impls.contains_key(def) {
                    return true;
                }
                let Some(adt) = self.adts.get(def) else {
                    return false;
                };
                // A plain loop: a chain of types recurses here once per link, and iterator
                // adapters made its frame half as large again.
                for (k, t) in adt.all_field_tys().enumerate() {
                    if !self.is_recursive_field(*def, k)
                        && self.needs_drop_where(&adt.field_ty(t, args), open)
                    {
                        return true;
                    }
                }
                false
            }
            Ty::Tuple(elems) => elems.iter().any(|e| self.needs_drop_where(e, open)),
            // An empty array holds nothing to drop, as in rustc.
            Ty::Array(elem, n) => *n > 0 && self.needs_drop_where(elem, open),
            // It may be instantiated with a type that has drop glue, so a generic body
            // drops it, as rustc's does; monomorphisation removes the drops an instance
            // does not need (decision 82).
            Ty::Param(_) | Ty::Assoc(_) => open(ty),
            _ => false,
        }
    }

    /// Whether `def` holds itself by value through its field `index`, among
    /// [`AdtDef::all_field_tys`] (reported, E0206).
    fn is_recursive_field(&self, def: DefId, index: usize) -> bool {
        self.recursive_fields
            .get(&def)
            .is_some_and(|fields| fields.contains(&index))
    }

    /// The struct or enum `def`, if it is one.
    pub(crate) fn adt_def(&self, def: DefId) -> Option<&AdtDef> {
        self.adts.get(&def)
    }

    /// The definition of a language trait (decision 86).
    #[must_use]
    pub fn lang_item(&self, item: LangItem) -> Option<DefId> {
        self.lang.get(&item).copied()
    }

    /// Which operator's trait `def` is, if any.
    #[must_use]
    pub fn op_trait(&self, def: DefId) -> Option<OpTrait> {
        self.op_traits.get(&def).copied()
    }

    /// Which of the traits that can be derived, with built-in impls, `def` is, if any.
    #[must_use]
    pub fn builtin_trait(&self, def: DefId) -> Option<BuiltinTrait> {
        self.builtin_traits.get(&def).copied()
    }

    /// The definition of a trait with built-in impls.
    #[must_use]
    pub fn builtin_trait_def(&self, tr: BuiltinTrait) -> Option<DefId> {
        self.builtin_traits
            .iter()
            .find_map(|(&def, &t)| (t == tr).then_some(def))
    }

    /// Which language trait `def` is, if any.
    #[must_use]
    pub fn lang_of(&self, def: DefId) -> Option<LangItem> {
        self.lang
            .iter()
            .find_map(|(&item, &d)| (d == def).then_some(item))
    }
}

/// Reads `#[derive(...)]` attributes (decisions 86, 131); a trait the compiler cannot derive
/// is E0107. One derived twice conflicts with itself (E0215, rustc's E0119).
fn derives(
    item: &sabiko_ast::Item,
    def: DefId,
    resolve: &ResolveResults,
    sink: &mut DiagnosticSink,
) -> DeriveSet {
    let mut set = DeriveSet::default();
    for attr in &item.attrs {
        if !attr.path.is_single() || attr.path.segments[0].name != "derive" {
            continue;
        }
        let list = attr
            .args
            .trim()
            .trim_start_matches('(')
            .trim_end_matches(')');
        let before = set;
        // Where the next name starts, in the file (the args are its text).
        let opened = attr.args.len() - attr.args.trim_start_matches('(').len();
        let mut next = attr.args_span.start as usize + opened;
        for part in list.split(',') {
            let derived = part.trim();
            let start = next + part.len() - part.trim_start().len();
            next += part.len() + 1;
            if derived.is_empty() {
                continue;
            }
            let Some(tr) = (BuiltinTrait::ALL.into_iter()).find(|t| t.name() == derived) else {
                sink.emit(
                    Diagnostic::error(
                        ErrorCode::UNSUPPORTED_SYNTAX,
                        format!("not yet supported: `#[derive({derived})]`"),
                    )
                    .with_label(attr.span, "this trait cannot be derived yet")
                    .with_note("`Copy`, `Clone`, `PartialEq`, `Eq`, `PartialOrd` and `Ord` can be derived; see docs/PLAN.md"),
                );
                continue;
            };
            if set.contains(tr) {
                sink.emit(
                    conflicting_derive(derived, &resolve.def(def).name)
                        .with_label(attr.span, format!("`{derived}` is derived twice")),
                );
                continue;
            }
            let at = |offset| u32::try_from(offset).expect("source files are below 4 GiB");
            let (start, end) = (at(start), at(start + derived.len()));
            set.spans[tr as usize] = Some(Span::new(attr.args_span.file, start, end));
        }
        // rustc's derives of `Clone` and `PartialOrd` see the traits derived so far.
        let generic = !resolve.generics(def).is_empty();
        let seen = |set: DeriveSet, tr, other| {
            !before.contains(tr) && set.contains(tr) && set.contains(other) && !generic
        };
        set.clone_copies |= seen(set, BuiltinTrait::Clone, BuiltinTrait::Copy);
        set.partial_cmp_is_cmp |= seen(set, BuiltinTrait::PartialOrd, BuiltinTrait::Ord);
    }
    set
}

/// E0215 (rustc's E0119) for a derive of the trait `derived` for the type `adt`.
fn conflicting_derive(derived: &str, adt: &str) -> Diagnostic {
    Diagnostic::error(
        ErrorCode::CONFLICTING_IMPLS,
        format!("conflicting implementations of trait `{derived}` for type `{adt}`"),
    )
}

/// References inside struct fields (also inside a tuple-typed field) need lifetime
/// parameters, which arrive in Phase 9.
fn check_no_reference(ty: &Ty, span: Span, sink: &mut DiagnosticSink) {
    if ty.has_ref() {
        sink.emit(
            Diagnostic::error(
                ErrorCode::UNSUPPORTED_SYNTAX,
                "not yet supported: references in struct fields",
            )
            .with_label(
                span,
                "a struct holding a reference needs a lifetime parameter",
            )
            .with_note("planned for Phase 9; see docs/PLAN.md"),
        );
    }
}

/// The fields of a struct or a struct variant; the resolver reported duplicate names, and
/// the first of each is kept.
fn lower_fields(
    fields: &[sabiko_ast::FieldDef],
    resolve: &ResolveResults,
    lens: &ArrayLens,
    sink: &mut DiagnosticSink,
) -> Vec<FieldDef> {
    let mut out = Vec::new();
    let mut seen = HashSet::default();
    for f in fields {
        if !seen.insert(f.name.name.as_str()) {
            continue;
        }
        out.push(field_def(
            f.name.name.clone(),
            &f.ty,
            f.span,
            resolve,
            lens,
            sink,
        ));
    }
    out
}

fn field_def(
    name: String,
    ty: &Type,
    span: Span,
    resolve: &ResolveResults,
    lens: &ArrayLens,
    sink: &mut DiagnosticSink,
) -> FieldDef {
    let lowered = lower_sig_type(ty, resolve, lens);
    check_sized(&lowered, ty.span, sink);
    check_no_reference(&lowered, ty.span, sink);
    FieldDef {
        name,
        ty: lowered,
        scalar_name: is_scalar_name(ty),
        span,
    }
}

/// Whether `ty` is written as the name of a scalar type, without parentheses, that rustc's
/// derives take for one: all but `isize` and `usize`. (`()` is another, which never
/// differs, and so is a reference to one, for when fields may hold references, Phase 9.)
fn is_scalar_name(ty: &Type) -> bool {
    match &ty.kind {
        TypeKind::Path(path) if path.is_single() && path.span == ty.span => {
            PrimTy::from_name(&path.segments[0].name)
                .is_some_and(|p| !matches!(p, PrimTy::Isize | PrimTy::Usize | PrimTy::Str))
        }
        _ => false,
    }
}

/// Lowers a syntactic type to a semantic one. `Infer` becomes `Error` here: this is only
/// used for signatures, where the resolver already rejected `_`. An array length comes
/// from `lens`; one that failed to evaluate makes the array an error type.
pub(crate) fn lower_sig_type(ty: &Type, resolve: &ResolveResults, lens: &ArrayLens) -> Ty {
    match &ty.kind {
        TypeKind::Path(path) => lower_path_type(ty, path, resolve, lens, &mut |t| {
            lower_sig_type(t, resolve, lens)
        }),
        TypeKind::Ref { mutable, inner } => Ty::Ref(
            Mutability::from_bool(*mutable),
            Box::new(lower_sig_type(inner, resolve, lens)),
        ),
        TypeKind::Unit => Ty::Unit,
        TypeKind::Tuple(elems) => Ty::Tuple(
            elems
                .iter()
                .map(|t| lower_sig_type(t, resolve, lens))
                .collect::<Vec<_>>()
                .into(),
        ),
        TypeKind::Array(elem, len) => {
            let elem = lower_sig_type(elem, resolve, lens);
            match lens.get(len) {
                Some(n) if !elem.is_error() => Ty::Array(Box::new(elem), n),
                _ => Ty::Error,
            }
        }
        TypeKind::Slice(elem) => Ty::Slice(Box::new(lower_sig_type(elem, resolve, lens))),
        TypeKind::Infer => Ty::Error,
        TypeKind::Never => Ty::Never,
    }
}

/// The type the path type `ty` (`path`) names, its generic arguments lowered by
/// `lower_arg`: the signature's lowering or a body's (#137).
pub(crate) fn lower_path_type(
    ty: &Type,
    path: &sabiko_ast::Path,
    resolve: &ResolveResults,
    lens: &ArrayLens,
    lower_arg: &mut dyn FnMut(&Type) -> Ty,
) -> Ty {
    match resolve.res(ty.id) {
        Res::Prim(p) => Ty::Prim(p),
        Res::Def(d) if resolve.def(d).kind == DefKind::TyParam => Ty::Param(d),
        // `Self` in a trait `impl` block.
        Res::Def(d) if resolve.def(d).kind == DefKind::Impl => {
            lens.impl_self.get(&d).cloned().unwrap_or(Ty::Error)
        }
        Res::Def(d) => adt_type(d, path, resolve, lower_arg),
        Res::AssocTy => lens.assoc.get(&ty.id).cloned().unwrap_or(Ty::Error),
        Res::Local(_) => unreachable!("locals never resolve in type position"),
        Res::Err => Ty::Error,
    }
}

/// The struct or enum `adt` named by `path` in a type: with the path's generic arguments,
/// lowered by `lower`, or with its own parameters for `Self` inside its `impl` block. An
/// error type when the arguments are missing or of the wrong number (the resolver
/// reported it).
pub(crate) fn adt_type(
    adt: DefId,
    path: &sabiko_ast::Path,
    resolve: &ResolveResults,
    lower: &mut dyn FnMut(&Type) -> Ty,
) -> Ty {
    let generics = resolve.generics(adt);
    if generics.is_empty() {
        return Ty::adt(adt);
    }
    if path.last().name == "Self" {
        return Ty::Adt(adt, generics.iter().map(|&p| Ty::Param(p)).collect());
    }
    match path.args_of(path.segments.len() - 1) {
        Some(written) if written.args.len() == generics.len() => {
            Ty::Adt(adt, written.args.iter().map(lower).collect())
        }
        _ => Ty::Error,
    }
}

/// A value of type `ty` must be sized, and so must every type `ty` contains where
/// `Sized` is required (see [`check_well_formed`]): `str` and `[T]` are only valid behind
/// a reference. Reports the first unsized type and returns `false` if there is one.
pub(crate) fn check_sized(ty: &Ty, span: Span, sink: &mut DiagnosticSink) -> bool {
    report_unsized(unsized_in(ty), span, sink)
}

/// Every type inside `ty` that must be sized is ([`unsized_within`]). Reports the first
/// unsized type and returns `false` if there is one.
pub(crate) fn check_well_formed(ty: &Ty, span: Span, sink: &mut DiagnosticSink) -> bool {
    report_unsized(unsized_within(ty), span, sink)
}

fn report_unsized(part: Option<&Ty>, span: Span, sink: &mut DiagnosticSink) -> bool {
    if let Some(part) = part {
        sink.emit(unsized_error(part, span));
    }
    part.is_none()
}

/// The first unsized type in the type `ty` of a value.
pub(crate) fn unsized_in(ty: &Ty) -> Option<&Ty> {
    if crate::traits::is_unsized(ty) {
        return Some(ty);
    }
    unsized_within(ty)
}

/// The first unsized type inside `ty` where a sized one must be: a tuple's elements, an
/// array's or a slice's element, and every generic argument of a struct or enum (each type
/// parameter is `Sized`; there is no `?Sized`), at any depth, behind references too
/// (`&W<[i32]>`, #137). `ty` itself may be unsized (the referent of a reference, an `impl`
/// block's type). One structural walk for every position a type is written in.
pub(crate) fn unsized_within(ty: &Ty) -> Option<&Ty> {
    match ty {
        Ty::Tuple(elems) => elems.iter().find_map(unsized_in),
        Ty::Array(elem, _) | Ty::Slice(elem) => unsized_in(elem),
        Ty::Adt(_, args) => args.iter().find_map(unsized_in),
        Ty::Ref(_, inner) => unsized_within(inner),
        _ => None,
    }
}

/// E0208 for the unsized `ty` (`str` or a slice), as rustc's E0277.
pub(crate) fn unsized_error(ty: &Ty, span: Span) -> Diagnostic {
    let (shown, note) = match ty {
        Ty::Slice(_) => (
            slice_display(ty),
            "slices are used behind a reference: `&[T]` or `&mut [T]`",
        ),
        _ => (
            "str".to_owned(),
            "string values are used behind a reference: `&str`",
        ),
    };
    Diagnostic::error(
        ErrorCode::UNSIZED_TYPE,
        format!("the size for values of type `{shown}` cannot be known at compilation time"),
    )
    .with_label(span, "doesn't have a size known at compile-time")
    .with_note(note)
}

/// A slice type for a message, without item names (`[i32]`, `[[u8; 2]]`, `[_]`).
fn slice_display(ty: &Ty) -> String {
    match ty {
        Ty::Prim(p) => p.name().to_owned(),
        Ty::Slice(e) => format!("[{}]", slice_display(e)),
        Ty::Array(e, n) => format!("[{}; {n}]", slice_display(e)),
        Ty::Ref(m, e) => format!("&{}{}", m.prefix_str(), slice_display(e)),
        Ty::Unit => "()".to_owned(),
        _ => "_".to_owned(),
    }
}

/// The signature of a function; a method's receiver type is its first input.
fn fn_sig(
    def: DefId,
    f: &sabiko_ast::FnDecl,
    resolve: &ResolveResults,
    lens: &ArrayLens,
    sink: &mut DiagnosticSink,
) -> FnSig {
    let mut inputs = Vec::new();
    let mut param_spans = Vec::new();
    if let Some(sp) = &f.self_param {
        // `Self` is the struct of an inherent `impl` block, the type of a trait `impl`
        // block, a trait's `Self` parameter; an error type when that failed to resolve
        // (reported with the block).
        let self_ty =
            resolve
                .def(def)
                .parent
                .map_or(Ty::Error, |parent| match resolve.def(parent).kind {
                    DefKind::Trait => Ty::Param(resolve.trait_self(parent)),
                    DefKind::Impl => lens.impl_self(parent),
                    _ => Ty::Adt(
                        parent,
                        resolve
                            .generics(parent)
                            .iter()
                            .map(|&p| Ty::Param(p))
                            .collect(),
                    ),
                });
        inputs.push(match sp.kind {
            SelfKind::Value { .. } => self_ty,
            SelfKind::Ref { mutable } => Ty::Ref(Mutability::from_bool(mutable), Box::new(self_ty)),
        });
        param_spans.push(sp.span);
    }
    for p in &f.params {
        let ty = lower_sig_type(&p.ty, resolve, lens);
        check_sized(&ty, p.ty.span, sink);
        inputs.push(ty);
        param_spans.push(p.span);
    }
    let output = match &f.ret {
        Some(t) => {
            let ty = lower_sig_type(t, resolve, lens);
            check_sized(&ty, t.span, sink);
            ty
        }
        None => Ty::Unit,
    };
    FnSig {
        generics: resolve.generics(def).to_vec(),
        inputs,
        output,
        self_kind: f.self_param.as_ref().map(|sp| sp.kind),
        name_span: f.name.span,
        param_spans,
    }
}

/// Which signatures [`collect`] checks against each other.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CrossChecks {
    /// None: a provisional round of [`crate::signature_lens`].
    Skip,
    /// The program's, among them and with the prelude's.
    Program,
    /// The prelude's `impl` blocks with each other for overlap too.
    WithPrelude,
}

/// The signatures of `file`, its arrays' lengths being `lens`, and the `checks` of them
/// against each other.
#[allow(clippy::too_many_lines)]
pub(crate) fn collect(
    file: &SourceFile,
    resolve: &ResolveResults,
    lens: &ArrayLens,
    checks: CrossChecks,
    sink: &mut DiagnosticSink,
) -> ItemTypes {
    let mut items = ItemTypes::default();
    // The types of the trait `impl` blocks (and of the prelude's `impl<T> [T]`) first:
    // `Self` names them in signatures.
    let mut lens = ArrayLens {
        lens: lens.lens.clone(),
        ..ArrayLens::default()
    };
    BoundPaths::new(file, resolve, &mut lens, sink).headers();
    for item in &file.items {
        if let ItemKind::Impl(imp) = &item.kind {
            let ty = lower_sig_type(&imp.self_ty, resolve, &lens);
            // The block's type may be unsized itself, not its arguments: `W<[i32]>`.
            check_well_formed(&ty, imp.self_ty.span, sink);
            if let Some(def) = resolve.item_def(item.id) {
                lens.impl_self.insert(def, ty);
            }
        }
    }
    // The traits, bounds and blocks next: an associated type in a signature is named
    // through them (#117).
    collect_traits(file, resolve, &mut lens, &mut items, sink);
    crate::assoc::signature_paths(file, resolve, &items, &mut lens, sink);
    let lens = &lens;
    for item in file.all_items() {
        if let ItemKind::Impl(_) | ItemKind::Trait(_) | ItemKind::AssocType(_) | ItemKind::Use(_) =
            item.kind
        {
            continue;
        }
        let def = resolve.def_of_item(item.id);
        match &item.kind {
            ItemKind::Impl(_) | ItemKind::Trait(_) | ItemKind::AssocType(_) | ItemKind::Use(_) => {
                unreachable!("skipped above")
            }
            ItemKind::Fn(f) => {
                items
                    .fn_sigs
                    .insert(def, fn_sig(def, f, resolve, lens, sink));
            }
            ItemKind::Struct(s) => {
                let (fields, is_unit) = match &s.kind {
                    StructKind::Named(fields) => (lower_fields(fields, resolve, lens, sink), false),
                    StructKind::Unit => (Vec::new(), true),
                };
                let derives = derives(item, def, resolve, sink);
                items.adts.insert(
                    def,
                    AdtDef {
                        name: s.name.name.clone(),
                        generics: resolve.generics(def).to_vec(),
                        fields,
                        is_unit,
                        derives,
                        span: s.name.span,
                        variants: None,
                    },
                );
            }
            ItemKind::Const(c) => {
                let ty = lower_sig_type(&c.ty, resolve, lens);
                check_sized(&ty, c.ty.span, sink);
                items.const_tys.insert(def, ty);
            }
            ItemKind::Enum(e) => {
                let mut variants = Vec::new();
                let mut seen = HashSet::default();
                let mut explicit_base = false;
                for v in &e.variants {
                    explicit_base |= v.discriminant.is_some();
                    // The resolver reported duplicates and defined the first only.
                    if !seen.insert(v.name.name.as_str()) {
                        continue;
                    }
                    let (kind, fields) = match &v.data {
                        VariantData::Unit => (VariantKind::Unit, Vec::new()),
                        VariantData::Tuple(tys) => (
                            VariantKind::Tuple,
                            tys.iter()
                                .enumerate()
                                .map(|(i, t)| {
                                    field_def(i.to_string(), t, t.span, resolve, lens, sink)
                                })
                                .collect(),
                        ),
                        VariantData::Named(fields) => (
                            VariantKind::Named,
                            lower_fields(fields, resolve, lens, sink),
                        ),
                    };
                    variants.push(VariantDef {
                        def: resolve.def_of_item(v.id),
                        name: v.name.name.clone(),
                        kind,
                        fields,
                        discr: 0,
                        explicit_base,
                        span: v.name.span,
                    });
                }
                let derives = derives(item, def, resolve, sink);
                items.adts.insert(
                    def,
                    AdtDef {
                        name: e.name.name.clone(),
                        generics: resolve.generics(def).to_vec(),
                        fields: Vec::new(),
                        is_unit: false,
                        derives,
                        span: e.name.span,
                        variants: Some(variants),
                    },
                );
            }
        }
    }
    for def in resolve.defs_of_kind(DefKind::Fn) {
        let Some(builtin) = resolve.builtin(def) else {
            continue;
        };
        items.builtins.insert(def, builtin);
        match builtin {
            // Overloaded over every printable type; `check_call` handles them without a
            // signature.
            Builtin::Print | Builtin::PrintLine => {}
            Builtin::Panic => {
                items.fn_sigs.insert(
                    def,
                    FnSig {
                        generics: Vec::new(),
                        inputs: vec![Ty::shared_ref(Ty::Prim(PrimTy::Str))],
                        output: Ty::Never,
                        self_kind: None,
                        name_span: Span::dummy(),
                        param_spans: vec![Span::dummy()],
                    },
                );
            }
        }
    }
    for (item, builtin) in [
        (CoreItem::PartialEq, BuiltinTrait::PartialEq),
        (CoreItem::Eq, BuiltinTrait::Eq),
        (CoreItem::PartialOrd, BuiltinTrait::PartialOrd),
        (CoreItem::Ord, BuiltinTrait::Ord),
    ] {
        if let Some(tr) = resolve.core_item(item) {
            items.builtin_traits.insert(tr, builtin);
        }
    }
    for op in OpTrait::all() {
        if let Some(tr) = resolve.core_item(CoreItem::Operator(op)) {
            items.op_traits.insert(tr, op);
        }
    }
    for item in LangItem::ALL {
        let Some(tr) = resolve.lang_item(item) else {
            continue;
        };
        items.lang.insert(item, tr);
        let builtin = match item {
            LangItem::Copy => Some(BuiltinTrait::Copy),
            LangItem::Clone => Some(BuiltinTrait::Clone),
            LangItem::Drop => None,
        };
        items.builtin_traits.extend(builtin.map(|b| (tr, b)));
        let Some((_, mutable)) = item.method() else {
            continue;
        };
        // `fn clone(&self) -> Self`, `fn drop(&mut self)`.
        let self_param = resolve.trait_self(tr);
        let method = resolve.trait_members(tr)[0];
        let self_ty = Ty::Param(self_param);
        let (output, receiver) = if mutable {
            (Ty::Unit, Ty::mut_ref(self_ty))
        } else {
            (self_ty.clone(), Ty::shared_ref(self_ty))
        };
        items.fn_sigs.insert(
            method,
            FnSig {
                generics: vec![self_param],
                inputs: vec![receiver],
                output,
                self_kind: Some(SelfKind::Ref { mutable }),
                name_span: Span::dummy(),
                param_spans: vec![Span::dummy()],
            },
        );
    }
    for adt in adt_defs(resolve) {
        if let Some(def) = resolve.drop_impl(adt) {
            items.drop_impls.insert(adt, def);
            if let Some(f) = file.all_items().find_map(|item| match &item.kind {
                ItemKind::Fn(f) if resolve.def_of_item(item.id) == def => Some(f),
                _ => None,
            }) {
                check_drop_signature(resolve, adt, f, lens, sink);
            }
        }
    }
    for (def, c) in resolve.prim_consts() {
        items.const_tys.insert(def, crate::consts::prim_const(c).0);
    }
    crate::assoc::collect_block_types(file, resolve, lens, &mut items, sink);
    crate::assoc::normalize_items(resolve, &mut items, sink);
    items.sig_cx = ArrayLens {
        impl_self: lens.impl_self.clone(),
        assoc: lens.assoc.clone(),
        ..ArrayLens::default()
    };
    if checks != CrossChecks::Skip {
        let check_prelude = checks == CrossChecks::WithPrelude;
        check_traits(resolve, &mut items, check_prelude, sink);
    }
    check_recursive_structs(resolve, &items, sink);
    items.recursive_fields = recursive_fields(resolve, &items);
    check_unused_params(resolve, &items, sink);
    items.needs_drop = structs_needing_drop(resolve, &items);
    check_lang_impls(resolve, &items, sink);
    items
}

/// The traits, the trait `impl` blocks and the bounds of each function, whose associated
/// types are not normalised yet, with the checks of each block's header: its type (E0107
/// for one with references or unsized) and type parameters (E0352, rustc's E0207).
fn collect_traits(
    file: &SourceFile,
    resolve: &ResolveResults,
    lens: &mut ArrayLens,
    items: &mut ItemTypes,
    sink: &mut DiagnosticSink,
) {
    let refs = bound_refs(file);
    let cyclic = check_supertrait_cycles(file, resolve, sink);
    collect_trait_defs(file, resolve, lens, items, &cyclic, sink);
    BoundPaths::new(file, resolve, lens, sink).bounds(items);
    collect_predicates(resolve, lens, items, &refs, sink);
    collect_impls(file, resolve, lens, items, sink);
    collect_param_envs(resolve, items);
}

/// The checks that need every item's types: each block's methods' signatures against its
/// trait's (E0053, E0050, E0049, E0185/E0186, E0276), its supertraits (E0277), and that
/// no two blocks of one trait overlap (E0215, E0119).
fn check_traits(
    resolve: &ResolveResults,
    items: &mut ItemTypes,
    check_prelude: bool,
    sink: &mut DiagnosticSink,
) {
    items.conflicting = check_overlap(resolve, items, check_prelude, sink);
    check_derive_overlap(resolve, items, sink);
    let mut overflowing = check_bound_overflow(resolve, items, &items.conflicting, sink);
    overflowing.extend(check_concrete_bounds(resolve, items, sink));
    items.conflicting.extend(overflowing);
    check_supertraits(resolve, items, sink);
    check_said_bindings(resolve, items, sink);
    check_impl_methods(resolve, items, sink);
}

/// The traits, with their parameters, lowered defaults and supertraits.
fn collect_trait_defs(
    file: &SourceFile,
    resolve: &ResolveResults,
    lens: &mut ArrayLens,
    items: &mut ItemTypes,
    cyclic: &HashSet<(DefId, DefId)>,
    sink: &mut DiagnosticSink,
) {
    // The traits with their defaults first: lowering any trait reference fills them in.
    let decls = trait_decls(file, resolve);
    for tr in resolve.defs_of_kind(DefKind::Trait) {
        let info = resolve.def(tr);
        for &m in resolve.trait_members(tr) {
            items.member_traits.insert(m, tr);
        }
        for &m in resolve.assoc_types(tr) {
            items.member_traits.insert(m, tr);
        }
        let params = resolve.trait_params(tr).to_vec();
        let defaults = match decls.get(&tr) {
            Some(t) => t
                .generics
                .iter()
                .map(|g| g.default.as_ref().map(|d| lower_sig_type(d, resolve, lens)))
                .chain(std::iter::repeat(None))
                .take(params.len())
                .collect(),
            None => vec![None; params.len()],
        };
        items.traits.insert(
            tr,
            TraitDef {
                name: info.name.clone(),
                self_param: resolve.trait_self(tr),
                params,
                defaults,
                supertraits: Vec::new(),
                span: info.span,
            },
        );
    }
    let mut reported = HashSet::default();
    for tr in supertraits_first(resolve, cyclic) {
        let self_ty = Ty::Param(resolve.trait_self(tr));
        let mut supertraits = Vec::new();
        if let Some(t) = decls.get(&tr) {
            let kept: Vec<(DefId, &sabiko_ast::TraitRef)> = t
                .supertraits
                .iter()
                .filter_map(|s| match resolve.res(s.id) {
                    Res::Def(sup) if !cyclic.contains(&(tr, sup)) => Some((sup, s)),
                    _ => None,
                })
                .collect();
            let refs: Vec<&sabiko_ast::TraitRef> = kept.iter().map(|&(_, s)| s).collect();
            BoundPaths::new(file, resolve, lens, sink).supertraits(items, tr, &refs);
            for (sup, s) in kept {
                let of = (self_ty.clone(), sup, s.path.span);
                let pred = lower_bound(items, of, Some(s), resolve, lens);
                if !resolve.is_prelude(tr) {
                    check_bound_args(&pred, resolve, &mut reported, sink);
                }
                supertraits.push(pred);
            }
        } else {
            // A language trait's (`Copy: Clone`).
            for &sup in resolve.supertraits(tr) {
                let of = (self_ty.clone(), sup, resolve.def(tr).span);
                supertraits.push(lower_bound(items, of, None, resolve, lens));
            }
        }
        items.supertraits_say_types |= supertraits.iter().any(|s| !s.bindings.is_empty());
        items.traits.get_mut(&tr).expect("collected").supertraits = supertraits;
    }
}

/// The traits, each after its supertraits (without the edges `cyclic` of a cycle): what a
/// supertrait implies is known when a path in its subtrait names a type through it.
fn supertraits_first(resolve: &ResolveResults, cyclic: &HashSet<(DefId, DefId)>) -> Vec<DefId> {
    let mut order = Vec::new();
    let mut seen: HashSet<DefId> = HashSet::default();
    for root in resolve.defs_of_kind(DefKind::Trait) {
        // Each trait with whether its supertraits were visited.
        let mut stack = vec![(root, false)];
        while let Some((tr, visited)) = stack.pop() {
            if visited {
                order.push(tr);
            } else if seen.insert(tr) {
                stack.push((tr, true));
                let supers = resolve.supertraits(tr).iter();
                stack.extend(
                    supers
                        .filter(|&&s| !cyclic.contains(&(tr, s)))
                        .map(|&s| (s, false)),
                );
            }
        }
    }
    order
}

/// The file's trait declarations, by trait.
fn trait_decls<'a>(
    file: &'a SourceFile,
    resolve: &ResolveResults,
) -> HashMap<DefId, &'a sabiko_ast::TraitDecl> {
    file.items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Trait(t) => Some((resolve.def_of_item(item.id), t)),
            _ => None,
        })
        .collect()
}

/// A trait whose supertraits lead back to it is E0354 (rustc's E0391, "cycle detected
/// when computing the super clauses"), by trait whatever the arguments (`trait A: A`,
/// `trait A<T>: A<(T,)>`, `trait D: E` with `trait E: D`). The cycles are found by trait
/// definition: the strongly connected components of the supertrait graph (Tarjan's
/// algorithm), a component being cyclic when it has two traits or more or a trait that is
/// its own supertrait. Each cyclic component is reported once, with one of its cycles: a
/// depth-first walk inside it from its first trait in definition order, following the
/// supertraits as written, as rustc's query reports the first cycle it meets (rustc may
/// report a component's other cycles too).
///
/// Returns every supertrait between two traits of one component, self-loops included, to
/// be dropped. This is what makes elaboration end: the edges left join different
/// components, and the graph of components is acyclic, so the supertrait graph the solver
/// elaborates is a DAG and each trait reference implies finitely many (see
/// [`ItemTypes::elaborate`]).
fn check_supertrait_cycles(
    file: &SourceFile,
    resolve: &ResolveResults,
    sink: &mut DiagnosticSink,
) -> HashSet<(DefId, DefId)> {
    // The supertraits of each trait of the file, with the span of each, in order.
    let graph: Vec<(DefId, Vec<(DefId, Span)>)> = file
        .items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Trait(t) => Some((
                resolve.def_of_item(item.id),
                t.supertraits
                    .iter()
                    .filter_map(|s| match resolve.res(s.id) {
                        Res::Def(sup) => Some((sup, s.path.span)),
                        _ => None,
                    })
                    .collect(),
            )),
            _ => None,
        })
        .collect();
    let index: HashMap<DefId, usize> = graph
        .iter()
        .enumerate()
        .map(|(i, (tr, _))| (*tr, i))
        .collect();
    let succ: Vec<Vec<usize>> = graph
        .iter()
        .map(|(_, sups)| {
            sups.iter()
                .filter_map(|(s, _)| index.get(s).copied())
                .collect()
        })
        .collect();
    let component = strongly_connected_components(&succ);
    let mut sizes: HashMap<usize, usize> = HashMap::default();
    for &c in &component {
        *sizes.entry(c).or_default() += 1;
    }
    let mut reported: HashSet<usize> = HashSet::default();
    for root in 0..graph.len() {
        let c = component[root];
        let cyclic = sizes[&c] > 1 || succ[root].contains(&root);
        if !cyclic || !reported.insert(c) {
            continue;
        }
        if let Some(cycle) = first_cycle(&graph, &index, &component, root) {
            sink.emit(supertrait_cycle(resolve, &graph, &cycle));
        }
    }
    let mut dropped = HashSet::default();
    for (i, (tr, sups)) in graph.iter().enumerate() {
        if reported.contains(&component[i]) {
            dropped.extend(
                sups.iter()
                    .filter(|(sup, _)| {
                        index
                            .get(sup)
                            .is_some_and(|&j| component[j] == component[i])
                    })
                    .map(|&(sup, _)| (*tr, sup)),
            );
        }
    }
    dropped
}

/// The strongly connected component of each node of the graph `succ` (Tarjan's
/// algorithm, without recursion: a supertrait chain may be thousands long).
fn strongly_connected_components(succ: &[Vec<usize>]) -> Vec<usize> {
    let n = succ.len();
    let mut order = vec![usize::MAX; n];
    let mut low = vec![0; n];
    let mut on_stack = vec![false; n];
    let mut component = vec![usize::MAX; n];
    let mut stack: Vec<usize> = Vec::new();
    let (mut counter, mut components) = (0, 0);
    for root in 0..n {
        if order[root] != usize::MAX {
            continue;
        }
        // Each node on the walk with the index of its next successor to visit.
        let mut walk: Vec<(usize, usize)> = vec![(root, 0)];
        order[root] = counter;
        low[root] = counter;
        counter += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(&mut (v, ref mut next)) = walk.last_mut() {
            if let Some(&w) = succ[v].get(*next) {
                *next += 1;
                if order[w] == usize::MAX {
                    order[w] = counter;
                    low[w] = counter;
                    counter += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    walk.push((w, 0));
                    // Each node is pushed once, and the walk is part of the stack. A walk
                    // that re-entered visited nodes would grow both until the machine ran
                    // out of memory (a mutant did, #165); a debug build stops here instead.
                    debug_assert!(stack.len() <= n, "Tarjan's stack outgrew the graph");
                } else if on_stack[w] {
                    low[v] = low[v].min(order[w]);
                }
                continue;
            }
            walk.pop();
            if let Some(&(parent, _)) = walk.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == order[v] {
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    component[w] = components;
                    if w == v {
                        break;
                    }
                }
                components += 1;
            }
        }
    }
    component
}

/// A cycle of the component of `root` through `root`'s walk: a depth-first walk from
/// `root` along the supertraits as written, staying inside the component, until a
/// supertrait leads back to a trait on the walk. Each trait of the cycle comes with one
/// past the index of the supertrait leading to the next. A walk inside a strongly
/// connected component with a cycle always meets one.
fn first_cycle(
    graph: &[(DefId, Vec<(DefId, Span)>)],
    index: &HashMap<DefId, usize>,
    component: &[usize],
    root: usize,
) -> Option<Vec<(usize, usize)>> {
    let mut visited = vec![false; graph.len()];
    let mut on_path = vec![false; graph.len()];
    let mut path: Vec<(usize, usize)> = vec![(root, 0)];
    visited[root] = true;
    on_path[root] = true;
    while let Some(&mut (node, ref mut next)) = path.last_mut() {
        let Some(&(sup, _)) = graph[node].1.get(*next) else {
            on_path[node] = false;
            path.pop();
            continue;
        };
        *next += 1;
        let Some(&target) = index.get(&sup) else {
            continue;
        };
        if component[target] != component[root] {
            continue;
        }
        if on_path[target] {
            let start = path.iter().position(|&(n, _)| n == target)?;
            return Some(path[start..].to_vec());
        }
        if !visited[target] {
            visited[target] = true;
            on_path[target] = true;
            path.push((target, 0));
        }
    }
    None
}

/// E0354 for the supertrait cycle `cycle` (each trait with one past the index of the
/// supertrait leading to the next), as rustc words E0391.
fn supertrait_cycle(
    resolve: &ResolveResults,
    graph: &[(DefId, Vec<(DefId, Span)>)],
    cycle: &[(usize, usize)],
) -> Diagnostic {
    let name = |n: usize| &resolve.def(graph[n].0).name;
    let edge = |&(n, next): &(usize, usize)| graph[n].1[next - 1].1;
    let first = cycle[0].0;
    let mut d = Diagnostic::error(
        ErrorCode::SUPERTRAIT_CYCLE,
        format!(
            "cycle detected when computing the supertraits of `{}`",
            name(first)
        ),
    )
    .with_label(edge(&cycle[0]), "a supertrait that leads back to the trait");
    if cycle.len() == 1 {
        return d.with_note(format!(
            "...which immediately requires computing the supertraits of `{}` again",
            name(first)
        ));
    }
    for step in &cycle[1..] {
        d = d.with_label(
            edge(step),
            format!(
                "...which requires computing the supertraits of `{}`...",
                name(step.0)
            ),
        );
    }
    d.with_note(format!(
        "...which again requires computing the supertraits of `{}`, completing the cycle",
        name(first)
    ))
}

/// The bounds of every item, lowered.
fn collect_predicates(
    resolve: &ResolveResults,
    lens: &ArrayLens,
    items: &mut ItemTypes,
    refs: &HashMap<NodeId, &sabiko_ast::TraitRef>,
    sink: &mut DiagnosticSink,
) {
    let mut reported: HashSet<Span> = HashSet::default();
    let bounded = resolve
        .defs_of_kind(DefKind::Fn)
        .chain(resolve.defs_of_kind(DefKind::Impl))
        .chain(resolve.defs_of_kind(DefKind::Const));
    for def in bounded {
        let preds: Vec<Predicate> = resolve
            .predicates(def)
            .iter()
            .map(|p| lower_predicate(p, resolve, lens, items, refs))
            .collect();
        for pred in preds.iter().filter(|_| !resolve.is_prelude(def)) {
            check_bound_args(pred, resolve, &mut reported, sink);
        }
        if !preds.is_empty() {
            items.predicates.insert(def, preds);
        }
    }
    // An inherent block without members has its bounds here only.
    items.inherent_bounds = resolve
        .inherent_bounds()
        .iter()
        .map(|p| lower_predicate(p, resolve, lens, items, refs))
        .collect();
    for pred in &items.inherent_bounds {
        check_bound_args(pred, resolve, &mut reported, sink);
    }
}

/// The types written in a bound or a supertrait are well formed, and its trait's arguments
/// sized (E0208, rustc's E0277: `T: It<W<[i32]>>`, `T: It<str>`). A reference in one needs a
/// named lifetime, as in rustc (E0637): E0107 for now. Once per bound.
fn check_bound_args(
    pred: &Predicate,
    resolve: &ResolveResults,
    reported: &mut HashSet<Span>,
    sink: &mut DiagnosticSink,
) {
    if reported.contains(&pred.span) {
        return;
    }
    if let Some(d) = unsized_bound(resolve, pred) {
        sink.emit(d);
        reported.insert(pred.span);
        return;
    }
    let Some(arg) = pred.types().find(|a| a.has_ref()) else {
        return;
    };
    reported.insert(pred.span);
    sink.emit(
        Diagnostic::error(
            ErrorCode::UNSUPPORTED_SYNTAX,
            if pred.args.contains(arg) {
                "not yet supported: a reference in a bound's trait arguments"
            } else {
                "not yet supported: a reference in a bound's associated type"
            },
        )
        .with_label(pred.span, format!("`{}`", arg.display(resolve)))
        .with_note("a reference in a bound needs a named lifetime, which waits for lifetimes (Phase 9); see docs/PLAN.md"),
    );
}

/// E0208 for the first unsized type in `pred` where a sized one must be: what it says that an
/// associated type is may be one.
pub(crate) fn unsized_bound(resolve: &ResolveResults, pred: &Predicate) -> Option<Diagnostic> {
    let params = resolve.trait_params(pred.trait_).iter();
    let sized = params.zip(&pred.args);
    let arg = sized
        .filter(|(&param, _)| !resolve.may_be_unsized(param))
        .find_map(|(_, arg)| unsized_in(arg));
    let part = arg.or_else(|| pred.types().find_map(unsized_within))?;
    Some(unsized_error(part, pred.span))
}

/// The bound `p` with its type and its trait's arguments lowered.
fn lower_predicate(
    p: &sabiko_resolve::Predicate,
    resolve: &ResolveResults,
    lens: &ArrayLens,
    items: &ItemTypes,
    refs: &HashMap<NodeId, &sabiko_ast::TraitRef>,
) -> Predicate {
    let self_ty = if resolve.def(p.bounded).kind == DefKind::TyParam {
        Ty::Param(p.bounded)
    } else {
        // The struct or enum at its own parameters ([`AdtDef::own_ty`]).
        let params = resolve.generics(p.bounded).iter();
        Ty::Adt(p.bounded, params.map(|&q| Ty::Param(q)).collect())
    };
    let written = refs.get(&p.trait_ref).copied();
    lower_bound(items, (self_ty, p.trait_, p.span), written, resolve, lens)
}

/// The bound or supertrait `self_ty: trait_` at `span`, with its trait's arguments and its
/// bindings `written`; without them for one the file does not write.
fn lower_bound(
    items: &ItemTypes,
    (self_ty, trait_, span): (Ty, DefId, Span),
    written: Option<&sabiko_ast::TraitRef>,
    resolve: &ResolveResults,
    lens: &ArrayLens,
) -> Predicate {
    let (args, bindings) = written.map_or_else(Default::default, |tr| {
        let args = lower_trait_args(items, trait_, tr, &self_ty, resolve, lens);
        let of = (&self_ty, trait_, args.as_slice());
        let bindings = lower_bindings(items, of, tr, resolve, lens);
        (args, bindings)
    });
    Predicate {
        self_ty,
        trait_,
        args,
        bindings,
        span,
    }
}

/// A bound of an inherent `impl` block or of a function in it that names no type
/// parameter, so one on `Self`, is a fact about concrete types, so it must hold (E0341), as rustc's
/// well-formedness check of a where-clause requires: `impl S where Self: Copy` for an `S`
/// that is not `Copy`. One that names a parameter is judged at each use. Returns the
/// blocks through which one overflows (E0353), as [`check_bound_overflow`] does.
fn check_concrete_bounds(
    resolve: &ResolveResults,
    items: &ItemTypes,
    sink: &mut DiagnosticSink,
) -> HashSet<DefId> {
    let mut overflowing = HashSet::default();
    for pred in &items.inherent_bounds {
        // One with a reference was reported ([`check_bound_args`]).
        if !pred.is_concrete() || pred.types().any(Ty::has_ref) {
            continue;
        }
        for binding in pred.bindings.iter().filter(|b| !b.ty.has_param()) {
            let goal = binding.goal(&pred.self_ty);
            if let Some(d) = check_binding(resolve, items, &goal, &[], pred.span) {
                sink.emit(d);
            }
        }
        let ty = pred.self_ty.display(resolve);
        let tr = items.trait_ref_for(resolve, &pred.self_ty, pred.trait_, &pred.args);
        match items.implements(&pred.self_ty, pred.trait_, &pred.args, &[]) {
            crate::traits::Solution::Yes | crate::traits::Solution::Ambiguous => {}
            crate::traits::Solution::No => sink.emit(
                crate::traits::unsatisfied_error(pred.span, &ty, &tr)
                    .with_note("a bound without type parameters must hold where it is written"),
            ),
            crate::traits::Solution::Overflow => {
                let culprits =
                    items.overflowing_impls(&pred.self_ty, pred.trait_, &pred.args, &[], true);
                // Overlapping blocks were reported instead, as rustc does.
                if !culprits.iter().any(|d| items.conflicting.contains(d)) {
                    sink.emit(crate::traits::overflow_error(pred.span, &ty, &tr));
                    overflowing.extend(culprits);
                }
            }
        }
    }
    overflowing
}

/// The trait `impl` blocks whose trait resolved and whose header is accepted.
fn collect_impls(
    file: &SourceFile,
    resolve: &ResolveResults,
    lens: &ArrayLens,
    items: &mut ItemTypes,
    sink: &mut DiagnosticSink,
) {
    let decls = trait_decls(file, resolve);
    for item in &file.items {
        let ItemKind::Impl(imp) = &item.kind else {
            continue;
        };
        let Some(def) = resolve.item_def(item.id) else {
            continue;
        };
        let (Some(trait_), Some(tr)) = (resolve.impl_trait(def), &imp.trait_ref) else {
            continue;
        };
        let self_ty = lens.impl_self(def);
        if resolve.lang_of(trait_).is_some() && !matches!(self_ty, Ty::Adt(..)) {
            // The resolver reported a language trait's block for another type (E0214).
            continue;
        }
        let library = resolve.is_prelude(def);
        if !check_impl_type(&self_ty, imp.self_ty.span, library, false, resolve, sink) {
            continue;
        }
        let trait_args = lower_trait_args(items, trait_, tr, &self_ty, resolve, lens);
        let written = tr.path.args_of(tr.path.segments.len() - 1);
        let written: &[Type] = written.map_or(&[], |a| &a.args);
        let fits = trait_args.iter().enumerate().all(|(i, a)| {
            let span = written.get(i).map_or(tr.path.span, |t| t.span);
            check_impl_type(a, span, library, true, resolve, sink)
        });
        if !fits {
            continue;
        }
        // The header as written and as `lower_trait_args` reads it: the type, the
        // trait's arguments (but none beyond its parameters), and the defaults of those
        // left out.
        let defaults = decls.get(&trait_).into_iter().flat_map(|t| {
            let left_out = t.generics.iter().skip(written.len());
            left_out.filter_map(|g| g.default.as_ref())
        });
        let header: Vec<&Type> = std::iter::once(&imp.self_ty)
            .chain(written.iter().take(trait_args.len()))
            .chain(defaults)
            .collect();
        let mut imp = ImplDef {
            def,
            trait_,
            trait_args,
            generics: resolve.generics(def).to_vec(),
            self_ty,
            preds: items.predicates(def).to_vec(),
            binding_order: Vec::new(),
            types: Vec::new(),
            span: resolve.def(def).span,
        };
        let Some(order) = check_constrained(&imp, &header, resolve, lens, sink) else {
            continue;
        };
        imp.binding_order = order;
        items.impls.push(imp);
    }
    for (i, imp) in items.impls.iter().enumerate() {
        items.impl_index.insert(imp.def, i);
        items.trait_impls.entry(imp.trait_).or_default().push(i);
        if imp.self_ty.is_scalar() {
            items.scalar_impls.insert(imp.trait_);
        }
    }
}

/// The bounds that hold in each function's and associated constant's signature and body,
/// and in each trait `impl` block and the types it gives.
fn collect_param_envs(resolve: &ResolveResults, items: &mut ItemTypes) {
    let consts = resolve
        .defs_of_kind(DefKind::Const)
        .filter(|&d| crate::consts::is_assoc_const(resolve, d));
    for def in resolve
        .defs_of_kind(DefKind::Fn)
        .chain(consts)
        .chain(resolve.defs_of_kind(DefKind::Impl))
        .chain(resolve.defs_of_kind(DefKind::AssocType))
    {
        if resolve.builtin(def).is_some() {
            continue;
        }
        let mut env = items.predicates(def).to_vec();
        if let Some(parent) = resolve.def(def).parent {
            match resolve.def(parent).kind {
                DefKind::Impl => env.extend_from_slice(items.predicates(parent)),
                DefKind::Trait => env.push(self_bound(resolve, parent)),
                _ => {}
            }
        }
        if !env.is_empty() {
            items.param_envs.insert(def, env);
        }
    }
}

/// Every bound of the file's functions and `impl` blocks (on a type parameter or in a
/// `where` clause), by node: what the resolver's predicates name. A trait's parameters
/// take no bounds yet (E0107), and its supertraits and an `impl` header's trait are
/// lowered from the items themselves.
fn bound_refs(file: &SourceFile) -> HashMap<NodeId, &sabiko_ast::TraitRef> {
    let mut out = HashMap::default();
    for item in file.all_items() {
        let (generics, clause) = match &item.kind {
            ItemKind::Fn(f) => (&f.generics, &f.where_clause),
            ItemKind::Impl(imp) => (&imp.generics, &imp.where_clause),
            _ => continue,
        };
        let bounds = generics
            .iter()
            .flat_map(|g| &g.bounds)
            .chain(clause.iter().flat_map(|p| &p.bounds));
        for b in bounds {
            out.insert(b.id, b);
        }
    }
    out
}

/// The arguments after `Self` of the trait `tr` as the reference `written` gives them for
/// the type `self_ty`: those written, lowered, then each missing one's default with `Self`
/// and the arguments before it substituted (`T: Add` is `T: Add<T>`). A missing argument
/// without a default (reported by the resolver) is an error type.
pub(crate) fn lower_trait_args(
    items: &ItemTypes,
    tr: DefId,
    written: &sabiko_ast::TraitRef,
    self_ty: &Ty,
    resolve: &ResolveResults,
    lens: &ArrayLens,
) -> Vec<Ty> {
    let Some(t) = items.trait_def(tr) else {
        return Vec::new();
    };
    let mut args: Vec<Ty> = written
        .path
        .args_of(written.path.segments.len() - 1)
        .map_or(Vec::new(), |a| {
            a.args
                .iter()
                .map(|ty| lower_sig_type(ty, resolve, lens))
                .collect()
        });
    args.truncate(t.params.len());
    while args.len() < t.params.len() {
        let (params, subst) = t.at(self_ty, &args);
        let default = t.defaults[args.len()]
            .as_ref()
            .map_or(Ty::Error, |d| d.subst(&params, &subst));
        args.push(default);
    }
    args
}

/// What the bound or supertrait `written`, `self_ty: tr<args>`, says of associated types. A
/// name that is none of the trait's, or several traits', says nothing
/// ([`crate::assoc::BoundPaths`] reported it).
fn lower_bindings(
    items: &ItemTypes,
    (self_ty, tr, args): (&Ty, DefId, &[Ty]),
    written: &sabiko_ast::TraitRef,
    resolve: &ResolveResults,
    lens: &ArrayLens,
) -> Vec<Binding> {
    written
        .bindings()
        .filter_map(|b| {
            let of = (self_ty, tr, args);
            let found = crate::assoc::bound_item(resolve, items, of, &b.name.name);
            let [(item, args)] = found.as_slice() else {
                return None;
            };
            Some(Binding {
                trait_: items.trait_of_member(*item)?,
                args: args[1..].to_vec(),
                item: *item,
                ty: lower_sig_type(&b.ty, resolve, lens),
            })
        })
        .collect()
}

/// Every type parameter of a trait `impl` block must appear in its type or its trait's
/// arguments, or be what a bound says an associated type of those is (E0352, rustc's
/// E0207): selection could not find what it stands for. A parameter missing from those is
/// not reported where the header as written (`header`) [`may_hold`] it: an error was
/// reported there. `None` where a parameter is missing, reported or not; the block is then
/// left out. Else the block's [`ImplDef::binding_order`].
fn check_constrained(
    imp: &ImplDef,
    header: &[&Type],
    resolve: &ResolveResults,
    lens: &ArrayLens,
    sink: &mut DiagnosticSink,
) -> Option<Vec<(usize, usize)>> {
    let mut known: HashSet<DefId> = HashSet::default();
    let generics = &imp.generics;
    known.extend(generics.iter().filter(|&&p| !imp.is_projected(p)));
    // rustc's `setup_constraining_predicates`.
    let mut left: Vec<(usize, usize)> = (imp.preds.iter().enumerate())
        .flat_map(|(i, pred)| (0..pred.bindings.len()).map(move |j| (i, j)))
        .collect();
    let mut order = Vec::with_capacity(left.len());
    let mut by_own = Vec::new();
    while let Some(next) = left.iter().position(|&(i, j)| {
        let (self_ty, binding) = (&imp.preds[i].self_ty, &imp.preds[i].bindings[j]);
        let needs = |p: &DefId| self_ty.mentions(*p) || binding.args.iter().any(|a| a.mentions(*p));
        generics.iter().all(|p| known.contains(p) || !needs(p))
    }) {
        let (i, j) = left.remove(next);
        let (pred, binding) = (&imp.preds[i], &imp.preds[i].bindings[j]);
        // What the block is for says nothing of itself.
        if binding.trait_ == imp.trait_
            && pred.self_ty == imp.self_ty
            && binding.args == imp.trait_args
        {
            by_own.push((i, j));
            continue;
        }
        let said = |p: &&DefId| mentions_outside_assoc(&binding.ty, **p);
        known.extend(generics.iter().filter(said));
        order.push((i, j));
    }
    order.append(&mut by_own);
    let mut ok = true;
    for &p in generics {
        if known.contains(&p) {
            continue;
        }
        ok = false;
        if header.iter().any(|t| may_hold(t, p, resolve, lens)) {
            continue;
        }
        let name = &resolve.def(p).name;
        sink.emit(
            Diagnostic::error(
                ErrorCode::UNCONSTRAINED_TYPE_PARAMETER,
                format!("the type parameter `{name}` is not constrained by the impl trait, self type, or predicates"),
            )
            .with_label(resolve.def(p).span, "unconstrained type parameter")
            .with_note(format!("remove the unused type parameter `{name}`, or use it in the type or the trait's arguments")),
        );
    }
    ok.then_some(order)
}

/// Whether `ty` is known to be one type only for one of the type parameter `p`: it names it
/// outside an associated type.
fn mentions_outside_assoc(ty: &Ty, p: DefId) -> bool {
    match ty {
        Ty::Param(q) => *q == p,
        Ty::Assoc(_) => false,
        _ => ty.parts().iter().any(|t| mentions_outside_assoc(t, p)),
    }
}

/// Whether the type written as `ty` names the type parameter `p` or, at any depth, a type
/// that did not resolve (a name not found, the wrong number of generic arguments, `_`),
/// which `p` may be an argument of (`W<Missing<T>>`). Asked of the syntax because the
/// lowered type cannot tell such a type from an array whose length failed to evaluate:
/// both are the error type, yet all but the length of the array is known. It holds `p`
/// only where its element type does (`[T; Missing]`), and rustc reports E0207 next to
/// the length's error otherwise (`impl<T> Tr for W<[i32; Missing]>`).
fn may_hold(ty: &Type, p: DefId, resolve: &ResolveResults, lens: &ArrayLens) -> bool {
    match &ty.kind {
        TypeKind::Path(path) => {
            // As the lowering reads the path: its arguments count where it does.
            let mut inside = false;
            let named = lower_path_type(ty, path, resolve, lens, &mut |arg| {
                inside |= may_hold(arg, p, resolve, lens);
                Ty::Unit
            });
            inside || named.is_error() || named == Ty::Param(p)
        }
        TypeKind::Ref { inner, .. } | TypeKind::Slice(inner) | TypeKind::Array(inner, _) => {
            may_hold(inner, p, resolve, lens)
        }
        TypeKind::Tuple(elems) => elems.iter().any(|e| may_hold(e, p, resolve, lens)),
        TypeKind::Infer => true,
        TypeKind::Unit | TypeKind::Never => false,
    }
}

/// A trait `impl` block's type and its trait's arguments may not be unsized, nor hold a
/// reference outside the `core` prelude (`library`, whose `From<&Option<T>> for
/// Option<&T>` has one), for now (E0107).
fn check_impl_type(
    ty: &Ty,
    span: Span,
    library: bool,
    trait_arg: bool,
    resolve: &ResolveResults,
    sink: &mut DiagnosticSink,
) -> bool {
    let (message, note) = if ty.has_ref() && !library {
        let what = if trait_arg {
            "a reference in an `impl` block's trait arguments"
        } else {
            "implementing a trait for a type that holds a reference"
        };
        (
            format!("not yet supported: {what}"),
            "a reference in an `impl` header needs a named lifetime, which waits for lifetimes (Phase 9); see docs/PLAN.md",
        )
    } else if matches!(ty, Ty::Prim(PrimTy::Str) | Ty::Slice(_)) {
        let what = if trait_arg {
            "an unsized type as an `impl` block's trait argument"
        } else {
            "implementing a trait for an unsized type"
        };
        (format!("not yet supported: {what}"), "see docs/PLAN.md")
    } else {
        return !ty.is_error();
    };
    sink.emit(
        Diagnostic::error(ErrorCode::UNSUPPORTED_SYNTAX, message)
            .with_label(span, format!("`{}`", ty.display(resolve)))
            .with_note(note),
    );
    false
}

/// The trait's `Self` and own parameters, and what the trait `impl` block `imp` gives
/// them: its type and its trait's arguments.
fn impl_trait_subst(items: &ItemTypes, imp: &ImplDef) -> (Vec<DefId>, Vec<Ty>) {
    items.traits[&imp.trait_].at(&imp.self_ty, &imp.trait_args)
}

/// Whether the bound `pred` of one of two overlapping headers fails at every type the
/// unified header `subst` (over the parameters `vars` of both blocks) stands for, where
/// only this file could make it hold.
fn never_holds(
    resolve: &ResolveResults,
    items: &ItemTypes,
    pred: &Predicate,
    vars: &[DefId],
    subst: &HashMap<DefId, Ty>,
) -> bool {
    let self_ty = crate::traits::apply(&pred.self_ty, vars, subst);
    // The bound at what its associated types stand for. When that is not known (it may
    // depend on the variables), it may hold.
    let args: Result<Vec<Ty>, _> = pred
        .args
        .iter()
        .map(|a| items.normalize(&crate::traits::apply(a, vars, subst), &[]))
        .collect();
    let Ok(args) = args else {
        return false;
    };
    let concrete = !std::iter::once(&self_ty)
        .chain(&args)
        .any(|t| vars.iter().any(|&v| t.mentions(v)));
    // At concrete types, the solver answers (every candidate weighed, so the blocks' order
    // never matters); with variables left, the bound fails when no block's header could
    // match it (`W<U>: Show` without a block for any `W<_>`).
    let fails = if concrete {
        items.holds_in_coherence(resolve, &self_ty, pred.trait_, &args)
            == crate::traits::Solution::No
    } else {
        !items.could_hold(pred.trait_, &self_ty, &args, vars)
    };
    if fails && knowable(resolve, pred.trait_, &self_ty, &args, vars) {
        return true;
    }
    pred.bindings.iter().any(|b| {
        let goal = b.map(|t| crate::traits::apply(t, vars, subst));
        let goal = goal.goal(&self_ty);
        // Another crate may come to say what the type is otherwise (rustc's ambiguity).
        knowable(resolve, goal.trait_, &self_ty, &goal.args, vars)
            && items.never_equal(resolve, &goal, vars)
    })
}

/// Whether some trait reference matches the headers of both `earlier` and `later`, `impl`s
/// of one trait, and no bound of either excludes it: their parameters, and what the headers'
/// unification makes of them.
fn overlap(
    resolve: &ResolveResults,
    items: &ItemTypes,
    earlier: &ImplDef,
    later: &ImplDef,
) -> Option<(Vec<DefId>, HashMap<DefId, Ty>)> {
    // A block whose bound was dropped (E0107) may look wider than it is.
    if resolve.has_incomplete_bounds(earlier.def) || resolve.has_incomplete_bounds(later.def) {
        return None;
    }
    // Most pairs differ at the head of a type (`From<u8> for u16`, `From<u8> for u32`): skip
    // them before building anything.
    let mut pairs = std::iter::once((&earlier.self_ty, &later.self_ty))
        .chain(earlier.trait_args.iter().zip(&later.trait_args));
    if pairs.any(|(a, b)| crate::traits::heads_differ(a, b, &earlier.generics, &later.generics)) {
        return None;
    }
    let mut vars = earlier.generics.clone();
    vars.extend(later.generics.iter().copied());
    let header = |imp: &ImplDef| {
        let mut tys = vec![imp.self_ty.clone()];
        tys.extend(imp.trait_args.iter().cloned());
        tys
    };
    let mut subst = crate::traits::unify_headers(&header(earlier), &header(later), &vars)?;
    let preds: Vec<&Predicate> = earlier.preds.iter().chain(&later.preds).collect();
    read_known_bindings(resolve, items, &preds, &vars, &mut subst)?;
    let mut preds = preds.into_iter();
    let disjoint = preds.any(|pred| never_holds(resolve, items, pred, &vars, &subst));
    (!disjoint).then_some((vars, subst))
}

/// Adds to the unified header `subst` what the bounds `preds` of both blocks say of its
/// variables: with `U: It<X = T>` and `U` the type `u8`, `T` is what the block `It for u8`
/// gives. `None` when that is never what a bound asks for. As in rustc, only where no other
/// crate may come to add a block for the type.
fn read_known_bindings(
    resolve: &ResolveResults,
    items: &ItemTypes,
    preds: &[&Predicate],
    vars: &[DefId],
    subst: &mut HashMap<DefId, Ty>,
) -> Option<()> {
    let bindings = (preds.iter()).flat_map(|p| p.bindings.iter().map(|b| (&p.self_ty, b)));
    let mut unread: Vec<(&Ty, &Binding)> = bindings.collect();
    loop {
        let before = unread.len();
        let mut fits = true;
        unread.retain(|&(self_ty, binding)| {
            let at = |t: &Ty| {
                items
                    .normalize(&crate::traits::apply(t, vars, subst), &[])
                    .ok()
            };
            let (Some(ty), Some(want)) = (at(self_ty), at(&binding.ty)) else {
                return true;
            };
            let args: Option<Vec<Ty>> = binding.args.iter().map(at).collect();
            let Some(args) = args.filter(|a| knowable(resolve, binding.trait_, &ty, a, vars))
            else {
                return true;
            };
            let goal = Goal::new(ty, binding.trait_, args);
            let Ok(have) = items.normalize(&goal.projection(binding.item), &[]) else {
                return true;
            };
            fits &= crate::traits::unify(&have, &want, vars, subst);
            false
        });
        if !fits {
            return None;
        }
        // One may say what the type of another is.
        if unread.len() == before {
            return Some(());
        }
    }
}

/// Two `impl` blocks of one trait whose headers some trait reference matches both
/// (E0215, rustc's E0119), reported at the later one: their types and trait arguments
/// unify, and no bound of either fails at the unified types where only this file could
/// make it hold (rustc's negative reasoning in coherence: `impl<T, U: From<T>> Into<U>
/// for T` does not overlap `impl Into<i32> for S` without `impl From<S> for i32`).
///
/// Two blocks of the prelude are compared only with `check_prelude`: a program cannot make
/// them overlap, as the prelude is a crate of its own, so checking them once, in a test, is
/// enough.
fn check_overlap(
    resolve: &ResolveResults,
    items: &ItemTypes,
    check_prelude: bool,
    sink: &mut DiagnosticSink,
) -> HashSet<DefId> {
    let mut conflicting = HashSet::default();
    // The program's blocks come before the prelude's.
    let own = (items.impls.iter())
        .position(|imp| resolve.is_prelude(imp.def))
        .unwrap_or(items.impls.len());
    for (j, later) in items.impls.iter().enumerate() {
        let compared = if check_prelude { j } else { j.min(own) };
        for earlier in &items.impls[..compared] {
            if earlier.trait_ != later.trait_ {
                continue;
            }
            // The prelude's blocks come after the user's: a user's block that conflicts
            // with one of them is reported, at the user's block.
            let swapped = resolve.is_prelude(later.def) && !resolve.is_prelude(earlier.def);
            let (earlier, later) = if swapped {
                (later, earlier)
            } else {
                (earlier, later)
            };
            let Some((vars, subst)) = overlap(resolve, items, earlier, later) else {
                continue;
            };
            let self_ty = crate::traits::apply(&later.self_ty, &vars, &subst);
            let args: Vec<Ty> = later
                .trait_args
                .iter()
                .map(|a| crate::traits::apply(a, &vars, &subst))
                .collect();
            let shown = self_ty.display(resolve);
            let tr = crate::traits::trait_ref_str(resolve, later.trait_, &args);
            let d = Diagnostic::error(
                ErrorCode::CONFLICTING_IMPLS,
                format!("conflicting implementations of trait `{tr}` for type `{shown}`"),
            )
            .with_label(
                later.span,
                format!("conflicting implementation for `{shown}`"),
            );
            // The prelude is a crate of its own to the user's file (decision 90): rustc
            // names an impl of another crate in a note.
            let d = if resolve.is_prelude(earlier.def) && !resolve.is_prelude(later.def) {
                let generics: Vec<String> = earlier
                    .generics
                    .iter()
                    .map(|&g| resolve.def(g).name.clone())
                    .collect();
                let generics = if generics.is_empty() {
                    String::new()
                } else {
                    format!("<{}>", generics.join(", "))
                };
                d.with_note(format!(
                    "conflicting implementation in Sabiko's `core` library: `impl{generics} {} for {}`",
                    crate::traits::trait_ref_str(resolve, earlier.trait_, &earlier.trait_args),
                    earlier.self_ty.display(resolve)
                ))
            } else {
                d.with_label(earlier.span, "first implementation here")
            };
            sink.emit(d);
            conflicting.insert(later.def);
            conflicting.insert(earlier.def);
            if !swapped {
                break;
            }
        }
    }
    conflicting
}

/// A bound of a program's function or `impl` block that the `impl` blocks alone could
/// only prove through an endless chain of bounds (E0353, rustc's E0275 at the bound, as
/// its well-formedness check of where-clauses reports it): `impl<T, U: Lp<W<T>>> Lp<T>
/// for U` overflows at its own bound and at every `T: Lp<bool>`. Returns the traits
/// concerned, whose uses are then not judged again.
fn check_bound_overflow(
    resolve: &ResolveResults,
    items: &ItemTypes,
    conflicting: &HashSet<DefId>,
    sink: &mut DiagnosticSink,
) -> HashSet<DefId> {
    let mut overflowing = HashSet::default();
    let mut seen: HashSet<Span> = HashSet::default();
    let bounded = resolve
        .defs_of_kind(DefKind::Fn)
        .chain(resolve.defs_of_kind(DefKind::Impl))
        .filter(|&d| !resolve.is_prelude(d));
    for def in bounded {
        // The item's own bounds are assumed while its bounds are checked, as in rustc.
        let env = match resolve.def(def).kind {
            DefKind::Impl => items.predicates(def),
            _ => items.param_env(def),
        };
        for pred in items.predicates(def) {
            // A concrete bound has a check of its own ([`check_concrete_bounds`]).
            if pred.is_concrete() || !seen.insert(pred.span) {
                continue;
            }
            let culprits =
                items.overflowing_impls(&pred.self_ty, pred.trait_, &pred.args, env, false);
            // Overlapping blocks were reported instead, as rustc does.
            if culprits.is_empty() || culprits.iter().any(|d| conflicting.contains(d)) {
                continue;
            }
            let shown = pred.self_ty.display(resolve);
            let tr = crate::traits::trait_ref_str(resolve, pred.trait_, &pred.args);
            sink.emit(crate::traits::overflow_error(pred.span, &shown, &tr));
            overflowing.extend(culprits);
        }
    }
    overflowing
}

/// Whether only this file could implement `self_ty: tr<args>` (rustc's
/// `trait_ref_is_knowable` for the crate being compiled): the trait is the file's own, or
/// one of the types is a struct or enum of the file, so the orphan rule lets no other
/// crate add the impl. Coherence may then rely on its absence.
fn knowable(
    resolve: &ResolveResults,
    tr: DefId,
    self_ty: &Ty,
    args: &[Ty],
    vars: &[DefId],
) -> bool {
    let head = |ty: &Ty| {
        let mut ty = ty;
        while let Ty::Ref(_, inner) = ty {
            ty = inner;
        }
        match ty {
            Ty::Param(p) if vars.contains(p) => Head::Open,
            Ty::Adt(def, _) => Head::Adt(*def),
            _ => Head::Language,
        }
    };
    heads_are_knowable(resolve, tr, std::iter::once(self_ty).chain(args).map(head))
}

/// What a type is below its references, which the orphan rule looks through.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Head {
    /// Any type: it could be one of a crate depending on this one, which may implement even
    /// this file's trait for it (rustc's `Conflict::Downstream`).
    Open,
    Adt(DefId),
    /// A type of the language.
    Language,
}

/// [`knowable`] for a trait reference of `tr` whose types have the heads `heads`.
pub(crate) fn heads_are_knowable(
    resolve: &ResolveResults,
    tr: DefId,
    heads: impl Iterator<Item = Head>,
) -> bool {
    let mut local = !resolve.is_prelude(tr) && resolve.lang_of(tr).is_none();
    for head in heads {
        match head {
            Head::Open => return false,
            Head::Adt(def) => local |= !resolve.is_prelude(def),
            Head::Language => {}
        }
    }
    local
}

/// The type of an `impl` block of a trait with supertraits must implement them (E0341,
/// rustc's E0277), where the block's bounds hold.
fn check_supertraits(resolve: &ResolveResults, items: &ItemTypes, sink: &mut DiagnosticSink) {
    for imp in &items.impls {
        check_supertraits_of(resolve, items, imp, sink);
    }
}

/// [`check_supertraits`] for one block, or a derived impl ([`derived_impl`]).
fn check_supertraits_of(
    resolve: &ResolveResults,
    items: &ItemTypes,
    imp: &ImplDef,
    sink: &mut DiagnosticSink,
) {
    let name = &items.traits[&imp.trait_].name;
    let t = &items.traits[&imp.trait_];
    let (params, subst) = impl_trait_subst(items, imp);
    for bound in &t.supertraits {
        let sup = bound.trait_;
        let args = bound.args.iter();
        let args: Vec<Ty> = args
            .map(|a| at_block(items, &a.subst(&params, &subst), &imp.preds))
            .collect();
        let solution = items.implements(&imp.self_ty, sup, &args, &imp.preds);
        if solution == crate::traits::Solution::Yes {
            continue;
        }
        let ty = imp.self_ty.display(resolve);
        let sup_name = items.trait_ref_for(resolve, &imp.self_ty, sup, &args);
        if solution == crate::traits::Solution::Overflow {
            // One error per root cause: an overflowing block's own bound was reported.
            let culprits = items.overflowing_impls(&imp.self_ty, sup, &args, &imp.preds, true);
            if !culprits.iter().any(|&d| items.is_reported_impl(d)) {
                sink.emit(crate::traits::overflow_error(imp.span, &ty, &sup_name));
            }
            continue;
        }
        sink.emit(
            crate::traits::unsatisfied_error(imp.span, &ty, &sup_name).with_note(format!(
                "required by a bound in `{name}`: `trait {name}: {}`",
                resolve.def(sup).name
            )),
        );
    }
    for binding in items.super_bindings(imp.trait_, &imp.self_ty, &imp.trait_args) {
        let goal = binding.goal(&imp.self_ty);
        if let Some(d) = check_binding(resolve, items, &goal, &imp.preds, imp.span) {
            sink.emit(d.with_note(format!("required by a bound in `{name}`")));
        }
    }
}

/// Reports `goal`, what a bound or a trait's supertrait says of an associated type, where it
/// does not hold although its trait reference does (that is an error of its own): E0357
/// (rustc's E0271), or E0313 (E0284) where two of the bounds `env` say that the type is
/// different ones.
fn check_binding(
    resolve: &ResolveResults,
    items: &ItemTypes,
    goal: &Goal,
    env: &[Predicate],
    span: Span,
) -> Option<Diagnostic> {
    let goal = goal.map(|t| at_block(items, t, env));
    let (item, want) = goal.output.as_ref()?;
    let solution = items.holds_at(&goal, env, 0);
    if solution == Solution::Yes
        || items.implements(&goal.ty, goal.trait_, &goal.args, env) != Solution::Yes
    {
        return None;
    }
    let whole = goal.projection(*item);
    let (shown, want) = (whole.display(resolve), want.display(resolve));
    match items.normalize(&whole, env) {
        Ok(have) => {
            let have = have.display(resolve);
            Some(crate::traits::mismatch_error(span, &shown, &want, &have))
        }
        Err(Stuck::Conflicting) => Some(crate::traits::conflict_error(span, &shown, &want)),
        Err(_) => None,
    }
}

/// What each bound's trait says of its supertraits' associated types has to hold beside the
/// other bounds (rustc's well-formedness of a trait reference): `T: Sub + Sup<X = u8>` of a
/// `trait Sub: Sup<X = i32>` is an error, and so is `trait Both: Sub + Sup<X = u8>`. What the
/// bounds of a trait's `impl` block say themselves has to hold too, as rustc proves them for
/// the block's own trait reference: `impl<T: It<X = u8> + It<X = i32>> Tr for W<T>` is an
/// error, where a function with such bounds is only one where it uses `T::X`.
fn check_said_bindings(resolve: &ResolveResults, items: &ItemTypes, sink: &mut DiagnosticSink) {
    let failed = |pred: &Predicate, bindings: &[Binding], env: &[Predicate]| {
        let mut goals = bindings.iter().map(|b| b.goal(&pred.self_ty));
        let d = goals.find_map(|goal| check_binding(resolve, items, &goal, env, pred.span))?;
        Some((pred.span, d))
    };
    let mut seen: HashSet<Span> = HashSet::default();
    let mut report = |failed: Option<(Span, Diagnostic)>| {
        if let Some((_, d)) = failed.filter(|(span, _)| seen.insert(*span)) {
            sink.emit(d);
        }
    };
    for imp in &items.impls {
        let env = items.param_env(imp.def);
        // One for a block: each of two that differ fails.
        report((imp.preds.iter()).find_map(|pred| failed(pred, &pred.bindings, env)));
    }
    for tr in resolve.defs_of_kind(DefKind::Trait) {
        // Where the trait's `Self` may be unsized, a binding may be it, but not hold it.
        let Some(own) = crate::check::unsized_trait_self(resolve, items, tr) else {
            continue;
        };
        let methods = resolve.trait_members(tr).iter();
        let bounds = methods.flat_map(|&m| items.predicates(m));
        for pred in items.traits[&tr].supertraits.iter().chain(bounds) {
            if (pred.bindings.iter()).any(|b| crate::check::needs_sized_arg(&b.ty, own)) {
                report(Some((
                    pred.span,
                    crate::check::unsized_self_error(pred.span),
                )));
            }
        }
    }
    // Nothing more is said in most programs.
    if !items.supertraits_say_types {
        return;
    }
    let by_trait = |p: &Predicate, env: &[Predicate]| {
        failed(p, &items.super_bindings(p.trait_, &p.self_ty, &p.args), env)
    };
    let bounded = resolve
        .defs_of_kind(DefKind::Fn)
        .chain(resolve.defs_of_kind(DefKind::Impl));
    for def in bounded {
        for pred in items.predicates(def) {
            report(by_trait(pred, items.param_env(def)));
        }
    }
    for tr in resolve.defs_of_kind(DefKind::Trait) {
        let env = [self_bound(resolve, tr)];
        let supers = &items.traits[&tr].supertraits;
        // One for a trait, as for a block.
        let own = supers
            .iter()
            .find_map(|sup| failed(sup, &sup.bindings, &env));
        if own.is_some() {
            report(own);
            continue;
        }
        for sup in supers {
            report(by_trait(sup, &env));
            let normal = sup.map_types(|t| at_block(items, t, &env));
            report(
                unsized_bound(resolve, &normal)
                    .filter(|_| normal != *sup)
                    .map(|d| (sup.span, d)),
            );
        }
    }
}

/// `Self: tr` at the trait's own parameters, which holds in it.
fn self_bound(resolve: &ResolveResults, tr: DefId) -> Predicate {
    let params = resolve.trait_params(tr).iter();
    Predicate {
        self_ty: Ty::Param(resolve.trait_self(tr)),
        trait_: tr,
        args: params.map(|&p| Ty::Param(p)).collect(),
        bindings: Vec::new(),
        span: resolve.def(tr).span,
    }
}

/// Each method of a trait `impl` block must have its trait's signature, with `Self` the
/// block's type and the trait method's type parameters the block method's: the same
/// receiver (E0321, rustc's E0185/E0186), parameter count (E0322, E0050), number of type
/// parameters (E0343, E0049), types (E0321, E0053), and no bound on its type parameters
/// the trait's do not imply (E0344, E0276).
fn check_impl_methods(resolve: &ResolveResults, items: &ItemTypes, sink: &mut DiagnosticSink) {
    // The members of each block, in definition order, found in one pass.
    let mut members: HashMap<DefId, Vec<DefId>> = HashMap::default();
    for (i, info) in resolve.defs.iter().enumerate() {
        if let Some(parent) = info.parent {
            members
                .entry(parent)
                .or_default()
                .push(DefId(u32::try_from(i).expect("fewer than 2^32 items")));
        }
    }
    for imp in &items.impls {
        let trait_name = items.traits[&imp.trait_].name.clone();
        for &def in members.get(&imp.def).map_or(&[][..], Vec::as_slice) {
            let info = resolve.def(def);
            if resolve.impl_item(imp.def, &info.name) != Some(def) {
                // A second member of one name (E0210) is not the block's definition of
                // the trait's, and rustc does not compare it either.
                continue;
            }
            let Some(decl) = resolve.trait_item(imp.trait_, &info.name) else {
                continue;
            };
            match (info.kind, resolve.def(decl).kind) {
                // `check_drop_signature` judged it, with `Drop`'s own messages.
                (DefKind::Fn, DefKind::Fn) if resolve.is_lang_method(decl, LangItem::Drop) => {}
                (DefKind::Fn, DefKind::Fn) => {
                    check_impl_method(resolve, items, imp, &trait_name, decl, def, sink);
                }
                (DefKind::Const, DefKind::Const) => {
                    check_impl_const(resolve, items, imp, &trait_name, decl, def, sink);
                }
                // The resolver reported the mismatch.
                _ => {}
            }
        }
    }
}

/// The type `ty` of a trait's member at a block's type and arguments, normalised where
/// the bounds `env` of the block's member hold: `Self::Item` is what the block says. A
/// type without a normal form stays as it is, so nothing the block writes equals it.
fn at_block(items: &ItemTypes, ty: &Ty, env: &[Predicate]) -> Ty {
    items.normalize(ty, env).unwrap_or_else(|_| ty.clone())
}

/// A trait `impl` block's constant `def` has the type of its trait's `decl`, at the
/// block's type (E0321, rustc's E0326).
fn check_impl_const(
    resolve: &ResolveResults,
    items: &ItemTypes,
    imp: &ImplDef,
    trait_name: &str,
    decl: DefId,
    def: DefId,
    sink: &mut DiagnosticSink,
) {
    let (params, args) = impl_trait_subst(items, imp);
    let want = at_block(
        items,
        &items.const_ty(decl).subst(&params, &args),
        items.param_env(def),
    );
    let have = items.const_ty(def);
    if want == *have || want.references_error() || have.references_error() {
        return;
    }
    let name = &resolve.def(def).name;
    sink.emit(
        Diagnostic::error(
            ErrorCode::IMPL_SIGNATURE_MISMATCH,
            format!("implemented const `{name}` has an incompatible type for trait"),
        )
        .with_label(
            resolve.def(def).span,
            format!(
                "expected `{}`, found `{}`",
                want.display(resolve),
                have.display(resolve)
            ),
        )
        .with_label(
            resolve.def(decl).span,
            format!("type in trait `{trait_name}`"),
        ),
    );
}

fn check_impl_method(
    resolve: &ResolveResults,
    items: &ItemTypes,
    imp: &ImplDef,
    trait_name: &str,
    decl: DefId,
    def: DefId,
    sink: &mut DiagnosticSink,
) {
    if check_impl_shape(resolve, trait_name, decl, def, items, sink) {
        check_impl_types(resolve, items, imp, decl, def, sink);
    }
}

/// The receiver, parameter count and number of type parameters of a trait block's method
/// `def` against its trait's `decl`; `false` after a mismatch, which was reported.
fn check_impl_shape(
    resolve: &ResolveResults,
    trait_name: &str,
    decl: DefId,
    def: DefId,
    items: &ItemTypes,
    sink: &mut DiagnosticSink,
) -> bool {
    let name = &resolve.def(def).name;
    let (want, have) = (items.fn_sig(decl), items.fn_sig(def));
    match (want.self_kind, have.self_kind) {
        (Some(k), None) => {
            sink.emit(
                Diagnostic::error(
                    ErrorCode::IMPL_SIGNATURE_MISMATCH,
                    format!(
                        "method `{name}` has a `{}` declaration in the trait, but not in the impl",
                        k.as_str()
                    ),
                )
                .with_label(have.name_span, format!("expected `{}` in impl", k.as_str()))
                .with_label(want.name_span, format!("`{}` used in trait", k.as_str())),
            );
            return false;
        }
        (None, Some(k)) => {
            sink.emit(
                Diagnostic::error(
                    ErrorCode::IMPL_SIGNATURE_MISMATCH,
                    format!(
                        "method `{name}` has a `{}` declaration in the impl, but not in the trait",
                        k.as_str()
                    ),
                )
                .with_label(
                    have.param_spans[0],
                    format!("`{}` used in impl", k.as_str()),
                )
                .with_label(want.name_span, "trait method declared without `self`"),
            );
            return false;
        }
        _ => {}
    }
    if want.inputs.len() != have.inputs.len() {
        let (w, h) = (want.inputs.len(), have.inputs.len());
        let plural = |n: usize| if n == 1 { "parameter" } else { "parameters" };
        sink.emit(
            Diagnostic::error(
                ErrorCode::IMPL_PARAM_COUNT,
                format!(
                    "method `{name}` has {h} {} but the declaration in trait `{trait_name}::{name}` has {w}",
                    plural(h)
                ),
            )
            .with_label(have.name_span, format!("expected {w} {}, found {h}", plural(w)))
            .with_label(want.name_span, format!("trait requires {w} {}", plural(w))),
        );
        return false;
    }
    let (w, h) = (
        resolve.own_generics(decl).len(),
        resolve.own_generics(def).len(),
    );
    if w != h {
        let plural = |n: usize| {
            if n == 1 {
                "type parameter"
            } else {
                "type parameters"
            }
        };
        sink.emit(
            Diagnostic::error(
                ErrorCode::IMPL_GENERIC_COUNT,
                format!(
                    "method `{name}` has {h} {} but its trait declaration has {w} {}",
                    plural(h),
                    plural(w)
                ),
            )
            .with_label(have.name_span, format!("found {h} {}", plural(h)))
            .with_label(want.name_span, format!("expected {w} {}", plural(w))),
        );
        return false;
    }
    true
}

/// The parameter and return types of a trait block's method `def` against its trait's
/// `decl` at `Self` the block's type, and its own type parameters' bounds.
fn check_impl_types(
    resolve: &ResolveResults,
    items: &ItemTypes,
    imp: &ImplDef,
    decl: DefId,
    def: DefId,
    sink: &mut DiagnosticSink,
) {
    let name = &resolve.def(def).name;
    let (want, have) = (items.fn_sig(decl), items.fn_sig(def));
    let want_own = resolve.own_generics(decl);
    let have_own = resolve.own_generics(def);
    let (_, mut args) = impl_trait_subst(items, imp);
    args.extend(have_own.iter().map(|&p| Ty::Param(p)));
    let mismatch = |span: Span, label: String, want_span: Span| {
        Diagnostic::error(
            ErrorCode::IMPL_SIGNATURE_MISMATCH,
            format!("method `{name}` has an incompatible type for trait"),
        )
        .with_label(span, label)
        .with_label(want_span, "type in trait")
    };
    // As in rustc, the types are compared where the trait method's bounds hold too: the
    // block's may leave out what those say of an associated type.
    let mut decl_params = resolve.generics(decl).to_vec();
    decl_params.truncate(args.len());
    let declared = items.predicates(decl).iter().map(|w| Predicate {
        self_ty: w.self_ty.subst(&decl_params, &args),
        ..w.map_types(|t| t.subst(&decl_params, &args))
    });
    let mut env: Vec<Predicate> = declared.collect();
    env.extend(items.predicates(imp.def).iter().cloned());
    let env = crate::assoc::normalize_env(items, env);
    let env = env.as_slice();
    let inputs = want.inputs_with(&args);
    for (k, (e, h)) in inputs.iter().zip(&have.inputs).enumerate() {
        let (e, h) = (at_block(items, e, env), at_block(items, h, env));
        if e != h && !e.references_error() && !h.references_error() {
            let label = format!(
                "expected `{}`, found `{}`",
                e.display(resolve),
                h.display(resolve)
            );
            sink.emit(mismatch(have.param_spans[k], label, want.param_spans[k]));
            return;
        }
    }
    let out = at_block(items, &want.output_with(&args), env);
    let have_out = at_block(items, &have.output, env);
    if out != have_out && !out.references_error() && !have_out.references_error() {
        let label = format!(
            "expected return type `{}`, found `{}`",
            out.display(resolve),
            have_out.display(resolve)
        );
        sink.emit(mismatch(have.name_span, label, want.name_span));
        return;
    }
    // A bound of the method's own parameters must follow from the trait method's, with
    // the trait's parameters the block's arguments and the method's own the block
    // method's; any other, from the block's or from what holds everywhere.
    for pred in items.predicates(def) {
        let own = have_own.iter().position(|&p| pred.self_ty == Ty::Param(p));
        if pred.args.iter().any(Ty::references_error) {
            continue;
        }
        let pred_args: Vec<Ty> = pred.args.iter().map(|a| at_block(items, a, env)).collect();
        let follows = |k: usize| {
            items.predicates(decl).iter().any(|w| {
                let w_args: Vec<Ty> = w
                    .args
                    .iter()
                    .map(|a| at_block(items, &a.subst(&decl_params, &args), env))
                    .collect();
                w.self_ty == Ty::Param(want_own[k])
                    && items
                        .elaborate(w.trait_, &pred.self_ty, &w_args)
                        .iter()
                        .any(|(t, a)| {
                            let same = |(x, y): (&Ty, &Ty)| at_block(items, x, env) == *y;
                            *t == pred.trait_
                                && (a.iter().any(Ty::references_error)
                                    || a.iter().zip(&pred_args).all(same))
                        })
            })
        };
        let implied = match own {
            Some(k) => follows(k),
            None => items.implements(&pred.self_ty, pred.trait_, &pred_args, env) == Solution::Yes,
        };
        if !implied {
            let bound = crate::traits::trait_ref_str(resolve, pred.trait_, &pred.args);
            let param = pred.self_ty.display(resolve);
            sink.emit(
                Diagnostic::error(
                    ErrorCode::IMPL_STRICTER_BOUNDS,
                    "impl has stricter requirements than trait",
                )
                .with_label(
                    pred.span,
                    format!("impl has extra requirement `{param}: {bound}`"),
                )
                .with_label(want.name_span, "definition of the method in the trait"),
            );
            continue;
        }
        for binding in &pred.bindings {
            let goal = binding.goal(&pred.self_ty);
            if let Some(d) = check_binding(resolve, items, &goal, env, pred.span) {
                sink.emit(d.with_label(want.name_span, "definition of the method in the trait"));
            }
        }
    }
}

/// `drop` must be declared exactly `fn drop(&mut self)`: E0321 for another receiver or a
/// return type (rustc's E0053, E0186), E0322 for parameters after `&mut self` (E0050).
fn check_drop_signature(
    resolve: &ResolveResults,
    adt: DefId,
    f: &sabiko_ast::FnDecl,
    lens: &ArrayLens,
    sink: &mut DiagnosticSink,
) {
    let name = &resolve.def(adt).name;
    let incompatible = |span: Span, label: String| {
        Diagnostic::error(
            ErrorCode::IMPL_SIGNATURE_MISMATCH,
            "method `drop` has an incompatible type for trait `Drop`",
        )
        .with_label(span, label)
        .with_note("`Drop::drop` is declared as `fn drop(&mut self)`")
    };
    match f.self_param.as_ref().map(|sp| (sp.kind, sp.span)) {
        Some((SelfKind::Ref { mutable: true }, _)) => {}
        Some((SelfKind::Ref { mutable: false }, span)) => sink.emit(incompatible(
            span,
            format!("expected `&mut {name}`, found `&{name}`: types differ in mutability"),
        )),
        Some((SelfKind::Value { .. }, span)) => sink.emit(incompatible(
            span,
            format!("expected `&mut {name}`, found `{name}`"),
        )),
        None => sink.emit(
            Diagnostic::error(
                ErrorCode::IMPL_SIGNATURE_MISMATCH,
                "method `drop` has a `&mut self` declaration in the trait, but not in the impl",
            )
            .with_label(f.name.span, "expected `&mut self` in impl"),
        ),
    }
    if let Some(ret) = &f.ret {
        let ty = lower_sig_type(ret, resolve, lens);
        if !ty.is_unit() {
            sink.emit(incompatible(
                ret.span,
                format!("expected `()`, found `{}`", ty.display(resolve)),
            ));
        }
    }
    if !f.params.is_empty() {
        let found = f.params.len() + 1;
        let start = f.params[0].span;
        let end = f.params[f.params.len() - 1].span;
        sink.emit(
            Diagnostic::error(
                ErrorCode::IMPL_PARAM_COUNT,
                format!(
                    "method `drop` has {found} parameters but the declaration in trait `Drop::drop` has 1"
                ),
            )
            .with_label(
                Span::new(start.file, start.start, end.end),
                format!("expected 1 parameter, found {found}"),
            ),
        );
    }
}

/// The structs and enums of the file, in source order.
fn adt_defs(resolve: &ResolveResults) -> impl Iterator<Item = DefId> + '_ {
    resolve
        .defs
        .iter()
        .enumerate()
        .filter(|(_, d)| d.kind.is_type())
        .map(|(i, _)| DefId(u32::try_from(i).expect("fewer than 2^32 items")))
}

/// The structs whose values have drop glue (see [`ItemTypes::needs_drop`]), to a fixpoint:
/// a struct needs drop when it has an `impl Drop` or a field type that needs drop.
fn structs_needing_drop(resolve: &ResolveResults, items: &ItemTypes) -> HashSet<DefId> {
    let mut set: HashSet<DefId> = items.drop_impls.keys().copied().collect();
    let structs: Vec<DefId> = adt_defs(resolve).collect();
    loop {
        let before = set.len();
        let probe = ItemTypes {
            needs_drop: set.clone(),
            adts: items.adts.clone(),
            drop_impls: items.drop_impls.clone(),
            recursive_fields: items.recursive_fields.clone(),
            ..ItemTypes::default()
        };
        for &def in &structs {
            if items.adt(def).all_field_tys().any(|t| probe.needs_drop(t)) {
                set.insert(def);
            }
        }
        if set.len() == before {
            return set;
        }
    }
}

/// The type parameters of structs and enums that are used: they appear in a field
/// themselves, or as an argument of a type that uses the parameter it is for. The least
/// such set, as rustc's variances are: in `struct L<T> { A: L<T> }`, `T` is not used. A
/// field whose type was reported may have used any parameter, so all of its type's are.
fn used_params(resolve: &ResolveResults, items: &ItemTypes) -> HashSet<DefId> {
    let mut used: HashSet<DefId> = HashSet::default();
    // The arguments written for each parameter not known to be used, to be walked if it
    // turns out to be: each argument is walked once, whatever the order of the types.
    let mut waiting: HashMap<DefId, Vec<&Ty>> = HashMap::default();
    let mut newly_used: Vec<DefId> = Vec::new();
    let mut to_walk: Vec<&Ty> = Vec::new();
    for def in adt_defs(resolve) {
        let adt = items.adt(def);
        to_walk.extend(adt.all_field_tys());
        if adt.all_field_tys().any(Ty::references_error) {
            newly_used.extend(&adt.generics);
        }
    }
    loop {
        while let Some(param) = newly_used.pop() {
            if used.insert(param) {
                to_walk.extend(waiting.remove(&param).into_iter().flatten());
            }
        }
        let Some(ty) = to_walk.pop() else {
            return used;
        };
        match ty {
            Ty::Param(p) => newly_used.push(*p),
            Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => to_walk.push(inner),
            Ty::Tuple(elems) => to_walk.extend(elems.iter()),
            Ty::Adt(def, args) => {
                for (param, arg) in items.adt(*def).generics.iter().zip(args) {
                    if used.contains(param) {
                        to_walk.push(arg);
                    } else {
                        waiting.entry(*param).or_default().push(arg);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Every type parameter of a struct or enum must be used in a field (E0340, rustc's
/// E0392): an instance's references, drop glue and layout come from its fields. One that
/// only a recursive type (reported) passes on to itself has rustc's message for that.
fn check_unused_params(resolve: &ResolveResults, items: &ItemTypes, sink: &mut DiagnosticSink) {
    let used = used_params(resolve, items);
    for def in adt_defs(resolve) {
        let adt = items.adt(def);
        for &param in adt.generics.iter().filter(|p| !used.contains(p)) {
            let named = adt.all_field_tys().any(|t| t.mentions(param));
            let info = resolve.def(param);
            let name = &info.name;
            let d = if named && items.recursive_fields.contains_key(&def) {
                Diagnostic::error(
                    ErrorCode::UNUSED_TYPE_PARAMETER,
                    format!("type parameter `{name}` is only used recursively"),
                )
                .with_label(info.span, "type parameter must be used non-recursively")
                .with_note("all type parameters must be used in a non-recursive way to give an instance its contents")
            } else {
                Diagnostic::error(
                    ErrorCode::UNUSED_TYPE_PARAMETER,
                    format!("type parameter `{name}` is never used"),
                )
                .with_label(info.span, "unused type parameter")
                .with_note(format!(
                    "use `{name}` in a field of `{}`, or remove it",
                    adt.name
                ))
            };
            sink.emit(d);
        }
    }
}

/// The blocks and derives of the language traits (decision 86). A `Copy` type, derived or
/// implemented, needs every field `Copy` (E0417, rustc's E0204) and no `impl Drop`
/// (E0324, E0184): a copy would be dropped twice. A derived `Copy` needs `Clone` (E0341,
/// rustc's E0277), as a block's does (`check_supertraits`). A derive and a block of one
/// trait for one type conflict (E0215, E0119). An `impl Drop` block is for its type's
/// own parameters, in order (E0348, rustc's E0366), with no bounds of its own (E0349,
/// E0367).
fn check_lang_impls(resolve: &ResolveResults, items: &ItemTypes, sink: &mut DiagnosticSink) {
    for def in adt_defs(resolve) {
        let adt = items.adt(def);
        let own = adt.own_ty(def);
        for tr in BuiltinTrait::ALL {
            let Some(imp) = derived_impl(items, def, tr) else {
                continue;
            };
            if tr.is_comparison() {
                check_supertraits_of(resolve, items, &imp, sink);
            }
            // `Copy` asks more of the fields, below.
            if tr != BuiltinTrait::Copy {
                check_derived_fields(resolve, items, def, tr, &imp, sink);
            }
        }
        let Some(copy) = derived_impl(items, def, BuiltinTrait::Copy) else {
            continue;
        };
        let env = copy.preds;
        check_copy_type(
            resolve,
            items,
            def,
            &own,
            &env,
            adt.span,
            "`Copy` derived here",
            sink,
        );
        if let Some(clone) = items.lang_item(LangItem::Clone) {
            if items.implements(&own, clone, &[], &env) == crate::traits::Solution::No {
                sink.emit(
                    Diagnostic::error(
                        ErrorCode::UNSATISFIED_BOUND,
                        format!(
                            "the trait bound `{}: Clone` is not satisfied",
                            own.display(resolve)
                        ),
                    )
                    .with_label(adt.span, "`Copy` derived here")
                    .with_note(
                        "`Clone` is a supertrait of `Copy`: derive both, `#[derive(Clone, Copy)]`",
                    ),
                );
            }
        }
    }
    for imp in &items.impls {
        let Ty::Adt(def, args) = &imp.self_ty else {
            continue;
        };
        match items.lang_of(imp.trait_) {
            Some(LangItem::Copy) => check_copy_type(
                resolve,
                items,
                *def,
                &imp.self_ty,
                &imp.preds,
                imp.span,
                "`Copy` implemented here",
                sink,
            ),
            Some(LangItem::Drop) => check_drop_impl(resolve, imp, args, sink),
            _ => {}
        }
    }
}

/// The impl of `tr` the struct or enum `def` derives, as the block rustc expands the derive
/// to: for the type at its own parameters, under the bounds [`ItemTypes::builtin_impl`] asks
/// of them wherever the impl is used.
fn derived_impl(items: &ItemTypes, def: DefId, tr: BuiltinTrait) -> Option<ImplDef> {
    let adt = items.adt(def);
    let span = adt.derives.span(tr)?;
    let trait_ = items.builtin_trait_def(tr)?;
    let own = adt.own_ty(def);
    let trait_args = vec![own.clone(); items.trait_param_count(trait_)];
    let goals = items.builtin_goals(&own, trait_, &trait_args)?;
    let preds = goals
        .into_iter()
        .map(|goal| Predicate {
            self_ty: goal.ty,
            trait_: goal.trait_,
            args: goal.args,
            bindings: Vec::new(),
            span: adt.span,
        })
        .collect();
    Some(ImplDef {
        def,
        trait_,
        trait_args,
        generics: adt.generics.clone(),
        self_ty: own,
        preds,
        binding_order: Vec::new(),
        types: Vec::new(),
        span,
    })
}

/// A derive and an `impl` block of the program that overlap (E0215, rustc's E0119), as two
/// blocks do ([`check_overlap`]). The block is not one of `ItemTypes::conflicting`: rustc
/// reports what overflows through it besides.
fn check_derive_overlap(resolve: &ResolveResults, items: &ItemTypes, sink: &mut DiagnosticSink) {
    let blocks = (items.impls.iter())
        .take_while(|imp| !resolve.is_prelude(imp.def))
        .filter_map(|imp| Some((imp, items.builtin_trait(imp.trait_)?)));
    for (imp, tr) in blocks {
        let Ty::Adt(def, _) = imp.self_ty else {
            continue;
        };
        let Some(derive) = derived_impl(items, def, tr) else {
            continue;
        };
        if overlap(resolve, items, &derive, imp).is_none() {
            continue;
        }
        let (name, shown) = (tr.name(), imp.self_ty.display(resolve));
        sink.emit(
            conflicting_derive(name, &shown)
                .with_label(
                    imp.span,
                    format!("conflicting implementation for `{shown}`"),
                )
                .with_label(
                    items.adt(def).span,
                    format!("first implementation here, by `#[derive({name})]`"),
                ),
        );
    }
}

/// A derived method calls its trait's on each field, so each field's type implements the
/// trait where the bounds of the derived impl `imp` of `tr` hold: E0341 at the field
/// (rustc's E0277), and for `PartialEq`, which rustc's derive compares with `==`, E0306
/// (E0369). Where the method calls nothing (`Eq`, and a `clone` that only copies), rustc
/// asserts it once for each type written as a plain name; a `partial_cmp` that is `cmp` asks
/// nothing of the fields.
fn check_derived_fields(
    resolve: &ResolveResults,
    items: &ItemTypes,
    def: DefId,
    tr: BuiltinTrait,
    imp: &ImplDef,
    sink: &mut DiagnosticSink,
) {
    let adt = items.adt(def);
    if tr == BuiltinTrait::PartialOrd && adt.derives.partial_cmp_is_cmp() {
        return;
    }
    let once = tr == BuiltinTrait::Eq || tr == BuiltinTrait::Clone && adt.derives.clone_copies();
    let mut asserted: HashSet<DefId> = HashSet::default();
    for (k, field) in adt.all_fields().enumerate() {
        // E0206 is that field's error.
        if items.is_recursive_field(def, k) {
            continue;
        }
        if let (true, Ty::Adt(d, args)) = (once, &field.ty) {
            if args.is_empty() && !asserted.insert(*d) {
                continue;
            }
        }
        let args = vec![field.ty.clone(); imp.trait_args.len()];
        if items.implements(&field.ty, imp.trait_, &args, &imp.preds)
            == crate::traits::Solution::Yes
        {
            continue;
        }
        let shown = field.ty.display(resolve);
        let name = tr.name();
        let (code, message) = if tr == BuiltinTrait::PartialEq {
            (
                ErrorCode::INVALID_BINARY_OP,
                format!("binary operation `==` cannot be applied to type `{shown}`"),
            )
        } else {
            (
                ErrorCode::UNSATISFIED_BOUND,
                format!("the trait bound `{shown}: {name}` is not satisfied"),
            )
        };
        sink.emit(
            Diagnostic::error(code, message)
                .with_label(
                    field.span,
                    format!("the trait `{name}` is not implemented for `{shown}`"),
                )
                .with_label(adt.span, format!("`{name}` derived here")),
        );
    }
}

/// The struct or enum `def` at the type `ty` (its own parameters, or a block's type) is
/// `Copy` where `env` holds: no `impl Drop` (E0324) and only `Copy` fields (E0417).
#[allow(clippy::too_many_arguments)]
fn check_copy_type(
    resolve: &ResolveResults,
    items: &ItemTypes,
    def: DefId,
    ty: &Ty,
    env: &[Predicate],
    span: Span,
    what: &str,
    sink: &mut DiagnosticSink,
) {
    let adt = items.adt(def);
    if items.drop_impl(def).is_some() {
        sink.emit(
            Diagnostic::error(
                ErrorCode::COPY_WITH_DESTRUCTOR,
                "the trait `Copy` cannot be implemented for this type; the type has a destructor",
            )
            .with_label(span, "`Copy` not allowed on types with destructors")
            .with_note(format!(
                "`{}` implements `Drop`; a copy would be dropped twice",
                adt.name
            )),
        );
    }
    let Ty::Adt(_, args) = ty else {
        return;
    };
    for (k, field) in adt.all_fields().enumerate() {
        // E0206 is that field's error.
        if items.is_recursive_field(def, k) {
            continue;
        }
        let field_ty = adt.field_ty(&field.ty, args);
        if !items.is_copy_in(&field_ty, env) {
            sink.emit(
                Diagnostic::error(
                    ErrorCode::COPY_NOT_IMPLEMENTABLE,
                    format!(
                        "the trait `Copy` cannot be implemented for type `{}`",
                        adt.name
                    ),
                )
                .with_label(
                    field.span,
                    format!(
                        "this field does not implement `Copy`: `{}`",
                        field_ty.display(resolve)
                    ),
                )
                .with_label(span, what),
            );
        }
    }
}

/// An `impl Drop` block is for its type's own parameters, each once and in order (E0348,
/// rustc's E0366, which allows any order), and has no bounds (E0349, E0367): drop glue
/// runs it for every instance.
fn check_drop_impl(
    resolve: &ResolveResults,
    imp: &ImplDef,
    args: &[Ty],
    sink: &mut DiagnosticSink,
) {
    let own = args.len() == imp.generics.len()
        && args
            .iter()
            .zip(&imp.generics)
            .all(|(a, p)| *a == Ty::Param(*p));
    if !own {
        sink.emit(
            Diagnostic::error(
                ErrorCode::DROP_IMPL_SPECIALIZED,
                "`Drop` impls cannot be specialized",
            )
            .with_label(
                imp.span,
                format!("`{}` is not the type's own parameters", imp.self_ty.display(resolve)),
            )
            .with_note("an `impl Drop` is for every instance: `impl<A, B> Drop for Pair<A, B>`, its parameters in order"),
        );
    } else if let Some(pred) = imp.preds.first() {
        sink.emit(
            Diagnostic::error(
                ErrorCode::DROP_IMPL_BOUNDS,
                "`Drop` impl requires bounds the type does not require",
            )
            .with_label(pred.span, "a bound the struct or enum does not have")
            .with_note("an `impl Drop` is for every instance; bounds on struct and enum parameters are not supported yet"),
        );
    }
}

/// A struct that contains itself by value has infinite size. Mutually recursive structs
/// are reported once, together.
fn check_recursive_structs(resolve: &ResolveResults, items: &ItemTypes, sink: &mut DiagnosticSink) {
    let mut reported: HashSet<DefId> = HashSet::default();
    let mut done = HashSet::default();
    for def in adt_defs(resolve) {
        if reported.contains(&def) || done.contains(&def) {
            continue;
        }
        let mut stack = vec![def];
        if let Some(cycle) = find_cycle(def, items, &mut stack, &mut done) {
            reported.extend(cycle.iter().copied());
            // Not found again from a type that holds one of them.
            done.extend(cycle.iter().copied());
            let names: Vec<String> = cycle
                .iter()
                .map(|d| format!("`{}`", items.adt(*d).name))
                .collect();
            let (what, list) = if names.len() == 1 {
                ("type", names[0].clone())
            } else {
                (
                    "types",
                    format!(
                        "{} and {}",
                        names[..names.len() - 1].join(", "),
                        names[names.len() - 1]
                    ),
                )
            };
            let mut d = Diagnostic::error(
                ErrorCode::RECURSIVE_TYPE,
                format!("recursive {what} {list} have infinite size"),
            );
            if names.len() == 1 {
                d.message = format!("recursive type {list} has infinite size");
            }
            for member in &cycle {
                d = d.with_label(items.adt(*member).span, "recursive type has infinite size");
            }
            sink.emit(d.with_note(
                "a struct or enum cannot contain itself by value; indirection (`Box<T>`) arrives in Phase 7",
            ));
        }
    }
}

/// The fields through which a struct or enum holds itself by value (E0206), by their
/// index among [`AdtDef::all_field_tys`]. The graph is of definitions, not instances: a
/// field of `L<T>` holding an `L<W<T>>` leads to ever new instances, but back to `L`.
fn recursive_fields(resolve: &ResolveResults, items: &ItemTypes) -> HashMap<DefId, HashSet<usize>> {
    let adts: Vec<DefId> = adt_defs(resolve).collect();
    let index: HashMap<DefId, usize> = adts.iter().enumerate().map(|(i, &d)| (d, i)).collect();
    // The structs and enums each field of each one holds.
    let held: Vec<Vec<Vec<usize>>> = adts
        .iter()
        .map(|&def| {
            let fields = items.adt(def).all_field_tys();
            fields
                .map(|ty| {
                    let mut out = Vec::new();
                    structs_by_value(ty, &mut out);
                    out.iter().map(|d| index[d]).collect()
                })
                .collect()
        })
        .collect();
    let graph: Vec<Vec<usize>> = held.iter().map(|fields| fields.concat()).collect();
    let component = strongly_connected_components(&graph);
    let mut out: HashMap<DefId, HashSet<usize>> = HashMap::default();
    for (i, fields) in held.iter().enumerate() {
        for (k, held) in fields.iter().enumerate() {
            // A field staying in its type's component closes a cycle.
            if held.iter().any(|&j| component[j] == component[i]) {
                out.entry(adts[i]).or_default().insert(k);
            }
        }
    }
    out
}

/// Whether `ty` holds an array anywhere (by value or behind a reference).
pub(crate) fn has_array(ty: &Ty) -> bool {
    match ty {
        Ty::Array(..) | Ty::Slice(_) => true,
        Ty::Ref(_, inner) => has_array(inner),
        Ty::Tuple(elems) => elems.iter().any(has_array),
        _ => false,
    }
}

/// The structs `ty` holds by value: itself, or the elements of a tuple or an array,
/// recursively.
fn structs_by_value(ty: &Ty, out: &mut Vec<DefId>) {
    match ty {
        // Each argument of a generic type is held by value too: fields hold no references.
        Ty::Adt(def, args) => {
            out.push(*def);
            for a in args {
                structs_by_value(a, out);
            }
        }
        Ty::Array(elem, _) => structs_by_value(elem, out),
        Ty::Tuple(elems) => {
            for e in elems.iter() {
                structs_by_value(e, out);
            }
        }
        _ => {}
    }
}

/// Depth-first search for a by-value cycle starting at `current` (already on `stack`).
/// Returns the members of the cycle, in source order.
fn find_cycle(
    current: DefId,
    items: &ItemTypes,
    stack: &mut Vec<DefId>,
    done: &mut HashSet<DefId>,
) -> Option<Vec<DefId>> {
    for field_ty in items.adt(current).all_field_tys() {
        let mut contained = Vec::new();
        structs_by_value(field_ty, &mut contained);
        for next in &contained {
            if let Some(pos) = stack.iter().position(|d| d == next) {
                let mut members = stack[pos..].to_vec();
                members.sort();
                return Some(members);
            }
            if done.contains(next) {
                continue;
            }
            stack.push(*next);
            let found = find_cycle(*next, items, stack, done);
            stack.pop();
            if found.is_some() {
                return found;
            }
        }
    }
    done.insert(current);
    None
}

#[cfg(test)]
mod tests {
    use super::strongly_connected_components;

    /// A cycle and a node outside it: the walk meets visited nodes, which it must not
    /// enter again (a mutant that did ran away, #165).
    #[test]
    fn strongly_connected_components_of_a_cycle() {
        let component = strongly_connected_components(&[vec![1], vec![0], vec![0, 2]]);
        assert_eq!(component[0], component[1]);
        assert_ne!(component[0], component[2]);
        let component = strongly_connected_components(&[vec![1], vec![2], vec![]]);
        assert_ne!(component[0], component[1]);
        assert_ne!(component[1], component[2]);
        assert_eq!(strongly_connected_components(&[vec![0]]), vec![0]);
    }

    /// The type checker's postcondition (decision 94) for traits and trait `impl` blocks:
    /// an error type left in a trait's default or supertrait argument, in a block's type,
    /// its trait's arguments or its bounds' arguments, or a block left out, where no
    /// error was reported, is an internal error at the item.
    #[test]
    fn unreported_errors_in_traits_and_impl_blocks() {
        use sabiko_resolve::DefKind;

        use crate::ty::Ty;

        let src = "\
struct S;
trait Sup<T> { }
trait Tr<T = i32>: Sup<T> { }
trait Conv<T> { }
impl Sup<i32> for S { }
impl Tr for S { }
impl<U: Sup<bool>> Conv<U> for S { }
";
        let (ast, resolve, mut results) = crate::tests::checked(src);
        let unreported =
            |results: &crate::TypeckResults| crate::tests::unreported(src, &ast, &resolve, results);
        assert!(unreported(&results).is_empty());
        let tr = resolve
            .defs_of_kind(DefKind::Trait)
            .find(|d| resolve.def(*d).name == "Tr")
            .unwrap();
        let pair = |t: Ty| Ty::Tuple(Box::new(vec![Ty::I32, t]));
        // The default of `Tr`'s parameter, then its supertrait's argument instead.
        let items = &mut results.items;
        let default = items.traits.get_mut(&tr).unwrap().defaults[0].replace(Ty::Error);
        assert_eq!(
            unreported(&results),
            ["trait Tr<T = i32>: Sup<T> { }: the type is `{error}`"]
        );
        let items = &mut results.items;
        let t = items.traits.get_mut(&tr).unwrap();
        t.defaults[0] = default;
        let sup_arg = std::mem::replace(&mut t.supertraits[0].args[0], pair(Ty::Error));
        assert_eq!(
            unreported(&results),
            ["trait Tr<T = i32>: Sup<T> { }: the type is `(i32, {error})`"]
        );
        results.items.traits.get_mut(&tr).unwrap().supertraits[0].args[0] = sup_arg;
        // A block's type, its trait's argument, and its bound's argument.
        let items = &mut results.items;
        items.impls[0].self_ty = Ty::Error;
        items.impls[1].trait_args[0] = pair(Ty::Error);
        let conv = items.impls[2].def;
        items.predicates.get_mut(&conv).unwrap()[0].args[0] = Ty::shared_ref(Ty::Error);
        assert_eq!(
            unreported(&results),
            [
                "impl Sup<i32> for S { }: the type is `{error}`",
                "impl Tr for S { }: the type is `(i32, {error})`",
                "impl<U: Sup<bool>> Conv<U> for S { }: the type is `&{error}`",
            ]
        );
        // A block whose trait resolved but that was not collected.
        let (_, _, mut results) = crate::tests::checked(src);
        let dropped = results.items.impls[1].def;
        results.items.impl_index.remove(&dropped);
        assert_eq!(
            unreported(&results),
            ["impl Tr for S { }: the `impl` block was left out without an error"]
        );
    }

    /// Whether each parameter is used is decided in one walk of each argument, whatever
    /// the order of the types: a chain in which each struct passes its parameter on to
    /// the next one once took a pass over the file for each struct.
    #[test]
    fn used_params_of_a_forward_chain() {
        // The other walks of a chain recurse once per link: the stack of the compiler's own
        // thread, as a test thread's 2 MiB is too small in a debug build.
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(check_forward_chain)
            .expect("spawn the test thread")
            .join()
            .expect("the check passes");
    }

    fn check_forward_chain() {
        use std::fmt::Write as _;
        let n = 1500;
        let mut src = String::new();
        for k in 0..n {
            let _ = writeln!(src, "struct A{k}<T, U> {{ X: A{}<T, U> }}", k + 1);
        }
        let _ = writeln!(src, "struct A{n}<T, U> {{ X: T }}");
        let mut sink = sabiko_diagnostics::DiagnosticSink::new();
        let mut ast = sabiko_parser::parse_file(sabiko_span::FileId(0), &src, &mut sink);
        let resolve = sabiko_resolve::resolve(&mut ast, &mut sink);
        let items = crate::typeck(&ast, &resolve, &mut sink).items;
        let start = std::time::Instant::now();
        let used = super::used_params(&resolve, &items);
        let elapsed = start.elapsed();
        let named = |p| resolve.def(p).name.as_str();
        let of_type = |name| used.iter().filter(|&&p| named(p) == name).count();
        assert_eq!((of_type("T"), of_type("U")), (n + 1, 0));
        // Milliseconds; the passes took seconds.
        assert!(
            elapsed < std::time::Duration::from_millis(500),
            "{elapsed:?}"
        );
    }
}

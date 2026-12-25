//! Origins ("regions") for the loan check.
//!
//! Sabiko has no lifetime syntax yet, so every reference type gets an inferred origin:
//! a [`RegionTy`] mirrors a [`Ty`] and carries one [`Origin`] per `Ref` node. Struct
//! fields never write a reference in this phase, so origins appear along chains of `Ref`s
//! (`&&T`, `&mut &T`), in the elements of tuples (`(&T, &mut U)`), in the element of an
//! array or slice, represented as a one-element tuple (`[&T; 3]`), and in the generic
//! arguments of a struct or enum instance (`Opt<&T>`), whose fields share the arguments'
//! origins (#115).
//!
//! Function signatures use *universal* origins: one per reference in the parameter types.
//! The return type follows Rust's elision rules: in a method taking `&self` or `&mut self`
//! every reference in the return type has `self`'s origin; otherwise, when exactly one
//! origin occurs across all parameters, every reference in the return type uses it; failing
//! both, the signature is unusable and the caller reports E0416.
//!
//! This module also defines the atom newtypes the Polonius engine indexes its facts with.

use polonius_engine::Atom;
use sabiko_mir::{Mutability, PlaceElem, Ty};

use sabiko_resolve::{DefId, LangItem};
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_types::traits::Predicate;
use sabiko_types::{FnSig, ImplDef, ItemTypes, SelfKind};

macro_rules! atom {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub usize);

        impl $name {
            #[must_use]
            pub const fn index(self) -> usize {
                self.0
            }
        }

        impl From<usize> for $name {
            fn from(index: usize) -> Self {
                Self(index)
            }
        }

        impl From<$name> for usize {
            fn from(atom: $name) -> usize {
                atom.0
            }
        }

        impl Atom for $name {
            fn index(self) -> usize {
                self.0
            }
        }
    };
}

atom!(
    /// A region: the set of loans a reference may hold.
    Origin
);
atom!(
    /// A borrow, `&place` or `&mut place`, in order of appearance in the body. Universal
    /// origins get placeholder loans numbered after the real ones.
    Loan
);
atom!(
    /// A point in the CFG: `Start` or `Mid` of a MIR location (see `facts::LocationTable`).
    Point
);
atom!(
    /// A MIR local.
    Variable
);
atom!(
    /// A move path. Unused: the move checker is a separate dataflow analysis.
    Path
);

/// Hands out fresh origins.
#[derive(Debug, Default)]
pub struct OriginSupply {
    next: usize,
}

impl OriginSupply {
    pub fn fresh(&mut self) -> Origin {
        let origin = Origin(self.next);
        self.next += 1;
        origin
    }
}

/// A type with an origin on every reference.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RegionTy {
    Ref(Mutability, Origin, Box<RegionTy>),
    /// A tuple with references among its elements.
    Tuple(Vec<RegionTy>),
    /// A struct or enum instance with references among its generic arguments: the region
    /// types of its arguments, and those of its fields (by variant, a struct's at 0),
    /// which hold the arguments' origins.
    Adt {
        args: Vec<RegionTy>,
        fields: Vec<Vec<RegionTy>>,
    },
    /// Anything without references: primitives, structs, `()`, `!`, errors.
    Other,
}

impl RegionTy {
    /// `ty` with a fresh origin on every reference.
    pub fn fresh(ty: &Ty, items: &ItemTypes, supply: &mut OriginSupply) -> Self {
        Params::none(items).fresh(ty, supply)
    }

    /// `ty` with the same origin on every reference (the elided return type).
    #[must_use]
    pub fn uniform(ty: &Ty, origin: Origin, items: &ItemTypes) -> Self {
        Params::none(items).uniform(ty, Some(origin))
    }

    /// The region type of an instance of the struct or enum `def` whose arguments have the
    /// region types `args`: each field's, with the type's parameters replaced by them.
    /// Without `with_fields`, its fields are left out.
    fn adt(def: DefId, args: Vec<RegionTy>, items: &ItemTypes, with_fields: bool) -> Self {
        if args.iter().all(|a| *a == RegionTy::Other) {
            return RegionTy::Other;
        }
        if !with_fields {
            return RegionTy::Adt {
                args,
                fields: Vec::new(),
            };
        }
        let adt = items.adt(def);
        // A field's type names no associated type: a struct's parameters take no bounds.
        let params = Params {
            defs: &adt.generics,
            args: &args,
            projected: Projected::default(),
            items,
            with_fields,
        };
        let variants: Vec<&[sabiko_types::FieldDef]> = if adt.is_enum() {
            adt.variants().iter().map(|v| v.fields.as_slice()).collect()
        } else {
            vec![adt.fields.as_slice()]
        };
        // Field types write no reference (Phase 9), so nothing here takes a new origin.
        let mut unused = OriginSupply::default();
        let fields = variants
            .iter()
            .map(|fs| {
                fs.iter()
                    .map(|f| params.fresh(&f.ty, &mut unused))
                    .collect()
            })
            .collect();
        RegionTy::Adt { args, fields }
    }

    /// Every origin in the type, depth first, outermost first along each chain of
    /// references, tuple elements left to right.
    #[must_use]
    pub fn origins(&self) -> Vec<Origin> {
        let mut out = Vec::new();
        self.sites(&mut Vec::new(), &mut |origin, _: &[SiteElem]| {
            out.push(origin);
        });
        out
    }

    /// Calls `f` with every origin in the type and the projection from a value of this
    /// type to the reference carrying it (`[]` for the outermost reference, `[Deref]` for
    /// the one it points to, `[Field(1)]` for the second element of a tuple).
    pub fn sites(&self, path: &mut Vec<SiteElem>, f: &mut impl FnMut(Origin, &[SiteElem])) {
        match self {
            Self::Ref(_, origin, inner) => {
                f(*origin, path);
                path.push(SiteElem::Deref);
                inner.sites(path, f);
                path.pop();
            }
            Self::Tuple(elems) => {
                for (i, e) in elems.iter().enumerate() {
                    path.push(SiteElem::Field(i));
                    e.sites(path, f);
                    path.pop();
                }
            }
            Self::Adt { args, .. } => {
                for (i, a) in args.iter().enumerate() {
                    path.push(SiteElem::Arg(i));
                    a.sites(path, f);
                    path.pop();
                }
            }
            Self::Other => {}
        }
    }

    /// The type of `*self`; `Other` when `self` is not a reference.
    #[must_use]
    pub fn referent(&self) -> &RegionTy {
        match self {
            Self::Ref(_, _, inner) => inner,
            Self::Tuple(_) | Self::Adt { .. } | Self::Other => &Self::Other,
        }
    }

    /// The type of a place built from `self` by `projection`. A field of a struct is
    /// `Other` (struct fields hold no references); a tuple element has its own origins.
    #[must_use]
    pub fn project(&self, projection: &[PlaceElem]) -> &RegionTy {
        let mut cur = self;
        let mut variant = None;
        for elem in projection {
            match (elem, cur) {
                (PlaceElem::Deref, _) => cur = cur.referent(),
                (PlaceElem::Field(index, _), Self::Tuple(elems)) => match elems.get(*index) {
                    Some(e) => cur = e,
                    None => return &Self::Other,
                },
                // A field of an instance holds its arguments' origins.
                (PlaceElem::Field(index, _), Self::Adt { fields, .. }) => {
                    match fields.get(variant.unwrap_or(0)).and_then(|f| f.get(*index)) {
                        Some(f) => cur = f,
                        None => return &Self::Other,
                    }
                }
                // An array holding references is a one-element tuple of its element.
                (PlaceElem::Index(_) | PlaceElem::ConstantIndex { .. }, Self::Tuple(elems)) => {
                    match elems.first() {
                        Some(e) => cur = e,
                        None => return &Self::Other,
                    }
                }
                // Part of an array or a slice holds its element type's origins too.
                (PlaceElem::Subslice { .. }, _) => {}
                (
                    PlaceElem::Field(..) | PlaceElem::Index(_) | PlaceElem::ConstantIndex { .. },
                    _,
                ) => return &Self::Other,
                (PlaceElem::Downcast(v), _) => {
                    variant = Some(*v);
                    continue;
                }
            }
            variant = None;
        }
        cur
    }

    /// Replaces every origin of the type, in its fields' types too, by what `f` gives.
    pub fn map_origins(&mut self, f: &mut impl FnMut(Origin) -> Origin) {
        match self {
            Self::Ref(_, origin, inner) => {
                *origin = f(*origin);
                inner.map_origins(f);
            }
            Self::Tuple(elems) => elems.iter_mut().for_each(|e| e.map_origins(f)),
            Self::Adt { args, fields } => args
                .iter_mut()
                .chain(fields.iter_mut().flatten())
                .for_each(|e| e.map_origins(f)),
            Self::Other => {}
        }
    }
}

/// One step of the path from a parameter to a reference in its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteElem {
    Deref,
    Field(usize),
    /// Inside the generic argument at this index of a struct or enum instance.
    Arg(usize),
}

/// The origins of one function signature.
#[derive(Clone, Debug)]
pub struct SigRegions {
    pub inputs: Vec<RegionTy>,
    /// `None` when the return type contains a reference but elision cannot pick its
    /// origin (E0416).
    pub output: Option<RegionTy>,
    /// How many reference origins the parameters introduce, for the E0416 note.
    pub input_origins: usize,
    /// The region types of the call's generic arguments.
    pub generic: Vec<RegionTy>,
    /// What the blocks giving the signature's associated types relate, as
    /// [`bound_region_links`] returns it.
    pub links: Vec<(RegionTy, RegionTy)>,
}

impl SigRegions {
    /// `(origin, parameter index, path)` for every parameter origin: `path` leads from
    /// the parameter to the reference with this origin (`[]` for `x: &T`, `[Deref]` for
    /// the inner reference of `x: &mut &T`, `[Field(1)]` for `t.1` of `t: (i32, &T)`).
    #[must_use]
    pub fn input_origin_sites(&self) -> Vec<(Origin, usize, Vec<SiteElem>)> {
        let mut out = Vec::new();
        for (param, ty) in self.inputs.iter().enumerate() {
            ty.sites(&mut Vec::new(), &mut |origin, path| {
                out.push((origin, param, path.to_vec()));
            });
        }
        out
    }

    /// Implied bounds: inside `&'a &'b T` (or `&'a (&'b T, U)`) the referent outlives the
    /// reference, `'b: 'a`, returned as `(longer, shorter)` pairs, i.e. Polonius'
    /// `known_placeholder_subset`.
    pub fn implied_bounds(&self) -> Vec<(Origin, Origin)> {
        fn walk(ty: &RegionTy, out: &mut Vec<(Origin, Origin)>) {
            match ty {
                RegionTy::Ref(_, outer, inner) => {
                    for inner_origin in inner.origins() {
                        out.push((inner_origin, *outer));
                    }
                    walk(inner, out);
                }
                RegionTy::Tuple(elems) | RegionTy::Adt { args: elems, .. } => {
                    for e in elems {
                        walk(e, out);
                    }
                }
                RegionTy::Other => {}
            }
        }
        let mut out = Vec::new();
        for ty in &self.inputs {
            walk(ty, &mut out);
        }
        out
    }
}

/// The origins of a function's own signature `sig`, whose type parameters (and associated
/// types of them) hold no reference of its body: fresh ones for the parameters, and the
/// return type elided by Rust's rules. A method taking `&self` or `&mut self` returns
/// references with `self`'s origin, whatever its other parameters; otherwise with the one
/// origin of the parameters, if there is exactly one.
pub fn signature_regions(sig: &FnSig, items: &ItemTypes, supply: &mut OriginSupply) -> SigRegions {
    sig_regions(sig, Vec::new(), Projected::default(), items, supply)
}

/// [`signature_regions`] for a call of the function at the generic arguments
/// `generic_args` (none for one that is not generic). Each argument gets its origins
/// once, and every occurrence of its parameter shares them, as rustc's `T = &'1 i32` does:
/// `Id::<&i32>(&y)` returns a reference with the argument's origin. Elision counts only
/// the references the signature writes, not those of the arguments.
///
/// An associated type of the arguments (`T::Item`, #117) has the region type the block
/// giving it makes of theirs ([`Projector`]), where the caller's bounds `caller_env` hold:
/// `First(Once { V: &x })` for `fn First<I: Iter>(i: I) -> I::Item` holds `x`'s loan.
///
/// # Errors
///
/// When that block cannot be followed: an internal error the caller reports (E0900), as
/// for [`bound_region_links`], never a type without the loans.
pub fn call_regions(
    sig: &FnSig,
    generic_args: &[Ty],
    items: &ItemTypes,
    caller_env: &[Predicate],
    supply: &mut OriginSupply,
) -> Result<SigRegions, String> {
    let args: Vec<RegionTy> = generic_args
        .iter()
        .map(|t| RegionTy::fresh(t, items, supply))
        .collect();
    let mut links = Vec::new();
    let projected = Projector {
        items,
        caller_env,
        supply,
        links: &mut links,
        with_fields: true,
    }
    .all(
        sig.inputs.iter().chain([&sig.output]),
        &Instance {
            defs: &sig.generics,
            tys: generic_args,
            regions: &args,
        },
        0,
    )?;
    let mut regions = sig_regions(sig, args, projected, items, supply);
    regions.links = links;
    Ok(regions)
}

/// The origins of `sig` where its type parameters stand for the region types `args` (none
/// for the function's own signature) and its associated types for `projected`.
fn sig_regions(
    sig: &FnSig,
    args: Vec<RegionTy>,
    projected: Projected,
    items: &ItemTypes,
    supply: &mut OriginSupply,
) -> SigRegions {
    let params = Params {
        defs: if args.is_empty() { &[] } else { &sig.generics },
        args: &args,
        projected,
        items,
        with_fields: true,
    };
    let inputs: Vec<RegionTy> = sig
        .inputs
        .iter()
        .map(|ty| params.fresh(ty, supply))
        .collect();
    let mut input_origins = Vec::new();
    for (ty, region) in sig.inputs.iter().zip(&inputs) {
        written_origins(ty, region, &mut input_origins);
    }
    let self_origin = match (sig.self_kind, inputs.first()) {
        (Some(SelfKind::Ref { .. }), Some(RegionTy::Ref(_, origin, _))) => Some(*origin),
        _ => None,
    };
    let output = if !sig.output.has_ref() {
        Some(params.uniform(&sig.output, None))
    } else if let Some(origin) = self_origin {
        Some(params.uniform(&sig.output, Some(origin)))
    } else if let [single] = input_origins[..] {
        Some(params.uniform(&sig.output, Some(single)))
    } else {
        None
    };
    SigRegions {
        inputs,
        output,
        input_origins: input_origins.len(),
        generic: args,
        links: Vec::new(),
    }
}

/// The region types of the associated types of a signature, a bound or a block's type, by
/// the type as written there.
type Projected = HashMap<Ty, RegionTy>;

/// Type parameters with the types and region types they stand for: a call's or a block's.
struct Instance<'a> {
    defs: &'a [DefId],
    tys: &'a [Ty],
    regions: &'a [RegionTy],
}

/// Finds the region types of associated types (#117): the block that proves the trait
/// reference is followed as [`bound_region_links`] follows one, so its parameters stand
/// for region types of the call, and the type it writes is read with those.
struct Projector<'a> {
    items: &'a ItemTypes,
    caller_env: &'a [Predicate],
    supply: &'a mut OriginSupply,
    /// What the blocks' headers relate.
    links: &'a mut Vec<(RegionTy, RegionTy)>,
    /// [`Params::with_fields`] of the region types found.
    with_fields: bool,
}

impl Projector<'_> {
    /// The region type of every associated type in `tys` at `at`, `depth` blocks below the
    /// call.
    fn all<'t>(
        &mut self,
        tys: impl IntoIterator<Item = &'t Ty>,
        at: &Instance,
        depth: usize,
    ) -> Result<Projected, String> {
        let mut out = Projected::default();
        for ty in tys {
            self.within(ty, at, depth, &mut out)?;
        }
        Ok(out)
    }

    fn within(
        &mut self,
        ty: &Ty,
        at: &Instance,
        depth: usize,
        out: &mut Projected,
    ) -> Result<(), String> {
        if !ty.has_assoc() || out.contains_key(ty) {
            return Ok(());
        }
        for part in ty.parts() {
            self.within(part, at, depth, out)?;
        }
        if let Ty::Assoc(p) = ty {
            let region = self.one(ty, p.0, &p.1, at, depth, out)?;
            out.insert(ty.clone(), region);
        }
        Ok(())
    }

    /// The region type of `ty`, the associated type `item` of the trait reference `args`,
    /// whose own associated types `inner` holds.
    fn one(
        &mut self,
        ty: &Ty,
        item: DefId,
        args: &[Ty],
        at: &Instance,
        depth: usize,
        inner: &Projected,
    ) -> Result<RegionTy, String> {
        let items = self.items;
        let env = self.caller_env;
        let stuck = |what: &str| Err(format!("{what} the associated type `{ty:?}` here"));
        if depth >= LINK_DEPTH {
            return stuck("the recursion limit is reached before");
        }
        let normal = |t: &Ty| items.normalize(&t.subst(at.defs, at.tys), env);
        let Ok(found) = normal(ty) else {
            return stuck("no `impl` block gives");
        };
        // Most have no reference: nothing to follow. A rigid one's trait reference is a
        // bound's of the caller, which writes none.
        if !found.has_ref() {
            return Ok(RegionTy::Other);
        }
        let Ok(tys) = args.iter().map(normal).collect::<Result<Vec<Ty>, _>>() else {
            return stuck("the trait reference is not known of");
        };
        let selected = items
            .trait_of_member(item)
            .and_then(|tr| items.select_impl(tr, &tys[0], &tys[1..], env));
        let Some((imp, impl_args)) = selected else {
            return stuck("no single `impl` block gives");
        };
        let written = imp.assoc_ty(item);
        // A reference the block or the trait reference writes would need an origin of its
        // own; neither can be written before lifetimes (Phase 9).
        if written.has_ref() || args.iter().any(Ty::has_ref) {
            return stuck("a reference is written in");
        }
        let params = Params {
            defs: at.defs,
            args: at.regions,
            projected: inner.clone(),
            items,
            with_fields: self.with_fields,
        };
        let regions: Vec<RegionTy> = args.iter().map(|a| params.fresh(a, self.supply)).collect();
        let bound = block_regions(imp, &regions, self.links);
        let block = Instance {
            defs: &imp.generics,
            tys: &impl_args,
            regions: &bound,
        };
        let projected = self.all([written], &block, depth + 1)?;
        let params = Params {
            defs: block.defs,
            args: block.regions,
            projected,
            items,
            with_fields: self.with_fields,
        };
        let region = params.fresh(written, self.supply);
        // The type as the caller's locals hold it: a loan is related reference by
        // reference, so another shape would let one go.
        let whole = Params {
            with_fields: false,
            ..Params::none(items)
        };
        if !same_shape(&region, &whole.fresh(&found, self.supply)) {
            return stuck("another type was followed for");
        }
        Ok(region)
    }
}

/// Whether two region types have their references at the same places.
fn same_shape(a: &RegionTy, b: &RegionTy) -> bool {
    let all = |a: &[RegionTy], b: &[RegionTy]| {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_shape(a, b))
    };
    match (a, b) {
        (RegionTy::Ref(m, _, a), RegionTy::Ref(n, _, b)) => m == n && same_shape(a, b),
        (RegionTy::Tuple(a), RegionTy::Tuple(b))
        | (RegionTy::Adt { args: a, .. }, RegionTy::Adt { args: b, .. }) => all(a, b),
        (RegionTy::Other, RegionTy::Other) => true,
        _ => false,
    }
}

/// The region types the parameters of the block `imp` stand for where its header proves a
/// trait reference of the region types `regions` (`Self` first); what the header relates
/// is added to `links`.
fn block_regions(
    imp: &ImplDef,
    regions: &[RegionTy],
    links: &mut Vec<(RegionTy, RegionTy)>,
) -> Vec<RegionTy> {
    let mut bound: Vec<Option<RegionTy>> = vec![None; imp.generics.len()];
    let mut header: Option<Origin> = None;
    let pats = std::iter::once(&imp.self_ty).chain(&imp.trait_args);
    for (pat, region) in pats.zip(regions) {
        link_pattern(pat, region, &imp.generics, &mut bound, &mut header, links);
    }
    bound
        .into_iter()
        .map(|b| b.unwrap_or(RegionTy::Other))
        .collect()
}

/// How deep the bounds of `impl` blocks are followed for [`bound_region_links`]: exactly
/// as deep as the type checker proves them, so a proof is never cut short here.
const LINK_DEPTH: usize = sabiko_types::traits::DEPTH_LIMIT;

/// The region types a call must relate invariantly to prove the callee's bounds, as
/// rustc's type checking of a call proves each where-clause of the callee instantiated at
/// the call's generic arguments, regions included (decision 95). `generics` and `env`
/// are the callee's type parameters and bounds (a trait member's include `Self:
/// Trait<..>`), `generic_args` and `generic_regions` the call's generic arguments and
/// their region types; `caller_env` the bounds in scope at the call.
///
/// Each bound is proved by the `impl` block selection picks at the call's types (with
/// the caller's bounds in scope), whose header relates the region types: a type
/// parameter the header names twice stands for one type, references and all (`impl<T>
/// From<T> for T` makes `From::from(r)`'s result, or `G(r)`'s for `fn G<T, U: From<T>>`,
/// hold `r`'s loans; `impl<T> From<T> for Option<T>` puts them in the `Some`). The
/// region model of a header is rustc's with named lifetimes: one region per lifetime the
/// header names. Only the prelude writes references in a header, and each of its blocks
/// that does names one lifetime in all of them (`impl<'a, T> From<&'a Option<T>> for
/// Option<&'a T>` in std), so every reference a header writes shares one region; a
/// program's block may not write one (E0107). The block's own bounds are proved the same
/// way, recursively (`impl<T, U: From<T>> Into<U> for T` relates what `U: From<T>`'s
/// block relates). A bound proved by a bound of the caller relates nothing, as in rustc,
/// where a where-clause's types carry no region of the call. A built-in or derived `Copy`
/// or `Clone` relates what its parts' proofs do.
///
/// # Errors
///
/// When a bound the type checker proved cannot be followed (no block and no bound in
/// scope proves it here, the proof is deeper than the recursion limit, or the generic
/// arguments do not fit the callee): an internal error the caller reports (E0900), never
/// a silent "no relation", which would let a loan go.
#[allow(clippy::too_many_arguments)]
pub fn bound_region_links(
    items: &ItemTypes,
    generics: &[DefId],
    env: &[Predicate],
    generic_args: &[Ty],
    generic_regions: &[RegionTy],
    caller_env: &[Predicate],
    supply: &mut OriginSupply,
) -> Result<Vec<(RegionTy, RegionTy)>, String> {
    if env.is_empty() {
        return Ok(Vec::new());
    }
    if generics.len() != generic_args.len() || generic_args.len() != generic_regions.len() {
        return Err(format!(
            "the call has {} generic arguments ({} region types) for {} parameters",
            generic_args.len(),
            generic_regions.len(),
            generics.len()
        ));
    }
    let at = Instance {
        defs: generics,
        tys: generic_args,
        regions: generic_regions,
    };
    let mut links = Links::new(items, caller_env, supply);
    links.bounds(env, &at, 0)?;
    Ok(links.out)
}

/// The origins that copying a value of type `ty` makes equal: proving `ty: Copy` relates
/// them, as rustc does wherever its MIR has a `copy` (decision 127). An origin is named by
/// its index in [`RegionTy::origins`], so that one answer serves every place of the type.
/// `env` are the bounds in scope. The relations are those of [`bound_region_links`]; they
/// form classes, and each origin but the first of its class is paired with that one.
///
/// # Errors
///
/// When the type checker's proof of `ty: Copy` cannot be followed, as in
/// [`bound_region_links`].
pub fn copy_region_links(
    items: &ItemTypes,
    ty: &Ty,
    env: &[Predicate],
) -> Result<Vec<(usize, usize)>, String> {
    let Some(copy) = items.lang_item(LangItem::Copy) else {
        return Ok(Vec::new());
    };
    let mut supply = OriginSupply::default();
    // The proof reads the arguments of an instance only, never its fields.
    let params = Params {
        with_fields: false,
        ..Params::none(items)
    };
    // Origins are handed out in the order of `RegionTy::origins`, so an origin's number is
    // its index there; the proof's own, if it makes any, come after them.
    let region = params.fresh(ty, &mut supply);
    let count = supply.next;
    let mut links = Links::new(items, env, &mut supply);
    links.follow(copy, vec![ty.clone()], vec![region], 0)?;
    let pairs = links.out;

    let mut classes = OriginClasses::default();
    for (a, b) in &pairs {
        for (x, y) in a.origins().into_iter().zip(b.origins()) {
            classes.unite(x, y);
        }
    }
    Ok((0..count)
        .map(|i| (classes.root(Origin(i)).0, i))
        .filter(|(first, i)| first != i)
        .collect())
}

/// Classes of equal origins: a union-find whose roots are the least members.
#[derive(Debug, Default)]
pub struct OriginClasses {
    /// The parent of each origin numbered below the length; the others are roots.
    parent: Vec<usize>,
}

impl OriginClasses {
    pub fn unite(&mut self, a: Origin, b: Origin) {
        let next = self.parent.len();
        self.parent.extend(next..=a.0.max(b.0));
        let (a, b) = (self.root(a).0, self.root(b).0);
        self.parent[a.max(b)] = a.min(b);
    }

    /// Unites pairs of `origins`, given by index ([`copy_region_links`]).
    pub fn unite_linked(&mut self, origins: &[Origin], links: &[(usize, usize)]) {
        for &(a, b) in links {
            self.unite(origins[a], origins[b]);
        }
    }

    /// The least origin of `origin`'s class.
    pub fn root(&mut self, origin: Origin) -> Origin {
        let mut i = origin.0;
        while let Some(&up) = self.parent.get(i).filter(|&&up| up != i) {
            self.parent[i] = self.parent[up];
            i = up;
        }
        Origin(i)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }
}

/// The proofs of one call's bounds, or of one type's `Copy`, followed for
/// [`bound_region_links`] and [`copy_region_links`].
struct Links<'a> {
    items: &'a ItemTypes,
    caller_env: &'a [Predicate],
    supply: &'a mut OriginSupply,
    /// The trait references followed so far (the trait, its types, `Self` first, and their
    /// region types), each once: blocks asking for several traits of a parameter lead to
    /// the same one along a number of paths that doubles at every level.
    followed: HashSet<(DefId, Vec<Ty>, Vec<RegionTy>)>,
    out: Vec<(RegionTy, RegionTy)>,
}

impl<'a> Links<'a> {
    fn new(
        items: &'a ItemTypes,
        caller_env: &'a [Predicate],
        supply: &'a mut OriginSupply,
    ) -> Self {
        Links {
            items,
            caller_env,
            supply,
            followed: HashSet::default(),
            out: Vec::new(),
        }
    }

    /// Follows the proofs of the bounds `preds`, of the callee or of a block, at `at`.
    fn bounds(&mut self, preds: &[Predicate], at: &Instance, depth: usize) -> Result<(), String> {
        let items = self.items;
        let projected = Projector {
            items,
            caller_env: self.caller_env,
            supply: self.supply,
            links: &mut self.out,
            with_fields: false,
        }
        .all(preds.iter().flat_map(|p| &p.args), at, depth)?;
        let params = Params {
            defs: at.defs,
            args: at.regions,
            projected,
            items,
            with_fields: false,
        };
        for pred in preds {
            let (pred_ty, pred_args) =
                sabiko_types::traits::instantiate_pred(pred, at.defs, at.tys);
            let mut tys = vec![pred_ty];
            for arg in pred_args {
                let arg = items.normalize(&arg, self.caller_env).map_err(|_| {
                    format!("the associated types of `{arg:?}` in a bound are not known here")
                })?;
                tys.push(arg);
            }
            let mut regions = vec![params.fresh(&pred.self_ty, self.supply)];
            regions.extend(pred.args.iter().map(|a| params.fresh(a, self.supply)));
            self.follow(pred.trait_, tys, regions, depth)?;
        }
        Ok(())
    }

    /// Follows the proof of the trait reference of `tr` at `tys` (`Self` first), whose
    /// region types are `regions`, `depth` blocks below the call's bound.
    fn follow(
        &mut self,
        tr: DefId,
        tys: Vec<Ty>,
        regions: Vec<RegionTy>,
        depth: usize,
    ) -> Result<(), String> {
        let items = self.items;
        let Some((self_ty, args)) = tys.split_first() else {
            return Err("a bound without a type".to_owned());
        };
        if depth >= LINK_DEPTH {
            return Err(format!(
                "the proof of a bound of `{}` is deeper than the recursion limit",
                items.trait_def(tr).map_or("?", |t| t.name.as_str())
            ));
        }
        // Proved by a bound in scope: a where-clause's types carry no region of the call. It
        // comes before any impl, as in selection: `Self: Copy` proves `G<T>: Copy` in a block
        // of a `G` that derives `Copy`, where `T: Copy` does not hold.
        if items.holds_in_env(self_ty, tr, args, self.caller_env) {
            return Ok(());
        }
        let selected = items.select_impl(tr, self_ty, args, self.caller_env);
        if selected.is_none() && !items.proved_without_impl(self_ty, tr, args, self.caller_env) {
            return Err(format!(
                "no `impl` block proves the bound on `{:?}` of trait `{}` here",
                self_ty,
                items.trait_def(tr).map_or("?", |t| t.name.as_str())
            ));
        }
        let key = (tr, tys, regions);
        if self.followed.contains(&key) {
            return Ok(());
        }
        let (_, tys, regions) = &key;
        match selected {
            Some((imp, impl_args)) => self.follow_block(imp, &impl_args, regions, depth)?,
            // Proved by a built-in or derived impl, or for a type that holds an error
            // (reported).
            None => self.follow_builtin(tr, tys, regions, depth)?,
        }
        self.followed.insert(key);
        Ok(())
    }

    /// Relates the region types `regions` of a trait reference as the header of the block
    /// `imp` that proves it requires, and follows the block's bounds at its arguments.
    fn follow_block(
        &mut self,
        imp: &ImplDef,
        impl_args: &[Ty],
        regions: &[RegionTy],
        depth: usize,
    ) -> Result<(), String> {
        let bound = block_regions(imp, regions, &mut self.out);
        let at = Instance {
            defs: &imp.generics,
            tys: impl_args,
            regions: &bound,
        };
        self.bounds(&imp.preds, &at, depth + 1)
    }

    /// Follows the goals of the built-in or derived impl of the trait reference of `tr` at
    /// `tys` (`Self` first), if it has one, at the region types `regions`: a tuple's
    /// elements or a derive's arguments may be `Clone` by blocks that relate theirs. An
    /// impl for `Self` alone (`(A, B): PartialEq`) relates the argument to it; one for
    /// two types (`&A: PartialEq<&B>`) only through its goals.
    fn follow_builtin(
        &mut self,
        tr: DefId,
        tys: &[Ty],
        regions: &[RegionTy],
        depth: usize,
    ) -> Result<(), String> {
        let (Some((ty, args)), Some((region, arg_regions))) =
            (tys.split_first(), regions.split_first())
        else {
            return Ok(());
        };
        let Some(nested) = self.items.builtin_goals(ty, tr, args) else {
            return Ok(());
        };
        let heterogeneous = self.items.builtin_impl_is_heterogeneous(ty, tr);
        let parts = |region: &RegionTy| match region {
            RegionTy::Tuple(elems) | RegionTy::Adt { args: elems, .. } => elems.clone(),
            RegionTy::Ref(_, _, inner) => vec![(**inner).clone()],
            RegionTy::Other => Vec::new(),
        };
        if heterogeneous {
            // One goal, about the referents of two references, or about the elements of
            // two arrays or slices, either possibly behind a reference of its own.
            let both_refs = matches!((ty, args), (Ty::Ref(..), [Ty::Ref(..)]));
            let part = |ty: &Ty, region: &RegionTy| {
                let region = match (ty, region) {
                    (Ty::Ref(..), RegionTy::Ref(_, _, inner)) if !both_refs => inner,
                    _ => region,
                };
                parts(region).pop().unwrap_or(RegionTy::Other)
            };
            let regions: Vec<RegionTy> = tys.iter().zip(regions).map(|(t, r)| part(t, r)).collect();
            for goal in nested {
                let tys = std::iter::once(goal.ty).chain(goal.args).collect();
                self.follow(goal.trait_, tys, regions.clone(), depth + 1)?;
            }
            return Ok(());
        }
        self.out
            .extend(arg_regions.iter().map(|arg| (region.clone(), arg.clone())));
        let elems = parts(region);
        for (i, goal) in nested.into_iter().enumerate() {
            let elem = elems.get(i).unwrap_or(&RegionTy::Other);
            let regions = vec![elem.clone(); 1 + goal.args.len()];
            let tys = std::iter::once(goal.ty).chain(goal.args).collect();
            self.follow(goal.trait_, tys, regions, depth + 1)?;
        }
        Ok(())
    }
}

/// Matches a block's header pattern `pat` against the region type of the call's type at
/// its place: a parameter's second occurrence is related to its first, and a written
/// reference's origin to the header's one origin.
fn link_pattern(
    pat: &Ty,
    region: &RegionTy,
    params: &[DefId],
    bound: &mut [Option<RegionTy>],
    header: &mut Option<Origin>,
    out: &mut Vec<(RegionTy, RegionTy)>,
) {
    let origin_only = |o: Origin| RegionTy::Ref(Mutability::Not, o, Box::new(RegionTy::Other));
    match (pat, region) {
        (Ty::Param(p), _) => {
            if let Some(i) = params.iter().position(|q| q == p) {
                match &bound[i] {
                    Some(first) => out.push((first.clone(), region.clone())),
                    None => bound[i] = Some(region.clone()),
                }
            }
        }
        (Ty::Ref(_, inner), RegionTy::Ref(_, origin, rinner)) => {
            match header {
                Some(h) => out.push((origin_only(*h), origin_only(*origin))),
                None => *header = Some(*origin),
            }
            link_pattern(inner, rinner, params, bound, header, out);
        }
        (Ty::Tuple(elems), RegionTy::Tuple(relems)) => {
            for (e, r) in elems.iter().zip(relems) {
                link_pattern(e, r, params, bound, header, out);
            }
        }
        (Ty::Array(elem, _) | Ty::Slice(elem), RegionTy::Tuple(relems)) => {
            if let Some(r) = relems.first() {
                link_pattern(elem, r, params, bound, header, out);
            }
        }
        (Ty::Adt(_, targs), RegionTy::Adt { args, .. }) => {
            for (t, r) in targs.iter().zip(args) {
                link_pattern(t, r, params, bound, header, out);
            }
        }
        // A part without references (`RegionTy::Other`): the parameters in it hold none
        // either, which an unbound parameter's `Other` already says. Each occurrence of a
        // parameter has a region type of the same type, so one in such a part is `Other`
        // everywhere, and its later occurrences relate nothing.
        _ => {}
    }
}

/// The origins of the references written in `ty` (not those a type parameter stands
/// for), given the region type built for it.
fn written_origins(ty: &Ty, region: &RegionTy, out: &mut Vec<Origin>) {
    match (ty, region) {
        (Ty::Ref(_, inner), RegionTy::Ref(_, origin, rinner)) => {
            out.push(*origin);
            written_origins(inner, rinner, out);
        }
        (Ty::Tuple(elems), RegionTy::Tuple(relems)) => {
            for (e, r) in elems.iter().zip(relems) {
                written_origins(e, r, out);
            }
        }
        (Ty::Array(elem, _) | Ty::Slice(elem), RegionTy::Tuple(relems)) => {
            if let Some(r) = relems.first() {
                written_origins(elem, r, out);
            }
        }
        (Ty::Adt(_, targs), RegionTy::Adt { args, .. }) => {
            for (t, r) in targs.iter().zip(args) {
                written_origins(t, r, out);
            }
        }
        _ => {}
    }
}

/// A call's type parameters and the region types of its generic arguments.
struct Params<'a> {
    defs: &'a [DefId],
    args: &'a [RegionTy],
    /// The region types of the associated types in the types read. One that is missing is
    /// rigid in the body's own signature or types: without a reference, as a type
    /// parameter there.
    projected: Projected,
    items: &'a ItemTypes,
    /// Whether an instance's region type gets its fields'. A proof of a bound needs only
    /// the arguments', and the fields' double the type at every level (#156).
    with_fields: bool,
}

impl<'a> Params<'a> {
    /// No parameters: a type parameter holds no reference.
    fn none(items: &'a ItemTypes) -> Self {
        Params {
            defs: &[],
            args: &[],
            projected: Projected::default(),
            items,
            with_fields: true,
        }
    }

    /// The region type of the associated type `ty`.
    fn assoc(&self, ty: &Ty) -> RegionTy {
        debug_assert!(
            self.defs.is_empty() || self.projected.contains_key(ty),
            "the associated type `{ty:?}` was not followed"
        );
        self.projected.get(ty).cloned().unwrap_or(RegionTy::Other)
    }

    fn arg(&self, param: sabiko_resolve::DefId) -> RegionTy {
        self.defs
            .iter()
            .position(|&d| d == param)
            .map_or(RegionTy::Other, |i| self.args[i].clone())
    }

    /// Whether `ty` holds a reference, counting the arguments' references.
    fn holds_ref(&self, ty: &Ty) -> bool {
        match ty {
            Ty::Param(p) => !self.arg(*p).origins().is_empty(),
            Ty::Assoc(_) => !self.assoc(ty).origins().is_empty(),
            Ty::Ref(..) => true,
            Ty::Tuple(elems) => elems.iter().any(|e| self.holds_ref(e)),
            Ty::Adt(_, args) => args.iter().any(|a| self.holds_ref(a)),
            Ty::Array(elem, _) | Ty::Slice(elem) => self.holds_ref(elem),
            _ => false,
        }
    }

    /// [`RegionTy::fresh`], with each type parameter's argument region type.
    fn fresh(&self, ty: &Ty, supply: &mut OriginSupply) -> RegionTy {
        match ty {
            Ty::Param(p) => self.arg(*p),
            Ty::Assoc(_) => self.assoc(ty),
            Ty::Ref(m, inner) => {
                let origin = supply.fresh();
                RegionTy::Ref(*m, origin, Box::new(self.fresh(inner, supply)))
            }
            Ty::Tuple(elems) if self.holds_ref(ty) => {
                RegionTy::Tuple(elems.iter().map(|e| self.fresh(e, supply)).collect())
            }
            Ty::Array(elem, _) | Ty::Slice(elem) if self.holds_ref(ty) => {
                RegionTy::Tuple(vec![self.fresh(elem, supply)])
            }
            // `RegionTy::adt` is `Other` when no argument holds a reference.
            Ty::Adt(def, args) => {
                let args = args.iter().map(|a| self.fresh(a, supply)).collect();
                RegionTy::adt(*def, args, self.items, self.with_fields)
            }
            _ => RegionTy::Other,
        }
    }

    /// [`RegionTy::uniform`] with `origin` on every written reference (none when `None`:
    /// the type writes none), and each type parameter's argument region type.
    fn uniform(&self, ty: &Ty, origin: Option<Origin>) -> RegionTy {
        match ty {
            Ty::Param(p) => self.arg(*p),
            Ty::Assoc(_) => self.assoc(ty),
            Ty::Ref(m, inner) => match origin {
                Some(o) => RegionTy::Ref(*m, o, Box::new(self.uniform(inner, origin))),
                None => RegionTy::Other,
            },
            Ty::Tuple(elems) if self.holds_ref(ty) => {
                RegionTy::Tuple(elems.iter().map(|e| self.uniform(e, origin)).collect())
            }
            Ty::Array(elem, _) | Ty::Slice(elem) if self.holds_ref(ty) => {
                RegionTy::Tuple(vec![self.uniform(elem, origin)])
            }
            // `RegionTy::adt` is `Other` when no argument holds a reference.
            Ty::Adt(def, args) => {
                let args = args.iter().map(|a| self.uniform(a, origin)).collect();
                RegionTy::adt(*def, args, self.items, self.with_fields)
            }
            _ => RegionTy::Other,
        }
    }
}

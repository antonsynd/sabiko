//! Associated types in item signatures (#117): which trait's item a written `T::Item` or
//! `Self::Item` names, and the normalisation of the types that hold them.
//!
//! The resolver leaves `A::Name` in a type to the type checker ([`Res::AssocTy`]): the
//! trait comes from the bounds on `A` in scope and their supertraits, and the trait's
//! arguments with it. The arguments of those bounds may hold such paths themselves
//! (`T: A, U: V<T::X>`), so a bound is lowered when a path needs it ([`BoundPaths`]);
//! everywhere else the bounds are known ([`named_assoc`]).

use sabiko_ast::{Ident, ItemKind, NodeId, Path, SourceFile, TraitRef, Type, TypeKind};
use sabiko_diagnostics::{Diagnostic, DiagnosticSink, ErrorCode};
use sabiko_resolve::{DefId, DefKind, Res, ResolveResults};
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_span::Span;

use crate::collect::{
    check_sized, lower_sig_type, lower_trait_args, unsized_bound, unsized_error, unsized_in,
    unsized_within, ArrayLens, BlockType, ItemTypes,
};
use crate::traits::{conflict_error, trait_ref_str, unsatisfied_error, Predicate, Stuck};
use crate::ty::Ty;

/// An associated type and the trait reference it is of (`Self` first): a [`Ty::Assoc`]'s
/// parts.
type AssocRef = (DefId, Vec<Ty>);

/// Every associated type path in `ty`, itself included, outermost first.
fn assoc_paths<'a>(ty: &'a Type, resolve: &ResolveResults, out: &mut Vec<(NodeId, &'a Path)>) {
    match &ty.kind {
        TypeKind::Path(path) => {
            if resolve.res(ty.id) == Res::AssocTy {
                out.push((ty.id, path));
            }
            for arg in path.generic_args.iter().flat_map(|a| &a.args) {
                assoc_paths(arg, resolve, out);
            }
        }
        TypeKind::Ref { inner, .. } | TypeKind::Slice(inner) | TypeKind::Array(inner, _) => {
            assoc_paths(inner, resolve, out);
        }
        TypeKind::Tuple(elems) => {
            for e in elems {
                assoc_paths(e, resolve, out);
            }
        }
        TypeKind::Unit | TypeKind::Never | TypeKind::Infer => {}
    }
}

/// Adds the associated types `name` of the traits `self_ty: tr<args>` implies to `found`,
/// each once.
fn add_implied(
    resolve: &ResolveResults,
    items: &ItemTypes,
    (self_ty, tr, args): (&Ty, DefId, &[Ty]),
    name: &str,
    found: &mut Vec<AssocRef>,
) {
    for (t, a) in items.elaborate(tr, self_ty, args).iter() {
        let Some(item) = resolve.assoc_type(*t, name) else {
            continue;
        };
        let mut all = vec![self_ty.clone()];
        all.extend(a.iter().cloned());
        let one = (item, all);
        if !found.contains(&one) {
            found.push(one);
        }
    }
}

/// The associated types `name` that a binding in the bound `self_ty: tr<args>` may mean: the
/// trait's own, else those of its supertraits.
pub(crate) fn bound_item(
    resolve: &ResolveResults,
    items: &ItemTypes,
    (self_ty, tr, args): (&Ty, DefId, &[Ty]),
    name: &str,
) -> Vec<AssocRef> {
    if let Some(item) = resolve.assoc_type(tr, name) {
        let all = std::iter::once(self_ty).chain(args).cloned().collect();
        return vec![(item, all)];
    }
    let mut found = Vec::new();
    add_implied(resolve, items, (self_ty, tr, args), name, &mut found);
    found
}

/// The type `path` (`A::Name`) stands for when `found` are the associated types `Name` of
/// the bounds on `A`: the only one, before normalisation. E0212 (rustc's E0220) without
/// one, E0342 (E0221) with several.
fn only_one(
    resolve: &ResolveResults,
    mut found: Vec<AssocRef>,
    path: &Path,
) -> Result<Ty, Diagnostic> {
    let (base, name) = (&path.segments[0].name, &path.segments[1]);
    if found.len() > 1 {
        return Err(ambiguous_assoc(resolve, found, &name.name, base, path.span));
    }
    match found.pop() {
        Some((_, args)) if args.iter().any(Ty::references_error) => Ok(Ty::Error),
        Some(one) => Ok(Ty::Assoc(Box::new(one))),
        None => Err(not_bounded(name, base)),
    }
}

/// E0342 (rustc's E0221, E0222) for the associated type `name` in bounds of `base` that may be
/// any of `found`.
fn ambiguous_assoc(
    resolve: &ResolveResults,
    found: Vec<AssocRef>,
    name: &str,
    base: &str,
    span: Span,
) -> Diagnostic {
    let mut d = Diagnostic::error(
        ErrorCode::AMBIGUOUS_METHOD,
        format!("ambiguous associated type `{name}` in bounds of `{base}`"),
    )
    .with_label(span, format!("ambiguous associated type `{name}`"));
    for one in found {
        let shown = Ty::Assoc(Box::new(one)).display(resolve);
        d = d.with_note(format!("it could be `{shown}`"));
    }
    d
}

/// The associated type `Self::Name` that `path` names in a trait `impl` block for
/// `self_ty`: the only one of `found`, as [`only_one`]. For an enum with a variant `Name`
/// it is E0342 (rustc's deny-by-default lint `ambiguous_associated_items`).
fn only_one_of_block(
    resolve: &ResolveResults,
    found: Vec<AssocRef>,
    path: &Path,
    self_ty: &Ty,
) -> Result<Ty, Diagnostic> {
    let ty = only_one(resolve, found, path)?;
    let name = &path.segments[1].name;
    let (Ty::Assoc(one), Ty::Adt(adt, _)) = (&ty, self_ty) else {
        return Ok(ty);
    };
    let mut variants = resolve.variants(*adt).iter().map(|&v| resolve.def(v));
    let Some(variant) = variants.find(|v| v.name == *name) else {
        return Ok(ty);
    };
    let mut d = Diagnostic::error(
        ErrorCode::AMBIGUOUS_METHOD,
        format!("ambiguous associated item `{name}`"),
    )
    .with_label(path.span, "an associated type or a variant");
    if !variant.span.is_dummy() && !resolve.is_prelude(*adt) {
        d = d.with_label(variant.span, format!("`{name}` could be this variant"));
    }
    Err(d.with_label(
        resolve.def(one.0).span,
        format!("`{name}` could also be this associated type"),
    ))
}

/// E0212 (rustc's E0220) for the associated type `name` no bound on `base` has.
fn not_bounded(name: &Ident, base: &str) -> Diagnostic {
    let label = format!("not a type of a trait `{base}` is bounded by here");
    not_found(name, base, label)
}

/// E0212 (rustc's E0220) for the associated type `name` that `base` does not have.
fn not_found(name: &Ident, base: &str, label: String) -> Diagnostic {
    Diagnostic::error(
        ErrorCode::UNKNOWN_ASSOC_ITEM,
        format!("associated type `{}` not found for `{base}`", name.name),
    )
    .with_label(name.span, label)
}

/// E0342 (rustc's E0223) for `A::Name` where `A` is neither a type parameter nor `Self` in
/// a trait or a trait `impl` block.
fn not_through(path: &Path) -> Diagnostic {
    Diagnostic::error(ErrorCode::AMBIGUOUS_METHOD, "ambiguous associated type")
        .with_label(path.span, "the trait it is of is not known here")
        .with_note("an associated type is named through a type parameter with a bound, or through `Self` in a trait or a trait's `impl` block; see docs/PLAN.md")
}

/// The type the path `path` of the type node `node` ([`Res::AssocTy`]) names where the
/// bounds `env` hold, before normalisation. `Err(None)` for an error reported elsewhere.
pub(crate) fn named_assoc(
    resolve: &ResolveResults,
    items: &ItemTypes,
    env: &[Predicate],
    node: NodeId,
    path: &Path,
) -> Result<Ty, Option<Diagnostic>> {
    let name = &path.segments[1].name;
    let mut found = Vec::new();
    match resolve.assoc_self(node) {
        Some(Res::Def(p)) if resolve.def(p).kind == DefKind::TyParam => {
            for pred in env.iter().filter(|pred| pred.self_ty == Ty::Param(p)) {
                let of = (&pred.self_ty, pred.trait_, pred.args.as_slice());
                add_implied(resolve, items, of, name, &mut found);
            }
        }
        Some(Res::Def(d)) if resolve.impl_trait(d).is_some() => {
            // A block left out was reported.
            let imp = items.impl_def(d).ok_or(None)?;
            let of = (&imp.self_ty, imp.trait_, imp.trait_args.as_slice());
            add_implied(resolve, items, of, name, &mut found);
            return only_one_of_block(resolve, found, path, &imp.self_ty).map_err(Some);
        }
        Some(_) => return Err(Some(not_through(path))),
        None => return Err(None),
    }
    only_one(resolve, found, path).map_err(Some)
}

/// The bounds a path in a bound's arguments is looked up in.
#[derive(Clone, Default)]
struct Scope<'a> {
    /// The trait the bound is written in: `Self` implements it.
    own: Option<DefId>,
    /// Its supertraits, and the bounds of the item and of its block: the type parameter
    /// bounded, the trait, and the reference as written.
    bounds: Vec<(DefId, DefId, &'a TraitRef)>,
    /// The trait `impl` block the bound is written in, with its trait.
    block: Option<(DefId, DefId, &'a TraitRef)>,
}

/// Finds what the paths in the arguments of supertraits and bounds name, before these are
/// lowered: where a path needs a bound, that bound's own arguments come first, as in
/// rustc's query, so `T: V<T::X>` with `X` of `V` itself is a cycle (E0354, rustc's
/// E0391).
pub(crate) struct BoundPaths<'a, 's> {
    pub(crate) file: &'a SourceFile,
    pub(crate) resolve: &'a ResolveResults,
    pub(crate) lens: &'s mut ArrayLens,
    pub(crate) sink: &'s mut DiagnosticSink,
    /// The bounds whose arguments are being looked at.
    open: Vec<NodeId>,
}

impl<'a, 's> BoundPaths<'a, 's> {
    pub(crate) fn new(
        file: &'a SourceFile,
        resolve: &'a ResolveResults,
        lens: &'s mut ArrayLens,
        sink: &'s mut DiagnosticSink,
    ) -> Self {
        BoundPaths {
            file,
            resolve,
            lens,
            sink,
            open: Vec::new(),
        }
    }

    /// The paths of the headers of the trait `impl` blocks, which are not supported (E0107;
    /// rustc takes `impl<T: A> V<T::X> for T`), and of the traits' defaults, which no bound
    /// is in scope of.
    pub(crate) fn headers(&mut self) {
        let resolve = self.resolve;
        for item in &self.file.items {
            match &item.kind {
                ItemKind::Impl(imp) => {
                    let mut paths = Vec::new();
                    assoc_paths(&imp.self_ty, resolve, &mut paths);
                    for arg in imp.trait_ref.iter().flat_map(TraitRef::types) {
                        assoc_paths(arg, resolve, &mut paths);
                    }
                    for (node, path) in paths {
                        // The resolver reported an inherent block's type.
                        if imp.trait_ref.is_some() {
                            self.sink.emit(
                                Diagnostic::error(
                                    ErrorCode::UNSUPPORTED_SYNTAX,
                                    "not yet supported: an associated type in an `impl` header",
                                )
                                .with_label(path.span, "write the type it stands for")
                                .with_note("see docs/PLAN.md"),
                            );
                        }
                        self.lens.insert_assoc(node, Ty::Error);
                    }
                }
                ItemKind::Trait(t) => {
                    let mut paths = Vec::new();
                    for default in t.generics.iter().filter_map(|g| g.default.as_ref()) {
                        assoc_paths(default, resolve, &mut paths);
                    }
                    for (node, path) in paths {
                        let (base, name) = (&path.segments[0].name, &path.segments[1]);
                        self.sink.emit(match resolve.assoc_self(node) {
                            Some(Res::Def(p)) if resolve.def(p).kind == DefKind::TyParam => {
                                not_bounded(name, base)
                            }
                            _ => not_through(path),
                        });
                        self.lens.insert_assoc(node, Ty::Error);
                    }
                }
                _ => {}
            }
        }
    }

    /// The paths in the arguments of `supers`, the supertraits of the trait `tr` that are
    /// not part of a cycle, whose own supertraits are lowered.
    pub(crate) fn supertraits(&mut self, items: &ItemTypes, tr: DefId, supers: &[&'a TraitRef]) {
        let scope = Scope {
            own: Some(tr),
            bounds: self.super_bounds(tr, supers),
            block: None,
        };
        for sup in supers {
            self.arguments(items, &scope, sup);
        }
        for &(param, sup, written) in &scope.bounds {
            self.names(items, (param, sup), written);
        }
    }

    /// Reports the associated types the bound `written`, `param: tr<..>` whose arguments were
    /// looked at, names that are none of the trait or its supertraits (E0212, rustc's E0220),
    /// or several of its supertraits' (E0342, E0222).
    fn names(&mut self, items: &ItemTypes, (param, tr): (DefId, DefId), written: &TraitRef) {
        let resolve = self.resolve;
        let self_ty = Ty::Param(param);
        let args = (written.bindings().next())
            .map(|_| lower_trait_args(items, tr, written, &self_ty, resolve, self.lens));
        for binding in written.bindings() {
            let name = &binding.name;
            let of = (&self_ty, tr, args.as_deref().unwrap_or_default());
            let found = bound_item(resolve, items, of, &name.name);
            let trait_name = &resolve.def(tr).name;
            if found.is_empty() {
                let label = format!("not an associated type of `{trait_name}`");
                self.sink.emit(not_found(name, trait_name, label));
            } else if found.len() > 1 {
                self.sink.emit(ambiguous_assoc(
                    resolve, found, &name.name, trait_name, name.span,
                ));
            }
        }
    }

    fn super_bounds(
        &self,
        tr: DefId,
        supers: &[&'a TraitRef],
    ) -> Vec<(DefId, DefId, &'a TraitRef)> {
        let self_param = self.resolve.trait_self(tr);
        supers
            .iter()
            .filter_map(|s| match self.resolve.res(s.id) {
                Res::Def(sup) => Some((self_param, sup, *s)),
                _ => None,
            })
            .collect()
    }

    /// The paths in the arguments of every bound of the file's `impl` blocks and
    /// functions, once the traits are lowered. A block's bounds see the block's only, its
    /// functions' also their own.
    pub(crate) fn bounds(&mut self, items: &ItemTypes) {
        let bounded: HashMap<NodeId, DefId> = self
            .resolve
            .all_predicates()
            .map(|p| (p.trait_ref, p.bounded))
            .collect();
        let of = |resolve: &ResolveResults,
                  generics: &'a [sabiko_ast::GenericParam],
                  clause: &'a [sabiko_ast::WherePredicate]| {
            crate::bounds_of(generics, clause)
                .filter_map(|b| match (bounded.get(&b.id), resolve.res(b.id)) {
                    (Some(&p), Res::Def(tr)) => Some((p, tr, b)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let resolve = self.resolve;
        for item in &self.file.items {
            let mut scope = Scope::default();
            let members: &[sabiko_ast::Item] = match &item.kind {
                ItemKind::Fn(_) => std::slice::from_ref(item),
                ItemKind::Impl(imp) => {
                    scope.bounds = of(resolve, &imp.generics, &imp.where_clause);
                    if let (Some(def), Some(tr)) = (resolve.item_def(item.id), &imp.trait_ref) {
                        scope.block = resolve.impl_trait(def).map(|trait_| (def, trait_, tr));
                    }
                    self.all(items, &scope, 0);
                    &imp.items
                }
                ItemKind::Trait(t) => {
                    let tr = resolve.def_of_item(item.id);
                    let supers: Vec<&TraitRef> = t.supertraits.iter().collect();
                    scope.own = Some(tr);
                    scope.bounds = self.super_bounds(tr, &supers);
                    &t.items
                }
                _ => continue,
            };
            for member in members {
                let ItemKind::Fn(f) = &member.kind else {
                    continue;
                };
                let own = of(resolve, &f.generics, &f.where_clause);
                if !own.is_empty() {
                    let mut scope = scope.clone();
                    let first = scope.bounds.len();
                    scope.bounds.extend(own);
                    self.all(items, &scope, first);
                }
            }
        }
    }

    /// The paths in the arguments of the bounds of `scope` from the index `first` on.
    fn all(&mut self, items: &ItemTypes, scope: &Scope<'a>, first: usize) {
        for &(param, tr, written) in &scope.bounds[first..] {
            self.arguments(items, scope, written);
            self.names(items, (param, tr), written);
        }
    }

    /// The paths in the arguments of the bound `written`; `false` for one whose arguments
    /// are being looked at already.
    fn arguments(&mut self, items: &ItemTypes, scope: &Scope<'a>, written: &'a TraitRef) -> bool {
        if self.open.contains(&written.id) {
            return false;
        }
        let mut paths = Vec::new();
        for arg in written.types() {
            assoc_paths(arg, self.resolve, &mut paths);
        }
        self.open.push(written.id);
        for (node, path) in paths {
            if !self.lens.has_assoc(node) {
                let ty = self.path(items, scope, node, path).unwrap_or_else(|d| {
                    if let Some(d) = d {
                        self.sink.emit(d);
                    }
                    Ty::Error
                });
                self.lens.insert_assoc(node, ty);
            }
        }
        self.open.pop();
        true
    }

    /// What `path` names in a bound's arguments, as [`named_assoc`].
    fn path(
        &mut self,
        items: &ItemTypes,
        scope: &Scope<'a>,
        node: NodeId,
        path: &Path,
    ) -> Result<Ty, Option<Diagnostic>> {
        let resolve = self.resolve;
        let name = &path.segments[1].name;
        let mut found = Vec::new();
        match resolve.assoc_self(node) {
            Some(Res::Def(p)) if resolve.def(p).kind == DefKind::TyParam => {
                let own = scope.own.filter(|&tr| resolve.trait_self(tr) == p);
                if let Some((tr, item)) =
                    own.and_then(|tr| Some((tr, resolve.assoc_type(tr, name)?)))
                {
                    let mut args = vec![Ty::Param(p)];
                    args.extend(resolve.trait_params(tr).iter().map(|&q| Ty::Param(q)));
                    found.push((item, args));
                }
                for &(_, tr, written) in scope.bounds.iter().filter(|(b, ..)| *b == p) {
                    // Only a bound whose trait has such a type is needed: `T: V<T::X> + A`
                    // is no cycle when `X` is `A`'s.
                    let has = items
                        .trait_closure(tr)
                        .into_iter()
                        .any(|t| resolve.assoc_type(t, name).is_some());
                    if !has {
                        continue;
                    }
                    if !self.arguments(items, scope, written) {
                        return Err(Some(bound_cycle(resolve, p, path, written)));
                    }
                    let self_ty = Ty::Param(p);
                    let args = lower_trait_args(items, tr, written, &self_ty, resolve, self.lens);
                    add_implied(resolve, items, (&self_ty, tr, &args), name, &mut found);
                }
            }
            Some(Res::Def(d)) if resolve.impl_trait(d).is_some() => {
                let Some((_, tr, written)) = scope.block.filter(|(def, ..)| *def == d) else {
                    return Err(None);
                };
                let self_ty = self.lens.impl_self(d);
                let args = lower_trait_args(items, tr, written, &self_ty, resolve, self.lens);
                add_implied(resolve, items, (&self_ty, tr, &args), name, &mut found);
                return only_one_of_block(resolve, found, path, &self_ty).map_err(Some);
            }
            Some(_) => return Err(Some(not_through(path))),
            None => return Err(None),
        }
        only_one(resolve, found, path).map_err(Some)
    }
}

/// E0354 (rustc's E0391): the bound `written` on the type parameter `param` is needed to
/// find what `path`, in its own arguments, names.
fn bound_cycle(
    resolve: &ResolveResults,
    param: DefId,
    path: &Path,
    written: &TraitRef,
) -> Diagnostic {
    let name = &resolve.def(param).name;
    Diagnostic::error(
        ErrorCode::SUPERTRAIT_CYCLE,
        format!("cycle detected when computing the bounds of `{name}`"),
    )
    .with_label(
        path.span,
        "naming this type needs the bound it is written in",
    )
    .with_label(written.path.span, "this bound")
}

/// The paths in the types of every signature: what each names where its item's bounds
/// hold (they are lowered by now).
pub(crate) fn signature_paths(
    file: &SourceFile,
    resolve: &ResolveResults,
    items: &ItemTypes,
    lens: &mut ArrayLens,
    sink: &mut DiagnosticSink,
) {
    for item in file.all_items() {
        let mut types = Vec::new();
        crate::signature_types(item, &mut types);
        let mut paths = Vec::new();
        for ty in types {
            assoc_paths(ty, resolve, &mut paths);
        }
        if paths.is_empty() {
            continue;
        }
        let env = resolve
            .item_def(item.id)
            .map_or(&[][..], |def| items.param_env(def));
        for (node, path) in paths {
            // A bound's, or a header's.
            if lens.has_assoc(node) {
                continue;
            }
            let ty = named_assoc(resolve, items, env, node, path).unwrap_or_else(|d| {
                if let Some(d) = d {
                    sink.emit(d);
                }
                Ty::Error
            });
            lens.insert_assoc(node, ty);
        }
    }
}

/// Lowers the types the trait `impl` blocks give their associated types, and checks what
/// rustc asks of each: a sized type, and (until lifetimes, Phase 9) no reference.
pub(crate) fn collect_block_types(
    file: &SourceFile,
    resolve: &ResolveResults,
    lens: &ArrayLens,
    items: &mut ItemTypes,
    sink: &mut DiagnosticSink,
) {
    for item in &file.items {
        let ItemKind::Impl(imp) = &item.kind else {
            continue;
        };
        let Some(block) = resolve.item_def(item.id) else {
            continue;
        };
        for member in &imp.items {
            let ItemKind::AssocType(a) = &member.kind else {
                continue;
            };
            let def = resolve.def_of_item(member.id);
            let Some(written) = &a.ty else {
                continue;
            };
            let mut ty = lower_sig_type(written, resolve, lens);
            if !check_sized(&ty, written.span, sink) {
                ty = Ty::Error;
            }
            if ty.has_ref() && !resolve.is_prelude(def) {
                sink.emit(
                    Diagnostic::error(
                        ErrorCode::UNSUPPORTED_SYNTAX,
                        "not yet supported: a reference in an associated type",
                    )
                    .with_label(written.span, format!("`{}`", ty.display(resolve)))
                    .with_note("it needs a named lifetime, which waits for lifetimes (Phase 9); see docs/PLAN.md"),
                );
                ty = Ty::Error;
            }
            // The resolver reported a type the trait does not have, and a second one.
            let first = resolve.assoc_type(block, &a.name.name) == Some(def);
            let item = resolve
                .impl_trait(block)
                .and_then(|tr| resolve.assoc_type(tr, &a.name.name));
            if let (true, Some(item)) = (first, item) {
                let span = written.span;
                items.set_block_type(block, BlockType { item, ty, span });
            }
        }
    }
}

/// Reports why `ty`, required at `span`, has no normal form: the trait reference nothing
/// proves (E0341, rustc's E0277) or a chain that never ends (E0353, E0275). Several
/// proving blocks overlap, which was reported.
fn stuck_error(
    resolve: &ResolveResults,
    items: &ItemTypes,
    env: &[Predicate],
    ty: &Ty,
    why: Stuck,
    span: Span,
) -> Option<Diagnostic> {
    let (item, args) = stuck_part(items, env, ty)?;
    match why {
        Stuck::Unproved => {
            let tr = items.trait_of_member(item)?;
            let shown = args[0].display(resolve);
            let trait_ = trait_ref_str(resolve, tr, &args[1..]);
            Some(unsatisfied_error(span, &shown, &trait_))
        }
        Stuck::Overflow => {
            let whole = Ty::Assoc(Box::new((item, args)));
            Some(endless_error(resolve, &whole, span))
        }
        Stuck::Conflicting => {
            let shown = Ty::Assoc(Box::new((item, args))).display(resolve);
            Some(conflict_error(span, &shown, "_"))
        }
        Stuck::Ambiguous => None,
    }
}

/// E0353 (rustc's E0275): what the associated type `whole` stands for is never reached.
pub(crate) fn endless_error(resolve: &ResolveResults, whole: &Ty, span: Span) -> Diagnostic {
    let shown = whole.display(resolve);
    Diagnostic::error(
        ErrorCode::OVERFLOW_EVALUATING,
        format!("overflow evaluating the associated type `{shown}`"),
    )
    .with_label(
        span,
        "the types of the `impl` blocks lead to another associated type each time",
    )
}

/// The associated type in `ty` that has no normal form, its arguments normalised: the
/// innermost first.
fn stuck_part(items: &ItemTypes, env: &[Predicate], ty: &Ty) -> Option<AssocRef> {
    let within = ty.parts().iter().find_map(|t| stuck_part(items, env, t));
    match ty {
        Ty::Assoc(p) => within.or_else(|| {
            items.normalize(ty, env).err()?;
            let args = p.1.iter().map(|a| items.normalize(a, env).ok());
            Some((p.0, args.collect::<Option<Vec<Ty>>>()?))
        }),
        _ => within,
    }
}

/// The bounds `env` with the associated types in them normalised where the others hold. One
/// that stands for nothing stays.
pub(crate) fn normalize_env(items: &ItemTypes, mut env: Vec<Predicate>) -> Vec<Predicate> {
    // A bound's arguments may need another bound of the same list, itself with an
    // associated type in its arguments.
    for _ in 0..env.len() {
        let next: Vec<Predicate> = env
            .iter()
            .map(|p| p.map_types(|a| items.normalize(a, &env).unwrap_or_else(|_| a.clone())))
            .collect();
        if next == env {
            break;
        }
        env = next;
    }
    env
}

/// Replaces every associated type in the lowered bounds, signatures, constants and block
/// types by what it stands for where the item's bounds hold ([`ItemTypes::normalize`]).
/// One that stands for nothing is reported and becomes an error type.
pub(crate) fn normalize_items(
    resolve: &ResolveResults,
    items: &mut ItemTypes,
    sink: &mut DiagnosticSink,
) {
    let mut reported: HashSet<Span> = HashSet::default();
    // `sized`: whether a value has the type; what a bound says that it is may have no size.
    let mut normal = |items: &ItemTypes, ty: &Ty, env: &[Predicate], span: Span, sized: bool| {
        let (normal, error) = match items.normalize(ty, env) {
            Ok(normal) => {
                let part = if sized {
                    unsized_in(&normal)
                } else {
                    unsized_within(&normal)
                };
                // Else it was written so, and reported.
                let part = part.filter(|_| normal != *ty);
                let error = part.map(|part| unsized_error(part, span));
                (normal, error)
            }
            Err(why) => (Ty::Error, stuck_error(resolve, items, env, ty, why, span)),
        };
        if let Some(d) = error.filter(|_| reported.insert(span)) {
            sink.emit(d);
        }
        normal
    };
    let mut unsized_bounds: Vec<Diagnostic> = Vec::new();
    // The bounds first: what holds in the others' scope is judged by them.
    for def in items.assoc_bounded() {
        let env = normalize_env(items, items.param_env(def).to_vec());
        let done: Vec<Predicate> = env
            .iter()
            .map(|p| p.map_types(|a| normal(items, a, &env, p.span, false)))
            .collect();
        for (p, written) in done.iter().zip(items.param_env(def)) {
            unsized_bounds.extend(unsized_bound(resolve, p).filter(|_| p != written));
        }
        items.set_param_env(def, done);
    }
    let types: Vec<(DefId, BlockType)> = items
        .block_types()
        .filter(|(_, t)| t.ty.has_assoc())
        .map(|(block, t)| {
            let ty = normal(items, &t.ty, items.param_env(block), t.span, true);
            (block, BlockType { ty, ..t.clone() })
        })
        .collect();
    for (block, t) in types {
        items.set_block_type(block, t);
    }
    for def in resolve.defs_of_kind(DefKind::Fn) {
        let Some(sig) = items.sig_mut(def) else {
            continue;
        };
        if !sig.inputs.iter().chain([&sig.output]).any(Ty::has_assoc) {
            continue;
        }
        let mut sig = sig.clone();
        let env = items.param_env(def);
        // No value is passed where a trait only declares the method.
        let sized = !resolve.is_required(def);
        for (ty, &span) in sig.inputs.iter_mut().zip(&sig.param_spans) {
            *ty = normal(items, ty, env, span, sized);
        }
        sig.output = normal(items, &sig.output, env, sig.name_span, sized);
        *items.sig_mut(def).expect("found above") = sig;
    }
    for def in resolve.defs_of_kind(DefKind::Const) {
        let Some(ty) = items.const_ty_mut(def).filter(|ty| ty.has_assoc()) else {
            continue;
        };
        let ty = ty.clone();
        let ty = normal(
            items,
            &ty,
            items.param_env(def),
            resolve.def(def).span,
            true,
        );
        *items.const_ty_mut(def).expect("found above") = ty;
    }
    for d in unsized_bounds {
        sink.emit(d);
    }
}

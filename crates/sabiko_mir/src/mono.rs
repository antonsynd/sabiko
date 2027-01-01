//! Monomorphisation (decision 82): every generic function is type-checked, built and
//! borrow-checked once, generically; this pass then makes one copy of its MIR for each
//! list of generic arguments the program calls it with, with the type parameters replaced
//! by the arguments, so drop elaboration and code generation only ever see concrete types.
//!
//! The instances are collected from the roots, every function that is not generic: each
//! call of a generic function there names an instance, and each instance's own calls name
//! more, with their arguments substituted. A generic function no root reaches gets no
//! instance and no code, as in rustc.

use std::collections::hash_map::Entry;

use sabiko_ast::{Item, ItemKind, SourceFile};
use sabiko_diagnostics::{Diagnostic, DiagnosticSink, ErrorCode};
use sabiko_resolve::{CoreItem, DefId, DefKind, Intrinsic, LangItem, ResolveResults};
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_span::Span;
use sabiko_types::{ConstValue, ItemTypes, Ty, TypeckResults};

use crate::shims::Shims;
use crate::{
    AggregateKind, Body, BorrowKind, CleanupScope, Local, LocalKind, Operand, Place, PlaceElem,
    Rvalue, StatementKind, TerminatorKind,
};

/// How deep a chain of instances may get, each instantiated from the one before at a
/// type that keeps growing (`F::<T>` calling `F::<(T,)>`), before monomorphisation gives
/// up; rustc's `recursion_limit` is 128.
pub const RECURSION_LIMIT: usize = 128;

/// How many type nodes an instance's generic arguments may have in all before
/// monomorphisation gives up (`F::<T>` calling `F::<(T, T)>` doubles them at each step);
/// lower than rustc's `type_length_limit` (about a million), so failing stays fast.
pub const TYPE_LENGTH_LIMIT: usize = 1 << 16;

/// The name of an instance's method: the function's name, with the generic arguments
/// (`Id<i32>`, `Swap<&str, (i32, bool)>`) when there are any. A function of a generic
/// type's `impl` block lives in that instance's class, so only its own arguments are
/// named (decision 83). A method of a trait `impl` block, or a trait's provided method at
/// a `Self`, is named after the type and the trait, as rustc's paths name them:
/// `<i32 as Show>::Show` (decision 84); a provided method's generic body is `Show::Name`.
#[must_use]
pub fn instance_name(
    resolve: &ResolveResults,
    items: &ItemTypes,
    def: DefId,
    args: &[Ty],
) -> String {
    instance_name_as(resolve, items, def, args, false)
}

/// [`instance_name`] as generated code names the method: with the `core` prelude's items
/// qualified (`Id<core::Option<i32>>`, decision 90), so a user item of the same name
/// never collides. Diagnostics and the MIR use [`instance_name`].
#[must_use]
pub fn instance_symbol(
    resolve: &ResolveResults,
    items: &ItemTypes,
    def: DefId,
    args: &[Ty],
) -> String {
    instance_name_as(resolve, items, def, args, true)
}

fn instance_name_as(
    resolve: &ResolveResults,
    items: &ItemTypes,
    def: DefId,
    args: &[Ty],
    symbol: bool,
) -> String {
    let ty_name = |t: &Ty| {
        if symbol {
            t.symbol(resolve)
        } else {
            t.display(resolve)
        }
    };
    let def_name = |d: DefId| {
        if symbol {
            resolve.symbol_name(d)
        } else {
            resolve.def(d).name.clone()
        }
    };
    let info = resolve.def(def);
    let parent_count = resolve.parent_generic_count(def).min(args.len());
    let own = &args[parent_count..];
    // A trait at its arguments: `From<u8>` (decision 95), so the blocks of one trait at
    // different arguments for one type never collide.
    let trait_name = |tr: DefId, trait_args: &[Ty]| {
        if trait_args.is_empty() {
            def_name(tr)
        } else {
            let shown: Vec<String> = trait_args.iter().map(ty_name).collect();
            format!("{}<{}>", def_name(tr), shown.join(", "))
        }
    };
    let mut name = match info.parent.map(|p| (p, resolve.def(p).kind)) {
        Some((imp, DefKind::Impl)) => {
            // A generic block's body before monomorphisation names its parameters.
            let block = items.impl_def(imp);
            let subst = |ty: &Ty| {
                if parent_count == resolve.generics(imp).len() {
                    ty.subst(resolve.generics(imp), &args[..parent_count])
                } else {
                    ty.clone()
                }
            };
            let self_ty = subst(&items.impl_self_ty(imp));
            let trait_args: Vec<Ty> = block
                .map(|b| b.trait_args.iter().map(subst).collect())
                .unwrap_or_default();
            // The prelude's `impl<T> [T]` has no trait: `<[i32]>::get`, as rustc names it.
            match resolve.impl_trait(imp) {
                Some(tr) => format!(
                    "<{} as {}>::{}",
                    ty_name(&self_ty),
                    trait_name(tr, &trait_args),
                    info.name
                ),
                None => format!("<{}>::{}", ty_name(&self_ty), info.name),
            }
        }
        Some((tr, DefKind::Trait)) => match args.split_first() {
            Some((self_ty, rest)) => {
                let n = items.trait_param_count(tr).min(rest.len());
                format!(
                    "<{} as {}>::{}",
                    ty_name(self_ty),
                    trait_name(tr, &rest[..n]),
                    info.name
                )
            }
            None => format!("{}::{}", def_name(tr), info.name),
        },
        // A function of a struct's or enum's `impl` block lives in its class, which names
        // the type; a free function of the prelude lives in the module class.
        _ if info.parent.is_some() => info.name.clone(),
        _ => def_name(def),
    };
    if !own.is_empty() {
        let own: Vec<String> = own.iter().map(ty_name).collect();
        name = format!("{name}<{}>", own.join(", "));
    }
    name
}

/// Replaces the generic functions' bodies with their instances. Bodies of functions that
/// are not generic are kept as they are, in their order, followed by the instances in the
/// order they were first reached. An instance chain deeper than [`RECURSION_LIMIT`], or
/// with generic arguments longer than [`TYPE_LENGTH_LIMIT`], is E0502 (rustc's "reached
/// the recursion limit while instantiating"), and the bodies returned are then
/// incomplete.
///
/// The bodies of the `core` prelude's functions that type checking deferred (decision 98)
/// are type-checked and built from `file` when an instance first needs them, so a
/// compilation pays only for the prelude functions it reaches.
pub fn monomorphize(
    bodies: Vec<Body>,
    file: &SourceFile,
    resolve: &ResolveResults,
    typeck: &TypeckResults,
    sink: &mut DiagnosticSink,
) -> Vec<Body> {
    let is_generic = |def: DefId| made_on_demand(def, resolve, typeck);
    let mut generic: HashMap<DefId, Body> = HashMap::default();
    let mut deferred = DeferredBodies::new(file, resolve, typeck);
    let shims = Shims::new(resolve, typeck);
    let mut out = Vec::new();
    for mut body in bodies {
        if is_generic(body.def) {
            generic.insert(body.def, body);
        } else {
            resolve_trait_calls(&mut body, resolve, typeck, &shims);
            out.push(body);
        }
    }
    // Instances to make, with how deep in a chain of instances each was reached.
    let mut queue: Vec<Pending> = Vec::new();
    let mut seen: HashSet<(DefId, Vec<Ty>)> = HashSet::default();
    // Where each body of `out` was reached from (aligned with `out`).
    let mut origins: Vec<Origin> = Vec::new();
    for body in &out {
        let origin = Origin::root(body.span);
        enqueue(body, 0, origin, &shims, &mut queue, &mut seen);
        origins.push(origin);
    }
    let mut limits = LimitReports::default();
    let mut drop_seen: HashSet<Ty> = HashSet::default();
    let mut scanned = 0;
    let mut next = 0;
    loop {
        while next < queue.len() {
            let Pending {
                def,
                args,
                depth,
                origin,
            } = queue[next].clone();
            next += 1;
            // A shim calls methods only at the types its own type is made of, so it adds
            // nothing to the depth of a chain: one without end goes through instances of
            // the program's functions, which count. rustc's limit is per function too.
            if shims.is_shim(def, &args) {
                if let Some(mut shim) = shims.build(def, &args, origin.user_call, sink) {
                    resolve_trait_calls(&mut shim, resolve, typeck, &shims);
                    enqueue(&shim, depth - 1, origin, &shims, &mut queue, &mut seen);
                    out.push(shim);
                    origins.push(origin);
                }
                continue;
            }
            if let Some(diagnostic) = limit_reached(def, &args, depth, origin, resolve, typeck) {
                limits.hit(origin.root, resolve.is_prelude(def), diagnostic, sink);
                // The chain stops here; other instances are still made.
                continue;
            }
            // A prelude intrinsic has no instances: code generation lowers its calls
            // (decision 90).
            if resolve.intrinsic(def).is_some() {
                continue;
            }
            // A generic function whose body has errors was not built; nothing calls it
            // then, since the caller's errors stop compilation too. A prelude function's
            // deferred body is built when first reached.
            let template = match generic.entry(def) {
                Entry::Occupied(built) => &*built.into_mut(),
                Entry::Vacant(slot) => match deferred.build(def, origin, sink) {
                    Some(body) => &*slot.insert(body),
                    None => continue,
                },
            };
            let instance =
                match make_instance(template, &args, origin, resolve, typeck, &shims, sink) {
                    Ok(instance) => instance,
                    Err(limit) => {
                        limits.hit(origin.root, resolve.is_prelude(def), limit, sink);
                        continue;
                    }
                };
            enqueue(&instance, depth, origin, &shims, &mut queue, &mut seen);
            out.push(instance);
            origins.push(origin);
        }
        // Every instance of a generic type with its own `impl Drop` needs that `drop` at
        // its arguments, which no call names: its drop glue calls it.
        let before = queue.len();
        while scanned < out.len() {
            let body = &out[scanned];
            let origin = origins[scanned];
            scanned += 1;
            let depth = 1;
            for decl in &body.locals {
                drop_instances(&decl.ty, typeck, &mut drop_seen, &mut |drop_fn, args| {
                    if seen.insert((drop_fn, args.clone())) {
                        queue.push(Pending {
                            def: drop_fn,
                            args,
                            depth,
                            origin,
                        });
                    }
                });
            }
        }
        if queue.len() == before {
            limits.finish(sink);
            return out;
        }
    }
}

/// The instance of `template` at `args`, reached from `origin`, or E0502 when one of its
/// types is past [`TYPE_LENGTH_LIMIT`].
fn make_instance(
    template: &Body,
    args: &[Ty],
    origin: Origin,
    resolve: &ResolveResults,
    typeck: &TypeckResults,
    shims: &Shims,
    sink: &mut DiagnosticSink,
) -> Result<Body, Diagnostic> {
    let def = template.def;
    let params = &typeck.items.fn_sig(def).generics;
    let mut own = DiagnosticSink::new();
    let Some(mut instance) = instantiate(template, params, args, resolve, typeck, shims, &mut own)
    else {
        // The arguments of the next instance down a chain are nearly as long: not printed.
        let name = &resolve.def(def).name;
        return Err(limit_error("type-length", name, origin));
    };
    instance.instantiated_at = Some(origin.user_call);
    for mut d in own.into_vec() {
        // An error found in a prelude body is the user's call's: point at it.
        if resolve.is_prelude(def) {
            d = d.with_label(origin.user_call, "instantiated here");
        }
        sink.emit(d);
    }
    Ok(instance)
}

/// E0502 for the instance of `def` at `args`, reached `depth` instances deep, when it is
/// past [`RECURSION_LIMIT`] or its arguments past [`TYPE_LENGTH_LIMIT`].
fn limit_reached(
    def: DefId,
    args: &[Ty],
    depth: usize,
    origin: Origin,
    resolve: &ResolveResults,
    typeck: &TypeckResults,
) -> Option<Diagnostic> {
    let length: usize = args.iter().map(Ty::nodes).sum();
    if depth <= RECURSION_LIMIT && length <= TYPE_LENGTH_LIMIT {
        return None;
    }
    let (limit, shown) = if depth > RECURSION_LIMIT {
        (
            "recursion",
            instance_name(resolve, &typeck.items, def, args),
        )
    } else {
        // Too long to print.
        ("type-length", resolve.def(def).name.clone())
    };
    Some(
        limit_error(limit, &shown, origin)
            .with_note("each call instantiates the function at a larger type, without end"),
    )
}

/// E0502: the instance `shown` is past the limit `limit`.
fn limit_error(limit: &str, shown: &str, origin: Origin) -> Diagnostic {
    Diagnostic::error(
        ErrorCode::INSTANTIATION_RECURSION_LIMIT,
        format!("reached the {limit} limit while instantiating `{shown}`"),
    )
    .with_label(origin.user_call, "instantiated here")
}

/// The functions of the `core` prelude whose bodies type checking deferred (decision 98),
/// type-checked and built the first time monomorphisation reaches each.
struct DeferredBodies<'a> {
    file: &'a SourceFile,
    resolve: &'a ResolveResults,
    typeck: &'a TypeckResults,
    /// The deferred functions not built yet, by definition, found on first use; each is
    /// taken out when it is built (or found to have errors), so none is built twice.
    items: Option<HashMap<DefId, &'a Item>>,
}

impl<'a> DeferredBodies<'a> {
    fn new(file: &'a SourceFile, resolve: &'a ResolveResults, typeck: &'a TypeckResults) -> Self {
        Self {
            file,
            resolve,
            typeck,
            items: None,
        }
    }

    /// The body of `def` if it is a deferred function of the prelude reached for the first
    /// time and its body builds. Its diagnostics (none, unless the compiler has a bug: a
    /// program's items do not change what prelude code calls, decision 100) go to `sink`
    /// with the user's call that reached it, as an instance's do.
    fn build(&mut self, def: DefId, origin: Origin, sink: &mut DiagnosticSink) -> Option<Body> {
        let (resolve, typeck) = (self.resolve, self.typeck);
        if !resolve.is_prelude(def) {
            return None;
        }
        let items = self.items.get_or_insert_with(|| {
            self.file
                .all_items()
                .filter(|item| matches!(item.kind, ItemKind::Fn(_)))
                .filter_map(|item| {
                    let def = resolve.item_def(item.id)?;
                    (resolve.is_prelude(def) && typeck.try_body(def).is_none())
                        .then_some((def, item))
                })
                .collect()
        });
        let item = items.remove(&def)?;
        let mut own = DiagnosticSink::new();
        let body = crate::build::build_deferred_body(item, resolve, typeck, &mut own);
        for d in own.into_vec() {
            sink.emit(d.with_label(origin.user_call, "instantiated here"));
        }
        body
    }
}

/// Whether the function `def` is made only where something reaches it: a generic
/// function, or any function of the `core` prelude (whose non-generic functions, such as
/// `impl From<u8> for u16`'s `from`, are made only where a program reaches them, as
/// rustc links only what is used).
fn made_on_demand(def: DefId, resolve: &ResolveResults, typeck: &TypeckResults) -> bool {
    resolve.builtin(def).is_none()
        && (resolve.is_prelude(def) || !typeck.items.fn_sig(def).generics.is_empty())
}

/// An instance to make.
#[derive(Clone)]
struct Pending {
    def: DefId,
    args: Vec<Ty>,
    depth: usize,
    origin: Origin,
}

/// Where a chain of instances started, and the call in the user's program nearest to an
/// instance along it: an error found while instantiating a body of the `core` prelude
/// (decision 90) points there, never only into the prelude's source.
#[derive(Clone, Copy)]
struct Origin {
    /// The first call of the chain, made from a function that is not generic.
    root: Span,
    /// The last call on the way made from a body of the user's program.
    user_call: Span,
}

impl Origin {
    fn root(span: Span) -> Self {
        Origin {
            root: span,
            user_call: span,
        }
    }
}

/// The instantiation limit errors (E0502), one per chain, as rustc stops at the first. A
/// chain through the prelude's helpers reaches the limit at a helper (`Option::is_none`)
/// in the same step as at the user's function that keeps growing (`Grow`), which rustc,
/// counting the depth per function, names; so a hit at a prelude function waits for the
/// end, and is reported only if no function of the user's program hit the limit in that
/// chain.
#[derive(Default)]
struct LimitReports {
    reported: HashSet<Span>,
    waiting: Vec<(Span, Diagnostic)>,
}

impl LimitReports {
    fn hit(&mut self, root: Span, in_prelude: bool, d: Diagnostic, sink: &mut DiagnosticSink) {
        if self.reported.contains(&root) {
            return;
        }
        if in_prelude {
            if !self.waiting.iter().any(|(r, _)| *r == root) {
                self.waiting.push((root, d));
            }
        } else {
            self.reported.insert(root);
            sink.emit(d);
        }
    }

    fn finish(&mut self, sink: &mut DiagnosticSink) {
        for (root, d) in std::mem::take(&mut self.waiting) {
            if self.reported.insert(root) {
                sink.emit(d);
            }
        }
    }
}

/// Points each call of a trait's method in `body`, whose generic arguments are concrete,
/// at the method that runs: the implementing block's, or the trait's provided one
/// (decision 84). A call of a block's method that is not generic then names no instance;
/// one still naming a method without a body names its shim (decision 122), unless it only
/// copies. A call of the prelude's `CloneFrom` becomes one of the function for its type.
///
/// The two-phase borrows become ordinary ones: only the borrow checker tells them apart, and
/// the call one is for may become an operator here.
fn resolve_trait_calls(
    body: &mut Body,
    resolve: &ResolveResults,
    typeck: &TypeckResults,
    shims: &Shims,
) {
    let Body { blocks, locals, .. } = body;
    for data in blocks {
        for stmt in &mut data.statements {
            if let StatementKind::Assign(_, Rvalue::Ref(BorrowKind::Mut { two_phase }, _)) =
                &mut stmt.kind
            {
                *two_phase = false;
            }
        }
        let term = data.terminator.as_mut().expect("block has a terminator");
        if let TerminatorKind::Call {
            func,
            generic_args,
            args: operands,
            ..
        } = &mut term.kind
        {
            if generic_args.is_empty() || generic_args.iter().any(Ty::has_param) {
                continue;
            }
            let (f, args) = typeck
                .items
                .resolve_trait_call(resolve, *func, generic_args);
            *func = f;
            *generic_args = args;
            for (operand, ty) in clone_from_call(func, generic_args, operands, resolve, shims) {
                let slice = Place::local(Local(
                    u32::try_from(locals.len()).expect("fewer than 2^32 locals"),
                ));
                let coerced = match operand {
                    Operand::Copy(_) => Operand::Copy(slice.clone()),
                    _ => Operand::Move(slice.clone()),
                };
                let array = std::mem::replace(operand, coerced);
                data.statements.push(crate::Statement {
                    kind: StatementKind::Assign(slice, Rvalue::PointerCoercion(array, ty.clone())),
                    span: term.span,
                });
                locals.push(crate::shims::local_decl(ty, LocalKind::Temp, term.span));
            }
        }
        if let Some((copy, target)) = copying_clone(term, resolve, shims) {
            data.statements.push(copy);
            term.kind = TerminatorKind::Goto { target };
        }
        crate::operator_calls::lower(term, &mut data.statements, locals, resolve, typeck);
    }
}

/// For `CloneFrom::<T>(dest, src)` at a concrete `T` (decision 124): makes it a call of the
/// prelude's function that assigns as `<T as Clone>::clone_from` does. The operands to
/// coerce first to the slices given: those of an array's. A type whose clone is a copy is
/// left to [`copying_clone`].
fn clone_from_call<'a>(
    func: &mut DefId,
    generic_args: &mut Vec<Ty>,
    args: &'a mut [Operand],
    resolve: &ResolveResults,
    shims: &Shims,
) -> Vec<(&'a mut Operand, Ty)> {
    if resolve.intrinsic(*func) != Some(Intrinsic::CloneFrom)
        || shims.clone_copies(&generic_args[0])
    {
        return Vec::new();
    }
    let ty = generic_args[0].clone();
    let core = |def| resolve.core_item_of(def);
    let (name, of) = match &ty {
        Ty::Array(elem, _) => ("CloneFromSlice", vec![(**elem).clone()]),
        Ty::Adt(def, of) if core(*def) == Some(CoreItem::Option) => {
            ("CloneFromOption", of.to_vec())
        }
        Ty::Adt(def, of) if core(*def) == Some(CoreItem::Result) => {
            ("CloneFromResult", of.to_vec())
        }
        _ => ("CloneFromValue", vec![ty.clone()]),
    };
    *func = resolve
        .defs_of_kind(DefKind::Fn)
        .find(|&f| resolve.is_prelude(f) && resolve.def(f).name == name)
        .expect("a function of the prelude");
    *generic_args = of;
    let Ty::Array(elem, _) = ty else {
        return Vec::new();
    };
    let slice = Ty::Slice(elem);
    let tys = [Ty::mut_ref(slice.clone()), Ty::shared_ref(slice)];
    args.iter_mut().zip(tys).collect()
}

/// For `Clone::clone(r)` at a `Self` that no `impl Clone` block implements and whose
/// `clone` is a copy of `*r` ([`Shims::clone_copies`], decision 122), and for
/// `CloneFrom(dest, r)` at such a type: the statement making it, and the block to go to.
fn copying_clone(
    term: &crate::Terminator,
    resolve: &ResolveResults,
    shims: &Shims,
) -> Option<(crate::Statement, crate::BasicBlock)> {
    let TerminatorKind::Call {
        func,
        generic_args,
        args,
        destination,
        target: Some(target),
        ..
    } = &term.kind
    else {
        return None;
    };
    let assigns = resolve.intrinsic(*func) == Some(Intrinsic::CloneFrom);
    if !(assigns || resolve.is_lang_method(*func, LangItem::Clone))
        || !generic_args.first().is_some_and(|t| shims.clone_copies(t))
    {
        return None;
    }
    let r = args.last().and_then(Operand::place)?.clone();
    let destination = if assigns {
        args[0].place()?.clone().deref()
    } else {
        destination.clone()
    };
    let copy = crate::Statement {
        kind: StatementKind::Assign(destination, Rvalue::Use(Operand::Copy(r.deref()))),
        span: term.span,
    };
    Some((copy, *target))
}

/// Queues the instances of generic functions `body` calls that are not made yet, `body`
/// being reached along `origin` (a chain starts at each call of a body at `depth` 0). A
/// shim's calls are no code of the program: they keep the origin of the shim itself.
fn enqueue(
    body: &Body,
    depth: usize,
    origin: Origin,
    shims: &Shims,
    queue: &mut Vec<Pending>,
    seen: &mut HashSet<(DefId, Vec<Ty>)>,
) {
    let shim = shims.is_shim(body.def, &body.instance);
    let user_body = !shim && !shims.resolve.is_prelude(body.def);
    for (def, args, span) in generic_calls(body, shims.resolve) {
        if seen.insert((def, args.clone())) {
            queue.push(Pending {
                def,
                args,
                depth: depth + 1,
                origin: Origin {
                    root: if depth == 0 && !shim {
                        span
                    } else {
                        origin.root
                    },
                    user_call: if user_body { span } else { origin.user_call },
                },
            });
        }
    }
}

/// Calls `f` with the `drop` function and generic arguments of every instance of a
/// generic type with its own `impl Drop` that `ty` holds by value, through fields too.
fn drop_instances(
    ty: &Ty,
    typeck: &TypeckResults,
    seen: &mut HashSet<Ty>,
    f: &mut impl FnMut(DefId, Vec<Ty>),
) {
    match ty {
        Ty::Tuple(elems) => elems
            .iter()
            .for_each(|e| drop_instances(e, typeck, seen, f)),
        // An empty array holds nothing to drop (`ItemTypes::needs_drop`).
        Ty::Array(elem, n) if *n > 0 => drop_instances(elem, typeck, seen, f),
        // A non-generic type has no instance of its own, but its fields may need one.
        Ty::Adt(def, args) => {
            if !seen.insert(ty.clone()) {
                return;
            }
            if let Some(drop_fn) = typeck.items.drop_impl(*def).filter(|_| !args.is_empty()) {
                f(drop_fn, args.to_vec());
            }
            let adt = typeck.items.adt(*def);
            for field in adt.all_field_tys() {
                drop_instances(&adt.field_ty(field, args), typeck, seen, f);
            }
        }
        _ => {}
    }
}

/// The generic functions and the functions of the `core` prelude `body` calls, with their
/// (concrete) arguments and the call's span.
fn generic_calls(body: &Body, resolve: &ResolveResults) -> Vec<(DefId, Vec<Ty>, Span)> {
    let mut calls = Vec::new();
    for data in &body.blocks {
        let term = data.terminator();
        if let TerminatorKind::Call {
            func, generic_args, ..
        } = &term.kind
        {
            if !generic_args.is_empty() || resolve.is_prelude(*func) {
                calls.push((*func, generic_args.clone(), term.span));
            }
        }
    }
    calls
}

/// A copy of the generic `template` with `params` replaced by `args` everywhere. A drop of
/// a place whose type turns out to have no drop glue (`T` instantiated as `i32`) becomes a
/// jump to its target. The associated types (`T::Item`, #117) are the ones the arguments'
/// `impl` blocks give: `None` where such a type is too long ([`TYPE_LENGTH_LIMIT`]) or
/// never reached, which the caller reports.
fn instantiate(
    template: &Body,
    params: &[DefId],
    args: &[Ty],
    resolve: &ResolveResults,
    typeck: &TypeckResults,
    shims: &Shims,
    sink: &mut DiagnosticSink,
) -> Option<Body> {
    let mut body = template.clone();
    let stuck = std::cell::Cell::new(false);
    let s = |ty: &mut Ty| {
        let new = ty.subst(params, args);
        if !new.has_assoc() {
            *ty = new;
            return;
        }
        match typeck.items.normalize(&new, &[]) {
            Ok(new) if new.nodes() <= TYPE_LENGTH_LIMIT => *ty = new,
            _ => stuck.set(true),
        }
    };
    for decl in &mut body.locals {
        s(&mut decl.ty);
    }
    for data in &mut body.blocks {
        for stmt in &mut data.statements {
            match &mut stmt.kind {
                StatementKind::Assign(place, rvalue) => {
                    subst_place(place, &s);
                    subst_rvalue(rvalue, &s);
                }
                StatementKind::PlaceMention(place) | StatementKind::FakeRead(_, place) => {
                    subst_place(place, &s);
                }
                StatementKind::StorageLive(_)
                | StatementKind::StorageDead(_)
                | StatementKind::Nop => {}
            }
        }
        let term = data.terminator.as_mut().expect("block has a terminator");
        match &mut term.kind {
            TerminatorKind::SwitchInt { discr, .. } => subst_operand(discr, &s),
            TerminatorKind::Call {
                generic_args,
                args: call_args,
                destination,
                ..
            } => {
                for t in generic_args.iter_mut() {
                    s(t);
                }
                for a in call_args {
                    subst_operand(a, &s);
                }
                subst_place(destination, &s);
            }
            TerminatorKind::Drop { place, .. } => subst_place(place, &s),
            TerminatorKind::Goto { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable
            | TerminatorKind::FalseEdge { .. } => {}
        }
    }
    for cleanup in &mut body.cleanups {
        for drop in &mut cleanup.drops {
            for place in drop.places_mut() {
                subst_place(place, &s);
            }
        }
    }
    if stuck.get() {
        return None;
    }
    // Drops of places without drop glue go: elaboration and code generation only expect
    // drops of types that have it.
    let glueless: Vec<usize> = body
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, data)| {
            matches!(&data.terminator().kind,
                TerminatorKind::Drop { place, .. } if !typeck.items.needs_drop(&place.ty(&body)))
        })
        .map(|(i, _)| i)
        .collect();
    for i in glueless {
        let term = body.blocks[i]
            .terminator
            .as_mut()
            .expect("block has a terminator");
        if let TerminatorKind::Drop { target, .. } = term.kind {
            term.kind = TerminatorKind::Goto { target };
        }
    }
    prune_cleanups(&mut body, typeck);
    copy_copy_operands(&mut body, typeck);
    resolve_trait_calls(&mut body, resolve, typeck, shims);
    eval_assoc_consts(&mut body, resolve, typeck, true, sink);
    body.name = instance_name(resolve, &typeck.items, template.def, args);
    body.instance = args.to_vec();
    Some(body)
}

/// Removes the cleanup scopes of locals whose type turns out to have no drop glue: their
/// blocks belong to the nearest enclosing scope that is kept, and so do their children.
fn prune_cleanups(body: &mut Body, typeck: &TypeckResults) {
    let keep: Vec<bool> = body
        .cleanups
        .iter()
        .map(|c| typeck.items.needs_drop(&body.locals[c.local.index()].ty))
        .collect();
    if keep.iter().all(|&k| k) {
        return;
    }
    // The nearest kept scope at or above each scope (parents precede children).
    let mut kept_at: Vec<Option<CleanupScope>> = Vec::with_capacity(keep.len());
    for (i, c) in body.cleanups.iter().enumerate() {
        let above = c.parent.and_then(|p| kept_at[p.index()]);
        kept_at.push(if keep[i] {
            Some(CleanupScope(
                u32::try_from(i).expect("fewer than 2^32 scopes"),
            ))
        } else {
            above
        });
    }
    // New indices of the kept scopes, in order.
    let mut renumber = vec![None; keep.len()];
    let mut next = 0u32;
    for (i, &k) in keep.iter().enumerate() {
        if k {
            renumber[i] = Some(CleanupScope(next));
            next += 1;
        }
    }
    let map = |scope: Option<CleanupScope>| {
        scope
            .and_then(|s| kept_at[s.index()])
            .and_then(|s| renumber[s.index()])
    };
    let old = std::mem::take(&mut body.cleanups);
    for (i, mut c) in old.into_iter().enumerate() {
        if keep[i] {
            c.parent = map(c.parent);
            body.cleanups.push(c);
        }
    }
    for data in &mut body.blocks {
        data.cleanup = map(data.cleanup);
    }
}

/// Turns each move of a value whose type turns out to be `Copy` into a copy, as MIR
/// building would have made it.
fn copy_copy_operands(body: &mut Body, typeck: &TypeckResults) {
    let locals = body.locals.clone();
    let fix = |op: &mut Operand| {
        if let Operand::Move(place) = op {
            if typeck.items.is_copy(&place_ty(place, &locals)) {
                *op = Operand::Copy(place.clone());
            }
        }
    };
    for data in &mut body.blocks {
        for stmt in &mut data.statements {
            if let StatementKind::Assign(_, rvalue) = &mut stmt.kind {
                rvalue_operands_mut(rvalue, &fix);
            }
        }
        let term = data.terminator.as_mut().expect("block has a terminator");
        match &mut term.kind {
            TerminatorKind::SwitchInt { discr, .. } => fix(discr),
            TerminatorKind::Call { args, .. } => args.iter_mut().for_each(&fix),
            _ => {}
        }
    }
}

pub(crate) fn rvalue_operands_mut(rvalue: &mut Rvalue, mut f: impl FnMut(&mut Operand)) {
    match rvalue {
        Rvalue::Use(op)
        | Rvalue::UnaryOp(_, op)
        | Rvalue::Repeat(op, _)
        | Rvalue::Cast(op, _)
        | Rvalue::PointerCoercion(op, _) => f(op),
        Rvalue::BinaryOp(_, a, b) => {
            f(a);
            f(b);
        }
        Rvalue::Aggregate(_, ops) => ops.iter_mut().for_each(f),
        Rvalue::Subslice(op, bounds) => {
            f(op);
            bounds.operands_mut().for_each(f);
        }
        Rvalue::Ref(..) | Rvalue::Discriminant(_) | Rvalue::Len(_) => {}
    }
}

/// The type of `place` given the body's locals.
pub(crate) fn place_ty(place: &Place, locals: &[crate::LocalDecl]) -> Ty {
    let mut ty = locals[place.local.index()].ty.clone();
    for elem in &place.projection {
        ty = match (elem, ty) {
            (PlaceElem::Deref, Ty::Ref(_, inner)) => *inner,
            (PlaceElem::Field(_, field_ty), _) => field_ty.clone(),
            (elem, other) => elem.in_sequence(&other).unwrap_or(other),
        };
    }
    ty
}

fn subst_place(place: &mut Place, s: &impl Fn(&mut Ty)) {
    for elem in &mut place.projection {
        if let PlaceElem::Field(_, ty) = elem {
            s(ty);
        }
    }
}

fn subst_operand(op: &mut Operand, s: &impl Fn(&mut Ty)) {
    match op {
        Operand::Copy(place) | Operand::Move(place) => subst_place(place, s),
        Operand::Constant(c) => {
            s(&mut c.ty);
            if let ConstValue::Unevaluated(_, args) = &mut c.value {
                args.iter_mut().for_each(s);
            }
        }
    }
}

/// Evaluates each trait constant `body` names at generic arguments without a type
/// parameter (#116): every one of an instance, or of a function that is not generic. A
/// failure is reported (once per constant and type) and leaves the constant unevaluated;
/// in an instance (`instance`), as E0503, since only code generation finds it.
pub fn eval_assoc_consts(
    body: &mut Body,
    resolve: &ResolveResults,
    typeck: &TypeckResults,
    instance: bool,
    sink: &mut DiagnosticSink,
) {
    let mut own = DiagnosticSink::new();
    eval_body_consts(body, resolve, typeck, &mut own);
    for mut d in own.into_vec() {
        if instance && d.code == ErrorCode::CONST_EVAL_FAILED {
            d.code = ErrorCode::INSTANCE_CONST_EVAL_FAILED;
        }
        sink.emit(d);
    }
}

fn eval_body_consts(
    body: &mut Body,
    resolve: &ResolveResults,
    typeck: &TypeckResults,
    sink: &mut DiagnosticSink,
) {
    let mut eval = |op: &mut Operand| {
        let Operand::Constant(c) = op else {
            return;
        };
        let ConstValue::Unevaluated(def, args) = &c.value else {
            return;
        };
        if args.iter().any(|t| t.has_param() || t.is_error()) {
            return;
        }
        if let Some(v) = typeck.eval_assoc_const(resolve, *def, args.clone(), sink) {
            c.value = v;
        }
    };
    for data in &mut body.blocks {
        for stmt in &mut data.statements {
            if let StatementKind::Assign(_, rvalue) = &mut stmt.kind {
                rvalue_operands_mut(rvalue, &mut eval);
            }
        }
        let term = data.terminator.as_mut().expect("block has a terminator");
        match &mut term.kind {
            TerminatorKind::SwitchInt { discr, .. } => eval(discr),
            TerminatorKind::Call { args, .. } => args.iter_mut().for_each(&mut eval),
            _ => {}
        }
    }
}

fn subst_rvalue(rvalue: &mut Rvalue, s: &impl Fn(&mut Ty)) {
    match rvalue {
        Rvalue::Use(op) | Rvalue::UnaryOp(_, op) | Rvalue::Repeat(op, _) => {
            subst_operand(op, s);
        }
        Rvalue::Ref(_, place) | Rvalue::Discriminant(place) | Rvalue::Len(place) => {
            subst_place(place, s);
        }
        Rvalue::BinaryOp(_, a, b) => {
            subst_operand(a, s);
            subst_operand(b, s);
        }
        Rvalue::Cast(op, ty) | Rvalue::PointerCoercion(op, ty) => {
            subst_operand(op, s);
            s(ty);
        }
        Rvalue::Aggregate(kind, ops) => {
            match kind {
                AggregateKind::Array(ty) => s(ty),
                AggregateKind::Adt(_, args) | AggregateKind::Variant(_, _, args) => {
                    args.types.iter_mut().for_each(s);
                }
                AggregateKind::Tuple => {}
            }
            for op in ops {
                subst_operand(op, s);
            }
        }
        Rvalue::Subslice(op, bounds) => {
            subst_operand(op, s);
            for b in bounds.operands_mut() {
                subst_operand(b, s);
            }
        }
    }
}

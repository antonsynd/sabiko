//! Type checking for Sabiko.
//!
//! [`typeck`] takes the AST and the resolver's side tables and produces
//! [`TypeckResults`]: item signatures, a [`BodyTypes`] table per function and constant
//! (every expression's and local's type, field indices for `e.f`), and the evaluated
//! value of every constant. Bodies that reported errors are marked so later phases skip
//! them.

mod assoc;
pub mod check;
pub mod collect;
pub mod consts;
mod evaluate;
pub mod infer;
mod patterns;
pub mod traits;
pub mod ty;
pub mod usefulness;

use std::cell::RefCell;

pub use check::{
    is_place_expr, rest_positions, BodyTypes, FieldAccess, MethodCallee, PatConst, Reborrow,
};
use collect::CrossChecks;
pub use collect::{
    is_printable, print_derefs, AdtDef, DeriveSet, FieldDef, FnSig, ImplDef, ItemTypes, TraitDef,
    VariantDef, VariantKind,
};
pub use consts::{byte_size, ConstValue};
pub use sabiko_ast::SelfKind;
use sabiko_ast::{ItemKind, SourceFile};
use sabiko_diagnostics::{Diagnostic, DiagnosticSink, ErrorCode};
use sabiko_resolve::{DefId, ResolveResults};
use sabiko_span::fx::HashMap;
pub use traits::Solution;
pub use ty::{Mutability, Ty, TyVid};

#[derive(Clone, Debug, Default)]
pub struct TypeckResults {
    pub items: ItemTypes,
    bodies: HashMap<DefId, BodyTypes>,
    consts: HashMap<DefId, ConstValue>,
    /// The values of the constants of traits and trait `impl` blocks (#116), evaluated
    /// at each instance a use names.
    assoc_exprs: HashMap<DefId, sabiko_ast::Expr>,
    assoc_values: RefCell<consts::InstanceCache>,
}

impl TypeckResults {
    /// The value of the trait constant `def` at the generic arguments `args` (its
    /// `Self`), which hold no type parameter: the implementing block's constant, or the
    /// trait's default (#116). `None` when evaluation failed, which is reported once.
    pub fn eval_assoc_const(
        &self,
        resolve: &ResolveResults,
        def: DefId,
        args: Vec<Ty>,
        sink: &mut DiagnosticSink,
    ) -> Option<ConstValue> {
        let bodies = self.assoc_const_bodies();
        let cx = consts::ConstCx {
            resolve,
            items: &self.items,
            bodies: &bodies,
            values: &self.consts,
            queries: None,
        };
        consts::eval_instance(&cx, def, args, &mut self.assoc_values.borrow_mut(), sink)
    }

    /// The values and body tables of the constants of traits and trait `impl` blocks, which
    /// are evaluated at each instance a use names (#116).
    fn assoc_const_bodies(&self) -> HashMap<DefId, (&sabiko_ast::Expr, &BodyTypes)> {
        self.assoc_exprs
            .iter()
            .map(|(&d, e)| (d, (e, &self.bodies[&d])))
            .collect()
    }

    /// The body table of a function or constant.
    ///
    /// # Panics
    ///
    /// For a function of the `core` prelude whose body [`typeck`] deferred (decision 98):
    /// use [`Self::try_body`] where one may be asked for.
    #[must_use]
    pub fn body(&self, def: DefId) -> &BodyTypes {
        self.bodies.get(&def).unwrap_or_else(|| {
            panic!(
                "no body table for {def:?}: a deferred body of the `core` prelude \
                 (decision 98) has none; use `try_body`"
            )
        })
    }

    /// The body table of a function or constant; `None` for a function of the `core`
    /// prelude whose body [`typeck`] deferred to [`Self::check_deferred_body`]
    /// (decision 98).
    #[must_use]
    pub fn try_body(&self, def: DefId) -> Option<&BodyTypes> {
        self.bodies.get(&def)
    }

    /// Type-checks the body of `item`, a function of the `core` prelude whose body
    /// [`typeck`] deferred (decision 98), as [`typeck`] checks every other function's: its
    /// inference, its pattern constants, its patterns' exhaustiveness, and the
    /// postcondition that a type left unknown had its error reported. Monomorphisation
    /// calls this for the bodies a program reaches. The prelude is the compiler's own,
    /// valid code ([`typeck_with_prelude_bodies`] checks every body of it, in a test), so
    /// `sink` receives nothing unless the compiler has a bug: a program's items do not
    /// change what the prelude's code names or calls (decision 100).
    ///
    /// # Panics
    ///
    /// When `item` is not a function.
    pub fn check_deferred_body(
        &self,
        item: &sabiko_ast::Item,
        resolve: &ResolveResults,
        sink: &mut DiagnosticSink,
    ) -> BodyTypes {
        let ItemKind::Fn(f) = &item.kind else {
            panic!("only a function has a deferred body");
        };
        let def = resolve.def_of_item(item.id);
        let const_bodies = self.assoc_const_bodies();
        let cut_before = self.items.elaboration_cut.get();
        let cx = consts::ConstCx {
            resolve,
            items: &self.items,
            bodies: &const_bodies,
            values: &self.consts,
            queries: None,
        };
        let errors_before = sink.error_count();
        let ret = self.items.fn_sig(def).output.clone();
        let mut body = check::FnCtxt::new(&cx, sink, ret).check_fn(f, def);
        patterns::pattern_values_of(f, &cx, &mut HashMap::default(), &mut body, sink);
        patterns::exhaustiveness_of(f, resolve, &self.items, &mut body, sink);
        // As `typeck` reports it after the eager bodies: elaboration cut short here.
        if let (None, Some(tr)) = (cut_before, self.items.elaboration_cut.get()) {
            sink.emit(elaboration_cut_error(resolve, tr));
        }
        if sink.error_count() == errors_before {
            if let Some(shown) = unreported_error_type(std::iter::empty(), [&body], resolve) {
                sink.emit(unreported_error(
                    item.span,
                    format!("the type is `{shown}`"),
                ));
            }
        }
        body
    }

    /// The evaluated value of a constant, if evaluation succeeded.
    #[must_use]
    pub fn const_value(&self, def: DefId) -> Option<&ConstValue> {
        self.consts.get(&def)
    }
}

/// Type-checks every item in `file` but the bodies of the `core` prelude's functions
/// (decision 98): those are checked only where monomorphisation reaches them
/// ([`TypeckResults::check_deferred_body`]), so what a compilation costs does not grow
/// with the prelude. The prelude's signatures, and every `impl` block's header and
/// coherence, are checked as any other item's, except that two blocks of the prelude are
/// not compared with each other (decision 126), which no program changes the answer of.
/// [`typeck_with_prelude_bodies`] checks both.
#[must_use]
pub fn typeck(
    file: &SourceFile,
    resolve: &ResolveResults,
    sink: &mut DiagnosticSink,
) -> TypeckResults {
    typeck_bodies(file, resolve, false, sink)
}

/// [`typeck`], checking the bodies of the `core` prelude's functions, and that its `impl`
/// blocks do not overlap, as well: what
/// `sabiko_driver::check_core_prelude` runs to check the prelude once, in a test.
#[must_use]
pub fn typeck_with_prelude_bodies(
    file: &SourceFile,
    resolve: &ResolveResults,
    sink: &mut DiagnosticSink,
) -> TypeckResults {
    typeck_bodies(file, resolve, true, sink)
}

/// Type-checks every item in `file`, the bodies of the `core` prelude's functions and the
/// overlap of its own `impl` blocks with each other only with `check_prelude`.
///
/// Array lengths in item signatures are constants, so they come first ([`signature_lens`]),
/// with nothing reported and only the lengths kept. The signatures are then collected with
/// them, and everything is checked against these: the lengths again, which must come out as
/// they went in ([`consts::ConstCx::check_settled`]), the constants and the discriminants,
/// which are evaluated ([`consts::ConstQueries`]), and then the function bodies, evaluating
/// the lengths they write on the way.
fn typeck_bodies(
    file: &SourceFile,
    resolve: &ResolveResults,
    check_prelude: bool,
    sink: &mut DiagnosticSink,
) -> TypeckResults {
    let written = written_lens(file, resolve);
    let (lens, cyclic) = signature_lens(file, resolve, &written);
    let checks = if check_prelude {
        CrossChecks::WithPrelude
    } else {
        CrossChecks::Program
    };
    let mut items = collect::collect(file, resolve, &lens, checks, sink);
    let queries = consts::ConstQueries::new(file, resolve, false);
    queries.set_lens(lens, &items);
    queries.reject_lens(&cyclic, sink);
    let consts = {
        let cx = consts::ConstCx {
            resolve,
            items: &items,
            bodies: &HashMap::default(),
            values: &HashMap::default(),
            queries: Some(&queries),
        };
        for &(len, in_prelude) in &written {
            cx.eval_type_len(len, in_prelude, sink);
        }
        let consts = consts::eval_all(&cx, sink);
        cx.check_settled(sink);
        consts
    };
    // From here on, only the constants of traits and trait `impl` blocks are evaluated,
    // at the instances their uses name (#116).
    let checked = queries.into_bodies();
    let const_bodies: HashMap<DefId, (&sabiko_ast::Expr, &BodyTypes)> = checked
        .iter()
        .filter(|&(&def, _)| consts::is_assoc_const(resolve, def))
        .map(|(&def, (expr, body))| (def, (*expr, body)))
        .collect();
    let mut bodies = HashMap::default();
    {
        let cx = consts::ConstCx {
            resolve,
            items: &items,
            bodies: &const_bodies,
            values: &consts,
            queries: None,
        };
        for item in file.all_items() {
            if let ItemKind::Fn(f) = &item.kind {
                let def = resolve.def_of_item(item.id);
                if !check_prelude && resolve.is_prelude(def) {
                    continue;
                }
                let ret = items.fn_sig(def).output.clone();
                let fcx = check::FnCtxt::new(&cx, sink, ret);
                bodies.insert(def, fcx.check_fn(f, def));
            }
        }
        patterns::pattern_values(file, &cx, &mut bodies, sink);
    }
    patterns::discriminants(file, resolve, &consts, &mut items, sink);
    patterns::exhaustiveness(file, resolve, &items, &mut bodies, sink);
    let assoc_exprs = const_bodies
        .iter()
        .map(|(&def, &(expr, _))| (def, expr.clone()))
        .collect();
    bodies.extend(checked.into_iter().map(|(def, (_, body))| (def, body)));
    let results = TypeckResults {
        items,
        bodies,
        consts,
        assoc_exprs,
        assoc_values: RefCell::default(),
    };
    if let Some(tr) = results.items.elaboration_cut.get() {
        sink.emit(elaboration_cut_error(resolve, tr));
    }
    if !sink.has_errors() {
        check_no_unreported_errors(file, resolve, &results, sink);
    }
    results
}

/// The internal error for elaboration stopped at its bound in the supertraits of `tr`.
fn elaboration_cut_error(resolve: &ResolveResults, tr: DefId) -> Diagnostic {
    Diagnostic::error(
        ErrorCode::INTERNAL_ERROR,
        "internal compiler error: the supertraits of this trait imply too many trait references",
    )
    .with_label(resolve.def(tr).span, "elaborating this trait's supertraits")
    .with_note(format!(
        "elaboration stopped at {} type nodes",
        traits::ELABORATION_BOUND
    ))
    .with_note("this is a bug in the Sabiko compiler; please report it")
}

/// The type checker's postcondition (decision 94): `Ty::Error` stands for a type an error
/// was reported for, so when none was, no signature and no type in a body contains it.
/// The stages after type checking run only without errors and rely on this; a type that
/// lowered to `Error` silently (#137) is reported here, once per item, as an internal
/// error instead of failing MIR validation or panicking later.
fn check_no_unreported_errors(
    file: &SourceFile,
    resolve: &ResolveResults,
    results: &TypeckResults,
    sink: &mut DiagnosticSink,
) {
    for item in file.all_items() {
        if let ItemKind::Impl(_) | ItemKind::Trait(_) = item.kind {
            check_trait_items_lowered(item, resolve, results, sink);
            continue;
        }
        if !matches!(
            item.kind,
            ItemKind::Fn(_) | ItemKind::Const(_) | ItemKind::Struct(_) | ItemKind::Enum(_)
        ) {
            continue;
        }
        let def = resolve.def_of_item(item.id);
        // The trait arguments of its bounds (decision 95).
        let bounds = results.items.predicates(def).iter().flat_map(|p| &p.args);
        let signature: Box<dyn Iterator<Item = &Ty>> = match &item.kind {
            ItemKind::Fn(_) => {
                let sig = results.items.fn_sig(def);
                Box::new(sig.inputs.iter().chain(std::iter::once(&sig.output)))
            }
            ItemKind::Const(_) => Box::new(std::iter::once(results.items.const_ty(def))),
            _ => {
                let adt = results.items.adt(def);
                let variant_fields = adt.variants().iter().flat_map(|v| &v.fields);
                Box::new(adt.fields.iter().chain(variant_fields).map(|f| &f.ty))
            }
        };
        // The item's body, and an enum's explicit discriminants.
        let discriminants = match &item.kind {
            ItemKind::Enum(e) => &e.variants[..],
            _ => &[],
        };
        // A deferred body of the prelude (decision 98) is checked where it is reached.
        let bodies = results.bodies.get(&def).into_iter().chain(
            discriminants
                .iter()
                .filter_map(|v| variant_def(resolve, def, v))
                .filter_map(|v| results.bodies.get(&v)),
        );
        if let Some(shown) = unreported_error_type(signature.chain(bounds), bodies, resolve) {
            sink.emit(unreported_error(
                item.span,
                format!("the type is `{shown}`"),
            ));
        }
    }
}

/// The text of the smallest type among `tys` and the types in `bodies` that contains
/// `Ty::Error`, if any (the smallest, so the note does not depend on map order).
fn unreported_error_type<'t>(
    tys: impl Iterator<Item = &'t Ty>,
    bodies: impl IntoIterator<Item = &'t BodyTypes>,
    resolve: &ResolveResults,
) -> Option<String> {
    let body_tys = bodies.into_iter().flat_map(|body| {
        body.expr_types
            .values()
            .chain(body.local_types.values())
            .chain(body.pat_types.values())
            .chain(body.coercions.values())
            .chain(body.generic_args.values().flatten())
    });
    tys.chain(body_tys)
        .filter(|t| t.references_error())
        .map(|t| t.display(resolve))
        .min_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)))
}

/// The internal error [`check_no_unreported_errors`] reports for the item at `span`.
fn unreported_error(span: sabiko_span::Span, note: String) -> Diagnostic {
    Diagnostic::error(
        ErrorCode::INTERNAL_ERROR,
        "internal compiler error: a type in this item is unknown, but no error was reported",
    )
    .with_label(span, "in this item")
    .with_note(note)
    .with_note("this is a bug in the Sabiko compiler; please report it")
}

/// [`check_no_unreported_errors`] for a trait (its defaults and supertraits' arguments)
/// and a trait `impl` block (its type, its trait's arguments and its bounds' arguments;
/// and that a block whose trait resolved was collected, not dropped silently).
fn check_trait_items_lowered(
    item: &sabiko_ast::Item,
    resolve: &ResolveResults,
    results: &TypeckResults,
    sink: &mut DiagnosticSink,
) {
    let Some(def) = resolve.item_def(item.id) else {
        return;
    };
    let items = &results.items;
    let mut tys: Vec<&Ty> = (items.predicates(def).iter())
        .flat_map(traits::Predicate::types)
        .collect();
    let mut dropped = false;
    if let Some(t) = items.trait_def(def) {
        tys.extend(t.defaults.iter().flatten());
        tys.extend(t.supertraits.iter().flat_map(traits::Predicate::types));
    } else if resolve.impl_trait(def).is_some() {
        match items.impl_def(def) {
            Some(imp) => {
                tys.push(&imp.self_ty);
                tys.extend(&imp.trait_args);
                tys.extend(imp.types.iter().map(|t| &t.ty));
            }
            None => dropped = true,
        }
    }
    let shown = unreported_error_type(tys.into_iter(), [], resolve);
    let note = match (shown, dropped) {
        (Some(shown), _) => format!("the type is `{shown}`"),
        (None, true) => "the `impl` block was left out without an error".to_owned(),
        (None, false) => return,
    };
    sink.emit(unreported_error(item.span, note));
}

/// The arguments of a generic trait named in a bound, a supertrait or an `impl` header
/// (decision 95), and the types a bound gives its associated types (decision 138), whose
/// array lengths [`signature_lens`] evaluates.
fn trait_args(tr: &sabiko_ast::TraitRef) -> impl Iterator<Item = &sabiko_ast::Type> {
    tr.path
        .generic_args
        .iter()
        .flat_map(sabiko_ast::GenericArgs::types)
}

/// The bounds of `generics` and of a `where` clause.
fn bounds_of<'a>(
    generics: &'a [sabiko_ast::GenericParam],
    clause: &'a [sabiko_ast::WherePredicate],
) -> impl Iterator<Item = &'a sabiko_ast::TraitRef> {
    generics
        .iter()
        .flat_map(|g| g.bounds.iter())
        .chain(clause.iter().flat_map(|p| p.bounds.iter()))
}

/// The trait arguments of the bounds of `generics` and of a `where` clause.
fn bound_args<'a>(
    generics: &'a [sabiko_ast::GenericParam],
    clause: &'a [sabiko_ast::WherePredicate],
) -> impl Iterator<Item = &'a sabiko_ast::Type> {
    bounds_of(generics, clause).flat_map(trait_args)
}

/// Every array length written in an item signature (parameter and return types, fields,
/// constant types, the types, trait arguments and bounds of `impl` blocks), in source
/// order, and whether it is the prelude's, checked with the prelude's traits in scope
/// (decision 100).
fn written_lens<'a>(
    file: &'a SourceFile,
    resolve: &ResolveResults,
) -> Vec<(&'a sabiko_ast::Expr, bool)> {
    let mut lens = Vec::new();
    for (index, top) in file.items.iter().enumerate() {
        let members: &[sabiko_ast::Item] = match &top.kind {
            ItemKind::Impl(imp) => &imp.items,
            ItemKind::Trait(t) => &t.items,
            _ => &[],
        };
        let mut types: Vec<&sabiko_ast::Type> = Vec::new();
        for item in std::iter::once(top).chain(members) {
            signature_types(item, &mut types);
        }
        let in_prelude = index >= resolve.prelude_start();
        let found = types.into_iter().flat_map(consts::array_lens);
        lens.extend(found.map(|len| (len, in_prelude)));
    }
    lens
}

/// Evaluates the array lengths `written` in the signatures of `file`. One that fails is
/// missing, and is reported when it is checked against the final signatures. The lengths
/// that depend on themselves are returned beside, if none failed.
///
/// A length may need any other: that of `[i32; <[u8; 2] as Tr>::N]` those in the headers of
/// the blocks of `Tr`. So the signatures are collected with the lengths known so far, the
/// other array types being unknown, and each length left is evaluated against them; one
/// whose evaluation asks about a type still unknown (a block that may match once it is
/// known, a bound, a trait's argument) waits for the next round, and nothing found on the
/// way is kept. It ends when no length waits or a round finds no new one: those left depend
/// on themselves, or on one that failed.
fn signature_lens<'a>(
    file: &SourceFile,
    resolve: &ResolveResults,
    written: &[(&'a sabiko_ast::Expr, bool)],
) -> (collect::ArrayLens, Vec<(&'a sabiko_ast::Expr, bool)>) {
    let queries = consts::ConstQueries::new(file, resolve, true);
    let mut left = written.to_vec();
    while !left.is_empty() {
        let lens = queries.lens();
        let known = lens.count();
        let mut items = collect::collect(
            file,
            resolve,
            &lens,
            CrossChecks::Skip,
            &mut DiagnosticSink::new(),
        );
        items.track_unknowns(file, resolve, &lens);
        queries.set_lens(lens, &items);
        let cx = consts::ConstCx {
            resolve,
            items: &items,
            bodies: &HashMap::default(),
            values: &HashMap::default(),
            queries: Some(&queries),
        };
        left.retain(|&(len, in_prelude)| {
            items.forget_unknown_reads();
            cx.eval_type_len(len, in_prelude, &mut DiagnosticSink::new());
            items.read_unknown()
        });
        if queries.lens().count() == known {
            break;
        }
    }
    if queries.has_failed_lens() {
        left.clear();
    }
    (queries.lens(), left)
}

/// The types written in `item`'s signature, in source order (see [`signature_lens`]).
fn signature_types<'a>(item: &'a sabiko_ast::Item, types: &mut Vec<&'a sabiko_ast::Type>) {
    match &item.kind {
        ItemKind::Fn(f) => {
            types.extend(f.params.iter().map(|p| &p.ty));
            types.extend(f.ret.iter());
            types.extend(bound_args(&f.generics, &f.where_clause));
        }
        ItemKind::Struct(s) => {
            if let sabiko_ast::StructKind::Named(fields) = &s.kind {
                types.extend(fields.iter().map(|f| &f.ty));
            }
        }
        ItemKind::Enum(e) => {
            for v in &e.variants {
                match &v.data {
                    sabiko_ast::VariantData::Unit => {}
                    sabiko_ast::VariantData::Tuple(tys) => types.extend(tys.iter()),
                    sabiko_ast::VariantData::Named(fields) => {
                        types.extend(fields.iter().map(|f| &f.ty));
                    }
                }
            }
        }
        ItemKind::Const(c) => types.push(&c.ty),
        ItemKind::AssocType(a) => types.extend(a.ty.iter()),
        ItemKind::Impl(imp) => {
            types.push(&imp.self_ty);
            types.extend(imp.trait_ref.iter().flat_map(trait_args));
            types.extend(bound_args(&imp.generics, &imp.where_clause));
        }
        ItemKind::Trait(t) => {
            types.extend(t.generics.iter().filter_map(|g| g.default.as_ref()));
            types.extend(t.supertraits.iter().flat_map(trait_args));
        }
        ItemKind::Use(_) => {}
    }
}

/// The definition of a variant of enum `def`; `None` for a variant whose name repeats an
/// earlier one's (reported by the resolver, which defines only the first).
pub(crate) fn variant_def(
    resolve: &ResolveResults,
    def: DefId,
    v: &sabiko_ast::Variant,
) -> Option<DefId> {
    resolve
        .variants(def)
        .iter()
        .copied()
        .find(|&vd| resolve.def(vd).node == v.id)
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use sabiko_resolve::DefKind;
    use sabiko_span::{FileId, SourceMap};

    use super::*;

    /// Checks `src` as a program, with the `core` prelude, whose traits operators use.
    fn run(src: &str) -> (TypeckResults, ResolveResults, Vec<String>) {
        let mut sink = DiagnosticSink::new();
        let mut source_map = SourceMap::new();
        let file = source_map.add("test.sabi", src);
        let options = sabiko_parser::ParseOptions::default();
        let (mut ast, next_id) = sabiko_parser::parse_file_with(file, src, options, &mut sink);
        assert!(!sink.has_errors(), "parse errors: {:?}", sink.diagnostics());
        let start =
            sabiko_parser::prelude::add_core_prelude(&mut ast, next_id, &mut source_map, &mut sink);
        let resolve = sabiko_resolve::resolve_program(&mut ast, start, &mut sink);
        let results = typeck(&ast, &resolve, &mut sink);
        let mut diags = sink.into_vec();
        sabiko_diagnostics::sort(&mut diags);
        let msgs = diags
            .into_iter()
            .map(|d| {
                let label = d
                    .labels
                    .iter()
                    .find(|l| l.primary)
                    .map_or(String::new(), |l| l.message.clone());
                format!("{} {} [{label}]", d.code, d.message)
            })
            .collect();
        (results, resolve, msgs)
    }

    fn local_types(
        results: &TypeckResults,
        resolve: &ResolveResults,
        fn_name: &str,
    ) -> Vec<String> {
        let def = resolve
            .defs_of_kind(DefKind::Fn)
            .find(|d| resolve.def(*d).name == fn_name)
            .unwrap();
        let body = results.body(def);
        let mut locals: Vec<_> = body.local_types.iter().collect();
        locals.sort_by_key(|(l, _)| **l);
        locals
            .into_iter()
            .map(|(l, t)| format!("{}: {}", resolve.local(*l).name, t.display(resolve)))
            .collect()
    }

    #[test]
    fn inference_flows_both_ways() {
        let src = r#"
struct Point { X: i32, Y: f64 }
fn Make(x: i32) -> Point { Point { X: x, Y: 1.5 } }
fn F(p: &mut Point) -> u8 {
    let a = 1;
    let b: u8 = a;
    let c = 2;
    let d = c + 3;
    let e = 1.0;
    let f = p.X;
    let g = -3;
    let h = if b > 1 { 10 } else { return 0 };
    let i = loop { break 7u16; };
    let j = &mut *p;
    let k: &Point = j;
    let l = ();
    let m = Make(f).Y;
    let n = 'c' as u32;
    let o = f as f32;
    let s = "hi";
    let t;
    t = 5;
    p.X = d;
    b
}"#;
        let (r, resolve, msgs) = run(src);
        assert!(msgs.is_empty(), "{msgs:#?}");
        assert_eq!(
            local_types(&r, &resolve, "F"),
            [
                "p: &mut Point",
                "a: u8",
                "b: u8",
                "c: i32",
                "d: i32",
                "e: f64",
                "f: i32",
                "g: i32",
                "h: i32",
                "i: u16",
                "j: &mut Point",
                "k: &Point",
                "l: ()",
                "m: f64",
                "n: u32",
                "o: f32",
                "s: &str",
                "t: i32",
            ]
        );
    }

    #[test]
    fn mismatches_and_operators() {
        let src = r"
struct P { X: i32 }
fn G(a: i32, b: bool) -> i32 { a }
fn F() -> i32 {
    let x: i32 = true;
    let y = 1 + true;
    let z = if true { 1 } else { false };
    let w = G(1);
    let v = G(1, 2);
    let u = -1u8;
    let t = !1.0;
    let s = *3;
    let r = P { X: 1, Z: 2 };
    let q = P { };
    let p = P { X: 1, X: 2 };
    let o = r.Nope;
    let n = x.X;
    let m = x();
    let l = P;
    let k = G;
    let j = 256u8;
    let i: i8 = -129;
    let h = true as f32;
    let g = r as i32;
    let f = 1 == true;
    let e = r == r;
    1 = 2;
    while true { break 1; }
    break;
    continue;
    return;
}";
        let (_, _, msgs) = run(src);
        assert_eq!(
            msgs,
            [
                "E0300 mismatched types [expected `i32`, found `bool`]",
                "E0306 cannot add `bool` to `{integer}` [no implementation for `{integer} + bool`]",
                "E0300 `if` and `else` have incompatible types [expected `{integer}`, found `bool`]",
                "E0304 this function takes 2 arguments but 1 argument was supplied [expected 2 arguments]",
                "E0300 mismatched types [expected `bool`, found `{integer}`]",
                "E0307 cannot apply unary operator `-` to type `u8` [cannot apply unary operator `-`]",
                "E0307 cannot apply unary operator `!` to type `{float}` [cannot apply unary operator `!`]",
                "E0309 type `{integer}` cannot be dereferenced [can't be dereferenced]",
                "E0301 struct `P` has no field named `Z` [`P` does not have this field]",
                "E0302 missing field `X` in initializer of `P` [missing `X`]",
                "E0303 field `X` specified more than once [used more than once]",
                "E0301 no field `Nope` on type `P` [unknown field]",
                "E0301 no field `X` on type `i32` [unknown field]",
                "E0305 expected function, found `i32` [call expression requires function]",
                "E0203 expected value, found struct `P` [not a value]",
                "E0317 function `G` cannot be used as a value yet [function items are only callable]",
                "E0314 literal out of range for `u8` [does not fit in `u8`]",
                "E0314 literal out of range for `i8` [does not fit in `i8`]",
                "E0308 casting `bool` as `f32` is invalid [invalid cast]",
                "E0308 non-primitive cast: `P` as `i32` [invalid cast]",
                "E0300 mismatched types [expected `{integer}`, found `bool`]",
                "E0306 binary operation `==` cannot be applied to type `P` [no implementation for `P == P`]",
                "E0310 invalid left-hand side of assignment [cannot assign to this expression]",
                "E0312 can only break with a value inside `loop` [can only break with a value inside `loop`]",
                "E0311 `break` outside of a loop [cannot `break` outside of a loop]",
                "E0311 `continue` outside of a loop [cannot `continue` outside of a loop]",
                "E0300 mismatched types [expected `i32`, found `()`]",
            ]
        );
    }

    #[test]
    fn blocks_and_divergence() {
        let (_, _, msgs) = run(r"
fn A() -> i32 { 1; }
fn B() -> i32 { if true { 1 } }
fn C() -> i32 { loop { } }
fn D() -> i32 { return 1; }
fn E() -> i32 { let x = loop { break; }; 1 }
fn F() -> i32 { let x: i32 = loop { if true { break 1; } else { break; } }; x }
fn G() { let x; }
fn H() -> bool { let x = if true { return false } else { 1 }; x == 2 }
");
        assert_eq!(
            msgs,
            [
                "E0300 mismatched types [expected `i32`, found `()`]",
                "E0300 `if` may be missing an `else` clause [expected `i32`, found `()`]",
                "E0300 mismatched types [expected `i32`, found `()`]",
                "E0313 type annotations needed [consider giving `x` an explicit type]",
            ]
        );
    }

    #[test]
    fn constants_evaluate() {
        let src = r"
const A: i32 = 10 * 2 + B;
const B: i32 = -(3 as i32);
const C: u8 = 255;
const D: bool = A > 10 && !false;
const E: f64 = 1.5 * 2.0;
const F: i8 = 100 + 100;
const G: u32 = 1 / 0;
const H: i32 = I;
const I: i32 = H;
const J: i64 = (C as i64) << 1;
const K: char = 65u8 as char;
const L: u8 = 300i32 as u8;
const M: i32 = { 1 };
";
        let (r, resolve, msgs) = run(src);
        assert_eq!(
            msgs,
            [
                "E0316 attempt to add with overflow [in this constant]",
                "E0316 attempt to divide by zero [in this constant]",
                "E0316 cycle detected when evaluating constant `H` [cyclic reference]",
                "E0315 blocks cannot be used in constants yet [in this constant]",
            ]
        );
        let value = |name: &str| {
            let def = resolve
                .defs_of_kind(DefKind::Const)
                .find(|d| resolve.def(*d).name == name)
                .unwrap();
            r.const_value(def).cloned()
        };
        assert_eq!(value("A"), Some(ConstValue::Int(17)));
        assert_eq!(value("B"), Some(ConstValue::Int(-3)));
        assert_eq!(value("C"), Some(ConstValue::Uint(255)));
        assert_eq!(value("D"), Some(ConstValue::Bool(true)));
        assert_eq!(value("E"), Some(ConstValue::Float(3.0)));
        assert_eq!(value("F"), None);
        assert_eq!(value("G"), None);
        assert_eq!(value("H"), None);
        assert_eq!(value("I"), None);
        assert_eq!(value("J"), Some(ConstValue::Int(510)));
        assert_eq!(value("K"), Some(ConstValue::Char('A')));
        assert_eq!(value("L"), Some(ConstValue::Uint(44)));
    }

    /// Evaluates `const C<i>: <ty> = <expr>;` for each case and returns the values in a
    /// plain form (`-2`, `1.75`, `'a'`), `None` where evaluation failed, and the messages.
    fn eval_consts(cases: &[(&str, String)]) -> (Vec<Option<String>>, Vec<String>) {
        let mut src = String::new();
        for (i, (ty, expr)) in cases.iter().enumerate() {
            let _ = writeln!(src, "const C{i}: {ty} = {expr};");
        }
        let (r, resolve, msgs) = run(&src);
        let values = (0..cases.len())
            .map(|i| {
                let def = resolve
                    .defs_of_kind(DefKind::Const)
                    .find(|d| resolve.def(*d).name == format!("C{i}"))
                    .unwrap();
                r.const_value(def).map(plain)
            })
            .collect();
        (values, msgs)
    }

    fn plain(v: &ConstValue) -> String {
        match v {
            ConstValue::Int(v) => v.to_string(),
            ConstValue::Uint(v) => v.to_string(),
            ConstValue::Float(v) => format!("{v:?}"),
            ConstValue::Bool(v) => v.to_string(),
            ConstValue::Char(v) => format!("{v:?}"),
            ConstValue::Str(v) => format!("{v:?}"),
            ConstValue::Unit => "()".to_owned(),
            ConstValue::Tuple(vs) => {
                let parts: Vec<String> = vs.iter().map(plain).collect();
                format!("({})", parts.join(", "))
            }
            ConstValue::Array(vs) => {
                let parts: Vec<String> = vs.iter().map(plain).collect();
                format!("[{}]", parts.join(", "))
            }
            ConstValue::Repeat(v, n) => format!("[{}; {n}]", plain(v)),
            ConstValue::Unevaluated(..) => "unevaluated".to_owned(),
        }
    }

    /// Tuple constants and their fields (#50): elements evaluate as constants of their
    /// types, `.N` reads one, a failing element fails the constant.
    #[test]
    fn tuple_constants_evaluate_elementwise() {
        let cases = [
            ("(i32, (bool, u8))", "(1 + 2, (true, 255))".to_owned()),
            ("u8", "C0.1 .1 - 5".to_owned()),
            ("(i32, i32)", "(C0.0 * 2, C1 as i32)".to_owned()),
            ("(i8,)", "(127 + 1,)".to_owned()),
        ];
        let (values, msgs) = eval_consts(&cases);
        assert_eq!(
            values,
            [
                Some("(3, (true, 255))".to_owned()),
                Some("250".to_owned()),
                Some("(6, 250)".to_owned()),
                None,
            ]
        );
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(
            msgs[0].starts_with("E0316 attempt to add with overflow"),
            "{msgs:?}"
        );
    }

    /// Array constants (#45): elements, repeats, indices and lengths, and the errors of an
    /// index out of range and of a failing element, also one that is never read.
    #[test]
    fn array_constants_evaluate_elementwise() {
        let cases = [
            ("[i32; 2]", "[1 + 2, 4]".to_owned()),
            ("[[i32; 2]; 3]", "[C0; 3]".to_owned()),
            ("i32", "C1[2][0] + C0[1]".to_owned()),
            ("usize", "C1.len() + C1[0].len() + [0; 9].len()".to_owned()),
            ("i32", "C0[2]".to_owned()),
            ("[u8; 0]", "[255 + 1; 0]".to_owned()),
            ("u8", "[1, 1 / 0][0]".to_owned()),
        ];
        let (values, msgs) = eval_consts(&cases);
        let expected = [
            Some("[3, 4]"),
            Some("[[3, 4]; 3]"),
            Some("7"),
            Some("14"),
            None,
            None,
            None,
        ];
        assert_eq!(values, expected.map(|v| v.map(str::to_owned)));
        assert_eq!(msgs.len(), 3, "{msgs:?}");
        assert!(
            msgs[0].starts_with("E0316 index out of bounds: the length is 2 but the index is 2"),
            "{msgs:?}"
        );
        assert!(msgs[1].starts_with("E0316 attempt to add with overflow"));
        assert!(msgs[2].starts_with("E0316 attempt to divide by zero"));
    }

    /// The limit on a constant's size (decision 124), at the last array that fits and the
    /// first that does not, and for constants that double at each step: those fail at the
    /// first that is too large and the others stay silent. A repeated element counts once.
    #[test]
    fn large_constants_hit_the_limit() {
        let limit = consts::MAX_CONST_VALUES;
        let literal = |n: usize| (format!("[u8; {n}]"), format!("[{}]", "1, ".repeat(n)));
        let run = |cases: Vec<(String, String)>| {
            let cases: Vec<(&str, String)> =
                cases.iter().map(|(t, e)| (t.as_str(), e.clone())).collect();
            eval_consts(&cases)
        };
        let error = format!("E0315 constants of more than {limit} values are not supported yet");
        // The array itself counts as a value.
        let (values, msgs) = run(vec![literal(limit - 1), literal(limit)]);
        assert!(values[0].is_some() && values[1].is_none());
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].starts_with(&error), "{msgs:?}");

        let mut ty = "u8".to_owned();
        let mut doubling = vec![(ty.clone(), "1".to_owned())];
        for i in 0..40 {
            // The type of a constant of arrays of two is as long as the nesting is deep.
            ty = format!("[{ty}; 2]");
            doubling.push((ty.clone(), format!("[C{i}, C{i}]")));
        }
        let (values, msgs) = run(doubling);
        assert_eq!(values.iter().flatten().count(), 16);
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].starts_with(&error), "{msgs:?}");

        // A repeat holds one value, whatever its count, but takes the bytes of all of them.
        let (values, msgs) = run(vec![
            ("[u8; 134217720]".to_owned(), "[7; 134217720]".to_owned()),
            ("[u8; 134217721]".to_owned(), "[7; 134217721]".to_owned()),
        ]);
        assert_eq!(values, [Some("[7; 134217720]".to_owned()), None]);
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].starts_with("E0315 constants of more than 134217720 bytes"));
    }

    /// `2^127` is a valid `i128` literal only under a negation, which gives `i128::MIN`
    /// (it was evaluated to `i128::MIN + 1` once, by saturating the literal).
    #[test]
    fn negated_minimum_literals_evaluate_exactly() {
        let cases = [
            ("i128", "-170141183460469231731687303715884105728"),
            ("i128", "-(170141183460469231731687303715884105728)"),
            ("i128", "-170141183460469231731687303715884105728i128 + 1"),
            ("i64", "-9223372036854775808"),
        ];
        let input: Vec<_> = cases.iter().map(|(t, e)| (*t, (*e).to_owned())).collect();
        let (values, msgs) = eval_consts(&input);
        assert!(msgs.is_empty(), "{msgs:?}");
        assert_eq!(
            values,
            [
                Some("-170141183460469231731687303715884105728".to_owned()),
                Some("-170141183460469231731687303715884105728".to_owned()),
                Some("-170141183460469231731687303715884105727".to_owned()),
                Some("-9223372036854775808".to_owned()),
            ]
        );
    }

    /// Every operator, operand kind and cast the evaluator implements, at the edges that
    /// matter (sign bits, saturation, truncation, NaN). The expected values are what rustc
    /// computes for the same constants.
    #[test]
    fn constants_evaluate_like_rustc() {
        let cases: &[(&str, &str, &str)] = &[
            ("i32", "5 - 7", "-2"),
            ("u8", "200 + 55", "255"),
            ("u16", "2 + 3", "5"),
            ("u32", "6 * 7", "42"),
            ("u64", "7 / 2", "3"),
            ("u64", "7 % 3", "1"),
            ("i32", "-6 & 13", "8"),
            ("i32", "-6 | 3", "-5"),
            ("i32", "-6 ^ 3", "-7"),
            ("u8", "12 & 10", "8"),
            ("u8", "12 | 10", "14"),
            ("u8", "12 ^ 10", "6"),
            ("bool", "true & false", "false"),
            ("bool", "true && false", "false"),
            ("bool", "false | true", "true"),
            ("bool", "true | true", "true"),
            ("bool", "false || true", "true"),
            ("bool", "true ^ true", "false"),
            ("bool", "true ^ false", "true"),
            ("i8", "1 << 6", "64"),
            ("i8", "1 << 7", "-128"),
            ("i16", "3 << 15", "-32768"),
            ("i32", "1 << 31", "-2147483648"),
            (
                "i128",
                "1 << 127",
                "-170141183460469231731687303715884105728",
            ),
            ("i32", "1 << 3u8", "8"),
            ("i32", "-16 >> 2", "-4"),
            ("i32", "-16 >> 2u64", "-4"),
            ("u8", "3 << 7", "128"),
            ("u32", "256 >> 4", "16"),
            ("u32", "256 >> 4u8", "16"),
            ("i32", "!5", "-6"),
            ("u8", "!5", "250"),
            ("u128", "!0", "340282366920938463463374607431768211455"),
            ("f64", "-2.5", "-2.5"),
            ("f64", "-(1.0 + 0.5)", "-1.5"),
            ("f64", "1.5 + 0.25", "1.75"),
            ("f64", "1.5 - 0.25", "1.25"),
            ("f64", "1.5 * 0.25", "0.375"),
            ("f64", "1.5 / 0.25", "6.0"),
            ("f64", "7.5 % 2.0", "1.5"),
            ("f32", "0.5 + 0.25", "0.75"),
            ("f32", "16777217.0", "16777216.0"),
            ("f32", "16777216.0 + 1.0", "16777216.0"),
            ("f64", "(16777216.0f32 + 1.0) as f64", "16777216.0"),
            ("f32", "-16777217.0", "-16777216.0"),
            ("i8", "200u8 as i8", "-56"),
            ("i16", "-1i64 as i16", "-1"),
            ("i64", "-1i8 as i64", "-1"),
            ("u16", "-1i8 as u16", "65535"),
            ("f32", "-1i32 as f32", "-1.0"),
            ("f32", "4294967295u32 as f32", "4294967296.0"),
            ("f64", "-1i32 as f64", "-1.0"),
            ("f64", "3000000000u32 as f64", "3000000000.0"),
            (
                "f64",
                "340282366920938463463374607431768211455u128 as f64",
                "3.402823669209385e38",
            ),
            (
                "f32",
                "340282366920938463463374607431768211455u128 as f32",
                "inf",
            ),
            ("f32", "0.1 as f32", "0.10000000149011612"),
            ("f64", "0.1f32 as f64", "0.10000000149011612"),
            ("f64", "0.5 as f64", "0.5"),
            ("i8", "300.0 as i8", "127"),
            ("i8", "-300.0 as i8", "-128"),
            ("i8", "2.7 as i8", "2"),
            ("i8", "-2.7 as i8", "-2"),
            ("i32", "(0.0 / 0.0) as i32", "0"),
            ("u8", "300.0 as u8", "255"),
            ("u8", "2.7 as u8", "2"),
            ("u8", "-5.0 as u8", "0"),
            ("u8", "(0.0 / 0.0) as u8", "0"),
        ];
        let input: Vec<_> = cases
            .iter()
            .map(|(t, e, _)| (*t, (*e).to_owned()))
            .collect();
        let (values, msgs) = eval_consts(&input);
        assert!(msgs.is_empty(), "{msgs:#?}");
        for ((ty, expr, expected), got) in cases.iter().zip(values) {
            assert_eq!(got.as_deref(), Some(*expected), "const: {ty} = {expr}");
        }
    }

    /// `==`, `!=`, `<`, `<=`, `>`, `>=` (in that order) on less, equal and greater
    /// operands of every scalar kind; NaN compares unequal to everything. Expected results
    /// are rustc's, which allows no other operands in constants.
    #[test]
    fn constant_comparisons_like_rustc() {
        const OPS: [&str; 6] = ["==", "!=", "<", "<=", ">", ">="];
        let cases: &[(&str, &str, [bool; 6])] = &[
            ("-2", "1", [false, true, true, true, false, false]),
            ("1", "1", [true, false, false, true, false, true]),
            ("1", "-2", [false, true, false, false, true, true]),
            ("1u8", "2u8", [false, true, true, true, false, false]),
            ("2u8", "2u8", [true, false, false, true, false, true]),
            ("3u8", "2u8", [false, true, false, false, true, true]),
            ("false", "true", [false, true, true, true, false, false]),
            ("true", "true", [true, false, false, true, false, true]),
            ("true", "false", [false, true, false, false, true, true]),
            ("'a'", "'b'", [false, true, true, true, false, false]),
            ("'b'", "'b'", [true, false, false, true, false, true]),
            ("'c'", "'b'", [false, true, false, false, true, true]),
            ("0.5", "1.5", [false, true, true, true, false, false]),
            ("1.5", "1.5", [true, false, false, true, false, true]),
            ("2.5", "1.5", [false, true, false, false, true, true]),
            (
                "(0.0 / 0.0)",
                "1.0",
                [false, true, false, false, false, false],
            ),
            (
                "(0.0 / 0.0)",
                "(0.0 / 0.0)",
                [false, true, false, false, false, false],
            ),
        ];
        let input: Vec<_> = cases
            .iter()
            .flat_map(|(a, b, _)| OPS.iter().map(move |op| ("bool", format!("{a} {op} {b}"))))
            .collect();
        let (values, msgs) = eval_consts(&input);
        assert!(msgs.is_empty(), "{msgs:#?}");
        let expected = cases
            .iter()
            .flat_map(|(_, _, r)| r.iter().map(ToString::to_string));
        for (((_, expr), got), expected) in input.iter().zip(values).zip(expected) {
            assert_eq!(
                got.as_deref(),
                Some(expected.as_str()),
                "const: bool = {expr}"
            );
        }
    }

    #[test]
    fn unsigned_overflow_is_reported() {
        let input: Vec<_> = [("u8", "255 + 1"), ("u8", "16 * 16"), ("u8", "254 + 1")]
            .iter()
            .map(|(t, e)| (*t, (*e).to_owned()))
            .collect();
        let (values, msgs) = eval_consts(&input);
        assert_eq!(
            msgs,
            [
                "E0316 attempt to add with overflow [in this constant]",
                "E0316 attempt to multiply with overflow [in this constant]",
            ]
        );
        assert_eq!(values, [None, None, Some("255".to_owned())]);
    }

    #[test]
    fn builtins() {
        let src = r#"
struct S { a: i32 }
fn Ok(s: &str, b: u8, f: f32, c: char) -> i32 {
    Print(1);
    PrintLine(2.5);
    PrintLine("text");
    Print(s);
    PrintLine(b);
    Print(f);
    PrintLine(c);
    PrintLine(true);
    if b > 0 { 1 } else { Panic("negative") }
}
fn Diverges() -> i32 { Panic("x"); }
fn Bad(s: S) {
    PrintLine(s);
    PrintLine(1, 2);
    PrintLine();
    Panic(1);
    Panic("a", "b");
    let x: i32 = PrintLine(1);
    let y;
    PrintLine(y);
    PrintLine(S { a: 1 });
}"#;
        let (r, resolve, msgs) = run(src);
        assert_eq!(
            msgs,
            [
                "E0300 `PrintLine` cannot print a value of type `S` [expected a printable value, found `S`]",
                "E0304 this function takes 1 argument but 2 arguments were supplied [expected 1 argument]",
                "E0304 this function takes 1 argument but 0 arguments were supplied [expected 1 argument]",
                "E0300 mismatched types [expected `&str`, found `{integer}`]",
                "E0304 this function takes 1 argument but 2 arguments were supplied [expected 1 argument]",
                "E0300 mismatched types [expected `i32`, found `()`]",
                // `PrintLine(y)`'s unknown type is not reported in a body tainted by
                // errors, as rustc's ambiguity errors are not.
                "E0300 `PrintLine` cannot print a value of type `S` [expected a printable value, found `S`]",
            ]
        );
        let panic = resolve
            .defs_of_kind(DefKind::Fn)
            .find(|d| resolve.builtin(*d) == Some(sabiko_resolve::Builtin::Panic))
            .unwrap();
        assert_eq!(r.items.fn_sig(panic).output, Ty::Never);
        assert_eq!(r.items.builtin(panic), Some(sabiko_resolve::Builtin::Panic));
        assert!(
            !r.body(resolve.defs_of_kind(DefKind::Fn).next().unwrap())
                .has_errors
        );
    }

    #[test]
    fn signatures() {
        let (_, _, msgs) = run(
            "struct A { b: B }\nstruct B { a: A }\nstruct S { s: str }\nfn F(x: str) {}\nfn G() -> F {}\n",
        );
        assert_eq!(
            msgs,
            [
                "E0206 recursive types `A` and `B` have infinite size [recursive type has infinite size]",
                "E0208 the size for values of type `str` cannot be known at compilation time [doesn't have a size known at compile-time]",
                "E0208 the size for values of type `str` cannot be known at compilation time [doesn't have a size known at compile-time]",
                "E0203 expected type, found function `F` [not a type]",
            ]
        );
    }

    /// Tuple patterns and tuple types inside bodies: default binding modes through `& &mut`,
    /// `()` patterns, a tuple pattern without an initialiser, `_` inside a tuple
    /// annotation, and a diverging element without an expectation.
    #[test]
    fn tuple_patterns_and_annotations() {
        let src = r"
fn F(m: &mut (i32, bool)) {
    let (a, b) = &&mut *m;
    let () = ();
    let (c, d);
    c = 1u8;
    d = true;
    let t: (_, i32) = (2u16, 3);
    let u = (return, 4i64);
}";
        let (r, resolve, msgs) = run(src);
        assert!(msgs.is_empty(), "{msgs:#?}");
        assert_eq!(
            local_types(&r, &resolve, "F"),
            [
                "m: &mut (i32, bool)",
                "a: &i32",
                "b: &bool",
                "c: u8",
                "d: bool",
                "t: (u16, i32)",
                "u: (!, i64)",
            ]
        );
    }

    /// Struct, tuple-variant and struct-variant patterns give their bindings the fields'
    /// types, also around a `..` that stands for several elements.
    #[test]
    fn struct_and_variant_pattern_bindings() {
        let src = r"
struct P { X: i32, Y: bool }
enum E { V(u8, i16, char, u64), W { A: i8, B: () } }
fn F(p: P, e: E, f: E) {
    let P { X: x, Y: y } = p;
    if let E::V(a, .., d) = e {}
    if let E::W { B: b, .. } = f {}
}";
        let (r, resolve, msgs) = run(src);
        assert!(msgs.is_empty(), "{msgs:#?}");
        assert_eq!(
            local_types(&r, &resolve, "F"),
            ["p: P", "e: E", "f: E", "x: i32", "y: bool", "a: u8", "d: u64", "b: ()"]
        );
    }

    /// Each error is reported once: a method call on a receiver whose type is already an
    /// error reports nothing more.
    #[test]
    fn tuple_pattern_and_receiver_errors() {
        let src = r"
struct S { X: i32 }
fn F(s: S) {
    let (a, b) = ();
    let (c, d) = 5;
    let x;
    Print((x, 1i32));
    s.Missing.Foo();
    let e = 1i32;
    let f = e[0];
}";
        let (_, _, msgs) = run(src);
        assert_eq!(
            msgs,
            [
                "E0300 mismatched types [expected `()`, found a tuple with 2 elements]",
                "E0300 mismatched types [expected `{integer}`, found a tuple with 2 elements]",
                // rustc: "`(_, i32)` doesn't implement `std::fmt::Display`".
                "E0300 `Print` cannot print a value of type `(_, i32)` [expected a printable value, found `(_, i32)`]",
                "E0301 no field `Missing` on type `S` [unknown field]",
                "E0336 cannot index into a value of type `i32` [not an array or a slice]",
            ]
        );
    }

    /// The front end and the type checker on `src`, with what they reported.
    fn front_end(src: &str) -> (SourceFile, ResolveResults, TypeckResults, DiagnosticSink) {
        let mut sink = DiagnosticSink::new();
        let mut ast = sabiko_parser::parse_file(FileId(0), src, &mut sink);
        let resolve = sabiko_resolve::resolve(&mut ast, &mut sink);
        let results = typeck(&ast, &resolve, &mut sink);
        (ast, resolve, results, sink)
    }

    /// [`front_end`] on a program without errors.
    pub(crate) fn checked(src: &str) -> (SourceFile, ResolveResults, TypeckResults) {
        let (ast, resolve, results, sink) = front_end(src);
        assert!(!sink.has_errors(), "{:?}", sink.diagnostics());
        (ast, resolve, results)
    }

    /// What [`check_no_unreported_errors`] reports: the first line of each item it
    /// labels, and its first note.
    pub(crate) fn unreported(
        src: &str,
        file: &SourceFile,
        resolve: &ResolveResults,
        results: &TypeckResults,
    ) -> Vec<String> {
        let mut sink = DiagnosticSink::new();
        check_no_unreported_errors(file, resolve, results, &mut sink);
        sink.into_vec()
            .into_iter()
            .map(|d| {
                assert_eq!(d.code, ErrorCode::INTERNAL_ERROR);
                let span = d.labels[0].span;
                let item = src[span.start as usize..span.end as usize]
                    .lines()
                    .next()
                    .unwrap_or_default();
                format!("{item}: {}", d.notes[0])
            })
            .collect()
    }

    /// The type checker's postcondition (decision 94): a type left as an error type in a
    /// body, a constant's value or an enum's explicit discriminant, where no error was
    /// reported, is an internal error at its item, which names the smallest such type.
    #[test]
    fn unreported_error_types_are_internal_errors() {
        let src = "\
enum E { A = 1, B }
const K: i32 = 7;
fn F(a: i32) -> i32 { let b = a; b }
fn G() -> i32 { K }
";
        let (file, resolve, mut results) = checked(src);
        assert!(unreported(src, &file, &resolve, &results).is_empty());
        let named = |kind: DefKind, name: &str| {
            resolve
                .defs_of_kind(kind)
                .find(|d| resolve.def(*d).name == name)
                .unwrap()
        };
        // Both locals of `F` and one of its expressions.
        let body = results.bodies.get_mut(&named(DefKind::Fn, "F")).unwrap();
        for ty in body.local_types.values_mut() {
            *ty = Ty::shared_ref(Ty::Error);
        }
        let expr = body.expr_types.values_mut().next().unwrap();
        *expr = Ty::Tuple(Box::new(vec![Ty::I32, Ty::Error]));
        assert_eq!(
            unreported(src, &file, &resolve, &results),
            ["fn F(a: i32) -> i32 { let b = a; b }: the type is `&{error}`"]
        );
        // The value of `K` and the discriminant of `E::A`.
        let variant = resolve.variants(named(DefKind::Enum, "E"))[0];
        for def in [named(DefKind::Const, "K"), variant] {
            let body = results.bodies.get_mut(&def).unwrap();
            for ty in body.expr_types.values_mut() {
                *ty = Ty::Error;
            }
        }
        assert_eq!(
            unreported(src, &file, &resolve, &results),
            [
                "enum E { A = 1, B }: the type is `{error}`",
                "const K: i32 = 7;: the type is `{error}`",
                "fn F(a: i32) -> i32 { let b = a; b }: the type is `&{error}`",
            ]
        );
    }

    /// A deferred body (decision 98) is held to the same postcondition, and like every
    /// body only where it had no error of its own: one error for a call of a method
    /// that does not exist, whose result has an error type.
    #[test]
    fn deferred_body_with_an_error_reports_it_once() {
        let src = "fn F() { let x = 5.Missing(); }\n";
        let (ast, resolve, results, sink) = front_end(src);
        let codes = |sink: DiagnosticSink| -> Vec<ErrorCode> {
            sink.into_vec().into_iter().map(|d| d.code).collect()
        };
        let reported = codes(sink);
        assert_eq!(reported.len(), 1, "{reported:?}");
        let mut sink = DiagnosticSink::new();
        let body = results.check_deferred_body(&ast.items[0], &resolve, &mut sink);
        assert!(body.local_types.values().any(Ty::references_error));
        assert_eq!(codes(sink), reported);
    }

    /// The pattern passes after type checking mark a body as erroneous when they report
    /// an error in it (a non-exhaustive `match`, a range bound that is a local), so that
    /// no MIR is built for it; a warning does not.
    #[test]
    fn pattern_errors_mark_the_body() {
        let src = r"
enum E { A, B }
fn F(e: E) -> i32 { match e { E::A => 1 } }
fn G(n: i32) -> i32 { let low = 1; match n { low..=5 => 1, _ => 0 } }
fn H(e: E) -> i32 { match e { E::A => 1, E::A => 2, _ => 3 } }
";
        let (r, resolve, msgs) = run(src);
        assert_eq!(
            msgs,
            [
                "E0328 non-exhaustive patterns: `E::B` not covered [pattern `E::B` not covered]",
                "E0315 runtime values cannot be referenced in patterns [references a runtime value]",
                "E0330 unreachable pattern [no value can reach this]",
            ]
        );
        let has_errors = |name: &str| {
            let def = resolve
                .defs_of_kind(DefKind::Fn)
                .find(|d| resolve.def(*d).name == name)
                .unwrap();
            r.body(def).has_errors
        };
        assert!(has_errors("F"));
        assert!(has_errors("G"));
        assert!(!has_errors("H"));
    }
}

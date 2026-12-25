//! The shims of built-in and derived `clone`s (decision 122) and comparisons (decision 131)
//! over tables of types: each passes the MIR validator as built and through the lowering
//! passes, and the borrow checker, which the pipeline does not run on shims; and
//! `Shims::clone_copies` tells a clone that only copies from one that runs some code of the
//! program.

use sabiko_diagnostics::{DiagnosticSink, Format, SourceMap};
use sabiko_mir::shims::{Shims, MAX_ARRAY_ELEMENTS};
use sabiko_mir::{BasicBlock, Body, TerminatorKind};
use sabiko_resolve::{CoreItem, DefKind, LangItem, ResolveResults};
use sabiko_span::Span;
use sabiko_types::TypeckResults;

const TYPES: &str = "\
struct Token { Id: i32 }
impl Clone for Token { fn clone(&self) -> Token { Token { Id: self.Id } } }
impl Drop for Token { fn drop(&mut self) {} }
struct Loud { Id: i32 }
impl Clone for Loud { fn clone(&self) -> Loud { PrintLine(1); Loud { Id: self.Id } } }
impl Copy for Loud {}
#[derive(Clone)] struct Unit;
#[derive(Clone)] enum Empty {}
#[derive(Clone)] struct Moved { A: i32, B: (bool, char) }
#[derive(Copy, Clone)] struct Plain { A: Loud }
#[derive(Clone)] struct ByHand { A: i32 }
impl Copy for ByHand {}
#[derive(Clone)] #[derive(Copy)] struct Later { A: Loud }
#[derive(Copy, Clone)] struct Pair<T, U> { A: T, B: U }
#[derive(Clone)] struct Trio<T> { A: T, B: [T; 3], C: (Token, T, i32) }
#[derive(Clone)] enum Shape<T> { A, B(T, Token, T), C { X: i32, Y: Option<T> } }
#[derive(Clone)] enum Fieldless { A = -1, B = 5 }
#[derive(PartialEq, Eq, PartialOrd, Ord)] struct One;
#[derive(PartialEq, Eq, PartialOrd, Ord)] enum Never {}
#[derive(PartialEq, Eq, PartialOrd, Ord)] enum Lone { A }
#[derive(PartialEq, Eq, PartialOrd, Ord)] enum Tags { A = -1, B = 5 }
#[derive(PartialEq, Eq, PartialOrd, Ord)] struct Named { A: usize, B: (One, char), C: i32 }
#[derive(PartialEq, Eq, PartialOrd, Ord)] struct Gen<T> { A: [T; 2], B: T }
#[derive(PartialEq, Eq, PartialOrd, Ord)] enum Tree<T> { A, B(T, i32), C { X: Named, Y: Option<T> }, D }
";

/// The types of the parameters of `fn F(a0: <types[0]>, ..)` after [`TYPES`], given to
/// `check` one by one with their source text.
fn each_type(
    types: &[&str],
    check: impl Fn(
        &str,
        &sabiko_types::Ty,
        &Shims,
        &sabiko_types::TypeckResults,
        &sabiko_resolve::ResolveResults,
    ),
) {
    let params: Vec<String> = types
        .iter()
        .enumerate()
        .map(|(i, t)| format!("a{i}: {t}"))
        .collect();
    let src = format!("{TYPES}fn F({}) {{}}\n", params.join(", "));
    let mut sm = SourceMap::new();
    let mut sink = DiagnosticSink::new();
    let (ast, resolve) = sabiko_driver::parse_and_resolve("shims.sabi", &src, &mut sm, &mut sink)
        .program
        .expect("the program parses");
    let typeck = sabiko_types::typeck(&ast, &resolve, &mut sink);
    assert!(
        sink.diagnostics().is_empty(),
        "{}",
        sabiko_diagnostics::render(sink.diagnostics(), &sm, Format::HumanPlain)
    );
    let f = resolve
        .defs_of_kind(DefKind::Fn)
        .find(|&d| resolve.def(d).name == "F")
        .expect("`F` is defined");
    let shims = Shims::new(&resolve, &typeck);
    for (text, ty) in types.iter().zip(&typeck.items.fn_sig(f).inputs) {
        check(text, ty, &shims, &typeck, &resolve);
    }
}

/// Checks the shim `body` of the type `text` as the pipeline does a function's, and through
/// the passes after borrow checking.
fn check_shim(text: &str, body: Body, typeck: &TypeckResults, resolve: &ResolveResults) {
    let mut sink = DiagnosticSink::new();
    let mut bodies = vec![body];
    let shown =
        |bodies: &[sabiko_mir::Body]| sabiko_mir::pretty::print_bodies(bodies, resolve, typeck);
    let errors = sabiko_mir::validate::validate_all(&bodies, typeck);
    assert!(errors.is_empty(), "{text}: {errors:#?}\n{}", shown(&bodies));
    // Every block is used, but the scopes of values only copies follow.
    assert!(bodies[0].blocks.iter().all(|b| b.terminator.is_some()));
    assert!(!matches!(
        bodies[0].block(BasicBlock::START).terminator().kind,
        TerminatorKind::Unreachable
    ));
    sabiko_borrowck::check_all(&bodies, resolve, typeck, &mut sink);
    assert!(
        sink.diagnostics().is_empty(),
        "{text}: {:#?}\n{}",
        sink.diagnostics(),
        shown(&bodies)
    );
    let errors = sabiko_mir::lower_for_codegen(&mut bodies, typeck);
    assert!(errors.is_empty(), "{text}: {errors:#?}\n{}", shown(&bodies));
}

#[test]
fn shims_validate_and_borrow_check() {
    let types = [
        "Unit",
        "Empty",
        "Moved",
        "Fieldless",
        "Later",
        "Pair<Loud, Token>",
        "Pair<&Token, (&str, Token)>",
        "Pair<Pair<Token, Token>, Option<&i32>>",
        "Trio<Loud>",
        "Trio<Token>",
        "Trio<&Token>",
        "Shape<Token>",
        "Shape<Loud>",
        "Shape<(&i32, Token)>",
        "Option<Token>",
        "Result<Token, &str>",
        "(Token, i32)",
        "(Token, Token, Loud, Token)",
        "(&i32, Token, (Token, &str))",
        "(Token, i8, i16, i32, i64, u8, u16, u32, u64, f32, f64, bool, char, Token)",
        "[Token; 0]",
        "[Token; 1]",
        "[Token; 4]",
        "[Loud; 32]",
        "[(&i32, Token); 2]",
        "[[Token; 2]; 3]",
        "[Shape<Token>; 2]",
        "[Unit; 3]",
    ];
    each_type(&types, |text, ty, shims, typeck, resolve| {
        let clone = resolve.lang_item(LangItem::Clone).expect("`Clone`");
        let method = resolve.trait_members(clone)[0];
        assert!(!shims.clone_copies(ty), "{text} needs a shim");
        let mut sink = DiagnosticSink::new();
        let body = shims
            .build(method, std::slice::from_ref(ty), Span::dummy(), &mut sink)
            .unwrap_or_else(|| panic!("no shim for {text}"));
        check_shim(text, body, typeck, resolve);
    });
}

#[test]
fn comparison_shims_validate_and_borrow_check() {
    let own = [
        (CoreItem::PartialEq, "eq"),
        (CoreItem::PartialOrd, "partial_cmp"),
        (CoreItem::Ord, "cmp"),
    ];
    let provided = [
        (CoreItem::PartialEq, "ne"),
        (CoreItem::PartialOrd, "lt"),
        (CoreItem::PartialOrd, "le"),
        (CoreItem::PartialOrd, "gt"),
        (CoreItem::PartialOrd, "ge"),
    ];
    let check = |types: &[&str], methods: &[(CoreItem, &str)], shimmed: bool| {
        each_type(types, |text, ty, shims, typeck, resolve| {
            for &(tr, name) in methods {
                let def = resolve.core_item(tr).expect("in the prelude");
                let method = resolve.trait_item(def, name).expect("a method");
                let args = vec![ty.clone(); 1 + typeck.items.trait_param_count(def)];
                assert_eq!(shims.is_shim(method, &args), shimmed, "{name} of {text}");
                let mut sink = DiagnosticSink::new();
                let body = shims.build(method, &args, Span::dummy(), &mut sink);
                assert_eq!(body.is_some(), shimmed, "{name} of {text}");
                if let Some(body) = body {
                    check_shim(&format!("{name} of {text}"), body, typeck, resolve);
                }
            }
        });
    };
    let derived = [
        "One",
        "Lone",
        "Tags",
        "Named",
        "Gen<i32>",
        "Gen<&str>",
        "Gen<Tree<(i32, One)>>",
        "Tree<Tags>",
        "Tree<&Named>",
        "Option<Named>",
        "Result<&i32, Never>",
        "Ordering",
    ];
    check(&derived, &own, true);
    // The trait's provided methods serve a derive.
    check(&derived, &provided, false);
    let tuples = [
        "(i32,)",
        "(i32, char, bool, u128)",
        "(One, i32)",
        "(i32, One)",
        "(&str, One, Tags, &i32, Named)",
        "((), (One, i32), [i32; 3], Option<Tags>)",
        "((One, One), (One, One))",
    ];
    check(&tuples, &own, true);
    check(&tuples, &provided, true);
    let neither = ["i32", "()", "&(One, i32)", "[One; 2]", "&str"];
    check(&neither, &own, false);
    check(&neither, &provided, false);
}

#[test]
fn clones_that_only_copy() {
    let copies = [
        "i32",
        "f64",
        "char",
        "()",
        "&Token",
        "&str",
        "&[Token]",
        "Plain",
        "ByHand",
        "Pair<i32, &Token>",
        "Pair<Plain, Pair<ByHand, ()>>",
        "Option<ByHand>",
        "(i32, (Plain, &str))",
        "[Option<i32>; 1000]",
    ];
    each_type(&copies, |text, ty, shims, _, _| {
        assert!(shims.clone_copies(ty), "{text}");
        // The same answer from the cache.
        assert!(shims.clone_copies(ty), "{text}");
    });
    // `Copy`, but some `clone` in them runs; or not `Copy` at all.
    let run = [
        "Loud",
        "Later",
        "(i32, Loud)",
        "[Loud; 2]",
        "&mut i32",
        "Pair<i32, Loud>",
        "Option<Loud>",
        "Unit",
        "Token",
    ];
    each_type(&run, |text, ty, shims, _, _| {
        assert!(!shims.clone_copies(ty), "{text}");
        assert!(!shims.clone_copies(ty), "{text}");
    });
}

#[test]
fn long_arrays_are_not_supported() {
    let types = [
        format!("[Token; {}]", MAX_ARRAY_ELEMENTS + 1),
        format!("[Unit; {}]", MAX_ARRAY_ELEMENTS * 100),
    ];
    let types: Vec<&str> = types.iter().map(String::as_str).collect();
    each_type(&types, |text, ty, shims, _, resolve| {
        let clone = resolve.lang_item(LangItem::Clone).expect("`Clone`");
        let method = resolve.trait_members(clone)[0];
        assert!(shims.is_shim(method, std::slice::from_ref(ty)));
        let mut sink = DiagnosticSink::new();
        let built = shims.build(method, std::slice::from_ref(ty), Span::dummy(), &mut sink);
        assert!(built.is_none(), "{text}");
        assert_eq!(sink.diagnostics().len(), 1, "{text}");
        assert_eq!(sink.diagnostics()[0].code.to_string(), "E0500");
    });
}

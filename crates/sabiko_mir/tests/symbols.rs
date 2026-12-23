//! The names generated code gives types and function instances (decision 90): an item of
//! the `core` prelude is qualified, `core::Option<i32>`, wherever it appears in a type, so
//! that a type of the program with the same name never gives an instance the same name.
//! Diagnostics and the MIR show the plain names.

use sabiko_diagnostics::{DiagnosticSink, SourceMap};
use sabiko_resolve::DefKind;
use sabiko_types::ty::Ty;

/// The parameter types of `F` in `src` as `show` renders them, then the instance of `Id`
/// at the first of them as `instance` names it.
fn names(
    src: &str,
    show: fn(&Ty, &sabiko_resolve::ResolveResults) -> String,
    instance: fn(
        &sabiko_resolve::ResolveResults,
        &sabiko_types::ItemTypes,
        sabiko_resolve::DefId,
        &[Ty],
    ) -> String,
) -> Vec<String> {
    let mut sm = SourceMap::new();
    let mut sink = DiagnosticSink::new();
    let (ast, resolve) = sabiko_driver::parse_and_resolve("symbols.sabi", src, &mut sm, &mut sink)
        .program
        .expect("the program parses");
    let typeck = sabiko_types::typeck(&ast, &resolve, &mut sink);
    assert!(sink.diagnostics().is_empty(), "{:?}", sink.diagnostics());
    let named = |name: &str| {
        resolve
            .defs_of_kind(DefKind::Fn)
            .find(|d| resolve.def(*d).name == name && !resolve.is_prelude(*d))
            .expect("the function is defined")
    };
    let inputs = &typeck.items.fn_sig(named("F")).inputs;
    let mut out: Vec<String> = inputs.iter().map(|t| show(t, &resolve)).collect();
    out.push(instance(
        &resolve,
        &typeck.items,
        named("Id"),
        std::slice::from_ref(&inputs[0]),
    ));
    out
}

const PRELUDE_TYPES: &str = "\
struct W<T> {
    V: T,
}

fn Id<T>(t: T) -> T {
    t
}

fn F(a: Option<i32>, b: W<Result<bool, &W<u8>>>, c: (Option<()>, [W<i32>; 2]), d: &[Option<u8>]) {}

fn Main() {}
";

const OWN_OPTION: &str = "\
struct Option<T> {
    V: T,
}

fn Id<T>(t: T) -> T {
    t
}

fn F(a: Option<i32>) {}

fn Main() {}
";

#[test]
fn prelude_items_are_qualified_in_symbols() {
    assert_eq!(
        names(PRELUDE_TYPES, Ty::symbol, sabiko_mir::mono::instance_symbol),
        [
            "core::Option<i32>",
            "W<core::Result<bool, &W<u8>>>",
            "(core::Option<()>, [W<i32>; 2])",
            "&[core::Option<u8>]",
            "Id<core::Option<i32>>",
        ]
    );
    assert_eq!(
        names(PRELUDE_TYPES, Ty::display, sabiko_mir::mono::instance_name),
        [
            "Option<i32>",
            "W<Result<bool, &W<u8>>>",
            "(Option<()>, [W<i32>; 2])",
            "&[Option<u8>]",
            "Id<Option<i32>>",
        ]
    );
    // The program's own `Option` keeps its plain name: the two never collide.
    assert_eq!(
        names(OWN_OPTION, Ty::symbol, sabiko_mir::mono::instance_symbol),
        ["Option<i32>", "Id<Option<i32>>"]
    );
}

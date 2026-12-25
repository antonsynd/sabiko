//! The parser's nesting limit, and the pipeline's stack at that limit. Every later stage
//! recurses over the syntax tree, so a program nested exactly `MAX_NESTING` deep must
//! get through all of them, and one level more must be a single E0109 rather than a
//! stack overflow (nightly fuzzing found the overflow with ~1900 nested blocks).

use sabiko_diagnostics::ErrorCode;
use sabiko_driver::{compile_str, Compilation, Emit, Options, OutputKind};
use sabiko_parser::MAX_NESTING;

struct Shape {
    name: &'static str,
    /// Levels the program has besides its `n` repetitions (the `let` initialiser is one).
    base: u32,
    /// Whether the program at the limit is valid, so that it reaches code generation.
    valid: bool,
    program: fn(usize) -> String,
}

/// Each repetition is one level, and `&` in a type or expression counts once (`&&` lexes
/// as one token but counts twice).
const SHAPES: &[Shape] = &[
    Shape {
        name: "parentheses",
        base: 1,
        valid: true,
        program: |n| {
            format!(
                "fn Main() {{ let x = {}0{}; }}",
                "(".repeat(n),
                ")".repeat(n)
            )
        },
    },
    Shape {
        name: "blocks",
        base: 1,
        valid: true,
        program: |n| {
            format!(
                "fn Main() {{ let x = {}0{}; }}",
                "{".repeat(n),
                "}".repeat(n)
            )
        },
    },
    Shape {
        name: "negations",
        base: 1,
        valid: true,
        program: |n| format!("fn Main() {{ let x = {}1; }}", "-".repeat(n)),
    },
    Shape {
        name: "nots",
        base: 1,
        valid: true,
        program: |n| format!("fn Main() {{ let x = {}true; }}", "!".repeat(n)),
    },
    Shape {
        name: "borrows",
        base: 1,
        valid: false,
        program: |n| format!("fn Main() {{ let x = {}1; }}", "&".repeat(n)),
    },
    Shape {
        name: "binary chain",
        base: 1,
        valid: true,
        program: |n| format!("fn Main() {{ let x = 0{}; }}", " + 1".repeat(n)),
    },
    Shape {
        name: "cast chain",
        base: 1,
        valid: true,
        program: |n| format!("fn Main() {{ let x = 0{}; }}", " as i32".repeat(n)),
    },
    Shape {
        name: "calls",
        base: 1,
        valid: true,
        program: |n| {
            format!(
                "fn F(x: i32) -> i32 {{ x }} fn Main() {{ let x = {}0{}; }}",
                "F(".repeat(n),
                ")".repeat(n)
            )
        },
    },
    Shape {
        name: "field chain",
        base: 1,
        valid: false,
        program: |n| {
            format!(
                "struct S {{ A: i32 }} fn Main() {{ let s = S {{ A: 1 }}; let x = s{}; }}",
                ".A".repeat(n)
            )
        },
    },
    Shape {
        name: "`?` chain",
        // The argument of `Some(..)` is one level below it. Invalid past the first `?`
        // (an `i32` is not `Try`): a valid chain needs an `Option` nested as deep, whose
        // type queries make a 254-deep program take minutes in a debug build (#149).
        base: 2,
        valid: false,
        program: |n| {
            format!(
                "fn F(o: Option<i32>) -> Option<i32> {{ Some(o{}) }}",
                "?".repeat(n)
            )
        },
    },
    Shape {
        name: "index chain",
        base: 1,
        valid: false,
        program: |n| format!("fn Main() {{ let x = a{}; }}", "[0]".repeat(n)),
    },
    Shape {
        name: "else if chain",
        // The last `else if`'s condition is one level below it.
        base: 2,
        valid: true,
        program: |n| {
            format!(
                "fn Main() {{ let c = true; let x = if c {{}}{}; }}",
                " else if c {}".repeat(n)
            )
        },
    },
    Shape {
        name: "nested ifs",
        base: 1,
        valid: true,
        program: |n| {
            format!(
                "fn Main() {{ let c = true; let x = {}{}; }}",
                "if c { ".repeat(n),
                "} ".repeat(n)
            )
        },
    },
    Shape {
        name: "nested whiles",
        base: 1,
        valid: true,
        program: |n| {
            format!(
                "fn Main() {{ let c = false; let x = {}{}; }}",
                "while c { ".repeat(n),
                "} ".repeat(n)
            )
        },
    },
    Shape {
        name: "returns",
        base: 1,
        valid: true,
        program: |n| format!("fn Main() {{ let x = {}(); }}", "return ".repeat(n)),
    },
    Shape {
        name: "assignments",
        base: 1,
        valid: false,
        program: |n| {
            format!(
                "fn Main() {{ let mut y = 0; let x = {}0; }}",
                "y = ".repeat(n)
            )
        },
    },
    Shape {
        name: "reference types",
        base: 0,
        valid: false,
        program: |n| format!("fn Main() {{ let x: {}i32; }}", "&".repeat(n)),
    },
];

fn compile(src: &str) -> Compilation {
    let options = Options {
        emit: Emit::Il,
        output_kind: OutputKind::Library,
        ..Options::default()
    };
    compile_str("nesting.sabi", src, options)
}

#[test]
fn programs_at_the_limit_compile() {
    for shape in SHAPES {
        let n = usize::try_from(MAX_NESTING - shape.base).unwrap();
        let src = (shape.program)(n);
        let c = compile(&src);
        let codes: Vec<_> = c.diagnostics.iter().map(|d| d.code).collect();
        assert!(
            !codes.contains(&ErrorCode::NESTING_TOO_DEEP),
            "{}: {n} repetitions are within the limit",
            shape.name
        );
        if shape.valid {
            assert!(
                !c.has_errors() && !c.output.is_empty(),
                "{}: expected IL, got {}",
                shape.name,
                c.render_diagnostics(sabiko_diagnostics::Format::Human)
            );
        }
    }
}

#[test]
fn one_level_past_the_limit_is_one_error() {
    for shape in SHAPES {
        let n = usize::try_from(MAX_NESTING - shape.base + 1).unwrap();
        let c = compile(&(shape.program)(n));
        let codes: Vec<_> = c.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, [ErrorCode::NESTING_TOO_DEEP], "{}", shape.name);
    }
}

/// Far past the limit the parser stops at the limit, so the cost does not grow with the
/// input (the fuzzer's reproducer nested ~1900 blocks).
#[test]
fn deep_nesting_is_one_error() {
    let n = 100_000;
    let src = format!(
        "fn Main() {{ let x = {}0{}; }}",
        "{".repeat(n),
        "}".repeat(n)
    );
    let c = compile(&src);
    let codes: Vec<_> = c.diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(codes, [ErrorCode::NESTING_TOO_DEEP]);
}

/// `links` constants, each needing the next through `link(i)`, before the last ones.
fn chain(links: usize, link: fn(usize, usize) -> String, last: &str, nested: usize) -> String {
    let mut src: String = (0..links).map(|i| link(i, nested)).collect();
    src.push_str(&last.replace('#', &links.to_string()));
    src.push_str("\nfn Main() {}\n");
    src
}

/// A constant that needs a chain of others is evaluated through them on the compiler's
/// stack (decision 124): a chain of the length rustc accepts compiles, and one too long
/// for the stack is E0316, whether it goes through values, lengths or types.
#[test]
fn chains_of_constants_compile_or_are_an_error() {
    let value = |i: usize, n: usize| {
        let (open, close) = ("(".repeat(n), ")".repeat(n));
        format!("const C{i}: usize = {open}C{}{close} + 1;\n", i + 1)
    };
    let count = |i: usize, n: usize| {
        let (open, close) = ("(".repeat(n), ")".repeat(n));
        format!(
            "const C{i}: usize = {open}[0u8; {open}C{}{close}].len(){close};\n",
            i + 1
        )
    };
    let factor = |i: usize, n: usize| {
        let (open, close) = ("1 * (".repeat(n), ")".repeat(n));
        format!(
            "const C{i}: usize = {open}[0u8; C{}].len(){close};\n",
            i + 1
        )
    };
    let factors = |i: usize, n: usize| {
        let by_one = " * 1".repeat(n);
        format!("const C{i}: usize = [0u8; C{}].len(){by_one};\n", i + 1)
    };
    let nested = |i: usize, _: usize| {
        let c = i + 1;
        format!("const C{i}: usize = [0u8; [0u8; [0u8; C{c}].len()].len()].len();\n")
    };
    let ty = |i: usize, _: usize| format!("const C{i}: [u8; C{}.len()] = [0];\n", i + 1);
    let mixed = |i: usize, _: usize| {
        format!(
            "const T{i}: [u8; C{0}] = [0; C{0}];\nconst C{i}: usize = T{i}.len();\n",
            i + 1
        )
    };
    let one = "const C#: usize = 1;";
    let array = "const C#: [u8; 1] = [0];";
    for src in [
        // About as far as rustc's own stack goes.
        chain(120, value, one, 44),
        chain(120, count, one, 22),
        chain(60, factors, one, 100),
        chain(120, factors, one, 44),
        chain(125, ty, array, 0),
        chain(125, mixed, one, 0),
        chain(1300, value, one, 0),
    ] {
        let c = compile(&src);
        let shown = c.render_diagnostics(sabiko_diagnostics::Format::Human);
        assert!(!c.has_errors(), "{shown}");
    }
    for src in [
        chain(500, value, one, 240),
        chain(500, count, one, 120),
        chain(180, factors, one, 240),
        chain(124, factor, one, 110),
        chain(4000, nested, one, 0),
        chain(12_000, value, one, 0),
        chain(12_000, ty, array, 0),
        chain(6_000, mixed, one, 0),
    ] {
        // Once, whatever the rest of the chain is evaluated for.
        let codes = codes(&src);
        assert_eq!(codes, [ErrorCode::CONST_EVAL_FAILED], "{}", &src[..80]);
    }
}

/// Every expression counts towards the depth, whichever way the checker comes to it: a call
/// of a function is no constant, but its arguments are checked, and they take the most
/// stack.
#[test]
fn deep_calls_in_constants_are_an_error() {
    const DEFS: &str = "fn F(x: usize) -> usize { x }\nfn H<T>(x: T) -> T { x }\n\
        struct S { X: usize }\nimpl S { fn A(x: usize) -> usize { x } }\n\
        trait M { fn M(&self, x: usize) -> usize; }\n\
        impl M for usize { fn M(&self, x: usize) -> usize { x } }\n";
    let shapes = [
        ("F(", ")"),
        ("H::<usize>(", ")"),
        ("S::A(", ")"),
        ("1usize.M(", ")"),
        ("F(1 + ", ")"),
        ("Some(", ").unwrap()"),
        ("[1usize, 1][", "]"),
        ("S { X: ", " }.X"),
        ("{ let x = ", "; x }"),
        ("match ", " { x => x }"),
        ("if true { ", " } else { 1 }"),
        ("loop { break ", "; }"),
    ];
    for (open, close) in shapes {
        for (links, n) in [(124, 120), (180, 120), (1500, 4)] {
            let (open, close) = (open.repeat(n), close.repeat(n));
            let mut src = DEFS.to_owned();
            for i in 0..links {
                let c = i + 1;
                let link = format!("const C{i}: usize = {open}[0u8; C{c}].len(){close};\n");
                src.push_str(&link);
            }
            let end = format!("const C{links}: usize = 1;\nfn Main() {{}}\n");
            src.push_str(&end);
            let codes = codes(&src);
            let deep = codes.iter().filter(|&&c| c == ErrorCode::CONST_EVAL_FAILED);
            assert_eq!(deep.count(), 1, "{links} of {n} {open}: {codes:?}");
            assert!(
                codes.iter().all(|&c| c == ErrorCode::CONST_EVAL_FAILED
                    || c == ErrorCode::NON_CONSTANT_EXPRESSION),
                "{open}: {codes:?}"
            );
        }
    }
}

fn codes(src: &str) -> Vec<ErrorCode> {
    compile(src).diagnostics.iter().map(|d| d.code).collect()
}

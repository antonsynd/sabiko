//! The parser must never panic, whatever the input. Three input distributions: arbitrary
//! text, "token soup" assembled from Sabiko's own lexemes, which reaches far deeper into
//! the grammar than random bytes, and chains of field accesses written with and without
//! spaces, where the lexer decides what the parser sees. Accepted programs must also
//! round-trip through the pretty printer, and so must every program of the test corpus.
//! This complements the libFuzzer target in `fuzz/`, which needs nightly.

use std::path::{Path, PathBuf};

use proptest::prelude::*;
use sabiko_diagnostics::DiagnosticSink;
use sabiko_span::FileId;

const LEXEMES: &[&str] = &[
    "fn",
    "let",
    "mut",
    "struct",
    "const",
    "pub",
    "if",
    "else",
    "while",
    "loop",
    "break",
    "continue",
    "return",
    "as",
    "true",
    "false",
    "_",
    "enum",
    "match",
    "impl",
    "self",
    "Self",
    "(",
    ")",
    "{",
    "}",
    "[",
    "]",
    ",",
    ";",
    ":",
    "::",
    ".",
    "..",
    "->",
    "=",
    "==",
    "!=",
    "<",
    "<=",
    ">",
    ">=",
    "+",
    "-",
    "*",
    "/",
    "%",
    "!",
    "&&",
    "||",
    "&",
    "|",
    "^",
    "<<",
    ">>",
    "+=",
    "-=",
    "#",
    "?",
    "'a",
    "'a'",
    "x",
    "Foo",
    "i32",
    "0",
    "1_000u32",
    "0xFF",
    "1.5",
    "2e3",
    "\"s\"",
    "\"unterminated",
    "/* c */",
    "/* open",
    "// line\n",
    "/// doc\n",
    "//! inner\n",
    "\n",
    " ",
];

/// What starts a chain of field accesses: a name, a parenthesised one, and the literals
/// that end in a digit.
const CHAIN_BASES: &[&str] = &["t", "(t)", "x1", "1", "0x1", "1.5", "2e3", "1u8"];

/// What follows a `.` in such a chain: tuple indices (plain, with a leading zero or a
/// trailing underscore, and in the other bases), names a number's suffix or exponent could
/// swallow, and a method call.
const CHAIN_FIELDS: &[&str] = &[
    "0", "1", "12", "01", "0_", "0x1", "0xe", "0b1", "0o7", "A", "e1", "x1", "b1", "f32", "F()",
];

/// The `parse` fuzz target's property: the pretty printer's output for a program that
/// parses without errors parses without errors too, and prints as itself. Returns the
/// diagnostics of `src`.
fn round_trip(src: &str) -> Result<DiagnosticSink, String> {
    let mut sink = DiagnosticSink::new();
    let file = sabiko_parser::parse_file(FileId(0), src, &mut sink);
    if !sink.has_errors() {
        let printed = sabiko_ast::pretty::pretty(&file);
        let mut sink2 = DiagnosticSink::new();
        let reparsed = sabiko_parser::parse_file(FileId(0), &printed, &mut sink2);
        if sink2.has_errors() {
            return Err(format!(
                "pretty output failed to parse:\n{printed}\n{:#?}",
                sink2.diagnostics()
            ));
        }
        if sabiko_ast::pretty::pretty(&reparsed) != printed {
            return Err(format!("pretty is not a fixpoint:\n{printed}"));
        }
    }
    Ok(sink)
}

/// Checks the round trip and that every diagnostic points into the file; returns the
/// diagnostics of `src`.
fn check(src: &str) -> DiagnosticSink {
    let sink = round_trip(src).unwrap_or_else(|failure| panic!("{failure}\nsource:\n{src}"));
    for d in sink.diagnostics() {
        for l in &d.labels {
            assert!(
                l.span.end as usize <= src.len(),
                "label span out of range: {d:?}"
            );
        }
    }
    sink
}

fn collect_sabi(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_sabi(&path, out);
        } else if path.extension().is_some_and(|e| e == "sabi") {
            out.push(path);
        }
    }
}

/// Every `.sabi` the fuzz targets are seeded with (`scripts/fuzz.sh`: `tests/`, `examples/`
/// and `crates/*/tests/fixtures`) round-trips, so the `parse` target starts from a corpus
/// that holds its property, and a reproducer added to the corpus stays fixed.
#[test]
fn corpus_round_trips() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    collect_sabi(&root.join("tests"), &mut files);
    collect_sabi(&root.join("examples"), &mut files);
    for entry in std::fs::read_dir(root.join("crates")).unwrap().flatten() {
        collect_sabi(&entry.path().join("tests/fixtures"), &mut files);
    }
    files.sort();
    assert!(
        !files.is_empty(),
        "no .sabi files found under {}",
        root.display()
    );
    let failures: Vec<String> = files
        .iter()
        .filter_map(|path| {
            // As the target does, skip a seed that is not UTF-8: it never reaches the parser.
            let src = String::from_utf8(std::fs::read(path).unwrap()).ok()?;
            round_trip(&src)
                .err()
                .map(|failure| format!("{}: {failure}", path.display()))
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{} corpus file(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    #[test]
    fn arbitrary_text_never_panics(src in ".*") {
        check(&src);
    }

    #[test]
    fn token_soup_never_panics(parts in prop::collection::vec(prop::sample::select(LEXEMES), 0..40)) {
        let src = parts.join(" ");
        check(&src);
    }

    /// A number directly before `.` and a digit lexes as one float literal, so whether a
    /// chain such as `t.0 .0x1` parses, and as what, depends on its spaces; the printer has
    /// to keep the ones that matter (nightly fuzz, #237). With a space before every `.`
    /// each chain parses; with only some of them, those that parse round-trip.
    #[test]
    fn field_chains_round_trip(
        base in prop::sample::select(CHAIN_BASES),
        links in prop::collection::vec((any::<bool>(), prop::sample::select(CHAIN_FIELDS)), 1..6),
    ) {
        let chain = |all_spaced: bool| {
            let mut chain = base.to_owned();
            for (spaced, field) in &links {
                if all_spaced || *spaced {
                    chain.push(' ');
                }
                chain.push('.');
                chain.push_str(field);
            }
            format!("fn F() {{ {chain}; }}")
        };
        let spaced = chain(true);
        let sink = check(&spaced);
        prop_assert!(!sink.has_errors(), "{spaced}: {:#?}", sink.diagnostics());
        check(&chain(false));
    }
}

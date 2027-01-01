//! Differential run-pass tests: every `tests/differential/run/**/*.sabi` is built as an
//! executable by both `rustc` and `sabikoc`, and the two programs must print the same
//! stdout and exit with the same code (Rust panics and Sabiko panics both exit with 101).
//! Sabiko programs are compiled in debug mode, like rustc's default, so overflow panics
//! must agree too: when both exit with 101 the panic reports must match, message and
//! location (`thread 'main' panicked at FILE:LINE:COL:` with the file names normalised to
//! each compiler's own input; for a panic located in the library, as an overflow in `pow` is,
//! both locations must be in the compiler's own library and the messages match), and
//! after a clean exit neither may have written to stderr.
//! A panic in a destructor during unwinding aborts both (exit 134 on every platform, see
//! `common::exit_code`); the first panic's report must match then too.
//! The prelude goes after the program, so that line numbers agree.
//! A `//@ release` line builds both in release mode instead (`sabikoc --release`, rustc
//! with `-C overflow-checks=off`): wrapping arithmetic, with division and shift checks
//! intact. See `tests/differential/README.md`.

mod common;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use common::Toolchain;

/// The builtins and an entry point calling `Main`, for `rustc`: the lints become `-A`
/// flags and the items are appended to the program (`common::prelude_parts`). `Panic` is
/// `#[track_caller]`, so its panics report the call site, as Sabiko's do.
const RUSTC_PRELUDE: &str = "#![allow(nonstandard_style, unused, dead_code)]
fn Print<T: std::fmt::Display>(x: T) { print!(\"{x}\") }
fn PrintLine<T: std::fmt::Display>(x: T) { println!(\"{x}\") }
#[track_caller]
fn Panic(msg: &str) -> ! { panic!(\"{msg}\") }
mod SabikoStd { pub use std::cmp::Ordering; pub use std::ops::{Add, BitAnd, BitOr, BitXor, Div, Mul, Neg, Not, Rem, Shl, Shr, Sub}; } use SabikoStd::*;
fn main() { Main() }
";

/// Whether the program asks for a release build (`//@ release`); any other `//@` directive
/// is an error.
fn release_directive(src: &str) -> bool {
    let mut release = false;
    for line in src.lines() {
        if let Some(rest) = line.trim().strip_prefix("//@") {
            assert_eq!(rest.trim(), "release", "unknown directive `{line}`");
            release = true;
        }
    }
    release
}

fn run_one(tc: &Toolchain, rustc: &Path, root: &Path, path: &Path) -> Result<String, String> {
    let rel = path.strip_prefix(root).unwrap().display().to_string();
    let src = std::fs::read_to_string(path).unwrap();
    let release = release_directive(&src);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("differential-run")
        .join(rel.trim_end_matches(".sabi"));
    std::fs::create_dir_all(&dir).unwrap();
    let rust = common::run_rust_with(rustc, RUSTC_PRELUDE, &src, &dir, release)?;
    let sabi = common::run_sabiko_with(tc, path, &dir, release)?;
    let summary = common::compare_runs(&rust, &sabi)?;
    Ok(if release {
        format!("{summary}, release")
    } else {
        summary
    })
}

#[test]
fn differential_run() {
    let Some(tc) = common::toolchain_or_skip("differential-run") else {
        return;
    };
    let Some(rustc) = common::rustc_or_skip("differential-run") else {
        return;
    };
    let root = common::repo_root().join("tests/differential/run");
    let mut files: Vec<PathBuf> = Vec::new();
    common::collect_sabi(&root, &mut files);
    assert!(!files.is_empty(), "no programs under {}", root.display());
    let results = common::parallel_map(&files, |path| run_one(&tc, &rustc, &root, path));
    let mut report = String::new();
    let mut failed = 0;
    for (path, result) in files.iter().zip(results) {
        let rel = path.strip_prefix(&root).unwrap().display().to_string();
        match result {
            Ok(summary) => eprintln!("differential-run {rel}: agree ({summary})"),
            Err(e) => {
                failed += 1;
                let _ = writeln!(report, "\n=== {rel}\n{e}");
            }
        }
    }
    assert!(
        failed == 0,
        "{failed} of {} programs disagree:{report}",
        files.len()
    );
}

/// The panic comparison itself: rustc's report (with its thread id and the absolute path
/// of `prog.rs`) agrees with Sabiko's only for the same message, line and column, each
/// naming its own source file; the prelude moves out of the program's way.
#[test]
fn panic_reports_are_compared_exactly() {
    let run = |stderr: &str, source: &str| common::Run {
        stdout: String::new(),
        stderr: stderr.to_owned(),
        code: 101,
        source: source.to_owned(),
    };
    let rust = run(
        "\nthread 'main' (4242) panicked at /tmp/x/prog.rs:4:35:\nattempt to add with overflow\n\
         note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace\n",
        "prog.rs",
    );
    let sabiko = |location: &str, message: &str| {
        run(
            &format!("thread 'main' panicked at {location}:\n{message}\n"),
            "add.sabi",
        )
    };
    let ok = sabiko("C:\\corpus\\add.sabi:4:35", "attempt to add with overflow");
    assert_eq!(common::compare_panics(&rust, &ok), Ok(()));
    for (location, message, why) in [
        ("/c/add.sabi:4:36", "attempt to add with overflow", "column"),
        ("/c/add.sabi:5:35", "attempt to add with overflow", "line"),
        ("/c/other.sabi:4:35", "attempt to add with overflow", "file"),
        (
            "/c/add.sabi:4:35",
            "attempt to perform arithmetic with overflow",
            "message",
        ),
    ] {
        assert!(
            common::compare_panics(&rust, &sabiko(location, message)).is_err(),
            "a different {why} must not agree"
        );
    }
    let unlocated = run(
        "thread 'main' panicked:\nattempt to add with overflow\n",
        "add.sabi",
    );
    assert!(common::compare_panics(&rust, &unlocated).is_err());

    // A panic in a library function: each compiler names its own library's source, so
    // only the messages are compared, and a location in the program does not agree with
    // one in the library, either way round.
    let in_core = run(
        "\nthread 'main' (7) panicked at /rustc/58cf8f9c35b355199727627d07ae34a4e2846d67/library/core/src/num/mod.rs:429:5:\n\
         attempt to exponentiate with overflow\n",
        "prog.rs",
    );
    let in_prelude = sabiko(
        "library/core/num.sabi:75:20",
        "attempt to exponentiate with overflow",
    );
    assert_eq!(common::compare_panics(&in_core, &in_prelude), Ok(()));
    let other_message = sabiko(
        "library/core/num.sabi:75:20",
        "attempt to add with overflow",
    );
    assert!(common::compare_panics(&in_core, &other_message).is_err());
    let in_program = sabiko("/c/add.sabi:429:5", "attempt to exponentiate with overflow");
    assert!(common::compare_panics(&in_core, &in_program).is_err());
    let rust_in_program = run(
        "\nthread 'main' (7) panicked at /tmp/x/prog.rs:75:20:\nattempt to exponentiate with overflow\n",
        "prog.rs",
    );
    assert!(common::compare_panics(&rust_in_program, &in_prelude).is_err());

    let (lints, items) = common::prelude_parts(RUSTC_PRELUDE);
    assert_eq!(lints, ["nonstandard_style", "unused", "dead_code"]);
    assert!(items.contains("#[track_caller]\nfn Panic") && !items.contains("#!["));
}

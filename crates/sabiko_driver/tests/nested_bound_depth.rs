//! The depth at which the error for an unsatisfied bound looks for the nested bound that
//! fails (`FnCtxt::unsatisfied_nested`): one confirmation below the bound, as the solver
//! judged it, so a chain that reaches rustc's recursion limit (128) from there is an
//! overflow and a shorter one names the bound at its end.
//!
//! The solver answers a bound it proved or refuted itself the same at every depth it was
//! asked from, so only a block it never looked into can tell: a `Clone` block for a struct
//! that also derives `Clone` (E0215, rustc's E0119). The derive answers `W<S>: Clone` (no:
//! `S` is not `Clone`), and the error then follows the one block whose header matches,
//! `impl<T: LN<i32>> Clone for W<T>`, into the chain `impl<T, U: L{i-1}<T>> Li<T> for U`
//! down to `L0`, which `S` does not implement. rustc 1.99 gives E0119 and E0277 for `N` up
//! to 126, and E0119 and E0275 from 127 (the chain's last bound is then 128 below the
//! call's).

use std::fmt::Write as _;

use sabiko_diagnostics::ErrorCode;
use sabiko_driver::{compile_str, Options};

/// The chain of depth `n` below a `Clone` block that conflicts with a derive.
fn conflicting_clone_chain(n: usize) -> String {
    let mut src = String::from(
        "#[derive(Clone)]\nstruct W<T> {\n    V: T,\n}\n\nstruct S;\n\ntrait L0<T> {}\n",
    );
    for i in 1..=n {
        let _ = write!(
            src,
            "\ntrait L{i}<T> {{}}\n\nimpl<T, U: L{}<T>> L{i}<T> for U {{}}\n",
            i - 1
        );
    }
    let _ = write!(
        src,
        "\nimpl<T: L{n}<i32>> Clone for W<T> {{\n    fn clone(&self) -> Self {{\n        loop {{}}\n    }}\n}}\n\nfn NeedClone<T: Clone>(x: &T) {{}}\n\nfn F(w: &W<S>) {{\n    NeedClone(w);\n}}\n\nfn Main() {{}}\n"
    );
    src
}

fn codes(src: &str) -> Vec<ErrorCode> {
    let c = compile_str("chain.sabi", src, Options::default());
    c.diagnostics.iter().map(|d| d.code).collect()
}

#[test]
fn a_nested_bound_is_judged_one_confirmation_below_its_block() {
    for n in [1, 64, 126] {
        assert_eq!(
            codes(&conflicting_clone_chain(n)),
            [ErrorCode::CONFLICTING_IMPLS, ErrorCode::UNSATISFIED_BOUND],
            "depth {n}: `S: L0<i32>` is not satisfied"
        );
    }
    assert_eq!(
        codes(&conflicting_clone_chain(127)),
        [ErrorCode::CONFLICTING_IMPLS, ErrorCode::OVERFLOW_EVALUATING],
        "depth 127: the chain's last bound is at the recursion limit"
    );
}

/// The error names the bound at the end of the chain, required for the block above it.
#[test]
fn the_error_names_the_innermost_bound() {
    let c = compile_str(
        "chain.sabi",
        &conflicting_clone_chain(3),
        Options::default(),
    );
    let unsatisfied: Vec<&str> = c
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::UNSATISFIED_BOUND)
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(
        unsatisfied,
        ["the trait bound `S: L0<i32>` is not satisfied"]
    );
}

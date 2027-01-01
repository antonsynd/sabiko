//! Trait selection stays cheap in long bodies, and terminates (decision 105). Selection
//! runs before and after every call's arguments, as rustc's does, and an obligation left
//! ambiguous until the end of the body (`i64: From<{integer}>`, waiting for the literal's
//! fallback) was once probed against every `From` block at each of those points: 1000
//! lines of `s = s + P(1);` took 56 s to type-check (debug), against 0.3 s before
//! selection ran there. An obligation is now tried again only when a variable of it
//! changes (rustc's `stalled_on`). A `Clone` obligation on a generic struct with a single
//! `impl` block then looped forever, its block's fresh parameter waking it at every
//! attempt. The bound is generous, for slow runners; the quadratic version is two orders
//! of magnitude over it, and a type check that does not end fails at the bound instead
//! of hanging the test run.

use std::fmt::Write as _;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use sabiko_driver::{compile_str, Options, Stage};

const BOUND: Duration = Duration::from_secs(20);

/// Type-checks `src`, which must compile, within [`BOUND`].
fn type_check_within_bound(what: &str, src: String) {
    compile_within_bound(what, src, Stage::Typeck, &[]);
}

/// Compiles `src` up to `stop_after` on a thread of its own: fails when the codes it
/// reports are not `expected` or it takes longer than [`BOUND`] (a loop is left running,
/// detached). A panic in the compiler is passed on as it is.
fn compile_within_bound(what: &str, src: String, stop_after: Stage, expected: &[&str]) {
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let options = Options {
            stop_after,
            ..Options::default()
        };
        let start = Instant::now();
        let c = compile_str("scaling.sabi", &src, options);
        let codes: Vec<String> = c.diagnostics.iter().map(|d| d.code.to_string()).collect();
        let _ = tx.send((codes, start.elapsed()));
    });
    let (codes, elapsed) = match rx.recv_timeout(BOUND) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => panic!("{what} did not compile within {BOUND:?}"),
        // The worker ended without sending: it panicked.
        Err(RecvTimeoutError::Disconnected) => match worker.join() {
            Err(payload) => std::panic::resume_unwind(payload),
            Ok(()) => panic!("{what}: the compiler ended without a result"),
        },
    };
    assert_eq!(codes, expected, "{what}");
    assert!(elapsed < BOUND, "{what} took {elapsed:?} to compile");
}

/// Type-checks a `Main` of `n` copies of `line` after `items` within the bound.
fn check(items: &str, line: &str, n: usize) {
    let mut src = String::from(items);
    src.push_str("fn Main() {\n    let mut s: i64 = 0;\n");
    for _ in 0..n {
        writeln!(src, "    {line}").unwrap();
    }
    src.push_str("    PrintLine(s);\n}\n");
    type_check_within_bound(&format!("{n} lines of `{line}`"), src);
}

#[test]
fn literal_arguments_through_a_blanket_block() {
    check(
        "fn P<T: Into<i64>>(t: T) -> i64 { t.into() }\n",
        "s = s + P(1);",
        2000,
    );
}

#[test]
fn literal_conversions_through_a_path() {
    check(
        "fn Id<T>(x: T) -> T { x }\n",
        "let a = 1; let b: i64 = Id(i64::from(a)); s = s + b;",
        1000,
    );
}

/// Each comparison operator is an obligation (decision 135): of a type of the program, of
/// references to literals, waiting for their fallback, and of an operand nothing decides
/// before the end.
#[test]
fn comparison_operators() {
    let items = "#[derive(Copy, Clone, PartialEq, PartialOrd)]
struct P<T> { X: T, Y: (i32, [u8; 4]) }
fn Mk<T>() -> T { loop {} }
";
    for line in [
        "let p = P { X: 1, Y: (2, [3; 4]) }; if p == p && p < p { s = s + 1; }",
        "let n = 1; if &n == &1 && [n] <= [2] { s = s + 1; }",
        "let mut o = Mk(); if o == s && Some(o) != None { s = s + 1; } o = 1i64;",
    ] {
        check(items, line, 1000);
    }
}

/// So is each arithmetic operator, with its `Output` (decision 136): of a type of the
/// program, of references to literals, and of an operand nothing decides before the end.
#[test]
fn arithmetic_operators() {
    let items = "#[derive(Copy, Clone)]
struct P<T> { X: T }
impl<T: Add> Add for P<T> { type Output = P<T::Output>; fn add(self, o: P<T>) -> P<T::Output> { P { X: self.X + o.X } } }
impl<T> Mul<i64> for P<T> { type Output = i64; fn mul(self, o: i64) -> i64 { o } }
impl<T: AddAssign> AddAssign for P<T> { fn add_assign(&mut self, o: P<T>) { self.X += o.X; } }
fn Mk<T>() -> T { loop {} }
";
    for line in [
        "let p = P { X: 1 }; s = s + (p + p + p) * s;",
        "let n = 1; let m = &n * &2 + 3; s = s + &((-&m - &1) as i64);",
        "let mut o = Mk(); s = s + o; let q = 1 + o; o = 1i64;",
        "let mut p = P { X: 1 }; p += p; s += &1; s -= p * 2;",
        "let mut n = 1; n += &2; let mut o = Mk(); s += o; o = 1i64;",
    ] {
        check(items, line, 1000);
    }
}

/// `Clone` and `Copy` on a struct with one `impl` block, its argument a literal's or an
/// unknown variable: selection unifies the block's header without confirming it.
#[test]
fn clone_and_copy_with_a_single_block_terminate() {
    let items = "struct W<T> { X: T }
impl<T: Clone> Clone for W<T> { fn clone(&self) -> W<T> { W { X: self.X.clone() } } }
struct C<T> { X: T }
impl<T: Copy> Clone for C<T> { fn clone(&self) -> C<T> { C { X: self.X } } }
impl<T: Copy> Copy for C<T> {}
struct P<A, B> { X: A, Y: B }
impl<A: Clone, B: Clone> Clone for P<A, B> {
    fn clone(&self) -> P<A, B> { P { X: self.X.clone(), Y: self.Y.clone() } }
}
fn Need<T: Clone>(t: T) -> T { t }
fn NeedC<T: Copy>(t: T) -> T { t }
fn Default<T>() -> T { loop {} }
";
    let bodies = [
        "let w = W { X: 5 }; let q = w.clone(); PrintLine(q.X);",
        "let w = W { X: 5 }; let q = Clone::clone(&w); PrintLine(q.X);",
        "let q = Need(W { X: 5 }); PrintLine(q.X);",
        "let c = NeedC(C { X: 5 }); PrintLine(c.X);",
        "let w = W { X: 2.5 }; let q = w.clone(); PrintLine(q.X);",
        "let q = Need(P { X: 5, Y: 2.0 }); PrintLine(q.X);",
        "let o = W { X: Default() }; let q = Need(o); let p: W<i32> = q; PrintLine(p.X);",
    ];
    for body in bodies {
        type_check_within_bound(body, format!("{items}fn Main() {{ {body} }}\n"));
    }
}

/// Blocks that ask for two traits of their parameter reach a nested type's goals along a
/// number of paths that doubles at every level: selection, the solver and the borrow
/// checker's relations prove each once (decision 121). At 20 levels each took minutes.
#[test]
fn bounds_on_two_traits_at_every_level_terminate() {
    const LEVELS: usize = 40;
    let items = "struct W<T> { V: T }
trait A {}
trait B {}
impl A for i64 {}
impl B for i64 {}
impl<T: A + B> A for W<T> {}
impl<T: A + B> B for W<T> {}
struct K<T> { V: T }
impl<T: Copy + Clone> Clone for K<T> { fn clone(&self) -> K<T> { loop {} } }
impl<T: Copy + Clone> Copy for K<T> {}
fn NeedA<T: A>(t: T) {}
fn NeedCopy<T: Copy>(t: T) {}
";
    let nest = |name: &str, inner: &str| {
        format!(
            "{}{inner}{}",
            format!("{name} {{ V: ").repeat(LEVELS),
            " }".repeat(LEVELS)
        )
    };
    let cases: [(String, &[&str]); 5] = [
        (format!("NeedA({});", nest("W", "1")), &[]),
        (format!("NeedA({});", nest("W", "1i64")), &[]),
        (format!("NeedCopy({});", nest("K", "1")), &[]),
        (format!("let a = [{}; 2];", nest("K", "1")), &[]),
        // One error per trait the innermost type lacks.
        (
            format!("NeedA({});", nest("W", "true")),
            &["E0341", "E0341"],
        ),
    ];
    for (body, expected) in cases {
        let src = format!("{items}fn Main() {{ {body} }}\n");
        compile_within_bound(&body, src, Stage::Full, expected);
    }
}

/// Blocks whose bound doubles the trait's argument at every level (#286): the solver stores
/// each distinct type once, so a proof that ends does, and one that does not reaches the
/// recursion limit. As trees the arguments below have 2^100 nodes and more.
#[test]
fn bounds_that_double_their_argument_terminate() {
    let items = "struct S;
struct V<T> { X: T }
trait Lp<T> {}
impl<T> Lp<T> for S {}
impl<T, U: Lp<(T, T)>> Lp<T> for V<U> {}
struct Fails<T> { X: T }
trait No<T> {}
impl<T, U: No<(T, T)>> No<T> for Fails<U> {}
trait G<U> { fn Go(&self) -> U; }
impl<T: No<u8>> G<u8> for T { fn Go(&self) -> u8 { 1 } }
impl<T> G<i64> for Fails<T> { fn Go(&self) -> i64 { 2 } }
fn NeedLp<T: Lp<u8>>(t: &T) {}
fn NeedLpOf<T: Lp<U>, U>(t: &T, u: U) {}
fn NeedNo<T: No<U>, U>(t: &T, u: U) {}
trait De<T, R> {}
impl<T> De<T, i64> for S {}
impl<T, R, U: De<(T, T), R>> De<T, R> for V<U> {}
fn Decide<T: De<U, R>, U, R>(t: &T, u: U) -> Option<R> { None }
fn Unwrap<T>(t: Option<T>) -> T { loop {} }
fn First<T: Lp<U>, U, W>(t: &T, p: (U, W)) -> U { p.0 }
";
    let nest = |name: &str, levels: usize| {
        format!(
            "{}S{}",
            format!("{name} {{ X: ").repeat(levels),
            " }".repeat(levels)
        )
    };
    let cases: [(String, &[&str]); 8] = [
        (format!("NeedLp(&{});", nest("V", 100)), &[]),
        (format!("NeedLpOf(&{}, 1);", nest("V", 100)), &[]),
        (
            format!("let n = 1; NeedLpOf(&{}, &n);", nest("V", 100)),
            &[],
        ),
        (format!("NeedNo(&{}, 1);", nest("Fails", 100)), &["E0341"]),
        (format!("NeedLp(&{});", nest("V", 130)), &["E0353"]),
        // The block that doubles it is no candidate, so the other decides the result.
        (format!("PrintLine({}.Go());", nest("Fails", 100)), &[]),
        // The end of the proof decides `R`.
        (
            format!("PrintLine(Unwrap(Decide(&{}, 1)) + 1);", nest("V", 100)),
            &[],
        ),
        // Nothing relates `b` to the result, whatever is around it.
        (
            format!(
                "let a = 1; let kept; {{ let b = 2; kept = First(&{}, (&a, &b)); }} PrintLine(*kept);",
                nest("V", 100)
            ),
            &[],
        ),
    ];
    for (body, expected) in cases {
        let src = format!("{items}fn Main() {{ {body} }}\n");
        compile_within_bound(&body, src, Stage::Full, expected);
    }
    // Each bound that fails asks for others at the type of a trait reference that fails too.
    let unproved = "trait A<P> { type Y; }
trait B { type X; }
trait K<P> {}
impl<T: K<i32>> B for T { type X = T; }
impl<T: K<i64> + K<Q::X> + A<(Q, Q)>, Q: B + A<i64>> K<Q> for T {}
fn F<T: K<u8>>(t: T) {}
fn Main() { F(5i64); }
";
    compile_within_bound(
        "bounds at types that nothing proves",
        unproved.to_string(),
        Stage::Full,
        &["E0341"; 10],
    );
    // The proof never ends: reported at both bounds, not at the call.
    let endless = "trait Lp<T> {}
impl<T, U: Lp<(T, T)>> Lp<T> for U {}
struct S;
fn Need<T: Lp<u8>>(t: T) {}
fn Main() { Need(S); }
";
    compile_within_bound(
        "a block for every type",
        endless.to_string(),
        Stage::Full,
        &["E0353", "E0353"],
    );
}

/// Blocks with two bounds that each lead on, for which rustc needs time and memory that
/// double at every level: a proof that fails at the end of every path, and the confirmation of
/// one that never ends as an associated type stays open. The errors of the first are those of
/// the bounds looked at before the limit.
#[test]
fn bounds_that_lead_on_twice_terminate() {
    let failing = format!(
        "struct S;
struct V<T> {{ X: T }}
trait K<P> {{}}
impl<T, U: K<(T, u8)> + K<(u8, T)>> K<T> for V<U> {{}}
fn F<T: K<u8>>(t: &T) {{}}
fn Main() {{ F(&{}S{}); }}
",
        "V { X: ".repeat(60),
        " }".repeat(60)
    );
    compile_within_bound("two failing bounds", failing, Stage::Full, &["E0341"; 100]);
    let open = "trait A { type X; }
trait B { type Y; }
trait K<P> {}
impl<T: K<Q::Y> + B + K<Q::X>, Q: A + B + K<i64>> K<Q> for T {}
fn F<T: A + K<T::X>>(t: T) {}
fn Main() { F(4i32); }
";
    compile_within_bound(
        "an associated type that stays open",
        open.to_string(),
        Stage::Full,
        &["E0341", "E0341"],
    );
}

/// Several blocks may match while an operand is open, and their bounds name an associated
/// type of it (the shape of the operators, #117): the choice for an open trait reference is
/// made once, not several times per block at every level (4^n, 55 s at ten levels).
#[test]
fn associated_types_of_open_operands_are_decided_once() {
    let src = operators(
        "impl<R, T: Add<R> + Is<T::O>> Add<W<R>> for W<T> \
         { type O = W<T::O>; fn Plus(self, r: W<R>) -> Option<Self::O> { None } }
impl<R, T: Is<T::O> + Add<R>> Add<(R, R)> for W<T> \
         { type O = W<T::O>; fn Plus(self, r: (R, R)) -> Option<Self::O> { None } }",
        40,
    );
    compile_within_bound("two open blocks", src, Stage::Full, &[]);
}

/// What a repeated `T::O` stands for is found once per type, by the solver (the first) and by
/// the type checker (the second), though the type itself doubles at every level.
#[test]
fn a_repeated_associated_type_is_normalised_once() {
    let solver = operators(
        "impl<R, T: Add<R>> Add<W<W<R>>> for W<T> \
         { type O = u8; fn Plus(self, r: W<W<R>>) -> Option<u8> { None } }
impl<R, T: Is<W<T::O>> + Add<(R, R)>> Add<(R, R)> for W<T> \
         { type O = (T::O, T::O); fn Plus(self, r: (R, R)) -> Option<Self::O> { None } }",
        24,
    );
    compile_within_bound("doubled in the solver", solver, Stage::Full, &["E0341"]);
    let checker = operators(
        "impl Add<u8> for i64 { type O = u8; fn Plus(self, r: u8) -> Option<u8> { None } }
impl<R, T: Add<W<R>> + Same<T::O>> Add<[R; 2]> for W<T> \
         { type O = W<T::O>; fn Plus(self, r: [R; 2]) -> Option<Self::O> { None } }
impl<R, T: Add<R>> Add<(R, R)> for W<T> \
         { type O = (T::O, T::O); fn Plus(self, r: (R, R)) -> Option<Self::O> { None } }",
        13,
    );
    compile_within_bound("doubled in the checker", checker, Stage::Full, &["E0300"]);
}

/// `w.Plus(v)` for a `w` and a `v` of `n` nested structs, with the blocks of `Add` for them.
fn operators(blocks: &str, n: usize) -> String {
    let nested = |inner: &str| format!("{}{inner}{}", "W { V: ".repeat(n), " }".repeat(n));
    format!(
        "struct W<T> {{ V: T }}
trait Add<R> {{ type O; fn Plus(self, r: R) -> Option<Self::O>; }}
trait Show {{}}
impl Show for i64 {{}}
impl<T> Show for W<T> {{}}
trait Is<X> {{}}
impl<X: Show, T> Is<X> for T {{}}
trait Same<X> {{}}
impl<T> Same<T> for T {{}}
impl Add<i64> for i64 {{ type O = i64; fn Plus(self, r: i64) -> Option<i64> {{ None }} }}
{blocks}
fn Main() {{ let r = {}.Plus({}); }}
",
        nested("1i64"),
        nested("2")
    )
}

/// An associated type that is met again while the block that gives it is being chosen stays
/// open, as in rustc's projection cache: this was looked for down to the recursion limit,
/// twice at every level (30 s).
#[test]
fn an_associated_type_that_needs_itself_is_left_open() {
    let src = "struct S;
struct W<T> { X: T }
trait A { fn Go(&self) -> i64; type O; }
trait K<P> {}
trait M {}
impl M for i32 {}
impl<T: A + K<T::O>> A for T { fn Go(&self) -> i64 { 11 } type O = [T; 3]; }
impl<T: M> A for W<T> { fn Go(&self) -> i64 { 13 } type O = S; }
fn Main() { let w = W { X: 1 }; PrintLine(w.Go()); }
";
    compile_within_bound("two blocks", src.to_owned(), Stage::Full, &["E0215"]);
}

/// More bounds than the type checker confirms for one use (1200), the last of which fails:
/// the solver decides the rest, and the failure is one error.
#[test]
fn a_failure_past_the_confirmed_bounds_is_one_error() {
    let bounds: Vec<String> = (0..12).map(|i| format!("B{i}<R>")).collect();
    let bounds = bounds.join(" + ");
    let mut items = String::new();
    for i in 0..12 {
        writeln!(items, "trait B{i}<R> {{}}").unwrap();
        writeln!(items, "impl<R, T: {bounds}> B{i}<R> for V<T> {{}}").unwrap();
        if i == 7 {
            items.push_str("impl B7<u8> for S {}\nimpl B7<bool> for S {}\n");
        } else {
            writeln!(items, "impl<R> B{i}<R> for S {{}}").unwrap();
        }
    }
    let src = format!(
        "struct S;
struct V<T> {{ X: T }}
{items}fn F<T: B0<R>, R>(t: T) -> Option<R> {{ None }}
fn Main() {{ let x: Option<i64> = F({}S{}); }}
",
        "V { X: ".repeat(110),
        " }".repeat(110)
    );
    compile_within_bound("a late failure", src, Stage::Full, &["E0341"]);
}

# Differential tests against rustc

Each `*.sabi` file here is a program that is valid Rust syntax as well as Sabiko (Sabiko is
a syntactic subset of Rust apart from .NET casing). `crates/sabiko_driver/tests/differential.rs`
compiles every file with both compilers and classifies each verdict:

- `accept`: no errors;
- `borrow-error`: errors, all of them from the borrow checker (Sabiko E0400–E0420; rustc
  E0106, E0204, E0309, E0311, E0373, E0381, E0382, E0384, E0499, E0502, E0503, E0505–E0510,
  E0515, E0521, E0594, E0596, E0597, E0623, E0716, and the uncoded "lifetime may not live
  long enough" and conflicts between the bindings around an `@`, such as "borrow of moved
  value");
- `OTHER-ERROR`: anything else. This always fails the test: the corpus must be valid in
  both languages up to borrow checking, so a parse, resolution or type error in either
  compiler means the program (or, rarely, a compiler) needs fixing.

The test passes when the two verdicts agree for every file. A file named `ok_*` must be
`accept` in both; `err_*` must be `borrow-error` in both; `rej_*` must be `OTHER-ERROR` in
both: a program rustc rejects before borrow checking, kept to pin that Sabiko rejects it
too (decision 102; `sized_self/`, the provided methods of a trait whose `Self` may be
unsized). Only that prefix may be `OTHER-ERROR`, and a `rej_` file pins the error codes of
each compiler, so that it cannot pass on an unrelated error: a line `//@ rustc: E0277`
and a line `//@ sabiko: E0208` (several codes separated by spaces), which must equal the
codes reported, without duplicates. An error rustc reports without a code (a
deny-by-default lint, as for `mut a` in a required method) is pinned by its message in
double quotes: `//@ rustc: "patterns aren't allowed in functions without bodies"`. Sabiko's E0107 (syntax not supported yet), E0500
(not supported by codegen) and E0900 (internal error) always fail a `rej_` file. Error codes are reported but not
compared (the two compilers number their diagnostics differently), nor are positions. One
concept per file, under ~25 lines, a one-line comment at the top, `ok_`/`err_` pairs side
by side.

Directories group the rules:

| Directory | What it pins |
| --- | --- |
| `arithmetic/` | The arithmetic operators as calls of `Add`, `Neg` and the others (decision 136): moves and loans of the operands, missing impls, undecided operands |
| `assoc_bounds/` | Associated types in bounds (#117, decision 138): which bindings are allowed, what they infer, prove and contradict, in functions, blocks, supertraits and coherence, and the loans through them |
| `assoc_types/` | Associated types (#117, decision 125): what a path names, which type a block or a bound makes of it, the chains that never end, the loans that pass through one |
| `branches/` | The type of an `if`, a `match`, an array's elements and a `loop`'s `break` values: least upper bounds and coercions (decision 128) |
| `builtins/` | `Print`, `PrintLine` and `Panic` |
| `comparisons/` | The comparison traits' built-in impls: which exist, which leave an operand open, which relate lifetimes (decision 126); derives |
| `compound_assignment/` | `+=` and the others as calls of `AddAssign` and the like (decision 137): the two-phase borrow of the place, references to primitives, undecided operands, missing impls |
| `const_arrays/` | Constants of array type (decision 124) |
| `copy_bounds/` | The loans that copying a value joins through its type's `Copy` impl, and the uses that do not copy (decision 127) |
| `drop_liveness/` | What the drop of a value uses of what it borrows, at the end of its scope, at an assignment and when a panic unwinds (#339, decision 134) |
| `enums/` | Enums and patterns: casts, `..` in tuple and variant patterns, struct patterns, a `match` whose arms all diverge, `&` patterns, half-open and float ranges, variants with an empty-enum payload (left out where the place is valid, required where it is reached through a reference), nested empty generic instances, calls of a unit variant and of the value a constructor call or a variant literal builds (#226) |
| `generics/` | Generic functions and types |
| `jumps/` | What a `break` or `return` takes as its operand in a condition or a scrutinee (decision 115): `return` takes the `{`, `break` leaves it to the body, and the operand of either is not restricted. The `rej_` programs are syntax errors, which rustc reports without a code |
| `let_chains/` | Let chains and `if let` guards (#86, #98) |
| `lints/` | rustc's constant-propagation lints ([below](#run-time-differential-tests-run)) |
| `loans/` | Loans: conflicts, liveness, reborrows, two-phase borrows, lifetimes of signatures |
| `moves/` | Moves and initialisation. The `*_unmatched_read_*` programs pin the read of a scrutinee where no pattern matched, which a partly moved scrutinee fails: the shapes of rustc's decision tree that decide whether that read is reached (a switch's `otherwise` edge, a test made again after a guard, alternatives that are merged or not; decision 116) |
| `mutability/` | Assignments and mutable borrows of immutable places |
| `never/` | Borrows of diverging expressions, typed `&!`, operators and indexes with `!` or diverging operands, variants with a `!` payload left out of a match, scrutinee places of type `!` |
| `prelude/` | `Option`, `Result`, `?`, slice and integer methods, `From`/`Into` |
| `sized_self/` | The provided methods of a trait whose `Self` may be unsized (decision 102) |
| `slice_patterns/` | What a slice pattern moves, borrows and reads (decision 123) |
| `traits/` | Traits and `impl` blocks. `rej_` programs: a second member of one name in a trait or a trait `impl` block, a method call naming a trait's constant, `Self` as a value in a trait, a function and a constant of one name in two traits named through a type (#205, decision 118), generic arguments after such a name that fit another trait's member (#225) or after a trait's `Self` or type parameter in a type |
| `unsized/` | Mentions and bindings of unsized places (#170) |
| `well_formed/` | The types whose well-formedness relates lifetimes, a call's and those the program writes, next to the inferred ones, which relate nothing, and the type parameters that a lifetime of the signature asks something of (#305, decision 132) |
| `where_clauses/` | A type parameter's bound deciding a trait's arguments before an `impl` block or the expected type can (decision 105): mostly `rej_` programs, since rustc rejects what the blanket blocks would otherwise accept |
| `run/` | Programs that both compilers build and run ([below](#run-time-differential-tests-run)) |

The harness prepends this prelude, which defines Sabiko's builtin functions for rustc:

```rust
#![allow(nonstandard_style, unused, dead_code)]
fn Print<T: std::fmt::Display>(x: T) { print!("{x}") }
fn PrintLine<T: std::fmt::Display>(x: T) { println!("{x}") }
fn Panic(msg: &str) -> ! { panic!("{msg}") }
mod SabikoStd { pub use std::cmp::Ordering; /* std::ops::{Add, ..} */ } use SabikoStd::*;
```

The last line imports the items Sabiko's `core` marks `#[std_path]` (decision 126), which
are outside Rust's prelude, through a glob, so that a program's own item hides one in both
compilers. It is the file `sabiko_std.rs`, which every rustc prelude of the repo includes: a
new `#[std_path]` item goes there. The harness then runs `rustc --edition 2024 --crate-type
lib --emit=metadata -A warnings` in a scratch directory under the system temp dir, which it removes
afterwards. It uses `$RUSTC` if set, else `rustc` on `PATH`; when neither runs, the test
prints a notice and is skipped.

The shared subset is what Sabiko supports: the [spec](../../docs/SPEC.md) lists it, and what
is not supported yet. Beyond that, a corpus program

- must not define its own `Print`, `PrintLine` or `Panic`: Sabiko lets a user item shadow
  the builtin, rustc sees a duplicate of the prelude's;
- uses `Option`, `Some`, `None`, `Result`, `Ok` and `Err` unqualified, with the methods
  Sabiko's `core` prelude has (decision 90): rustc takes them from its own prelude. It
  defines an item of such a name only to test shadowing;
- has no `char` literal above U+FFFF (a Sabiko `char` is one UTF-16 code unit, so those are
  E0318).

Function names are PascalCase, locals camelCase. A function returning a reference must have
exactly one reference parameter, or be a method taking `&self` or `&mut self` (the elision
rules both compilers share).

Run: `cargo test -p sabiko_driver --test differential`. The one-line summary per file is
on stderr (`-- --nocapture` to see it when the test passes).

## Run-time differential tests (`run/`)

Programs under `run/` have a `fn Main()` and print. `crates/sabikoc/tests/differential_run.rs`
builds each one as an executable with both compilers (rustc gets the prelude plus
`fn main() { Main() }`; sabikoc compiles in debug mode, matching rustc's default overflow
checks), runs both, and requires identical stdout and exit codes (both compilers exit with
101 on a panic, including arithmetic overflow). A program whose header has a `//@ release`
line is built in release mode by both instead (`sabikoc --release`, `rustc -C
overflow-checks=off`): arithmetic wraps, division and shift checks stay
(`run/release/`). Standard error is compared too:

- after a clean exit (code 0) neither program may have written to stderr;
- after a panic (code 101), or an abort (code 134: a panic in a `drop` during unwinding,
  decision 56, normalised to 134 on every platform), the (first) panic reports must match
  exactly. rustc prints `thread 'main' (ID) panicked at /path/prog.rs:L:C:` and Sabiko
  `thread 'main' panicked at /path/name.sabi:L:C:`, each followed by the message line (the
  harness runs the Rust binary with `RUST_BACKTRACE=0`). The messages must be identical, `L:C` must be equal, and
  each location must name the file its compiler was given; the thread id and directories
  are ignored. Every panicking program in `run/` is therefore also a test of Sabiko's
  panic locations (`run/panics/location_*` aim at the edge cases: parentheses, tabs, wide
  and zero-width characters, multi-line expressions; `run/prelude/panic_*` check that
  `unwrap` and `expect` and the program's own `#[track_caller]` functions report their
  caller, at a method call's name). The exception is a panic inside a library
  function that is not `#[track_caller]`, an overflow in an integer's `pow`: rustc's
  location is in its `core` (`/rustc/<commit>/library/core/src/num/mod.rs`) and Sabiko's
  in its prelude (`library/core/num.sabi`), so the messages must be identical and both
  locations library ones, and lines and columns are not compared
  (`run/prelude/panic_pow_overflow_*`). So is a panic in a `#[track_caller]` `clone` that
  the `clone` of a tuple, an array or an `Option` calls (`run/clone/location_*`). A library location on one side and a program
  location on the other disagree.

For the run-time tests the prelude goes *after* the program, so that its lines keep their
numbers in `prog.rs`: the `#![allow(...)]` line becomes `-A` flags on the rustc command
line (an inner attribute cannot follow items), and `Panic` is `#[track_caller]`, so its
panics are located at the call, as Sabiko's are. The run-time prelude is therefore

```rust
fn Print<T: std::fmt::Display>(x: T) { print!("{x}") }
fn PrintLine<T: std::fmt::Display>(x: T) { println!("{x}") }
#[track_caller]
fn Panic(msg: &str) -> ! { panic!("{msg}") }
mod SabikoStd { pub use std::cmp::Ordering; /* std::ops::{Add, ..} */ } use SabikoStd::*;
fn main() { Main() }
```

appended, with `-A nonstandard_style -A unused -A dead_code` (and, for generated programs,
`-A arithmetic_overflow -A unconditional_panic`, which `sabikoc` then gets too).

`lints/` holds programs for rustc's constant-propagation lints (decision 73): every one is
an `ok_` program for the verdict test (the lints run only with code generation), and
`crates/sabikoc/tests/const_lints.rs` builds each, and each in `tests/ui/lints/`, to MIR
with rustc with the lints denied: rustc's `arithmetic_overflow`/`unconditional_panic` and
Sabiko's E0600/E0601 must fire on the same lines with the same labels.

The test is skipped with a notice when `rustc` or the .NET toolchain is missing
(`SABIKO_REQUIRE_RUSTC=1` / `SABIKO_REQUIRE_DOTNET=1` turn the skip into a failure). The
helpers (locating rustc, running both programs, comparing runs, classifying verdicts) live
in `crates/sabikoc/tests/common/mod.rs` and are shared with the generated tests below.

## Generated programs (`crates/sabiko_testgen`, `crates/sabikoc/tests/generated.rs`)

The hand-written corpus is complemented by random programs from `sabiko_testgen`:
`generate(seed, &Knobs)` is a deterministic function of a `u64` seed and a knob struct
(number of functions, structs and constants, line budget, expression and block depth, and a
violation percentage). Every program is valid in both languages up to borrow checking and
prints its results, so both oracles above apply to it. What it generates, feature by
feature, is in [generated-programs.md](../../docs/testing/generated-programs.md); the exact
list and the exclusions are in the crate documentation. `Knobs::default()` lets a few per
cent of the generator's borrow-model checks be skipped so that some programs contain a use
after move, a conflicting borrow, an assignment to an immutable binding or a write through
`&`; `Knobs::borrow_clean()` never skips a check.

`generated.rs` checks three properties, each over `SABIKO_GENERATED_SEEDS` seeds starting
at `SABIKO_GENERATED_BASE_SEED` (default 1):

1. compile-time verdicts agree with rustc (default knobs; 60 seeds by default), with the
   same classification as the corpus test: any non-borrow error on either side fails;
2. borrow-clean programs run identically (stdout, exit code, panic message; 40 seeds by
   default), built with `rustc --crate-type bin` and `sabikoc --emit=exe` plus ILVerify.
   rustc gets the prelude above with `arithmetic_overflow` and `unconditional_panic` added
   to the `allow` attribute, and `sabikoc` the same `-A` flags, so a constant-visible
   overflow or division by zero compiles and panics at run time on both sides;
3. the Sabiko pipeline is deterministic (compiling twice gives identical diagnostics, MIR
   and IL) and idempotent under no-op insertion: `insert_noops` adds `let _ = ();`, `{}`
   and `();` at random statement boundaries and the error codes and verdict must not
   change (60 seeds by default).

A failure prints the seed, the program and both compilers' output, so
`sabiko_testgen::generate(seed, &knobs)` reproduces it; the nightly workflow runs thousands
of seeds. When a disagreement is a compiler bug, the generator avoids the construct behind a
`TODO` naming the bug until it is fixed (`grep TODO crates/sabiko_testgen/src`), so that the
committed tests stay green. The crate's own tests check that 500 seeds parse, resolve and
type-check, that borrow-clean programs pass the whole pipeline, and that generation is
deterministic.

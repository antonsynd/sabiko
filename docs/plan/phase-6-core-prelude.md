# Phase 6: the `core` prelude

Part of [PLAN.md](../PLAN.md).

## `Option` and `Result` (#13, decision 90)

Status (2026-11-11): the `core` prelude, first part (#13, decision 90). `library/core/`
holds `option.sabi`, `result.sabi` and `fmt.sabi`, compiled into `sabikoc`
(`sabiko_parser::prelude`) and parsed after every program's file; the resolver gives the
prelude a namespace of its own and shows its `pub` items and `pub use` imports to the
user's file under the user's own items, so `Option`, `Some`, `None`, `Result`, `Ok` and
`Err` are in scope everywhere and a user item of the same name shadows one. Library files
may write `pub use Enum::{..};` (variants) and `!`; a lone identifier naming an imported
unit variant compares in a pattern. Methods with rustc's names and messages: `is_some`,
`is_none`, `unwrap`, `expect`, `unwrap_or` on `Option`; `is_ok`, `is_err`, `ok`, `err`,
`unwrap`, `expect`, `unwrap_err`, `expect_err`, `unwrap_or` on `Result`, whose panicking
methods print the other variant with a private `Debug` (integers, `bool`, `()`; E0341 with
a note for the rest) through the intrinsic `PanicDebug`, lowered to
`Panic::FailDebug`. `#[track_caller]` works on user functions and methods too: a hidden
last `string` argument carries the caller's location, which every panic in the body uses
(`Call::fn_span` gives the method name's position, as rustc reports it); on a trait's
method or `Drop::drop` it is E0107, on `Main` E0501. Instances of prelude types are named
`'core::Option<i32>'` in IL, so a user `Option` never collides; `--emit=mir` leaves the
prelude's bodies out; compiling a program does not borrow-check or lint them
(`check_core_prelude` does, once, in a test). After review: the resolver rewrites an
identifier pattern naming a constant, unit struct or variant (and such an assignee) into a
path pattern, so no stage special-cases it (a guard after a bare `None` arm could assign
the scrutinee: E0510 in rustc, now E0419); the orphan rule holds for the prelude's types
(E0211, E0214 at the user's `impl`, without follow-on errors from the rejected block);
E0502 through a prelude helper points at the user's call, once per chain; the harnesses
assert no diagnostic points only into the prelude; `#[track_caller]`/`#[intrinsic]` on a non-function is
E0224; diagnostics name `Option<..>`, IL `core::Option<..>`; a file `option.sabi` keeps
its module class `Option`. Cost: about 0.7-0.9 ms per compilation in a release build (a
hello-world from about 2.1 to 2.9 ms). Tests: run-time programs in
`differential/run/prelude/` (both types' methods, `Option<&T>`/`Option<&mut T>`/`Result<&T,
E>`, drops and unwinding, shadowing, and seven panics whose message and location must match
rustc's, through generic code and chains of `#[track_caller]` functions, an overflow and
an index out of bounds included), compile-time ones in `differential/prelude/` (loans held
by `Some(&x)`, moves by `unwrap`, copies of `Option<i32>`), UI tests
`typeck/prelude_debug_bound`, `typeck/prelude_variants`, `resolve/prelude_private_items`,
`resolve/track_caller_unsupported`, `resolve/prelude_orphan_impls` and
`codegen/exe/main_is_track_caller`, MIR and IL
fixtures (`prelude`), and the generator, whose programs with exactly one of the generic and
trait helper sets wrap values in `Some(e).unwrap()`, `Some(a).unwrap_or(b)`,
`None::<T>.unwrap_or(b)`, `Ok::<T, u8>(e).unwrap()` and the like, and shared references in
`Some(&*r).unwrap()` (1600 seeds at four base seeds; the failures were three older bugs,
filed as #132, #133 and #134). Not yet (see the next paragraph for `?` and `.get(i)`): `==` on options (`#[derive(PartialEq)]`, #117), `#[derive(Debug)]` (#117), `Debug`
for floats, `char`, `&str` and references, a bound naming `Debug` (Phase 9 paths), more
methods (`map`, `and_then`, `take`, ... need closures or `&mut self` patterns), and
`#[track_caller]` on trait methods.

## `?`, slice methods and more `Option`/`Result` methods (#13, decision 93)

Status (2026-11-11): `?`, slice methods and more `Option`/`Result` methods (#13, second
part, decision 93). `e?` on the prelude's `Option` and `Result` (`ExprKind::Try`; the
resolver knows the two types as `CoreItem`s) in functions, methods and generic functions,
nested in expressions, in loops and as a `match` scrutinee: the type checker gives the
`Some`/`Ok` type and MIR building lowers it as rustc's `match Try::branch(e)` behaves, an
early return through every scope (drops of live locals and of the statement's temporaries
in rustc's order, moves out of the operand, loans of an `Option<&T>`'s reference). Errors
with rustc's messages: E0350 (not an `Option`/`Result`, a function returning neither,
mixing the two, a constant), E0313 (unknown operand or error type), E0351 (no `From` impl
can convert the error, every pair rustc rejects). `From` itself waits for generic traits
(#117): only the same error type converts, and a conversion Rust's standard library has
(`i32` to `i64`, `T` to `Option<T>`, arrays to tuples) is E0107; an open error type takes
the one such source it could be before literals default (`Err(5)?` into a `u8` error).
Slices have `len` (an intrinsic, so a user trait's `len` for an array comes first, as in
rustc; `str::len` stays built in, and `str::is_empty` does not exist yet), `is_empty`, `get`, `get_mut`, `first`, `first_mut`, `last` and `last_mut` from
`library/core/slice.sabi`, an inherent `impl<T> [T]` only the prelude may write, found by
the method probe on slices and (unsized) arrays; `Option` gained `as_ref`, `as_mut`,
`ok_or`, `and`, `or`, `xor` and `zip`, `Result` `as_ref`, `as_mut`, `and` and `or`. Tests:
`differential/run/prelude/` (`try_operator`, `try_drops`, `option_result_combinators`,
`slice_get`, `panic_slice_get_unwrap`, `try_in_methods`, `try_infers_error_type`,
`len_trait_method_first`), `crates/sabiko_driver/tests/try_conversions.rs` (every pair of 38
error types against rustc), a `?` chain in the nesting test, compile-time programs in `differential/prelude/`
(moves and copies by `?`, a move out of a borrow, `Option<&T>` loans through `?`,
`get`/`get_mut` loans and two-phase borrows), UI test `typeck/try_operator`, MIR and IL
fixtures `try_operator`, and the generator (helpers `GenTry`, `GenTryOk`, `GenTryErr`,
`GenTryKeep`, the combinators, `(*[a, b].get(i).unwrap())` and slice-method answers as
lengths). Not yet: `From` conversions and generic traits (#117), `take`/`replace`/
`get_or_insert` (they need `mem::replace`), `copied`/`cloned`/`flatten` (blocks for
`Option<&T>` or `Option<Option<T>>`, decision 83), anything with closures (`map`,
`and_then`, `is_some_and`, `unwrap_or_else`), `unwrap_or_default` (`Default`), the slice
methods of #45 beyond these (`swap`, `reverse`, `fill`, `contains`, `split_at_mut`), and
`?` on other types (`Try` is not a trait), generation of the loan-returning methods and of
`?` in generated bodies (#147). Known shortcut: the prelude's `impl<T> [T]` is resolved as a
trait `impl` block without a trait (`ImplScope::TraitImpl`, `is_builtin_impl`), not as an
inherent block of its own; a `str` block would want its own scope. A valid `?` chain over an
`Option` nested as deep compiles, but in a debug build its time grows with about the fourth
power of the depth (60: 0.9 s, 120: 14 s, 250: 259 s), as the same chain written with
`match` did before: each `?` or `match` on such a type queries `needs_drop`, the lints'
layouts and the built-in `Copy` over the whole nested type (#149).

## The prelude's bodies are checked only where reached (#153, decision 98)

Update (2026-11-17), the prelude's bodies checked only where reached (#153, decision 98):
a compilation type-checked and built MIR for every body of `library/core` (93 blocks of
`From` alone), whatever the program used. Now `sabiko_types::typeck` leaves the prelude's
function bodies out (`TypeckResults::try_body` is `None` for them) and
`mir::mono::monomorphize`, which takes the AST, type-checks, builds and simplifies one
(`build::build_deferred_body`, through `TypeckResults::check_deferred_body`) the first
time an instance needs it; signatures, trait and `impl` headers, bounds, coherence and
the prelude's constants are still collected for every item. Nothing before
monomorphisation reads a prelude body (borrow checking and the lints run on the program's
own bodies, region links on headers), and the instances made are the same as before, so
`--emit=mir`, `--emit=mir-elaborated` and `--emit=il` print exactly what they did: the old
and new compilers agree byte for byte (exit code, stdout, stderr) on all 1523 `.sabi`
files of the repository in seven modes, but one (below). `check_core_prelude` checks every
prelude body with `typeck_with_prelude_bodies`, and a driver unit test requires each
deferred body to equal (`Body` equality) the one the eager path builds. Two fixed costs
went too: the compiler's hash maps and sets use rustc's `FxHasher` (`sabiko_span::fx`;
`clippy.toml` disallows std's; debug builds seed it per thread, so the tests still see
two compilations hash differently), SipHash having been a fifth of what was left; and
human-readable diagnostics index the lines of only the files a label names, not the
prelude's in every compilation (a debug build spent a fifth of a hello-world there).
Measured on the development machine, four cores, with another agent's mutation testing
running alongside for the wall times (best of N; instruction counts are callgrind's and
do not depend on load):

| `fn Main() { PrintLine(1); }` and suites | before (f8bfee1) | after |
| --- | --- | --- |
| release `sabikoc`, instructions, check / `--emit=il` | 30.36 / 30.56 million | 11.98 / 12.08 million |
| (bodies deferred only; plus `FxHasher`; plus the diagnostics fix) | | 15.98; 12.59; 12.00 million (`--emit=il`) |
| release `sabikoc`, best of 200 | 5.74 ms quiet, 6.8 to 7.3 ms loaded | 3.66 to 3.9 ms loaded |
| debug `sabikoc`, instructions (`--emit=il`) | 147.9 million | 58.4 million |
| debug `sabikoc`, best of 200 | 24.1 ms quiet, 27.2 to 28.4 ms loaded | 11.9 to 12.6 ms loaded |
| `cargo test -p sabiko_types -p sabiko_driver -p sabiko_mir -- --test-threads=2` | 150.5 to 167.3 s | 91.3 to 108.7 s |
| `cargo test -p sabiko_driver --test differential` | 25.3 to 25.6 s | 14.0 to 17.9 s |
| `cargo test -p sabikoc --test differential_run` | 49.2 to 67.4 s | 45.7 to 61.7 s (rustc and `dotnet` dominate) |

A hello-world now costs less than before `convert.sabi` (12.3 million). What is left is
the prelude's front end, the same in every compilation: parsing (3 million), resolution
(4 million) and collecting item types twice (the first time with array lengths unknown),
whose coherence and `impl` method checks grow with the prelude's blocks;
#117's operator impls will add there, not to the bodies. In the mutant test command,
`no_panic.rs` (two compilations per program) is now about half the time. The one
difference (#173): a program with a trait of its own, of any name, that has an associated
function `from` and an unbounded blanket block (`trait Conv<T> { fn from(v: T) -> Self;
}` with `impl<T> Conv<T> for T`) makes the prelude's `Into` body's `U::from(self)`
ambiguous (E0342 inside the prelude, which rustc does not report: its where-clause
candidate wins). That error used to fail every compilation of such a program; now it is
reported, with the program's call labelled "instantiated here", only where the program
reaches `Into::into` and is monomorphised, that is with `--emit=il` (and assemblies) or
`--emit=mir-elaborated`. A check (no `--emit`, or `--emit=mir`), which the compile-time
`tests/differential` harness uses for its `ok_`/`err_` verdicts, accepts such a program
while building it rejects it; rustc accepts both. `no_panic.rs` therefore leaves the
diagnostics of monomorphisation (those labelled "instantiated here") out of its comparison
of a `--emit=mir` and an IL run, and keeps the program above as a case
(`deferred_prelude_body_errors_are_monomorphisations`). `build_bodies` still panics for
a program's function without a type table, so only prelude bodies are ever skipped; a
deferred check reports an elaboration cut short (E0900) as the eager one does. Fixed
since by decision 100 (below): the program compiles in every mode, and the `no_panic.rs`
case is now `deferred_prelude_bodies_ignore_program_traits`.

## Program items named like prelude items (#152, #173, decision 100)

Update (2026-11-18), program items named like prelude items (#152, #173, decision 100).
Two ways a program's items still reached into the prelude's names, both fixed as rustc
has it. Names: the resolver kept one map of names per scope, so a user `struct Ok { A:
i32 }` or `enum Some { B }` hid the prelude's variant as a value too (`Ok(1)` was "expected
value, found struct", `let Ok = 1;` was accepted where rustc reports E0530), and a user
`fn Option()` hid the type `Option<T>`. Each scope (the file's, the prelude's) now has a
type and a value namespace (`Scope`), each definition entering the ones rustc puts it in
(a struct with named fields, an enum, a trait: type; a function, a constant, a builtin:
value; a unit struct and an imported unit or tuple variant: both), and the prelude's
exports, the builtins and the language traits fill each namespace the file's items leave
free; a lookup takes its own namespace first and falls back to the other only to report
the wrong kind of item, as before. A file still gives a name one item (decision 17,
E0200); rustc accepts `struct S { .. }` beside `fn S()`, which stays a restriction. Traits:
a type parameter's member path or method call collected candidates from every trait of
the program and the prelude, so a program trait with an associated `from` and an
unbounded blanket impl made the prelude `Into` body's `U::from(self)` ambiguous (E0342
inside `library/core`, rustc accepts), and so did any user generic function whose bound
named a member some blanket trait shared. Now, as rustc's probe: a type parameter's
bounds (elaborated) are tried first, at each autoderef step and autoref before the other
traits (rustc's inherent candidates of a parameter); then the traits in scope, which for a
prelude body are the prelude's and the language traits only, and for the program its own,
the prelude's `pub` ones and the language traits (`ResolveResults::trait_in_scope`). A
prelude trait stays in scope even where a program item hides its name, as in rustc (a
program `trait From` with a blanket impl makes `i64::from(5i32)` E0342, rustc's E0034).
rustc's verdicts on 63 programs (user structs, enums, traits, functions, constants and
unit structs named `Ok`, `Err`, `Some`, `None`, `Option`, `Result`, `From`, `Into`,
`PrintLine`, used as types, values, patterns, let-else and through `?`; user traits named
`From`, `Into`, `Clone`, `Debug`, with `from`, `into`, `is_some`, `unwrap` members, blanket
or not, called through bounds, supertraits, references and concrete types) all match but
three: a tuple struct and a variant constructor as a value are not supported yet (E0107,
E0317), and a user trait `Default` with `i32::default()` is accepted where rustc finds
std's `Default` too: std's prelude traits that Sabiko's lacks (`Default`, `PartialEq`,
`ToString`, ...) are never ambiguous with a program's (#182). Tests:
`differential/run/prelude/{types_named_like_variants, values_named_like_types,
user_trait_named_from, user_trait_with_from_member}`,
`differential/run/traits/bounds_before_traits_in_scope`, UI tests
`resolve/prelude_names_per_namespace` and `typeck/traits_in_scope`. After review: a type
parameter hid a value of its name (`fn F<None>` made `None` E0203 inside it, also with
`Some(v)` patterns, `fn F<X>` with a function `X`), now a type only, as in rustc
(`differential/run/prelude/type_parameters_named_like_values`); every type checker entry
point knows whether its body is the prelude's (enum discriminants and signature array
lengths did not); a type parameter's only bound of a trait fixes the trait's arguments in
the probe, as rustc's where-clause candidate does, so `fn C<T: From<i32>>(t: T) -> T {
T::from(t) }` and `t.into()` under `T: Into<i64>` returning a `T` are E0300 (rustc's
E0308) instead of compiling through the prelude's reflexive block (part of #181: the
same through `Into::into(t)`, which the solver selects, was still accepted, since fixed,
decision 105;
`typeck/bound_fixes_trait_arguments`, `differential/run/traits/bound_fixes_trait_arguments`);
an ambiguity between a prelude trait and a program trait of its name says the prelude's
cannot be named there.

## `Option::take` and the integers' `pow` (#197, decision 117)

Update (2026-12-23), `Option::take` and the integers' `pow` (#197, decision 117): both were
E0319 where rustc accepts them. The prelude may now write inherent blocks for primitive
types (`library/core/num.sabi`: `impl i32 { pub fn pow(self, exp: u32) -> i32 }` and the
eleven others, found by the method probe on an integer and through references to one, by
`i32::pow(..)` and by `Self::pow` in a trait block for the type, which also makes
`Self::MAX` work there), and `Option::take` is `MemReplace(self, None)`, on a private
intrinsic that is Rust's `mem::replace` (`library/core/mem.sabi`), lowered by code
generation to a load and a store through the reference. rustc's verdicts were taken with
the pinned 1.99.1, whose debug `pow` panics with "attempt to exponentiate with overflow"
(not the "attempt to multiply with overflow" the issue quotes from an older rustc),
exactly when `checked_pow` is `None`, located in its `core`, and wraps in release; no
lint fires for `2i32.pow(40)`. Sabiko's `pow` is one generic loop in Sabiko source whose
multiplications are the private intrinsic `PowMul`, a `*` with its own check
(`Checks::ExponentiateOverflow`, new in the runtime library); the run-time differential
harness accepts two panics located in the compilers' own libraries on their messages
alone. An unknown method on an `{integer}` or `{float}` receiver is reported with
rustc's E0689 wording when some numeric type or trait has it. Tests:
`differential/run/prelude/` (`int_pow`: 135 values over the twelve types;
`panic_pow_overflow_<type>` for each type, `_squaring`, `_negative`, `_literal`;
`option_take`, with drops, fields, elements and references; `option_take_payloads`;
`user_items_named_like_take_and_pow_helpers`; `take_and_pow_probe_order`),
`differential/run/traits/self_paths_in_primitive_impls`,
`differential/run/release/pow_wraps`, `differential/prelude/` (16 `ok_`/`err_` programs:
`take` needs `&mut`, ends its borrow with the call, returns an owned value, moves out of
a field behind `&mut self`; `pow` copies its receiver), `differential/lints/ok_pow_is_a_call`,
UI test `typeck/integer_pow_and_option_take` (19 errors, each on the line rustc reports
one), run-pass `basics/option_take_and_pow`, `panics/pow_overflow` (pins the library
location) and `release/pow_overflow_wraps`, IL fixture `take_and_pow`. Checked beyond the
tests: 6226 non-overflowing powers from a sweep of boundary bases and exponents give
rustc's values in debug and release builds, and 496 overflowing ones (for each base the
two smallest overflowing exponents, a middle one and the largest), one program each, all
panic with rustc's message. Cost (#153): the prelude's front end runs on every
compilation, and the fifteen new items add to it. A release `sabikoc` on `fn Main() {
PrintLine(1); }` went from 12.28 to 13.62 million instructions (callgrind; `--emit=il`
12.39 to 13.74 million), 2.9 to 3.2 ms best of 200 on the loaded development machine;
about 0.5 million of the 1.35 are glibc's `malloc_consolidate` when the AST is freed (an
allocator threshold the larger AST crosses, not work per item), the rest mostly parsing
(0.35), resolution (0.2) and item collection (0.15). Twelve copies of the loop instead
of the generic `Pow` cost 2.04 million. Not yet: `Option::replace`, `insert` and
`get_or_insert` (nothing new needed); `pow` in a constant or an array length (E0315,
function calls in constants, #261); `i32::pow` as a value (E0317); the other integer methods
and any method of `f32`, `f64`, `bool` or `char`; generation of `take` and `pow` by
`sabiko_testgen`. Met on the way, already tracked: `Some(&())` and `Some(&5)` bound to a
local are E0413 where rustc promotes the temporary (#106).

## Constants of array type and slice methods (#45, decision 124)

Update (2026-12-24), constants of array type and slice methods (#45, decision 124). `const`
items and associated constants may be arrays: literals, repeats, nested arrays, arrays of
tuples, strings and scalars, read with `T[i]` and `T.len()` in constants and array lengths.
The type of a constant may need a constant whose type needs a length, so both are now
evaluated on demand, with E0316 for a cycle; before, every length came first. The lengths in
`impl` headers, trait arguments and bounds are known before anything is selected on them:
they are evaluated in rounds, and everything is checked again on the final signatures
(`signature_lens` in `sabiko_types`). `[i32; Self::N]` in an `impl` for an array was E0900 in
a method, and a length through a bound on another array type was accepted in a field. A chain
of constants too deep for the stack is E0316, not an abort. An inherent constant may be
declared after an `impl` header whose length names it (#308; E0212 before). Each constant
array is a static field, which `T[i]` reads in place; one holding strings is rebuilt at each
use. A constant is limited to 65536 values (E0315; a repeated element counts once) and to
128 MiB, the most a .NET field holds; a large one is filled in place. The
prelude has `swap`, `reverse`, `fill`, `split_at`, `split_first` and `split_last`. A trait's
constant whose type needs a sized `Self` (`[Self; 2]`, `(Self, i32)`) is E0208, as rustc's
E0277; the tuple was accepted before, and `fn F() -> [Self; 2]` still is. Range
indexing, also in #45, was done with #10. Known gaps: array constants in patterns (E0107),
ranges, references, `is_empty`, structs and enums in constants (E0315), `&T` outliving its
statement (E0413, promotion, #106), `split_at_mut` and the other `_mut` splits, `contains`,
`==` and `for`. `fill` clones and drops in the order of rustc's `clone_from`, nested arrays
one element at a time (`run/prelude/slice_fill_clones`).

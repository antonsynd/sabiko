# Phase 5: Data types

Part of [PLAN.md](../PLAN.md).

Work
Order (decision 46): tuples and `()` values, then `impl` blocks and methods (with two-phase
borrows), then drop elaboration, then enums and `match`, so that match lowering is written
against drops rather than retrofitted.
- Tuples; `()` as a value with real storage where it is a parameter or field type. Done
  (#6, decision 52; status:
  [tuples, methods and drops](phase-5-tuples-methods-drops.md)). Tuple constants (#50): `const` items may be
  tuples of constants, with `.N` fields in constant expressions (also array lengths); a
  use is a `ConstValue::Tuple` operand that codegen builds like a tuple aggregate, and a
  pattern tests it element by element and counts as its tuple pattern for exhaustiveness,
  as rustc expands constants into patterns (guards fake-borrow the tested elements).
  Arrays in constants wait for #45. With it, `let r = &A;` for a constant `A` extends the
  temporary holding `A`'s value (it was E0413: the path was taken for a place); rustc
  promotes it to `'static` instead, which only differs once the reference outlives its
  block (#26). Destructuring assignment (#50, decision 70): the parser reads a
  destructuring left side of `=` as a pattern whose places are `PatKind::Assignee`s, the
  resolver gives each a fresh local (or, for a unit struct or variant path, a path
  pattern), and type checking and MIR building treat it as rustc's desugaring `{ let
  (x, y) = e; a = x; b = y; }`, so every later pass sees an ordinary `let` and ordinary
  assignments. New codes: E0111 (`_` outside an assignee), E0112 (a struct literal's `..`
  without a base, rustc's E0797), E0113 (a second `..` in a tuple pattern, which `let`
  and `match` patterns had accepted). Slice patterns on the left (`[a, b] = ..`) came with
  #45 (decision 123). Not done: E0418 on a destructuring `let` or assignment still
  points at the binding and names the right side's temporary (`_1.X`), where rustc points
  at the right side as it does for `match` (#71 did only `match`). The generator
  produces `(p, q) = (e, f);` over any two writable places (a place the rules forbid by
  its turn becomes `_`).
- `impl` blocks, methods with `self`, `&self`, `&mut self`, associated functions,
  method call syntax with auto-ref; two-phase borrows for autoref'd receivers and implicit
  `&mut` reborrows in argument position. Done (#7, #15, decisions 53 and 54; status:
  [tuples, methods and drops](phase-5-tuples-methods-drops.md)), and associated constants (#48, decision 76).
- Drop elaboration (moved here from Phase 3 by decision 26, given a phase by decision 46):
  drop flags, drops at scope end in reverse declaration order, each droppable scope lowered
  inside `try/finally`. `impl Drop for S` is the one trait impl accepted before Phase 6,
  special-cased as a language item so drops can be observed and diffed against rustc.
  Done (#12, decisions 55 and 56, with `try`/`fault` regions; status:
  [tuples, methods and drops](phase-5-tuples-methods-drops.md)).
- `enum` with unit, tuple and struct variants, non-generic (generic enums come with Phase 6,
  decision 47); `match` with patterns (literals, bindings, wildcards, tuple/struct/enum
  destructuring, guards); exhaustiveness and reachability checking (usefulness algorithm,
  as in rustc). Done (#8, decisions 57 and 58, with `if let`, `while let`
  and `let`-`else`; status:
  [enums and `match`](phase-5-enums-match.md)); match borrow checking as rustc's (#47,
  decision 72) done; `&p` patterns, half-open and float ranges done (#49, decision 89).
- `[T; N]` (via `InlineArrayAttribute`), `&[T]` / `&mut [T]` as spans, indexing, `.len()`.
  Done (#9, decision 61; status:
  [arrays, strings and references](phase-5-arrays-strings-references.md)), range slicing with #10, and arrays
  and slices of references (#43, decision 77), slice patterns (#45, decision 123); `for`
  loops and slice methods other than `len()` remain (#45).
- `&str` as `ReadOnlySpan<char>`, string literals (`ldstr` + `AsSpan`, or RVA data),
  basic slicing. No owned string yet; `Gc<System::String>` moves to Phase 7 (decision 48).
  Done (#10, decision 62: slicing with ranges in index position, also of arrays and
  slices, `.len()`, comparisons, string literal patterns; status:
  [arrays, strings and references](phase-5-arrays-strings-references.md));
  range values wait for generics (Phase 6).
- `&T` in generic position lowers to a `ref struct` `Ref<T>` with a `ref T` field;
  generic types that may hold it are emitted with `allows ref struct`. This also lowers
  `&&T`. Done for `&&T`, `&()` and references in tuples (#11, decision 64; status:
  [arrays, strings and references](phase-5-arrays-strings-references.md)): `Ref<T>`/`RefMut<T>` are generated per module with a `byreflike`
  parameter, ready to be a generic argument once Phase 6 has generic types. Arrays and
  slices of references too (#43, decision 77): a byref-like inline array of wrappers or
  spans, and generated `Slice<T>`/`SliceMut<T>` views where `Span<T>` cannot hold them.

Verification
- Exhaustiveness UI tests (missing variant, unreachable arm, nested patterns).
- Enum layout tests from C#: a C# test reads tag/payload fields of a Sabiko enum and
  matches on it (the first `tests/interop` harness). Done: `tests/interop/enum_layout`,
  run by `crates/sabikoc/tests/interop.rs` (docs/TESTING.md, Interop; decision 59).
- Drop-order tests (from Phase 4): reverse declaration order, conditional drops through
  flags, drops during unwinding, compared against rustc. Done (#12):
  `tests/differential/run/drops/` and the generator.
- Index out of range: run-pass test expects a panic with rustc's message for `a[i]`.
  Done: `tests/differential/run/arrays/index_out_of_bounds*.sabi` compare the full panic
  report with rustc's (#9).
- Differential tests and the program generator extended to every new construct. Done
  (#14; see the status below), with mutation scores re-measured (nightly run 23).

## Status: complete (2026-11-08)

Status (2026-11-08): **Phase 5 complete** (#4, exit gate #14). Every exit criterion holds:
exhaustiveness UI tests (missing variants, unreachable arms, nested and constant patterns),
the C# enum layout test (`tests/interop/enum_layout`), drop-order tests against rustc
(reverse order, drop flags, unwinding), rustc's message for an out-of-range `a[i]`, and
differential programs and generator support for every construct of the phase, or a TODO
naming the issue for what the generator avoids (#92: aggregates of references as locals
and parameters; #58: three-level references). The fuzzers' token soup has `enum`,
`match`, `impl`, `=>` and `..`, and their corpora are seeded from the new programs.
Mutation scores re-measured by nightly run 23 (on `799a45b`): `sabiko_borrowck` 95.0%
(342 + 4 / 364, threshold 93), `sabiko_codegen` 95.8% (643 + 4 / 675, threshold 95) and
`sabiko_types` 97.4% (1173 + 1 / 1205), below its 98: 14 more survivors than run 20, in
code added since (associated and tuple constants, `!` operands). New tests kill 10 of the
31, which gives 1184 of 1205, 98.3%; the 21 left are equivalent or older pattern-checking
survivors (docs/TESTING.md, Mutation testing). Writing them found two bugs. A path
pattern naming an associated or primitive constant (`S::K`, `i32::MAX`, #48) was lowered
for the exhaustiveness check as a wildcard, so `match x { S::K => 1 }` passed as
exhaustive and reached the `unreachable` terminator at run time (a panic, not undefined
behaviour); it is E0328 with rustc's witnesses now. And the never-type fallback (#85)
bound a diverging tuple element to `!` after an integer literal had decided it (`let mut
u = (return 1, 2); u.0 = 5;` built MIR with a `5` of type `!`); it now leaves literal
variables to their defaults. The run's fuzz failure was #93's crash,
fixed before this status. Open items carried past the phase: #45 (slicing patterns, `for`,
slice methods), #49 (reference and half-open range patterns), #51 (two benchmark gaps),
#58 (deref coercion), #92, #94, #95, and let chains (#86, since landed, decision 79).

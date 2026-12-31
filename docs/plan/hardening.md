# Hardening pass (between Phases 4 and 5) and the nightly runs after it

Part of [PLAN.md](../PLAN.md).

Pulled forward from Phase 10 once the pipeline ran end to end: the hand-written corpora
were the only thing constraining four stages, and the next phase doubles the language
surface. Work and verification are the same thing here; see `docs/TESTING.md`.
- Random program generator for the Phase 4 subset (`crates/sabiko_testgen`), applied to
  both rustc oracles (compile-time verdicts, run-time output and exit codes) for a seed
  range per CI run and thousands of seeds nightly.
- Determinism and idempotence properties of the pipeline over generated programs.
- Panic messages compared against rustc in the run-time differential tests.
- Whole-pipeline fuzzing: libFuzzer targets over arbitrary text and token soup, a nightly
  budget, and a stable-Rust no-panic property over corpus mutations on every CI run.
- IL snapshots assembled and verified, not just compared.
- Mutation testing with `cargo mutants` on the borrow checker, type checker and backend;
  survivors triaged, tests added for the real gaps, scores recorded with thresholds.

## Status: complete (2026-10-19)

Status (2026-10-19): **complete.** Generator (`sabiko_testgen`): 800 seeds across two
ranges agree with rustc on verdicts, output, exit codes and panic messages; the only
construct it still avoids is the implicit two-phase reborrow of a `&mut` local in argument
position (`Use(m, m.Field)`), which Sabiko rejects and rustc accepts (known gap since Phase
3, waits for methods). Fuzzing: three libFuzzer targets, no crashes after the three
never-type fixes it found; the proptest no-panic suite runs 256 cases per property on every
CI job and 4096 nightly. Mutation scores: borrowck 90.5%, codegen 95.5%, types 98.5%, with
thresholds enforced nightly. Nine compiler bugs were found and fixed in total (see
`docs/TESTING.md`); the largest fix makes MIR building copy place operands into temporaries
at operand-evaluation time, as rustc does (decision 36), which repaired a miscompile and
three false rejections at once.

## First nightly run (2026-10-21)

Update (2026-10-21), after the first nightly run: it measured `sabiko_types` at 66.9%, not
the 100% recorded above, so that measurement was wrong. New tests bring it to 98.5% and the
threshold moves from 99 to 98, because the six survivors are equivalent mutants (listed in
`docs/TESTING.md`; decision 40). The run's two fuzz crashes (the pretty printer's fixpoint
on a malformed attribute, a const-eval panic on an error-typed operand) are fixed, as are
three bugs the new tests found: `f32` constants computed without rounding (a miscompile),
casts giving their type to integer variables instead of only to literal operands, and
`<<=`/`>>=` accepting floats. Each has a regression test. The fuzz job had never built its
targets (`cargo fuzz build` ran on the pinned stable toolchain); it now uses `+nightly`.

## Second nightly run (2026-10-21)

Update (2026-10-21), after the second nightly run: two more bugs, both fixed with
regression tests. Borrowing a diverging operand (`&break 4;`, `let q = &loop {};`) panicked
MIR validation, and a struct literal in the block of an `if` nested in a `while` condition
was rejected by the parser. Known gap left by the first: the type checker types `&e` as `!`
when `e` diverges, where rustc types it `&!`. Sabiko therefore accepts some programs rustc
rejects (`let q: &Point = &loop {};`, `Pass(&return 1)`, `fn Main() { &mut loop {} }`) and
rejects one rustc accepts (`*&mut return 9`, E0309). None of these miscompiles, since the
code after the borrow is unreachable. Typing it `&!` needs the backend to handle `&!`
locals, which it rejects today (E0500).

## Third nightly run (2026-10-22)

Update (2026-10-22), after the third nightly run: the fuzzer overflowed the stack on
`let r; r = &r;`, which unified a type variable with a reference to itself; unification now
has an occurs check (E0300, cyclic type of infinite size). The nightly runs measure
`sabiko_borrowck` at 94.0% (267 of 284 viable), not the 90.5% (267 of 295) recorded from a
local run: the same mutants are killed, and 11 survivors are unviable in CI. Its threshold
moves from 90 to 93.

## Fourth nightly run (2026-10-25)

Update (2026-10-25), after the fourth nightly run: the parser fuzzer overflowed the stack on
~1900 nested blocks. The parser had no nesting limit, and in a debug build the whole
parser alone overflowed a test thread's 2 MiB at 75 nested blocks. Nesting is now limited to
256 levels (fatal E0109, decision 41), and the driver runs the pipeline on a 64 MiB thread;
`crates/sabiko_driver/tests/nesting.rs` compiles every kind of nesting at the limit and one
past it. The same run's slow units (`&&&…&&1`) came from the type checker resolving types in
time roughly quartic in their depth (11 s for 255 `&` in debug); resolution is linear now.

## Type-checker gaps left by Phases 2 to 4 (#16, #21, #17)

Update (2026-10-29), type-checker gaps left by Phases 2–4 (#16, #21, #17): comparisons
between references (all six operators, with rustc's `&`/`&mut` mixing rules) type-check and
compare the referents; MIR reborrows each operand as a shared temporary and dereferences it
after both operands ran, as rustc's `PartialEq::eq(&l, &r)` does, and the generator produces
such comparisons. One verdict gap remained: rustc's borrow of a reference *variable* used
as an operand (`r == { r = &y; r }`), since closed by a shallow fake borrow (decision 63).
Non-BMP `char` literals are
the type checker's E0318 instead of a codegen E0500. The borrow of a diverging expression is
typed `&!` as in rustc, `&!` locals get no storage (decision 44), and a block with a tail is
typed by its tail even after a diverging statement; together these close the four known
divergences listed above.

## Borrow-checker and infrastructure gaps (#20, #23, #22)

Update (2026-10-29), borrow-checker and infrastructure gaps (#20, #23, #22): the
signature-elision check (E0416) runs per function from the signature, independently of
whether the body type-checked, so it appears next to body errors as rustc's E0106 does;
when any body has errors, borrow checking is still skipped for every body. A `&mut T`
passed where a `&T` is expected is now a shared reborrow (`&*r`), as in rustc: the old
mutable reborrow made Sabiko reject `F(&*r, r)`, which generated programs found.
Verification gains a property that the borrow-check verdict does not change when adjacent
independent statements are swapped; rustc judges every reordered program and borrow-clean
ones must run like the original, so the independence analysis is itself tested. Phase 0's
`deny.toml` is in place: licences, bans and sources on every CI run, advisories nightly
(decision 45).

## Benchmarks (decision 50)

Update (2026-10-29), benchmarks (decision 50): `benchmarks/` compares six Sabiko programs
with the same algorithms in hand-written C# (rustc as a reference) nightly, in
whole-process and in-process modes, reporting time, peak RSS and allocations with
p50/p90/p99 over 100 samples after warmup; allocations are gated against
`benchmarks/allocation-baseline.json`. Steady state is within about 6% of C# except
recursive fibonacci (1.39x); start-up is 1.6–3.8x C# on call-heavy programs because the IL
is temporary-heavy and an early-placed return block makes the JIT see a loop, and #28's
explicit checks slowed debug-build start-up further. The codegen fixes are #29.

## Nightly runs 11 and 12 (2026-10-31)

Update (2026-10-31), after nightly runs 11 and 12: drop elaboration emitted the entry
block's argument drop flag writes in `HashMap` order, so the IL differed between two
compilations of the same program (generated-determinism seed 891); the drop paths are a
`BTreeMap` now. The reorder property swapped a write into part of a value with drop glue
past a statement that may panic, which the unwind's `drop` observes (seeds 438 and 498, a
bug in the property's independence analysis, not the compiler). The three mutation scores
had dropped below their thresholds, mostly through tuples; new tests bring them to 94.9%,
95.6% and 98.8% (`docs/TESTING.md`), and one survivor listed as equivalent turned out to
be killable.

## Nightly run 18: sharded mutation testing (#64, decision 67)

Update (2026-11-06), after nightly run 18 (decision 67, #64): `sabiko_types`'s mutation
job had tested 827 of its 1209 mutants (634 the night before) when it hit its 180-minute
limit, and `sabiko_codegen` took 137 minutes. The run also showed
that cargo-mutants' baseline tests only the mutated package, so each mutant's test
timeout was the 60-second floor, shorter than the suites it runs: every codegen mutant
that the fast tests missed was cut off in `generated` and counted as caught. The nightly
now passes an explicit 300-second test timeout and runs each crate as four shards; a score
job judges each crate on the four shards' combined counts (`docs/TESTING.md`). The first
sharded run (run 20) took at most 69 minutes per shard and measured `sabiko_borrowck` at
94.8%, `sabiko_codegen` at 95.2% (32 survivors that the 60-second limit had counted as
timeouts) and `sabiko_types` at 98.4%.

## Nightly run 20 (2026-11-06)

Update (2026-11-06), after nightly run 20, the first with that timeout: `sabiko_codegen`
measured 95.2% (640 of 672 viable), just above its threshold of 95. Of the 32 survivors,
seven changed the IL of corpus or generated programs and now have killing tests. Two of
them miscompiled a shape no test reached: a two-way branch whose targets both come
before it in the layout (`if c { continue; }` ending a loop body) fell through into the
next block (`run/control/branch_targets`). The other five change only the IL (the IL
fixture `edge_shapes`). The remaining 25 are equivalent (`docs/TESTING.md`). That is 647
of 672, 96.3%, and the threshold stays at 95, which leaves room for eight new survivors.

## Nightly run 18: evaluation order of aggregates (#63, decision 66)

Update (2026-11-06), after nightly run 18 (decision 66, #63): generator seed 960 failed the
run and reorder-run properties on an assignment of an array through an empty slice,
`d[7 % d.len()] = [..]`. MIR building used to evaluate the whole array into a temporary
before the place, so the panic in `%` dropped the array's elements in element order. rustc
evaluates the elements, then the place, and only then builds the array in it, so it drops
the elements as separate temporaries, in reverse. An array, repeat or tuple on the
right-hand side of an assignment is now built in the place after the place is evaluated, as
in rustc. A struct or variant literal is still built first, which is also rustc's order.
`run/drops/unwind_assign_{array,tuple,struct}.sabi` pin the three shapes. The MIR of
`p = (p.1, p.0 + p.1)` loses one temporary.

## Benchmark trend (decision 68)

Update (2026-11-07), benchmark trend (decision 68): the nightly benchmark reports used to
live only in job summaries and 90-day artifacts. On Mondays the nightly benchmarks job now
also appends each benchmark's p50s to `benchmarks/results/history.json` with
`benchmarks/trend.py` and commits it with `benchmarks/results/trend.svg`: Sabiko/C# ratios
over time, steady state and end to end, in both configurations, as a geometric mean and per
benchmark. The other nights commit nothing. Gaps: no alert on a time regression (time is
still never gated), and the history starts with the first weekly run, so the earlier
hand-measured reports (`results/latest.md` and the paragraphs above) are not in it.

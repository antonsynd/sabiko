# Mutation testing

Part of [TESTING.md](../TESTING.md).

`scripts/mutants.sh [--shard k/n] [crate...]` runs `cargo mutants` (configuration in
`.cargo/mutants.toml`) on `sabiko_borrowck`, `sabiko_codegen` and `sabiko_types`, testing
each mutant with the suites that exercise the crate, and fails when a crate's score drops
below its threshold. Scores and the list of known equivalent mutants are in the mutation logs
(`mutation-log-*.md` in this directory);
the nightly workflow runs it and uploads `mutants.out`.

Setup: `cargo install cargo-mutants --locked --version 27.1.0` (the version the nightly
pins: the script reads its `mutants.out` files) and `cargo install cargo-nextest --locked
--version 0.9.155`, which runs the tests
([below](#the-order-of-the-tests-315-decision-139)), then `source tools/env.sh` and export
`SABIKO_REQUIRE_DOTNET=1` so the .NET suites fail rather than skip (a skipped suite lowers
the `sabiko_codegen` score). The script runs on macOS's stock bash 3.2 and, when rustup is
installed, puts the pinned toolchain's `bin/` first on `PATH`, so a Homebrew `cargo` does
not replace the pinned toolchain for the builds and tests cargo-mutants runs. It mutates
sources in place for hours: do not edit or build in `crates/` while it runs, and run fuzzing
from a separate `git worktree`.

The thresholds are 93% for `sabiko_borrowck`, 95% for `sabiko_codegen` and 98% for
`sabiko_types` (`minimum_score` in the script).

State on 2027-01-01 (nightly run 77): `sabiko_borrowck` is at 93.0%, its minimum, before the
tests of the [January log](mutation-log-2027-01.md), which kill or settle all 45 survivors.
`sabiko_types` and `sabiko_codegen` lost shards to the 150-minute job limit, as in run 76, so
neither has a current score (#315). The same in run 78; decision 139 is the answer.

## Timeouts and shards

Each mutant's tests get an explicit `--timeout` (600 seconds,
`test_timeout` in the script; `MUTANTS_TEST_TIMEOUT` overrides it), beside each test's own
limit ([below](#the-order-of-the-tests-315-decision-139)). cargo-mutants' own limit scales
its baseline test run, and that run tests only the mutated package, not the `--test-package`
suites. Before nightly run 18 (2026-11-06) the nightly runs used that limit: the
`sabiko_codegen` baseline took 9 seconds, so the limit was the 60-second floor of
`.cargo/mutants.toml`, while a mutant's full suite takes over a minute (`differential_run`
alone takes 30 seconds). The 44 codegen "timeouts" of run 18 were mutants that the fast
tests did not kill: 37 were cut off in `generated`, before `interop` and `run_pass` ran, and
7 hung in `layout`. A timeout counts as caught, so a real survivor among them would have
been counted as killed. Applied by hand, the one checked (`||` as `&&` in
`payload_type_name`) is killed by `interop`. The nightly workflow runs each crate as
round-robin shards (`scripts/mutants.sh --shard k/n <crate>`, one runner each, no verdict
per shard): four for `sabiko_borrowck` and `sabiko_codegen`, and for `sabiko_types` eight
from run 25 (2026-11-10) and twelve since decision 108
([below](#the-time-budget-165-decision-108)). At run 25 its 1786 mutants took up to 2h18m
per shard of four and one shard ran into the 150-minute job limit (#125). A `mutants-score`
job then judges each crate on the counts of all its shards' `mutants.out` directories
(`scripts/mutants.sh --score <crate> --shards n <dir>...`) and fails when a shard's results
are missing or incomplete (see below). The longer timeout let three codegen mutants exhaust
a runner's memory (run 19): `next += 1` as `next *= 1` in the worklist loops of
`drop_glues`, `inline_array_structs` and `byref_tuple_structs` never advances, so the
backend emits the first entry forever. `.cargo/mutants.toml` excludes those three; they hang
every test that reaches them, so they are killed, not survivors. Unsharded, run 18 took 137
minutes for `sabiko_codegen` (685 mutants), and `sabiko_types` had tested 827 of its 1209
mutants (634 on 2026-11-05) when it hit the job's 180-minute limit, at 12.6 rather than 7.5
seconds each.

## Incomplete results and runaway mutants (#165)

Incomplete results and runaway mutants (#165). From nightly run 27 (2026-11-12, after
#154 made every compilation about five times slower, #153) most `sabiko_types` and
`sabiko_codegen` shards were cancelled at the 150-minute limit, yet `--score` passed
`sabiko_codegen` on the 468 to 585 of its 720 mutants that had finished: a cancelled
shard still uploads its `mutants.out`, and the score only checked that each had an
`outcomes.json`. Now the script compares, for each `mutants.out`, the mutants
cargo-mutants was given (`mutants.json`, written before the baseline) with those that
have an outcome (`total_mutants` in `outcomes.json`, which cargo-mutants 27 rewrites after
every mutant), and a shard run or `--score` fails with "shard k finished m of n mutants",
printing the counts of what finished but no verdict. A shard run also fails when
cargo-mutants exits with 1 (an error or an interruption) or 4 (the unmutated tree fails
its tests: the script took 4 for "unviable" before and passed such a shard). A
`mutants.out` without a readable `mutants.json`, or whose `total_mutants` is not a count
no larger than that list, fails as well; a missing `outcomes.json` counts as 0 tested (a
shard cancelled during its baseline), or as complete for an empty shard. cargo-mutants is
pinned to 27.1.0 in the nightly, the version whose files and exit codes this reads.
Two `sabiko_types` shards lost their runner mid-shard night after night, to two mutants
that grew a test binary to 11 GB in under three minutes, long before the 300-second test
timeout. `<=` as `>` in `select_trait_item`'s padding loop (`while args.len() <= n`)
pushed inference variables forever for a trait without parameters; the padding is now a
`saturating_sub` and an `extend`, with no loop condition to mutate. `==` as `!=` in
`strongly_connected_components` (the supertrait cycle check) re-entered visited nodes
forever; a `debug_assert!` that the Tarjan stack never outgrows the graph now panics in
the first step past the bound, and a unit test on a cycle reaches it in the crate's own
tests. Applied by hand (2026-11-17), the new padding's two mutants (`n + 1` as `n - 1`
and `n * 1`) fail `differential` within 35 seconds, and the Tarjan mutant fails
`no_panic` after 131 seconds (the test binaries before it take that long) with under
0.4 GB resident in all, where it reached 11 GB before. The old padding mutant, put back
by hand under a 4 GiB cap, aborted `differential` with a failed allocation 30 seconds
in. The other padding loops cannot run away: `lower_trait_args`
truncates its arguments first, `usefulness.rs`' `ids` loop's `<` as `>` is excluded, and
`out.len() < tys.len()` is test code, which cargo-mutants does not mutate. The log names
such a mutant now: the script passes `--caught --unviable`, so every finished mutant is
printed, where only the missed and the timed-out ones were and the last line was 12 to
25 mutants before the killer. And each test process runs under `prlimit --as`
(`MUTANTS_MEMORY_LIMIT_GIB`, 0 turns it off; 8 GiB until decision 139, now 3, and 4 for
`sabiko_codegen`), set as cargo's target runner
so that it covers the test binaries and the `sabikoc` and `dotnet` processes they start
but not the `rustc` and linker that build a mutant, whose failure would count it as
unviable: a test that reaches the cap aborts on a failed allocation, which counts as
caught, instead of taking the runner down. Measured on the unmutated tree, the largest
Rust test binary peaks at 1.8 GiB of address space (under 0.1 GiB resident) and every
suite of the three crates passes under the cap; `dotnet` reserves 54 GiB of address
space uncapped and sizes its reservation to the limit. Core dumps are off under the cap.
The cap is per process, not per run. nextest gives each test a process, so a runaway
that every test reaches runs in four at once on a runner; the caps are a quarter of its
16 GB or less for that reason. `sabikoc`'s suites run up to eight `sabikoc` and `dotnet`
processes at once (`parallel_map`), each allowed the full cap, so a `sabiko_codegen`
runaway reached only through them could still exhaust a 16 GB runner. A cap on the whole
run, a cgroup's `MemoryMax` (`systemd-run --scope -p MemoryMax=…` around `cargo
mutants`), is a possible follow-up once it is shown to work non-interactively on a
GitHub ubuntu runner (it needs a user systemd instance or `sudo`).
Without `prlimit` (macOS) the tests run uncapped, with a warning. The time budget (part 1
of #165): since #153 (decision 98) a `sabiko_types` mutant's test command (`cargo test -p
sabiko_types -p sabiko_driver -p sabiko_mir -- --test-threads=2`) takes 91 to 109 s on the
development machine under load, against 151 to 167 s before; the shard counts are judged
after the next nightly.

## The time budget (#165, decision 108)

The time budget, again (2026-11-25, decision 108). Nightly runs 34 to 39 cancelled all
eight `sabiko_types` shards at the limit every night: #186 to #188 brought the crate to
2577 mutants (322 per shard), of which 68 to 72% finished. Over run 39's finished
mutants a shard spent 19.3 runner-hours, so the whole crate needed about 27 against the
20 that eight shards of 150 minutes give. Most of it was tests, not builds or timeouts:
1543 caught mutants took 756 minutes of tests (median 23 s, but 60% of them ran 50 to
90 s, killed only by a late test binary), 107 missed ones 121 minutes, and the 17
timeouts 85 minutes. Cargo runs the test binaries one after another, and three of them
compiled their whole corpus on one thread: `no_panic`'s `unmodified_corpus_never_panics`
(1705 files, twice each: 45 s of the 85), `differential` (rustc on 799 programs, then
Sabiko on them, 19.5 s) and `run_corpus` (8.7 s). They now compile in parallel
(`parallel_map` in `crates/sabiko_driver/tests/common`), and `differential` caches
rustc's answers ([oracles](oracles.md)), which cannot change under a mutant. Measured on the
development machine (four cores), the mutant test command takes 34 s where it took 85 s
(`no_panic` 11 s, `differential` 2.2 s with a warm cache and 6.8 s cold, `run_corpus`
2.5 s). `sabiko_types` then ran as twelve shards with a test timeout of 150 s, still
four times the slowest passing run measured on a runner. The `sabiko_borrowck` mutants
run the same `sabiko_driver` suites and get faster too.

## The order of the tests (#315, decision 139)

Nightly run 78 (2027-01-02) cancelled all twelve `sabiko_types` shards, which had tested 44
to 92% of their 309 mutants, and two of the four `sabiko_codegen` ones. Its job logs
give the build and test time of every mutant that finished. For the 2393 of `sabiko_types`:

| | Mutants | Tests, minutes | Median test time |
| --- | ---: | ---: | ---: |
| Caught | 1918 | 1064 | 13 s |
| Missed | 136 | 226 | 85 s |
| Timeout | 37 | 92 | 150 s |

Building took another 376 minutes, 10 seconds for each mutant, most of it linking twenty test
binaries with their debug information. That is 44 seconds a mutant, so the 3707 needed 45
runner-hours of the 30 there were. 616 caught mutants ran for 40 seconds or more and took 884
of the 1064 minutes: the binary that caught them came late. `cargo test` runs the
binaries by package and name, so `ui` came after the 30 seconds of `no_panic`, and the unit
tests of `sabiko_types`, 88 tests in under a second, came after everything else.

Now cargo-nextest runs the tests, with the `mutants` profile of `.config/nextest.toml`
(`NEXTEST_PROFILE`, set by the script):

- The quick tests of every crate go first, four at a time. The slow ones follow by
  `priority`: the IL snapshots, `ui`, then the suites that run or compile a corpus, then the single tests that
  take seconds, and last the ones that catch little that the others do not
  (`differential_run`, `no_panic`'s `unmodified_corpus_never_panics`).
- The first failure ends the run.
- A suite that compiles its corpus on every core has the machine to itself.
- Each test has its own limit: 60 seconds, 120 for the corpus suites, 240 for the three
  slowest. The longest passing times on four cores are 10, 10 and 44 seconds. A mutant that
  loops stops there instead of at `--timeout` and **counts as caught, not as a timeout**;
  `mutants.out/log` says `TIMEOUT` and names the test.

The script also builds without debug information (`CARGO_PROFILE_DEV_DEBUG=0`) and
incrementally (`CARGO_INCREMENTAL=1`): the nightly's toolchain action turns that off, and a
mutant's build then takes 9 seconds instead of 5. Four suites that used one core use them
all: `ui` takes 3 seconds (9 before), `validate_corpus` 9 (15), and codegen's `layout` 8 (34)
and `snapshots` 4 (6).

Before the mutants, the script runs all their suites on the unmutated tree. cargo-mutants'
own baseline tests the mutated package only, so a broken suite of another crate used to
count every mutant as caught.

Measured through the script on the development machine (four cores), on random shards:

| Crate | Mutants | Seconds each | Nightly 78, seconds each | All mutants, runner-hours |
| --- | ---: | ---: | ---: | --- |
| `sabiko_types` | 31 | 9 | 44 | 45 before, about 11 now |
| `sabiko_codegen` | 17 | 18 | 47 | 9 before, about 4 now |
| `sabiko_borrowck` | 13 | 7 | 14 | 3 before, about 1.5 now |

(The estimate for `sabiko_types` allows for as many survivors as run 78 found, 6.5% of the
mutants that build, and for its 3955 mutants after #369. Runners differ: the next nightly
tells.) A mutant that survives costs most, 65 seconds in `sabiko_types` and 130 in
`sabiko_codegen`, so tests for survivors make the run shorter too.

The verdicts are the same. Run 78 had tested 26 of the 30 sampled mutants of `sabiko_codegen`
and `sabiko_borrowck`, whose sources have hardly changed since, and each got the same verdict.
The eight `sabiko_codegen` timeouts of run 78 are all caught: two in a second, and six by the
60-second limit of a test. Those six loop: their logs show a test that passes in seconds stuck
at its limit.

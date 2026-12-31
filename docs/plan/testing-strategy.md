# Verification and testing strategy

Part of [PLAN.md](../PLAN.md).

| Layer | Technique | Where |
| --- | --- | --- |
| Lexer/parser | Unit tests, `insta` snapshots, `cargo fuzz`, `proptest` round-trip | `crates/*/tests`, `fuzz/` |
| Diagnostics | compiletest-style `//~ ERROR` annotations + golden `.stderr`; error codes stable | `tests/ui/` |
| Type and borrow checking | Must-reject and must-accept pairs; differential vs `rustc` on the shared subset | `tests/ui/`, `tests/differential/` |
| MIR | Validator pass after every transformation (debug builds); `--emit=mir` snapshots | `sabiko_mir` |
| Codegen | `.il` golden snapshots, assembled and verified; `ilverify` on every artifact | `crates/sabiko_codegen/tests`, CI |
| Runtime behaviour | Run-pass stdout comparison; panic reports and exit codes; differential runs against `rustc`, drop order included | `tests/run-pass/`, `tests/differential/run/` |
| Memory model (Phase 7, not written) | Live-allocation counters, no-GC-region runs, RSS bounds | `tests/run-pass/memory/` |
| Interop | C# programs built with `csc` against a Sabiko library; planned for Phase 8: the other direction, IL inspection for zero marshalling, layout equality | `tests/interop/` |
| Compiler robustness | Whole-pipeline fuzzing (libFuzzer nightly, proptest on every run); generated-program differential and determinism properties; `cargo mutants` on checker and backend crates | `fuzz/`, `crates/sabiko_testgen`, `crates/sabiko_driver/tests/no_panic.rs`, nightly |
| Regressions | Every fixed bug adds a test in the matching layer | all |

CI gates (every PR): fmt, clippy, `cargo deny`, unit tests, UI/codegen/run-pass suites on
Linux, Windows and macOS, `ilverify` clean, differential suite, a small generated-program
seed range. Nightly (`.github/workflows/nightly.yml`): fuzzing budget, thousands of
generated seeds, mutation testing, benchmarks; Monday's nightly records the benchmarks'
trend (`benchmarks/results/trend.svg`, decision 68). [TESTING.md](../TESTING.md) describes
every layer and how to update its expectations.

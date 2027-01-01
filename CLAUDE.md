# Sabiko: notes for Claude Code

Sabiko is a Rust-inspired language compiling to verifiable .NET CIL. The compiler is a Rust
workspace (`crates/`), the runtime library is C# (`runtime/`), and the .NET toolchain lives
in `./tools` (gitignored, installed by `scripts/setup-dotnet.sh`).

## Documentation

`docs/{PLAN,SPEC,DECISIONS,TESTING}.md` are short indexes; the text is in `docs/plan/`,
`docs/spec/`, `docs/decisions/` and `docs/testing/`. Read the index, then only the part you
need.

- `docs/PLAN.md`: where the project stands, and a file per phase and topic with its status
  entries.
- `docs/SPEC.md`: the language as implemented, by section, and what is not supported yet.
- `docs/DECISIONS.md`: numbered decisions, about ten per file. A new one is a `## N. Title`
  section in the last file of `docs/decisions/` and a row in the index.
- `docs/TESTING.md`: every test layer and how to update its expectations.

Keep the index files short. When a part passes about 40 KB, split it by topic and link the
new file from its index. Keep the index paths and section numbers: diagnostics, tests and
decisions refer to them.

## Commands

```sh
scripts/setup-env.sh [--dotnet 10|11] [--check]  # fresh machine: rustup + pinned toolchain, cargo-deny, then setup-dotnet.sh (.NET 11 by default)
scripts/setup-dotnet.sh && source tools/env.sh   # ilasm, ILVerify, ref assemblies, csc, builds Sabiko.Runtime.dll
cargo build --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings   # pedantic lints are on; CI fails on any warning
cargo test --workspace
cargo run -q -p sabikoc -- file.sabi --emit=exe -o out/x.dll && dotnet out/x.dll
cargo run -q -p sabikoc -- file.sabi --emit=mir|mir-elaborated|il|ast|pretty|tokens
scripts/build-runtime.sh      # after editing runtime/Sabiko.Runtime/*.cs
scripts/check-runtime.sh      # pins the runtime's formatting and panic behaviour
cargo install cargo-deny --locked --version 0.20.2
cargo deny check              # deny.toml: licences, bans, sources (CI) and advisories (nightly)
python3 benchmarks/run_benchmarks.py [--smoke] [name...]   # Sabiko vs C# runtime/memory (nightly)
```

CI (`.github/workflows/ci.yml`) runs fmt, clippy, build and test on Linux, macOS and Windows
with the .NET 10 toolchain installed and `SABIKO_REQUIRE_DOTNET=1`, so the run-pass and
run-time differential tests must run there, not skip; a Linux job builds and tests again on
.NET 11, whose ILVerify is stricter. Run all four checks before pushing.
A separate Linux job runs `cargo deny check licenses bans sources`; run it when you add or
update a dependency (a new licence must be added to `deny.toml`'s allow list on purpose).

## Tests and how to update expectations

- UI golden tests: `tests/ui/<stage>/*.sabi` with `//~ ERROR Exxxx msg` annotations and
  `.stderr` files; the directory selects `--stop-after`. `BLESS=1 cargo test -p
  sabiko_driver --test ui` regenerates; review the diff.
- Snapshot tests (insta): MIR in `crates/sabiko_mir/tests`, IL in
  `crates/sabiko_codegen/tests`. `INSTA_UPDATE=always cargo test -p <crate>` accepts;
  delete stray `.snap.new` files.
- Run-pass: `tests/run-pass/**/*.sabi` + `.stdout` (and `.stderr` for a program that
  panics), `//@ exit-code: N`, `//@ release`.
  `BLESS=1 cargo test -p sabikoc --test run_pass` writes `.stdout`; read the output and
  check it against Rust semantics, there is no oracle.
- Differential against rustc: `tests/differential/` (compile-time verdicts, `ok_`/`err_`
  names) and `tests/differential/run/` (both compilers build and run the program; stdout and
  exit code must match). Every program must be valid Rust too; the harness prepends a
  prelude defining `Print`, `PrintLine`, `Panic` and `fn main() { Main() }`.
- Interop: `tests/interop/<name>/`, a C# program against a Sabiko library;
  `BLESS=1 cargo test -p sabikoc --test interop` writes `expected.stdout`.
- Generated programs: `crates/sabiko_testgen` + `crates/sabikoc/tests/generated.rs`;
  `SABIKO_GENERATED_SEEDS=400 SABIKO_GENERATED_BASE_SEED=<n>` scales a run; a failure prints
  the seed and the program. A construct the generator must avoid gets a TODO naming the bug.
- Property tests: `PROPTEST_CASES=4096 cargo test -p sabiko_driver --test no_panic`.
- Fuzzing (nightly Rust): `scripts/fuzz.sh pipeline 600`; crashes land in `fuzz/artifacts`.
  Setup for fuzzing and mutation testing, and the Homebrew `cargo`-shadows-rustup pitfall,
  are in `docs/testing/fuzzing.md` and `docs/testing/mutation-testing.md`.
- Mutation testing: `scripts/mutants.sh sabiko_borrowck` (slow; thresholds inside);
  triage survivors into tests or the equivalent mutants of the latest
  `docs/testing/mutation-log-*.md` (and `.cargo/mutants.toml`).
- Hand-built MIR unit tests for the borrow checker live in `crates/sabiko_borrowck/tests`.
- Benchmarks (nightly): `benchmarks/<name>/bench.sabi` + `bench.cs`, same output; see
  `benchmarks/README.md`. The nightly fails when a Sabiko benchmark allocates >10% over
  `benchmarks/allocation-baseline.json`; `python3 benchmarks/allocation_gate.py update
  --results <run_benchmarks.py --json output>` changes it, deliberately.
- Generator coverage thresholds (`crates/sabiko_testgen/tests/validity.rs`) are set by rule:
  75% of the smallest of ten 500-seed windows. After changing what the generator draws, run
  `scripts/measure_coverage.py` and update them, and the table in
  `docs/testing/coverage-thresholds.md`, from its output; do not hand-pick.
- `docs/TESTING.md` describes every layer; CI runs the fast parts on every push, the
  nightly workflow runs fuzzing, thousands of generated seeds and mutation testing.

## Architecture (one crate per stage)

`sabiko_lexer` → `sabiko_parser` (AST in `sabiko_ast`) → `sabiko_resolve` (DefId/LocalId
side tables; builtins `Print`/`PrintLine`/`Panic` appended after user items) →
`sabiko_types` (inference, item signatures, const eval) → `sabiko_mir` (rustc-like MIR:
build, validate, simplify, pretty) → `sabiko_borrowck` (mutability, init, moves, Polonius
loans) → `sabiko_codegen` (textual IL) → `sabiko_driver` (pipeline, `Options`) → `sabikoc`
(CLI, drives `ilasm`). `library/core/*.sabi` is the prelude (`Option`, `Result`, slice
methods, integer `pow`, `From`/`Into`, the comparison and operator traits), written in Sabiko, compiled
into `sabikoc` and appended to every program (decision 90); it resolves in its own namespace
and its bodies are borrow-checked once, by a `sabiko_driver` test, not per compilation.
Harnesses reach the front end through `sabiko_driver::parse_and_resolve`. Diagnostics and
error codes are in `sabiko_diagnostics`: E00xx lexer, E01xx parser (E0107 = not yet
supported syntax), E02xx resolve, E03xx typeck, E04xx borrowck, E05xx codegen (E0500 = not
yet supported by codegen), E06xx rustc's constant-propagation lints on MIR (E0600
`arithmetic_overflow`, E0601 `unconditional_panic`, only with `--emit=il|dll|exe`, `sabikoc
-A <lint>` allows), E0900 internal.

## Conventions

- Language: PascalCase items and fields, camelCase locals and parameters; `.sabi` files;
  Sabiko stays a syntactic subset of Rust so rustc can be the oracle.
- The MIR validator runs after every pass (debug builds panic on a violation).
- Only emit IL that passes ILVerify; the single ignored error is `ReturnPtrToStack`
  (decision 30). Never silently miscompile: unsupported constructs are E0500 errors.
- Keep the plan current: a status entry goes in the `docs/plan/phase-*.md` file of its
  phase and topic, and "Where the project stands" in `docs/PLAN.md` changes with it. Change
  the matching `docs/spec/` file with the language. A known gap is a GitHub issue.
- Toolchain is pinned in `rust-toolchain.toml`; match the version in CI.

## Pull requests and reviews

Every change lands on `mainline` through a pull request, never by a direct push. Before it merges, every pull request, however small, has had:

1. `/simplify` on its diff
2. `/code-review` on its diff
3. a read-only review of its diff by GPT-Sol through the Codex CLI: `codex exec -s read-only` with the newest `*-sol` model. It never holds a pull request up: if Codex is out of usage, not installed or not logged in, record that and go on.

Settle the findings, then record the reviews in the message of the last commit, with the other trailers and one line each. If there is nothing left to commit, use `git commit --allow-empty`.

```
Review-Simplify: done; 2 applied, 1 declined
Review-Code: done; 3 found, 3 fixed
Review-Codex: done; gpt-6.2-sol; no findings
```

- Without Codex, the last line is `Review-Codex: unavailable; out of usage` (or whatever the reason is).
- Write `done` only for a review that ran on this change. A later commit that changes a file makes the lines stale; a clean merge of `mainline` does not. The squash message has to keep them: copy them into it.
- **Only the owner can skip a requirement**, each time in their own words. Never skip one on your own judgement; ask. Record it as `Review-Skip: simplify, codex-review; owner: "typo, just merge it"`. The names are `simplify`, `code-review`, `codex-review` and `pr` (a direct push to `mainline`). Like the other lines, it covers the change up to its commit, and only this pull request.
- `.claude/hooks/review_gate.py` holds this, as a Claude Code hook and in `.github/workflows/review-gate.yml`. The hook refuses changes to `mainline` outside a pull request and merges without the lines, and has the owner confirm each skip when it is pushed. It reads commands as they are written, so push and merge in plain commands. Don't work around it. The file is the same in all of the owner's repositories.
- What was skipped: `git log --grep='^Review-Skip:' --format='%h %s%n%(trailers:key=Review-Skip)'`

## Working through issues

- The default branch is `mainline`. One PR per issue or coherent part, squash-merged with a
  title like "Short description (#issue, decision N) (#PR)". `Closes #N` only when the issue
  is completely done, otherwise `Part of #N`.
- Take the next free decision number on `origin/mainline` when you write the row, and
  re-check it after merging `mainline` in; parallel PRs collide on `docs/DECISIONS.md`, the
  last file of `docs/decisions/` and the current phase's files, and little else.
- A bug outside the PR's scope gets an issue with a minimal reproducer and rustc's verdict,
  and a `TODO(#N)` where the generator must avoid it. It is fixed in its own PR unless the
  current one cannot land without it.
- The `/code-review` of a PR is done by a fresh agent that did not write it (`/code-review
  high <PR>`); ask it to compare small programs against rustc as well as read the diff.
  Review the fix round again when it changes a design (it has introduced crashes before).
  Then merge on green CI: Linux, macOS, Windows and the .NET 11 job.
- rustc is the oracle at every step: build a table of rustc's verdicts for the construct
  before changing the compiler, and turn it into differential tests. "Sabiko accepts what
  rustc rejects" is a soundness bug; "Sabiko reports a lint rustc does not" breaks the lint
  policy; an internal error (E0900 or a panic) is never an acceptable answer to user input.
- Agent worktrees (`.claude/worktrees/`, gitignored) have no `tools/`: `source` the main
  checkout's `tools/env.sh` (its paths are absolute), symlink `tools` if a script wants
  `./tools`, and build the runtime into the worktree's own `tools/runtime` (or set
  `SABIKO_RUNTIME_DIR`) when a PR changes `runtime/`. Each worktree's `target/` is 4 to 7
  GB; delete it when the work is merged. Two heavy cargo jobs at once is the limit on a
  4-core machine.
- The nightly (03:17 UTC, on `mainline`) is where mutation scores, fuzzing and thousands of
  generated seeds run. Check its result the morning after a merge; a failure there is an
  issue to file, not noise. Known: the `sabiko_types` mutation shards, and some of
  `sabiko_codegen`'s, run into the 150-minute job limit (#315), so an incomplete score there
  is not a new failure.

# Oracles

Part of [TESTING.md](../TESTING.md).

## rustc as the oracle

Sabiko is a syntactic subset of Rust, so `rustc` is a free second implementation.

- Compile-time verdicts (`crates/sabiko_driver/tests/differential.rs`): every program under
  `tests/differential/` except `run/` is compiled by both; the verdicts must agree: accept,
  or a borrow-family error. Any other error on either side fails the test. `ok_` files must
  be accepted and `err_` files rejected by both. rustc's exit status and stderr are cached
  under `target/tmp/differential-rustc/<rustc>/`, keyed by the rustc binary's path, `rustc
  -vV`, the arguments, the crate name and the whole program (all compared on a hit), so a
  rerun with the same rustc only runs it on programs that changed; each run removes the
  entries it did not use and other rustcs' directories. `SABIKO_DIFFERENTIAL_RUSTC_CACHE=0`
  turns the cache off, as a rustc wrapper that changes rustc's behaviour should (decision
  108).
- Run-time behaviour (`crates/sabikoc/tests/differential_run.rs`): programs under
  `tests/differential/run/` are built as executables by both compilers (in release mode,
  wrapping arithmetic, for a program with a `//@ release` line) and run; stdout and
  exit codes must match, and when both panic so must the panic report: the message and
  the location's line and column (each compiler's file name must be its own input; a
  panic inside a library function, an overflow in `pow`, must be located in each
  compiler's own library, and only its message is compared, decision 117). An
  abort (a panic in a `drop` during unwinding, decision 56) is exit code 134 on every
  platform (`common::exit_code` maps a signal to 128 + its number and Windows' fail-fast
  statuses to 134), and the first panic's report must match then too. The
  rustc prelude is appended to the program, its lints passed as `-A` flags, so that line
  numbers agree; `Panic` is `#[track_caller]` there, so it reports its call site.
- The error conversions of `?` (`crates/sabiko_driver/tests/try_conversions.rs`, decisions
  93 and 95): one function per ordered pair of a table of 38 error types, `Ok(r?)` from
  `Result<i32, FROM>` to `Result<i32, TO>`. rustc accepts exactly the pairs the test's
  `ACCEPTED` lists (checked when `rustc` runs); Sabiko must accept each of those (and a
  program calling every one of them must compile to IL) and report every other pair E0351.
- Constant-propagation lints (`crates/sabikoc/tests/const_lints.rs`, decision 73): every
  program under `tests/differential/lints/` and `tests/ui/lints/` is built to MIR by rustc
  with `arithmetic_overflow` and `unconditional_panic` denied and compiled to IL by Sabiko;
  both must report the same lints on the same lines with the same labels. On generated
  programs (property 5 of `generated.rs`) Sabiko's lints must be a subset of rustc's.

## ILVerify and the MIR validator

- ILVerify runs on every assembly the tests produce. The only ignored error is
  `ReturnPtrToStack` (decision 30).
- The MIR validator runs after every pass in the pipeline (debug builds panic on a
  violation) and over every program in the corpus (`crates/sabiko_mir/tests/validate_corpus.rs`),
  copy forwarding included; it checks that a two-phase borrow goes into a temporary one
  call reads (`validator_rejects_misused_two_phase_borrow`). The borrow checker's
  two-phase rules (#15) also have hand-built MIR tests in
  `crates/sabiko_borrowck/tests/loans.rs`, one per rule: reads and shared borrows during
  the reservation, explicit borrows, writes, moves and second reservations, the conflict at
  activation, shared borrows taken before the reservation, reservations across blocks, the
  loan after its activation and a two-phase borrow nothing activates. Copy forwarding
  (`sabiko_mir::forward`) also has hand-built MIR unit tests, one per condition, each a
  body where breaking the condition would change the value read; the run-time differential corpus (`regressions/stack_values.sabi`,
  `regressions/operand_order_sibling_call.sabi` among others) and the generated programs
  check the optimised code against rustc.

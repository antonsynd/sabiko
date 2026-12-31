# Phase 4: CIL code generation v1 and the runtime library

Part of [PLAN.md](../PLAN.md).

Work
- MIR to CIL: locals table, stack-machine lowering per statement, `ldloca`/`ldarg`/
  `ldind`/`stind`/`ldflda`/`stfld`/`initobj`, branches from terminators, `.maxstack`
  computation, `.entrypoint`.
- One static class per module for functions; structs as `sequential sealed`
  `System.ValueType`s; `Drop` scopes as `try/finally`.
- Runtime library `Sabiko.Runtime.dll` (C#): `PanicException`, `Print`/`PrintLine`
  helpers bridging to `System.Console`.
- `sabikoc` CLI: `--emit=il|dll|exe|mir`, `-o`, `--runtime-path`, calls `ilasm`.
- Panic on integer overflow in debug builds (`add.ovf`), wrap in release.

Verification
- Codegen golden tests: `.il` snapshots per construct (small, reviewable).
- Run-pass tests: compile, `ilasm`, run with `dotnet`, compare stdout to `.expected`;
  also assert exit codes for panic tests.
- `ilverify` on every emitted assembly in CI. A failure is a bug: Sabiko must only emit
  verifiable IL.
- Drop-order tests: programs printing from `drop` verify reverse order, conditional
  drops, drops during unwinding.
- Differential run-pass: programs in `tests/differential/` compiled with both `rustc`
  and `sabikoc` must print identical output.

## Status: complete (2026-10-19)

Status (2026-10-19): **complete**, with drop scopes deferred. `sabiko_codegen` lowers
the MIR to textual IL (SPEC §10): structs as `sequential` value types, functions as static
methods of a class named after the module, `in`/`ref` signatures, a stack-machine walk per
statement with Rust arithmetic semantics (checked in debug, wrapping in release; saturating
float casts; shift-amount checks), `.maxstack` computed exactly, and an entry-point wrapper
that reports an escaping exception Rust-style and exits with 101. `Print`, `PrintLine` and
`Panic` are builtins lowered to `Sabiko.Runtime`, a C# library compiled with `csc` from the
compilers-toolset package on the bare runtime (no SDK). `sabikoc --emit=il|dll|exe`, `-o`,
`--release`, `--runtime-path`, `--ilasm`. Verification: IL snapshot tests per construct
(`crates/sabiko_codegen/tests`), 20 run-pass programs that are compiled, verified with
ILVerify and run (`tests/run-pass`: stdout and exit codes, release-mode wrapping, user
functions shadowing the builtins, deep recursion), and 65 run-time differential programs
under `tests/differential/run` whose output and exit codes match the rustc-compiled program
(every operator per width, casts, float formatting, control flow, structs, references, and 30
panic programs covering each overflow kind, division by zero, `MIN / -1`, `MIN % -1`, bad
shift amounts and `-MIN`); CI runs all of it on Linux, macOS and Windows. Building the
corpus found one backend bug (narrow `MIN % -1` returned 0 instead of panicking), fixed. ILVerify is the gate with one documented
exception, `ReturnPtrToStack` (decision 30: ECMA-335 rejects every function returning a
reference; the borrow checker covers it). Deferred: `Drop` scopes as `try/finally` and the
drop-order tests go with drop elaboration to Phase 5 (nothing has drop glue yet, decision
26); `i128`/`u128`, `&&T` and `()`-typed parameters/fields are hard errors (E0500) until
their representations are decided (since decided: decisions 42, 52 and 63); ref-to-ref and panic messages lack source positions.

**Milestone A** (end of Phase 4): the examples from both design notes (`add_one`,
`move_point`, partial borrows) compile, verify, run, and the rejection examples are
rejected with the intended diagnostics. Reached: `tests/run-pass/basics/hello.sabi` runs
both examples; `tests/ui/borrowck` holds the rejections.

## Leftovers: 128-bit integers and run-time checks (#19, #18)

Update (2026-10-29), Phase 4 leftovers (#19, #18): `i128`/`u128` compile to
`System.Int128`/`System.UInt128` with every operator, cast, constant and print (decision
42); the BCL's Int128-to-float conversion rounds twice, so it goes through the runtime, and
the `-2^127` literal (which evaluated to `MIN + 1`) is fixed. Every run-time panic reports
rustc's `file:line:column` and per-operator message, through explicit overflow checks in
debug builds instead of `.ovf` opcodes (decision 43). The run-time differential harness
compares full panic reports, including locations, and supports `//@ release`; the generator
emits 128-bit types; run-pass pins `.stderr`. Still E0500: `&&T` and `()`-typed parameters
and fields (lowered since, decisions 52 and 63). Generated `u128` literals stay below 2^127.

## IL shaped for the JIT (#29, decision 51)

Update (2026-10-29), IL shaped for the JIT (#29, decision 51): blocks are laid out in
reverse postorder, so the only backward branches are loop back edges, and a jump to a
return-only block is the return itself; failed checks call cold `[DoesNotReturn]` throw
helpers in `Sabiko.Runtime.Checks`; copy forwarding (`sabiko_mir::forward`) runs after
borrow checking, and codegen keeps single-use values on the IL stack and drops unused
locals. Release start-up is now 1.07–1.18x C# for fibonacci, primes and nbody (was
1.6–3.8x); debug start-up for mandelbrot and lcg_hash is within 1.08x (was 3.3x and 1.8x).
Steady state is at parity except checked fibonacci (1.32x): decision 43's 64-bit check
helpers keep `FibRecursive` too large to inline into itself. Gaps: struct literals still
use `initobj`+`stfld`; the shapes for Phase 5 constructs (part 3 of #29) are tracked on
#6, #8, #9 and #12.

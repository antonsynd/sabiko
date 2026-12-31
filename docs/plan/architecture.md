# Design decisions and architecture

Part of [PLAN.md](../PLAN.md).

## 1. Design decisions (locked in unless revisited)

| Area | Decision | Why |
| --- | --- | --- |
| Implementation language | Rust (`cargo` workspace) | Matches the Ferrite note; repo is already set up for Rust. |
| Compile target | ECMA-335 CIL, .NET 10+ (decision 2) | Verifiable IL; CLR enforces byref safety and bounds checks for free. |
| Backend v1 | Emit textual `.il`, assemble with `ilasm` (`Microsoft.NETCore.ILAsm` NuGet) | Human-readable output, trivial golden tests, fastest bring-up. |
| Backend v2 | Direct PE/metadata writer in Rust | Removes the `ilasm` dependency; only after v1 is stable. |
| Borrow checking | On a MIR (control-flow graph), NLL-style, flow-sensitive | Same architecture as rustc; borrow checking on an AST does not scale. |
| Structs | CIL value types, `[StructLayout(Sequential)]` | Stack allocated, byte-identical layout to C# structs. |
| `&T` / `&mut T` | CIL managed pointers (`T&`); `&T` emitted as `in T` (`IsReadOnlyAttribute`), `&mut T` as `ref T` | Zero-cost, C# sees natural `in`/`ref` parameters. |
| Structs holding references | Emitted as `ref struct` (`IsByRefLikeAttribute`) | CLR then guarantees they never escape to the heap. |
| Heap ownership | `Box<T>` over `NativeMemory.Alloc/Free`, requires `T: unmanaged` | Deterministic free, no GC tracking. |
| .NET reference types | Opaque `Gc<T>` handle, borrow-checked at the handle level | Explicit opt-in to GC-managed memory for interop only. |
| Strings | `&str` = `ReadOnlySpan<char>` (Phase 5); owned `String` = native UTF-16 buffer freed deterministically (Phase 7); `System.String` only as `Gc<System::String>` with zero-copy `.as_str()` (Phase 7) | Keeps every struct `unmanaged`; C# passes `string` to `&str` implicitly; one copy, no transcoding, to produce a .NET string. |
| Slices | `&[T]` = `ReadOnlySpan<T>`, `&mut [T]` = `Span<T>`; `[T; N]` = inline array | Bounds checks provided by the CLR. |
| Traits | .NET interfaces where C# needs them; bounds are checked by the compiler and calls dispatch statically to the impl (decision 82) | Monomorphisation resolves every trait call to a direct `call`. |
| Dynamic dispatch | Only through explicit `Gc<dyn Trait>` | Boxing is never implicit. |
| Enums | Tagged value type: `tag` field + per-variant payload fields (overlap only when all payloads are unmanaged) | Correct for generic payloads; optimise layout later. |
| Drop | `trait Drop`; compiler inserts drops at scope end (reverse order, drop flags); each scope with something to drop on a panic path lowered as a `try`/`fault` region, a panic during unwinding aborts (decisions 55, 56) | Drops also run during panic unwinding for free. |
| Panics | `throw Sabiko.Runtime.PanicException` | Maps onto CLR exceptions; C# can catch it. |
| Generics | Monomorphised in the compiler after type and borrow checking, which run once on the generic code (decision 82; supersedes reified .NET generics) | References as type arguments, traits on primitives and drops of `T` need no run-time support; every Sabiko type is a value type, so the JIT specialises each instantiation anyway. |
| Runtime borrow checking | `Cell<T>` / `RefCell<T>` in the runtime library | For cases static checking cannot prove (async, callbacks from C#). |
| Macros | None in v1; `Print`/`PrintLine` are prelude functions | Barebones first. |
| Source extension | `.sabi` | Short, pronounceable, no known collisions. `.sabiko` is the fallback. |
| Licence | Dual MIT / Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`). Code adapted from `rust-lang/rust` or its crates is attributed in `THIRDPARTY.md` | Mirrors the Rust ecosystem; upstream is dual-licensed the same way. |
| Naming | Sabiko follows .NET conventions: PascalCase for types, traits, functions, methods, fields, variants and consts; camelCase for locals and parameters. Names are emitted exactly as written; `#[dotnet(name = "...")]` overrides per item. Imported .NET names are kept as-is | No mangling, no reverse mapping, one name everywhere. Most .NET-hosted languages end up here. |
| Minimum .NET | .NET 10 (`net10.0`), current LTS | Managed pointers cannot be generic arguments, so `&T` in generic position lowers to a `ref struct` with a `ref T` field and generic types need `allows ref struct` (.NET 9+). |
| `unsafe` | None in v1. Pointer-touching primitives (`Box`, `Vec`, `Arena`) live in the C# runtime assembly | Every Sabiko-emitted assembly stays fully verifiable, so the `ilverify` gate stays meaningful. |
| Integer overflow | Panic in debug, wrap in release; explicit `wrapping_*` / `checked_*` | Rust semantics. Differs from C#'s unchecked default. |

The owner's decisions and the questions still open are in [§6](open-questions.md).

## 2. Architecture

Cargo workspace, one crate per pipeline stage so each stage is testable in isolation:

```
crates/
  sabiko_span        source files, byte spans, line/col mapping
  sabiko_diagnostics error codes (E0xxx), rendering (ariadne), --error-format=json
  sabiko_lexer       logos-based tokenizer
  sabiko_ast         AST definitions
  sabiko_parser      hand-written recursive descent + Pratt expressions
  sabiko_resolve     modules, scopes, name resolution -> HIR-lite (DefIds)
  sabiko_types       type checking, local inference (unification), trait resolution
  sabiko_mir         MIR: basic blocks, places, rvalues, terminators; AST->MIR lowering;
                     after borrow checking: lints, monomorphisation, compiler-written
                     bodies (shims), drop elaboration and copy forwarding
  sabiko_borrowck    move checking, NLL loans/liveness, mutability
  sabiko_codegen     MIR -> CIL lowering, the CIL text model and .il emitter, metadata
                     (attributes, interop shapes); the planned separate sabiko_cil crate
                     was folded in, and the Phase 10 PE writer may split it out again
  sabiko_driver      pipeline orchestration, session, options
  sabikoc            CLI binary
  sabiko_testgen     random program generator for the differential and property tests
runtime/
  Sabiko.Runtime/    C# library: PanicException, panics and checks, printing, arithmetic
  tests/             IL probes that pin its behaviour
library/
  core/              prelude written in Sabiko: Option, Result, slice methods, integer pow,
                     From/Into, comparison traits
tests/
  ui/                compile-fail + diagnostics golden tests
  run-pass/          compile, assemble, run, compare stdout
  interop/           C# programs (csc, no SDK) consuming Sabiko DLLs; later vice versa
  differential/      programs valid in both Rust and Sabiko, compared against rustc
  pending/           programs for features that have not landed
benchmarks/          the same programs in Sabiko and C#, measured nightly
fuzz/                libFuzzer targets (own workspace, nightly Rust)
scripts/             setup, runtime build, fuzzing, mutation testing, measurements
docs/
  PLAN.md, SPEC.md, DECISIONS.md, TESTING.md     indexes, each with a directory of parts
THIRDPARTY.md        notices for adapted code
```

MIR and IL golden snapshots live with their crates (`crates/sabiko_mir/tests`,
`crates/sabiko_codegen/tests`). Planned and not there yet: `sabiko_metadata`, an ECMA-335
reader for referenced assemblies (Phase 8); the `sabiko` build/run/check/test front door
(Phase 9); `Box`/`Gc`/`Cell`/`RefCell` helpers and `Arena` in the runtime (Phase 7).

Pipeline: `source -> tokens -> AST -> resolved HIR -> typed HIR -> MIR -> (borrowck,
lints, monomorphisation, drop elaboration, copy forwarding, MIR validation) -> CIL model ->
.il -> ilasm -> .dll/.exe`.

Every MIR transformation is followed by a MIR validator pass in debug builds (as rustc
does), so internal invariant breaks are caught at the pass that introduced them.

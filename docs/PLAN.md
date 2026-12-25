# Sabiko implementation plan

**Sabiko** (錆 *sabi* "rust" + 子 *-ko* "child"): a small Rust-inspired language that
compiles to verifiable CIL, enforces ownership, borrowing and mutability at compile
time, frees Sabiko-owned memory deterministically without the GC, and interoperates
with C# with zero marshalling.

This document is the working plan: architecture, phases with exit criteria, and the
verification/testing strategy. It consolidates the two design notes this project
started from (*Designing a Borrow-Checked CIL Language* and *Designing Ferrite*).

---

## 1. Design decisions (locked in unless revisited)

| Area | Decision | Why |
| --- | --- | --- |
| Implementation language | Rust (`cargo` workspace) | Matches the Ferrite note; repo is already set up for Rust. |
| Compile target | ECMA-335 CIL, .NET 8+ | Verifiable IL; CLR enforces byref safety and bounds checks for free. |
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

Open questions to settle with the owner before Phase 5 (see §6).

---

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
                     drop elaboration and copy forwarding after borrow checking
  sabiko_borrowck    move checking, NLL loans/liveness, mutability
  sabiko_codegen     MIR -> CIL lowering, the CIL text model and .il emitter, metadata
                     (attributes, interop shapes); the planned separate sabiko_cil crate
                     was folded in, and the Phase 10 PE writer may split it out again
  sabiko_metadata    ECMA-335 reader for referenced assemblies (Phase 8)
  sabiko_driver      pipeline orchestration, session, options
  sabikoc            CLI binary
  sabiko (cli)       build/run/check/test front door (Phase 9)
runtime/
  Sabiko.Runtime/    C# library: PanicException, Box/Gc/Cell/RefCell helpers, Arena, attributes
library/
  core/              Sabiko-written prelude (Option, Result, slice helpers) once the language can express it
tests/
  ui/                compile-fail + diagnostics golden tests
  codegen/           .il golden tests
  run-pass/          compile, assemble, run, compare stdout
  interop/           C# programs (csc, no SDK) consuming Sabiko DLLs; later vice versa
  differential/      programs valid in both Rust and Sabiko, compared against rustc
docs/
  PLAN.md, SPEC.md (grammar + semantics), DECISIONS.md (ADR log), THIRDPARTY.md
```

Pipeline: `source -> tokens -> AST -> resolved HIR -> typed HIR -> MIR -> (borrowck,
lints, monomorphisation, drop elaboration, copy forwarding, MIR validation) -> CIL model ->
.il -> ilasm -> .dll/.exe`.

Every MIR transformation is followed by a MIR validator pass in debug builds (as rustc
does), so internal invariant breaks are caught at the pass that introduced them.

---

## 3. Phases

Each phase ends with its exit criteria green in CI. Phases 1 to 4 produce the first
end-to-end "fn main, i32, structs, references" compiler; everything after widens it.

### Phase 0: Bootstrap and toolchain de-risking

Work
- Cargo workspace skeleton, `rustfmt.toml`, `clippy` config, `deny.toml`.
- `scripts/setup-dotnet.sh` (Linux/macOS) and `.ps1`: install .NET SDK, fetch `ilasm`,
  `ildasm` and `ilverify` from NuGet into `tools/`. Also a Claude Code SessionStart hook
  so cloud sessions get the toolchain (the current container has Rust but no .NET).
- GitHub Actions: `cargo fmt --check`, `clippy -D warnings`, `cargo test`, matrix on
  ubuntu/windows/macos.
- Spike: a hand-written `.il` hello world assembled with `ilasm`, verified with `ilverify`,
  executed with `dotnet`. Proves the whole output side before any compiler code exists.
- Dual licensing: rename `LICENSE` to `LICENSE-MIT`, add `LICENSE-APACHE`, update `README.md`.
- `docs/SPEC.md` skeleton, `docs/DECISIONS.md` with the table from §1, `THIRDPARTY.md`.

Exit criteria
- CI green on all three OSes, including the hand-written IL spike running under `dotnet`.

Status (2026-10-19): **complete.** CI run 3 green on ubuntu, macos and windows for both
the Rust checks and the IL spike. Findings:
- Claude Code cloud containers block `dot.net` / `builds.dotnet.microsoft.com` but allow
  `api.nuget.org`, so `setup-dotnet.sh` falls back to assembling the runtime from the
  `Microsoft.NETCore.App.Runtime.<rid>` pack plus the standalone muxer package.
- ILVerify caught a `.maxstack` bug in the first draft of the spike before the CLR did,
  which is exactly the role it will play in the codegen test suite.
- CI caught two portability bugs on the first run: a log line leaking into a command
  substitution on cold caches, and CRLF checkouts on Windows failing rustfmt's newline
  check (fixed with `.gitattributes`).

### Phase 1: Front end (lexer, parser, AST, diagnostics)

Language subset
- Items: `fn`, `struct` (named fields), `const`.
- Statements: `let`, `let mut`, assignment, expression statements, blocks.
- Expressions: integer/float/bool/char/string literals, arithmetic/comparison/logical
  operators, calls, `if`/`else`, `while`, `loop`, `break`, `continue`, `return`,
  struct literals, field access, `&e`, `&mut e`, `*e`, parenthesised, casts (`as`).
- Types: `i8..i64`, `u8..u64`, `isize`, `usize`, `f32`, `f64`, `bool`, `char`, `()`,
  named types, `&T`, `&mut T`.
- Comments, attributes (`#[...]`) parsed and stored for later phases.

Work
- `logos` lexer with spans; error recovery tokens.
- Recursive-descent parser with panic-mode recovery at statement/item boundaries so one
  error does not hide the rest.
- Diagnostics: stable error codes, primary/secondary labels, notes, `--error-format=json`.

Verification
- Lexer unit tests per token class; `cargo fuzz` target: lexer+parser never panic on
  arbitrary bytes.
- Parser snapshot tests (`insta`) of pretty-printed AST for every grammar production.
- Round-trip property: `parse(pretty(parse(src))) == parse(src)` with `proptest`
  generated programs.
- UI tests for syntax errors with expected `.stderr`.

Status (2026-10-19): **complete.** Crates `sabiko_span`, `sabiko_diagnostics`,
`sabiko_lexer`, `sabiko_ast`, `sabiko_parser`, `sabiko_driver` and the `sabikoc` CLI
(`--emit=tokens|ast|pretty`, `--error-format=human|json`). Test layers in place: lexer and
parser unit tests, `insta` snapshots over `crates/sabiko_parser/tests/fixtures`, the
pretty-print/parse round-trip property (strips `Paren` nodes; normalises the two
rustc rules below), a no-panic property over random text and token soup, the UI harness
with `//~ ERROR` annotations and golden `.stderr` files under `tests/ui/parse`, and a
libFuzzer target in `fuzz/` (needs nightly; the nightly workflow runs it). Decisions made while
implementing, all matching rustc: a block-like expression at statement start ends the
statement (so `{ a } - 1` is two statements, `{ a }.Foo()` one); a block-like statement
absorbs a following lone `;`; `break` does not take a `{` operand inside conditions
(`return` does: the update of 2026-12-23 below, #198); an unterminated string or block
comment is fatal for the file. Everything
rustc accepts that Sabiko does not yet implement is a dedicated `E0107` diagnostic naming
the phase that will add it. Identifiers are ASCII-only for now.
A post-implementation code review found ten issues, all fixed with regression tests:
a parser hang on stray `)`/`]` (recovery now always makes progress and skips a broken
construct to its own closer), struct literals wrongly rejected inside `[]` in conditions,
`x as i32 < y` (rustc-style diagnostic; the printer parenthesises the cast), `t.0.1`
tokenisation, a leading BOM, CRLF line continuations in strings, sign-prefixed hex
escapes, a leaking diagnostics source cache, the CLI counting warnings as errors, and
an unversioned toolchain download cache.

Update (2026-12-23), spaces between tuple indices in the pretty printer (#237, decision 113;
the 2026-11-27 nightly's `parse` fuzz target): `(t).0 .0b1` was printed as `(t).0.0b1`,
which lexes as the float `0.0` and the identifier `b1` and does not parse. The parser agrees
with rustc on both spellings; the printer glued any two tuple indices, which is only right
when both are plain decimal (`t.0.1`). It now keeps the space before or after an index in
another base (`t.0 .0x1`, and `t.0x1 .0`, which rustc would otherwise read as a hexadecimal
float). Tests: `tuple_index_spacing_roundtrips` pins the printed text, the round-trip
generator draws `0x1` and `0b1` as field names, `field_chains_round_trip` writes chains of
field accesses with and without spaces, and `corpus_round_trips` holds every `.sabi` the
fuzz targets are seeded with to the `parse` target's property, with the reproducer in
`tests/ui/parse/ok_tuple_field_access.sabi`. Not changed: Sabiko's lexer reads `0x1.0` as an
integer and a field access where rustc reports a hexadecimal float literal (#238; both
compilers reject every such program).

Update (2026-12-23), jumps in conditions (#198, decision 115): the parser gave no `{` to a
`break` or a `return` in an `if`/`while` condition or a match scrutinee, which is rustc's
rule for `break` only. `if i == return {}` was accepted (rustc: "expected `{`", the block
is the operand), and `match return {} { .. }` rejected. rustc's table, which the parser now
follows: `return` takes whatever can begin an expression, a `{` included; `break` leaves a
`{` to the body where struct literals are restricted; the operand of either is parsed with
no restriction (rustc's `parse_expr`), so in it a struct literal is bare (`if break S { X:
1 } {}`), a path before a `{` is a struct literal's (`if break n {}` has no body, `self {}`
included, which names no struct: E0201 for rustc's E0574), a `break` takes a `{` (`if
return break {} {}`) and `let` is not an expression. A match guard restricts nothing, and
neither does the scrutinee of a `let` in one (`p if let S { X: 1 } = S { X: n } =>`, which
was E0100). The printer parenthesises a condition or scrutinee whose end would take the
`{` after it (`if (return) {}`, `match (break n) {}`, `if (return break) {}`) and no longer
one whose jump operand holds a struct literal. Tests: `tests/differential/jumps/` (rustc's
verdicts, the `rej_` ones with both compilers' codes), `let_chains/
ok_guard_let_struct_literal_scrutinee.sabi`, `run/control/jump_operands_in_conditions.sabi`
(the operand block runs, the body does not), `tests/ui/parse/jump_operand_in_condition.sabi`
and its `ok_` twin, the parser's `jump_operands_in_conditions` (tree shapes) and the
round-trip test `jumps_ending_a_condition_roundtrip` (printed text); the round-trip property
found the path case at 30,000 cases. `tests/ui/borrowck/ok_never_condition.sabi` relied on
the old reading and now parenthesises its jumps. Not changed: loop labels are still E0107
(rustc gives `break 'a` no `{` in a condition either); an unlabelled `break` in the
condition of a `while` inside another loop is accepted where rustc reports E0590 (#254),
and that gap now takes in a bare struct literal operand, `loop { while break S { X: 1 } {}
}`, which was E0108 before (the right verdict for the wrong reason);
`match (return) { Some(_) => .. }` leaves `Option`'s argument open where rustc reports
E0282 (#255).

### Phase 2: Semantic analysis and MIR

Work
- Name resolution: scopes, shadowing, forward references to items, `DefId`s.
- Type checking: bidirectional inference with unification inside function bodies;
  integer literal defaulting; no inference across function boundaries (like Rust).
- Mutability checking: assignment to non-`mut` binding, `&mut` of non-`mut` place,
  assignment through `&T`, field mutation through immutable binding (Ferrite rule:
  field mutability follows the binding).
- MIR lowering: places (locals, fields, derefs), rvalues, basic blocks, terminators
  (`Goto`, `SwitchInt`, `Call`, `Return`, `Unreachable`), scope markers (`StorageLive`
  / `StorageDead`) needed by borrowck and drop elaboration.
- MIR validator and a `--emit=mir` pretty-printer.

Verification
- UI tests: type mismatch, unknown name, wrong arity, assign-to-immutable, `&mut` of
  immutable, mutate-through-`&`. Each diagnostic has an `//~ ERROR E0xxx` annotation in
  the source (compiletest style) and a golden `.stderr`.
- MIR golden tests (`--emit=mir` snapshots) for control flow lowering.
- Property: MIR validator passes on every program in the test corpus after lowering.

Status (2026-10-19): **complete.** Crates: `sabiko_resolve` (items visible everywhere,
`let` scoping and shadowing, one item namespace, E0200–E0207), `sabiko_types`
(bidirectional inference with unification, literal defaulting, `!` and `&mut T` to `&T`
coercions, divergence tracking, compile-time evaluation of `const` items with Rust's
semantics, E0206/E0208/E0300–E0317), `sabiko_mir` (data structures, AST to MIR lowering
in the rustc style with `as_operand`/`as_place`/`expr_into_dest`, scope-driven
`StorageLive`/`StorageDead`, a single return block, a validator run after every pass, a
simplifier that forwards gotos and drops unreachable blocks, and the `--emit=mir` printer),
and `sabiko_borrowck` (a reusable forward dataflow framework, maybe/definitely-initialised
analyses, place mutability classification, E0400–E0405). `sabikoc --stop-after=resolve|typeck`
runs the pipeline up to a stage. Decisions made while implementing (rows 16–22 of
`docs/DECISIONS.md`): the HIR is the AST plus side tables keyed on `NodeId` rather than a
separate tree; items share one namespace; `isize`/`usize` are 64-bit; integer literals that
do not fit their type are hard errors; no inference across item signatures and `_` rejected
in them, literal defaults `i32`/`f64`; MIR has no `Assert` terminators (overflow and
division checks are the backend's job); semantic analysis does not run on a file with parse
errors. Test layers: unit tests in each crate (35 hand-built MIR cases for the borrow
checker), UI tests with `//~ ERROR` annotations and golden `.stderr` files under
`tests/ui/resolve` (6 files), `tests/ui/typeck` (16) and `tests/ui/borrowck` (6), one
concept per file; MIR snapshot tests over `crates/sabiko_mir/tests/fixtures`; and a corpus
test that lowers every diagnostic-free program in the repository and asserts the validator
accepts it before and after simplification. Reviewing the first generated goldens caught
six type-checker bugs before they shipped (an `if` without `else` unchecked against the
return type, `&str` annotations in bodies rejected, `-1 as u32` and `*s` for `s: &str`
accepted, diverging `let` initialisers not falling back to `()`, duplicate reports), all
fixed with UI tests. Known gap carried into Phase 3: comparisons between references
(`&i32 == &i32`) are rejected; they need the by-value comparison lowering that `PartialEq`
on references implies. The semantics are written up in `docs/SPEC.md` §11.

### Phase 3: Borrow checker v1

Work
- Copy vs move types (primitives and `&T` are `Copy`; structs are move unless
  `#[derive(Copy)]`); use-after-move, move-out-of-borrow, partial moves, move in loop.
- Loans: checked by generating Polonius facts from the MIR (an origin per reference type
  in each local's type, loans at `&`/`&mut` rvalues, kills on reassignment and
  `StorageDead`, invalidations at writes/moves/conflicting borrows, variable liveness per
  point, subset constraints from assignments, call arguments and callee signatures) and
  solving them with the `polonius-engine` crate; an error is reported for every loan live
  at a point that invalidates it. Move checking, mutability and signature elision stay
  hand-written.
- Conflict rules: shared XOR mutable; writes/moves of a borrowed place; disjoint field
  borrows allowed (partial borrows, as in the Ferrite note); reborrows (`&mut *r`,
  `&*r`).
- Function boundaries without explicit lifetimes: Rust's elision rules (one input
  reference, or `&self`). Any signature elision cannot resolve is an error until
  Phase 9 adds explicit lifetimes.
- Returning references to locals rejected; references stored in struct fields rejected
  until Phase 9.
- Drop elaboration (insert `Drop` calls at `StorageDead` in reverse declaration order,
  drop flags for conditionally moved values) is deferred: no Phase 3 type needs drop glue
  (primitives, references and structs of them are trivially droppable), so it lands with
  `Box`/`String` in Phase 5.

Verification
- Compile-fail corpus (`tests/ui/borrowck/`): at least one test per rule above, in both
  the "must reject" and the adjacent "must accept" form (e.g. two shared borrows OK,
  mutable after last use of shared OK, disjoint fields OK).
- Differential testing against `rustc`: every `.sabi` program in `tests/differential/`
  is also valid Rust syntax (the harness prepends `#![allow(nonstandard_style, unused,
  dead_code)]` since Sabiko uses .NET casing). A harness runs `rustc --emit=metadata` on
  each and asserts "rustc rejects with a borrow error" iff "sabiko rejects with a borrow
  error"; a program either compiler rejects for any other reason fails the test outright,
  so the corpus stays valid in both languages. Phase 3 is not done while this disagrees
  on the subset.
- Diffing our Polonius facts against rustc's `-Znll-facts` dump was considered and
  rejected: the facts are indexed by MIR locations and our MIR is not rustc's MIR, so the
  two fact sets cannot be aligned without a lowering-preserving map that would itself
  need testing. The differential harness compares verdicts instead.
- Property: borrowck is deterministic and idempotent (same diagnostics across two runs,
  across statement reorderings that preserve semantics).

Status (2026-10-19): **complete.** `sabiko_borrowck` now runs four checks per body:
mutability and initialisation (Phase 2), move checking and loan checking. Moves
(`moves.rs`): a move-path forest cut at the first `Deref`, a maybe-moved dataflow, and
move-site recovery by a backward walk with dominator-based back-edge detection for the
"in previous iteration of loop" label; rustc's E0382/E0507 wording, deduplicated per set of
move sites (E0406/E0407). Loans (`loans.rs`, `loans/regions.rs`, `loans/facts.rs`): one
origin per reference type in every local, universal origins from the elided signature
(exactly one input reference, else E0416), Polonius facts generated from the MIR (loans,
kills on reassignment, invalidations by conflicting accesses with rustc's shallow/deep
and disjoint-field rules, variable liveness, subset constraints from assignments, calls
and reborrow chains) and solved by `polonius-engine`; errors map to E0408–E0415 with
"borrow later used here" labels found by a forward search over the CFG. Groundwork:
`#[derive(Copy)]` (E0417 when a field is not `Copy`), `&mut` reborrows at coercion sites,
temporary lifetime extension for `let r = &<value>;`, references in struct fields rejected
until Phase 9. Drop elaboration is deferred to Phase 5 (no Phase 3 type has drop glue).
Verification: 35 + 24 + 31 hand-built MIR unit tests, UI fixtures under `tests/ui/borrowck`
(mutability, moves, loans, accepted programs), and the differential harness
(`crates/sabiko_driver/tests/differential.rs`) over `tests/differential/` (40 programs in
`ok_`/`err_` pairs: 13 moves, 20 loans, 7 mutability/initialisation), which agrees with
rustc on every program: both accept the `ok_` files and both reject the `err_` files with a
borrow-family error. Integrating the parallel work found and fixed a dataflow bug (a block
whose entry state equalled the bottom value was never processed). Known gaps carried
forward: two-phase borrows (`v.Push(v.Len())`) wait for methods in Phase 5; comparisons
between references are still rejected; `check_loans` only runs for bodies that reached
MIR, so a signature-elision error inside a body with type errors is reported once the
type errors are fixed.

Update (2026-11-17), index mentions (#164, decision 96): `let _ = a[i]`, and any pattern
that binds nothing (`let P { .. } = a[i]`, `match a[i] { _ => .. }`, `if let`/`while
let`/`let`-`else` scrutinees), was accepted after `a` was moved or while it was
uninitialised, where rustc reports E0382/E0381 (generated seed 804 failed every nightly
since run 27). rustc reads the indexed place for each bounds check (`FakeRead(ForIndex,
a)` for an array, a fake borrow of `*s` for a slice's length); the borrow checker now
derives those reads from a `PlaceMention` through an index (`Place::index_bases`): the
base must be initialised (E0405) and not moved (E0406), and a slice's length read
conflicts with a live `&mut` of the slice or of the reference holding it (E0411, rustc's
E0503), never with a loan of an element, while an array's conflicts with no loan. Tests:
18 differential programs (`moves/`, `mutability/`, `loans/`: arrays, nested and `*a[i]`
indices, slices through `&`/`&mut`, loops, reinitialisation, `let`-`else`, `match`), the
UI fixture `borrowck/index_mention_reads_base`, and hand-built MIR tests in
`sabiko_borrowck`'s `checks.rs`, `moves.rs` and `loans.rs`. A table of 64 programs
(the issue's, plus deref chains, guards, `while let`, slices under loans) agrees with
rustc's verdict on every row. 2000 generated seeds from base 1 agree with rustc, seed 804
included. After review: the mentions MIR building puts before `&a[i]`, `let ref x = a[i]`,
`m[i][j]`, `*a[i]` and match scrutinees are checked too, which turned "borrow of moved
value" into "use of moved value" for borrows of an element of a moved array; E0406 now
follows rustc's `buffer_move_error` (one error per set of moves, replaced by a later use
unless that use is of a prefix of the reported place), which restores rustc's wording and
spans there and matches rustc's choice of the reported use elsewhere (`&t.0; &t.1;` after
a move reports `&t.1`). A slice `*s` of a local `s: &[T]` has its length read from `s`
(rustc's `copy s`), so diagnostics name `s`, and an uninitialised `&mut [T]` is labelled
`*s`. Second review: the move and initialisation checks walk blocks in rustc's reverse
postorder (`Body::reverse_postorder`), which decides the reported use where several use
the same moves (the `then` branch over the `else`, a loop's body over the code after it)
and the reported first use of an uninitialised local; `(*r).F = v` after `r` moved is
"use of moved value: `r`" (it was "assign to part of"); E0405 names `t.0` for
`t.0[i]`. UI fixture `borrowck/move_error_reported_use` pins these against rustc. Gaps:
#169 (an E0503 label naming the accessed place; E0406 naming the closest move path `t.0`,
`a.V` where rustc names the moved `t`, `a`; no slice length read before a plain read or a
write `s[i] = v` without drop glue, so rustc's "borrow of moved value" wording and second
E0503 are missing; an extra E0405 for a value both maybe-uninitialised and maybe-moved;
an extra E0401 on an uninitialised `Drop` array; all fixed by decision 107) and #170 (`let _ = *s` is E0208 where
rustc accepts; fixed by decision 104).

Update (2026-11-18), two-phase constructor arguments, one error per escaping loan, and
two-phase borrows that are never activated (#145, #174, #177, decision 101). A tuple
variant's constructor is a call in rustc, so the implicit reborrow of a `&mut` argument
(`let e: E<&mut P> = E::V(m, m.X);`) is two-phase: MIR building lowers a variant
constructor's arguments as call arguments (`coerced_operand(.., true)`), the variant
aggregate is the borrow's one use (the validator accepts it there) and the loan facts
activate the borrow at that statement. A struct literal's fields, a tuple's and an array's
elements stay ordinary borrows, as in rustc (tuple structs are not in the language yet).
A two-phase borrow followed by an argument that diverges (`s.Push(Panic(".."))`, `Use(m,
return)`, `E::V(m, break)`, a `match` whose arms all diverge) has no use, because the call
or aggregate is never built; the validator panicked on it ("used 0 times", #177, also on
`mainline` for methods and calls). As rustc's `TwoPhaseActivation::NotActivated`, it is now
valid and stays reserved; its temporary is never used, so its loan is never live. The loan
reporter now deduplicates as rustc's `MirBorrowckCtxt` does:
- an access once per place and span, for its first conflicting loan. The end of a local's
  storage is keyed by the local, since rustc gives every `StorageDead` of a scope the
  scope's span: `if c { return &a; } &a` for a local `a` is one error. A drop keeps the
  place-and-span key: for a local with drop glue (a `Drop` type, a type parameter) rustc
  reports each path's drop, so the same shape is two errors (E0515 and E0713 in rustc);
- a loan outliving its local once per root local and borrow span, in the same set. A
  `return` checks the loans it ends one by one (rustc's `check_for_invalidation_at_exit`),
  so `(&a, &a)` returning a parameter's loans is two E0414 and `let a = 1; (&a, &a)` one
  (one `StorageDead`). A borrow that was already an error where it was taken is not
  reported again when it escapes;
- the activation of a two-phase borrow of a place whose reservation was an error is not
  reported (rustc's `reservation_error_reported`, replacing the per-loan check), so `V(m,
  m)` is one E0409. Like rustc's (a FIXME there), the set is per place for the whole body,
  so a later, unrelated activation of the same place goes unreported too (`v.Add(v.Get());
  let r = &v; v.Add(1); r.N` is one error, as in rustc; `mainline` gave two);
- errors are visited with blocks in reverse postorder, as rustc visits them, because what
  is reported first decides what is suppressed later. In location order, 8 of 12 programs
  that put such a reservation and activation in two branches, loop bodies, guards or arms
  had rustc's error count wrong (`borrowck/two_phase_reservation_error_order`).

The tables: 109 programs for #145 (variant constructor, generic and plain functions,
associated functions, methods, struct literals, tuples and `Some` in a tuple, each with
`m`, `&mut *m` and `&mut x` arguments followed by a read, a write or a shared borrow,
guards, loops, nested and unsized arguments), 35 for #174 (returns of loans of parameters,
locals, fields, through arrays, structs, variants, branches and early returns), 53 for
#177 (constructors, calls and methods with `return`, `break`, `continue`, `loop {}`,
panics, all-diverging `match`es and blocks that read, borrow or write the place before
diverging), the first review's 190 programs, 12 of them for the visiting order, and the
second review's 137, among them 11 with drop glue escaping on an early exit. Every row
agrees with rustc's verdict and error count, apart from unrelated gaps older than this
change: rustc's E0713 (a borrow of a `Drop` local's field still in use when its destructor
runs) is not modelled, so `let d = D { .. }; (&d.X, &d.X)` is one error where rustc gives
E0515 and E0713, and so is a `match` tail whose three arms return `&d.X` (one drop, three
errors in rustc), and a temporary borrowed `&mut` in a `match` arm inside a guard is E0413
where rustc accepts it. Tests: 11 differential programs (`loans/`, `moves/`),
`run/enums/two_phase_variant_constructor`, `run/enums/two_phase_argument_diverges` and the
UI fixtures `borrowck/return_loans_of_one_parameter`, `return_loans_of_one_local`,
`return_loan_already_reported`, `two_phase_reservation_error_once` and
`two_phase_reservation_error_order`. rustc's E0515 points at the whole returned value,
Sabiko's E0414 at the borrow (older than this change; as rustc since decision 107).

Update (2026-11-18), borrow-check diagnostics as rustc through indices, move paths,
returns and match tests (#169, #150, decision 107). MIR building now emits rustc's
bounds-check read as a statement, `FakeRead(ForIndex, base)` after each index operand at the index
expression, for every place through an index (read, written or borrowed), instead of the
borrow checker deriving it from `PlaceMention`s; the reads are stripped with the false edges
after borrow checking, so copy forwarding, elaboration and the IL are unchanged. So `s[i] =
v`, `s[i] += v` and `s[i].X` after `s` moved or under a live `&mut *s` report the bounds
check's "borrow of moved value" or E0503 beside the access's, at rustc's spans and with
rustc's "use of borrowed `*s`" label. Move errors name the closest of rustc's move paths
(every local, places assigned, moved or dropped, arrays read by an index): `t` for `t.0.X`
after `t` moved, `t.0` for `t.0[i]`; a field write is "assign to part of" the shortest
moved prefix, "assign of" for a field of a `Drop` type, and a use rustc reports as moved is
not also reported as uninitialised. As in rustc's `get_moved_indexes`, moves from an
earlier iteration of a loop count only when no path from the start reaches the use
uninitialised (after review: `let mut a: P; loop { if c { a = .. } let m = a; }` is E0405,
not a move "in previous iteration of loop"). A write or `&mut` of a binding never initialised is E0405
alone (no E0401). A returned loan of a local is reported as rustc's E0515: "cannot return
value referencing" at the returned value (a tuple, `Some(&a)`, a binding, the whole `e?`)
with "`a` is borrowed here", "cannot return reference to" when the value is the borrow.
The tests of `if let`, `while let` and `let`-`else` sit at the top-level pattern, and a
test reusing an earlier read reads the place again (`FakeRead(ForMatchTest)`), so each
conflicting comparison is reported (#150). UI fixtures `borrowck/index_bounds_check_reads`,
`move_path_naming`, `uninit_and_moved`, `return_value_referencing` and `match_test_spans`
pin each against rustc's output; six differential programs add verdict coverage. Gaps
(wording only, verdicts agree): rustc's "partially assigned binding `a` isn't fully
initialized" for a field write to an uninitialised binding (Sabiko: "used binding"); E0506's
labels ("`s[_]` is assigned to here but it was already borrowed", the borrowed place);
"move occurs because" is a note, not a label at the declaration; "mutable borrow later used
here" in E0502; a `str` match test is rustc's E0502 "cannot borrow `*x`" where Sabiko reads
`x` (E0411); a loan returned from a `match` tail is reported at the arm, not the `match`.

### Phase 4: CIL code generation v1 and the runtime library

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

### Hardening pass (between Phases 4 and 5)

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

Update (2026-10-21), after the first nightly run: it measured `sabiko_types` at 66.9%, not
the 100% recorded above, so that measurement was wrong. New tests bring it to 98.5% and the
threshold moves from 99 to 98, because the six survivors are equivalent mutants (listed in
`docs/TESTING.md`; decision 40). The run's two fuzz crashes (the pretty printer's fixpoint
on a malformed attribute, a const-eval panic on an error-typed operand) are fixed, as are
three bugs the new tests found: `f32` constants computed without rounding (a miscompile),
casts giving their type to integer variables instead of only to literal operands, and
`<<=`/`>>=` accepting floats. Each has a regression test. The fuzz job had never built its
targets (`cargo fuzz build` ran on the pinned stable toolchain); it now uses `+nightly`.

Update (2026-10-21), after the second nightly run: two more bugs, both fixed with
regression tests. Borrowing a diverging operand (`&break 4;`, `let q = &loop {};`) panicked
MIR validation, and a struct literal in the block of an `if` nested in a `while` condition
was rejected by the parser. Known gap left by the first: the type checker types `&e` as `!`
when `e` diverges, where rustc types it `&!`. Sabiko therefore accepts some programs rustc
rejects (`let q: &Point = &loop {};`, `Pass(&return 1)`, `fn Main() { &mut loop {} }`) and
rejects one rustc accepts (`*&mut return 9`, E0309). None of these miscompiles, since the
code after the borrow is unreachable. Typing it `&!` needs the backend to handle `&!`
locals, which it rejects today (E0500).

Update (2026-10-22), after the third nightly run: the fuzzer overflowed the stack on
`let r; r = &r;`, which unified a type variable with a reference to itself; unification now
has an occurs check (E0300, cyclic type of infinite size). The nightly runs measure
`sabiko_borrowck` at 94.0% (267 of 284 viable), not the 90.5% (267 of 295) recorded from a
local run: the same mutants are killed, and 11 survivors are unviable in CI. Its threshold
moves from 90 to 93.

Update (2026-10-25), after the fourth nightly run: the parser fuzzer overflowed the stack on
~1900 nested blocks. The parser had no nesting limit, and in a debug build the whole
parser alone overflowed a test thread's 2 MiB at 75 nested blocks. Nesting is now limited to
256 levels (fatal E0109, decision 41), and the driver runs the pipeline on a 64 MiB thread;
`crates/sabiko_driver/tests/nesting.rs` compiles every kind of nesting at the limit and one
past it. The same run's slow units (`&&&…&&1`) came from the type checker resolving types in
time roughly quartic in their depth (11 s for 255 `&` in debug); resolution is linear now.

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

Update (2026-11-06), after nightly run 20, the first with that timeout: `sabiko_codegen`
measured 95.2% (640 of 672 viable), just above its threshold of 95. Of the 32 survivors,
seven changed the IL of corpus or generated programs and now have killing tests. Two of
them miscompiled a shape no test reached: a two-way branch whose targets both come
before it in the layout (`if c { continue; }` ending a loop body) fell through into the
next block (`run/control/branch_targets`). The other five change only the IL (the IL
fixture `edge_shapes`). The remaining 25 are equivalent (`docs/TESTING.md`). That is 647
of 672, 96.3%, and the threshold stays at 95, which leaves room for eight new survivors.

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

Update (2026-10-29), Phase 4 leftovers (#19, #18): `i128`/`u128` compile to
`System.Int128`/`System.UInt128` with every operator, cast, constant and print (decision
42); the BCL's Int128-to-float conversion rounds twice, so it goes through the runtime, and
the `-2^127` literal (which evaluated to `MIN + 1`) is fixed. Every run-time panic reports
rustc's `file:line:column` and per-operator message, through explicit overflow checks in
debug builds instead of `.ovf` opcodes (decision 43). The run-time differential harness
compares full panic reports, including locations, and supports `//@ release`; the generator
emits 128-bit types; run-pass pins `.stderr`. Still E0500: `&&T` and `()`-typed parameters
and fields (lowered since, decisions 52 and 63). Generated `u128` literals stay below 2^127.

Update (2026-10-29), benchmarks (decision 50): `benchmarks/` compares six Sabiko programs
with the same algorithms in hand-written C# (rustc as a reference) nightly, in
whole-process and in-process modes, reporting time, peak RSS and allocations with
p50/p90/p99 over 100 samples after warmup; allocations are gated against
`benchmarks/allocation-baseline.json`. Steady state is within about 6% of C# except
recursive fibonacci (1.39x); start-up is 1.6–3.8x C# on call-heavy programs because the IL
is temporary-heavy and an early-placed return block makes the JIT see a loop, and #28's
explicit checks slowed debug-build start-up further. The codegen fixes are #29.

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

Update (2026-10-29), tuples (#6, decision 52): tuple types, expressions, `.0` access
(`t.0.1` split as in rustc) and tuple patterns in `let` and parameters (nested, `_`,
`mut`, annotated) go through every stage. Tuples without references are
`System.ValueTuple` (nested in `Rest` past seven elements), tuples holding references a
generated `ref struct`, both built by `newobj`; `()` parameters, struct fields and tuple
elements are `Sabiko.Runtime.Unit`, lifting decision 35's E0500 for them. Tuple elements
are ordinary field projections in MIR, so moves, partial moves, re-initialisation,
disjoint loans and mutability work on them as on struct fields; tuples of references carry
their loans (`RegionTy::Tuple`) and count for elision. Default binding modes are
implemented for tuple patterns (`let (a, b) = &mut t;` binds `&mut` elements; `mut x`
there binds by value, as in Rust 2021; E0337 since the move to edition 2024, decision 74), and temporary lifetime extension reaches through
tuple elements of a `let` initialiser. All 31 staged compile-time and 16 of the 17 staged
run-time programs agree with rustc; the generator produces tuples (types, literals, element
reads and writes, destructuring by value and by reference, parameters, returns, fields)
and 2000 seeds at each of the bases 1200000, 4400000 and 8800000 agree with rustc
(verdicts, output, panics, determinism, reorderings). A `tuples` benchmark (pairs by value,
`System.ValueTuple` in the C#) runs at 0.99–1.00x C# in process and 1.03–1.05x per launch,
allocating nothing; the other benchmarks did not move beyond noise. Gaps: comparing tuples (`==`, `<`, ...) is
E0107 (the comparison traits are Phase 6; `tests/pending/tuples/known_gap/equality.sabi`);
destructuring assignment (`(a, b) = (b, a)`) was E0107 too (since #50, decision 70); `&&T` and `&()`, also as tuple elements,
stay E0500 until `Ref<T>` (`known_gap/refs_through_double_ref.sabi`; since lowered, #11); the two-phase
reborrow `Use(m, m.0)` waits for #15; a tuple holding a reference cannot be a struct field
(lifetimes, Phase 9); constants cannot be tuples (E0315; since #50 they can); literal and other refutable
patterns are E0107 until `match`. Pre-existing then: `let _ = place;` read the place where
rustc only mentions it, so Sabiko rejected `let _ = p; Take(p);`; #37 fixed it: the
statement is a MIR `PlaceMention`, a liveness use of the local and nothing else, as in
rustc. The generator does not produce tuples of references, `()` values or tuple
comparisons.

Update (2026-10-29), methods and two-phase borrows (#7, #15, decision 53): inherent `impl`
blocks (any number per struct, before or after it) hold associated functions, methods
taking `self`, `mut self`, `&self` or `&mut self`, reached as `Type::Name` (two-segment
paths; `Self` and `Self::Name` inside a block) or with method syntax. The type checker
finds a method with rustc's receiver probe for inherent impls (by value, then `&`, then
`&mut` at each auto-deref step; a reference matched by value is reborrowed); path calls
adjust nothing. MIR building evaluates the receiver before the arguments (decision 36:
`c.Plus(Change(&mut c))` passes the old `c`), and a `&self`/`&mut self` method's output
lifetime is `self`'s whatever its other parameters. Every function of an impl block is a
`public static` method of the struct's own value type with the receiver as first
parameter (decision 32's lowering), called directly; the IL of a method call is a plain
`call`, which the JIT inlines as it does any small static method. Two-phase borrows (decision 54) cover rustc's two cases, autoref'd
`&mut self` receivers and the implicit reborrow of a `&mut` call argument: MIR marks them
(`BorrowKind::Mut { two_phase }`), and the loan facts treat them as reserved (a shared
borrow that also conflicts with other mutable loans) until the call activates them. New
codes: E0110 (misplaced `self` parameter), E0210 (duplicate associated function, rustc's
E0592), E0211 (impl for a non-struct, E0390), E0212 (unknown associated function, E0599),
E0213 (`self` outside a method, E0424), E0319 (unknown method, E0599), E0320 (method used
as a field, E0615). All 76 staged programs (50 verdicts, 13 run-time, 11 UI) and the tuple
known gap `ok_two_phase_reborrow_tuple_field` agree with rustc and moved into their
harnesses; `self_type.sabi` included, since `Self` is supported. The generator produces
methods (impl blocks, receivers of every kind, associated constructors, method syntax on
places, references, call results and temporaries, chains, and the two-phase shapes
`v.Add(v.Get())` and `Use(m, m.X)`), which removed its workaround for the implicit
two-phase reborrow; 2000 seeds at each of three bases (2300000, 6100000, 9400000) agree
with rustc on all five properties. A `methods` benchmark (structs with methods in a hot
loop; instance methods on structs in the C#) runs at parity with C# in release builds
(p50 in-process 1.00x, process 1.06x) and allocates nothing; checked builds are 1.23x
in-process, the cost of 64-bit overflow checks through runtime helpers (decision 43) that
checked `fibonacci` shows too, not of the calls. The other benchmarks did not move. Gaps:
associated constants (`tests/pending/methods/known_gap/associated_consts.sabi`, E0107;
since done, #48),
`&&P` and `&mut &mut P` receivers at run time (`known_gap/double_ref_receivers.sabi`: borrow
checking accepts them, code generation still rejects `&&T` with E0500 until `Ref<T>`; since
lowered, #11),
trait impls (Phase 6, with `impl Drop` first, decision 46), generic impls, `self: Type`
receivers, methods on primitives, tuples and references (E0211), methods returning `!`
(`!` cannot be written in a signature yet), and C#-facing instance methods (Phase 8 export
shape). `return.Foo()` parses as a method call on an operand-less `return` (E0319, rustc's
E0599, as `(return).Foo()` already was): `return` and `break` take an operand only when
the next token can begin an expression, rustc's `can_begin_expr` (#50; it did not parse
before).

Update (2026-10-29), drops (#12, #37, decision 55): `impl Drop for S { fn drop(&mut self) }`
is accepted for the structs of the file, the only trait impl so far, with rustc's checks
(new codes E0214 target, E0215 duplicate impl, E0216 missing `drop`, E0217 other member,
E0321/E0322 signature, E0323 explicit call, E0324 `Copy` with a destructor, E0418 move out
of a `Drop` type, rustc's E0509, now in the differential harness's borrow family). MIR
building emits a `Drop` at every scope end, early exit and statement end (edition 2021
temporary scopes then, edition 2024's since decision 74: condition temporaries, extended
`let r = &temp`, tail temporaries before the block's locals) and nests cleanup scopes over the blocks where a
panic must drop something. The borrow checker sees those drops (a drop invalidates loans
but is not a use of the references a value holds). Drop elaboration, a new MIR pass after
borrow checking, makes them exact from initialisation dataflow: drop flags where a value
is maybe initialised, per field of plain structs and tuples after a partial move,
`old = move p; p = new; drop(old)` for assignments, and the cleanup scopes' drops at the
points that may panic. Code generation emits drop glue as one static method per type and
each cleanup scope with drops as a `.try`/`fault` region; functions without drops on a
panic path have no exception handling, and the benchmarks' IL is unchanged apart from the
storage markers now removed after copy forwarding. A panic while unwinding aborts as in
Rust (decision 56): cleanup handlers mark the thread, and the entry point's exception
filter, which runs before any handler, fails fast when the mark is set. #37 landed first:
`let _ = place;` is a MIR `PlaceMention`, a liveness use only. All staged programs (26
verdict pairs, 18 run-time programs, 9 UI programs) and both known gaps
(`let_underscore_place`, `panic_in_drop_while_unwinding`) agree with rustc and moved into
their harnesses (the run harness now compares aborts: exit 134 on every platform and the
first panic report); `move_out_of_drop_type` became three E0418/E0509 verdict pairs. The
generator gives half of its non-`Copy` structs an `impl Drop` that prints the struct's name
and a field, never moves out of them, and counts drops as effects when reordering; 2000
seeds at each of three bases (3100000, 5700000, 8300000) agree with rustc on all five
properties. The runs found two compiler bugs and a generator one, all fixed: the reorder
analysis treated a shared reborrow of a `&mut` (`let d = &*m;`) as a read-only alias and
moved a read of the borrowed local past a use of `d`; temporaries were dropped in
declaration order rather than in the order their values were completed (`Make(1).Next();`
dropped `Make(1)` first; `run/drops/temporary_order.sabi`), and, pre-existing since
Phase 4, the backend folded `-C` for a constant `C` holding the type's minimum with
wrapping arithmetic, so a debug build did not panic; MIR building now folds a negated
literal into one constant, as rustc does, and only a constant item is negated at run time
(`run-pass/panics/negate_const_min.sabi`). Gaps: other trait impls (Phase 6);
`std::mem::drop` and `Box`/`String` (Phase 7, decision 48; a by-value function parameter
drops early meanwhile); generic and
`Drop` types holding references (Phase 9: their drop would then be a use); the abort's
standard error after the first report differs from rustc's (.NET's fail-fast message);
Windows' fail-fast exit statuses are mapped to 134 from documentation, not yet observed in
CI; a C# caller catching a panic (Phase 8) must clear the cleanup mark. Performance: the
other benchmarks have no drop glue and stay free of exception handling; the new `drops`
benchmark allocates nothing but runs at about 2.5 times the C# time (p50, in-process,
release and checked). Most of it is one protected region: stripped from the IL by hand,
the program takes 400 ms instead of 920 ms for 10^8 iterations (350 ms with no drops at
all). With it, the JIT copies a struct literal's operand temporary (live in a cleanup
handler) into the aggregate through memory, two 8-byte stores then a 16-byte load, which
stalls store forwarding; building struct literals in place (decision 51 kept
`ldloca`+`initobj`+`stfld`) is the likely fix.

Update (2026-10-31), after nightly runs 11 and 12: drop elaboration emitted the entry
block's argument drop flag writes in `HashMap` order, so the IL differed between two
compilations of the same program (generated-determinism seed 891); the drop paths are a
`BTreeMap` now. The reorder property swapped a write into part of a value with drop glue
past a statement that may panic, which the unwind's `drop` observes (seeds 438 and 498, a
bug in the property's independence analysis, not the compiler). The three mutation scores
had dropped below their thresholds, mostly through tuples; new tests bring them to 94.9%,
95.6% and 98.8% (`docs/TESTING.md`), and one survivor listed as equivalent turned out to
be killable.

Update (2026-11-05), enums and `match` (#8, decisions 57 to 60): `enum` items with unit,
tuple and struct variants and explicit discriminants, variant constructors and literals,
`as` casts of fieldless enums, `impl` blocks and `impl Drop` on enums; patterns (literals,
ranges, bindings with `ref`/`ref mut`/`@`, wildcards and `..`, tuple, tuple-variant and
struct patterns, or-patterns) in `match` with guards, `if let`, `while let`, `let`-`else`,
`let` and parameters; exhaustiveness and reachability by a port of rustc's usefulness
algorithm (decision 58). Enums are value types with a tag and one payload field per variant
(decision 57, C#-facing names by decision 59, checked from C# by `tests/interop/enum_layout`);
matches lower to sequential candidates with rustc's guard semantics (fake borrows,
bindings by reference until the guard holds; a guard may move the scrutinee, decision 60),
and drop elaboration follows partial moves into variants behind drop flags and the
discriminant read at the drop (decision 91).
Everything staged in `tests/pending/enums/` landed (30 run-time programs in
`differential/run/enums/`, verdict pairs in `differential/{moves,loans,enums}/`, UI tests
per stage); the generator covers every construct (paragraph below) and mutation testing on
the changed lines leaves only equivalent survivors (the paragraph after). Benchmark
`enums`: Sabiko takes 1.5 to 1.9 times as long as C# in-process and allocates nothing; the
gap is the candidates re-reading the tag where a decision tree (as in rustc) would switch
once. Known gaps (`tests/pending/enums/known_gap/`): reference patterns `&p` and half-open
ranges (since done, #49), primitive associated constants in patterns (since done, #48), `==`
on enums (Phase 6), a match
through `&&T` (`Ref<T>`; since lowered, #11), string literal patterns (with
`&str`, #10), float range patterns (rejected with a misleading message; since supported,
#49), code that patterns
make unreachable was not borrow-checked (rustc's false edges), and an arm that tests a
scrutinee a failed guard moved out was E0406 (rustc tests once); both fixed by #47
(decision 72, update below). Moving a non-`Copy` field out
of a `Drop` enum was reported at the binding (E0418) where rustc reports E0509 at the
scrutinee; since #50 it is reported as rustc does, at the scrutinee, once per moved-from
place (each arm's variant is its own place), with a label at each binding that moves (each
by-value binding records the scrutinee's span, `LocalDecl::match_span`, rustc's
`opt_match_place`). C# still rejects names Sabiko allows side by side in one type (a field
and a method of one name; an enum method named like a payload field or `Tag`).

Update (2026-11-05), generator for enums and `match` (#8): `sabiko_testgen` declares
enums (unit, tuple and struct variants over primitives, tuples, structs and earlier enums,
some `Copy`, some with an `impl Drop` that matches on `self`, fieldless ones with explicit
discriminants cast with `as`, enum methods, enums in struct fields and tuples) and
generates `match` as a statement, a `let` initialiser and inline, `if let`, `while let`
over a state local, `let`-`else` and destructuring `let`s, with nested variant, literal,
range, or-, `..`, shorthand, `mut`/`ref`/`ref mut`/`@` patterns and guards, on places,
references and temporaries, moving out of the scrutinee where the scope model allows;
every `match` is exhaustive by construction. With the fixes below, 2000 seeds at each of
three bases (1000000, 2000000, 3000000) agree with rustc on all five properties. The runs
found six compiler bugs, all fixed with regression programs: a guard on a match through a reference made the
fake borrow's `&&T` temporary an E0500 (`run/enums/guards_through_references.sabi`), and
so did a guard reading a top-level binding of a `&T` or `&mut T` scrutinee (now a shared
reborrow of its target, `run/enums/guards_on_mut_references.sabi`); a `let` or `let`-`else` with a `ref`/`ref mut` binding did not extend
its initialiser's temporary (a false E0413), and a failing `let`-`else` ran its `else`
before dropping the initialiser's temporaries (`run/enums/if_let/let_else_temporaries.sabi`);
casting a fieldless enum that implements `Drop` was accepted (`ui/typeck/enum_casts.sabi`),
and so was `-(-128i8)`, whose literal rustc reads as `128i8` (only the outer of two
negations counts; `ui/typeck/literal_ranges.sabi`).
The reorder analysis now counts a `ref` binding as taking its scrutinee's address. Gap
found and not fixed: rustc borrow-checks code that patterns make unreachable (false edges
between match candidates, the `else` of an irrefutable `if let`/`let`-`else`) and Sabiko
does not, so an assignment to an immutable binding there is E0384 in rustc only
(`pending/enums/known_gap/unreachable_arms_borrowck.sabi`, seeds 2001893 and 3000551,
where a move in an unreachable arm made a later use an error in rustc only); MIR building
needs false edges. The generator makes no pattern unreachable (the arms before a cover
are guarded, a cover's arms are disjoint, an `if let` or `let`-`else` pattern surely
refutes; a validity test checks that Sabiko reports no unreachable pattern) and skips no
check after a `match`'s first arm or in an `else`. Since #47 (decision 72) MIR building has
the false edges and the generator makes unreachable arms and `else`s again.

Update (2026-11-05), mutation testing of enums and `match` (#8) on the lines the branch
changed (`docs/TESTING.md`): before the new tests, 81.4% (`sabiko_types`), 88.7%
(`sabiko_mir`), 87.3% (`sabiko_codegen`) and 80.0% (`sabiko_borrowck`), after them
97.3%, 99.1%, 94.5% and 100%, with only equivalent survivors left. The survivors found four
bugs, now fixed: a repeated variant name with explicit discriminants panicked
the type checker, a local as a range pattern bound was accepted and its function never
built (a `MissingMethodException` at run time; E0315 now), `match r.F` through a reference
`r` could omit an uninhabited variant rustc requires, and a pattern with an unresolved path
was also reported as non-exhaustive, refutable or unreachable. A guard may now move the
scrutinee out, as in rustc (decision 60). Gap: an arm after such a guard that tests the
moved scrutinee again is E0406, which rustc accepts (fixed by #47, decision 72: the
program is now `run/enums/move_scrutinee_in_guard_then_test.sabi`). Also noticed:
a float range pattern (`0.0..=1.0`, valid Rust) is rejected as "only `char` and numeric
types are allowed in range patterns", which names `f64` as not numeric.

Update (2026-11-05), arrays and slices (#9, decision 61): `[T; N]` types with constant
lengths (literals, `const` items, constant arithmetic; constants are now evaluated before
item signatures, so signatures use them, and a local in a length is E0220), array literals
`[a, b]`/`[]`, repeats `[x; N]` (`Copy` operand for `N >= 2`, E0334), indexing through any
number of references with a `usize` index (E0335, E0336), `.len()`, `&[T]`/`&mut [T]` with
unsizing coercions from `&[T; N]`/`&mut [T; N]` at every coercion site and `&mut [T]` to
`&[T]`. MIR has `Index` projections, `Len`, `Repeat`, array aggregates and pointer
coercions; the borrow checker never compares indices (`&mut a[0]` and `&mut a[1]`
conflict, as in rustc), treats an element as part of its array for mutability and
initialisation, and rejects moves out of elements (E0420, rustc's E0508, now in the
differential harnesses' borrow family). Arrays are inline-array value types and slices
spans; every element access checks its index explicitly and panics with rustc's message and
location, in release builds too, before the span's own check, which the JIT then removes in
`while i < s.len()` loops (one compare per iteration, `DOTNET_JitDisasm` checked). Arrays
with drop glue drop their elements first to last, also when one of them panics. Everything
staged in `tests/pending/arrays/` landed: 50 verdict programs in
`tests/differential/{loans,moves,mutability}/`, 24 run-time programs in
`tests/differential/run/arrays/` plus the known gap `arrays_of_enums` (it only needed #8),
14 UI programs in `tests/ui/{typeck,resolve}/`; slice patterns are now E0107. The `arrays`
benchmark (a sieve over `&mut [bool]`, insertion sort over `&mut [i32]`, a 64×64 matrix
product) runs at 0.96x (release) and 0.99x (checked) of C#'s time in process and 1.24x per
launch, allocating only for printing an `f64`. Known gaps (`tests/pending/arrays/known_gap/`):
range indexing and slicing (ranges are not expressions yet), slice patterns, `for` loops,
`==`/`<` on arrays and slices (Phase 6), `const` items of array type (E0315; since
decision 124 they can), slice methods other than `len()`, arrays and slices of references (E0500 then; lowered since
#43, decision 77), and rustc's deny-by-default
`unconditional_panic` lint for constant out-of-bounds indices, which Sabiko did not run
(it had no constant-propagation lints, like `arithmetic_overflow`; both since #44, decision
73): such programs compiled
and panicked at run time. `.get(i)` moved to Phase 6 with `Option` (decision 47).

Update (2026-11-05), generator for arrays and slices (#9): `sabiko_testgen` declares
`[T; N]` of primitives, tuples, structs (`Copy` or not, with `impl Drop` or not), enums
and arrays, with lengths 0 to 4 spelt as literals or `usize` constants, as locals, fields,
enum payloads, tuple elements, parameters and returns, and `&[T]`/`&mut [T]` parameters,
returns and annotated `let`s coerced from references to arrays; it generates array
literals, `[]`, `[x; N]`, element reads, writes, compound assignments, borrows, method
calls and scrutinees with constant and computed indices (sometimes out of bounds or
overflowing), `.len()` and `while i < s.len()` loops (docs/TESTING.md). With the fixes
below, 2000 seeds at each of three bases (7000000, 8000000, 9000000) agree with rustc on
all five properties. The runs
found four compiler bugs, all fixed with regression programs: `*s` for a slice reference
was E0208 even where it is only borrowed, indexed or measured (`&*s`, `(*s)[i]`,
`(*s).len()`; `run/arrays/slice_places.sabi`); an out-of-bounds index under a borrow
(`&mut a[i]`) or in the initialiser of a `let` with a `ref` binding panicked at the `&` or
the pattern instead of at `a[i]` (`run/arrays/index_out_of_bounds_borrow.sabi`,
`index_out_of_bounds_ref_binding.sabi`); `[x; 0]` dropped `x` at the end of its statement
instead of at once (`run/arrays/drops_zero_repeat.sabi`); and a failing `let`-`else` with a
`ref` binding left its initialiser's cleanup scope open, so a value with drop glue made in
its `else` block crashed MIR building (`run/enums/if_let/let_else_ref_binding_return.sabi`,
not specific to arrays). The generator leaves out the known gaps (slice patterns, ranges,
array comparison, arrays of references, `for` loops).

Update (2026-11-05), mutation testing of arrays and slices (#9) on the lines the branch
changed (`docs/TESTING.md`): before the new tests, 75.7% (`sabiko_types`), 83.3%
(`sabiko_mir`), 82.0% (`sabiko_codegen`) and 65.2% (`sabiko_borrowck`), after them 100%,
98.8%, 96.6% and 91.3%, with only equivalent survivors left. The survivors found three
bugs, now fixed: `let s: &[_] = &a;` panicked the compiler (the coercion's target kept the
unresolved `_`), and two bounds checks were lost, so an index out of bounds did not panic:
an element read whose value is discarded (`a[i];`, deleted by copy forwarding) and the
read of a `()` element. Also noticed, and fixed: E0420's note named an element behind a
reference `*s[_]` where rustc writes `s[_]`.

Update (2026-11-05), strings and range slicing (#10, decision 62): ranges `a..b`, `a..`,
`..b`, `..`, `a..=b` and `..=b` parse as the whole index of `e[...]` (elsewhere E0107;
range values need `Range<T>`, Phase 6). Indexing a `&str`, an array or a slice by a range,
through references, is a `str` or `[T]` place that can be borrowed (`&s[1..]`, `&mut
a[..2]`), indexed (`a[1..][0] = 5`) or measured (`s[2..].len()`). MIR lowers it as rustc
lowers its `Index::index`/`IndexMut::index_mut` call: a borrow of the base (mutable where
the place is written, borrowed `&mut` or bound `ref mut`; not two-phase), unsized from an
array, then the bounds, then the new `Rvalue::Subslice`, whose reference borrows what the
base does, so the borrow checker needed no new rule. The backend checks the bounds inline
in rustc's order and slices the span; a failure panics with rustc's message ("start byte
index 7 is out of bounds for string of length 5", "range end index 9 out of range for
slice of length 5", ...) located at the `[`, as rustc locates its `Index` call, in release
builds too. `.len()` works on `&str`, the six comparisons on two `&str` (runtime
`Str.Equal`/`Str.Compare`, by UTF-16 code unit), and string literal patterns in `match`,
`if let`, `while let` and `let`-`else` (the usefulness port already handled them).
Strings stay UTF-16: lengths and indices count code units where rustc counts UTF-8 bytes,
so the corpora keep strings ASCII. Also fixed: a string literal holding a NUL was cut short
there by `ilasm`; it is emitted as a `bytearray` now (`run/strings/len`). Everything staged
in `tests/pending/strings/` landed and agrees with rustc: 39 verdict programs in
`tests/differential/{loans,moves,mutability}/` (among them `&mut a[a.len() - 1..]`, E0502,
the borrow being taken before the bounds), 48 run-time programs in
`tests/differential/run/{strings,arrays}/` (every panic message and location), 9 UI
programs in `tests/ui/{parse,typeck}/`. Known gaps: range values (`let r = 1..3;`),
comparing `str` places (`*s == *t`, E0208) and `&&str` operands (E0500 until #11, since
lowered), `&str`
in structs and enums (lifetimes, Phase 9) and arrays (since #43, decision 77), and every other `str` and slice method (`chars()`,
`is_empty()`, ..., #45).

Update (2026-11-05), generator for strings and range slicing (#10): `sabiko_testgen`
generates `&str` locals, parameters and returns (`fn F(s: &str) -> &str` by elision),
ASCII string literals with escapes, range places of strings, arrays and slices in all six
forms with constant and computed bounds (sometimes out of range, reversed or overflowing:
about 3.5% of borrow-clean programs end in a slicing panic), borrowed, indexed, measured,
sliced again and walked in loops, `.len()` and the six comparisons of `&str`, and `match`,
`if let`, `while let` and `let`-`else` on strings (docs/TESTING.md). 2000 seeds at each of
three bases (10000000, 11000000, 12000000) agree with rustc on all five properties. The
runs found two compiler bugs, neither specific to strings or ranges and both older than
#10, which the generator avoids with TODOs (#54): while unwinding, an evaluated operand with drop
glue of a block's tail is dropped after the block's locals instead of before them (`let a
= D { .. }; G { A: D { .. }, B: 10 / k }`), and an evaluated call or aggregate operand with
drop glue is dropped after a later operand's statement temporary instead of before it
(`Use(D { .. }, Get(&D { .. }, 0))`). Both look like an operand dropped in an enclosing
temporary scope rather than its own. They also found three generator bugs, fixed. Both
compiler bugs are fixed (decision 71): an operand with drop glue goes into a scope of the
call, aggregate or assignment that consumes it, as in rustc, and the generator's TODOs are
gone (`tests/differential/run/drops/unwind_tail_operand.sabi`,
`unwind_operand_temporary.sabi`). With the shapes generated again, 2000 seeds at each of
the bases 12000000, 17200000 and 22000000 agree with rustc; base 12000000 found one more
case of the same kind in destructuring assignment (seed 12001627,
`unwind_destructuring_assign_place.sabi`), fixed too.

Update (2026-11-05), mutation testing of strings and range slicing (#10) on the lines the
branch changed (`docs/TESTING.md`): before the new tests, 77.8% (`sabiko_types`), 90.7%
(`sabiko_mir`) and 91.7% (`sabiko_codegen`), with `sabiko_parser` and `sabiko_borrowck` at
100%; after them 100% everywhere but `sabiko_codegen`, whose two survivors are
equivalent. Among the killing tests: slicing is a point that may panic for drop
elaboration (`run/strings/drops_unwind_slice`).

Update (2026-11-05), the last comparison verdict gap (decision 63): rustc's
`PartialEq::eq(&r, ..)` borrows the left operand's reference *itself*, so
`r == { r = &y; r }` is E0506 there and was accepted here. MIR building now adds a shallow
fake borrow of a left place operand (`&fake shallow r`), mentioned once the right operand
ran; it conflicts with writes, moves and mutable borrows of the place and its prefixes, not
with accesses through it (the reborrow `&*r` checks those), and emits no code, so the IL of
every run-pass, run-time differential and benchmark program is unchanged but for local
names. `&str` operands, which are copied rather than reborrowed, get it too
(`s == { s = "b"; s }`). Twenty `tests/differential/loans/*compare*` programs agree with
rustc 1.99.1. No known comparison verdict gap remains.

Update (2026-11-05), references to references and to `()` (#11, decision 64): `&&T`,
`&mut &T`, `&mut &mut T` and deeper chains are lowered with two wrappers generated into
the module, ``'Ref`1'<byreflike T>`` and ``'RefMut`1'<byreflike T>``, `readonly ref
struct`s holding one `initonly !T&` field `Value`. A reference local that a borrow takes
the address of is declared as its wrapper (a borrowed reference parameter is copied into
one on entry), every reference element of a tuple is a wrapper field, and the referent of
a `&&T` is therefore a wrapper: a read is `ldfld Value` on its address, a write (a
retarget through `&mut &T`) stores a new wrapper. References nobody borrows stay bare
managed pointers, so programs without `&&T` compile to the same IL as before; `&&str` and
`&&[T]` point at the span value and need no wrapper. A `&()` (or `&&()`) is lowered as
`()` is: no storage, `Unit` as a parameter or tuple element, `void` as a return. MIR
already dereferenced comparison operands, so `&&T` and `&&str` comparisons needed no new
lowering (the shallow fake borrow of a compared reference, decision 63, is a `&&T`
temporary too, but emits nothing and gets no slot); the three known gaps staged by #6, #7 and #8 (`&&` receivers, a match through
`&&Enum`, auto-deref through `&&(..)`) now run. Everything staged in `tests/pending/refs/`
outside `known_gap/` landed and agrees with rustc: 27 run-time programs in
`tests/differential/run/refs/` and 23 verdict programs in
`tests/differential/{loans,moves,mutability}/`. `tests/interop/ref_wrappers` builds
`Ref<int>`, `Ref<Ref<long>>` and `RefMut<int>` in C# and passes them to Sabiko; C# cannot
read `Value` (CS0570), so wrappers are opaque to it. The generator produces double
references in about 45% of borrow-clean programs (docs/TESTING.md); 2000 seeds at each of
the bases 4000000, 5000000 and 6000000 agree with rustc on all five properties. They found
two borrow-check divergences, both fixed since: `&mut m` was rejected while a reborrow
through `m`'s shared deref lived (`let d = &*m; let a = &mut m;`, accepted by rustc
because a loan behind a shared reference does not conflict with `m` itself; #56, decision
69), and a guard fake-borrowed a scrutinee no pattern reads (`match p { _ if g => .., _
=> .. }` while `p` is mutably borrowed; older than #11; #57, decision 65). Known gaps (#58 unless noted): deref
coercion (`&&i32` to `&i32`, E0300), `'static` promotion of `&7` retargeted through `&mut &i32` (#106), explicit lifetimes on double
references (Phase 9), and arrays and slices of references (since #43, decision 77). Mutation testing of the
changed codegen lines (docs/TESTING.md) caught 91 of 98 viable mutants before the new tests and 94 after them;
the 4 survivors are equivalent, and the killing tests found no bug.

Update (2026-11-06), guard fake borrows follow rustc's set (decision 65, #57): a guard used to
fake-borrow the whole scrutinee, so `let r = &mut p; match p { _ if g => 1, _ => 2 };
r.A += 1;` was E0408 where rustc, whose patterns there inspect nothing of `p`, accepts it
(found by generator seed 5001979 while #11 was written, though older than it). MIR building now
collects rustc's set across every candidate of the match: each place a test reads, the
places before a `Deref` in it, and the places before a `Deref` in each binding's place;
every guard of the match takes all of them, and a match whose patterns test nothing takes
none. The loans are shallow, as rustc's are: they do not cover the places below their own
(a guard may write the payload of an enum whose variant it tested), and taking one is no
access: in rustc it conflicts with no loan, so a guard may write a tested place through a
`&mut` taken before the match (fixed after generator seed 12800375 found that Sabiko made it
a read). A range covering
its whole integer type (`0u8..=255`) now tests and reads nothing, as in rustc. Besides the
false errors, the old borrow missed one rustc error: the guard of `match *v { y if { v =
&b; .. } => .. }` may not retarget `v` (E0510), which Sabiko accepted. Twenty-four programs in
`tests/differential/loans/*guard*` agree with rustc 1.99.1; the MIR fixture
`guard_fake_borrows.sabi` pins the sets. The staged
`tests/pending/refs/known_gap/guard_fake_borrow_of_unread_scrutinee.sabi` is now
`tests/differential/loans/ok_guard_wildcard_scrutinee_mutably_borrowed.sabi`, and the
generator no longer withholds guarded arms from a mutably borrowed or moved scrutinee;
2000 seeds at each of the bases 10600000, 11700000 and 12800000 pass all five properties.

Update (2026-11-06), guards over a scrutinee reached through a reference (#61, after
decision 65): `match *m { E::A(n) if { m = &z; true } => n, _ => 0 }` printed `0` before
decision 65 and is E0419 since; #61 adds rustc-checked programs for the variant test, a
nested `**mm` (`*mm = ..`) and a tuple field `*t.0` (`t = ..`), a UI test and hand-built
MIR tests (`differential/loans/*match_guard*`, `ui/borrowck/guard_assigns_deref_scrutinee_ref.sabi`).
An access that conflicts with several of one guard's fake borrows (`&mut m` with those of
`*m` and `m`) is now reported once, as rustc does, not once per fake borrow.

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

Update (2026-11-07), benchmark trend (decision 68): the nightly benchmark reports used to
live only in job summaries and 90-day artifacts. On Mondays the nightly benchmarks job now
also appends each benchmark's p50s to `benchmarks/results/history.json` with
`benchmarks/trend.py` and commits it with `benchmarks/results/trend.svg`: Sabiko/C# ratios
over time, steady state and end to end, in both configurations, as a geometric mean and per
benchmark. The other nights commit nothing. Gaps: no alert on a time regression (time is
still never gated), and the history starts with the first weekly run, so the earlier
hand-measured reports (`results/latest.md` and the paragraphs above) are not in it.

Update (2026-11-07), match borrow checking as rustc's (#47, decision 72): MIR has rustc's
`FalseEdge` terminator. After each candidate's tests a false edge leads on to its guard and
bindings and, for the borrow checker only, to the next candidate (for the last candidate of
an `if let`, `while let` or `let`-`else`, to the no-match path), so an arm or alternative
after an irrefutable one, and the `else` of an irrefutable `if let` or `let`-`else`, are
borrow-checked as in rustc: assigning an immutable binding there is E0384, a double move
E0382, a move there makes a later use E0382, and a local initialised only in the body of an
irrefutable `if let` or `while let` is possibly uninitialised after it (E0381). Drop
elaboration first turns false edges into `goto`s and simplifies, so that code never reaches
code generation. Within a match each place is now tested once along a path: a discriminant
read, and the value of a place several candidates compare, goes into a temporary that a
later candidate reuses when every path to it made the read. An arm after a guard that moved
the scrutinee out and failed therefore no longer reads it (it was E0406; rustc accepts),
while one testing a place some path has not read yet still reads it, as rustc does (E0382
on both sides). A `match` on an enum loads its tag once instead of once per arm (#51). The
staged `unreachable_arms_borrowck.sabi` became twelve verdict programs in
`differential/{moves,mutability}/*unreachable*`, `*irrefutable*` and `*guard_moves*` (two
of them `ok_`), and `move_scrutinee_in_guard_then_test.sabi` a run-time program in
`run/enums/`. The generator now makes early unguarded arms (sometimes irrefutable, so every
later arm is unreachable), possibly irrefutable `if let` and `let`-`else` patterns, repeated
string literals and unguarded string bindings before the last arm; 1500 seeds at each of
the bases 47000000, 48000000 and 49000000 pass all five properties.

Update (2026-11-07), constant-propagation lints (#44, decision 73): rustc's deny-by-default
`arithmetic_overflow` and `unconditional_panic` are now E0600 and E0601, reported when code
is generated, as rustc does, and allowed with `sabikoc -A <lint>` (run-pass programs that
overflow on purpose say `//@ allow: arithmetic_overflow`). `sabiko_mir::lint` ports rustc's
`KnownPanicsLint` onto Sabiko's MIR; where the two MIRs differ, MIR building moved closer to
rustc's (conditions, guards and the left operand of `&&`/`||` are control flow rather than
a `bool` temporary; `4..=4` is one test; literal tests order their edges as rustc's switch)
and the walk carries facts from switch edges so that a test a candidate repeats is decided
as rustc's decision tree decides it. A new generated-program property builds each program
with rustc with both lints denied: over 10000 seeds at four bases (1, 1000000, 12000000,
47000000) Sabiko reports no lint rustc does not, and misses at least one of rustc's in 34
programs; the hand-written corpus (`tests/differential/lints/`, `tests/ui/lints/`, checked
by `crates/sabikoc/tests/const_lints.rs`) agrees exactly. Gap: those misses, all where
Sabiko's MIR walks in another order than rustc's or keeps a value rustc's drops a block
earlier (documented in decision 73). Found on the way: `(_, _) = (x, [])`, which rustc rejects
(E0282, the type of `[]` is not inferred; generator seed 1002197), passed Sabiko's type
check and hit an internal error in MIR building; it is now E0313 on the `[]`, and the
generator writes a value assigned to `_` with a type of its own (#78).

Edition 2024 (#81, decision 74): the language and every rustc oracle moved from edition
2021 to 2024. Tail-expression temporaries are dropped before the block's locals (#82),
`if let` scrutinee temporaries before `else` (#83), `mut`/`ref` bindings under a
by-reference default binding mode are E0337 (#84), and the never type falls back to `!`
(#85). Two differential programs that tested 2021's by-value `mut` binding were removed
(now UI tests), and new ones pin 2024's drop order and the tail temporary that can no
longer escape its block. Temporary lifetime extension through a block's tail (#88, both
editions) and let chains (#86) landed later (decisions 78 and 79, below).

Operands of type `!` (#87, decision 75): `1 == return true` was accepted, because the type
checker coerced a `!` operand to the other operand's type; rustc rejects it in every
edition (no `i32: PartialEq<!>`). Operators now judge `!` operands as rustc's trait
selection does (SPEC 11.2, Operators); 92 of 93 probe programs over every operator agree
with rustc (the other compares tuples, not yet supported;
`tests/ui/typeck/never_operands.sabi`, `differential/never/ok_never_operands.sabi`).

Associated constants (#48, decision 76): `const` items in inherent `impl` blocks of structs
and enums, reached as `Type::Name` and `Self::Name` in expressions, patterns, array lengths
and other constants, and the primitive types' constants (`i32::MAX`, `u8::BITS`,
`f64::EPSILON`, `f32::NAN`; `char::MAX` is E0318 by decision 31). An impl constant is a
`DefKind::Const` member like an associated function is a `DefKind::Fn` one, so the constant
evaluator, patterns and MIR treat it as any `const` item; a primitive one gets a definition
of its own the first time it is used, typed and valued from a table. The two staged
programs moved to `differential/run/` with six more, the UI tests
`resolve/associated_consts` and `typeck/associated_consts` agree with rustc line for line
(but `char::MAX`, and a cycle reported where it closes), and the generator writes the
boundary of an integer type as `T::MIN`/`T::MAX` half the time. That found a bug as old as
constant patterns: a constant pattern looked through a reference like a literal, so
`match &mut k { Z => .. }` was accepted (rustc: E0308, constants do not adjust); it is E0300
now (`typeck/const_patterns_through_refs`). Sweeps of 400 seeds at bases 1, 3000000 and
52000000 agree with rustc.

Arrays and slices of references (#43, decision 77): `[&T; N]`, `[&mut T; N]`, `[&str; N]`,
`&[&T]`, `&mut [&mut T]`, `&[&str]` and arrays of tuples and slices holding references are
lowered. An element that holds a reference is stored as a reference place is (decision 64:
a reference in its `Ref<T>`/`RefMut<T>` wrapper, a span as it is), the array is the same
inline array marked as a `ref struct`, and a slice of such elements is a generated
`Slice<T>`/`SliceMut<T>` view with the span's members, since `Span<T>` cannot hold a `ref
struct`; both were checked in IL on .NET 10 first (decision 64 had assumed an inline array
could not hold one). The staged `arrays_of_references` moved to `differential/run/arrays/`
with six more programs (slices of references as parameters, sub-slices, repeats, nested
arrays, `&&T` and tuple elements, drops through unwinding, and the bounds and range
panics), all agreeing with rustc; `*a[i]` now locates its bounds check at `a[i]`, as rustc
does. The generator writes elements of temporary arrays of references (`["a", s][i]`, `[&x,
&*r][i]`, `[a, b, c][1..][k]`); arrays and tuples of references as locals and parameters
are #92. Its first sweep found a generator bug (a `&mut` local given where a shared
reference was wanted mixed the element types, seed 7000161). Nightly run 23's fuzzer found
a type checker bug from #87: an operation on a diverging variable decided after its result
was used (`let r = y + 1; let _: i64 = y;` with `r` returned as `i32`) was accepted and
built ill-typed MIR; it is E0300 now (`typeck/never_operand_result_used_first`).

Temporary lifetime extension (#88, decision 78): the operand of `&` in any of rustc's
extending positions of a `let` initialiser now lives as long as the bindings: the tail of
a block (`let r = { &Make(1) };`), the branches of an `if`/`else` or `if let`, the arms of
a `match`, the elements of a tuple or array, and the operand of an extending `&` (`let d =
&&&x;`, #58's second item; its staged program moved to `differential/run/refs/`). Before,
only `let r = &<rvalue>;` and tuples of such borrows were extended, and every other case was
E0413. A temporary extended under a block, `if` or `match` is declared, with its cleanup
scope, before that expression, so cleanup scopes still nest with one entry; one written on
a single branch gets a drop flag. New programs: ten compile-time `ok_`/`err_` ones in
`differential/loans/` (including the non-extending positions: a `break` value, a call
argument, an assignment, a block's local), six run-time ones on drop order and unwinding
in `differential/run/drops/`, `refs/` and `arrays/`, and a MIR snapshot; the generator
writes `let r = { &e };`, `if c { &a } else { &b }` and `match` forms in about half of its
programs. 1000 seeds at each of the bases 1, 8800000 and 61000000 found a reordering-analysis
bug (an extended temporary with drop glue swapped past a panicking statement, seed 8800445;
a borrow of a value with drop glue now counts as an effect) and two older lint
divergences, now #95 (a `match` arm a known variant rules out is still visited when a
pattern has `..`, seeds 8800051 and 8800299); everything else agrees with rustc. Two older
coercion gaps found on the way are #94 (an unsized block element of a coerced tuple fails MIR validation, and
`&[&[1, 2], &[3]]` as `&[&[i32]]` is E0300).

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
#58 (deref coercion), #92, #94, #95, and let chains (#86, since landed: below).

Let chains (#86, decision 79), after the phase: `if let Some(x) = a && x > 0 && let Ok(y)
= F(x) { .. }`, and the same in `while`, were E0100. A `let` is now an expression inside
an `if`/`while` condition, and every one must be an operand of the condition's outermost
`&&` chain (E0102 otherwise, rustc's "expected an expression, found `let` statement");
each binds for the operands after it and for `then`. MIR building gives chains their own
lowering (a lone `if let` keeps its own): one scope for the condition, holding each
`let`'s scrutinee temporaries and bindings through `then`, every other operand branched
on in a scope of its own, and each failure dropping what the condition holds before
`else` or the loop's exit, which is rustc's order on every path, unwinding included. New
programs: nine compile-time ones in `differential/let_chains/` (scopes, moves and borrows
across operands, `mut` bindings, a `while` chain's borrows ending each iteration), five
run-time ones in `differential/run/let_chains/` (drop order on success and on each
failure point, `return`/`break`/`continue` out of a chain, a value-producing chain with
extended borrows, `else if` chains, a diverging scrutinee, three unwinding programs), UI
tests for the rejected shapes, scopes and operand types, and a MIR snapshot. The
generator writes chains in half of its `if let` and a third of its `while let`
statements. 1200 seeds at each of the bases 8600000 and 62000000 agree with
rustc except one: seed 8600015, an older borrow-checker gap the shifted random stream
reached, now #100 (a `match` guard reading the scrutinee while a `ref mut` binding holds
it is accepted). On the way, the generator stopped writing `&mut (d[i])` as an extended
borrow of a temporary (a place borrow; seed 279) and stopped binding a bare `&mut` or
`&mut &mut` local whole inside a loop it was declared outside (a move per iteration; seed
8600601). Open: `if let` guards in `match` arms, which rustc 1.99 accepts (#98), and a
constructor pattern against a `!` scrutinee, E0300 in Sabiko in every pattern position
(#99).

Match guards bind as rustc does (#100, decision 80): seed 8600015 showed Sabiko accepting
a guard that reads the scrutinee while a `ref mut` binding the arm uses holds it (rustc's
E0503). A matrix of 26 guard shapes found two more of the kind: a guard writing a place a
`ref` binding covers, or a place a by-value binding will copy (E0506). The bindings are
now made before the guard's fake borrows; a `ref`/`ref mut` one takes its arm's reference
then (the guard sees a `ref mut` one through `&&mut`), and a by-value one's reference
lives to the guard's end. All 26 shapes now agree with rustc. New programs: eleven in
`differential/loans/` and a run-time one (`run/matches/guard_ref_bindings`, a failed guard
on one or-pattern alternative before the next binds the same names); a `RefMut` case in
the `guard_fake_borrows` MIR snapshot. 1200 generated seeds at each of the bases 8600000
and 63000000 agree with rustc except one constant-propagation lint, seed 63000676, an older
divergence of #95's kind (a condition that is itself an `if` lets the lint visit a dead
branch), added to #95.

Coercions at block tails and through `&` (#94): a block or `if` whose tail an unsizing
coercion changed kept its own type (`&[i32; 2]`), so as an element of a coerced tuple or
array, or as a call argument, it was lowered into a temporary of that type and failed MIR
validation (a debug-build panic; `({ &a }, 1)` as `(&[i32], i32)`, `F({ &a })`, `[{ &a }]`);
it now has the coerced type, as a `match` already had. And an array literal borrowed where
a `&[T]` is expected now has `T` elements (rustc's rvalue hint), so `let c: &[&[i32]] =
&[&[1, 2], &[3]];` is accepted instead of E0300. New: a run-time program
(`run/arrays/coerced_block_and_nested_elements`) and a `CoercedTails` case in the
`arrays_coercions` MIR snapshot.

Constant-propagation lints Sabiko reported and rustc did not (#95). Two causes, both in
which locals hold values. A borrow in an arm an earlier arm subsumes (`Waiting(_, ..)`
before `Waiting(s, ref mut k)`) made the scrutinee unknown, so the dead first arm was
linted; rustc's decision tree has no such arm when it lints, so the borrow now counts only
in the blocks a walk reaches when repeated tests are decided by earlier ones alone
(`kept_by_tests`; no value decides an edge there, since rustc keeps both arms of `if
false`). And a shared borrow of a constant temporary holding a repeat expression (`[1.5f32;
2]`) is promoted by rustc, which Sabiko's promotion model did not know. The issue's own
minimal reproducers had been reduced with `--emit=metadata`, which skips rustc's MIR
lints; the seeds were regenerated with the generator at the commit that found them and
checked with full compilation. New: `differential/lints/ok_borrows_rustc_removes_or_promotes`
(also the cases both compilers still lint: a guard on the first arm, a borrow in `if
false`). 2000 generated seeds at each of the bases 8800000 and 63000000 agree.

Patterns against a diverging scrutinee (#99): `match return 1 { E::A(b) => b, E::B => 2 }`,
`if let E::A(b) = return 1`, a literal pattern, `while let` and let chains were E0300 (the
pattern checked against `!`), while rustc gives the scrutinee a fresh type the patterns
decide. They now follow rustc's `demand_scrutinee_type`, including its exception: with an
explicit `ref` binding the scrutinee's own `!` is matched, so `let E::A(ref b) = return 1
else { .. };`, which Sabiko accepted, is E0300 like rustc's E0308. A `while let` with a
diverging scrutinee had no lowering (it was never type-correct before) and now leaves at
the scrutinee, as `if let` does. New: `run/control/diverging_scrutinee_patterns` and the
UI test `typeck/never_scrutinee_ref_binding`.

The last verdict divergences of #26: `Print`/`PrintLine` now take references to printable
values, through any number of references (`PrintLine(&x)`, `&&s`, `&mut f`), as rustc's
`Display` for `&T` and `&mut T` does; the argument is dereferenced when the call is
lowered, so validation and codegen see the value as before. Constant promotion (`&4` as a
`'static` reference) needs static storage and moved to its own issue, #106. The `!`
fallback rows went to #85 and #87 earlier, and `(&return 1).X`'s message already names
`&!`. New: `run/strings/print_through_references`.

`if let` guards (#98, decision 81), the last open piece of the edition 2024 pivot (#81):
`p if let q = e && c =>`, which rustc 1.99 accepts, was E0102. A guard is now parsed as a
condition and lowered by the let-chain lowering in a scope of its own; where it holds,
what it holds is handed to the arm and lives to the arm's end, dropped after the arm's
locals and before the pattern's bindings; where it fails, it is dropped before the next
candidate. New: eight compile-time programs in `differential/let_chains/` (the arm's
bindings seen through references, `ref mut` bindings, moves only when the arm is taken),
three run-time ones in `differential/run/matches/` (drop order on every path, or-pattern
alternatives, two unwinding programs) and a MIR snapshot. The generator writes `if let
<literal> = <place>` guards, sometimes followed by `&&` and a comparison. 1200 seeds at
base 66000000 found a generator regression from #86: `stmt_if_let` took its snapshot of
moved locals before generating the scrutinee, so a scrutinee that moved something (an
inline `match sum { .., d => .. }`) left it usable in `else` (seed 66000512); the snapshot
is taken after the scrutinee again.

Generator coverage of aggregates of references (#92, in part): `[&T; N]`, `&[&T]`, `(&T,
U)` and `[&mut T; 2]` locals of primitive referents, in a block of their own (read,
written through, sliced, destructured). 1200 seeds at each of three bases found two older
constant-propagation lint divergences: the lint computed with an `f32` literal's `f64`
value (`(100.0f32 / 0.001f32) as u32` was 100000, rustc's 99999; fixed, with
`differential/lints/ok_f32_constants`), and #109 (a string-literal arm after a failed guard
is visited, as rustc's tree does not), and one older generator gap: a range of a range
whose bounds moved something was still measured, which repeats the base's text and moved
it twice (seed 69001088). Parameters of these types, longer-lived locals and `&str`/`&&T`
elements remain open under #92.

String-literal arms after a failed guard (#109): the constant-propagation lint linted `"b"
=> 4usize - b` in `match s { "a" if false => 1, "b" => .., _ => 0 }`, which rustc does
not, because its decision tree never tests `"b"` where `s == "a"` and the path it takes
wipes `b` first. The lint's facts now cover string-literal tests (`==`/`!=` against a
string constant, keyed per walk), so a later candidate's string test that an earlier one
decides takes only the edge rustc's tree would. New: `differential/lints/
ok_string_match_after_guard`. 3000 generated seeds at each of three bases agree except
seed 71001629, an older divergence in the order blocks are visited (#111).

Pattern gaps (#49, decision 89): reference patterns `&p` and `&mut p` (`&Cell::Value(n)`,
`let &(a, b) = &t;`, in parameters, `if let`, `while let`, `let`-`else`, nested and under
`@`), half-open ranges `a..`, `..=b` and `..b`, and float ranges, all as rustc 1.99 with
edition 2024 has them. A `&` pattern matches a reference of its own mutability without
looking through references (E0300 otherwise), resets the default binding mode, and is
E0337 under a by-reference one where the referent is a reference; MIR matches its
subpattern against the dereferenced place, so a by-value non-`Copy` binding under it is
E0407 (rustc's E0507), `ref mut` through a `&` is E0404 (E0596) and its loans and the
guard's fake borrows are those of `*r`. A half-open range compares its one bound; `..MIN`
is E0332 (E0579), `a..=` E0102 (E0586) and `&0..=5` E0100 ("ambiguous interpretation").
Float ranges compare as floats and use rustc's `F64Range` in the usefulness port: they
never make a match exhaustive, but a literal or range inside an earlier one is
unreachable; a NaN constant in a pattern (also inside a tuple constant) is E0332. A `..`
outside a tuple or tuple-struct pattern (`&..`, a whole pattern `..`, accepted before) is
E0100. Borrow-checker messages no longer name a place rooted in an unnamed local (a
parameter's pattern): "cannot move out of a shared reference", "cannot borrow data in a
`&` reference as mutable", "value" elsewhere, as rustc words them (`describe_any_place`);
a variant field behind a reference is named `r.0`, not `*r.0` (rustc's E0507 says "`r` as
enum variant `Full`"). A parameter's pattern binds from a mutable argument, as in rustc,
so `(ref mut a, b): (i32, i32)` is accepted (it was E0402). `'\0'..` tests nothing. The two staged programs
moved to `differential/run/enums/` with three more (every position of a `&` pattern,
half-open ranges of every integer type and `char`, float ranges with NaN and infinities);
18 verdict programs in `differential/{moves,loans,mutability,enums}/`, one lint program,
nine UI tests and a MIR snapshot. The generator writes half-open ranges (in covers, always
at the open ends of `usize`/`isize`, which it could not cover before), float literal and
range patterns (floats are now scrutinees too) and an explicit `&p`/`&mut p` at the top of
a pattern through a single reference. Moving the generator's draws showed that four
coverage thresholds in `sabiko_testgen`'s validity tests sat above their long-run rates
(measured over 3000 seeds) and had passed on the first 500 seeds by luck; they were set
from those rates. 400 seeds per property at each of the bases 4900000 and 7700000 agree with rustc (verdicts, runs, constant-propagation lints, reorderings).

Drop flags of enum variants (#133, decision 91): an enum dropped field by field (it holds a
value on some paths only, or was partly moved) had each variant's fields flagged from the
discriminant when the enum was written, so a write through a reference went unseen: `let r
= if c { &mut E::A(D) } else { &mut E::A(D) }; *r = E::B;` (generator seed 50241), or a
deferred `let mut x;` changed by `f(&mut x)` or a `&mut self` method, dropped a zeroed `D`
at the end of the scope, and an enum filled through a reference leaked its new fields. The
flags now only say "written and not moved out", and each drop of a part inside a variant
reads the discriminant when it runs, also in cleanup handlers, as rustc's open drop does.
The extended temporaries of the report were one route in; the bug was in drop elaboration.
New: `differential/run/drops/extended_enums_written_through` (`if`/`else`, `match`, `if let`,
nested blocks, tuples and arrays of borrows, nested enums, `&`, no drop glue),
`differential/run/enums/{,unwind_}drop_flags_written_through` (all three failed before) and
the MIR fixture `drop_variants`. 400 generated seeds at bases 50000, 7000 and 123456 agree.
After review: `drop_flags_{moves_and_rewrites,nested_and_generic}` (moves, reassignments
and writes in any order and in loops; nested and generic enums, enums in struct fields,
tuples and arrays) joined them, `CleanupDrop::places` makes every pass that walks, counts
or substitutes places see the guards too, and the validator checks each guard's
discriminant against the variant the dropped place selects. Left, as for #51's tag loads:
each part of an open drop reads its enum's discriminant again, and a `fault` handler loads
the tag once per guarded drop; one switch per enum, as rustc's `open_drop_for_multivariant`
makes, would read it once (a size and speed cost only where a drop is already open).

### Phase 5: Data types

Work
Order (decision 46): tuples and `()` values, then `impl` blocks and methods (with two-phase
borrows), then drop elaboration, then enums and `match`, so that match lowering is written
against drops rather than retrofitted.
- Tuples; `()` as a value with real storage where it is a parameter or field type. Done
  (#6, decision 52; see the status note above). Tuple constants (#50): `const` items may be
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
  `&mut` reborrows in argument position. Done (#7, #15, decisions 53 and 54; see the
  status note above), and associated constants (#48, decision 76).
- Drop elaboration (moved here from Phase 3 by decision 26, given a phase by decision 46):
  drop flags, drops at scope end in reverse declaration order, each droppable scope lowered
  inside `try/finally`. `impl Drop for S` is the one trait impl accepted before Phase 6,
  special-cased as a language item so drops can be observed and diffed against rustc.
  Done (#12, decisions 55 and 56, with `try`/`fault` regions; see the status note above).
- `enum` with unit, tuple and struct variants, non-generic (generic enums come with Phase 6,
  decision 47); `match` with patterns (literals, bindings, wildcards, tuple/struct/enum
  destructuring, guards); exhaustiveness and reachability checking (usefulness algorithm,
  as in rustc). Done (#8, decisions 57 and 58, with `if let`, `while let`
  and `let`-`else`; see the status notes above); match borrow checking as rustc's (#47,
  decision 72) done; `&p` patterns, half-open and float ranges done (#49, decision 89).
- `[T; N]` (via `InlineArrayAttribute`), `&[T]` / `&mut [T]` as spans, indexing, `.len()`.
  Done (#9, decision 61; see the status note above), range slicing with #10, and arrays
  and slices of references (#43, decision 77), slice patterns (#45, decision 123); `for`
  loops and slice methods other than `len()` remain (#45).
- `&str` as `ReadOnlySpan<char>`, string literals (`ldstr` + `AsSpan`, or RVA data),
  basic slicing. No owned string yet; `Gc<System::String>` moves to Phase 7 (decision 48).
  Done (#10, decision 62: slicing with ranges in index position, also of arrays and
  slices, `.len()`, comparisons, string literal patterns; see the status note above);
  range values wait for generics (Phase 6).
- `&T` in generic position lowers to a `ref struct` `Ref<T>` with a `ref T` field;
  generic types that may hold it are emitted with `allows ref struct`. This also lowers
  `&&T`. Done for `&&T`, `&()` and references in tuples (#11, decision 64; see the status
  note above): `Ref<T>`/`RefMut<T>` are generated per module with a `byreflike`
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
  (#14; see the Phase 5 status above), with mutation scores re-measured (nightly run 23).

### Phase 6: Traits and generics

Tracking issue #118. Order (decision 82 for the design):
1. Generic functions and monomorphisation (#114). Done; see the status below.
2. Generic structs and enums (#115): `Pair<A, B>`, `Opt<T>`, `impl<T>` blocks; an
   instance holding a reference is a `ref struct`, as a tuple holding one is. Done; see
   the status below (decision 83).
3. Traits, impls and bounds (#116): `trait` with required and default methods and
   associated constants, `impl Trait for Type` (primitives included), coherence, `T:
   Trait` and `where`, supertraits, method resolution through bounds, `Copy`/`Clone`, and
   `Drop` as an ordinary trait (retiring decision 46's special case). Monomorphisation
   resolves each trait call to its impl's method. First part done (decision 84; see the
   status below), associated constants too (decision 85), and `Copy`/`Clone`/`Drop` as
   traits (decision 86). Done.
4. `core` prelude written in Sabiko (#13, decision 47): `Option`, `Result`, `?`, `unwrap`,
   `expect`, and `.get(i) -> Option<&T>` on slices. `?` converts errors through `From`.
   First part done: the prelude, `Option`, `Result`, `unwrap`/`expect` (decision 90; see
   the status below); `?` and `.get(i)` (decision 93); `?` converting through `From`, with
   generic traits (decision 95). Done.
5. Operator traits, comparisons and derives (#117): `Add`, `Sub`, ..., their `*Assign`
   forms, `PartialEq`/`Eq`/`PartialOrd`/`Ord` on user types and in generic code,
   arithmetic on references, `#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]`.
   `Clone` done (decision 122), the comparison traits and their derives in method form
   (decisions 126 and 131).

Moved out: `dyn Trait` goes to Phase 7, with `Gc`; the C# test that implements a Sabiko
trait goes to Phase 8, which may add opt-in reified exports (decision 82).

Verification
- UI tests: unsatisfied bound, ambiguous method, missing impl item, conflicting impl.
- Run-time differential tests for generic containers and trait dispatch; ILVerify across
  instances.
- An interop test in which C# consumes concrete instances (`Pair<i32, bool>`,
  `Option<i32>`).
- Differential tests and the generator cover every new construct, or each construct the
  generator avoids has a TODO naming its issue; mutation scores re-measured.

Status (2026-11-08): generic functions (#114, decision 82). `fn F<T, U>(..)` on free
functions and in `impl` blocks, called with inferred arguments or a turbofish (`Id::<i32>`,
`x.M::<T>()`, `_` allowed); generic arguments parse on any path segment and after a cast,
and the resolver reports them where nothing takes them (E0223) or in the wrong number
(E0222), with E0221 for a duplicate parameter. A type parameter is `Ty::Param`: it unifies
only with itself, is not `Copy` (a `T` used twice is E0406, as in rustc), cannot be
printed or used with operators until bounds exist, matches only bindings and wildcards,
and may have drop glue. MIR is built, borrow-checked and linted once per generic function;
each `Call` carries its generic arguments, and the borrow checker gives each argument one
region type that every occurrence of its parameter shares, so references flow through `T`
(`let r = Id(&y); y = 5; *r` is E0410, as rustc's E0506). `mono::monomorphize` then
replaces the generic bodies by the instances the non-generic functions reach, with drops,
cleanup scopes and moves fixed for the concrete types; an endless chain of instances is
E0502 at depth 128 or at 65536 type nodes of arguments, and a generic `Main` is E0501. Each instance is a static method named
after it (`'Swap<bool, &i32>'`). Tests: ten compile-time programs in
`differential/generics/`, seven run-time ones in `differential/run/generics/` (tuples,
arrays, `&str`, `&mut` arguments, a borrowed `T = &i32`, drops and unwinding through `T`,
generic methods), a lint one (`lints/ok_generic_functions`: each lint once per generic
body, as rustc), UI tests in `resolve/generic_params`, `typeck/generic_functions` and the
two codegen ones, a MIR and an IL fixture (`generics`), and the generator, whose programs
now and then get the helpers `GenId`, `GenPick` and `GenFirst` and wrap values and shared
references in them. Not yet: generic structs and enums (#115), bounds (#116).

Status (2026-11-08): generic structs and enums (#115, decision 83). `struct Pair<A, B>`,
`enum Opt<T>` and `impl<A, B> Pair<A, B>` blocks, whose parameters alias the type's own
(blocks for one instance or with repeated parameters are E0107 until traits); arguments
are required in types (E0222 "missing generics") and inferred or written after the type
or variant segment in expressions and patterns; an unused parameter is E0340.
Literals, constructors, unit variants and patterns instantiate the type, field types are
read at the instance's arguments everywhere (type checking, exhaustiveness, MIR
building, drop elaboration, the lints, code generation), and `#[derive(Copy)]` holds at
`Copy` arguments. The borrow checker's `RegionTy::Adt` gives an instance's fields its
arguments' origins, so a reference stored in `Opt::Some(&x)` or a struct field keeps its
loan through moves, matches and field reads. Code generation emits each instance as a
value type of its own (`'Pair<i32, bool>'`), a `ref struct` with wrapped reference fields
when it holds a reference, with the instances of its functions as static methods, and
monomorphisation makes a generic `impl Drop`'s `drop` per instance type. Tests: eight more
compile-time programs in `differential/generics/` (references in enums and structs,
moves, derived `Copy`, a returned instance), five run-time ones (constructors and
methods, drops and a generic `impl Drop`, unwinding, references in instances and in
arrays and tuples of instances, methods with their own parameters, `Self`, associated
constants, nested instances), UI tests `resolve/generic_types`, `typeck/generic_types`
and `typeck/generic_enum_exhaustiveness`, a MIR and an IL fixture (`generic_types`), and
the generator's `GenOpt<T>`, `GenBox<T>` and `GenOr` helpers. Open: the instance type
names (`'Pair<i32, bool>'`) are not C# identifiers, so the exit gate's C# interop test
needs Phase 8's naming of exported instances, or a C#-friendly mangling earlier.

Update (2026-12-23), an `impl` block for its own type parameter (#217, decision 110; the
2026-12-03 nightly's `corpus_mutations_never_panic`). `impl<T> T { fn Go(self) { self.A;
} }`, also as `impl<P> P` beside a `struct P` (the parameter hides the struct) and with
arguments (`impl<T, U> T<U>`), panicked in the type checker: the resolver made the type
parameter the parent of the block's members, and the receiver's type became a struct
that does not exist. An inherent block's type is now a struct or an enum or nothing: the
type parameter is E0211 with rustc's E0118 wording ("no nominal type found for inherent
implementation"), or E0223 alone when arguments follow it (rustc's E0109 alone), not the
E0107 "not yet supported" such a block got when it had no member that used `self`. That
E0107 is now only for a block whose type names a struct or an enum: a generic block for
a reference, a tuple or a primitive (`impl<T> &T`, `impl<T> i32`) is E0211 once, for an
unknown name E0201, for a trait, a function or a constant E0203, each without the E0107
it had beside it (rustc reports one error there too, and E0207 as well for the unused
parameter of `impl<T> i32`); a block of a struct whose arguments are not the block's
parameters stays E0107, `impl<T> S` for a struct without parameters among them (rustc:
E0207). A name the block's parameters repeat is E0221 alone as the block's type
(`impl<T, T> T`, rustc's E0403 alone); with arguments after it (`impl<T, T> T<T>`) they
are E0223 as well, where rustc stops at E0403. The block then has no type, as `impl i32` has none: `Self` and `self` in it are
of no known type, and the struct of the parameter's name does not get its members
(E0319/E0212 at their uses, as rustc's E0599). Fewer errors than rustc, which goes on
with `Self = T` and reports E0609/E0599/E0071 in the bodies. Tests: UI
`resolve/impl_for_type_parameter`, `resolve/generic_impl_for_no_type` and
`typeck/impl_for_type_parameter_members`, seven `rej_` programs in
`differential/generics/` and the nightly's program in `differential/prelude/`. Met on the way: empty generic arguments after a type parameter
or a primitive (`T<>`, `i32<>`) are E0223 where rustc accepts them (#218), so `impl<T>
T<> {}` is E0223 and E0211 where rustc reports E0118; and a struct literal or struct
pattern whose path is a type parameter hiding a struct (`fn F<P>() { P { A: 1 } }`)
means the struct, where rustc reports E0574 (#220).

Status (2026-11-08): traits, impls and bounds, first part (#116, decision 84). `trait`
items with required and provided methods and associated functions (any receiver, type
parameters of their own, `Self` in signatures), supertraits, trait `impl` blocks for
structs and enums of the file, their instances, primitives, tuples, arrays and type
parameters (`impl<T: Show> Loud for T`), with parameters of their own and bounds; bounds
`T: A + B` and `where T: A` on functions and `impl` blocks. The resolver gives a trait an
implicit `Self` parameter and each trait `impl` block a definition; `Type::Name`,
`Self::Name`, `T::Name` and `Trait::Name` reach trait members. The type checker collects
the blocks, checks them against their traits (E0216 missing, E0217 extra, E0321/E0322/
E0343/E0344 signatures, E0215 overlap, E0341 supertraits), finds methods by rustc's probe
order through impls and bounds (E0342 ambiguous, E0319 with a hint), judges each use's
bounds at the end of the body (E0341), lets a bound pick an integer literal's type when
one block fits, and requires sized type arguments (E0208, a gap since #114) and, in
provided methods, `Self` behind references (E0208, as rustc without `where Self:
Sized`).
Monomorphisation resolves every trait call at concrete types to the block's method or the
provided method at `Self`; code generation emits them in the module class as
`'<i32 as Show>::Show'`. Tests: ten run-time programs in `differential/run/traits/`,
eight compile-time ones in `differential/traits/` (references returned by trait methods,
by-value receivers, bounds), UI tests `resolve/traits`, `typeck/trait_bounds` and
`typeck/trait_impls` and `typeck/trait_self_sized`, a MIR and an IL fixture (`traits`), and the generator's
`TRAIT_HELPERS` (a blanket `GenKeep` with a provided method returning `&Self`, `GenSign`
for `i32` and `bool`, bounded `GenKept` and `GenSigns`), whose seeds found an older
borrow-checker gap, fixed here: a `match` on a field of a moved struct was not a use.

Status (2026-11-09): associated constants of traits (#116, decision 85). Traits declare
required and provided constants, trait `impl` blocks define and override them (E0216
missing, E0217 for a method where the trait has a constant or the reverse, E0321 for
another type), and `T::N`, `Self::N` and `Type::N` name them (`Trait::N` is E0347). A
constant is evaluated at the type a use names, as rustc does: at a concrete type in any
constant context or when a body's MIR is built, at a type parameter by monomorphisation
for each instance (`ConstValue::Unevaluated` in generic MIR); a failure is reported once
per constant and type with the instance named (E0316; E0503 at monomorphisation, like
E0502 only reported when code is generated), and a length or pattern depending on a
type parameter is E0345/E0346. Tests: the run-time programs
`differential/run/traits/associated_consts.sabi` and `generic_impl_consts.sabi`,
compile-time ones in
`differential/traits/` (`ok_trait_const_*`), UI tests `parse/const_without_value`,
`typeck/trait_consts`, `borrowck/trait_const_evaluation` and
`codegen/trait_const_evaluation`, MIR and IL fixtures (`trait_consts`), and the
generator's `GenSign`, which gained a required and a provided constant read as
`T::BIAS` in `GenSigns` and as `i32::UNIT`/`bool::BIAS` in bodies. The constants of a
generic struct's or enum's `impl` block are evaluated per instance the same way, so they
may read a bounded parameter's constants (`impl<T: Shape> W<T> { const M: u32 =
T::SIDES; }`; `differential/run/traits/generic_impl_consts.sabi`). Not yet: `<T as
Trait>::N` (a parse error).

Status (2026-11-09): `Clone`, `Copy` and `Drop` are traits (#116's last part, decision 86,
retiring decision 46; #116 is done). The resolver defines them as language traits after
the builtins (a user item of the same name shadows one); `impl Drop` is an ordinary
trait `impl` block whose `drop` code generation still emits in the type's class, for the
type's own parameters in order (E0348) and without bounds (E0349). The solver knows
rustc's built-in `Copy` and `Clone` (primitives, `()`, `!`, `&T`, tuples and arrays) and
reads `#[derive(Copy, Clone)]` as impls bounded on every parameter; user `impl Clone` and
`impl Copy` blocks for structs and enums of the file are checked (E0214 for other types,
E0215 with a derive, E0341 for `Copy` without `Clone`, E0417, E0324). Copy decisions
take the body's bounds, so `T: Copy` copies and a trait with `Copy` as supertrait has a
`Sized` `Self`. `.clone()` calls the type's `impl Clone`, and monomorphisation turns the
built-in or derived `clone` of a `Copy` type into a copy; that of a type that is not
`Copy` was E0500 until decision 122 generated field-by-field bodies. Tests:
`differential/run/traits/copy_clone_drop.sabi` and `copy_impls_and_clone_probe.sabi`,
compile-time programs
`traits/ok_copy_bound_parameter_used_twice`, `ok_clone_then_move` and
`err_clone_bound_parameter_moved_twice`, UI tests `typeck/copy_clone_drop_impls` and
`codegen/clone_not_copy` (gone with decision 122; the `Drop` UI tests now go through the
trait machinery; `drop_duplicate_impl` moved to `typeck/`), and the generator's `GenCopied<T: Copy>`,
`GenCloned<T: Clone>` and `.clone()` of `Copy` values. Not yet, after #116: generic traits
(#117), associated types (since done, decision 125), blocks for types holding references or unsized types, `where`
clauses on types other than parameters (`Self` in an inherent block came with decision
120), `where Self: Sized`, bounds on struct and enum parameters, `<T as Trait>::` paths.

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

Update (2026-11-11), mutation scores after the traits work (#125): nightly run 25 measured
`sabiko_types` at 92.0% over three of its four shards (the fourth lost its runner, and
four shards no longer fit the job limit, so the crate now runs as eight). New tests kill 56
of the 97 survivors, chiefly `sabiko_driver`'s `run_corpus`, which compiles every run-time
program to IL in process (the trait programs were only built by `sabikoc`, which this
crate's mutants do not run). That gives 96.6% on those shards. The 41 left are 37
equivalent mutants and 4 not yet killed (`docs/TESTING.md`, Mutation testing). At about
1620 viable mutants, 98% was not reachable with 37 equivalent ones. So the equivalent
mutants are now excluded in `.cargo/mutants.toml`, and dead `Ref`/`Slice` arms in
`could_be`, `match_ty` and `unify` are removed (no trait block's type holds a reference
or a slice). The threshold stays at 98.

Update (2026-11-11), the survivors of nightly run 26 (#142): `sabiko_codegen` scored
94.2% against 95 with 42 survivors, and 12 of `sabiko_types`' 17 were untriaged (#125).
Of the 42, tests kill 17 (the 12 primitive type tokens that only .NET 11's ILVerify
rejects, the missing-`Main` check, the `Print` overload defence, a sub-slice bound's use
count, and `cil_type`'s `&!` arm, reached by a generic type instantiated at `&!`, #158),
one was already caught, 9 were dead code and are gone (redundant guards and arms in
`assign`, `typed_int_const`, `unary`, `negation_fits`, `binary` and `block`; a local
nothing writes now gets no IL local at all), and 15 are equivalent and excluded in
`.cargo/mutants.toml`, each argued in `docs/TESTING.md`. Of `sabiko_types`' 12, tests
kill 8, one is gone, one is equivalent, and two wait for #155: past the trait solver's
depth limit an unsatisfied bound is accepted. Estimated from run 26's counts, about 100%
and 99.6%; the next nightly measures the full crates. The thresholds stay.

Update (2026-11-17), the nightly mutation runs 27 to 32 (#165, decision 97): the score no
longer judges partial results. `scripts/mutants.sh` fails a shard, and `--score` a crate,
when a `mutants.out` has fewer outcomes than mutants (a shard cancelled at the time limit
had passed `sabiko_codegen` on 468 of its 720 mutants), or when cargo-mutants reports an
interruption or a failing baseline. The two mutants that took down runners by exhausting
memory (`select_trait_item`'s padding loop, `strongly_connected_components`' visited
check) are now caught without growing (their tests fail after 35 and 131 seconds); each
test process runs under a memory cap (per process, not per run), and the
log prints every finished mutant. Open: the shards still run into the 150-minute limit,
because every compilation got about five times slower with the core prelude (#153).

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

Update (2026-11-17), the `sabiko_borrowck` survivors of nightly runs 27 to 32 (#166): the
crate scored 92.4% against 93 with 32 survivors, 11 of them from #141, #148 and #154. Tests
kill 17. Two were soundness holes under the mutant (a header pattern over an array of
references, `impl<T> Wrap<T> for [T; 1]`, and a tuple literal of references only, whose
loans were dropped); two more change diagnostics (naming a parameter place that
dereferences a tuple field panicked without the field's type, and a partial assignment
after moves on both branches lost an error); the rest are unit tests for the dataflow
cursor, the initialisation analysis, `bound_region_links`' internal errors, the region
types of types without references, implied bounds and a two-phase reservation at a
block's start. Five were a fix: the loan reporter's per-point guard and shallow-borrow
deduplications dropped real errors when one call activates two two-phase borrows, and
without them the error count matches rustc's (decision 99; two loans of one place
returned together still differed, #174, since fixed by decision 101). Eight were dead or redundant code and are gone:
`link_pattern`'s arm for parts without references (its `!=` mutant was a real hole, now a
differential test), a fast path in `write_dest`, an unused `switchInt` use count, a length
comparison, a redundant destination check and two guards on instances. Two are equivalent
and excluded in `.cargo/mutants.toml`, argued in `docs/TESTING.md`. `sabiko_codegen`'s one
survivor, `intrinsic_call`'s guard, is now a pattern of `FailDebug`'s overloads. Measured
locally, the whole crate scores 100.0% (400 caught, 4 timeouts, 0 missed of 404 viable; the
three `holds_ref` arms the removed guards left reachable only through tuples were missed
in the full run and killed by four differential programs).
Found on the way: for `p.A.B = 1` after `p` moved, Sabiko names `p.A` where rustc names `p`
(rustc reports the shortest moved prefix); the wording is pinned by
`partial_assign_to_a_nested_field_of_a_moved_value`. The threshold stays at 93.

Status (2026-11-11): reborrow or move of a `&mut` decided as rustc does (#132, decision
92). Sabiko reborrowed every `&mut` call or constructor argument, so it accepted `Id(r);
*r += 1;` for `fn Id<T>(x: T)`, `Opt::Yes(r)` and `W { F: r }` of generic types, which
rustc rejects with E0382. The type checker now records a reborrow adjustment at a
coercion site only where the target type is already a reference (`BodyTypes::reborrows`),
and MIR building applies it instead of deciding by itself, at every value position. With
rustc's expected inputs for calls, struct literal hints, the coercion of later `match`
arms to the first and `adjust_for_branches`, the targets are rustc's: of 87 cases checked
against rustc 1.99, all agree but one that needs `impl Tr for &mut u8` (E0107) (arguments of generic and plain functions, methods and
associated functions, turbofish and annotated results, variants and struct literals,
tuples, arrays, `let` with and without annotations, assignments, block tails, `if`,
`match`, `break` values, field, deref and index places). Also fixed, the converse: an
annotated `let x: &mut u8 = { r };` (or `if`, `break r`, a later `match` arm), and
`Take({ r })`, moved `r` where rustc reborrows it. A move into a call's argument now
suggests `&mut *r`, as rustc's E0382 does. Tests: 41 compile-time programs in
`differential/moves/reborrow/`, `run/refs/reborrow_coercion_sites.sabi`, the UI test
`borrowck/mut_ref_moved_into_type_parameter`, the MIR fixture `coercions.sabi`; the
generator writes `let q = r;`, `let q = GenId(r);`, `let q = GenBox { Value: r
}.Value;` and `let q = Some(r).unwrap();` for reference locals, moving a `&mut` one in its
scope model, and `let q: &mut T = GenId(r);` (now and then `(r)`), which reborrows, and
passes `&mut` locals to `GenFirst(r)` plainly.

Update (2026-11-25), the nightly mutation time budget (#165, decision 108): nightly runs
34 to 39 still cancelled every `sabiko_types` shard at 150 minutes, the crate having grown
to 2577 mutants (about 27 runner-hours, of 20). The suites its mutants run compiled their
corpora on one thread; `no_panic`, `differential` and `run_corpus` now compile in
parallel and `differential` caches rustc's answers, so the mutant test command takes 34 s
instead of 85 s on the development machine. `sabiko_types` runs as twelve shards with a
150 s test timeout. Open until a nightly confirms it: whether every shard now finishes.
The crate's score on the partial results is 93.5% against a minimum of 98% (#166), so it
is expected to fail on its survivors once it is judged.

Update (2026-12-23), the `sabiko_types` survivors in the second half of `check.rs` (#166):
the shards finish since decision 108, and nightly run 67 judged the crate at 93.7% against
98 (2577 mutants, 145 missed). This part takes the 42 from line 4751 on. Tests kill 22
(eight UI fixtures and fifteen differential programs, each checked against rustc: an
unknown receiver in a body that already has an error, obligations that wait on a
variable inside an array or a struct instance, `Print` arguments decided late or never,
ambiguities with an unknown `Self` reported once per body, and the `Self: Sized` checks
of a provided method for tuples, arrays and slices of `Self`). Nineteen were dead or
redundant code, removed or rewritten: `tied_to_reported_impl` with its two helpers, a
`match` arm in `check_branches`, two guards, and the depth bookkeeping of
`unsatisfied_nested`, now a bounded loop that `sabiko_driver/tests/nested_bound_depth.rs`
pins at rustc's recursion limit. One was a fix: a `Copy` or `Clone` block is confirmed in
selection like any other block (decision 114), so its bound decides a literal as in
rustc; a block reached through a built-in rule (a tuple, an array, a derive, the
prelude's `Option` and `Result`) or required by a repeat operand still did not (#250,
done in decision 121). No exclusion was added and the stale `check_if` one is gone; the
threshold stays at 98. All 129 mutants of the functions touched are caught or unviable.
The crate stays below its minimum until the other parts of #166 land (103 of the 145 are
theirs). Found on the way: a generic argument naming `&[Self]`, `&W<Self>` or `&(Self, i32)` in a
provided method is accepted where rustc reports E0277 (#240), and five more error-count
differences, added to #159.

Update (2026-12-23), the `sabiko_types` survivors of the 2026-12-22 nightly in `check.rs`
from `coerce_or_mismatch` to `structurally_resolve` (#166): the nightly judged the crate
at 93.7% against 98, with 145 missed of 2577; this part of `check.rs` had 38 of them.
Tests kill 21 (eighteen new differential and UI programs, each with rustc's verdict),
12 went with code that could not run (`check_pending_tries`' reports, a queued
comparison in `check_binary`, the print flag of `select_judging`, a path-length test in
`select_trait_item`), 3 are equivalent and excluded, and 2 stay: under each the compiler
agrees with rustc where it does not today (#241, an open index judged at a coercion
whose source is known; #204, selection in `structurally_resolve`). Three more
differences from rustc were found and filed: #242 (a block with a diverging tail under an
expected type is `!`, a false rejection), #243 (a mismatch reported twice) and #244 (an
ordering comparison of references with an open right operand is not checked, and reaches
E0500). The list is in `docs/TESTING.md`, Mutation testing.

Update (2026-12-23), the `sabiko_types` survivors outside `check.rs` (#166): nightly runs
67 and 68 judged the crate on all twelve shards, 93.7% against 98 with 146 survivors and
22 timeouts. Of the 67 outside `check.rs`, tests kill 60: unit tests for the inference
table's snapshots, the supertrait elaboration bound, coherence's header unification, the
inhabitedness cut-offs and the type checker's postcondition (which no test had shown to
report anything); differential programs for coherence's negative reasoning, each with
rustc's verdict; UI tests for overlap reports, stricter method bounds, half-open range
minimums and float range reachability; a `sabiko_mir` test for the qualified symbols of
prelude types. One survivor was a dead test hiding a bug: `impl<T> Tr for W<Missing<T>>`
reported `T` as unconstrained on top of the unresolved name, and no longer does (beside
an array length that fails to evaluate it still is, as in rustc: the header is asked as
written, since both lower to the error type; a header that is such an array itself is
#269). Five
were dead code and are gone (`could_hold`'s arms for types whose `Copy` bound coherence
never relies on, an arm of `heads_differ`, the trait arm of `trait_refs`), two are
equivalent and excluded in `.cargo/mutants.toml`. The 22 timeouts are all real hangs or
blow-ups caused by the mutant, none a slow suite: each stops one test for at least ten
times its binary's normal time (`docs/TESTING.md` lists the mechanism of each). With the
two `check.rs` parts above, two of the nightly's survivors are left (#241, #204); the next
nightly measures the crate.

Update (2026-11-11), after review of #141: the side tables of adjustments
(`BodyTypes::coercions`, `reborrows`) are keyed by the expression inside any parentheses
and read only through `BodyTypes::coercion`/`reborrow`, which strip them. A reader keyed
by the parenthesised node missed the unsizing of a reborrowed `(r)` (`T((r))` for `fn T(x:
&mut [i32])`, `return (r);`, `s = (r);`: an internal error in MIR validation, older than
#132, and new ones at `(r)` tails and `break (r)`; `run/refs/reborrow_parenthesised_unsizing`).
The speculative unifications of the expected inputs and struct literal hints use a
snapshot of the inference table with an undo log (`InferCtxt::probe`, `unify_or_rollback`),
not a copy of it, and are skipped when the callee's output has no undecided variable: a
body of 24000 `let x: u8 = Id(1);` lines type-checks in 11.5 s (debug), as on mainline
(10.3 s), against 35 s with the copy (6000 lines: 0.96 s, 1.06 s, 3.9 s). Several
arguments failing against one expected result type (`let c: bool = Pick(1, 2);`) are one
E0300 "arguments to this function are incorrect" with a label per argument, as rustc's
E0308. The prelude's `Some(r)` moves `r` and `let o: Option<&mut u8> = Some(r);`
reborrows it (`differential/moves/reborrow/*prelude*`). Gaps, all older than #132 and
filed: least-upper-bound coercion goes one way only, so `match c { true => r, false => &a
}`, `if c { r } else { &a }` and `[r, &a]` with `r: &mut u8` are E0300 where rustc
accepts them (#144, since fixed, decision 128); a variant constructor's `&mut` argument is
not two-phase, so `let e:
E<&mut P> = E::V(m, m.X);` is E0411 where rustc accepts it (#145, since fixed, decision
101); `_` in a generic
argument of a type written in a body (`let x: Opt<_> = Wrap(300);`) lowers to `Error`
and fails MIR validation, the same root as #137 (reproducer added there, now fixed, see
below); `impl Tr for &mut u8` is still E0107.

Update (2026-11-11), four correctness fixes from reviews (#140, #137, #139, #138). A
struct or variant field of a type with no IL value (`&()`, `&mut ()`, besides `()` and
uninhabited types) is not stored, as for `()`: `Some(&u)` for `u: ()` underflowed the IL
stack (#140; `run/enums/unit_and_unit_ref_payloads`, with `Option<()>`, `Result<(), E>`,
`Result<T, ()>`, generic instances at `T = ()`/`&()` and arrays of them). The generic
arguments of a struct or enum written in a body are lowered by the body's lowering, so `_`
is an inference variable and an array length is evaluated (`let o: Opt<[i32; 2]>`,
`let x: Opt<_>`); in signatures the lengths of arrays inside generic arguments are now
evaluated (parameters, returns, fields, payloads, `impl` headers); a slice or `str` as a
generic argument is E0208 (rustc's E0277) (#137; `run/generics/array_*`). Decision 94:
when type checking reports no error, `typeck` checks that no signature or body type
contains `Error` and reports an item that does as E0900, so a silent error type can no
longer reach MIR building. A binding named like a constant, unit struct or unit variant
with `mut`, `ref` or `@`, or like a tuple variant (`let Some = 1;`), is E0225 (rustc's
E0530, "let bindings cannot shadow unit variants") in the resolver (#139;
`resolve/binding_shadows_item`). A match's discriminant reads carry the scrutinee's span,
and its comparisons in a `match` rustc's `match_start_span`, so a use of an
uninitialised, moved or mutably borrowed scrutinee is reported where rustc reports it
(#138; `borrowck/scrutinee_use_spans`). Label texts still differ in places: rustc names
`a.0` for an uninitialised tuple's tested element and the borrowed base (`w`) for a
borrowed field scrutinee, where Sabiko names `a` and `w.O`. After review: only an
integer, `char` or `bool` equality in a `match` is located at `match` through the
scrutinee (ranges, floats and strings stay at the pattern, as in rustc), and the borrow
checker reports a place accessed at one span once; the "binding named like a variant"
lint (E0325) runs only on plain by-value bindings, as rustc's; the sized check of
generic arguments is one structural walk, so `&W<[i32]>`, `&Opt<str>` and `impl Tr for
W<[i32]>` are E0208 too; a `let` whose type stays unknown and whose locals reported
nothing (`let _;`, `let (_, x): (_, i32);`) is E0313 (rustc's E0282). With #146, `?` on
an `Option<[u8; 2]>` or `Result<u8, [u8; 2]>` compiles and runs
(`run/prelude/try_array_payloads`), and its E0107 guard is gone. Filed: comparison spans
in `if let`/`while let`/let-else and comparisons that reuse a cached read (#150, fixed by
decision 107),
never-type fallback inside a generic constructor (#151), one namespace for types and
values hiding a prelude variant behind a user type (#152, fixed by decision 100).

Status (2026-11-11): generic traits, `From` and `Into`, and `?` converting the error through
`From` (#117's foundation, #13's last part, decision 95). `trait Tr<T, U = Self>` with its
parameters in method signatures, associated constants, supertraits (`trait Sub<T>:
Sup<T>`) and defaults (only on a trait's parameters); bounds and `where` clauses with
arguments (`T: From<U>`, E0222 for too few or too many); `impl<..> Tr<A> for C` with several
blocks of one trait for one type at different arguments, blanket blocks (`impl<T>
Conv<T> for W<T>`), `Trait::<A>::Name` paths; method calls and `Type::Name` paths infer the
trait's arguments from the arguments and the expected type, as rustc's selection does
(one candidate block confirmed, its bounds becoming obligations; bounds in scope
preferred), else E0313 (rustc's E0283). Coherence unifies whole headers with an occurs
check and uses rustc's negative reasoning for bounds only this file could satisfy (so
`impl<T: Show> Loud for T` beside `impl Loud for S` is accepted where `S` is not `Show`, as
in rustc; it was E0215); unconstrained block parameters are E0352 (rustc's E0207); the
orphan rule for the prelude's traits is rustc's over the type and the trait's arguments
(E0214 for E0117, E0226 for E0210). The resolver records which parameter and trait a bound
names and the bound's node; the type checker lowers the arguments
(`sabiko_types::traits::Predicate`), so `sabiko_resolve` stays free of types.
Monomorphisation selects by `Self` and the arguments, and code generation names instances
`'<S as Conv<i32>>::Conv'`; the prelude's functions, generic or not, are made only where a
program reaches them. The borrow checker proves each bound of every callee at the call's
generic arguments and relates their regions as the block proving it requires
(`From::from(&x)` and `G(&x)` for `fn G<T, U: From<T>>` keep `x`'s loan;
`bound_region_links`; see the update below). `library/core/convert.sabi` holds `From<T>`, `Into<T>` (lowercase
`from`/`into`), the reflexive and `Into` blanket blocks, `T` to `Option<T>`,
`&Option<T>`/`&mut Option<T>` to `Option<&T>`/`Option<&mut T>` (prelude blocks may hold
references in their headers; a program's still may not, E0107), the 64 lossless
primitive conversions, and arrays of up to 12 `T`s to tuples and back (an array into a
tuple was E0500 until array patterns, decision 123). `e?` on a `Result` requires `To: From<E>` and lowers the early
return as `Err(From::from(e))`, a real call (the same concrete type moves as it is; see the
update below); decision
93's table (`conversion_sources`, `select_try_conversions`, E0107 for std's conversions) is
gone. Tests: `try_conversions.rs` now expects rustc's split exactly (the 77 pairs rustc
accepts are accepted, and compile to IL; the other 1329 are E0351); run-time programs
`run/traits/generic_traits`, `run/prelude/from_into` and `run/prelude/try_from_conversions`
(user error types with `Drop`, the drops on the early return); compile-time programs on
loans through `From`, `Into`, `?` and a user generic trait (`prelude/*from*`,
`*into*`, `*try_converted*`, `traits/*generic_trait_impl*`); UI tests
`resolve/generic_traits` and `typeck/generic_traits`; unit tests of the solver in
`sabiko_types::traits` (selection by arguments, defaults, elaboration, coherence with the
occurs check and negative reasoning, inference); updated MIR and IL fixtures
(`try_operator`); the generator's `GenAs<T>` (two blocks for `bool`, `GenAs::<i32>::As`
and the bounded `GenAsI32`) and `GenTryFrom`/`GenTryWiden` (`?` into a user error type and
into `i64`). Cost: the prelude's 93 blocks are type-checked and built to MIR on every
compilation (not validated: like their borrow checking, `check_core_prelude` does that
once); a hello-world goes from about 12.3 to 30.1 million instructions (3.8 to 6.8 ms best
of 200 runs, release build, development machine). Not yet: `<T as Trait>::` paths (E0107),
arrays into tuples (array patterns), bounds on a trait's
parameters, `where` clauses on traits, associated types (since done, decision 125), the operator and comparison
of 200 runs, release build, development machine). Not yet: `<T as Trait>::` paths (E0107), bounds on a trait's
parameters, `where` clauses on traits, associated types, the operator and comparison
traits themselves (#117).

Update (2026-11-11), after review of #154. Fixed, each with tests checked against rustc:
- Soundness: only calls of trait members related regions, so a generic function or
  method whose bound is proved by a block relating its arguments (`fn G<T, U: From<T>>`,
  `fn H<T: Into<U>, U>`, a user `U: Same<T>`, `E2: From<E>` under `?`, a method's own
  bound, an inherent block's bound) let a loan go: `let r: &i32 = G(&x); x = 2; *r`
  compiled and read the old value. Now every call proves every bound of its callee at
  its generic arguments, regions included, as rustc's type checking of a call does
  (`bound_region_links`), through blocks' own bounds, supertraits, provided methods and
  generic callers; a bound the caller's own bound proves relates nothing, as in rustc.
  The region model of an `impl` header is one region per named lifetime; only the
  prelude writes references in headers, each of its such blocks naming one lifetime, so a
  header's references share one region; a program's header or bound that writes a
  reference is E0107 (with a message naming where it is). 24 compile-time programs in
  `differential/prelude/` and `differential/traits/` pin the verdicts.
- Selection took the first block whose header matched, then failed on its bound, so
  `impl<T: Show> Loud for T` beside `impl Loud for S` (accepted by coherence) failed
  to compile uses unless the specific block came first; and coherence used the same
  first match, so `S: Mid` through a second block was missed (an E0119 that rustc reports
  was accepted, depending on order). Selection now assembles every block whose header
  matches and winnows by their bounds (rustc's candidate winnowing), at inference too;
  coherence uses the same evaluation, treats a bare variable as possibly downstream (not
  knowable), and with variables left calls a bound failing when no block's header could
  match it. Tests: `run/traits/impl_selection_by_bounds` (both orders, `Copy`,
  `Into<i32>` and `From<i32>` blankets, generic types, tuples, `Option`), UI test
  `typeck/trait_solver_edges`, the solver's unit tests.
- An endless chain of bounds counted as satisfied; it is now E0353 (rustc's E0275), at
  uses and at the bounds themselves (rustc's well-formedness check of where-clauses).
- A trait parameter without a default after one with a default is E0114 (rustc's
  "generic parameters with a default must be trailing"); it lowered to `Error` silently,
  past decision 94's invariant, which now also checks bounds, traits and `impl` headers.
- `?`'s errors keep their root cause while descending into a failing nested bound
  ("`?` couldn't convert the error: `i32: Show` is not satisfied"); obligations made
  ambiguous by overlapping or overflowing blocks are not reported again after E0215 or
  E0353.
- `&T` and `&mut T` are fundamental for the orphan rule (`impl From<&S> for i32` is
  E0107 for its reference, not E0214).
- `?` with the same concrete error type moves the error without a call again (the
  reflexive block); generic bodies keep the call. E0500 for an array into a tuple names
  the instance. Impls are indexed by trait and by definition, and the probe no longer
  clones the bounds in scope.
Gaps left: `<T as
Trait>::` paths (now E0107, not a parse error); `where` clauses on types other than
parameters (E0107, now without follow-on errors); static promotion of `&Some(4)` (the
reviewer's `(&Some(4)).into()` is E0413 where rustc promotes the temporary, as for any
`&` of a constant expression).

Update (2026-11-11), after the second review of #154. Fixed, each checked against rustc:
- Soundness: the borrow checker followed proofs only 32 blocks deep while the solver
  proved them 64 deep, so a chain of 33 to 64 bounds related no regions (a reference to a
  dead local could be read). One limit now serves both, rustc's 128
  (`traits::DEPTH_LIMIT`: rustc accepts a chain of 127 and overflows at 128), and a bound
  the borrow checker cannot follow is an internal error (E0900), never silence.
  `crates/sabiko_driver/tests/bound_chains.rs` generates chains of bounds and of
  supertraits at depths on both sides of every limit (1, 32, 33, 64, 65, 127; 128 and 130
  overflow, one E0353 per item as rustc reports E0275).
- Types a pending obligation decides are selected where a type must be known
  (`structurally_resolve`, rustc's `structurally_resolve_type`): printed values,
  receivers, operands, field and index bases, `?` operands; a type still open there is
  E0313 (rustc's E0283) instead of being decided by a later use or integer fallback
  (`differential/traits/ok_type_decided_by_pending_obligation`, UI test
  `typeck/type_must_be_known`).
- The overflow check of a bound assumes the item's own bounds (`impl<T: Foo> Foo for T`
  beside `fn F<U: Foo>`, and two blocks asking for each other, are accepted as in rustc;
  `differential/traits/ok_where_clause_assumed_beside_cyclic_blanket`).
- Built-in `Clone`/`Copy` take part in coherence's negative reasoning
  (`differential/traits/ok_builtin_clone_in_negative_reasoning`).
- One error per root cause: an overflowing supertrait, a dropped `where` clause, an
  overlap with the prelude's `From`; ambiguities are not reported in a body tainted by
  errors, as rustc's inference context (UI test `typeck/one_error_per_root_cause`).
- The prelude's header region model is enforced by `tests/prelude_impl_headers.rs` and
  stated in `library/core/convert.sabi`.
Filed: #156 (region types of nested generic instances grow as 2^depth, mainline too).

Update (2026-11-11), after the third review of #154. Fixed, each checked against rustc:
- Depth accounting: inference confirmed nested obligations up to 64 levels and the rest
  of the proof was judged from depth 0, so a nesting 128 to about 190 deep whose innermost
  type was decided late (an unsuffixed literal) passed the type checker and failed in the
  borrow checker (E0900). An obligation now keeps its depth and is judged from it
  (`implements_at`); the separate selection limit is gone. `bound_chains.rs` checks
  nestings whose innermost type is a literal, a later-decided type or a struct literal
  passed to a method, at 1, 127 (accepted), 128, 129, 160 and 200 (E0353), and an
  unsatisfied bound at 1, 65 and 127 (E0341) and beyond (E0353): #155 is fixed.
- Supertrait cycles (`trait A<T>: A<(T,)>` hung): E0354 at the trait (rustc's E0391),
  once per cycle; elaboration dedups by a hash set and is cached per trait reference, and
  its cap of 1024 references is gone (a chain of 2000 supertraits is accepted, as in
  rustc). UI test `typeck/supertrait_cycle`,
  `differential/traits/ok_supertrait_graphs_without_cycles`.
- Binary operators, compound assignments and printed values with an operand whose type
  is still open are judged once a later use decides it, E0313 when nothing does
  (`open_operation`, decision 95), instead of the second review's error at the operator;
  unary operands, receivers and bases stay resolved where they are used, and no longer
  report in a body tainted by errors. A verdict table of 60 programs (operand orders,
  operator classes, literal and general variables, with and without a later use,
  compound assignment, nesting, result as receiver) matches rustc's; UI test
  `typeck/type_must_be_known`, `differential/traits/ok_operands_decided_by_a_later_use`.

Update (2026-11-11), after the fourth review of #154: overlapping supertrait cycles (`B: A
+ C` with `A: B` and `C: B`) still hung the compiler, because the cycle walk skipped edges
between traits already reported. Cycles are now strongly connected components of the
supertrait graph, every edge inside one is dropped (the graph is a DAG by construction),
one E0354 per component, and elaboration has a defensive bound that reports E0900 rather
than hang (UI test `typeck/supertrait_cycle_overlapping`, driver test
`supertrait_cycles.rs` over 300 generated graphs). Filed, not fixed here: #160 (open shift
results and deferred reference comparisons vs rustc's operator traits; with #117), #161
(recursion-limit edges of trait chains at 127/128), #162 (monomorphisation's instantiation
limit rejects valid deep instances), #163 (cleanups); error-count differences added to
#159.

Update (2026-11-18): never-type fallback inside generic constructors and rustc's counts of
unresolved types (#151, #159, decision 102). A variable a diverging expression is coerced
to is diverging (rustc's `NeverToAny` adjustment), wherever the coercion is, so
`Opt::Yes(Panic(..))`, `W { V: return 3 }` and `Id(loop {})` fall back to `!` and compile
as in rustc; `!` failing a bound or an operator is an error then (`G(return)` for `G<T:
Show>`), and in a body tainted by errors the fallback is an error type, as rustc's
(differential `never/ok_never_fallback_in_generic_constructors`, run-time
`run/control/never_fallback_in_generic_constructors`, UI
`typeck/never_fallback_in_generic_constructors`). Building such a value where it can
run (`if c { Opt::Yes(return) } else { Opt::No }`) compiles and runs since decision 103.
The types left unknown are collected when a body is done and reported as
rustc reports its ambiguities: none after another error, in source order, each with a
known `Self` (`S: Tr<_>`) and only a first of the others, so a body reports one E0282
however many locals stay open, a failed bound taints the batch, and `w + 1 + 2` on an open
`w` is one error (UI `typeck/ambiguity_counts`; the counts of 60 programs agree with
rustc's, spans included where rustc points at a local). `S + w` with `S` a struct is E0306
at once (rustc's E0369). In a trait's provided method every place rustc needs `Self`
sized is E0208, once per place: calls returning `Self`, generic arguments holding it,
calls and paths building a struct or enum of it, types naming one even behind a reference
(`&W<Self>`); before, `Self::Make();`, `Id(Self::Make())`, `ByRef(self)` and `fn L(w:
&W<Self>)` compiled although rustc rejects them (UI `typeck/trait_self_sized_in_expressions`,
51 programs agreeing with rustc's counts). Left in #159: the follow-on errors after a
supertrait cycle and the counts at an overflowing signature.
The review round of PR #180 matched rustc on about 300 more programs: an `if` or `match`
with a diverging branch coerces it to the other branches' type, so `if c { return } else {
Mk() }` falls back to `!` (differential `never/ok_never_fallback_through_branches`,
run-time `run/control/never_fallback_through_branches`); an open operation whose operand
a later assignment makes diverging (`let y = x + 1; x = return;`) is judged as one on `!`
(E0306, rustc's E0277), where it was an internal error; a unary operator on an operand
still open is E0313 at once (rustc's E0282), where `let y = -x; x = true;` compiled; a
cast's operand still open after the fallback is E0313, and the casts and repeats are
checked before the ambiguities, which they taint (UI `typeck/open_operand_types`); a
method's generic arguments, an assignment's target and a tuple's non-last elements behind
a reference need a sized `Self`, and the move of a method's unsized `Self` result is
reported only after every other check of the body found nothing (UI
`typeck/trait_self_sized_counts`). Rejections rustc makes are pinned by the new `rej_`
files of the differential corpus (`sized_self/`), each pinning both compilers' codes.
The second review round: a diverging variable unified with a literal's is that
literal's, not `!` (`let mut x = return; x = 5; x + 1` compiles, as `-x` does; it was
E0306/E0313 on `mainline` too; run-time `run/control/diverging_variable_decided_by_literal`);
the operations on `!` no longer taint the fallback, so a bound `!` lacks after one is
reported too; a trait's parameters of one obligation (`S: Tr2<_, _>`) are one report, and
a local holding the types of two obligations (`let w = (S.Mk(), S.Mk());`) stands for
the first only, so the second is reported too (2 errors, as rustc; 1 on `mainline`).
Still different from rustc, over about 760 programs, all as on `mainline` unless noted:
verdicts, `a[v]` and `1 == x` with `v` or `x` diverging later are accepted where rustc
rejects them (#183, fixed by decision 104), and `&x + 1`, `&x + &y`, `z += &y` and `-&x` for `x: i32` are
rejected (E0306/E0307, no operator impls on references before #117); counts, the move of
an unsized `Self` result is one error per call where rustc's E0161 is one per
temporary (`if c { self.Get() } else { self.Get() };` is 2 for rustc's 1; new with this
PR, where `mainline` accepted it), an E0306 is followed by an E0300 where rustc reports
one E0369, E0314 comes next to an E0313, and syntax not supported yet (E0107: `trait Tr:
Sized`, `where Self: Sized`, tuple structs) is followed by the sized-`Self` errors rustc
would not report (k01, s39 of the review: 3 errors where `mainline` gives 2); codes and
positions, rustc's E0369/E0368/E0277 for an operator are E0306, and rustc points at a
local where Sabiko points at the operator (E0282 for `-x`).

Update (2026-11-18), generic instances at `!` and `&!` (#158, decision 103). An instance
whose generic argument has no value (`Option<&!>` from `Some(&Panic("x"))` in a branch
not taken, `Option<!>` and `Result<i32, !>` from `let x = Panic(..)`, `return`, `loop {}`
or `break`, a user `W<!>` or `Stack<!>`) compiled to E0500, reported inside
`library/core/option.sabi`. A field, payload field or parameter of a type without a value
is now a `Unit`, as `()` is. A new pass after copy forwarding
(`simplify::cut_uninhabited_reads`) ends each block at its first read of a value of an
uninhabited type, keeping the bounds checks before it (`e[i]` on an `[!; 0]` panics) and
turning a two-phase borrow whose call it removes into a plain one: the arm of a match on a
`!` payload (`Some(x) => PrintLine(x)`, `x == x`, `*q as i64` for `q: &!`) and the code an
instance holds for values that cannot exist (`Some(v) => Consume((1, v))` at `!`) are
`unreachable`, so no operand of an uninhabited type reaches code generation; a check after
the passes (`validate::uninhabited_operands`) reports one that does as an internal error
rather than let code generation emit unverifiable IL. A part with a
value of an uninhabited place without storage (`r.0` for `r: &(i32, !)`, `a.len()` for
`a: [!; 2]`) is reached through a scratch local, so the IL verifies and never runs. The
prelude implements `Debug` for `!` (`Result<!, i32>::unwrap_err`). Nine programs in
`differential/run/generics/never_*` agree with rustc (prelude methods, `?`, user structs
and enums, a `Drop` impl, tuples, arrays, references, uses of a `!` payload, unsizing a
`&[!; 2]`, two-phase calls, the bounds check of an `[!; 0]` and the order of the checks
before a read of `!`, through instances at `!`); MIR fixture `uninhabited_reads` (after
`lower_for_codegen`); IL fixture `never_instances`; run-pass `panics/unwrap_option_of_never`; the UI test
`codegen/ref_never_payload` is gone with its error. Not fixed here: most ways of writing
`Option<!>` without a `let` (`Some(Panic("x"))`, `Some(return 3)`) are still E0313 (#151);
a `match` that leaves out an arm only an uninhabited payload could reach (`Ok(v) => v`
alone on a `Result<i32, !>`) is E0328 where rustc accepts it (#178); `s.Push(Panic("y"))`
through an autoref'd `&mut self` fails MIR validation (#177); `a[*q]` for `q: &!` is
accepted and fails MIR validation where rustc rejects it (E0277, #183, fixed by decision
104); and `match e[i] { _ => 3 }` for `e: [!; 0]` is E0330 and E0405 where rustc accepts
it (#184).

Update (2026-11-18), `!` index and comparison operands, and unsized place mentions (#183,
#170, decision 104). An index whose type is still a general variable, `!` or a diverging
variable is no longer unified with `usize` where it is checked: as rustc's `[T]:
Index<I>`, it waits for a use that decides it (`v = 1usize;`, `v = 1;`), the element
being unknown until then (`a[v].F`, `a[v][0]` are E0313, rustc's E0282); at the fallback
an index still `!` or diverging is E0335 "cannot be indexed by `!`" (rustc's E0277, one
per index, none in a body tainted by errors), and one nothing decides is E0313 at its
local (rustc's E0283). `a[*q]` for `q: &!` and `a[return]` were internal errors (MIR
validation), `let v = Mk(); a[v]` and `a[x.into()]` compiled. A comparison whose left
type has several impls (a literal's, a reference's under `==`/`!=`) no longer decides an
open right operand: it is an open operation until a use decides the operand, the
literal's default `i32` deciding it at the end; diverging by then, it is E0300 against a
literal (rustc's E0308; the UI test `typeck/never_operands` had pinned E0306 for `x ==
y`) and E0306 against a reference (E0277), and a reference's operand nothing decides is
E0313 (E0283). A pattern that binds nothing by value only mentions its place: `let _ =
*s;`, `let _ = s[1..];`, `let _: [i32] = *s;`, `match *s { _ if c => .. }`, `if let _`,
`while let _`, `_ = *s;` and `ref` bindings compile; a binding by value of an unsized
type is E0208 at the binding, once per binding, as rustc's E0277 (it was one E0208 at the
place), and a `let` annotation need only be well formed (`let _: str;`). Mentions build to
`PlaceMention`s as before: a range still checks its bounds and borrows its base, a
mention of `*s` reads nothing; `cut_uninhabited_reads` and `uninhabited_operands` see
nothing new, since every `!` index is now rejected. Tests: differential `never/` (five
`rej_` index files, four `rej_` comparison files, `ok_index_decided_later`,
`ok_compare_decided_later`) and the new `unsized/` (four `ok_`, two `err_`, three `rej_`),
run-time `run/arrays/{unsized_place_mentions, range_mention_out_of_range,
range_mention_match_out_of_range, index_decided_later}` and
`run/compare/compare_literal_decided_later`, UI `typeck/never_index_and_comparison` and
`typeck/unsized_place_mentions` (29 and 8 errors after the review rounds below; rustc
reports 29 and 9, its borrow checker giving E0161 and E0508 for `{ *s }`). Still different: `{ *s }` and `*s;` are one
E0208 where rustc reports E0161 and E0508; `let _: (i32, [i32]);` is E0208 (unsized
tuples are not supported); codes, rustc's E0277/E0283/E0282/E0271 for an index are
E0335/E0313/E0313/E0300.
The review round (about 1000 programs) found what the first version missed: the literal
defaults decided `x` before the operations on `!` were judged, so `let x = Mk(); 1 == x;
x == return` compiled (rustc's E0277; it was rejected on `mainline`); an operator's
expected type reached a block's tail or a branch (`1 == { x }`, `1 + { x }`) and a
literal referent decided an open one (`&1 == &x`), so `x` diverging later compiled; `let
_: [i32] = return;` compiled (rustc's E0161); `&a[v]` used through `r[0]` after `v` was
decided was E0313; each undecided index was its own E0313 (rustc reports one). Now the
operations on `!` whose left type only the defaults decide get no impl, an operand's
expectation stops at blocks and branches, referents a literal or an open left referent
does not decide wait as an open comparison, an unsized annotation needs a place
initialiser, autoderef steps of an index base are resolved, open indexes are judged at
every statement and form one ambiguity per body, and `break return` gives its `loop` a
diverging variable (`a[v]` with `v` such a loop's value was E0313, rustc's E0277).
Tests: differential `never/rej_compare_{defaulted_with_never, transitive_later_diverging,
block_operand_later_diverging, referents_later_diverging,
referents_ordered_later_diverging}`, `rej_arith_block_operand_later_diverging`,
`rej_index_by_break_return`, `ok_compare_referents_decided`, `ok_break_return_value`,
`unsized/rej_unsized_annotation_value_init`, run-time
`run/arrays/index_element_through_reference`, and more cases in both UI tests.
The second review round found three regressions of the first. `&x == &return` compiled
when a later use decided `x` (rustc's E0277): a right referent that is `!` itself is the
parameter of the referents' impl, and is now E0306 once the left referent is anything
but `!` (`A: PartialEq<!>`), reported even in a body with other errors, as rustc's;
under `<` a left referent known where it is checked still makes it a mismatch (rustc's
E0308). `v = a[v];` was an internal error (E0900): the open index's element was made an
error type, and with it the index's own variable, before the ambiguity was reported. And
`-{ Mk() }` against `i32` was E0313: the operand rule now belongs to each operator, not
to a list of expression kinds. `-e` and `!e` pass their expectation into `e` (rustc's
`check_expr_unop`); a binary operator's operands are checked without one and then
coerced (so a `loop`'s `break` value is covered as well as blocks and branches,
`1 + loop { break x; }` being rustc's E0277), except the right operand of a comparison
whose left type has one impl, which rustc selects first (`n == { x }` decides `x`).
Open indexes are judged before a coercion whose source has variables, as rustc
resolves a coercion's source with its obligations (`a[v]; let w: i64 = { v = 1; v };`
is a mismatch at `v`, not an `i64` index), and only when the inference table reports
that the root of their variable changed: judging every open index at every statement
had doubled the time of a body with 4000 of them. E0335 names
the element after the literal defaults only for an index still `!` at the end (`a[1i64]`
is "cannot be indexed" for `[{integer}]`, as rustc's). Tests: differential
`never/rej_compare_referent_with_never`, `ok_compare_never_referents`,
`rej_index_holding_its_own_element`, `ok_unary_operand_expectation`,
`rej_{arith,compare}_loop_operand_later_diverging`, `ok_compare_operand_expectation`,
`rej_index_decided_in_block`, run-time `run/arith/unary_block_operands`, and five more
UI cases. `&n == &return` for a known `n` is E0306 now (rustc's E0277), where it was a
mismatch. Still different: `&n <= &{ return }` is E0300 where rustc accepts (a block
whose tail is `return` has a diverging variable's type in rustc, `!` here; the same on
`mainline`).
The third review round found two more. `&x == &return; x = &5u8;` compiled (rustc's
E0277, a mismatch on `mainline`): the `!` referent check skipped a left referent that
became a reference as incomparable; it now judges what the reference refers to. And
cycles through open indexes and operations were internal errors: `v = a[a[v]];`, `let
x = a[v]; v = a[x];`, `let x = a[v] + 1; v = x;` and two indexes feeding each other's
variable (rustc's E0283), and `v = v + 1;` (rustc's E0284, an E0900 on `mainline` too),
because each ambiguous result was made an error type as its own ambiguity was
recorded, taking the variables of the others with it. The results are now made error
types after every ambiguity is recorded, except the variables an ambiguity names. The
open indexes also follow the inference table more cheaply: `InferCtxt` keeps one
append-only change log (truncated on rollback) that each reader follows with its own
cursor, where a union of two undecided variables only moves what waits on one root to
the other, and only a binding or a change of kind wakes an index. A body of 4000 `let
y = a[v];` and 12000 `let mut w = Mk(); w = v;` took 21.0 s (8.0 s on `mainline`) and
takes the same as `mainline` now. The log is meant to be shared with the stalled
obligations of #188, which drains a log of its own: whichever merges second makes that
one more reader. Also: the operands of a binary operator are coerced through the usual
path (pointer-coercion notes, deferred mismatches), a redundant condition and an
unreachable branch are gone. Tests: differential `never/rej_index_holding_its_own_element`
and `rej_compare_referent_with_never` (more functions), the new
`rej_operation_holding_its_own_result`, and three more UI cases (27 errors, rustc's 27).
`v = 1 + v;` still compiles where rustc reports E0284 (the literal's default decides
`v`; the same on `mainline`).
The fourth review round: keeping every variable an ambiguity names open reported an
operation fed by another's result again (`let x = 1u8 + w; let y = 1u8 + x;` was two
E0313, rustc's one E0284, and a chain of three was three); now only the results on a
cycle through the open operations and indexes stay open, the others becoming error
types as before. A left referent compared with `!` that is not comparable (`x = &s;`
for a struct without `PartialEq`, a tuple, an array or a slice) gets the `!` report
("can't compare `&S` with `!`", rustc's E0277), not the incomparable one (it was E0306
naming `&&S`, or E0107). Tests: differential `never/rej_operation_result_feeding_another`,
`rej_index_element_feeding_operation`, two more functions in
`rej_compare_referent_with_never`, and two more UI cases (29 errors, rustc's 29). Still
different: a crossed cycle (`v = a[w]; w = a[v];`) is reported at `v`, where rustc names
`w`, the `Self` of the obligation it registered first.

Update (2026-11-18), a type parameter's bound decides the trait's arguments in selection
(#181, decision 105). `fn W2<T: Into<i64>>(t: T) -> T { Into::into(t) }` compiled as the
identity through the prelude's blanket `Into` block; rustc reports E0308. The call's
result met its expected `T` before the obligation `T: Into<?X>` was selected, so it was
`T: Into<T>`. As in rustc, the pending obligations are now selected before the expected
type is tried on a call's result, for each argument whose parameter type has a variable
(between checking and coercing it), and after the last argument. A bound in scope that
applies is preferred to every block (`select_from_bounds`, shared with the probe of
#179): one fixes the arguments, and several wait for inference. It is now E0300, as is
the same through a supertrait, a program trait with a blanket block, a two-parameter
trait (`Two::Two(&t, t)`), a nested call argument, an expected `i32`, and a called
function's or method's bound (`G::<T, _>(t, t)`, `w.M(t)`, `W::<T>::Make(t, t)`).
`From::from(t)`, `Into::<T>::into(t)`, `G(t, t)`, a bound on another parameter, and two
bounds that neither fit still compile, as in rustc. An argument is checked in rustc's
order: against its parameter, which only its coercion sites (a block's tail, a `loop`'s
`break` value) are coerced to while it is checked, then selection, then the argument's
own coercion (`check_expr_selecting`). So `Two::Two(&t, { t })`, `{ 5i64 }` or `loop {
break t; }` coerce into the parameter before the bound is selected and compile as in
rustc, while `Two::Two(&t, t)`, `(t)`, `*r`, a call and a struct literal select first.
An `if` and a `match` select before their branches when the expectation has a variable
(rustc's `try_structurally_resolve_and_adjust_for_branches`), and `Print`/`PrintLine`
select after their argument, as a call of a generic function does. With the wrong
number of arguments, their mismatches are part of E0304, as rustc's E0061 holds them.
Selecting at every call made long bodies quadratic (1000 lines of `s = s + P(1);` took
56 s): an obligation left as it was now waits on its variables and is tried again only
when one of them is written (rustc's `stalled_on`; one more reader of the inference
table's change log of decision 104, with its own cursor), so that
body takes 0.27 s against 0.33 s on mainline. Selection terminates: an `impl` block's
fresh parameters join under the obligation's older variables without changing them, and
an attempt that confirms nothing and writes no older variable wakes nothing (a `Clone`
obligation on `W<{integer}>` with one `impl` block once looped forever).
`sabiko_driver/tests/selection_scaling.rs` bounds both. "Required for" notes show a
confirmed block's types as inference finally decided them. Tests:
`differential/where_clauses/` (18 `rej_` programs pinning both compilers' codes, 6 `ok_`
programs of valid neighbours), `differential/builtins/rej_wrong_argument_count_hides_mismatches`,
`differential/run/traits/where_clause_preference` (a literal argument made a `u8` by the
bound overflows as in rustc; block and loop arguments call the blanket block),
`differential/run/traits/clone_copy_selection_terminates`, UI tests
`typeck/bound_fixes_trait_arguments` and `typeck/selection_before_arguments`. Known
differences, acceptances where rustc rejects, as on mainline: rustc selects at more
points inside a block argument than Sabiko does, before the block's value is coerced:
at an unannotated `let`, a literal or tuple statement, an operator (`{ x + 1 }`, `{ -x
}`, `{ !c }`), an index, a field of a type with a variable (`{ p.0 }`), and a tuple,
array, reference or struct literal as the value (`{ (t, t) }`, `{ &t }`), so with
`T: Mk<i32>` and a blanket `Mk<A>` block, `Mk::Mk(&t, { (t, t) })` is E0308 in rustc and
compiles here. Also as on mainline (#204): an unsuffixed integer literal and an operator
take the parameter's variable as their type while they are checked (`check_lit` takes the
expectation eagerly), so with `T: Mk<bool>` the arguments `5`, `(5)`, `-5`, `{ 5 }`,
`loop { break 5; }` and `x + 1` compile where rustc reports E0308; and a tuple argument
is checked against a bare variable, so `Mk::Mk(&s, (sl, &arr))` under `impl<U: Copy>
Mk<(U, U)> for S` does not unsize `&arr` (E0300, mainline E0341; rustc accepts). Error
counts: several mismatching `match` arms are one error per arm
where rustc reports the first (older). Not supported, as before: `<T as
From<_>>::from(t)` and `where i32: From<T>` (E0107).

Update (2026-11-18), exhaustiveness with visibly uninhabited types and place validity
(#178, #184, decision 106). The usefulness checker decided whether a variant is empty from
its enum's declaration, where the payload of `Result`'s `Err` is a type parameter, so
`match r { Ok(v) => v }` on a `Result<i32, !>` and `match o { None => 3 }` on an
`Option<!>` were E0328 where rustc accepts them. Inhabitedness is now decided at the
instance (cached per instance type; an instance nested in its own struct or enum 128
times, of more than 512 type nodes, or past the 512th with generic arguments that one
check decides, is taken as inhabited, as every instance was before; types without generic
arguments do not count, being bounded by the program; what was decided through a cut-off
is not cached past the outermost query; `inhabitedness_scaling` bounds the time), and
arrays count: `[!; 1]` is empty, `[!; 0]` and
`&!` are not. The scrutinee validity rule is rustc's `is_known_valid_scrutinee` in full:
besides `*r` and `r.F`, an index through a reference (`r[i]`, `s[i]` on a slice), an index
of a sub-slice and any field or element of such a place are not valid, and the rule now
applies to `let`, `let`-`else`, `if let`, `while let` and destructuring assignments as
well as `match`. Before, `match r[i] { E::A(n) => n }` and `let E::A(n) = *r;` for an
`E` with an empty variant were accepted where rustc reports E0004/E0005, and `if let` on
such a place warned that it was irrefutable. In MIR building, a scrutinee of type `!` that
is a place no longer counts as diverging: its arms are lowered and entered after the
bounds check, as in rustc, so `match e[i] { _ => 3 }` compiles and panics on the check,
a move in such an arm is E0406 (it was accepted; rustc's E0382), and `match e[i] {}` ends
in `unreachable`; a block whose tail is a `!` place (`match { e[i] } {}`) diverges, and
the code after it is unreachable (what the match would have assigned was E0405). The matched place
is read by a `FakeRead(ForMatchedPlace)`, a use of the whole place that conflicts with no
loan: it must be initialised and not moved, even in part. rustc reads in the `otherwise`
block of the match's decision tree; this change placed the read by rules over the guards'
moves and writes that were right only where rustc certainly reaches that block, and
decision 116 (#201, the last paragraph of this phase's status) replaced them with rustc's
own tree. An irrefutable `let` or destructuring assignment reads its initialiser the
same way. `let v: Void; match v {}` is E0405 (rustc's E0381; it was accepted); `Take(t.0);
match t { (_, None) => 1 }` and `Take(t.0); let (_, None) = t;` for `t: (N, Option<Void>)`
are E0406 (rustc's E0382; they were accepted, a hole that leaving out empty variants
opened). About 150 programs were compared with rustc 1.99 (the PR has the
table); new tests: differential `never/ok_uninhabited_variants_omitted`,
`never/rej_uninhabited_payload_behind_reference`, `never/ok_never_place_scrutinee`,
`never/err_never_place_scrutinee`, `enums/ok_empty_payloads_omitted`,
`enums/err_empty_match_uninitialised`, `enums/ok_empty_match_wildcard_uninitialised`,
`enums/rej_empty_payload_through_reference`, run `matches/uninhabited_variants_omitted`,
`matches/never_place_wild_arm`, `matches/never_place_empty_match`, UI
`typeck/uninhabited_generic_instances`, `typeck/uninhabited_variant_places`,
`typeck/never_place_scrutinee`, and the unit test `empty_variants_of_generic_instances`;
after review: differential
`moves/err_match_partially_moved_empty_variant_omitted`,
`moves/err_match_partially_moved_generic_empty_variant`,
`moves/err_match_partially_moved_guard_otherwise`, `moves/err_let_partially_moved_variant_test`,
`moves/err_destructuring_assign_partially_moved_variant_test`,
`moves/err_match_guard_moves_scrutinee_later_arm_tests`,
`moves/ok_match_partially_moved_no_otherwise`,
`moves/ok_match_guard_moves_scrutinee_covered`,
`moves/ok_match_partly_moved_scrutinee_without_otherwise_read`,
`moves/err_match_guard_moves_scrutinee_before_omitted_variant`,
`moves/err_match_last_guard_moves_scrutinee_omitted_variant`,
`moves/err_match_all_guarded_guard_moves_scrutinee`,
`moves/ok_match_all_guarded_guard_initialises_scrutinee`,
`moves/ok_match_last_guard_reinitialises_omitted_variant`,
`moves/ok_match_tested_guard_moves_scrutinee_omitted_variant`,
`moves/ok_match_all_guarded_tested_guard_moves_then_reinitialises`,
`moves/err_match_all_guarded_tested_guard_moves_other_part_written`,
`moves/err_match_all_guarded_tested_guard_writes_then_moves`,
`moves/err_match_tested_guard_moves_scrutinee_last_arm_untested`,
`moves/ok_match_last_untested_guard_reinitialises_premoved`,
`moves/err_match_guard_moves_scrutinee_later_arm_binds`,
`moves/err_match_guard_moves_scrutinee_sibling_field_moved`,
`moves/err_match_guard_moves_scrutinee_tested_guard_writes`,
`loans/ok_match_otherwise_read_conflicts_with_no_loan`,
`enums/ok_deeply_nested_empty_instances`, run `matches/never_block_scrutinee` and
`matches/never_block_scrutinee_wild_arm`, the driver test `inhabitedness_scaling`, and the
unit tests `deeply_nested_instances`, `partial_move_then_matched_place_read` and
`matched_place_read_conflicts_with_no_loan`.
Gaps: rustc's `unreachable_patterns` lint also covers `let`, `if let`, `let`-`else`,
`while let`, let chains and parameters (an or-pattern alternative such as the second `1`
of `if let 1 | 1 = x`, or `_` on a valid `!` place); Sabiko reports it for `match` only.
An array that no arm matches is reported as `_`, where rustc writes `[..]` or `[_]`. A call
of a function returning an uninhabited type other than `!` (`fn MakeV() -> Void`) does not
diverge for the borrow checker, so a move after it is still E0406 where rustc, which takes
the code after it as unreachable, accepts the program. The scrutinee read makes this gap
(#189) reach further: with `struct S { A: N, V: Void }` and `fn Make() -> S { loop {} }`,
`let s = Make(); Take(s.A); match s { _ if c => 1 }` and `match s {}` are E0406 where
rustc and mainline accept them. rustc's E0320 (overflow while checking whether a type
needs drop) is not modelled: `Option<P<..128 P..<Void>>>` is accepted where rustc rejects
it, on mainline with every arm and now also with only a `None` arm.
When statics land, `known_valid` must take a place through a static as not valid, as
rustc does for `Deref(StaticRef)`. A program
with exponentially many generic instances (`E0<T>` of `E1<(T, T)>` and `E1<(T, i32)>`,
nine levels or more) reaches the budget and is E0328 where rustc accepts it (#208). Two
compile-time gaps met in review: a match with many guarded arms compiles in roughly
cubic time (#202),
and an executable whose generic instances nest deeply (each level doubling its argument)
fails in ilasm on class names over 1023 characters, without an E0500 (#203).

Update (2026-12-23), parameter patterns of required methods (#209, decision 109; nightly
fuzzing of 2026-11-23 and 2026-12-08). A trait method without a body took any parameter
pattern: a literal or range (`fn Set(&mut self, 0: i32);`) panicked in type checking,
where `pattern_values` asked for the type of a literal no body had given one, and
`(a, b)`, `&a`, `ref a`, `mut a`, `a @ _`, struct and variant patterns were accepted where
rustc gives E0642. The parser now reports each such pattern as E0115 ("patterns aren't
allowed in functions without bodies"), keeping the method so that every pattern of the
file is reported: only `name` and `_` are allowed, and a parenthesised `(name)` is a
pattern as in rustc (the tree drops the parentheses, so the parser compares the
pattern's span as written). `mut name` is rustc's deny-by-default lint
`patterns_in_fns_without_body`; it is the same hard error here, as an overflowing
literal is (decision 19), and so is a `mut self` receiver, which the lint reports too
(the receiver is not among the parameters in the tree, so it is checked on its own). The later stages no longer look at these parameters at all, as
rustc does not: the resolver binds nothing for them, so `fn F(a: i32, a: i32);` is
accepted (it was E0205) and a parameter named like a constant, a unit struct or a
variant is not a path pattern, and `pattern_values` and the exhaustiveness check skip
a function without a body. A function with a body is unchanged (a refutable parameter
pattern is E0329 in free functions, `impl` methods and provided methods alike). Tests:
UI `parse/pattern_without_body` (every pattern kind, with both fuzz inputs) and
`resolve/ok_required_method_parameter_names`; differential
`traits/rej_required_method_{literal,tuple,reference,ref_binding,parenthesised,mut}_parameter`,
`traits/rej_required_method_mut_receiver`, `traits/ok_required_method_parameter_names`,
`traits/ok_required_method_receiver_mut_in_impl` and
`traits/ok_provided_method_parameter_patterns`; run
`traits/required_method_parameter_names`. A `rej_` file can now pin an error rustc
reports without a code by its message in double quotes. Gaps: with E0115 reported, the
file's resolution and type errors are not (semantic analysis needs a file without syntax
errors), where rustc reports them together; and a required method's unsized parameter
or return type (`fn F(a: [i32]);`) is E0208 where rustc, which needs no size without a
body, accepts it (#214).

Update (2026-12-23), callees that are not functions (#226, decision 111; nightly fuzzing
of 2026-12-01). Calling the value a variant's constructor call builds (`W::E(1)(2)`,
`Some(1)(2)`, the fuzzer's `Wrapped::Empty()( )`) or a variant literal
(`(W::S { A: 1 })()`) panicked in `check_call` ("recorded for a path"): the arm for
`E::Unit()` took an entry of `variant_exprs` for the callee to mean a unit variant's
path, but that table also records constructor calls and variant literals, whose nodes
are not paths. The unit-variant message is now decided where the callee is known to be
a path, and every other callee of an enum type gets the general E0305 "expected
function, found `W`", as rustc's E0618. The same arm reported a callee whose type holds
an error (`(undefined, 1)()` was E0305 "found `({error}, {integer})`" after E0202;
`Some(Some(1)(2))(3)` would have been two E0305): rustc reports nothing for those, and
nor does Sabiko now, which decision 94 makes safe. Error counts match rustc for the
table in the PR (callees: constructor calls with the right and the wrong number of
arguments, variant literals, unit variants, parenthesised paths, blocks, `if`, fields,
references, tuples, `!`; arguments with their own errors; error types). Tests: UI
`typeck/callee_not_a_function` (61 errors, the same lines and counts as rustc);
differential `enums/rej_call_of_{constructor_call,constructor_call_wrong_count,variant_literal,unit_variant}`
and `builtins/rej_call_of_error_typed_callee`. Gaps, wording only (the code and the
count are rustc's in each): a generic argument still undecided between the integer
types prints as `_` (`Option<_>` where rustc says `Option<{integer}>`); a unit struct's
call says "found `U`" where rustc says "found struct `U`"; a unit variant named with
generic arguments is printed without them (`Opt::No::<i32>()` and `Opt::<i32>::No()`
both say "found enum variant `Opt::No`" where rustc says `Opt::No<i32>` and
`Opt<i32>::No`); and a string literal callee says "found `&str`" where rustc says
"found `&'static str`". Found on the way: a struct literal with an unknown field is also reported
for the fields it leaves out, where rustc reports the unknown field alone (#231).

Update (2026-12-23), arrays of more than `i32::MAX` elements and where code generation
reports (#210, decision 112; nightly `no_panic` failures of 2026-11-24, 11-25, 12-01 and
12-13). Such an array type is valid Rust and passes every check; the CLR counts elements
with an `int32`, so it is E0500. Two bugs: the E0500 was reported, but lowering goes on
after an error and the next conversion of the length (`FnCx::array_span`, reached by an
index, a slice coercion, a repeat or an array literal) panicked before anything was
printed, and array drop glue reported at a dummy span, which crashed the renderer; and
the E0500 found in an instance (`Option<[T; N]>`'s `Some(T)`, a local of `Option::unwrap`)
was labelled only in the prelude's source. Now every conversion goes through
`Cx::array_len`, an error found in an instance of a function or a type, or in drop glue,
carries the program's code that needed it ("instantiated here", or the label itself for
glue), and code generation reports an error once per message and place (it was up to
eight times for one function); the place of an error in the prelude's source is its
site, so a call of a prelude method reports once however many places of the method's
body have the type, and not again when the call itself is reported (`s.first().is_some()`
on a slice of such arrays: three errors, for the parameter, `s` and the call, where each
place of `first`'s body made it ten). Pinned by `tests/ui/codegen/huge_arrays.sabi` and
`huge_array_instances.sabi`, rustc's verdicts by
`tests/differential/builtins/ok_huge_array_types.sabi`, and the nightly's three mutated
corpus programs by `no_panic.rs` (`huge_arrays_are_errors_in_the_program`). The UI
harness annotates an error whose first label is in the prelude at its label in the
program. What a drop cannot lower is reported where the dropped variable is declared (a
drop's own span is the block or the function whose end drops it, which labelled a value
moved out of in part three times over, with the whole function). Checked beyond the
tests: each array length under `tests/` and `benchmarks/` (481), replaced one at a time
by 2147483648 and by 4294967295, compiles to diagnostics in the program, without a
panic; replaced by 18446744073709551615, all do but the four `Some([0u8; N])` of this
fix's own two test files, which panic before code generation, in the constant-propagation
lint's size estimate (#229, older than this fix and not fixed by it). Gaps: the error is
reported per use, so a function that passes such an array around reports several; an
instance first used through a parameter is "instantiated" where the body first uses it,
since parameters are lowered after the body; #229.

Status (2026-12-23): the read of a matched place follows rustc's decision tree (#201,
decision 116). rustc reads the scrutinee of a match in the `otherwise` block of its
decision tree (`FakeRead(ForMatchedPlace)`): on every path of the graph to there the place
must be initialised and not moved, even in part. Decision 106 placed Sabiko's read by
rules (an omitted empty variant, no arms, every arm guarded, with exceptions by what the
guards move and write), and accepted what rustc rejects wherever the block is reached
through a test on inhabited values: `Take(t.0); match t { (_, Some(x)) => x, (_, None)
=> 2 }` (a switch keeps its `otherwise` edge with every variant listed), `(_, 0..=9) if
Mv(t.0) => 1, (_, 0..=9) => 2, (_, 10..=255) => 3` (the last range is tested again where
the guard failed), `(_, 0) if Mv(t.0) => 1, (_, 1..=255) => 2, (_, 0) => 3`, `(_, true,
true) => 1, (_, false, _) => 2, (_, _, false) => 3` with `t.0` moved before, and the guard
shapes listed as gaps above. `sabiko_mir::build::match_tree` now builds rustc's tree for
the match's patterns as a plain graph, beside the candidate-by-candidate lowering, which
is unchanged, and so are the IL's instructions (a read with a block of its own leaves a
label behind, and later labels are renumbered): a port of rustc 1.99's `match_candidates` (sorting
candidates under a test's outcomes, expanding or-patterns, merging the alternatives that
neither bind nor ascribe a type, the tests left after an or-pattern, false edges between
leaves and after a failed guard). It answers one question: from which *entries* is
`otherwise` reachable through tests alone, the start of the match, where a candidate's
tests passed, and where its guard failed. The state at an entry is the same in both
compilers' graphs, so reading from the entries is rustc's read: one `FakeRead` before the
tests when no guard comes before a flagged entry, else a block of its own (the read, then
`unreachable`) that the entries reach by `FalseEdge`s, one per distinct state, so one
moved scrutinee is still one error. `let` and destructuring assignments with or-patterns
read the same way (`Take(t.0); let (_, P::X(x) | P::Y(x)) = t;` is E0406, rustc's
E0382, and was accepted). `BodyTypes::omits_empty` and the usefulness checker's pass for
it are gone. A pattern path that ascribes a type keeps its or-pattern from being merged,
by a rule measured on rustc 1.99 (written generic arguments, not all `_`, that hold a `_`,
a reference or a type parameter, or `Self` of a generic type): `Take(t.0); match t {
(_, _) | (_, G::<&str>::L(_)) => 1 }` is E0406 where the same match with `G::L(_)` or
`G::<i32>::L(_)` is accepted. rustc's verdicts: 165 hand-written probes (the issue's
shapes, `let` and assignment, references, uninitialised and wholly moved scrutinees,
`if let`/`let`-`else`/`while let`/chains, 60 ascription cases) and random exhaustive
matches over tuples of enums, `bool`s, integers, ranges, strings, floats, constants and
uninhabited columns, with guards that move or write back a part of the scrutinee that no
pattern tests and moves before the match: before this change 75 of the first 300 differed
from rustc, after it none of 5,900. Pinned by 32 `err_` and 4 `ok_` differential programs
(`moves/*_unmatched_read_*`, `moves/ok_match_wildcard_arm_of_moved_or_uninitialised`), of
which mainline fails 30; the UI test `borrowck/match_unmatched_read` (one error per
match, at the scrutinee, as rustc); the MIR fixture `matched_place_reads` (the statement,
the block and each kind of edge); unit tests of the tree (`match_tree::tests`, among them a
4,000-arm chain of comparisons, which the work list keeps off the stack); and two
hand-built bodies for the move check (`matched_place_read_after_a_failed_guard_sees_its_move`
and its twin without the guard's edge). Gaps: a guard that moves or borrows a place a
pattern *tests* still differs from rustc, in both directions, because the tests made
again after a failed guard are those of Sabiko's candidates and not the tree's (#266,
older than this change: `(_, Some(_)) if Sink(t.1) => 0, (_, _) => 1, (_, Some(_)) => 2,
(_, _) => 3` is accepted, rustc's E0382, and `(_, true, _) if Sink(t.2) => 0, (_, _, _)
| (_, _, Some(_)) => 1` is E0406 where rustc accepts); a guard under several or-pattern
alternatives that uses what it moved is reported once per candidate, and the read's own
error is then dropped (#267; the verdict agrees); the port
follows rustc 1.99's lowering and must follow its changes (the differential corpus
notices); the tree is built once more than the code, about 60% on top of a 4,000-arm
match of strings in a debug build (4.2 s against 2.6 s) and nothing measurable on
ordinary matches; #189 (a call returning an uninhabited type does not diverge for the
borrow checker) reaches as far as before.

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

Update (2026-12-23), two nightly panics in one reproducer (#205, decision 118). The
property test's corpus mutations (2026-11-18, -11-30, -12-15) renamed a trait's constant to
the name of one of its methods and the compiler panicked with "no signature recorded";
the fuzzer (2026-12-11) found a trait with two methods `A`, one of them ending in a bare
`Self`, that reached an `unreachable!` in `check_path`. Neither came from the duplicate.
The method probe took every trait member of the call's name as a method, so `x.N()`
panicked whenever a trait had a constant `N` (`trait Shape { const Sides: u32; }`,
`Square.Sides()`): it now takes functions only, and the call is E0319 (rustc's E0599).
`Self` as a value in a trait resolved to the trait's `Self` parameter, which the type
checker cannot type: the resolver now reports E0203 (rustc's E0423). The duplicate
members themselves were compared with rustc over some forty programs (the table is in the
PR): a trait's second member of a name was already kept out of the member tables with its
body still checked, as rustc does. Two counts differed and are fixed: a required second
member is now missing from every `impl` block of the trait (E0216, rustc's E0046), and a
trait `impl` block's second member is no longer compared with the trait's (rustc reports
E0201 alone). Tests: `tests/ui/resolve/duplicate_trait_members.sabi` and
`self_value_in_trait.sabi`, `tests/ui/typeck/trait_const_named_as_method.sabi`, each with
rustc's errors on the same lines, and six `rej_` programs and one `ok_` in
`tests/differential/traits`. Review found the first panic, and its mirror for a
constant's type, still reachable through a path: with `fn N()` in one trait and `const N`
in another, `S::N` and `S::N()` asked the member of the trait `S` implements for the kind
the resolver had found in the first trait of the file. The type checker now chooses the
member first and takes its kind, in expressions and patterns, and the stages after it
read that choice (`BodyTypes::path_res`) instead of the resolver's: `S::N` is the
constant or the function of the trait `S` implements, as in rustc, and a constant that is
called is E0305 (rustc's E0618). Tests: `tests/ui/typeck/trait_member_kinds_of_one_name.sabi`
(rustc's errors on the same lines, but for a function used as a value, which is still
E0317), `tests/differential/run/traits/member_kinds_of_one_name.sabi`, and three `rej_`
programs and one `ok_` more in `tests/differential/traits`; 2400 generated programs over
the member kinds, the traits implemented and the forms of use gave no panic, no verdict
that differs from rustc's and the same output for the 181 both accept. Those programs
wrote no generic arguments after the member. A second review found them still judged by
the resolver against the first member of the name: `S::K::<u8>` on the constant `S` has
was accepted where an earlier trait's `K` is a generic function (rustc: E0107), and
`S::G::<u8>()` on the generic function `S` has was E0223 where an earlier trait's `G` is a
constant; two functions of one name with other numbers of type parameters failed the same
way before this work (#225). The resolver now leaves what follows a trait's member named
through a type to the type checker, which judges it against the member it chooses
(E0222 and E0223, rustc's E0107; an empty `::<>` is no list, as in rustc). Tests:
`tests/ui/typeck/trait_member_generic_args.sabi` (rustc's errors on the same lines),
`tests/differential/run/traits/member_generic_args.sabi` (the arguments decide the
output), and two `rej_` programs and one `ok_` in `tests/differential/traits`; 780
generated programs with a turbofish after the member (two or three traits with the name
as a function of zero to two type parameters, a method or a constant) gave no panic, no
verdict that differs from rustc's and the same output for the 97 both accept. A third
review found that change too wide: a trait's `Self` and its own type parameters are its
children as its members are, so `Self::<u8>` and `T::<u8>` in a type inside a trait were
left to a type checker that never sees them, and a program with them compiled and ran
(rustc: E0109). Only a function or a constant is a member now, and the arguments are
E0223 again (`tests/ui/resolve/type_parameter_generic_args_in_trait.sabi`, rustc's
errors on the same lines, and a `rej_` program). Gaps: an empty `::<>` anywhere else
that takes none or needs some (`C::<>`, `W::J::<>`, `F::<>(1u8)`, a method call
`s.M::<>(x)`, `Trait::N::<>(..)`) is still E0223 or E0222 where `Type::Name::<>` on a
trait's member is now accepted (#218), and a wrong number of arguments that the
resolver reports (a free function, `Trait::Name`) can add an E0313 that rustc does not
give (#159). A block's member of the wrong kind (a constant for a required method) is not
also reported as missing, where rustc gives E0323 and E0046 (#213).

Update (2026-12-24), `Self` in `impl` headers and recursive generic types (#224, #199,
decision 120). `Self` in the type of a header is one error per header, in the trait's
arguments it is the block's type (both were wrong: E0900, and E0201 on valid Rust), and in
an inherent block's bounds it is the block's type too, where it was an unreported error
type. `where Self: Trait` on an inherent block or its functions was dropped, so that
Sabiko accepted `impl S where Self: Copy` without `S: Copy`; it is now a bound like a type
parameter's. `enum L<T> { A(L<W<T>>) }` was reported as E0206 but its drop glue was then
expanded without end, and now passes over the fields of a cycle. Type arguments on `Self`
(`Self<i32>`) were dropped and are E0223. About 220 small programs were compared with
rustc. Tests: `tests/ui/resolve/self_in_impl_header.sabi`, `self_with_arguments.sabi`, `tests/ui/typeck/self_bounds.sabi`,
`recursive_generic_types.sabi` and `unused_parameter_beside_errors.sabi`, 13 programs in
`tests/differential` (`traits`, `where_clauses`, `generics`) and
`tests/differential/run/traits/self_bounds.sabi`. Not yet: a `where` clause on another type
(`W<T>: Copy`, `Option<Self>: Copy`) or on `Self` in a trait's `impl` block, and `Self:
Sized` (E0107); `Self` in a struct's own fields is E0201 where rustc has E0072.

Update (2026-12-24), selection of built-in impls and after the fallback (#250, #206,
decision 121), the groundwork for the comparison traits and derives of #117. Built-in and
derived `Copy` and `Clone` impls are confirmed in selection and register the trait of
their parts as nested obligations, a repeat operand's `Copy` is an obligation, and the
literals' and never-type fallback is followed by another selection before ambiguities are
reported. A trait joins with an arm in `ItemTypes::builtin_impl`. Nested bounds that
doubled at every level of a type, which hung the compiler at 20 levels, are proved once.
Compared with rustc 1.99.1: 232 hand-written programs, with three verdicts that differ,
none new (`v = 1u8 + v` with `v` open, #207; a tuple comparison, not supported yet; a
repeat operand's `Copy` block that relates two loans, which the borrow checker does not
follow), and 21400 random ones over trait systems with literals, derives, tuples, arrays,
repeats and diverging values, with no inferred type of a local that differs and one
verdict, a comparison of two `Option`s (#117); mainline differs on 71 verdicts of the
first 3500. The number of errors differs on about 3% of the random programs (it was 23%),
mostly where rustc reports a method call once (E0599) and Sabiko each bound that fails
(#159). Tests: twelve programs in
`tests/differential/traits`, `run/traits/selection_after_fallback.sabi`,
`tests/ui/typeck/builtin_impl_nested_bounds.sabi` and 40-level types in
`selection_scaling.rs`. A block whose bounds ask for two different instances at each level
(`impl<T, U: Lp<V<T>> + Lp<W<T>>> Lp<T> for D<U>`) stays exponential, as in rustc.

Status (2026-12-24): array and slice patterns (#45, decision 123): `[a, b]`, `[a, .., z]`,
`[first, rest @ ..]` in every pattern position, destructuring assignment included, with
all binding modes; exhaustiveness and reachability by length; loans of elements and
ranges; moves out of arrays with the drops of what is left in rustc's order; and
`From<[T; N]>` for tuples. Compared with rustc 1.99.1: a table of 315 small programs,
and random functions: 10800 for exhaustiveness, 20800 for borrow checking, 5000 for the
output and drop order of patterns that move, and 5000 for arrays moved in the arms of any
`match` or `if let` (the review had found arms wrongly kept or dropped there), and 3000
for arrays in the payloads of enums, moved on the one way out of a function or loop (one
difference, the last of the gaps on drop order), with 900 small matches on `Option` and
`Result`; and 6500 for copies that relate loans (decision 127). The
differences known are the gaps below. Tests: `tests/differential/slice_patterns/`,
`tests/differential/run/arrays/slice_pattern*`, UI tests `slice_pattern*`, unit tests
of `usefulness` and `match_tree`, and the generator (`programs_use_slice_patterns`).
Gaps: after a guard that moves the scrutinee reference, `[false, ..]` following `[true,
..]` is E0406 where rustc accepts it, as for enums; a move out of a slice is reported at
each binding, not once at the scrutinee; `[1.., a]` is E0107. Drop order where several
paths leave the same scopes for the same place (#307): all `return`s of a function (`?` is
one), all `break`s or all `continue`s of a loop, and all ways a condition or a guard with
`let`s and `&&` can fail. rustc builds the drops of such paths once, so what one of them has
moved out of an array, or a match on it has told about an enum, makes the shared drops go
part by part on the others too; here each path has its own drops, and one that moved
nothing drops the array from its first element on. `if g { let [x, ..] = a; return; } if h {
return; }` with only `h` true drops 1, 2, 3 here and 2, 3, 1 in rustc; `if let Some(y) = p
&& h && let [a, _] = y && g { .. }` with `h` false drops 1, 2 and 2, 1. Each value is
dropped once in both. The same difference is left after a match on several values at
once, when a later arm tests an enum that an earlier arm already tested: that test is made
again here, and not in rustc. The constant-propagation
lints still miss some arms rustc lints after ranges, enums and guards that leave no value
(`Some(_)`, `None`, `_ => 1 / 0`), as before; those after slice lengths agree.

Update (2026-12-24), the comparison traits in method form (#117, decision 126):
`PartialEq`, `Eq`, `PartialOrd`, `Ord` and `Ordering` in `library/core/cmp.sabi`, their
impls for the language's types as rules of the solver, and their calls lowered at
monomorphisation. The operators keep their own path until a later part. Gaps (those of
tuples, derives, `Option` and `Result` are closed by decision 131 below): `Ord::max`, `min` and `clamp`
need `where Self: Sized`; a block for `PartialEq<str>` is E0107. Compared with rustc 1.99.1 (verdict, and output and
exit code of the programs that run): 207 hand-written programs, where eight differ, each a
gap above or an older one (an argument `&&T` was not coerced to `&T`, since fixed, decision
128; a `where` clause on a
type other than a parameter; #285), and the bounds and the methods `eq`, `lt` and `cmp` for
every pair of 49 types, 12103 cases, where 74 differ, all by that missing coercion. The
operand of a reference is checked after selection, against what a pending bound decides of
its type (54 forms of operand, each through a method and a bound, agree with rustc:
`traits/ok_reference_operand_forms`, `run/traits/reference_operand_after_selection`,
`ui/typeck/reference_operand_forms`). Tests:
`tests/differential/comparisons`, `tests/differential/run/comparisons`,
`tests/ui/typeck/comparison_traits.sabi`, a table of
the built-in impls in `sabiko_types::traits`, MIR and IL snapshots, and comparisons through
the traits in generated programs.

Update (2026-12-24), three ways input made the compiler or ilasm fail (#270, #229, #203,
decision 119). A binding in an array length outside a function panicked the resolver
(#270): it is now the E0315 the same length gets in a function. The lints' size estimate
overflowed on types of almost 2^64 bytes (#229): such a size is unknown, and so is that of
an array of elements too big for rustc to lay out, which also ends a false E0600 beside an
empty one. Instance names over 1023 bytes failed in ilasm (#203): they are shortened with a
hash, and names under the limit do not change. Tests:
`tests/ui/typeck/array_length_bindings.sabi`, `tests/ui/codegen/huge_type_sizes.sabi`,
`tests/differential/run/arrays/no_lint_beside_huge_elements.sabi`,
`run/generics/long_instance_names.sabi`, and a fixed case in `no_panic`. Still open: values
of 2^61 bytes or more, which rustc rejects, compile (#230), and #223 (types over the CLR's
134,217,720 bytes) is unchanged.

Update (2026-12-24), drop glue of a non-generic type (#274). Monomorphisation instantiates
the generic `impl Drop`s a type's drop glue calls by walking the types of every body's
locals, and that walk skipped the fields of a struct or enum without generic arguments:
`struct S { F: D<i32> }`, taken by a function but built nowhere, had glue that called a
`D<i32>` `drop` nobody emitted (ILVerify's missing method). It now descends into them.
Test: `tests/run-pass/structs/drop_glue_of_unbuilt_generic_field.sabi`.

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
Update (2026-12-24), associated types (#117 part 5a, decision 125): `type Item;` in a
trait, `type Item = T;` in its blocks, and `T::Item` and `Self::Item` in signatures,
bodies, the arguments of bounds and supertraits, through inference, the borrow checker
and monomorphisation. A user-written iterator trait with adapters over it works end to end
(`associated_types.sabi` in `tests/differential/run/traits`, and with the comparison traits
and slice patterns `associated_types_compared.sabi` and
`associated_types_slice_patterns.sabi`), which #45's `for` loops need.
Compared with rustc 1.99.1 (accepted or rejected): 234 hand-written programs, where Sabiko
rejects eleven valid ones that use forms not supported yet and differs on two others,
neither new (#286, and a reference in a supertrait's arguments, which rustc reports as
E0106), and 4200 random ones (750 over trait systems with generic functions, 1150 over
loans passed through associated types, 2300 over inference), of which six differ, all in
one way: a block's value that borrows the block's local and is never read is accepted, as
without traits. Those over inference did not cover a known gap, where Sabiko accepts what
rustc rejects: the occurrences of one `T::X` in a signature share a variable while `T` is
open, so an argument's type is known earlier. With `fn F<T: It>(a: T::X, t: T) -> T::X` and
two integer types that implement `It`, `let v: u32 = F(54, 8);` is E0271 in rustc. 1050 more compare associated types with `PartialEq` and `PartialOrd`
(decision 126); six differ, as `&&T` is not coerced to `&T`, with or without traits. 2000
more copy values under `Copy` impls that relate their parameters or not, many through an
associated type (decision 127), and 2000 more do so with slice patterns (decision 123);
none differs. Tests: 128 programs in `tests/differential/assoc_types`,
`tests/ui/{parse,resolve,typeck}/assoc_types.sabi`, `typeck/assoc_type_of_enum.sabi`,
`typeck/assoc_type_paths.sabi`, the round-trip test and the generator's `GenIt` helpers.
Not yet: `T: Trait<Item = U>` (part 5b), `<T as Trait>::Item`, bounds, `where` clauses,
defaults and parameters on associated types, `where T::Item: Trait`, an associated type in
an `impl` header or as a path in an expression or pattern. A nested type whose associated
type doubles at every level takes time and memory in proportion to that type, as 20 nested
`let a = (b, b);` do.

Update (2026-12-24), loans through a type's `Copy` impl (#284, decision 127). Using a value
by copy proves its type `Copy`, and an `impl` block whose bounds or header relate the type's
parameters then relates their loans; Sabiko did so for calls only, and accepted a write to
a local that a copy still borrowed. Every copy of a place and every repeat of length above 1
now does, and the origins it relates in a local's type are one origin in the whole body, as in
rustc's NLL. A bound in scope that proves the goal (`where Self: Copy`) relates nothing, here
and for a call's bounds, where it was an internal error (E0900). Sabiko's other constraints
stay location-sensitive (decision 23): it accepts what `-Zpolonius` accepts and NLL does not.
Compared with rustc 1.99.1 on hand-written and random programs, no other difference comes from
a copy. Tests: 56 programs in `tests/differential/copy_bounds` and three unit tests in
`crates/sabiko_borrowck/tests/loans.rs`. Gap: many rounds of copying a field back into its own
value (`p = (p.0, 1)`) with a type of many references that are related check about ten times
slower than before (64 references and 20 rounds take about 6 s in a debug build).

Update (2026-12-25), calls that cannot return (#189, decision 129). A call whose type has no
values (`fn Fail() -> Void`, `(i32, Void)`, a struct holding one) has no return edge in MIR,
as in rustc, so moves, loans and uninitialised uses after it are no longer reported. This
closes the gap named in the entries on matched places above. Tests: seven programs in
`tests/differential/never` and four in `tests/differential/run/panics`.

Update (2026-12-25), variables that nothing reads (#301, decision 133). rustc's MIR uses the
variable of a `let` at the end of its initialiser (`FakeRead(ForLet)`), and mentions the
place a pattern is matched against; Sabiko did so only for `let _ = place;`, so a loan held
by a variable nothing reads was not live there, and `let v = { let a = 1; &a };` or two
`&mut` parameters joined in an unused `let x = if c { p } else { q };` were accepted. MIR
building now emits `FakeRead(ForLet, place)` for every `let` and destructuring assignment
whose value has a reference in its type; it is removed before code generation. Of the
programs compared with rustc 1.99.1, what still differs is what `-Zpolonius=legacy` accepts
too (decision 23), and its form with a parameter, `fn C(mut p: &&i32, q: &i32) { let mut v =
p; p = v; v = &q; }`: each mode rejects that with a check that ignores locations (`next` in
its region errors, `legacy` in what a `return` ends), and they agree on no error. The gaps
#106 and #300 now also show where nothing reads the variable (`let v = { &F()[0] };` is
E0413). `_ = e;` extends temporaries as `let _ = e;` does, which also corrects the order of
drops, also where the assignment is part of another `let`'s initialiser. A value that needs
dropping and is written by the branches of an `if` or `match` no longer panics the MIR
validator where the initialiser is extending: `let (a, _) = if c { (&F(), G()) } else
{ (&G(), F()) };`, or an element, `let p = (if c { .. } else { .. }, 5);`. Still open:
`let .. else`, and a `let` with an or-pattern, extends no temporaries. Tests: 25 programs in
`tests/differential/loans` and four in `tests/differential/run/drops`.

Update (2026-12-25), well-formed types (#305, decision 132). A call did not relate the
references inside the instance of a type parameter to the reference around it, so with `fn
F<T>(a: &T) -> &i32` and `r = R { V: &x }`, `F(&r)` did not borrow `x`. The borrow checker
now proves the types of a call's signature and the types the program writes well-formed, as
rustc does, and checks that a type parameter, and an associated type of one (`T::Item`),
outlives the lifetimes this asks of it. A call's types are taken after normalisation, so a
`&I::Item` in a signature holds the loans of the type it stands for. The same change fixes
`&x as &i32`, which lost the loan, and extends a temporary behind such a cast (`let v = &F()
as &i32;`). About 400 small programs and 70,000 random functions agree with rustc 1.99.1 up
to the differences already recorded (#106, #300, decision 23). The comparison operators are
calls in rustc too but relate nothing here; that shows only for `&mut` operands to a tuple
holding references, whose `==` is not supported yet (E0107). Tests: 83 programs in
`tests/differential/well_formed`.

Status (2026-12-24): bodies for the built-in and derived `Clone` (#117, second part,
decision 122). `sabiko_mir::shims` builds the `clone` of a struct, an enum, a tuple or an
array when monomorphisation reaches it: each field cloned through its own `clone`, in
rustc's order, the ones before it dropped when it panics. Before, the `clone` of a type
that is not `Copy` was E0500 and that of any `Copy` type a copy, which was a miscompile:
`(C { V: 1 }, C { V: 2 }).clone()` skipped a hand-written `clone` of a `Copy` struct `C`,
and so did arrays, generic derives, and derives with `Copy` written by hand or after
`Clone`. A derived `Clone` whose field is not `Clone`, and a trait derived twice, were
accepted and are errors now. Every rule was checked against rustc 1.99.1 with programs
that print each clone, drop and panic. Tests: `tests/differential/run/clone/`, four
programs in `differential/traits` and two in `differential/loans`, UI tests
`typeck/derived_clone_fields` and `codegen/clone_large_array`, `sabiko_driver`'s
`shims` (the validator and the borrow checker over the shims of a table of types),
MIR and IL snapshots, and the generator, whose types now all have `Clone`, some with a
`clone` that prints. Gaps: the `clone` of an array of more than 32 elements that does more
than copy (E0500, #288; a loop needs a cleanup that drops the first `n` elements); a
`drop` that panics while unwinding aborts at once, where rustc first drops the rest of the
array or struct (#281, older than this change). A panic in a field's `#[track_caller]`
`clone` is located at the derive, or in the prelude for a tuple or an array
(`run/clone/location_*`). Fixed on the way: `PrintLine(s)` for an `s: &&mut str` copied
the `&mut str`, which the MIR validator rejects with a panic
(`run/strings/print_mut_str_through_references.sabi`).

Status (2026-12-24): derived comparisons and comparisons of tuples (#117, decision 131).
`#[derive(PartialEq, Eq, PartialOrd, Ord)]` on structs and enums implements the traits,
`Option`, `Result` and `Ordering` derive them, and the methods of tuples run; their bodies
are shims like `clone`'s, built when used. A derive beside a block of the same trait that no
type shares was E0215 for `Clone` and is accepted. Compared with rustc
1.99.1: the verdicts of 747 hand-written cases and 4600 random programs, and the output and
exit code in debug and release of 1972 random programs whose methods print, ILVerify clean,
without a difference. With the evaluation of decision 130, the verdicts of 2250 programs with
a derive beside a block that has nested bounds, and of 700 that keep or end a loan through a
derived impl, agree too, but for syntax not supported yet; so do 968 programs with a block for
a type that holds a foreign one (coherence). Tests:
`tests/differential/comparisons` (21 programs), `tests/differential/run/comparisons` (8
programs, whose types print each call), `tests/ui/typeck/derived_comparisons.sabi`, a table
of types in `sabiko_driver`'s `shims`, MIR and IL snapshots, and the generator, whose types
all derive the traits or implement them with methods that print. Gaps: `==` and `<` on
derived types, tuples and arrays stay E0306 or E0107 until the operators go through the
traits; `Ord::max`, `min` and `clamp`, and `#[derive]` of `Debug`, `Default` and `Hash`
(E0107), are missing; with a derive that conflicts with a block, a missing supertrait is
reported too, where rustc stops at the conflict. An argument `&&&T` for an operand `&&T`
whose type is still open is not coerced, as before. When fields may hold references (Phase
9), `eq` has to compare a `&i32` field with the scalars, first (`is_scalar_name`).

Update (2026-12-24), winnowing of impl candidates (#285, #286, decision 130), needed for the
operators of #117. Whether a block is a candidate was judged by its header and the bounds
known without inference; now its bounds are evaluated, however deep and with their
associated types, in one place (`sabiko_types::evaluate`) for the solver, selection and the
method probe, and the borrow checker follows proofs there (`evaluate/links.rs`). A bound
that grows its own argument (`impl<T, U: Lp<(T, T)>> Lp<T> for U`, or `type X = T::X` below
`T: A<(P, P)>`) is E0353 instead of exhausting memory, and the ones that end are accepted up
to rustc's recursion limit, with what they decide and the loans they relate. Compared with
rustc 1.99.1: 98 hand-written programs, where eight differ, none of them by this change (the
first gap below, a `?` whose value nothing uses, #252, and syntax not supported yet); 6800
random ones with several blocks per trait, by verdict and output, where none does; 2060 with
associated types, by the verdict on each block and each of 65000 calls and by the output of
the accepted ones, where only coherence and one cycle differ (below); and 1300 with
operators on up to 24 nested types, where ten differ, all by types that double at every
level (below). Tests: in `run/traits`, `candidates_with_failing_bounds.sabi`,
`candidates_with_failing_projected_bounds.sabi`, `candidate_bounds_in_any_order.sabi`,
`candidate_bound_names_its_own_type.sabi`, `probe_decides_a_literal_by_a_bound.sabi`,
`growing_bounds_decide_types_and_relate_loans.sabi`, `candidate_bounds_hold_lengths.sabi`
(lengths given by constants, decision 124) and `comparison_blocks_with_failing_bounds.sabi`;
programs in `tests/differential/traits` and `assoc_types`,
`ui/typeck/no_candidate_left.sabi`, and arguments of 2^100 nodes in `selection_scaling.rs`,
with the operators of 40 nested types. Gaps: a chain of 127 bounds that rustc rejects at the
call is accepted, as before (#161); coherence still weighs a bound with a type variable left
by headers (#264), and as the bound's variables are fresh now, `impl<Z, T: Mul<f64>>
Mul<W<Z>> for W<T>` beside `impl<T: Mul<W<T>>> Mul<T> for W<T>` is E0215, which rustc
accepts; a block told apart by a bound that cannot hold is accepted in a few cases where
rustc reports E0119; where a block takes its associated type from itself (`impl<T: A +
K<T::X>> A for T { type X = T::X; }`), bounds that name the type can be E0353 or leave a
method unresolved (E0342) in programs that rustc accepts, and the order of the bounds can
decide it; two bounds that grow in different ways (`U: Lp<(T, T)> + Lp<(T,
u8)>`) are as many trait references as paths, twice as many at every level, in rustc too, so
that 13 levels take seconds; an associated type like `(T::O, T::O)` doubles at every level,
and is a tree here once a program uses it, where rustc shares it (16 levels: seconds, or
E0502).

Update (2026-12-24), least upper bounds and deref coercion (#302, #144, #293, decision 128).
`if c { &b[..] } else { b }` without an expected type was accepted without recording the
unsizing, which the MIR validator answered with a panic; the reverse order, and a `&mut T`
before a `&T`, were E0300, as was `&&T` for `&T`. The type checker now merges branches, arms,
elements and `break` values as rustc's `CoerceMany` does and records a reborrow with its
number of dereferences. Also fixed: `let x: _ = { return; };` (E0313), and an array behind
`&` and a block, `if` or `match` where a `&[T]` is expected; an annotated `let` that coerces
its initialiser and destructures or ignores it (`let _: &[i32] = &[1];` panicked), or binds
it by `ref` (accepted; rustc's E0308); and the temporary of `let _ = &F();`, which was
dropped at the end of the statement instead of the block. A by-move binding with a reference
into the same value after the `@` was accepted when the value was a temporary (#312: two live
`&mut`), as the move checker skipped temporaries. Pending obligations are selected
before the elements of a tuple, array or repeat expression meet an expected type that is
still open (`F(s, (a, 1))` with `x: (T::X, i32)`). Checked with a table of rustc
1.99.1 verdicts and random programs; tests in `tests/differential/branches/`,
`run/refs/branch_least_upper_bound`, `run/refs/deref_coercion` and UI
`typeck/branch_lub_twice_adjusted`. Gaps: a `&'static` constant initialised with a `&&T`
(E0315, references in constants), the right operand of an ordering operator (`p < q` with
`p: &T`, `q: &&T` is E0306; the method form is accepted), and invariant lifetimes of a merged
value that is never read (accepted; rustc reports a lifetime error); an annotated `_` does not
read an uninitialised `&T` place; and the temporaries of a `let .. else`, or of a `let` with
an or-pattern, are not extended (E0413, with or without an annotation).

### Phase 7: Ownership runtime: Box, Gc, Cell/RefCell, arenas

Work
- `Box<T>` (`T: unmanaged`): `NativeMemory.Alloc`, deterministic free in `drop`,
  `Deref`/`DerefMut`. Compile-time `unmanaged` check (no GC references inside).
- `Gc<System::String>` with zero-copy `.as_str()`, moved here from Phase 5 (decision 48).
- Owned `String` (native UTF-16 buffer) and `Vec<T>` (`T: unmanaged`) with
  `.to_dotnet()` conversions; both implemented over runtime primitives so Sabiko IL
  stays verifiable.
- `Gc<T>` for .NET classes: handle wrapper, methods callable through `&`/`&mut`
  borrows; no deterministic free (GC owns it) and the type system says so.
- `Cell<T>` and `RefCell<T>` in the runtime: borrow counter, atomic ops, `BorrowError`
  panics; `Ref<'_, T>` / `RefMut<'_, T>` as `ref struct` guards that release in `drop`.
- `Arena` region allocator: bump allocation in native memory, freed when the arena
  drops; `&'arena T` outlives are checked by the Phase 9 lifetime machinery.
- Debug allocator that counts live allocations.

Verification
- Leak tests: run-pass programs assert `live_allocations() == 0` at exit; also under
  panic unwinding.
- `RefCell` conflict tests: double mutable borrow panics with `BorrowError`; shared then
  mutable after release succeeds.
- Stress test: a loop allocating and dropping millions of `Box`es shows flat memory
  (measured via `GC.GetTotalMemory` staying flat and process RSS bounded).
- GC-independence check: run with `GCSettings.LatencyMode` set to the most aggressive
  setting plus `GC.TryStartNoGCRegion`; Sabiko-only programs must still run to
  completion.

### Phase 8: C# interop, both directions

Work
- `extern "dotnet"` blocks (manual declarations, like Rust FFI) mapping `ref` to
  `&mut`, `in`/`ref readonly` to `&`, `out` to a write-only `&out` (or rejected),
  classes to `Gc<T>`, static methods to free functions, constructors to `new`.
- Metadata import: `sabiko_metadata` reads ECMA-335 metadata of referenced assemblies so
  `extern` blocks become optional; type and method signatures are checked against the
  real assembly.
- Export shape: `IsReadOnlyAttribute` on `in` params, `IsByRefLikeAttribute` on
  ref structs, `StructLayout(Sequential)`, `Drop` also implemented as `IDisposable`,
  XML doc comments from `///`, names emitted as written.
- `#[track_caller]` functions (decision 90) take the caller's location as a hidden last
  `string` parameter, which an exported one shows C# today; rustc's caller location is
  invisible to callers, so decide the export shape (a wrapper without it passing `null`,
  or the parameter documented as optional).
- Trust boundary: extern calls are marked `unsafe`-like in diagnostics (C# can alias
  `ref` parameters internally; Sabiko trusts the signature).

Verification
- `tests/interop/FromCSharp`: xunit project that references a Sabiko-built DLL and
  checks: structs are plain structs, `&mut` appears as `ref`, `&T` as `in`, `Drop`
  as `IDisposable`, generics with constraints instantiate.
- `tests/interop/ToCSharp`: Sabiko calling `System.Text.StringBuilder`, `Math`, a
  custom C# library with `ref`/`in`/`out` parameters.
- Zero-marshalling proof: `ildasm` the interop call sites and assert no `box`,
  `unbox`, `ldobj`-copy, or `Marshal.*` calls appear; microbenchmark with
  BenchmarkDotNet comparing a Sabiko `&mut Point` call against the C# `ref Point`
  equivalent (expected: same codegen, same timing).
- Round-trip layout test: a C# struct and the Sabiko struct with the same fields have
  identical `Marshal.SizeOf` and `Unsafe.SizeOf`.

**Milestone B** (end of Phase 8): the Physics/MathLib examples from the Ferrite note
work in both directions from a C# `dotnet test` project.

### Phase 9: Modules, lifetimes, tooling

Work
- `mod`, `use`, `pub`, multi-file crates, a project manifest (`Sabiko.toml`), referenced
  assemblies, output kinds (library/executable).
- Explicit lifetimes `'a` on functions and structs; structs with reference fields
  become `ref struct`s; region inference replaces the Phase 3 elision-only rule.
- `sabiko` CLI: `new`, `build`, `run`, `check`, `test` (`#[test]` functions run under
  `dotnet`), `fmt` (basic).
- Language server (optional, after the above): hover types, go to definition,
  diagnostics; re-use the span/diagnostic infrastructure.

Verification
- UI tests for lifetime errors (returning a reference to a shorter-lived value,
  struct outliving its referent) and privacy errors.
- Multi-crate run-pass tests: a Sabiko library consumed by a Sabiko executable.
- `sabiko test` dogfooded: the `core` prelude's own tests run through it.

### Phase 10: Hardening and 0.1 release

Work
- Direct PE/metadata emission (drop `ilasm`); keep the `.il` backend for golden tests.
- Polonius-style (Datalog) borrow checker as an alternative implementation, run in CI
  against the NLL one on the whole corpus (two independent checkers must agree).
- Performance: incremental parsing not needed, but compile-time budgets per phase
  tracked in CI with `criterion`.
- Enum layout optimisation (overlapping unmanaged payloads), niche optimisation for
  `Option<&T>`.
- `docs/SPEC.md` complete; tutorial; examples gallery; publish `Sabiko.Runtime` to NuGet
  and `sabiko` as a `dotnet tool` or standalone binary.

Verification
- Byte-for-byte: assemblies from the PE writer and from `ilasm` round-trip through
  `ildasm` to identical text.
- Full corpus green on both borrow checkers; `ilverify` clean; mutation scores from the
  hardening pass maintained or raised, with the direct PE writer added to the mutated set.
- Soak: the nightly fuzzing budget (hardening pass) extended to the PE writer, asserting
  `ilverify`-clean output for every accepted program.

---

## 4. Verification and testing strategy (cross-cutting)

| Layer | Technique | Where |
| --- | --- | --- |
| Lexer/parser | Unit tests, `insta` snapshots, `cargo fuzz`, `proptest` round-trip | `crates/*/tests`, `fuzz/` |
| Diagnostics | compiletest-style `//~ ERROR` annotations + golden `.stderr`; error codes stable | `tests/ui/` |
| Type and borrow checking | Must-reject and must-accept pairs; differential vs `rustc` on the shared subset | `tests/ui/`, `tests/differential/` |
| MIR | Validator pass after every transformation (debug builds); `--emit=mir` snapshots | `sabiko_mir` |
| Codegen | `.il` golden snapshots, assembled and verified; `ilverify` on every artifact | `crates/sabiko_codegen/tests`, `tests/ui/codegen`, CI |
| Runtime behaviour | Run-pass stdout comparison; panic exit codes; drop order; leak counters | `tests/run-pass/` |
| Memory model | Live-allocation counters, no-GC-region runs, RSS bounds | `tests/run-pass/memory/` |
| Interop | xunit projects in both directions; IL inspection for zero marshalling; layout equality; BenchmarkDotNet | `tests/interop/` |
| Compiler robustness | Whole-pipeline fuzzing (libFuzzer nightly, proptest on every run); generated-program differential and determinism properties; `cargo mutants` on checker and backend crates | `fuzz/`, `crates/sabiko_testgen`, `crates/sabiko_driver/tests/no_panic.rs`, nightly |
| Regressions | Every fixed bug adds a test in the matching layer | all |

CI gates (every PR): fmt, clippy, unit tests, UI/codegen/run-pass suites on Linux,
Windows and macOS, `ilverify` clean, differential suite, a small generated-program seed
range. Nightly (`.github/workflows/nightly.yml`): fuzzing budget, thousands of generated
seeds, mutation testing, benchmarks; Monday's nightly records the benchmarks' trend
(`benchmarks/results/trend.svg`, decision 68). `docs/TESTING.md`
describes every layer and how to update its expectations.

---

## 5. Milestones summary

| Milestone | After phase | Demonstrates |
| --- | --- | --- |
| A | 4 | Both design notes' examples compile, verify, run; rejections are diagnosed |
| B | 8 | Two-way C# interop with zero marshalling, deterministic `Box` freeing |
| C | 9 | Multi-module projects, explicit lifetimes, `sabiko test` dogfooding |
| 0.1 | 10 | Direct PE emission, two agreeing borrow checkers, published toolchain |

---

## 6. Decisions log and open questions

Settled by the owner (2026-10-19)
- `ilasm` first; direct PE emission in Phase 10.
- Dual MIT / Apache-2.0 licensing.
- Strings: `&str` = `ReadOnlySpan<char>` first, native UTF-16 owned `String` later,
  `System.String` only behind `Gc`.
- Naming: Sabiko itself uses .NET conventions (PascalCase); names export as written.
- Source extension `.sabi`.
- .NET 10 floor.
- No `unsafe` in v1; unverifiable code confined to the C# runtime assembly.
- Integer overflow: Rust semantics (panic in debug, wrap in release).

Settled by the owner (2026-10-29)
- Syntax fidelity: Sabiko stays a strict syntactic subset of Rust, casing aside
  (decision 49).
- Drop elaboration lands in Phase 5 with `Drop` special-cased (decision 46); `Option`,
  `Result` and `?` move to Phase 6 (decision 47); `Gc<System::String>` to Phase 7
  (decision 48).

Open, to decide before the phase that needs them
1. .NET exceptions crossing into Sabiko (Phase 8). Proposal: propagate as panics;
   opt-in `#[dotnet(catch)]` on extern declarations converts to `Result<T, Gc<Exception>>`.
2. Nullability of `Gc<T>` (Phase 7/8). Proposal: non-null; `Option<Gc<T>>` lowers to a
   nullable reference; imports read nullable annotations.
3. Module to assembly mapping (Phase 9). Proposal: crate = assembly, module = namespace,
   free functions in a static class named after the module.
4. Collections (Phase 7). Proposal: `Vec<T>` native for `T: unmanaged`; GC collections
   only via `Gc<List<T>>`.
5. Threads, `Send`, `Sync`. Proposal: out of scope for 0.1.

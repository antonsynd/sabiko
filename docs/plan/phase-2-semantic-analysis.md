# Phase 2: Semantic analysis and MIR

Part of [PLAN.md](../PLAN.md).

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

## Status: complete (2026-10-19)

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

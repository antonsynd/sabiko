# Sabiko implementation plan

**Sabiko** (錆 *sabi* "rust" + 子 *-ko* "child"): a small Rust-inspired language that
compiles to verifiable CIL, enforces ownership, borrowing and mutability at compile
time, frees Sabiko-owned memory deterministically without the GC, and interoperates
with C# with zero marshalling.

This page is the index of the plan: where the project stands, and links to the parts under
[`plan/`](plan/). Section numbers (§1 to §6) are the ones code, diagnostics and decisions
refer to. The plan consolidates the two design notes this project started from (*Designing
a Borrow-Checked CIL Language* and *Designing Ferrite*).

| § | Part |
| --- | --- |
| 1, 2 | [Design decisions and architecture](plan/architecture.md) |
| 3 | Phases: the table below |
| 4 | [Verification and testing strategy](plan/testing-strategy.md) |
| 5 | Milestones: the table below |
| 6 | [Decisions by the owner and open questions](plan/open-questions.md) |

## Where the project stands (2027-01-02)

Phases 0 to 5 are complete. Phase 6 (tracking issue #118) is in progress: generic
functions and types, traits with associated constants and types, also in bounds, the `core` prelude, `?`,
`Clone`, the comparison traits with their derives, and operators on user types, compound
assignment among them, have landed.
Left in it:

- What is left of #117: the mutation scores of the operators and of associated types in
  bounds.
- `for` loops and range values, `contains` and `split_at_mut` (#45).
- The interop test in which C# consumes generic instances (`Pair<i32, bool>`,
  `Option<i32>`).
- Complete mutation scores: the nightly's `sabiko_types` shards ran into the 150-minute job
  limit until decision 139 (#315). The first complete run will show that crate below its
  minimum: about 6.5% of its mutants survive, where 2% may.

Every known difference from rustc and every missing feature is an open
[GitHub issue](https://github.com/antonsynd/sabiko/issues); the "still open" and "not done"
notes in the phase files say what was open when each entry was written.

## 3. Phases

Each phase ends with its exit criteria green in CI. Phases 1 to 4 produced the first
end-to-end "fn main, i32, structs, references" compiler; everything after widens it.

| Phase | Status | Plan and status entries |
| --- | --- | --- |
| 0 | complete | [Bootstrap and toolchain de-risking](plan/phase-0-bootstrap.md) |
| 1 | complete | [Front end](plan/phase-1-front-end.md): lexer, parser, AST, diagnostics |
| 2 | complete | [Semantic analysis and MIR](plan/phase-2-semantic-analysis.md) |
| 3 | complete | [Borrow checker v1](plan/phase-3-borrow-checker.md) |
| 4 | complete | [CIL code generation and the runtime library](plan/phase-4-codegen.md) |
| (4 to 5) | complete | [Hardening pass](plan/hardening.md) and the nightly runs after it |
| 5 | complete | [Data types](plan/phase-5-data-types.md): work, verification, exit status |
| | | [Tuples, methods and drops](plan/phase-5-tuples-methods-drops.md) |
| | | [Enums, `match` and patterns](plan/phase-5-enums-match.md) |
| | | [Arrays, slices, strings and references](plan/phase-5-arrays-strings-references.md) |
| | | [Lints, constants, temporaries and edition 2024](plan/phase-5-lints-constants-temporaries.md) |
| 6 | in progress | [Traits and generics](plan/phase-6-traits-generics.md): work and verification |
| | | [Generics, traits and associated types](plan/phase-6-generics-and-traits.md) |
| | | [The `core` prelude](plan/phase-6-core-prelude.md) |
| | | [Generic traits, `From`/`Into` and trait selection](plan/phase-6-trait-selection.md) |
| | | [`Clone`, the comparison traits, derives and operators](plan/phase-6-clone-and-comparisons.md) |
| | | [`!`, exhaustiveness, matched places and array patterns](plan/phase-6-never-and-matches.md) |
| | | [Reborrows, loans and coercions](plan/phase-6-reborrows-loans-coercions.md) |
| | | [Correctness fixes and limits](plan/phase-6-robustness.md) |
| | | [Mutation scores](plan/phase-6-mutation-scores.md) |
| 7 | planned | [Ownership runtime](plan/phase-7-ownership-runtime.md): `Box`, `Gc`, `Cell`/`RefCell`, arenas |
| 8 | planned | [C# interop, both directions](plan/phase-8-interop.md) |
| 9 | planned | [Modules, lifetimes, tooling](plan/phase-9-modules-lifetimes-tooling.md) |
| 10 | planned | [Hardening and 0.1 release](plan/phase-10-release.md) |

A status entry goes into the file of its phase and topic, under a heading of its own, with
its date, issue and decision numbers. When a phase starts to need more than one file, split
it by topic as Phases 5 and 6 are, and add the file to the table.

## 5. Milestones

| Milestone | After phase | Demonstrates |
| --- | --- | --- |
| A | 4 (reached) | Both design notes' examples compile, verify, run; rejections are diagnosed |
| B | 8 | Two-way C# interop with zero marshalling, deterministic `Box` freeing |
| C | 9 | Multi-module projects, explicit lifetimes, `sabiko test` dogfooding |
| 0.1 | 10 | Direct PE emission, two agreeing borrow checkers, published toolchain |

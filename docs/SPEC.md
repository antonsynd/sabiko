# Sabiko language specification

The language as implemented today, with Rust as the reference: Sabiko is a syntactic subset
of Rust (edition 2024) apart from .NET casing, and where this text is silent, rustc's
behaviour is the intended one. This page is the index; the text is under [`spec/`](spec/).
Section numbers are the ones the compiler, the tests and the decisions refer to.

| § | Section | File |
| --- | --- | --- |
| 1 | Lexical structure | [syntax.md](spec/syntax.md) |
| 2 | Syntax | [syntax.md](spec/syntax.md) |
| 3 | Names, modules and the `core` prelude; `?`, `From`/`Into`, the comparison traits | [names-and-prelude.md](spec/names-and-prelude.md) |
| 4 | Types | see §11.2 for the rules and §10 for layouts |
| 5 | Ownership and borrowing | see §11.4 |
| 6 | Mutability | see §11.3 |
| 7 | Drop and panics | [drop-and-panics.md](spec/drop-and-panics.md) |
| 8 | Memory model: `Box`, `Gc`, `Cell`, `RefCell`, `Arena`, `String`, collections | not written: [Phase 7](plan/phase-7-ownership-runtime.md) |
| 9 | .NET interop: import mapping, export shape | not written: [Phase 8](plan/phase-8-interop.md) |
| 10 | Lowering to CIL | [lowering.md](spec/lowering.md) |
| 11 | Static semantics | the files below |
| 11.1 | Name resolution | [name-resolution.md](spec/name-resolution.md) |
| 11.2 | Types and inference, arrays, strings, tuples | [types-and-inference.md](spec/types-and-inference.md) |
| | Traits, `impl` blocks, method lookup, associated items | [traits.md](spec/traits.md) |
| | Enums, patterns, `match`, exhaustiveness | [patterns-and-match.md](spec/patterns-and-match.md) |
| | Method calls, operators, casts, control flow, assignment, constants | [expressions.md](spec/expressions.md) |
| 11.3 | Mutability | [mutability.md](spec/mutability.md) |
| 11.4 | Borrow checking: moves, loans, two-phase borrows, lifetimes | [borrow-checking.md](spec/borrow-checking.md) |

Error codes (`E0xxx`) are Sabiko's own, defined in `crates/sabiko_diagnostics`; the text
gives rustc's code beside them where the numbers differ. Each rule has a UI test under
`tests/ui/`, and a program under `tests/differential/` where rustc can judge it.

Not supported yet, each an E0107 unless noted: `for` loops, loop labels, range values, tuple
structs, type aliases, `static` items, items inside function bodies, inner attributes
(`#![..]`), attributes and `const {}` blocks inside function bodies (E0102 or E0106 in
places, #346), modules and `use`, explicit lifetimes and references in struct fields, `!` in
a signature, struct update (`S { ..s }`), `const` generics, closures, function pointer types
and function values (E0317), `dyn Trait` and `impl Trait`, qualified paths (`<T as
Trait>::Name`; E0103 in a type), `extern` blocks, struct and enum values in constants
(E0315), compound assignment on user types (`a += b`, E0306, #117), and macros (E0101 for
`macro_rules!`, E0100 in a body). `unsafe` is not planned (decision 13).

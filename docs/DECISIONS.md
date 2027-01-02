# Decisions log

Architecture decision records for Sabiko. This page is the index: one row per decision, in
order; the text of each (the decision, why, and whether it is a one-way or two-way door) is
under [`decisions/`](decisions/), ten to a file (the first fifty, which are short, share
one). Dates are when the owner settled them. A later decision often refines an earlier one:
the later text says so, and a note in the table marks an earlier one that was replaced in
part.

To add one: take the next free number on `origin/mainline`, add a `## N. Title` section to
the last file of `decisions/` and a row here. Start a new file after 140, or earlier when
the last one passes about 40 KB.

| # | Date | Decision |
| --- | --- | --- |
| 1 | 2026-10-19 | [Compiler written in Rust](decisions/001-050.md#1-compiler-written-in-rust) |
| 2 | 2026-10-19 | [Target ECMA-335 CIL, minimum .NET 10](decisions/001-050.md#2-target-ecma-335-cil-minimum-net-10) |
| 3 | 2026-10-19 | [Textual `.il` through `ilasm` first, direct PE writer later](decisions/001-050.md#3-textual-il-through-ilasm-first-direct-pe-writer-later) |
| 4 | 2026-10-19 | [Borrow checking on a MIR control-flow graph](decisions/001-050.md#4-borrow-checking-on-a-mir-control-flow-graph) |
| 5 | 2026-10-19 | [Structs are CIL value types, references are managed pointers](decisions/001-050.md#5-structs-are-cil-value-types-references-are-managed-pointers) |
| 6 | 2026-10-19 | [Heap ownership via `Box<T>`, GC objects only through `Gc<T>`](decisions/001-050.md#6-heap-ownership-via-boxt-gc-objects-only-through-gct) |
| 7 | 2026-10-19 | [Strings: `&str` is `ReadOnlySpan<char>`](decisions/001-050.md#7-strings-str-is-readonlyspanchar) |
| 8 | 2026-10-19 | [Naming follows .NET conventions](decisions/001-050.md#8-naming-follows-net-conventions) |
| 9 | 2026-10-19 | [Source extension `.sabi`, manifest `Sabiko.toml`](decisions/001-050.md#9-source-extension-sabi-manifest-sabikotoml) |
| 10 | 2026-10-19 | [Dual MIT / Apache-2.0](decisions/001-050.md#10-dual-mit--apache-20) |
| 11 | 2026-10-19 | [Traits are .NET interfaces, `dyn Trait` only via `Gc<dyn Trait>`](decisions/001-050.md#11-traits-are-net-interfaces-dyn-trait-only-via-gcdyn-trait) (generics: superseded by 82) |
| 12 | 2026-10-19 | [`Drop` lowers to `try/finally`, panics are `PanicException`](decisions/001-050.md#12-drop-lowers-to-tryfinally-panics-are-panicexception) (lowering: superseded by 55) |
| 13 | 2026-10-19 | [No `unsafe` in v1](decisions/001-050.md#13-no-unsafe-in-v1) |
| 14 | 2026-10-19 | [Integer overflow panics in debug and wraps in release](decisions/001-050.md#14-integer-overflow-panics-in-debug-and-wraps-in-release) |
| 15 | 2026-10-19 | [Enums are tagged value types](decisions/001-050.md#15-enums-are-tagged-value-types) |
| 16 | 2026-10-19 | [The HIR is the AST plus side tables](decisions/001-050.md#16-the-hir-is-the-ast-plus-side-tables) |
| 17 | 2026-10-19 | [One item namespace](decisions/001-050.md#17-one-item-namespace) |
| 18 | 2026-10-19 | [`isize`/`usize` are 64-bit](decisions/001-050.md#18-isizeusize-are-64-bit) |
| 19 | 2026-10-19 | [Out-of-range integer literals are hard errors](decisions/001-050.md#19-out-of-range-integer-literals-are-hard-errors) |
| 20 | 2026-10-19 | [No inference across function boundaries](decisions/001-050.md#20-no-inference-across-function-boundaries) |
| 21 | 2026-10-19 | [MIR has no `Assert` terminators](decisions/001-050.md#21-mir-has-no-assert-terminators) (`.ovf`: superseded by 43) |
| 22 | 2026-10-19 | [Semantic analysis does not run on a file with parse errors](decisions/001-050.md#22-semantic-analysis-does-not-run-on-a-file-with-parse-errors) |
| 23 | 2026-10-19 | [Loan conflicts are solved by `polonius-engine`](decisions/001-050.md#23-loan-conflicts-are-solved-by-polonius-engine) |
| 24 | 2026-10-19 | [Move checking is a hand-written dataflow](decisions/001-050.md#24-move-checking-is-a-hand-written-dataflow) |
| 25 | 2026-10-19 | [Implicit reborrows where rustc does them](decisions/001-050.md#25-implicit-reborrows-where-rustc-does-them) |
| 26 | 2026-10-19 | [Drop elaboration deferred to Phase 5](decisions/001-050.md#26-drop-elaboration-deferred-to-phase-5) (superseded by 46) |
| 27 | 2026-10-19 | [Differential testing against rustc is the Phase 3 oracle](decisions/001-050.md#27-differential-testing-against-rustc-is-the-phase-3-oracle) |
| 28 | 2026-10-19 | [`Print`, `PrintLine` and `Panic` are compiler builtins](decisions/001-050.md#28-print-printline-and-panic-are-compiler-builtins) |
| 29 | 2026-10-19 | [The runtime library is C# compiled without an SDK](decisions/001-050.md#29-the-runtime-library-is-c-compiled-without-an-sdk) |
| 30 | 2026-10-19 | [The ILVerify gate ignores only `ReturnPtrToStack`](decisions/001-050.md#30-the-ilverify-gate-ignores-only-returnptrtostack) |
| 31 | 2026-10-19 | [`char` is a UTF-16 code unit](decisions/001-050.md#31-char-is-a-utf-16-code-unit) |
| 32 | 2026-10-19 | [Signature lowering of references](decisions/001-050.md#32-signature-lowering-of-references) |
| 33 | 2026-10-19 | [Panics and CLR arithmetic exceptions](decisions/001-050.md#33-panics-and-clr-arithmetic-exceptions) (`.ovf`: superseded by 43) |
| 34 | 2026-10-19 | [One static class per module](decisions/001-050.md#34-one-static-class-per-module) |
| 35 | 2026-10-19 | [Code generation gaps are hard errors](decisions/001-050.md#35-code-generation-gaps-are-hard-errors) (the gaps it names: closed by 42, 52 and 64) |
| 36 | 2026-10-19 | [MIR building copies operands when they are evaluated](decisions/001-050.md#36-mir-building-copies-operands-when-they-are-evaluated) |
| 37 | 2026-10-19 | [A seeded random program generator in the test suite](decisions/001-050.md#37-a-seeded-random-program-generator-in-the-test-suite) |
| 38 | 2026-10-19 | [Mutation testing runs nightly](decisions/001-050.md#38-mutation-testing-runs-nightly) |
| 39 | 2026-10-19 | [The ILVerify gate covers the runtime library](decisions/001-050.md#39-the-ilverify-gate-covers-the-runtime-library) |
| 40 | 2026-10-21 | [Mutation scores come from the configured test packages](decisions/001-050.md#40-mutation-scores-come-from-the-configured-test-packages) |
| 41 | 2026-10-25 | [Nesting is limited to 256 levels](decisions/001-050.md#41-nesting-is-limited-to-256-levels) |
| 42 | 2026-10-29 | [`i128`/`u128` are `System.Int128`/`System.UInt128`](decisions/001-050.md#42-i128u128-are-systemint128systemuint128) |
| 43 | 2026-10-29 | [Every run-time check is explicit and located](decisions/001-050.md#43-every-run-time-check-is-explicit-and-located) |
| 44 | 2026-10-29 | [References to uninhabited types are uninhabited](decisions/001-050.md#44-references-to-uninhabited-types-are-uninhabited) |
| 45 | 2026-10-29 | [Dependencies are checked with `cargo-deny`](decisions/001-050.md#45-dependencies-are-checked-with-cargo-deny) |
| 46 | 2026-10-29 | [Drop elaboration lands in Phase 5, before enums](decisions/001-050.md#46-drop-elaboration-lands-in-phase-5-before-enums) (`Drop` as a special case: superseded by 86) |
| 47 | 2026-10-29 | [`Option`, `Result` and `?` move to Phase 6](decisions/001-050.md#47-option-result-and--move-to-phase-6) |
| 48 | 2026-10-29 | [`Gc<System::String>` moves to Phase 7](decisions/001-050.md#48-gcsystemstring-moves-to-phase-7) |
| 49 | 2026-10-29 | [Sabiko is a strict syntactic subset of Rust](decisions/001-050.md#49-sabiko-is-a-strict-syntactic-subset-of-rust) |
| 50 | 2026-10-29 | [Performance is benchmarked nightly against C#](decisions/001-050.md#50-performance-is-benchmarked-nightly-against-c) (refined by 68) |
| 51 | 2026-10-29 | [The backend shapes IL for the JIT](decisions/051-060.md#51-the-backend-shapes-il-for-the-jit) |
| 52 | 2026-10-29 | [Tuples and `()` values](decisions/051-060.md#52-tuples-and--values) |
| 53 | 2026-10-29 | [Methods](decisions/051-060.md#53-methods) |
| 54 | 2026-10-29 | [Two-phase borrows](decisions/051-060.md#54-two-phase-borrows) |
| 55 | 2026-10-29 | [Drop elaboration](decisions/051-060.md#55-drop-elaboration) |
| 56 | 2026-10-29 | [A panic while unwinding aborts](decisions/051-060.md#56-a-panic-while-unwinding-aborts) |
| 57 | 2026-11-05 | [Enums and `match`](decisions/051-060.md#57-enums-and-match) |
| 58 | 2026-11-05 | [Exhaustiveness is rustc's usefulness algorithm](decisions/051-060.md#58-exhaustiveness-is-rustcs-usefulness-algorithm) |
| 59 | 2026-11-05 | [C#-facing names in the enum layout](decisions/051-060.md#59-c-facing-names-in-the-enum-layout) |
| 60 | 2026-11-05 | [A match guard may move its scrutinee out](decisions/051-060.md#60-a-match-guard-may-move-its-scrutinee-out) |
| 61 | 2026-11-05 | [Arrays and slices](decisions/061-070.md#61-arrays-and-slices) |
| 62 | 2026-11-05 | [Strings and range slicing](decisions/061-070.md#62-strings-and-range-slicing) |
| 63 | 2026-11-05 | [A comparison of references borrows its left operand](decisions/061-070.md#63-a-comparison-of-references-borrows-its-left-operand) |
| 64 | 2026-11-05 | [References to references and to `()`](decisions/061-070.md#64-references-to-references-and-to-) |
| 65 | 2026-11-05 | [A match guard fake-borrows rustc's set of places](decisions/061-070.md#65-a-match-guard-fake-borrows-rustcs-set-of-places) |
| 66 | 2026-11-06 | [Assigned arrays and tuples evaluate the place last](decisions/061-070.md#66-assigned-arrays-and-tuples-evaluate-the-place-last) |
| 67 | 2026-11-06 | [Nightly mutation testing is sharded](decisions/061-070.md#67-nightly-mutation-testing-is-sharded) (revised by 97) |
| 68 | 2026-11-07 | [Benchmark results are tracked over time](decisions/061-070.md#68-benchmark-results-are-tracked-over-time) |
| 69 | 2026-11-07 | [Loans through a shared reference conflict with nothing](decisions/061-070.md#69-loans-through-a-shared-reference-conflict-with-nothing) |
| 70 | 2026-11-07 | [Destructuring assignment](decisions/061-070.md#70-destructuring-assignment) |
| 71 | 2026-11-07 | [Operand scopes](decisions/071-080.md#71-operand-scopes) |
| 72 | 2026-11-07 | [Match borrow checking follows rustc's control flow](decisions/071-080.md#72-match-borrow-checking-follows-rustcs-control-flow) |
| 73 | 2026-11-07 | [Constant-propagation lints are errors](decisions/071-080.md#73-constant-propagation-lints-are-errors) |
| 74 | 2026-11-08 | [Rust edition 2024](decisions/071-080.md#74-rust-edition-2024) |
| 75 | 2026-11-08 | [Operands of type `!`](decisions/071-080.md#75-operands-of-type-) |
| 76 | 2026-11-08 | [Associated constants](decisions/071-080.md#76-associated-constants) |
| 77 | 2026-11-08 | [Arrays and slices of references](decisions/071-080.md#77-arrays-and-slices-of-references) |
| 78 | 2026-11-08 | [Temporary lifetime extension](decisions/071-080.md#78-temporary-lifetime-extension) |
| 79 | 2026-11-08 | [Let chains](decisions/071-080.md#79-let-chains) |
| 80 | 2026-11-08 | [Match guards bind as rustc does](decisions/071-080.md#80-match-guards-bind-as-rustc-does) |
| 81 | 2026-11-08 | [`if let` guards](decisions/081-090.md#81-if-let-guards) |
| 82 | 2026-11-08 | [Generics are monomorphised in the compiler](decisions/081-090.md#82-generics-are-monomorphised-in-the-compiler) |
| 83 | 2026-11-08 | [Generic structs and enums](decisions/081-090.md#83-generic-structs-and-enums) |
| 84 | 2026-11-08 | [Traits, impls and bounds](decisions/081-090.md#84-traits-impls-and-bounds) |
| 85 | 2026-11-09 | [Associated constants of traits](decisions/081-090.md#85-associated-constants-of-traits) |
| 86 | 2026-11-09 | [`Clone`, `Copy` and `Drop` are ordinary traits](decisions/081-090.md#86-clone-copy-and-drop-are-ordinary-traits) |
| 87 | 2026-11-10 | [`scripts/setup-env.sh` and the .NET version](decisions/081-090.md#87-scriptssetup-envsh-and-the-net-version) |
| 88 | 2026-11-11 | [Type operands are written as type tokens](decisions/081-090.md#88-type-operands-are-written-as-type-tokens) |
| 89 | 2026-11-11 | [Reference, half-open and float range patterns](decisions/081-090.md#89-reference-half-open-and-float-range-patterns) |
| 90 | 2026-11-11 | [The `core` prelude](decisions/081-090.md#90-the-core-prelude) |
| 91 | 2026-11-11 | [Drops of enum parts read the discriminant](decisions/091-095.md#91-drops-of-enum-parts-read-the-discriminant) |
| 92 | 2026-11-11 | [Reborrow or move of a `&mut` is the type checker's decision](decisions/091-095.md#92-reborrow-or-move-of-a-mut-is-the-type-checkers-decision) |
| 93 | 2026-11-11 | [`?`, slice methods and more `Option`/`Result` methods](decisions/091-095.md#93--slice-methods-and-more-optionresult-methods) |
| 94 | 2026-11-11 | [An error type implies a reported error](decisions/091-095.md#94-an-error-type-implies-a-reported-error) |
| 95 | 2026-11-11 | [Generic traits, `From` and `Into`](decisions/091-095.md#95-generic-traits-from-and-into) |
| 96 | 2026-11-17 | [A place through an index reads the indexed place](decisions/096-100.md#96-a-place-through-an-index-reads-the-indexed-place) |
| 97 | 2026-11-17 | [Mutation testing judges only complete results](decisions/096-100.md#97-mutation-testing-judges-only-complete-results) |
| 98 | 2026-11-17 | [Prelude bodies are checked only where reached](decisions/096-100.md#98-prelude-bodies-are-checked-only-where-reached) |
| 99 | 2026-11-17 | [One error per place and span an access conflicts at](decisions/096-100.md#99-one-error-per-place-and-span-an-access-conflicts-at) |
| 100 | 2026-11-18 | [Program items never change what the prelude's code names](decisions/096-100.md#100-program-items-never-change-what-the-preludes-code-names) |
| 101 | 2026-11-18 | [Tuple variant constructor arguments are two-phase](decisions/101-105.md#101-tuple-variant-constructor-arguments-are-two-phase) |
| 102 | 2026-11-18 | [Never-type fallback and the reporting of unknown types](decisions/101-105.md#102-never-type-fallback-and-the-reporting-of-unknown-types) |
| 103 | 2026-11-18 | [Generic instances at `!` and `&!`](decisions/101-105.md#103-generic-instances-at--and-) |
| 104 | 2026-11-18 | [`!` operands and unsized place mentions](decisions/101-105.md#104--operands-and-unsized-place-mentions) |
| 105 | 2026-11-18 | [A type parameter's bound decides a trait's arguments](decisions/101-105.md#105-a-type-parameters-bound-decides-a-traits-arguments) |
| 106 | 2026-11-18 | [Exhaustiveness with visibly uninhabited types](decisions/106-110.md#106-exhaustiveness-with-visibly-uninhabited-types) |
| 107 | 2026-11-18 | [Borrow-check diagnostics as rustc's](decisions/106-110.md#107-borrow-check-diagnostics-as-rustcs) |
| 108 | 2026-11-25 | [Corpus suites run in parallel and cache rustc](decisions/106-110.md#108-corpus-suites-run-in-parallel-and-cache-rustc) |
| 109 | 2026-12-23 | [Parameter patterns of functions without a body](decisions/106-110.md#109-parameter-patterns-of-functions-without-a-body) |
| 110 | 2026-12-23 | [An inherent `impl` block's type](decisions/106-110.md#110-an-inherent-impl-blocks-type) |
| 111 | 2026-12-23 | [A callee that is not a function is one error](decisions/111-120.md#111-a-callee-that-is-not-a-function-is-one-error) |
| 112 | 2026-12-23 | [Code-generation errors are reported once, in the program](decisions/111-120.md#112-code-generation-errors-are-reported-once-in-the-program) |
| 113 | 2026-12-23 | [Printing two tuple indices in a row](decisions/111-120.md#113-printing-two-tuple-indices-in-a-row) |
| 114 | 2026-12-23 | [`Copy` and `Clone` blocks are confirmed in selection](decisions/111-120.md#114-copy-and-clone-blocks-are-confirmed-in-selection) |
| 115 | 2026-12-23 | [The operand of `break` and `return`](decisions/111-120.md#115-the-operand-of-break-and-return) |
| 116 | 2026-12-23 | [Where a matched place is read](decisions/111-120.md#116-where-a-matched-place-is-read) |
| 117 | 2026-12-23 | [`Option::take` and the integers' `pow`](decisions/111-120.md#117-optiontake-and-the-integers-pow) |
| 118 | 2026-12-23 | [A second member of one name stays an item](decisions/111-120.md#118-a-second-member-of-one-name-stays-an-item) |
| 119 | 2026-12-24 | [Limits that input can reach are errors](decisions/111-120.md#119-limits-that-input-can-reach-are-errors) |
| 120 | 2026-12-24 | [`Self` in `impl` headers, and recursive generic types](decisions/111-120.md#120-self-in-impl-headers-and-recursive-generic-types) |
| 121 | 2026-12-24 | [Built-in impls are candidates of selection](decisions/121-130.md#121-built-in-impls-are-candidates-of-selection) |
| 122 | 2026-12-24 | [Built-in and derived `Clone` are MIR bodies](decisions/121-130.md#122-built-in-and-derived-clone-are-mir-bodies) |
| 123 | 2026-12-24 | [Array and slice patterns](decisions/121-130.md#123-array-and-slice-patterns) |
| 124 | 2026-12-24 | [Constants of array type, and more slice methods](decisions/121-130.md#124-constants-of-array-type-and-more-slice-methods) |
| 125 | 2026-12-24 | [Associated types](decisions/121-130.md#125-associated-types) |
| 126 | 2026-12-24 | [The comparison traits, in method form](decisions/121-130.md#126-the-comparison-traits-in-method-form) |
| 127 | 2026-12-24 | [A copy relates the origins its `Copy` proof relates](decisions/121-130.md#127-a-copy-relates-the-origins-its-copy-proof-relates) |
| 128 | 2026-12-24 | [Least upper bounds and deref coercion](decisions/121-130.md#128-least-upper-bounds-and-deref-coercion) |
| 129 | 2026-12-25 | [A call whose type has no values does not return](decisions/121-130.md#129-a-call-whose-type-has-no-values-does-not-return) |
| 130 | 2026-12-24 | [Impl candidates are winnowed by their bounds](decisions/121-130.md#130-impl-candidates-are-winnowed-by-their-bounds) |
| 131 | 2026-12-25 | [Derived comparisons and tuples](decisions/131-140.md#131-derived-comparisons-and-tuples) |
| 132 | 2026-12-25 | [Well-formed types relate lifetimes](decisions/131-140.md#132-well-formed-types-relate-lifetimes) |
| 133 | 2026-12-25 | [A `let` uses its variable](decisions/131-140.md#133-a-let-uses-its-variable) |
| 134 | 2026-12-31 | [A drop uses what its `Drop` code may read](decisions/131-140.md#134-a-drop-uses-what-its-drop-code-may-read) |
| 135 | 2026-12-31 | [Comparison operators call the comparison traits](decisions/131-140.md#135-comparison-operators-call-the-comparison-traits) |
| 136 | 2027-01-01 | [Arithmetic operators call the operator traits](decisions/131-140.md#136-arithmetic-operators-call-the-operator-traits) |
| 137 | 2027-01-01 | [Compound assignments call the `*Assign` traits](decisions/131-140.md#137-compound-assignments-call-the-assign-traits) |
| 138 | 2027-01-02 | [A bound's associated types are goals of their own](decisions/131-140.md#138-a-bounds-associated-types-are-goals-of-their-own) |
| 139 | 2027-01-02 | [Mutation testing runs through nextest, the strongest tests first](decisions/131-140.md#139-mutation-testing-runs-through-nextest-the-strongest-tests-first) |

## Open

See [open questions](plan/open-questions.md) (PLAN §6) for the open questions and their
current proposals.

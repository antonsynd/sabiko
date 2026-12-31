# Properties

Part of [TESTING.md](../TESTING.md).

- Parser: `parse(pretty(parse(s)))` round-trips; the parser never panics on arbitrary text
  or token soup (`crates/sabiko_parser/tests`, proptest). The round-trip generator covers
  the #8 syntax too: enums (unit, tuple and struct variants, documented fields,
  discriminants), every pattern kind in every position (`let`, parameters, arms, `if let`,
  `while let`, `let`-`else`), and `match` with guards. Extending it found a printer that
  dropped the doc comments of variant fields, `_ if break => ..` rejected (`break` took `=>`
  for its operand) and arm bodies such as `if c {} else {}[i]` printed without the
  parentheses that keep a block-like expression from ending the arm
  (`match_and_enum_syntax_roundtrips`); `pub` on a variant field is now rejected, as rustc
  does (`tests/ui/parse/variant_field_visibility.sabi`).
  Two more properties work on source text, where the lexer decides what the parser sees
  (`crates/sabiko_parser/tests/no_panic.rs`): `field_chains_round_trip` writes chains of
  field accesses and tuple indices with and without spaces (`1.5 .0`, `t.0 .0x1`), and
  `corpus_round_trips` checks that every `.sabi` the fuzz targets are seeded with prints to
  text that parses and prints as itself, the `parse` target's property. Both came with the
  printer gluing `t.0 .0x1` into `t.0.0x1` (#237, decision 113), which the generated trees
  could not show: their tuple indices were `0`, `1` and `12`.
  The generated trees do put jumps at the end of conditions and scrutinees, and that is
  how the printer's rule for them was checked when the parser took rustc's reading of
  `if x == return {}` (#198, decision 115): 30,000 cases found `match break a {}`, a path
  ending a jump's operand that the following `{` turns into a struct literal
  (`jumps_ending_a_condition_roundtrip` pins the printed text of each form).
- Whole pipeline never panics on arbitrary text, token soup, or random mutations of every
  corpus program; accepted programs produce non-empty IL; the two runs per input (to MIR
  and to IL) report identical diagnostics, in the same order, up to code generation
  (`crates/sabiko_driver/tests/no_panic.rs`, proptest; `PROPTEST_CASES` scales it). A
  mutation the nightly's random seed found is kept as a fixed case beside the properties
  (`huge_arrays_are_errors_in_the_program`, #210).
- Determinism and idempotence: compiling a generated program twice gives identical
  diagnostics, MIR and IL; inserting no-op statements at random statement boundaries leaves
  the verdict and error codes unchanged (`crates/sabikoc/tests/generated.rs`).
- Reordering: swapping adjacent independent statements of a generated program leaves
  Sabiko's verdict and error codes unchanged (`sabiko_testgen::reorder`; independent means
  disjoint locals, no control flow, at most one statement that prints, calls or may panic,
  and no write to memory a reference may alias next to any other access to it). The
  analysis is not trusted: rustc's verdict on the reordered program must equal Sabiko's,
  and a reordered borrow-clean program must run exactly as the original does under rustc,
  and as rustc does under Sabiko. Weakening the analysis on purpose is caught: without the
  aliasing rule 5 of 2000 seeds change Sabiko's verdict, without the one-effect rule 11 of
  60 borrow-clean seeds change rustc's output.
- Constant-propagation lints on generated programs (decision 73): rustc builds each
  borrow-clean program to MIR with `arithmetic_overflow` and `unconditional_panic` denied;
  every E0600/E0601 Sabiko reports must be one of rustc's, on the same line with the same
  label. The comparison drove the lint's design: over 10000 seeds at four bases it found
  the cases where Sabiko's MIR walks differently from rustc's (`if` conditions lowered as a
  `bool` temporary, repeated match tests, the order of a literal test's edges, a `let`
  ranges `4..=4` tested twice, promoted borrows, enum casts with explicit discriminants,
  drops elaborated away); after them Sabiko reports no lint rustc does not and misses at
  least one of rustc's in 34 of the 10000 programs. The other generated properties allow
  both lints on both sides (`-A`), so overflowing constants still compile and panic.

## What the properties and nightly runs found

What the pass found, for calibration: fuzzing found three crashes in MIR building on
`!`-typed expressions (`*never`, `never.Field`, `if loop {} {}`); the generator found a
miscompile (a place operand read after a later argument mutated it), an `ilasm` syntax error
(`stind.u1`), three false borrow-checker rejections with the same root cause (lazy operand
reads), and a float formatting tie rounded the wrong way in the runtime. The hand-written
corpora had caught none of them. Each has a regression program under
`tests/differential/run/regressions` or `tests/ui`.

The first nightly run (2026-10-20) added two fuzz crashes: the pretty printer glued a
malformed attribute's arguments to its path (`#[d s {)]` printed as `#[ds {)]`; attributes
now follow Rust's grammar), and constant evaluation panicked on a shift of a constant whose
declared type did not resolve. The tests written to kill the type checker's surviving
mutants then found three more: `f32` constants were computed in f64 without rounding (a
miscompile), a cast gave its type to any integer variable rather than only to a literal
operand (`let t = 300; t as u8` was rejected), and `<<=`/`>>=` accepted float operands.

The second nightly run (2026-10-21) found two more. Both pipeline fuzz targets hit a MIR
validation panic on the borrow of a diverging operand (`&break 4;` in a loop, `let q =
&loop {};`): the type checker types such a borrow `!`, and the builder still assigned it
to the destination (`tests/ui/borrowck/ok_never_borrow.sabi`,
`tests/differential/run/regressions/borrow_of_diverging.sabi`). The parser round-trip
property found a struct literal in the block of an `if` nested in a `while` condition
rejected (`while if c { let _ = A {}; } {}`): the condition's struct-literal restriction
reached the block, where rustc lifts it at every brace
(`tests/ui/parse/ok_struct_literal_in_condition_block.sabi` and a proptest seed).

The fourth nightly run (2026-10-25) overflowed the parser's stack with ~1900 nested blocks:
nothing limited nesting, and every stage recurses over the tree. The parser now stops at 256
levels (E0109) and `crates/sabiko_driver/tests/nesting.rs` checks each kind of nesting at
the limit, through code generation, and one level past it. Its slow units (deeply nested
`&`) exposed type resolution quartic in the depth of a type.

Adding the statement-reordering property (2026-10-29) and running the generated programs
from a new base seed (100000) found a false rejection: a `&mut T` place passed where a `&T`
is expected was reborrowed mutably, so `Weigh(&*tmp, m, tmp)` was E0408 where rustc
accepts it. Coercion sites now reborrow with the target's mutability
(`tests/differential/loans/ok_coerce_mut_to_shared.sabi`,
`tests/differential/run/regressions/coerce_mut_to_shared.sabi`, the `coercions` MIR
snapshot).

Running 2000 generated seeds from three bases (1, 500000, 9000000) on the IL-shaping work of
#29 (decision 51) found a miscompile the hand-written corpora had missed: a statement that
took the topmost value waiting on the evaluation stack could then take one below it, so
`-1.5 - cur` computed `cur - -1.5` (seed 9000542 lost a panic, seed 501144 failed
ILVerify; `tests/differential/run/regressions/stack_values_order.sabi`,
`tests/differential/run/panics/stack_order_sub_overflow.sabi`). The same runs hit seed
906, which the generator labels borrow-clean although it uses a struct after moving it
(rustc E0382, Sabiko E0406 agree): a generator bug, not a compiler one.

Extending the generator to enums and matching (#8, 2026-11-05) found six bugs that the
corpora had missed: two false E0500s for a guard on a match through a reference (the
fake borrow's `&&T` temporary, and a guard reading a binding of the whole `&T`
scrutinee; `run/enums/guards_through_references.sabi`), a false E0413 for a `let` or
`let`-`else` whose `ref` binding borrows the initialiser's temporary (rustc's extending
patterns), a failing `let`-`else` that ran `else` before dropping the initialiser's
temporaries (`run/enums/if_let/let_else_temporaries.sabi`), and an accepted cast of a
fieldless enum with `impl Drop` (`ui/typeck/enum_casts.sabi`); and, older than #8, an
accepted `-(-128i8)`, whose literal rustc reads as `128i8` since only the outer of two
negations counts (`ui/typeck/literal_ranges.sabi`). A guard reading a binding
of a whole `&mut` scrutinee stays E0500 (`&&mut T`, a known gap the generator avoids).
Borrow checking of code that patterns make unreachable (rustc checks a later arm and the
`else` of an irrefutable `if let`, Sabiko did not; seeds 2001893 and 3000551) was a gap
the generator avoided by making no pattern unreachable until #47 added false edges
(decision 72); it now makes unreachable arms and irrefutable `if let`/`let`-`else`
patterns, and `programs_have_unreachable_patterns` (`sabiko_testgen/tests/validity.rs`)
checks that a fair share of programs have one. Also,
the reorder analysis learnt that a `ref` binding takes its scrutinee's address (seed
1000244).

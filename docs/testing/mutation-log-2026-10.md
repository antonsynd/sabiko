# Mutation log, October 2026

Part of [TESTING.md](../TESTING.md). How the runs work: [mutation testing](mutation-testing.md).
The logs are one record split by date, so "above" can mean an earlier log.

## End of the hardening pass (2026-10-19)

Scores at the end of the hardening pass (2026-10-19; `sabiko_types` re-measured on
2026-10-21, `sabiko_borrowck` on 2026-10-22), score = (caught + timeout) / viable:

| Crate | Viable mutants | Caught | Missed | Score | Threshold |
| --- | --- | --- | --- | --- | --- |
| `sabiko_borrowck` | 284 | 267 | 17 | 94.0% | 93 |
| `sabiko_codegen` | 244 | 233 | 11 | 95.5% | 95 |
| `sabiko_types` | 413 | 407 | 6 | 98.5% | 98 |

The `sabiko_types` row first read 420 of 420, which the first nightly run did not
reproduce: with the same test packages it measured 281 of 420 (66.9%). Constant evaluation
had almost no value-level tests and several error-recovery paths none at all. A table of
constants checked against rustc's values and UI fixtures for error propagation and
divergence kill all but six survivors, and writing them found three bugs (see Properties).
The six are equivalent: `(max << 1) | 1` and the sign-extension `|` equal their `^`
mutants because the bits they combine never overlap; the `op.is_comparison()` and
float-cast `p.is_integer()` guards are only reached by programs typeck rejects; a
parenthesised callee's recorded type is never read by a later stage; and `check_if`'s
`(_, !)` arm returns what the general arm returns, since `!` coerces to anything.

The nightly run of 2026-10-29 measured 460 of 472 viable (97.4%, below the threshold): the
reference comparisons of #25 and the `i128::MIN` negation of #28 added six survivors on
top of the six equivalent ones. UI fixtures now kill each of them (checked by applying each
mutant by hand): an unresolved right operand of a reference comparison reports nothing
more (`error_propagation`), referents that are only known later are judged once they are,
comparable or not, and a right operand of unknown type takes the left one's
(`ref_comparison`), and `-` of a non-literal `i128::MIN` constant overflows (`consts`).
That leaves the six equivalent mutants: 466 of 472, 98.7%.

The `sabiko_borrowck` row first read 295 viable and 28 missed, from a local run; every
nightly run counts 11 of those mutants as unviable, with the same 267 killed, so the row
now records the nightly measurement and the threshold moves from 90 to 93.

The first run found 43 and 28 survivors in the borrow checker and the backend; 32 were
real gaps and got killing tests, among them three borrow-checker rules no test exercised
(the reborrow lifetime constraint `'y: 'fresh`, the walk stopping at a shared dereference,
and invariance under `&mut`). The survivors that remain are equivalent or unobservable
mutants: a dataflow cursor that replays from the block entry either way, debug-only
assertions, fallbacks that compute the same answer, a Phase 9 hook (`implied_bounds`) no
current construct can reach, unit loads and stores that emit nothing either way, and a
runtime overload guard typeck already enforces. Review `missed.txt` under
`target/mutants/<crate>/mutants.out` when the score moves.

## Drops (#12)

Drops (#12) were checked with `cargo mutants --in-diff` on the lines they changed, with the
same test packages: `sabiko_borrowck` 18 of 18 viable, `sabiko_types` 22 of 24 and
`sabiko_codegen` 105 of 116 (timeouts counted as caught). Killing tests were added for
the real gaps: a method named `drop` on a struct without `Drop` (`drop_not_a_method`), a
tuple holding a value with drop glue (MIR `drops` fixture), a branch whose two targets
leave a protected region (`ContinueLeaves` in the IL `drops` fixture) and the negation of
constant items (`negate_consts`). Six backend survivors are equivalent: `negation_fits`'s
`is_signed_int` guard (an `Int` constant always has a signed type); given the MIR that
building produces, `emitted` never sees a return-only entry block and `block` never a
`Return` block with statements (the entry block assigns `_0`, and the one return block
holds nothing else); and the three counts in `stackable_locals` for dropped places,
cleanup places and drop flags only repeat what the emitter already enforces, since a
local's cleanup scope opens in a new block after its write and no value crosses a
protected region's boundary on the evaluation stack (flags are written more than once
anyway).

## Nightly runs of 2026-10-29 to 2026-10-31

The nightly runs of 2026-10-29 to 2026-10-31 failed all three thresholds: `sabiko_borrowck`
288 of 314 (91.7%), `sabiko_codegen` 490 of 517 (94.8%), `sabiko_types` 551 of 577
(95.4%). Tuples (#6) brought most of the new survivors. Killing tests:

- `sabiko_types` (19): unit tests of the occurs check, the cycle test and `bind_error`
  inside tuples, of `Ty::is_uninhabited` and `Ty::has_infer` through references and
  tuples, and of tuple patterns and annotations in bodies (`& &mut` binding modes, `()`
  patterns, `let (a, b);`, `_` in a tuple annotation, a diverging element without an
  expectation; the errors for a tuple pattern against `()` or an integer, an unknown tuple
  argument to `Print`, indexing, and a method call on an erroneous receiver). 570 of 577
  (98.8%). Survivors: the six equivalent mutants above, and `check_pat_in_mode`'s
  `derefs > 0` as `>=`, which records a count of 0 that MIR building already reads as 0.
- `sabiko_codegen` (4): the IL fixture `edge_shapes`. The `||` before `switch_target` in
  `Layout::emitted`, listed above as equivalent, is not: a return-only block that is a
  branch target (`if c {}` at the end of a function with drops) loses its own `ret`.
  The fixture also covers a value computed before a division known to panic and an
  assignment to the return place followed by a drop flag write, which `write_method`,
  `stackable_def` and `block` decide. They were found by applying each survivor and
  comparing the IL of 3000 generated programs. 494 of 517 (95.6%). The other survivors
  changed the IL of no generated or corpus program.
- `sabiko_borrowck` (10): `BitSet` (`domain_size`, `clear`, `is_empty` on a non-empty
  set), `LocationTable::is_mid` and `MovePaths::is_empty` unit tests, and the
  differential test `err_tuple_elided_return_keeps_borrow`: a reference in an elided
  tuple return type keeps the caller's loan (`RegionTy::uniform`). 298 of 314 (94.9%).
  `uniform`'s and `fresh`'s `has_ref()` guard as `true` wraps a tuple without references
  as a tuple of `Other`, which is treated like `Other`; `places_conflict`'s `>` as `>=`
  inspects an empty tail when the projections have the same length.

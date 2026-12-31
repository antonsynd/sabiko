# Mutation log, November 2026: Phase 5

Part of [TESTING.md](../TESTING.md). How the runs work: [mutation testing](mutation-testing.md).
The logs are one record split by date, so "above" can mean an earlier log.

## Nightly run 20, first sharded run (2026-11-06)

The first sharded run (run 20, 2026-11-06, on `1ede489`) took 7 to 17 minutes per
`sabiko_borrowck` shard, 28 to 39 per `sabiko_codegen` shard and 41 to 69 per `sabiko_types`
shard. Score = (caught + timeout) / viable:

| Crate | Mutants | Caught + timeout / viable | Score | Threshold |
| --- | --- | --- | --- | --- |
| `sabiko_borrowck` | 407 | 327 + 4 / 349 | 94.8% | 93 |
| `sabiko_codegen` | 682 | 636 + 4 / 672 | 95.2% | 95 |
| `sabiko_types` | 1209 | 1082 + 1 / 1100 | 98.4% | 98 |

`sabiko_codegen`'s 32 survivors were hidden before as 60-second timeouts (run 18 reported
100% with 44 timeouts). They are triaged under References to references below: seven
get killing tests (one shape was a miscompile) and 25 are equivalent, 96.3%.
`sabiko_types` has 17 survivors, 7 of them the equivalent ones listed above; the others
are in pattern checking and exhaustiveness (`check_pat_in_mode`, `rest_positions`,
`patterns.rs`, `usefulness.rs`).

## Nightly run 23, Phase 5 exit (2026-11-08)

Nightly run 23 (2026-11-08, on `799a45b`) re-measured all three for the Phase 5 exit (#14):

| Crate | Mutants | Caught + timeout / viable | Score | Threshold |
| --- | --- | --- | --- | --- |
| `sabiko_borrowck` | 422 | 342 + 4 / 364 | 95.0% | 93 |
| `sabiko_codegen` | 685 | 643 + 4 / 675 | 95.8% | 95 |
| `sabiko_types` | 1321 | 1173 + 1 / 1205 | 97.4% | 98 |

`sabiko_types` fell below its threshold with 31 survivors, 14 more than run 20, in code
added since: associated constants (#48), tuple constants in patterns (#50) and `!`
operands (#87). Tests kill 10 of them, checked with `cargo mutants --re` on those mutants
against the crate's test packages (`sabiko_driver`, `sabiko_mir`) on a tree whose own
tests pass (a first check on a tree where the new differential program crashed counted
every mutant as caught):
- the MIR fixture `const_values.sabi`: `bool` and integer `|` in constants (`binary`),
  tuple constants of one and two elements as MIR prints them (`ConstValue::render`'s
  `Ty::Tuple` arm and one-element `(x,)`), and `char` and float associated constants
  (`prim_const`);
- `tests/ui/typeck/const_pattern_usefulness.sabi`: a constant covers only its value, a
  tuple constant is a tuple pattern of its elements (`const_pat_kind`'s `Ty::Tuple` arm),
  and a path naming an associated or primitive constant (`S::K`, `i32::MAX`) is that
  constant (`lower_kind`'s `DefKind::Const` guard on paths). Writing it found a soundness
  bug from #48: `names_a_constructor` took such a path for an unresolved one and lowered
  it to a wildcard, so `match x { S::K => 1 }` on an `i32` passed as exhaustive and reached
  the `unreachable` terminator at run time; rustc's E0004 witnesses now come out the same;
- `tests/ui/typeck/never_operand_error_operand.sabi`: an operation on `!` whose other
  operand already failed is reported once (`check_never_operands`' `Ty::Error` filter);
- `tests/differential/never/ok_tuple_diverging_element_assigned.sabi`: a diverging tuple
  element without an expected type gets a diverging variable, not `!` (`check_tuple`).
  Writing it found a bug: the never-type fallback bound that variable to `!` even after
  `u.0 = 5` had unified it with the literal's, so MIR held a `5` of type `!` (a validation
  failure). The fallback now leaves a variable an integer or float literal decided
  (`never_fallback_leaves_literal_variables`; run-time program
  `differential/run/regressions/never_element_assigned_literal.sabi`);
- `ExplicitBase` in `tests/ui/lints/ok_not_flagged.sabi`: casting a variant whose
  discriminant follows an explicit one ends rustc's block, so a local written twice
  before it is unknown after it (`collect`'s `explicit_base |=`);
- #93's `tests/ui/typeck/never_operand_result_used_first.sabi`, which landed after run 23:
  `check_decided_operation` (the whole function and its first `&&`).

That gives 1184 of 1205, 98.3%. The 21 left are 12 equivalent mutants and 9 older
pattern-checking survivors. Equivalent: those of the 2026-10-21 list (`(max << 1) | 1`
and the sign extension's `|` as `^`, the `op.is_comparison()` and float-cast
`p.is_integer()` guards, the parenthesised callee's `!` in `check_call`, `check_if`'s `(_,
!)` arm); a tuple-constant field's guard `access.autoderefs == 0 && access.index <
elems.len()` and its `&&` and `<` mutants, since the type checker admits `.N` on a tuple
constant only in range and never through a reference; `compare`'s `Float` arm and
`PatValues::value`'s `DefKind::Const` guard, which only range bounds reach and float
ranges are rejected (#49); and `lower_kind`'s `i < fields.len()` as `<=`, since
`rest_positions` never yields the length. The older ones are run 20's
(`check_pat_in_mode`'s guards at four arms, `peel_pat_refs`'s `>`, `rest_positions`'s
`>`, and `usefulness.rs`'s `IntRange::intersection` `<`, the `AdtShape::Enum` guard and a
`<` in `Checker::lower`). The threshold stays at 98.

## Enums and `match` (#8)

Enums and `match` (#8) were checked with `cargo mutants --in-diff` on the lines the branch
changed in `crates/` against its mainline base, with the test packages above
(`sabiko_mir` with `sabiko_mir`, `sabiko_driver` and `sabikoc`). The suites that run
`sabikoc` take four minutes per mutant on a loaded four-core machine, far past the
60-second floor `.cargo/mutants.toml` sets, so those runs used `--timeout 600`: at the floor
seven of eight codegen "timeouts" were misses (the 41 `sabiko_types` timeouts of the
first run, under the same load, were all caught at `--timeout 300`). Score = (caught +
timeout) / viable:

| Crate | Mutants | Before (caught + timeout / viable) | After | Remaining survivors |
| --- | --- | --- | --- | --- |
| `sabiko_types` | 498 (494 after) | 323 + 41 / 447 (81.4%) | 430 + 0 / 442 (97.3%) | 12 equivalent |
| `sabiko_mir` | 127 | 93 + 1 / 106 (88.7%) | 104 + 1 / 106 (99.1%) | 1 equivalent |
| `sabiko_codegen` | 56 | 47 + 1 / 55 (87.3%) | 52 + 0 / 55 (94.5%) | 3 equivalent |
| `sabiko_borrowck` | 26 (28 after) | 16 + 0 / 20 (80.0%) | 22 + 0 / 22 (100%) | none |

The survivors found four bugs, each fixed with a regression test: an enum with a repeated
variant name and explicit discriminants panicked the type checker (`discriminant_errors`);
a local as a range pattern bound (`x..=5`) was accepted silently and the function's body
was never built, a `MissingMethodException` at run time (E0315 now, rustc's E0080;
`range_pattern_errors`); `match w.F` through a reference `w` was taken to hold a valid
value, so an uninhabited variant could be left out where rustc reports E0004
(`uninhabited_variants`); and a pattern whose path the resolver had rejected was also
reported as non-exhaustive, refutable or unreachable (`unresolved_pattern_paths`). A
fifth difference from rustc, a guard that moves the scrutinee out (E0419 "cannot move out
of `s` in match guard", no rustc error), is decision 60: the move is accepted
(`run/enums/move_scrutinee_in_guard`), and a later arm that tests the moved scrutinee
again stays a known gap (`tests/pending/enums/known_gap/`). Code no input reaches was
removed rather than listed: two unused helpers (`VariantDef::field_index`,
`ItemTypes::is_uninhabited`), the bias `usefulness`'s `hoist` took off a boundary (it only
flips the top bit, so the biased boundary fits the type exactly when the unbiased one
does) and `prints_as_wildcard`'s whole-range case (a whole `isize`/`usize` range is a
witness only at the scrutinee, never in a field).

Killing tests: UI fixtures (`calls`, `consts`, `enum_casts`, `error_propagation`,
`pattern_values`, `range_pattern_errors`, `refutable_pattern_in_let`,
`variant_pattern_shape`), compile-time verdicts against rustc (`differential/enums/`,
`loans/{ok,err}_match_borrow_*_variant_while_borrowed`: loans of one variant's field do
not conflict with another variant's, but do with the same one's), run-time programs
(`run/enums/{let_or_patterns,unit_payloads}`, `run/enums/if_let/let_else_scope`: a
`let`-`else` binding is dropped at the end of its own block), unit tests (every integer
type's witnesses, an opaque pattern on an integer, a column only guarded wildcards
mention, errors behind references and in tuples, `(i32, !)`, local types of struct and
variant pattern bindings, the bodies the pattern passes mark erroneous), the MIR fixture
`match_shapes` (a `match` statement, the type of a `match` whose arms all diverge), MIR
validator rejections of malformed enum places and variant aggregates, and the IL fixture
`variants` (in-place and staged variant construction, `()` payload fields).

Equivalent survivors:

- `sabiko_types`: `peel_pat_refs`'s `derefs > 0` as `>=` (the moved `check_pat_in_mode`
  mutant above); a tuple-struct pattern's non-variant arm deleted and its `DefKind::Variant`
  guard as `true`, and a struct pattern's `DefKind::Struct` guard as `true` (the resolver
  resolves a tuple-struct pattern's path only to a variant and a struct pattern's only to
  a struct or a variant); `rest_positions`'s `i > r` as `i >= r` (the arm before takes
  `i == r`); `PatValues::value`'s `DefKind::Const` guard as `true` and `compare`'s float
  arm deleted (a range bound naming anything else, and a float range, are type errors
  first, and a body with one is skipped); `lower_kind`'s `DefKind::Const` guard on a
  multi-segment path pattern as `false` (such a path names a variant, or `Self`, never a
  constant) and `i < fields.len()` as `<=` (positions are in range in a body without
  errors); `usefulness`'s `IntRange::intersection` `<` as `<=` (an empty intersection
  adds two boundaries at one point, which `split` steps over), `lower`'s enum guard as
  `true` (only an enum's patterns name a variant) and its padding loop's `<` as `>`
  (`patterns.rs` always passes every field).
- `sabiko_mir`: `forward::mentions`' `+=` for a discriminant read as `*=` (every
  discriminant read of a temporary follows its `PlaceMention`, which already counted).
- `sabiko_codegen`: `assign_slots`' `p.is_local()` guard as `true` (a fake borrow's
  destination is always a whole local), `variant_aggregate`'s `!reads_dest` as `true` (no
  operand of a variant aggregate reads its destination: pattern bindings are copied into
  their own locals first), and `stackable_locals`' `&&` as `||` (an aggregate's destination
  counted as a definition is staged in a scratch local that takes its place: the IL of
  every fixture is unchanged, and the run-time corpora pass).

## Arrays and slices (#9)

Arrays and slices (#9) were checked the same way: `cargo mutants --in-diff` on the lines
the branch changed in `crates/` against its mainline base, with the same test packages
(`--timeout 300` for `sabiko_borrowck` and `sabiko_types`, 600 for the crates whose
suites run `sabikoc`). One codegen mutant (`+=` as `*=` in `inline_array_structs`) used up
the memory before it was killed, and counts as caught; the one `sabiko_mir` timeout
(`apply` emptied, so copy forwarding never stops) is a kill too. Score = (caught +
timeout) / viable:

| Crate | Mutants | Before (caught + timeout / viable) | After | Remaining survivors |
| --- | --- | --- | --- | --- |
| `sabiko_types` | 159 | 106 + 0 / 140 (75.7%) | 140 + 0 / 140 (100%) | none |
| `sabiko_mir` | 104 | 69 + 1 / 84 (83.3%) | 82 + 1 / 84 (98.8%) | 1 equivalent |
| `sabiko_codegen` | 90 | 73 + 0 / 89 (82.0%) | 86 + 0 / 89 (96.6%) | 3 equivalent |
| `sabiko_borrowck` | 32 | 15 + 0 / 23 (65.2%) | 21 + 0 / 23 (91.3%) | 2 equivalent |

The survivors found three bugs, each fixed with a regression test: an unsizing coercion
to an inferred element type (`let s: &[_] = &a;`) recorded its target with the unresolved
`_`, so MIR validation failed and the compiler panicked (`run/arrays/
inferred_slice_annotation`, the MIR fixture `arrays`); copy forwarding deleted an element
read whose value is unused (`a[i];`, rustc panics out of bounds), and with it the bounds
check (`run/arrays/index_statement_out_of_bounds`); and the backend skipped the read of a
`()` element (`let x = a[i];` for `a: [(); 3]`), so an index out of bounds did not panic
(`run/arrays/unit_elements_read_out_of_bounds`).

Killing tests: UI fixtures (`borrowck/move_out_of_index`, rustc's E0508 for arrays and
slices at any depth; `typeck/annotations_needed`, `consts`, `error_propagation`,
`index_non_indexable`, `len_on_wrong_type`, `recursive_struct`, `repeat_length_type`,
`unsized_slice_by_value`), compile-time verdicts against rustc (`loans/
err_array_literal_of_refs_keeps_borrow`, `err_returned_array_of_refs_keeps_borrow`,
`err_assign_other_element_keeps_reborrow`: writing `a[1]` does not kill a loan of
`*a[0]`; `ok_tuple_reassign_ref_field_kills_reborrow`: writing `t.0` does;
`moves/ok_compare_mut_refs_in_places`), run-time programs (`run/arrays/drops_unwind_read`:
an element read is a point that may panic for drop elaboration; `repeat_values`,
`slice_sources`, `unit_elements_write_out_of_bounds`), unit tests (array and slice
unification, `is_uninhabited` of `[!; 0]`, `has_ref`, a match on an array of an error
type), the MIR fixtures `arrays` and `drop_arrays` (elements take an expected element
type, slices of arrays in annotations, `&mut [T]` to `&[T]` of a call result, drop glue
of `[D; 0]`), MIR validator tests of arrays and coercions, and the IL fixture `arrays`
(zero repeats as `initobj`, unit elements, spans from parameters, tuple fields and calls).

Equivalent survivors:

- `sabiko_borrowck`: `RegionTy::fresh`'s and `uniform`'s `has_ref()` guard on an array
  or slice as `true` wraps an array without references as a one-element tuple of `Other`,
  which is treated like `Other` (as for tuples above).
- `sabiko_mir`: `forward::mentions`' `+=` for a `Len` as `*=` (a `Len` reads `*tmp` for a
  temporary assigned a reborrow `tmp = &e`, which is never a forwarding candidate; the IL
  of every corpus program is unchanged).
- `sabiko_codegen`: `stackable_locals`' `+=` for index locals as `*=` (an index local is a
  temporary that is only ever read as an index, so `uses` is 0 and it is not stackable
  either way); `load`'s `has_index() && !is_uninhabited()` as `||` (no `()` place but an
  element is ever loaded: an assignment of `()` reads only an element source, a `()`
  operand pushes a default `Unit`, and `()` comparisons are constants); and
  `element_span`'s `!stackable` as `stackable` (a slice held by a parameter or local is
  copied into a scratch span first, which views the same elements). The IL of every
  corpus program is unchanged under the first two.

## Strings and range slicing (#10)

Strings and range slicing (#10) were checked the same way (`cargo mutants --in-diff` on
the lines the branch changed, the same test packages, `--build-timeout 600` so that a
mutant's first build is not cut short). The one `sabiko_mir` timeout (copy forwarding's
`apply` emptied, so it never stops) and the one `sabiko_codegen` timeout (`subslice`'s
`&&` as `||`) count as kills:

| Crate | Mutants | Before (caught + timeout / viable) | After | Remaining survivors |
| --- | --- | --- | --- | --- |
| `sabiko_types` | 23 | 14 + 0 / 18 (77.8%) | 18 + 0 / 18 (100%) | none |
| `sabiko_parser` | 37 | 5 + 0 / 5 (100%) | 5 + 0 / 5 (100%) | none |
| `sabiko_borrowck` | 6 | 3 + 0 / 3 (100%) | 3 + 0 / 3 (100%) | none |
| `sabiko_mir` | 57 | 38 + 1 / 43 (90.7%) | 42 + 1 / 43 (100%) | none |
| `sabiko_codegen` | 25 | 21 + 1 / 24 (91.7%) | 21 + 1 / 24 (91.7%) | 2 equivalent |

Killing tests: the UI fixture `typeck/range_index_base` (a range index of a base whose
type is not known yet, of one that failed to type-check, and of an integer), the MIR
validator test `validator_rejects_malformed_subslice_mir`, compile-time verdicts against
rustc (`mutability/ok_range_ref_mut_binding_through_range_place`,
`ok_range_shared_binding_on_immutable_array`: a `ref mut` binding of a range place borrows
its base mutably, a shared one does not), and the run-time program
`run/strings/drops_unwind_slice` (slicing is a point that may panic for drop elaboration,
so a value with drop glue live across it is dropped while unwinding). None found a bug.

Equivalent survivors:

- `sabiko_codegen`: `binary`'s `lty.is_unit() && rty.is_unit()` as `||` (both operands
  of a comparison have the same type); and `stackable_locals`' `+=` for a sub-slice
  bound as `*=` (a bound is a temporary used once, loaded right after the base it slices,
  so leaving it out of the other uses only makes it stackable where it was in order
  already: the corpora pass and the IL of the `slicing` fixture is unchanged).

## References to references (#11)

References to references (#11) were checked the same way on the `sabiko_codegen` lines the
branch changed (`--build-timeout 900`, the same three test packages; the run was resumed
with `--iterate` after the disk filled). 100 mutants: 2 unviable, 91 caught, 7 missed
(91 / 98 viable, 92.9%); after the new tests, 94 / 98 (95.9%), the 4 survivors
equivalent. Killing tests: the run-time program `run/refs/unit_ref_index_panic` (an
element of a `[(); 3]` borrowed as `&()` is still bounds-checked, both in a `let` and in a
returned `&a[i]`; kills two mutants of `assign`'s index check for a `Ref` of an indexed
place), and a write of a tuple's reference element (`t.0 = &b;`) in the `ref_wrappers` IL
fixture (`store` replaces the wrapper field with `stfld`; without that arm it falls back
to `ldflda` and `stobj`, which behaves the same, so only the IL shows it). None found a
bug.

Equivalent survivors:

- `assign_slots`' `fake[i] && !written[i]` as `||`: it also elides a local the MIR never
  assigns, which init checking guarantees is never read, so it needs no slot.
- `assign`'s `src.has_index()` guard for copying a `()` place as `true`: loading a `()`
  place without an index emits nothing.
- `binary`'s `is_unit_like(&lty) && is_unit_like(&rty)` as `||`: both operands of a
  comparison have the same type.
- `cil_type`'s `&!` guard as `false`: `&!` cannot be written as a type (E0107), and an
  inferred `&!` value (`&Panic("x")`) only occurs in code `simplify` removes, so no `&!`
  is ever stored; the guard is defensive.

## Nightly run 20: `sabiko_codegen` survivors (2026-11-06)

Nightly run 20 (2026-11-06, Actions run 42226282546) was the first with the explicit
300-second timeout and four shards (decision 67), and the first to measure `sabiko_codegen`
correctly: 682 mutants, 636 caught, 32 missed, 4 timeouts, 10 unviable, 640 of 672
(95.2%). Each survivor was applied by hand and the IL of the corpus (every `.sabi` under
`tests/`, `examples/`, `benchmarks/` and the MIR and IL fixtures, debug and release) and of
6000 generated programs (seeds 0 to 2999, default and borrow-clean knobs) compared with
the unmutated backend's. Seven change the IL; they get killing tests:

- `terminator`'s fall-through test, `is_next(zero) && !exits(zero)` as `||` and
  `falls_through && !is_next(otherwise)` as `||`, is a miscompile: a two-way branch whose
  targets are both laid out before it (`if c { continue; }` ending a loop body, whose two
  targets are the loop header) became `brtrue` and fell through into the next block, so
  the loop left early or control ran off the end of the method. 131 and 150 of the
  generated programs change. The run-time program
  `tests/differential/run/control/branch_targets.sabi` (704 under rustc, 101 under the
  mutant) kills both. The default `generated` run of 60 seeds misses this shape.
- `assign`'s check of an element borrowed as `&()`, guard as `false` and its `!` deleted:
  MIR building mentions an indexed place before borrowing it (`PlaceMention`, so the panic
  is located at `a[i]`), and the mention checks the same index first, so the program
  behaves the same and only the IL shows the borrow's own check. This kill is IL-only:
  the IL fixture `edge_shapes` (`UnitAt`). The run-time program
  `run/refs/unit_ref_index_panic`, which killed them before the mention existed, still
  passes under them.
- `subslice`'s static order check, `(Some(0), _)` deleted and `hi + inclusive` as
  `hi - inclusive` or `hi * inclusive`: each makes the check emitted at run time where it
  is known to pass (`a[0..n]`, `a[0..]`, `a[1..3]`, `a[2..=2]`), so only the IL differs.
  The IL fixture `edge_shapes` (`Spans`) kills all three.

`MUTANTS_ARGS="--re func.rs:(1093:24|1093:43|1181:62|1182:38|2102:13|2103:46):"
scripts/mutants.sh sabiko_codegen` confirms it: 8 of 8 caught, the seven plus the
`1093:24` guard as `true`, which was already caught.

That makes 647 of 672 (96.3%). The other 25 are equivalent; none changes the IL of a corpus
program, and only `assign_slots`' changes that of a generated one:

- Already listed above, re-confirmed against the current MIR: `stackable_locals`' `&&` as
  `||` and its `+=` as `*=` for sub-slice bounds, dropped places, index locals, cleanup
  places and drop flags; `assign_slots`' `fake[i] && !written[i]` as `||`; `block`'s
  `Return` arm deleted; `assign`'s `src.has_index()` guard as `true`; `load`'s `&&` as
  `||`; `variant_aggregate`'s `!reads_dest` as `true`; `binary`'s `is_unit_like` `&&` as
  `||`; `negation_fits`' `is_signed_int` guard as `true`; and `cil_type`'s `&!` guard as
  `false`. Under the `assign_slots` mutant, one generated program (seed 467, default
  knobs) declares a `&&i16` local only in code after a diverging `match`. Simplification
  removes that code, so the local is never written and loses its IL slot, and the
  module's unused `Ref`1` declaration goes with it.
- `stackable_locals`' `+=` for a call's destination that is not a whole local, as `-=`
  or `*=`: no such call exists. MIR building writes every call into a whole local (a
  temporary, a binding or the return place: an assignment's right-hand side is evaluated
  into an operand first), and copy forwarding rewrites only operands, never destinations.
- `terminator`'s `stack_width(p) == Wide` guard as `false` and `p.is_integer()` guard as
  `true`: a `switchInt` with a target value other than 0 tests an enum's discriminant
  (`isize`) or a `bool` pattern (value 1). Nothing 128-bit reaches it, and for a `bool`
  `int_const` pushes the same `ldc.i4.1` as the fallback.
- `ldloc`'s `at + 1 == pending.len()` as `at * 1`: the test never holds, so taking the top
  pending value leaves `matching` at `(start, len)` instead of truncating at once. The
  next `settle` truncates to `start` all the same, and in between no load can take
  another value: none is above `len`, and one below fails the order test.
- `typed_int_const`'s `p.is_integer()` guard as `true` and its `Char | Bool` arm deleted:
  the MIR validator admits `Int` and `Uint` constants of integer types only
  (`constant_matches`), so the arm is unreachable. With the guard as `true` it would push
  the same `ldc.i4` anyway.
- `aggregate`'s `!reads_dest` as `true`: a struct literal is built into a fresh temporary
  or a new binding's local. `place = S { .. }` still goes through a temporary (decision
  66), so no operand reads the destination.
- `unary`'s `ConstValue::Uint` arm deleted: the type checker allows `-` only on signed
  integers and floats, so no unsigned constant is negated.
- `binary`'s `is_str_ref(&lty) && is_str_ref(&rty)` as `||`: both operands of a comparison
  are `&str` (or `&mut str`) when either is.
- `print_overload`'s `is_str(inner)` guard as `true`: the type checker's `is_printable`
  admits primitives and `&str` only, besides uninhabited types such as the `&!` of
  `&loop {}`, and a call with such an argument is in code that simplification removes.

The threshold stays at 95. At 672 viable mutants, 647 caught leaves room for eight new
survivors before the score drops below 95%, and a threshold of 96 would leave room for one.

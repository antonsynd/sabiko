# Mutation log, December 2026

Part of [TESTING.md](../TESTING.md). How the runs work: [mutation testing](mutation-testing.md).
The logs are one record split by date, so "above" can mean an earlier log.

## `sabiko_types`: `check.rs`, second half (run 67)

`sabiko_types`, the survivors of nightly run 67 (2026-12-22, mainline aaea362) in
`check.rs` from line 4751 on (#166; the crate: 2577 mutants, 2155 caught, 145 missed, 22
timeouts, 93.7% against 98): 42 missed, and one timeout that is a real hang (`on_cycles`'
`top.1 += 1` as `*=` never leaves a node with a successor) and counts as caught. Each was
applied to the tree (by hand first, then by `cargo mutants`, see the end) and each
program checked against rustc 1.99.

- Killed by tests (22):
  - `ambiguity_tainted` as `false`, its `>` as `<` and its `||` as `&&` (3): no test had
    an unknown receiver, operand or field base after another error. rustc's
    `structurally_resolve_type` reports nothing in a tainted body, and neither does
    `typeck/structural_resolve_in_tainted_body` (one E0300; the mutants add an E0313).
  - `push_obligation`'s `next_seq += 1` as `*=`: every obligation got the sequence number
    0, so only one of several waiting at once was ever selected again. Existing programs
    select each obligation before the next is registered;
    `differential/traits/ok_obligations_wait_on_their_own_variables` has two waiting on
    different variables (the mutant: E0313 at the first use).
  - `infer_vars`' arms for references, arrays and slices and for structs and enums
    deleted (2): an obligation on `[?X; 2]` or `W<?X>` then waited on nothing and was not
    selected when `?X` was decided (`ok_obligation_waits_on_array_element`,
    `ok_obligation_waits_on_struct_argument`; the mutants: E0313).
  - `contains_ty` (5), which `obligation_mentions` asks before an operand, a receiver or
    a base must be known. Its arms deleted: a pending bound naming the operand's type
    inside `W<_>`, `(_, i32)` or `[_; 1]` was not selected first
    (`ok_operand_decided_through_struct_argument`, `_tuple_element`, `_array_element`;
    the mutants: E0313 where rustc accepts). As `true`, and its `==` as `!=`: only the
    note of the E0313 tells whether a bound mentioned the operand
    (`typeck/operand_and_pending_bounds`, a bound on the operand's type and one on
    another's).
  - `check_pending_prints` and `unknown_print_argument` as `()`, and
    `printability_known`'s reference arm deleted (3): a `Print` argument nothing decides
    is reported at the argument when it is the body's first ambiguity
    (`typeck/print_argument_never_decided`), and `PrintLine(&x)` with `x` decided later to
    be a tuple is E0300 (`typeck/print_reference_decided_later`; rustc: E0277).
  - `collect_unknown_generic_args`' `&&` as `||`: it classes a generic argument's
    ambiguity as one with a known `Self`, which is reported whatever came before.
    `typeck/ambiguity_unknown_self_once` has a method's own parameter and a trait's
    parameter of an unknown `Self` after an unknown local, and two bounds on types
    nothing decides: one E0313 per body, as rustc's one E0282/E0283 (the mutant: two).
  - `check_obligations`' `!` of `!try_root` deleted: the same class for a `?` operand's
    unknown error type (`Ok(1)?`), whose `Self` is the function's error type and is
    known. Two in one body, or one after an unknown local, are one E0313
    (`typeck/try_error_type_ambiguity_once`; rustc: one E0282; the mutant: two).
  - `sized_literal` as `()`: `W { V: *self }` in a provided method
    (`differential/sized_self/rej_struct_literal_field_of_self`; the existing `W { V:
    Self::Make() }` is reported at the same span for the call alone).
  - `is_unsized_self`'s tuple arm deleted: a local of type `(i32, Self)`
    (`rej_local_of_tuple_ending_in_self`).
  - `needs_sized_arg`'s array and slice arm deleted and its `||` as `&&` (2): `&[Self]`,
    `&[Self; 2]` and `&[&W<Self>]` as parameter types (`rej_ref_to_slice_of_self`,
    `rej_ref_to_array_of_self`, `rej_ref_to_slice_of_struct_of_self`). The mutants accept
    what rustc rejects.
  - `holds_by_value`'s array and tuple arms deleted (2): `Nothing::<[Self; 2]>()` and
    `Nothing::<(i32, Self)>()` (`rej_generic_arg_array_of_self`,
    `rej_generic_arg_tuple_with_self`); for a parameter or a `let`, `needs_sized_arg`
    covers both, so only a generic argument tells. (`Nothing::<&[Self]>()` is accepted
    where rustc reports E0277: #240.)
- Fixed, with changed output (1): `select_one`'s `unified && !builtin` as `||`, decision
  114. The mutant confirmed a `Copy` or `Clone` block like any other block, and it was
  right: rustc accepts `NeedClone(&W { V: 5 })` under `impl<T: Tr> Clone for W<T>` with
  only `impl Tr for i64`, and Sabiko judged `W<i32>: Clone` after the literal's fallback
  (E0341). The exception is gone
  (`differential/traits/ok_clone_block_bound_decides_literal`,
  `ok_copy_block_bound_decides_literal`, `typeck/ambiguity_through_clone_block`).
- Dead or redundant code removed, or rewritten so that a test tells (19):
  - `tied_to_reported_impl` (as `false`, its `||` as `&&`), and with it `resolve_all`
    (as `vec![]`) and `ty_has_var_of` (as `true`, as `false`, its four arms): 9. It
    withheld an unknown local's report when an obligation mentioning it had a reported
    block or the body an error. In both cases `finish` passes `tainted` to
    `report_ambiguities`, which then reports nothing at all: an error only adds to the
    count, and `involves_reported_impl` implies `uses_reported_impls` over the same
    obligations (none is confirmed between the two points).
  - `check_branches`' `(_, Ty::Never)` arm: the general arm coerces the `else` type to
    the `then` type and returns the latter, and `!` coerces to anything. It was excluded
    as `check_if`'s since run 23; the function was renamed and the pattern matched
    nothing. The arm and the pattern are gone.
  - `check_method_call`'s `self.unsized_self.is_some() &&` before recording a call that
    returns its trait's `Self` (`&&` as `||`): the guard only saved a push. `self_calls`
    is read by `check_self_sized` alone, which runs for a trait's provided method, the
    one place where `unsized_self` is set. The call is recorded without it, and so is
    `check_call`'s, which had the same test around it: both go through `self_call`.
  - `finish`'s `&& !n.compound` (`&&` as `||`): a compound assignment's operator is never
    a comparison.
  - `unsatisfied_nested` (7): the nested obligation's `ty` and `args` fields (deleted: 2)
    were never read, the error taking both as arguments. Its `trait_` field deleted (1)
    looked for the next block under the root's trait;
    `typeck/nested_bound_through_two_traits` now pins a bound failing two traits down.
    Its depth (4: `<` as `<=`, the field deleted, two `+ 1` as `* 1`) could not matter
    for a bound the solver refuted itself, which is refuted at every depth it is asked
    from, and the loop's condition always held. The loop is now `for depth in ob.depth +
    1..=DEPTH_LIMIT`, one `+ 1`, and a block the solver never looked into tells the depths
    apart: a `Clone` block for a struct that also derives `Clone` (E0215), over a chain of
    126 or 127 blanket blocks
    (`sabiko_driver/tests/nested_bound_depth.rs`; rustc: E0277 up to 126, E0275 at 127,
    as Sabiko's E0341 and E0353; `+ 1` as `* 1` gives E0341 at 127).

Found on the way, all rejected by both compilers but with more errors in Sabiko (#159): a
function's own parameter beside the bound naming it, a receiver whose type is partly
known, a derived `Copy` on `W<_>`, `P::<Self> { Q: Opt::No }`, and E0306 or E0313 for a
`!` operand or an index base in a body that already has an error.

Verified with `MUTANTS_ARGS="-f crates/sabiko_types/src/check.rs --re <the functions
above>" scripts/mutants.sh sabiko_types` on the branch with mainline cf64aab merged in:
129 mutants (every mutant of those functions, old and new, and of the few whose names
contain theirs), 127 caught, none missed, 2 unviable. The first run missed one,
`check_obligations`' `!try_root`: the check by hand had applied the `!` beside it, which
the tests caught already. Its fixture was added and the function's mutants were run
again. No exclusion was added; the crate's list is 2579 mutants with 36 excluded (run 67:
2577). The score is the nightly's to measure when the other parts of #166 have landed:
this part accounts for 42 of the 145.

## `sabiko_types`: `check.rs`, first half

`sabiko_types`, the survivors of the 2026-12-22 nightly in `check.rs` from
`coerce_or_mismatch` to `structurally_resolve` (#166). The nightly, on `aaea362`, scored
the crate at 93.7% against 98: 2577 mutants, 145 missed, 22 timeouts. This block is the
part of `crates/sabiko_types/src/check.rs` before line 4751 on that commit: 38 missed and
6 timeouts. Every program was checked against rustc 1.99.1 and against a `sabikoc` built
with the mutant; the mutants of every function changed or tested here were then run with
`cargo mutants --re` (63 mutants: 52 caught, 3 unviable, 2 timeouts, and 6 missed, the
two listed as not resolved and four of `unsatisfied_nested`, which belong to the other
part of the file), and the 16 of `check_try` and `check_pending_tries` once more on the
final tree (11 caught, 5 unviable).

- Killed by tests (21):
  - `check_block`'s guard `!self.shallow(&ty).is_never() && !ty.is_error()` as `true` and
    with `||` (both give a block its expected type whatever its tail's): a tail of an
    error type must stay one, or an operator on the block reports a second error
    (`typeck/block_tail_error_type`; rustc reports one each). The `!` half of the guard
    is #242: no test pins it, since rustc accepts what it rejects.
  - `check_stmt`'s `!self.index_watch.is_empty()` without the `!`, which stops judging the
    open indexes between statements: `never/rej_index_decided_by_earlier_statement`
    (rustc's E0308 at the assignment, the mutant's E0335 at the index).
  - `expectation_for_branches`' guard as `true`, which drops an expectation that is a
    literal's variable: `typeck/branch_expectation_literal_variable` pins the mismatch at
    the branch that does not fit (the mutant reports the `if` as a whole, "`if` and
    `else` have incompatible types").
  - `check_operand_with`'s arm `(OperandExpectation::Operator, Some(exp))` deleted: the
    mutant accepts `1 == { true }` and `1 < if c { 'a' } else { 'b' }`
    (`never/rej_compare_literal_with_block_operand`).
  - `judge_open_indexes`' `if !decided` without the `!`, which stops after the first
    round of judged indexes, and `select_judging`'s `!ops && !indexes` with `||`, which
    stops when either had nothing to judge: `never/ok_index_decided_then_needed` (a
    bound, a second index and an operation each decided by an index's element, and
    needed in the same statement; rustc accepts).
  - `check_ref_pat`'s guard `Ty::Infer(v) if kind == General` as `true`, as `false` and
    with `!=`: `typeck/ref_pattern_literal_scrutinee` (`let &x = 1;` is a mismatch, not a
    literal made a reference) and `enums/ok_reference_pattern_open_scrutinee` (an open
    scrutinee is made a reference by `&x` and by `&mut x`).
  - `check_try`'s guards `Ty::Infer(v) if kind == General` and `None if ret.is_error()`
    as `false`: `typeck/try_operator_unknown_types` (E0313 for `Mk()?`, rustc's E0282;
    and no second error for `?` in a function whose return type is `Option<u8, u8>` or
    `Result<u8>`).
  - `check_binary`'s `is_open(&l) || is_open(&r)` for shifts with `&&`: the mutant accepts
    `1u8 << x` and `x >> k` for an operand decided later as a `bool` or a `char`
    (`never/rej_shift_operand_decided_later`).
  - `check_ref_comparison_types`' `is_never_like(&left) || is_never_like(&right)` with
    `&&`: a comparison of referents with one diverging side is recorded with the
    operations on `!`, not with the open ones, so it does not hold its other operand
    open. Only the note of the E0313 a later unary operator reports tells
    (`typeck/never_referent_operand_needed`; rustc reports E0282 for the same program,
    at the `let`).
  - `check_ref_comparison_types`' `kind == VarKind::General` with `!=` (the referent that
    is still open): the mutant loses the pending comparison, so a referent decided later
    as a struct is accepted (`never/rej_compare_reference_referent_decided_later`).
  - `judge_open_operations`' `shift_out && defaults && !self.is_open(&n.rhs)` with `||`
    for its first `&&`: the mutant gives the literal on the left of a shift its default
    in every round of judging, not only at the fallback.
    `never/ok_shift_literal_decided_later` makes the literal a `u8` after the amount is
    known and other bounds were selected (rustc accepts).
  - `collect_open_operations`' `known_self` without the `!`: the mutant reports the locals
    that hold an open operation's result as ambiguities of their own
    (`typeck/ambiguity_holding_its_own_result`, one E0313 per function as rustc's E0284).
  - `check_never_operands`' `n.fallback && self.comparison_decided(..) == Some(true)` with
    `||` (in `selected_late`): `r == x` for `r: &u8` and a diverging `x` is E0306 "can't
    compare `&u8` with `!`" (rustc's E0277), not a mismatch
    (`typeck/never_operand_reference_compared`).
  - `check_never_referents`' `*referent == Ty::Error || defaulted.has_infer()` with `&&`:
    `&x == &return` with `x` of an error type or of a type nothing decides reports that
    error only (`typeck/never_referent_unknown_left`).
  - `select_trait_item`'s `by_trait && a.args.len() <= n` with `||`:
    `typeck/trait_path_too_many_arguments` (`Tr::<bool, char>::Go(S)` takes none of the
    arguments; the mutant takes `bool` and adds E0341 to the resolver's E0222, where
    rustc reports E0107 alone).
  - `structurally_resolve`'s `kind == General && self.obligation_mentions(&t)` with `||`
    (what is still an ambiguity after selecting): the element of an index just decided
    may be a literal's variable that an open operation mentions, which a unary operator
    takes as it is (`never/ok_index_element_literal_needed`; the mutant's E0313).
- Dead code removed (12):
  - `check_pending_tries` (seven: the two `||` of the `references_error` test, the guard
    `!from.has_infer() && !to.has_infer()` as `true` and with `||`, the arm `None if from
    != to` as `true`, as `false` and with `==`). The arm reported E0351 for a `?` in a
    program without `From`, and there is none: only the prelude's `Result` is a
    `CoreItem::Result`, and `resolve_program` takes `From` from the same prelude (it is
    an `expect` now). The two tests skipped a `?` whose types hold an error type or one
    still unknown. Such a type is reported by the end of the body's check (decision 94),
    and nothing after type checking runs for a body with errors, so whether a conversion
    is recorded for that `?` cannot be seen: `BodyTypes::try_conversions` says so, being
    the one table of types that is not scrubbed. `check_try` now queues a `?` only where
    it adds the `From` obligation, and `PendingTry` lost the three fields the report
    used.
  - `check_binary`'s `self.infer.kind(v) == VarKind::General` with `!=`: the branch queued
    a comparison whose left type is an open variable, which returned as an open
    operation some lines before; a literal's variable is comparable. The branch is gone.
  - `select_judging`'s second `&&` and `check_known_prints -> bool` as `false`: checking a
    printed value reports, it decides nothing, so "a print was checked" was no reason for
    another round of selection. `check_known_prints` returns nothing now. Its mutant
    `with ()` is caught by `typeck/print_argument_decided_later`, which pins that the
    check runs where the bounds are selected.
  - `select_trait_item`'s `path.segments.len() > 1` (`>` as `>=`, and one `&&`): the
    resolver gives a trait as `Self` only for `Trait::Name`, a path of two segments.
- Equivalent, excluded in `.cargo/mutants.toml` (3):
  - `judge_open_indexes`' `waiting.len() < moved.len()` as `==`, `>` and `<=`: which of two
    watch lists is appended to the other when two variables are joined. Either way the
    entry holds both lists' slots, and the order is never read: the woken slots are
    sorted before they are judged.
- Not resolved (2), each a place where the mutant agrees with rustc and the code does
  not, so no program with rustc's verdict fails under it:
  - `coerce_or_mismatch`'s `!index_watch.is_empty() && has_undecided(found)` with `||`
    (818:41): #241. `(v = w, v = k);` after `let x = a[v];` is rustc's E0308 at `k` and
    the mutant's; the code reports E0335 at the index.
  - `structurally_resolve`'s `kind != General || !self.obligation_mentions(&t)` with `&&`
    (4717:51): #204 (the comment of 2026-12-23). The mutant also selects the pending
    bounds for a general variable none of them mentions and for a literal's variable
    one does; rustc's `structurally_resolve_type` selects for any variable.
- The six timeouts are real hangs, not survivors cut off: `judge_open_indexes` and
  `judge_open_operations` as `true` and `select_judging`'s conditions without a `!` never
  leave `select_judging`'s loop. Two of them went with the print flag (`!prints` without
  its `!`, and `check_known_prints` as `true`).

The tests found three more differences from rustc, filed and not pinned: #242 (a block
with a diverging tail keeps type `!` under an expected type), #243 (`let w: bool = k + 2;`
reports the mismatch twice) and #244 (`&p < x` with an open `x` is not checked for
comparable referents).

With the other part of the file merged in (mainline 306d3f0), the crate's list is 2558
mutants with 39 excluded: that part's 36 and the 3 above.

## `sabiko_types`: outside `check.rs` (runs 67 and 68)

Nightly runs 67 and 68 (2026-12-22 and 2026-12-23, both on `aaea362`) are the first to
judge `sabiko_types` on all twelve shards: 2577 mutants, 2154 caught, 146 missed (145 in
run 67), 22 timeouts, 255 unviable, 93.7% against 98 (#166). This entry is about the
survivors outside `check.rs`, 67 over the two runs (65 in run 67, 66 in run 68: three
mutants of `ty_size::count` were missed in one run and caught in the other, see
`usefulness.rs` below), and about all 22 timeouts; `check.rs`' 80 survivors are the two
entries above. Programs were compared with rustc 1.99.1 before any expectation was written,
and every outcome below was checked by applying the mutant (the counts are under
"Verified" at the end).

- Killed by unit tests (41). They are in the crate's own `mod tests`, which run in a tenth
  of a second:
  - `infer.rs` (9): `nested_snapshots_keep_the_outer_log` (rolling back an inner snapshot
    keeps the outer one's undo log and bindings: `rollback_to`'s `==` as `!=`, `var_mut`'s
    `>` as `>=`, `var_count` as 1), `roots_are_compressed` (`root`'s `!=` as `==`),
    `undecided_variables_at_any_depth` (`has_undecided` under a reference, an array, a
    slice and a tuple), `error_fallback_leaves_literal_variables` (`fall_back_to_error`
    emptied and its `==` as `!=`) and `bind_error_reaches_generic_arguments`
    (`bind_error`'s `Adt` arm).
  - `traits.rs` (19): `type_nodes_count_every_constructor` and
    `elaboration_stops_at_its_bound` (the ten mutants of `ty_nodes` and the two of the
    node count in `elaborate_uncached`, which now takes its bound as a parameter so that a
    test can reach it: four traits whose supertraits hold a tuple, an array and a struct
    instance, cut at each count from 1 to 16); `proved_without_an_impl_block`
    (`proved_without_impl` as `true` and its first `||` as `&&`: an error type, a bound
    in scope with its supertraits, the built-in `Copy`); `heads_and_headers`, extended
    (`heads_differ`'s arms for two references and two slices; `occurs`' arm for
    references, arrays and slices; `unify`'s `p == q` guard as `false`; its array arm's
    `&&` as `||`).
  - `usefulness.rs` (8): `type_sizes_up_to_a_limit` (`ty_size::count` emptied, its `-=`
    as `/=` and its three arms: the two runs disagreed on three of these, which only the
    time limit of `inhabitedness_scaling`'s `exponentially_many_instances_are_bounded`
    caught before, so the runner's speed decided),
    `large_instances_are_not_decided` (an instance of exactly `MAX_INSTANCE_SIZE` nodes
    is decided and one node more is not, also behind an array: the limit passed to
    `ty_size` as `MAX_INSTANCE_SIZE * 1`) and
    `instances_decided_through_a_cut_off_are_decided_again` (`empty_variants` counts an
    instance taken from an earlier cut-off as a cut-off of its own; as `*=` and `-=`
    the instance asking was remembered as decided in full, and stayed empty where it
    is not).
  - `lib.rs` (5), the type checker's postcondition. `check_no_unreported_errors`
    (decision 94) turns an error type left without an error into E0900, and nothing
    tested that it would: a compiler without the check passed every test.
    `unreported_error_types_are_internal_errors` (`lib.rs`) and
    `unreported_errors_in_traits_and_impl_blocks` (`collect.rs`, whose fields the test
    doctors) put error types into the results of a correct program by hand (a local, an
    expression, a constant's value, an enum's explicit discriminant; a trait's default
    and supertrait argument, a block's type, trait argument and bound argument, a block
    left out) and expect one internal error per item, naming the smallest such type:
    `check_no_unreported_errors` and `check_trait_items_lowered` emptied,
    `unreported_error_type` as `None`, the `Enum` arm deleted.
    `deferred_body_with_an_error_reports_it_once` kills `check_deferred_body`'s `==` as
    `!=` (a deferred body that reported an error is not held to the postcondition).
- Killed by differential programs, `tests/differential/traits/` (10 mutants; 16 programs
  with the two for the dead code below, rustc's verdicts first):
  - Coherence's negative reasoning (9). `knowable` (as `true`, its first `||` as `&&`, its
    `!` deleted, its `&&` as `||`), `check_overlap`'s `concrete` with its `!` deleted (a
    concrete bound weighed by the headers that unify with it, one with variables by the
    solver), `could_hold` as `false`, its `Copy` arm deleted and its `||` as `&&`, and
    `could_have_impl` as `false`. rustc accepts
    `ok_overlap_excluded_by_nested_bound` (`S: Mid` could only hold through a blanket
    block whose own bound fails), `ok_overlap_excluded_by_bound_on_own_trait` and
    `ok_overlap_excluded_derived_clone_is_not_copy`, and reports E0119 (Sabiko's E0215)
    for `rej_overlap_at_an_instance_with_a_block`,
    `rej_overlap_bound_no_type_satisfies_yet`, `rej_overlap_bound_on_core_trait`,
    `rej_overlap_bound_with_open_argument`, `rej_overlap_derived_clone` and
    `rej_overlap_own_clone_block`.
  - Header unification, beside the unit test above: `ok_overlap_excluded_by_occurs_check`,
    `rej_overlap_same_parameter_twice`, `ok_overlap_excluded_by_array_length` and
    `rej_overlap_array_length_and_element`.
  - `bound_args` as an empty iterator (1): `ok_array_lengths_in_bounds` writes array lengths
    in the trait arguments of bounds (a function's and an `impl` block's, inline and in a
    `where` clause); without their evaluation the program does not type-check.
- Killed by UI tests, `tests/ui/typeck/` (6):
  - `conflicting_impls_reported_per_block`: `check_overlap`'s `if !swapped { break; }`
    with the `!` deleted. Three blocks of one trait reference are two errors, the third
    reported against the first only, and two blocks that each overlap the prelude's
    `impl<T> From<T> for T` are one error each (rustc's E0119, four of them).
  - `impl_stricter_bound_other_trait_or_arguments`: `check_impl_types` looks for a
    method's bound among those the trait method's imply, `*t == pred.trait_ && *a ==
    pred.args`; as `||` it accepted a bound on another trait without arguments and the
    same trait at other arguments (rustc's E0276, four of them).
  - `half_open_range_minimum_unsigned_float`: `..0` on `u8`, `usize`, `u128`, through a
    reference and by a constant, and `..f64::NEG_INFINITY` (`is_type_min`'s `Uint` and
    `Float` arms; rustc's E0579 for all seven).
  - `float_half_open_range_reachability`: `Exhaustive::value` makes a float range of a
    pattern with a float bound on either side; with `||` as `&&` a half-open one was
    opaque, and the arms it covers were not reported as unreachable (rustc warns on the
    same five).
  - `pattern_fields_of_unresolved_instance`: `field_defs`' substituted field type deleted,
    which the 2026-11-10 list called equivalent ("a wild sub-pattern's type is only
    checked for errors"). That check is observable: `W { B: true, .. }` on a `W<Missing>`
    was reported as non-exhaustive (E0328) on top of the unresolved name, where rustc
    reports the name only. (cargo-mutants 27.1 applies neither `exclude_re` nor `--re` to struct-field
    deletions, so this one could not have been excluded anyway.)
- Killed by `sabiko_mir`'s `tests/symbols.rs` (2): `Ty::symbol` as `""` and `"xyzzy"`. The
  qualified names of prelude types in generated code (`core::Option<i32>`, decision 90)
  were only checked by `sabiko_codegen`'s and `sabikoc`'s suites, which are not among this
  crate's test packages; the test compares `Ty::symbol` and `mono::instance_symbol` with
  `Ty::display` and `instance_name` on four parameter types and one instance, and shows a
  program's own `Option` keeping its plain name.
- A bug found, fixed here (1): `check_constrained`'s `self_ty.is_error() ||
  trait_args.iter().any(Ty::is_error)` as `&&`. Both operands were always false there (a
  block whose type or trait argument is an error at the top is left out before), so the
  test was dead, and what it meant to prevent happened: `impl<T> Tr for W<Missing<T>>`
  reported the unresolved `Missing` and then E0352, "the type parameter `T` is not
  constrained", where rustc reports E0425 only. It now asks the header as written
  (`may_hold`): a parameter missing from the lowered header is not reported where the
  written one names it or a type that did not resolve.
  `ui/typeck/unconstrained_parameter_in_unresolved_type` has three such headers and one
  resolved header that still gets E0352. The lowered header cannot answer, as review of
  the first fix (`references_error`) showed: an array whose length fails to evaluate is
  the error type too, and rustc reports E0207 beside the length's error (`impl<T> Tr for
  W<[i32; Missing]>`), unless the parameter is the array's element (`W<[T; Missing]>`).
  `ui/typeck/unconstrained_parameter_beside_failed_array_length` pins each case by line
  (rustc 1.99.1 reports E0207 on the same lines), and three differential programs pin
  the two compilers' codes (`traits/rej_unconstrained_parameter_beside_failed_length`,
  `rej_parameter_in_element_of_failed_length`,
  `rej_unconstrained_parameter_beside_unresolved_type`). The eight mutants cargo-mutants
  lists in `check_constrained` and `may_hold`, `trait_decls` as an empty map, and seven
  more by hand (`|=` as `^=`, an arm of `may_hold` answering `false`, the defaults or
  the surplus arguments read differently, the block kept) all fail the UI suite. Left as it was on mainline: a block whose type
  or trait argument is itself such an array is left out before the check (#269).
- Dead code removed (5):
  - `could_hold`'s arms for `str`, slices and `&mut` (never `Copy`/`Clone`), for tuples
    and for arrays (3). `check_overlap` uses the answer only where `knowable` holds, and a
    `Copy` or `Clone` bound is knowable only on a struct or enum of the file: for every
    other type the three arms decided nothing. They also read as if coherence relied on
    them, which it must not: rustc reports `impl<T: Copy> Tr for T` against `impl<U> Tr
    for (U, W<U>)` or `for [W<U>; 2]` as overlapping whatever `W` is
    (`rej_overlap_copy_bound_tuple_of_struct`, `rej_overlap_copy_bound_array_of_struct`).
    Every type but a struct or enum now answers "could hold".
  - `heads_differ`'s arm for a structural type against any other: the fall-through `a !=
    b` gives the same `true`, as two different constructors are never equal.
  - `trait_refs`' `Trait` arm, and with it the trait references it collected for `impl`
    headers: the function's one reader looks up the bounds of functions and `impl` blocks
    by node, and a bound on a trait's parameter or in a trait's `where` clause is E0107 in
    the parser. The function is `bound_refs` now and collects only what is read.
- Equivalent, excluded in `.cargo/mutants.toml` (2):
  - `check_supertrait_cycles`' `sizes[&c] > 1` as `>= 1`: every component of the supertrait
    graph has at least one trait, so the mutant takes each for cyclic. For a component
    without a cycle `first_cycle` then walks one trait, finds no way back and reports
    nothing, and the supertraits dropped afterwards are those inside the component, of
    which it has none.
  - `signature_lens`' `index == resolve.prelude_start()` as `!=`: the mutant moves the
    point from which array lengths are checked with the prelude's traits in scope
    (decision 100) to the prelude's last item. No type of the program is behind it, and
    the lengths the prelude writes before it are literals (`[T; 1]` to `[T; 5]` in
    `library/core/convert.sabi`), which call no trait method. A prelude that writes a
    length through a trait constant makes the mutant observable; remove the exclusion
    then.

The 22 timeouts are real: each mutant makes one test run without end, or for hundreds of
times its normal time, and none is a slow suite cut short. Each was applied from
cargo-mutants' own diff (`--list --diff --json`) and the three packages' test binaries run
one after another on one thread, each with ten times its unmutated time and at least 120
seconds (267 s for `no_panic`, the slowest binary at 27 s; the others take 12 s or less).
All 22 stopped in one test, after the binaries before it had passed:

- The selection loop never returns (6, `check.rs`): `select_judging` repeats until its
  three steps report no progress. Each `!` of `!ops && !indexes && !prints` deleted, and
  `judge_open_operations`, `judge_open_indexes` and `check_known_prints` as `true`, leave
  no exit once nothing changes, in every body. First reached in `bound_chains`'
  `a_chain_as_deep_as_the_limit_is_an_overflow_per_item` (the binary takes 6 s). The
  entry above reads them the same way, and has since removed the print flag, and with
  it two of the six.
- A worklist index that stays at 0 (4): `next += 1` as `*= 1` in `trait_closure` and
  `elaborate_uncached` (the same test; the second also in the crate's unit tests, where a
  run with only those timed out at 150 s against 0.1 s), in
  `strongly_connected_components` (`bound_chains`' `supertrait_chains_keep_loans`: the
  first successor is visited again and again) and in `on_cycles`, the walk over the open
  indexes of a body that feed one another (`differential`, 3.6 s unmutated).
- `structs_needing_drop`'s fixpoint, `set.len() == before` as `!=`: it returns after a
  round that added something and repeats a round that added nothing. With the prelude the
  first round adds `Option`, so a compilation returns after one round and the driver's
  tests pass as far as they ran; a program without the prelude spins, in the crate's unit
  tests (0.1 s unmutated).
- `InferCtxt::changes_len` as 0: the readers of the inference table's change log never
  move their cursor, so `wake_changed` wakes the same obligations on the same logged
  changes in every round. `run/generics/slices_of_type_parameters` and
  `run/traits/clone_copy_selection_terminates` spin in `select_obligations` at a constant
  10 MB (`no_panic`'s `unmodified_corpus_never_panics`; the 1761 files of the corpus
  compile in 13 s unmutated, none in more than 2 s, and with the mutant all but these two
  still do).
- `InferCtxt::unify`'s `ra.0 <= rb.0` as `>`, which makes the younger variable the root:
  an `impl` block's fresh parameter then replaces the root an obligation waits on, the
  join wakes the obligation, and its next selection makes fresh parameters again.
  `run/traits/clone_copy_selection_terminates` grows by 7 MB a second in
  `impl_candidate_list` (1.65 GB after 229 s, a quarter of the 8 GiB cap).
- The supertrait cycle check (8, `check_supertrait_cycles`): the function emptied, its
  `Trait` and `Res::Def` arms deleted (no graph, no edges), `sizes[&c] > 1 ||
  succ[root].contains(&root)` as `&&` (a self-loop is no cycle), `!cyclic ||
  !reported.insert(c)` with the first `!` deleted or as `&&` (the cycle is skipped, or
  reported without being recorded), and the `!` and the `!=` of the loop that drops a
  cycle's supertraits. Each leaves `trait A<T>: A<(T,)>` of
  `ui/typeck/supertrait_cycle.sabi` in the graph. Elaborating `X: A<i32>` then runs to
  `ELABORATION_BOUND`, about 2900 references with arguments nested as deep (535 MB), and
  `env_candidates` unifies the method call's goal with each of them: the file did not
  finish in 229 s, at constant memory, against 30 ms (checked for the emptied function
  and for the `!=`; the other six stop in the same test with the same six tests of the
  binary finished). The bound makes elaboration end, as its comment says, but a program
  that reaches it through a cycle is still as good as hung.
- `needs_drop`'s `Tuple` arm deleted: `structs_needing_drop` asks `needs_drop` for every
  field, and an instance of a generic type asks for its fields in turn, without a memo.
  In `inhabitedness_scaling`'s `enum Ek<T> { A(Ek+1<(T, T)>), B(Ek+1<(T, i32)>) }` the
  first path ends in a tuple of `T`, which needs drop; without the arm every tuple
  answers "no" and all 2^16 paths are walked, each substituting types of up to 2^16
  nodes (constant 30 MB, not finished after 120 s against 1.3 s for the binary).

So the 150-second limit is not what catches them: twelve are loops without an exit at
constant memory, one grows without end, and nine are walks that a seen-set, a memo or a
dropped edge bounds in the unmutated compiler. Six mutants of the same functions that the
study ran alongside (same description, other columns) fail a test in seconds.

Verified, on the tree of this entry. The mutants of `infer.rs`, `usefulness.rs` and
`traits.rs` with a survivor's description (46, `could_hold` and `could_have_impl` apart),
with `cargo mutants --in-place --test-package sabiko_types`: 41 caught by the unit tests,
1 timeout (`elaborate_uncached`'s index, above), and 4 that the unit tests miss and the
driver's tests catch (three `&&` of `unify` and one count of `empty_variants`, none of
them a survivor of the nightly; cargo-mutants also ran the crate's 16 struct-field
deletions, as it does whatever `--re` says, which the crate's own tests do not reach).
Every mutant of `ty_size` the same way: 11 of 11 caught. `lib.rs`' six with the three test
packages: 6 caught. The other 33 (`collect.rs`, `patterns.rs`, `ty.rs`, `could_hold`,
`could_have_impl`, and the four above) applied one at a time from cargo-mutants' diffs,
the test binaries run until one fails: 33 caught, by `ui` (18), `differential` (12),
`symbols` (2) and `inhabitedness_scaling` (1). With mainline 5be5585 merged in (the two
`check.rs` parts above), all of these were applied once more, 89 mutants with the unit
tests run first: 88 caught (60 by the unit tests, 13 by `ui`, 13 by `differential`, 2 by
`symbols`, 1 by `inhabitedness_scaling`) and the one hang. The crate's list is then 2510
mutants with 41 excluded: their 39 and the 2 above. The crate as a whole is left to the nightly: twelve shards are about twenty
runner-hours. Of run 68's 146 survivors 66 are gone here (59 killed, 5 removed, 2
excluded), and of `check.rs`' 80 the entries above leave two (#241, #204), so the next
nightly should find the crate above its minimum. The threshold stays at 98.

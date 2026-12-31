# Mutation log, November 2026: Phase 6

Part of [TESTING.md](../TESTING.md). How the runs work: [mutation testing](mutation-testing.md).
The logs are one record split by date, so "above" can mean an earlier log.

## Nightly run 25 (2026-11-10)

Nightly run 25 (2026-11-10, Actions run 42748849253, on `a473080`, after the traits work
of #121–#123) is the first measurement of `sabiko_types` since the traits landed (#125). The
crate has 1786 mutants; four shards no longer fit in 150 minutes, so it now runs as eight.
Shard 0 lost its runner ("received a shutdown signal") about two hours in, as in run 24.
The 62 mutants it had not finished were run locally with the same suites and a 10 GB
address-space cap. None failed an allocation, timed out or took more than 54 seconds, so
no single mutant explains the lost runner and nothing is excluded for it. Shards 1–3
measured 1113 caught, 97 missed and 5 timeouts of 1215 viable: 92.0%. Most of the
survivors were in the trait code, whose run-time programs only `sabikoc`'s suites build,
and `sabikoc` is not among this crate's test packages. So `sabiko_driver`'s `run_corpus`
test now compiles every run-time program (`tests/differential/run`, `tests/run-pass`) to
IL in process, in about 4 seconds. That and new fixtures kill 56 of the 97, each checked by
applying the mutant by hand, then confirmed by re-running all 97 with `cargo mutants --re`:

- `ui/typeck/trait_impl_shapes`: overlap and selection over arrays, structs and a
  repeated parameter (`unify`'s and `match_ty`'s arms and operators, `walk`), a blanket
  block after a specific one (`unify`'s right-hand parameter), and types holding an error
  that implement everything (`has_error`'s tuple and struct arms).
- `differential/traits/ok_selection_rounds`: selection that needs a second round
  (`known_nodes` as 0 or 1 and its compound arms, `select_obligations`).
  `ok_selection_by_shape`: one block chosen by a literal's shape (`could_be`), and
  `clone` through `&mut [_; 2]` (`may_be_copy_like`'s `&mut` arm).
- `differential/run/traits/shared_item_names` and the MIR fixture `trait_item_paths`:
  items of two traits with the same names (`select_trait_item`, `may_implement`'s `> 0`,
  `select_trait_member`'s `chosen != def`), and trait constants as range bounds;
  `differential/run/traits/member_kinds_of_one_name` has the names as a function in one
  trait and a constant in the other, so every reader of `BodyTypes::path_res` sees a
  choice of the other kind than the resolver's;
  `differential/run/traits/member_generic_args` and `ui/typeck/trait_member_generic_args`
  write generic arguments after such a name, which the type checker judges against the
  chosen member (`check_member_generic_args`, the resolver's `is_member_through_type`),
  and one path through the trait, which the resolver still judges. With `PatValues::value`'s `is_assoc_const` guard as `false`, that
  function lost its body with no diagnostic.
- `ui/typeck/turbofish_and_unknown_methods`: a turbofish on a variant, an associated
  function and a method (`check_call`'s path arm, `instantiate`'s segment filter,
  `check_method_call`), and `unknown_method`'s wording for enums and type parameters.
- `ui/typeck/trait_impl_recovery`: impl bounds on the trait's parameter or another
  (`check_impl_types`), an associated constant of an unknown type (`check_impl_const`),
  and a wrong-arity instance passed on (`adt_type`'s guard; field access cannot tell,
  since `field_ty` re-checks the arity).
- `[Self; 2]` in `ui/typeck/trait_self_sized` (`holds_by_value`), the MIR fixture
  `drop_generic_instances` (`structs_needing_drop`'s probe), a parameter used only inside
  an array or tuple field (`Ty::mentions`), and an `infer.rs` unit test of the occurs
  check inside instances (`occurs`, `is_cyclic`). `ItemTypes::impl_def` had no callers
  and is gone.

That leaves 41 of 1215 (96.6%): the 21 equivalent or older survivors listed above for
run 23, 16 new equivalent mutants, and 4 not yet killed. Equivalent:

- No trait `impl` block is for a type holding a reference or for an unsized type: such a
  block is E0107 and `check_impl_type` does not register it. So `unify`'s, `match_ty`'s and
  `could_be`'s `Ref` and `Slice` arms were dead, and their mutants (`unify`'s `Ref` arm
  deleted, and its `&&` as `||`, its `Slice` arm deleted, the `Ref` `&&` as `||` of the
  other two) equivalent. The arms are removed, with a note that they come back with such
  blocks.
- The patterns that `unify` and `walk` see hold only the two blocks' own parameters, all
  in `vars`, and the substitution holds only those. So `unify`'s two `vars.contains`
  guards (left-hand `p`, right-hand `q`) and `walk`'s guard as `true` change nothing.
- `may_be_copy_like`'s `Infer` and `Array` arms deleted: the fall-through asks
  `implements`, which answers "ambiguous" for any type with inference variables, the
  same `true`.
- `adt_args`' `*d == adt && args.len() == generics.len()` as `||`: when `Self` names a
  struct or enum in its trait block, both operands always hold.
- `builtin_impl`'s `depth + 1` as `depth * 1`: the built-in `Copy`/`Clone` recursion
  follows a finite type and ends anyway; only bounds on blocks can recurse without end.
- `Ty::is_copy` as `false` and its `!` deleted: it is only the fallback for when no `Copy`
  language item exists, and the resolver always defines one (decision 86). `Ty::subst`'s
  `||` as `&&` only skips a fast path.
- `PatValues::value`'s `is_assoc_const` guard as `true`: a plain constant evaluated
  through `trait_const` gives the same value (the IL is identical). `field_defs`'
  substituted field type deleted: exhaustiveness takes column types from the place being
  matched, and a wild sub-pattern's type is only checked for errors.

Not killed, and not shown equivalent: `known_nodes`' three `+` as `*` (a variable bound to
a blanket block's compound of fresh variables, `(?f, ?f)`, would not count as progress,
but no program found needs the extra round), and `implements_at`'s `depth > DEPTH_LIMIT`
as `==` (a bound chain 64 levels deep). With about 1620 viable mutants and 37 equivalent
ones, 98% was out of reach for `sabiko_types` whatever the tests.

So the equivalent `sabiko_types` mutants are now excluded in `.cargo/mutants.toml`
instead of counted (#125); the threshold stays at 98. Five of the 37 are gone with the
dead `Ref`/`Slice` arms above. One more appeared: `unify`'s right-hand guard as `true`,
whose run-25 result was in the lost shard 0. 32 are excluded. Each pattern names the
file and the mutation, not the line, so it survives edits elsewhere. Where an equivalent
mutant read exactly like a killable one, the code tells them apart: `unify`'s
right-hand binding is `q`, the tuple-struct arm of `check_pat_in_mode` binds `ctor`, and
`binary`'s `(max << 1) | 1` and `cast`'s float guard are matched by column, unique in
those functions. `cargo mutants --list -p sabiko_types` with and without the patterns
differs in exactly those 32; check that again when changing them. A pattern that stops
matching only brings its mutant back as a survivor. `field_defs`' "delete field ty"
stays counted: cargo-mutants 27.1 does not apply `exclude_re` to struct-field deletions.
Shard 0's other survivors are unknown until a nightly scores all eight shards.

## Nightly run 26 (2026-11-11)

Nightly run 26 (2026-11-11, on `85820ab`, the first with all eight `sabiko_types` shards)
failed on `sabiko_codegen`: 735 mutants, 675 caught, 42 missed, 8 timeouts, 10 unviable,
683 of 725 (94.2%) against 95 (#142). `sabiko_types` passed at 98.9% (1555 caught + 5
timeouts of 1577) with 17 survivors, 12 of them not triaged (#125). Both lists were
re-checked on `e1d4df3`, seven PRs later. cargo-mutants runs each mutant against the
crate's test packages in about five minutes, so the survivors were first sorted by the
IL they produce: each mutant applied in turn, the IL and diagnostics of every `.sabi`
under `tests/`, `examples/`, `benchmarks/` and the MIR and IL fixtures (debug and release)
and of 600 generated programs (seeds 0 to 299, default and borrow-clean knobs) compared
with the unmutated compiler's. Then `cargo mutants --re` confirmed the outcome of every
mutant named below (the counts are under "Verified" at the end).

`sabiko_codegen`, the 42:

- `load`'s `place.has_index() && !ty.is_uninhabited()` as `||` is caught on `e1d4df3`:
  `run/enums/unit_and_unit_ref_payloads` (#148) loads a `()` local.
- Killed by tests (17). `type_token`'s 14 arms (12 survived: `int32` and `native uint`
  were in the unit test): a primitive's type operand written as a keyword is a `TypeSpec`,
  which ILVerify rejects from .NET 11 on but the nightly's .NET 10 accepts; the unit test
  `type_tokens` now covers every primitive. `entry_point_or_error`'s two `&&` as `||`,
  looking for a generic `Main` when there is no `Main`: an item named `Main` that is not a
  free function, or a free function of another name, was taken for one (`sabiko_driver`'s
  `entry_point` test; E0501 without `Main` has no span, so no UI test can annotate it).
  `print_overload`'s `is_str(inner)` guard as `true` would print a `&i32` through the
  `&str` overload: the type checker admits no such call, so a unit test pins the
  defence (`print_overloads`). `stackable_locals`' count of sub-slice bounds as `*=`: a
  local read once as a whole and once as a bound was taken from the stack by the whole
  read and then `dup`ed for the bound (IL fixture `edge_shapes`, `BoundAndUse`; the
  program behaves the same). `cil_type`'s `&!` guard as `false`, which run 20 called
  defensive: a generic type instantiated at `&!` has a field of that type
  (`Opt::Yes(&Panic("x"))` in a branch not taken, which rustc accepts), and E0500 names
  the `&!` field rather than `!` (`ui/codegen/ref_never_payload`; the instance itself is
  #158, whose prelude form `Some(&Panic("x"))` reports inside `library/core`). Since
  #158 (decision 103) the guard covers every reference without a value and lays the field
  out as a `Unit`; `differential/run/generics/never_reference_arguments` and the IL
  fixture `never_instances` reach it, and the UI test is gone.
- Dead code removed (9). `assign`'s `src.has_index()` guard (loading a place without a
  value checks its indices, if any, and does nothing else); `typed_int_const`'s
  `p.is_integer()` guard and `Char | Bool` arm (the validator admits `Int` and `Uint`
  constants of integer types only; one of another type is now an internal error, E0900,
  as `constant`'s other impossible cases are); `unary`'s `ConstValue::Uint` arm (`-` on an unsigned
  type is E0307) and with it `negation_fits`' `is_signed_int` guard (only a signed
  constant is an `Int`; the folding arm now matches `Int` constants only); `binary`'s
  second `is_unit_like` and `is_str_ref` tests (the operands of a comparison have the
  same type up to a reference's mutability, which neither test looks at, and only
  comparisons take `()` or `&str`); `block`'s `Return` arm in `term_returns` (no block
  that ends in `return` assigns anything: MIR building gives the return its own block and
  simplification only retargets jumps).
  `assign_slots`' `fake[i] && !written[i]` as `||` gave a local nothing writes no IL
  local; that is right for every such local, not only a fake borrow's temporary (nothing
  reads it: the borrow checker rejects a read of an uninitialised place), so it is now
  the rule, and `edge_shapes`' `Unreached` shows the local and its type's declaration
  gone.
- Equivalent, excluded in `.cargo/mutants.toml` (15 of the 42; 14 mutants under 12
  patterns now that two counts are one). They guard MIR shapes the builder does not
  produce, and keep code generation right if it ever does:
  - `stackable_locals` counts uses that make a local unfit to stay on the stack. A
    local's value stays there only when its single whole read comes right after its
    definition; otherwise the placeholder of its definition becomes a `stloc` where it
    stands and the IL is the same. Its `in_place` `&&` as `||` counts a projection write
    or a struct literal as a definition: a projection write needs an earlier whole
    definition (rustc rejects partial initialisation), so the count is 2 either way, and
    a literal is built in its local by `aggregate`, which never leaves it on the stack.
    A call writing a projection (`+=` as `*=` or `-=`): MIR building writes every call
    into a whole local, and copy forwarding rewrites only operands. A dropped place (the
    `Drop` arm, `+=` as `*=`): a local read right after its definition is moved there on
    every path, so drop elaboration never drops it. Index locals (`+=` as `*=`): MIR
    building copies every index into a fresh temporary that nothing else reads
    (`as_temp`), and copy forwarding never forwards one. A cleanup's places and flags (two
    counts before, one now, `+=` as `*=`): a cleanup reads them when a call in its
    protected region panics, and a local's definition and its single whole read are never
    on two sides of a region's boundary with the value on the stack in between: a value
    is carried into the next block only within one region (`block`'s `carry`), and
    `directive` asserts that none waits at a boundary. A drop flag has two definitions
    (cleared on entry, set where its place is initialised). The flag copies that drop
    elaboration saves before an assignment (`save_old_value`) have one, and the cleanup
    of the old value's open drop reads them, but that cleanup's region opens after the
    copy's block, and the copy's whole read, the `switchInt` before dropping the flagged
    part, comes after the earlier parts' drops inside it, so the copy is always stored
    first. `run/drops/panic_in_reassigned_open_drop` runs that shape (a partly moved tuple
    reassigned while its first part's drop panics); its IL is the same under the mutant.
  - `stackable_def`'s `local == RETURN && self.def_returns` as `||`, and `block`'s
    `term_returns && ...` as `||`: they only let the return place stay on the stack where
    the return reads it next; the return place is assigned only in blocks that jump to the
    return's own block, and a pending value nobody takes is stored where it was defined.
  - `terminator`'s `stack_width(p) == Wide` guard as `false` and `p.is_integer()` guard as
    `true`, `ldloc`'s `at + 1 == pending.len()` as `at * 1`, and `aggregate`'s and
    `variant_aggregate`'s `!reads_dest` as `true`: argued under run 20 above. For the last
    two, `tests/differential/run/structs/assign_from_self` now runs the shapes that would
    read a destination while writing it (`p = P { X: p.Y, Y: p.X }`, `e = E::B(match e {
    .. }, Code(&e))`, `a[i] = a[j]`, a struct literal into an array element, tuples and
    arrays built from themselves), so a MIR change that made the guard live would be
    tested at run time.

A mutant's name holds only its file, line, column, mutation and function, so the
patterns name the file, the mutation and the function, with a column where two mutations
of one function read alike (`stackable_locals`' counts, `block`'s `&&`, `ldloc`'s `+`).
`cargo mutants --list -p sabiko_codegen` with and without `--no-config` differs in exactly
those 14 and the 3 older patterns' (17 of 737 on this branch). A column can come to match
another mutation after an edit: whenever one of those functions changes, list the excluded
set again. `scripts/mutants.sh` prints it at the start of every crate's run, so two
nightlies' lists can be compared.

`sabiko_types`, the 12 untriaged survivors of run 26:

- Gone with the code: `has_error`'s `Ref | Array | Slice` arm (#148 replaced the function).
- Killed by tests (8). `resolve_generic_args`' `i == 0` as `!=` (a trait method's own
  parameter inferred as `str` or `[i32]`: `ui/typeck/unsized_inferred_method_argument`);
  `holds_by_value`'s `Adt` arm (`W<Self>` in a provided method's parameter, return type
  and local: `ui/typeck/trait_self_sized_in_types`); `bind_error`'s `Adt` arm (an unknown
  argument inside `Opt<_>` and `W<Opt<_>>` reported once, not again for each binding that
  shares it: `ui/typeck/annotations_needed_inside_types`); `eval_path_const`'s second `!`
  (a trait constant naming a constant whose type does not resolve reported "referenced
  constant has errors" again: `ui/typeck/const_error_through_trait_const`);
  `check_assoc_const`'s `== Some(DefKind::Impl)` as `!=` (`Self::K` in `impl Tr for
  W<i32>` named `W<T>`'s constant, a generic one:
  `run/traits/impl_const_names_self`); `may_be_copy_like`'s `Tuple` arm (a blanket
  trait's method named `clone` on `(&mut i32, {integer})` became ambiguous with `Clone`:
  `run/traits/blanket_method_named_clone`); `Ty::map_params`' `Slice` arm (no program
  substituted a parameter inside a slice: `run/generics/slices_of_type_parameters`); and
  `Ty::is_copy` as `true`, the fallback for a program without a `Copy` item, which no
  program is: the unit test `copy_without_items` pins its rules and kills its other two
  mutants (`false`, `!` deleted), so their exclusions are gone. The `clone` program also
  kills `may_be_copy_like`'s `Array` arm deleted, which run 25's list called equivalent
  and excluded: an array of a tuple holding a `&mut` is not `Clone` whatever its integer
  type, while the fall-through answers "ambiguous". The exclusion is removed.
- Equivalent, excluded: `PatCx::generics` replaced with `vec![]`, which is its body.
- Not killed: `implements_at`'s `depth + 1` as `depth * 1` and `depth > DEPTH_LIMIT` as
  `>=`. Past the limit the solver answers "yes", so a bound 65 levels deep that does not
  hold is accepted where rustc reports E0277 (#155); with the depth stuck at 0 the mutant
  answers correctly. A test reaching the limit would pin the wrong answer, so these wait
  for #155, with `>` as `==`, `known_nodes`' three `+` as `*` and `field_defs`' field
  deletion from run 25. #154 fixed #155 (the limit is an overflow, rustc's E0275, and the
  condition is now `depth >= DEPTH_LIMIT`): `crates/sabiko_driver/tests/bound_chains.rs`
  kills both (`depth * 1` and `>` checked by hand: its nesting and overflow tests fail).

Verified with `cargo mutants --in-place --re` on the crates' test packages: for
`sabiko_codegen`, every mutant of `type_token`, `print_overload`, `entry_point_or_error`,
`assign_slots`, `typed_int_const` and `negation_fits`, and those on the changed lines of
`stackable_locals`, `assign`, `unary` and `binary`: 60 mutants, 58 caught, 2 unviable,
none missed (`type_token` 15 caught, `print_overload` 3, `entry_point_or_error` 4,
`assign_slots` 16 and 2 unviable, `assign` 7, `stackable_locals` 4, `unary` 4, `binary` 2,
`typed_int_const` 1, `negation_fits` 2). For `sabiko_types`, the 12 above and the three
un-excluded ones: 13 caught; `implements_at`'s two missed as expected (#155), plus
`field_defs`' field deletion and the three of `structs_needing_drop` (caught) that
cargo-mutants adds whatever `--re` says. No timeouts.

Estimated scores from run 26's counts (the full crates are only measured by the next
nightly, which also tests the code the seven later PRs added): `sabiko_codegen` has 24
fewer viable mutants (9 removed, 15 excluded) and none of the other 18 survive, about 701
of 701; `sabiko_types` gains 3 viable caught mutants (the two `is_copy` ones and `Array`),
kills 8, excludes 1 and loses 1, about 1571 of 1578 (99.6%). The thresholds stay at 95
and 98. `scripts/mutants.sh --score` now lists the timed-out mutants as well as the missed
ones.

## Nightly runs 27 to 32: `sabiko_borrowck` (2026-11-12 to 2026-11-17)

Nightly runs 27 to 32 (2026-11-12 to 2026-11-17, all on `c3dd241`) scored `sabiko_borrowck`
at 92.4% against 93 from four complete shards: 486 mutants, 386 caught, 32 missed, 4
timeouts (the fixpoint hangs of `iterate_to_fixpoint` and the two `join -> true`), 64
unviable (#166). Eleven survivors came with #141, #148 and #154; the other 21 were older
and untriaged (the 2026-10-22 list above argued some of them, without excluding any).
#168 then moved `moves.rs` and `check.rs`, so the list was re-checked on `f8bfee1`: the
first eight, run again with `cargo mutants --re`, were all still missed, and every name
maps to a mutant of today's code. Programs were checked against rustc 1.99 and, for each
mutant whose effect was unclear, against a `sabikoc` built with the mutant.

- Killed by tests (17):
  - `ResultsCursor::seek_before`'s incremental guard as `false` (replaying the block from
    its entry state every time gives the same state) and `applied + i` as `*` (the
    location passed to `apply_statement`, which neither analysis reads): the dataflow test
    `cursor_applies_each_statement_once_seeking_forwards`, whose analysis records where
    it is applied, pins the documented contract (forward seeks are incremental, each
    statement at its own location).
  - `InitAnalysis::is_tracked` as `true`: a temporary is initialised throughout, also
    across its storage markers (`init_treats_temporaries_as_initialised_throughout`). No
    program could tell, since the checks read only user bindings' state.
  - `bound_region_links`' length check `||` as `&&` and `links_at`'s `depth + 1` as
    `depth * 1`: both guard internal errors (E0900) no type-checked program reaches, so
    the unit tests `bound_links_reject_generic_arguments_without_their_region_types` and
    `bound_links_follow_a_proof_up_to_the_recursion_limit` call `bound_region_links`
    directly, the second on a bound chain one block past `DEPTH_LIMIT` (the type checker
    stops there with E0275, so no body reaches it).
  - `link_pattern`'s array and slice arm deleted: `impl<T> Wrap<T> for [T; 1]` relates
    the element's reference to the trait argument's, so the mutant accepted
    `let w: [&i32; 1] = Wrap::Wrap(&x); x = 2; use w`, which rustc rejects with E0506
    (`differential/traits/err_array_impl_links_loan`, `ok_array_impl_loan_ends`). A
    soundness hole under the mutant; the compiler gets it right.
  - `Generator::rvalue`'s `*t == RegionTy::Other` as `!=` for a tuple literal: a tuple
    whose every element is a reference became `Other`, so `let t = (&a, &b); a = 3; use
    t` was accepted (rustc: E0506). No test had a tuple of references only, used after
    a conflicting write (`differential/loans/err_tuple_of_refs_only_keeps_loans`).
  - `Reporter::universal_place`'s `Ty::Tuple` arm deleted: the mutant panics (`deref of
    non-reference type Error` in `Place::ty`). A site path can dereference a tuple field
    (`[Field(0), Deref, Field(1)]` for `(*t.0).1` of `t: (&(i32, &i32), i32)`), and typing
    that `Deref` needs the field's type. The UI test
    `borrowck/loan_elision_through_tuple_fields` names such places in E0415 (rustc:
    "lifetime may not live long enough").
  - `MoveChecker::check_write`'s `kind == UseKind::Use` as `!=`, which stops a partial
    assignment's walk at the innermost base: the mutant loses an error. When both
    branches move `p` and write `p.A` again, `p.A` is initialised after the `if` while
    `p` may be moved, so `p.A.B = 1` must look past `p.A` to report `p`. Its error has
    both moves, unlike each branch's, so no earlier error covers it
    (`borrowck/partial_assign_after_moves_on_both_branches`, three errors as rustc's
    three E0382; the mutant gives two).
  - `Params::holds_ref` as `true`, and the guards of `Params::fresh` and `Params::uniform`
    on tuples and arrays as `true` (5): a tuple or array without references became a
    tuple of `Other` instead of `Other`. Every reader treats a region type without origins
    as `Other`, so no program tells; the unit test
    `types_without_references_have_no_region_structure` pins the documented shape.
  - `SigRegions::implied_bounds` as `vec![]` and its `walk` as `()` (2): no signature
    without named lifetimes needs an implied bound (`'b: 'a` inside `&'a &'b T`; the
    Phase 9 hook of the 2026-10-22 list), so the unit test
    `implied_bounds_relate_each_referent_to_its_reference` checks them on `fn F(x: &&i32,
    t: (i32, &&i32), b: B<&&i32>)`.
  - `LoanData::is_reserved_at`'s `statement_index + 1` as `- 1`: a two-phase borrow at a
    block's first statement underflows (`two_phase_reservation_at_the_start_of_a_block`).
- Fixed, with changed output (5): `Reporter::report_errors`' per-point guard and shallow
  deduplications (`is_guard`, `is_shallow`, the `guarded` and `real` sets), decision 99.
  They were older than the `accessed` set of #148 (one report per place and span, rustc's
  `access_place_error_reported`), which covers both candidate programs of #166 (`&mut m`
  in a guard over `*m`, `r == { let t = r; t }`, the UI tests
  `guard_assigns_deref_scrutinee_ref` and `loan_compare_reassign_operand`, whose `.stderr`
  stay the same). They were not dead: a call that activates several two-phase borrows
  accesses several places at one point, and the per-point sets kept only the first. `G(r,
  s)` in two nested guards over `*r` and `*s` gave E0419 for `*r` only (rustc: E0510 for
  both, `borrowck/guard_call_activates_two_borrows`); `r.Bump(o)` inside `r == { .. }`
  gave E0408 for `*o` only (rustc: E0502 for `r` and `*o`,
  `borrowck/call_activates_two_conflicting_borrows`). Both now give rustc's count, as
  does a `return` of loans of two parameters (`borrowck/return_loans_of_two_parameters`).
  Two loans of one place returned together (`(&a, &a)`) gave one error where rustc gives
  two (#174); since decision 101 they give two (`borrowck/return_loans_of_one_parameter`).
- Dead code removed (6, plus 2 redundant guards):
  - `link_pattern`'s `(pat, RegionTy::Other)` arm (2 mutants: the arm deleted, and `q ==
    p` as `!=`). It bound the parameters inside a part without references to `Other`,
    which an unbound parameter becomes anyway; every occurrence of a parameter has a region
    type of the same type, so a later one is `Other` too and relates nothing. The `!=`
    mutant was not equivalent: it bound another parameter to `Other`, so `impl<U, T>
    Make<U> for (Opt<T>, U)` lost the link between `U`'s two references and `Make::Make(&x)`
    no longer held `x`'s loan. That program is now
    `differential/traits/err_impl_header_part_without_references_links_loan`.
  - `Generator::write_dest`'s `[] | [Deref]` arm: a fast path computing the loans a write
    kills, the loans of the local, which `places_conflict` with a `Move` access gives for
    those places too.
  - `operand_uses`' `SwitchInt` arm: the uses only find the activation of a two-phase
    borrow, whose temporary is a reference, never a discriminant (a MIR-building
    invariant).
  - `places_conflict`'s `>` before the shallow access' tail (`>=` inspected an empty
    tail): the tail is now `skip`ped, which is empty when the loan's place is no longer.
  - `is_mut_ref_moved_into_call`'s `!dest.is_local() || kind != Temp` (`||` as `&&`):
    call arguments are always temporaries (a MIR-building invariant), so a destination
    some call moves is one, and `let s = r;` into a binding is
    `is_plain_let_of_mut_ref`'s, asked first. (#166's reading, a generic parameter against
    an inferred type, is the reborrow-or-move decision of #132, which the 41 programs of
    `differential/moves/reborrow/` cover.)
  - The `holds_ref` guards of `Params::fresh` and `Params::uniform` on instances (2
    survivors as `true`): `RegionTy::adt` already returns `Other` when no argument has an
    origin, so the arms run unguarded. That left `holds_ref`'s arms reached only through
    the tuple and array guards, and the full run below found three of their mutants
    missed (the `Param` arm deleted or its `!` deleted, the `Adt` arm deleted). Each lost
    a loan, a soundness hole under the mutant: `differential/loans/` now has a generic
    parameter inside a tuple parameter (`err_generic_parameter_in_tuple_keeps_loan`) and a
    tuple holding a struct instance, a tuple and an array of references
    (`err_instance_in_tuple_keeps_loan`, `err_nested_tuple_keeps_loan`,
    `err_array_in_tuple_keeps_loan`), all E0506 in rustc.
- Equivalent, excluded in `.cargo/mutants.toml` (2):
  - `Generator::universal_regions`' placeholder loan `self.loans.len() + universal.len()`
    as `*`: Polonius reads `placeholder` only in its location-insensitive pass
    (`placeholder_loan`, `known_contains`), which `Algorithm::DatafrogOpt` does not run;
    its `subset_errors` come from the origins (`placeholder_origin`). The other `+` of
    the function, the parameter's local, names the place in E0415's message and is caught.
  - `LoanData::is_reserved_at`'s `statement_index + 1` as `* 1`: it also counts the
    reservation statement itself as reserved. Only reads ask (`access_except`), and the
    reservation's own accesses are the borrow and the write of its temporary, since MIR
    building writes a two-phase borrow into a temporary of its own (a MIR-building
    invariant, like those of the `SwitchInt` arm and the call-argument check above).

`sabiko_codegen`, the survivor of runs 28 to 32: `intrinsic_call`'s guard
`p.int_bits().is_some() || *p == PrimTy::Bool` as `true` (#135). `PanicDebug<T: Debug>` is
its only caller, and `library/core/fmt.sabi` implements `Debug` for the twelve integer types,
`bool` and `()` only (`()` is handled before). The guard is now a pattern listing exactly
`Panic::FailDebug`'s overloads, rather than the comment's `debug_assert!`: `prim_type` gives
`char` and the floats a CIL type, so an unconditional match would call an overload the
runtime lacks if `Debug` ever gained them, silently in a release build. Deleting the arm
fails every `unwrap` of an `Err` in the run-time programs. When `Debug` gains `char`, floats
or `&str` (#117), add the overload and its pattern together.

Verified with `scripts/mutants.sh --shard k/2 sabiko_borrowck`, then `--score --shards 2`,
on the tree after the review round (70 minutes): 472 mutants, 397 caught, 3 missed, 4
timeouts (the four fixpoint hangs above, real hangs), 68 unviable, 99.2%. The three missed
were `holds_ref`'s arms above, which the four differential programs then killed (`--re
Params`: all 27 mutants of `Params` caught or unviable), so the crate stands at 100.0%
(400 caught and 4 timeouts of 404 viable, the 3 re-run on the final tree). Listed with and
without `--no-config`, the crate's mutants differ in exactly the 2 exclusions above and
the 15 older patterns'. (A first pass had excluded 14 mutants as equivalent; review found
two of them not equivalent, `universal_place`'s `Tuple` arm and `check_write`'s `!=`, and
seven more reachable by unit tests, so they are tests now.) The threshold stays at 93; by
the rule in `scripts/mutants.sh` (just under the score achieved) it could rise, which is
left to a decision of its own.

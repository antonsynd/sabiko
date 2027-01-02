# Phase 6: mutation scores

Part of [PLAN.md](../PLAN.md).

## After the traits work: nightly run 25 (#125)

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

## The survivors of nightly run 26 (#142)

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

## Nightly runs 27 to 32: complete results only (#165, decision 97)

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

## The `sabiko_borrowck` survivors of nightly runs 27 to 32 (#166)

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

## The nightly mutation time budget (#165, decision 108)

Update (2026-11-25), the nightly mutation time budget (#165, decision 108): nightly runs
34 to 39 still cancelled every `sabiko_types` shard at 150 minutes, the crate having grown
to 2577 mutants (about 27 runner-hours, of 20). The suites its mutants run compiled their
corpora on one thread; `no_panic`, `differential` and `run_corpus` now compile in
parallel and `differential` caches rustc's answers, so the mutant test command takes 34 s
instead of 85 s on the development machine. `sabiko_types` runs as twelve shards with a
150 s test timeout. Open until a nightly confirms it: whether every shard now finishes.
The crate's score on the partial results is 93.5% against a minimum of 98% (#166), so it
is expected to fail on its survivors once it is judged.

## `sabiko_types`: the second half of `check.rs` (#166)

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

## `sabiko_types`: the first half of `check.rs` (#166)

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
E0500; fixed with decision 135). The list is in `docs/TESTING.md`, Mutation testing.

## `sabiko_types`: outside `check.rs` (#166)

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

## The `sabiko_borrowck` survivors of nightly run 77

Update (2027-01-01), the `sabiko_borrowck` survivors of nightly run 77, which judged the crate
at 93.0% against 93 (45 missed of 647), 14 of them new with decision 134's drop liveness.
Tests kill 29 (seven new differential programs, two UI programs, additions to existing ones,
and unit tests for MIR that MIR building does not make), 13 went with code that did nothing or
only saved a little time, and 3 are equivalent and excluded. No program showed the compiler
itself to differ from rustc. The list is in the [January log](../testing/mutation-log-2027-01.md).

## Mutation shards that finish (#315, decision 139)

Status (2027-01-02): in nightly run 78 all twelve `sabiko_types` shards and two of four
`sabiko_codegen` ones were cancelled at the 150-minute limit. cargo-nextest now runs the tests
of each mutant, the ones that catch most first, and three corpus suites use every core. In
samples a `sabiko_types` mutant takes 9 seconds instead of 44, a `sabiko_codegen` one 20
instead of 47, with the same verdicts
([how](../testing/mutation-testing.md#the-order-of-the-tests-315-decision-139)). `cargo test`
gets faster too: `ui` takes 3 seconds instead of 9, codegen's `layout` 8 instead of 34.

Not done: the survivors. Of the 2091 mutants of `sabiko_types` that build and that run 78
tested, 136 were missed (93.5%, minimum 98%). The next nightly should be the first to list them all.

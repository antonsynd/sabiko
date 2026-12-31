# Phase 6: generic traits, `From`/`Into` and trait selection

Part of [PLAN.md](../PLAN.md).

## Generic traits, `From` and `Into`, and `?` (#13, #117, decision 95)

Status (2026-11-11): generic traits, `From` and `Into`, and `?` converting the error through
`From` (#117's foundation, #13's last part, decision 95). `trait Tr<T, U = Self>` with its
parameters in method signatures, associated constants, supertraits (`trait Sub<T>:
Sup<T>`) and defaults (only on a trait's parameters); bounds and `where` clauses with
arguments (`T: From<U>`, E0222 for too few or too many); `impl<..> Tr<A> for C` with several
blocks of one trait for one type at different arguments, blanket blocks (`impl<T>
Conv<T> for W<T>`), `Trait::<A>::Name` paths; method calls and `Type::Name` paths infer the
trait's arguments from the arguments and the expected type, as rustc's selection does
(one candidate block confirmed, its bounds becoming obligations; bounds in scope
preferred), else E0313 (rustc's E0283). Coherence unifies whole headers with an occurs
check and uses rustc's negative reasoning for bounds only this file could satisfy (so
`impl<T: Show> Loud for T` beside `impl Loud for S` is accepted where `S` is not `Show`, as
in rustc; it was E0215); unconstrained block parameters are E0352 (rustc's E0207); the
orphan rule for the prelude's traits is rustc's over the type and the trait's arguments
(E0214 for E0117, E0226 for E0210). The resolver records which parameter and trait a bound
names and the bound's node; the type checker lowers the arguments
(`sabiko_types::traits::Predicate`), so `sabiko_resolve` stays free of types.
Monomorphisation selects by `Self` and the arguments, and code generation names instances
`'<S as Conv<i32>>::Conv'`; the prelude's functions, generic or not, are made only where a
program reaches them. The borrow checker proves each bound of every callee at the call's
generic arguments and relates their regions as the block proving it requires
(`From::from(&x)` and `G(&x)` for `fn G<T, U: From<T>>` keep `x`'s loan;
`bound_region_links`; see the update below). `library/core/convert.sabi` holds `From<T>`, `Into<T>` (lowercase
`from`/`into`), the reflexive and `Into` blanket blocks, `T` to `Option<T>`,
`&Option<T>`/`&mut Option<T>` to `Option<&T>`/`Option<&mut T>` (prelude blocks may hold
references in their headers; a program's still may not, E0107), the 64 lossless
primitive conversions, and arrays of up to 12 `T`s to tuples and back (an array into a
tuple was E0500 until array patterns, decision 123). `e?` on a `Result` requires `To: From<E>` and lowers the early
return as `Err(From::from(e))`, a real call (the same concrete type moves as it is; see the
update below); decision
93's table (`conversion_sources`, `select_try_conversions`, E0107 for std's conversions) is
gone. Tests: `try_conversions.rs` now expects rustc's split exactly (the 77 pairs rustc
accepts are accepted, and compile to IL; the other 1329 are E0351); run-time programs
`run/traits/generic_traits`, `run/prelude/from_into` and `run/prelude/try_from_conversions`
(user error types with `Drop`, the drops on the early return); compile-time programs on
loans through `From`, `Into`, `?` and a user generic trait (`prelude/*from*`,
`*into*`, `*try_converted*`, `traits/*generic_trait_impl*`); UI tests
`resolve/generic_traits` and `typeck/generic_traits`; unit tests of the solver in
`sabiko_types::traits` (selection by arguments, defaults, elaboration, coherence with the
occurs check and negative reasoning, inference); updated MIR and IL fixtures
(`try_operator`); the generator's `GenAs<T>` (two blocks for `bool`, `GenAs::<i32>::As`
and the bounded `GenAsI32`) and `GenTryFrom`/`GenTryWiden` (`?` into a user error type and
into `i64`). Cost: the prelude's 93 blocks are type-checked and built to MIR on every
compilation (not validated: like their borrow checking, `check_core_prelude` does that
once); a hello-world goes from about 12.3 to 30.1 million instructions (3.8 to 6.8 ms best
of 200 runs, release build, development machine). Not yet: `<T as Trait>::` paths (E0107),
arrays into tuples (array patterns), bounds on a trait's
parameters, `where` clauses on traits, associated types (since done, decision 125), the operator and comparison
of 200 runs, release build, development machine). Not yet: `<T as Trait>::` paths (E0107), bounds on a trait's
parameters, `where` clauses on traits, associated types, the operator and comparison
traits themselves (#117).

## First review of #154

Update (2026-11-11), after review of #154. Fixed, each with tests checked against rustc:
- Soundness: only calls of trait members related regions, so a generic function or
  method whose bound is proved by a block relating its arguments (`fn G<T, U: From<T>>`,
  `fn H<T: Into<U>, U>`, a user `U: Same<T>`, `E2: From<E>` under `?`, a method's own
  bound, an inherent block's bound) let a loan go: `let r: &i32 = G(&x); x = 2; *r`
  compiled and read the old value. Now every call proves every bound of its callee at
  its generic arguments, regions included, as rustc's type checking of a call does
  (`bound_region_links`), through blocks' own bounds, supertraits, provided methods and
  generic callers; a bound the caller's own bound proves relates nothing, as in rustc.
  The region model of an `impl` header is one region per named lifetime; only the
  prelude writes references in headers, each of its such blocks naming one lifetime, so a
  header's references share one region; a program's header or bound that writes a
  reference is E0107 (with a message naming where it is). 24 compile-time programs in
  `differential/prelude/` and `differential/traits/` pin the verdicts.
- Selection took the first block whose header matched, then failed on its bound, so
  `impl<T: Show> Loud for T` beside `impl Loud for S` (accepted by coherence) failed
  to compile uses unless the specific block came first; and coherence used the same
  first match, so `S: Mid` through a second block was missed (an E0119 that rustc reports
  was accepted, depending on order). Selection now assembles every block whose header
  matches and winnows by their bounds (rustc's candidate winnowing), at inference too;
  coherence uses the same evaluation, treats a bare variable as possibly downstream (not
  knowable), and with variables left calls a bound failing when no block's header could
  match it. Tests: `run/traits/impl_selection_by_bounds` (both orders, `Copy`,
  `Into<i32>` and `From<i32>` blankets, generic types, tuples, `Option`), UI test
  `typeck/trait_solver_edges`, the solver's unit tests.
- An endless chain of bounds counted as satisfied; it is now E0353 (rustc's E0275), at
  uses and at the bounds themselves (rustc's well-formedness check of where-clauses).
- A trait parameter without a default after one with a default is E0114 (rustc's
  "generic parameters with a default must be trailing"); it lowered to `Error` silently,
  past decision 94's invariant, which now also checks bounds, traits and `impl` headers.
- `?`'s errors keep their root cause while descending into a failing nested bound
  ("`?` couldn't convert the error: `i32: Show` is not satisfied"); obligations made
  ambiguous by overlapping or overflowing blocks are not reported again after E0215 or
  E0353.
- `&T` and `&mut T` are fundamental for the orphan rule (`impl From<&S> for i32` is
  E0107 for its reference, not E0214).
- `?` with the same concrete error type moves the error without a call again (the
  reflexive block); generic bodies keep the call. E0500 for an array into a tuple names
  the instance. Impls are indexed by trait and by definition, and the probe no longer
  clones the bounds in scope.
Gaps left: `<T as
Trait>::` paths (now E0107, not a parse error); `where` clauses on types other than
parameters (E0107, now without follow-on errors); static promotion of `&Some(4)` (the
reviewer's `(&Some(4)).into()` is E0413 where rustc promotes the temporary, as for any
`&` of a constant expression).

## Second review of #154

Update (2026-11-11), after the second review of #154. Fixed, each checked against rustc:
- Soundness: the borrow checker followed proofs only 32 blocks deep while the solver
  proved them 64 deep, so a chain of 33 to 64 bounds related no regions (a reference to a
  dead local could be read). One limit now serves both, rustc's 128
  (`traits::DEPTH_LIMIT`: rustc accepts a chain of 127 and overflows at 128), and a bound
  the borrow checker cannot follow is an internal error (E0900), never silence.
  `crates/sabiko_driver/tests/bound_chains.rs` generates chains of bounds and of
  supertraits at depths on both sides of every limit (1, 32, 33, 64, 65, 127; 128 and 130
  overflow, one E0353 per item as rustc reports E0275).
- Types a pending obligation decides are selected where a type must be known
  (`structurally_resolve`, rustc's `structurally_resolve_type`): printed values,
  receivers, operands, field and index bases, `?` operands; a type still open there is
  E0313 (rustc's E0283) instead of being decided by a later use or integer fallback
  (`differential/traits/ok_type_decided_by_pending_obligation`, UI test
  `typeck/type_must_be_known`).
- The overflow check of a bound assumes the item's own bounds (`impl<T: Foo> Foo for T`
  beside `fn F<U: Foo>`, and two blocks asking for each other, are accepted as in rustc;
  `differential/traits/ok_where_clause_assumed_beside_cyclic_blanket`).
- Built-in `Clone`/`Copy` take part in coherence's negative reasoning
  (`differential/traits/ok_builtin_clone_in_negative_reasoning`).
- One error per root cause: an overflowing supertrait, a dropped `where` clause, an
  overlap with the prelude's `From`; ambiguities are not reported in a body tainted by
  errors, as rustc's inference context (UI test `typeck/one_error_per_root_cause`).
- The prelude's header region model is enforced by `tests/prelude_impl_headers.rs` and
  stated in `library/core/convert.sabi`.
Filed: #156 (region types of nested generic instances grow as 2^depth, mainline too).

## Third review of #154

Update (2026-11-11), after the third review of #154. Fixed, each checked against rustc:
- Depth accounting: inference confirmed nested obligations up to 64 levels and the rest
  of the proof was judged from depth 0, so a nesting 128 to about 190 deep whose innermost
  type was decided late (an unsuffixed literal) passed the type checker and failed in the
  borrow checker (E0900). An obligation now keeps its depth and is judged from it
  (`implements_at`); the separate selection limit is gone. `bound_chains.rs` checks
  nestings whose innermost type is a literal, a later-decided type or a struct literal
  passed to a method, at 1, 127 (accepted), 128, 129, 160 and 200 (E0353), and an
  unsatisfied bound at 1, 65 and 127 (E0341) and beyond (E0353): #155 is fixed.
- Supertrait cycles (`trait A<T>: A<(T,)>` hung): E0354 at the trait (rustc's E0391),
  once per cycle; elaboration dedups by a hash set and is cached per trait reference, and
  its cap of 1024 references is gone (a chain of 2000 supertraits is accepted, as in
  rustc). UI test `typeck/supertrait_cycle`,
  `differential/traits/ok_supertrait_graphs_without_cycles`.
- Binary operators, compound assignments and printed values with an operand whose type
  is still open are judged once a later use decides it, E0313 when nothing does
  (`open_operation`, decision 95), instead of the second review's error at the operator;
  unary operands, receivers and bases stay resolved where they are used, and no longer
  report in a body tainted by errors. A verdict table of 60 programs (operand orders,
  operator classes, literal and general variables, with and without a later use,
  compound assignment, nesting, result as receiver) matches rustc's; UI test
  `typeck/type_must_be_known`, `differential/traits/ok_operands_decided_by_a_later_use`.

## Fourth review of #154

Update (2026-11-11), after the fourth review of #154: overlapping supertrait cycles (`B: A
+ C` with `A: B` and `C: B`) still hung the compiler, because the cycle walk skipped edges
between traits already reported. Cycles are now strongly connected components of the
supertrait graph, every edge inside one is dropped (the graph is a DAG by construction),
one E0354 per component, and elaboration has a defensive bound that reports E0900 rather
than hang (UI test `typeck/supertrait_cycle_overlapping`, driver test
`supertrait_cycles.rs` over 300 generated graphs). Filed, not fixed here: #160 (open shift
results and deferred reference comparisons vs rustc's operator traits; with #117), #161
(recursion-limit edges of trait chains at 127/128), #162 (monomorphisation's instantiation
limit rejects valid deep instances), #163 (cleanups); error-count differences added to
#159.

## A type parameter's bound decides the trait's arguments (#181, decision 105)

Update (2026-11-18), a type parameter's bound decides the trait's arguments in selection
(#181, decision 105). `fn W2<T: Into<i64>>(t: T) -> T { Into::into(t) }` compiled as the
identity through the prelude's blanket `Into` block; rustc reports E0308. The call's
result met its expected `T` before the obligation `T: Into<?X>` was selected, so it was
`T: Into<T>`. As in rustc, the pending obligations are now selected before the expected
type is tried on a call's result, for each argument whose parameter type has a variable
(between checking and coercing it), and after the last argument. A bound in scope that
applies is preferred to every block (`select_from_bounds`, shared with the probe of
#179): one fixes the arguments, and several wait for inference. It is now E0300, as is
the same through a supertrait, a program trait with a blanket block, a two-parameter
trait (`Two::Two(&t, t)`), a nested call argument, an expected `i32`, and a called
function's or method's bound (`G::<T, _>(t, t)`, `w.M(t)`, `W::<T>::Make(t, t)`).
`From::from(t)`, `Into::<T>::into(t)`, `G(t, t)`, a bound on another parameter, and two
bounds that neither fit still compile, as in rustc. An argument is checked in rustc's
order: against its parameter, which only its coercion sites (a block's tail, a `loop`'s
`break` value) are coerced to while it is checked, then selection, then the argument's
own coercion (`check_expr_selecting`). So `Two::Two(&t, { t })`, `{ 5i64 }` or `loop {
break t; }` coerce into the parameter before the bound is selected and compile as in
rustc, while `Two::Two(&t, t)`, `(t)`, `*r`, a call and a struct literal select first.
An `if` and a `match` select before their branches when the expectation has a variable
(rustc's `try_structurally_resolve_and_adjust_for_branches`), and `Print`/`PrintLine`
select after their argument, as a call of a generic function does. With the wrong
number of arguments, their mismatches are part of E0304, as rustc's E0061 holds them.
Selecting at every call made long bodies quadratic (1000 lines of `s = s + P(1);` took
56 s): an obligation left as it was now waits on its variables and is tried again only
when one of them is written (rustc's `stalled_on`; one more reader of the inference
table's change log of decision 104, with its own cursor), so that
body takes 0.27 s against 0.33 s on mainline. Selection terminates: an `impl` block's
fresh parameters join under the obligation's older variables without changing them, and
an attempt that confirms nothing and writes no older variable wakes nothing (a `Clone`
obligation on `W<{integer}>` with one `impl` block once looped forever).
`sabiko_driver/tests/selection_scaling.rs` bounds both. "Required for" notes show a
confirmed block's types as inference finally decided them. Tests:
`differential/where_clauses/` (18 `rej_` programs pinning both compilers' codes, 6 `ok_`
programs of valid neighbours), `differential/builtins/rej_wrong_argument_count_hides_mismatches`,
`differential/run/traits/where_clause_preference` (a literal argument made a `u8` by the
bound overflows as in rustc; block and loop arguments call the blanket block),
`differential/run/traits/clone_copy_selection_terminates`, UI tests
`typeck/bound_fixes_trait_arguments` and `typeck/selection_before_arguments`. Known
differences, acceptances where rustc rejects, as on mainline: rustc selects at more
points inside a block argument than Sabiko does, before the block's value is coerced:
at an unannotated `let`, a literal or tuple statement, an operator (`{ x + 1 }`, `{ -x
}`, `{ !c }`), an index, a field of a type with a variable (`{ p.0 }`), and a tuple,
array, reference or struct literal as the value (`{ (t, t) }`, `{ &t }`), so with
`T: Mk<i32>` and a blanket `Mk<A>` block, `Mk::Mk(&t, { (t, t) })` is E0308 in rustc and
compiles here. Also as on mainline (#204): an unsuffixed integer literal and an operator
take the parameter's variable as their type while they are checked (`check_lit` takes the
expectation eagerly), so with `T: Mk<bool>` the arguments `5`, `(5)`, `-5`, `{ 5 }`,
`loop { break 5; }` and `x + 1` compile where rustc reports E0308; and a tuple argument
is checked against a bare variable, so `Mk::Mk(&s, (sl, &arr))` under `impl<U: Copy>
Mk<(U, U)> for S` does not unsize `&arr` (E0300, mainline E0341; rustc accepts). Error
counts: several mismatching `match` arms are one error per arm
where rustc reports the first (older). Not supported, as before: `<T as
From<_>>::from(t)` and `where i32: From<T>` (E0107).

## Built-in impls in selection and selection after the fallback (#250, #206, decision 121)

Update (2026-12-24), selection of built-in impls and after the fallback (#250, #206,
decision 121), the groundwork for the comparison traits and derives of #117. Built-in and
derived `Copy` and `Clone` impls are confirmed in selection and register the trait of
their parts as nested obligations, a repeat operand's `Copy` is an obligation, and the
literals' and never-type fallback is followed by another selection before ambiguities are
reported. A trait joins with an arm in `ItemTypes::builtin_impl`. Nested bounds that
doubled at every level of a type, which hung the compiler at 20 levels, are proved once.
Compared with rustc 1.99.1: 232 hand-written programs, with three verdicts that differ,
none new (`v = 1u8 + v` with `v` open, #207; a tuple comparison, not supported yet; a
repeat operand's `Copy` block that relates two loans, which the borrow checker does not
follow), and 21400 random ones over trait systems with literals, derives, tuples, arrays,
repeats and diverging values, with no inferred type of a local that differs and one
verdict, a comparison of two `Option`s (#117); mainline differs on 71 verdicts of the
first 3500. The number of errors differs on about 3% of the random programs (it was 23%),
mostly where rustc reports a method call once (E0599) and Sabiko each bound that fails
(#159). Tests: twelve programs in
`tests/differential/traits`, `run/traits/selection_after_fallback.sabi`,
`tests/ui/typeck/builtin_impl_nested_bounds.sabi` and 40-level types in
`selection_scaling.rs`. A block whose bounds ask for two different instances at each level
(`impl<T, U: Lp<V<T>> + Lp<W<T>>> Lp<T> for D<U>`) stays exponential, as in rustc.

## Winnowing of impl candidates (#285, #286, decision 130)

Update (2026-12-24), winnowing of impl candidates (#285, #286, decision 130), needed for the
operators of #117. Whether a block is a candidate was judged by its header and the bounds
known without inference; now its bounds are evaluated, however deep and with their
associated types, in one place (`sabiko_types::evaluate`) for the solver, selection and the
method probe, and the borrow checker follows proofs there (`evaluate/links.rs`). A bound
that grows its own argument (`impl<T, U: Lp<(T, T)>> Lp<T> for U`, or `type X = T::X` below
`T: A<(P, P)>`) is E0353 instead of exhausting memory, and the ones that end are accepted up
to rustc's recursion limit, with what they decide and the loans they relate. Compared with
rustc 1.99.1: 98 hand-written programs, where eight differ, none of them by this change (the
first gap below, a `?` whose value nothing uses, #252, and syntax not supported yet); 6800
random ones with several blocks per trait, by verdict and output, where none does; 2060 with
associated types, by the verdict on each block and each of 65000 calls and by the output of
the accepted ones, where only coherence and one cycle differ (below); and 1300 with
operators on up to 24 nested types, where ten differ, all by types that double at every
level (below). Tests: in `run/traits`, `candidates_with_failing_bounds.sabi`,
`candidates_with_failing_projected_bounds.sabi`, `candidate_bounds_in_any_order.sabi`,
`candidate_bound_names_its_own_type.sabi`, `probe_decides_a_literal_by_a_bound.sabi`,
`growing_bounds_decide_types_and_relate_loans.sabi`, `candidate_bounds_hold_lengths.sabi`
(lengths given by constants, decision 124) and `comparison_blocks_with_failing_bounds.sabi`;
programs in `tests/differential/traits` and `assoc_types`,
`ui/typeck/no_candidate_left.sabi`, and arguments of 2^100 nodes in `selection_scaling.rs`,
with the operators of 40 nested types. Gaps: a chain of 127 bounds that rustc rejects at the
call is accepted, as before (#161); coherence still weighs a bound with a type variable left
by headers (#264), and as the bound's variables are fresh now, `impl<Z, T: Mul<f64>>
Mul<W<Z>> for W<T>` beside `impl<T: Mul<W<T>>> Mul<T> for W<T>` is E0215, which rustc
accepts; a block told apart by a bound that cannot hold is accepted in a few cases where
rustc reports E0119; where a block takes its associated type from itself (`impl<T: A +
K<T::X>> A for T { type X = T::X; }`), bounds that name the type can be E0353 or leave a
method unresolved (E0342) in programs that rustc accepts, and the order of the bounds can
decide it; two bounds that grow in different ways (`U: Lp<(T, T)> + Lp<(T,
u8)>`) are as many trait references as paths, twice as many at every level, in rustc too, so
that 13 levels take seconds; an associated type like `(T::O, T::O)` doubles at every level,
and is a tree here once a program uses it, where rustc shares it (16 levels: seconds, or
E0502).

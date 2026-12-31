# Phase 6: `!`, exhaustiveness, matched places and array patterns

Part of [PLAN.md](../PLAN.md).

## Never-type fallback and rustc's error counts (#151, #159, decision 102)

Update (2026-11-18): never-type fallback inside generic constructors and rustc's counts of
unresolved types (#151, #159, decision 102). A variable a diverging expression is coerced
to is diverging (rustc's `NeverToAny` adjustment), wherever the coercion is, so
`Opt::Yes(Panic(..))`, `W { V: return 3 }` and `Id(loop {})` fall back to `!` and compile
as in rustc; `!` failing a bound or an operator is an error then (`G(return)` for `G<T:
Show>`), and in a body tainted by errors the fallback is an error type, as rustc's
(differential `never/ok_never_fallback_in_generic_constructors`, run-time
`run/control/never_fallback_in_generic_constructors`, UI
`typeck/never_fallback_in_generic_constructors`). Building such a value where it can
run (`if c { Opt::Yes(return) } else { Opt::No }`) compiles and runs since decision 103.
The types left unknown are collected when a body is done and reported as
rustc reports its ambiguities: none after another error, in source order, each with a
known `Self` (`S: Tr<_>`) and only a first of the others, so a body reports one E0282
however many locals stay open, a failed bound taints the batch, and `w + 1 + 2` on an open
`w` is one error (UI `typeck/ambiguity_counts`; the counts of 60 programs agree with
rustc's, spans included where rustc points at a local). `S + w` with `S` a struct is E0306
at once (rustc's E0369). In a trait's provided method every place rustc needs `Self`
sized is E0208, once per place: calls returning `Self`, generic arguments holding it,
calls and paths building a struct or enum of it, types naming one even behind a reference
(`&W<Self>`); before, `Self::Make();`, `Id(Self::Make())`, `ByRef(self)` and `fn L(w:
&W<Self>)` compiled although rustc rejects them (UI `typeck/trait_self_sized_in_expressions`,
51 programs agreeing with rustc's counts). Left in #159: the follow-on errors after a
supertrait cycle and the counts at an overflowing signature.
The review round of PR #180 matched rustc on about 300 more programs: an `if` or `match`
with a diverging branch coerces it to the other branches' type, so `if c { return } else {
Mk() }` falls back to `!` (differential `never/ok_never_fallback_through_branches`,
run-time `run/control/never_fallback_through_branches`); an open operation whose operand
a later assignment makes diverging (`let y = x + 1; x = return;`) is judged as one on `!`
(E0306, rustc's E0277), where it was an internal error; a unary operator on an operand
still open is E0313 at once (rustc's E0282), where `let y = -x; x = true;` compiled; a
cast's operand still open after the fallback is E0313, and the casts and repeats are
checked before the ambiguities, which they taint (UI `typeck/open_operand_types`); a
method's generic arguments, an assignment's target and a tuple's non-last elements behind
a reference need a sized `Self`, and the move of a method's unsized `Self` result is
reported only after every other check of the body found nothing (UI
`typeck/trait_self_sized_counts`). Rejections rustc makes are pinned by the new `rej_`
files of the differential corpus (`sized_self/`), each pinning both compilers' codes.
The second review round: a diverging variable unified with a literal's is that
literal's, not `!` (`let mut x = return; x = 5; x + 1` compiles, as `-x` does; it was
E0306/E0313 on `mainline` too; run-time `run/control/diverging_variable_decided_by_literal`);
the operations on `!` no longer taint the fallback, so a bound `!` lacks after one is
reported too; a trait's parameters of one obligation (`S: Tr2<_, _>`) are one report, and
a local holding the types of two obligations (`let w = (S.Mk(), S.Mk());`) stands for
the first only, so the second is reported too (2 errors, as rustc; 1 on `mainline`).
Still different from rustc, over about 760 programs, all as on `mainline` unless noted:
verdicts, `a[v]` and `1 == x` with `v` or `x` diverging later are accepted where rustc
rejects them (#183, fixed by decision 104), and `&x + 1`, `&x + &y`, `z += &y` and `-&x` for `x: i32` are
rejected (E0306/E0307, no operator impls on references before #117); counts, the move of
an unsized `Self` result is one error per call where rustc's E0161 is one per
temporary (`if c { self.Get() } else { self.Get() };` is 2 for rustc's 1; new with this
PR, where `mainline` accepted it), an E0306 is followed by an E0300 where rustc reports
one E0369, E0314 comes next to an E0313, and syntax not supported yet (E0107: `trait Tr:
Sized`, `where Self: Sized`, tuple structs) is followed by the sized-`Self` errors rustc
would not report (k01, s39 of the review: 3 errors where `mainline` gives 2); codes and
positions, rustc's E0369/E0368/E0277 for an operator are E0306, and rustc points at a
local where Sabiko points at the operator (E0282 for `-x`).

## Generic instances at `!` and `&!` (#158, decision 103)

Update (2026-11-18), generic instances at `!` and `&!` (#158, decision 103). An instance
whose generic argument has no value (`Option<&!>` from `Some(&Panic("x"))` in a branch
not taken, `Option<!>` and `Result<i32, !>` from `let x = Panic(..)`, `return`, `loop {}`
or `break`, a user `W<!>` or `Stack<!>`) compiled to E0500, reported inside
`library/core/option.sabi`. A field, payload field or parameter of a type without a value
is now a `Unit`, as `()` is. A new pass after copy forwarding
(`simplify::cut_uninhabited_reads`) ends each block at its first read of a value of an
uninhabited type, keeping the bounds checks before it (`e[i]` on an `[!; 0]` panics) and
turning a two-phase borrow whose call it removes into a plain one: the arm of a match on a
`!` payload (`Some(x) => PrintLine(x)`, `x == x`, `*q as i64` for `q: &!`) and the code an
instance holds for values that cannot exist (`Some(v) => Consume((1, v))` at `!`) are
`unreachable`, so no operand of an uninhabited type reaches code generation; a check after
the passes (`validate::uninhabited_operands`) reports one that does as an internal error
rather than let code generation emit unverifiable IL. A part with a
value of an uninhabited place without storage (`r.0` for `r: &(i32, !)`, `a.len()` for
`a: [!; 2]`) is reached through a scratch local, so the IL verifies and never runs. The
prelude implements `Debug` for `!` (`Result<!, i32>::unwrap_err`). Nine programs in
`differential/run/generics/never_*` agree with rustc (prelude methods, `?`, user structs
and enums, a `Drop` impl, tuples, arrays, references, uses of a `!` payload, unsizing a
`&[!; 2]`, two-phase calls, the bounds check of an `[!; 0]` and the order of the checks
before a read of `!`, through instances at `!`); MIR fixture `uninhabited_reads` (after
`lower_for_codegen`); IL fixture `never_instances`; run-pass `panics/unwrap_option_of_never`; the UI test
`codegen/ref_never_payload` is gone with its error. Not fixed here: most ways of writing
`Option<!>` without a `let` (`Some(Panic("x"))`, `Some(return 3)`) are still E0313 (#151);
a `match` that leaves out an arm only an uninhabited payload could reach (`Ok(v) => v`
alone on a `Result<i32, !>`) is E0328 where rustc accepts it (#178); `s.Push(Panic("y"))`
through an autoref'd `&mut self` fails MIR validation (#177); `a[*q]` for `q: &!` is
accepted and fails MIR validation where rustc rejects it (E0277, #183, fixed by decision
104); and `match e[i] { _ => 3 }` for `e: [!; 0]` is E0330 and E0405 where rustc accepts
it (#184).

## `!` index and comparison operands, and unsized place mentions (#183, #170, decision 104)

Update (2026-11-18), `!` index and comparison operands, and unsized place mentions (#183,
#170, decision 104). An index whose type is still a general variable, `!` or a diverging
variable is no longer unified with `usize` where it is checked: as rustc's `[T]:
Index<I>`, it waits for a use that decides it (`v = 1usize;`, `v = 1;`), the element
being unknown until then (`a[v].F`, `a[v][0]` are E0313, rustc's E0282); at the fallback
an index still `!` or diverging is E0335 "cannot be indexed by `!`" (rustc's E0277, one
per index, none in a body tainted by errors), and one nothing decides is E0313 at its
local (rustc's E0283). `a[*q]` for `q: &!` and `a[return]` were internal errors (MIR
validation), `let v = Mk(); a[v]` and `a[x.into()]` compiled. A comparison whose left
type has several impls (a literal's, a reference's under `==`/`!=`) no longer decides an
open right operand: it is an open operation until a use decides the operand, the
literal's default `i32` deciding it at the end; diverging by then, it is E0300 against a
literal (rustc's E0308; the UI test `typeck/never_operands` had pinned E0306 for `x ==
y`) and E0306 against a reference (E0277), and a reference's operand nothing decides is
E0313 (E0283). A pattern that binds nothing by value only mentions its place: `let _ =
*s;`, `let _ = s[1..];`, `let _: [i32] = *s;`, `match *s { _ if c => .. }`, `if let _`,
`while let _`, `_ = *s;` and `ref` bindings compile; a binding by value of an unsized
type is E0208 at the binding, once per binding, as rustc's E0277 (it was one E0208 at the
place), and a `let` annotation need only be well formed (`let _: str;`). Mentions build to
`PlaceMention`s as before: a range still checks its bounds and borrows its base, a
mention of `*s` reads nothing; `cut_uninhabited_reads` and `uninhabited_operands` see
nothing new, since every `!` index is now rejected. Tests: differential `never/` (five
`rej_` index files, four `rej_` comparison files, `ok_index_decided_later`,
`ok_compare_decided_later`) and the new `unsized/` (four `ok_`, two `err_`, three `rej_`),
run-time `run/arrays/{unsized_place_mentions, range_mention_out_of_range,
range_mention_match_out_of_range, index_decided_later}` and
`run/compare/compare_literal_decided_later`, UI `typeck/never_index_and_comparison` and
`typeck/unsized_place_mentions` (29 and 8 errors after the review rounds below; rustc
reports 29 and 9, its borrow checker giving E0161 and E0508 for `{ *s }`). Still different: `{ *s }` and `*s;` are one
E0208 where rustc reports E0161 and E0508; `let _: (i32, [i32]);` is E0208 (unsized
tuples are not supported); codes, rustc's E0277/E0283/E0282/E0271 for an index are
E0335/E0313/E0313/E0300.
The review round (about 1000 programs) found what the first version missed: the literal
defaults decided `x` before the operations on `!` were judged, so `let x = Mk(); 1 == x;
x == return` compiled (rustc's E0277; it was rejected on `mainline`); an operator's
expected type reached a block's tail or a branch (`1 == { x }`, `1 + { x }`) and a
literal referent decided an open one (`&1 == &x`), so `x` diverging later compiled; `let
_: [i32] = return;` compiled (rustc's E0161); `&a[v]` used through `r[0]` after `v` was
decided was E0313; each undecided index was its own E0313 (rustc reports one). Now the
operations on `!` whose left type only the defaults decide get no impl, an operand's
expectation stops at blocks and branches, referents a literal or an open left referent
does not decide wait as an open comparison, an unsized annotation needs a place
initialiser, autoderef steps of an index base are resolved, open indexes are judged at
every statement and form one ambiguity per body, and `break return` gives its `loop` a
diverging variable (`a[v]` with `v` such a loop's value was E0313, rustc's E0277).
Tests: differential `never/rej_compare_{defaulted_with_never, transitive_later_diverging,
block_operand_later_diverging, referents_later_diverging,
referents_ordered_later_diverging}`, `rej_arith_block_operand_later_diverging`,
`rej_index_by_break_return`, `ok_compare_referents_decided`, `ok_break_return_value`,
`unsized/rej_unsized_annotation_value_init`, run-time
`run/arrays/index_element_through_reference`, and more cases in both UI tests.
The second review round found three regressions of the first. `&x == &return` compiled
when a later use decided `x` (rustc's E0277): a right referent that is `!` itself is the
parameter of the referents' impl, and is now E0306 once the left referent is anything
but `!` (`A: PartialEq<!>`), reported even in a body with other errors, as rustc's;
under `<` a left referent known where it is checked still makes it a mismatch (rustc's
E0308). `v = a[v];` was an internal error (E0900): the open index's element was made an
error type, and with it the index's own variable, before the ambiguity was reported. And
`-{ Mk() }` against `i32` was E0313: the operand rule now belongs to each operator, not
to a list of expression kinds. `-e` and `!e` pass their expectation into `e` (rustc's
`check_expr_unop`); a binary operator's operands are checked without one and then
coerced (so a `loop`'s `break` value is covered as well as blocks and branches,
`1 + loop { break x; }` being rustc's E0277), except the right operand of a comparison
whose left type has one impl, which rustc selects first (`n == { x }` decides `x`).
Open indexes are judged before a coercion whose source has variables, as rustc
resolves a coercion's source with its obligations (`a[v]; let w: i64 = { v = 1; v };`
is a mismatch at `v`, not an `i64` index), and only when the inference table reports
that the root of their variable changed: judging every open index at every statement
had doubled the time of a body with 4000 of them. E0335 names
the element after the literal defaults only for an index still `!` at the end (`a[1i64]`
is "cannot be indexed" for `[{integer}]`, as rustc's). Tests: differential
`never/rej_compare_referent_with_never`, `ok_compare_never_referents`,
`rej_index_holding_its_own_element`, `ok_unary_operand_expectation`,
`rej_{arith,compare}_loop_operand_later_diverging`, `ok_compare_operand_expectation`,
`rej_index_decided_in_block`, run-time `run/arith/unary_block_operands`, and five more
UI cases. `&n == &return` for a known `n` is E0306 now (rustc's E0277), where it was a
mismatch. Still different: `&n <= &{ return }` is E0300 where rustc accepts (a block
whose tail is `return` has a diverging variable's type in rustc, `!` here; the same on
`mainline`).
The third review round found two more. `&x == &return; x = &5u8;` compiled (rustc's
E0277, a mismatch on `mainline`): the `!` referent check skipped a left referent that
became a reference as incomparable; it now judges what the reference refers to. And
cycles through open indexes and operations were internal errors: `v = a[a[v]];`, `let
x = a[v]; v = a[x];`, `let x = a[v] + 1; v = x;` and two indexes feeding each other's
variable (rustc's E0283), and `v = v + 1;` (rustc's E0284, an E0900 on `mainline` too),
because each ambiguous result was made an error type as its own ambiguity was
recorded, taking the variables of the others with it. The results are now made error
types after every ambiguity is recorded, except the variables an ambiguity names. The
open indexes also follow the inference table more cheaply: `InferCtxt` keeps one
append-only change log (truncated on rollback) that each reader follows with its own
cursor, where a union of two undecided variables only moves what waits on one root to
the other, and only a binding or a change of kind wakes an index. A body of 4000 `let
y = a[v];` and 12000 `let mut w = Mk(); w = v;` took 21.0 s (8.0 s on `mainline`) and
takes the same as `mainline` now. The log is meant to be shared with the stalled
obligations of #188, which drains a log of its own: whichever merges second makes that
one more reader. Also: the operands of a binary operator are coerced through the usual
path (pointer-coercion notes, deferred mismatches), a redundant condition and an
unreachable branch are gone. Tests: differential `never/rej_index_holding_its_own_element`
and `rej_compare_referent_with_never` (more functions), the new
`rej_operation_holding_its_own_result`, and three more UI cases (27 errors, rustc's 27).
`v = 1 + v;` still compiles where rustc reports E0284 (the literal's default decides
`v`; the same on `mainline`).
The fourth review round: keeping every variable an ambiguity names open reported an
operation fed by another's result again (`let x = 1u8 + w; let y = 1u8 + x;` was two
E0313, rustc's one E0284, and a chain of three was three); now only the results on a
cycle through the open operations and indexes stay open, the others becoming error
types as before. A left referent compared with `!` that is not comparable (`x = &s;`
for a struct without `PartialEq`, a tuple, an array or a slice) gets the `!` report
("can't compare `&S` with `!`", rustc's E0277), not the incomparable one (it was E0306
naming `&&S`, or E0107). Tests: differential `never/rej_operation_result_feeding_another`,
`rej_index_element_feeding_operation`, two more functions in
`rej_compare_referent_with_never`, and two more UI cases (29 errors, rustc's 29). Still
different: a crossed cycle (`v = a[w]; w = a[v];`) is reported at `v`, where rustc names
`w`, the `Self` of the obligation it registered first.

## Exhaustiveness with visibly uninhabited types and place validity (#178, #184, decision 106)

Update (2026-11-18), exhaustiveness with visibly uninhabited types and place validity
(#178, #184, decision 106). The usefulness checker decided whether a variant is empty from
its enum's declaration, where the payload of `Result`'s `Err` is a type parameter, so
`match r { Ok(v) => v }` on a `Result<i32, !>` and `match o { None => 3 }` on an
`Option<!>` were E0328 where rustc accepts them. Inhabitedness is now decided at the
instance (cached per instance type; an instance nested in its own struct or enum 128
times, of more than 512 type nodes, or past the 512th with generic arguments that one
check decides, is taken as inhabited, as every instance was before; types without generic
arguments do not count, being bounded by the program; what was decided through a cut-off
is not cached past the outermost query; `inhabitedness_scaling` bounds the time), and
arrays count: `[!; 1]` is empty, `[!; 0]` and
`&!` are not. The scrutinee validity rule is rustc's `is_known_valid_scrutinee` in full:
besides `*r` and `r.F`, an index through a reference (`r[i]`, `s[i]` on a slice), an index
of a sub-slice and any field or element of such a place are not valid, and the rule now
applies to `let`, `let`-`else`, `if let`, `while let` and destructuring assignments as
well as `match`. Before, `match r[i] { E::A(n) => n }` and `let E::A(n) = *r;` for an
`E` with an empty variant were accepted where rustc reports E0004/E0005, and `if let` on
such a place warned that it was irrefutable. In MIR building, a scrutinee of type `!` that
is a place no longer counts as diverging: its arms are lowered and entered after the
bounds check, as in rustc, so `match e[i] { _ => 3 }` compiles and panics on the check,
a move in such an arm is E0406 (it was accepted; rustc's E0382), and `match e[i] {}` ends
in `unreachable`; a block whose tail is a `!` place (`match { e[i] } {}`) diverges, and
the code after it is unreachable (what the match would have assigned was E0405). The matched place
is read by a `FakeRead(ForMatchedPlace)`, a use of the whole place that conflicts with no
loan: it must be initialised and not moved, even in part. rustc reads in the `otherwise`
block of the match's decision tree; this change placed the read by rules over the guards'
moves and writes that were right only where rustc certainly reaches that block, and
decision 116 (#201, the last paragraph of this phase's status) replaced them with rustc's
own tree. An irrefutable `let` or destructuring assignment reads its initialiser the
same way. `let v: Void; match v {}` is E0405 (rustc's E0381; it was accepted); `Take(t.0);
match t { (_, None) => 1 }` and `Take(t.0); let (_, None) = t;` for `t: (N, Option<Void>)`
are E0406 (rustc's E0382; they were accepted, a hole that leaving out empty variants
opened). About 150 programs were compared with rustc 1.99 (the PR has the
table); new tests: differential `never/ok_uninhabited_variants_omitted`,
`never/rej_uninhabited_payload_behind_reference`, `never/ok_never_place_scrutinee`,
`never/err_never_place_scrutinee`, `enums/ok_empty_payloads_omitted`,
`enums/err_empty_match_uninitialised`, `enums/ok_empty_match_wildcard_uninitialised`,
`enums/rej_empty_payload_through_reference`, run `matches/uninhabited_variants_omitted`,
`matches/never_place_wild_arm`, `matches/never_place_empty_match`, UI
`typeck/uninhabited_generic_instances`, `typeck/uninhabited_variant_places`,
`typeck/never_place_scrutinee`, and the unit test `empty_variants_of_generic_instances`;
after review: differential
`moves/err_match_partially_moved_empty_variant_omitted`,
`moves/err_match_partially_moved_generic_empty_variant`,
`moves/err_match_partially_moved_guard_otherwise`, `moves/err_let_partially_moved_variant_test`,
`moves/err_destructuring_assign_partially_moved_variant_test`,
`moves/err_match_guard_moves_scrutinee_later_arm_tests`,
`moves/ok_match_partially_moved_no_otherwise`,
`moves/ok_match_guard_moves_scrutinee_covered`,
`moves/ok_match_partly_moved_scrutinee_without_otherwise_read`,
`moves/err_match_guard_moves_scrutinee_before_omitted_variant`,
`moves/err_match_last_guard_moves_scrutinee_omitted_variant`,
`moves/err_match_all_guarded_guard_moves_scrutinee`,
`moves/ok_match_all_guarded_guard_initialises_scrutinee`,
`moves/ok_match_last_guard_reinitialises_omitted_variant`,
`moves/ok_match_tested_guard_moves_scrutinee_omitted_variant`,
`moves/ok_match_all_guarded_tested_guard_moves_then_reinitialises`,
`moves/err_match_all_guarded_tested_guard_moves_other_part_written`,
`moves/err_match_all_guarded_tested_guard_writes_then_moves`,
`moves/err_match_tested_guard_moves_scrutinee_last_arm_untested`,
`moves/ok_match_last_untested_guard_reinitialises_premoved`,
`moves/err_match_guard_moves_scrutinee_later_arm_binds`,
`moves/err_match_guard_moves_scrutinee_sibling_field_moved`,
`moves/err_match_guard_moves_scrutinee_tested_guard_writes`,
`loans/ok_match_otherwise_read_conflicts_with_no_loan`,
`enums/ok_deeply_nested_empty_instances`, run `matches/never_block_scrutinee` and
`matches/never_block_scrutinee_wild_arm`, the driver test `inhabitedness_scaling`, and the
unit tests `deeply_nested_instances`, `partial_move_then_matched_place_read` and
`matched_place_read_conflicts_with_no_loan`.
Gaps: rustc's `unreachable_patterns` lint also covers `let`, `if let`, `let`-`else`,
`while let`, let chains and parameters (an or-pattern alternative such as the second `1`
of `if let 1 | 1 = x`, or `_` on a valid `!` place); Sabiko reports it for `match` only.
An array that no arm matches is reported as `_`, where rustc writes `[..]` or `[_]`. A call
of a function returning an uninhabited type other than `!` (`fn MakeV() -> Void`) does not
diverge for the borrow checker, so a move after it is still E0406 where rustc, which takes
the code after it as unreachable, accepts the program. The scrutinee read makes this gap
(#189) reach further: with `struct S { A: N, V: Void }` and `fn Make() -> S { loop {} }`,
`let s = Make(); Take(s.A); match s { _ if c => 1 }` and `match s {}` are E0406 where
rustc and mainline accept them. rustc's E0320 (overflow while checking whether a type
needs drop) is not modelled: `Option<P<..128 P..<Void>>>` is accepted where rustc rejects
it, on mainline with every arm and now also with only a `None` arm.
When statics land, `known_valid` must take a place through a static as not valid, as
rustc does for `Deref(StaticRef)`. A program
with exponentially many generic instances (`E0<T>` of `E1<(T, T)>` and `E1<(T, i32)>`,
nine levels or more) reaches the budget and is E0328 where rustc accepts it (#208). Two
compile-time gaps met in review: a match with many guarded arms compiles in roughly
cubic time (#202),
and an executable whose generic instances nest deeply (each level doubling its argument)
fails in ilasm on class names over 1023 characters, without an E0500 (#203).

## The read of a matched place (#201, decision 116)

Status (2026-12-23): the read of a matched place follows rustc's decision tree (#201,
decision 116). rustc reads the scrutinee of a match in the `otherwise` block of its
decision tree (`FakeRead(ForMatchedPlace)`): on every path of the graph to there the place
must be initialised and not moved, even in part. Decision 106 placed Sabiko's read by
rules (an omitted empty variant, no arms, every arm guarded, with exceptions by what the
guards move and write), and accepted what rustc rejects wherever the block is reached
through a test on inhabited values: `Take(t.0); match t { (_, Some(x)) => x, (_, None)
=> 2 }` (a switch keeps its `otherwise` edge with every variant listed), `(_, 0..=9) if
Mv(t.0) => 1, (_, 0..=9) => 2, (_, 10..=255) => 3` (the last range is tested again where
the guard failed), `(_, 0) if Mv(t.0) => 1, (_, 1..=255) => 2, (_, 0) => 3`, `(_, true,
true) => 1, (_, false, _) => 2, (_, _, false) => 3` with `t.0` moved before, and the guard
shapes listed as gaps above. `sabiko_mir::build::match_tree` now builds rustc's tree for
the match's patterns as a plain graph, beside the candidate-by-candidate lowering, which
is unchanged, and so are the IL's instructions (a read with a block of its own leaves a
label behind, and later labels are renumbered): a port of rustc 1.99's `match_candidates` (sorting
candidates under a test's outcomes, expanding or-patterns, merging the alternatives that
neither bind nor ascribe a type, the tests left after an or-pattern, false edges between
leaves and after a failed guard). It answers one question: from which *entries* is
`otherwise` reachable through tests alone, the start of the match, where a candidate's
tests passed, and where its guard failed. The state at an entry is the same in both
compilers' graphs, so reading from the entries is rustc's read: one `FakeRead` before the
tests when no guard comes before a flagged entry, else a block of its own (the read, then
`unreachable`) that the entries reach by `FalseEdge`s, one per distinct state, so one
moved scrutinee is still one error. `let` and destructuring assignments with or-patterns
read the same way (`Take(t.0); let (_, P::X(x) | P::Y(x)) = t;` is E0406, rustc's
E0382, and was accepted). `BodyTypes::omits_empty` and the usefulness checker's pass for
it are gone. A pattern path that ascribes a type keeps its or-pattern from being merged,
by a rule measured on rustc 1.99 (written generic arguments, not all `_`, that hold a `_`,
a reference or a type parameter, or `Self` of a generic type): `Take(t.0); match t {
(_, _) | (_, G::<&str>::L(_)) => 1 }` is E0406 where the same match with `G::L(_)` or
`G::<i32>::L(_)` is accepted. rustc's verdicts: 165 hand-written probes (the issue's
shapes, `let` and assignment, references, uninitialised and wholly moved scrutinees,
`if let`/`let`-`else`/`while let`/chains, 60 ascription cases) and random exhaustive
matches over tuples of enums, `bool`s, integers, ranges, strings, floats, constants and
uninhabited columns, with guards that move or write back a part of the scrutinee that no
pattern tests and moves before the match: before this change 75 of the first 300 differed
from rustc, after it none of 5,900. Pinned by 32 `err_` and 4 `ok_` differential programs
(`moves/*_unmatched_read_*`, `moves/ok_match_wildcard_arm_of_moved_or_uninitialised`), of
which mainline fails 30; the UI test `borrowck/match_unmatched_read` (one error per
match, at the scrutinee, as rustc); the MIR fixture `matched_place_reads` (the statement,
the block and each kind of edge); unit tests of the tree (`match_tree::tests`, among them a
4,000-arm chain of comparisons, which the work list keeps off the stack); and two
hand-built bodies for the move check (`matched_place_read_after_a_failed_guard_sees_its_move`
and its twin without the guard's edge). Gaps: a guard that moves or borrows a place a
pattern *tests* still differs from rustc, in both directions, because the tests made
again after a failed guard are those of Sabiko's candidates and not the tree's (#266,
older than this change: `(_, Some(_)) if Sink(t.1) => 0, (_, _) => 1, (_, Some(_)) => 2,
(_, _) => 3` is accepted, rustc's E0382, and `(_, true, _) if Sink(t.2) => 0, (_, _, _)
| (_, _, Some(_)) => 1` is E0406 where rustc accepts); a guard under several or-pattern
alternatives that uses what it moved is reported once per candidate, and the read's own
error is then dropped (#267; the verdict agrees); the port
follows rustc 1.99's lowering and must follow its changes (the differential corpus
notices); the tree is built once more than the code, about 60% on top of a 4,000-arm
match of strings in a debug build (4.2 s against 2.6 s) and nothing measurable on
ordinary matches; #189 (a call returning an uninhabited type does not diverge for the
borrow checker) reaches as far as before.

## Array and slice patterns (#45, decision 123)

Status (2026-12-24): array and slice patterns (#45, decision 123): `[a, b]`, `[a, .., z]`,
`[first, rest @ ..]` in every pattern position, destructuring assignment included, with
all binding modes; exhaustiveness and reachability by length; loans of elements and
ranges; moves out of arrays with the drops of what is left in rustc's order; and
`From<[T; N]>` for tuples. Compared with rustc 1.99.1: a table of 315 small programs,
and random functions: 10800 for exhaustiveness, 20800 for borrow checking, 5000 for the
output and drop order of patterns that move, and 5000 for arrays moved in the arms of any
`match` or `if let` (the review had found arms wrongly kept or dropped there), and 3000
for arrays in the payloads of enums, moved on the one way out of a function or loop (one
difference, the last of the gaps on drop order), with 900 small matches on `Option` and
`Result`; and 6500 for copies that relate loans (decision 127). The
differences known are the gaps below. Tests: `tests/differential/slice_patterns/`,
`tests/differential/run/arrays/slice_pattern*`, UI tests `slice_pattern*`, unit tests
of `usefulness` and `match_tree`, and the generator (`programs_use_slice_patterns`).
Gaps: after a guard that moves the scrutinee reference, `[false, ..]` following `[true,
..]` is E0406 where rustc accepts it, as for enums; a move out of a slice is reported at
each binding, not once at the scrutinee; `[1.., a]` is E0107. Drop order where several
paths leave the same scopes for the same place (#307): all `return`s of a function (`?` is
one), all `break`s or all `continue`s of a loop, and all ways a condition or a guard with
`let`s and `&&` can fail. rustc builds the drops of such paths once, so what one of them has
moved out of an array, or a match on it has told about an enum, makes the shared drops go
part by part on the others too; here each path has its own drops, and one that moved
nothing drops the array from its first element on. `if g { let [x, ..] = a; return; } if h {
return; }` with only `h` true drops 1, 2, 3 here and 2, 3, 1 in rustc; `if let Some(y) = p
&& h && let [a, _] = y && g { .. }` with `h` false drops 1, 2 and 2, 1. Each value is
dropped once in both. The same difference is left after a match on several values at
once, when a later arm tests an enum that an earlier arm already tested: that test is made
again here, and not in rustc. The constant-propagation
lints still miss some arms rustc lints after ranges, enums and guards that leave no value
(`Some(_)`, `None`, `_ => 1 / 0`), as before; those after slice lengths agree.

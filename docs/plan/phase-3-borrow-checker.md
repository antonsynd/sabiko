# Phase 3: Borrow checker v1

Part of [PLAN.md](../PLAN.md).

Work
- Copy vs move types (primitives and `&T` are `Copy`; structs are move unless
  `#[derive(Copy)]`); use-after-move, move-out-of-borrow, partial moves, move in loop.
- Loans: checked by generating Polonius facts from the MIR (an origin per reference type
  in each local's type, loans at `&`/`&mut` rvalues, kills on reassignment and
  `StorageDead`, invalidations at writes/moves/conflicting borrows, variable liveness per
  point, subset constraints from assignments, call arguments and callee signatures) and
  solving them with the `polonius-engine` crate; an error is reported for every loan live
  at a point that invalidates it. Move checking, mutability and signature elision stay
  hand-written.
- Conflict rules: shared XOR mutable; writes/moves of a borrowed place; disjoint field
  borrows allowed (partial borrows, as in the Ferrite note); reborrows (`&mut *r`,
  `&*r`).
- Function boundaries without explicit lifetimes: Rust's elision rules (one input
  reference, or `&self`). Any signature elision cannot resolve is an error until
  Phase 9 adds explicit lifetimes.
- Returning references to locals rejected; references stored in struct fields rejected
  until Phase 9.
- Drop elaboration (insert `Drop` calls at `StorageDead` in reverse declaration order,
  drop flags for conditionally moved values) is deferred: no Phase 3 type needs drop glue
  (primitives, references and structs of them are trivially droppable), so it lands with
  `Box`/`String` in Phase 5.

Verification
- Compile-fail corpus (`tests/ui/borrowck/`): at least one test per rule above, in both
  the "must reject" and the adjacent "must accept" form (e.g. two shared borrows OK,
  mutable after last use of shared OK, disjoint fields OK).
- Differential testing against `rustc`: every `.sabi` program in `tests/differential/`
  is also valid Rust syntax (the harness prepends `#![allow(nonstandard_style, unused,
  dead_code)]` since Sabiko uses .NET casing). A harness runs `rustc --emit=metadata` on
  each and asserts "rustc rejects with a borrow error" iff "sabiko rejects with a borrow
  error"; a program either compiler rejects for any other reason fails the test outright,
  so the corpus stays valid in both languages. Phase 3 is not done while this disagrees
  on the subset.
- Diffing our Polonius facts against rustc's `-Znll-facts` dump was considered and
  rejected: the facts are indexed by MIR locations and our MIR is not rustc's MIR, so the
  two fact sets cannot be aligned without a lowering-preserving map that would itself
  need testing. The differential harness compares verdicts instead.
- Property: borrowck is deterministic and idempotent (same diagnostics across two runs,
  across statement reorderings that preserve semantics).

## Status: complete (2026-10-19)

Status (2026-10-19): **complete.** `sabiko_borrowck` now runs four checks per body:
mutability and initialisation (Phase 2), move checking and loan checking. Moves
(`moves.rs`): a move-path forest cut at the first `Deref`, a maybe-moved dataflow, and
move-site recovery by a backward walk with dominator-based back-edge detection for the
"in previous iteration of loop" label; rustc's E0382/E0507 wording, deduplicated per set of
move sites (E0406/E0407). Loans (`loans.rs`, `loans/regions.rs`, `loans/facts.rs`): one
origin per reference type in every local, universal origins from the elided signature
(exactly one input reference, else E0416), Polonius facts generated from the MIR (loans,
kills on reassignment, invalidations by conflicting accesses with rustc's shallow/deep
and disjoint-field rules, variable liveness, subset constraints from assignments, calls
and reborrow chains) and solved by `polonius-engine`; errors map to E0408–E0415 with
"borrow later used here" labels found by a forward search over the CFG. Groundwork:
`#[derive(Copy)]` (E0417 when a field is not `Copy`), `&mut` reborrows at coercion sites,
temporary lifetime extension for `let r = &<value>;`, references in struct fields rejected
until Phase 9. Drop elaboration is deferred to Phase 5 (no Phase 3 type has drop glue).
Verification: 35 + 24 + 31 hand-built MIR unit tests, UI fixtures under `tests/ui/borrowck`
(mutability, moves, loans, accepted programs), and the differential harness
(`crates/sabiko_driver/tests/differential.rs`) over `tests/differential/` (40 programs in
`ok_`/`err_` pairs: 13 moves, 20 loans, 7 mutability/initialisation), which agrees with
rustc on every program: both accept the `ok_` files and both reject the `err_` files with a
borrow-family error. Integrating the parallel work found and fixed a dataflow bug (a block
whose entry state equalled the bottom value was never processed). Known gaps carried
forward: two-phase borrows (`v.Push(v.Len())`) wait for methods in Phase 5; comparisons
between references are still rejected; `check_loans` only runs for bodies that reached
MIR, so a signature-elision error inside a body with type errors is reported once the
type errors are fixed.

## Index mentions (#164, decision 96)

Update (2026-11-17), index mentions (#164, decision 96): `let _ = a[i]`, and any pattern
that binds nothing (`let P { .. } = a[i]`, `match a[i] { _ => .. }`, `if let`/`while
let`/`let`-`else` scrutinees), was accepted after `a` was moved or while it was
uninitialised, where rustc reports E0382/E0381 (generated seed 804 failed every nightly
since run 27). rustc reads the indexed place for each bounds check (`FakeRead(ForIndex,
a)` for an array, a fake borrow of `*s` for a slice's length); the borrow checker now
derives those reads from a `PlaceMention` through an index (`Place::index_bases`): the
base must be initialised (E0405) and not moved (E0406), and a slice's length read
conflicts with a live `&mut` of the slice or of the reference holding it (E0411, rustc's
E0503), never with a loan of an element, while an array's conflicts with no loan. Tests:
18 differential programs (`moves/`, `mutability/`, `loans/`: arrays, nested and `*a[i]`
indices, slices through `&`/`&mut`, loops, reinitialisation, `let`-`else`, `match`), the
UI fixture `borrowck/index_mention_reads_base`, and hand-built MIR tests in
`sabiko_borrowck`'s `checks.rs`, `moves.rs` and `loans.rs`. A table of 64 programs
(the issue's, plus deref chains, guards, `while let`, slices under loans) agrees with
rustc's verdict on every row. 2000 generated seeds from base 1 agree with rustc, seed 804
included. After review: the mentions MIR building puts before `&a[i]`, `let ref x = a[i]`,
`m[i][j]`, `*a[i]` and match scrutinees are checked too, which turned "borrow of moved
value" into "use of moved value" for borrows of an element of a moved array; E0406 now
follows rustc's `buffer_move_error` (one error per set of moves, replaced by a later use
unless that use is of a prefix of the reported place), which restores rustc's wording and
spans there and matches rustc's choice of the reported use elsewhere (`&t.0; &t.1;` after
a move reports `&t.1`). A slice `*s` of a local `s: &[T]` has its length read from `s`
(rustc's `copy s`), so diagnostics name `s`, and an uninitialised `&mut [T]` is labelled
`*s`. Second review: the move and initialisation checks walk blocks in rustc's reverse
postorder (`Body::reverse_postorder`), which decides the reported use where several use
the same moves (the `then` branch over the `else`, a loop's body over the code after it)
and the reported first use of an uninitialised local; `(*r).F = v` after `r` moved is
"use of moved value: `r`" (it was "assign to part of"); E0405 names `t.0` for
`t.0[i]`. UI fixture `borrowck/move_error_reported_use` pins these against rustc. Gaps:
#169 (an E0503 label naming the accessed place; E0406 naming the closest move path `t.0`,
`a.V` where rustc names the moved `t`, `a`; no slice length read before a plain read or a
write `s[i] = v` without drop glue, so rustc's "borrow of moved value" wording and second
E0503 are missing; an extra E0405 for a value both maybe-uninitialised and maybe-moved;
an extra E0401 on an uninitialised `Drop` array; all fixed by decision 107) and #170 (`let _ = *s` is E0208 where
rustc accepts; fixed by decision 104).

## Two-phase constructor arguments and error counts (#145, #177, decisions 99 and 101)

Update (2026-11-18), two-phase constructor arguments, one error per escaping loan, and
two-phase borrows that are never activated (#145, #174, #177, decision 101). A tuple
variant's constructor is a call in rustc, so the implicit reborrow of a `&mut` argument
(`let e: E<&mut P> = E::V(m, m.X);`) is two-phase: MIR building lowers a variant
constructor's arguments as call arguments (`coerced_operand(.., true)`), the variant
aggregate is the borrow's one use (the validator accepts it there) and the loan facts
activate the borrow at that statement. A struct literal's fields, a tuple's and an array's
elements stay ordinary borrows, as in rustc (tuple structs are not in the language yet).
A two-phase borrow followed by an argument that diverges (`s.Push(Panic(".."))`, `Use(m,
return)`, `E::V(m, break)`, a `match` whose arms all diverge) has no use, because the call
or aggregate is never built; the validator panicked on it ("used 0 times", #177, also on
`mainline` for methods and calls). As rustc's `TwoPhaseActivation::NotActivated`, it is now
valid and stays reserved; its temporary is never used, so its loan is never live. The loan
reporter now deduplicates as rustc's `MirBorrowckCtxt` does:
- an access once per place and span, for its first conflicting loan. The end of a local's
  storage is keyed by the local, since rustc gives every `StorageDead` of a scope the
  scope's span: `if c { return &a; } &a` for a local `a` is one error. A drop keeps the
  place-and-span key: for a local with drop glue (a `Drop` type, a type parameter) rustc
  reports each path's drop, so the same shape is two errors (E0515 and E0713 in rustc);
- a loan outliving its local once per root local and borrow span, in the same set. A
  `return` checks the loans it ends one by one (rustc's `check_for_invalidation_at_exit`),
  so `(&a, &a)` returning a parameter's loans is two E0414 and `let a = 1; (&a, &a)` one
  (one `StorageDead`). A borrow that was already an error where it was taken is not
  reported again when it escapes;
- the activation of a two-phase borrow of a place whose reservation was an error is not
  reported (rustc's `reservation_error_reported`, replacing the per-loan check), so `V(m,
  m)` is one E0409. Like rustc's (a FIXME there), the set is per place for the whole body,
  so a later, unrelated activation of the same place goes unreported too (`v.Add(v.Get());
  let r = &v; v.Add(1); r.N` is one error, as in rustc; `mainline` gave two);
- errors are visited with blocks in reverse postorder, as rustc visits them, because what
  is reported first decides what is suppressed later. In location order, 8 of 12 programs
  that put such a reservation and activation in two branches, loop bodies, guards or arms
  had rustc's error count wrong (`borrowck/two_phase_reservation_error_order`).

The tables: 109 programs for #145 (variant constructor, generic and plain functions,
associated functions, methods, struct literals, tuples and `Some` in a tuple, each with
`m`, `&mut *m` and `&mut x` arguments followed by a read, a write or a shared borrow,
guards, loops, nested and unsized arguments), 35 for #174 (returns of loans of parameters,
locals, fields, through arrays, structs, variants, branches and early returns), 53 for
#177 (constructors, calls and methods with `return`, `break`, `continue`, `loop {}`,
panics, all-diverging `match`es and blocks that read, borrow or write the place before
diverging), the first review's 190 programs, 12 of them for the visiting order, and the
second review's 137, among them 11 with drop glue escaping on an early exit. Every row
agrees with rustc's verdict and error count, apart from unrelated gaps older than this
change: rustc's E0713 (a borrow of a `Drop` local's field still in use when its destructor
runs) is not modelled, so `let d = D { .. }; (&d.X, &d.X)` is one error where rustc gives
E0515 and E0713, and so is a `match` tail whose three arms return `&d.X` (one drop, three
errors in rustc), and a temporary borrowed `&mut` in a `match` arm inside a guard is E0413
where rustc accepts it. Tests: 11 differential programs (`loans/`, `moves/`),
`run/enums/two_phase_variant_constructor`, `run/enums/two_phase_argument_diverges` and the
UI fixtures `borrowck/return_loans_of_one_parameter`, `return_loans_of_one_local`,
`return_loan_already_reported`, `two_phase_reservation_error_once` and
`two_phase_reservation_error_order`. rustc's E0515 points at the whole returned value,
Sabiko's E0414 at the borrow (older than this change; as rustc since decision 107).

## Diagnostics through indices, move paths, returns and match tests (#169, #150, decision 107)

Update (2026-11-18), borrow-check diagnostics as rustc through indices, move paths,
returns and match tests (#169, #150, decision 107). MIR building now emits rustc's
bounds-check read as a statement, `FakeRead(ForIndex, base)` after each index operand at the index
expression, for every place through an index (read, written or borrowed), instead of the
borrow checker deriving it from `PlaceMention`s; the reads are stripped with the false edges
after borrow checking, so copy forwarding, elaboration and the IL are unchanged. So `s[i] =
v`, `s[i] += v` and `s[i].X` after `s` moved or under a live `&mut *s` report the bounds
check's "borrow of moved value" or E0503 beside the access's, at rustc's spans and with
rustc's "use of borrowed `*s`" label. Move errors name the closest of rustc's move paths
(every local, places assigned, moved or dropped, arrays read by an index): `t` for `t.0.X`
after `t` moved, `t.0` for `t.0[i]`; a field write is "assign to part of" the shortest
moved prefix, "assign of" for a field of a `Drop` type, and a use rustc reports as moved is
not also reported as uninitialised. As in rustc's `get_moved_indexes`, moves from an
earlier iteration of a loop count only when no path from the start reaches the use
uninitialised (after review: `let mut a: P; loop { if c { a = .. } let m = a; }` is E0405,
not a move "in previous iteration of loop"). A write or `&mut` of a binding never initialised is E0405
alone (no E0401). A returned loan of a local is reported as rustc's E0515: "cannot return
value referencing" at the returned value (a tuple, `Some(&a)`, a binding, the whole `e?`)
with "`a` is borrowed here", "cannot return reference to" when the value is the borrow.
The tests of `if let`, `while let` and `let`-`else` sit at the top-level pattern, and a
test reusing an earlier read reads the place again (`FakeRead(ForMatchTest)`), so each
conflicting comparison is reported (#150). UI fixtures `borrowck/index_bounds_check_reads`,
`move_path_naming`, `uninit_and_moved`, `return_value_referencing` and `match_test_spans`
pin each against rustc's output; six differential programs add verdict coverage. Gaps
(wording only, verdicts agree): rustc's "partially assigned binding `a` isn't fully
initialized" for a field write to an uninitialised binding (Sabiko: "used binding"); E0506's
labels ("`s[_]` is assigned to here but it was already borrowed", the borrowed place);
"move occurs because" is a note, not a label at the declaration; "mutable borrow later used
here" in E0502; a `str` match test is rustc's E0502 "cannot borrow `*x`" where Sabiko reads
`x` (E0411); a loan returned from a `match` tail is reported at the arm, not the `match`.

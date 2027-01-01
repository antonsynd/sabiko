# Phase 6: reborrows, loans and coercions

Part of [PLAN.md](../PLAN.md).

## Reborrow or move of a `&mut` (#132, decision 92)

Status (2026-11-11): reborrow or move of a `&mut` decided as rustc does (#132, decision
92). Sabiko reborrowed every `&mut` call or constructor argument, so it accepted `Id(r);
*r += 1;` for `fn Id<T>(x: T)`, `Opt::Yes(r)` and `W { F: r }` of generic types, which
rustc rejects with E0382. The type checker now records a reborrow adjustment at a
coercion site only where the target type is already a reference (`BodyTypes::reborrows`),
and MIR building applies it instead of deciding by itself, at every value position. With
rustc's expected inputs for calls, struct literal hints, the coercion of later `match`
arms to the first and `adjust_for_branches`, the targets are rustc's: of 87 cases checked
against rustc 1.99, all agree but one that needs `impl Tr for &mut u8` (E0107) (arguments of generic and plain functions, methods and
associated functions, turbofish and annotated results, variants and struct literals,
tuples, arrays, `let` with and without annotations, assignments, block tails, `if`,
`match`, `break` values, field, deref and index places). Also fixed, the converse: an
annotated `let x: &mut u8 = { r };` (or `if`, `break r`, a later `match` arm), and
`Take({ r })`, moved `r` where rustc reborrows it. A move into a call's argument now
suggests `&mut *r`, as rustc's E0382 does. Tests: 41 compile-time programs in
`differential/moves/reborrow/`, `run/refs/reborrow_coercion_sites.sabi`, the UI test
`borrowck/mut_ref_moved_into_type_parameter`, the MIR fixture `coercions.sabi`; the
generator writes `let q = r;`, `let q = GenId(r);`, `let q = GenBox { Value: r
}.Value;` and `let q = Some(r).unwrap();` for reference locals, moving a `&mut` one in its
scope model, and `let q: &mut T = GenId(r);` (now and then `(r)`), which reborrows, and
passes `&mut` locals to `GenFirst(r)` plainly.

## Loans through a type's `Copy` impl (#284, decision 127)

Update (2026-12-24), loans through a type's `Copy` impl (#284, decision 127). Using a value
by copy proves its type `Copy`, and an `impl` block whose bounds or header relate the type's
parameters then relates their loans; Sabiko did so for calls only, and accepted a write to
a local that a copy still borrowed. Every copy of a place and every repeat of length above 1
now does, and the origins it relates in a local's type are one origin in the whole body, as in
rustc's NLL. A bound in scope that proves the goal (`where Self: Copy`) relates nothing, here
and for a call's bounds, where it was an internal error (E0900). Sabiko's other constraints
stay location-sensitive (decision 23): it accepts what `-Zpolonius` accepts and NLL does not.
Compared with rustc 1.99.1 on hand-written and random programs, no other difference comes from
a copy. Tests: 56 programs in `tests/differential/copy_bounds` and three unit tests in
`crates/sabiko_borrowck/tests/loans.rs`. Gap: many rounds of copying a field back into its own
value (`p = (p.0, 1)`) with a type of many references that are related check about ten times
slower than before (64 references and 20 rounds take about 6 s in a debug build).

## Calls that cannot return (#189, decision 129)

Update (2026-12-25), calls that cannot return (#189, decision 129). A call whose type has no
values (`fn Fail() -> Void`, `(i32, Void)`, a struct holding one) has no return edge in MIR,
as in rustc, so moves, loans and uninitialised uses after it are no longer reported. This
closes the gap named in the entries on
[matched places](phase-6-never-and-matches.md). Tests: seven programs in
`tests/differential/never` and four in `tests/differential/run/panics`.

## Variables that nothing reads (#301, decision 133)

Update (2026-12-25), variables that nothing reads (#301, decision 133). rustc's MIR uses the
variable of a `let` at the end of its initialiser (`FakeRead(ForLet)`), and mentions the
place a pattern is matched against; Sabiko did so only for `let _ = place;`, so a loan held
by a variable nothing reads was not live there, and `let v = { let a = 1; &a };` or two
`&mut` parameters joined in an unused `let x = if c { p } else { q };` were accepted. MIR
building now emits `FakeRead(ForLet, place)` for every `let` and destructuring assignment
whose value has a reference in its type; it is removed before code generation. Of the
programs compared with rustc 1.99.1, what still differs is what `-Zpolonius=legacy` accepts
too (decision 23), and its form with a parameter, `fn C(mut p: &&i32, q: &i32) { let mut v =
p; p = v; v = &q; }`: each mode rejects that with a check that ignores locations (`next` in
its region errors, `legacy` in what a `return` ends), and they agree on no error. The gaps
#106 and #300 now also show where nothing reads the variable (`let v = { &F()[0] };` is
E0413). `_ = e;` extends temporaries as `let _ = e;` does, which also corrects the order of
drops, also where the assignment is part of another `let`'s initialiser. A value that needs
dropping and is written by the branches of an `if` or `match` no longer panics the MIR
validator where the initialiser is extending: `let (a, _) = if c { (&F(), G()) } else
{ (&G(), F()) };`, or an element, `let p = (if c { .. } else { .. }, 5);`. Still open:
`let .. else`, and a `let` with an or-pattern, extends no temporaries. Tests: 25 programs in
`tests/differential/loans` and four in `tests/differential/run/drops`.

## Well-formed types (#305, decision 132)

Update (2026-12-25), well-formed types (#305, decision 132). A call did not relate the
references inside the instance of a type parameter to the reference around it, so with `fn
F<T>(a: &T) -> &i32` and `r = R { V: &x }`, `F(&r)` did not borrow `x`. The borrow checker
now proves the types of a call's signature and the types the program writes well-formed, as
rustc does, and checks that a type parameter, and an associated type of one (`T::Item`),
outlives the lifetimes this asks of it. A call's types are taken after normalisation, so a
`&I::Item` in a signature holds the loans of the type it stands for. The same change fixes
`&x as &i32`, which lost the loan, and extends a temporary behind such a cast (`let v = &F()
as &i32;`). About 400 small programs and 70,000 random functions agree with rustc 1.99.1 up
to the differences already recorded (#106, #300, decision 23). The comparison operators are
calls in rustc too but relate nothing here; that shows only for `&mut` operands to a tuple
holding references, whose `==` is not supported yet (E0107). Tests: 83 programs in
`tests/differential/well_formed`.

## Least upper bounds and deref coercion (#302, #144, #293, decision 128)

Update (2026-12-24), least upper bounds and deref coercion (#302, #144, #293, decision 128).
`if c { &b[..] } else { b }` without an expected type was accepted without recording the
unsizing, which the MIR validator answered with a panic; the reverse order, and a `&mut T`
before a `&T`, were E0300, as was `&&T` for `&T`. The type checker now merges branches, arms,
elements and `break` values as rustc's `CoerceMany` does and records a reborrow with its
number of dereferences. Also fixed: `let x: _ = { return; };` (E0313), and an array behind
`&` and a block, `if` or `match` where a `&[T]` is expected; an annotated `let` that coerces
its initialiser and destructures or ignores it (`let _: &[i32] = &[1];` panicked), or binds
it by `ref` (accepted; rustc's E0308); and the temporary of `let _ = &F();`, which was
dropped at the end of the statement instead of the block. A by-move binding with a reference
into the same value after the `@` was accepted when the value was a temporary (#312: two live
`&mut`), as the move checker skipped temporaries. Pending obligations are selected
before the elements of a tuple, array or repeat expression meet an expected type that is
still open (`F(s, (a, 1))` with `x: (T::X, i32)`). Checked with a table of rustc
1.99.1 verdicts and random programs; tests in `tests/differential/branches/`,
`run/refs/branch_least_upper_bound`, `run/refs/deref_coercion` and UI
`typeck/branch_lub_twice_adjusted`. Gaps: a `&'static` constant initialised with a `&&T`
(E0315, references in constants), the right operand of an ordering operator (`p < q` with
`p: &T`, `q: &&T` is E0306; the method form is accepted), and invariant lifetimes of a merged
value that is never read (accepted; rustc reports a lifetime error); an annotated `_` does not
read an uninitialised `&T` place; and the temporaries of a `let .. else`, or of a `let` with
an or-pattern, are not extended (E0413, with or without an annotation).

## Drops use what they may read, and three smaller fixes (#339, #322, #329, #330, decision 134)

Update (2026-12-31). Four programs that rustc rejects were accepted, or crashed the
compiler:

- A drop was no use of the references the value holds, so a local that a `D<&T>` borrows
  could be written, moved or dropped before the `D` (#339). Drops now use what the type's
  `Drop` code may read, on the unwinding paths too (decision 134).
- `let _: &T = r;` did not read `r` (#322). The issue said that every annotation makes the
  `let` read its place; rustc does so only for a reference type, whose coercion reborrows
  the place.
- `let z @ (ref mut x, _) = c;` copied `c` to `z` before `x` borrowed it (#329). The parts are
  now bound first when the whole is copied; what #312 did for a moved whole stays.
- A guard that borrowed a by-value binding of type `&mut T` (`z if H(&z)`) failed MIR
  validation (#330): the binding was read through a reborrow of its referent, a `&T`. It is
  now read through a reference to the binding's place, as any other.

Checked against rustc 1.99.1 with tables of 95, 55 and 48 programs for drops, 65 for
annotated `let`s, 46 for `@` patterns and 31 for guards, and with 18,000 random functions
around drops, of which rustc rejects 7,200: the same verdicts and codes. The review compared
another 160,000 random functions and found that a `T: Copy` counted as having drop glue in a
generic body, which made valid programs E0413, and that #329 was open in arms with a guard;
both are fixed. The engine now runs `Algorithm::Hybrid`, which makes bodies without errors
four to five times as fast to check when many references are live. Tests: 50 programs in
`tests/differential/drop_liveness`, 20 in `tests/differential/loans`, the UI test
`borrowck/drop_uses_borrow` and `run/matches/guard_borrows_mut_ref_binding`. Gaps: an
annotated `let y: &T = v` with `v` mutably borrowed is E0411 where rustc reports E0502
(E0408; #347); a `loop` that nothing jumps back to (#348); a function that only leaves by
unwinding (#349); a reborrow through a `&mut` that a dropped value holds (#350); a `&mut`
operand of an ordering operator (#351, fixed with decision 135); and a borrowed temporary in a struct literal (`D { V:
&N { .. } }`, #300) or of a constant (`D { V: &1 }`, #106) lives only to the end of the
statement, so the drop of the `D` is now E0413.

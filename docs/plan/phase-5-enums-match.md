# Phase 5: enums, `match` and patterns

Part of [PLAN.md](../PLAN.md).

## Enums and `match` (#8, decisions 57 to 60)

Update (2026-11-05), enums and `match` (#8, decisions 57 to 60): `enum` items with unit,
tuple and struct variants and explicit discriminants, variant constructors and literals,
`as` casts of fieldless enums, `impl` blocks and `impl Drop` on enums; patterns (literals,
ranges, bindings with `ref`/`ref mut`/`@`, wildcards and `..`, tuple, tuple-variant and
struct patterns, or-patterns) in `match` with guards, `if let`, `while let`, `let`-`else`,
`let` and parameters; exhaustiveness and reachability by a port of rustc's usefulness
algorithm (decision 58). Enums are value types with a tag and one payload field per variant
(decision 57, C#-facing names by decision 59, checked from C# by `tests/interop/enum_layout`);
matches lower to sequential candidates with rustc's guard semantics (fake borrows,
bindings by reference until the guard holds; a guard may move the scrutinee, decision 60),
and drop elaboration follows partial moves into variants behind drop flags and the
discriminant read at the drop (decision 91).
Everything staged in `tests/pending/enums/` landed (30 run-time programs in
`differential/run/enums/`, verdict pairs in `differential/{moves,loans,enums}/`, UI tests
per stage); the generator covers every construct (paragraph below) and mutation testing on
the changed lines leaves only equivalent survivors (the paragraph after). Benchmark
`enums`: Sabiko takes 1.5 to 1.9 times as long as C# in-process and allocates nothing; the
gap is the candidates re-reading the tag where a decision tree (as in rustc) would switch
once. Known gaps (`tests/pending/enums/known_gap/`): reference patterns `&p` and half-open
ranges (since done, #49), primitive associated constants in patterns (since done, #48), `==`
on enums (Phase 6), a match
through `&&T` (`Ref<T>`; since lowered, #11), string literal patterns (with
`&str`, #10), float range patterns (rejected with a misleading message; since supported,
#49), code that patterns
make unreachable was not borrow-checked (rustc's false edges), and an arm that tests a
scrutinee a failed guard moved out was E0406 (rustc tests once); both fixed by #47
(decision 72, update below). Moving a non-`Copy` field out
of a `Drop` enum was reported at the binding (E0418) where rustc reports E0509 at the
scrutinee; since #50 it is reported as rustc does, at the scrutinee, once per moved-from
place (each arm's variant is its own place), with a label at each binding that moves (each
by-value binding records the scrutinee's span, `LocalDecl::match_span`, rustc's
`opt_match_place`). C# still rejects names Sabiko allows side by side in one type (a field
and a method of one name; an enum method named like a payload field or `Tag`).

## Generator for enums and `match` (#8)

Update (2026-11-05), generator for enums and `match` (#8): `sabiko_testgen` declares
enums (unit, tuple and struct variants over primitives, tuples, structs and earlier enums,
some `Copy`, some with an `impl Drop` that matches on `self`, fieldless ones with explicit
discriminants cast with `as`, enum methods, enums in struct fields and tuples) and
generates `match` as a statement, a `let` initialiser and inline, `if let`, `while let`
over a state local, `let`-`else` and destructuring `let`s, with nested variant, literal,
range, or-, `..`, shorthand, `mut`/`ref`/`ref mut`/`@` patterns and guards, on places,
references and temporaries, moving out of the scrutinee where the scope model allows;
every `match` is exhaustive by construction. With the fixes below, 2000 seeds at each of
three bases (1000000, 2000000, 3000000) agree with rustc on all five properties. The runs
found six compiler bugs, all fixed with regression programs: a guard on a match through a reference made the
fake borrow's `&&T` temporary an E0500 (`run/enums/guards_through_references.sabi`), and
so did a guard reading a top-level binding of a `&T` or `&mut T` scrutinee (now a shared
reborrow of its target, `run/enums/guards_on_mut_references.sabi`); a `let` or `let`-`else` with a `ref`/`ref mut` binding did not extend
its initialiser's temporary (a false E0413), and a failing `let`-`else` ran its `else`
before dropping the initialiser's temporaries (`run/enums/if_let/let_else_temporaries.sabi`);
casting a fieldless enum that implements `Drop` was accepted (`ui/typeck/enum_casts.sabi`),
and so was `-(-128i8)`, whose literal rustc reads as `128i8` (only the outer of two
negations counts; `ui/typeck/literal_ranges.sabi`).
The reorder analysis now counts a `ref` binding as taking its scrutinee's address. Gap
found and not fixed: rustc borrow-checks code that patterns make unreachable (false edges
between match candidates, the `else` of an irrefutable `if let`/`let`-`else`) and Sabiko
does not, so an assignment to an immutable binding there is E0384 in rustc only
(`pending/enums/known_gap/unreachable_arms_borrowck.sabi`, seeds 2001893 and 3000551,
where a move in an unreachable arm made a later use an error in rustc only); MIR building
needs false edges. The generator makes no pattern unreachable (the arms before a cover
are guarded, a cover's arms are disjoint, an `if let` or `let`-`else` pattern surely
refutes; a validity test checks that Sabiko reports no unreachable pattern) and skips no
check after a `match`'s first arm or in an `else`. Since #47 (decision 72) MIR building has
the false edges and the generator makes unreachable arms and `else`s again.

## Mutation testing of enums and `match` (#8)

Update (2026-11-05), mutation testing of enums and `match` (#8) on the lines the branch
changed (`docs/TESTING.md`): before the new tests, 81.4% (`sabiko_types`), 88.7%
(`sabiko_mir`), 87.3% (`sabiko_codegen`) and 80.0% (`sabiko_borrowck`), after them
97.3%, 99.1%, 94.5% and 100%, with only equivalent survivors left. The survivors found four
bugs, now fixed: a repeated variant name with explicit discriminants panicked
the type checker, a local as a range pattern bound was accepted and its function never
built (a `MissingMethodException` at run time; E0315 now), `match r.F` through a reference
`r` could omit an uninhabited variant rustc requires, and a pattern with an unresolved path
was also reported as non-exhaustive, refutable or unreachable. A guard may now move the
scrutinee out, as in rustc (decision 60). Gap: an arm after such a guard that tests the
moved scrutinee again is E0406, which rustc accepts (fixed by #47, decision 72: the
program is now `run/enums/move_scrutinee_in_guard_then_test.sabi`). Also noticed:
a float range pattern (`0.0..=1.0`, valid Rust) is rejected as "only `char` and numeric
types are allowed in range patterns", which names `f64` as not numeric.

## Guard fake borrows follow rustc's set (#57, decision 65)

Update (2026-11-06), guard fake borrows follow rustc's set (decision 65, #57): a guard used to
fake-borrow the whole scrutinee, so `let r = &mut p; match p { _ if g => 1, _ => 2 };
r.A += 1;` was E0408 where rustc, whose patterns there inspect nothing of `p`, accepts it
(found by generator seed 5001979 while #11 was written, though older than it). MIR building now
collects rustc's set across every candidate of the match: each place a test reads, the
places before a `Deref` in it, and the places before a `Deref` in each binding's place;
every guard of the match takes all of them, and a match whose patterns test nothing takes
none. The loans are shallow, as rustc's are: they do not cover the places below their own
(a guard may write the payload of an enum whose variant it tested), and taking one is no
access: in rustc it conflicts with no loan, so a guard may write a tested place through a
`&mut` taken before the match (fixed after generator seed 12800375 found that Sabiko made it
a read). A range covering
its whole integer type (`0u8..=255`) now tests and reads nothing, as in rustc. Besides the
false errors, the old borrow missed one rustc error: the guard of `match *v { y if { v =
&b; .. } => .. }` may not retarget `v` (E0510), which Sabiko accepted. Twenty-four programs in
`tests/differential/loans/*guard*` agree with rustc 1.99.1; the MIR fixture
`guard_fake_borrows.sabi` pins the sets. The staged
`tests/pending/refs/known_gap/guard_fake_borrow_of_unread_scrutinee.sabi` is now
`tests/differential/loans/ok_guard_wildcard_scrutinee_mutably_borrowed.sabi`, and the
generator no longer withholds guarded arms from a mutably borrowed or moved scrutinee;
2000 seeds at each of the bases 10600000, 11700000 and 12800000 pass all five properties.

## Guards over a scrutinee reached through a reference (#61)

Update (2026-11-06), guards over a scrutinee reached through a reference (#61, after
decision 65): `match *m { E::A(n) if { m = &z; true } => n, _ => 0 }` printed `0` before
decision 65 and is E0419 since; #61 adds rustc-checked programs for the variant test, a
nested `**mm` (`*mm = ..`) and a tuple field `*t.0` (`t = ..`), a UI test and hand-built
MIR tests (`differential/loans/*match_guard*`, `ui/borrowck/guard_assigns_deref_scrutinee_ref.sabi`).
An access that conflicts with several of one guard's fake borrows (`&mut m` with those of
`*m` and `m`) is now reported once, as rustc does, not once per fake borrow.

## Match borrow checking as rustc's (#47, decision 72)

Update (2026-11-07), match borrow checking as rustc's (#47, decision 72): MIR has rustc's
`FalseEdge` terminator. After each candidate's tests a false edge leads on to its guard and
bindings and, for the borrow checker only, to the next candidate (for the last candidate of
an `if let`, `while let` or `let`-`else`, to the no-match path), so an arm or alternative
after an irrefutable one, and the `else` of an irrefutable `if let` or `let`-`else`, are
borrow-checked as in rustc: assigning an immutable binding there is E0384, a double move
E0382, a move there makes a later use E0382, and a local initialised only in the body of an
irrefutable `if let` or `while let` is possibly uninitialised after it (E0381). Drop
elaboration first turns false edges into `goto`s and simplifies, so that code never reaches
code generation. Within a match each place is now tested once along a path: a discriminant
read, and the value of a place several candidates compare, goes into a temporary that a
later candidate reuses when every path to it made the read. An arm after a guard that moved
the scrutinee out and failed therefore no longer reads it (it was E0406; rustc accepts),
while one testing a place some path has not read yet still reads it, as rustc does (E0382
on both sides). A `match` on an enum loads its tag once instead of once per arm (#51). The
staged `unreachable_arms_borrowck.sabi` became twelve verdict programs in
`differential/{moves,mutability}/*unreachable*`, `*irrefutable*` and `*guard_moves*` (two
of them `ok_`), and `move_scrutinee_in_guard_then_test.sabi` a run-time program in
`run/enums/`. The generator now makes early unguarded arms (sometimes irrefutable, so every
later arm is unreachable), possibly irrefutable `if let` and `let`-`else` patterns, repeated
string literals and unguarded string bindings before the last arm; 1500 seeds at each of
the bases 47000000, 48000000 and 49000000 pass all five properties.

## Let chains (#86, decision 79)

Let chains (#86, decision 79), after the phase: `if let Some(x) = a && x > 0 && let Ok(y)
= F(x) { .. }`, and the same in `while`, were E0100. A `let` is now an expression inside
an `if`/`while` condition, and every one must be an operand of the condition's outermost
`&&` chain (E0102 otherwise, rustc's "expected an expression, found `let` statement");
each binds for the operands after it and for `then`. MIR building gives chains their own
lowering (a lone `if let` keeps its own): one scope for the condition, holding each
`let`'s scrutinee temporaries and bindings through `then`, every other operand branched
on in a scope of its own, and each failure dropping what the condition holds before
`else` or the loop's exit, which is rustc's order on every path, unwinding included. New
programs: nine compile-time ones in `differential/let_chains/` (scopes, moves and borrows
across operands, `mut` bindings, a `while` chain's borrows ending each iteration), five
run-time ones in `differential/run/let_chains/` (drop order on success and on each
failure point, `return`/`break`/`continue` out of a chain, a value-producing chain with
extended borrows, `else if` chains, a diverging scrutinee, three unwinding programs), UI
tests for the rejected shapes, scopes and operand types, and a MIR snapshot. The
generator writes chains in half of its `if let` and a third of its `while let`
statements. 1200 seeds at each of the bases 8600000 and 62000000 agree with
rustc except one: seed 8600015, an older borrow-checker gap the shifted random stream
reached, now #100 (a `match` guard reading the scrutinee while a `ref mut` binding holds
it is accepted). On the way, the generator stopped writing `&mut (d[i])` as an extended
borrow of a temporary (a place borrow; seed 279) and stopped binding a bare `&mut` or
`&mut &mut` local whole inside a loop it was declared outside (a move per iteration; seed
8600601). Open: `if let` guards in `match` arms, which rustc 1.99 accepts (#98), and a
constructor pattern against a `!` scrutinee, E0300 in Sabiko in every pattern position
(#99).

## Match guards bind as rustc does (#100, decision 80)

Match guards bind as rustc does (#100, decision 80): seed 8600015 showed Sabiko accepting
a guard that reads the scrutinee while a `ref mut` binding the arm uses holds it (rustc's
E0503). A matrix of 26 guard shapes found two more of the kind: a guard writing a place a
`ref` binding covers, or a place a by-value binding will copy (E0506). The bindings are
now made before the guard's fake borrows; a `ref`/`ref mut` one takes its arm's reference
then (the guard sees a `ref mut` one through `&&mut`), and a by-value one's reference
lives to the guard's end. All 26 shapes now agree with rustc. New programs: eleven in
`differential/loans/` and a run-time one (`run/matches/guard_ref_bindings`, a failed guard
on one or-pattern alternative before the next binds the same names); a `RefMut` case in
the `guard_fake_borrows` MIR snapshot. 1200 generated seeds at each of the bases 8600000
and 63000000 agree with rustc except one constant-propagation lint, seed 63000676, an older
divergence of #95's kind (a condition that is itself an `if` lets the lint visit a dead
branch), added to #95.

## Patterns against a diverging scrutinee (#99)

Patterns against a diverging scrutinee (#99): `match return 1 { E::A(b) => b, E::B => 2 }`,
`if let E::A(b) = return 1`, a literal pattern, `while let` and let chains were E0300 (the
pattern checked against `!`), while rustc gives the scrutinee a fresh type the patterns
decide. They now follow rustc's `demand_scrutinee_type`, including its exception: with an
explicit `ref` binding the scrutinee's own `!` is matched, so `let E::A(ref b) = return 1
else { .. };`, which Sabiko accepted, is E0300 like rustc's E0308. A `while let` with a
diverging scrutinee had no lowering (it was never type-correct before) and now leaves at
the scrutinee, as `if let` does. New: `run/control/diverging_scrutinee_patterns` and the
UI test `typeck/never_scrutinee_ref_binding`.

## `if let` guards (#98, decision 81)

`if let` guards (#98, decision 81), the last open piece of the edition 2024 pivot (#81):
`p if let q = e && c =>`, which rustc 1.99 accepts, was E0102. A guard is now parsed as a
condition and lowered by the let-chain lowering in a scope of its own; where it holds,
what it holds is handed to the arm and lives to the arm's end, dropped after the arm's
locals and before the pattern's bindings; where it fails, it is dropped before the next
candidate. New: eight compile-time programs in `differential/let_chains/` (the arm's
bindings seen through references, `ref mut` bindings, moves only when the arm is taken),
three run-time ones in `differential/run/matches/` (drop order on every path, or-pattern
alternatives, two unwinding programs) and a MIR snapshot. The generator writes `if let
<literal> = <place>` guards, sometimes followed by `&&` and a comparison. 1200 seeds at
base 66000000 found a generator regression from #86: `stmt_if_let` took its snapshot of
moved locals before generating the scrutinee, so a scrutinee that moved something (an
inline `match sum { .., d => .. }`) left it usable in `else` (seed 66000512); the snapshot
is taken after the scrutinee again.

## Reference, half-open and float range patterns (#49, decision 89)

Pattern gaps (#49, decision 89): reference patterns `&p` and `&mut p` (`&Cell::Value(n)`,
`let &(a, b) = &t;`, in parameters, `if let`, `while let`, `let`-`else`, nested and under
`@`), half-open ranges `a..`, `..=b` and `..b`, and float ranges, all as rustc 1.99 with
edition 2024 has them. A `&` pattern matches a reference of its own mutability without
looking through references (E0300 otherwise), resets the default binding mode, and is
E0337 under a by-reference one where the referent is a reference; MIR matches its
subpattern against the dereferenced place, so a by-value non-`Copy` binding under it is
E0407 (rustc's E0507), `ref mut` through a `&` is E0404 (E0596) and its loans and the
guard's fake borrows are those of `*r`. A half-open range compares its one bound; `..MIN`
is E0332 (E0579), `a..=` E0102 (E0586) and `&0..=5` E0100 ("ambiguous interpretation").
Float ranges compare as floats and use rustc's `F64Range` in the usefulness port: they
never make a match exhaustive, but a literal or range inside an earlier one is
unreachable; a NaN constant in a pattern (also inside a tuple constant) is E0332. A `..`
outside a tuple or tuple-struct pattern (`&..`, a whole pattern `..`, accepted before) is
E0100. Borrow-checker messages no longer name a place rooted in an unnamed local (a
parameter's pattern): "cannot move out of a shared reference", "cannot borrow data in a
`&` reference as mutable", "value" elsewhere, as rustc words them (`describe_any_place`);
a variant field behind a reference is named `r.0`, not `*r.0` (rustc's E0507 says "`r` as
enum variant `Full`"). A parameter's pattern binds from a mutable argument, as in rustc,
so `(ref mut a, b): (i32, i32)` is accepted (it was E0402). `'\0'..` tests nothing. The two staged programs
moved to `differential/run/enums/` with three more (every position of a `&` pattern,
half-open ranges of every integer type and `char`, float ranges with NaN and infinities);
18 verdict programs in `differential/{moves,loans,mutability,enums}/`, one lint program,
nine UI tests and a MIR snapshot. The generator writes half-open ranges (in covers, always
at the open ends of `usize`/`isize`, which it could not cover before), float literal and
range patterns (floats are now scrutinees too) and an explicit `&p`/`&mut p` at the top of
a pattern through a single reference. Moving the generator's draws showed that four
coverage thresholds in `sabiko_testgen`'s validity tests sat above their long-run rates
(measured over 3000 seeds) and had passed on the first 500 seeds by luck; they were set
from those rates. 400 seeds per property at each of the bases 4900000 and 7700000 agree with rustc (verdicts, runs, constant-propagation lints, reorderings).

# Phase 5: tuples, methods and drops

Part of [PLAN.md](../PLAN.md).

## Tuples (#6, decision 52)

Update (2026-10-29), tuples (#6, decision 52): tuple types, expressions, `.0` access
(`t.0.1` split as in rustc) and tuple patterns in `let` and parameters (nested, `_`,
`mut`, annotated) go through every stage. Tuples without references are
`System.ValueTuple` (nested in `Rest` past seven elements), tuples holding references a
generated `ref struct`, both built by `newobj`; `()` parameters, struct fields and tuple
elements are `Sabiko.Runtime.Unit`, lifting decision 35's E0500 for them. Tuple elements
are ordinary field projections in MIR, so moves, partial moves, re-initialisation,
disjoint loans and mutability work on them as on struct fields; tuples of references carry
their loans (`RegionTy::Tuple`) and count for elision. Default binding modes are
implemented for tuple patterns (`let (a, b) = &mut t;` binds `&mut` elements; `mut x`
there binds by value, as in Rust 2021; E0337 since the move to edition 2024, decision 74), and temporary lifetime extension reaches through
tuple elements of a `let` initialiser. All 31 staged compile-time and 16 of the 17 staged
run-time programs agree with rustc; the generator produces tuples (types, literals, element
reads and writes, destructuring by value and by reference, parameters, returns, fields)
and 2000 seeds at each of the bases 1200000, 4400000 and 8800000 agree with rustc
(verdicts, output, panics, determinism, reorderings). A `tuples` benchmark (pairs by value,
`System.ValueTuple` in the C#) runs at 0.99–1.00x C# in process and 1.03–1.05x per launch,
allocating nothing; the other benchmarks did not move beyond noise. Gaps: comparing tuples (`==`, `<`, ...) is
E0107 (the comparison traits are Phase 6; `tests/differential/run/tuples/equality.sabi` since);
destructuring assignment (`(a, b) = (b, a)`) was E0107 too (since #50, decision 70); `&&T` and `&()`, also as tuple elements,
stay E0500 until `Ref<T>` (`known_gap/refs_through_double_ref.sabi`; since lowered, #11); the two-phase
reborrow `Use(m, m.0)` waits for #15; a tuple holding a reference cannot be a struct field
(lifetimes, Phase 9); constants cannot be tuples (E0315; since #50 they can); literal and other refutable
patterns are E0107 until `match`. Pre-existing then: `let _ = place;` read the place where
rustc only mentions it, so Sabiko rejected `let _ = p; Take(p);`; #37 fixed it: the
statement is a MIR `PlaceMention`, a liveness use of the local and nothing else, as in
rustc. The generator does not produce tuples of references, `()` values or tuple
comparisons.

## Methods and two-phase borrows (#7, #15, decision 53)

Update (2026-10-29), methods and two-phase borrows (#7, #15, decision 53): inherent `impl`
blocks (any number per struct, before or after it) hold associated functions, methods
taking `self`, `mut self`, `&self` or `&mut self`, reached as `Type::Name` (two-segment
paths; `Self` and `Self::Name` inside a block) or with method syntax. The type checker
finds a method with rustc's receiver probe for inherent impls (by value, then `&`, then
`&mut` at each auto-deref step; a reference matched by value is reborrowed); path calls
adjust nothing. MIR building evaluates the receiver before the arguments (decision 36:
`c.Plus(Change(&mut c))` passes the old `c`), and a `&self`/`&mut self` method's output
lifetime is `self`'s whatever its other parameters. Every function of an impl block is a
`public static` method of the struct's own value type with the receiver as first
parameter (decision 32's lowering), called directly; the IL of a method call is a plain
`call`, which the JIT inlines as it does any small static method. Two-phase borrows (decision 54) cover rustc's two cases, autoref'd
`&mut self` receivers and the implicit reborrow of a `&mut` call argument: MIR marks them
(`BorrowKind::Mut { two_phase }`), and the loan facts treat them as reserved (a shared
borrow that also conflicts with other mutable loans) until the call activates them. New
codes: E0110 (misplaced `self` parameter), E0210 (duplicate associated function, rustc's
E0592), E0211 (impl for a non-struct, E0390), E0212 (unknown associated function, E0599),
E0213 (`self` outside a method, E0424), E0319 (unknown method, E0599), E0320 (method used
as a field, E0615). All 76 staged programs (50 verdicts, 13 run-time, 11 UI) and the tuple
known gap `ok_two_phase_reborrow_tuple_field` agree with rustc and moved into their
harnesses; `self_type.sabi` included, since `Self` is supported. The generator produces
methods (impl blocks, receivers of every kind, associated constructors, method syntax on
places, references, call results and temporaries, chains, and the two-phase shapes
`v.Add(v.Get())` and `Use(m, m.X)`), which removed its workaround for the implicit
two-phase reborrow; 2000 seeds at each of three bases (2300000, 6100000, 9400000) agree
with rustc on all five properties. A `methods` benchmark (structs with methods in a hot
loop; instance methods on structs in the C#) runs at parity with C# in release builds
(p50 in-process 1.00x, process 1.06x) and allocates nothing; checked builds are 1.23x
in-process, the cost of 64-bit overflow checks through runtime helpers (decision 43) that
checked `fibonacci` shows too, not of the calls. The other benchmarks did not move. Gaps:
associated constants (`tests/pending/methods/known_gap/associated_consts.sabi`, E0107;
since done, #48),
`&&P` and `&mut &mut P` receivers at run time (`known_gap/double_ref_receivers.sabi`: borrow
checking accepts them, code generation still rejects `&&T` with E0500 until `Ref<T>`; since
lowered, #11),
trait impls (Phase 6, with `impl Drop` first, decision 46), generic impls, `self: Type`
receivers, methods on primitives, tuples and references (E0211), methods returning `!`
(`!` cannot be written in a signature yet), and C#-facing instance methods (Phase 8 export
shape). `return.Foo()` parses as a method call on an operand-less `return` (E0319, rustc's
E0599, as `(return).Foo()` already was): `return` and `break` take an operand only when
the next token can begin an expression, rustc's `can_begin_expr` (#50; it did not parse
before).

## Drops (#12, #37, decision 55)

Update (2026-10-29), drops (#12, #37, decision 55): `impl Drop for S { fn drop(&mut self) }`
is accepted for the structs of the file, the only trait impl so far, with rustc's checks
(new codes E0214 target, E0215 duplicate impl, E0216 missing `drop`, E0217 other member,
E0321/E0322 signature, E0323 explicit call, E0324 `Copy` with a destructor, E0418 move out
of a `Drop` type, rustc's E0509, now in the differential harness's borrow family). MIR
building emits a `Drop` at every scope end, early exit and statement end (edition 2021
temporary scopes then, edition 2024's since decision 74: condition temporaries, extended
`let r = &temp`, tail temporaries before the block's locals) and nests cleanup scopes over the blocks where a
panic must drop something. The borrow checker sees those drops (a drop invalidates loans
but is not a use of the references a value holds). Drop elaboration, a new MIR pass after
borrow checking, makes them exact from initialisation dataflow: drop flags where a value
is maybe initialised, per field of plain structs and tuples after a partial move,
`old = move p; p = new; drop(old)` for assignments, and the cleanup scopes' drops at the
points that may panic. Code generation emits drop glue as one static method per type and
each cleanup scope with drops as a `.try`/`fault` region; functions without drops on a
panic path have no exception handling, and the benchmarks' IL is unchanged apart from the
storage markers now removed after copy forwarding. A panic while unwinding aborts as in
Rust (decision 56): cleanup handlers mark the thread, and the entry point's exception
filter, which runs before any handler, fails fast when the mark is set. #37 landed first:
`let _ = place;` is a MIR `PlaceMention`, a liveness use only. All staged programs (26
verdict pairs, 18 run-time programs, 9 UI programs) and both known gaps
(`let_underscore_place`, `panic_in_drop_while_unwinding`) agree with rustc and moved into
their harnesses (the run harness now compares aborts: exit 134 on every platform and the
first panic report); `move_out_of_drop_type` became three E0418/E0509 verdict pairs. The
generator gives half of its non-`Copy` structs an `impl Drop` that prints the struct's name
and a field, never moves out of them, and counts drops as effects when reordering; 2000
seeds at each of three bases (3100000, 5700000, 8300000) agree with rustc on all five
properties. The runs found two compiler bugs and a generator one, all fixed: the reorder
analysis treated a shared reborrow of a `&mut` (`let d = &*m;`) as a read-only alias and
moved a read of the borrowed local past a use of `d`; temporaries were dropped in
declaration order rather than in the order their values were completed (`Make(1).Next();`
dropped `Make(1)` first; `run/drops/temporary_order.sabi`), and, pre-existing since
Phase 4, the backend folded `-C` for a constant `C` holding the type's minimum with
wrapping arithmetic, so a debug build did not panic; MIR building now folds a negated
literal into one constant, as rustc does, and only a constant item is negated at run time
(`run-pass/panics/negate_const_min.sabi`). Gaps: other trait impls (Phase 6);
`std::mem::drop` and `Box`/`String` (Phase 7, decision 48; a by-value function parameter
drops early meanwhile); generic and
`Drop` types holding references (Phase 9: their drop would then be a use); the abort's
standard error after the first report differs from rustc's (.NET's fail-fast message);
Windows' fail-fast exit statuses are mapped to 134 from documentation, not yet observed in
CI; a C# caller catching a panic (Phase 8) must clear the cleanup mark. Performance: the
other benchmarks have no drop glue and stay free of exception handling; the new `drops`
benchmark allocates nothing but runs at about 2.5 times the C# time (p50, in-process,
release and checked). Most of it is one protected region: stripped from the IL by hand,
the program takes 400 ms instead of 920 ms for 10^8 iterations (350 ms with no drops at
all). With it, the JIT copies a struct literal's operand temporary (live in a cleanup
handler) into the aggregate through memory, two 8-byte stores then a 16-byte load, which
stalls store forwarding; building struct literals in place (decision 51 kept
`ldloca`+`initobj`+`stfld`) is the likely fix.

## Drop flags of enum variants (#133, decision 91)

Drop flags of enum variants (#133, decision 91): an enum dropped field by field (it holds a
value on some paths only, or was partly moved) had each variant's fields flagged from the
discriminant when the enum was written, so a write through a reference went unseen: `let r
= if c { &mut E::A(D) } else { &mut E::A(D) }; *r = E::B;` (generator seed 50241), or a
deferred `let mut x;` changed by `f(&mut x)` or a `&mut self` method, dropped a zeroed `D`
at the end of the scope, and an enum filled through a reference leaked its new fields. The
flags now only say "written and not moved out", and each drop of a part inside a variant
reads the discriminant when it runs, also in cleanup handlers, as rustc's open drop does.
The extended temporaries of the report were one route in; the bug was in drop elaboration.
New: `differential/run/drops/extended_enums_written_through` (`if`/`else`, `match`, `if let`,
nested blocks, tuples and arrays of borrows, nested enums, `&`, no drop glue),
`differential/run/enums/{,unwind_}drop_flags_written_through` (all three failed before) and
the MIR fixture `drop_variants`. 400 generated seeds at bases 50000, 7000 and 123456 agree.
After review: `drop_flags_{moves_and_rewrites,nested_and_generic}` (moves, reassignments
and writes in any order and in loops; nested and generic enums, enums in struct fields,
tuples and arrays) joined them, `CleanupDrop::places` makes every pass that walks, counts
or substitutes places see the guards too, and the validator checks each guard's
discriminant against the variant the dropped place selects. Left, as for #51's tag loads:
each part of an open drop reads its enum's discriminant again, and a `fault` handler loads
the tag once per guarded drop; one switch per enum, as rustc's `open_drop_for_multivariant`
makes, would read it once (a size and speed cost only where a drop is already open).

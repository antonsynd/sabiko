# Phase 5: arrays, slices, strings and references

Part of [PLAN.md](../PLAN.md).

## Arrays and slices (#9, decision 61)

Update (2026-11-05), arrays and slices (#9, decision 61): `[T; N]` types with constant
lengths (literals, `const` items, constant arithmetic; constants are now evaluated before
item signatures, so signatures use them, and a local in a length is E0220), array literals
`[a, b]`/`[]`, repeats `[x; N]` (`Copy` operand for `N >= 2`, E0334), indexing through any
number of references with a `usize` index (E0335, E0336), `.len()`, `&[T]`/`&mut [T]` with
unsizing coercions from `&[T; N]`/`&mut [T; N]` at every coercion site and `&mut [T]` to
`&[T]`. MIR has `Index` projections, `Len`, `Repeat`, array aggregates and pointer
coercions; the borrow checker never compares indices (`&mut a[0]` and `&mut a[1]`
conflict, as in rustc), treats an element as part of its array for mutability and
initialisation, and rejects moves out of elements (E0420, rustc's E0508, now in the
differential harnesses' borrow family). Arrays are inline-array value types and slices
spans; every element access checks its index explicitly and panics with rustc's message and
location, in release builds too, before the span's own check, which the JIT then removes in
`while i < s.len()` loops (one compare per iteration, `DOTNET_JitDisasm` checked). Arrays
with drop glue drop their elements first to last, also when one of them panics. Everything
staged in `tests/pending/arrays/` landed: 50 verdict programs in
`tests/differential/{loans,moves,mutability}/`, 24 run-time programs in
`tests/differential/run/arrays/` plus the known gap `arrays_of_enums` (it only needed #8),
14 UI programs in `tests/ui/{typeck,resolve}/`; slice patterns are now E0107. The `arrays`
benchmark (a sieve over `&mut [bool]`, insertion sort over `&mut [i32]`, a 64×64 matrix
product) runs at 0.96x (release) and 0.99x (checked) of C#'s time in process and 1.24x per
launch, allocating only for printing an `f64`. Known gaps (`tests/pending/arrays/known_gap/`):
range indexing and slicing (ranges are not expressions yet), slice patterns, `for` loops,
`==`/`<` on arrays and slices (Phase 6), `const` items of array type (E0315; since
decision 124 they can), slice methods other than `len()`, arrays and slices of references (E0500 then; lowered since
#43, decision 77), and rustc's deny-by-default
`unconditional_panic` lint for constant out-of-bounds indices, which Sabiko did not run
(it had no constant-propagation lints, like `arithmetic_overflow`; both since #44, decision
73): such programs compiled
and panicked at run time. `.get(i)` moved to Phase 6 with `Option` (decision 47).

## Generator for arrays and slices (#9)

Update (2026-11-05), generator for arrays and slices (#9): `sabiko_testgen` declares
`[T; N]` of primitives, tuples, structs (`Copy` or not, with `impl Drop` or not), enums
and arrays, with lengths 0 to 4 spelt as literals or `usize` constants, as locals, fields,
enum payloads, tuple elements, parameters and returns, and `&[T]`/`&mut [T]` parameters,
returns and annotated `let`s coerced from references to arrays; it generates array
literals, `[]`, `[x; N]`, element reads, writes, compound assignments, borrows, method
calls and scrutinees with constant and computed indices (sometimes out of bounds or
overflowing), `.len()` and `while i < s.len()` loops (docs/TESTING.md). With the fixes
below, 2000 seeds at each of three bases (7000000, 8000000, 9000000) agree with rustc on
all five properties. The runs
found four compiler bugs, all fixed with regression programs: `*s` for a slice reference
was E0208 even where it is only borrowed, indexed or measured (`&*s`, `(*s)[i]`,
`(*s).len()`; `run/arrays/slice_places.sabi`); an out-of-bounds index under a borrow
(`&mut a[i]`) or in the initialiser of a `let` with a `ref` binding panicked at the `&` or
the pattern instead of at `a[i]` (`run/arrays/index_out_of_bounds_borrow.sabi`,
`index_out_of_bounds_ref_binding.sabi`); `[x; 0]` dropped `x` at the end of its statement
instead of at once (`run/arrays/drops_zero_repeat.sabi`); and a failing `let`-`else` with a
`ref` binding left its initialiser's cleanup scope open, so a value with drop glue made in
its `else` block crashed MIR building (`run/enums/if_let/let_else_ref_binding_return.sabi`,
not specific to arrays). The generator leaves out the known gaps (slice patterns, ranges,
array comparison, arrays of references, `for` loops).

## Mutation testing of arrays and slices (#9)

Update (2026-11-05), mutation testing of arrays and slices (#9) on the lines the branch
changed (`docs/TESTING.md`): before the new tests, 75.7% (`sabiko_types`), 83.3%
(`sabiko_mir`), 82.0% (`sabiko_codegen`) and 65.2% (`sabiko_borrowck`), after them 100%,
98.8%, 96.6% and 91.3%, with only equivalent survivors left. The survivors found three
bugs, now fixed: `let s: &[_] = &a;` panicked the compiler (the coercion's target kept the
unresolved `_`), and two bounds checks were lost, so an index out of bounds did not panic:
an element read whose value is discarded (`a[i];`, deleted by copy forwarding) and the
read of a `()` element. Also noticed, and fixed: E0420's note named an element behind a
reference `*s[_]` where rustc writes `s[_]`.

## Strings and range slicing (#10, decision 62)

Update (2026-11-05), strings and range slicing (#10, decision 62): ranges `a..b`, `a..`,
`..b`, `..`, `a..=b` and `..=b` parse as the whole index of `e[...]` (elsewhere E0107;
range values need `Range<T>`, Phase 6). Indexing a `&str`, an array or a slice by a range,
through references, is a `str` or `[T]` place that can be borrowed (`&s[1..]`, `&mut
a[..2]`), indexed (`a[1..][0] = 5`) or measured (`s[2..].len()`). MIR lowers it as rustc
lowers its `Index::index`/`IndexMut::index_mut` call: a borrow of the base (mutable where
the place is written, borrowed `&mut` or bound `ref mut`; not two-phase), unsized from an
array, then the bounds, then the new `Rvalue::Subslice`, whose reference borrows what the
base does, so the borrow checker needed no new rule. The backend checks the bounds inline
in rustc's order and slices the span; a failure panics with rustc's message ("start byte
index 7 is out of bounds for string of length 5", "range end index 9 out of range for
slice of length 5", ...) located at the `[`, as rustc locates its `Index` call, in release
builds too. `.len()` works on `&str`, the six comparisons on two `&str` (runtime
`Str.Equal`/`Str.Compare`, by UTF-16 code unit), and string literal patterns in `match`,
`if let`, `while let` and `let`-`else` (the usefulness port already handled them).
Strings stay UTF-16: lengths and indices count code units where rustc counts UTF-8 bytes,
so the corpora keep strings ASCII. Also fixed: a string literal holding a NUL was cut short
there by `ilasm`; it is emitted as a `bytearray` now (`run/strings/len`). Everything staged
in `tests/pending/strings/` landed and agrees with rustc: 39 verdict programs in
`tests/differential/{loans,moves,mutability}/` (among them `&mut a[a.len() - 1..]`, E0502,
the borrow being taken before the bounds), 48 run-time programs in
`tests/differential/run/{strings,arrays}/` (every panic message and location), 9 UI
programs in `tests/ui/{parse,typeck}/`. Known gaps: range values (`let r = 1..3;`),
comparing `str` places (`*s == *t`, E0208) and `&&str` operands (E0500 until #11, since
lowered), `&str`
in structs and enums (lifetimes, Phase 9) and arrays (since #43, decision 77), and every other `str` and slice method (`chars()`,
`is_empty()`, ..., #45).

## Generator for strings and range slicing (#10)

Update (2026-11-05), generator for strings and range slicing (#10): `sabiko_testgen`
generates `&str` locals, parameters and returns (`fn F(s: &str) -> &str` by elision),
ASCII string literals with escapes, range places of strings, arrays and slices in all six
forms with constant and computed bounds (sometimes out of range, reversed or overflowing:
about 3.5% of borrow-clean programs end in a slicing panic), borrowed, indexed, measured,
sliced again and walked in loops, `.len()` and the six comparisons of `&str`, and `match`,
`if let`, `while let` and `let`-`else` on strings (docs/TESTING.md). 2000 seeds at each of
three bases (10000000, 11000000, 12000000) agree with rustc on all five properties. The
runs found two compiler bugs, neither specific to strings or ranges and both older than
#10, which the generator avoids with TODOs (#54): while unwinding, an evaluated operand with drop
glue of a block's tail is dropped after the block's locals instead of before them (`let a
= D { .. }; G { A: D { .. }, B: 10 / k }`), and an evaluated call or aggregate operand with
drop glue is dropped after a later operand's statement temporary instead of before it
(`Use(D { .. }, Get(&D { .. }, 0))`). Both look like an operand dropped in an enclosing
temporary scope rather than its own. They also found three generator bugs, fixed. Both
compiler bugs are fixed (decision 71): an operand with drop glue goes into a scope of the
call, aggregate or assignment that consumes it, as in rustc, and the generator's TODOs are
gone (`tests/differential/run/drops/unwind_tail_operand.sabi`,
`unwind_operand_temporary.sabi`). With the shapes generated again, 2000 seeds at each of
the bases 12000000, 17200000 and 22000000 agree with rustc; base 12000000 found one more
case of the same kind in destructuring assignment (seed 12001627,
`unwind_destructuring_assign_place.sabi`), fixed too.

## Mutation testing of strings and range slicing (#10)

Update (2026-11-05), mutation testing of strings and range slicing (#10) on the lines the
branch changed (`docs/TESTING.md`): before the new tests, 77.8% (`sabiko_types`), 90.7%
(`sabiko_mir`) and 91.7% (`sabiko_codegen`), with `sabiko_parser` and `sabiko_borrowck` at
100%; after them 100% everywhere but `sabiko_codegen`, whose two survivors are
equivalent. Among the killing tests: slicing is a point that may panic for drop
elaboration (`run/strings/drops_unwind_slice`).

## Comparisons borrow their left operand (decision 63)

Update (2026-11-05), the last comparison verdict gap (decision 63): rustc's
`PartialEq::eq(&r, ..)` borrows the left operand's reference *itself*, so
`r == { r = &y; r }` is E0506 there and was accepted here. MIR building now adds a shallow
fake borrow of a left place operand (`&fake shallow r`), mentioned once the right operand
ran; it conflicts with writes, moves and mutable borrows of the place and its prefixes, not
with accesses through it (the reborrow `&*r` checks those), and emits no code, so the IL of
every run-pass, run-time differential and benchmark program is unchanged but for local
names. `&str` operands, which are copied rather than reborrowed, get it too
(`s == { s = "b"; s }`). Twenty `tests/differential/loans/*compare*` programs agree with
rustc 1.99.1. No known comparison verdict gap remains.

## References to references and to `()` (#11, decision 64)

Update (2026-11-05), references to references and to `()` (#11, decision 64): `&&T`,
`&mut &T`, `&mut &mut T` and deeper chains are lowered with two wrappers generated into
the module, ``'Ref`1'<byreflike T>`` and ``'RefMut`1'<byreflike T>``, `readonly ref
struct`s holding one `initonly !T&` field `Value`. A reference local that a borrow takes
the address of is declared as its wrapper (a borrowed reference parameter is copied into
one on entry), every reference element of a tuple is a wrapper field, and the referent of
a `&&T` is therefore a wrapper: a read is `ldfld Value` on its address, a write (a
retarget through `&mut &T`) stores a new wrapper. References nobody borrows stay bare
managed pointers, so programs without `&&T` compile to the same IL as before; `&&str` and
`&&[T]` point at the span value and need no wrapper. A `&()` (or `&&()`) is lowered as
`()` is: no storage, `Unit` as a parameter or tuple element, `void` as a return. MIR
already dereferenced comparison operands, so `&&T` and `&&str` comparisons needed no new
lowering (the shallow fake borrow of a compared reference, decision 63, is a `&&T`
temporary too, but emits nothing and gets no slot); the three known gaps staged by #6, #7 and #8 (`&&` receivers, a match through
`&&Enum`, auto-deref through `&&(..)`) now run. Everything staged in `tests/pending/refs/`
outside `known_gap/` landed and agrees with rustc: 27 run-time programs in
`tests/differential/run/refs/` and 23 verdict programs in
`tests/differential/{loans,moves,mutability}/`. `tests/interop/ref_wrappers` builds
`Ref<int>`, `Ref<Ref<long>>` and `RefMut<int>` in C# and passes them to Sabiko; C# cannot
read `Value` (CS0570), so wrappers are opaque to it. The generator produces double
references in about 45% of borrow-clean programs (docs/TESTING.md); 2000 seeds at each of
the bases 4000000, 5000000 and 6000000 agree with rustc on all five properties. They found
two borrow-check divergences, both fixed since: `&mut m` was rejected while a reborrow
through `m`'s shared deref lived (`let d = &*m; let a = &mut m;`, accepted by rustc
because a loan behind a shared reference does not conflict with `m` itself; #56, decision
69), and a guard fake-borrowed a scrutinee no pattern reads (`match p { _ if g => .., _
=> .. }` while `p` is mutably borrowed; older than #11; #57, decision 65). Known gaps (#58 unless noted): deref
coercion (`&&i32` to `&i32`, E0300), `'static` promotion of `&7` retargeted through `&mut &i32` (#106), explicit lifetimes on double
references (Phase 9), and arrays and slices of references (since #43, decision 77). Mutation testing of the
changed codegen lines (docs/TESTING.md) caught 91 of 98 viable mutants before the new tests and 94 after them;
the 4 survivors are equivalent, and the killing tests found no bug.

## Arrays and slices of references (#43, decision 77)

Arrays and slices of references (#43, decision 77): `[&T; N]`, `[&mut T; N]`, `[&str; N]`,
`&[&T]`, `&mut [&mut T]`, `&[&str]` and arrays of tuples and slices holding references are
lowered. An element that holds a reference is stored as a reference place is (decision 64:
a reference in its `Ref<T>`/`RefMut<T>` wrapper, a span as it is), the array is the same
inline array marked as a `ref struct`, and a slice of such elements is a generated
`Slice<T>`/`SliceMut<T>` view with the span's members, since `Span<T>` cannot hold a `ref
struct`; both were checked in IL on .NET 10 first (decision 64 had assumed an inline array
could not hold one). The staged `arrays_of_references` moved to `differential/run/arrays/`
with six more programs (slices of references as parameters, sub-slices, repeats, nested
arrays, `&&T` and tuple elements, drops through unwinding, and the bounds and range
panics), all agreeing with rustc; `*a[i]` now locates its bounds check at `a[i]`, as rustc
does. The generator writes elements of temporary arrays of references (`["a", s][i]`, `[&x,
&*r][i]`, `[a, b, c][1..][k]`); arrays and tuples of references as locals and parameters
are #92. Its first sweep found a generator bug (a `&mut` local given where a shared
reference was wanted mixed the element types, seed 7000161). Nightly run 23's fuzzer found
a type checker bug from #87: an operation on a diverging variable decided after its result
was used (`let r = y + 1; let _: i64 = y;` with `r` returned as `i32`) was accepted and
built ill-typed MIR; it is E0300 now (`typeck/never_operand_result_used_first`).

## Coercions at block tails and through `&` (#94)

Coercions at block tails and through `&` (#94): a block or `if` whose tail an unsizing
coercion changed kept its own type (`&[i32; 2]`), so as an element of a coerced tuple or
array, or as a call argument, it was lowered into a temporary of that type and failed MIR
validation (a debug-build panic; `({ &a }, 1)` as `(&[i32], i32)`, `F({ &a })`, `[{ &a }]`);
it now has the coerced type, as a `match` already had. And an array literal borrowed where
a `&[T]` is expected now has `T` elements (rustc's rvalue hint), so `let c: &[&[i32]] =
&[&[1, 2], &[3]];` is accepted instead of E0300. New: a run-time program
(`run/arrays/coerced_block_and_nested_elements`) and a `CoercedTails` case in the
`arrays_coercions` MIR snapshot.

## Generator coverage of aggregates of references (#92)

Generator coverage of aggregates of references (#92, in part): `[&T; N]`, `&[&T]`, `(&T,
U)` and `[&mut T; 2]` locals of primitive referents, in a block of their own (read,
written through, sliced, destructured). 1200 seeds at each of three bases found two older
constant-propagation lint divergences: the lint computed with an `f32` literal's `f64`
value (`(100.0f32 / 0.001f32) as u32` was 100000, rustc's 99999; fixed, with
`differential/lints/ok_f32_constants`), and #109 (a string-literal arm after a failed guard
is visited, as rustc's tree does not), and one older generator gap: a range of a range
whose bounds moved something was still measured, which repeats the base's text and moved
it twice (seed 69001088). Parameters of these types, longer-lived locals and `&str`/`&&T`
elements remain open under #92.

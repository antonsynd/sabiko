# Phase 6: `Clone`, the comparison traits, derives and operators

Part of [PLAN.md](../PLAN.md).

## The comparison traits in method form (#117, decision 126)

Update (2026-12-24), the comparison traits in method form (#117, decision 126):
`PartialEq`, `Eq`, `PartialOrd`, `Ord` and `Ordering` in `library/core/cmp.sabi`, their
impls for the language's types as rules of the solver, and their calls lowered at
monomorphisation. The operators keep their own path until a later part. Gaps (those of
tuples, derives, `Option` and `Result` are closed by decision 131 below): `Ord::max`, `min` and `clamp`
need `where Self: Sized`; a block for `PartialEq<str>` is E0107. Compared with rustc 1.99.1 (verdict, and output and
exit code of the programs that run): 207 hand-written programs, where eight differ, each a
gap above or an older one (an argument `&&T` was not coerced to `&T`, since fixed, decision
128; a `where` clause on a
type other than a parameter; #285), and the bounds and the methods `eq`, `lt` and `cmp` for
every pair of 49 types, 12103 cases, where 74 differ, all by that missing coercion. The
operand of a reference is checked after selection, against what a pending bound decides of
its type (54 forms of operand, each through a method and a bound, agree with rustc:
`traits/ok_reference_operand_forms`, `run/traits/reference_operand_after_selection`,
`ui/typeck/reference_operand_forms`). Tests:
`tests/differential/comparisons`, `tests/differential/run/comparisons`,
`tests/ui/typeck/comparison_traits.sabi`, a table of
the built-in impls in `sabiko_types::traits`, MIR and IL snapshots, and comparisons through
the traits in generated programs.

## Bodies for the built-in and derived `Clone` (#117, decision 122)

Status (2026-12-24): bodies for the built-in and derived `Clone` (#117, second part,
decision 122). `sabiko_mir::shims` builds the `clone` of a struct, an enum, a tuple or an
array when monomorphisation reaches it: each field cloned through its own `clone`, in
rustc's order, the ones before it dropped when it panics. Before, the `clone` of a type
that is not `Copy` was E0500 and that of any `Copy` type a copy, which was a miscompile:
`(C { V: 1 }, C { V: 2 }).clone()` skipped a hand-written `clone` of a `Copy` struct `C`,
and so did arrays, generic derives, and derives with `Copy` written by hand or after
`Clone`. A derived `Clone` whose field is not `Clone`, and a trait derived twice, were
accepted and are errors now. Every rule was checked against rustc 1.99.1 with programs
that print each clone, drop and panic. Tests: `tests/differential/run/clone/`, four
programs in `differential/traits` and two in `differential/loans`, UI tests
`typeck/derived_clone_fields` and `codegen/clone_large_array`, `sabiko_driver`'s
`shims` (the validator and the borrow checker over the shims of a table of types),
MIR and IL snapshots, and the generator, whose types now all have `Clone`, some with a
`clone` that prints. Gaps: the `clone` of an array of more than 32 elements that does more
than copy (E0500, #288; a loop needs a cleanup that drops the first `n` elements); a
`drop` that panics while unwinding aborts at once, where rustc first drops the rest of the
array or struct (#281, older than this change). A panic in a field's `#[track_caller]`
`clone` is located at the derive, or in the prelude for a tuple or an array
(`run/clone/location_*`). Fixed on the way: `PrintLine(s)` for an `s: &&mut str` copied
the `&mut str`, which the MIR validator rejects with a panic
(`run/strings/print_mut_str_through_references.sabi`).

## Derived comparisons and comparisons of tuples (#117, decision 131)

Status (2026-12-24): derived comparisons and comparisons of tuples (#117, decision 131).
`#[derive(PartialEq, Eq, PartialOrd, Ord)]` on structs and enums implements the traits,
`Option`, `Result` and `Ordering` derive them, and the methods of tuples run; their bodies
are shims like `clone`'s, built when used. A derive beside a block of the same trait that no
type shares was E0215 for `Clone` and is accepted. Compared with rustc
1.99.1: the verdicts of 747 hand-written cases and 4600 random programs, and the output and
exit code in debug and release of 1972 random programs whose methods print, ILVerify clean,
without a difference. With the evaluation of decision 130, the verdicts of 2250 programs with
a derive beside a block that has nested bounds, and of 700 that keep or end a loan through a
derived impl, agree too, but for syntax not supported yet; so do 968 programs with a block for
a type that holds a foreign one (coherence). Tests:
`tests/differential/comparisons` (21 programs), `tests/differential/run/comparisons` (8
programs, whose types print each call), `tests/ui/typeck/derived_comparisons.sabi`, a table
of types in `sabiko_driver`'s `shims`, MIR and IL snapshots, and the generator, whose types
all derive the traits or implement them with methods that print. Gaps: `==` and `<` on
derived types, tuples and arrays stay E0306 or E0107 until the operators go through the
traits; `Ord::max`, `min` and `clamp`, and `#[derive]` of `Debug`, `Default` and `Hash`
(E0107), are missing; with a derive that conflicts with a block, a missing supertrait is
reported too, where rustc stops at the conflict. An argument `&&&T` for an operand `&&T`
whose type is still open is not coerced, as before. When fields may hold references (Phase
9), `eq` has to compare a `&i32` field with the scalars, first (`is_scalar_name`).

## Forwarding borrows, groundwork for the comparison operators (#117)

Status (2026-12-31). Copy forwarding (decision 51) also replaces the read through a shared
reference that is read once: after `t = &p`, `copy (*t).F` is `copy p.F`, and after `t =
copy r` it is `copy (*r).F`, under the conditions it had for copies. It puts a constant
into its one use and deletes unread constants and borrows. A comparison trait's method
called on two references, `a.eq(b)` or `a.eq(&b)`, compiles to the IL of `a == b`, which
became shorter itself, as did derived `clone` and `eq` and `len()`. So the comparison
operators can become calls of the traits' methods, as in rustc, without longer IL for
references and strings. That a place is borrowed does not suffice for the conditions: `q`
may be assigned while `*q` is borrowed. The pass applies all candidates of one walk instead
of counting the mentions again after each: 2000 comparisons in one function compile in a
third of the time.
Tests: unit tests of `forward`, `run/comparisons/operand_reassigned_after_borrow`.

## Comparison operators through the traits (#117, decision 135)

Status (2026-12-31): `==`, `!=`, `<`, `<=`, `>` and `>=` work on every type that implements
`PartialEq` or `PartialOrd`: structs and enums, type parameters with a bound, tuples, arrays,
slices, `str` and `()`, and with a right operand of another type (`impl PartialEq<Meters>
for f64`). The type checker selects the trait as rustc does, MIR building calls its method on
two borrows, and only two scalars are compared by an operator. This removed the special rules
of comparisons for references, `!` operands and operands still open.

Checked against rustc with a table of 1,241 small programs: the verdicts differ only where a
feature is not supported yet (a `where` clause on a type other than a parameter, a `Rhs` that
is a reference or unsized, `if` and references in constants) and for a shift whose result is
compared before its operand is known (#160). Three programs that waited for this landed in
`tests/differential/run/{tuples,enums,arrays}/`; the new ones are in
`tests/differential/run/operators/` and `tests/differential/comparisons/`. Generated programs
compare aggregates, `str` places and operands of two types by operators, and the reordering
test knows that such a comparison may print. Closes #351 (a `&mut` operand is reborrowed) and
#244, and the comparison halves of #160 and #194 (`*s == *t` and `s[..2] == t[..2]` run).

A fuzzer that writes one random comparison per function (operands of 40 types, valid and
nearly so) found no difference from rustc in 10,500 functions in the end. Before that it found
two about `!`: a `return` where an unsized value is expected (`*s < return`, or a local that
turns out to be a `str`) was accepted and is E0208, and `!` compared with an operand still open
(`(return) == Mk()`) was E0313 and is accepted.

Not done: arithmetic operators through `Add` and the like (since done, decision 136), and the
`op=` traits (#117). A comparison other than of two scalars is not allowed in a constant
(E0315), as in rustc.

## Arithmetic operators through the traits (#117, decision 136)

Status (2027-01-01): `+`, `-`, `*`, `/`, `%`, `&`, `|`, `^`, `<<`, `>>` and the unary `-` and `!`
work on every type with an impl of `Add`, `Neg` and the other traits of `std::ops`, which the
prelude now has (`library/core/ops.sabi`): on the program's types, in generic code (`T: Add`
gives `t + u` as a `T::Output`), with a right operand of another type, and on references to
primitives (`a + &b`, `-&x`). Type checking is one function for the comparisons and these, as
in rustc, and the "open operations" remain only for compound assignment (since gone, decision
137).

Closes #160 (the result of a shift was known too early), #207 (`v = 1u8 + v` decided `v`), #236
and #243 (several reports for one rejected operator), and the unary half of #253, except for
a block operand (`-{ n }`).

Checked against rustc with a table of 177 small programs; what differs is a feature not
supported yet (a reference in an impl's header), the block operand of #242 and #253, and
programs where rustc reports two errors for one mistake. A fuzzer with one random operator
expression per function, on types with and without impls, found six differences in its first
13,500 functions, all one bug: a branch of an `if` under a unary operator was checked
against the type of an unannotated `let`. It found none in the next 22,500. Generated programs
use the operators of a type of their own, of a type parameter and on references; they found
that `*(1 << x)` did not wait for the operator's type.

Tests: `tests/differential/arithmetic/`, `tests/differential/run/operators/`, the UI tests
`typeck/operator_traits`, `operator_error_counts` and `const_operator_calls`, and the MIR and
IL fixtures `operator_traits`. Compiling an empty program takes about 1 ms longer in a debug
build of the compiler, for the twelve traits.

Not done: the `*Assign` traits (since done, decision 137).

## Compound assignment through the traits (#117, decision 137)

Status (2027-01-01): `+=`, `-=`, `*=`, `/=`, `%=`, `&=`, `|=`, `^=`, `<<=` and `>>=` work on
every type with an impl of `AddAssign` and the other `*Assign` traits, in generic code (`T:
AddAssign`), and on a primitive with a reference on the right (`n += &m`). The place is
borrowed in two phases, so `v += v.X` is accepted. The open operations, which the type checker
kept beside the obligations, are gone.

Checked against rustc with a table of 204 small programs: what differs is syntax and impl
headers not supported yet, and two errors for one mistake. A fuzzer with a random compound
assignment per function (on locals, fields, elements and through references, with a right
operand that reads, writes or moves the place) found no new difference in 40,800 functions, of
which 10,000 also ran. Generated programs assign to the program's structs, to a local of a
generic type, to a type parameter, and to primitives with a reference on the right.

Tests: `tests/differential/compound_assignment/`, `tests/differential/run/operators/`, the UI
tests `compound_assignment` of `typeck` and `borrowck`, and the MIR and IL fixtures
`operator_traits`.

## The operators benchmark (#117)

Status (2027-01-02): the `operators` benchmark (`benchmarks/README.md`) covers the arithmetic,
comparison and compound assignment traits and generic arithmetic. In process each of its two
loops takes about as long as the C#'s, and nothing is allocated. The p50 ratio of a local run
was mostly 0.98x to 1.11x, with outliers from 0.79x to 1.28x: the shared machine's speed
changed during the runs, by as much for `lcg_hash`.

Not done: the mutation scores of the operators and of associated types in bounds.

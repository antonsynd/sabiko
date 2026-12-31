# Phase 5: lints, constants, temporaries and edition 2024

Part of [PLAN.md](../PLAN.md).

## Constant-propagation lints (#44, decision 73)

Update (2026-11-07), constant-propagation lints (#44, decision 73): rustc's deny-by-default
`arithmetic_overflow` and `unconditional_panic` are now E0600 and E0601, reported when code
is generated, as rustc does, and allowed with `sabikoc -A <lint>` (run-pass programs that
overflow on purpose say `//@ allow: arithmetic_overflow`). `sabiko_mir::lint` ports rustc's
`KnownPanicsLint` onto Sabiko's MIR; where the two MIRs differ, MIR building moved closer to
rustc's (conditions, guards and the left operand of `&&`/`||` are control flow rather than
a `bool` temporary; `4..=4` is one test; literal tests order their edges as rustc's switch)
and the walk carries facts from switch edges so that a test a candidate repeats is decided
as rustc's decision tree decides it. A new generated-program property builds each program
with rustc with both lints denied: over 10000 seeds at four bases (1, 1000000, 12000000,
47000000) Sabiko reports no lint rustc does not, and misses at least one of rustc's in 34
programs; the hand-written corpus (`tests/differential/lints/`, `tests/ui/lints/`, checked
by `crates/sabikoc/tests/const_lints.rs`) agrees exactly. Gap: those misses, all where
Sabiko's MIR walks in another order than rustc's or keeps a value rustc's drops a block
earlier (documented in decision 73). Found on the way: `(_, _) = (x, [])`, which rustc rejects
(E0282, the type of `[]` is not inferred; generator seed 1002197), passed Sabiko's type
check and hit an internal error in MIR building; it is now E0313 on the `[]`, and the
generator writes a value assigned to `_` with a type of its own (#78).

## Edition 2024 (#81, decision 74)

Edition 2024 (#81, decision 74): the language and every rustc oracle moved from edition
2021 to 2024. Tail-expression temporaries are dropped before the block's locals (#82),
`if let` scrutinee temporaries before `else` (#83), `mut`/`ref` bindings under a
by-reference default binding mode are E0337 (#84), and the never type falls back to `!`
(#85). Two differential programs that tested 2021's by-value `mut` binding were removed
(now UI tests), and new ones pin 2024's drop order and the tail temporary that can no
longer escape its block. Temporary lifetime extension through a block's tail (#88, both
editions) and let chains (#86) landed later (decisions 78 and 79).

## Operands of type `!` (#87, decision 75)

Operands of type `!` (#87, decision 75): `1 == return true` was accepted, because the type
checker coerced a `!` operand to the other operand's type; rustc rejects it in every
edition (no `i32: PartialEq<!>`). Operators now judge `!` operands as rustc's trait
selection does (SPEC 11.2, Operators); 92 of 93 probe programs over every operator agree
with rustc (the other compares tuples, not yet supported;
`tests/ui/typeck/never_operands.sabi`, `differential/never/ok_never_operands.sabi`).

## Associated constants (#48, decision 76)

Associated constants (#48, decision 76): `const` items in inherent `impl` blocks of structs
and enums, reached as `Type::Name` and `Self::Name` in expressions, patterns, array lengths
and other constants, and the primitive types' constants (`i32::MAX`, `u8::BITS`,
`f64::EPSILON`, `f32::NAN`; `char::MAX` is E0318 by decision 31). An impl constant is a
`DefKind::Const` member like an associated function is a `DefKind::Fn` one, so the constant
evaluator, patterns and MIR treat it as any `const` item; a primitive one gets a definition
of its own the first time it is used, typed and valued from a table. The two staged
programs moved to `differential/run/` with six more, the UI tests
`resolve/associated_consts` and `typeck/associated_consts` agree with rustc line for line
(but `char::MAX`, and a cycle reported where it closes), and the generator writes the
boundary of an integer type as `T::MIN`/`T::MAX` half the time. That found a bug as old as
constant patterns: a constant pattern looked through a reference like a literal, so
`match &mut k { Z => .. }` was accepted (rustc: E0308, constants do not adjust); it is E0300
now (`typeck/const_patterns_through_refs`). Sweeps of 400 seeds at bases 1, 3000000 and
52000000 agree with rustc.

## Temporary lifetime extension (#88, decision 78)

Temporary lifetime extension (#88, decision 78): the operand of `&` in any of rustc's
extending positions of a `let` initialiser now lives as long as the bindings: the tail of
a block (`let r = { &Make(1) };`), the branches of an `if`/`else` or `if let`, the arms of
a `match`, the elements of a tuple or array, and the operand of an extending `&` (`let d =
&&&x;`, #58's second item; its staged program moved to `differential/run/refs/`). Before,
only `let r = &<rvalue>;` and tuples of such borrows were extended, and every other case was
E0413. A temporary extended under a block, `if` or `match` is declared, with its cleanup
scope, before that expression, so cleanup scopes still nest with one entry; one written on
a single branch gets a drop flag. New programs: ten compile-time `ok_`/`err_` ones in
`differential/loans/` (including the non-extending positions: a `break` value, a call
argument, an assignment, a block's local), six run-time ones on drop order and unwinding
in `differential/run/drops/`, `refs/` and `arrays/`, and a MIR snapshot; the generator
writes `let r = { &e };`, `if c { &a } else { &b }` and `match` forms in about half of its
programs. 1000 seeds at each of the bases 1, 8800000 and 61000000 found a reordering-analysis
bug (an extended temporary with drop glue swapped past a panicking statement, seed 8800445;
a borrow of a value with drop glue now counts as an effect) and two older lint
divergences, now #95 (a `match` arm a known variant rules out is still visited when a
pattern has `..`, seeds 8800051 and 8800299); everything else agrees with rustc. Two older
coercion gaps found on the way are #94 (an unsized block element of a coerced tuple fails MIR validation, and
`&[&[1, 2], &[3]]` as `&[&[i32]]` is E0300).

## Lints Sabiko reported and rustc did not (#95)

Constant-propagation lints Sabiko reported and rustc did not (#95). Two causes, both in
which locals hold values. A borrow in an arm an earlier arm subsumes (`Waiting(_, ..)`
before `Waiting(s, ref mut k)`) made the scrutinee unknown, so the dead first arm was
linted; rustc's decision tree has no such arm when it lints, so the borrow now counts only
in the blocks a walk reaches when repeated tests are decided by earlier ones alone
(`kept_by_tests`; no value decides an edge there, since rustc keeps both arms of `if
false`). And a shared borrow of a constant temporary holding a repeat expression (`[1.5f32;
2]`) is promoted by rustc, which Sabiko's promotion model did not know. The issue's own
minimal reproducers had been reduced with `--emit=metadata`, which skips rustc's MIR
lints; the seeds were regenerated with the generator at the commit that found them and
checked with full compilation. New: `differential/lints/ok_borrows_rustc_removes_or_promotes`
(also the cases both compilers still lint: a guard on the first arm, a borrow in `if
false`). 2000 generated seeds at each of the bases 8800000 and 63000000 agree.

## Printing references: the last verdict divergences (#26)

The last verdict divergences of #26: `Print`/`PrintLine` now take references to printable
values, through any number of references (`PrintLine(&x)`, `&&s`, `&mut f`), as rustc's
`Display` for `&T` and `&mut T` does; the argument is dereferenced when the call is
lowered, so validation and codegen see the value as before. Constant promotion (`&4` as a
`'static` reference) needs static storage and moved to its own issue, #106. The `!`
fallback rows went to #85 and #87 earlier, and `(&return 1).X`'s message already names
`&!`. New: `run/strings/print_through_references`.

## String-literal arms after a failed guard (#109)

String-literal arms after a failed guard (#109): the constant-propagation lint linted `"b"
=> 4usize - b` in `match s { "a" if false => 1, "b" => .., _ => 0 }`, which rustc does
not, because its decision tree never tests `"b"` where `s == "a"` and the path it takes
wipes `b` first. The lint's facts now cover string-literal tests (`==`/`!=` against a
string constant, keyed per walk), so a later candidate's string test that an earlier one
decides takes only the edge rustc's tree would. New: `differential/lints/
ok_string_match_after_guard`. 3000 generated seeds at each of three bases agree except
seed 71001629, an older divergence in the order blocks are visited (#111).

# Phase 6: correctness fixes and limits

Part of [PLAN.md](../PLAN.md).

## Review of #141: adjustment side tables

Update (2026-11-11), after review of #141: the side tables of adjustments
(`BodyTypes::coercions`, `reborrows`) are keyed by the expression inside any parentheses
and read only through `BodyTypes::coercion`/`reborrow`, which strip them. A reader keyed
by the parenthesised node missed the unsizing of a reborrowed `(r)` (`T((r))` for `fn T(x:
&mut [i32])`, `return (r);`, `s = (r);`: an internal error in MIR validation, older than
#132, and new ones at `(r)` tails and `break (r)`; `run/refs/reborrow_parenthesised_unsizing`).
The speculative unifications of the expected inputs and struct literal hints use a
snapshot of the inference table with an undo log (`InferCtxt::probe`, `unify_or_rollback`),
not a copy of it, and are skipped when the callee's output has no undecided variable: a
body of 24000 `let x: u8 = Id(1);` lines type-checks in 11.5 s (debug), as on mainline
(10.3 s), against 35 s with the copy (6000 lines: 0.96 s, 1.06 s, 3.9 s). Several
arguments failing against one expected result type (`let c: bool = Pick(1, 2);`) are one
E0300 "arguments to this function are incorrect" with a label per argument, as rustc's
E0308. The prelude's `Some(r)` moves `r` and `let o: Option<&mut u8> = Some(r);`
reborrows it (`differential/moves/reborrow/*prelude*`). Gaps, all older than #132 and
filed: least-upper-bound coercion goes one way only, so `match c { true => r, false => &a
}`, `if c { r } else { &a }` and `[r, &a]` with `r: &mut u8` are E0300 where rustc
accepts them (#144, since fixed, decision 128); a variant constructor's `&mut` argument is
not two-phase, so `let e:
E<&mut P> = E::V(m, m.X);` is E0411 where rustc accepts it (#145, since fixed, decision
101); `_` in a generic
argument of a type written in a body (`let x: Opt<_> = Wrap(300);`) lowers to `Error`
and fails MIR validation, the same root as #137 (reproducer added there, now fixed, see
below); `impl Tr for &mut u8` is still E0107.

## Four correctness fixes from reviews (#140, #137, #139, #138)

Update (2026-11-11), four correctness fixes from reviews (#140, #137, #139, #138). A
struct or variant field of a type with no IL value (`&()`, `&mut ()`, besides `()` and
uninhabited types) is not stored, as for `()`: `Some(&u)` for `u: ()` underflowed the IL
stack (#140; `run/enums/unit_and_unit_ref_payloads`, with `Option<()>`, `Result<(), E>`,
`Result<T, ()>`, generic instances at `T = ()`/`&()` and arrays of them). The generic
arguments of a struct or enum written in a body are lowered by the body's lowering, so `_`
is an inference variable and an array length is evaluated (`let o: Opt<[i32; 2]>`,
`let x: Opt<_>`); in signatures the lengths of arrays inside generic arguments are now
evaluated (parameters, returns, fields, payloads, `impl` headers); a slice or `str` as a
generic argument is E0208 (rustc's E0277) (#137; `run/generics/array_*`). Decision 94:
when type checking reports no error, `typeck` checks that no signature or body type
contains `Error` and reports an item that does as E0900, so a silent error type can no
longer reach MIR building. A binding named like a constant, unit struct or unit variant
with `mut`, `ref` or `@`, or like a tuple variant (`let Some = 1;`), is E0225 (rustc's
E0530, "let bindings cannot shadow unit variants") in the resolver (#139;
`resolve/binding_shadows_item`). A match's discriminant reads carry the scrutinee's span,
and its comparisons in a `match` rustc's `match_start_span`, so a use of an
uninitialised, moved or mutably borrowed scrutinee is reported where rustc reports it
(#138; `borrowck/scrutinee_use_spans`). Label texts still differ in places: rustc names
`a.0` for an uninitialised tuple's tested element and the borrowed base (`w`) for a
borrowed field scrutinee, where Sabiko names `a` and `w.O`. After review: only an
integer, `char` or `bool` equality in a `match` is located at `match` through the
scrutinee (ranges, floats and strings stay at the pattern, as in rustc), and the borrow
checker reports a place accessed at one span once; the "binding named like a variant"
lint (E0325) runs only on plain by-value bindings, as rustc's; the sized check of
generic arguments is one structural walk, so `&W<[i32]>`, `&Opt<str>` and `impl Tr for
W<[i32]>` are E0208 too; a `let` whose type stays unknown and whose locals reported
nothing (`let _;`, `let (_, x): (_, i32);`) is E0313 (rustc's E0282). With #146, `?` on
an `Option<[u8; 2]>` or `Result<u8, [u8; 2]>` compiles and runs
(`run/prelude/try_array_payloads`), and its E0107 guard is gone. Filed: comparison spans
in `if let`/`while let`/let-else and comparisons that reuse a cached read (#150, fixed by
decision 107),
never-type fallback inside a generic constructor (#151), one namespace for types and
values hiding a prelude variant behind a user type (#152, fixed by decision 100).

## Callees that are not functions (#226, decision 111)

Update (2026-12-23), callees that are not functions (#226, decision 111; nightly fuzzing
of 2026-12-01). Calling the value a variant's constructor call builds (`W::E(1)(2)`,
`Some(1)(2)`, the fuzzer's `Wrapped::Empty()( )`) or a variant literal
(`(W::S { A: 1 })()`) panicked in `check_call` ("recorded for a path"): the arm for
`E::Unit()` took an entry of `variant_exprs` for the callee to mean a unit variant's
path, but that table also records constructor calls and variant literals, whose nodes
are not paths. The unit-variant message is now decided where the callee is known to be
a path, and every other callee of an enum type gets the general E0305 "expected
function, found `W`", as rustc's E0618. The same arm reported a callee whose type holds
an error (`(undefined, 1)()` was E0305 "found `({error}, {integer})`" after E0202;
`Some(Some(1)(2))(3)` would have been two E0305): rustc reports nothing for those, and
nor does Sabiko now, which decision 94 makes safe. Error counts match rustc for the
table in the PR (callees: constructor calls with the right and the wrong number of
arguments, variant literals, unit variants, parenthesised paths, blocks, `if`, fields,
references, tuples, `!`; arguments with their own errors; error types). Tests: UI
`typeck/callee_not_a_function` (61 errors, the same lines and counts as rustc);
differential `enums/rej_call_of_{constructor_call,constructor_call_wrong_count,variant_literal,unit_variant}`
and `builtins/rej_call_of_error_typed_callee`. Gaps, wording only (the code and the
count are rustc's in each): a generic argument still undecided between the integer
types prints as `_` (`Option<_>` where rustc says `Option<{integer}>`); a unit struct's
call says "found `U`" where rustc says "found struct `U`"; a unit variant named with
generic arguments is printed without them (`Opt::No::<i32>()` and `Opt::<i32>::No()`
both say "found enum variant `Opt::No`" where rustc says `Opt::No<i32>` and
`Opt<i32>::No`); and a string literal callee says "found `&str`" where rustc says
"found `&'static str`". Found on the way: a struct literal with an unknown field is also reported
for the fields it leaves out, where rustc reports the unknown field alone (#231).

## Arrays of more than `i32::MAX` elements (#210, decision 112)

Update (2026-12-23), arrays of more than `i32::MAX` elements and where code generation
reports (#210, decision 112; nightly `no_panic` failures of 2026-11-24, 11-25, 12-01 and
12-13). Such an array type is valid Rust and passes every check; the CLR counts elements
with an `int32`, so it is E0500. Two bugs: the E0500 was reported, but lowering goes on
after an error and the next conversion of the length (`FnCx::array_span`, reached by an
index, a slice coercion, a repeat or an array literal) panicked before anything was
printed, and array drop glue reported at a dummy span, which crashed the renderer; and
the E0500 found in an instance (`Option<[T; N]>`'s `Some(T)`, a local of `Option::unwrap`)
was labelled only in the prelude's source. Now every conversion goes through
`Cx::array_len`, an error found in an instance of a function or a type, or in drop glue,
carries the program's code that needed it ("instantiated here", or the label itself for
glue), and code generation reports an error once per message and place (it was up to
eight times for one function); the place of an error in the prelude's source is its
site, so a call of a prelude method reports once however many places of the method's
body have the type, and not again when the call itself is reported (`s.first().is_some()`
on a slice of such arrays: three errors, for the parameter, `s` and the call, where each
place of `first`'s body made it ten). Pinned by `tests/ui/codegen/huge_arrays.sabi` and
`huge_array_instances.sabi`, rustc's verdicts by
`tests/differential/builtins/ok_huge_array_types.sabi`, and the nightly's three mutated
corpus programs by `no_panic.rs` (`huge_arrays_are_errors_in_the_program`). The UI
harness annotates an error whose first label is in the prelude at its label in the
program. What a drop cannot lower is reported where the dropped variable is declared (a
drop's own span is the block or the function whose end drops it, which labelled a value
moved out of in part three times over, with the whole function). Checked beyond the
tests: each array length under `tests/` and `benchmarks/` (481), replaced one at a time
by 2147483648 and by 4294967295, compiles to diagnostics in the program, without a
panic; replaced by 18446744073709551615, all do but the four `Some([0u8; N])` of this
fix's own two test files, which panic before code generation, in the constant-propagation
lint's size estimate (#229, older than this fix and not fixed by it). Gaps: the error is
reported per use, so a function that passes such an array around reports several; an
instance first used through a parameter is "instantiated" where the body first uses it,
since parameters are lowered after the body; #229.

## Three ways input made the compiler or ilasm fail (#270, #229, #203, decision 119)

Update (2026-12-24), three ways input made the compiler or ilasm fail (#270, #229, #203,
decision 119). A binding in an array length outside a function panicked the resolver
(#270): it is now the E0315 the same length gets in a function. The lints' size estimate
overflowed on types of almost 2^64 bytes (#229): such a size is unknown, and so is that of
an array of elements too big for rustc to lay out, which also ends a false E0600 beside an
empty one. Instance names over 1023 bytes failed in ilasm (#203): they are shortened with a
hash, and names under the limit do not change. Tests:
`tests/ui/typeck/array_length_bindings.sabi`, `tests/ui/codegen/huge_type_sizes.sabi`,
`tests/differential/run/arrays/no_lint_beside_huge_elements.sabi`,
`run/generics/long_instance_names.sabi`, and a fixed case in `no_panic`. Still open: values
of 2^61 bytes or more, which rustc rejects, compile (#230), and #223 (types over the CLR's
134,217,720 bytes) is unchanged.

## A discarded value, diverging arms and a crash of .NET's JIT (#331, #320, #334)

Update (2026-12-31). Three fixes found by reviews and the nightly:

- The value of a block, `if`, `match` or `loop` used as a statement was dropped before the
  locals of the block (`{ let v = D { I: 1 }; a };` dropped `a` first). It is now a temporary
  of the statement (#331).
- `A(match c { true => [{ return; }, { return; }], .. })` failed MIR validation: a `match` in
  which every arm diverges had type `!` although its arms are arrays (#320).
- `if c {}` before a `let` with several values to drop crashed the process (#334): .NET's JIT
  does not survive a conditional branch to the next instruction when two or more `.try`
  blocks start there. Code generation puts a `nop` between them. Of 13 hand-written IL
  methods, only those with a conditional branch, two regions and nothing in between crash.

Tests: `run/drops/block_value_dropped_after_locals`, `run/drops/empty_branch_before_drops` and
four programs in `tests/differential/never`.

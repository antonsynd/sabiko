# Drop and panics

Part of [SPEC.md](../SPEC.md).

## 7. Drop and panics

### Panics

Panics (Phase 4): a panic is a `Sabiko.Runtime.PanicException`. `Panic(msg)` throws one;
integer overflow in a debug build, division or remainder by zero, `MIN / -1`, `MIN % -1`,
and a shift by an amount outside `0..bits` (negative amounts included) panic too, with
Rust's messages: "attempt to add with overflow" (`subtract`, `multiply`, `negate`),
"attempt to divide by zero", "attempt to divide with overflow", "attempt to calculate the
remainder with a divisor of zero", "attempt to calculate the remainder with overflow",
"attempt to shift left with overflow" (`right`). Every check is explicit (decision 43).
When the compiler can see the operands, as rustc's MIR lints do, such an operation is an
error rather than a run-time panic (decision 73), reported only when code is generated, as
rustc does: an overflowing `+`, `-`, `*`, a shift by an amount outside `0..bits` or
`-MIN` is E0600 ("this arithmetic operation will overflow", rustc's deny-by-default
`arithmetic_overflow`), and a division or remainder by zero, `MIN / -1`, `MIN % -1` or an
array index out of bounds is E0601 ("this operation will panic at runtime",
`unconditional_panic`), each labelled with rustc's text (`attempt to compute `u8::MAX +
1_u8`, which would overflow`, `index out of bounds: the length is 3 but the index is 5`).
The compiler sees what rustc's `KnownPanicsLint` sees: literals and constants, locals
written once from them (through arithmetic, casts and comparisons, tuples, structs and
arrays built in place), a local written more than once only up to the next operation
rustc checks or calls, never a value behind a reference, from a call, or of a borrowed or
dropped local; code that constant conditions or patterns rule out is not linted; slices
have no known length. Where Sabiko's MIR and rustc's part ways it may miss one of rustc's
lints, never report one rustc does not. `sabikoc -A arithmetic_overflow` and
`-A unconditional_panic` turn them off, as rustc's `-A` does.
Each panic carries its source location, as Rust's do: the start of the expression whose
operator panicked (`a + b` in `(a + b) * c` is located at the `(`: parentheses widen the
span, as in rustc), or of the `Panic(...)` call. The file is named as it was given to
`sabikoc`; lines are 1-based; the column is rustc's display column, 1-based, counting a
tab as 4 columns, East Asian wide characters as 2 and combining marks and zero-width
characters as 0 (`SourceFile::rust_column`).
`#[track_caller]` (#13, decision 90) on a free function or a method of an `impl` block
makes every panic in its body (a `Panic`, a checked operation, an index out of bounds, a
call of another `#[track_caller]` function) report the location of its caller instead,
as in rustc: for a method call the start of the method's name (`x.unwrap()` reports
`unwrap`), else the start of the call. The prelude's `unwrap` and `expect` are
`#[track_caller]`. In IL the function takes the location as a hidden last `string`
parameter. That parameter is also part of the method's signature as C# sees it when the
function is exported (`--emit=dll`): a C# caller passes a location string, or `null` for a
panic without one; rustc's caller location is invisible to callers, and Phase 8 decides
the export shape (for example, a wrapper without the parameter). Not yet: on a trait's
method or `Drop::drop` (E0107); on `Main` it is E0501, as rustc's E0648; on anything that
is not a function it is E0224, as rustc rejects it.
An executable's entry point runs `Main` inside a `try`: an exception that escapes is
reported on standard error as `thread 'main' panicked at file:line:column:` followed by
the message (`thread 'main' panicked:` for a panic without a location, which generated
code does not raise), and the process exits with code 101 (Rust's). Standard output
written before the panic is kept.
Release builds (`--release`) wrap integer arithmetic instead of panicking; division, shift
and explicit panics behave the same in both.

### Drop

Drop (#12, decisions 55 and 86). A struct or enum of the file may implement `Drop`, an
ordinary trait the compiler defines (§11.2): `impl Drop for S { fn drop(&mut self) { .. }
}`, defining `drop` with exactly that signature and nothing else (§11.1, §11.2). The method keeps Rust's lowercase name. A
type has *drop glue* when it is such a struct, or a struct or tuple with a field (element)
that has drop glue; such a type is never `Copy` (E0324, E0417). Values with drop glue are
dropped as rustc drops them (edition 2024, decision 74):

- A value's own `drop` runs first, with its fields intact (it may read and change them);
  then its fields with drop glue are dropped in declaration order (not the order of the
  struct literal), recursively. A tuple drops its elements first to last, and so does an
  array (#9): when one element's `drop` panics, the elements after it are still dropped
  while unwinding. Nothing moves out of an element by index (E0420), but a slice pattern
  moves elements out of an array (#45). What is left is then dropped in the parts the
  patterns of the function divide the array into, the last part first: after `let [_, x,
  ..] = a;` with five elements, the last three (one part, dropped forwards), then the
  first; elements that were moved together, as `x @ ..`, on some paths only are dropped
  from the last to the first. Assigning an element drops the old element after the store, like any
  assignment; `[x; 0]` evaluates `x` and drops it at the end of the statement, `[x; 1]`
  moves it in. An array of length 0 has no drop glue.
- The bindings of a slice pattern after its `..` are made from the last to the first, so
  `[a, .., b, c]` drops `b`, `c`, `a` (rustc's order).
- Locals are dropped at the end of their block, the last declared first (by declaration,
  not by initialisation: in `let a: D; let b = ..; a = ..;`, `b` goes first); parameters
  after the body's locals, the last parameter first. Shadowing drops nothing. `return`,
  `break` and `continue` drop the locals of every scope they leave, innermost first; the
  value they carry is moved out first. A loop body's locals are dropped every iteration.
- A moved-out value is not dropped where it was declared, but where it went: at the end of
  the callee for a by-value argument (`self` included), with the struct or tuple it was
  moved into. Where a value is initialised or moved on some paths only, it is dropped on
  the paths where it holds one (a drop flag), also for each field of a struct without
  `Drop` or element of a tuple: after `let b = p.B;` only `p`'s other fields are dropped,
  and assigning `p.B` again makes it count again.
- Assigning to a place that holds a value drops the old value after the new one is
  computed and stored: `x = Make(2);` makes 2, then drops the old `x`. Nothing is dropped
  where the place holds nothing (first or deferred initialisation, after a move). If the
  old value's `drop` panics, the place already holds the new value, and unwinding drops
  it. Assigning a field drops only the old field; assigning a partially moved struct as a
  whole drops only the fields still in it.
- Temporaries are dropped at the end of their statement, in the reverse order their
  values were completed: a call's result before the temporaries made for its receiver and
  arguments (`Make(1).Next();` drops `Next`'s result, then `Make(1)`'s). Except:
  an `if` or `while` condition's temporaries (and those of a `&&`/`||` operand) are
  dropped before the branch or body runs; `let r = &temp;` and `let t = (&temp, ..);`
  extend the temporary to the end of the block (`r = &temp;` does not: E0413, rustc's
  E0716), and so does a `let` (or `let`-`else`) whose pattern has a `ref`/`ref mut`
  binding, for its initialiser's value (`let S { ref mut a, .. } = Make();`, rustc's
  extending patterns); a failing `let`-`else` drops its initialiser's temporaries before
  the `else` block runs; an `if let` scrutinee's temporaries live through the `then` block
  and are dropped after it, and before the `else` block on the other path; in a let
  chain, each `let`'s scrutinee temporaries and then its bindings join the condition's
  scope, which lives through `then` and is dropped after it, the last first, while each
  other operand's temporaries are dropped before the next operand runs; where an operand
  fails, what the condition holds so far is dropped, the last first, before `else` (in a
  `while`, before the loop is left); a match guard with `let`s keeps what they hold (their
  scrutinee temporaries and bindings) to the end of its arm, where it is dropped after the
  arm's locals and before the pattern's bindings, and drops it before the next arm is
  tried where it fails; a block's tail
  expression's temporaries are dropped when its value is complete, before the block's
  locals (a function body's too, before its locals and parameters); a call, struct
  literal, tuple or assignment that is the tail drops its already evaluated operands with
  the tail's other temporaries while unwinding, the last made first; the operand of
  `return` is not a tail. (Edition 2021 kept tail and `if let` temporaries to the end of
  the enclosing statement.)
- Temporary lifetime extension (decision 78, rustc's rules): the operand of `&`/`&mut` in
  an *extending position* of a `let` initialiser lives as long as the `let`'s bindings and
  is dropped with them, after the bindings and in reverse order of creation. The
  initialiser is extending, and so are the operand of an extending `&` (`let d = &&&x;`),
  the elements of an extending tuple or array (`let a = [&F(), &G()];`), the tail of an
  extending block (`let r = { &Make() };`), the branches of an extending `if`/`else` or
  `if let` (only the temporary of the path taken is made and dropped), the arms of an
  extending `match` and the operand of an extending `as` (`let r = &Make() as &D;`). A
  `break` value, a call argument (`Id({ &Make() })`) and the
  right-hand side of `x = ..;` are not extending: there the temporary dies at the end of
  the statement (E0413). A destructuring assignment, `_ = ..;` included, is a `let` in a
  block of its own followed by assignments: its right-hand side is extending, and a
  temporary extended there lives to the end of the assignment. Struct literal fields would
  be, but need references in fields (Phase 9). Not implemented yet: the initialiser of
  `let .. else`, and of a `let` with an or-pattern, is not extending here, so its
  temporaries die at the end of the statement.
- `let _ = <value>;` drops the value at once, `let _x = ..;` at the end of the block, and
  `let (_, y) = (..);` drops the unbound element at the end of the `let`; an expression
  statement drops its value at its end, after the locals of the block, `if`, `match` or
  `loop` the value comes from (`{ let v = D { I: 1 }; a };` drops `v`, then `a`; #331). `let _ = place;` does nothing (§11.4).
- `drop` cannot be called (E0323, rustc's E0040), and there is no `std::mem::drop` yet:
  passing a value to a function that takes it by value drops it there.
- The implicit drop needs no `mut` binding. A drop at a scope end invalidates every loan
  of the value (E0413), an assignment that drops the old value every loan of the place
  (E0410). A drop is a use of the references a type that implements `Drop` holds in its
  generic arguments (§6, decision 134), and of no other: dropping a `(&T, D)` for a `D`
  without references does not keep the loan alive. No non-`Copy` field may be moved out of a value whose type
  implements `Drop` (E0418, rustc's E0509); `Copy` fields can be read. Inside `drop`,
  `self` is `&mut S`.

### Unwinding

Unwinding: a panic drops every value that holds one, frame by frame: the callee's locals
and parameters, then the caller's temporaries and locals, by the rules above. Operands
already evaluated for an unfinished struct literal, tuple, array or call are dropped, the
last first; the unfinished struct's own `drop` does not run. They belong to the expression
that consumes them, as in rustc (decision 71): they are dropped before the temporaries the
statement made after them (`Use(D { .. }, Get(&D { .. }, 0))` drops the first `D` before the
borrowed one) and, in a block's tail, before the block's locals. An assignment of an array, repeat
or tuple (`s[i] = [a, b]`) evaluates the place after the elements and builds the aggregate
in it last, so a panic in the place (an index check) drops the evaluated elements the same
way, the last first. A struct or variant literal is built before the place, so it is
dropped whole (decision 66). A `drop` that panics at a normal
scope end is an ordinary panic: that value's fields are still dropped, then everything
else live, as rustc's drop glue does. A panic while unwinding (a `drop` called during
cleanup that panics) aborts the process, as Rust does (decision 56): standard output is
flushed, both panics are reported on standard error, followed by `panic in a destructor
during cleanup` and `thread caused non-unwinding panic. aborting.`, and the process ends
with `Environment.FailFast` (SIGABRT on Unix; exit status 134 in a shell) without running
any further drop. One difference: rustc prints a panic's report when the panic starts,
before the drops; Sabiko prints it after them. Both go to standard error, so standard
output is the same.

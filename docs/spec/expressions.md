# Expressions, operators and constants

Part of [SPEC.md](../SPEC.md).

## Coercions and method calls

- Coercions: `!` to any type; `&mut T` to `&T`; a reference to an array to one to a slice
  (`&[T; N]` to `&[T]`); and a reference to a reference to one to its referent (`&&T` to
  `&T`, decision 128; the rules are under "Coercions of references" in
  [borrow checking](borrow-checking.md)). Nothing else: no `&T` to `&mut T`, no numeric
  widening, no autoref outside method receivers.
- Method calls `e.Name(args)` (#7, decision 53). The receiver is checked first. Structs and
  enums have the methods of their `impl` blocks, and any type those of the traits it
  implements and of the prelude ([traits](traits.md)). An inherent method is the innermost
  type's (`e` dereferenced through every reference), and the receiver is adjusted as rustc's
  probe does: the receiver's type and then each type reached by one more dereference is
  matched against the method's receiver type (`P`, `&P` or `&mut P`) by value, then as
  `&step`, then as `&mut step`, the first match deciding. A reference matched by value is
  reborrowed (`r.Get()` for `r: &P` is `P::Get(&*r)`, `m.Inc()` for `m: &mut P` is
  `P::Inc(&mut *m)`), a place matched by an autoref is borrowed (`p.Inc()` is `P::Inc(&mut
  p)`, a temporary for any other expression), and a by-value `self` reached through a
  reference copies (or, not `Copy`, is E0407). The arguments are then checked against the
  parameters after the receiver ("this method takes N arguments", E0304). No method of that
  name is E0319 (rustc's E0599), labelled "field, not a method" or "this is an associated
  function, not a method" when that is the case; `e.Name` naming a method is E0320 (rustc's
  E0615), also for a method of the prelude's block for a primitive type (`x.pow` on an
  `i32`); a receiver of unknown type is E0313. Called as `P::Name(..)`, a method takes its
  receiver as an ordinary first argument: no autoref or autoderef (E0300 for `P::Get(p)`
  where `&P` is expected).

## Operators

- Operators, by operand type:
  - `+ - * / %`, `& | ^`, `<< >>` and the unary `-` and `!` are calls of the methods of
    `Add`, `Sub`, `Mul`, `Div`, `Rem`, `BitAnd`, `BitOr`, `BitXor`, `Shl`, `Shr`, `Neg`
    and `Not`, as in Rust (#117, decision 136); [section 1](names-and-prelude.md) has the
    traits. The operands are values, evaluated left to right and moved into the call, and
    the result has the implementation's `Output`. A program implements them for its own
    types (`impl Add for V`, `impl Mul<V> for f64`), and a type parameter has the operators
    of its bounds (`t + u` is a `T::Output` for `T: Add`).
  - The language implements `+ - * / %` for two operands of the same integer or float type,
    `& | ^` for two of the same integer type or two `bool`s, `<< >>` for a left operand of
    any integer type and a right one of any, each giving the left type, `-` for the signed
    integers and the floats, and `!` for the integers, `bool` and `!`. Each operand may also
    be one shared reference to such a value (`a + &b`, `-&x`), not `&&T` or `&mut T`.
  - `== != < <= > >=`: calls of `PartialEq::eq` and `ne` and `PartialOrd::lt`, `le`, `gt`
    and `ge`, as in Rust (#117, decision 135); result `bool`. The left operand's type must
    implement the trait for the right operand's: `L: PartialEq<R>` or `L: PartialOrd<R>`,
    E0306 where it does not (rustc's E0369, or E0277 where it does for another `R`). So
    structs and enums that derive or implement the traits compare, as do type parameters
    with the bound, tuples, arrays, slices (`*s == *t` as well as `s == t`), `str` and
    references; [section 1](names-and-prelude.md) has the implementations of the language's
    types. References compare their referents: `==` and `!=` accept any mix of `&` and
    `&mut` at every level; `<`, `<=`, `>` and `>=` need the same mutability on both sides,
    except that a `&mut` right operand of a `&` left one is reborrowed. `&i32 == i32` is
    E0306. The operands are borrowed, the left one before the right one is evaluated, and
    stay usable: `a == b` does not move `a`, and `r == { r = &y; r }` is E0410 (E0506).
    Two scalars of the same type (integers, floats, `bool`, `char`) are compared by the
    machine and not borrowed, and only they compare in a constant: any other comparison is a
    function call there (E0315, rustc's E0015).
  - The implementation decides the right operand's type: where the left type has one, the
    right operand is coerced to it, into its blocks and branches (`n == { x }` makes `x` an
    `i32` for `n: i32`; `s < &[1, 2]` unsizes the array for a slice `s: &[i32]`); where it
    has several, the operand decides the implementation. Two scalars, or two references to
    scalars, must have the same type in any case (E0300).
  - `&& ||`: `bool` operands, `bool` result.
  - An operand of type `!` does not coerce to the other operand's type (#87, decision 75),
    as rustc types the right operand against a variable that only the operator trait's
    impl for the left type decides. A binary operator accepts a `!` right operand when the
    left operand's type is known and has one implementation, whose type the operand is
    coerced to (`x == return true` for `x: i32`, a struct with one `Add` block, but not
    `1 == return true`, whose `{integer}` has one per integer type, nor `1i32 + return`,
    as `i32` has `Add<i32>` and `Add<&i32>`, nor `s == return true` for `s: &str`, as `&A`
    has two for `==`): E0306. So does a compound assignment (`v += return` with one
    `AddAssign` block for `v`'s type, but not `x += return` for an `i32`). Unary `-`
    rejects it (E0307); unary `!` and `&& ||` accept it. A `!` left operand compares only with another `!`. A
    referent is not coerced: `&n == &return` is E0306. A diverging variable (`let y =
    return;`) that nothing decides before the end is judged as `!` (a literal decides it:
    `let mut y = return; y = 5; y + 1` adds integers), and so is an open variable a later
    diverging assignment makes diverging (`let y = x + 1; x = return;` is E0306, rustc's
    E0277); a unary operator on one is E0313, as rustc needs its type at once.
  - An operand whose type is open leaves the implementation to a use that decides it (`1 ==
    x; x = 5i64;` compares `i64`s), or else to the literal's default (`1 == Mk()` compares
    `i32`s); one nothing decides is E0313 (E0283). The result is not known before the
    implementation is: `let h = w >> 3; h + 1;` is E0306 where a later statement decides
    `w` (rustc's E0277), and a result does not decide an operand (`v = 1u8 + v` leaves `v`
    open, E0313). Only for two primitives, or references to them, are the operands' types and
    the result's unified at once, shifts aside (`1 + k` is a `u8` for `k: u8`). The type
    expected of a binary operator reaches neither operand; `-e` and `!e` pass theirs into a
    block or a branch of `e` (`let y: i32 = -{ Mk() };`).
  Violations are E0306 (binary) or E0307 (unary), one report for each operator, whose result
  then has an error type; a right operand that does not fit the left type's only
  implementation is E0300.

## Casts

- Casts `e as T`, with Rust semantics (integer casts wrap, float to integer saturates):

  | from \ to | integer | float | `bool` | `char` |
  | --- | --- | --- | --- | --- |
  | integer | yes | yes | no | only from `u8` |
  | float | yes | yes | no | no |
  | `bool` | yes | no | identity | no |
  | `char` | yes | no | no | identity |

  Any type casts to itself (`&a as &i32`, `(1, 2) as (i32, i32)`, `() as ()`), except that
  code generation does not support it yet for structs and enums (E0500); a cast that would
  coerce (`&[i32; 1]` to `&[i32]`) is E0308 (#313). Anything else is E0308. An unsuffixed
  literal takes the target type when the families agree.

## Control flow, blocks, fields and calls

- `if c { a } else { b }`: `c` is `bool`; both branches have the same type, a diverging
  branch taking the other's. `if` without `else` is `()`, so its block must be `()`.
  `while` is `()`. `loop` has the type of its `break value`s, which must agree, and `!` if
  it never breaks. `break value` is only allowed directly inside `loop` (E0312);
  `break`/`continue` outside a loop is E0311.
- A block has the type of its tail expression, even when an earlier statement diverges
  (`{ return; 2u8 }` is `u8`, as in rustc); without a tail it is `!` when a statement in
  it diverges and `()` otherwise. A block-like expression used as a statement (`if`, `while`, `loop`,
  `{ .. }` without a trailing `;`) must be `()`.
- A function body is a block checked against the declared return type (`()` when
  omitted); `return;` has the value `()`.
- Field access `e.f` auto-dereferences through any number of references (E0301 for an
  unknown field or a non-struct, naming the type as written, references included:
  "no field `W` on type `&Point`"). A struct literal must name every field exactly once
  (E0301, E0302, E0303). A unit struct's name is a value; a named struct's is not (E0203).
  A function name is only callable, not a value (E0317); calls check arity (E0304) and
  argument types. Calling anything else is E0305 (rustc's E0618), "expected function,
  found `T`" with the callee's type, whatever the callee is: a local, a field, a block,
  the value a constructor call or a variant literal builds (`E::V(1)()`,
  `(E::S { A: 1 })()`). The arguments are checked all the same, and a callee whose type
  holds an error has been reported and is not again (`(undefined, 1)()`,
  `Some(1)(2)(3)`; decision 111).

## Assignment

- Assignment `p = e` and compound assignment `p op= e` require `p` to be a place: a local
  (not a constant), a field of a place, or a dereference (E0310). Their value is `()`.
- `p += e` and the other compound assignments (`-= *= /= %= &= |= ^= <<= >>=`) are calls of
  `AddAssign::add_assign(&mut p, e)` and the methods of the other traits (decision 137). For
  two primitives of one type (two integers for a shift) it is the operator itself, and for a
  primitive with a reference to one (`n += &2`); two primitives of different types are E0300,
  a type without an implementation is E0306 (rustc's E0368 and E0277). The right operand's
  type follows from the implementations as for a binary operator.
  - For two primitives `e` is evaluated before `p`. Anything else is a call, `n += &e`
    included: `p` is evaluated first, its index is checked and it is borrowed in two phases,
    so that `e` may read it (`v += v.X`) but not write, move or mutably borrow it.
  - As a borrow, a call needs `p` to be mutable (E0402, E0404) and initialised (E0405), and
    no other loan of it alive.
- Destructuring assignment (#50, decision 70): when the left side of `=` is a tuple, `()`,
  a struct literal, a variant call `E::V(..)` or `_` (through parentheses), it is read as
  a pattern and the assignment means what rustc desugars it to, `{ let (x, y) = e; a = x;
  b = y; }`. Tuples, struct literals (with a trailing `..` and no base, `S { X: a, .. }`),
  variant calls (one `..` among the elements, `(a, ..)`, `(.., b)`), `_` and paths naming
  a unit struct or a variant nest; any other expression is a place, assigned as by `=`
  (E0310 if it is not one, a constant included). The pattern is checked against the right
  side's type without default binding modes (`(a, b) = &t` is E0300, as in rustc) and
  must be irrefutable (E0329); each value is coerced to its place's type. Every part is
  moved (or copied) out of the right side before any place is assigned, so `(t.1, t.0) =
  t` swaps; the places are then evaluated and assigned left to right, each dropping its
  old value, and `_` and `..` leave their parts where they are. A part with drop glue is
  moved into a temporary of its assignment before its place is evaluated, so a panic in
  the place drops it first, then the parts not yet assigned (decision 71). An array on the left
  (`[a, .., b] = e`) is a slice pattern (#45), matched without looking through references
  too (E0356). Elsewhere `_` is E0111, a lone `..` element
  E0107 (a range outside an index) and a struct literal's trailing `..` E0112 (rustc's
  E0797); a second `..` in a tuple, tuple-variant or slice pattern, also in `let` and
  `match`, is E0113.
- The `drop` of an `impl Drop` must be exactly `fn drop(&mut self)`: another receiver, a
  missing receiver or a return type is E0321 (rustc's E0053/E0186), another parameter
  count E0322 (E0050). Calling it, `d.drop()` or `D::drop(&mut d)`, is E0323 (E0040).
  `#[derive(Copy)]` or `impl Copy` on a struct with `impl Drop` is E0324 (E0184); on a
  struct with a field that has drop glue it is E0417, as for any non-`Copy` field.

## Constants

- A `const` initialiser is evaluated at compile time. Allowed: literals, arithmetic and
  comparisons of scalars (`1 + &1` is a function call, E0315, as rustc's E0658), logical operators, casts, references to other constants, tuples of these
  and tuple fields of constants (`const Q: (i32, bool) = (P.1 * 2, true);`, #50), and
  arrays (#45, decision 124): literals, repeats, `T[i]` and `T.len()` of an array. An index
  out of range is E0316 (rustc's E0080), also in an array length; every element is
  evaluated, read or not. Each use of an array constant is a fresh value, as in rustc:
  `T[0] = 5;` changes a temporary. A constant of more than 65536 values (a repeated
  element counts once, a tuple's elements count too) is E0315, as is one of more
  than 134217720 bytes, and a chain of constants whose evaluation nests more than 14000
  expressions is E0316. A temporary with a destructor, or of a type that may have one
  (`[Self::X].len()` without `Self: Copy`), is E0315 (rustc's E0493). Not supported yet: array
  constants in patterns (E0107), ranges of arrays and `is_empty` in constants (E0315). A tuple
  constant is built where it is used; in a pattern it matches like the tuple pattern of its
  elements (`P => ..` tests `p.0 == 1`, then `p.1 == 2`, and counts as `(1, 2)` for
  exhaustiveness), as in rustc. Overflow,
  division or remainder by zero, over-wide shifts and cycles between constants are errors
  (E0316); blocks, calls, struct values, references and control flow are not constant
  expressions yet (E0315). Values follow Rust exactly: integer casts wrap, float to
  integer casts saturate (NaN gives 0), and an `f32` constant is rounded to `f32` after
  every operation, so `0.1f32 as f64` is `0.10000000149011612`.

# Name resolution

Part of [SPEC.md](../SPEC.md).

## 11.1 Name resolution

- Items (`fn`, `struct`, `enum`, `trait`, `const`) are visible everywhere in the file,
  including before their definition.
- A file's items share one namespace: a struct, enum, trait, function and constant may not
  have the same name (E0200). Field names must be unique within a struct (E0204) and
  parameter names within a parameter list (E0205).
- Names are looked up as rustc does, in a type namespace (structs with named fields,
  enums, traits) and a value namespace (functions, constants, locals), a unit struct and
  an imported variant being in both: this decides which of the file's items and the
  prelude's a name means (decision 100). A type parameter is a type only: it hides an
  item of its name where a type is expected, never a value, so `None`, `Some(v)` or a
  function `X()` still name the value inside `fn F<None>`, `fn F<Some>` or `fn F<X>`;
  a type parameter named where a value is expected and no value of that name is in scope
  is E0203 (rustc's E0423), and so is `Self` as a value in a trait (`Self`, `Self(1)`),
  where it is the trait's type parameter.
- A name may be bound once per pattern: `let (x, x) = t;` is E0209 (rustc's E0416), and
  in a parameter list, across all parameters' patterns, E0205. The parameter names of a
  required method (a trait method without a body) bind nothing, as in rustc: they may
  repeat (`fn F(a: i32, a: i32);`), and one that is the name of a constant, a unit struct
  or a variant does not name that item.
- A `let` binding is visible from the statement after it to the end of its block and
  shadows earlier bindings and items of the same name. Its initialiser is resolved before
  the binding is introduced, so `let x = x + 1;` reads the outer `x`. A local is not
  visible before its `let` or outside its block (E0202).
- Parameters live in the function's outermost scope, which the body block shares.
- Primitive type names (`i32`, `bool`, ...) resolve last, so `struct i32;` shadows the
  primitive within the file. A primitive name is never a value (E0202).
- A name used in the wrong position (a function as a type, a constant in a struct literal,
  a non-unit struct as a value) is E0203. `_` as a type is allowed only inside bodies
  (E0207). A path `A::B` in value, call or pattern position names the associated function
  or constant `B` of the struct or enum `A` (E0201 or E0203 when `A` names no type, E0212
  when it has no such item, rustc's E0599; E0203 for a constant used as a struct); other
  paths with `::` are rejected until modules arrive (E0107).
- Primitive associated constants (#48): `MIN`, `MAX` and `BITS` (a `u32`) of every
  integer type; `MIN`, `MAX`, `MIN_POSITIVE`, `EPSILON`, `INFINITY`, `NEG_INFINITY`,
  `NAN`, `RADIX`, `MANTISSA_DIGITS`, `DIGITS` (`u32`), `MIN_EXP`, `MAX_EXP`, `MIN_10_EXP`
  and `MAX_10_EXP` (`i32`) of `f32` and `f64`; `char::REPLACEMENT_CHARACTER`. They are
  constants like any other (in patterns, array lengths and other constants). Any other
  name is E0212; `char::MAX` (`'\u{10FFFF}'`) is E0318, since a `char` is one UTF-16 code
  unit (decision 31).
- An inherent `impl` block is for a struct or an enum of the file (E0211 for a primitive, a
  reference, a tuple or `()`, and for one of the block's own type parameters, `impl<T> T`,
  rustc's E0118, which hides a struct of its name; E0201/E0203 for an unknown name or a
  non-type). Its functions are resolved like free functions, with `Self` naming the type
  and, in a method, `self` bound as the first parameter (mutable for `mut self`). A trait
  `impl` block may be for other types too ([traits](traits.md)). The type of an `impl`
  header, inherent or a trait's, may not name `Self` (E0201, once per header); the bounds of
  the block and the trait's arguments may (`impl<T: Into<Self>> W<T>`, `impl Add<Self> for
  S`), where it is the block's type (decision 120). It takes no type arguments (`Self<i32>`
  is E0223, rustc's E0109).
- `impl Drop for T` (§7, decision 86): `T` must be a struct or enum of the file (E0214
  for a primitive, a tuple, a reference or `()`, rustc's E0117/E0120; E0201 for an
  unknown name), with one such impl (E0215 at the second, rustc's E0119), which defines
  `drop` (E0216, E0046) and nothing else (E0217, E0407; `fn Drop` gets a note that the
  name is lowercase). A generic type's `impl Drop` is for its own parameters, in order
  (`impl<T> Drop for Guard<T>`; E0348 otherwise, rustc's E0366, which allows any order),
  without bounds (E0349, E0367). `T::drop`, `Drop::drop` and `t.drop()` find an inherent
  `drop` first and the destructor otherwise (then E0323). An item of the file named
  `Drop` shadows the trait: `impl Drop for T` is then E0203 (rustc's E0404).
- Enums (#8) are items like structs (`impl` blocks, `impl Drop`). Their variants are not in
  the item namespace: `E::V` and `Self::V` name them, before an associated function of the
  same name; a variant name is unique within its enum (E0200, rustc's E0428), and so is a
  struct variant's field (E0204, E0124). An enum or a variant used as a value without a
  path to a variant is E0203; `V(..)` with a lone name is E0202 with a note naming `E::V`;
  an unknown `E::X` is E0212 (rustc's E0599).
- Patterns bind per pattern: `match` arms, `if let` and `while let` bind for their arm,
  `then` block or body (a `let` of a let chain also for the operands after it, which may
  shadow its bindings; not for those before it or for `else`); `let`-`else` binds in the enclosing block after the statement (the
  `else` block does not see the bindings). Every alternative of an or-pattern binds the
  same names to the same locals (E0218, rustc's E0408) with the same binding mode (`ref`,
  `mut`: E0219, rustc's E0409).
- An array length or repeat count (#9) is resolved as a constant of its own: `const` items
  are in scope, the locals and parameters of the enclosing function are not (E0220,
  "attempt to use a non-constant value in a constant", rustc's E0435).

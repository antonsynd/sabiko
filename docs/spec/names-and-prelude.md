# Names, modules and the `core` prelude

Part of [SPEC.md](../SPEC.md).

## 3. Names and modules

### Associated items

Associated items (#7, #48): the functions and constants of a struct's or enum's `impl`
blocks live in the type's own namespace, not in the file's item namespace:
`Point::New(1, 2)`, `p.Dot(&q)`, `Grid::Cells`, `Self::Cells`. Unqualified, they are not
in scope, inside the block either (E0202, with a note naming `Point::New` or `Grid::Cells`);
a constant is not a method (`g.Cells()` is E0319).
Two of one name for the same struct are E0210, also across two blocks (reported, as rustc
does, at the later definition within one block and at the earlier one across blocks). A
field and a method may share a name (`c.Count` and `c.Count()`). Inside an `impl` block,
`Self` is the struct; outside one it is E0201. `self` is a value only in a method with a
`self` parameter (E0213 elsewhere, rustc's E0424).

### The `core` prelude

The `core` prelude (#13, decision 90): every program is compiled with Sabiko source under
`library/core` (compiled into `sabikoc`), whose public items are in scope everywhere, as
Rust's `std` prelude: `Option<T>` with its variants `Some` and `None`, and `Result<T, E>`
with `Ok` and `Err`, named without their enum (`Some(5)`, `None`, `Ok(x)`; `Option::Some`
and `None::<i32>` work too). A user item of the same name shadows a prelude item silently,
as in rustc (`const None: i32 = 1;` makes `None` the constant in that file), in the
namespaces the user item is in (decision 100): a struct with named fields, an enum and a
trait are types, a function and a constant values, a unit struct both, so with `struct Ok
{ A: i32 }` the type `Ok` is the struct while `Ok(1)` is still the prelude's variant (and
`let Ok = 1;` E0225), and with `fn Option()` the type `Option<i32>` is still the
prelude's. The prelude's own code keeps its own names; a lone identifier pattern naming an
imported unit variant compares (`None => ..`), and one naming a tuple variant is E0225
(`Some => ..`, rustc's E0530); the resolver rewrites such an identifier into the path
pattern it is. The prelude is a crate of its own to the user's file, so rustc's orphan
rule applies to its types: an inherent `impl` for `Option` is E0211 (rustc's E0116), `impl
Clone for Option<S>` or `impl Drop for Option<T>` is E0214 (E0117/E0120), and a trait of
the file may be implemented for them. The rejected block is not used and is reported
once: calls of its methods, and bounds it would have met, are not reported again. The
prelude's private items (the trait `Debug`, the function `Pow`, the intrinsics `PanicDebug`,
`MemReplace`, `PowMul`, `SliceSwap` and `CloneFrom`) are not visible
(E0201, E0202), nor is `Debug` anywhere in Rust's prelude. Library files may contain `pub
use Enum::{A, B};` and write `!` in a signature; in a user file both stay E0107 until
Phase 9. Diagnostics may point into the prelude (`library/core/option.sabi`, "variant
defined here").

### Methods of `Option`, `Result`, slices and integers

Methods, with Rust's names and panic messages (a panic reports the caller's location, as
`#[track_caller]` makes rustc's do):
- `Option<T>`: `is_some(&self)`, `is_none(&self)`, `unwrap(self)` ("called
  `Option::unwrap()` on a `None` value"), `expect(self, msg: &str)` (`msg`),
  `unwrap_or(self, default: T)`, `as_ref(&self) -> Option<&T>`, `as_mut(&mut self) ->
  Option<&mut T>`, `ok_or<E>(self, err: E) -> Result<T, E>`, `and<U>(self, optb:
  Option<U>) -> Option<U>`, `or(self, optb)`, `xor(self, optb)`, `zip<U>(self, other:
  Option<U>) -> Option<(T, U)>` (decision 93; Rust's bodies, so the discarded operand is
  dropped where rustc drops it), and `take(&mut self) -> Option<T>`, which moves the
  value out and leaves `None` (decision 117): the one way to move a value that is not
  `Copy` out of an option behind a `&mut`. It is written with the private intrinsic
  `MemReplace<T>(dest: &mut T, src: T) -> T` (`library/core/mem.sabi`, Rust's
  `mem::replace`, which a program cannot name yet): neither value is dropped by the
  exchange, the borrow of the option lasts for the call only, and what was taken is
  dropped where its new owner is.
- `Result<T, E>`: `is_ok(&self)`, `is_err(&self)`, `ok(self) -> Option<T>`,
  `err(self) -> Option<E>`, `unwrap_or(self, default: T)`, `as_ref(&self) -> Result<&T,
  &E>`, `as_mut(&mut self) -> Result<&mut T, &mut E>`, `and<U>(self, res: Result<U, E>) ->
  Result<U, E>`, `or<F>(self, res: Result<T, F>) -> Result<T, F>`, and, printing the other
  variant's value with `Debug` when they panic, `unwrap(self)` ("called `Result::unwrap()`
  on an `Err` value: {e:?}") and `expect(self, msg)` ("{msg}: {e:?}") where `E: Debug`,
  `unwrap_err(self)` ("called `Result::unwrap_err()` on an `Ok` value: {t:?}") and
  `expect_err(self, msg)` where `T: Debug`.
- Both derive `Copy`, `Clone` and the four comparison traits, so `Option<i32>` copies,
  `Option<Token>` moves, and `Some(1) < None` is `false`.
  `Debug` is implemented only for the integer types, `bool` and `()`, whose `{:?}` output is
  what `Print` writes; `unwrap` on a `Result<T, f64>`, `Result<T, &i32>` or a struct error
  is E0341 with a note (rustc accepts the first two; the others need `#[derive(Debug)]`,
  #117), and a generic `Result<T, E>` cannot be unwrapped since a bound cannot name
  `Debug` yet. `Option<&T>`, `Option<&mut T>` and `Result<&T, E>` are `ref struct`
  instances (decision 83).
- Slices (`library/core/slice.sabi`, an inherent `impl<T> [T]` that only the prelude may
  write, decision 93): `len(&self)` (an intrinsic: a call is a length read, and it is found
  where rustc's probe finds it, so a user trait's `len` implemented for an array wins on
  the array), `is_empty(&self)`, `get(&self, index: usize) -> Option<&T>` (`None`
  out of range, never a panic), `get_mut(&mut self, index) -> Option<&mut T>`,
  `first(&self)`, `first_mut(&mut self)`, `last(&self)`, `last_mut(&mut self)`; and with
  decision 124 `swap(&mut self, a: usize, b: usize)` (panics at the caller with "index out of
  bounds: ..", `a` checked first), `reverse(&mut self)`, `fill(&mut self, value: T) where T:
  Clone` (assigns a clone to every element but the last as Rust's `clone_from` does, and
  moves the value into the last; an empty slice drops it), `split_at(&self, mid: usize) ->
  (&[T], &[T])` (panics at the caller with "mid > len"), `split_first(&self)` and
  `split_last(&self)` `-> Option<(&T, &[T])>`. The `_mut` splits need two disjoint `&mut`
  into one slice, which the language cannot express yet. A method
  call finds them on a slice and through references to one, and on an array, whose borrow
  is unsized to a slice as rustc's method probe does (after the array's own methods and the
  traits implemented for it): `a.get(1)` on `a: [i32; 3]` is `<[i32]>::get(&a as &[i32],
  1)`. That borrow is unsized at once, so it is an ordinary one, not two-phase:
  `a.get_mut(a.len() - 1)` is E0408 for an array, as in rustc, and fine for a `&mut
  [T]` (reborrowed two-phase).

- Integers (`library/core/num.sabi`, an inherent block for each of the twelve integer
  types, which only the prelude may write, decision 117): `pow(self, exp: u32) -> Self`,
  by repeated squaring as in Rust's `core`. An overflowing multiplication inside it
  panics in a debug build with rustc's message for `pow`, "attempt to exponentiate with
  overflow" (the pinned rustc's; every block's `pow` calls one private generic function,
  `Pow`, whose multiplications are calls of the private intrinsic `PowMul`, a `*` whose
  check fails with that message), and wraps with `--release`,
  exactly where rustc's does: in a debug build a power panics if and only if its
  mathematical value does not fit the type. `pow` is not `#[track_caller]` (rustc's is
  not either), so the panic reports the multiplication in `library/core/num.sabi`, as
  rustc's reports its `library/core/src/num/mod.rs`. It is a
  call, so the constant-propagation lints (E0600, E0601) neither look into it nor know
  its result: `2i32.pow(40)` compiles and panics when it runs, as with rustc. A method
  call finds `pow` on an integer and through references to one (`r.pow(2)` on a `&u64`
  copies the integer out), before any trait's `pow` implemented for the type;
  `i32::pow(2, 3)` names it by path, and so does `Self::pow` in a trait `impl` block for
  an integer type (where `Self::MAX` names the type's constant too). As in rustc, the
  receiver's type must be known where the method is called: `2.pow(3)` and `let x = 2;
  x.pow(3)` are E0319 with rustc's wording for its E0689 ("can't call method `pow` on
  ambiguous numeric type `{integer}`"; write `2_i32.pow(3)` or `let x: i32`). That
  wording is used for any method that an open `{integer}` or `{float}` receiver does not
  find while some numeric type or some trait has one of the name. An `{integer}`
  receiver still finds a trait's method, as in rustc, where the inherent `pow` of the
  type it ends up as is not looked at: `2.pow(2)` with a user trait's `pow` for `i32`
  calls the trait's, in both compilers. Not yet: `pow` in a constant or an array length
  (E0315, function calls in constants), `i32::pow` as a value (E0317), the other integer
  methods (`abs`, `wrapping_*`, `checked_*`, `min`, `max`), and anything for `f32`,
  `f64`, `bool` and `char`.

### The `?` operator

The `?` operator (decision 93): `e?` on an `Option<T>` (or `Result<T, E>`) of the prelude
is the `T` inside `Some` (`Ok`), or returns `None` (`Err(e)`) from the enclosing function at
once, which must return an `Option` (a `Result`). It works in any function or method,
generic ones included (`fn F<T>(o: Option<T>) -> Option<T> { Some(o?) }`), nested in
expressions and in loops. `e` is evaluated into a temporary of the statement, moved (or
copied) as `match` moves its scrutinee by value: `r?` moves a `Result<Token, E>` out of `r`,
and `h.F?` through a reference is E0407 unless the field is `Copy`. The early return drops
the live locals as `return` does, in rustc's order, and so the temporaries of the
enclosing expression evaluated before the `?` (`F(G(), x?)` drops `G()`'s value). rustc's
`Err(From::from(e))` converts the error to the function's error type, and so does Sabiko
(decision 95): the conversion is a call of the prelude's `From::from`, which
monomorphisation resolves to the `impl From<E> for To`; for the same concrete type it is
the reflexive `impl<T> From<T> for T`, and the error simply moves. Errors, with rustc's
E0277 messages: `?` on a value
that is not an `Option` or a `Result` (E0350, "the `?` operator can only be applied to
values that implement `Try`"), in a function returning neither (E0350, also `Main`), on an
`Option` in a function returning a `Result` or the other way round (E0350), outside a
function (a constant's value, E0350; rustc's E0572), an operand whose type is not known yet
(E0313), an error type left unknown (`Ok(1)?`, E0313), and an error type that no `From`
impl converts (E0351, "`?` couldn't convert the error to `B`"). The prelude's
`library/core/convert.sabi` has Rust's standard library's impls among Sabiko's types: the
reflexive one, the lossless conversions between primitives (`i32` to `i64`, `u8` to
`char`, `bool` to `f64`, ...), `T` to `Option<T>` and `&Option<T>` to `Option<&T>` (`&mut`
likewise), checked against rustc on every pair of a table of types
(`crates/sabiko_driver/tests/try_conversions.rs`); a program adds its own (`impl From<u8>
for MyError`). Arrays of up to 12 `T`s convert to tuples of as many `T`s and back, as
in std. An error type `?` leaves open (a literal, `None`) is decided by the one
impl that could convert it, as rustc's selection does: `Err(5)?` in a function returning
`Result<_, u8>` makes the literal a `u8`; with several (`u16` converts from `u8` and
`u16`) it defaults (`i32`, E0351), and an open `None` facing `Option<Option<u8>>` is E0313
(rustc's E0282).

### `From` and `Into`

- `From<T>` and `Into<T>` (decision 95): `pub trait From<T> { fn from(value: T) -> Self; }`
  and `pub trait Into<T> { fn into(self) -> T; }` in the prelude, with Rust's lowercase
  method names, `Into` through the blanket `impl<T, U> Into<U> for T where U: From<T>`.
  `u64::from(1u32)`, `From::from(x)`, `let y: i64 = x.into();`, `T::from(u)` under a bound
  `T: From<U>`. The orphan rule is rustc's: a program may implement `From` (or `Into`)
  when one of the types among the block's type and the trait's arguments is a struct or
  enum of the file and no type parameter of the block appears bare before it (`impl
  From<MyType> for i32` is fine; `impl From<i32> for i64` is E0214, rustc's E0117; `impl<T>
  From<MyType> for T` E0226, rustc's E0210), `&T` and `&mut T` counting as `T` (they are
  fundamental); a block overlapping the prelude's (`impl From<S> for S`) is E0215
  (rustc's E0119). A reference in a program's `impl` header or in a bound's trait
  arguments is E0107 until lifetimes.

### The comparison traits

- `PartialEq<Rhs = Self>` (`eq`, `ne`), `Eq`, `PartialOrd<Rhs = Self>` (`partial_cmp`,
  `lt`, `le`, `gt`, `ge`), `Ord` (`cmp`) and the enum `Ordering` (`library/core/cmp.sabi`,
  decision 126), with Rust's supertraits and provided methods. `a.eq(&b)`, `a.cmp(&b)`,
  `Ord::cmp(&a, &b)` and calls under a bound (`T: Ord`) work for a program's own impls and
  for the built-in ones: each primitive and `()` with itself; `&A` and `&mut A` with a
  reference to what `A` compares with, by the referents' method, of either mutability for
  `PartialEq` and the same one for `PartialOrd`; arrays and slices, of different lengths
  too for slices, element by element and then by length (`eq` compares the lengths first),
  an array with a slice only for `PartialEq`; tuples of up to 12 elements with the same
  type (decision 131). The floats are not `Eq` or `Ord`,
  and NaN has no order (`partial_cmp` is `None`). `str` compares by code unit (§6). `Rhs`
  may be unsized (`T: PartialEq<str>`, `PartialEq::<str>::eq(a, b)`). An operand still
  unknown is decided by the only impl that could apply (`1.eq(&x)`), or is E0313 where
  there are several (`s.eq(Mk())` for a `str`), as in rustc. A program implements the traits for its own types, or for others
  with one of its own as `Rhs` (`impl PartialEq<Meters> for f64`). Not yet:
  `Ord::max`, `min` and `clamp` (they need `where
  Self: Sized`), `Ordering`'s own methods, and `impl PartialEq<str> for S` (E0107). The
  comparison operators call the traits' methods ([Operators](expressions.md#operators)).
- `#[derive(PartialEq, Eq, PartialOrd, Ord)]` (decision 131) implements each trait for the
  type with itself, where its type parameters implement it. `eq` compares the fields
  written as a scalar type (`i32`, `f64`, `bool`, `char`, `()`; not `usize` or
  `isize`) first and then the others, each in declaration order; `partial_cmp`
  and `cmp` are lexicographic. All stop at the first field that decides. Two enum values of
  different variants compare by their discriminants. `partial_cmp` is `Some(self.cmp(other))`
  when the type has no type parameters and derives `Ord` in the same attribute or an earlier
  one, which a field whose `partial_cmp` and `cmp` differ shows. `ne`, `lt`, `le`, `gt` and
  `ge` are the traits' provided methods. A tuple compares with its own type element by element: `eq` and `ne`
  by the same method of each, the order by `partial_cmp` up to the last element, whose own
  `lt`, `le`, `gt` or `ge` decides. Each field's type must implement the trait where the type
  parameters do (E0306 for `PartialEq`, rustc's E0369; E0341, E0277, for the others), and
  the type the supertrait (E0341). A block of the same trait is allowed beside a derive for
  the types the derive does not cover, and E0215 (E0119) otherwise. A panic in a field's
  `#[track_caller]` method is located at the trait's name in the derive; in the `eq` of an
  enum or of a tuple, at a place in the prelude, as in rustc.
- The operators' traits (#117, decision 136): `Add`, `Sub`, `Mul`, `Div`, `Rem`, `BitAnd`,
  `BitOr`, `BitXor`, `Shl` and `Shr`, each `trait Add<Rhs = Self> { type Output; fn add(self,
  rhs: Rhs) -> Self::Output; }` with the method named as in Rust, and `Neg` and `Not`
  without `Rhs`. The [operators](expressions.md#operators) call them, whatever hides their
  names. The language implements them for the primitive types and for one shared reference
  to one on either side, so their methods can be called (`1.add(2)`) and bounds hold (`G(&1)`
  for `T: Neg`). An implementation for a reference, or with one as `Rhs`, is E0107 (Phase 9).
- The traits of the compound assignments (#117, decision 137): `AddAssign`, `SubAssign` and so
  on for the ten binary operators above, each `trait AddAssign<Rhs = Self> { fn
  add_assign(&mut self, rhs: Rhs); }`. The language implements them for the primitive types,
  with the value or one shared reference to it on the right.
- `Ordering` and the operators' traits are in `std::cmp` and `std::ops` in Rust, outside its
  prelude. Until a program can write `use` (Phase 9) their names are visible as if imported
  with a glob: a program's own item of the name hides it. The methods of such a trait step
  back for those of the program's own traits with the same name (`1i32.add(2)` for a `trait
  Money { fn add(..); }`) unless the program names the trait somewhere, which in Rust would
  need the import.

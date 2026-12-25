# Sabiko language specification (skeleton)

Status: skeleton. Sections are filled in as each phase lands; the plan in `PLAN.md`
names which phase owns which section.

## 1. Lexical structure (Phase 1)
- Source encoding, whitespace, comments
- Identifiers and naming conventions (PascalCase items, camelCase locals)
- Keywords
- Literals: integer, float, bool, char, string
- Punctuation and operators

## 2. Syntax (Phase 1, extended by 5, 6, 9)
- Items: `fn`, `struct`, `enum`, `trait`, `impl`, `const`, `mod`, `use`, `extern "dotnet"`
- Outer attributes as in Rust: `#[path]`, `#[path(tokens)]` (or `[...]`, `{...}`) and
  `#[path = tokens]`, with delimiters that nest and match (E0100 otherwise); only
  `derive` of `Copy`, `Clone`, `PartialEq`, `Eq`, `PartialOrd` and `Ord` is interpreted so
  far (decisions 86, 122 and 131; another trait is E0107)
- Inherent `impl` blocks (Phase 5, #7): `impl Type { fn ... }`, any number per type,
  before or after the struct. The members are functions and constants (`const N: i32 =
  4;`, #48), with attributes, doc comments and `pub` as on items; a function member may
  take `self`, `mut self`, `&self` or `&mut self` as its first parameter (a method). A
  `self` parameter outside an `impl` block, or not first, is E0110. Not yet supported
  (E0107): `self: Type`, `&'a self`; and, unstable in Rust, associated types here
- Traits (Phase 6, #116, decision 84): `trait Name: Super1 + Super2 { fn Required(&self)
  -> T; fn Provided(&self) { .. } }`, whose members are methods and associated
  functions, required (no body, `;`) or provided (a body), each with any receiver and
  generic parameters of its own; and `impl<T: B> Name for Type where T: C { .. }`, whose
  members are the trait's methods, constants and associated types. A required method's parameters are
  `name: Type` or `_: Type`: any other pattern, `mut name` and a parenthesised `(name)`
  included, is E0115, and so is the receiver `mut self` (rustc's E0642 and its lint
  `patterns_in_fns_without_body`, decision 109). A trait may declare associated constants
  (#116, decision 85), required (`const N: u32;`) or provided (`const N: u32 = 4;`); a
  constant elsewhere needs its value (E0100, rustc's "free constant item without body").
  A trait may be generic (#117, decision 95): `trait From<T>`, `trait Add<Rhs = Self>`,
  with defaults only on a trait's parameters (elsewhere E0107), trailing (E0114), and no bounds on them
  (E0107); `?Sized` and lifetime bounds are E0107. A trait may declare associated types
  (#117, decision 125), `type Item;`, which each `impl` block gives, `type Item = T;`
  (§11); a bound, a `where` clause, generic parameters or a default on one are E0107
  `Clone`, `Copy` and `Drop` are traits the compiler defines (§11.2), `From` and `Into`
  the `core` prelude, and so are the comparison traits (§3)
- Bounds: `T: A + B` on the type parameters of functions and `impl` blocks, and `where
  T: A` clauses on functions and `impl` blocks whose types are type parameters (any
  other type is E0107), with a generic trait's arguments (`T: From<U>`; the parameters
  without a default are required, E0222, rustc's E0107). Bounds on the parameters of a
  struct or an enum are E0107. `<T as Trait>::Name` paths and `T: Trait<Name = U>` are not
  supported yet
- Paths: `Type::Name` (exactly two segments) names an associated function or constant,
  or a primitive type's associated constant (`i32::MAX`) or prelude function
  (`i32::pow`, decision 117); `Self` (in a
  type, a struct literal, a path or as a unit-struct value) and `self` (a value) begin a
  path like an identifier. In a type, `T::Name` and `Self::Name` name an associated type;
  longer paths are E0107 until modules (Phase 9)
- Generic functions (Phase 6, #114, decision 82): `fn F<T, U>(..)`, free or in an `impl`
  block. Generic arguments may follow any path segment: `F::<i32, _>(..)` (turbofish) in
  expressions and patterns, `Name<A, B>` or `Name::<A, B>` in types and after a cast
  (`x as W<T>`; as in rustc, a `<` there always starts generic arguments), and
  `e.M::<T>(..)` on method calls; a `>>` closes two lists. Generic arguments anywhere
  else are E0223 (rustc's E0109); the wrong number is E0222 (rustc's E0107). Not yet
  supported (E0107): lifetime parameters (Phase 9), `const` parameters and parameter
  defaults
- Generic structs and enums (#115, decision 83): `struct Pair<A, B> { .. }`, `enum
  Opt<T> { .. }`, and `impl<A, B> Pair<A, B> { .. }`, whose parameters must be the
  type's, in order, each once (E0107 otherwise: `impl<T> Pair<T, T>`, `impl Pair<i32,
  bool>`). A type needs its arguments (`Pair<i32, bool>`; `Pair` alone is E0222); an
  expression or pattern may leave them to inference or write them after the type's
  segment (`Pair::<i32, bool> { .. }`, `Opt::<i32>::None`, `Pair::<u8, u8>::New(..)`) or
  the variant's (`Opt::None::<i32>`). Every parameter must be used in a field (E0340,
  rustc's E0392): itself, or as the argument for a parameter that is used
- Method calls `e.Name(args)`; a struct literal may be a receiver outside `if`/`while`
  conditions (`Math { Base: 3 }.Fact(5)`), and `5.Triple()` lexes as `5`, `.`, `Triple`
- The postfix `?` operator (`e?`, #13, decision 93), binding as tightly as a call, field
  access or index (`a.F()?.G`, `*o?` is `*(o?)`)
- Statements and expressions
- Nesting is limited to 256 levels (`sabiko_parser::MAX_NESTING`, clang's default bracket
  depth); deeper input is a fatal E0109, where rustc has no fixed limit. A level is a
  nested expression (parentheses, a block's statement, a call argument, an `else if`), a
  prefix operator, each binary operator or cast of a chain, each postfix call, index or
  field access, or a `&` in a type; `&&` counts twice
- Enums (Phase 5, #8): `enum E { A, B(T, U), C { F: T }, D = 3 }`, non-generic (generic
  parameters are E0107 until Phase 6), with `#[derive(Copy, Clone)]` and `impl` blocks
  (also `impl Drop for E`) as for structs. Variants are named `E::V` or `Self::V`: a unit
  variant is a value, a tuple variant a constructor `E::V(a, b)`, a struct variant a
  literal `E::V { F: a }`. A struct-like variant's fields take doc comments but not `pub`
  (E0100, rustc's E0449)
- Patterns (#6, #8): `_`; bindings `x`, `mut x`, `ref x`, `ref mut x`, each optionally
  `@ subpattern`; literals (integer, possibly negated, float, `bool`, `char`) and ranges
  `a..=b`, `a..b` and the half-open `a..`, `..=b`, `..b` (#49) whose bounds are literals
  or constants (a local is E0315, rustc's E0080; `a..=` is E0102, rustc's E0586);
  reference patterns `&p` and `&mut p` (#49; `&&p` is two, and a range under `&` needs
  parentheses, `&(0..=5)`, E0100 otherwise as in rustc); paths `E::V`; tuple patterns
  `(p, ..)`, tuple-variant patterns `E::V(p, ..)` and struct patterns `S { F: p, G, ref H,
  .. }` (struct or struct variant), with at most one `..` among the elements (a `..`
  anywhere else, `&..` or a whole pattern `..`, is E0100, rustc's "`..` patterns are not
  allowed here"); or-patterns
  `p | q` (a leading `|` is allowed in a `match` arm and an `if let`); `(p)` is `p`. A lone
  identifier that names a constant or a unit struct compares instead of binding, as in
  rustc; with `mut`, `ref`, `ref mut` or `@` it can only bind, and a binding named like a
  constant, unit struct or unit variant in scope, or like a tuple variant, is E0225
  (rustc's E0530, "let bindings cannot shadow constants"; #139). A string literal pattern matches a `&str` (#10). A top-level or-pattern in a `let`
  or a parameter needs parentheses (E0100, as in rustc). Slice patterns (#45): `[p, q]`,
  with one `..` for any number of elements (a second is E0113), which `x @ ..` binds, only
  there (`(a, x @ ..)` is E0100). A range without an end needs parentheses among the
  elements (`[(1..), a]`; E0107 without, rustc's unstable half-open ranges in slices)
- `match e { p if guard => body, .. }`; the scrutinee may not be a bare struct literal
  (E0108). A block-like arm body needs no comma. `if let p = e { .. } else { .. }`, `while
  let p = e { .. }` and `let p = e else { .. };`. Let chains (edition 2024, #86): the
  condition of an `if` or `while` may join `let p = e` operands and other operands with
  `&&` (`if let Some(x) = a && x > 0 && let Ok(y) = F(x) { .. }`); a `let`'s scrutinee
  binds tighter than `&&` and `||`. A match guard may be one too (`p if let q = e && c =>`,
  #98), whose `let`s bind for the rest of the guard and the arm. A `let` anywhere else
  (under `||`, `!`, parentheses or a comparison, nested in another `let`, or outside a
  condition or guard) is E0102 "expected an expression, found `let` statement", as in
  rustc. The initialiser of a `let`-`else` may
  not end with `}` or be a lazy boolean (E0100)
- `break e` and `return e` take an operand when the next token can begin an expression
  (`return as i32` is a cast of `!`, #50). Where a struct literal may not be bare (an
  `if`/`while` condition, a `let`'s scrutinee in one, a match scrutinee), `break` leaves a
  `{` to the body (`loop { if break {} }`) and `return` takes it as its operand, so `if x
  == return {}` has no body (E0100) and the second block of `if return { 1 } {}` is one
  (#198, decision 115, rustc's rule). The operand of either is parsed with no restriction,
  whatever the jump is in: a struct literal is bare in it (`match return S { X: 1 } {}`), a
  path before a `{` is a struct literal's (`if break n {}` has no body; `self { .. }` is
  one too and names no struct, E0201), a `break` in it takes a `{` (`if return break {}
  {}`), and `let` is not an expression there. A match guard restricts nothing, nor does
  the scrutinee of a `let` in one (`p if let S { X: 1 } = S { X: n } => ..`)
- Types: primitives, references, tuples (`(A,)`, `(A, B)`, ...; `(A)` is `A`), arrays
  `[T; N]`, slices `[T]`, named types, generics
- Arrays and slices (Phase 5, #9): array literals `[a, b, c]` and `[]` (a trailing comma
  is allowed), repeat expressions `[x; N]`, indexing `e[i]` and `e.len()`. The length `N`
  of `[T; N]` and `[x; N]` is a constant expression of its own (rustc's anonymous
  constant)
- Ranges (#10): `a..b`, `a..`, `..b`, `..`, `a..=b` and `..=b`, only as the whole index of
  `e[...]` (`&s[1..3]`, `&mut a[i..]`); the bounds are parsed at the precedence of `||`,
  as in rustc, and `..=` needs an end (E0102). A range anywhere else, a value of type
  `Range<T>` in Rust, is E0107 until generic types (Phase 6)
- Tuple expressions `(a,)`, `(a, b)`; `(e)` is a parenthesised expression. Element access
  `t.0` takes a decimal index as written; `t.0.1` (lexed as `t`, `.`, the float `0.1`) is
  two accesses, as in rustc, and a suffixed index (`t.0u8`) is a syntax error (E0100)

## 3. Names and modules (Phase 2, 9)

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
  `Option<Token>` moves, and `Some(1).lt(&None)` is `false` (the operators do not use the
  traits yet).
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
  Self: Sized`), `Ordering`'s own methods, `impl PartialEq<str> for S` (E0107), and the
  operators, which do not use the traits: `a == b` on a program's type stays E0306.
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
- `Ordering` is `std::cmp::Ordering` in Rust, outside its prelude. Until a program can
  write `use` (Phase 9) its name is visible as if imported with a glob: a program's own
  item of the name hides it.

## 4. Types (Phase 2, 5, 6)
- Primitive mapping to the .NET Common Type System
- Structs and layout
- Enums and layout: see §10 (Enums) and §11.2
- References and the `ref struct` rule
- `unmanaged` and `Copy`
- Traits and interfaces, generics and constraints

## 5. Ownership and borrowing (Phase 3, 9)
- Moves and copies
- Loans, liveness, conflicts
- Partial borrows
- Lifetime elision, explicit lifetimes

## 6. Mutability (Phase 2)

## 7. Drop and panics (Phase 4, 5)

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
  statement drops its value at its end. `let _ = place;` does nothing (§11.4).
- `drop` cannot be called (E0323, rustc's E0040), and there is no `std::mem::drop` yet:
  passing a value to a function that takes it by value drops it there.
- The implicit drop needs no `mut` binding. A drop at a scope end invalidates every loan
  of the value (E0413), an assignment that drops the old value every loan of the place
  (E0410), but a drop is not a use of the references a value holds: dropping a `(&T, D)`
  does not keep its loan alive. No non-`Copy` field may be moved out of a value whose type
  implements `Drop` (E0418, rustc's E0509); `Copy` fields can be read. Inside `drop`,
  `self` is `&mut S`.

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

## 8. Memory model (Phase 7)
- `Box<T>`, `Gc<T>`, `Cell<T>`, `RefCell<T>`, `Arena`
- Strings and collections

## 9. .NET interop (Phase 8)
- Import mapping (`ref`/`in`/`out`, classes, exceptions, nullability)
- Export shape (attributes, `IDisposable`, naming)

## 10. Lowering to CIL (Phase 4 onward)

Implemented by `sabiko_codegen` (textual IL assembled by `ilasm`; decision 3).

Enums (decision 57). An enum is a top-level `public sequential ansi sealed` value type like
a struct: a field `Tag` (`Tag_` if a variant is called `Tag`) holding the variant's
discriminant, `int32` unless a discriminant needs `int64`, then one public field per
variant that has fields, named after the variant, of a nested `sequential` value type
`<Variant>Payload` (decision 59) holding the variant's fields (a struct variant's by name, a tuple variant's
as `Item1`, `Item2`, ...). Payloads do not overlap yet (decision 15). An enum without
variants still has its `Tag`. C# reads `Shape::Rect { W, H }` as `s.Tag == 2` and
`s.Rect.W`. A variant value is built in place like a struct literal: `initobj`, the tag,
then each payload field through `ldflda` of the payload; a downcast place `(e as V).F` is
`ldflda E::V` then the field; `discriminant(e)` loads the tag and widens it to `native
int`; a fieldless enum cast with `as` loads the tag of the value and converts it like an
integer of the tag's type. A `switchInt` on a discriminant compares with each target in
turn. Drop glue of an enum with drop glue calls its own `drop` (if any), then one helper
per variant with droppable fields, which returns at once unless the enum holds its
variant and otherwise drops the variant's fields in order, each step protected like a
struct's. Fake borrows (match guards) emit nothing and their temporaries have no local.

Methods (decision 53). Every function of a struct's `impl` blocks, method or not, is a
`public static` method of the struct's own value type, its receiver the first parameter:
`&self` is `[in] valuetype P&` with `IsReadOnlyAttribute`, `&mut self` a `valuetype P&`,
`self` a `valuetype P`, as any parameter of those types (decision 32). A call, method
syntax or `P::Name(..)`, is a direct `call ... 'P'::'Name'(..)`. A field and a method of
one name coexist (CLI member names are per kind). `Main` is the entry point only as a free
function.

Assembly and module layout. One source file is one assembly and one module, named after
the file stem; the assembly references `System.Runtime` and `Sabiko.Runtime`. Each `struct`
is a top-level `public sequential ansi sealed` value type extending `System.ValueType`
with one public field per Sabiko field in declaration order (an empty struct gets
`.size 1`). Functions are `public static` methods of one `public abstract sealed` class
named after the module in PascalCase (`hello.sabi` gives `Hello`; `Module` is appended if a
struct has that name). `const` items have no representation: their values are inlined,
except arrays, which are static fields (below, decision 124).
Every user identifier is quoted in the IL. ilasm takes a class, field or method name of at
most 1023 bytes: a longer one, an instance's (`D<((i32, i32), (i32, i32))>` grows fast) or
an identifier's own, is written as its first 200 bytes, `~` and the 128-bit FNV-1a hash of
the whole name in hex, the same on every build and platform; C# sees it by that name
(decision 119). An executable additionally has a private
`<EntryPoint>` method (§7) that calls `Main`, which must take no parameters and return
`()` (E0501).

Types. `i8 i16 i32 i64 isize` are `int8 int16 int32 int64 native int`; `u8 u16 u32 u64
usize` are `uint8 uint16 uint32 uint64 native uint`; `i128`/`u128` are the value types
`System.Int128`/`System.UInt128` (decision 42); `f32`/`f64` are `float32`/`float64`;
`bool` is `bool`; `char` is `char` (a UTF-16 code unit, decision 31); a struct is
`valuetype Name`. `&T` and `&mut T` are managed pointers `T&`; in signatures an `&T`
parameter is `[in]` and an `&T` return carries
`modreq(System.Runtime.InteropServices.InAttribute)`, and the parameter (or the return
value) has the `IsReadOnlyAttribute` custom attribute, so C# sees `in T` and `ref readonly
T`, as C# itself emits them for a non-virtual method (decision 59);
`&mut T` is a plain `ref T`. An enum (decisions 15 and 57, names by decision 59) is a
`sequential` value type with a `Tag` field (`int32`, or `int64` when a discriminant needs
it; `Tag_` when a variant is called `Tag`) holding the discriminant, then one field per
variant with fields, named after the variant, of a nested value type `<Variant>Payload`
(`_` appended while that names another member) holding a struct variant's fields by name
and a tuple variant's as `Item1`, `Item2`, ...; C# reads `Shape::Rect { W, H }` as
`s.Tag` and `s.Rect.W` (`tests/interop/enum_layout`). `&str` is `System.ReadOnlySpan<char>` by value. A tuple
(decision 52) is a `System.ValueTuple` instantiation, as in C#: arities 1 to 7 hold their
elements in `Item1`..`Item7`, a longer tuple is the eight-parameter `ValueTuple` whose
`Rest` holds the tuple of the remaining elements (`t.7` is `t.Rest.Item1`); a tuple with a
reference anywhere among its elements (also `&str`, or a nested tuple holding one) cannot
be a generic argument and is instead a `ref struct` (`IsByRefLikeAttribute`) generated
into the module, named after the Sabiko type (`'(&mut i64, &i64)'`), with fields
`Item1`..`ItemN` and a constructor taking the elements. `()` is `void` as a return type;
where a `()` value must be stored (a parameter, a struct field, a tuple element) it is a
`Sabiko.Runtime.Unit`, an empty struct; locals and temporaries of type `()`, `!`, a
reference to `!` (`&!`, `&&!`, ...) or a tuple with such an element have no storage
(decisions 32, 44 and 52), and assignments to them are dropped. No `()` value is ever
loaded or stored; a call or tuple-constructor argument of type `()` loads a zero-initialised
`Unit` local instead. A reference to `()` (`&()`, `&mut ()`, `&&()`, ...) is lowered
exactly as `()` is (decision 64): it has one observable value, so it has no storage in a
local, is a `Unit` as a parameter or tuple element and `void` as a return type, and a read
through it reads nothing. `!` and references to it are lowered the same way where a
generic instance needs storage for one (decision 103): the `Some` payload of an
`Option<&!>` or `Option<!>`, the `Err` payload of a `Result<i32, !>`, a field of a user
`W<!>` and a parameter of `F::<!>` are `Unit`s nothing writes or reads. A tuple or array
with an uninhabited element keeps its layout there (`(i32, !)` is
``ValueTuple`2<int32, Unit>``, `[!; 2]` an inline array of `Unit`). Code that reads a value
of an uninhabited type never runs, and a block ends at the first such read (MIR, after
copy forwarding): the read becomes a mention of the indexed places read up to it, so their
bounds checks still run (`e[i]` for `e: [!; 0]` panics, as in rustc), then `unreachable`.
That covers the arm of a match on a `!` payload (`Some(x) => PrintLine(x)` on an
`Option<!>`) and the code an instance at `!` holds for a value that cannot exist
(`Some(v) => Consume((1, v))`); no argument or operand of an uninhabited type reaches
code generation (a call whose result is `!` still does), which the MIR validator checks
after the pass. A part with a value of an uninhabited place without storage (`p.0` for a
local `p: (i32, !)`, `r.0` for `r: &(i32, !)`, `a.len()` for `a: [!; 2]`) is reached
through a scratch local of the place's type; it never runs either.

References to references (#11, decision 64). The CLR has no pointer to a managed pointer,
and a managed pointer can be neither a generic argument nor a field of anything but a
`ref struct`. A reference that something else points at, or that a tuple holds, is
therefore kept in a wrapper generated into the module: `Ref<T>` (`'Ref`1'`) for a shared
reference and `RefMut<T>` (`'RefMut`1'`) for a mutable one, each a `readonly ref struct`
with one `initonly` field `Value`, a managed pointer to `T` (`ref readonly T` and `ref T`
to C#, the former marked with `IsReadOnlyAttribute`), and a constructor taking that
pointer. The type parameter is `byreflike` (C#'s `allows ref struct`), so wrappers nest:
`T` is the referent's own storage type, itself a wrapper for `&&&i32`
(`Ref<Ref<int32>>`). The wrapper is the storage of a reference place in three cases: a
local holding a reference that some borrow (not a guard's fake borrow) takes the address
of (`let rr = &r;`, `&mut r`, also a two-phase borrow), which is declared as the wrapper;
a parameter likewise borrowed, which keeps its `T&` (`[in] T&`) type in the signature and
is copied into a wrapper local on entry (`ldarg; newobj; stloc`); and every tuple element
of reference type, so a tuple with references (decision 52) has `Ref<T>`/`RefMut<T>`
fields while its constructor still takes the managed pointers and wraps them. A reference
to a reference is then a managed pointer to a wrapper (`&&i32` is `Ref<int32>&`, `[in]` as
a parameter like any `&T`), and the place it points to is a wrapper. Reading a reference
from a wrapper place loads the wrapper's address (`ldloca`, `ldflda`, or the outer
pointer) and its `Value` (`ldfld !0& valuetype 'Ref`1'<int32>::'Value'`); writing one
builds a new wrapper (`newobj`) and stores it whole over the old one (`stloc`, `stfld`,
`stobj`), so nothing writes `Value` after construction. Other reference locals and
parameters stay plain managed pointers. `&str` and `&[T]` are span values, not pointers, so
`&&str` is a managed pointer to a `ReadOnlySpan<char>` and needs no wrapper (a wrapper
appears at `&&&str`). An array or slice element of reference type is held in its wrapper
too (decision 77, below).

Arrays and slices (#9, decision 61). An array type `[T; N]` is a value type generated into
the module and named after the Sabiko type (`'[i32; 3]'`): for `N > 0` a `sequential`
struct with one field `Element` of type `T` and `[InlineArray(N)]`, which makes the
runtime lay out `N` elements (C# 12's inline arrays; the same layout as C#'s fixed-size
buffers); for `N = 0` an empty struct (the runtime rejects an inline array of length 0).
A reference to an array is a managed pointer to that struct (`'[i32; 3]'&`, `[in]` when
shared, as for any `&T`). `&[T]` is `System.ReadOnlySpan<T>` and `&mut [T]` is
`System.Span<T>`, by value, as for `&str`. An element is reached through a span over the
array's elements, `MemoryMarshal.CreateSpan(ref a.Element, N)`, or over the slice itself,
and the span's `get_Item`; before that, the index (a `native uint`) is compared, unsigned,
with the length widened by `conv.i` (the shape after which RyuJIT drops the span's own
check in a `while i < s.len()` loop), and a failure calls
`Sabiko.Runtime.Checks::IndexOutOfBounds(native uint len, native uint index, string
location)`, which panics with rustc's `index out of bounds: the len is {len} but the index
is {index}` at the indexing expression's location, in release builds too. An element a
slice pattern matches (decision 123) is reached without a check: the pattern's length test,
`Length` compared with the number of elements it asks for, precedes it (an array needs
none). It is `Unsafe.Add(ref a.Element, i)` in an array and `get_Item` in a slice, at
`Length - i` when counted from the end; `rest @ ..` of a slice is the span's `Slice`, and of
an array a `[T; M]` in place, `Unsafe.As<T, '[T; M]'>` of its first element. Every use of an
element place checks its indices: reads, writes, borrows and `let _ = a[i];`. An array
literal is built in a scratch local through a span; `[x; N]` reads `x` once and fills the
elements with `Span<T>.Fill`, or is `initobj` for a zero constant. Unsizing (`&[T; N]` to
`&[T]`) is `CreateReadOnlySpan`/`CreateSpan` over the array's elements; `&mut [T]` to
`&[T]` is `Span<T>`'s implicit conversion. `.len()` of an array is the constant `N`, of a
slice the span's `Length`. A constant of array type is a static field `Value` of a class of
its own (`'const N'`), filled by its static constructor from the method `Build`; equal
constants from one source share it. A use loads the field, or its address where the value is
only read, so `T[i]` copies nothing. An array holding strings cannot be in a static field:
`Build` is called at each use (decision 124). An array with drop glue gets glue that drops its elements first
to last, each in a protected region whose `fault` handler drops the remaining ones. Not
lowered yet (E0500): arrays longer than `int32::MAX`, which the CLR cannot count (an
inline array's length and a span's are an `int32`). The type is accepted by every check,
as in rustc, and reported where code generation lowers it, once at each place: a
parameter, a local, an expression of the type, an indexed or sliced place, and for a
drop the declaration of the dropped variable. Where that
place is in an instance (a field of `Option<[T; N]>` or of the program's own generic
type, a local of a generic function or of a prelude method), the error also labels the
program's code that needed the instance, "instantiated here" (decision 112). In an
instance of the prelude's code it is reported once for that code of the program, not once
for each place of the prelude's source, and only when the program's code there is not
reported itself.

Arrays and slices of references (#43, decision 77). An element type that holds a reference
(a reference, `&str`, `&[T]`, a tuple or array with references) is stored as a reference
place is: a reference lowered to a managed pointer in its `Ref<T>`/`RefMut<T>` wrapper
(decision 64), a span or a generated `ref struct` as it is. An array of such elements is
the same inline array marked `IsByRefLike`, a `ref struct` (`'[&i32; 2]'` has an `Element`
of type `Ref<int32>`, `'[&str; 2]'` one of `ReadOnlySpan<char>`). `Span<T>` and
`ReadOnlySpan<T>` cannot hold a `ref struct`, so a slice of such elements, `&[&T]` or
`&mut [&mut T]`, is a generated view instead: ``'Slice`1'<byreflike T>`` (shared) or
``'SliceMut`1'<byreflike T>`` (mutable), a `ref struct` with a managed pointer to the first
element and an `int32` length, whose members mirror the span's (`get_Length`, `get_Item`
returning `ref readonly T` or `ref T`, `Slice(start, length)`, `Fill`, and the mutable
view's conversion to the shared one), reaching the elements through `Unsafe.Add`, whose
parameter allows `ref struct`s. Elements are read and written as wrapper places: loading
`a[i]` of type `&i32` loads the element's address and the wrapper's `Value`, storing one
builds a new wrapper over the old, and `&a[i]` is a pointer to the wrapper (a `&&i32`). A
dereference of an element (`*a[i]`) checks the index first at the element's own span, where
rustc locates the panic, then reads through the wrapper.
Unsizing builds the view from the array's first element and length; everything else
(bounds checks and their panics, sub-slicing, `.len()`) is the span path unchanged.

Strings and range slicing (#10, decision 62). A `str` place is reached like a `[char]`
one, through its `ReadOnlySpan<char>`; `.len()` is the span's `Length`. MIR lowers `e[a..b]`
as rustc lowers its `Index::index` (`IndexMut::index_mut` where the place is written,
borrowed `&mut` or bound `ref mut`) call: the base is borrowed first (an array's borrow
unsized to a span), then the bounds are evaluated, then `Subslice(base, a..b)` makes the
sub-slice, a reference of the base's type that borrows what the base does; the place is
the sub-slice behind it. The backend loads the span, compares the bounds unsigned with its
length and each other in rustc's order (`b <= len`, `b < len` for `..=b`, then `a <= b`,
`a <= b + 1` for `..=b`), and calls the span's `Slice(start, length)`; a failure calls
`Sabiko.Runtime.Checks::StrSliceFail` or `SliceFail(native uint start, native uint end,
bool inclusive, native uint len, string location)`, which pick rustc's message (`start
byte index 7 is out of bounds for string of length 5`, `end byte index ...`, `byte range
starts at 3 but ends at 1`; for slices `range start index 7 out of range for slice of
length 5`, `range end index ...`, `slice index starts at 3 but ends at 1`), located at the
`[`, where rustc locates a panic of the `Index` call, in release builds too. `&s[..]` is
the span itself. A comparison of two `&str` calls `Sabiko.Runtime.Str::Equal` (`==`,
`!=`) or `Str::Compare` (the orderings), `MemoryExtensions.SequenceEqual` and
`SequenceCompareTo` underneath; a string literal pattern is such a comparison. A string
literal holding a NUL is a `ldstr bytearray (...)`, since `ilasm` ends a quoted string at
an escaped NUL.

Statements and expressions. After borrow checking, copy forwarding (decision 51,
`sabiko_mir::forward`) replaces a compiler temporary that holds a copy of a place
(`_t = copy p`, which MIR building makes for every operand, decision 36) by the place
itself at its single use when that use is later in the same block and nothing in between
can write the memory the place reads: no assignment to `p`'s local, `p`'s local never
borrowed, and, for a place read through a reference, no assignment through a reference or
to a borrowed local in between; calls end blocks, so none can run in between. Copies
nothing reads are deleted. `--emit=mir` prints the MIR before this pass, as the borrow
checker sees it; `--emit=mir-elaborated` after drop elaboration (decision 55), the pass
before it. The backend then walks the MIR (§11); every statement and terminator
becomes an instruction sequence. MIR locals become IL locals (`.locals init`, listing only
the locals the code uses) and MIR arguments IL arguments, except that a user local or
temporary assigned once (not by a struct literal; a tuple is fine) and read once by a whole-local operand,
never borrowed or projected, keeps its value on the evaluation stack when the statement
that reads it starts by loading it (decision 51): the `stloc`/`ldloc` pair is dropped.
Otherwise the value is stored after all (`stloc`, or `dup; stloc` when the reader loads it
twice, as a division's checks do). Values waiting on the stack are taken last-in
first-out, so `F(a) + G(b)` keeps both results there; the stack is otherwise empty between
statements and at block labels, except that values may stay on it into a block entered
only by falling through from its single predecessor (a call's continuation). An assignment
to the return place followed only by the return leaves its value for the `ret`. Nothing is
computed or read at a different time than without these steps. Blocks are emitted in
reverse postorder of a depth-first walk from `bb0` (a `switchInt`'s `otherwise` successor
falling through), so the only backward branches are loop back edges: the JIT compiles a
method with a backward branch as a loop (instrumented Tier0, OSR). A jump to a block that
only returns is emitted as `ldloc; ret` in place. A place is accessed through its address: `ldloca`/`ldarga` for a local or
argument, `ldflda` for a field (a tuple element past the seventh first goes through
`ldflda Rest`), the pointer value itself for `*r`; the final load or store is
`ldloc`/`stloc`, `ldfld`/`stfld` or `ldind.*`/`stind.*` (`ldobj`/`stobj` for structs and
tuples). The fields of a `ValueTuple` instantiation are referenced by their generic
declaration, as C# does (`ldfld !1` of `Item2`, whose declared type is the second type
parameter).
`&place` is that address; `&mut *r` is `r` itself. A struct literal is built in its
destination local with `initobj` and one `stfld` per field (none for a `()` field), or
staged through a temporary when the destination is a projection or is read by one of the
fields. A tuple is built on the stack, as Roslyn builds one: its elements are pushed left
to right and `newobj` calls the tuple type's constructor (an eight-parameter `ValueTuple`
first builds its `Rest` the same way); every element is read before the tuple is stored,
so `p = (p.1, p.0)` reads both elements first. Calls are `call`
with the callee's full signature; `Print`/`PrintLine` select the runtime overload by the
argument's type (an argument behind references is dereferenced to its value first) and `Panic` calls `Sabiko.Runtime.Panic::Fail`; a call that cannot return,
and `unreachable`, are followed by `call Sabiko.Runtime.Checks::Unreachable()`, `ldnull`,
`throw`. `if` is `brfalse`, other `switchInt`s a `beq`
chain; `return` loads the return local and `ret`.

Arithmetic follows Rust. In release builds `+`, `-`, `*` are the plain opcodes and
values narrower than `int32` (`i8 i16 u8 u16`), which compute at `int32` width, are
truncated after every operation with `conv.*`; negation is `neg`. In debug builds every
`+`, `-`, `*` and unary `-` (as `0 - x`) is checked explicitly (decision 43; a negated
integer literal is one constant already in MIR, as in rustc, while `-C` for a constant
`C` holding the type's minimum panics like any other negation): narrow types
compute exactly at `int32` width and `i32`/`u32` at `int64` width (operands widened with
`conv.i8`/`conv.u8`), and the result must equal its own truncation to the type (`dup; dup;
conv.i1; beq`, with `conv.i8` after the truncation for the 32-bit types); `i64`, `u64`,
`isize`, `usize`, `i128` and `u128` call `Sabiko.Runtime.Arithmetic::AddOverflows`,
`SubOverflows` or `MulOverflows`, which return whether the exact result overflowed and
store the wrapped one through a `T&` to a scratch local. A failed check, here and for
division, remainder and shifts below, loads its location and calls the check's throw
helper in `Sabiko.Runtime.Checks` (`AddOverflow`, `SubtractOverflow`, `MultiplyOverflow`,
`ExponentiateOverflow` for a multiplication inside an integer's `pow`, `NegateOverflow`, `DivideByZero`, `DivideOverflow`, `RemainderByZero`,
`RemainderOverflow`, `ShiftLeftOverflow`, `ShiftRightOverflow`, each `(string location)`),
which throws `PanicException(message, location)` with Rust's message; the call is
followed by `ldnull; throw`, never reached, which ends the block for the verifier and
marks it cold for the JIT (`ldstr`, `call`, `ldnull`, `throw`: 12 bytes, decision 51). No
`.ovf` opcode is emitted. Division and remainder are `div`/`rem` (`.un` for unsigned) preceded by
explicit checks that throw a `PanicException` with Rust's message: a zero divisor, and for
signed types `MIN` divided by `-1`; a check is dropped when a constant operand rules it out
(`x % 7` needs none). The checks run in release builds too, as in Rust, and are needed
because the CLR computes narrow types at `int32` width, where `i8::MIN % -1` is 0. `!` on `bool` is `ceq 0`, on integers `not` followed by
re-narrowing for unsigned types. Shifts convert the amount to `int32`; debug builds first
compare it unsigned against the left operand's bit width and throw a `PanicException`
("attempt to shift left with overflow") when it is not smaller, release builds mask it with
`bits - 1`; `>>` is `shr` for signed and `shr.un` for unsigned left operands, and `<<` on a
narrow type truncates. Comparisons are `ceq`/`clt`/`cgt` with the `.un` forms for unsigned
integers, `bool` and `char`; `!=`, `<=` and `>=` negate the opposite comparison, using the
unordered forms on floats so that any comparison with NaN but `!=` is false. A comparison of
references is the comparison of the referents: MIR building evaluates each operand to a
shared reference temporary (a place operand is reborrowed, `&*r`, so a `&mut` is not
moved), and the comparison reads `*l` and `*r` (`ldind.*`) after both operands ran, as
rustc's `PartialEq::eq(&l, &r)` does. The referents therefore stay borrowed while the right
operand runs (`r == { *r = 3; s }` is E0410, rustc E0506). rustc also borrows the left
operand's reference *itself* (`&r`), so a left place operand gets a shallow fake borrow
(`&fake shallow r`, decision 63) kept live until the comparison: assigning, moving or
mutably borrowing `r` (or a prefix of it: `t = ..` for `t.0`, `a[j] = ..` for `a[i]`) in
the right operand is a conflict, as in rustc (`r == { r = &y; r }` is E0410, rustc E0506),
and so is reassigning a compared `&str` place (`s == { s = "b"; s }`), which is copied
rather than reborrowed. A conflict both borrows see is reported once, as the reborrow's.
The fake borrow emits no code and does not count as borrowing `r` for copy forwarding, so a
comparison compiles to the same IL as without it. Casts: integer
to integer `conv.*` chosen by the target, with sign extension decided by the source
(`conv.i8` from signed, `conv.u8` from unsigned sources); integer to float `conv.r4`/`conv.r8`
preceded by `conv.r.un` for unsigned sources; float to `i32`/`i64`/`isize` and their
unsigned counterparts rely on the CLR's saturating conversions (NaN gives 0); float to a
narrow type clamps with `System.Math.Clamp` first, because the CLR only saturates to 32
bits. Constants are `ldc.i4`/`ldc.i8` (with `conv.i`/`conv.u` for the native widths),
`ldc.r4`/`ldc.r8` (non-finite values by bit pattern), and `ldstr` converted with
`String::op_Implicit` for `&str`. `.maxstack` is computed exactly.

128-bit integers (decision 42). An `i128`/`u128` constant is `newobj
Int128::.ctor(uint64 upper, uint64 lower)`. Every operator is a `call` to the operator
method of `System.Int128`/`System.UInt128`: `op_Addition`, `op_Subtraction`,
`op_Multiply` and `op_UnaryNegation` in release builds (debug builds check them with the
`Sabiko.Runtime.Arithmetic` helpers, as for 64-bit integers);
`op_Division`/`op_Modulus` behind the same explicit zero and `MIN / -1` checks as the other
widths (comparing with `op_Inequality`); `op_BitwiseAnd`, `op_BitwiseOr`, `op_ExclusiveOr`,
`op_OnesComplement`; the six comparison operators. Shifts check (debug) or mask (release)
the amount as for the other widths, a 128-bit amount being compared as `u128` before it is
truncated to `int32`, then call `op_LeftShift`/`op_RightShift` (arithmetic for `Int128`,
logical for `UInt128`). Casts call `op_Implicit` (a widening that cannot lose information:
any integer into `Int128`, unsigned ones into `UInt128`) or `op_Explicit` (signed into
`UInt128`, which sign-extends; 128-bit to a narrower type, which truncates; `i128` to and
from `u128`, which reinterprets; floats into 128-bit, which saturates with NaN as 0).
128-bit to `f32`/`f64` calls `Sabiko.Runtime.Arithmetic::ToSingle`/`ToDouble`, which
round once to nearest-even (the BCL's `Int128` to `float` goes through `double` and can
round twice). `bool` and `char` convert as `uint8` and `char`.

Drops (decisions 55, 56). A struct's `drop` is the static method `'Drop.drop'` of its
type, taking the receiver as `S&` like any `&mut self` method. A type whose drop does more
than call its own `drop` gets drop glue, a static method `'<Drop>T'(T&)` of the module
class, emitted on first use: it calls the struct's `drop` (if any), then each field's
glue in declaration order, every step but the last inside a `.try` whose `fault` handler
runs the steps after it. A MIR `Drop` loads the place's address and calls the glue (or
`'Drop.drop'`). Drop flags are `bool` locals. Each MIR cleanup scope with something to
drop is a protected region: its blocks are laid out contiguously, in reverse postorder
with the region's entry first, inside `.try { .. } fault { .. }`, nested as the scopes
nest; the handler calls `Sabiko.Runtime.Panic::BeginCleanup()` and then drops the scope's
places, each behind its flag. Control leaves a region only by `leave` (a conditional
branch out of one goes to a `leave` trampoline, and a `return` inside one is a `leave` to
the return block), and no value waits on the evaluation stack across a region boundary.
A function that drops nothing on a panic path has no exception handling at all. An
executable's entry point catches through a filter, `Panic::Filter`, which runs before any
handler: it records the panic and accepts it, or aborts when the thread is already
cleaning up after one.

Verifiability. Every emitted assembly passes ILVerify with `ReturnPtrToStack` ignored
(decision 30): ECMA-335 has no rule that lets a function return a managed pointer it
received, so that error fires for every `fn ... -> &T`; the borrow checker (§11.4) ensures
such a function only returns a pointer into its parameter's referent. The run-pass tests
verify every assembly they run; a verification error is a compiler bug.

## 11. Static semantics (Phase 2 subset)

What the compiler enforces today for the Phase 1 language subset (`fn`, `struct`, `const`,
no generics or arrays; tuples since #6, inherent `impl` blocks and methods since #7,
enums, `match` and patterns since #8). This section is folded into §3, §4 and §6
as they fill in. Error codes are in `crates/sabiko_diagnostics`; each rule has a UI test
under `tests/ui/resolve` or `tests/ui/typeck`.

### 11.1 Name resolution

- Items (`fn`, `struct`, `const`) are visible everywhere in the file, including before
  their definition.
- Items share one namespace: a struct, function and constant may not have the same name
  (E0200). Field names must be unique within a struct (E0204) and parameter names within
  a parameter list (E0205).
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
- An `impl` block is for a struct of the file (E0211 for a primitive, a reference, a
  tuple or `()`, and for one of the block's own type parameters, `impl<T> T`, rustc's
  E0118, which hides a struct of its name; E0201/E0203 for an unknown name or a
  non-type). Its functions are resolved like free functions, with `Self` naming the
  struct and, in a method, `self` bound as the first parameter (mutable for `mut self`).
  The type of an `impl` header, inherent or a trait's, may not name `Self` (E0201, once per
  header); the bounds of the block and the trait's arguments may (`impl<T: Into<Self>>
  W<T>`, `impl Add<Self> for S`), where it is the block's type (decision 120). It takes no
  type arguments (`Self<i32>` is E0223, rustc's E0109).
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

### 11.2 Types and inference

- Types: `i8`–`i128`, `isize`, `u8`–`u128`, `usize` (`isize`/`usize` are 64-bit), `f32`,
  `f64`, `bool`, `char`, `()`, `str` (only behind a reference, E0208, also not as a tuple
  element), named structs, tuples `(A,)`, `(A, B)`, ..., `&T`, `&mut T`. A struct field
  may be a tuple, but not one holding a reference (references in fields wait for Phase 9,
  E0107). A struct may not contain itself by value, directly or through other
  structs (E0206), at whatever arguments (`enum L<T> { A(L<W<T>>) }`); a parameter only the
  recursion mentions is E0340 as well. `!` is the type of `break`, `continue`, `return` and of a `loop`
  without `break`; it coerces to any type. The borrow of a diverging expression (`&loop {}`,
  `&mut return 1`) has type `&!` (`&mut !`), as in rustc: a borrow is not a coercion site,
  so `&!` does not become `&T` (`let q: &P = &loop {};` and `F(&return 1)` are E0300),
  while `*&return 9` is `!` again. `&!` values can be compared with each other and printed
  (rustc's `!: PartialEq + Display`); the code after one is unreachable. `!` and `&!` can
  be generic arguments, inferred (`Some(&Panic("x"))` is an `Option<&!>`; `let x =
  Panic("x"); Some(x)` an `Option<!>`) though not written in a user file, and `!`
  implements `Debug` in the prelude.
- Traits (#116, decision 84). A trait is in the item namespace; naming it as a type or a
  value is E0203 (`dyn Trait` is Phase 7). A trait's members have distinct names: a
  second member of one name is E0200 (rustc's E0428), whether a method or a constant. As
  in rustc, its signature and body are still checked, but the name is the first
  member's, so no `impl` block can define it: when it is required, every block of the
  trait lacks it (E0216, rustc's E0046; decision 118). Inside a trait, `Self` is a type
  parameter
  that implements the trait (and its supertraits); inside a trait `impl` block, `Self` is
  the block's type, and `Self::V`/`Self { .. }` name its variants and fields when it is
  an enum or a struct. A trait `impl` block may be for any type that holds no reference
  and has a size (E0107 otherwise): a struct or enum of the file, an instance of one
  (`impl Show for Pair<i32, bool>`), a primitive, a tuple, an array, or a type parameter
  of the block (`impl<T: Show> Loud for T`); its parameters are its own, and each must
  appear in the type or the trait's arguments (E0352, rustc's E0207). A generic trait's
  arguments may be any such types (`impl Conv<i32> for S` beside `impl Conv<bool> for
  S`, `impl<T> Conv<T> for W<T>`), defaults filled in (`impl Add for S` is `impl Add<S>
  for S`). It must name a
  trait of the file or a language trait (E0201 when none has the name, E0203 for another
  item), implement each
  required method (E0216, rustc's E0046), define nothing the trait does not declare
  (E0217, E0407) and nothing twice (E0210, rustc's E0201; the second member of a name
  is checked as an item but not compared with the trait's). Each method's signature must be its trait's
  with `Self` replaced by the block's type and the trait method's type parameters by its
  own: the same receiver (E0321, rustc's E0185/E0186), number of parameters (E0322,
  E0050) and of type parameters (E0343, E0049), the same types (E0321, E0053), and no
  bound on its own type parameters the trait's do not imply (E0344, E0276); the trait's
  parameters are the block's arguments there. Two blocks of one trait whose types and
  trait arguments some trait reference matches both are E0215 (rustc's E0119), unless a
  bound of one of them fails there where only this file could implement it (rustc's
  negative reasoning in coherence: `impl<T: Show> Loud for T` beside `impl Loud for S`
  when `S` is not `Show`). The type of a block of a trait with supertraits must implement them,
  where the block's bounds hold (E0341, rustc's E0277). A type implements a trait when a
  block's type and trait arguments match it and the block's bounds hold there, or, for a
  type parameter, when a bound in scope implies it (the bound, or one of its supertraits
  with the arguments substituted: `trait Sub<T>: Sup<T>`). A trait member named through a
  type or a method call infers the trait's arguments (`c.Conv()` beside two blocks
  `Conv<i32>` and `Conv<bool>` takes them from the expected type, else E0313, rustc's
  E0283); `Trait::<A>::Name` gives them. Of the blocks whose header matches, those with a
  bound that can never hold, or whose own proof needs one, are no candidates (rustc's
  winnowing, decision 130), also while a type is still inferred: `W { V: 1 }.Go()` is
  decided by `impl G<i64> for W<i64>` beside `impl<T: M> G<u8> for W<T>` when no integer
  type is `M`. A bound at an associated type (`T: Tr<U::X>`) is judged at the type that
  stands for it. The order of blocks never matters, and that of
  bounds only where it does for rustc, except below a block that takes its associated
  type from itself (`type X = T::X;`, a gap in docs/PLAN.md); a chain of bounds 128
  deep, rustc's recursion limit, is E0353 (rustc's E0275), also where each asks for a
  larger type.
  The limit counts from the bound a use requires, however late inference decides the
  innermost type. A trait whose supertraits lead back to it is E0354 (rustc's E0391),
  whatever the arguments. Where a type must be known (a unary operator's operand, a
  receiver, a field or index base, the operand of `?`), the obligations that could decide
  it are selected first; a type still open there is E0313, even if a later use would
  decide it (`let y = -x; x = 1;`, rustc's E0282), and an expected type does not decide
  it (`let y: bool = !Mk();`). A cast's operand must be known once the body is done
  (after the fallback); the casts and a repeat's `Copy` are checked before the body's
  ambiguities, which an error there taints (decision 102). A binary operator, compound
  assignment or printed value whose operand type is still open waits for a later use to
  decide it, and is E0313 when nothing does (rustc's E0283). At a call, the
  callee's bounds are proved at its generic arguments, and a block proving one that
  names a parameter twice keeps the loans through it (`fn G<T, U: From<T>>(t: T) -> U`
  called with `&x` returns a reference borrowing `x`). Every type parameter but a
  trait's `Self` is implicitly `Sized`: `str` or a slice as a generic argument is E0208
  (rustc's E0277). A trait's `Self` is not, as in rustc: in a provided method each place
  rustc needs it sized is E0208, once per place (a required method may take and return
  `Self`): a parameter or the return type holding a `Self` by value or naming a struct or
  enum of one (`&W<Self>`), a type written in a `let` naming one, a local or tuple of an
  unsized type (`Self`, or a tuple ending in it), the first call returning `Self` in a
  body, a method call returning `Self` that is not bound to a local (only when nothing
  else in the body is reported, as rustc's E0161 comes from its borrow checker), a
  generic argument holding `Self` (`Id(Self::Make())`, `ByRef(self)` for `fn ByRef<T>(x:
  &T)`), and a call or path building a struct or enum holding `Self` (`Opt::Yes(..)`,
  `Opt::No`), a method's generic argument too (`s.Take(self)`, `s.Nothing::<Self>()`),
  an assignment's target of an unsized type (`x = Self::Make();`), and every element of a
  tuple but the last, behind a reference too (`&(Self, i32)`, but `&(i32, Self)` is
  fine); a reference to `Self` is fine (#159). `where Self: Sized`, rustc's way out,
  is E0107 for now.
- `where Self: Trait` on an inherent `impl` block or a function in one (decision 120)
  bounds the block's type at its own parameters. In the bodies it holds as a bound on a
  type parameter does (`impl<T> W<T> where Self: Copy` copies `self`), and it decides a
  trait's arguments, or an open `W<_>`, before an `impl` block can. Each use of a member
  requires it at the use's arguments (E0341, rustc's E0599). A bound without type
  parameters (`impl S where Self: Copy`) must hold where it is written (E0341, E0277), is
  then not reported at uses, and decides nothing in inference, as in rustc. A `where`
  clause on any other type, or on `Self` in a trait's `impl` block, is E0107 for now.
- Method calls through traits: the receiver is dereferenced step by step, and at each
  step its type is tried by value, then behind `&`, then behind `&mut`, against the
  inherent method of the innermost struct or enum first, then (for a type parameter) the
  methods of its bounds, elaborated through supertraits (the only bound of a trait fixes
  the trait's arguments, so under `T: From<i32>` the call `T::from(t)` takes an `i32`;
  see "Selection" below for a member named through the trait), and then every
  method of that name of a trait in scope whose `Self` the step's type implements
  (rustc's probe). The
  traits in scope in a program are its own and the prelude's `pub` ones (`From`, `Into`),
  even one whose name a program item hides, as in rustc, and the language traits; in the
  prelude's code they are the prelude's and the language traits, so a program's trait
  never changes what prelude code calls (decision 100, #173). Two traits at one step are
  E0342 (rustc's E0034); none at any step is E0319, with a note naming a trait
  that has the method (and, for a type parameter, the bound to add). `Type::Name` and
  `Self::Name` name an inherent item first, then the member of the trait among those with
  a member `Name` that the type implements, a type parameter's bounds before the traits in
  scope (E0212 when none does, E0342 when several do). The member is a function or a
  constant, whichever that trait has: with `fn N()` in one trait and `const N` in
  another, `S::N` is the constant when `S` implements the second, in an expression, a
  pattern or a constant, and `S::N()` is then E0305 (rustc's E0618; #205, decision 118).
  Generic arguments after the name are that member's: a function's own type parameters
  (E0222 for another number), none for a constant (E0223), whatever a member of that name
  in another trait takes, and `::<>` leaves them to inference (rustc's E0107; #225);
  `Trait::Name(..)` names the trait's member and infers `Self` from the arguments and the
  expected type (E0313 when nothing decides it). Each use of a function with bounds
  requires its generic arguments to implement them, judged when the body is done (E0341,
  rustc's E0277). As in rustc, a bound on a type with inference variables that only one
  block's type could match makes it that type: with only `impl Show for i64`, `5.Show()`
  is an `i64`; with two integer blocks the literal falls back to `i32`. What the fallback
  decides may leave one block for another bound, whose arguments then decide types in
  turn, before any type still open is E0313 (decision 121).
  Selection (decision 105): a bound in scope on a type parameter that could prove an
  obligation is preferred to every block, as rustc's where-clause candidate is. When
  exactly one bound of the trait applies, it fixes the trait's arguments. Several leave
  the obligation to inference: the arguments decide, else E0313 (rustc's E0283). The
  pending obligations are selected before the expected type is tried on a call's result,
  for each argument whose parameter type is not yet known (after the argument is checked
  and before it is coerced to the parameter; a block's value or a `loop`'s `break` value
  is coerced to it while the argument is checked), and after the last argument, before
  the result meets the expected type; also before the branches of an `if` or a `match`
  whose expectation is not yet known, and after the argument of `Print`/`PrintLine`. So
  under `T: Into<i64>`, `Into::into(t)` is an `i64` even where a `T` is expected (E0300,
  rustc's E0308), though the blanket `impl<T, U: From<T>> Into<U> for T` would also
  give `T: Into<T>`. `From::from(t)` names no `Self` before its result meets the
  expected type, so there the blocks decide (`T: From<T>` holds).
- Associated constants of traits (#116, decision 85): a trait `impl` block defines each
  required constant (E0216, rustc's E0046) and may override a provided one, with the
  trait's type at the block's type (E0321, rustc's E0326); a constant where the trait
  has a method, or the other way round, is E0217 (rustc's E0323/E0324). A constant is
  not a method: `s.N()` is E0319 (rustc's E0599), whatever traits have a constant `N`. `T::N`,
  `Self::N` and `Type::N` name the constant of the trait among those with one of that
  name that the type implements (E0212 when none does, E0342 when several do), whose
  type is its declared type at that `Self`; `Trait::N` names no type to take it from
  (E0347, rustc's E0790). A provided constant may read the others as `Self::M`, a
  block's constant its type parameters' (`impl<T: Shape> Shape for W<T> { const N: u32 =
  T::N + 1; }`). The value is the implementing block's constant, or the trait's default,
  evaluated at that type when it is used, as rustc does: a use at a type, in any
  constant context (array lengths, repeat counts, patterns, other constants), is
  evaluated with the code using it; a use at a type parameter in a generic function
  (`T::N`) is evaluated for each instance at monomorphisation. Evaluation failures are
  reported once per constant and type, naming the instance (`<Big as Shape>::DOUBLE`):
  E0316 (rustc's E0080), or E0503 when only an instance of a generic function finds it,
  which happens when code is generated, as in rustc.
  An array length, repeat count or constant pattern that depends on a type parameter is
  E0345 (rustc's uncoded "generic parameters may not be used in const operations") and
  E0346 (E0158). An unused constant is never evaluated, as in rustc. The constants of a
  generic struct's or enum's `impl` block are evaluated the same way, at the type's
  generic arguments (`W::<Sq>::M`, `Self::M`), which must satisfy the block's bounds
  (E0341), so they may read a bounded parameter's constants. `<T as Trait>::N` is not
  supported yet (E0102).
- Associated types of traits (#117, decision 125): a trait `impl` block gives each type
  its trait declares (E0216, rustc's E0046), once (E0210) and no other (E0217, rustc's
  E0437); its members may name it as `Self::Name` or as the type it stands for, and it may
  not name a parameter of the block that the header leaves open (E0352). `T::Name` finds
  the type through the bounds of the parameter `T` and their supertraits, `Self::Name`
  through the trait's own or the traits of the block: E0212 (rustc's E0220) when there is
  none, E0342 (E0221) when there are several, which is also the error for a path through
  any other type (`S::Name`, `i32::Name`, `Trait::Name`; rustc's E0223), and for
  `Self::Name` in a block for an enum with a variant `Name` (rustc's deny-by-default lint
  `ambiguous_associated_items`); a clash nothing names is fine. It may be used in
  signatures, bodies, a bound's arguments (`U: Sink<T::Item>`, wherever `T`'s bound is
  written) and a supertrait's arguments, but not in an `impl` header, nor as a path in an
  expression or a pattern (`Self::Name { .. }`), both E0107.
  Where a bound of a generic function or block says that `T: Trait`, `T::Name` is a type
  of its own, equal only to itself and without any property (not `Copy`), even beside a
  blanket block that would give it. Everywhere else it is the type the one block that
  proves the trait gives, found as soon as inference knows which; that type is never used
  to choose the block (E0313). A block's type or bound that needs itself (`type X =
  (Self::X,);`) or a larger type each time is E0353 (rustc's E0275), and bounds that name
  each other's types (`T: V<T::X>` where `V` has `X`) are E0354 (E0391).
  A reference that a type parameter stands for keeps its loans through the associated
  type: for `impl<T> Iter for Once<T> { type Item = T; .. }`, the `I::Item` a generic
  function returns for a `Once<&i32>` borrows what the reference in it borrows. A
  signature's associated types do not count as references for elision.
- `Clone`, `Copy` and `Drop` (#116, decision 86) are traits the compiler defines,
  `trait Clone { fn clone(&self) -> Self; }`, `trait Copy: Clone {}` and `trait Drop {
  fn drop(&mut self); }`, with Rust's lowercase method names; a user item of the same
  name shadows one, as it shadows a builtin. As in rustc, every primitive but `str`, `()`,
  `!`, shared references, and tuples and arrays of `Copy` (`Clone`) elements are `Copy`
  and `Clone` already; `&mut T`, slices and `str` are neither. A struct or enum is `Copy`
  or `Clone` through `#[derive(Copy)]`/`#[derive(Clone)]` (when its type arguments are,
  as rustc's derive bounds each parameter) or a block of its own, `impl Clone for S {
  fn clone(&self) -> S { .. } }` or `impl Copy for S {}`, which takes part in selection
  like any other block (decision 114: under `impl<T: Tr> Clone for W<T>` with only `impl
  Tr for i64`, the literal of `NeedClone(&W { V: 5 })` is an `i64`), as do the built-in and
  derived ones, which need the trait of the type's parts (decision 121: the literal of
  `NeedClone(&(W { V: 5 }, true))` or `[W { V: 5 }; 2]` is an `i64` too); a block of either
  for another type is E0214 (rustc's E0117), a derive and a block of one trait for one type,
  or one trait derived twice, E0215 (E0119), a derived `Copy` without `Clone` E0341 (E0277),
  and a `Copy` type needs `Copy`
  fields (E0417, E0204) and no `impl Drop` (E0324, E0184). `T: Copy` makes `T` copied in
  generic code, `T: Clone` gives `x.clone()`, and a trait with `Clone`, `Copy`,
  `From` or `Into` among its supertraits has a `Sized` `Self`, as in rustc (a provided
  method may return `Self` by value). `x.clone()` runs the type's `impl Clone`. The built-in `clone` of a tuple or an
  array and a derived one clone each field or element once, in declaration order, through
  its own `clone` (decision 122), so a hand-written `clone` of a `Copy` type runs there
  too; an enum's clones the fields of the variant it holds. When one panics, those already
  cloned are dropped: a struct's, a variant's or a tuple's last first, an array's first to
  last. A `#[derive(Clone)]` copies `*x` instead only on a type without type parameters
  whose `Copy` is derived in the same attribute or an earlier one. Each field's type must
  be `Clone` where the type parameters are (E0341 at the field, rustc's E0277). The
  `clone` of an array of more than 32 elements is not supported yet unless that only
  copies it (E0500). A `#[track_caller]` `clone` called by a derived one reports the name
  `Clone` in the derive when it panics, as in rustc; called by that of a tuple or an
  array, the derive in the prelude's `option.sabi`, where rustc names a place in its
  `core`.
- Type parameters (#114, decision 82): inside a generic function, `T` is a type of its
  own, equal only to itself. Without bounds a `T` value can only be moved, borrowed,
  stored, returned and matched by a binding or `_`: it is not `Copy` (using it twice is a
  move error), not printable (E0300) and takes no operator (E0306), and it is assumed to
  have drop glue. Each use of a generic function gets an inference variable per parameter
  (or the turbofish's types, `_` a variable); one inference leaves unknown is E0313 at
  the use ("cannot infer type of the type parameter `T` declared on the function `F`"),
  after the locals that hold it are reported. The body is checked once, not per use;
  monomorphisation then compiles one copy per argument list the program reaches (E0502
  past 128 nested instances or 65536 type nodes of arguments), and a generic `Main` is
  E0501.
  A diverging `let` initialiser (`let v = return;`), destructuring assignment or tuple
  element without an expected type gets a fresh type that its uses decide, and `!` when
  none does: edition 2024's never-type fallback (decision 74; 2021 fell back to `()`), so
  `let v = match n { _ => return }; PrintLine(v);` is accepted (`!` prints, never runs).
  So does any type variable a diverging expression is coerced to (rustc's `NeverToAny`):
  a generic argument (`Opt::Yes(Panic("x"))`, `W { V: return 3 }`, `Id(loop {})`), a
  block's tail, `_` in an annotation, the type of the other branches of an `if` or
  `match` with a diverging branch (`if c { return } else { Mk() }`; #151, decision 102); what `!` then lacks is an
  error (`G(return)` for `G<T: Show>`, rustc's E0277). In a body with another error the
  fallback gives an error type instead, as rustc's does, a literal stays open, and
  nothing more is reported about either.
- `Print(x)` and `PrintLine(x)` take one argument of a printable type (integers, floats,
  `bool`, `char`, `&str`) or a reference to one through any number of references (`&5`,
  `&&s`, `&mut f`), printed as what it points to (rustc's `Display` for `&T` and `&mut T`,
  #26); anything else is E0300. The argument is passed by value, as to the differential
  harness's `PrintLine<T: Display>(x: T)`: a `&mut` argument is moved, not reborrowed
  (`PrintLine(m); *m += 1;` is E0406, `PrintLine(*mm)` E0407; `PrintLine(&mut *m)` keeps
  `m`, #124).
- Inference runs per function body and per constant initialiser, by unification; nothing
  is inferred across item signatures. Expected types flow down from `let` annotations,
  parameter types, return types, struct field types and assignment targets; the types of
  subexpressions flow back up.
- A `char` is one UTF-16 code unit (decision 31), so a `char` literal outside the Basic
  Multilingual Plane (above U+FFFF, such as `'\u{1F600}'`) is an error (E0318), in
  constants too; a string literal holds any character. This is a deliberate divergence
  from Rust, where `char` is a Unicode scalar value and such literals are valid, so the
  differential corpus and the generator avoid them.
- An unsuffixed integer literal has type `{integer}`, unifies with any integer type and
  defaults to `i32`; a float literal is `{float}` and defaults to `f64`. A literal that
  does not fit the type it ends up with is an error (E0314), including after negation
  (`-129` as `i8`) and when the type comes from a cast (`300 as u8`). Of two nested
  negations only the outer counts, as in rustc: the literal of `-(-128i8)` is `128i8`.
- A `let` whose type nothing constrains is an error (E0313). Deferred initialisation
  (`let x; x = 1;`) is allowed; the type comes from the assignment. So is a value no
  local holds whose type nothing constrains (`let _ = [];`, `(_, _) = (x, [])`, rustc's
  E0282): the innermost such expression is reported, once per body (#78).
  The types inference leaves unknown are reported together when the body is checked, as
  rustc reports its ambiguous obligations (decision 102, #159): none in a body with another
  error; else, in source order, each one whose obligation has a known `Self` type
  (`S: Tr<_>` of `S.Mk()` with two impls, rustc's E0283), at the local it leaves open if
  there is one, and of the others (a local's or a generic argument's type, an open
  operator's left operand, a printed value) only one that comes before any other report.
  So `let a = Opt::No; let b = Opt::No;` is one error, `let w = S.Mk(); let v = S.Mk();`
  two, and `let w = S.Mk(); let b = w + 1 + 2;` one.
- Arrays and slices (#9). `[T; N]` has a length `N` that is a `usize` constant
  expression: literals, `const` items (associated ones too) and constant arithmetic
  (another type is E0300,
  `-1` E0307, a local E0220); the constants are evaluated first, so a signature may use
  them (`fn F(a: [i32; N])`). A length may name a constant whose own type has a length, in any
  order, or an associated constant that is selected by a type with a length, in an `impl`
  header or a bound too; a cycle is E0316 (rustc's E0391). Constants may be arrays (section 11.2, #45). `[T]` is unsized: only `&[T]` and `&mut [T]`
  exist, a `[T]` parameter, a binding of one by value (`let x = *s;`, one E0208 per
  binding, at the binding) or `*s` as a value is E0208, and its element type must be
  sized. A pattern that binds nothing by value only mentions its place, which may be
  unsized: `let _ = *s;`, `let _: [i32] = *s;`, `match *s { _ => .. }`, `if let _ =
  s[1..]`, `_ = *s;` and `let ref r = *s;` compile (#170, decision 104). A `let` may be
  annotated with an unsized type only when its initialiser is such a place or absent
  (`let _: [i32] = return;` is E0208, rustc's E0161).
  `[a, b, c]` has type `[T; 3]`, every element checked against the element type (the
  expected one, else the first element's), so `[1, true]` is E0300 at `true`; `[]` takes
  its element type from the context. `[x; N]` checks `x` against the element type and
  `N` as above; for `N` other than 0 or 1, `x`'s type must be `Copy` unless `x` names a
  `const` item (E0334, rustc's E0277). The length is part of the type: arrays of two
  lengths are E0300 with the note "expected an array with a size of 3, found one with a
  size of 2", and nothing converts between lengths. `e[i]` looks through any number of
  references to an array or slice (E0336 for anything else, rustc's E0608) and needs a
  `usize` index (E0335 "the type `[i32]` cannot be indexed by `i32`", rustc's E0277); an
  unsuffixed literal or an integer variable becomes `usize`. It is a place of the element
  type. An index whose type is still unknown where it is checked (`a[v]` for `let v =
  Mk();`) is not made a `usize`: as rustc's `[T]: Index<I>`, it waits for a later use to
  decide it, and the element is unknown until then (`a[v].F` is E0313, rustc's E0282);
  indexes nothing decides are one E0313 per body (rustc's E0283). An index of type `!`, or one that is
  diverging when the body is done (`a[return]`, `a[*q]` for `q: &!`, `a[v]` before `v =
  return;`), is E0335 "cannot be indexed by `!`" (rustc's E0277; #183, decision 104). `e.len()` on an array or slice (through references) is a `usize`; the methods of
  `library/core/slice.sabi` are found as section 3 says; any other method of one is E0319, `e.len`
  E0320, an argument E0304. `&[T; N]` coerces to `&[T]`
  and `&mut [T; N]` to `&mut [T]` or `&[T]` (unsizing) at every coercion site, and
  `&mut [T]` to `&[T]`; `&[T]` never converts back to an array (E0300). A block, `if` or
  `match` whose tail is coerced has the coerced type wherever it stands (`({ &a }, 1)` as
  `(&[i32], i32)`, `F({ &a })`, `[{ &a }]`), and an array literal borrowed where a `&[T]`
  is expected has `T` elements, each a coercion site (`let c: &[&[i32]] = &[&[1, 2],
  &[3]];`, rustc's rvalue hint; #94), also as the value of a block, `if` or `match`
  (`&{ [x, &[1]] }`), but not a repeat expression or a `loop`'s value, as in rustc.
  Arrays of `Copy` elements are `Copy`. Arrays are not printable, have no arithmetic and do not cast;
  comparing arrays or slices (`==`, `<`, ...) is valid Rust but E0107 until the comparison
  traits (Phase 6). A struct containing itself through an array is E0206.
- Strings and range slicing (#10, decision 62). `str` is a sequence of UTF-16 code units
  (decision 7): `s.len()` on a `&str` (through references) is a `usize` counting code
  units, and range bounds are code-unit indices, where Rust counts UTF-8 bytes; the two
  agree on ASCII text, so the differential corpus and the generator keep their strings
  ASCII. A string is indexed by a range only (an integer index is E0336, rustc's E0277).
  `e[r]` for a range `r` looks through references to a `str`, an array or a slice and is
  a place of type `str` or `[T]`; each bound is checked against `usize` (E0300). The
  place is unsized: it may be borrowed (`&s[1..]`, `&mut a[..2]`), indexed
  (`a[1..][0] = 5`), measured (`s[2..].len()`) or mentioned by a pattern that binds
  nothing by value (`let _ = s[1..];`, `match t[..j] { _ => .. }`, whose bounds are still
  checked), and is E0208 anywhere else (a binding by value, an argument, an operand). `== != < <= > >=` compare two `&str` (references of the same depth
  otherwise compare their referents, so `&&str` operands compare the strings, decision
  63); comparing `str` places (`*s == *t`) is
  E0208. Equality is by code unit, and so is the order, which is Rust's order (by Unicode
  scalar value) except between a character above U+FFFF and one from U+E000 to U+FFFF.
  A string literal pattern matches a `&str` exactly (it does not look through another
  reference, E0300 against `&&str`, as in rustc) and never makes a match exhaustive: the
  missing pattern is `&_`.
- Tuples. `(a, b)` has type `(A, B)`. Against an expected tuple type of the same arity
  (an annotation, a parameter, a return type, an assignment target), each element is
  checked and coerced against its expected element type, so the elements are coercion
  sites (`let p: (&i32, u8) = (&mut x, 1);` coerces, and a `&mut` place element whose
  expected type is a reference is reborrowed, not moved; under `(_, i32)` it is moved);
  without one an element keeps its own type, and an element of
  type `!` gets a fresh type, as a diverging `let` initialiser does (see `!` above).
  An arity mismatch is E0300 with a note "expected a tuple with N elements, found one with
  M elements". `t.i` is element `i` of a tuple, auto-dereferencing through references;
  an index that is out of range, not plain decimal (`t.01`, `t.0x1`) or used on a
  non-tuple is E0301 ("no field `2` on type `(i32, bool)`"). Tuples are not printable,
  have no arithmetic and do not cast (E0300, E0306/E0307, E0308). Comparing tuples
  (`==`, `<`, ... also through references) is valid Rust but not yet supported (E0107):
  the comparison traits arrive in Phase 6, as for structs. `()` compares. A `const` may
  be a tuple (#50).
- Patterns. A tuple pattern matches a tuple of its arity (E0300 otherwise: "expected
  `(i32, i32, i32)`, found a tuple with 2 elements"), `()` matches `()`, `_` matches
  anything and binds nothing, and an identifier binds the whole value. A tuple pattern
  matched against a reference to a tuple (`let (a, b) = &t;`) looks through the reference
  and binds references to the elements, `&` or `&mut` like the reference (a `&` anywhere
  outside makes every inner binding `&`): default binding modes. A `mut x`, `ref x` or
  `ref mut x` binding there is E0337 (edition 2024; 2021 bound `mut x` by value again).
- Enums (#8). `E::V` is a value of type `E` for a unit variant; `E::V(a, b)` constructs a
  tuple variant (E0304 for the wrong count, rustc's E0061; `E::Unit()` is E0305, E0618,
  "expected function, found enum variant `E::Unit`", and so is `E::V(a)()`, with the
  enum's type);
  `E::V { F: a }` a struct variant, with a struct literal's checks. A tuple variant's
  constructor is not a value yet (E0317); a struct variant without braces is E0326. An
  explicit discriminant `V = e` is an `isize` constant; the others count up from the
  previous one (0 first). Duplicates, an implicit discriminant past `isize::MAX` and an
  explicit discriminant on an enum with a field (which needs `#[repr]`) are E0333 (rustc's
  E0081, E0370, E0732). A fieldless enum casts with `as` to any integer type, giving its
  discriminant, wrapped like an integer cast; nothing else casts from or to an enum
  (E0308). `#[derive(Copy)]` needs `Copy` payloads (E0417); an enum without the derive is
  moved, even a fieldless one. An enum that contains itself by value is E0206. An enum
  without variants is uninhabited: `match n {}` on it has type `!`.
- Pattern typing (#8). A pattern that is not a binding (a literal, range, path, tuple,
  tuple-variant or struct pattern) matched against a reference looks through it, and every
  binding inside binds by reference (`&` or `&mut` like the reference, `&` once any `&`
  was crossed): default binding modes. A slice pattern (#45) looks through references too
  and matches an array, whose length it must have (without `..`) or not exceed (with one;
  E0355, rustc's E0527 and E0528), or a slice; anything else is E0356 (E0529). `x @ ..`
  binds the elements it stands for: a `[T; M]` of an array, by value or by reference, and
  of a slice a `[T]`, by reference only (E0208 by value, rustc's E0277). An array pattern
  is irrefutable when its elements are; slices are covered by length (`[] | [_, ..]`), as
  rustc splits them, and the missing patterns are rustc's (`&[_, _, ..]`). `ref x` and `ref mut x` bind a reference; under a
  by-reference default, `mut x`, `ref x` and `ref mut x` are E0337 (edition 2024's
  reserved binding modifiers, rustc's "implicitly-borrowing pattern" errors). A constant
  pattern (`Z`, `Grid::Cells`, `u8::MAX`) does not look through a reference, as in rustc
  (`AdjustMode::Pass`): `match &k { Z => .. }` is E0300, while a range with constant bounds
  (`Z..=u8::MAX`) does look through it. A reference pattern `&p` (`&mut p`) does not look
  through references: it matches a `&T` (`&mut T`) and checks `p` against `T` by value,
  resetting the default binding mode (`let &(a, b) = &t;` copies both elements; a non-`Copy`
  part bound by value is a move out of the borrow, E0407, rustc's E0507); against a
  non-reference or a reference of the other mutability it is E0300 (rustc's E0308), and
  under a by-reference default binding mode, where the matched type is a reference, it
  is E0337 (edition 2024's "cannot explicitly dereference within an implicitly-borrowing
  pattern"). A literal has the
  matched type (E0314 when it does not fit, E0300 for another type); a range needs an
  integer, float or `char` type, a lower bound not above the upper one (E0332, rustc's
  E0030), for `a..b` a non-empty range and for `..b` a `b` above the type's minimum (E0332,
  E0579); `a..` includes the type's maximum. A NaN constant in a pattern, alone or as a
  bound or inside a tuple constant, is E0332 (rustc's "cannot use NaN in patterns").
  Float ranges compare as floats
  (`-0.0` equals `0.0`; NaN matches none) and never make a match exhaustive; a literal or
  range inside an earlier one is unreachable, as in rustc (a range ending at the same
  bound only when its end is the same: `0.0..1.0` after `0.0..=1.0` is not reported). A
  variant pattern must be of the
  scrutinee's enum (E0300) and of the right kind (E0326: `V(x)` for a unit or struct
  variant, `V` for a tuple variant, rustc's E0532/E0164); a tuple-variant pattern has as
  many elements as the variant, `..` standing for any number (E0327, E0023); a struct
  pattern names existing fields (E0301, E0026) and all of them unless it ends with `..`
  (E0302, E0027). The bindings of an or-pattern have one type (E0300). A binding named like
  a unit variant of the enum it matches is E0325 (rustc's deny-by-default E0170).
- `match` (#8). The arms' bodies are checked against the expected type, or against the
  first one that does not diverge (E0300 "`match` arms have incompatible types"); a guard
  is `bool`. The match diverges when its scrutinee does or every arm does; without arms
  it is `!`. `if let` and `while let` type like `if` and `while`; the other operands of a
  let chain are `bool`; a `let`-`else` block must diverge (E0300). A diverging scrutinee
  (`match return 1 { E::A(b) => b, E::B => 2 }`, also of `if let`, `while let` and a
  `let`) coerces to a fresh type its patterns decide, falling back to `!`, unless a
  pattern has an explicit `ref`/`ref mut` binding: then it is matched as `!` (rustc's
  `demand_scrutinee_type`; E0300 for a constructor pattern there, #99).
- Exhaustiveness and reachability (#8, decision 58), as rustc's usefulness algorithm
  decides them: a `match` must cover every value of its scrutinee (E0328, rustc's E0004,
  listing up to three missing patterns as rustc does: "`A`, `B` and `C(_)` not covered",
  "`i32::MIN..=-1_i32` and `3_i32..=i32::MAX` not covered", "type `i32` is non-empty" for
  a `match` without arms); guarded arms count for nothing; integers are covered by ranges
  that together span the type (half-open ones included: `..=-1 | 0..` covers `i32`, and
  only an open end covers `usize`/`isize` past their `MAX`/`MIN`, so `0..=usize::MAX` is
  not exhaustive but `0..` is, #49); `char` ranges cover Unicode scalar values (rustc's
  `0..=0xD7FF` and `0xE000..=0x10FFFF`), so covering only the Basic Multilingual Plane
  leaves `'𐀀'..='\u{10ffff}'` uncovered although a Sabiko `char` cannot hold those values
  (decision 31): Sabiko must not accept invalid Rust; floats are never covered by literals
  or ranges (`..=-0.0 | 0.0..` reports `_`). A `&p` pattern matches every reference, so it
  is checked as `p` against the referent (`&E::B(false)` not covered).
  A variant, struct or tuple with a field of an uninhabited type, and an array of a
  positive length of one, have no values and may be left out where the place is valid
  (rustc's "visibly uninhabited" types, decision 106): `!`, an enum without variants, and
  the variants of a generic enum at its instance (`match r { Ok(v) => v }` for
  `r: Result<i32, !>`, `match o { None => 0 }` for `o: Option<!>`). A reference is never
  uninhabited (`Some` of an `Option<&!>` must be matched), nor is `[!; 0]`.
  A scrutinee reached through a dereference (`match *r`, or `match r.F` and `match r[i]`
  for a reference `r`, whose field access or index dereferences it, `match a[0..2][i]`,
  and any field or element of such a place) is not assumed valid, so its
  uninhabited variants must be matched, as in rustc; the same goes for the initialiser of
  a `let` (also with `else`), `if let` and `while let`, and the right side of a
  destructuring assignment. A local, its fields, the elements of a local array and any
  value expression are valid. A scrutinee place of type `!` (`match e[i]` for
  `e: [!; 0]`) does not diverge by being named: its arms are lowered like any others and
  entered after the place's bounds check (which panics, since no such element exists),
  so the borrow checker sees them, and `match e[i] {}` is exhaustive. A match reads its
  scrutinee where no arm matched: on every path to there the place must be initialised
  and not moved, even in part, though no value takes such a path (`let v: Void; match v
  {}` is E0405, rustc's E0381; `Take(t.0); match t { (_, Some(x)) => x, (_, None) => 2 }`
  is E0406, rustc's E0382). The paths are those of rustc's decision tree for the arms,
  which Sabiko builds to place the read (decision 116). A switch on an enum's variants
  can always fail, with every variant listed too (an enum with one variant is not
  switched on); a comparison or a range test can fail unless an arm takes its other
  outcome (`bool` tested both ways, or a later arm that tests nothing there), and a
  range written differently from the one that failed before it is tested again (`(_,
  0..=9) => 1, (_, 10..) => 2` reads). A match whose arms test nothing (`_`, bindings,
  tuples and structs of them, a range that is the whole type) reads only where every arm
  has a guard. From where an arm's tests passed, the next arm is also tried as if its
  guard had failed or had not run, so a guard may initialise the scrutinee before the
  read, or move part of it (E0406) when a test's failure is still open afterwards:
  `(_, 0) if Mv(t.0) => 1, (_, 1..=255) => 2, (_, 0) => 3` is E0406 by the range test of
  the second arm, and `(_, true) if Mv(t.0) => 1, (_, true) => 2, (_, false) => 3` is
  accepted. The alternatives of an or-pattern without a guard count as one arm, with no
  path from one to the next (`Take(t.0); match t { (_, _) | (_, Some(_)) => 1 }` is
  accepted), unless one binds a name or names its type with written generic arguments,
  not all of them `_`, that hold a `_`, a reference or a type parameter (`G::<&str>::L(_)`)
  or through `Self` of a generic type, as in rustc, which ascribes a type there. An
  irrefutable `let` or destructuring assignment reads its initialiser by the same rules
  (`Take(t.0); let (_, P::X(x) | P::Y(x)) = t;` is E0406); `if let`, `while let`,
  `let`-`else` and the `let`s of a chain do not, since other code runs where their
  pattern fails. The read conflicts with no loan, and a `_` arm only mentions the place.
  A `let` or
  parameter pattern must be irrefutable (E0329, rustc's E0005). Warnings: a pattern no
  value reaches (E0330, also a single alternative of an or-pattern), and an `if let`,
  `while let` or `let`-`else` whose pattern always matches (E0331); a `let` of a let chain
  may be refutable or not, without a warning either way (as rustc 1.99).
- Coercions: `!` to any type, and `&mut T` to `&T`. Nothing else: no `&T` to `&mut T`, no
  numeric widening, no autoref outside method receivers.
- Method calls `e.Name(args)` (#7, decision 53). The receiver is checked first. Only
  structs have methods; the method is the innermost type's (`e` dereferenced through every
  reference), and the receiver is adjusted as rustc's probe does: the receiver's type and
  then each type reached by one more dereference is matched against the method's receiver
  type (`P`, `&P` or `&mut P`) by value, then as `&step`, then as `&mut step`, the first
  match deciding. A reference matched by value is reborrowed (`r.Get()` for `r: &P` is
  `P::Get(&*r)`, `m.Inc()` for `m: &mut P` is `P::Inc(&mut *m)`), a place matched by an
  autoref is borrowed (`p.Inc()` is `P::Inc(&mut p)`, a temporary for any other
  expression), and a by-value `self` reached through a reference copies (or, not `Copy`,
  is E0407). The arguments are then checked against the parameters after the receiver
  ("this method takes N arguments", E0304). No method of that name, or a receiver that is
  not a struct, is E0319 (rustc's E0599), labelled "field, not a method" or "this is an
  associated function, not a method" when that is the case; `e.Name` naming a method is
  E0320 (rustc's E0615), also for a method of the prelude's block for a primitive type
  (`x.pow` on an `i32`); a receiver of unknown type is E0313. Called as `P::Name(..)`, a
  method takes its receiver as an ordinary first argument: no autoref or autoderef
  (E0300 for `P::Get(p)` where `&P` is expected).
- Operators, by operand type:
  - `+ - * / %`: both operands the same integer or float type; result that type.
  - `& | ^`: both operands the same integer type, or both `bool`.
  - `<< >>`: left operand an integer type, right operand any integer type; result the
    left type.
  - `== != < <= > >=`: both operands the same primitive type (integers, floats, `bool`,
    `char`, `()`); result `bool`. References compare their referents, as Rust's
    `PartialEq`/`PartialOrd` impls for `&A` do: both operands must be references of the
    same depth to the same comparable primitive (`&i32 == i32` is E0306, like rustc's
    E0277). `==` and `!=` accept any mix of `&` and `&mut` at every level; `<`, `<=`, `>`
    and `>=` need the same mutability on both sides, except that a `&mut` right operand of
    a `&` left one is accepted (rustc coerces it to the `&B` of `impl PartialOrd<&B> for
    &A`). Two `&str` compare as strings (#10). Structs do not compare (operator traits
    arrive in Phase 6).
  - `&& ||`: `bool` operands, `bool` result.
  - Unary `-`: signed integer or float. Unary `!`: integer or `bool`.
  - An operand of type `!` does not coerce to the other operand's type (#87, decision 75),
    as rustc types the right operand against a variable that only the operator trait's
    impl for the left type decides. Arithmetic, bitwise, shift and compound assignment
    operators reject it (`1 + return 2`, `x += loop {}`: E0306), as does unary `-`
    (E0307); unary `!` and `&& ||` accept it. A comparison accepts a `!` right operand
    when the left operand's type is known by the end of the body, before literals take
    their defaults, and has one impl: a primitive (`x == return true` for `x: i32`, but
    not `1 == return true`, whose `{integer}` has one per integer type), or a reference
    under `< <= > >=` (`&A` has two `PartialEq` impls, so `s == return true` is E0306 for
    `s: &str`). A `!` left operand compares only with another `!`. A diverging variable
    (`let y = return;`) that nothing has decided when the operator is checked is judged
    as `!` if nothing decides it later either (a literal does: `let mut y = return; y =
    5; y + 1` adds integers), and so is an open variable a later
    diverging assignment makes diverging (`let y = x + 1; x = return;` is E0306, rustc's
    E0277); a unary operator on one is E0313, as rustc needs its type at once. The
    right operand of a comparison whose left type has more than one impl (a literal's, a
    reference's under `==`/`!=`) is not decided by it either: when it is open the
    comparison waits for a use that decides it (`1 == x; x = 5i64;` compares `i64`s), or
    else for the literal's default (`1 == Mk()` compares `i32`s); one that is diverging
    when the body is done is E0300 against a literal ("expected `i32`, found `!`",
    rustc's E0308) and E0306 against a reference (E0277), and a reference's operand
    nothing decides is E0313 (E0283; #183, decision 104). The same holds for the
    referents of `&a op &b` (`&1 == &x; x = return;` is E0306, `&1 < &x` E0300); a right
    referent that is `!` itself is E0306 against any left referent but `!` (`&x ==
    &return; let q: u8 = x;`), except under `<` against a left referent already known,
    a mismatch (E0300). A binary operator's operands are checked on their own and then
    coerced, so its expected type reaches no block's tail, branch or `break` value
    inside them (`1 + { x }` and `1 + loop { break x; }` leave `x` open), except the
    right operand of a comparison whose left type has one impl (`n == { x }` makes `x`
    an `i32` for `n: i32`); `-e` and `!e` pass their expectation into `e` (`let y: i32 =
    -{ Mk() };`). A left type that only the literal defaults decide comes with the
    never-type fallback, too late to take a `!` right operand (`let x = Mk(); 1 == x; x
    == return` is E0306).
  Violations are E0306 (binary) or E0307 (unary); an operand of the wrong type for an
  operator whose other operand fixed the type is E0300.
- Casts `e as T`, with Rust semantics (integer casts wrap, float to integer saturates):

  | from \ to | integer | float | `bool` | `char` |
  | --- | --- | --- | --- | --- |
  | integer | yes | yes | no | only from `u8` |
  | float | yes | yes | no | no |
  | `bool` | yes | no | identity | no |
  | `char` | yes | no | no | identity |

  Anything else, including references, structs, tuples and `()`, is E0308. An unsuffixed literal
  takes the target type when the families agree.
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
- Assignment `p = e` and compound assignment `p op= e` require `p` to be a place: a local
  (not a constant), a field of a place, or a dereference (E0310). Their value is `()`.
  Compound assignment follows the operator rules above.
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
- A `const` initialiser is evaluated at compile time. Allowed: literals, arithmetic,
  comparisons, logical operators, casts, references to other constants, tuples of these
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

### 11.3 Mutability

Checked on the MIR by `sabiko_borrowck` (E0400–E0405):

- A binding declared without `mut` is assigned at most once: its initialiser, or one
  deferred assignment on each path (E0400 otherwise). Reading a binding that may not have
  been assigned on every path is E0405.
- A pattern's bindings are separate locals: in `let (a, mut b) = t;` only `b` is
  mutable. Tuple elements are fields: everything below about `p.X` holds for `t.0`, and
  array elements likewise for `a[i]` (#9): writing or `&mut`-borrowing an element needs a
  `mut` array (E0401, E0402), an element of a slice behind `&[T]` is never writable
  (E0403, E0404) and one behind `&mut [T]` always is, whatever the binding. Writing an
  element of an array that may not be initialised is E0405.
- Field mutability follows the binding: `p.X = 1` and `&mut p.X` require `p` to be
  declared `mut` (E0401, E0402). A `mut` binding allows assignment and `&mut` borrows of
  itself and of any field.
- Through `&T` nothing is mutable: assigning to `*r` or `r.X`, or taking `&mut` of them, is
  rejected whatever the binding's mutability (E0403, E0404).
- Through `&mut T` the target is mutable regardless of whether the reference binding
  itself is `mut`: `*r = 1` and `&mut r.X` are fine for `r: &mut T`.
- A method's receiver follows the same rules: `p.Inc()` with `Inc(&mut self)` borrows `p`
  mutably, so `p` must be `mut` (E0402), and through `r: &P` it is E0404. In a method,
  `self` is a parameter: a by-value `self` is immutable unless written `mut self`
  (`self.X = 1` is E0401, `self = ..` E0400); `&self` and `&mut self` make `self` a `&P`
  or `&mut P`.

### 11.4 Borrow checking (Phase 3 subset)

Checked on the MIR by `sabiko_borrowck` (E0406–E0420), after the mutability and
initialisation rules of §11.3. Every rule below is also a rule of Rust, and
`tests/differential/` holds a program per rule that `rustc` must judge the same way.

Moves (E0406, E0407):

- Primitives, `&T`, `()`, structs and enums that implement `Copy` (§11.2), tuples and
  arrays whose elements are all `Copy`, and a type parameter with a `Copy` bound (or a
  bound on a trait with `Copy` as supertrait) are `Copy`: using them copies. Every other struct and `&mut T` is a move type: a by-value use (a `let`
  initialiser, assignment right-hand side, call argument, struct literal field, return
  value) moves the place, and any later read, borrow or move of it, or of a place that
  contains or is contained in it, is a use of a moved value (E0406). A move in one branch
  counts as a move after the `if`; a move inside a loop is a use-after-move on the next
  iteration. Moving a field (or tuple element) leaves the sibling fields usable but the
  parent not; assigning the moved field again makes the parent whole.
- A destructuring `let` whose initialiser is a place binds each name to its element of the
  place: only the bound elements are moved or copied, `_` touches nothing (`let (a, _) =
  t;` leaves `t.1` usable). Any other initialiser is evaluated into a temporary first.
  Temporary lifetime extension (§ above) applies to it: in `let p = (&f(), 1);`, `let (a,
  b) = &(x, y);` and `let (a, b) = { (&f(), 1) };` the borrowed temporary lives as long as
  the bindings.
- `let _ = place;` (a place initialiser: a local, a field of a place, a dereference) only
  mentions the place (#37, rustc's `PlaceMention`): nothing is read, moved, copied or
  required to be initialised, so `let _ = p; Take(p);` is fine for a non-`Copy` `p`, and so
  is `let _ = p;` after `p` was moved or before it is initialised. The mention is a use of
  the local for liveness only: a reference mentioned there keeps its loans live up to it
  (`let r = &x; x = 2; let _ = r;` and `let _ = *r;` there are E0410), but the mention
  itself conflicts with no loan. A value initialiser (`let _ = F();`) is evaluated into a
  temporary that dies at the end of the statement.
- Every other `let` with an initialiser is such a use of its variable, or of the place its
  pattern is matched against, at the end of the initialiser: after the initialiser's blocks
  end, before the statement's temporaries do (#301, decision 133; rustc's
  `FakeRead(ForLet)` and `PlaceMention`). So `let v = { let a = 1; &a };` is E0413 although
  nothing reads `v`, `let (_, _) = r;` keeps the loans of `r` live, and `let v = Id(&F());`
  is fine as long as `v` is not used.
- Every place through an index reads each indexed place for its bounds check, before the
  access and at the index expression (#164, decisions 96 and 107), as rustc does: an
  array by `FakeRead(ForIndex, a)`, a slice `*s` of a local `s: &[T]` by reading `s`,
  any other slice through a fake borrow of `*s`. This holds for a mention (`let _ =
  a[i];`, a pattern that binds nothing) as for a read, a write, a compound assignment or a
  borrow of the element. The indexed place must be initialised (E0405, "`*s` used here"
  for a `&mut [T]`) and not moved (E0406: "use of moved value", or "borrow of moved value"
  for a fake borrow: `s[i] = v` after `let t = s;`). An array's read conflicts with no
  loan (`let r = &mut a; let _ = a[i]; r[0] = ..;` is fine); a slice's length read
  conflicts with a live `&mut` of the slice or of the reference holding it (E0411,
  rustc's E0503, "use of borrowed `*s`"), not with a loan of one of its elements. So
  under a live `&mut *s`, `let x = s[i].X` is two E0411 (the length, then `s[_].X`),
  `&s[i]` E0408 and E0411 (rustc's E0502 and E0503), `s[i] = v` E0411 and E0410 (E0503,
  E0506).
- One E0406 is reported per set of moves (rustc's `buffer_move_error`): a later use with
  the same moves replaces the earlier report, unless it uses a prefix of the place
  reported. So after `let m = a;`, `let r = &a[i];` is "borrow of moved value" at the
  borrow, not "use of" at the bounds check before it; after `let m = t;`, `&t.0; &t.1;`
  is reported at `&t.1`, and `p.X; p;` after a move of `p` at `p.X`. The error names the
  closest place rustc tracks moves of (a local, a place assigned, moved or dropped, an
  array read by an index): after `let m = t;`, a use of `t.0.X` names `t`, and one of
  `t.0[i]` names `t.0`; after `let m = t.0;`, `&t.0.X` names `t.0`.
  "Later" is in rustc's order: blocks are walked in reverse postorder, so of an `if`'s
  branches the `then` use is reported over the `else` use, and a use in a loop's body
  over a use after the loop. An uninitialised local is reported at its first use in the
  same order (the `else` branch's, the use after a loop). A write `(*r).F = v` through a
  moved reference is "use of moved value: `r`"; `p.A.B = v` after `p` moved is "assign to
  part of moved value: `p`" (the shortest moved prefix), and a field of a value whose
  type implements `Drop` is "assign of moved value" (`g.X = 1` after `Take(g)`). A use of
  a value that may be moved and may be uninitialised is only the move error; a move from
  an earlier iteration of a loop counts only when the value is initialised on every path
  into the loop (`let mut a: P; loop { if c { a = .. } let m = a; }` is E0405), and a write
  or `&mut` of a binding that was never initialised only E0405 (no E0401).
- Assigning a whole value to a moved-from `mut` binding re-initialises it.
- A move type cannot be moved out from behind a reference: `*r` for `r: &P`/`&mut P`, or
  a non-`Copy` field reached through one, can only be borrowed or copied (E0407).
- Nothing that is not `Copy` moves out of an array or slice element (#9), at any depth
  (`a[i]`, `a[i].Inner`, `s[0]` through a reference): E0420, rustc's E0508 ("cannot move
  out of type `[T; N]`, a non-copy array"); borrow the element instead. A whole array
  moves like any value (`let b = a;`, an argument, an array literal's elements move into
  it), and writing an element of a moved array is a use of the moved value (E0406).
- No non-`Copy` field may be moved out of a value whose type implements `Drop`, at any
  depth (`o.Inner`, `o.Inner.X`, also out of a by-value `self`): its `drop` will see the
  whole value (E0418, rustc's E0509). Moving the whole value, or a field of a struct
  without `Drop` that holds one, is fine.
- A `&mut T` place is implicitly reborrowed (`&mut *r`) at a coercion site whose target
  type is already known to be a reference when the place is coerced, and moved everywhere
  else, as rustc decides (#132, decision 92). Where the target is `&T` the reborrow is
  shared (`&*r`), so `F(&*r, r)` with two `&T` parameters is accepted. The coercion sites
  are call and method arguments, variant constructor arguments, struct literal fields,
  tuple and array elements under an expected type, an annotated `let`, an assignment, a
  `return`, a block's tail, `if` branches, `match` arms and `break` values. The target is
  the parameter's, field's or annotation's type with the generic arguments known so far:
  `F(r)` for `fn F(x: &mut u8)` or `fn F<T>(x: &mut T)` reborrows, `Id(r)` for `fn
  Id<T>(x: T)` moves (`T` is undecided), `Id::<&mut u8>(r)` and `let t: &mut u8 =
  Id(r);` reborrow (the turbofish, or the expected result, decides `T` first), and in
  `Two(r, s)` for `fn Two<T>(a: T, b: T)` `r` is moved and `s` reborrowed. The same goes
  for `Opt::Yes(r)` and `W { F: r }` of generic types (moved; reborrowed when annotated,
  `let o: Opt<&mut u8> = Opt::Yes(r);`). `let s = r;`, `let s: _ = r;`, `let s; s =
  r;`, `(r, 1)` and `[r]` without an expected type move it; a later array element or
  `match` arm is coerced to the type the first one decided and is reborrowed, unless the
  arm is a block or an `if`, whose tail has no expected type and moves it (`false => { s
  }`, as in rustc). Parentheses change nothing: `(r)` is reborrowed or moved as `r` is.
  The branches of an `if` or `match` whose expected type is still undecided are checked
  without it, so in `Id(if c { r } else { s })` the `else` block's tail `s` is moved.
  Using a moved `&mut` is E0406; when it was moved into a call's argument the error
  suggests `&mut *r`, as rustc does.
- Coercions of references (decision 128). A `&mut T` is accepted where a `&T` is expected,
  an array reference where a slice one is, and a reference to a reference where one to its
  referent is (`&&T` as `&T`, `&mut &mut T` as `&mut T`; #293). Not both of the last two
  (`&&[T; N]` is no `&[T]`), and never `& &mut T` as `&mut T` (E0300); `&mut &T` as `&mut T`
  is E0404. The operand of `&` is not a coercion site: `&r` for `r: &mut u8` is no `&&u8`.
  The pattern of an annotated `let` matches the coerced value (`let (x, y): &(i32, i32) =
  m;` reborrows a `m: &mut (i32, i32)`), but with an explicit `ref` binding the initialiser
  is not coerced and must have the annotated type (`let ref x: &i32 = &&5;` is E0300).
- Bindings after an `@` (#312): what is copied is copied before the whole is bound, so
  `let z @ (N { I: x }, _) = t;` is accepted. When the whole is moved to `z`, a part bound by
  move or by reference is E0406 (`let z @ (x, y) = &mut *m;`), used later or not.
- Where nothing gives the type of the branches of an `if` or `match`, of an array's elements
  or of a `loop`'s `break` values, it is their least upper bound (#144, #302): each value is
  coerced to the type merged so far or, failing that, all earlier ones are coerced to the
  new value's type. So `if c { b } else { &b[..] }` is a slice in either order, and
  `match c { true => r, _ => a }` with `r: &mut u8`, `a: &u8` is a `&u8` that reborrows `r`,
  while `if c { r } else { a }` moves `r` (the site is the block). Two arrays of different
  lengths have no bound (E0300). As in rustc, the first `break` value decides the type of a
  `loop` that initialises a `let` without an annotation, is a scrutinee, or is an element of
  a tuple. When an earlier value was already looked through twice or unsized and would have
  to be coerced again (`&&&u8`, `&&u8`, `&u8` in this order), rustc 1.99.1 ends in an
  internal error; Sabiko reports E0300.
- A method call evaluates its receiver before its arguments: a by-value receiver is moved
  (or copied) first, so `p.Merge(p.X)` for a non-`Copy` `p` is E0406 at `p.X`, while
  `P::Merge(p, x)` after `let x = p.X` is fine; a receiver reached by a `&mut` (`m.Inc()`)
  is reborrowed, not moved.

Loans (E0408–E0413):

- `&p` creates a shared loan, `&mut p` a mutable loan of the place `p`. A loan is live
  from its creation to the last use of any reference that may hold it (NLL liveness:
  through assignments, calls and returns, not to the end of the lexical scope), and dies
  when the reference holding it is reassigned (a kill) or goes out of scope.
- While a shared loan is live, the place and every place that overlaps it (its fields,
  any struct containing it, the referent of a reference to it) may be read and shared
  again, but not written (E0410), mutably borrowed (E0408) or moved (E0412).
- While a mutable loan is live, the loaned place and everything overlapping it may not be
  read, written, moved or borrowed at all, other than through that reference (E0409 for a
  second `&mut`, E0411 for a use, E0410 for a write, E0412 for a move). Reborrows through
  the reference (`&mut *r`, `&*r`, `&mut r.X`) are allowed and suspend the original until
  the reborrow's last use.
- A loan of a place reached through a shared reference (`&*m`, `&(*m).0`, `&s[1..]` for
  `m: &T`, `s: &str`, or `&**rm` for `rm: &mut &T`) conflicts with nothing (#56, decision
  69, rustc's `ignore_borrow`): the data behind a `&T` cannot change, so overwriting `m`,
  retargeting it through `&mut m`, or borrowing `m` mutably leaves the reborrow valid,
  still pointing at the old referent. The reborrow still keeps `m`'s own loans live (`x`
  stays borrowed while `d = &*m` lives, for `m = &x`). Behind a `&mut` (`&*mm`), the loan
  is tracked as usual: `&mut mm` while it lives is E0408.
- A tuple holding references holds their loans (`let p = (&a, &mut b);` borrows both
  until `p`'s last use); its elements' origins are tracked one by one.
- Copying a place requires its type to be `Copy`, and so does `[e; n]` for `n > 1`; where the
  `impl` block that makes it `Copy` relates two of the type's parameters, their loans are
  joined (decision 127), in the whole body for a local that is copied anywhere in it. Under
  `impl<A: Into<B> + Copy, B: Copy> Copy for R<A, B>`, with `r = R { X: &a, Y: &b }` and
  `let s = r;`, both `r.Y` and `s.Y` borrow `a` too; a copy of a field (`let s = p.0;`) joins
  the loans of the copy, not the field's, but one through a `&mut` in a field (`let s = *p.0;`)
  joins the referent's. The value of an expression is moved, not copied, into its use
  (`F(R { .. })`).
- A type `&'a T` is well-formed only if every reference inside `T` outlives `'a`, at any
  depth, and then the reference holds the loans inside `T` too (#305, decision 132). As in
  rustc, this holds for the types of a call's signature, parameters and result, at the call's
  types (`F(&r)` with `fn F<T>(a: &T) -> &i32` and `r: &'b i32` borrows what `r` borrows; a
  `&I::Item` holds the loans of the type the `impl` block gives), also for the calls that
  slicing with a range and `?` are; and for each type the program writes: a `let` annotation
  (even `let v: _ = &y;`), an `as` cast, generic arguments on the path of a struct literal, of
  a variant or of a pattern (`W::<&_> { V: &y }`; not `W::<_>`), and `Self` in their place. It
  does not hold for a type that is only inferred: with `let v = &y;` or `W { V: &y }`,
  `let n = &v.N;` borrows `y` and not what `y` holds.
- A call whose type has no values (`fn Fail() -> Void` for `enum Void {}`, `(i32, Void)`, a
  struct holding one; not `&Void`, and not a type parameter) does not return, so moves, loans
  and initialisation are not checked after it (decision 129). Its type is not `!`: it does not
  coerce to other types.
- Loans of disjoint fields (`&mut p.X` and `&mut p.Y`, `&mut t.0` and `&mut t.1`) do not
  conflict; two loans of the
  same field do. Indices are never compared (#9, as in rustc): `&mut a[0]` and `&mut a[1]`
  conflict, and so do a loan of `a[i]` and any access to `a[j]` or to `a` itself, such as
  `a.len()` (a shared borrow of `a`) while `&mut a[0]` is live; fields of elements stay
  disjoint (`&mut a[i].X` and `&mut a[j].Y`). Writing an element kills no loan.
- A referent must outlive every reference to it: a reference to an inner-block local used
  after the block ends is E0413. A value with drop glue is dropped at the end of its scope
  (§7), which ends its loans the same way; the drop is not a use of the references the
  value holds (drop-liveness). A temporary receiver dies with its statement:
  `let r = Make().XRef();` followed by a use of `r` is E0413 (rustc's E0716).

Two-phase borrows (#15, decision 54). Two borrows a call makes implicitly are two-phase:
an autoref'd `&mut self` receiver (`v.Add(..)`, also `m.Add(..)` for `m: &mut P`,
`a.B.Add(..)` and `self.Add(..)`) and the reborrow of a `&mut` argument passed where a
`&mut` is expected (`Use(m, ..)`, `P::Add(m, ..)`), a tuple variant constructor's argument
included (`let e: E<&mut P> = E::V(m, m.X);`, #145, decision 101). Such a borrow is
*reserved* where it is made and *activated* by the call (by the constructor, for a
variant's: `(Some(m), m.X)` is E0411). When a later argument diverges
(`s.Push(Panic(".."))`, `E::V(m, return)`), the call is never made and the borrow is never
activated (#177). A struct literal's field and a tuple's or an array's element are not
call arguments: `S { F: m, G: m.X }` and `(m, m.X)` are E0411. For a two-phase borrow:
- while it is reserved, the later arguments may read its place, directly, through fields
  or through `&self` methods (`v.Add(v.Get())`, `Use(m, m.X)`), but not write it (E0410),
  move out of it (E0412) or borrow it mutably, two-phase or not (E0409);
- at the activation no other borrow of the place may be live: a shared borrow passed to the
  call conflicts (`v.AddFrom(&v)`, E0408), and so does one taken before the reservation
  and used after the call (`let s = &v; v.Add(s.Get()); s.X` is E0408; without the last
  use it is accepted);
- explicit borrows are never two-phase: `P::Add(&mut v, v.Get())` and
  `(&mut v).Add(v.Get())` are E0408, `Use(&mut *m, m.X)` is E0411, and so is
  `a.BMut().Add(a.N)`, whose receiver is borrowed by the call `a.BMut()`. A `&self`
  receiver is a plain shared borrow held through the call (`p.Plus({ p.X = 5; 2 })` is
  E0410).

Signatures and lifetimes (E0414–E0416):

- Lifetimes are elided only (a reference inside a tuple counts like any other, in the
  parameters and in the return type): a function returning a reference must have exactly one
  reference parameter (nested references count once per parameter), and the returned
  reference is tied to it (E0416 otherwise, until Phase 9 adds `'a`; reported from the
  signature alone, so also when the body has other errors). A method taking `&self` or
  `&mut self` returns references tied to `self` whatever its other parameters, so the
  result borrows the whole receiver (`let x = p.XMut(); p.Y = 5; *x += 1;` is E0410) and
  returning a reference into another parameter is E0415; a by-value `self` takes no part
  (`fn Larger(self, n: &i32) -> &i32` borrows `n`). A reference
  returned may therefore only point into that parameter's referent; returning a reference
  to a local or to a by-value parameter is E0414, "cannot return reference to local
  variable `a`" at `&a` when the borrow is what is returned, and otherwise "cannot return
  value referencing" at the returned value (`(&a, 2)`, `Some(&a)`, `r` for `let r = &a;`,
  `e?`), as rustc's E0515.
- Inside a body, references with different elided lifetimes are unrelated: storing `y` in
  `*x` for `x: &mut &i32, y: &i32` is E0415 ("lifetime may not live long enough" in Rust).
  References in struct fields stay rejected until Phase 9.
- Where such a type `&'a T` holds a type parameter `T` of the function or its `impl` block and
  `'a` must outlive a lifetime of the signature, the signature must imply that `T` outlives it,
  by a type of its own, the result's included, that has `T` inside a reference with that
  lifetime (`t: &T`, `&self` for the block's parameters): otherwise E0415, "the parameter type
  `T` may not live long enough" (rustc's E0309 and E0311). If `'a` must outlive several, one
  lifetime that the signature gives `T` must outlive them all: with `a: &mut Option<&T>` and
  `b: &mut Option<&T>`, one `n: Option<&T>` cannot be stored in both. This is checked without
  regard to where in the body the lifetime is live. An associated type `T::Item` that no block decides is
  asked the same. It outlives `'a` if the signature says so of it (`t: &T::Item`), or if all
  types in its trait reference do (`t: &T`); that `T::Item` does says nothing of `T`.

Patterns and `match` (#8, decision 57). A `match` evaluates its scrutinee once, into a
temporary unless it is a place, and reads only what its arms test: a variant pattern of
an enum with more than one variant reads the discriminant, a literal or range reads the
value (a half-open range compares its one bound, #49); a lone `_` arm, a binding, a
single-variant enum's pattern or a `&p` pattern itself reads nothing (`p` is matched
against `*place`, so `&E::B(n)` reads `(*r)`'s discriminant and copies `((*r) as B).0`,
#49). So
matching a partially moved enum is E0406 (rustc's E0382), matching a mutably borrowed one
E0411 (E0503), an uninitialised one E0405 (E0381), while `match c { _ => .. }` touches
nothing. Every test reads its place, also one that reuses a value read for an earlier test,
and is reported at rustc's span (#150, decision 107): an integer, `char` or `bool`
comparison at `match x` (at the top-level pattern for `if let`, `while let` and
`let`-`else`), a range or float comparison at its sub-pattern. A by-value binding copies or moves its part of the scrutinee (`Slot::Full(t)`
moves `t` out of `s`, leaving `s` partially moved; out of a reference it is E0407, out of
a value whose type implements `Drop` E0418, reported at the scrutinee once per arm's
moved-from place, as rustc's E0509); `ref`/`ref mut` bindings borrow it, and the
loan lives as long as the binding is used. Arms are tried in order; a guard runs only when
its pattern matched, once per matching alternative of an or-pattern, and a false guard
tries the next candidate. While a guard runs, the places the match inspects are
fake-borrowed, as rustc does: each place a test of any arm reads (an enum whose variant is
tested, a value compared with a literal or range; a range covering the whole integer type
tests nothing), and each place before a `Deref` in those and in the places the bindings
bind (`v` for a test or binding of `*v`). Nothing else is: `match p { _ if g => .. }`
fake-borrows nothing, so a live `&mut p` is no conflict and the guard may assign `p`, and
`P { A: 1, .. }` fake-borrows `p.A` only. A fake borrow is shallow: it does not cover the
places below its own (a guard that tested only `o`'s variant may write its payload), and
taking it is no access, so it is no conflict with a live `&mut` taken before the match (a
guard may write a tested place through one). Assigning a fake-borrowed place (or a prefix of one) or
borrowing it mutably is E0419 (rustc's E0510), while moving it out is not (a move
leaves its memory as it was; decision 60). Each place is tested once along a path, as by
rustc's decision tree (decision 72): an arm after a failed guard that moved the scrutinee
out reuses what earlier arms read on every path to it and reads nothing more of a place
they all tested, while reading a place some path to it has not tested yet is a use of the
moved value (E0406); in the guard the arm's bindings denote shared references to their
parts, so a guard cannot move out of them, cannot assign a binding (`mut n`) or write
through one (`ref mut n`), both E0403 (rustc's E0594). The bindings are made before the
fake borrows, as in rustc (#100): a `ref`/`ref mut` binding takes the reference its arm
uses before the guard runs, so while the arm uses it the guard may not read or borrow a
place a `ref mut` binding borrows (E0411, E0408; rustc's E0503, E0502) or write or
mutably borrow one a `ref` binding borrows (E0410, E0408; rustc's E0506, E0502); a
by-value binding's place is borrowed to the end of the guard (rustc's fake read), so the
guard may not assign it (E0410, E0506). Once the guard holds, the by-value bindings move
or copy, so an arm that is not taken moves nothing. Code that the patterns make unreachable (an arm or or-pattern alternative after
an irrefutable one, the `else` of an irrefutable `if let` or `let`-`else`, the exit of an
irrefutable `while let`) is borrow-checked as if it could run, from the state after the
earlier pattern's tests, as rustc's false edges make it (decision 72): assigning an
immutable binding there is E0400, a move there counts for the code after the `match`,
and a local initialised only in the body of an irrefutable `if let` is possibly
uninitialised after it. Variants of one enum are disjoint places, as are their fields. A partially moved
enum, or one that holds a value on some paths only, is dropped field by field, each behind
its drop flag (not moved out) and the discriminant the enum holds when the drop runs, so
only the variant it holds then is dropped, also after a write through a reference changed
it (decision 91).

Slice patterns (#45, decision 123). A slice's length is read once per match and compared
where a pattern asks for one, before its elements. The elements at different positions of
an array are different places, as are disjoint ranges of them; in a slice an element counted
from the front may be one counted from the back unless the patterns' lengths rule it out
(`[a, .., b]` borrows both mutably, but the first element from one pattern and the last from
another are one place in a slice of one element, E0409). An index names any element: `s[0]`
conflicts with a live `rest` of `[a, rest @ ..]`. By-value bindings move elements out of an
array: the others may still be matched, but the array may not be used, indexed or measured
(E0406). Moving out of a slice, or of an array behind a reference, is E0420 (E0508).

Errors are counted as rustc counts them (decisions 99 and 101), visiting blocks in reverse
postorder as rustc does:
- an access is reported once per place and span, for the first loan it conflicts with;
- the end of a local's storage counts as one access on every path out of its scope (`if
  c { return &a; } &a` is one error); the drop of a local with drop glue does not, so
  the same with `d: D`, `D: Drop`, is two errors (rustc: E0515 and E0713);
- a loan that outlives its local is reported once, and not when its own creation was
  already an error;
- a `return` checks every loan it ends, so `(&a, &a)` returning loans of a parameter is
  two E0414, while a local's storage ends in one access, so `let a = 1; (&a, &a)` is one;
- once the reservation of a two-phase borrow of a place is an error, no later activation
  of a borrow of that place is reported in the body, also one against another loan, as
  in rustc: `V(m, m)` is one E0409, and so is `v.Add(v.Bump()); let r = &v; v.Add(1);
  r.N` with `fn Bump(&mut self) -> u8`.

The two error families map onto rustc's as follows: E0406/E0407 ↔ E0382/E0507; E0408–E0412
↔ E0502/E0499/E0506/E0503/E0505; E0413 ↔ E0597 (E0716 for a temporary); E0414 ↔ E0515;
E0415 ↔ the uncoded "lifetime may not live long enough" and E0309/E0311; E0416 ↔ E0106;
E0417 ↔ E0204; E0418 ↔ E0509; E0419 ↔ E0510.
The differential harness compares verdicts (accept vs borrow error), not codes. The
mutability family maps as E0400 ↔ E0384, E0401/E0403 ↔ E0594, E0402/E0404 ↔ E0596.

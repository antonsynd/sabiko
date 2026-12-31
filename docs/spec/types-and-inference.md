# Types and inference

Part of [SPEC.md](../SPEC.md).

## 11.2 Types and inference

### Types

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

### Type parameters and the never-type fallback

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

### Printing, literals and inference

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

### Arrays and slices

- Arrays and slices (#9). `[T; N]` has a length `N` that is a `usize` constant expression:
  literals, `const` items (associated ones too) and constant arithmetic (another type is
  E0300, `-1` E0307, a local E0220); the constants are evaluated first, so a signature may
  use them (`fn F(a: [i32; N])`). A length may name a constant whose own type has a length,
  in any order, or an associated constant that is selected by a type with a length, in an
  `impl` header or a bound too; a cycle is E0316 (rustc's E0391). Constants may be arrays
  (section 11.2, #45). `[T]` is unsized: only `&[T]` and `&mut [T]` exist, a `[T]`
  parameter, a binding of one by value (`let x = *s;`, one E0208 per binding, at the
  binding) or `*s` as a value is E0208, and its element type must be sized. A pattern that
  binds nothing by value only mentions its place, which may be unsized: `let _ = *s;`, `let
  _: [i32] = *s;`, `match *s { _ => .. }`, `if let _ = s[1..]`, `_ = *s;` and `let ref r =
  *s;` compile (#170, decision 104). A `let` may be annotated with an unsized type only when
  its initialiser is such a place or absent (`let _: [i32] = return;` is E0208, rustc's
  E0161). `[a, b, c]` has type `[T; 3]`, every element checked against the element type (the
  expected one, else the first element's), so `[1, true]` is E0300 at `true`; `[]` takes its
  element type from the context. `[x; N]` checks `x` against the element type and `N` as
  above; for `N` other than 0 or 1, `x`'s type must be `Copy` unless `x` names a `const`
  item (E0334, rustc's E0277). The length is part of the type: arrays of two lengths are
  E0300 with the note "expected an array with a size of 3, found one with a size of 2", and
  nothing converts between lengths. `e[i]` looks through any number of references to an
  array or slice (E0336 for anything else, rustc's E0608) and needs a `usize` index (E0335
  "the type `[i32]` cannot be indexed by `i32`", rustc's E0277); an unsuffixed literal or an
  integer variable becomes `usize`. It is a place of the element type. An index whose type
  is still unknown where it is checked (`a[v]` for `let v = Mk();`) is not made a `usize`:
  as rustc's `[T]: Index<I>`, it waits for a later use to decide it, and the element is
  unknown until then (`a[v].F` is E0313, rustc's E0282); indexes nothing decides are one
  E0313 per body (rustc's E0283). An index of type `!`, or one that is diverging when the
  body is done (`a[return]`, `a[*q]` for `q: &!`, `a[v]` before `v = return;`), is E0335
  "cannot be indexed by `!`" (rustc's E0277; #183, decision 104). `e.len()` on an array or
  slice (through references) is a `usize`; the methods of `library/core/slice.sabi` are
  found as section 3 says; any other method of one is E0319, `e.len` E0320, an argument
  E0304. `&[T; N]` coerces to `&[T]` and `&mut [T; N]` to `&mut [T]` or `&[T]` (unsizing) at
  every coercion site, and `&mut [T]` to `&[T]`; `&[T]` never converts back to an array
  (E0300). A block, `if` or `match` whose tail is coerced has the coerced type wherever it
  stands (`({ &a }, 1)` as `(&[i32], i32)`, `F({ &a })`, `[{ &a }]`), and an array literal
  borrowed where a `&[T]` is expected has `T` elements, each a coercion site (`let c:
  &[&[i32]] = &[&[1, 2], &[3]];`, rustc's rvalue hint; #94), also as the value of a block,
  `if` or `match` (`&{ [x, &[1]] }`), but not a repeat expression or a `loop`'s value, as in
  rustc. Arrays of `Copy` elements are `Copy`. Arrays are not printable, have no arithmetic
  and cast only to their own type; comparing arrays or slices with an operator (`==`, `<`,
  ...) is valid Rust but E0107 (#117), while the comparison traits' methods work
  (`a.eq(&b)`; section 3, decision 126). A struct containing itself through an array is
  E0206.

### Strings and range slicing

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

### Tuples

- Tuples. `(a, b)` has type `(A, B)`. Against an expected tuple type of the same arity (an
  annotation, a parameter, a return type, an assignment target), each element is checked and
  coerced against its expected element type, so the elements are coercion sites (`let p:
  (&i32, u8) = (&mut x, 1);` coerces, and a `&mut` place element whose expected type is a
  reference is reborrowed, not moved; under `(_, i32)` it is moved); without one an element
  keeps its own type, and an element of type `!` gets a fresh type, as a diverging `let`
  initialiser does (see `!` above). An arity mismatch is E0300 with a note "expected a tuple
  with N elements, found one with M elements". `t.i` is element `i` of a tuple,
  auto-dereferencing through references; an index that is out of range, not plain decimal
  (`t.01`, `t.0x1`) or used on a non-tuple is E0301 ("no field `2` on type `(i32, bool)`").
  Tuples are not printable, have no arithmetic and cast only to their own type (E0300,
  E0306/E0307, E0308). Comparing tuples with an operator (`==`, `<`, ... also through
  references) is valid Rust but not yet supported (E0107, #117); the comparison traits'
  methods work (`t.eq(&u)`, `t.cmp(&u)`; decision 131). `()` compares. A `const` may be a
  tuple (#50).

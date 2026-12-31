# Enums, patterns and `match`

Part of [SPEC.md](../SPEC.md).

## Patterns

- Patterns. A tuple pattern matches a tuple of its arity (E0300 otherwise: "expected
  `(i32, i32, i32)`, found a tuple with 2 elements"), `()` matches `()`, `_` matches
  anything and binds nothing, and an identifier binds the whole value. A tuple pattern
  matched against a reference to a tuple (`let (a, b) = &t;`) looks through the reference
  and binds references to the elements, `&` or `&mut` like the reference (a `&` anywhere
  outside makes every inner binding `&`): default binding modes. A `mut x`, `ref x` or
  `ref mut x` binding there is E0337 (edition 2024; 2021 bound `mut x` by value again).

## Enums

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

## Pattern typing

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

## `match`

- `match` (#8). The arms' bodies are checked against the expected type, or against the
  first one that does not diverge (E0300 "`match` arms have incompatible types"); a guard
  is `bool`. The match diverges when its scrutinee does or every arm does; without arms
  it is `!`. `if let` and `while let` type like `if` and `while`; the other operands of a
  let chain are `bool`; a `let`-`else` block must diverge (E0300). A diverging scrutinee
  (`match return 1 { E::A(b) => b, E::B => 2 }`, also of `if let`, `while let` and a
  `let`) coerces to a fresh type its patterns decide, falling back to `!`, unless a
  pattern has an explicit `ref`/`ref mut` binding: then it is matched as `!` (rustc's
  `demand_scrutinee_type`; E0300 for a constructor pattern there, #99).

## Exhaustiveness and reachability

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

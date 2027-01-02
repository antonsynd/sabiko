# Traits, impls and method lookup

Part of [SPEC.md](../SPEC.md).

## Traits and `impl` blocks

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
  bound that the trait method's and the block's do not imply (E0344, E0276, or E0357, E0271,
  for what it says of an associated type); the trait's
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
  type from itself (`type X = T::X;`, a gap, #332); a chain of bounds 128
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

## `where Self: Trait`

- `where Self: Trait` on an inherent `impl` block or a function in one (decision 120)
  bounds the block's type at its own parameters. In the bodies it holds as a bound on a
  type parameter does (`impl<T> W<T> where Self: Copy` copies `self`), and it decides a
  trait's arguments, or an open `W<_>`, before an `impl` block can. Each use of a member
  requires it at the use's arguments (E0341, rustc's E0599). A bound without type
  parameters (`impl S where Self: Copy`) must hold where it is written (E0341, E0277), is
  then not reported at uses, and decides nothing in inference, as in rustc. A `where`
  clause on any other type, or on `Self` in a trait's `impl` block, is E0107 for now.

## Method calls through traits and selection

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

## Associated constants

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
  supported yet (E0107).

## Associated types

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
- Associated types in bounds (#117, decision 138): `T: Add<Output = T>` says what an
  associated type of the trait is, or of a supertrait if the trait has none of that name
  (E0212, rustc's E0220, when neither has; E0342, E0222, when several supertraits do). It may
  stand wherever a bound may, on functions, `impl` blocks, trait methods and supertraits
  (`trait Numbers: Iter<Item = i32>`), and, like a type argument, nowhere else (E0227,
  rustc's E0229). In the generic item `T::Output` is then that type, also through a subtrait's
  bound; where a block proves the trait, the type it gives must be the one of the bound,
  which infers types both ways, or E0357 (rustc's E0271). A parameter of a trait's `impl` block
  that only a binding names is constrained if what comes before the `=` is (`impl<I:
  Iter<Item = U>, U> Show for W<I>`), and then keeps the loans the reference in the
  associated type keeps. Bounds may say one thing twice; where they say two different types,
  a use of the type is E0313 (rustc's E0284), and so are, without a use, such bounds of a
  trait's `impl` block, such supertraits of one trait, and a bound that contradicts what its
  trait says of a supertrait. A binding may say an unsized type (`T: It<X = [u8]>`), which is
  then used behind a reference: E0208 (rustc's E0277, E0161) for a value of it, a discarded
  one too, and a block does not hold where a binding makes its parameter one. A bound whose type names an associated type that needs the
  bound itself (`T: It<X = T::X>`) is E0354 (E0391). Two blocks whose bounds say different
  types of one associated type overlap all the same (E0215), as in rustc; a block for a type
  of this file whose associated type is not the one a blanket block asks for does not. What a binding
  decides is used to judge the other bounds of both blocks. A reference in a binding waits for
  lifetimes (E0107), as one in a bound's argument does.

## `Clone`, `Copy` and `Drop`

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

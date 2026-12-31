# Borrow checking

Part of [SPEC.md](../SPEC.md).

## 11.4 Borrow checking

Checked on the MIR by `sabiko_borrowck` (E0406–E0420), after the mutability and
initialisation rules of §11.3. Every rule below is also a rule of Rust, and
`tests/differential/` holds a program per rule that `rustc` must judge the same way.

### Moves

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
  Temporary lifetime extension (§7) applies to it: in `let p = (&f(), 1);`, `let (a,
  b) = &(x, y);` and `let (a, b) = { (&f(), 1) };` the borrowed temporary lives as long as
  the bindings.
- `let _ = place;` (a place initialiser: a local, a field of a place, a dereference) only
  mentions the place (#37, rustc's `PlaceMention`): nothing is read, moved, copied or
  required to be initialised, so `let _ = p; Take(p);` is fine for a non-`Copy` `p`, and so
  is `let _ = p;` after `p` was moved or before it is initialised. The mention is a use of
  the local for liveness only: a reference mentioned there keeps its loans live up to it
  (`let r = &x; x = 2; let _ = r;` and `let _ = *r;` there are E0410), but the mention
  itself conflicts with no loan. A value initialiser (`let _ = F();`) is evaluated into a
  temporary that dies at the end of the statement. With a reference type as annotation
  (`let _: &T = r;`, `&_`, `&[T]`, `&str`) the place is coerced, which reborrows it: `r` is
  read, so E0405 before it is initialised (rustc's E0381) and E0408 while it is mutably
  borrowed (E0502). Any other annotation leaves the place alone (#322).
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
  move or by reference is E0406 (`let z @ (x, y) = &mut *m;`), used later or not. When the
  whole is copied to `z`, every part is bound before it, so the copy reads what a `ref mut`
  part borrows: `let z @ (ref mut x, _) = c;` is E0411 (rustc's E0503) if `x` is used
  afterwards (#329), and in an arm with a guard E0408 (E0502).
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

### Loans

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
  (§7), which ends the loans of it the same way. A temporary receiver dies with its statement:
  `let r = Make().XRef();` followed by a use of `r` is E0413 (rustc's E0716).
- A drop uses the references its `Drop` code may read (drop-liveness, #339, decision 134).
  For a type that implements `Drop` those are all the references in its generic arguments:
  after `let r = D { V: &x };`, `x = 5;` is E0410 (E0506), and `x` must not be declared after
  `r` (E0413, E0597). A type with drop glue but no `Drop` of its own uses what its fields'
  drops use, so a `(&T, D<i32>)` does not keep its reference's loans alive. Only a value that
  may still be there is dropped: not one that was moved as a whole, on the paths that moved
  it. An assignment to the variable uses what the old value holds.
- A panic drops the values in scope as well, innermost first, from every call (`len()`
  and a comparison of references, strings or `()` are calls in rustc), drop, checked operation, assignment to a place with drop glue, and loop. So `G();` between `r = D { V: &x
  };` and `Take(r);` is E0413 when `x` has drop glue and is declared after `r`, and `x = 5;
  loop {}` is E0410 while such an `r` is in scope.

### Two-phase borrows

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

### Signatures and lifetimes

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

### Patterns and `match`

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
moved value (E0406); in the guard the arm's bindings are read through shared references to
their parts, a `&mut` one too (`&z` is a `&&mut T` there, #330), so a guard cannot move out
of them, cannot assign a binding (`mut n`) or write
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

### Slice patterns

Slice patterns (#45, decision 123). A slice's length is read once per match and compared
where a pattern asks for one, before its elements. The elements at different positions of
an array are different places, as are disjoint ranges of them; in a slice an element counted
from the front may be one counted from the back unless the patterns' lengths rule it out
(`[a, .., b]` borrows both mutably, but the first element from one pattern and the last from
another are one place in a slice of one element, E0409). An index names any element: `s[0]`
conflicts with a live `rest` of `[a, rest @ ..]`. By-value bindings move elements out of an
array: the others may still be matched, but the array may not be used, indexed or measured
(E0406). Moving out of a slice, or of an array behind a reference, is E0420 (E0508).

### Error counts and rustc's codes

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

# Generated programs

Part of [TESTING.md](../TESTING.md).

## The generator

- Generated programs (`crates/sabiko_testgen`, `crates/sabikoc/tests/generated.rs`): a
  seeded generator produces random programs: the scalar core (every integer type,
  `i128`/`u128` included, structs and references) plus tuples (#6: tuple types of
  primitives, structs and tuples, wide ones past `System.ValueTuple`'s seven direct
  elements, as locals, parameters, returns and struct fields; element reads and writes;
  destructuring lets by value and through a reference) and methods (#7: impl blocks,
  `self`/`mut self`/`&self`/`&mut self` methods and associated constructors, called as
  `Type::Name(..)` or with method syntax on places, references, call results and
  temporaries, chained, and in the two-phase shapes of #15 where later arguments read the
  receiver or a reborrowed `&mut` argument) and drops (#12: half of the non-`Copy` structs
  implement `Drop`, printing their name and a field, so drop order, flags, reassignment,
  early exits and unwinding show in the output; no value is moved out of them, and `reorder`
  counts a statement that binds, overwrites or discards a value with drop glue as an effect)
  and enums and matching (#8: unit, tuple and struct variants, `Copy` enums, enums with an
  `impl Drop` that matches on `self`, fieldless ones with explicit discriminants cast with
  `as`, enum methods; `match` as a statement, `let` initialiser and inline expression, `if
  let`, `while let` over a state local, `let`-`else`, destructuring `let`s; patterns with
  nested variants, literals, ranges, or-patterns, `..`, field shorthand, `mut`/`ref`/`ref
  mut`/`@` bindings and guards, on places, references and temporaries, moving out of the
  scrutinee where the scope model allows; every `match` exhaustive by construction, with
  covers of variants, `bool` and contiguous integer ranges; the constructs it avoids carry a
  `TODO(#8 follow-up)`), arrays (#9, below) and strings and range indexing (#10, below);
  both [oracles](oracles.md), panic locations included, are applied to
  `SABIKO_GENERATED_SEEDS` programs (a small number per CI run, thousands nightly), and to
  reorderings of them (see Properties). A failure prints the seed and the program;
  `SABIKO_GENERATED_BASE_SEED` selects the range.

## Arrays and slices (#9)

Arrays and slices (#9, `body/arrays.rs`): `[T; N]` of primitives, tuples, structs (`Copy` or
not, with `impl Drop` or not), enums and arrays, of lengths 0 to 4 written as literals or
`usize` constants (`[i32; LEN]`, `[u8; CAP + 1]`), as locals, struct fields, enum payloads,
tuple elements, parameters and returns, copied and moved whole; `&[T]` and `&mut [T]`
parameters, returns and annotated `let`s, coerced from references to arrays; array literals,
`[]` where the type is known, `[x; N]` (a non-`Copy` operand only for N of 0 or 1); element
reads, writes, compound assignments, borrows (`&mut a[i]`), method receivers and scrutinees
with constant indices and with computed ones that are sometimes out of bounds or overflow,
so rustc's `index out of bounds: the len is N but the index is M` is compared with its
location; `.len()`; `while i < s.len()` loops. Nothing is moved out of an element (E0508)
except by the violation knob, and a `&mut [T; N]` local coerced to `&mut [T]` is not treated
as a two-phase reborrow (it is not one in rustc). `reorder` analyses indexing precisely (an
index may panic unless it is a literal within an array's length; `&a[i]` takes `a`'s
address). 2000 seeds at each of the bases 7000000, 8000000 and 9000000 pass all five
properties; the runs found four compiler bugs, fixed with regression programs ([Phase 5
status](../plan/phase-5-data-types.md)). About 2.5% of borrow-clean programs end in an
index-out-of-bounds panic, others in overflow panics of index arithmetic.

## Slice patterns (#45)

Slice patterns (#45, `body/matches.rs`): arrays and slices are scrutinees of every kind
of `match`, `if let`, `let`-`else` and `let`, with `[p, q]`, `[p, .., q]` and `r @ ..`
(where the program has the rest's type), refutable elements, and covers of a slice by
its lengths. A by-value binding of a non-`Copy` element marks the whole array moved, so
matching the other elements afterwards is not generated.

## Arrays of references (#43)

Arrays of references (#43, decision 77, `BodyGen::ref_array_element`): a `&str` or a
shared reference expression is now and then an element of a temporary array literal of
them, indexed in place (`["a", s][i]`, `[&x, r][i]`) or through a range, which makes it
a slice of references (`[a, b, c][1..][k]`), with the usual in-bounds, out-of-bounds and
overflowing indices and ranges; the elements' loans are held while the later elements
and the index are generated, and the expression carries them all. About a quarter of
programs have one (`programs_use_arrays_of_references` counts them, and the ranged ones; see Coverage thresholds).
Arrays and slices of references as locals and parameters, and tuples with references,
are not generated yet (TODO(#92)).

## Temporary lifetime extension (#88)

Temporary lifetime extension (#88, decision 78, `BodyGen::stmt_let_extended`): `let r =
{ &e };` (now and then in two blocks), `let r = if c { &a } else { &b };` and `let r =
match n { 0 => &a, _ => { &b } };`, shared or `&mut`, of values of any sized type; a
value that may be a place is borrowed as `&{ e }`, never `&(e)`, so the borrow is always
of a temporary (only a literal or a unary operator's value is parenthesised: seed 279
of the borrow-clean set wrote `&mut (d[i])` of an immutable `d`). The reference holds
no loan of the scope model. About half of the programs have one
(`programs_extend_temporaries_through_blocks_and_branches` counts each kind).

## Let chains (#86)

Let chains (#86, decision 79, `BodyGen::chain_rest`): half of the `if let` statements
and a third of the `while let` ones are chains, `if c && let p = s && d && let q = t {`:
an optional leading `bool`, then one or two more operands, each a `bool` that prefers
reading a binding or another `let` of any scrutinee. The later operands are generated
with the `then` block (or loop body) already open and the earlier `let`s' bindings
declared and locking what they borrow, as statements there are; generating an
expression writes no lines, so the condition is still written first. `else` starts from
the state after the whole condition (what any operand moved is moved there, as the
borrow checker sees a failure after it), and what the scrutinee itself moved (an inline
`match` binding the whole of a place) is moved on every path (seed 66000512).
`programs_use_let_chains` counts the programs with a chain, one led by a `bool`, one with
two `let`s and one with a `bool` after a `let`. Match guards are `if let <literal> =
<place>` a sixth of the time (#98, `guard_let`), on a primitive place a guard may read,
bindings preferred, sometimes followed by `&&` and a comparison;
`programs_use_if_let_guards` counts the programs with one, and with `&&`.

## Aggregates of references (#92)

Aggregates of references as locals (#92, `BodyGen::stmt_ref_aggregate`): a block of its
own declares `let a: [&T; N] = [&p, &q];` (read by index, now and then through `let s:
&[&T] = &a[k..];`), `let t: (&T, U) = (&p, u);` (read, and destructured), or `let a:
[&mut T; 2] = [&mut p, &mut q];` written through `*a[k] = v` (on places of two locals in
scope, or on two `mut` locals the block declares when there are none), for primitive
referents of a type some place in scope has. The loans end with the block, so the scope
model only checks each borrow. `programs_use_aggregates_of_references` counts each
form. Parameters of these types, longer-lived locals, and `&str` or
`&&T` elements are still TODO(#92).

## Generic functions and types (#114, #115)

Generic functions and types (#114, #115, decisions 82 and 83): half of the programs
get helpers, one line each before the functions: `GenId<T>(x: T) -> T`, `GenPick<T>(c:
bool, a: T, b: T) -> T`, `GenFirst<T>(x: &T) -> &T`, `enum GenOpt<T> { No, Yes(T) }`,
`struct GenBox<T> { Value: T }` and `GenOr<T>(o: GenOpt<T>, d: T) -> T`, which matches.
Their bodies now and then wrap a value in `GenId(e)` (with a turbofish `GenId::<T>` a
third of the time), `GenPick(c, a, b)` or `GenOr(GenOpt::Yes(a), b)`, which evaluate
and move both values as a tuple literal does and drop the one they do not return,
`GenOr(GenOpt::No, b)`, or `GenBox { Value: e }.Value` (a move out of a temporary
instance), and a shared reference to a non-array place in `GenFirst(r)` (whose `&T`
parameter reborrows a `&mut` local) or `GenBox { Value: r }.Value` (`&*r` for a `&mut`
local or call, which the `T` field would take as a `&mut`). A reference local
initialised from another, `let q = r;`, is written plainly, through `GenId(r)` or
through `GenBox { Value: r }.Value`: unannotated, that moves a `&mut` `r` (#132, decision
92), which the scope model records (only where `r` is free, declared at this loop depth
and not the parameter a returned reference comes from; the violation knob skips the
check, so some programs use `r` after the move), and annotated (`let q: &mut T =
GenId(r);`) it reborrows `r`. Each is transparent
to the scope model; the type parameter is inferred from the context, as the wrapped
literals are, and never as a slice (a reference to an array is not wrapped, since it may
be coerced). The runs found two generator bugs elsewhere, in `stmt_ref_aggregate`: a
tuple's second element was generated with the first element's shared borrow unlocked
(seed 81000007 wrote `(&t[i], match &mut t[1] { .. })`), and so was the index read out
of an array of references (seeds 85000088 and 86000852 moved or mutably borrowed an
element's root there). `programs_use_generic_helpers`
counts the programs using `GenId`, `GenId::<T>`, `GenPick`, `GenFirst`,
`GenOr(GenOpt::Yes(..), ..)`, `GenOr(GenOpt::No, ..)` and `GenBox`.

## Traits (#116)

Traits (#116, decision 84): half of the programs, independently, get
`program::TRAIT_HELPERS`, one line each: `trait GenKeep { fn Keep(self) -> Self; fn
KeepRef(&self) -> &Self { self } }` with a blanket `impl<T> GenKeep for T`, `trait
GenSign` (a required `Sign` and a provided `Twice`) for `i32` and `bool` (whose block
overrides `Twice`), `GenKept<T: GenKeep>` and `GenSigns<T>(a, b) where T: GenSign +
GenKeep`. Bodies wrap a value in `(e).Keep()`, `GenKeep::Keep(e)` or `GenKept(e)`, a
shared reference to a non-array place in `(&*r).KeepRef()` (reborrowed: a `&mut` receiver
would autoref to `&&mut T`, which rustc deref-coerces and Sabiko does not), and make an integer from
`(e).Sign()` or `GenSigns(a, b)` of `i32` or `bool` values (cast to the integer's
type), so method probing through a blanket impl and through two blocks, `Trait::Name`
paths, provided methods, bounds with `where`, and an integer literal's type picked by
the one integer block all meet rustc. `programs_use_trait_helpers` counts the programs
using each. The runs found a borrow-checker gap older than traits: a
`match` on a field of a moved struct read its discriminant unchecked, since only
operands, borrows and lengths made move paths (seed 89001756; now
`moves/err_match_on_field_of_moved_struct`). The new draws shift every program's random choices,
which moves the other usage counts too (see Coverage thresholds).

## The `core` prelude (#13)

The `core` prelude (#13, decision 90): the programs with exactly one of the two helper
sets (`program.prelude`, derived without a draw of its own, so the other programs keep
their bodies) wrap a value in `Some(e).unwrap()`, `Some(e).expect("generated")`,
`Ok::<T, u8>(e).unwrap()` or `Err::<u8, T>(e).unwrap_err()` (all `e`),
`Some(a).unwrap_or(b)` (both evaluated and moved, `b` dropped inside the call, as
`GenOr(GenOpt::Yes(a), b)`) or `None::<T>.unwrap_or(b)`, or a block whose annotation
writes the type as a generic argument, `T` (arrays among them) or `_`:
`({ let o: Option<T> = Some(e); o }).unwrap()` or the same with `Result<T, u8>` and
`Ok(e)` (#137), and a shared reference in
`Some(r).unwrap()`, an `Option<&T>` instance (`Some(&*r)` for a `&mut` local or call,
which `Some` would move and return as a `&mut`; the move itself is generated as `let q =
Some(r).unwrap();`, see the reference locals above, #132). None
of them panics. `programs_use_the_prelude` counts the programs
with each form. With `?` (decision 93), such programs also have the helpers
`GenTry`, `GenTryOk`, `GenTryErr` and `GenTryKeep` (`program::PRELUDE_HELPERS`, one
`?` each, returning early or not), and wrap values in them and in the `Option`
combinators (`or`, `and`, `xor`, `ok_or`), all transparent to the scope model
(`BodyGen::try_value`); an element of an array of references is now and then read
through `(*[a, b].get(i).unwrap())`, and a length through a slice method's answer
(`(x.get(2).is_some() as usize)`, `is_empty`, `first`, `last`).
`programs_use_try_and_slice_methods` counts them. Constants of array type (#45,
`Program::tables`) are used as values, indexed, ranged and measured, and scalar
constants are read from them; `x.swap(i, j);`, `x.reverse();` and `x.fill(v);` are
statements and `x.split_at(i).0.len()` is a length
(`programs_use_constant_arrays_and_slice_writes`). TODO(#106): a constant array is never
borrowed. With generic traits (decision 95), the
trait helpers add `trait GenAs<T>` with blocks `GenAs<i32>` and `GenAs<bool>` for `bool`
(an integer made by `GenAs::<i32>::As(&b)` or the bounded `GenAsI32(&b)`),
`GenCompare<T: PartialOrd<U>, U>(op, a, b)` and `GenCmp<T: Ord>(a, b)`, which compare
primitives, arrays, references to arrays and slices of them through the methods of the
comparison traits (decision 126), `GenCompareRefs<T: PartialOrd>(op, &a, &b)` and
`GenCmpRefs<T: Ord>(&a, &b)`, which compare structs, enums, tuples and arrays, also done by
a method call (`(&*r).lt(&*s)`; every type derives the traits, `Eq` and `Ord` where it
holds no float, or, every third struct, implements them with methods that print, decision
131), tuples with a `GenBy<T>`, for which the helpers have `impl` blocks that do not compare
field by field, and the
prelude helpers `GenTryFrom` (`?` into the user error type `GenErr` through `impl
From<u8> for GenErr`) and `GenTryWiden` (into `i64`), used as
`GenTryFrom(Ok::<T, u8>(e)).ok().unwrap()`, `GenTryWiden(Ok::<T, u8>(e)).unwrap()` and
`GenTryWiden(Err::<T, u8>(9)).unwrap_or(b)`. With associated types (decision 125) the
trait helpers add `trait GenIt { type Item; .. }`, so that a value or a shared reference
`e` is also `(GenOnce { V: e }).Take()`, `GenTaken(GenOnce { V: e })` or
`GenTaken(GenVia { I: GenOnce { V: e } })`, with its loans (`BodyGen::taken`). Through bounds that say
what the associated type is (decision 138), it is `GenTakenAs(GenOnce { V: e })`,
`GenTakenAs(GenThrough { I: GenOnce { V: e } })` and `GenSubOf(GenNum { V: e }, f)`, and
`GenEither(a, b)` is `a | b` of integers. Every harness that runs the front end itself (the MIR and IL snapshots, the layout
test, `validate_corpus`, the generator's `reorder` and `validity`) appends the prelude
as the driver does, through the driver's own front-end step,
`sabiko_driver::parse_and_resolve` (which returns the user's `FileId` too). Every
harness that compiles through the driver (UI, differential, run corpus, `no_panic`,
generated programs) asserts that no diagnostic has all its labels in the prelude's source
(`Compilation::diagnostics_only_in_prelude`). Compiling a program skips borrow checking and linting the prelude's bodies;
`sabiko_driver::check_core_prelude` runs both on them, and the driver's
`core_prelude_borrow_checks_and_lints_clean` asserts it reports nothing.

## Strings and range indexing (#10)

Strings and range indexing (#10, `body/strings.rs`, `body/arrays.rs`): `&str` locals
(a plain one lives to the end of its block, since a slice of `*s` borrows the string,
not `s`; one carrying the loan of a `&mut self` method's result gets a region),
parameters and returns (`fn F(s: &str) -> &str` by elision, or a literal returned from
any single reference parameter); ASCII string literals, some with escapes (`\n`, `\t`,
`\\`, `\"`, `\'`, `\0`, `\x41`, `\u{61}`); range places of strings, arrays and
slices in all six forms, with constant bounds, computed ones (`(e % 4usize)..`,
`..(s.len() - 1usize)`) and now and then bounds out of range, reversed or overflowing,
so rustc's slicing panics are compared with their locations: borrowed (`&s[1..k]`,
`&mut a[i..]` and writes through it), indexed (`a[1..][k] = v`, `p.A[..2][0].X += v`),
measured (`x[a..=b].len()`), sliced again (`&s[1..][..2]`, `&"abc"[k..]`) and walked
(`while i < a[1..].len()`); `.len()` of strings; the six comparisons of `&str`
operands; `match` on a string (literal and or-patterns, mostly guarded bindings, a `_`
or binding catch-all, now and then an unreachable arm) as a statement and inline, `if let` and
`let`-`else` with literal patterns; loops walking a string by index (`&s[i..=i]`) or
shrinking a `mut` `&str` (`t = &t[1..]`, `while let "a" | "b" = t`). A range place
written or borrowed mutably is an `IndexMut` call that borrows its base before the
bounds and later indices are evaluated (no two-phase borrow), so these never read the
base, and a `&mut self` call on an element of one is not treated as two-phase. The
left-hand side of an assignment gets its indices after the right-hand side, which Rust
evaluates first. The constructs avoided carry TODOs: `&str` in structs,
enums (lifetimes, Phase 9), the arrays of locals and parameters and the generator's
tuple types (#92), comparisons of `str` places,
non-ASCII text (decision 62), and the compiler bugs below. `reorder` treats a range
index like a computed index (it may panic; `&a[i..]` takes `a`'s address; an
`IndexMut` place writes its base). 2000 seeds at each of the bases 10000000, 11000000
and 12000000 pass all five properties; about 3.5% of borrow-clean programs end in a
slicing panic. The runs found two compiler bugs (#54), both in the drop order while unwinding,
neither involving strings or ranges, which the generator avoids with TODOs: an operand
with drop glue of a block's tail (`G { A: D { .. }, B: 10 / k }` after `let a = D {
.. };`) is dropped after the block's locals instead of before them (tails with locals
of drop glue go through a `let`), and an evaluated call or aggregate operand with drop
glue is dropped after a later operand's statement temporary instead of before it
(`Use(D { .. }, Get(&D { .. }, 0))`; no temporary method receiver or inline-`match`
scrutinee has drop glue). Both are fixed (decision 71) and the TODOs removed. They
also found three generator bugs, fixed: an
unannotated `let v = [[], []];`, an assignment's index reading what its right-hand side
moved, and a call's reference argument reading (in a range bound) what an earlier value
argument moved.

## References to references (#11)

- References to references (#11, `body/refs.rs`): `Ty::RefRef` covers `&&T`, `&&mut T`,
  `&mut &T` and `&mut &mut T` locals and parameters, `&&str` and `&&[T]` included, made by
  borrowing reference locals and parameters (`let rr = &r;`, `let m = &mut r;`), a borrowed
  place (`let rr = &&x;`) or by copying and reborrowing one. They are read as `**rr`, by
  auto-deref (`rr.X`, `rr[0]`, `rr.len()`), with explicit derefs (`(*rr).X`) and as `*rr`
  used as a `&T`; they are method receivers (`m.Bump(m.X)`, two-phase), `match`
  scrutinees by value (`match **rr`) and through both references (`match rr`, a
  top-level binding being the double reference), written through (`**m = v`), retargeted
  (`*m = &y;`, `*m = "lit";`) and then read, compared, and passed as arguments. A
  retarget adds the new target's loan to the retargeted local's borrows and kills the
  `&mut` doing it. Elision counts lifetimes (`Ty::lifetimes`), so only a `&self` method
  with a `&&T` parameter returns a reference (rustc's E0106 otherwise); nothing borrows a
  literal directly (no `'static` promotion, #106). About 45% of borrow-clean programs hold
  a double reference (906 of 2000 at base 5000000: 383 retarget, 70 write through `&mut
  &mut T`); `programs_use_references_to_references` counts 11 of these
  constructs. Avoided with TODOs: three levels, `&mut &T` parameters, a retarget in a
  loop of a reference declared outside it, string patterns on a `&&str` scrutinee (#58),
  double references in aggregates (#92). The two borrow-check divergences the runs found
  are fixed and no longer avoided: `&mut m` while a reborrow through `m`'s shared deref
  lives (seed 5001324, #56, decision 69) and a guard fake-borrowing a scrutinee no pattern
  reads (seed 5001979, #57, decision 65). 2000 seeds at each of the bases 4000000,
  5000000 and 6000000 pass all five properties.

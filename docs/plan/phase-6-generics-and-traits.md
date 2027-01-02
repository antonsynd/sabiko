# Phase 6: generics, traits and associated types

Part of [PLAN.md](../PLAN.md).

## Generic functions (#114, decision 82)

Status (2026-11-08): generic functions (#114, decision 82). `fn F<T, U>(..)` on free
functions and in `impl` blocks, called with inferred arguments or a turbofish (`Id::<i32>`,
`x.M::<T>()`, `_` allowed); generic arguments parse on any path segment and after a cast,
and the resolver reports them where nothing takes them (E0223) or in the wrong number
(E0222), with E0221 for a duplicate parameter. A type parameter is `Ty::Param`: it unifies
only with itself, is not `Copy` (a `T` used twice is E0406, as in rustc), cannot be
printed or used with operators until bounds exist, matches only bindings and wildcards,
and may have drop glue. MIR is built, borrow-checked and linted once per generic function;
each `Call` carries its generic arguments, and the borrow checker gives each argument one
region type that every occurrence of its parameter shares, so references flow through `T`
(`let r = Id(&y); y = 5; *r` is E0410, as rustc's E0506). `mono::monomorphize` then
replaces the generic bodies by the instances the non-generic functions reach, with drops,
cleanup scopes and moves fixed for the concrete types; an endless chain of instances is
E0502 at depth 128 or at 65536 type nodes of arguments, and a generic `Main` is E0501. Each instance is a static method named
after it (`'Swap<bool, &i32>'`). Tests: ten compile-time programs in
`differential/generics/`, seven run-time ones in `differential/run/generics/` (tuples,
arrays, `&str`, `&mut` arguments, a borrowed `T = &i32`, drops and unwinding through `T`,
generic methods), a lint one (`lints/ok_generic_functions`: each lint once per generic
body, as rustc), UI tests in `resolve/generic_params`, `typeck/generic_functions` and the
two codegen ones, a MIR and an IL fixture (`generics`), and the generator, whose programs
now and then get the helpers `GenId`, `GenPick` and `GenFirst` and wrap values and shared
references in them. Not yet: generic structs and enums (#115), bounds (#116).

## Generic structs and enums (#115, decision 83)

Status (2026-11-08): generic structs and enums (#115, decision 83). `struct Pair<A, B>`,
`enum Opt<T>` and `impl<A, B> Pair<A, B>` blocks, whose parameters alias the type's own
(blocks for one instance or with repeated parameters are E0107 until traits); arguments
are required in types (E0222 "missing generics") and inferred or written after the type
or variant segment in expressions and patterns; an unused parameter is E0340.
Literals, constructors, unit variants and patterns instantiate the type, field types are
read at the instance's arguments everywhere (type checking, exhaustiveness, MIR
building, drop elaboration, the lints, code generation), and `#[derive(Copy)]` holds at
`Copy` arguments. The borrow checker's `RegionTy::Adt` gives an instance's fields its
arguments' origins, so a reference stored in `Opt::Some(&x)` or a struct field keeps its
loan through moves, matches and field reads. Code generation emits each instance as a
value type of its own (`'Pair<i32, bool>'`), a `ref struct` with wrapped reference fields
when it holds a reference, with the instances of its functions as static methods, and
monomorphisation makes a generic `impl Drop`'s `drop` per instance type. Tests: eight more
compile-time programs in `differential/generics/` (references in enums and structs,
moves, derived `Copy`, a returned instance), five run-time ones (constructors and
methods, drops and a generic `impl Drop`, unwinding, references in instances and in
arrays and tuples of instances, methods with their own parameters, `Self`, associated
constants, nested instances), UI tests `resolve/generic_types`, `typeck/generic_types`
and `typeck/generic_enum_exhaustiveness`, a MIR and an IL fixture (`generic_types`), and
the generator's `GenOpt<T>`, `GenBox<T>` and `GenOr` helpers. Open: the instance type
names (`'Pair<i32, bool>'`) are not C# identifiers, so the exit gate's C# interop test
needs Phase 8's naming of exported instances, or a C#-friendly mangling earlier.

## An `impl` block for its own type parameter (#217, decision 110)

Update (2026-12-23), an `impl` block for its own type parameter (#217, decision 110; the
2026-12-03 nightly's `corpus_mutations_never_panic`). `impl<T> T { fn Go(self) { self.A;
} }`, also as `impl<P> P` beside a `struct P` (the parameter hides the struct) and with
arguments (`impl<T, U> T<U>`), panicked in the type checker: the resolver made the type
parameter the parent of the block's members, and the receiver's type became a struct
that does not exist. An inherent block's type is now a struct or an enum or nothing: the
type parameter is E0211 with rustc's E0118 wording ("no nominal type found for inherent
implementation"), or E0223 alone when arguments follow it (rustc's E0109 alone), not the
E0107 "not yet supported" such a block got when it had no member that used `self`. That
E0107 is now only for a block whose type names a struct or an enum: a generic block for
a reference, a tuple or a primitive (`impl<T> &T`, `impl<T> i32`) is E0211 once, for an
unknown name E0201, for a trait, a function or a constant E0203, each without the E0107
it had beside it (rustc reports one error there too, and E0207 as well for the unused
parameter of `impl<T> i32`); a block of a struct whose arguments are not the block's
parameters stays E0107, `impl<T> S` for a struct without parameters among them (rustc:
E0207). A name the block's parameters repeat is E0221 alone as the block's type
(`impl<T, T> T`, rustc's E0403 alone); with arguments after it (`impl<T, T> T<T>`) they
are E0223 as well, where rustc stops at E0403. The block then has no type, as `impl i32` has none: `Self` and `self` in it are
of no known type, and the struct of the parameter's name does not get its members
(E0319/E0212 at their uses, as rustc's E0599). Fewer errors than rustc, which goes on
with `Self = T` and reports E0609/E0599/E0071 in the bodies. Tests: UI
`resolve/impl_for_type_parameter`, `resolve/generic_impl_for_no_type` and
`typeck/impl_for_type_parameter_members`, seven `rej_` programs in
`differential/generics/` and the nightly's program in `differential/prelude/`. Met on the way: empty generic arguments after a type parameter
or a primitive (`T<>`, `i32<>`) are E0223 where rustc accepts them (#218), so `impl<T>
T<> {}` is E0223 and E0211 where rustc reports E0118; and a struct literal or struct
pattern whose path is a type parameter hiding a struct (`fn F<P>() { P { A: 1 } }`)
means the struct, where rustc reports E0574 (#220).

## Traits, impls and bounds (#116, decision 84)

Status (2026-11-08): traits, impls and bounds, first part (#116, decision 84). `trait`
items with required and provided methods and associated functions (any receiver, type
parameters of their own, `Self` in signatures), supertraits, trait `impl` blocks for
structs and enums of the file, their instances, primitives, tuples, arrays and type
parameters (`impl<T: Show> Loud for T`), with parameters of their own and bounds; bounds
`T: A + B` and `where T: A` on functions and `impl` blocks. The resolver gives a trait an
implicit `Self` parameter and each trait `impl` block a definition; `Type::Name`,
`Self::Name`, `T::Name` and `Trait::Name` reach trait members. The type checker collects
the blocks, checks them against their traits (E0216 missing, E0217 extra, E0321/E0322/
E0343/E0344 signatures, E0215 overlap, E0341 supertraits), finds methods by rustc's probe
order through impls and bounds (E0342 ambiguous, E0319 with a hint), judges each use's
bounds at the end of the body (E0341), lets a bound pick an integer literal's type when
one block fits, and requires sized type arguments (E0208, a gap since #114) and, in
provided methods, `Self` behind references (E0208, as rustc without `where Self:
Sized`).
Monomorphisation resolves every trait call at concrete types to the block's method or the
provided method at `Self`; code generation emits them in the module class as
`'<i32 as Show>::Show'`. Tests: ten run-time programs in `differential/run/traits/`,
eight compile-time ones in `differential/traits/` (references returned by trait methods,
by-value receivers, bounds), UI tests `resolve/traits`, `typeck/trait_bounds` and
`typeck/trait_impls` and `typeck/trait_self_sized`, a MIR and an IL fixture (`traits`), and the generator's
`TRAIT_HELPERS` (a blanket `GenKeep` with a provided method returning `&Self`, `GenSign`
for `i32` and `bool`, bounded `GenKept` and `GenSigns`), whose seeds found an older
borrow-checker gap, fixed here: a `match` on a field of a moved struct was not a use.

## Associated constants of traits (#116, decision 85)

Status (2026-11-09): associated constants of traits (#116, decision 85). Traits declare
required and provided constants, trait `impl` blocks define and override them (E0216
missing, E0217 for a method where the trait has a constant or the reverse, E0321 for
another type), and `T::N`, `Self::N` and `Type::N` name them (`Trait::N` is E0347). A
constant is evaluated at the type a use names, as rustc does: at a concrete type in any
constant context or when a body's MIR is built, at a type parameter by monomorphisation
for each instance (`ConstValue::Unevaluated` in generic MIR); a failure is reported once
per constant and type with the instance named (E0316; E0503 at monomorphisation, like
E0502 only reported when code is generated), and a length or pattern depending on a
type parameter is E0345/E0346. Tests: the run-time programs
`differential/run/traits/associated_consts.sabi` and `generic_impl_consts.sabi`,
compile-time ones in
`differential/traits/` (`ok_trait_const_*`), UI tests `parse/const_without_value`,
`typeck/trait_consts`, `borrowck/trait_const_evaluation` and
`codegen/trait_const_evaluation`, MIR and IL fixtures (`trait_consts`), and the
generator's `GenSign`, which gained a required and a provided constant read as
`T::BIAS` in `GenSigns` and as `i32::UNIT`/`bool::BIAS` in bodies. The constants of a
generic struct's or enum's `impl` block are evaluated per instance the same way, so they
may read a bounded parameter's constants (`impl<T: Shape> W<T> { const M: u32 =
T::SIDES; }`; `differential/run/traits/generic_impl_consts.sabi`). Not yet: `<T as
Trait>::N` (a parse error).

## `Clone`, `Copy` and `Drop` are traits (#116, decision 86)

Status (2026-11-09): `Clone`, `Copy` and `Drop` are traits (#116's last part, decision 86,
retiring decision 46; #116 is done). The resolver defines them as language traits after
the builtins (a user item of the same name shadows one); `impl Drop` is an ordinary
trait `impl` block whose `drop` code generation still emits in the type's class, for the
type's own parameters in order (E0348) and without bounds (E0349). The solver knows
rustc's built-in `Copy` and `Clone` (primitives, `()`, `!`, `&T`, tuples and arrays) and
reads `#[derive(Copy, Clone)]` as impls bounded on every parameter; user `impl Clone` and
`impl Copy` blocks for structs and enums of the file are checked (E0214 for other types,
E0215 with a derive, E0341 for `Copy` without `Clone`, E0417, E0324). Copy decisions
take the body's bounds, so `T: Copy` copies and a trait with `Copy` as supertrait has a
`Sized` `Self`. `.clone()` calls the type's `impl Clone`, and monomorphisation turns the
built-in or derived `clone` of a `Copy` type into a copy; that of a type that is not
`Copy` was E0500 until decision 122 generated field-by-field bodies. Tests:
`differential/run/traits/copy_clone_drop.sabi` and `copy_impls_and_clone_probe.sabi`,
compile-time programs
`traits/ok_copy_bound_parameter_used_twice`, `ok_clone_then_move` and
`err_clone_bound_parameter_moved_twice`, UI tests `typeck/copy_clone_drop_impls` and
`codegen/clone_not_copy` (gone with decision 122; the `Drop` UI tests now go through the
trait machinery; `drop_duplicate_impl` moved to `typeck/`), and the generator's `GenCopied<T: Copy>`,
`GenCloned<T: Clone>` and `.clone()` of `Copy` values. Not yet, after #116: generic traits
(#117), associated types (since done, decision 125), blocks for types holding references or unsized types, `where`
clauses on types other than parameters (`Self` in an inherent block came with decision
120), `where Self: Sized`, bounds on struct and enum parameters, `<T as Trait>::` paths.

## Parameter patterns of required methods (#209, decision 109)

Update (2026-12-23), parameter patterns of required methods (#209, decision 109; nightly
fuzzing of 2026-11-23 and 2026-12-08). A trait method without a body took any parameter
pattern: a literal or range (`fn Set(&mut self, 0: i32);`) panicked in type checking,
where `pattern_values` asked for the type of a literal no body had given one, and
`(a, b)`, `&a`, `ref a`, `mut a`, `a @ _`, struct and variant patterns were accepted where
rustc gives E0642. The parser now reports each such pattern as E0115 ("patterns aren't
allowed in functions without bodies"), keeping the method so that every pattern of the
file is reported: only `name` and `_` are allowed, and a parenthesised `(name)` is a
pattern as in rustc (the tree drops the parentheses, so the parser compares the
pattern's span as written). `mut name` is rustc's deny-by-default lint
`patterns_in_fns_without_body`; it is the same hard error here, as an overflowing
literal is (decision 19), and so is a `mut self` receiver, which the lint reports too
(the receiver is not among the parameters in the tree, so it is checked on its own). The later stages no longer look at these parameters at all, as
rustc does not: the resolver binds nothing for them, so `fn F(a: i32, a: i32);` is
accepted (it was E0205) and a parameter named like a constant, a unit struct or a
variant is not a path pattern, and `pattern_values` and the exhaustiveness check skip
a function without a body. A function with a body is unchanged (a refutable parameter
pattern is E0329 in free functions, `impl` methods and provided methods alike). Tests:
UI `parse/pattern_without_body` (every pattern kind, with both fuzz inputs) and
`resolve/ok_required_method_parameter_names`; differential
`traits/rej_required_method_{literal,tuple,reference,ref_binding,parenthesised,mut}_parameter`,
`traits/rej_required_method_mut_receiver`, `traits/ok_required_method_parameter_names`,
`traits/ok_required_method_receiver_mut_in_impl` and
`traits/ok_provided_method_parameter_patterns`; run
`traits/required_method_parameter_names`. A `rej_` file can now pin an error rustc
reports without a code by its message in double quotes. Gaps: with E0115 reported, the
file's resolution and type errors are not (semantic analysis needs a file without syntax
errors), where rustc reports them together; and a required method's unsized parameter
or return type (`fn F(a: [i32]);`) is E0208 where rustc, which needs no size without a
body, accepts it (#214).

## Members of one name in a trait, and `Self` as a value (#205, decision 118)

Update (2026-12-23), two nightly panics in one reproducer (#205, decision 118). The
property test's corpus mutations (2026-11-18, -11-30, -12-15) renamed a trait's constant to
the name of one of its methods and the compiler panicked with "no signature recorded";
the fuzzer (2026-12-11) found a trait with two methods `A`, one of them ending in a bare
`Self`, that reached an `unreachable!` in `check_path`. Neither came from the duplicate.
The method probe took every trait member of the call's name as a method, so `x.N()`
panicked whenever a trait had a constant `N` (`trait Shape { const Sides: u32; }`,
`Square.Sides()`): it now takes functions only, and the call is E0319 (rustc's E0599).
`Self` as a value in a trait resolved to the trait's `Self` parameter, which the type
checker cannot type: the resolver now reports E0203 (rustc's E0423). The duplicate
members themselves were compared with rustc over some forty programs (the table is in the
PR): a trait's second member of a name was already kept out of the member tables with its
body still checked, as rustc does. Two counts differed and are fixed: a required second
member is now missing from every `impl` block of the trait (E0216, rustc's E0046), and a
trait `impl` block's second member is no longer compared with the trait's (rustc reports
E0201 alone). Tests: `tests/ui/resolve/duplicate_trait_members.sabi` and
`self_value_in_trait.sabi`, `tests/ui/typeck/trait_const_named_as_method.sabi`, each with
rustc's errors on the same lines, and six `rej_` programs and one `ok_` in
`tests/differential/traits`. Review found the first panic, and its mirror for a
constant's type, still reachable through a path: with `fn N()` in one trait and `const N`
in another, `S::N` and `S::N()` asked the member of the trait `S` implements for the kind
the resolver had found in the first trait of the file. The type checker now chooses the
member first and takes its kind, in expressions and patterns, and the stages after it
read that choice (`BodyTypes::path_res`) instead of the resolver's: `S::N` is the
constant or the function of the trait `S` implements, as in rustc, and a constant that is
called is E0305 (rustc's E0618). Tests: `tests/ui/typeck/trait_member_kinds_of_one_name.sabi`
(rustc's errors on the same lines, but for a function used as a value, which is still
E0317), `tests/differential/run/traits/member_kinds_of_one_name.sabi`, and three `rej_`
programs and one `ok_` more in `tests/differential/traits`; 2400 generated programs over
the member kinds, the traits implemented and the forms of use gave no panic, no verdict
that differs from rustc's and the same output for the 181 both accept. Those programs
wrote no generic arguments after the member. A second review found them still judged by
the resolver against the first member of the name: `S::K::<u8>` on the constant `S` has
was accepted where an earlier trait's `K` is a generic function (rustc: E0107), and
`S::G::<u8>()` on the generic function `S` has was E0223 where an earlier trait's `G` is a
constant; two functions of one name with other numbers of type parameters failed the same
way before this work (#225). The resolver now leaves what follows a trait's member named
through a type to the type checker, which judges it against the member it chooses
(E0222 and E0223, rustc's E0107; an empty `::<>` is no list, as in rustc). Tests:
`tests/ui/typeck/trait_member_generic_args.sabi` (rustc's errors on the same lines),
`tests/differential/run/traits/member_generic_args.sabi` (the arguments decide the
output), and two `rej_` programs and one `ok_` in `tests/differential/traits`; 780
generated programs with a turbofish after the member (two or three traits with the name
as a function of zero to two type parameters, a method or a constant) gave no panic, no
verdict that differs from rustc's and the same output for the 97 both accept. A third
review found that change too wide: a trait's `Self` and its own type parameters are its
children as its members are, so `Self::<u8>` and `T::<u8>` in a type inside a trait were
left to a type checker that never sees them, and a program with them compiled and ran
(rustc: E0109). Only a function or a constant is a member now, and the arguments are
E0223 again (`tests/ui/resolve/type_parameter_generic_args_in_trait.sabi`, rustc's
errors on the same lines, and a `rej_` program). Gaps: an empty `::<>` anywhere else
that takes none or needs some (`C::<>`, `W::J::<>`, `F::<>(1u8)`, a method call
`s.M::<>(x)`, `Trait::N::<>(..)`) is still E0223 or E0222 where `Type::Name::<>` on a
trait's member is now accepted (#218), and a wrong number of arguments that the
resolver reports (a free function, `Trait::Name`) can add an E0313 that rustc does not
give (#159). A block's member of the wrong kind (a constant for a required method) is not
also reported as missing, where rustc gives E0323 and E0046 (#213).

## `Self` in `impl` headers and recursive generic types (#224, #199, decision 120)

Update (2026-12-24), `Self` in `impl` headers and recursive generic types (#224, #199,
decision 120). `Self` in the type of a header is one error per header, in the trait's
arguments it is the block's type (both were wrong: E0900, and E0201 on valid Rust), and in
an inherent block's bounds it is the block's type too, where it was an unreported error
type. `where Self: Trait` on an inherent block or its functions was dropped, so that
Sabiko accepted `impl S where Self: Copy` without `S: Copy`; it is now a bound like a type
parameter's. `enum L<T> { A(L<W<T>>) }` was reported as E0206 but its drop glue was then
expanded without end, and now passes over the fields of a cycle. Type arguments on `Self`
(`Self<i32>`) were dropped and are E0223. About 220 small programs were compared with
rustc. Tests: `tests/ui/resolve/self_in_impl_header.sabi`, `self_with_arguments.sabi`, `tests/ui/typeck/self_bounds.sabi`,
`recursive_generic_types.sabi` and `unused_parameter_beside_errors.sabi`, 13 programs in
`tests/differential` (`traits`, `where_clauses`, `generics`) and
`tests/differential/run/traits/self_bounds.sabi`. Not yet: a `where` clause on another type
(`W<T>: Copy`, `Option<Self>: Copy`) or on `Self` in a trait's `impl` block, and `Self:
Sized` (E0107); `Self` in a struct's own fields is E0201 where rustc has E0072.

## Drop glue of a non-generic type (#274)

Update (2026-12-24), drop glue of a non-generic type (#274). Monomorphisation instantiates
the generic `impl Drop`s a type's drop glue calls by walking the types of every body's
locals, and that walk skipped the fields of a struct or enum without generic arguments:
`struct S { F: D<i32> }`, taken by a function but built nowhere, had glue that called a
`D<i32>` `drop` nobody emitted (ILVerify's missing method). It now descends into them.
Test: `tests/run-pass/structs/drop_glue_of_unbuilt_generic_field.sabi`.

## Associated types (#117, decision 125)

Update (2026-12-24), associated types (#117 part 5a, decision 125): `type Item;` in a
trait, `type Item = T;` in its blocks, and `T::Item` and `Self::Item` in signatures,
bodies, the arguments of bounds and supertraits, through inference, the borrow checker
and monomorphisation. A user-written iterator trait with adapters over it works end to end
(`associated_types.sabi` in `tests/differential/run/traits`, and with the comparison traits
and slice patterns `associated_types_compared.sabi` and
`associated_types_slice_patterns.sabi`), which #45's `for` loops need.
Compared with rustc 1.99.1 (accepted or rejected): 234 hand-written programs, where Sabiko
rejects eleven valid ones that use forms not supported yet and differs on two others,
neither new (#286, and a reference in a supertrait's arguments, which rustc reports as
E0106), and 4200 random ones (750 over trait systems with generic functions, 1150 over
loans passed through associated types, 2300 over inference), of which six differ, all in
one way: a block's value that borrows the block's local and is never read is accepted, as
without traits. Those over inference did not cover a known gap, where Sabiko accepts what
rustc rejects: the occurrences of one `T::X` in a signature share a variable while `T` is
open, so an argument's type is known earlier. With `fn F<T: It>(a: T::X, t: T) -> T::X` and
two integer types that implement `It`, `let v: u32 = F(54, 8);` is E0271 in rustc. 1050 more compare associated types with `PartialEq` and `PartialOrd`
(decision 126); six differ, as `&&T` is not coerced to `&T`, with or without traits. 2000
more copy values under `Copy` impls that relate their parameters or not, many through an
associated type (decision 127), and 2000 more do so with slice patterns (decision 123);
none differs. Tests: 128 programs in `tests/differential/assoc_types`,
`tests/ui/{parse,resolve,typeck}/assoc_types.sabi`, `typeck/assoc_type_of_enum.sabi`,
`typeck/assoc_type_paths.sabi`, the round-trip test and the generator's `GenIt` helpers.
Not yet: `T: Trait<Item = U>` (since done, decision 138), `<T as Trait>::Item`, bounds, `where` clauses,
defaults and parameters on associated types, `where T::Item: Trait`, an associated type in
an `impl` header or as a path in an expression or pattern. A nested type whose associated
type doubles at every level takes time and memory in proportion to that type, as 20 nested
`let a = (b, b);` do.

## Associated types in bounds (#117, decision 138)

Update (2027-01-02), associated types in bounds (#117 part 5b, decision 138): `T: Add<Output =
T>` and the like on functions, `impl` blocks, trait methods and supertraits, through
selection, inference, coherence, the borrow checker and monomorphisation. Generic arithmetic
can now be written as in Rust: `a.X * b.X + a.Y * b.Y` for a `T: Copy + Add<Output = T> +
Mul<Output = T>`. Three older leniencies went with it: an unsized type as a trait's argument in
a bound or a supertrait, and a reference in a supertrait's arguments (valid in no Rust
program, E0106 there), were accepted. Compared with rustc 1.99.1 (accepted or rejected): about
300 hand-written programs, which agree but for syntax that is not supported yet and #370, and about
80,000 random ones over trait systems with bindings in functions, blocks and
supertraits. The random ones found five mistakes, since fixed: two bounds that say the
same once their types are known counted as different, a trait's `impl` block whose own
bounds say two types was accepted unused, a binding of an open type took seconds to give up
on, a block whose binding the caller's bounds dispute was an internal error, and the overlap
check did not use what a binding decides (the same for other bounds is older and open,
#368). The reviews found more: values of a type that a binding says is unsized were accepted,
and so were supertraits of one trait that say two types and a binding in a method call's
turbofish; a block method's bound that names what the trait's bound says was rejected; and
blocks with two bindings took exponential time where the type was open. A method of a
trait's `impl` block that asks for more of the block's own parameter than the block does is
now E0344 (rustc's E0276), or E0357 for a binding (#367). Tests: 162 programs in
`tests/differential/assoc_bounds`, `tests/differential/run/traits/associated_types_in_bounds.sabi`,
`tests/ui/typeck/assoc_type_bindings.sabi`, `tests/ui/parse/assoc_types.sabi`, the round-trip
test and the generator's `GenTakenAs`, `GenThrough`, `GenSubOf` and `GenEither`. Not yet: a
bound in place of a type (`T: It<X: Copy>`), and a reference in a binding, which waits for
lifetimes.

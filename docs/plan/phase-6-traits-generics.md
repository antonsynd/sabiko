# Phase 6: Traits and generics

Part of [PLAN.md](../PLAN.md).

Tracking issue #118. Order (decision 82 for the design):
1. Generic functions and monomorphisation (#114). Done; status:
   [generics and traits](phase-6-generics-and-traits.md).
2. Generic structs and enums (#115): `Pair<A, B>`, `Opt<T>`, `impl<T>` blocks; an
   instance holding a reference is a `ref struct`, as a tuple holding one is. Done (decision 83;
   same file).
3. Traits, impls and bounds (#116): `trait` with required and default methods and
   associated constants, `impl Trait for Type` (primitives included), coherence, `T:
   Trait` and `where`, supertraits, method resolution through bounds, `Copy`/`Clone`, and
   `Drop` as an ordinary trait (retiring decision 46's special case). Monomorphisation
   resolves each trait call to its impl's method. First part done (decision 84), associated constants too (decision 85), and `Copy`/`Clone`/`Drop` as
   traits (decision 86). Done.
4. `core` prelude written in Sabiko (#13, decision 47): `Option`, `Result`, `?`, `unwrap`,
   `expect`, and `.get(i) -> Option<&T>` on slices. `?` converts errors through `From`.
   First part done: the prelude, `Option`, `Result`, `unwrap`/`expect` (decision 90; status:
   [the `core` prelude](phase-6-core-prelude.md)); `?` and `.get(i)` (decision 93); `?` converting through `From`, with
   generic traits (decision 95). Done.
5. Operator traits, comparisons and derives (#117): `Add`, `Sub`, ..., their `*Assign`
   forms, `PartialEq`/`Eq`/`PartialOrd`/`Ord` on user types and in generic code,
   arithmetic on references, `#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]`.
   `Clone` done (decision 122), the comparison traits, their derives and operators
   (decisions 126, 131 and 135), and the arithmetic operators (decision 136).

Moved out: `dyn Trait` goes to Phase 7, with `Gc`; the C# test that implements a Sabiko
trait goes to Phase 8, which may add opt-in reified exports (decision 82).

Verification
- UI tests: unsatisfied bound, ambiguous method, missing impl item, conflicting impl.
- Run-time differential tests for generic containers and trait dispatch; ILVerify across
  instances.
- An interop test in which C# consumes concrete instances (`Pair<i32, bool>`,
  `Option<i32>`).
- Differential tests and the generator cover every new construct, or each construct the
  generator avoids has a TODO naming its issue; mutation scores re-measured.

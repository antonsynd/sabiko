# Phase 10: Hardening and 0.1 release

Part of [PLAN.md](../PLAN.md).

Work
- Direct PE/metadata emission (drop `ilasm`); keep the `.il` backend for golden tests.
- Polonius-style (Datalog) borrow checker as an alternative implementation, run in CI
  against the NLL one on the whole corpus (two independent checkers must agree).
- Performance: incremental parsing not needed, but compile-time budgets per phase
  tracked in CI with `criterion`.
- Enum layout optimisation (overlapping unmanaged payloads), niche optimisation for
  `Option<&T>`.
- `docs/SPEC.md` complete; tutorial; examples gallery; publish `Sabiko.Runtime` to NuGet
  and `sabiko` as a `dotnet tool` or standalone binary.

Verification
- Byte-for-byte: assemblies from the PE writer and from `ilasm` round-trip through
  `ildasm` to identical text.
- Full corpus green on both borrow checkers; `ilverify` clean; mutation scores from the
  hardening pass maintained or raised, with the direct PE writer added to the mutated set.
- Soak: the nightly fuzzing budget (hardening pass) extended to the PE writer, asserting
  `ilverify`-clean output for every accepted program.

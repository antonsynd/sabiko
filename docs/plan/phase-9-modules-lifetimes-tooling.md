# Phase 9: Modules, lifetimes, tooling

Part of [PLAN.md](../PLAN.md).

Work
- `mod`, `use`, `pub`, multi-file crates, a project manifest (`Sabiko.toml`), referenced
  assemblies, output kinds (library/executable).
- Explicit lifetimes `'a` on functions and structs; structs with reference fields
  become `ref struct`s; region inference replaces the Phase 3 elision-only rule.
- `!` in a signature, which only the prelude may write today.
- `sabiko` CLI: `new`, `build`, `run`, `check`, `test` (`#[test]` functions run under
  `dotnet`), `fmt` (basic).
- Language server (optional, after the above): hover types, go to definition,
  diagnostics; re-use the span/diagnostic infrastructure.

Verification
- UI tests for lifetime errors (returning a reference to a shorter-lived value,
  struct outliving its referent) and privacy errors.
- Multi-crate run-pass tests: a Sabiko library consumed by a Sabiko executable.
- `sabiko test` dogfooded: the `core` prelude's own tests run through it.

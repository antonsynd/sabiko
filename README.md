# Sabiko

**Sabiko** (錆 *sabi* "rust" + 子 *-ko* "child") is a small Rust-inspired language for
.NET. It compiles to verifiable CIL and checks ownership, borrowing and mutability at
compile time. The goal is to free Sabiko-owned memory deterministically, without the
garbage collector, and to call to and from C# with no marshalling.

```rust
enum Shape {
    Circle { Radius: f64 },
    Rect(f64, f64),
}

impl Shape {
    fn Area(&self) -> f64 {
        match *self {
            Shape::Circle { Radius } => 3.0 * Radius * Radius,
            Shape::Rect(w, h) => w * h,
        }
    }
}

fn Main() {
    let shapes = [Shape::Rect(3.0, 4.0), Shape::Circle { Radius: 2.0 }];
    PrintLine(shapes[0].Area() + shapes[1].Area());   // 24
}
```

Sabiko is a syntactic subset of Rust; the one difference is .NET naming (PascalCase items
and fields). That lets rustc act as the test oracle. Structs and enums become value types,
`&T`/`&mut T` become `in`/`ref` managed pointers, arrays become inline arrays, and slices
and `&str` become spans.

## Status

Phases 0–5 of the [plan](docs/PLAN.md) are done. **Phase 6, traits and generics, is in
progress**: what is left of it is arithmetic on user types and `for` loops.

Supported today:
- Primitive types, tuples, structs, enums, arrays, slices and `&str`.
- Methods and constants, tuple and array constants included.
- Generic functions, structs and enums, monomorphised; traits with provided methods,
  supertraits, associated constants and types, generic parameters, bounds, and impls for
  any type including primitives.
- `Option`, `Result` and `?` (converting errors through `From`), from a `core` prelude
  written in Sabiko (`library/core/`), with slice methods such as `.get(i)`.
- `#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]`, and operators on user types:
  `==`, `<` and the other comparisons through those traits, `+`, `-`, `<<`, `!` and the rest
  through `Add`, `Sub`, `Shl`, `Not` and theirs.
- `match` with exhaustiveness checking, slice patterns, `if let`, `let`-`else`, let chains
  and `if let` guards.
- Drops at scope end and on unwinding.
- Rust's overflow semantics: a panic in debug builds, wrapping with `--release`.
- rustc's constant-propagation lints.
- A borrow checker built on Polonius, using facts derived from MIR.

Still to come:
- Phase 6: associated types in bounds (`T: Add<Output = T>`,
  [#117](https://github.com/antonsynd/sabiko/issues/117)); `for` loops and range values
  ([#45](https://github.com/antonsynd/sabiko/issues/45)).
- Phase 7: `Box`, `Gc`, `Cell`, `String` and `dyn Trait`.
- Phase 8: C# interop in both directions. C# can already use a compiled library's
  functions, structs, enums and arrays; importing .NET APIs has not started.
- Phase 9: modules, explicit lifetimes and a build tool.

## Building

You need the pinned Rust toolchain and a .NET 10 or 11 runtime, but no .NET SDK.
`scripts/setup-env.sh` sets up a fresh Linux/macOS machine: rustup and the toolchain from
`rust-toolchain.toml`, cargo-deny, and the newest .NET 11 runtime (`--dotnet 10` for the
.NET 10 toolchain the main CI matrix uses; `--check` builds and tests afterwards). It calls
`scripts/setup-dotnet.sh` (`.ps1` on Windows), which fetches `ilasm`, ILVerify, the
reference assemblies and `csc` into `./tools` and builds the runtime library.

```sh
scripts/setup-env.sh && source tools/env.sh   # or just scripts/setup-dotnet.sh with Rust already set up
cargo run -p sabikoc -- examples/shapes.sabi --emit=exe -o out/shapes.dll && dotnet out/shapes.dll
cargo run -p sabikoc -- examples/shapes.sabi --emit=mir   # or il, mir-elaborated, ast, pretty, tokens
cargo test --workspace
```

Other flags: `--emit=dll` builds a library, `--release` makes overflow wrap, `-A <lint>`
allows a lint, `--error-format json` prints diagnostics as JSON, and `--stop-after <stage>`
stops early.

## Testing

`cargo test` runs five kinds of tests:
- UI golden tests and MIR/IL snapshots.
- Run-pass programs, verified with ILVerify and executed.
- Differential tests: each program is built with both Sabiko and rustc, and their
  verdicts, lints and output must match.
- Generated programs, also checked against rustc.
- Interop tests: C# programs that use a library compiled by Sabiko.

The nightly build adds fuzzing, mutation testing, thousands more generated programs and
[benchmarks against C#](benchmarks/README.md).

## Documentation

Each of these pages is a short index; the text is in the directory next to it.

| Page | Contents |
| --- | --- |
| [`docs/SPEC.md`](docs/SPEC.md) | The language as implemented, and its lowering to CIL |
| [`docs/PLAN.md`](docs/PLAN.md) | Architecture, phases, and the status of each |
| [`docs/DECISIONS.md`](docs/DECISIONS.md) | The numbered design decisions and their reasons |
| [`docs/TESTING.md`](docs/TESTING.md) | Every test layer and how to update its expectations |

## Licence

Dual-licensed under MIT or Apache-2.0, at your option. See `THIRDPARTY.md` for notices.

# Interop tests

Part of [TESTING.md](../TESTING.md).

`tests/interop/<name>/` checks what C# sees of a Sabiko library
(`crates/sabikoc/tests/interop.rs`). Each case is `lib.sabi`, `Test.cs` and
`expected.stdout`: the harness compiles `lib.sabi` with `sabikoc --emit=dll` and verifies
it with ILVerify, checks that it is valid Rust when rustc is installed (with the builtins
as a prelude), compiles `Test.cs` with the Roslyn `csc` from `tools/csc` (run on `dotnet`,
no SDK: `-nostdlib` against `tools/ref/*.dll`, `lib.dll` and `Sabiko.Runtime.dll`, the way
`scripts/build-runtime.sh` builds the runtime, with `-warnaserror`), writes the same
`runtimeconfig.json` as `sabikoc --emit=exe`, runs it, and requires exit code 0, an empty
stderr and stdout equal to `expected.stdout` (`BLESS=1 cargo test -p sabikoc --test
interop` writes it; review the diff). A C# program checks what it can itself and exits
with 1 on a mismatch; the expected output pins the rest, such as Sabiko's `Print` output
interleaved with C#'s. `enum_layout` (Phase 5) reads the enum layout by reflection, builds
enums field by field (tags, `Tag_`, payload types `<Variant>Payload`, an `int64` tag),
passes them by value, `in` and `ref`, reads what Sabiko returns, compares a C# `switch` on
the tags with Sabiko's `match`, passes a struct the same three ways, and catches the
`PanicException` of a `match` on a tag no variant has. Its first run found two interop
bugs (decision 59): C# could not read payloads (a nested type and a field of one name are
ambiguous in C#) nor call any function with an `&T` parameter (`modreq(InAttribute)` on a
static method's parameter is CS0570). `array_spans` (#9, decision 61) passes C# arrays,
array slices and a `stackalloc` span to `&[i32]` (`ReadOnlySpan<int>`) and `&mut [i32]`
(`Span<int>`) parameters, holds a `ref readonly int` that a Sabiko function returns into
the C# array, indexes the inline arrays Sabiko returns (C# 12 inline-array indexing) and
one in a struct field, passes an array by `ref` and `in`, and catches the panic of an
out-of-bounds index; it passed on its first run. `ref_wrappers` (#11, decision 64) builds
the module's `Ref<int>`, `Ref<Ref<long>>` and `RefMut<int>` over C# locals and passes them
to `&&i32`, `&&&i64` and `&mut &mut i32` parameters (`in` and `ref`). Its first run found
that C# cannot read a wrapper's `Value` (CS0570: a `ref` field whose type parameter allows
`ref struct`s), which the decision records.

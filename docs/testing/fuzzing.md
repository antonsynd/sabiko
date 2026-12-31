# Fuzzing

Part of [TESTING.md](../TESTING.md).

`fuzz/` holds libFuzzer targets (nightly Rust): `parse` (parser plus pretty-printer
fixpoint), `pipeline` (the whole pipeline through IL on arbitrary text) and
`pipeline_structured` (token soup built with `arbitrary`). `scripts/fuzz.sh <target>
<seconds>` seeds the corpus from every `.sabi` in the repository and runs the target for a
budget; the nightly workflow runs each target and uploads any crash as an artifact. A crash
is a compiler bug: minimise it, add the input as a UI or no-panic regression test, fix. A
reproducer of the `parse` target added anywhere under the seeded directories is checked on
every push by `sabiko_parser`'s `corpus_round_trips`.

Setup: `rustup toolchain install nightly --profile minimal && cargo install cargo-fuzz
--locked`. The script puts the nightly toolchain's own `bin/` (`rustup which --toolchain
nightly cargo`) first on `PATH` rather than calling `cargo +nightly`: `+toolchain` only
works when the `cargo` first on `PATH` is rustup's proxy, and with Homebrew's `rust` formula
(or a distro Rust) ahead of it `cargo +nightly` fails with "no such command: `+nightly`".
`rustup run nightly cargo fuzz` is not enough either, because cargo-fuzz runs `cargo build`
through `PATH` and finds the Homebrew cargo again, which rejects the `-Z` flags. The same
shadowing makes plain `cargo` ignore `rust-toolchain.toml`; on Homebrew, putting
`/opt/homebrew/opt/rustup/bin` first on `PATH` in the shell profile fixes it for every
command.

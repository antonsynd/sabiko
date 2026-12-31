# Tests written ahead of a feature

Programs here are tests for a feature that is **not implemented yet**, written from the
language (Rust, as `rustc` judges it) rather than from the implementation, so the feature's
author starts with failing tests. No harness runs them: every harness walks a specific
directory (`tests/differential/`, `tests/differential/run/`, `tests/ui/`, `tests/run-pass/`),
and this one is none of them. The only readers are `crates/sabiko_driver/tests/no_panic.rs`
(which mutates every `.sabi` under `tests/` and only requires the pipeline not to panic) and
`scripts/fuzz.sh` (which seeds its corpus from `tests/`); both are fine with programs that
do not compile yet.

The feature's PR moves each file to the path its subdirectory mirrors, makes it pass, and
deletes the staging directory:

| staged under `tests/pending/<feature>/` | moves to | harness |
| --- | --- | --- |
| `differential/{loans,moves,mutability}/` | `tests/differential/...` | `cargo test -p sabiko_driver --test differential` |
| `differential/run/<topic>/` | `tests/differential/run/<topic>/` | `cargo test -p sabikoc --test differential_run` |
| `ui/` | `tests/ui/<stage>/` | `cargo test -p sabiko_driver --test ui` |
| `known_gap/` | stays out until the gap is fixed | none |

## Still pending

All of these run under rustc (exit 0; a `.expected` file, where there is one, has the
output).

| file | gap | Sabiko today |
| --- | --- | --- |
| `tuples/known_gap/equality.sabi` | tuple `==`, `!=`, `<`, ..., until the operators use the comparison traits (#117) | E0107 |
| `enums/known_gap/enum_equality.sabi` | `==` on enums (#117) | E0306 |
| `arrays/known_gap/array_equality.sabi` | `==`, `!=`, `<` on arrays and slices, array against slice (#117, #45) | E0107 |
| `arrays/known_gap/for_loops.sabi` | `for x in a`, `in &a`, `in s`, `in 0..a.len()` (#45) | E0107 |
| `arrays/known_gap/slice_methods.sabi` | `.contains`, `.split_at_mut` (#45) | E0319 |
| `refs/known_gap/static_promotion_through_mut_ref.sabi` | `*m = &7;` in `fn F(m: &mut &i32)`: rustc promotes `&7` to `&'static i32` (#106) | E0413 |
| `refs/known_gap/explicit_lifetimes_double_ref.sabi` | `fn Inner<'a>(rr: &'a &'a i32) -> &'a i32` and the like (Phase 9) | E0107 |

## Landed features

Everything else staged here has landed. The records say where each program went, and keep
the rules rustc applies with the program that confirms each:

- [Tuples and `()`](landed/tuples.md) (#6)
- [Methods and two-phase borrows](landed/methods.md) (#7, #15)
- [Drops](landed/drops.md) (#12, #37)
- [Enums, `match` and patterns](landed/enums.md) (#8)
- [Arrays and slices](landed/arrays.md) (#9)
- [Strings and range slicing](landed/strings.md) (#10)
- [References to references](landed/references.md) (#11)

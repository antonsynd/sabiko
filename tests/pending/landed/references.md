# Landed: references to references (#11)

Part of [tests/pending](../README.md).

Type and borrow checking accepted these; code generation rejected every one of them
(E0500, "a reference to a reference" / "a reference to `()`"), also as tuple elements,
until `Ref<T>` (decision 64). The staged programs were checked with rustc 1.99.1
(58cf8f9c3 2026-10-13), the version `rust-toolchain.toml` pins, as the harnesses prepare
them, and moved into their harnesses by #11 unchanged: the 27 run-time programs to
`tests/differential/run/refs/` (the `.expected` notes deleted), the 23 verdict programs to
`tests/differential/{loans,moves,mutability}/`. The three `&&T` known gaps of `tuples/`,
`methods/` and `enums/` moved too: `tests/differential/run/tuples/refs_through_double_ref`,
`run/methods/double_ref_receivers`, `run/enums/match_through_double_ref`.

| now in `tests/differential/` | topic |
| --- | --- |
| `run/refs/double_ref_locals`, `double_ref_params`, `deep_mut_refs` | `&&i32` ... `&&&&&i32` locals and parameters, `&&x`, `&r` and `&rr` as arguments, `&mut &mut &mut i32` |
| `run/refs/double_ref_mut_ref_to_ref`, `double_ref_mut_mut`, `reborrow_mut_ref_to_ref`, `retarget_in_loop`, `reassign_ref_after_borrow` | `*m = &y` retargets the original reference (also `&mut &str` to a literal from a function, chosen in `if`/`match`/`while`/`loop`), `**mm = 5` and `**mm += 1`, `&&mut i32` reads, implicit and explicit reborrows, reassigning `r` after `&r` is dead |
| `run/refs/tuples_of_double_refs`, `borrow_ref_tuple_element`, `destructure_ref_to_tuple_of_refs` | `(&r, 1)`, `(&&x, &y)`, `**t.0`, `&p.0` and `&mut p.0` of a reference element, `let (a, b) = &t;` / `&mut t` over references (`&&i32`, `&mut &i32` bindings) |
| `run/refs/autoderef_fields`, `method_receivers`, `match_on_double_ref`, `returned_ref_through_double_ref` | auto-deref through several references: `rr.1.1`, `mm.X = 5`, `&self`/`&mut self` methods on `&&S`, `&&&S`, `&&mut S`, `&mut &mut S`, `match`/`if let` on `&&E` and `&mut &mut E`, a `&T` obtained through `&&T` outliving it |
| `run/refs/compare_double_refs`, `double_ref_str`, `double_ref_arrays_slices` | `==`/`<`/... on `&&i32`, `&&bool`, `&&char`, `&&f64` (NaN), `&&&i32`; `&&str` (`*ss`, `.len()`, slicing, comparisons); `&&[i32; 3]`, `&&[i32]`, `&mut &mut [i32]` (`.len()`, indexing, writes) |
| `run/refs/unit_refs`, `unit_refs_in_places` | `&()`, `&&()`, `&mut ()`, `&()` parameters, returns and tuple elements, `&t.0` of `((), 1)`, a `()` field and enum payload borrowed |
| `run/refs/copy_out_of_double_ref`, `double_ref_to_drop_value` | `**rr` copies (structs, tuples, arrays); `&&D` for a `Drop` type drops it once |
| `run/refs/panic_*`, `release_wrap_through_mut_mut` | exit 101: `Panic` with a value read through `&&i32`, out-of-bounds index through `&&[i32; 3]` and `&mut &mut [i32]`, overflow in `**mm += 1`; `//@ release` wrapping through `&mut &mut u8` |
| `loans/*.sabi` (16 programs) | loans through `&&T`/`&mut &T`/`&mut &mut T`/`&()`: assigning `r` while `&r` is live (also in a tuple), writing the referent while read through `rr`, `&mut **mm` reborrows, a `&i32` copied out of a `&&i32` keeping the loan of `x` but outliving `rr` |
| `{moves,mutability}/*.sabi` (3 + 4 programs) | moving `&mut` out of `&&mut`/`&mut &mut` (E0507), copying `&T` out of `&&T`; writes and `&mut` through `&&i32`/`&&mut i32` (E0594, E0596) |

What the staging found about rustc: retargeting `r` through `m: &mut &i32` does not end
the loan `r` held, so writing the old referent afterwards is E0506, while overwriting `r`
directly does end it (`err_assign_old_target_after_retarget_through_mut_ref`,
`ok_assign_ref_after_double_ref_dead`; Sabiko agrees). No elided signature can return a
`&&T`, or a `&T` read through a `&&T` parameter: `fn F(rr: &&i32) -> &i32` is E0106 (two
input lifetimes), E0416 in Sabiko, so those wait for lifetimes and the run-time programs
use `&self` methods and `&T` parameters given `*rr` instead.

## Known gaps (`refs/known_gap/`)

None is in code generation; each is a front-end gap a `&&T` program meets, still staged.
Two the generator found are fixed: a guard fake-borrowing a scrutinee no pattern reads
(seed 5001979, #57, decision 65), now
`tests/differential/loans/ok_guard_wildcard_scrutinee_mutably_borrowed.sabi`, and `&mut m`
while a reborrow through `m`'s shared deref lives (seed 5001324, #56, decision 69), now
`tests/differential/loans/ok_mut_borrow_of_ref_while_reborrow_lives.sabi` and
`tests/differential/run/refs/mut_borrow_of_ref_while_reborrow_lives.sabi`. A third,
`nested_borrow_extension.sabi` (`let d = &&&x;`, E0413), was fixed with temporary
lifetime extension (#88, decision 78) and moved to `tests/differential/run/refs/`, and
`deref_coercion.sabi` (`&&i32` to `&i32`) with #293 (decision 128).
All run under rustc (`.expected`).

| file | gap | Sabiko today |
| --- | --- | --- |
| `static_promotion_through_mut_ref.sabi` | `*m = &7;` in `fn F(m: &mut &i32)`: rustc promotes `&7` to `&'static i32` | E0413 |
| `explicit_lifetimes_double_ref.sabi` | `fn Inner<'a>(rr: &'a &'a i32) -> &'a i32`, `&'a &'b i32`, returning `&&T` (Phase 9) | E0107 |

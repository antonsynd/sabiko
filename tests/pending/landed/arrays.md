# Landed: arrays and slices (#9)

Part of [tests/pending](../README.md).

The staged programs were checked with rustc 1.99.1 (58cf8f9c3 2026-10-13), the version
`rust-toolchain.toml` pins, and moved into their harnesses by #9 (decision 61):

| staged | now |
| --- | --- |
| `differential/{loans,moves,mutability}/*.sabi` (50 programs) | `tests/differential/{loans,moves,mutability}/`, unchanged; E0508 is in both harnesses' borrow family now (Sabiko's E0420) |
| `differential/run/arrays/*.sabi` (24 programs) | `tests/differential/run/arrays/`; the `.expected` notes are deleted |
| `known_gap/arrays_of_enums.sabi` | `tests/differential/run/arrays/arrays_of_enums.sabi` (it only needed #8) |
| `ui/*.sabi` but `unconditional_panic` (14 programs) | `tests/ui/typeck/` (`repeat_length_not_const` in `tests/ui/resolve/`), with Sabiko's codes, listed in each file's first line: E0220 for E0435, E0300 for E0308 (and for `Display`'s E0277), E0304 for E0061, E0306/E0307/E0308 for E0369/E0600/E0605, E0314 for `overflowing_literals`, E0319/E0320 for E0599/E0615, E0334 and E0335 for E0277, E0336 for E0608 (and `"abc"[0]`'s E0277), E0208 for an unsized E0277, E0417 for E0204 |
| `ui/unconditional_panic.sabi` | `known_gap/` (below) |

## Known gaps (`arrays/known_gap/`)

All eight run (or, for `unconditional_panic`, are rejected) under rustc; none was required
by #9. `unconditional_panic.sabi` has since landed (#44, decision 73), and
`arrays_of_references.sabi` (#43, decision 77) and `slice_patterns.sabi` (#45, decision
123).

| file | gap | rustc |
| --- | --- | --- |
| `range_indexing.sabi` | landed with #10 (decision 62): `tests/differential/run/arrays/range_indexing.sabi` | exit 0 |
| `slice_patterns.sabi` | landed with #45 (decision 123): `tests/differential/run/arrays/slice_patterns.sabi` | exit 0 |
| `array_equality.sabi` | `==`, `!=`, `<` on arrays and slices, array against slice: E0107 until the Phase 6 comparison traits (#45) | exit 0 |
| `const_array_items.sabi` | landed with #45 (decision 124): `tests/differential/run/arrays/const_array_items.sabi` | exit 0 |
| `for_loops.sabi` | `for x in a`, `in &a`, `in s`, `in 0..a.len()`: no `for` until iterators (E0107) (#45) | exit 0 |
| `arrays_of_references.sabi` | landed with #43 (decision 77): `tests/differential/run/arrays/arrays_of_references.sabi` | exit 0 |
| `slice_methods.sabi` | `.contains`, `.split_at_mut`: E0319 (`swap`, `reverse`, `fill` and the shared splits landed with decision 124: `tests/differential/run/prelude/slice_*.sabi`) (#45) | exit 0 |
| `unconditional_panic.sabi` | landed with #44 (decision 73): `tests/ui/lints/unconditional_panic.sabi`, E0601 | rejected |

## Rules rustc applies (each confirmed by the program named)

1. **Lengths are constant `usize` expressions.** A literal, a `const` item or arithmetic on
   them, in types and in repeat expressions alike (`const_lengths`); a local or parameter
   is E0435 (`repeat_length_not_const`), another integer type E0308, `-1` E0600
   (`repeat_length_type`). The length is part of the type: nothing converts between
   lengths (E0308, `length_mismatch`).
2. **Repeat expressions.** `[x; N]` evaluates `x` once (`[Val(4); 3]` prints once,
   `evaluation_order`). For N >= 2 `x` must be Copy (E0277, reported once per function
   body, `repeat_needs_copy`); for N = 1 it is moved into the array, for N = 0 it is moved
   and dropped on the spot (`ok_repeat_zero_or_one_needs_no_copy`, `drops`: `make 19`,
   `drop 19`, then `after [x; 0]`), and in both cases `x` is moved
   (`err_repeat_moves_operand`).
3. **Copy-ness.** `[T; N]` is Copy exactly when `T` is: copies by `let`, argument and
   return leave the original unchanged (`ok_array_of_copy_is_copy`, `copy_semantics`), a
   `#[derive(Copy)]` struct may hold one, and not with a non-Copy element (E0204,
   `derive_copy_with_non_copy_array_field`). Otherwise the whole array moves (E0382 rules,
   `err_array_*`), an array literal moves its elements (`err_array_literal_moves_elements`),
   and the array is one unit for initialisation: assigning an element of a moved or
   never-initialised array is E0382/E0381, only a whole array revives it
   (`err_assign_element_of_moved_array`, `err_assign_element_uninit`,
   `ok_array_move_then_reassign`). `.len()` reads the array (E0381 uninitialised,
   `err_len_of_uninit_array`).
4. **Index type.** Only `usize` indexes (E0277 for any other type, `index_type_not_usize`);
   an unsuffixed literal index is a `usize`, so `a[-1]` is an uncoded error. A negative
   value cast with `as usize` wraps to a huge index (`index_negative_cast`).
5. **Bounds check and panic.** `a[i]` with `i >= len` panics with "index out of bounds:
   the len is {len} but the index is {i}", the index printed as the full 64-bit value
   (`index_out_of_bounds_huge`, `index_negative_cast`), located at the start of the indexing
   expression; for `m[i][j]` that is the start of `m`, with the inner array's length
   (`index_out_of_bounds_nested`). The check stays in release builds, where index
   arithmetic wraps first (`release_index_wraps`); in debug builds overflow in the index
   panics before indexing (`index_arith_overflow`), and so does a panic inside the index
   expression (`panic_in_index_expression`).
6. **Evaluation order.** A read evaluates the base, then the index, operands left to
   right, nested indices outside in. In `a[i] = v` and `a[i] op= v` (primitive operands)
   the right operand `v` is evaluated *first*, then the index, then the bounds check, then
   the store (`evaluation_order`, `index_out_of_bounds_write`). With drop glue, the old
   element is dropped after the new value is made and the index checked (`drops`:
   `make 6`, `index 1`, `drop 5`), and an assignment that fails the check stores nothing
   (`drops_unwind_assign`).
7. **Indexing gives no disjoint borrows.** Any two index projections of one array may
   overlap, constant indices included: `&mut a[0]` and `&mut a[1]` are E0499, a write to
   `a[1]` while `&a[0]` is live E0506, a read of `a[1]` while `&mut a[0]` is live E0503,
   and `a.len()` (a borrow of the whole array) conflicts with an element's `&mut`
   (`loans/err_index_*`, `err_nested_row_borrow_then_assign`). The projections *after*
   the index are still compared: `&mut a[i].X` and `&mut a[j].Y` are accepted,
   `&mut a[i].X` and `&mut a[j].X` are not (`ok_index_disjoint_fields_of_elements`,
   `err_index_same_field_of_elements`); arrays in different struct fields are disjoint
   (`ok_array_fields_of_struct_disjoint`). Built-in indexing needs no two-phase borrow:
   `a[a.len() - 1] += 1` and `s[s.len() - 1] += s[0]` are fine, the index and right
   operand being read before the place is written (`ok_index_with_index_from_same_array`,
   `ok_mut_slice_index_reads_and_writes`), while `*second += a.len()` with `second` a live
   `&mut a[1]` is E0502 (`err_len_while_element_mut_borrowed_in_compound`).
8. **No moves out of an index (E0508).** A non-Copy element, a non-Copy field of one, or a
   row of a nested array cannot be moved out by indexing, from an array, through
   `&[T; N]` (E0508, not E0507), or from `&[T]`/`&mut [T]` ("a non-copy slice")
   (`moves/err_move_*`). Copy elements and Copy fields are copied
   (`ok_copy_out_of_index`); a whole array field may be moved out of a struct
   (`ok_move_array_field_out_of_struct`).
9. **Unsized coercion sites.** `&[T; N]` becomes `&[T]` and `&mut [T; N]` becomes
   `&mut [T]` or `&[T]` at call arguments, annotated `let`s and return values (`slices`,
   `ok_return_element_ref_from_slice`), and `&mut [T]` reborrows as `&[T]`. `.len()` on an
   array autorefs and unsizes the receiver, borrowing the whole array (rule 7). Nothing
   goes back (`&[T]` to `&[T; N]`), changes the element type or adds `mut`
   (`no_slice_to_array_coercion`), and `[T]` by value is E0277
   (`unsized_slice_by_value`). An elided return lifetime ties `&s[i]` to the slice
   parameter (`ok_return_element_ref_from_slice`, `err_returned_element_ref_blocks_assignment`).
10. **Mutability.** An element is mutable when its array is: a `mut` binding, a
    `&mut [T]`/`&mut [T; N]` (whatever the binding's own mutability) or a `mut`
    parameter; through `&[T]` or `&Grid` it is E0594/E0596, also for a `&mut self` method
    on an element (`mutability/*`).
11. **Drop order.** An array's elements are dropped first to last, at scope end and while
    unwinding, nested arrays row by row, an array field at its place in the field order
    (`drops`, `drops_unwind_index`). An unfinished array literal drops the elements it
    made, the last made first (`drops_unwind_literal`).
12. **Constant-index lint.** An index rustc's MIR lint proves out of bounds (a literal, a
    `const`, a local holding a constant, through `&[T; N]`) is the deny-by-default
    `unconditional_panic` lint, an uncoded error "this operation will panic at runtime"
    labelled "index out of bounds: the length is 3 but the index is 5" ("length", where
    the run-time message says "len"). Slices are never linted. The lint runs only with
    code generation: `--emit=metadata` does not report it (`unconditional_panic`). Sabiko
    reports it as E0601 since #44 (decision 73), also only when generating code.

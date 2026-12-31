# Coverage thresholds

Part of [TESTING.md](../TESTING.md).

The `programs_*` tests of `crates/sabiko_testgen/tests/validity.rs` count, over seeds 1 to
500, how many generated programs have each construct, and fail when a count falls under
its threshold: a construct that silently stopped being generated. Every count goes
through `coverage()`, which prints `coverage <test>: <name> = <count> (min <threshold>)`.
The thresholds are measured, not picked: `python3 scripts/measure_coverage.py` counts over
the 10 windows of 500 seeds from 1 to 5000 (`SABIKO_COVERAGE_BASE_SEED` moves the window,
`SABIKO_COVERAGE_MEASURE` turns the assertions off) and each threshold is 75% of the
smallest window's count, rounded down, at least 1 (a count that is 0 in some window
fails the script instead: that construct is barely generated). The margin lets a threshold survive the
reshuffle any change to the generator's draws makes, since the test only counts one
window; re-measure and update after a generator change that moves the counts. Measured on
2026-12-25, after the derived comparisons (decision 131), constant arrays (#45, decision 124) and
annotated destructuring `let`s (#302, decision 128):

| test | count | min | mean | max | threshold |
| --- | --- | --- | --- | --- | --- |
| extended_temporaries | extend through a block | 92 | 106.8 | 119 | 69 |
| extended_temporaries | through an `if` | 97 | 106.2 | 121 | 72 |
| extended_temporaries | through a `match` | 49 | 58.5 | 69 | 36 |
| unreachable_patterns | unreachable pattern (default and borrow-clean) | 73 | 108.4 | 141 | 54 |
| mut_ref_locals_to_type_parameters | moved into a type parameter | 3 | 7.8 | 13 | 2 |
| mut_ref_locals_to_type_parameters | reborrowed through an annotated `GenId` | 1 | 6.4 | 10 | 1 |
| 128_bit_integers | i128 | 355 | 368.6 | 383 | 266 |
| 128_bit_integers | u128 | 351 | 366.8 | 382 | 263 |
| 128_bit_integers | the `i128::MIN` literal | 5 | 11.4 | 15 | 3 |
| aggregates_of_references | `[&T; N]` local | 50 | 61.9 | 73 | 37 |
| aggregates_of_references | `&[&T]` local | 34 | 40.3 | 50 | 25 |
| aggregates_of_references | `(&T, U)` local | 66 | 74.1 | 81 | 49 |
| aggregates_of_references | `[&mut T; 2]` local | 107 | 125.2 | 140 | 80 |
| arrays | array type | 461 | 467.8 | 477 | 345 |
| arrays | nested array type | 39 | 50.4 | 61 | 29 |
| arrays | zero-length array | 62 | 74.6 | 84 | 46 |
| arrays | one-element array | 135 | 143.9 | 155 | 101 |
| arrays | length from a constant | 105 | 115.4 | 123 | 78 |
| arrays | slice type | 143 | 155.2 | 182 | 107 |
| arrays | array field | 157 | 166.7 | 183 | 117 |
| arrays | array in a tuple | 49 | 58.0 | 69 | 36 |
| arrays | array in an enum payload | 148 | 159.7 | 173 | 111 |
| arrays | array of an `impl Drop` type | 53 | 66.2 | 81 | 39 |
| arrays | `.len()` | 373 | 389.0 | 401 | 279 |
| arrays | `while i < s.len()` | 16 | 24.0 | 32 | 12 |
| arrays | computed index | 358 | 373.1 | 384 | 268 |
| arrays | element write | 438 | 446.3 | 460 | 328 |
| arrays | element compound assignment | 11 | 14.1 | 18 | 8 |
| arrays | borrow of an element | 177 | 202.4 | 219 | 132 |
| arrays | repeat expression | 431 | 437.5 | 447 | 323 |
| arrays | out-of-bounds-prone index | 164 | 177.9 | 189 | 123 |
| arrays_of_references | index an array of references | 88 | 96.4 | 107 | 66 |
| arrays_of_references | a range of one | 9 | 17.4 | 23 | 6 |
| constant_arrays | constant array | 311 | 323.8 | 339 | 233 |
| constant_arrays | repeat in a constant array | 167 | 185.2 | 204 | 125 |
| constant_arrays | constant array of arrays | 16 | 23.4 | 29 | 12 |
| constant_arrays | constant array of tuples | 28 | 35.4 | 46 | 21 |
| constant_arrays | constant from an element | 142 | 163.1 | 175 | 106 |
| constant_arrays | constant from a length | 120 | 139.5 | 149 | 90 |
| constant_arrays | index of a constant array | 118 | 134.2 | 146 | 88 |
| constant_arrays | length of a constant array | 32 | 38.6 | 44 | 24 |
| constant_arrays | constant array as a value | 14 | 15.9 | 19 | 10 |
| constant_arrays | `swap` | 18 | 24.9 | 32 | 13 |
| constant_arrays | `reverse` | 10 | 18.4 | 27 | 7 |
| constant_arrays | `fill` | 9 | 16.1 | 22 | 6 |
| constant_arrays | `split_at` | 5 | 8.6 | 13 | 3 |
| drop | `impl Drop` | 218 | 233.0 | 253 | 163 |
| enums_and_match | enum | 418 | 433.1 | 442 | 313 |
| enums_and_match | Copy enum | 221 | 229.1 | 240 | 165 |
| enums_and_match | `impl Drop` for an enum | 109 | 117.1 | 131 | 81 |
| enums_and_match | explicit discriminant | 59 | 65.1 | 82 | 44 |
| enums_and_match | `match` statement | 227 | 250.0 | 264 | 170 |
| enums_and_match | `let` = `match` | 5 | 11.5 | 20 | 3 |
| enums_and_match | inline `match` | 259 | 281.3 | 310 | 194 |
| enums_and_match | `if let` | 161 | 179.3 | 199 | 120 |
| enums_and_match | `while let` | 4 | 9.8 | 20 | 3 |
| enums_and_match | `let`-`else` | 110 | 120.1 | 141 | 82 |
| enums_and_match | guard | 111 | 134.7 | 155 | 83 |
| enums_and_match | `ref` binding | 146 | 168.7 | 184 | 109 |
| enums_and_match | `ref mut` binding | 70 | 86.3 | 96 | 52 |
| enums_and_match | `@` binding | 93 | 113.9 | 135 | 69 |
| enums_and_match | range pattern | 307 | 323.2 | 335 | 230 |
| enums_and_match | or-pattern | 135 | 145.5 | 160 | 101 |
| enums_and_match | match on a reference | 205 | 232.7 | 263 | 153 |
| enums_and_match | `impl` block of an enum | 183 | 195.6 | 203 | 137 |
| generic_helpers | `GenId` | 112 | 122.6 | 137 | 84 |
| generic_helpers | `GenId::<T>` | 49 | 56.6 | 71 | 36 |
| generic_helpers | `GenPick` | 93 | 110.5 | 119 | 69 |
| generic_helpers | `GenFirst` | 29 | 34.3 | 43 | 21 |
| generic_helpers | `GenOr(GenOpt::Yes(..), ..)` | 57 | 76.8 | 91 | 42 |
| generic_helpers | `GenOr(GenOpt::No, ..)` | 40 | 56.5 | 64 | 30 |
| generic_helpers | `GenBox` | 78 | 94.5 | 109 | 58 |
| if_let_guards | `if let` guard | 22 | 29.7 | 41 | 16 |
| if_let_guards | one with `&&` | 7 | 12.5 | 22 | 5 |
| let_chains | let chain | 8 | 13.1 | 18 | 6 |
| let_chains | led by a `bool` | 2 | 4.5 | 7 | 1 |
| let_chains | two `let`s | 3 | 8.9 | 14 | 2 |
| let_chains | a `bool` after a `let` | 5 | 9.4 | 13 | 3 |
| methods | impl block | 473 | 479.7 | 485 | 354 |
| methods | method call | 297 | 307.8 | 321 | 222 |
| methods | argument reading the receiver | 239 | 259.4 | 275 | 179 |
| patterns | `&` pattern | 17 | 20.4 | 26 | 12 |
| patterns | `&mut` pattern | 5 | 8.6 | 14 | 3 |
| patterns | half-open range pattern | 26 | 38.6 | 50 | 19 |
| patterns | float pattern | 15 | 18.9 | 24 | 11 |
| patterns | annotated tuple pattern on a reference | 2 | 4.4 | 8 | 1 |
| patterns | annotated `_` | 7 | 11.7 | 16 | 5 |
| references_to_references | `&&T` parameter | 72 | 82.2 | 99 | 54 |
| references_to_references | `&&mut T` parameter | 16 | 24.1 | 36 | 12 |
| references_to_references | `&mut &mut T` parameter | 18 | 25.6 | 33 | 13 |
| references_to_references | `&&str` parameter | 14 | 20.9 | 31 | 10 |
| references_to_references | annotated double reference local | 100 | 117.2 | 129 | 75 |
| references_to_references | `&mut` of a reference local | 48 | 56.7 | 70 | 36 |
| references_to_references | write through `&mut &mut` | 10 | 14.2 | 18 | 7 |
| references_to_references | retarget through `&mut &T` | 68 | 80.5 | 90 | 51 |
| references_to_references | `&&x` argument | 10 | 15.8 | 20 | 7 |
| references_to_references | explicit dereferences of a double reference | 63 | 71.8 | 89 | 47 |
| references_to_references | `let` of a borrowed borrow | 19 | 24.7 | 31 | 14 |
| slice_patterns | slice pattern | 156 | 168.9 | 183 | 117 |
| slice_patterns | every element | 70 | 73.7 | 81 | 52 |
| slice_patterns | `..` at the end | 15 | 19.6 | 25 | 11 |
| slice_patterns | `..` at the start | 7 | 12.5 | 19 | 5 |
| slice_patterns | `..` in the middle | 8 | 10.9 | 14 | 6 |
| slice_patterns | bound rest | 39 | 52.9 | 67 | 29 |
| slice_patterns | `ref mut` rest | 5 | 9.0 | 14 | 3 |
| slice_patterns | variant in a slice pattern | 4 | 8.9 | 14 | 3 |
| strings_and_ranges | `&str` parameter | 82 | 93.5 | 108 | 61 |
| strings_and_ranges | `-> &str` | 17 | 35.0 | 44 | 12 |
| strings_and_ranges | `&str` local | 206 | 225.0 | 250 | 154 |
| strings_and_ranges | escape in a string | 191 | 200.2 | 219 | 143 |
| strings_and_ranges | `a..b` | 248 | 261.9 | 277 | 186 |
| strings_and_ranges | `a..` | 255 | 269.5 | 285 | 191 |
| strings_and_ranges | `..b` | 172 | 192.3 | 211 | 129 |
| strings_and_ranges | `..` | 144 | 157.3 | 175 | 108 |
| strings_and_ranges | `a..=b` | 200 | 208.9 | 218 | 150 |
| strings_and_ranges | `..=b` | 144 | 163.0 | 177 | 108 |
| strings_and_ranges | computed bound | 211 | 232.2 | 249 | 158 |
| strings_and_ranges | bound measuring the base | 195 | 207.9 | 219 | 146 |
| strings_and_ranges | slice of a string literal | 376 | 387.8 | 405 | 282 |
| strings_and_ranges | range of a range | 178 | 194.8 | 215 | 133 |
| strings_and_ranges | `.len()` of a range place | 235 | 244.7 | 267 | 176 |
| strings_and_ranges | `&mut` of a range place | 12 | 19.5 | 26 | 9 |
| strings_and_ranges | element of a range place | 253 | 268.6 | 280 | 189 |
| strings_and_ranges | write through a range place | 6 | 10.6 | 17 | 4 |
| strings_and_ranges | `while i < x[..].len()` | 4 | 7.0 | 14 | 3 |
| strings_and_ranges | string comparison | 111 | 118.2 | 127 | 83 |
| strings_and_ranges | `match` arm of string literals | 8 | 13.5 | 23 | 6 |
| strings_and_ranges | string or-pattern | 64 | 79.8 | 91 | 48 |
| strings_and_ranges | guarded binding of a string | 3 | 5.4 | 8 | 2 |
| strings_and_ranges | `if let` on a string | 25 | 44.3 | 52 | 18 |
| strings_and_ranges | `let`-`else` on a string | 32 | 41.9 | 53 | 24 |
| strings_and_ranges | `while let` on a string | 3 | 5.8 | 10 | 2 |
| strings_and_ranges | `while i < s.len()` over a string | 7 | 13.0 | 25 | 5 |
| strings_and_ranges | shrinking a `&str` | 4 | 9.4 | 15 | 3 |
| prelude | ).unwrap() | 119 | 133.2 | 149 | 89 |
| prelude | ).expect("generated") | 9 | 13.3 | 16 | 6 |
| prelude | ).unwrap_or( | 39 | 54.9 | 63 | 29 |
| prelude | None::< | 49 | 59.2 | 72 | 36 |
| prelude | Ok::< | 26 | 36.5 | 48 | 19 |
| prelude | Err::< | 27 | 37.9 | 51 | 20 |
| prelude | Some(& | 13 | 18.2 | 23 | 9 |
| prelude | > = Some( | 6 | 10.6 | 16 | 4 |
| prelude | > = Ok( | 8 | 10.5 | 13 | 6 |
| trait_helpers | `.Keep()` | 49 | 59.7 | 73 | 36 |
| trait_helpers | `GenKeep::Keep` | 34 | 42.6 | 54 | 25 |
| trait_helpers | `GenKept` | 34 | 43.8 | 53 | 25 |
| trait_helpers | `.KeepRef()` | 12 | 19.5 | 24 | 9 |
| trait_helpers | `.Sign()` | 41 | 47.2 | 58 | 30 |
| trait_helpers | `GenSigns` | 33 | 39.9 | 54 | 24 |
| trait_helpers | a trait constant | 17 | 24.4 | 30 | 12 |
| trait_helpers | `Copy`/`Clone` through a bound | 39 | 43.8 | 50 | 29 |
| trait_helpers | a clone, and a `clone` that prints | 10 | 14.1 | 17 | 7 |
| trait_helpers | `GenAs::<i32>::As` | 6 | 11.3 | 17 | 4 |
| trait_helpers | `GenAsI32` | 8 | 11.3 | 15 | 6 |
| trait_helpers | `GenCompare` | 45 | 60.5 | 74 | 33 |
| trait_helpers | `GenCmp` | 15 | 18.5 | 25 | 11 |
| trait_helpers | an aggregate compared through a bound | 39 | 52.5 | 63 | 29 |
| trait_helpers | an aggregate compared by a method call | 47 | 54.0 | 59 | 35 |
| trait_helpers | one beside an `eq` that prints | 41 | 46.3 | 53 | 30 |
| trait_helpers | a tuple compared with another type | 17 | 26.3 | 40 | 12 |
| trait_helpers | an associated type | 46 | 60.6 | 76 | 34 |
| trait_helpers | an associated type of another | 17 | 25.1 | 30 | 12 |
| trait_helpers | a reference as an associated type | 15 | 20.9 | 32 | 11 |
| try | GenTry(Some( | 7 | 12.6 | 16 | 5 |
| try | GenTry(None::< | 7 | 10.9 | 18 | 5 |
| try | GenTryOk(Ok::< | 4 | 9.8 | 14 | 3 |
| try | GenTryOk(Err::< | 6 | 9.9 | 13 | 4 |
| try | GenTryErr(Err::< | 7 | 9.9 | 16 | 5 |
| try | GenTryKeep(Some( | 5 | 8.5 | 15 | 3 |
| try | GenTryKeep(None::< | 4 | 10.6 | 15 | 3 |
| try | .or(Some( | 14 | 18.7 | 22 | 10 |
| try | .and(Some( | 4 | 10.3 | 17 | 3 |
| try | .xor( | 9 | 15.1 | 20 | 6 |
| try | .ok_or( | 4 | 9.3 | 13 | 3 |
| try | .get( | 10 | 16.6 | 22 | 7 |
| try | .is_empty() | 3 | 5.8 | 10 | 2 |
| try | .first() | 2 | 5.8 | 8 | 1 |
| try | .last() | 3 | 7.1 | 10 | 2 |
| try | GenTryFrom(Ok::< | 3 | 7.9 | 13 | 2 |
| try | GenTryWiden(Ok::< | 3 | 7.9 | 18 | 2 |
| try | GenTryWiden(Err::< | 6 | 8.5 | 11 | 4 |

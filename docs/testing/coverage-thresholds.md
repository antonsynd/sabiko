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
2026-12-31, after the comparison operators on the program's types (#117, decision 135):

| test | count | min | mean | max | threshold |
| --- | --- | --- | --- | --- | --- |
| extended_temporaries | extend through a block | 90 | 104.9 | 123 | 67 |
| extended_temporaries | through an `if` | 91 | 104.4 | 118 | 68 |
| extended_temporaries | through a `match` | 53 | 58.9 | 71 | 39 |
| unreachable_patterns | unreachable pattern (default and borrow-clean) | 78 | 107.8 | 137 | 58 |
| mut_ref_locals_to_type_parameters | moved into a type parameter | 4 | 7.8 | 13 | 3 |
| mut_ref_locals_to_type_parameters | reborrowed through an annotated `GenId` | 2 | 6.7 | 11 | 1 |
| 128_bit_integers | i128 | 359 | 366.8 | 384 | 269 |
| 128_bit_integers | u128 | 358 | 365.2 | 375 | 268 |
| 128_bit_integers | the `i128::MIN` literal | 8 | 13.3 | 18 | 6 |
| aggregates_of_references | `[&T; N]` local | 58 | 65.6 | 72 | 43 |
| aggregates_of_references | `&[&T]` local | 34 | 43.5 | 56 | 25 |
| aggregates_of_references | `(&T, U)` local | 63 | 74.1 | 81 | 47 |
| aggregates_of_references | `[&mut T; 2]` local | 108 | 124.3 | 137 | 81 |
| arrays | array type | 458 | 468.0 | 474 | 343 |
| arrays | nested array type | 38 | 50.5 | 64 | 28 |
| arrays | zero-length array | 61 | 74.1 | 86 | 45 |
| arrays | one-element array | 139 | 145.8 | 158 | 104 |
| arrays | length from a constant | 107 | 114.6 | 120 | 80 |
| arrays | slice type | 144 | 156.0 | 176 | 108 |
| arrays | array field | 157 | 166.7 | 183 | 117 |
| arrays | array in a tuple | 45 | 56.8 | 66 | 33 |
| arrays | array in an enum payload | 148 | 159.7 | 173 | 111 |
| arrays | array of an `impl Drop` type | 54 | 65.9 | 79 | 40 |
| arrays | `.len()` | 366 | 387.2 | 400 | 274 |
| arrays | `while i < s.len()` | 15 | 23.0 | 31 | 11 |
| arrays | computed index | 350 | 370.5 | 383 | 262 |
| arrays | element write | 436 | 448.0 | 455 | 327 |
| arrays | element compound assignment | 11 | 15.0 | 20 | 8 |
| arrays | borrow of an element | 179 | 206.3 | 228 | 134 |
| arrays | repeat expression | 434 | 440.9 | 448 | 325 |
| arrays | out-of-bounds-prone index | 160 | 177.3 | 188 | 120 |
| arrays_of_references | index an array of references | 88 | 99.2 | 112 | 66 |
| arrays_of_references | a range of one | 8 | 15.7 | 20 | 6 |
| constant_arrays | constant array | 311 | 323.8 | 339 | 233 |
| constant_arrays | repeat in a constant array | 167 | 185.2 | 204 | 125 |
| constant_arrays | constant array of arrays | 16 | 23.4 | 29 | 12 |
| constant_arrays | constant array of tuples | 28 | 35.4 | 46 | 21 |
| constant_arrays | constant from an element | 142 | 163.1 | 175 | 106 |
| constant_arrays | constant from a length | 120 | 139.5 | 149 | 90 |
| constant_arrays | index of a constant array | 115 | 132.5 | 145 | 86 |
| constant_arrays | length of a constant array | 34 | 40.6 | 47 | 25 |
| constant_arrays | constant array as a value | 10 | 15.7 | 20 | 7 |
| constant_arrays | `swap` | 14 | 24.0 | 34 | 10 |
| constant_arrays | `reverse` | 11 | 18.6 | 30 | 8 |
| constant_arrays | `fill` | 8 | 15.6 | 24 | 6 |
| constant_arrays | `split_at` | 7 | 9.4 | 13 | 5 |
| drop | `impl Drop` | 218 | 233.0 | 253 | 163 |
| enums_and_match | enum | 418 | 433.1 | 442 | 313 |
| enums_and_match | Copy enum | 221 | 229.1 | 240 | 165 |
| enums_and_match | `impl Drop` for an enum | 109 | 117.1 | 131 | 81 |
| enums_and_match | explicit discriminant | 58 | 65.0 | 82 | 43 |
| enums_and_match | `match` statement | 233 | 247.3 | 263 | 174 |
| enums_and_match | `let` = `match` | 7 | 12.3 | 23 | 5 |
| enums_and_match | inline `match` | 264 | 281.1 | 314 | 198 |
| enums_and_match | `if let` | 155 | 177.3 | 198 | 116 |
| enums_and_match | `while let` | 4 | 9.8 | 19 | 3 |
| enums_and_match | `let`-`else` | 104 | 118.0 | 133 | 78 |
| enums_and_match | guard | 121 | 133.1 | 156 | 90 |
| enums_and_match | `ref` binding | 141 | 168.0 | 179 | 105 |
| enums_and_match | `ref mut` binding | 68 | 85.9 | 97 | 51 |
| enums_and_match | `@` binding | 85 | 110.7 | 140 | 63 |
| enums_and_match | range pattern | 305 | 321.0 | 334 | 228 |
| enums_and_match | or-pattern | 136 | 147.2 | 159 | 102 |
| enums_and_match | match on a reference | 205 | 227.3 | 251 | 153 |
| enums_and_match | `impl` block of an enum | 183 | 195.6 | 203 | 137 |
| generic_helpers | `GenId` | 114 | 122.9 | 136 | 85 |
| generic_helpers | `GenId::<T>` | 42 | 55.2 | 73 | 31 |
| generic_helpers | `GenPick` | 100 | 109.1 | 123 | 75 |
| generic_helpers | `GenFirst` | 29 | 36.0 | 44 | 21 |
| generic_helpers | `GenOr(GenOpt::Yes(..), ..)` | 54 | 76.8 | 90 | 40 |
| generic_helpers | `GenOr(GenOpt::No, ..)` | 47 | 56.5 | 62 | 35 |
| generic_helpers | `GenBox` | 80 | 92.7 | 110 | 60 |
| if_let_guards | `if let` guard | 23 | 29.9 | 37 | 17 |
| if_let_guards | one with `&&` | 8 | 13.1 | 23 | 6 |
| let_chains | let chain | 9 | 12.8 | 18 | 6 |
| let_chains | led by a `bool` | 2 | 4.3 | 6 | 1 |
| let_chains | two `let`s | 5 | 8.9 | 15 | 3 |
| let_chains | a `bool` after a `let` | 5 | 8.8 | 14 | 3 |
| methods | impl block | 473 | 479.7 | 485 | 354 |
| methods | method call | 294 | 309.6 | 326 | 220 |
| methods | argument reading the receiver | 240 | 259.3 | 276 | 180 |
| patterns | `&` pattern | 13 | 21.4 | 27 | 9 |
| patterns | `&mut` pattern | 5 | 8.4 | 11 | 3 |
| patterns | half-open range pattern | 28 | 38.5 | 52 | 21 |
| patterns | float pattern | 14 | 20.0 | 29 | 10 |
| patterns | annotated tuple pattern on a reference | 1 | 4.4 | 7 | 1 |
| patterns | annotated `_` | 9 | 11.0 | 15 | 6 |
| references_to_references | `&&T` parameter | 72 | 82.2 | 99 | 54 |
| references_to_references | `&&mut T` parameter | 16 | 24.1 | 36 | 12 |
| references_to_references | `&mut &mut T` parameter | 18 | 25.6 | 33 | 13 |
| references_to_references | `&&str` parameter | 14 | 20.9 | 31 | 10 |
| references_to_references | annotated double reference local | 100 | 122.3 | 141 | 75 |
| references_to_references | `&mut` of a reference local | 46 | 58.4 | 75 | 34 |
| references_to_references | write through `&mut &mut` | 8 | 13.4 | 18 | 6 |
| references_to_references | retarget through `&mut &T` | 65 | 78.6 | 93 | 48 |
| references_to_references | `&&x` argument | 14 | 17.0 | 21 | 10 |
| references_to_references | explicit dereferences of a double reference | 61 | 72.3 | 85 | 45 |
| references_to_references | `let` of a borrowed borrow | 19 | 24.1 | 32 | 14 |
| slice_patterns | slice pattern | 160 | 170.5 | 188 | 120 |
| slice_patterns | every element | 64 | 73.1 | 84 | 48 |
| slice_patterns | `..` at the end | 14 | 20.8 | 27 | 10 |
| slice_patterns | `..` at the start | 7 | 13.2 | 18 | 5 |
| slice_patterns | `..` in the middle | 4 | 10.6 | 18 | 3 |
| slice_patterns | bound rest | 39 | 53.8 | 72 | 29 |
| slice_patterns | `ref mut` rest | 5 | 9.0 | 14 | 3 |
| slice_patterns | variant in a slice pattern | 3 | 8.9 | 15 | 2 |
| strings_and_ranges | `&str` parameter | 82 | 93.5 | 108 | 61 |
| strings_and_ranges | `-> &str` | 17 | 35.0 | 44 | 12 |
| strings_and_ranges | `&str` local | 205 | 226.4 | 253 | 153 |
| strings_and_ranges | escape in a string | 192 | 202.8 | 217 | 144 |
| strings_and_ranges | `a..b` | 244 | 263.1 | 276 | 183 |
| strings_and_ranges | `a..` | 245 | 271.5 | 285 | 183 |
| strings_and_ranges | `..b` | 177 | 194.3 | 209 | 132 |
| strings_and_ranges | `..` | 136 | 153.6 | 167 | 102 |
| strings_and_ranges | `a..=b` | 192 | 205.0 | 215 | 144 |
| strings_and_ranges | `..=b` | 121 | 164.3 | 179 | 90 |
| strings_and_ranges | computed bound | 203 | 228.5 | 252 | 152 |
| strings_and_ranges | bound measuring the base | 190 | 208.7 | 228 | 142 |
| strings_and_ranges | slice of a string literal | 379 | 387.5 | 394 | 284 |
| strings_and_ranges | range of a range | 188 | 194.7 | 210 | 141 |
| strings_and_ranges | `.len()` of a range place | 231 | 244.1 | 261 | 173 |
| strings_and_ranges | `&mut` of a range place | 11 | 20.2 | 29 | 8 |
| strings_and_ranges | element of a range place | 256 | 265.8 | 273 | 192 |
| strings_and_ranges | write through a range place | 4 | 11.1 | 16 | 3 |
| strings_and_ranges | `while i < x[..].len()` | 3 | 6.9 | 14 | 2 |
| strings_and_ranges | string comparison | 99 | 110.0 | 121 | 74 |
| strings_and_ranges | `match` arm of string literals | 5 | 12.5 | 26 | 3 |
| strings_and_ranges | string or-pattern | 62 | 80.5 | 94 | 46 |
| strings_and_ranges | guarded binding of a string | 3 | 5.0 | 9 | 2 |
| strings_and_ranges | `if let` on a string | 34 | 43.4 | 59 | 25 |
| strings_and_ranges | `let`-`else` on a string | 32 | 43.3 | 55 | 24 |
| strings_and_ranges | `while let` on a string | 3 | 6.0 | 10 | 2 |
| strings_and_ranges | `while i < s.len()` over a string | 6 | 12.3 | 19 | 4 |
| strings_and_ranges | shrinking a `&str` | 4 | 9.7 | 14 | 3 |
| prelude | ).unwrap() | 114 | 132.8 | 143 | 85 |
| prelude | ).expect("generated") | 8 | 13.1 | 16 | 6 |
| prelude | ).unwrap_or( | 36 | 55.1 | 65 | 27 |
| prelude | None::< | 45 | 55.2 | 71 | 33 |
| prelude | Ok::< | 29 | 35.6 | 41 | 21 |
| prelude | Err::< | 35 | 39.1 | 47 | 26 |
| prelude | Some(& | 16 | 19.7 | 22 | 12 |
| prelude | > = Some( | 7 | 9.8 | 13 | 5 |
| prelude | > = Ok( | 5 | 9.6 | 13 | 3 |
| trait_helpers | `.Keep()` | 42 | 54.7 | 64 | 31 |
| trait_helpers | `GenKeep::Keep` | 38 | 45.2 | 57 | 28 |
| trait_helpers | `GenKept` | 38 | 46.1 | 55 | 28 |
| trait_helpers | `.KeepRef()` | 16 | 20.8 | 29 | 12 |
| trait_helpers | `.Sign()` | 38 | 44.5 | 52 | 28 |
| trait_helpers | `GenSigns` | 32 | 38.0 | 49 | 24 |
| trait_helpers | a trait constant | 18 | 26.1 | 33 | 13 |
| trait_helpers | `Copy`/`Clone` through a bound | 37 | 44.1 | 52 | 27 |
| trait_helpers | a clone, and a `clone` that prints | 11 | 14.7 | 19 | 8 |
| trait_helpers | `GenAs::<i32>::As` | 7 | 11.7 | 16 | 5 |
| trait_helpers | `GenAsI32` | 6 | 10.2 | 17 | 4 |
| trait_helpers | `GenCompare` | 27 | 36.2 | 44 | 20 |
| trait_helpers | `GenCmp` | 5 | 9.8 | 13 | 3 |
| trait_helpers | an aggregate compared through a bound | 35 | 44.3 | 51 | 26 |
| trait_helpers | an aggregate compared by a method call | 37 | 42.5 | 48 | 27 |
| trait_helpers | an aggregate compared by an operator | 20 | 29.9 | 48 | 15 |
| trait_helpers | one beside an `eq` that prints | 38 | 47.1 | 58 | 28 |
| trait_helpers | a tuple compared with another type | 15 | 24.2 | 34 | 11 |
| trait_helpers | an associated type | 51 | 59.9 | 76 | 38 |
| trait_helpers | an associated type of another | 20 | 24.9 | 34 | 15 |
| trait_helpers | a reference as an associated type | 14 | 20.8 | 31 | 10 |
| try | GenTry(Some( | 7 | 11.7 | 14 | 5 |
| try | GenTry(None::< | 7 | 10.7 | 15 | 5 |
| try | GenTryOk(Ok::< | 8 | 10.5 | 14 | 6 |
| try | GenTryOk(Err::< | 8 | 10.8 | 14 | 6 |
| try | GenTryErr(Err::< | 5 | 8.8 | 15 | 3 |
| try | GenTryKeep(Some( | 5 | 9.4 | 15 | 3 |
| try | GenTryKeep(None::< | 3 | 9.9 | 15 | 2 |
| try | .or(Some( | 12 | 16.8 | 20 | 9 |
| try | .and(Some( | 4 | 9.1 | 14 | 3 |
| try | .xor( | 8 | 14.4 | 20 | 6 |
| try | .ok_or( | 5 | 9.3 | 13 | 3 |
| try | .get( | 7 | 16.6 | 24 | 5 |
| try | .is_empty() | 3 | 6.1 | 12 | 2 |
| try | .first() | 1 | 6.2 | 9 | 1 |
| try | .last() | 3 | 6.6 | 12 | 2 |
| try | GenTryFrom(Ok::< | 3 | 6.9 | 12 | 2 |
| try | GenTryWiden(Ok::< | 2 | 7.1 | 14 | 1 |
| try | GenTryWiden(Err::< | 6 | 8.9 | 11 | 4 |

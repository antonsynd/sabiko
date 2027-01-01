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
2027-01-01, after the arithmetic operators on the program's types (#117, decision 136):

| test | count | min | mean | max | threshold |
| --- | --- | --- | --- | --- | --- |
| extended_temporaries | extend through a block | 91 | 107.4 | 121 | 68 |
| extended_temporaries | through an `if` | 96 | 107.3 | 119 | 72 |
| extended_temporaries | through a `match` | 40 | 56.2 | 72 | 30 |
| unreachable_patterns | unreachable pattern (default and borrow-clean) | 82 | 107.7 | 130 | 61 |
| mut_ref_locals_to_type_parameters | moved into a type parameter | 4 | 7.6 | 11 | 3 |
| mut_ref_locals_to_type_parameters | reborrowed through an annotated `GenId` | 4 | 6.8 | 10 | 3 |
| 128_bit_integers | i128 | 358 | 368.3 | 380 | 268 |
| 128_bit_integers | u128 | 355 | 364.8 | 373 | 266 |
| 128_bit_integers | the `i128::MIN` literal | 7 | 12.0 | 15 | 5 |
| aggregates_of_references | `[&T; N]` local | 45 | 59.2 | 68 | 33 |
| aggregates_of_references | `&[&T]` local | 30 | 41.2 | 53 | 22 |
| aggregates_of_references | `(&T, U)` local | 82 | 97.2 | 109 | 61 |
| aggregates_of_references | `[&mut T; 2]` local | 112 | 124.3 | 149 | 84 |
| arrays | array type | 456 | 466.0 | 471 | 342 |
| arrays | nested array type | 38 | 49.3 | 64 | 28 |
| arrays | zero-length array | 63 | 75.7 | 87 | 47 |
| arrays | one-element array | 136 | 144.0 | 154 | 102 |
| arrays | length from a constant | 107 | 115.3 | 124 | 80 |
| arrays | slice type | 139 | 151.9 | 175 | 104 |
| arrays | array field | 157 | 166.7 | 183 | 117 |
| arrays | array in a tuple | 43 | 57.7 | 69 | 32 |
| arrays | array in an enum payload | 148 | 159.7 | 173 | 111 |
| arrays | array of an `impl Drop` type | 54 | 66.4 | 78 | 40 |
| arrays | `.len()` | 377 | 388.6 | 400 | 282 |
| arrays | `while i < s.len()` | 15 | 22.8 | 31 | 11 |
| arrays | computed index | 357 | 371.4 | 379 | 267 |
| arrays | element write | 434 | 443.6 | 453 | 325 |
| arrays | element compound assignment | 11 | 14.7 | 22 | 8 |
| arrays | borrow of an element | 185 | 203.5 | 223 | 138 |
| arrays | repeat expression | 427 | 436.5 | 448 | 320 |
| arrays | out-of-bounds-prone index | 166 | 177.5 | 193 | 124 |
| arrays_of_references | index an array of references | 87 | 99.7 | 110 | 65 |
| arrays_of_references | a range of one | 7 | 15.8 | 21 | 5 |
| constant_arrays | constant array | 311 | 323.8 | 339 | 233 |
| constant_arrays | repeat in a constant array | 167 | 185.2 | 204 | 125 |
| constant_arrays | constant array of arrays | 16 | 23.4 | 29 | 12 |
| constant_arrays | constant array of tuples | 28 | 35.4 | 46 | 21 |
| constant_arrays | constant from an element | 142 | 163.1 | 175 | 106 |
| constant_arrays | constant from a length | 120 | 139.5 | 149 | 90 |
| constant_arrays | index of a constant array | 116 | 134.6 | 152 | 87 |
| constant_arrays | length of a constant array | 27 | 37.7 | 48 | 20 |
| constant_arrays | constant array as a value | 12 | 15.3 | 21 | 9 |
| constant_arrays | `swap` | 15 | 24.7 | 36 | 11 |
| constant_arrays | `reverse` | 12 | 18.1 | 27 | 9 |
| constant_arrays | `fill` | 10 | 15.1 | 22 | 7 |
| constant_arrays | `split_at` | 4 | 7.4 | 16 | 3 |
| drop | `impl Drop` | 218 | 233.0 | 253 | 163 |
| enums_and_match | enum | 418 | 433.1 | 442 | 313 |
| enums_and_match | Copy enum | 221 | 229.1 | 240 | 165 |
| enums_and_match | `impl Drop` for an enum | 109 | 117.1 | 131 | 81 |
| enums_and_match | explicit discriminant | 58 | 65.0 | 82 | 43 |
| enums_and_match | `match` statement | 229 | 247.6 | 262 | 171 |
| enums_and_match | `let` = `match` | 7 | 12.0 | 23 | 5 |
| enums_and_match | inline `match` | 254 | 282.0 | 312 | 190 |
| enums_and_match | `if let` | 163 | 177.8 | 192 | 122 |
| enums_and_match | `while let` | 4 | 9.6 | 19 | 3 |
| enums_and_match | `let`-`else` | 97 | 116.8 | 136 | 72 |
| enums_and_match | guard | 126 | 133.6 | 143 | 94 |
| enums_and_match | `ref` binding | 149 | 170.7 | 188 | 111 |
| enums_and_match | `ref mut` binding | 75 | 84.8 | 97 | 56 |
| enums_and_match | `@` binding | 86 | 112.5 | 132 | 64 |
| enums_and_match | range pattern | 317 | 326.1 | 339 | 237 |
| enums_and_match | or-pattern | 129 | 144.5 | 162 | 96 |
| enums_and_match | match on a reference | 217 | 230.5 | 255 | 162 |
| enums_and_match | `impl` block of an enum | 183 | 195.6 | 203 | 137 |
| generic_helpers | `GenId` | 110 | 122.7 | 150 | 82 |
| generic_helpers | `GenId::<T>` | 47 | 57.4 | 74 | 35 |
| generic_helpers | `GenPick` | 98 | 107.8 | 117 | 73 |
| generic_helpers | `GenFirst` | 29 | 34.5 | 41 | 21 |
| generic_helpers | `GenOr(GenOpt::Yes(..), ..)` | 50 | 75.1 | 86 | 37 |
| generic_helpers | `GenOr(GenOpt::No, ..)` | 49 | 55.5 | 60 | 36 |
| generic_helpers | `GenBox` | 81 | 92.2 | 107 | 60 |
| if_let_guards | `if let` guard | 26 | 30.0 | 39 | 19 |
| if_let_guards | one with `&&` | 8 | 11.8 | 16 | 6 |
| let_chains | let chain | 9 | 12.7 | 18 | 6 |
| let_chains | led by a `bool` | 2 | 4.3 | 6 | 1 |
| let_chains | two `let`s | 5 | 8.7 | 15 | 3 |
| let_chains | a `bool` after a `let` | 5 | 8.9 | 14 | 3 |
| methods | impl block | 473 | 479.7 | 485 | 354 |
| methods | method call | 294 | 309.6 | 326 | 220 |
| methods | argument reading the receiver | 240 | 259.3 | 276 | 180 |
| patterns | `&` pattern | 16 | 20.8 | 24 | 12 |
| patterns | `&mut` pattern | 5 | 8.5 | 12 | 3 |
| patterns | half-open range pattern | 32 | 40.0 | 49 | 24 |
| patterns | float pattern | 15 | 21.7 | 37 | 11 |
| patterns | annotated tuple pattern on a reference | 2 | 4.7 | 8 | 1 |
| patterns | annotated `_` | 7 | 10.0 | 13 | 5 |
| references_to_references | `&&T` parameter | 72 | 82.2 | 99 | 54 |
| references_to_references | `&&mut T` parameter | 16 | 24.1 | 36 | 12 |
| references_to_references | `&mut &mut T` parameter | 18 | 25.6 | 33 | 13 |
| references_to_references | `&&str` parameter | 14 | 20.9 | 31 | 10 |
| references_to_references | annotated double reference local | 106 | 123.0 | 136 | 79 |
| references_to_references | `&mut` of a reference local | 50 | 57.6 | 69 | 37 |
| references_to_references | write through `&mut &mut` | 8 | 14.1 | 20 | 6 |
| references_to_references | retarget through `&mut &T` | 67 | 81.4 | 90 | 50 |
| references_to_references | `&&x` argument | 11 | 16.3 | 22 | 8 |
| references_to_references | explicit dereferences of a double reference | 63 | 71.0 | 83 | 47 |
| references_to_references | `let` of a borrowed borrow | 16 | 23.9 | 30 | 12 |
| slice_patterns | slice pattern | 157 | 171.2 | 187 | 117 |
| slice_patterns | every element | 62 | 72.1 | 86 | 46 |
| slice_patterns | `..` at the end | 16 | 21.3 | 26 | 12 |
| slice_patterns | `..` at the start | 8 | 13.4 | 20 | 6 |
| slice_patterns | `..` in the middle | 6 | 11.1 | 17 | 4 |
| slice_patterns | bound rest | 38 | 53.3 | 69 | 28 |
| slice_patterns | `ref mut` rest | 6 | 9.3 | 17 | 4 |
| slice_patterns | variant in a slice pattern | 3 | 8.6 | 15 | 2 |
| strings_and_ranges | `&str` parameter | 82 | 93.5 | 108 | 61 |
| strings_and_ranges | `-> &str` | 17 | 35.0 | 44 | 12 |
| strings_and_ranges | `&str` local | 215 | 228.9 | 251 | 161 |
| strings_and_ranges | escape in a string | 190 | 204.3 | 218 | 142 |
| strings_and_ranges | `a..b` | 249 | 266.5 | 276 | 186 |
| strings_and_ranges | `a..` | 244 | 267.0 | 284 | 183 |
| strings_and_ranges | `..b` | 185 | 197.4 | 213 | 138 |
| strings_and_ranges | `..` | 146 | 157.0 | 167 | 109 |
| strings_and_ranges | `a..=b` | 187 | 209.1 | 228 | 140 |
| strings_and_ranges | `..=b` | 139 | 163.6 | 183 | 104 |
| strings_and_ranges | computed bound | 221 | 229.1 | 238 | 165 |
| strings_and_ranges | bound measuring the base | 195 | 208.5 | 222 | 146 |
| strings_and_ranges | slice of a string literal | 378 | 389.6 | 400 | 283 |
| strings_and_ranges | range of a range | 181 | 197.1 | 217 | 135 |
| strings_and_ranges | `.len()` of a range place | 238 | 244.4 | 251 | 178 |
| strings_and_ranges | `&mut` of a range place | 13 | 19.5 | 25 | 9 |
| strings_and_ranges | element of a range place | 256 | 267.5 | 277 | 192 |
| strings_and_ranges | write through a range place | 6 | 11.9 | 17 | 4 |
| strings_and_ranges | `while i < x[..].len()` | 3 | 6.9 | 14 | 2 |
| strings_and_ranges | string comparison | 99 | 110.5 | 121 | 74 |
| strings_and_ranges | `match` arm of string literals | 5 | 12.2 | 25 | 3 |
| strings_and_ranges | string or-pattern | 68 | 77.9 | 90 | 51 |
| strings_and_ranges | guarded binding of a string | 2 | 4.8 | 8 | 1 |
| strings_and_ranges | `if let` on a string | 27 | 44.2 | 54 | 20 |
| strings_and_ranges | `let`-`else` on a string | 30 | 40.6 | 49 | 22 |
| strings_and_ranges | `while let` on a string | 3 | 5.8 | 10 | 2 |
| strings_and_ranges | `while i < s.len()` over a string | 6 | 12.1 | 19 | 4 |
| strings_and_ranges | shrinking a `&str` | 4 | 9.3 | 14 | 3 |
| prelude | ).unwrap() | 108 | 131.1 | 141 | 81 |
| prelude | ).expect("generated") | 11 | 13.6 | 20 | 8 |
| prelude | ).unwrap_or( | 47 | 55.2 | 64 | 35 |
| prelude | None::< | 41 | 56.4 | 67 | 30 |
| prelude | Ok::< | 29 | 35.7 | 44 | 21 |
| prelude | Err::< | 35 | 38.7 | 46 | 26 |
| prelude | Some(& | 13 | 18.7 | 24 | 9 |
| prelude | > = Some( | 6 | 9.3 | 15 | 4 |
| prelude | > = Ok( | 4 | 9.6 | 19 | 3 |
| trait_helpers | `.Keep()` | 39 | 50.2 | 65 | 29 |
| trait_helpers | `GenKeep::Keep` | 27 | 35.5 | 43 | 20 |
| trait_helpers | `GenKept` | 33 | 39.9 | 48 | 24 |
| trait_helpers | `.KeepRef()` | 16 | 22.9 | 29 | 12 |
| trait_helpers | `.Sign()` | 35 | 44.7 | 55 | 26 |
| trait_helpers | `GenSigns` | 30 | 41.4 | 53 | 22 |
| trait_helpers | a trait constant | 17 | 23.4 | 33 | 12 |
| trait_helpers | `Copy`/`Clone` through a bound | 33 | 43.0 | 54 | 24 |
| trait_helpers | a clone, and a `clone` that prints | 8 | 12.9 | 23 | 6 |
| trait_helpers | `GenAs::<i32>::As` | 4 | 9.4 | 15 | 3 |
| trait_helpers | `GenAsI32` | 6 | 9.4 | 13 | 4 |
| trait_helpers | `GenCompare` | 31 | 35.7 | 42 | 23 |
| trait_helpers | `GenCmp` | 8 | 10.7 | 14 | 6 |
| trait_helpers | an aggregate compared through a bound | 29 | 41.3 | 52 | 21 |
| trait_helpers | an aggregate compared by a method call | 36 | 41.9 | 47 | 27 |
| trait_helpers | an aggregate compared by an operator | 20 | 29.5 | 40 | 15 |
| trait_helpers | one beside an `eq` that prints | 37 | 44.9 | 56 | 27 |
| trait_helpers | a tuple compared with another type | 16 | 22.3 | 28 | 12 |
| trait_helpers | an associated type | 32 | 40.1 | 49 | 24 |
| trait_helpers | an associated type of another | 8 | 13.8 | 23 | 6 |
| trait_helpers | a reference as an associated type | 15 | 16.8 | 20 | 11 |
| trait_helpers | `GenNum { .. } + ..` or `-` | 26 | 34.2 | 44 | 19 |
| trait_helpers | `-GenNum { .. }` or `!` | 9 | 13.6 | 20 | 6 |
| trait_helpers | an operator of a type parameter | 90 | 111.9 | 134 | 67 |
| trait_helpers | an operator on a reference | 167 | 178.9 | 197 | 125 |
| try | GenTry(Some( | 10 | 13.0 | 17 | 7 |
| try | GenTry(None::< | 5 | 9.8 | 16 | 3 |
| try | GenTryOk(Ok::< | 5 | 9.3 | 11 | 3 |
| try | GenTryOk(Err::< | 8 | 10.3 | 15 | 6 |
| try | GenTryErr(Err::< | 6 | 8.6 | 15 | 4 |
| try | GenTryKeep(Some( | 4 | 9.3 | 13 | 3 |
| try | GenTryKeep(None::< | 4 | 10.6 | 15 | 3 |
| try | .or(Some( | 13 | 18.6 | 24 | 9 |
| try | .and(Some( | 7 | 9.7 | 15 | 5 |
| try | .xor( | 10 | 14.5 | 18 | 7 |
| try | .ok_or( | 4 | 8.7 | 14 | 3 |
| try | .get( | 9 | 15.2 | 22 | 6 |
| try | .is_empty() | 3 | 5.3 | 8 | 2 |
| try | .first() | 3 | 5.6 | 9 | 2 |
| try | .last() | 3 | 5.2 | 8 | 2 |
| try | GenTryFrom(Ok::< | 3 | 7.4 | 13 | 2 |
| try | GenTryWiden(Ok::< | 2 | 7.4 | 13 | 1 |
| try | GenTryWiden(Err::< | 7 | 8.4 | 11 | 5 |

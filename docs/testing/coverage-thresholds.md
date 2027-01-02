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
2027-01-02, after associated types in bounds (#117, decision 138):

| test | count | min | mean | max | threshold |
| --- | --- | --- | --- | --- | --- |
| extended_temporaries | extend through a block | 88 | 104.6 | 115 | 66 |
| extended_temporaries | through an `if` | 92 | 105.5 | 120 | 69 |
| extended_temporaries | through a `match` | 38 | 58.2 | 73 | 28 |
| unreachable_patterns | unreachable pattern (default and borrow-clean) | 79 | 106.6 | 133 | 59 |
| mut_ref_locals_to_type_parameters | moved into a type parameter | 5 | 8.1 | 11 | 3 |
| mut_ref_locals_to_type_parameters | reborrowed through an annotated `GenId` | 4 | 6.8 | 9 | 3 |
| 128_bit_integers | i128 | 359 | 369.0 | 381 | 269 |
| 128_bit_integers | u128 | 355 | 364.1 | 372 | 266 |
| 128_bit_integers | the `i128::MIN` literal | 7 | 11.3 | 16 | 5 |
| aggregates_of_references | `[&T; N]` local | 52 | 62.3 | 72 | 39 |
| aggregates_of_references | `&[&T]` local | 32 | 42.6 | 55 | 24 |
| aggregates_of_references | `(&T, U)` local | 91 | 97.5 | 105 | 68 |
| aggregates_of_references | `[&mut T; 2]` local | 100 | 120.6 | 143 | 75 |
| arrays | array type | 459 | 465.3 | 474 | 344 |
| arrays | nested array type | 38 | 49.6 | 64 | 28 |
| arrays | zero-length array | 66 | 75.5 | 86 | 49 |
| arrays | one-element array | 137 | 146.5 | 159 | 102 |
| arrays | length from a constant | 107 | 114.5 | 126 | 80 |
| arrays | slice type | 134 | 152.2 | 178 | 100 |
| arrays | array field | 157 | 166.7 | 183 | 117 |
| arrays | array in a tuple | 41 | 57.6 | 70 | 30 |
| arrays | array in an enum payload | 148 | 159.7 | 173 | 111 |
| arrays | array of an `impl Drop` type | 54 | 66.2 | 78 | 40 |
| arrays | `.len()` | 376 | 389.4 | 400 | 282 |
| arrays | `while i < s.len()` | 15 | 22.8 | 31 | 11 |
| arrays | computed index | 356 | 369.8 | 388 | 267 |
| arrays | element write | 434 | 444.1 | 454 | 325 |
| arrays | element compound assignment | 10 | 17.5 | 23 | 7 |
| arrays | borrow of an element | 186 | 204.7 | 233 | 139 |
| arrays | repeat expression | 426 | 435.7 | 447 | 319 |
| arrays | out-of-bounds-prone index | 165 | 174.2 | 182 | 123 |
| arrays_of_references | index an array of references | 90 | 99.8 | 111 | 67 |
| arrays_of_references | a range of one | 13 | 16.4 | 21 | 9 |
| constant_arrays | constant array | 311 | 323.8 | 339 | 233 |
| constant_arrays | repeat in a constant array | 167 | 185.2 | 204 | 125 |
| constant_arrays | constant array of arrays | 16 | 23.4 | 29 | 12 |
| constant_arrays | constant array of tuples | 28 | 35.4 | 46 | 21 |
| constant_arrays | constant from an element | 142 | 163.1 | 175 | 106 |
| constant_arrays | constant from a length | 120 | 139.5 | 149 | 90 |
| constant_arrays | index of a constant array | 124 | 135.7 | 154 | 93 |
| constant_arrays | length of a constant array | 27 | 38.0 | 45 | 20 |
| constant_arrays | constant array as a value | 14 | 16.0 | 21 | 10 |
| constant_arrays | `swap` | 16 | 25.3 | 37 | 12 |
| constant_arrays | `reverse` | 13 | 17.4 | 25 | 9 |
| constant_arrays | `fill` | 8 | 13.1 | 23 | 6 |
| constant_arrays | `split_at` | 3 | 8.1 | 13 | 2 |
| drop | `impl Drop` | 218 | 233.0 | 253 | 163 |
| enums_and_match | enum | 418 | 433.1 | 442 | 313 |
| enums_and_match | Copy enum | 221 | 229.1 | 240 | 165 |
| enums_and_match | `impl Drop` for an enum | 109 | 117.1 | 131 | 81 |
| enums_and_match | explicit discriminant | 58 | 65.0 | 82 | 43 |
| enums_and_match | `match` statement | 233 | 248.3 | 265 | 174 |
| enums_and_match | `let` = `match` | 7 | 12.0 | 23 | 5 |
| enums_and_match | inline `match` | 255 | 278.7 | 316 | 191 |
| enums_and_match | `if let` | 169 | 180.3 | 196 | 126 |
| enums_and_match | `while let` | 4 | 9.6 | 19 | 3 |
| enums_and_match | `let`-`else` | 97 | 115.1 | 137 | 72 |
| enums_and_match | guard | 124 | 133.8 | 144 | 93 |
| enums_and_match | `ref` binding | 159 | 171.5 | 184 | 119 |
| enums_and_match | `ref mut` binding | 74 | 84.9 | 95 | 55 |
| enums_and_match | `@` binding | 95 | 113.0 | 132 | 71 |
| enums_and_match | range pattern | 313 | 325.0 | 339 | 234 |
| enums_and_match | or-pattern | 126 | 143.7 | 172 | 94 |
| enums_and_match | match on a reference | 214 | 229.1 | 254 | 160 |
| enums_and_match | `impl` block of an enum | 183 | 195.6 | 203 | 137 |
| generic_helpers | `GenId` | 109 | 120.8 | 148 | 81 |
| generic_helpers | `GenId::<T>` | 44 | 57.8 | 76 | 33 |
| generic_helpers | `GenPick` | 94 | 106.3 | 119 | 70 |
| generic_helpers | `GenFirst` | 29 | 36.1 | 41 | 21 |
| generic_helpers | `GenOr(GenOpt::Yes(..), ..)` | 46 | 74.2 | 89 | 34 |
| generic_helpers | `GenOr(GenOpt::No, ..)` | 46 | 55.8 | 62 | 34 |
| generic_helpers | `GenBox` | 83 | 91.9 | 110 | 62 |
| if_let_guards | `if let` guard | 25 | 30.6 | 35 | 18 |
| if_let_guards | one with `&&` | 9 | 12.9 | 17 | 6 |
| let_chains | let chain | 9 | 12.8 | 19 | 6 |
| let_chains | led by a `bool` | 2 | 4.3 | 6 | 1 |
| let_chains | two `let`s | 5 | 8.7 | 15 | 3 |
| let_chains | a `bool` after a `let` | 5 | 9.0 | 15 | 3 |
| methods | impl block | 473 | 479.7 | 485 | 354 |
| methods | method call | 294 | 309.6 | 326 | 220 |
| methods | argument reading the receiver | 240 | 259.3 | 276 | 180 |
| patterns | `&` pattern | 17 | 21.6 | 25 | 12 |
| patterns | `&mut` pattern | 3 | 8.6 | 12 | 2 |
| patterns | half-open range pattern | 28 | 39.4 | 47 | 21 |
| patterns | float pattern | 14 | 20.3 | 32 | 10 |
| patterns | annotated tuple pattern on a reference | 2 | 4.9 | 9 | 1 |
| patterns | annotated `_` | 6 | 11.1 | 15 | 4 |
| references_to_references | `&&T` parameter | 72 | 82.2 | 99 | 54 |
| references_to_references | `&&mut T` parameter | 16 | 24.1 | 36 | 12 |
| references_to_references | `&mut &mut T` parameter | 18 | 25.6 | 33 | 13 |
| references_to_references | `&&str` parameter | 14 | 20.9 | 31 | 10 |
| references_to_references | annotated double reference local | 101 | 123.3 | 139 | 75 |
| references_to_references | `&mut` of a reference local | 50 | 58.0 | 70 | 37 |
| references_to_references | write through `&mut &mut` | 9 | 13.7 | 20 | 6 |
| references_to_references | retarget through `&mut &T` | 69 | 82.3 | 99 | 51 |
| references_to_references | `&&x` argument | 11 | 15.2 | 20 | 8 |
| references_to_references | explicit dereferences of a double reference | 62 | 71.7 | 83 | 46 |
| references_to_references | `let` of a borrowed borrow | 16 | 24.6 | 30 | 12 |
| slice_patterns | slice pattern | 152 | 169.7 | 187 | 114 |
| slice_patterns | every element | 61 | 71.7 | 79 | 45 |
| slice_patterns | `..` at the end | 16 | 20.0 | 27 | 12 |
| slice_patterns | `..` at the start | 9 | 12.9 | 16 | 6 |
| slice_patterns | `..` in the middle | 7 | 11.6 | 18 | 5 |
| slice_patterns | bound rest | 43 | 53.6 | 72 | 32 |
| slice_patterns | `ref mut` rest | 6 | 9.6 | 18 | 4 |
| slice_patterns | variant in a slice pattern | 2 | 8.3 | 14 | 1 |
| strings_and_ranges | `&str` parameter | 82 | 93.5 | 108 | 61 |
| strings_and_ranges | `-> &str` | 17 | 35.0 | 44 | 12 |
| strings_and_ranges | `&str` local | 209 | 225.8 | 241 | 156 |
| strings_and_ranges | escape in a string | 191 | 202.7 | 219 | 143 |
| strings_and_ranges | `a..b` | 253 | 266.7 | 280 | 189 |
| strings_and_ranges | `a..` | 256 | 267.3 | 276 | 192 |
| strings_and_ranges | `..b` | 178 | 195.9 | 223 | 133 |
| strings_and_ranges | `..` | 138 | 152.7 | 159 | 103 |
| strings_and_ranges | `a..=b` | 186 | 206.7 | 220 | 139 |
| strings_and_ranges | `..=b` | 127 | 161.5 | 179 | 95 |
| strings_and_ranges | computed bound | 217 | 228.5 | 239 | 162 |
| strings_and_ranges | bound measuring the base | 191 | 206.6 | 221 | 143 |
| strings_and_ranges | slice of a string literal | 378 | 391.0 | 406 | 283 |
| strings_and_ranges | range of a range | 186 | 196.4 | 215 | 139 |
| strings_and_ranges | `.len()` of a range place | 233 | 246.6 | 267 | 174 |
| strings_and_ranges | `&mut` of a range place | 14 | 20.0 | 25 | 10 |
| strings_and_ranges | element of a range place | 258 | 268.6 | 286 | 193 |
| strings_and_ranges | write through a range place | 5 | 11.8 | 18 | 3 |
| strings_and_ranges | `while i < x[..].len()` | 3 | 6.9 | 14 | 2 |
| strings_and_ranges | string comparison | 99 | 109.9 | 120 | 74 |
| strings_and_ranges | `match` arm of string literals | 5 | 12.2 | 25 | 3 |
| strings_and_ranges | string or-pattern | 60 | 76.5 | 100 | 45 |
| strings_and_ranges | guarded binding of a string | 2 | 4.8 | 8 | 1 |
| strings_and_ranges | `if let` on a string | 33 | 42.9 | 51 | 24 |
| strings_and_ranges | `let`-`else` on a string | 30 | 40.5 | 50 | 22 |
| strings_and_ranges | `while let` on a string | 3 | 5.8 | 10 | 2 |
| strings_and_ranges | `while i < s.len()` over a string | 6 | 12.1 | 19 | 4 |
| strings_and_ranges | shrinking a `&str` | 4 | 9.3 | 14 | 3 |
| prelude | ).unwrap() | 108 | 131.5 | 142 | 81 |
| prelude | ).expect("generated") | 9 | 12.4 | 16 | 6 |
| prelude | ).unwrap_or( | 47 | 56.1 | 64 | 35 |
| prelude | None::< | 43 | 58.1 | 72 | 32 |
| prelude | Ok::< | 31 | 36.4 | 41 | 23 |
| prelude | Err::< | 33 | 38.0 | 43 | 24 |
| prelude | Some(& | 13 | 18.1 | 25 | 9 |
| prelude | > = Some( | 6 | 9.8 | 17 | 4 |
| prelude | > = Ok( | 6 | 8.9 | 13 | 4 |
| trait_helpers | `.Keep()` | 38 | 47.6 | 58 | 28 |
| trait_helpers | `GenKeep::Keep` | 31 | 36.9 | 43 | 23 |
| trait_helpers | `GenKept` | 31 | 39.2 | 47 | 23 |
| trait_helpers | `.KeepRef()` | 16 | 23.9 | 30 | 12 |
| trait_helpers | `.Sign()` | 37 | 43.9 | 50 | 27 |
| trait_helpers | `GenSigns` | 35 | 42.9 | 57 | 26 |
| trait_helpers | a trait constant | 17 | 22.3 | 28 | 12 |
| trait_helpers | `Copy`/`Clone` through a bound | 29 | 42.1 | 52 | 21 |
| trait_helpers | a clone, and a `clone` that prints | 9 | 13.0 | 25 | 6 |
| trait_helpers | `GenAs::<i32>::As` | 7 | 10.8 | 15 | 5 |
| trait_helpers | `GenAsI32` | 7 | 10.6 | 17 | 5 |
| trait_helpers | `GenCompare` | 24 | 36.1 | 47 | 18 |
| trait_helpers | `GenCmp` | 7 | 9.3 | 13 | 5 |
| trait_helpers | an aggregate compared through a bound | 35 | 44.4 | 50 | 26 |
| trait_helpers | an aggregate compared by a method call | 36 | 43.2 | 50 | 27 |
| trait_helpers | an aggregate compared by an operator | 24 | 31.7 | 41 | 18 |
| trait_helpers | one beside an `eq` that prints | 37 | 45.9 | 52 | 27 |
| trait_helpers | a tuple compared with another type | 14 | 22.3 | 29 | 10 |
| trait_helpers | an associated type | 28 | 40.1 | 49 | 21 |
| trait_helpers | an associated type of another | 5 | 11.0 | 19 | 3 |
| trait_helpers | a reference as an associated type | 14 | 16.6 | 21 | 10 |
| trait_helpers | `GenNum { .. } + ..` or `-` | 16 | 25.0 | 30 | 12 |
| trait_helpers | `-GenNum { .. }` or `!` | 7 | 11.7 | 19 | 5 |
| trait_helpers | an operator of a type parameter | 98 | 111.2 | 122 | 73 |
| trait_helpers | an operator on a reference | 165 | 177.8 | 190 | 123 |
| trait_helpers | `s += (n,)` of a struct | 5 | 9.4 | 13 | 3 |
| trait_helpers | `p += &e` of a primitive | 14 | 20.7 | 25 | 10 |
| trait_helpers | `g += e` of a local `GenNum` | 5 | 10.2 | 13 | 3 |
| trait_helpers | an associated type a bound says | 9 | 14.3 | 18 | 6 |
| trait_helpers | one that a block's bound says | 2 | 4.3 | 7 | 1 |
| trait_helpers | an operator's `Output` a bound says | 29 | 36.6 | 43 | 21 |
| try | GenTry(Some( | 10 | 13.2 | 16 | 7 |
| try | GenTry(None::< | 6 | 10.6 | 15 | 4 |
| try | GenTryOk(Ok::< | 6 | 10.4 | 13 | 4 |
| try | GenTryOk(Err::< | 6 | 10.2 | 17 | 4 |
| try | GenTryErr(Err::< | 3 | 8.7 | 15 | 2 |
| try | GenTryKeep(Some( | 5 | 10.6 | 16 | 3 |
| try | GenTryKeep(None::< | 7 | 11.4 | 15 | 5 |
| try | .or(Some( | 13 | 18.0 | 24 | 9 |
| try | .and(Some( | 7 | 10.5 | 14 | 5 |
| try | .xor( | 9 | 15.2 | 22 | 6 |
| try | .ok_or( | 5 | 8.3 | 12 | 3 |
| try | .get( | 8 | 14.7 | 19 | 6 |
| try | .is_empty() | 3 | 5.8 | 9 | 2 |
| try | .first() | 4 | 6.1 | 8 | 3 |
| try | .last() | 4 | 6.2 | 8 | 3 |
| try | GenTryFrom(Ok::< | 3 | 7.4 | 12 | 2 |
| try | GenTryWiden(Ok::< | 3 | 7.1 | 12 | 2 |
| try | GenTryWiden(Err::< | 6 | 8.6 | 12 | 4 |

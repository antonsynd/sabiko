# Phase 1: Front end (lexer, parser, AST, diagnostics)

Part of [PLAN.md](../PLAN.md).

Language subset
- Items: `fn`, `struct` (named fields), `const`.
- Statements: `let`, `let mut`, assignment, expression statements, blocks.
- Expressions: integer/float/bool/char/string literals, arithmetic/comparison/logical
  operators, calls, `if`/`else`, `while`, `loop`, `break`, `continue`, `return`,
  struct literals, field access, `&e`, `&mut e`, `*e`, parenthesised, casts (`as`).
- Types: `i8..i64`, `u8..u64`, `isize`, `usize`, `f32`, `f64`, `bool`, `char`, `()`,
  named types, `&T`, `&mut T`.
- Comments, attributes (`#[...]`) parsed and stored for later phases.

Work
- `logos` lexer with spans; error recovery tokens.
- Recursive-descent parser with panic-mode recovery at statement/item boundaries so one
  error does not hide the rest.
- Diagnostics: stable error codes, primary/secondary labels, notes, `--error-format=json`.

Verification
- Lexer unit tests per token class; `cargo fuzz` target: lexer+parser never panic on
  arbitrary bytes.
- Parser snapshot tests (`insta`) of pretty-printed AST for every grammar production.
- Round-trip property: `parse(pretty(parse(src))) == parse(src)` with `proptest`
  generated programs.
- UI tests for syntax errors with expected `.stderr`.

## Status: complete (2026-10-19)

Status (2026-10-19): **complete.** Crates `sabiko_span`, `sabiko_diagnostics`,
`sabiko_lexer`, `sabiko_ast`, `sabiko_parser`, `sabiko_driver` and the `sabikoc` CLI
(`--emit=tokens|ast|pretty`, `--error-format=human|json`). Test layers in place: lexer and
parser unit tests, `insta` snapshots over `crates/sabiko_parser/tests/fixtures`, the
pretty-print/parse round-trip property (strips `Paren` nodes; normalises the two
rustc rules below), a no-panic property over random text and token soup, the UI harness
with `//~ ERROR` annotations and golden `.stderr` files under `tests/ui/parse`, and a
libFuzzer target in `fuzz/` (needs nightly; the nightly workflow runs it). Decisions made while
implementing, all matching rustc: a block-like expression at statement start ends the
statement (so `{ a } - 1` is two statements, `{ a }.Foo()` one); a block-like statement
absorbs a following lone `;`; `break` does not take a `{` operand inside conditions
(`return` does: the update of 2026-12-23 below, #198); an unterminated string or block
comment is fatal for the file. Everything
rustc accepts that Sabiko does not yet implement is a dedicated `E0107` diagnostic naming
the phase that will add it. Identifiers are ASCII-only for now.
A post-implementation code review found ten issues, all fixed with regression tests:
a parser hang on stray `)`/`]` (recovery now always makes progress and skips a broken
construct to its own closer), struct literals wrongly rejected inside `[]` in conditions,
`x as i32 < y` (rustc-style diagnostic; the printer parenthesises the cast), `t.0.1`
tokenisation, a leading BOM, CRLF line continuations in strings, sign-prefixed hex
escapes, a leaking diagnostics source cache, the CLI counting warnings as errors, and
an unversioned toolchain download cache.

## Spaces between tuple indices in the pretty printer (#237, decision 113)

Update (2026-12-23), spaces between tuple indices in the pretty printer (#237, decision 113;
the 2026-11-27 nightly's `parse` fuzz target): `(t).0 .0b1` was printed as `(t).0.0b1`,
which lexes as the float `0.0` and the identifier `b1` and does not parse. The parser agrees
with rustc on both spellings; the printer glued any two tuple indices, which is only right
when both are plain decimal (`t.0.1`). It now keeps the space before or after an index in
another base (`t.0 .0x1`, and `t.0x1 .0`, which rustc would otherwise read as a hexadecimal
float). Tests: `tuple_index_spacing_roundtrips` pins the printed text, the round-trip
generator draws `0x1` and `0b1` as field names, `field_chains_round_trip` writes chains of
field accesses with and without spaces, and `corpus_round_trips` holds every `.sabi` the
fuzz targets are seeded with to the `parse` target's property, with the reproducer in
`tests/ui/parse/ok_tuple_field_access.sabi`. Not changed: Sabiko's lexer reads `0x1.0` as an
integer and a field access where rustc reports a hexadecimal float literal (#238; both
compilers reject every such program).

## Jumps in conditions (#198, decision 115)

Update (2026-12-23), jumps in conditions (#198, decision 115): the parser gave no `{` to a
`break` or a `return` in an `if`/`while` condition or a match scrutinee, which is rustc's
rule for `break` only. `if i == return {}` was accepted (rustc: "expected `{`", the block
is the operand), and `match return {} { .. }` rejected. rustc's table, which the parser now
follows: `return` takes whatever can begin an expression, a `{` included; `break` leaves a
`{` to the body where struct literals are restricted; the operand of either is parsed with
no restriction (rustc's `parse_expr`), so in it a struct literal is bare (`if break S { X:
1 } {}`), a path before a `{` is a struct literal's (`if break n {}` has no body, `self {}`
included, which names no struct: E0201 for rustc's E0574), a `break` takes a `{` (`if
return break {} {}`) and `let` is not an expression. A match guard restricts nothing, and
neither does the scrutinee of a `let` in one (`p if let S { X: 1 } = S { X: n } =>`, which
was E0100). The printer parenthesises a condition or scrutinee whose end would take the
`{` after it (`if (return) {}`, `match (break n) {}`, `if (return break) {}`) and no longer
one whose jump operand holds a struct literal. Tests: `tests/differential/jumps/` (rustc's
verdicts, the `rej_` ones with both compilers' codes), `let_chains/
ok_guard_let_struct_literal_scrutinee.sabi`, `run/control/jump_operands_in_conditions.sabi`
(the operand block runs, the body does not), `tests/ui/parse/jump_operand_in_condition.sabi`
and its `ok_` twin, the parser's `jump_operands_in_conditions` (tree shapes) and the
round-trip test `jumps_ending_a_condition_roundtrip` (printed text); the round-trip property
found the path case at 30,000 cases. `tests/ui/borrowck/ok_never_condition.sabi` relied on
the old reading and now parenthesises its jumps. Not changed: loop labels are still E0107
(rustc gives `break 'a` no `{` in a condition either); an unlabelled `break` in the
condition of a `while` inside another loop is accepted where rustc reports E0590 (#254),
and that gap now takes in a bare struct literal operand, `loop { while break S { X: 1 } {}
}`, which was E0108 before (the right verdict for the wrong reason);
`match (return) { Some(_) => .. }` leaves `Option`'s argument open where rustc reports
E0282 (#255).

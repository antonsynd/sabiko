# Lexical structure and syntax

Part of [SPEC.md](../SPEC.md).

## 1. Lexical structure

Implemented by `sabiko_lexer`, after Rust's rules; the known differences are named here.

- Source files are UTF-8. Spaces, tabs, line feeds, carriage returns and form feeds
  separate tokens and mean nothing else.
- Comments: `//` to the end of the line, and `/* .. */`, which nests. `///` is a doc
  comment for the item after it and `//!` one for the enclosing item; `////` is an ordinary
  comment.
- Identifiers are ASCII: a letter, or `_` and at least one more character, then letters,
  digits and `_`. Any other character outside a string, a character literal or a comment is
  E0001 (Rust allows Unicode identifiers). There are no raw identifiers (`r#name`).
- Naming: PascalCase for items, fields and variants, camelCase for locals and parameters.
  This is a convention, not a rule of the compiler.
- Keywords: `as`, `break`, `const`, `continue`, `crate`, `dyn`, `else`, `enum`, `extern`,
  `false`, `fn`, `for`, `if`, `impl`, `in`, `let`, `loop`, `match`, `mod`, `mut`, `pub`,
  `ref`, `return`, `self`, `Self`, `static`, `struct`, `super`, `trait`, `true`, `type`,
  `unsafe`, `use`, `where`, `while` and `_`. Those of features not supported yet are
  reserved.
- Integer literals: decimal, `0x`, `0o` and `0b`, with `_` between digits and an optional
  type suffix (`1_000u32`, `0xFFi64`).
- Float literals: `1.5`, `2e10`, `1.5e-3`, with an optional `f32` or `f64` suffix, which a
  number without a point may have too (`1f64`).
- String literals `".."` may span lines; a `\` at the end of a line skips the line break
  and the white space after it. A character literal `'x'` is one UTF-16 code unit
  (decision 31): a character above U+FFFF is E0318. Escapes in both: `\n`, `\r`, `\t`,
  `\\`, `\0`, `\'`, `\"`, `\x41` and `\u{1F600}`. There are no raw, byte or C strings.
- Known differences from rustc's lexer: #238, #245 (`1.` is not a float), #246, #247 and
  #343 (Rust's other reserved words, `async` and `try` among them, are identifiers; `/** ..
  */` and `/*! .. */` are ordinary comments; a vertical tab is E0001).

## 2. Syntax

- Items: `fn`, `struct`, `enum`, `trait`, `impl` and `const`. `mod`, `use`, `extern`,
  `static` and `type` items are E0107
- Outer attributes as in Rust: `#[path]`, `#[path(tokens)]` (or `[...]`, `{...}`) and
  `#[path = tokens]`, with delimiters that nest and match (E0100 otherwise); only
  `derive` of `Copy`, `Clone`, `PartialEq`, `Eq`, `PartialOrd` and `Ord` is interpreted so
  far (decisions 86, 122 and 131; another trait is E0107)
- Inherent `impl` blocks (Phase 5, #7): `impl Type { fn ... }`, any number per type,
  before or after the struct. The members are functions and constants (`const N: i32 =
  4;`, #48), with attributes, doc comments and `pub` as on items; a function member may
  take `self`, `mut self`, `&self` or `&mut self` as its first parameter (a method). A
  `self` parameter outside an `impl` block, or not first, is E0110. Not yet supported
  (E0107): `self: Type`, `&'a self`; and, unstable in Rust, associated types here
- Traits (Phase 6, #116, decision 84): `trait Name: Super1 + Super2 { fn Required(&self)
  -> T; fn Provided(&self) { .. } }`, whose members are methods and associated
  functions, required (no body, `;`) or provided (a body), each with any receiver and
  generic parameters of its own; and `impl<T: B> Name for Type where T: C { .. }`, whose
  members are the trait's methods, constants and associated types. A required method's parameters are
  `name: Type` or `_: Type`: any other pattern, `mut name` and a parenthesised `(name)`
  included, is E0115, and so is the receiver `mut self` (rustc's E0642 and its lint
  `patterns_in_fns_without_body`, decision 109). A trait may declare associated constants
  (#116, decision 85), required (`const N: u32;`) or provided (`const N: u32 = 4;`); a
  constant elsewhere needs its value (E0100, rustc's "free constant item without body").
  A trait may be generic (#117, decision 95): `trait From<T>`, `trait Add<Rhs = Self>`,
  with defaults only on a trait's parameters (elsewhere E0107), trailing (E0114), and no bounds on them
  (E0107); `?Sized` and lifetime bounds are E0107. A trait may declare associated types
  (#117, decision 125), `type Item;`, which each `impl` block gives, `type Item = T;`
  (§11); a bound, a `where` clause, generic parameters or a default on one are E0107.
  `Clone`, `Copy` and `Drop` are traits the compiler defines (§11.2), `From` and `Into`
  the `core` prelude, and so are the comparison traits (§3)
- Bounds: `T: A + B` on the type parameters of functions and `impl` blocks, and `where
  T: A` clauses on functions and `impl` blocks whose types are type parameters (any
  other type is E0107), with a generic trait's arguments (`T: From<U>`; the parameters
  without a default are required, E0222, rustc's E0107). Bounds on the parameters of a
  struct or an enum are E0107. After a trait's arguments a bound may say what
  its associated types are, `T: Trait<A, Name = U>` (#117, decision 138; an argument after one
  is E0100). `<T as Trait>::Name` paths and `T: Trait<Name: Bound>` are not supported yet
- Paths: `Type::Name` (exactly two segments) names an associated function or constant,
  or a primitive type's associated constant (`i32::MAX`) or prelude function
  (`i32::pow`, decision 117); `Self` (in a
  type, a struct literal, a path or as a unit-struct value) and `self` (a value) begin a
  path like an identifier. In a type, `T::Name` and `Self::Name` name an associated type;
  longer paths are E0107 until modules (Phase 9)
- Generic functions (Phase 6, #114, decision 82): `fn F<T, U>(..)`, free or in an `impl`
  block. Generic arguments may follow any path segment: `F::<i32, _>(..)` (turbofish) in
  expressions and patterns, `Name<A, B>` or `Name::<A, B>` in types and after a cast
  (`x as W<T>`; as in rustc, a `<` there always starts generic arguments), and
  `e.M::<T>(..)` on method calls; a `>>` closes two lists. Generic arguments anywhere
  else are E0223 (rustc's E0109); the wrong number is E0222 (rustc's E0107). Not yet
  supported (E0107): lifetime parameters (Phase 9), `const` parameters and parameter
  defaults
- Generic structs and enums (#115, decision 83): `struct Pair<A, B> { .. }`, `enum
  Opt<T> { .. }`, and `impl<A, B> Pair<A, B> { .. }`, whose parameters must be the
  type's, in order, each once (E0107 otherwise: `impl<T> Pair<T, T>`, `impl Pair<i32,
  bool>`). A type needs its arguments (`Pair<i32, bool>`; `Pair` alone is E0222); an
  expression or pattern may leave them to inference or write them after the type's
  segment (`Pair::<i32, bool> { .. }`, `Opt::<i32>::None`, `Pair::<u8, u8>::New(..)`) or
  the variant's (`Opt::None::<i32>`). Every parameter must be used in a field (E0340,
  rustc's E0392): itself, or as the argument for a parameter that is used
- Method calls `e.Name(args)`; a struct literal may be a receiver outside `if`/`while`
  conditions (`Math { Base: 3 }.Fact(5)`), and `5.Triple()` lexes as `5`, `.`, `Triple`
- The postfix `?` operator (`e?`, #13, decision 93), binding as tightly as a call, field
  access or index (`a.F()?.G`, `*o?` is `*(o?)`)
- Statements and expressions
- Nesting is limited to 256 levels (`sabiko_parser::MAX_NESTING`, clang's default bracket
  depth); deeper input is a fatal E0109, where rustc has no fixed limit. A level is a
  nested expression (parentheses, a block's statement, a call argument, an `else if`), a
  prefix operator, each binary operator or cast of a chain, each postfix call, index or
  field access, or a `&` in a type; `&&` counts twice
- Enums (Phase 5, #8): `enum E { A, B(T, U), C { F: T }, D = 3 }`, generic or not, with the
  same derives and `impl` blocks (also `impl Drop for E`) as structs. Variants are named
  `E::V` or `Self::V`: a unit variant is a value, a tuple variant a constructor `E::V(a,
  b)`, a struct variant a literal `E::V { F: a }`. A struct-like variant's fields take doc
  comments but not `pub` (E0100, rustc's E0449)
- Patterns (#6, #8): `_`; bindings `x`, `mut x`, `ref x`, `ref mut x`, each optionally
  `@ subpattern`; literals (integer, possibly negated, float, `bool`, `char`) and ranges
  `a..=b`, `a..b` and the half-open `a..`, `..=b`, `..b` (#49) whose bounds are literals
  or constants (a local is E0315, rustc's E0080; `a..=` is E0102, rustc's E0586);
  reference patterns `&p` and `&mut p` (#49; `&&p` is two, and a range under `&` needs
  parentheses, `&(0..=5)`, E0100 otherwise as in rustc); paths `E::V`; tuple patterns
  `(p, ..)`, tuple-variant patterns `E::V(p, ..)` and struct patterns `S { F: p, G, ref H,
  .. }` (struct or struct variant), with at most one `..` among the elements (a `..`
  anywhere else, `&..` or a whole pattern `..`, is E0100, rustc's "`..` patterns are not
  allowed here"); or-patterns
  `p | q` (a leading `|` is allowed in a `match` arm and an `if let`); `(p)` is `p`. A lone
  identifier that names a constant or a unit struct compares instead of binding, as in
  rustc; with `mut`, `ref`, `ref mut` or `@` it can only bind, and a binding named like a
  constant, unit struct or unit variant in scope, or like a tuple variant, is E0225
  (rustc's E0530, "let bindings cannot shadow constants"; #139). A string literal pattern matches a `&str` (#10). A top-level or-pattern in a `let`
  or a parameter needs parentheses (E0100, as in rustc). Slice patterns (#45): `[p, q]`,
  with one `..` for any number of elements (a second is E0113), which `x @ ..` binds, only
  there (`(a, x @ ..)` is E0100). A range without an end needs parentheses among the
  elements (`[(1..), a]`; E0107 without, rustc's unstable half-open ranges in slices)
- `match e { p if guard => body, .. }`; the scrutinee may not be a bare struct literal
  (E0108). A block-like arm body needs no comma. `if let p = e { .. } else { .. }`, `while
  let p = e { .. }` and `let p = e else { .. };`. Let chains (edition 2024, #86): the
  condition of an `if` or `while` may join `let p = e` operands and other operands with
  `&&` (`if let Some(x) = a && x > 0 && let Ok(y) = F(x) { .. }`); a `let`'s scrutinee
  binds tighter than `&&` and `||`. A match guard may be one too (`p if let q = e && c =>`,
  #98), whose `let`s bind for the rest of the guard and the arm. A `let` anywhere else
  (under `||`, `!`, parentheses or a comparison, nested in another `let`, or outside a
  condition or guard) is E0102 "expected an expression, found `let` statement", as in
  rustc. The initialiser of a `let`-`else` may
  not end with `}` or be a lazy boolean (E0100)
- `break e` and `return e` take an operand when the next token can begin an expression
  (`return as i32` is a cast of `!`, #50). Where a struct literal may not be bare (an
  `if`/`while` condition, a `let`'s scrutinee in one, a match scrutinee), `break` leaves a
  `{` to the body (`loop { if break {} }`) and `return` takes it as its operand, so `if x
  == return {}` has no body (E0100) and the second block of `if return { 1 } {}` is one
  (#198, decision 115, rustc's rule). The operand of either is parsed with no restriction,
  whatever the jump is in: a struct literal is bare in it (`match return S { X: 1 } {}`), a
  path before a `{` is a struct literal's (`if break n {}` has no body; `self { .. }` is
  one too and names no struct, E0201), a `break` in it takes a `{` (`if return break {}
  {}`), and `let` is not an expression there. A match guard restricts nothing, nor does
  the scrutinee of a `let` in one (`p if let S { X: 1 } = S { X: n } => ..`)
- Types: primitives, references, tuples (`(A,)`, `(A, B)`, ...; `(A)` is `A`), arrays
  `[T; N]`, slices `[T]`, named types, generics
- Arrays and slices (Phase 5, #9): array literals `[a, b, c]` and `[]` (a trailing comma
  is allowed), repeat expressions `[x; N]`, indexing `e[i]` and `e.len()`. The length `N`
  of `[T; N]` and `[x; N]` is a constant expression of its own (rustc's anonymous
  constant)
- Ranges (#10): `a..b`, `a..`, `..b`, `..`, `a..=b` and `..=b`, only as the whole index of
  `e[...]` (`&s[1..3]`, `&mut a[i..]`); the bounds are parsed at the precedence of `||`,
  as in rustc, and `..=` needs an end (E0102). A range anywhere else, a value of type
  `Range<T>` in Rust, is E0107 (#45)
- Tuple expressions `(a,)`, `(a, b)`; `(e)` is a parenthesised expression. Element access
  `t.0` takes a decimal index as written; `t.0.1` (lexed as `t`, `.`, the float `0.1`) is
  two accesses, as in rustc, and a suffixed index (`t.0u8`) is a syntax error (E0100)

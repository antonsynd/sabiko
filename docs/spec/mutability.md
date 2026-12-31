# Mutability

Part of [SPEC.md](../SPEC.md).

## 11.3 Mutability

Checked on the MIR by `sabiko_borrowck` (E0400–E0405):

- A binding declared without `mut` is assigned at most once: its initialiser, or one
  deferred assignment on each path (E0400 otherwise). Reading a binding that may not have
  been assigned on every path is E0405.
- A pattern's bindings are separate locals: in `let (a, mut b) = t;` only `b` is
  mutable. Tuple elements are fields: everything below about `p.X` holds for `t.0`, and
  array elements likewise for `a[i]` (#9): writing or `&mut`-borrowing an element needs a
  `mut` array (E0401, E0402), an element of a slice behind `&[T]` is never writable
  (E0403, E0404) and one behind `&mut [T]` always is, whatever the binding. Writing an
  element of an array that may not be initialised is E0405.
- Field mutability follows the binding: `p.X = 1` and `&mut p.X` require `p` to be
  declared `mut` (E0401, E0402). A `mut` binding allows assignment and `&mut` borrows of
  itself and of any field.
- Through `&T` nothing is mutable: assigning to `*r` or `r.X`, or taking `&mut` of them, is
  rejected whatever the binding's mutability (E0403, E0404).
- Through `&mut T` the target is mutable regardless of whether the reference binding
  itself is `mut`: `*r = 1` and `&mut r.X` are fine for `r: &mut T`.
- A method's receiver follows the same rules: `p.Inc()` with `Inc(&mut self)` borrows `p`
  mutably, so `p` must be `mut` (E0402), and through `r: &P` it is E0404. In a method,
  `self` is a parameter: a by-value `self` is immutable unless written `mut self`
  (`self.X = 1` is E0401, `self = ..` E0400); `&self` and `&mut self` make `self` a `&P`
  or `&mut P`.

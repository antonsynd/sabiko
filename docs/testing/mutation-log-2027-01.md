# Mutation log, January 2027

Part of [TESTING.md](../TESTING.md). How the runs work: [mutation testing](mutation-testing.md).
The logs are one record split by date, so "above" can mean an earlier log.

## `sabiko_borrowck` (run 77)

`sabiko_borrowck`, the survivors of nightly run 77 (2027-01-01, mainline 6891148): 647
mutants judged, 602 killed, 45 missed, 93.0% against 93, so one more would have failed the
nightly. 31 had been missed by run 76 too; most of the others are in `loans/facts/drops.rs`,
new with decision 134. A compiler was built with each, and the programs that tell it from
the real one were searched for by hand and with generated programs; rustc 1.99 gave every
program's verdict.

- Killed by differential tests (13):
  - `are_disjoint_elements` (7): which element of a slice a pattern means when one pattern
    counts from the front and the other from the back. New programs, each with two nested
    patterns, borrow the last element twice (`slice_patterns/err_loan_last_and_first`,
    `err_loan_last_and_second`) and a first element that is inside a rest
    (`err_loan_first_and_rest_of_all`); `F31` and `F32` of `ok_loans` have pairs that never
    meet. Six of the mutants accept what rustc rejects.
  - `drops_of_block`'s loop heads (2, the test for a panic edge at one): a value stored
    through a `&mut` before `loop {}` (`drop_liveness/err_stored_then_empty_loop`).
  - `MaybeHoldsValue::apply_terminator` (3): that a call's destination holds a value, where
    the mutants did not drop `let d = Wrap(&x);` at all (`err_call_result_dropped`), and that
    a dropped local holds none. The latter matters only between a drop and a later
    `StorageDead`, as for the element of `[e; 0]` (`ok_empty_repeat_dropped_at_once`). The arm
    was first taken out as redundant, since 18,000 generated functions without such an array
    showed no difference; the review of the change found the false E0410.
  - `link_pattern`'s arm for arrays: an associated type given by a block for `[T; 1]`
    (`assoc_types/err_item_of_an_array`; the mutant: E0900).
- Killed by UI tests (10), since the verdict stays:
  - What the place of a returned borrow is called (3, `borrowck/return_value_referencing`),
    the third label of a loan error (4, `borrowck/drop_labels`), and "associated type" for
    "parameter type" (`borrowck/associated_type_too_short`).
  - A second error, E0410, after the use of a moved value, which is not dropped (2,
    `define_dropped` and `drops_of_block`'s `&&`; the last two functions of `drop_labels`).
- Killed by unit tests (6): the uses of a two-phase borrow's temporary that are a mention, a
  drop or a call's destination (3) and the move paths of a call's destination and a dropped
  place (2), on hand-built bodies, since MIR building makes none of these; and
  `bound_region_links` with fewer generic arguments than parameters.
- Gone with code that did nothing, or only cost or saved a little time (13):
  - `relate_ascribed` walked back from every use of a local to add the relation of an
    annotated `let _` at each point where the local is live. Polonius carries a relation
    on from where the local gets its value, so it is added there alone. 6800 generated
    functions around such a `let` give the same errors without the walk; leaving the
    relation out changes 43 of the first 3200.
  - `cleanup` asked whether a loan is behind a shared reference: a drop reaches no loan
    behind any reference, which `places_conflict` says already.
  - `short_types`' second early return, `parts`' arm for references and associated types,
    `Projector::within`'s test for an associated type, and `OriginClasses::is_empty`.
  - `same_shape`, which compared two region types case by case (3): they are now compared
    as values, with the same origin everywhere. `Params::with_fields`, the option to leave
    the fields out of a region type, had no other use but to count origins, and went (2).
  - `Projector::one`'s `||` and `link_pattern`'s arm for references: a block that writes a
    reference in its header is now refused like one that writes it in the associated type.
    A program cannot have either before lifetimes (E0107; Phase 9), and the prelude's blocks
    that write one give no associated type.
- Equivalent, excluded in `.cargo/mutants.toml` (3):
  - `drop_variable`'s `+` as `*`: the numbers stay distinct but for local 0's, which then is
    that of the return place itself, whose origins are live everywhere anyway.
  - `apply_terminator`'s guard on a drop as `true`: MIR building drops whole locals only.
  - `Projector::one`'s `+ 1` as `* 1`: the type checker has the same recursion limit and
    reports the type (E0275) first.

cargo-mutants 27.1.0 does not apply `exclude_re` to its "delete field" mutants: one that is
equivalent can only go with its code.

The generated programs also compared Sabiko with rustc: of 3200 functions around an annotated
`let _`, rustc rejects 86 lines that Sabiko accepts, all E0506. They are the difference
between NLL and a location-sensitive analysis: `rustc -Zpolonius=legacy` reports exactly the
lines that Sabiko does.

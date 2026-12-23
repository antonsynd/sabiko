//! rustc's match decision tree, built only to learn where a match reads its scrutinee.
//!
//! rustc lowers a `match` (and an irrefutable `let`) to a decision tree
//! (`rustc_mir_build::builder::matches`, `match_candidates`), and where no pattern matched,
//! in the tree's `otherwise` block, reads the whole scrutinee place
//! (`FakeRead(ForMatchedPlace)`) before `unreachable`. No value gets there, but the borrow
//! checker follows every edge of the tree, so a scrutinee moved or uninitialised in part
//! is an error whenever some path reaches that block: after a discriminant switch (which
//! keeps an `otherwise` edge even with every variant listed), a comparison or a range
//! test whose outcomes no remaining candidate takes, or a failed guard, and along the
//! false edges from each candidate to the next one's start (decision 115, #201).
//!
//! Sabiko's candidates are tried one after another (see [`super::matches`]), so its
//! control-flow graph does not have rustc's `otherwise` block. This module builds
//! rustc's tree as a plain graph, without code, from the tests each pattern makes, and
//! answers for each *entry* whether the `otherwise` block is reachable from it through
//! the tree alone:
//!
//! - the start of the match;
//! - each leaf candidate's pre-binding block, through its false edge to the start of the
//!   next leaf;
//! - each guarded leaf's guard failure, which goes on to the candidates after it and
//!   through a false edge to the start of the next leaf.
//!
//! Between two entries only tests run, which change nothing the read checks, and in both
//! compilers a leaf's pre-binding block is reached with any subset of the earlier guards
//! having run and failed. So the state at an entry is the same in Sabiko's graph as in
//! rustc's, and reading the scrutinee from exactly the entries found here gives rustc's
//! verdict.
//!
//! The functions follow rustc's, name by name: `match_candidates`, `select_matched_candidate`,
//! `expand_and_match_or_candidates`, `merge_trivial_subcandidates`,
//! `test_remaining_match_pairs_after_or`, `test_candidates`, `sort_candidates`,
//! `sort_candidate` and the false edges of `lower_match_tree`.

use std::cmp::Ordering;
use std::collections::VecDeque;

use sabiko_ast::NodeId;
use sabiko_resolve::PrimTy;
use sabiko_span::fx::HashMap;
use sabiko_types::{ConstValue, Ty};

use crate::Place;

/// What a refutable pattern asks of its place (rustc's `TestCase`).
#[derive(Clone, Debug)]
pub(super) enum TestCase {
    /// The enum at the place is the variant with this index.
    Variant(usize),
    /// The value equals the constant.
    Constant(ConstValue),
    /// The value is in the range; a missing bound is the type's end.
    Range(Range),
    /// One of the alternatives of the or-pattern `id` matches.
    Or { id: NodeId, alts: Vec<FlatPat> },
}

/// A range pattern's bounds, as rustc's `PatRange` keeps them.
#[derive(Clone, Debug)]
pub(super) struct Range {
    pub(super) lo: Option<ConstValue>,
    pub(super) hi: Option<ConstValue>,
    pub(super) inclusive: bool,
}

/// A refutable pattern at a place, with the tests of its subpatterns, which apply once
/// its own test passed (rustc's `MatchPairTree`).
#[derive(Clone, Debug)]
pub(super) struct MatchPair {
    pub(super) place: Place,
    /// The type of the place.
    pub(super) ty: Ty,
    pub(super) case: TestCase,
    pub(super) subpairs: Vec<MatchPair>,
}

/// The tests of a pattern outside its or-patterns' alternatives (rustc's `FlatPat`).
#[derive(Clone, Debug)]
pub(super) struct FlatPat {
    pub(super) pairs: Vec<MatchPair>,
    /// Whether the pattern, outside its or-patterns' alternatives, binds no name and
    /// ascribes no type (a path with generic arguments rustc must check against the
    /// place). rustc merges the alternatives of an or-pattern only when each is simple.
    pub(super) simple: bool,
}

impl Default for FlatPat {
    fn default() -> Self {
        Self {
            pairs: Vec::new(),
            simple: true,
        }
    }
}

/// Whether rustc's `otherwise` block is reachable from one leaf candidate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Leaf {
    /// From the pre-binding block, through the false edge to the next leaf's start.
    pub(super) pre_binding: bool,
    /// From the guard's failure.
    pub(super) guard_fails: bool,
}

/// The leaf candidates of one arm, by the alternatives of its or-patterns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Leaves {
    /// One leaf: a pattern without or-patterns left, or with one whose alternatives
    /// rustc merged.
    Leaf(Leaf),
    /// The alternatives of the or-pattern with this node, in order.
    Or(NodeId, Vec<Leaves>),
}

impl Leaves {
    /// The leaf of the candidate that takes alternative `alt(id)` of each or-pattern `id`
    /// on its way.
    pub(super) fn leaf(&self, alt: impl Fn(NodeId) -> usize) -> Leaf {
        let mut leaves = self;
        loop {
            match leaves {
                Leaves::Leaf(leaf) => return *leaf,
                Leaves::Or(id, alts) => leaves = &alts[alt(*id)],
            }
        }
    }
}

/// Where rustc's `otherwise` block is reachable from (see the module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Reads {
    /// From the start of the match.
    pub(super) start: bool,
    /// Per arm, from its leaf candidates.
    pub(super) arms: Vec<Leaves>,
}

/// Builds rustc's decision tree for the arms of an exhaustive match (each arm's tests and
/// whether it has a guard) and finds the entries its `otherwise` block is reachable from.
pub(super) fn reads(arms: Vec<(FlatPat, bool)>) -> Reads {
    let mut tree = Tree::default();
    let mut candidates: Vec<Candidate> = arms
        .into_iter()
        .map(|(pat, has_guard)| Candidate::new(pat, has_guard))
        .collect();
    let start = tree.block();
    let otherwise = tree.match_candidates(start, candidates.iter_mut().collect());
    let reaches = tree.reaching(otherwise);
    // The false edges: each leaf's pre-binding block and guard failure go on,
    // imaginarily, to the start of the next leaf. A match's last leaf has none.
    let mut next_start = None;
    let mut arms: Vec<Leaves> = candidates
        .iter()
        .rev()
        .map(|candidate| candidate.leaves(&reaches, &mut next_start))
        .collect();
    arms.reverse();
    Reads {
        start: reaches[start],
        arms,
    }
}

/// One arm, or one alternative of an or-pattern of it (rustc's `Candidate`).
#[derive(Debug)]
struct Candidate {
    /// The tests still to make; or-patterns last.
    pairs: Vec<MatchPair>,
    simple: bool,
    has_guard: bool,
    /// The or-pattern expanded here and its alternatives; a leaf has none.
    or: Option<NodeId>,
    subcandidates: Vec<Candidate>,
    /// Where every test passed.
    pre_binding: Option<usize>,
    /// Where the candidates after this one are tried, which a failed guard goes on to.
    otherwise: Option<usize>,
    /// The earliest block from which only this candidate and later ones are reached.
    false_edge_start: Option<usize>,
}

impl Candidate {
    fn new(pat: FlatPat, has_guard: bool) -> Self {
        let mut this = Self {
            pairs: pat.pairs,
            simple: pat.simple,
            has_guard,
            or: None,
            subcandidates: Vec::new(),
            pre_binding: None,
            otherwise: None,
            false_edge_start: None,
        };
        this.sort_pairs();
        this
    }

    /// Or-patterns go last, as rustc keeps them.
    fn sort_pairs(&mut self) {
        self.pairs
            .sort_by_key(|pair| matches!(pair.case, TestCase::Or { .. }));
    }

    fn starts_with_or(&self) -> bool {
        matches!(
            self.pairs.first(),
            Some(MatchPair {
                case: TestCase::Or { .. },
                ..
            })
        )
    }

    /// The `otherwise` block of the last leaf.
    fn last_otherwise(&self) -> Option<usize> {
        match self.subcandidates.last() {
            Some(sub) => sub.last_otherwise(),
            None => self.otherwise,
        }
    }

    /// The leaves of this candidate, visited last to first as rustc sets up its false
    /// edges: `next_start` is the start of the leaf after the one visited, where its
    /// false edges go, and `reaches` says which blocks reach the `otherwise` block.
    fn leaves(&self, reaches: &[bool], next_start: &mut Option<usize>) -> Leaves {
        if let (Some(id), false) = (self.or, self.subcandidates.is_empty()) {
            let mut alts: Vec<Leaves> = self
                .subcandidates
                .iter()
                .rev()
                .map(|sub| sub.leaves(reaches, next_start))
                .collect();
            alts.reverse();
            return Leaves::Or(id, alts);
        }
        let through_false_edge = next_start.is_some_and(|block| reaches[block]);
        let after_guard = self.otherwise.is_some_and(|block| reaches[block]);
        *next_start = self.false_edge_start;
        Leaves::Leaf(Leaf {
            pre_binding: through_false_edge,
            guard_fails: self.has_guard && (after_guard || through_false_edge),
        })
    }
}

/// The test rustc makes for a match pair (its `TestKind`).
#[derive(Debug)]
enum Test {
    /// A switch on an enum's discriminant.
    Switch,
    /// A switch on an integer or a `char`.
    SwitchInt,
    /// A branch on a `bool`.
    If,
    /// A comparison with a constant of another type (a float, a string).
    Eq(ConstValue),
    Range(Range),
}

/// An outcome of a test that candidates are sorted under (rustc's `TestBranch`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Branch {
    Variant(usize),
    /// A switched-on integer or `char`: whether it is negative, and its bits.
    Constant(bool, u128),
    Success,
    Failure,
}

/// The candidates sorted under each outcome of a test so far.
#[derive(Default)]
struct Sorted {
    /// The outcomes, in the order they came up.
    branches: Vec<Branch>,
    /// The outcome of each sorted candidate, as its index in `branches`.
    of_candidate: Vec<usize>,
    index: HashMap<Branch, usize>,
    /// The constants switched on, for the range patterns that follow.
    constants: Vec<ConstValue>,
}

/// The decision tree as a graph: the successors of each block.
#[derive(Default)]
struct Tree {
    successors: Vec<Vec<usize>>,
}

impl Tree {
    fn block(&mut self) -> usize {
        self.successors.push(Vec::new());
        self.successors.len() - 1
    }

    fn goto(&mut self, from: usize, to: usize) {
        self.successors[from].push(to);
    }

    /// Which blocks `target` is reachable from.
    fn reaching(&self, target: usize) -> Vec<bool> {
        let mut predecessors = vec![Vec::new(); self.successors.len()];
        for (from, to) in self.successors.iter().enumerate() {
            for &to in to {
                predecessors[to].push(from);
            }
        }
        let mut reaches = vec![false; self.successors.len()];
        reaches[target] = true;
        let mut work = vec![target];
        while let Some(block) = work.pop() {
            for &from in &predecessors[block] {
                if !std::mem::replace(&mut reaches[from], true) {
                    work.push(from);
                }
            }
        }
        reaches
    }

    /// Lowers `candidates`, tried in order from `start`; returns the block reached when
    /// none of them matches.
    ///
    /// rustc recurses into the candidates sorted under each outcome of a test. The
    /// groups are disjoint, so here they wait in a work list with the block their own
    /// `otherwise` goes on to: a long chain of comparisons (one string per arm) is as
    /// deep as the match is long.
    fn match_candidates(&mut self, start: usize, candidates: Vec<&mut Candidate>) -> usize {
        let otherwise = self.block();
        let mut work = vec![(start, VecDeque::from(candidates), otherwise)];
        while let Some((mut start, mut candidates, exit)) = work.pop() {
            while let Some(first) = candidates.front_mut() {
                first.false_edge_start.get_or_insert(start);
                if first.pairs.is_empty() {
                    // The first candidate matches here; the rest are tried where it does
                    // not (after its guard fails, or never).
                    debug_assert!(first.pre_binding.is_none() && first.otherwise.is_none());
                    first.pre_binding = Some(start);
                    start = self.block();
                    first.otherwise = Some(start);
                    candidates.pop_front();
                } else if candidates
                    .iter()
                    .any(|candidate| candidate.starts_with_or())
                {
                    start = self.expand_and_match_or_candidates(start, &mut candidates);
                } else {
                    let (remainder_start, groups) = self.test_candidates(start, &mut candidates);
                    work.extend(
                        groups
                            .into_iter()
                            .map(|(branch_start, group)| (branch_start, group, remainder_start)),
                    );
                    start = remainder_start;
                }
            }
            self.goto(start, exit);
        }
        otherwise
    }

    /// Expands the or-patterns the candidates start with, up to and including the first
    /// one that has other tests left, and lowers the alternatives in the candidates'
    /// place; takes those candidates off the list and returns where the rest are tried.
    fn expand_and_match_or_candidates(
        &mut self,
        start: usize,
        candidates: &mut VecDeque<&mut Candidate>,
    ) -> usize {
        let expand_until = candidates
            .iter()
            .position(|candidate| candidate.pairs.len() > 1 && candidate.starts_with_or())
            .map_or(candidates.len(), |at| at + 1);
        let mut to_expand: Vec<&mut Candidate> = candidates.drain(..expand_until).collect();
        let mut expanded: Vec<&mut Candidate> = Vec::new();
        for candidate in &mut to_expand {
            if candidate.starts_with_or() {
                let TestCase::Or { id, alts } = candidate.pairs.remove(0).case else {
                    unreachable!("the candidate starts with an or-pattern")
                };
                candidate.or = Some(id);
                candidate.subcandidates = alts
                    .into_iter()
                    .map(|alt| Candidate::new(alt, candidate.has_guard))
                    .collect();
                candidate.subcandidates[0].false_edge_start = candidate.false_edge_start;
                expanded.extend(candidate.subcandidates.iter_mut());
            } else {
                expanded.push(candidate);
            }
        }
        let remainder_start = self.match_candidates(start, expanded);
        for candidate in &mut to_expand {
            if !candidate.subcandidates.is_empty() {
                self.merge_trivial_subcandidates(candidate);
            }
        }
        if let Some(last) = to_expand.last_mut() {
            if !last.pairs.is_empty() {
                let last_otherwise = last
                    .last_otherwise()
                    .expect("every leaf was lowered and has an otherwise block");
                let remaining_pairs = std::mem::take(&mut last.pairs);
                self.test_remaining_match_pairs_after_or(last, &remaining_pairs, last_otherwise);
            }
        }
        remainder_start
    }

    /// The alternatives of an or-pattern without a guard, each of them simple and without
    /// alternatives of its own left, become one leaf: no false edges between them.
    fn merge_trivial_subcandidates(&mut self, candidate: &mut Candidate) {
        if candidate.has_guard
            || !candidate
                .subcandidates
                .iter()
                .all(|sub| sub.subcandidates.is_empty() && sub.simple)
        {
            return;
        }
        let shared_pre_binding = self.block();
        candidate.or = None;
        if candidate.false_edge_start.is_none() {
            candidate.false_edge_start = candidate.subcandidates[0].false_edge_start;
        }
        for sub in std::mem::take(&mut candidate.subcandidates) {
            let sub_pre_binding = sub
                .pre_binding
                .expect("a lowered leaf has a pre-binding block");
            self.goto(sub_pre_binding, shared_pre_binding);
            candidate.otherwise = sub.otherwise;
        }
        candidate.pre_binding = Some(shared_pre_binding);
    }

    /// The tests a candidate had left after the or-pattern it started with (or-patterns
    /// too, by the sorting) are made again under each leaf of that or-pattern. Where they
    /// fail without a guard, the other alternatives of the first or-pattern cannot match
    /// either, and the tree goes on after the whole candidate (`last_otherwise`); with a
    /// guard it goes on to the leaf's own `otherwise` block, as a failed guard does.
    fn test_remaining_match_pairs_after_or(
        &mut self,
        candidate: &mut Candidate,
        remaining_pairs: &[MatchPair],
        last_otherwise: usize,
    ) {
        if !candidate.subcandidates.is_empty() {
            for sub in &mut candidate.subcandidates {
                self.test_remaining_match_pairs_after_or(sub, remaining_pairs, last_otherwise);
            }
            return;
        }
        debug_assert!(candidate.pairs.is_empty());
        candidate.pairs.extend(remaining_pairs.iter().cloned());
        let or_start = candidate
            .pre_binding
            .expect("a lowered leaf has a pre-binding block");
        let or_otherwise = if candidate.has_guard {
            candidate
                .otherwise
                .expect("a lowered leaf has an otherwise block")
        } else {
            last_otherwise
        };
        let otherwise = self.match_candidates(or_start, vec![&mut *candidate]);
        self.goto(otherwise, or_otherwise);
    }

    /// Makes the test the first candidate's first pair asks for at `start` and sorts the
    /// candidates that the test tells something about under its outcomes; takes them off
    /// the list and returns where the rest are tried, which is also where each group goes
    /// on when none of it matches, and the groups, each with the block it starts in.
    fn test_candidates<'c>(
        &mut self,
        start: usize,
        candidates: &mut VecDeque<&'c mut Candidate>,
    ) -> (usize, Vec<(usize, VecDeque<&'c mut Candidate>)>) {
        let first = &candidates[0].pairs[0];
        let place = first.place.clone();
        let test = match &first.case {
            TestCase::Variant(_) => Test::Switch,
            TestCase::Constant(_) if first.ty == Ty::BOOL => Test::If,
            TestCase::Constant(_) if is_switch_ty(&first.ty) => Test::SwitchInt,
            TestCase::Constant(value) => Test::Eq(value.clone()),
            TestCase::Range(range) => Test::Range(range.clone()),
            TestCase::Or { .. } => unreachable!("or-patterns are expanded before any test"),
        };
        let sorted = sort_candidates(&place, &test, candidates.make_contiguous());
        let mut groups: Vec<(usize, VecDeque<&mut Candidate>)> = sorted
            .branches
            .iter()
            .map(|_| (self.block(), VecDeque::new()))
            .collect();
        let tested = candidates.drain(..sorted.of_candidate.len());
        for (candidate, &branch) in tested.zip(&sorted.of_candidate) {
            groups[branch].1.push_back(candidate);
        }
        for &(branch_start, _) in &groups {
            self.goto(start, branch_start);
        }
        // The outcomes no candidate was sorted under go to the remainder. A discriminant
        // switch always has such an edge (`otherwise`), even with every variant listed.
        let taken = |branch| sorted.index.contains_key(&branch);
        let to_remainder = match test {
            Test::Switch => true,
            Test::SwitchInt => !taken(Branch::Failure),
            Test::If | Test::Eq(_) | Test::Range(_) => {
                !(taken(Branch::Success) && taken(Branch::Failure))
            }
        };
        let remainder_start = self.block();
        if to_remainder {
            self.goto(start, remainder_start);
        }
        (remainder_start, groups)
    }
}

/// Sorts the candidates under the outcomes of `test` on `place`, in order, up to the
/// first one the test tells nothing about, which stays with those after it for the
/// remainder. A sorted candidate whose pair the outcome settles drops the pair for its
/// subpairs.
fn sort_candidates(place: &Place, test: &Test, candidates: &mut [&mut Candidate]) -> Sorted {
    let mut sorted = Sorted::default();
    for at in 0..candidates.len() {
        let (before, rest) = candidates.split_at_mut(at);
        let Some(branch) = sort_candidate(place, test, rest[0], before, &mut sorted) else {
            break;
        };
        let index = *sorted.index.entry(branch).or_insert_with(|| {
            sorted.branches.push(branch);
            sorted.branches.len() - 1
        });
        sorted.of_candidate.push(index);
    }
    debug_assert!(
        !sorted.of_candidate.is_empty(),
        "the test is the first candidate's"
    );
    sorted
}

/// The outcome of `test` on `place` that `candidate` can match under, if the test tells
/// anything about it (rustc's `sort_candidate`).
fn sort_candidate(
    place: &Place,
    test: &Test,
    candidate: &mut Candidate,
    before: &[&mut Candidate],
    sorted: &mut Sorted,
) -> Option<Branch> {
    let at = candidate
        .pairs
        .iter()
        .position(|pair| pair.place == *place)?;
    let pair = &candidate.pairs[at];
    let (fully_matched, branch) = match (test, &pair.case) {
        (Test::Switch, TestCase::Variant(index)) => (true, Some(Branch::Variant(*index))),
        (Test::SwitchInt, TestCase::Constant(value)) if is_switch_ty(&pair.ty) => {
            // A value that a range already sorted under the failure outcome contains (or
            // may contain) cannot become an outcome of its own.
            let conflicts = sorted.index.get(&Branch::Failure).is_some_and(|failure| {
                before
                    .iter()
                    .zip(&sorted.of_candidate)
                    .filter(|(_, branch)| *branch == failure)
                    .any(|(other, _)| {
                        other.pairs.iter().any(|other| {
                            other.place == *place
                                && matches!(&other.case, TestCase::Range(range)
                                    if range.contains(value, &pair.ty) != Some(false))
                        })
                    })
            });
            if conflicts {
                (false, None)
            } else {
                let branch = switch_branch(value);
                if !sorted.index.contains_key(&branch) {
                    sorted.constants.push(value.clone());
                }
                (true, Some(branch))
            }
        }
        (Test::SwitchInt, TestCase::Range(range)) => {
            // A range that contains none of the values switched on matches only where
            // the switch fails.
            let apart = sorted
                .constants
                .iter()
                .all(|value| range.contains(value, &pair.ty) == Some(false));
            (false, apart.then_some(Branch::Failure))
        }
        (Test::If, TestCase::Constant(ConstValue::Bool(value))) => {
            let branch = if *value {
                Branch::Success
            } else {
                Branch::Failure
            };
            (true, Some(branch))
        }
        (Test::Range(test), TestCase::Range(range)) => {
            if test.same(range) {
                (true, Some(Branch::Success))
            } else {
                let apart = test.overlaps(range, &pair.ty) == Some(false);
                (false, apart.then_some(Branch::Failure))
            }
        }
        (Test::Range(test), TestCase::Constant(value)) => {
            let apart = test.contains(value, &pair.ty) == Some(false);
            (false, apart.then_some(Branch::Failure))
        }
        (Test::Eq(test), TestCase::Constant(value)) => {
            if same_const(test, value) {
                (true, Some(Branch::Success))
            } else {
                (false, Some(Branch::Failure))
            }
        }
        _ => (false, None),
    };
    if fully_matched {
        let pair = candidate.pairs.remove(at);
        candidate.pairs.extend(pair.subpairs);
        candidate.sort_pairs();
    }
    branch
}

/// Whether rustc switches on a value of type `ty`: an integer or a `char`.
fn is_switch_ty(ty: &Ty) -> bool {
    ty.is_integer() || *ty == Ty::CHAR
}

fn switch_branch(value: &ConstValue) -> Branch {
    match value {
        ConstValue::Int(v) => Branch::Constant(*v < 0, v.unsigned_abs()),
        ConstValue::Uint(v) => Branch::Constant(false, *v),
        ConstValue::Char(c) => Branch::Constant(false, u128::from(*c)),
        _ => unreachable!("a switch is on an integer or a `char`"),
    }
}

/// Whether two constants of one type are the same pattern constant: floats by their bits,
/// as rustc compares constants.
fn same_const(a: &ConstValue, b: &ConstValue) -> bool {
    match (a, b) {
        (ConstValue::Float(a), ConstValue::Float(b)) => a.to_bits() == b.to_bits(),
        _ => compare(a, b).map_or(a == b, Ordering::is_eq),
    }
}

/// The order of two constants of one scalar type; `None` for a NaN or another type.
fn compare(a: &ConstValue, b: &ConstValue) -> Option<Ordering> {
    match (a, b) {
        (ConstValue::Int(a), ConstValue::Int(b)) => Some(a.cmp(b)),
        (ConstValue::Uint(a), ConstValue::Uint(b)) => Some(a.cmp(b)),
        (ConstValue::Int(a), ConstValue::Uint(b)) => Some(match u128::try_from(*a) {
            Ok(a) => a.cmp(b),
            Err(_) => Ordering::Less,
        }),
        (ConstValue::Uint(_), ConstValue::Int(_)) => compare(b, a).map(Ordering::reverse),
        (ConstValue::Char(a), ConstValue::Char(b)) => Some(a.cmp(b)),
        (ConstValue::Float(a), ConstValue::Float(b)) => a.partial_cmp(b),
        _ => None,
    }
}

impl Range {
    /// The bounds with a missing one replaced by the end of `ty`, as rustc evaluates its
    /// infinite boundaries; `None` for a type without ranges.
    fn bounds(&self, ty: &Ty) -> Option<(ConstValue, ConstValue)> {
        let (min, max) = match ty.as_prim()? {
            PrimTy::Char => (ConstValue::Char('\0'), ConstValue::Char(char::MAX)),
            PrimTy::F32 | PrimTy::F64 => (
                ConstValue::Float(f64::NEG_INFINITY),
                ConstValue::Float(f64::INFINITY),
            ),
            prim if prim.is_integer() => {
                let (min, max) = sabiko_types::consts::int_bounds(prim);
                (ConstValue::Int(min), ConstValue::Uint(max))
            }
            _ => return None,
        };
        Some((
            self.lo.clone().unwrap_or(min),
            self.hi.clone().unwrap_or(max),
        ))
    }

    /// Whether the range holds `value`; `None` when they cannot be compared.
    fn contains(&self, value: &ConstValue, ty: &Ty) -> Option<bool> {
        let (lo, hi) = self.bounds(ty)?;
        Some(
            compare(&lo, value)?.is_le()
                && match compare(value, &hi)? {
                    Ordering::Less => true,
                    Ordering::Equal => self.inclusive,
                    Ordering::Greater => false,
                },
        )
    }

    /// Whether the two ranges share a value; `None` when they cannot be compared.
    fn overlaps(&self, other: &Range, ty: &Ty) -> Option<bool> {
        let (lo, hi) = self.bounds(ty)?;
        let (other_lo, other_hi) = other.bounds(ty)?;
        Some(
            match compare(&other_lo, &hi)? {
                Ordering::Less => true,
                Ordering::Equal => self.inclusive,
                Ordering::Greater => false,
            } && match compare(&lo, &other_hi)? {
                Ordering::Less => true,
                Ordering::Equal => other.inclusive,
                Ordering::Greater => false,
            },
        )
    }

    /// Whether the two ranges are written with the same bounds: `10..` and `10..=255`
    /// are different ranges of a `u8` to rustc's test, which then tests the second again.
    fn same(&self, other: &Range) -> bool {
        let same_bound = |a: &Option<ConstValue>, b: &Option<ConstValue>| match (a, b) {
            (Some(a), Some(b)) => same_const(a, b),
            (None, None) => true,
            _ => false,
        };
        self.inclusive == other.inclusive
            && same_bound(&self.lo, &other.lo)
            && same_bound(&self.hi, &other.hi)
    }
}

#[cfg(test)]
mod tests {
    //! Each expectation follows rustc's lowering of the match in the comment by hand:
    //! whether the block of its `FakeRead(ForMatchedPlace)` is reachable from the start,
    //! from each candidate's false edge and from each failed guard. The differential
    //! tests (`tests/differential/moves/*_unmatched_read_*`) pin rustc's verdicts for
    //! the same shapes.

    use super::*;
    use crate::Local;

    const NO: Leaf = Leaf {
        pre_binding: false,
        guard_fails: false,
    };

    /// Field `index` of the scrutinee, a tuple.
    fn field(index: usize, ty: &Ty) -> Place {
        Place::local(Local(1)).field(index, ty.clone())
    }

    fn pair(place: Place, ty: &Ty, case: TestCase) -> MatchPair {
        MatchPair {
            place,
            ty: ty.clone(),
            case,
            subpairs: Vec::new(),
        }
    }

    /// Field `index`, an enum, is the variant `variant`.
    fn variant(index: usize, variant: usize) -> MatchPair {
        pair(
            field(index, &Ty::Unit),
            &Ty::Unit,
            TestCase::Variant(variant),
        )
    }

    fn boolean(index: usize, value: bool) -> MatchPair {
        let case = TestCase::Constant(ConstValue::Bool(value));
        pair(field(index, &Ty::BOOL), &Ty::BOOL, case)
    }

    fn u8_ty() -> Ty {
        Ty::Prim(PrimTy::U8)
    }

    fn int(index: usize, value: u128) -> MatchPair {
        let case = TestCase::Constant(ConstValue::Uint(value));
        pair(field(index, &u8_ty()), &u8_ty(), case)
    }

    fn range(index: usize, lo: Option<u128>, hi: Option<u128>, inclusive: bool) -> MatchPair {
        let case = TestCase::Range(Range {
            lo: lo.map(ConstValue::Uint),
            hi: hi.map(ConstValue::Uint),
            inclusive,
        });
        pair(field(index, &u8_ty()), &u8_ty(), case)
    }

    fn string(index: usize, value: &str) -> MatchPair {
        let ty = Ty::shared_ref(Ty::Unit);
        let case = TestCase::Constant(ConstValue::Str(value.to_owned()));
        pair(field(index, &ty), &ty, case)
    }

    fn flat(pairs: Vec<MatchPair>) -> FlatPat {
        FlatPat {
            pairs,
            simple: true,
        }
    }

    fn binding(pairs: Vec<MatchPair>) -> FlatPat {
        FlatPat {
            pairs,
            simple: false,
        }
    }

    /// An or-pattern (node `id`) of the whole scrutinee with these alternatives.
    fn or(id: u32, alts: Vec<FlatPat>) -> MatchPair {
        let case = TestCase::Or {
            id: NodeId(id),
            alts,
        };
        pair(Place::local(Local(1)), &Ty::Unit, case)
    }

    fn arm(pairs: Vec<MatchPair>) -> (FlatPat, bool) {
        (flat(pairs), false)
    }

    fn guarded(pairs: Vec<MatchPair>) -> (FlatPat, bool) {
        (flat(pairs), true)
    }

    fn leaf(pre_binding: bool, guard_fails: bool) -> Leaves {
        Leaves::Leaf(Leaf {
            pre_binding,
            guard_fails,
        })
    }

    #[test]
    fn no_arms_read_at_the_start() {
        // match t {}
        let reads = reads(Vec::new());
        assert!(reads.start);
        assert!(reads.arms.is_empty());
    }

    #[test]
    fn patterns_without_tests_never_read() {
        // match t { (_, _) => 1 }
        let reads = reads(vec![arm(Vec::new())]);
        assert!(!reads.start);
        assert_eq!(reads.arms, [Leaves::Leaf(NO)]);
        // match t { (_, x) => 1, _ => 2 }: the second arm is unreachable, not unmatched.
        let reads = super::reads(vec![(binding(Vec::new()), false), arm(Vec::new())]);
        assert!(!reads.start);
        assert_eq!(reads.arms, [Leaves::Leaf(NO), Leaves::Leaf(NO)]);
    }

    #[test]
    fn a_switch_keeps_its_otherwise_edge_with_every_variant_listed() {
        // match t { (_, Some(_)) => 1, (_, None) => 2 }
        let reads = reads(vec![arm(vec![variant(1, 1)]), arm(vec![variant(1, 0)])]);
        assert!(reads.start);
        assert_eq!(reads.arms, [Leaves::Leaf(NO), Leaves::Leaf(NO)]);
    }

    #[test]
    fn a_bool_tested_both_ways_has_no_other_outcome() {
        // match t { (_, true) => 1, (_, false) => 2 }
        let reads = reads(vec![
            arm(vec![boolean(1, true)]),
            arm(vec![boolean(1, false)]),
        ]);
        assert!(!reads.start);
        assert_eq!(reads.arms, [Leaves::Leaf(NO), Leaves::Leaf(NO)]);
    }

    #[test]
    fn a_bool_tested_again_on_the_fallback_path_can_fail() {
        // match t { (_, true, true) => 1, (_, false, _) => 2, (_, _, false) => 3 }: the
        // third arm is tried where `t.1` is true and `t.2` is not, and tests `t.2` again.
        let reads = reads(vec![
            arm(vec![boolean(1, true), boolean(2, true)]),
            arm(vec![boolean(1, false)]),
            arm(vec![boolean(2, false)]),
        ]);
        assert!(reads.start);
        assert_eq!(
            reads.arms,
            [leaf(false, false), leaf(true, false), Leaves::Leaf(NO)]
        );
    }

    #[test]
    fn a_failed_guard_reads_when_no_later_arm_covers_its_values() {
        // match t { _ if c => 1 }
        let reads = reads(vec![guarded(Vec::new())]);
        assert!(!reads.start);
        assert_eq!(reads.arms, [leaf(false, true)]);
        // match t { (_, true) if c => 1, (_, false) => 2 }: nothing matches `true` after
        // the guard failed, though the match is exhaustive only with a later arm.
        let reads = super::reads(vec![
            guarded(vec![boolean(1, true)]),
            arm(vec![boolean(1, false)]),
        ]);
        assert!(!reads.start);
        assert_eq!(reads.arms, [leaf(false, true), Leaves::Leaf(NO)]);
        // match t { (_, true) if c => 1, (_, true) => 2, (_, false) => 3 }
        let reads = super::reads(vec![
            guarded(vec![boolean(1, true)]),
            arm(vec![boolean(1, true)]),
            arm(vec![boolean(1, false)]),
        ]);
        assert!(!reads.start);
        assert_eq!(
            reads.arms,
            [Leaves::Leaf(NO), Leaves::Leaf(NO), Leaves::Leaf(NO)]
        );
    }

    #[test]
    fn a_false_edge_reaches_what_the_guard_itself_does_not() {
        // match t { (_, 0) if c => 1, (_, 1..=255) => 2, (_, 0) => 3 }: after the guard
        // the third arm matches, but the false edge goes to the second arm's range test,
        // whose failure nothing takes.
        let reads = reads(vec![
            guarded(vec![int(1, 0)]),
            arm(vec![range(1, Some(1), Some(255), true)]),
            arm(vec![int(1, 0)]),
        ]);
        assert!(reads.start);
        assert_eq!(
            reads.arms,
            [leaf(true, true), Leaves::Leaf(NO), Leaves::Leaf(NO)]
        );
    }

    #[test]
    fn a_range_written_differently_is_tested_again() {
        // match t { (_, 0..=9) => 1, (_, 10..) => 2 }: `10..` does not overlap `0..=9`,
        // so it is tested where that fails, and its own failure is unmatched.
        let reads = reads(vec![
            arm(vec![range(1, Some(0), Some(9), true)]),
            arm(vec![range(1, Some(10), None, true)]),
        ]);
        assert!(reads.start);
        // match t { (_, 0..=9) if c => 1, (_, 0..=9) => 2, (_, 10..=255) => 3 }
        let reads = super::reads(vec![
            guarded(vec![range(1, Some(0), Some(9), true)]),
            arm(vec![range(1, Some(0), Some(9), true)]),
            arm(vec![range(1, Some(10), Some(255), true)]),
        ]);
        assert!(reads.start);
        assert_eq!(
            reads.arms,
            [leaf(false, false), leaf(true, false), Leaves::Leaf(NO)]
        );
    }

    #[test]
    fn a_constant_outside_a_range_is_sorted_under_its_failure() {
        // match t { (_, 0..10) => 1, (_, 10) => 2, (_, 11..) => 3 }: 10 is tried where
        // the first range failed, and `11..` where the switch on 10 failed; nothing takes
        // the failure of that last range test.
        let reads = reads(vec![
            arm(vec![range(1, Some(0), Some(10), false)]),
            arm(vec![int(1, 10)]),
            arm(vec![range(1, Some(11), None, true)]),
        ]);
        assert!(reads.start);
        assert_eq!(
            reads.arms,
            [leaf(true, false), leaf(true, false), Leaves::Leaf(NO)]
        );
    }

    #[test]
    fn ranges_compare_as_rustc_orders_their_bounds() {
        let range = |lo: Option<u128>, hi: Option<u128>, inclusive| Range {
            lo: lo.map(ConstValue::Uint),
            hi: hi.map(ConstValue::Uint),
            inclusive,
        };
        let ty = u8_ty();
        let contains = |r: &Range, v: u128| r.contains(&ConstValue::Uint(v), &ty);
        let to_ten = range(Some(2), Some(10), false);
        assert_eq!(contains(&to_ten, 1), Some(false));
        assert_eq!(contains(&to_ten, 2), Some(true));
        assert_eq!(contains(&to_ten, 9), Some(true));
        assert_eq!(contains(&to_ten, 10), Some(false));
        assert_eq!(contains(&range(Some(2), Some(10), true), 10), Some(true));
        assert_eq!(contains(&range(Some(2), Some(10), true), 11), Some(false));
        // A missing bound is the type's end.
        assert_eq!(contains(&range(None, Some(10), false), 0), Some(true));
        assert_eq!(contains(&range(Some(10), None, true), 255), Some(true));
        assert_eq!(contains(&range(Some(10), None, true), 9), Some(false));
        // A literal may be recorded signed or unsigned.
        let signed = Range {
            lo: Some(ConstValue::Int(-3)),
            hi: Some(ConstValue::Int(3)),
            inclusive: true,
        };
        let i8_ty = Ty::Prim(PrimTy::I8);
        assert_eq!(signed.contains(&ConstValue::Uint(3), &i8_ty), Some(true));
        assert_eq!(signed.contains(&ConstValue::Uint(4), &i8_ty), Some(false));
        assert_eq!(signed.contains(&ConstValue::Int(-4), &i8_ty), Some(false));
        assert_eq!(signed.contains(&ConstValue::Int(-3), &i8_ty), Some(true));
        // Ranges that meet at one value overlap only when the lower one includes it.
        let from_ten = range(Some(10), Some(20), true);
        assert_eq!(to_ten.overlaps(&from_ten, &ty), Some(false));
        assert_eq!(from_ten.overlaps(&to_ten, &ty), Some(false));
        let through_ten = range(Some(2), Some(10), true);
        assert_eq!(through_ten.overlaps(&from_ten, &ty), Some(true));
        assert_eq!(from_ten.overlaps(&through_ten, &ty), Some(true));
        assert_eq!(
            range(Some(21), None, true).overlaps(&from_ten, &ty),
            Some(false)
        );
        assert_eq!(
            range(Some(20), None, true).overlaps(&from_ten, &ty),
            Some(true)
        );
        // The same values written differently are not the same range.
        assert!(from_ten.same(&range(Some(10), Some(20), true)));
        assert!(!from_ten.same(&range(Some(10), Some(20), false)));
        assert!(!from_ten.same(&range(Some(10), Some(21), true)));
        assert!(!from_ten.same(&range(Some(9), Some(20), true)));
        assert!(!range(Some(10), None, true).same(&range(Some(10), Some(255), true)));
        assert!(range(None, Some(9), true).same(&range(None, Some(9), true)));
        // A NaN compares with nothing; floats are the same constant by their bits.
        let floats = Range {
            lo: Some(ConstValue::Float(0.0)),
            hi: Some(ConstValue::Float(1.0)),
            inclusive: true,
        };
        let f64_ty = Ty::F64;
        assert_eq!(
            floats.contains(&ConstValue::Float(0.5), &f64_ty),
            Some(true)
        );
        assert_eq!(
            floats.contains(&ConstValue::Float(1.5), &f64_ty),
            Some(false)
        );
        assert_eq!(floats.contains(&ConstValue::Float(f64::NAN), &f64_ty), None);
        assert!(same_const(&ConstValue::Float(0.0), &ConstValue::Float(0.0)));
        assert!(!same_const(
            &ConstValue::Float(0.0),
            &ConstValue::Float(-0.0)
        ));
        assert!(same_const(&ConstValue::Int(5), &ConstValue::Uint(5)));
        assert!(!same_const(&ConstValue::Int(-5), &ConstValue::Uint(5)));
        assert!(same_const(&ConstValue::Char('a'), &ConstValue::Char('a')));
        assert!(!same_const(
            &ConstValue::Str("a".to_owned()),
            &ConstValue::Str("b".to_owned())
        ));
    }

    #[test]
    fn a_switch_does_not_take_a_value_that_a_range_before_it_may_hold() {
        // match t { (_, 0) => 1, (_, 1..=9) => 2, (_, 5) => 3, (_, 10..) => 4 }: 5 is not
        // an outcome of the switch on 0, since `1..=9` was sorted under its failure; the
        // arms from the third on are tried where the first two did not match, after the
        // range test, and every arm's false edge leads to the last range test's failure.
        let reads = reads(vec![
            arm(vec![int(1, 0)]),
            arm(vec![range(1, Some(1), Some(9), true)]),
            arm(vec![int(1, 5)]),
            arm(vec![range(1, Some(10), None, true)]),
        ]);
        assert!(reads.start);
        assert_eq!(
            reads.arms,
            [
                leaf(true, false),
                leaf(true, false),
                leaf(true, false),
                Leaves::Leaf(NO)
            ]
        );
        // match t { (_, 0) => 1, (_, 1..=9) => 2, (_, 0) => 3, (_, 10..) => 4 }: 0 is
        // outside the range, so the third arm is sorted under the first one's outcome.
        let reads = super::reads(vec![
            arm(vec![int(1, 0)]),
            arm(vec![range(1, Some(1), Some(9), true)]),
            arm(vec![int(1, 0)]),
            arm(vec![range(1, Some(10), None, true)]),
        ]);
        assert!(reads.start);
        assert_eq!(
            reads.arms,
            [
                leaf(true, false),
                leaf(false, false),
                leaf(true, false),
                Leaves::Leaf(NO)
            ]
        );
    }

    #[test]
    fn strings_are_compared_one_after_another() {
        // match t { (_, "a") => 1, (_, "b") if c => 2, _ => 3 }
        let reads = reads(vec![
            arm(vec![string(1, "a")]),
            guarded(vec![string(1, "b")]),
            arm(Vec::new()),
        ]);
        assert!(!reads.start);
        assert_eq!(
            reads.arms,
            [Leaves::Leaf(NO), Leaves::Leaf(NO), Leaves::Leaf(NO)]
        );
        // match t { (_, "a") if c => 1, _ => 2, (_, "a") => 3 }: the unreachable third
        // arm compares again, and nothing takes the failure.
        let reads = super::reads(vec![
            guarded(vec![string(1, "a")]),
            arm(Vec::new()),
            arm(vec![string(1, "a")]),
        ]);
        assert!(!reads.start);
        assert_eq!(
            reads.arms,
            [Leaves::Leaf(NO), leaf(true, false), Leaves::Leaf(NO)]
        );
    }

    #[test]
    fn alternatives_are_merged_unless_they_bind_or_are_guarded() {
        // match t { (_, _) | (_, Some(_)) => 1 }: one leaf; the second alternative's
        // switch is not reached, even by a false edge.
        let alts = |make: fn(Vec<MatchPair>) -> FlatPat| {
            vec![or(7, vec![make(Vec::new()), make(vec![variant(1, 1)])])]
        };
        let merged = reads(vec![arm(alts(flat))]);
        assert!(!merged.start);
        assert_eq!(merged.arms, [Leaves::Leaf(NO)]);
        // match t { (_, x) | (_, x @ Some(_)) => 1 }
        let bound = reads(vec![arm(alts(binding))]);
        assert!(!bound.start);
        assert_eq!(
            bound.arms,
            [Leaves::Or(
                NodeId(7),
                vec![leaf(true, false), Leaves::Leaf(NO)]
            )]
        );
        // match t { (_, _) | (_, Some(_)) if c => 1, _ => 2 }: two leaves, and the last
        // arm takes what they leave.
        let guarded = reads(vec![guarded(alts(flat)), arm(Vec::new())]);
        assert!(!guarded.start);
        assert_eq!(
            guarded.arms,
            [
                Leaves::Or(NodeId(7), vec![Leaves::Leaf(NO), Leaves::Leaf(NO)]),
                Leaves::Leaf(NO)
            ]
        );
        // match t { (_, _) | (_, None) if c => 1 } for an `Option<Void>`: the second
        // alternative's switch can fail, after either guard.
        let alts = vec![or(7, vec![flat(Vec::new()), flat(vec![variant(1, 0)])])];
        let last = reads(vec![super::tests::guarded(alts)]);
        assert!(!last.start);
        assert_eq!(
            last.arms,
            [Leaves::Or(
                NodeId(7),
                vec![leaf(true, true), leaf(false, true)]
            )]
        );
    }

    #[test]
    fn tests_after_an_or_pattern_are_made_under_each_alternative() {
        // match t { (true | false, true | false) if c => 1 }: or-patterns in two fields,
        // the second expanded under each alternative of the first.
        let first = |value| flat(vec![boolean(1, value)]);
        let second = |value| flat(vec![boolean(2, value)]);
        let pairs = vec![
            MatchPair {
                place: field(1, &Ty::BOOL),
                ..or(1, vec![first(true), first(false)])
            },
            MatchPair {
                place: field(2, &Ty::BOOL),
                ..or(2, vec![second(true), second(false)])
            },
        ];
        let reads = reads(vec![guarded(pairs)]);
        assert!(!reads.start);
        let inner = |last| Leaves::Or(NodeId(2), vec![leaf(false, true), leaf(false, last)]);
        assert_eq!(
            reads.arms,
            [Leaves::Or(NodeId(1), vec![inner(true), inner(true)])]
        );
        let leaf = reads.arms[0].leaf(|id| usize::from(id == NodeId(1)));
        assert_eq!(
            leaf,
            Leaf {
                pre_binding: false,
                guard_fails: true
            }
        );
    }

    #[test]
    fn a_long_chain_of_comparisons_is_not_recursion() {
        let arms = (0..4_000)
            .map(|n| arm(vec![string(1, &n.to_string())]))
            .chain([arm(Vec::new())])
            .collect();
        assert!(!reads(arms).start);
    }
}

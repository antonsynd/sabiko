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
//! false edges from each candidate to the next one's start (decision 116, #201).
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
use sabiko_span::Span;
use sabiko_types::{ConstValue, Ty};

use crate::{Place, PlaceElem};

/// What a refutable pattern asks of its place (rustc's `TestCase`).
#[derive(Clone, Debug)]
pub(super) enum TestCase {
    /// The enum at the place is the variant with this index.
    Variant(usize),
    /// The value equals the constant.
    Constant(ConstValue),
    /// The value is in the range; a missing bound is the type's end.
    Range(Range),
    /// The slice has `len` elements, or with `or_more` at least that many.
    Slice { len: u64, or_more: bool },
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
    /// The pattern.
    pub(super) span: Span,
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
    /// Whether rustc's tree has a way from the start of the match to this leaf. Without
    /// one (`_` after `true` and `false`, or a pattern an earlier arm's test sorted under
    /// itself), the arm is there for the borrow checker alone: rustc drops its blocks
    /// with the false edges, before drop elaboration and the constant-propagation lints.
    pub(super) live: bool,
    /// The slice tests rustc makes again where the guard failed, as an index into
    /// [`Reads::retests`]; `None` when there are none.
    pub(super) retests: Option<usize>,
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
    /// Whether the tree has a way from the start of the match to the `otherwise` block, as
    /// [`Leaf::live`] for an arm: not after `true | false`.
    pub(super) otherwise_live: bool,
    /// For each guard failure that has any: the places in slice patterns that tests read
    /// again on the way on from it, with the pattern that asks (#45). A slice stands for
    /// its length.
    pub(super) retests: Vec<Vec<(Place, Span)>>,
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
    let live = tree.reached_from(start, &candidates);
    // The false edges: each leaf's pre-binding block and guard failure go on,
    // imaginarily, to the start of the next leaf. A match's last leaf has none.
    let mut next_start = None;
    let mut retests = Retests::default();
    let mut arms: Vec<Leaves> = candidates
        .iter()
        .rev()
        .map(|candidate| {
            candidate.leaves(&mut tree, &reaches, &live, &mut retests, &mut next_start)
        })
        .collect();
    arms.reverse();
    Reads {
        start: reaches[start],
        arms,
        otherwise_live: live[otherwise],
        retests: retests.0,
    }
}

/// [`Reads::retests`] being collected.
#[derive(Default)]
struct Retests(Vec<Vec<(Place, Span)>>);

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

    /// Adds to `out` the ways a failed guard goes on by, one per guarded leaf.
    fn guard_failures(&self, out: &mut Vec<(usize, usize)>) {
        if let (true, Some(from), Some(to)) = (
            self.has_guard && self.subcandidates.is_empty(),
            self.pre_binding,
            self.otherwise,
        ) {
            out.push((from, to));
        }
        for sub in &self.subcandidates {
            sub.guard_failures(out);
        }
    }

    /// The leaves of this candidate, visited last to first as rustc sets up its false
    /// edges: `next_start` is the start of the leaf after the one visited, where its
    /// false edges go, `reaches` says which blocks reach the `otherwise` block, and
    /// `live` which are reached from the start ([`Tree::reached_from`]). The
    /// false edges are added to `tree` on the way: a guard's failure is followed by the
    /// leaves after it, whose edges are there by then.
    fn leaves(
        &self,
        tree: &mut Tree,
        reaches: &[bool],
        live: &[bool],
        retests: &mut Retests,
        next_start: &mut Option<usize>,
    ) -> Leaves {
        if let (Some(id), false) = (self.or, self.subcandidates.is_empty()) {
            let mut alts: Vec<Leaves> = self
                .subcandidates
                .iter()
                .rev()
                .map(|sub| sub.leaves(tree, reaches, live, retests, next_start))
                .collect();
            alts.reverse();
            return Leaves::Or(id, alts);
        }
        let through_false_edge = next_start.is_some_and(|block| reaches[block]);
        let after_guard = self.otherwise.is_some_and(|block| reaches[block]);
        let mut leaf = Leaf {
            pre_binding: through_false_edge,
            guard_fails: self.has_guard && (after_guard || through_false_edge),
            live: self.pre_binding.is_some_and(|block| live[block]),
            retests: None,
        };
        if !tree.slice_tests.is_empty() {
            if self.has_guard {
                let again = tree.slice_tests_from(self.otherwise.into_iter().chain(*next_start));
                if !again.is_empty() {
                    leaf.retests = Some(retests.0.len());
                    retests.0.push(again);
                }
            }
            if let (Some(pre_binding), Some(next)) = (self.pre_binding, *next_start) {
                tree.goto(pre_binding, next);
            }
        }
        *next_start = self.false_edge_start;
        Leaves::Leaf(leaf)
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
    /// A comparison of a slice's length: equal, or with `or_more` at least.
    Len {
        len: u64,
        or_more: bool,
    },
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
    /// The tests that slice patterns ask for, of a slice's length or an element, by the
    /// block that makes them: the place read and the pattern.
    slice_tests: HashMap<usize, (Place, Span)>,
}

impl Tree {
    fn block(&mut self) -> usize {
        self.successors.push(Vec::new());
        self.successors.len() - 1
    }

    fn goto(&mut self, from: usize, to: usize) {
        self.successors[from].push(to);
    }

    /// The slice tests reached from `starts`, each place once, in the order of the walk.
    fn slice_tests_from(&self, starts: impl Iterator<Item = usize>) -> Vec<(Place, Span)> {
        let mut seen = vec![false; self.successors.len()];
        let mut work: VecDeque<usize> = starts.collect();
        let mut out: Vec<(Place, Span)> = Vec::new();
        while let Some(block) = work.pop_front() {
            if std::mem::replace(&mut seen[block], true) {
                continue;
            }
            if let Some(test) = self.slice_tests.get(&block) {
                if !out.iter().any(|(place, _)| *place == test.0) {
                    out.push(test.clone());
                }
            }
            work.extend(&self.successors[block]);
        }
        out
    }

    /// Which blocks are reached from `start` in the tree, or through the failure of a
    /// guard of `candidates`.
    fn reached_from(&self, start: usize, candidates: &[Candidate]) -> Vec<bool> {
        let mut failures = Vec::new();
        for candidate in candidates {
            candidate.guard_failures(&mut failures);
        }
        let failures: HashMap<usize, usize> = failures.into_iter().collect();
        let mut reached = vec![false; self.successors.len()];
        reached[start] = true;
        let mut work = vec![start];
        while let Some(block) = work.pop() {
            for &to in self.successors[block].iter().chain(failures.get(&block)) {
                if !std::mem::replace(&mut reached[to], true) {
                    work.push(to);
                }
            }
        }
        reached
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
            &TestCase::Slice { len, or_more } => Test::Len { len, or_more },
            TestCase::Or { .. } => unreachable!("or-patterns are expanded before any test"),
        };
        let in_slice = |elem: &PlaceElem| matches!(elem, PlaceElem::ConstantIndex { .. });
        if matches!(test, Test::Len { .. }) || place.projection.iter().any(in_slice) {
            self.slice_tests.insert(start, (place.clone(), first.span));
        }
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
            Test::If | Test::Eq(_) | Test::Range(_) | Test::Len { .. } => {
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
        (
            &Test::Len { len, or_more },
            &TestCase::Slice {
                len: pat,
                or_more: pat_or_more,
            },
        ) => sort_length((len, or_more), (pat, pat_or_more)),
        _ => (false, None),
    };
    if fully_matched {
        let pair = candidate.pairs.remove(at);
        candidate.pairs.extend(pair.subpairs);
        candidate.sort_pairs();
    }
    branch
}

/// Where a slice pattern goes under a test of the length, each a length and whether a
/// longer slice passes too: whether the outcome settles the pattern's length, and the
/// outcome.
fn sort_length(test: (u64, bool), pat: (u64, bool)) -> (bool, Option<Branch>) {
    let ((test_len, test_or_more), (pat_len, pat_or_more)) = (test, pat);
    if test == pat {
        return (true, Some(Branch::Success));
    }
    let branch = if test_or_more {
        // A slice that is too short for the test may match a pattern asking for less.
        match (pat_len < test_len, pat_or_more) {
            (false, _) => Some(Branch::Success),
            (true, false) => Some(Branch::Failure),
            (true, true) => None,
        }
    } else {
        // Exactly `test_len` elements do not match another length, or a longer pattern.
        (!pat_or_more || test_len < pat_len).then_some(Branch::Failure)
    };
    (false, branch)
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

/// Whether `value` is below the upper bound `hi`, or is it when the bound is `inclusive`;
/// `None` when they cannot be compared.
fn within(value: &ConstValue, hi: &ConstValue, inclusive: bool) -> Option<bool> {
    Some(match compare(value, hi)? {
        Ordering::Less => true,
        Ordering::Equal => inclusive,
        Ordering::Greater => false,
    })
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
        Some(compare(&lo, value)?.is_le() && within(value, &hi, self.inclusive)?)
    }

    /// Whether the two ranges share a value; `None` when they cannot be compared.
    fn overlaps(&self, other: &Range, ty: &Ty) -> Option<bool> {
        let (lo, hi) = self.bounds(ty)?;
        let (other_lo, other_hi) = other.bounds(ty)?;
        let starts_within = within(&other_lo, &hi, self.inclusive)?;
        Some(starts_within && within(&lo, &other_hi, other.inclusive)?)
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

    const SPAN: Span = Span::point(sabiko_span::FileId(0), 0);

    /// [`super::reads`] without [`Leaf::live`], which the tests of it alone look at.
    fn reads(arms: Vec<(FlatPat, bool)>) -> Reads {
        fn forget(leaves: &mut Leaves) {
            match leaves {
                Leaves::Leaf(leaf) => leaf.live = false,
                Leaves::Or(_, alts) => alts.iter_mut().for_each(forget),
            }
        }
        let mut reads = super::reads(arms);
        reads.arms.iter_mut().for_each(forget);
        reads
    }

    const NO: Leaf = Leaf {
        pre_binding: false,
        guard_fails: false,
        live: false,
        retests: None,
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
            span: SPAN,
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
            live: false,
            retests: None,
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
        let reads = self::reads(vec![(binding(Vec::new()), false), arm(Vec::new())]);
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
        let reads = self::reads(vec![
            guarded(vec![boolean(1, true)]),
            arm(vec![boolean(1, false)]),
        ]);
        assert!(!reads.start);
        assert_eq!(reads.arms, [leaf(false, true), Leaves::Leaf(NO)]);
        // match t { (_, true) if c => 1, (_, true) => 2, (_, false) => 3 }
        let reads = self::reads(vec![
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
        let reads = self::reads(vec![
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
        let reads = self::reads(vec![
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
        let reads = self::reads(vec![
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
                guard_fails: true,
                live: false,
                retests: None,
            }
        );
    }

    /// The scrutinee, a slice of `bool`s, has `len` elements, or with `or_more` at least;
    /// `first` is what its first one must be.
    fn slice(len: u64, or_more: bool, first: Option<bool>) -> MatchPair {
        let ty = Ty::Slice(Box::new(Ty::BOOL));
        let place = Place::local(Local(1)).deref();
        let element = place.clone().elem(PlaceElem::ConstantIndex {
            offset: 0,
            min_length: len,
            from_end: false,
        });
        let case = |value| TestCase::Constant(ConstValue::Bool(value));
        MatchPair {
            subpairs: first
                .map(|value| pair(element, &Ty::BOOL, case(value)))
                .into_iter()
                .collect(),
            ..pair(place, &ty, TestCase::Slice { len, or_more })
        }
    }

    /// What is read again where the guard of the first arm fails: `None` for the length,
    /// else the length whose pattern asks for the first element.
    fn retested(arms: Vec<(FlatPat, bool)>) -> Vec<Option<u64>> {
        let reads = reads(arms);
        let Leaves::Leaf(leaf) = reads.arms[0] else {
            panic!("the first arm has no alternatives")
        };
        let retests = leaf.retests.map_or(&[][..], |at| &reads.retests[at]);
        retests
            .iter()
            .map(|(place, _)| match place.projection.last() {
                Some(PlaceElem::ConstantIndex { min_length, .. }) => Some(*min_length),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_length_test_settles_the_same_length_only() {
        let any = || arm(Vec::new());
        // match *s { [_] if g => 1, [_] => 2, _ => 3 }: one test for both arms.
        let same = vec![
            guarded(vec![slice(1, false, None)]),
            arm(vec![slice(1, false, None)]),
            any(),
        ];
        assert_eq!(retested(same), []);
        // match *s { [_] if g => 1, [_, _] => 2, _ => 3 }: a slice of one element goes on
        // from the guard to the last arm.
        let other = vec![
            guarded(vec![slice(1, false, None)]),
            arm(vec![slice(2, false, None)]),
            any(),
        ];
        assert_eq!(retested(other), [None]);
        // match *s { [_] if g => 1, [_, ..] => 2, _ => 3 }: whether the length is 1 does
        // not tell whether it is at least 1, so it is asked after the guard.
        let longer = vec![
            guarded(vec![slice(1, false, None)]),
            arm(vec![slice(1, true, None)]),
            any(),
        ];
        assert_eq!(retested(longer), [None]);
        // match *s { [] if g => 1, _ => 2 }: nothing left to ask.
        assert_eq!(
            retested(vec![guarded(vec![slice(0, false, None)]), any()]),
            []
        );
    }

    #[test]
    fn an_element_is_tested_again_through_another_length() {
        // match *s { [true, ..] if g => 1, [false, ..] => 2, _ => 3 }
        let same = vec![
            guarded(vec![slice(1, true, Some(true))]),
            arm(vec![slice(1, true, Some(false))]),
            arm(Vec::new()),
        ];
        assert_eq!(retested(same), []);
        // match *s { [true, ..] if g => 1, [true, _, ..] => 2, _ => 3 }: the element of a
        // pattern of another length is another place, whose test comes after the length's.
        let longer = vec![
            guarded(vec![slice(1, true, Some(true))]),
            arm(vec![slice(2, true, Some(true))]),
            arm(Vec::new()),
        ];
        assert_eq!(retested(longer), [None, Some(2)]);
    }

    /// Whether rustc's tree has a way to each arm, none of which has an or-pattern.
    fn live(arms: Vec<(FlatPat, bool)>) -> Vec<bool> {
        let leaves = super::reads(arms).arms;
        leaves.iter().map(|arm| arm.leaf(|_| 0).live).collect()
    }

    #[test]
    fn an_arm_is_live_where_a_test_or_a_guard_leads_to_it() {
        let any = || arm(Vec::new());
        // match t { (_, true) => 1, (_, false) => 2, _ => 3 }: no outcome is left.
        let bools = vec![
            arm(vec![boolean(1, true)]),
            arm(vec![boolean(1, false)]),
            any(),
        ];
        assert_eq!(live(bools), [true, true, false]);
        // match t { (_, 1) => 1, (_, 1) => 2, _ => 3 } and with a guard on the first arm.
        let same = |first: (FlatPat, bool)| vec![first, arm(vec![int(1, 1)]), any()];
        assert_eq!(live(same(arm(vec![int(1, 1)]))), [true, false, true]);
        assert_eq!(live(same(guarded(vec![int(1, 1)]))), [true, true, true]);
        // match t { (_, 0..=5) => 1, (_, 6..=255) => 2, _ => 3 }: two tests, which rustc
        // does not add up; nor these of a slice's length: { [_, ..] => 1, [] => 2, _ => 3 }.
        let ranges = vec![
            arm(vec![range(1, Some(0), Some(5), true)]),
            arm(vec![range(1, Some(6), Some(255), true)]),
            any(),
        ];
        assert_eq!(live(ranges), [true, true, true]);
        let lengths = vec![
            arm(vec![slice(1, true, None)]),
            arm(vec![slice(0, false, None)]),
            any(),
        ];
        assert_eq!(live(lengths), [true, true, true]);
    }

    #[test]
    fn slice_patterns_sort_under_a_length_test_as_in_rustc() {
        let (success, failure) = (Some(Branch::Success), Some(Branch::Failure));
        // The test and the pattern, each a length and whether a longer slice passes.
        for (test, pat, expected) in [
            // Exactly two elements.
            ((2, false), (2, false), (true, success)),
            ((2, false), (3, false), (false, failure)),
            ((2, false), (1, false), (false, failure)),
            ((2, false), (3, true), (false, failure)),
            ((2, false), (2, true), (false, None)),
            ((2, false), (1, true), (false, None)),
            // At least two.
            ((2, true), (2, true), (true, success)),
            ((2, true), (2, false), (false, success)),
            ((2, true), (3, false), (false, success)),
            ((2, true), (3, true), (false, success)),
            ((2, true), (1, false), (false, failure)),
            ((2, true), (1, true), (false, None)),
        ] {
            assert_eq!(sort_length(test, pat), expected, "{test:?} {pat:?}");
        }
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

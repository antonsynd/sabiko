//! Drop elaboration (decision 55): a MIR pass after borrow checking.
//!
//! MIR building puts a [`TerminatorKind::Drop`] wherever a value with drop glue goes out of
//! scope, whether or not it still holds a value, and a cleanup scope ([`CleanupData`])
//! around the blocks where a panic must drop it, which also does not know what holds a
//! value. This pass makes both exact, from two forward dataflow analyses over *drop paths*:
//!
//! - A local whose type has drop glue is the root of a tree of drop paths: a struct with
//!   its own `impl Drop` is a leaf (its fields cannot be moved out, E0418, so it holds a
//!   value as a whole or not at all); a struct without one, or a tuple, has a child per
//!   field (element) with drop glue, in declaration order. The analyses track the leaves:
//!   "maybe initialised" and "maybe uninitialised", union at joins. A write initialises
//!   every leaf under the written place, a move, a drop and both storage markers
//!   uninitialise them; arguments start initialised.
//! - A drop of a path whose leaves are all initialised drops it whole (one call of its drop
//!   glue); all uninitialised, it is removed; a leaf that is maybe initialised is dropped
//!   behind its *drop flag*; any other path *opens*: each child in declaration order, by
//!   the same rules. That leaves a moved field out and drops the rest (`let b = p.B;`).
//! - An enum without its own `drop` has a child per field with drop glue of each variant.
//!   A write to the enum initialises all of them, whatever variant it writes: a leaf's
//!   state and flag say whether the enum was written and the leaf not moved out since,
//!   and a drop of a path inside a variant also reads, when it runs, whether each enum on
//!   its path holds that variant (rustc reads the discriminant in an open drop too). The
//!   variant cannot be decided when the enum is written: a write through a reference
//!   changes it unseen (`let r = if c { &mut E::A(..) } else { .. }; *r = E::B;`, #133,
//!   decision 91).
//! - An array is a leaf, unless a slice pattern moves elements out of it (`let [x, ..] =
//!   a;`, #45). Then its children are the parts of it those moves tell apart
//!   ([`crate::disjoint_parts`], as the borrow checker's move paths), and the parts no move
//!   touches. When it opens, its parts are dropped from the last to the first, as rustc
//!   drops them: the elements of a moved `x @ ..` in that order too, those of an untouched
//!   part from its first to its last. An index into such an array needs no path: the
//!   borrow checker requires the whole array to hold values there.
//! - Where a match shows that an enum holds another variant, rustc counts the payloads of
//!   the variants it does not hold, if the body moves out of them, as uninitialised, so a
//!   drop reached from there and from elsewhere opens them. Only for an array does that
//!   change the order of the drops, so only the parts of arrays are tracked that way
//!   ([`State::absent`]); their flags still say what holds a value.
//! - An assignment to a place that may hold a value drops the old value after the store:
//!   `old = move p; p = new; drop(old)`. If that drop panics, `p` already holds the new
//!   value and unwinding drops it in `p`'s place, as rustc does. Nothing is dropped when the
//!   place holds nothing (a first or deferred initialisation, or after a move).
//! - A cleanup scope drops its local under the union of the states at the points inside it
//!   that may panic (calls, drops, checked arithmetic, and the drop of an assignment's old
//!   value): unconditionally where it always holds a value there, behind its flag where
//!   only sometimes, not at all where never (then the scope needs no handler); a place
//!   inside a variant also behind the discriminants ([`crate::CleanupDrop::variants`]).
//! - An open drop runs its parts one after the other; while one part is dropped, a cleanup
//!   scope of its own drops the remaining parts, so a panic in one still drops the others.
//! - A flag is a `bool` local per leaf that needs one, kept equal to the leaf's state
//!   wherever the leaf is in scope: set when the leaf is written (after a call returns,
//!   on an edge block of its own), cleared before it is moved and at its storage markers,
//!   set on entry for an argument.
//!
//! The pass runs after borrow checking, which sees the drops as built, and before copy
//! forwarding and code generation. Run [`crate::simplify`] after it: removed drops leave
//! blocks that only jump.

use std::collections::BTreeMap;
use std::ops::Range;

use sabiko_resolve::Builtin;
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_span::Span;
use sabiko_types::{Mutability, TypeckResults};

use crate::{
    BasicBlock, BasicBlockData, BinOp, Body, CleanupData, CleanupDrop, CleanupScope, ConstValue,
    Constant, Local, LocalDecl, LocalKind, Operand, Place, PlaceElem, Rvalue, Statement,
    StatementKind, SubsliceKind, Terminator, TerminatorKind, Ty, UnOp,
};

/// Elaborates the drops of every body.
pub fn elaborate_all(bodies: &mut [Body], typeck: &TypeckResults) {
    for body in bodies {
        elaborate_body(body, typeck);
    }
}

/// Elaborates the drops of one body (see the module docs).
pub fn elaborate_body(body: &mut Body, typeck: &TypeckResults) {
    // The borrow checker was the last to need the false edges; the blocks only they reach
    // never run, so they are not elaborated (rustc's `CleanupPostBorrowck` comes first too).
    crate::simplify::remove_false_edges(body);
    let paths = DropPaths::new(body, typeck);
    if paths.nodes.is_empty() {
        return;
    }
    let states = Analysis::run(body, &paths);
    let plan = Plan::new(body, typeck, &paths, &states);
    plan.apply(body, &paths);
}

// ------------------------------------------------------------------------------------------
// Drop paths
// ------------------------------------------------------------------------------------------

/// One node of the drop-path forest.
#[derive(Debug)]
struct PathNode {
    place: Place,
    /// The children, by field (element) index, in declaration order; for an enum, by
    /// variant and field; for an array, by the offset its part begins at.
    children: Vec<(Option<usize>, usize, usize)>,
    /// Whether the children are parts of an array, dropped from the last to the first.
    is_array: bool,
    /// For a leaf (a struct or enum with its own `drop`), its index among the leaves.
    leaf: Option<usize>,
    /// For a path inside a variant of an enum: the enums (outermost first) and the
    /// discriminants they must hold for the path to hold a value at all. A drop of the
    /// path reads them when it runs (decision 91).
    conds: Vec<(Place, i128)>,
}

#[derive(Debug, Default)]
struct DropPaths {
    nodes: Vec<PathNode>,
    /// The root path of each local with drop glue, ordered so iterating it is
    /// deterministic (the flag writes for arguments are emitted in this order).
    roots: BTreeMap<Local, usize>,
    /// The node of each leaf.
    leaf_nodes: Vec<usize>,
    /// The enums a match tells the variant of whose payloads hold parts of arrays.
    tested: Vec<TestedEnum>,
    /// The enum in `tested` whose discriminant each temporary holds.
    discriminants: HashMap<Local, usize>,
    /// The variants (by enum and variant) whose payload each leaf is in; empty when `tested`
    /// is.
    payloads: Vec<Vec<(usize, usize)>>,
}

/// An enum whose discriminant the body reads.
#[derive(Debug)]
struct TestedEnum {
    node: usize,
    /// The discriminant of each variant.
    discrs: Vec<i128>,
}

/// What a place is to the drop paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lookup {
    /// The place is this path.
    Node(usize),
    /// The place is part of the value of this leaf, a struct with its own `drop`.
    InLeaf(usize),
    /// The place has no drop path: it is behind a reference, has no drop glue, or is (in)
    /// the return place.
    Untracked,
}

impl DropPaths {
    fn new(body: &Body, typeck: &TypeckResults) -> Self {
        let mut paths = Self::default();
        let moved = moved_places(body);
        for (index, decl) in body.locals.iter().enumerate() {
            if decl.kind == LocalKind::Return || !typeck.items.needs_drop(&decl.ty) {
                continue;
            }
            let local = Local(u32::try_from(index).expect("fewer than 2^32 locals"));
            let root = paths.add(&Place::local(local), &decl.ty, &[], &moved, typeck);
            paths.roots.insert(local, root);
        }
        paths.find_discriminants(body, typeck, &moved);
        paths
    }

    /// The payloads `leaf` is in ([`Self::payloads`]).
    fn payloads_of(&self, leaf: usize) -> &[(usize, usize)] {
        self.payloads.get(leaf).map_or(&[], Vec::as_slice)
    }

    /// Fills in `tested`, `discriminants` and `payloads`, only where the order of drops can
    /// depend on them: for the payloads something is moved out of, at the parts of arrays.
    fn find_discriminants(&mut self, body: &Body, typeck: &TypeckResults, moved: &MovedPlaces) {
        let mut in_array = vec![false; self.leaf_nodes.len()];
        for node in (0..self.nodes.len()).filter(|&node| self.nodes[node].is_array) {
            for leaf in self.leaves(node) {
                in_array[leaf] = true;
            }
        }
        if !in_array.contains(&true) {
            return;
        }
        self.payloads = vec![Vec::new(); self.leaf_nodes.len()];
        for stmt in body.blocks.iter().flat_map(|data| &data.statements) {
            let StatementKind::Assign(temp, Rvalue::Discriminant(place)) = &stmt.kind else {
                continue;
            };
            let (Lookup::Node(node), Ty::Adt(def, _)) = (self.lookup(place), place.ty(body)) else {
                continue;
            };
            let known = self.tested.iter().position(|e| e.node == node);
            let index = known.unwrap_or_else(|| {
                let index = self.tested.len();
                for &(variant, _, child) in &self.nodes[node].children {
                    let variant = variant.expect("the child of an enum is in a variant");
                    if moved.variants.contains(&place.clone().downcast(variant)) {
                        for leaf in self.leaves(child).into_iter().filter(|&l| in_array[l]) {
                            self.payloads[leaf].push((index, variant));
                        }
                    }
                }
                let variants = typeck.items.adt(def).variants();
                self.tested.push(TestedEnum {
                    node,
                    discrs: variants.iter().map(|v| v.discr).collect(),
                });
                index
            });
            self.discriminants.insert(temp.local, index);
        }
    }

    fn add(
        &mut self,
        place: &Place,
        ty: &Ty,
        conds: &[(Place, i128)],
        moved: &MovedPlaces,
        typeck: &TypeckResults,
    ) -> usize {
        let index = self.nodes.len();
        self.nodes.push(PathNode {
            place: place.clone(),
            children: Vec::new(),
            is_array: false,
            leaf: None,
            conds: conds.to_vec(),
        });
        // (variant, field, type, the variant's discriminant)
        let fields: Vec<(Option<usize>, usize, Ty, i128)> = match ty {
            Ty::Array(elem, len) if moved.elements.contains_key(place) => {
                self.nodes[index].is_array = true;
                for (part, is_moved) in array_parts(&moved.elements[place], *len) {
                    let start = usize::try_from(part.start).expect("a pattern reaches it");
                    let projection = PlaceElem::array_part(&part, *len);
                    let child = if let PlaceElem::Subslice { from, to, kind } = projection {
                        let kind = if is_moved {
                            SubsliceKind::ArrayDroppedBackwards
                        } else {
                            kind
                        };
                        let part = PlaceElem::Subslice { from, to, kind };
                        self.add_leaf(&place.clone().elem(part), conds)
                    } else {
                        let element = place.clone().elem(projection);
                        self.add(&element, elem, conds, moved, typeck)
                    };
                    self.nodes[index].children.push((None, start, child));
                }
                return index;
            }
            // Any other array is moved and dropped whole: nothing can be moved out of an
            // element by its index (E0420), so like a struct with its own `drop` it is one
            // leaf. A write to an element drops the element's old value.
            Ty::Adt(def, _) if typeck.items.drop_impl(*def).is_some() => {
                self.nodes[index].leaf = Some(self.leaf_nodes.len());
                self.leaf_nodes.push(index);
                return index;
            }
            // A type parameter is opaque: dropped whole (only the lints elaborate a generic
            // body; code generation sees its instances, decision 82).
            Ty::Array(..) | Ty::Param(_) | Ty::Assoc(_) => {
                self.nodes[index].leaf = Some(self.leaf_nodes.len());
                self.leaf_nodes.push(index);
                return index;
            }
            Ty::Adt(def, args) => {
                let adt = typeck.items.adt(*def);
                if adt.is_enum() {
                    adt.variants()
                        .iter()
                        .enumerate()
                        .flat_map(|(v, variant)| {
                            variant.fields.iter().enumerate().map(move |(f, fd)| {
                                (Some(v), f, adt.field_ty(&fd.ty, args), variant.discr)
                            })
                        })
                        .collect()
                } else {
                    adt.fields
                        .iter()
                        .enumerate()
                        .map(|(f, fd)| (None, f, adt.field_ty(&fd.ty, args), 0))
                        .collect()
                }
            }
            Ty::Tuple(elems) => elems
                .iter()
                .enumerate()
                .map(|(f, t)| (None, f, t.clone(), 0))
                .collect(),
            other => {
                unreachable!("a type with drop glue is a struct, enum or tuple, not {other:?}")
            }
        };
        for (variant, field, field_ty, discr) in fields {
            if typeck.items.needs_drop(&field_ty) {
                let (child_place, child_conds) = match variant {
                    Some(v) => {
                        let mut c = conds.to_vec();
                        c.push((place.clone(), discr));
                        (place.clone().downcast(v).field(field, field_ty.clone()), c)
                    }
                    None => (place.clone().field(field, field_ty.clone()), conds.to_vec()),
                };
                let child = self.add(&child_place, &field_ty, &child_conds, moved, typeck);
                self.nodes[index].children.push((variant, field, child));
            }
        }
        index
    }

    /// Adds a path that is a leaf whatever its type: a part of an array.
    fn add_leaf(&mut self, place: &Place, conds: &[(Place, i128)]) -> usize {
        let index = self.nodes.len();
        self.nodes.push(PathNode {
            place: place.clone(),
            children: Vec::new(),
            is_array: false,
            leaf: Some(self.leaf_nodes.len()),
            conds: conds.to_vec(),
        });
        self.leaf_nodes.push(index);
        index
    }

    fn lookup(&self, place: &Place) -> Lookup {
        let Some(&mut_root) = self.roots.get(&place.local) else {
            return Lookup::Untracked;
        };
        let mut node = mut_root;
        let mut variant = None;
        for elem in &place.projection {
            if self.nodes[node].leaf.is_some() {
                return Lookup::InLeaf(node);
            }
            let field = match elem {
                PlaceElem::Field(field, _) => *field,
                PlaceElem::Downcast(v) => {
                    variant = Some(*v);
                    continue;
                }
                // An element moved out of an array, a part of its own.
                PlaceElem::ConstantIndex { offset, .. } => {
                    usize::try_from(*offset).expect("a pattern reaches it")
                }
                // `x @ ..` may cover several parts ([`Self::leaves_of_place`]).
                PlaceElem::Deref | PlaceElem::Index(_) | PlaceElem::Subslice { .. } => {
                    return Lookup::Untracked
                }
            };
            let selector = variant.take();
            match self.nodes[node]
                .children
                .iter()
                .find(|(v, f, _)| *v == selector && *f == field)
            {
                Some(&(_, _, child)) => node = child,
                None => return Lookup::Untracked,
            }
        }
        if variant.is_some() {
            // `(e as V)` itself is never a place of its own.
            return Lookup::Untracked;
        }
        Lookup::Node(node)
    }

    /// The leaves under `node`, in declaration order.
    fn leaves(&self, node: usize) -> Vec<usize> {
        let mut out = Vec::new();
        self.collect_leaves(node, &mut out);
        out
    }

    fn collect_leaves(&self, node: usize, out: &mut Vec<usize>) {
        match self.nodes[node].leaf {
            Some(leaf) => out.push(leaf),
            None => {
                for &(_, _, child) in &self.nodes[node].children {
                    self.collect_leaves(child, out);
                }
            }
        }
    }

    /// The leaves a write to, or a move out of, `place` changes.
    fn leaves_of_place(&self, place: &Place) -> Vec<usize> {
        if let Some(elem @ PlaceElem::Subslice { .. }) = place.projection.last() {
            let array = place.prefix(place.projection.len() - 1);
            let (Lookup::Node(node), Some(range)) = (self.lookup(&array), elem.array_range())
            else {
                return Vec::new();
            };
            return self.nodes[node]
                .children
                .iter()
                .filter(|(_, start, _)| range.contains(&(*start as u64)))
                .flat_map(|&(_, _, child)| self.leaves(child))
                .collect();
        }
        match self.lookup(place) {
            Lookup::Node(node) => self.leaves(node),
            Lookup::InLeaf(_) | Lookup::Untracked => Vec::new(),
        }
    }

    fn leaves_of_local(&self, local: Local) -> Vec<usize> {
        self.roots
            .get(&local)
            .map_or_else(Vec::new, |&root| self.leaves(root))
    }
}

/// What the moves of a body move out of.
#[derive(Default)]
struct MovedPlaces {
    /// The ranges of elements that slice patterns move out of each array.
    elements: HashMap<Place, Vec<Range<u64>>>,
    /// The variants (`(e as V)`) something is moved out of.
    variants: HashSet<Place>,
}

fn moved_places(body: &Body) -> MovedPlaces {
    let mut out = MovedPlaces::default();
    let mut note = |place: &Place| {
        for (at, elem) in place.projection.iter().enumerate() {
            if let Some(range) = elem.array_range() {
                let ranges = out.elements.entry(place.prefix(at)).or_default();
                ranges.push(range);
            } else if let PlaceElem::Downcast(_) = elem {
                out.variants.insert(place.prefix(at + 1));
            }
        }
    };
    for data in &body.blocks {
        for stmt in &data.statements {
            if let StatementKind::Assign(_, rvalue) = &stmt.kind {
                rvalue_moves(rvalue).into_iter().for_each(&mut note);
            }
        }
        if let TerminatorKind::Call { args, .. } = &data.terminator().kind {
            for arg in args {
                if let Operand::Move(place) = arg {
                    note(place);
                }
            }
        }
    }
    out
}

/// The parts of an array of `len` elements that the ranges `moved` out of it tell apart, in
/// order, with whether any of them covers the part.
fn array_parts(moved: &[Range<u64>], len: u64) -> Vec<(Range<u64>, bool)> {
    let mut parts = Vec::new();
    let mut end = 0;
    for part in crate::disjoint_parts(moved) {
        if end < part.start {
            parts.push((end..part.start, false));
        }
        end = part.end;
        parts.push((part, true));
    }
    if end < len {
        parts.push((end..len, false));
    }
    parts
}

// ------------------------------------------------------------------------------------------
// Dataflow
// ------------------------------------------------------------------------------------------

/// "Maybe initialised" and "maybe uninitialised", one bit per leaf each.
#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    init: Vec<bool>,
    uninit: Vec<bool>,
    /// The leaves in the payload of a variant that a match may have shown the enum does not
    /// hold: maybe uninitialised to rustc. Empty when [`DropPaths::tested`] is, as for almost
    /// every body.
    absent: Vec<bool>,
    /// The same for the last match on each of [`DropPaths::tested`].
    outcomes: Vec<Outcomes>,
}

/// What the tests of a match may have told about an enum, one bit per variant each. They
/// test for one variant after the other, and again for a later arm, where rustc switches
/// once: a test whose outcome an earlier one decided tells nothing new.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Outcomes {
    /// No test has found a variant or tested for this one.
    untested: Vec<bool>,
    /// A test has found this variant.
    found: Vec<bool>,
    /// A test for this variant has failed, and none has found another.
    failed: Vec<bool>,
}

impl Outcomes {
    fn new(variants: usize, untested: bool) -> Self {
        Self {
            untested: vec![untested; variants],
            found: vec![false; variants],
            failed: vec![false; variants],
        }
    }

    /// Whether the enum may be known not to hold `variant`.
    fn rule_out(&self, variant: usize) -> bool {
        self.failed[variant] || (0..self.found.len()).any(|v| v != variant && self.found[v])
    }

    /// The effect of an edge of a test for `variant`: the one it `holds` on, or the other.
    fn test(&mut self, variant: usize, holds: bool) {
        if holds {
            let possible = self.untested[variant] || self.found[variant];
            *self = Self::new(self.found.len(), false);
            self.found[variant] = possible;
        } else {
            self.found[variant] = false;
            self.failed[variant] |= self.untested[variant];
            self.untested[variant] = false;
        }
    }

    /// Merges `other` in; returns whether anything changed.
    fn join(&mut self, other: &Self) -> bool {
        join_bits(&mut self.untested, &other.untested)
            | join_bits(&mut self.found, &other.found)
            | join_bits(&mut self.failed, &other.failed)
    }
}

/// What a leaf holds at a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LeafState {
    Init,
    Uninit,
    Maybe,
}

impl State {
    fn bottom(paths: &DropPaths) -> Self {
        let leaves = paths.leaf_nodes.len();
        let outcomes = |e: &TestedEnum| Outcomes::new(e.discrs.len(), false);
        Self {
            init: vec![false; leaves],
            uninit: vec![false; leaves],
            absent: vec![false; if paths.tested.is_empty() { 0 } else { leaves }],
            outcomes: paths.tested.iter().map(outcomes).collect(),
        }
    }

    fn set(&mut self, paths: &DropPaths, leaves: &[usize], init: bool) {
        for &leaf in leaves {
            self.init[leaf] = init;
            self.uninit[leaf] = !init;
            if let Some(absent) = self.absent.get_mut(leaf) {
                *absent = false;
            }
            if init {
                for &(index, _) in paths.payloads_of(leaf) {
                    self.outcomes[index] = Outcomes::new(paths.tested[index].discrs.len(), false);
                }
            }
        }
    }

    /// Another match on an enum of [`DropPaths::tested`] begins: what the last one told
    /// stays.
    fn begin_match(&mut self, paths: &DropPaths, index: usize) {
        for (leaf, payloads) in paths.payloads.iter().enumerate() {
            for &(_, variant) in payloads.iter().filter(|&&(e, _)| e == index) {
                self.absent[leaf] |= self.outcomes[index].rule_out(variant);
            }
        }
        self.outcomes[index] = Outcomes::new(paths.tested[index].discrs.len(), true);
    }

    /// Merges `other` in; returns whether anything changed.
    fn join(&mut self, other: &State) -> bool {
        let mut changed = join_bits(&mut self.init, &other.init)
            | join_bits(&mut self.uninit, &other.uninit)
            | join_bits(&mut self.absent, &other.absent);
        for (a, b) in self.outcomes.iter_mut().zip(&other.outcomes) {
            changed |= a.join(b);
        }
        changed
    }

    /// A leaf neither analysis reaches (dead code) counts as holding nothing.
    fn leaf(&self, paths: &DropPaths, leaf: usize) -> LeafState {
        let ruled_out = |&(e, v): &(usize, usize)| self.outcomes[e].rule_out(v);
        let uninit = self.uninit[leaf]
            || self.absent.get(leaf) == Some(&true)
            || paths.payloads_of(leaf).iter().any(ruled_out);
        match (self.init[leaf], uninit) {
            (true, false) => LeafState::Init,
            (true, true) => LeafState::Maybe,
            (false, _) => LeafState::Uninit,
        }
    }
}

/// Sets the bits of `into` that `from` has; returns whether any was not set.
fn join_bits(into: &mut [bool], from: &[bool]) -> bool {
    let mut changed = false;
    for (a, &b) in into.iter_mut().zip(from) {
        if b && !*a {
            *a = true;
            changed = true;
        }
    }
    changed
}

/// The places an rvalue moves out of.
fn rvalue_moves(rvalue: &Rvalue) -> Vec<&Place> {
    rvalue
        .operands()
        .into_iter()
        .filter_map(|op| match op {
            Operand::Move(place) => Some(place),
            _ => None,
        })
        .collect()
}

fn apply_statement(paths: &DropPaths, state: &mut State, stmt: &Statement) {
    match &stmt.kind {
        StatementKind::Assign(place, rvalue) => {
            for moved in rvalue_moves(rvalue) {
                state.set(paths, &paths.leaves_of_place(moved), false);
            }
            if let (Rvalue::Discriminant(_), Some(&index)) =
                (rvalue, paths.discriminants.get(&place.local))
            {
                state.begin_match(paths, index);
            }
            state.set(paths, &paths.leaves_of_place(place), true);
        }
        StatementKind::StorageLive(local) | StatementKind::StorageDead(local) => {
            state.set(paths, &paths.leaves_of_local(*local), false);
        }
        StatementKind::PlaceMention(_) | StatementKind::FakeRead(..) | StatementKind::Nop => {}
    }
}

/// The effect of a terminator before control leaves the block: a call's arguments are
/// moved into the callee, a drop takes its place's value.
fn apply_terminator_start(paths: &DropPaths, state: &mut State, term: &Terminator) {
    match &term.kind {
        TerminatorKind::Call { args, .. } => {
            for arg in args {
                if let Operand::Move(place) = arg {
                    state.set(paths, &paths.leaves_of_place(place), false);
                }
            }
        }
        TerminatorKind::Drop { place, .. } => {
            state.set(paths, &paths.leaves_of_place(place), false);
        }
        _ => {}
    }
}

/// The effect of a terminator as its successors see it.
fn apply_terminator(paths: &DropPaths, state: &mut State, term: &Terminator) {
    apply_terminator_start(paths, state, term);
    if let TerminatorKind::Call { destination, .. } = &term.kind {
        state.set(paths, &paths.leaves_of_place(destination), true);
    }
}

/// The enum (of [`DropPaths::tested`]) and the variant `term` tests it for: it holds the
/// variant on the first edge.
fn tested_variant(paths: &DropPaths, term: &TerminatorKind) -> Option<(usize, usize)> {
    let TerminatorKind::SwitchInt { discr, targets, .. } = term else {
        return None;
    };
    let &index = paths.discriminants.get(&discr.place()?.local)?;
    let &[(value, _)] = &targets[..] else {
        return None;
    };
    #[allow(clippy::cast_possible_wrap)]
    let is_tested = |&discr: &i128| discr == value as i128;
    let variant = paths.tested[index].discrs.iter().position(is_tested)?;
    Some((index, variant))
}

/// The state on entry to every block.
struct Analysis {
    entry: Vec<State>,
}

impl Analysis {
    fn run(body: &Body, paths: &DropPaths) -> Self {
        let mut entry = vec![State::bottom(paths); body.blocks.len()];
        let mut start = State::bottom(paths);
        for (&local, &root) in &paths.roots {
            let is_arg = body.local_decl(local).kind == LocalKind::Arg;
            start.set(paths, &paths.leaves(root), is_arg);
        }
        entry[0] = start;
        let mut visited = vec![false; body.blocks.len()];
        let mut queue = std::collections::VecDeque::from([BasicBlock::START]);
        while let Some(bb) = queue.pop_front() {
            visited[bb.index()] = true;
            let mut state = entry[bb.index()].clone();
            let data = body.block(bb);
            for stmt in &data.statements {
                apply_statement(paths, &mut state, stmt);
            }
            apply_terminator(paths, &mut state, data.terminator());
            let term = &data.terminator().kind;
            let test = tested_variant(paths, term);
            // Both edges of a test may lead to one block.
            for (edge, succ) in term.successors().into_iter().enumerate() {
                let changed = match test {
                    Some((index, variant)) => {
                        let mut state = state.clone();
                        state.outcomes[index].test(variant, edge == 0);
                        entry[succ.index()].join(&state)
                    }
                    None => entry[succ.index()].join(&state),
                };
                if (changed || !visited[succ.index()]) && !queue.contains(&succ) {
                    queue.push_back(succ);
                }
            }
        }
        Self { entry }
    }
}

// ------------------------------------------------------------------------------------------
// Decisions
// ------------------------------------------------------------------------------------------

/// One drop of an elaborated drop: `place`, behind the flag of a leaf if any, and for a
/// place inside a variant, behind the discriminants of the enums on its path.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Action {
    place: Place,
    flag: Option<usize>,
    variants: Vec<(Place, i128)>,
}

/// How to drop the path `node` given the state of each leaf (see the module docs).
fn drop_actions(paths: &DropPaths, node: usize, leaf: &dyn Fn(usize) -> LeafState) -> Vec<Action> {
    let mut out = Vec::new();
    collect_actions(paths, node, leaf, &mut out);
    out
}

fn collect_actions(
    paths: &DropPaths,
    node: usize,
    leaf: &dyn Fn(usize) -> LeafState,
    out: &mut Vec<Action>,
) {
    let states: Vec<LeafState> = paths.leaves(node).into_iter().map(leaf).collect();
    if states.iter().all(|&s| s == LeafState::Uninit) {
        return;
    }
    let place = paths.nodes[node].place.clone();
    // A path inside a variant holds a value only when its enum holds that variant, which
    // is read when the drop runs: the enum may have been written through a reference
    // since its own write (decision 91).
    let variants = paths.nodes[node].conds.clone();
    if states.iter().all(|&s| s == LeafState::Init) {
        out.push(Action {
            place,
            flag: None,
            variants,
        });
        return;
    }
    if let Some(leaf) = paths.nodes[node].leaf {
        out.push(Action {
            place,
            flag: Some(leaf),
            variants,
        });
        return;
    }
    let children = paths.nodes[node]
        .children
        .iter()
        .map(|&(_, _, child)| child);
    if paths.nodes[node].is_array {
        children
            .rev()
            .for_each(|child| collect_actions(paths, child, leaf, out));
    } else {
        children.for_each(|child| collect_actions(paths, child, leaf, out));
    }
}

/// Whether a statement may panic: checked integer arithmetic, division, remainder and
/// shifts (in any build mode, so the MIR is the same in both), the bounds check of any
/// array or slice element it reads, writes or borrows, and the bounds of a sub-slice.
pub fn statement_may_panic(body: &Body, stmt: &Statement) -> bool {
    if let StatementKind::PlaceMention(place) = &stmt.kind {
        return place.has_index();
    }
    let StatementKind::Assign(dest, rvalue) = &stmt.kind else {
        return false;
    };
    if dest.has_index() || crate::rvalue_places(rvalue).any(Place::has_index) {
        return true;
    }
    match rvalue {
        Rvalue::BinaryOp(
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Rem
            | BinOp::Shl
            | BinOp::Shr,
            lhs,
            _,
        ) => lhs.ty(body).is_integer(),
        Rvalue::UnaryOp(UnOp::Neg, op) => op.ty(body).is_integer(),
        Rvalue::Subslice(..) => true,
        _ => false,
    }
}

/// Whether a terminator may panic: a call (other than printing) or a drop.
fn terminator_may_panic(typeck: &TypeckResults, term: &Terminator) -> bool {
    match &term.kind {
        TerminatorKind::Call { func, .. } => !matches!(
            typeck.items.builtin(*func),
            Some(Builtin::Print | Builtin::PrintLine)
        ),
        TerminatorKind::Drop { .. } => true,
        _ => false,
    }
}

/// Everything the rewrite needs, decided from the analysis before anything changes.
struct Plan {
    /// For each unelaborated `Drop` terminator, by block: what it drops.
    drops: HashMap<BasicBlock, Vec<Action>>,
    /// For each assignment (statement location) or call (terminator) to a place that may
    /// hold a value: how to drop the old value, as places of the assigned place.
    old_values: HashMap<(BasicBlock, usize), Vec<Action>>,
    /// Each cleanup scope's drops.
    handlers: Vec<Vec<Action>>,
    /// Which leaves need a drop flag.
    flagged: Vec<bool>,
}

impl Plan {
    fn new(body: &Body, typeck: &TypeckResults, paths: &DropPaths, analysis: &Analysis) -> Self {
        let leaves = paths.leaf_nodes.len();
        // The union of the states at the points that may panic in each cleanup scope.
        let mut panic_states = vec![State::bottom(paths); body.cleanups.len()];
        let mut drops = HashMap::default();
        let mut old_values = HashMap::default();
        let panic_at = |panic_states: &mut Vec<State>, chain: &[CleanupScope], state: &State| {
            for scope in chain {
                panic_states[scope.index()].join(state);
            }
        };
        for bb in body.block_ids() {
            let data = body.block(bb);
            let chain = body.cleanup_chain(bb);
            let mut state = analysis.entry[bb.index()].clone();
            for (i, stmt) in data.statements.iter().enumerate() {
                if statement_may_panic(body, stmt) {
                    panic_at(&mut panic_states, &chain, &state);
                }
                let before = state.clone();
                apply_statement(paths, &mut state, stmt);
                if let StatementKind::Assign(place, _) = &stmt.kind {
                    let actions = old_value_actions(body, typeck, paths, place, &before);
                    if !actions.is_empty() {
                        // The old value is dropped after the store.
                        panic_at(&mut panic_states, &chain, &state);
                        old_values.insert((bb, i), actions);
                    }
                }
            }
            let term = data.terminator();
            if let TerminatorKind::Call { destination, .. } = &term.kind {
                let actions = old_value_actions(body, typeck, paths, destination, &state);
                if !actions.is_empty() {
                    old_values.insert((bb, data.statements.len()), actions);
                }
            }
            let before_term = state.clone();
            apply_terminator_start(paths, &mut state, term);
            if let TerminatorKind::Drop { place, .. } = &term.kind {
                let actions = match paths.lookup(place) {
                    Lookup::Node(node) => {
                        drop_actions(paths, node, &|l| before_term.leaf(paths, l))
                    }
                    Lookup::InLeaf(_) | Lookup::Untracked => Vec::new(),
                };
                if !actions.is_empty() {
                    panic_at(&mut panic_states, &chain, &state);
                }
                drops.insert(bb, actions);
            } else if terminator_may_panic(typeck, term) {
                panic_at(&mut panic_states, &chain, &state);
            }
        }
        let handlers: Vec<Vec<Action>> = body
            .cleanups
            .iter()
            .zip(&panic_states)
            .map(|(cleanup, state)| match paths.roots.get(&cleanup.local) {
                Some(&root) => drop_actions(paths, root, &|l| state.leaf(paths, l)),
                None => Vec::new(),
            })
            .collect();
        let mut flagged = vec![false; leaves];
        for action in drops
            .values()
            .chain(old_values.values())
            .chain(&handlers)
            .flatten()
        {
            if let Some(leaf) = action.flag {
                flagged[leaf] = true;
            }
        }
        Self {
            drops,
            old_values,
            handlers,
            flagged,
        }
    }
}

/// How to drop the value `place` holds before an assignment overwrites it.
fn old_value_actions(
    body: &Body,
    typeck: &TypeckResults,
    paths: &DropPaths,
    place: &Place,
    state: &State,
) -> Vec<Action> {
    if place.local == Local::RETURN || !typeck.items.needs_drop(&place.ty(body)) {
        return Vec::new();
    }
    match paths.lookup(place) {
        Lookup::Node(node) => drop_actions(paths, node, &|l| state.leaf(paths, l)),
        // A field of a value with its own `drop` holds a value whenever that value does.
        Lookup::InLeaf(node) => {
            let leaf = paths.nodes[node].leaf.expect("a leaf");
            let variants = paths.nodes[node].conds.clone();
            match state.leaf(paths, leaf) {
                LeafState::Init => vec![Action {
                    place: place.clone(),
                    flag: None,
                    variants,
                }],
                LeafState::Maybe => vec![Action {
                    place: place.clone(),
                    flag: Some(leaf),
                    variants,
                }],
                LeafState::Uninit => Vec::new(),
            }
        }
        // Behind a reference: always a value.
        Lookup::Untracked => vec![Action {
            place: place.clone(),
            flag: None,
            variants: Vec::new(),
        }],
    }
}

// ------------------------------------------------------------------------------------------
// Rewrite
// ------------------------------------------------------------------------------------------

fn assign_bool(flag: Local, value: bool, span: sabiko_span::Span) -> Statement {
    Statement {
        kind: StatementKind::Assign(
            Place::local(flag),
            Rvalue::Use(Operand::Constant(Constant {
                ty: Ty::BOOL,
                value: ConstValue::Bool(value),
                span,
            })),
        ),
        span,
    }
}

struct Rewriter<'a> {
    body: &'a mut Body,
    paths: &'a DropPaths,
    /// The flag local of each flagged leaf.
    flags: Vec<Option<Local>>,
}

impl Plan {
    fn apply(self, body: &mut Body, paths: &DropPaths) {
        let mut rw = Rewriter {
            body,
            paths,
            flags: vec![None; paths.leaf_nodes.len()],
        };
        for (leaf, &needed) in self.flagged.iter().enumerate() {
            if needed {
                let place = &paths.nodes[paths.leaf_nodes[leaf]].place;
                let span = rw.body.local_decl(place.local).span;
                rw.flags[leaf] = Some(rw.new_temp(Ty::BOOL, span));
            }
        }
        for (i, actions) in self.handlers.iter().enumerate() {
            let flags = rw.flags.clone();
            let drops = Rewriter::cleanup_drops(actions, &|leaf| flags[leaf]);
            rw.body.cleanups[i].drops = drops;
        }
        let original = rw.body.blocks.len();
        for b in 0..original {
            let bb = BasicBlock(u32::try_from(b).expect("fewer than 2^32 blocks"));
            rw.rewrite_block(bb, &self);
        }
    }
}

impl Rewriter<'_> {
    fn new_temp(&mut self, ty: Ty, span: sabiko_span::Span) -> Local {
        let local = Local(u32::try_from(self.body.locals.len()).expect("fewer than 2^32 locals"));
        self.body.locals.push(LocalDecl {
            ty,
            mutability: Mutability::Mut,
            kind: LocalKind::Temp,
            name: None,
            span,
            source: None,
            match_span: None,
        });
        local
    }

    fn new_block(&mut self, cleanup: Option<CleanupScope>) -> BasicBlock {
        let bb = BasicBlock(u32::try_from(self.body.blocks.len()).expect("fewer than 2^32 blocks"));
        self.body.blocks.push(BasicBlockData {
            statements: Vec::new(),
            terminator: None,
            cleanup,
        });
        bb
    }

    fn cleanup_drops(
        actions: &[Action],
        flag_of: &dyn Fn(usize) -> Option<Local>,
    ) -> Vec<CleanupDrop> {
        actions
            .iter()
            .map(|a| CleanupDrop {
                place: a.place.clone(),
                flag: a.flag.and_then(flag_of),
                variants: a.variants.clone(),
            })
            .collect()
    }

    /// `flag = value` for the flagged leaves among `leaves`. A leaf inside a variant of an
    /// enum is flagged as holding a value whichever variant the enum holds: its drop also
    /// reads the discriminant (decision 91).
    fn flag_writes(
        &self,
        leaves: &[usize],
        value: bool,
        span: sabiko_span::Span,
    ) -> Vec<Statement> {
        leaves
            .iter()
            .filter_map(|&leaf| self.flags[leaf])
            .map(|flag| assign_bool(flag, value, span))
            .collect()
    }

    fn rewrite_block(&mut self, bb: BasicBlock, plan: &Plan) {
        let data = std::mem::take(&mut self.body.blocks[bb.index()]);
        let cleanup = data.cleanup;
        let statement_count = data.statements.len();
        let mut cur = bb;
        let mut stmts: Vec<Statement> = Vec::new();
        if bb == BasicBlock::START {
            // Arguments hold their values on entry.
            for (&local, &root) in &self.paths.roots {
                if self.body.local_decl(local).kind == LocalKind::Arg {
                    let span = self.body.local_decl(local).span;
                    stmts.extend(self.flag_writes(&self.paths.leaves(root), true, span));
                }
            }
        }
        for (i, stmt) in data.statements.into_iter().enumerate() {
            match &stmt.kind {
                StatementKind::Assign(place, rvalue) => {
                    let place = place.clone();
                    for moved in rvalue_moves(rvalue) {
                        stmts.extend(self.flag_writes(
                            &self.paths.leaves_of_place(moved),
                            false,
                            stmt.span,
                        ));
                    }
                    let written = self.paths.leaves_of_place(&place);
                    let span = stmt.span;
                    if let Some(actions) = plan.old_values.get(&(bb, i)) {
                        let (old, flags) = self.save_old_value(&place, actions, &mut stmts, span);
                        stmts.push(stmt);
                        stmts.extend(self.flag_writes(&written, true, span));
                        let cont = self.new_block(cleanup);
                        let entry = self.drop_chain(&old, &flags, cleanup, cont, span);
                        self.finish(
                            cur,
                            stmts,
                            TerminatorKind::Goto { target: entry },
                            span,
                            cleanup,
                        );
                        cur = cont;
                        stmts = Vec::new();
                    } else {
                        stmts.push(stmt);
                        stmts.extend(self.flag_writes(&written, true, span));
                    }
                }
                StatementKind::StorageLive(local) | StatementKind::StorageDead(local) => {
                    let leaves = self.paths.leaves_of_local(*local);
                    let span = stmt.span;
                    stmts.push(stmt);
                    stmts.extend(self.flag_writes(&leaves, false, span));
                }
                StatementKind::PlaceMention(_) | StatementKind::Nop => stmts.push(stmt),
                // Only the borrow checker reads it; code generation never sees one.
                StatementKind::FakeRead(..) => {}
            }
        }
        let term = data.terminator.expect("a built block has a terminator");
        let call_old = plan.old_values.get(&(bb, statement_count));
        let drops = plan.drops.get(&bb);
        let kind =
            self.rewrite_terminator(term.kind, &mut stmts, call_old, drops, cleanup, term.span);
        self.finish(cur, stmts, kind, term.span, cleanup);
    }

    /// The terminator of a rewritten block, with the statements before it: flags cleared
    /// for the arguments a call moves and set for its destination (on an edge block of its
    /// own), and a `Drop` replaced by its elaborated drops.
    fn rewrite_terminator(
        &mut self,
        kind: TerminatorKind,
        stmts: &mut Vec<Statement>,
        call_old: Option<&Vec<Action>>,
        drops: Option<&Vec<Action>>,
        cleanup: Option<CleanupScope>,
        span: Span,
    ) -> TerminatorKind {
        match kind {
            TerminatorKind::Call {
                func,
                generic_args,
                args,
                destination,
                target,
                fn_span,
            } => {
                for arg in &args {
                    if let Operand::Move(place) = arg {
                        stmts.extend(self.flag_writes(
                            &self.paths.leaves_of_place(place),
                            false,
                            span,
                        ));
                    }
                }
                let mut after =
                    self.flag_writes(&self.paths.leaves_of_place(&destination), true, span);
                let mut saved = None;
                if let Some(actions) = call_old {
                    // Not produced by MIR building, which evaluates the right-hand side of
                    // an assignment into a temporary first; kept correct regardless.
                    debug_assert!(
                        false,
                        "a call writes into a place holding a value with drop glue"
                    );
                    saved = Some(self.save_old_value(&destination, actions, stmts, span));
                }
                let target = match target {
                    Some(target) if !after.is_empty() || saved.is_some() => {
                        let edge = self.new_block(cleanup);
                        let exit = match saved {
                            Some((old, flags)) => {
                                self.drop_chain(&old, &flags, cleanup, target, span)
                            }
                            None => target,
                        };
                        let after = std::mem::take(&mut after);
                        self.finish(
                            edge,
                            after,
                            TerminatorKind::Goto { target: exit },
                            span,
                            cleanup,
                        );
                        Some(edge)
                    }
                    other => other,
                };
                TerminatorKind::Call {
                    func,
                    generic_args,
                    args,
                    destination,
                    target,
                    fn_span,
                }
            }
            TerminatorKind::Drop { target, .. } => {
                let actions = drops.cloned().unwrap_or_default();
                let flags: Vec<Option<Local>> = actions
                    .iter()
                    .map(|a| a.flag.and_then(|l| self.flags[l]))
                    .collect();
                let entry = self.drop_chain(&actions, &flags, cleanup, target, span);
                TerminatorKind::Goto { target: entry }
            }
            other => other,
        }
    }

    /// Before an assignment to `place`: moves its old value into a fresh temporary and
    /// copies the flags the old value's drop reads (the assignment sets them). Returns the
    /// drops of the old value, as places of the temporary, and their flags.
    fn save_old_value(
        &mut self,
        place: &Place,
        actions: &[Action],
        stmts: &mut Vec<Statement>,
        span: sabiko_span::Span,
    ) -> (Vec<Action>, Vec<Option<Local>>) {
        debug_assert!(
            !place
                .projection
                .iter()
                .any(|e| matches!(e, PlaceElem::Downcast(_))),
            "MIR building writes no place inside a variant: {place:?}"
        );
        let ty = place.ty(self.body);
        let old = self.new_temp(ty, span);
        let mut flags = Vec::new();
        let mut rebased = Vec::new();
        for action in actions {
            let flag = match action.flag.and_then(|leaf| self.flags[leaf]) {
                Some(flag) => {
                    let copy = self.new_temp(Ty::BOOL, span);
                    stmts.push(Statement {
                        kind: StatementKind::Assign(
                            Place::local(copy),
                            Rvalue::Use(Operand::Copy(Place::local(flag))),
                        ),
                        span,
                    });
                    Some(copy)
                }
                None => None,
            };
            flags.push(flag);
            // The enums at or under `place` move into `old` with the value, and their tests
            // follow it. An enum enclosing `place` would mean a write into a variant's
            // field, which holds that variant by construction: its test is dropped, so
            // every guard stays on the dropped place's local. MIR building never writes
            // under a `Downcast` (variants are built whole), so none is today.
            let variants = action
                .variants
                .iter()
                .filter(|(e, _)| e.projection.starts_with(&place.projection))
                .map(|(e, discr)| (rebase(e, place, old), *discr))
                .collect();
            rebased.push(Action {
                place: rebase(&action.place, place, old),
                flag: None,
                variants,
            });
        }
        stmts.push(Statement {
            kind: StatementKind::Assign(
                Place::local(old),
                Rvalue::Use(Operand::Move(place.clone())),
            ),
            span,
        });
        (rebased, flags)
    }

    /// Blocks that drop `actions` one after the other, each behind its flag if it has one,
    /// then go to `exit`; returns the first. While one is dropped, a cleanup scope of its
    /// own drops the ones after it.
    fn drop_chain(
        &mut self,
        actions: &[Action],
        flags: &[Option<Local>],
        cleanup: Option<CleanupScope>,
        exit: BasicBlock,
        span: sabiko_span::Span,
    ) -> BasicBlock {
        let mut next = exit;
        for k in (0..actions.len()).rev() {
            let rest: Vec<CleanupDrop> = actions[k + 1..]
                .iter()
                .zip(&flags[k + 1..])
                .map(|(a, &flag)| CleanupDrop {
                    place: a.place.clone(),
                    flag,
                    variants: a.variants.clone(),
                })
                .collect();
            let drop_cleanup = if rest.is_empty() {
                cleanup
            } else {
                let scope = CleanupScope(
                    u32::try_from(self.body.cleanups.len())
                        .expect("fewer than 2^32 cleanup scopes"),
                );
                self.body.cleanups.push(CleanupData {
                    parent: cleanup,
                    local: actions[k].place.local,
                    drops: rest,
                });
                Some(scope)
            };
            let drop_block = self.new_block(drop_cleanup);
            self.finish(
                drop_block,
                Vec::new(),
                TerminatorKind::Drop {
                    place: actions[k].place.clone(),
                    target: next,
                },
                span,
                drop_cleanup,
            );
            // The discriminant tests, outermost first, run after the flag's: an enum is
            // read only once it is known to hold a value.
            let mut test = drop_block;
            for (enum_place, discr) in actions[k].variants.iter().rev() {
                let d = self.new_temp(Ty::Prim(sabiko_resolve::PrimTy::Isize), span);
                let block = self.new_block(cleanup);
                self.finish(
                    block,
                    vec![Statement {
                        kind: StatementKind::Assign(
                            Place::local(d),
                            Rvalue::Discriminant(enum_place.clone()),
                        ),
                        span,
                    }],
                    TerminatorKind::SwitchInt {
                        discr: Operand::Copy(Place::local(d)),
                        #[allow(clippy::cast_sign_loss)]
                        targets: vec![(*discr as u128, test)],
                        otherwise: next,
                    },
                    span,
                    cleanup,
                );
                test = block;
            }
            let drop_block = test;
            next = match flags[k] {
                Some(flag) => {
                    let switch = self.new_block(cleanup);
                    self.finish(
                        switch,
                        Vec::new(),
                        TerminatorKind::SwitchInt {
                            discr: Operand::Copy(Place::local(flag)),
                            targets: vec![(0, next)],
                            otherwise: drop_block,
                        },
                        span,
                        cleanup,
                    );
                    switch
                }
                None => drop_block,
            };
        }
        next
    }

    fn finish(
        &mut self,
        bb: BasicBlock,
        statements: Vec<Statement>,
        kind: TerminatorKind,
        span: sabiko_span::Span,
        cleanup: Option<CleanupScope>,
    ) {
        self.body.blocks[bb.index()] = BasicBlockData {
            statements,
            terminator: Some(Terminator { kind, span }),
            cleanup,
        };
    }
}

/// `place`, a place at or under `from`, as the same place under the local `to` that holds
/// `from`'s value.
fn rebase(place: &Place, from: &Place, to: Local) -> Place {
    Place {
        local: to,
        projection: place.projection[from.projection.len()..].to_vec(),
    }
}

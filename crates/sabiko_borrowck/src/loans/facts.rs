//! Polonius fact generation for one body.
//!
//! The encoding follows rustc's NLL facts. Every MIR location has two points, `Start`
//! and `Mid`: invalidations happen at `Start`, everything else (definitions, uses, loan
//! issue, kills, subset constraints) at `Mid`, so an access and the loan it conflicts with
//! meet at `Start` while a loan issued by a statement only exists after it.
//!
//! - Each `&place` / `&mut place` is a loan with a fresh origin; the reference's type is
//!   `&'fresh <place type>`. Dereferencing a `&'r T` on the way to the borrowed place adds
//!   `'r: 'fresh` (a reborrow; the walk stops at the innermost shared reference, as in
//!   rustc, since a shared reference's referent is only copied out).
//! - Assignments, call arguments and call results relate the source's [`RegionTy`] to the
//!   destination's, covariantly, with both directions below a `&mut`.
//! - Copying a value proves its type `Copy`, which makes origins of it equal as the `impl`
//!   blocks of the proof require (decision 127), as a call's bounds do. Equal origins of a
//!   local's type are one origin (`Generator::merge_copied_origins`).
//! - A type the program writes, and those of a call's signature at its arguments, are
//!   well-formed: the origins inside a reference outlive the reference's, and so must the
//!   type parameters inside it (`Generator::well_formed`, decision 132). A type that is only
//!   inferred is not proved well-formed, as in rustc.
//! - An access invalidates every live loan whose place it conflicts with (see
//!   [`places_conflict`]); the kind of access is remembered for the diagnostic. A loan of a
//!   place reached through a shared reference conflicts with nothing (rustc's
//!   `ignore_borrow`, decision 69).
//! - Overwriting a local or its `*local`, a call result and `StorageDead` kill every loan
//!   rooted at that local; a deeper write kills the loans it conflicts with. Kills follow
//!   invalidations (at `Mid` versus `Start`), so an error is still reported once and then
//!   the stale loan stops producing more.
//! - `Return` invalidates every loan of local data (a place without `Deref`): data owned
//!   by the frame is gone once the function returns.
//! - A two-phase borrow (#15) is *reserved* where it is created and *activated* at its one
//!   use, the call it is an argument of (or a variant constructor's aggregate, #145). The
//!   reservation is checked like a shared borrow that also conflicts with every other
//!   mutable loan (rustc's `Reservation` access); in
//!   between, the loan tolerates reads and shared borrows of its place (they see it as a
//!   shared loan) but nothing else; the activation is checked as a mutable borrow of the
//!   place against every other live loan. "In between" is rustc's dominance test: the
//!   point is dominated by the reservation's successor but not by the activation.

mod drops;

use std::collections::BTreeMap;
use std::rc::Rc;

use polonius_engine::{AllFacts, FactTypes};
use sabiko_mir::{
    AggregateKind, Ascribed, BasicBlock, Body, CleanupScope, FakeBorrowKind, FakeReadCause, Local,
    LocalKind, Mutability, Operand, Place, PlaceElem, Rvalue, StatementKind, TerminatorKind, Ty,
};
use sabiko_resolve::{Builtin, DefId};
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_span::Span;
use sabiko_types::TypeckResults;

use super::regions::{
    bound_region_links, call_regions, copy_region_links, mut_referents, signature_regions,
    wf_opaque_outlives, wf_outlives, Loan, Origin, OriginClasses, OriginSupply, Path, Point,
    RegionTy, SigRegions, SiteElem, Variable,
};
use crate::dataflow::{self, Dominators, Location};
use crate::index::{index_base_read, BaseRead};

/// The atom types the engine is instantiated with.
#[derive(Clone, Copy, Debug)]
pub struct SabikoFacts;

impl FactTypes for SabikoFacts {
    type Origin = Origin;
    type Loan = Loan;
    type Point = Point;
    type Variable = Variable;
    type Path = Path;
}

/// Maps MIR locations to points and back. Locations are numbered block by block
/// (`statements.len() + 1` per block, the last one being the terminator); location `i`
/// has points `Start = 2i` and `Mid = 2i + 1`.
#[derive(Clone, Debug)]
pub struct LocationTable {
    /// The first location index of each block, plus the total as a sentinel.
    block_starts: Vec<usize>,
}

impl LocationTable {
    #[must_use]
    pub fn new(body: &Body) -> Self {
        let mut block_starts = Vec::with_capacity(body.blocks.len() + 1);
        let mut next = 0;
        for data in &body.blocks {
            block_starts.push(next);
            next += data.statements.len() + 1;
        }
        block_starts.push(next);
        Self { block_starts }
    }

    fn index(&self, location: Location) -> usize {
        self.block_starts[location.block.index()] + location.statement_index
    }

    #[must_use]
    pub fn start(&self, location: Location) -> Point {
        Point(2 * self.index(location))
    }

    #[must_use]
    pub fn mid(&self, location: Location) -> Point {
        Point(2 * self.index(location) + 1)
    }

    #[must_use]
    pub fn is_mid(point: Point) -> bool {
        point.0 % 2 == 1
    }

    /// The first of the two points where unwinding drops the local of `scope` (see
    /// `facts/drops.rs`); they come after those of the locations.
    #[must_use]
    pub fn cleanup_start(&self, scope: CleanupScope) -> Point {
        Point(2 * (self.len() + scope.index()))
    }

    /// The cleanup scope a point belongs to, if it is no location's.
    #[must_use]
    pub fn cleanup_scope(&self, point: Point) -> Option<CleanupScope> {
        let index = (point.0 / 2).checked_sub(self.len())?;
        Some(CleanupScope(
            u32::try_from(index).expect("fewer than 2^32 cleanup scopes"),
        ))
    }

    /// The number of locations.
    fn len(&self) -> usize {
        self.block_starts.last().copied().unwrap_or_default()
    }

    /// The location a point belongs to, which is not a cleanup scope's.
    #[must_use]
    pub fn location(&self, point: Point) -> Location {
        debug_assert!(self.cleanup_scope(point).is_none(), "a cleanup point");
        let index = point.0 / 2;
        let block = self.block_starts.partition_point(|&start| start <= index) - 1;
        Location::new(
            BasicBlock(u32::try_from(block).expect("fewer than 2^32 blocks")),
            index - self.block_starts[block],
        )
    }
}

/// One borrow in the body.
#[derive(Clone, Debug)]
pub struct LoanData {
    pub place: Place,
    pub mutability: Mutability,
    /// The origin of the reference the borrow creates.
    pub origin: Origin,
    pub location: Location,
    /// The span of the borrowing statement.
    pub span: Span,
    /// Whether the borrow is two-phase: reserved where it is created, and active only from
    /// its activation on, if any.
    pub two_phase: bool,
    /// For a two-phase borrow, the location of the use that activates it (a call, or a
    /// variant constructor's aggregate). `None` for an ordinary borrow, which is active
    /// from its creation, and for a two-phase one whose use was never built because an
    /// argument after it diverges (`s.Push(Panic(".."))`, #177): as rustc's
    /// `TwoPhaseActivation::NotActivated`, it stays reserved.
    pub activation: Option<Location>,
    /// For a fake borrow (`BorrowKind::Fake`), what it stands for: a place a match
    /// inspects, while a guard runs, or a compared reference. Both are shallow.
    pub fake: Option<FakeBorrowKind>,
    /// Whether the borrowed place is reached through a shared reference (`&*m`, `&(*m).0`
    /// with `m: &T`). As in rustc (`BorrowData` is not even created for one, see
    /// `ignore_borrow`), no access conflicts with such a loan: whatever happens to the
    /// path, the data behind a `&T` stays valid and unchanged, so overwriting `m` or
    /// borrowing it `&mut` cannot invalidate the reborrow. The reborrow constraint
    /// (`'m: 'fresh`) still keeps the loans `m` holds live.
    pub behind_shared_ref: bool,
}

impl LoanData {
    /// Whether the loan is only reserved at `location`: a two-phase borrow between its
    /// creation and its activation. As in rustc, that is every point the reservation's
    /// successor dominates and the activation, if there is one, does not.
    #[must_use]
    pub fn is_reserved_at(&self, location: Location, dominators: &Dominators) -> bool {
        if !self.two_phase {
            return false;
        }
        if self
            .activation
            .is_some_and(|activation| dominators.dominates(activation, location))
        {
            return false;
        }
        let after = Location::new(self.location.block, self.location.statement_index + 1);
        dominators.dominates(after, location)
    }
}

/// What a statement does to a place, for conflict detection and error wording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessKind {
    /// A `copy` operand (deep read).
    Read,
    /// The read of a slice's length for an index's bounds check (rustc's
    /// `&raw const (fake) *s`, a shallow read of the length, decision 96): like
    /// [`Self::Read`] it conflicts with mutable loans, but only with a loan of the slice
    /// place or of a prefix of it; a loan of an element leaves the length readable.
    SliceLen,
    /// A `move` operand (deep write).
    Move,
    /// An assignment or call destination (shallow write).
    Write,
    /// `&place` (deep read).
    SharedBorrow,
    /// `&mut place` (deep write).
    MutBorrow,
    /// `StorageDead(local)` (shallow write).
    StorageDead,
    /// `drop(place)`: a write of everything the place owns, not of what references in it
    /// point to (rustc's `AccessDepth::Drop`), like `StorageDead`.
    Drop,
    /// `return`, which ends every local's storage.
    Return,
    /// The creation of a two-phase borrow: a deep read that also conflicts with every
    /// other mutable loan, reserved or active.
    Reservation,
    /// The use that activates a two-phase borrow: a mutable borrow of its place.
    Activation,
}

impl AccessKind {
    /// A shallow access touches the place itself but nothing behind a `Deref` inside it:
    /// overwriting a reference does not touch what it used to point to.
    #[must_use]
    pub fn is_shallow(self) -> bool {
        matches!(self, Self::Write | Self::StorageDead | Self::Drop)
    }

    /// Whether the access conflicts with a loan of the same (or overlapping) place.
    #[must_use]
    pub fn conflicts_with(self, loan_mutability: Mutability) -> bool {
        match self {
            // Readers (and reservations) only clash with mutable loans.
            Self::Read | Self::SliceLen | Self::SharedBorrow | Self::Reservation => {
                loan_mutability.is_mut()
            }
            Self::Move
            | Self::Write
            | Self::MutBorrow
            | Self::StorageDead
            | Self::Drop
            | Self::Return
            | Self::Activation => true,
        }
    }
}

/// The access that invalidated a loan, for the diagnostic.
#[derive(Clone, Debug)]
pub struct Invalidation {
    pub kind: AccessKind,
    pub place: Place,
}

/// A universal (signature) origin and where it comes from.
#[derive(Clone, Debug)]
pub struct UniversalOrigin {
    pub origin: Origin,
    /// The parameter local and the path from it to the reference with this origin.
    pub param: Local,
    pub path: Vec<SiteElem>,
}

/// Everything the diagnostics need next to the engine's output.
#[derive(Debug)]
pub struct Facts {
    pub all: AllFacts<SabikoFacts>,
    pub table: LocationTable,
    pub loans: Vec<LoanData>,
    /// The region type of every local.
    pub locals: Vec<RegionTy>,
    pub universal: Vec<UniversalOrigin>,
    /// The first access conflicting with each loan at each point.
    pub invalidations: HashMap<(Point, Loan), Invalidation>,
    /// The locals read at each point (`var_used_at`, indexed).
    pub uses_at: HashMap<Point, Vec<Local>>,
    /// The locals whose drop at each point uses origins of theirs, and those origins.
    pub drops_at: HashMap<Point, Vec<Local>>,
    pub drop_origins: BTreeMap<Local, Vec<Origin>>,
    /// Calls whose callee's bounds, and copies whose type's `Copy`, the type checker proved
    /// but this pass could not relate the regions of (decisions 95 and 127): an internal
    /// error, never a silent "no relation".
    pub unrelated_bounds: Vec<(Span, String)>,
    /// The type parameters of the body, and associated types of them, that must outlive a
    /// lifetime of its signature, and where, although the signature does not imply it
    /// (rustc's E0309 and E0311).
    pub short_types: Vec<(Location, Ty)>,
}

impl Facts {
    /// The origins of the return place.
    #[must_use]
    pub fn return_origins(&self) -> Vec<Origin> {
        self.locals[Local::RETURN.index()].origins()
    }
}

/// Why facts could not be generated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactsError {
    /// The return type contains a reference but the parameters offer `input_origins`
    /// origins, not exactly one.
    MissingLifetime { input_origins: usize },
}

/// Generates the facts of `body`.
pub fn generate(body: &Body, typeck: &TypeckResults) -> Result<Facts, FactsError> {
    let mut supply = OriginSupply::default();
    let fn_sig = typeck.items.fn_sig(body.def);
    let sig = if body.instance.is_empty() {
        signature_regions(fn_sig, &typeck.items, &mut supply)
    } else {
        // Of the instances only a shim (decision 122) is checked, whose signature is that
        // of a language trait's method.
        call_regions(fn_sig, &body.instance, &typeck.items, &[], &mut supply)
            .expect("a language trait's method names no associated type")
    };
    let Some(output) = sig.output.clone() else {
        return Err(FactsError::MissingLifetime {
            input_origins: sig.input_origins,
        });
    };

    let mut locals = Vec::with_capacity(body.locals.len());
    for (index, decl) in body.locals.iter().enumerate() {
        let region_ty = match decl.kind {
            LocalKind::Return => output.clone(),
            LocalKind::Arg => sig
                .inputs
                .get(index - 1)
                .cloned()
                .unwrap_or_else(|| RegionTy::fresh(&decl.ty, &typeck.items, &mut supply)),
            LocalKind::User | LocalKind::Temp => {
                RegionTy::fresh(&decl.ty, &typeck.items, &mut supply)
            }
        };
        locals.push(region_ty);
    }

    let predecessors = dataflow::predecessors(body);
    let mut generator = Generator {
        body,
        typeck,
        supply,
        table: LocationTable::new(body),
        dominators: Dominators::new(body, &predecessors),
        predecessors,
        loans: Vec::new(),
        loan_at: HashMap::default(),
        activations: HashMap::default(),
        locals,
        all: AllFacts::default(),
        invalidations: HashMap::default(),
        uses_at: HashMap::default(),
        drops_at: HashMap::default(),
        drop_origins: BTreeMap::new(),
        unrelated_bounds: Vec::new(),
        opaque_outlives: Vec::new(),
        ascribed_places: HashMap::default(),
        matched_temps: HashSet::default(),
        copy_links: HashMap::default(),
        field_copies: HashMap::default(),
    };
    generator.collect_loans();
    generator.merge_copied_origins();
    let universal = generator.universal_regions(&sig);
    generator.visit_body();
    let short_types = generator.short_types(&sig, &universal);
    Ok(Facts {
        all: generator.all,
        table: generator.table,
        loans: generator.loans,
        locals: generator.locals,
        universal,
        invalidations: generator.invalidations,
        uses_at: generator.uses_at,
        drops_at: generator.drops_at,
        drop_origins: generator.drop_origins,
        unrelated_bounds: generator.unrelated_bounds,
        short_types,
    })
}

struct Generator<'a> {
    body: &'a Body,
    typeck: &'a TypeckResults,
    supply: OriginSupply,
    table: LocationTable,
    dominators: Dominators,
    predecessors: Vec<Vec<BasicBlock>>,
    loans: Vec<LoanData>,
    loan_at: HashMap<Location, Loan>,
    /// The two-phase loans each location activates.
    activations: HashMap<Location, Vec<Loan>>,
    locals: Vec<RegionTy>,
    all: AllFacts<SabikoFacts>,
    invalidations: HashMap<(Point, Loan), Invalidation>,
    uses_at: HashMap<Point, Vec<Local>>,
    drops_at: HashMap<Point, Vec<Local>>,
    drop_origins: BTreeMap<Local, Vec<Origin>>,
    unrelated_bounds: Vec<(Span, String)>,
    /// The type parameters of the body, and associated types of them, that must outlive an
    /// origin, and where.
    opaque_outlives: Vec<(Ty, Origin, Location)>,
    /// The locals a pattern with a written type is matched against, each with the pairs of
    /// its origins, the longer first, that the type relates everywhere in the body
    /// ([`Self::relate_ascribed`]).
    ascribed_places: HashMap<Local, HashSet<(Origin, Origin)>>,
    /// The temporaries that hold the value a pattern is matched against.
    matched_temps: HashSet<Local>,
    /// [`copy_region_links`] of the types copied so far.
    copy_links: HashMap<Ty, Rc<[(usize, usize)]>>,
    /// For each copied place below a field, the region type its last field has in the
    /// copies ([`Self::relate_copy`]).
    field_copies: HashMap<Place, RegionTy>,
}

impl Generator<'_> {
    /// Numbers every borrow in the body, and finds the temporaries a pattern is matched
    /// against (MIR building mentions them); accesses anywhere may invalidate any of them. A
    /// two-phase borrow is activated where its temporary is used: MIR building gives it
    /// at most one use, as a call argument or a variant constructor's operand (the
    /// validator checks this); none when an operand after it diverges, and then it is never
    /// activated. With more uses it would be treated as an ordinary mutable borrow.
    fn collect_loans(&mut self) {
        let uses_of = operand_uses(self.body);
        for bb in self.body.block_ids() {
            for (index, statement) in self.body.block(bb).statements.iter().enumerate() {
                if let StatementKind::Assign(dest, Rvalue::Ref(kind, place)) = &statement.kind {
                    let location = Location::new(bb, index);
                    let loan = Loan(self.loans.len());
                    let uses = uses_of.get(&dest.local).map_or(&[][..], Vec::as_slice);
                    let two_phase = kind.is_two_phase() && dest.is_local() && uses.len() <= 1;
                    let activation = uses.first().copied().filter(|_| two_phase);
                    if let Some(at) = activation {
                        self.activations.entry(at).or_default().push(loan);
                    }
                    self.loan_at.insert(location, loan);
                    self.loans.push(LoanData {
                        place: place.clone(),
                        mutability: kind.mutability(),
                        origin: self.supply.fresh(),
                        location,
                        span: statement.span,
                        two_phase,
                        activation,
                        fake: kind.fake(),
                        behind_shared_ref: is_behind_shared_ref(self.body, place),
                    });
                }
                if let StatementKind::PlaceMention(place)
                | StatementKind::FakeRead(FakeReadCause::ForLet, place) = &statement.kind
                {
                    if place.is_local() {
                        self.matched_temps.insert(place.local);
                    }
                }
            }
        }
    }

    /// Declares the signature origins as universal, with their placeholder loans and
    /// implied bounds.
    fn universal_regions(&mut self, sig: &SigRegions) -> Vec<UniversalOrigin> {
        let mut universal = Vec::new();
        for (origin, param, path) in sig.input_origin_sites() {
            let loan = Loan(self.loans.len() + universal.len());
            self.all.universal_region.push(origin);
            self.all.placeholder.push((origin, loan));
            universal.push(UniversalOrigin {
                origin,
                param: Local(u32::try_from(param + 1).expect("fewer than 2^32 locals")),
                path,
            });
        }
        self.all.known_placeholder_subset = sig.implied_bounds();
        universal
    }

    fn visit_body(&mut self) {
        for (local, region) in self.locals.iter().enumerate() {
            declare_origins(&mut self.all, Variable(local), region.origins());
        }
        for bb in self.body.block_ids() {
            let data = self.body.block(bb);
            for (index, statement) in data.statements.iter().enumerate() {
                let location = Location::new(bb, index);
                self.cfg_edges(location, &[]);
                self.visit_statement(&statement.kind, location);
            }
            let location = Location::terminator_of(self.body, bb);
            let Some(terminator) = &data.terminator else {
                continue;
            };
            self.cfg_edges(location, &terminator.kind.successors());
            self.visit_terminator(&terminator.kind, location);
        }
        self.drops();
        self.relate_ascribed();
    }

    /// Relates the origins of the places in [`Self::ascribed_places`] everywhere in the body,
    /// as rustc does. Where the local is neither live nor defined, its origins hold no loan
    /// and nothing flows through them, so the relation is left out there: 600 `let _: T = m;`
    /// would each cost as much as the whole body. A parameter's origins are always live.
    fn relate_ascribed(&mut self) {
        let places = std::mem::take(&mut self.ascribed_places);
        if places.values().all(HashSet::is_empty) {
            return;
        }
        let mut before: HashMap<Point, Vec<Point>> = HashMap::default();
        for &(from, to) in &self.all.cfg_edge {
            before.entry(to).or_default().push(from);
        }
        let mut uses: HashMap<Local, Vec<Point>> = HashMap::default();
        for (&point, locals) in self.uses_at.iter().chain(&self.drops_at) {
            for &local in locals.iter().filter(|local| places.contains_key(local)) {
                uses.entry(local).or_default().push(point);
            }
        }
        let mut definitions: HashMap<Local, HashSet<Point>> = HashMap::default();
        for &(Variable(index), point) in &self.all.var_defined_at {
            let local = Local(u32::try_from(index).expect("fewer than 2^32 locals"));
            if places.contains_key(&local) {
                definitions.entry(local).or_default().insert(point);
            }
        }
        for (local, related) in places {
            let points: HashSet<Point> = if self.has_signature_origins(local) {
                before.keys().copied().collect()
            } else {
                let mut points = definitions.remove(&local).unwrap_or_default();
                let defined = points.clone();
                let mut live = HashSet::default();
                let mut stack = uses.remove(&local).unwrap_or_default();
                while let Some(point) = stack.pop() {
                    if live.insert(point) {
                        let before = before.get(&point).into_iter().flatten();
                        stack.extend(before.filter(|point| !defined.contains(point)));
                    }
                }
                points.extend(live);
                points
            };
            for mid in points.into_iter().filter(|&p| LocationTable::is_mid(p)) {
                let related = related.iter().map(|&(a, b)| (a, b, mid));
                self.all.subset_base.extend(related);
            }
        }
    }

    /// `Start -> Mid` and `Mid -> Start` of the next statement, or of each successor
    /// block for a terminator.
    fn cfg_edges(&mut self, location: Location, successors: &[BasicBlock]) {
        let start = self.table.start(location);
        let mid = self.table.mid(location);
        self.all.cfg_edge.push((start, mid));
        let is_terminator =
            location.statement_index == self.body.block(location.block).statements.len();
        if is_terminator {
            for &succ in successors {
                let next = self.table.start(Location::new(succ, 0));
                self.all.cfg_edge.push((mid, next));
            }
        } else {
            let next = self
                .table
                .start(Location::new(location.block, location.statement_index + 1));
            self.all.cfg_edge.push((mid, next));
        }
    }

    fn visit_statement(&mut self, kind: &StatementKind, location: Location) {
        match kind {
            StatementKind::Assign(place, rvalue) => {
                // `E::V(m, m.X)`: the variant's aggregate activates the two-phase reborrow
                // of its constructor's argument, before reading its operands (#145).
                self.activate(location);
                let src = self.rvalue(rvalue, location);
                self.write_dest(place, location);
                let dst = self.place_region_ty(place);
                self.relate(&src, &dst, self.table.mid(location), false);
            }
            StatementKind::StorageLive(local) => {
                self.define(*local, location);
            }
            StatementKind::StorageDead(local) => {
                self.define(*local, location);
                // A local with drop glue was just dropped, which invalidated the same
                // loans: one error is enough.
                let items = &self.typeck.items;
                let env = items.param_env(self.body.def);
                if !items.needs_drop_in(&self.body.local_decl(*local).ty, env) {
                    self.access(&Place::local(*local), AccessKind::StorageDead, location);
                }
                self.kill_loans_of_local(*local, location);
            }
            // `let _ = place;`: a use of the local for liveness only (rustc's
            // `PlaceMention`), so a reference mentioned there keeps its loans live, but no
            // access: the place is not read, so no loan is invalidated. So is a match's read
            // of its scrutinee where no pattern matched (decision 106): rustc's
            // `FakeRead(ForMatchedPlace)` checks moves and initialisation only. And so is the
            // end of a `let`'s initialiser, which keeps the loans of its value live there.
            StatementKind::PlaceMention(place)
            | StatementKind::FakeRead(
                FakeReadCause::ForMatchedPlace
                | FakeReadCause::ForGuardRetest
                | FakeReadCause::ForLet,
                place,
            ) => {
                self.use_local(place.local, location);
            }
            // An index's bounds check (decision 96): only a slice's length is read, an
            // array's is known, and rustc's `FakeRead(ForIndex, a)` conflicts with no loan.
            StatementKind::FakeRead(FakeReadCause::ForIndex, base) => {
                self.read_length(base, location);
            }
            // The place's value flows into a well-formed type, whose origins behind a `&mut`
            // are the place's own; the others reach nothing. rustc relates them everywhere
            // in the body.
            StatementKind::FakeRead(FakeReadCause::ForAscription, place) => {
                let ty = place.ty(self.body);
                let region = self.place_region_ty(place);
                for (ty, region) in mut_referents(&ty, &region) {
                    let related = self.ascribed_places.entry(place.local).or_default();
                    related.extend(wf_outlives(region));
                    self.opaque_outlive(ty, region, location);
                }
            }
            // A match test reusing an earlier test's copy reads the place again in rustc.
            StatementKind::FakeRead(FakeReadCause::ForMatchTest, place) => {
                self.use_local(place.local, location);
                self.access(place, AccessKind::Read, location);
            }
            StatementKind::Nop => {}
        }
    }

    fn visit_terminator(&mut self, kind: &TerminatorKind, location: Location) {
        match kind {
            TerminatorKind::SwitchInt { discr, .. } => {
                self.operand(discr, location);
            }
            TerminatorKind::Call {
                func,
                generic_args,
                args,
                destination,
                ..
            } => {
                self.activate(location);
                let arg_tys: Vec<RegionTy> =
                    args.iter().map(|arg| self.operand(arg, location)).collect();
                if matches!(
                    self.typeck.items.builtin(*func),
                    Some(Builtin::Print | Builtin::PrintLine)
                ) {
                    // Overloaded builtins have no signature; their output is `()`, so
                    // nothing flows from the argument to the destination.
                    self.write_dest(destination, location);
                    return;
                }
                let items = &self.typeck.items;
                let caller_env = items.param_env(self.body.def);
                let callee = match call_regions(
                    items.fn_sig(*func),
                    generic_args,
                    items,
                    caller_env,
                    &mut self.supply,
                ) {
                    Ok(callee) => callee,
                    Err(why) => {
                        let span = self.body.blocks[location.block.index()].terminator().span;
                        self.unrelated_bounds.push((span, why));
                        self.write_dest(destination, location);
                        return;
                    }
                };
                let mid = self.table.mid(location);
                for (arg, param) in arg_tys.iter().zip(&callee.inputs) {
                    self.relate(arg, param, mid, false);
                }
                self.signature_well_formed(*func, generic_args, &callee, location);
                // The callee's bounds, proved at the call's types, relate the generic
                // arguments as the blocks proving them require (decision 95).
                let links = bound_region_links(
                    items,
                    &items.fn_sig(*func).generics,
                    items.param_env(*func),
                    generic_args,
                    &callee.generic,
                    caller_env,
                );
                match links {
                    Ok(links) => {
                        for (a, b) in &callee.links {
                            self.relate(a, b, mid, true);
                        }
                        for (a, b) in links {
                            self.all.subset_base.extend([(a, b, mid), (b, a, mid)]);
                        }
                    }
                    Err(why) => {
                        self.unrelated_bounds.push((location.span(self.body), why));
                    }
                }
                self.write_dest(destination, location);
                // A callee whose own signature failed elision constrains nothing: its
                // error is reported with its body.
                if let Some(ret) = &callee.output {
                    let dst = self.place_region_ty(destination);
                    self.relate(ret, &dst, mid, false);
                }
            }
            TerminatorKind::Return => {
                self.use_local(Local::RETURN, location);
                let start = self.table.start(location);
                for (index, loan) in self.loans.iter().enumerate() {
                    let is_local_data = !loan
                        .place
                        .projection
                        .iter()
                        .any(|elem| matches!(elem, PlaceElem::Deref));
                    if is_local_data {
                        invalidate(
                            &mut self.all,
                            &mut self.invalidations,
                            (start, Loan(index)),
                            AccessKind::Return,
                            &loan.place,
                        );
                    }
                }
            }
            // A drop writes everything the place owns. What it uses is in `drops.rs`.
            TerminatorKind::Drop { place, .. } => {
                self.access(place, AccessKind::Drop, location);
            }
            TerminatorKind::Goto { .. }
            | TerminatorKind::FalseEdge { .. }
            | TerminatorKind::Unreachable => {}
        }
    }

    /// Activates the two-phase borrows whose one use is at `location`: a mutable borrow
    /// of each one's place.
    fn activate(&mut self, location: Location) {
        let Some(loans) = self.activations.get(&location).cloned() else {
            return;
        };
        for loan in loans {
            let place = self.loans[loan.index()].place.clone();
            self.access_except(&place, AccessKind::Activation, location, Some(loan));
        }
    }

    /// Reads the operand, returning its region type.
    fn operand(&mut self, operand: &Operand, location: Location) -> RegionTy {
        match operand {
            Operand::Copy(place) => {
                self.use_local(place.local, location);
                self.access(place, AccessKind::Read, location);
                let ty = self.place_region_ty(place);
                if self.is_source_copy(place) {
                    self.relate_copy(place, ty, location)
                } else {
                    ty
                }
            }
            Operand::Move(place) => {
                self.use_local(place.local, location);
                self.access(place, AccessKind::Move, location);
                self.place_region_ty(place)
            }
            Operand::Constant(constant) => {
                RegionTy::fresh(&constant.ty, &self.typeck.items, &mut self.supply)
            }
        }
    }

    /// Whether a `copy` of `place` is one in rustc's MIR too. An expression's value is
    /// moved out of the temporary it was evaluated into, once, whatever its type; Sabiko's
    /// MIR writes `copy` there as well when the type is `Copy`. A pattern copies the value
    /// it is matched against, which may be in a temporary (`match F() { s => .. }`).
    fn is_source_copy(&self, place: &Place) -> bool {
        !place.is_local()
            || self.body.local_decl(place.local).kind != LocalKind::Temp
            || self.matched_temps.contains(&place.local)
    }

    /// The pairs of origins, by index, that a copy at `location` of a `place` with the
    /// region type `region` makes equal: the proof that its type is `Copy` requires them to
    /// be (decision 127). For `R<&'1 i32, &'2 i32>` under
    /// `impl<A: Into<B> + Copy, B: Copy> Copy for R<A, B>` that is `'1` and `'2`.
    fn copy_links(
        &mut self,
        place: &Place,
        region: &RegionTy,
        location: Location,
    ) -> Rc<[(usize, usize)]> {
        // Without a reference there is no origin, and a shared reference is `Copy` whatever
        // it refers to.
        if matches!(region, RegionTy::Other | RegionTy::Ref(..)) {
            return Rc::default();
        }
        let ty = place.ty(self.body);
        if let Some(links) = self.copy_links.get(&ty) {
            return Rc::clone(links);
        }
        let items = &self.typeck.items;
        let links: Rc<[_]> = copy_region_links(items, &ty, items.param_env(self.body.def))
            .unwrap_or_else(|why| {
                self.unrelated_bounds.push((location.span(self.body), why));
                Vec::new()
            })
            .into();
        self.copy_links.insert(ty, Rc::clone(&links));
        links
    }

    /// Makes the origins that the copies of a local relate one origin of the local's type.
    /// rustc's constraints hold for the whole body, and this one is about the local's own
    /// regions, so they are equal everywhere there too; and `n` equal origins would cost
    /// facts for each of them at every copy. The origins of the signature stay apart: that
    /// a body needs two of them equal is an error to report ([`Self::relate_copy`]).
    fn merge_copied_origins(&mut self) {
        let mut classes = OriginClasses::default();
        let mut seen: HashSet<&Place> = HashSet::default();
        for (place, repeated, location) in copied_places(self.body) {
            if !(repeated || self.is_source_copy(place))
                || last_field(place).is_some()
                || self.has_signature_origins(place.local)
                || !seen.insert(place)
            {
                continue;
            }
            let region = self.place_region_ty(place);
            let links = self.copy_links(place, &region, location);
            if !links.is_empty() {
                classes.unite_linked(&region.origins(), &links);
            }
        }
        if !classes.is_empty() {
            for region in &mut self.locals {
                region.map_origins(&mut |origin| classes.root(origin));
            }
        }
    }

    /// Whether the origins of `local`'s type are the signature's: a parameter's or the
    /// return place's.
    fn has_signature_origins(&self, local: Local) -> bool {
        matches!(
            self.body.local_decl(local).kind,
            LocalKind::Arg | LocalKind::Return
        )
    }

    /// The region type of a copy of `place`, whose own is `region`, where the copy asks for
    /// `Copy`. The origins the proof makes equal are one already
    /// ([`Self::merge_copied_origins`]), or the signature's, which are related here.
    ///
    /// Below a field the proof is not about the origins of the local's type. rustc's MIR
    /// writes a field's type at each use, with regions of its own there, which the
    /// field's flow into as in an assignment; the elements after the last field project
    /// that type. So the proof for `p.0` leaves the origins of `p` alone, and the one for
    /// `*p.0` with a `&mut` in the field does not: below a `&mut` the regions are equal.
    ///
    /// All copies of a place share one such type here: what flows back into it from one
    /// copy, through an invariant position, flows into the place too. It is live as long as
    /// the place's local, as origins that die at every copy cost the solver the square of
    /// their number there.
    fn relate_copy(&mut self, place: &Place, region: RegionTy, location: Location) -> RegionTy {
        let links = self.copy_links(place, &region, location);
        if links.is_empty() {
            return region;
        }
        let mid = self.table.mid(location);
        let Some(last_field) = last_field(place) else {
            let origins = region.origins();
            let pairs = links.iter().map(|&(a, b)| (origins[a], origins[b]));
            for (a, b) in pairs.filter(|(a, b)| a != b) {
                self.all.subset_base.extend([(a, b, mid), (b, a, mid)]);
            }
            return region;
        };
        let (to_field, below) = place.projection.split_at(last_field + 1);
        let field = Place {
            local: place.local,
            projection: to_field.to_vec(),
        };
        let used = if let Some(used) = self.field_copies.get(place) {
            used.clone()
        } else {
            let ty = field.ty(self.body);
            let mut used = RegionTy::fresh(&ty, &self.typeck.items, &mut self.supply);
            let mut classes = OriginClasses::default();
            classes.unite_linked(&used.project(below).origins(), &links);
            used.map_origins(&mut |origin| classes.root(origin));
            declare_origins(&mut self.all, Variable(place.local.index()), used.origins());
            self.field_copies.insert(place.clone(), used.clone());
            used
        };
        self.relate(&self.place_region_ty(&field), &used, mid, false);
        used.project(below).clone()
    }

    /// Evaluates the rvalue's reads and borrows, returning its region type.
    fn rvalue(&mut self, rvalue: &Rvalue, location: Location) -> RegionTy {
        match rvalue {
            // A coerced reference borrows what the operand borrows.
            Rvalue::Use(operand) | Rvalue::PointerCoercion(operand, _) => {
                self.operand(operand, location)
            }
            Rvalue::UnaryOp(_, operand) => {
                self.operand(operand, location);
                RegionTy::Other
            }
            // `r as &T` is `r`, at a type the program wrote.
            Rvalue::Cast(operand, ty) => {
                let region = self.operand(operand, location);
                self.through_well_formed(ty, &region, location)
            }
            Rvalue::BinaryOp(_, lhs, rhs) => {
                self.operand(lhs, location);
                self.operand(rhs, location);
                RegionTy::Other
            }
            // A sub-slice borrows what its base reference borrows (rustc's `Index::index`
            // returns a reference with the lifetime of its argument). It is a call, whose
            // signature is well-formed.
            Rvalue::Subslice(base, bounds) => {
                let region = self.operand(base, location);
                for bound in bounds.operands() {
                    self.operand(bound, location);
                }
                self.through_well_formed(&base.ty(self.body), &region, location)
            }
            // An instance carries what its fields carry: each operand flows into its
            // field's region type, which holds the instance's argument origins.
            Rvalue::Aggregate(
                kind @ (AggregateKind::Adt(def, args) | AggregateKind::Variant(def, _, args)),
                fields,
            ) => {
                let tys: Vec<RegionTy> = fields.iter().map(|f| self.operand(f, location)).collect();
                let ty = Ty::Adt(*def, args.types.clone());
                if !ty.has_ref() {
                    return RegionTy::Other;
                }
                let target = RegionTy::fresh(&ty, &self.typeck.items, &mut self.supply);
                let variant = match kind {
                    AggregateKind::Variant(_, v, _) => *v,
                    _ => 0,
                };
                if let RegionTy::Adt {
                    fields: field_tys, ..
                } = &target
                {
                    let mid = self.table.mid(location);
                    if let Some(slots) = field_tys.get(variant) {
                        for (src, dst) in tys.iter().zip(slots) {
                            self.relate(src, dst, mid, false);
                        }
                    }
                }
                if args.ascribed {
                    self.well_formed(&ty, &target, location);
                }
                target
            }
            // A tuple carries its elements' origins: `(&a, 1)` holds the loan of `a`.
            Rvalue::Aggregate(AggregateKind::Tuple, elems) => {
                let tys: Vec<RegionTy> = elems.iter().map(|e| self.operand(e, location)).collect();
                if tys.iter().all(|t| *t == RegionTy::Other) {
                    RegionTy::Other
                } else {
                    RegionTy::Tuple(tys)
                }
            }
            // Every element flows into the array's one element type.
            Rvalue::Aggregate(AggregateKind::Array(elem), elems) => {
                let tys: Vec<RegionTy> = elems.iter().map(|e| self.operand(e, location)).collect();
                if !elem.has_ref() {
                    return RegionTy::Other;
                }
                let target = RegionTy::fresh(elem, &self.typeck.items, &mut self.supply);
                let mid = self.table.mid(location);
                for ty in &tys {
                    self.relate(ty, &target, mid, false);
                }
                RegionTy::Tuple(vec![target])
            }
            Rvalue::Repeat(operand, count) => match self.operand(operand, location) {
                RegionTy::Other => RegionTy::Other,
                ty => RegionTy::Tuple(vec![match operand.place() {
                    Some(place) if *count > 1 => self.relate_copy(place, ty, location),
                    _ => ty,
                }]),
            },
            Rvalue::Ref(kind, place) => self.borrow(kind.mutability(), place, location),
            Rvalue::Discriminant(place) => {
                self.use_local(place.local, location);
                self.access(place, AccessKind::Read, location);
                RegionTy::Other
            }
            Rvalue::Len(place) => {
                self.read_length(place, location);
                RegionTy::Other
            }
        }
    }

    /// The read of the length of `base` for an index's bounds check, a slice pattern's test
    /// or `.len()`: only a slice's is read, an array's is part of its type.
    fn read_length(&mut self, base: &Place, location: Location) {
        self.use_local(base.local, location);
        let read = index_base_read(base, self.body);
        match read.kind {
            BaseRead::Array => {}
            BaseRead::SharedSliceRef => self.access(&read.place, AccessKind::Read, location),
            BaseRead::SliceFakeBorrow => self.access(&read.place, AccessKind::SliceLen, location),
        }
    }

    /// `&place` / `&mut place`: issues the loan and adds the reborrow constraints.
    fn borrow(&mut self, mutability: Mutability, place: &Place, location: Location) -> RegionTy {
        self.use_local(place.local, location);
        let loan = self.loan_at[&location];
        let kind = if self.loans[loan.index()].two_phase {
            AccessKind::Reservation
        } else if mutability.is_mut() {
            AccessKind::MutBorrow
        } else {
            AccessKind::SharedBorrow
        };
        // Taking a fake borrow is no access of its own. A compared reference's: the
        // operand's reborrow (`&*r`) or copy, just before it, already reads the place
        // deeply. A guard's: in rustc it reads the place shallowly, which conflicts with no
        // loan (not with shared ones, and a shallow fake borrow coexists with mutable ones),
        // so `match p.A { _ if { r.A += 1; false } => .., 1 => .., _ => .. }` may write
        // through a `r = &mut p` taken before the match; a test, a binding or a write in a
        // guard is what conflicts.
        if self.loans[loan.index()].fake.is_none() {
            self.access(place, kind, location);
        }
        let origin = self.loans[loan.index()].origin;
        let mid = self.table.mid(location);
        self.all.loan_issued_at.push((origin, loan, mid));

        // Reborrow constraints, innermost dereference first: the reference being
        // dereferenced must outlive the new one. A `&mut` must stay valid for the whole
        // borrow (someone else could use the deref after it is gone), so the walk goes on
        // to the next dereference; a shared reference's referent is only copied out, so
        // the walk stops there.
        let base = &self.locals[place.local.index()];
        for index in (0..place.projection.len()).rev() {
            if place.projection[index] != PlaceElem::Deref {
                continue;
            }
            let RegionTy::Ref(base_mutability, base_origin, _) =
                base.project(&place.projection[..index])
            else {
                break;
            };
            self.all.subset_base.push((*base_origin, origin, mid));
            if !base_mutability.is_mut() {
                break;
            }
        }
        RegionTy::Ref(mutability, origin, Box::new(self.place_region_ty(place)))
    }

    /// Relates the origins of `region`, the region type of `ty`, as the well-formedness of
    /// `ty` requires: what is inside a reference outlives it. So a loan held inside the
    /// referent is held by the reference too. For the body's own type parameters inside a
    /// reference, the requirement is recorded and checked by [`Self::short_types`].
    fn well_formed(&mut self, ty: &Ty, region: &RegionTy, location: Location) {
        self.regions_well_formed(region, location);
        self.opaque_outlive(ty, region, location);
    }

    fn regions_well_formed(&mut self, region: &RegionTy, location: Location) {
        let mid = self.table.mid(location);
        let related = wf_outlives(region).into_iter();
        self.all
            .subset_base
            .extend(related.map(|(a, b)| (a, b, mid)));
    }

    fn opaque_outlive(&mut self, ty: &Ty, region: &RegionTy, location: Location) {
        let types = wf_opaque_outlives(ty, region).into_iter();
        self.opaque_outlives
            .extend(types.map(|(t, o)| (t, o, location)));
    }

    /// The types of the signature of `func` are well-formed at the types of the call at
    /// `location`, whose region types are `callee`'s.
    ///
    /// rustc proves this of the signature as written, `T::Item` and not the type it stands
    /// for, so that of `T` too. The normalised types, which `callee` has the region types of,
    /// relate the same as long as neither a block writes a reference in the type it gives nor a
    /// signature or an `impl` header one inside a projection (`<&T as Tr>::X`), both of Phase 9:
    /// the references of `T::Item` are then `T`'s, one inside another as in `T`.
    fn signature_well_formed(
        &mut self,
        func: DefId,
        generic_args: &[Ty],
        callee: &SigRegions,
        location: Location,
    ) {
        let regions = callee.inputs.iter().chain(&callee.output);
        for region in regions.clone() {
            self.regions_well_formed(region, location);
        }
        // Only a generic argument can name the body's type parameters.
        if !generic_args.iter().any(Ty::has_param) {
            return;
        }
        let items = &self.typeck.items;
        let env = items.param_env(self.body.def);
        let sig = items.fn_sig(func);
        for (ty, region) in sig.inputs.iter().chain([&sig.output]).zip(regions) {
            match items.normalize(&ty.subst(&sig.generics, generic_args), env) {
                Ok(ty) => self.opaque_outlive(&ty, region, location),
                Err(_) => self.unrelated_bounds.push((
                    location.span(self.body),
                    format!("no single type is known for `{ty:?}` of the signature here"),
                )),
            }
        }
    }

    /// The region type of a value of type `ty` that flows from `region` through a
    /// well-formed type of its own, as through a call of `fn(T) -> T`.
    fn through_well_formed(&mut self, ty: &Ty, region: &RegionTy, location: Location) -> RegionTy {
        if *region == RegionTy::Other {
            return RegionTy::Other;
        }
        let through = RegionTy::fresh(ty, &self.typeck.items, &mut self.supply);
        self.relate(region, &through, self.table.mid(location), false);
        self.well_formed(ty, &through, location);
        through
    }

    /// The recorded requirements `T: 'r` that the signature does not imply. rustc checks
    /// them against the lifetimes of the signature that `'r` outlives anywhere in the body,
    /// whichever loan analysis it uses, so this follows every subset constraint without
    /// regard to its location. The signature implies `T: 'a` where its own types are
    /// well-formed only if it holds, the return type included. As in rustc, one such `'a` has
    /// to outlive all of the lifetimes: `T: 'a` and `T: 'b` do not give `T: 'r` for an `'r` that
    /// outlives both. An associated type outlives what all types in its trait reference do.
    fn short_types(&self, sig: &SigRegions, universal: &[UniversalOrigin]) -> Vec<(Location, Ty)> {
        if self.opaque_outlives.is_empty() || universal.is_empty() {
            return Vec::new();
        }
        let fn_sig = self.typeck.items.fn_sig(self.body.def);
        let inputs = fn_sig.inputs.iter().zip(&sig.inputs);
        let types = inputs.chain(sig.output.iter().map(|r| (&fn_sig.output, r)));
        let implied: HashSet<(Ty, Origin)> = types
            .flat_map(|(ty, region)| wf_opaque_outlives(ty, region))
            .collect();
        // Closed under transitivity already.
        let nested: HashSet<(Origin, Origin)> =
            self.all.known_placeholder_subset.iter().copied().collect();
        // Whether one lifetime that `ty` outlives outlives all of `lifetimes`.
        let outlives = |ty: &Ty, lifetimes: &[Origin]| {
            lifetimes.is_empty()
                || implied.iter().any(|(t, longer)| {
                    let covers = |shorter: &Origin| {
                        longer == shorter || nested.contains(&(*longer, *shorter))
                    };
                    t == ty && lifetimes.iter().all(covers)
                })
        };
        let mut longer_than: HashMap<Origin, Vec<Origin>> = HashMap::default();
        for &(longer, shorter, _) in &self.all.subset_base {
            longer_than.entry(shorter).or_default().push(longer);
        }
        // For each requirement, the lifetimes of the signature that its origin outlives
        // somewhere.
        let mut required: Vec<Vec<Origin>> = vec![Vec::new(); self.opaque_outlives.len()];
        for lifetime in universal.iter().map(|u| u.origin) {
            let mut outliving = HashSet::default();
            let mut stack = vec![lifetime];
            while let Some(origin) = stack.pop() {
                if outliving.insert(origin) {
                    stack.extend(longer_than.get(&origin).into_iter().flatten());
                }
            }
            for ((_, origin, _), lifetimes) in self.opaque_outlives.iter().zip(&mut required) {
                if outliving.contains(origin) {
                    lifetimes.push(lifetime);
                }
            }
        }
        let mut out: Vec<(Location, Ty)> = Vec::new();
        for ((ty, _, location), lifetimes) in self.opaque_outlives.iter().zip(&required) {
            if opaque_outlives(ty, lifetimes, &outlives) {
                continue;
            }
            let short = (*location, ty.clone());
            if !out.contains(&short) {
                out.push(short);
            }
        }
        out.sort_by_key(|(location, _)| *location);
        out
    }

    /// The destination of an assignment or call: defines a bare local (or reads the root
    /// of a projected place), writes shallowly and kills the loans the write makes stale.
    /// The type of a local the program wrote is well-formed wherever something flows into
    /// it.
    fn write_dest(&mut self, place: &Place, location: Location) {
        if place.is_local() {
            self.define(place.local, location);
        } else {
            self.use_local(place.local, location);
        }
        self.access(place, AccessKind::Write, location);
        if let Some(ascribed) = self.body.ascribed.get(&place.local) {
            let region = self.locals[place.local.index()].clone();
            let ty = &self.body.local_decl(place.local).ty;
            match (ascribed, ty) {
                (Ascribed::Referent, Ty::Ref(_, ty)) => {
                    self.well_formed(ty, region.referent(), location);
                }
                _ => self.well_formed(ty, &region, location),
            }
        }
        // `a[i] = ..` may write another element than a loan's `a[j]`: it kills nothing, as
        // in rustc. Otherwise the write kills the loans of the places it overlaps: every
        // loan of the local for a bare local or `*r`.
        if !place.has_index() {
            let mid = self.table.mid(location);
            for (index, loan) in self.loans.iter().enumerate() {
                if places_conflict(place, AccessKind::Move, &loan.place, loan.mutability) {
                    self.all.loan_killed_at.push((Loan(index), mid));
                }
            }
        }
    }

    /// `subset_base(src, dst)` for each pair of corresponding references: the value's
    /// origin must outlive the destination's. Below a `&mut` the referent is invariant.
    fn relate(&mut self, src: &RegionTy, dst: &RegionTy, point: Point, invariant: bool) {
        match (src, dst) {
            (RegionTy::Ref(m, src_origin, src_inner), RegionTy::Ref(_, dst_origin, dst_inner)) => {
                if src_origin != dst_origin {
                    self.all.subset_base.push((*src_origin, *dst_origin, point));
                    if invariant {
                        self.all.subset_base.push((*dst_origin, *src_origin, point));
                    }
                }
                self.relate(src_inner, dst_inner, point, invariant || m.is_mut());
            }
            // Element by element; a tuple is covariant in its elements, and an instance in
            // its arguments (its fields hold them).
            (RegionTy::Tuple(src_elems), RegionTy::Tuple(dst_elems))
            | (
                RegionTy::Adt {
                    args: src_elems, ..
                },
                RegionTy::Adt {
                    args: dst_elems, ..
                },
            ) => {
                for (s, d) in src_elems.iter().zip(dst_elems) {
                    self.relate(s, d, point, invariant);
                }
            }
            _ => {}
        }
    }

    fn place_region_ty(&self, place: &Place) -> RegionTy {
        self.locals[place.local.index()]
            .project(&place.projection)
            .clone()
    }

    fn define(&mut self, local: Local, location: Location) {
        self.all
            .var_defined_at
            .push((Variable(local.index()), self.table.mid(location)));
    }

    fn use_local(&mut self, local: Local, location: Location) {
        let mid = self.table.mid(location);
        self.all.var_used_at.push((Variable(local.index()), mid));
        self.uses_at.entry(mid).or_default().push(local);
    }

    /// Invalidates every loan the access conflicts with, at `Start`.
    fn access(&mut self, place: &Place, kind: AccessKind, location: Location) {
        self.access_except(place, kind, location, None);
    }

    /// [`Self::access`], ignoring the loan `except` (the one an activation activates). A
    /// two-phase loan that is only reserved here counts as shared for a read or a shared
    /// borrow, which is all it tolerates.
    fn access_except(
        &mut self,
        place: &Place,
        kind: AccessKind,
        location: Location,
        except: Option<Loan>,
    ) {
        let start = self.table.start(location);
        for (index, loan) in self.loans.iter().enumerate() {
            if except == Some(Loan(index)) || loan.behind_shared_ref {
                continue;
            }
            // A move leaves the scrutinee's memory as it was, so a guard may move it out
            // (rustc leaves this to the move checks, which reject any later use).
            if loan.fake == Some(FakeBorrowKind::Guard) && kind == AccessKind::Move {
                continue;
            }
            // A fake borrow is shallow (rustc's `FakeBorrowKind::Shallow`): it does not
            // cover the places below its own. A compared reference's does not cover its
            // referent (`*r = 3`, `&mut *r` are the reborrow's to check, if any); a guard's
            // freezes what the match tested, not the rest of the value (a write to an
            // enum's payload in a guard that tested only its discriminant).
            if loan.fake.is_some() && place.projection.len() > loan.place.projection.len() {
                continue;
            }
            let reading = matches!(
                kind,
                AccessKind::Read | AccessKind::SliceLen | AccessKind::SharedBorrow
            );
            let mutability = if reading && loan.is_reserved_at(location, &self.dominators) {
                Mutability::Not
            } else {
                loan.mutability
            };
            if places_conflict(place, kind, &loan.place, mutability) {
                invalidate(
                    &mut self.all,
                    &mut self.invalidations,
                    (start, Loan(index)),
                    kind,
                    place,
                );
            }
        }
    }

    fn kill_loans_of_local(&mut self, local: Local, location: Location) {
        let mid = self.table.mid(location);
        for (index, loan) in self.loans.iter().enumerate() {
            if loan.place.local == local {
                self.all.loan_killed_at.push((Loan(index), mid));
            }
        }
    }
}

/// The locations where each local is used as an operand, as the base of a borrowed,
/// mentioned or dropped place, or as the base of a place written through (`(*t).0 = 1`),
/// for the activations of two-phase borrows: a temporary used exactly once, or not at
/// all. A `switchInt`'s discriminant is an integer, never such a borrow's temporary (a
/// reference), so it is not counted. The MIR validator's `two_phase_borrows` counts the
/// same uses, apart from mentions (`PlaceMention`), which MIR building never makes of
/// such a temporary; keep the two in step.
fn operand_uses(body: &Body) -> HashMap<Local, Vec<Location>> {
    let mut uses: HashMap<Local, Vec<Location>> = HashMap::default();
    let mut add = |place: &Place, at: Location| uses.entry(place.local).or_default().push(at);
    for bb in body.block_ids() {
        let data = body.block(bb);
        for (index, statement) in data.statements.iter().enumerate() {
            let at = Location::new(bb, index);
            let (dest, rvalue) = match &statement.kind {
                StatementKind::Assign(dest, rvalue) => (dest, rvalue),
                StatementKind::PlaceMention(place) => {
                    add(place, at);
                    continue;
                }
                _ => continue,
            };
            if !dest.is_local() {
                add(dest, at);
            }
            match rvalue {
                Rvalue::Use(op)
                | Rvalue::UnaryOp(_, op)
                | Rvalue::Cast(op, _)
                | Rvalue::Repeat(op, _)
                | Rvalue::PointerCoercion(op, _) => {
                    op.place().into_iter().for_each(|p| add(p, at));
                }
                Rvalue::BinaryOp(_, l, r) => {
                    l.place()
                        .into_iter()
                        .chain(r.place())
                        .for_each(|p| add(p, at));
                }
                Rvalue::Aggregate(_, ops) => ops
                    .iter()
                    .filter_map(Operand::place)
                    .for_each(|p| add(p, at)),
                Rvalue::Subslice(..) => rvalue
                    .operands()
                    .into_iter()
                    .filter_map(Operand::place)
                    .for_each(|p| add(p, at)),
                Rvalue::Ref(_, place) | Rvalue::Discriminant(place) | Rvalue::Len(place) => {
                    add(place, at);
                }
            }
        }
        let at = Location::terminator_of(body, bb);
        match data.terminator.as_ref().map(|t| &t.kind) {
            Some(TerminatorKind::Call {
                args, destination, ..
            }) => {
                args.iter()
                    .filter_map(Operand::place)
                    .for_each(|p| add(p, at));
                if !destination.is_local() {
                    add(destination, at);
                }
            }
            Some(TerminatorKind::Drop { place, .. }) => add(place, at),
            _ => {}
        }
    }
    uses
}

/// Makes `origins` live wherever `variable` is, and returns them sorted, each once.
fn declare_origins(
    all: &mut AllFacts<SabikoFacts>,
    variable: Variable,
    mut origins: Vec<Origin>,
) -> Vec<Origin> {
    origins.sort_unstable();
    origins.dedup();
    all.use_of_var_derefs_origin
        .extend(origins.iter().map(|&origin| (variable, origin)));
    origins
}

/// Records that an access to `place` at a point invalidates a loan, for the engine and, the
/// first such access, for the error message.
fn invalidate(
    all: &mut AllFacts<SabikoFacts>,
    invalidations: &mut HashMap<(Point, Loan), Invalidation>,
    at: (Point, Loan),
    kind: AccessKind,
    place: &Place,
) {
    all.loan_invalidated_at.push(at);
    invalidations.entry(at).or_insert_with(|| Invalidation {
        kind,
        place: place.clone(),
    });
}

/// The places that `copy` operands read, where, and whether the operand is repeated more
/// than once. A `switchInt`'s discriminant has no origins and is left out.
fn copied_places(body: &Body) -> Vec<(&Place, bool, Location)> {
    let mut operands: Vec<(&Operand, bool, Location)> = Vec::new();
    for bb in body.block_ids() {
        let data = body.block(bb);
        for (index, statement) in data.statements.iter().enumerate() {
            if let StatementKind::Assign(_, rvalue) = &statement.kind {
                let repeated = matches!(rvalue, Rvalue::Repeat(_, 2..));
                let at = Location::new(bb, index);
                operands.extend(rvalue.operands().into_iter().map(|op| (op, repeated, at)));
            }
        }
        if let Some(TerminatorKind::Call { args, .. }) = data.terminator.as_ref().map(|t| &t.kind) {
            let at = Location::terminator_of(body, bb);
            operands.extend(args.iter().map(|op| (op, false, at)));
        }
    }
    let copied = operands
        .into_iter()
        .filter_map(|(op, repeated, at)| match op {
            Operand::Copy(place) => Some((place, repeated, at)),
            _ => None,
        });
    copied.collect()
}

/// The position of the last `Field` in the projection of `place`.
fn last_field(place: &Place) -> Option<usize> {
    let is_field = |elem: &PlaceElem| matches!(elem, PlaceElem::Field(..));
    place.projection.iter().rposition(is_field)
}

/// Whether `place` goes through a `Deref` of a shared reference (rustc's `ignore_borrow`).
fn is_behind_shared_ref(body: &Body, place: &Place) -> bool {
    (0..place.projection.len()).any(|index| {
        place.projection[index] == PlaceElem::Deref
            && matches!(
                Place {
                    local: place.local,
                    projection: place.projection[..index].to_vec(),
                }
                .ty(body),
                Ty::Ref(Mutability::Not, _)
            )
    })
}

/// Whether two projections of slice patterns into the same array or slice cannot share an
/// element, by rustc's `place_projection_conflict`: `s[0]` and `s[1]`; `s[0]` and the last
/// element when a pattern showed that there are two; an element and an `x @ ..` that
/// leaves it out. An index `s[i]` may be any element, a constant one included.
fn are_disjoint_elements(a: &PlaceElem, b: &PlaceElem) -> bool {
    use PlaceElem::{ConstantIndex, Subslice};
    if let (Some(a), Some(b)) = (a.array_range(), b.array_range()) {
        return a.end <= b.start || b.end <= a.start;
    }
    match (a, b) {
        (
            &ConstantIndex {
                offset: a,
                min_length: a_length,
                from_end: a_from_end,
            },
            &ConstantIndex {
                offset: b,
                min_length: b_length,
                from_end: b_from_end,
            },
        ) => {
            let length = a_length.max(b_length);
            match (a_from_end, b_from_end) {
                (true, false) => b < length - a,
                (false, true) => a < length - b,
                _ => a != b,
            }
        }
        // An `x @ ..` of a slice leaves out the first `from` and the last `to` elements.
        (
            ConstantIndex {
                offset, from_end, ..
            },
            Subslice { from, to, .. },
        )
        | (
            Subslice { from, to, .. },
            ConstantIndex {
                offset, from_end, ..
            },
        ) => {
            if *from_end {
                offset <= to
            } else {
                offset < from
            }
        }
        _ => false,
    }
}

/// Whether an access of `access` with `kind` conflicts with a loan of `borrowed`.
///
/// Two places rooted at different locals never conflict, nor do two that reach different
/// fields of the same struct. Otherwise one is a prefix of the other: a shallow access
/// cannot reach a loan that extends past it through a `Deref`, a slice's length read
/// cannot reach one that extends past it at all, and the remaining cases are decided by
/// [`AccessKind::conflicts_with`].
#[must_use]
pub fn places_conflict(
    access: &Place,
    kind: AccessKind,
    borrowed: &Place,
    loan_mutability: Mutability,
) -> bool {
    if access.local != borrowed.local {
        return false;
    }
    for (a, b) in access.projection.iter().zip(&borrowed.projection) {
        match (a, b) {
            (PlaceElem::Field(fa, _), PlaceElem::Field(fb, _)) if fa != fb => return false,
            // Two variants of one enum never hold values at the same time.
            (PlaceElem::Downcast(va), PlaceElem::Downcast(vb)) if va != vb => return false,
            _ if are_disjoint_elements(a, b) => return false,
            _ => {}
        }
    }
    // A slice's length is no part of its elements: a loan below the slice place leaves
    // it readable (rustc's `ArtificialField::ArrayLength`).
    if kind == AccessKind::SliceLen && borrowed.projection.len() > access.projection.len() {
        return false;
    }
    // A shallow access stops at a dereference in the loan's projections past its own (there
    // are none when the loan's place is no longer).
    if kind.is_shallow()
        && borrowed
            .projection
            .iter()
            .skip(access.projection.len())
            .any(|elem| *elem == PlaceElem::Deref)
    {
        return false;
    }
    kind.conflicts_with(loan_mutability)
}

/// Whether `ty` outlives `lifetimes`: `outlives` says so of it, a type parameter or an
/// associated type, or it does of all types in it.
fn opaque_outlives(
    ty: &Ty,
    lifetimes: &[Origin],
    outlives: &impl Fn(&Ty, &[Origin]) -> bool,
) -> bool {
    let parts = || {
        ty.parts()
            .iter()
            .all(|t| opaque_outlives(t, lifetimes, outlives))
    };
    match ty {
        Ty::Param(_) => outlives(ty, lifetimes),
        Ty::Assoc(_) => outlives(ty, lifetimes) || parts(),
        _ => parts(),
    }
}

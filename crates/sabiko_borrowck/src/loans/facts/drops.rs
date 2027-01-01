//! Drop-liveness and unwinding: what the end of a value uses of what it borrows.
//!
//! Dropping a value runs the `Drop` code of its type, which may use every reference the
//! type's generic arguments hold; a type with drop glue but no `Drop` of its own uses what
//! its fields' drops use, and a reference is not used at all (rustc's `dropck_outlives`).
//! So a `D<&T>` keeps its loans alive to its drop and a `(&T, D<i32>)` does not (#339). The
//! drop only counts where the local may hold a value: a moved value is not dropped. As in
//! rustc, moving parts out of a value does not make the whole count as moved.
//!
//! A second Polonius variable per local holds the origins its drop uses: *used* at the
//! drops of the local, and *defined* where the local is written, moved, dropped or ends,
//! and also where control joins a path on which the local still holds its value, or
//! unwinds, while it holds none, so that a drop there does not keep the loans alive on the
//! path that moved the value.
//!
//! A panic drops the locals too. Each cleanup scope ([`sabiko_mir::CleanupData`]) gets the
//! two points of a location of its own (`LocationTable::cleanup_start`), where its local is
//! dropped, with an edge to its parent's; every point that may unwind has an edge to the
//! innermost scope around it. Those points are rustc's: calls (printing, `len()` and
//! comparisons of references included), drops (also of a moved value), checked operations,
//! assignments that replace a value with drop glue, and the head of every loop (rustc's
//! false unwind edge, so that even `loop {}` drops what is in scope).

use sabiko_mir::elaborate::statement_may_panic;
use sabiko_mir::{
    BasicBlock, Body, CleanupScope, Local, Operand, Place, Rvalue, Statement, StatementKind,
    Terminator, TerminatorKind, Ty,
};
use sabiko_types::ItemTypes;

use super::{declare_origins, invalidate, places_conflict, AccessKind, Generator};
use crate::dataflow::{self, Analysis, BitSet, Location, Results};
use crate::loans::regions::{Loan, Origin, Point, RegionTy, Variable};
use crate::moves::for_each_terminator_operand;

/// The locals that may hold a value, whole or with parts moved out.
struct MaybeHoldsValue;

impl MaybeHoldsValue {
    fn move_out(state: &mut BitSet, operand: &Operand) {
        if let Operand::Move(place) = operand {
            if place.is_local() {
                state.remove(place.local.index());
            }
        }
    }

    fn move_out_operands(state: &mut BitSet, rvalue: &Rvalue) {
        for op in rvalue.operands() {
            Self::move_out(state, op);
        }
    }

    fn write(state: &mut BitSet, place: &Place) {
        if place.is_local() {
            state.insert(place.local.index());
        }
    }
}

impl Analysis for MaybeHoldsValue {
    fn bottom_value(&self, body: &Body) -> BitSet {
        BitSet::new_empty(body.locals.len())
    }

    fn initialize_start_block(&self, body: &Body, state: &mut BitSet) {
        for local in body.args() {
            state.insert(local.index());
        }
    }

    fn join(&self, into: &mut BitSet, from: &BitSet) -> bool {
        into.union_with(from)
    }

    fn apply_statement(&self, state: &mut BitSet, statement: &Statement, _: Location) {
        match &statement.kind {
            StatementKind::Assign(dest, rvalue) => {
                Self::move_out_operands(state, rvalue);
                Self::write(state, dest);
            }
            StatementKind::StorageLive(local) | StatementKind::StorageDead(local) => {
                state.remove(local.index());
            }
            StatementKind::PlaceMention(_) | StatementKind::FakeRead(..) | StatementKind::Nop => {}
        }
    }

    fn apply_terminator(&self, state: &mut BitSet, terminator: &Terminator, _: Location) {
        for_each_terminator_operand(terminator, |op| Self::move_out(state, op));
        match &terminator.kind {
            TerminatorKind::Call { destination, .. } => Self::write(state, destination),
            // Its `StorageDead` may come later: the element of `[e; 0]` is dropped at once,
            // and ends with the statement.
            TerminatorKind::Drop { place, .. } if place.is_local() => {
                state.remove(place.local.index());
            }
            _ => {}
        }
    }
}

/// The origins the drop of a value of type `ty` uses.
fn drop_origins(ty: &Ty, region: &RegionTy, items: &ItemTypes, out: &mut Vec<Origin>) {
    if !items.needs_drop(ty) {
        return;
    }
    match (ty, region) {
        (Ty::Adt(def, args), RegionTy::Adt { args: held, fields }) => {
            if items.drop_impl(*def).is_some() {
                out.extend(held.iter().flat_map(RegionTy::origins));
                return;
            }
            let adt = items.adt(*def);
            let types = adt.all_field_tys().map(|ty| adt.field_ty(ty, args));
            for (ty, region) in types.zip(fields.iter().flatten()) {
                drop_origins(&ty, region, items, out);
            }
        }
        (Ty::Tuple(types), RegionTy::Tuple(regions)) => {
            for (ty, region) in types.iter().zip(regions) {
                drop_origins(ty, region, items, out);
            }
        }
        (Ty::Array(elem, _), RegionTy::Tuple(regions)) => {
            for region in regions {
                drop_origins(elem, region, items, out);
            }
        }
        _ => {}
    }
}

impl Generator<'_> {
    /// Generates the facts of the module docs.
    pub(super) fn drops(&mut self) {
        let body = self.body;
        for (index, decl) in body.locals.iter().enumerate() {
            let mut origins = Vec::new();
            drop_origins(
                &decl.ty,
                &self.locals[index],
                &self.typeck.items,
                &mut origins,
            );
            if origins.is_empty() {
                continue;
            }
            let local = Local(u32::try_from(index).expect("fewer than 2^32 locals"));
            let variable = self.drop_variable(local);
            let origins = declare_origins(&mut self.all, variable, origins);
            self.drop_origins.insert(local, origins);
        }
        // Unwinding can only conflict with a loan of something it drops.
        let unwinds = self
            .loans
            .iter()
            .any(|loan| body.cleanups.iter().any(|c| c.local == loan.place.local));
        if self.drop_origins.is_empty() && !unwinds {
            return;
        }
        let results = dataflow::iterate_to_fixpoint(body, &MaybeHoldsValue);
        for bb in body.block_ids() {
            let mut state = results.entry_set(bb).clone();
            self.drops_of_block(bb, &mut state, &results);
        }
        for index in 0..body.cleanups.len() {
            self.cleanup(CleanupScope(
                u32::try_from(index).expect("fewer than 2^32 cleanup scopes"),
            ));
        }
    }

    fn drop_variable(&self, local: Local) -> Variable {
        Variable(self.body.locals.len() + local.index())
    }

    fn drops_of_block(&mut self, bb: BasicBlock, state: &mut BitSet, results: &Results) {
        let body = self.body;
        let data = body.block(bb);
        let scope = data.cleanup;
        if self.is_loop_head(bb) {
            let start = self.table.start(Location::new(bb, 0));
            self.unwind(start, scope, state);
        }
        for (index, statement) in data.statements.iter().enumerate() {
            let location = Location::new(bb, index);
            if statement_may_panic(body, statement) {
                self.unwind(self.table.start(location), scope, state);
            }
            let mid = self.table.mid(location);
            let before = state.clone();
            if let StatementKind::Assign(dest, rvalue) = &statement.kind {
                MaybeHoldsValue::move_out_operands(state, rvalue);
                self.replace(dest, location, state);
            }
            MaybeHoldsValue.apply_statement(state, statement, location);
            if let StatementKind::Assign(dest, _) = &statement.kind {
                if body.unwinding.contains(&(statement.span, dest.clone())) {
                    self.unwind(mid, scope, state);
                }
            }
            self.define_dropped(mid, |local| {
                before.contains(local) && !state.contains(local)
            });
        }
        let terminator = data.terminator();
        let location = Location::terminator_of(body, bb);
        let mid = self.table.mid(location);
        for_each_terminator_operand(terminator, |op| MaybeHoldsValue::move_out(state, op));
        match &terminator.kind {
            TerminatorKind::Call { destination, .. } => {
                self.unwind(mid, scope, state);
                self.replace(destination, location, state);
            }
            TerminatorKind::Drop { place, .. } => {
                if place.is_local() && state.remove(place.local.index()) {
                    self.use_dropped(place.local, mid);
                }
                self.unwind(mid, scope, state);
            }
            _ => {}
        }
        MaybeHoldsValue.apply_terminator(state, terminator, location);
        // Where control joins a path on which the local still holds its value.
        let successors = terminator.kind.successors();
        self.define_dropped(mid, |local| {
            !state.contains(local)
                && successors
                    .iter()
                    .any(|&next| results.entry_set(next).contains(local))
        });
    }

    /// A write of `dest` at `location`, which drops the value the place holds, if `held`
    /// says so. That use is at `Start`, before the write: a use at `Mid` would carry the old
    /// value's loans over to the new one. A write below a local uses the local anyway.
    fn replace(&mut self, dest: &Place, location: Location, held: &BitSet) {
        if !dest.is_local() || !self.drop_origins.contains_key(&dest.local) {
            return;
        }
        if held.contains(dest.local.index()) {
            self.use_dropped(dest.local, self.table.start(location));
        }
        self.define_drop(dest.local, self.table.mid(location));
    }

    /// The point `from`, where the locals in `state` hold values, may unwind.
    fn unwind(&mut self, from: Point, scope: Option<CleanupScope>, state: &BitSet) {
        let Some(innermost) = scope else {
            return;
        };
        let to = self.table.cleanup_start(innermost);
        self.all.cfg_edge.push((from, to));
        let mut scope = scope;
        while let Some(at) = scope {
            let data = self.body.cleanup(at);
            if !state.contains(data.local.index()) {
                self.define_drop(data.local, from);
            }
            scope = data.parent;
        }
    }

    fn use_dropped(&mut self, local: Local, at: Point) {
        if self.drop_origins.contains_key(&local) {
            let variable = self.drop_variable(local);
            self.all.var_used_at.push((variable, at));
            self.drops_at.entry(at).or_default().push(local);
        }
    }

    /// No drop after `at` uses what `local` holds there.
    fn define_drop(&mut self, local: Local, at: Point) {
        if self.drop_origins.contains_key(&local) {
            self.all
                .var_defined_at
                .push((self.drop_variable(local), at));
        }
    }

    /// [`Self::define_drop`] for the locals `which`.
    fn define_dropped(&mut self, point: Point, which: impl Fn(usize) -> bool) {
        for local in self.drop_origins.keys() {
            if which(local.index()) {
                let variable = self.drop_variable(*local);
                self.all.var_defined_at.push((variable, point));
            }
        }
    }

    /// Whether a back edge enters `bb`.
    fn is_loop_head(&self, bb: BasicBlock) -> bool {
        self.predecessors[bb.index()]
            .iter()
            .any(|&pred| self.dominators.block_dominates(bb, pred))
    }

    /// The points of a cleanup scope: its local is dropped, then its parent's.
    fn cleanup(&mut self, scope: CleanupScope) {
        let start = self.table.cleanup_start(scope);
        let mid = Point(start.0 + 1);
        self.all.cfg_edge.push((start, mid));
        let data = self.body.cleanup(scope);
        if let Some(parent) = data.parent {
            self.all
                .cfg_edge
                .push((mid, self.table.cleanup_start(parent)));
        }
        let dropped = Place::local(data.local);
        for (index, loan) in self.loans.iter().enumerate() {
            // A drop is shallow: it reaches no loan behind a reference.
            if loan.fake
                || !places_conflict(&dropped, AccessKind::Drop, &loan.place, loan.mutability)
            {
                continue;
            }
            invalidate(
                &mut self.all,
                &mut self.invalidations,
                (start, Loan(index)),
                AccessKind::Drop,
                &dropped,
            );
        }
        self.use_dropped(data.local, mid);
        self.define_drop(data.local, mid);
    }
}

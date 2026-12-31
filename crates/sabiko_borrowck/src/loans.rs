//! Loan checking: shared XOR mutable, no mutation, move or drop of a borrowed place while
//! a loan is live, no reference outliving its referent.
//!
//! The check is the NLL formulation solved by the Polonius engine:
//! - [`regions`] assigns an origin to every reference type in the body and to the
//!   function signature (universal origins, with return-type elision);
//! - [`facts`] walks the MIR once and produces the engine's input facts: CFG, loans,
//!   subset constraints, variable definitions and uses, invalidating accesses and kills;
//! - this module runs the engine and turns `errors` (a live loan invalidated by an
//!   access) and `subset_errors` (a flow between two signature origins the signature
//!   does not declare) into diagnostics `E0408`..`E0416`.
//!
//! A loan is live at a point when some variable whose type holds an origin containing the
//! loan may still be used, so a borrow ends at its last use, not at the end of its scope.
//!
//! `E0416` (missing lifetime specifier) depends only on a signature, so it is reported by
//! [`check_signatures`], which the driver runs for every function whether or not its body
//! type-checked; [`check_loans`] skips a body whose signature elision cannot resolve.

pub mod facts;
pub mod regions;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use polonius_engine::{Algorithm, Output};
use sabiko_diagnostics::{Diagnostic, DiagnosticSink, ErrorCode};
use sabiko_mir::{
    Body, CleanupScope, FakeBorrowKind, Local, LocalKind, Place, StatementKind, TerminatorKind, Ty,
};
use sabiko_resolve::{DefKind, ResolveResults};
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_span::Span;
use sabiko_types::{FnSig, TypeckResults};

use crate::check::{describe_any_place, user_place};
use crate::dataflow::Location;
use facts::{AccessKind, Facts, FactsError, LocationTable, SabikoFacts};
use regions::{signature_regions, Loan, Origin, OriginSupply, Point, SiteElem};

/// Reports E0416 for every user function whose return type borrows when elision cannot
/// say from which parameter. Runs on signatures alone, in definition order, so it does
/// not need the body to have type-checked or reached MIR.
pub fn check_signatures(
    resolve: &ResolveResults,
    typeck: &TypeckResults,
    sink: &mut DiagnosticSink,
) {
    for def in resolve.defs_of_kind(DefKind::Fn) {
        if resolve.builtin(def).is_some() {
            continue;
        }
        let sig = typeck.items.fn_sig(def);
        let regions = signature_regions(sig, &typeck.items, &mut OriginSupply::default());
        if regions.output.is_none() {
            report_missing_lifetime(sig, regions.input_origins, sink);
        }
    }
}

/// Reports conflicting borrows and references that outlive their referents.
pub fn check_loans(
    body: &Body,
    resolve: &ResolveResults,
    typeck: &TypeckResults,
    sink: &mut DiagnosticSink,
) {
    let facts = match facts::generate(body, typeck) {
        Ok(facts) => facts,
        // The signature cannot be used; `check_signatures` reports it (E0416).
        Err(FactsError::MissingLifetime { .. }) => return,
    };
    for (span, why) in &facts.unrelated_bounds {
        sink.emit(
            Diagnostic::error(
                ErrorCode::INTERNAL_ERROR,
                "internal compiler error: the borrow checker could not relate the regions of a bound the type checker proved",
            )
            .with_label(*span, "needed here")
            .with_note(why.clone())
            .with_note("this is a bug in the Sabiko compiler; please report it"),
        );
    }
    for (location, ty) in &facts.short_types {
        let name = ty.display(resolve);
        let kind = match ty {
            Ty::Assoc(_) => "associated",
            _ => "parameter",
        };
        sink.emit(
            Diagnostic::error(
                ErrorCode::LIFETIME_TOO_SHORT,
                format!("the {kind} type `{name}` may not live long enough"),
            )
            .with_label(
                location.span(body),
                format!("so that the type `{name}` will meet its required lifetime bounds"),
            )
            .with_note(
                "a value of this type may hold references, and the signature does not say that \
                 they outlive the lifetime required here; explicit lifetimes are planned for \
                 Phase 9",
            ),
        );
    }
    // `Hybrid` first ignores the order of the points, which is much cheaper and finds every
    // error `DatafrogOpt` does; only a body with a possible error gets the precise analysis.
    let output = Output::compute(&facts.all, Algorithm::Hybrid, true);
    let mut successors: HashMap<Point, Vec<Point>> = HashMap::default();
    let mut predecessors: HashMap<Point, Vec<Point>> = HashMap::default();
    for &(from, to) in &facts.all.cfg_edge {
        successors.entry(from).or_default().push(to);
        predecessors.entry(to).or_default().push(from);
    }
    let reporter = Reporter {
        body,
        resolve,
        typeck,
        facts: &facts,
        output: &output,
        successors,
        predecessors,
    };
    reporter.report_errors(sink);
    reporter.report_subset_errors(sink);
}

/// E0416: the return type borrows but the signature cannot say from which parameter.
fn report_missing_lifetime(sig: &FnSig, input_origins: usize, sink: &mut DiagnosticSink) {
    let why = if input_origins == 0 {
        "but there is no value for it to be borrowed from"
    } else {
        "but the signature does not say which one of the parameters it is borrowed from"
    };
    sink.emit(
        Diagnostic::error(
            ErrorCode::MISSING_LIFETIME_SPECIFIER,
            "missing lifetime specifier",
        )
        .with_label(sig.name_span, "expected named lifetime parameter")
        .with_note(format!(
            "this function's return type contains a borrowed value, {why}"
        ))
        .with_note("explicit lifetimes are planned for Phase 9; see docs/PLAN.md"),
    );
}

struct Reporter<'a> {
    body: &'a Body,
    resolve: &'a ResolveResults,
    typeck: &'a TypeckResults,
    facts: &'a Facts,
    output: &'a Output<SabikoFacts>,
    successors: HashMap<Point, Vec<Point>>,
    predecessors: HashMap<Point, Vec<Point>>,
}

impl Reporter<'_> {
    /// One diagnostic per (location, loan) pair in `errors`, deduplicated as rustc's
    /// `MirBorrowckCtxt` does (decision 101). The errors are visited in rustc's order,
    /// blocks in reverse postorder, since what is reported first decides what is
    /// suppressed later:
    /// - an access is reported once per place and span, for the first loan it conflicts
    ///   with (rustc's `access_place_error_reported`, and its `Control::Break` after the
    ///   first conflicting borrow): an inclusive range's two comparisons; `&mut m` in a
    ///   guard over `*m` with the fake borrows of `*m` and of `m`; `r == { let t = r; t }`
    ///   with the reborrow `&*r` and the shallow borrow of `r` (the reborrow's, made
    ///   first); `StorageDead(a)` ending two loans of `a` (`let a = 1; (&a, &a)`). The
    ///   end of a local's storage is keyed by the local alone: rustc gives every
    ///   `StorageDead` of a scope the scope's span, so those of an early `return` and of
    ///   the block's end are one access (`if c { return &a; } &a` is one error). A drop
    ///   keeps the `(place, span)` key: rustc reports the drops on the two paths
    ///   separately when the local has drop glue (E0515 and E0713 there, two E0414 here).
    ///   Accesses of distinct places at one point are distinct errors (decision 99): a
    ///   call that activates two two-phase borrows, each conflicting with a guard's or a
    ///   comparison's fake borrow;
    /// - a loan outliving its local is reported once per loan, keyed by its root local
    ///   and its span in the same set (rustc's `report_borrowed_value_does_not_live_long_
    ///   enough`). A `return` ends the storage of the parameters (and of any local data
    ///   still borrowed) loan by loan, as rustc's `check_for_invalidation_at_exit` does,
    ///   not as one access: `(&a, &a)` returning a parameter's loans twice is two errors
    ///   (#174). A loan whose own creation was already an error (`let s = &a;` while `a`
    ///   is mutably borrowed) is not reported again when it escapes;
    /// - the activation of a two-phase borrow of a place whose reservation was an error is
    ///   not reported (rustc's `reservation_error_reported`): `v.Add(v.Bump())`,
    ///   `V(m, m)`. As in rustc (a FIXME there), the set is per place for the whole body,
    ///   not per loan: after `v.Add(v.Bump());` (`Bump` taking `&mut self`), a later
    ///   `let r = &v; v.Add(1); r.N` activates another borrow of `v` against another loan,
    ///   and that error is not reported either.
    fn report_errors(&self, sink: &mut DiagnosticSink) {
        let mut errors: Vec<(Point, Loan)> = Vec::new();
        for (&point, loans) in &self.output.errors {
            debug_assert!(!LocationTable::is_mid(point), "invalidations are at Start");
            errors.extend(loans.iter().map(|&loan| (point, loan)));
        }
        if errors.is_empty() {
            return;
        }
        // `reverse_postorder` lists unreachable blocks too, last.
        let mut rpo_index = vec![usize::MAX; self.body.blocks.len()];
        for (index, bb) in self.body.reverse_postorder().into_iter().enumerate() {
            rpo_index[bb.index()] = index;
        }
        errors.sort_unstable_by_key(|&(point, loan)| {
            let table = &self.facts.table;
            // Unwinding comes last: what it drops while borrowed is mostly an error where
            // the scope ends, too.
            let order = if table.cleanup_scope(point).is_some() {
                (usize::MAX, usize::MAX)
            } else {
                let location = table.location(point);
                (rpo_index[location.block.index()], location.statement_index)
            };
            (order, point, loan)
        });
        errors.dedup();
        let mut reported: HashSet<(Place, Span)> = HashSet::default();
        let mut storage_ended: HashSet<Place> = HashSet::default();
        let mut reservation_errors: HashSet<Place> = HashSet::default();
        for (point, loan) in errors {
            let Some(invalidation) = self.facts.invalidations.get(&(point, loan)) else {
                continue;
            };
            if invalidation.kind == AccessKind::Activation
                && reservation_errors.contains(&invalidation.place)
            {
                continue;
            }
            // The access's key is looked up before the loan's and recorded after it, as in
            // rustc: a loan's span may be its `StorageDead`'s (a block's tail temporary),
            // which must not hide it.
            let ends_storage = invalidation.kind == AccessKind::StorageDead;
            let access = (invalidation.kind != AccessKind::Return && !ends_storage)
                .then(|| (invalidation.place.clone(), self.point_span(point)));
            if access.as_ref().is_some_and(|key| reported.contains(key))
                || (ends_storage && storage_ended.contains(&invalidation.place))
            {
                continue;
            }
            let repeated_loan = matches!(
                invalidation.kind,
                AccessKind::StorageDead | AccessKind::Drop | AccessKind::Return
            ) && {
                let data = &self.facts.loans[loan.index()];
                !reported.insert((Place::local(data.place.local), data.span))
            };
            reported.extend(access);
            if ends_storage {
                storage_ended.insert(invalidation.place.clone());
            }
            if repeated_loan {
                continue;
            }
            if invalidation.kind == AccessKind::Reservation {
                reservation_errors.insert(invalidation.place.clone());
            }
            if let Some(diag) = self.loan_error(point, loan) {
                sink.emit(diag);
            }
        }
    }

    fn loan_error(&self, point: Point, loan: Loan) -> Option<Diagnostic> {
        let invalidation = self.facts.invalidations.get(&(point, loan))?;
        let data = &self.facts.loans[loan.index()];
        let span = self.point_span(point);
        let borrowed = self.describe(&data.place);
        let accessed = self.describe(&invalidation.place);
        if data.fake == Some(FakeBorrowKind::Guard) {
            // What the match inspects is frozen while a guard runs (rustc's E0510); moving
            // it out does not conflict with the fake borrow.
            let (message, label) = match invalidation.kind {
                AccessKind::Write => (
                    format!("cannot assign {accessed} in match guard"),
                    "cannot assign",
                ),
                _ => (
                    format!("cannot mutably borrow {accessed} in match guard"),
                    "cannot mutably borrow",
                ),
            };
            if matches!(
                invalidation.kind,
                AccessKind::Write
                    | AccessKind::MutBorrow
                    | AccessKind::Reservation
                    | AccessKind::Activation
            ) {
                return Some(
                    Diagnostic::error(ErrorCode::MUTATE_IN_GUARD, message)
                        .with_label(span, label)
                        .with_label(
                            data.span,
                            format!("value is immutable in match guard: {borrowed}"),
                        ),
                );
            }
        }
        let diag = match invalidation.kind {
            AccessKind::MutBorrow | AccessKind::Reservation | AccessKind::Activation
                if data.mutability.is_mut() =>
            {
                Diagnostic::error(
                    ErrorCode::MULTIPLE_MUT_BORROWS,
                    format!("cannot borrow {accessed} as mutable more than once at a time"),
                )
                .with_label(span, "second mutable borrow occurs here")
                .with_label(data.span, "first mutable borrow occurs here")
            }
            AccessKind::MutBorrow | AccessKind::Reservation | AccessKind::Activation => {
                Diagnostic::error(
                    ErrorCode::BORROW_CONFLICT,
                    format!(
                    "cannot borrow {accessed} as mutable because it is also borrowed as immutable"
                ),
                )
                .with_label(span, "mutable borrow occurs here")
                .with_label(data.span, "immutable borrow occurs here")
            }
            AccessKind::SharedBorrow => Diagnostic::error(
                ErrorCode::BORROW_CONFLICT,
                format!(
                    "cannot borrow {accessed} as immutable because it is also borrowed as mutable"
                ),
            )
            .with_label(span, "immutable borrow occurs here")
            .with_label(data.span, "mutable borrow occurs here"),
            AccessKind::Write => Diagnostic::error(
                ErrorCode::ASSIGN_TO_BORROWED,
                format!("cannot assign to {accessed} because it is borrowed"),
            )
            .with_label(
                span,
                format!("assignment to borrowed {accessed} occurs here"),
            )
            .with_label(data.span, format!("{borrowed} is borrowed here")),
            // rustc's `cannot_use_when_mutably_borrowed` names the borrowed place in the
            // label and the accessed one in the message.
            AccessKind::Read | AccessKind::SliceLen => Diagnostic::error(
                ErrorCode::USE_WHILE_MUTABLY_BORROWED,
                format!("cannot use {accessed} because it was mutably borrowed"),
            )
            .with_label(span, format!("use of borrowed {borrowed}"))
            .with_label(data.span, format!("{borrowed} is borrowed here")),
            AccessKind::Move => Diagnostic::error(
                ErrorCode::MOVE_WHILE_BORROWED,
                format!("cannot move out of {accessed} because it is borrowed"),
            )
            .with_label(span, format!("move out of {accessed} occurs here"))
            .with_label(data.span, format!("borrow of {borrowed} occurs here")),
            AccessKind::StorageDead | AccessKind::Drop | AccessKind::Return => {
                return Some(self.lifetime_error(point, loan, invalidation.kind));
            }
        };
        Some(self.with_later_use(diag, point, loan))
    }

    /// The borrowed local's storage ends while the loan is live: E0414 when the loan
    /// escapes through the return value, E0413 otherwise. As in rustc, the primary label
    /// is the borrow; the drop and the later use are context.
    fn lifetime_error(&self, point: Point, loan: Loan, kind: AccessKind) -> Diagnostic {
        let at = self.point_span(point);
        let data = &self.facts.loans[loan.index()];
        let borrowed = self.describe(&data.place);
        let root = data.place.local;
        if self.loan_in_any(point, loan, &self.facts.return_origins()) {
            return self.return_error(loan);
        }
        let local = self.describe(&Place::local(root));
        let diag = if self.body.local_decl(root).kind == LocalKind::Temp
            && matches!(kind, AccessKind::StorageDead | AccessKind::Drop)
        {
            // The MIR builder ends a statement's temporaries with the statement.
            Diagnostic::error(
                ErrorCode::DOES_NOT_LIVE_LONG_ENOUGH,
                "temporary value dropped while borrowed",
            )
            .with_label(
                data.span,
                "creates a temporary value which is freed while still in use",
            )
            .with_label(
                drop_span(at),
                "temporary value is freed at the end of this statement",
            )
        } else {
            let (span, label) = if kind == AccessKind::Return {
                (
                    at,
                    format!(
                        "{local} dropped here, when the function returns, while still borrowed"
                    ),
                )
            } else {
                (
                    drop_span(at),
                    format!("{local} dropped here while still borrowed"),
                )
            };
            Diagnostic::error(
                ErrorCode::DOES_NOT_LIVE_LONG_ENOUGH,
                format!("{borrowed} does not live long enough"),
            )
            .with_label(data.span, "borrowed value does not live long enough")
            .with_label(span, label)
        };
        self.with_later_use(diag, point, loan)
    }

    /// E0414 (rustc's E0515, `try_report_cannot_return_reference_to_local`): a loan of
    /// local data escapes through the return value. As in rustc, the error points at the
    /// value returned, the assignment to the return place that the loan flows through
    /// (`(&a, &a)`, `Some(&a)`, `r` in `let r = &a; r`), and is about a "reference to"
    /// the data when that is the borrow itself (`&a`), else about a "value referencing"
    /// it, with the borrow as a second label.
    fn return_error(&self, loan: Loan) -> Diagnostic {
        let data = &self.facts.loans[loan.index()];
        let root = data.place.local;
        let kind = self.body.local_decl(root).kind;
        let (what, borrowed_here) = match user_place(&data.place, self.body, self.typeck) {
            Some(place) => {
                let what = match (kind, data.place.is_local()) {
                    (LocalKind::Arg, true) => "function parameter",
                    (_, true) => "local variable",
                    (_, false) => "local data",
                };
                (
                    format!("{what} `{place}`"),
                    format!("`{place}` is borrowed here"),
                )
            }
            None if kind == LocalKind::Arg => (
                "function parameter".to_owned(),
                "function parameter borrowed here".to_owned(),
            ),
            None => (
                "temporary value".to_owned(),
                "temporary value created here".to_owned(),
            ),
        };
        let returned = self.returned_value_span(loan).unwrap_or(data.span);
        if returned == data.span {
            return Diagnostic::error(
                ErrorCode::RETURN_REF_TO_LOCAL,
                format!("cannot return reference to {what}"),
            )
            .with_label(
                returned,
                "returns a reference to data owned by the current function",
            );
        }
        Diagnostic::error(
            ErrorCode::RETURN_REF_TO_LOCAL,
            format!("cannot return value referencing {what}"),
        )
        .with_label(
            returned,
            "returns a value referencing data owned by the current function",
        )
        .with_label(data.span, borrowed_here)
    }

    /// The span of the first assignment to the return place, in reverse postorder, after
    /// which the return place holds `loan`: where the borrowed value is returned.
    fn returned_value_span(&self, loan: Loan) -> Option<Span> {
        let return_origins = self.facts.return_origins();
        self.body.reverse_postorder().into_iter().find_map(|bb| {
            let data = self.body.block(bb);
            let statements = data
                .statements
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    matches!(&s.kind, StatementKind::Assign(dest, _) if dest.local == Local::RETURN)
                })
                .map(|(index, s)| (Location::new(bb, index), s.span));
            let call = data.terminator.as_ref().and_then(|t| {
                matches!(&t.kind, TerminatorKind::Call { destination, .. } if destination.local == Local::RETURN)
                    .then(|| (Location::terminator_of(self.body, bb), t.span))
            });
            // The engine records an origin's loans once it flowed there: on the points
            // after the assignment's.
            statements.chain(call).find_map(|(location, span)| {
                let mid = self.facts.table.mid(location);
                self.successors
                    .get(&mid)
                    .into_iter()
                    .flatten()
                    .any(|&next| self.loan_in_any(next, loan, &return_origins))
                    .then_some(span)
            })
        })
    }

    /// Adds the "borrow later used here" label: the first use, after the error, of a
    /// variable whose type holds an origin that contained the loan when the error
    /// happened, or the drop that may use it. A loan that only the signature keeps alive is
    /// used when the function returns.
    fn with_later_use(&self, diag: Diagnostic, point: Point, loan: Loan) -> Diagnostic {
        let holders = self.origins_containing(point, loan);
        match self.later_use(point, &holders) {
            Some((at, LaterUse::Read(local))) => {
                let label = if local == Local::RETURN {
                    "borrow later used here, when the function returns"
                } else {
                    "borrow later used here"
                };
                return diag.with_label(self.point_span(at), label);
            }
            Some((at, LaterUse::Drop(local))) => {
                let span = self.point_span(at);
                // A replaced value is used at `Start`, any other drop is at `Mid`.
                let span = if LocationTable::is_mid(at) {
                    drop_span(span)
                } else {
                    span
                };
                return diag.with_label(span, self.drop_label(local));
            }
            None => {}
        }
        let universal: Vec<Origin> = self.facts.universal.iter().map(|u| u.origin).collect();
        if universal.iter().any(|origin| holders.contains(origin)) {
            if let Some(span) = self.return_span() {
                return diag.with_label(span, "borrow later used here, when the function returns");
            }
        }
        diag
    }

    /// The origins containing `loan` at `point`.
    fn origins_containing(&self, point: Point, loan: Loan) -> HashSet<Origin> {
        self.output
            .origin_contains_loan_at
            .get(&point)
            .map(|by_origin| {
                by_origin
                    .iter()
                    .filter(|(_, loans)| loans.contains(&loan))
                    .map(|(&origin, _)| origin)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn loan_in_any(&self, point: Point, loan: Loan, origins: &[Origin]) -> bool {
        let containing = self.origins_containing(point, loan);
        origins.iter().any(|origin| containing.contains(origin))
    }

    /// rustc's words for a borrow that a drop may use.
    fn drop_label(&self, local: Local) -> String {
        let decl = self.body.local_decl(local);
        let ty = decl.ty.display(self.resolve);
        let code = match &decl.ty {
            Ty::Adt(def, _) if self.typeck.items.drop_impl(*def).is_some() => "`Drop` code",
            _ => "destructor",
        };
        let what = match user_place(&Place::local(local), self.body, self.typeck) {
            Some(name) => format!("`{name}`"),
            None => "that temporary".to_owned(),
        };
        format!(
            "borrow might be used here, when {what} is dropped and runs the {code} for type `{ty}`"
        )
    }

    /// Breadth-first over the CFG from `from`: the first point where a local whose type
    /// holds one of `origins` is used, or dropped with a drop that uses it. Unwinding is
    /// looked at only when nothing else uses it, as in rustc.
    fn later_use(&self, from: Point, origins: &HashSet<Origin>) -> Option<(Point, LaterUse)> {
        self.later_use_along(from, origins, false)
            .or_else(|| self.later_use_along(from, origins, true))
    }

    fn later_use_along(
        &self,
        from: Point,
        origins: &HashSet<Origin>,
        unwinding: bool,
    ) -> Option<(Point, LaterUse)> {
        let table = &self.facts.table;
        let holds = |held: &[Origin]| held.iter().any(|origin| origins.contains(origin));
        let mut seen: HashSet<_> = std::iter::once(from).collect();
        let mut queue = VecDeque::from([from]);
        while let Some(point) = queue.pop_front() {
            if let Some(locals) = self.facts.uses_at.get(&point) {
                let mut locals = locals.iter().copied();
                if let Some(local) =
                    locals.find(|local| holds(&self.facts.locals[local.index()].origins()))
                {
                    return Some((point, LaterUse::Read(local)));
                }
            }
            if let Some(locals) = self.facts.drops_at.get(&point) {
                let mut locals = locals.iter().copied();
                if let Some(local) = locals.find(|local| holds(&self.facts.drop_origins[local])) {
                    return Some((point, LaterUse::Drop(local)));
                }
            }
            for &next in self.successors.get(&point).into_iter().flatten() {
                if (unwinding || table.cleanup_scope(next).is_none()) && seen.insert(next) {
                    queue.push_back(next);
                }
            }
        }
        None
    }

    /// E0415: a value flows from one signature origin into another without the signature
    /// saying so. Universal origins are live everywhere, so the engine reports the
    /// relation at every point after the constraint; only the entry points of that region
    /// (the points none of whose predecessors report it) are diagnosed.
    fn report_subset_errors(&self, sink: &mut DiagnosticSink) {
        let mut by_pair: BTreeMap<(Origin, Origin), BTreeSet<Point>> = BTreeMap::new();
        for (&point, pairs) in &self.output.subset_errors {
            // Unwinding relates no origins.
            if self.facts.table.cleanup_scope(point).is_some() {
                continue;
            }
            for &pair in pairs {
                by_pair.entry(pair).or_default().insert(point);
            }
        }
        for ((longer, shorter), points) in by_pair {
            let mut locations: Vec<Location> = points
                .iter()
                .filter(|&point| {
                    !self
                        .predecessors
                        .get(point)
                        .into_iter()
                        .flatten()
                        .any(|pred| points.contains(pred))
                })
                .map(|&point| self.facts.table.location(point))
                .collect();
            if locations.is_empty() {
                // Every reporting point has a reporting predecessor (a loop): take the
                // first in body order.
                locations.extend(points.iter().map(|&p| self.facts.table.location(p)).min());
            }
            locations.sort_unstable();
            locations.dedup();
            let label = match (self.universal_place(longer), self.universal_place(shorter)) {
                (Some(longer), Some(shorter)) => format!(
                    "requires that the data `{longer}` points to outlives the data `{shorter}` points to"
                ),
                _ => "requires that one borrowed lifetime outlives another".to_owned(),
            };
            for location in locations {
                sink.emit(
                    Diagnostic::error(
                        ErrorCode::LIFETIME_TOO_SHORT,
                        "lifetime may not live long enough",
                    )
                    .with_label(self.span_at(location), &label)
                    .with_note(
                        "the reference assigned here must not outlive the data it points to; \
                         explicit lifetimes are planned for Phase 9",
                    ),
                );
            }
        }
    }

    /// The reference in the signature with this universal origin, as a place: `x` for
    /// `x: &T`, `*x` for the inner reference of `x: &mut &T`, `t.1` for `t: (i32, &T)`.
    fn universal_place(&self, origin: Origin) -> Option<String> {
        let site = self.facts.universal.iter().find(|u| u.origin == origin)?;
        let mut place = Place::local(site.param);
        for elem in &site.path {
            place = match *elem {
                SiteElem::Deref => place.deref(),
                // Inside a generic argument: the place holding the instance names it.
                SiteElem::Arg(_) => break,
                SiteElem::Field(index) => {
                    let ty = match place.ty(self.body) {
                        Ty::Tuple(elems) => elems.get(index).cloned().unwrap_or(Ty::Error),
                        _ => Ty::Error,
                    };
                    place.field(index, ty)
                }
            };
        }
        user_place(&place, self.body, self.typeck)
    }

    fn describe(&self, place: &Place) -> String {
        describe_any_place(place, self.body, self.typeck)
    }

    fn span_at(&self, location: Location) -> Span {
        location.span(self.body)
    }

    /// The span of the location a point belongs to; where unwinding drops a local, the end
    /// of its scope.
    fn point_span(&self, point: Point) -> Span {
        match self.facts.table.cleanup_scope(point) {
            Some(scope) => self.cleanup_span(scope),
            None => self.span_at(self.facts.table.location(point)),
        }
    }

    /// The span of the drop of the local `scope` protects at the end of its scope, or of
    /// the body when no path gets there.
    fn cleanup_span(&self, scope: CleanupScope) -> Span {
        let local = self.body.cleanup(scope).local;
        self.body
            .blocks
            .iter()
            .filter_map(|data| data.terminator.as_ref())
            .find(|t| matches!(&t.kind, TerminatorKind::Drop { place, .. } if *place == Place::local(local)))
            .map_or(self.body.span, |t| t.span)
    }

    /// The span of the function's `return`, if it has one.
    fn return_span(&self) -> Option<Span> {
        self.body.blocks.iter().find_map(|data| {
            data.terminator
                .as_ref()
                .filter(|t| t.kind == TerminatorKind::Return)
                .map(|t| t.span)
        })
    }
}

/// What keeps a loan alive after an error (see [`Reporter::later_use`]).
#[derive(Clone, Copy, Debug)]
enum LaterUse {
    /// A read of the local.
    Read(Local),
    /// A drop of the local, whose type's drop uses it.
    Drop(Local),
}

/// `StorageDead` carries the span of the scope it closes; point at its last character
/// (the closing brace of a block), as rustc does for "dropped here".
fn drop_span(span: Span) -> Span {
    Span::new(
        span.file,
        span.end.saturating_sub(1).max(span.start),
        span.end,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sabiko_mir::{Local, Mutability, Place, PlaceElem, Ty};

    fn field(place: Place, index: usize) -> Place {
        place.field(index, Ty::I32)
    }

    /// Location `i` has points `Start = 2i` and `Mid = 2i + 1`.
    #[test]
    fn mid_points_are_odd() {
        use facts::LocationTable;
        use regions::Point;
        assert!(!LocationTable::is_mid(Point(0)));
        assert!(LocationTable::is_mid(Point(1)));
        assert!(!LocationTable::is_mid(Point(4)));
        assert!(LocationTable::is_mid(Point(7)));
    }

    #[test]
    fn disjoint_fields_do_not_conflict() {
        let p = Place::local(Local(1));
        assert!(!facts::places_conflict(
            &field(p.clone(), 0),
            AccessKind::MutBorrow,
            &field(p, 1),
            Mutability::Mut
        ));
    }

    #[test]
    fn prefix_conflicts() {
        let p = Place::local(Local(1));
        assert!(facts::places_conflict(
            &p,
            AccessKind::Write,
            &field(p.clone(), 1),
            Mutability::Not
        ));
        assert!(facts::places_conflict(
            &field(p.clone(), 1),
            AccessKind::Read,
            &p,
            Mutability::Mut
        ));
        assert!(!facts::places_conflict(
            &field(p.clone(), 1),
            AccessKind::Read,
            &p,
            Mutability::Not
        ));
    }

    #[test]
    fn shallow_write_does_not_reach_through_deref() {
        let r = Place::local(Local(1));
        let deref = r.clone().deref();
        assert!(!facts::places_conflict(
            &r,
            AccessKind::Write,
            &deref,
            Mutability::Mut
        ));
        assert!(!facts::places_conflict(
            &r,
            AccessKind::StorageDead,
            &deref,
            Mutability::Mut
        ));
        assert!(facts::places_conflict(
            &r,
            AccessKind::Move,
            &deref,
            Mutability::Mut
        ));
        assert!(facts::places_conflict(
            &deref,
            AccessKind::Write,
            &r,
            Mutability::Not
        ));
        assert_eq!(deref.projection, [PlaceElem::Deref]);
    }

    /// A slice's length conflicts with mutable loans of the slice or of a prefix, never
    /// with a loan of an element or with a shared loan.
    #[test]
    fn slice_length_read_is_shallow() {
        let s = Place::local(Local(1));
        let slice = s.clone().deref();
        let element = slice.clone().index(Local(2));
        let conflicts = |borrowed: &Place, mutability| {
            facts::places_conflict(&slice, AccessKind::SliceLen, borrowed, mutability)
        };
        assert!(conflicts(&s, Mutability::Mut));
        assert!(conflicts(&slice, Mutability::Mut));
        assert!(!conflicts(&element, Mutability::Mut));
        assert!(!conflicts(&slice, Mutability::Not));
        assert!(facts::places_conflict(
            &slice,
            AccessKind::Read,
            &element,
            Mutability::Mut
        ));
    }
}

//! Copy forwarding: an optimisation run after borrow checking, before code generation
//! (decision 51).
//!
//! MIR building copies every operand into a fresh temporary when it is evaluated
//! (decision 36): `a + b` becomes `_3 = copy a; _4 = copy b; _2 = Add(move _3, move _4)`.
//! The copies keep the order of reads right (an operand is read before a later sibling
//! operand runs) and give the borrow checker rustc's MIR shape, so building keeps them.
//! Once the borrow checker is done they only cost IL size and locals, so this pass
//! forwards the source place into the single use of such a temporary and deletes the
//! copy, when that cannot change the value read:
//!
//! - the temporary `t` is a compiler temporary, assigned exactly once, by
//!   `t = copy p` or `t = move p` of a place of exactly its type, and mentioned exactly
//!   once more, as a whole-local operand (`copy t`/`move t`) later in the same block,
//!   in a statement or the block's terminator; it is never borrowed or projected;
//! - the local of the source `p` is never borrowed anywhere in the body (no `&p`,
//!   `&p.F`, ...; a reborrow through a reference, `&(*p).F`, does not count, nor does a
//!   fake borrow, which creates no reference), so no reference can reach its storage;
//! - no statement strictly between the copy and the use assigns to a place based on
//!   `p`'s local or ends or restarts its storage; and when `p` reads through a reference
//!   (`(*r).F`), none assigns through a reference or to a borrowed local either, which
//!   are the only writes that can reach memory behind a reference. Calls are terminators,
//!   so none can run in between; when the use is a call's argument, arguments are read
//!   before the call.
//!
//! Under those conditions nothing between the copy and the use can write the memory the
//! place reads, so reading it later gives the same value as reading the copy. Every
//! operand that outlives a call (`F(p.A, Bump(&mut p))`, the miscompile decision 36
//! fixed) or a write that may alias it keeps its temporary. A temporary assigned a copy, a
//! constant or a shared borrow and never read is deleted too (none has a side effect),
//! unless the place is an element: its bounds check may panic, so it is never forwarded nor
//! deleted. The length of an array is read off its type first (`fold_array_lens`).
//!
//! A shared reference that is only read through once, `.. copy (*t).F ..`, is forwarded
//! alike: what a comparison of two references leaves once its call is lowered
//! ([`crate::comparison_calls`]). After `t = copy r` the read becomes `copy (*r).F`, under
//! the conditions above. After `t = &p` it becomes `copy p.F`; there `p`'s local may be
//! borrowed, as the borrow checker let nothing write `p` while `t` is live, but `q` may be
//! assigned while `*q` is borrowed, so the conditions on the statements in between stay. A
//! constant is forwarded into its one use too.
//!
//! The pass removes the storage markers of the temporaries it deletes, and the
//! `nop`s it leaves.

use sabiko_resolve::PrimTy;
use sabiko_types::ty::Ty;
use sabiko_types::{ConstValue, Mutability};

use crate::{
    mono::rvalue_operands_mut, rvalue_places, BasicBlockData, Body, BorrowKind, Constant, Local,
    LocalKind, Operand, Place, PlaceElem, Rvalue, StatementKind, TerminatorKind,
};

/// Runs copy forwarding on every body.
pub fn forward_all(bodies: &mut [Body]) {
    for body in bodies {
        forward_body(body);
    }
}

/// Runs copy forwarding on one body until no candidate is left.
pub fn forward_body(body: &mut Body) {
    fold_array_lens(body);
    let mut deleted = vec![false; body.locals.len()];
    while forward_once(body, &mut deleted) {}
    if !deleted.contains(&true) {
        return;
    }
    for data in &mut body.blocks {
        data.statements.retain(|s| match s.kind {
            StatementKind::Nop => false,
            StatementKind::StorageLive(l) | StatementKind::StorageDead(l) => !deleted[l.index()],
            _ => true,
        });
    }
}

/// The length of an array is its type's: replaces `Len(p)` by the constant, so that
/// `T.len()` of a constant array does not build it once the borrow it was read through and
/// the array are deleted as unread.
fn fold_array_lens(body: &mut Body) {
    for b in 0..body.blocks.len() {
        for i in 0..body.blocks[b].statements.len() {
            let stmt = &body.blocks[b].statements[i];
            let StatementKind::Assign(_, Rvalue::Len(p)) = &stmt.kind else {
                continue;
            };
            let Ty::Array(_, n) = p.ty(body) else {
                continue;
            };
            if p.has_index() {
                continue;
            }
            let len = Operand::Constant(Constant {
                ty: Ty::Prim(PrimTy::Usize),
                value: ConstValue::Uint(u128::from(n)),
                span: stmt.span,
            });
            if let StatementKind::Assign(_, rvalue) = &mut body.blocks[b].statements[i].kind {
                *rvalue = Rvalue::Use(len);
            }
        }
    }
}

/// How the places of a body mention each local.
#[derive(Default, Clone)]
struct Mentions {
    /// Whole-local assignments (`_t = ...`, a call's destination `_t`).
    defs: usize,
    /// Whole-local operands (`copy _t`, `move _t`).
    uses: usize,
    /// Anything else: a projected place based on the local (read or written) or a
    /// borrow of it or of part of it.
    other: usize,
    /// Borrowed without a dereference in the borrowed place: its storage is reachable.
    borrowed: bool,
}

fn mentions(body: &Body) -> Vec<Mentions> {
    let mut m = vec![Mentions::default(); body.locals.len()];
    let operand = |m: &mut Vec<Mentions>, op: &Operand| {
        if let Some(p) = op.place() {
            if p.is_local() {
                m[p.local.index()].uses += 1;
            } else {
                m[p.local.index()].other += 1;
            }
        }
    };
    let write = |m: &mut Vec<Mentions>, p: &Place| {
        if p.is_local() {
            m[p.local.index()].defs += 1;
        } else {
            m[p.local.index()].other += 1;
        }
    };
    for data in &body.blocks {
        for stmt in &data.statements {
            if let StatementKind::PlaceMention(place) | StatementKind::FakeRead(_, place) =
                &stmt.kind
            {
                // A mention keeps its local (and the temporary it names) in the body.
                m[place.local.index()].other += 1;
                continue;
            }
            let StatementKind::Assign(place, rvalue) = &stmt.kind else {
                continue;
            };
            write(&mut m, place);
            for op in rvalue.operands() {
                operand(&mut m, op);
            }
            match rvalue {
                Rvalue::Use(_)
                | Rvalue::UnaryOp(..)
                | Rvalue::Cast(..)
                | Rvalue::Repeat(..)
                | Rvalue::PointerCoercion(..)
                | Rvalue::BinaryOp(..)
                | Rvalue::Aggregate(..)
                | Rvalue::Subslice(..) => {}
                Rvalue::Discriminant(p) | Rvalue::Len(p) => m[p.local.index()].other += 1,
                Rvalue::Ref(kind, p) => {
                    let entry = &mut m[p.local.index()];
                    entry.other += 1;
                    // A fake borrow creates no reference (code generation emits nothing
                    // for it), so the place stays unborrowed: a compared reference `r`
                    // is forwarded as if the comparison had not borrowed it.
                    if kind.fake().is_none() && !p.projection.contains(&PlaceElem::Deref) {
                        entry.borrowed = true;
                    }
                }
            }
        }
        match &data.terminator().kind {
            TerminatorKind::SwitchInt { discr, .. } => operand(&mut m, discr),
            TerminatorKind::Call {
                args, destination, ..
            } => {
                for a in args {
                    operand(&mut m, a);
                }
                write(&mut m, destination);
            }
            // A dropped local is never forwarded (nor is anything with drop glue below).
            TerminatorKind::Drop { place, .. } => m[place.local.index()].other += 1,
            TerminatorKind::Goto { .. }
            | TerminatorKind::FalseEdge { .. }
            | TerminatorKind::Return
            | TerminatorKind::Unreachable => {}
        }
    }
    // A value with drop glue is dropped where its cleanup scopes and drops say: forwarding
    // it would move it at another point, changing what a panic in between drops and in
    // which order (decision 55). Every such local that is ever written has a cleanup scope.
    for cleanup in &body.cleanups {
        m[cleanup.local.index()].other += 1;
        for drop in &cleanup.drops {
            for place in drop.places() {
                m[place.local.index()].other += 1;
            }
            if let Some(flag) = drop.flag {
                m[flag.index()].other += 1;
            }
        }
    }
    // The index of an element (`a[_t]`) is read wherever the place is used: never forwarded.
    body.for_each_place(|p| {
        for l in p.index_locals() {
            m[l.index()].other += 1;
        }
    });
    m
}

/// A temporary to forward or delete.
struct Candidate {
    temp: Local,
    /// What replaces the use and where the use is. `None` when the temporary is never read
    /// and its assignment is simply deleted.
    source: Option<(Source, UseSite)>,
}

/// What a use of a temporary `t` becomes.
enum Source {
    /// `t = copy p` or a constant: this operand, in place of `copy t`.
    Value(Operand),
    /// `t = &p` or, as `*r`, `t = copy r`: this place, in place of `*t`.
    Referent(Place),
}

/// Where in its block a temporary is read.
#[derive(Clone, Copy, Debug)]
enum UseSite {
    Statement(usize),
    Terminator,
}

/// Forwards every candidate that one walk over the body finds, and notes the temporaries
/// deleted, whose storage markers are left. Whether there was one.
///
/// The mentions are counted once, before the walk: counting again after each candidate made
/// the pass quadratic. A candidate moves the mention of its source to the use, so a local
/// keeps its number of mentions, if not their kind ([`candidate_at`] looks at the mention
/// itself), and is not borrowed where it was not. What the old counts hide is found by the
/// next walk.
fn forward_once(body: &mut Body, deleted: &mut [bool]) -> bool {
    let m = mentions(body);
    let mut changed = false;
    for b in 0..body.blocks.len() {
        for i in 0..body.blocks[b].statements.len() {
            if let Some(candidate) = candidate_at(body, &m, b, i) {
                deleted[candidate.temp.index()] = true;
                apply(&mut body.blocks[b], i, candidate);
                changed = true;
            }
        }
    }
    changed
}

/// The candidate that statement `i` of block `b` assigns, given the mentions `m`.
fn candidate_at(body: &Body, m: &[Mentions], b: usize, i: usize) -> Option<Candidate> {
    let data = &body.blocks[b];
    let StatementKind::Assign(dest, rvalue) = &data.statements[i].kind else {
        return None;
    };
    let temp = dest.local;
    let decl = body.local_decl(temp);
    let tm = &m[temp.index()];
    if !dest.is_local() || decl.kind != LocalKind::Temp || tm.defs != 1 {
        return None;
    }
    let place = match rvalue {
        Rvalue::Use(op) => op.place(),
        Rvalue::Ref(BorrowKind::Shared, p) => Some(p),
        _ => return None,
    };
    // An element read checks its index, which may panic: it is not deleted when its value is
    // never used (`a[i];`), nor moved past a statement that may panic too, which would change
    // which panic happens.
    if place.is_some_and(Place::has_index) {
        return None;
    }
    if tm.uses + tm.other == 0 {
        return Some(Candidate { temp, source: None });
    }
    if tm.uses + tm.other != 1 {
        return None;
    }
    let (site, mention) = first_mention(data, i, temp)?;
    let read_through = mention.projection.first() == Some(&PlaceElem::Deref);
    let source = match rvalue {
        Rvalue::Ref(_, p) if read_through => Source::Referent(p.clone()),
        Rvalue::Use(op) => {
            if place.is_some_and(|p| m[p.local.index()].borrowed || p.ty(body) != decl.ty) {
                return None;
            }
            if tm.uses == 1 && mention.is_local() {
                // An operand, not the place of a borrow, which a value cannot stand for.
                Source::Value(op.clone())
            } else if read_through && matches!(decl.ty, Ty::Ref(Mutability::Not, _)) {
                Source::Referent(place?.clone().deref())
            } else {
                return None;
            }
        }
        _ => return None,
    };
    if place.is_some_and(|p| written_between(m, data, i, site, p)) {
        return None;
    }
    let source = Some((source, site));
    Some(Candidate { temp, source })
}

/// The first mention of `temp` after statement `def` of its block, in a value a statement
/// assigns or an operand of the terminator, and the place that mentions it.
fn first_mention(data: &BasicBlockData, def: usize, temp: Local) -> Option<(UseSite, &Place)> {
    let mut stmts = data.statements.iter().enumerate().skip(def + 1);
    let in_statement = stmts.find_map(|(j, stmt)| match &stmt.kind {
        StatementKind::Assign(_, rvalue) => rvalue_places(rvalue)
            .find(|p| p.local == temp)
            .map(|p| (UseSite::Statement(j), p)),
        _ => None,
    });
    in_statement.or_else(|| {
        let mut places = data.terminator().kind.operands().iter();
        places
            .find_map(|op| op.place().filter(|p| p.local == temp))
            .map(|p| (UseSite::Terminator, p))
    })
}

/// Whether a statement between `def` and the use at `site` may write the memory `src` reads
/// or touches its storage.
fn written_between(
    m: &[Mentions],
    data: &BasicBlockData,
    def: usize,
    site: UseSite,
    src: &Place,
) -> bool {
    let through_ref = src.projection.contains(&PlaceElem::Deref);
    let end = match site {
        UseSite::Statement(j) => j,
        UseSite::Terminator => data.statements.len(),
    };
    data.statements[def + 1..end]
        .iter()
        .any(|stmt| match &stmt.kind {
            // Memory behind a reference is changed only through a reference or by a write to
            // a local some reference may point to.
            StatementKind::Assign(place, _) => {
                place.local == src.local
                    || (through_ref
                        && (place.projection.contains(&PlaceElem::Deref)
                            || m[place.local.index()].borrowed))
            }
            StatementKind::StorageLive(l) | StatementKind::StorageDead(l) => *l == src.local,
            _ => false,
        })
}

fn is_temp(op: &Operand, temp: Local) -> bool {
    op.place().is_some_and(|p| p.is_local() && p.local == temp)
}

/// Puts `referent` in place of `*temp` where `place` starts with it.
fn read_directly(place: &mut Place, temp: Local, referent: &Place) -> bool {
    if place.local != temp {
        return false;
    }
    let mut direct = referent.clone();
    direct.projection.extend(place.projection.drain(1..));
    *place = direct;
    true
}

fn replace(op: &mut Operand, temp: Local, source: &Source) -> bool {
    match (source, op) {
        (Source::Value(value), op) if is_temp(op, temp) => {
            *op = value.clone();
            true
        }
        (Source::Referent(referent), Operand::Copy(place) | Operand::Move(place)) => {
            read_directly(place, temp, referent)
        }
        _ => false,
    }
}

/// Forwards or deletes the temporary that statement `def` of the block assigns.
fn apply(data: &mut BasicBlockData, def: usize, Candidate { temp, source }: Candidate) {
    data.statements[def].kind = StatementKind::Nop;
    let Some((source, site)) = source else {
        return;
    };
    let mut replaced = false;
    let mut forward = |op: &mut Operand| replaced |= replace(op, temp, &source);
    match site {
        UseSite::Statement(j) => match (&mut data.statements[j].kind, &source) {
            (
                StatementKind::Assign(
                    _,
                    Rvalue::Ref(_, p) | Rvalue::Discriminant(p) | Rvalue::Len(p),
                ),
                Source::Referent(referent),
            ) => replaced = read_directly(p, temp, referent),
            (StatementKind::Assign(_, rvalue), _) => rvalue_operands_mut(rvalue, forward),
            _ => {}
        },
        UseSite::Terminator => match &mut data.terminator.as_mut().expect("terminator").kind {
            TerminatorKind::SwitchInt { discr, .. } => forward(discr),
            TerminatorKind::Call { args, .. } => args.iter_mut().for_each(forward),
            _ => {}
        },
    }
    assert!(replaced, "copy forwarding lost the use of _{}", temp.0);
}

#[cfg(test)]
mod tests {
    //! Hand-built bodies: one test per condition of the pass, each with the smallest body
    //! where breaking that condition would change what the program computes.

    use sabiko_resolve::DefId;
    use sabiko_span::Span;

    use super::forward_body;
    use crate::{
        BasicBlock, BasicBlockData, BinOp, Body, BorrowKind, CleanupData, CleanupDrop, ConstValue,
        Constant, Local, LocalDecl, LocalKind, Mutability, Operand, Place, Rvalue, Statement,
        StatementKind, Terminator, TerminatorKind, Ty,
    };

    fn decl(kind: LocalKind, ty: Ty) -> LocalDecl {
        LocalDecl {
            ty,
            mutability: Mutability::Mut,
            kind,
            name: None,
            span: Span::dummy(),
            source: None,
            match_span: None,
        }
    }

    /// `_0: i32`, `_1: i32` (argument), then the given locals.
    fn body(locals: &[(LocalKind, Ty)], blocks: Vec<BasicBlockData>) -> Body {
        let mut all = vec![
            decl(LocalKind::Return, Ty::I32),
            decl(LocalKind::Arg, Ty::I32),
        ];
        all.extend(locals.iter().map(|(k, t)| decl(*k, t.clone())));
        Body {
            def: DefId(0),
            name: "F".to_owned(),
            instance: Vec::new(),
            instantiated_at: None,
            locals: all,
            arg_count: 1,
            blocks,
            cleanups: Vec::new(),
            ascribed: sabiko_span::fx::HashMap::default(),
            unwinding: sabiko_span::fx::HashSet::default(),
            span: Span::dummy(),
        }
    }

    fn stmt(kind: StatementKind) -> Statement {
        Statement {
            kind,
            span: Span::dummy(),
        }
    }

    fn assign(local: u32, rvalue: Rvalue) -> Statement {
        stmt(StatementKind::Assign(Place::local(Local(local)), rvalue))
    }

    fn copy(local: u32) -> Operand {
        Operand::Copy(Place::local(Local(local)))
    }

    fn one() -> Operand {
        Operand::Constant(Constant {
            ty: Ty::I32,
            value: ConstValue::Int(1),
            span: Span::dummy(),
        })
    }

    fn block(statements: Vec<Statement>, kind: TerminatorKind) -> BasicBlockData {
        BasicBlockData {
            statements,
            terminator: Some(Terminator {
                kind,
                span: Span::dummy(),
            }),
            cleanup: None,
        }
    }

    fn ret(statements: Vec<Statement>) -> BasicBlockData {
        block(statements, TerminatorKind::Return)
    }

    fn add(l: Operand, r: Operand) -> Rvalue {
        Rvalue::BinaryOp(BinOp::Add, l, r)
    }

    const TEMP: (LocalKind, Ty) = (LocalKind::Temp, Ty::I32);
    const USER: (LocalKind, Ty) = (LocalKind::User, Ty::I32);

    /// Runs the pass and returns the statements of `bb0`.
    fn forwarded(mut b: Body) -> Vec<StatementKind> {
        forward_body(&mut b);
        b.blocks[0]
            .statements
            .iter()
            .map(|s| s.kind.clone())
            .collect()
    }

    fn kept(out: &[StatementKind], local: u32, rvalue: Rvalue) -> bool {
        out.contains(&StatementKind::Assign(Place::local(Local(local)), rvalue))
    }

    #[test]
    fn forwards_a_copy_into_its_single_use() {
        // _2 = copy _1; _0 = Add(copy _2, 1)  =>  _0 = Add(copy _1, 1), markers gone.
        let b = body(
            &[TEMP],
            vec![ret(vec![
                stmt(StatementKind::StorageLive(Local(2))),
                assign(2, Rvalue::Use(copy(1))),
                assign(0, add(copy(2), one())),
                stmt(StatementKind::StorageDead(Local(2))),
            ])],
        );
        assert_eq!(
            forwarded(b),
            vec![StatementKind::Assign(
                Place::local(Local::RETURN),
                add(copy(1), one())
            )]
        );
    }

    #[test]
    fn forwards_chains_and_into_terminators() {
        // _2 = copy _1; _3 = copy _2; switchInt(copy _3)  =>  switchInt(copy _1)
        let mut b = body(
            &[TEMP, TEMP],
            vec![
                block(
                    vec![
                        assign(2, Rvalue::Use(copy(1))),
                        assign(3, Rvalue::Use(copy(2))),
                    ],
                    TerminatorKind::SwitchInt {
                        discr: copy(3),
                        targets: vec![(0, BasicBlock(1))],
                        otherwise: BasicBlock(1),
                    },
                ),
                ret(vec![]),
            ],
        );
        forward_body(&mut b);
        assert!(b.blocks[0].statements.is_empty());
        let TerminatorKind::SwitchInt { discr, .. } = &b.blocks[0].terminator().kind else {
            panic!("the terminator changed")
        };
        assert_eq!(*discr, copy(1));
    }

    #[test]
    fn a_write_to_the_source_in_the_using_statement_is_fine() {
        // _3 = copy _2 (a user local); _2 = Add(copy _3, 1): the rvalue reads _2 before
        // the store, so `_2 = Add(copy _2, 1)` computes the same.
        let b = body(
            &[USER, TEMP],
            vec![ret(vec![
                assign(2, Rvalue::Use(copy(1))),
                assign(3, Rvalue::Use(copy(2))),
                assign(2, add(copy(3), one())),
                assign(0, Rvalue::Use(copy(2))),
            ])],
        );
        let out = forwarded(b);
        assert!(kept(&out, 2, add(copy(2), one())), "{out:?}");
        assert!(!kept(&out, 3, Rvalue::Use(copy(2))), "{out:?}");
    }

    /// `_2` is a user local `= copy _1`; `_3 = copy _2`, then `between`, then
    /// `_0 = Add(copy _3, copy _2)`. Returns whether `_3`'s copy survived.
    fn copy_kept_with(between: Vec<Statement>, extra: Vec<(LocalKind, Ty)>) -> bool {
        let mut locals = vec![USER, TEMP];
        locals.extend(extra);
        let mut stmts = vec![
            assign(2, Rvalue::Use(copy(1))),
            assign(3, Rvalue::Use(copy(2))),
        ];
        stmts.extend(between);
        stmts.push(assign(0, add(copy(3), copy(2))));
        kept(
            &forwarded(body(&locals, vec![ret(stmts)])),
            3,
            Rvalue::Use(copy(2)),
        )
    }

    #[test]
    fn keeps_the_copy_when_the_source_is_written_before_the_use() {
        assert!(copy_kept_with(vec![assign(2, Rvalue::Use(one()))], vec![]));
        // A write to another local does not matter.
        assert!(!copy_kept_with(
            vec![assign(4, Rvalue::Use(one()))],
            vec![USER]
        ));
    }

    #[test]
    fn keeps_the_copy_when_the_source_storage_ends_or_restarts() {
        assert!(copy_kept_with(
            vec![stmt(StatementKind::StorageDead(Local(2)))],
            vec![]
        ));
        assert!(copy_kept_with(
            vec![stmt(StatementKind::StorageLive(Local(2)))],
            vec![]
        ));
    }

    #[test]
    fn keeps_the_copy_when_the_source_is_borrowed_anywhere() {
        // A borrow, even after the use, means a reference may write the source.
        let r = Ty::Ref(Mutability::Mut, Box::new(Ty::I32));
        let b = body(
            &[USER, TEMP, (LocalKind::User, r)],
            vec![ret(vec![
                assign(2, Rvalue::Use(copy(1))),
                assign(3, Rvalue::Use(copy(2))),
                assign(0, add(copy(3), one())),
                assign(
                    4,
                    Rvalue::Ref(Mutability::Mut.into(), Place::local(Local(2))),
                ),
            ])],
        );
        let out = forwarded(b);
        assert!(kept(&out, 3, Rvalue::Use(copy(2))), "{out:?}");
    }

    /// `_1: &mut i32`; `_2 = copy (*_1)`, then `between`, then `_0 = Add(copy _2, 1)`.
    /// Returns whether `_2`'s copy survived.
    fn deref_copy_kept_with(between: Vec<Statement>, extra: Vec<(LocalKind, Ty)>) -> bool {
        let mut locals = vec![TEMP];
        locals.extend(extra);
        let deref = Operand::Copy(Place::local(Local(1)).deref());
        let mut stmts = vec![assign(2, Rvalue::Use(deref.clone()))];
        stmts.extend(between);
        stmts.push(assign(0, add(copy(2), one())));
        let mut b = body(&locals, vec![ret(stmts)]);
        b.locals[1].ty = Ty::Ref(Mutability::Mut, Box::new(Ty::I32));
        kept(&forwarded(b), 2, Rvalue::Use(deref))
    }

    #[test]
    fn forwards_reads_through_a_reference_only_past_writes_that_cannot_reach_it() {
        let r = Ty::Ref(Mutability::Mut, Box::new(Ty::I32));
        // Nothing in between, or a write to a local no reference can reach: forwarded.
        assert!(!deref_copy_kept_with(vec![], vec![]));
        assert!(!deref_copy_kept_with(
            vec![assign(3, Rvalue::Use(one()))],
            vec![USER]
        ));
        // A write through a reference may write the referent.
        let through = stmt(StatementKind::Assign(
            Place::local(Local(3)).deref(),
            Rvalue::Use(one()),
        ));
        assert!(deref_copy_kept_with(
            vec![through],
            vec![(LocalKind::User, r.clone())]
        ));
        // A write to a borrowed local may write the referent: `_1` may point to `_3`.
        assert!(deref_copy_kept_with(
            vec![
                assign(
                    4,
                    Rvalue::Ref(Mutability::Mut.into(), Place::local(Local(3)))
                ),
                assign(3, Rvalue::Use(one())),
            ],
            vec![USER, (LocalKind::User, r)]
        ));
        // Reassigning the reference itself changes what the place reads.
        assert!(deref_copy_kept_with(
            vec![assign(1, Rvalue::Use(copy(1)))],
            vec![]
        ));
    }

    #[test]
    fn keeps_copies_used_in_another_block_or_twice() {
        let b = body(
            &[TEMP],
            vec![
                block(
                    vec![assign(2, Rvalue::Use(copy(1)))],
                    TerminatorKind::Goto {
                        target: BasicBlock(1),
                    },
                ),
                ret(vec![assign(0, add(copy(2), one()))]),
            ],
        );
        assert_eq!(forwarded(b).len(), 1);
        let b = body(
            &[TEMP],
            vec![ret(vec![
                assign(2, Rvalue::Use(copy(1))),
                assign(0, add(copy(2), copy(2))),
            ])],
        );
        assert_eq!(forwarded(b).len(), 2);
    }

    #[test]
    fn keeps_user_locals_borrowed_temps_and_retyped_copies() {
        // A user local is not a temporary.
        let b = body(
            &[USER],
            vec![ret(vec![
                assign(2, Rvalue::Use(copy(1))),
                assign(0, add(copy(2), one())),
            ])],
        );
        assert_eq!(forwarded(b).len(), 2);
        // A copy into a temporary of another type keeps its temporary.
        let b = body(
            &[(LocalKind::Temp, Ty::Prim(sabiko_resolve::PrimTy::I64))],
            vec![ret(vec![
                assign(2, Rvalue::Use(copy(1))),
                assign(0, add(copy(2), one())),
            ])],
        );
        assert_eq!(forwarded(b).len(), 2);
        // A temporary that is borrowed keeps its copy, read besides or not.
        for used in [add(copy(2), one()), add(copy(1), one())] {
            let b = body(
                &[TEMP, USER_REF()],
                vec![ret(vec![
                    assign(2, Rvalue::Use(copy(1))),
                    assign(3, borrow(local(2))),
                    assign(0, used),
                ])],
            );
            assert_eq!(forwarded(b).len(), 3);
        }
    }

    #[test]
    fn deletes_copies_nothing_reads() {
        let b = body(
            &[TEMP],
            vec![ret(vec![
                assign(2, Rvalue::Use(copy(1))),
                assign(0, Rvalue::Use(one())),
            ])],
        );
        assert_eq!(
            forwarded(b),
            vec![StatementKind::Assign(
                Place::local(Local::RETURN),
                Rvalue::Use(one())
            )]
        );
    }

    #[test]
    fn keeps_temporaries_assigned_twice() {
        // _2 = copy _1; _2 = 1; _0 = Add(copy _2, 1): the use reads the second value.
        let b = body(
            &[TEMP],
            vec![ret(vec![
                assign(2, Rvalue::Use(copy(1))),
                assign(2, Rvalue::Use(one())),
                assign(0, add(copy(2), one())),
            ])],
        );
        let out = forwarded(b);
        assert_eq!(out.len(), 3, "{out:?}");
        assert!(kept(&out, 0, add(copy(2), one())), "{out:?}");
    }

    fn i32_ref() -> Ty {
        Ty::shared_ref(Ty::I32)
    }

    fn borrow(place: Place) -> Rvalue {
        Rvalue::Ref(BorrowKind::Shared, place)
    }

    fn read(place: Place) -> Rvalue {
        Rvalue::Use(Operand::Copy(place))
    }

    fn local(l: u32) -> Place {
        Place::local(Local(l))
    }

    const USER_REF: fn() -> (LocalKind, Ty) = || (LocalKind::User, i32_ref());

    /// The statements left of `_2 = <held>; <between>; _0 = <used>`, where `_2` is a
    /// temporary `&i32` and `extra` are the locals from `_3` on.
    fn reference(
        held: Rvalue,
        between: Vec<Statement>,
        used: Rvalue,
        extra: Vec<(LocalKind, Ty)>,
    ) -> Vec<StatementKind> {
        let mut locals = vec![(LocalKind::Temp, i32_ref())];
        locals.extend(extra);
        let mut stmts = vec![assign(2, held)];
        stmts.extend(between);
        stmts.push(assign(0, used));
        forwarded(body(&locals, vec![ret(stmts)]))
    }

    /// Whether `_2` is still assigned after [`reference`].
    fn reference_kept(
        held: Rvalue,
        between: Vec<Statement>,
        used: Rvalue,
        extra: Vec<(LocalKind, Ty)>,
    ) -> bool {
        let out = reference(held.clone(), between, used, extra);
        kept(&out, 2, held)
    }

    #[test]
    fn reads_the_referent_of_a_borrow_directly() {
        // _2 = &_1; _0 = copy (*_2)  =>  _0 = copy _1
        let out = reference(borrow(local(1)), vec![], read(local(2).deref()), vec![]);
        assert_eq!(out, vec![StatementKind::Assign(local(0), read(local(1)))]);
    }

    #[test]
    fn reads_through_the_reference_a_temporary_copies() {
        // _2 = copy _3; _0 = copy (*_2)  =>  _0 = copy (*_3)
        let through = || read(local(2).deref());
        let out = reference(read(local(3)), vec![], through(), vec![USER_REF()]);
        assert_eq!(
            out,
            vec![StatementKind::Assign(local(0), read(local(3).deref()))]
        );
        // Not when `_3` points elsewhere by then, by an assignment or through a borrow.
        let refs = || vec![USER_REF(), USER_REF()];
        let reassign = vec![assign(3, read(local(4)))];
        assert!(reference_kept(read(local(3)), reassign, through(), refs()));
        let unique = Rvalue::Ref(BorrowKind::Mut { two_phase: false }, local(3));
        let pointer = (LocalKind::User, Ty::mut_ref(i32_ref()));
        let extra = vec![USER_REF(), pointer];
        assert!(reference_kept(
            read(local(3)),
            vec![assign(4, unique)],
            through(),
            extra
        ));
    }

    #[test]
    fn keeps_a_borrow_whose_source_is_written_before_the_read() {
        // `*_3` is borrowed and `_3` then points elsewhere, which borrow checking allows:
        // _2 = &(*_3); _3 = copy _4; _0 = copy (*_2)
        let refs = || vec![USER_REF(), USER_REF()];
        let held = || borrow(local(3).deref());
        let through = || read(local(2).deref());
        let reassign = vec![assign(3, read(local(4)))];
        assert!(reference_kept(held(), reassign, through(), refs()));
        assert!(!reference_kept(held(), vec![], through(), refs()));
    }

    #[test]
    fn keeps_a_borrow_of_an_element_and_one_used_as_a_reference_or_twice() {
        // `_2 = &_3[_1]` checks the index where it is, read later or not.
        let array = || vec![(LocalKind::User, Ty::Array(Box::new(Ty::I32), 4))];
        let element = || borrow(local(3).index(Local(1)));
        let through = || read(local(2).deref());
        assert!(reference_kept(element(), vec![], through(), array()));
        assert!(reference_kept(element(), vec![], read(local(1)), array()));
        // `_0 = &_2` borrows the reference itself.
        let itself = borrow(local(2));
        assert!(reference_kept(borrow(local(1)), vec![], itself, vec![]));
        let referent = || Operand::Copy(local(2).deref());
        let twice = add(referent(), referent());
        assert!(reference_kept(borrow(local(1)), vec![], twice, vec![]));
    }

    #[test]
    fn keeps_a_mutable_borrow_and_a_borrow_read_in_another_block() {
        let unique = Rvalue::Ref(BorrowKind::Mut { two_phase: false }, local(1));
        let through = || read(local(2).deref());
        assert!(reference_kept(unique, vec![], through(), vec![]));
        let goto = TerminatorKind::Goto {
            target: BasicBlock(1),
        };
        let b = body(
            &[(LocalKind::Temp, i32_ref())],
            vec![
                block(vec![assign(2, borrow(local(1)))], goto),
                ret(vec![assign(0, through())]),
            ],
        );
        assert!(kept(&forwarded(b), 2, borrow(local(1))));
    }

    #[test]
    fn forwards_a_constant_into_its_single_use_only() {
        let left = |used| {
            let stmts = vec![assign(2, Rvalue::Use(one())), assign(0, used)];
            forwarded(body(&[TEMP], vec![ret(stmts)]))
        };
        let out = left(add(copy(1), copy(2)));
        assert_eq!(
            out,
            vec![StatementKind::Assign(local(0), add(copy(1), one()))]
        );
        assert!(kept(&left(add(copy(2), copy(2))), 2, Rvalue::Use(one())));
    }

    #[test]
    fn deletes_unread_borrows_and_constants_but_not_a_drop_flag() {
        let unread = borrow(local(1));
        assert!(!reference_kept(unread, vec![], read(local(1)), vec![]));
        let flag = || {
            let stmts = vec![assign(2, Rvalue::Use(one())), assign(0, read(local(1)))];
            body(&[TEMP], vec![ret(stmts)])
        };
        assert!(!kept(&forwarded(flag()), 2, Rvalue::Use(one())));
        let mut read_by_a_handler = flag();
        read_by_a_handler.cleanups.push(CleanupData {
            parent: None,
            local: Local(1),
            drops: vec![CleanupDrop {
                place: local(1),
                flag: Some(Local(2)),
                variants: vec![],
            }],
        });
        assert!(kept(&forwarded(read_by_a_handler), 2, Rvalue::Use(one())));
    }

    #[test]
    fn the_length_of_an_array_is_a_constant_and_its_borrow_goes() {
        // _2 = &_3; _0 = Len(*_2)  =>  _0 = const 4
        let array = Ty::Array(Box::new(Ty::I32), 4);
        let b = body(
            &[
                (LocalKind::Temp, Ty::shared_ref(array.clone())),
                (LocalKind::User, array),
            ],
            vec![ret(vec![
                assign(2, borrow(local(3))),
                assign(0, Rvalue::Len(local(2).deref())),
            ])],
        );
        let out = forwarded(b);
        let [StatementKind::Assign(_, Rvalue::Use(Operand::Constant(c)))] = &out[..] else {
            panic!("{out:?}")
        };
        assert_eq!(c.value, ConstValue::Uint(4));
    }
}

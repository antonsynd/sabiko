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
//! fixed) or a write that may alias it keeps its temporary. A temporary assigned a copy
//! and never read is deleted too (reads have no side effects), unless the copy reads an
//! element: its bounds check may panic, so a copy of an element is never forwarded nor
//! deleted. The length of an array is read off its type first (`fold_array_lens`).
//!
//! A borrow whose reference is only read through once, `t = &p; .. copy (*t).F ..`, is
//! forwarded alike, as `copy p.F`: what a comparison of two references leaves once its call
//! is lowered ([`crate::comparison_calls`]). Here `p`'s local may be borrowed, as the borrow
//! checker let nothing write `p` while `t` is live; but `q` may be assigned while `*q` is
//! borrowed, so the conditions on the statements in between stay. A constant is forwarded
//! into its one use too.
//!
//! The pass removes the storage markers of the temporaries it deletes, and the
//! `nop`s it leaves.

use sabiko_resolve::PrimTy;
use sabiko_types::ty::Ty;
use sabiko_types::ConstValue;

use crate::{
    rvalue_places, BasicBlockData, Body, BorrowKind, Constant, Local, LocalKind, Operand, Place,
    PlaceElem, Rvalue, StatementKind, TerminatorKind,
};

/// Runs copy forwarding on every body.
pub fn forward_all(bodies: &mut [Body]) {
    for body in bodies {
        forward_body(body);
    }
}

/// Runs copy forwarding on one body until no candidate is left.
pub fn forward_body(body: &mut Body) {
    let mut changed = fold_array_lens(body);
    while forward_once(body) {
        changed = true;
    }
    if changed {
        for data in &mut body.blocks {
            data.statements
                .retain(|s| !matches!(s.kind, StatementKind::Nop));
        }
    }
}

/// The length of an array is its type's: replaces `_t = &p; _d = Len(*_t)` by the constant,
/// so that `T.len()` of a constant array does not build it. Whether it did.
fn fold_array_lens(body: &mut Body) -> bool {
    let is_array_len = |kind: &StatementKind| match kind {
        StatementKind::Assign(_, Rvalue::Len(p)) => matches!(p.ty(body), Ty::Array(..)),
        _ => false,
    };
    let mut stmts = body.blocks.iter().flat_map(|data| &data.statements);
    if !stmts.any(|s| is_array_len(&s.kind)) {
        return false;
    }
    let m = mentions(body);
    // The borrows only a length is read through, of a place that is reached without a
    // check of an index.
    let mut borrows = Vec::new();
    for data in &body.blocks {
        for stmt in &data.statements {
            if let StatementKind::Assign(dest, Rvalue::Ref(BorrowKind::Shared, p)) = &stmt.kind {
                let t = &m[dest.local.index()];
                let once = (t.defs, t.uses, t.other) == (1, 0, 1);
                if dest.is_local()
                    && once
                    && !p.has_index()
                    && body.local_decl(dest.local).kind == LocalKind::Temp
                {
                    borrows.push(dest.local);
                }
            }
        }
    }
    let mut folded = Vec::new();
    for b in 0..body.blocks.len() {
        for i in 0..body.blocks[b].statements.len() {
            let stmt = &body.blocks[b].statements[i];
            let StatementKind::Assign(_, Rvalue::Len(p)) = &stmt.kind else {
                continue;
            };
            let Ty::Array(_, n) = p.ty(body) else {
                continue;
            };
            if p.projection != [PlaceElem::Deref] || !borrows.contains(&p.local) {
                continue;
            }
            folded.push(p.local);
            let len = Operand::Constant(Constant {
                ty: Ty::Prim(PrimTy::Usize),
                value: ConstValue::Uint(u128::from(n)),
                span: stmt.span,
            });
            let stmt = &mut body.blocks[b].statements[i];
            if let StatementKind::Assign(_, rvalue) = &mut stmt.kind {
                *rvalue = Rvalue::Use(len);
            }
        }
    }
    // The borrows are gone, and so are the constants only they were of.
    let mut unread = Vec::new();
    for data in &mut body.blocks {
        for stmt in &mut data.statements {
            match &stmt.kind {
                StatementKind::Assign(dest, Rvalue::Ref(_, p)) if folded.contains(&dest.local) => {
                    if m[p.local.index()].other == 1 && m[p.local.index()].uses == 0 {
                        unread.push(p.local);
                    }
                    stmt.kind = StatementKind::Nop;
                }
                StatementKind::StorageLive(l) | StatementKind::StorageDead(l)
                    if folded.contains(l) =>
                {
                    stmt.kind = StatementKind::Nop;
                }
                _ => {}
            }
        }
    }
    for data in &mut body.blocks {
        for stmt in &mut data.statements {
            if let StatementKind::Assign(dest, Rvalue::Use(Operand::Constant(_))) = &stmt.kind {
                let local = dest.local;
                if dest.is_local()
                    && unread.contains(&local)
                    && body.locals[local.index()].kind == LocalKind::Temp
                {
                    stmt.kind = StatementKind::Nop;
                }
            }
        }
    }
    !folded.is_empty()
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

/// Where a candidate's copy and use are.
struct Candidate {
    block: usize,
    /// Index of the statement `t = copy p`.
    def: usize,
    temp: Local,
    /// What replaces the use and where the use is. `None` when `t` is never read and the
    /// copy is simply deleted.
    source: Option<(Source, UseSite)>,
}

/// What a use of a temporary `t` becomes.
enum Source {
    /// `t = copy p`: this operand, in place of `copy t`.
    Value(Operand),
    /// `t = &p`: this place, in place of `*t`.
    Referent(Place),
}

/// Where in its block a temporary is read.
#[derive(Clone, Copy, Debug)]
enum UseSite {
    Statement(usize),
    Terminator,
}

/// Forwards every candidate that one walk over the body finds. Whether there was one.
///
/// The mentions are counted once, before the walk: counting again after each candidate made
/// the pass quadratic. A candidate moves the mention of its source to the use, which leaves
/// the counts as they are, except that a borrowed local may become one that is only read. So
/// they never claim less than there is, and what they hide is found by the next walk.
fn forward_once(body: &mut Body) -> bool {
    let m = mentions(body);
    let mut deleted = vec![false; body.locals.len()];
    for b in 0..body.blocks.len() {
        for i in 0..body.blocks[b].statements.len() {
            if let Some(candidate) = candidate_at(body, &m, b, i) {
                apply(body, &candidate);
                deleted[candidate.temp.index()] = true;
            }
        }
    }
    if !deleted.contains(&true) {
        return false;
    }
    // The temporaries are gone; so are their storage markers, wherever they are.
    for data in &mut body.blocks {
        for stmt in &mut data.statements {
            if let StatementKind::StorageLive(l) | StatementKind::StorageDead(l) = stmt.kind {
                if deleted[l.index()] {
                    stmt.kind = StatementKind::Nop;
                }
            }
        }
    }
    true
}

/// The candidate whose copy is statement `i` of block `b`, given the mentions `m`.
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
    let candidate = |source| {
        Some(Candidate {
            block: b,
            def: i,
            temp,
            source,
        })
    };
    let source = match rvalue {
        Rvalue::Use(source) if tm.other == 0 => source,
        // An index is checked where the element is borrowed.
        Rvalue::Ref(BorrowKind::Shared, p)
            if (tm.uses, tm.other) == (0, 1) && !p.has_index() && p.local != temp =>
        {
            let site = find_use(body, m, b, i, temp, p)?;
            if !reads_through(data, site, temp) {
                return None;
            }
            return candidate(Some((Source::Referent(p.clone()), site)));
        }
        _ => return None,
    };
    let Some(src) = source.place() else {
        if tm.uses != 1 {
            return None;
        }
        let site = first_mention(data, i, temp)?;
        return candidate(Some((Source::Value(source.clone()), site)));
    };
    // An element read checks its index, which may panic: it is not deleted when its value is
    // never used (`a[i];`), nor moved past a statement that may panic too, which would change
    // which panic happens.
    if src.local == temp || src.has_index() {
        return None;
    }
    if tm.uses == 0 {
        return candidate(None);
    }
    if tm.uses != 1 || m[src.local.index()].borrowed || src.ty(body) != decl.ty {
        return None;
    }
    let site = find_use(body, m, b, i, temp, src)?;
    candidate(Some((Source::Value(source.clone()), site)))
}

/// The use of `temp` after statement `def` of block `b`, if it is in that block and no
/// statement in between may write the memory `src` reads or touches its storage.
fn find_use(
    body: &Body,
    m: &[Mentions],
    b: usize,
    def: usize,
    temp: Local,
    src: &Place,
) -> Option<UseSite> {
    let through_ref = src.projection.contains(&PlaceElem::Deref);
    let data = &body.blocks[b];
    for (j, stmt) in data.statements.iter().enumerate().skip(def + 1) {
        if statement_mentions(&stmt.kind, temp) {
            return Some(UseSite::Statement(j));
        }
        match &stmt.kind {
            StatementKind::Assign(place, _) => {
                if place.local == src.local {
                    return None;
                }
                // Memory behind a reference is changed only through a reference or by a
                // write to a local some reference may point to.
                if through_ref
                    && (place.projection.contains(&PlaceElem::Deref)
                        || m[place.local.index()].borrowed)
                {
                    return None;
                }
            }
            StatementKind::StorageLive(l) | StatementKind::StorageDead(l) if *l == src.local => {
                return None;
            }
            _ => {}
        }
    }
    terminator_mentions(&data.terminator().kind, temp).then_some(UseSite::Terminator)
}

/// The first mention of `temp` after statement `def` of its block.
fn first_mention(data: &BasicBlockData, def: usize, temp: Local) -> Option<UseSite> {
    let mut stmts = data.statements.iter().enumerate().skip(def + 1);
    stmts
        .find(|(_, stmt)| statement_mentions(&stmt.kind, temp))
        .map(|(j, _)| UseSite::Statement(j))
        .or_else(|| {
            terminator_mentions(&data.terminator().kind, temp).then_some(UseSite::Terminator)
        })
}

fn is_temp(op: &Operand, temp: Local) -> bool {
    op.place().is_some_and(|p| p.is_local() && p.local == temp)
}

/// Whether the value a statement assigns reads or borrows `temp` or what it points to.
fn statement_mentions(kind: &StatementKind, temp: Local) -> bool {
    matches!(kind, StatementKind::Assign(_, rvalue)
        if rvalue_places(rvalue).any(|p| p.local == temp))
}

/// As [`statement_mentions`], for the operands of a terminator, read before it writes.
fn terminator_mentions(kind: &TerminatorKind, temp: Local) -> bool {
    terminator_operands(kind)
        .iter()
        .any(|op| op.place().is_some_and(|p| p.local == temp))
}

fn terminator_operands(kind: &TerminatorKind) -> &[Operand] {
    match kind {
        TerminatorKind::SwitchInt { discr, .. } => std::slice::from_ref(discr),
        TerminatorKind::Call { args, .. } => args,
        TerminatorKind::Goto { .. }
        | TerminatorKind::FalseEdge { .. }
        | TerminatorKind::Drop { .. }
        | TerminatorKind::Return
        | TerminatorKind::Unreachable => &[],
    }
}

/// Whether the mention of the reference `temp` at `site` is of what it points to.
fn reads_through(data: &BasicBlockData, site: UseSite, temp: Local) -> bool {
    let through = |p: &Place| p.local == temp && p.projection.first() == Some(&PlaceElem::Deref);
    match site {
        UseSite::Statement(j) => matches!(&data.statements[j].kind,
            StatementKind::Assign(_, rvalue) if rvalue_places(rvalue).any(through)),
        UseSite::Terminator => terminator_operands(&data.terminator().kind)
            .iter()
            .any(|op| op.place().is_some_and(through)),
    }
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

fn apply(body: &mut Body, c: &Candidate) {
    let data = &mut body.blocks[c.block];
    if let Some((source, site)) = &c.source {
        let replaced = match *site {
            UseSite::Statement(j) => match &mut data.statements[j].kind {
                StatementKind::Assign(_, rvalue) => match rvalue {
                    Rvalue::Use(op)
                    | Rvalue::UnaryOp(_, op)
                    | Rvalue::Cast(op, _)
                    | Rvalue::Repeat(op, _)
                    | Rvalue::PointerCoercion(op, _) => replace(op, c.temp, source),
                    Rvalue::BinaryOp(_, l, r) => {
                        replace(l, c.temp, source) || replace(r, c.temp, source)
                    }
                    Rvalue::Aggregate(_, ops) => ops.iter_mut().any(|o| replace(o, c.temp, source)),
                    Rvalue::Subslice(base, bounds) => {
                        replace(base, c.temp, source)
                            || bounds.operands_mut().any(|o| replace(o, c.temp, source))
                    }
                    Rvalue::Ref(_, p) | Rvalue::Discriminant(p) | Rvalue::Len(p) => match source {
                        Source::Referent(referent) => read_directly(p, c.temp, referent),
                        Source::Value(_) => false,
                    },
                },
                _ => false,
            },
            UseSite::Terminator => match &mut data.terminator.as_mut().expect("terminator").kind {
                TerminatorKind::SwitchInt { discr, .. } => replace(discr, c.temp, source),
                TerminatorKind::Call { args, .. } => {
                    args.iter_mut().any(|a| replace(a, c.temp, source))
                }
                _ => false,
            },
        };
        assert!(replaced, "copy forwarding lost the use of _{}", c.temp.0);
    }
    data.statements[c.def].kind = StatementKind::Nop;
}

#[cfg(test)]
mod tests {
    //! Hand-built bodies: one test per condition of the pass, each with the smallest body
    //! where breaking that condition would change what the program computes.

    use sabiko_resolve::DefId;
    use sabiko_span::Span;

    use super::forward_body;
    use crate::{
        BasicBlock, BasicBlockData, BinOp, Body, BorrowKind, ConstValue, Constant, Local,
        LocalDecl, LocalKind, Mutability, Operand, Place, Rvalue, Statement, StatementKind,
        Terminator, TerminatorKind, Ty,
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
        // A temporary that is also borrowed keeps its copy.
        let r = Ty::Ref(Mutability::Not, Box::new(Ty::I32));
        let b = body(
            &[TEMP, (LocalKind::Temp, r)],
            vec![ret(vec![
                assign(2, Rvalue::Use(copy(1))),
                assign(
                    3,
                    Rvalue::Ref(Mutability::Not.into(), Place::local(Local(2))),
                ),
                assign(0, add(copy(2), one())),
            ])],
        );
        assert_eq!(forwarded(b).len(), 3);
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

    /// `_2 = &_1; <between>; _0 = <use>`, with `extra` locals from `_3` on. Returns whether
    /// the borrow survived, and the statements.
    fn borrow_kept_with(
        source: Place,
        between: Vec<Statement>,
        used: Rvalue,
        extra: &[(LocalKind, Ty)],
    ) -> (bool, Vec<StatementKind>) {
        let mut locals = vec![(LocalKind::Temp, i32_ref())];
        locals.extend_from_slice(extra);
        let mut stmts = vec![assign(2, borrow(source.clone()))];
        stmts.extend(between);
        stmts.push(assign(0, used));
        let out = forwarded(body(&locals, vec![ret(stmts)]));
        (kept(&out, 2, borrow(source)), out)
    }

    #[test]
    fn reads_the_referent_of_a_borrow_directly() {
        // _2 = &_1; _0 = copy (*_2)  =>  _0 = copy _1
        let referent = Place::local(Local(2)).deref();
        let (kept_, out) = borrow_kept_with(Place::local(Local(1)), vec![], read(referent), &[]);
        assert!(!kept_, "{out:?}");
        assert!(kept(&out, 0, Rvalue::Use(copy(1))), "{out:?}");
    }

    #[test]
    fn keeps_a_borrow_whose_source_is_written_before_the_read() {
        // `*_3` is borrowed and `_3` then points elsewhere, which borrow checking allows:
        // _2 = &(*_3); _3 = copy _4; _0 = copy (*_2)
        let referent = || Place::local(Local(2)).deref();
        let refs = [(LocalKind::User, i32_ref()), (LocalKind::User, i32_ref())];
        let through = Place::local(Local(3)).deref();
        let reassign = vec![assign(3, Rvalue::Use(copy(4)))];
        let (kept_, out) = borrow_kept_with(through.clone(), reassign, read(referent()), &refs);
        assert!(kept_, "{out:?}");
        // The same without the assignment.
        let (kept_, out) = borrow_kept_with(through, vec![], read(referent()), &refs);
        assert!(!kept_, "{out:?}");
    }

    #[test]
    fn keeps_a_borrow_of_an_element_and_one_used_as_a_reference() {
        let referent = || Place::local(Local(2)).deref();
        // `_2 = &_3[_1]` checks the index where it is.
        let array = [(LocalKind::User, Ty::Array(Box::new(Ty::I32), 4))];
        let element = Place::local(Local(3)).index(Local(1));
        let (kept_, out) = borrow_kept_with(element, vec![], read(referent()), &array);
        assert!(kept_, "{out:?}");
        // `_0 = &_2` borrows the reference itself.
        let itself = borrow(Place::local(Local(2)));
        let (kept_, out) = borrow_kept_with(Place::local(Local(1)), vec![], itself, &[]);
        assert!(kept_, "{out:?}");
        // Read twice.
        let twice = add(Operand::Copy(referent()), Operand::Copy(referent()));
        let (kept_, out) = borrow_kept_with(Place::local(Local(1)), vec![], twice, &[]);
        assert!(kept_, "{out:?}");
    }

    #[test]
    fn keeps_a_mutable_borrow_and_a_borrow_read_in_another_block() {
        let referent = || Place::local(Local(2)).deref();
        let unique = Rvalue::Ref(BorrowKind::Mut { two_phase: false }, Place::local(Local(1)));
        let b = body(
            &[(LocalKind::Temp, Ty::mut_ref(Ty::I32))],
            vec![ret(vec![
                assign(2, unique.clone()),
                assign(0, read(referent())),
            ])],
        );
        assert!(kept(&forwarded(b), 2, unique));
        let shared = borrow(Place::local(Local(1)));
        let goto = TerminatorKind::Goto {
            target: BasicBlock(1),
        };
        let b = body(
            &[(LocalKind::Temp, i32_ref())],
            vec![
                block(vec![assign(2, shared.clone())], goto),
                ret(vec![assign(0, read(referent()))]),
            ],
        );
        assert!(kept(&forwarded(b), 2, shared));
    }

    #[test]
    fn forwards_a_constant_into_its_single_use_only() {
        let constant = || assign(2, Rvalue::Use(one()));
        let b = body(
            &[TEMP],
            vec![ret(vec![constant(), assign(0, add(copy(1), copy(2)))])],
        );
        let out = forwarded(b);
        assert!(kept(&out, 0, add(copy(1), one())), "{out:?}");
        let b = body(
            &[TEMP],
            vec![ret(vec![constant(), assign(0, add(copy(2), copy(2)))])],
        );
        let out = forwarded(b);
        assert!(kept(&out, 2, Rvalue::Use(one())), "{out:?}");
    }
}

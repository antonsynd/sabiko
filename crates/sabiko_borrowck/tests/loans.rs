//! Loan checks over hand-built MIR.
//!
//! As in `checks.rs`, `ResolveResults`/`TypeckResults` come from a tiny real program so
//! that struct names and function signatures exist; the bodies are built by hand with
//! [`BodyBuilder`] and run through `loans::check_loans` alone, so these tests depend
//! neither on MIR lowering nor on the other borrow checks.

use std::fmt::Write as _;

use sabiko_borrowck::loans::regions::{
    bound_region_links, copy_region_links, signature_regions, Origin, OriginSupply, RegionTy,
};
use sabiko_borrowck::loans::{check_loans, check_signatures};
use sabiko_diagnostics::{Diagnostic, DiagnosticSink};
use sabiko_mir::{
    AggregateKind, BasicBlock, BasicBlockData, Body, BorrowKind, ConstValue, Constant,
    FakeBorrowKind, FakeReadCause, Local, LocalDecl, LocalKind, Mutability, Operand, Place, Rvalue,
    Statement, StatementKind, Terminator, TerminatorKind, Ty,
};
use sabiko_resolve::{DefId, DefKind, PrimTy, ResolveResults};
use sabiko_span::{FileId, Span};
use sabiko_types::TypeckResults;

const SRC: &str = r"
struct Point {
    X: i32,
    Y: i32,
}

struct Guard {
    Id: i32,
}

impl Drop for Guard {
    fn drop(&mut self) {}
}

fn First(p: &Point) -> &i32 {
    &p.X
}

fn Two(a: &i32, b: &i32) -> &i32 {
    a
}

fn Short(x: &mut &i32, y: &i32) {
    *x = y;
}

fn Deep(x: &mut &i32, y: &&i32) {}

fn Ret(p: &i32) -> &i32 {
    p
}

fn Add(p: &mut Point, n: i32) {}

fn AddFrom(p: &mut Point, o: &Point) {}

fn XMut(p: &mut Point) -> &mut i32 {
    &mut p.X
}

impl Point {
    fn Pick(&self, other: &Point) -> &i32 {
        &self.X
    }
}

fn Main() {
    let mut x = 1;
    let r = &x;
    let _ = r;
    x = 2;
}
";

struct Fixture {
    resolve: ResolveResults,
    typeck: TypeckResults,
    point: DefId,
    guard: DefId,
    first: DefId,
    two: DefId,
    short: DefId,
    deep: DefId,
    ret: DefId,
    add: DefId,
    add_from: DefId,
    x_mut: DefId,
    pick: DefId,
    main: DefId,
}

impl Fixture {
    fn new() -> Self {
        let mut sink = DiagnosticSink::new();
        let mut ast = sabiko_parser::parse_file(FileId(0), SRC, &mut sink);
        let resolve = sabiko_resolve::resolve(&mut ast, &mut sink);
        let typeck = sabiko_types::typeck(&ast, &resolve, &mut sink);
        assert!(
            !sink.has_errors(),
            "fixture program must be clean: {:?}",
            sink.diagnostics()
        );
        let def = |kind: DefKind, name: &str| {
            resolve
                .defs_of_kind(kind)
                .find(|&d| resolve.def(d).name == name)
                .unwrap_or_else(|| panic!("no {kind:?} named {name}"))
        };
        Self {
            point: def(DefKind::Struct, "Point"),
            guard: def(DefKind::Struct, "Guard"),
            first: def(DefKind::Fn, "First"),
            two: def(DefKind::Fn, "Two"),
            short: def(DefKind::Fn, "Short"),
            deep: def(DefKind::Fn, "Deep"),
            ret: def(DefKind::Fn, "Ret"),
            add: def(DefKind::Fn, "Add"),
            add_from: def(DefKind::Fn, "AddFrom"),
            x_mut: def(DefKind::Fn, "XMut"),
            pick: def(DefKind::Fn, "Pick"),
            main: def(DefKind::Fn, "Main"),
            resolve,
            typeck,
        }
    }

    fn point_ty(&self) -> Ty {
        Ty::adt(self.point)
    }

    fn guard_ty(&self) -> Ty {
        Ty::adt(self.guard)
    }

    fn guard_aggregate(&self) -> Rvalue {
        Rvalue::Aggregate(
            AggregateKind::Adt(self.guard, sabiko_mir::AdtArgs::default()),
            vec![int(1)],
        )
    }

    fn check(&self, body: &Body) -> Vec<Diagnostic> {
        let mut sink = DiagnosticSink::new();
        check_loans(body, &self.resolve, &self.typeck, &mut sink);
        sink.into_vec()
    }

    fn messages(&self, body: &Body) -> Vec<String> {
        self.check(body).iter().map(render).collect()
    }

    /// Asserts the checker accepts `body`, showing any diagnostics on failure.
    fn assert_clean(&self, body: &Body) {
        let messages = self.messages(body);
        assert!(messages.is_empty(), "unexpected diagnostics: {messages:#?}");
    }
}

fn render(d: &Diagnostic) -> String {
    format!("{} {}", d.code, d.message)
}

fn labels(d: &Diagnostic) -> Vec<(Span, &str)> {
    d.labels
        .iter()
        .map(|l| (l.span, l.message.as_str()))
        .collect()
}

/// Builds a [`Body`] statement by statement. Every statement, terminator and local gets a
/// distinct span so tests can tell labels apart.
struct BodyBuilder {
    body: Body,
    next_span: u32,
}

impl BodyBuilder {
    /// A body for `Main`, returning `()`.
    fn new(fx: &Fixture) -> Self {
        Self::for_fn(fx.main, "Main", Ty::Unit)
    }

    /// A body for the function `def`, whose signature the facts are built from.
    fn for_fn(def: DefId, name: &str, ret: Ty) -> Self {
        let mut mir = Self {
            body: Body {
                def,
                name: name.to_owned(),
                instance: Vec::new(),
                instantiated_at: None,
                locals: Vec::new(),
                arg_count: 0,
                blocks: Vec::new(),
                cleanups: Vec::new(),
                ascribed: sabiko_span::fx::HashMap::default(),
                replacements: sabiko_span::fx::HashSet::default(),
                span: Span::new(FileId(0), 0, 1),
            },
            next_span: 1000,
        };
        mir.decl(ret, Mutability::Mut, LocalKind::Return, None);
        mir
    }

    fn span(&mut self) -> Span {
        let s = Span::new(FileId(0), self.next_span, self.next_span + 1);
        self.next_span += 1;
        s
    }

    fn decl(
        &mut self,
        ty: Ty,
        mutability: Mutability,
        kind: LocalKind,
        name: Option<&str>,
    ) -> Local {
        let span = self.span();
        self.body.locals.push(LocalDecl {
            ty,
            mutability,
            kind,
            name: name.map(str::to_owned),
            span,
            source: None,
            match_span: None,
        });
        Local(u32::try_from(self.body.locals.len() - 1).unwrap())
    }

    /// Arguments must be declared before any other local.
    fn arg(&mut self, name: &str, ty: Ty, mutability: Mutability) -> Local {
        assert_eq!(self.body.locals.len(), self.body.arg_count + 1);
        self.body.arg_count += 1;
        self.decl(ty, mutability, LocalKind::Arg, Some(name))
    }

    fn user(&mut self, name: &str, ty: Ty, mutability: Mutability) -> Local {
        self.decl(ty, mutability, LocalKind::User, Some(name))
    }

    fn temp(&mut self, ty: Ty) -> Local {
        self.decl(ty, Mutability::Mut, LocalKind::Temp, None)
    }

    fn block(&mut self) -> BasicBlock {
        self.body.blocks.push(BasicBlockData::default());
        BasicBlock(u32::try_from(self.body.blocks.len() - 1).unwrap())
    }

    fn stmt(&mut self, bb: BasicBlock, kind: StatementKind) -> Span {
        let span = self.span();
        self.body.blocks[bb.index()]
            .statements
            .push(Statement { kind, span });
        span
    }

    fn assign(&mut self, bb: BasicBlock, place: Place, rvalue: Rvalue) -> Span {
        self.stmt(bb, StatementKind::Assign(place, rvalue))
    }

    fn live(&mut self, bb: BasicBlock, local: Local) -> Span {
        self.stmt(bb, StatementKind::StorageLive(local))
    }

    fn dead(&mut self, bb: BasicBlock, local: Local) -> Span {
        self.stmt(bb, StatementKind::StorageDead(local))
    }

    fn terminate(&mut self, bb: BasicBlock, kind: TerminatorKind) -> Span {
        let span = self.span();
        self.body.blocks[bb.index()].terminator = Some(Terminator { kind, span });
        span
    }

    fn goto(&mut self, bb: BasicBlock, target: BasicBlock) -> Span {
        self.terminate(bb, TerminatorKind::Goto { target })
    }

    /// `_0 = const (); return`.
    fn finish_unit(&mut self, bb: BasicBlock) -> Span {
        self.assign(bb, local(Local::RETURN), unit());
        self.terminate(bb, TerminatorKind::Return)
    }

    fn ret(&mut self, bb: BasicBlock) -> Span {
        self.terminate(bb, TerminatorKind::Return)
    }

    fn call(
        &mut self,
        bb: BasicBlock,
        func: DefId,
        args: Vec<Operand>,
        destination: Place,
        target: BasicBlock,
    ) -> Span {
        self.terminate(
            bb,
            TerminatorKind::Call {
                func,
                generic_args: Vec::new(),
                args,
                destination,
                target: Some(target),
                fn_span: Span::dummy(),
            },
        )
    }

    fn finish(self) -> Body {
        self.body
    }
}

fn int(v: i128) -> Operand {
    Operand::Constant(Constant {
        ty: Ty::I32,
        value: ConstValue::Int(v),
        span: Span::new(FileId(0), 0, 0),
    })
}

fn unit() -> Rvalue {
    Rvalue::Use(Operand::Constant(Constant {
        ty: Ty::Unit,
        value: ConstValue::Unit,
        span: Span::new(FileId(0), 0, 0),
    }))
}

fn copy(place: Place) -> Operand {
    Operand::Copy(place)
}

fn mv(place: Place) -> Operand {
    Operand::Move(place)
}

fn use_int(v: i128) -> Rvalue {
    Rvalue::Use(int(v))
}

fn use_copy(place: Place) -> Rvalue {
    Rvalue::Use(copy(place))
}

fn local(l: Local) -> Place {
    Place::local(l)
}

fn deref(l: Local) -> Place {
    Place::local(l).deref()
}

fn shared(place: Place) -> Rvalue {
    Rvalue::Ref(Mutability::Not.into(), place)
}

fn mutable(place: Place) -> Rvalue {
    Rvalue::Ref(Mutability::Mut.into(), place)
}

fn two_phase(place: Place) -> Rvalue {
    Rvalue::Ref(BorrowKind::Mut { two_phase: true }, place)
}

fn fake_shallow(place: Place) -> Rvalue {
    Rvalue::Ref(BorrowKind::Fake(FakeBorrowKind::Shallow), place)
}

fn fake_guard(place: Place) -> Rvalue {
    Rvalue::Ref(BorrowKind::Fake(FakeBorrowKind::Guard), place)
}

fn mention(l: Local) -> StatementKind {
    StatementKind::PlaceMention(local(l))
}

fn point_aggregate(fx: &Fixture) -> Rvalue {
    Rvalue::Aggregate(
        AggregateKind::Adt(fx.point, sabiko_mir::AdtArgs::default()),
        vec![int(1), int(2)],
    )
}

// ----------------------------------------------------------------------------------------
// E0408 / E0409: conflicting borrows
// ----------------------------------------------------------------------------------------

#[test]
fn mutable_borrow_while_shared_borrow_is_live() {
    // let r = &x; let m = &mut x; *m = 2; let t = *r;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Not);
    let m = mir.user("m", Ty::mut_ref(Ty::I32), Mutability::Not);
    let t = mir.user("t", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.live(bb0, x);
    mir.assign(bb0, local(x), use_int(1));
    mir.live(bb0, r);
    let first = mir.assign(bb0, local(r), shared(local(x)));
    mir.live(bb0, m);
    let second = mir.assign(bb0, local(m), mutable(local(x)));
    mir.assign(bb0, deref(m), use_int(2));
    mir.live(bb0, t);
    let later = mir.assign(bb0, local(t), use_copy(deref(r)));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0408 cannot borrow `x` as mutable because it is also borrowed as immutable"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (second, "mutable borrow occurs here"),
            (first, "immutable borrow occurs here"),
            (later, "borrow later used here"),
        ]
    );
    assert!(diags[0].labels[0].primary && !diags[0].labels[1].primary);
}

#[test]
fn shared_borrow_while_mutable_borrow_is_live() {
    // let m = &mut x; let r = &x; *m = 2;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(Ty::I32), Mutability::Not);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    let first = mir.assign(bb0, local(m), mutable(local(x)));
    let second = mir.assign(bb0, local(r), shared(local(x)));
    let later = mir.assign(bb0, deref(m), use_int(2));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0408 cannot borrow `x` as immutable because it is also borrowed as mutable"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (second, "immutable borrow occurs here"),
            (first, "mutable borrow occurs here"),
            (later, "borrow later used here"),
        ]
    );
}

#[test]
fn two_mutable_borrows() {
    // let a = &mut x; let b = &mut x; *a = 1; *b = 2;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let a = mir.user("a", Ty::mut_ref(Ty::I32), Mutability::Not);
    let c = mir.user("c", Ty::mut_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    let first = mir.assign(bb0, local(a), mutable(local(x)));
    let second = mir.assign(bb0, local(c), mutable(local(x)));
    let later = mir.assign(bb0, deref(a), use_int(1));
    mir.assign(bb0, deref(c), use_int(2));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0409 cannot borrow `x` as mutable more than once at a time"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (second, "second mutable borrow occurs here"),
            (first, "first mutable borrow occurs here"),
            (later, "borrow later used here"),
        ]
    );
}

#[test]
fn two_shared_borrows_are_fine() {
    // let r = &x; let s = &x; let t = *r + *s;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Not);
    let s = mir.user("s", Ty::shared_ref(Ty::I32), Mutability::Not);
    let t = mir.user("t", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(r), shared(local(x)));
    mir.assign(bb0, local(s), shared(local(x)));
    mir.assign(
        bb0,
        local(t),
        Rvalue::BinaryOp(sabiko_mir::BinOp::Add, copy(deref(r)), copy(deref(s))),
    );
    mir.finish_unit(bb0);
    fx.assert_clean(&mir.finish());
}

#[test]
fn borrow_ends_at_its_last_use() {
    // let r = &mut x; *r = 1; x = 2; let s = &x; x = 3;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let r = mir.user("r", Ty::mut_ref(Ty::I32), Mutability::Not);
    let s = mir.user("s", Ty::shared_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(r), mutable(local(x)));
    mir.assign(bb0, deref(r), use_int(1));
    mir.assign(bb0, local(x), use_int(2));
    mir.assign(bb0, local(s), shared(local(x)));
    mir.assign(bb0, local(x), use_int(3));
    mir.dead(bb0, s);
    mir.dead(bb0, r);
    mir.dead(bb0, x);
    mir.finish_unit(bb0);
    fx.assert_clean(&mir.finish());
}

// ----------------------------------------------------------------------------------------
// E0410 / E0411 / E0412: access while borrowed
// ----------------------------------------------------------------------------------------

#[test]
fn assign_while_borrowed() {
    // let r = &mut x; x = 2; *r = 1;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let r = mir.user("r", Ty::mut_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    let borrow = mir.assign(bb0, local(r), mutable(local(x)));
    let assign = mir.assign(bb0, local(x), use_int(2));
    let later = mir.assign(bb0, deref(r), use_int(1));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0410 cannot assign to `x` because it is borrowed"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (assign, "assignment to borrowed `x` occurs here"),
            (borrow, "`x` is borrowed here"),
            (later, "borrow later used here"),
        ]
    );
}

#[test]
fn assign_to_field_while_struct_is_borrowed() {
    // let r = &p; p.X = 3; let t = (*r).Y;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", fx.point_ty(), Mutability::Mut);
    let r = mir.user("r", Ty::shared_ref(fx.point_ty()), Mutability::Not);
    let t = mir.user("t", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(p), point_aggregate(&fx));
    mir.assign(bb0, local(r), shared(local(p)));
    mir.assign(bb0, local(p).field(0, Ty::I32), use_int(3));
    mir.assign(bb0, local(t), use_copy(deref(r).field(1, Ty::I32)));
    mir.finish_unit(bb0);
    let body = mir.finish();

    assert_eq!(
        fx.messages(&body),
        ["E0410 cannot assign to `p.X` because it is borrowed"]
    );
}

#[test]
fn use_while_mutably_borrowed() {
    // let r = &mut x; let y = x; *r = y;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let r = mir.user("r", Ty::mut_ref(Ty::I32), Mutability::Not);
    let y = mir.user("y", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    let borrow = mir.assign(bb0, local(r), mutable(local(x)));
    let read = mir.assign(bb0, local(y), use_copy(local(x)));
    let later = mir.assign(bb0, deref(r), use_copy(local(y)));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0411 cannot use `x` because it was mutably borrowed"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (read, "use of borrowed `x`"),
            (borrow, "`x` is borrowed here"),
            (later, "borrow later used here"),
        ]
    );
}

#[test]
fn read_while_shared_borrowed_is_fine() {
    // let r = &x; let y = x; let t = *r;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Not);
    let y = mir.user("y", Ty::I32, Mutability::Not);
    let t = mir.user("t", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(r), shared(local(x)));
    mir.assign(bb0, local(y), use_copy(local(x)));
    mir.assign(bb0, local(t), use_copy(deref(r)));
    mir.finish_unit(bb0);
    fx.assert_clean(&mir.finish());
}

#[test]
fn move_while_borrowed() {
    // let r = &p; let q = p; let t = (*r).X;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", fx.point_ty(), Mutability::Not);
    let r = mir.user("r", Ty::shared_ref(fx.point_ty()), Mutability::Not);
    let q = mir.user("q", fx.point_ty(), Mutability::Not);
    let t = mir.user("t", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(p), point_aggregate(&fx));
    let borrow = mir.assign(bb0, local(r), shared(local(p)));
    let moved = mir.assign(bb0, local(q), Rvalue::Use(mv(local(p))));
    let later = mir.assign(bb0, local(t), use_copy(deref(r).field(0, Ty::I32)));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0412 cannot move out of `p` because it is borrowed"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (moved, "move out of `p` occurs here"),
            (borrow, "borrow of `p` occurs here"),
            (later, "borrow later used here"),
        ]
    );
}

#[test]
fn moving_a_reference_whose_referent_is_reborrowed() {
    // let t = &mut *m; let m2 = m; *t = 1;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(Ty::I32), Mutability::Not);
    let t = mir.user("t", Ty::mut_ref(Ty::I32), Mutability::Not);
    let m2 = mir.user("m2", Ty::mut_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(m), mutable(local(x)));
    mir.assign(bb0, local(t), mutable(deref(m)));
    mir.assign(bb0, local(m2), Rvalue::Use(mv(local(m))));
    mir.assign(bb0, deref(t), use_int(1));
    mir.assign(bb0, deref(m2), use_int(2));
    mir.finish_unit(bb0);
    let body = mir.finish();

    assert_eq!(
        fx.messages(&body),
        ["E0412 cannot move out of `m` because it is borrowed"]
    );
}

// ----------------------------------------------------------------------------------------
// Loans behind a shared reference (#56, decision 69)
// ----------------------------------------------------------------------------------------

#[test]
fn mutable_borrow_of_a_reference_while_its_shared_referent_is_reborrowed() {
    // let m = &x; let d = &*m; let a = &mut m; *a = &y; m = &y; let t = *d;
    // `d`'s loan is behind the shared `*m`: neither `&mut m` nor overwriting `m` reaches it.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Not);
    let y = mir.user("y", Ty::I32, Mutability::Not);
    let m = mir.user("m", Ty::shared_ref(Ty::I32), Mutability::Mut);
    let reb = mir.user("reb", Ty::shared_ref(Ty::I32), Mutability::Not);
    let a = mir.user("a", Ty::mut_ref(Ty::shared_ref(Ty::I32)), Mutability::Not);
    let value = mir.user("value", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(y), use_int(2));
    mir.assign(bb0, local(m), shared(local(x)));
    mir.assign(bb0, local(reb), shared(deref(m)));
    mir.assign(bb0, local(a), mutable(local(m)));
    mir.assign(bb0, deref(a), shared(local(y)));
    mir.assign(bb0, local(m), shared(local(y)));
    mir.assign(bb0, local(value), use_copy(deref(reb)));
    mir.finish_unit(bb0);
    let body = mir.finish();

    fx.assert_clean(&body);
}

#[test]
fn reborrow_behind_a_shared_reference_still_keeps_the_referent_borrowed() {
    // let m = &x; let d = &*m; x = 2; let t = *d;
    // Ignoring the loan of `*m` must not end the loan of `x` that `m` holds: the reborrow
    // constraint carries it into `d`.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let m = mir.user("m", Ty::shared_ref(Ty::I32), Mutability::Not);
    let reb = mir.user("reb", Ty::shared_ref(Ty::I32), Mutability::Not);
    let value = mir.user("value", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(m), shared(local(x)));
    mir.assign(bb0, local(reb), shared(deref(m)));
    mir.assign(bb0, local(x), use_int(2));
    mir.assign(bb0, local(value), use_copy(deref(reb)));
    mir.finish_unit(bb0);
    let body = mir.finish();

    assert_eq!(
        fx.messages(&body),
        ["E0410 cannot assign to `x` because it is borrowed"]
    );
}

#[test]
fn mutable_borrow_of_a_mutable_reference_while_its_referent_is_reborrowed() {
    // let mm = &mut x; let d = &*mm; let a = &mut mm; let t = *d;
    // Behind a `&mut`, the loan is tracked: `&mut mm` conflicts with it.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let mm = mir.user("mm", Ty::mut_ref(Ty::I32), Mutability::Mut);
    let reb = mir.user("reb", Ty::shared_ref(Ty::I32), Mutability::Not);
    let a = mir.user("a", Ty::mut_ref(Ty::mut_ref(Ty::I32)), Mutability::Not);
    let value = mir.user("value", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(mm), mutable(local(x)));
    mir.assign(bb0, local(reb), shared(deref(mm)));
    mir.assign(bb0, local(a), mutable(local(mm)));
    mir.assign(bb0, local(value), use_copy(deref(reb)));
    mir.finish_unit(bb0);
    let body = mir.finish();

    assert_eq!(
        fx.messages(&body),
        ["E0408 cannot borrow `mm` as mutable because it is also borrowed as immutable"]
    );
}

#[test]
fn loan_behind_a_shared_deref_below_a_mutable_one_is_ignored() {
    // let mm = &mut r; let d = &**mm; *mm = &y; let t = *d;   (r: &i32, mm: &mut &i32)
    // The last deref is of the shared `*mm`, so writing `*mm` leaves `d` alone.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Not);
    let y = mir.user("y", Ty::I32, Mutability::Not);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Mut);
    let mm = mir.user("mm", Ty::mut_ref(Ty::shared_ref(Ty::I32)), Mutability::Not);
    let reb = mir.user("reb", Ty::shared_ref(Ty::I32), Mutability::Not);
    let value = mir.user("value", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(y), use_int(2));
    mir.assign(bb0, local(r), shared(local(x)));
    mir.assign(bb0, local(mm), mutable(local(r)));
    mir.assign(bb0, local(reb), shared(deref(mm).deref()));
    mir.assign(bb0, deref(mm), shared(local(y)));
    mir.assign(bb0, local(value), use_copy(deref(reb)));
    mir.finish_unit(bb0);
    let body = mir.finish();

    fx.assert_clean(&body);
}

// ----------------------------------------------------------------------------------------
// Shallow fake borrows of compared references (decision 63)
// ----------------------------------------------------------------------------------------

#[test]
fn shallow_borrow_conflicts_with_assigning_the_reference() {
    // f = &fake shallow r; r = &y; PlaceMention(f);
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Not);
    let y = mir.user("y", Ty::I32, Mutability::Not);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Mut);
    let f = mir.temp(Ty::shared_ref(Ty::shared_ref(Ty::I32)));
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(y), use_int(2));
    mir.assign(bb0, local(r), shared(local(x)));
    let borrow = mir.assign(bb0, local(f), fake_shallow(local(r)));
    let assign = mir.assign(bb0, local(r), shared(local(y)));
    let later = mir.stmt(bb0, mention(f));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0410 cannot assign to `r` because it is borrowed"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (assign, "assignment to borrowed `r` occurs here"),
            (borrow, "`r` is borrowed here"),
            (later, "borrow later used here"),
        ]
    );
}

#[test]
fn shallow_borrow_conflicts_with_moving_and_mutably_borrowing_the_reference() {
    // f = &fake shallow m; let n = &mut m; let m2 = move m; PlaceMention(f);
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(Ty::I32), Mutability::Mut);
    let n = mir.user("n", Ty::mut_ref(Ty::mut_ref(Ty::I32)), Mutability::Not);
    let m2 = mir.user("m2", Ty::mut_ref(Ty::I32), Mutability::Not);
    let f = mir.temp(Ty::shared_ref(Ty::mut_ref(Ty::I32)));
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(m), mutable(local(x)));
    mir.assign(bb0, local(f), fake_shallow(local(m)));
    mir.assign(bb0, local(n), mutable(local(m)));
    mir.assign(bb0, local(m2), Rvalue::Use(mv(local(m))));
    mir.stmt(bb0, mention(f));
    mir.finish_unit(bb0);
    let body = mir.finish();

    assert_eq!(
        fx.messages(&body),
        [
            "E0408 cannot borrow `m` as mutable because it is also borrowed as immutable",
            "E0412 cannot move out of `m` because it is borrowed",
        ]
    );
}

#[test]
fn shallow_borrow_does_not_cover_the_referent() {
    // f = &fake shallow m; *m = 2; let n = &mut *m; *n = 3; PlaceMention(f);
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(Ty::I32), Mutability::Not);
    let n = mir.user("n", Ty::mut_ref(Ty::I32), Mutability::Not);
    let f = mir.temp(Ty::shared_ref(Ty::mut_ref(Ty::I32)));
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(m), mutable(local(x)));
    mir.assign(bb0, local(f), fake_shallow(local(m)));
    mir.assign(bb0, deref(m), use_int(2));
    mir.assign(bb0, local(n), mutable(deref(m)));
    mir.assign(bb0, deref(n), use_int(3));
    mir.stmt(bb0, mention(f));
    mir.finish_unit(bb0);
    let body = mir.finish();

    fx.assert_clean(&body);
}

#[test]
fn shallow_borrow_of_a_field_conflicts_with_assigning_the_struct_only() {
    // f = &fake shallow p.X; p.Y = 3; p = Point { .. }; PlaceMention(f);
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", Ty::adt(fx.point), Mutability::Mut);
    let f = mir.temp(Ty::shared_ref(Ty::I32));
    let bb0 = mir.block();
    mir.assign(bb0, local(p), point_aggregate(&fx));
    mir.assign(bb0, local(f), fake_shallow(local(p).field(0, Ty::I32)));
    mir.assign(bb0, local(p).field(1, Ty::I32), use_int(3));
    mir.assign(bb0, local(p), point_aggregate(&fx));
    mir.stmt(bb0, mention(f));
    mir.finish_unit(bb0);
    let body = mir.finish();

    assert_eq!(
        fx.messages(&body),
        ["E0410 cannot assign to `p` because it is borrowed"]
    );
}

#[test]
fn shallow_borrow_is_no_access_of_its_own() {
    // let m = &mut x; f = &fake shallow x; *m = 2;
    // The operand's own reborrow or copy reads the place; the fake borrow does not.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(Ty::I32), Mutability::Not);
    let f = mir.temp(Ty::shared_ref(Ty::I32));
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(m), mutable(local(x)));
    mir.assign(bb0, local(f), fake_shallow(local(x)));
    mir.assign(bb0, deref(m), use_int(2));
    mir.finish_unit(bb0);
    let body = mir.finish();

    fx.assert_clean(&body);
}

#[test]
fn conflict_with_reborrow_and_shallow_borrow_is_reported_once() {
    // t = &*m; f = &fake shallow m; let m2 = move m; PlaceMention(f); copy *t
    // (`m == { let m2 = m; .. }`): the reborrow's error is the one reported.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(Ty::I32), Mutability::Not);
    let m2 = mir.user("m2", Ty::mut_ref(Ty::I32), Mutability::Not);
    let reborrowed = mir.temp(Ty::shared_ref(Ty::I32));
    let fake = mir.temp(Ty::shared_ref(Ty::mut_ref(Ty::I32)));
    let value = mir.temp(Ty::I32);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(m), mutable(local(x)));
    let reborrow = mir.assign(bb0, local(reborrowed), shared(deref(m)));
    mir.assign(bb0, local(fake), fake_shallow(local(m)));
    mir.assign(bb0, local(m2), Rvalue::Use(mv(local(m))));
    mir.stmt(bb0, mention(fake));
    mir.assign(bb0, local(value), use_copy(deref(reborrowed)));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0412 cannot move out of `m` because it is borrowed"]
    );
    assert!(labels(&diags[0]).contains(&(reborrow, "borrow of `*m` occurs here")));
}

// ----------------------------------------------------------------------------------------
// Guard fake borrows of a scrutinee reached through a reference (decision 65)
// ----------------------------------------------------------------------------------------

#[test]
fn guard_borrow_of_the_reference_conflicts_with_assigning_it() {
    // (`match *r { _ if { r = &y; true } => .. }`)
    // g = &fake *r; s = &fake r; r = &y; PlaceMention(g); PlaceMention(s);
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Not);
    let y = mir.user("y", Ty::I32, Mutability::Not);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Mut);
    let of_ref = mir.temp(Ty::shared_ref(Ty::shared_ref(Ty::I32)));
    let of_referent = mir.temp(Ty::shared_ref(Ty::I32));
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(y), use_int(2));
    mir.assign(bb0, local(r), shared(local(x)));
    mir.assign(bb0, local(of_referent), fake_guard(deref(r)));
    let borrow = mir.assign(bb0, local(of_ref), fake_guard(local(r)));
    let assign = mir.assign(bb0, local(r), shared(local(y)));
    mir.stmt(bb0, mention(of_referent));
    mir.stmt(bb0, mention(of_ref));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0419 cannot assign `r` in match guard"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (assign, "cannot assign"),
            (borrow, "value is immutable in match guard: `r`"),
        ]
    );
}

#[test]
fn guard_borrow_of_the_reference_allows_moves_and_accesses_through_it() {
    // s = &fake m; t = copy *m; *m = 3; let m2 = move m; *m2 = 2; PlaceMention(s);
    // A move is the move checks' to judge (decision 60); a guard's fake borrow is shallow,
    // so `*m` is not frozen by the borrow of `m` (only by one of `*m`, if the match tests it).
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(Ty::I32), Mutability::Not);
    let m2 = mir.user("m2", Ty::mut_ref(Ty::I32), Mutability::Not);
    let value = mir.temp(Ty::I32);
    let of_ref = mir.temp(Ty::shared_ref(Ty::mut_ref(Ty::I32)));
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(m), mutable(local(x)));
    mir.assign(bb0, local(of_ref), fake_guard(local(m)));
    mir.assign(bb0, local(value), use_copy(deref(m)));
    mir.assign(bb0, deref(m), use_int(3));
    mir.assign(bb0, local(m2), Rvalue::Use(mv(local(m))));
    mir.assign(bb0, deref(m2), use_int(2));
    mir.stmt(bb0, mention(of_ref));
    mir.finish_unit(bb0);
    let body = mir.finish();

    fx.assert_clean(&body);
}

#[test]
fn guard_conflict_with_two_fake_borrows_is_reported_once() {
    // g = &fake *r; s = &fake r; n = &mut r; PlaceMention(g); PlaceMention(s);
    // `&mut r` conflicts with both; one E0419 is reported, as in rustc, the first's. `r`
    // is a `&mut`: behind a shared `r`, the fake borrow of `*r` would be ignored (#56).
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let r = mir.user("r", Ty::mut_ref(Ty::I32), Mutability::Mut);
    let n = mir.user("n", Ty::mut_ref(Ty::mut_ref(Ty::I32)), Mutability::Not);
    let of_ref = mir.temp(Ty::shared_ref(Ty::mut_ref(Ty::I32)));
    let of_referent = mir.temp(Ty::shared_ref(Ty::I32));
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(r), mutable(local(x)));
    let first = mir.assign(bb0, local(of_referent), fake_guard(deref(r)));
    mir.assign(bb0, local(of_ref), fake_guard(local(r)));
    mir.assign(bb0, local(n), mutable(local(r)));
    mir.stmt(bb0, mention(of_referent));
    mir.stmt(bb0, mention(of_ref));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0419 cannot mutably borrow `r` in match guard"]
    );
    assert!(labels(&diags[0]).contains(&(first, "value is immutable in match guard: `*r`")));
}

// ----------------------------------------------------------------------------------------
// E0413 / E0414: the referent dies first
// ----------------------------------------------------------------------------------------

#[test]
fn does_not_live_long_enough() {
    // let r; { let x = 1; r = &x; } let t = *r;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Not);
    let x = mir.user("x", Ty::I32, Mutability::Not);
    let t = mir.user("t", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.live(bb0, r);
    mir.live(bb0, x);
    mir.assign(bb0, local(x), use_int(1));
    let borrow = mir.assign(bb0, local(r), shared(local(x)));
    let drop = mir.dead(bb0, x);
    mir.live(bb0, t);
    let later = mir.assign(bb0, local(t), use_copy(deref(r)));
    mir.dead(bb0, t);
    mir.dead(bb0, r);
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0413 `x` does not live long enough"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (borrow, "borrowed value does not live long enough"),
            (drop, "`x` dropped here while still borrowed"),
            (later, "borrow later used here"),
        ]
    );
}

#[test]
fn storage_dead_after_last_use_is_fine() {
    // { let x = 1; let r = &x; let t = *r; }
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Not);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Not);
    let t = mir.user("t", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.live(bb0, x);
    mir.assign(bb0, local(x), use_int(1));
    mir.live(bb0, r);
    mir.assign(bb0, local(r), shared(local(x)));
    mir.live(bb0, t);
    mir.assign(bb0, local(t), use_copy(deref(r)));
    mir.dead(bb0, t);
    mir.dead(bb0, r);
    mir.dead(bb0, x);
    mir.finish_unit(bb0);
    fx.assert_clean(&mir.finish());
}

#[test]
fn temporary_dropped_while_borrowed() {
    // let s = &<temp>; <temp dies>; let t = *s;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let s = mir.user("s", Ty::shared_ref(Ty::I32), Mutability::Not);
    let tmp = mir.temp(Ty::I32);
    let t = mir.user("t", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.live(bb0, s);
    mir.live(bb0, tmp);
    mir.assign(bb0, local(tmp), use_int(0));
    let borrow = mir.assign(bb0, local(s), shared(local(tmp)));
    let drop = mir.dead(bb0, tmp);
    let later = mir.assign(bb0, local(t), use_copy(deref(s)));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0413 temporary value dropped while borrowed"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (
                borrow,
                "creates a temporary value which is freed while still in use"
            ),
            (
                drop,
                "temporary value is freed at the end of this statement"
            ),
            (later, "borrow later used here"),
        ]
    );
}

#[test]
fn return_reference_to_local() {
    // fn Ret(p: &i32) -> &i32 { let x = 1; &x }
    let fx = Fixture::new();
    let mut mir = BodyBuilder::for_fn(fx.ret, "Ret", Ty::shared_ref(Ty::I32));
    mir.arg("p", Ty::shared_ref(Ty::I32), Mutability::Not);
    let x = mir.user("x", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.live(bb0, x);
    mir.assign(bb0, local(x), use_int(1));
    let borrow = mir.assign(bb0, local(Local::RETURN), shared(local(x)));
    mir.dead(bb0, x);
    mir.ret(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0414 cannot return reference to local variable `x`"]
    );
    assert_eq!(
        labels(&diags[0]),
        [(
            borrow,
            "returns a reference to data owned by the current function"
        )]
    );
}

#[test]
fn return_reference_to_local_without_storage_dead() {
    // The same, with the local's storage never ended explicitly: `return` ends it.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::for_fn(fx.ret, "Ret", Ty::shared_ref(Ty::I32));
    mir.arg("p", Ty::shared_ref(Ty::I32), Mutability::Not);
    let x = mir.user("x", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(Local::RETURN), shared(local(x)));
    mir.ret(bb0);
    let body = mir.finish();

    assert_eq!(
        fx.messages(&body),
        ["E0414 cannot return reference to local variable `x`"]
    );
}

#[test]
fn return_reference_to_parameter_data_is_fine() {
    // fn First(p: &Point) -> &i32 { &(*p).X }
    let fx = Fixture::new();
    let mut mir = BodyBuilder::for_fn(fx.first, "First", Ty::shared_ref(Ty::I32));
    let p = mir.arg("p", Ty::shared_ref(fx.point_ty()), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(
        bb0,
        local(Local::RETURN),
        shared(deref(p).field(0, Ty::I32)),
    );
    mir.ret(bb0);
    fx.assert_clean(&mir.finish());
}

#[test]
fn return_parameter_copied_through_a_local_is_fine() {
    // fn Ret(p: &i32) -> &i32 { let q = p; &*q }
    let fx = Fixture::new();
    let mut mir = BodyBuilder::for_fn(fx.ret, "Ret", Ty::shared_ref(Ty::I32));
    let p = mir.arg("p", Ty::shared_ref(Ty::I32), Mutability::Not);
    let q = mir.user("q", Ty::shared_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.live(bb0, q);
    mir.assign(bb0, local(q), use_copy(local(p)));
    mir.assign(bb0, local(Local::RETURN), shared(deref(q)));
    mir.dead(bb0, q);
    mir.ret(bb0);
    fx.assert_clean(&mir.finish());
}

// ----------------------------------------------------------------------------------------
// Precision: disjoint fields, kills, reborrows, calls
// ----------------------------------------------------------------------------------------

#[test]
fn disjoint_fields_are_fine() {
    // let a = &mut p.X; let b = &mut p.Y; *a = 1; *b = 2;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", fx.point_ty(), Mutability::Mut);
    let a = mir.user("a", Ty::mut_ref(Ty::I32), Mutability::Not);
    let c = mir.user("c", Ty::mut_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(p), point_aggregate(&fx));
    mir.assign(bb0, local(a), mutable(local(p).field(0, Ty::I32)));
    mir.assign(bb0, local(c), mutable(local(p).field(1, Ty::I32)));
    mir.assign(bb0, deref(a), use_int(1));
    mir.assign(bb0, deref(c), use_int(2));
    mir.finish_unit(bb0);
    fx.assert_clean(&mir.finish());
}

#[test]
fn reassigning_the_reference_kills_its_loan() {
    // let mut r = &mut x; r = &mut y; x = 5; *r = 1;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let y = mir.user("y", Ty::I32, Mutability::Mut);
    let r = mir.user("r", Ty::mut_ref(Ty::I32), Mutability::Mut);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(y), use_int(1));
    mir.assign(bb0, local(r), mutable(local(x)));
    mir.assign(bb0, local(r), mutable(local(y)));
    mir.assign(bb0, local(x), use_int(5));
    mir.assign(bb0, deref(r), use_int(1));
    mir.finish_unit(bb0);
    fx.assert_clean(&mir.finish());
}

#[test]
fn reborrow_then_use_of_original_is_fine_after_last_use() {
    // let m = &mut x; let m2 = &mut *m; *m2 = 1; *m = 2;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(Ty::I32), Mutability::Not);
    let m2 = mir.user("m2", Ty::mut_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(m), mutable(local(x)));
    mir.assign(bb0, local(m2), mutable(deref(m)));
    mir.assign(bb0, deref(m2), use_int(1));
    mir.assign(bb0, deref(m), use_int(2));
    mir.finish_unit(bb0);
    fx.assert_clean(&mir.finish());
}

#[test]
fn write_through_original_while_reborrow_is_live() {
    // let m = &mut x; let m2 = &mut *m; *m = 2; *m2 = 1;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(Ty::I32), Mutability::Not);
    let m2 = mir.user("m2", Ty::mut_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(m), mutable(local(x)));
    mir.assign(bb0, local(m2), mutable(deref(m)));
    mir.assign(bb0, deref(m), use_int(2));
    mir.assign(bb0, deref(m2), use_int(1));
    mir.finish_unit(bb0);
    let body = mir.finish();

    assert_eq!(
        fx.messages(&body),
        ["E0410 cannot assign to `*m` because it is borrowed"]
    );
}

#[test]
fn loan_in_a_loop_ends_before_the_next_write() {
    // loop { let w = &mut x; *w = 1; x = 2; }
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let w = mir.user("w", Ty::mut_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    let bb1 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.goto(bb0, bb1);
    mir.live(bb1, w);
    mir.assign(bb1, local(w), mutable(local(x)));
    mir.assign(bb1, deref(w), use_int(1));
    mir.assign(bb1, local(x), use_int(2));
    mir.dead(bb1, w);
    mir.goto(bb1, bb1);
    fx.assert_clean(&mir.finish());
}

#[test]
fn loan_carried_around_a_loop_is_live_at_the_write() {
    // let mut r = &x; loop { x = 2; let t = *r; r = &x; }
    // The loan issued at the end of one iteration is live at the write of the next.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Mut);
    let t = mir.user("t", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    let bb1 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(r), shared(local(x)));
    mir.goto(bb0, bb1);
    mir.assign(bb1, local(x), use_int(2));
    mir.assign(bb1, local(t), use_copy(deref(r)));
    mir.assign(bb1, local(r), shared(local(x)));
    mir.goto(bb1, bb1);
    let body = mir.finish();

    // Both loans, the initial borrow and the one made in the loop, conflict with the
    // write; it is reported once, as rustc reports an access to a place at a span.
    assert_eq!(
        fx.messages(&body),
        ["E0410 cannot assign to `x` because it is borrowed"]
    );
}

#[test]
fn dead_store_of_the_reference_ends_the_loan() {
    // let mut r = &x; loop { let t = *r; x = 2; r = &x; }
    // `r` is overwritten before its next use, so no loan is live at `x = 2`.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Mut);
    let t = mir.user("t", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    let bb1 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(r), shared(local(x)));
    mir.goto(bb0, bb1);
    mir.assign(bb1, local(t), use_copy(deref(r)));
    mir.assign(bb1, local(x), use_int(2));
    mir.assign(bb1, local(r), shared(local(x)));
    mir.goto(bb1, bb1);
    fx.assert_clean(&mir.finish());
}

#[test]
fn call_result_carries_the_argument_loan() {
    // let t = &p; let g = First(copy t); p.X = 5; let u = *g;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", fx.point_ty(), Mutability::Mut);
    let t = mir.temp(Ty::shared_ref(fx.point_ty()));
    let g = mir.user("g", Ty::shared_ref(Ty::I32), Mutability::Not);
    let u = mir.user("u", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    let bb1 = mir.block();
    mir.assign(bb0, local(p), point_aggregate(&fx));
    let borrow = mir.assign(bb0, local(t), shared(local(p)));
    mir.call(bb0, fx.first, vec![copy(local(t))], local(g), bb1);
    mir.dead(bb1, t);
    let assign = mir.assign(bb1, local(p).field(0, Ty::I32), use_int(5));
    let later = mir.assign(bb1, local(u), use_copy(deref(g)));
    mir.finish_unit(bb1);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0410 cannot assign to `p.X` because it is borrowed"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (assign, "assignment to borrowed `p.X` occurs here"),
            (borrow, "`p` is borrowed here"),
            (later, "borrow later used here"),
        ]
    );
}

#[test]
fn call_result_loan_ends_at_its_last_use() {
    // let t = &p; let g = First(copy t); let u = *g; p.X = 5;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", fx.point_ty(), Mutability::Mut);
    let t = mir.temp(Ty::shared_ref(fx.point_ty()));
    let g = mir.user("g", Ty::shared_ref(Ty::I32), Mutability::Not);
    let u = mir.user("u", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    let bb1 = mir.block();
    mir.assign(bb0, local(p), point_aggregate(&fx));
    mir.assign(bb0, local(t), shared(local(p)));
    mir.call(bb0, fx.first, vec![copy(local(t))], local(g), bb1);
    mir.dead(bb1, t);
    mir.assign(bb1, local(u), use_copy(deref(g)));
    mir.assign(bb1, local(p).field(0, Ty::I32), use_int(5));
    mir.finish_unit(bb1);
    fx.assert_clean(&mir.finish());
}

#[test]
fn call_to_unelidable_signature_constrains_nothing() {
    // let r = Two(&a, &b); a = 2; let t = *r;  -- Two's own body reports E0416.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let a = mir.user("a", Ty::I32, Mutability::Mut);
    let c = mir.user("c", Ty::I32, Mutability::Mut);
    let ra = mir.temp(Ty::shared_ref(Ty::I32));
    let rc = mir.temp(Ty::shared_ref(Ty::I32));
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Not);
    let t = mir.user("t", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    let bb1 = mir.block();
    mir.assign(bb0, local(a), use_int(1));
    mir.assign(bb0, local(c), use_int(1));
    mir.assign(bb0, local(ra), shared(local(a)));
    mir.assign(bb0, local(rc), shared(local(c)));
    mir.call(
        bb0,
        fx.two,
        vec![copy(local(ra)), copy(local(rc))],
        local(r),
        bb1,
    );
    mir.assign(bb1, local(a), use_int(2));
    mir.assign(bb1, local(t), use_copy(deref(r)));
    mir.finish_unit(bb1);
    fx.assert_clean(&mir.finish());
}

// ----------------------------------------------------------------------------------------
// E0415 / E0416: signatures
// ----------------------------------------------------------------------------------------

#[test]
fn missing_lifetime_specifier() {
    // fn Two(a: &i32, b: &i32) -> &i32 { a }
    // E0416 is a property of the signature: `check_signatures` reports it once per
    // function, and `check_loans` stays silent on the body so it is not reported twice.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::for_fn(fx.two, "Two", Ty::shared_ref(Ty::I32));
    let a = mir.arg("a", Ty::shared_ref(Ty::I32), Mutability::Not);
    mir.arg("b", Ty::shared_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(Local::RETURN), use_copy(local(a)));
    mir.ret(bb0);
    fx.assert_clean(&mir.finish());

    let mut sink = DiagnosticSink::new();
    check_signatures(&fx.resolve, &fx.typeck, &mut sink);
    let diags = sink.into_vec();
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0416 missing lifetime specifier"]
    );
    let name_span = fx.typeck.items.fn_sig(fx.two).name_span;
    assert_eq!(
        labels(&diags[0]),
        [(name_span, "expected named lifetime parameter")]
    );
    assert_eq!(
        diags[0].notes,
        [
            "this function's return type contains a borrowed value, but the signature does \
             not say which one of the parameters it is borrowed from",
            "explicit lifetimes are planned for Phase 9; see docs/PLAN.md",
        ]
    );
}

#[test]
fn lifetime_may_not_live_long_enough() {
    // fn Short(x: &mut &i32, y: &i32) { *x = y; }
    let fx = Fixture::new();
    let mut mir = BodyBuilder::for_fn(fx.short, "Short", Ty::Unit);
    let x = mir.arg("x", Ty::mut_ref(Ty::shared_ref(Ty::I32)), Mutability::Not);
    let y = mir.arg("y", Ty::shared_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    let assign = mir.assign(bb0, deref(x), use_copy(local(y)));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0415 lifetime may not live long enough"]
    );
    assert_eq!(
        labels(&diags[0]),
        [(
            assign,
            "requires that the data `y` points to outlives the data `*x` points to"
        )]
    );
}

#[test]
fn writing_a_parameter_reference_back_into_itself_is_fine() {
    // fn Short(x: &mut &i32, y: &i32) { let z = *x; *x = z; }
    let fx = Fixture::new();
    let mut mir = BodyBuilder::for_fn(fx.short, "Short", Ty::Unit);
    let x = mir.arg("x", Ty::mut_ref(Ty::shared_ref(Ty::I32)), Mutability::Not);
    mir.arg("y", Ty::shared_ref(Ty::I32), Mutability::Not);
    let z = mir.user("z", Ty::shared_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(z), use_copy(deref(x)));
    mir.assign(bb0, deref(x), use_copy(local(z)));
    mir.finish_unit(bb0);
    fx.assert_clean(&mir.finish());
}

#[test]
fn borrow_stored_in_a_parameter_is_used_when_the_function_returns() {
    // fn Short(x: &mut &i32, y: &i32) { let l = 1; *x = &l; }
    // Nothing in the body uses the loan after `l` dies; the caller does, so the "later
    // use" is the function's return.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::for_fn(fx.short, "Short", Ty::Unit);
    let x = mir.arg("x", Ty::mut_ref(Ty::shared_ref(Ty::I32)), Mutability::Not);
    mir.arg("y", Ty::shared_ref(Ty::I32), Mutability::Not);
    let l = mir.user("l", Ty::I32, Mutability::Not);
    let t = mir.temp(Ty::shared_ref(Ty::I32));
    let (bb0, bb1) = (mir.block(), mir.block());
    mir.live(bb0, l);
    mir.assign(bb0, local(l), use_int(1));
    let borrow = mir.assign(bb0, local(t), shared(local(l)));
    mir.assign(bb0, deref(x), Rvalue::Use(mv(local(t))));
    let dead = mir.dead(bb0, l);
    mir.goto(bb0, bb1);
    let ret = mir.finish_unit(bb1);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0413 `l` does not live long enough"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (borrow, "borrowed value does not live long enough"),
            (dead, "`l` dropped here while still borrowed"),
            (ret, "borrow later used here, when the function returns"),
        ]
    );
}

#[test]
fn local_borrow_beside_a_reference_parameter_is_fine() {
    // fn Ret(p: &i32) -> &i32 { let x = 1; let r = &x; let v = *r; p }
    // The parameter's placeholder loan must not be confused with the loan of `x`.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::for_fn(fx.ret, "Ret", Ty::shared_ref(Ty::I32));
    let p = mir.arg("p", Ty::shared_ref(Ty::I32), Mutability::Not);
    let x = mir.user("x", Ty::I32, Mutability::Not);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Not);
    let v = mir.user("v", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    mir.live(bb0, x);
    mir.assign(bb0, local(x), use_int(1));
    mir.live(bb0, r);
    mir.assign(bb0, local(r), shared(local(x)));
    mir.live(bb0, v);
    mir.assign(bb0, local(v), use_copy(deref(r)));
    mir.assign(bb0, local(Local::RETURN), use_copy(local(p)));
    mir.dead(bb0, v);
    mir.dead(bb0, r);
    mir.dead(bb0, x);
    mir.ret(bb0);
    fx.assert_clean(&mir.finish());
}

#[test]
fn reborrow_of_a_parameter_carries_its_lifetime() {
    // fn Short(x: &mut &i32, y: &i32) { *x = &*y; }
    // The reborrow must outlive `*x`, so `y` must: the signature does not say so.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::for_fn(fx.short, "Short", Ty::Unit);
    let x = mir.arg("x", Ty::mut_ref(Ty::shared_ref(Ty::I32)), Mutability::Not);
    let y = mir.arg("y", Ty::shared_ref(Ty::I32), Mutability::Not);
    let t = mir.temp(Ty::shared_ref(Ty::I32));
    let bb0 = mir.block();
    mir.assign(bb0, local(t), shared(deref(y)));
    let assign = mir.assign(bb0, deref(x), Rvalue::Use(mv(local(t))));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0415 lifetime may not live long enough"]
    );
    assert_eq!(diags[0].primary_span(), Some(assign));
}

#[test]
fn writing_through_a_moved_mut_reference_is_invariant() {
    // fn Short(x: &mut &i32, y: &i32) { let z = x; *z = y; }
    // `&mut &'a i32` must not become `&mut &'short i32` by moving it: the write through
    // `z` is a write through `x`.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::for_fn(fx.short, "Short", Ty::Unit);
    let x = mir.arg("x", Ty::mut_ref(Ty::shared_ref(Ty::I32)), Mutability::Not);
    let y = mir.arg("y", Ty::shared_ref(Ty::I32), Mutability::Not);
    let z = mir.user("z", Ty::mut_ref(Ty::shared_ref(Ty::I32)), Mutability::Not);
    let bb0 = mir.block();
    mir.live(bb0, z);
    mir.assign(bb0, local(z), Rvalue::Use(mv(local(x))));
    let assign = mir.assign(bb0, deref(z), use_copy(local(y)));
    mir.dead(bb0, z);
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0415 lifetime may not live long enough"]
    );
    assert_eq!(
        labels(&diags[0]),
        [(
            assign,
            "requires that the data `y` points to outlives the data `*x` points to"
        )]
    );
}

#[test]
fn reborrow_through_shared_references_constrains_only_the_innermost() {
    // fn Deep(x: &mut &i32, y: &&i32) { *x = &**y; }
    // `**y` is reached through a shared `*y`, whose referent is only copied out: the new
    // reference needs `*y` to outlive it, not `y`.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::for_fn(fx.deep, "Deep", Ty::Unit);
    let x = mir.arg("x", Ty::mut_ref(Ty::shared_ref(Ty::I32)), Mutability::Not);
    let y = mir.arg(
        "y",
        Ty::shared_ref(Ty::shared_ref(Ty::I32)),
        Mutability::Not,
    );
    let t = mir.temp(Ty::shared_ref(Ty::I32));
    let bb0 = mir.block();
    mir.assign(bb0, local(t), shared(deref(y).deref()));
    let assign = mir.assign(bb0, deref(x), Rvalue::Use(mv(local(t))));
    mir.finish_unit(bb0);
    let body = mir.finish();

    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0415 lifetime may not live long enough"]
    );
    assert_eq!(
        labels(&diags[0]),
        [(
            assign,
            "requires that the data `*y` points to outlives the data `*x` points to"
        )]
    );
}

// ----------------------------------------------------------------------------------------
// Two-phase borrows (#15): reserved where created, activated by the call that uses them
// ----------------------------------------------------------------------------------------

/// The shape MIR building gives `p.Add(<arg>)` (or `Add(m, <arg>)` for `m: &mut Point`):
/// `_t = &two_phase mut <place>` in `bb0`, then what `between` builds in `bb0` (which may
/// end it and continue in a later block), then `Add(move _t, move _n)`. Returns the
/// builder, the call's block and the span of the call.
struct TwoPhaseCall {
    mir: BodyBuilder,
    p: Local,
    t: Local,
    n: Local,
    bb0: BasicBlock,
    reservation: Span,
}

impl TwoPhaseCall {
    /// `let mut p = Point { .. }; _t = &two_phase mut p;` (`two_phase: false` makes the
    /// borrow an ordinary `&mut p`, as an explicit `&mut p` argument is).
    fn new(fx: &Fixture, is_two_phase: bool) -> Self {
        let mut mir = BodyBuilder::new(fx);
        let p = mir.user("p", fx.point_ty(), Mutability::Mut);
        let t = mir.temp(Ty::mut_ref(fx.point_ty()));
        let n = mir.temp(Ty::I32);
        let bb0 = mir.block();
        mir.live(bb0, p);
        mir.assign(bb0, local(p), point_aggregate(fx));
        mir.live(bb0, t);
        let borrow = if is_two_phase {
            two_phase(local(p))
        } else {
            mutable(local(p))
        };
        let reservation = mir.assign(bb0, local(t), borrow);
        mir.live(bb0, n);
        Self {
            mir,
            p,
            t,
            n,
            bb0,
            reservation,
        }
    }

    /// Ends `bb` with `Add(move _t, move _n)` and the function after it.
    fn finish(mut self, fx: &Fixture, bb: BasicBlock) -> (Body, Span) {
        let next = self.mir.block();
        let call = self.mir.call(
            bb,
            fx.add,
            vec![mv(local(self.t)), copy(local(self.n))],
            local(Local::RETURN),
            next,
        );
        self.mir.finish_unit(next);
        (self.mir.finish(), call)
    }
}

fn x_of(p: Local) -> Place {
    local(p).field(0, Ty::I32)
}

#[test]
fn two_phase_reservation_lets_later_arguments_read() {
    // Rule 1: `p.Add(p.X)`.
    let fx = Fixture::new();
    let mut c = TwoPhaseCall::new(&fx, true);
    let (bb0, n, p) = (c.bb0, c.n, c.p);
    c.mir.assign(bb0, local(n), use_copy(x_of(p)));
    let (body, _) = c.finish(&fx, bb0);
    fx.assert_clean(&body);
}

#[test]
fn two_phase_reservation_lets_later_arguments_borrow_shared() {
    // Rule 1: `p.Add(p.Get())`, `Get` taking `&self`: a shared borrow of the reserved
    // place, dead by the activation.
    let fx = Fixture::new();
    let mut c = TwoPhaseCall::new(&fx, true);
    let (bb0, n, p) = (c.bb0, c.n, c.p);
    let s = c.mir.temp(Ty::shared_ref(fx.point_ty()));
    let s_x = c.mir.temp(Ty::shared_ref(Ty::I32));
    let bb1 = c.mir.block();
    c.mir.assign(bb0, local(s), shared(local(p)));
    c.mir
        .call(bb0, fx.first, vec![copy(local(s))], local(s_x), bb1);
    c.mir.assign(bb1, local(n), use_copy(deref(s_x)));
    let (body, _) = c.finish(&fx, bb1);
    fx.assert_clean(&body);
}

#[test]
fn explicit_mut_borrow_is_not_two_phase() {
    // Rule 3: `Point::Add(&mut p, p.X)`.
    let fx = Fixture::new();
    let mut c = TwoPhaseCall::new(&fx, false);
    let (bb0, n, p) = (c.bb0, c.n, c.p);
    let read = c.mir.assign(bb0, local(n), use_copy(x_of(p)));
    let reservation = c.reservation;
    let (body, call) = c.finish(&fx, bb0);
    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0411 cannot use `p.X` because it was mutably borrowed"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (read, "use of borrowed `p`"),
            (reservation, "`p` is borrowed here"),
            (call, "borrow later used here"),
        ]
    );
}

#[test]
fn two_phase_reservation_rejects_a_write() {
    // Rule 4: `p.Add({ p.X = 5; 2 })`.
    let fx = Fixture::new();
    let mut c = TwoPhaseCall::new(&fx, true);
    let (bb0, n, p) = (c.bb0, c.n, c.p);
    let write = c.mir.assign(bb0, x_of(p), use_int(5));
    c.mir.assign(bb0, local(n), use_int(2));
    let reservation = c.reservation;
    let (body, call) = c.finish(&fx, bb0);
    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0410 cannot assign to `p.X` because it is borrowed"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (write, "assignment to borrowed `p.X` occurs here"),
            (reservation, "`p` is borrowed here"),
            (call, "borrow later used here"),
        ]
    );
}

#[test]
fn two_phase_reservation_rejects_a_move() {
    // Rule 4: a later argument moving the reserved place.
    let fx = Fixture::new();
    let mut c = TwoPhaseCall::new(&fx, true);
    let (bb0, n, p) = (c.bb0, c.n, c.p);
    let q = c.mir.temp(fx.point_ty());
    let moved = c.mir.assign(bb0, local(q), Rvalue::Use(mv(local(p))));
    c.mir.assign(bb0, local(n), use_int(2));
    let (body, _) = c.finish(&fx, bb0);
    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0412 cannot move out of `p` because it is borrowed"]
    );
    assert_eq!(diags[0].labels[0].span, moved);
}

#[test]
fn second_reservation_of_a_reserved_place_is_reported_once() {
    // Rule 4: `p.Add(p.Bump())`, both receivers two-phase. The inner reservation conflicts
    // with the outer one; so does its activation, which is not reported again.
    let fx = Fixture::new();
    let mut c = TwoPhaseCall::new(&fx, true);
    let (bb0, n, p) = (c.bb0, c.n, c.p);
    let u = c.mir.temp(Ty::mut_ref(fx.point_ty()));
    let bb1 = c.mir.block();
    let inner = c.mir.assign(bb0, local(u), two_phase(local(p)));
    let one = c.mir.temp(Ty::I32);
    c.mir.assign(bb0, local(one), use_int(1));
    c.mir.call(
        bb0,
        fx.add,
        vec![mv(local(u)), copy(local(one))],
        local(Local::RETURN),
        bb1,
    );
    c.mir.assign(bb1, local(n), use_int(2));
    let reservation = c.reservation;
    let (body, _) = c.finish(&fx, bb1);
    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0409 cannot borrow `p` as mutable more than once at a time"]
    );
    assert_eq!(
        labels(&diags[0])[..2],
        [
            (inner, "second mutable borrow occurs here"),
            (reservation, "first mutable borrow occurs here"),
        ]
    );
}

#[test]
fn reservation_conflicts_with_a_live_mutable_borrow() {
    // `let m = &mut p; p.Add(1); m.X = 2;`: the reservation is a mutable borrow's start.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", fx.point_ty(), Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(fx.point_ty()), Mutability::Not);
    let t = mir.temp(Ty::mut_ref(fx.point_ty()));
    let bb0 = mir.block();
    let bb1 = mir.block();
    mir.assign(bb0, local(p), point_aggregate(&fx));
    mir.assign(bb0, local(m), mutable(local(p)));
    let reservation = mir.assign(bb0, local(t), two_phase(local(p)));
    mir.call(
        bb0,
        fx.add,
        vec![mv(local(t)), int(1)],
        local(Local::RETURN),
        bb1,
    );
    mir.assign(bb1, deref(m).field(0, Ty::I32), use_int(2));
    mir.finish_unit(bb1);
    let body = mir.finish();
    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0409 cannot borrow `p` as mutable more than once at a time"]
    );
    assert_eq!(diags[0].labels[0].span, reservation);
}

#[test]
fn activation_conflicts_with_a_shared_borrow_passed_to_the_call() {
    // Rule 5: `p.AddFrom(&p)`.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", fx.point_ty(), Mutability::Mut);
    let t = mir.temp(Ty::mut_ref(fx.point_ty()));
    let a = mir.temp(Ty::shared_ref(fx.point_ty()));
    let bb0 = mir.block();
    let bb1 = mir.block();
    mir.assign(bb0, local(p), point_aggregate(&fx));
    mir.assign(bb0, local(t), two_phase(local(p)));
    let shared_borrow = mir.assign(bb0, local(a), shared(local(p)));
    let call = mir.call(
        bb0,
        fx.add_from,
        vec![mv(local(t)), copy(local(a))],
        local(Local::RETURN),
        bb1,
    );
    mir.finish_unit(bb1);
    let body = mir.finish();
    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0408 cannot borrow `p` as mutable because it is also borrowed as immutable"]
    );
    assert_eq!(
        labels(&diags[0])[..2],
        [
            (call, "mutable borrow occurs here"),
            (shared_borrow, "immutable borrow occurs here"),
        ]
    );
}

/// `let s = &p; p.Add((*s).X); [if used_after { (*s).Y }]`: rule 6.
fn shared_borrow_before_reservation(used_after: bool) -> (Fixture, Body, Span, Span) {
    let fx = Fixture::new();
    let mut call_mir = TwoPhaseCall::new(&fx, true);
    let (bb0, n, p) = (call_mir.bb0, call_mir.n, call_mir.p);
    let shared_ref = call_mir
        .mir
        .user("s", Ty::shared_ref(fx.point_ty()), Mutability::Not);
    // The shared borrow comes first: move the reservation after it.
    let statements = &mut call_mir.mir.body.blocks[bb0.index()].statements;
    let reservation = statements.remove(3);
    let shared_span = Span::new(FileId(0), 1, 2);
    statements.push(Statement {
        kind: StatementKind::Assign(local(shared_ref), shared(local(p))),
        span: shared_span,
    });
    statements.push(reservation);
    call_mir
        .mir
        .assign(bb0, local(n), use_copy(deref(shared_ref).field(0, Ty::I32)));
    let next = call_mir.mir.block();
    let call = call_mir.mir.call(
        bb0,
        fx.add,
        vec![mv(local(call_mir.t)), copy(local(n))],
        local(Local::RETURN),
        next,
    );
    if used_after {
        let later = call_mir.mir.temp(Ty::I32);
        call_mir.mir.assign(
            next,
            local(later),
            use_copy(deref(shared_ref).field(1, Ty::I32)),
        );
    }
    call_mir.mir.finish_unit(next);
    (fx, call_mir.mir.finish(), shared_span, call)
}

#[test]
fn shared_borrow_before_the_reservation_dead_at_activation_is_fine() {
    let (fx, body, _, _) = shared_borrow_before_reservation(false);
    fx.assert_clean(&body);
}

#[test]
fn shared_borrow_before_the_reservation_live_after_activation() {
    let (fx, body, shared_span, call) = shared_borrow_before_reservation(true);
    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0408 cannot borrow `p` as mutable because it is also borrowed as immutable"]
    );
    assert_eq!(
        labels(&diags[0])[..2],
        [
            (call, "mutable borrow occurs here"),
            (shared_span, "immutable borrow occurs here"),
        ]
    );
}

#[test]
fn two_phase_reservation_spans_blocks() {
    // `p.Add(if c { p.X } else { p.Y })`: the reads are in blocks the reservation
    // dominates and the activation does not.
    let fx = Fixture::new();
    let mut c = TwoPhaseCall::new(&fx, true);
    let (bb0, n, p) = (c.bb0, c.n, c.p);
    let then = c.mir.block();
    let els = c.mir.block();
    let join = c.mir.block();
    c.mir.terminate(
        bb0,
        TerminatorKind::SwitchInt {
            discr: Operand::Constant(Constant {
                ty: Ty::BOOL,
                value: ConstValue::Bool(true),
                span: Span::new(FileId(0), 0, 0),
            }),
            targets: vec![(0, els)],
            otherwise: then,
        },
    );
    c.mir.assign(then, local(n), use_copy(x_of(p)));
    c.mir.goto(then, join);
    c.mir
        .assign(els, local(n), use_copy(local(p).field(1, Ty::I32)));
    c.mir.goto(els, join);
    let (body, _) = c.finish(&fx, join);
    fx.assert_clean(&body);
}

/// `let r = p.XMut(); <read p.X>; *r = 1;` with the receiver two-phase: after its
/// activation the loan is an ordinary mutable one, kept alive by `r`.
fn activated_then_read(read_before_last_use: bool) -> (Fixture, Body) {
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", fx.point_ty(), Mutability::Mut);
    let t = mir.temp(Ty::mut_ref(fx.point_ty()));
    let r = mir.user("r", Ty::mut_ref(Ty::I32), Mutability::Not);
    let n = mir.user("n", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    let bb1 = mir.block();
    mir.assign(bb0, local(p), point_aggregate(&fx));
    mir.assign(bb0, local(t), two_phase(local(p)));
    mir.call(bb0, fx.x_mut, vec![mv(local(t))], local(r), bb1);
    if read_before_last_use {
        mir.assign(bb1, local(n), use_copy(local(p).field(1, Ty::I32)));
        mir.assign(bb1, deref(r), use_int(1));
    } else {
        mir.assign(bb1, deref(r), use_int(1));
        mir.assign(bb1, local(n), use_copy(local(p).field(1, Ty::I32)));
    }
    mir.finish_unit(bb1);
    (fx, mir.finish())
}

#[test]
fn two_phase_borrow_is_active_after_its_activation() {
    let (fx, body) = activated_then_read(true);
    assert_eq!(
        fx.messages(&body),
        ["E0411 cannot use `p.Y` because it was mutably borrowed"]
    );
    let (fx, body) = activated_then_read(false);
    fx.assert_clean(&body);
}

#[test]
fn two_phase_borrow_without_a_single_use_is_an_ordinary_borrow() {
    // A two-phase borrow used more than once (two writes through it) has no single use to
    // activate it, so it is checked as a plain `&mut`: a later read of the place conflicts
    // while the reference is live. (One used nowhere is never activated, #177:
    // `two_phase_borrow_never_used_stays_reserved`.)
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", fx.point_ty(), Mutability::Mut);
    let t = mir.user("t", Ty::mut_ref(fx.point_ty()), Mutability::Not);
    let n = mir.temp(Ty::I32);
    let bb0 = mir.block();
    mir.assign(bb0, local(p), point_aggregate(&fx));
    mir.assign(bb0, local(t), two_phase(local(p)));
    mir.assign(bb0, local(n), use_copy(x_of(p)));
    mir.assign(bb0, deref(t).field(0, Ty::I32), use_int(1));
    mir.assign(bb0, deref(t).field(1, Ty::I32), use_int(2));
    mir.finish_unit(bb0);
    let body = mir.finish();
    assert_eq!(
        fx.messages(&body),
        ["E0411 cannot use `p.X` because it was mutably borrowed"]
    );
}

#[test]
fn two_phase_borrow_never_used_stays_reserved() {
    // `let s = &p; p.Push({ let y = s.X; Panic(..) })`: an argument after the reservation
    // diverged, so the call that would activate it was never built (#177). The borrow is
    // only reserved, which a live shared borrow of the place tolerates (rustc's
    // `TwoPhaseActivation::NotActivated`); an ordinary `&mut` would conflict with it.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", fx.point_ty(), Mutability::Mut);
    let s = mir.user("s", Ty::shared_ref(fx.point_ty()), Mutability::Not);
    let t = mir.temp(Ty::mut_ref(fx.point_ty()));
    let n = mir.temp(Ty::I32);
    let bb0 = mir.block();
    mir.assign(bb0, local(p), point_aggregate(&fx));
    mir.assign(bb0, local(s), shared(local(p)));
    mir.assign(bb0, local(t), two_phase(local(p)));
    mir.assign(bb0, local(n), use_copy(deref(s).field(0, Ty::I32)));
    mir.finish_unit(bb0);
    let body = mir.finish();
    assert!(fx.messages(&body).is_empty(), "{:?}", fx.messages(&body));
}

// ----------------------------------------------------------------------------------------
// Elision from `&self` (#7)
// ----------------------------------------------------------------------------------------

/// `let r = p.Pick(&q); <write>; let u = *r;` where `Pick(&self, other: &Point) -> &i32`.
fn pick_then_write(write_p: bool) -> (Fixture, Body) {
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", fx.point_ty(), Mutability::Mut);
    let q = mir.user("q", fx.point_ty(), Mutability::Mut);
    let self_ref = mir.temp(Ty::shared_ref(fx.point_ty()));
    let other_ref = mir.temp(Ty::shared_ref(fx.point_ty()));
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Not);
    let value = mir.user("u", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    let bb1 = mir.block();
    mir.assign(bb0, local(p), point_aggregate(&fx));
    mir.assign(bb0, local(q), point_aggregate(&fx));
    mir.assign(bb0, local(self_ref), shared(local(p)));
    mir.assign(bb0, local(other_ref), shared(local(q)));
    mir.call(
        bb0,
        fx.pick,
        vec![copy(local(self_ref)), copy(local(other_ref))],
        local(r),
        bb1,
    );
    let written = if write_p { p } else { q };
    mir.assign(bb1, x_of(written), use_int(5));
    mir.assign(bb1, local(value), use_copy(deref(r)));
    mir.finish_unit(bb1);
    (fx, mir.finish())
}

#[test]
fn method_result_borrows_self_only() {
    // `fn Pick(&self, other: &Point) -> &i32` has the elided output lifetime of `self`
    // (no E0416), so `q` is free again after the call while `p` is still borrowed.
    let (fx, body) = pick_then_write(false);
    fx.assert_clean(&body);
    let mut sink = DiagnosticSink::new();
    check_signatures(&fx.resolve, &fx.typeck, &mut sink);
    let pick = fx.resolve.def(fx.pick).span;
    // `Two` is unelidable on purpose; `Pick` is fine.
    assert!(
        sink.diagnostics()
            .iter()
            .all(|d| d.labels.iter().all(|l| l.span != pick)),
        "{:?}",
        sink.diagnostics()
    );
    assert_eq!(sink.diagnostics().len(), 1);
    let (fx, body) = pick_then_write(true);
    assert_eq!(
        fx.messages(&body),
        ["E0410 cannot assign to `p.X` because it is borrowed"]
    );
}

// ----------------------------------------------------------------------------------------
// `let _ = place;` (#37): a mention is a liveness use, not an access
// ----------------------------------------------------------------------------------------

/// `let r = &x; [mention]; x = 2; [mention]`, mentioning `*r` (`deref_r`) or `r` before
/// or after the write.
fn mention_around_write(after: bool, deref_r: bool) -> (Fixture, Body) {
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(r), shared(local(x)));
    let mentioned = if deref_r { deref(r) } else { local(r) };
    if !after {
        mir.stmt(bb0, StatementKind::PlaceMention(mentioned.clone()));
    }
    mir.assign(bb0, local(x), use_int(2));
    if after {
        mir.stmt(bb0, StatementKind::PlaceMention(mentioned));
    }
    mir.finish_unit(bb0);
    (fx, mir.finish())
}

#[test]
fn place_mention_keeps_a_borrow_live() {
    for deref_r in [false, true] {
        let (fx, body) = mention_around_write(true, deref_r);
        assert_eq!(
            fx.messages(&body),
            ["E0410 cannot assign to `x` because it is borrowed"],
            "deref: {deref_r}"
        );
        let (fx, body) = mention_around_write(false, deref_r);
        fx.assert_clean(&body);
    }
}

#[test]
fn place_mention_of_a_mutably_borrowed_place_is_not_an_access() {
    // let m = &mut x; let _ = x; *m = 2;
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let x = mir.user("x", Ty::I32, Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(Ty::I32), Mutability::Not);
    let bb0 = mir.block();
    mir.assign(bb0, local(x), use_int(1));
    mir.assign(bb0, local(m), mutable(local(x)));
    mir.stmt(bb0, StatementKind::PlaceMention(local(x)));
    mir.assign(bb0, deref(m), use_int(2));
    mir.finish_unit(bb0);
    fx.assert_clean(&mir.finish());
}

#[test]
fn array_bounds_check_conflicts_with_no_loan() {
    // let m = &mut a; let _ = a[i]; (*m)[i] = 2;  -- rustc's `FakeRead(ForIndex, a)` is
    // checked for moves and initialisation only (decision 96).
    let fx = Fixture::new();
    let array = Ty::Array(Box::new(Ty::I32), 2);
    let mut mir = BodyBuilder::new(&fx);
    let a = mir.user("a", array.clone(), Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(array), Mutability::Not);
    let i = mir.temp(Ty::Prim(PrimTy::Usize));
    let bb0 = mir.block();
    mir.assign(
        bb0,
        local(a),
        Rvalue::Aggregate(AggregateKind::Array(Ty::I32), vec![int(1), int(2)]),
    );
    mir.assign(bb0, local(i), use_int(0));
    mir.assign(bb0, local(m), mutable(local(a)));
    mir.stmt(
        bb0,
        StatementKind::FakeRead(FakeReadCause::ForIndex, local(a)),
    );
    mir.assign(bb0, deref(m).index(i), use_int(2));
    mir.finish_unit(bb0);
    fx.assert_clean(&mir.finish());
}

#[test]
fn matched_place_read_conflicts_with_no_loan() {
    // let m = &mut a; <no pattern of a match on `a` matched>; *m = ..  -- rustc's
    // `FakeRead(ForMatchedPlace, a)` is checked for moves and initialisation only
    // (decision 106).
    let fx = Fixture::new();
    let array = Ty::Array(Box::new(Ty::I32), 2);
    let mut mir = BodyBuilder::new(&fx);
    let a = mir.user("a", array.clone(), Mutability::Mut);
    let m = mir.user("m", Ty::mut_ref(array), Mutability::Not);
    let i = mir.temp(Ty::Prim(PrimTy::Usize));
    let bb0 = mir.block();
    mir.assign(
        bb0,
        local(a),
        Rvalue::Aggregate(AggregateKind::Array(Ty::I32), vec![int(1), int(2)]),
    );
    mir.assign(bb0, local(i), use_int(0));
    mir.assign(bb0, local(m), mutable(local(a)));
    mir.stmt(
        bb0,
        StatementKind::FakeRead(FakeReadCause::ForMatchedPlace, local(a)),
    );
    mir.assign(bb0, deref(m).index(i), use_int(2));
    mir.finish_unit(bb0);
    fx.assert_clean(&mir.finish());
}

/// `fn F(s: &mut [i32]) { let m = &mut [borrowed]; let _ = (*s)[i]; *m.. = 2; }`, with
/// `borrowed` the slice `*s` (`element: false`) or its element `(*s)[j]`.
fn slice_bounds_check_while_borrowed(element: bool) -> (Fixture, Body, Span, Span, Span) {
    let fx = Fixture::new();
    let slice = Ty::Slice(Box::new(Ty::I32));
    let mut mir = BodyBuilder::new(&fx);
    let s = mir.arg("s", Ty::mut_ref(slice.clone()), Mutability::Not);
    let i = mir.temp(Ty::Prim(PrimTy::Usize));
    let j = mir.temp(Ty::Prim(PrimTy::Usize));
    let (m, borrowed) = if element {
        let m = mir.user("m", Ty::mut_ref(Ty::I32), Mutability::Not);
        (m, deref(s).index(j))
    } else {
        let m = mir.user("m", Ty::mut_ref(slice), Mutability::Not);
        (m, deref(s))
    };
    let bb0 = mir.block();
    mir.assign(bb0, local(i), use_int(0));
    mir.assign(bb0, local(j), use_int(0));
    let borrow = mir.assign(bb0, local(m), mutable(borrowed));
    let mention = mir.stmt(
        bb0,
        StatementKind::FakeRead(FakeReadCause::ForIndex, deref(s)),
    );
    let later = if element {
        mir.assign(bb0, deref(m), use_int(2))
    } else {
        mir.assign(bb0, deref(m).index(i), use_int(2))
    };
    mir.finish_unit(bb0);
    (fx, mir.finish(), borrow, mention, later)
}

#[test]
fn slice_bounds_check_reads_the_length() {
    // A slice's length is read for the bounds check (rustc's `&raw const (fake) *s`): a
    // `&mut *s` that is still live conflicts with it (E0503).
    let (fx, body, borrow, mention, later) = slice_bounds_check_while_borrowed(false);
    let diags = fx.check(&body);
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0411 cannot use `*s` because it was mutably borrowed"]
    );
    assert_eq!(
        labels(&diags[0]),
        [
            (mention, "use of borrowed `*s`"),
            (borrow, "`*s` is borrowed here"),
            (later, "borrow later used here"),
        ]
    );
}

#[test]
fn slice_bounds_check_ignores_a_loan_of_an_element() {
    // let m = &mut (*s)[j]; let _ = (*s)[i]; *m = 2;  -- the length is no part of an
    // element, and the element itself is only mentioned.
    let (fx, body, ..) = slice_bounds_check_while_borrowed(true);
    fx.assert_clean(&body);
}

fn drop_to(mir: &mut BodyBuilder, bb: BasicBlock, place: Place, target: BasicBlock) -> Span {
    mir.terminate(bb, TerminatorKind::Drop { place, target })
}

/// `let g = Guard {..}; let r = &g.Id; drop(g); StorageDead(g); [use *r]`, with `g` a
/// user variable or a temporary.
fn borrow_across_drop(temp: bool, use_after: bool) -> (Fixture, Body, Span, Span) {
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let g = if temp {
        mir.temp(fx.guard_ty())
    } else {
        mir.user("g", fx.guard_ty(), Mutability::Not)
    };
    let r = mir.user("r", Ty::shared_ref(Ty::I32), Mutability::Not);
    let n = mir.user("n", Ty::I32, Mutability::Not);
    let bb0 = mir.block();
    let bb1 = mir.block();
    mir.live(bb0, g);
    mir.assign(bb0, local(g), fx.guard_aggregate());
    let borrow = mir.assign(bb0, local(r), shared(local(g).field(0, Ty::I32)));
    let drop = drop_to(&mut mir, bb0, local(g), bb1);
    mir.dead(bb1, g);
    if use_after {
        mir.assign(bb1, local(n), use_copy(deref(r)));
    }
    mir.finish_unit(bb1);
    (fx, mir.finish(), borrow, drop)
}

#[test]
fn drop_invalidates_the_loans_of_the_dropped_value() {
    let (fx, body, borrow, drop) = borrow_across_drop(false, true);
    let diags = fx.check(&body);
    // One error: the `StorageDead` after the drop does not report the same loan again.
    assert_eq!(
        diags.iter().map(render).collect::<Vec<_>>(),
        ["E0413 `g.Id` does not live long enough"]
    );
    assert_eq!(
        labels(&diags[0])[..2],
        [
            (borrow, "borrowed value does not live long enough"),
            (drop, "`g` dropped here while still borrowed"),
        ]
    );
    let (fx, body, _, _) = borrow_across_drop(false, false);
    fx.assert_clean(&body);
}

#[test]
fn drop_of_a_borrowed_temporary_is_a_temporary_dropped_while_borrowed() {
    let (fx, body, _, _) = borrow_across_drop(true, true);
    assert_eq!(
        fx.messages(&body),
        ["E0413 temporary value dropped while borrowed"]
    );
}

#[test]
fn dropping_a_tuple_does_not_use_its_reference() {
    // let mut x = 1; let t = (&x, Guard {..}); x = 2; drop(t);
    // Drop-liveness: dropping `t` drops the guard and not the reference, so the loan of
    // `x` is dead at `x = 2`. A use of `t` there instead keeps it live.
    for use_t in [false, true] {
        let fx = Fixture::new();
        let mut mir = BodyBuilder::new(&fx);
        let tuple_ty = Ty::Tuple(vec![Ty::shared_ref(Ty::I32), fx.guard_ty()].into());
        let x = mir.user("x", Ty::I32, Mutability::Mut);
        let t = mir.user("t", tuple_ty.clone(), Mutability::Not);
        let rx = mir.temp(Ty::shared_ref(Ty::I32));
        let g = mir.temp(fx.guard_ty());
        let n = mir.user("n", Ty::I32, Mutability::Not);
        let bb0 = mir.block();
        let bb1 = mir.block();
        mir.assign(bb0, local(x), use_int(1));
        mir.assign(bb0, local(rx), shared(local(x)));
        mir.assign(bb0, local(g), fx.guard_aggregate());
        mir.live(bb0, t);
        mir.assign(
            bb0,
            local(t),
            Rvalue::Aggregate(AggregateKind::Tuple, vec![mv(local(rx)), mv(local(g))]),
        );
        mir.assign(bb0, local(x), use_int(2));
        if use_t {
            mir.assign(
                bb0,
                local(n),
                use_copy(local(t).field(1, fx.guard_ty()).field(0, Ty::I32)),
            );
        }
        drop_to(&mut mir, bb0, local(t), bb1);
        mir.dead(bb1, t);
        mir.finish_unit(bb1);
        let body = mir.finish();
        if use_t {
            assert_eq!(
                fx.messages(&body),
                ["E0410 cannot assign to `x` because it is borrowed"]
            );
        } else {
            fx.assert_clean(&body);
        }
    }
}

#[test]
fn drop_conflicts_with_a_live_shared_loan_of_a_field() {
    // let g = Guard {..}; let r = &g.Id; drop(g); use *r -- whatever the loan's kind.
    for mutable_loan in [false, true] {
        let fx = Fixture::new();
        let mut mir = BodyBuilder::new(&fx);
        let g = mir.user("g", fx.guard_ty(), Mutability::Mut);
        let ref_ty = if mutable_loan {
            Ty::mut_ref(Ty::I32)
        } else {
            Ty::shared_ref(Ty::I32)
        };
        let r = mir.user("r", ref_ty, Mutability::Not);
        let n = mir.user("n", Ty::I32, Mutability::Not);
        let bb0 = mir.block();
        let bb1 = mir.block();
        mir.live(bb0, g);
        mir.assign(bb0, local(g), fx.guard_aggregate());
        let field = local(g).field(0, Ty::I32);
        let borrow = if mutable_loan {
            mutable(field)
        } else {
            shared(field)
        };
        mir.assign(bb0, local(r), borrow);
        drop_to(&mut mir, bb0, local(g), bb1);
        mir.assign(bb1, local(n), use_copy(deref(r)));
        mir.dead(bb1, g);
        mir.finish_unit(bb1);
        assert_eq!(
            fx.messages(&mir.finish()),
            ["E0413 `g.Id` does not live long enough"],
            "mutable loan: {mutable_loan}"
        );
    }
}

/// Types related by their `Copy` blocks: `Rel` holds between a type and itself, so
/// copying an `R<&'1 i32, &'2 i32>` or an `H<&'1 i32, &'2 i32>` makes `'1` and `'2` equal.
const COPY_SRC: &str = r"
trait Rel<T> {}

impl<T> Rel<T> for T {}

struct R<A, B> {
    X: A,
    Y: B,
}

impl<A: Rel<B> + Copy, B: Copy> Clone for R<A, B> {
    fn clone(&self) -> Self {
        loop {}
    }
}

impl<A: Rel<B> + Copy, B: Copy> Copy for R<A, B> {}

struct H<A, B> {
    X: A,
    Y: B,
}

impl<A: Copy> Clone for H<A, A> {
    fn clone(&self) -> Self {
        loop {}
    }
}

impl<A: Copy> Copy for H<A, A> {}

struct K<A, B> {
    X: A,
    Y: B,
}

impl<A: Copy, B: Copy> Clone for K<A, B> {
    fn clone(&self) -> Self {
        loop {}
    }
}

impl<A: Copy, B: Copy> Copy for K<A, B> {}

#[derive(Clone, Copy)]
struct G<T> {
    V: T,
}

impl<T> G<T>
where
    Self: Copy,
{
    fn Bounded(self) {}
}

struct N<T> {
    V: T,
}

fn Main() {}
";

/// The front end's results for [`COPY_SRC`] and its instance types.
struct CopyTypes {
    resolve: ResolveResults,
    typeck: TypeckResults,
}

impl CopyTypes {
    fn new() -> Self {
        let mut sink = DiagnosticSink::new();
        let mut ast = sabiko_parser::parse_file(FileId(0), COPY_SRC, &mut sink);
        let resolve = sabiko_resolve::resolve(&mut ast, &mut sink);
        let typeck = sabiko_types::typeck(&ast, &resolve, &mut sink);
        assert!(!sink.has_errors(), "{:?}", sink.diagnostics());
        Self { resolve, typeck }
    }

    fn def(&self, kind: DefKind, name: &str) -> DefId {
        self.resolve
            .defs_of_kind(kind)
            .find(|&d| self.resolve.def(d).name == name)
            .unwrap_or_else(|| panic!("no {kind:?} named {name}"))
    }

    fn of(&self, name: &str, args: &[Ty]) -> Ty {
        Ty::Adt(self.def(DefKind::Struct, name), args.into())
    }

    fn links(&self, ty: &Ty) -> Result<Vec<(usize, usize)>, String> {
        copy_region_links(&self.typeck.items, ty, &[])
    }
}

#[test]
fn copying_relates_the_origins_the_copy_blocks_relate() {
    let tys = CopyTypes::new();
    let r = || Ty::shared_ref(Ty::I32);
    let pair = |a: Ty, b: Ty| Ty::Tuple(Box::new(vec![a, b]));
    let rel = tys.of("R", &[r(), r()]);
    for (ty, links) in [
        (rel.clone(), vec![(0, 1)]),
        (tys.of("H", &[r(), r()]), vec![(0, 1)]),
        // The parts keep their own places, whatever holds them.
        (pair(r(), rel.clone()), vec![(1, 2)]),
        (tys.of("G", &[pair(rel.clone(), r())]), vec![(0, 1)]),
        (tys.of("K", &[r(), rel.clone()]), vec![(1, 2)]),
        (Ty::Array(Box::new(rel.clone()), 3), vec![(0, 1)]),
        // Both arguments and the parts of each: one class of four.
        (
            tys.of("R", &[rel.clone(), rel.clone()]),
            vec![(0, 1), (0, 2), (0, 3)],
        ),
        // Two instances side by side are two classes.
        (
            tys.of("K", &[rel.clone(), rel.clone()]),
            vec![(0, 1), (2, 3)],
        ),
        // `A: Rel<B>` relates the pairs element by element.
        (
            tys.of("R", &[pair(r(), r()), pair(r(), r())]),
            vec![(0, 2), (1, 3)],
        ),
        // Nothing relates two parameters here, a reference is `Copy` whatever it refers
        // to, and there is nothing to relate without references.
        (tys.of("K", &[r(), r()]), vec![]),
        (tys.of("G", &[pair(r(), r())]), vec![]),
        (Ty::shared_ref(rel), vec![]),
        (tys.of("R", &[Ty::I32, Ty::I32]), vec![]),
    ] {
        assert_eq!(tys.links(&ty), Ok(links), "{}", ty.display(&tys.resolve));
    }
    // A type that is not `Copy` has no proof to follow: an error, never "no relation".
    let err = tys.links(&tys.of("N", &[r()])).expect_err("not Copy");
    assert!(err.contains("no `impl` block proves"), "{err}");
}

/// In a block of `G<T>` with `Self: Copy`, that bound proves `G<T>: Copy` although `T: Copy`,
/// which the derived block asks for, does not hold. What it does not prove is still followed.
#[test]
fn a_bound_in_scope_proves_copy_and_relates_nothing() {
    let tys = CopyTypes::new();
    let items = &tys.typeck.items;
    let r = || Ty::shared_ref(Ty::I32);
    let rel = tys.of("R", &[r(), r()]);
    let bounded = tys.def(DefKind::Fn, "Bounded");
    let own = items.fn_sig(bounded).inputs[0].clone();
    let env = items.param_env(bounded);
    for (ty, links) in [
        (own.clone(), vec![]),
        (Ty::Tuple(Box::new(vec![own.clone(), r(), r()])), vec![]),
        (
            Ty::Tuple(Box::new(vec![r(), own.clone(), rel.clone()])),
            vec![(1, 2)],
        ),
        (tys.of("G", &[rel]), vec![(0, 1)]),
    ] {
        assert_eq!(copy_region_links(items, &ty, env), Ok(links));
    }
    let err = tys.links(&own).expect_err("no bound in scope");
    assert!(err.contains("no `impl` block proves"), "{err}");
}

/// Where a value of type `R<&i32, &i32>` is before `q` is read out of `s`.
#[derive(Clone, Copy, Debug)]
enum Source {
    User,
    /// The temporary an expression was evaluated into: rustc's MIR moves out of it.
    Temp,
    /// A temporary a pattern is matched against, which the pattern copies out of.
    MatchedTemp,
    Repeat(u64),
    /// A field of a temporary.
    Field,
    /// Through a reference in a field; `q` is read out of the referent.
    RefInField(Mutability),
}

#[test]
fn a_copy_of_a_place_relates_origins_and_the_read_of_a_temporary_does_not() {
    let tys = CopyTypes::new();
    let int_ref = Ty::shared_ref(Ty::I32);
    let rel = tys.of("R", &[int_ref.clone(), int_ref.clone()]);
    let rel_def = tys.def(DefKind::Struct, "R");
    for (source, related) in [
        (Source::User, true),
        (Source::Temp, false),
        (Source::MatchedTemp, true),
        (Source::Repeat(1), false),
        (Source::Repeat(2), true),
        (Source::Field, true),
        (Source::RefInField(Mutability::Mut), true),
        (Source::RefInField(Mutability::Not), false),
    ] {
        // a = 1; b = 2; from = R { X: &a, Y: &b }; s = copy from (or [copy from; n], or
        // copy *(&mut from,).0); q = s.Y (or from.Y); a = 3; n = *q
        let mut mir = BodyBuilder::for_fn(tys.def(DefKind::Fn, "Main"), "Main", Ty::Unit);
        let a = mir.user("a", Ty::I32, Mutability::Mut);
        let b = mir.user("b", Ty::I32, Mutability::Not);
        let from = match source {
            Source::User => mir.user("r", rel.clone(), Mutability::Not),
            _ => mir.temp(rel.clone()),
        };
        let held = match source {
            Source::RefInField(Mutability::Mut) => Ty::mut_ref(rel.clone()),
            Source::RefInField(Mutability::Not) => Ty::shared_ref(rel.clone()),
            _ => rel.clone(),
        };
        let holder = mir.temp(Ty::Tuple(Box::new(vec![held.clone()])));
        let reference = mir.temp(held.clone());
        let (ref_a, ref_b) = (mir.temp(int_ref.clone()), mir.temp(int_ref.clone()));
        let s_ty = match source {
            Source::Repeat(n) => Ty::Array(Box::new(rel.clone()), n),
            _ => rel.clone(),
        };
        let s = mir.user("s", s_ty, Mutability::Not);
        let q = mir.user("q", int_ref.clone(), Mutability::Not);
        let (index, read) = (mir.temp(Ty::Prim(PrimTy::Usize)), mir.temp(Ty::I32));
        let bb = mir.block();
        mir.assign(bb, local(a), Rvalue::Use(int(1)));
        mir.assign(bb, local(b), Rvalue::Use(int(2)));
        mir.assign(bb, local(ref_a), shared(local(a)));
        mir.assign(bb, local(ref_b), shared(local(b)));
        mir.assign(
            bb,
            local(from),
            Rvalue::Aggregate(
                AggregateKind::Adt(
                    rel_def,
                    Box::<[Ty]>::from([int_ref.clone(), int_ref.clone()]).into(),
                ),
                vec![Operand::Copy(local(ref_a)), Operand::Copy(local(ref_b))],
            ),
        );
        if let Source::MatchedTemp = source {
            mir.stmt(bb, StatementKind::PlaceMention(local(from)));
        }
        let copied = Operand::Copy(match source {
            Source::Field => {
                let tuple =
                    Rvalue::Aggregate(AggregateKind::Tuple, vec![Operand::Copy(local(from))]);
                mir.assign(bb, local(holder), tuple);
                local(holder).field(0, held)
            }
            Source::RefInField(mutability) => {
                let borrow = match mutability {
                    Mutability::Mut => mutable(local(from)),
                    Mutability::Not => shared(local(from)),
                };
                mir.assign(bb, local(reference), borrow);
                let tuple =
                    Rvalue::Aggregate(AggregateKind::Tuple, vec![Operand::Move(local(reference))]);
                mir.assign(bb, local(holder), tuple);
                local(holder).field(0, held).deref()
            }
            _ => local(from),
        });
        let part = if let Source::Repeat(count) = source {
            mir.assign(bb, local(s), Rvalue::Repeat(copied, count));
            local(s).index(index)
        } else {
            mir.assign(bb, local(s), Rvalue::Use(copied));
            local(match source {
                Source::RefInField(_) => from,
                _ => s,
            })
        };
        mir.assign(bb, local(q), use_copy(part.field(1, int_ref.clone())));
        mir.assign(bb, local(a), Rvalue::Use(int(3)));
        mir.assign(bb, local(read), use_copy(deref(q)));
        mir.finish_unit(bb);
        let mut sink = DiagnosticSink::new();
        check_loans(&mir.finish(), &tys.resolve, &tys.typeck, &mut sink);
        let messages: Vec<String> = sink.into_vec().iter().map(render).collect();
        let expected: &[&str] = if related {
            &["E0410 cannot assign to `a` because it is borrowed"]
        } else {
            &[]
        };
        assert_eq!(messages, expected, "{source:?}");
    }
}

type Links = Vec<(Origin, Origin)>;

/// `bound_region_links` for the call `G::<B<&i32>, &i32>` of `fn G<X: L{n}<T>, T>`, with
/// `impl<T> L0<T> for B<T>` and `impl<T, U: L{i-1}<T>> L{i}<T> for U` up to `n`: the
/// bound is proved through `n + 1` blocks, the last of which names `T` twice. The program
/// is only type-checked (rustc's E0275 from `n == DEPTH_LIMIT` on), so the borrow
/// checker's own depth limit can be reached. The call passes `regions` region types for
/// its two generic arguments.
fn chain_links(n: usize, regions: usize) -> Result<Links, String> {
    let mut src = String::from(
        "struct B<T> {\n    T: T,\n}\n\ntrait L0<T> {}\n\nimpl<T> L0<T> for B<T> {}\n",
    );
    for i in 1..=n {
        let _ = write!(
            src,
            "\ntrait L{i}<T> {{}}\n\nimpl<T, U: L{}<T>> L{i}<T> for U {{}}\n",
            i - 1
        );
    }
    let _ = write!(src, "\nfn G<X: L{n}<T>, T>(x: X, t: T) {{}}\n");
    let mut sink = DiagnosticSink::new();
    let mut ast = sabiko_parser::parse_file(FileId(0), &src, &mut sink);
    let resolve = sabiko_resolve::resolve(&mut ast, &mut sink);
    let typeck = sabiko_types::typeck(&ast, &resolve, &mut sink);
    let def = |kind: DefKind, name: &str| {
        resolve
            .defs_of_kind(kind)
            .find(|&d| resolve.def(d).name == name)
            .unwrap_or_else(|| panic!("no {kind:?} named {name}"))
    };
    let g = def(DefKind::Fn, "G");
    let b = def(DefKind::Struct, "B");
    let items = &typeck.items;
    let args = [
        Ty::Adt(b, Box::new([Ty::shared_ref(Ty::I32)])),
        Ty::shared_ref(Ty::I32),
    ];
    let mut supply = OriginSupply::default();
    let generic_regions: Vec<RegionTy> = args
        .iter()
        .take(regions)
        .map(|t| RegionTy::fresh(t, items, &mut supply))
        .collect();
    bound_region_links(
        items,
        &items.fn_sig(g).generics,
        items.param_env(g),
        &args,
        &generic_regions,
        &[],
    )
}

#[test]
fn bound_links_follow_a_proof_up_to_the_recursion_limit() {
    let limit = sabiko_types::traits::DEPTH_LIMIT;
    // `L0`'s block names `T` in `B<T>` and in `L0<T>`: the two references are related,
    // however many blanket blocks lead to it.
    let links = chain_links(limit - 1, 2).expect("a proof as deep as the type checker's");
    assert_eq!(links.len(), 1, "{links:?}");
    // One block deeper is past the depth the type checker stops at (E0275): an internal
    // error, never a proof cut short that relates less.
    let err = chain_links(limit, 2).expect_err("a proof past the recursion limit");
    assert!(err.contains("deeper than the recursion limit"), "{err}");
}

#[test]
fn bound_links_reject_generic_arguments_without_their_region_types() {
    // Two generic arguments with one region type, or none: an internal error (E0900 at
    // the call), not a relation of whatever the arguments line up with.
    for regions in [0, 1] {
        let err = chain_links(1, regions).expect_err("mismatched generic arguments");
        assert!(err.contains("generic arguments"), "{err}");
    }
}

#[test]
fn types_without_references_have_no_region_structure() {
    // A tuple, an array or a struct of plain values holds no origin: `Other`, as a
    // primitive is, both with fresh origins and with the elided return type's one.
    let fx = Fixture::new();
    let items = &fx.typeck.items;
    let plain = [
        Ty::Tuple(Box::new(vec![Ty::I32, Ty::I32])),
        Ty::Array(Box::new(Ty::I32), 2),
        Ty::adt(fx.point),
    ];
    for ty in &plain {
        let mut supply = OriginSupply::default();
        assert_eq!(
            RegionTy::fresh(ty, items, &mut supply),
            RegionTy::Other,
            "{ty:?}"
        );
        assert_eq!(supply.fresh(), Origin(0), "{ty:?} took an origin");
        assert_eq!(
            RegionTy::uniform(ty, Origin(7), items),
            RegionTy::Other,
            "{ty:?}"
        );
    }
    // With a reference among the elements, a tuple and an array keep their shape.
    let shared = |origin| RegionTy::Ref(Mutability::Not, origin, Box::new(RegionTy::Other));
    let tuple = Ty::Tuple(Box::new(vec![Ty::I32, Ty::shared_ref(Ty::I32)]));
    let expected = RegionTy::Tuple(vec![RegionTy::Other, shared(Origin(0))]);
    let mut supply = OriginSupply::default();
    assert_eq!(RegionTy::fresh(&tuple, items, &mut supply), expected);
    assert_eq!(RegionTy::uniform(&tuple, Origin(0), items), expected);
    let array = Ty::Array(Box::new(Ty::shared_ref(Ty::I32)), 2);
    let expected = RegionTy::Tuple(vec![shared(Origin(0))]);
    let mut supply = OriginSupply::default();
    assert_eq!(RegionTy::fresh(&array, items, &mut supply), expected);
    assert_eq!(RegionTy::uniform(&array, Origin(0), items), expected);
}

#[test]
fn implied_bounds_relate_each_referent_to_its_reference() {
    // `&'0 &'1 i32` implies `'1: '0`, wherever the reference sits: at the top, in a
    // tuple, in a generic argument.
    let src = "struct B<T> {\n    T: T,\n}\n\nfn F(x: &&i32, t: (i32, &&i32), b: B<&&i32>) {}\n";
    let mut sink = DiagnosticSink::new();
    let mut ast = sabiko_parser::parse_file(FileId(0), src, &mut sink);
    let resolve = sabiko_resolve::resolve(&mut ast, &mut sink);
    let typeck = sabiko_types::typeck(&ast, &resolve, &mut sink);
    assert!(!sink.has_errors(), "{:?}", sink.diagnostics());
    let f = resolve
        .defs_of_kind(DefKind::Fn)
        .find(|&d| resolve.def(d).name == "F")
        .unwrap();
    let items = &typeck.items;
    let sig = signature_regions(items.fn_sig(f), items, &mut OriginSupply::default());
    assert_eq!(
        sig.implied_bounds(),
        [
            (Origin(1), Origin(0)),
            (Origin(3), Origin(2)),
            (Origin(5), Origin(4)),
        ]
    );
}

#[test]
fn two_phase_reservation_at_the_start_of_a_block() {
    // `p.Add(p.X)` with the reservation as its block's first statement: the read after it
    // is inside the reservation.
    let fx = Fixture::new();
    let mut mir = BodyBuilder::new(&fx);
    let p = mir.user("p", fx.point_ty(), Mutability::Mut);
    let t = mir.temp(Ty::mut_ref(fx.point_ty()));
    let n = mir.temp(Ty::I32);
    let bb0 = mir.block();
    let bb1 = mir.block();
    let bb2 = mir.block();
    mir.live(bb0, p);
    mir.assign(bb0, local(p), point_aggregate(&fx));
    mir.live(bb0, t);
    mir.live(bb0, n);
    mir.goto(bb0, bb1);
    mir.assign(bb1, local(t), two_phase(local(p)));
    mir.assign(bb1, local(n), use_copy(x_of(p)));
    mir.call(
        bb1,
        fx.add,
        vec![mv(local(t)), copy(local(n))],
        local(Local::RETURN),
        bb2,
    );
    mir.finish_unit(bb2);
    fx.assert_clean(&mir.finish());
}

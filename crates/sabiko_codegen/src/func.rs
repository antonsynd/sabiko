//! Lowering of one MIR body to an IL method.
//!
//! Every MIR statement and terminator is lowered to a short instruction sequence. Places
//! are accessed through their address: `ldloca`/`ldarga` for locals and arguments,
//! `ldflda` for fields (through `Rest` for the elements of a `System.ValueTuple` past the
//! seventh), the pointer value itself for `*r`. Locals of type `()` or `!` get no storage:
//! assignments to them vanish and reads push nothing. A `()` value is stateless, so no
//! `()` is ever loaded or stored, even where it has storage (a parameter, a struct field, a
//! tuple element); where the IL needs one (a call argument, a tuple constructor argument)
//! a default `Sabiko.Runtime.Unit` is pushed instead (decision 52).
//!
//! Single-use locals stay on the evaluation stack (decision 51): a local assigned once
//! and read once (a temporary, usually) is not stored when it is assigned; its value
//! stays on the stack, and when the statement that reads it starts by loading it, the
//! load is dropped and the value is used where it already is. Each such definition is an
//! [`Instr::Def`] placeholder, decided once the method is lowered: nothing (the value was
//! used in place), `stloc` (the reader did not start with it, so it is stored after all,
//! exactly as without the optimisation) or `dup; stloc` (the reader loaded it a second
//! time). Values on the stack are taken in last-in first-out order: `a * b + c * d` keeps
//! both products on the stack for the addition. The stack is otherwise empty between
//! statements, and at a block label unless the block is entered only by falling through
//! from its single predecessor (a call's continuation, say).
//!
//! Cleanup scopes (decision 55): the blocks a cleanup scope with something to drop
//! protects are laid out contiguously, its entry first, as one `.try` region with a
//! `fault` handler that drops what the scope says; nested scopes nest. Control leaves a
//! region only by `leave` (a conditional branch out of one goes through a `leave`
//! trampoline), the stack is empty at region boundaries, and a block inside a region never
//! returns in place. A function whose cleanup scopes drop nothing has no region at all.

use std::fmt::Write as _;

use sabiko_diagnostics::ErrorCode;
use sabiko_mir::{
    AggregateKind, BasicBlock, BinOp, Body, CleanupScope, ConstValue, Constant, Local, LocalDecl,
    LocalKind, Mutability, Operand, Place, PlaceElem, Rvalue, SliceBounds, Statement,
    StatementKind, SubsliceKind, Terminator, TerminatorKind, Ty, UnOp,
};
use sabiko_resolve::{Builtin, DefId, Intrinsic, PrimTy};
use sabiko_span::Span;

use crate::drops::DROP_METHOD;
use crate::types::{self, StackWidth, IS_READONLY_ATTR, STR_SPAN};
use crate::{ConstArray, Cx, RUNTIME_ASSEMBLY};

/// The hidden last parameter of a `#[track_caller]` function: the location of its call,
/// which its panics report (decision 90).
pub(crate) const CALLER_LOCATION: &str = "<caller location>";

/// Where a MIR local lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    Arg(u16),
    Local(u16),
    /// The static field of a constant array ([`constant_locals`]).
    Static(usize),
    /// `()` and `!`: no storage.
    None,
}

/// Emits the method of `body`. What an instance cannot be lowered to is the program's
/// error at the call that reached it ([`Cx::site`]).
pub(crate) fn emit_body(cx: &mut Cx<'_>, body: &Body, out: &mut String) {
    cx.at_site(body.instantiated_at, |cx| emit_method(cx, body, out));
}

/// Emits the class of a constant array (decision 124): the method `Build`, which returns
/// the array, and, for one without references, the field `Value`, which holds it. An array
/// of zeros is the field's initial value, and the `Build` of a large one fills the field.
pub(crate) fn emit_const_array(cx: &mut Cx<'_>, constant: &ConstArray, out: &mut String) {
    let ConstArray {
        value,
        ty,
        class,
        span,
        site,
    } = constant;
    let _ = writeln!(
        out,
        "\n.class private abstract auto ansi sealed beforefieldinit {class} extends [System.Runtime]System.Object\n{{"
    );
    cx.at_site(*site, |cx| {
        let cil = types::cil_type(cx, ty, *span);
        let in_place = !ty.has_ref() && is_large(ty);
        if ty.has_ref() && sabiko_types::byte_size(ty) > MAX_BUILT_BYTES {
            // It cannot be a field, and may not fit on the stack.
            let what = format!("a constant of more than {MAX_BUILT_BYTES} bytes that holds strings");
            cx.unsupported(&what, *span);
            return;
        }
        if !ty.has_ref() {
            let _ = writeln!(out, "  .field assembly static {cil} 'Value'");
            if is_zero(value) {
                return;
            }
            let _ = writeln!(
                out,
                "  .method private hidebysig specialname rtspecialname static void .cctor() cil managed\n  {{\n    .maxstack 1"
            );
            if in_place {
                let _ = writeln!(out, "    call void {class}::'Build'()");
            } else {
                let _ = writeln!(
                    out,
                    "    call {cil} {class}::'Build'()\n    stsfld {cil} {class}::'Value'"
                );
            }
            out.push_str("    ret\n  }\n\n");
        }
        let body = Body {
            def: DefId(0),
            name: "Build".to_owned(),
            instance: Vec::new(),
            instantiated_at: None,
            locals: vec![LocalDecl {
                ty: if in_place { Ty::Unit } else { ty.clone() },
                mutability: Mutability::Mut,
                kind: LocalKind::Return,
                name: None,
                span: *span,
                source: None,
                match_span: None,
            }],
            arg_count: 0,
            blocks: Vec::new(),
            cleanups: Vec::new(),
            ascribed: sabiko_span::fx::HashMap::default(),
            replacements: sabiko_span::fx::HashSet::default(),
            span: *span,
        };
        let mut f = FnCx::new(cx, &body);
        f.in_constant = true;
        if in_place {
            f.fill_field(ty, value, class, *span);
            f.op("ret", 0, 0);
        } else {
            f.build_array(ty, value, *span);
            f.op("ret", 1, 0);
        }
        f.write_method("Build", false, out);
    });
    out.push_str("}\n");
}

/// The most bytes a constant array may take that is built on the stack at each use.
const MAX_BUILT_BYTES: u128 = 1 << 18;

/// Whether a constant of type `ty` is too large to be moved over the stack, which is 1 MiB
/// on some platforms, while it is built.
fn is_large(ty: &Ty) -> bool {
    sabiko_types::byte_size(ty) > 1 << 16
}

/// Whether the bits of a value of the constant are all zero, as `initobj` makes them.
fn is_zero(value: &ConstValue) -> bool {
    match value {
        ConstValue::Int(0)
        | ConstValue::Uint(0)
        | ConstValue::Bool(false)
        | ConstValue::Unit
        | ConstValue::Repeat(_, 0) => true,
        ConstValue::Char(c) => *c == '\0',
        ConstValue::Float(f) => f.to_bits() == 0,
        ConstValue::Tuple(values) => values.iter().all(is_zero),
        ConstValue::Array(values) => values.iter().all(is_zero),
        ConstValue::Repeat(value, _) => is_zero(value),
        _ => false,
    }
}

fn emit_method(cx: &mut Cx<'_>, body: &Body, out: &mut String) {
    let mut f = FnCx::new(cx, body);
    f.assign_slots();
    f.wrap_arguments();
    // The protected regions open around the blocks: the layout makes each contiguous.
    let mut open: Vec<CleanupScope> = Vec::new();
    for i in 0..f.layout.order.len() {
        let bb = f.layout.order[i];
        let want = f.layout.regions[bb.index()].clone();
        let common = open.iter().zip(&want).take_while(|(a, b)| a == b).count();
        while open.len() > common {
            let scope = open.pop().expect("a region is open");
            f.close_region(scope);
        }
        for &scope in &want[common..] {
            f.open_region();
            open.push(scope);
        }
        f.block(bb);
    }
    while let Some(scope) = open.pop() {
        f.close_region(scope);
    }
    // The `drop` of an `impl Drop` (decision 55).
    let symbol;
    let name = if f.cx.resolve.is_drop_fn(body.def) {
        DROP_METHOD
    } else {
        symbol = sabiko_mir::mono::instance_symbol(
            f.cx.resolve,
            &f.cx.typeck.items,
            body.def,
            &body.instance,
        );
        &symbol
    };
    let track_caller = f.cx.resolve.is_track_caller(body.def);
    separate_branches_from_regions(&mut f.code);
    f.write_method(name, track_caller, out);
}

/// Puts a `nop` after each conditional branch whose target is the instruction after it,
/// when two or more protected regions start there. .NET's JIT crashes the process on such a
/// method (seen on .NET 11.0.1), although it is valid and verifies (#334); one region, or
/// an instruction between the two, is fine. `if c {}` before a `let` with several values to
/// drop gives one.
fn separate_branches_from_regions(code: &mut Vec<Instr>) {
    let mut i = 0;
    while i < code.len() {
        if branches_into_nested_regions(&code[i..]) {
            code.insert(
                i + 1,
                Instr::Op {
                    text: "nop".to_owned(),
                    pops: 0,
                    pushes: 0,
                },
            );
        }
        i += 1;
    }
}

/// Whether `code` starts with a conditional branch to its next instruction, the first one
/// of two or more nested `.try` blocks.
fn branches_into_nested_regions(code: &[Instr]) -> bool {
    let Some((
        Instr::Op {
            text, pops: 1.., ..
        },
        rest,
    )) = code.split_first()
    else {
        return false;
    };
    let Some((opcode, target)) = text.split_once(' ') else {
        return false;
    };
    let mut regions = 0;
    for instr in rest {
        match instr {
            Instr::Directive(text) if text == ".try" => regions += 1,
            Instr::Directive(text) if text == "{" => {}
            Instr::Label(label) if label == target => {
                return opcode.starts_with('b') && regions > 1
            }
            Instr::Label(_) => {}
            _ => return false,
        }
    }
    false
}

/// The order blocks are emitted in, and which blocks need a label of their own.
///
/// Blocks are laid out in reverse postorder of a depth-first walk from `bb0`, so every
/// branch goes forward except the back edges of loops: the JIT treats a method with a
/// backward branch as a loop, which sends it to instrumented Tier0 instead of plain Tier0.
/// The walk visits a block's successors in terminator order (a `switchInt`'s `otherwise`
/// last, which places the last unvisited successor right after the block, where it is
/// reached by falling through. A jump to a block that only returns is emitted as the
/// return itself, so such a block is emitted only when a `switchInt` branches to it or a
/// block inside a protected region jumps to it. The blocks of each protected region are
/// then grouped where the region's first block is, keeping reverse postorder within
/// each group: a region's entry dominates its blocks, so it comes first, and the grouping
/// turns no forward edge into a backward one.
struct Layout {
    order: Vec<BasicBlock>,
    /// The block emitted after each block (indexed by block), if any.
    next: Vec<Option<BasicBlock>>,
    /// Blocks with no statements of their own that end in `return`.
    return_only: Vec<bool>,
    /// Blocks that some `switchInt` branches to.
    switch_target: Vec<bool>,
    /// Blocks some block inside a protected region jumps to.
    left_to: Vec<bool>,
    /// The number of control-flow edges into each block.
    preds: Vec<usize>,
    /// The protected regions around each block: its cleanup scopes that drop something,
    /// outermost first.
    regions: Vec<Vec<CleanupScope>>,
}

impl Layout {
    fn new(body: &Body) -> Self {
        let n = body.blocks.len();
        let mut visited = vec![false; n];
        let mut post = Vec::with_capacity(n);
        let mut stack: Vec<(BasicBlock, Vec<BasicBlock>, usize)> = Vec::new();
        if n > 0 {
            visited[0] = true;
            stack.push((
                BasicBlock::START,
                Self::successors(body, BasicBlock::START),
                0,
            ));
        }
        while let Some((bb, succs, i)) = stack.last_mut() {
            if let Some(&s) = succs.get(*i) {
                *i += 1;
                if !visited[s.index()] {
                    visited[s.index()] = true;
                    let next = Self::successors(body, s);
                    stack.push((s, next, 0));
                }
            } else {
                post.push(*bb);
                stack.pop();
            }
        }
        let mut order: Vec<BasicBlock> = post.into_iter().rev().collect();
        // Simplification leaves no unreachable blocks; keep any anyway, at the end.
        order.extend(body.block_ids().filter(|bb| !visited[bb.index()]));
        let regions: Vec<Vec<CleanupScope>> = body
            .block_ids()
            .map(|bb| {
                let mut chain: Vec<CleanupScope> = body
                    .cleanup_chain(bb)
                    .into_iter()
                    .filter(|&scope| !body.cleanup(scope).drops.is_empty())
                    .collect();
                chain.reverse();
                chain
            })
            .collect();
        let order = group_regions(&order, &regions);
        let return_only: Vec<bool> = body
            .blocks
            .iter()
            .map(|data| {
                matches!(data.terminator().kind, TerminatorKind::Return)
                    && data.statements.iter().all(|s| {
                        matches!(
                            s.kind,
                            StatementKind::StorageLive(_)
                                | StatementKind::StorageDead(_)
                                | StatementKind::PlaceMention(_)
                                | StatementKind::FakeRead(..)
                                | StatementKind::Nop
                        )
                    })
            })
            .collect();
        let mut switch_target = vec![false; n];
        let mut left_to = vec![false; n];
        let mut preds = vec![0; n];
        for (b, data) in body.blocks.iter().enumerate() {
            for s in data.terminator().kind.successors() {
                preds[s.index()] += 1;
                if !regions[b].is_empty() {
                    left_to[s.index()] = true;
                }
            }
            if let TerminatorKind::SwitchInt { .. } = &data.terminator().kind {
                for s in data.terminator().kind.successors() {
                    switch_target[s.index()] = true;
                }
            }
        }
        let mut layout = Self {
            order: Vec::new(),
            next: vec![None; n],
            return_only,
            switch_target,
            left_to,
            preds,
            regions,
        };
        // Blocks that are never emitted do not separate their neighbours.
        let emitted: Vec<BasicBlock> = order.into_iter().filter(|&bb| layout.emitted(bb)).collect();
        for pair in emitted.windows(2) {
            layout.next[pair[0].index()] = Some(pair[1]);
        }
        layout.order = emitted;
        layout
    }

    fn successors(body: &Body, bb: BasicBlock) -> Vec<BasicBlock> {
        body.block(bb).terminator().kind.successors()
    }

    /// Whether `bb` gets code of its own: a block that only returns is inlined into the
    /// jumps to it, unless it is the entry, a `switchInt` target or left to from a
    /// protected region (`ret` is not allowed in one).
    fn emitted(&self, bb: BasicBlock) -> bool {
        !self.return_only[bb.index()]
            || bb == BasicBlock::START
            || self.switch_target[bb.index()]
            || self.left_to[bb.index()]
    }

    fn is_next(&self, from: BasicBlock, to: BasicBlock) -> bool {
        self.next[from.index()] == Some(to)
    }

    /// Whether control from `from` to `to` leaves a protected region (`to` is not inside
    /// every region `from` is in): only `leave` may do that.
    fn exits(&self, from: BasicBlock, to: BasicBlock) -> bool {
        let (f, t) = (&self.regions[from.index()], &self.regions[to.index()]);
        !t.starts_with(f)
    }

    /// Whether a jump from `from` to the return-only block `to` may be the return itself.
    fn returns_in_place(&self, from: BasicBlock, to: BasicBlock) -> bool {
        self.return_only[to.index()] && self.regions[from.index()].is_empty()
    }
}

/// `order` with the blocks of each protected region moved together, where the region's
/// first block is, recursively; otherwise in the order given.
fn group_regions(order: &[BasicBlock], regions: &[Vec<CleanupScope>]) -> Vec<BasicBlock> {
    enum Item {
        Block(BasicBlock),
        Region(CleanupScope, Vec<Item>),
    }
    fn flatten(items: Vec<Item>, out: &mut Vec<BasicBlock>) {
        for item in items {
            match item {
                Item::Block(bb) => out.push(bb),
                Item::Region(_, inner) => flatten(inner, out),
            }
        }
    }
    let mut root: Vec<Item> = Vec::new();
    for &bb in order {
        let mut list = &mut root;
        for &scope in &regions[bb.index()] {
            let index = if let Some(i) = list
                .iter()
                .position(|item| matches!(item, Item::Region(s, _) if *s == scope))
            {
                i
            } else {
                list.push(Item::Region(scope, Vec::new()));
                list.len() - 1
            };
            let Item::Region(_, inner) = &mut list[index] else {
                unreachable!("found or pushed a region above")
            };
            list = inner;
        }
        list.push(Item::Block(bb));
    }
    let mut out = Vec::with_capacity(order.len());
    flatten(root, &mut out);
    out
}

struct FnCx<'a, 'b> {
    cx: &'a mut Cx<'b>,
    body: &'a Body,
    slots: Vec<Slot>,
    /// IL locals (CIL type and name), numbered in `.locals init` once the unused ones are
    /// known.
    locals: Vec<(String, String)>,
    code: Vec<Instr>,
    /// The evaluation stack's depth while lowering (values kept on the stack included).
    depth: usize,
    next_label: u32,
    /// Compiler-introduced IL locals that stage struct literals, one per struct type.
    scratch: Vec<(Ty, u16)>,
    layout: Layout,
    /// MIR locals assigned once and read once, by a whole-local operand: their value may
    /// stay on the stack.
    stackable: Vec<bool>,
    /// MIR locals holding a reference that something borrows: their IL local is the
    /// reference's `Ref<T>` wrapper, so the borrow is a pointer to it (decision 64).
    wrapped: Vec<bool>,
    /// Every definition kept on the stack, and what became of it.
    defs: Vec<Def>,
    /// Values on the evaluation stack that are still waiting for their reader, bottom to
    /// top; nothing else is under the current statement's own values.
    pending: Vec<Pending>,
    /// For each IL local, the definition whose value its reader took from the stack: a
    /// second load of the local must find it stored.
    consumed: Vec<Option<usize>>,
    /// While the current statement is taking pending values in order: the index in
    /// `pending` of the first one taken and of the one expected next.
    matching: Option<(usize, usize)>,
    /// `code.len()` when the current statement (or terminator) started; `usize::MAX` once
    /// it has taken values from the stack up to the top, after which it may take no more.
    stmt_start: usize,
    /// Whether an assignment to the return place in the current statement is followed only
    /// by the return, which reads it at once.
    def_returns: bool,
    /// Building a constant array: the arrays in it are built in place unless they are large.
    in_constant: bool,
}

/// One emitted instruction, or a placeholder resolved when the method is written.
#[derive(Debug)]
enum Instr {
    /// An instruction and its stack effect.
    Op {
        text: String,
        pops: usize,
        pushes: usize,
    },
    Label(String),
    /// An exception-handling directive (`.try`, `fault`, a brace): the stack is empty
    /// after it, at the start of a protected region or a handler.
    Directive(String),
    /// `ldloc`, `stloc` or `ldloca` of an IL local, numbered when the method is written.
    Local(LocalOp, u16),
    /// The definition `defs[i]` of a stackable local.
    Def(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalOp {
    Load,
    Store,
    Address,
}

/// A stackable local's definition: its IL local and what its placeholder becomes.
#[derive(Clone, Copy, Debug)]
struct Def {
    local: u16,
    mode: DefMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DefMode {
    /// The value stays on the stack for its reader: nothing is emitted.
    Stack,
    /// `stloc`: the reader loads it from the local.
    Spill,
    /// `dup; stloc`: the reader takes it from the stack and loads it again later.
    DupSpill,
}

/// Where the elements of an array or slice are reachable as a span (see
/// `FnCx::element_span`).
struct ElementSpan {
    slot: Slot,
    elem: Ty,
    /// A `Span<T>`, not a `ReadOnlySpan<T>`.
    mutable: bool,
    /// An array's length, known statically.
    len: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    local: u16,
    def: usize,
}

/// MIR locals whose value may stay on the evaluation stack: user locals and temporaries
/// with storage, assigned exactly once as a whole (not by a struct literal, which is built
/// in place; a tuple is built on the stack by its constructor) and read exactly once by a
/// whole-local operand, never borrowed or projected.
fn stackable_locals(body: &Body) -> Vec<bool> {
    let n = body.locals.len();
    let (mut defs, mut uses, mut other) = (vec![0usize; n], vec![0usize; n], vec![0usize; n]);
    let operand = |op: &Operand, uses: &mut Vec<usize>, other: &mut Vec<usize>| {
        if let Some(p) = op.place() {
            if p.is_local() {
                uses[p.local.index()] += 1;
            } else {
                other[p.local.index()] += 1;
            }
        }
    };
    for data in &body.blocks {
        for stmt in &data.statements {
            let StatementKind::Assign(place, rvalue) = &stmt.kind else {
                continue;
            };
            if let Rvalue::Ref(sabiko_mir::BorrowKind::Fake(_), _) = rvalue {
                // Emits nothing.
                continue;
            }
            // A struct or variant literal is built in its destination (`aggregate`), which
            // never stays on the stack.
            let in_place = matches!(
                rvalue,
                Rvalue::Aggregate(AggregateKind::Adt(..) | AggregateKind::Variant(..), _)
            );
            if place.is_local() && !in_place {
                defs[place.local.index()] += 1;
            } else {
                other[place.local.index()] += 1;
            }
            match rvalue {
                Rvalue::Use(op)
                | Rvalue::UnaryOp(_, op)
                | Rvalue::Cast(op, _)
                | Rvalue::Repeat(op, _)
                | Rvalue::PointerCoercion(op, _) => {
                    operand(op, &mut uses, &mut other);
                }
                Rvalue::BinaryOp(_, l, r) => {
                    operand(l, &mut uses, &mut other);
                    operand(r, &mut uses, &mut other);
                }
                Rvalue::Aggregate(_, ops) => {
                    for op in ops {
                        operand(op, &mut uses, &mut other);
                    }
                }
                // The bounds of a sub-slice are read by its checks and again by the slicing.
                Rvalue::Subslice(base, bounds) => {
                    operand(base, &mut uses, &mut other);
                    for p in bounds.operands().filter_map(Operand::place) {
                        other[p.local.index()] += 1;
                    }
                }
                Rvalue::Ref(_, p) | Rvalue::Discriminant(p) | Rvalue::Len(p) => {
                    other[p.local.index()] += 1;
                }
            }
        }
        match &data.terminator().kind {
            TerminatorKind::SwitchInt { discr, .. } => operand(discr, &mut uses, &mut other),
            TerminatorKind::Call {
                args, destination, ..
            } => {
                for a in args {
                    operand(a, &mut uses, &mut other);
                }
                if destination.is_local() {
                    defs[destination.local.index()] += 1;
                } else {
                    other[destination.local.index()] += 1;
                }
            }
            // A dropped place is borrowed by the drop glue call.
            TerminatorKind::Drop { place, .. } => other[place.local.index()] += 1,
            _ => {}
        }
    }
    // An element's index is read twice (the bounds check, then the element): never kept
    // on the stack.
    body.for_each_place(|p| {
        for l in p.index_locals() {
            other[l.index()] += 1;
        }
    });
    // Cleanup handlers read drop flags and the discriminants guarding a drop, and borrow
    // the places they drop.
    for drop in body.cleanups.iter().flat_map(|c| &c.drops) {
        for local in drop.places().map(|p| p.local).chain(drop.flag) {
            other[local.index()] += 1;
        }
    }
    (0..n)
        .map(|i| {
            let decl = &body.locals[i];
            matches!(decl.kind, LocalKind::User | LocalKind::Temp)
                && !types::has_no_value(&decl.ty)
                && defs[i] == 1
                && uses[i] == 1
                && other[i] == 0
        })
        .collect()
}

/// For each MIR local that only ever holds one constant array and that nothing writes or
/// borrows mutably, the assignment's constant: the local stands for the constant's static
/// field (decision 124), so `T[i]` and `T.len()` copy no array. An array that holds a
/// reference has no such field.
fn constant_locals(body: &Body) -> Vec<Option<&Constant>> {
    let mut found: Vec<Option<&Constant>> = vec![None; body.locals.len()];
    if !body.blocks.iter().any(|data| {
        data.statements.iter().any(|s| {
            matches!(&s.kind, StatementKind::Assign(_, Rvalue::Use(Operand::Constant(c)))
                if matches!(c.ty, Ty::Array(..)))
        })
    }) {
        return found;
    }
    let mut written = vec![0usize; body.locals.len()];
    for data in &body.blocks {
        for stmt in &data.statements {
            let StatementKind::Assign(place, rvalue) = &stmt.kind else {
                continue;
            };
            let local = place.local.index();
            written[local] += 1;
            match rvalue {
                Rvalue::Use(Operand::Constant(c))
                    if place.is_local()
                        && matches!(c.ty, Ty::Array(..))
                        && !c.ty.has_ref()
                        && !types::has_no_value(&c.ty)
                        && matches!(body.locals[local].kind, LocalKind::User | LocalKind::Temp) =>
                {
                    found[local] = Some(c);
                }
                Rvalue::Ref(sabiko_mir::BorrowKind::Mut { .. }, p) => {
                    written[p.local.index()] += 2;
                }
                _ => {}
            }
        }
        match &data.terminator().kind {
            TerminatorKind::Call { destination, .. } => {
                written[destination.local.index()] += 2;
            }
            TerminatorKind::Drop { place, .. } => written[place.local.index()] += 2,
            _ => {}
        }
    }
    for drop in body.cleanups.iter().flat_map(|c| &c.drops) {
        for p in drop.places() {
            written[p.local.index()] += 2;
        }
    }
    for (constant, written) in found.iter_mut().zip(written) {
        if written != 1 {
            *constant = None;
        }
    }
    found
}

/// MIR locals holding a reference lowered to a managed pointer (`&T`, not `&str` or
/// `&[T]`) that some borrow takes the address of (`&r`), a fake borrow aside: such a local
/// is stored in the reference's `Ref<T>` wrapper (decision 64). Other reference locals
/// stay plain managed pointers.
fn wrapped_locals(body: &Body) -> Vec<bool> {
    let mut wrapped = vec![false; body.locals.len()];
    for data in &body.blocks {
        for stmt in &data.statements {
            if let StatementKind::Assign(_, Rvalue::Ref(kind, place)) = &stmt.kind {
                if !matches!(kind, sabiko_mir::BorrowKind::Fake(_))
                    && place.is_local()
                    && Cx::is_byref(&body.local_decl(place.local).ty)
                {
                    wrapped[place.local.index()] = true;
                }
            }
        }
    }
    wrapped
}

impl<'a, 'b> FnCx<'a, 'b> {
    fn new(cx: &'a mut Cx<'b>, body: &'a Body) -> Self {
        FnCx {
            cx,
            body,
            slots: Vec::new(),
            locals: Vec::new(),
            code: Vec::new(),
            depth: 0,
            next_label: 0,
            scratch: Vec::new(),
            layout: Layout::new(body),
            stackable: stackable_locals(body),
            wrapped: wrapped_locals(body),
            defs: Vec::new(),
            pending: Vec::new(),
            consumed: Vec::new(),
            matching: None,
            stmt_start: 0,
            def_returns: false,
            in_constant: false,
        }
    }
}

impl FnCx<'_, '_> {
    // ----------------------------------------------------------------------------------
    // Setup and output
    // ----------------------------------------------------------------------------------

    fn assign_slots(&mut self) {
        let body = self.body;
        let constants = constant_locals(body);
        let mut name_counts = sabiko_span::fx::HashMap::default();
        for decl in &body.locals {
            if let Some(n) = &decl.name {
                *name_counts.entry(n.clone()).or_insert(0usize) += 1;
            }
        }
        // A local nothing writes needs no slot: nothing reads it either (the borrow checker
        // rejects a read of an uninitialised place), so it is one whose assignments are all
        // unreachable and removed (`let a = return 1;`), or the temporary of a fake borrow
        // (of a guard's scrutinee, or the shallow one of a compared reference, a `&&T`),
        // which emits nothing: it only exists for the borrow checker.
        let mut written = vec![false; body.locals.len()];
        for data in &body.blocks {
            for stmt in &data.statements {
                if let StatementKind::Assign(place, rvalue) = &stmt.kind {
                    if !matches!(rvalue, Rvalue::Ref(sabiko_mir::BorrowKind::Fake(_), _)) {
                        written[place.local.index()] = true;
                    }
                }
            }
            if let Some(term) = &data.terminator {
                if let TerminatorKind::Call { destination, .. } = &term.kind {
                    written[destination.local.index()] = true;
                }
            }
        }
        for (i, decl) in body.locals.iter().enumerate() {
            // `()`, `&()`, `!` and `&!` (decisions 32, 44 and 64) have no values to store.
            let elided = types::has_no_value(&decl.ty) || !written[i];
            let name = || match &decl.name {
                Some(n) if name_counts[n] == 1 => n.clone(),
                _ => format!("_{i}"),
            };
            if let Some(c) = constants[i] {
                self.stackable[i] = false;
                let index = self.cx.const_array(&c.ty, &c.value, c.span);
                self.slots.push(Slot::Static(index));
                continue;
            }
            let slot = match decl.kind {
                // A borrowed reference parameter is copied into its wrapper on entry
                // ([`Self::wrap_arguments`]); the wrapper stands for it from then on.
                LocalKind::Arg if self.wrapped[i] => {
                    self.new_wrapper_local(&decl.ty, &name(), decl.span)
                }
                // A `()` parameter is a `Sabiko.Runtime.Unit` (decision 52); nothing reads it.
                LocalKind::Arg => {
                    Slot::Arg(u16::try_from(i - 1).expect("fewer than 2^16 parameters"))
                }
                _ if elided => Slot::None,
                _ if self.wrapped[i] => self.new_wrapper_local(&decl.ty, &name(), decl.span),
                LocalKind::Return | LocalKind::User | LocalKind::Temp => {
                    self.new_local(&decl.ty, &name(), decl.span)
                }
            };
            self.slots.push(slot);
        }
    }

    /// An IL local holding a reference of type `ty` in its `Ref<T>` wrapper.
    fn new_wrapper_local(&mut self, ty: &Ty, name: &str, span: Span) -> Slot {
        let index = u16::try_from(self.locals.len()).expect("fewer than 2^16 locals");
        let cil = types::stored_type(self.cx, ty, span);
        self.locals.push((cil, types::quote(name)));
        self.consumed.push(None);
        Slot::Local(index)
    }

    /// On entry, wraps each borrowed reference parameter into the local that stands for
    /// it (decision 64): `ldarg; newobj Ref<T>::.ctor(!0&); stloc`.
    fn wrap_arguments(&mut self) {
        let body = self.body;
        for (i, local) in body.args().enumerate() {
            if let Slot::Local(wrapper) = self.slots[local.index()] {
                let ty = body.local_decl(local).ty.clone();
                self.ldarg(u16::try_from(i).expect("fewer than 2^16 parameters"));
                self.wrap(&ty, body.span);
                self.stloc(wrapper);
            }
        }
    }

    fn new_local(&mut self, ty: &Ty, name: &str, span: Span) -> Slot {
        let index = u16::try_from(self.locals.len()).expect("fewer than 2^16 locals");
        let cil = types::cil_type(self.cx, ty, span);
        self.locals.push((cil, types::quote(name)));
        self.consumed.push(None);
        Slot::Local(index)
    }

    /// A staging local for struct literals of type `ty`, shared by all of them.
    fn scratch(&mut self, ty: &Ty, span: Span) -> u16 {
        if let Some((_, slot)) = self.scratch.iter().find(|(t, _)| t == ty) {
            return *slot;
        }
        let name = format!("$tmp{}", self.scratch.len());
        let Slot::Local(slot) = self.new_local(ty, &name, span) else {
            unreachable!()
        };
        self.scratch.push((ty.clone(), slot));
        slot
    }

    /// A call of a prelude intrinsic (decision 90), which has no body of its own.
    /// `PanicDebug::<T>(msg, &value)` calls `Sabiko.Runtime.Panic::FailDebug(msg, value,
    /// location)`, whose overload for `T` formats the value as Rust's `{:?}` does; `()`
    /// passes its text, `"()"`. It never returns: the MIR call has no return edge.
    /// `MemReplace::<T>(dest, src)` reads `*dest` into a local of the call's own, stores
    /// `src` into `*dest` and then stores the old value into `destination`, which may be
    /// `*dest` itself; a `T` without a value needs no code. `PowMul::<T>(a, b)` is the
    /// multiplication `a * b` of the integer type `T`, whose overflow check fails as
    /// [`Check::ExponentiateOverflow`].
    fn intrinsic_call(
        &mut self,
        func: DefId,
        generic_args: &[Ty],
        args: &[Operand],
        destination: &Place,
        span: Span,
    ) {
        match self.cx.resolve.intrinsic(func) {
            Some(Intrinsic::PanicDebug) => {
                let ty = &generic_args[0];
                self.operand(&args[0], span);
                let overload = if types::has_no_value(ty) {
                    self.op("ldstr \"()\"", 0, 1);
                    Some("string")
                } else {
                    // `FailDebug`'s overloads: the integer types and `bool`, the primitive
                    // types `library/core/fmt.sabi` implements `Debug` for.
                    let overload = match ty {
                        Ty::Prim(
                            p @ (PrimTy::I8
                            | PrimTy::I16
                            | PrimTy::I32
                            | PrimTy::I64
                            | PrimTy::I128
                            | PrimTy::Isize
                            | PrimTy::U8
                            | PrimTy::U16
                            | PrimTy::U32
                            | PrimTy::U64
                            | PrimTy::U128
                            | PrimTy::Usize
                            | PrimTy::Bool),
                        ) => types::prim_type(*p),
                        _ => None,
                    };
                    if overload.is_some() {
                        self.operand(&args[1], span);
                        self.load_indirect(ty, span);
                    }
                    overload
                };
                let Some(overload) = overload else {
                    // The prelude implements `Debug` only for the types handled here.
                    self.cx
                        .unsupported("formatting a value of this type with `Debug`", span);
                    return;
                };
                let location = self
                    .location_op(span)
                    .unwrap_or_else(|| "ldnull".to_owned());
                self.op(location, 0, 1);
                self.op(
                    format!(
                        "call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Panic::FailDebug({STR_SPAN}, {overload}, string)"
                    ),
                    3,
                    0,
                );
            }
            Some(Intrinsic::SliceLen) => {
                unreachable!("MIR building lowers a call of `<[T]>::len` to `Len`")
            }
            Some(Intrinsic::MemReplace) => {
                let ty = &generic_args[0];
                if types::has_no_value(ty) {
                    return;
                }
                let (Operand::Copy(dest) | Operand::Move(dest)) = &args[0] else {
                    unreachable!("a `&mut` operand is a place")
                };
                let mut target = dest.clone();
                target.projection.push(PlaceElem::Deref);
                // A local of its own: lowering `src` or the address of `*dest` may stage
                // a value of type `T` in the local `scratch` shares between all uses.
                let name = format!("$old{}", self.locals.len());
                let Slot::Local(old) = self.new_local(ty, &name, span) else {
                    unreachable!()
                };
                self.load(&target, span);
                self.stloc(old);
                self.store(&target, span, |this| this.operand(&args[1], span));
                self.store(destination, span, |this| this.ldloc(old));
            }
            Some(Intrinsic::SliceSwap) => self.slice_swap(&generic_args[0], args, span),
            Some(Intrinsic::PowMul) => {
                let p = generic_args[0]
                    .as_prim()
                    .expect("`PowMul` multiplies integers");
                self.store(destination, span, |this| {
                    this.int_arith(
                        BinOp::Mul,
                        p,
                        &args[0],
                        &args[1],
                        Check::ExponentiateOverflow,
                        span,
                    );
                });
            }
            Some(Intrinsic::CloneFrom) => {
                unreachable!("monomorphisation replaces the calls of `CloneFrom`")
            }
            None => unreachable!("not an intrinsic"),
        }
    }

    /// `SliceSwap::<T>(slice, a, b)` reads `slice[a]`, stores `slice[b]` there and the
    /// value read in `slice[b]`, each index checked before anything is written.
    fn slice_swap(&mut self, ty: &Ty, args: &[Operand], span: Span) {
        let element = |index: &Operand| {
            let (Some(slice), Some(index)) = (args[0].place(), index.place()) else {
                unreachable!("the prelude passes variables")
            };
            let mut place = slice.clone();
            place.projection.push(PlaceElem::Deref);
            place.projection.push(PlaceElem::Index(index.local));
            place
        };
        let (a, b) = (element(&args[1]), element(&args[2]));
        if types::has_no_value(ty) {
            // Only the indices are checked.
            self.load(&a, span);
            self.load(&b, span);
            return;
        }
        // A local of its own, as for `MemReplace`.
        let name = format!("$old{}", self.locals.len());
        let Slot::Local(old) = self.new_local(ty, &name, span) else {
            unreachable!()
        };
        self.load(&a, span);
        self.stloc(old);
        self.store(&a, span, |this| this.load(&b, span));
        self.store(&b, span, |this| this.ldloc(old));
    }

    /// The instruction that pushes the location (`file:line:column`) a panic at `span`
    /// reports: the caller's, the hidden last argument, in a `#[track_caller]` function
    /// (decision 90, rustc's implicit caller location); else `span`'s as a string
    /// literal. `None` for a span without source text outside such a function.
    fn location_op(&self, span: Span) -> Option<String> {
        if self.cx.resolve.is_track_caller(self.body.def) {
            return Some(format!("ldarg {}", types::quote(CALLER_LOCATION)));
        }
        self.cx
            .location(span)
            .map(|location| format!("ldstr {}", types::il_string(&location)))
    }

    fn write_method(&mut self, name: &str, track_caller: bool, out: &mut String) {
        let body = self.body;
        // At the return type, where the return place's local is (one error for both).
        let ret = types::ret_type(self.cx, body.return_ty(), body.locals[0].span);
        let mut params = Vec::new();
        let mut readonly_params = Vec::new();
        if Cx::is_byref(body.return_ty()) && !is_mut_ref(body.return_ty()) {
            readonly_params.push(0);
        }
        for (i, local) in body.args().enumerate() {
            let decl = body.local_decl(local);
            let ty = types::param_type(self.cx, &decl.ty, decl.span);
            let name = decl.name.clone().unwrap_or_else(|| format!("_{}", local.0));
            if Cx::is_byref(&decl.ty) && !is_mut_ref(&decl.ty) {
                readonly_params.push(i + 1);
                params.push(format!("[in] {ty} {}", types::quote(&name)));
            } else {
                params.push(format!("{ty} {}", types::quote(&name)));
            }
        }
        if track_caller {
            params.push(format!("string {}", types::quote(CALLER_LOCATION)));
        }
        let _ = writeln!(
            out,
            "  .method public hidebysig static {ret} {}({}) cil managed\n  {{",
            types::quote(name),
            params.join(", ")
        );
        for p in readonly_params {
            let _ = writeln!(out, "    .param [{p}]\n    {IS_READONLY_ATTR}");
        }
        // Locals nothing loads, stores or borrows (single-use values that stayed on the
        // stack) are left out; the others are numbered in order.
        let mut used = vec![false; self.locals.len()];
        for instr in &self.code {
            match instr {
                Instr::Local(_, i) => used[usize::from(*i)] = true,
                Instr::Def(d) if self.defs[*d].mode != DefMode::Stack => {
                    used[usize::from(self.defs[*d].local)] = true;
                }
                _ => {}
            }
        }
        let mut index = vec![0u16; self.locals.len()];
        let mut next = 0u16;
        for (i, u) in used.iter().enumerate() {
            if *u {
                index[i] = next;
                next += 1;
            }
        }
        let _ = writeln!(out, "    .maxstack {}", self.max_stack().max(1));
        if next > 0 {
            out.push_str("    .locals init (\n");
            for (i, (cil, name)) in self.locals.iter().enumerate() {
                if !used[i] {
                    continue;
                }
                let sep = if index[i] + 1 == next { "" } else { "," };
                let _ = writeln!(out, "      [{}] {cil} {name}{sep}", index[i]);
            }
            out.push_str("    )\n");
        }
        for instr in &self.code {
            match instr {
                Instr::Op { text, .. } | Instr::Directive(text) => {
                    let _ = writeln!(out, "    {text}");
                }
                Instr::Label(name) => {
                    let _ = writeln!(out, "  {name}:");
                }
                Instr::Local(op, i) => {
                    let _ = writeln!(out, "    {}", local_instr(*op, index[usize::from(*i)]));
                }
                Instr::Def(d) => {
                    let def = self.defs[*d];
                    let store = local_instr(LocalOp::Store, index[usize::from(def.local)]);
                    match def.mode {
                        DefMode::Stack => {}
                        DefMode::Spill => {
                            let _ = writeln!(out, "    {store}");
                        }
                        DefMode::DupSpill => {
                            let _ = writeln!(out, "    dup\n    {store}");
                        }
                    }
                }
            }
        }
        out.push_str("  }\n\n");
    }

    /// `.maxstack`: the deepest the stack gets in the final instruction stream. Every
    /// label is reached with the depth the instructions before it leave (a `throw` pops
    /// only its exception, as if control went on past it), so one linear pass is exact.
    fn max_stack(&self) -> usize {
        let mut depth = 0usize;
        let mut max = 0usize;
        let step = |depth: &mut usize, max: &mut usize, pops: usize, pushes: usize| {
            debug_assert!(*depth >= pops, "stack underflow in the final stream");
            *depth = depth.saturating_sub(pops) + pushes;
            *max = (*max).max(*depth);
        };
        for instr in &self.code {
            match instr {
                Instr::Op { pops, pushes, .. } => step(&mut depth, &mut max, *pops, *pushes),
                Instr::Label(_) => {}
                Instr::Directive(_) => depth = 0,
                Instr::Local(LocalOp::Load | LocalOp::Address, _) => {
                    step(&mut depth, &mut max, 0, 1);
                }
                Instr::Local(LocalOp::Store, _) => step(&mut depth, &mut max, 1, 0),
                Instr::Def(d) => match self.defs[*d].mode {
                    DefMode::Stack => {}
                    DefMode::Spill => step(&mut depth, &mut max, 1, 0),
                    DefMode::DupSpill => {
                        step(&mut depth, &mut max, 1, 2);
                        step(&mut depth, &mut max, 1, 0);
                    }
                },
            }
        }
        max
    }

    // ----------------------------------------------------------------------------------
    // Instruction stream
    // ----------------------------------------------------------------------------------

    /// Emits one instruction with its stack effect.
    fn op(&mut self, text: impl Into<String>, pops: usize, pushes: usize) {
        self.settle();
        debug_assert!(
            self.depth >= pops,
            "stack underflow lowering {}",
            self.body.name
        );
        self.depth = self.depth.saturating_sub(pops) + pushes;
        self.code.push(Instr::Op {
            text: text.into(),
            pops,
            pushes,
        });
    }

    fn label(&mut self, name: &str) {
        self.settle();
        self.code.push(Instr::Label(name.to_owned()));
    }

    fn directive(&mut self, text: &str) {
        debug_assert!(
            self.pending.is_empty(),
            "a value waits on the stack at a region boundary in {}",
            self.body.name
        );
        self.depth = 0;
        self.code.push(Instr::Directive(text.to_owned()));
    }

    // ----------------------------------------------------------------------------------
    // Protected regions (decision 55)
    // ----------------------------------------------------------------------------------

    fn open_region(&mut self) {
        self.directive(".try");
        self.directive("{");
    }

    /// Ends the region of `scope` and emits its handler: it marks the thread as cleaning
    /// up (a panic from here on aborts, see `Panic.Filter`), then drops what the scope
    /// says, each place behind its flag if it has one.
    fn close_region(&mut self, scope: CleanupScope) {
        let span = self.body.span;
        self.directive("}");
        self.directive("fault");
        self.directive("{");
        self.op(
            format!("call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Panic::BeginCleanup()"),
            0,
            0,
        );
        for drop in self.body.cleanup(scope).drops.clone() {
            let skip =
                (drop.flag.is_some() || !drop.variants.is_empty()).then(|| self.fresh_label());
            if let (Some(flag), Some(skip)) = (drop.flag, &skip) {
                self.load(&Place::local(flag), span);
                self.op(format!("brfalse {skip}"), 1, 0);
            }
            // A place inside a variant: each enum on its path, outermost first, must hold
            // that variant (decision 91).
            for (enum_place, discr) in &drop.variants {
                let skip = skip.as_ref().expect("a label");
                let isize = Ty::Prim(PrimTy::Isize);
                self.rvalue(&Rvalue::Discriminant(enum_place.clone()), &isize, span);
                #[allow(clippy::cast_sign_loss)]
                self.int_const(*discr as u128, PrimTy::Isize);
                self.branch_ne(PrimTy::Isize, skip);
            }
            self.drop_place(&drop.place, span);
            if let Some(skip) = skip {
                self.label(&skip);
            }
        }
        self.op("endfault", 0, 0);
        self.directive("}");
    }

    /// Drops the value in `place` through its type's drop glue. What that cannot lower is an
    /// error where the dropped variable is declared: the drop's own span is the block or
    /// the function whose end drops it.
    fn drop_place(&mut self, place: &Place, span: Span) {
        let declared = self.body.local_decl(place.local).span;
        let span = if declared.is_dummy() { span } else { declared };
        let ty = place.ty(self.body);
        // Drop elaboration marks the parts of an array dropped from the last element.
        let reversed = matches!(
            place.projection.last(),
            Some(PlaceElem::Subslice {
                kind: SubsliceKind::ArrayDroppedBackwards,
                ..
            })
        );
        let call = if reversed {
            self.cx.reversed_drop_glue_call(&ty, span)
        } else {
            self.cx.drop_glue_call(&ty, span)
        };
        self.addr(place, span);
        self.op(call, 1, 0);
    }

    // ----------------------------------------------------------------------------------
    // Values kept on the stack
    // ----------------------------------------------------------------------------------

    /// Stores pending value `pending[at]` after all: its placeholder becomes `stloc`.
    fn spill(&mut self, at: usize) {
        let p = self.pending.remove(at);
        self.defs[p.def].mode = DefMode::Spill;
        self.depth -= 1;
    }

    /// Called before anything is emitted: a statement that took some pending values in
    /// order and then does something else did not take the ones above them, which are
    /// stored instead.
    fn settle(&mut self) {
        if let Some((start, next)) = self.matching.take() {
            while self.pending.len() > next {
                self.spill(next);
            }
            self.pending.truncate(start);
        }
    }

    /// Stores every value still waiting on the stack (at a block end, or before control
    /// leaves the method).
    fn spill_all(&mut self) {
        self.settle();
        while !self.pending.is_empty() {
            self.spill(0);
        }
    }

    /// Defines IL local `i` with the value on top of the stack, which may stay there.
    fn define(&mut self, i: u16) {
        self.settle();
        let def = self.defs.len();
        self.defs.push(Def {
            local: i,
            mode: DefMode::Stack,
        });
        self.code.push(Instr::Def(def));
        self.pending.push(Pending { local: i, def });
        self.consumed[usize::from(i)] = None;
    }

    /// Whether a whole-local assignment to `local` may leave its value on the stack.
    fn stackable_def(&self, local: Local) -> bool {
        self.stackable[local.index()] || (local == Local::RETURN && self.def_returns)
    }

    fn fresh_label(&mut self) -> String {
        self.next_label += 1;
        format!("L{}", self.next_label)
    }

    fn ldc_i4(&mut self, v: i32) {
        let text = match v {
            -1 => "ldc.i4.m1".to_owned(),
            0..=8 => format!("ldc.i4.{v}"),
            -128..=127 => format!("ldc.i4.s {v}"),
            _ => format!("ldc.i4 {v}"),
        };
        self.op(text, 0, 1);
    }

    fn ldc_i8(&mut self, v: i64) {
        self.op(format!("ldc.i8 {v}"), 0, 1);
    }

    /// Pushes an integer constant as a value of the integer type `p`.
    fn int_const(&mut self, bits: u128, p: PrimTy) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        let low32 = bits as u32 as i32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        let low64 = bits as u64 as i64;
        match types::stack_width(p) {
            StackWidth::Narrow | StackWidth::I32 => self.ldc_i4(low32),
            StackWidth::I64 => self.ldc_i8(low64),
            StackWidth::Native => {
                let signed = p.is_signed_int();
                let fits = if signed {
                    i32::try_from(low64).is_ok()
                } else {
                    u32::try_from(low64).is_ok() && low32 >= 0
                };
                if fits {
                    self.ldc_i4(low32);
                } else {
                    self.ldc_i8(low64);
                }
                self.op(if signed { "conv.i" } else { "conv.u" }, 1, 1);
            }
            StackWidth::Wide => {
                // `new Int128(upper, lower)`: the two 64-bit halves of the bit pattern.
                #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
                let upper = (bits >> 64) as u64 as i64;
                self.ldc_i8(upper);
                self.ldc_i8(low64);
                self.op(
                    format!(
                        "newobj instance void {}::.ctor(uint64, uint64)",
                        types::wide_class(p)
                    ),
                    2,
                    1,
                );
            }
        }
    }

    /// Calls the static method `name` of the 128-bit integer type `p` (an operator such as
    /// `op_Addition`), which takes `params` and returns `ret`.
    fn wide_call(&mut self, p: PrimTy, ret: &str, name: &str, params: &[&str]) {
        let class = types::wide_class(p);
        self.op(
            format!("call {ret} {class}::{name}({})", params.join(", ")),
            params.len(),
            1,
        );
    }

    /// A binary operator method of the 128-bit type `p` (`T op(T, T)`).
    fn wide_binary(&mut self, p: PrimTy, name: &str) {
        let ty = types::prim_type(p).expect("128-bit types are lowered");
        self.wide_call(p, ty, name, &[ty, ty]);
    }

    /// A comparison operator method of the 128-bit type `p` (`bool op(T, T)`).
    fn wide_compare(&mut self, p: PrimTy, name: &str) {
        let ty = types::prim_type(p).expect("128-bit types are lowered");
        self.wide_call(p, "bool", name, &[ty, ty]);
    }

    /// Pops two values of the integer type `p` and branches to `label` when they differ.
    fn branch_ne(&mut self, p: PrimTy, label: &str) {
        if types::stack_width(p) == StackWidth::Wide {
            self.wide_compare(p, "op_Inequality");
            self.op(format!("brtrue {label}"), 1, 0);
        } else {
            self.op(format!("bne.un {label}"), 2, 0);
        }
    }

    /// Pushes zero of the integer type `p`.
    fn zero(&mut self, p: PrimTy) {
        self.int_const(0, p);
    }

    /// Code control cannot reach (after a call that never returns, MIR's `unreachable`):
    /// panics with Rust's message, without a location.
    fn unreachable(&mut self) {
        self.op(
            format!("call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Checks::Unreachable()"),
            0,
            0,
        );
        self.throw_after_helper();
    }

    // ----------------------------------------------------------------------------------
    // Blocks
    // ----------------------------------------------------------------------------------

    fn block(&mut self, bb: BasicBlock) {
        self.label(&format!("BB{}", bb.0));
        let data = self.body.block(bb);
        let term = data.terminator();
        // Whether the block ends by returning. A block ending in `return` itself assigns
        // nothing (MIR building gives the return a block of its own, and simplification only
        // retargets jumps), so only a jump to such a block counts.
        let term_returns = match &term.kind {
            TerminatorKind::Goto { target } => self.layout.returns_in_place(bb, *target),
            _ => false,
        };
        for (k, stmt) in data.statements.iter().enumerate() {
            // `_0 = ...` followed by nothing but the return: the return reads it at once.
            self.def_returns = term_returns
                && data.statements[k + 1..].iter().all(|s| {
                    matches!(
                        s.kind,
                        StatementKind::StorageLive(_)
                            | StatementKind::StorageDead(_)
                            | StatementKind::PlaceMention(_)
                            | StatementKind::FakeRead(..)
                            | StatementKind::Nop
                    )
                });
            self.stmt_start = self.code.len();
            self.stmt(stmt);
            self.settle();
            debug_assert_eq!(
                self.depth,
                self.pending.len(),
                "statement left values on the stack"
            );
        }
        self.def_returns = match &term.kind {
            TerminatorKind::Call {
                target: Some(target),
                ..
            } => self.layout.returns_in_place(bb, *target),
            _ => false,
        };
        self.stmt_start = self.code.len();
        self.terminator(term, bb);
        self.settle();
        // Values may stay on the stack into the next block only when it is entered by
        // falling through from this one alone.
        let carry = match &term.kind {
            TerminatorKind::Goto { target }
            | TerminatorKind::Call {
                target: Some(target),
                ..
            } => {
                self.layout.is_next(bb, *target)
                    && self.layout.preds[target.index()] == 1
                    && !self.layout.return_only[target.index()]
                    && self.layout.regions[bb.index()] == self.layout.regions[target.index()]
            }
            _ => false,
        };
        if !carry {
            self.spill_all();
        }
        debug_assert_eq!(
            self.depth,
            self.pending.len(),
            "terminator left values on the stack"
        );
    }

    fn stmt(&mut self, stmt: &Statement) {
        match &stmt.kind {
            StatementKind::Assign(place, rvalue) => self.assign(place, rvalue, stmt.span),
            // A mention reads nothing (`let _ = place;`), but checks the indices of the
            // elements it goes through (`let _ = a[9];` panics, as in rustc).
            StatementKind::PlaceMention(place) if place.has_index() => {
                self.addr(place, stmt.span);
                self.op("pop", 1, 0);
            }
            StatementKind::StorageLive(_)
            | StatementKind::StorageDead(_)
            | StatementKind::PlaceMention(_)
            | StatementKind::FakeRead(..)
            | StatementKind::Nop => {}
        }
    }

    fn assign(&mut self, place: &Place, rvalue: &Rvalue, span: Span) {
        if let Slot::Static(_) = self.slots[place.local.index()] {
            return;
        }
        let ty = place.ty(self.body);
        if types::has_no_value(&ty) {
            // Rvalues have no side effects; a unit store is nothing, but an element's
            // index is still checked: the one read (`x = a[i]`: loading a place without a
            // value only checks its indices, if it has any), or the one borrowed by
            // `r = &a[i]`, then the one written.
            match rvalue {
                Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) => self.load(src, span),
                Rvalue::Ref(kind, src)
                    if src.has_index() && !matches!(kind, sabiko_mir::BorrowKind::Fake(_)) =>
                {
                    self.addr(src, span);
                    self.op("pop", 1, 0);
                }
                _ => {}
            }
            if place.has_index() {
                self.addr(place, span);
                self.op("pop", 1, 0);
            }
            return;
        }
        if let Rvalue::Aggregate(AggregateKind::Adt(def, args), operands) = rvalue {
            self.aggregate(place, *def, args, operands, span);
            return;
        }
        if let Rvalue::Aggregate(AggregateKind::Variant(def, variant, args), operands) = rvalue {
            self.variant_aggregate(place, *def, *variant, args, operands, span);
            return;
        }
        if let Rvalue::Ref(sabiko_mir::BorrowKind::Fake(_), _) = rvalue {
            // A fake borrow only exists for the borrow checker.
            return;
        }
        self.store(place, span, |this| this.rvalue(rvalue, &ty, span));
    }

    /// Branches to `target` unless it is the block emitted next; a jump to a block that
    /// only returns is the return itself, outside protected regions; out of one, it is a
    /// `leave`.
    fn jump(&mut self, target: BasicBlock, from: BasicBlock) {
        if self.layout.returns_in_place(from, target) {
            self.ret();
        } else if self.layout.exits(from, target) {
            self.op(format!("leave BB{}", target.0), 0, 0);
        } else if !self.layout.is_next(from, target) {
            self.op(format!("br BB{}", target.0), 0, 0);
        }
    }

    /// The label a conditional branch from `from` to `target` goes to: the block's, or a
    /// trampoline that leaves the protected regions on the way (recorded in `tramps`).
    fn branch_label(
        &mut self,
        from: BasicBlock,
        target: BasicBlock,
        tramps: &mut Vec<(String, BasicBlock)>,
    ) -> String {
        if self.layout.exits(from, target) {
            let label = self.fresh_label();
            tramps.push((label.clone(), target));
            label
        } else {
            format!("BB{}", target.0)
        }
    }

    /// Loads the return place, if it has storage, and returns.
    fn ret(&mut self) {
        if self.wrapped[Local::RETURN.index()] {
            self.load(&Place::local(Local::RETURN), self.body.span);
            self.op("ret", 1, 0);
        } else if let Slot::Local(i) = self.slots[Local::RETURN.index()] {
            self.ldloc(i);
            // Control leaves: a later load of the return place is on another path.
            self.consumed[usize::from(i)] = None;
            self.op("ret", 1, 0);
        } else {
            self.op("ret", 0, 0);
        }
    }

    fn terminator(&mut self, term: &Terminator, bb: BasicBlock) {
        match &term.kind {
            TerminatorKind::Goto { target } => self.jump(*target, bb),
            TerminatorKind::FalseEdge { .. } => {
                unreachable!("false edges are removed after borrow checking")
            }
            TerminatorKind::SwitchInt {
                discr,
                targets,
                otherwise,
            } => {
                let discr_ty = discr.ty(self.body);
                // Conditional branches cannot leave a protected region: those that would
                // go to a `leave` after the block instead.
                let mut tramps = Vec::new();
                if let [(0, zero_target)] = targets[..] {
                    self.operand(discr, term.span);
                    let falls_through =
                        self.layout.is_next(bb, zero_target) && !self.layout.exits(bb, zero_target);
                    if falls_through && !self.layout.is_next(bb, *otherwise) {
                        // Fall through to the zero target instead of jumping to it.
                        let label = self.branch_label(bb, *otherwise, &mut tramps);
                        self.op(format!("brtrue {label}"), 1, 0);
                        if tramps.is_empty() {
                            return;
                        }
                        self.op(format!("br BB{}", zero_target.0), 0, 0);
                        self.trampolines(tramps);
                        return;
                    }
                    let label = self.branch_label(bb, zero_target, &mut tramps);
                    self.op(format!("brfalse {label}"), 1, 0);
                } else {
                    for (value, target) in targets {
                        self.operand(discr, term.span);
                        let label = self.branch_label(bb, *target, &mut tramps);
                        match discr_ty.as_prim() {
                            Some(p) if types::stack_width(p) == StackWidth::Wide => {
                                self.int_const(*value, p);
                                self.wide_compare(p, "op_Equality");
                                self.op(format!("brtrue {label}"), 1, 0);
                                continue;
                            }
                            Some(p) if p.is_integer() => self.int_const(*value, p),
                            _ => {
                                #[allow(
                                    clippy::cast_possible_truncation,
                                    clippy::cast_possible_wrap
                                )]
                                self.ldc_i4(*value as u32 as i32);
                            }
                        }
                        self.op(format!("beq {label}"), 2, 0);
                    }
                }
                if tramps.is_empty() {
                    self.jump(*otherwise, bb);
                } else {
                    // The trampolines follow, so the block cannot fall through.
                    if self.layout.exits(bb, *otherwise)
                        || self.layout.returns_in_place(bb, *otherwise)
                    {
                        self.jump(*otherwise, bb);
                    } else {
                        self.op(format!("br BB{}", otherwise.0), 0, 0);
                    }
                    self.trampolines(tramps);
                }
            }
            TerminatorKind::Call {
                func,
                generic_args,
                args,
                destination,
                target,
                fn_span,
            } => {
                self.call(*func, generic_args, args, destination, term.span, *fn_span);
                // A return the jump inlines may read the call's result from the stack.
                self.stmt_start = self.code.len();
                match target {
                    Some(target) => self.jump(*target, bb),
                    None => self.unreachable(),
                }
            }
            TerminatorKind::Drop { place, target } => {
                self.drop_place(place, term.span);
                self.jump(*target, bb);
            }
            TerminatorKind::Return => self.ret(),
            TerminatorKind::Unreachable => self.unreachable(),
        }
    }

    /// `label: leave target` for each conditional branch out of a protected region.
    fn trampolines(&mut self, tramps: Vec<(String, BasicBlock)>) {
        for (label, target) in tramps {
            self.label(&label);
            self.op(format!("leave BB{}", target.0), 0, 0);
        }
    }

    // ----------------------------------------------------------------------------------
    // Places
    // ----------------------------------------------------------------------------------

    /// Loads IL local `i`, or leaves out the load when its value is already on top of the
    /// stack, waiting for this statement to take it.
    fn ldloc(&mut self, i: u16) {
        if let Some(def) = self.consumed[usize::from(i)].take() {
            // Read a second time (a division's operand, a `switchInt` discriminant): the
            // value taken from the stack must also be stored.
            self.defs[def].mode = DefMode::DupSpill;
        } else if let Some(at) = self.pending.iter().position(|p| p.local == i) {
            let fresh = self.code.len() == self.stmt_start;
            let in_order = self.matching.is_none_or(|(_, next)| next == at);
            if fresh && in_order {
                let start = self.matching.map_or(at, |(start, _)| start);
                self.consumed[usize::from(i)] = Some(self.pending[at].def);
                if at + 1 == self.pending.len() {
                    self.pending.truncate(start);
                    self.matching = None;
                    // The statement has taken every value down to `start`; a value below
                    // it is under the ones taken, so a later load must not take it too.
                    self.stmt_start = usize::MAX;
                } else {
                    self.matching = Some((start, at + 1));
                }
                return;
            }
            self.settle();
            if let Some(at) = self.pending.iter().position(|p| p.local == i) {
                self.spill(at);
            }
        }
        self.settle();
        self.depth += 1;
        self.code.push(Instr::Local(LocalOp::Load, i));
    }

    fn stloc(&mut self, i: u16) {
        self.settle();
        debug_assert!(
            self.depth >= 1,
            "stack underflow lowering {}",
            self.body.name
        );
        self.depth -= 1;
        self.code.push(Instr::Local(LocalOp::Store, i));
    }

    fn ldloca(&mut self, i: u16) {
        self.settle();
        self.depth += 1;
        self.code.push(Instr::Local(LocalOp::Address, i));
    }

    fn ldarg(&mut self, i: u16) {
        let text = match i {
            0..=3 => format!("ldarg.{i}"),
            4..=255 => format!("ldarg.s {i}"),
            _ => format!("ldarg {i}"),
        };
        self.op(text, 0, 1);
    }

    fn short(&mut self, name: &str, i: u16, pops: usize, pushes: usize) {
        let text = if i <= 255 {
            format!("{name}.s {i}")
        } else {
            format!("{name} {i}")
        };
        self.op(text, pops, pushes);
    }

    /// The struct a field projection applies to, and the field's name and CIL type.
    fn field_ref(&mut self, base_ty: &Ty, index: usize, field_ty: &Ty, span: Span) -> String {
        self.cx.struct_field_ref(base_ty, index, field_ty, span)
    }

    /// Pushes the address of `parent` and goes to the field `index` of it: returns the
    /// field reference for the final `ldfld`/`ldflda`/`stfld`.
    fn field_base(&mut self, parent: &Place, index: usize, field_ty: &Ty, span: Span) -> String {
        let base_ty = parent.ty(self.body);
        if let (Some(PlaceElem::Downcast(variant)), Ty::Adt(def, args)) =
            (parent.projection.last(), &base_ty)
        {
            // `(e as V).f`: the payload's address, then its field.
            self.addr(parent, span);
            return self
                .cx
                .variant_field_ref(*def, args, *variant, index, field_ty, span);
        }
        self.addr(parent, span);
        let (rest, field) = self.cx.field_path(&base_ty, index, field_ty, span);
        for hop in rest {
            self.op(format!("ldflda {hop}"), 1, 1);
        }
        field
    }

    fn parent(place: &Place) -> Place {
        Place {
            local: place.local,
            projection: place.projection[..place.projection.len() - 1].to_vec(),
        }
    }

    /// Whether `place` holds a reference in its `Ref<T>` wrapper (decision 64) rather
    /// than as a managed pointer: a borrowed local, a tuple element, an array or slice
    /// element (decision 77), or the referent of a reference to a reference.
    fn is_wrapped(&self, place: &Place) -> bool {
        match place.projection.last() {
            None => self.wrapped[place.local.index()],
            // A reference held by a tuple element or a field of an instance is in its
            // wrapper (decision 64).
            Some(PlaceElem::Field(_, ty)) => {
                Cx::is_byref(ty)
                    && matches!(
                        Self::parent(place).ty(self.body),
                        Ty::Tuple(_) | Ty::Adt(..)
                    )
            }
            Some(PlaceElem::Deref | PlaceElem::Index(_) | PlaceElem::ConstantIndex { .. }) => {
                Cx::is_byref(&place.ty(self.body))
            }
            Some(PlaceElem::Downcast(_) | PlaceElem::Subslice { .. }) => false,
        }
    }

    /// Wraps the managed pointer on top of the stack, of reference type `ty`, into its
    /// `Ref<T>`.
    fn wrap(&mut self, ty: &Ty, span: Span) {
        let ctor = types::wrapper_ctor(self.cx, ty, span);
        self.op(format!("newobj {ctor}"), 1, 1);
    }

    /// Pushes the value of `place`.
    fn load(&mut self, place: &Place, span: Span) {
        let ty = place.ty(self.body);
        if types::has_no_value(&ty) {
            if place.has_index() {
                // Nothing to read, but the index is still checked.
                self.addr(place, span);
                self.op("pop", 1, 0);
            }
            return;
        }
        if self.is_wrapped(place) {
            // The managed pointer inside the wrapper.
            self.addr(place, span);
            let field = types::wrapper_value_field(self.cx, &ty, span);
            self.op(format!("ldfld {field}"), 1, 1);
            return;
        }
        match place.projection.last() {
            Some(
                PlaceElem::Index(_) | PlaceElem::ConstantIndex { .. } | PlaceElem::Subslice { .. },
            ) => {
                self.addr(place, span);
                self.load_indirect(&ty, span);
            }
            None => match self.slots[place.local.index()] {
                Slot::Arg(i) => self.ldarg(i),
                Slot::Local(i) => self.ldloc(i),
                Slot::Static(i) => self.const_array_field("ldsfld", i, span),
                Slot::None => {}
            },
            Some(PlaceElem::Field(index, field_ty)) => {
                let parent = Self::parent(place);
                let field = self.field_base(&parent, *index, field_ty, span);
                self.op(format!("ldfld {field}"), 1, 1);
            }
            Some(PlaceElem::Deref) => {
                let parent = Self::parent(place);
                self.load(&parent, span);
                self.load_indirect(&ty, span);
            }
            Some(PlaceElem::Downcast(_)) => {
                // MIR building never reads a variant as a whole.
                self.cx.unsupported("a read of a whole enum variant", span);
                self.ldc_i4(0);
            }
        }
    }

    fn load_indirect(&mut self, ty: &Ty, span: Span) {
        if let Some(s) = types::ind_suffix(ty) {
            self.op(format!("ldind.{s}"), 1, 1);
        } else {
            let cil = types::cil_type(self.cx, ty, span);
            self.op(format!("ldobj {}", types::type_token(&cil)), 1, 1);
        }
    }

    /// Stores the value on the stack at the address below it. A `[T; 0]` has nothing to
    /// store, and its address may be that of an element of a longer array, which writing
    /// the one byte of the empty struct would change ([`Self::part_of_array_addr`]).
    fn store_indirect(&mut self, ty: &Ty, span: Span) {
        if matches!(ty, Ty::Array(_, 0)) {
            self.op("pop", 1, 0);
            self.op("pop", 1, 0);
            return;
        }
        if let Some(s) = types::ind_suffix(ty) {
            // CIL stores come in signed widths only (`stind.i1`, never `stind.u1`).
            let s = match s {
                "u1" => "i1",
                "u2" => "i2",
                "u4" => "i4",
                other => other,
            };
            self.op(format!("stind.{s}"), 2, 0);
        } else {
            let cil = types::cil_type(self.cx, ty, span);
            self.op(format!("stobj {}", types::type_token(&cil)), 2, 0);
        }
    }

    /// Pushes the address of `place`.
    fn addr(&mut self, place: &Place, span: Span) {
        match place.projection.last() {
            Some(PlaceElem::Index(index)) => {
                let parent = Self::parent(place);
                self.element_addr(&parent, *index, span);
            }
            Some(&PlaceElem::ConstantIndex {
                offset, from_end, ..
            }) => self.constant_element_addr(&Self::parent(place), offset, from_end, span),
            Some(&PlaceElem::Subslice { from, to, .. }) => {
                let base = Self::parent(place);
                if matches!(base.ty(self.body), Ty::Slice(_)) {
                    self.rest_of_slice(&base, from, to, span);
                } else {
                    self.part_of_array_addr(&base, from, &place.ty(self.body), span);
                }
            }
            None => match self.slots[place.local.index()] {
                Slot::Arg(i) => self.short("ldarga", i, 0, 1),
                Slot::Local(i) => self.ldloca(i),
                Slot::Static(i) => self.const_array_field("ldsflda", i, span),
                Slot::None if self.body.locals[place.local.index()].ty.is_uninhabited() => {
                    let body = self.body;
                    self.phantom_addr(&body.locals[place.local.index()].ty, span);
                }
                Slot::None => {
                    self.cx.unsupported("a borrow of a `()` value", span);
                    self.ldc_i4(0);
                }
            },
            Some(PlaceElem::Field(index, field_ty)) => {
                let parent = Self::parent(place);
                let field = self.field_base(&parent, *index, field_ty, span);
                self.op(format!("ldflda {field}"), 1, 1);
            }
            Some(PlaceElem::Deref) => {
                let parent = Self::parent(place);
                if parent.ty(self.body).is_uninhabited() {
                    // A reference to an uninhabited type has no value to load.
                    let ty = place.ty(self.body);
                    self.phantom_addr(&ty, span);
                } else {
                    self.load(&parent, span);
                }
            }
            Some(PlaceElem::Downcast(variant)) => {
                // The address of the variant's payload inside the enum.
                let parent = Self::parent(place);
                let Ty::Adt(def, args) = parent.ty(self.body) else {
                    unreachable!("a downcast applies to an enum")
                };
                self.addr(&parent, span);
                let payload = self.cx.payload_field_ref(def, &args, *variant, span);
                self.op(format!("ldflda {payload}"), 1, 1);
            }
        }
    }

    /// Pushes an address standing for a place of the uninhabited type `ty` that has no
    /// storage (a local of type `(i32, !)`, the referent of a `&(i32, !)`), so that a part
    /// of it that has a value can be read or written (`t.0`). Only an instance at `!`
    /// (decision 103) reaches such code, and it never runs: no value of `ty` exists. The
    /// address is a scratch local's of the type (`!` parts lowered to `Unit`), so the IL
    /// stays verifiable.
    fn phantom_addr(&mut self, ty: &Ty, span: Span) {
        let tmp = self.scratch(ty, span);
        self.ldloca(tmp);
    }

    /// Stores the value pushed by `push` into `place`. For projected places the base
    /// address is computed first, so `push` runs with it on the stack.
    fn store(&mut self, place: &Place, span: Span, push: impl FnOnce(&mut Self)) {
        let ty = place.ty(self.body);
        if self.is_wrapped(place) {
            // A new wrapper replaces the old one.
            let push = |this: &mut Self| {
                push(this);
                this.wrap(&ty, span);
            };
            match place.projection.last() {
                None => {
                    push(self);
                    let Slot::Local(i) = self.slots[place.local.index()] else {
                        unreachable!("a wrapped reference has a local")
                    };
                    self.stloc(i);
                }
                Some(PlaceElem::Field(index, field_ty)) => {
                    let parent = Self::parent(place);
                    let field = self.field_base(&parent, *index, field_ty, span);
                    push(self);
                    self.op(format!("stfld {field}"), 2, 0);
                }
                _ => {
                    self.addr(place, span);
                    push(self);
                    let cil = types::stored_type(self.cx, &ty, span);
                    self.op(format!("stobj {}", types::type_token(&cil)), 2, 0);
                }
            }
            return;
        }
        match place.projection.last() {
            Some(
                PlaceElem::Index(_) | PlaceElem::ConstantIndex { .. } | PlaceElem::Subslice { .. },
            ) => {
                self.addr(place, span);
                push(self);
                self.store_indirect(&ty, span);
            }
            None => {
                push(self);
                match self.slots[place.local.index()] {
                    Slot::Arg(i) => self.short("starg", i, 1, 0),
                    Slot::Local(i) if self.stackable_def(place.local) => self.define(i),
                    Slot::Local(i) => self.stloc(i),
                    Slot::Static(_) => unreachable!("`assign` leaves the constant where it is"),
                    Slot::None => {}
                }
            }
            Some(PlaceElem::Field(index, field_ty)) => {
                let parent = Self::parent(place);
                let field = self.field_base(&parent, *index, field_ty, span);
                push(self);
                self.op(format!("stfld {field}"), 2, 0);
            }
            Some(PlaceElem::Deref) => {
                let parent = Self::parent(place);
                self.load(&parent, span);
                push(self);
                self.store_indirect(&ty, span);
            }
            Some(PlaceElem::Downcast(_)) => {
                self.cx.unsupported("a write of a whole enum variant", span);
            }
        }
    }

    // ----------------------------------------------------------------------------------
    // Operands and rvalues
    // ----------------------------------------------------------------------------------

    fn operand(&mut self, operand: &Operand, span: Span) {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => self.load(place, span),
            Operand::Constant(c) => self.constant(c),
        }
    }

    /// Like [`Self::operand`], for a position that needs a value even for `()` (a call
    /// argument, a tuple element): a `()` operand pushes a default `Sabiko.Runtime.Unit`
    /// instead of nothing. Reading a `()` place has no effect, so none is read. No operand
    /// of an uninhabited type gets here: MIR ends a block before reading one (decision 103).
    fn operand_value(&mut self, operand: &Operand, span: Span) {
        if types::is_unit_like(&operand.ty(self.body)) {
            let unit = self.scratch(&Ty::Unit, span);
            self.ldloc(unit);
        } else {
            self.operand(operand, span);
        }
    }

    /// Pushes a tuple of type `ty` built from `operands` (left to right) by its
    /// constructor: `System.ValueTuple`'s, whose eighth argument is the tuple of the
    /// remaining elements, built first; or the generated `ref struct`'s for a tuple with
    /// references (decision 52). Every operand is read before the tuple is stored, so an
    /// operand may read the destination (`p = (p.1, p.0)`).
    fn tuple(&mut self, ty: &Ty, operands: &[Operand], span: Span) {
        let Ty::Tuple(elems) = ty else {
            panic!("tuple aggregate of non-tuple type {ty:?}");
        };
        if types::is_byref_tuple(ty) {
            let class = types::quote(&self.cx.byref_tuple(ty, span));
            let params: Vec<String> = elems
                .iter()
                .map(|e| types::cil_type(self.cx, e, span))
                .collect();
            for op in operands {
                self.operand_value(op, span);
            }
            self.op(
                format!("newobj instance void {class}::.ctor({})", params.join(", ")),
                operands.len(),
                1,
            );
            return;
        }
        let direct = operands.len().min(types::VALUE_TUPLE_DIRECT);
        for op in &operands[..direct] {
            self.operand_value(op, span);
        }
        let mut arity = direct;
        if operands.len() > types::VALUE_TUPLE_DIRECT {
            let rest = Ty::Tuple(elems[types::VALUE_TUPLE_DIRECT..].to_vec().into());
            self.tuple(&rest, &operands[types::VALUE_TUPLE_DIRECT..], span);
            arity += 1;
        }
        let class = types::value_tuple_type(self.cx, elems, span);
        let params: Vec<String> = (0..arity).map(|i| format!("!{i}")).collect();
        self.op(
            format!("newobj instance void {class}::.ctor({})", params.join(", ")),
            arity,
            1,
        );
    }

    fn constant(&mut self, c: &Constant) {
        match &c.value {
            ConstValue::Unit => {}
            ConstValue::Bool(b) => self.ldc_i4(i32::from(*b)),
            ConstValue::Char(ch) => {
                let code = u32::from(*ch);
                if code > 0xFFFF {
                    // The type checker rejects these (E0318): a `char` is one UTF-16 code
                    // unit (decision 31). Reaching here is a compiler bug, never a
                    // truncated constant.
                    self.cx.error(
                        ErrorCode::INTERNAL_ERROR,
                        "internal error: a `char` constant outside the Basic Multilingual Plane reached code generation",
                        c.span,
                        "the type checker should have rejected this (E0318)",
                    );
                }
                #[allow(clippy::cast_possible_wrap)]
                self.ldc_i4((code & 0xFFFF) as i32);
            }
            ConstValue::Int(i) => {
                #[allow(clippy::cast_sign_loss)]
                let bits = *i as u128;
                self.typed_int_const(bits, &c.ty, c.span);
            }
            ConstValue::Uint(u) => self.typed_int_const(*u, &c.ty, c.span),
            ConstValue::Float(f) => self.float_const(*f, c.ty.as_prim() == Some(PrimTy::F32)),
            ConstValue::Str(s) => {
                self.op(format!("ldstr {}", types::il_string(s)), 0, 1);
                self.op(
                    format!("call {STR_SPAN} [System.Runtime]System.String::op_Implicit(string)"),
                    1,
                    1,
                );
            }
            // A tuple constant (#50) is built like a tuple aggregate of its elements.
            ConstValue::Tuple(values) => {
                let Ty::Tuple(tys) = &c.ty else {
                    panic!("tuple constant of non-tuple type {:?}", c.ty);
                };
                let operands: Vec<Operand> = values
                    .iter()
                    .zip(tys.iter())
                    .map(|(value, ty)| {
                        Operand::Constant(Constant {
                            ty: ty.clone(),
                            value: value.clone(),
                            span: c.span,
                        })
                    })
                    .collect();
                self.tuple(&c.ty, &operands, c.span);
            }
            ConstValue::Array(_) | ConstValue::Repeat(..) => {
                self.array_constant(&c.ty, &c.value, c.span);
            }
            ConstValue::Unevaluated(..) => self.cx.error(
                ErrorCode::INTERNAL_ERROR,
                "internal error: an unevaluated trait constant reached code generation",
                c.span,
                "monomorphisation evaluates every trait constant of an instance",
            ),
        }
    }

    /// Pushes a constant array: the value of its class (decision 124), so that however often
    /// a large constant is used, the instructions that build it are there once. Inside
    /// another constant's `Build`, a small array is built in place.
    fn array_constant(&mut self, ty: &Ty, value: &ConstValue, span: Span) {
        /// Above this many values an array in a constant gets a class of its own, which
        /// bounds the program's size when constants are made of constants.
        const IN_PLACE: usize = 64;
        let cil = types::cil_type(self.cx, ty, span);
        if is_zero(value) {
            let tmp = self.scratch(ty, span);
            self.ldloca(tmp);
            self.op(format!("initobj {}", types::type_token(&cil)), 1, 0);
            self.ldloc(tmp);
            return;
        }
        if self.in_constant && value.size_within(IN_PLACE).is_some() {
            self.build_array(ty, value, span);
            return;
        }
        let index = self.cx.const_array(ty, value, span);
        if ty.has_ref() {
            let class = self.cx.const_arrays[index].class.clone();
            self.op(format!("call {cil} {class}::'Build'()"), 0, 1);
        } else {
            self.const_array_field("ldsfld", index, span);
        }
    }

    /// Pushes a constant array built from its elements.
    fn build_array(&mut self, ty: &Ty, value: &ConstValue, span: Span) {
        let Ty::Array(elem, _) = ty else {
            panic!("array constant of non-array type {ty:?}")
        };
        let operand = |value: &ConstValue| {
            Operand::Constant(Constant {
                ty: (**elem).clone(),
                value: value.clone(),
                span,
            })
        };
        match value {
            ConstValue::Array(values) => {
                let operands: Vec<Operand> = values.iter().map(operand).collect();
                self.array_literal(ty, elem, &operands, span);
            }
            ConstValue::Repeat(value, n) => self.repeat(ty, &operand(value), *n, span),
            _ => panic!("array constant without elements"),
        }
    }

    /// Fills the field `Value` of `class`, which holds zeros, with the large constant array
    /// `value`, element by element where they are large too.
    fn fill_field(&mut self, ty: &Ty, value: &ConstValue, class: &str, span: Span) {
        let cil = types::cil_type(self.cx, ty, span);
        self.op(format!("ldsflda {cil} {class}::'Value'"), 0, 1);
        self.fill(ty, value, span);
    }

    /// Stores the constant `value` of type `ty` at the address on the stack, whose memory
    /// holds zeros.
    fn fill(&mut self, ty: &Ty, value: &ConstValue, span: Span) {
        if is_zero(value) {
            self.op("pop", 1, 0);
            return;
        }
        if !is_large(ty) {
            let constant = Operand::Constant(Constant {
                ty: ty.clone(),
                value: value.clone(),
                span,
            });
            self.operand_value(&constant, span);
            self.store_indirect(ty, span);
            return;
        }
        if let (Ty::Tuple(tys), ConstValue::Tuple(values)) = (ty, value) {
            let at = self.scratch(&Ty::mut_ref(ty.clone()), span);
            self.stloc(at);
            for (i, (elem, value)) in tys.iter().zip(values).enumerate() {
                if types::has_no_value(elem) {
                    continue;
                }
                self.ldloc(at);
                let (rest, field) = self.cx.field_path(ty, i, elem, span);
                for hop in rest.into_iter().chain([field]) {
                    self.op(format!("ldflda {hop}"), 1, 1);
                }
                self.fill(elem, value, span);
            }
            return;
        }
        let Ty::Array(elem, n) = ty else {
            unreachable!("a large constant is an array or a tuple")
        };
        let sp = self.scratch(&Ty::mut_ref(Ty::Slice(elem.clone())), span);
        self.array_span(ty, true, span);
        self.stloc(sp);
        let class = types::span_class(self.cx, elem, true, span);
        let element = format!("call instance !0& valuetype {class}::get_Item(int32)");
        match value {
            ConstValue::Array(values) => {
                for (i, value) in values.iter().enumerate() {
                    self.ldloca(sp);
                    self.ldc_array_len(i as u64, span);
                    self.op(element.clone(), 2, 1);
                    self.fill(elem, value, span);
                }
            }
            ConstValue::Repeat(value, _) if is_large(elem) => {
                // The first element is filled, then copied into each of the others.
                self.ldloca(sp);
                self.ldc_i4(0);
                self.op(element.clone(), 2, 1);
                self.fill(elem, value, span);
                let cil = types::cil_type(self.cx, elem, span);
                let index = self.scratch(&Ty::Prim(PrimTy::I32), span);
                let (next, done) = (self.fresh_label(), self.fresh_label());
                self.ldc_i4(1);
                self.stloc(index);
                self.label(&next);
                self.ldloc(index);
                self.ldc_array_len(*n, span);
                self.op(format!("bge {done}"), 2, 0);
                self.ldloca(sp);
                self.ldloc(index);
                self.op(element.clone(), 2, 1);
                self.ldloca(sp);
                self.ldc_i4(0);
                self.op(element, 2, 1);
                self.op(format!("cpobj {}", types::type_token(&cil)), 2, 0);
                self.ldloc(index);
                self.ldc_i4(1);
                self.op("add", 2, 1);
                self.stloc(index);
                self.op(format!("br {next}"), 0, 0);
                self.label(&done);
            }
            ConstValue::Repeat(value, _) => {
                self.ldloca(sp);
                let constant = Operand::Constant(Constant {
                    ty: (**elem).clone(),
                    value: (**value).clone(),
                    span,
                });
                self.operand_value(&constant, span);
                let fill = format!("call instance void valuetype {class}::Fill(!0)");
                self.op(fill, 2, 0);
            }
            _ => unreachable!("an array constant without elements"),
        }
    }

    /// `ldsfld` or `ldsflda` of the field that holds the constant array `index`.
    fn const_array_field(&mut self, op: &str, index: usize, span: Span) {
        let ConstArray { ty, class, .. } = self.cx.const_arrays[index].clone();
        let cil = types::cil_type(self.cx, &ty, span);
        self.op(format!("{op} {cil} {class}::'Value'"), 0, 1);
    }

    fn float_const(&mut self, f: f64, single: bool) {
        let text = if single {
            #[allow(clippy::cast_possible_truncation)]
            let v = f as f32;
            if v.is_finite() {
                format!("ldc.r4 {v:?}")
            } else {
                format!("ldc.r4 float32(0x{:08X})", v.to_bits())
            }
        } else if f.is_finite() {
            format!("ldc.r8 {f:?}")
        } else {
            format!("ldc.r8 float64(0x{:016X})", f.to_bits())
        };
        self.op(text, 0, 1);
    }

    /// Pushes an `Int` or `Uint` constant of type `ty`, which the MIR validator admits for
    /// integer types only (`constant_matches`).
    fn typed_int_const(&mut self, bits: u128, ty: &Ty, span: Span) {
        if let Some(p) = ty.as_prim().filter(|p| p.is_integer()) {
            self.int_const(bits, p);
        } else {
            self.cx.error(
                ErrorCode::INTERNAL_ERROR,
                "internal error: an integer constant of a non-integer type reached code generation",
                span,
                "the MIR validator admits integer constants of integer types only",
            );
            self.ldc_i4(0);
        }
    }

    fn rvalue(&mut self, rvalue: &Rvalue, result_ty: &Ty, span: Span) {
        match rvalue {
            Rvalue::Aggregate(AggregateKind::Array(elem), operands) => {
                self.array_literal(result_ty, elem, operands, span);
            }
            Rvalue::Repeat(operand, n) => self.repeat(result_ty, operand, *n, span),
            Rvalue::Len(place) => self.len(place, span),
            Rvalue::PointerCoercion(operand, to) => self.pointer_coercion(operand, to, span),
            Rvalue::Subslice(base, bounds) => self.subslice(base, bounds, span),
            Rvalue::Use(op) => self.operand(op, span),
            Rvalue::Ref(kind, place) => {
                let pointee = place.ty(self.body);
                if types::has_no_value(&pointee) {
                    // `assign` stores no reference to `()` or `!` (decision 64).
                    self.cx.unsupported("a reference to `()`", span);
                    self.ldc_i4(0);
                } else {
                    self.addr(place, span);
                    if let Ty::Slice(elem) = &pointee {
                        // The address of a slice is its span: a shared reborrow of a
                        // `&mut [T]` (`&*s`) views the `Span<T>` as a `ReadOnlySpan<T>`.
                        if self.slice_source_is_mut(place) && !kind.mutability().is_mut() {
                            self.span_to_read_only(elem, span);
                        }
                    }
                }
            }
            Rvalue::UnaryOp(op, operand) => self.unary(*op, operand, span),
            Rvalue::BinaryOp(op, lhs, rhs) => self.binary(*op, lhs, rhs, span),
            Rvalue::Cast(operand, to) => {
                let from = operand.ty(self.body);
                self.operand(operand, span);
                if let Ty::Adt(def, args) = from {
                    // A fieldless enum casts to its discriminant: the tag of the value.
                    let tag = self.cx.tag_field_ref(def, &args, span);
                    self.op(format!("ldfld {tag}"), 1, 1);
                    let tag_ty = Ty::Prim(self.cx.tag_type(def));
                    self.cast(&tag_ty, to, span);
                } else {
                    self.cast(&from, to, span);
                }
            }
            Rvalue::Discriminant(place) => {
                let Ty::Adt(def, args) = place.ty(self.body) else {
                    unreachable!("a discriminant of an enum")
                };
                self.addr(place, span);
                let tag = self.cx.tag_field_ref(def, &args, span);
                self.op(format!("ldfld {tag}"), 1, 1);
                let tag_ty = Ty::Prim(self.cx.tag_type(def));
                self.cast(&tag_ty, &Ty::Prim(PrimTy::Isize), span);
            }
            Rvalue::Aggregate(AggregateKind::Tuple, operands) => {
                self.tuple(result_ty, operands, span);
            }
            Rvalue::Aggregate(AggregateKind::Adt(..) | AggregateKind::Variant(..), _) => {
                // Handled by `assign`; an aggregate elsewhere would need staging.
                self.cx
                    .unsupported("a struct literal in this position", span);
                self.ldc_i4(0);
            }
        }
    }

    // ----------------------------------------------------------------------------------
    // Arrays and slices (decision 61)
    // ----------------------------------------------------------------------------------

    /// Whether the slice place `place` (`*r`) is reached through a `&mut [T]`, whose span
    /// is a `Span<T>`, rather than a `&[T]` (`ReadOnlySpan<T>`).
    fn slice_source_is_mut(&self, place: &Place) -> bool {
        let mut reference = Self::parent(place);
        if let Some(PlaceElem::Subslice { .. }) = place.projection.last() {
            // Part of a slice is reached as the slice is.
            reference = Self::parent(&reference);
        }
        matches!(reference.ty(self.body), Ty::Ref(m, _) if m.is_mut())
    }

    /// `Span<T>` to `ReadOnlySpan<T>` (or the views of decision 77), on the value on top
    /// of the stack.
    fn span_to_read_only(&mut self, elem: &Ty, span: Span) {
        let mutable = types::span_class(self.cx, elem, true, span);
        let open_mut = types::span_open(self.cx, elem, true);
        let open = types::span_open(self.cx, elem, false);
        self.op(
            format!("call valuetype {open}<!0> valuetype {mutable}::op_Implicit(valuetype {open_mut}<!0>)"),
            1,
            1,
        );
    }

    /// Pushes a span over the elements of the array whose address is on the stack:
    /// `MemoryMarshal.CreateSpan(ref a.Element, N)` (`CreateReadOnlySpan` for a shared
    /// view; the generated view's constructor for elements that hold references, decision
    /// 77). An empty array has no element to start a span at: the address is dropped and
    /// an empty span pushed.
    fn array_span(&mut self, array: &Ty, mutable: bool, span: Span) {
        let Ty::Array(elem, n) = array else {
            unreachable!("a span over a non-array")
        };
        let elem_cil = types::stored_type(self.cx, elem, span);
        if *n == 0 {
            self.op("pop", 1, 0);
            let span_ty = Ty::Ref(
                Mutability::from_bool(mutable),
                Box::new(Ty::Slice(elem.clone())),
            );
            let tmp = self.scratch(&span_ty, span);
            let cil = types::cil_type(self.cx, &span_ty, span);
            self.ldloca(tmp);
            self.op(format!("initobj {}", types::type_token(&cil)), 1, 0);
            self.ldloc(tmp);
            return;
        }
        let array_cil = types::cil_type(self.cx, array, span);
        let array_name = array_cil.trim_start_matches("valuetype ");
        self.op(
            format!(
                "ldflda {elem_cil} {array_name}::{}",
                types::ARRAY_ELEMENT_FIELD
            ),
            1,
            1,
        );
        self.ldc_array_len(*n, span);
        let create = types::span_over(self.cx, elem, mutable, span);
        self.op(create, 2, 1);
    }

    /// Pushes the length `n` of an array, or an index into one, as an `int32`. A longer
    /// array is E0500 ([`Cx::array_len`]); no IL is written then, whatever is pushed.
    fn ldc_array_len(&mut self, n: u64, span: Span) {
        let len = self.cx.array_len(n, span).unwrap_or(0);
        self.ldc_i4(len);
    }

    /// Makes the elements of the array or slice place `base` reachable as a span and says
    /// where it is: an array's span is built into a scratch local; a slice behind a
    /// reference held by an argument or a local is used where it is, anything else is
    /// copied into a scratch local.
    fn element_span(&mut self, base: &Place, span: Span) -> ElementSpan {
        match base.ty(self.body) {
            Ty::Array(elem, n) => {
                let span_ty = Ty::mut_ref(Ty::Slice(elem.clone()));
                let tmp = self.scratch(&span_ty, span);
                self.addr(base, span);
                self.array_span(&base.ty(self.body), true, span);
                self.stloc(tmp);
                ElementSpan {
                    slot: Slot::Local(tmp),
                    elem: *elem,
                    mutable: true,
                    len: Some(n),
                }
            }
            ty @ (Ty::Slice(_) | Ty::Prim(PrimTy::Str)) => {
                // A `str` is a slice of UTF-16 code units (decision 7).
                let elem = match ty {
                    Ty::Slice(elem) => elem,
                    _ => Box::new(Ty::CHAR),
                };
                let reference = Self::parent(base);
                let mutable = self.slice_source_is_mut(base);
                if reference.is_local() && !self.stackable[reference.local.index()] {
                    let slot = self.slots[reference.local.index()];
                    if matches!(slot, Slot::Arg(_) | Slot::Local(_)) {
                        return ElementSpan {
                            slot,
                            elem: *elem,
                            mutable,
                            len: None,
                        };
                    }
                }
                let span_ty = Ty::Ref(
                    Mutability::from_bool(mutable),
                    Box::new(Ty::Slice(elem.clone())),
                );
                let tmp = self.scratch(&span_ty, span);
                self.load(&reference, span);
                self.stloc(tmp);
                ElementSpan {
                    slot: Slot::Local(tmp),
                    elem: *elem,
                    mutable,
                    len: None,
                }
            }
            other => panic!("an element of non-array type {other:?}"),
        }
    }

    /// Pushes the address of the span an [`ElementSpan`] describes.
    fn span_address(&mut self, es: &ElementSpan) {
        match es.slot {
            Slot::Arg(i) => self.short("ldarga", i, 0, 1),
            Slot::Local(i) => self.ldloca(i),
            Slot::Static(_) | Slot::None => unreachable!("a span is in an argument or a local"),
        }
    }

    /// Pushes the length of an [`ElementSpan`] as a `native int`, or (`unsigned`) as the
    /// `usize` it is.
    fn span_len(&mut self, es: &ElementSpan, unsigned: bool, span: Span) {
        let conv = if unsigned { "conv.u" } else { "conv.i" };
        if let Some(n) = es.len {
            self.ldc_array_len(n, span);
        } else {
            self.span_address(es);
            let class = types::span_class(self.cx, &es.elem, es.mutable, span);
            self.op(
                format!("call instance int32 valuetype {class}::get_Length()"),
                1,
                1,
            );
        }
        self.op(conv, 1, 1);
    }

    /// Pushes the address of element `index` of the array or slice place `base`, after
    /// checking the index against the length: `index < len` as unsigned native integers
    /// (the index is a `usize`; the length, never negative, widened with `conv.i`, the
    /// shape after which `RyuJIT` drops the span's own check in a loop), else
    /// `Checks.IndexOutOfBounds(len, index, location)`, rustc's panic.
    fn element_addr(&mut self, base: &Place, index: Local, span: Span) {
        let es = self.element_span(base, span);
        let index_place = Place::local(index);
        let ok = self.fresh_label();
        self.load(&index_place, span);
        self.span_len(&es, false, span);
        self.op(format!("blt.un {ok}"), 2, 0);
        if let Some(location) = self.location_op(span) {
            self.span_len(&es, true, span);
            self.load(&index_place, span);
            self.op(location, 0, 1);
            self.op(
                format!(
                    "call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Checks::IndexOutOfBounds(native uint, native uint, string)"
                ),
                3,
                0,
            );
        } else {
            self.op("ldstr \"index out of bounds\"", 0, 1);
            self.op(
                format!("call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Panic::Fail(string)"),
                1,
                0,
            );
        }
        self.throw_after_helper();
        self.label(&ok);
        self.span_address(&es);
        self.load(&index_place, span);
        self.op("conv.i4", 1, 1);
        self.span_item(&es, span);
    }

    /// Replaces the address of the span `es` and the `int32` index on the stack by the
    /// address of the element.
    fn span_item(&mut self, es: &ElementSpan, span: Span) {
        let class = types::span_class(self.cx, &es.elem, es.mutable, span);
        let ret = if es.mutable {
            "!0&".to_owned()
        } else {
            format!("!0& {}", types::IN_MODREQ)
        };
        self.op(
            format!("call instance {ret} valuetype {class}::get_Item(int32)"),
            2,
            1,
        );
    }

    /// Pushes the address of the element a slice pattern matches in the array or slice place
    /// `base`: `offset` from the front, or `from_end` from the end, where 1 is the last.
    /// The pattern's length test passed, so nothing is checked here: an array's element is
    /// reached from its first, a slice's by its span's indexer.
    fn constant_element_addr(&mut self, base: &Place, offset: u64, from_end: bool, span: Span) {
        if let array @ Ty::Array(..) = base.ty(self.body) {
            self.addr(base, span);
            self.array_element_addr(&array, offset, span);
            return;
        }
        let es = self.element_span(base, span);
        self.span_address(&es);
        self.offset_from(&es, offset, from_end, span);
        self.span_item(&es, span);
    }

    /// Pushes the offset from the front of the span `es` of what is `offset` from the
    /// front, or `from_end` from the end, as an `int32`.
    fn offset_from(&mut self, es: &ElementSpan, offset: u64, from_end: bool, span: Span) {
        if !from_end {
            self.ldc_array_len(offset, span);
            return;
        }
        self.span_address(es);
        let class = types::span_class(self.cx, &es.elem, es.mutable, span);
        self.op(
            format!("call instance int32 valuetype {class}::get_Length()"),
            1,
            1,
        );
        self.ldc_array_len(offset, span);
        self.op("sub", 2, 1);
    }

    /// Replaces the address of an array of type `array` on the stack by the address of its
    /// element `offset`, which exists: its field `Element` is the first, and the others
    /// follow it (an inline array).
    fn array_element_addr(&mut self, array: &Ty, offset: u64, span: Span) {
        let Ty::Array(elem, _) = array else {
            unreachable!("an element of a non-array")
        };
        let elem_cil = types::stored_type(self.cx, elem, span);
        let array_cil = types::cil_type(self.cx, array, span);
        let array_name = array_cil.trim_start_matches("valuetype ");
        self.op(
            format!(
                "ldflda {elem_cil} {array_name}::{}",
                types::ARRAY_ELEMENT_FIELD
            ),
            1,
            1,
        );
        if offset > 0 {
            self.ldc_array_len(offset, span);
            self.op(
                format!("call !!0& {}::Add<{elem_cil}>(!!0&, int32)", types::UNSAFE),
                2,
                1,
            );
        }
    }

    /// Pushes the address of the part of the array place `base` that begins at its element
    /// `from`, as the array type `part`: what an `x @ ..` of an array is (decision 123). An
    /// inline array is its elements one after the other, whatever its length, so the
    /// address of an element is that of a shorter array beginning there. An empty part has
    /// no element of its own: the array's address stands for it.
    fn part_of_array_addr(&mut self, base: &Place, from: u64, part: &Ty, span: Span) {
        let array = base.ty(self.body);
        self.addr(base, span);
        let from_cil = if matches!(part, Ty::Array(_, 0)) {
            types::cil_type(self.cx, &array, span)
        } else {
            self.array_element_addr(&array, from, span);
            let Ty::Array(elem, _) = part else {
                unreachable!("part of an array is an array")
            };
            types::stored_type(self.cx, elem, span)
        };
        let part_cil = types::cil_type(self.cx, part, span);
        if from_cil != part_cil {
            self.op(
                format!(
                    "call !!1& {}::As<{from_cil}, {part_cil}>(!!0&)",
                    types::UNSAFE
                ),
                1,
                1,
            );
        }
    }

    /// Pushes the span of the slice place `base` without its first `from` and last `to`
    /// elements: what an `x @ ..` of a slice is. The pattern's length test passed.
    fn rest_of_slice(&mut self, base: &Place, from: u64, to: u64, span: Span) {
        let es = self.element_span(base, span);
        self.span_address(&es);
        self.ldc_array_len(from, span);
        self.offset_from(&es, from + to, true, span);
        let class = types::span_class(self.cx, &es.elem, es.mutable, span);
        let open = types::span_open(self.cx, &es.elem, es.mutable);
        self.op(
            format!("call instance valuetype {open}<!0> valuetype {class}::Slice(int32, int32)"),
            3,
            1,
        );
    }

    /// `[a, b, c]`: built in a scratch local through a span over its elements, then
    /// pushed.
    fn array_literal(&mut self, array: &Ty, elem: &Ty, operands: &[Operand], span: Span) {
        let tmp = self.scratch(array, span);
        let array_cil = types::cil_type(self.cx, array, span);
        if operands.is_empty() {
            self.ldloca(tmp);
            self.op(format!("initobj {}", types::type_token(&array_cil)), 1, 0);
            self.ldloc(tmp);
            return;
        }
        let span_ty = Ty::mut_ref(Ty::Slice(Box::new(elem.clone())));
        let sp = self.scratch(&span_ty, span);
        self.ldloca(tmp);
        self.array_span(array, true, span);
        self.stloc(sp);
        let class = types::span_class(self.cx, elem, true, span);
        for (i, op) in operands.iter().enumerate() {
            self.ldloca(sp);
            self.ldc_array_len(i as u64, span);
            self.op(
                format!("call instance !0& valuetype {class}::get_Item(int32)"),
                2,
                1,
            );
            self.operand_value(op, span);
            self.store_element(elem, span);
        }
        self.ldloc(tmp);
    }

    /// Stores a value of type `elem` at the element address below it on the stack: a
    /// reference in its `Ref<T>` wrapper (decision 77).
    fn store_element(&mut self, elem: &Ty, span: Span) {
        if Cx::is_byref(elem) {
            self.wrap(elem, span);
            let cil = types::stored_type(self.cx, elem, span);
            self.op(format!("stobj {}", types::type_token(&cil)), 2, 0);
        } else {
            self.store_indirect(elem, span);
        }
    }

    /// `[x; N]`: the operand is read once, then copied into every element with
    /// `Span<T>.Fill`; a zero constant (`[0; N]`, `[false; N]`) is just `initobj`.
    fn repeat(&mut self, array: &Ty, operand: &Operand, n: u64, span: Span) {
        let Ty::Array(elem, _) = array else {
            unreachable!("a repeat builds an array")
        };
        let array_cil = types::cil_type(self.cx, array, span);
        let is_zero = matches!(operand, Operand::Constant(c) if is_zero(&c.value));
        let tmp = self.scratch(array, span);
        if is_zero || n == 0 {
            if !is_zero {
                // `[x; 0]` never holds `x` (MIR building reads it elsewhere).
                self.operand_value(operand, span);
                self.op("pop", 1, 0);
            }
            self.ldloca(tmp);
            self.op(format!("initobj {}", types::type_token(&array_cil)), 1, 0);
            self.ldloc(tmp);
            return;
        }
        let value = self.scratch(elem, span);
        self.operand_value(operand, span);
        self.stloc(value);
        let span_ty = Ty::mut_ref(Ty::Slice(elem.clone()));
        let sp = self.scratch(&span_ty, span);
        self.ldloca(tmp);
        self.array_span(array, true, span);
        self.stloc(sp);
        self.ldloca(sp);
        self.ldloc(value);
        if Cx::is_byref(elem) {
            self.wrap(elem, span);
        }
        let class = types::span_class(self.cx, elem, true, span);
        self.op(
            format!("call instance void valuetype {class}::Fill(!0)"),
            2,
            0,
        );
        self.ldloc(tmp);
    }

    /// `Len(place)`: an array's length is its type's; a slice's is its span's.
    fn len(&mut self, place: &Place, span: Span) {
        match place.ty(self.body) {
            Ty::Array(_, n) => {
                // The place is `*r` for a reference `r` that may be waiting on the stack.
                self.addr(place, span);
                self.op("pop", 1, 0);
                self.int_const(u128::from(n), PrimTy::Usize);
            }
            Ty::Slice(_) | Ty::Prim(PrimTy::Str) => {
                let es = self.element_span(place, span);
                self.span_len(&es, true, span);
            }
            other => panic!("the length of non-array type {other:?}"),
        }
    }

    /// `Subslice(base, lo..hi)` (#10, decision 62): the span `base` sliced, after checking
    /// the bounds as unsigned native integers against its length and each other, in the
    /// order of rustc's checks: `hi <= len` (`hi < len` for `..=`), then `lo <= hi` (`lo
    /// <= hi + 1`; `lo <= len` without `hi`); a failure calls `Checks.StrSliceFail` or
    /// `Checks.SliceFail`, which find rustc's message. Once checked, both fit an `int32`.
    fn subslice(&mut self, base: &Operand, bounds: &SliceBounds, span: Span) {
        let ty = base.ty(self.body);
        let (elem, mutable, is_str) = match &ty {
            Ty::Ref(_, inner) if types::is_str(inner) => (Ty::CHAR, false, true),
            Ty::Ref(m, inner) => match &**inner {
                Ty::Slice(elem) => ((**elem).clone(), m.is_mut(), false),
                other => unreachable!("a sub-slice of {other:?}"),
            },
            other => unreachable!("a sub-slice of {other:?}"),
        };
        self.operand(base, span);
        if bounds.lo.is_none() && bounds.hi.is_none() {
            // `s[..]` is all of `s`.
            return;
        }
        let class = types::span_class(self.cx, &elem, mutable, span);
        let s = self.scratch(&ty, span);
        self.stloc(s);
        let fail = self.fresh_label();
        let ok = self.fresh_label();
        if let Some(hi) = &bounds.hi {
            self.operand(hi, span);
            self.span_length(s, &class);
            let branch = if bounds.inclusive { "bge.un" } else { "bgt.un" };
            self.op(format!("{branch} {fail}"), 2, 0);
        }
        // The order check is static when the start is 0, or both bounds are constants in
        // order (`a[1..3]`).
        let lo_const = bounds.lo.as_ref().and_then(Self::const_int);
        let ordered = match (lo_const, bounds.hi.as_ref().and_then(Self::const_int)) {
            (Some(0), _) => true,
            (Some(lo), Some(hi)) => lo <= hi + i128::from(bounds.inclusive),
            _ => false,
        };
        if let Some(lo) = bounds.lo.as_ref().filter(|_| !ordered) {
            self.operand(lo, span);
            self.slice_end(s, &class, bounds, span);
            self.op(format!("bgt.un {fail}"), 2, 0);
        }
        self.op(format!("br {ok}"), 0, 0);
        self.label(&fail);
        if let Some(location) = self.location_op(span) {
            match &bounds.lo {
                Some(lo) => self.operand(lo, span),
                None => self.int_const(0, PrimTy::Usize),
            }
            match &bounds.hi {
                Some(hi) => self.operand(hi, span),
                None => self.span_length(s, &class),
            }
            self.ldc_i4(i32::from(bounds.inclusive));
            self.span_length(s, &class);
            self.op(location, 0, 1);
            let helper = if is_str { "StrSliceFail" } else { "SliceFail" };
            self.op(
                format!(
                    "call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Checks::{helper}(native uint, native uint, bool, native uint, string)"
                ),
                5,
                0,
            );
        } else {
            self.op("ldstr \"slice index out of range\"", 0, 1);
            self.op(
                format!("call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Panic::Fail(string)"),
                1,
                0,
            );
        }
        self.throw_after_helper();
        self.label(&ok);
        // `s.Slice(lo, end - lo)`.
        self.ldloca(s);
        match &bounds.lo {
            Some(lo) => self.operand(lo, span),
            None => self.int_const(0, PrimTy::Usize),
        }
        self.op("conv.i4", 1, 1);
        self.slice_end(s, &class, bounds, span);
        if let Some(lo) = &bounds.lo {
            self.operand(lo, span);
            self.op("sub", 2, 1);
        }
        self.op("conv.i4", 1, 1);
        let open = types::span_open(self.cx, &elem, mutable);
        self.op(
            format!("call instance valuetype {open}<!0> valuetype {class}::Slice(int32, int32)"),
            3,
            1,
        );
    }

    /// Pushes the length of the span in scratch local `s` (of class `class`) as a `usize`.
    fn span_length(&mut self, s: u16, class: &str) {
        self.ldloca(s);
        self.op(
            format!("call instance int32 valuetype {class}::get_Length()"),
            1,
            1,
        );
        self.op("conv.u", 1, 1);
    }

    /// Pushes the exclusive end of a sub-slice: `hi`, `hi + 1` for `..=hi` (checked to be
    /// below the length first, so it does not overflow), or the length without `hi`.
    fn slice_end(&mut self, s: u16, class: &str, bounds: &SliceBounds, span: Span) {
        match &bounds.hi {
            Some(hi) => {
                self.operand(hi, span);
                if bounds.inclusive {
                    self.ldc_i4(1);
                    self.op("conv.u", 1, 1);
                    self.op("add", 2, 1);
                }
            }
            None => self.span_length(s, class),
        }
    }

    /// A reference coerced to a span: `&[T; N]` (`&mut`) to `&[T]` (`&mut [T]`), or a
    /// `&mut [T]` (`Span<T>`) to `&[T]` (`ReadOnlySpan<T>`).
    fn pointer_coercion(&mut self, operand: &Operand, to: &Ty, span: Span) {
        let from = operand.ty(self.body);
        self.operand(operand, span);
        match (&from, to) {
            (Ty::Ref(_, array), Ty::Ref(m, _)) if matches!(**array, Ty::Array(..)) => {
                self.array_span(array, m.is_mut(), span);
            }
            (Ty::Ref(_, slice), Ty::Ref(_, _)) => {
                let Ty::Slice(elem) = &**slice else {
                    unreachable!("a pointer coercion from a slice")
                };
                self.span_to_read_only(elem, span);
            }
            _ => unreachable!("pointer coercion of {from:?} to {to:?}"),
        }
    }

    fn aggregate(
        &mut self,
        place: &Place,
        def: DefId,
        args: &[Ty],
        operands: &[Operand],
        span: Span,
    ) {
        let adt = self.cx.typeck.items.adt(def).clone();
        let struct_name = self.cx.adt_class(def, args, span);
        let ty = Ty::Adt(def, args.into());
        // Build directly in the destination local unless an operand reads from it.
        let reads_dest = operands
            .iter()
            .any(|o| o.place().is_some_and(|p| p.local == place.local));
        let in_place = match (place.is_local(), self.slots[place.local.index()]) {
            (true, Slot::Local(i)) if !reads_dest => Some(i),
            _ => None,
        };
        let target = in_place.unwrap_or_else(|| self.scratch(&ty, span));
        self.ldloca(target);
        self.op(format!("initobj {struct_name}"), 1, 0);
        for (index, operand) in operands.iter().enumerate() {
            let field_ty = adt.field_ty(&adt.fields[index].ty, args);
            if types::has_no_value(&field_ty) {
                // A field of `()`, `&()` or an uninhabited type is never stored, and its
                // operand pushes nothing (decision 64); only an index in it is checked.
                self.operand(operand, span);
                continue;
            }
            self.ldloca(target);
            self.operand(operand, span);
            if Cx::is_byref(&field_ty) {
                // A reference field holds its wrapper (decision 64).
                self.wrap(&field_ty, span);
            }
            let field_ref = self.field_ref(&ty, index, &field_ty, span);
            self.op(format!("stfld {field_ref}"), 2, 0);
        }
        if in_place.is_none() {
            self.store(place, span, |this| this.ldloc(target));
        }
    }

    /// A variant of an enum, built like a struct: the whole value zeroed, the tag set to
    /// the discriminant, then each field of the payload.
    fn variant_aggregate(
        &mut self,
        place: &Place,
        def: DefId,
        variant: usize,
        args: &[Ty],
        operands: &[Operand],
        span: Span,
    ) {
        let adt = self.cx.typeck.items.adt(def).clone();
        let ty = Ty::Adt(def, args.into());
        let reads_dest = operands
            .iter()
            .any(|o| o.place().is_some_and(|p| p.local == place.local));
        let in_place = match (place.is_local(), self.slots[place.local.index()]) {
            (true, Slot::Local(i)) if !reads_dest => Some(i),
            _ => None,
        };
        let target = in_place.unwrap_or_else(|| self.scratch(&ty, span));
        self.ldloca(target);
        let class = self.cx.adt_class(def, args, span);
        self.op(format!("initobj {class}"), 1, 0);
        let tag_ty = self.cx.tag_type(def);
        self.ldloca(target);
        #[allow(clippy::cast_sign_loss)]
        let discr = adt.variant(variant).discr as u128;
        self.int_const(discr, tag_ty);
        let tag = self.cx.tag_field_ref(def, args, span);
        self.op(format!("stfld {tag}"), 2, 0);
        let payload = self.cx.payload_field_ref(def, args, variant, span);
        for (index, operand) in operands.iter().enumerate() {
            let field_ty = adt.field_ty(&adt.variant(variant).fields[index].ty, args);
            if types::has_no_value(&field_ty) {
                // A field of `()`, `&()` or an uninhabited type is never stored, and its
                // operand pushes nothing (decision 64); only an index in it is checked.
                self.operand(operand, span);
                continue;
            }
            self.ldloca(target);
            self.op(format!("ldflda {payload}"), 1, 1);
            self.operand(operand, span);
            if Cx::is_byref(&field_ty) {
                // A reference field holds its wrapper (decision 64).
                self.wrap(&field_ty, span);
            }
            let field_ref = self
                .cx
                .variant_field_ref(def, args, variant, index, &field_ty, span);
            self.op(format!("stfld {field_ref}"), 2, 0);
        }
        if in_place.is_none() {
            self.store(place, span, |this| this.ldloc(target));
        }
    }

    // ----------------------------------------------------------------------------------
    // Arithmetic
    // ----------------------------------------------------------------------------------

    fn checks(&self) -> bool {
        self.cx.options.overflow_checks
    }

    /// Truncates a stack value to a narrow integer type after wrapping arithmetic.
    fn narrow(&mut self, p: PrimTy) {
        if types::stack_width(p) == StackWidth::Narrow {
            self.op(format!("conv.{}", types::conv_suffix(p)), 1, 1);
        }
    }

    fn unary(&mut self, op: UnOp, operand: &Operand, span: Span) {
        let ty = operand.ty(self.body);
        let Some(p) = ty.as_prim() else {
            self.cx.unsupported("this unary operation", span);
            self.ldc_i4(0);
            return;
        };
        let wide = types::stack_width(p) == StackWidth::Wide;
        match op {
            UnOp::Neg if p.is_float() => {
                self.operand(operand, span);
                self.op("neg", 1, 1);
            }
            // `-C` for a constant item (MIR building folds `-literal` already): fold instead
            // of emitting `0 - C`, unless the negation overflows (`C` is the type's minimum)
            // in a checked build, which then panics at run time. Only a signed integer
            // constant is an `Int` (the MIR validator's `constant_matches`); a float one is
            // negated above, and `-` on an unsigned type is a type error (E0307).
            UnOp::Neg
                if matches!(operand, Operand::Constant(Constant { value: ConstValue::Int(i), .. })
                    if !self.checks() || negation_fits(*i, p)) =>
            {
                let Operand::Constant(Constant {
                    value: ConstValue::Int(i),
                    ty,
                    span,
                }) = operand
                else {
                    unreachable!()
                };
                #[allow(clippy::cast_sign_loss)]
                let bits = i.wrapping_neg() as u128;
                self.typed_int_const(bits, ty, *span);
            }
            UnOp::Neg if self.checks() => {
                // `0 - x`, checked like a subtraction: negating the minimum value panics,
                // as in Rust's debug builds.
                self.checked_arith(BinOp::Sub, p, None, operand, Check::NegateOverflow, span);
            }
            UnOp::Neg if wide => {
                self.operand(operand, span);
                let ty = types::prim_type(p).expect("128-bit types are lowered");
                self.wide_call(p, ty, "op_UnaryNegation", &[ty]);
            }
            UnOp::Neg => {
                self.operand(operand, span);
                self.op("neg", 1, 1);
                self.narrow(p);
            }
            UnOp::Not if wide => {
                self.operand(operand, span);
                let ty = types::prim_type(p).expect("128-bit types are lowered");
                self.wide_call(p, ty, "op_OnesComplement", &[ty]);
            }
            UnOp::Not if p == PrimTy::Bool => {
                self.operand(operand, span);
                self.ldc_i4(0);
                self.op("ceq", 2, 1);
            }
            UnOp::Not => {
                self.operand(operand, span);
                self.op("not", 1, 1);
                // The complement of a zero-extended value has high bits set.
                if p.is_unsigned_int() {
                    self.narrow(p);
                }
            }
        }
    }

    fn binary(&mut self, op: BinOp, lhs: &Operand, rhs: &Operand, span: Span) {
        let lty = lhs.ty(self.body);
        let rty = rhs.ty(self.body);
        // The operands of a comparison have the same type up to the mutability of a
        // reference (`check_binary`, `check_ref_comparison`), and `is_unit_like` and
        // `is_str_ref` accept both mutabilities, so the left one's type decides; only a
        // comparison takes `()` or `&str` operands.
        if op.is_comparison() && types::is_unit_like(&lty) {
            // `()` has one value: `==`, `<=`, `>=` hold, `!=`, `<`, `>` do not. Reading a
            // `()` operand has no effect, so neither is read.
            self.ldc_i4(i32::from(matches!(op, BinOp::Eq | BinOp::Le | BinOp::Ge)));
            return;
        }
        if op.is_comparison() && is_str_ref(&lty) {
            self.str_compare(op, lhs, rhs, span);
            return;
        }
        let (Some(lp), Some(rp)) = (lty.as_prim(), rty.as_prim()) else {
            self.cx.unsupported("this binary operation", span);
            self.ldc_i4(0);
            return;
        };
        if matches!(op, BinOp::Div | BinOp::Rem) {
            self.div_rem(op, lp, lhs, rhs, span);
            return;
        }
        if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul) && lp.is_integer() {
            let check = match op {
                BinOp::Add => Check::AddOverflow,
                BinOp::Sub => Check::SubtractOverflow,
                _ => Check::MultiplyOverflow,
            };
            self.int_arith(op, lp, lhs, rhs, check, span);
            return;
        }
        self.operand(lhs, span);
        self.operand(rhs, span);
        let wide = types::stack_width(lp) == StackWidth::Wide;
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul => self.arith(op, lp),
            BinOp::Div | BinOp::Rem => unreachable!(),
            BinOp::BitAnd if wide => self.wide_binary(lp, "op_BitwiseAnd"),
            BinOp::BitOr if wide => self.wide_binary(lp, "op_BitwiseOr"),
            BinOp::BitXor if wide => self.wide_binary(lp, "op_ExclusiveOr"),
            BinOp::BitAnd => self.op("and", 2, 1),
            BinOp::BitOr => self.op("or", 2, 1),
            BinOp::BitXor => self.op("xor", 2, 1),
            BinOp::Shl | BinOp::Shr => self.shift(op, lp, rp, span),
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                self.compare(op, lp);
            }
            BinOp::And | BinOp::Or => {
                unreachable!("short-circuit operators are lowered to control flow")
            }
        }
    }

    /// A comparison of two `&str` (#10): `Str.Equal` for `==` and `!=`, the sign of
    /// `Str.Compare` for the orderings (by UTF-16 code unit, decision 62).
    fn str_compare(&mut self, op: BinOp, lhs: &Operand, rhs: &Operand, span: Span) {
        self.operand(lhs, span);
        self.operand(rhs, span);
        if matches!(op, BinOp::Eq | BinOp::Ne) {
            self.op(
                format!("call bool [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Str::Equal({STR_SPAN}, {STR_SPAN})"),
                2,
                1,
            );
            if op == BinOp::Ne {
                self.ldc_i4(0);
                self.op("ceq", 2, 1);
            }
        } else {
            self.op(
                format!("call int32 [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Str::Compare({STR_SPAN}, {STR_SPAN})"),
                2,
                1,
            );
            self.ldc_i4(0);
            self.compare(op, PrimTy::I32);
        }
    }

    /// `lhs op rhs` for `+`, `-` and `*` on the integer type `p`: failing `check` on
    /// overflow in a debug build, wrapping in a release build.
    fn int_arith(
        &mut self,
        op: BinOp,
        p: PrimTy,
        lhs: &Operand,
        rhs: &Operand,
        check: Check,
        span: Span,
    ) {
        if self.checks() {
            self.checked_arith(op, p, Some(lhs), rhs, check, span);
        } else {
            self.operand(lhs, span);
            self.operand(rhs, span);
            self.arith(op, p);
        }
    }

    /// `+`, `-`, `*` on floats, and on integers in release builds: wrapping.
    fn arith(&mut self, op: BinOp, p: PrimTy) {
        let (name, method) = match op {
            BinOp::Add => ("add", "op_Addition"),
            BinOp::Sub => ("sub", "op_Subtraction"),
            BinOp::Mul => ("mul", "op_Multiply"),
            _ => unreachable!(),
        };
        if types::stack_width(p) == StackWidth::Wide {
            self.wide_binary(p, method);
        } else {
            // Narrow types compute at `int32` width and truncate.
            self.op(name, 2, 1);
            self.narrow(p);
        }
    }

    /// `lhs op rhs` on an integer type in a debug build: fails `check` at `span`
    /// when the exact result does not fit `p` (decision 43). `lhs` is `None` for negation,
    /// which is `0 - rhs`. Narrow types compute exactly at `int32` width and 32-bit types
    /// at `int64` width, then check that the result survives truncation; 64- and 128-bit
    /// types call `Sabiko.Runtime.Arithmetic`'s `AddOverflows`/`SubOverflows`/
    /// `MulOverflows`, which return the wrapped result through a scratch local.
    fn checked_arith(
        &mut self,
        op: BinOp,
        p: PrimTy,
        lhs: Option<&Operand>,
        rhs: &Operand,
        check: Check,
        span: Span,
    ) {
        let (name, helper) = match op {
            BinOp::Add => ("add", "AddOverflows"),
            BinOp::Sub => ("sub", "SubOverflows"),
            BinOp::Mul => ("mul", "MulOverflows"),
            _ => unreachable!(),
        };
        match types::stack_width(p) {
            StackWidth::Narrow => {
                match lhs {
                    Some(l) => self.operand(l, span),
                    None => self.ldc_i4(0),
                }
                self.operand(rhs, span);
                self.op(name, 2, 1);
                self.check_fits(p, check, span);
            }
            StackWidth::I32 => {
                let widen = if p.is_signed_int() {
                    "conv.i8"
                } else {
                    "conv.u8"
                };
                match lhs {
                    Some(l) => {
                        self.operand(l, span);
                        self.op(widen, 1, 1);
                    }
                    None => self.ldc_i8(0),
                }
                self.operand(rhs, span);
                self.op(widen, 1, 1);
                self.op(name, 2, 1);
                self.check_fits(p, check, span);
            }
            StackWidth::I64 | StackWidth::Native | StackWidth::Wide => {
                match lhs {
                    Some(l) => self.operand(l, span),
                    None => self.zero(p),
                }
                self.operand(rhs, span);
                let result = self.scratch(&Ty::Prim(p), span);
                self.ldloca(result);
                let ty = types::prim_type(p).expect("integer types are lowered");
                self.op(
                    format!(
                        "call bool [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Arithmetic::{helper}({ty}, {ty}, {ty}&)"
                    ),
                    3,
                    1,
                );
                let ok = self.fresh_label();
                self.op(format!("brfalse {ok}"), 1, 0);
                self.panic_at(check, span);
                self.label(&ok);
                self.ldloc(result);
            }
        }
    }

    /// The debug-build check after an exact computation in a wider stack type (`int32` for
    /// the narrow types, `int64` for the 32-bit ones): panics unless truncating the result
    /// to `p` and extending it back gives the same value, then leaves it as a `p` value.
    fn check_fits(&mut self, p: PrimTy, check: Check, span: Span) {
        let suffix = types::conv_suffix(p);
        let wide_stack = types::stack_width(p) == StackWidth::I32;
        let ok = self.fresh_label();
        self.op("dup", 1, 2);
        self.op("dup", 1, 2);
        self.op(format!("conv.{suffix}"), 1, 1);
        if wide_stack {
            self.op(
                if p.is_signed_int() {
                    "conv.i8"
                } else {
                    "conv.u8"
                },
                1,
                1,
            );
        }
        self.op(format!("beq {ok}"), 2, 0);
        self.panic_at(check, span);
        self.label(&ok);
        if wide_stack {
            self.op(format!("conv.{suffix}"), 1, 1);
        }
    }

    /// The failure of `check` at `span`: calls its throw helper in `Sabiko.Runtime.Checks`
    /// with the location (`file:line:column`), which raises the `PanicException` with
    /// Rust's message. A span without source text (never produced for checks today) falls
    /// back to `Panic::Fail(message)`, without a location.
    fn panic_at(&mut self, check: Check, span: Span) {
        if let Some(location) = self.location_op(span) {
            self.op(location, 0, 1);
            self.op(
                format!(
                    "call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Checks::{}(string)",
                    check.helper()
                ),
                1,
                0,
            );
        } else {
            self.op(format!("ldstr {}", types::il_string(check.message())), 0, 1);
            self.op(
                format!("call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Panic::Fail(string)"),
                1,
                0,
            );
        }
        self.throw_after_helper();
    }

    /// Ends the block after a call to a throw helper, which never returns. The `throw` is
    /// never reached; it tells the verifier that control does not fall through and the
    /// JIT that the block is cold. `throw` empties the stack, so the continuation after the
    /// panic sees whatever it had before.
    fn throw_after_helper(&mut self) {
        self.op("ldnull", 0, 1);
        self.op("throw", 1, 0);
    }

    /// The integer value of a constant operand, if it is one.
    fn const_int(operand: &Operand) -> Option<i128> {
        match operand {
            Operand::Constant(c) => match c.value {
                ConstValue::Int(i) => Some(i),
                ConstValue::Uint(u) => i128::try_from(u).ok(),
                _ => None,
            },
            _ => None,
        }
    }

    /// `/` and `%` with Rust's checks and messages in every build mode: a zero divisor
    /// panics, and for signed types so does `MIN / -1` (`MIN % -1`). The CLR traps both for
    /// `int32` and wider, but with its own messages, and computes narrow types at `int32`
    /// width where `MIN % -1` is simply 0; so the checks are emitted explicitly, and folded
    /// away when a constant operand rules them out. Operands are pure (places and
    /// constants), so each check pushes them again.
    fn div_rem(&mut self, op: BinOp, p: PrimTy, lhs: &Operand, rhs: &Operand, span: Span) {
        let (name, zero_check, overflow_check) = if op == BinOp::Div {
            ("div", Check::DivideByZero, Check::DivideOverflow)
        } else {
            ("rem", Check::RemainderByZero, Check::RemainderOverflow)
        };
        if p.is_float() {
            self.operand(lhs, span);
            self.operand(rhs, span);
            self.op(name, 2, 1);
            return;
        }
        let rhs_const = Self::const_int(rhs);
        let lhs_const = Self::const_int(lhs);
        match rhs_const {
            Some(0) => {
                self.panic_at(zero_check, span);
                // Unreachable, but the store that follows expects a value.
                self.ldc_i4(0);
                return;
            }
            Some(_) => {}
            None => {
                let ok = self.fresh_label();
                self.operand(rhs, span);
                if types::stack_width(p) == StackWidth::Wide {
                    self.zero(p);
                    self.branch_ne(p, &ok);
                } else {
                    self.op(format!("brtrue {ok}"), 1, 0);
                }
                self.panic_at(zero_check, span);
                self.label(&ok);
            }
        }
        // `MIN` of the signed type, by sign extension (`-(1 << 127)` would overflow).
        let min = p
            .int_bits()
            .map_or(i128::MIN, |bits| i128::MIN >> (128 - bits));
        let may_overflow = p.is_signed_int()
            && rhs_const.is_none_or(|r| r == -1)
            && lhs_const.is_none_or(|l| l == min);
        if may_overflow {
            let ok = self.fresh_label();
            if rhs_const.is_none() {
                self.operand(rhs, span);
                self.int_const(u128::MAX, p);
                self.branch_ne(p, &ok);
            }
            if lhs_const.is_none() {
                self.operand(lhs, span);
                #[allow(clippy::cast_sign_loss)]
                self.int_const(min as u128, p);
                self.branch_ne(p, &ok);
            }
            self.panic_at(overflow_check, span);
            self.label(&ok);
        }
        self.operand(lhs, span);
        self.operand(rhs, span);
        if types::stack_width(p) == StackWidth::Wide {
            let method = if op == BinOp::Div {
                "op_Division"
            } else {
                "op_Modulus"
            };
            self.wide_binary(p, method);
        } else {
            let un = if p.is_unsigned_int() { ".un" } else { "" };
            self.op(format!("{name}{un}"), 2, 1);
        }
    }

    fn shift(&mut self, op: BinOp, lp: PrimTy, rp: PrimTy, span: Span) {
        let bits = lp.int_bits().unwrap_or(32);
        let rwidth = types::stack_width(rp);
        if self.checks() {
            // Rust panics when the shift amount is not below the bit width; negative
            // amounts compare as huge unsigned values and panic too.
            let ok = self.fresh_label();
            self.op("dup", 1, 2);
            #[allow(clippy::cast_possible_wrap)]
            match rwidth {
                StackWidth::I64 => self.ldc_i8(i64::from(bits)),
                StackWidth::Native => {
                    self.ldc_i4(bits as i32);
                    self.op("conv.i", 1, 1);
                }
                StackWidth::Narrow | StackWidth::I32 => self.ldc_i4(bits as i32),
                StackWidth::Wide => {
                    // Compare as `u128`: reinterpret a signed amount first.
                    if rp == PrimTy::I128 {
                        self.wide_call(rp, types::UINT128, "op_Explicit", &[types::INT128]);
                    }
                    self.int_const(u128::from(bits), PrimTy::U128);
                    self.wide_compare(PrimTy::U128, "op_LessThan");
                }
            }
            if rwidth == StackWidth::Wide {
                self.op(format!("brtrue {ok}"), 1, 0);
            } else {
                self.op(format!("blt.un {ok}"), 2, 0);
            }
            let check = if op == BinOp::Shl {
                Check::ShiftLeftOverflow
            } else {
                Check::ShiftRightOverflow
            };
            self.panic_at(check, span);
            self.label(&ok);
            self.shift_amount_to_i4(rp);
        } else {
            self.shift_amount_to_i4(rp);
            #[allow(clippy::cast_possible_wrap)]
            self.ldc_i4((bits - 1) as i32);
            self.op("and", 2, 1);
        }
        if types::stack_width(lp) == StackWidth::Wide {
            // The operator methods mask the amount with 127 themselves; it is in range.
            let ty = types::prim_type(lp).expect("128-bit types are lowered");
            let method = if op == BinOp::Shl {
                "op_LeftShift"
            } else {
                // Arithmetic for `Int128`, logical for `UInt128`.
                "op_RightShift"
            };
            self.wide_call(lp, ty, method, &[ty, "int32"]);
            return;
        }
        match op {
            BinOp::Shl => {
                self.op("shl", 2, 1);
                // Shifting left never panics on the result; it truncates.
                self.narrow(lp);
            }
            _ if lp.is_unsigned_int() => self.op("shr.un", 2, 1),
            _ => self.op("shr", 2, 1),
        }
    }

    /// Truncates a shift amount of type `rp` on the stack to `int32`.
    fn shift_amount_to_i4(&mut self, rp: PrimTy) {
        match types::stack_width(rp) {
            StackWidth::I64 | StackWidth::Native => self.op("conv.i4", 1, 1),
            StackWidth::Wide => {
                let ty = types::prim_type(rp).expect("128-bit types are lowered");
                self.wide_call(rp, "int32", "op_Explicit", &[ty]);
            }
            StackWidth::Narrow | StackWidth::I32 => {}
        }
    }

    fn compare(&mut self, op: BinOp, p: PrimTy) {
        if types::stack_width(p) == StackWidth::Wide {
            let method = match op {
                BinOp::Eq => "op_Equality",
                BinOp::Ne => "op_Inequality",
                BinOp::Lt => "op_LessThan",
                BinOp::Le => "op_LessThanOrEqual",
                BinOp::Gt => "op_GreaterThan",
                BinOp::Ge => "op_GreaterThanOrEqual",
                _ => unreachable!(),
            };
            self.wide_compare(p, method);
            return;
        }
        let float = p.is_float();
        // Unsigned comparisons for unsigned integers, `bool` and `char`; the `.un` forms
        // on floats are the "unordered" ones, which make `<=`/`>=` false for NaN.
        let un = !p.is_signed_int() && !float;
        let suffix = |base: &str, unsigned: bool| {
            if unsigned {
                format!("{base}.un")
            } else {
                base.to_owned()
            }
        };
        match op {
            BinOp::Eq => self.op("ceq", 2, 1),
            BinOp::Ne => {
                self.op("ceq", 2, 1);
                self.ldc_i4(0);
                self.op("ceq", 2, 1);
            }
            BinOp::Lt => self.op(suffix("clt", un), 2, 1),
            BinOp::Gt => self.op(suffix("cgt", un), 2, 1),
            BinOp::Le => {
                self.op(suffix("cgt", un || float), 2, 1);
                self.ldc_i4(0);
                self.op("ceq", 2, 1);
            }
            BinOp::Ge => {
                self.op(suffix("clt", un || float), 2, 1);
                self.ldc_i4(0);
                self.op("ceq", 2, 1);
            }
            _ => unreachable!(),
        }
    }

    /// Converts the stack value from `from` to `to` with Rust `as` semantics.
    fn cast(&mut self, from: &Ty, to: &Ty, span: Span) {
        if from == to {
            return;
        }
        let (Some(fp), Some(tp)) = (from.as_prim(), to.as_prim()) else {
            self.cx.unsupported("this cast", span);
            return;
        };
        if types::stack_width(fp) == StackWidth::Wide || types::stack_width(tp) == StackWidth::Wide
        {
            self.wide_cast(fp, tp);
            return;
        }
        // `bool` and `char` behave as unsigned integers on the stack.
        let from_signed = fp.is_signed_int();
        match (fp.is_float(), tp.is_float()) {
            (false, false) => {
                let suffix = match tp {
                    PrimTy::I64 | PrimTy::U64 => {
                        if from_signed {
                            "i8"
                        } else {
                            "u8"
                        }
                    }
                    PrimTy::Isize | PrimTy::Usize => {
                        if from_signed {
                            "i"
                        } else {
                            "u"
                        }
                    }
                    _ => types::conv_suffix(tp),
                };
                self.op(format!("conv.{suffix}"), 1, 1);
            }
            (false, true) => {
                if !from_signed {
                    self.op("conv.r.un", 1, 1);
                }
                self.op(format!("conv.{}", types::conv_suffix(tp)), 1, 1);
            }
            (true, true) => self.op(format!("conv.{}", types::conv_suffix(tp)), 1, 1),
            (true, false) => {
                if types::stack_width(tp) == StackWidth::Narrow {
                    // The CLR saturates to `int32` only; clamp to the narrow range first.
                    let (min, max): (i64, i64) = match tp {
                        PrimTy::I8 => (i64::from(i8::MIN), i64::from(i8::MAX)),
                        PrimTy::I16 => (i64::from(i16::MIN), i64::from(i16::MAX)),
                        PrimTy::U8 => (0, i64::from(u8::MAX)),
                        _ => (0, i64::from(u16::MAX)),
                    };
                    self.op("conv.r8", 1, 1);
                    self.op(format!("ldc.r8 {min}."), 0, 1);
                    self.op(format!("ldc.r8 {max}."), 0, 1);
                    self.op(
                        "call float64 [System.Runtime]System.Math::Clamp(float64, float64, float64)",
                        3,
                        1,
                    );
                    // NaN clamps to NaN and converts to 0, as in Rust.
                    self.op("conv.i4", 1, 1);
                } else {
                    self.op(format!("conv.{}", types::conv_suffix(tp)), 1, 1);
                }
            }
        }
    }

    /// A cast from or to `i128`/`u128`, through the conversion operators of
    /// `System.Int128`/`System.UInt128`. Integer conversions follow Rust: widening
    /// sign-extends a signed source (`op_Implicit` into `Int128`, `op_Explicit` into
    /// `UInt128`) and zero-extends an unsigned one, narrowing truncates; float to 128-bit
    /// saturates with NaN as 0, as the BCL operators do. 128-bit to float goes through
    /// `Sabiko.Runtime.Arithmetic`, because the BCL rounds twice (via `double`) on the way
    /// to `float`.
    fn wide_cast(&mut self, fp: PrimTy, tp: PrimTy) {
        // `bool` sits on the stack as `int32` 0/1; pass it as a `uint8`.
        let from_ty = if fp == PrimTy::Bool {
            "uint8"
        } else {
            types::prim_type(fp).expect("primitive casts are lowered")
        };
        let to_ty = types::prim_type(tp).expect("primitive casts are lowered");
        if types::stack_width(fp) == StackWidth::Wide && types::stack_width(tp) == StackWidth::Wide
        {
            // `Int128` declares the conversion to `UInt128` and vice versa: a reinterpretation.
            self.wide_call(fp, to_ty, "op_Explicit", &[from_ty]);
        } else if types::stack_width(tp) == StackWidth::Wide {
            let method = if fp.is_float() || (tp == PrimTy::U128 && fp.is_signed_int()) {
                "op_Explicit"
            } else {
                "op_Implicit"
            };
            self.wide_call(tp, to_ty, method, &[from_ty]);
        } else if tp.is_float() {
            let method = if tp == PrimTy::F32 {
                "ToSingle"
            } else {
                "ToDouble"
            };
            self.op(
                format!(
                    "call {to_ty} [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Arithmetic::{method}({from_ty})"
                ),
                1,
                1,
            );
        } else {
            self.wide_call(fp, to_ty, "op_Explicit", &[from_ty]);
        }
    }

    // ----------------------------------------------------------------------------------
    // Calls
    // ----------------------------------------------------------------------------------

    fn call(
        &mut self,
        func: DefId,
        generic_args: &[Ty],
        args: &[Operand],
        destination: &Place,
        span: Span,
        fn_span: Span,
    ) {
        match self.cx.resolve.builtin(func) {
            Some(builtin @ (Builtin::Print | Builtin::PrintLine)) => {
                let arg_ty = args[0].ty(self.body);
                let overload = types::print_overload(&arg_ty).unwrap_or_else(|| {
                    self.cx.unsupported("printing a value of this type", span);
                    "int32"
                });
                self.operand(&args[0], span);
                self.op(
                    format!(
                        "call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Console::{}({overload})",
                        builtin.name()
                    ),
                    1,
                    0,
                );
            }
            Some(Builtin::Panic) => {
                self.operand(&args[0], span);
                if let Some(location) = self.location_op(span) {
                    self.op(location, 0, 1);
                    self.op(
                        format!(
                            "call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Panic::Fail({STR_SPAN}, string)"
                        ),
                        2,
                        0,
                    );
                } else {
                    self.op(
                        format!(
                            "call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Panic::Fail({STR_SPAN})"
                        ),
                        1,
                        0,
                    );
                }
            }
            None if self.cx.resolve.intrinsic(func).is_some() => {
                self.intrinsic_call(func, generic_args, args, destination, fn_span);
            }
            None => {
                let sig = self.cx.typeck.items.sig_at(func, generic_args, &[]);
                let name = sabiko_mir::mono::instance_symbol(
                    self.cx.resolve,
                    &self.cx.typeck.items,
                    func,
                    generic_args,
                );
                let ret = types::ret_type(self.cx, &sig.output, span);
                let mut params: Vec<String> = sig
                    .inputs
                    .iter()
                    .map(|t| types::param_type(self.cx, t, span))
                    .collect();
                // A `#[track_caller]` callee takes the call's location last.
                let location = if self.cx.resolve.is_track_caller(func) {
                    params.push("string".to_owned());
                    Some(
                        self.location_op(fn_span)
                            .unwrap_or_else(|| "ldnull".to_owned()),
                    )
                } else {
                    None
                };
                let pops = params.len();
                let callee = format!(
                    "call {ret} {}::{}({})",
                    self.cx.owner_class(func, generic_args, span),
                    types::quote(&name),
                    params.join(", ")
                );
                let returns_value = !types::has_no_value(&sig.output);
                if returns_value {
                    self.store(destination, span, |this| {
                        for a in args {
                            this.operand_value(a, span);
                        }
                        if let Some(location) = location {
                            this.op(location, 0, 1);
                        }
                        this.op(callee, pops, 1);
                    });
                } else {
                    for a in args {
                        self.operand_value(a, span);
                    }
                    if let Some(location) = location {
                        self.op(location, 0, 1);
                    }
                    self.op(callee, pops, 0);
                }
            }
        }
    }
}

/// A run-time check whose failure panics with Rust's message (decision 43). Each has a
/// throw helper in `Sabiko.Runtime.Checks` that takes the location and supplies the
/// message, so a failing check costs one `ldstr` and a `call` at its site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Check {
    AddOverflow,
    SubtractOverflow,
    MultiplyOverflow,
    /// A multiplication inside an integer's `pow` (the `PowMul` intrinsic).
    ExponentiateOverflow,
    NegateOverflow,
    DivideByZero,
    DivideOverflow,
    RemainderByZero,
    RemainderOverflow,
    ShiftLeftOverflow,
    ShiftRightOverflow,
}

impl Check {
    #[cfg(test)]
    pub(crate) const ALL: [Check; 11] = [
        Check::AddOverflow,
        Check::SubtractOverflow,
        Check::MultiplyOverflow,
        Check::ExponentiateOverflow,
        Check::NegateOverflow,
        Check::DivideByZero,
        Check::DivideOverflow,
        Check::RemainderByZero,
        Check::RemainderOverflow,
        Check::ShiftLeftOverflow,
        Check::ShiftRightOverflow,
    ];

    /// The method of `Sabiko.Runtime.Checks` that raises the panic.
    pub(crate) fn helper(self) -> &'static str {
        match self {
            Check::AddOverflow => "AddOverflow",
            Check::SubtractOverflow => "SubtractOverflow",
            Check::MultiplyOverflow => "MultiplyOverflow",
            Check::ExponentiateOverflow => "ExponentiateOverflow",
            Check::NegateOverflow => "NegateOverflow",
            Check::DivideByZero => "DivideByZero",
            Check::DivideOverflow => "DivideOverflow",
            Check::RemainderByZero => "RemainderByZero",
            Check::RemainderOverflow => "RemainderOverflow",
            Check::ShiftLeftOverflow => "ShiftLeftOverflow",
            Check::ShiftRightOverflow => "ShiftRightOverflow",
        }
    }

    /// Rust's panic message, which the helper raises.
    pub(crate) fn message(self) -> &'static str {
        match self {
            Check::AddOverflow => "attempt to add with overflow",
            Check::SubtractOverflow => "attempt to subtract with overflow",
            Check::MultiplyOverflow => "attempt to multiply with overflow",
            Check::ExponentiateOverflow => "attempt to exponentiate with overflow",
            Check::NegateOverflow => "attempt to negate with overflow",
            Check::DivideByZero => "attempt to divide by zero",
            Check::DivideOverflow => "attempt to divide with overflow",
            Check::RemainderByZero => "attempt to calculate the remainder with a divisor of zero",
            Check::RemainderOverflow => "attempt to calculate the remainder with overflow",
            Check::ShiftLeftOverflow => "attempt to shift left with overflow",
            Check::ShiftRightOverflow => "attempt to shift right with overflow",
        }
    }
}

/// `ldloc`, `stloc` or `ldloca` of local `i`, in its shortest form.
fn local_instr(op: LocalOp, i: u16) -> String {
    let name = match op {
        LocalOp::Load => "ldloc",
        LocalOp::Store => "stloc",
        LocalOp::Address => "ldloca",
    };
    match i {
        0..=3 if op != LocalOp::Address => format!("{name}.{i}"),
        0..=255 => format!("{name}.s {i}"),
        _ => format!("{name} {i}"),
    }
}

fn is_mut_ref(ty: &Ty) -> bool {
    matches!(ty, Ty::Ref(m, _) if m.is_mut())
}

/// Whether negating the constant `value` of the signed integer type `p` stays in range:
/// always but for the type's minimum.
fn negation_fits(value: i128, p: PrimTy) -> bool {
    let (min, max) = sabiko_types::consts::int_bounds(p);
    let max = i128::try_from(max).expect("a signed maximum fits i128");
    value
        .checked_neg()
        .is_some_and(|n| (min..=max).contains(&n))
}

/// `&str` (or `&mut str`).
fn is_str_ref(ty: &Ty) -> bool {
    matches!(ty, Ty::Ref(_, inner) if types::is_str(inner))
}

#[cfg(test)]
mod tests {
    use super::Check;

    /// Every throw helper exists in the runtime's source and raises exactly the message
    /// the check stands for (the run-time differential tests compare the messages with
    /// rustc's).
    #[test]
    fn check_helpers_raise_rusts_messages() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../runtime/Sabiko.Runtime/Checks.cs"
        );
        let src = std::fs::read_to_string(path).expect("runtime/Sabiko.Runtime/Checks.cs");
        for check in Check::ALL {
            let decl = format!("public static void {}(string location) =>", check.helper());
            let at = src
                .find(&decl)
                .unwrap_or_else(|| panic!("Checks.cs declares no `{decl}`"));
            let body = src[at + decl.len()..].trim_start();
            let expected = format!(
                "throw new PanicException(\"{}\", location);",
                check.message()
            );
            assert!(
                body.starts_with(&expected),
                "Checks.{} should be `{expected}`, is `{}`",
                check.helper(),
                body.lines().next().unwrap_or_default()
            );
        }
        assert!(src.contains(
            "public static void Unreachable() =>\n        throw new PanicException(\"internal error: entered unreachable code\");"
        ));
    }
}

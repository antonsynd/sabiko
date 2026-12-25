//! Human-readable MIR, in the style of rustc's `--emit=mir`.
//!
//! ```text
//! fn Add(_1: i32, _2: i32) -> i32 {
//!     let mut _0: i32;
//!     let _3: i32;                         // sum
//!
//!     bb0: {
//!         StorageLive(_3);
//!         _3 = Add(copy _1, copy _2);
//!         _0 = copy _3;
//!         StorageDead(_3);
//!         return;
//!     }
//! }
//! ```

use std::fmt::Write as _;

use sabiko_resolve::ResolveResults;
use sabiko_types::TypeckResults;

use crate::{
    AggregateKind, Body, CleanupDrop, FakeReadCause, Local, Operand, Place, PlaceElem, Rvalue,
    StatementKind, SubsliceKind, TerminatorKind,
};

/// Prints every body, separated by blank lines.
#[must_use]
pub fn print_bodies<'a>(
    bodies: impl IntoIterator<Item = &'a Body>,
    resolve: &ResolveResults,
    typeck: &TypeckResults,
) -> String {
    let mut out = String::new();
    for (i, body) in bodies.into_iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        print_body(body, resolve, typeck, &mut out);
    }
    out
}

/// [`print_bodies`] for the bodies of the user's program and their instances: the `core`
/// prelude's are left out (decision 90), as rustc's MIR dumps leave out `core`'s.
#[must_use]
pub fn print_user_bodies(
    bodies: &[Body],
    resolve: &ResolveResults,
    typeck: &TypeckResults,
) -> String {
    print_bodies(
        bodies.iter().filter(|b| !resolve.is_prelude(b.def)),
        resolve,
        typeck,
    )
}

pub fn print_body(body: &Body, resolve: &ResolveResults, typeck: &TypeckResults, out: &mut String) {
    let p = Printer {
        body,
        resolve,
        typeck,
    };
    let params: Vec<String> = body
        .args()
        .map(|l| format!("_{}: {}", l.0, p.ty(&body.local_decl(l).ty)))
        .collect();
    let ret = body.return_ty();
    // A generic body shows its type parameters; an instance (decision 82) its arguments.
    let generics: Vec<String> = if body.instance.is_empty() {
        resolve
            .generics(body.def)
            .iter()
            .map(|&g| resolve.def(g).name.clone())
            .collect()
    } else {
        body.instance.iter().map(|t| p.ty(t)).collect()
    };
    let generics = if generics.is_empty() {
        String::new()
    } else {
        format!("<{}>", generics.join(", "))
    };
    let _ = write!(
        out,
        "fn {}{generics}({})",
        resolve.qualified_name(body.def),
        params.join(", ")
    );
    if !ret.is_unit() {
        let _ = write!(out, " -> {}", p.ty(ret));
    }
    out.push_str(" {\n");
    // The return place is declared first (rustc order), then the non-argument locals.
    let mut decls: Vec<(usize, &crate::LocalDecl)> = vec![(0, &body.locals[0])];
    decls.extend(body.locals.iter().enumerate().skip(body.arg_count + 1));
    for (i, decl) in decls {
        let line = format!(
            "    let {}_{i}: {};",
            decl.mutability.prefix_str(),
            p.ty(&decl.ty)
        );
        match &decl.name {
            Some(name) => {
                let _ = writeln!(out, "{line:<40} // {name}");
            }
            None => {
                let _ = writeln!(out, "{line}");
            }
        }
    }
    // Cleanup scopes (decision 55): what a panic drops in the blocks they protect.
    for (i, cleanup) in body.cleanups.iter().enumerate() {
        let parent = cleanup
            .parent
            .map_or(String::new(), |c| format!(" in c{}", c.0));
        let drops: Vec<String> = cleanup.drops.iter().map(|d| p.cleanup_drop(d)).collect();
        let drops = if drops.is_empty() {
            "nothing".to_owned()
        } else {
            drops.join(", ")
        };
        let _ = writeln!(
            out,
            "    cleanup c{i}{parent}: _{} => {drops};",
            cleanup.local.0
        );
    }
    for bb in body.block_ids() {
        let data = body.block(bb);
        match data.cleanup {
            Some(c) => {
                let _ = write!(out, "\n    bb{} (cleanup c{}): {{\n", bb.0, c.0);
            }
            None => {
                let _ = write!(out, "\n    bb{}: {{\n", bb.0);
            }
        }
        for stmt in &data.statements {
            let _ = writeln!(out, "        {};", p.stmt(&stmt.kind));
        }
        if let Some(term) = &data.terminator {
            let _ = writeln!(out, "        {};", p.terminator(&term.kind));
        } else {
            out.push_str("        <no terminator>;\n");
        }
        out.push_str("    }\n");
    }
    out.push_str("}\n");
}

struct Printer<'a> {
    body: &'a Body,
    resolve: &'a ResolveResults,
    typeck: &'a TypeckResults,
}

impl Printer<'_> {
    fn ty(&self, ty: &sabiko_types::Ty) -> String {
        ty.display(self.resolve)
    }

    /// `drop(place)`, with the flag and the discriminants it is behind.
    fn cleanup_drop(&self, d: &CleanupDrop) -> String {
        let mut conds: Vec<String> = d.flag.iter().map(|flag| format!("_{}", flag.0)).collect();
        conds.extend(
            d.variants
                .iter()
                .map(|(e, discr)| format!("discriminant({}) == {discr}", self.place(e))),
        );
        if conds.is_empty() {
            format!("drop({})", self.place(&d.place))
        } else {
            format!("drop({}) if {}", self.place(&d.place), conds.join(" && "))
        }
    }

    fn place(&self, place: &Place) -> String {
        let mut s = format!("_{}", place.local.0);
        let mut ty = self.body.local_decl(place.local).ty.clone();
        let mut variant: Option<usize> = None;
        for elem in &place.projection {
            match elem {
                PlaceElem::Downcast(index) => {
                    let name = match &ty {
                        sabiko_types::Ty::Adt(def, _) => self
                            .typeck
                            .items
                            .adt(*def)
                            .variants()
                            .get(*index)
                            .map_or_else(|| index.to_string(), |v| v.name.clone()),
                        _ => index.to_string(),
                    };
                    s = format!("({s} as {name})");
                    variant = Some(*index);
                }
                PlaceElem::Deref => {
                    s = format!("(*{s})");
                    ty = match ty {
                        sabiko_types::Ty::Ref(_, inner) => *inner,
                        other => other,
                    };
                }
                PlaceElem::Field(index, field_ty) => {
                    let name = match &ty {
                        sabiko_types::Ty::Adt(def, _) => {
                            let adt = self.typeck.items.adt(*def);
                            let fields = match variant.take() {
                                Some(v) => &adt.variant(v).fields,
                                None => &adt.fields,
                            };
                            fields
                                .get(*index)
                                .map_or_else(|| index.to_string(), |f| f.name.clone())
                        }
                        _ => index.to_string(),
                    };
                    let _ = write!(s, ".{name}");
                    ty = field_ty.clone();
                }
                PlaceElem::Index(local) => {
                    let _ = write!(s, "[_{}]", local.0);
                    ty = elem.in_sequence(&ty).unwrap_or(ty);
                }
                // As rustc prints them: `[0 of 2]`, `[-1 of 2]`, `[1:3]`, `[1:-1]`; an
                // array's part dropped backwards is `[1:3 backwards]`.
                PlaceElem::ConstantIndex {
                    offset,
                    min_length,
                    from_end,
                } => {
                    let sign = if *from_end { "-" } else { "" };
                    let _ = write!(s, "[{sign}{offset} of {min_length}]");
                    ty = elem.in_sequence(&ty).unwrap_or(ty);
                }
                PlaceElem::Subslice { from, to, kind } => {
                    let _ = match kind {
                        SubsliceKind::Array => write!(s, "[{from}:{to}]"),
                        SubsliceKind::ArrayDroppedBackwards => write!(s, "[{from}:{to} backwards]"),
                        SubsliceKind::Slice => write!(s, "[{from}:-{to}]"),
                    };
                    ty = elem.in_sequence(&ty).unwrap_or(ty);
                }
            }
        }
        s
    }

    fn operand(&self, op: &Operand) -> String {
        match op {
            Operand::Copy(p) => format!("copy {}", self.place(p)),
            Operand::Move(p) => format!("move {}", self.place(p)),
            Operand::Constant(c) => format!("const {}", c.value.render(&c.ty, self.resolve)),
        }
    }

    fn rvalue(&self, rv: &Rvalue) -> String {
        match rv {
            Rvalue::Use(op) => self.operand(op),
            Rvalue::Ref(kind, place) => {
                let two_phase = match kind {
                    k if k.is_two_phase() => "two_phase ",
                    crate::BorrowKind::Fake(crate::FakeBorrowKind::Guard) => "fake ",
                    crate::BorrowKind::Fake(crate::FakeBorrowKind::Shallow) => "fake shallow ",
                    _ => "",
                };
                format!(
                    "&{two_phase}{}{}",
                    kind.mutability().prefix_str(),
                    self.place(place)
                )
            }
            Rvalue::UnaryOp(op, operand) => {
                format!("{op:?}({})", self.operand(operand))
            }
            Rvalue::BinaryOp(op, lhs, rhs) => {
                format!("{op:?}({}, {})", self.operand(lhs), self.operand(rhs))
            }
            Rvalue::Cast(op, ty) => format!("{} as {}", self.operand(op), self.ty(ty)),
            Rvalue::PointerCoercion(op, ty) => {
                format!("{} as {} (pointer coercion)", self.operand(op), self.ty(ty))
            }
            Rvalue::Repeat(op, n) => format!("[{}; {n}]", self.operand(op)),
            Rvalue::Len(place) => format!("Len({})", self.place(place)),
            Rvalue::Subslice(base, bounds) => {
                let lo = bounds
                    .lo
                    .as_ref()
                    .map(|o| self.operand(o))
                    .unwrap_or_default();
                let hi = bounds
                    .hi
                    .as_ref()
                    .map(|o| self.operand(o))
                    .unwrap_or_default();
                let dots = if bounds.inclusive { "..=" } else { ".." };
                format!("Subslice({}, {lo}{dots}{hi})", self.operand(base))
            }
            Rvalue::Aggregate(AggregateKind::Array(_), elems) => {
                let ops: Vec<String> = elems.iter().map(|op| self.operand(op)).collect();
                format!("[{}]", ops.join(", "))
            }
            Rvalue::Aggregate(AggregateKind::Tuple, elems) => {
                let ops: Vec<String> = elems.iter().map(|op| self.operand(op)).collect();
                if ops.len() == 1 {
                    format!("({},)", ops[0])
                } else {
                    format!("({})", ops.join(", "))
                }
            }
            Rvalue::Aggregate(AggregateKind::Adt(def, _), fields) => {
                let adt = self.typeck.items.adt(*def);
                if fields.is_empty() {
                    return adt.name.clone();
                }
                let inits: Vec<String> = fields
                    .iter()
                    .enumerate()
                    .map(|(i, op)| {
                        let name = adt
                            .fields
                            .get(i)
                            .map_or_else(|| i.to_string(), |f| f.name.clone());
                        format!("{name}: {}", self.operand(op))
                    })
                    .collect();
                format!("{} {{ {} }}", adt.name, inits.join(", "))
            }
            Rvalue::Aggregate(AggregateKind::Variant(def, index, _), fields) => {
                let adt = self.typeck.items.adt(*def);
                let v = adt.variant(*index);
                let ops: Vec<String> = fields
                    .iter()
                    .enumerate()
                    .map(|(i, op)| {
                        let name = v
                            .fields
                            .get(i)
                            .map_or_else(|| i.to_string(), |f| f.name.clone());
                        format!("{name}: {}", self.operand(op))
                    })
                    .collect();
                if ops.is_empty() {
                    format!("{}::{}", adt.name, v.name)
                } else {
                    format!("{}::{} {{ {} }}", adt.name, v.name, ops.join(", "))
                }
            }
            Rvalue::Discriminant(place) => format!("discriminant({})", self.place(place)),
        }
    }

    fn stmt(&self, kind: &StatementKind) -> String {
        match kind {
            StatementKind::Assign(place, rv) => {
                format!("{} = {}", self.place(place), self.rvalue(rv))
            }
            StatementKind::StorageLive(l) => format!("StorageLive(_{})", l.0),
            StatementKind::StorageDead(l) => format!("StorageDead(_{})", l.0),
            StatementKind::PlaceMention(place) => format!("PlaceMention({})", self.place(place)),
            StatementKind::FakeRead(cause, place) => {
                let cause = match cause {
                    FakeReadCause::ForIndex => "ForIndex",
                    FakeReadCause::ForMatchTest => "ForMatchTest",
                    FakeReadCause::ForGuardRetest => "ForGuardRetest",
                    FakeReadCause::ForMatchedPlace => "ForMatchedPlace",
                    FakeReadCause::ForLet => "ForLet",
                    FakeReadCause::ForAscription => "ForAscription",
                };
                format!("FakeRead({cause}, {})", self.place(place))
            }
            StatementKind::Nop => "nop".to_owned(),
        }
    }

    fn terminator(&self, kind: &TerminatorKind) -> String {
        match kind {
            TerminatorKind::Goto { target } => format!("goto -> bb{}", target.0),
            TerminatorKind::FalseEdge {
                real_target,
                imaginary_target,
            } => format!(
                "falseEdge -> [real: bb{}, imaginary: bb{}]",
                real_target.0, imaginary_target.0
            ),
            TerminatorKind::SwitchInt {
                discr,
                targets,
                otherwise,
            } => {
                let mut arms: Vec<String> = targets
                    .iter()
                    .map(|(v, bb)| format!("{v}: bb{}", bb.0))
                    .collect();
                arms.push(format!("otherwise: bb{}", otherwise.0));
                format!(
                    "switchInt({}) -> [{}]",
                    self.operand(discr),
                    arms.join(", ")
                )
            }
            TerminatorKind::Call {
                func,
                generic_args,
                args,
                destination,
                target,
                ..
            } => {
                let args: Vec<String> = args.iter().map(|a| self.operand(a)).collect();
                let target = match target {
                    Some(bb) => format!("bb{}", bb.0),
                    None => "unreachable".to_owned(),
                };
                let mut callee = self.resolve.qualified_name(*func);
                if !generic_args.is_empty() {
                    let tys: Vec<String> = generic_args.iter().map(|t| self.ty(t)).collect();
                    callee = format!("{callee}::<{}>", tys.join(", "));
                }
                format!(
                    "{} = {callee}({}) -> {target}",
                    self.place(destination),
                    args.join(", ")
                )
            }
            TerminatorKind::Drop { place, target } => {
                format!("drop({}) -> bb{}", self.place(place), target.0)
            }
            TerminatorKind::Return => "return".to_owned(),
            TerminatorKind::Unreachable => "unreachable".to_owned(),
        }
    }
}

/// `_N` for a local, as used in diagnostics.
#[must_use]
pub fn local_name(local: Local) -> String {
    format!("_{}", local.0)
}

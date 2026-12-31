//! Unification-based inference over [`Ty`].
//!
//! A small union-find: each variable has a parent link and, at the root, an optional
//! binding plus a kind. Integer and float literal variables (`{integer}`, `{float}`) only
//! unify with the matching primitive family and default to `i32`/`f64` when nothing
//! constrains them, as in Rust.

use sabiko_resolve::PrimTy;
use sabiko_span::fx::HashSet;

use crate::ty::{Ty, TyVid};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VarKind {
    General,
    Int,
    Float,
}

#[derive(Clone, Debug)]
struct VarData {
    parent: TyVid,
    kind: VarKind,
    value: Option<Ty>,
}

#[derive(Debug, Default)]
pub struct InferCtxt {
    vars: Vec<VarData>,
    /// While a snapshot is open, the old data of every variable written since it was
    /// taken, oldest first (rustc's undo log, behind `probe` and `commit_if_ok`).
    undo: Vec<(TyVid, VarData)>,
    /// How many snapshots are open; writes are logged while it is positive.
    snapshots: usize,
    /// What the bindings and unions changed, oldest first ([`Change`]): an append-only log
    /// that each reader follows with its own cursor ([`Self::changes_since`]), so that
    /// several can share it (a reader draining it would take what another has not read:
    /// the open indexes read it here, and other waiting obligations may). A rollback
    /// drops what it undoes, as nothing reads the log while a snapshot is open (the type
    /// checker probes with closures over the table).
    changes: Vec<Change>,
}

/// One entry of the [`InferCtxt`] change log. Path compression, which changes no meaning,
/// is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// The root `v` was bound, or its kind changed (a general variable joined with a
    /// literal's, logged for whichever of the two was the general one): what depends on
    /// its variables may be decided now.
    Decided(TyVid),
    /// The root `from` was joined under `into`, the older of the two: what waits on
    /// `from` waits on `into` now. A kind either changes is logged as [`Change::Decided`]
    /// too, of `from` before this entry and of `into` after it. A join of a variable
    /// created after another under that one, of a general kind, therefore logs nothing
    /// about the older one (selection's fresh `impl` parameters, decision 105).
    Joined { from: TyVid, into: TyVid },
}

/// The state of an [`InferCtxt`] to roll back to: see [`InferCtxt::probe`].
#[derive(Debug)]
#[must_use]
pub struct Snapshot {
    vars: usize,
    undo: usize,
    changes: usize,
}

/// Why two types did not unify.
#[derive(Debug, PartialEq, Eq)]
pub struct UnifyError;

impl InferCtxt {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn new_var(&mut self, kind: VarKind) -> Ty {
        let id = TyVid(u32::try_from(self.vars.len()).expect("too many inference variables"));
        self.vars.push(VarData {
            parent: id,
            kind,
            value: None,
        });
        Ty::Infer(id)
    }

    /// Opens a snapshot: every later write to the table can be undone by
    /// [`Self::rollback_to`], until it is closed by that or by [`Self::commit`]. Costs
    /// nothing beyond the writes made while it is open.
    pub fn snapshot(&mut self) -> Snapshot {
        self.snapshots += 1;
        Snapshot {
            vars: self.vars.len(),
            undo: self.undo.len(),
            changes: self.changes.len(),
        }
    }

    /// Undoes every write since `s` was taken and closes it.
    // Taken by value, so that a closed snapshot cannot be used again.
    #[allow(clippy::needless_pass_by_value)]
    pub fn rollback_to(&mut self, s: Snapshot) {
        let Snapshot {
            vars,
            undo,
            changes,
        } = s;
        self.changes.truncate(changes);
        while self.undo.len() > undo {
            let (v, data) = self.undo.pop().expect("checked above");
            if let Some(slot) = self.vars.get_mut(v.0 as usize) {
                *slot = data;
            }
        }
        self.vars.truncate(vars);
        self.snapshots -= 1;
        if self.snapshots == 0 {
            self.undo.clear();
        }
    }

    /// Keeps the writes since `s` was taken and closes it.
    #[allow(clippy::needless_pass_by_value)] // as in `rollback_to`
    pub fn commit(&mut self, s: Snapshot) {
        let Snapshot { undo, .. } = s;
        debug_assert!(self.undo.len() >= undo);
        self.snapshots -= 1;
        if self.snapshots == 0 {
            self.undo.clear();
        }
    }

    /// Runs `f` and undoes whatever it did to the table (rustc's `probe`).
    pub fn probe<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let s = self.snapshot();
        let out = f(self);
        self.rollback_to(s);
        out
    }

    /// Unifies `a` with `b`, leaving the table as it was when they do not unify (rustc's
    /// `commit_if_ok`); [`Self::unify`] may keep the parts that did.
    pub fn unify_or_rollback(&mut self, a: &Ty, b: &Ty) -> Result<(), UnifyError> {
        let s = self.snapshot();
        let out = self.unify(a, b);
        if out.is_ok() {
            self.commit(s);
        } else {
            self.rollback_to(s);
        }
        out
    }

    /// The length of the change log: a reader's cursor once it has read everything.
    #[must_use]
    pub fn changes_len(&self) -> usize {
        self.changes.len()
    }

    /// The changes logged since a reader's `cursor` (see the `changes` field).
    #[must_use]
    pub fn changes_since(&self, cursor: usize) -> &[Change] {
        self.changes.get(cursor..).unwrap_or_default()
    }

    /// The data of `v`, to write, with its old value logged while a snapshot is open.
    fn var_mut(&mut self, v: TyVid) -> &mut VarData {
        if self.snapshots > 0 {
            let old = self.vars[v.0 as usize].clone();
            self.undo.push((v, old));
        }
        &mut self.vars[v.0 as usize]
    }

    fn root(&mut self, v: TyVid) -> TyVid {
        let parent = self.vars[v.0 as usize].parent;
        if parent == v {
            return v;
        }
        let r = self.root(parent);
        if parent != r {
            // Path compression is a write too: undone with the union it depends on.
            self.var_mut(v).parent = r;
        }
        r
    }

    /// How many variables there are: the next one created is numbered this.
    #[must_use]
    pub fn var_count(&self) -> usize {
        self.vars.len()
    }

    #[must_use]
    pub fn kind(&mut self, v: TyVid) -> VarKind {
        let r = self.root(v);
        self.vars[r.0 as usize].kind
    }

    /// Follows variable bindings at the top level only.
    #[must_use]
    pub fn shallow_resolve(&mut self, ty: &Ty) -> Ty {
        let mut ty = ty.clone();
        while let Ty::Infer(v) = ty {
            let r = self.root(v);
            match &self.vars[r.0 as usize].value {
                Some(t) => ty = t.clone(),
                None => return Ty::Infer(r),
            }
        }
        ty
    }

    /// Replaces every bound variable in `ty` with its value. Unbound variables stay.
    /// Linear in the size of the type: a reference is rebuilt around its resolved
    /// referent, not cloned whole at every level (that was quadratic in the nesting).
    #[must_use]
    pub fn resolve(&mut self, ty: &Ty) -> Ty {
        match ty {
            Ty::Ref(m, inner) => Ty::Ref(*m, Box::new(self.resolve(inner))),
            Ty::Array(elem, n) => Ty::Array(Box::new(self.resolve(elem)), *n),
            Ty::Slice(elem) => Ty::Slice(Box::new(self.resolve(elem))),
            Ty::Tuple(elems) => Ty::Tuple(
                elems
                    .iter()
                    .map(|e| self.resolve(e))
                    .collect::<Vec<_>>()
                    .into(),
            ),
            Ty::Adt(def, args) => Ty::Adt(*def, args.iter().map(|a| self.resolve(a)).collect()),
            Ty::Infer(_) => match self.shallow_resolve(ty) {
                t @ Ty::Infer(_) => t,
                t => self.resolve(&t),
            },
            t => t.clone(),
        }
    }

    /// Whether `ty` has a variable nothing has decided, without building the resolved
    /// type: stops at the first.
    pub fn has_undecided(&mut self, ty: &Ty) -> bool {
        match self.shallow_resolve(ty) {
            Ty::Infer(_) => true,
            Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => {
                self.has_undecided(&inner)
            }
            Ty::Tuple(elems) => elems.iter().any(|e| self.has_undecided(e)),
            Ty::Adt(_, args) => args.iter().any(|a| self.has_undecided(a)),
            _ => false,
        }
    }

    /// Like [`resolve`](Self::resolve) but applies the literal defaults (`i32`, `f64`) to
    /// unbound literal variables. General variables stay unbound.
    #[must_use]
    pub fn resolve_with_defaults(&mut self, ty: &Ty) -> Ty {
        match ty {
            Ty::Ref(m, inner) => Ty::Ref(*m, Box::new(self.resolve_with_defaults(inner))),
            Ty::Array(elem, n) => Ty::Array(Box::new(self.resolve_with_defaults(elem)), *n),
            Ty::Slice(elem) => Ty::Slice(Box::new(self.resolve_with_defaults(elem))),
            Ty::Tuple(elems) => Ty::Tuple(
                elems
                    .iter()
                    .map(|e| self.resolve_with_defaults(e))
                    .collect::<Vec<_>>()
                    .into(),
            ),
            Ty::Adt(def, args) => Ty::Adt(
                *def,
                args.iter().map(|a| self.resolve_with_defaults(a)).collect(),
            ),
            Ty::Infer(_) => match self.shallow_resolve(ty) {
                Ty::Infer(v) => match self.kind(v) {
                    VarKind::Int => Ty::I32,
                    VarKind::Float => Ty::F64,
                    VarKind::General => Ty::Infer(v),
                },
                t => self.resolve_with_defaults(&t),
            },
            t => t.clone(),
        }
    }

    fn bind(&mut self, v: TyVid, ty: Ty) {
        let r = self.root(v);
        debug_assert!(self.vars[r.0 as usize].value.is_none());
        self.changes.push(Change::Decided(r));
        self.var_mut(r).value = Some(ty);
    }

    /// Decides the variables still unbound when a body is checked, all at once (rustc's
    /// `fallback_types`): a literal's becomes `i32` or `f64`, one of the `diverging` ones
    /// `!` (edition 2024), which [`Self::unify`] never binds, and any other stays unbound. A
    /// diverging variable unified with a literal's is that literal's now, and defaults as
    /// one (`let mut t = (return, 2); t.0 = 5;` makes `t.0` an `i32`, as in rustc). In a
    /// body `tainted` by errors a literal's stays open (rustc still names it `{integer}`
    /// then) and a diverging one becomes an error type.
    pub fn fall_back(&mut self, diverging: &HashSet<TyVid>, tainted: bool) {
        let diverging: HashSet<TyVid> = diverging.iter().map(|&v| self.root(v)).collect();
        for i in 0..self.vars.len() {
            let v = TyVid(u32::try_from(i).expect("too many inference variables"));
            if self.vars[i].parent != v || self.vars[i].value.is_some() {
                continue;
            }
            let ty = match self.vars[i].kind {
                VarKind::Int if !tainted => Ty::I32,
                VarKind::Float if !tainted => Ty::F64,
                VarKind::General if diverging.contains(&v) => {
                    if tainted {
                        Ty::Error
                    } else {
                        Ty::Never
                    }
                }
                _ => continue,
            };
            self.bind(v, ty);
        }
    }

    /// Binds every unbound variable inside `ty` to `Error`, after its problem was reported.
    pub fn bind_error(&mut self, ty: &Ty) {
        match self.shallow_resolve(ty) {
            Ty::Infer(v) => self.bind(v, Ty::Error),
            Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => self.bind_error(&inner),
            Ty::Tuple(elems) => {
                for e in elems.iter() {
                    self.bind_error(e);
                }
            }
            Ty::Adt(_, args) => {
                for a in &args {
                    self.bind_error(a);
                }
            }
            _ => {}
        }
    }

    /// Whether `v` appears in `ty`. Binding `v` to such a type would make it infinite
    /// (`let r; r = &r;`), and resolving it would never terminate.
    fn occurs(&mut self, v: TyVid, ty: &Ty) -> bool {
        match self.shallow_resolve(ty) {
            Ty::Infer(w) => self.root(v) == self.root(w),
            Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => self.occurs(v, &inner),
            Ty::Tuple(elems) => elems.iter().any(|e| self.occurs(v, e)),
            Ty::Adt(_, args) => args.iter().any(|a| self.occurs(v, a)),
            _ => false,
        }
    }

    /// Whether unifying `a` with `b` fails only because it would build an infinite type.
    pub fn is_cyclic(&mut self, a: &Ty, b: &Ty) -> bool {
        match (self.shallow_resolve(a), self.shallow_resolve(b)) {
            (Ty::Infer(_), Ty::Infer(_)) => false,
            // A literal variable fails to unify with a non-primitive for its kind alone.
            (Ty::Infer(v), other) | (other, Ty::Infer(v)) => {
                self.kind(v) == VarKind::General && self.occurs(v, &other)
            }
            (Ty::Ref(_, ia), Ty::Ref(_, ib))
            | (Ty::Array(ia, _), Ty::Array(ib, _))
            | (Ty::Slice(ia), Ty::Slice(ib)) => self.is_cyclic(&ia, &ib),
            (Ty::Tuple(ea), Ty::Tuple(eb)) if ea.len() == eb.len() => {
                ea.iter().zip(eb.iter()).any(|(a, b)| self.is_cyclic(a, b))
            }
            (Ty::Adt(da, aa), Ty::Adt(db, ab)) if da == db && aa.len() == ab.len() => {
                aa.iter().zip(ab.iter()).any(|(a, b)| self.is_cyclic(a, b))
            }
            _ => false,
        }
    }

    pub(crate) fn prim_fits(kind: VarKind, p: PrimTy) -> bool {
        match kind {
            VarKind::General => true,
            VarKind::Int => p.is_integer(),
            VarKind::Float => p.is_float(),
        }
    }

    /// Makes the open variable `v` be `!`, which [`Self::unify`] never does: where the type
    /// it stands for is `!` itself, not a value a `!` was coerced to.
    pub fn bind_never(&mut self, v: TyVid) {
        let root = self.root(v);
        self.bind(root, Ty::Never);
    }

    /// Makes `a` and `b` the same type, binding variables as needed. `Error` unifies with
    /// anything; a variable unified with it becomes `Error` (as rustc's `ty_error`), so a
    /// type that only an error determines is not reported again as unknown
    /// (`fn F() -> Result<i32, Missing> { Ok(1) }`: one E0201, no E0313). `Never` does not
    /// unify with other types here: coercion from `!` is handled by the caller, so that `!`
    /// never leaks into a variable.
    pub fn unify(&mut self, a: &Ty, b: &Ty) -> Result<(), UnifyError> {
        let a = self.shallow_resolve(a);
        let b = self.shallow_resolve(b);
        match (&a, &b) {
            (Ty::Infer(v), Ty::Error) | (Ty::Error, Ty::Infer(v)) => {
                self.bind(*v, Ty::Error);
                Ok(())
            }
            (Ty::Error, _) | (_, Ty::Error) => Ok(()),
            (Ty::Infer(va), Ty::Infer(vb)) => {
                let (ra, rb) = (self.root(*va), self.root(*vb));
                if ra == rb {
                    return Ok(());
                }
                let (ka, kb) = (self.vars[ra.0 as usize].kind, self.vars[rb.0 as usize].kind);
                let kind = match (ka, kb) {
                    (k, VarKind::General) | (VarKind::General, k) => k,
                    (k1, k2) if k1 == k2 => k1,
                    _ => return Err(UnifyError),
                };
                // The older variable stays the root, so a variable created since (an
                // `impl` block's parameter in selection) joins under it without changing
                // it. A root whose kind changes is logged as decided: the joined one
                // before the join (what waits on it sees a literal's variable now), the
                // root after it.
                let (ra, rb, ka, kb) = if ra.0 <= rb.0 {
                    (ra, rb, ka, kb)
                } else {
                    (rb, ra, kb, ka)
                };
                if kb != kind {
                    self.changes.push(Change::Decided(rb));
                }
                self.changes.push(Change::Joined { from: rb, into: ra });
                if ka != kind {
                    self.changes.push(Change::Decided(ra));
                }
                self.var_mut(rb).parent = ra;
                if self.vars[ra.0 as usize].kind != kind {
                    self.var_mut(ra).kind = kind;
                }
                Ok(())
            }
            (Ty::Infer(v), other) | (other, Ty::Infer(v)) => {
                let kind = self.kind(*v);
                let ok = match other {
                    Ty::Prim(p) => Self::prim_fits(kind, *p),
                    Ty::Never => false,
                    _ => kind == VarKind::General && !self.occurs(*v, other),
                };
                if ok {
                    self.bind(*v, other.clone());
                    Ok(())
                } else {
                    Err(UnifyError)
                }
            }
            (Ty::Ref(ma, ia), Ty::Ref(mb, ib)) => {
                if ma != mb {
                    return Err(UnifyError);
                }
                self.unify(ia, ib)
            }
            (Ty::Array(ea, na), Ty::Array(eb, nb)) => {
                self.unify(ea, eb)?;
                if na == nb {
                    Ok(())
                } else {
                    Err(UnifyError)
                }
            }
            (Ty::Slice(ea), Ty::Slice(eb)) => self.unify(ea, eb),
            // Element by element; a failure may leave earlier elements unified, which only
            // matters for the diagnostic that follows.
            (Ty::Tuple(ea), Ty::Tuple(eb)) => {
                if ea.len() != eb.len() {
                    return Err(UnifyError);
                }
                for (x, y) in ea.iter().zip(eb.iter()) {
                    self.unify(x, y)?;
                }
                Ok(())
            }
            // The same struct or enum, argument by argument (invariant, as rustc's ADTs
            // without variance are here: no subtyping on references to compare).
            (Ty::Adt(da, aa), Ty::Adt(db, ab)) => {
                if da != db || aa.len() != ab.len() {
                    return Err(UnifyError);
                }
                for (x, y) in aa.iter().zip(ab.iter()) {
                    self.unify(x, y)?;
                }
                Ok(())
            }
            _ if a == b => Ok(()),
            _ => Err(UnifyError),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A probe undoes bindings, unions (with the path compression that followed them) and
    /// the variables it created; `unify_or_rollback` keeps a success and undoes a failure.
    #[test]
    fn snapshots_roll_back_every_write() {
        let mut cx = InferCtxt::new();
        let a = cx.new_var(VarKind::General);
        let b = cx.new_var(VarKind::General);
        let c = cx.new_var(VarKind::Int);
        let seen = cx.probe(|cx| {
            cx.unify(&a, &b).unwrap();
            cx.unify(&b, &c).unwrap();
            let d = cx.new_var(VarKind::General);
            cx.unify(&d, &a).unwrap();
            cx.unify(&a, &Ty::Prim(PrimTy::U8)).unwrap();
            cx.resolve(&b)
        });
        assert_eq!(seen, Ty::Prim(PrimTy::U8));
        for v in [&a, &b] {
            assert!(matches!(cx.shallow_resolve(v), Ty::Infer(_)));
        }
        assert_ne!(cx.shallow_resolve(&a), cx.shallow_resolve(&b));
        assert_eq!(cx.resolve_with_defaults(&c), Ty::I32);
        assert_eq!(cx.vars.len(), 3);
        // A tuple failing on its second element: the first stays unbound.
        let pair = Ty::Tuple(vec![a.clone(), Ty::BOOL].into());
        let want = Ty::Tuple(vec![Ty::BOOL, Ty::I32].into());
        assert!(cx.unify_or_rollback(&pair, &want).is_err());
        assert!(matches!(cx.shallow_resolve(&a), Ty::Infer(_)));
        assert!(cx.unify_or_rollback(&a, &b).is_ok());
        assert_eq!(cx.shallow_resolve(&a), cx.shallow_resolve(&b));
        assert!(cx.undo.is_empty() && cx.snapshots == 0);
    }

    /// Snapshots nest: closing an inner one, by rollback or commit, keeps what the outer
    /// one needs to undo its own writes. Without a snapshot nothing is logged.
    #[test]
    fn nested_snapshots_keep_the_outer_log() {
        let mut cx = InferCtxt::new();
        let a = cx.new_var(VarKind::General);
        let b = cx.new_var(VarKind::General);
        assert_eq!(cx.var_count(), 2);
        let outer = cx.snapshot();
        cx.unify(&a, &Ty::BOOL).unwrap();
        cx.probe(|cx| {
            cx.unify(&b, &Ty::I32).unwrap();
            assert_eq!(cx.resolve(&b), Ty::I32);
        });
        assert_eq!(cx.resolve(&a), Ty::BOOL);
        assert!(matches!(cx.shallow_resolve(&b), Ty::Infer(_)));
        cx.unify_or_rollback(&b, &Ty::F64).unwrap();
        cx.rollback_to(outer);
        for v in [&a, &b] {
            assert!(matches!(cx.shallow_resolve(v), Ty::Infer(_)));
        }
        assert!(cx.undo.is_empty() && cx.snapshots == 0);
        // Outside a snapshot a write costs nothing: bindings, unions and compression.
        let c = cx.new_var(VarKind::General);
        assert_eq!(cx.var_count(), 3);
        cx.unify(&b, &c).unwrap();
        cx.unify(&a, &b).unwrap();
        cx.unify(&c, &Ty::BOOL).unwrap();
        assert_eq!(cx.resolve(&a), Ty::BOOL);
        assert!(cx.undo.is_empty());
    }

    /// Looking a variable up points it at its root (path compression), and a rollback
    /// puts the old link back with the union it followed.
    #[test]
    fn roots_are_compressed() {
        let mut cx = InferCtxt::new();
        let a = cx.new_var(VarKind::General);
        let b = cx.new_var(VarKind::General);
        let c = cx.new_var(VarKind::General);
        cx.unify(&b, &c).unwrap();
        let s = cx.snapshot();
        cx.unify(&a, &b).unwrap();
        let parents = |cx: &InferCtxt| cx.vars.iter().map(|v| v.parent.0).collect::<Vec<_>>();
        assert_eq!(parents(&cx), [0, 0, 1]);
        assert_eq!(cx.shallow_resolve(&c), a);
        assert_eq!(parents(&cx), [0, 0, 0]);
        cx.rollback_to(s);
        assert_eq!(parents(&cx), [0, 1, 1]);
        assert_eq!(cx.shallow_resolve(&c), b);
    }

    /// `has_undecided` finds an open variable at any depth, and none once it is bound.
    #[test]
    fn undecided_variables_at_any_depth() {
        use sabiko_resolve::DefId;
        let mut cx = InferCtxt::new();
        let v = cx.new_var(VarKind::General);
        let int = cx.new_var(VarKind::Int);
        let tuple = |elems: Vec<Ty>| Ty::Tuple(Box::new(elems));
        let shapes = |t: &Ty| {
            [
                t.clone(),
                Ty::shared_ref(t.clone()),
                Ty::mut_ref(t.clone()),
                Ty::Array(Box::new(t.clone()), 2),
                Ty::Slice(Box::new(t.clone())),
                tuple(vec![Ty::BOOL, t.clone()]),
                Ty::Adt(DefId(7), vec![Ty::BOOL, t.clone()].into()),
                tuple(vec![Ty::shared_ref(Ty::Adt(
                    DefId(7),
                    vec![t.clone()].into(),
                ))]),
            ]
        };
        for ty in shapes(&v).iter().chain(&shapes(&int)) {
            assert!(cx.has_undecided(ty), "{ty:?}");
        }
        for ty in &shapes(&Ty::BOOL) {
            assert!(!cx.has_undecided(ty), "{ty:?}");
        }
        // A variable bound to a type with an open one is still open; bound all the way, not.
        let w = cx.new_var(VarKind::General);
        cx.unify(&v, &Ty::shared_ref(w.clone())).unwrap();
        assert!(cx.has_undecided(&v));
        cx.unify(&w, &Ty::I32).unwrap();
        cx.unify(&int, &Ty::Prim(PrimTy::U8)).unwrap();
        for ty in shapes(&v).iter().chain(&shapes(&int)) {
            assert!(!cx.has_undecided(ty), "{ty:?}");
        }
    }

    /// The variables a body leaves open, before their fallback: a literal's of each kind,
    /// a diverging one, one of no kind, a diverging one joined with a literal's, one bound.
    fn open_variables(cx: &mut InferCtxt) -> ([Ty; 6], HashSet<TyVid>) {
        let int = cx.new_var(VarKind::Int);
        let float = cx.new_var(VarKind::Float);
        let [diverging, plain, joined, bound] =
            std::array::from_fn(|_| cx.new_var(VarKind::General));
        cx.unify(&int, &joined).unwrap();
        cx.unify(&bound, &Ty::BOOL).unwrap();
        let ids = [&diverging, &joined, &bound].map(|t| match t {
            Ty::Infer(v) => *v,
            _ => unreachable!("a variable"),
        });
        let set = ids.into_iter().collect();
        ([int, float, diverging, plain, joined, bound], set)
    }

    /// The fallback decides every literal's and diverging variable, one unified with a
    /// literal's as the literal, and logs each as decided; any other stays open.
    #[test]
    fn fallback_decides_literals_and_diverging_variables() {
        let mut cx = InferCtxt::new();
        let (vars, set) = open_variables(&mut cx);
        let logged = cx.changes_len();
        cx.fall_back(&set, false);
        let resolved = vars.clone().map(|v| cx.resolve(&v));
        let [_, _, _, plain, ..] = vars;
        assert_eq!(
            resolved,
            [Ty::I32, Ty::F64, Ty::Never, plain, Ty::I32, Ty::BOOL]
        );
        assert_eq!(cx.changes_since(logged).len(), 3);
    }

    /// In a body with errors the fallback makes a diverging variable an error type and
    /// leaves the literals' open.
    #[test]
    fn fallback_in_a_tainted_body() {
        let mut cx = InferCtxt::new();
        let (vars, set) = open_variables(&mut cx);
        cx.fall_back(&set, true);
        let resolved = vars.clone().map(|v| cx.resolve(&v));
        let [int, float, _, plain, ..] = vars;
        assert_eq!(
            resolved,
            [int.clone(), float, Ty::Error, plain, int, Ty::BOOL]
        );
    }

    #[test]
    fn literal_variables_default_and_constrain() {
        let mut cx = InferCtxt::new();
        let a = cx.new_var(VarKind::Int);
        let b = cx.new_var(VarKind::General);
        cx.unify(&a, &b).unwrap();
        assert_eq!(cx.resolve_with_defaults(&b), Ty::I32);
        assert!(cx.unify(&a, &Ty::F64).is_err());
        assert!(cx.unify(&a, &Ty::Prim(PrimTy::U8)).is_ok());
        assert_eq!(cx.resolve(&b), Ty::Prim(PrimTy::U8));

        let f = cx.new_var(VarKind::Float);
        assert!(cx.unify(&f, &Ty::BOOL).is_err());
        assert_eq!(cx.resolve_with_defaults(&f), Ty::F64);
    }

    #[test]
    fn references_unify_structurally() {
        let mut cx = InferCtxt::new();
        let v = cx.new_var(VarKind::General);
        let r = Ty::shared_ref(v.clone());
        cx.unify(&r, &Ty::shared_ref(Ty::BOOL)).unwrap();
        assert_eq!(cx.resolve(&v), Ty::BOOL);
        assert!(cx
            .unify(&Ty::mut_ref(Ty::BOOL), &Ty::shared_ref(Ty::BOOL))
            .is_err());
        assert!(cx.unify(&Ty::Never, &Ty::BOOL).is_err());
        assert!(cx.unify(&Ty::Error, &Ty::BOOL).is_ok());
    }

    /// Arrays unify element and length; slices element.
    #[test]
    fn arrays_and_slices_unify_structurally() {
        let mut cx = InferCtxt::new();
        let v = cx.new_var(VarKind::General);
        let slice = |t: Ty| Ty::Slice(Box::new(t));
        cx.unify(&slice(v.clone()), &slice(Ty::BOOL)).unwrap();
        assert_eq!(cx.resolve(&v), Ty::BOOL);
        assert!(cx.unify(&slice(Ty::BOOL), &slice(Ty::I32)).is_err());
        let w = cx.new_var(VarKind::General);
        let array = |t: Ty, n| Ty::Array(Box::new(t), n);
        cx.unify(&array(w.clone(), 3), &array(Ty::I32, 3)).unwrap();
        assert_eq!(cx.resolve(&w), Ty::I32);
        assert!(cx.unify(&array(Ty::I32, 2), &array(Ty::I32, 3)).is_err());
        assert!(cx.unify(&array(Ty::I32, 2), &slice(Ty::I32)).is_err());
    }

    /// Resolution goes through references and through variables bound to references,
    /// keeping mutability and applying literal defaults at any depth.
    #[test]
    fn resolve_goes_through_references_and_bindings() {
        let mut cx = InferCtxt::new();
        let int = cx.new_var(VarKind::Int);
        let inner = cx.new_var(VarKind::General);
        cx.unify(&inner, &Ty::mut_ref(int.clone())).unwrap();
        let outer = cx.new_var(VarKind::General);
        cx.unify(&outer, &Ty::shared_ref(inner.clone())).unwrap();
        let ty = Ty::mut_ref(outer);

        let Ty::Infer(int_root) = cx.shallow_resolve(&int) else {
            panic!("`int` is unbound")
        };
        let open = Ty::mut_ref(Ty::shared_ref(Ty::mut_ref(Ty::Infer(int_root))));
        assert_eq!(cx.resolve(&ty), open);
        let defaulted = Ty::mut_ref(Ty::shared_ref(Ty::mut_ref(Ty::I32)));
        assert_eq!(cx.resolve_with_defaults(&ty), defaulted);

        let general = cx.new_var(VarKind::General);
        let Ty::Infer(general_root) = cx.shallow_resolve(&general) else {
            panic!("`general` is unbound")
        };
        assert_eq!(
            cx.resolve_with_defaults(&Ty::shared_ref(general)),
            Ty::shared_ref(Ty::Infer(general_root))
        );
        assert_eq!(cx.resolve_with_defaults(&Ty::Unit), Ty::Unit);
        assert_eq!(cx.resolve(&Ty::Unit), Ty::Unit);
    }

    #[test]
    fn occurs_check_rejects_infinite_types() {
        let mut cx = InferCtxt::new();
        let v = cx.new_var(VarKind::General);
        let w = cx.new_var(VarKind::General);
        cx.unify(&v, &w).unwrap();
        assert!(cx
            .unify(&v, &Ty::shared_ref(Ty::shared_ref(w.clone())))
            .is_err());
        assert!(cx.unify(&Ty::mut_ref(v.clone()), &v).is_err());
        assert!(matches!(cx.resolve(&v), Ty::Infer(_)));

        assert!(cx.is_cyclic(&v, &Ty::shared_ref(w.clone())));
        assert!(cx.is_cyclic(
            &Ty::mut_ref(Ty::shared_ref(v.clone())),
            &Ty::mut_ref(w.clone())
        ));
        assert!(!cx.is_cyclic(&Ty::shared_ref(v.clone()), &Ty::shared_ref(Ty::BOOL)));
        assert!(!cx.is_cyclic(&v, &w));
        assert!(!cx.is_cyclic(&Ty::BOOL, &Ty::shared_ref(v.clone())));
        let i = cx.new_var(VarKind::Int);
        let f = cx.new_var(VarKind::Float);
        assert!(!cx.is_cyclic(&i, &f));
    }

    /// The occurs check and the cycle test look inside tuple elements, pairing elements
    /// only between tuples of the same arity.
    #[test]
    fn occurs_check_looks_inside_tuples() {
        let mut cx = InferCtxt::new();
        let v = cx.new_var(VarKind::General);
        let tuple = |elems: Vec<Ty>| Ty::Tuple(Box::new(elems));
        assert!(cx.unify(&v, &tuple(vec![Ty::BOOL, v.clone()])).is_err());
        assert!(matches!(cx.resolve(&v), Ty::Infer(_)));

        let cyclic = tuple(vec![Ty::shared_ref(v.clone())]);
        assert!(cx.is_cyclic(&tuple(vec![v.clone()]), &cyclic));
        // Different arities fail to unify for that alone.
        let pair = tuple(vec![v.clone(), Ty::BOOL]);
        assert!(!cx.is_cyclic(&pair, &cyclic));
        assert!(!cx.is_cyclic(&tuple(vec![v.clone()]), &tuple(vec![Ty::BOOL])));
    }

    /// The occurs check and the cycle test look inside the arguments of a generic struct
    /// or enum instance, pairing them only between instances of one type and arity.
    #[test]
    fn occurs_check_looks_inside_instances() {
        use sabiko_resolve::DefId;
        let mut cx = InferCtxt::new();
        let v = cx.new_var(VarKind::General);
        let adt = |def: u32, args: Vec<Ty>| Ty::Adt(DefId(def), args.into());
        assert!(cx.unify(&v, &adt(7, vec![v.clone()])).is_err());
        assert!(matches!(cx.resolve(&v), Ty::Infer(_)));
        assert!(cx.is_cyclic(&v, &adt(7, vec![Ty::BOOL, v.clone()])));

        let cyclic = adt(7, vec![Ty::shared_ref(v.clone())]);
        assert!(cx.is_cyclic(&adt(7, vec![v.clone()]), &cyclic));
        // Another type, or another number of arguments, fails to unify for that alone.
        assert!(!cx.is_cyclic(&adt(8, vec![v.clone()]), &cyclic));
        assert!(!cx.is_cyclic(&adt(7, vec![v.clone(), Ty::BOOL]), &cyclic));
        assert!(!cx.is_cyclic(&adt(7, vec![v.clone()]), &adt(7, vec![Ty::BOOL])));
    }

    /// `bind_error` reaches the variables inside references and tuples.
    #[test]
    fn bind_error_reaches_tuple_elements() {
        let mut cx = InferCtxt::new();
        let a = cx.new_var(VarKind::General);
        let b = cx.new_var(VarKind::General);
        let ty = Ty::Tuple(Box::new(vec![a.clone(), Ty::shared_ref(b.clone())]));
        cx.bind_error(&ty);
        assert_eq!(cx.resolve(&a), Ty::Error);
        assert_eq!(cx.resolve(&b), Ty::Error);
    }

    /// And those in the arguments of a generic struct or enum instance, however a
    /// variable was bound to it.
    #[test]
    fn bind_error_reaches_generic_arguments() {
        use sabiko_resolve::DefId;
        let mut cx = InferCtxt::new();
        let a = cx.new_var(VarKind::General);
        let b = cx.new_var(VarKind::Int);
        let outer = cx.new_var(VarKind::General);
        let instance = Ty::Adt(DefId(7), vec![Ty::BOOL, a.clone(), b.clone()].into());
        cx.unify(&outer, &instance).unwrap();
        cx.bind_error(&outer);
        assert_eq!(cx.resolve(&a), Ty::Error);
        assert_eq!(cx.resolve(&b), Ty::Error);
        let bound = Ty::Adt(DefId(7), vec![Ty::BOOL, Ty::Error, Ty::Error].into());
        assert_eq!(cx.resolve(&outer), bound);
    }

    /// `!` coerces to anything but never unifies: a variable stays open, so a diverging
    /// initialiser's type is decided by its uses, and only falls back to `!` without one.
    #[test]
    fn never_does_not_bind_a_variable() {
        let mut cx = InferCtxt::new();
        let v = cx.new_var(VarKind::General);
        assert!(cx.unify(&v, &Ty::Never).is_err());
        assert!(cx.unify(&Ty::Never, &v).is_err());
        assert!(matches!(cx.resolve(&v), Ty::Infer(_)));
    }

    /// A newer variable joins under an older one, whichever side it is on, and the log
    /// says nothing of the older one while its kind stays: selection's fresh `impl`
    /// parameters must not wake what waits on it (decision 105). A kind that changes is
    /// logged as decided, the joined root's before the join, the root's after it.
    #[test]
    fn joins_keep_the_older_root_unchanged() {
        let mut cx = InferCtxt::new();
        let old = cx.new_var(VarKind::Int);
        let fresh = cx.new_var(VarKind::General);
        let cursor = cx.changes_len();
        cx.unify(&fresh, &old).unwrap();
        assert_eq!(cx.shallow_resolve(&fresh), old);
        assert_eq!(
            cx.changes_since(cursor),
            [
                Change::Decided(TyVid(1)),
                Change::Joined {
                    from: TyVid(1),
                    into: TyVid(0)
                }
            ]
        );
        let general = cx.new_var(VarKind::General);
        let int = cx.new_var(VarKind::Int);
        let cursor = cx.changes_len();
        cx.unify(&general, &int).unwrap();
        assert_eq!(
            cx.changes_since(cursor),
            [
                Change::Joined {
                    from: TyVid(3),
                    into: TyVid(2)
                },
                Change::Decided(TyVid(2))
            ]
        );
        assert_eq!(cx.kind(TyVid(3)), VarKind::Int);
    }
}

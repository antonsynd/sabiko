//! Evaluation of trait references (#285, #286, decision 130): whether `ty: Tr<args>`, whose
//! types may still have inference variables, holds, may hold or can never hold, and which
//! impls are left as its candidates. Everything that asks goes through here: the solver of
//! known types ([`ItemTypes::implements`]), the type checker's selection and its method
//! probe.
//!
//! As in rustc, the candidates of a trait reference are the bounds in scope, which exclude
//! the impls; else the built-in impl and every `impl` block whose header unifies with it.
//! One candidate alone is taken as it is. Of several, one whose own bounds can never hold is
//! dropped, and a bound is judged the same way, however deep. Nothing else drops one: a
//! bound that is open, or that leads back to a trait reference being evaluated, may hold.
//!
//! The types of a question are *terms*, each distinct type stored once ([`Terms`]), so that
//! `impl<T, U: Lp<(T, T)>> Lp<T> for U` reaches the recursion limit with a hundred terms and
//! not with a type of 2^128 nodes. A type compares and hashes as its number.
//!
//! An associated type (#117) is projected where a trait reference is evaluated, not where a
//! block's bound with one is instantiated ([`Evaluator::normalize`]): the bound in scope or
//! the one block its trait reference is left with says what it stands for, and the
//! reference is one more to prove.

mod links;

use sabiko_resolve::{DefId, PrimTy, ResolveResults};
use sabiko_span::fx::{HashMap, HashSet};

use crate::collect::{heads_are_knowable, Head, ImplDef, ItemTypes};
use crate::infer::{InferCtxt, VarKind};
use crate::traits::{Binding, BuiltinImpl, Goal, Predicate, Solution, Stuck, Vars, DEPTH_LIMIT};
use crate::ty::{Mutability, Ty, TyVid};
use links::{Origin, ERASED};

/// How many trait references one question may evaluate before it is an overflow. A block
/// with two bounds that each grow the trait's argument in its own way doubles them at every
/// level, and so does rustc's evaluation, which has no such limit: for a quarter of this
/// many, 1.99 takes 7 s and 0.9 GB, and both double with them.
const MAX_STEPS: usize = 1 << 22;

/// How many candidates one question may confirm one after the other ([`Evaluator::fulfil`])
/// before it leaves the rest open: twice as many at every level for a block with two bounds
/// that grow, and rustc, without a limit, confirms them until memory is exhausted.
const MAX_CONFIRMED: usize = 1 << 14;

/// How many constructors a type handed back to the caller may have: a type of the program is
/// a tree, and `type Item = (T::Item, T::Item);` doubles it at every level of `W<W<..>>`.
/// Far above any type monomorphisation accepts (its limit is 65536).
const MAX_NODES: usize = 1 << 18;

/// The impl a question leaves for the type checker to confirm ([`Evaluator::select`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Selected {
    /// The built-in or derived impl.
    Builtin,
    /// The block of this index among the trait's ([`ItemTypes::impls_of`]).
    Block(usize),
    /// More than one may apply.
    Undecided,
    /// None can ever apply.
    Nothing,
    /// Winnowing the candidates overflows (rustc's E0275).
    Overflow,
}

/// A type of a question: a number in [`Terms`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct TermId(u32);

/// The constructor of a type, with its parts.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Term {
    /// A type without parts.
    Leaf(Ty),
    /// An inference variable, by its number in [`Terms::kinds`].
    Var(u32),
    /// The `n`th variable of a trait reference in the form its answer is remembered by
    /// ([`Terms::canonical`]).
    Nth(usize, VarKind),
    /// With the origin the borrow checker gave it ([`links`]).
    Ref(Mutability, Origin, TermId),
    Array(TermId, u64),
    Slice(TermId),
    Tuple(Box<[TermId]>),
    Adt(DefId, Box<[TermId]>),
    /// An associated type and its trait reference's types ([`Ty::Assoc`]).
    Assoc(DefId, Box<[TermId]>),
}

/// What a term may have in it: an inference variable, the error type, an associated type, a
/// reference with an origin.
const INFER: u8 = 1;
const ERROR: u8 = 2;
const ASSOC: u8 = 4;
const ORIGIN: u8 = 8;

/// A term, with what is asked of it often.
struct Stored {
    term: Term,
    /// Those of [`INFER`] and the other three that are in it.
    has: u8,
    /// How many constructors it has as a tree.
    nodes: usize,
}

impl Term {
    fn parts(&self) -> &[TermId] {
        match self {
            Self::Ref(_, _, part) | Self::Array(part, _) | Self::Slice(part) => {
                std::slice::from_ref(part)
            }
            Self::Tuple(parts) | Self::Adt(_, parts) | Self::Assoc(_, parts) => parts,
            Self::Leaf(_) | Self::Var(_) | Self::Nth(..) => &[],
        }
    }

    /// The parts of two terms of one constructor, in pairs.
    fn paired<'t>(
        &'t self,
        other: &'t Self,
    ) -> Option<impl Iterator<Item = (TermId, TermId)> + 't> {
        let same = match (self, other) {
            (Self::Ref(a, ..), Self::Ref(b, ..)) => a == b,
            (Self::Array(_, a), Self::Array(_, b)) => a == b,
            (Self::Slice(_), Self::Slice(_)) | (Self::Tuple(_), Self::Tuple(_)) => true,
            (Self::Adt(a, _), Self::Adt(b, _)) | (Self::Assoc(a, _), Self::Assoc(b, _)) => a == b,
            _ => self == other,
        };
        let (own, others) = (self.parts(), other.parts());
        (same && own.len() == others.len()).then(|| own.iter().copied().zip(others.iter().copied()))
    }
}

/// A trait reference: the trait, and `Self` followed by the trait's arguments.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TraitRef {
    trait_: DefId,
    tys: Box<[TermId]>,
}

/// A trait reference that has to hold, and with `output` also what one of its associated
/// types has to be: `<S as Tr>::X == U` (decision 138).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Need {
    of: TraitRef,
    output: Option<(DefId, TermId)>,
}

impl From<TraitRef> for Need {
    fn from(of: TraitRef) -> Self {
        Self { of, output: None }
    }
}

impl Need {
    /// `self_ty: trait_<args>`, and with `output` what its associated type has to be, with
    /// what `term` makes of each type.
    fn new<'t>(
        self_ty: &'t Ty,
        trait_: DefId,
        args: &'t [Ty],
        output: Option<(DefId, &'t Ty)>,
        mut term: impl FnMut(&'t Ty) -> TermId,
    ) -> Self {
        let tys = std::iter::once(self_ty).chain(args);
        Self {
            of: TraitRef {
                trait_,
                tys: tys.map(&mut term).collect(),
            },
            output: output.map(|(item, ty)| (item, term(ty))),
        }
    }

    /// What the bound `pred` asks of its type, without what it says of associated types.
    fn of_bound<'t>(pred: &'t Predicate, term: impl FnMut(&'t Ty) -> TermId) -> Self {
        Self::new(&pred.self_ty, pred.trait_, &pred.args, None, term)
    }

    /// What the binding `b` of a bound asks of the type `self_ty`.
    fn of_binding<'t>(self_ty: &'t Ty, b: &'t Binding, term: impl FnMut(&'t Ty) -> TermId) -> Self {
        Self::new(self_ty, b.trait_, &b.args, Some((b.item, &b.ty)), term)
    }

    fn types(&self) -> impl Iterator<Item = TermId> + '_ {
        let output = self.output.iter().map(|&(_, ty)| ty);
        self.of.tys.iter().copied().chain(output)
    }
}

/// `needs`, each once.
fn first_of_each(needs: &[Need]) -> Vec<Need> {
    let mut seen = HashSet::default();
    let first = needs.iter().filter(|n| seen.insert(*n));
    first.cloned().collect()
}

/// The types of one question, each stored once.
#[derive(Default)]
struct Terms {
    all: Vec<Stored>,
    ids: HashMap<Term, TermId>,
    /// The kinds of the inference variables: those of the question's own types first.
    kinds: Vec<VarKind>,
    /// The terms whose origins were erased, without them.
    erased: HashMap<TermId, TermId>,
}

/// What unification bound the inference variables to.
#[derive(Default)]
struct Bindings {
    vars: HashMap<u32, TermId>,
    /// Pairs of terms already unified: two types that share their parts are walked once.
    unified: HashSet<(TermId, TermId)>,
    /// The origins of the references unified ([`links`]).
    links: Vec<(Origin, Origin)>,
}

impl Bindings {
    /// Adds what `other`, bound for types resolved with these, has bound besides.
    fn extend(&mut self, other: Self) {
        self.vars.extend(other.vars);
        self.links.extend(other.links);
    }

    /// Whether one of the variables numbered below `floor`, the question's own, is bound.
    fn narrows(&self, floor: usize) -> bool {
        self.vars.keys().any(|&v| (v as usize) < floor)
    }

    /// Makes `a` and `b` the origins of one reference.
    fn link(&mut self, a: Origin, b: Origin) {
        if a != b && a != ERASED && b != ERASED {
            self.links.push((a, b));
        }
    }
}

/// In the types handed to [`ItemTypes::builtin_impl`], a part stands as a type
/// parameter of this number plus its own ([`Terms::view`]).
const PART: u32 = 1 << 31;

impl Vars for Terms {
    fn kind(&mut self, v: TyVid) -> VarKind {
        self.kinds[v.0 as usize]
    }

    fn fresh(&mut self) -> Ty {
        Ty::Infer(TyVid(self.new_var(VarKind::General)))
    }
}

impl Terms {
    fn add(&mut self, term: Term) -> TermId {
        if let Some(&id) = self.ids.get(&term) {
            return id;
        }
        let mut stored = Stored {
            has: match term {
                Term::Var(_) => INFER,
                Term::Leaf(Ty::Error) => ERROR,
                Term::Assoc(..) => ASSOC,
                Term::Ref(_, origin, _) if origin != ERASED => ORIGIN,
                _ => 0,
            },
            nodes: 1,
            term,
        };
        for part in stored.term.parts() {
            let part = &self.all[part.0 as usize];
            stored.has |= part.has;
            stored.nodes = stored.nodes.saturating_add(part.nodes);
        }
        let id = TermId(u32::try_from(self.all.len()).expect("too many types"));
        debug_assert!(id.0 < PART);
        self.ids.insert(stored.term.clone(), id);
        self.all.push(stored);
        id
    }

    fn get(&self, id: TermId) -> &Term {
        &self.all[id.0 as usize].term
    }

    fn has_infer(&self, id: TermId) -> bool {
        self.all[id.0 as usize].has & INFER != 0
    }

    fn has_error(&self, id: TermId) -> bool {
        self.all[id.0 as usize].has & ERROR != 0
    }

    fn has_assoc(&self, id: TermId) -> bool {
        self.all[id.0 as usize].has & ASSOC != 0
    }

    /// Whether one of the variables numbered from `first` on is in `id`.
    fn has_var_from(&self, first: usize, id: TermId) -> bool {
        self.has_infer(id)
            && (matches!(self.get(id), Term::Var(v) if *v as usize >= first)
                || (self.get(id).parts().iter()).any(|&t| self.has_var_from(first, t)))
    }

    /// The error type.
    fn error(&mut self) -> TermId {
        self.add(Term::Leaf(Ty::Error))
    }

    fn new_var(&mut self, kind: VarKind) -> u32 {
        self.kinds.push(kind);
        u32::try_from(self.kinds.len() - 1).expect("too many inference variables")
    }

    /// The kind of the variable `id` is, if it is one.
    fn var_kind(&self, id: TermId) -> Option<VarKind> {
        match self.get(id) {
            Term::Var(v) => Some(self.kinds[*v as usize]),
            _ => None,
        }
    }

    /// Whether `id` is a general variable: a type nothing is known of.
    fn is_open(&self, id: TermId) -> bool {
        self.var_kind(id) == Some(VarKind::General)
    }

    /// `str` or a slice, which no type parameter stands for.
    fn is_unsized(&self, id: TermId) -> bool {
        matches!(
            self.get(id),
            Term::Slice(_) | Term::Leaf(Ty::Prim(PrimTy::Str))
        )
    }

    /// The term of the type `ty`, whose parameters and inference variables `leaf` gives,
    /// where it does not leave them as they are.
    fn intern(
        &mut self,
        ty: &Ty,
        leaf: &mut impl FnMut(&mut Self, &Ty) -> Option<TermId>,
    ) -> TermId {
        let term = match ty {
            Ty::Param(_) | Ty::Infer(_) => match leaf(self, ty) {
                Some(id) => return id,
                None => Term::Leaf(ty.clone()),
            },
            Ty::Ref(m, inner) => Term::Ref(*m, ERASED, self.intern(inner, leaf)),
            Ty::Array(elem, n) => Term::Array(self.intern(elem, leaf), *n),
            Ty::Slice(elem) => Term::Slice(self.intern(elem, leaf)),
            Ty::Tuple(elems) => Term::Tuple(elems.iter().map(|e| self.intern(e, leaf)).collect()),
            Ty::Adt(def, args) => {
                Term::Adt(*def, args.iter().map(|a| self.intern(a, leaf)).collect())
            }
            Ty::Assoc(p) => Term::Assoc(p.0, p.1.iter().map(|a| self.intern(a, leaf)).collect()),
            _ => Term::Leaf(ty.clone()),
        };
        self.add(term)
    }

    /// `term` with `f` of each of its parts.
    fn map_parts(&mut self, term: Term, mut f: impl FnMut(&mut Self, TermId) -> TermId) -> TermId {
        let term = match term {
            Term::Ref(m, origin, inner) => Term::Ref(m, origin, f(self, inner)),
            Term::Array(elem, n) => Term::Array(f(self, elem), n),
            Term::Slice(elem) => Term::Slice(f(self, elem)),
            Term::Tuple(elems) => Term::Tuple(elems.iter().map(|&e| f(self, e)).collect()),
            Term::Adt(def, args) => Term::Adt(def, args.iter().map(|&a| f(self, a)).collect()),
            Term::Assoc(item, args) => {
                Term::Assoc(item, args.iter().map(|&a| f(self, a)).collect())
            }
            term => term,
        };
        self.add(term)
    }

    /// The outer `levels` constructors of `id` as a type, whose parts below them stand as
    /// type parameters ([`PART`]): what the rules of the built-in impls look at.
    fn view(&self, id: TermId, levels: usize) -> Ty {
        let part = |t: &TermId| self.view(*t, levels - 1);
        match self.get(id) {
            Term::Leaf(ty) => ty.clone(),
            Term::Var(v) => Ty::Infer(TyVid(*v)),
            _ if levels == 0 => Ty::Param(DefId(PART + id.0)),
            Term::Ref(m, _, inner) => Ty::Ref(*m, Box::new(part(inner))),
            Term::Array(elem, n) => Ty::Array(Box::new(part(elem)), *n),
            Term::Slice(elem) => Ty::Slice(Box::new(part(elem))),
            Term::Tuple(elems) => Ty::Tuple(Box::new(elems.iter().map(part).collect())),
            Term::Adt(def, args) => Ty::Adt(*def, args.iter().map(part).collect()),
            Term::Assoc(item, args) => {
                Ty::Assoc(Box::new((*item, args.iter().map(part).collect())))
            }
            Term::Nth(..) => unreachable!("only in the key of an answer"),
        }
    }

    /// `id` as a type, whose variables `var` gives; `None` for one of more than
    /// [`MAX_NODES`] constructors.
    fn ty(&self, id: TermId, var: &mut impl FnMut(u32, VarKind) -> Ty) -> Option<Ty> {
        fn build(terms: &Terms, id: TermId, var: &mut impl FnMut(u32, VarKind) -> Ty) -> Ty {
            let term = terms.get(id);
            let mut parts = Vec::with_capacity(term.parts().len());
            for &part in term.parts() {
                parts.push(build(terms, part, var));
            }
            let mut only = || Box::new(parts.pop().expect("one part"));
            match term {
                Term::Leaf(ty) => ty.clone(),
                Term::Var(v) => var(*v, terms.kinds[*v as usize]),
                Term::Ref(m, ..) => Ty::Ref(*m, only()),
                Term::Array(_, n) => Ty::Array(only(), *n),
                Term::Slice(_) => Ty::Slice(only()),
                Term::Tuple(_) => Ty::Tuple(Box::new(parts)),
                Term::Adt(def, _) => Ty::Adt(*def, parts.into()),
                Term::Assoc(item, _) => Ty::Assoc(Box::new((*item, parts))),
                Term::Nth(..) => unreachable!("only in the key of an answer"),
            }
        }
        (self.all[id.0 as usize].nodes <= MAX_NODES).then(|| build(self, id, var))
    }

    /// The term `ty`, made of [`Terms::view`]s, stands for.
    fn term_of_view(&mut self, ty: &Ty) -> TermId {
        self.intern(ty, &mut |terms, leaf| match leaf {
            Ty::Param(p) if p.0 >= PART => Some(TermId(p.0 - PART)),
            Ty::Infer(v) => Some(terms.add(Term::Var(v.0))),
            _ => None,
        })
    }

    /// `id`, or what its variable is bound to.
    fn shallow(&self, mut id: TermId, bindings: &Bindings) -> TermId {
        while let Term::Var(v) = self.get(id) {
            match bindings.vars.get(v) {
                Some(&bound) => id = bound,
                None => break,
            }
        }
        id
    }

    /// `id` with every bound variable replaced, `done` holding what was replaced so far.
    fn resolve(
        &mut self,
        id: TermId,
        bindings: &Bindings,
        done: &mut HashMap<TermId, TermId>,
    ) -> TermId {
        if bindings.vars.is_empty() || !self.has_infer(id) {
            return id;
        }
        if let Some(&resolved) = done.get(&id) {
            return resolved;
        }
        let shallow = self.shallow(id, bindings);
        let term = self.get(shallow).clone();
        let resolved = self.map_parts(term, |terms, part| terms.resolve(part, bindings, done));
        done.insert(id, resolved);
        resolved
    }

    fn resolve_ref(&mut self, r: &TraitRef, bindings: &Bindings) -> TraitRef {
        let mut done = HashMap::default();
        TraitRef {
            trait_: r.trait_,
            tys: r
                .tys
                .iter()
                .map(|&t| self.resolve(t, bindings, &mut done))
                .collect(),
        }
    }

    fn resolve_need(&mut self, need: &Need, bindings: &Bindings) -> Need {
        Need {
            of: self.resolve_ref(&need.of, bindings),
            output: need
                .output
                .map(|(item, ty)| (item, self.resolve(ty, bindings, &mut HashMap::default()))),
        }
    }

    /// Whether the unbound variable `var` is in `id`.
    fn occurs(
        &self,
        var: u32,
        id: TermId,
        bindings: &Bindings,
        seen: &mut HashSet<TermId>,
    ) -> bool {
        let id = self.shallow(id, bindings);
        if !self.has_infer(id) || !seen.insert(id) {
            return false;
        }
        let term = self.get(id);
        *term == Term::Var(var)
            || term
                .parts()
                .iter()
                .any(|&t| self.occurs(var, t, bindings, seen))
    }

    /// Binds the unbound variable `var` to `id`, as [`InferCtxt::unify`] does: a literal's
    /// to a type or variable of its family, and of two general ones the newer, so that a
    /// block's parameter never binds a variable of the question.
    fn bind(&self, var: u32, id: TermId, bindings: &mut Bindings) -> bool {
        let kind = self.kinds[var as usize];
        let (from, to) = match self.get(id) {
            Term::Var(other) => {
                let other_kind = self.kinds[*other as usize];
                match (kind, other_kind) {
                    (VarKind::General, VarKind::General) if *other > var => (*other, None),
                    (VarKind::General, _) => (var, Some(id)),
                    (_, VarKind::General) => (*other, None),
                    _ if kind == other_kind => (var, Some(id)),
                    _ => return false,
                }
            }
            Term::Leaf(Ty::Prim(p)) if InferCtxt::prim_fits(kind, *p) => (var, Some(id)),
            _ if kind != VarKind::General
                || self.occurs(var, id, bindings, &mut HashSet::default()) =>
            {
                return false;
            }
            _ => (var, Some(id)),
        };
        let to = to.unwrap_or_else(|| self.ids[&Term::Var(var)]);
        bindings.vars.insert(from, to);
        true
    }

    /// Makes `a` and `b` the same type, binding variables. A failure may leave some bound.
    fn unify(&self, a: TermId, b: TermId, bindings: &mut Bindings) -> bool {
        let (a, b) = (self.shallow(a, bindings), self.shallow(b, bindings));
        if a == b || self.has_error(a) || self.has_error(b) {
            return true;
        }
        let walk = |id| self.has_infer(id) || self.has_origin(id);
        if !walk(a) && !walk(b) {
            return false;
        }
        let (term, other) = (self.get(a), self.get(b));
        match (term, other) {
            (Term::Var(v), _) => return self.bind(*v, b, bindings),
            (_, Term::Var(v)) => return self.bind(*v, a, bindings),
            _ => {}
        }
        if bindings.unified.contains(&(a, b)) {
            return true;
        }
        if let (Term::Ref(_, a, _), Term::Ref(_, b, _)) = (term, other) {
            bindings.link(*a, *b);
        }
        let same = term
            .paired(other)
            .is_some_and(|mut parts| parts.all(|(x, y)| self.unify(x, y, bindings)));
        if same {
            bindings.unified.insert((a, b));
        }
        same
    }

    fn unify_all(&self, a: &[TermId], b: &[TermId], bindings: &mut Bindings) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| self.unify(x, y, bindings))
    }

    /// Whether some types for the variables of `general` make it `id`, each occurrence of a
    /// variable on its own (rustc's `MatchAgainstFreshVars`).
    fn generalises(
        &self,
        general: TermId,
        id: TermId,
        seen: &mut HashSet<(TermId, TermId)>,
    ) -> bool {
        if general == id || !seen.insert((general, id)) {
            return true;
        }
        let term = self.get(general);
        matches!(term, Term::Var(_))
            || term
                .paired(self.get(id))
                .is_some_and(|mut parts| parts.all(|(x, y)| self.generalises(x, y, seen)))
    }

    /// What is known of the types of `need` under `bindings`: a key that is another one only
    /// when more is, not for other variables. (The type of its output is beside the others.)
    fn known_types(&mut self, need: &Need, bindings: &Bindings) -> TraitRef {
        let need = self.resolve_need(need, bindings);
        self.canonical(&TraitRef {
            trait_: need.of.trait_,
            tys: need.types().collect(),
        })
    }

    /// `r` with its variables numbered in the order they are met: the same for two trait
    /// references that differ only in which variables they have, whose answers are the same.
    fn canonical(&mut self, r: &TraitRef) -> TraitRef {
        self.canonical_with_vars(r).0
    }

    /// [`Self::canonical`], and the variables in their order.
    fn canonical_with_vars(&mut self, r: &TraitRef) -> (TraitRef, Vec<(u32, TermId)>) {
        fn walk(
            terms: &mut Terms,
            id: TermId,
            order: &mut Vec<(u32, TermId)>,
            done: &mut HashMap<TermId, TermId>,
        ) -> TermId {
            if !terms.has_infer(id) {
                return id;
            }
            if let Some(&t) = done.get(&id) {
                return t;
            }
            let term = match terms.get(id).clone() {
                Term::Var(v) => {
                    order.push((v, id));
                    Term::Nth(order.len() - 1, terms.kinds[v as usize])
                }
                term => term,
            };
            let out = terms.map_parts(term, |terms, part| walk(terms, part, order, done));
            done.insert(id, out);
            out
        }
        let (mut order, mut done) = (Vec::new(), HashMap::default());
        let canonical = TraitRef {
            trait_: r.trait_,
            tys: r
                .tys
                .iter()
                .map(|&t| walk(self, t, &mut order, &mut done))
                .collect(),
        };
        (canonical, order)
    }

    /// `id` with each variable replaced by the one `renamed` has for it, a new one where it
    /// has none yet.
    fn rename(
        &mut self,
        id: TermId,
        renamed: &mut HashMap<u32, TermId>,
        done: &mut HashMap<TermId, TermId>,
    ) -> TermId {
        if !self.has_infer(id) {
            return id;
        }
        if let Some(&t) = done.get(&id) {
            return t;
        }
        let out = match self.get(id).clone() {
            Term::Var(v) => *renamed.entry(v).or_insert_with(|| {
                let new = self.new_var(self.kinds[v as usize]);
                self.add(Term::Var(new))
            }),
            term => self.map_parts(term, |terms, part| terms.rename(part, renamed, done)),
        };
        done.insert(id, out);
        out
    }
}

/// Matches the header of an `impl` block, a pattern, with a trait reference: `params` holds
/// what each of the block's parameters stands for.
struct Header<'a> {
    generics: &'a [DefId],
    params: Vec<Option<TermId>>,
    bindings: Bindings,
    /// The one origin of the references the header writes: only the prelude's do, and each
    /// names one lifetime (`impl<'a, T> From<&'a Option<T>> for Option<&'a T>` in std).
    origin: Origin,
}

impl Header<'_> {
    fn param(&self, ty: &Ty) -> Option<usize> {
        match ty {
            Ty::Param(p) => self.generics.iter().position(|q| q == p),
            _ => None,
        }
    }

    /// Whether `pat` may match `id` by their constructors alone: most blocks of a trait with
    /// many are for other types, which this tells without building anything (rustc's
    /// `DeepRejectCtxt`).
    fn may_match(terms: &Terms, pat: &Ty, id: TermId) -> bool {
        let all = |pats: &[Ty], ids: &[TermId]| {
            pats.len() == ids.len()
                && pats
                    .iter()
                    .zip(ids)
                    .all(|(p, &t)| Self::may_match(terms, p, t))
        };
        match (pat, terms.get(id)) {
            (Ty::Param(_) | Ty::Error | Ty::Infer(_) | Ty::Assoc(..), _)
            | (_, Term::Leaf(Ty::Error) | Term::Var(_) | Term::Nth(..) | Term::Assoc(..)) => true,
            (Ty::Ref(m, p), Term::Ref(n, _, t)) => m == n && Self::may_match(terms, p, *t),
            (Ty::Array(p, m), Term::Array(t, n)) => m == n && Self::may_match(terms, p, *t),
            (Ty::Slice(p), Term::Slice(t)) => Self::may_match(terms, p, *t),
            (Ty::Tuple(pats), Term::Tuple(ids)) => all(pats, ids),
            (Ty::Adt(d, pats), Term::Adt(e, ids)) => d == e && all(pats, ids),
            (pat, Term::Leaf(ty)) => pat == ty,
            _ => false,
        }
    }

    fn matches(&mut self, terms: &mut Terms, pat: &Ty, id: TermId) -> bool {
        if let Some(i) = self.param(pat) {
            let bound = *self.params[i].get_or_insert(id);
            return terms.unify(bound, id, &mut self.bindings);
        }
        let id = terms.shallow(id, &self.bindings);
        if *terms.get(id) == Term::Leaf(Ty::Error) {
            // Reported: it is whatever the block is for.
            return true;
        }
        if let Term::Var(_) = terms.get(id) {
            let pat = self.instantiate(terms, pat, true);
            return terms.unify(pat, id, &mut self.bindings);
        }
        let term = terms.get(id).clone();
        if let Term::Ref(_, origin, _) = term {
            if self.origin == ERASED {
                self.origin = origin;
            }
            self.bindings.link(self.origin, origin);
        }
        let mut all = |pats: &[Ty], ids: &[TermId]| {
            pats.len() == ids.len()
                && pats
                    .iter()
                    .zip(ids)
                    .all(|(p, &t)| self.matches(terms, p, t))
        };
        match (pat, term) {
            (Ty::Ref(m, p), Term::Ref(n, _, t)) => *m == n && all(std::slice::from_ref(p), &[t]),
            (Ty::Array(p, m), Term::Array(t, n)) => *m == n && all(std::slice::from_ref(p), &[t]),
            (Ty::Slice(p), Term::Slice(t)) => all(std::slice::from_ref(p), &[t]),
            (Ty::Tuple(pats), Term::Tuple(ids)) => all(pats, &ids),
            (Ty::Adt(d, pats), Term::Adt(e, ids)) => *d == e && all(pats, &ids),
            (pat, Term::Leaf(ty)) => *pat == ty,
            _ => false,
        }
    }

    /// `pat` with what the block's parameters stand for in their place. One the header has
    /// not said yet becomes a new variable (`fresh`); one it never says, an error type (the
    /// block was reported, rustc's E0207).
    fn instantiate(&mut self, terms: &mut Terms, pat: &Ty, fresh: bool) -> TermId {
        terms.intern(pat, &mut |terms, leaf| {
            let i = self.param(leaf)?;
            Some(*self.params[i].get_or_insert_with(|| {
                let term = if fresh {
                    Term::Var(terms.new_var(VarKind::General))
                } else {
                    Term::Leaf(Ty::Error)
                };
                terms.add(term)
            }))
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    /// A bound in scope.
    Bound,
    Builtin,
    /// More than one, told apart by a type still open.
    Several,
    /// None: the language keeps the trait from the type.
    Never,
    Block(usize),
}

/// A way a trait reference may be proved.
struct Candidate {
    source: Source,
    /// What it needs, whose associated types are still to be normalised.
    nested: Vec<Need>,
    /// What the parameters of a block stand for.
    params: Vec<TermId>,
    /// Whether the block's bounds say what some of `params` are, which are variables of their
    /// own until then ([`Evaluator::read_bindings`]).
    projects: bool,
    /// The `Output` of an operator's built-in impl.
    output: Option<TermId>,
    bindings: Bindings,
}

/// What says the associated types of a trait reference.
#[derive(Clone, Copy, Debug)]
enum Choice {
    /// Its candidate of this index ([`Evaluator::assemble`]), a bound in scope.
    Bound(usize),
    Block(usize),
    /// Its built-in impl, an operator's.
    Builtin,
    /// Its variables decide.
    Open,
    Nothing,
}

/// What normalising the types of a trait reference found besides them.
#[derive(Default)]
struct Normal {
    /// What each type met became: one with `(T::X, T::X)` for its own `X` asks for that of
    /// the innermost type once, not once per path to it.
    done: HashMap<TermId, TermId>,
    /// The trait references of the associated types met, which have to hold. Those that the
    /// blocks' own types name hold where the block's bounds do.
    proved: Vec<TraitRef>,
    /// As [`Found::height`].
    height: usize,
    /// Whether inference leaves an associated type open; a new variable stands for it.
    open: bool,
    /// Whether the bounds in scope say that an associated type, of a trait reference that is
    /// known, is different types; it is open too.
    conflict: bool,
    overflow: bool,
    /// The outermost place in the stack of a trait reference whose associated type was met
    /// while that type was being decided (or, in coherence, while the reference was being
    /// proved, [`Evaluator::in_coherence`]).
    cycle: Option<usize>,
}

impl Normal {
    /// Adds the cycle of what was normalised for this.
    fn meets(&mut self, cycle: Option<usize>) {
        self.cycle = self.cycle.into_iter().chain(cycle).min();
    }

    /// Adds what normalising the type an associated type stands for, one confirmation
    /// below this, found.
    fn absorb(&mut self, nested: &Normal) {
        self.height = self.height.max(nested.height + 1);
        self.open |= nested.open;
        self.conflict |= nested.conflict;
        self.overflow |= nested.overflow;
        self.meets(nested.cycle);
    }
}

/// The answer about a trait reference, from the best to the worst.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Answer {
    /// It holds, whatever its variables become.
    Yes,
    /// Its variables decide.
    Open,
    /// Its proof leads back to itself: as a candidate's bound it may hold for rustc, but
    /// nothing proves it (E0275).
    Cycle,
    /// It holds for no types its variables may become.
    No,
    Overflow,
}

/// An answer, and where it holds.
#[derive(Clone, Copy, Debug)]
struct Found {
    answer: Answer,
    /// The place in the stack of the outermost trait reference it depends on, because a
    /// cycle led to that one; [`NOWHERE`] for an answer that holds anywhere.
    head: usize,
    /// How many confirmations below the trait reference the deepest one looked at is.
    height: usize,
}

/// How far [`Evaluator::fulfil`] comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fulfilled {
    /// Every trait reference it met was selected.
    Yes,
    /// Some are left with several candidates.
    Open,
    /// They never end, or not soon enough.
    Endless,
    /// One has no candidate.
    No,
}

/// No trait reference being evaluated.
const NOWHERE: usize = usize::MAX;

impl Found {
    fn anywhere(answer: Answer) -> Self {
        Self {
            answer,
            head: NOWHERE,
            height: 0,
        }
    }

    /// Whether it is the answer `depth` confirmations below the root too, where it was found
    /// at another depth: the recursion limit counts from the root.
    fn holds_at(self, depth: usize) -> bool {
        depth + self.height < DEPTH_LIMIT
    }
}

/// What is known of a trait reference.
#[derive(Clone, Copy, Debug, Default)]
struct Solved {
    /// Its answer, when it is no overflow.
    found: Option<Found>,
    /// The least depth it is known to overflow from.
    overflows_from: Option<usize>,
}

/// The trait references being evaluated, and what holds only below them.
#[derive(Default)]
struct Walk {
    /// Each for the one before it.
    stack: Vec<TraitRef>,
    /// Where in the stack those begin that are evaluated for the innermost associated type.
    floor: usize,
    /// The places in the stack of the trait references whose associated types are being
    /// decided ([`Evaluator::choose`]).
    projected: Vec<usize>,
    below: Below,
}

/// What holds only below trait references of the stack.
#[derive(Default)]
struct Below {
    /// The answers that hold only below a trait reference of the stack.
    provisional: HashMap<TraitRef, Found>,
    /// The keys of `provisional`, in the order they were added, and the place in the stack
    /// each depends on.
    added: Vec<(TraitRef, usize)>,
    /// As [`Evaluator::chosen`], where that counts on an associated type being decided.
    chosen: HashMap<TraitRef, Chosen>,
}

/// What says the associated types of a trait reference, and as in [`Found`] where that holds
/// and how deep it was looked for.
#[derive(Clone, Copy, Debug)]
struct Chosen {
    choice: Choice,
    head: usize,
    height: usize,
}

/// The candidates left of a trait reference, each with its place among all, and as in
/// [`Found`] where that holds and how deep their bounds were looked at.
struct Winnowed {
    left: Vec<(usize, Candidate)>,
    head: usize,
    height: usize,
}

/// An associated type and its trait reference's types.
type AssocTerm = (DefId, Box<[TermId]>);

/// What an associated type at arguments with inference variables stands for.
#[derive(Clone)]
struct ProjectedOpen {
    ty: TermId,
    /// The variables of the arguments, and what each became, which may be itself.
    vars: Vec<u32>,
    decided: Vec<TermId>,
    /// As in [`Normal`].
    height: usize,
    open: bool,
    conflict: bool,
}

/// One question to the solver, where the bounds `env` hold.
pub(crate) struct Evaluator<'a> {
    items: &'a ItemTypes,
    env: &'a [Predicate],
    /// The inference variables of the question's types, if they may have any.
    infer: Option<&'a mut InferCtxt>,
    terms: Terms,
    /// The variables of the question's types, by their numbers in `terms`.
    asked: HashMap<TyVid, u32>,
    /// What the bounds `env` imply, each once, and whether it is of a bound without type
    /// parameters; collected at the first trait reference that needs them.
    bounds: Option<Vec<(TraitRef, bool)>>,
    /// What the bounds `env` say of associated types, each once; collected at the first one
    /// that is projected.
    outputs: Option<Vec<Need>>,
    /// The answers found, by trait reference ([`Terms::canonical`]): a block that asks for
    /// two traits of its parameter (`impl<T: A + B> A for W<T>` beside `impl<T: A + B> B for
    /// W<T>`) reaches those of a nested type once, not once per path to them, which doubles
    /// at every level.
    solved: HashMap<TraitRef, Solved>,
    /// What an associated type at arguments without inference variables stands for, and how
    /// deep below it that is decided ([`Found::height`]).
    projected: HashMap<AssocTerm, (TermId, usize)>,
    /// The same for one that a bound in scope says ([`Self::project_bound`]).
    said: HashMap<AssocTerm, (TermId, usize)>,
    /// The same at arguments with inference variables, by their [`Terms::canonical`] types: a
    /// block whose bounds have two bindings asks for two types at every level.
    projected_open: HashMap<AssocTerm, ProjectedOpen>,
    /// What says the associated types of a trait reference ([`Terms::canonical`]), with
    /// inference variables too ([`Self::choose`]).
    chosen: HashMap<TraitRef, Chosen>,
    walk: Walk,
    steps: usize,
    /// The program's definitions, if the question is coherence's ([`Self::in_coherence`]).
    coherence: Option<&'a ResolveResults>,
    /// Whether the proof of a trait reference named an associated type of that reference.
    names_own_type: bool,
}

impl<'a> Evaluator<'a> {
    pub(crate) fn new(
        items: &'a ItemTypes,
        env: &'a [Predicate],
        infer: Option<&'a mut InferCtxt>,
    ) -> Self {
        Self {
            items,
            env,
            infer,
            terms: Terms::default(),
            asked: HashMap::default(),
            bounds: None,
            outputs: None,
            said: HashMap::default(),
            solved: HashMap::default(),
            projected: HashMap::default(),
            projected_open: HashMap::default(),
            chosen: HashMap::default(),
            walk: Walk::default(),
            steps: 0,
            coherence: None,
            names_own_type: false,
        }
    }

    /// For coherence, which rustc judges by the types a proof decides, not by those a block
    /// writes: an associated type of a trait reference that is being proved is not known,
    /// and a bound with it may hold, as another crate could have a block for that type.
    /// Nor is it known that a trait reference fails which another crate could implement, how
    /// deep below the question it may be: `(No, No): Clone` may hold some day.
    pub(crate) fn in_coherence(mut self, resolve: &'a ResolveResults) -> Self {
        self.coherence = Some(resolve);
        self
    }

    /// The type `ty` of the question.
    fn ask_ty(&mut self, ty: &Ty) -> TermId {
        self.terms.intern(ty, &mut |terms, leaf| {
            let Ty::Infer(v) = leaf else { return None };
            let n = *self.asked.entry(*v).or_insert_with(|| {
                let infer = self.infer.as_mut();
                terms.new_var(infer.map_or(VarKind::General, |infer| infer.kind(*v)))
            });
            Some(terms.add(Term::Var(n)))
        })
    }

    /// The trait reference `ty: tr<args>` of the question.
    fn ask(&mut self, ty: &Ty, tr: DefId, args: &[Ty]) -> TraitRef {
        let tys = std::iter::once(ty).chain(args);
        TraitRef {
            trait_: tr,
            tys: tys.map(|t| self.ask_ty(t)).collect(),
        }
    }

    /// What `goal` asks for.
    fn ask_goal(&mut self, goal: &Goal) -> Need {
        let output = goal.output.as_ref().map(|(item, ty)| (*item, ty));
        Need::new(&goal.ty, goal.trait_, &goal.args, output, |t| {
            self.ask_ty(t)
        })
    }

    /// Whether all of `goals` hold, `depth` confirmations below the bound they prove: at known
    /// types, or whatever their inference variables become ([`Solution::Ambiguous`] where
    /// those decide).
    pub(crate) fn hold(&mut self, goals: &[Goal], depth: usize) -> Solution {
        match self.answer(goals, depth) {
            Answer::Yes => Solution::Yes,
            Answer::No => Solution::No,
            Answer::Overflow => Solution::Overflow,
            // rustc's fulfilment, which confirms one candidate after the other, meets the
            // cycle: the same error as for an endless proof.
            Answer::Cycle if self.asked.is_empty() => Solution::Overflow,
            Answer::Open | Answer::Cycle => Solution::Ambiguous,
        }
    }

    /// Whether proving `goals` is an endless proof, and not only one that leads back to
    /// itself: rustc's well-formedness check of a bound, which evaluates it, accepts that.
    pub(crate) fn overflows(&mut self, goals: &[Goal], depth: usize) -> bool {
        self.answer(goals, depth) == Answer::Overflow
    }

    fn answer(&mut self, goals: &[Goal], depth: usize) -> Answer {
        let needs: Vec<Need> = goals.iter().map(|goal| self.ask_goal(goal)).collect();
        let asked = self.terms.kinds.len();
        let mut bindings = Bindings::default();
        let answer = self.evaluate_all(&needs, &mut bindings, depth).answer;
        // An associated type is what it has to be for some types of the variables only.
        let said = needs.iter().any(|n| n.output.is_some());
        if answer == Answer::Yes && said && bindings.narrows(asked) {
            return Answer::Open;
        }
        answer
    }

    /// Whether a method probe may pick `goal`: rustc's probe evaluates it, then selects it and
    /// what its candidates need as far as it can, each deciding variables for the others
    /// (`impl<U: Foo, T: Mk<U>> Tr<U> for T` is none for an `S` whose one block of `Mk` gives
    /// a `U` without `Foo`), and does not pick one whose proof leads back to itself.
    pub(crate) fn may_hold(&mut self, goal: &Goal) -> bool {
        let root = [self.ask_goal(goal)];
        match self.evaluate_all(&root, &mut Bindings::default(), 0).answer {
            Answer::No => return false,
            // An overflow is reported where the obligation is judged.
            Answer::Yes | Answer::Overflow => return true,
            Answer::Open | Answer::Cycle => {}
        }
        let mut bindings = Bindings::default();
        match self.fulfil(&root[0], 0, &mut bindings) {
            Fulfilled::No => false,
            Fulfilled::Open | Fulfilled::Endless => true,
            // With nothing left open, a cycle is all that keeps it from holding.
            Fulfilled::Yes => {
                let root = [self.terms.resolve_need(&root[0], &bindings)];
                self.evaluate_all(&root, &mut bindings, 0).answer < Answer::Cycle
            }
        }
    }

    /// Selects `root` and what its candidates need as far as they leave one candidate, `depth`
    /// confirmations below the bound it proves, and collects what that decides.
    fn fulfil(&mut self, root: &Need, depth: usize, bindings: &mut Bindings) -> Fulfilled {
        let mut seen: HashSet<Need> = std::iter::once(root.clone()).collect();
        // Their associated types are normalised again whenever they are tried, which makes
        // variables for those that are open. What was known of the types then is kept: one
        // is only tried again when it is more.
        let mut pending = vec![(root.clone(), depth, None)];
        let mut next = 0;
        let mut confirmed = 0;
        let mut params = Vec::new();
        while let Some((written, depth, tried)) = pending.get(next).cloned() {
            let known = Some(self.terms.known_types(&written, bindings));
            if tried == known {
                next += 1;
                continue;
            }
            pending[next].2 = known;
            let floor = self.terms.kinds.len();
            let bound_before = bindings.vars.len();
            let mut normal = Normal::default();
            let (r, equal) = self.normalize_need(&written, depth, bindings, &mut normal);
            self.steps += 1;
            if normal.overflow
                || depth >= DEPTH_LIMIT
                || self.steps > MAX_STEPS
                || confirmed == MAX_CONFIRMED
            {
                return Fulfilled::Endless;
            }
            for needed in normal.proved.into_iter().map(Need::from) {
                if seen.insert(needed.clone()) {
                    pending.push((needed, depth, None));
                }
            }
            let mut narrows = bindings.vars.len() > bound_before;
            if !equal {
                return Fulfilled::No;
            }
            if written.output.is_some() {
                // An open type was made equal to nothing that is known.
                if normal.open {
                    next += 1;
                } else {
                    pending.remove(next);
                    confirmed += 1;
                }
                if narrows {
                    next = 0;
                }
                continue;
            }
            let Some(Winnowed { mut left, .. }) = self.winnow(&r, depth, false) else {
                return Fulfilled::Endless;
            };
            match (left.pop(), left.is_empty()) {
                (None, _) => return Fulfilled::No,
                (Some((_, only)), true) if only.source != Source::Several => {
                    pending.remove(next);
                    confirmed += 1;
                    narrows |= only.narrows(floor);
                    bindings.extend(only.bindings);
                    if only.projects {
                        params.extend(only.params);
                    }
                    for need in only.nested {
                        if seen.insert(self.terms.resolve_need(&need, bindings)) {
                            pending.push((need, depth + 1, None));
                        }
                    }
                }
                _ => next += 1,
            }
            // What it decided may select the others.
            if narrows {
                next = 0;
            }
        }
        if self.any_unsized(&params, bindings) {
            Fulfilled::No
        } else if pending.is_empty() {
            Fulfilled::Yes
        } else {
            Fulfilled::Open
        }
    }

    /// The impl to confirm `ty: tr<args>` with: its only candidate, or the only one whose
    /// own bounds may hold. The caller has tried the bounds in scope.
    pub(crate) fn select(&mut self, goal: &Goal, depth: usize) -> Selected {
        let r = self.ask(&goal.ty, goal.trait_, &goal.args);
        let Some(Winnowed { left, .. }) = self.winnow(&r, depth, false) else {
            return Selected::Overflow;
        };
        match left.as_slice() {
            [] => Selected::Nothing,
            [(_, only)] => match only.source {
                Source::Builtin => Selected::Builtin,
                Source::Block(i) => Selected::Block(i),
                Source::Bound | Source::Several | Source::Never => Selected::Undecided,
            },
            _ => Selected::Undecided,
        }
    }

    /// What proving `goal` decides for its inference variables, where the candidates leave one
    /// impl at every step: the types the caller would unify them with if it confirmed one
    /// after the other. And whether that ends. `None` when something it needs has no candidate.
    pub(crate) fn decided(
        &mut self,
        goal: &Goal,
        depth: usize,
    ) -> Option<(Vec<(TyVid, Ty)>, bool)> {
        let root = self.ask_goal(goal);
        let mut bindings = Bindings::default();
        let fulfilled = self.fulfil(&root, depth, &mut bindings);
        if fulfilled == Fulfilled::No {
            return None;
        }
        let mut known: HashMap<u32, Ty> = HashMap::default();
        known.extend(self.asked.iter().map(|(v, n)| (*n, Ty::Infer(*v))));
        let mut asked: Vec<(TyVid, u32)> = self.asked.iter().map(|(v, n)| (*v, *n)).collect();
        asked.sort_unstable_by_key(|&(_, n)| n);
        let mut out = Vec::new();
        let mut done = HashMap::default();
        for (v, n) in asked {
            let var = self.terms.add(Term::Var(n));
            let id = self.terms.resolve(var, &bindings, &mut done);
            let infer = &mut self.infer;
            let ty = self.terms.ty(id, &mut |n, kind| {
                let fresh = known.entry(n).or_insert_with(|| match infer {
                    Some(infer) => infer.new_var(kind),
                    None => Ty::Error,
                });
                fresh.clone()
            });
            if let Some(ty) = ty.filter(|_| id != var) {
                out.push((v, ty));
            }
        }
        Some((out, fulfilled != Fulfilled::Endless))
    }

    /// `ty` with every associated type in it replaced by the type its block gives, but the
    /// rigid ones ([`ItemTypes::normalize`]), `depth` confirmations below the root.
    pub(crate) fn normal(&mut self, ty: &Ty, depth: usize) -> Result<Ty, Stuck> {
        let id = self.ask_ty(ty);
        let asked = self.terms.kinds.len();
        let (mut bindings, mut normal) = (Bindings::default(), Normal::default());
        let out = self.normalize(id, depth, &mut bindings, &mut normal);
        if normal.overflow {
            return Err(Stuck::Overflow);
        }
        let proved: Vec<Need> = normal
            .proved
            .iter()
            .map(|r| self.terms.resolve_ref(r, &bindings).into())
            .collect();
        match self.evaluate_all(&proved, &mut bindings, depth).answer {
            // What a bound asks for depends on the type, whose proof needs the bound.
            Answer::No if self.names_own_type => return Err(Stuck::Overflow),
            Answer::No => return Err(Stuck::Unproved),
            Answer::Overflow => return Err(Stuck::Overflow),
            Answer::Cycle if self.asked.is_empty() => return Err(Stuck::Overflow),
            Answer::Yes | Answer::Open | Answer::Cycle => {}
        }
        if normal.conflict {
            return Err(Stuck::Conflicting);
        }
        if normal.open || bindings.narrows(asked) {
            return Err(Stuck::Ambiguous);
        }
        let asked: HashMap<u32, TyVid> = self.asked.iter().map(|(v, n)| (*n, *v)).collect();
        let ty = self.terms.ty(out, &mut |n, _| match asked.get(&n) {
            Some(&v) => Ty::Infer(v),
            None => Ty::Error,
        });
        ty.ok_or(Stuck::Overflow)
    }

    /// What the parameters of the `i`th block of `tr`, whose header matches `ty: tr<args>`,
    /// stand for there, those included that only its bounds' bindings say; an error type
    /// for one that nothing decides.
    pub(crate) fn block_args(
        &mut self,
        i: usize,
        ty: &Ty,
        tr: DefId,
        args: &[Ty],
    ) -> Option<Vec<Ty>> {
        let r = self.ask(ty, tr, args);
        let mut block = self.nth_block(i, &r)?;
        self.read_bindings(&mut block, 1);
        let params = block.params.iter();
        params
            .map(|&p| self.terms.ty(p, &mut |_, _| Ty::Error))
            .collect()
    }

    /// The candidates of `r` that may prove it, `depth` confirmations below the root (rustc's
    /// `candidate_from_obligation`); `None` for an overflow. One alone is not judged: its
    /// bounds are obligations once it is confirmed. `types`: the bounds in scope are those
    /// that leave an associated type rigid ([`Self::assemble`]).
    fn winnow(&mut self, r: &TraitRef, depth: usize, types: bool) -> Option<Winnowed> {
        let candidates = self.assemble(r, types);
        if candidates.len() == 1 {
            return Some(Winnowed {
                left: candidates.into_iter().enumerate().collect(),
                head: NOWHERE,
                height: 0,
            });
        }
        let (mut head, mut height) = (NOWHERE, 0);
        let added = self.enter(r);
        let mut left = Vec::new();
        for (at, mut c) in candidates.into_iter().enumerate() {
            let found = self.evaluate_candidate(&mut c, depth);
            head = head.min(found.head);
            height = height.max(found.height);
            match found.answer {
                Answer::Overflow => {
                    self.leave(added, false);
                    return None;
                }
                Answer::No => {}
                _ => left.push((at, c)),
            }
        }
        self.leave(added, left.is_empty());
        Some(Winnowed { left, head, height })
    }

    /// Begins the evaluation of `r`; [`Self::leave`] takes what this returns.
    fn enter(&mut self, r: &TraitRef) -> usize {
        self.walk.stack.push(r.clone());
        if self.coherence.is_some() {
            // An associated type met below `r` may be of `r`.
            self.projected.clear();
            self.projected_open.clear();
        }
        self.walk.below.added.len()
    }

    /// Ends the evaluation of the last trait reference of the stack, and with it the answers
    /// that hold only below it. Where it `failed`, none found since it began (`added`) is
    /// kept: a cycle may have counted on it, whichever outer reference the answer depends on
    /// besides (rustc's `ProvisionalEvaluationCache::on_failure`).
    fn leave(&mut self, added: usize, failed: bool) {
        self.walk.stack.pop();
        let place = self.walk.stack.len();
        let mut at = added;
        let below = &mut self.walk.below;
        while at < below.added.len() {
            if failed || below.added[at].1 >= place {
                let (key, _) = below.added.swap_remove(at);
                below.provisional.remove(&key);
            } else {
                at += 1;
            }
        }
    }

    /// `id` with what its variables are bound to in their place and every associated type in
    /// it replaced by what it stands for, `depth` confirmations below the root.
    fn normalize(
        &mut self,
        id: TermId,
        depth: usize,
        bindings: &mut Bindings,
        out: &mut Normal,
    ) -> TermId {
        if !self.terms.has_assoc(id) && (bindings.vars.is_empty() || !self.terms.has_infer(id)) {
            return id;
        }
        if let Some(&done) = out.done.get(&id) {
            return done;
        }
        let normal = self.normalize_term(id, depth, bindings, out);
        out.done.insert(id, normal);
        normal
    }

    fn normalize_term(
        &mut self,
        id: TermId,
        depth: usize,
        bindings: &mut Bindings,
        out: &mut Normal,
    ) -> TermId {
        let shallow = self.terms.shallow(id, bindings);
        let term = self.terms.get(shallow).clone();
        let mut parts = Vec::with_capacity(term.parts().len());
        for &part in term.parts() {
            parts.push(self.normalize(part, depth, bindings, out));
        }
        if let Term::Assoc(item, _) = term {
            return self.project(item, parts.into(), depth, bindings, out);
        }
        let mut parts = parts.into_iter();
        self.terms
            .map_parts(term, |_, _| parts.next().expect("as many parts"))
    }

    fn normalize_ref(
        &mut self,
        r: &TraitRef,
        depth: usize,
        bindings: &mut Bindings,
        out: &mut Normal,
    ) -> TraitRef {
        let tys = r.tys.iter();
        let mut r = TraitRef {
            trait_: r.trait_,
            tys: tys
                .map(|&t| self.normalize(t, depth, bindings, out))
                .collect(),
        };
        // A later type may have decided a variable of an earlier one.
        if r.tys.iter().any(|&t| self.terms.has_infer(t)) {
            r = self.terms.resolve_ref(&r, bindings);
        }
        r
    }

    /// What the associated type `item` of the trait reference `args` (`Self` first, all
    /// normalised) stands for: rustc's projection. A bound in scope that proves the
    /// reference is preferred to the blocks and leaves the type rigid, though a blanket
    /// block may prove it too. As rustc's selection for a projection, it knows nothing of
    /// the trait references being evaluated.
    fn project(
        &mut self,
        item: DefId,
        args: Box<[TermId]>,
        depth: usize,
        bindings: &mut Bindings,
        out: &mut Normal,
    ) -> TermId {
        let Some(trait_) = self.items.trait_of_member(item) else {
            return self.terms.error();
        };
        if args.iter().any(|&a| self.terms.has_error(a)) {
            self.items.note_unknown();
            return self.terms.error();
        }
        if out.overflow {
            return self.terms.error();
        }
        self.steps += 1;
        if depth >= DEPTH_LIMIT || self.steps > MAX_STEPS {
            out.overflow = true;
            return self.terms.error();
        }
        let r = self
            .terms
            .resolve_ref(&TraitRef { trait_, tys: args }, bindings);
        if let Some(ty) = self.project_bound(item, &r, depth, bindings, out) {
            return ty;
        }
        let known = self.terms.erased(&r);
        let Walk {
            stack,
            floor,
            projected,
            ..
        } = &self.walk;
        // rustc's projection cache knows a type that is being decided: it stays open there.
        let deciding = projected.iter().copied().find(|&at| stack[at] == known);
        let proving = (*floor..stack.len()).find(|&at| stack[at] == r);
        self.names_own_type |= deciding.or(proving).is_some();
        if let Some(place) = deciding.or(proving.filter(|_| self.coherence.is_some())) {
            out.meets(Some(place));
            if self.coherence.is_none() {
                out.proved.push(r);
            }
            return self.open_type(out);
        }
        let key = (item, r.tys.clone());
        if let Some(&(ty, height)) = self.projected.get(&key) {
            if depth + height < DEPTH_LIMIT {
                out.height = out.height.max(height);
                out.proved.push(r);
                return ty;
            }
        }
        let infer = r.tys.iter().any(|&t| self.terms.has_infer(t));
        let open = infer.then(|| self.terms.canonical_with_vars(&r));
        if let Some((canonical, vars)) = &open {
            let known = self.projected_open.get(&(item, canonical.tys.clone()));
            if let Some(known) = known.filter(|k| depth + k.height < DEPTH_LIMIT).cloned() {
                out.proved.push(r);
                return self.project_again(&known, vars, bindings, out);
            }
        }
        let mut own = Normal::default();
        let links = bindings.links.len();
        let ty = self.project_anew(item, &r, &known, depth, bindings, &mut own);
        out.proved.push(r);
        out.height = out.height.max(own.height);
        out.open |= own.open;
        out.conflict |= own.conflict;
        out.overflow |= own.overflow;
        out.meets(own.cycle);
        if own.overflow || own.cycle.is_some() {
            return ty;
        }
        match open {
            None => {
                self.projected.insert(key, (ty, own.height));
            }
            Some((canonical, vars)) if bindings.links.len() == links => {
                let mut done = HashMap::default();
                let mut resolve = |t| self.terms.resolve(t, bindings, &mut done);
                let ty = resolve(ty);
                let decided = vars.iter().map(|&(_, var)| resolve(var)).collect();
                let projected = ProjectedOpen {
                    ty,
                    vars: vars.iter().map(|&(v, _)| v).collect(),
                    decided,
                    height: own.height,
                    open: own.open,
                    conflict: own.conflict,
                };
                self.projected_open.insert((item, canonical.tys), projected);
            }
            Some(_) => {}
        }
        ty
    }

    /// What `known`, decided for a trait reference that differs only in its inference
    /// variables, is for the one with `vars` in their place, with variables of its own where
    /// it is open.
    fn project_again(
        &mut self,
        known: &ProjectedOpen,
        vars: &[(u32, TermId)],
        bindings: &mut Bindings,
        out: &mut Normal,
    ) -> TermId {
        out.height = out.height.max(known.height);
        out.open |= known.open;
        out.conflict |= known.conflict;
        let pairs = known.vars.iter().zip(vars);
        let mut renamed: HashMap<u32, TermId> = pairs.map(|(&v, &(_, now))| (v, now)).collect();
        let mut done = HashMap::default();
        for (&(_, var), &decided) in vars.iter().zip(&known.decided) {
            let decided = self.terms.rename(decided, &mut renamed, &mut done);
            let same = self.terms.unify(var, decided, bindings);
            debug_assert!(same, "a variable of a resolved trait reference is unbound");
        }
        self.terms.rename(known.ty, &mut renamed, &mut done)
    }

    /// [`Self::project`] where nothing is known of the trait reference `r`, whose references
    /// `known` has erased.
    fn project_anew(
        &mut self,
        item: DefId,
        r: &TraitRef,
        known: &TraitRef,
        depth: usize,
        bindings: &mut Bindings,
        out: &mut Normal,
    ) -> TermId {
        let Some(chosen) = self.choose(known, depth) else {
            out.overflow = true;
            return self.terms.error();
        };
        if chosen.head != NOWHERE {
            out.meets(Some(chosen.head));
        }
        let mut height = chosen.height;
        let ty = match chosen.choice {
            // The trait reference is what fails.
            Choice::Nothing => self.terms.error(),
            Choice::Open => self.open_type(out),
            Choice::Bound(at) => {
                let only = self.assemble(known, true).swap_remove(at);
                bindings.extend(only.bindings);
                let args = self.terms.resolve_ref(r, bindings).tys;
                self.terms.add(Term::Assoc(item, args))
            }
            Choice::Builtin => {
                let only = self.builtin_candidate(r).expect("the same types");
                bindings.extend(only.bindings);
                // Only an operator's trait has an associated type.
                only.output.expect("its `Output`")
            }
            Choice::Block(i) => {
                let own = self.terms.kinds.len();
                let mut only = self.nth_block(i, r).expect("the same types");
                self.read_bindings(&mut only, depth + 1);
                bindings.extend(only.bindings);
                let imp = self.items.impls_of(r.trait_).nth(i).expect("a candidate");
                if imp.assoc_ty(item).references_error() {
                    self.items.note_unknown();
                }
                let ty = self.terms.intern(imp.assoc_ty(item), &mut |_, leaf| {
                    let Ty::Param(p) = leaf else { return None };
                    let i = imp.generics.iter().position(|q| q == p)?;
                    Some(only.params[i])
                });
                let mut nested = Normal::default();
                let ty = self.normalize(ty, depth + 1, bindings, &mut nested);
                // What only an open bound of the block says is as open.
                out.open |= only.projects && self.terms.has_var_from(own, ty);
                height = height.max(nested.height + 1);
                out.absorb(&nested);
                ty
            }
        };
        out.height = out.height.max(height);
        ty
    }

    /// What a bound in scope says that the associated type `item` of `r` is, if one does:
    /// rustc's projection candidates from the environment, which come before what proves `r`.
    /// Several that differ leave it open.
    fn project_bound(
        &mut self,
        item: DefId,
        r: &TraitRef,
        depth: usize,
        bindings: &mut Bindings,
        out: &mut Normal,
    ) -> Option<TermId> {
        if self.env.is_empty() || self.terms.is_open(r.tys[0]) {
            return None;
        }
        let key = (item, r.tys.clone());
        if let Some(&(ty, height)) = self.said.get(&key) {
            if depth + height < DEPTH_LIMIT {
                out.proved.push(r.clone());
                out.height = out.height.max(height);
                return Some(ty);
            }
        }
        let outputs = self.outputs.take().unwrap_or_else(|| self.env_outputs());
        let mut found = Vec::new();
        for Need { of, output } in &outputs {
            let mut candidate = Bindings::default();
            let Some((_, ty)) = output.filter(|(own, _)| *own == item) else {
                continue;
            };
            if self.terms.unify_all(&of.tys, &r.tys, &mut candidate) {
                found.push((ty, candidate));
            }
        }
        self.outputs = Some(outputs);
        let several = found.len() > 1;
        let (ty, candidate) = found.pop()?;
        out.proved.push(r.clone());
        if several {
            out.conflict |= !r.tys.iter().any(|&t| self.terms.has_infer(t));
            return Some(self.open_type(out));
        }
        bindings.extend(candidate);
        // A supertrait's may name another associated type.
        let mut nested = Normal::default();
        let ty = self.normalize(ty, depth + 1, bindings, &mut nested);
        out.absorb(&nested);
        let known = !r.tys.iter().any(|&t| self.terms.has_infer(t));
        if known && !nested.open && !nested.overflow && nested.cycle.is_none() {
            self.said.insert(key, (ty, nested.height + 1));
        }
        Some(ty)
    }

    /// What the bounds in scope say of associated types, with what their traits say of their
    /// supertraits'.
    fn env_outputs(&mut self) -> Vec<Need> {
        let mut out = Vec::new();
        if !self.items.says_types(self.env) {
            return out;
        }
        for pred in self.env {
            for b in self.items.implied_bindings(pred) {
                out.push(Need::of_binding(&pred.self_ty, &b, |t| self.ask_ty(t)));
            }
        }
        // One may say what an associated type that another names is (`trait Sub: Sup<X =
        // Self::Y>` beside `T: Sub<Y = i32>`), which then says the same as a third.
        for _ in 0..=out.len() {
            let known = first_of_each(&out);
            self.outputs = Some(known.clone());
            self.said.clear();
            out = known.iter().map(|n| self.normal_bound(n)).collect();
            if out == known {
                break;
            }
        }
        self.said.clear();
        first_of_each(&out)
    }

    /// What a bound in scope implies, with the associated types in it normalised where that
    /// is possible.
    fn normal_bound(&mut self, need: &Need) -> Need {
        if !need.types().any(|t| self.terms.has_assoc(t)) {
            return need.clone();
        }
        let (mut bindings, mut normal) = (Bindings::default(), Normal::default());
        // It does not depend on what is being evaluated.
        let walk = std::mem::take(&mut self.walk);
        let names_own_type = self.names_own_type;
        let found = Need {
            of: self.normalize_ref(&need.of, 0, &mut bindings, &mut normal),
            output: need
                .output
                .map(|(item, ty)| (item, self.normalize(ty, 0, &mut bindings, &mut normal))),
        };
        self.walk = walk;
        self.names_own_type = names_own_type;
        if normal.open || normal.overflow {
            need.clone()
        } else {
            found
        }
    }

    /// The trait reference of `need`, normalised `depth` confirmations below the root, and
    /// whether its associated type can be what it asks for, which decides variables.
    fn normalize_need(
        &mut self,
        need: &Need,
        depth: usize,
        bindings: &mut Bindings,
        out: &mut Normal,
    ) -> (TraitRef, bool) {
        let r = self.normalize_ref(&need.of, depth, bindings, out);
        let output = need.output;
        let equal = output.is_none_or(|output| self.equates(&r, output, depth, bindings, out));
        (r, equal)
    }

    /// Makes the associated type `item` of `r` (normalised) the type `want`, `depth`
    /// confirmations below the root; whether it can be. What it is may be left open (`out`).
    fn equates(
        &mut self,
        r: &TraitRef,
        (item, want): (DefId, TermId),
        depth: usize,
        bindings: &mut Bindings,
        out: &mut Normal,
    ) -> bool {
        let want = self.normalize(want, depth, bindings, out);
        let have = self.project(item, r.tys.clone(), depth, bindings, out);
        self.terms.unify(have, want, bindings)
    }

    /// Finds what the parameters of the block `c` is, which its header does not say, stand
    /// for: its first needs say what they are, in an order in which each only takes those known
    /// before it ([`ImplDef::bindings`]).
    fn read_bindings(&mut self, c: &mut Candidate, depth: usize) {
        if !c.projects {
            return;
        }
        for need in c.nested.iter().take_while(|n| n.output.is_some()) {
            // Whether the two types are the same is judged with the block's other bounds.
            self.normalize_need(need, depth, &mut c.bindings, &mut Normal::default());
        }
        let mut done = HashMap::default();
        for param in &mut c.params {
            *param = self.terms.resolve(*param, &c.bindings, &mut done);
        }
        for need in &mut c.nested {
            *need = self.terms.resolve_need(need, &c.bindings);
        }
    }

    /// What says the associated types of `r`, whose references are erased, `depth`
    /// confirmations below the root; `None` for an overflow. Each trait reference is judged
    /// once: a bound that names an associated type of an open one (`impl<R, T: Add<R> +
    /// Is<T::O>> Add<W<R>> for W<T>`) asks several times at every level.
    fn choose(&mut self, r: &TraitRef, depth: usize) -> Option<Chosen> {
        let key = self.terms.canonical(r);
        let chosen = self.chosen.get(&key);
        if let Some(&chosen) = chosen.or_else(|| self.walk.below.chosen.get(&key)) {
            if depth + chosen.height < DEPTH_LIMIT {
                return Some(chosen);
            }
        }
        let own = self.walk.stack.len();
        let below = std::mem::take(&mut self.walk.below);
        let floor = std::mem::replace(&mut self.walk.floor, own);
        self.walk.projected.push(own);
        let winnowed = self.winnow(r, depth, true);
        self.walk.projected.pop();
        self.walk.floor = floor;
        self.walk.below = below;
        let Winnowed { left, head, height } = winnowed?;
        let choice = match left.as_slice() {
            [] => Choice::Nothing,
            [(at, only)] => match only.source {
                Source::Bound => Choice::Bound(*at),
                Source::Block(i) => Choice::Block(i),
                Source::Builtin => Choice::Builtin,
                Source::Several | Source::Never => Choice::Open,
            },
            _ => Choice::Open,
        };
        let mut chosen = Chosen {
            choice,
            head,
            height,
        };
        if head >= own {
            chosen.head = NOWHERE;
            self.chosen.insert(key, chosen);
        } else {
            self.walk.below.chosen.insert(key, chosen);
        }
        Some(chosen)
    }

    /// A new variable, for an associated type nothing says yet.
    fn open_type(&mut self, out: &mut Normal) -> TermId {
        out.open = true;
        let var = Term::Var(self.terms.new_var(VarKind::General));
        self.terms.add(var)
    }

    /// The answer for `r`, `depth` confirmations below the root.
    fn evaluate(&mut self, r: &TraitRef, depth: usize) -> Found {
        if r.tys.iter().any(|&t| self.terms.has_error(t)) {
            self.items.note_unknown();
            return Found::anywhere(Answer::Yes);
        }
        self.steps += 1;
        if depth >= DEPTH_LIMIT || self.steps > MAX_STEPS {
            return Found::anywhere(Answer::Overflow);
        }
        if self.terms.is_open(r.tys[0]) {
            return Found::anywhere(Answer::Open);
        }
        let key = self.terms.canonical(r);
        let solved = self.solved.get(&key).copied().unwrap_or_default();
        if solved.overflows_from.is_some_and(|from| depth >= from) {
            return Found::anywhere(Answer::Overflow);
        }
        let found = solved
            .found
            .or_else(|| self.walk.below.provisional.get(&key).copied());
        if let Some(found) = found.filter(|f| f.holds_at(depth)) {
            return found;
        }
        let floor = self.walk.floor;
        let stack = &self.walk.stack[floor..];
        if let Some(head) = stack.iter().rposition(|s| s == r) {
            return Found {
                head: floor + head,
                ..Found::anywhere(Answer::Cycle)
            };
        }
        // rustc gives up where an argument is a variable and an outer trait reference was at
        // least as general: `S: Lp<?A>` needing `S: Lp<?B>` never ends.
        if r.tys.iter().any(|&t| self.terms.var_kind(t).is_some()) {
            let outer = stack.iter().rposition(|s| {
                let mut seen = HashSet::default();
                s.trait_ == r.trait_
                    && s.tys
                        .iter()
                        .zip(&r.tys)
                        .all(|(&s, &t)| self.terms.generalises(s, t, &mut seen))
            });
            if let Some(head) = outer {
                return Found {
                    head: floor + head,
                    ..Found::anywhere(Answer::Open)
                };
            }
        }
        let own = self.walk.stack.len();
        let added = self.enter(r);
        let mut found = self.evaluate_candidates(r, depth);
        if found.answer == Answer::No && !self.is_knowable(r) {
            found.answer = Answer::Open;
        }
        self.leave(added, found.answer == Answer::No);
        if found.answer == Answer::Overflow {
            self.solved.entry(key).or_default().overflows_from = Some(depth);
            return Found::anywhere(Answer::Overflow);
        }
        // A cycle leaves an answer open, never decides it.
        if found.head >= own || found.answer == Answer::No {
            found.head = NOWHERE;
            self.solved.entry(key).or_default().found = Some(found);
            return found;
        }
        self.walk.below.added.push((key.clone(), found.head));
        self.walk.below.provisional.insert(key, found);
        found
    }

    /// Whether no other crate could make `r` hold: always, but in coherence.
    fn is_knowable(&self, r: &TraitRef) -> bool {
        let Some(resolve) = self.coherence else {
            return true;
        };
        let head = |&t: &TermId| {
            let mut term = self.terms.get(t);
            while let Term::Ref(_, _, inner) = term {
                term = self.terms.get(*inner);
            }
            match term {
                Term::Var(_) | Term::Assoc(..) => Head::Open,
                Term::Adt(def, _) => Head::Adt(*def),
                _ => Head::Language,
            }
        };
        heads_are_knowable(resolve, r.trait_, r.tys.iter().map(head))
    }

    /// The answer the candidates of `r` give. Every one is evaluated, so it never depends on
    /// the order of the blocks; an overflow is the answer whatever the others say.
    fn evaluate_candidates(&mut self, r: &TraitRef, depth: usize) -> Found {
        let mut best = Found::anywhere(Answer::No);
        let floor = self.terms.kinds.len();
        for mut c in self.assemble(r, false) {
            let found = self.evaluate_candidate(&mut c, depth);
            best.head = best.head.min(found.head);
            best.height = best.height.max(found.height);
            let answer = match found.answer {
                Answer::Overflow => return found,
                Answer::Yes if c.narrows(floor) => Answer::Open,
                answer => answer,
            };
            best.answer = match (best.answer, answer) {
                (best, Answer::No) => best,
                (Answer::Cycle, _) => Answer::Cycle,
                (Answer::Yes, Answer::Open) => Answer::Yes,
                (_, answer) => answer,
            };
        }
        best
    }

    /// Whether all that `c`, a candidate `depth` confirmations below the root, needs holds.
    fn evaluate_candidate(&mut self, c: &mut Candidate, depth: usize) -> Found {
        let nested = std::mem::take(&mut c.nested);
        let mut found = self.evaluate_all(&nested, &mut c.bindings, depth + 1);
        c.nested = nested;
        if c.projects && self.any_unsized(&c.params, &c.bindings) {
            found.answer = Answer::No;
        }
        found
    }

    /// Whether one of a block's parameters `params` is unsized, which none may be: a bound's
    /// binding may say so of one that the header does not name.
    fn any_unsized(&self, params: &[TermId], bindings: &Bindings) -> bool {
        let terms = &self.terms;
        (params.iter()).any(|&p| terms.is_unsized(terms.shallow(p, bindings)))
    }

    /// Whether all of `needs` hold, `depth` confirmations below the root: the nested ones of a
    /// candidate, so that `height` counts from the one above them. Their associated types
    /// may decide variables (`bindings`).
    fn evaluate_all(&mut self, needs: &[Need], bindings: &mut Bindings, depth: usize) -> Found {
        let mut all = Found::anywhere(Answer::Yes);
        let has = |terms: &Terms, f: fn(&Terms, TermId) -> bool| {
            needs.iter().flat_map(Need::types).any(|t| f(terms, t))
        };
        let has_assoc = has(&self.terms, Terms::has_assoc);
        let normalize = has_assoc || needs.iter().any(|n| n.output.is_some());
        if has_assoc && has(&self.terms, Terms::has_infer) {
            // rustc normalises all of them first, then judges one after the other.
            let mut normal = Normal::default();
            for need in needs {
                self.normalize_ref(&need.of, depth, bindings, &mut normal);
                if let Some((_, ty)) = need.output {
                    self.normalize(ty, depth, bindings, &mut normal);
                }
            }
            if normal.overflow {
                return Found::anywhere(Answer::Overflow);
            }
        }
        for need in needs {
            let mut normal = Normal::default();
            let own;
            let (r, equal) = if normalize {
                own = self.normalize_need(need, depth, bindings, &mut normal);
                (&own.0, own.1)
            } else {
                (&need.of, true)
            };
            if normal.overflow {
                return Found::anywhere(Answer::Overflow);
            }
            all.height = all.height.max(normal.height + 1);
            if !equal {
                all.answer = Answer::No;
                all.head = NOWHERE;
                return all;
            }
            if need.output.is_some() && normal.open {
                all.answer = all.answer.max(Answer::Open);
            }
            for (i, r) in normal.proved.iter().chain([r]).enumerate() {
                let head = normal.cycle.filter(|_| i == normal.proved.len());
                let found = match head {
                    Some(head) if self.coherence.is_some() => Found {
                        head,
                        ..Found::anywhere(Answer::Open)
                    },
                    // It may hold at some type, but what the type is leads back to itself.
                    Some(head) => {
                        let mut found = self.evaluate(r, depth);
                        found.answer = found.answer.max(Answer::Cycle);
                        found.head = found.head.min(head);
                        found
                    }
                    None => self.evaluate(r, depth),
                };
                all.height = all.height.max(found.height + 1);
                all.head = all.head.min(found.head);
                all.answer = all.answer.max(found.answer);
                if found.answer >= Answer::No {
                    all.head = NOWHERE;
                    return all;
                }
            }
        }
        all
    }

    /// What could prove `r`, whose `Self` is known at least in part: the bounds in scope if
    /// any could, else the built-in impl and the blocks (rustc's candidate assembly and its
    /// preference for a where-clause). With `types`, a bound without type parameters is none,
    /// as for rustc's projections (`where Self: Tr` in a block for a type that is not
    /// generic): the block that proves it says what its associated types are.
    fn assemble(&mut self, r: &TraitRef, types: bool) -> Vec<Candidate> {
        if self.terms.is_open(r.tys[0]) {
            // Anything may prove it.
            return vec![Candidate::new(Source::Several)];
        }
        let mut out =
            self.bound_candidates(r, |bound, is_concrete| !is_concrete || !types && bound == r);
        if !out.is_empty() {
            return out;
        }
        out.extend(self.builtin_candidate(r));
        if out.iter().any(|c| c.source == Source::Never) {
            return Vec::new();
        }
        self.read_unknown_impls(r);
        let items = self.items;
        for (i, imp) in items.impls_of(r.trait_).enumerate() {
            if self.may_match(imp, r) {
                out.extend(self.match_block(i, imp, r));
            }
        }
        if out.is_empty() && !types {
            // One that no impl proves was reported where it is written.
            out = self.bound_candidates(r, |_, is_concrete| is_concrete);
        }
        out
    }

    /// [`ItemTypes::read_unknown_impls`] for the blocks searched for `r`.
    fn read_unknown_impls(&self, r: &TraitRef) {
        if !self.items.has_unknown_impls(r.trait_) {
            return;
        }
        let mut var = |v, _| Ty::Infer(TyVid(v));
        let tys = r.tys.iter().map(|&t| self.terms.ty(t, &mut var));
        match tys.collect::<Option<Vec<Ty>>>() {
            Some(tys) => {
                let header: Vec<&Ty> = tys.iter().collect();
                self.items.read_unknown_impls(r.trait_, &header, &[]);
            }
            // Too large to compare.
            None => self.items.note_unknown(),
        }
    }

    /// The bounds in scope that could imply `r`: the one that is `r`, or each that unifies
    /// with it, of those `which` takes. One without type parameters that is not `r` itself is
    /// no candidate beside the impls that prove it, as in rustc.
    fn bound_candidates(
        &mut self,
        r: &TraitRef,
        which: impl Fn(&TraitRef, bool) -> bool,
    ) -> Vec<Candidate> {
        if self.env.is_empty() {
            return Vec::new();
        }
        let bounds = self.bounds.take().unwrap_or_else(|| self.elaborate());
        let mut out = Vec::new();
        for (bound, is_concrete) in &bounds {
            if bound.trait_ != r.trait_ || !which(bound, *is_concrete) {
                continue;
            }
            let mut c = Candidate::new(Source::Bound);
            if self.terms.unify_all(&bound.tys, &r.tys, &mut c.bindings) {
                out.push(c);
            }
        }
        self.bounds = Some(bounds);
        out
    }

    /// The trait references the bounds in scope imply, through supertraits.
    fn elaborate(&mut self) -> Vec<(TraitRef, bool)> {
        let mut out = Vec::new();
        let mut seen = HashSet::default();
        for pred in self.env {
            for (tr, args) in &*self.items.elaborate(pred.trait_, &pred.self_ty, &pred.args) {
                let r = self.ask(&pred.self_ty, *tr, args);
                if seen.insert(r.clone()) {
                    out.push((r, pred.is_concrete()));
                }
            }
        }
        let assoc = |t: &TermId| self.terms.has_assoc(*t);
        if self.items.decides_types(self.env) && out.iter().any(|(r, _)| r.tys.iter().any(assoc)) {
            // Another bound may say what such a type is.
            self.bounds = Some(out.clone());
            seen.clear();
            let normal = out.into_iter().map(|(r, is_concrete)| {
                let normal = self.normal_bound(&r.into());
                (normal.of, is_concrete)
            });
            out = normal.collect();
            out.retain(|(r, _)| seen.insert(r.clone()));
        }
        out
    }

    /// The built-in or derived impl that could prove `r`, or what says that nothing may
    /// ([`Source::Never`]).
    fn builtin_candidate(&mut self, r: &TraitRef) -> Option<Candidate> {
        let operator = self.items.op_trait(r.trait_).is_some();
        if !operator {
            self.items.builtin_trait(r.trait_)?;
        }
        // The rules look at a type and at its parts; where only one of two is a reference, at
        // what it is to, and so do the operators' at any. A view has no origins, so what a
        // rule passes on is left a part.
        let is_ref = |t: TermId| matches!(self.terms.get(t), Term::Ref(..));
        let refs = r.tys.iter().filter(|&&t| is_ref(t)).count();
        let views: Vec<Ty> = r
            .tys
            .iter()
            .map(|&t| {
                let deeper = is_ref(t) && (operator || refs == 1);
                self.terms.view(t, 1 + usize::from(deeper))
            })
            .collect();
        let (ty, args) = views.split_first()?;
        let builtin = self
            .items
            .builtin_impl(ty, r.trait_, args, &mut self.terms)?;
        let mut candidate = Candidate::new(Source::Builtin);
        let nested = match builtin {
            BuiltinImpl::Never => {
                candidate.source = Source::Never;
                Vec::new()
            }
            BuiltinImpl::When {
                ty,
                args,
                nested,
                output,
            } => {
                for (own, &t) in std::iter::once(&ty).chain(&args).zip(&r.tys) {
                    let own = self.terms.term_of_view(own);
                    if !self.terms.unify(own, t, &mut candidate.bindings) {
                        return None;
                    }
                }
                candidate.output = output.map(|t| self.terms.term_of_view(&t));
                nested
            }
            BuiltinImpl::Several { nested } => {
                candidate.source = Source::Several;
                nested
            }
        };
        candidate.nested = nested
            .iter()
            .map(|goal| {
                let tys = std::iter::once(&goal.ty).chain(&goal.args);
                let nested = TraitRef {
                    trait_: goal.trait_,
                    tys: tys.map(|t| self.terms.term_of_view(t)).collect(),
                };
                self.terms.resolve_ref(&nested, &candidate.bindings).into()
            })
            .collect();
        Some(candidate)
    }

    /// The `i`th block of the trait of `r` as a candidate for it.
    fn nth_block(&mut self, i: usize, r: &TraitRef) -> Option<Candidate> {
        let imp = self.items.impls_of(r.trait_).nth(i)?;
        self.match_block(i, imp, r)
    }

    /// Whether the header of `imp` may be `r` by the constructors of its types.
    fn may_match(&self, imp: &ImplDef, r: &TraitRef) -> bool {
        let [ty, args @ ..] = &*r.tys else {
            return false;
        };
        imp.trait_args.len() == args.len()
            && Header::may_match(&self.terms, &imp.self_ty, *ty)
            && imp
                .trait_args
                .iter()
                .zip(args)
                .all(|(pat, &t)| Header::may_match(&self.terms, pat, t))
    }

    /// The block `imp`, the `i`th of its trait, whose header may be `r`, as a candidate for `r`: when its header
    /// unifies with `r`, a type parameter standing for one sized type everywhere.
    fn match_block(&mut self, i: usize, imp: &ImplDef, r: &TraitRef) -> Option<Candidate> {
        let terms = &mut self.terms;
        let mut header = Header {
            generics: &imp.generics,
            params: vec![None; imp.generics.len()],
            bindings: Bindings::default(),
            origin: ERASED,
        };
        let pats = std::iter::once(&imp.self_ty).chain(&imp.trait_args);
        for (pat, &t) in pats.zip(&r.tys) {
            if !header.matches(terms, pat, t) {
                return None;
            }
        }
        let mut projects = false;
        for (i, param) in imp.generics.iter().enumerate() {
            let fresh = header.params[i].is_none() && imp.is_projected(*param);
            projects |= fresh;
            let id = header.instantiate(terms, &Ty::Param(*param), fresh);
            if terms.is_unsized(terms.shallow(id, &header.bindings)) {
                return None;
            }
        }
        // In the order of [`ImplDef::goals`].
        let mut nested = Vec::with_capacity(imp.preds.len());
        for (self_ty, b) in imp.bindings() {
            let need = Need::of_binding(self_ty, b, |t| header.instantiate(terms, t, false));
            nested.push(terms.resolve_need(&need, &header.bindings));
        }
        for pred in &imp.preds {
            let need = Need::of_bound(pred, |t| header.instantiate(terms, t, false));
            nested.push(terms.resolve_need(&need, &header.bindings));
        }
        Some(Candidate {
            nested,
            projects,
            params: header.params.into_iter().flatten().collect(),
            bindings: header.bindings,
            ..Candidate::new(Source::Block(i))
        })
    }
}

impl Candidate {
    /// A candidate that needs and binds nothing.
    fn new(source: Source) -> Self {
        Self {
            source,
            nested: Vec::new(),
            params: Vec::new(),
            projects: false,
            output: None,
            bindings: Bindings::default(),
        }
    }

    /// Whether it is for some of the types the question's variables may become, not for all:
    /// the variables numbered from `floor` on are its own.
    fn narrows(&self, floor: usize) -> bool {
        self.source == Source::Several || self.bindings.narrows(floor)
    }
}

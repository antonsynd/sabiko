//! Trait solving (#116, #117): whether a type implements a trait at some arguments, and
//! through which `impl`.
//!
//! A *trait reference* is a trait with its `Self` type and its own arguments
//! (`u16: From<u8>`, decision 95). It holds when a trait `impl` block's header matches it
//! (the block's type parameters standing for any type, consistently, across the type and
//! the trait's arguments) and the block's own bounds hold at the types matched, or, for a
//! type parameter, when a bound in scope implies it (the bound itself, or a supertrait of
//! it, with the arguments substituted). Coherence (at most one `impl` per trait reference,
//! checked when the signatures are collected) makes the matching `impl` unique, so
//! selection needs no ranking. This is rustc's selection reduced to what Sabiko has:
//! candidate assembly (bounds in scope, `impl` blocks, the built-in `Copy` and `Clone`),
//! then confirmation of the one candidate, whose bounds become new goals.
//!
//! An associated type `<T as Trait>::Item` ([`Ty::Assoc`]) is *normalised* by the same
//! selection ([`ItemTypes::normalize`]): a bound in scope leaves it rigid, a block gives
//! the type it writes.

use std::sync::Arc;

use sabiko_resolve::{DefId, LangItem, PrimTy, ResolveResults};
use sabiko_span::fx::{HashMap, HashSet};
use sabiko_span::Span;

use crate::collect::{ImplDef, ItemTypes, UNKNOWN_LEN};
use crate::ty::{Mutability, Ty};

/// A bound `self_ty: trait_<args>`, with the trait's arguments lowered
/// (`T: From<U>`; empty for a trait without parameters): written after the parameter, in
/// a `where` clause, or implied (a trait's `Self` implements the trait at its own
/// parameters). `self_ty` is a type parameter, or for `where Self: Trait` in an inherent
/// `impl` block its type at its own parameters (`W<T>: Trait`, decision 120). Defaults are
/// filled in (`T: Add` is `T: Add<T>`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Predicate {
    pub self_ty: Ty,
    pub trait_: DefId,
    pub args: Vec<Ty>,
    /// The trait's path in the bound.
    pub span: Span,
}

impl Predicate {
    /// Whether the bound names no type parameter, so that it holds or not where it is
    /// written (rustc's global where-clause).
    #[must_use]
    pub fn is_concrete(&self) -> bool {
        !self.self_ty.has_param() && !self.args.iter().any(Ty::has_param)
    }

    /// The bound with each of its arguments replaced by what `f` makes of it.
    pub(crate) fn map_args(&self, f: impl FnMut(&Ty) -> Ty) -> Predicate {
        Predicate {
            args: self.args.iter().map(f).collect(),
            ..self.clone()
        }
    }
}

/// The trait references a bound implies, itself first ([`ItemTypes::elaborate`]).
pub type Elaborated = Arc<[(DefId, Vec<Ty>)]>;

/// The trait references elaborated so far, by `(trait, Self, arguments)`.
/// How many type nodes (`Ty` constructors, summed over the arguments) the trait references
/// of one elaboration may hold before it stops and the program is reported as an internal
/// error (`ItemTypes::elaboration_cut`). The supertrait graph is acyclic
/// (`check_supertrait_cycles` drops every cycle), so elaboration ends; this bound only
/// guards against a bug there, as a hang is worse than E0900, and counts nodes rather
/// than references so that a cycle growing its arguments (`A<T>: A<(T,)>`) stops in
/// milliseconds too. A program reaching it legitimately would need a supertrait graph
/// about eighteen levels deep using each supertrait at two arguments (rustc takes
/// seconds there).
pub(crate) const ELABORATION_BOUND: usize = 1 << 22;

pub(crate) type ElaborationCache = std::cell::RefCell<HashMap<(DefId, Ty, Vec<Ty>), Elaborated>>;

/// The answer to "does this type implement that trait?".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Solution {
    Yes,
    No,
    /// The type or the arguments still have inference variables that decide it.
    Ambiguous,
    /// Proving it needs a chain of bounds deeper than the recursion limit (rustc's
    /// E0275, "overflow evaluating the requirement"): an error, never a "yes".
    Overflow,
}

/// Why [`ItemTypes::normalize`] finds no type for an associated type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stuck {
    /// Nothing proves the trait reference: that is the error, reported where the reference
    /// is required.
    Unproved,
    /// Inference variables, or several blocks (reported as overlapping), leave it open.
    Ambiguous,
    /// The chain of blocks is deeper than the recursion limit, or the type it leads to
    /// larger than [`NORMALIZED_NODES`] (rustc's E0275): an error, never a type.
    Overflow,
}

/// How many type nodes the blocks' types one question takes in may have: `type Item =
/// (T::Item, T::Item);` doubles at every level of `W<W<..>>`. Far above any type
/// monomorphisation accepts (its limit is 65536 nodes).
const NORMALIZED_NODES: usize = 1 << 18;

/// How deep a chain of `impl` bounds may get (`impl<T: Show> Show for W<T>` at `W<W<..>>`)
/// before solving gives up with an overflow: rustc's default recursion limit. The borrow
/// checker follows proofs exactly as deep (`sabiko_borrowck`'s `bound_region_links`).
pub const DEPTH_LIMIT: usize = 128;

/// A trait reference to prove, `ty: trait_<args>`: what confirming a candidate leaves
/// (rustc's nested obligation).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Goal {
    pub ty: Ty,
    pub trait_: DefId,
    pub args: Vec<Ty>,
}

/// A trait whose impls for the types of the language are rules of the solver
/// ([`ItemTypes::builtin_impl`]), not `impl` blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuiltinTrait {
    Copy,
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
}

impl BuiltinTrait {
    /// Whether it is one of the comparison traits of `library/core/cmp.sabi`.
    #[must_use]
    pub fn is_comparison(self) -> bool {
        !matches!(self, Self::Copy | Self::Clone)
    }
}

/// The impl of a [`BuiltinTrait`] that a type has without an `impl` block: rustc's
/// built-in and `core`'s impls for the types of the language, and a struct's or enum's
/// derive ([`ItemTypes::builtin_impl`]). It is a candidate like a block, and confirmed like
/// one: the type and the trait's arguments become its own, and what it needs becomes new
/// goals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuiltinImpl {
    /// Nothing implements the trait for the type, nor may an `impl` block.
    Never,
    /// The only built-in impl that could apply: `impl Trait<args> for ty` where the goals
    /// `nested` hold. Where the trait reference asked for is known only in part, `ty` and
    /// `args` may say more than it, and where it differs from them no impl applies.
    When {
        ty: Ty,
        args: Vec<Ty>,
        nested: Vec<Goal>,
    },
    /// Several could apply, until the trait's arguments are known: `&i32: PartialEq<_>`
    /// may be for an `&i32` or an `&mut i32`. Each asks for the goals `nested`.
    Several { nested: Vec<Goal> },
}

/// What a language trait's built-in impl for a type asks for.
enum BuiltinRule {
    /// There is no such impl.
    Never,
    /// The type implements the trait whatever its parts are.
    Always,
    /// The type does when each of its parts does ([`parts`]).
    Parts,
}

/// The rule of `Copy` and `Clone` (decision 86): every primitive but `str`, `()`, `!`,
/// shared references and function items have both; `&mut T`, slices and `str` have
/// neither; a tuple or an array has them when its elements do; a struct or enum that
/// derives one (`derived`) has it when its type arguments do, as rustc's derive bounds each
/// parameter. `None` for a type whose `impl` blocks (or bounds) decide.
fn copy_clone_rule(ty: &Ty, derived: bool) -> Option<BuiltinRule> {
    match ty {
        Ty::Prim(PrimTy::Str) | Ty::Slice(_) | Ty::Ref(Mutability::Mut, _) => {
            Some(BuiltinRule::Never)
        }
        Ty::Prim(_) | Ty::Unit | Ty::Never | Ty::FnDef(_) | Ty::Ref(..) | Ty::Error => {
            Some(BuiltinRule::Always)
        }
        Ty::Tuple(_) | Ty::Array(..) => Some(BuiltinRule::Parts),
        Ty::Adt(..) => derived.then_some(BuiltinRule::Parts),
        // A rigid associated type is like a type parameter; any other one was normalised.
        Ty::Param(_) | Ty::Assoc(_) | Ty::Infer(_) => None,
    }
}

/// The rule of `Eq` and `Ord`: every primitive but the floats, `()` and `!` have them; a
/// reference, a tuple of up to 12 elements, an array or a slice when its parts do. `None`
/// for a type whose `impl` blocks (or bounds) decide.
fn total_comparison_rule(ty: &Ty) -> Option<BuiltinRule> {
    match ty {
        Ty::Prim(p) if p.is_float() => None,
        Ty::Prim(_) | Ty::Unit | Ty::Never | Ty::Error => Some(BuiltinRule::Always),
        Ty::Tuple(elems) if elems.len() > MAX_COMPARED_TUPLE => None,
        Ty::Tuple(_) | Ty::Ref(..) | Ty::Array(..) | Ty::Slice(_) => Some(BuiltinRule::Parts),
        Ty::Adt(..) | Ty::FnDef(_) | Ty::Param(_) | Ty::Assoc(_) | Ty::Infer(_) => None,
    }
}

/// The longest tuple that implements the comparison traits, as in Rust.
const MAX_COMPARED_TUPLE: usize = 12;

/// The built-in impls of the trait `tr`, `PartialEq` or (`ordered`) `PartialOrd`, that
/// could prove `ty: tr<rhs>`: `core`'s for the types Sabiko has. `fresh` makes an
/// inference variable for what neither type says yet.
///
/// - A primitive, `()`, `!` or a tuple of up to 12 elements compares with its own type.
/// - A reference compares with a reference when the referents do: `==` of any
///   mutabilities, `<` of the same.
/// - An array or a slice compares by `==` with an array of the same length or a slice whose
///   elements its own compare with; an array also with a reference to a slice, and a
///   reference to a slice with an array. By `<`, only with its own type.
///
/// With `rhs` open, the ones left are counted as rustc counts them: `str` also compares
/// with types Sabiko does not have (`String`, `OsStr`).
fn comparison_impl(
    ty: &Ty,
    rhs: &Ty,
    tr: DefId,
    ordered: bool,
    fresh: &mut dyn FnMut() -> Ty,
) -> Option<BuiltinImpl> {
    let goal = |ty: &Ty, rhs: Ty| Goal {
        ty: ty.clone(),
        trait_: tr,
        args: vec![rhs],
    };
    let when = |ty: &Ty, rhs: &Ty, nested: Vec<Goal>| {
        Some(BuiltinImpl::When {
            ty: ty.clone(),
            args: vec![rhs.clone()],
            nested,
        })
    };
    let open = matches!(rhs, Ty::Infer(_));
    match ty {
        // A literal's type: the primitive it is compared with.
        Ty::Infer(_) => match rhs {
            Ty::Prim(_) => when(rhs, rhs, Vec::new()),
            Ty::Infer(_) => Some(BuiltinImpl::Several { nested: Vec::new() }),
            _ => None,
        },
        Ty::Prim(PrimTy::Str) if open && !ordered => {
            Some(BuiltinImpl::Several { nested: Vec::new() })
        }
        Ty::Prim(_) | Ty::Unit | Ty::Never | Ty::Error => when(ty, ty, Vec::new()),
        Ty::Tuple(elems) => {
            if elems.len() > MAX_COMPARED_TUPLE {
                return None;
            }
            let nested = elems.iter().map(|e| goal(e, e.clone())).collect();
            when(ty, ty, nested)
        }
        Ty::Array(elem, _) | Ty::Slice(elem) if ordered => {
            when(ty, ty, vec![goal(elem, (**elem).clone())])
        }
        Ty::Ref(m, inner) => match rhs {
            Ty::Infer(_) => {
                let referent = fresh();
                let nested = vec![goal(inner, referent.clone())];
                if ordered {
                    when(ty, &Ty::Ref(*m, Box::new(referent)), nested)
                } else {
                    Some(BuiltinImpl::Several { nested })
                }
            }
            Ty::Ref(n, referent) if !ordered || m == n => {
                when(ty, rhs, vec![goal(inner, (**referent).clone())])
            }
            Ty::Array(rhs_elem, _) if !ordered => {
                let elem = slice_elem(inner, fresh)?;
                let nested = vec![goal(&elem, (**rhs_elem).clone())];
                when(
                    &Ty::Ref(*m, Box::new(Ty::Slice(Box::new(elem)))),
                    rhs,
                    nested,
                )
            }
            _ => None,
        },
        Ty::Array(elem, _) | Ty::Slice(elem) => match (ty, rhs) {
            (_, Ty::Infer(_)) => Some(BuiltinImpl::Several {
                nested: vec![goal(elem, fresh())],
            }),
            (Ty::Array(_, n), Ty::Array(_, m)) if n != m => None,
            (_, Ty::Array(rhs_elem, _) | Ty::Slice(rhs_elem)) => {
                when(ty, rhs, vec![goal(elem, (**rhs_elem).clone())])
            }
            (Ty::Array(..), Ty::Ref(m, inner)) => {
                let rhs_elem = slice_elem(inner, fresh)?;
                let slice = Ty::Slice(Box::new(rhs_elem.clone()));
                let rhs = Ty::Ref(*m, Box::new(slice));
                when(ty, &rhs, vec![goal(elem, rhs_elem)])
            }
            _ => None,
        },
        Ty::Adt(..) | Ty::FnDef(_) | Ty::Param(_) | Ty::Assoc(_) => None,
    }
}

/// The element type of `ty`, a slice or a type still unknown that can only be one.
fn slice_elem(ty: &Ty, fresh: &mut dyn FnMut() -> Ty) -> Option<Ty> {
    match ty {
        Ty::Slice(elem) => Some((**elem).clone()),
        Ty::Infer(_) => Some(fresh()),
        _ => None,
    }
}

/// A question to the solver where the bounds `env` hold, with the answers found on the way
/// by goal and depth: a block that asks for two traits of its parameter (`impl<T: A + B> A
/// for W<T>` beside `impl<T: A + B> B for W<T>`) reaches the goals of a nested type once,
/// not once per path to them (which doubles at every level). The answer at another depth
/// may differ, as the recursion limit counts from the root.
struct Proof<'a> {
    items: &'a ItemTypes,
    env: &'a [Predicate],
    solved: HashMap<(Goal, usize), Solution>,
    /// What each associated type at its normalised arguments stands for, by depth.
    projected: HashMap<(DefId, Vec<Ty>, usize), Result<Ty, Stuck>>,
    /// The nodes of the blocks' types taken in so far ([`NORMALIZED_NODES`]).
    nodes: usize,
}

impl Proof<'_> {
    /// Whether `ty: tr<args>` holds, `depth` confirmations below the root.
    fn solve(&mut self, ty: &Ty, tr: DefId, args: &[Ty], depth: usize) -> Solution {
        if ty.references_error() || args.iter().any(Ty::references_error) {
            self.items.note_unknown();
            return Solution::Yes;
        }
        if depth >= DEPTH_LIMIT {
            return Solution::Overflow;
        }
        if ty.has_assoc() || args.iter().any(Ty::has_assoc) {
            let normal = self.normalize(ty, depth).and_then(|ty| {
                let args = args.iter().map(|a| self.normalize(a, depth));
                Ok((ty, args.collect::<Result<Vec<Ty>, Stuck>>()?))
            });
            return match normal {
                Ok((ty, args)) => self.solve_normal(&ty, tr, &args, depth),
                Err(Stuck::Unproved) => Solution::No,
                Err(Stuck::Ambiguous) => Solution::Ambiguous,
                Err(Stuck::Overflow) => Solution::Overflow,
            };
        }
        self.solve_normal(ty, tr, args, depth)
    }

    /// [`Self::solve`] for normalised types, below the recursion limit.
    fn solve_normal(&mut self, ty: &Ty, tr: DefId, args: &[Ty], depth: usize) -> Solution {
        let items = self.items;
        if items.holds_in_env(ty, tr, args, self.env) {
            return Solution::Yes;
        }
        let builtin = items.known_builtin_impl(ty, tr, args);
        if builtin == Some(BuiltinImpl::Never) {
            return Solution::No;
        }
        let nested = builtin.and_then(|b| b.goals_at(ty, args));
        if nested.as_ref().is_some_and(Vec::is_empty) {
            return Solution::Yes;
        }
        let goal = Goal {
            ty: ty.clone(),
            trait_: tr,
            args: args.to_vec(),
        };
        let key = (goal, depth);
        if let Some(&solution) = self.solved.get(&key) {
            return solution;
        }
        let solution = if let Some(nested) = nested {
            self.solve_all(&nested, depth + 1)
        } else if ty.has_infer() || args.iter().any(Ty::has_infer) {
            Solution::Ambiguous
        } else {
            self.solve_by_blocks(&key.0, depth)
        };
        self.solved.insert(key, solution);
        solution
    }

    /// Whether an `impl` block proves `goal`. Every candidate is evaluated, so the answer
    /// never depends on the blocks' order; an overflow is the answer whatever the others
    /// say, so none of them is evaluated after it.
    fn solve_by_blocks(&mut self, goal: &Goal, depth: usize) -> Solution {
        let mut best = Solution::No;
        for (imp, impl_args) in self.items.matching_impls(goal.trait_, &goal.ty, &goal.args) {
            match (self.solve_all(&imp.goals(&impl_args), depth + 1), best) {
                (Solution::Overflow, _) => return Solution::Overflow,
                (Solution::Yes, _) => best = Solution::Yes,
                (Solution::Ambiguous, Solution::No) => best = Solution::Ambiguous,
                _ => {}
            }
        }
        best
    }

    /// `ty` with every associated type in it replaced by the type its block gives, but the
    /// rigid ones ([`ItemTypes::normalize`]), `depth` confirmations below the root.
    fn normalize(&mut self, ty: &Ty, depth: usize) -> Result<Ty, Stuck> {
        if !ty.has_assoc() {
            return Ok(ty.clone());
        }
        match ty.try_map_parts(|t| self.normalize(t, depth))? {
            Ty::Assoc(p) => self.project(p.0, p.1, depth),
            ty => Ok(ty),
        }
    }

    /// What the associated type `item` of the trait reference `args` (`Self` first, all
    /// normalised) stands for: rustc's projection. A bound in scope that proves the
    /// reference is preferred to the blocks and leaves the type rigid, though a blanket
    /// block may prove it too. A bound without type parameters is none, as for rustc
    /// (`where Self: Tr` in a block for a type that is not generic): the block that proves
    /// it gives the type.
    fn project(&mut self, item: DefId, args: Vec<Ty>, depth: usize) -> Result<Ty, Stuck> {
        if args.iter().any(Ty::references_error) {
            self.items.note_unknown();
            return Ok(Ty::Error);
        }
        if depth >= DEPTH_LIMIT {
            return Err(Stuck::Overflow);
        }
        let Some(tr) = self.items.trait_of_member(item) else {
            return Ok(Ty::Error);
        };
        let bounds = self.env.iter().filter(|pred| !pred.is_concrete());
        if bounds
            .into_iter()
            .any(|pred| self.items.implied_by(pred, &args[0], tr, &args[1..]))
        {
            return Ok(Ty::Assoc(Box::new((item, args))));
        }
        if args.iter().any(Ty::has_infer) {
            return Err(Stuck::Ambiguous);
        }
        let key = (item, args, depth);
        if let Some(done) = self.projected.get(&key) {
            return done.clone();
        }
        let out = self.project_by_blocks(item, tr, &key.1, depth);
        self.projected.insert(key, out.clone());
        out
    }

    /// [`Self::project`] through the one `impl` block that proves the trait reference.
    fn project_by_blocks(
        &mut self,
        item: DefId,
        tr: DefId,
        args: &[Ty],
        depth: usize,
    ) -> Result<Ty, Stuck> {
        let mut proving = Vec::new();
        for (imp, impl_args) in self.items.matching_impls(tr, &args[0], &args[1..]) {
            match self.solve_all(&imp.goals(&impl_args), depth + 1) {
                Solution::No => {}
                Solution::Overflow => return Err(Stuck::Overflow),
                Solution::Yes | Solution::Ambiguous => proving.push((imp, impl_args)),
            }
        }
        let (imp, impl_args) = match proving.as_slice() {
            [] => return Err(Stuck::Unproved),
            [one] => one,
            _ => return Err(Stuck::Ambiguous),
        };
        let ty = imp.assoc_ty(item).subst(&imp.generics, impl_args);
        if ty.references_error() {
            self.items.note_unknown();
        }
        self.nodes += ty.nodes();
        if self.nodes > NORMALIZED_NODES {
            return Err(Stuck::Overflow);
        }
        self.normalize(&ty, depth + 1)
    }

    /// Whether all `goals` hold, `depth` confirmations below the root.
    fn solve_all(&mut self, goals: &[Goal], depth: usize) -> Solution {
        let mut result = Solution::Yes;
        for goal in goals {
            match self.solve(&goal.ty, goal.trait_, &goal.args, depth) {
                Solution::Yes => {}
                s @ (Solution::No | Solution::Overflow) => return s,
                Solution::Ambiguous => result = Solution::Ambiguous,
            }
        }
        result
    }
}

impl BuiltinImpl {
    /// What the impl asks for, if it is for the type `ty` and the trait's arguments `args`
    /// as they are.
    fn goals_at(self, ty: &Ty, args: &[Ty]) -> Option<Vec<Goal>> {
        match self {
            Self::When {
                ty: self_ty,
                args: own,
                nested,
            } if self_ty == *ty && own == args => Some(nested),
            _ => None,
        }
    }
}

impl ImplDef {
    /// The type the block gives its trait's associated type `item`; an error type for one
    /// it does not define (reported, E0216).
    #[must_use]
    pub fn assoc_ty(&self, item: DefId) -> &Ty {
        self.types
            .iter()
            .find(|t| t.item == item)
            .map_or(&Ty::Error, |t| &t.ty)
    }

    /// The block's bounds at its arguments `impl_args`: what confirming it leaves. The
    /// associated types in them are still to be normalised.
    #[must_use]
    pub fn goals(&self, impl_args: &[Ty]) -> Vec<Goal> {
        self.preds
            .iter()
            .map(|pred| {
                let (ty, args) = instantiate_pred(pred, &self.generics, impl_args);
                Goal {
                    ty,
                    trait_: pred.trait_,
                    args,
                }
            })
            .collect()
    }
}

impl ItemTypes {
    /// The trait `tr` and all its supertraits, transitively, each once, `tr` first.
    #[must_use]
    pub fn trait_closure(&self, tr: DefId) -> Vec<DefId> {
        let mut out = vec![tr];
        let mut seen: HashSet<DefId> = std::iter::once(tr).collect();
        let mut next = 0;
        while next < out.len() {
            let current = out[next];
            next += 1;
            if let Some(t) = self.trait_def(current) {
                for (s, _) in &t.supertraits {
                    if seen.insert(*s) {
                        out.push(*s);
                    }
                }
            }
        }
        out
    }

    /// The trait references `self_ty: tr<args>` implies: itself, then its supertraits with
    /// `Self` and the trait's parameters substituted, transitively, each once
    /// (rustc's elaboration of a where clause). It ends: a trait whose supertraits lead
    /// back to it is an error (E0354) and those supertraits are dropped, so each trait
    /// reference implies a finite set, if one exponential in the depth of a graph that
    /// uses each trait at several arguments (as rustc's is).
    /// Computed once per trait reference (a bound in scope is elaborated at every goal
    /// about its parameter).
    #[must_use]
    pub fn elaborate(&self, tr: DefId, self_ty: &Ty, args: &[Ty]) -> Elaborated {
        let key = (tr, self_ty.clone(), args.to_vec());
        if let Some(done) = self.elaborated.borrow().get(&key) {
            return Arc::clone(done);
        }
        let out: Elaborated = self
            .elaborate_uncached(tr, self_ty, args, ELABORATION_BOUND)
            .into();
        self.elaborated.borrow_mut().insert(key, Arc::clone(&out));
        out
    }

    /// [`ItemTypes::elaborate`] without the cache, stopping once the references added
    /// hold `bound` type nodes ([`ELABORATION_BOUND`]; a test passes a bound it can
    /// reach).
    fn elaborate_uncached(
        &self,
        tr: DefId,
        self_ty: &Ty,
        args: &[Ty],
        bound: usize,
    ) -> Vec<(DefId, Vec<Ty>)> {
        let mut out = vec![(tr, args.to_vec())];
        let mut seen: HashSet<(DefId, Vec<Ty>)> = std::iter::once((tr, args.to_vec())).collect();
        let mut next = 0;
        let mut nodes = 0;
        while next < out.len() {
            if nodes >= bound {
                self.elaboration_cut.set(Some(tr));
                break;
            }
            let (current, current_args) = out[next].clone();
            next += 1;
            let Some(t) = self.trait_def(current) else {
                continue;
            };
            if t.supertraits.is_empty() {
                continue;
            }
            let mut params = vec![t.self_param];
            params.extend(&t.params);
            let mut subst = vec![self_ty.clone()];
            subst.extend(current_args);
            subst.resize(params.len(), Ty::Error);
            for (sup, sup_args) in &t.supertraits {
                let implied: (DefId, Vec<Ty>) = (
                    *sup,
                    sup_args.iter().map(|a| a.subst(&params, &subst)).collect(),
                );
                if seen.insert(implied.clone()) {
                    nodes += 1 + implied.1.iter().map(Ty::nodes).sum::<usize>();
                    out.push(implied);
                }
            }
        }
        out
    }

    /// Every trait `impl` of `tr` whose header matches `ty: tr<args>`, with the block's
    /// generic arguments at that match: rustc's candidate assembly from impls. Bounds of
    /// the blocks are not checked (see [`ItemTypes::select_impl`]).
    #[must_use]
    pub fn matching_impls(&self, tr: DefId, ty: &Ty, args: &[Ty]) -> Vec<(&ImplDef, Vec<Ty>)> {
        let header: Vec<&Ty> = std::iter::once(ty).chain(args).collect();
        self.read_unknown_impls(tr, &header, &[]);
        self.impls_of(tr)
            .filter_map(|imp| {
                let mut bound: Vec<Option<Ty>> = vec![None; imp.generics.len()];
                // A block's type parameters are `Sized`, as every type parameter is.
                let matches = imp.trait_args.len() == args.len()
                    && match_ty(&imp.self_ty, ty, &imp.generics, &mut bound)
                    && imp
                        .trait_args
                        .iter()
                        .zip(args)
                        .all(|(pat, arg)| match_ty(pat, arg, &imp.generics, &mut bound));
                if matches && !bound.iter().flatten().any(is_unsized) {
                    let args = bound.into_iter().map(|b| b.unwrap_or(Ty::Error)).collect();
                    Some((imp, args))
                } else {
                    None
                }
            })
            .collect()
    }

    /// The `impl` block that implements `ty: tr<args>` where the bounds `env` hold: of the
    /// blocks whose header matches, the one whose own bounds can hold (rustc's winnowing
    /// of the candidates), when exactly one is left. `None` when a bound in `env` proves
    /// it instead (a type parameter's), or when none or several are left. The order of
    /// the blocks never matters.
    #[must_use]
    pub fn select_impl(
        &self,
        tr: DefId,
        ty: &Ty,
        args: &[Ty],
        env: &[Predicate],
    ) -> Option<(&ImplDef, Vec<Ty>)> {
        if self.holds_in_env(ty, tr, args, env) {
            return None;
        }
        let mut left: Vec<(&ImplDef, Vec<Ty>)> = self
            .matching_impls(tr, ty, args)
            .into_iter()
            .filter(|(imp, impl_args)| self.bounds_hold(imp, impl_args, env, 0) != Solution::No)
            .collect();
        if left.len() == 1 {
            left.pop()
        } else {
            None
        }
    }

    /// [`ItemTypes::select_impl`] for a member of the trait `tr` used at the generic
    /// arguments `args` (`Self`, then the trait's own arguments, then the member's), at
    /// concrete types (monomorphisation, constant evaluation).
    #[must_use]
    pub fn select_member_impl(&self, tr: DefId, args: &[Ty]) -> Option<(&ImplDef, Vec<Ty>)> {
        let n = 1 + self.trait_param_count(tr);
        let (self_ty, trait_args) = args.get(..n)?.split_first()?;
        self.select_impl(tr, self_ty, trait_args, &[])
    }

    /// Whether `ty: tr<args>`, whose type parameters `vars` (coherence's) stand for any
    /// type, could hold at some instance: through a block whose header unifies with it, or
    /// through a built-in impl. A struct or enum has one only by its derive (so `W<U>:
    /// Clone` cannot hold for a `W` without a derive or a block: built-in impls go through
    /// the same negative reasoning as written ones), and nothing compares with one by a
    /// built-in impl. Every other type could have a built-in impl: only a struct or enum
    /// of the file makes a bound of a language trait knowable (`knowable` in
    /// `collect.rs`), so coherence never relies on the answer for a tuple, an array or a
    /// reference, and rustc reports `impl<T: Copy> Tr for T` against `impl<U> Tr for (U,
    /// W<U>)` as overlapping too, whatever `W` is.
    #[must_use]
    pub fn could_hold(&self, tr: DefId, ty: &Ty, args: &[Ty], vars: &[DefId]) -> bool {
        if self.builtin_trait(tr).is_none() {
            return self.could_have_impl(tr, ty, args, vars);
        }
        if !std::iter::once(ty)
            .chain(args)
            .any(|t| matches!(t, Ty::Adt(..)))
        {
            return true;
        }
        self.derived(ty, tr) || self.could_have_impl(tr, ty, args, vars)
    }

    /// Whether some block of `tr` has a header that unifies with `ty: tr<args>`, whose
    /// type parameters `vars` (coherence's) stand for any type: if none does, the trait
    /// reference holds at no instance.
    #[must_use]
    pub fn could_have_impl(&self, tr: DefId, ty: &Ty, args: &[Ty], vars: &[DefId]) -> bool {
        let mut target = vec![ty.clone()];
        target.extend(args.iter().cloned());
        self.read_unknown_impls(tr, &target.iter().collect::<Vec<_>>(), vars);
        self.impls_of(tr).any(|imp| {
            let mut header = vec![imp.self_ty.clone()];
            header.extend(imp.trait_args.iter().cloned());
            let mut all = vars.to_vec();
            all.extend(imp.generics.iter().copied());
            unify_headers(&header, &target, &all).is_some()
        })
    }

    /// Whether `ty` implements `tr<args>`, where the bounds `env` hold (those of the
    /// function being checked). An error type implements everything, so nothing is
    /// reported twice. A chain of bounds deeper than rustc's recursion limit is
    /// [`Solution::Overflow`] (rustc's E0275), never a "yes".
    #[must_use]
    pub fn implements(&self, ty: &Ty, tr: DefId, args: &[Ty], env: &[Predicate]) -> Solution {
        self.implements_at(ty, tr, args, env, 0)
    }

    /// [`ItemTypes::implements`] for a goal `depth` confirmations below the bound it
    /// proves (a nested obligation of the type checker's selection): the recursion limit
    /// counts from that bound, so a proof is judged exactly as deep wherever it is
    /// finished, and as the borrow checker replays it from the bound.
    #[must_use]
    pub fn implements_at(
        &self,
        ty: &Ty,
        tr: DefId,
        args: &[Ty],
        env: &[Predicate],
        depth: usize,
    ) -> Solution {
        self.proof(env).solve(ty, tr, args, depth)
    }

    /// `ty` with every associated type in it normalised where the bounds `env` hold: one a
    /// bound proves the trait reference of stays, rigid; for any other the type of the
    /// `impl` block that proves it takes its place, normalised in turn. [`Stuck`] when
    /// some associated type has no such type.
    pub fn normalize(&self, ty: &Ty, env: &[Predicate]) -> Result<Ty, Stuck> {
        self.normalize_at(ty, env, 0)
    }

    /// [`ItemTypes::normalize`] `depth` confirmations below the bound or use it is for, as
    /// [`ItemTypes::implements_at`].
    pub fn normalize_at(&self, ty: &Ty, env: &[Predicate], depth: usize) -> Result<Ty, Stuck> {
        if !ty.has_assoc() {
            return Ok(ty.clone());
        }
        self.proof(env).normalize(ty, depth)
    }

    /// The goals `goals` with the associated types in them normalised where the bounds
    /// `env` hold; one that cannot be is left as it is, and solving it finds why.
    #[must_use]
    pub fn normalize_goals(&self, goals: Vec<Goal>, env: &[Predicate]) -> Vec<Goal> {
        let normal = |t: &Ty| self.normalize(t, env).unwrap_or_else(|_| t.clone());
        goals
            .into_iter()
            .map(|g| Goal {
                ty: normal(&g.ty),
                trait_: g.trait_,
                args: g.args.iter().map(normal).collect(),
            })
            .collect()
    }

    /// The parameter and return types of a use of the function `def` at the generic
    /// arguments `args`, normalised where the bounds `env` hold. A type that cannot be is
    /// left as it is: the front end reported why, so only monomorphisation meets one (a
    /// chain of instances that grows too long).
    #[must_use]
    pub fn sig_at(&self, def: DefId, args: &[Ty], env: &[Predicate]) -> crate::collect::FnSig {
        let mut sig = self.fn_sig(def).clone();
        let normal = |t: Ty| self.normalize(&t, env).unwrap_or(t);
        sig.inputs = sig.inputs_with(args).into_iter().map(normal).collect();
        sig.output = normal(sig.output_with(args));
        sig
    }

    /// A question to the solver where the bounds `env` hold.
    fn proof<'a>(&'a self, env: &'a [Predicate]) -> Proof<'a> {
        Proof {
            items: self,
            env,
            solved: HashMap::default(),
            projected: HashMap::default(),
            nodes: 0,
        }
    }

    /// Whether the bounds of the block `imp` hold at its arguments `impl_args`.
    fn bounds_hold(
        &self,
        imp: &ImplDef,
        impl_args: &[Ty],
        env: &[Predicate],
        depth: usize,
    ) -> Solution {
        self.proof(env).solve_all(&imp.goals(impl_args), depth)
    }

    /// The blocks whose bounds overflow while proving `ty: tr<args>` through them, where
    /// `env` is assumed: rustc's well-formedness check of a where-clause assembles the
    /// `impl` candidates beside the where-clause itself and evaluates them, so a block
    /// asking for the trait at an ever larger type (`impl<T, U: Lp<V<T>>> Lp<T> for U`)
    /// overflows (E0275), while one that only asks for the same bound again (`impl<T:
    /// Foo> Foo for T`) is proved by the where-clause.
    #[must_use]
    pub fn overflowing_impls(
        &self,
        ty: &Ty,
        tr: DefId,
        args: &[Ty],
        env: &[Predicate],
    ) -> Vec<DefId> {
        self.matching_impls(tr, ty, args)
            .into_iter()
            .filter(|(imp, impl_args)| {
                self.bounds_hold(imp, impl_args, env, 1) == Solution::Overflow
            })
            .map(|(imp, _)| imp.def)
            .collect()
    }

    /// What the only impl that could prove `ty: tr<args>` asks for: the goals of the one
    /// block whose header matches, or of the built-in or derived impl (a type with both is
    /// an error, E0215, and either may have failed). `None` without a candidate or with
    /// several blocks. Where `ty: tr<args>` does not hold, one of the goals fails, and an
    /// error reports that one (rustc's nested obligations).
    #[must_use]
    pub fn nested_goals(
        &self,
        ty: &Ty,
        tr: DefId,
        args: &[Ty],
        env: &[Predicate],
    ) -> Option<Vec<Goal>> {
        match (
            self.matching_impls(tr, ty, args).as_slice(),
            self.builtin_goals(ty, tr, args),
        ) {
            ([(imp, impl_args)], _) => Some(self.normalize_goals(imp.goals(impl_args), env)),
            ([], nested) => nested,
            _ => None,
        }
    }

    /// Whether `ty: tr<args>` holds without an `impl` block: through a bound in `env`,
    /// a built-in or derived impl, or because a type holds an error (reported).
    #[must_use]
    pub fn proved_without_impl(&self, ty: &Ty, tr: DefId, args: &[Ty], env: &[Predicate]) -> bool {
        ty.references_error()
            || args.iter().any(Ty::references_error)
            || self.holds_in_env(ty, tr, args, env)
            || self.builtin_goals(ty, tr, args).is_some()
                && self.implements(ty, tr, args, env) == Solution::Yes
    }

    /// Whether a bound in `env` implies `ty: tr<args>`.
    #[must_use]
    pub fn holds_in_env(&self, ty: &Ty, tr: DefId, args: &[Ty], env: &[Predicate]) -> bool {
        env.iter().any(|pred| self.implied_by(pred, ty, tr, args))
    }

    /// Whether the bound `pred` implies `ty: tr<args>`.
    fn implied_by(&self, pred: &Predicate, ty: &Ty, tr: DefId, args: &[Ty]) -> bool {
        pred.self_ty == *ty
            && self
                .elaborate(pred.trait_, ty, &pred.args)
                .iter()
                .any(|(t, a)| *t == tr && a.as_slice() == args)
    }

    /// Whether `ty` is a struct or enum that derives the language trait `tr`.
    fn derived(&self, ty: &Ty, tr: DefId) -> bool {
        let Ty::Adt(def, _) = ty else {
            return false;
        };
        self.lang_of(tr).is_some_and(|lang| {
            self.adt_def(*def)
                .is_some_and(|adt| adt.derives.contains(lang))
        })
    }

    /// The impl of the trait `tr` that `ty` has by a rule of the language or by its derive
    /// at the trait's arguments `args` (see [`BuiltinImpl`]); `None` for a trait without
    /// such rules, and where only the `impl` blocks or the bounds could prove it (a
    /// struct's or enum's own `impl Copy`, `i32: PartialEq<S>`). `ty` and `args` may have
    /// inference variables; a type that is one itself is a literal's. `fresh` makes a new
    /// variable, for a part of the impl the types do not decide.
    #[must_use]
    pub fn builtin_impl(
        &self,
        ty: &Ty,
        tr: DefId,
        args: &[Ty],
        fresh: &mut dyn FnMut() -> Ty,
    ) -> Option<BuiltinImpl> {
        let rule = match self.builtin_trait(tr)? {
            BuiltinTrait::Copy | BuiltinTrait::Clone => copy_clone_rule(ty, self.derived(ty, tr))?,
            BuiltinTrait::Eq | BuiltinTrait::Ord => {
                if matches!(ty, Ty::Infer(_)) {
                    return Some(BuiltinImpl::Several { nested: Vec::new() });
                }
                total_comparison_rule(ty)?
            }
            own @ (BuiltinTrait::PartialEq | BuiltinTrait::PartialOrd) => {
                let ordered = own == BuiltinTrait::PartialOrd;
                return comparison_impl(ty, args.first()?, tr, ordered, fresh);
            }
        };
        let nested = match rule {
            BuiltinRule::Never => return Some(BuiltinImpl::Never),
            BuiltinRule::Always => Vec::new(),
            BuiltinRule::Parts => ty
                .parts()
                .iter()
                .map(|part| Goal {
                    ty: part.clone(),
                    trait_: tr,
                    args: Vec::new(),
                })
                .collect(),
        };
        Some(BuiltinImpl::When {
            ty: ty.clone(),
            args: Vec::new(),
            nested,
        })
    }

    /// [`ItemTypes::builtin_impl`] where nothing can be inferred: a part of the impl that
    /// `ty` and `args` leave open is an error type, so an impl that has one is never for
    /// them as they are.
    fn known_builtin_impl(&self, ty: &Ty, tr: DefId, args: &[Ty]) -> Option<BuiltinImpl> {
        self.builtin_impl(ty, tr, args, &mut || Ty::Error)
    }

    /// What the built-in or derived impl for exactly `ty: tr<args>` asks for, if there is
    /// one.
    #[must_use]
    pub fn builtin_goals(&self, ty: &Ty, tr: DefId, args: &[Ty]) -> Option<Vec<Goal>> {
        self.known_builtin_impl(ty, tr, args)?.goals_at(ty, args)
    }

    /// Whether the built-in impl of `tr` for `ty` is for two types, `impl<A, B>
    /// PartialEq<&B> for &A`, whose lifetimes are independent, rather than for `ty` alone
    /// (`impl<A> PartialEq for (A,)`, whose argument is `Self`).
    #[must_use]
    pub fn builtin_impl_is_heterogeneous(&self, ty: &Ty, tr: DefId) -> bool {
        match self.builtin_trait(tr) {
            Some(BuiltinTrait::PartialEq) => {
                matches!(ty, Ty::Ref(..) | Ty::Array(..) | Ty::Slice(_))
            }
            Some(BuiltinTrait::PartialOrd) => matches!(ty, Ty::Ref(..)),
            _ => false,
        }
    }

    /// Whether values of `ty` are copied rather than moved where the bounds `env` hold
    /// (a type parameter with a `Copy` bound is, decision 86).
    #[must_use]
    pub fn is_copy_in(&self, ty: &Ty, env: &[Predicate]) -> bool {
        match self.lang_item(LangItem::Copy) {
            Some(copy) => self.implements(ty, copy, &[], env) == Solution::Yes,
            None => ty.is_copy(),
        }
    }

    /// Whether values of `ty`, which holds no type parameter, are copied rather than
    /// moved.
    #[must_use]
    pub fn is_copy(&self, ty: &Ty) -> bool {
        self.is_copy_in(ty, &[])
    }

    /// The function a call of the trait method `def` at the generic arguments `args`
    /// (`Self` first, then the trait's own arguments, then the method's) runs, with its
    /// generic arguments: the implementing block's method (its block's arguments, then the
    /// method's own), or the trait's provided method itself when the block does not
    /// override it. Any other function, or a trait reference no block matches, is
    /// returned as it is.
    #[must_use]
    pub fn resolve_trait_call(
        &self,
        resolve: &ResolveResults,
        def: DefId,
        args: &[Ty],
    ) -> (DefId, Vec<Ty>) {
        let unchanged = (def, args.to_vec());
        let Some(tr) = resolve
            .def(def)
            .parent
            .filter(|&p| self.trait_def(p).is_some())
        else {
            return unchanged;
        };
        let Some((imp, impl_args)) = self.select_member_impl(tr, args) else {
            return unchanged;
        };
        match resolve.impl_item(imp.def, &resolve.def(def).name) {
            Some(method) => {
                let mut all = impl_args;
                all.extend(args[1 + self.trait_param_count(tr)..].iter().cloned());
                (method, all)
            }
            None => unchanged,
        }
    }
}

/// E0353 (rustc's E0275): proving `shown: trait_name` at `span` overflowed the recursion
/// limit.
#[must_use]
pub fn overflow_error(span: Span, shown: &str, trait_name: &str) -> sabiko_diagnostics::Diagnostic {
    sabiko_diagnostics::Diagnostic::error(
        sabiko_diagnostics::ErrorCode::OVERFLOW_EVALUATING,
        format!("overflow evaluating the requirement `{shown}: {trait_name}`"),
    )
    .with_label(span, "the bounds of the `impl` blocks that could prove it require it at ever larger types")
    .with_note("an `impl` block's bound asks for the trait at a type that grows each time, so proving it never ends")
}

/// E0341 (rustc's E0277): `shown: trait_name`, required at `span`, does not hold.
#[must_use]
pub fn unsatisfied_error(
    span: Span,
    shown: &str,
    trait_name: &str,
) -> sabiko_diagnostics::Diagnostic {
    sabiko_diagnostics::Diagnostic::error(
        sabiko_diagnostics::ErrorCode::UNSATISFIED_BOUND,
        format!("the trait bound `{shown}: {trait_name}` is not satisfied"),
    )
    .with_label(
        span,
        format!("the trait `{trait_name}` is not implemented for `{shown}`"),
    )
}

impl ItemTypes {
    /// [`trait_ref_str`] for a bound on `ty`, leaving out the arguments at the end that are
    /// the trait's defaults, as rustc does: `S: PartialEq`, not `S: PartialEq<S>`.
    #[must_use]
    pub fn trait_ref_for(
        &self,
        resolve: &ResolveResults,
        ty: &Ty,
        tr: DefId,
        args: &[Ty],
    ) -> String {
        let mut shown = args;
        if let Some(t) = self.trait_def(tr) {
            let params: Vec<DefId> = std::iter::once(t.self_param)
                .chain(t.params.iter().copied())
                .collect();
            let all: Vec<Ty> = std::iter::once(ty).chain(args).cloned().collect();
            while let Some((last, before)) = shown.split_last() {
                let default = t.defaults.get(before.len()).and_then(Option::as_ref);
                if default.is_none_or(|d| d.subst(&params, &all) != *last) {
                    break;
                }
                shown = before;
            }
        }
        trait_ref_str(resolve, tr, shown)
    }
}

/// The trait `tr` at the arguments `args` (after `Self`), as diagnostics show it:
/// `From<u8>`, or `Show` for a trait without parameters.
#[must_use]
pub fn trait_ref_str(resolve: &ResolveResults, tr: DefId, args: &[Ty]) -> String {
    let name = &resolve.def(tr).name;
    if args.is_empty() {
        return name.clone();
    }
    let args: Vec<String> = args.iter().map(|a| a.display(resolve)).collect();
    format!("{name}<{}>", args.join(", "))
}

/// A bound of an `impl` block (or any item with type parameters `params`) at the
/// arguments `args`: its type and its trait's arguments.
#[must_use]
pub fn instantiate_pred(pred: &Predicate, params: &[DefId], args: &[Ty]) -> (Ty, Vec<Ty>) {
    (
        pred.self_ty.subst(params, args),
        pred.args.iter().map(|a| a.subst(params, args)).collect(),
    )
}

/// Whether `ty` has no size: `str` or a slice, which only references hold. A type
/// parameter never stands for one (rustc's implicit `Sized` bound).
#[must_use]
pub fn is_unsized(ty: &Ty) -> bool {
    matches!(ty, Ty::Prim(sabiko_resolve::PrimTy::Str) | Ty::Slice(_))
}

/// Whether `a` and `b` may be the same type once the types in them that are not known yet
/// (an error type, an inference variable, an array of [`UNKNOWN_LEN`] elements) are, for
/// some types of the parameters `vars` holds for. `false` only when they differ whatever
/// these are.
pub(crate) fn may_be_same(a: &Ty, b: &Ty, vars: &impl Fn(DefId) -> bool) -> bool {
    let any = |ty: &Ty| match ty {
        Ty::Error | Ty::Infer(_) => true,
        Ty::Param(p) => vars(*p),
        _ => false,
    };
    let all = |a: &[Ty], b: &[Ty]| {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| may_be_same(x, y, vars))
    };
    if any(a) || any(b) {
        return true;
    }
    match (a, b) {
        (Ty::Ref(m1, a), Ty::Ref(m2, b)) => m1 == m2 && may_be_same(a, b, vars),
        (Ty::Array(a, n), Ty::Array(b, m)) => {
            (n == m || *n == UNKNOWN_LEN || *m == UNKNOWN_LEN) && may_be_same(a, b, vars)
        }
        (Ty::Slice(a), Ty::Slice(b)) => may_be_same(a, b, vars),
        (Ty::Tuple(a), Ty::Tuple(b)) => all(a, b),
        (Ty::Adt(d1, a), Ty::Adt(d2, b)) => d1 == d2 && all(a, b),
        _ => a == b,
    }
}

/// What comparing two types finds first ([`meet`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Meet {
    Same,
    Different,
    /// An array of [`UNKNOWN_LEN`] elements, before any difference.
    Unknown,
}

/// Compares `a` and `b`, whose parameters `vars` stand for any type (`known` is what is
/// known of them), in the order rustc relates two types: left to right, an array's element
/// before its length. A length is needed where it is compared, or its type bound to a
/// parameter.
pub(crate) fn meet(a: &Ty, b: &Ty, vars: &[DefId], known: &mut HashMap<DefId, Ty>) -> Meet {
    let (a, b) = (walk(a, vars, known), walk(b, vars, known));
    let mut all = |left: &[Ty], right: &[Ty]| {
        if left.len() != right.len() {
            return Meet::Different;
        }
        let mut each = left.iter().zip(right).map(|(l, r)| meet(l, r, vars, known));
        each.find(|found| *found != Meet::Same)
            .unwrap_or(Meet::Same)
    };
    match (&a, &b) {
        (Ty::Param(p), Ty::Param(q)) if p == q => Meet::Same,
        (Ty::Param(p), ty) | (ty, Ty::Param(p)) if vars.contains(p) => {
            if has_unknown_len(ty) {
                return Meet::Unknown;
            }
            if occurs(*p, ty, vars, known) {
                return Meet::Different;
            }
            known.insert(*p, ty.clone());
            Meet::Same
        }
        (Ty::Array(left, n), Ty::Array(right, m)) => match meet(left, right, vars, known) {
            Meet::Same if *n == UNKNOWN_LEN || *m == UNKNOWN_LEN => Meet::Unknown,
            Meet::Same if n != m => Meet::Different,
            found => found,
        },
        (Ty::Ref(m1, left), Ty::Ref(m2, right)) if m1 == m2 => meet(left, right, vars, known),
        (Ty::Slice(left), Ty::Slice(right)) => meet(left, right, vars, known),
        (Ty::Tuple(left), Ty::Tuple(right)) => all(left, right),
        (Ty::Adt(d1, left), Ty::Adt(d2, right)) if d1 == d2 => all(left, right),
        _ if a == b => Meet::Same,
        _ => Meet::Different,
    }
}

fn has_unknown_len(ty: &Ty) -> bool {
    matches!(ty, Ty::Array(_, UNKNOWN_LEN)) || ty.parts().iter().any(has_unknown_len)
}

/// Whether `ty` is an instance of the pattern `pat`, whose parameters `params` stand for
/// any type (the same one at each occurrence): `bound` collects what each stands for.
pub(crate) fn match_ty(pat: &Ty, ty: &Ty, params: &[DefId], bound: &mut [Option<Ty>]) -> bool {
    if let Ty::Param(p) = pat {
        if let Some(i) = params.iter().position(|q| q == p) {
            if let Some(b) = &bound[i] {
                return b == ty;
            }
            bound[i] = Some(ty.clone());
            return true;
        }
    }
    match (pat, ty) {
        // Only the prelude's blocks hold references (`From<&Option<T>> for Option<&T>`,
        // `check_impl_type`); no block's type holds a slice.
        (Ty::Ref(m1, a), Ty::Ref(m2, b)) => m1 == m2 && match_ty(a, b, params, bound),
        (Ty::Array(a, n), Ty::Array(b, m)) => n == m && match_ty(a, b, params, bound),
        (Ty::Tuple(a), Ty::Tuple(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| match_ty(x, y, params, bound))
        }
        (Ty::Adt(d1, a), Ty::Adt(d2, b)) => {
            d1 == d2
                && a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| match_ty(x, y, params, bound))
        }
        (a, b) => a == b,
    }
}

/// The substitution under which two lists of patterns are the same types, when one
/// exists: their parameters (`vars`, distinct between them) stand for any types. Two
/// trait `impl` blocks of one trait overlap when their headers unify (rustc's E0119).
pub(crate) fn unify_headers(a: &[Ty], b: &[Ty], vars: &[DefId]) -> Option<HashMap<DefId, Ty>> {
    let mut subst = HashMap::default();
    let ok = a.len() == b.len() && a.iter().zip(b).all(|(l, r)| unify(l, r, vars, &mut subst));
    ok.then_some(subst)
}

/// Whether two patterns, whose parameters are `a_vars` and `b_vars`, can never be the
/// same type because their outermost constructors differ (a cheap test before
/// [`unify_headers`]).
pub(crate) fn heads_differ(a: &Ty, b: &Ty, a_vars: &[DefId], b_vars: &[DefId]) -> bool {
    let var = |t: &Ty, vars: &[DefId]| matches!(t, Ty::Param(p) if vars.contains(p));
    if var(a, a_vars) || var(b, b_vars) {
        return false;
    }
    match (a, b) {
        (Ty::Adt(x, _), Ty::Adt(y, _)) => x != y,
        (Ty::Tuple(x), Ty::Tuple(y)) => x.len() != y.len(),
        (Ty::Array(_, n), Ty::Array(_, m)) => n != m,
        (Ty::Ref(m1, _), Ty::Ref(m2, _)) => m1 != m2,
        (Ty::Slice(_), Ty::Slice(_)) => false,
        // Two different constructors, or one against a type without arguments (a
        // primitive, a parameter that is no variable): different types.
        _ => a != b,
    }
}

/// `ty` with every variable the substitution binds replaced, transitively.
pub(crate) fn apply(ty: &Ty, vars: &[DefId], subst: &HashMap<DefId, Ty>) -> Ty {
    ty.map_params(&mut |p| {
        subst
            .get(&p)
            .filter(|_| vars.contains(&p))
            .map(|t| apply(t, vars, subst))
    })
}

fn walk(ty: &Ty, vars: &[DefId], s: &HashMap<DefId, Ty>) -> Ty {
    let mut ty = ty.clone();
    while let Ty::Param(p) = &ty {
        match s.get(p) {
            Some(t) if vars.contains(p) => ty = t.clone(),
            _ => break,
        }
    }
    ty
}

/// Whether the variable `var` occurs in `ty` under the substitution: binding it there
/// would make an infinite type (`T = Option<T>`).
fn occurs(var: DefId, ty: &Ty, vars: &[DefId], s: &HashMap<DefId, Ty>) -> bool {
    match walk(ty, vars, s) {
        Ty::Param(p) => p == var,
        Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => occurs(var, &inner, vars, s),
        Ty::Tuple(elems) => elems.iter().any(|e| occurs(var, e, vars, s)),
        Ty::Adt(_, args) => args.iter().any(|a| occurs(var, a, vars, s)),
        Ty::Assoc(p) => p.1.iter().any(|a| occurs(var, a, vars, s)),
        _ => false,
    }
}

fn unify(left: &Ty, right: &Ty, vars: &[DefId], subst: &mut HashMap<DefId, Ty>) -> bool {
    let (left, right) = (walk(left, vars, subst), walk(right, vars, subst));
    match (&left, &right) {
        (Ty::Param(p), Ty::Param(q)) if p == q => true,
        (Ty::Param(p), _) if vars.contains(p) => {
            if occurs(*p, &right, vars, subst) {
                return false;
            }
            subst.insert(*p, right.clone());
            true
        }
        (_, Ty::Param(q)) if vars.contains(q) => {
            if occurs(*q, &left, vars, subst) {
                return false;
            }
            subst.insert(*q, left.clone());
            true
        }
        (Ty::Ref(lm, li), Ty::Ref(rm, ri)) => lm == rm && unify(li, ri, vars, subst),
        (Ty::Array(li, ln), Ty::Array(ri, rn)) => ln == rn && unify(li, ri, vars, subst),
        (Ty::Tuple(ls), Ty::Tuple(rs)) => {
            ls.len() == rs.len()
                && ls
                    .iter()
                    .zip(rs.iter())
                    .all(|(l, r)| unify(l, r, vars, subst))
        }
        (Ty::Adt(ld, ls), Ty::Adt(rd, rs)) => {
            ld == rd
                && ls.len() == rs.len()
                && ls
                    .iter()
                    .zip(rs.iter())
                    .all(|(l, r)| unify(l, r, vars, subst))
        }
        _ => left == right,
    }
}

#[cfg(test)]
#[allow(clippy::many_single_char_names)]
mod tests {
    use sabiko_diagnostics::DiagnosticSink;
    use std::fmt::Write as _;

    use sabiko_resolve::{CoreItem, DefKind, ResolveResults};
    use sabiko_span::FileId;

    use super::*;
    use crate::TypeckResults;

    fn run(src: &str) -> (TypeckResults, ResolveResults, Vec<String>) {
        let mut sink = DiagnosticSink::new();
        let mut ast = sabiko_parser::parse_file(FileId(0), src, &mut sink);
        assert!(!sink.has_errors(), "parse errors: {:?}", sink.diagnostics());
        let resolve = sabiko_resolve::resolve(&mut ast, &mut sink);
        let results = crate::typeck(&ast, &resolve, &mut sink);
        let msgs = sink
            .into_vec()
            .into_iter()
            .map(|d| format!("{} {}", d.code, d.message))
            .collect();
        (results, resolve, msgs)
    }

    fn named(resolve: &ResolveResults, kind: DefKind, name: &str) -> DefId {
        resolve
            .defs_of_kind(kind)
            .find(|&d| resolve.def(d).name == name)
            .unwrap_or_else(|| panic!("no {name}"))
    }

    fn adt(resolve: &ResolveResults, name: &str) -> Ty {
        Ty::Adt(named(resolve, DefKind::Struct, name), Vec::new().into())
    }

    const TWO_IMPLS: &str = "
struct S;
struct W<T> { V: T }
trait Conv<T> { fn Conv(&self) -> T; }
impl Conv<i32> for S { fn Conv(&self) -> i32 { 1 } }
impl Conv<bool> for S { fn Conv(&self) -> bool { true } }
impl<T> Conv<T> for W<T> { fn Conv(&self) -> T { loop {} } }
trait Sup<T> { }
trait Sub<T>: Sup<T> { }
trait Add<Rhs = Self> { fn Add(&self, r: Rhs) -> i32; }
impl Add for S { fn Add(&self, r: S) -> i32 { 1 } }
impl Add<i32> for S { fn Add(&self, r: i32) -> i32 { r } }
";

    /// Selection picks the block by the trait's arguments, binds a blanket block's
    /// parameter across the type and the arguments, and fills in a default argument.
    #[test]
    fn selection_matches_type_and_arguments() {
        let (r, resolve, msgs) = run(TWO_IMPLS);
        assert!(msgs.is_empty(), "{msgs:?}");
        let items = &r.items;
        let conv = named(&resolve, DefKind::Trait, "Conv");
        let s = adt(&resolve, "S");
        let i32_ = Ty::Prim(PrimTy::I32);
        let bool_ = Ty::Prim(PrimTy::Bool);
        let (a, _) = items
            .select_impl(conv, &s, std::slice::from_ref(&i32_), &[])
            .unwrap();
        let (b, _) = items
            .select_impl(conv, &s, std::slice::from_ref(&bool_), &[])
            .unwrap();
        assert_ne!(a.def, b.def);
        assert!(items
            .select_impl(conv, &s, &[Ty::Prim(PrimTy::U8)], &[])
            .is_none());
        assert!(items.select_impl(conv, &s, &[], &[]).is_none());
        let w = Ty::Adt(
            named(&resolve, DefKind::Struct, "W"),
            vec![bool_.clone()].into(),
        );
        let (_, args) = items
            .select_impl(conv, &w, std::slice::from_ref(&bool_), &[])
            .unwrap();
        assert_eq!(args, std::slice::from_ref(&bool_));
        assert!(items
            .select_impl(conv, &w, std::slice::from_ref(&i32_), &[])
            .is_none());
        let no = items.implements(&w, conv, std::slice::from_ref(&i32_), &[]);
        assert_eq!(no, Solution::No);
        assert_eq!(items.implements(&s, conv, &[bool_], &[]), Solution::Yes);
        // `impl Add for S` is `impl Add<S> for S`.
        let add = named(&resolve, DefKind::Trait, "Add");
        let blocks: Vec<&Vec<Ty>> = items.impls_of(add).map(|i| &i.trait_args).collect();
        assert_eq!(blocks, [&vec![s.clone()], &vec![i32_.clone()]]);
        // A member call resolves to the block of its arguments.
        let method = resolve.trait_item(add, "Add").unwrap();
        let (to_s, _) = items.resolve_trait_call(&resolve, method, &[s.clone(), s.clone()]);
        let (to_i, _) = items.resolve_trait_call(&resolve, method, &[s.clone(), i32_]);
        assert_ne!(to_s, to_i);
        assert_ne!(to_s, method);
        // Too few arguments: nothing to select.
        assert_eq!(items.resolve_trait_call(&resolve, method, &[s]).0, method);
    }

    /// A bound implies its supertraits at the arguments substituted, and only those.
    #[test]
    fn bounds_imply_supertraits_at_their_arguments() {
        let (r, resolve, _) = run(TWO_IMPLS);
        let items = &r.items;
        let (sub, sup) = (
            named(&resolve, DefKind::Trait, "Sub"),
            named(&resolve, DefKind::Trait, "Sup"),
        );
        let param = named(&resolve, DefKind::TyParam, "Rhs");
        let t = Ty::Param(param);
        let env = [Predicate {
            self_ty: t.clone(),
            trait_: sub,
            args: vec![Ty::Prim(PrimTy::I32)],
            span: Span::dummy(),
        }];
        let i32_ = [Ty::Prim(PrimTy::I32)];
        assert_eq!(items.implements(&t, sup, &i32_, &env), Solution::Yes);
        assert_eq!(items.implements(&t, sub, &i32_, &env), Solution::Yes);
        let bool_ = [Ty::Prim(PrimTy::Bool)];
        assert_eq!(items.implements(&t, sup, &bool_, &env), Solution::No);
        assert_eq!(
            *items.elaborate(sub, &t, &i32_),
            [(sub, i32_.to_vec()), (sup, i32_.to_vec())]
        );
        assert_eq!(items.trait_param_count(sub), 1);
    }

    /// Coherence unifies the whole headers, with an occurs check, and does not count a
    /// block whose bound fails where only this file could make it hold.
    #[test]
    fn coherence_over_headers() {
        let (_, _, msgs) = run("
struct S;
struct W<T> { V: T }
trait Tr<T> { }
impl<T> Tr<T> for T { }
impl<T> Tr<T> for W<T> { }
impl Tr<i32> for S { }
impl Tr<bool> for S { }
trait Show { }
trait Loud { }
impl<T: Show> Loud for T { }
impl Loud for S { }
");
        assert!(msgs.is_empty(), "{msgs:?}");
        let (_, _, msgs) = run("
struct S;
trait Tr<T> { }
impl<T> Tr<T> for T { }
impl Tr<S> for S { }
trait Show { }
trait Loud { }
impl Show for S { }
impl<T: Show> Loud for T { }
impl Loud for S { }
impl<U> Tr<i32> for i64 { }
");
        assert_eq!(
            msgs,
            [
                "E0352 the type parameter `U` is not constrained by the impl trait, self type, or predicates",
                "E0215 conflicting implementations of trait `Tr<S>` for type `S`",
                "E0215 conflicting implementations of trait `Loud` for type `S`",
            ]
        );
    }

    /// Inference: one candidate block decides an integer argument, a bound in scope
    /// decides a trait argument, and two candidates leave it to an annotation.
    #[test]
    fn selection_guides_inference() {
        let (r, resolve, msgs) = run("
struct S;
trait Mk<A> { fn Mk(a: A) -> Self; }
impl Mk<u8> for S { fn Mk(a: u8) -> S { S } }
impl Mk<bool> for S { fn Mk(a: bool) -> S { S } }
fn Lit() -> S { let n = 7; Mk::Mk(n) }
fn Bound<T: Mk<U>, U>(u: U) -> T { let v = u; T::Mk(v) }
");
        assert!(msgs.is_empty(), "{msgs:?}");
        let body = r.body(named(&resolve, DefKind::Fn, "Lit"));
        let n: Vec<String> = body
            .local_types
            .values()
            .map(|t| t.display(&resolve))
            .collect();
        assert_eq!(n, ["u8"]);
        let (_, _, msgs) = run("
struct S;
trait Conv<T> { fn Conv(&self) -> T; }
impl Conv<i32> for S { fn Conv(&self) -> i32 { 1 } }
impl Conv<bool> for S { fn Conv(&self) -> bool { true } }
fn F() -> i32 { let c = S.Conv(); 1 }
fn G() -> i32 { S.Conv() }
");
        assert_eq!(msgs, ["E0313 type annotations needed"]);
    }

    #[test]
    fn heads_and_headers() {
        let (a, b) = (DefId(1000), DefId(1001));
        let pa = Ty::Param(a);
        let i32_ = Ty::Prim(PrimTy::I32);
        let tup = |t: Ty| Ty::Tuple(Box::new(vec![t]));
        assert!(!heads_differ(&pa, &i32_, &[a], &[]));
        assert!(!heads_differ(&i32_, &Ty::Param(b), &[], &[b]));
        assert!(heads_differ(&i32_, &Ty::Prim(PrimTy::U8), &[], &[]));
        assert!(heads_differ(&tup(i32_.clone()), &i32_, &[], &[]));
        assert!(heads_differ(&i32_, &tup(i32_.clone()), &[], &[]));
        assert!(!heads_differ(
            &tup(i32_.clone()),
            &tup(Ty::Prim(PrimTy::U8)),
            &[],
            &[]
        ));
        assert!(heads_differ(
            &Ty::shared_ref(i32_.clone()),
            &Ty::mut_ref(i32_.clone()),
            &[],
            &[]
        ));
        // `T: Tr<T>` against `(U,): Tr<U>`: `T = (U,)` and `T = U` would be infinite.
        let looping = unify_headers(
            &[pa.clone(), pa.clone()],
            &[tup(Ty::Param(b)), Ty::Param(b)],
            &[a, b],
        );
        assert!(looping.is_none());
        let s = unify_headers(
            &[pa.clone(), i32_.clone()],
            &[Ty::Param(b), Ty::Param(b)],
            &[a, b],
        )
        .unwrap();
        assert_eq!(apply(&pa, &[a, b], &s), i32_);
        assert!(unify_headers(std::slice::from_ref(&pa), &[], &[a]).is_none());
        let r = Ty::shared_ref(pa.clone());
        let m = unify_headers(std::slice::from_ref(&r), &[Ty::mut_ref(i32_.clone())], &[a]);
        assert!(m.is_none());
        assert!(unify_headers(&[r], &[Ty::shared_ref(i32_.clone())], &[a]).is_some());
        // References of one mutability and slices differ only below the head.
        let u8_ = Ty::Prim(PrimTy::U8);
        let slice = |t: &Ty| Ty::Slice(Box::new(t.clone()));
        assert!(!heads_differ(
            &Ty::shared_ref(i32_.clone()),
            &Ty::shared_ref(u8_.clone()),
            &[],
            &[]
        ));
        assert!(!heads_differ(
            &Ty::mut_ref(i32_.clone()),
            &Ty::mut_ref(u8_.clone()),
            &[],
            &[]
        ));
        assert!(!heads_differ(&slice(&i32_), &slice(&u8_), &[], &[]));
        assert!(heads_differ(&slice(&i32_), &tup(i32_.clone()), &[], &[]));
        assert!(heads_differ(
            &Ty::shared_ref(i32_.clone()),
            &slice(&i32_),
            &[],
            &[]
        ));
        // A variable unifies with itself: `T: Tr<T>` against `U: Tr<U>` is `T = U` twice.
        let pb = Ty::Param(b);
        let same = unify_headers(
            &[pa.clone(), pa.clone()],
            &[pb.clone(), pb.clone()],
            &[a, b],
        );
        assert_eq!(apply(&pa, &[a, b], &same.unwrap()), pb);
        // The occurs check looks through arrays, references and slices: `T = [U; 2]` and
        // `T = U` would be infinite, like `T = &U` or `T = &[U]` with `T = U`.
        let array = |t: &Ty, n| Ty::Array(Box::new(t.clone()), n);
        for wrapped in [
            array(&pb, 2),
            Ty::shared_ref(pb.clone()),
            Ty::shared_ref(slice(&pb)),
        ] {
            let looping = unify_headers(&[pa.clone(), pa.clone()], &[wrapped, pb.clone()], &[a, b]);
            assert!(looping.is_none());
        }
        // Arrays unify at one length and unifying elements only.
        let arrays = |l: Ty, r: Ty| unify_headers(&[l], &[r], &[a]).is_some();
        assert!(arrays(array(&pa, 2), array(&i32_, 2)));
        assert!(!arrays(array(&pa, 2), array(&i32_, 3)));
        assert!(!arrays(array(&u8_, 2), array(&i32_, 2)));
    }

    /// `Ty::nodes` counts every constructor of a type, through references, arrays, slices,
    /// tuples and generic arguments.
    #[test]
    fn type_nodes_count_every_constructor() {
        let i32_ = Ty::Prim(PrimTy::I32);
        let pair = Ty::Tuple(Box::new(vec![i32_.clone(), i32_.clone()]));
        let w = |t: Ty| Ty::Adt(DefId(1000), vec![t, Ty::Unit].into());
        assert_eq!(i32_.nodes(), 1);
        assert_eq!(Ty::Param(DefId(1001)).nodes(), 1);
        assert_eq!(Ty::Tuple(Box::default()).nodes(), 1);
        assert_eq!(pair.nodes(), 3);
        assert_eq!(Ty::shared_ref(pair.clone()).nodes(), 4);
        assert_eq!(Ty::Array(Box::new(pair.clone()), 7).nodes(), 4);
        assert_eq!(Ty::Slice(Box::new(pair.clone())).nodes(), 4);
        assert_eq!(w(pair.clone()).nodes(), 5);
        assert_eq!(Ty::Adt(DefId(1000), Box::default()).nodes(), 1);
        let nested = w(Ty::mut_ref(Ty::Tuple(Box::new(vec![w(pair), i32_]))));
        assert_eq!(nested.nodes(), 10);
    }

    /// Elaboration stops once the trait references it added hold as many type nodes as
    /// its bound (one for each reference, and its arguments' constructors), and says so:
    /// the references found so far are returned, the trait is recorded as cut.
    #[test]
    fn elaboration_stops_at_its_bound() {
        let (r, resolve, msgs) = run("
struct W<T> { V: T }
trait A<T>: B<(T, T)> { }
trait B<T>: C<[T; 2]> { }
trait C<T>: D<W<T>> { }
trait D<T> { }
");
        assert!(msgs.is_empty(), "{msgs:?}");
        let items = &r.items;
        let [a, b, c, d] = ["A", "B", "C", "D"].map(|n| named(&resolve, DefKind::Trait, n));
        let i32_ = Ty::Prim(PrimTy::I32);
        let pair = Ty::Tuple(Box::new(vec![i32_.clone(), i32_.clone()]));
        let array = Ty::Array(Box::new(pair.clone()), 2);
        let w = Ty::Adt(
            named(&resolve, DefKind::Struct, "W"),
            vec![array.clone()].into(),
        );
        // `B<(i32, i32)>` is 4 nodes, `C<[(i32, i32); 2]>` 5 more, `D<W<..>>` 6 more.
        let all = [
            (a, vec![i32_.clone()]),
            (b, vec![pair]),
            (c, vec![array]),
            (d, vec![w]),
        ];
        // The bound, how many references come back, and whether elaboration was cut: it
        // is where the nodes so far reach the bound before the next reference's
        // supertraits are added, even when that reference has none (`D` at 15).
        for (bound, found, cut) in [
            (1, 2, true),
            (4, 2, true),
            (5, 3, true),
            (9, 3, true),
            (10, 4, true),
            (15, 4, true),
            (16, 4, false),
            (ELABORATION_BOUND, 4, false),
        ] {
            items.elaboration_cut.set(None);
            let out = items.elaborate_uncached(a, &i32_, std::slice::from_ref(&i32_), bound);
            assert_eq!(out, all[..found], "bound {bound}");
            let was_cut = items.elaboration_cut.get();
            assert_eq!(was_cut, cut.then_some(a), "bound {bound}");
        }
        assert_eq!(*items.elaborate(a, &i32_, std::slice::from_ref(&i32_)), all);
    }

    /// What the borrow checker asks when no `impl` block proves a bound: a bound in
    /// scope does, or the built-in `Copy`/`Clone`, or the type or an argument holds an
    /// error (reported); a trait reference only a block proves, or nothing does, is not.
    #[test]
    fn proved_without_an_impl_block() {
        let (r, resolve, msgs) = run(TWO_IMPLS);
        assert!(msgs.is_empty(), "{msgs:?}");
        let items = &r.items;
        let conv = named(&resolve, DefKind::Trait, "Conv");
        let sup = named(&resolve, DefKind::Trait, "Sup");
        let sub = named(&resolve, DefKind::Trait, "Sub");
        let copy = items.lang_item(LangItem::Copy).unwrap();
        let s = adt(&resolve, "S");
        let i32_ = Ty::Prim(PrimTy::I32);
        let args = std::slice::from_ref(&i32_);
        // Through `impl Conv<i32> for S` only, and not at all at `u8`.
        assert_eq!(items.implements(&s, conv, args, &[]), Solution::Yes);
        assert!(!items.proved_without_impl(&s, conv, args, &[]));
        assert!(!items.proved_without_impl(&s, conv, &[Ty::Prim(PrimTy::U8)], &[]));
        assert!(!items.proved_without_impl(&s, copy, &[], &[]));
        // An error in the type, or in an argument alone.
        assert!(items.proved_without_impl(&Ty::Error, conv, args, &[]));
        assert!(items.proved_without_impl(&s, conv, &[Ty::Error], &[]));
        let w_error = Ty::Adt(
            named(&resolve, DefKind::Struct, "W"),
            vec![Ty::Error].into(),
        );
        assert!(items.proved_without_impl(&w_error, conv, args, &[]));
        // A bound in scope, with the supertraits it implies.
        let param = named(&resolve, DefKind::TyParam, "Rhs");
        let t = Ty::Param(param);
        let env = [Predicate {
            self_ty: t.clone(),
            trait_: sub,
            args: args.to_vec(),
            span: Span::dummy(),
        }];
        assert!(items.proved_without_impl(&t, sup, args, &env));
        assert!(!items.proved_without_impl(&t, sup, args, &[]));
        assert!(!items.proved_without_impl(&t, conv, args, &env));
        // The built-in `Copy`.
        assert!(items.proved_without_impl(&i32_, copy, &[], &[]));
        assert!(!items.proved_without_impl(&Ty::mut_ref(i32_.clone()), copy, &[], &[]));
    }

    const PARTS: &str = "
struct S;
trait Tr { }
#[derive(Clone)] struct D<T> { V: T }
struct W<T> { V: T }
impl<T: Tr + Copy> Clone for W<T> { fn clone(&self) -> W<T> { loop {} } }
";

    fn generic(resolve: &ResolveResults, name: &str, arg: Ty) -> Ty {
        Ty::Adt(named(resolve, DefKind::Struct, name), vec![arg].into())
    }

    /// The built-in `Copy` and `Clone` impls ask for the trait of the type's parts, those
    /// still to be inferred too, and leave a type without a derive to its blocks.
    #[test]
    fn builtin_impls_ask_for_their_parts() {
        let (r, resolve, msgs) = run(PARTS);
        assert!(msgs.is_empty(), "{msgs:?}");
        let items = &r.items;
        let clone = items.lang_item(LangItem::Clone).unwrap();
        let copy = items.lang_item(LangItem::Copy).unwrap();
        let var = Ty::Infer(crate::ty::TyVid(0));
        let goal = |ty: &Ty, trait_| Goal {
            ty: ty.clone(),
            trait_,
            args: Vec::new(),
        };
        let builtin = |ty: &Ty, tr| {
            let mut fresh = || unreachable!("a trait without arguments");
            items.builtin_impl(ty, tr, &[], &mut fresh)
        };
        let when = |ty: &Ty, nested| {
            Some(BuiltinImpl::When {
                ty: ty.clone(),
                args: Vec::new(),
                nested,
            })
        };
        let pair = Ty::Tuple(vec![Ty::BOOL, var.clone()].into());
        assert_eq!(
            builtin(&pair, clone),
            when(&pair, vec![goal(&Ty::BOOL, clone), goal(&var, clone)])
        );
        let derived = generic(&resolve, "D", var.clone());
        assert_eq!(
            builtin(&derived, clone),
            when(&derived, vec![goal(&var, clone)])
        );
        // `D` derives `Clone` alone, `W` has a block, a variable may be anything.
        assert_eq!(builtin(&derived, copy), None);
        let block = generic(&resolve, "W", var.clone());
        assert_eq!(builtin(&block, clone), None);
        assert_eq!(builtin(&var, clone), None);
        assert_eq!(builtin(&Ty::BOOL, copy), when(&Ty::BOOL, Vec::new()));
        let shared = Ty::Ref(Mutability::Not, var.clone().into());
        assert_eq!(builtin(&shared, copy), when(&shared, Vec::new()));
        let unique = Ty::Ref(Mutability::Mut, var.into());
        assert_eq!(builtin(&unique, copy), Some(BuiltinImpl::Never));
        let tr = named(&resolve, DefKind::Trait, "Tr");
        assert_eq!(builtin(&pair, tr), None);
    }

    /// `Self`, `Rhs`, and the built-in impl of `PartialEq` and of `PartialOrd`.
    const COMPARISON_IMPLS: &[(&str, &str, &str, &str)] = &[
        ("i32", "_", "i32: i32", "i32: i32"),
        ("f64", "_", "f64: f64", "f64: f64"),
        ("()", "_", "(): ()", "(): ()"),
        ("i32", "u8", "i32: i32", "i32: i32"),
        ("str", "_", "several", "str: str"),
        ("str", "str", "str: str", "str: str"),
        // A literal: the primitive it is compared with.
        ("_", "_", "several", "several"),
        ("_", "u8", "u8: u8", "u8: u8"),
        ("_", "&u8", "none", "none"),
        ("&i32", "_", "several if i32: _", "&i32: &_ if i32: _"),
        (
            "&mut i32",
            "_",
            "several if i32: _",
            "&mut i32: &mut _ if i32: _",
        ),
        ("&i32", "&_", "&i32: &_ if i32: _", "&i32: &_ if i32: _"),
        ("&i32", "&mut _", "&i32: &mut _ if i32: _", "none"),
        ("&i32", "[i32; 2]", "none", "none"),
        ("&_", "[u8; 2]", "&[_]: [u8; 2] if _: u8", "none"),
        ("&[_]", "[u8; 2]", "&[_]: [u8; 2] if _: u8", "none"),
        ("&mut [_]", "[u8; 2]", "&mut [_]: [u8; 2] if _: u8", "none"),
        (
            "[i8; 2]",
            "_",
            "several if i8: _",
            "[i8; 2]: [i8; 2] if i8: i8",
        ),
        (
            "[i8; 2]",
            "[_; 2]",
            "[i8; 2]: [_; 2] if i8: _",
            "[i8; 2]: [i8; 2] if i8: i8",
        ),
        ("[i8; 2]", "[_; 3]", "none", "[i8; 2]: [i8; 2] if i8: i8"),
        (
            "[i8; 2]",
            "[u8]",
            "[i8; 2]: [u8] if i8: u8",
            "[i8; 2]: [i8; 2] if i8: i8",
        ),
        (
            "[i8; 2]",
            "&[u8]",
            "[i8; 2]: &[u8] if i8: u8",
            "[i8; 2]: [i8; 2] if i8: i8",
        ),
        (
            "[i8; 2]",
            "&mut _",
            "[i8; 2]: &mut [_] if i8: _",
            "[i8; 2]: [i8; 2] if i8: i8",
        ),
        ("[i8; 2]", "&i8", "none", "[i8; 2]: [i8; 2] if i8: i8"),
        ("[i8]", "_", "several if i8: _", "[i8]: [i8] if i8: i8"),
        (
            "[i8]",
            "[u8; 2]",
            "[i8]: [u8; 2] if i8: u8",
            "[i8]: [i8] if i8: i8",
        ),
        ("[i8]", "&[i8]", "none", "[i8]: [i8] if i8: i8"),
        (
            "(i8, &_)",
            "_",
            "(i8, &_): (i8, &_) if i8: i8, &_: &_",
            "(i8, &_): (i8, &_) if i8: i8, &_: &_",
        ),
        ("S", "_", "none", "none"),
        ("i32", "S", "i32: i32", "i32: i32"),
    ];

    /// The built-in comparison impls, with `_` for what is not known yet, as rustc 1.99.1
    /// infers them: the one that could apply, with what it asks for, or that there are
    /// several.
    #[test]
    fn builtin_comparison_impls() {
        let rows = COMPARISON_IMPLS;
        let mut src = "struct S;".to_owned();
        for (ty, rhs, _, _) in rows {
            let known = |t: &str| t.replace('_', "S2");
            let (ty, rhs) = (known(ty), known(rhs));
            let _ = write!(src, "fn F(a: &{ty}, b: &{rhs}) {{}}");
        }
        src.push_str("struct S2;");
        let (items, resolve) = with_prelude(&src);
        // `S2` stands for `_` in the source: a signature cannot have one.
        let hole = adt(&resolve, "S2");
        let sigs = resolve
            .defs_of_kind(DefKind::Fn)
            .filter(|&d| !resolve.is_prelude(d) && resolve.def(d).name == "F")
            .map(|d| items.fn_sig(d).inputs.clone());
        let mut checked = 0;
        for (row, inputs) in rows.iter().zip(sigs) {
            checked += 1;
            let open = |t: &Ty| match t {
                Ty::Ref(_, t) => replace(t, &hole, &Ty::Infer(crate::ty::TyVid(0))),
                other => panic!("{other:?}"),
            };
            let (ty, rhs) = (open(&inputs[0]), open(&inputs[1]));
            for (item, expected) in [(CoreItem::PartialEq, row.2), (CoreItem::PartialOrd, row.3)] {
                let tr = resolve.core_item(item).unwrap();
                let mut fresh = || Ty::Infer(crate::ty::TyVid(1));
                let found = items.builtin_impl(&ty, tr, std::slice::from_ref(&rhs), &mut fresh);
                let pair = |ty: &Ty, args: &[Ty]| {
                    format!("{}: {}", ty.display(&resolve), args[0].display(&resolve))
                };
                let (head, nested) = match found {
                    None => ("none".to_owned(), Vec::new()),
                    Some(BuiltinImpl::Never) => ("never".to_owned(), Vec::new()),
                    Some(BuiltinImpl::Several { nested }) => ("several".to_owned(), nested),
                    Some(BuiltinImpl::When { ty, args, nested }) => (pair(&ty, &args), nested),
                };
                assert!(nested.iter().all(|g| g.trait_ == tr));
                let nested: Vec<String> = nested.iter().map(|g| pair(&g.ty, &g.args)).collect();
                let shown = if nested.is_empty() {
                    head
                } else {
                    format!("{head} if {}", nested.join(", "))
                };
                assert_eq!(shown, expected, "{}: {item:?}<{}>", row.0, row.1);
            }
        }
        assert_eq!(checked, rows.len());
    }

    /// `ty` with every `from` in it replaced by `to`.
    fn replace(ty: &Ty, from: &Ty, to: &Ty) -> Ty {
        let inner = |t: &Ty| Box::new(replace(t, from, to));
        match ty {
            t if t == from => to.clone(),
            Ty::Ref(m, t) => Ty::Ref(*m, inner(t)),
            Ty::Slice(t) => Ty::Slice(inner(t)),
            Ty::Array(t, n) => Ty::Array(inner(t), *n),
            Ty::Tuple(ts) => Ty::Tuple(Box::new(ts.iter().map(|t| *inner(t)).collect())),
            t => t.clone(),
        }
    }

    /// The type tables of `src` with the `core` prelude, which must have no errors.
    fn with_prelude(src: &str) -> (ItemTypes, ResolveResults) {
        let mut sink = DiagnosticSink::new();
        let mut map = sabiko_diagnostics::SourceMap::new();
        let file = map.add("main.sabi", src);
        let options = sabiko_parser::ParseOptions::default();
        let (mut ast, next) = sabiko_parser::parse_file_with(file, src, options, &mut sink);
        let start = sabiko_parser::prelude::add_core_prelude(&mut ast, next, &mut map, &mut sink);
        let resolve = sabiko_resolve::resolve_program(&mut ast, start, &mut sink);
        let results = crate::typeck(&ast, &resolve, &mut sink);
        let errors: Vec<_> = sink
            .into_vec()
            .into_iter()
            .filter(|d| d.code != sabiko_diagnostics::ErrorCode::DUPLICATE_DEFINITION)
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        (results.items, resolve)
    }

    /// Two blocks of the prelude are compared with each other only where the prelude itself
    /// is checked; a program's blocks always.
    #[test]
    fn overlapping_prelude_blocks_are_the_preludes_own_check() {
        let src = "struct U; trait Tr {} struct S; impl Tr for S {} impl Tr for S {}";
        // With the prelude starting after `U`, and after everything.
        for (start, lazily) in [(1, 0), (5, 1)] {
            let errors = |check_prelude: bool| {
                let mut sink = DiagnosticSink::new();
                let mut ast = sabiko_parser::parse_file(FileId(0), src, &mut sink);
                let resolve = sabiko_resolve::resolve_program(&mut ast, start, &mut sink);
                let before = sink.error_count();
                let _ = if check_prelude {
                    crate::typeck_with_prelude_bodies(&ast, &resolve, &mut sink)
                } else {
                    crate::typeck(&ast, &resolve, &mut sink)
                };
                sink.error_count() - before
            };
            assert_eq!((errors(false), errors(true)), (lazily, 1), "{start}");
        }
    }

    /// `Eq` and `Ord`: every primitive but the floats, and what is made of them.
    #[test]
    fn total_comparisons() {
        let (items, resolve) = with_prelude("");
        let array = |t: Ty| Ty::Array(Box::new(t), 2);
        let tuple = |n| Ty::Tuple(Box::new(vec![Ty::I32; n]));
        let str_ = Ty::Prim(PrimTy::Str);
        let yes = [
            Ty::I32,
            Ty::BOOL,
            Ty::Unit,
            Ty::Never,
            str_.clone(),
            Ty::shared_ref(str_),
            Ty::mut_ref(Ty::I32),
            array(array(Ty::I32)),
            Ty::shared_ref(Ty::Slice(Box::new(Ty::BOOL))),
            tuple(12),
        ];
        let no = [
            Ty::F64,
            array(Ty::F64),
            Ty::shared_ref(Ty::F64),
            Ty::Tuple(Box::new(vec![Ty::I32, Ty::F64])),
            tuple(13),
        ];
        for item in [CoreItem::Eq, CoreItem::Ord] {
            let tr = resolve.core_item(item).unwrap();
            for ty in &yes {
                assert_eq!(items.implements(ty, tr, &[], &[]), Solution::Yes, "{ty:?}");
            }
            for ty in &no {
                assert_eq!(items.implements(ty, tr, &[], &[]), Solution::No, "{ty:?}");
            }
        }
    }

    /// The goals an unproved bound is reported for: those of its one block, or of the
    /// built-in or derived impl; none where nothing could prove it.
    #[test]
    fn nested_goals_come_from_the_one_candidate() {
        let (r, resolve, _) = run(PARTS);
        let items = &r.items;
        let clone = items.lang_item(LangItem::Clone).unwrap();
        let copy = items.lang_item(LangItem::Copy).unwrap();
        let tr = named(&resolve, DefKind::Trait, "Tr");
        let traits = |ty: &Ty| {
            items.nested_goals(ty, clone, &[], &[]).map(|goals| {
                goals
                    .into_iter()
                    .map(|g| (g.ty, g.trait_))
                    .collect::<Vec<_>>()
            })
        };
        let block = generic(&resolve, "W", Ty::I32);
        assert_eq!(traits(&block), Some(vec![(Ty::I32, tr), (Ty::I32, copy)]));
        let derived = generic(&resolve, "D", block.clone());
        assert_eq!(traits(&derived), Some(vec![(block, clone)]));
        assert_eq!(traits(&adt(&resolve, "S")), None);
        let unique = Ty::Ref(Mutability::Mut, Ty::I32.into());
        assert_eq!(traits(&unique), None);
    }
}

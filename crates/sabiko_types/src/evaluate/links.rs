//! What proving bounds says of the references in their types (decision 95): the borrow
//! checker follows the proofs of a call's bounds here, where a type that doubles at every
//! level of a proof is stored once.
//!
//! Each reference of the call's types has its *origin*, a number, and is another term with
//! another one. Selection looks at the types without origins ([`Terms::erased`]); the
//! header of the block it picks is then matched with them, and unifying two types relates
//! the origins they have at the same places.

use sabiko_resolve::DefId;
use sabiko_span::fx::HashSet;

use super::{
    Answer, Bindings, Evaluator, Need, Normal, Source, Term, TermId, Terms, TraitRef, ORIGIN,
};
use crate::collect::ItemTypes;
use crate::traits::{Predicate, DEPTH_LIMIT};
use crate::ty::Ty;

/// The origin of a reference: a number of the caller's, plus one.
pub(super) type Origin = u32;

/// The origin of a reference in a type nobody asks the origins of.
pub(super) const ERASED: Origin = 0;

impl Terms {
    /// The term of `ty`, whose references take their origins from `origins`, outermost
    /// first and left to right; `None` when there are too few.
    fn with_origins(
        &mut self,
        ty: &Ty,
        origins: &mut impl Iterator<Item = usize>,
    ) -> Option<TermId> {
        if let Ty::Ref(m, inner) = ty {
            let origin = Origin::try_from(origins.next()? + 1).expect("too many origins");
            let inner = self.with_origins(inner, origins)?;
            return Some(self.add(Term::Ref(*m, origin, inner)));
        }
        let mut parts = Vec::with_capacity(ty.parts().len());
        for part in ty.parts() {
            parts.push(self.with_origins(part, origins)?);
        }
        let mut parts = parts.into_iter();
        let mut part = || parts.next().expect("as many parts");
        let term = match ty {
            Ty::Array(_, n) => Term::Array(part(), *n),
            Ty::Slice(_) => Term::Slice(part()),
            Ty::Tuple(_) => Term::Tuple(parts.collect()),
            Ty::Adt(def, _) => Term::Adt(*def, parts.collect()),
            Ty::Assoc(p) => Term::Assoc(p.0, parts.collect()),
            _ => Term::Leaf(ty.clone()),
        };
        Some(self.add(term))
    }

    pub(super) fn has_origin(&self, id: TermId) -> bool {
        self.all[id.0 as usize].has & ORIGIN != 0
    }

    /// `id` without origins.
    fn erase(&mut self, id: TermId) -> TermId {
        if !self.has_origin(id) {
            return id;
        }
        if let Some(&erased) = self.erased.get(&id) {
            return erased;
        }
        let term = match self.get(id).clone() {
            Term::Ref(m, _, inner) => Term::Ref(m, ERASED, inner),
            term => term,
        };
        let erased = self.map_parts(term, Self::erase);
        self.erased.insert(id, erased);
        erased
    }

    pub(super) fn erased(&mut self, r: &TraitRef) -> TraitRef {
        TraitRef {
            trait_: r.trait_,
            tys: r.tys.iter().map(|&t| self.erase(t)).collect(),
        }
    }
}

impl Evaluator<'_> {
    /// Follows the proofs of `needs` and returns the pairs of origins they relate.
    fn links(&mut self, needs: Vec<Need>) -> Result<Vec<(usize, usize)>, String> {
        let name = |items: &ItemTypes, tr: DefId| {
            items
                .trait_def(tr)
                .map_or_else(|| "?".to_owned(), |t| t.name.clone())
        };
        let mut links = Vec::new();
        // Blocks asking for several traits of a parameter lead to the same trait reference
        // along a number of paths that doubles at every level.
        let mut followed = HashSet::default();
        let mut pending: Vec<(Need, usize)> = needs.into_iter().map(|n| (n, 0)).collect();
        while let Some((written, depth)) = pending.pop() {
            if depth >= DEPTH_LIMIT {
                return Err(format!(
                    "the proof of a bound of `{}` is deeper than the recursion limit",
                    name(self.items, written.of.trait_)
                ));
            }
            let mut bindings = Bindings::default();
            let mut normal = Normal::default();
            let r = self.normalize_ref(&written.of, depth, &mut bindings, &mut normal);
            let equal = written
                .output
                .is_none_or(|out| self.equates(&r, out, depth, &mut bindings, &mut normal));
            links.append(&mut bindings.links);
            if normal.overflow {
                return Err("an associated type in a bound has no end".to_owned());
            }
            if !equal {
                return Err(format!(
                    "an associated type of `{}` is not what a bound says",
                    name(self.items, r.trait_)
                ));
            }
            pending.extend(normal.proved.into_iter().map(|r| (r.into(), depth)));
            if !followed.insert(r.clone()) || r.tys.iter().any(|&t| self.terms.has_error(t)) {
                continue;
            }
            let known = self.terms.erased(&r);
            let unproved = || {
                Err(format!(
                    "no `impl` block proves a bound of trait `{}` here, or more than one may",
                    name(self.items, r.trait_)
                ))
            };
            if known == r {
                // Types without references relate nothing, nor does what proves them: the
                // bounds of a program's block name no reference (E0107).
                if self.evaluate(&known, depth).answer == Answer::Yes {
                    continue;
                }
                return unproved();
            }
            let Some(winnowed) = self.winnow(&known, depth, false) else {
                return unproved();
            };
            let [(_, only)] = winnowed.left.as_slice() else {
                return unproved();
            };
            let found = match only.source {
                // A where-clause's types carry no region of the call. It comes before any
                // impl: `Self: Copy` proves `G<T>: Copy` in a block of a `G` that derives
                // `Copy`, where `T: Copy` does not hold.
                Source::Bound => continue,
                Source::Builtin => self.builtin_candidate(&r),
                Source::Block(i) => self.nth_block(i, &r),
                Source::Several | Source::Never => None,
            };
            let Some(mut found) = found else {
                return unproved();
            };
            self.read_bindings(&mut found, depth + 1);
            links.append(&mut found.bindings.links);
            pending.extend(found.nested.into_iter().map(|n| (n, depth + 1)));
        }
        let mut links: Vec<(usize, usize)> = links
            .into_iter()
            .map(|(a, b)| (a as usize - 1, b as usize - 1))
            .collect();
        links.sort_unstable();
        links.dedup();
        Ok(links)
    }
}

/// The error for `origins` that do not fit the types.
const MISCOUNTED: &str = "the types of the generic arguments differ from their regions";

impl ItemTypes {
    /// The pairs of references that proving the bounds `preds` gives the same origin, where
    /// their type parameters `generics` stand for the types `args` and the bounds `env`
    /// hold. `origins` numbers every reference of `args`, in the order they are written.
    ///
    /// # Errors
    ///
    /// When the type checker's proof cannot be followed, or `origins` does not number
    /// every reference: never a relation left out.
    pub fn bound_links(
        &self,
        preds: &[Predicate],
        generics: &[DefId],
        args: &[Ty],
        origins: &[usize],
        env: &[Predicate],
    ) -> Result<Vec<(usize, usize)>, String> {
        let mut evaluator = Evaluator::new(self, env, None);
        let terms = &mut evaluator.terms;
        let mut left = origins.iter().copied();
        let args = args.iter().map(|t| terms.with_origins(t, &mut left));
        let args: Vec<TermId> = args.collect::<Option<_>>().ok_or(MISCOUNTED)?;
        if left.next().is_some() {
            return Err(MISCOUNTED.to_owned());
        }
        let mut at = |t: &Ty| {
            terms.intern(t, &mut |_, leaf| {
                let Ty::Param(p) = leaf else { return None };
                Some(args[generics.iter().position(|q| q == p)?])
            })
        };
        let mut needs = Vec::new();
        for pred in preds {
            let tys = std::iter::once(&pred.self_ty).chain(&pred.args);
            needs.push(Need::from(TraitRef {
                trait_: pred.trait_,
                tys: tys.map(&mut at).collect(),
            }));
            for b in &pred.bindings {
                let tys = std::iter::once(&pred.self_ty).chain(&b.args);
                needs.push(Need {
                    of: TraitRef {
                        trait_: b.trait_,
                        tys: tys.map(&mut at).collect(),
                    },
                    output: Some((b.item, at(&b.ty))),
                });
            }
        }
        evaluator.links(needs)
    }

    /// [`ItemTypes::bound_links`] for `ty: tr` alone.
    ///
    /// # Errors
    ///
    /// As [`ItemTypes::bound_links`].
    pub fn type_links(
        &self,
        ty: &Ty,
        tr: DefId,
        origins: &[usize],
        env: &[Predicate],
    ) -> Result<Vec<(usize, usize)>, String> {
        let mut evaluator = Evaluator::new(self, env, None);
        let mut left = origins.iter().copied();
        let ty = evaluator.terms.with_origins(ty, &mut left);
        let ty = ty.filter(|_| left.next().is_none()).ok_or(MISCOUNTED)?;
        evaluator.links(vec![TraitRef {
            trait_: tr,
            tys: [ty].into(),
        }
        .into()])
    }
}

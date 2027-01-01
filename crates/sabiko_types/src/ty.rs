//! The semantic type representation.

use sabiko_resolve::{DefId, PrimTy, ResolveResults};

/// Whether a reference or binding allows mutation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Mutability {
    Not,
    Mut,
}

impl Mutability {
    #[must_use]
    pub fn from_bool(mutable: bool) -> Self {
        if mutable {
            Self::Mut
        } else {
            Self::Not
        }
    }

    #[must_use]
    pub fn is_mut(self) -> bool {
        self == Self::Mut
    }

    /// `"mut "` or `""`, for printing `&mut T` and `let mut x`.
    #[must_use]
    pub fn prefix_str(self) -> &'static str {
        match self {
            Self::Not => "",
            Self::Mut => "mut ",
        }
    }
}

/// An inference variable. The kind (general, integer literal, float literal) lives in the
/// inference table, not here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TyVid(pub u32);

/// A Sabiko type. After type checking no `Infer` variables remain in recorded types.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    Prim(PrimTy),
    /// `()`
    Unit,
    /// `!`: the type of `break`, `continue`, `return` and a `loop` without `break`.
    Never,
    /// A user struct or enum, with its generic arguments (empty for one that is not
    /// generic; one per type parameter otherwise).
    Adt(DefId, Box<[Ty]>),
    Ref(Mutability, Box<Ty>),
    /// `(A,)`, `(A, B)`, ...: never empty, since `()` is [`Ty::Unit`].
    Tuple(Box<Vec<Ty>>),
    /// `[T; N]`, with the length evaluated.
    Array(Box<Ty>, u64),
    /// `[T]`: unsized, only behind a reference.
    Slice(Box<Ty>),
    /// The zero-sized type of a function item; only callable.
    FnDef(DefId),
    /// A generic type parameter (its definition), in the signature and body of the
    /// function that declares it. Monomorphisation substitutes it before code generation
    /// (decision 82), so no later stage than borrow checking sees one.
    Param(DefId),
    /// `<T as Trait<P..>>::Item` (#117): the associated type (its definition in the trait)
    /// and the trait reference it is of, `Self` first, then the trait's arguments. Where a
    /// bound in scope is what proves the reference the type is *rigid*: equal only to
    /// itself, like a type parameter. Any other one stands for the type its `impl` block
    /// gives, and [`crate::ItemTypes::normalize`] replaces it: signatures and bodies hold
    /// rigid ones only, and substituting in them gives types to normalise again.
    Assoc(Box<(DefId, Vec<Ty>)>),
    Infer(TyVid),
    /// Produced after an error was reported; unifies with everything silently.
    Error,
}

impl Ty {
    pub const BOOL: Ty = Ty::Prim(PrimTy::Bool);
    pub const CHAR: Ty = Ty::Prim(PrimTy::Char);
    pub const I32: Ty = Ty::Prim(PrimTy::I32);
    pub const F64: Ty = Ty::Prim(PrimTy::F64);

    /// A struct or enum that is not generic.
    #[must_use]
    pub fn adt(def: DefId) -> Ty {
        Ty::Adt(def, Box::new([]))
    }

    #[must_use]
    pub fn shared_ref(inner: Ty) -> Ty {
        Ty::Ref(Mutability::Not, Box::new(inner))
    }

    #[must_use]
    pub fn mut_ref(inner: Ty) -> Ty {
        Ty::Ref(Mutability::Mut, Box::new(inner))
    }

    #[must_use]
    pub fn is_error(&self) -> bool {
        matches!(self, Ty::Error)
    }

    /// Whether the type is `Error` or contains it (an element, a referent, a generic
    /// argument).
    #[must_use]
    pub fn references_error(&self) -> bool {
        match self {
            Ty::Error => true,
            Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => inner.references_error(),
            Ty::Tuple(elems) => elems.iter().any(Ty::references_error),
            Ty::Adt(_, args) => args.iter().any(Ty::references_error),
            Ty::Assoc(p) => p.1.iter().any(Ty::references_error),
            _ => false,
        }
    }

    #[must_use]
    pub fn is_never(&self) -> bool {
        matches!(self, Ty::Never)
    }

    /// `!`, a reference to an uninhabited type (`&!`, the type of `&loop {}`), or a tuple
    /// with an uninhabited element: no value of it is ever produced, so code generation
    /// gives it no storage.
    #[must_use]
    pub fn is_uninhabited(&self) -> bool {
        match self {
            Ty::Never => true,
            Ty::Ref(_, inner) => inner.is_uninhabited(),
            Ty::Tuple(elems) => elems.iter().any(Ty::is_uninhabited),
            Ty::Array(elem, n) => *n > 0 && elem.is_uninhabited(),
            _ => false,
        }
    }

    #[must_use]
    pub fn is_unit(&self) -> bool {
        matches!(self, Ty::Unit)
    }

    #[must_use]
    pub fn as_prim(&self) -> Option<PrimTy> {
        match self {
            Ty::Prim(p) => Some(*p),
            _ => None,
        }
    }

    #[must_use]
    pub fn is_integer(&self) -> bool {
        self.as_prim().is_some_and(PrimTy::is_integer)
    }

    /// Whether the type is a primitive but `str`: its comparisons with its own type are the
    /// machine's.
    #[must_use]
    pub fn is_scalar(&self) -> bool {
        self.as_prim().is_some_and(|p| p != PrimTy::Str)
    }

    #[must_use]
    pub fn is_bool(&self) -> bool {
        matches!(self, Ty::Prim(PrimTy::Bool))
    }

    /// Whether values of this type are copied rather than moved, ignoring
    /// `#[derive(Copy)]`: primitives, `()`, shared references, function items and tuples
    /// of `Copy` elements are `Copy`; `&mut T` is not, and structs are reported as not
    /// `Copy` here. Use `ItemTypes::is_copy` for the item-aware answer.
    #[must_use]
    pub fn is_copy(&self) -> bool {
        match self {
            Ty::Prim(_) | Ty::Unit | Ty::Never | Ty::FnDef(_) | Ty::Error => true,
            Ty::Ref(m, _) => !m.is_mut(),
            Ty::Tuple(elems) => elems.iter().all(Ty::is_copy),
            Ty::Array(elem, _) => elem.is_copy(),
            // A type parameter has no bounds yet, so nothing makes it `Copy` (rustc).
            Ty::Adt(..) | Ty::Slice(_) | Ty::Infer(_) | Ty::Param(_) | Ty::Assoc(_) => false,
        }
    }

    /// Whether the type mentions the type parameter `param`.
    #[must_use]
    pub fn mentions(&self, param: DefId) -> bool {
        match self {
            Ty::Param(p) => *p == param,
            Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => inner.mentions(param),
            Ty::Tuple(elems) => elems.iter().any(|e| e.mentions(param)),
            Ty::Adt(_, args) => args.iter().any(|a| a.mentions(param)),
            Ty::Assoc(p) => p.1.iter().any(|a| a.mentions(param)),
            _ => false,
        }
    }

    /// Whether the type mentions a type parameter.
    #[must_use]
    pub fn has_param(&self) -> bool {
        match self {
            Ty::Param(_) => true,
            Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => inner.has_param(),
            Ty::Tuple(elems) => elems.iter().any(Ty::has_param),
            Ty::Adt(_, args) => args.iter().any(Ty::has_param),
            Ty::Assoc(p) => p.1.iter().any(Ty::has_param),
            _ => false,
        }
    }

    /// Whether the type holds an associated type of a trait reference, rigid or not
    /// ([`Ty::Assoc`]).
    #[must_use]
    pub fn has_assoc(&self) -> bool {
        matches!(self, Ty::Assoc(_)) || self.parts().iter().any(Ty::has_assoc)
    }

    /// The types directly in this one: a tuple's or an array's elements, a reference's
    /// referent, a struct's or enum's type arguments, an associated type's trait reference.
    #[must_use]
    pub fn parts(&self) -> &[Ty] {
        match self {
            Ty::Tuple(elems) => elems,
            Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => {
                std::slice::from_ref(inner)
            }
            Ty::Adt(_, args) => args,
            Ty::Assoc(p) => &p.1,
            _ => &[],
        }
    }

    /// The type with each of its [`Self::parts`] replaced by what `f` makes of it.
    ///
    /// # Errors
    ///
    /// The first error of `f`.
    pub fn try_map_parts<E>(&self, mut f: impl FnMut(&Ty) -> Result<Ty, E>) -> Result<Ty, E> {
        Ok(match self {
            Ty::Ref(m, inner) => Ty::Ref(*m, Box::new(f(inner)?)),
            Ty::Array(inner, n) => Ty::Array(Box::new(f(inner)?), *n),
            Ty::Slice(inner) => Ty::Slice(Box::new(f(inner)?)),
            Ty::Tuple(elems) => Ty::Tuple(Box::new(elems.iter().map(f).collect::<Result<_, E>>()?)),
            Ty::Adt(def, args) => Ty::Adt(*def, args.iter().map(f).collect::<Result<_, E>>()?),
            Ty::Assoc(p) => {
                let args = p.1.iter().map(f).collect::<Result<_, E>>()?;
                Ty::Assoc(Box::new((p.0, args)))
            }
            _ => self.clone(),
        })
    }

    /// How many constructors the type has.
    #[must_use]
    pub fn nodes(&self) -> usize {
        1 + self.parts().iter().map(Ty::nodes).sum::<usize>()
    }

    /// The type with each parameter `params[i]` replaced by `args[i]`; parameters not in
    /// `params` stay.
    #[must_use]
    pub fn subst(&self, params: &[DefId], args: &[Ty]) -> Ty {
        if params.is_empty() || !self.has_param() {
            return self.clone();
        }
        self.map_params(&mut |p| params.iter().position(|&q| q == p).map(|i| args[i].clone()))
    }

    /// The type with each parameter for which `f` returns `Some` replaced.
    #[must_use]
    pub fn map_params(&self, f: &mut impl FnMut(DefId) -> Option<Ty>) -> Ty {
        match self {
            Ty::Param(p) => f(*p).unwrap_or_else(|| self.clone()),
            Ty::Ref(m, inner) => Ty::Ref(*m, Box::new(inner.map_params(f))),
            Ty::Array(inner, n) => Ty::Array(Box::new(inner.map_params(f)), *n),
            Ty::Slice(inner) => Ty::Slice(Box::new(inner.map_params(f))),
            Ty::Tuple(elems) => {
                Ty::Tuple(Box::new(elems.iter().map(|e| e.map_params(f)).collect()))
            }
            Ty::Adt(def, args) => Ty::Adt(*def, args.iter().map(|a| a.map_params(f)).collect()),
            Ty::Assoc(p) => Ty::Assoc(Box::new((
                p.0,
                p.1.iter().map(|a| a.map_params(f)).collect(),
            ))),
            _ => self.clone(),
        }
    }

    #[must_use]
    pub fn has_infer(&self) -> bool {
        match self {
            Ty::Infer(_) => true,
            Ty::Ref(_, inner) | Ty::Array(inner, _) | Ty::Slice(inner) => inner.has_infer(),
            Ty::Tuple(elems) => elems.iter().any(Ty::has_infer),
            Ty::Adt(_, args) => args.iter().any(Ty::has_infer),
            Ty::Assoc(p) => p.1.iter().any(Ty::has_infer),
            _ => false,
        }
    }

    /// Whether the type contains a reference anywhere (directly, or in a tuple element, an
    /// array element, or a generic argument of a struct or enum: every type parameter
    /// appears in a field, E0340). The arguments of a rigid associated type count: what it
    /// stands for may hold theirs.
    #[must_use]
    pub fn has_ref(&self) -> bool {
        match self {
            Ty::Ref(..) => true,
            Ty::Tuple(elems) => elems.iter().any(Ty::has_ref),
            Ty::Adt(_, args) => args.iter().any(Ty::has_ref),
            Ty::Assoc(p) => p.1.iter().any(Ty::has_ref),
            Ty::Array(elem, _) | Ty::Slice(elem) => elem.has_ref(),
            _ => false,
        }
    }

    /// Whether the type is well-formed only if one lifetime in it, or a type parameter,
    /// outlives another lifetime in it: `&'a X` requires `X: 'a`, so it is when a
    /// reference has a reference or a type parameter inside.
    #[must_use]
    pub fn implies_outlives(&self) -> bool {
        match self {
            Ty::Ref(_, inner) => inner.has_ref() || inner.has_param(),
            // A rigid one: its trait reference holds no reference.
            Ty::Assoc(_) => false,
            _ => self.parts().iter().any(Ty::implies_outlives),
        }
    }

    /// Renders the type with item names taken from `resolve`.
    #[must_use]
    pub fn display(&self, resolve: &ResolveResults) -> String {
        let mut out = String::new();
        self.write(resolve, &mut out, false);
        out
    }

    /// Renders the type as the names of generated code see it: like [`Ty::display`], with
    /// the `core` prelude's items qualified (`core::Option<i32>`), so that a user type of
    /// the same name never gives an instance the same name (decision 90).
    #[must_use]
    pub fn symbol(&self, resolve: &ResolveResults) -> String {
        let mut out = String::new();
        self.write(resolve, &mut out, true);
        out
    }

    fn write(&self, resolve: &ResolveResults, out: &mut String, symbol: bool) {
        let name = |d: DefId| {
            if symbol {
                resolve.symbol_name(d)
            } else {
                resolve.def(d).name.clone()
            }
        };
        match self {
            Ty::Prim(p) => out.push_str(p.name()),
            Ty::Unit => out.push_str("()"),
            Ty::Never => out.push('!'),
            Ty::Param(d) => out.push_str(&resolve.def(*d).name),
            Ty::Adt(d, args) => {
                out.push_str(&name(*d));
                if !args.is_empty() {
                    out.push('<');
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        a.write(resolve, out, symbol);
                    }
                    out.push('>');
                }
            }
            Ty::Assoc(p) => {
                let (item, args) = &**p;
                let info = resolve.def(*item);
                out.push('<');
                args[0].write(resolve, out, symbol);
                out.push_str(" as ");
                out.push_str(&name(info.parent.expect("a trait's item")));
                for (i, a) in args[1..].iter().enumerate() {
                    out.push_str(if i == 0 { "<" } else { ", " });
                    a.write(resolve, out, symbol);
                }
                if args.len() > 1 {
                    out.push('>');
                }
                out.push_str(">::");
                out.push_str(&info.name);
            }
            Ty::Ref(m, inner) => {
                out.push('&');
                out.push_str(m.prefix_str());
                inner.write(resolve, out, symbol);
            }
            Ty::Tuple(elems) => {
                out.push('(');
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    e.write(resolve, out, symbol);
                }
                if elems.len() == 1 {
                    out.push(',');
                }
                out.push(')');
            }
            Ty::Array(elem, n) => {
                out.push('[');
                elem.write(resolve, out, symbol);
                out.push_str("; ");
                out.push_str(&n.to_string());
                out.push(']');
            }
            Ty::Slice(elem) => {
                out.push('[');
                elem.write(resolve, out, symbol);
                out.push(']');
            }
            Ty::FnDef(d) => {
                out.push_str("fn item `");
                out.push_str(&resolve.def(*d).name);
                out.push('`');
            }
            Ty::Infer(_) => out.push('_'),
            Ty::Error => out.push_str("{error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tuple(elems: Vec<Ty>) -> Ty {
        Ty::Tuple(Box::new(elems))
    }

    #[test]
    fn uninhabited_through_references_and_tuples() {
        assert!(Ty::Never.is_uninhabited());
        assert!(Ty::shared_ref(Ty::Never).is_uninhabited());
        assert!(tuple(vec![Ty::BOOL, Ty::Never]).is_uninhabited());
        assert!(tuple(vec![Ty::mut_ref(tuple(vec![Ty::Never]))]).is_uninhabited());
        assert!(!tuple(vec![Ty::BOOL, Ty::Unit]).is_uninhabited());
        assert!(!Ty::shared_ref(Ty::BOOL).is_uninhabited());
        // An array of `!` is uninhabited unless it is empty, as in rustc.
        assert!(Ty::Array(Box::new(Ty::Never), 2).is_uninhabited());
        assert!(Ty::Array(Box::new(Ty::Never), 1).is_uninhabited());
        assert!(!Ty::Array(Box::new(Ty::Never), 0).is_uninhabited());
        assert!(!Ty::Array(Box::new(Ty::BOOL), 2).is_uninhabited());
    }

    /// `Ty::is_copy` is the fallback of `ItemTypes::is_copy_in` for a program without a
    /// `Copy` language item, which the resolver always defines (decision 86), so no program
    /// reaches it: its rules are checked here.
    #[test]
    fn copy_without_items() {
        assert!(Ty::I32.is_copy());
        assert!(Ty::Unit.is_copy());
        assert!(Ty::Never.is_copy());
        assert!(Ty::shared_ref(Ty::Slice(Box::new(Ty::I32))).is_copy());
        assert!(!Ty::mut_ref(Ty::I32).is_copy());
        assert!(tuple(vec![Ty::BOOL, Ty::shared_ref(Ty::I32)]).is_copy());
        assert!(!tuple(vec![Ty::BOOL, Ty::mut_ref(Ty::I32)]).is_copy());
        assert!(Ty::Array(Box::new(Ty::I32), 2).is_copy());
        assert!(!Ty::Array(Box::new(Ty::mut_ref(Ty::I32)), 2).is_copy());
        assert!(!Ty::Slice(Box::new(Ty::I32)).is_copy());
        assert!(!Ty::Adt(DefId(0), Box::new([])).is_copy());
    }

    #[test]
    fn has_ref_through_tuples_arrays_and_slices() {
        assert!(Ty::shared_ref(Ty::BOOL).has_ref());
        assert!(tuple(vec![Ty::BOOL, Ty::mut_ref(Ty::Unit)]).has_ref());
        assert!(Ty::Array(Box::new(Ty::shared_ref(Ty::I32)), 2).has_ref());
        assert!(Ty::Slice(Box::new(tuple(vec![Ty::mut_ref(Ty::I32)]))).has_ref());
        assert!(!Ty::Array(Box::new(Ty::I32), 2).has_ref());
        assert!(!Ty::Slice(Box::new(Ty::BOOL)).has_ref());
    }

    /// An associated type holds what its trait reference's arguments hold, wherever it is.
    #[test]
    fn associated_types_hold_their_arguments() {
        let of = |t: Ty| Ty::Assoc(Box::new((DefId(1), vec![Ty::BOOL, t])));
        let p = DefId(2);
        let nested = Ty::shared_ref(tuple(vec![of(Ty::Param(p))]));
        assert!(nested.has_assoc() && nested.has_param() && nested.mentions(p));
        assert!(!nested.mentions(DefId(3)) && !of(Ty::Param(p)).has_ref());
        assert_eq!(
            nested.subst(&[p], &[Ty::I32]),
            Ty::shared_ref(tuple(vec![of(Ty::I32)]))
        );
        assert!(of(Ty::shared_ref(Ty::I32)).has_ref());
        assert!(of(Ty::Infer(TyVid(0))).has_infer());
        assert!(of(Ty::Error).references_error());
        assert!(!of(Ty::I32).is_copy() && !of(Ty::Never).is_uninhabited());
        for wrapped in [
            Ty::Array(Box::new(of(Ty::I32)), 1),
            Ty::Slice(Box::new(of(Ty::I32))),
            Ty::Adt(DefId(0), vec![of(Ty::I32)].into()),
        ] {
            assert!(wrapped.has_assoc());
        }
        assert!(!tuple(vec![Ty::I32, Ty::Param(p)]).has_assoc());
    }

    #[test]
    fn has_infer_through_references_and_tuples() {
        let v = Ty::Infer(TyVid(0));
        assert!(v.has_infer());
        assert!(Ty::shared_ref(v.clone()).has_infer());
        assert!(tuple(vec![Ty::BOOL, v.clone()]).has_infer());
        assert!(tuple(vec![Ty::mut_ref(v)]).has_infer());
        assert!(!tuple(vec![Ty::BOOL, Ty::shared_ref(Ty::Unit)]).has_infer());
        assert!(!Ty::Error.has_infer());
    }

    #[test]
    fn references_error_at_any_depth() {
        let adt = |args: Vec<Ty>| Ty::Adt(DefId(0), args.into());
        assert!(Ty::Error.references_error());
        assert!(adt(vec![Ty::I32, Ty::Error]).references_error());
        assert!(Ty::shared_ref(Ty::Array(Box::new(Ty::Error), 2)).references_error());
        assert!(Ty::Slice(Box::new(tuple(vec![Ty::BOOL, Ty::Error]))).references_error());
        assert!(adt(vec![adt(vec![Ty::mut_ref(Ty::Error)])]).references_error());
        assert!(!adt(vec![Ty::Array(Box::new(Ty::I32), 2), Ty::Unit]).references_error());
        assert!(!Ty::Infer(TyVid(0)).references_error());
    }
}

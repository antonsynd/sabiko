//! Shims (decision 122): the bodies of trait methods that no source has, because rustc's
//! compiler or a `#[derive]` provides the implementation. [`crate::mono`] asks for one when
//! a call reaches such a method at concrete types, and treats it as any other instance from
//! then on: its own calls are resolved and followed, drop elaboration decides what a panic
//! in it drops, and code generation emits it. A shim exists only where the type checker
//! found the implementation (`ItemTypes::implements`), so none is made for a type that
//! rustc has no implementation for.
//!
//! The one trait so far is `Clone`: a struct, enum, tuple or array is cloned field by
//! field (element by element) in declaration order, each through its own `clone`. A clone
//! made before one that panics is dropped, as in rustc: a struct's, variant's and tuple's
//! last first (they are temporaries of one expression), an array's first to last (the
//! part made so far is dropped as a slice). A `clone` that runs no code of the program
//! ([`Shims::clone_copies`]) is a copy of the value and calls nothing.
//!
//! [`Builder`] holds what every shim needs (temporaries, calls, cleanup scopes), and
//! [`Builder::for_each_variant`] the walk over a type's fields; the comparison traits'
//! shims (#117) belong beside [`Builder::clone_value`].

use std::cell::RefCell;

use sabiko_diagnostics::{Diagnostic, DiagnosticSink, ErrorCode};
use sabiko_resolve::{CoreItem, DefId, LangItem, PrimTy, ResolveResults};
use sabiko_span::fx::HashMap;
use sabiko_span::Span;
use sabiko_types::{AdtDef, ConstValue, Mutability, Ty, TypeckResults};

use crate::{
    AggregateKind, BasicBlock, BasicBlockData, Body, BorrowKind, CleanupData, CleanupScope,
    Constant, Local, LocalDecl, LocalKind, Operand, Place, Rvalue, Statement, StatementKind,
    Terminator, TerminatorKind,
};

/// The most elements an array may have for a shim to clone them one by one: the shim calls
/// each element's `clone` in turn rather than in a loop, so that each clone made is a value
/// drop elaboration tracks.
/// TODO(#288): a loop, which needs a cleanup that drops the first `n` elements.
pub const MAX_ARRAY_ELEMENTS: u64 = 32;

/// A trait method shims implement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShimKind {
    /// `Clone::clone`.
    Clone,
}

/// Decides which calls need a shim, and builds the shims.
#[derive(Debug)]
pub struct Shims<'a> {
    pub(crate) resolve: &'a ResolveResults,
    typeck: &'a TypeckResults,
    /// What [`Shims::clone_copies`] found for each struct and enum: without it, a type
    /// that uses another at two fields would be walked twice for each.
    clone_copies: RefCell<HashMap<Ty, bool>>,
}

impl<'a> Shims<'a> {
    #[must_use]
    pub fn new(resolve: &'a ResolveResults, typeck: &'a TypeckResults) -> Self {
        Self {
            resolve,
            typeck,
            clone_copies: RefCell::default(),
        }
    }

    fn kind(&self, func: DefId) -> Option<ShimKind> {
        self.resolve
            .is_lang_method(func, LangItem::Clone)
            .then_some(ShimKind::Clone)
    }

    /// Whether `func`, which a call names after its trait's `impl` blocks were consulted
    /// (`ItemTypes::resolve_trait_call`), is a method only a shim implements.
    #[must_use]
    pub fn is_shim(&self, func: DefId) -> bool {
        self.kind(func).is_some()
    }

    /// Whether the built-in or derived `clone` of the concrete type `ty` gives a copy of
    /// the value and runs none of the program's code: `ty` is `Copy`, and so is each
    /// `clone` it calls. A hand-written `clone` of a `Copy` type may do anything, so a
    /// tuple, an array, or a derive that clones field by field holding such a type calls
    /// it, as in rustc.
    #[must_use]
    pub fn clone_copies(&self, ty: &Ty) -> bool {
        let items = &self.typeck.items;
        // The same impl the type checker selects; `None` is a hand-written one.
        let built_in = items
            .lang_item(LangItem::Clone)
            .and_then(|clone| items.builtin_goals(ty, clone, &[]));
        let Some(nested) = built_in else {
            return false;
        };
        // What the impl of a type of the language needs is what its `clone` clones; a
        // derive needs its type arguments, and clones the fields.
        let Ty::Adt(def, args) = ty else {
            return nested.iter().all(|goal| self.clone_copies(&goal.ty));
        };
        let adt = items.adt(*def);
        if !items.is_copy(ty) {
            return false;
        }
        if adt.derives.clone_copies() {
            return true;
        }
        if let Some(&known) = self.clone_copies.borrow().get(ty) {
            return known;
        }
        let copies = adt
            .all_field_tys()
            .all(|t| self.clone_copies(&adt.field_ty(t, args)));
        self.clone_copies.borrow_mut().insert(ty.clone(), copies);
        copies
    }

    /// Where the code of the `clone` of `ty` is: a `#[track_caller]` `clone` it calls
    /// reports this place when it panics. A derived one is at the name `Clone` in the
    /// derive, as in rustc, so that of `Option` and `Result` is in the prelude. Tuples and
    /// arrays have no source: rustc reports a place in its `core`, and Sabiko one in its
    /// own, the derive of `Option`. Never the call: one shim serves every call of it, and
    /// the first may be in a function that never runs.
    fn clone_location(&self, ty: &Ty) -> Span {
        let derive = |def| self.typeck.items.adt(def).derives.clone_span();
        let own = match ty {
            Ty::Adt(def, _) => derive(*def),
            _ => None,
        };
        own.or_else(|| self.resolve.core_item(CoreItem::Option).and_then(derive))
            .unwrap_or_else(Span::dummy)
    }

    /// The body of the trait method `func` ([`Shims::is_shim`]) at the concrete generic
    /// arguments `args`, first called at `call`, where an error in it is reported. `None`
    /// when it cannot be built, which is reported.
    pub fn build(
        &self,
        func: DefId,
        args: &[Ty],
        call: Span,
        sink: &mut DiagnosticSink,
    ) -> Option<Body> {
        let kind = self.kind(func)?;
        let span = match kind {
            ShimKind::Clone => self.clone_location(&args[0]),
        };
        let mut b = Builder::new(self, func, args, span, call);
        match kind {
            ShimKind::Clone => b.clone_value(&args[0], call, sink)?,
        }
        Some(b.body)
    }
}

/// A field (element) of the value behind a shim's receiver.
struct Field {
    place: Place,
    ty: Ty,
}

/// A shim under construction.
struct Builder<'a> {
    shims: &'a Shims<'a>,
    body: Body,
    current: BasicBlock,
    /// The innermost open cleanup scope.
    scope: Option<CleanupScope>,
}

impl<'a> Builder<'a> {
    /// The method `func` at `args`, with its parameters and an empty first block, all of it
    /// located at `span`, for the call at `call`.
    fn new(shims: &'a Shims<'a>, func: DefId, args: &[Ty], span: Span, call: Span) -> Self {
        let items = &shims.typeck.items;
        let sig = items.fn_sig(func);
        let mut locals = vec![local_decl(sig.output_with(args), LocalKind::Return, span)];
        for (i, ty) in sig.inputs_with(args).into_iter().enumerate() {
            let name = if i == 0 { "self" } else { "other" };
            locals.push(LocalDecl {
                mutability: Mutability::Not,
                name: Some(name.to_owned()),
                ..local_decl(ty, LocalKind::Arg, span)
            });
        }
        let body = Body {
            def: func,
            name: crate::mono::instance_name(shims.resolve, items, func, args),
            instance: args.to_vec(),
            instantiated_at: Some(call),
            arg_count: locals.len() - 1,
            locals,
            blocks: vec![BasicBlockData::default()],
            cleanups: Vec::new(),
            ascribed: HashMap::default(),
            span,
        };
        Self {
            shims,
            body,
            current: BasicBlock::START,
            scope: None,
        }
    }

    fn temp(&mut self, ty: Ty) -> Local {
        let local = Local(u32::try_from(self.body.locals.len()).expect("fewer than 2^32 locals"));
        self.body
            .locals
            .push(local_decl(ty, LocalKind::Temp, self.body.span));
        local
    }

    /// A new block, protected by the cleanup scopes open now.
    fn new_block(&mut self) -> BasicBlock {
        let bb = BasicBlock(u32::try_from(self.body.blocks.len()).expect("fewer than 2^32 blocks"));
        self.body.blocks.push(BasicBlockData {
            cleanup: self.scope,
            ..BasicBlockData::default()
        });
        bb
    }

    fn block(&mut self) -> &mut BasicBlockData {
        &mut self.body.blocks[self.current.index()]
    }

    fn push(&mut self, kind: StatementKind) {
        let span = self.body.span;
        self.block().statements.push(Statement { kind, span });
    }

    fn assign(&mut self, local: Local, rvalue: Rvalue) {
        self.push(StatementKind::Assign(Place::local(local), rvalue));
    }

    fn terminate(&mut self, kind: TerminatorKind) {
        let span = self.body.span;
        self.block().terminator = Some(Terminator { kind, span });
    }

    /// `into = func::<generic_args>(&places..)`, continuing in a new block.
    fn call_on(&mut self, func: DefId, generic_args: Vec<Ty>, places: &[&Place], into: Local) {
        let args = places
            .iter()
            .map(|&place| {
                let r = self.temp(Ty::shared_ref(place.ty(&self.body)));
                self.assign(r, Rvalue::Ref(BorrowKind::Shared, place.clone()));
                Operand::Copy(Place::local(r))
            })
            .collect();
        let target = self.new_block();
        self.terminate(TerminatorKind::Call {
            func,
            generic_args,
            args,
            destination: Place::local(into),
            target: Some(target),
            fn_span: self.body.span,
        });
        self.current = target;
    }

    /// Opens a cleanup scope for `local` if its type has drop glue: a panic from the
    /// current block on, which must still be empty, drops the value it holds.
    fn protect(&mut self, local: Local) {
        let ty = &self.body.local_decl(local).ty;
        if !self.shims.typeck.items.needs_drop(ty) {
            return;
        }
        debug_assert!(self.block().statements.is_empty());
        let scope = CleanupScope(
            u32::try_from(self.body.cleanups.len()).expect("fewer than 2^32 cleanup scopes"),
        );
        self.body.cleanups.push(CleanupData {
            parent: self.scope,
            local,
            drops: Vec::new(),
        });
        self.scope = Some(scope);
        self.block().cleanup = self.scope;
    }

    /// Closes every cleanup scope: the values they protect are about to be moved, in the
    /// current block, which must still be empty.
    fn unprotect(&mut self) {
        debug_assert!(self.block().statements.is_empty() || self.scope.is_none());
        self.scope = None;
        self.block().cleanup = None;
    }

    /// Reads the value in `local`, for the last time.
    fn take(&self, local: Local) -> Operand {
        let place = Place::local(local);
        if self.shims.typeck.items.is_copy(&place.ty(&self.body)) {
            Operand::Copy(place)
        } else {
            Operand::Move(place)
        }
    }

    /// Calls `f` for the value of the struct, enum or tuple `ty` behind the receiver, with
    /// what builds such a value and its fields: for an enum, once per variant, in a block
    /// that runs when the receiver holds that variant. Every call ends where the shim
    /// returns.
    fn for_each_variant(&mut self, ty: &Ty, mut f: impl FnMut(&mut Self, AggregateKind, &[Field])) {
        let value = Place::local(Local(1)).deref();
        let (kind, only) = match ty {
            Ty::Tuple(elems) => (AggregateKind::Tuple, fields(&value, elems.iter().cloned())),
            Ty::Adt(def, args) => {
                let adt = self.shims.typeck.items.adt(*def);
                if adt.is_enum() {
                    return self.for_each_enum_variant(*def, args, &value, f);
                }
                let tys = adt.all_field_tys().map(|t| adt.field_ty(t, args));
                (
                    AggregateKind::Adt(*def, args.clone().into()),
                    fields(&value, tys),
                )
            }
            other => unreachable!("a shim over the fields of {other:?}"),
        };
        f(self, kind, &only);
        self.terminate(TerminatorKind::Return);
    }

    /// [`Builder::for_each_variant`] for the enum `def` at `args`, in `value`.
    fn for_each_enum_variant(
        &mut self,
        def: DefId,
        args: &[Ty],
        value: &Place,
        mut f: impl FnMut(&mut Self, AggregateKind, &[Field]),
    ) {
        let adt: &AdtDef = self.shims.typeck.items.adt(def);
        let discr = self.temp(Ty::Prim(PrimTy::Isize));
        self.assign(discr, Rvalue::Discriminant(value.clone()));
        let switch = self.current;
        let ret = self.new_block();
        let mut targets = Vec::new();
        for (v, variant) in adt.variants().iter().enumerate() {
            self.current = self.new_block();
            #[allow(clippy::cast_sign_loss)]
            targets.push((variant.discr as u128, self.current));
            let tys = variant.fields.iter().map(|x| adt.field_ty(&x.ty, args));
            f(
                self,
                AggregateKind::Variant(def, v, Box::<[Ty]>::from(args).into()),
                &fields(&value.clone().downcast(v), tys),
            );
            self.terminate(TerminatorKind::Goto { target: ret });
        }
        let otherwise = self.new_block();
        self.current = otherwise;
        self.terminate(TerminatorKind::Unreachable);
        self.current = switch;
        self.terminate(TerminatorKind::SwitchInt {
            discr: Operand::Copy(Place::local(discr)),
            targets,
            otherwise,
        });
        self.current = ret;
        self.terminate(TerminatorKind::Return);
    }

    // ----- Clone -----

    /// The body of `<ty as Clone>::clone`.
    fn clone_value(&mut self, ty: &Ty, call: Span, sink: &mut DiagnosticSink) -> Option<()> {
        if let Ty::Array(elem, n) = ty {
            return self.clone_array(elem, *n, call, sink);
        }
        self.for_each_variant(ty, |b, kind, fields| {
            let clones: Vec<Operand> = fields
                .iter()
                .enumerate()
                .map(|(i, field)| {
                    if b.shims.clone_copies(&field.ty) {
                        return Operand::Copy(field.place.clone());
                    }
                    let clone = b.temp(field.ty.clone());
                    b.clone_into(field, clone);
                    // Nothing after the last clone panics.
                    if i + 1 < fields.len() {
                        b.protect(clone);
                    }
                    b.take(clone)
                })
                .collect();
            b.unprotect();
            b.assign(Local::RETURN, Rvalue::Aggregate(kind, clones));
        });
        Some(())
    }

    /// `into = field.clone()`.
    fn clone_into(&mut self, field: &Field, into: Local) {
        let func = self.body.def;
        self.call_on(func, vec![field.ty.clone()], &[&field.place], into);
    }

    /// The body of `<[elem; n] as Clone>::clone`. The clones' cleanup scopes are all open
    /// from the start, the first element's innermost, so a panic drops the clones made so
    /// far in the elements' order; a drop flag tells which were made.
    fn clone_array(
        &mut self,
        elem: &Ty,
        n: u64,
        call: Span,
        sink: &mut DiagnosticSink,
    ) -> Option<()> {
        if n > MAX_ARRAY_ELEMENTS {
            sink.emit(
                Diagnostic::error(
                    ErrorCode::UNSUPPORTED_CODEGEN,
                    format!(
                        "not yet supported: the `clone` of an array of {n} elements of type `{}`, \
                         each to be cloned",
                        elem.display(self.shims.resolve)
                    ),
                )
                .with_label(call, "cloned here")
                .with_note(format!(
                    "arrays of more than {MAX_ARRAY_ELEMENTS} elements can be cloned only when \
                     that copies them; see docs/PLAN.md"
                )),
            );
            return None;
        }
        let clones: Vec<Local> = (0..n).map(|_| self.temp(elem.clone())).collect();
        for &clone in clones.iter().rev() {
            self.protect(clone);
        }
        for &clone in &clones {
            self.push(StatementKind::StorageLive(clone));
        }
        for (i, &clone) in (0..n).zip(&clones) {
            let index = self.temp(Ty::Prim(PrimTy::Usize));
            let at = Constant {
                ty: Ty::Prim(PrimTy::Usize),
                value: ConstValue::Uint(i.into()),
                span: self.body.span,
            };
            self.assign(index, Rvalue::Use(Operand::Constant(at)));
            let field = Field {
                place: Place::local(Local(1)).deref().index(index),
                ty: elem.clone(),
            };
            self.clone_into(&field, clone);
        }
        self.unprotect();
        let elems = clones.iter().map(|&c| self.take(c)).collect();
        self.assign(
            Local::RETURN,
            Rvalue::Aggregate(AggregateKind::Array(elem.clone()), elems),
        );
        self.terminate(TerminatorKind::Return);
        Some(())
    }
}

/// A compiler-made local.
pub(crate) fn local_decl(ty: Ty, kind: LocalKind, span: Span) -> LocalDecl {
    LocalDecl {
        ty,
        mutability: Mutability::Mut,
        kind,
        name: None,
        span,
        source: None,
        match_span: None,
    }
}

/// The fields of `value` with the types `tys`, in order.
fn fields(value: &Place, tys: impl Iterator<Item = Ty>) -> Vec<Field> {
    tys.enumerate()
        .map(|(i, ty)| Field {
            place: value.clone().field(i, ty.clone()),
            ty,
        })
        .collect()
}

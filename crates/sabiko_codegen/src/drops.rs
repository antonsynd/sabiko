//! Drop glue (decision 55): one static method per type with drop glue, `'<Drop>T'(T&)` in
//! the module class, which drops a value in place. A struct whose only glue is its own
//! `drop` (no field needs dropping) gets none: dropping it calls that `drop` directly.
//!
//! The glue of a struct with its own `impl Drop` first calls that `drop` (the method
//! `'Drop.drop'` of the struct, a `&mut self` method like any other), with the fields
//! intact, then drops the fields with drop glue in declaration order; a struct without
//! one, or a tuple, only drops its fields (elements) in order. Each step but the last is
//! a protected region whose `fault` handler drops the fields after it, so a panic in one
//! step (a `drop` that panics) still drops the rest, as rustc's drop glue does. Like every
//! cleanup handler, it first calls `Sabiko.Runtime.Panic::BeginCleanup`: a panic while a
//! handler runs aborts the process (see `Panic.Filter`).

use std::fmt::Write as _;

use sabiko_span::Span;
use sabiko_types::Ty;

use crate::{types, Cx, RUNTIME_ASSEMBLY};

/// The name the `drop` method of an `impl Drop` gets in its struct: not `drop`, so that it
/// never collides with an inherent method of that name, and not callable from C# by name.
pub(crate) const DROP_METHOD: &str = "Drop.drop";

/// A drop glue method to emit.
#[derive(Clone)]
pub(crate) struct Glue {
    ty: Ty,
    /// Whether it drops the elements of an array from the last to the first.
    reversed: bool,
    /// The method's name.
    name: String,
    /// The [`Cx::site`] of the type's first drop.
    site: Option<Span>,
}

impl Cx<'_> {
    /// The `call` instruction that drops a value of type `ty` (which must have drop glue)
    /// in place, given its address: its own `drop` when nothing else needs dropping, else
    /// its glue, registered for [`Cx::drop_glues`].
    pub(crate) fn drop_glue_call(&mut self, ty: &Ty, span: Span) -> String {
        if let Ty::Adt(def, args) = ty {
            let items = &self.typeck.items;
            let adt = items.adt(*def);
            if items.drop_impl(*def).is_some()
                && !adt
                    .all_field_tys()
                    .any(|t| items.needs_drop(&adt.field_ty(t, args)))
            {
                return self.own_drop_call(ty, span);
            }
        }
        self.glue_call(ty, false, span)
    }

    /// As [`Self::drop_glue_call`] for an array type, dropping its elements from the last
    /// to the first: the order rustc drops the elements of an `x @ ..` in, when the pattern
    /// may have moved them out of their array and did not (#45).
    pub(crate) fn reversed_drop_glue_call(&mut self, ty: &Ty, span: Span) -> String {
        self.glue_call(ty, true, span)
    }

    /// The `call` of the glue method itself, which it registers.
    fn glue_call(&mut self, ty: &Ty, reversed: bool, span: Span) -> String {
        let prefix = if reversed { "<DropBack>" } else { "<Drop>" };
        let name = format!("{prefix}{}", ty.symbol(self.resolve));
        if !self
            .drop_glues
            .iter()
            .any(|glue| glue.ty == *ty && glue.reversed == reversed)
        {
            let site = self.site_of_use(span);
            self.drop_glues.push(Glue {
                ty: ty.clone(),
                reversed,
                name: name.clone(),
                site,
            });
        }
        let cil = types::cil_type(self, ty, span);
        format!(
            "call void {}::{}({cil}&)",
            types::quote(&self.class_name),
            types::quote(&name)
        )
    }

    /// Emits the glue of every type registered so far, and of the types their glue
    /// registers in turn. Glue has no source of its own: what it cannot lower is an error
    /// at the site of the type's first drop.
    pub(crate) fn drop_glues(&mut self, out: &mut String) {
        while self.drop_glues_done < self.drop_glues.len() {
            let glue = self.drop_glues[self.drop_glues_done].clone();
            self.drop_glues_done += 1;
            self.at_site(glue.site, |cx| cx.drop_glue(&glue, out));
        }
    }

    fn drop_glue(&mut self, glue: &Glue, out: &mut String) {
        let Glue { ty, name, .. } = glue;
        let span = Span::dummy();
        let cil = types::cil_type(self, ty, span);
        if let Ty::Array(elem, n) = ty {
            self.array_glue(elem, *n, glue, &cil, out);
            return;
        }
        // The own `drop`, then each field with drop glue, as instruction sequences.
        let mut steps: Vec<Vec<String>> = Vec::new();
        if let Ty::Adt(def, _) = ty {
            if self.typeck.items.drop_impl(*def).is_some() {
                steps.push(vec!["ldarg.0".to_owned(), self.own_drop_call(ty, span)]);
            }
        }
        let own = steps.len();
        if let Some(adt) = self.typeck.items.as_enum(ty).cloned() {
            // An enum: each variant's fields, by a helper that does nothing unless its
            // variant is the one held; only one of them drops anything.
            let Ty::Adt(def, args) = ty else {
                unreachable!()
            };
            let mut helpers = Vec::new();
            for (v, variant) in adt.variants().iter().enumerate() {
                if !variant
                    .fields
                    .iter()
                    .any(|f| self.typeck.items.needs_drop(&adt.field_ty(&f.ty, args)))
                {
                    continue;
                }
                let helper = format!("{name}.{}", variant.name);
                steps.push(vec![
                    "ldarg.0".to_owned(),
                    format!(
                        "call void {}::{}({cil}&)",
                        types::quote(&self.class_name),
                        types::quote(&helper)
                    ),
                ]);
                helpers.push((v, helper));
            }
            self.glue_method(name, &cil, &[], &steps, own, out);
            for (v, helper) in helpers {
                self.variant_glue(*def, args, v, &helper, &cil, out);
            }
            return;
        }
        let field_tys: Vec<Ty> = match ty {
            Ty::Adt(..) => self.typeck.items.field_tys(ty, None),
            Ty::Tuple(elems) => elems.to_vec(),
            _ => Vec::new(),
        };
        for (index, field_ty) in field_tys.iter().enumerate() {
            if !self.typeck.items.needs_drop(field_ty) {
                continue;
            }
            let mut step = vec!["ldarg.0".to_owned()];
            let (hops, field) = self.field_path(ty, index, field_ty, span);
            for hop in hops {
                step.push(format!("ldflda {hop}"));
            }
            step.push(format!("ldflda {field}"));
            step.push(self.drop_glue_call(field_ty, span));
            steps.push(step);
        }
        self.glue_method(name, &cil, &[], &steps, own, out);
    }

    /// The glue of an array `[T; N]` (`N > 0`, `T` with drop glue): its elements, first to
    /// last (last to first in the reversed glue), through a span over them. Each element's
    /// drop is protected by a `fault` handler that drops the elements after it, as rustc's
    /// array glue does when one element's `drop` panics.
    fn array_glue(&mut self, elem: &Ty, n: u64, glue: &Glue, cil: &str, out: &mut String) {
        let span = Span::dummy();
        let Some(n) = self.array_len(n, span) else {
            return;
        };
        let elem_cil = types::stored_type(self, elem, span);
        let span_ty = types::span_type(self, elem, true, span);
        let create = types::span_over(self, elem, true, span);
        let class = types::span_class(self, elem, true, span);
        let array_name = cil.trim_start_matches("valuetype ");
        let drop_elem = self.drop_glue_call(elem, span);
        // The element dropped at step `i` (local 1) or `j` (local 2).
        let (stack, index) = if glue.reversed {
            let last = n - 1;
            (
                3,
                [1, 2].map(|step| format!("ldc.i4 {last}\n      ldloc.{step}\n      sub")),
            )
        } else {
            (2, [1, 2].map(|step| format!("ldloc.{step}")))
        };
        let [at_i, at_j] = index;
        let _ = writeln!(
            out,
            "  .method public hidebysig static void {}({cil}& 'self') cil managed
  {{
    .maxstack {stack}
    .locals init ([0] {span_ty} 'elements', [1] int32 'i', [2] int32 'j')
    ldarg.0
    ldflda {elem_cil} {array_name}::{field}
    ldc.i4 {n}
    {create}
    stloc.0
    ldc.i4.0
    stloc.1
    br COND
  LOOP:
    .try
    {{
      ldloca.s 0
      {at_i}
      call instance !0& valuetype {class}::get_Item(int32)
      {drop_elem}
      leave NEXT
    }}
    fault
    {{
      call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Panic::BeginCleanup()
      ldloc.1
      ldc.i4.1
      add
      stloc.2
      br REST_COND
    REST:
      ldloca.s 0
      {at_j}
      call instance !0& valuetype {class}::get_Item(int32)
      {drop_elem}
      ldloc.2
      ldc.i4.1
      add
      stloc.2
    REST_COND:
      ldloc.2
      ldc.i4 {n}
      blt REST
      endfault
    }}
  NEXT:
    ldloc.1
    ldc.i4.1
    add
    stloc.1
  COND:
    ldloc.1
    ldc.i4 {n}
    blt LOOP
    ret
  }}
",
            types::quote(&glue.name),
            field = types::ARRAY_ELEMENT_FIELD,
        );
    }

    /// The drop of the fields of variant `variant` of the enum `def` held at the address
    /// in argument 0, if the enum holds that variant.
    fn variant_glue(
        &mut self,
        def: sabiko_resolve::DefId,
        args: &[Ty],
        variant: usize,
        name: &str,
        cil: &str,
        out: &mut String,
    ) {
        let span = Span::dummy();
        let adt = self.typeck.items.adt(def).clone();
        let v = adt.variant(variant).clone();
        let payload = self.payload_field_ref(def, args, variant, span);
        let mut steps = Vec::new();
        for (index, field) in v.fields.iter().enumerate() {
            let field_ty = adt.field_ty(&field.ty, args);
            if !self.typeck.items.needs_drop(&field_ty) {
                continue;
            }
            let field_ref = self.variant_field_ref(def, args, variant, index, &field_ty, span);
            steps.push(vec![
                "ldarg.0".to_owned(),
                format!("ldflda {payload}"),
                format!("ldflda {field_ref}"),
                self.drop_glue_call(&field_ty, span),
            ]);
        }
        let tag = self.tag_field_ref(def, args, span);
        let tag_ty = self.tag_type(def);
        let load_discr = match tag_ty {
            sabiko_resolve::PrimTy::I32 => format!("ldc.i4 {}", v.discr),
            _ => format!("ldc.i8 {}", v.discr),
        };
        let prologue = [
            "ldarg.0".to_owned(),
            format!("ldfld {tag}"),
            load_discr,
            "beq ACTIVE".to_owned(),
            "ret".to_owned(),
            "ACTIVE:".to_owned(),
        ];
        self.glue_method(name, cil, &prologue, &steps, 0, out);
    }

    /// A glue method: `prologue`, then `steps`, each but the last (and the first `own`,
    /// whose handler runs every step after `own`) protected by a `fault` handler that runs
    /// the steps after it.
    #[allow(clippy::unused_self)]
    fn glue_method(
        &self,
        name: &str,
        cil: &str,
        prologue: &[String],
        steps: &[Vec<String>],
        own: usize,
        out: &mut String,
    ) {
        let _ = writeln!(
            out,
            "  .method public hidebysig static void {}({cil}& 'self') cil managed\n  {{\n    .maxstack 2",
            types::quote(name)
        );
        for line in prologue {
            if line.ends_with(':') {
                let _ = writeln!(out, "  {line}");
            } else {
                let _ = writeln!(out, "    {line}");
            }
        }
        for (k, step) in steps.iter().enumerate() {
            // The fields after this step: all of them after the own `drop`.
            let rest = &steps[(k + 1).max(own)..];
            if rest.is_empty() {
                for line in step {
                    let _ = writeln!(out, "    {line}");
                }
                continue;
            }
            out.push_str("    .try\n    {\n");
            for line in step {
                let _ = writeln!(out, "      {line}");
            }
            let _ = writeln!(out, "      leave STEP{k}\n    }}\n    fault\n    {{");
            let _ = writeln!(
                out,
                "      call void [{RUNTIME_ASSEMBLY}]Sabiko.Runtime.Panic::BeginCleanup()"
            );
            for later in rest {
                for line in later {
                    let _ = writeln!(out, "      {line}");
                }
            }
            let _ = writeln!(out, "      endfault\n    }}\n  STEP{k}:");
        }
        out.push_str("    ret\n  }\n\n");
    }

    /// The `call` instruction of the `drop` of the `impl Drop` of the struct or enum `ty`
    /// (of the instance's, for a generic one: monomorphisation made it).
    fn own_drop_call(&mut self, ty: &Ty, span: Span) -> String {
        let Ty::Adt(def, args) = ty else {
            unreachable!("only structs and enums implement `Drop`")
        };
        let class = self.adt_class(*def, args, span);
        let cil = types::cil_type(self, ty, span);
        format!("call void {class}::{}({cil}&)", types::quote(DROP_METHOD))
    }

    /// The field reference of field (element) `index` of a value of type `base_ty`, after
    /// the `Rest` fields a tuple element past the seventh goes through first.
    pub(crate) fn field_path(
        &mut self,
        base_ty: &Ty,
        index: usize,
        field_ty: &Ty,
        span: Span,
    ) -> (Vec<String>, String) {
        match base_ty {
            Ty::Tuple(_) => self.tuple_field_ref(base_ty, index, span),
            _ => (
                Vec::new(),
                self.struct_field_ref(base_ty, index, field_ty, span),
            ),
        }
    }

    /// The struct a field projection applies to, and the field's name and CIL type.
    pub(crate) fn struct_field_ref(
        &mut self,
        base_ty: &Ty,
        index: usize,
        field_ty: &Ty,
        span: Span,
    ) -> String {
        let Ty::Adt(def, args) = base_ty else {
            panic!("field projection on non-struct {base_ty:?}");
        };
        let struct_name = self.adt_class(*def, args, span);
        let field_name = types::quote(&self.typeck.items.adt(*def).fields[index].name);
        // A reference field is stored in its wrapper, as a tuple element is (decision 64).
        let cil = types::stored_type(self, field_ty, span);
        format!("{cil} {struct_name}::{field_name}")
    }

    /// The field reference of element `index` of a tuple of type `base_ty`, after the
    /// `Rest` fields to go through first (a `System.ValueTuple` holds seven elements; `t.7`
    /// is `t.Rest.Item1`, `t.15` is `t.Rest.Rest.Item2`). The fields of a generic
    /// instantiation are referenced by their declared type, the type parameter (`!0`).
    pub(crate) fn tuple_field_ref(
        &mut self,
        base_ty: &Ty,
        index: usize,
        span: Span,
    ) -> (Vec<String>, String) {
        let Ty::Tuple(elems) = base_ty else {
            panic!("element projection on non-tuple {base_ty:?}");
        };
        if types::is_byref_tuple(base_ty) {
            let class = types::quote(&self.byref_tuple(base_ty, span));
            let cil = types::stored_type(self, &elems[index], span);
            return (Vec::new(), format!("{cil} {class}::'Item{}'", index + 1));
        }
        let mut rest = Vec::new();
        let mut elems: &[Ty] = elems;
        let mut index = index;
        while index >= types::VALUE_TUPLE_DIRECT {
            let class = types::value_tuple_type(self, elems, span);
            rest.push(format!("!{} {class}::Rest", types::VALUE_TUPLE_DIRECT));
            elems = &elems[types::VALUE_TUPLE_DIRECT..];
            index -= types::VALUE_TUPLE_DIRECT;
        }
        let class = types::value_tuple_type(self, elems, span);
        (rest, format!("!{index} {class}::Item{}", index + 1))
    }
}

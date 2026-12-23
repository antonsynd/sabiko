//! Enum layout (decision 15): an enum is a `sequential` value type with a tag field holding
//! the variant's discriminant, `int32` unless a discriminant needs `int64`, followed by one
//! field per variant with fields, named after the variant, of a nested `sequential` value
//! type `<Variant>Payload` holding its fields (a struct variant's by name, a tuple
//! variant's as `Item1`, `Item2`, ... as in a `System.ValueTuple`). Payloads do not overlap
//! yet. So C# reads a `Shape::Rect { W, H }` as `s.Tag` and `s.Rect.W`, and builds one with
//! `new Shape { Tag = 1, Rect = new Shape.RectPayload { W = 3, H = 4 } }`
//! (`tests/interop/enum_layout`).

use std::fmt::Write as _;

use sabiko_resolve::{DefId, PrimTy};
use sabiko_span::Span;
use sabiko_types::{AdtDef, Ty, VariantKind};

use crate::{types, Cx};

impl Cx<'_> {
    /// The integer type of an enum's tag: `int32`, or `int64` when a discriminant does not
    /// fit in 32 bits.
    pub(crate) fn tag_type(&self, def: DefId) -> PrimTy {
        let adt = self.typeck.items.adt(def);
        if adt
            .variants()
            .iter()
            .all(|v| i32::try_from(v.discr).is_ok())
        {
            PrimTy::I32
        } else {
            PrimTy::I64
        }
    }

    /// The field reference of an enum's tag.
    pub(crate) fn tag_field_ref(&mut self, def: DefId, args: &[Ty], span: Span) -> String {
        let tag = types::prim_type(self.tag_type(def)).expect("an integer type");
        let class = self.adt_class(def, args, span);
        let adt = self.typeck.items.adt(def);
        format!("{tag} {class}::{}", types::quote(tag_name(adt)))
    }

    /// The field reference of variant `variant`'s payload in its enum.
    pub(crate) fn payload_field_ref(
        &mut self,
        def: DefId,
        args: &[Ty],
        variant: usize,
        span: Span,
    ) -> String {
        let payload = self.payload_class(def, args, variant, span);
        let class = self.adt_class(def, args, span);
        let adt = self.typeck.items.adt(def);
        let v = adt.variant(variant);
        format!("valuetype {payload} {class}::{}", types::quote(&v.name))
    }

    /// The field reference of field `index` of variant `variant`'s payload.
    pub(crate) fn variant_field_ref(
        &mut self,
        def: DefId,
        args: &[Ty],
        variant: usize,
        index: usize,
        field_ty: &Ty,
        span: Span,
    ) -> String {
        let adt = self.typeck.items.adt(def).clone();
        // A reference field is stored in its wrapper, as a tuple element is (decision 64).
        let cil = types::stored_type(self, field_ty, span);
        format!(
            "{cil} {}::{}",
            self.payload_class(def, args, variant, span),
            types::quote(&payload_field_name(&adt, variant, index))
        )
    }

    /// The value type of an enum, its payloads nested in it, and the functions of its
    /// `impl` blocks.
    pub(crate) fn enum_type(
        &mut self,
        def: DefId,
        args: &[Ty],
        bodies: &[sabiko_mir::Body],
        out: &mut String,
    ) {
        let adt = self.typeck.items.adt(def).clone();
        let class = self.adt_class_name(def, args);
        let _ = writeln!(
            out,
            ".class public sequential ansi sealed beforefieldinit {class} extends [System.Runtime]System.ValueType\n{{",
        );
        // An instance holding a reference is a `ref struct`, its payloads too.
        let byref_like = Ty::Adt(def, args.into()).has_ref();
        if byref_like {
            let _ = writeln!(out, "  {}", types::IS_BYREF_LIKE_ATTR);
        }
        for (index, v) in adt.variants().iter().enumerate() {
            if v.fields.is_empty() {
                continue;
            }
            let _ = writeln!(
                out,
                "  .class nested public sequential ansi sealed beforefieldinit {} extends [System.Runtime]System.ValueType\n  {{",
                types::quote(&self.payload_type_name(def, index))
            );
            let payload_refs = v.fields.iter().any(|f| adt.field_ty(&f.ty, args).has_ref());
            if payload_refs {
                let _ = writeln!(out, "    {}", types::IS_BYREF_LIKE_ATTR);
            }
            for (i, f) in v.fields.iter().enumerate() {
                let field_ty = adt.field_ty(&f.ty, args);
                let ty = types::stored_type(self, &field_ty, f.span);
                let _ = writeln!(
                    out,
                    "    .field public {ty} {}",
                    types::quote(&payload_field_name(&adt, index, i))
                );
            }
            out.push_str("  }\n");
        }
        let tag = types::prim_type(self.tag_type(def)).expect("an integer type");
        let _ = writeln!(
            out,
            "  .field public {tag} {}",
            types::quote(tag_name(&adt))
        );
        for (index, v) in adt.variants().iter().enumerate() {
            if v.fields.is_empty() {
                continue;
            }
            let payload = self.payload_class_in(&class, def, index);
            let _ = writeln!(
                out,
                "  .field public valuetype {payload} {}",
                types::quote(&v.name)
            );
        }
        self.instance_methods(def, args, bodies, out);
        out.push_str("}\n\n");
    }

    /// The name of the nested value type of variant `variant`'s payload: the variant's
    /// name followed by `Payload`, with `_` appended while that names another member of
    /// the enum (the payload field of a variant with fields, which has the variant's name,
    /// the tag field, or a function of its `impl` blocks). The payload field has the
    /// variant's name, so its type cannot: C# reports a nested type and a field of one name
    /// as ambiguous (CS0229) and could use neither.
    pub(crate) fn payload_type_name(&self, def: DefId, variant: usize) -> String {
        let adt = self.typeck.items.adt(def);
        let mut name = format!("{}Payload", adt.variant(variant).name);
        while name == tag_name(adt)
            || adt
                .variants()
                .iter()
                .any(|v| !v.fields.is_empty() && v.name == name)
            || self.resolve.assoc_fn(def, &name).is_some()
        {
            name.push('_');
        }
        name
    }

    /// The nested value type of a variant's payload: `'E'/'VPayload'`.
    fn payload_class(&mut self, def: DefId, args: &[Ty], variant: usize, span: Span) -> String {
        let class = self.adt_class(def, args, span);
        self.payload_class_in(&class, def, variant)
    }

    /// [`Cx::payload_class`] given the enum's class.
    fn payload_class_in(&self, class: &str, def: DefId, variant: usize) -> String {
        format!(
            "{class}/{}",
            types::quote(&self.payload_type_name(def, variant))
        )
    }
}

/// The tag field's name: `Tag`, or `Tag_` when a variant is called `Tag`.
fn tag_name(adt: &AdtDef) -> &'static str {
    if adt.variants().iter().any(|v| v.name == "Tag") {
        "Tag_"
    } else {
        "Tag"
    }
}

/// A payload field's name: a struct variant's own, `Item1`, `Item2`, ... for a tuple
/// variant.
fn payload_field_name(adt: &AdtDef, variant: usize, index: usize) -> String {
    let v = adt.variant(variant);
    match v.kind {
        VariantKind::Tuple => format!("Item{}", index + 1),
        VariantKind::Named | VariantKind::Unit => v.fields[index].name.clone(),
    }
}

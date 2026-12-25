//! Renders an AST back to Sabiko source in a canonical layout.
//!
//! Round-trip property: for any tree `t`, `parse(pretty(t))` is structurally equal to
//! `t` (ignoring spans and ids), and `pretty` is a fixpoint of `parse`. Parentheses are
//! inserted wherever precedence requires them, so the printer never depends on the
//! `Paren` nodes being present.

use std::fmt::Write as _;

use crate::dump::{lit_str, path_str, path_text};
#[allow(clippy::wildcard_imports)]
use crate::*;

#[must_use]
pub fn pretty(file: &SourceFile) -> String {
    let mut p = Printer {
        out: String::new(),
        indent: 0,
    };
    for doc in &file.docs {
        let _ = writeln!(p.out, "//!{doc}");
    }
    for (i, item) in file.items.iter().enumerate() {
        if i > 0 || !file.docs.is_empty() {
            p.out.push('\n');
        }
        p.item(item);
    }
    p.out
}

#[must_use]
pub fn pretty_expr(expr: &Expr) -> String {
    let mut p = Printer {
        out: String::new(),
        indent: 0,
    };
    p.expr(expr, 0);
    p.out
}

/// `<T, U>`, or nothing for no parameters.
fn generic_params(params: &[GenericParam]) -> String {
    if params.is_empty() {
        return String::new();
    }
    let names: Vec<String> = params
        .iter()
        .map(|g| {
            let mut out = g.name.name.clone();
            if !g.bounds.is_empty() {
                out = format!("{out}: {}", bounds_str(&g.bounds));
            }
            if let Some(default) = &g.default {
                out = format!("{out} = {}", type_str(default));
            }
            out
        })
        .collect();
    format!("<{}>", names.join(", "))
}

/// `A + B<T>`: the traits of a bound.
fn bounds_str(bounds: &[TraitRef]) -> String {
    let paths: Vec<String> = bounds.iter().map(|b| path_text(&b.path, "")).collect();
    paths.join(" + ")
}

/// ` where T: A, U: B`, or nothing.
fn where_str(preds: &[WherePredicate]) -> String {
    if preds.is_empty() {
        return String::new();
    }
    let preds: Vec<String> = preds
        .iter()
        .map(|p| format!("{}: {}", type_str(&p.ty), bounds_str(&p.bounds)))
        .collect();
    format!(" where {}", preds.join(", "))
}

/// A type as source text.
#[must_use]
pub fn type_str(ty: &Type) -> String {
    let mut p = Printer {
        out: String::new(),
        indent: 0,
    };
    p.ty(ty);
    p.out
}

struct Printer {
    out: String,
    indent: usize,
}

impl Printer {
    fn newline(&mut self) {
        self.out.push('\n');
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
    }

    fn meta(&mut self, attrs: &[Attribute], docs: &[String]) {
        for d in docs {
            let _ = write!(self.out, "///{d}");
            self.newline();
        }
        for a in attrs {
            // `#[derive(Copy)]` but `#[doc = "x"]`: a space keeps `=` args off the path.
            let sep = if a.args.starts_with(['(', '[', '{']) || a.args.is_empty() {
                ""
            } else {
                " "
            };
            let _ = write!(self.out, "#[{}{sep}{}]", path_str(&a.path), a.args);
            self.newline();
        }
    }

    fn vis(&mut self, vis: Visibility) {
        if vis == Visibility::Public {
            self.out.push_str("pub ");
        }
    }

    #[allow(clippy::too_many_lines)]
    fn item(&mut self, item: &Item) {
        self.meta(&item.attrs, &item.docs);
        self.vis(item.vis);
        match &item.kind {
            ItemKind::Fn(f) => {
                let _ = write!(
                    self.out,
                    "fn {}{}(",
                    f.name.name,
                    generic_params(&f.generics)
                );
                if let Some(sp) = &f.self_param {
                    self.out.push_str(sp.kind.as_str());
                }
                for (i, p) in f.params.iter().enumerate() {
                    if i > 0 || f.self_param.is_some() {
                        self.out.push_str(", ");
                    }
                    self.pat(&p.pat);
                    self.out.push_str(": ");
                    self.ty(&p.ty);
                }
                self.out.push(')');
                if let Some(ret) = &f.ret {
                    self.out.push_str(" -> ");
                    self.ty(ret);
                }
                self.out.push_str(&where_str(&f.where_clause));
                if let Some(body) = &f.body {
                    self.out.push(' ');
                    self.block(body);
                } else {
                    self.out.push(';');
                }
                self.out.push('\n');
            }
            ItemKind::Struct(s) => {
                let _ = write!(
                    self.out,
                    "struct {}{}",
                    s.name.name,
                    generic_params(&s.generics)
                );
                match &s.kind {
                    StructKind::Unit => self.out.push_str(";\n"),
                    StructKind::Named(fields) => {
                        self.out.push_str(" {");
                        self.indent += 1;
                        for f in fields {
                            self.newline();
                            self.meta(&[], &f.docs);
                            self.vis(f.vis);
                            let _ = write!(self.out, "{}: ", f.name.name);
                            self.ty(&f.ty);
                            self.out.push(',');
                        }
                        self.indent -= 1;
                        self.newline();
                        self.out.push_str("}\n");
                    }
                }
            }
            ItemKind::Const(c) => {
                let _ = write!(self.out, "const {}: ", c.name.name);
                self.ty(&c.ty);
                if let Some(value) = &c.value {
                    self.out.push_str(" = ");
                    self.expr(value, 0);
                }
                self.out.push_str(";\n");
            }
            ItemKind::Enum(e) => {
                let _ = write!(
                    self.out,
                    "enum {}{} {{",
                    e.name.name,
                    generic_params(&e.generics)
                );
                self.indent += 1;
                for v in &e.variants {
                    self.newline();
                    self.meta(&v.attrs, &v.docs);
                    self.out.push_str(&v.name.name);
                    match &v.data {
                        VariantData::Unit => {}
                        VariantData::Tuple(tys) => {
                            self.out.push('(');
                            for (i, t) in tys.iter().enumerate() {
                                if i > 0 {
                                    self.out.push_str(", ");
                                }
                                self.ty(t);
                            }
                            self.out.push(')');
                        }
                        // Doc comments end their line, so a variant with documented
                        // fields is printed one field per line.
                        VariantData::Named(fields) if fields.iter().any(|f| !f.docs.is_empty()) => {
                            self.out.push_str(" {");
                            self.indent += 1;
                            for f in fields {
                                self.newline();
                                self.meta(&[], &f.docs);
                                let _ = write!(self.out, "{}: ", f.name.name);
                                self.ty(&f.ty);
                                self.out.push(',');
                            }
                            self.indent -= 1;
                            self.newline();
                            self.out.push('}');
                        }
                        VariantData::Named(fields) => {
                            self.out.push_str(" {");
                            for (i, f) in fields.iter().enumerate() {
                                self.out.push_str(if i > 0 { ", " } else { " " });
                                let _ = write!(self.out, "{}: ", f.name.name);
                                self.ty(&f.ty);
                            }
                            self.out
                                .push_str(if fields.is_empty() { "}" } else { " }" });
                        }
                    }
                    if let Some(d) = &v.discriminant {
                        self.out.push_str(" = ");
                        self.expr(d, 0);
                    }
                    self.out.push(',');
                }
                self.indent -= 1;
                if !e.variants.is_empty() {
                    self.newline();
                }
                self.out.push_str("}\n");
            }
            ItemKind::Impl(imp) => {
                let _ = write!(self.out, "impl{} ", generic_params(&imp.generics));
                if let Some(t) = &imp.trait_ref {
                    let _ = write!(self.out, "{} for ", path_text(&t.path, ""));
                }
                self.ty(&imp.self_ty);
                self.out.push_str(&where_str(&imp.where_clause));
                self.members(&imp.items);
            }
            ItemKind::Trait(t) => {
                let _ = write!(
                    self.out,
                    "trait {}{}",
                    t.name.name,
                    generic_params(&t.generics)
                );
                if !t.supertraits.is_empty() {
                    let _ = write!(self.out, ": {}", bounds_str(&t.supertraits));
                }
                self.members(&t.items);
            }
            ItemKind::AssocType(a) => {
                let _ = write!(self.out, "type {}", a.name.name);
                if let Some(ty) = &a.ty {
                    self.out.push_str(" = ");
                    self.ty(ty);
                }
                self.out.push_str(";\n");
            }
            ItemKind::Use(u) => {
                let _ = writeln!(self.out, "use {};", crate::dump::use_text(u));
            }
        }
    }

    /// ` { members }` of an `impl` block or a trait, and the newline after it.
    fn members(&mut self, items: &[Item]) {
        self.out.push_str(" {");
        self.indent += 1;
        for member in items {
            self.newline();
            self.item(member);
            // A member ends with a newline at column 0; the next line is indented.
            self.out.pop();
        }
        self.indent -= 1;
        self.newline();
        self.out.push_str("}\n");
    }

    fn ty(&mut self, ty: &Type) {
        match &ty.kind {
            TypeKind::Path(p) => self.out.push_str(&path_text(p, "")),
            TypeKind::Ref { mutable, inner } => {
                self.out.push_str(if *mutable { "&mut " } else { "&" });
                self.ty(inner);
            }
            TypeKind::Unit => self.out.push_str("()"),
            TypeKind::Tuple(elems) => {
                self.out.push('(');
                for (i, t) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.ty(t);
                }
                if elems.len() == 1 {
                    self.out.push(',');
                }
                self.out.push(')');
            }
            TypeKind::Array(elem, len) => {
                self.out.push('[');
                self.ty(elem);
                self.out.push_str("; ");
                self.expr(len, 0);
                self.out.push(']');
            }
            TypeKind::Slice(elem) => {
                self.out.push('[');
                self.ty(elem);
                self.out.push(']');
            }
            TypeKind::Infer => self.out.push('_'),
            TypeKind::Never => self.out.push('!'),
        }
    }

    fn pats(&mut self, elems: &[Pat]) {
        for (i, p) in elems.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            self.pat(p);
        }
    }

    fn struct_pat(&mut self, path: &Path, fields: &[FieldPat], rest: bool) {
        self.out.push_str(&path_str(path));
        self.out.push_str(" {");
        for (i, f) in fields.iter().enumerate() {
            self.out.push_str(if i > 0 { ", " } else { " " });
            if f.shorthand {
                self.pat(&f.pat);
            } else {
                let _ = write!(self.out, "{}: ", f.name.name);
                self.pat(&f.pat);
            }
        }
        if rest {
            self.out
                .push_str(if fields.is_empty() { " .." } else { ", .." });
        }
        self.out.push_str(if fields.is_empty() && !rest {
            "}"
        } else {
            " }"
        });
    }

    /// The elements of a slice pattern: a range without an end needs parentheses there.
    fn slice_pats(&mut self, elems: &[Pat]) {
        for (i, p) in elems.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            let range = match &p.kind {
                PatKind::Ident { sub: Some(sub), .. } => sub,
                _ => p,
            };
            if matches!(range.kind, PatKind::Range(Some(_), None, _)) {
                self.out.push('(');
                self.pat(p);
                self.out.push(')');
            } else {
                self.pat(p);
            }
        }
    }

    /// A pattern; an or-pattern is parenthesised, so this is right in every position but
    /// the top of a `match` arm or an `if let`/`while let` (see [`Self::top_pat`]).
    fn pat(&mut self, pat: &Pat) {
        if let PatKind::Or(_) = pat.kind {
            self.out.push('(');
            self.top_pat(pat);
            self.out.push(')');
        } else {
            self.top_pat(pat);
        }
    }

    fn top_pat(&mut self, pat: &Pat) {
        match &pat.kind {
            PatKind::Ident {
                by_ref,
                mutable,
                name,
                sub,
            } => {
                if *by_ref {
                    self.out.push_str("ref ");
                }
                if *mutable {
                    self.out.push_str("mut ");
                }
                self.out.push_str(&name.name);
                if let Some(sub) = sub {
                    self.out.push_str(" @ ");
                    self.pat(sub);
                }
            }
            PatKind::Wild => self.out.push('_'),
            PatKind::Rest => self.out.push_str(".."),
            PatKind::Tuple(elems) => {
                self.out.push('(');
                self.pats(elems);
                if elems.len() == 1 && !matches!(elems[0].kind, PatKind::Rest) {
                    self.out.push(',');
                }
                self.out.push(')');
            }
            PatKind::Slice(elems) => {
                self.out.push('[');
                self.slice_pats(elems);
                self.out.push(']');
            }
            PatKind::Path(path) => self.out.push_str(&path_str(path)),
            PatKind::TupleStruct(path, elems) => {
                self.out.push_str(&path_str(path));
                self.out.push('(');
                self.pats(elems);
                self.out.push(')');
            }
            PatKind::Struct { path, fields, rest } => {
                self.struct_pat(path, fields, rest.is_some());
            }
            PatKind::Lit(e) | PatKind::Assignee(e) => self.expr(e, 0),
            PatKind::Range(lo, hi, end) => {
                if let Some(lo) = lo {
                    self.expr(lo, 0);
                }
                self.out.push_str(end.as_str());
                if let Some(hi) = hi {
                    self.expr(hi, 0);
                }
            }
            PatKind::Ref { pat, mutable } => {
                self.out.push_str(if *mutable { "&mut " } else { "&" });
                // A range needs its parentheses back (`&a..=b` is ambiguous), and so does a
                // `mut` binding (`&mut x` is a `&mut` pattern).
                let paren = matches!(pat.kind, PatKind::Range(..))
                    || (!*mutable
                        && matches!(
                            pat.kind,
                            PatKind::Ident {
                                by_ref: false,
                                mutable: true,
                                ..
                            }
                        ));
                if paren {
                    self.out.push('(');
                }
                self.pat(pat);
                if paren {
                    self.out.push(')');
                }
            }
            PatKind::Or(alts) => {
                for (i, p) in alts.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(" | ");
                    }
                    self.pat(p);
                }
            }
        }
    }

    fn block(&mut self, block: &Block) {
        self.out.push('{');
        if block.stmts.is_empty() && block.tail.is_none() {
            self.out.push('}');
            return;
        }
        self.indent += 1;
        for s in &block.stmts {
            self.newline();
            self.stmt(s);
        }
        if let Some(tail) = &block.tail {
            self.newline();
            self.stmt_expr(tail);
        }
        self.indent -= 1;
        self.newline();
        self.out.push('}');
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match &stmt.kind {
            StmtKind::Let(l) => {
                self.out.push_str("let ");
                self.pat(&l.pat);
                if let Some(ty) = &l.ty {
                    self.out.push_str(": ");
                    self.ty(ty);
                }
                if let Some(init) = &l.init {
                    self.out.push_str(" = ");
                    if l.els.is_some() && needs_let_else_parens(init) {
                        self.out.push('(');
                        self.expr(init, 0);
                        self.out.push(')');
                    } else {
                        self.expr(init, 0);
                    }
                }
                if let Some(els) = &l.els {
                    self.out.push_str(" else ");
                    self.block(els);
                }
                self.out.push(';');
            }
            StmtKind::Expr { expr, semi } => {
                self.stmt_expr(expr);
                if *semi {
                    self.out.push(';');
                }
            }
            StmtKind::Empty => self.out.push(';'),
        }
    }

    /// An expression at statement start: if it begins with a block-like expression but is
    /// not one itself (`{ a } + 1`), the parser would end the statement after the block, so
    /// wrap it in parentheses.
    fn stmt_expr(&mut self, expr: &Expr) {
        if !expr.is_block_like() && leftmost_is_block_like(expr) {
            self.out.push('(');
            self.expr(expr, 0);
            self.out.push(')');
        } else {
            self.expr(expr, 0);
        }
    }

    fn args(&mut self, args: &[Expr]) {
        self.out.push('(');
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            self.expr(a, 0);
        }
        self.out.push(')');
    }

    /// Prints `expr`, parenthesising it if its own precedence is below `min_prec`.
    #[allow(clippy::too_many_lines)]
    fn expr(&mut self, expr: &Expr, min_prec: u8) {
        let prec = precedence(expr);
        let paren = prec < min_prec;
        if paren {
            self.out.push('(');
        }
        match &expr.kind {
            ExprKind::Lit(l) => self.out.push_str(&lit_str(l)),
            ExprKind::Path(p) => self.out.push_str(&path_str(p)),
            ExprKind::Unit => self.out.push_str("()"),
            ExprKind::Tuple(elems) => {
                self.out.push('(');
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.expr(e, 0);
                }
                if elems.len() == 1 {
                    self.out.push(',');
                }
                self.out.push(')');
            }
            ExprKind::Array(elems) => {
                self.out.push('[');
                for (i, e) in elems.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.expr(e, 0);
                }
                self.out.push(']');
            }
            ExprKind::Repeat(value, count) => {
                self.out.push('[');
                self.expr(value, 0);
                self.out.push_str("; ");
                self.expr(count, 0);
                self.out.push(']');
            }
            ExprKind::Paren(e) => {
                self.out.push('(');
                self.expr(e, 0);
                self.out.push(')');
            }
            ExprKind::Unary(op, e) => {
                self.out.push_str(op.as_str());
                self.expr(e, UNARY_PRECEDENCE);
            }
            ExprKind::Binary(op, l, r) => {
                let p = op.precedence();
                // Comparisons are non-associative: parenthesise nested comparisons on both
                // sides. Other operators are left-associative.
                let (lp, rp) = if op.is_comparison() {
                    (p + 1, p + 1)
                } else {
                    (p, p + 1)
                };
                // `x as i32 < y` is rejected by the parser (like rustc): the `<` after a
                // type path is taken as the start of generic arguments. If the left
                // operand would end in a bare `as <type>`, parenthesise it.
                let lt_like = matches!(op, BinOp::Lt | BinOp::Le | BinOp::Shl);
                if lt_like && rightmost_is_cast_at(l, lp) {
                    self.out.push('(');
                    self.expr(l, 0);
                    self.out.push(')');
                } else {
                    self.expr(l, lp);
                }
                let _ = write!(self.out, " {} ", op.as_str());
                self.expr(r, rp);
            }
            ExprKind::Assign(l, r) => {
                self.expr(l, 1);
                self.out.push_str(" = ");
                self.expr(r, 0);
            }
            ExprKind::DestructuringAssign(p, r) => {
                self.top_pat(p);
                self.out.push_str(" = ");
                self.expr(r, 0);
            }
            ExprKind::Underscore => self.out.push('_'),
            ExprKind::AssignOp(op, l, r) => {
                self.expr(l, 1);
                let _ = write!(self.out, " {}= ", op.as_str());
                self.expr(r, 0);
            }
            ExprKind::Call { callee, args } => {
                // `(x.f)()` calls the field; `x.f()` would be a method call.
                let field_callee = matches!(callee.kind, ExprKind::Field(..));
                if field_callee {
                    self.out.push('(');
                }
                self.expr(callee, POSTFIX_PRECEDENCE);
                if field_callee {
                    self.out.push(')');
                }
                self.args(args);
            }
            ExprKind::MethodCall {
                receiver,
                method,
                generic_args,
                args,
            } => {
                self.expr(receiver, POSTFIX_PRECEDENCE);
                let name = Path {
                    segments: vec![method.clone()],
                    generic_args: generic_args.iter().map(|a| (**a).clone()).collect(),
                    span: method.span,
                };
                let _ = write!(self.out, ".{}", path_str(&name));
                self.args(args);
            }
            ExprKind::Field(e, name) => {
                self.expr(e, POSTFIX_PRECEDENCE);
                if index_needs_space(e, &name.name) {
                    self.out.push(' ');
                }
                let _ = write!(self.out, ".{}", name.name);
            }
            ExprKind::Try(e) => {
                self.expr(e, POSTFIX_PRECEDENCE);
                self.out.push('?');
            }
            ExprKind::Index(e, i) => {
                self.expr(e, POSTFIX_PRECEDENCE);
                self.out.push('[');
                self.expr(i, 0);
                self.out.push(']');
            }
            ExprKind::Range(lo, hi, end) => {
                // Both bounds are parsed at the precedence of `||`.
                let prec = BinOp::Or.precedence();
                if let Some(lo) = lo {
                    self.expr(lo, prec);
                }
                self.out.push_str(end.as_str());
                if let Some(hi) = hi {
                    self.expr(hi, prec);
                }
            }
            ExprKind::Ref { mutable, expr } => {
                self.out.push_str(if *mutable { "&mut " } else { "&" });
                self.expr(expr, UNARY_PRECEDENCE);
            }
            ExprKind::Deref(e) => {
                self.out.push('*');
                self.expr(e, UNARY_PRECEDENCE);
            }
            ExprKind::Cast(e, ty) => {
                self.expr(e, CAST_PRECEDENCE);
                self.out.push_str(" as ");
                self.ty(ty);
            }
            ExprKind::Block(b) => self.block(b),
            ExprKind::If { cond, then, els } => {
                self.out.push_str("if ");
                self.cond(cond);
                self.out.push(' ');
                self.block(then);
                if let Some(e) = els {
                    self.out.push_str(" else ");
                    self.expr(e, 0);
                }
            }
            ExprKind::While { cond, body } => {
                self.out.push_str("while ");
                self.cond(cond);
                self.out.push(' ');
                self.block(body);
            }
            ExprKind::Loop { body } => {
                self.out.push_str("loop ");
                self.block(body);
            }
            ExprKind::Break(e) => {
                self.out.push_str("break");
                if let Some(e) = e {
                    self.out.push(' ');
                    self.operand_of_jump(e);
                }
            }
            ExprKind::Continue => self.out.push_str("continue"),
            ExprKind::Return(e) => {
                self.out.push_str("return");
                if let Some(e) = e {
                    self.out.push(' ');
                    self.operand_of_jump(e);
                }
            }
            ExprKind::Struct { path, fields, rest } => {
                self.out.push_str(&path_str(path));
                self.out.push_str(" {");
                for (i, f) in fields.iter().enumerate() {
                    self.out.push_str(if i > 0 { ", " } else { " " });
                    let _ = write!(self.out, "{}: ", f.name.name);
                    self.expr(&f.value, 0);
                }
                if rest.is_some() {
                    self.out
                        .push_str(if fields.is_empty() { " .." } else { ", .." });
                }
                self.out.push_str(if fields.is_empty() && rest.is_none() {
                    "}"
                } else {
                    " }"
                });
            }
            ExprKind::Match { scrutinee, arms } => {
                self.out.push_str("match ");
                self.cond(scrutinee);
                self.out.push_str(" {");
                self.indent += 1;
                for arm in arms {
                    self.newline();
                    self.top_pat(&arm.pat);
                    if let Some(g) = &arm.guard {
                        self.out.push_str(" if ");
                        // A guard with a `let` prints as a condition does (#98).
                        if g.let_chain().is_some() || matches!(g.kind, ExprKind::Let(..)) {
                            self.cond(g);
                        } else {
                            self.expr(g, 0);
                        }
                    }
                    self.out.push_str(" => ");
                    // A block-like expression ends an arm as it ends a statement, so a
                    // body like `if c {} else {}[i]` needs parentheses (as in rustc).
                    self.stmt_expr(&arm.body);
                    self.out.push(',');
                }
                self.indent -= 1;
                if !arms.is_empty() {
                    self.newline();
                }
                self.out.push('}');
            }
            ExprKind::Let(pat, e) => {
                self.out.push_str("let ");
                self.top_pat(pat);
                self.out.push_str(" = ");
                // `&&` and `||` would make a let chain; a struct literal is not allowed.
                if needs_cond_parens(e) || precedence(e) <= BinOp::And.precedence() {
                    self.out.push('(');
                    self.expr(e, 0);
                    self.out.push(')');
                } else {
                    self.expr(e, 0);
                }
            }
        }
        if paren {
            self.out.push(')');
        }
    }

    /// The operand of `break` or `return`: a `_` cannot start one (rustc and the parser
    /// end the operand-less jump there), so `break (_ = 0)` keeps its parentheses.
    fn operand_of_jump(&mut self, e: &Expr) {
        if leftmost_is_underscore(e) {
            self.out.push('(');
            self.expr(e, 0);
            self.out.push(')');
        } else {
            self.expr(e, 0);
        }
    }

    /// The condition of an `if` or `while`, or a match scrutinee. A struct literal may not
    /// be bare in it and a `{` follows it, so a condition the parser would read differently
    /// for either reason is wrapped in parentheses.
    fn cond(&mut self, cond: &Expr) {
        if let Some(operands) = cond.let_chain() {
            // A `let` must stay a bare operand of the chain; the other operands bind
            // tighter than `&&`.
            for (i, e) in operands.into_iter().enumerate() {
                if i > 0 {
                    self.out.push_str(" && ");
                }
                if matches!(e.kind, ExprKind::Let(..)) {
                    self.expr(e, 0);
                } else if needs_cond_parens(e) {
                    self.out.push('(');
                    self.expr(e, 0);
                    self.out.push(')');
                } else {
                    self.expr(e, BinOp::And.precedence() + 1);
                }
            }
            return;
        }
        if needs_cond_parens(cond) || rightmost_takes_block(cond, 0, true) {
            self.out.push('(');
            self.expr(cond, 0);
            self.out.push(')');
        } else {
            self.expr(cond, 0);
        }
    }
}

/// Whether printing `e` bare as an `if`/`while` condition would be mis-parsed: a struct
/// literal outside parentheses, blocks or argument lists, or a `break` whose operand
/// starts with `{` (the parser leaves that `{` to the body). The operand of a `break` or
/// `return` is not inspected further: the parser lifts the restriction there, as rustc
/// does (`if break S { X: 1 } {}`).
fn needs_cond_parens(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Struct { .. } => true,
        // The index operand of `Index`, call arguments and struct field values are
        // deliberately not inspected: inside `[...]`, `(...)` or `{...}` the parser
        // allows struct literals again, so `if a[Foo { x: 1 }] {}` prints bare.
        ExprKind::Unary(_, x)
        | ExprKind::Deref(x)
        | ExprKind::Ref { expr: x, .. }
        | ExprKind::Cast(x, _)
        | ExprKind::Field(x, _)
        | ExprKind::Try(x)
        | ExprKind::Index(x, _)
        | ExprKind::Call { callee: x, .. }
        | ExprKind::MethodCall { receiver: x, .. } => needs_cond_parens(x),
        ExprKind::Binary(_, l, r) | ExprKind::Assign(l, r) | ExprKind::AssignOp(_, l, r) => {
            needs_cond_parens(l) || needs_cond_parens(r)
        }
        // `S { X: a } = s` starts with a struct literal; inside a tuple it is bracketed.
        ExprKind::DestructuringAssign(p, r) => {
            matches!(p.kind, PatKind::Struct { .. }) || needs_cond_parens(r)
        }
        ExprKind::Break(Some(x)) => leftmost_is_block(x),
        _ => false,
    }
}

/// Whether the parser would give a `{` printed after `e` to the end of `e`, which is
/// printed with `min_prec`. A `return` without an operand takes it as its operand (`if
/// return {}` has no body, #198). The parser lifts the restrictions of a condition or
/// scrutinee in the operand of a `break` or `return`, as rustc does, so where `e` ends
/// in one (`restricted` is then false) a `break` takes the `{` too (`if return break {}`)
/// and a path becomes a struct literal (`match break a {}`). A `let` never ends in such
/// an operand: its scrutinee binds tighter than every jump. Nor does a range, which is
/// only parsed inside an index.
fn rightmost_takes_block(e: &Expr, min_prec: u8, restricted: bool) -> bool {
    if precedence(e) < min_prec {
        return false;
    }
    match &e.kind {
        ExprKind::Return(None) => true,
        ExprKind::Break(None) | ExprKind::Path(_) => !restricted,
        // `break (_ = a)` ends in the parenthesis `operand_of_jump` prints.
        ExprKind::Break(Some(x)) | ExprKind::Return(Some(x)) => {
            !leftmost_is_underscore(x) && rightmost_takes_block(x, 0, false)
        }
        ExprKind::Assign(_, r)
        | ExprKind::DestructuringAssign(_, r)
        | ExprKind::AssignOp(_, _, r) => rightmost_takes_block(r, 0, restricted),
        ExprKind::Binary(op, _, r) => rightmost_takes_block(r, op.precedence() + 1, restricted),
        ExprKind::Unary(_, x) | ExprKind::Ref { expr: x, .. } | ExprKind::Deref(x) => {
            rightmost_takes_block(x, UNARY_PRECEDENCE, restricted)
        }
        _ => false,
    }
}

/// Whether the last tokens printed for `e` (at top level, with no enclosing precedence
/// context) are a bare `as <type>`: `e` is a cast, or its right spine ends in one.
#[must_use]
pub fn rightmost_is_cast(e: &Expr) -> bool {
    rightmost_is_cast_at(e, 0)
}

/// [`rightmost_is_cast`] for `e` printed with `min_prec`: a node that precedence wraps
/// in parentheses ends in `)` and so never exposes a trailing cast.
fn rightmost_is_cast_at(e: &Expr, min_prec: u8) -> bool {
    if precedence(e) < min_prec {
        return false;
    }
    match &e.kind {
        ExprKind::Cast(..) => true,
        ExprKind::Binary(op, _, r) => rightmost_is_cast_at(r, op.precedence() + 1),
        ExprKind::Assign(_, r)
        | ExprKind::DestructuringAssign(_, r)
        | ExprKind::AssignOp(_, _, r) => rightmost_is_cast_at(r, 0),
        ExprKind::Unary(_, x) | ExprKind::Ref { expr: x, .. } | ExprKind::Deref(x) => {
            rightmost_is_cast_at(x, UNARY_PRECEDENCE)
        }
        ExprKind::Break(Some(x)) | ExprKind::Return(Some(x)) => rightmost_is_cast_at(x, 0),
        _ => false,
    }
}

/// Whether the first token printed for `e` is `{`.
fn leftmost_is_block(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Block(_) => true,
        ExprKind::Binary(_, l, _) | ExprKind::Assign(l, _) | ExprKind::AssignOp(_, l, _) => {
            leftmost_is_block(l)
        }
        ExprKind::Cast(x, _)
        | ExprKind::Field(x, _)
        | ExprKind::Try(x)
        | ExprKind::Index(x, _)
        | ExprKind::Call { callee: x, .. }
        | ExprKind::MethodCall { receiver: x, .. } => leftmost_is_block(x),
        _ => false,
    }
}

/// Whether the initialiser of a `let`-`else` must be parenthesised: one ending in `}`
/// (a block-like expression) or in a lazy boolean operator is not allowed there.
fn needs_let_else_parens(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Binary(BinOp::And | BinOp::Or, ..)) || rightmost_is_brace(e)
}

/// Whether the last token printed for `e` is a `}`.
fn rightmost_is_brace(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Block(_)
        | ExprKind::If { .. }
        | ExprKind::While { .. }
        | ExprKind::Loop { .. }
        | ExprKind::Match { .. }
        | ExprKind::Struct { .. } => true,
        ExprKind::Binary(_, _, r)
        | ExprKind::Assign(_, r)
        | ExprKind::DestructuringAssign(_, r)
        | ExprKind::AssignOp(_, _, r)
        | ExprKind::Unary(_, r)
        | ExprKind::Ref { expr: r, .. }
        | ExprKind::Deref(r)
        | ExprKind::Break(Some(r))
        | ExprKind::Return(Some(r)) => rightmost_is_brace(r),
        _ => false,
    }
}

/// Whether the first token printed for `e` is `_` (an assignee-only underscore, or a
/// destructuring assignment to `_`).
fn leftmost_is_underscore(e: &Expr) -> bool {
    if precedence(e) == ATOM_PRECEDENCE && !matches!(e.kind, ExprKind::Underscore) {
        return false;
    }
    match &e.kind {
        ExprKind::Underscore => true,
        ExprKind::DestructuringAssign(p, _) => matches!(p.kind, PatKind::Wild),
        ExprKind::Binary(_, l, _) | ExprKind::Assign(l, _) | ExprKind::AssignOp(_, l, _) => {
            leftmost_is_underscore(l)
        }
        ExprKind::Cast(x, _)
        | ExprKind::Field(x, _)
        | ExprKind::Try(x)
        | ExprKind::Index(x, _)
        | ExprKind::Call { callee: x, .. }
        | ExprKind::MethodCall { receiver: x, .. } => leftmost_is_underscore(x),
        _ => false,
    }
}

/// Whether the first token printed for `e` opens a block-like expression.
fn leftmost_is_block_like(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Block(_)
        | ExprKind::If { .. }
        | ExprKind::While { .. }
        | ExprKind::Match { .. }
        | ExprKind::Loop { .. } => true,
        ExprKind::Binary(_, l, _) | ExprKind::Assign(l, _) | ExprKind::AssignOp(_, l, _) => {
            leftmost_is_block_like(l)
        }
        ExprKind::Cast(x, _)
        | ExprKind::Field(x, _)
        | ExprKind::Try(x)
        | ExprKind::Index(x, _)
        | ExprKind::Call { callee: x, .. }
        | ExprKind::MethodCall { receiver: x, .. } => leftmost_is_block_like(x),
        _ => false,
    }
}

/// Whether the field access `base.name` needs a space before its `.` to lex as it was
/// parsed. A number directly before `.` and a digit takes both into one float literal,
/// which names two tuple fields only as `t.0.1`, two plain decimal indices: `1.0` is a
/// literal (so `1 .0`), `t.0.0x1` is the literal `0.0` and then `x1` (so `t.0 .0x1`), and
/// rustc reads `t.0x1.0` as the hexadecimal float `0x1.0` (so `t.0x1 .0`).
fn index_needs_space(base: &Expr, name: &str) -> bool {
    let is_index = |s: &str| s.starts_with(|c: char| c.is_ascii_digit());
    let is_decimal = |s: &str| s.chars().all(|c| c.is_ascii_digit() || c == '_');
    is_index(name)
        && match &base.kind {
            ExprKind::Lit(Lit::Int { .. } | Lit::Float { .. }) => true,
            ExprKind::Field(_, prev) => {
                is_index(&prev.name) && !(is_decimal(&prev.name) && is_decimal(name))
            }
            _ => false,
        }
}

const POSTFIX_PRECEDENCE: u8 = 12;
/// Atoms never need parentheses.
const ATOM_PRECEDENCE: u8 = 13;

fn precedence(e: &Expr) -> u8 {
    match &e.kind {
        ExprKind::Lit(_)
        | ExprKind::Path(_)
        | ExprKind::Unit
        | ExprKind::Tuple(_)
        | ExprKind::Array(_)
        | ExprKind::Repeat(..)
        | ExprKind::Paren(_)
        | ExprKind::Block(_)
        | ExprKind::If { .. }
        | ExprKind::While { .. }
        | ExprKind::Loop { .. }
        | ExprKind::Match { .. }
        | ExprKind::Underscore
        | ExprKind::Struct { .. } => ATOM_PRECEDENCE,
        ExprKind::Call { .. }
        | ExprKind::MethodCall { .. }
        | ExprKind::Field(..)
        | ExprKind::Try(_)
        | ExprKind::Index(..) => POSTFIX_PRECEDENCE,
        ExprKind::Unary(..) | ExprKind::Ref { .. } | ExprKind::Deref(_) => UNARY_PRECEDENCE,
        ExprKind::Cast(..) => CAST_PRECEDENCE,
        ExprKind::Binary(op, ..) => op.precedence(),
        // `break`/`return`/assignment bind loosest; they swallow everything to their right.
        ExprKind::Assign(..)
        | ExprKind::DestructuringAssign(..)
        | ExprKind::AssignOp(..)
        | ExprKind::Break(_)
        | ExprKind::Return(_)
        | ExprKind::Let(..)
        | ExprKind::Range(..)
        | ExprKind::Continue => 0,
    }
}

#[cfg(test)]
mod tests {
    use sabiko_span::{FileId, Span};

    use super::*;

    const SP: Span = Span {
        file: FileId(0),
        start: 0,
        end: 0,
    };

    fn ident(name: &str) -> Ident {
        Ident {
            name: name.to_owned(),
            span: SP,
        }
    }

    fn path(name: &str) -> Path {
        Path::single(ident(name))
    }

    fn mk(kind: ExprKind) -> Expr {
        Expr {
            id: NodeId::DUMMY,
            kind,
            span: SP,
        }
    }

    fn var(name: &str) -> Expr {
        mk(ExprKind::Path(path(name)))
    }

    fn cast(e: Expr, ty: &str) -> Expr {
        mk(ExprKind::Cast(
            Box::new(e),
            Type {
                id: NodeId::DUMMY,
                kind: TypeKind::Path(path(ty)),
                span: SP,
            },
        ))
    }

    fn bin(op: BinOp, l: Expr, r: Expr) -> Expr {
        mk(ExprKind::Binary(op, Box::new(l), Box::new(r)))
    }

    #[test]
    fn cast_before_lt_is_parenthesised() {
        let e = bin(BinOp::Lt, cast(var("x"), "i32"), var("y"));
        assert_eq!(pretty_expr(&e), "(x as i32) < y");
        let e = bin(BinOp::Le, cast(var("x"), "i32"), var("y"));
        assert_eq!(pretty_expr(&e), "(x as i32) <= y");
        let e = bin(BinOp::Shl, cast(var("x"), "u32"), var("y"));
        assert_eq!(pretty_expr(&e), "(x as u32) << y");
    }

    #[test]
    fn cast_on_right_spine_before_lt_is_parenthesised() {
        // `a * b as i32 < c`: the cast binds tighter than `*`, so it is the rightmost
        // token of the left operand without any parentheses of its own.
        let e = bin(
            BinOp::Lt,
            bin(BinOp::Mul, var("a"), cast(var("b"), "i32")),
            var("c"),
        );
        assert_eq!(pretty_expr(&e), "(a * b as i32) < c");
    }

    #[test]
    fn cast_not_exposed_needs_no_extra_parens() {
        // Other operators are unaffected.
        let e = bin(BinOp::Gt, cast(var("x"), "i32"), var("y"));
        assert_eq!(pretty_expr(&e), "x as i32 > y");
        // A cast on the right operand is harmless.
        let e = bin(BinOp::Lt, var("x"), cast(var("y"), "i32"));
        assert_eq!(pretty_expr(&e), "x < y as i32");
        // Precedence already wraps the cast under a unary operator, so it ends in `)`.
        let e = bin(
            BinOp::Lt,
            mk(ExprKind::Unary(UnOp::Neg, Box::new(cast(var("x"), "i32")))),
            var("y"),
        );
        assert_eq!(pretty_expr(&e), "-(x as i32) < y");
        // A nested comparison is parenthesised anyway.
        let e = bin(
            BinOp::Lt,
            bin(BinOp::Eq, var("a"), cast(var("b"), "i32")),
            var("c"),
        );
        assert_eq!(pretty_expr(&e), "(a == b as i32) < c");
    }

    #[test]
    fn rightmost_is_cast_walks_right_spine() {
        assert!(rightmost_is_cast(&cast(var("x"), "i32")));
        assert!(rightmost_is_cast(&bin(
            BinOp::Add,
            var("a"),
            cast(var("b"), "i32")
        )));
        assert!(rightmost_is_cast(&mk(ExprKind::Return(Some(Box::new(
            cast(var("x"), "i32")
        ))))));
        assert!(!rightmost_is_cast(&var("x")));
        assert!(!rightmost_is_cast(&bin(
            BinOp::Add,
            cast(var("a"), "i32"),
            var("b")
        )));
        assert!(!rightmost_is_cast(&mk(ExprKind::Paren(Box::new(cast(
            var("x"),
            "i32"
        ))))));
    }
}

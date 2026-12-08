//! Compact S-expression dump of the AST, for tests and `--dump-ast`.

use crate::*;
use std::fmt::Write;

pub fn dump_tu(tu: &TranslationUnit, interner: &Interner) -> String {
    let mut d = Dumper { out: String::new(), i: interner };
    for decl in &tu.decls {
        d.external(decl);
        d.out.push('\n');
    }
    d.out
}

struct Dumper<'a> {
    out: String,
    i: &'a Interner,
}

impl Dumper<'_> {
    fn name(&self, id: Ident) -> String {
        self.i.resolve(id.name).to_string()
    }

    fn external(&mut self, d: &ExternalDecl) {
        match d {
            ExternalDecl::FunctionDef(f) => {
                self.out.push_str("(fn ");
                self.specs(&f.specs);
                self.out.push(' ');
                self.declarator(&f.declarator);
                self.out.push(' ');
                self.stmt(&f.body);
                self.out.push(')');
            }
            ExternalDecl::Declaration(d) => self.declaration(d),
            ExternalDecl::PragmaPack(p) => self.out.push_str(&format!("(pragma-pack {:?})", p.action)),
            ExternalDecl::PragmaWeak { .. } => self.out.push_str("(pragma-weak)"),
            ExternalDecl::PragmaVisibility { push, .. } => self.out.push_str(&format!("(pragma-visibility {:?})", push.as_ref().map(|p| &p.0))),
            ExternalDecl::StaticAssert(s) => {
                self.out.push_str("(static_assert ");
                self.expr(&s.cond);
                self.out.push(')');
            }
            ExternalDecl::Asm(a) => self.asm(a),
        }
    }

    fn asm(&mut self, a: &AsmStmt) {
        self.out.push_str("(asm");
        for (on, w) in [(a.volatile, " volatile"), (a.inline, " inline"), (a.goto, " goto")] {
            if on {
                self.out.push_str(w);
            }
        }
        let _ = write!(self.out, " {:?}", String::from_utf8_lossy(&a.template));
        if let Some(ops) = &a.operands {
            for (tag, list) in [("out", &ops.outputs), ("in", &ops.inputs)] {
                let _ = write!(self.out, " ({tag}");
                for o in list {
                    self.out.push(' ');
                    if let Some(n) = o.name {
                        let n = self.name(n);
                        let _ = write!(self.out, "[{n}]");
                    }
                    let _ = write!(self.out, "{:?} ", String::from_utf8_lossy(&o.constraint));
                    self.expr(&o.expr);
                }
                self.out.push(')');
            }
            self.out.push_str(" (clobbers");
            for (c, _) in &ops.clobbers {
                let _ = write!(self.out, " {:?}", String::from_utf8_lossy(c));
            }
            self.out.push_str(") (labels");
            for l in &ops.labels {
                let n = self.name(*l);
                let _ = write!(self.out, " {n}");
            }
            self.out.push(')');
        }
        self.out.push(')');
    }

    fn declaration(&mut self, d: &Declaration) {
        self.out.push_str("(decl ");
        self.specs(&d.specs);
        for id in &d.declarators {
            self.out.push(' ');
            if id.init.is_some() {
                self.out.push('(');
            }
            self.declarator(&id.declarator);
            if let Some(l) = &id.asm_label {
                let _ = write!(self.out, " (asm-label {:?})", String::from_utf8_lossy(&l.name));
            }
            if let Some(init) = &id.init {
                self.out.push_str(" = ");
                self.initializer(init);
                self.out.push(')');
            }
        }
        self.out.push(')');
    }

    fn initializer(&mut self, init: &Initializer) {
        match init {
            Initializer::Expr(e) => self.expr(e),
            Initializer::List(l) => {
                self.out.push('{');
                for (k, item) in l.items.iter().enumerate() {
                    if k > 0 {
                        self.out.push_str(", ");
                    }
                    for des in &item.designators {
                        match des {
                            Designator::Index(e) => {
                                self.out.push('[');
                                self.expr(e);
                                self.out.push(']');
                            }
                            Designator::IndexRange(a, b) => {
                                self.out.push('[');
                                self.expr(a);
                                self.out.push_str(" ... ");
                                self.expr(b);
                                self.out.push(']');
                            }
                            Designator::Member(m) => {
                                let n = self.name(*m);
                                let _ = write!(self.out, ".{n}");
                            }
                        }
                    }
                    if !item.designators.is_empty() {
                        self.out.push('=');
                    }
                    self.initializer(&item.init);
                }
                self.out.push('}');
            }
        }
    }

    fn specs(&mut self, s: &DeclSpecs) {
        let mut parts: Vec<String> = Vec::new();
        if let Some((sc, _)) = s.storage {
            parts.push(format!("{sc:?}").to_lowercase());
        }
        if let Some((t, _)) = s.thread {
            parts.push(t.spelling().into());
        }
        if s.is_inline {
            parts.push("inline".into());
        }
        if s.is_noreturn {
            parts.push("_Noreturn".into());
        }
        parts.push(self.quals(s.qualifiers));
        for ts in &s.type_specs {
            parts.push(self.type_spec(ts));
        }
        let joined: Vec<_> = parts.into_iter().filter(|p| !p.is_empty()).collect();
        self.out.push_str(&joined.join(" "));
    }

    fn quals(&self, q: TypeQualifiers) -> String {
        let mut v = Vec::new();
        if q.is_const {
            v.push("const");
        }
        if q.is_volatile {
            v.push("volatile");
        }
        if q.is_restrict {
            v.push("restrict");
        }
        if q.is_atomic {
            v.push("_Atomic");
        }
        v.join(" ")
    }

    fn type_spec(&mut self, ts: &TypeSpec) -> String {
        match ts {
            TypeSpec::Void(_) => "void".into(),
            TypeSpec::Char(_) => "char".into(),
            TypeSpec::Short(_) => "short".into(),
            TypeSpec::Int(_) => "int".into(),
            TypeSpec::Long(_) => "long".into(),
            TypeSpec::Float(_) => "float".into(),
            TypeSpec::Double(_) => "double".into(),
            TypeSpec::Signed(_) => "signed".into(),
            TypeSpec::Unsigned(_) => "unsigned".into(),
            TypeSpec::Bool(_) => "_Bool".into(),
            TypeSpec::Complex(_) => "_Complex".into(),
            TypeSpec::TypedefName(id) => self.name(*id),
            TypeSpec::AutoType(_) => "__auto_type".into(),
            TypeSpec::Int128(_) => "__int128".into(),
            TypeSpec::Atomic(tn, _) => {
                let mut sub = Dumper { out: String::new(), i: self.i };
                sub.type_name(tn);
                format!("_Atomic({})", sub.out.trim())
            }
            TypeSpec::Typeof(t) => {
                let mut sub = Dumper { out: String::new(), i: self.i };
                match &t.arg {
                    TypeofArg::Type(tn) => sub.type_name(tn),
                    TypeofArg::Expr(e) => sub.expr(e),
                }
                format!("(typeof {})", sub.out)
            }
            TypeSpec::Struct(s) | TypeSpec::Union(s) => {
                let kw = if matches!(ts, TypeSpec::Struct(_)) { "struct" } else { "union" };
                let mut out = format!("({kw}");
                if let Some(n) = s.name {
                    let _ = write!(out, " {}", self.name(n));
                }
                if let Some(members) = &s.members {
                    out.push_str(" {");
                    for m in members {
                        let mut sub = Dumper { out: String::new(), i: self.i };
                        sub.specs(&m.specs);
                        for sd in &m.declarators {
                            sub.out.push(' ');
                            if let Some(d) = &sd.declarator {
                                sub.declarator(d);
                            }
                            if let Some(w) = &sd.bit_width {
                                sub.out.push(':');
                                sub.expr(w);
                            }
                        }
                        let _ = write!(out, " ({});", sub.out);
                    }
                    out.push_str(" }");
                }
                out.push(')');
                out
            }
            TypeSpec::Enum(e) => {
                let mut out = String::from("(enum");
                if let Some(n) = e.name {
                    let _ = write!(out, " {}", self.name(n));
                }
                if let Some(list) = &e.enumerators {
                    out.push_str(" {");
                    for en in list {
                        let _ = write!(out, " {}", self.name(en.name));
                        if let Some(v) = &en.value {
                            let mut sub = Dumper { out: String::new(), i: self.i };
                            sub.expr(v);
                            let _ = write!(out, "={}", sub.out);
                        }
                    }
                    out.push_str(" }");
                }
                out.push(')');
                out
            }
        }
    }

    fn declarator(&mut self, d: &Declarator) {
        // Render as: name:derived-chain, e.g. `a:[10]*` for `int *a[10]`.
        match d.name {
            Some(n) => {
                let s = self.name(n);
                self.out.push_str(&s);
            }
            None => self.out.push('_'),
        }
        if !d.derived.is_empty() {
            self.out.push(':');
        }
        for der in &d.derived {
            match der {
                DerivedDecl::Pointer(q) => {
                    self.out.push('*');
                    let qs = self.quals(*q);
                    if !qs.is_empty() {
                        let _ = write!(self.out, "({qs})");
                    }
                }
                DerivedDecl::Array(a) => {
                    self.out.push('[');
                    if a.is_static {
                        self.out.push_str("static ");
                    }
                    if let Some(e) = &a.size {
                        self.expr(e);
                    } else if a.is_star {
                        self.out.push('*');
                    }
                    self.out.push(']');
                }
                DerivedDecl::Function(f) => {
                    self.out.push('(');
                    for (k, p) in f.params.iter().enumerate() {
                        if k > 0 {
                            self.out.push_str(", ");
                        }
                        self.specs(&p.specs);
                        self.out.push(' ');
                        self.declarator(&p.declarator);
                    }
                    if f.variadic {
                        self.out.push_str(", ...");
                    }
                    if !f.has_prototype {
                        self.out.push_str("?");
                    }
                    self.out.push(')');
                }
            }
        }
    }

    fn type_name(&mut self, t: &TypeName) {
        self.specs(&t.specs);
        if !t.declarator.derived.is_empty() {
            self.out.push(' ');
            self.declarator(&t.declarator);
        }
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::IntLit { value, suffix, imaginary, .. } => {
                let _ = write!(self.out, "{value}");
                if suffix.unsigned {
                    self.out.push('u');
                }
                for _ in 0..suffix.long {
                    self.out.push('l');
                }
                if *imaginary {
                    self.out.push('i');
                }
            }
            ExprKind::FloatLit { value, imaginary, .. } => {
                let _ = write!(self.out, "{value:?}");
                if *imaginary {
                    self.out.push('i');
                }
            }
            ExprKind::CharLit { value, .. } => {
                let _ = write!(self.out, "'{value}'");
            }
            ExprKind::StrLit(b) => {
                let _ = write!(self.out, "{:?}", String::from_utf8_lossy(b));
            }
            ExprKind::Ident(id) => {
                let s = self.name(*id);
                self.out.push_str(&s);
            }
            ExprKind::Unary(op, x) => {
                let s = match op {
                    UnaryOp::Plus => "+",
                    UnaryOp::Neg => "-",
                    UnaryOp::Not => "!",
                    UnaryOp::BitNot => "~",
                    UnaryOp::Deref => "*",
                    UnaryOp::AddrOf => "&",
                    UnaryOp::PreInc => "++pre",
                    UnaryOp::PreDec => "--pre",
                    UnaryOp::PostInc => "post++",
                    UnaryOp::PostDec => "post--",
                    UnaryOp::Real => "__real__",
                    UnaryOp::Imag => "__imag__",
                };
                let _ = write!(self.out, "({s} ");
                self.expr(x);
                self.out.push(')');
            }
            ExprKind::Binary(op, a, b) => {
                let _ = write!(self.out, "({} ", op.as_str());
                self.expr(a);
                self.out.push(' ');
                self.expr(b);
                self.out.push(')');
            }
            ExprKind::Assign(op, a, b) => {
                let s = op.map_or(String::from("="), |o| format!("{}=", o.as_str()));
                let _ = write!(self.out, "({s} ");
                self.expr(a);
                self.out.push(' ');
                self.expr(b);
                self.out.push(')');
            }
            ExprKind::Cond(c, a, b) => {
                self.out.push_str("(?: ");
                self.expr(c);
                self.out.push(' ');
                self.expr(a);
                self.out.push(' ');
                self.expr(b);
                self.out.push(')');
            }
            ExprKind::Call(f, args) => {
                self.out.push_str("(call ");
                self.expr(f);
                for a in args {
                    self.out.push(' ');
                    self.expr(a);
                }
                self.out.push(')');
            }
            ExprKind::Index(a, i) => {
                self.out.push_str("(index ");
                self.expr(a);
                self.out.push(' ');
                self.expr(i);
                self.out.push(')');
            }
            ExprKind::Member { base, member, arrow } => {
                let _ = write!(self.out, "({} ", if *arrow { "->" } else { "." });
                self.expr(base);
                let n = self.name(*member);
                let _ = write!(self.out, " {n})");
            }
            ExprKind::Cast(t, x) => {
                self.out.push_str("(cast ");
                self.type_name(t);
                self.out.push(' ');
                self.expr(x);
                self.out.push(')');
            }
            ExprKind::SizeofExpr(x) => {
                self.out.push_str("(sizeof ");
                self.expr(x);
                self.out.push(')');
            }
            ExprKind::SizeofType(t) => {
                self.out.push_str("(sizeof-type ");
                self.type_name(t);
                self.out.push(')');
            }
            ExprKind::VaArg(ap, t) => {
                self.out.push_str("(va_arg ");
                self.expr(ap);
                self.out.push(' ');
                self.type_name(t);
                self.out.push(')');
            }
            ExprKind::AlignofType(t) => {
                self.out.push_str("(alignof ");
                self.type_name(t);
                self.out.push(')');
            }
            ExprKind::AlignofExpr(x) => {
                self.out.push_str("(alignof-expr ");
                self.expr(x);
                self.out.push(')');
            }
            ExprKind::Comma(a, b) => {
                self.out.push_str("(, ");
                self.expr(a);
                self.out.push(' ');
                self.expr(b);
                self.out.push(')');
            }
            ExprKind::Elvis(a, b) => {
                self.out.push_str("(?: ");
                self.expr(a);
                self.out.push_str(" _ ");
                self.expr(b);
                self.out.push(')');
            }
            ExprKind::StmtExpr(s) => {
                self.out.push_str("(stmt-expr ");
                self.stmt(s);
                self.out.push(')');
            }
            ExprKind::OffsetOf(t, steps) => {
                self.out.push_str("(offsetof ");
                self.type_name(t);
                for s in steps {
                    match s {
                        OffsetStep::Member(m) => {
                            let n = self.name(*m);
                            let _ = write!(self.out, " .{n}");
                        }
                        OffsetStep::Index(e) => {
                            self.out.push_str(" [");
                            self.expr(e);
                            self.out.push(']');
                        }
                    }
                }
                self.out.push(')');
            }
            ExprKind::TypesCompatible(a, b) => {
                self.out.push_str("(types-compatible ");
                self.type_name(a);
                self.out.push(' ');
                self.type_name(b);
                self.out.push(')');
            }
            ExprKind::LabelAddr(l) => {
                let n = self.name(*l);
                let _ = write!(self.out, "(&& {n})");
            }
            ExprKind::CompoundLiteral(t, l) => {
                self.out.push_str("(compound ");
                self.type_name(t);
                self.out.push(' ');
                self.initializer(&Initializer::List(InitList { items: Vec::new(), span: l.span }));
                // Re-render actual items (avoid moving): simple approach.
                self.out.pop();
                self.out.pop();
                let mut sub = Dumper { out: String::new(), i: self.i };
                for (k, item) in l.items.iter().enumerate() {
                    if k > 0 {
                        sub.out.push_str(", ");
                    }
                    sub.initializer(&item.init);
                }
                let _ = write!(self.out, "{{{}}})", sub.out);
            }
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Expr(None) => self.out.push_str("(;)"),
            StmtKind::Expr(Some(e)) => {
                self.out.push_str("(expr ");
                self.expr(e);
                self.out.push(')');
            }
            StmtKind::Compound(items) => {
                self.out.push('{');
                for (k, it) in items.iter().enumerate() {
                    if k > 0 {
                        self.out.push(' ');
                    }
                    match it {
                        BlockItem::Decl(d) => self.declaration(d),
                        BlockItem::Stmt(s) => self.stmt(s),
                        BlockItem::StaticAssert(_) => self.out.push_str("(static_assert)"),
                        BlockItem::PragmaPack(p) => self.out.push_str(&format!("(pragma-pack {:?})", p.action)),
                    }
                }
                self.out.push('}');
            }
            StmtKind::If { cond, then, els } => {
                self.out.push_str("(if ");
                self.expr(cond);
                self.out.push(' ');
                self.stmt(then);
                if let Some(e) = els {
                    self.out.push(' ');
                    self.stmt(e);
                }
                self.out.push(')');
            }
            StmtKind::While { cond, body } => {
                self.out.push_str("(while ");
                self.expr(cond);
                self.out.push(' ');
                self.stmt(body);
                self.out.push(')');
            }
            StmtKind::DoWhile { body, cond } => {
                self.out.push_str("(do ");
                self.stmt(body);
                self.out.push(' ');
                self.expr(cond);
                self.out.push(')');
            }
            StmtKind::For { init, cond, step, body } => {
                self.out.push_str("(for ");
                match init {
                    None => self.out.push('_'),
                    Some(ForInit::Decl(d)) => self.declaration(d),
                    Some(ForInit::Expr(e)) => self.expr(e),
                }
                self.out.push(' ');
                match cond {
                    None => self.out.push('_'),
                    Some(e) => self.expr(e),
                }
                self.out.push(' ');
                match step {
                    None => self.out.push('_'),
                    Some(e) => self.expr(e),
                }
                self.out.push(' ');
                self.stmt(body);
                self.out.push(')');
            }
            StmtKind::Switch { cond, body } => {
                self.out.push_str("(switch ");
                self.expr(cond);
                self.out.push(' ');
                self.stmt(body);
                self.out.push(')');
            }
            StmtKind::Case { value, end, body } => {
                self.out.push_str("(case ");
                self.expr(value);
                if let Some(end) = end {
                    self.out.push_str(" ... ");
                    self.expr(end);
                }
                self.out.push(' ');
                self.stmt(body);
                self.out.push(')');
            }
            StmtKind::Default(b) => {
                self.out.push_str("(default ");
                self.stmt(b);
                self.out.push(')');
            }
            StmtKind::Return(None) => self.out.push_str("(return)"),
            StmtKind::Return(Some(e)) => {
                self.out.push_str("(return ");
                self.expr(e);
                self.out.push(')');
            }
            StmtKind::Break => self.out.push_str("(break)"),
            StmtKind::Continue => self.out.push_str("(continue)"),
            StmtKind::Goto(l) => {
                let n = self.name(*l);
                let _ = write!(self.out, "(goto {n})");
            }
            StmtKind::GotoIndirect(e) => {
                self.out.push_str("(goto* ");
                self.expr(e);
                self.out.push(')');
            }
            StmtKind::Asm(a) => self.asm(a),
            StmtKind::Label { name, body } => {
                let n = self.name(*name);
                let _ = write!(self.out, "(label {n} ");
                self.stmt(body);
                self.out.push(')');
            }
        }
    }
}

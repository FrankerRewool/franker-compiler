//! Statements.

use crate::hir::{Stmt, StmtKind};
use crate::types::QualType;
use crate::{Breakable, LabelInfo, SResult, Sema, SwitchCtx};
use frc_ast::{self as ast, BlockItem};
use frc_diagnostics::Span;

impl Sema<'_> {
    pub(crate) fn compound_statement(&mut self, s: &ast::Stmt, new_scope: bool) -> SResult<Stmt> {
        let ast::StmtKind::Compound(items) = &s.kind else { unreachable!("compound expected") };
        if new_scope {
            self.push_scope();
        }
        let mark = self.func_ref().cleanups.len();
        let (mut out, _, ok) = self.block_items(items, false);
        // Leaving the block: the cleanups of its variables (§24).
        out.extend(self.cleanup_calls(mark));
        self.func().cleanups.truncate(mark);
        if new_scope {
            self.pop_scope();
        }
        if !ok {
            return Err(crate::SemaError);
        }
        Ok(Stmt { kind: StmtKind::Block(out), span: s.span })
    }

    /// The items of a block in the scope the caller opened. With
    /// `want_value` (a GNU statement expression) a last expression statement
    /// is not discarded but returned as the block's value. The flag is false
    /// when an item had an error (already reported).
    pub(crate) fn block_items(&mut self, items: &[BlockItem], want_value: bool) -> (Vec<Stmt>, Option<crate::hir::Expr>, bool) {
        let mut out = Vec::with_capacity(items.len());
        let mut value = None;
        let mut ok = true;
        for (k, item) in items.iter().enumerate() {
            match item {
                BlockItem::Decl(d) => match self.declaration(d) {
                    Ok(stmts) => out.extend(stmts),
                    Err(_) => ok = false,
                },
                BlockItem::Stmt(ast::Stmt { kind: ast::StmtKind::Expr(Some(e)), .. }) if want_value && k + 1 == items.len() => match self.expr_rvalue(e) {
                    Ok(v) => value = Some(v),
                    Err(_) => ok = false,
                },
                BlockItem::Stmt(st) => match self.statement(st) {
                    Ok(s) => out.push(s),
                    Err(_) => ok = false,
                },
                BlockItem::StaticAssert(sa) => self.static_assert(sa),
                BlockItem::PragmaPack(p) => self.pragma_pack(p),
            }
        }
        (out, value, ok)
    }

    /// GNU `cleanup(f)` on the automatic variable `local` (§24): `f(&local)`
    /// runs whenever the variable leaves its scope.
    pub(crate) fn register_cleanup(&mut self, local: crate::hir::LocalId, ty: crate::types::QualType, f: frc_ast::Ident, span: Span) -> SResult<()> {
        let Some(crate::DeclInfo { kind: crate::DeclKind::Func(func), .. }) = self.lookup(f.name).cloned() else {
            return self.error(f.span, format!("cleanup argument '{}' is not a function", self.name(f.name)));
        };
        let fty = self.module.functions[func.0 as usize].ty.clone();
        if fty.params.len() != 1 {
            return self.error(f.span, format!("cleanup function '{}' must take exactly one argument", self.name(f.name)));
        }
        let var = self.mk(crate::hir::ExprKind::Local(local), ty, span);
        let p = self.types.pointer_to(ty);
        let addr = self.mk(crate::hir::ExprKind::AddrOf(Box::new(var)), crate::types::QualType::new(p), span);
        let arg = self.convert_assign(addr, fty.params[0], "passing")?;
        self.func().local_reads[local.0 as usize] += 1;
        let id = self.func_ref().cleanup_next;
        self.func().cleanup_next += 1;
        self.func().cleanups.push(crate::CleanupVar { id, func, arg, span });
        Ok(())
    }

    /// A `case` / `default` label in the scope of a cleanup variable
    /// declared inside the `switch` body: the jump would skip it.
    fn check_case_cleanups(&mut self, span: Span) -> SResult<()> {
        let f = self.func_ref();
        let k = f.breakables.iter().rposition(|b| *b == Breakable::Switch).expect("switch");
        if f.cleanups.len() > f.breakable_cleanups[k] {
            return self.error(span, "switch jumps into the scope of a variable with 'cleanup'");
        }
        Ok(())
    }

    /// The calls of the cleanups from index `from` on, innermost first.
    pub(crate) fn cleanup_calls(&mut self, from: usize) -> Vec<Stmt> {
        let list: Vec<crate::CleanupVar> = self.func_ref().cleanups[from..].iter().rev().cloned().collect();
        list.into_iter().map(|c| self.cleanup_call(c)).collect()
    }

    fn cleanup_call(&mut self, c: crate::CleanupVar) -> Stmt {
        let fty = self.module.functions[c.func.0 as usize].ty.clone();
        let ft = self.types.function(fty.clone());
        let fref = self.mk(crate::hir::ExprKind::FuncRef(c.func), crate::types::QualType::new(ft), c.span);
        let callee = self.rvalue(fref);
        let ret = fty.ret;
        let call = self.mk(crate::hir::ExprKind::Call { callee: Box::new(callee), args: vec![c.arg], fn_ty: fty }, ret, c.span);
        let call = self.discard(call);
        Self::mk_stmt(StmtKind::Expr(call), c.span)
    }

    /// Replace the `PendingGoto`s of a function body: the cleanups in
    /// scope at the `goto` and not at its label run before the jump; a
    /// jump into the scope of a cleanup variable is an error.
    pub(crate) fn resolve_pending_gotos(&mut self, body: Stmt) -> SResult<Stmt> {
        if self.func_ref().pending_gotos.is_empty() {
            return Ok(body);
        }
        let pending = std::mem::take(&mut self.func().pending_gotos);
        let mut replacements: Vec<(u32, Stmt)> = Vec::new();
        for (id, label, active, span) in pending {
            let at_label = self.func_ref().label_cleanups.get(&label).cloned().unwrap_or_default();
            if at_label.iter().any(|c| !active.iter().any(|a| a.id == *c)) {
                return self.error(span, "jump into the scope of a variable with 'cleanup'");
            }
            let mut stmts: Vec<Stmt> = active.iter().rev().filter(|a| !at_label.contains(&a.id)).cloned().collect::<Vec<_>>().into_iter().map(|c| self.cleanup_call(c)).collect();
            let jump = Self::mk_stmt(StmtKind::Goto(label), span);
            let stmt = if stmts.is_empty() {
                jump
            } else {
                stmts.push(jump);
                Self::mk_stmt(StmtKind::Block(stmts), span)
            };
            replacements.push((id, stmt));
        }
        // The tree keeps its `PendingGoto`s: irgen lowers the replacements
        // from this table (they may sit inside a statement expression, which
        // a walk over the statements would not see).
        self.func().goto_fixups = replacements;
        Ok(body)
    }

    fn mk_stmt(kind: StmtKind, span: Span) -> Stmt {
        Stmt { kind, span }
    }

    pub(crate) fn statement(&mut self, s: &ast::Stmt) -> SResult<Stmt> {
        let span = s.span;
        Ok(match &s.kind {
            ast::StmtKind::Expr(None) => Self::mk_stmt(StmtKind::Nop, span),
            ast::StmtKind::Asm(a) => self.asm_statement(a)?,
            ast::StmtKind::Expr(Some(e)) => {
                let x = self.expr_rvalue(e)?;
                // GNU `warn_unused_result` (§24): gcc warns even through a
                // cast to `void`.
                let mut inner = &x;
                while let crate::hir::ExprKind::Cast(crate::hir::CastKind::ToVoid, i) = &inner.kind {
                    inner = i;
                }
                if let crate::hir::ExprKind::Call { callee, .. } = &inner.kind {
                    if let Some(f) = Self::direct_function(callee) {
                        if self.module.functions[f.0 as usize].sym.warn_unused_result {
                            let name = self.module.functions[f.0 as usize].name.clone();
                            self.warn(e.span, format!("ignoring return value of '{name}' declared with attribute 'warn_unused_result'"));
                        }
                    }
                }
                let x = self.discard(x);
                Self::mk_stmt(StmtKind::Expr(x), span)
            }
            ast::StmtKind::Compound(_) => self.compound_statement(s, true)?,
            ast::StmtKind::If { cond, then, els } => {
                let c = self.condition(cond)?;
                let t = self.statement(then)?;
                let e = match els {
                    Some(e) => Some(Box::new(self.statement(e)?)),
                    None => None,
                };
                Self::mk_stmt(StmtKind::If { cond: c, then: Box::new(t), els: e }, span)
            }
            ast::StmtKind::While { cond, body } => {
                let c = self.condition(cond)?;
                let b = self.loop_body(body)?;
                Self::mk_stmt(StmtKind::While { cond: c, body: Box::new(b) }, span)
            }
            ast::StmtKind::DoWhile { body, cond } => {
                let b = self.loop_body(body)?;
                let c = self.condition(cond)?;
                Self::mk_stmt(StmtKind::DoWhile { body: Box::new(b), cond: c }, span)
            }
            ast::StmtKind::For { init, cond, step, body } => {
                self.push_scope();
                let r = (|| -> SResult<Stmt> {
                    let init = match init {
                        None => None,
                        Some(ast::ForInit::Decl(d)) => {
                            if d.specs.storage.is_some_and(|(s, _)| !matches!(s, ast::StorageClass::Auto | ast::StorageClass::Register)) {
                                return self.error(d.span, "declaration of non-local variable in 'for' loop");
                            }
                            let before = self.func_ref().cleanups.len();
                            let stmts = self.declaration(d)?;
                            if self.func_ref().cleanups.len() > before {
                                return self.unsupported(d.span, "'cleanup' on a variable declared in a 'for' statement");
                            }
                            Some(Box::new(Self::mk_stmt(StmtKind::Block(stmts), d.span)))
                        }
                        Some(ast::ForInit::Expr(e)) => {
                            let x = self.expr_rvalue(e)?;
                            let x = self.discard(x);
                            Some(Box::new(Self::mk_stmt(StmtKind::Expr(x), e.span)))
                        }
                    };
                    let cond = match cond {
                        Some(c) => Some(self.condition(c)?),
                        None => None,
                    };
                    let step = match step {
                        Some(e) => {
                            let x = self.expr_rvalue(e)?;
                            Some(self.discard(x))
                        }
                        None => None,
                    };
                    let b = self.loop_body(body)?;
                    Ok(Self::mk_stmt(StmtKind::For { init, cond, step, body: Box::new(b) }, span))
                })();
                self.pop_scope();
                r?
            }
            ast::StmtKind::Switch { cond, body } => {
                let c = self.expr_rvalue(cond)?;
                if !self.types.is_integer(c.type_id()) {
                    return self.error(cond.span, format!("statement requires expression of integer type ('{}' invalid)", self.type_name(c.ty)));
                }
                let c = self.promote(c);
                let cond_ty: QualType = c.ty;
                self.func().switches.push(SwitchCtx { cond_ty, cases: Vec::new(), case_spans: Vec::new(), ranges: Vec::new(), range_spans: Vec::new(), default: None });
                self.func().breakables.push(Breakable::Switch);
                let mark = self.func_ref().cleanups.len();
                self.func().breakable_cleanups.push(mark);
                let b = self.statement(body);
                self.func().breakable_cleanups.pop();
                self.func().breakables.pop();
                let ctx = self.func().switches.pop().expect("switch ctx");
                let b = b?;
                Self::mk_stmt(StmtKind::Switch { cond: c, cases: ctx.cases, ranges: ctx.ranges, default: ctx.default, body: Box::new(b) }, span)
            }
            ast::StmtKind::Case { value, end, body } => {
                if self.func_ref().switches.is_empty() {
                    return self.error(span, "'case' statement not in switch statement");
                }
                self.check_case_cleanups(span)?;
                let cond_ty = self.func_ref().switches.last().expect("switch").cond_ty;
                let k = self.types.int_kind(cond_ty.ty).expect("integer");
                let case_value = |s: &mut Self, e: &ast::Expr| -> SResult<i64> {
                    let v = s.expr_rvalue(e)?;
                    let v = s.int_const(&v, e.span)?;
                    let wrapped = k.wrap(v);
                    if wrapped != v {
                        s.warn(e.span, "case value is out of range of the switch condition type; it was truncated");
                    }
                    // A switch on an `__int128` (G8): its case values are kept
                    // in 64 bits (irgen first checks that the value fits).
                    let fits64 = if k.is_signed() { i64::try_from(wrapped).is_ok() } else { u64::try_from(wrapped as u128).is_ok() };
                    if k.is_wide() && !fits64 {
                        return s.unsupported(e.span, "a case value beyond 64 bits in a switch on an '__int128'");
                    }
                    Ok(wrapped as i64)
                };
                let lo = case_value(self, value)?;
                let hi = match end {
                    Some(e) => Some(case_value(self, e)?),
                    None => None,
                };
                // Position of a value in the order of the condition's type.
                let signed = k.is_signed();
                let ord = |x: i64| -> i128 { if signed { i128::from(x) } else { i128::from(x as u64) } };
                let end_span = end.as_ref().map_or(value.span, |e| value.span.to(e.span));
                let (first, last) = (ord(lo), ord(hi.unwrap_or(lo)));
                // Every case value and range already seen.
                let sw = self.func_ref().switches.last().expect("switch");
                let seen: Vec<(i128, i128, Span)> = sw
                    .cases
                    .iter()
                    .zip(&sw.case_spans)
                    .map(|((v, _), sp)| (ord(*v), ord(*v), *sp))
                    .chain(sw.ranges.iter().zip(&sw.range_spans).map(|((a, b, _), sp)| (ord(*a), ord(*b), *sp)))
                    .collect();
                if hi.is_some() && first > last {
                    self.warn(end_span, "empty case range specified");
                } else if let Some(&(_, _, prev)) = seen.iter().find(|(a, b, _)| *a <= last && first <= *b) {
                    let msg = if hi.is_some() { "case range overlaps a previous case value".to_string() } else { format!("duplicate case value '{lo}'") };
                    self.diags.report(frc_diagnostics::Diagnostic::error(msg).with_span(end_span).with_note(Some(prev), "previous case defined here"));
                    return Err(crate::SemaError);
                }
                let label = self.func().new_label();
                let sw = self.func().switches.last_mut().expect("switch");
                match hi {
                    // An empty range matches nothing; its label still exists.
                    Some(_) if first > last => {}
                    Some(hi) => {
                        sw.ranges.push((lo, hi, label));
                        sw.range_spans.push(end_span);
                    }
                    None => {
                        sw.cases.push((lo, label));
                        sw.case_spans.push(value.span);
                    }
                }
                let b = self.statement(body)?;
                Self::mk_stmt(StmtKind::Block(vec![Self::mk_stmt(StmtKind::Label(label), value.span), b]), span)
            }
            ast::StmtKind::Default(body) => {
                if self.func_ref().switches.is_empty() {
                    return self.error(span, "'default' statement not in switch statement");
                }
                self.check_case_cleanups(span)?;
                if self.func_ref().switches.last().expect("switch").default.is_some() {
                    return self.error(span, "multiple default labels in one switch");
                }
                let label = self.func().new_label();
                self.func().switches.last_mut().expect("switch").default = Some(label);
                let b = self.statement(body)?;
                Self::mk_stmt(StmtKind::Block(vec![Self::mk_stmt(StmtKind::Label(label), span), b]), span)
            }
            ast::StmtKind::Return(e) => {
                let ret = self.func_ref().ret;
                if self.func_ref().noreturn {
                    self.warn(span, "function declared 'noreturn' has a 'return' statement");
                }
                match e {
                    None => {
                        if !self.types.is_void(ret.ty) {
                            // C11 6.8.6.4p1: constraint violation in a non-void function.
                            return self.error(span, format!("non-void function '{}' should return a value", self.func_ref().name));
                        }
                        let mut stmts = self.cleanup_calls(0);
                        stmts.push(Self::mk_stmt(StmtKind::Return(None), span));
                        Self::mk_stmt(StmtKind::Block(stmts), span)
                    }
                    Some(e) => {
                        let x = self.expr_rvalue(e)?;
                        if self.types.is_void(ret.ty) {
                            if !self.types.is_void(x.type_id()) {
                                return self.error(e.span, format!("void function '{}' should not return a value", self.func_ref().name));
                            }
                            let x = self.discard(x);
                            let mut stmts = vec![Self::mk_stmt(StmtKind::Expr(x), e.span)];
                            stmts.extend(self.cleanup_calls(0));
                            stmts.push(Self::mk_stmt(StmtKind::Return(None), span));
                            Self::mk_stmt(StmtKind::Block(stmts), span)
                        } else {
                            let v = self.convert_assign(x, ret, "returning")?;
                            if self.func_ref().cleanups.is_empty() {
                                Self::mk_stmt(StmtKind::Return(Some(v)), span)
                            } else {
                                // The value first, then the cleanups (§24).
                                let name = self.interner.intern("<return value>");
                                let tmp = self.new_local(name, ret, span);
                                let mut stmts = vec![Self::mk_stmt(StmtKind::LocalInit { local: tmp, init: crate::hir::Initializer::Scalar(v) }, span)];
                                stmts.extend(self.cleanup_calls(0));
                                let read = self.mk(crate::hir::ExprKind::Local(tmp), ret, span);
                                let read = self.rvalue(read);
                                stmts.push(Self::mk_stmt(StmtKind::Return(Some(read)), span));
                                Self::mk_stmt(StmtKind::Block(stmts), span)
                            }
                        }
                    }
                }
            }
            ast::StmtKind::Break => {
                if self.func_ref().breakables.is_empty() {
                    return self.error(span, "'break' statement not in loop or switch statement");
                }
                let mark = *self.func_ref().breakable_cleanups.last().expect("breakable");
                let mut stmts = self.cleanup_calls(mark);
                stmts.push(Self::mk_stmt(StmtKind::Break, span));
                Self::mk_stmt(StmtKind::Block(stmts), span)
            }
            ast::StmtKind::Continue => {
                if !self.func_ref().breakables.contains(&Breakable::Loop) {
                    return self.error(span, "'continue' statement not in loop statement");
                }
                let k = self.func_ref().breakables.iter().rposition(|b| *b == Breakable::Loop).expect("loop");
                let mark = self.func_ref().breakable_cleanups[k];
                let mut stmts = self.cleanup_calls(mark);
                stmts.push(Self::mk_stmt(StmtKind::Continue, span));
                Self::mk_stmt(StmtKind::Block(stmts), span)
            }
            ast::StmtKind::Goto(name) => {
                let id = self.label_ref(name.name, name.span);
                // A backward jump with no cleanup to run or skip is a plain
                // `goto`; any other is resolved when the scope of its label
                // is known (§24): a forward `goto` may jump into the scope
                // of a cleanup variable declared later.
                if self.func_ref().cleanups.is_empty() && self.func_ref().label_cleanups.get(&id).is_some_and(|c| c.is_empty()) {
                    Self::mk_stmt(StmtKind::Goto(id), span)
                } else {
                    let active = self.func_ref().cleanups.clone();
                    let gid = self.func_ref().cleanup_next;
                    self.func().cleanup_next += 1;
                    self.func().pending_gotos.push((gid, id, active, span));
                    Self::mk_stmt(StmtKind::PendingGoto { label: id, id: gid }, span)
                }
            }
            ast::StmtKind::GotoIndirect(e) => {
                // GNU computed goto: see `hir::label_address`.
                let target = self.expr_rvalue(e)?;
                if !self.types.is_pointer(target.type_id()) {
                    return self.error(e.span, format!("incompatible type for argument of indirect 'goto' ('{}' is not a pointer)", self.type_name(target.ty)));
                }
                if !self.func_ref().cleanups.is_empty() {
                    return self.unsupported(span, "a computed 'goto' in the scope of a variable with 'cleanup'");
                }
                Self::mk_stmt(StmtKind::GotoIndirect(target), span)
            }
            ast::StmtKind::Label { name, body } => {
                let id = self.label_ref(name.name, name.span);
                let info = self.func().labels.get_mut(&name.name).expect("just created");
                if let Some(prev) = info.defined {
                    self.diags.report(
                        frc_diagnostics::Diagnostic::error(format!("redefinition of label '{}'", self.name(name.name)))
                            .with_span(name.span)
                            .with_note(Some(prev), "previous definition is here"),
                    );
                    return Err(crate::SemaError);
                }
                info.defined = Some(name.span);
                let chain: Vec<u32> = self.func_ref().cleanups.iter().map(|c| c.id).collect();
                self.func().label_cleanups.insert(id, chain);
                let b = self.statement(body)?;
                Self::mk_stmt(StmtKind::Block(vec![Self::mk_stmt(StmtKind::Label(id), name.span), b]), span)
            }
        })
    }

    pub(crate) fn label_ref(&mut self, name: frc_ast::Symbol, span: Span) -> crate::hir::LabelId {
        if let Some(info) = self.func_ref().labels.get(&name) {
            return info.id;
        }
        let id = self.func().new_label();
        self.func().labels.insert(name, LabelInfo { id, defined: None, first_use: span });
        id
    }

    fn loop_body(&mut self, body: &ast::Stmt) -> SResult<Stmt> {
        self.func().breakables.push(Breakable::Loop);
        let mark = self.func_ref().cleanups.len();
        self.func().breakable_cleanups.push(mark);
        let r = self.statement(body);
        self.func().breakable_cleanups.pop();
        self.func().breakables.pop();
        r
    }
}

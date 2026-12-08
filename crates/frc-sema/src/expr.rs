//! Expression typing and implicit conversions.

use crate::hir::{ArithClass, CastKind, Expr, ExprKind, UnaryOp};
use crate::types::{FuncType, IntKind, QualType, Quals, TypeId, TypeKind};
use crate::{DeclKind, SResult, Sema};
use frc_ast::{self as ast, BinaryOp};
use frc_diagnostics::Span;
use frc_lexer::literal::{Encoding, FloatSuffix, IntBase};

impl Sema<'_> {
    pub(crate) fn mk(&self, kind: ExprKind, ty: QualType, span: Span) -> Expr {
        Expr { kind, ty, span }
    }

    pub(crate) fn int_const(&mut self, e: &Expr, span: Span) -> SResult<i128> {
        match crate::const_eval::eval(e, &self.types) {
            Some(crate::const_eval::ConstValue::Int(v)) if self.types.is_integer(e.type_id()) => Ok(v),
            _ => self.error(span, "expression is not an integer constant expression"),
        }
    }

    pub(crate) fn int_lit(&self, v: u64, ty: TypeId, span: Span) -> Expr {
        Expr { kind: ExprKind::IntConst(v), ty: QualType::new(ty), span }
    }

    pub(crate) fn arith_class(&self, t: TypeId) -> ArithClass {
        match self.types.kind(t) {
            TypeKind::Int(k) => {
                if k.is_signed() {
                    ArithClass::Signed
                } else {
                    ArithClass::Unsigned
                }
            }
            TypeKind::Float(_) => ArithClass::Float,
            TypeKind::Complex(_) => ArithClass::Complex,
            _ => ArithClass::Unsigned,
        }
    }

    /// Analyze an expression and apply lvalue-to-rvalue / decay conversion.
    pub(crate) fn expr_rvalue(&mut self, e: &ast::Expr) -> SResult<Expr> {
        let x = self.expr(e)?;
        Ok(self.rvalue(x))
    }

    /// Convert to an rvalue: arrays and functions decay, lvalues are loaded.
    pub(crate) fn rvalue(&mut self, e: Expr) -> Expr {
        let kind = self.types.kind(e.type_id()).clone();
        match kind {
            TypeKind::Array(elem, _) => {
                let p = self.types.pointer_to(elem);
                let span = e.span;
                self.mk(ExprKind::Decay(Box::new(e)), QualType::new(p), span)
            }
            TypeKind::Function(_) => {
                let p = self.types.pointer_to(e.ty);
                let span = e.span;
                self.mk(ExprKind::Decay(Box::new(e)), QualType::new(p), span)
            }
            // A member of a struct rvalue (`f().x`) is not an lvalue but
            // still has to be read from the temporary.
            _ if e.is_lvalue() || matches!(e.kind, ExprKind::Member { .. }) => {
                let ty = e.ty.unqualified();
                let span = e.span;
                self.mk(ExprKind::Load(Box::new(e)), ty, span)
            }
            _ => e,
        }
    }

    /// Analyze an expression; lvalues are returned as such (not loaded).
    pub(crate) fn expr(&mut self, e: &ast::Expr) -> SResult<Expr> {
        self.stats.expressions_typed += 1;
        let span = e.span;
        match &e.kind {
            ast::ExprKind::IntLit { value, suffix, base, imaginary } => {
                if *imaginary {
                    return self.unsupported(span, "imaginary integer constants (of a GNU complex integer type)");
                }
                let v = *value;
                // C11 6.4.4.1p5: pick the first type that fits.
                let candidates: &[IntKind] = match (suffix.unsigned, suffix.long, *base == IntBase::Decimal) {
                    (false, 0, true) => &[IntKind::Int, IntKind::Long, IntKind::LongLong],
                    (false, 0, false) => &[IntKind::Int, IntKind::UInt, IntKind::Long, IntKind::ULong, IntKind::LongLong, IntKind::ULongLong],
                    (true, 0, _) => &[IntKind::UInt, IntKind::ULong, IntKind::ULongLong],
                    (false, 1, true) => &[IntKind::Long, IntKind::LongLong],
                    (false, 1, false) => &[IntKind::Long, IntKind::ULong, IntKind::LongLong, IntKind::ULongLong],
                    (true, 1, _) => &[IntKind::ULong, IntKind::ULongLong],
                    (false, _, true) => &[IntKind::LongLong],
                    (false, _, false) => &[IntKind::LongLong, IntKind::ULongLong],
                    (true, _, _) => &[IntKind::ULongLong],
                };
                let kind = candidates.iter().copied().find(|k| u128::from(v) <= k.max_value()).unwrap_or_else(|| {
                    // Decimal constant too large for signed types: GCC
                    // extends to unsigned long with a warning.
                    IntKind::ULong
                });
                if !suffix.unsigned && *base == IntBase::Decimal && u128::from(v) > IntKind::LongLong.max_value() {
                    self.warn(span, "integer constant is so large that it is unsigned");
                }
                let ty = self.types.int(kind);
                Ok(self.int_lit(v, ty, span))
            }
            ast::ExprKind::FloatLit { value, suffix, long, imaginary } => {
                let (x, zero) = match suffix {
                    FloatSuffix::L => {
                        let x = long.expect("an L literal has a long double value");
                        let t = QualType::new(self.types.long_double);
                        (self.mk(ExprKind::LongDoubleConst(x), t, span), self.mk(ExprKind::LongDoubleConst(frc_lexer::literal::F80::ZERO), t, span))
                    }
                    _ => {
                        let t = QualType::new(if *suffix == FloatSuffix::F { self.types.float } else { self.types.double });
                        let v = if *suffix == FloatSuffix::F { f64::from(*value as f32) } else { *value };
                        (self.mk(ExprKind::FloatConst(v), t, span), self.mk(ExprKind::FloatConst(0.0), t, span))
                    }
                };
                if !*imaginary {
                    return Ok(x);
                }
                // G13: `yi` is the complex constant `(0, y)` of `y`'s type.
                let k = self.types.float_kind(x.type_id()).expect("a floating type");
                let ty = QualType::new(self.types.complex_of(k));
                Ok(self.mk(ExprKind::MakeComplex(Box::new(zero), Box::new(x)), ty, span))
            }
            ast::ExprKind::CharLit { value, encoding } => {
                if *encoding != Encoding::Narrow {
                    return self.unsupported(span, "wide character constants");
                }
                let ty = self.types.int;
                Ok(self.int_lit(*value as u64, ty, span))
            }
            ast::ExprKind::StrLit(bytes) => {
                let id = self.intern_string(bytes);
                let elem = QualType::new(self.types.char_);
                let ty = self.types.array_of(elem, Some(bytes.len() as u64 + 1));
                Ok(self.mk(ExprKind::StringLit(id), QualType::new(ty), span))
            }
            ast::ExprKind::Ident(id) => {
                let Some(info) = self.lookup(id.name).cloned() else {
                    if let Some(lit) = self.function_name(id.name, span)? {
                        return Ok(lit);
                    }
                    return self.error(span, format!("use of undeclared identifier '{}'", self.name(id.name)));
                };
                match info.kind {
                    DeclKind::Local(l) => self.func().local_reads[l.0 as usize] += 1,
                    DeclKind::Global(g) => {
                        self.count_global_ref(g);
                        let sym = self.module.globals[g.0 as usize].sym.clone();
                        self.check_deprecated(&sym, id.name, span)?;
                    }
                    DeclKind::Func(f) => {
                        self.count_func_ref(f);
                        let sym = self.module.functions[f.0 as usize].sym.clone();
                        self.check_deprecated(&sym, id.name, span)?;
                    }
                    _ => {}
                }
                Ok(match info.kind {
                    DeclKind::Local(l) => self.mk(ExprKind::Local(l), info.ty, span),
                    DeclKind::Global(g) => {
                        // Type may have been completed since declaration.
                        let ty = self.module.globals[g.0 as usize].ty;
                        self.mk(ExprKind::Global(g), ty, span)
                    }
                    DeclKind::Func(f) => {
                        let fty = self.module.functions[f.0 as usize].ty.clone();
                        let t = self.types.function(fty);
                        self.mk(ExprKind::FuncRef(f), QualType::new(t), span)
                    }
                    // `int`, or the enumerated type (gcc, C23: `enum_spec`).
                    DeclKind::EnumConst(v) => self.int_lit(v as u64, info.ty.ty, span),
                    DeclKind::Typedef => return self.error(span, format!("unexpected type name '{}'", self.name(id.name))),
                })
            }
            ast::ExprKind::Unary(op, operand) => self.unary(*op, operand, span),
            ast::ExprKind::Binary(op, l, r) => self.binary(*op, l, r, span),
            ast::ExprKind::Assign(op, l, r) => self.assign(*op, l, r, span),
            ast::ExprKind::Cond(c, a, b) => self.conditional(c, a, b, span),
            ast::ExprKind::Call(callee, args) => self.call(callee, args, span),
            ast::ExprKind::Index(base, idx) => self.index(base, idx, span),
            ast::ExprKind::Member { base, member, arrow } => self.member(base, *member, *arrow, span),
            ast::ExprKind::Cast(tn, operand) => {
                let target = self.type_name_type(tn)?;
                let x = self.expr_rvalue(operand)?;
                self.explicit_cast(x, target, span)
            }
            ast::ExprKind::SizeofExpr(x) => {
                // Not evaluated: only the type matters. Arrays do not decay.
                let before = self.stats.expressions_typed;
                let inner = self.expr(x)?;
                self.stats.expressions_typed = before;
                if inner.bitfield().is_some() {
                    return self.error(span, "invalid application of 'sizeof' to a bit-field");
                }
                self.sizeof_type(inner.ty, x.span, span)
            }
            ast::ExprKind::VaArg(ap, tn) => {
                let ap = self.va_list_pointer(ap)?;
                let t = self.type_name_type(tn)?;
                if self.types.is_array(t.ty) || self.types.is_function(t.ty) || self.types.is_void(t.ty) || !self.types.is_complete(t.ty) {
                    return self.error(tn.span, format!("second argument to 'va_arg' is of type '{}', not a complete object type", self.type_name(t)));
                }
                self.check_arg_by_value(t, tn.span)?;
                Ok(self.mk(ExprKind::VaArg(Box::new(ap)), t.unqualified(), span))
            }
            ast::ExprKind::SizeofType(tn) => {
                let t = self.type_name_type(tn)?;
                self.sizeof_type(t, tn.span, span)
            }
            ast::ExprKind::AlignofType(tn) => {
                let t = self.type_name_type(tn)?;
                match self.types.size_align(t.ty) {
                    Some((_, a)) => {
                        let ul = self.types.ulong;
                        Ok(self.int_lit(a, ul, span))
                    }
                    None => self.error(tn.span, format!("invalid application of '_Alignof' to incomplete type '{}'", self.type_name(t))),
                }
            }
            ast::ExprKind::AlignofExpr(x) => {
                // As `sizeof`: not evaluated, arrays do not decay; the
                // alignment of the type (gcc: also of a declared object).
                let before = self.stats.expressions_typed;
                let inner = self.expr(x)?;
                self.stats.expressions_typed = before;
                if inner.bitfield().is_some() {
                    return self.error(span, "invalid application of '__alignof' to a bit-field");
                }
                // A declared object: its declared alignment (gcc).
                let declared = match inner.kind {
                    ExprKind::Global(g) => self.module.globals[g.0 as usize].align,
                    ExprKind::Local(l) if self.in_function() => self.func_ref().locals[l.0 as usize].align,
                    _ => 0,
                };
                match self.types.size_align(inner.ty.ty) {
                    Some((_, a)) => {
                        let ul = self.types.ulong;
                        Ok(self.int_lit(a.max(declared), ul, span))
                    }
                    None => self.error(x.span, format!("invalid application of '__alignof' to incomplete type '{}'", self.type_name(inner.ty))),
                }
            }
            ast::ExprKind::Comma(a, b) => {
                let a = self.expr_rvalue(a)?;
                let a = self.discard(a);
                let b = self.expr_rvalue(b)?;
                let ty = b.ty;
                Ok(self.mk(ExprKind::Comma(Box::new(a), Box::new(b)), ty, span))
            }
            ast::ExprKind::CompoundLiteral(tn, list) => self.compound_literal(tn, list, span),
            ast::ExprKind::Elvis(a, b) => self.elvis(a, b, span),
            ast::ExprKind::StmtExpr(s) => self.stmt_expr(s, span),
            ast::ExprKind::LabelAddr(l) => self.label_address_expr(*l, span),
            ast::ExprKind::OffsetOf(tn, steps) => self.offset_of(tn, steps, span),
            ast::ExprKind::TypesCompatible(a, b) => self.types_compatible(a, b, span),
        }
    }

    /// `(T){ ... }`: an unnamed object. At block scope it is an automatic
    /// object initialized every time the expression is evaluated; at file
    /// scope it has static storage and a constant initializer.
    fn compound_literal(&mut self, tn: &ast::TypeName, list: &ast::InitList, span: Span) -> SResult<Expr> {
        let ty = self.type_name_type(tn)?;
        if self.types.is_function(ty.ty) {
            return self.error(tn.span, "compound literal has function type");
        }
        // `T[]` is completed by the initializer; anything else must be complete.
        if !matches!(self.types.kind(ty.ty), TypeKind::Array(_, None)) && !self.types.is_complete(ty.ty) {
            return self.error(tn.span, format!("compound literal has incomplete type '{}'", self.type_name(ty)));
        }
        let is_static = !self.in_function();
        let (init, ty) = self.initializer_list_for(ty, list, is_static)?;
        if is_static {
            let g = self.new_static_object(ty, init, span);
            return Ok(self.mk(ExprKind::Global(g), ty, span));
        }
        let sym = self.interner.intern("<compound literal>");
        let local = self.new_local(sym, ty, span);
        Ok(self.mk(ExprKind::CompoundLiteral { local, init: Box::new(init) }, ty, span))
    }

    /// The size one step of pointer arithmetic on a pointer to `t` moves.
    /// GNU C gives `void` and function types the size 1 (so `void *` and
    /// function pointers can be added to and subtracted); `None` for an
    /// incomplete type.
    pub(crate) fn pointee_size(&self, t: QualType) -> Option<u64> {
        if self.types.is_void(t.ty) || self.types.is_function(t.ty) {
            return Some(1);
        }
        self.types.size_of(t.ty)
    }

    fn sizeof_type(&mut self, t: QualType, operand_span: Span, span: Span) -> SResult<Expr> {
        // GNU: `sizeof(void)` and the size of a function are 1.
        if self.types.is_function(t.ty) || self.types.is_void(t.ty) {
            let ul = self.types.ulong;
            return Ok(self.int_lit(1, ul, span));
        }
        match self.types.size_of(t.ty) {
            Some(s) => {
                let ul = self.types.ulong;
                Ok(self.int_lit(s, ul, span))
            }
            None => self.error(operand_span, format!("invalid application of 'sizeof' to incomplete type '{}'", self.type_name(t))),
        }
    }

    pub(crate) fn type_name_type(&mut self, tn: &ast::TypeName) -> SResult<QualType> {
        let base = self.type_from_specs(&tn.specs)?;
        self.no_alignas(&tn.specs, "a type name")?;
        let a = self.gnu_attributes(tn.specs.attrs.iter().chain(&tn.declarator.attrs), crate::attrs::AttrPlace::TypeName)?;
        let ty = self.declarator_type(base, &tn.declarator)?;
        let eb = self.enum_base(&tn.specs, &tn.declarator.derived);
        self.with_mode(ty, &a, eb)
    }

    /// Wrap an rvalue whose value is unused (expression statements, comma).
    pub(crate) fn discard(&mut self, e: Expr) -> Expr {
        if self.types.is_void(e.type_id()) {
            return e;
        }
        let span = e.span;
        let void = QualType::new(self.types.void);
        self.mk(ExprKind::Cast(CastKind::ToVoid, Box::new(e)), void, span)
    }

    // --- conversions ------------------------------------------------------------

    /// Insert a cast node from `e`'s type to `target` (both scalar). No-op
    /// when the types are identical.
    pub(crate) fn cast_to(&mut self, e: Expr, target: QualType) -> Expr {
        let from = e.type_id();
        let to = target.ty;
        if from == to {
            return Expr { kind: e.kind, ty: target, span: e.span };
        }
        let kind = match (self.types.kind(from).clone(), self.types.kind(to).clone()) {
            (_, TypeKind::Void) => CastKind::ToVoid,
            (_, TypeKind::Int(IntKind::Bool)) => CastKind::ToBool,
            (TypeKind::Complex(_), TypeKind::Complex(_)) => CastKind::ComplexToComplex,
            (TypeKind::Int(_) | TypeKind::Float(_), TypeKind::Complex(_)) => CastKind::RealToComplex,
            (TypeKind::Complex(_), TypeKind::Int(_) | TypeKind::Float(_)) => CastKind::ComplexToReal,
            (TypeKind::Int(_), TypeKind::Int(_)) => CastKind::IntToInt,
            (TypeKind::Int(_), TypeKind::Float(_)) => CastKind::IntToFloat,
            (TypeKind::Float(_), TypeKind::Int(_)) => CastKind::FloatToInt,
            (TypeKind::Float(_), TypeKind::Float(_)) => CastKind::FloatToFloat,
            (TypeKind::Pointer(_), TypeKind::Int(_)) => CastKind::PtrToInt,
            (TypeKind::Int(_), TypeKind::Pointer(_)) => CastKind::IntToPtr,
            (TypeKind::Pointer(_), TypeKind::Pointer(_)) => CastKind::PtrToPtr,
            _ => unreachable!("cast_to called with non-scalar types"),
        };
        let span = e.span;
        self.mk(ExprKind::Cast(kind, Box::new(e)), target, span)
    }

    fn is_null_pointer_constant(&self, e: &Expr) -> bool {
        if self.types.is_integer(e.type_id()) {
            return matches!(crate::const_eval::eval(e, &self.types), Some(crate::const_eval::ConstValue::Int(0)));
        }
        // (void *)0
        if let (TypeKind::Pointer(p), ExprKind::Cast(CastKind::IntToPtr, inner)) = (self.types.kind(e.type_id()), &e.kind) {
            return self.types.is_void(p.ty) && matches!(crate::const_eval::eval(inner, &self.types), Some(crate::const_eval::ConstValue::Int(0)));
        }
        false
    }

    /// Implicit conversion of an rvalue to `target` as in assignment
    /// (C11 6.5.16.1). `what` names the context for diagnostics.
    pub(crate) fn convert_assign(&mut self, e: Expr, target: QualType, what: &str) -> SResult<Expr> {
        let from = e.type_id();
        let to = target.ty;
        let span = e.span;
        // (A typedef variant, §35, has its main variant's representation.)
        if from == to || self.types.main_variant(from) == self.types.main_variant(to) {
            return Ok(Expr { kind: e.kind, ty: target.unqualified(), span });
        }
        let fk = self.types.kind(from).clone();
        let tk = self.types.kind(to).clone();
        match (&fk, &tk) {
            (TypeKind::Int(_) | TypeKind::Float(_) | TypeKind::Complex(_), TypeKind::Int(_) | TypeKind::Float(_) | TypeKind::Complex(_)) => {
                if self.lints.conversions && !self.types.is_complex(from) && !self.types.is_complex(to) {
                    self.lint_conversion(&e, target);
                }
                Ok(self.cast_to(e, target.unqualified()))
            }
            (TypeKind::Int(_), TypeKind::Pointer(_)) => {
                if !self.is_null_pointer_constant(&e) {
                    self.warn(span, format!("incompatible integer to pointer conversion {what} '{}' from '{}'", self.type_name(target), self.type_name(e.ty)));
                }
                Ok(self.cast_to(e, target.unqualified()))
            }
            (TypeKind::Pointer(_), TypeKind::Int(IntKind::Bool)) => Ok(self.cast_to(e, target.unqualified())),
            (TypeKind::Pointer(_), TypeKind::Int(_)) => {
                self.warn(span, format!("incompatible pointer to integer conversion {what} '{}' from '{}'", self.type_name(target), self.type_name(e.ty)));
                Ok(self.cast_to(e, target.unqualified()))
            }
            (TypeKind::Pointer(a), TypeKind::Pointer(b)) => {
                // `a` is the source's pointee, `b` the target's. As gcc's
                // `convert_for_assignment` does: `void *` converts to and
                // from every pointer. ISO C has no conversion between it
                // and a pointer to function, but gcc says so only under
                // `-Wpedantic` (never for a null pointer constant). Const
                // and volatile mean something else for a function, so
                // there is no "discards qualifiers" when either side
                // points to one; a qualified function may be used where an
                // unqualified one is wanted, not the other way round
                // (measured, gcc 15.2; docs/COMPAT_AUDIT.md §34).
                let ok = self.types.is_void(a.ty) || self.types.is_void(b.ty) || self.types.compatible(a.ty, b.ty);
                let (fa, fb) = (self.types.is_function(a.ty), self.types.is_function(b.ty));
                if !ok {
                    self.warn(span, format!("incompatible pointer types {what} '{}' from '{}'", self.type_name(target), self.type_name(e.ty)));
                } else if !fa && !fb && !b.quals.includes(a.quals) {
                    self.warn(span, format!("{what} '{}' from '{}' discards qualifiers", self.type_name(target), self.type_name(e.ty)));
                } else if fb && !a.quals.includes(b.quals) {
                    self.warn(span, format!("{what} '{}' from '{}' makes a qualified function pointer from an unqualified one", self.type_name(target), self.type_name(e.ty)));
                }
                Ok(self.cast_to(e, target.unqualified()))
            }
            (TypeKind::Record(_), TypeKind::Record(_)) if from == to => Ok(e),
            (_, TypeKind::Void) => Ok(self.cast_to(e, target.unqualified())),
            _ => self.error(span, format!("incompatible types {what} '{}' from '{}'", self.type_name(target), self.type_name(e.ty))),
        }
    }

    /// `-Wconversion`-style lint for an implicit arithmetic conversion.
    fn lint_conversion(&mut self, e: &Expr, target: QualType) {
        let (from, to) = (e.type_id(), target.ty);
        let konst = crate::const_eval::eval(e, &self.types);
        let (fname, tname) = (self.type_name(e.ty.unqualified()), self.type_name(target.unqualified()));
        match (self.types.kind(from).clone(), self.types.kind(to).clone()) {
            (_, TypeKind::Int(IntKind::Bool)) => {}
            (TypeKind::Int(fk), TypeKind::Int(tk)) => {
                if let Some(crate::const_eval::ConstValue::Int(v)) = konst {
                    if tk.wrap(v) != v {
                        if v < 0 && !tk.is_signed() {
                            self.lint(e.span, "W0302", format!("implicit conversion changes signedness: negative constant {v} to '{tname}'"));
                        } else {
                            self.lint(e.span, "W0301", format!("implicit conversion of constant {v} to '{tname}' changes its value to {}", tk.wrap(v)));
                        }
                    }
                    return;
                }
                // A bit-field narrower than the target is safe.
                let src_bits = e.bitfield().map_or(fk.bits(), |b| b.width);
                if src_bits > tk.bits() || (src_bits == tk.bits() && fk.size() > tk.size()) {
                    self.lint(e.span, "W0301", format!("implicit conversion loses integer precision: '{fname}' to '{tname}'"));
                }
            }
            (TypeKind::Float(_), TypeKind::Int(tk)) => {
                if let Some(crate::const_eval::ConstValue::Float(x)) = konst {
                    if x.fract() == 0.0 && x >= tk.min_value() as f64 && x <= tk.max_value() as f64 {
                        return;
                    }
                }
                if let Some(crate::const_eval::ConstValue::LongDouble(x)) = konst {
                    // An integer in range converts exactly.
                    if let Some(t) = x.to_i128_trunc() {
                        if frc_lexer::literal::F80::from_i128(t) == x && t >= tk.min_value() && u128::try_from(t).map_or(true, |u| u <= tk.max_value()) {
                            return;
                        }
                    }
                }
                self.lint(e.span, "W0303", format!("implicit conversion from '{fname}' to '{tname}' may lose the fractional part or overflow"));
            }
            (TypeKind::Float(fk), TypeKind::Float(tk)) if fk.size() > tk.size() => {
                if let Some(crate::const_eval::ConstValue::Float(x)) = konst {
                    if f64::from(x as f32) == x || x.is_nan() {
                        return;
                    }
                }
                if let Some(crate::const_eval::ConstValue::LongDouble(x)) = konst {
                    // Exactly representable in the narrower type.
                    use frc_lexer::literal::F80;
                    let exact = if tk == crate::types::FloatKind::Float { F80::from_f32(x.to_f32()) == x } else { F80::from_f64(x.to_f64()) == x };
                    if exact || x.is_nan() {
                        return;
                    }
                }
                self.lint(e.span, "W0304", format!("implicit conversion loses floating-point precision: '{fname}' to '{tname}'"));
            }
            _ => {}
        }
    }

    fn explicit_cast(&mut self, e: Expr, target: QualType, span: Span) -> SResult<Expr> {
        if self.types.is_void(target.ty) {
            let t = QualType::new(self.types.void);
            return Ok(self.mk(ExprKind::Cast(CastKind::ToVoid, Box::new(e)), t, span));
        }
        if self.types.is_union(target.ty) {
            return self.cast_to_union(e, target, span);
        }
        if !self.types.is_scalar(target.ty) {
            return self.error(span, format!("cannot cast to non-scalar type '{}'", self.type_name(target)));
        }
        if !self.types.is_scalar(e.type_id()) {
            return self.error(span, format!("operand of type '{}' cannot be cast to '{}'", self.type_name(e.ty), self.type_name(target)));
        }
        if self.types.is_float(e.type_id()) && self.types.is_pointer(target.ty) || self.types.is_pointer(e.type_id()) && self.types.is_float(target.ty) {
            return self.error(span, "cannot cast between pointer and floating-point types");
        }
        if self.types.is_complex(e.type_id()) && self.types.is_pointer(target.ty) || self.types.is_pointer(e.type_id()) && self.types.is_complex(target.ty) {
            return self.error(span, "cannot cast between pointer and complex types");
        }
        // A cast yields a plain value: a bit-field cast to its own type must
        // stop being a bit-field (it no longer promotes like one).
        let was_bitfield = e.bitfield().is_some();
        let mut c = self.cast_to(e, target.unqualified());
        if was_bitfield && c.bitfield().is_some() {
            let ty = c.ty;
            c = self.mk(ExprKind::Cast(CastKind::IntToInt, Box::new(c)), ty, span);
        }
        c.span = span;
        Ok(c)
    }

    /// GNU cast to a union type: `(union U) x` where `x` has the type of one
    /// of the members (qualifiers aside) is a union value holding `x` in that
    /// member — what `(union U){ x }` is. A union cast to its own type is the
    /// value itself. The remaining bytes of the union are zero.
    fn cast_to_union(&mut self, e: Expr, target: QualType, span: Span) -> SResult<Expr> {
        let want = target.ty;
        if self.types.main_variant(e.type_id()) == self.types.main_variant(want) {
            let mut e = e;
            e.ty = target.unqualified();
            return Ok(e);
        }
        let TypeKind::Record(r) = self.types.kind(want).clone() else { unreachable!("is_union") };
        let Some(fields) = self.types.record(r).fields.clone() else {
            return self.error(span, format!("cast to incomplete type '{}'", self.type_name(target)));
        };
        let et = e.type_id();
        let Some(f) = fields.iter().find(|f| f.name.is_some() && f.bit.is_none() && (f.ty.ty == et || self.types.compatible(f.ty.ty, et))).cloned() else {
            return self.error(span, format!("cast to union type from type '{}' not present in union", self.type_name(e.ty)));
        };
        if !self.in_function() {
            return self.unsupported(span, "a cast to a union type outside a function");
        }
        let v = self.convert_assign(e, f.ty, "casting")?;
        let init = crate::hir::Initializer::Fields(vec![crate::hir::FieldInit { offset: f.offset, ty: f.ty, init: crate::hir::Initializer::Scalar(v), bit: None }]);
        let sym = self.interner.intern("<union cast>");
        let ty = target.unqualified();
        let local = self.new_local(sym, ty, span);
        let lit = self.mk(ExprKind::CompoundLiteral { local, init: Box::new(init) }, ty, span);
        Ok(self.rvalue(lit))
    }

    /// Integer promotion of an rvalue.
    pub(crate) fn promote(&mut self, e: Expr) -> Expr {
        // A bit-field promotes to int if int can represent all its values,
        // else to unsigned int (C11 6.3.1.1p2; GCC applies this to every
        // bit-field type narrower than int).
        if let (Some(bf), TypeKind::Int(k)) = (e.bitfield(), self.types.kind(e.type_id()).clone()) {
            let target = if bf.width < 32 || (bf.width == 32 && bf.signed) {
                Some(self.types.int)
            } else if bf.width == 32 && k.rank() <= IntKind::Int.rank() {
                Some(self.types.uint)
            } else {
                None
            };
            if let Some(t) = target {
                if t != e.type_id() {
                    return self.cast_to(e, QualType::new(t));
                }
                return e;
            }
        }
        if let TypeKind::Int(k) = self.types.kind(e.type_id()).clone() {
            let p = self.types.promote_int(k);
            if p != k {
                let t = self.types.int(p);
                return self.cast_to(e, QualType::new(t));
            }
        }
        e
    }

    /// Default argument promotions (variadic / unprototyped calls).
    fn default_promote(&mut self, e: Expr) -> Expr {
        if self.types.kind(e.type_id()) == &TypeKind::Float(crate::types::FloatKind::Float) {
            let d = QualType::new(self.types.double);
            return self.cast_to(e, d);
        }
        self.promote(e)
    }

    /// Convert a scalar rvalue to a `_Bool` condition value.
    pub(crate) fn condition(&mut self, e: &ast::Expr) -> SResult<Expr> {
        let x = self.expr_rvalue(e)?;
        if !self.types.is_scalar(x.type_id()) {
            return self.error(e.span, format!("statement requires expression of scalar type ('{}' invalid)", self.type_name(x.ty)));
        }
        let b = QualType::new(self.types.bool_);
        Ok(self.cast_to(x, b))
    }

    fn arith_binary_operands(&mut self, l: Expr, r: Expr) -> (Expr, Expr, QualType) {
        // Promote first so bit-field operands get their promoted type.
        let l = if l.bitfield().is_some() { self.promote(l) } else { l };
        let r = if r.bitfield().is_some() { self.promote(r) } else { r };
        let common = self.types.usual_arithmetic(l.type_id(), r.type_id());
        let ct = QualType::new(common);
        (self.cast_to(l, ct), self.cast_to(r, ct), ct)
    }

    /// The operands of the arithmetic operator `op` when one of them is
    /// complex (G13), as gcc's `build_binary_op` converts them: the result
    /// is the common (complex) type; a real operand of `+`, `-`, `*`, or a
    /// real divisor, only gets the corresponding real type (the operation
    /// is then done on parts, `ArithClass::Complex`); a real dividend is
    /// made complex.
    fn complex_operands(&mut self, op: BinaryOp, l: Expr, r: Expr) -> (Expr, Expr, QualType) {
        let l = if l.bitfield().is_some() { self.promote(l) } else { l };
        let r = if r.bitfield().is_some() { self.promote(r) } else { r };
        let ct = QualType::new(self.types.usual_arithmetic(l.type_id(), r.type_id()));
        let real = QualType::new(self.types.real_type_of(ct.ty));
        let keeps_real = |is_lhs: bool| match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => true,
            BinaryOp::Div => !is_lhs,
            _ => false,
        };
        let (lt, rt) = (l.type_id(), r.type_id());
        let l = if self.types.is_real(lt) && keeps_real(true) { self.cast_to(l, real) } else { self.cast_to(l, ct) };
        let r = if self.types.is_real(rt) && keeps_real(false) { self.cast_to(r, real) } else { self.cast_to(r, ct) };
        (l, r, ct)
    }

    // --- operators ----------------------------------------------------------------

    fn unary(&mut self, op: ast::UnaryOp, operand: &ast::Expr, span: Span) -> SResult<Expr> {
        use ast::UnaryOp as U;
        match op {
            U::Plus | U::Neg => {
                let x = self.expr_rvalue(operand)?;
                if !self.types.is_arithmetic(x.type_id()) {
                    return self.error(span, format!("invalid argument type '{}' to unary expression", self.type_name(x.ty)));
                }
                let x = self.promote(x);
                if op == U::Plus {
                    return Ok(x);
                }
                let ty = x.ty;
                Ok(self.mk(ExprKind::Unary(UnaryOp::Neg, Box::new(x)), ty, span))
            }
            U::BitNot => {
                let x = self.expr_rvalue(operand)?;
                // GNU: `~z` is the conjugate of a complex `z` (G13).
                if self.types.is_complex(x.type_id()) {
                    let ty = x.ty;
                    return Ok(self.mk(ExprKind::Unary(UnaryOp::BitNot, Box::new(x)), ty, span));
                }
                if !self.types.is_integer(x.type_id()) {
                    return self.error(span, format!("invalid argument type '{}' to unary expression", self.type_name(x.ty)));
                }
                let x = self.promote(x);
                let ty = x.ty;
                Ok(self.mk(ExprKind::Unary(UnaryOp::BitNot, Box::new(x)), ty, span))
            }
            U::Not => {
                let x = self.expr_rvalue(operand)?;
                if !self.types.is_scalar(x.type_id()) {
                    return self.error(span, format!("invalid argument type '{}' to unary expression", self.type_name(x.ty)));
                }
                let int = QualType::new(self.types.int);
                Ok(self.mk(ExprKind::Unary(UnaryOp::Not, Box::new(x)), int, span))
            }
            U::Deref => {
                let x = self.expr_rvalue(operand)?;
                let Some(pointee) = self.types.pointee(x.type_id()) else {
                    return self.error(span, format!("indirection requires pointer operand ('{}' invalid)", self.type_name(x.ty)));
                };
                if self.types.is_function(pointee.ty) {
                    // `*fp` is a function designator; keep the pointer.
                    return Ok(x);
                }
                if self.types.is_void(pointee.ty) {
                    return self.error(span, "dereferencing 'void *' pointer");
                }
                Ok(self.mk(ExprKind::Deref(Box::new(x)), pointee, span))
            }
            U::AddrOf => {
                let x = self.expr(operand)?;
                if self.types.is_function(x.type_id()) {
                    let p = self.types.pointer_to(x.ty);
                    return Ok(self.mk(ExprKind::Decay(Box::new(x)), QualType::new(p), span));
                }
                // `&*fp`: `*fp` on a function pointer yields the pointer itself.
                if matches!(operand.kind, ast::ExprKind::Unary(U::Deref, _)) && self.types.pointee(x.type_id()).is_some_and(|p| self.types.is_function(p.ty)) {
                    return Ok(x);
                }
                if !x.is_lvalue() {
                    return self.error(span, "cannot take the address of an rvalue");
                }
                if x.bitfield().is_some() {
                    return self.error(span, "address of bit-field requested");
                }
                // C11 6.5.3.2p1 (gcc's wording).
                if let Some(l) = self.register_local_of(&x) {
                    let n = self.func_ref().locals[l.0 as usize].display_name.clone();
                    return self.error(span, format!("address of register variable '{n}' requested"));
                }
                // &*p == p, &a[i] == a + i: fold trivially.
                if let ExprKind::Deref(inner) = x.kind {
                    return Ok(*inner);
                }
                let p = self.types.pointer_to(x.ty);
                Ok(self.mk(ExprKind::AddrOf(Box::new(x)), QualType::new(p), span))
            }
            U::Real | U::Imag => {
                let x = self.expr(operand)?;
                self.real_imag(x, op == U::Imag, span)
            }
            U::PreInc | U::PreDec | U::PostInc | U::PostDec => {
                let place = self.expr(operand)?;
                self.check_modifiable(&place, span)?;
                let elem_size = if let Some(p) = self.types.pointee(place.type_id()) {
                    match self.pointee_size(p) {
                        Some(s) => s,
                        None => return self.error(span, format!("arithmetic on a pointer to an incomplete type '{}'", self.type_name(p))),
                    }
                } else if self.types.is_arithmetic(place.type_id()) {
                    1
                } else {
                    return self.error(span, format!("cannot increment value of type '{}'", self.type_name(place.ty)));
                };
                let ty = place.ty.unqualified();
                Ok(self.mk(
                    ExprKind::IncDec {
                        place: Box::new(place),
                        is_inc: matches!(op, U::PreInc | U::PostInc),
                        is_pre: matches!(op, U::PreInc | U::PreDec),
                        elem_size,
                    },
                    ty,
                    span,
                ))
            }
        }
    }

    /// GNU `__real__ x` / `__imag__ x` (G13) of the analyzed operand `x`
    /// (not loaded). Of a complex `x`: its part, a member of the complex
    /// object at offset 0 or the part's size (an lvalue when `x` is one, as
    /// in gcc: `__imag__ z = 1` and `&__real__ z` work). Of an integer or
    /// real floating `x`: `x` itself, and a zero of its type after `x` is
    /// evaluated (gcc's `build_unary_op`).
    pub(crate) fn real_imag(&mut self, x: Expr, imag: bool, span: Span) -> SResult<Expr> {
        let t = x.type_id();
        if let Some(k) = self.types.complex_kind(t) {
            let part = QualType { ty: self.types.float_of(k), quals: x.ty.quals };
            let offset = if imag { k.size() } else { 0 };
            return Ok(self.mk(ExprKind::Member { base: Box::new(x), offset, bit: None }, part, span));
        }
        if !self.types.is_real(t) {
            let what = if imag { "__imag__" } else { "__real__" };
            return self.error(span, format!("wrong type argument to {what} ('{}')", self.type_name(x.ty)));
        }
        if !imag {
            return Ok(x);
        }
        let x = self.rvalue(x);
        let ty = x.ty.unqualified();
        let zero = match self.types.float_kind(ty.ty) {
            Some(crate::types::FloatKind::LongDouble) => self.mk(ExprKind::LongDoubleConst(frc_lexer::literal::F80::ZERO), ty, span),
            Some(_) => self.mk(ExprKind::FloatConst(0.0), ty, span),
            None => self.int_lit(0, ty.ty, span),
        };
        let x = self.discard(x);
        Ok(self.mk(ExprKind::Comma(Box::new(x), Box::new(zero)), ty, span))
    }

    /// `creal(z)`, `cimag(z)`, `conj(z)` (G13; the builtins and the C
    /// library functions gcc treats as builtins) of the complex rvalue `z`.
    pub(crate) fn complex_part_value(&mut self, part: frc_lexer::builtins::ComplexPart, z: Expr, span: Span) -> SResult<Expr> {
        use frc_lexer::builtins::ComplexPart;
        match part {
            ComplexPart::Real | ComplexPart::Imag => {
                let m = self.real_imag(z, part == ComplexPart::Imag, span)?;
                Ok(self.rvalue(m))
            }
            ComplexPart::Conj => {
                let ty = z.ty;
                Ok(self.mk(ExprKind::Unary(UnaryOp::BitNot, Box::new(z)), ty, span))
            }
        }
    }

    fn check_modifiable(&mut self, place: &Expr, span: Span) -> SResult<()> {
        if !place.is_lvalue() || matches!(place.kind, ExprKind::StringLit(_)) {
            return self.error(span, "expression is not assignable");
        }
        if self.types.is_array(place.type_id()) {
            return self.error(span, "array type is not assignable");
        }
        if place.ty.quals.is_const {
            return self.error(span, format!("cannot assign to a variable with const-qualified type '{}'", self.type_name(place.ty)));
        }
        if !self.types.is_complete(place.type_id()) {
            return self.error(span, format!("incomplete type '{}' is not assignable", self.type_name(place.ty)));
        }
        if self.has_const_member(place.type_id()) {
            return self.error(span, "cannot assign to a struct with a const-qualified member");
        }
        Ok(())
    }

    /// Does an aggregate type contain a const-qualified member (recursively)?
    fn has_const_member(&self, t: TypeId) -> bool {
        match self.types.kind(t) {
            TypeKind::Record(r) => self
                .types
                .record(*r)
                .fields
                .as_ref()
                .is_some_and(|fs| fs.iter().any(|f| f.ty.quals.is_const || self.has_const_member(f.ty.ty))),
            TypeKind::Array(e, _) => e.quals.is_const || self.has_const_member(e.ty),
            _ => false,
        }
    }

    fn binary(&mut self, op: BinaryOp, l: &ast::Expr, r: &ast::Expr, span: Span) -> SResult<Expr> {
        if matches!(op, BinaryOp::LogAnd | BinaryOp::LogOr) {
            let a = self.condition(l)?;
            let b = self.condition(r)?;
            let int = QualType::new(self.types.int);
            let kind = if op == BinaryOp::LogAnd { ExprKind::LogAnd(Box::new(a), Box::new(b)) } else { ExprKind::LogOr(Box::new(a), Box::new(b)) };
            return Ok(self.mk(kind, int, span));
        }
        let a = self.expr_rvalue(l)?;
        let b = self.expr_rvalue(r)?;
        self.binary_values(op, a, b, span)
    }

    /// Binary operator on already-converted rvalues.
    pub(crate) fn binary_values(&mut self, op: BinaryOp, a: Expr, b: Expr, span: Span) -> SResult<Expr> {
        let (ta, tb) = (a.type_id(), b.type_id());
        let both_arith = self.types.is_arithmetic(ta) && self.types.is_arithmetic(tb);
        let any_complex = self.types.is_complex(ta) || self.types.is_complex(tb);
        let invalid = |s: &mut Self, a: &Expr, b: &Expr| -> SResult<Expr> {
            s.error(span, format!("invalid operands to binary expression ('{}' and '{}')", s.type_name(a.ty), s.type_name(b.ty)))
        };
        match op {
            BinaryOp::Mul | BinaryOp::Div => {
                if !both_arith {
                    return invalid(self, &a, &b);
                }
                let (a, b, ct) = if any_complex { self.complex_operands(op, a, b) } else { self.arith_binary_operands(a, b) };
                let class = self.arith_class(ct.ty);
                Ok(self.mk(ExprKind::Binary { op, class, lhs: Box::new(a), rhs: Box::new(b) }, ct, span))
            }
            BinaryOp::Rem | BinaryOp::BitAnd | BinaryOp::BitXor | BinaryOp::BitOr => {
                if !(self.types.is_integer(ta) && self.types.is_integer(tb)) {
                    return invalid(self, &a, &b);
                }
                let (a, b, ct) = self.arith_binary_operands(a, b);
                let class = self.arith_class(ct.ty);
                Ok(self.mk(ExprKind::Binary { op, class, lhs: Box::new(a), rhs: Box::new(b) }, ct, span))
            }
            BinaryOp::Shl | BinaryOp::Shr => {
                if !(self.types.is_integer(ta) && self.types.is_integer(tb)) {
                    return invalid(self, &a, &b);
                }
                let a = self.promote(a);
                let b = self.promote(b);
                let ct = a.ty;
                let b = self.cast_to(b, ct);
                let class = self.arith_class(ct.ty);
                Ok(self.mk(ExprKind::Binary { op, class, lhs: Box::new(a), rhs: Box::new(b) }, ct, span))
            }
            BinaryOp::Add | BinaryOp::Sub => {
                if both_arith {
                    let (a, b, ct) = if any_complex { self.complex_operands(op, a, b) } else { self.arith_binary_operands(a, b) };
                    let class = self.arith_class(ct.ty);
                    return Ok(self.mk(ExprKind::Binary { op, class, lhs: Box::new(a), rhs: Box::new(b) }, ct, span));
                }
                let (pa, pb) = (self.types.is_pointer(ta), self.types.is_pointer(tb));
                if op == BinaryOp::Sub && pa && pb {
                    let (ea, eb) = (self.types.pointee(ta).expect("ptr"), self.types.pointee(tb).expect("ptr"));
                    if !self.types.compatible(ea.ty, eb.ty) {
                        return self.error(span, format!("'{}' and '{}' are not pointers to compatible types", self.type_name(a.ty), self.type_name(b.ty)));
                    }
                    let Some(elem_size) = self.pointee_size(ea) else {
                        return self.error(span, format!("arithmetic on a pointer to an incomplete type '{}'", self.type_name(ea)));
                    };
                    if elem_size == 0 {
                        // `struct E {}`, `int[0]`: no element count (gcc's
                        // error; it compiled into a division by zero).
                        return self.error(span, format!("arithmetic on pointer to an empty aggregate '{}'", self.type_name(ea)));
                    }
                    let long = QualType::new(self.types.long);
                    return Ok(self.mk(ExprKind::PtrDiff { lhs: Box::new(a), rhs: Box::new(b), elem_size }, long, span));
                }
                let (ptr, idx) = if pa && self.types.is_integer(tb) {
                    (a, b)
                } else if pb && self.types.is_integer(ta) && op == BinaryOp::Add {
                    (b, a)
                } else {
                    return invalid(self, &a, &b);
                };
                let pointee = self.types.pointee(ptr.type_id()).expect("ptr");
                let Some(elem_size) = self.pointee_size(pointee) else {
                    return self.error(span, format!("arithmetic on a pointer to an incomplete type '{}'", self.type_name(pointee)));
                };
                // Index to pointer width, keeping signedness.
                let idx = self.promote(idx);
                let wide = if self.arith_class(idx.type_id()) == ArithClass::Signed { self.types.long } else { self.types.ulong };
                let idx = self.cast_to(idx, QualType::new(wide));
                let ty = ptr.ty;
                Ok(self.mk(ExprKind::PtrAdd { ptr: Box::new(ptr), index: Box::new(idx), elem_size, negate: op == BinaryOp::Sub }, ty, span))
            }
            BinaryOp::Lt | BinaryOp::Gt | BinaryOp::Le | BinaryOp::Ge | BinaryOp::Eq | BinaryOp::Ne => {
                let int = QualType::new(self.types.int);
                // Complex numbers are not ordered (C11 6.5.8p2).
                if both_arith && any_complex && !matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
                    return invalid(self, &a, &b);
                }
                if both_arith {
                    let (a, b, ct) = self.arith_binary_operands(a, b);
                    let class = self.arith_class(ct.ty);
                    return Ok(self.mk(ExprKind::Cmp { op, class, lhs: Box::new(a), rhs: Box::new(b) }, int, span));
                }
                let (pa, pb) = (self.types.is_pointer(ta), self.types.is_pointer(tb));
                let (a, b) = if pa && pb {
                    let (ea, eb) = (self.types.pointee(ta).expect("ptr"), self.types.pointee(tb).expect("ptr"));
                    let ok = self.types.compatible(ea.ty, eb.ty)
                        || (matches!(op, BinaryOp::Eq | BinaryOp::Ne) && (self.types.is_void(ea.ty) || self.types.is_void(eb.ty)));
                    if !ok {
                        self.warn(span, format!("comparison of distinct pointer types ('{}' and '{}')", self.type_name(a.ty), self.type_name(b.ty)));
                    }
                    let ct = a.ty;
                    let b = self.cast_to(b, ct);
                    (a, b)
                } else if pa && self.types.is_integer(tb) {
                    if !self.is_null_pointer_constant(&b) {
                        self.warn(span, format!("comparison between pointer and integer ('{}' and '{}')", self.type_name(a.ty), self.type_name(b.ty)));
                    }
                    let ct = a.ty;
                    let b = self.cast_to(b, ct);
                    (a, b)
                } else if pb && self.types.is_integer(ta) {
                    if !self.is_null_pointer_constant(&a) {
                        self.warn(span, format!("comparison between pointer and integer ('{}' and '{}')", self.type_name(a.ty), self.type_name(b.ty)));
                    }
                    let ct = b.ty;
                    let a = self.cast_to(a, ct);
                    (a, b)
                } else {
                    return invalid(self, &a, &b);
                };
                Ok(self.mk(ExprKind::Cmp { op, class: ArithClass::Unsigned, lhs: Box::new(a), rhs: Box::new(b) }, int, span))
            }
            BinaryOp::LogAnd | BinaryOp::LogOr => unreachable!("handled by caller"),
        }
    }

    fn assign(&mut self, op: Option<BinaryOp>, l: &ast::Expr, r: &ast::Expr, span: Span) -> SResult<Expr> {
        let place = self.expr(l)?;
        if op.is_none() {
            // A plain assignment target is a write, not a read.
            if let ExprKind::Local(lid) = place.kind {
                let f = self.func();
                f.local_reads[lid.0 as usize] = f.local_reads[lid.0 as usize].saturating_sub(1);
                f.local_writes[lid.0 as usize] += 1;
            }
        }
        self.check_modifiable(&place, span)?;
        let rhs = self.expr_rvalue(r)?;
        let ty = place.ty.unqualified();
        let Some(op) = op else {
            let value = self.convert_assign(rhs, place.ty, "assigning to")?;
            return Ok(self.mk(ExprKind::Assign { place: Box::new(place), value: Box::new(value) }, ty, span));
        };
        let (tp, tr) = (place.type_id(), rhs.type_id());
        if matches!(op, BinaryOp::Add | BinaryOp::Sub) && self.types.is_pointer(tp) {
            if !self.types.is_integer(tr) {
                return self.error(span, format!("invalid operands to binary expression ('{}' and '{}')", self.type_name(place.ty), self.type_name(rhs.ty)));
            }
            let pointee = self.types.pointee(tp).expect("ptr");
            let Some(elem_size) = self.pointee_size(pointee) else {
                return self.error(span, format!("arithmetic on a pointer to an incomplete type '{}'", self.type_name(pointee)));
            };
            let idx = self.promote(rhs);
            let wide = if self.arith_class(idx.type_id()) == ArithClass::Signed { self.types.long } else { self.types.ulong };
            let idx = self.cast_to(idx, QualType::new(wide));
            return Ok(self.mk(ExprKind::PtrCompoundAssign { place: Box::new(place), rhs: Box::new(idx), elem_size, negate: op == BinaryOp::Sub }, ty, span));
        }
        let int_only = matches!(op, BinaryOp::Rem | BinaryOp::Shl | BinaryOp::Shr | BinaryOp::BitAnd | BinaryOp::BitXor | BinaryOp::BitOr);
        let ok = if int_only { self.types.is_integer(tp) && self.types.is_integer(tr) } else { self.types.is_arithmetic(tp) && self.types.is_arithmetic(tr) };
        if !ok {
            return self.error(span, format!("invalid operands to binary expression ('{}' and '{}')", self.type_name(place.ty), self.type_name(rhs.ty)));
        }
        let compute_ty = if matches!(op, BinaryOp::Shl | BinaryOp::Shr) {
            let k = self.types.int_kind(tp).expect("int");
            let p = self.types.promote_int(k);
            QualType::new(self.types.int(p))
        } else {
            QualType::new(self.types.usual_arithmetic(tp, tr))
        };
        if place.ty.quals.is_atomic && self.types.is_complex(compute_ty.ty) {
            // G9 lowers `_Atomic` compound assignments as a compare-exchange
            // loop on real arithmetic only.
            return self.unsupported(span, "a compound assignment of a complex value to an _Atomic object");
        }
        // G13: as for the binary operator (`complex_operands`): a real
        // right operand of `+=`, `-=`, `*=`, `/=` keeps its domain when the
        // computation is complex (irgen treats the left one the same way).
        let rhs = if self.types.is_complex(compute_ty.ty) && self.types.is_real(tr) {
            let real = QualType::new(self.types.real_type_of(compute_ty.ty));
            self.cast_to(rhs, real)
        } else {
            self.cast_to(rhs, compute_ty)
        };
        Ok(self.mk(ExprKind::CompoundAssign { op, place: Box::new(place), rhs: Box::new(rhs), compute_ty }, ty, span))
    }

    fn conditional(&mut self, c: &ast::Expr, a: &ast::Expr, b: &ast::Expr, span: Span) -> SResult<Expr> {
        let cond = self.condition(c)?;
        let x = self.expr_rvalue(a)?;
        let y = self.expr_rvalue(b)?;
        self.conditional_values(cond, x, y, span)
    }

    /// GNU `a ?: b`: `a` if it is nonzero, else `b`; `a` is evaluated once,
    /// and the result has the type `a ? a : b` has. A constant `a` has no
    /// side effects and is simply repeated; any other is stored in a
    /// temporary first.
    fn elvis(&mut self, a: &ast::Expr, b: &ast::Expr, span: Span) -> SResult<Expr> {
        let x = self.expr_rvalue(a)?;
        if !self.types.is_scalar(x.type_id()) {
            return self.error(a.span, format!("used type '{}' where arithmetic or pointer type is required", self.type_name(x.ty)));
        }
        let y = self.expr_rvalue(b)?;
        let bool_ty = QualType::new(self.types.bool_);
        if crate::const_eval::eval(&x, &self.types).is_some() {
            let cond = self.cast_to(x.clone(), bool_ty);
            return self.conditional_values(cond, x, y, span);
        }
        if !self.in_function() {
            return self.error(span, "initializer element is not a compile-time constant");
        }
        let ty = x.ty.unqualified();
        let name = self.interner.intern("<?: value>");
        let tmp = self.new_local(name, ty, span);
        let place = self.mk(ExprKind::Local(tmp), ty, span);
        let store = self.mk(ExprKind::Assign { place: Box::new(place), value: Box::new(x) }, ty, span);
        let store = self.discard(store);
        let read = |s: &mut Self| {
            let l = s.mk(ExprKind::Local(tmp), ty, span);
            s.rvalue(l)
        };
        let (first, second) = (read(self), read(self));
        let cond = self.cast_to(first, bool_ty);
        let chosen = self.conditional_values(cond, second, y, span)?;
        let rt = chosen.ty;
        Ok(self.mk(ExprKind::Comma(Box::new(store), Box::new(chosen)), rt, span))
    }

    /// GNU statement expression `({ ...; value; })`. The value of the last
    /// expression statement (after lvalue conversion: arrays decay) is the
    /// value of the whole; anything else last makes it `void`. The value is
    /// computed before the `cleanup`s of the variables declared inside run.
    fn stmt_expr(&mut self, s: &ast::Stmt, span: Span) -> SResult<Expr> {
        if !self.in_function() {
            return self.error(span, "braced-group within expression allowed only inside a function");
        }
        let ast::StmtKind::Compound(items) = &s.kind else { unreachable!("parser builds a compound statement") };
        self.push_scope();
        let mark = self.func_ref().cleanups.len();
        let (mut out, value, ok) = self.block_items(items, true);
        let value = match value {
            Some(v) if self.func_ref().cleanups.len() > mark => {
                let ty = v.ty.unqualified();
                let name = self.interner.intern("<statement value>");
                let tmp = self.new_local(name, ty, span);
                out.push(crate::hir::Stmt { kind: crate::hir::StmtKind::LocalInit { local: tmp, init: crate::hir::Initializer::Scalar(v) }, span });
                out.extend(self.cleanup_calls(mark));
                let l = self.mk(ExprKind::Local(tmp), ty, span);
                Some(self.rvalue(l))
            }
            v => {
                out.extend(self.cleanup_calls(mark));
                v
            }
        };
        self.func().cleanups.truncate(mark);
        self.pop_scope();
        if !ok {
            return Err(crate::SemaError);
        }
        let ty = value.as_ref().map_or_else(|| QualType::new(self.types.void), |v| v.ty);
        let body = crate::hir::Stmt { kind: crate::hir::StmtKind::Block(out), span: s.span };
        Ok(self.mk(ExprKind::StmtExpr { body: Box::new(body), value: value.map(Box::new) }, ty, span))
    }

    /// GNU `&&label`: see [`crate::hir::label_address`].
    fn label_address_expr(&mut self, label: frc_ast::Ident, span: Span) -> SResult<Expr> {
        if !self.in_function() {
            return self.error(span, "the address of a label is only meaningful inside a function");
        }
        let id = self.label_ref(label.name, label.span);
        if !self.func_ref().addr_labels.contains(&id) {
            self.func().addr_labels.push(id);
        }
        let ul = self.types.ulong;
        let v = self.int_lit(crate::hir::label_address(id), ul, span);
        let void_ptr = self.types.pointer_to(QualType::new(self.types.void));
        Ok(self.mk(ExprKind::Cast(CastKind::IntToPtr, Box::new(v)), QualType::new(void_ptr), span))
    }

    fn conditional_values(&mut self, cond: Expr, x: Expr, y: Expr, span: Span) -> SResult<Expr> {
        let (tx, ty_) = (x.type_id(), y.type_id());
        let (x, y, rt) = if self.types.is_arithmetic(tx) && self.types.is_arithmetic(ty_) {
            self.arith_binary_operands(x, y)
        } else if self.types.is_void(tx) && self.types.is_void(ty_) {
            let v = QualType::new(self.types.void);
            (x, y, v)
        } else if self.types.is_pointer(tx) && self.types.is_pointer(ty_) {
            let (px, py) = (self.types.pointee(tx).expect("p"), self.types.pointee(ty_).expect("p"));
            let quals = px.quals.union(py.quals);
            let target = if self.is_null_pointer_constant(&x) {
                y.ty
            } else if self.is_null_pointer_constant(&y) {
                x.ty
            } else if self.types.is_void(px.ty) || self.types.is_void(py.ty) {
                let v = QualType { ty: self.types.void, quals };
                QualType::new(self.types.pointer_to(v))
            } else if self.types.compatible(px.ty, py.ty) {
                let comp = self.types.composite(px.ty, py.ty);
                let p = QualType { ty: comp, quals };
                QualType::new(self.types.pointer_to(p))
            } else {
                self.warn(span, format!("pointer type mismatch ('{}' and '{}')", self.type_name(x.ty), self.type_name(y.ty)));
                let v = QualType { ty: self.types.void, quals };
                QualType::new(self.types.pointer_to(v))
            };
            (self.cast_to(x, target), self.cast_to(y, target), target)
        } else if self.types.is_pointer(tx) && self.is_null_pointer_constant(&y) {
            let t = x.ty;
            let y = self.cast_to(y, t);
            (x, y, t)
        } else if self.types.is_pointer(ty_) && self.is_null_pointer_constant(&x) {
            let t = y.ty;
            let x = self.cast_to(x, t);
            (x, y, t)
        } else if self.types.is_record(tx) && self.types.main_variant(tx) == self.types.main_variant(ty_) {
            // C11 6.5.15p3: both operands have the same structure or union
            // type (a typedef variant of it, §35, is that type); the result
            // is that type (an rvalue).
            let t = if tx == ty_ { x.ty.unqualified() } else { QualType::new(self.types.main_variant(tx)) };
            (x, y, t)
        } else {
            return self.error(span, format!("incompatible operand types ('{}' and '{}')", self.type_name(x.ty), self.type_name(y.ty)));
        };
        Ok(self.mk(ExprKind::Cond(Box::new(cond), Box::new(x), Box::new(y)), rt, span))
    }

    /// Reject passing or returning an aggregate too large for a stack frame.
    /// GNU `deprecated` (a warning) and `unavailable` (an error) when a
    /// function or object is used (§24).
    fn check_deprecated(&mut self, sym: &crate::hir::SymAttrs, name: frc_ast::Symbol, span: Span) -> SResult<()> {
        let with = |m: &str| if m.is_empty() { String::new() } else { format!(": {m}") };
        if let Some(m) = &sym.unavailable {
            return self.error(span, format!("'{}' is unavailable{}", self.name(name), with(m)));
        }
        if let Some(m) = &sym.deprecated {
            let msg = format!("'{}' is deprecated{}", self.name(name), with(m));
            self.warn(span, msg);
        }
        Ok(())
    }

    /// A parameter or argument passed by value: also refuses types aligned
    /// to more than 16 bytes, which gcc passes at 32-byte aligned offsets of
    /// a 32-byte aligned stack (docs/COMPAT_AUDIT.md §20).
    pub(crate) fn check_arg_by_value(&mut self, ty: QualType, span: Span) -> SResult<()> {
        self.check_by_value(ty, span)?;
        if self.types.size_align(ty.ty).is_some_and(|(_, a)| a > 16) {
            return self.unsupported(span, &format!("passing '{}' (aligned to more than 16 bytes) by value", self.type_name(ty)));
        }
        Ok(())
    }

    pub(crate) fn check_by_value(&mut self, ty: QualType, span: Span) -> SResult<()> {
        if self.types.is_record(ty.ty) {
            if let Some(size) = self.types.size_of(ty.ty).filter(|s| *s > crate::types::MAX_BY_VALUE_SIZE) {
                return self.error(span, format!("'{}' ({size} bytes) is too large to pass or return by value", self.type_name(ty)));
            }
        }
        Ok(())
    }

    /// The `va_list` operand of a `<stdarg.h>` builtin, as a pointer to
    /// `struct __va_list_tag` (a `va_list` object decays to one; a `va_list`
    /// parameter is one).
    fn va_list_pointer(&mut self, e: &ast::Expr) -> SResult<Expr> {
        let x = self.expr_rvalue(e)?;
        if self.types.pointee(x.type_id()).is_some_and(|p| p.ty == self.va_tag) {
            return Ok(x);
        }
        self.error(e.span, format!("expected a 'va_list', not '{}'", self.type_name(x.ty)))
    }

    /// `__builtin_va_start`, `__builtin_va_end`, `__builtin_va_copy`.
    fn va_builtin(&mut self, name: &str, callee: &ast::Expr, args: &[ast::Expr], span: Span) -> SResult<Expr> {
        let want = if name == "__builtin_va_end" { 1 } else { 2 };
        if args.len() != want {
            return self.error(span, format!("'{name}' takes {want} argument{}, have {}", if want == 1 { "" } else { "s" }, args.len()));
        }
        let void = QualType::new(self.types.void);
        match name {
            "__builtin_va_start" => {
                if !self.func.as_ref().is_some_and(|f| f.variadic) {
                    return self.error(callee.span, "'va_start' used in function with fixed arguments");
                }
                let ap = self.va_list_pointer(&args[0])?;
                // The second operand names the last fixed parameter; it
                // does not influence the result (the backend knows the
                // parameters), so it is only checked to be an expression.
                self.expr(&args[1])?;
                Ok(self.mk(ExprKind::VaStart(Box::new(ap)), void, span))
            }
            "__builtin_va_end" => {
                let ap = self.va_list_pointer(&args[0])?;
                Ok(self.discard(ap))
            }
            _ => {
                // va_copy(dst, src): copy the 24-byte state.
                let dst = self.va_list_pointer(&args[0])?;
                let src = self.va_list_pointer(&args[1])?;
                let tag = QualType::new(self.va_tag);
                let place = self.mk(ExprKind::Deref(Box::new(dst)), tag, span);
                let value = self.mk(ExprKind::Deref(Box::new(src)), tag, span);
                let value = self.rvalue(value);
                let assign = self.mk(ExprKind::Assign { place: Box::new(place), value: Box::new(value) }, tag, span);
                Ok(self.discard(assign))
            }
        }
    }

    fn call(&mut self, callee: &ast::Expr, args: &[ast::Expr], span: Span) -> SResult<Expr> {
        // Implicit function declarations are invalid in C99+.
        if let ast::ExprKind::Ident(id) = &callee.kind {
            let name = self.name(id.name);
            if matches!(name, "__builtin_va_start" | "__builtin_va_end" | "__builtin_va_copy") && self.lookup(id.name).is_none() {
                let name = name.to_string();
                return self.va_builtin(&name, callee, args, span);
            }
            // GNU builtins the program did not declare (G7).
            if let Some(b) = self.builtin_named(id) {
                let name = self.name(id.name).to_string();
                return self.builtin_call(b, &name, args, span, callee.span);
            }
            if self.lookup(id.name).is_none() {
                return self.error(callee.span, format!("call to undeclared function '{}'; ISO C99 and later do not support implicit function declarations", self.name(id.name)));
            }
        }
        let f = self.expr_rvalue(callee)?;
        self.call_value(f, callee.span, args, span)
    }

    /// The call of the function pointer `f` (an rvalue) with `args`:
    /// argument conversions and the attribute checks of the callee.
    pub(crate) fn call_value(&mut self, f: Expr, callee_span: Span, args: &[ast::Expr], span: Span) -> SResult<Expr> {
        let fn_ty: FuncType = match self.types.pointee(f.type_id()).and_then(|p| self.types.func_type(p.ty).cloned()) {
            Some(t) => t,
            None => return self.error(callee_span, format!("called object type '{}' is not a function or function pointer", self.type_name(f.ty))),
        };
        // C11 6.5.2.2p1: the return type is void or a complete object type.
        if !self.types.is_void(fn_ty.ret.ty) && !self.types.is_complete(fn_ty.ret.ty) {
            return self.error(span, format!("calling function with incomplete return type '{}'", self.type_name(fn_ty.ret)));
        }
        self.check_by_value(fn_ty.ret, span)?;
        let attrs = Self::direct_function(&f).map(|g| self.module.functions[g.0 as usize].sym.clone()).unwrap_or_default();
        let mut hargs = Vec::with_capacity(args.len());
        if fn_ty.has_prototype {
            if args.len() < fn_ty.params.len() || (!fn_ty.variadic && args.len() > fn_ty.params.len()) {
                let expected = if fn_ty.variadic { format!("at least {}", fn_ty.params.len()) } else { fn_ty.params.len().to_string() };
                return self.error(span, format!("too {} arguments to function call, expected {expected}, have {}", if args.len() < fn_ty.params.len() { "few" } else { "many" }, args.len()));
            }
        }
        for (i, a) in args.iter().enumerate() {
            let v = self.expr_rvalue(a)?;
            // GNU `nonnull` (§24).
            if let Some(list) = &attrs.nonnull {
                let listed = if list.is_empty() { fn_ty.params.get(i).is_some_and(|p| self.types.is_pointer(p.ty)) } else { list.contains(&(i as u32 + 1)) };
                if listed && self.is_null_pointer_constant(&v) {
                    // At the call, as gcc (the argument may be a macro).
                    self.warn(span, format!("argument {} null where non-null expected", i + 1));
                }
            }
            if self.types.is_record(v.type_id()) && !self.types.is_complete(v.type_id()) {
                return self.error(a.span, format!("argument has incomplete type '{}'", self.type_name(v.ty)));
            }
            self.check_arg_by_value(v.ty, a.span)?;
            let v = if let Some(pt) = fn_ty.params.get(i).filter(|_| fn_ty.has_prototype) {
                let pt = *pt;
                if self.types.transparent_first(pt.ty).is_some() && self.types.main_variant(v.type_id()) != self.types.main_variant(pt.ty) {
                    self.transparent_argument(v, pt, i + 1, &f)?
                } else {
                    self.convert_assign(v, pt, "passing argument to parameter of type")?
                }
            } else {
                self.default_promote(v)
            };
            hargs.push(v);
        }
        if let Some((kind, m, n)) = attrs.format {
            if m > 0 {
                self.check_format(kind, m, n, &hargs, span);
            }
        }
        let ret = fn_ty.ret.unqualified();
        // G13: `creal`, `cimag`, `conj` (and their `f`/`l` forms) of
        // `<complex.h>` are gcc builtins: computed in place, no call (and no
        // `-lm`), when declared with their standard type.
        if let Some(g) = Self::direct_function(&f) {
            let hf = &self.module.functions[g.0 as usize];
            if let (crate::hir::Linkage::External, Some((part, t))) = (hf.linkage, frc_lexer::builtins::complex_library(&hf.name)) {
                let k = crate::builtins::float_kind_of(t);
                let (z, r) = (self.types.complex_of(k), self.types.float_of(k));
                let want_ret = if part == frc_lexer::builtins::ComplexPart::Conj { z } else { r };
                if fn_ty.has_prototype && !fn_ty.variadic && fn_ty.params.len() == 1 && fn_ty.params[0].ty == z && ret.ty == want_ret && hargs.len() == 1 {
                    let arg = hargs.pop().expect("one argument");
                    return self.complex_part_value(part, arg, span);
                }
            }
        }
        Ok(self.mk(ExprKind::Call { callee: Box::new(f), args: hargs, fn_ty }, ret, span))
    }

    /// The names of the enclosing function, as gcc gives them (§34,
    /// measured): C11's `__func__` and gcc's `__FUNCTION__` and
    /// `__PRETTY_FUNCTION__` are, inside a function, a `const char[]`
    /// holding its name (read-only: an assignment through one is refused).
    /// Outside, `__FUNCTION__` is `""`, `__PRETTY_FUNCTION__` is
    /// `"top level"`, and `__func__` is `""` with gcc's warning. `None` for
    /// any other name.
    fn function_name(&mut self, name: frc_ast::Symbol, span: Span) -> SResult<Option<Expr>> {
        let spelled = self.name(name).to_string();
        let text = match (spelled.as_str(), self.func.is_some()) {
            ("__func__" | "__FUNCTION__" | "__PRETTY_FUNCTION__", true) => self.func_ref().name.clone(),
            ("__FUNCTION__", false) => String::new(),
            ("__PRETTY_FUNCTION__", false) => "top level".to_string(),
            ("__func__", false) => {
                self.warn(span, "'__func__' is not defined outside of function scope");
                String::new()
            }
            _ => return Ok(None),
        };
        let sid = self.intern_string(text.as_bytes());
        let elem = QualType::new(self.types.char_).with_quals(Quals { is_const: true, ..Quals::NONE });
        let ty = self.types.array_of(elem, Some(text.len() as u64 + 1));
        Ok(Some(self.mk(ExprKind::StringLit(sid), QualType::new(ty), span)))
    }

    /// Argument `n` (from 1) of a call of `callee`, for a parameter of the
    /// transparent union type `pt` (§34), as gcc's `convert_for_assignment`
    /// converts it: the first member whose type is compatible with the
    /// argument's; else, among pointer members, the first whose target is
    /// compatible with the argument's (or either is `void`) and has its
    /// qualifiers; else the first such member that lacks some (gcc's
    /// warning); a null pointer constant takes the first pointer member.
    /// The result is a union holding the converted argument in that member
    /// (the call passes it as the first member is passed). No member:
    /// gcc's error.
    fn transparent_argument(&mut self, v: Expr, pt: QualType, n: usize, callee: &Expr) -> SResult<Expr> {
        let TypeKind::Record(r) = self.types.kind(pt.ty).clone() else { unreachable!("transparent union") };
        let fields = self.types.record(r).fields.clone().expect("a transparent union is complete");
        let from = v.type_id();
        let null = self.is_null_pointer_constant(&v);
        let mut chosen = None;
        let mut marginal = None;
        for f in &fields {
            if self.types.compatible(f.ty.ty, from) {
                chosen = Some(f.clone());
                break;
            }
            let TypeKind::Pointer(ttl) = *self.types.kind(f.ty.ty) else { continue };
            if let TypeKind::Pointer(ttr) = *self.types.kind(from) {
                let void_target = |t: QualType| self.types.is_void(t.ty) && !t.quals.is_atomic;
                if void_target(ttl) || void_target(ttr) || (ttl.quals.is_atomic == ttr.quals.is_atomic && self.types.compatible(ttl.ty, ttr.ty)) {
                    let (lq, rq) = (Quals { is_atomic: false, ..ttl.quals }, Quals { is_atomic: false, ..ttr.quals });
                    if lq.includes(rq) {
                        chosen = Some(f.clone());
                        break;
                    }
                    marginal.get_or_insert_with(|| (f.clone(), ttl.quals, ttr.quals));
                }
            }
            if null {
                chosen = Some(f.clone());
                break;
            }
        }
        let of = Self::callee_name(callee, self).map_or_else(String::new, |name| format!(" of '{name}'"));
        let f = match (chosen, marginal) {
            (Some(f), _) => f,
            (None, Some((f, lq, rq))) => {
                let lost: Vec<&str> = [("const", rq.is_const && !lq.is_const), ("volatile", rq.is_volatile && !lq.is_volatile)].iter().filter(|q| q.1).map(|q| q.0).collect();
                self.warn(v.span, format!("passing argument {n}{of} discards '{}' qualifier from pointer target type", lost.join(" ")));
                f
            }
            (None, None) => {
                self.diags.report(
                    frc_diagnostics::Diagnostic::error(format!("incompatible type for argument {n}{of}"))
                        .with_span(v.span)
                        .with_note(None, format!("expected '{}' but argument is of type '{}'", self.type_name(pt), self.type_name(v.ty))),
                );
                return Err(crate::SemaError);
            }
        };
        if !self.in_function() {
            return self.unsupported(v.span, "a transparent union argument outside a function");
        }
        let span = v.span;
        let member = f.ty.unqualified();
        let value = if v.type_id() == member.ty { Expr { ty: member, ..v } } else { self.cast_to(v, member) };
        let init = crate::hir::Initializer::Fields(vec![crate::hir::FieldInit { offset: f.offset, ty: f.ty, init: crate::hir::Initializer::Scalar(value), bit: None }]);
        let sym = self.interner.intern("<transparent union argument>");
        let ty = pt.unqualified();
        let local = self.new_local(sym, ty, span);
        let lit = self.mk(ExprKind::CompoundLiteral { local, init: Box::new(init) }, ty, span);
        Ok(self.rvalue(lit))
    }

    /// The name gcc gives a callee in diagnostics: a function's, or a
    /// variable's holding the function pointer.
    fn callee_name(callee: &Expr, s: &Self) -> Option<String> {
        match &callee.kind {
            ExprKind::FuncRef(f) => Some(s.module.functions[f.0 as usize].name.clone()),
            ExprKind::Decay(inner) | ExprKind::Load(inner) => Self::callee_name(inner, s),
            ExprKind::Local(l) => s.func.as_ref().map(|f| f.locals[l.0 as usize].display_name.clone()),
            ExprKind::Global(g) => Some(s.module.globals[g.0 as usize].name.clone()),
            _ => None,
        }
    }

    /// The function a call's callee designates directly (`f(…)`), if any.
    pub(crate) fn direct_function(callee: &Expr) -> Option<crate::hir::FuncId> {
        match &callee.kind {
            ExprKind::FuncRef(f) => Some(*f),
            ExprKind::Decay(inner) => Self::direct_function(inner),
            _ => None,
        }
    }

    /// GNU `format(printf | scanf, m, n)` (§24): a literal format string
    /// against the arguments from `n` on — their number and, for `printf`,
    /// their kind (integer of the length's size, floating, string,
    /// pointer); for `scanf`, that each is a pointer. Warnings, as gcc's
    /// `-Wformat`.
    fn check_format(&mut self, kind: crate::hir::FormatKind, m: u32, n: u32, args: &[Expr], span: Span) {
        let Some(fmt) = args.get(m as usize - 1) else { return };
        let mut e = fmt;
        while let ExprKind::Decay(inner) | ExprKind::Cast(CastKind::PtrToPtr, inner) = &e.kind {
            e = inner;
        }
        let ExprKind::StringLit(id) = e.kind else { return };
        let bytes = self.module.strings[id.0 as usize].clone();
        // `vprintf`-style (n = 0), or positional arguments (`%1$d`): not
        // checked.
        if n == 0 || bytes.contains(&b'$') {
            return;
        }
        let mut next = n as usize - 1;
        let mut i = 0;
        let printf = kind == crate::hir::FormatKind::Printf;
        while i < bytes.len() {
            if bytes[i] != b'%' {
                i += 1;
                continue;
            }
            let start = i;
            i += 1;
            if bytes.get(i) == Some(&b'%') {
                i += 1;
                continue;
            }
            let mut suppressed = false;
            let mut stars = 0;
            while let Some(&c) = bytes.get(i) {
                match c {
                    b'-' | b'+' | b' ' | b'#' | b'0' | b'\'' | b'.' | b'1'..=b'9' => {}
                    b'*' if printf => stars += 1,
                    b'*' => suppressed = true,
                    _ => break,
                }
                i += 1;
            }
            let mut len = String::new();
            while let Some(&c) = bytes.get(i).filter(|c| b"hlLqjzt".contains(c)) {
                len.push(c as char);
                i += 1;
            }
            let Some(&conv) = bytes.get(i) else { return };
            i += 1;
            if conv == b'[' && !printf {
                // A scanset: `]` first (after `^`) belongs to the set.
                if bytes.get(i) == Some(&b'^') {
                    i += 1;
                }
                if bytes.get(i) == Some(&b']') {
                    i += 1;
                }
                while bytes.get(i).is_some_and(|&c| c != b']') {
                    i += 1;
                }
                i = (i + 1).min(bytes.len());
            }
            let spec = String::from_utf8_lossy(&bytes[start..i]).into_owned();
            if conv == b'm' && printf {
                continue;
            }
            let needed = stars + usize::from(!suppressed);
            for star in 0..needed {
                let Some(a) = args.get(next) else {
                    self.warn(span, format!("too few arguments for format '{spec}'"));
                    return;
                };
                next += 1;
                let t = a.type_id();
                let ok = if star < stars {
                    self.types.is_integer(t)
                } else if !printf {
                    self.types.is_pointer(t)
                } else {
                    match conv {
                        b'd' | b'i' | b'u' | b'o' | b'x' | b'X' => {
                            // glibc reads `L` with an integer conversion as `ll`.
                            let want = match len.as_str() {
                                "l" | "ll" | "L" | "q" | "j" | "z" | "t" => 8,
                                _ => 4,
                            };
                            self.types.is_integer(t) && self.types.size_of(t) == Some(want)
                        }
                        // `%c` takes an int, `%lc` a wint_t (unsigned int).
                        b'c' | b'C' => self.types.is_integer(t) && self.types.size_of(t) == Some(4),
                        b'f' | b'F' | b'e' | b'E' | b'g' | b'G' | b'a' | b'A' => {
                            self.types.is_float(t) && (len == "L") == (self.types.size_of(t) == Some(16))
                        }
                        // `%s`: a pointer to char; `%ls`: to wchar_t.
                        b's' | b'S' => {
                            let want = if len == "l" || conv == b'S' { 4 } else { 1 };
                            self.types.pointee(t).is_some_and(|p| self.types.int_kind(p.ty).is_some_and(|k| k.size() == want))
                        }
                        b'p' | b'n' => self.types.is_pointer(t),
                        _ => true,
                    }
                };
                if !ok {
                    let shown = self.type_name(a.ty);
                    self.warn(a.span, format!("format '{spec}' does not match argument {} of type '{shown}'", next));
                }
            }
        }
        if printf && next < args.len() {
            self.warn(span, "too many arguments for format");
        }
    }

    fn index(&mut self, base: &ast::Expr, idx: &ast::Expr, span: Span) -> SResult<Expr> {
        let a = self.expr_rvalue(base)?;
        let i = self.expr_rvalue(idx)?;
        let (ptr, index) = if self.types.is_pointer(a.type_id()) && self.types.is_integer(i.type_id()) {
            (a, i)
        } else if self.types.is_pointer(i.type_id()) && self.types.is_integer(a.type_id()) {
            (i, a)
        } else {
            return self.error(span, format!("subscripted value is not an array or pointer ('{}' and '{}')", self.type_name(a.ty), self.type_name(i.ty)));
        };
        let pointee = self.types.pointee(ptr.type_id()).expect("ptr");
        if self.types.is_function(pointee.ty) || !self.types.is_complete(pointee.ty) {
            return self.error(span, format!("subscript of pointer to incomplete type '{}'", self.type_name(pointee)));
        }
        let sum = self.binary_values(BinaryOp::Add, ptr, index, span)?;
        Ok(self.mk(ExprKind::Deref(Box::new(sum)), pointee, span))
    }

    fn member(&mut self, base: &ast::Expr, member: ast::Ident, arrow: bool, span: Span) -> SResult<Expr> {
        let b = if arrow {
            let p = self.expr_rvalue(base)?;
            let Some(pointee) = self.types.pointee(p.type_id()) else {
                return self.error(span, format!("member reference type '{}' is not a pointer", self.type_name(p.ty)));
            };
            let bs = p.span;
            self.mk(ExprKind::Deref(Box::new(p)), pointee, bs)
        } else {
            let b = self.expr(base)?;
            if self.types.is_pointer(b.type_id()) {
                return self.error(span, format!("member reference type '{}' is a pointer; did you mean to use '->'?", self.type_name(b.ty)));
            }
            b
        };
        let TypeKind::Record(r) = self.types.kind(b.type_id()).clone() else {
            return self.error(span, format!("member reference base type '{}' is not a structure or union", self.type_name(b.ty)));
        };
        if self.types.record(r).fields.is_none() {
            return self.error(span, format!("incomplete definition of type '{}'", self.type_name(b.ty)));
        }
        let Some(field) = self.types.find_field(r, member.name) else {
            return self.error(member.span, format!("no member named '{}' in '{}'", self.name(member.name), self.type_name(b.ty)));
        };
        let ty = QualType { ty: field.ty.ty, quals: field.ty.quals.union(b.ty.quals) };
        Ok(self.mk(ExprKind::Member { base: Box::new(b), offset: field.offset, bit: field.bit }, ty, span))
    }
}

//! GNU builtin functions (`__builtin_*`, docs/COMPAT_AUDIT.md G7).
//!
//! The names and their kinds are in [`frc_lexer::builtins`], shared with the
//! preprocessor's `__has_builtin`. A call of an undeclared `__builtin_*` is
//! analyzed here instead of as a call.

use crate::hir::{BuiltinOp, Expr, ExprKind, SymAttrs};
use crate::types::{FuncType, IntKind, QualType, TypeKind};
use crate::{SResult, Sema};
use frc_ast::{self as ast, BinaryOp, Ident};
use frc_diagnostics::Span;
use frc_lexer::builtins::{self, Builtin, FloatTy, IntTy, OverflowForm, OverflowOp};
use frc_lexer::literal::F80;

/// The floating kind of a builtin's `f` / `l` form.
pub(crate) fn float_kind_of(t: FloatTy) -> crate::types::FloatKind {
    match t {
        FloatTy::Float => crate::types::FloatKind::Float,
        FloatTy::Double => crate::types::FloatKind::Double,
        FloatTy::LongDouble => crate::types::FloatKind::LongDouble,
    }
}

impl Sema<'_> {
    /// Check the number of arguments of a builtin as gcc words it.
    fn arity(&mut self, name: &str, args: &[ast::Expr], min: usize, max: usize, span: Span) -> SResult<()> {
        if args.len() < min {
            return self.error(span, format!("too few arguments to function '{name}'"));
        }
        if args.len() > max {
            return self.error(span, format!("too many arguments to function '{name}'"));
        }
        Ok(())
    }

    /// An integer constant argument (`what` names it in the message).
    fn builtin_const_arg(&mut self, name: &str, what: &str, arg: &ast::Expr) -> SResult<i128> {
        let v = self.expr_rvalue(arg)?;
        match crate::const_eval::eval(&v, &self.types) {
            Some(crate::const_eval::ConstValue::Int(i)) if self.types.is_integer(v.type_id()) => Ok(i),
            _ => self.error(arg.span, format!("{what} argument to '{name}' must be a constant")),
        }
    }

    /// The `__builtin_*` call `name(args)` (not declared by the program).
    pub(crate) fn builtin_call(&mut self, b: Builtin, name: &str, args: &[ast::Expr], span: Span, callee_span: Span) -> SResult<Expr> {
        match b {
            // `long __builtin_expect(long, long)`: the value of the first
            // argument; the second is the expected value (a constant), the
            // optional third a probability. Branch weights are not kept.
            Builtin::Expect => {
                self.arity(name, args, 2, 3, span)?;
                let long = QualType::new(self.types.long);
                let e = self.expr_rvalue(&args[0])?;
                let e = if self.types.is_pointer(e.type_id()) { self.cast_to(e, long) } else { self.convert_assign(e, long, "passing argument to parameter of type")? };
                self.builtin_const_arg(name, "second", &args[1])?;
                if let Some(p) = args.get(2) {
                    self.expr_rvalue(p)?;
                }
                Ok(e)
            }
            // `void *__builtin_assume_aligned(const void *p, size_t align[, offset])`: `p`.
            Builtin::AssumeAligned => {
                self.arity(name, args, 2, 3, span)?;
                let p = self.expr_rvalue(&args[0])?;
                if !self.types.is_pointer(p.type_id()) {
                    return self.error(args[0].span, format!("first argument to '{name}' must be a pointer ('{}' invalid)", self.type_name(p.ty)));
                }
                let align = self.builtin_const_arg(name, "second", &args[1])?;
                if align <= 0 || align & (align - 1) != 0 {
                    return self.error(args[1].span, format!("the alignment argument of '{name}' must be a power of two"));
                }
                if let Some(off) = args.get(2) {
                    let o = self.expr_rvalue(off)?;
                    if !self.types.is_integer(o.type_id()) {
                        return self.error(off.span, format!("third argument to '{name}' must be an integer"));
                    }
                }
                let void_ptr = QualType::new(self.types.pointer_to(QualType::new(self.types.void)));
                Ok(self.cast_to(p, void_ptr))
            }
            // `void __builtin_prefetch(const void *addr[, rw[, locality]])`:
            // `addr` is evaluated; there is no prefetch instruction in FIR.
            Builtin::Prefetch => {
                self.arity(name, args, 1, 3, span)?;
                let p = self.expr_rvalue(&args[0])?;
                if !self.types.is_pointer(p.type_id()) {
                    return self.error(args[0].span, format!("first argument to '{name}' must be a pointer ('{}' invalid)", self.type_name(p.ty)));
                }
                if let Some(rw) = args.get(1) {
                    let v = self.builtin_const_arg(name, "second", rw)?;
                    if !(0..=1).contains(&v) {
                        return self.error(rw.span, format!("invalid second argument to '{name}': 0 or 1 expected"));
                    }
                }
                if let Some(loc) = args.get(2) {
                    let v = self.builtin_const_arg(name, "third", loc)?;
                    if !(0..=3).contains(&v) {
                        return self.error(loc.span, format!("invalid third argument to '{name}': 0 to 3 expected"));
                    }
                }
                Ok(self.discard(p))
            }
            // `__builtin_choose_expr(const, a, b)`: `a` or `b` with its own
            // type (and lvalue-ness); the other is checked, not used.
            Builtin::ChooseExpr => {
                self.arity(name, args, 3, 3, span)?;
                let c = self.builtin_const_arg(name, "first", &args[0])?;
                let (chosen, other) = if c != 0 { (&args[1], &args[2]) } else { (&args[2], &args[1]) };
                let r = self.expr(chosen)?;
                self.expr(other)?;
                Ok(r)
            }
            // `int __builtin_constant_p(e)`: 1 for what the front end folds to
            // a number or a string literal; `e` is not evaluated.
            Builtin::ConstantP => {
                self.arity(name, args, 1, 1, span)?;
                let before = self.stats.expressions_typed;
                let e = self.expr_rvalue(&args[0])?;
                self.stats.expressions_typed = before;
                let constant = match crate::const_eval::eval(&e, &self.types) {
                    Some(
                        crate::const_eval::ConstValue::Int(_)
                        | crate::const_eval::ConstValue::Float(_)
                        | crate::const_eval::ConstValue::LongDouble(_)
                        | crate::const_eval::ConstValue::ComplexFloat(..)
                        | crate::const_eval::ConstValue::ComplexLongDouble(..),
                    ) => true,
                    Some(crate::const_eval::ConstValue::Addr { base: crate::const_eval::AddrBase::String(_), .. }) => true,
                    _ => false,
                };
                let int = self.types.int;
                Ok(self.int_lit(u64::from(constant), int, span))
            }
            Builtin::HugeVal(t) | Builtin::Inf(t) => {
                self.arity(name, args, 0, 0, span)?;
                Ok(self.float_builtin_const(t, f64::INFINITY, span))
            }
            Builtin::Nan(t, signaling) => self.nan_builtin(name, t, signaling, args, span),
            Builtin::Library(i) => self.library_builtin(i, args, span, callee_span),
            // G13: `__builtin_complex(re, im)`: two operands of the same
            // real floating type (no conversions, as in gcc).
            Builtin::Complex => {
                self.arity(name, args, 2, 2, span)?;
                let re = self.expr_rvalue(&args[0])?;
                let im = self.expr_rvalue(&args[1])?;
                let (Some(k), Some(k2)) = (self.types.float_kind(re.type_id()), self.types.float_kind(im.type_id())) else {
                    return self.error(span, format!("'{name}' operand not of real binary floating-point type"));
                };
                if k != k2 {
                    return self.error(span, format!("'{name}' operands of different types"));
                }
                let ty = QualType::new(self.types.complex_of(k));
                Ok(self.mk(ExprKind::MakeComplex(Box::new(re), Box::new(im)), ty, span))
            }
            // `double __builtin_creal(double _Complex)` & co: the argument
            // converted to the complex type, as by its prototype.
            Builtin::ComplexPart(part, t) => {
                self.arity(name, args, 1, 1, span)?;
                let z = QualType::new(self.types.complex_of(float_kind_of(t)));
                let v = self.expr_rvalue(&args[0])?;
                let v = self.convert_assign(v, z, "passing argument to parameter of type")?;
                self.complex_part_value(part, v, span)
            }
            // Parsed and handled elsewhere.
            Builtin::TypesCompatibleP | Builtin::Offsetof | Builtin::VaStart | Builtin::VaArg | Builtin::VaEnd | Builtin::VaCopy => {
                self.error(span, format!("'{name}' is not a function"))
            }
            Builtin::Unreachable | Builtin::Trap => {
                self.arity(name, args, 0, 0, span)?;
                let op = if b == Builtin::Unreachable { BuiltinOp::Unreachable } else { BuiltinOp::Trap };
                let void = QualType::new(self.types.void);
                Ok(self.mk(ExprKind::Builtin { op, args: Vec::new() }, void, span))
            }
            Builtin::Clz(t) | Builtin::Ctz(t) | Builtin::Popcount(t) | Builtin::Parity(t) => {
                let op = match b {
                    Builtin::Clz(_) => BuiltinOp::Clz,
                    Builtin::Ctz(_) => BuiltinOp::Ctz,
                    Builtin::Popcount(_) => BuiltinOp::Popcount,
                    _ => BuiltinOp::Parity,
                };
                let ty = match t {
                    IntTy::Int => self.types.uint,
                    IntTy::Long => self.types.ulong,
                    IntTy::LongLong => self.types.ulonglong,
                };
                self.bit_builtin(name, op, ty, args, span)
            }
            Builtin::Ffs(t) | Builtin::Clrsb(t) => {
                let op = if matches!(b, Builtin::Ffs(_)) { BuiltinOp::Ffs } else { BuiltinOp::Clrsb };
                let ty = match t {
                    IntTy::Int => self.types.int,
                    IntTy::Long => self.types.long,
                    IntTy::LongLong => self.types.longlong,
                };
                self.bit_builtin(name, op, ty, args, span)
            }
            Builtin::Bswap(bits) => {
                self.arity(name, args, 1, 1, span)?;
                let ty = QualType::new(match bits {
                    16 => self.types.ushort,
                    32 => self.types.uint,
                    _ => self.types.ulong,
                });
                let a = self.expr_rvalue(&args[0])?;
                let a = self.convert_assign(a, ty, "passing argument to parameter of type")?;
                Ok(self.mk(ExprKind::Builtin { op: BuiltinOp::Bswap, args: vec![a] }, ty, span))
            }
            Builtin::Alloca | Builtin::AllocaWithAlign => {
                let with_align = b == Builtin::AllocaWithAlign;
                self.arity(name, args, if with_align { 2 } else { 1 }, if with_align { 2 } else { 1 }, span)?;
                let n = self.expr_rvalue(&args[0])?;
                let n = self.convert_assign(n, QualType::new(self.types.ulong), "passing argument to parameter of type")?;
                let align = if with_align {
                    let bits = self.builtin_const_arg(name, "second", &args[1])?;
                    if bits < 8 || bits & (bits - 1) != 0 {
                        return self.error(args[1].span, format!("the alignment argument of '{name}' must be a power of two, at least 8 bits"));
                    }
                    (bits / 8) as u32
                } else {
                    16
                };
                let void_ptr = QualType::new(self.types.pointer_to(QualType::new(self.types.void)));
                Ok(self.mk(ExprKind::Builtin { op: BuiltinOp::Alloca(align), args: vec![n] }, void_ptr, span))
            }
            Builtin::FrameAddress | Builtin::ReturnAddress => {
                self.arity(name, args, 1, 1, span)?;
                let level = self.builtin_const_arg(name, "first", &args[0])?;
                if !(0..=255).contains(&level) {
                    return self.error(args[0].span, format!("invalid argument to '{name}': 0 to 255 expected"));
                }
                let op = if b == Builtin::FrameAddress { BuiltinOp::FrameAddress(level as u32) } else { BuiltinOp::ReturnAddress(level as u32) };
                let void_ptr = QualType::new(self.types.pointer_to(QualType::new(self.types.void)));
                Ok(self.mk(ExprKind::Builtin { op, args: Vec::new() }, void_ptr, span))
            }
            Builtin::Overflow(op, form) => self.overflow_builtin(name, op, form, args, span),
            Builtin::Atomic(a) => self.atomic_builtin(name, a, args, span),
        }
    }

    /// `int __builtin_clz(unsigned)` and the rest of the one-operand bit
    /// builtins: the argument converted to `ty`, an `int` result.
    fn bit_builtin(&mut self, name: &str, op: BuiltinOp, ty: crate::types::TypeId, args: &[ast::Expr], span: Span) -> SResult<Expr> {
        self.arity(name, args, 1, 1, span)?;
        let a = self.expr_rvalue(&args[0])?;
        let a = self.convert_assign(a, QualType::new(ty), "passing argument to parameter of type")?;
        let int = QualType::new(self.types.int);
        Ok(self.mk(ExprKind::Builtin { op, args: vec![a] }, int, span))
    }

    /// `__builtin_add_overflow(a, b, &r)` & co (generic, `_p` and typed).
    fn overflow_builtin(&mut self, name: &str, op: OverflowOp, form: OverflowForm, args: &[ast::Expr], span: Span) -> SResult<Expr> {
        self.arity(name, args, 3, 3, span)?;
        let bool_ty = QualType::new(self.types.bool_);
        let int_arg = |s: &mut Self, k: usize, e: &ast::Expr| -> SResult<Expr> {
            let v = s.expr_rvalue(e)?;
            let t = v.type_id();
            if !s.types.is_integer(t) {
                return s.error(e.span, format!("argument {} in call to function '{name}' does not have integral type", k + 1));
            }
            if s.types.int_kind(t) == Some(IntKind::Bool) {
                return s.error(e.span, format!("argument {} in call to function '{name}' has boolean type", k + 1));
            }
            if s.types.is_wide_int(t) {
                return s.unsupported(e.span, &format!("'{name}' with an operand of type '{}'", s.type_name(v.ty)));
            }
            Ok(v)
        };
        match form {
            OverflowForm::Generic | OverflowForm::Predicate => {
                let a = int_arg(self, 0, &args[0])?;
                let b = int_arg(self, 1, &args[1])?;
                if form == OverflowForm::Predicate {
                    // Only the type of the third argument matters; it is not evaluated.
                    let before = self.stats.expressions_typed;
                    let r = int_arg(self, 2, &args[2])?;
                    self.stats.expressions_typed = before;
                    let result = r.type_id();
                    return Ok(self.mk(ExprKind::Overflow { op, lhs: Box::new(a), rhs: Box::new(b), dest: None, result }, bool_ty, span));
                }
                let d = self.expr_rvalue(&args[2])?;
                let TypeKind::Pointer(p) = self.types.kind(d.type_id()).clone() else {
                    return self.error(args[2].span, format!("argument 3 in call to function '{name}' does not have pointer to integral type"));
                };
                if !self.types.is_integer(p.ty) {
                    return self.error(args[2].span, format!("argument 3 in call to function '{name}' does not have pointer to integral type"));
                }
                if self.types.int_kind(p.ty) == Some(IntKind::Bool) {
                    return self.error(args[2].span, format!("argument 3 in call to function '{name}' has pointer to boolean type"));
                }
                if p.quals.is_const {
                    return self.error(args[2].span, format!("argument 3 in call to function '{name}' has pointer to 'const' type"));
                }
                if self.types.is_wide_int(p.ty) {
                    return self.unsupported(args[2].span, &format!("'{name}' with a result of type '{}'", self.type_name(p)));
                }
                Ok(self.mk(ExprKind::Overflow { op, lhs: Box::new(a), rhs: Box::new(b), dest: Some(Box::new(d)), result: p.ty }, bool_ty, span))
            }
            OverflowForm::Typed(t, signed) => {
                let kind = match (t, signed) {
                    (IntTy::Int, true) => IntKind::Int,
                    (IntTy::Int, false) => IntKind::UInt,
                    (IntTy::Long, true) => IntKind::Long,
                    (IntTy::Long, false) => IntKind::ULong,
                    (IntTy::LongLong, true) => IntKind::LongLong,
                    (IntTy::LongLong, false) => IntKind::ULongLong,
                };
                let ty = self.types.int(kind);
                let conv = |s: &mut Self, e: &ast::Expr| -> SResult<Expr> {
                    let v = s.expr_rvalue(e)?;
                    s.convert_assign(v, QualType::new(ty), "passing argument to parameter of type")
                };
                let a = conv(self, &args[0])?;
                let b = conv(self, &args[1])?;
                let ptr = QualType::new(self.types.pointer_to(QualType::new(ty)));
                let d = self.expr_rvalue(&args[2])?;
                let d = self.convert_assign(d, ptr, "passing argument to parameter of type")?;
                Ok(self.mk(ExprKind::Overflow { op, lhs: Box::new(a), rhs: Box::new(b), dest: Some(Box::new(d)), result: ty }, bool_ty, span))
            }
        }
    }

    fn float_builtin_const(&mut self, t: FloatTy, v: f64, span: Span) -> Expr {
        match t {
            FloatTy::Double => self.mk(ExprKind::FloatConst(v), QualType::new(self.types.double), span),
            FloatTy::Float => self.mk(ExprKind::FloatConst(f64::from(v as f32)), QualType::new(self.types.float), span),
            FloatTy::LongDouble => {
                let x = if v.is_infinite() { F80::from_le_bytes([0, 0, 0, 0, 0, 0, 0, 0x80, 0xff, 0x7f]) } else { F80::from_f64(v) };
                self.mk(ExprKind::LongDoubleConst(x), QualType::new(self.types.long_double), span)
            }
        }
    }

    /// `__builtin_nan("payload")`, `__builtin_nans`: a NaN whose significand
    /// carries the payload (a number as `strtoull(s, 0, 0)` reads it), as
    /// gcc folds them. A signaling NaN of type `float` cannot be a constant
    /// here (a `float` constant is kept as a `double`; widening quiets it).
    fn nan_builtin(&mut self, name: &str, t: FloatTy, signaling: bool, args: &[ast::Expr], span: Span) -> SResult<Expr> {
        self.arity(name, args, 1, 1, span)?;
        let ast::ExprKind::StrLit(text) = &args[0].kind else {
            return self.error(args[0].span, format!("argument to '{name}' must be a string literal"));
        };
        let text = String::from_utf8_lossy(text).into_owned();
        let payload: u64 = if text.is_empty() {
            0
        } else {
            let (digits, radix) = if let Some(h) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
                (h, 16)
            } else if text.len() > 1 && text.starts_with('0') {
                (&text[1..], 8)
            } else {
                (text.as_str(), 10)
            };
            match u64::from_str_radix(digits, radix) {
                Ok(v) => v,
                Err(_) => return self.unsupported(args[0].span, &format!("a NaN payload that is not a number ('{text}')")),
            }
        };
        Ok(match t {
            FloatTy::Double => {
                let frac = payload & 0x0007_ffff_ffff_ffff;
                let bits = if !signaling {
                    0x7ff8_0000_0000_0000 | frac
                } else if frac == 0 {
                    0x7ff4_0000_0000_0000
                } else {
                    0x7ff0_0000_0000_0000 | frac
                };
                self.mk(ExprKind::FloatConst(f64::from_bits(bits)), QualType::new(self.types.double), span)
            }
            FloatTy::Float => {
                if signaling {
                    return self.unsupported(span, &format!("'{name}' (a signaling NaN constant of type float)"));
                }
                let bits = 0x7fc0_0000u32 | (payload as u32 & 0x003f_ffff);
                self.mk(ExprKind::FloatConst(f64::from(f32::from_bits(bits))), QualType::new(self.types.float), span)
            }
            FloatTy::LongDouble => {
                let frac = payload & 0x3fff_ffff_ffff_ffff;
                let sig = if !signaling {
                    0xc000_0000_0000_0000 | frac
                } else if frac == 0 {
                    0xa000_0000_0000_0000
                } else {
                    0x8000_0000_0000_0000 | frac
                };
                let mut b = [0u8; 10];
                b[..8].copy_from_slice(&sig.to_le_bytes());
                b[8] = 0xff;
                b[9] = 0x7f;
                self.mk(ExprKind::LongDoubleConst(F80::from_le_bytes(b)), QualType::new(self.types.long_double), span)
            }
        })
    }

    /// `__builtin_memcpy(...)` and the like: a call of the library function
    /// of that name. A declaration of it already in scope is used as it is;
    /// otherwise the function is declared with the prototype of
    /// [`builtins::LIBRARY`] (without making the name visible to the program).
    fn library_builtin(&mut self, index: u16, args: &[ast::Expr], span: Span, callee_span: Span) -> SResult<Expr> {
        let (fname, sig) = builtins::library_signature(index);
        let sym = self.interner.intern(&fname);
        let id = match self.funcs_by_name.get(&sym).copied() {
            Some(id) => id,
            None => {
                let fty = self.library_type(&sig);
                let id = crate::hir::FuncId(self.module.functions.len() as u32);
                self.module.functions.push(crate::hir::Function {
                    name: fname.clone(),
                    ty: fty,
                    linkage: crate::hir::Linkage::External,
                    body: None,
                    params: Vec::new(),
                    locals: Vec::new(),
                    label_count: 0,
                    addr_labels: Vec::new(),
                    goto_fixups: Vec::new(),
                    sym: SymAttrs { noreturn: matches!(fname.as_str(), "exit" | "_exit" | "_Exit" | "abort"), ..SymAttrs::default() },
                    span,
                    same_as: None,
                });
                self.funcs_by_name.insert(sym, id);
                id
            }
        };
        self.count_func_ref(id);
        let fty = self.module.functions[id.0 as usize].ty.clone();
        let t = self.types.function(fty);
        let fref = self.mk(ExprKind::FuncRef(id), QualType::new(t), span);
        let callee = self.rvalue(fref);
        self.call_value(callee, callee_span, args, span)
    }

    /// The function type a prototype code of [`builtins::LIBRARY`] stands for.
    fn library_type(&mut self, sig: &str) -> FuncType {
        let ty = |s: &mut Self, c: char| -> QualType {
            let t = &mut s.types;
            match c {
                'v' => QualType::new(t.void),
                'c' => QualType::new(t.char_),
                'i' => QualType::new(t.int),
                'I' => QualType::new(t.uint),
                'l' => QualType::new(t.long),
                'L' => QualType::new(t.ulong),
                'q' => QualType::new(t.int(crate::types::IntKind::LongLong)),
                'd' => QualType::new(t.double),
                'f' => QualType::new(t.float),
                'D' => QualType::new(t.long_double),
                'p' => QualType::new(t.pointer_to(QualType::new(t.void))),
                'P' => QualType::new(t.pointer_to(QualType { ty: t.void, quals: crate::types::Quals { is_const: true, ..crate::types::Quals::NONE } })),
                's' => QualType::new(t.pointer_to(QualType::new(t.char_))),
                'S' => QualType::new(t.pointer_to(QualType { ty: t.char_, quals: crate::types::Quals { is_const: true, ..crate::types::Quals::NONE } })),
                other => unreachable!("prototype code '{other}'"),
            }
        };
        let (ret, params) = sig.split_once('(').expect("prototype");
        let ret = ty(self, ret.chars().next().expect("return type"));
        let params = params.trim_end_matches(')');
        let mut ps = Vec::new();
        let mut variadic = false;
        for c in params.split(',').filter(|p| !p.is_empty()) {
            if c == "." {
                variadic = true;
            } else {
                ps.push(ty(self, c.chars().next().expect("parameter")));
            }
        }
        FuncType { ret, params: ps, variadic, has_prototype: true }
    }

    /// `__builtin_types_compatible_p(type, type)`: top-level qualifiers do
    /// not count (gcc: `int` and `const int` are compatible).
    pub(crate) fn types_compatible(&mut self, a: &ast::TypeName, b: &ast::TypeName, span: Span) -> SResult<Expr> {
        let ta = self.type_name_type(a)?;
        let tb = self.type_name_type(b)?;
        let same = self.types.compatible(ta.ty, tb.ty);
        let int = self.types.int;
        Ok(self.int_lit(u64::from(same), int, span))
    }

    /// `__builtin_offsetof(type, designator)`: the byte offset of a member,
    /// also of a member of a nested or anonymous member and of an array
    /// element. With an index that is not a constant the result is computed
    /// at run time (as gcc does).
    pub(crate) fn offset_of(&mut self, tn: &ast::TypeName, steps: &[ast::OffsetStep], span: Span) -> SResult<Expr> {
        let ul = self.types.ulong;
        let mut ty = self.type_name_type(tn)?;
        let mut constant: u64 = 0;
        let mut dynamic: Vec<(Expr, u64)> = Vec::new();
        for step in steps {
            match step {
                ast::OffsetStep::Member(m) => {
                    let TypeKind::Record(r) = self.types.kind(ty.ty).clone() else {
                        return self.error(m.span, format!("offsetof of a member of '{}', which is not a structure or union", self.type_name(ty)));
                    };
                    if self.types.record(r).fields.is_none() {
                        return self.error(span, format!("offsetof of incomplete type '{}'", self.type_name(ty)));
                    }
                    let Some(f) = self.types.find_field(r, m.name) else {
                        return self.error(m.span, format!("no member named '{}' in '{}'", self.name(m.name), self.type_name(ty)));
                    };
                    if f.bit.is_some() {
                        return self.error(m.span, format!("cannot compute offset of bit-field '{}'", self.name(m.name)));
                    }
                    constant += f.offset;
                    ty = f.ty;
                }
                ast::OffsetStep::Index(e) => {
                    let TypeKind::Array(elem, _) = self.types.kind(ty.ty).clone() else {
                        return self.error(e.span, format!("offsetof index into '{}', which is not an array", self.type_name(ty)));
                    };
                    let size = self.types.size_of(elem.ty).unwrap_or(0);
                    let ix = self.expr_rvalue(e)?;
                    if !self.types.is_integer(ix.type_id()) {
                        return self.error(e.span, "array index in 'offsetof' is not an integer");
                    }
                    match crate::const_eval::eval(&ix, &self.types) {
                        Some(crate::const_eval::ConstValue::Int(i)) => constant = constant.wrapping_add((i as i64 as u64).wrapping_mul(size)),
                        _ => {
                            let ix = self.promote(ix);
                            let wide = self.cast_to(ix, QualType::new(ul));
                            dynamic.push((wide, size));
                        }
                    }
                    ty = elem;
                }
            }
        }
        let mut acc = self.int_lit(constant, ul, span);
        for (idx, size) in dynamic {
            let sz = self.int_lit(size, ul, span);
            let term = self.mk(ExprKind::Binary { op: BinaryOp::Mul, class: crate::hir::ArithClass::Unsigned, lhs: Box::new(idx), rhs: Box::new(sz) }, QualType::new(ul), span);
            acc = self.mk(ExprKind::Binary { op: BinaryOp::Add, class: crate::hir::ArithClass::Unsigned, lhs: Box::new(acc), rhs: Box::new(term) }, QualType::new(ul), span);
        }
        Ok(acc)
    }

    /// An identifier naming a builtin that the program did not declare.
    pub(crate) fn builtin_named(&self, id: &Ident) -> Option<Builtin> {
        let name = self.interner.resolve(id.name);
        let prefixed = name.starts_with("__builtin_") || name.starts_with("__atomic_") || name.starts_with("__sync_");
        if !prefixed || self.lookup(id.name).is_some() {
            return None;
        }
        builtins::lookup(name)
    }
}

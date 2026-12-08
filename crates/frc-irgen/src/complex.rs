//! `_Complex float`, `_Complex double` and `_Complex long double`
//! (`docs/COMPAT_AUDIT.md` G13).
//!
//! FIR has no complex type. As with `__int128` (wide.rs), a complex value
//! is lowered like an aggregate: its FIR value is the address of its two
//! parts, the real part at offset 0 and the imaginary part at the size of
//! a part (4, 8, or 16 for the x87 80-bit format, whose 6 padding bytes
//! are never written) — gcc's layout. The calling convention follows from
//! that: `abi::classify` classifies the complex type itself, `_Complex
//! float` as one SSE eightbyte (both parts in `%xmm0`), `_Complex double`
//! as two (`%xmm0`, `%xmm1`), `_Complex long double` as the psABI class
//! `COMPLEX_X87` (an argument in memory, a result in `%st0` and `%st1`).
//!
//! The arithmetic is gcc's (its C front end and its lowering at -O2).
//! An operation with one real operand works on parts: the real operand is
//! not converted to complex, so `-1 * (0 + 0i)` is (-0, -0), `x - z` is
//! (x - re z, -im z), and no `0 * inf` NaN appears. A product of two
//! complex values is the textbook formula, which libgcc's `__mulsc3` /
//! `__muldc3` / `__mulxc3` recompute (with C11 Annex G's recovery of
//! infinities) when a part of it is a NaN; a quotient by a complex value
//! always calls `__divsc3` / `__divdc3` / `__divxc3`. Comparison for
//! equality compares both parts; a conversion to a real type takes the
//! real part, to `_Bool` tests both; `++` / `--` change the real part.
//!
//! Every result is a fresh stack temporary of its own expression; a value
//! read from an object is that object's address, read when the value is
//! used (wide.rs). Parts are copied with loads and stores of the part
//! type, never `memcpy`, so that the promotion of stack slots (SROA,
//! mem2reg) removes the temporaries.

use super::*;
use frc_sema::types::FloatKind;

/// An operand of a complex operation: a real value of the part type, or
/// the address of a complex value.
#[derive(Debug, Clone, Copy)]
pub(super) enum Operand {
    Real(Value),
    Complex(Value),
}

/// The parts of a complex type: their FIR type, and their size (the
/// offset of the imaginary part, also the alignment of the whole).
#[derive(Debug, Clone, Copy)]
pub(super) struct Parts {
    pub(super) ty: Type,
    pub(super) size: i32,
    kind: FloatKind,
}

impl Parts {
    fn of(k: FloatKind) -> Parts {
        match k {
            FloatKind::Float => Parts { ty: Type::F32, size: 4, kind: k },
            FloatKind::Double => Parts { ty: Type::F64, size: 8, kind: k },
            FloatKind::LongDouble => Parts { ty: Type::F80, size: 16, kind: k },
        }
    }

    /// The machine-mode letters of the libgcc functions (`__mulsc3`, …).
    fn mode(self) -> &'static str {
        match self.kind {
            FloatKind::Float => "sc",
            FloatKind::Double => "dc",
            FloatKind::LongDouble => "xc",
        }
    }
}

impl Lowerer<'_> {
    /// The parts of the complex type `t`.
    pub(super) fn parts_of(&self, t: TypeId) -> Parts {
        Parts::of(self.types.complex_kind(t).expect("a complex type"))
    }

    /// The real and imaginary parts of the complex value at `addr`.
    pub(super) fn complex_parts(c: &mut FnCtx, p: Parts, addr: Value, volatile: bool) -> (Value, Value) {
        let b = c.block();
        let re = c.f.ins(b).load_volatile(p.ty, addr, 0, volatile);
        let im = c.f.ins(b).load_volatile(p.ty, addr, p.size, volatile);
        (re, im)
    }

    /// A new complex value: a temporary holding `re` and `im`.
    pub(super) fn complex_value(c: &mut FnCtx, p: Parts, re: Value, im: Value) -> Value {
        let tmp = c.new_slot(2 * p.size as u64, p.size as u64);
        let b = c.block();
        let addr = c.slot_addr(b, tmp);
        Self::complex_store(c, p, addr, re, im, false);
        addr
    }

    fn complex_store(c: &mut FnCtx, p: Parts, addr: Value, re: Value, im: Value, volatile: bool) {
        let b = c.block();
        c.f.ins(b).store_volatile(re, addr, 0, volatile);
        c.f.ins(b).store_volatile(im, addr, p.size, volatile);
    }

    /// Copy the complex value at `src` to the object at `dst`.
    pub(super) fn complex_copy(c: &mut FnCtx, p: Parts, dst: Value, src: Value, volatile: bool) {
        let (re, im) = Self::complex_parts(c, p, src, false);
        Self::complex_store(c, p, dst, re, im, volatile);
    }

    /// `z != 0` (either part nonzero, a NaN included), as an `i1`.
    pub(super) fn complex_nonzero(c: &mut FnCtx, p: Parts, z: Value) -> Value {
        let (re, im) = Self::complex_parts(c, p, z, false);
        let b = c.block();
        let mut i = c.f.ins(b);
        let zero = i.float_const(p.ty, 0.0);
        let a = i.fcmp(FloatCC::Ne, re, zero);
        let d = i.fcmp(FloatCC::Ne, im, zero);
        i.int_binary(IntBinOp::Or, a, d)
    }

    /// `a == b` or `a != b` on complex values, as an `i1`.
    pub(super) fn complex_compare(c: &mut FnCtx, p: Parts, op: BinaryOp, a: Value, bv: Value) -> Value {
        let (ar, ai) = Self::complex_parts(c, p, a, false);
        let (br, bi) = Self::complex_parts(c, p, bv, false);
        let b = c.block();
        let mut i = c.f.ins(b);
        match op {
            BinaryOp::Eq => {
                let r = i.fcmp(FloatCC::Eq, ar, br);
                let m = i.fcmp(FloatCC::Eq, ai, bi);
                i.int_binary(IntBinOp::And, r, m)
            }
            BinaryOp::Ne => {
                let r = i.fcmp(FloatCC::Ne, ar, br);
                let m = i.fcmp(FloatCC::Ne, ai, bi);
                i.int_binary(IntBinOp::Or, r, m)
            }
            other => unreachable!("sema rejects {other:?} on complex values"),
        }
    }

    /// `-z` and `~z` (GNU: the conjugate).
    pub(super) fn complex_unary(c: &mut FnCtx, p: Parts, op: UnaryOp, z: Value) -> Value {
        let (re, im) = Self::complex_parts(c, p, z, false);
        let b = c.block();
        let (re, im) = match op {
            UnaryOp::Neg => (c.f.ins(b).fneg(re), c.f.ins(b).fneg(im)),
            UnaryOp::BitNot => (re, c.f.ins(b).fneg(im)),
            UnaryOp::Not => unreachable!("`!z` is a test of `z != 0`"),
        };
        Self::complex_value(c, p, re, im)
    }

    /// `a op b` (`+ - * /`) with a complex result; at most one operand is
    /// real (of the part type).
    pub(super) fn complex_binary(&mut self, c: &mut FnCtx, p: Parts, op: BinaryOp, a: Operand, bv: Operand) -> Value {
        let split = |c: &mut FnCtx, o: Operand| match o {
            Operand::Real(x) => (x, None),
            Operand::Complex(z) => {
                let (re, im) = Self::complex_parts(c, p, z, false);
                (re, Some(im))
            }
        };
        let fop = |op: BinaryOp| match op {
            BinaryOp::Add => FloatBinOp::Fadd,
            BinaryOp::Sub => FloatBinOp::Fsub,
            BinaryOp::Mul => FloatBinOp::Fmul,
            BinaryOp::Div => FloatBinOp::Fdiv,
            other => unreachable!("sema rejects {other:?} on complex values"),
        };
        match (op, a, bv) {
            (BinaryOp::Mul, Operand::Complex(_), Operand::Complex(_)) => self.complex_mul(c, p, a, bv),
            (BinaryOp::Div, _, Operand::Complex(_)) => {
                // Sema converts a real dividend to complex.
                let (ar, ai) = split(c, a);
                let (br, bi) = split(c, bv);
                let ai = ai.expect("a complex dividend");
                self.complex_libcall(c, p, "div", [ar, ai, br, bi.expect("complex")])
            }
            (BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div, _, _) => {
                let (ar, ai) = split(c, a);
                let (br, bi) = split(c, bv);
                let b = c.block();
                let mut i = c.f.ins(b);
                let f = fop(op);
                let (re, im) = match (op, ai, bi) {
                    (BinaryOp::Add | BinaryOp::Sub, Some(x), Some(y)) => (i.float_binary(f, ar, br), i.float_binary(f, x, y)),
                    (BinaryOp::Add | BinaryOp::Sub, Some(x), None) => (i.float_binary(f, ar, br), x),
                    (BinaryOp::Add, None, Some(y)) => (i.float_binary(f, ar, br), y),
                    (BinaryOp::Sub, None, Some(y)) => (i.float_binary(f, ar, br), i.fneg(y)),
                    // A real factor or divisor scales both parts.
                    (BinaryOp::Mul | BinaryOp::Div, Some(x), None) => (i.float_binary(f, ar, br), i.float_binary(f, x, br)),
                    (BinaryOp::Mul, None, Some(y)) => (i.float_binary(f, ar, br), i.float_binary(f, ar, y)),
                    _ => unreachable!("a complex operation has a complex operand"),
                };
                Self::complex_value(c, p, re, im)
            }
            (other, ..) => unreachable!("sema rejects {other:?} on complex values"),
        }
    }

    /// `a * b` on two complex values, as gcc lowers it at -O2: the textbook
    /// formula, and when a part of it is a NaN, the libgcc function (which
    /// returns the same value unless both parts are NaN, then recovers the
    /// infinities of C11 Annex G.5.1).
    fn complex_mul(&mut self, c: &mut FnCtx, p: Parts, a: Operand, bv: Operand) -> Value {
        let (Operand::Complex(a), Operand::Complex(bv)) = (a, bv) else { unreachable!("two complex factors") };
        let (ar, ai) = Self::complex_parts(c, p, a, false);
        let (br, bi) = Self::complex_parts(c, p, bv, false);
        let b = c.block();
        let mut i = c.f.ins(b);
        let ac = i.float_binary(FloatBinOp::Fmul, ar, br);
        let bd = i.float_binary(FloatBinOp::Fmul, ai, bi);
        let ad = i.float_binary(FloatBinOp::Fmul, ar, bi);
        let bc = i.float_binary(FloatBinOp::Fmul, ai, br);
        let re = i.float_binary(FloatBinOp::Fsub, ac, bd);
        let im = i.float_binary(FloatBinOp::Fadd, ad, bc);
        // `isunordered(re, im)`: a NaN is unequal to itself.
        let re_nan = i.fcmp(FloatCC::Ne, re, re);
        let im_nan = i.fcmp(FloatCC::Ne, im, im);
        let nan = i.int_binary(IntBinOp::Or, re_nan, im_nan);
        let res = Self::complex_value(c, p, re, im);
        let slow = c.f.create_block();
        let join = c.f.create_block();
        let b = c.block();
        c.f.ins(b).condbr(nan, slow, vec![], join, vec![]);
        c.cur = None;
        c.switch_to(slow);
        let r = self.complex_libcall(c, p, "mul", [ar, ai, br, bi]);
        Self::complex_copy(c, p, res, r, false);
        c.br(join);
        c.switch_to(join);
        res
    }

    /// Call libgcc's `__mulXc3` / `__divXc3` (`what` is "mul" or "div") on
    /// the parts of the two operands; the result is returned like a
    /// `_Complex` result of a C function (`SysV`: `%xmm0` for `float`,
    /// `%xmm0:%xmm1` for `double`, `%st0:%st1` for `long double`), so the
    /// call counts as passing a value by value for the target check.
    fn complex_libcall(&mut self, c: &mut FnCtx, p: Parts, what: &str, args: [Value; 4]) -> Value {
        self.stats.aggregates_by_value += 1;
        let name = format!("__{what}{}3", p.mode());
        let (ret, ret2) = match p.kind {
            // Both parts packed in one SSE eightbyte.
            FloatKind::Float => (Type::F64, None),
            FloatKind::Double => (Type::F64, Some(Type::F64)),
            FloatKind::LongDouble => (Type::F80, Some(Type::F80)),
        };
        let mut sig = Signature::new(vec![p.ty; 4], Some(ret), false);
        sig.ret2 = ret2;
        let f = self.libcall_ref(&name, sig);
        let tmp = c.new_slot(2 * p.size as u64, p.size as u64);
        let b = c.block();
        let first = c.f.ins(b).call(f, args.to_vec(), Some(ret)).expect("result");
        let addr = c.slot_addr(b, tmp);
        c.f.ins(b).store(first, addr, 0);
        if let Some(t) = ret2 {
            let second = c.f.ins(b).result2(first, t);
            c.f.ins(b).store(second, addr, p.size);
        }
        addr
    }

    /// A conversion from or to a complex type.
    pub(super) fn convert_complex(&mut self, c: &mut FnCtx, v: Value, from: QualType, to: QualType) -> Value {
        match (self.types.complex_kind(from.ty), self.types.complex_kind(to.ty)) {
            (Some(fk), Some(tk)) => {
                if fk == tk {
                    return v;
                }
                let (fp, tp) = (Parts::of(fk), Parts::of(tk));
                let (re, im) = Self::complex_parts(c, fp, v, false);
                let b = c.block();
                let op = if tp.ty.bits() > fp.ty.bits() { CastOp::Fpromote } else { CastOp::Fdemote };
                let re = c.f.ins(b).cast(op, re, tp.ty);
                let im = c.f.ins(b).cast(op, im, tp.ty);
                Self::complex_value(c, tp, re, im)
            }
            // To a real type: the real part, converted (C11 6.3.1.7); to
            // `_Bool`: whether either part is nonzero.
            (Some(fk), None) => {
                let fp = Parts::of(fk);
                if self.types.int_kind(to.ty) == Some(IntKind::Bool) {
                    let nz = Self::complex_nonzero(c, fp, v);
                    let b = c.block();
                    return c.f.ins(b).cast(CastOp::Zext, nz, Type::I8);
                }
                let b = c.block();
                let re = c.f.ins(b).load(fp.ty, v, 0);
                let part = QualType::new(self.types.float_of(fk));
                self.convert(c, re, part, to)
            }
            // From a real type: converted to the real part, a zero
            // imaginary part.
            (None, Some(tk)) => {
                let tp = Parts::of(tk);
                let part = QualType::new(self.types.float_of(tk));
                let re = self.convert(c, v, from, part);
                let b = c.block();
                let im = c.f.ins(b).float_const(tp.ty, 0.0);
                Self::complex_value(c, tp, re, im)
            }
            (None, None) => unreachable!("not a complex conversion"),
        }
    }

    /// `place op= rhs` computed in the complex type `compute`. A real
    /// place keeps its domain for `+= -= *=` (gcc: `x *= z` is `x * re z`)
    /// and is converted to complex for `/=`; a real `rhs` already has the
    /// part type (sema). Returns the value of the expression.
    pub(super) fn complex_compound(&mut self, c: &mut FnCtx, op: BinaryOp, place: &Expr, rhs: &Expr, compute: QualType) -> Value {
        let p = self.parts_of(compute.ty);
        let place_ty = place.ty.unqualified();
        let volatile = place.ty.quals.is_volatile;
        let (lv, cur) = if self.types.is_complex(place_ty.ty) {
            (None, self.place(c, place))
        } else {
            let lv = self.lvalue(c, place);
            let cur = self.load_lv(c, &lv, Some(place.span));
            (Some(lv), cur)
        };
        let a = if lv.is_none() || op == BinaryOp::Div {
            Operand::Complex(self.convert(c, cur, place_ty, compute))
        } else {
            let part = QualType::new(self.types.real_type_of(compute.ty));
            Operand::Real(self.convert(c, cur, place_ty, part))
        };
        let r = self.expr(c, rhs).expect("value");
        let bv = if self.types.is_complex(rhs.type_id()) { Operand::Complex(r) } else { Operand::Real(r) };
        let res = self.complex_binary(c, p, op, a, bv);
        let back = self.convert(c, res, compute, place_ty);
        if let Some(lv) = lv {
            self.store_lv(c, &lv, back)
        } else {
            let pp = self.parts_of(place_ty.ty);
            Self::complex_copy(c, pp, cur, back, volatile);
            cur
        }
    }

    /// `++z`, `z++`, `--z`, `z--`: the real part changes by 1.
    pub(super) fn complex_incdec(&mut self, c: &mut FnCtx, place: &Expr, is_inc: bool, is_pre: bool) -> Value {
        let p = self.parts_of(place.type_id());
        let volatile = place.ty.quals.is_volatile;
        let addr = self.place(c, place);
        let (re, im) = Self::complex_parts(c, p, addr, volatile);
        let old = (!is_pre).then(|| Self::complex_value(c, p, re, im));
        let b = c.block();
        let one = c.f.ins(b).float_const(p.ty, 1.0);
        let new = c.f.ins(b).float_binary(if is_inc { FloatBinOp::Fadd } else { FloatBinOp::Fsub }, re, one);
        c.f.ins(b).store_volatile(new, addr, 0, volatile);
        match old {
            Some(old) => old,
            None => Self::complex_value(c, p, new, im),
        }
    }

    /// Write the bytes of the parts `re` and `im` of a constant complex
    /// value into a static initializer at `at` and `at + stride` (4- or
    /// 8-byte parts, or the 10 bytes of the x87 format 16 apart).
    pub(super) fn fill_complex(bytes: &mut [u8], at: usize, re: &[u8], im: &[u8], stride: usize) {
        bytes[at..at + re.len()].copy_from_slice(re);
        bytes[at + stride..at + stride + im.len()].copy_from_slice(im);
    }
}

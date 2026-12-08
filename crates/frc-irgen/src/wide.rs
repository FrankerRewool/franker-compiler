//! `__int128` and `unsigned __int128` (docs/COMPAT_AUDIT.md G8).
//!
//! FIR has no 128-bit integer type: a value of these types is lowered like
//! a 16-byte aggregate — its FIR value is the address of 16 bytes holding
//! the low eightbyte at offset 0 and the high one at 8 (the in-memory
//! layout on x86-64). The calling convention follows from that: the SysV
//! classification of an `__int128` is INTEGER, INTEGER (`abi::classify`
//! classifies the type itself), so it travels in two registers, or on the
//! stack 16-byte aligned, and is returned in `rax:rdx`, exactly as gcc does.
//!
//! The operations work on the two halves: addition and subtraction with a
//! carry, multiplication from 64×64→128-bit partial products (FIR `mul`
//! for the low half, `umulhi` for the high one), shifts by an amount
//! below 128 with a branch-free choice between the two cases, comparisons
//! high half first. Division, remainder and the conversions to and from
//! floating types call the libgcc functions gcc calls for them
//! (`__divti3`, `__udivti3`, `__modti3`, `__umodti3`, `__floattidf`,
//! `__fixunsxfti`, …), which every gcc or clang driver links.
//!
//! Every result is a fresh 16-byte stack temporary of its own expression
//! (evaluated once per execution of the expression, like the temporary of a
//! call returning a struct); a value read from an object is that object's
//! address, read when the value is used.

use super::*;

impl Lowerer<'_> {
    /// Is a value of type `t` lowered as the address of its bytes (records,
    /// the 128-bit integers, the complex types)?
    pub(super) fn is_mem(&self, t: TypeId) -> bool {
        self.types.is_record(t) || self.types.is_wide_int(t) || self.types.is_complex(t)
    }

    /// The two halves of the 128-bit value at `addr`.
    pub(super) fn wide_halves(c: &mut FnCtx, addr: Value) -> (Value, Value) {
        let b = c.block();
        let lo = c.f.ins(b).load(Type::I64, addr, 0);
        let hi = c.f.ins(b).load(Type::I64, addr, 8);
        (lo, hi)
    }

    /// A new 128-bit value: a temporary holding `lo` and `hi`.
    pub(super) fn wide_value(c: &mut FnCtx, lo: Value, hi: Value) -> Value {
        let tmp = c.new_slot(16, 16);
        let b = c.block();
        let addr = c.slot_addr(b, tmp);
        c.f.ins(b).store(lo, addr, 0);
        c.f.ins(b).store(hi, addr, 8);
        addr
    }

    /// Copy the 128-bit value at `src` to `dst` (two loads and two stores,
    /// which the optimizer's promotion of stack slots understands).
    pub(super) fn wide_copy(c: &mut FnCtx, dst: Value, src: Value) {
        let (lo, hi) = Self::wide_halves(c, src);
        let b = c.block();
        c.f.ins(b).store(lo, dst, 0);
        c.f.ins(b).store(hi, dst, 8);
    }

    /// The 128-bit value of the scalar `v` of `from_signed` signedness
    /// (`i1` to `i64`): sign- or zero-extended.
    pub(super) fn wide_from_int(c: &mut FnCtx, v: Value, from_signed: bool) -> Value {
        let b = c.block();
        let t = c.f.value_type(v);
        let lo = if t == Type::I64 { v } else { c.f.ins(b).cast(if from_signed { CastOp::Sext } else { CastOp::Zext }, v, Type::I64) };
        let hi = if from_signed {
            let k63 = c.f.ins(b).iconst(Type::I64, 63);
            c.f.ins(b).int_binary(IntBinOp::Sshr, lo, k63)
        } else {
            c.f.ins(b).iconst(Type::I64, 0)
        };
        Self::wide_value(c, lo, hi)
    }

    /// The 128-bit constant `v`.
    pub(super) fn wide_const(c: &mut FnCtx, v: i128) -> Value {
        let b = c.block();
        let lo = c.f.ins(b).iconst(Type::I64, v as i64);
        let hi = c.f.ins(b).iconst(Type::I64, (v >> 64) as i64);
        Self::wide_value(c, lo, hi)
    }

    /// `value != 0` of a 128-bit value, as an `i1`.
    pub(super) fn wide_nonzero(c: &mut FnCtx, v: Value) -> Value {
        let (lo, hi) = Self::wide_halves(c, v);
        let b = c.block();
        let any = c.f.ins(b).int_binary(IntBinOp::Or, lo, hi);
        let z = c.f.ins(b).iconst(Type::I64, 0);
        c.f.ins(b).icmp(IntCC::Ne, any, z)
    }

    /// The high 64 bits of the unsigned 128-bit product of `x` and `y`
    /// (audit R3a: one `mul` on franker-native, Cranelift `umulhi`).
    fn umulh(c: &mut FnCtx, x: Value, y: Value) -> Value {
        let b = c.block();
        c.f.ins(b).int_binary(IntBinOp::Umulhi, x, y)
    }

    /// The low 64 bits of a shift amount: a 128-bit value (its address) or
    /// a scalar.
    fn shift_amount(c: &mut FnCtx, v: Value) -> Value {
        let t = c.f.value_type(v);
        if t == Type::Ptr {
            return Self::wide_halves(c, v).0;
        }
        let b = c.block();
        if t == Type::I64 {
            v
        } else {
            c.f.ins(b).cast(CastOp::Zext, v, Type::I64)
        }
    }

    /// `a op b` on 128-bit values (`b` may be a scalar for a shift).
    pub(super) fn wide_binary(&mut self, c: &mut FnCtx, op: BinaryOp, signed: bool, a: Value, bv: Value) -> Value {
        if matches!(op, BinaryOp::Div | BinaryOp::Rem) {
            let name = match (op, signed) {
                (BinaryOp::Div, true) => "__divti3",
                (BinaryOp::Div, false) => "__udivti3",
                (_, true) => "__modti3",
                _ => "__umodti3",
            };
            let (alo, ahi) = Self::wide_halves(c, a);
            let (blo, bhi) = Self::wide_halves(c, bv);
            let (lo, hi) = self.libcall_wide(c, name, vec![Type::I64; 4], vec![alo, ahi, blo, bhi]);
            return Self::wide_value(c, lo, hi);
        }
        if matches!(op, BinaryOp::Shl | BinaryOp::Shr) {
            let n = Self::shift_amount(c, bv);
            let (lo, hi) = Self::wide_halves(c, a);
            let b = c.block();
            let mut i = c.f.ins(b);
            // The amount modulo 128 (C: undefined from 128 on), its part
            // below 64, and whether it is 64 or more.
            let k127 = i.iconst(Type::I64, 127);
            let k63 = i.iconst(Type::I64, 63);
            let k64 = i.iconst(Type::I64, 64);
            let k1 = i.iconst(Type::I64, 1);
            let zero = i.iconst(Type::I64, 0);
            let n = i.int_binary(IntBinOp::And, n, k127);
            let s = i.int_binary(IntBinOp::And, n, k63);
            let big = i.icmp(IntCC::Uge, n, k64);
            let back = i.int_binary(IntBinOp::Sub, k63, s);
            let (rlo, rhi) = if op == BinaryOp::Shl {
                // hi:lo << s, the bits leaving lo entering hi (`(lo >> 1) >>
                // (63 - s)` is `lo >> (64 - s)` without a shift by 64).
                let lo_s = i.int_binary(IntBinOp::Shl, lo, s);
                let hi_s = i.int_binary(IntBinOp::Shl, hi, s);
                let lo1 = i.int_binary(IntBinOp::Ushr, lo, k1);
                let carry = i.int_binary(IntBinOp::Ushr, lo1, back);
                let hi_s = i.int_binary(IntBinOp::Or, hi_s, carry);
                (i.select(big, zero, lo_s), i.select(big, lo_s, hi_s))
            } else {
                let hi_s = i.int_binary(if signed { IntBinOp::Sshr } else { IntBinOp::Ushr }, hi, s);
                let lo_s = i.int_binary(IntBinOp::Ushr, lo, s);
                let hi1 = i.int_binary(IntBinOp::Shl, hi, k1);
                let carry = i.int_binary(IntBinOp::Shl, hi1, back);
                let lo_s = i.int_binary(IntBinOp::Or, lo_s, carry);
                let fill = if signed { i.int_binary(IntBinOp::Sshr, hi, k63) } else { zero };
                (i.select(big, hi_s, lo_s), i.select(big, fill, hi_s))
            };
            return Self::wide_value(c, rlo, rhi);
        }
        let (alo, ahi) = Self::wide_halves(c, a);
        let (blo, bhi) = Self::wide_halves(c, bv);
        let (lo, hi) = match op {
            BinaryOp::Add | BinaryOp::Sub => {
                let b = c.block();
                let mut i = c.f.ins(b);
                let iop = if op == BinaryOp::Add { IntBinOp::Add } else { IntBinOp::Sub };
                let lo = i.int_binary(iop, alo, blo);
                // Carry out of the low half (a + b < a) or borrow (a < b).
                let flag = if op == BinaryOp::Add { i.icmp(IntCC::Ult, lo, alo) } else { i.icmp(IntCC::Ult, alo, blo) };
                let flag = i.cast(CastOp::Zext, flag, Type::I64);
                let hi = i.int_binary(iop, ahi, bhi);
                (lo, i.int_binary(iop, hi, flag))
            }
            BinaryOp::Mul => {
                // (ahi·2^64 + alo)(bhi·2^64 + blo) mod 2^128.
                let cross = Self::umulh(c, alo, blo);
                let b = c.block();
                let mut i = c.f.ins(b);
                let lo = i.int_binary(IntBinOp::Mul, alo, blo);
                let t1 = i.int_binary(IntBinOp::Mul, alo, bhi);
                let t2 = i.int_binary(IntBinOp::Mul, ahi, blo);
                let hi = i.int_binary(IntBinOp::Add, cross, t1);
                (lo, i.int_binary(IntBinOp::Add, hi, t2))
            }
            BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                let iop = match op {
                    BinaryOp::BitAnd => IntBinOp::And,
                    BinaryOp::BitOr => IntBinOp::Or,
                    _ => IntBinOp::Xor,
                };
                let b = c.block();
                let mut i = c.f.ins(b);
                (i.int_binary(iop, alo, blo), i.int_binary(iop, ahi, bhi))
            }
            other => unreachable!("{other:?} on __int128"),
        };
        Self::wide_value(c, lo, hi)
    }

    /// `-a` and `~a`.
    pub(super) fn wide_unary(c: &mut FnCtx, neg: bool, a: Value) -> Value {
        let (lo, hi) = Self::wide_halves(c, a);
        let b = c.block();
        let mut i = c.f.ins(b);
        let (nlo, nhi) = if neg {
            // 0 - a: borrow out of the low half unless it is zero.
            let zero = i.iconst(Type::I64, 0);
            let nlo = i.int_binary(IntBinOp::Sub, zero, lo);
            let borrow = i.icmp(IntCC::Ne, lo, zero);
            let borrow = i.cast(CastOp::Zext, borrow, Type::I64);
            let nhi = i.int_binary(IntBinOp::Sub, zero, hi);
            (nlo, i.int_binary(IntBinOp::Sub, nhi, borrow))
        } else {
            (i.bnot(lo), i.bnot(hi))
        };
        Self::wide_value(c, nlo, nhi)
    }

    /// `a op b` (a comparison) on 128-bit values, as an `i1`.
    pub(super) fn wide_compare(c: &mut FnCtx, op: BinaryOp, signed: bool, a: Value, bv: Value) -> Value {
        let (alo, ahi) = Self::wide_halves(c, a);
        let (blo, bhi) = Self::wide_halves(c, bv);
        let b = c.block();
        let mut i = c.f.ins(b);
        match op {
            BinaryOp::Eq | BinaryOp::Ne => {
                let x = i.int_binary(IntBinOp::Xor, alo, blo);
                let y = i.int_binary(IntBinOp::Xor, ahi, bhi);
                let d = i.int_binary(IntBinOp::Or, x, y);
                let zero = i.iconst(Type::I64, 0);
                i.icmp(if op == BinaryOp::Eq { IntCC::Eq } else { IntCC::Ne }, d, zero)
            }
            _ => {
                // The high halves decide unless they are equal; then the low
                // halves, unsigned.
                let (strict_hi, lo_cc) = match (op, signed) {
                    (BinaryOp::Lt, true) => (IntCC::Slt, IntCC::Ult),
                    (BinaryOp::Le, true) => (IntCC::Slt, IntCC::Ule),
                    (BinaryOp::Gt, true) => (IntCC::Sgt, IntCC::Ugt),
                    (BinaryOp::Ge, true) => (IntCC::Sgt, IntCC::Uge),
                    (BinaryOp::Lt, false) => (IntCC::Ult, IntCC::Ult),
                    (BinaryOp::Le, false) => (IntCC::Ult, IntCC::Ule),
                    (BinaryOp::Gt, false) => (IntCC::Ugt, IntCC::Ugt),
                    (BinaryOp::Ge, false) => (IntCC::Ugt, IntCC::Uge),
                    (other, _) => unreachable!("comparison {other:?}"),
                };
                let hi_decides = i.icmp(strict_hi, ahi, bhi);
                let hi_equal = i.icmp(IntCC::Eq, ahi, bhi);
                let lo_holds = i.icmp(lo_cc, alo, blo);
                let tie = i.int_binary(IntBinOp::And, hi_equal, lo_holds);
                i.int_binary(IntBinOp::Or, hi_decides, tie)
            }
        }
    }

    /// Call the libgcc function `name` (declared on first use) that returns
    /// a 128-bit integer in `rax:rdx`.
    fn libcall_wide(&mut self, c: &mut FnCtx, name: &str, params: Vec<Type>, args: Vec<Value>) -> (Value, Value) {
        let mut sig = Signature::new(params, Some(Type::I64), false);
        sig.ret2 = Some(Type::I64);
        let f = self.libcall_ref(name, sig);
        let b = c.block();
        let lo = c.f.ins(b).call(f, args, Some(Type::I64)).expect("result");
        let hi = c.f.ins(b).result2(lo, Type::I64);
        (lo, hi)
    }

    /// A function of the run-time library, declared in the module once.
    pub(super) fn libcall_ref(&mut self, name: &str, sig: Signature) -> FuncRef {
        if let Some(f) = self.module.find_function(name) {
            return f;
        }
        self.module.declare_function(name, sig, Linkage::Import)
    }

    /// Convert the 128-bit value `v` (signed or not) to the floating type `to`.
    pub(super) fn wide_to_float(&mut self, c: &mut FnCtx, v: Value, signed: bool, to: Type) -> Value {
        let name = match (to, signed) {
            (Type::F32, true) => "__floattisf",
            (Type::F32, false) => "__floatuntisf",
            (Type::F64, true) => "__floattidf",
            (Type::F64, false) => "__floatuntidf",
            (Type::F80, true) => "__floattixf",
            (_, _) => "__floatuntixf",
        };
        let (lo, hi) = Self::wide_halves(c, v);
        let f = self.libcall_ref(name, Signature::new(vec![Type::I64, Type::I64], Some(to), false));
        let b = c.block();
        c.f.ins(b).call(f, vec![lo, hi], Some(to)).expect("result")
    }

    /// Convert the floating value `v` to a 128-bit integer (C: undefined
    /// outside the range; this is what the libgcc function computes, as
    /// with gcc).
    pub(super) fn wide_from_float(&mut self, c: &mut FnCtx, v: Value, signed: bool) -> Value {
        let from = c.f.value_type(v);
        let name = match (from, signed) {
            (Type::F32, true) => "__fixsfti",
            (Type::F32, false) => "__fixunssfti",
            (Type::F64, true) => "__fixdfti",
            (Type::F64, false) => "__fixunsdfti",
            (Type::F80, true) => "__fixxfti",
            (_, _) => "__fixunsxfti",
        };
        let (lo, hi) = self.libcall_wide(c, name, vec![from], vec![v]);
        Self::wide_value(c, lo, hi)
    }

    /// `switch` on a 128-bit value whose case values all fit 64 bits (sema
    /// checks it): when the value does not fit 64 bits — as a signed value
    /// for `__int128`, as an unsigned one otherwise — no case matches and
    /// control goes to `default`; else the switch on the low half decides.
    /// Returns the low half, in the block where the switch continues.
    pub(super) fn wide_switch_value(c: &mut FnCtx, v: Value, signed: bool, default: Block) -> Value {
        let (lo, hi) = Self::wide_halves(c, v);
        let b = c.block();
        let expected_hi = if signed {
            let k63 = c.f.ins(b).iconst(Type::I64, 63);
            c.f.ins(b).int_binary(IntBinOp::Sshr, lo, k63)
        } else {
            c.f.ins(b).iconst(Type::I64, 0)
        };
        let fits = c.f.ins(b).icmp(IntCC::Eq, hi, expected_hi);
        let next = c.f.create_block();
        c.f.ins(b).condbr(fits, next, vec![], default, vec![]);
        c.cur = None;
        c.switch_to(next);
        lo
    }

    /// A conversion from or to a 128-bit integer type.
    pub(super) fn convert_wide(&mut self, c: &mut FnCtx, v: Value, from: TypeId, to: TypeId) -> Value {
        let (fw, tw) = (self.types.is_wide_int(from), self.types.is_wide_int(to));
        let signed = |s: &Self, t: TypeId| matches!(s.types.kind(t), TypeKind::Int(k) if k.is_signed());
        if fw && tw {
            // Same bits: only the reading of them changes.
            return v;
        }
        if fw {
            return match self.types.kind(to).clone() {
                TypeKind::Int(IntKind::Bool) => {
                    let nz = Self::wide_nonzero(c, v);
                    let b = c.block();
                    c.f.ins(b).cast(CastOp::Zext, nz, Type::I8)
                }
                TypeKind::Int(k) => {
                    let lo = Self::wide_halves(c, v).0;
                    let t = int_type(k);
                    if t == Type::I64 {
                        lo
                    } else {
                        let b = c.block();
                        c.f.ins(b).cast(CastOp::Trunc, lo, t)
                    }
                }
                TypeKind::Float(_) => {
                    let t = self.fir_type(to);
                    let s = signed(self, from);
                    self.wide_to_float(c, v, s, t)
                }
                TypeKind::Pointer(_) => {
                    let lo = Self::wide_halves(c, v).0;
                    let b = c.block();
                    c.f.ins(b).cast(CastOp::IntToPtr, lo, Type::Ptr)
                }
                other => panic!("conversion of __int128 to {other:?}"),
            };
        }
        match self.types.kind(from).clone() {
            TypeKind::Int(k) => Self::wide_from_int(c, v, k.is_signed()),
            TypeKind::Float(_) => {
                let s = signed(self, to);
                self.wide_from_float(c, v, s)
            }
            // A pointer is sign-extended to a wider integer, as gcc does.
            TypeKind::Pointer(_) | TypeKind::Array(..) | TypeKind::Function(_) => {
                let b = c.block();
                let i = c.f.ins(b).cast(CastOp::PtrToInt, v, Type::I64);
                Self::wide_from_int(c, i, true)
            }
            other => panic!("conversion of {other:?} to __int128"),
        }
    }
}
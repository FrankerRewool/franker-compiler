//! GNU builtins (docs/COMPAT_AUDIT.md G7): the bit operations, `alloca`,
//! the frame and return addresses, `__builtin_trap` and
//! `__builtin_unreachable`, and the overflow-checking arithmetic.

use super::*;
use frc_ir::IntUnOp;
use frc_sema::hir::{BuiltinOp, OverflowOp};

/// Integer instructions appended to one block, on 64-bit values.
struct Ops<'a> {
    f: &'a mut Function,
    b: Block,
}

impl Ops<'_> {
    fn k(&mut self, v: i64) -> Value {
        self.f.ins(self.b).iconst(Type::I64, v)
    }

    fn bin(&mut self, op: IntBinOp, x: Value, y: Value) -> Value {
        self.f.ins(self.b).int_binary(op, x, y)
    }

    /// The `i1` result of comparing two 64-bit values.
    fn cmp(&mut self, cc: IntCC, x: Value, y: Value) -> Value {
        self.f.ins(self.b).icmp(cc, x, y)
    }

    fn sel(&mut self, cond: Value, x: Value, y: Value) -> Value {
        self.f.ins(self.b).select(cond, x, y)
    }

    fn cast(&mut self, op: CastOp, v: Value, to: Type) -> Value {
        self.f.ins(self.b).cast(op, v, to)
    }

    /// `v` as the 64-bit pattern of the value it holds in a type of the
    /// given signedness.
    fn ext64(&mut self, v: Value, signed: bool) -> Value {
        if self.f.value_type(v) == Type::I64 {
            v
        } else {
            self.cast(if signed { CastOp::Sext } else { CastOp::Zext }, v, Type::I64)
        }
    }
}

impl Lowerer<'_> {
    /// A builtin of [`BuiltinOp`]; the value it has (none for a `void` one).
    pub(super) fn builtin(&mut self, c: &mut FnCtx, op: BuiltinOp, args: &[Expr]) -> Option<Value> {
        match op {
            BuiltinOp::Unreachable | BuiltinOp::Trap => {
                let b = c.block();
                if op == BuiltinOp::Unreachable {
                    c.f.ins(b).unreachable();
                } else {
                    c.f.ins(b).trap();
                }
                // What follows is dead: a fresh block, removed later.
                c.cur = None;
                None
            }
            BuiltinOp::Alloca(align) => {
                let n = self.expr(c, &args[0]).expect("size");
                let b = c.block();
                Some(c.f.ins(b).alloca(n, align))
            }
            BuiltinOp::FrameAddress(level) => {
                let b = c.block();
                Some(Self::frame_up(c, b, level))
            }
            BuiltinOp::ReturnAddress(level) => {
                let b = c.block();
                if level == 0 {
                    return Some(c.f.ins(b).return_addr());
                }
                // The return address of that frame sits above its saved frame pointer.
                let fp = Self::frame_up(c, b, level);
                Some(c.f.ins(b).load(Type::Ptr, fp, 8))
            }
            BuiltinOp::Bswap => {
                let v = self.expr(c, &args[0]).expect("operand");
                let b = c.block();
                Some(c.f.ins(b).int_unary(IntUnOp::Bswap, v))
            }
            BuiltinOp::Clz | BuiltinOp::Ctz | BuiltinOp::Popcount | BuiltinOp::Parity | BuiltinOp::Ffs | BuiltinOp::Clrsb => {
                let v = self.expr(c, &args[0]).expect("operand");
                let b = c.block();
                let t = c.f.value_type(v);
                let r = match op {
                    BuiltinOp::Clz => c.f.ins(b).int_unary(IntUnOp::Clz, v),
                    BuiltinOp::Ctz => c.f.ins(b).int_unary(IntUnOp::Ctz, v),
                    BuiltinOp::Popcount => c.f.ins(b).int_unary(IntUnOp::Popcnt, v),
                    BuiltinOp::Parity => {
                        let n = c.f.ins(b).int_unary(IntUnOp::Popcnt, v);
                        let one = c.f.ins(b).iconst(t, 1);
                        c.f.ins(b).int_binary(IntBinOp::And, n, one)
                    }
                    // The index of the least significant one bit plus one; 0 for 0.
                    BuiltinOp::Ffs => {
                        let n = c.f.ins(b).int_unary(IntUnOp::Ctz, v);
                        let one = c.f.ins(b).iconst(t, 1);
                        let n1 = c.f.ins(b).int_binary(IntBinOp::Add, n, one);
                        let zero = c.f.ins(b).iconst(t, 0);
                        let is_zero = c.f.ins(b).icmp(IntCC::Eq, v, zero);
                        c.f.ins(b).select(is_zero, zero, n1)
                    }
                    // Leading bits equal to the sign bit, not counting it:
                    // `clz(x ^ (x >> (w - 1))) - 1`.
                    _ => {
                        let sh = c.f.ins(b).iconst(t, i64::from(t.bits() - 1));
                        let s = c.f.ins(b).int_binary(IntBinOp::Sshr, v, sh);
                        let y = c.f.ins(b).int_binary(IntBinOp::Xor, v, s);
                        let n = c.f.ins(b).int_unary(IntUnOp::Clz, y);
                        let one = c.f.ins(b).iconst(t, 1);
                        c.f.ins(b).int_binary(IntBinOp::Sub, n, one)
                    }
                };
                // The value is an `int`.
                Some(if t == Type::I32 { r } else { c.f.ins(b).cast(CastOp::Trunc, r, Type::I32) })
            }
        }
    }

    /// The frame pointer of the function `level` calls up: the saved frame
    /// pointers form a chain (every frame of FRC code keeps one; so does
    /// gcc's at -O0, but not necessarily at -O2: `level > 0` is as unsafe as
    /// it is with gcc).
    fn frame_up(c: &mut FnCtx, b: Block, level: u32) -> Value {
        let mut fp = c.f.ins(b).frame_addr();
        for _ in 0..level {
            fp = c.f.ins(b).load(Type::Ptr, fp, 0);
        }
        fp
    }

    fn is_signed_int(&self, t: TypeId) -> bool {
        self.types.int_kind(t).is_some_and(IntKind::is_signed)
    }

    /// `__builtin_add_overflow(a, b, &r)` and the like: the wrapped result
    /// is stored through `dest` (when there is one) and the value is whether
    /// the exact result differs from it, as an `_Bool`.
    ///
    /// With operands of at most 32 bits the exact result fits 64 bits (a
    /// product of two unsigned operands is taken as unsigned, every other
    /// one as signed) and is compared against the range of the result type.
    /// With a 64-bit operand each operand is split into a sign and a
    /// magnitude; the sum or difference of magnitudes is a magnitude and a
    /// carry, a product is checked by dividing back. The result stored is
    /// the low bits of the 64-bit operation either way.
    pub(super) fn overflow(&mut self, c: &mut FnCtx, op: OverflowOp, lhs: &Expr, rhs: &Expr, dest: Option<&Expr>, result: TypeId) -> Value {
        let a = self.expr(c, lhs).expect("operand");
        let bv = self.expr(c, rhs).expect("operand");
        let d = dest.map(|d| self.expr(c, d).expect("destination pointer"));
        let (sa, sb) = (self.is_signed_int(lhs.type_id()), self.is_signed_int(rhs.type_id()));
        let rk = self.types.int_kind(result).expect("integer result type");
        let (rbits, rsigned) = (rk.bits(), rk.is_signed());
        let rt = self.fir_type(result);
        let narrow = c.f.value_type(a).bits() <= 32 && c.f.value_type(bv).bits() <= 32;
        let b = c.block();
        let mut o = Ops { f: &mut c.f, b };
        let (a64, b64) = (o.ext64(a, sa), o.ext64(bv, sb));
        let int_op = match op {
            OverflowOp::Add => IntBinOp::Add,
            OverflowOp::Sub => IntBinOp::Sub,
            OverflowOp::Mul => IntBinOp::Mul,
        };
        // The low 64 bits of the exact result.
        let x = o.bin(int_op, a64, b64);
        let bad = if narrow {
            // `x` is exact: as unsigned for a product of unsigned operands,
            // else as signed.
            let unsigned_domain = op == OverflowOp::Mul && !sa && !sb;
            match (rsigned, rbits, unsigned_domain) {
                // Every unsigned 64-bit value fits an unsigned 64-bit result,
                // every signed one a signed 64-bit result.
                (false, 64, true) | (true, 64, false) => o.f.ins(o.b).iconst(Type::I1, 0),
                // Below zero as signed (or, for unsigned `x`, 2^63 and up).
                (false, 64, false) | (true, 64, true) => {
                    let zero = o.k(0);
                    o.cmp(IntCC::Slt, x, zero)
                }
                // `x` as unsigned: negative ones are huge.
                (false, r, _) => {
                    let lim = o.k(1i64 << r);
                    o.cmp(IntCC::Uge, x, lim)
                }
                (true, r, true) => {
                    let lim = o.k(1i64 << (r - 1));
                    o.cmp(IntCC::Uge, x, lim)
                }
                // -2^(r-1) <= x < 2^(r-1)  <=>  x + 2^(r-1) < 2^r (unsigned).
                (true, r, false) => {
                    let bias = o.k(1i64 << (r - 1));
                    let t = o.bin(IntBinOp::Add, x, bias);
                    let lim = o.k(1i64 << r);
                    o.cmp(IntCC::Uge, t, lim)
                }
            }
        } else {
            let zero = o.k(0);
            let k63 = o.k(63);
            // Sign (0 or 1) and magnitude of each operand.
            let split = |o: &mut Ops<'_>, v: Value, signed: bool| -> (Value, Value) {
                if signed {
                    let neg = o.bin(IntBinOp::Ushr, v, k63);
                    let m = o.bin(IntBinOp::Sshr, v, k63);
                    let t = o.bin(IntBinOp::Xor, v, m);
                    (neg, o.bin(IntBinOp::Sub, t, m))
                } else {
                    (zero, v)
                }
            };
            let (na, ma) = split(&mut o, a64, sa);
            let (nb, mb) = split(&mut o, b64, sb);
            let (neg, mag, ovf) = match op {
                OverflowOp::Add | OverflowOp::Sub => {
                    // a ± b as (±ma) + (±mb).
                    let nb2 = if op == OverflowOp::Add {
                        nb
                    } else {
                        let one = o.k(1);
                        o.bin(IntBinOp::Xor, nb, one)
                    };
                    let same = o.cmp(IntCC::Eq, na, nb2);
                    let sum = o.bin(IntBinOp::Add, ma, mb);
                    let carry = o.cmp(IntCC::Ult, sum, ma);
                    let ge = o.cmp(IntCC::Uge, ma, mb);
                    let d1 = o.bin(IntBinOp::Sub, ma, mb);
                    let d2 = o.bin(IntBinOp::Sub, mb, ma);
                    let dmag = o.sel(ge, d1, d2);
                    let dneg = o.sel(ge, na, nb2);
                    let mag = o.sel(same, sum, dmag);
                    let neg = o.sel(same, na, dneg);
                    let ovf = o.bin(IntBinOp::And, carry, same);
                    (neg, mag, ovf)
                }
                OverflowOp::Mul => {
                    let neg = o.bin(IntBinOp::Xor, na, nb);
                    let mag = o.bin(IntBinOp::Mul, ma, mb);
                    // The product of the magnitudes fits 64 bits iff dividing
                    // it by one factor gives the other one back.
                    let nz = o.cmp(IntCC::Ne, ma, zero);
                    let one = o.k(1);
                    let div = o.sel(nz, ma, one);
                    let q = o.bin(IntBinOp::Udiv, mag, div);
                    let mism = o.cmp(IntCC::Ne, q, mb);
                    let ovf = o.bin(IntBinOp::And, nz, mism);
                    (neg, mag, ovf)
                }
            };
            if rsigned {
                // |x| <= 2^(r-1) - 1 for a nonnegative x, 2^(r-1) for a negative one.
                let base = o.k(((1u64 << (rbits - 1)) - 1) as i64);
                let lim = o.bin(IntBinOp::Add, base, neg);
                let big = o.cmp(IntCC::Ugt, mag, lim);
                o.bin(IntBinOp::Or, ovf, big)
            } else {
                // Not negative (zero is not), below 2^r.
                let negative = o.cmp(IntCC::Ne, neg, zero);
                let nonzero = o.cmp(IntCC::Ne, mag, zero);
                let negnz = o.bin(IntBinOp::And, negative, nonzero);
                let mut bad = o.bin(IntBinOp::Or, ovf, negnz);
                if rbits < 64 {
                    let lim = o.k(1i64 << rbits);
                    let big = o.cmp(IntCC::Uge, mag, lim);
                    bad = o.bin(IntBinOp::Or, bad, big);
                }
                bad
            }
        };
        let stored = if rt == Type::I64 { x } else { o.cast(CastOp::Trunc, x, rt) };
        if let Some(d) = d {
            o.f.ins(o.b).store(stored, d, 0);
        }
        o.cast(CastOp::Zext, bad, Type::I8)
    }
}

//! Division and remainder by constants without a divide instruction.
//!
//! `div`/`idiv` take 20–90 cycles on x86-64 and do not pipeline; a
//! multiplication and shifts take a few. Rewritten here (exact for every
//! dividend, Hacker's Delight 2nd ed., 10-1, 10-4, 10-8):
//!
//! * `sdiv x, 2^k` (i32/i64, 1 <= k < bits): `(x + ((x >> (bits-1)) >>u
//!   (bits-k))) >> k` — the bias makes the shift round toward zero;
//!   `srem x, 2^k` = `x - (q << k)`;
//! * i32 `udiv`/`sdiv`/`urem`/`srem` by any other constant (not 0, ±1,
//!   `i32::MIN`): the high half of a 64-bit product with a "magic"
//!   multiplier, a shift and (signed) a correction; the remainder is `x -
//!   q * d`.
//!
//! Division by zero is left alone (it traps). `INT_MIN / -1` (undefined in
//! C) is not rewritten either: -1 is excluded. i64 division by other
//! constants needs the high half of a 128-bit product: FIR has `umulhi`
//! since audit R3a, but this rewrite does not use it yet (the division is
//! left to the backend's `div`).

use frc_ir::{CastOp, Function, Inst, InstKind, IntBinOp, Type, Value};

/// Unsigned magic: (m, add, s); q = mulhu(x, m) >> s, or with `add`:
/// t = mulhu(x, m); q = (((x - t) >> 1) + t) >> (s - 1).
pub(crate) fn magic_u32(d: u32) -> (u32, bool, u32) {
    debug_assert!(d > 1);
    let d64 = u64::from(d);
    let two31 = 1u64 << 31;
    let nc: u64 = (1u64 << 32) - 1 - ((1u64 << 32) - d64) % d64;
    let mut p: u32 = 31;
    let mut q1 = two31 / nc;
    let mut r1 = two31 - q1 * nc;
    let mut q2 = (two31 - 1) / d64;
    let mut r2 = (two31 - 1) - q2 * d64;
    let mut add = false;
    loop {
        p += 1;
        if r1 >= nc - r1 {
            q1 = 2 * q1 + 1;
            r1 = 2 * r1 - nc;
        } else {
            q1 *= 2;
            r1 *= 2;
        }
        if r2 + 1 >= d64 - r2 {
            if q2 >= two31 - 1 {
                add = true;
            }
            q2 = 2 * q2 + 1;
            r2 = 2 * r2 + 1 - d64;
        } else {
            if q2 >= two31 {
                add = true;
            }
            q2 *= 2;
            r2 = 2 * r2 + 1;
        }
        let delta = d64 - 1 - r2;
        if !(p < 64 && (q1 < delta || (q1 == delta && r1 == 0))) {
            break;
        }
    }
    ((q2 + 1) as u32, add, p - 32)
}

/// Signed magic: (m, s); q = mulhs(x, m), then `+ x` when d > 0 and m < 0,
/// `- x` when d < 0 and m > 0; q >>= s; q += q >>u 31.
pub(crate) fn magic_s32(d: i32) -> (i32, u32) {
    debug_assert!(d != 0 && d != 1 && d != -1);
    let two31: u64 = 1 << 31;
    let ad = u64::from(d.unsigned_abs());
    let t = two31 + u64::from((d as u32) >> 31);
    let anc = t - 1 - t % ad;
    let mut p: u32 = 31;
    let mut q1 = two31 / anc;
    let mut r1 = two31 - q1 * anc;
    let mut q2 = two31 / ad;
    let mut r2 = two31 - q2 * ad;
    loop {
        p += 1;
        q1 *= 2;
        r1 *= 2;
        if r1 >= anc {
            q1 += 1;
            r1 -= anc;
        }
        q2 *= 2;
        r2 *= 2;
        if r2 >= ad {
            q2 += 1;
            r2 -= ad;
        }
        let delta = ad - r2;
        if !(q1 < delta || (q1 == delta && r1 == 0)) {
            break;
        }
    }
    let m = (q2 + 1) as u32 as i32;
    (if d < 0 { m.wrapping_neg() } else { m }, p - 32)
}

/// Instructions created in front of the one being rewritten.
struct Emit<'a> {
    f: &'a mut Function,
    out: &'a mut Vec<Inst>,
}

impl Emit<'_> {
    fn inst(&mut self, kind: InstKind, ty: Type) -> Value {
        let (i, r) = self.f.create_inst(kind, Some(ty));
        self.out.push(i);
        r.expect("result")
    }
    fn k(&mut self, ty: Type, v: i64) -> Value {
        self.inst(InstKind::Iconst(super::wrap(i128::from(v), ty)), ty)
    }
    fn bin(&mut self, op: IntBinOp, lhs: Value, rhs: Value, ty: Type) -> Value {
        self.inst(InstKind::IntBinary { op, lhs, rhs }, ty)
    }
    fn shift(&mut self, op: IntBinOp, x: Value, by: u32, ty: Type) -> Value {
        let c = self.k(ty, i64::from(by));
        self.bin(op, x, c, ty)
    }
    /// High 32 bits of the 64-bit product of i32 `x` (zero- or
    /// sign-extended) and the constant `m`.
    fn mulhi32(&mut self, x: Value, m: i64, signed: bool) -> Value {
        let w = self.inst(InstKind::Cast { op: if signed { CastOp::Sext } else { CastOp::Zext }, arg: x }, Type::I64);
        let mk = self.k(Type::I64, m);
        let p = self.bin(IntBinOp::Mul, w, mk, Type::I64);
        let h = self.shift(if signed { IntBinOp::Sshr } else { IntBinOp::Ushr }, p, 32, Type::I64);
        self.inst(InstKind::Cast { op: CastOp::Trunc, arg: h }, Type::I32)
    }
}

/// What replaces a division or remainder by a constant.
pub(crate) enum Rewrite {
    /// The instruction becomes this one (it keeps its result value).
    Kind(InstKind),
    /// The instruction's result is this value (computed in front of it).
    Value(Value),
}

/// The rewrite of `x op d` (`op` a division or remainder, `d` the
/// constant): new instructions go to `out` (in front of the instruction),
/// or `None` and nothing is added.
pub(crate) fn expand(f: &mut Function, out: &mut Vec<Inst>, op: IntBinOp, x: Value, d: i64, ty: Type) -> Option<Rewrite> {
    if !matches!(ty, Type::I32 | Type::I64) {
        return None;
    }
    let bits = ty.bits();
    let rem = matches!(op, IntBinOp::Srem | IntBinOp::Urem);
    if matches!(op, IntBinOp::Sdiv | IntBinOp::Srem) {
        let sd = super::wrap(i128::from(d), ty);
        if sd > 1 && (sd as u64).is_power_of_two() {
            // Round toward zero: add 2^k - 1 to negative dividends first.
            let k = sd.trailing_zeros();
            let mut e = Emit { f, out };
            let sign = e.shift(IntBinOp::Sshr, x, bits - 1, ty);
            let bias = e.shift(IntBinOp::Ushr, sign, bits - k, ty);
            let t = e.bin(IntBinOp::Add, x, bias, ty);
            return Some(if rem {
                // x - (t & -2^k): the quotient times 2^k.
                let mask = e.k(ty, -sd);
                let m = e.bin(IntBinOp::And, t, mask, ty);
                Rewrite::Kind(InstKind::IntBinary { op: IntBinOp::Sub, lhs: x, rhs: m })
            } else {
                let kc = e.k(ty, i64::from(k));
                Rewrite::Kind(InstKind::IntBinary { op: IntBinOp::Sshr, lhs: t, rhs: kc })
            });
        }
        if ty != Type::I32 || (-1..=1).contains(&sd) || sd.unsigned_abs().is_power_of_two() {
            return None;
        }
        let d32 = sd as i32;
        let (m, s) = magic_s32(d32);
        let mut e = Emit { f, out };
        let mut q = e.mulhi32(x, i64::from(m), true);
        if d32 > 0 && m < 0 {
            q = e.bin(IntBinOp::Add, q, x, ty);
        } else if d32 < 0 && m > 0 {
            q = e.bin(IntBinOp::Sub, q, x, ty);
        }
        if s > 0 {
            q = e.shift(IntBinOp::Sshr, q, s, ty);
        }
        let sign = e.shift(IntBinOp::Ushr, q, 31, ty);
        if !rem {
            return Some(Rewrite::Kind(InstKind::IntBinary { op: IntBinOp::Add, lhs: q, rhs: sign }));
        }
        let q = e.bin(IntBinOp::Add, q, sign, ty);
        let dk = e.k(ty, sd);
        let p = e.bin(IntBinOp::Mul, q, dk, ty);
        return Some(Rewrite::Kind(InstKind::IntBinary { op: IntBinOp::Sub, lhs: x, rhs: p }));
    }
    // Unsigned (powers of two are instcombine's shift and mask).
    let ud = super::zext_bits(d, ty);
    if ty != Type::I32 || ud < 2 || ud.is_power_of_two() {
        return None;
    }
    let (m, add, s) = magic_u32(ud as u32);
    let mut e = Emit { f, out };
    let t = e.mulhi32(x, i64::from(m), false);
    let q = if add {
        let diff = e.bin(IntBinOp::Sub, x, t, ty);
        let half = e.shift(IntBinOp::Ushr, diff, 1, ty);
        let sum = e.bin(IntBinOp::Add, half, t, ty);
        if s > 1 { e.shift(IntBinOp::Ushr, sum, s - 1, ty) } else { sum }
    } else if s > 0 {
        e.shift(IntBinOp::Ushr, t, s, ty)
    } else {
        t
    };
    if !rem {
        return Some(Rewrite::Value(q));
    }
    let dk = e.k(ty, ud as i64);
    let p = e.bin(IntBinOp::Mul, q, dk, ty);
    Some(Rewrite::Kind(InstKind::IntBinary { op: IntBinOp::Sub, lhs: x, rhs: p }))
}

#[cfg(test)]
mod tests {
    use super::{magic_s32, magic_u32};

    fn udiv(x: u32, d: u32) -> u32 {
        let (m, add, s) = magic_u32(d);
        let t = ((u64::from(x) * u64::from(m)) >> 32) as u32;
        if add { ((x.wrapping_sub(t) >> 1).wrapping_add(t)) >> (s - 1) } else { t >> s }
    }

    fn sdiv(x: i32, d: i32) -> i32 {
        let (m, s) = magic_s32(d);
        let mut q = ((i64::from(x) * i64::from(m)) >> 32) as i32;
        if d > 0 && m < 0 {
            q = q.wrapping_add(x);
        }
        if d < 0 && m > 0 {
            q = q.wrapping_sub(x);
        }
        q >>= s;
        q.wrapping_add(((q as u32) >> 31) as i32)
    }

    /// The magic numbers give the exact quotient: divisors 2..3000, 2^k±1,
    /// large and random ones, both signs; dividends at the limits, around
    /// multiples of the divisor and random.
    #[test]
    fn magic_numbers_divide_exactly() {
        let mut seed: u64 = 0x1234_5678_9abc_def0;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut ds: Vec<u32> = (2..3000).collect();
        for k in 2..32 {
            ds.push((1u32 << k) - 1);
            ds.push((1u32 << k) + 1);
        }
        ds.extend([u32::MAX, u32::MAX - 1, 0x8000_0001, 641, 6_700_417, 1_000_003]);
        for _ in 0..1000 {
            ds.push((rnd() as u32).max(2));
        }
        let mut xs: Vec<u32> = vec![0, 1, 2, 3, u32::MAX, u32::MAX - 1, 0x7fff_ffff, 0x8000_0000, 0x8000_0001];
        for _ in 0..64 {
            xs.push(rnd() as u32);
        }
        for &d in &ds {
            let mut xs2 = xs.clone();
            for k in 1..4u32 {
                xs2.push(d.wrapping_mul(k));
                xs2.push(d.wrapping_mul(k).wrapping_sub(1));
            }
            for &x in &xs2 {
                assert_eq!(udiv(x, d), x / d, "{x} / {d}");
            }
            for sd in [d as i32, (d as i32).wrapping_neg()] {
                if matches!(sd, -1..=1) || sd == i32::MIN || sd.unsigned_abs().is_power_of_two() {
                    continue;
                }
                for &x in &xs2 {
                    let x = x as i32;
                    assert_eq!(sdiv(x, sd), x / sd, "{x} / {sd}");
                }
            }
        }
    }
}

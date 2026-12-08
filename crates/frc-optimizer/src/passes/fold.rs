//! Shared constant evaluation of single FIR instructions, used by SCCP and
//! the peephole passes. Semantics match the backends exactly:
//! two's-complement wrapping, `i1` is 0/1, float→int conversions saturate
//! (NaN → 0), shifts by ≥ width are left unfolded. `f80` values are
//! computed by `frc_float::F80` (the x87 unit's results), never in `f64`.

use super::{fold_int_binary, wrap, zext_bits};
use frc_ir::{CastOp, FloatBinOp, Function, InstKind, Type, Value, F80};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum C {
    I(i64),
    /// An `f32` or `f64` value (`f32` values are exact `f64`s).
    F(f64),
    /// An `f80` value.
    X(F80),
}

/// Saturating `f80` → int conversion into a `bits`-wide result (FIR
/// `fptosi`/`fptoui`: truncate, saturate, NaN → 0).
pub(crate) fn sat_x87_to_int(x: F80, bits: u32, signed: bool) -> i64 {
    if x.is_nan() {
        return 0;
    }
    let (min, max): (i128, i128) = if signed { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) };
    let t = match x.to_i128_trunc() {
        Some(t) => t,
        // Infinite or beyond 2^127.
        None if x.is_sign_negative() => min,
        None => max,
    };
    t.clamp(min, max) as i64
}

/// `x` (an `f32`/`f64` constant of type `ty`) as an `f80`, exactly.
fn widen_to_x87(x: f64, ty: Type) -> F80 {
    if ty == Type::F32 {
        F80::from_f32(x as f32)
    } else {
        F80::from_f64(x)
    }
}

/// Round to `ty` precision (f32 values are kept as exactly-representable f64).
pub(crate) fn round_to(v: f64, ty: Type) -> f64 {
    if ty == Type::F32 {
        f64::from(v as f32)
    } else {
        v
    }
}

/// Saturating float → int conversion into a `bits`-wide result.
pub(crate) fn sat_fp_to_int(x: f64, bits: u32, signed: bool) -> i64 {
    if x.is_nan() {
        return 0;
    }
    let t = x.trunc();
    if signed {
        let max = if bits >= 64 { i64::MAX as f64 } else { ((1i64 << (bits - 1)) - 1) as f64 };
        let min = if bits >= 64 { i64::MIN as f64 } else { (-(1i64 << (bits - 1))) as f64 };
        if t >= max {
            return if bits >= 64 { i64::MAX } else { (1i64 << (bits - 1)) - 1 };
        }
        if t <= min {
            return if bits >= 64 { i64::MIN } else { -(1i64 << (bits - 1)) };
        }
        t as i64
    } else {
        if t <= 0.0 {
            return 0;
        }
        let max_u: u64 = if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 };
        if t >= max_u as f64 {
            return max_u as i64;
        }
        t as u64 as i64
    }
}

/// Evaluate `kind` (with result type `rty`) if all needed operands are
/// constants according to `get`. Returns `None` if not foldable.
pub(crate) fn eval(f: &Function, kind: &InstKind, rty: Type, get: &dyn Fn(Value) -> Option<C>) -> Option<C> {
    if rty.is_vector() {
        return None;
    }
    let int = |v: Value| match get(v) {
        Some(C::I(x)) => Some(x),
        _ => None,
    };
    let flt = |v: Value| match get(v) {
        Some(C::F(x)) => Some(x),
        _ => None,
    };
    let x87 = |v: Value| match get(v) {
        Some(C::X(x)) => Some(x),
        _ => None,
    };
    Some(match kind {
        InstKind::Iconst(v) => C::I(wrap(i128::from(*v), rty)),
        InstKind::Fconst(v) => C::F(*v),
        InstKind::F80const(v) => C::X(*v),
        InstKind::FloatBinary { op, lhs, rhs } if rty == Type::F80 => {
            let (a, b) = (x87(*lhs)?, x87(*rhs)?);
            C::X(match op {
                FloatBinOp::Fadd => a.add(b),
                FloatBinOp::Fsub => a.sub(b),
                FloatBinOp::Fmul => a.mul(b),
                FloatBinOp::Fdiv => a.div(b),
            })
        }
        InstKind::Fneg(v) if rty == Type::F80 => C::X(x87(*v)?.neg()),
        InstKind::Fcmp { cc, lhs, rhs } if f.value_type(*lhs) == Type::F80 => C::I(i64::from(cc.holds(x87(*lhs)?.partial_cmp(x87(*rhs)?)))),
        InstKind::Cast { op, arg } if rty == Type::F80 || f.value_type(*arg) == Type::F80 => {
            let at = f.value_type(*arg);
            match op {
                CastOp::Sitofp => C::X(F80::from_i64(wrap(i128::from(int(*arg)?), at))),
                CastOp::Uitofp => C::X(F80::from_u64(zext_bits(int(*arg)?, at))),
                CastOp::Fptosi => C::I(wrap(i128::from(sat_x87_to_int(x87(*arg)?, rty.bits(), true)), rty)),
                CastOp::Fptoui => C::I(wrap(i128::from(sat_x87_to_int(x87(*arg)?, rty.bits(), false)), rty)),
                CastOp::Fpromote => C::X(widen_to_x87(flt(*arg)?, at)),
                CastOp::Fdemote if rty == Type::F32 => C::F(f64::from(x87(*arg)?.to_f32())),
                CastOp::Fdemote => C::F(x87(*arg)?.to_f64()),
                _ => return None,
            }
        }
        InstKind::IntBinary { op, lhs, rhs } => C::I(fold_int_binary(*op, int(*lhs)?, int(*rhs)?, rty)?),
        InstKind::FloatBinary { op, lhs, rhs } => {
            let (a, b) = (flt(*lhs)?, flt(*rhs)?);
            let r = if rty == Type::F32 {
                let (a, b) = (a as f32, b as f32);
                f64::from(match op {
                    FloatBinOp::Fadd => a + b,
                    FloatBinOp::Fsub => a - b,
                    FloatBinOp::Fmul => a * b,
                    FloatBinOp::Fdiv => a / b,
                })
            } else {
                match op {
                    FloatBinOp::Fadd => a + b,
                    FloatBinOp::Fsub => a - b,
                    FloatBinOp::Fmul => a * b,
                    FloatBinOp::Fdiv => a / b,
                }
            };
            C::F(r)
        }
        InstKind::Ineg(v) => C::I(wrap(-i128::from(int(*v)?), rty)),
        InstKind::Bnot(v) => C::I(wrap(!i128::from(int(*v)?), rty)),
        InstKind::IntUnary { op, arg } => C::I(wrap(i128::from(op.eval(int(*arg)? as u64, f.value_type(*arg).bits())), rty)),
        InstKind::Fneg(v) => C::F(-flt(*v)?),
        InstKind::Fsqrt(v) => {
            let x = flt(*v)?;
            C::F(if rty == Type::F32 { f64::from((x as f32).sqrt()) } else { x.sqrt() })
        }
        InstKind::Icmp { cc, lhs, rhs } => {
            let t = f.value_type(*lhs);
            let (a, b) = (int(*lhs)?, int(*rhs)?);
            // Compare in the operand width.
            let (sa, sb) = (wrap(i128::from(a), t), wrap(i128::from(b), t));
            let (ua, ub) = (zext_bits(a, t), zext_bits(b, t));
            use frc_ir::IntCC::*;
            let r = match cc {
                Eq => ua == ub,
                Ne => ua != ub,
                Slt => sa < sb,
                Sle => sa <= sb,
                Sgt => sa > sb,
                Sge => sa >= sb,
                Ult => ua < ub,
                Ule => ua <= ub,
                Ugt => ua > ub,
                Uge => ua >= ub,
            };
            C::I(i64::from(r))
        }
        InstKind::Fcmp { cc, lhs, rhs } => C::I(i64::from(cc.evaluate(flt(*lhs)?, flt(*rhs)?))),
        InstKind::Cast { op, arg } => {
            let at = f.value_type(*arg);
            match op {
                CastOp::Sext => C::I(wrap(i128::from(wrap(i128::from(int(*arg)?), at)), rty)),
                CastOp::Zext => C::I(wrap(i128::from(zext_bits(int(*arg)?, at)), rty)),
                CastOp::Trunc => C::I(wrap(i128::from(int(*arg)?), rty)),
                CastOp::IntToPtr | CastOp::PtrToInt => C::I(int(*arg)?),
                // Convert once, directly to the target precision: going
                // through f64 first would round twice for f32.
                CastOp::Sitofp => {
                    let v = wrap(i128::from(int(*arg)?), at);
                    C::F(if rty == Type::F32 { f64::from(v as f32) } else { v as f64 })
                }
                CastOp::Uitofp => {
                    let v = zext_bits(int(*arg)?, at);
                    C::F(if rty == Type::F32 { f64::from(v as f32) } else { v as f64 })
                }
                CastOp::Fptosi => C::I(wrap(i128::from(sat_fp_to_int(flt(*arg)?, rty.bits(), true)), rty)),
                CastOp::Fptoui => C::I(wrap(i128::from(sat_fp_to_int(flt(*arg)?, rty.bits(), false)), rty)),
                CastOp::Fpromote | CastOp::Fdemote => C::F(round_to(flt(*arg)?, rty)),
            }
        }
        InstKind::Select { cond, then, els } => {
            if int(*cond)? & 1 != 0 {
                get(*then)?
            } else {
                get(*els)?
            }
        }
        InstKind::PtrAdd { ptr, offset } => C::I(int(*ptr)?.wrapping_add(int(*offset)?)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturating_x87_conversions() {
        let p = |s: &str| F80::parse(s).unwrap();
        assert_eq!(sat_x87_to_int(F80::INDEFINITE, 32, true), 0);
        assert_eq!(sat_x87_to_int(F80::INFINITY, 64, true), i64::MAX);
        assert_eq!(sat_x87_to_int(F80::NEG_INFINITY, 64, true), i64::MIN);
        assert_eq!(sat_x87_to_int(F80::NEG_INFINITY, 64, false), 0);
        assert_eq!(sat_x87_to_int(p("1e30"), 64, false), -1); // u64::MAX bit pattern
        assert_eq!(sat_x87_to_int(p("1e40"), 8, true), 127);
        assert_eq!(sat_x87_to_int(p("2.5").neg(), 32, true), -2);
        // Exact in f80, not in f64: 2^62 + 1.
        assert_eq!(sat_x87_to_int(p("4611686018427387905."), 64, true), (1 << 62) + 1);
        assert_eq!(sat_x87_to_int(p("18446744073709551615."), 64, false), -1);
        assert_eq!(sat_x87_to_int(p("18446744073709551616."), 64, false), -1, "saturates");
        assert_eq!(sat_x87_to_int(p("9223372036854775807.75"), 64, true), i64::MAX);
    }

    #[test]
    fn saturating_conversions() {
        assert_eq!(sat_fp_to_int(f64::NAN, 32, true), 0);
        assert_eq!(sat_fp_to_int(3e10, 32, true), i64::from(i32::MAX));
        assert_eq!(sat_fp_to_int(-3e10, 32, true), i64::from(i32::MIN));
        assert_eq!(sat_fp_to_int(-1.9, 32, true), -1);
        assert_eq!(sat_fp_to_int(-5.0, 32, false), 0);
        assert_eq!(sat_fp_to_int(5e9, 32, false), i64::from(u32::MAX));
        assert_eq!(sat_fp_to_int(1e30, 64, false), -1); // u64::MAX bit pattern
        assert_eq!(sat_fp_to_int(1e30, 64, true), i64::MAX);
        assert_eq!(sat_fp_to_int(200.7, 8, true), 127);
    }
}

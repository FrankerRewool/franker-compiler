//! Compile-time evaluation of HIR expressions.
//!
//! `float` and `double` constants are `f64`s (a `float` one exactly
//! representable); `long double` ones are x87 80-bit values computed with
//! `frc_float` exactly as the x87 unit does (and as the optimizer folds
//! FIR `f80`), never through `f64`. Complex constants (G13) are pairs of
//! them, computed part by part where gcc's C front end does so (sums,
//! differences, products with a real operand, quotients by a real); a
//! product or quotient of two complex values is not folded here: gcc folds
//! it with MPC (correctly rounded, `const_binop`), which [`complex_fold`]
//! reports.

use crate::hir::{ArithClass, CastKind, Expr, ExprKind, FuncId, GlobalId, StringId, UnaryOp};
use crate::types::{FloatKind, TypeCtx, TypeKind};
use frc_ast::BinaryOp;
use frc_lexer::literal::F80;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ConstValue {
    Int(i128),
    Float(f64),
    LongDouble(F80),
    Addr { base: AddrBase, offset: i64 },
    /// A `_Complex float` (parts exact in their `f64`s) or `_Complex
    /// double`: real part, imaginary part.
    ComplexFloat(f64, f64),
    ComplexLongDouble(F80, F80),
}

/// One part of a complex constant, or a real floating constant.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Part {
    F(f64),
    L(F80),
}

impl Part {
    fn of(v: ConstValue) -> Option<(Part, Option<Part>)> {
        Some(match v {
            ConstValue::Float(f) => (Part::F(f), None),
            ConstValue::LongDouble(x) => (Part::L(x), None),
            ConstValue::ComplexFloat(r, i) => (Part::F(r), Some(Part::F(i))),
            ConstValue::ComplexLongDouble(r, i) => (Part::L(r), Some(Part::L(i))),
            ConstValue::Int(_) | ConstValue::Addr { .. } => return None,
        })
    }

    /// `a op b` of two parts of one kind, a `float` one rounded to `float`
    /// (exact in `f64` first for `+ - *`, correctly rounded for `/`).
    fn arith(op: BinaryOp, a: Part, b: Part, f32: bool) -> Option<Part> {
        Some(match (a, b) {
            (Part::F(x), Part::F(y)) => {
                let r = match op {
                    BinaryOp::Add => x + y,
                    BinaryOp::Sub => x - y,
                    BinaryOp::Mul => x * y,
                    BinaryOp::Div => x / y,
                    _ => return None,
                };
                Part::F(if f32 { f64::from(r as f32) } else { r })
            }
            (Part::L(x), Part::L(y)) => Part::L(match op {
                BinaryOp::Add => x.add(y),
                BinaryOp::Sub => x.sub(y),
                BinaryOp::Mul => x.mul(y),
                BinaryOp::Div => x.div(y),
                _ => return None,
            }),
            _ => return None,
        })
    }

    fn neg(self) -> Part {
        match self {
            Part::F(x) => Part::F(-x),
            Part::L(x) => Part::L(x.neg()),
        }
    }

    fn complex(re: Part, im: Part) -> Option<ConstValue> {
        match (re, im) {
            (Part::F(r), Part::F(i)) => Some(ConstValue::ComplexFloat(r, i)),
            (Part::L(r), Part::L(i)) => Some(ConstValue::ComplexLongDouble(r, i)),
            _ => None,
        }
    }

    fn value(self) -> ConstValue {
        match self {
            Part::F(x) => ConstValue::Float(x),
            Part::L(x) => ConstValue::LongDouble(x),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddrBase {
    Global(GlobalId),
    Func(FuncId),
    String(StringId),
}

impl ConstValue {
    pub fn as_int(self) -> Option<i128> {
        match self {
            ConstValue::Int(v) => Some(v),
            _ => None,
        }
    }

    fn truthy(self) -> Option<bool> {
        Some(match self {
            ConstValue::Int(v) => v != 0,
            ConstValue::Float(f) => f != 0.0,
            // A NaN is true.
            ConstValue::LongDouble(x) => !x.is_zero(),
            ConstValue::Addr { .. } => true,
            ConstValue::ComplexFloat(r, i) => r != 0.0 || i != 0.0,
            ConstValue::ComplexLongDouble(r, i) => !r.is_zero() || !i.is_zero(),
        })
    }
}

/// Does `e` hold a product or quotient of complex constants that gcc
/// folds and `eval` does not (see the module documentation)? A static
/// initializer that is not constant only because of one is E0900, not an
/// error of the program.
pub fn complex_fold(e: &Expr, types: &TypeCtx) -> bool {
    let mut found = false;
    visit(e, &mut |x| {
        if let ExprKind::Binary { op: BinaryOp::Mul | BinaryOp::Div, class: ArithClass::Complex, lhs, rhs } = &x.kind {
            if eval(lhs, types).is_some() && eval(rhs, types).is_some() && eval(x, types).is_none() {
                found = true;
            }
        }
    });
    found
}

/// Call `f` on `e` and the subexpressions `eval` looks into.
fn visit(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    match &e.kind {
        ExprKind::Cast(_, x) | ExprKind::Unary(_, x) | ExprKind::Load(x) | ExprKind::Decay(x) | ExprKind::AddrOf(x) => visit(x, f),
        ExprKind::Member { base, .. } => visit(base, f),
        ExprKind::Binary { lhs, rhs, .. } | ExprKind::Cmp { lhs, rhs, .. } | ExprKind::MakeComplex(lhs, rhs) | ExprKind::LogAnd(lhs, rhs) | ExprKind::LogOr(lhs, rhs) | ExprKind::Comma(lhs, rhs) => {
            visit(lhs, f);
            visit(rhs, f);
        }
        ExprKind::Cond(c, a, b) => {
            visit(c, f);
            visit(a, f);
            visit(b, f);
        }
        _ => {}
    }
}

/// Evaluate `e` if it is a constant expression (integer, floating or
/// address constant). Returns `None` otherwise.
pub fn eval(e: &Expr, types: &TypeCtx) -> Option<ConstValue> {
    let is_u128 = |t| matches!(types.kind(t), TypeKind::Int(crate::types::IntKind::UInt128));
    let wrap_to = |v: i128, ty| -> i128 {
        match types.kind(ty) {
            TypeKind::Int(k) => k.wrap(v),
            _ => v,
        }
    };
    Some(match &e.kind {
        ExprKind::IntConst(bits) => {
            let v = match types.kind(e.type_id()) {
                TypeKind::Int(k) => k.wrap(i128::from(*bits)),
                _ => i128::from(*bits),
            };
            ConstValue::Int(v)
        }
        ExprKind::FloatConst(f) => ConstValue::Float(*f),
        ExprKind::LongDoubleConst(x) => ConstValue::LongDouble(*x),
        ExprKind::FuncRef(f) => ConstValue::Addr { base: AddrBase::Func(*f), offset: 0 },
        ExprKind::Decay(inner) => match &inner.kind {
            ExprKind::StringLit(s) => ConstValue::Addr { base: AddrBase::String(*s), offset: 0 },
            ExprKind::FuncRef(f) => ConstValue::Addr { base: AddrBase::Func(*f), offset: 0 },
            _ => lvalue_addr(inner, types)?,
        },
        ExprKind::AddrOf(inner) => lvalue_addr(inner, types)?,
        ExprKind::Cast(kind, inner) => cast_value(*kind, eval(inner, types)?, inner.type_id(), e.type_id(), types)?,
        ExprKind::Unary(op, inner) => {
            let v = eval(inner, types)?;
            match (op, v) {
                (UnaryOp::Neg, ConstValue::Int(i)) => ConstValue::Int(wrap_to(i.wrapping_neg(), e.type_id())),
                (UnaryOp::Neg, ConstValue::Float(f)) => ConstValue::Float(-f),
                (UnaryOp::Neg, ConstValue::LongDouble(x)) => ConstValue::LongDouble(x.neg()),
                (UnaryOp::Neg, ConstValue::ComplexFloat(..) | ConstValue::ComplexLongDouble(..)) => {
                    let (re, im) = Part::of(v)?;
                    Part::complex(re.neg(), im?.neg())?
                }
                // GNU `~z`: the conjugate.
                (UnaryOp::BitNot, ConstValue::ComplexFloat(..) | ConstValue::ComplexLongDouble(..)) => {
                    let (re, im) = Part::of(v)?;
                    Part::complex(re, im?.neg())?
                }
                (UnaryOp::BitNot, ConstValue::Int(i)) => ConstValue::Int(wrap_to(!i, e.type_id())),
                (UnaryOp::Not, v) => ConstValue::Int(i128::from(!v.truthy()?)),
                _ => return None,
            }
        }
        // Bit-counting builtins of a constant (gcc folds them too).
        ExprKind::Builtin { op, args } => {
            use crate::hir::BuiltinOp::*;
            let [arg] = args.as_slice() else { return None };
            let ConstValue::Int(x) = eval(arg, types)? else { return None };
            let TypeKind::Int(k) = types.kind(arg.type_id()) else { return None };
            let bits = k.bits();
            let u = (x as u64) & if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
            let r = match op {
                Clz => u64::from(u.leading_zeros()) - u64::from(64 - bits),
                Ctz => u64::from(u.trailing_zeros().min(bits)),
                Popcount => u64::from(u.count_ones()),
                Parity => u64::from(u.count_ones() & 1),
                Ffs => {
                    if u == 0 {
                        0
                    } else {
                        u64::from(u.trailing_zeros()) + 1
                    }
                }
                Clrsb => {
                    let s = x as i64;
                    let y = (s ^ (s >> 63)) as u64;
                    u64::from(y.leading_zeros()) - u64::from(64 - bits) - 1
                }
                Bswap => u.swap_bytes() >> (64 - bits),
                Unreachable | Trap | FrameAddress(_) | ReturnAddress(_) | Alloca(_) => return None,
            };
            ConstValue::Int(wrap_to(i128::from(r), e.type_id()))
        }
        // `__builtin_add_overflow_p(a, b, (T)0)` of constants: whether the
        // exact result is outside `T`.
        ExprKind::Overflow { op, lhs, rhs, dest: None, result } => {
            let (ConstValue::Int(a), ConstValue::Int(b)) = (eval(lhs, types)?, eval(rhs, types)?) else { return None };
            let TypeKind::Int(k) = types.kind(*result) else { return None };
            use crate::hir::OverflowOp;
            let exact = match op {
                OverflowOp::Add => a.checked_add(b),
                OverflowOp::Sub => a.checked_sub(b),
                // Beyond 127 bits: outside every type there is.
                OverflowOp::Mul => a.checked_mul(b),
            };
            // (Sema limits the overflow builtins to types of at most 64 bits.)
            let fits = exact.is_some_and(|v| v >= k.min_value() && u128::try_from(v).map_or(true, |u| u <= k.max_value()));
            ConstValue::Int(i128::from(!fits))
        }
        ExprKind::Binary { op, class: ArithClass::Complex, lhs, rhs } => {
            let f32 = types.complex_kind(e.type_id())? == FloatKind::Float;
            let (ar, ai) = Part::of(eval(lhs, types)?)?;
            let (br, bi) = Part::of(eval(rhs, types)?)?;
            let a = |o, x, y| Part::arith(o, x, y, f32);
            // gcc's `build_binary_op` on parts; two complex operands of `*`
            // or `/`, and a real dividend, are not folded (`complex_fold`).
            let (re, im) = match (op, ai, bi) {
                (BinaryOp::Add | BinaryOp::Sub, Some(x), Some(y)) => (a(*op, ar, br)?, a(*op, x, y)?),
                (BinaryOp::Add | BinaryOp::Sub, Some(x), None) => (a(*op, ar, br)?, x),
                (BinaryOp::Add, None, Some(y)) => (a(*op, ar, br)?, y),
                (BinaryOp::Sub, None, Some(y)) => (a(*op, ar, br)?, y.neg()),
                (BinaryOp::Mul, Some(x), None) | (BinaryOp::Div, Some(x), None) => (a(*op, ar, br)?, a(*op, x, br)?),
                (BinaryOp::Mul, None, Some(y)) => (a(*op, ar, br)?, a(*op, ar, y)?),
                _ => return None,
            };
            Part::complex(re, im)?
        }
        ExprKind::Binary { op, class, lhs, rhs } => {
            let a = eval(lhs, types)?;
            let b = eval(rhs, types)?;
            match (a, b) {
                (ConstValue::Int(x), ConstValue::Int(y)) => {
                    let unsigned = *class == ArithClass::Unsigned;
                    let bits = match types.kind(e.type_id()) {
                        TypeKind::Int(k) => k.bits(),
                        _ => 64,
                    };
                    let r = match op {
                        // Wrapping: the result is cut to the type's width below
                        // (the product of two 64-bit values may not fit an `i128`).
                        BinaryOp::Add => x.wrapping_add(y),
                        BinaryOp::Sub => x.wrapping_sub(y),
                        BinaryOp::Mul => x.wrapping_mul(y),
                        BinaryOp::Div | BinaryOp::Rem if y == 0 => return None,
                        // `unsigned __int128`: the bit patterns as `u128`.
                        BinaryOp::Div if unsigned && bits == 128 => ((x as u128) / (y as u128)) as i128,
                        BinaryOp::Rem if unsigned && bits == 128 => ((x as u128) % (y as u128)) as i128,
                        BinaryOp::Div => x.checked_div(y)?,
                        BinaryOp::Rem => x.checked_rem(y)?,
                        BinaryOp::Shl => {
                            if y < 0 || y >= i128::from(bits) {
                                return None;
                            }
                            x << y
                        }
                        BinaryOp::Shr => {
                            if y < 0 || y >= i128::from(bits) {
                                return None;
                            }
                            if unsigned {
                                let mask: u128 = if bits >= 128 { u128::MAX } else { (1u128 << bits) - 1 };
                                (((x as u128) & mask) >> y) as i128
                            } else {
                                x >> y
                            }
                        }
                        BinaryOp::BitAnd => x & y,
                        BinaryOp::BitXor => x ^ y,
                        BinaryOp::BitOr => x | y,
                        _ => return None,
                    };
                    ConstValue::Int(wrap_to(r, e.type_id()))
                }
                (ConstValue::Float(x), ConstValue::Float(y)) => {
                    let r = match op {
                        BinaryOp::Add => x + y,
                        BinaryOp::Sub => x - y,
                        BinaryOp::Mul => x * y,
                        BinaryOp::Div => x / y,
                        _ => return None,
                    };
                    ConstValue::Float(round_float(r, e.type_id(), types))
                }
                (ConstValue::LongDouble(x), ConstValue::LongDouble(y)) => ConstValue::LongDouble(match op {
                    BinaryOp::Add => x.add(y),
                    BinaryOp::Sub => x.sub(y),
                    BinaryOp::Mul => x.mul(y),
                    BinaryOp::Div => x.div(y),
                    _ => return None,
                }),
                _ => return None,
            }
        }
        ExprKind::Cmp { op, class, lhs, rhs } => {
            let a = eval(lhs, types)?;
            let b = eval(rhs, types)?;
            let r = match (a, b) {
                (ConstValue::Int(x), ConstValue::Int(y)) => {
                    if *class == ArithClass::Unsigned && (is_u128(lhs.type_id()) || is_u128(rhs.type_id())) {
                        cmp(*op, (x as u128).cmp(&(y as u128)))
                    } else {
                        let (x, y) = if *class == ArithClass::Unsigned {
                            (x as u128 as i128 & 0xffff_ffff_ffff_ffff, y as u128 as i128 & 0xffff_ffff_ffff_ffff)
                        } else {
                            (x, y)
                        };
                        cmp(*op, x.partial_cmp(&y)?)
                    }
                }
                (ConstValue::Float(x), ConstValue::Float(y)) => match x.partial_cmp(&y) {
                    Some(o) => cmp(*op, o),
                    None => *op == BinaryOp::Ne, // unordered
                },
                (ConstValue::LongDouble(x), ConstValue::LongDouble(y)) => match x.partial_cmp(y) {
                    Some(o) => cmp(*op, o),
                    None => *op == BinaryOp::Ne,
                },
                // G13: equal when both parts are (a NaN part: unequal).
                (ConstValue::ComplexFloat(..) | ConstValue::ComplexLongDouble(..), _) => {
                    let ((ar, ai), (br, bi)) = (Part::of(a)?, Part::of(b)?);
                    let eq = |x: Part, y: Part| match (x, y) {
                        (Part::F(x), Part::F(y)) => Some(x == y),
                        (Part::L(x), Part::L(y)) => Some(x.partial_cmp(y) == Some(std::cmp::Ordering::Equal)),
                        _ => None,
                    };
                    let equal = eq(ar, br)? && eq(ai?, bi?)?;
                    if *op == BinaryOp::Eq {
                        equal
                    } else {
                        !equal
                    }
                }
                (ConstValue::Addr { base: b1, offset: o1 }, ConstValue::Addr { base: b2, offset: o2 }) => {
                    if b1 != b2 {
                        return None;
                    }
                    cmp(*op, o1.cmp(&o2))
                }
                (ConstValue::Addr { .. }, ConstValue::Int(0)) => matches!(op, BinaryOp::Ne),
                (ConstValue::Int(0), ConstValue::Addr { .. }) => matches!(op, BinaryOp::Ne),
                _ => return None,
            };
            ConstValue::Int(i128::from(r))
        }
        ExprKind::LogAnd(a, b) => {
            let x = eval(a, types)?.truthy()?;
            if !x {
                ConstValue::Int(0)
            } else {
                ConstValue::Int(i128::from(eval(b, types)?.truthy()?))
            }
        }
        ExprKind::LogOr(a, b) => {
            let x = eval(a, types)?.truthy()?;
            if x {
                ConstValue::Int(1)
            } else {
                ConstValue::Int(i128::from(eval(b, types)?.truthy()?))
            }
        }
        ExprKind::Cond(c, a, b) => {
            if eval(c, types)?.truthy()? {
                eval(a, types)?
            } else {
                eval(b, types)?
            }
        }
        ExprKind::PtrAdd { ptr, index, elem_size, negate } => {
            let p = eval(ptr, types)?;
            let i = eval(index, types)?.as_int()?;
            let delta = i * i128::from(*elem_size) * if *negate { -1 } else { 1 };
            match p {
                ConstValue::Addr { base, offset } => ConstValue::Addr { base, offset: (i128::from(offset) + delta) as i64 },
                ConstValue::Int(v) => ConstValue::Int(v + delta),
                ConstValue::Float(_) | ConstValue::LongDouble(_) | ConstValue::ComplexFloat(..) | ConstValue::ComplexLongDouble(..) => return None,
            }
        }
        // The difference of two addresses in the same object, or of two
        // integers made pointers (GNU `&&b - &&a`, `&((T *)0)->b - ...`).
        ExprKind::PtrDiff { lhs, rhs, elem_size } => {
            let d = match (eval(lhs, types)?, eval(rhs, types)?) {
                (ConstValue::Addr { base: b1, offset: o1 }, ConstValue::Addr { base: b2, offset: o2 }) if b1 == b2 => i128::from(o1) - i128::from(o2),
                (ConstValue::Int(x), ConstValue::Int(y)) => x - y,
                _ => return None,
            };
            if *elem_size == 0 {
                return None;
            }
            ConstValue::Int(wrap_to(d / i128::from(*elem_size), e.type_id()))
        }
        ExprKind::Comma(_, b) => eval(b, types)?,
        // G13: an imaginary constant, `__builtin_complex` of constants.
        ExprKind::MakeComplex(re, im) => Part::complex(Part::of(eval(re, types)?)?.0, Part::of(eval(im, types)?)?.0)?,
        // `__real__` / `__imag__` of a complex constant (a member of it).
        ExprKind::Load(inner) => match &inner.kind {
            ExprKind::Member { base, offset, bit: None } if types.is_complex(base.type_id()) => {
                let (re, im) = Part::of(eval(base, types)?)?;
                if *offset == 0 {
                    re.value()
                } else {
                    im?.value()
                }
            }
            _ => return None,
        },
        _ => return None,
    })
}

/// The value `v` of type `from` converted by `kind` to type `to`.
fn cast_value(kind: CastKind, v: ConstValue, from: crate::types::TypeId, to: crate::types::TypeId, types: &TypeCtx) -> Option<ConstValue> {
    let float_kind = |t| match types.kind(t) {
        TypeKind::Float(k) => Some(*k),
        _ => None,
    };
    let is_u128 = |t| matches!(types.kind(t), TypeKind::Int(crate::types::IntKind::UInt128));
    let wrap_to = |v: i128, ty| -> i128 {
        match types.kind(ty) {
            TypeKind::Int(k) => k.wrap(v),
            _ => v,
        }
    };
    Some(match (kind, v) {
        (CastKind::IntToInt, ConstValue::Int(i)) => ConstValue::Int(wrap_to(i, to)),
        // Exact: at most 64 significant bits.
        // (An `unsigned __int128` is its bit pattern: read it as `u128`.)
        (CastKind::IntToFloat, ConstValue::Int(i)) if float_kind(to) == Some(FloatKind::LongDouble) => {
            ConstValue::LongDouble(if is_u128(from) { F80::from_u128(i as u128) } else { F80::from_i128(i) })
        }
        (CastKind::IntToFloat, ConstValue::Int(i)) => {
            // Round once, directly to the target type.
            let is_f32 = matches!(types.kind(to), TypeKind::Float(crate::types::FloatKind::Float));
            ConstValue::Float(match (is_u128(from), is_f32) {
                (true, true) => f64::from(i as u128 as f32),
                (true, false) => i as u128 as f64,
                (false, true) => f64::from(i as f32),
                (false, false) => i as f64,
            })
        }
        (CastKind::FloatToInt, ConstValue::Float(f)) => {
            if !f.is_finite() {
                return None;
            }
            if is_u128(to) {
                ConstValue::Int(f.trunc() as u128 as i128)
            } else {
                ConstValue::Int(wrap_to(f.trunc() as i128, to))
            }
        }
        // Out of range: the nearest bound, as gcc folds it and as the
        // code computes it at run time (FIR conversions saturate).
        (CastKind::FloatToInt, ConstValue::LongDouble(x)) => {
            if x.is_nan() || x.is_infinite() {
                return None;
            }
            let TypeKind::Int(k) = types.kind(to) else { return None };
            if *k == crate::types::IntKind::UInt128 {
                // Its bit pattern; negative values and 2^128 and up saturate.
                let u = x.to_u128_trunc().unwrap_or(if x.is_sign_negative() { 0 } else { u128::MAX });
                ConstValue::Int(u as i128)
            } else {
                let t = x.to_i128_trunc().unwrap_or(if x.is_sign_negative() { i128::MIN } else { i128::MAX });
                ConstValue::Int(t.clamp(k.min_value(), i128::try_from(k.max_value()).unwrap_or(i128::MAX)))
            }
        }
        (CastKind::FloatToFloat, ConstValue::Float(f)) if float_kind(to) == Some(FloatKind::LongDouble) => {
            // Exact (a `float` constant is exact in its `f64`).
            ConstValue::LongDouble(F80::from_f64(f))
        }
        (CastKind::FloatToFloat, ConstValue::LongDouble(x)) => match float_kind(to)? {
            FloatKind::LongDouble => ConstValue::LongDouble(x),
            // One rounding, from 64 to 53 or 24 bits.
            FloatKind::Double => ConstValue::Float(x.to_f64()),
            FloatKind::Float => ConstValue::Float(f64::from(x.to_f32())),
        },
        (CastKind::FloatToFloat, ConstValue::Float(f)) => ConstValue::Float(round_float(f, to, types)),
        (CastKind::PtrToInt, ConstValue::Int(i)) => ConstValue::Int(wrap_to(i, to)),
        (CastKind::PtrToInt, ConstValue::Addr { .. }) => return None,
        (CastKind::IntToPtr, ConstValue::Int(i)) => ConstValue::Int(i),
        (CastKind::PtrToPtr, v) => v,
        (CastKind::ToBool, v) => ConstValue::Int(i128::from(v.truthy()?)),
        // G13: the real part converted, a zero imaginary part.
        (CastKind::RealToComplex, v) => {
            let k = types.complex_kind(to)?;
            let part = types.float_of(k);
            let re = if from == part { v } else { cast_value(if types.is_integer(from) { CastKind::IntToFloat } else { CastKind::FloatToFloat }, v, from, part, types)? };
            let zero = if k == FloatKind::LongDouble { Part::L(F80::ZERO) } else { Part::F(0.0) };
            Part::complex(Part::of(re)?.0, zero)?
        }
        (CastKind::ComplexToReal, v) => {
            let part = types.float_of(types.complex_kind(from)?);
            let re = Part::of(v)?.0.value();
            if to == part {
                re
            } else {
                cast_value(if types.is_integer(to) { CastKind::FloatToInt } else { CastKind::FloatToFloat }, re, part, to, types)?
            }
        }
        (CastKind::ComplexToComplex, v) => {
            let (pf, pt) = (types.float_of(types.complex_kind(from)?), types.float_of(types.complex_kind(to)?));
            let (re, im) = Part::of(v)?;
            let conv = |p: Part| cast_value(CastKind::FloatToFloat, p.value(), pf, pt, types).and_then(Part::of).map(|x| x.0);
            Part::complex(conv(re)?, conv(im?)?)?
        }
        (CastKind::ToVoid, _) => return None,
        _ => return None,
    })
}

/// Address of a constant lvalue (`&global`, `&global.field`, `&arr[3]`).
fn lvalue_addr(e: &Expr, types: &TypeCtx) -> Option<ConstValue> {
    match &e.kind {
        ExprKind::Global(g) => Some(ConstValue::Addr { base: AddrBase::Global(*g), offset: 0 }),
        ExprKind::StringLit(s) => Some(ConstValue::Addr { base: AddrBase::String(*s), offset: 0 }),
        ExprKind::Member { bit: Some(_), .. } => None,
        ExprKind::Member { base, offset, bit: None } => match lvalue_addr(base, types)? {
            ConstValue::Addr { base, offset: o } => Some(ConstValue::Addr { base, offset: o + *offset as i64 }),
            // `&((T *)0)->field`: the offsetof idiom.
            ConstValue::Int(v) => Some(ConstValue::Int(v + i128::from(*offset))),
            _ => None,
        },
        ExprKind::Deref(p) => eval(p, types),
        _ => None,
    }
}

fn round_float(f: f64, to: crate::types::TypeId, types: &TypeCtx) -> f64 {
    match types.kind(to) {
        TypeKind::Float(crate::types::FloatKind::Float) => f64::from(f as f32),
        _ => f,
    }
}

fn cmp(op: BinaryOp, o: std::cmp::Ordering) -> bool {
    use std::cmp::Ordering::*;
    match op {
        BinaryOp::Lt => o == Less,
        BinaryOp::Gt => o == Greater,
        BinaryOp::Le => o != Greater,
        BinaryOp::Ge => o != Less,
        BinaryOp::Eq => o == Equal,
        BinaryOp::Ne => o != Equal,
        _ => false,
    }
}

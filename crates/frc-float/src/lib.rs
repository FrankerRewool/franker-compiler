//! Exact binary floating-point arithmetic for compile-time constants.
//!
//! Rust has no 80-bit type, and C `long double` on x86-64 is the x87
//! *double extended* format: 1 sign bit, 15 exponent bits, a 64-bit
//! significand with an **explicit** integer bit, stored in the low 10 of
//! 16 bytes. [`F80`] implements that format in software with the results
//! the x87 unit gives in its Linux default mode (64-bit precision, round to
//! nearest even, every exception masked): `+ - * /`, comparisons and the
//! conversions to and from `f32`, `f64` and integers. [`parse_f32`],
//! [`parse_f64`] and [`F80::parse`] turn C floating literals into correctly
//! rounded values of each format (one rounding, directly from the
//! decimal or hexadecimal text).
//!
//! Everything is checked against the hardware in `tests/x87.rs` (a gcc
//! compiled helper doing the same operations on the x87 unit, and glibc's
//! `strtof`/`strtod`/`strtold` for literals).
//!
//! What it does **not** model: exception flags, rounding modes other than
//! to-nearest-even and precision control other than 64 bits (frcc has no
//! `FENV_ACCESS`), `sqrt` and the transcendental x87 operations.
//!
//! Non-canonical x87 encodings follow the hardware: a pseudo-denormal
//! (exponent 0, integer bit 1) is read as a denormal with exponent 1; an
//! unnormal (exponent ≠ 0, integer bit 0), a pseudo-infinity and a
//! pseudo-NaN (exponent all ones, integer bit 0) are invalid operands that
//! give the default NaN. Results are always canonical.

mod parse;

use std::cmp::Ordering;
use std::fmt;

pub use parse::ParseError;

/// A binary floating-point format: precision and exponent range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    /// IEEE binary32 (C `float`).
    F32,
    /// IEEE binary64 (C `double`).
    F64,
    /// x87 double extended (C `long double` on x86-64).
    F80,
}

impl Format {
    /// Significand bits, including the integer bit.
    const fn precision(self) -> i32 {
        match self {
            Format::F32 => 24,
            Format::F64 => 53,
            Format::F80 => 64,
        }
    }

    /// Unbiased exponent of the smallest normal number.
    const fn emin(self) -> i32 {
        match self {
            Format::F32 => -126,
            Format::F64 => -1022,
            Format::F80 => -16382,
        }
    }

    /// Unbiased exponent of the largest finite number.
    const fn emax(self) -> i32 {
        match self {
            Format::F32 => 127,
            Format::F64 => 1023,
            Format::F80 => 16383,
        }
    }

    /// Total width in bits.
    const fn width(self) -> u32 {
        match self {
            Format::F32 => 32,
            Format::F64 => 64,
            Format::F80 => 80,
        }
    }

    /// Bits of the stored significand (the integer bit is implicit in
    /// `f32`/`f64`, explicit in `f80`).
    const fn stored_significand_bits(self) -> u32 {
        match self {
            Format::F32 => 23,
            Format::F64 => 52,
            Format::F80 => 64,
        }
    }

    const fn bias(self) -> i32 {
        self.emax()
    }

    fn sign_bit(self, negative: bool) -> u128 {
        u128::from(negative) << (self.width() - 1)
    }

    fn infinity(self, negative: bool) -> u128 {
        let exp_all_ones = (1u128 << (self.width() - 1 - self.stored_significand_bits())) - 1;
        let integer_bit = if self == Format::F80 { 1u128 << 63 } else { 0 };
        self.sign_bit(negative) | exp_all_ones << self.stored_significand_bits() | integer_bit
    }

    fn zero(self, negative: bool) -> u128 {
        self.sign_bit(negative)
    }
}

/// Round `sig × 2^exp`, plus a positive amount below `2^exp` when `sticky`
/// (the bits a computation shifted out), to `fmt` with round to nearest,
/// ties to even, and encode it with the given sign. Overflow gives an
/// infinity, tiny results are rounded once to the subnormal grid
/// (gradual underflow).
///
/// When `sticky` is set the caller must have kept at least two bits below
/// the result's last significand bit, so that the rounding position is
/// above bit 0 of `sig` (every caller here keeps more).
fn round_pack(fmt: Format, negative: bool, sig: u128, exp: i32, sticky: bool) -> u128 {
    if sig == 0 {
        return fmt.zero(negative);
    }
    let p = fmt.precision();
    let bit_len = 128 - sig.leading_zeros() as i32;
    let top = exp + bit_len - 1; // the value is in [2^top, 2^(top+1))
    let mut lsb = if top < fmt.emin() { fmt.emin() - (p - 1) } else { top - (p - 1) };
    let shift = lsb - exp;
    let mut q = if shift > 0 {
        let (q, guard, rest) = match shift {
            129.. => (0, false, true),
            128 => (0, sig >> 127 == 1, sig << 1 != 0),
            s => (sig >> s, (sig >> (s - 1)) & 1 == 1, sig & ((1u128 << (s - 1)) - 1) != 0),
        };
        if guard && (rest || sticky || q & 1 == 1) {
            q + 1
        } else {
            q
        }
    } else {
        debug_assert!(!sticky, "round_pack needs guard bits below the rounding position");
        sig << -shift
    };
    if q >> p != 0 {
        // Rounding carried out of the significand: 2^p.
        q >>= 1;
        lsb += 1;
    }
    if q == 0 {
        return fmt.zero(negative);
    }
    let normal = q >> (p - 1) == 1;
    let e = lsb + p - 1;
    if normal && e > fmt.emax() {
        return fmt.infinity(negative);
    }
    let biased = if normal { (e + fmt.bias()) as u128 } else { 0 };
    let stored = if fmt == Format::F80 { q } else { q & ((1u128 << fmt.stored_significand_bits()) - 1) };
    fmt.sign_bit(negative) | biased << fmt.stored_significand_bits() | stored
}

/// An x87 80-bit extended-precision value (C `long double` on x86-64).
/// The low 80 bits of the `u128` are the 10 bytes stored in memory, in
/// little-endian order: significand (bit 63 is the explicit integer bit),
/// then 15 exponent bits and the sign.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct F80(u128);

/// What an `f80` bit pattern is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Zero,
    /// `sig × 2^exp` (sig ≠ 0; may lack the integer bit when it came from
    /// a denormal or pseudo-denormal).
    Finite { sig: u64, exp: i32 },
    Inf,
    Nan { quiet: bool },
    /// Unnormal, pseudo-infinity or pseudo-NaN: an invalid operand.
    Invalid,
}

const F80_BIAS: i32 = 16383;
const EXP_MASK: u16 = 0x7fff;
const INTEGER_BIT: u64 = 1 << 63;
const QUIET_BIT: u64 = 1 << 62;

impl F80 {
    pub const ZERO: F80 = F80(0);
    pub const ONE: F80 = F80((F80_BIAS as u128) << 64 | INTEGER_BIT as u128);
    pub const INFINITY: F80 = F80(0x7fff << 64 | INTEGER_BIT as u128);
    pub const NEG_INFINITY: F80 = F80(0xffff << 64 | INTEGER_BIT as u128);
    /// The x87 default NaN ("real indefinite"): negative, quiet, payload 0.
    /// The result of every invalid operation.
    pub const INDEFINITE: F80 = F80(0xffff << 64 | (INTEGER_BIT | QUIET_BIT) as u128);
    /// The largest finite value (`LDBL_MAX`).
    pub const MAX: F80 = F80(0x7ffe << 64 | u64::MAX as u128);

    /// From the 80 significant bits (higher bits are ignored).
    pub const fn from_bits(bits: u128) -> F80 {
        F80(bits & ((1 << 80) - 1))
    }

    pub const fn to_bits(self) -> u128 {
        self.0
    }

    /// From the 10 bytes stored in memory.
    pub fn from_le_bytes(b: [u8; 10]) -> F80 {
        let mut w = [0u8; 16];
        w[..10].copy_from_slice(&b);
        F80(u128::from_le_bytes(w))
    }

    /// The 10 bytes stored in memory (a `long double` object has 6 more
    /// bytes of padding).
    pub fn to_le_bytes(self) -> [u8; 10] {
        let w = self.0.to_le_bytes();
        let mut b = [0u8; 10];
        b.copy_from_slice(&w[..10]);
        b
    }

    pub fn is_sign_negative(self) -> bool {
        self.0 >> 79 == 1
    }

    fn sign_exp(self) -> u16 {
        (self.0 >> 64) as u16
    }

    fn significand(self) -> u64 {
        self.0 as u64
    }

    fn kind(self) -> Kind {
        let e = self.sign_exp() & EXP_MASK;
        let m = self.significand();
        let integer = m & INTEGER_BIT != 0;
        match e {
            EXP_MASK if !integer => Kind::Invalid,
            EXP_MASK if m == INTEGER_BIT => Kind::Inf,
            EXP_MASK => Kind::Nan { quiet: m & QUIET_BIT != 0 },
            0 if m == 0 => Kind::Zero,
            // Denormal, or pseudo-denormal (integer bit set): exponent 1.
            0 => Kind::Finite { sig: m, exp: 1 - F80_BIAS - 63 },
            _ if !integer => Kind::Invalid,
            _ => Kind::Finite { sig: m, exp: i32::from(e) - F80_BIAS - 63 },
        }
    }

    pub fn is_nan(self) -> bool {
        matches!(self.kind(), Kind::Nan { .. } | Kind::Invalid)
    }

    pub fn is_infinite(self) -> bool {
        self.kind() == Kind::Inf
    }

    pub fn is_finite(self) -> bool {
        matches!(self.kind(), Kind::Zero | Kind::Finite { .. })
    }

    pub fn is_zero(self) -> bool {
        self.kind() == Kind::Zero
    }

    /// Flip the sign (`fchs`: a bit operation, also on NaNs).
    #[must_use]
    pub fn neg(self) -> F80 {
        F80(self.0 ^ 1 << 79)
    }

    /// Clear the sign (`fabs`).
    #[must_use]
    pub fn abs(self) -> F80 {
        F80(self.0 & !(1 << 79))
    }

    fn quieted(self) -> F80 {
        F80(self.0 | u128::from(QUIET_BIT))
    }

    fn pack(negative: bool, sig: u128, exp: i32, sticky: bool) -> F80 {
        F80(round_pack(Format::F80, negative, sig, exp, sticky))
    }

    /// The NaN result of an operation with at least one NaN or invalid
    /// operand, by the x87 rules (Intel SDM vol. 1, table 4-7): an invalid
    /// encoding gives the default NaN; a quiet NaN wins over a signalling
    /// one; of two NaNs of the same kind the one with the larger
    /// significand wins; the result is quiet.
    fn nan_result(a: F80, b: F80) -> Option<F80> {
        let (ka, kb) = (a.kind(), b.kind());
        if ka == Kind::Invalid || kb == Kind::Invalid {
            return Some(F80::INDEFINITE);
        }
        match (ka, kb) {
            (Kind::Nan { quiet: qa }, Kind::Nan { quiet: qb }) => Some(
                if qa != qb {
                    if qa {
                        a
                    } else {
                        b
                    }
                } else {
                    match a.significand().cmp(&b.significand()) {
                        Ordering::Greater => a,
                        Ordering::Less => b,
                        // Equal significands: the positive one (checked
                        // against the hardware in tests/x87.rs).
                        Ordering::Equal => {
                            if a.is_sign_negative() {
                                b
                            } else {
                                a
                            }
                        }
                    }
                }
                .quieted(),
            ),
            (Kind::Nan { .. }, _) => Some(a.quieted()),
            (_, Kind::Nan { .. }) => Some(b.quieted()),
            _ => None,
        }
    }

    /// `self + other`, rounded as the x87 `fadd` does.
    #[must_use]
    pub fn add(self, other: F80) -> F80 {
        if let Some(n) = F80::nan_result(self, other) {
            return n;
        }
        let (sa, sb) = (self.is_sign_negative(), other.is_sign_negative());
        match (self.kind(), other.kind()) {
            (Kind::Inf, Kind::Inf) => {
                if sa == sb {
                    self
                } else {
                    F80::INDEFINITE
                }
            }
            (Kind::Inf, _) => self,
            (_, Kind::Inf) => other,
            // +0 unless both are -0 (round to nearest).
            (Kind::Zero, Kind::Zero) => F80(Format::F80.zero(sa && sb)),
            (Kind::Zero, Kind::Finite { sig, exp }) => F80::pack(sb, u128::from(sig), exp, false),
            (Kind::Finite { sig, exp }, Kind::Zero) => F80::pack(sa, u128::from(sig), exp, false),
            (Kind::Finite { sig: ma, exp: ea }, Kind::Finite { sig: mb, exp: eb }) => add_finite(sa, ma, ea, sb, mb, eb),
            _ => unreachable!("NaNs and invalid operands are handled above"),
        }
    }

    /// `self - other`.
    #[must_use]
    pub fn sub(self, other: F80) -> F80 {
        // NaN operands keep their own sign in the result, so the operand is
        // negated only when it is not a NaN.
        if let Some(n) = F80::nan_result(self, other) {
            return n;
        }
        self.add(other.neg())
    }

    /// `self * other`, rounded as the x87 `fmul` does.
    #[must_use]
    pub fn mul(self, other: F80) -> F80 {
        if let Some(n) = F80::nan_result(self, other) {
            return n;
        }
        let negative = self.is_sign_negative() != other.is_sign_negative();
        match (self.kind(), other.kind()) {
            (Kind::Inf, Kind::Zero) | (Kind::Zero, Kind::Inf) => F80::INDEFINITE,
            (Kind::Inf, _) | (_, Kind::Inf) => F80(Format::F80.infinity(negative)),
            (Kind::Zero, _) | (_, Kind::Zero) => F80(Format::F80.zero(negative)),
            (Kind::Finite { sig: ma, exp: ea }, Kind::Finite { sig: mb, exp: eb }) => F80::pack(negative, u128::from(ma) * u128::from(mb), ea + eb, false),
            _ => unreachable!("NaNs and invalid operands are handled above"),
        }
    }

    /// `self / other`, rounded as the x87 `fdiv` does.
    #[must_use]
    pub fn div(self, other: F80) -> F80 {
        if let Some(n) = F80::nan_result(self, other) {
            return n;
        }
        let negative = self.is_sign_negative() != other.is_sign_negative();
        match (self.kind(), other.kind()) {
            (Kind::Inf, Kind::Inf) | (Kind::Zero, Kind::Zero) => F80::INDEFINITE,
            (Kind::Inf, _) | (_, Kind::Zero) => F80(Format::F80.infinity(negative)),
            (_, Kind::Inf) | (Kind::Zero, _) => F80(Format::F80.zero(negative)),
            (Kind::Finite { sig: ma, exp: ea }, Kind::Finite { sig: mb, exp: eb }) => {
                // Normalize both significands to [2^63, 2^64); then
                // ma·2^66 / mb is in [2^65, 2^67): at least two bits below
                // the 64 that are kept, plus a sticky remainder.
                let (za, zb) = (ma.leading_zeros(), mb.leading_zeros());
                let (ma, ea) = (ma << za, ea - za as i32);
                let (mb, eb) = (mb << zb, eb - zb as i32);
                let a = u128::from(ma) << 2;
                let d = u128::from(mb);
                let (q1, r1) = (a / d, a % d);
                let t = r1 << 64;
                let (q0, r0) = (t / d, t % d);
                F80::pack(negative, q1 << 64 | q0, ea - eb - 66, r0 != 0)
            }
            _ => unreachable!("NaNs and invalid operands are handled above"),
        }
    }

    /// Ordering as C's relational operators see it: `None` when either
    /// operand is a NaN (or an invalid encoding); `-0 == +0`.
    pub fn partial_cmp(self, other: F80) -> Option<Ordering> {
        let mag = |k: Kind| -> Option<(i32, u64)> {
            match k {
                Kind::Zero => Some((i32::MIN, 0)),
                Kind::Finite { sig, exp } => {
                    let z = sig.leading_zeros();
                    Some((exp - z as i32, sig << z))
                }
                Kind::Inf => Some((i32::MAX, u64::MAX)),
                Kind::Nan { .. } | Kind::Invalid => None,
            }
        };
        let (a, b) = (mag(self.kind())?, mag(other.kind())?);
        let (sa, sb) = (self.is_sign_negative() && !self.is_zero(), other.is_sign_negative() && !other.is_zero());
        // A zero counts as positive here, so -0 == +0.
        Some(match (sa, sb) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => a.cmp(&b),
            (true, true) => b.cmp(&a),
        })
    }

    /// Exact conversion from `f64` (`fld qword`): a signalling NaN becomes
    /// quiet, a NaN keeps its payload in the top significand bits.
    pub fn from_f64(x: f64) -> F80 {
        F80::from_ieee(u128::from(x.to_bits()), Format::F64)
    }

    /// Exact conversion from `f32` (`fld dword`).
    pub fn from_f32(x: f32) -> F80 {
        F80::from_ieee(u128::from(x.to_bits()), Format::F32)
    }

    fn from_ieee(bits: u128, fmt: Format) -> F80 {
        let frac_bits = fmt.stored_significand_bits();
        let negative = bits >> (fmt.width() - 1) == 1;
        let exp_mask = (1u128 << (fmt.width() - 1 - frac_bits)) - 1;
        let e = (bits >> frac_bits) & exp_mask;
        let frac = bits & ((1u128 << frac_bits) - 1);
        let sign = u128::from(negative) << 79;
        if e == exp_mask {
            if frac == 0 {
                return F80(sign | F80::INFINITY.0);
            }
            let m = INTEGER_BIT | QUIET_BIT | (frac << (63 - frac_bits)) as u64;
            return F80(sign | 0x7fff << 64 | u128::from(m));
        }
        if e == 0 && frac == 0 {
            return F80(sign);
        }
        let (sig, exp) = if e == 0 { (frac, fmt.emin() - frac_bits as i32) } else { (frac | 1 << frac_bits, e as i32 - fmt.bias() - frac_bits as i32) };
        F80::pack(negative, sig, exp, false)
    }

    /// `(double)x` (`fstp qword`): rounded to nearest even; a NaN keeps the
    /// top bits of its payload and becomes quiet.
    pub fn to_f64(self) -> f64 {
        f64::from_bits(self.to_ieee(Format::F64) as u64)
    }

    /// `(float)x` (`fstp dword`).
    pub fn to_f32(self) -> f32 {
        f32::from_bits(self.to_ieee(Format::F32) as u32)
    }

    fn to_ieee(self, fmt: Format) -> u128 {
        let negative = self.is_sign_negative();
        let frac_bits = fmt.stored_significand_bits();
        match self.kind() {
            Kind::Zero => fmt.zero(negative),
            Kind::Inf => fmt.infinity(negative),
            Kind::Nan { .. } => {
                let payload = u128::from(self.significand() & !INTEGER_BIT) >> (63 - frac_bits);
                fmt.infinity(negative) | payload | 1 << (frac_bits - 1)
            }
            // The default NaN of the target format: negative, quiet.
            Kind::Invalid => fmt.infinity(true) | 1 << (frac_bits - 1),
            Kind::Finite { sig, exp } => round_pack(fmt, negative, u128::from(sig), exp, false),
        }
    }

    /// Exact conversion from a signed integer (`fild`).
    pub fn from_i64(v: i64) -> F80 {
        F80::pack(v < 0, u128::from(v.unsigned_abs()), 0, false)
    }

    /// Exact conversion from an unsigned integer.
    pub fn from_u64(v: u64) -> F80 {
        F80::pack(false, u128::from(v), 0, false)
    }

    /// Conversion from a 128-bit integer, rounded to nearest even.
    pub fn from_i128(v: i128) -> F80 {
        F80::pack(v < 0, v.unsigned_abs(), 0, false)
    }

    /// Conversion from an unsigned 128-bit integer, rounded to nearest even.
    pub fn from_u128(v: u128) -> F80 {
        F80::pack(false, v, 0, false)
    }

    /// The value truncated toward zero, if it is finite, not negative (a
    /// negative value that truncates to zero gives 0) and fits a `u128`.
    pub fn to_u128_trunc(self) -> Option<u128> {
        if self.is_sign_negative() {
            return match self.to_i128_trunc() {
                Some(0) => Some(0),
                _ => None,
            };
        }
        match self.kind() {
            Kind::Zero => Some(0),
            Kind::Finite { sig, exp } => {
                if exp >= 0 {
                    let bits = 64 - sig.leading_zeros() as i32 + exp;
                    if bits > 128 {
                        return None;
                    }
                    Some(u128::from(sig) << exp)
                } else if exp <= -64 {
                    Some(0)
                } else {
                    Some(u128::from(sig >> -exp))
                }
            }
            _ => None,
        }
    }

    /// The value truncated toward zero (C's conversion to an integer type),
    /// if it is finite and fits an `i128`.
    pub fn to_i128_trunc(self) -> Option<i128> {
        match self.kind() {
            Kind::Zero => Some(0),
            Kind::Finite { sig, exp } => {
                let negative = self.is_sign_negative();
                let mag: u128 = if exp >= 0 {
                    let bits = 64 - sig.leading_zeros() as i32 + exp;
                    if bits > 128 {
                        return None;
                    }
                    u128::from(sig) << exp
                } else if exp <= -64 {
                    0
                } else {
                    u128::from(sig >> -exp)
                };
                if negative {
                    if mag <= i128::MIN.unsigned_abs() {
                        Some(0i128.wrapping_sub_unsigned(mag))
                    } else {
                        None
                    }
                } else {
                    i128::try_from(mag).ok()
                }
            }
            Kind::Inf | Kind::Nan { .. } | Kind::Invalid => None,
        }
    }

    /// A C floating literal without its suffix (`1.5e3`, `.5`, `0x1.8p-3`),
    /// correctly rounded to `long double`. Too large values give infinity,
    /// too small ones zero (as gcc, which warns).
    pub fn parse(body: &str) -> Result<F80, ParseError> {
        parse::parse(body, Format::F80).map(F80)
    }
}

/// `±ma·2^ea + ±mb·2^eb`, both finite and non-zero.
fn add_finite(sa: bool, ma: u64, ea: i32, sb: bool, mb: u64, eb: i32) -> F80 {
    // Significands at bits 62..125 leave room for a carry; the smaller
    // operand is shifted right with its lost bits jammed into bit 0, far
    // below the 64 bits that survive (at most one bit cancels when bits
    // were lost), so one rounding at the end is exact.
    let (mut x, mut ex, mut sx) = (u128::from(ma) << 62, ea - 62, sa);
    let (mut y, mut ey, mut sy) = (u128::from(mb) << 62, eb - 62, sb);
    if ex < ey {
        std::mem::swap(&mut x, &mut y);
        std::mem::swap(&mut ex, &mut ey);
        std::mem::swap(&mut sx, &mut sy);
    }
    let d = (ex - ey) as u32;
    let y = match d {
        0 => y,
        1..=127 => y >> d | u128::from(y & ((1u128 << d) - 1) != 0),
        _ => 1,
    };
    // Normalize the left operand's exponent: x may have leading zeros
    // (denormal), and the jam bit must stay below x's last bit.
    if sx == sy {
        return F80::pack(sx, x + y, ex, false);
    }
    match x.cmp(&y) {
        Ordering::Equal => F80::ZERO,
        Ordering::Greater => F80::pack(sx, x - y, ex, false),
        Ordering::Less => F80::pack(sy, y - x, ex, false),
    }
}

impl fmt::Debug for F80 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "F80({:04x}:{:016x} ≈ {:e})", self.sign_exp(), self.significand(), self.to_f64())
    }
}

/// A C floating literal without its suffix, correctly rounded to `double`.
pub fn parse_f64(body: &str) -> Result<f64, ParseError> {
    parse::parse(body, Format::F64).map(|b| f64::from_bits(b as u64))
}

/// A C floating literal without its suffix, correctly rounded to `float`
/// (directly, not through `double`).
pub fn parse_f32(body: &str) -> Result<f32, ParseError> {
    parse::parse(body, Format::F32).map(|b| f32::from_bits(b as u32))
}

#[cfg(test)]
mod tests;

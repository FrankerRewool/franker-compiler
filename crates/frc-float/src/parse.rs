//! C floating literals (C11 6.4.4.2) to correctly rounded binary values.
//!
//! The literal is read exactly into a big integer and a power of ten (or
//! two); the value is reduced to at least 66 significant bits plus a sticky
//! bit and rounded once by `round_pack`. Literals are short, except the
//! extreme ones of `<float.h>` (`1.18…e+4932L` needs a 16 000-bit power of
//! ten), which still take well under a millisecond.

use crate::{round_pack, Format};
use std::cmp::Ordering;
use std::fmt;

/// A malformed floating literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

/// Decimal exponents beyond these give infinity / zero for every format
/// (`LDBL_MAX` is about 1.19e4932, the smallest `long double` subnormal
/// about 3.6e-4951); they also bound the big-integer sizes.
const MAX_DEC_EXP: i64 = 4950;
const MIN_DEC_EXP: i64 = -4975;
/// The same for binary exponents (`2^16384` overflows, `2^-16446` is below
/// half the smallest subnormal).
const MAX_BIN_EXP: i64 = 16_400;
const MIN_BIN_EXP: i64 = -16_520;

/// The bits of `body` (a literal without suffix) in `fmt`, low bits of the
/// result.
pub(crate) fn parse(body: &str, fmt: Format) -> Result<u128, ParseError> {
    let bad = || ParseError(format!("invalid floating literal '{body}'"));
    let (hex, rest) = match body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        Some(r) => (true, r),
        None => (false, body),
    };
    let is_digit = |c: u8| if hex { c.is_ascii_hexdigit() } else { c.is_ascii_digit() };
    let b = rest.as_bytes();
    let mut i = 0;
    let int_start = i;
    while i < b.len() && is_digit(b[i]) {
        i += 1;
    }
    let int_digits = &b[int_start..i];
    let mut frac_digits: &[u8] = &[];
    let mut has_point = false;
    if i < b.len() && b[i] == b'.' {
        has_point = true;
        i += 1;
        let s = i;
        while i < b.len() && is_digit(b[i]) {
            i += 1;
        }
        frac_digits = &b[s..i];
    }
    if int_digits.is_empty() && frac_digits.is_empty() {
        return Err(bad());
    }
    let exp_char = if hex { [b'p', b'P'] } else { [b'e', b'E'] };
    let mut exp: i64 = 0;
    if i < b.len() && exp_char.contains(&b[i]) {
        i += 1;
        let negative = match b.get(i) {
            Some(b'-') => {
                i += 1;
                true
            }
            Some(b'+') => {
                i += 1;
                false
            }
            _ => false,
        };
        let s = i;
        while i < b.len() && b[i].is_ascii_digit() {
            // Saturate: anything this large is infinity or zero anyway.
            exp = (exp * 10 + i64::from(b[i] - b'0')).min(1 << 40);
            i += 1;
        }
        if i == s {
            return Err(ParseError(format!("exponent has no digits in '{body}'")));
        }
        if negative {
            exp = -exp;
        }
    } else if hex {
        return Err(ParseError(format!("hexadecimal floating literal '{body}' requires an exponent")));
    } else if !has_point {
        // `123` is an integer literal, not a floating one.
        return Err(bad());
    }
    if i != b.len() {
        return Err(bad());
    }
    let radix_digits: Vec<u8> = int_digits.iter().chain(frac_digits).map(|&c| (c as char).to_digit(16).expect("checked digit") as u8).collect();
    let frac_len = frac_digits.len() as i64;
    Ok(if hex { from_hex(&radix_digits, exp - 4 * frac_len, fmt) } else { from_decimal(&radix_digits, exp - frac_len, fmt) })
}

/// `digits × 2^exp2` (hexadecimal digits, most significant first).
fn from_hex(digits: &[u8], exp2: i64, fmt: Format) -> u128 {
    let digits = strip_leading_zeros(digits);
    if digits.is_empty() {
        return fmt.zero(false);
    }
    let top = exp2 + 4 * digits.len() as i64;
    if top > MAX_BIN_EXP {
        return fmt.infinity(false);
    }
    if top < MIN_BIN_EXP {
        return fmt.zero(false);
    }
    let mut n = Big::zero();
    for &d in digits {
        n.mul_small(16);
        n.add_small(u32::from(d));
    }
    let (sig, shift, sticky) = n.top_bits();
    round_pack(fmt, false, sig, (exp2 + shift) as i32, sticky)
}

/// `digits × 10^exp10` (decimal digits, most significant first).
fn from_decimal(digits: &[u8], exp10: i64, fmt: Format) -> u128 {
    let mut digits = strip_leading_zeros(digits);
    let mut exp10 = exp10;
    while let [rest @ .., 0] = digits {
        digits = rest;
        exp10 += 1;
    }
    if digits.is_empty() {
        return fmt.zero(false);
    }
    // The value is in [10^(n-1+exp10), 10^(n+exp10)).
    let n = digits.len() as i64;
    if n - 1 + exp10 > MAX_DEC_EXP {
        return fmt.infinity(false);
    }
    if n + exp10 < MIN_DEC_EXP {
        return fmt.zero(false);
    }
    let mut d = Big::zero();
    for chunk in digits.chunks(9) {
        d.mul_small(10u32.pow(chunk.len() as u32));
        d.add_small(chunk.iter().fold(0, |a, &c| a * 10 + u32::from(c)));
    }
    if exp10 >= 0 {
        d.mul_pow10(exp10 as u32);
        let (sig, shift, sticky) = d.top_bits();
        return round_pack(fmt, false, sig, shift as i32, sticky);
    }
    // digits / 10^k: scale the numerator so the quotient has about 68
    // bits (at least two below the 64 of the widest format), the rest of
    // the division is the sticky bit.
    // (A long literal like `1234…5678e-3` has a numerator larger than that:
    // then the denominator is scaled instead.)
    let mut den = Big::one();
    den.mul_pow10((-exp10) as u32);
    let s = 68 + den.bit_len() as i64 - d.bit_len() as i64;
    if s >= 0 {
        d.shl(s as u32);
    } else {
        den.shl((-s) as u32);
    }
    let (q, rem_nonzero) = d.div_small_quotient(&den);
    round_pack(fmt, false, q, -s as i32, rem_nonzero)
}

fn strip_leading_zeros(d: &[u8]) -> &[u8] {
    let k = d.iter().position(|&c| c != 0).unwrap_or(d.len());
    &d[k..]
}

/// A non-negative big integer, 32-bit limbs, least significant first, no
/// leading zero limbs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Big(Vec<u32>);

impl Big {
    fn zero() -> Big {
        Big(Vec::new())
    }

    fn one() -> Big {
        Big(vec![1])
    }

    fn trim(&mut self) {
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
    }

    fn bit_len(&self) -> u64 {
        match self.0.last() {
            None => 0,
            Some(&top) => 32 * (self.0.len() as u64 - 1) + u64::from(32 - top.leading_zeros()),
        }
    }

    fn bit(&self, i: u64) -> bool {
        self.0.get((i / 32) as usize).is_some_and(|w| (w >> (i % 32)) & 1 == 1)
    }

    fn mul_small(&mut self, m: u32) {
        let mut carry = 0u64;
        for w in &mut self.0 {
            let t = u64::from(*w) * u64::from(m) + carry;
            *w = t as u32;
            carry = t >> 32;
        }
        if carry != 0 {
            self.0.push(carry as u32);
        }
        self.trim();
    }

    fn add_small(&mut self, a: u32) {
        let mut carry = u64::from(a);
        for w in &mut self.0 {
            if carry == 0 {
                break;
            }
            let t = u64::from(*w) + carry;
            *w = t as u32;
            carry = t >> 32;
        }
        if carry != 0 {
            self.0.push(carry as u32);
        }
    }

    fn mul_pow10(&mut self, mut k: u32) {
        while k >= 9 {
            self.mul_small(1_000_000_000);
            k -= 9;
        }
        self.mul_small(10u32.pow(k));
    }

    fn shl(&mut self, s: u32) {
        if self.0.is_empty() {
            return;
        }
        let (words, bits) = ((s / 32) as usize, s % 32);
        if bits != 0 {
            let mut carry = 0u32;
            for w in &mut self.0 {
                let nw = (*w << bits) | carry;
                carry = *w >> (32 - bits);
                *w = nw;
            }
            if carry != 0 {
                self.0.push(carry);
            }
        }
        self.0.splice(0..0, std::iter::repeat(0).take(words));
    }

    fn cmp(&self, o: &Big) -> Ordering {
        self.0.len().cmp(&o.0.len()).then_with(|| self.0.iter().rev().cmp(o.0.iter().rev()))
    }

    /// `self -= o` (requires `self >= o`).
    fn sub(&mut self, o: &Big) {
        let mut borrow = 0i64;
        for (k, w) in self.0.iter_mut().enumerate() {
            let t = i64::from(*w) - i64::from(o.0.get(k).copied().unwrap_or(0)) - borrow;
            borrow = i64::from(t < 0);
            *w = t.rem_euclid(1 << 32) as u32;
        }
        debug_assert_eq!(borrow, 0);
        self.trim();
    }

    /// The top (at most) 128 bits as an integer, how far they are shifted
    /// (`self ≈ sig << shift`) and whether any lower bit is set.
    fn top_bits(&self) -> (u128, i64, bool) {
        let n = self.bit_len();
        let shift = n.saturating_sub(128);
        let mut sig = 0u128;
        for i in (shift..n).rev() {
            sig = sig << 1 | u128::from(self.bit(i));
        }
        let sticky = (0..shift).any(|i| self.bit(i));
        (sig, shift as i64, sticky)
    }

    /// `self / den` when the quotient fits 128 bits (binary long division),
    /// and whether the remainder is non-zero. Consumes `self` as the
    /// remainder.
    fn div_small_quotient(&mut self, den: &Big) -> (u128, bool) {
        let mut q = 0u128;
        let span = self.bit_len().saturating_sub(den.bit_len());
        debug_assert!(span < 128);
        for i in (0..=span).rev() {
            let mut d = den.clone();
            d.shl(i as u32);
            if self.cmp(&d) != Ordering::Less {
                self.sub(&d);
                q |= 1 << i;
            }
        }
        (q, !self.0.is_empty())
    }
}

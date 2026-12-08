//! Known values. The exhaustive comparison with the x87 unit and glibc is
//! in `tests/x87.rs`.

use super::*;

fn f(s: &str) -> F80 {
    F80::parse(s).unwrap()
}

fn bits(x: F80) -> String {
    format!("{:04x}:{:016x}", x.sign_exp(), x.significand())
}

#[test]
fn constants_and_layout() {
    assert_eq!(bits(F80::ONE), "3fff:8000000000000000");
    assert_eq!(bits(F80::MAX), "7ffe:ffffffffffffffff");
    assert_eq!(bits(F80::INDEFINITE), "ffff:c000000000000000");
    assert_eq!(F80::from_le_bytes(F80::ONE.to_le_bytes()), F80::ONE);
    assert_eq!(F80::ONE.to_le_bytes(), [0, 0, 0, 0, 0, 0, 0, 0x80, 0xff, 0x3f]);
    assert_eq!(F80::from_bits(u128::MAX).to_bits() >> 80, 0);
}

#[test]
fn literals_of_float_h() {
    // gcc's __LDBL_*__ spellings and their bit patterns (`x/gx` of gcc's
    // own constants).
    assert_eq!(f("1.18973149535723176502126385303097021e+4932"), F80::MAX);
    assert_eq!(bits(f("3.36210314311209350626267781732175260e-4932")), "0001:8000000000000000");
    assert_eq!(bits(f("1.08420217248550443400745280086994171e-19")), "3fc0:8000000000000000");
    assert_eq!(bits(f("3.64519953188247460252840593361941982e-4951")), "0000:0000000000000001");
    assert_eq!(bits(f("0.1")), "3ffb:cccccccccccccccd");
    assert_eq!(bits(f("1e4933")), "7fff:8000000000000000");
    assert_eq!(bits(f("1e-4952")), "0000:0000000000000000");
    assert_eq!(bits(f("0x1p-16445")), "0000:0000000000000001");
    assert_eq!(bits(f("0x1.fffffffffffffffep16383")), "7ffe:ffffffffffffffff");
    assert_eq!(bits(f("0x1.ffffffffffffffffp16383")), "7fff:8000000000000000");
    assert_eq!(f("0x.8p1"), F80::ONE);
    assert_eq!(f("1."), F80::ONE);
    assert_eq!(f(".1e1"), F80::ONE);
    assert_eq!(f("100000000000000000000e-20"), F80::ONE);
}

/// The hex and `float` literal bugs of the old lexer (`docs/COMPAT_AUDIT.md`).
#[test]
fn f64_and_f32_literals_round_once() {
    assert_eq!(parse_f64("0x1p-1074").unwrap().to_bits(), 1);
    assert_eq!(parse_f64("0x1.000000000000081p0").unwrap().to_bits(), 0x3ff0_0000_0000_0001);
    assert_eq!(parse_f64("0x1.0000000000000800p0").unwrap().to_bits(), 0x3ff0_0000_0000_0000);
    assert_eq!(parse_f64("0x1.0000000000001800p0").unwrap().to_bits(), 0x3ff0_0000_0000_0002);
    assert_eq!(parse_f32("1.0000000596046447753906250001").unwrap().to_bits(), 0x3f80_0001);
    assert_eq!(parse_f32("1.00000005960464477539062499").unwrap().to_bits(), 0x3f80_0000);
    assert_eq!(parse_f32("0x1.000001000000000000001p0").unwrap().to_bits(), 0x3f80_0001);
    assert_eq!(parse_f64("2.4703282292062328e-324").unwrap().to_bits(), 1);
    assert_eq!(parse_f64("2.4703282292062327e-324").unwrap().to_bits(), 0);
    assert_eq!(parse_f64("1.7976931348623158e308").unwrap(), f64::MAX);
    assert_eq!(parse_f64("1.7976931348623159e308").unwrap(), f64::INFINITY);
    for s in ["1.5", "3.141592653589793", "1e300", "4.9e-324", "123456789012345678901234567890e-10", "0.000001"] {
        assert_eq!(parse_f64(s).unwrap(), s.parse::<f64>().unwrap(), "{s}");
        assert_eq!(parse_f32(s).unwrap(), s.parse::<f32>().unwrap(), "{s}");
    }
}

#[test]
fn malformed_literals() {
    for s in ["", ".", "e5", "1e", "1e+", "0x1.8", "0x", "0xp1", "1.2.3", "12", "1f", "0x1g", "1e5x", "inf", "nan"] {
        assert!(F80::parse(s).is_err(), "{s:?}");
    }
}

#[test]
fn arithmetic_beyond_double() {
    let one = F80::ONE;
    let three = F80::from_i64(3);
    let third = one.div(three);
    assert_eq!(bits(third), "3ffd:aaaaaaaaaaaaaaab");
    // 1 + 2^-63 is exact in f80 and 1 in f64.
    let tiny = f("0x1p-63");
    let sum = one.add(tiny);
    assert_eq!(bits(sum), "3fff:8000000000000001");
    assert_eq!(sum.to_f64(), 1.0);
    assert_eq!(sum.sub(one), tiny);
    // Ties to even at 64 bits: 1 + 2^-64 → 1, 1 + 3·2^-64 → 1 + 2^-62.
    assert_eq!(one.add(f("0x1p-64")), one);
    assert_eq!(bits(one.add(f("0x3p-64"))), "3fff:8000000000000002");
    assert_eq!(F80::from_u64(u64::MAX).to_i128_trunc(), Some(i128::from(u64::MAX)));
    assert_eq!(F80::from_i64(i64::MIN).to_i128_trunc(), Some(i128::from(i64::MIN)));
    assert_eq!(f("2.75").neg().to_i128_trunc(), Some(-2));
    assert_eq!(F80::INFINITY.to_i128_trunc(), None);
    assert_eq!(F80::from_i128(i128::MAX).to_i128_trunc(), None, "2^127 after rounding");
}

#[test]
fn special_values() {
    let (pz, nz) = (F80::ZERO, F80::ZERO.neg());
    assert_eq!(pz.add(nz), pz);
    assert_eq!(nz.add(nz), nz);
    assert_eq!(F80::ONE.sub(F80::ONE), pz);
    assert_eq!(F80::INFINITY.sub(F80::INFINITY), F80::INDEFINITE);
    assert_eq!(pz.mul(F80::INFINITY), F80::INDEFINITE);
    assert_eq!(pz.div(pz), F80::INDEFINITE);
    assert_eq!(F80::ONE.div(nz), F80::NEG_INFINITY);
    assert_eq!(F80::MAX.add(F80::MAX), F80::INFINITY);
    assert_eq!(pz.partial_cmp(nz), Some(Ordering::Equal));
    assert_eq!(F80::INDEFINITE.partial_cmp(pz), None);
    assert_eq!(F80::ONE.neg().partial_cmp(pz), Some(Ordering::Less));
    assert!(F80::from_f64(f64::NAN).is_nan());
    assert_eq!(F80::from_f64(-0.0), nz);
    assert_eq!(F80::from_f64(f64::from_bits(1)).to_f64().to_bits(), 1);
    assert_eq!(F80::from_f32(f32::MAX).to_f32(), f32::MAX);
    assert_eq!(F80::MAX.to_f64(), f64::INFINITY);
}

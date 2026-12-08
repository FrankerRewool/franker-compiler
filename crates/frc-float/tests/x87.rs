//! `frc-float` against the hardware: a helper compiled by gcc performs the
//! same operations on the x87 unit (`long double`), converts with
//! `fld`/`fstp`/`fild`/`fistp`, compares with `fcomi`/`fucomi`, and parses
//! with glibc's `strtold`/`strtod`/`strtof` (correctly rounded). Every
//! result is compared bit for bit with `frc-float`. Inputs: the special and
//! boundary encodings (zeros, denormals, pseudo-denormals, unnormals,
//! infinities, quiet and signalling NaNs with payloads, pseudo-NaNs), every
//! pair of them, and seeded random values aimed at the hard cases
//! (cancellation, rounding ties, overflow and underflow, decimal midpoints
//! between two representable values). Skipped when gcc is missing.

use frc_float::{parse_f32, parse_f64, F80};
use std::cmp::Ordering;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Command;

const HELPER: &str = r#"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
typedef unsigned long long u64;
static long double mk(const char *h) {
    char a[5], b[17];
    memcpy(a, h, 4); a[4] = 0; memcpy(b, h + 4, 16); b[16] = 0;
    unsigned short se = (unsigned short)strtoul(a, 0, 16);
    u64 m = strtoull(b, 0, 16);
    unsigned char buf[16] = {0};
    memcpy(buf, &m, 8); memcpy(buf + 8, &se, 2);
    long double x; memcpy(&x, buf, 16); return x;
}
static void put(long double x) {
    unsigned char buf[16]; memcpy(buf, &x, 16);
    u64 m; unsigned short se; memcpy(&m, buf, 8); memcpy(&se, buf + 8, 2);
    printf("%04x%016llx\n", se, m);
}
int main(void) {
    static char line[1 << 16];
    while (fgets(line, sizeof line, stdin)) {
        char *op = strtok(line, " \n"), *x = strtok(0, " \n"), *y = strtok(0, " \n");
        volatile long double a = 0, b = 0;
        switch (op[0]) {
        case 'A': a = mk(x); b = mk(y); put(a + b); break;
        case 'S': a = mk(x); b = mk(y); put(a - b); break;
        case 'M': a = mk(x); b = mk(y); put(a * b); break;
        case 'D': a = mk(x); b = mk(y); put(a / b); break;
        case 'C': a = mk(x); b = mk(y);
            printf("%d%d%d%d\n", a < b, a == b, a > b, __builtin_isunordered(a, b)); break;
        case 'T': { a = mk(x); volatile double d = a; volatile float f = a; u64 db; unsigned fb;
            double dd = d; float ff = f; memcpy(&db, &dd, 8); memcpy(&fb, &ff, 4);
            printf("%016llx %08x\n", db, fb); break; }
        case 'I': a = mk(x); printf("%lld\n", (long long)a); break;
        case 'F': { u64 v = strtoull(x, 0, 16); double d; memcpy(&d, &v, 8); volatile double vd = d; put(vd); break; }
        case 'G': { unsigned v = (unsigned)strtoul(x, 0, 16); float f; memcpy(&f, &v, 4); volatile float vf = f; put(vf); break; }
        case 'L': { volatile long long v = strtoll(x, 0, 10); put(v); break; }
        case 'U': { volatile u64 v = strtoull(x, 0, 10); put(v); break; }
        case 'P': put(strtold(x, 0)); break;
        case 'Q': { double d = strtod(x, 0); u64 v; memcpy(&v, &d, 8); printf("%016llx\n", v); break; }
        case 'R': { float f = strtof(x, 0); unsigned v; memcpy(&v, &f, 4); printf("%08x\n", v); break; }
        }
    }
    return 0;
}
"#;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn hex80(x: F80) -> String {
    let b = x.to_bits();
    format!("{:04x}{:016x}", (b >> 64) as u16, b as u64)
}

fn f80(se: u16, m: u64) -> F80 {
    F80::from_bits(u128::from(se) << 64 | u128::from(m))
}

/// The special and boundary encodings, both signs.
fn specials() -> Vec<F80> {
    let pos: [(u16, u64); 24] = [
        (0, 0),
        (0, 1),
        (0, 0x7fff_ffff_ffff_ffff),
        (0, 0x8000_0000_0000_0001), // pseudo-denormal
        (1, 0x8000_0000_0000_0000),
        (1, 0xffff_ffff_ffff_ffff),
        (0x3ffe, 0xffff_ffff_ffff_ffff),
        (0x3fff, 0x8000_0000_0000_0000),
        (0x3fff, 0x8000_0000_0000_0001),
        (0x3fff, 0xc000_0000_0000_0000),
        (0x403e, 0x8000_0000_0000_0000), // 2^63
        (0x403e, 0xffff_ffff_ffff_ffff),
        (0x7ffe, 0xffff_ffff_ffff_ffff),
        (0x7fff, 0x8000_0000_0000_0000), // inf
        (0x7fff, 0xc000_0000_0000_0000), // quiet NaN
        (0x7fff, 0xc000_0000_0000_1234),
        (0x7fff, 0x8000_0000_0000_0001), // signalling NaN
        (0x7fff, 0xa000_0000_0000_0000),
        (0x3fff, 0x4000_0000_0000_0000), // unnormal
        (0x7fff, 0x0000_0000_0000_0000), // pseudo-infinity
        (0x7fff, 0x4000_0000_0000_0001), // pseudo-NaN
        (0x3c00, 0x8000_0000_0000_0000), // near the f64 denormal range
        (0x3f80, 0x8000_0400_0000_0000), // near the f32 denormal range, a tie for f32
        (0x43fe, 0xffff_ffff_ffff_f800), // rounds to f64 infinity
    ];
    pos.iter().flat_map(|&(e, m)| [f80(e, m), f80(e | 0x8000, m)]).collect()
}

/// A random finite or special value, biased toward the hard cases.
fn random(r: &mut Rng, near: Option<F80>) -> F80 {
    let sign = (r.next() & 1) as u16 * 0x8000;
    let mant = match r.below(6) {
        0 => r.next() | 1 << 63,
        1 => (1 << 63) | (r.next() & 0xffff),             // few low bits
        2 => u64::MAX - (r.next() & 0xffff),              // near a carry
        3 => (r.next() | 1 << 63) & !0x7ff | 0x400,       // an f64 tie
        4 => (r.next() | 1 << 63) & !0xff_ffff_ffff | 0x80_0000_0000, // an f32 tie
        _ => r.next() | 1 << 63,
    };
    let exp: u16 = match (near, r.below(5)) {
        // Close exponents: cancellation and alignment.
        (Some(n), 0..=2) => {
            let e = (n.to_bits() >> 64) as u16 & 0x7fff;
            (i32::from(e) + r.below(140) as i32 - 70).clamp(0, 0x7ffe) as u16
        }
        (_, 3) => match r.below(4) {
            0 => r.below(80) as u16,                           // denormal range
            1 => 0x7ffe - r.below(80) as u16,                  // overflow range
            2 => (16383 - 1022 - 70 + r.below(140)) as u16,    // f64 denormals
            _ => (16383 - 126 - 40 + r.below(80)) as u16,      // f32 denormals
        },
        _ => (r.below(0x7ffe) + 1) as u16,
    };
    let mant = if exp == 0 { mant >> (1 + r.below(63)) } else { mant };
    if r.below(50) == 0 {
        return specials()[r.below(48) as usize];
    }
    f80(exp | sign, mant)
}

fn ops(a: F80, b: F80, input: &mut String, want: &mut Vec<String>) {
    for (op, res) in [('A', a.add(b)), ('S', a.sub(b)), ('M', a.mul(b)), ('D', a.div(b))] {
        writeln!(input, "{op} {} {}", hex80(a), hex80(b)).unwrap();
        want.push(hex80(res));
    }
    writeln!(input, "C {} {}", hex80(a), hex80(b)).unwrap();
    let c = a.partial_cmp(b);
    want.push(format!("{}{}{}{}", u8::from(c == Some(Ordering::Less)), u8::from(c == Some(Ordering::Equal)), u8::from(c == Some(Ordering::Greater)), u8::from(c.is_none())));
}

fn conversions(a: F80, input: &mut String, want: &mut Vec<String>) {
    writeln!(input, "T {}", hex80(a)).unwrap();
    want.push(format!("{:016x} {:08x}", a.to_f64().to_bits(), a.to_f32().to_bits()));
    if let Some(v) = a.to_i128_trunc().and_then(|v| i64::try_from(v).ok()) {
        writeln!(input, "I {}", hex80(a)).unwrap();
        want.push(v.to_string());
    }
}

/// The exact decimal expansion of `m × 2^e` (finite: a binary fraction).
fn exact_decimal(m: u128, e: i32) -> String {
    // value = m·2^e = (m·2^e) if e ≥ 0, else m·5^-e / 10^-e.
    let mut limbs: Vec<u32> = vec![m as u32, (m >> 32) as u32, (m >> 64) as u32, (m >> 96) as u32];
    let mul = |l: &mut Vec<u32>, k: u32| {
        let mut c = 0u64;
        for w in l.iter_mut() {
            let t = u64::from(*w) * u64::from(k) + c;
            *w = t as u32;
            c = t >> 32;
        }
        if c != 0 {
            l.push(c as u32);
        }
    };
    let k = if e >= 0 {
        for _ in 0..e {
            mul(&mut limbs, 2);
        }
        0
    } else {
        for _ in 0..-e {
            mul(&mut limbs, 5);
        }
        -e as usize
    };
    // To decimal digits.
    let mut digits = Vec::new();
    while limbs.iter().any(|&w| w != 0) {
        let mut rem = 0u64;
        for w in limbs.iter_mut().rev() {
            let t = (rem << 32) | u64::from(*w);
            *w = (t / 10) as u32;
            rem = t % 10;
        }
        digits.push(b'0' + rem as u8);
    }
    while digits.len() <= k {
        digits.push(b'0');
    }
    digits.reverse();
    let s = String::from_utf8(digits).unwrap();
    let (int, frac) = s.split_at(s.len() - k);
    format!("{int}.{frac}")
}

/// Decimal strings exactly at, just above and just below the midpoint
/// between `m·2^e` and the next value with `bits` significant bits.
fn midpoints(m: u64, e: i32, out: &mut Vec<String>) {
    if e >= 1 {
        return; // an integer midpoint has no fractional digit to perturb
    }
    let mid = exact_decimal(u128::from(m) << 1 | 1, e - 1);
    assert!(mid.ends_with('5'), "{mid}");
    out.push(mid.clone());
    out.push(format!("{mid}000000000000000000001"));
    out.push(format!("{}4999999999999999999999", &mid[..mid.len() - 1]));
}

fn random_decimal(r: &mut Rng, emin: i32, emax: i32) -> String {
    let n = 1 + r.below(40) as usize;
    let digits: String = (0..n).map(|i| char::from(b'0' + if i == 0 { 1 + r.below(9) } else { r.below(10) } as u8)).collect();
    let point = r.below(n as u64 + 1) as usize;
    let e = emin + r.below((emax - emin) as u64) as i32;
    format!("{}.{}e{e}", &digits[..point], &digits[point..])
}

fn random_hex(r: &mut Rng, emin: i32, emax: i32) -> String {
    let n = 1 + r.below(30) as usize;
    let digits: String = (0..n).map(|_| char::from_digit(r.below(16) as u32, 16).unwrap()).collect();
    let point = r.below(n as u64 + 1) as usize;
    let e = emin + r.below((emax - emin) as u64) as i32;
    format!("0x{}.{}p{e}", &digits[..point], &digits[point..])
}

#[test]
fn matches_the_x87_unit_and_glibc() {
    if Command::new("gcc").arg("--version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("skipping: gcc not found");
        return;
    }
    let dir: PathBuf = std::env::temp_dir().join(format!("frc-float-x87-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("helper.c");
    let exe = dir.join("helper");
    std::fs::write(&src, HELPER).unwrap();
    let cc = Command::new("gcc").args(["-O0", "-w", "-o"]).arg(&exe).arg(&src).output().unwrap();
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));

    let mut input = String::new();
    let mut want: Vec<String> = Vec::new();
    let sp = specials();
    for &a in &sp {
        conversions(a, &mut input, &mut want);
        for &b in &sp {
            ops(a, b, &mut input, &mut want);
        }
    }
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..40_000 {
        let a = random(&mut r, None);
        let b = random(&mut r, Some(a));
        ops(a, b, &mut input, &mut want);
        conversions(a, &mut input, &mut want);
    }
    // Exact subtraction of neighbours and huge cancellation.
    for _ in 0..2000 {
        let a = random(&mut r, None);
        let b = F80::from_bits(a.to_bits() + 1 + u128::from(r.below(3)));
        ops(a, b, &mut input, &mut want);
    }
    // A tie of the 64-bit result plus a bit that alignment shifts out
    // (`1 + (2^-64 + 2^-127)` rounds up, not to even): the smaller operand
    // has its top bit at the guard position or just below, and its last
    // bit set.
    for _ in 0..4000 {
        let ea = 200 + r.below(0x7e00) as u16;
        let a = f80(ea | (r.below(2) as u16) << 15, r.next() | 1 << 63);
        let low = if r.below(2) == 0 { 1 } else { r.next() & 0xff | 1 };
        let b = f80((ea - 63 - r.below(4) as u16) | (r.below(2) as u16) << 15, 1 << 63 | low);
        ops(a, b, &mut input, &mut want);
        ops(b, a, &mut input, &mut want);
    }
    // f64, f32 and integers to f80.
    let mut f64s: Vec<u64> = vec![0, 1 << 63, 1, 0x000f_ffff_ffff_ffff, 0x0010_0000_0000_0000, 0x3ff0_0000_0000_0000, 0x7fef_ffff_ffff_ffff, 0x7ff0_0000_0000_0000, 0x7ff8_0000_0000_0000, 0x7ff0_0000_0000_0001, 0x7ff4_0000_0000_1234, 0xfff8_0000_0000_0000];
    f64s.extend((0..3000).map(|_| r.next()));
    for v in f64s {
        writeln!(input, "F {v:016x}").unwrap();
        want.push(hex80(F80::from_f64(f64::from_bits(v))));
    }
    let mut f32s: Vec<u32> = vec![0, 1 << 31, 1, 0x007f_ffff, 0x0080_0000, 0x3f80_0000, 0x7f7f_ffff, 0x7f80_0000, 0x7fc0_0000, 0x7f80_0001, 0x7fa0_1234, 0xffc0_0000];
    f32s.extend((0..3000).map(|_| r.next() as u32));
    for v in f32s {
        writeln!(input, "G {v:08x}").unwrap();
        want.push(hex80(F80::from_f32(f32::from_bits(v))));
    }
    let mut ints: Vec<i64> = vec![0, 1, -1, i64::MAX, i64::MIN, 1 << 62, -(1 << 53) - 1];
    ints.extend((0..2000).map(|_| r.next() as i64 >> r.below(63)));
    for v in ints {
        writeln!(input, "L {v}").unwrap();
        want.push(hex80(F80::from_i64(v)));
        let u = v as u64;
        writeln!(input, "U {u}").unwrap();
        want.push(hex80(F80::from_u64(u)));
    }
    // Literals: random decimal and hexadecimal strings over each format's
    // range (and past it), and the midpoints between neighbours.
    let mut lits: Vec<String> = ["1.18973149535723176502126385303097021e+4932", "3.64519953188247460252840593361941982e-4951", "1.8225997659412373012642029668097099e-4951", "1.8225997659412373012642029668097100e-4951", "0.1", "1e-400", "2.4703282292062327208828439643411068e-324", "7.0064923216240861e-46", "0x1.fffffffffffffffffp16383", "0x.00000000001p-16400", "123456789012345678901234567890123456789012345678901234567890e-30"].iter().map(|s| (*s).to_string()).collect();
    for _ in 0..3000 {
        lits.push(random_decimal(&mut r, -4960, 4940));
        lits.push(random_decimal(&mut r, -60, 60));
        lits.push(random_decimal(&mut r, -330, 310));
        lits.push(random_decimal(&mut r, -50, 40));
        lits.push(random_hex(&mut r, -16500, 16400));
        lits.push(random_hex(&mut r, -1100, 1030));
        lits.push(random_hex(&mut r, -160, 130));
    }
    for _ in 0..1500 {
        // f80 neighbours: m and m+1 with 64 bits; f64: 53 bits; f32: 24.
        let e = r.below(400) as i32 - 200;
        midpoints(r.next() | 1 << 63, e - 63, &mut lits);
        midpoints((r.next() >> 11) | 1 << 52, e - 52, &mut lits);
        midpoints((r.next() >> 40) | 1 << 23, (e % 100) - 23, &mut lits);
    }
    for s in &lits {
        writeln!(input, "P {s}").unwrap();
        want.push(hex80(F80::parse(s).unwrap()));
        writeln!(input, "Q {s}").unwrap();
        want.push(format!("{:016x}", parse_f64(s).unwrap().to_bits()));
        writeln!(input, "R {s}").unwrap();
        want.push(format!("{:08x}", parse_f32(s).unwrap().to_bits()));
    }

    let in_path = dir.join("input.txt");
    std::fs::write(&in_path, &input).unwrap();
    let out = Command::new(&exe).stdin(std::fs::File::open(&in_path).unwrap()).output().unwrap();
    assert!(out.status.success());
    let got: Vec<&str> = std::str::from_utf8(&out.stdout).unwrap().lines().collect();
    let lines: Vec<&str> = input.lines().collect();
    assert_eq!(got.len(), want.len(), "helper answered {} of {} lines", got.len(), want.len());
    let bad: Vec<String> = (0..want.len()).filter(|&i| got[i] != want[i]).map(|i| format!("{}\n    x87/glibc {}\n    frc-float {}", lines[i], got[i], want[i])).collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(bad.is_empty(), "{} of {} results differ, first ones:\n{}", bad.len(), want.len(), bad.iter().take(25).cloned().collect::<Vec<_>>().join("\n"));
    eprintln!("{} results identical to the x87 unit and glibc", want.len());
}

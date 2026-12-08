//! x87 instruction sequences shared by both backends: franker-native emits
//! them inline (`emit/x87.rs`), the Cranelift backend inside its x87 helper
//! functions (`frc-backend-cranelift/src/x87.rs`). One definition of the
//! semantics FIR gives `f80` conversions, the same as
//! `frc_optimizer`'s `fold::sat_x87_to_int`.

use crate::x64::{AluOp, Code, Cond, Gpr, Inst, Mem, Rm, Size, X87MemOp, X87Op, RAX};

/// Scratch memory of the sequences: two control words, an f32 constant
/// and an 8-byte integer, at distinct addresses.
#[derive(Debug, Clone, Copy)]
pub struct Scratch {
    pub saved_cw: Mem,
    pub trunc_cw: Mem,
    pub konst: Mem,
    pub int: Mem,
}

/// The f32 with value `±2^k`, as bits.
pub fn pow2_f32(k: u32, negative: bool) -> i32 {
    ((u32::from(negative) << 31) | ((127 + k) << 23)) as i32
}

/// Compare the f32 constant `bits` (stored to `s.konst`) with `st0`, which
/// stays: the flags of `ucomiss c, x`.
fn compare_const(v: &mut Vec<Inst>, s: &Scratch, bits: i32) {
    v.push(Inst::MovMI { size: Size::D, dst: s.konst, imm: bits });
    v.push(Inst::X87M { op: X87MemOp::FldS, mem: s.konst });
    v.push(Inst::X87 { op: X87Op::Fucomip, i: 1 });
}

/// Pop `st0` with `fistp qword`, rounded toward zero (the control word is
/// changed around it and restored), and load the integer into `out`. Uses
/// rax.
fn fistp_trunc(v: &mut Vec<Inst>, s: &Scratch, out: Gpr) {
    v.push(Inst::X87M { op: X87MemOp::Fnstcw, mem: s.saved_cw });
    v.push(Inst::Movzx { from: Size::W, dst: RAX, src: Rm::M(s.saved_cw) });
    v.push(Inst::AluRI { op: AluOp::Or, size: Size::D, dst: RAX, imm: 0x0C00 });
    v.push(Inst::MovMR { size: Size::W, dst: s.trunc_cw, src: RAX });
    v.push(Inst::X87M { op: X87MemOp::Fldcw, mem: s.trunc_cw });
    v.push(Inst::X87M { op: X87MemOp::FistpQ, mem: s.int });
    v.push(Inst::X87M { op: X87MemOp::Fldcw, mem: s.saved_cw });
    v.push(Inst::MovRM { size: Size::Q, dst: out, src: s.int });
}

/// Convert `st0` (popped) to an `n`-bit signed or unsigned integer in
/// `out`, saturating as FIR specifies: NaN (or an invalid encoding) gives
/// 0, out-of-range values the nearest bound (comparisons with `±2^k`
/// before a truncating `fistp`; `u64` values from 2^63 up are converted
/// after subtracting 2^63). The 64-bit result is in `out`; every path
/// ends at the end of the returned sequence. Uses rax.
pub fn to_int(code: &mut Code, s: &Scratch, signed: bool, n: u32, out: Gpr) -> Vec<Inst> {
    let (nan, done, max, low) = (code.new_label(), code.new_label(), code.new_label(), code.new_label());
    let mut v = Vec::new();
    // Unordered with itself: a NaN or an invalid encoding.
    v.push(Inst::X87 { op: X87Op::Fucomi, i: 0 });
    v.push(Inst::Jcc(Cond::P, nan));
    let (max_val, low_val): (i64, i64) = if signed {
        // x ≥ 2^(n-1) → max; x < -2^(n-1) → min.
        compare_const(&mut v, s, pow2_f32(n - 1, false));
        v.push(Inst::Jcc(Cond::Be, max));
        compare_const(&mut v, s, pow2_f32(n - 1, true));
        v.push(Inst::Jcc(Cond::A, low));
        let mx = if n >= 64 { i64::MAX } else { (1i64 << (n - 1)) - 1 };
        let mn = if n >= 64 { i64::MIN } else { -(1i64 << (n - 1)) };
        (mx, mn)
    } else {
        // x < 0 → 0; x ≥ 2^n → max.
        compare_const(&mut v, s, 0);
        v.push(Inst::Jcc(Cond::A, low));
        compare_const(&mut v, s, pow2_f32(n, false));
        v.push(Inst::Jcc(Cond::Be, max));
        (if n >= 64 { -1 } else { ((1u64 << n) - 1) as i64 }, 0)
    };
    if !signed && n >= 64 {
        // [2^63, 2^64): subtract 2^63 (exact), convert, set bit 63.
        let small = code.new_label();
        compare_const(&mut v, s, pow2_f32(63, false));
        v.push(Inst::Jcc(Cond::A, small));
        v.push(Inst::X87M { op: X87MemOp::FsubS, mem: s.konst });
        fistp_trunc(&mut v, s, out);
        v.push(Inst::Btc { size: Size::Q, dst: out, bit: 63 });
        v.push(Inst::Jmp(done));
        v.push(Inst::Bind(small));
    }
    fistp_trunc(&mut v, s, out);
    v.push(Inst::Jmp(done));
    v.push(Inst::Bind(max));
    v.push(Inst::X87 { op: X87Op::FstpSt, i: 0 });
    // (The 32-bit form zero-extends: shorter for bounds below 2^32.)
    let size = if (0..=i64::from(u32::MAX)).contains(&max_val) { Size::D } else { Size::Q };
    v.push(Inst::MovRI { size, dst: out, imm: max_val });
    v.push(Inst::Jmp(done));
    v.push(Inst::Bind(low));
    v.push(Inst::X87 { op: X87Op::FstpSt, i: 0 });
    v.push(Inst::MovRI { size: Size::Q, dst: out, imm: low_val });
    v.push(Inst::Jmp(done));
    v.push(Inst::Bind(nan));
    v.push(Inst::X87 { op: X87Op::FstpSt, i: 0 });
    v.push(Inst::MovRI { size: Size::D, dst: out, imm: 0 });
    v.push(Inst::Bind(done));
    v
}

/// After `fild qword` of the 64-bit integer in `tested`: add 2^64 to
/// `st0` when its top bit is set, so the value is read as unsigned (exact:
/// 64-bit significands). Uses `konst` for the f32 constant.
pub fn from_u64_fixup(code: &mut Code, tested: Gpr, konst: Mem) -> Vec<Inst> {
    let done = code.new_label();
    vec![
        Inst::Test { size: Size::Q, a: tested, b: tested },
        Inst::Jcc(Cond::Ns, done),
        Inst::MovMI { size: Size::D, dst: konst, imm: pow2_f32(64, false) },
        Inst::X87M { op: X87MemOp::FaddS, mem: konst },
        Inst::Bind(done),
    ]
}

use super::*;
use std::process::Command;

fn regs() -> Vec<Gpr> {
    (0..16).map(Gpr).collect()
}

fn mems() -> Vec<Mem> {
    let mut v = Vec::new();
    for b in [RAX, RCX, RSP, RBP, RSI, R8, R11, R12, R13, R15] {
        for d in [0, 8, -8, 127, -128, 128, 4096, -70000] {
            v.push(Mem::base(b, d));
        }
    }
    for (b, i) in [(RAX, RCX), (R12, R13), (RBP, R9), (R13, RAX), (RSP, R15)] {
        for sc in [1u8, 2, 4, 8] {
            v.push(Mem::Index { base: b, index: i, scale: sc, disp: if sc == 8 { 16 } else { 0 } });
        }
    }
    v
}

/// A broad sample of every instruction form with interesting operands.
fn sample() -> Vec<Inst> {
    let mut v = Vec::new();
    // Atomic instructions (G9): every size, register and a few addresses.
    for size in [Size::B, Size::W, Size::D, Size::Q] {
        for reg in regs() {
            if reg == RSP {
                continue;
            }
            for mem in [Mem::base(RAX, 0), Mem::base(R13, 8), Mem::base(RSP, -16), Mem::Index { base: R12, index: R9, scale: 4, disp: 4096 }] {
                v.push(Inst::Xchg { size, mem, reg });
                v.push(Inst::LockXadd { size, mem, reg });
                v.push(Inst::LockCmpxchg { size, mem, reg });
            }
        }
    }
    v.push(Inst::Mfence);
    for a in [0u8, 3, 8, 14, 15] {
        for b in [0u8, 7, 9, 15] {
            let (xa, xb) = (Xmm(a), Xmm(b));
            v.push(Inst::VecMov { dst: xa, src: XRm::X(xb) });
            for op in [VecOp::AddPs, VecOp::AddPd, VecOp::SubPs, VecOp::SubPd, VecOp::MulPs, VecOp::MulPd, VecOp::DivPs, VecOp::DivPd, VecOp::PaddD, VecOp::PaddQ, VecOp::PsubD, VecOp::PsubQ, VecOp::Pand, VecOp::Por, VecOp::Pxor, VecOp::PaddB, VecOp::PaddW, VecOp::PsubB, VecOp::PsubW, VecOp::PsubusB, VecOp::PsubusW, VecOp::PmullW, VecOp::Pandn, VecOp::PunpcklBw, VecOp::PunpcklWd, VecOp::PunpcklDq, VecOp::PunpckhBw, VecOp::PunpckhWd, VecOp::PunpckhDq, VecOp::PcmpeqB, VecOp::PcmpeqW, VecOp::PcmpeqD, VecOp::PcmpgtB, VecOp::PcmpgtW, VecOp::PcmpgtD, VecOp::Packsswb, VecOp::Packssdw, VecOp::Cvtdq2ps, VecOp::Cvtdq2pd, VecOp::Cvtps2pd, VecOp::Cvtpd2ps, VecOp::Movhlps] {
                v.push(Inst::VecArith { op, dst: xa, src: XRm::X(xb) });
            }
            for imm in [0u8, 0x4E, 0xB1] {
                v.push(Inst::Pshufd { dst: xa, src: XRm::X(xb), imm });
            }
            v.push(Inst::Shufps { dst: xa, src: XRm::X(xb), imm: 0 });
            v.push(Inst::Movlhps { dst: xa, src: xb });
            // AVX/AVX2 (VEX), with a third register for the 3-operand forms.
            let xc = Xmm((a + b) % 16);
            for op in [AvxOp::AddPs, AvxOp::AddPd, AvxOp::SubPs, AvxOp::SubPd, AvxOp::MulPs, AvxOp::MulPd, AvxOp::DivPs, AvxOp::DivPd, AvxOp::PaddB, AvxOp::PaddW, AvxOp::PaddD, AvxOp::PaddQ, AvxOp::PsubB, AvxOp::PsubW, AvxOp::PsubD, AvxOp::PsubQ, AvxOp::PsubusB, AvxOp::PsubusW, AvxOp::Pand, AvxOp::Por, AvxOp::Pxor, AvxOp::Pandn, AvxOp::PmullW, AvxOp::PmullD, AvxOp::PcmpeqB, AvxOp::PcmpeqW, AvxOp::PcmpeqD, AvxOp::PcmpeqQ, AvxOp::PcmpgtB, AvxOp::PcmpgtW, AvxOp::PcmpgtD, AvxOp::PcmpgtQ, AvxOp::Packsswb, AvxOp::Packssdw, AvxOp::Cvtdq2ps, AvxOp::Cvtdq2pd, AvxOp::Cvtps2pd, AvxOp::Cvtpd2ps, AvxOp::PmovsxBw, AvxOp::PmovsxWd, AvxOp::PmovsxDq, AvxOp::PmovzxBw, AvxOp::PmovzxWd, AvxOp::PmovzxDq, AvxOp::PbroadcastB, AvxOp::PbroadcastW, AvxOp::PbroadcastD, AvxOp::PbroadcastQ, AvxOp::BroadcastSs, AvxOp::BroadcastSd] {
                v.push(Inst::Avx { op, dst: xa, src1: xc, src2: XRm::X(xb) });
            }
            for pred in [0u8, 1, 2, 4] {
                v.push(Inst::AvxCmp { double: false, dst: xa, src1: xc, src2: XRm::X(xb), pred });
                v.push(Inst::AvxCmp { double: true, dst: xa, src1: xc, src2: XRm::X(xb), pred });
            }
            for op in [AvxShiftOp::Psllw, AvxShiftOp::Psrlw, AvxShiftOp::Psraw, AvxShiftOp::Pslld, AvxShiftOp::Psrld, AvxShiftOp::Psrad, AvxShiftOp::Psllq, AvxShiftOp::Psrlq] {
                v.push(Inst::AvxShift { op, dst: xa, src: xb, imm: 5 });
            }
            v.push(Inst::AvxMov { dst: xa, src: XRm::X(xb) });
            v.push(Inst::AvxShufps { dst: xa, src1: xc, src2: xb, imm: 0x88 });
            v.push(Inst::AvxPermq { dst: xa, src: xb, imm: 0xD8 });
            v.push(Inst::AvxExtractHigh { dst: xa, src: xb });
            v.push(Inst::AvxInsertHigh { dst: xa, src1: xc, src2: xb });
            for pred in [0u8, 1, 2, 4] {
                v.push(Inst::VecCmp { double: false, dst: xa, src: XRm::X(xb), pred });
                v.push(Inst::VecCmp { double: true, dst: xa, src: XRm::X(xb), pred });
            }
        }
        for op in [VecShiftOp::Pslld, VecShiftOp::Psrld, VecShiftOp::Psrad, VecShiftOp::Psllq, VecShiftOp::Psrlq, VecShiftOp::Psllw, VecShiftOp::Psrlw, VecShiftOp::Psraw] {
            v.push(Inst::VecShift { op, dst: Xmm(a), imm: 3 });
        }
    }
    let sizes = [Size::B, Size::W, Size::D, Size::Q];
    for &size in &sizes {
        for a in regs() {
            for b in [RAX, RCX, RSP, RBP, RSI, RDI, R8, R12, R15] {
                v.push(Inst::MovRR { size, dst: a, src: b });
                v.push(Inst::AluRR { op: AluOp::Add, size, dst: a, src: b });
                v.push(Inst::AluRR { op: AluOp::Cmp, size, dst: a, src: b });
                v.push(Inst::AluRR { op: AluOp::Adc, size, dst: a, src: b });
                v.push(Inst::AluRR { op: AluOp::Sbb, size, dst: a, src: b });
                v.push(Inst::Test { size, a, b });
            }
        }
        for m in mems() {
            for r in [RAX, RDX, RSI, R9, R14] {
                v.push(Inst::MovRM { size, dst: r, src: m });
                v.push(Inst::MovMR { size, dst: m, src: r });
                v.push(Inst::AluRM { op: AluOp::Sub, size, dst: r, src: m });
                v.push(Inst::AluRM { op: AluOp::Adc, size, dst: r, src: m });
                v.push(Inst::AluRM { op: AluOp::Sbb, size, dst: r, src: m });
            }
            v.push(Inst::MovMI { size, dst: m, imm: 5 });
            v.push(Inst::AluMI { op: AluOp::Cmp, size, dst: m, imm: 7 });
            for r in [RAX, RSI, R9, R14] {
                v.push(Inst::AluMR { op: AluOp::Cmp, size, dst: m, src: r });
            }
            if size != Size::B {
                v.push(Inst::AluMI { op: AluOp::And, size, dst: m, imm: 1000 });
            }
        }
        for r in regs() {
            for imm in [0, 1, -1, 127, -128, 128, 300, -100_000, i32::MAX] {
                if size == Size::B && i8::try_from(imm).is_err() {
                    continue;
                }
                if size == Size::W && i16::try_from(imm).is_err() {
                    continue;
                }
                for op in [AluOp::Add, AluOp::Or, AluOp::Adc, AluOp::Sbb, AluOp::And, AluOp::Sub, AluOp::Xor, AluOp::Cmp] {
                    v.push(Inst::AluRI { op, size, dst: r, imm });
                }
            }
            v.push(Inst::Neg { size, dst: r });
            v.push(Inst::Not { size, dst: r });
            v.push(Inst::Shift { op: ShiftOp::Rol, size, dst: r, amount: Some(8) });
            if matches!(size, Size::D | Size::Q) {
                v.push(Inst::Bswap { size, dst: r });
            }
            for op in [ShiftOp::Rol, ShiftOp::Ror, ShiftOp::Shl, ShiftOp::Shr, ShiftOp::Sar] {
                v.push(Inst::Shift { op, size, dst: r, amount: None });
                v.push(Inst::Shift { op, size, dst: r, amount: Some(1) });
                v.push(Inst::Shift { op, size, dst: r, amount: Some(5) });
            }
            v.push(Inst::Div { signed: true, size, src: Rm::R(r) });
            v.push(Inst::Div { signed: false, size, src: Rm::M(Mem::base(r, 8)) });
            v.push(Inst::MulWide { signed: false, size, src: Rm::R(r) });
            v.push(Inst::MulWide { signed: true, size, src: Rm::M(Mem::base(r, 8)) });
        }
    }
    for r in regs() {
        for imm in [0i64, 5, -5, i64::from(i32::MAX), i64::from(u32::MAX), 1 << 40, -(1 << 40), i64::MIN] {
            v.push(Inst::MovRI { size: Size::Q, dst: r, imm });
            if (0..=i64::from(u32::MAX)).contains(&imm) {
                v.push(Inst::MovRI { size: Size::D, dst: r, imm });
            }
        }
        for s in [RAX, RSI, R9, R12, RSP] {
            v.push(Inst::Movzx { from: Size::B, dst: r, src: Rm::R(s) });
            v.push(Inst::Movzx { from: Size::W, dst: r, src: Rm::R(s) });
            v.push(Inst::Movsx { from: Size::B, to: Size::D, dst: r, src: Rm::R(s) });
            v.push(Inst::Movsx { from: Size::B, to: Size::Q, dst: r, src: Rm::R(s) });
            v.push(Inst::Movsx { from: Size::W, to: Size::Q, dst: r, src: Rm::R(s) });
            v.push(Inst::Movsx { from: Size::D, to: Size::Q, dst: r, src: Rm::R(s) });
            v.push(Inst::Imul { size: Size::D, dst: r, src: Rm::R(s) });
            v.push(Inst::Imul { size: Size::Q, dst: r, src: Rm::R(s) });
            v.push(Inst::ImulI { size: Size::Q, dst: r, src: Rm::R(s), imm: 3 });
            v.push(Inst::ImulI { size: Size::D, dst: r, src: Rm::R(s), imm: 1000 });
            for cc in [Cond::E, Cond::Ne, Cond::L, Cond::Ae, Cond::G, Cond::Be, Cond::P] {
                v.push(Inst::Cmov { cc, size: Size::Q, dst: r, src: Rm::R(s) });
                v.push(Inst::Cmov { cc, size: Size::D, dst: r, src: Rm::M(Mem::base(s, 4)) });
            }
        }
        for cc in [Cond::E, Cond::Ne, Cond::L, Cond::Ge, Cond::A, Cond::Np] {
            v.push(Inst::Setcc { cc, dst: r });
        }
        v.push(Inst::Push(r));
        v.push(Inst::Pop(r));
        v.push(Inst::Btc { size: Size::Q, dst: r, bit: 63 });
        v.push(Inst::Btc { size: Size::D, dst: r, bit: 31 });
        v.push(Inst::CallR(r));
        v.push(Inst::JmpR(r));
        v.push(Inst::TailR(r));
        for m in [Mem::base(r, 0), Mem::base(r, -24)] {
            v.push(Inst::Lea { dst: r, mem: m });
            v.push(Inst::Movzx { from: Size::B, dst: R11, src: Rm::M(m) });
            v.push(Inst::Movsx { from: Size::D, to: Size::Q, dst: RAX, src: Rm::M(m) });
        }
        for x in [0u8, 7, 8, 15] {
            for m in [Mem::base(r, 0), Mem::base(r, 40), Mem::Index { base: r, index: R9, scale: 8, disp: 16 }] {
                v.push(Inst::VecMov { dst: Xmm(x), src: XRm::M(m) });
                v.push(Inst::VecStore { dst: m, src: Xmm(x) });
                v.push(Inst::AvxMov { dst: Xmm(x), src: XRm::M(m) });
                v.push(Inst::AvxStore { dst: m, src: Xmm(x) });
                v.push(Inst::Avx { op: AvxOp::AddPd, dst: Xmm(x), src1: Xmm(15 - x), src2: XRm::M(m) });
                v.push(Inst::Avx { op: AvxOp::PmullD, dst: Xmm(x), src1: Xmm(x), src2: XRm::M(m) });
            }
        }
        for x in [0u8, 7, 8, 15] {
            v.push(Inst::MovToXmm { size: Size::Q, dst: Xmm(x), src: r });
            v.push(Inst::MovToXmm { size: Size::D, dst: Xmm(x), src: r });
            v.push(Inst::MovFromXmm { size: Size::Q, dst: r, src: Xmm(x) });
            v.push(Inst::MovFromXmm { size: Size::D, dst: r, src: Xmm(x) });
            for double in [false, true] {
                v.push(Inst::CvtIntToFp { double, size: Size::D, dst: Xmm(x), src: Rm::R(r) });
                v.push(Inst::CvtIntToFp { double, size: Size::Q, dst: Xmm(x), src: Rm::R(r) });
                v.push(Inst::CvtFpToInt { double, size: Size::D, dst: r, src: XRm::X(Xmm(x)) });
                v.push(Inst::CvtFpToInt { double, size: Size::Q, dst: r, src: XRm::X(Xmm(x)) });
            }
        }
    }
    for a in 0..16u8 {
        for b in [0u8, 1, 8, 14, 15] {
            for double in [false, true] {
                v.push(Inst::SseMov { double, dst: Xmm(a), src: XRm::X(Xmm(b)) });
                v.push(Inst::Ucomis { double, a: Xmm(a), b: XRm::X(Xmm(b)) });
                for op in [SseOp::Add, SseOp::Sub, SseOp::Mul, SseOp::Div, SseOp::Sqrt] {
                    v.push(Inst::SseArith { op, double, dst: Xmm(a), src: XRm::X(Xmm(b)) });
                }
            }
            v.push(Inst::CvtFpToFp { to_double: true, dst: Xmm(a), src: XRm::X(Xmm(b)) });
            v.push(Inst::CvtFpToFp { to_double: false, dst: Xmm(a), src: XRm::X(Xmm(b)) });
            v.push(Inst::Xorps { dst: Xmm(a), src: Xmm(b) });
        }
        for m in [Mem::base(RBP, -16), Mem::base(R12, 0), Mem::base(R13, 8), Mem::Index { base: RAX, index: R9, scale: 8, disp: 0 }] {
            for double in [false, true] {
                v.push(Inst::SseMov { double, dst: Xmm(a), src: XRm::M(m) });
                v.push(Inst::SseStore { double, dst: m, src: Xmm(a) });
                v.push(Inst::SseArith { op: SseOp::Mul, double, dst: Xmm(a), src: XRm::M(m) });
                v.push(Inst::Ucomis { double, a: Xmm(a), b: XRm::M(m) });
            }
        }
    }
    // x87 (long double): every memory form with every addressing shape,
    // every register-stack form with every st(i).
    for m in mems() {
        for op in [X87MemOp::FldS, X87MemOp::FldD, X87MemOp::FldT, X87MemOp::FstpS, X87MemOp::FstpD, X87MemOp::FstpT, X87MemOp::FildW, X87MemOp::FildD, X87MemOp::FildQ, X87MemOp::FistpW, X87MemOp::FistpD, X87MemOp::FistpQ, X87MemOp::Fnstcw, X87MemOp::Fldcw, X87MemOp::FaddS, X87MemOp::FsubS] {
            v.push(Inst::X87M { op, mem: m });
        }
    }
    for i in 0..8u8 {
        for op in [X87Op::Faddp, X87Op::Fsubp, X87Op::Fsubrp, X87Op::Fmulp, X87Op::Fdivp, X87Op::Fdivrp, X87Op::Fucomi, X87Op::Fucomip, X87Op::Fcomip, X87Op::FstpSt, X87Op::FldSt, X87Op::Fxch] {
            v.push(Inst::X87 { op, i });
        }
    }
    v.push(Inst::X87 { op: X87Op::Fchs, i: 0 });
    v.push(Inst::SignExtendAx { size: Size::D });
    v.push(Inst::SignExtendAx { size: Size::Q });
    v.push(Inst::Leave);
    v.push(Inst::Ret);
    v.push(Inst::Vzeroupper);
    v.push(Inst::Ud2);
    // G10: the general-dynamic TLS sequence (relocations against sym0 and
    // sym1; their fields are zero in both).
    v.push(Inst::TlsGd { var: Sym(0), get_addr: Sym(1) });
    // Audit S2: a tail call, `jmp rel32` with the field zero (a relocation
    // against sym1, which GNU as cannot relax).
    v.push(Inst::TailSym(Sym(1)));
    v
}

fn tool(name: &str) -> bool {
    Command::new(name).arg("--version").output().is_ok_and(|o| o.status.success())
}

fn gnu_as(text: &str, dir: &std::path::Path, tag: &str) -> Result<Vec<u8>, String> {
    let s = dir.join(format!("{tag}.s"));
    let o = dir.join(format!("{tag}.o"));
    let bin = dir.join(format!("{tag}.bin"));
    std::fs::write(&s, format!(".intel_syntax noprefix\n.text\n{text}\n")).unwrap();
    let out = Command::new("as").arg("--64").arg("-o").arg(&o).arg(&s).output().unwrap();
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    let out = Command::new("objcopy").args(["-O", "binary", "-j", ".text"]).arg(&o).arg(&bin).output().unwrap();
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    Ok(std::fs::read(&bin).unwrap())
}

#[test]
fn matches_gnu_as() {
    if !tool("as") || !tool("objcopy") {
        eprintln!("skipping: GNU as/objcopy not available");
        return;
    }
    let dir = std::env::temp_dir().join(format!("frc-x64-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let insts = sample();
    let text: Vec<String> = insts.iter().map(ToString::to_string).collect();
    let mut code = Code::new();
    for i in &insts {
        code.emit(i);
    }
    let expected = gnu_as(&text.join("\n"), &dir, "all").unwrap();
    if expected != code.bytes {
        // Find the first instruction that differs.
        for (i, inst) in insts.iter().enumerate() {
            let mut c = Code::new();
            c.emit(inst);
            let e = gnu_as(&text[i], &dir, "one").unwrap();
            assert_eq!(c.bytes, e, "encoding mismatch for `{}` (as: {:02x?}, frc: {:02x?})", text[i], e, c.bytes);
        }
        panic!("streams differ but every instruction matches individually");
    }
    assert!(insts.len() > 3000, "sample too small: {}", insts.len());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn labels_and_jump_tables() {
    let mut c = Code::new();
    let top = c.new_label();
    let end = c.new_label();
    let table = c.new_label();
    c.emit(&Inst::Bind(top));
    c.emit(&Inst::Jcc(Cond::E, end));
    c.emit(&Inst::Lea { dst: RAX, mem: Mem::RipLabel(table) });
    c.emit(&Inst::Jmp(top));
    c.emit(&Inst::Bind(end));
    c.emit(&Inst::Ret);
    c.add_jump_table(table, vec![top, end]);
    c.finish().unwrap();
    // jcc rel32 at 0: 0f 84 <rel> -> target `end` at 18 (6 + 7 + 5), rel = 18 - 6
    assert_eq!(&c.bytes[0..2], &[0x0F, 0x84]);
    assert_eq!(i32::from_le_bytes(c.bytes[2..6].try_into().unwrap()), 12);
    // jmp back to 0 from 18: rel = 0 - 18
    assert_eq!(c.bytes[13], 0xE9);
    assert_eq!(i32::from_le_bytes(c.bytes[14..18].try_into().unwrap()), -18);
    let t = c.label_offset(table).unwrap();
    assert_eq!(t % 4, 0);
    assert_eq!(i32::from_le_bytes(c.bytes[t..t + 4].try_into().unwrap()), -(t as i32));
    assert_eq!(i32::from_le_bytes(c.bytes[t + 4..t + 8].try_into().unwrap()), 18 - t as i32);
    // lea rax, [rip+table]: disp relative to end of the instruction (6+7=13)
    assert_eq!(i32::from_le_bytes(c.bytes[9..13].try_into().unwrap()), t as i32 - 13);
}

#[test]
fn cond_inversion() {
    assert_eq!(Cond::E.invert(), Cond::Ne);
    assert_eq!(Cond::L.invert(), Cond::Ge);
    assert_eq!(Cond::A.invert(), Cond::Be);
    assert_eq!(Cond::P.invert(), Cond::Np);
}

#[test]
fn branch_relaxation_matches_gnu_as() {
    if !tool("as") || !tool("objcopy") {
        eprintln!("skipping: GNU as/objcopy not available");
        return;
    }
    let dir = std::env::temp_dir().join(format!("frc-x64-relax-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // `filler(n)` is n bytes of `mov eax, imm32` (5 bytes) and `nop`-free
    // padding: distances around the rel8 limits in both directions.
    for gap in [100usize, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 135, 200] {
        let mut code = Code::new();
        let (a, b, c) = (code.new_label(), code.new_label(), code.new_label());
        let mut insts = vec![Inst::Bind(a), Inst::Jcc(Cond::E, b), Inst::Jmp(c)];
        let mut text = vec!["L0:".to_string(), "je L1".to_string(), "jmp L2".to_string()];
        let fill = |insts: &mut Vec<Inst>, text: &mut Vec<String>, bytes: usize| {
            for _ in 0..bytes / 5 {
                insts.push(Inst::MovRI { size: Size::D, dst: RCX, imm: 0x1234_5678 });
                text.push("mov ecx, 0x12345678".into());
            }
            for _ in 0..bytes % 5 {
                insts.push(Inst::Push(RAX));
                text.push("push rax".into());
            }
        };
        fill(&mut insts, &mut text, gap);
        insts.push(Inst::Bind(b));
        text.push("L1:".into());
        insts.push(Inst::Jcc(Cond::Ne, a));
        text.push("jne L0".into());
        fill(&mut insts, &mut text, gap);
        insts.push(Inst::Jmp(a));
        text.push("jmp L0".into());
        insts.push(Inst::Bind(c));
        text.push("L2:".into());
        insts.push(Inst::Ret);
        text.push("ret".into());
        code.assemble(&insts, true);
        code.finish().unwrap();
        let expected = gnu_as(&text.join("\n"), &dir, &format!("relax{gap}")).unwrap();
        assert_eq!(code.bytes, expected, "gap {gap}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Branch alignment: in a loop, no `jcc`/`jmp` (with the compare or
/// arithmetic instruction before a `jcc`) crosses or ends at a 32-byte
/// boundary, whatever the code before it; outside loops nothing moves; and
/// the bytes are those GNU as makes of the same list with the NOPs inserted
/// and the branch sizes chosen (so the displacements are right).
#[test]
fn branch_alignment_keeps_loop_jumps_off_32_byte_boundaries() {
    if !tool("as") || !tool("objcopy") {
        eprintln!("skipping: GNU as/objcopy not available");
        return;
    }
    let dir = std::env::temp_dir().join(format!("frc-x64-balign-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut padded = 0;
    for before in 0..40usize {
        for body in [1usize, 7, 30, 140] {
            let mut code = Code::new();
            let (entry, head, exit, far) = (code.new_label(), code.new_label(), code.new_label(), code.new_label());
            let fill = |insts: &mut Vec<Inst>, bytes: usize| {
                for _ in 0..bytes / 5 {
                    insts.push(Inst::MovRI { size: Size::D, dst: RCX, imm: 0x1234_5678 });
                }
                for _ in 0..bytes % 5 {
                    insts.push(Inst::Push(RAX));
                }
            };
            let mut insts = vec![Inst::Bind(entry)];
            fill(&mut insts, before);
            insts.push(Inst::AluRI { op: AluOp::Cmp, size: Size::D, dst: RDX, imm: 3 });
            insts.push(Inst::Jcc(Cond::E, exit));
            insts.push(Inst::Bind(head));
            fill(&mut insts, body);
            insts.push(Inst::Test { size: Size::Q, a: RSI, b: RSI });
            insts.push(Inst::Jcc(Cond::Ne, far));
            fill(&mut insts, 3);
            insts.push(Inst::AluRR { op: AluOp::Sub, size: Size::Q, dst: RDI, src: RSI });
            insts.push(Inst::Jcc(Cond::Ne, head));
            insts.push(Inst::Jmp(exit));
            insts.push(Inst::Bind(far));
            insts.push(Inst::AluRI { op: AluOp::Add, size: Size::D, dst: RDX, imm: 1 });
            insts.push(Inst::Jmp(head));
            insts.push(Inst::Bind(exit));
            insts.push(Inst::Ret);
            // entry and exit are blocks outside the loop, head and far in it.
            let hot = [1u8, 2, 1, 2];
            code.assemble_aligned(&insts, true, Some(&hot));
            let (offs, pads) = (code.inst_offsets.clone(), code.inst_pads.clone());
            code.finish().unwrap();
            // The properties.
            let mut in_loop = false;
            let mut k = 0;
            while k < insts.len() {
                if let Inst::Bind(l) = insts[k] {
                    in_loop = hot[l.0 as usize] == 2;
                }
                if !in_loop {
                    assert_eq!(pads[k], 0, "padding outside the loop (before {before}, body {body})");
                }
                let fused = matches!(insts[k], Inst::AluRR { .. } | Inst::AluRI { .. } | Inst::Test { .. }) && matches!(insts.get(k + 1), Some(Inst::Jcc(..)));
                let len = if fused { 2 } else if matches!(insts[k], Inst::Jcc(..) | Inst::Jmp(_)) { 1 } else { 0 };
                if in_loop && len > 0 {
                    let start = offs[k] + pads[k];
                    let end = offs[k + len];
                    assert!(start / 32 == (end - 1) / 32 && end % 32 != 0, "unit at {start}..{end} (before {before}, body {body})");
                }
                k += len.max(1);
            }
            padded += pads.iter().filter(|&&p| p > 0).count();
            // The same code from GNU as.
            let mut text = Vec::new();
            for (k, i) in insts.iter().enumerate() {
                if pads[k] > 0 {
                    let mut b = Vec::new();
                    nops(&mut b, pads[k]);
                    text.push(format!(".byte {}", b.iter().map(|x| format!("{x:#04x}")).collect::<Vec<_>>().join(",")));
                }
                let size = offs[k + 1] - offs[k] - pads[k];
                let s = i.to_string();
                text.push(match i {
                    Inst::Jcc(..) | Inst::Jmp(_) => format!("{} {s}", if size == 2 { "{disp8}" } else { "{disp32}" }),
                    _ => s,
                });
            }
            let expected = gnu_as(&text.join("\n"), &dir, &format!("balign{before}_{body}")).unwrap();
            assert_eq!(code.bytes, expected, "before {before}, body {body}");
        }
    }
    assert!(padded > 20, "the layouts tried should need padding ({padded})");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every NOP sequence decodes as NOP instructions only, of the asked length.
#[test]
fn nop_sequences_are_nops() {
    if !tool("objdump") {
        eprintln!("skipping: objdump not available");
        return;
    }
    let dir = std::env::temp_dir().join(format!("frc-x64-nops-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for n in 1..=40usize {
        let mut b = Vec::new();
        nops(&mut b, n);
        assert_eq!(b.len(), n);
        let f = dir.join(format!("n{n}.bin"));
        std::fs::write(&f, &b).unwrap();
        let out = Command::new("objdump").args(["-D", "-b", "binary", "-m", "i386:x86-64", "-M", "intel"]).arg(&f).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        // (Long instructions continue their bytes on a line of their own,
        // with no mnemonic.)
        let insts: Vec<&str> = text.lines().filter(|l| l.contains(":\t") && l.split('\t').count() >= 3).collect();
        assert!(!insts.is_empty(), "{text}");
        for l in insts {
            let mnemonic = l.rsplit('\t').next().unwrap_or("");
            assert!(mnemonic.contains("nop") || mnemonic.trim() == "xchg   ax,ax", "{n} bytes: {l}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// G11: an inline `asm` blob's bytes are copied as they are, its
/// relocations keep their ELF type and move with it, and its `asm goto`
/// label references are resolved like branches (`label + addend -
/// position`), with short branches around it.
#[test]
fn blob_bytes_relocations_and_labels() {
    let mut c = Code::new();
    let l = c.new_label();
    // nop; jz <label>; call <sym>
    let blob = Blob { bytes: vec![0x90, 0x0F, 0x84, 0, 0, 0, 0, 0xE8, 0, 0, 0, 0], relocs: vec![(8, Sym(3), 4, -4)], labels: vec![(3, l, -4)], text: "nop\n\tjz L\n\tcall f".into(), align: 1 };
    let insts = vec![Inst::MovRI { size: Size::D, dst: RAX, imm: 1 }, Inst::Blob(Box::new(blob)), Inst::Ret, Inst::Bind(l), Inst::Ret];
    c.assemble(&insts, true);
    c.finish().unwrap();
    // mov eax, 1 (0..5), the blob (5..17), ret (17), the label at 18.
    assert_eq!(c.bytes.len(), 19);
    assert_eq!(&c.bytes[5..8], &[0x90, 0x0F, 0x84]);
    assert_eq!(i32::from_le_bytes(c.bytes[8..12].try_into().unwrap()), 18 - 12);
    assert_eq!(c.bytes[12], 0xE8);
    assert_eq!(c.relocs, vec![Reloc { offset: 13, sym: Sym(3), kind: RelocKind::Raw(4), addend: -4 }]);
    let text = format_inst(&insts[1], &|s| format!("sym{}", s.0), &|l| format!(".L{}", l.0));
    assert_eq!(text, "; inline asm (12 bytes): nop | jz L | call f");
}

/// Audit R4c: the registers an instruction may read and write.
#[test]
fn register_reads_and_writes() {
    let idx = Mem::Index { base: RAX, index: R11, scale: 8, disp: 0 };
    let load = |dst| Inst::MovRM { size: Size::Q, dst, src: Mem::base(RAX, 0) };
    assert!(Inst::MovRM { size: Size::Q, dst: RCX, src: idx }.may_read(R11));
    assert!(!load(R11).may_read(R11) && load(R11).may_write(R11) && !load(RCX).may_write(R11));
    assert!(Inst::MovMR { size: Size::Q, dst: Mem::base(RBP, -8), src: R11 }.may_read(R11));
    assert!(!Inst::MovMR { size: Size::Q, dst: Mem::base(RBP, -8), src: R11 }.may_write(R11));
    // Two-address forms read their destination; `imul` with an immediate,
    // `mov` and `lea` do not.
    assert!(Inst::AluRI { op: AluOp::Add, size: Size::Q, dst: R11, imm: 1 }.may_read(R11));
    assert!(Inst::Neg { size: Size::D, dst: R11 }.may_read(R11));
    assert!(Inst::Cmov { cc: Cond::E, size: Size::Q, dst: R11, src: Rm::R(RAX) }.may_read(R11));
    assert!(Inst::Setcc { cc: Cond::E, dst: R11 }.may_read(R11));
    assert!(!Inst::ImulI { size: Size::Q, dst: R11, src: Rm::R(RAX), imm: 3 }.may_read(R11));
    assert!(!Inst::MovRI { size: Size::Q, dst: R11, imm: 1 << 40 }.may_read(R11));
    assert!(!Inst::Lea { dst: R11, mem: Mem::base(RAX, 8) }.may_read(R11));
    assert!(Inst::Lea { dst: RAX, mem: Mem::base(R11, 8) }.may_read(R11));
    // Fixed registers: a shift by `cl`, a division, `cmpxchg`.
    assert!(Inst::Shift { op: ShiftOp::Shl, size: Size::Q, dst: RAX, amount: None }.may_read(RCX));
    assert!(!Inst::Shift { op: ShiftOp::Shl, size: Size::Q, dst: RAX, amount: Some(3) }.may_read(RCX));
    let div = Inst::Div { signed: true, size: Size::Q, src: Rm::R(RCX) };
    assert!(div.may_read(RDX) && div.may_write(RDX) && div.may_read(RCX) && !div.may_write(RCX));
    assert!(Inst::LockCmpxchg { size: Size::Q, mem: Mem::base(RDI, 0), reg: RSI }.may_read(RAX));
    // Calls, returns and inline `asm`: anything; branches: nothing.
    assert!(Inst::CallSym(Sym(0)).may_read(R11) && Inst::CallSym(Sym(0)).may_write(R11));
    assert!(Inst::Ret.may_read(R11));
    assert!(!Inst::Jmp(Label(0)).may_read(R11) && !Inst::Jmp(Label(0)).may_write(R11));
    assert!(Inst::JmpR(R11).may_read(R11) && !Inst::JmpR(R11).may_write(R11));
    // SSE forms read general-purpose registers only through an address.
    assert!(Inst::SseMov { double: true, dst: Xmm(0), src: XRm::M(Mem::base(R11, 0)) }.may_read(R11));
    assert!(!Inst::SseMov { double: true, dst: Xmm(0), src: XRm::X(Xmm(1)) }.may_read(R11));
    assert!(Inst::MovToXmm { size: Size::Q, dst: Xmm(0), src: R11 }.may_read(R11));
    assert!(Inst::MovFromXmm { size: Size::Q, dst: R11, src: Xmm(0) }.may_write(R11));
}

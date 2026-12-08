//! x86-64 instruction model, binary encoder and Intel-syntax printer.
//!
//! The encoder picks the same encodings GNU `as` picks for the same Intel
//! syntax (verified by the `matches_gnu_as` test), which keeps the printed
//! listing and the bytes in lock-step.

use std::fmt::{self, Write as _};

/// A general-purpose register, numbered as in the ModRM encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Gpr(pub u8);

/// An SSE register.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Xmm(pub u8);

pub const RAX: Gpr = Gpr(0);
pub const RCX: Gpr = Gpr(1);
pub const RDX: Gpr = Gpr(2);
pub const RBX: Gpr = Gpr(3);
pub const RSP: Gpr = Gpr(4);
pub const RBP: Gpr = Gpr(5);
pub const RSI: Gpr = Gpr(6);
pub const RDI: Gpr = Gpr(7);
pub const R8: Gpr = Gpr(8);
pub const R9: Gpr = Gpr(9);
pub const R10: Gpr = Gpr(10);
pub const R11: Gpr = Gpr(11);
pub const R12: Gpr = Gpr(12);
pub const R13: Gpr = Gpr(13);
pub const R14: Gpr = Gpr(14);
pub const R15: Gpr = Gpr(15);

/// Operand size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Size {
    B,
    W,
    D,
    Q,
}

impl Size {
    pub fn bytes(self) -> u32 {
        match self {
            Size::B => 1,
            Size::W => 2,
            Size::D => 4,
            Size::Q => 8,
        }
    }

    fn ptr_word(self) -> &'static str {
        match self {
            Size::B => "BYTE PTR ",
            Size::W => "WORD PTR ",
            Size::D => "DWORD PTR ",
            Size::Q => "QWORD PTR ",
        }
    }
}

impl Gpr {
    pub fn name(self, size: Size) -> &'static str {
        const Q: [&str; 16] = ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
        const D: [&str; 16] = ["eax", "ecx", "edx", "ebx", "esp", "ebp", "esi", "edi", "r8d", "r9d", "r10d", "r11d", "r12d", "r13d", "r14d", "r15d"];
        const W: [&str; 16] = ["ax", "cx", "dx", "bx", "sp", "bp", "si", "di", "r8w", "r9w", "r10w", "r11w", "r12w", "r13w", "r14w", "r15w"];
        const B: [&str; 16] = ["al", "cl", "dl", "bl", "spl", "bpl", "sil", "dil", "r8b", "r9b", "r10b", "r11b", "r12b", "r13b", "r14b", "r15b"];
        let i = self.0 as usize;
        match size {
            Size::Q => Q[i],
            Size::D => D[i],
            Size::W => W[i],
            Size::B => B[i],
        }
    }
}

/// A symbol index (resolved by the object writer).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sym(pub u32);

/// A code label within one function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Label(pub u32);

/// Memory operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mem {
    Base { base: Gpr, disp: i32 },
    Index { base: Gpr, index: Gpr, scale: u8, disp: i32 },
    /// `[rip + sym + addend]` (PC-relative relocation).
    Rip { sym: Sym, addend: i32 },
    /// `[rip + sym@GOTPCREL]`: address of the GOT entry of `sym`.
    Got { sym: Sym },
    /// `[rip + label]` within the current function.
    RipLabel(Label),
}

impl Mem {
    pub fn base(base: Gpr, disp: i32) -> Mem {
        Mem::Base { base, disp }
    }

    /// Does the address read general-purpose register `g`?
    pub fn reads(&self, g: Gpr) -> bool {
        match *self {
            Mem::Base { base, .. } => base == g,
            Mem::Index { base, index, .. } => base == g || index == g,
            Mem::Rip { .. } | Mem::Got { .. } | Mem::RipLabel(_) => false,
        }
    }
}

/// Register-or-memory operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rm {
    R(Gpr),
    M(Mem),
}

impl Rm {
    /// Does the operand read general-purpose register `g`?
    pub fn reads(&self, g: Gpr) -> bool {
        match self {
            Rm::R(r) => *r == g,
            Rm::M(m) => m.reads(g),
        }
    }
}

/// XMM-or-memory operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XRm {
    X(Xmm),
    M(Mem),
}

impl XRm {
    /// Does the operand (its address) read general-purpose register `g`?
    pub fn reads(&self, g: Gpr) -> bool {
        match self {
            XRm::X(_) => false,
            XRm::M(m) => m.reads(g),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AluOp {
    Add = 0,
    Or = 1,
    /// Add and subtract with the carry flag (`dst + src + CF`, `dst - src -
    /// CF`): they read CF (audit R3b).
    Adc = 2,
    Sbb = 3,
    And = 4,
    Sub = 5,
    Xor = 6,
    Cmp = 7,
}

impl AluOp {
    fn name(self) -> &'static str {
        match self {
            AluOp::Add => "add",
            AluOp::Or => "or",
            AluOp::Adc => "adc",
            AluOp::Sbb => "sbb",
            AluOp::And => "and",
            AluOp::Sub => "sub",
            AluOp::Xor => "xor",
            AluOp::Cmp => "cmp",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShiftOp {
    /// Rotates set only CF and OF (and leave the flags alone for a zero
    /// count by `cl`).
    Rol = 0,
    Ror = 1,
    Shl = 4,
    Shr = 5,
    Sar = 7,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseOp {
    Add = 0x58,
    Mul = 0x59,
    Sub = 0x5C,
    Div = 0x5E,
    /// `dst = sqrt(src)` (the old value of `dst` is not read).
    Sqrt = 0x51,
}

/// Lane-wise operations on 128-bit vectors (SSE2; register operands only
/// in the emitter: a memory operand of these must be 16-byte aligned).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VecOp {
    AddPs,
    AddPd,
    SubPs,
    SubPd,
    MulPs,
    MulPd,
    DivPs,
    DivPd,
    PaddD,
    PaddQ,
    PsubD,
    PsubQ,
    Pand,
    Por,
    Pxor,
    PaddB,
    PaddW,
    PsubB,
    PsubW,
    /// Unsigned saturating subtraction.
    PsubusB,
    PsubusW,
    PmullW,
    /// `dst = !dst & src`.
    Pandn,
    PunpcklBw,
    PunpcklWd,
    PunpcklDq,
    PunpckhBw,
    PunpckhWd,
    PunpckhDq,
    PcmpeqB,
    PcmpeqW,
    PcmpeqD,
    PcmpgtB,
    PcmpgtW,
    PcmpgtD,
    Packsswb,
    Packssdw,
    /// Conversions (`dst = convert(src)`).
    Cvtdq2ps,
    Cvtdq2pd,
    Cvtps2pd,
    Cvtpd2ps,
    /// The high quadword of `src` into the low quadword of `dst`.
    Movhlps,
}

impl VecOp {
    /// Mandatory prefix, opcode byte after `0F`, mnemonic.
    fn enc(self) -> (Option<u8>, u8, &'static str) {
        match self {
            VecOp::AddPs => (None, 0x58, "addps"),
            VecOp::AddPd => (Some(0x66), 0x58, "addpd"),
            VecOp::SubPs => (None, 0x5C, "subps"),
            VecOp::SubPd => (Some(0x66), 0x5C, "subpd"),
            VecOp::MulPs => (None, 0x59, "mulps"),
            VecOp::MulPd => (Some(0x66), 0x59, "mulpd"),
            VecOp::DivPs => (None, 0x5E, "divps"),
            VecOp::DivPd => (Some(0x66), 0x5E, "divpd"),
            VecOp::PaddD => (Some(0x66), 0xFE, "paddd"),
            VecOp::PaddQ => (Some(0x66), 0xD4, "paddq"),
            VecOp::PsubD => (Some(0x66), 0xFA, "psubd"),
            VecOp::PsubQ => (Some(0x66), 0xFB, "psubq"),
            VecOp::Pand => (Some(0x66), 0xDB, "pand"),
            VecOp::Por => (Some(0x66), 0xEB, "por"),
            VecOp::Pxor => (Some(0x66), 0xEF, "pxor"),
            VecOp::PaddB => (Some(0x66), 0xFC, "paddb"),
            VecOp::PaddW => (Some(0x66), 0xFD, "paddw"),
            VecOp::PsubB => (Some(0x66), 0xF8, "psubb"),
            VecOp::PsubW => (Some(0x66), 0xF9, "psubw"),
            VecOp::PsubusB => (Some(0x66), 0xD8, "psubusb"),
            VecOp::PsubusW => (Some(0x66), 0xD9, "psubusw"),
            VecOp::PmullW => (Some(0x66), 0xD5, "pmullw"),
            VecOp::Pandn => (Some(0x66), 0xDF, "pandn"),
            VecOp::PunpcklBw => (Some(0x66), 0x60, "punpcklbw"),
            VecOp::PunpcklWd => (Some(0x66), 0x61, "punpcklwd"),
            VecOp::PunpcklDq => (Some(0x66), 0x62, "punpckldq"),
            VecOp::PunpckhBw => (Some(0x66), 0x68, "punpckhbw"),
            VecOp::PunpckhWd => (Some(0x66), 0x69, "punpckhwd"),
            VecOp::PunpckhDq => (Some(0x66), 0x6A, "punpckhdq"),
            VecOp::PcmpeqB => (Some(0x66), 0x74, "pcmpeqb"),
            VecOp::PcmpeqW => (Some(0x66), 0x75, "pcmpeqw"),
            VecOp::PcmpeqD => (Some(0x66), 0x76, "pcmpeqd"),
            VecOp::PcmpgtB => (Some(0x66), 0x64, "pcmpgtb"),
            VecOp::PcmpgtW => (Some(0x66), 0x65, "pcmpgtw"),
            VecOp::PcmpgtD => (Some(0x66), 0x66, "pcmpgtd"),
            VecOp::Packsswb => (Some(0x66), 0x63, "packsswb"),
            VecOp::Packssdw => (Some(0x66), 0x6B, "packssdw"),
            VecOp::Cvtdq2ps => (None, 0x5B, "cvtdq2ps"),
            VecOp::Cvtdq2pd => (Some(0xF3), 0xE6, "cvtdq2pd"),
            VecOp::Cvtps2pd => (None, 0x5A, "cvtps2pd"),
            VecOp::Cvtpd2ps => (Some(0x66), 0x5A, "cvtpd2ps"),
            VecOp::Movhlps => (None, 0x12, "movhlps"),
        }
    }
}

/// Shifts of every lane by an immediate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VecShiftOp {
    Pslld,
    Psrld,
    Psrad,
    Psllq,
    Psrlq,
    Psllw,
    Psrlw,
    Psraw,
}

impl VecShiftOp {
    /// Opcode byte after `66 0F`, `/digit`, mnemonic.
    fn enc(self) -> (u8, u8, &'static str) {
        match self {
            VecShiftOp::Pslld => (0x72, 6, "pslld"),
            VecShiftOp::Psrld => (0x72, 2, "psrld"),
            VecShiftOp::Psrad => (0x72, 4, "psrad"),
            VecShiftOp::Psllq => (0x73, 6, "psllq"),
            VecShiftOp::Psrlq => (0x73, 2, "psrlq"),
            VecShiftOp::Psllw => (0x71, 6, "psllw"),
            VecShiftOp::Psrlw => (0x71, 2, "psrlw"),
            VecShiftOp::Psraw => (0x71, 4, "psraw"),
        }
    }
}

/// AVX/AVX2 instructions in VEX encoding, `dst = src1 op src2` (three
/// operands; `src1` goes in VEX.vvvv, unused when the operation has two).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvxOp {
    AddPs,
    AddPd,
    SubPs,
    SubPd,
    MulPs,
    MulPd,
    DivPs,
    DivPd,
    PaddB,
    PaddW,
    PaddD,
    PaddQ,
    PsubB,
    PsubW,
    PsubD,
    PsubQ,
    PsubusB,
    PsubusW,
    Pand,
    Por,
    Pxor,
    Pandn,
    PmullW,
    PmullD,
    PcmpeqB,
    PcmpeqW,
    PcmpeqD,
    PcmpeqQ,
    PcmpgtB,
    PcmpgtW,
    PcmpgtD,
    PcmpgtQ,
    Packsswb,
    Packssdw,
    /// Two-operand forms (`src1` unused): conversions, extensions,
    /// broadcasts.
    Cvtdq2ps,
    /// ymm <- xmm.
    Cvtdq2pd,
    /// ymm <- xmm.
    Cvtps2pd,
    /// xmm <- ymm.
    Cvtpd2ps,
    /// ymm <- xmm (sign/zero extension of the low lanes).
    PmovsxBw,
    PmovsxWd,
    PmovsxDq,
    PmovzxBw,
    PmovzxWd,
    PmovzxDq,
    /// ymm <- xmm (lane 0 into every lane).
    PbroadcastB,
    PbroadcastW,
    PbroadcastD,
    PbroadcastQ,
    BroadcastSs,
    BroadcastSd,
}

impl AvxOp {
    /// (map: 1 = 0F, 2 = 0F38; pp: 0 none, 1 66, 2 F3, 3 F2; opcode;
    /// two-operand form; mnemonic; operand widths in bits (dst, src)).
    fn enc(self) -> (u8, u8, u8, bool, &'static str, (u16, u16)) {
        use AvxOp::*;
        let y = (256, 256);
        match self {
            AddPs => (1, 0, 0x58, false, "vaddps", y),
            AddPd => (1, 1, 0x58, false, "vaddpd", y),
            SubPs => (1, 0, 0x5C, false, "vsubps", y),
            SubPd => (1, 1, 0x5C, false, "vsubpd", y),
            MulPs => (1, 0, 0x59, false, "vmulps", y),
            MulPd => (1, 1, 0x59, false, "vmulpd", y),
            DivPs => (1, 0, 0x5E, false, "vdivps", y),
            DivPd => (1, 1, 0x5E, false, "vdivpd", y),
            PaddB => (1, 1, 0xFC, false, "vpaddb", y),
            PaddW => (1, 1, 0xFD, false, "vpaddw", y),
            PaddD => (1, 1, 0xFE, false, "vpaddd", y),
            PaddQ => (1, 1, 0xD4, false, "vpaddq", y),
            PsubB => (1, 1, 0xF8, false, "vpsubb", y),
            PsubW => (1, 1, 0xF9, false, "vpsubw", y),
            PsubD => (1, 1, 0xFA, false, "vpsubd", y),
            PsubQ => (1, 1, 0xFB, false, "vpsubq", y),
            PsubusB => (1, 1, 0xD8, false, "vpsubusb", y),
            PsubusW => (1, 1, 0xD9, false, "vpsubusw", y),
            Pand => (1, 1, 0xDB, false, "vpand", y),
            Por => (1, 1, 0xEB, false, "vpor", y),
            Pxor => (1, 1, 0xEF, false, "vpxor", y),
            Pandn => (1, 1, 0xDF, false, "vpandn", y),
            PmullW => (1, 1, 0xD5, false, "vpmullw", y),
            PmullD => (2, 1, 0x40, false, "vpmulld", y),
            PcmpeqB => (1, 1, 0x74, false, "vpcmpeqb", y),
            PcmpeqW => (1, 1, 0x75, false, "vpcmpeqw", y),
            PcmpeqD => (1, 1, 0x76, false, "vpcmpeqd", y),
            PcmpeqQ => (2, 1, 0x29, false, "vpcmpeqq", y),
            PcmpgtB => (1, 1, 0x64, false, "vpcmpgtb", y),
            PcmpgtW => (1, 1, 0x65, false, "vpcmpgtw", y),
            PcmpgtD => (1, 1, 0x66, false, "vpcmpgtd", y),
            PcmpgtQ => (2, 1, 0x37, false, "vpcmpgtq", y),
            Packsswb => (1, 1, 0x63, false, "vpacksswb", y),
            Packssdw => (1, 1, 0x6B, false, "vpackssdw", y),
            Cvtdq2ps => (1, 0, 0x5B, true, "vcvtdq2ps", y),
            Cvtdq2pd => (1, 2, 0xE6, true, "vcvtdq2pd", (256, 128)),
            Cvtps2pd => (1, 0, 0x5A, true, "vcvtps2pd", (256, 128)),
            Cvtpd2ps => (1, 1, 0x5A, true, "vcvtpd2ps", (128, 256)),
            PmovsxBw => (2, 1, 0x20, true, "vpmovsxbw", (256, 128)),
            PmovsxWd => (2, 1, 0x23, true, "vpmovsxwd", (256, 128)),
            PmovsxDq => (2, 1, 0x25, true, "vpmovsxdq", (256, 128)),
            PmovzxBw => (2, 1, 0x30, true, "vpmovzxbw", (256, 128)),
            PmovzxWd => (2, 1, 0x33, true, "vpmovzxwd", (256, 128)),
            PmovzxDq => (2, 1, 0x35, true, "vpmovzxdq", (256, 128)),
            PbroadcastB => (2, 1, 0x78, true, "vpbroadcastb", (256, 128)),
            PbroadcastW => (2, 1, 0x79, true, "vpbroadcastw", (256, 128)),
            PbroadcastD => (2, 1, 0x58, true, "vpbroadcastd", (256, 128)),
            PbroadcastQ => (2, 1, 0x59, true, "vpbroadcastq", (256, 128)),
            BroadcastSs => (2, 1, 0x18, true, "vbroadcastss", (256, 128)),
            BroadcastSd => (2, 1, 0x19, true, "vbroadcastsd", (256, 128)),
        }
    }
}

/// AVX2 shifts of every lane of a ymm register by an immediate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvxShiftOp {
    Psllw,
    Psrlw,
    Psraw,
    Pslld,
    Psrld,
    Psrad,
    Psllq,
    Psrlq,
}

impl AvxShiftOp {
    /// Opcode after `0F` (66 prefix), `/digit`, mnemonic.
    fn enc(self) -> (u8, u8, &'static str) {
        match self {
            AvxShiftOp::Psllw => (0x71, 6, "vpsllw"),
            AvxShiftOp::Psrlw => (0x71, 2, "vpsrlw"),
            AvxShiftOp::Psraw => (0x71, 4, "vpsraw"),
            AvxShiftOp::Pslld => (0x72, 6, "vpslld"),
            AvxShiftOp::Psrld => (0x72, 2, "vpsrld"),
            AvxShiftOp::Psrad => (0x72, 4, "vpsrad"),
            AvxShiftOp::Psllq => (0x73, 6, "vpsllq"),
            AvxShiftOp::Psrlq => (0x73, 2, "vpsrlq"),
        }
    }
}

/// x87 instructions with a memory operand (`long double` values live in
/// memory between instructions; see `emit/x87.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X87MemOp {
    /// `fld` of an f32 / f64 / 80-bit value (pushes `st0`).
    FldS,
    FldD,
    FldT,
    /// `fstp` to an f32 / f64 / 80-bit location (pops `st0`).
    FstpS,
    FstpD,
    FstpT,
    /// `fild` of a 16 / 32 / 64-bit integer.
    FildW,
    FildD,
    FildQ,
    /// `fistp` to a 16 / 32 / 64-bit integer (rounded by the control word).
    FistpW,
    FistpD,
    FistpQ,
    /// `fnstcw` / `fldcw`: store / load the control word.
    Fnstcw,
    Fldcw,
    /// `fadd` / `fsub` of an f32 to `st0`.
    FaddS,
    FsubS,
}

impl X87MemOp {
    /// Opcode, `/digit`, mnemonic, operand size word.
    fn enc(self) -> (u8, u8, &'static str, &'static str) {
        use X87MemOp::*;
        match self {
            FldS => (0xD9, 0, "fld", "DWORD PTR "),
            FldD => (0xDD, 0, "fld", "QWORD PTR "),
            FldT => (0xDB, 5, "fld", "TBYTE PTR "),
            FstpS => (0xD9, 3, "fstp", "DWORD PTR "),
            FstpD => (0xDD, 3, "fstp", "QWORD PTR "),
            FstpT => (0xDB, 7, "fstp", "TBYTE PTR "),
            FildW => (0xDF, 0, "fild", "WORD PTR "),
            FildD => (0xDB, 0, "fild", "DWORD PTR "),
            FildQ => (0xDF, 5, "fild", "QWORD PTR "),
            FistpW => (0xDF, 3, "fistp", "WORD PTR "),
            FistpD => (0xDB, 3, "fistp", "DWORD PTR "),
            FistpQ => (0xDF, 7, "fistp", "QWORD PTR "),
            Fnstcw => (0xD9, 7, "fnstcw", "WORD PTR "),
            Fldcw => (0xD9, 5, "fldcw", "WORD PTR "),
            FaddS => (0xD8, 0, "fadd", "DWORD PTR "),
            FsubS => (0xD8, 4, "fsub", "DWORD PTR "),
        }
    }
}

/// x87 instructions on the register stack. `i` in [`Inst::X87`] is the
/// `st(i)` operand of the forms that have one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X87Op {
    /// `st(i) = st(i) op st0`, then pop (Intel operand order:
    /// `fsubp st(1), st` computes `st1 - st0`).
    Faddp,
    Fsubp,
    Fsubrp,
    Fmulp,
    Fdivp,
    Fdivrp,
    /// Compare `st0` with `st(i)` into ZF, PF, CF (as `ucomisd`):
    /// `fucomi`, `fucomip` (then pop), `fcomip` (then pop; signals
    /// invalid for quiet NaNs too, as C's relational operators).
    Fucomi,
    Fucomip,
    Fcomip,
    /// `fstp st(i)`: copy `st0` to `st(i)` and pop (`fstp st(0)` drops it).
    FstpSt,
    /// `fld st(i)`: push a copy of `st(i)`.
    FldSt,
    Fxch,
    /// `fchs`: flip the sign of `st0` (no operand).
    Fchs,
}

impl X87Op {
    /// The two opcode bytes (the second plus `i` for the `st(i)` forms),
    /// mnemonic, whether `st(i)` is an operand.
    fn enc(self) -> (u8, u8, &'static str, bool) {
        use X87Op::*;
        match self {
            Faddp => (0xDE, 0xC0, "faddp", true),
            Fsubp => (0xDE, 0xE8, "fsubp", true),
            Fsubrp => (0xDE, 0xE0, "fsubrp", true),
            Fmulp => (0xDE, 0xC8, "fmulp", true),
            Fdivp => (0xDE, 0xF8, "fdivp", true),
            Fdivrp => (0xDE, 0xF0, "fdivrp", true),
            Fucomi => (0xDB, 0xE8, "fucomi", true),
            Fucomip => (0xDF, 0xE8, "fucomip", true),
            Fcomip => (0xDF, 0xF0, "fcomip", true),
            FstpSt => (0xDD, 0xD8, "fstp", true),
            FldSt => (0xD9, 0xC0, "fld", true),
            Fxch => (0xD9, 0xC8, "fxch", true),
            Fchs => (0xD9, 0xE0, "fchs", false),
        }
    }
}

/// Condition codes (the low nibble of Jcc/SETcc/CMOVcc).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cond {
    O = 0,
    No = 1,
    B = 2,
    Ae = 3,
    E = 4,
    Ne = 5,
    Be = 6,
    A = 7,
    S = 8,
    Ns = 9,
    P = 10,
    Np = 11,
    L = 12,
    Ge = 13,
    Le = 14,
    G = 15,
}

impl Cond {
    pub fn invert(self) -> Cond {
        // Conditions come in pairs differing in the low bit.
        let v = (self as u8) ^ 1;
        Cond::from_u8(v)
    }

    fn from_u8(v: u8) -> Cond {
        use Cond::*;
        [O, No, B, Ae, E, Ne, Be, A, S, Ns, P, Np, L, Ge, Le, G][v as usize & 15]
    }

    fn suffix(self) -> &'static str {
        ["o", "no", "b", "ae", "e", "ne", "be", "a", "s", "ns", "p", "np", "l", "ge", "le", "g"][self as usize]
    }
}

/// One machine instruction (or assembler directive-like pseudo).
#[derive(Debug, Clone, PartialEq)]
pub enum Inst {
    /// `mov dst, src` between registers (`89 /r`).
    MovRR { size: Size, dst: Gpr, src: Gpr },
    /// Load (`8B /r`).
    MovRM { size: Size, dst: Gpr, src: Mem },
    /// Store (`89 /r`).
    MovMR { size: Size, dst: Mem, src: Gpr },
    /// `mov r, imm` (D: `B8+r id`; Q: `C7 /0 id` or `movabs`).
    MovRI { size: Size, dst: Gpr, imm: i64 },
    /// `mov m, imm` (sign-extended imm32 for Q).
    MovMI { size: Size, dst: Mem, imm: i32 },
    /// `movzx r32, r/m8|16`.
    Movzx { from: Size, dst: Gpr, src: Rm },
    /// `movsx r32|64, r/m8|16`, `movsxd r64, r/m32`.
    Movsx { from: Size, to: Size, dst: Gpr, src: Rm },
    Lea { dst: Gpr, mem: Mem },
    AluRR { op: AluOp, size: Size, dst: Gpr, src: Gpr },
    AluRM { op: AluOp, size: Size, dst: Gpr, src: Mem },
    AluRI { op: AluOp, size: Size, dst: Gpr, imm: i32 },
    AluMI { op: AluOp, size: Size, dst: Mem, imm: i32 },
    /// `op r/m, r` with a memory destination; the emitter uses it only
    /// for `cmp [m], r` (audit R5), which writes nothing but the flags.
    AluMR { op: AluOp, size: Size, dst: Mem, src: Gpr },
    Test { size: Size, a: Gpr, b: Gpr },
    Imul { size: Size, dst: Gpr, src: Rm },
    ImulI { size: Size, dst: Gpr, src: Rm, imm: i32 },
    Neg { size: Size, dst: Gpr },
    Not { size: Size, dst: Gpr },
    /// `div`/`idiv r/m` (operands in rdx:rax).
    Div { signed: bool, size: Size, src: Rm },
    /// One-operand `mul`/`imul r/m`: rdx:rax = rax · src (audit R3a).
    MulWide { signed: bool, size: Size, src: Rm },
    /// `cdq` (D) / `cqo` (Q).
    SignExtendAx { size: Size },
    /// Shift by immediate (`None` = by `cl`).
    Shift { op: ShiftOp, size: Size, dst: Gpr, amount: Option<u8> },
    Btc { size: Size, dst: Gpr, bit: u8 },
    /// `bswap r32/r64` (`0F C8+r`; `D` or `Q` only); the flags stay.
    Bswap { size: Size, dst: Gpr },
    Setcc { cc: Cond, dst: Gpr },
    Cmov { cc: Cond, size: Size, dst: Gpr, src: Rm },
    Push(Gpr),
    Pop(Gpr),
    /// `leave` (`C9`): `mov rsp, rbp; pop rbp`, the end of an epilogue
    /// that restores no other register (audit S1a).
    Leave,
    Ret,
    Ud2,
    /// `xchg m, r` (implicitly locked: an atomic exchange; G9).
    Xchg { size: Size, mem: Mem, reg: Gpr },
    /// `lock xadd m, r`: `r` gets the old value.
    LockXadd { size: Size, mem: Mem, reg: Gpr },
    /// `lock cmpxchg m, r`: compares `rax` (sized) with `m`; equal: `m = r`,
    /// ZF set; else `rax = m`.
    LockCmpxchg { size: Size, mem: Mem, reg: Gpr },
    Mfence,
    Jmp(Label),
    Jcc(Cond, Label),
    JmpR(Gpr),
    CallSym(Sym),
    CallR(Gpr),
    /// A tail call (audit S2): `jmp sym` (`E9`, `R_X86_64_PLT32` as for a
    /// call) or `jmp r` after the epilogue. It ends the function as `ret`
    /// does; the callee returns to this function's caller.
    TailSym(Sym),
    TailR(Gpr),
    /// `movss`/`movsd` load or register move.
    SseMov { double: bool, dst: Xmm, src: XRm },
    /// `movss`/`movsd` store.
    SseStore { double: bool, dst: Mem, src: Xmm },
    SseArith { op: SseOp, double: bool, dst: Xmm, src: XRm },
    Ucomis { double: bool, a: Xmm, b: XRm },
    /// `cvtsi2ss`/`cvtsi2sd` from a 32- or 64-bit integer.
    CvtIntToFp { double: bool, size: Size, dst: Xmm, src: Rm },
    /// `cvttss2si`/`cvttsd2si` (truncating) to a 32- or 64-bit integer.
    CvtFpToInt { double: bool, size: Size, dst: Gpr, src: XRm },
    /// `cvtss2sd` (`to_double`) / `cvtsd2ss`.
    CvtFpToFp { to_double: bool, dst: Xmm, src: XRm },
    /// `movd`/`movq xmm, r32|64`.
    MovToXmm { size: Size, dst: Xmm, src: Gpr },
    /// `movd`/`movq r32|64, xmm`.
    MovFromXmm { size: Size, dst: Gpr, src: Xmm },
    Xorps { dst: Xmm, src: Xmm },
    /// `movups xmm, xmm/m128`: a whole register, or 16 bytes from memory
    /// (no alignment needed).
    VecMov { dst: Xmm, src: XRm },
    /// `movups m128, xmm`.
    VecStore { dst: Mem, src: Xmm },
    /// Lane-wise vector arithmetic.
    VecArith { op: VecOp, dst: Xmm, src: XRm },
    /// Lane-wise shift by an immediate.
    VecShift { op: VecShiftOp, dst: Xmm, imm: u8 },
    /// `pshufd xmm, xmm/m128, imm8`.
    Pshufd { dst: Xmm, src: XRm, imm: u8 },
    /// `shufps xmm, xmm/m128, imm8`.
    Shufps { dst: Xmm, src: XRm, imm: u8 },
    /// `movlhps xmm, xmm`: the low quadword of `src` into the high
    /// quadword of `dst`.
    Movlhps { dst: Xmm, src: Xmm },
    /// `cmpps`/`cmppd xmm, xmm/m128, pred`: lane-wise compare to a mask
    /// (pred 0 eq, 1 lt, 2 le, 4 neq (unordered or not equal)).
    VecCmp { double: bool, dst: Xmm, src: XRm, pred: u8 },
    /// AVX/AVX2 on ymm registers: `dst = src1 op src2`.
    Avx { op: AvxOp, dst: Xmm, src1: Xmm, src2: XRm },
    /// `vcmpps`/`vcmppd ymm, ymm, ymm/m256, pred`.
    AvxCmp { double: bool, dst: Xmm, src1: Xmm, src2: XRm, pred: u8 },
    /// `vpsllw ... ymm, ymm, imm8`: `dst = src shifted`.
    AvxShift { op: AvxShiftOp, dst: Xmm, src: Xmm, imm: u8 },
    /// `vmovups ymm, ymm/m256`.
    AvxMov { dst: Xmm, src: XRm },
    /// `vmovups m256, ymm`.
    AvxStore { dst: Mem, src: Xmm },
    /// `vshufps ymm, ymm, ymm, imm8` (within each 128-bit half).
    AvxShufps { dst: Xmm, src1: Xmm, src2: Xmm, imm: u8 },
    /// `vpermq ymm, ymm, imm8` (quadwords across the halves).
    AvxPermq { dst: Xmm, src: Xmm, imm: u8 },
    /// `vextracti128 xmm, ymm, 1`: the high half of `src` into `dst`.
    AvxExtractHigh { dst: Xmm, src: Xmm },
    /// `vinserti128 ymm, ymm, xmm, 1`: `dst` = `src1` with `src2` as the
    /// high half.
    AvxInsertHigh { dst: Xmm, src1: Xmm, src2: Xmm },
    /// `vzeroupper` (before calls and returns of functions using ymm).
    Vzeroupper,
    /// x87 instruction with a memory operand.
    X87M { op: X87MemOp, mem: Mem },
    /// x87 instruction on the register stack (`st(i)` where it has one).
    X87 { op: X87Op, i: u8 },
    /// The address of the current thread's instance of the thread-local
    /// `var` in rax (G10), by the x86-64 ELF general-dynamic TLS model:
    /// `data16 lea rdi, [rip + var@tlsgd]; data16 data16 rex.W call
    /// get_addr@PLT` (`get_addr` is `__tls_get_addr`). These exact 16
    /// bytes are what linkers rewrite (relax) into the initial-exec or
    /// local-exec sequence in an executable; in a shared object the call
    /// stays. A call: it clobbers every caller-saved register.
    TlsGd { var: Sym, get_addr: Sym },
    /// Machine code of an inline `asm` statement (G11), assembled by GNU
    /// as: the bytes as they are, with the assembler's relocations and the
    /// `asm goto` label references.
    Blob(Box<Blob>),
    /// Bind a label here (emits no bytes).
    Bind(Label),
}

impl Inst {
    /// May this instruction change general-purpose register `g`? Exact for
    /// every form whose register writes are fixed; `true` for calls (they
    /// change the caller-saved registers), tail calls and inline `asm`.
    /// Every form is listed, so a new one has to be decided here (audit
    /// R4c: the emitter's check of the values it lets live in `r11`).
    pub fn may_write(&self, g: Gpr) -> bool {
        match self {
            Inst::MovRR { dst, .. }
            | Inst::MovRM { dst, .. }
            | Inst::MovRI { dst, .. }
            | Inst::Movzx { dst, .. }
            | Inst::Movsx { dst, .. }
            | Inst::Lea { dst, .. }
            | Inst::AluRR { dst, .. }
            | Inst::AluRM { dst, .. }
            | Inst::AluRI { dst, .. }
            | Inst::Imul { dst, .. }
            | Inst::ImulI { dst, .. }
            | Inst::Neg { dst, .. }
            | Inst::Not { dst, .. }
            | Inst::Shift { dst, .. }
            | Inst::Btc { dst, .. }
            | Inst::Bswap { dst, .. }
            | Inst::Setcc { dst, .. }
            | Inst::Cmov { dst, .. }
            | Inst::CvtFpToInt { dst, .. }
            | Inst::MovFromXmm { dst, .. } => *dst == g,
            Inst::Xchg { reg, .. } | Inst::LockXadd { reg, .. } => *reg == g,
            Inst::LockCmpxchg { .. } => g == RAX,
            Inst::Div { .. } | Inst::MulWide { .. } | Inst::SignExtendAx { .. } => g == RAX || g == RDX,
            Inst::Push(_) => g == RSP,
            Inst::Pop(r) => *r == g || g == RSP,
            Inst::Leave => g == RBP || g == RSP,
            Inst::CallSym(_) | Inst::CallR(_) | Inst::TailSym(_) | Inst::TailR(_) | Inst::TlsGd { .. } | Inst::Blob(_) => true,
            Inst::MovMR { .. }
            | Inst::MovMI { .. }
            | Inst::AluMI { .. }
            | Inst::AluMR { .. }
            | Inst::Test { .. }
            | Inst::Ret
            | Inst::Ud2
            | Inst::Mfence
            | Inst::Jmp(_)
            | Inst::Jcc(..)
            | Inst::JmpR(_)
            | Inst::SseMov { .. }
            | Inst::SseStore { .. }
            | Inst::SseArith { .. }
            | Inst::Ucomis { .. }
            | Inst::CvtIntToFp { .. }
            | Inst::CvtFpToFp { .. }
            | Inst::MovToXmm { .. }
            | Inst::Xorps { .. }
            | Inst::VecMov { .. }
            | Inst::VecStore { .. }
            | Inst::VecArith { .. }
            | Inst::VecShift { .. }
            | Inst::Pshufd { .. }
            | Inst::Shufps { .. }
            | Inst::Movlhps { .. }
            | Inst::VecCmp { .. }
            | Inst::Avx { .. }
            | Inst::AvxCmp { .. }
            | Inst::AvxShift { .. }
            | Inst::AvxMov { .. }
            | Inst::AvxStore { .. }
            | Inst::AvxShufps { .. }
            | Inst::AvxPermq { .. }
            | Inst::AvxExtractHigh { .. }
            | Inst::AvxInsertHigh { .. }
            | Inst::Vzeroupper
            | Inst::X87M { .. }
            | Inst::X87 { .. }
            | Inst::Bind(_) => false,
        }
    }
}

impl Inst {
    /// May this instruction read general-purpose register `g`? Exact for
    /// the forms whose register reads are fixed (a two-address form reads
    /// its destination, `cmov` and `setcc` too: they may leave it or its
    /// upper bytes); `true` for calls, tail calls, `ret`, `tls_get_addr`
    /// and inline `asm`. Every form is listed, as in
    /// [`may_write`](Self::may_write) (audit R4c: a value in `r11` that
    /// dies where `r11` is written).
    pub fn may_read(&self, g: Gpr) -> bool {
        match self {
            Inst::MovRR { src, .. } | Inst::MovToXmm { src, .. } => *src == g,
            Inst::MovRM { src, .. } => src.reads(g),
            Inst::MovMR { dst, src, .. } | Inst::AluMR { dst, src, .. } => dst.reads(g) || *src == g,
            Inst::MovMI { dst, .. } | Inst::AluMI { dst, .. } => dst.reads(g),
            Inst::Lea { mem, .. } | Inst::X87M { mem, .. } => mem.reads(g),
            Inst::Movzx { src, .. } | Inst::Movsx { src, .. } | Inst::ImulI { src, .. } | Inst::CvtIntToFp { src, .. } => src.reads(g),
            Inst::AluRR { dst, src, .. } => *dst == g || *src == g,
            Inst::AluRM { dst, src, .. } => *dst == g || src.reads(g),
            Inst::Imul { dst, src, .. } | Inst::Cmov { dst, src, .. } => *dst == g || src.reads(g),
            Inst::AluRI { dst, .. } | Inst::Neg { dst, .. } | Inst::Not { dst, .. } | Inst::Btc { dst, .. } | Inst::Bswap { dst, .. } | Inst::Setcc { dst, .. } => *dst == g,
            Inst::Shift { dst, amount, .. } => *dst == g || (amount.is_none() && g == RCX),
            Inst::Test { a, b, .. } => *a == g || *b == g,
            Inst::Div { src, .. } => g == RAX || g == RDX || src.reads(g),
            Inst::MulWide { src, .. } => g == RAX || src.reads(g),
            Inst::SignExtendAx { .. } => g == RAX,
            Inst::Xchg { mem, reg, .. } | Inst::LockXadd { mem, reg, .. } => mem.reads(g) || *reg == g,
            Inst::LockCmpxchg { mem, reg, .. } => mem.reads(g) || *reg == g || g == RAX,
            Inst::Push(r) => *r == g || g == RSP,
            Inst::Pop(_) => g == RSP,
            Inst::Leave => g == RBP,
            Inst::JmpR(r) => *r == g,
            Inst::Ret | Inst::CallSym(_) | Inst::CallR(_) | Inst::TailSym(_) | Inst::TailR(_) | Inst::TlsGd { .. } | Inst::Blob(_) => true,
            Inst::SseMov { src, .. }
            | Inst::SseArith { src, .. }
            | Inst::CvtFpToInt { src, .. }
            | Inst::CvtFpToFp { src, .. }
            | Inst::VecMov { src, .. }
            | Inst::VecArith { src, .. }
            | Inst::Pshufd { src, .. }
            | Inst::Shufps { src, .. }
            | Inst::VecCmp { src, .. }
            | Inst::AvxMov { src, .. } => src.reads(g),
            Inst::Ucomis { b, .. } => b.reads(g),
            Inst::Avx { src2, .. } | Inst::AvxCmp { src2, .. } => src2.reads(g),
            Inst::SseStore { dst, .. } | Inst::VecStore { dst, .. } | Inst::AvxStore { dst, .. } => dst.reads(g),
            Inst::MovRI { .. }
            | Inst::MovFromXmm { .. }
            | Inst::Xorps { .. }
            | Inst::VecShift { .. }
            | Inst::Movlhps { .. }
            | Inst::AvxShift { .. }
            | Inst::AvxShufps { .. }
            | Inst::AvxPermq { .. }
            | Inst::AvxExtractHigh { .. }
            | Inst::AvxInsertHigh { .. }
            | Inst::Vzeroupper
            | Inst::X87 { .. }
            | Inst::Ud2
            | Inst::Mfence
            | Inst::Jmp(_)
            | Inst::Jcc(..)
            | Inst::Bind(_) => false,
        }
    }
}

/// The machine code of one inline `asm` template (G11).
#[derive(Debug, Clone, PartialEq)]
pub struct Blob {
    pub bytes: Vec<u8>,
    /// (offset in `bytes`, symbol, ELF relocation type, addend): passed to
    /// the object file unchanged.
    pub relocs: Vec<(u64, Sym, u32, i64)>,
    /// (offset in `bytes`, label, addend): a 32-bit PC-relative reference
    /// to a label of this function (an `asm goto` label), resolved like a
    /// branch: `label + addend - position`.
    pub labels: Vec<(u64, Label, i64)>,
    /// The template as given to the assembler (for listings).
    pub text: String,
    /// The bytes start at a multiple of this (a power of two: the
    /// template's own `.align`/`.p2align`/`.balign`, 1 without): NOPs
    /// before them ([`Code::assemble_aligned`]); the function must be
    /// placed at a multiple of it ([`Code::blob_align`]).
    pub align: u64,
}

/// How a relocation is computed (ELF x86-64 types).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocKind {
    Pc32,
    Plt32,
    RexGotPcRelX,
    Abs64,
    /// `R_X86_64_TLSGD`: the GOT entry pair (module, offset) of a
    /// thread-local symbol, PC-relative (G10).
    TlsGd,
    /// An ELF x86-64 relocation type as the assembler gave it for an
    /// inline `asm` template (G11).
    Raw(u32),
}

/// A relocation against `sym` at `offset` in the section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reloc {
    pub offset: u64,
    pub sym: Sym,
    pub kind: RelocKind,
    pub addend: i64,
}

/// Encoded code of one function: bytes, relocations, and fixups for labels.
#[derive(Debug, Default)]
pub struct Code {
    pub bytes: Vec<u8>,
    pub relocs: Vec<Reloc>,
    labels: Vec<Option<usize>>,
    /// (position of a displacement field, label, position the displacement
    /// is relative to, field width in bytes: 4 or 1)
    fixups: Vec<(usize, Label, usize, u8)>,
    /// Jump tables: (label of table, entries).
    tables: Vec<(Label, Vec<Label>)>,
    /// After [`Code::assemble`]: the byte offset of every instruction of
    /// the list, and the end of the last one (unwind information). With
    /// branch alignment an instruction's offset is where the NOPs in front
    /// of it start (the end of the previous instruction).
    pub inst_offsets: Vec<usize>,
    /// After [`Code::assemble_aligned`]: the bytes of NOPs in front of every
    /// instruction.
    pub inst_pads: Vec<usize>,
}

impl Code {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn new_label(&mut self) -> Label {
        self.labels.push(None);
        Label(self.labels.len() as u32 - 1)
    }

    pub fn bind(&mut self, l: Label) {
        debug_assert!(self.labels[l.0 as usize].is_none(), "label bound twice");
        self.labels[l.0 as usize] = Some(self.bytes.len());
    }

    /// Request a jump table (emitted by [`Code::finish`]): entries are 32-bit
    /// offsets of the targets relative to the table start.
    pub fn add_jump_table(&mut self, table: Label, entries: Vec<Label>) {
        self.tables.push((table, entries));
    }

    /// The labels the requested jump tables jump to (code reaches them from
    /// elsewhere than the instruction list says).
    pub fn table_targets(&self) -> impl Iterator<Item = Label> + '_ {
        self.tables.iter().flat_map(|(_, entries)| entries.iter().copied())
    }

    /// Emit pending jump tables and resolve all label references.
    pub fn finish(&mut self) -> Result<(), String> {
        let tables = std::mem::take(&mut self.tables);
        for (table, entries) in tables {
            while self.bytes.len() % 4 != 0 {
                self.bytes.push(0xCC);
            }
            self.bind(table);
            let start = self.bytes.len();
            for e in entries {
                let pos = self.bytes.len();
                self.bytes.extend_from_slice(&[0, 0, 0, 0]);
                self.fixups.push((pos, e, start, 4));
            }
        }
        for &(pos, label, rel_to, width) in &self.fixups {
            let target = self.labels[label.0 as usize].ok_or_else(|| format!("unbound label {}", label.0))?;
            let disp = target as i64 - rel_to as i64;
            if width == 1 {
                let d = i8::try_from(disp).map_err(|_| format!("short branch displacement {disp} out of range"))?;
                self.bytes[pos] = d as u8;
            } else {
                let d = i32::try_from(disp).map_err(|_| "branch displacement out of range".to_string())?;
                self.bytes[pos..pos + 4].copy_from_slice(&d.to_le_bytes());
            }
        }
        Ok(())
    }

    /// Encode `insts` with the shortest branches: a `jmp`/`jcc` whose
    /// target is within -128..=127 bytes of its end gets the 2-byte `rel8`
    /// form (`EB`/`7x`), every other one the `rel32` form.
    ///
    /// Branch relaxation: start with every branch long and repeatedly
    /// shorten the branches that fit with the current sizes. Shortening a
    /// branch only moves code closer together, so a branch that fits keeps
    /// fitting and the process ends (in practice after two or three
    /// rounds). With `short_branches` false every branch is long.
    ///
    /// **Branch alignment** (`hot`, indexed by label: 2 for the label of a
    /// block in a loop, 1 for another block, 0 for a label that is not a
    /// block's): on Skylake-derived cores with the microcode fix for the
    /// "jump conditional code" erratum, a 32-byte block of code holding a
    /// jump that crosses or ends at its end is not kept in the decoded-uop
    /// cache, and every pass through it is decoded again by the legacy
    /// decoders (measured on this project's reference machine: a hot loop
    /// running mostly from the legacy decoders takes 30-40 % longer).
    /// In blocks of loops, every `jcc` and `jmp` — together with the
    /// compare or arithmetic instruction before a `jcc`, which the decoders
    /// fuse with it — that would cross or end at a 32-byte boundary is
    /// moved to the next boundary by NOPs in front of it (what GNU as does
    /// with `-mbranches-within-32B-boundaries`). The offsets are those from
    /// the start of the function, which must then be placed at a multiple
    /// of 32 bytes. Padding moves code apart, so a short branch that no
    /// longer reaches becomes long and the padding is computed again
    /// (branches only grow, so this ends).
    pub fn assemble(&mut self, insts: &[Inst], short_branches: bool) {
        self.assemble_aligned(insts, short_branches, None);
    }

    /// The alignment the code of `insts` needs from the address it is
    /// placed at, for its inline `asm` templates ([`Blob::align`]): 1 if
    /// none aligns its code.
    pub fn blob_align(insts: &[Inst]) -> u64 {
        insts.iter().map(|i| if let Inst::Blob(b) = i { b.align.max(1) } else { 1 }).max().unwrap_or(1)
    }

    /// [`assemble`](Self::assemble) with branch alignment in the blocks
    /// `hot` marks. An inline `asm` template that aligns its code
    /// ([`Blob::align`]) starts at a multiple of its alignment from the
    /// start of the function, NOPs in front of it (computed with the
    /// branch alignment, in the same rounds).
    pub fn assemble_aligned(&mut self, insts: &[Inst], short_branches: bool, hot: Option<&[u8]>) {
        let n = insts.len();
        // Sizes with long branches (labels bind nothing): one encoding of
        // the whole list into a scratch buffer. (Encoding every
        // instruction into a fresh buffer with its own label table was
        // quadratic: 250 ms for a function of 68 000 instructions.)
        let mut scratch = Code { labels: vec![Some(0); self.labels.len()], ..Code::default() };
        let mut sizes: Vec<usize> = Vec::with_capacity(n);
        for i in insts {
            let before = scratch.bytes.len();
            match i {
                Inst::Bind(_) => {}
                Inst::Jmp(_) => scratch.bytes.extend_from_slice(&[0; 5]),
                Inst::Jcc(..) => scratch.bytes.extend_from_slice(&[0; 6]),
                other => encode(&mut scratch, other),
            }
            sizes.push(scratch.bytes.len() - before);
        }
        drop(scratch);
        let mut short = vec![false; n];
        let mut offsets = vec![0usize; n + 1];
        let mut label_at = vec![0usize; self.labels.len()];
        while short_branches {
            // Label offsets with the current sizes.
            for (k, i) in insts.iter().enumerate() {
                if let Inst::Bind(l) = i {
                    label_at[l.0 as usize] = offsets[k];
                }
                offsets[k + 1] = offsets[k] + sizes[k];
            }
            let mut changed = false;
            for (k, i) in insts.iter().enumerate() {
                let (Inst::Jmp(l) | Inst::Jcc(_, l)) = i else { continue };
                if short[k] {
                    continue;
                }
                // Displacement if this branch were short: a forward target
                // moves closer by the bytes the branch itself would lose.
                let target = label_at[l.0 as usize] as i64;
                let disp = if target > offsets[k] as i64 { target - offsets[k] as i64 - sizes[k] as i64 } else { target - (offsets[k] + 2) as i64 };
                if (-128..=127).contains(&disp) {
                    short[k] = true;
                    sizes[k] = 2;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // Padding in front of each instruction (branch alignment, aligned
        // `asm` templates).
        let mut pad = vec![0usize; n];
        if hot.is_some() || Self::blob_align(insts) > 1 {
            let hot = hot.unwrap_or(&[]);
            loop {
                // Pads from the current sizes, front to back (a pad depends
                // only on the code before it).
                let mut at = 0usize;
                let mut in_loop = false;
                let mut k = 0;
                while k < n {
                    if let Inst::Bind(l) = insts[k] {
                        match hot.get(l.0 as usize) {
                            Some(2) => in_loop = true,
                            Some(1) => in_loop = false,
                            _ => {}
                        }
                    }
                    // The unit starting here: a branch, or an instruction
                    // the decoders fuse with the `jcc` right after it.
                    let fusible = matches!(insts[k], Inst::AluRR { .. } | Inst::AluRI { .. } | Inst::AluRM { .. } | Inst::Test { .. });
                    let len = if fusible && matches!(insts.get(k + 1), Some(Inst::Jcc(..))) {
                        2
                    } else if matches!(insts[k], Inst::Jmp(_) | Inst::Jcc(..)) {
                        1
                    } else {
                        0
                    };
                    let unit: usize = sizes[k..k + len].iter().sum();
                    if in_loop && len > 0 && (at / 32 != (at + unit - 1) / 32 || (at + unit) % 32 == 0) {
                        pad[k] = 32 - at % 32;
                        at += pad[k];
                    }
                    if let Inst::Blob(b) = &insts[k] {
                        let a = b.align.max(1) as usize;
                        pad[k] = (a - at % a) % a;
                        at += pad[k];
                    }
                    for j in k..k + len.max(1) {
                        at += sizes[j];
                    }
                    k += len.max(1);
                }
                // Label offsets with the pads; a short branch that no
                // longer reaches becomes long.
                let mut cur = 0usize;
                for (k, i) in insts.iter().enumerate() {
                    cur += pad[k];
                    if let Inst::Bind(l) = i {
                        label_at[l.0 as usize] = cur;
                    }
                    offsets[k] = cur;
                    cur += sizes[k];
                }
                let mut grew = false;
                for (k, i) in insts.iter().enumerate() {
                    let (Inst::Jmp(l) | Inst::Jcc(_, l)) = i else { continue };
                    if !short[k] {
                        continue;
                    }
                    let disp = label_at[l.0 as usize] as i64 - (offsets[k] + 2) as i64;
                    if !(-128..=127).contains(&disp) {
                        short[k] = false;
                        sizes[k] = if matches!(i, Inst::Jmp(_)) { 5 } else { 6 };
                        grew = true;
                    }
                }
                if !grew {
                    break;
                }
                pad.iter_mut().for_each(|p| *p = 0);
            }
        }
        self.inst_offsets.clear();
        self.inst_offsets.reserve(n + 1);
        self.inst_pads = pad.clone();
        for (k, i) in insts.iter().enumerate() {
            // (An instruction's offset is where its padding starts: the end
            // of the previous instruction.)
            self.inst_offsets.push(self.bytes.len());
            nops(&mut self.bytes, pad[k]);
            match (i, short[k]) {
                (Inst::Jmp(l), true) => {
                    self.bytes.push(0xEB);
                    let pos = self.bytes.len();
                    self.bytes.push(0);
                    self.fixups.push((pos, *l, pos + 1, 1));
                }
                (Inst::Jcc(cc, l), true) => {
                    self.bytes.push(0x70 + *cc as u8);
                    let pos = self.bytes.len();
                    self.bytes.push(0);
                    self.fixups.push((pos, *l, pos + 1, 1));
                }
                _ => encode(self, i),
            }
        }
        self.inst_offsets.push(self.bytes.len());
    }

    /// Number of labels created so far.
    pub fn label_count(&self) -> usize {
        self.labels.len()
    }

    pub fn label_offset(&self, l: Label) -> Option<usize> {
        self.labels.get(l.0 as usize).copied().flatten()
    }

    /// Encode one instruction.
    pub fn emit(&mut self, inst: &Inst) {
        encode(self, inst);
    }
}

// ---------------------------------------------------------------------------
// Encoding

enum RmEnc<'a> {
    Reg(u8),
    Mem(&'a Mem),
}

#[derive(Clone, Copy)]
enum Imm {
    None,
    I8(i8),
    I16(i16),
    I32(i32),
}

impl Imm {
    fn len(self) -> usize {
        match self {
            Imm::None => 0,
            Imm::I8(_) => 1,
            Imm::I16(_) => 2,
            Imm::I32(_) => 4,
        }
    }
}

struct Enc<'a> {
    /// Operand-size override (0x66) or mandatory SSE prefix (0x66/0xF2/0xF3).
    prefix: Option<u8>,
    w: bool,
    opcode: &'a [u8],
    reg: u8,
    rm: RmEnc<'a>,
    /// The reg / rm fields hold byte registers (spl..dil need a REX prefix).
    reg_byte: bool,
    rm_byte: bool,
    imm: Imm,
}

fn needs_byte_rex(r: u8) -> bool {
    (4..8).contains(&r)
}

/// `n` bytes of NOPs, in as few instructions as possible: the forms Intel
/// recommends (`nop`, `66 nop`, `nop dword [rax]`, ...) up to 9 bytes, then
/// the 10- and 11-byte forms with extra `66`/`cs` prefixes that GNU as uses.
pub(crate) fn nops(out: &mut Vec<u8>, mut n: usize) {
    const NOPS: [&[u8]; 12] = [
        &[],
        &[0x90],
        &[0x66, 0x90],
        &[0x0F, 0x1F, 0x00],
        &[0x0F, 0x1F, 0x40, 0x00],
        &[0x0F, 0x1F, 0x44, 0x00, 0x00],
        &[0x66, 0x0F, 0x1F, 0x44, 0x00, 0x00],
        &[0x0F, 0x1F, 0x80, 0x00, 0x00, 0x00, 0x00],
        &[0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00],
        &[0x66, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00],
        &[0x66, 0x2E, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00],
        &[0x66, 0x66, 0x2E, 0x0F, 0x1F, 0x84, 0x00, 0x00, 0x00, 0x00, 0x00],
    ];
    while n > 0 {
        let k = n.min(NOPS.len() - 1);
        out.extend_from_slice(NOPS[k]);
        n -= k;
    }
}

fn encode_raw(c: &mut Code, e: &Enc<'_>) {
    if let Some(p) = e.prefix {
        c.bytes.push(p);
    }
    let (rex_x, rex_b) = match &e.rm {
        RmEnc::Reg(r) => (false, *r >= 8),
        RmEnc::Mem(Mem::Base { base, .. }) => (false, base.0 >= 8),
        RmEnc::Mem(Mem::Index { base, index, .. }) => (index.0 >= 8, base.0 >= 8),
        RmEnc::Mem(_) => (false, false),
    };
    let byte_rex = (e.reg_byte && needs_byte_rex(e.reg)) || (e.rm_byte && matches!(e.rm, RmEnc::Reg(r) if needs_byte_rex(r)));
    let rex = 0x40 | (u8::from(e.w) << 3) | (u8::from(e.reg >= 8) << 2) | (u8::from(rex_x) << 1) | u8::from(rex_b);
    if rex != 0x40 || byte_rex {
        c.bytes.push(rex);
    }
    c.bytes.extend_from_slice(e.opcode);
    let reg3 = (e.reg & 7) << 3;
    match &e.rm {
        RmEnc::Reg(r) => c.bytes.push(0xC0 | reg3 | (r & 7)),
        RmEnc::Mem(m) => encode_mem(c, reg3, m, e.imm.len()),
    }
    match e.imm {
        Imm::None => {}
        Imm::I8(v) => c.bytes.push(v as u8),
        Imm::I16(v) => c.bytes.extend_from_slice(&v.to_le_bytes()),
        Imm::I32(v) => c.bytes.extend_from_slice(&v.to_le_bytes()),
    }
}

fn encode_mem(c: &mut Code, reg3: u8, m: &Mem, imm_len: usize) {
    let disp_mode = |disp: i32, base_low: u8| -> (u8, Option<i32>) {
        if disp == 0 && base_low != 5 {
            (0b00, None)
        } else if i8::try_from(disp).is_ok() {
            (0b01, Some(disp))
        } else {
            (0b10, Some(disp))
        }
    };
    let put_disp = |c: &mut Code, mode: u8, d: Option<i32>| match (mode, d) {
        (0b01, Some(v)) => c.bytes.push(v as i8 as u8),
        (0b10, Some(v)) => c.bytes.extend_from_slice(&v.to_le_bytes()),
        _ => {}
    };
    match *m {
        Mem::Base { base, disp } => {
            let low = base.0 & 7;
            let (mode, d) = disp_mode(disp, low);
            if low == 4 {
                c.bytes.push((mode << 6) | reg3 | 0b100);
                c.bytes.push(0x24); // scale 1, no index, base = rsp/r12
            } else {
                c.bytes.push((mode << 6) | reg3 | low);
            }
            put_disp(c, mode, d);
        }
        Mem::Index { base, index, scale, disp } => {
            debug_assert!(index.0 != 4, "rsp cannot be an index");
            let low = base.0 & 7;
            let (mode, d) = disp_mode(disp, low);
            let ss = match scale {
                1 => 0,
                2 => 1,
                4 => 2,
                _ => 3,
            };
            c.bytes.push((mode << 6) | reg3 | 0b100);
            c.bytes.push((ss << 6) | ((index.0 & 7) << 3) | low);
            put_disp(c, mode, d);
        }
        Mem::Rip { sym, addend } => {
            c.bytes.push(reg3 | 0b101);
            let pos = c.bytes.len();
            c.bytes.extend_from_slice(&[0, 0, 0, 0]);
            c.relocs.push(Reloc { offset: pos as u64, sym, kind: RelocKind::Pc32, addend: i64::from(addend) - 4 - imm_len as i64 });
        }
        Mem::Got { sym } => {
            c.bytes.push(reg3 | 0b101);
            let pos = c.bytes.len();
            c.bytes.extend_from_slice(&[0, 0, 0, 0]);
            c.relocs.push(Reloc { offset: pos as u64, sym, kind: RelocKind::RexGotPcRelX, addend: -4 - imm_len as i64 });
        }
        Mem::RipLabel(l) => {
            c.bytes.push(reg3 | 0b101);
            let pos = c.bytes.len();
            c.bytes.extend_from_slice(&[0, 0, 0, 0]);
            c.fixups.push((pos, l, pos + 4 + imm_len, 4));
        }
    }
}

/// A VEX-encoded instruction.
struct Vex<'a> {
    /// Opcode map: 1 = 0F, 2 = 0F38, 3 = 0F3A.
    map: u8,
    /// Implied prefix: 0 none, 1 66, 2 F3, 3 F2.
    pp: u8,
    w: bool,
    /// 256-bit operation.
    l: bool,
    /// ModRM.reg (a register or an opcode extension).
    reg: u8,
    /// The extra source register (VEX.vvvv), 0 when unused.
    vvvv: u8,
    opcode: u8,
    rm: RmEnc<'a>,
    imm: Option<u8>,
}

fn encode_vex(c: &mut Code, v: &Vex<'_>) {
    let (x, b) = match &v.rm {
        RmEnc::Reg(r) => (false, *r >= 8),
        RmEnc::Mem(Mem::Base { base, .. }) => (false, base.0 >= 8),
        RmEnc::Mem(Mem::Index { base, index, .. }) => (index.0 >= 8, base.0 >= 8),
        RmEnc::Mem(_) => (false, false),
    };
    let r = v.reg >= 8;
    let tail = (u8::from(v.w) << 7) | ((!v.vvvv & 0xF) << 3) | (u8::from(v.l) << 2) | v.pp;
    if v.map == 1 && !x && !b && !v.w {
        // Two-byte form.
        c.bytes.push(0xC5);
        c.bytes.push((u8::from(!r) << 7) | (tail & 0x7F));
    } else {
        c.bytes.push(0xC4);
        c.bytes.push((u8::from(!r) << 7) | (u8::from(!x) << 6) | (u8::from(!b) << 5) | v.map);
        c.bytes.push(tail);
    }
    c.bytes.push(v.opcode);
    let reg3 = (v.reg & 7) << 3;
    match &v.rm {
        RmEnc::Reg(r) => c.bytes.push(0xC0 | reg3 | (r & 7)),
        RmEnc::Mem(m) => encode_mem(c, reg3, m, usize::from(v.imm.is_some())),
    }
    if let Some(i) = v.imm {
        c.bytes.push(i);
    }
}

fn size_prefix(size: Size) -> Option<u8> {
    (size == Size::W).then_some(0x66)
}

fn rm_of(rm: &Rm) -> RmEnc<'_> {
    match rm {
        Rm::R(r) => RmEnc::Reg(r.0),
        Rm::M(m) => RmEnc::Mem(m),
    }
}

fn xrm_of(rm: &XRm) -> RmEnc<'_> {
    match rm {
        XRm::X(x) => RmEnc::Reg(x.0),
        XRm::M(m) => RmEnc::Mem(m),
    }
}

/// One-byte-opcode instruction with an 8-bit variant. `reg` is either a
/// register (`reg_is_reg`) or an opcode extension digit.
fn simple(c: &mut Code, size: Size, op8: u8, op: u8, reg: u8, reg_is_reg: bool, rm: RmEnc<'_>, imm: Imm) {
    let byte = size == Size::B;
    encode_raw(
        c,
        &Enc { prefix: size_prefix(size), w: size == Size::Q, opcode: &[if byte { op8 } else { op }], reg, rm, reg_byte: byte && reg_is_reg, rm_byte: byte, imm },
    );
}

fn encode(c: &mut Code, inst: &Inst) {
    match *inst {
        Inst::MovRR { size, dst, src } => simple(c, size, 0x88, 0x89, src.0, true, RmEnc::Reg(dst.0), Imm::None),
        Inst::MovRM { size, dst, src } => simple(c, size, 0x8A, 0x8B, dst.0, true, RmEnc::Mem(&src), Imm::None),
        Inst::MovMR { size, dst, src } => simple(c, size, 0x88, 0x89, src.0, true, RmEnc::Mem(&dst), Imm::None),
        Inst::MovRI { size, dst, imm } => match size {
            Size::Q if i32::try_from(imm).is_ok() => {
                encode_raw(c, &Enc { prefix: None, w: true, opcode: &[0xC7], reg: 0, rm: RmEnc::Reg(dst.0), reg_byte: false, rm_byte: false, imm: Imm::I32(imm as i32) });
            }
            Size::Q => {
                let rex = 0x48 | u8::from(dst.0 >= 8);
                c.bytes.push(rex);
                c.bytes.push(0xB8 + (dst.0 & 7));
                c.bytes.extend_from_slice(&imm.to_le_bytes());
            }
            _ => {
                if dst.0 >= 8 {
                    c.bytes.push(0x41);
                }
                c.bytes.push(0xB8 + (dst.0 & 7));
                c.bytes.extend_from_slice(&(imm as u32).to_le_bytes());
            }
        },
        Inst::MovMI { size, dst, imm } => {
            let im = match size {
                Size::B => Imm::I8(imm as i8),
                Size::W => Imm::I16(imm as i16),
                _ => Imm::I32(imm),
            };
            simple(c, size, 0xC6, 0xC7, 0, false, RmEnc::Mem(&dst), im);
        }
        Inst::Movzx { from, dst, src } => {
            let op = if from == Size::B { 0xB6 } else { 0xB7 };
            encode_raw(c, &Enc { prefix: None, w: false, opcode: &[0x0F, op], reg: dst.0, rm: rm_of(&src), reg_byte: false, rm_byte: from == Size::B, imm: Imm::None });
        }
        Inst::Movsx { from, to, dst, src } => {
            if from == Size::D {
                encode_raw(c, &Enc { prefix: None, w: true, opcode: &[0x63], reg: dst.0, rm: rm_of(&src), reg_byte: false, rm_byte: false, imm: Imm::None });
            } else {
                let op = if from == Size::B { 0xBE } else { 0xBF };
                encode_raw(c, &Enc { prefix: None, w: to == Size::Q, opcode: &[0x0F, op], reg: dst.0, rm: rm_of(&src), reg_byte: false, rm_byte: from == Size::B, imm: Imm::None });
            }
        }
        Inst::Lea { dst, mem } => encode_raw(c, &Enc { prefix: None, w: true, opcode: &[0x8D], reg: dst.0, rm: RmEnc::Mem(&mem), reg_byte: false, rm_byte: false, imm: Imm::None }),
        Inst::AluRR { op, size, dst, src } => simple(c, size, (op as u8) << 3, ((op as u8) << 3) | 1, src.0, true, RmEnc::Reg(dst.0), Imm::None),
        Inst::AluRM { op, size, dst, src } => simple(c, size, ((op as u8) << 3) | 2, ((op as u8) << 3) | 3, dst.0, true, RmEnc::Mem(&src), Imm::None),
        Inst::AluRI { op, size, dst, imm } => alu_imm(c, op, size, RmEnc::Reg(dst.0), imm, Some(dst)),
        Inst::AluMI { op, size, dst, imm } => alu_imm(c, op, size, RmEnc::Mem(&dst), imm, None),
        Inst::AluMR { op, size, dst, src } => simple(c, size, (op as u8) << 3, ((op as u8) << 3) | 1, src.0, true, RmEnc::Mem(&dst), Imm::None),
        Inst::Test { size, a, b } => simple(c, size, 0x84, 0x85, b.0, true, RmEnc::Reg(a.0), Imm::None),
        Inst::Imul { size, dst, src } => {
            encode_raw(c, &Enc { prefix: size_prefix(size), w: size == Size::Q, opcode: &[0x0F, 0xAF], reg: dst.0, rm: rm_of(&src), reg_byte: false, rm_byte: false, imm: Imm::None });
        }
        Inst::ImulI { size, dst, src, imm } => {
            let (op, im) = if let Ok(b) = i8::try_from(imm) { (0x6B, Imm::I8(b)) } else { (0x69, Imm::I32(imm)) };
            encode_raw(c, &Enc { prefix: size_prefix(size), w: size == Size::Q, opcode: &[op], reg: dst.0, rm: rm_of(&src), reg_byte: false, rm_byte: false, imm: im });
        }
        Inst::Neg { size, dst } => simple(c, size, 0xF6, 0xF7, 3, false, RmEnc::Reg(dst.0), Imm::None),
        Inst::Not { size, dst } => simple(c, size, 0xF6, 0xF7, 2, false, RmEnc::Reg(dst.0), Imm::None),
        Inst::Div { signed, size, src } => simple(c, size, 0xF6, 0xF7, if signed { 7 } else { 6 }, false, rm_of(&src), Imm::None),
        Inst::MulWide { signed, size, src } => simple(c, size, 0xF6, 0xF7, if signed { 5 } else { 4 }, false, rm_of(&src), Imm::None),
        Inst::SignExtendAx { size } => {
            if size == Size::Q {
                c.bytes.push(0x48);
            }
            c.bytes.push(0x99);
        }
        Inst::Shift { op, size, dst, amount } => match amount {
            None => simple(c, size, 0xD2, 0xD3, op as u8, false, RmEnc::Reg(dst.0), Imm::None),
            Some(1) => simple(c, size, 0xD0, 0xD1, op as u8, false, RmEnc::Reg(dst.0), Imm::None),
            Some(n) => simple(c, size, 0xC0, 0xC1, op as u8, false, RmEnc::Reg(dst.0), Imm::I8(n as i8)),
        },
        Inst::Btc { size, dst, bit } => {
            encode_raw(c, &Enc { prefix: size_prefix(size), w: size == Size::Q, opcode: &[0x0F, 0xBA], reg: 7, rm: RmEnc::Reg(dst.0), reg_byte: false, rm_byte: false, imm: Imm::I8(bit as i8) });
        }
        Inst::Setcc { cc, dst } => {
            encode_raw(c, &Enc { prefix: None, w: false, opcode: &[0x0F, 0x90 + cc as u8], reg: 0, rm: RmEnc::Reg(dst.0), reg_byte: false, rm_byte: true, imm: Imm::None });
        }
        Inst::Cmov { cc, size, dst, src } => {
            encode_raw(c, &Enc { prefix: size_prefix(size), w: size == Size::Q, opcode: &[0x0F, 0x40 + cc as u8], reg: dst.0, rm: rm_of(&src), reg_byte: false, rm_byte: false, imm: Imm::None });
        }
        Inst::Push(r) => {
            if r.0 >= 8 {
                c.bytes.push(0x41);
            }
            c.bytes.push(0x50 + (r.0 & 7));
        }
        Inst::Pop(r) => {
            if r.0 >= 8 {
                c.bytes.push(0x41);
            }
            c.bytes.push(0x58 + (r.0 & 7));
        }
        Inst::Leave => c.bytes.push(0xC9),
        Inst::Ret => c.bytes.push(0xC3),
        Inst::Ud2 => c.bytes.extend_from_slice(&[0x0F, 0x0B]),
        Inst::Bswap { size, dst } => {
            debug_assert!(matches!(size, Size::D | Size::Q), "bswap of {size:?}");
            let rex = 0x40 | if size == Size::Q { 8 } else { 0 } | (dst.0 >> 3);
            if rex != 0x40 {
                c.bytes.push(rex);
            }
            c.bytes.extend_from_slice(&[0x0F, 0xC8 + (dst.0 & 7)]);
        }
        Inst::Xchg { size, mem, reg } => simple(c, size, 0x86, 0x87, reg.0, true, RmEnc::Mem(&mem), Imm::None),
        Inst::LockXadd { size, mem, reg } | Inst::LockCmpxchg { size, mem, reg } => {
            // Legacy prefixes may come in any order before REX; emit GNU as's
            // canonical order (operand size, then LOCK) so listings and
            // byte-level comparisons agree.
            if let Some(p) = size_prefix(size) {
                c.bytes.push(p);
            }
            c.bytes.push(0xF0);
            let byte = size == Size::B;
            let xadd = matches!(inst, Inst::LockXadd { .. });
            let op = match (xadd, byte) {
                (true, true) => [0x0F, 0xC0],
                (true, false) => [0x0F, 0xC1],
                (false, true) => [0x0F, 0xB0],
                (false, false) => [0x0F, 0xB1],
            };
            encode_raw(c, &Enc { prefix: None, w: size == Size::Q, opcode: &op, reg: reg.0, rm: RmEnc::Mem(&mem), reg_byte: byte, rm_byte: false, imm: Imm::None });
        }
        Inst::Mfence => c.bytes.extend_from_slice(&[0x0F, 0xAE, 0xF0]),
        Inst::Jmp(l) => {
            c.bytes.push(0xE9);
            let pos = c.bytes.len();
            c.bytes.extend_from_slice(&[0, 0, 0, 0]);
            c.fixups.push((pos, l, pos + 4, 4));
        }
        Inst::Jcc(cc, l) => {
            c.bytes.extend_from_slice(&[0x0F, 0x80 + cc as u8]);
            let pos = c.bytes.len();
            c.bytes.extend_from_slice(&[0, 0, 0, 0]);
            c.fixups.push((pos, l, pos + 4, 4));
        }
        Inst::JmpR(r) => encode_raw(c, &Enc { prefix: None, w: false, opcode: &[0xFF], reg: 4, rm: RmEnc::Reg(r.0), reg_byte: false, rm_byte: false, imm: Imm::None }),
        Inst::CallSym(sym) => {
            c.bytes.push(0xE8);
            let pos = c.bytes.len();
            c.bytes.extend_from_slice(&[0, 0, 0, 0]);
            c.relocs.push(Reloc { offset: pos as u64, sym, kind: RelocKind::Plt32, addend: -4 });
        }
        Inst::CallR(r) => encode_raw(c, &Enc { prefix: None, w: false, opcode: &[0xFF], reg: 2, rm: RmEnc::Reg(r.0), reg_byte: false, rm_byte: false, imm: Imm::None }),
        Inst::TailSym(sym) => {
            c.bytes.push(0xE9);
            let pos = c.bytes.len();
            c.bytes.extend_from_slice(&[0, 0, 0, 0]);
            c.relocs.push(Reloc { offset: pos as u64, sym, kind: RelocKind::Plt32, addend: -4 });
        }
        Inst::TailR(r) => encode_raw(c, &Enc { prefix: None, w: false, opcode: &[0xFF], reg: 4, rm: RmEnc::Reg(r.0), reg_byte: false, rm_byte: false, imm: Imm::None }),
        Inst::TlsGd { var, get_addr } => {
            // 66 48 8d 3d <tlsgd>   data16 lea rdi, [rip + var@tlsgd]
            c.bytes.extend_from_slice(&[0x66, 0x48, 0x8D, 0x3D]);
            let pos = c.bytes.len();
            c.bytes.extend_from_slice(&[0, 0, 0, 0]);
            c.relocs.push(Reloc { offset: pos as u64, sym: var, kind: RelocKind::TlsGd, addend: -4 });
            // 66 66 48 e8 <plt32>   data16 data16 rex.W call get_addr@PLT
            c.bytes.extend_from_slice(&[0x66, 0x66, 0x48, 0xE8]);
            let pos = c.bytes.len();
            c.bytes.extend_from_slice(&[0, 0, 0, 0]);
            c.relocs.push(Reloc { offset: pos as u64, sym: get_addr, kind: RelocKind::Plt32, addend: -4 });
        }
        Inst::Blob(ref b) => {
            let start = c.bytes.len();
            c.bytes.extend_from_slice(&b.bytes);
            for &(off, sym, r_type, addend) in &b.relocs {
                c.relocs.push(Reloc { offset: (start as u64) + off, sym, kind: RelocKind::Raw(r_type), addend });
            }
            for &(off, label, addend) in &b.labels {
                // `label + addend - pos` = `label - (pos - addend)`.
                let pos = start + off as usize;
                c.fixups.push((pos, label, (pos as i64 - addend) as usize, 4));
            }
        }
        // Between registers `movaps`: `movss`/`movsd xmm, xmm` keep the
        // destination's upper bits, so they depend on its old value (a
        // false dependency that can chain loop iterations together);
        // `movaps` copies the whole register and is a renamed move.
        Inst::SseMov { dst, src: XRm::X(s), .. } => encode_raw(c, &Enc { prefix: None, w: false, opcode: &[0x0F, 0x28], reg: dst.0, rm: RmEnc::Reg(s.0), reg_byte: false, rm_byte: false, imm: Imm::None }),
        Inst::SseMov { double, dst, src } => sse(c, if double { 0xF2 } else { 0xF3 }, false, 0x10, dst.0, xrm_of(&src)),
        Inst::SseStore { double, dst, src } => sse(c, if double { 0xF2 } else { 0xF3 }, false, 0x11, src.0, RmEnc::Mem(&dst)),
        Inst::SseArith { op, double, dst, src } => sse(c, if double { 0xF2 } else { 0xF3 }, false, op as u8, dst.0, xrm_of(&src)),
        Inst::Ucomis { double, a, b } => {
            encode_raw(c, &Enc { prefix: double.then_some(0x66), w: false, opcode: &[0x0F, 0x2E], reg: a.0, rm: xrm_of(&b), reg_byte: false, rm_byte: false, imm: Imm::None });
        }
        Inst::CvtIntToFp { double, size, dst, src } => sse(c, if double { 0xF2 } else { 0xF3 }, size == Size::Q, 0x2A, dst.0, rm_of(&src)),
        Inst::CvtFpToInt { double, size, dst, src } => sse(c, if double { 0xF2 } else { 0xF3 }, size == Size::Q, 0x2C, dst.0, xrm_of(&src)),
        Inst::CvtFpToFp { to_double, dst, src } => sse(c, if to_double { 0xF3 } else { 0xF2 }, false, 0x5A, dst.0, xrm_of(&src)),
        Inst::MovToXmm { size, dst, src } => sse(c, 0x66, size == Size::Q, 0x6E, dst.0, RmEnc::Reg(src.0)),
        Inst::MovFromXmm { size, dst, src } => sse(c, 0x66, size == Size::Q, 0x7E, src.0, RmEnc::Reg(dst.0)),
        Inst::Xorps { dst, src } => encode_raw(c, &Enc { prefix: None, w: false, opcode: &[0x0F, 0x57], reg: dst.0, rm: RmEnc::Reg(src.0), reg_byte: false, rm_byte: false, imm: Imm::None }),
        Inst::VecMov { dst, src } => encode_raw(c, &Enc { prefix: None, w: false, opcode: &[0x0F, 0x10], reg: dst.0, rm: xrm_of(&src), reg_byte: false, rm_byte: false, imm: Imm::None }),
        Inst::VecStore { dst, src } => encode_raw(c, &Enc { prefix: None, w: false, opcode: &[0x0F, 0x11], reg: src.0, rm: RmEnc::Mem(&dst), reg_byte: false, rm_byte: false, imm: Imm::None }),
        Inst::VecArith { op, dst, src } => {
            let (prefix, code, _) = op.enc();
            encode_raw(c, &Enc { prefix, w: false, opcode: &[0x0F, code], reg: dst.0, rm: xrm_of(&src), reg_byte: false, rm_byte: false, imm: Imm::None })
        }
        Inst::VecShift { op, dst, imm } => {
            let (code, digit, _) = op.enc();
            encode_raw(c, &Enc { prefix: Some(0x66), w: false, opcode: &[0x0F, code], reg: digit, rm: RmEnc::Reg(dst.0), reg_byte: false, rm_byte: false, imm: Imm::I8(imm as i8) })
        }
        Inst::Pshufd { dst, src, imm } => encode_raw(c, &Enc { prefix: Some(0x66), w: false, opcode: &[0x0F, 0x70], reg: dst.0, rm: xrm_of(&src), reg_byte: false, rm_byte: false, imm: Imm::I8(imm as i8) }),
        Inst::Shufps { dst, src, imm } => encode_raw(c, &Enc { prefix: None, w: false, opcode: &[0x0F, 0xC6], reg: dst.0, rm: xrm_of(&src), reg_byte: false, rm_byte: false, imm: Imm::I8(imm as i8) }),
        Inst::Movlhps { dst, src } => encode_raw(c, &Enc { prefix: None, w: false, opcode: &[0x0F, 0x16], reg: dst.0, rm: RmEnc::Reg(src.0), reg_byte: false, rm_byte: false, imm: Imm::None }),
        Inst::VecCmp { double, dst, src, pred } => encode_raw(c, &Enc { prefix: double.then_some(0x66), w: false, opcode: &[0x0F, 0xC2], reg: dst.0, rm: xrm_of(&src), reg_byte: false, rm_byte: false, imm: Imm::I8(pred as i8) }),
        Inst::Avx { op, dst, src1, src2 } => {
            let (map, pp, code, two, _, (dw, sw)) = op.enc();
            // (VEX.L: the wider of the two operands is 256 bits.)
            let l = dw == 256 || sw == 256;
            encode_vex(c, &Vex { map, pp, w: false, l, reg: dst.0, vvvv: if two { 0 } else { src1.0 }, opcode: code, rm: xrm_of(&src2), imm: None });
        }
        Inst::AvxCmp { double, dst, src1, src2, pred } => encode_vex(c, &Vex { map: 1, pp: u8::from(double), w: false, l: true, reg: dst.0, vvvv: src1.0, opcode: 0xC2, rm: xrm_of(&src2), imm: Some(pred) }),
        Inst::AvxShift { op, dst, src, imm } => {
            let (code, digit, _) = op.enc();
            encode_vex(c, &Vex { map: 1, pp: 1, w: false, l: true, reg: digit, vvvv: dst.0, opcode: code, rm: RmEnc::Reg(src.0), imm: Some(imm) });
        }
        // (Register to register with only the source above 7: the store
        // form with the operands swapped fits a two-byte VEX, as GNU as
        // chooses.)
        Inst::AvxMov { dst, src: XRm::X(x) } if x.0 >= 8 && dst.0 < 8 => encode_vex(c, &Vex { map: 1, pp: 0, w: false, l: true, reg: x.0, vvvv: 0, opcode: 0x11, rm: RmEnc::Reg(dst.0), imm: None }),
        Inst::AvxMov { dst, src } => encode_vex(c, &Vex { map: 1, pp: 0, w: false, l: true, reg: dst.0, vvvv: 0, opcode: 0x10, rm: xrm_of(&src), imm: None }),
        Inst::AvxStore { dst, src } => encode_vex(c, &Vex { map: 1, pp: 0, w: false, l: true, reg: src.0, vvvv: 0, opcode: 0x11, rm: RmEnc::Mem(&dst), imm: None }),
        Inst::AvxShufps { dst, src1, src2, imm } => encode_vex(c, &Vex { map: 1, pp: 0, w: false, l: true, reg: dst.0, vvvv: src1.0, opcode: 0xC6, rm: RmEnc::Reg(src2.0), imm: Some(imm) }),
        Inst::AvxPermq { dst, src, imm } => encode_vex(c, &Vex { map: 3, pp: 1, w: true, l: true, reg: dst.0, vvvv: 0, opcode: 0x00, rm: RmEnc::Reg(src.0), imm: Some(imm) }),
        Inst::AvxExtractHigh { dst, src } => encode_vex(c, &Vex { map: 3, pp: 1, w: false, l: true, reg: src.0, vvvv: 0, opcode: 0x39, rm: RmEnc::Reg(dst.0), imm: Some(1) }),
        Inst::AvxInsertHigh { dst, src1, src2 } => encode_vex(c, &Vex { map: 3, pp: 1, w: false, l: true, reg: dst.0, vvvv: src1.0, opcode: 0x38, rm: RmEnc::Reg(src2.0), imm: Some(1) }),
        Inst::Vzeroupper => c.bytes.extend_from_slice(&[0xC5, 0xF8, 0x77]),
        Inst::X87M { op, mem } => {
            let (opcode, digit, _, _) = op.enc();
            encode_raw(c, &Enc { prefix: None, w: false, opcode: &[opcode], reg: digit, rm: RmEnc::Mem(&mem), reg_byte: false, rm_byte: false, imm: Imm::None });
        }
        Inst::X87 { op, i } => {
            debug_assert!(i < 8, "st({i})");
            let (b0, b1, _, has_i) = op.enc();
            c.bytes.extend_from_slice(&[b0, b1 + if has_i { i & 7 } else { 0 }]);
        }
        Inst::Bind(l) => c.bind(l),
    }
}

fn sse(c: &mut Code, prefix: u8, w: bool, op: u8, reg: u8, rm: RmEnc<'_>) {
    encode_raw(c, &Enc { prefix: Some(prefix), w, opcode: &[0x0F, op], reg, rm, reg_byte: false, rm_byte: false, imm: Imm::None });
}

fn alu_imm(c: &mut Code, op: AluOp, size: Size, rm: RmEnc<'_>, imm: i32, reg: Option<Gpr>) {
    let digit = op as u8;
    match size {
        Size::B if reg == Some(RAX) => {
            // `op al, imm8` short form, as GNU as chooses.
            c.bytes.push((digit << 3) | 4);
            c.bytes.push(imm as i8 as u8);
        }
        Size::B => simple(c, size, 0x80, 0x80, digit, false, rm, Imm::I8(imm as i8)),
        _ => {
            if let Ok(b) = i8::try_from(imm) {
                simple(c, size, 0x83, 0x83, digit, false, rm, Imm::I8(b));
            } else if reg == Some(RAX) {
                // Short accumulator form, as GNU as chooses.
                if let Some(p) = size_prefix(size) {
                    c.bytes.push(p);
                }
                if size == Size::Q {
                    c.bytes.push(0x48);
                }
                c.bytes.push((digit << 3) | 5);
                if size == Size::W {
                    c.bytes.extend_from_slice(&(imm as i16).to_le_bytes());
                } else {
                    c.bytes.extend_from_slice(&imm.to_le_bytes());
                }
            } else {
                let im = if size == Size::W { Imm::I16(imm as i16) } else { Imm::I32(imm) };
                simple(c, size, 0x81, 0x81, digit, false, rm, im);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Printing (GNU as Intel syntax)

fn fmt_mem(m: &Mem, sym_name: &dyn Fn(Sym) -> String, label_name: &dyn Fn(Label) -> String) -> String {
    let disp = |d: i32| match d.cmp(&0) {
        std::cmp::Ordering::Equal => String::new(),
        std::cmp::Ordering::Greater => format!("+{d}"),
        std::cmp::Ordering::Less => format!("{d}"),
    };
    match *m {
        Mem::Base { base, disp: d } => format!("[{}{}]", base.name(Size::Q), disp(d)),
        Mem::Index { base, index, scale, disp: d } => format!("[{}+{}*{}{}]", base.name(Size::Q), index.name(Size::Q), scale, disp(d)),
        Mem::Rip { sym, addend } => format!("[rip+{}{}]", sym_name(sym), disp(addend)),
        Mem::Got { sym } => format!("[rip+{}@GOTPCREL]", sym_name(sym)),
        Mem::RipLabel(l) => format!("[rip+{}]", label_name(l)),
    }
}

/// Print one instruction in GNU `as` Intel syntax.
pub fn format_inst(inst: &Inst, sym_name: &dyn Fn(Sym) -> String, label_name: &dyn Fn(Label) -> String) -> String {
    let m = |mem: &Mem| fmt_mem(mem, sym_name, label_name);
    let rm = |r: &Rm, size: Size| match r {
        Rm::R(g) => g.name(size).to_string(),
        Rm::M(mem) => format!("{}{}", size.ptr_word(), m(mem)),
    };
    let xrm = |r: &XRm, double: bool| match r {
        XRm::X(x) => format!("xmm{}", x.0),
        XRm::M(mem) => format!("{}{}", if double { "QWORD PTR " } else { "DWORD PTR " }, m(mem)),
    };
    let xrm128 = |r: &XRm| match r {
        XRm::X(x) => format!("xmm{}", x.0),
        XRm::M(mem) => format!("XMMWORD PTR {}", m(mem)),
    };
    let sd = |double: bool| if double { "sd" } else { "ss" };
    let mut s = String::new();
    let _ = match inst {
        Inst::MovRR { size, dst, src } => write!(s, "mov {}, {}", dst.name(*size), src.name(*size)),
        Inst::MovRM { size, dst, src } => write!(s, "mov {}, {}{}", dst.name(*size), size.ptr_word(), m(src)),
        Inst::MovMR { size, dst, src } => write!(s, "mov {}{}, {}", size.ptr_word(), m(dst), src.name(*size)),
        Inst::MovRI { size, dst, imm } => {
            if *size == Size::Q && i32::try_from(*imm).is_err() {
                write!(s, "movabs {}, {}", dst.name(*size), imm)
            } else if *size == Size::Q {
                write!(s, "mov {}, {}", dst.name(*size), imm)
            } else {
                write!(s, "mov {}, {}", dst.name(*size), *imm as u32)
            }
        }
        Inst::MovMI { size, dst, imm } => write!(s, "mov {}{}, {}", size.ptr_word(), m(dst), imm),
        Inst::Movzx { from, dst, src } => write!(s, "movzx {}, {}", dst.name(Size::D), rm(src, *from)),
        Inst::Movsx { from, to, dst, src } => {
            if *from == Size::D {
                write!(s, "movsxd {}, {}", dst.name(Size::Q), rm(src, Size::D))
            } else {
                write!(s, "movsx {}, {}", dst.name(*to), rm(src, *from))
            }
        }
        Inst::Lea { dst, mem } => write!(s, "lea {}, {}", dst.name(Size::Q), m(mem)),
        Inst::AluRR { op, size, dst, src } => write!(s, "{} {}, {}", op.name(), dst.name(*size), src.name(*size)),
        Inst::AluRM { op, size, dst, src } => write!(s, "{} {}, {}{}", op.name(), dst.name(*size), size.ptr_word(), m(src)),
        Inst::AluRI { op, size, dst, imm } => write!(s, "{} {}, {}", op.name(), dst.name(*size), imm),
        Inst::AluMI { op, size, dst, imm } => write!(s, "{} {}{}, {}", op.name(), size.ptr_word(), m(dst), imm),
        Inst::AluMR { op, size, dst, src } => write!(s, "{} {}{}, {}", op.name(), size.ptr_word(), m(dst), src.name(*size)),
        Inst::Test { size, a, b } => write!(s, "test {}, {}", a.name(*size), b.name(*size)),
        Inst::Imul { size, dst, src } => write!(s, "imul {}, {}", dst.name(*size), rm(src, *size)),
        Inst::ImulI { size, dst, src, imm } => write!(s, "imul {}, {}, {}", dst.name(*size), rm(src, *size), imm),
        Inst::Neg { size, dst } => write!(s, "neg {}", dst.name(*size)),
        Inst::Not { size, dst } => write!(s, "not {}", dst.name(*size)),
        Inst::Div { signed, size, src } => write!(s, "{} {}", if *signed { "idiv" } else { "div" }, rm(src, *size)),
        Inst::MulWide { signed, size, src } => write!(s, "{} {}", if *signed { "imul" } else { "mul" }, rm(src, *size)),
        Inst::SignExtendAx { size } => write!(s, "{}", if *size == Size::Q { "cqo" } else { "cdq" }),
        Inst::Shift { op, size, dst, amount } => {
            let n = match op {
                ShiftOp::Rol => "rol",
                ShiftOp::Ror => "ror",
                ShiftOp::Shl => "shl",
                ShiftOp::Shr => "shr",
                ShiftOp::Sar => "sar",
            };
            match amount {
                None => write!(s, "{n} {}, cl", dst.name(*size)),
                Some(k) => write!(s, "{n} {}, {k}", dst.name(*size)),
            }
        }
        Inst::Btc { size, dst, bit } => write!(s, "btc {}, {bit}", dst.name(*size)),
        Inst::Setcc { cc, dst } => write!(s, "set{} {}", cc.suffix(), dst.name(Size::B)),
        Inst::Cmov { cc, size, dst, src } => write!(s, "cmov{} {}, {}", cc.suffix(), dst.name(*size), rm(src, *size)),
        Inst::Push(r) => write!(s, "push {}", r.name(Size::Q)),
        Inst::Pop(r) => write!(s, "pop {}", r.name(Size::Q)),
        Inst::Leave => write!(s, "leave"),
        Inst::Ret => write!(s, "ret"),
        Inst::Ud2 => write!(s, "ud2"),
        Inst::Bswap { size, dst } => write!(s, "bswap {}", dst.name(*size)),
        Inst::Xchg { size, mem, reg } => write!(s, "xchg {}{}, {}", size.ptr_word(), m(mem), reg.name(*size)),
        Inst::LockXadd { size, mem, reg } => write!(s, "lock xadd {}{}, {}", size.ptr_word(), m(mem), reg.name(*size)),
        Inst::LockCmpxchg { size, mem, reg } => write!(s, "lock cmpxchg {}{}, {}", size.ptr_word(), m(mem), reg.name(*size)),
        Inst::Mfence => write!(s, "mfence"),
        Inst::Jmp(l) => write!(s, "jmp {}", label_name(*l)),
        Inst::Jcc(cc, l) => write!(s, "j{} {}", cc.suffix(), label_name(*l)),
        Inst::JmpR(r) => write!(s, "jmp {}", r.name(Size::Q)),
        Inst::CallSym(sym) => write!(s, "call {}", sym_name(*sym)),
        Inst::CallR(r) => write!(s, "call {}", r.name(Size::Q)),
        Inst::TailSym(sym) => write!(s, "jmp {}", sym_name(*sym)),
        Inst::TailR(r) => write!(s, "jmp {}", r.name(Size::Q)),
        // GNU as's spelling of the second prefix pair (it refuses a second
        // `data16`), so that the listing assembles to the same bytes.
        Inst::TlsGd { var, get_addr } => write!(s, "data16 lea rdi, [rip + {}@tlsgd]\n    .value 0x6666\n    rex64 call {}@PLT", sym_name(*var), sym_name(*get_addr)),
        Inst::SseMov { dst, src: XRm::X(x), .. } => write!(s, "movaps xmm{}, xmm{}", dst.0, x.0),
        Inst::SseMov { double, dst, src } => write!(s, "mov{} xmm{}, {}", sd(*double), dst.0, xrm(src, *double)),
        Inst::SseStore { double, dst, src } => write!(s, "mov{} {}{}, xmm{}", sd(*double), if *double { "QWORD PTR " } else { "DWORD PTR " }, m(dst), src.0),
        Inst::SseArith { op, double, dst, src } => {
            let n = match op {
                SseOp::Add => "add",
                SseOp::Mul => "mul",
                SseOp::Sub => "sub",
                SseOp::Div => "div",
                SseOp::Sqrt => "sqrt",
            };
            write!(s, "{n}{} xmm{}, {}", sd(*double), dst.0, xrm(src, *double))
        }
        Inst::Ucomis { double, a, b } => write!(s, "ucomi{} xmm{}, {}", sd(*double), a.0, xrm(b, *double)),
        Inst::CvtIntToFp { double, size, dst, src } => write!(s, "cvtsi2{} xmm{}, {}", sd(*double), dst.0, rm(src, *size)),
        Inst::CvtFpToInt { double, size, dst, src } => write!(s, "cvtt{}2si {}, {}", sd(*double), dst.name(*size), xrm(src, *double)),
        Inst::CvtFpToFp { to_double, dst, src } => write!(s, "{} xmm{}, {}", if *to_double { "cvtss2sd" } else { "cvtsd2ss" }, dst.0, xrm(src, !*to_double)),
        Inst::MovToXmm { size, dst, src } => write!(s, "{} xmm{}, {}", if *size == Size::Q { "movq" } else { "movd" }, dst.0, src.name(*size)),
        Inst::MovFromXmm { size, dst, src } => write!(s, "{} {}, xmm{}", if *size == Size::Q { "movq" } else { "movd" }, dst.name(*size), src.0),
        Inst::Xorps { dst, src } => write!(s, "xorps xmm{}, xmm{}", dst.0, src.0),
        Inst::VecMov { dst, src } => write!(s, "movups xmm{}, {}", dst.0, xrm128(src)),
        Inst::VecStore { dst, src } => write!(s, "movups XMMWORD PTR {}, xmm{}", m(dst), src.0),
        Inst::VecArith { op, dst, src } => write!(s, "{} xmm{}, {}", op.enc().2, dst.0, xrm128(src)),
        Inst::VecShift { op, dst, imm } => write!(s, "{} xmm{}, {imm}", op.enc().2, dst.0),
        Inst::Pshufd { dst, src, imm } => write!(s, "pshufd xmm{}, {}, {imm}", dst.0, xrm128(src)),
        Inst::Shufps { dst, src, imm } => write!(s, "shufps xmm{}, {}, {imm}", dst.0, xrm128(src)),
        Inst::Movlhps { dst, src } => write!(s, "movlhps xmm{}, xmm{}", dst.0, src.0),
        Inst::VecCmp { double, dst, src, pred } => write!(s, "{} xmm{}, {}, {pred}", if *double { "cmppd" } else { "cmpps" }, dst.0, xrm128(src)),
        Inst::Avx { op, dst, src1, src2 } => {
            let (_, _, _, two, name, (dw, sw)) = op.enc();
            let reg = |w: u16, r: u8| format!("{}mm{r}", if w == 256 { 'y' } else { 'x' });
            let rm = match src2 {
                XRm::X(x) => reg(sw, x.0),
                XRm::M(mm) => format!("{} PTR {}", if sw == 256 { "YMMWORD" } else { "XMMWORD" }, m(mm)),
            };
            if two {
                write!(s, "{name} {}, {rm}", reg(dw, dst.0))
            } else {
                write!(s, "{name} {}, {}, {rm}", reg(dw, dst.0), reg(dw, src1.0))
            }
        }
        Inst::AvxCmp { double, dst, src1, src2, pred } => {
            let rm = match src2 {
                XRm::X(x) => format!("ymm{}", x.0),
                XRm::M(mm) => format!("YMMWORD PTR {}", m(mm)),
            };
            write!(s, "{} ymm{}, ymm{}, {rm}, {pred}", if *double { "vcmppd" } else { "vcmpps" }, dst.0, src1.0)
        }
        Inst::AvxShift { op, dst, src, imm } => write!(s, "{} ymm{}, ymm{}, {imm}", op.enc().2, dst.0, src.0),
        Inst::AvxMov { dst, src } => match src {
            XRm::X(x) => write!(s, "vmovups ymm{}, ymm{}", dst.0, x.0),
            XRm::M(mm) => write!(s, "vmovups ymm{}, YMMWORD PTR {}", dst.0, m(mm)),
        },
        Inst::AvxStore { dst, src } => write!(s, "vmovups YMMWORD PTR {}, ymm{}", m(dst), src.0),
        Inst::AvxShufps { dst, src1, src2, imm } => write!(s, "vshufps ymm{}, ymm{}, ymm{}, {imm}", dst.0, src1.0, src2.0),
        Inst::AvxPermq { dst, src, imm } => write!(s, "vpermq ymm{}, ymm{}, {imm}", dst.0, src.0),
        Inst::AvxExtractHigh { dst, src } => write!(s, "vextracti128 xmm{}, ymm{}, 1", dst.0, src.0),
        Inst::AvxInsertHigh { dst, src1, src2 } => write!(s, "vinserti128 ymm{}, ymm{}, xmm{}, 1", dst.0, src1.0, src2.0),
        Inst::Vzeroupper => write!(s, "vzeroupper"),
        Inst::X87M { op, mem } => {
            let (_, _, name, ptr) = op.enc();
            write!(s, "{name} {ptr}{}", m(mem))
        }
        Inst::X87 { op, i } => {
            let (_, _, name, has_i) = op.enc();
            match op {
                _ if !has_i => write!(s, "{name}"),
                X87Op::Fucomi | X87Op::Fucomip | X87Op::Fcomip => write!(s, "{name} st, st({i})"),
                X87Op::FstpSt | X87Op::FldSt | X87Op::Fxch => write!(s, "{name} st({i})"),
                _ => write!(s, "{name} st({i}), st"),
            }
        }
        Inst::Blob(b) => {
            let lines: Vec<&str> = b.text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            write!(s, "; inline asm ({} bytes): {}", b.bytes.len(), lines.join(" | "))
        }
        Inst::Bind(l) => write!(s, "{}:", label_name(*l)),
    };
    s
}

impl fmt::Display for Inst {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_inst(self, &|s| format!("sym{}", s.0), &|l| format!(".L{}", l.0)))
    }
}

#[cfg(test)]
mod tests;

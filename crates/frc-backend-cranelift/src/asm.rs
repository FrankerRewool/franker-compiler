//! Inline `asm` with Cranelift (G11; docs/COMPAT_AUDIT.md §33).
//!
//! Cranelift cannot put foreign machine code inside a function, so every
//! `asm` statement becomes a small local function of its own, a
//! *trampoline* (`__frcc_asm.N`), built here around the template's machine
//! code (`frc_codegen::asm`, the same bytes franker-native uses). The
//! function holding the `asm` calls it with one argument: the address of a
//! block in its frame holding the operand values, eight bytes each, in
//! [`frc_ir::AsmData::args`] order. The trampoline
//!
//! 1. saves `rbx`, `r12`–`r15` and the block address in its frame;
//! 2. loads every operand register from the block (`rdi`, the block
//!    address, last);
//! 3. runs the template, whose `asm goto` labels are stubs after it;
//! 4. on every way out stores the register outputs and the flag outputs
//!    (0/1) to its frame and sets `eax` to the way out's number;
//! 5. stores each output, in its size, to the address the block holds for
//!    it (the output's stack slot in the caller), restores the registers
//!    and returns `eax` (the `asm goto` result).
//!
//! For the caller it is a call: Cranelift keeps nothing in caller-saved
//! registers across it, and the trampoline preserves the callee-saved
//! ones. Unlike franker-native, the template runs in a frame of its own: a
//! template that names `rsp` or `rbp` itself (to read the caller's frame)
//! would see the trampoline's and is refused (E0900, "use franker-native").
//! The trampolines have no unwind information (like the x87 helpers).

use frc_backend_native::x64::{Blob, Code, Cond, Gpr, Inst as X, Label, Mem, RelocKind, Rm, Size, Sym, XRm, Xmm, R12, R13, R14, R15, R8, RAX, RBP, RBX, RCX, RDI, RDX, RSP};
use frc_codegen::asm::{Snippet, SnippetTarget};
use frc_ir::{AsmData, AsmOperandKind as K, AsmReg};

/// A relocation of a trampoline: field offset, target symbol name (`true`:
/// thread-local), ELF type, addend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawReloc {
    pub(crate) offset: u64,
    pub(crate) name: String,
    pub(crate) tls: bool,
    pub(crate) r_type: u32,
    pub(crate) addend: i64,
}

const SAVED: [Gpr; 5] = [RBX, R12, R13, R14, R15];
/// rbp-relative home of the block address; the outputs follow below it.
const BLOCK_HOME: i32 = -48;

fn size_of(n: u32) -> Size {
    match n {
        1 => Size::B,
        2 => Size::W,
        4 => Size::D,
        _ => Size::Q,
    }
}

/// The x86 condition code `cc` (as in `setcc`, 0–15).
fn flag_cond(cc: u8) -> Cond {
    use Cond::*;
    [O, No, B, Ae, E, Ne, Be, A, S, Ns, P, Np, L, Ge, Le, G][usize::from(cc & 15)]
}

/// The trampoline of `a`, whose machine code is `s`.
pub(crate) fn trampoline(a: &AsmData, s: &Snippet) -> Result<(Vec<u8>, Vec<RawReloc>), String> {
    let mut c = Code::new();
    let mut v: Vec<X> = Vec::new();
    // The outputs kept in the frame: (operand, frame offset).
    let outs: Vec<(usize, i32)> = a
        .operands
        .iter()
        .enumerate()
        .filter(|(_, o)| o.output && o.kind != K::Mem)
        .enumerate()
        .map(|(j, (n, _))| (n, BLOCK_HOME - 8 * (j as i32 + 1)))
        .collect();
    // 1. Frame: rbp, the five callee-saved registers (rsp = rbp - 40, 8
    // mod 16), the block address and the outputs, rounded so that rsp is
    // 16-byte aligned again.
    let locals = 8 + 8 * outs.len() as i32;
    let sub = (40 + locals + 15) / 16 * 16 - 40;
    v.push(X::Push(RBP));
    v.push(X::MovRR { size: Size::Q, dst: RBP, src: RSP });
    for g in SAVED {
        v.push(X::Push(g));
    }
    v.push(X::AluRI { op: frc_backend_native::x64::AluOp::Sub, size: Size::Q, dst: RSP, imm: sub });
    v.push(X::MovMR { size: Size::Q, dst: Mem::base(RBP, BLOCK_HOME), src: RDI });
    // 2. Operand registers, the one that is rdi last.
    let mut loads: Vec<X> = Vec::new();
    let mut last: Option<X> = None;
    for (n, o) in a.operands.iter().enumerate() {
        let Some(arg) = o.arg else { continue };
        if o.output && o.kind != K::Mem {
            continue;
        }
        let m = Mem::base(RDI, 8 * arg as i32);
        let (load, dst) = match s.regs.get(n).copied().flatten() {
            Some(AsmReg::Gpr(g)) if o.kind == K::Mem => (X::MovRM { size: Size::Q, dst: Gpr(g), src: m }, Some(Gpr(g))),
            Some(AsmReg::Gpr(g)) => {
                let dst = Gpr(g);
                let l = match o.size {
                    1 => X::Movzx { from: Size::B, dst, src: Rm::M(m) },
                    2 => X::Movzx { from: Size::W, dst, src: Rm::M(m) },
                    4 => X::MovRM { size: Size::D, dst, src: m },
                    _ => X::MovRM { size: Size::Q, dst, src: m },
                };
                (l, Some(dst))
            }
            Some(AsmReg::Xmm(x)) => (X::SseMov { double: o.size == 8, dst: Xmm(x), src: XRm::M(m) }, None),
            None => continue,
        };
        if dst == Some(RDI) {
            last = Some(load);
        } else {
            loads.push(load);
        }
    }
    v.extend(loads);
    v.extend(last);
    // 3. The template; its relocations name symbols by index into `names`.
    let stubs: Vec<Label> = (0..a.labels).map(|_| c.new_label()).collect();
    let mut names: Vec<(String, bool)> = Vec::new();
    let mut relocs = Vec::new();
    let mut labels = Vec::new();
    for r in &s.relocs {
        match &r.target {
            SnippetTarget::Symbol { name, tls } => {
                let k = names.iter().position(|(n, _)| n == name).unwrap_or_else(|| {
                    names.push((name.clone(), *tls));
                    names.len() - 1
                });
                relocs.push((r.offset, Sym(k as u32), r.r_type, r.addend));
            }
            SnippetTarget::Label(n) => {
                let l = *stubs.get(*n as usize).ok_or_else(|| format!("inline asm: label {n} of {}", stubs.len()))?;
                labels.push((r.offset, l, r.addend));
            }
        }
    }
    v.push(X::Blob(Box::new(Blob { bytes: s.bytes.clone(), relocs, labels, text: s.text.clone(), align: s.align })));
    // 4. Outputs to the frame and the way out, on every way out.
    let join = c.new_label();
    for way in 0..=stubs.len() {
        if way > 0 {
            v.push(X::Bind(stubs[way - 1]));
        }
        for &(n, off) in &outs {
            match (a.operands[n].kind, s.regs.get(n).copied().flatten()) {
                (K::Gpr(_), Some(AsmReg::Gpr(g))) => v.push(X::MovMR { size: Size::Q, dst: Mem::base(RBP, off), src: Gpr(g) }),
                (K::Xmm(_), Some(AsmReg::Xmm(x))) => v.push(X::SseStore { double: true, dst: Mem::base(RBP, off), src: Xmm(x) }),
                _ => {}
            }
        }
        for &(n, off) in &outs {
            if let K::Flag(cc) = a.operands[n].kind {
                v.push(X::Setcc { cc: flag_cond(cc), dst: RAX });
                v.push(X::Movzx { from: Size::B, dst: RAX, src: Rm::R(RAX) });
                v.push(X::MovMR { size: Size::Q, dst: Mem::base(RBP, off), src: RAX });
            }
        }
        v.push(X::MovRI { size: Size::D, dst: RAX, imm: way as i64 });
        if way < stubs.len() {
            v.push(X::Jmp(join));
        }
    }
    v.push(X::Bind(join));
    // 5. Outputs to their places (rax holds the result).
    if !outs.is_empty() {
        v.push(X::MovRM { size: Size::Q, dst: RCX, src: Mem::base(RBP, BLOCK_HOME) });
    }
    for &(n, off) in &outs {
        let o = &a.operands[n];
        let arg = o.arg.ok_or("an asm output without a slot")?;
        v.push(X::MovRM { size: Size::Q, dst: RDX, src: Mem::base(RCX, 8 * arg as i32) });
        v.push(X::MovRM { size: Size::Q, dst: R8, src: Mem::base(RBP, off) });
        v.push(X::MovMR { size: size_of(o.size), dst: Mem::base(RDX, 0), src: R8 });
    }
    v.push(X::Lea { dst: RSP, mem: Mem::base(RBP, -40) });
    for g in SAVED.iter().rev() {
        v.push(X::Pop(*g));
    }
    v.push(X::Pop(RBP));
    v.push(X::Ret);
    c.assemble(&v, true);
    c.finish()?;
    let out = c
        .relocs
        .iter()
        .map(|r| {
            let RelocKind::Raw(r_type) = r.kind else { return Err(format!("inline asm trampoline: unexpected relocation {:?}", r.kind)) };
            let (name, tls) = names[r.sym.0 as usize].clone();
            Ok(RawReloc { offset: r.offset, name, tls, r_type, addend: r.addend })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok((c.bytes, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use frc_ir::{AsmClobbers, AsmOperand};

    #[test]
    fn trampoline_frame_and_operands() {
        // "=r"(out) : "r"(in), with `nop` as the template.
        let a = AsmData {
            template: "nop".into(),
            basic: false,
            operands: vec![
                AsmOperand { kind: K::Gpr(frc_ir::asm::GPR_ALL), output: true, early_clobber: false, size: 4, arg: Some(0) },
                AsmOperand { kind: K::Gpr(frc_ir::asm::GPR_ALL), output: false, early_clobber: false, size: 4, arg: Some(1) },
            ],
            args: vec![frc_ir::Value(0), frc_ir::Value(1)],
            clobbers: AsmClobbers::default(),
            labels: 0,
        };
        let regs = frc_ir::asm::allocate(&a.operands, &a.clobbers).unwrap();
        let s = Snippet { bytes: vec![0x90], relocs: Vec::new(), regs, uses_frame_registers: false, text: "nop".into(), align: 1 };
        let (bytes, relocs) = trampoline(&a, &s).unwrap();
        assert!(relocs.is_empty());
        // push rbp; mov rbp, rsp; push rbx … at the start, ret at the end,
        // the template's nop in between.
        assert_eq!(&bytes[..4], &[0x55, 0x48, 0x89, 0xE5]);
        assert_eq!(bytes.last(), Some(&0xC3));
        assert!(bytes.contains(&0x90));
        // The `int` output is stored in its own 4 bytes (`mov [rdx], r8d`),
        // never 8: the bytes after a temporary slot may be another object.
        assert!(bytes.windows(3).any(|w| w == [0x44, 0x89, 0x02]), "{bytes:02x?}");
        assert!(!bytes.windows(3).any(|w| w == [0x4C, 0x89, 0x02]), "{bytes:02x?}");
    }
}

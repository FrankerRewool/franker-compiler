//! Inline `asm` (G11; docs/NATIVE_BACKEND.md "Inline asm").
//!
//! The template's machine code comes from `frc_codegen::asm` (GNU as, one
//! run per module); this file puts it into the function. For the code
//! around it an `asm` is a call (`regalloc.rs` makes it a clobber point):
//! no value lives in a caller-saved or SSE register across it, so the
//! template may change any of those. Around the template:
//!
//! 1. the callee-saved registers the template may change (its clobbers and
//!    operand registers among `rbx`, `r12`–`r15`) are stored to the first
//!    five words of the function's *asm area* (an rbp-relative block of
//!    the frame);
//! 2. every operand value is stored to a word of the asm area (from
//!    wherever the allocator put it), then each operand register is loaded
//!    from there — so no load overwrites a value another operand still
//!    needs, whatever registers the values were in;
//! 3. the template's bytes, with its relocations, and its `asm goto`
//!    label references pointing at stubs right after it;
//! 4. on every way out (the fall-through, each stub) the register outputs
//!    are stored to their stack slots (rbp-relative: no register needed),
//!    the flag outputs as 0/1 (`setcc`), and `eax` gets the way out's
//!    number for the `switch` irgen put after an `asm goto`;
//! 5. the saved callee-saved registers are loaded back.
//!
//! The template runs in the function's own frame: `rsp` is 16-byte aligned
//! at it only by accident (gcc makes no promise either), there is no red
//! zone below `rsp` to protect (frcc never uses one), and `rbp` is the
//! frame pointer, which a template must not change (sema refuses an `rbp`
//! clobber, as gcc does).

use super::*;
use frc_codegen::asm::SnippetTarget;
use frc_ir::{AsmData, AsmOperandKind as K, AsmReg};

/// Words at the start of the asm area for the callee-saved registers.
pub(super) const SAVED_WORDS: usize = 5;

/// The callee-saved registers a template may change, by asm-area word.
const CALLEE_SAVED: [Gpr; SAVED_WORDS] = [RBX, R12, R13, R14, R15];

impl Em<'_> {
    fn asm_word(&self, k: usize) -> Mem {
        Mem::base(RBP, self.frame.asm_area + 8 * k as i32)
    }

    pub(super) fn asm_inst(&mut self, i: FInst, a: &AsmData, r: Option<Value>) -> Result<(), String> {
        let snippet = self.syms.asm.and_then(|s| s.get(self.fn_index, i)).ok_or("inline asm without machine code (frc_codegen::asm::assemble)")?;
        let regs = snippet.regs.clone();
        let (touched, _) = frc_ir::asm::touched(&regs, &a.clobbers);
        self.save_around(i);
        // 1. Callee-saved registers the template may change.
        let saved: Vec<(usize, Gpr)> = CALLEE_SAVED.iter().copied().enumerate().filter(|(_, g)| touched & (1 << g.0) != 0).collect();
        for &(k, g) in &saved {
            let m = self.asm_word(k);
            self.e(Inst::MovMR { size: Size::Q, dst: m, src: g });
        }
        // 2. Operand values to the area, then into their registers.
        for (k, &v) in a.args.iter().enumerate() {
            let m = self.asm_word(SAVED_WORDS + k);
            let src = self.msrc(v);
            self.do_move(Dst::M(m), src);
        }
        for (n, o) in a.operands.iter().enumerate() {
            let Some(arg) = o.arg else { continue };
            // A register or flag output's value is its slot's address: it
            // is stored there afterwards, nothing goes in.
            if o.output && o.kind != K::Mem {
                continue;
            }
            let m = self.asm_word(SAVED_WORDS + arg as usize);
            match regs[n] {
                // The address of a memory operand.
                Some(AsmReg::Gpr(g)) if o.kind == K::Mem => self.e(Inst::MovRM { size: Size::Q, dst: Gpr(g), src: m }),
                Some(AsmReg::Gpr(g)) => {
                    let dst = Gpr(g);
                    match o.size {
                        1 => self.e(Inst::Movzx { from: Size::B, dst, src: Rm::M(m) }),
                        2 => self.e(Inst::Movzx { from: Size::W, dst, src: Rm::M(m) }),
                        4 => self.e(Inst::MovRM { size: Size::D, dst, src: m }),
                        _ => self.e(Inst::MovRM { size: Size::Q, dst, src: m }),
                    }
                }
                Some(AsmReg::Xmm(x)) => self.e(Inst::SseMov { double: o.size == 8, dst: Xmm(x), src: XRm::M(m) }),
                None => {}
            }
        }
        // 3. The template.
        let stubs: Vec<Label> = (0..a.labels).map(|_| self.code.new_label()).collect();
        let mut relocs = Vec::with_capacity(snippet.relocs.len());
        let mut labels = Vec::new();
        for rel in &snippet.relocs {
            match &rel.target {
                SnippetTarget::Symbol { name, .. } => {
                    let sym = *self.syms.asm_syms.get(name).ok_or_else(|| format!("inline asm: no symbol for '{name}'"))?;
                    relocs.push((rel.offset, sym, rel.r_type, rel.addend));
                }
                SnippetTarget::Label(n) => {
                    let l = *stubs.get(*n as usize).ok_or_else(|| format!("inline asm: label {n} of {}", stubs.len()))?;
                    labels.push((rel.offset, l, rel.addend));
                }
            }
        }
        let blob = Blob { bytes: snippet.bytes.clone(), relocs, labels, text: snippet.text.clone(), align: snippet.align };
        self.e(Inst::Blob(Box::new(blob)));
        // 4. The outputs, on every way out.
        if stubs.is_empty() {
            self.asm_outputs(a, &regs)?;
        } else {
            let join = self.code.new_label();
            for way in 0..=stubs.len() {
                if way > 0 {
                    self.e(Inst::Bind(stubs[way - 1]));
                }
                self.asm_outputs(a, &regs)?;
                self.e(Inst::MovRI { size: Size::D, dst: RAX, imm: way as i64 });
                self.e(Inst::Jmp(join));
            }
            self.e(Inst::Bind(join));
        }
        // 5. Callee-saved registers back.
        for &(k, g) in &saved {
            let m = self.asm_word(k);
            self.e(Inst::MovRM { size: Size::Q, dst: g, src: m });
        }
        if let Some(d) = r.and_then(|r| self.mdst(r)) {
            self.parallel_move(vec![(d, MSrc::G(RAX))]);
        }
        self.restore_after(i);
        Ok(())
    }

    /// Store the register and flag outputs to their stack slots: the
    /// registers first (a flag output uses rax, which may be one of them).
    fn asm_outputs(&mut self, a: &AsmData, regs: &[Option<AsmReg>]) -> Result<(), String> {
        let slot = |em: &Self, n: usize| -> Result<Mem, String> {
            let v = a.arg(n).ok_or("an asm output without a slot")?;
            match em.loc(v) {
                Loc::Slot(s) => Ok(em.slot_mem(s, 0)),
                other => Err(format!("asm output {n} is not a stack slot address ({other:?})")),
            }
        };
        for (n, o) in a.operands.iter().enumerate() {
            if !o.output {
                continue;
            }
            match (o.kind, regs[n]) {
                (K::Gpr(_), Some(AsmReg::Gpr(g))) => {
                    let size = match o.size {
                        1 => Size::B,
                        2 => Size::W,
                        4 => Size::D,
                        _ => Size::Q,
                    };
                    let m = slot(self, n)?;
                    self.e(Inst::MovMR { size, dst: m, src: Gpr(g) });
                }
                (K::Xmm(_), Some(AsmReg::Xmm(x))) => {
                    let m = slot(self, n)?;
                    self.e(Inst::SseStore { double: o.size == 8, dst: m, src: Xmm(x) });
                }
                _ => {}
            }
        }
        for (n, o) in a.operands.iter().enumerate() {
            if let K::Flag(cc) = o.kind {
                let m = slot(self, n)?;
                self.e(Inst::Setcc { cc: flag_cond(cc), dst: RAX });
                self.e(Inst::Movzx { from: Size::B, dst: RAX, src: Rm::R(RAX) });
                let size = match o.size {
                    1 => Size::B,
                    2 => Size::W,
                    4 => Size::D,
                    _ => Size::Q,
                };
                self.e(Inst::MovMR { size, dst: m, src: RAX });
            }
        }
        Ok(())
    }
}

/// The x86 condition code `cc` (as in `setcc`, 0–15).
fn flag_cond(cc: u8) -> Cond {
    use Cond::*;
    [O, No, B, Ae, E, Ne, Be, A, S, Ns, P, Np, L, Ge, Le, G][usize::from(cc & 15)]
}

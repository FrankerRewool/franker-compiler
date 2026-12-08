//! Unwind information: DWARF call frame information (CFI) in `.eh_frame`.
//!
//! Every function gets a frame-pointer frame (`emit.rs`):
//!
//! ```text
//!     push rbp                 ; CFA = rsp+16, rbp at CFA-16
//!     mov  rbp, rsp            ; CFA = rbp+16
//!     push rbx / r12 … r15     ; each at CFA-24, CFA-32, …
//!     sub  rsp, N
//!     …
//!     lea  rsp, [rbp-8k]       ; an epilogue (left out when rsp is
//!     pop  r15 … rbx           ;   already there)
//!     pop  rbp                 ; CFA = rsp+8 (`leave` when nothing
//!     ret                      ;   else was pushed and rsp may differ)
//! ```
//!
//! A function has one epilogue per return, or one shared epilogue that its
//! other returns jump to (audit S1a). A tail call (audit S2) is an
//! epilogue followed by `jmp callee` instead of `ret`: the rows are the
//! same, with CFA = rsp+8 at the jump. A function without a frame (audit
//! S1b: no stack use, no calls but tail calls) has no prologue and no
//! epilogue: the CIE's row (CFA = rsp+8, return address at CFA-8) holds at
//! every instruction, and its FDE has no instructions.
//!
//! [`cfi_program`] derives the rows from the final instruction list (after
//! the peephole pass) and the byte offsets the assembler gave each
//! instruction, so the information is exact at every instruction boundary
//! (asynchronous unwind tables, as gcc emits by default): a signal handler,
//! a profiler or a debugger can unwind from any instruction, not only from
//! call sites. An epilogue in the middle of a function is bracketed by
//! `DW_CFA_remember_state` / `DW_CFA_restore_state`. Any other change of
//! `rsp` or `rbp` that the rows would not describe is an error, so a new
//! frame shape in the emitter cannot silently produce wrong unwind data.
//!
//! [`write_eh_frame`] lays out one CIE and one FDE per function, with
//! `pc_begin` relocated against the `.text` section symbol (as GNU `as`
//! does), so the object works in executables, PIEs and shared objects.

use crate::x64::{AluOp, Gpr, Inst, Mem, Reloc, RelocKind, Size, Sym, RBP, RSP};

const DW_CFA_ADVANCE_LOC: u8 = 0x40;
const DW_CFA_OFFSET: u8 = 0x80;
const DW_CFA_RESTORE: u8 = 0xC0;
const DW_CFA_ADVANCE_LOC1: u8 = 0x02;
const DW_CFA_ADVANCE_LOC2: u8 = 0x03;
const DW_CFA_ADVANCE_LOC4: u8 = 0x04;
const DW_CFA_REMEMBER_STATE: u8 = 0x0A;
const DW_CFA_RESTORE_STATE: u8 = 0x0B;
const DW_CFA_DEF_CFA: u8 = 0x0C;
const DW_CFA_DEF_CFA_REGISTER: u8 = 0x0D;
const DW_CFA_DEF_CFA_OFFSET: u8 = 0x0E;
const DW_CFA_NOP: u8 = 0x00;

/// DWARF register number of the return address column (x86-64 psABI).
const DWARF_RA: u8 = 16;
const DWARF_RSP: u8 = 7;
/// Data alignment factor of the CIE: offsets are multiples of -8.
const DATA_ALIGN: i64 = -8;

/// DWARF register number of a general-purpose register (x86-64 psABI:
/// rax rdx rcx rbx rsi rdi rbp rsp r8 … r15).
pub fn dwarf_reg(r: Gpr) -> u8 {
    const MAP: [u8; 16] = [0, 2, 1, 3, 7, 6, 4, 5, 8, 9, 10, 11, 12, 13, 14, 15];
    MAP[r.0 as usize & 15]
}

fn uleb(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn sleb(out: &mut Vec<u8>, mut v: i64) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        let done = (v == 0 && b & 0x40 == 0) || (v == -1 && b & 0x40 != 0);
        if done {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// How the canonical frame address (the value of `rsp` before the `call`
/// that entered the function) is computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cfa {
    Rsp(i64),
    Rbp(i64),
}

#[derive(Debug, Clone)]
struct State {
    cfa: Cfa,
    /// `CFA - rsp`, when known (it is not after `sub rsp, N` in an rbp
    /// frame; the epilogue's `lea`/`mov` makes it known again).
    rsp_below: Option<i64>,
    /// `CFA - rbp` once `rbp` is the frame pointer.
    rbp_below: Option<i64>,
}

struct Writer {
    out: Vec<u8>,
    loc: usize,
}

impl Writer {
    fn advance(&mut self, to: usize) {
        let d = to - self.loc;
        if d == 0 {
            return;
        }
        if d < 0x40 {
            self.out.push(DW_CFA_ADVANCE_LOC | d as u8);
        } else if d <= 0xFF {
            self.out.push(DW_CFA_ADVANCE_LOC1);
            self.out.push(d as u8);
        } else if d <= 0xFFFF {
            self.out.push(DW_CFA_ADVANCE_LOC2);
            self.out.extend_from_slice(&(d as u16).to_le_bytes());
        } else {
            self.out.push(DW_CFA_ADVANCE_LOC4);
            self.out.extend_from_slice(&(d as u32).to_le_bytes());
        }
        self.loc = to;
    }

    fn def_cfa(&mut self, cfa: Cfa) {
        let (reg, off) = match cfa {
            Cfa::Rsp(o) => (DWARF_RSP, o),
            Cfa::Rbp(o) => (dwarf_reg(RBP), o),
        };
        self.out.push(DW_CFA_DEF_CFA);
        uleb(&mut self.out, u64::from(reg));
        uleb(&mut self.out, off as u64);
    }

    fn def_cfa_offset(&mut self, off: i64) {
        self.out.push(DW_CFA_DEF_CFA_OFFSET);
        uleb(&mut self.out, off as u64);
    }

    fn offset(&mut self, r: Gpr, below_cfa: i64) {
        self.out.push(DW_CFA_OFFSET | dwarf_reg(r));
        uleb(&mut self.out, (below_cfa / -DATA_ALIGN) as u64);
    }

    fn restore(&mut self, r: Gpr) {
        self.out.push(DW_CFA_RESTORE | dwarf_reg(r));
    }
}

/// Instructions that write `rsp` other than `push`/`pop`/`call`/`ret`.
fn writes_rsp(i: &Inst) -> bool {
    match i {
        Inst::MovRR { dst, .. }
        | Inst::MovRM { dst, .. }
        | Inst::MovRI { dst, .. }
        | Inst::Lea { dst, .. }
        | Inst::AluRR { dst, .. }
        | Inst::AluRM { dst, .. }
        | Inst::AluRI { dst, .. }
        | Inst::Movzx { dst, .. }
        | Inst::Movsx { dst, .. }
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
        | Inst::MovFromXmm { dst, .. } => *dst == RSP,
        _ => false,
    }
}

/// Instructions that write `rbp` other than `push`/`pop`.
fn writes_rbp(i: &Inst) -> bool {
    match i {
        Inst::MovRM { dst, .. }
        | Inst::MovRI { dst, .. }
        | Inst::Lea { dst, .. }
        | Inst::AluRR { dst, .. }
        | Inst::AluRM { dst, .. }
        | Inst::AluRI { dst, .. }
        | Inst::Movzx { dst, .. }
        | Inst::Movsx { dst, .. }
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
        | Inst::MovFromXmm { dst, .. } => *dst == RBP,
        Inst::MovRR { dst, src, .. } => *dst == RBP && *src != RSP,
        _ => false,
    }
}

/// The CFA instructions of one function's FDE. `offsets[k]` is the byte
/// offset of `insts[k]`; `offsets[insts.len()]` is the end of the code.
pub fn cfi_program(insts: &[Inst], offsets: &[usize]) -> Result<Vec<u8>, String> {
    debug_assert_eq!(offsets.len(), insts.len() + 1);
    let mut w = Writer { out: Vec::new(), loc: 0 };
    let mut st = State { cfa: Cfa::Rsp(8), rsp_below: Some(8), rbp_below: None };
    // The state of the function body, saved before the first epilogue
    // changes it and restored after its `ret`.
    let mut body: Option<State> = None;
    let mut in_epilogue = false;
    let last_real = insts.iter().rposition(|n| !matches!(n, Inst::Bind(_))).unwrap_or(0);
    let err = |k: usize, what: &str| format!("unwind information: {what} (instruction {k}: {:?})", insts[k]);
    for (k, i) in insts.iter().enumerate() {
        let end = offsets[k + 1];
        match i {
            Inst::Push(r) => {
                let below = st.rsp_below.ok_or_else(|| err(k, "push with an unknown stack depth"))? + 8;
                st.rsp_below = Some(below);
                w.advance(end);
                if let Cfa::Rsp(_) = st.cfa {
                    st.cfa = Cfa::Rsp(below);
                    w.def_cfa_offset(below);
                }
                w.offset(*r, below);
            }
            Inst::MovRR { size: Size::Q, dst, src } if *dst == RBP && *src == RSP => {
                let Cfa::Rsp(o) = st.cfa else { return Err(err(k, "frame pointer set twice")) };
                st.cfa = Cfa::Rbp(o);
                st.rbp_below = Some(o);
                w.advance(end);
                w.out.push(DW_CFA_DEF_CFA_REGISTER);
                uleb(&mut w.out, u64::from(dwarf_reg(RBP)));
            }
            Inst::MovRR { size: Size::Q, dst, src } if *dst == RSP && *src == RBP => {
                let b = st.rbp_below.ok_or_else(|| err(k, "rsp restored without a frame pointer"))?;
                st.rsp_below = Some(b);
            }
            Inst::Lea { dst, mem: Mem::Base { base, disp } } if *dst == RSP && *base == RBP => {
                let b = st.rbp_below.ok_or_else(|| err(k, "rsp restored without a frame pointer"))?;
                st.rsp_below = Some(b - i64::from(*disp));
            }
            Inst::AluRI { op: AluOp::Sub | AluOp::Add, size: Size::Q, dst, .. } | Inst::AluRR { op: AluOp::Sub, size: Size::Q, dst, .. } if *dst == RSP => {
                // Allocates the frame below the frame pointer (the register
                // form: `alloca`): the CFA does not depend on rsp any more.
                if !matches!(st.cfa, Cfa::Rbp(_)) {
                    return Err(err(k, "rsp adjusted without a frame pointer"));
                }
                st.rsp_below = None;
            }
            Inst::Pop(_) | Inst::Leave => {
                // `leave` is `mov rsp, rbp; pop rbp` (audit S1a).
                let r = match i {
                    Inst::Pop(r) => r,
                    _ => {
                        let b = st.rbp_below.ok_or_else(|| err(k, "leave without a frame pointer"))?;
                        st.rsp_below = Some(b);
                        &RBP
                    }
                };
                let below = st.rsp_below.ok_or_else(|| err(k, "pop with an unknown stack depth"))?;
                w.advance(end);
                if !in_epilogue {
                    // The first change of an epilogue. Code follows its
                    // `ret` unless it is the last one: keep the body's rows.
                    in_epilogue = true;
                    let ret = insts[k..].iter().position(|n| matches!(n, Inst::Ret | Inst::TailSym(_) | Inst::TailR(_))).map(|j| k + j);
                    if ret.is_none_or(|j| j < last_real) {
                        body = Some(st.clone());
                        w.out.push(DW_CFA_REMEMBER_STATE);
                    }
                }
                st.rsp_below = Some(below - 8);
                if *r == RBP {
                    st.cfa = Cfa::Rsp(below - 8);
                    st.rbp_below = None;
                    w.def_cfa(st.cfa);
                } else if let Cfa::Rsp(_) = st.cfa {
                    st.cfa = Cfa::Rsp(below - 8);
                    w.def_cfa_offset(below - 8);
                }
                w.restore(*r);
            }
            Inst::Ret | Inst::TailSym(_) | Inst::TailR(_) => {
                // A tail call (audit S2) leaves like a return.
                if st.cfa != Cfa::Rsp(8) {
                    return Err(err(k, "return with the frame still set up"));
                }
                in_epilogue = false;
                if k < last_real {
                    match body.take() {
                        Some(saved) => {
                            w.advance(end);
                            w.out.push(DW_CFA_RESTORE_STATE);
                            st = saved;
                        }
                        // A function without a frame (audit S1b): nothing
                        // was set up, so the rows after the return are the
                        // ones before it.
                        None if st.rsp_below == Some(8) && st.rbp_below.is_none() => {}
                        None => return Err(err(k, "return without an epilogue")),
                    }
                }
            }
            other => {
                if writes_rsp(other) {
                    return Err(err(k, "rsp changed in a way the unwind rows do not describe"));
                }
                if writes_rbp(other) {
                    return Err(err(k, "rbp changed in a way the unwind rows do not describe"));
                }
            }
        }
    }
    Ok(w.out)
}

/// One function's entry in `.eh_frame`.
#[derive(Debug)]
pub struct Fde {
    /// Offset of the function in `.text`.
    pub start: u64,
    /// For a function in another section (GNU `section`): its own symbol,
    /// which the FDE then refers to (with `start` 0).
    pub base: Option<Sym>,
    pub len: u64,
    pub program: Vec<u8>,
}

fn pad8(out: &mut Vec<u8>, entry_start: usize) {
    while (out.len() - entry_start) % 8 != 0 {
        out.push(DW_CFA_NOP);
    }
}

/// Lay out `.eh_frame`: one CIE, then the FDEs. Returns the bytes and the
/// relocations of the `pc_begin` fields (against `text`, the `.text`
/// section symbol, with the function's offset as addend).
pub fn write_eh_frame(fdes: &[Fde], text: Sym) -> (Vec<u8>, Vec<Reloc>) {
    let mut out = Vec::new();
    let mut relocs = Vec::new();
    if fdes.is_empty() {
        return (out, relocs);
    }
    // CIE.
    out.extend_from_slice(&[0; 4]); // length, patched below
    out.extend_from_slice(&0u32.to_le_bytes()); // CIE id
    out.push(1); // version
    out.extend_from_slice(b"zR\0");
    uleb(&mut out, 1); // code alignment factor
    sleb(&mut out, DATA_ALIGN);
    uleb(&mut out, u64::from(DWARF_RA));
    uleb(&mut out, 1); // augmentation data length
    out.push(0x1B); // FDE pointer encoding: DW_EH_PE_pcrel | DW_EH_PE_sdata4
    // Initial rows: CFA = rsp+8, return address at CFA-8.
    out.push(DW_CFA_DEF_CFA);
    uleb(&mut out, u64::from(DWARF_RSP));
    uleb(&mut out, 8);
    out.push(DW_CFA_OFFSET | DWARF_RA);
    uleb(&mut out, 1);
    pad8(&mut out, 0);
    let len = out.len() as u32 - 4;
    out[0..4].copy_from_slice(&len.to_le_bytes());
    for f in fdes {
        let start = out.len();
        out.extend_from_slice(&[0; 4]); // length
        let cie_ptr = out.len() as u32; // distance back to the CIE at 0
        out.extend_from_slice(&cie_ptr.to_le_bytes());
        relocs.push(Reloc { offset: out.len() as u64, sym: f.base.unwrap_or(text), kind: RelocKind::Pc32, addend: if f.base.is_some() { 0 } else { f.start as i64 } });
        out.extend_from_slice(&0i32.to_le_bytes()); // pc_begin
        out.extend_from_slice(&(f.len as u32).to_le_bytes()); // pc_range
        uleb(&mut out, 0); // augmentation data length
        out.extend_from_slice(&f.program);
        pad8(&mut out, start);
        let len = (out.len() - start - 4) as u32;
        out[start..start + 4].copy_from_slice(&len.to_le_bytes());
    }
    (out, relocs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::x64::{Code, R12, RAX, RBX};

    fn program(insts: &[Inst]) -> Result<Vec<u8>, String> {
        let mut c = Code::new();
        c.assemble(insts, true);
        cfi_program(insts, &c.inst_offsets)
    }

    #[test]
    fn leb128() {
        let mut v = Vec::new();
        uleb(&mut v, 624_485);
        assert_eq!(v, [0xE5, 0x8E, 0x26]);
        v.clear();
        sleb(&mut v, -8);
        assert_eq!(v, [0x78]);
        v.clear();
        sleb(&mut v, -123_456);
        assert_eq!(v, [0xC0, 0xBB, 0x78]);
        v.clear();
        sleb(&mut v, 64);
        assert_eq!(v, [0xC0, 0x00]);
    }

    #[test]
    fn dwarf_register_numbers() {
        assert_eq!(dwarf_reg(RAX), 0);
        assert_eq!(dwarf_reg(RBX), 3);
        assert_eq!(dwarf_reg(RBP), 6);
        assert_eq!(dwarf_reg(RSP), 7);
        assert_eq!(dwarf_reg(R12), 12);
    }

    /// The rows GNU `as` produces for the same prologue and epilogue with
    /// `.cfi_*` directives in the places gcc puts them.
    #[test]
    fn prologue_and_epilogue_rows() {
        let insts = [
            Inst::Push(RBP),                                               // 1 byte
            Inst::MovRR { size: Size::Q, dst: RBP, src: RSP },             // 3
            Inst::Push(RBX),                                               // 1
            Inst::AluRI { op: AluOp::Sub, size: Size::Q, dst: RSP, imm: 8 }, // 4
            Inst::Lea { dst: RSP, mem: Mem::base(RBP, -8) },               // 4
            Inst::Pop(RBX),                                                // 1
            Inst::Pop(RBP),                                                // 1
            Inst::Ret,
        ];
        let p = program(&insts).unwrap();
        #[rustfmt::skip]
        let want = [
            0x41, 0x0E, 16, 0x86, 2,     // at 1: CFA = rsp+16; rbp at CFA-16
            0x43, 0x0D, 6,               // at 4: CFA = rbp+16
            0x41, 0x83, 3,               // at 5: rbx at CFA-24
            0x49, 0xC3,                  // at 14: rbx restored (no remember: last ret)
            0x41, 0x0C, 7, 8, 0xC6,      // at 15: CFA = rsp+8; rbp restored
        ];
        assert_eq!(p, want);
    }

    #[test]
    fn mid_function_epilogue_is_bracketed() {
        let l = crate::x64::Label(0);
        let mut c = Code::new();
        let _ = c.new_label();
        let insts = [
            Inst::Push(RBP),
            Inst::MovRR { size: Size::Q, dst: RBP, src: RSP },
            Inst::Jcc(crate::x64::Cond::E, l),
            Inst::MovRR { size: Size::Q, dst: RSP, src: RBP },
            Inst::Pop(RBP),
            Inst::Ret,
            Inst::Bind(l),
            Inst::MovRR { size: Size::Q, dst: RSP, src: RBP },
            Inst::Pop(RBP),
            Inst::Ret,
        ];
        c.assemble(&insts, true);
        let p = cfi_program(&insts, &c.inst_offsets).unwrap();
        // jcc is short: pop rbp ends at 10: remember; CFA = rsp+8; restore rbp;
        // after ret (11): restore_state; second pop rbp (ends at 15).
        assert!(p.windows(2).any(|w| w == [0x46, DW_CFA_REMEMBER_STATE]), "{p:x?}");
        assert!(p.windows(2).any(|w| w == [0x41, DW_CFA_RESTORE_STATE]), "{p:x?}");
        assert_eq!(p.iter().filter(|&&b| b == DW_CFA_REMEMBER_STATE).count(), 1);
        assert_eq!(p.iter().filter(|&&b| b == DW_CFA_RESTORE_STATE).count(), 1);
    }

    /// `leave` (audit S1a) gives the rows of `mov rsp, rbp; pop rbp`, also
    /// after `sub rsp` (it restores rsp from rbp), in the middle of a
    /// function and at its end.
    #[test]
    fn leave_restores_the_frame() {
        let l = crate::x64::Label(0);
        let mut c = Code::new();
        let _ = c.new_label();
        let insts = [
            Inst::Push(RBP),                                                  // ends at 1
            Inst::MovRR { size: Size::Q, dst: RBP, src: RSP },                // 4
            Inst::AluRI { op: AluOp::Sub, size: Size::Q, dst: RSP, imm: 16 }, // 8
            Inst::Jcc(crate::x64::Cond::E, l),                               // 10
            Inst::Leave,                                                      // 11
            Inst::Ret,                                                        // 12
            Inst::Bind(l),
            Inst::Leave,                                                      // 13
            Inst::Ret,
        ];
        c.assemble(&insts, true);
        let p = cfi_program(&insts, &c.inst_offsets).unwrap();
        #[rustfmt::skip]
        let want = [
            0x41, 0x0E, 16, 0x86, 2,     // at 1: CFA = rsp+16; rbp at CFA-16
            0x43, 0x0D, 6,               // at 4: CFA = rbp+16
            0x47, DW_CFA_REMEMBER_STATE, // at 11: the first leave
            0x0C, 7, 8, 0xC6,            //   CFA = rsp+8; rbp restored
            0x41, DW_CFA_RESTORE_STATE,  // at 12: after its ret
            0x41, 0x0C, 7, 8, 0xC6,      // at 13: the second leave
        ];
        assert_eq!(p, want, "{p:x?}");
    }

    /// Audit S2: a tail call ends an epilogue as `ret` does, in the middle
    /// of a function and at its end.
    #[test]
    fn tail_calls_end_an_epilogue() {
        let l = crate::x64::Label(0);
        let mut c = Code::new();
        let _ = c.new_label();
        let insts = [
            Inst::Push(RBP),                                   // ends at 1
            Inst::MovRR { size: Size::Q, dst: RBP, src: RSP }, // 4
            Inst::Push(crate::x64::RBX),                       // 5
            Inst::Jcc(crate::x64::Cond::E, l),                // 7
            Inst::Pop(crate::x64::RBX),                        // 8
            Inst::Pop(RBP),                                    // 9
            Inst::TailSym(Sym(0)),                             // 14
            Inst::Bind(l),
            Inst::Pop(crate::x64::RBX), // 15
            Inst::Pop(RBP),             // 16
            Inst::TailR(crate::x64::R11),
        ];
        c.assemble(&insts, true);
        let p = cfi_program(&insts, &c.inst_offsets).unwrap();
        #[rustfmt::skip]
        let want = [
            0x41, 0x0E, 16, 0x86, 2,           // at 1: CFA = rsp+16; rbp at CFA-16
            0x43, 0x0D, 6,                     // at 4: CFA = rbp+16
            0x41, 0x83, 3,                     // at 5: rbx at CFA-24
            0x43, DW_CFA_REMEMBER_STATE, 0xC3, // at 8: the first epilogue; rbx restored
            0x41, 0x0C, 7, 8, 0xC6,            // at 9: CFA = rsp+8; rbp restored
            0x45, DW_CFA_RESTORE_STATE,        // at 14: after `jmp sym0`
            0x41, 0xC3,                        // at 15: the second epilogue
            0x41, 0x0C, 7, 8, 0xC6,            // at 16
        ];
        assert_eq!(p, want, "{p:x?}");
        // A tail call with the frame still set up is an error.
        assert!(program(&[Inst::Push(RBP), Inst::MovRR { size: Size::Q, dst: RBP, src: RSP }, Inst::TailSym(Sym(0))]).is_err());
    }

    #[test]
    fn a_function_without_a_frame_keeps_the_initial_row() {
        // Audit S1b: returns and tail jumps anywhere, nothing pushed: the
        // CIE's row holds throughout, the FDE has no instructions.
        let mut c = Code::new();
        let l = c.new_label();
        let insts = [
            Inst::AluRR { op: AluOp::Add, size: Size::Q, dst: RAX, src: crate::x64::RDI },
            Inst::Jcc(crate::x64::Cond::E, l),
            Inst::Ret,
            Inst::Bind(l),
            Inst::TailSym(Sym(0)),
            Inst::TailR(crate::x64::R11),
            Inst::Ret,
        ];
        c.assemble(&insts, true);
        assert_eq!(cfi_program(&insts, &c.inst_offsets).unwrap(), Vec::<u8>::new());
        // A return after a push is not one without a frame.
        assert!(program(&[Inst::Push(RBX), Inst::Ret, Inst::Ret]).is_err());
    }

    #[test]
    fn unknown_stack_changes_are_rejected() {
        let base = [Inst::Push(RBP), Inst::MovRR { size: Size::Q, dst: RBP, src: RSP }];
        for bad in [
            Inst::AluRI { op: AluOp::And, size: Size::Q, dst: RSP, imm: -16 },
            Inst::MovRR { size: Size::Q, dst: RSP, src: RAX },
            Inst::MovRR { size: Size::Q, dst: RBP, src: RAX },
            Inst::Lea { dst: RBP, mem: Mem::base(RSP, 8) },
        ] {
            let mut insts = base.to_vec();
            insts.push(bad.clone());
            assert!(program(&insts).is_err(), "{bad:?} accepted");
        }
        // A push before the frame pointer is fine; after `sub rsp` it is not
        // (the depth is unknown).
        let insts = [
            Inst::Push(RBP),
            Inst::MovRR { size: Size::Q, dst: RBP, src: RSP },
            Inst::AluRI { op: AluOp::Sub, size: Size::Q, dst: RSP, imm: 16 },
            Inst::Push(RBX),
        ];
        assert!(program(&insts).is_err());
        // Returning with the frame still set up.
        assert!(program(&[Inst::Push(RBP), Inst::Ret]).is_err());
    }

    #[test]
    fn eh_frame_layout() {
        let fdes = [Fde { start: 0, base: None, len: 16, program: vec![0x41, 0x0E, 16] }, Fde { start: 16, base: None, len: 300, program: vec![] }];
        let (bytes, relocs) = write_eh_frame(&fdes, Sym(0));
        // CIE: 4 + 20 bytes (padded to 8), FDEs aligned to 8.
        let cie_len = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!((cie_len + 4) % 8, 0);
        let fde1 = cie_len + 4;
        let fde1_len = u32::from_le_bytes(bytes[fde1..fde1 + 4].try_into().unwrap()) as usize;
        assert_eq!((fde1_len + 4) % 8, 0);
        // CIE pointer: distance from the field back to offset 0.
        assert_eq!(u32::from_le_bytes(bytes[fde1 + 4..fde1 + 8].try_into().unwrap()) as usize, fde1 + 4);
        assert_eq!(relocs.len(), 2);
        assert_eq!(relocs[0].offset as usize, fde1 + 8);
        assert_eq!(relocs[1].addend, 16);
        assert_eq!(u32::from_le_bytes(bytes[fde1 + 12..fde1 + 16].try_into().unwrap()), 16);
        assert_eq!(bytes.len() % 8, 0);
    }
}

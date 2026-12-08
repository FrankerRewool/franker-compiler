//! Inline `asm` in FIR (docs/FIR.md "Inline assembly"; docs/COMPAT_AUDIT.md
//! §33, step G11).
//!
//! An [`AsmData`] carries gcc's template after semantic analysis (the only
//! `%` sequences of an extended template are `%%`, `%=` and `%` + optional
//! operand code + operand number), the operands with the places semantic
//! analysis decided, and what the template clobbers. [`allocate`] gives the
//! register operands their registers; irgen calls it to report an `asm`
//! whose operands do not fit, and both backends use its answer, so they
//! agree with each other and with the error.

use crate::Value;

/// General-purpose register encodings (`rax` = 0 … `r15` = 15).
pub const RSP: u8 = 4;
pub const RBP: u8 = 5;
/// The general-purpose registers an operand may get: all but `rsp` and
/// `rbp` (the frame pointer).
pub const GPR_ALL: u16 = 0xffff & !(1 << RSP) & !(1 << RBP);
/// The registers a SysV call may change: `rax rcx rdx rsi rdi r8`–`r11`.
pub const GPR_CALLER_SAVED: u16 = 0x0fc7;
/// The order registers are handed out: the caller-saved ones first (no
/// save in the prologue), then `rbx`, `r12`–`r15`.
const GPR_ORDER: [u8; 14] = [0, 1, 2, 6, 7, 8, 9, 10, 11, 3, 12, 13, 14, 15];

/// gcc's message when the operands do not fit in the registers left.
pub const IMPOSSIBLE: &str = "'asm' operand has impossible constraints or there are not enough registers";

/// An inline `asm` statement.
#[derive(Debug, Clone, PartialEq)]
pub struct AsmData {
    pub template: String,
    /// Basic `asm`: the template verbatim (no `%` sequences, no operands).
    pub basic: bool,
    /// The operands in gcc's numbering: outputs, inputs, then the inputs
    /// of the `+` outputs (the labels follow them in the template's
    /// numbering, but are not operands here).
    pub operands: Vec<AsmOperand>,
    /// The values of the operands that have one, in operand order (see
    /// [`AsmOperand::arg`]).
    pub args: Vec<Value>,
    pub clobbers: AsmClobbers,
    /// Number of `asm goto` labels (the result says which was taken).
    pub labels: u32,
}

impl AsmData {
    /// The value of operand `n`, if it has one.
    pub fn arg(&self, n: usize) -> Option<Value> {
        self.operands[n].arg.map(|a| self.args[a as usize])
    }

    /// The operand that owns the register of operand `n` (itself, or the
    /// output a tied input shares).
    pub fn owner(&self, n: usize) -> usize {
        match self.operands[n].kind {
            AsmOperandKind::Tied(k) => k as usize,
            _ => n,
        }
    }
}

/// One operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AsmOperand {
    pub kind: AsmOperandKind,
    pub output: bool,
    /// `&`: written before every input is read (its register is no
    /// input's).
    pub early_clobber: bool,
    /// The operand's size in bytes: what `%N` prints (`%al`, `%eax`, …)
    /// and `%z` spells.
    pub size: u32,
    /// The index of its value in [`AsmData::args`]:
    /// * an output: the address where its register (or flag, as 0 or 1 in
    ///   `size` bytes) is stored after the template — a stack slot (irgen
    ///   copies it to the real place); a memory output: the memory's
    ///   address, in a register during the template;
    /// * a register input: the value (any type; it is moved into the
    ///   register class of the operand); a memory input: the address;
    /// * a tied input: the value to put in the output's register first,
    ///   none when that output is memory (irgen stored the value there);
    /// * an immediate: none.
    pub arg: Option<u32>,
}

/// Where an operand is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AsmOperandKind {
    /// A general-purpose register from this set (bit n: encoding n).
    Gpr(u16),
    /// An SSE register from this set (bit n: `xmmN`).
    Xmm(u16),
    /// Memory at an address held in a general-purpose register (`(%reg)`).
    Mem,
    /// An immediate (`$v`).
    Imm(i64),
    /// A flag output: the x86 condition code (as in `setcc`).
    Flag(u8),
    /// An input in the place of output N.
    Tied(u32),
}

/// What the template changes besides its outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AsmClobbers {
    pub gpr: u16,
    pub xmm: u16,
    pub memory: bool,
    pub cc: bool,
}

/// A register given to an operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AsmReg {
    Gpr(u8),
    Xmm(u8),
}

/// The register of every operand: a register operand's register; the
/// register holding a memory operand's address; for a tied input, its
/// output's register (`None` when that output is memory); `None` for
/// immediates and flags.
///
/// The rules: no operand gets a clobbered register (nor `rsp`/`rbp`);
/// inputs, memory addresses, early-clobber outputs and outputs that have a
/// tied input each get a register of their own; any other output gets a
/// free register or, when none is left, the register of a register input
/// (gcc allows that: the template reads its inputs before it writes such
/// an output), never two outputs the same. Caller-saved registers are
/// handed out first. Deterministic.
pub fn allocate(ops: &[AsmOperand], clobbers: &AsmClobbers) -> Result<Vec<Option<AsmReg>>, String> {
    struct Need {
        op: usize,
        xmm: bool,
        mask: u16,
        shareable: bool,
        input: bool,
    }
    let tied: Vec<usize> = ops.iter().filter_map(|o| if let AsmOperandKind::Tied(k) = o.kind { Some(k as usize) } else { None }).collect();
    let mut needs = Vec::new();
    for (n, o) in ops.iter().enumerate() {
        let (xmm, mask) = match o.kind {
            AsmOperandKind::Gpr(m) => (false, m & GPR_ALL & !clobbers.gpr),
            AsmOperandKind::Xmm(m) => (true, m & !clobbers.xmm),
            AsmOperandKind::Mem => (false, GPR_ALL & !clobbers.gpr),
            _ => continue,
        };
        if mask == 0 {
            return Err(IMPOSSIBLE.to_string());
        }
        let register = matches!(o.kind, AsmOperandKind::Gpr(_) | AsmOperandKind::Xmm(_));
        let shareable = o.output && register && !o.early_clobber && !tied.contains(&n);
        needs.push(Need { op: n, xmm, mask, shareable, input: !o.output && register });
    }
    needs.sort_by_key(|n| (n.shareable, n.mask.count_ones(), n.op));
    let mut regs: Vec<Option<AsmReg>> = vec![None; ops.len()];
    let (mut used_g, mut used_x) = (0u16, 0u16);
    let (mut input_g, mut input_x) = (0u16, 0u16);
    let (mut shared_g, mut shared_x) = (0u16, 0u16);
    let pick = |free: u16, xmm: bool| -> Option<u8> {
        if xmm {
            (0..16u8).find(|&r| free & (1 << r) != 0)
        } else {
            GPR_ORDER.iter().copied().find(|&r| free & (1 << r) != 0)
        }
    };
    for n in &needs {
        let (used, input, shared) = if n.xmm { (&mut used_x, &mut input_x, &mut shared_x) } else { (&mut used_g, &mut input_g, &mut shared_g) };
        let r = match pick(n.mask & !*used, n.xmm) {
            Some(r) => {
                *used |= 1 << r;
                if n.input {
                    *input |= 1 << r;
                }
                r
            }
            None if n.shareable => match pick(n.mask & *input & !*shared, n.xmm) {
                Some(r) => {
                    *shared |= 1 << r;
                    r
                }
                None => return Err(IMPOSSIBLE.to_string()),
            },
            None => return Err(IMPOSSIBLE.to_string()),
        };
        regs[n.op] = Some(if n.xmm { AsmReg::Xmm(r) } else { AsmReg::Gpr(r) });
    }
    for (n, o) in ops.iter().enumerate() {
        if let AsmOperandKind::Tied(k) = o.kind {
            regs[n] = regs.get(k as usize).copied().flatten();
        }
    }
    Ok(regs)
}

/// The registers an `asm` with these operand registers may change, for the
/// code around it: its clobbers and every register it names (inputs are
/// loaded into theirs just before the template).
pub fn touched(regs: &[Option<AsmReg>], clobbers: &AsmClobbers) -> (u16, u16) {
    let (mut g, mut x) = (clobbers.gpr, clobbers.xmm);
    for r in regs.iter().flatten() {
        match *r {
            AsmReg::Gpr(r) => g |= 1 << r,
            AsmReg::Xmm(r) => x |= 1 << r,
        }
    }
    (g, x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(kind: AsmOperandKind, output: bool) -> AsmOperand {
        AsmOperand { kind, output, early_clobber: false, size: 4, arg: Some(0) }
    }

    #[test]
    fn fixed_and_free_registers() {
        // cpuid: "=a" "=b" "=c" "=d" : "0" "2".
        let ops = [
            op(AsmOperandKind::Gpr(1), true),
            op(AsmOperandKind::Gpr(1 << 3), true),
            op(AsmOperandKind::Gpr(1 << 1), true),
            op(AsmOperandKind::Gpr(1 << 2), true),
            op(AsmOperandKind::Tied(0), false),
            op(AsmOperandKind::Tied(2), false),
        ];
        let r = allocate(&ops, &AsmClobbers::default()).unwrap();
        assert_eq!(r, vec![Some(AsmReg::Gpr(0)), Some(AsmReg::Gpr(3)), Some(AsmReg::Gpr(1)), Some(AsmReg::Gpr(2)), Some(AsmReg::Gpr(0)), Some(AsmReg::Gpr(1))]);
        // "=r" : "r" with rax clobbered: caller-saved first, no rax.
        let ops = [op(AsmOperandKind::Gpr(GPR_ALL), true), op(AsmOperandKind::Gpr(GPR_ALL), false)];
        let r = allocate(&ops, &AsmClobbers { gpr: 1, ..AsmClobbers::default() }).unwrap();
        assert_eq!(r, vec![Some(AsmReg::Gpr(2)), Some(AsmReg::Gpr(1))]);
    }

    #[test]
    fn outputs_share_input_registers_only_when_needed() {
        // 14 inputs take every register; a plain output shares one, an
        // early-clobber output cannot.
        let mut ops: Vec<AsmOperand> = (0..14).map(|_| op(AsmOperandKind::Gpr(GPR_ALL), false)).collect();
        ops.insert(0, op(AsmOperandKind::Gpr(GPR_ALL), true));
        let r = allocate(&ops, &AsmClobbers::default()).unwrap();
        assert!(r[1..].contains(&r[0]));
        ops[0].early_clobber = true;
        assert_eq!(allocate(&ops, &AsmClobbers::default()), Err(IMPOSSIBLE.to_string()));
        // Every register clobbered.
        let ops = [op(AsmOperandKind::Gpr(1 << 3), true)];
        assert!(allocate(&ops, &AsmClobbers { gpr: 1 << 3, ..AsmClobbers::default() }).is_err());
    }

    #[test]
    fn memory_and_xmm() {
        let ops = [op(AsmOperandKind::Mem, true), op(AsmOperandKind::Xmm(0xffff), false), op(AsmOperandKind::Imm(3), false)];
        let r = allocate(&ops, &AsmClobbers { xmm: 1, ..AsmClobbers::default() }).unwrap();
        assert_eq!(r, vec![Some(AsmReg::Gpr(0)), Some(AsmReg::Xmm(1)), None]);
        assert_eq!(touched(&r, &AsmClobbers::default()), (1, 2));
    }
}

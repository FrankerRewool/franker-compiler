//! Peephole optimization of the instruction list of one function, before
//! it is encoded.
//!
//! Every rule is local and keeps the meaning of the code exactly:
//!
//! * `mov r, r` (64-bit) is removed. The 32-bit form is kept: it clears
//!   the upper half of the register.
//! * A `jmp` to the label bound right after it (possibly behind other
//!   labels) is removed.
//! * `jcc A; jmp B; A:` becomes `jncc B; A:`.
//! * A `jmp` or `jcc` to a label followed only by `jmp C` goes to `C`
//!   directly (jump threading; cycles are left alone).
//! * A load from a spill slot right after a store of the same register
//!   width to it reads the stored register instead (or is removed when it
//!   reloads the same register); a second load of a spill slot right after
//!   a first one copies the first register. Only spill slots: they hold
//!   compiler temporaries, while an access to a C object may be `volatile`
//!   (the instruction list does not say so) and must stay.
//! * `mov r, 0` becomes `xor r32, r32` when no later instruction reads the
//!   flags before they are set again (the flags are traced forward to the
//!   next instruction that sets or clobbers them; a label stops the trace
//!   conservatively).
//! * `cmp r, 0` becomes `test r, r` (same flags for every condition, one
//!   byte shorter), and disappears after an `and`/`or`/`xor` that computed
//!   `r` (those set the flags exactly as the compare would), or after an
//!   `add`/`sub` that computed `r` when every instruction reading those
//!   flags tests only the zero, sign or parity flag (the carry and
//!   overflow flags differ).
//! * `xorps x, x` goes in front of an instruction that writes only the low
//!   lane of `x` without reading `x` (`cvtsi2sd`/`ss`, `cvtss2sd`/`cvtsd2ss`
//!   and `sqrtss`/`sqrtsd` from another register or memory): those keep
//!   the upper bits and so wait for the last write of `x` — a dependency
//!   on a value the result does not need, which can serialize the
//!   iterations of a loop (gcc does the same).
//! * `mov a, b` is removed when an identical `mov a, b` came before it in
//!   straight-line code and neither register was written since (e.g. the
//!   shift count copied into `cl` again for every shift by the same
//!   amount). So is the 64-bit `mov b, a` after a 64-bit `mov a, b` (the
//!   pair `call; mov r, rax; mov rax, r`): both registers already hold
//!   the same 64 bits. A 32-bit move on either side is not a no-op (it
//!   clears the upper half), so that pair stays. An instruction whose
//!   register writes are not known exactly, a call, a label or an
//!   unconditional jump forgets every such copy.
//! * Reuse of reloads (docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md R4a; only
//!   with [`run_with`]'s `reloads`): a register that holds what a load of
//!   a spill slot would give (it was loaded from the slot, stored to it
//!   with a 64-bit store, or copied from such a register) and was not
//!   written since makes a later load of that slot unneeded: the load is
//!   removed when it loads that register, or becomes a register copy. A
//!   store of such a register to its slot is removed (the slot already
//!   holds it). The knowledge flows through straight-line code: past a
//!   conditional branch (on the fall-through path) and past a label nothing
//!   refers to (only the code before it reaches it); a label something
//!   jumps to (a jump-table entry included), an unconditional jump, a call,
//!   and an instruction whose register writes are not listed exactly forget
//!   all of it. A store into the frame forgets the slots it overlaps; a
//!   store with an `rbp` index, or `rsp`-based, or a `push`, forgets
//!   everything. A store through any other register cannot write a spill
//!   slot: no spill slot's address is ever taken, and the allocator already
//!   keeps a spilled value in its slot across any such store.

use crate::x64::{AluOp, Cond, Gpr, Inst, Label, Mem, Size, X87Op, RAX, RBP, RDX, RSP};
use std::collections::{HashMap, HashSet};

/// What the rules did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub removed_moves: usize,
    pub removed_jumps: usize,
    pub inverted_branches: usize,
    pub threaded_jumps: usize,
    pub forwarded_loads: usize,
    pub zero_idioms: usize,
    pub removed_copies: usize,
    pub removed_compares: usize,
    pub broken_dependencies: usize,
    pub reused_reloads: usize,
    pub removed_stores: usize,
}

/// Run every rule until nothing changes. `spills` is the range
/// `[low, high)` of `rbp` displacements of the function's spill slots.
/// Reloads are not reused (see [`run_with`]).
pub fn run(insts: Vec<Inst>, spills: (i32, i32)) -> (Vec<Inst>, Stats) {
    run_with(insts, spills, None)
}

/// [`run`], and with `reloads` the reuse of reloads too (module comment);
/// `reloads` holds the labels that something outside the list jumps to
/// (the entries of the function's jump tables).
pub fn run_with(mut insts: Vec<Inst>, spills: (i32, i32), reloads: Option<&HashSet<Label>>) -> (Vec<Inst>, Stats) {
    let mut stats = Stats::default();
    loop {
        let before = stats;
        thread_jumps(&mut insts, &mut stats);
        insts = local(insts, spills, &mut stats);
        if let Some(external) = reloads {
            insts = reused_reloads(insts, spills, external, &mut stats);
        }
        insts = repeated_copies(insts, &mut stats);
        insts = compares_with_zero(insts, &mut stats);
        if stats == before {
            let insts = break_false_dependencies(insts, &mut stats);
            return (insts, stats);
        }
    }
}

/// Is `m` (an 8-byte or smaller access at it) a spill slot?
fn is_spill(m: &Mem, (low, high): (i32, i32)) -> bool {
    matches!(m, Mem::Base { base, disp } if *base == RBP && *disp >= low && *disp < high)
}

/// Is `l` bound at position `from` or by a run of `Bind`s starting there?
fn bound_at(insts: &[Inst], from: usize, l: Label) -> bool {
    insts[from..].iter().take_while(|i| matches!(i, Inst::Bind(_))).any(|i| *i == Inst::Bind(l))
}

fn local(insts: Vec<Inst>, spills: (i32, i32), stats: &mut Stats) -> Vec<Inst> {
    let mut out: Vec<Inst> = Vec::with_capacity(insts.len());
    let mut k = 0;
    while k < insts.len() {
        let i = &insts[k];
        match i {
            Inst::MovRR { size: Size::Q, dst, src } if dst == src => {
                stats.removed_moves += 1;
                k += 1;
                continue;
            }
            Inst::Jmp(l) if bound_at(&insts, k + 1, *l) => {
                stats.removed_jumps += 1;
                k += 1;
                continue;
            }
            Inst::Jcc(cc, a) => {
                if let Some(Inst::Jmp(b)) = insts.get(k + 1) {
                    if bound_at(&insts, k + 2, *a) && a != b {
                        out.push(Inst::Jcc(cc.invert(), *b));
                        stats.inverted_branches += 1;
                        k += 2;
                        continue;
                    }
                }
            }
            Inst::MovRM { size, dst, src } if matches!(size, Size::Q | Size::D) && is_spill(src, spills) => {
                match out.last() {
                    // Store then load of the same address and width.
                    Some(Inst::MovMR { size: s2, dst: m2, src: r }) if s2 == size && m2 == src => {
                        stats.forwarded_loads += 1;
                        if r != dst {
                            out.push(Inst::MovRR { size: *size, dst: *dst, src: *r });
                        }
                        k += 1;
                        continue;
                    }
                    // Load then load of the same address and width.
                    // (A spill slot is addressed through rbp, which no
                    // load overwrites.)
                    Some(Inst::MovRM { size: s2, dst: r, src: m2 }) if s2 == size && m2 == src => {
                        stats.forwarded_loads += 1;
                        let r = *r;
                        if r != *dst {
                            out.push(Inst::MovRR { size: *size, dst: *dst, src: r });
                        }
                        k += 1;
                        continue;
                    }
                    _ => {}
                }
            }
            Inst::MovRI { size, dst, imm: 0 } if matches!(size, Size::Q | Size::D) && flags_dead_after(&insts, k + 1) => {
                out.push(Inst::AluRR { op: AluOp::Xor, size: Size::D, dst: *dst, src: *dst });
                stats.zero_idioms += 1;
                k += 1;
                continue;
            }
            _ => {}
        }
        out.push(i.clone());
        k += 1;
    }
    out
}

/// `xorps x, x` in front of a write of the low lane of `x` that does not
/// read `x` (module comment).
fn break_false_dependencies(insts: Vec<Inst>, stats: &mut Stats) -> Vec<Inst> {
    use crate::x64::{SseOp, XRm};
    let mut out: Vec<Inst> = Vec::with_capacity(insts.len());
    for i in insts {
        let dst = match &i {
            Inst::CvtIntToFp { dst, .. } => Some(*dst),
            Inst::CvtFpToFp { dst, src, .. } | Inst::SseArith { op: SseOp::Sqrt, dst, src, .. } if *src != XRm::X(*dst) => Some(*dst),
            _ => None,
        };
        if let Some(x) = dst {
            out.push(Inst::Xorps { dst: x, src: x });
            stats.broken_dependencies += 1;
        }
        out.push(i);
    }
    out
}

/// `cmp r, 0` → `test r, r`, or nothing after an instruction that set the
/// flags from `r` the same way (module comment).
fn compares_with_zero(insts: Vec<Inst>, stats: &mut Stats) -> Vec<Inst> {
    let mut out: Vec<Inst> = Vec::with_capacity(insts.len());
    for k in 0..insts.len() {
        let Inst::AluRI { op: AluOp::Cmp, size, dst: r, imm: 0 } = insts[k] else {
            out.push(insts[k].clone());
            continue;
        };
        let computed = match out.last() {
            Some(Inst::AluRR { op, size: s, dst, .. } | Inst::AluRI { op, size: s, dst, .. } | Inst::AluRM { op, size: s, dst, .. }) if *dst == r && *s == size => Some(*op),
            _ => None,
        };
        let redundant = match computed {
            Some(AluOp::And | AluOp::Or | AluOp::Xor) => true,
            Some(AluOp::Add | AluOp::Sub) => zero_sign_readers_only(&insts, k + 1, true),
            _ => false,
        };
        if redundant {
            stats.removed_compares += 1;
            continue;
        }
        out.push(Inst::Test { size, a: r, b: r });
    }
    out
}

/// Do the instructions from `from` on that read the current flags (up to
/// the next instruction that sets them) test only ZF, SF or PF? A
/// conditional branch's target is checked as well (`follow`, one level);
/// an unconditional jump on the way answers no. A label does not stop the
/// walk: other paths join there, but on this one the flags are still
/// these (every block starts with a label, so the instruction after a
/// branch is usually one; audit R8).
fn zero_sign_readers_only(insts: &[Inst], from: usize, follow: bool) -> bool {
    let ok = |cc: Cond| matches!(cc, Cond::E | Cond::Ne | Cond::S | Cond::Ns | Cond::P | Cond::Np);
    for i in &insts[from..] {
        match i {
            Inst::Jcc(cc, l) => {
                if !ok(*cc) || !follow {
                    return false;
                }
                let Some(t) = insts.iter().position(|x| *x == Inst::Bind(*l)) else { return false };
                if !zero_sign_readers_only(insts, t + 1, false) {
                    return false;
                }
            }
            Inst::Setcc { cc, .. } | Inst::Cmov { cc, .. } => {
                if !ok(*cc) {
                    return false;
                }
            }
            // (Inline asm (G11) may read any flag; `adc`/`sbb` read CF,
            // audit R3b.)
            Inst::Jmp(_) | Inst::JmpR(_) | Inst::Blob(_) => return false,
            Inst::AluRR { op: AluOp::Adc | AluOp::Sbb, .. } | Inst::AluRM { op: AluOp::Adc | AluOp::Sbb, .. } | Inst::AluRI { op: AluOp::Adc | AluOp::Sbb, .. } | Inst::AluMI { op: AluOp::Adc | AluOp::Sbb, .. } | Inst::AluMR { op: AluOp::Adc | AluOp::Sbb, .. } => return false,
            Inst::AluRR { .. }
            | Inst::AluRM { .. }
            | Inst::AluRI { .. }
            | Inst::AluMI { .. }
            | Inst::AluMR { .. }
            | Inst::Test { .. }
            | Inst::Imul { .. }
            | Inst::ImulI { .. }
            | Inst::Neg { .. }
            | Inst::Div { .. }
            | Inst::MulWide { .. }
            | Inst::LockXadd { .. }
            | Inst::LockCmpxchg { .. }
            | Inst::Ucomis { .. }
            | Inst::X87 { op: X87Op::Fucomi | X87Op::Fucomip | X87Op::Fcomip, .. }
            | Inst::CallSym(_)
            | Inst::CallR(_)
            | Inst::TlsGd { .. }
            | Inst::Ret
            | Inst::TailSym(_)
            | Inst::TailR(_)
            | Inst::Ud2 => return true,
            _ => {}
        }
    }
    true
}

/// The general-purpose registers `i` writes; `None` when that is not known
/// exactly (calls, anything not listed), which forgets everything.
fn gpr_writes(i: &Inst) -> Option<Vec<Gpr>> {
    Some(match i {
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
        | Inst::MovFromXmm { dst, .. } => vec![*dst],
        Inst::Div { .. } | Inst::MulWide { .. } | Inst::SignExtendAx { .. } => vec![RAX, RDX],
        Inst::Push(_) => vec![RSP],
        Inst::Pop(r) => vec![*r, RSP],
        Inst::Leave => vec![RBP, RSP],
        // Memory, flags and vector registers only.
        Inst::MovMR { .. }
        | Inst::MovMI { .. }
        | Inst::AluMI { .. }
        | Inst::AluMR { .. }
        | Inst::Test { .. }
        | Inst::Jcc(..)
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
        | Inst::X87 { .. } => Vec::new(),
        _ => return None,
    })
}

/// What an instruction stores to memory, for [`reused_reloads`].
enum Stored {
    Nothing,
    /// `width` bytes at `[rbp + disp]`.
    Frame { disp: i32, width: i32 },
    /// Somewhere in the frame, or not known.
    Unknown,
}

fn width(size: Size) -> i32 {
    match size {
        Size::B => 1,
        Size::W => 2,
        Size::D => 4,
        Size::Q => 8,
    }
}

/// The memory `i` writes. Asked only of instructions whose register writes
/// [`gpr_writes`] knows exactly (the others forget everything anyway).
fn stored(i: &Inst) -> Stored {
    let (m, w) = match i {
        Inst::MovMR { size, dst, .. } | Inst::MovMI { size, dst, .. } => (dst, width(*size)),
        Inst::AluMI { op, size, dst, .. } | Inst::AluMR { op, size, dst, .. } => {
            if *op == AluOp::Cmp {
                return Stored::Nothing;
            }
            (dst, width(*size))
        }
        Inst::SseStore { double, dst, .. } => (dst, if *double { 8 } else { 4 }),
        Inst::VecStore { dst, .. } => (dst, 16),
        Inst::AvxStore { dst, .. } => (dst, 32),
        // (Loads too: x87 code is rare, and 16 bytes cover the widest.)
        Inst::X87M { mem, .. } => (mem, 16),
        Inst::Push(_) => return Stored::Unknown,
        _ => return Stored::Nothing,
    };
    match *m {
        Mem::Base { base, disp } if base == RBP => Stored::Frame { disp, width: w },
        Mem::Base { base, .. } if base == RSP => Stored::Unknown,
        Mem::Index { base, index, .. } if base == RBP || base == RSP || index == RBP => Stored::Unknown,
        // Through a pointer: never a spill slot. A spill slot's address is
        // never taken, and the allocator already keeps a spilled value in
        // its slot across any such store.
        _ => Stored::Nothing,
    }
}

/// Reuse of reloads (docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md R4a; module
/// comment). `external`: labels something outside the list refers to.
fn reused_reloads(insts: Vec<Inst>, spills: (i32, i32), external: &HashSet<Label>, stats: &mut Stats) -> Vec<Inst> {
    // Labels that something refers to: other paths may join there.
    let mut referenced = external.clone();
    for i in &insts {
        match i {
            Inst::Jmp(l) | Inst::Jcc(_, l) | Inst::Lea { mem: Mem::RipLabel(l), .. } => {
                referenced.insert(*l);
            }
            Inst::Blob(b) => referenced.extend(b.labels.iter().map(|&(_, l, _)| l)),
            _ => {}
        }
    }
    // (r, disp, size): `r` holds what `mov r, [rbp + disp]` of that size
    // gives (for `Size::D` the low half, zero-extended).
    let mut known: Vec<(Gpr, i32, Size)> = Vec::new();
    let mut out: Vec<Inst> = Vec::with_capacity(insts.len());
    for mut i in insts {
        if let Inst::Bind(l) = i {
            if referenced.contains(&l) {
                known.clear();
            }
            out.push(i);
            continue;
        }
        if let Inst::MovRM { size, dst, src: src @ Mem::Base { disp, .. } } = i {
            if matches!(size, Size::Q | Size::D) && is_spill(&src, spills) {
                if known.contains(&(dst, disp, size)) {
                    stats.reused_reloads += 1;
                    continue;
                }
                // A 64-bit register serves either width: `mov r32, r32`
                // gives the low half zero-extended, as the 32-bit load does.
                if let Some(&(r, ..)) = known.iter().find(|&&(_, d, s)| d == disp && (s == size || s == Size::Q)) {
                    stats.reused_reloads += 1;
                    i = Inst::MovRR { size, dst, src: r };
                }
            }
        }
        // A store of what the slot already holds. (A 32-bit store needs
        // only the low half; a 64-bit one all of it.)
        if let Inst::MovMR { size, dst: dst @ Mem::Base { disp, .. }, src } = i {
            if matches!(size, Size::Q | Size::D) && is_spill(&dst, spills) && known.iter().any(|&(r, d, s)| r == src && d == disp && (s == Size::Q || size == Size::D)) {
                stats.removed_stores += 1;
                continue;
            }
        }
        // What the instruction makes known, from the state before it.
        let gained: Vec<(Gpr, i32, Size)> = match i {
            Inst::MovRM { size: size @ (Size::Q | Size::D), dst, src: src @ Mem::Base { disp, .. } } if is_spill(&src, spills) => vec![(dst, disp, size)],
            Inst::MovRR { size: Size::Q, dst, src } => known.iter().filter(|k| k.0 == src).map(|&(_, d, s)| (dst, d, s)).collect(),
            Inst::MovRR { size: Size::D, dst, src } => known.iter().filter(|k| k.0 == src).map(|&(_, d, _)| (dst, d, Size::D)).collect(),
            Inst::MovMR { size: Size::Q, dst: dst @ Mem::Base { disp, .. }, src } if is_spill(&dst, spills) => vec![(src, disp, Size::Q)],
            _ => Vec::new(),
        };
        match gpr_writes(&i) {
            Some(w) if !w.contains(&RBP) => known.retain(|(r, ..)| !w.contains(r)),
            _ => known.clear(),
        }
        match stored(&i) {
            Stored::Nothing => {}
            Stored::Frame { disp, width } => {
                let (disp, width) = (i64::from(disp), i64::from(width));
                known.retain(|&(_, d, _)| i64::from(d) >= disp + width || i64::from(d) + 8 <= disp);
            }
            Stored::Unknown => known.clear(),
        }
        for k in gained {
            if k.0 != RSP && k.0 != RBP && !known.contains(&k) {
                known.push(k);
            }
        }
        out.push(i);
    }
    out
}

/// Remove a register copy that repeats one made before in straight-line
/// code when neither register changed since, and a 64-bit copy back in
/// the other direction (docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md S3a).
fn repeated_copies(insts: Vec<Inst>, stats: &mut Stats) -> Vec<Inst> {
    let mut out: Vec<Inst> = Vec::with_capacity(insts.len());
    // Copies in effect: (dst, src, size). For `Size::Q` both registers
    // hold the same 64 bits; for `Size::D`, `dst` holds `src`'s low half
    // zero-extended.
    let mut known: Vec<(Gpr, Gpr, Size)> = Vec::new();
    for i in insts {
        if let Inst::MovRR { size, dst, src } = i {
            let same = known.contains(&(dst, src, size)) || (size == Size::Q && known.contains(&(src, dst, Size::Q)));
            if dst != src && same {
                stats.removed_copies += 1;
                continue;
            }
        }
        match gpr_writes(&i) {
            Some(w) => known.retain(|(d, s, _)| !w.contains(d) && !w.contains(s)),
            None => known.clear(),
        }
        if let Inst::MovRR { size, dst, src } = i {
            if dst != src {
                known.push((dst, src, size));
            }
        }
        out.push(i);
    }
    out
}

/// Are the flags dead from position `from` on: does an instruction that
/// sets (or clobbers) them come before any that reads them? The walk
/// follows the fall-through path past labels: other paths joining there
/// do not make the flags live here, only a reader after the label does
/// (and then they are live on that path too). This matters before the
/// shared epilogue (audit S1a), which starts with a label.
fn flags_dead_after(insts: &[Inst], from: usize) -> bool {
    for i in &insts[from..] {
        match i {
            // Read the flags.
            Inst::Jcc(..) | Inst::Setcc { .. } | Inst::Cmov { .. } => return false,
            // Inline asm (G11) may read them.
            Inst::Blob(_) => return false,
            // Add and subtract with carry read CF (audit R3b).
            Inst::AluRR { op: AluOp::Adc | AluOp::Sbb, .. } | Inst::AluRM { op: AluOp::Adc | AluOp::Sbb, .. } | Inst::AluRI { op: AluOp::Adc | AluOp::Sbb, .. } | Inst::AluMI { op: AluOp::Adc | AluOp::Sbb, .. } | Inst::AluMR { op: AluOp::Adc | AluOp::Sbb, .. } => return false,
            // Set or clobber the flags without reading them.
            Inst::AluRR { .. }
            | Inst::AluRM { .. }
            | Inst::AluRI { .. }
            | Inst::AluMI { .. }
            | Inst::AluMR { .. }
            | Inst::Test { .. }
            | Inst::Imul { .. }
            | Inst::ImulI { .. }
            | Inst::Neg { .. }
            | Inst::Div { .. }
            | Inst::MulWide { .. }
            | Inst::LockXadd { .. }
            | Inst::LockCmpxchg { .. }
            | Inst::Ucomis { .. }
            | Inst::X87 { op: X87Op::Fucomi | X87Op::Fucomip | X87Op::Fcomip, .. }
            | Inst::CallSym(_)
            | Inst::CallR(_)
            | Inst::TlsGd { .. }
            | Inst::Ret
            | Inst::TailSym(_)
            | Inst::TailR(_)
            | Inst::Jmp(_)
            | Inst::JmpR(_)
            | Inst::Ud2 => return true,
            // Shifts by an immediate set the flags only for a non-zero
            // count, `btc` sets only CF: neither is a reliable writer.
            _ => {}
        }
    }
    true
}

/// Redirect jumps to labels that are immediately followed by an
/// unconditional jump.
fn thread_jumps(insts: &mut [Inst], stats: &mut Stats) {
    // Label -> the label its code jumps to right away.
    let mut forward: HashMap<Label, Label> = HashMap::new();
    for k in 0..insts.len() {
        if let Inst::Bind(l) = insts[k] {
            let next = insts[k + 1..].iter().find(|i| !matches!(i, Inst::Bind(_)));
            if let Some(Inst::Jmp(t)) = next {
                if *t != l {
                    forward.insert(l, *t);
                }
            }
        }
    }
    if forward.is_empty() {
        return;
    }
    let resolve = |mut l: Label| {
        // Follow the chain; stop at cycles.
        for _ in 0..forward.len() {
            match forward.get(&l) {
                Some(&n) if n != l => l = n,
                _ => break,
            }
        }
        l
    };
    for i in insts.iter_mut() {
        match i {
            Inst::Jmp(l) | Inst::Jcc(_, l) => {
                let r = resolve(*l);
                if r != *l {
                    *l = r;
                    stats.threaded_jumps += 1;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::x64::{Cond, R8, R9, RAX, RBX, RCX, RDI, RDX, RSI};
    use crate::x64::RBP;

    fn l(n: u32) -> Label {
        Label(n)
    }

    const SPILLS: (i32, i32) = (-64, -32);

    #[test]
    fn rules_apply_and_keep_meaning() {
        let m = Mem::base(RBP, -40);
        let (out, st) = run(
            vec![
            Inst::MovRR { size: Size::Q, dst: RAX, src: RAX },
            Inst::MovRR { size: Size::D, dst: RCX, src: RCX }, // zero-extends: kept
            Inst::MovMR { size: Size::Q, dst: m, src: RSI },
            Inst::MovRM { size: Size::Q, dst: RDX, src: m }, // -> mov rdx, rsi
            Inst::MovRM { size: Size::Q, dst: RAX, src: Mem::base(RAX, 0) },
            Inst::MovRM { size: Size::Q, dst: RCX, src: Mem::base(RAX, 0) }, // not a spill slot: kept
            Inst::Jcc(Cond::E, l(1)),
            Inst::Jmp(l(2)),
            Inst::Bind(l(1)),
            Inst::Jmp(l(3)),
            Inst::Bind(l(3)),
            Inst::Ret,
            Inst::Bind(l(2)),
            Inst::Ret,
            ],
            SPILLS,
        );
        assert_eq!(
            out,
            vec![
                Inst::MovRR { size: Size::D, dst: RCX, src: RCX },
                Inst::MovMR { size: Size::Q, dst: m, src: RSI },
                Inst::MovRR { size: Size::Q, dst: RDX, src: RSI },
                Inst::MovRM { size: Size::Q, dst: RAX, src: Mem::base(RAX, 0) },
                Inst::MovRM { size: Size::Q, dst: RCX, src: Mem::base(RAX, 0) },
                Inst::Jcc(Cond::Ne, l(2)),
                Inst::Bind(l(1)),
                Inst::Bind(l(3)),
                Inst::Ret,
                Inst::Bind(l(2)),
                Inst::Ret,
            ]
        );
        assert_eq!((st.removed_moves, st.forwarded_loads, st.inverted_branches), (1, 1, 1));
        assert!(st.removed_jumps >= 1);
    }

    #[test]
    fn repeated_copies_go_only_while_both_registers_are_unchanged() {
        let (out, st) = run(
            vec![
                Inst::MovRR { size: Size::Q, dst: RCX, src: RBX },
                Inst::Shift { op: crate::x64::ShiftOp::Shr, size: Size::Q, dst: RSI, amount: None },
                Inst::MovRR { size: Size::Q, dst: RCX, src: RBX }, // removed: rcx, rbx unchanged
                Inst::Shift { op: crate::x64::ShiftOp::Shr, size: Size::Q, dst: RDX, amount: None },
                Inst::MovRR { size: Size::D, dst: RCX, src: RBX }, // other width: kept
                Inst::AluRI { op: AluOp::Add, size: Size::Q, dst: RBX, imm: 1 },
                Inst::MovRR { size: Size::D, dst: RCX, src: RBX }, // rbx changed: kept
                Inst::Bind(l(0)),
                Inst::MovRR { size: Size::D, dst: RCX, src: RBX }, // after a label: kept
                Inst::CallSym(crate::x64::Sym(0)),
                Inst::MovRR { size: Size::D, dst: RCX, src: RBX }, // after a call: kept
                Inst::Div { signed: false, size: Size::Q, src: crate::x64::Rm::R(RSI) },
                Inst::MovRR { size: Size::Q, dst: RAX, src: RCX },
                Inst::Div { signed: false, size: Size::Q, src: crate::x64::Rm::R(RSI) },
                Inst::MovRR { size: Size::Q, dst: RAX, src: RCX }, // div wrote rax: kept
                Inst::Ret,
            ],
            SPILLS,
        );
        assert_eq!(st.removed_copies, 1);
        assert_eq!(out.iter().filter(|i| matches!(i, Inst::MovRR { .. })).count(), 7, "{out:?}");
    }

    /// S3a: `mov a, b; mov b, a` with 64-bit moves loses the second move;
    /// a 32-bit move on either side clears an upper half, so it stays.
    #[test]
    fn copy_back_goes_only_for_64_bit_pairs() {
        let mov = |size, dst, src| Inst::MovRR { size, dst, src };
        let (out, st) = run(
            vec![
                Inst::CallSym(crate::x64::Sym(0)),
                mov(Size::Q, RBX, RAX),
                mov(Size::Q, RAX, RBX), // removed: rax == rbx
                Inst::AluRI { op: AluOp::Add, size: Size::Q, dst: RDI, imm: 1 },
                mov(Size::Q, RAX, RBX), // removed: rdi is neither register
                mov(Size::Q, RSI, RDX),
                Inst::AluRI { op: AluOp::Add, size: Size::Q, dst: RSI, imm: 1 },
                mov(Size::Q, RDX, RSI), // rsi changed: kept
                mov(Size::Q, RCX, RDI),
                mov(Size::D, RDI, RCX), // 32-bit second move: kept
                mov(Size::D, R8, R9),
                mov(Size::Q, R9, R8), // 32-bit first move: kept
                Inst::Ret,
            ],
            SPILLS,
        );
        assert_eq!(st.removed_copies, 2, "{out:?}");
        assert_eq!(
            out,
            vec![
                Inst::CallSym(crate::x64::Sym(0)),
                mov(Size::Q, RBX, RAX),
                Inst::AluRI { op: AluOp::Add, size: Size::Q, dst: RDI, imm: 1 },
                mov(Size::Q, RSI, RDX),
                Inst::AluRI { op: AluOp::Add, size: Size::Q, dst: RSI, imm: 1 },
                mov(Size::Q, RDX, RSI),
                mov(Size::Q, RCX, RDI),
                mov(Size::D, RDI, RCX),
                mov(Size::D, R8, R9),
                mov(Size::Q, R9, R8),
                Inst::Ret,
            ]
        );
    }

    #[test]
    fn compares_with_zero_become_tests_or_go() {
        let cmp0 = |r| Inst::AluRI { op: AluOp::Cmp, size: Size::D, dst: r, imm: 0 };
        let (out, st) = run(
            vec![
                // and computed rsi: its flags are the compare's.
                Inst::AluRI { op: AluOp::And, size: Size::D, dst: RSI, imm: 16 },
                cmp0(RSI),
                Inst::Jcc(Cond::E, l(1)),
                // add, read by `jl` (sign and overflow): becomes test.
                Inst::AluRI { op: AluOp::Add, size: Size::D, dst: RSI, imm: 1 },
                cmp0(RSI),
                Inst::Jcc(Cond::L, l(1)),
                // sub, read by `jne`, whose target sets the flags first: goes.
                Inst::AluRI { op: AluOp::Sub, size: Size::D, dst: RBX, imm: 1 },
                cmp0(RBX),
                Inst::Jcc(Cond::Ne, l(2)),
                // sub of another width: becomes test.
                Inst::AluRI { op: AluOp::Sub, size: Size::Q, dst: RBX, imm: 1 },
                cmp0(RBX),
                Inst::Jcc(Cond::Ne, l(2)),
                // sub, but the branch target reads the flags with `jg`.
                Inst::AluRI { op: AluOp::Sub, size: Size::D, dst: RDX, imm: 1 },
                cmp0(RDX),
                Inst::Jcc(Cond::Ne, l(3)),
                // a plain move computes nothing: test.
                Inst::MovRR { size: Size::D, dst: RCX, src: RAX },
                cmp0(RCX),
                Inst::Setcc { cc: Cond::G, dst: RCX },
                Inst::Ret,
                Inst::Bind(l(1)),
                Inst::Ret,
                Inst::Bind(l(2)),
                Inst::AluRR { op: AluOp::Cmp, size: Size::D, dst: RSI, src: RDI },
                Inst::Ret,
                Inst::Bind(l(3)),
                Inst::Jcc(Cond::G, l(1)),
                Inst::Ret,
            ],
            SPILLS,
        );
        assert_eq!(st.removed_compares, 2, "{out:?}");
        let tests = out.iter().filter(|i| matches!(i, Inst::Test { .. })).count();
        assert_eq!(tests, 4, "{out:?}");
        assert!(!out.iter().any(|i| matches!(i, Inst::AluRI { op: AluOp::Cmp, imm: 0, .. })), "{out:?}");
    }

    /// A label after the branch (the next block's) does not stop the walk:
    /// on this path the flags are the `sub`'s (audit R8).
    #[test]
    fn a_compare_with_zero_goes_across_a_label() {
        let cmp0 = |r| Inst::AluRI { op: AluOp::Cmp, size: Size::Q, dst: r, imm: 0 };
        let sub = |r| Inst::AluRR { op: AluOp::Sub, size: Size::Q, dst: r, src: RDI };
        let (out, st) = run(
            vec![
                // Fall-through to a label, then `and` sets the flags: goes.
                sub(RSI),
                cmp0(RSI),
                Inst::Jcc(Cond::Ne, l(1)),
                Inst::Bind(l(2)),
                Inst::AluRI { op: AluOp::And, size: Size::D, dst: RDX, imm: 1 },
                Inst::Jcc(Cond::E, l(1)),
                // After the label, `jl` reads SF and OF, which `sub` and
                // `cmp r, 0` set differently: becomes test.
                sub(RCX),
                cmp0(RCX),
                Inst::Jcc(Cond::Ne, l(1)),
                Inst::Bind(l(3)),
                Inst::Jcc(Cond::L, l(1)),
                Inst::Ret,
                Inst::Bind(l(1)),
                Inst::Ret,
            ],
            SPILLS,
        );
        assert_eq!(st.removed_compares, 1, "{out:?}");
        assert_eq!(out.iter().filter(|i| matches!(i, Inst::Test { .. })).count(), 1, "{out:?}");
    }

    #[test]
    fn writes_of_the_low_lane_get_their_register_cleared_first() {
        use crate::x64::{Rm, SseOp, Xmm, XRm};
        let (x1, x2) = (Xmm(1), Xmm(2));
        let (out, st) = run(
            vec![
                Inst::CvtIntToFp { double: true, size: Size::D, dst: x1, src: Rm::R(RSI) },
                Inst::SseArith { op: SseOp::Sqrt, double: true, dst: x2, src: XRm::X(x1) },
                // In place: the operand is the destination, no xorps.
                Inst::SseArith { op: SseOp::Sqrt, double: true, dst: x2, src: XRm::X(x2) },
                Inst::CvtFpToFp { to_double: true, dst: x1, src: XRm::X(x1) },
                Inst::CvtFpToFp { to_double: false, dst: x1, src: XRm::X(x2) },
                Inst::SseArith { op: SseOp::Add, double: true, dst: x2, src: XRm::X(x1) },
                Inst::Ret,
            ],
            SPILLS,
        );
        assert_eq!(st.broken_dependencies, 3, "{out:?}");
        assert_eq!(out[0], Inst::Xorps { dst: x1, src: x1 });
        assert_eq!(out[2], Inst::Xorps { dst: x2, src: x2 });
        assert!(matches!(out[4], Inst::SseArith { op: SseOp::Sqrt, .. }));
    }

    #[test]
    fn zero_idiom_only_where_the_flags_are_dead() {
        // Flags set by cmp, then `mov eax, 0`, then a branch on the flags:
        // `xor` would destroy them.
        let live = vec![Inst::AluRR { op: AluOp::Cmp, size: Size::Q, dst: RAX, src: RBX }, Inst::MovRI { size: Size::D, dst: RCX, imm: 0 }, Inst::Jcc(Cond::E, l(0)), Inst::Bind(l(0)), Inst::Ret];
        let (out, st) = run(live.clone(), SPILLS);
        assert_eq!(st.zero_idioms, 0);
        assert_eq!(out[1], live[1]);
        // Before a flag-setting instruction it is safe.
        let (out, st) = run(vec![Inst::MovRI { size: Size::Q, dst: RCX, imm: 0 }, Inst::AluRR { op: AluOp::Add, size: Size::Q, dst: RCX, src: RBX }, Inst::Ret], SPILLS);
        assert_eq!(st.zero_idioms, 1);
        assert_eq!(out[0], Inst::AluRR { op: AluOp::Xor, size: Size::D, dst: RCX, src: RCX });
        // Before a label the code after it decides (audit S1a: the shared
        // epilogue's label): a return there, so `xor`; a branch on the
        // flags, so the `mov` stays.
        let (out, st) = run(vec![Inst::MovRI { size: Size::Q, dst: RCX, imm: 0 }, Inst::Bind(l(0)), Inst::Pop(RBP), Inst::Ret], SPILLS);
        assert_eq!((st.zero_idioms, &out[0]), (1, &Inst::AluRR { op: AluOp::Xor, size: Size::D, dst: RCX, src: RCX }));
        let live = vec![Inst::AluRR { op: AluOp::Cmp, size: Size::Q, dst: RAX, src: RBX }, Inst::MovRI { size: Size::Q, dst: RCX, imm: 0 }, Inst::Bind(l(0)), Inst::Jcc(Cond::E, l(0)), Inst::Ret];
        let (out, st) = run(live.clone(), SPILLS);
        assert_eq!((st.zero_idioms, &out), (0, &live));
        // `adc`/`sbb` read the carry the compare left (audit R3b): in each
        // form, the `mov` stays.
        for reader in [
            Inst::AluRR { op: AluOp::Adc, size: Size::Q, dst: RCX, src: RBX },
            Inst::AluRI { op: AluOp::Adc, size: Size::Q, dst: RCX, imm: 0 },
            Inst::AluRM { op: AluOp::Sbb, size: Size::D, dst: RCX, src: Mem::base(RBP, -8) },
            Inst::AluRI { op: AluOp::Sbb, size: Size::Q, dst: RCX, imm: 0 },
        ] {
            let v = vec![Inst::AluRR { op: AluOp::Cmp, size: Size::Q, dst: RAX, src: RBX }, Inst::MovRI { size: Size::Q, dst: RCX, imm: 0 }, reader, Inst::Ret];
            let (out, st) = run(v.clone(), SPILLS);
            assert_eq!((st.zero_idioms, &out), (0, &v));
        }
    }

    /// G11: an inline `asm` may read any flag: no `xor` in front of it, and
    /// a compare before it stays.
    #[test]
    fn inline_asm_reads_the_flags() {
        let blob = Inst::Blob(Box::new(crate::x64::Blob { bytes: vec![0x90], relocs: Vec::new(), labels: Vec::new(), text: "nop".into(), align: 1 }));
        let v = vec![Inst::MovRI { size: Size::D, dst: RCX, imm: 0 }, blob.clone(), Inst::Ret];
        let (out, st) = run(v.clone(), SPILLS);
        assert_eq!((st.zero_idioms, out), (0, v));
        let v = vec![Inst::AluRI { op: AluOp::Sub, size: Size::Q, dst: RAX, imm: 1 }, Inst::AluRI { op: AluOp::Cmp, size: Size::Q, dst: RAX, imm: 0 }, blob, Inst::Ret];
        let (out, st) = run(v, SPILLS);
        assert_eq!(st.removed_compares, 0, "{out:?}");
        assert!(out.iter().any(|i| matches!(i, Inst::Test { .. } | Inst::AluRI { op: AluOp::Cmp, .. })), "{out:?}");
    }

    #[test]
    fn jump_threading_stops_at_cycles() {
        let (out, _) = run(vec![Inst::Jmp(l(1)), Inst::Bind(l(0)), Inst::Jmp(l(1)), Inst::Bind(l(1)), Inst::Jmp(l(0))], SPILLS);
        // l1 -> l0 -> l1: a cycle; the code must still be a valid
        // (endless) loop and keep both labels' jumps consistent.
        assert!(out.iter().any(|i| matches!(i, Inst::Jmp(_))), "{out:?}");
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;
    use crate::x64::{RAX, RBX, RCX};

    #[test]
    fn accesses_to_c_objects_are_never_merged() {
        // A local object (rbp-relative, outside the spill range) and an
        // object through a pointer: both may be volatile.
        for m in [Mem::base(RBP, -8), Mem::base(RBX, 0)] {
            let v = vec![
                Inst::MovMR { size: Size::Q, dst: m, src: RAX },
                Inst::MovRM { size: Size::Q, dst: RCX, src: m },
                Inst::MovRM { size: Size::Q, dst: RCX, src: m },
                Inst::Ret,
            ];
            let (out, st) = run(v.clone(), (-64, -32));
            assert_eq!(out, v);
            assert_eq!(st.forwarded_loads, 0);
        }
        // Two spill reloads in a row become one load and a copy.
        let s = Mem::base(RBP, -48);
        let (out, _) = run(vec![Inst::MovRM { size: Size::Q, dst: RAX, src: s }, Inst::MovRM { size: Size::Q, dst: RCX, src: s }, Inst::Ret], (-64, -32));
        assert_eq!(out[1], Inst::MovRR { size: Size::Q, dst: RCX, src: RAX });
    }

}

/// Reuse of reloads (audit R4a).
#[cfg(test)]
mod reload_tests {
    use super::*;
    use crate::x64::{Cond, RAX, RCX, RDX, RSI};

    fn l(n: u32) -> Label {
        Label(n)
    }

    const SPILLS: (i32, i32) = (-64, -32);

    /// R4a: a later load of a spill slot uses the register that still holds
    /// the slot's value; a write of that register or a store that may
    /// overlap the slot ends the reuse.
    #[test]
    fn reloads_are_reused_while_register_and_slot_are_unchanged() {
        use crate::x64::{R11, R12};
        let s = Mem::base(RBP, -40);
        let t = Mem::base(RBP, -48);
        let ld = |dst, m| Inst::MovRM { size: Size::Q, dst, src: m };
        let st = |m, src| Inst::MovMR { size: Size::Q, dst: m, src };
        let add = |dst| Inst::AluRI { op: AluOp::Add, size: Size::Q, dst, imm: 1 };
        let mov = |dst, src| Inst::MovRR { size: Size::Q, dst, src };
        let none = HashSet::new();
        let (out, stats) = run_with(
            vec![
                ld(R11, s),
                st(Mem::base(R11, 0), RSI), // through the pointer: the slot stays
                add(RSI),
                ld(R11, s), // removed
                st(Mem::base(R11, 8), RSI),
                ld(RAX, s), // -> mov rax, r11
                st(Mem::base(RBP, -100), RDX), // another frame object
                ld(R11, s), // removed
                add(R11),
                ld(R11, s), // r11 changed, rax did not: -> mov r11, rax
                st(t, RCX), // the slot below: -48..-40 does not reach -40
                ld(R11, s), // removed
                ld(R12, t), // -> mov r12, rcx (stored there)
                st(Mem::base(RBP, -44), RDX), // overlaps both slots
                ld(R11, s), // kept
                ld(R12, t), // kept
                Inst::Ret,
            ],
            SPILLS,
            Some(&none),
        );
        assert_eq!(stats.reused_reloads, 6, "{out:?}");
        assert_eq!(
            out,
            vec![
                ld(R11, s),
                st(Mem::base(R11, 0), RSI),
                add(RSI),
                st(Mem::base(R11, 8), RSI),
                mov(RAX, R11),
                st(Mem::base(RBP, -100), RDX),
                add(R11),
                mov(R11, RAX),
                st(t, RCX),
                mov(R12, RCX),
                st(Mem::base(RBP, -44), RDX),
                ld(R11, s),
                ld(R12, t),
                Inst::Ret,
            ]
        );
    }

    /// R4a ends at a label something jumps to (a jump-table entry
    /// included), a call, and a store that may reach the slot; it goes on
    /// past a conditional branch and a label nothing refers to.
    #[test]
    fn reloads_are_not_reused_across_joins_calls_or_unknown_stores() {
        use crate::x64::{Sym, R11};
        let s = Mem::base(RBP, -40);
        let ld = |dst| Inst::MovRM { size: Size::Q, dst, src: s };
        let tables: HashSet<Label> = [l(5)].into_iter().collect();
        let (out, stats) = run_with(
            vec![
                ld(R11),
                Inst::AluRI { op: AluOp::Cmp, size: Size::Q, dst: RSI, imm: 3 },
                Inst::Jcc(Cond::E, l(1)),
                ld(R11), // the fall-through path: removed
                Inst::Bind(l(2)), // nothing refers to it: still straight-line
                ld(R11), // removed
                Inst::Bind(l(1)), // jumped to
                ld(R11), // kept
                Inst::Bind(l(5)), // a jump-table entry
                ld(R11), // kept
                Inst::CallSym(Sym(0)),
                ld(R11), // kept
                Inst::MovMR { size: Size::Q, dst: Mem::Index { base: RBP, index: RCX, scale: 8, disp: -64 }, src: RDX },
                ld(R11), // kept: an indexed store into the frame may hit the slot
                Inst::MovMR { size: Size::Q, dst: Mem::base(RSP, 0), src: RDX },
                ld(R11), // kept: an rsp-based store is not checked
                Inst::Push(RDX),
                ld(R11), // kept
                Inst::Ret,
            ],
            SPILLS,
            Some(&tables),
        );
        assert_eq!(stats.reused_reloads, 2, "{out:?}");
        assert_eq!(out.iter().filter(|i| **i == ld(R11)).count(), 7, "{out:?}");
    }

    /// A 64-bit value serves a 32-bit reload (`mov r32, r32`); a 32-bit
    /// reload does not serve a 64-bit one.
    #[test]
    fn reloads_of_either_width() {
        use crate::x64::{R11, R8};
        let s = Mem::base(RBP, -40);
        let t = Mem::base(RBP, -56);
        let ld = |size, dst, m| Inst::MovRM { size, dst, src: m };
        let add = Inst::AluRI { op: AluOp::Add, size: Size::Q, dst: RSI, imm: 1 };
        let none = HashSet::new();
        let (out, stats) = run_with(
            vec![
                ld(Size::Q, RAX, s),
                add.clone(),
                ld(Size::D, R11, s), // -> mov r11d, eax
                add.clone(),
                ld(Size::Q, RDX, s), // -> mov rdx, rax (r11 holds only the low half)
                add.clone(),
                ld(Size::D, R11, s), // removed
                ld(Size::D, RCX, t),
                add.clone(),
                ld(Size::Q, R8, t), // kept
                Inst::Ret,
            ],
            SPILLS,
            Some(&none),
        );
        assert_eq!(stats.reused_reloads, 3, "{out:?}");
        assert_eq!(
            out,
            vec![
                ld(Size::Q, RAX, s),
                add.clone(),
                Inst::MovRR { size: Size::D, dst: R11, src: RAX },
                add.clone(),
                Inst::MovRR { size: Size::Q, dst: RDX, src: RAX },
                add.clone(),
                ld(Size::D, RCX, t),
                add,
                ld(Size::Q, R8, t),
                Inst::Ret,
            ]
        );
    }

    /// R4a: a store of a register to the slot it holds is removed; a
    /// 64-bit store needs all 64 bits known.
    #[test]
    fn stores_of_what_a_slot_holds_are_removed() {
        use crate::x64::R11;
        let s = Mem::base(RBP, -40);
        let add = Inst::AluRI { op: AluOp::Add, size: Size::Q, dst: RSI, imm: 1 };
        let none = HashSet::new();
        let (out, stats) = run_with(
            vec![
                Inst::MovRM { size: Size::Q, dst: R11, src: s },
                add.clone(),
                Inst::MovMR { size: Size::Q, dst: s, src: R11 }, // removed
                Inst::MovMR { size: Size::D, dst: s, src: R11 }, // removed
                Inst::MovRM { size: Size::D, dst: RAX, src: Mem::base(RBP, -48) },
                add.clone(),
                Inst::MovMR { size: Size::Q, dst: Mem::base(RBP, -48), src: RAX }, // kept: only the low half is known
                Inst::MovMR { size: Size::Q, dst: s, src: RDX }, // kept: another value
                add.clone(),
                Inst::MovMR { size: Size::Q, dst: s, src: R11 }, // kept: the slot changed
                Inst::Ret,
            ],
            SPILLS,
            Some(&none),
        );
        assert_eq!(stats.removed_stores, 2, "{out:?}");
        assert_eq!(out.iter().filter(|i| matches!(i, Inst::MovMR { .. })).count(), 3, "{out:?}");
    }

    /// Without the rule (`run`, the feature off) only adjacent loads are
    /// forwarded.
    #[test]
    fn reloads_rule_off() {
        use crate::x64::R11;
        let s = Mem::base(RBP, -40);
        let v = vec![Inst::MovRM { size: Size::Q, dst: R11, src: s }, Inst::AluRI { op: AluOp::Add, size: Size::Q, dst: RSI, imm: 1 }, Inst::MovRM { size: Size::Q, dst: R11, src: s }, Inst::Ret];
        let (out, stats) = run(v.clone(), SPILLS);
        assert_eq!((out, stats.reused_reloads), (v, 0));
    }
}

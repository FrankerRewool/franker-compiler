//! Register allocation: liveness, live ranges with holes and linear scan
//! (Wimmer & Franz style active/inactive sets) with whole-interval
//! spilling chosen by loop-weighted use density, move coalescing (block
//! parameters prefer their arguments' registers and vice versa; the
//! result of a two-address instruction may take the register of its first
//! operand when that operand dies there), and addressing-mode selection
//! (`fold_addresses`).
//!
//! Conventions shared with the emitter:
//! * `rax`, `xmm14`, `xmm15` are never allocated: the emitter uses them
//!   as scratch registers (operands it materializes, results it stores,
//!   cycle breaking, the dividend and quotient of `div`). `r11` is the
//!   emitter's scratch register too, and holds values only where the code
//!   emitted for the function leaves it alone (audit R4c, feature
//!   `alloc_r11`: [`allocate_r11`], checked by `emit.rs` `R11Check`,
//!   tried again by `lib.rs` `with_r11`).
//! * `rcx` and `rdx` are allocated (feature `alloc_rcx_rdx`; otherwise
//!   they are scratch registers too) except where an instruction writes
//!   them: a value live at a scalar shift by a non-constant count does not
//!   get `rcx` (`cl` holds the count) — except the count itself, of a 32-
//!   or 64-bit shift (a narrower one masks `ecx`) — and a
//!   value live at a division or remainder does not get `rdx` (`cqo`/`xor
//!   edx` before `div` reads its divisor) — except the dividend when it
//!   dies there (copied to `rax` first) and the result (written last);
//!   the same holds at a high multiplication (`umulhi`: `mul` writes
//!   `rdx:rax`).
//!   These are fixed intervals of the physical register at the positions
//!   of the instruction: `2p`, where its operands are read and every
//!   value live through it is live too, and `2p + 1`, which the values
//!   that stay live after it (and the result) cover, each with the values
//!   it allows. A count that may stay in `rcx` prefers it before any other
//!   hint, and the extension or truncation computing it (a C shift by an
//!   `int`) may share its operand's register, as a two-address
//!   instruction: an operand that had to take `rcx` does not keep the
//!   count out of it.
//! * A value live across a call (or a library-call `memcpy`) gets a
//!   callee-saved register (`rbx`, `r12`–`r15`) or a stack slot; floats
//!   live across calls are always spilled (SysV has no callee-saved XMM).
//! * Constants, stack-slot addresses and symbol addresses are not
//!   allocated: they are rematerialized at each use.
//! * Ranges are closed; an instruction's result overlaps its operands, so
//!   the emitter may write the destination before it has read every
//!   operand — except for two-address instructions (integer `add sub and
//!   or xor mul shl sshr ushr`, float arithmetic, `ptr_add`, `ineg`,
//!   `bnot`), whose result may share the register of the *first* operand:
//!   their emission copies the first operand into the destination before
//!   it reads anything else, and the other operands stay live past the
//!   definition so they never share it.

use crate::Features;
use crate::x64::{Gpr, Sym, Xmm, R10, R11, R12, R13, R14, R15, R8, R9, RBX, RCX, RDI, RDX, RSI};
use frc_ir::{ArgExt, Block, Function, Inst, InstKind, Module, StackSlot, Terminator, Type, Value, ValueDef};
use frc_codegen::sysv::ArgPlace;
use std::collections::HashMap;

/// Where a value lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loc {
    /// No location: the value is never used.
    None,
    Gpr(Gpr),
    Xmm(Xmm),
    /// Spill slot index (8 bytes each).
    Spill(u32),
    /// Integer constant.
    Imm(i64),
    /// Float constant: raw bits of an f32 (`double = false`) or f64.
    FImm { bits: u64, double: bool },
    /// Address of a FIR stack slot.
    Slot(StackSlot),
    /// Address of a symbol; `got` for symbols that must be reached through
    /// the GOT ([`global_via_got`], [`func_via_got`]).
    Sym { sym: Sym, got: bool },
}

/// Whether the address of a global is loaded from the GOT (`mov
/// g@GOTPCREL(%rip)`) instead of computed RIP-relative: a global defined
/// in another module, and in a shared library (`shared_pic`, gcc's
/// `-fPIC`) also one another module can preempt — of the unit's globals,
/// those with default or protected visibility (measured with gcc 15.2:
/// protected data too, which an executable's copy relocation moves; a
/// hidden, internal or `static` one is referred to directly). Without
/// `shared_pic` (an executable, gcc's `-fPIE`) every global the unit
/// defines is referred to directly.
pub fn global_via_got(g: &frc_ir::Global, shared_pic: bool) -> bool {
    g.init.is_none() || shared_pic && g.linkage == frc_ir::Linkage::Export && matches!(g.sym.visibility, frc_ir::Visibility::Default | frc_ir::Visibility::Protected)
}

/// [`global_via_got`] for the address of a function: in a shared library
/// those of default visibility (gcc 15.2 refers to a protected function
/// directly). Calls go through the PLT (`call f@PLT`) in every mode.
pub fn func_via_got(f: &Function, shared_pic: bool) -> bool {
    f.is_declaration() || shared_pic && f.linkage == frc_ir::Linkage::Export && f.sym.visibility == frc_ir::Visibility::Default
}

/// An address folded into the memory operands of its loads and stores:
/// `[base + index * scale + disp]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Addr {
    pub base: Value,
    pub index: Option<(Value, u8)>,
    pub disp: i32,
}

#[derive(Debug, Clone)]
pub struct Allocation {
    /// Per value: the address it stands for, when the `ptr_add` defining
    /// it is folded into the loads and stores that use it (it then has no
    /// location of its own, and neither has a folded scaled index).
    pub addrs: Vec<Option<Addr>>,
    pub locs: Vec<Loc>,
    /// Interval splitting around calls: values kept in a caller-saved
    /// register that the emitter stores to their home spill slot before
    /// each of these calls (or library `memcpy`/`memset`) and reloads
    /// after it.
    pub call_saves: HashMap<Inst, Vec<Value>>,
    /// Home spill slot of every value in `call_saves`.
    pub homes: Vec<Option<u32>>,
    pub spill_slots: u32,
    /// Callee-saved registers that are written by the function.
    pub callee_saved: Vec<Gpr>,
    /// Largest number of 8-byte stack-argument slots of any call.
    pub max_stack_args: u32,
    /// Number of times each value is used (for instruction fusion).
    pub use_counts: Vec<u32>,
    /// Loads emitted as part of the extension that uses them (`fuse_loads`).
    pub fused_loads: HashMap<Value, (Value, i32)>,
    /// The order in which the blocks are emitted (`layout::block_order`).
    pub order: Vec<Block>,
    /// The function has vector values: spill slots are 16 bytes.
    pub wide_spills: bool,
    /// The function has 256-bit vector values (AVX): spill slots are 32
    /// bytes, and `vzeroupper` precedes calls and returns.
    pub ymm: bool,
    /// Audit R4c: the values in `r11`, with what the emitter needs to check
    /// that its code leaves them alone (`None` when no value is there).
    pub r11: Option<R11Values>,
}

/// The values the allocator put in `r11` (audit R4c), for the emitter's
/// check: a write of `r11` while one of them is live there makes the
/// function be allocated again without that value in `r11`.
#[derive(Debug, Clone)]
pub struct R11Values {
    /// Each value in `r11` and its live ranges (doubled positions, closed).
    pub owners: Vec<(Value, Vec<(u32, u32)>)>,
    /// Position of every instruction (by instruction index), of every
    /// block's terminator and start (by block index).
    pub inst_pos: Vec<u32>,
    pub term_pos: Vec<u32>,
    pub block_start: Vec<u32>,
}

impl R11Values {
    /// The values in `r11` live somewhere in positions `lo..=hi` (not
    /// doubled).
    pub fn live_in(&self, lo: u32, hi: u32) -> impl Iterator<Item = Value> + '_ {
        let (a, b) = (2 * lo, 2 * hi + 1);
        self.owners.iter().filter(move |(_, r)| r.iter().any(|&(s, e)| s <= b && e >= a)).map(|(v, _)| *v)
    }

    /// Is `v` (a value in `r11`) dead after position `hi` (not doubled)?
    pub fn dead_after(&self, v: Value, hi: u32) -> bool {
        self.owners.iter().find(|(o, _)| *o == v).is_some_and(|(_, r)| r.iter().all(|&(_, e)| e <= 2 * hi + 1))
    }
}

/// Memory operations larger than this are lowered to library calls.
pub const INLINE_MEM_LIMIT: u64 = 128;

const GPR_ANY: [Gpr; 10] = [RSI, RDI, R8, R9, R10, RBX, R12, R13, R14, R15];
/// With `rcx` and `rdx` (after the other caller-saved registers: they are
/// the ones with constraints).
const GPR_ANY_RCX_RDX: [Gpr; 12] = [RSI, RDI, R8, R9, R10, RDX, RCX, RBX, R12, R13, R14, R15];
/// Audit S4: `rdx` and `rcx` before `r8`–`r10`, which need a REX prefix
/// even in 32-bit instructions. (The fixed intervals of shifts, divisions
/// and wide multiplications keep values out of rcx/rdx where those need
/// them, in either order.)
const GPR_ANY_REX_ORDER: [Gpr; 12] = [RSI, RDI, RDX, RCX, R8, R9, R10, RBX, R12, R13, R14, R15];
const GPR_CALLEE_SAVED: [Gpr; 5] = [RBX, R12, R13, R14, R15];

/// Values of the XMM register class: floats and 128-bit vectors.
pub fn is_float(t: Type) -> bool {
    t.is_float() || t.is_vector()
}

/// Number of SysV integer / SSE argument registers.
pub const INT_ARG_REGS: usize = 6;

/// The SysV integer argument registers, in order.
pub const INT_ARGS: [Gpr; 6] = [RDI, RSI, RDX, RCX, R8, R9];

/// The register each argument of a call with these arguments (value,
/// calling-convention attribute) arrives in: `Some(gpr or xmm number)`,
/// or `None` for one passed on the stack (`frc_codegen::sysv::layout`).
fn arg_registers(args: impl Iterator<Item = (Value, Type, ArgExt)>) -> Vec<(Value, Option<u8>)> {
    let args: Vec<(Value, Type, ArgExt)> = args.collect();
    let l = frc_codegen::sysv::layout(args.iter().map(|&(_, t, ext)| (t, ext)));
    args.iter()
        .zip(l.places)
        .map(|(&(v, _, _), p)| {
            let r = match p {
                ArgPlace::Gp(i) => Some(INT_ARGS[usize::from(i)].0),
                ArgPlace::Xmm(i) => Some(i),
                ArgPlace::Stack(_) => None,
            };
            (v, r)
        })
        .collect()
}
pub const XMM_ARG_REGS: usize = 8;

/// How many 8-byte stack slots a call with these arguments (type and
/// calling-convention attribute) needs, holes before 16-byte aligned ones
/// included (`frc_codegen::sysv::layout`).
pub fn stack_args(args: impl Iterator<Item = (Type, ArgExt)>) -> u32 {
    frc_codegen::sysv::layout(args).stack_words
}

struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    fn new(n: usize) -> Self {
        Self { words: vec![0; n.div_ceil(64)] }
    }
    fn insert(&mut self, i: usize) -> bool {
        let (w, b) = (i / 64, 1u64 << (i % 64));
        let had = self.words[w] & b != 0;
        self.words[w] |= b;
        !had
    }
    fn remove(&mut self, i: usize) {
        self.words[i / 64] &= !(1u64 << (i % 64));
    }
}

/// Operands read by a terminator, including branch arguments.
pub fn term_uses(t: &Terminator) -> Vec<Value> {
    t.operands().collect()
}

/// Allocate locations for every value of `f`.
/// The `result2` values of each call: they are defined by the call itself
/// (in the second return register), not where the `result2` instruction
/// happens to stand.
pub fn second_results(f: &Function) -> HashMap<Inst, Vec<Value>> {
    let mut map: HashMap<Inst, Vec<Value>> = HashMap::new();
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            if let (InstKind::Result2(first), Some(r)) = (&f.inst(i).kind, f.inst(i).result) {
                if let ValueDef::Inst(call) = f.value_def(*first) {
                    map.entry(call).or_default().push(r);
                }
            }
        }
    }
    map
}

/// Addressing-mode selection: a `ptr_add` whose every use is the address
/// of a load or store in the same block becomes part of their memory
/// operands — `[base + disp]` for a constant offset, `[base + x*s + disp]`
/// when the offset is `x << k` (k ≤ 3) or `x * s` (s = 1, 2, 4, 8) used
/// only there, `[base + offset]` otherwise. Returns the folded addresses
/// and the values that need no location (the `ptr_add`s and the folded
/// shifts/multiplications).
pub fn fold_addresses(f: &Function, use_counts: &[u32]) -> (Vec<Option<Addr>>, Vec<bool>) {
    let n = f.values.len();
    let mut addrs: Vec<Option<Addr>> = vec![None; n];
    let mut folded = vec![false; n];
    let mut block_of = vec![None; f.insts.len()];
    // Uses of every value: only loads and stores using it as their address
    // (in the same block) allow folding.
    let mut ok = vec![true; n];
    let mut users: Vec<Vec<Inst>> = vec![Vec::new(); n];
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            block_of[i.index()] = Some(b);
            match &f.inst(i).kind {
                InstKind::Load { ptr, .. } => users[ptr.index()].push(i),
                InstKind::Store { value, ptr, .. } => {
                    users[ptr.index()].push(i);
                    ok[value.index()] = false;
                }
                kind => {
                    for v in kind.operands() {
                        ok[v.index()] = false;
                    }
                }
            }
        }
        if let Some(t) = f.terminator(b) {
            for v in t.operands() {
                ok[v.index()] = false;
            }
        }
    }
    let def = |v: Value| match f.value_def(v) {
        ValueDef::Inst(i) => Some(i),
        ValueDef::Param(..) => None,
    };
    // How many uses of each value are the offset of a ptr_add.
    let mut offset_uses = vec![0u32; n];
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            if let InstKind::PtrAdd { offset, .. } = f.inst(i).kind {
                offset_uses[offset.index()] += 1;
            }
        }
    }
    // Candidates first: the scaled index of an offset is folded only if
    // every use of the offset is a folded ptr_add.
    // The offsets of the loads and stores using an address, which are added
    // to its displacement (kept well inside i32: stack-slot offsets are
    // added later).
    let user_offsets = |p: Value| -> Vec<i32> {
        users[p.index()]
            .iter()
            .map(|u| match f.inst(*u).kind {
                InstKind::Load { offset, .. } | InstKind::Store { offset, .. } => offset,
                _ => 0,
            })
            .collect()
    };
    let fits = |offsets: &[i32], d: i64| offsets.iter().all(|&o| (d + i64::from(o)).abs() < 1 << 30);
    let mut candidate: Vec<(Block, Inst)> = Vec::new();
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            if let (InstKind::PtrAdd { .. }, Some(p)) = (&f.inst(i).kind, f.inst(i).result) {
                if use_counts[p.index()] > 0 && ok[p.index()] && users[p.index()].iter().all(|u| block_of[u.index()] == Some(b)) && fits(&user_offsets(p), 0) {
                    candidate.push((b, i));
                }
            }
        }
    }
    let mut candidate_offsets = vec![0u32; n];
    for &(_, i) in &candidate {
        if let InstKind::PtrAdd { offset, .. } = f.inst(i).kind {
            candidate_offsets[offset.index()] += 1;
        }
    }
    let const_of = |v: Value| def(v).and_then(|d| if let InstKind::Iconst(c) = f.inst(d).kind { Some(c) } else { None });
    for &(_, i) in &candidate {
        {
            let InstKind::PtrAdd { ptr, offset } = f.inst(i).kind else { continue };
            let p = f.inst(i).result.expect("candidates have results");
            let offsets = user_offsets(p);
            // The offset: a constant, a scaled index, or an index.
            let oi = def(offset);
            let addr = if let Some(c) = const_of(offset) {
                if !fits(&offsets, c) {
                    // A constant offset folds into nothing else: this
                    // ptr_add simply keeps its register.
                    continue;
                }
                Addr { base: ptr, index: None, disp: c as i32 }
            } else {
                let all_folded = use_counts[offset.index()] == offset_uses[offset.index()] && offset_uses[offset.index()] == candidate_offsets[offset.index()];
                let scaled = oi.filter(|_| all_folded).and_then(|d| match f.inst(d).kind {
                    InstKind::IntBinary { op: frc_ir::IntBinOp::Shl, lhs, rhs } => const_of(rhs).filter(|k| (0..=3).contains(k)).map(|k| (lhs, 1u8 << k)),
                    InstKind::IntBinary { op: frc_ir::IntBinOp::Mul, lhs, rhs } => match (const_of(lhs), const_of(rhs)) {
                        (_, Some(s)) if [1, 2, 4, 8].contains(&s) => Some((lhs, s as u8)),
                        (Some(s), _) if [1, 2, 4, 8].contains(&s) => Some((rhs, s as u8)),
                        _ => None,
                    },
                    _ => None,
                });
                match scaled {
                    Some((x, s)) if f.value_type(x) == Type::I64 => {
                        folded[offset.index()] = true;
                        Addr { base: ptr, index: Some((x, s)), disp: 0 }
                    }
                    _ => Addr { base: ptr, index: Some((offset, 1)), disp: 0 },
                }
            };
            addrs[p.index()] = Some(addr);
            folded[p.index()] = true;
        }
    }
    (addrs, folded)
}

/// Loads fused into the integer extension that is their only use and comes
/// right after them: `movzx`/`movsx dst, [mem]` instead of a load into a
/// register and an extension of that register. Load result → (address,
/// offset). The load stays one access of the same width (also when it is
/// volatile), at the same place in the instruction stream.
pub fn fuse_loads(f: &Function, use_counts: &[u32]) -> HashMap<Value, (Value, i32)> {
    let mut fused = HashMap::new();
    for &b in &f.layout {
        for w in f.block(b).insts.windows(2) {
            let (InstKind::Load { ptr, offset, .. }, Some(v)) = (&f.inst(w[0]).kind, f.inst(w[0]).result) else { continue };
            let InstKind::Cast { op: frc_ir::CastOp::Sext | frc_ir::CastOp::Zext, arg } = f.inst(w[1]).kind else { continue };
            // (An unused extension emits nothing, and would take the load
            // with it — which may be volatile.)
            let used = f.inst(w[1]).result.is_some_and(|c| use_counts[c.index()] > 0);
            if arg == v && used && use_counts[v.index()] == 1 && matches!(f.value_type(v), Type::I8 | Type::I16 | Type::I32) {
                fused.insert(v, (*ptr, *offset));
            }
        }
    }
    fused
}

/// Audit R5: loads that are the memory operand of the integer operation or
/// compare right after them, their only use (`add r, [m]`, `cmp r, [m]`,
/// `cmp [m], imm`). Load result → (address, offset), as in [`fuse_loads`]:
/// the load needs no register and moves to its user, with nothing in
/// between but constants (`iconst`, which never touch memory: the compare
/// of `x == 0` follows its constant). Not for a volatile load (it keeps its
/// own `mov`). The operation
/// must have the load's width: `add`, `sub`, `and`, `or`, `xor` and `imul`
/// of 32 or 64 bits (narrower ones are done in 32-bit registers), compares
/// of any integer width. In an operation the load must be the second
/// operand (`op r, [m]`; `op [m], r` would write memory), or the first of a
/// commutative one (swapped); operations with a constant operand are left
/// alone (the load is then the first operand of a two-address instruction,
/// loaded into the result's register anyway). A compare takes it either
/// way: `cmp r, [m]`, `cmp [m], r`, `cmp [m], imm`.
pub fn alu_loads(f: &Function, use_counts: &[u32]) -> HashMap<Value, (Value, i32)> {
    let constant = |v: Value| matches!(f.value_def(v), ValueDef::Inst(i) if matches!(f.inst(i).kind, InstKind::Iconst(_)));
    let mut fused = HashMap::new();
    for &b in &f.layout {
        let insts = &f.block(b).insts;
        for (k, &li) in insts.iter().enumerate() {
            let (InstKind::Load { ptr, offset, volatile: false }, Some(v)) = (&f.inst(li).kind, f.inst(li).result) else { continue };
            if use_counts[v.index()] != 1 {
                continue;
            }
            let Some(&ui) = insts[k + 1..].iter().find(|&&i| !matches!(f.inst(i).kind, InstKind::Iconst(_))) else { continue };
            let t = f.value_type(v);
            let ok = match f.inst(ui).kind {
                InstKind::IntBinary { op, lhs, rhs } => {
                    use frc_ir::IntBinOp::*;
                    let commutative = matches!(op, Add | And | Or | Xor | Mul);
                    (commutative || op == Sub) && matches!(t, Type::I32 | Type::I64) && lhs != rhs && !constant(lhs) && !constant(rhs) && (rhs == v || (lhs == v && commutative))
                }
                // (The load must be an operand: the next instruction may be
                // a compare of other values, with the load used further on.)
                InstKind::Icmp { lhs, rhs, .. } => matches!(t, Type::I8 | Type::I16 | Type::I32 | Type::I64 | Type::Ptr) && lhs != rhs && (lhs == v || (rhs == v && !constant(lhs))),
                _ => false,
            };
            if ok {
                fused.insert(v, (*ptr, *offset));
            }
        }
    }
    fused
}

/// Allocation for code of an executable, every optimization on.
pub fn allocate(f: &Function, m: &Module, func_syms: &[Sym], global_syms: &[Sym]) -> Allocation {
    allocate_with(f, m, func_syms, global_syms, Features::ALL, false)
}

/// `allocate` with some of its optimizations turned off (`Features`), for
/// a shared library when `shared_pic` ([`global_via_got`]).
pub fn allocate_with(f: &Function, m: &Module, func_syms: &[Sym], global_syms: &[Sym], features: Features, shared_pic: bool) -> Allocation {
    allocate_full(f, m, func_syms, global_syms, features, shared_pic, None)
}

/// A span of code that writes `r11` (audit R4c, `emit.rs` `R11Check`):
/// its first and last position (not doubled), the result it kept in
/// `r11`, and the value in `r11` that died there unharmed.
pub type R11Span = (u32, u32, Option<Value>, Option<Value>);

/// What keeps values out of `r11` (audit R4c, `lib.rs` `with_r11`): the
/// values themselves, and spans where the code writes `r11`, where only
/// the two values of each span (`R11Span`) are allowed in `r11`.
#[derive(Debug, Default, Clone)]
pub struct R11Bans {
    pub values: std::collections::HashSet<Value>,
    pub spans: Vec<R11Span>,
}

/// [`allocate_with`] where `r11` is allocated too, except where `bans`
/// keep values out of it (audit R4c: `lib.rs` `with_r11`).
pub fn allocate_r11(f: &Function, m: &Module, func_syms: &[Sym], global_syms: &[Sym], features: Features, shared_pic: bool, bans: &R11Bans) -> Allocation {
    allocate_full(f, m, func_syms, global_syms, features, shared_pic, Some(bans))
}

/// Would `r11` help this allocation: does it spill an integer value or
/// use a callee-saved register? (Audit R4c tries `r11` only then.)
pub fn r11_may_help(f: &Function, a: &Allocation) -> bool {
    !a.callee_saved.is_empty() || a.locs.iter().enumerate().any(|(v, l)| matches!(l, Loc::Spill(_)) && !is_float(f.value_type(Value(v as u32))))
}

fn allocate_full(f: &Function, m: &Module, func_syms: &[Sym], global_syms: &[Sym], features: Features, shared_pic: bool, r11: Option<&R11Bans>) -> Allocation {
    let n = f.values.len();
    let seconds = second_results(f);
    let mut locs = vec![Loc::None; n];
    let mut use_counts = vec![0u32; n];
    // Uses as an operand of a scalar `and` (see the constants below).
    let mut and_uses = vec![0u32; n];
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            for v in f.inst(i).kind.operands() {
                use_counts[v.index()] += 1;
            }
            if let InstKind::IntBinary { op: frc_ir::IntBinOp::And, lhs, rhs } = f.inst(i).kind {
                if f.inst(i).result.is_some_and(|r| !f.value_type(r).is_vector()) {
                    and_uses[lhs.index()] += 1;
                    and_uses[rhs.index()] += 1;
                }
            }
        }
        if let Some(t) = f.terminator(b) {
            for v in t.operands() {
                use_counts[v.index()] += 1;
            }
        }
    }
    let (addrs, mut folded) = if features.fold_addresses { fold_addresses(f, &use_counts) } else { (vec![None; n], vec![false; n]) };
    let mut fused_loads = if features.fuse_loads { fuse_loads(f, &use_counts) } else { HashMap::new() };
    if features.alu_loads {
        fused_loads.extend(alu_loads(f, &use_counts));
    }
    for v in fused_loads.keys() {
        folded[v.index()] = true;
    }
    // The values an operand stands for: a folded address uses its base
    // and index where the load or store is; a fused load uses its address
    // where the extension is.
    let expand_addr = |v: Value| -> [Option<Value>; 2] {
        match addrs[v.index()] {
            Some(a) => [Some(a.base), a.index.map(|(x, _)| x)],
            None => [Some(v), None],
        }
    };
    let expand = |v: Value| -> [Option<Value>; 2] {
        match fused_loads.get(&v) {
            Some(&(ptr, _)) => expand_addr(ptr),
            None => expand_addr(v),
        }
    };

    // Rematerializable values. Most are never allocated: an instruction
    // takes them as an immediate, a `lea` or a RIP-relative operand. Float
    // constants and integer constants beyond 32 bits cost a `movabs` (and
    // a `movq`) at every use instead; they are *remat candidates*: they
    // compete for a register like other values (see the weights below) and
    // fall back to being rematerialized — never to a spill slot — when they
    // lose.
    let mut remat: Vec<Option<Loc>> = vec![None; n];
    let mut alloc_needed = vec![false; n];
    let mut max_stack_args = 0u32;
    for &b in &f.layout {
        // `f80` values are never in registers: the emitter gives each one
        // a 16-byte home in the frame (`emit/x87.rs`).
        for &p in &f.block(b).params {
            alloc_needed[p.index()] = use_counts[p.index()] > 0 && f.value_type(p) != Type::F80;
        }
        for &i in &f.block(b).insts {
            let d = f.inst(i);
            match &d.kind {
                InstKind::Call { callee, args } => {
                    let sig = &m.func(*callee).sig;
                    max_stack_args = max_stack_args.max(stack_args(args.iter().enumerate().map(|(k, a)| (f.value_type(*a), sig.ext_of(k)))));
                }
                InstKind::CallIndirect { sig, args, .. } => {
                    let sig = &f.signatures[sig.index()];
                    max_stack_args = max_stack_args.max(stack_args(args.iter().enumerate().map(|(k, a)| (f.value_type(*a), sig.ext_of(k)))));
                }
                _ => {}
            }
            let Some(r) = d.result else { continue };
            if use_counts[r.index()] == 0 || folded[r.index()] {
                continue;
            }
            let t = f.value_type(r);
            if t == Type::F80 {
                continue;
            }
            match &d.kind {
                InstKind::Iconst(v) => {
                    locs[r.index()] = Loc::Imm(*v);
                    // (`0xffffffff` used only by `and`s needs no register:
                    // the emitter makes each such `and` a 32-bit move.)
                    let low_half_mask = *v == 0xffff_ffff && and_uses[r.index()] == use_counts[r.index()];
                    if features.remat && i32::try_from(*v).is_err() && t.bits() == 64 && !low_half_mask {
                        remat[r.index()] = Some(Loc::Imm(*v));
                    }
                }
                InstKind::Fconst(v) => {
                    let l = if t == Type::F32 { Loc::FImm { bits: u64::from((*v as f32).to_bits()), double: false } } else { Loc::FImm { bits: v.to_bits(), double: true } };
                    locs[r.index()] = l;
                    if features.remat {
                        remat[r.index()] = Some(l);
                    }
                }
                InstKind::StackAddr(s) => locs[r.index()] = Loc::Slot(*s),
                // G10: the current thread's instance is computed (a call of
                // `__tls_get_addr`), not a RIP-relative operand.
                InstKind::GlobalAddr(g) if m.global(*g).thread_local => alloc_needed[r.index()] = true,
                InstKind::GlobalAddr(g) => {
                    let got = global_via_got(m.global(*g), shared_pic);
                    locs[r.index()] = Loc::Sym { sym: global_syms[g.index()], got };
                }
                InstKind::FuncAddr(fr) => {
                    let got = func_via_got(m.func(*fr), shared_pic);
                    locs[r.index()] = Loc::Sym { sym: func_syms[fr.index()], got };
                }
                _ => alloc_needed[r.index()] = true,
            }
        }
    }

    // Loop depth of every block (natural loops from back edges), for spill
    // weights: a use inside a loop counts ten times one outside it.
    let loop_info = crate::layout::loops(f);
    let order = crate::layout::block_order(f, &loop_info, features.loop_rotation);
    let depth = loop_info.depth;
    let mut weight = vec![0f64; n];
    let mut def_w = vec![0f64; n];
    let w_of = |b: Block| 10f64.powi(depth[b.index()].min(4) as i32);
    for &b in &f.layout {
        let w = w_of(b);
        for &p in &f.block(b).params {
            weight[p.index()] += w;
            def_w[p.index()] = w;
        }
        for &i in &f.block(b).insts {
            for v in f.inst(i).kind.operands().flat_map(expand).flatten() {
                weight[v.index()] += w;
            }
            if let Some(r) = f.inst(i).result {
                weight[r.index()] += w;
                def_w[r.index()] = w;
            }
        }
        if let Some(t) = f.terminator(b) {
            for v in t.operands() {
                weight[v.index()] += w;
            }
        }
    }
    // A remat candidate takes part in allocation only when a register
    // saves work — it is used more than once, or in a loop its definition
    // is outside of — and then with half the weight of its uses: losing
    // its register costs a recomputation at each use, but no store and no
    // memory access.
    for v in 0..n {
        if remat[v].is_some() {
            let uses = weight[v] - def_w[v];
            if uses > def_w[v] {
                alloc_needed[v] = true;
                weight[v] = 0.5 * uses;
            } else {
                remat[v] = None;
            }
        }
    }

    // Positions.
    let nblocks = f.blocks.len();
    let mut block_start = vec![0u32; nblocks];
    let mut term_pos = vec![0u32; nblocks];
    let mut inst_pos = vec![0u32; f.insts.len()];
    let mut pos = 0u32;
    let mut clobbers: Vec<u32> = Vec::new();
    let mut clobber_insts: Vec<(Inst, Block)> = Vec::new();
    // Fixed intervals of rcx and rdx (module comment): (doubled position,
    // the values allowed in the register there), sorted by position.
    let mut rcx_fixed: Vec<(u32, [Option<usize>; 2])> = Vec::new();
    let mut rdx_fixed: Vec<(u32, [Option<usize>; 2])> = Vec::new();
    // Shift counts that may stay in rcx.
    let mut counts: Vec<Value> = Vec::new();
    // Integer extensions and truncations that compute such a count (a C
    // shift by an `int` is one of a 64-bit value): their result may take
    // the register of their operand when it dies there (`movsxd rcx, ecx`;
    // they are emitted as one instruction reading the operand first) — so
    // an operand that had to take rcx does not keep the count out of it.
    let mut count_casts: Vec<Inst> = Vec::new();
    for &b in &f.layout {
        block_start[b.index()] = pos;
        pos += 1;
        for &i in &f.block(b).insts {
            inst_pos[i.index()] = pos;
            if let (InstKind::IntBinary { op, lhs, rhs }, Some(r), true) = (&f.inst(i).kind, f.inst(i).result, features.alloc_rcx_rdx) {
                let t = f.value_type(r);
                // (A constant count is an immediate; a remat candidate may
                // have a register.)
                let constant = matches!(locs[rhs.index()], Loc::Imm(_)) && remat[rhs.index()].is_none();
                let (l, r) = (Some(lhs.index()), Some(r.index()));
                match op {
                    _ if t.is_vector() => {}
                    frc_ir::IntBinOp::Shl | frc_ir::IntBinOp::Sshr | frc_ir::IntBinOp::Ushr | frc_ir::IntBinOp::Rotl | frc_ir::IntBinOp::Rotr if !constant => {
                        // `mov dst, lhs; mov ecx, count; [and ecx, mask;]
                        // shl dst, cl`: the count of a 32- or 64-bit shift,
                        // or of a rotate of any width (no mask), may already
                        // be there. (The first operand is read
                        // before rcx is written, but allowing it there when
                        // it dies saves nothing — it is copied to the
                        // destination anyway — and costs a copy when it then
                        // takes rcx instead of a register the result could
                        // have taken over.)
                        let rotate = matches!(op, frc_ir::IntBinOp::Rotl | frc_ir::IntBinOp::Rotr);
                        let count = (t.bits() >= 32 || rotate).then_some(*rhs);
                        rcx_fixed.push((2 * pos, [count.map(Value::index), None]));
                        rcx_fixed.push((2 * pos + 1, [count.map(Value::index), None]));
                        counts.extend(count);
                        if let Some(ValueDef::Inst(ci)) = count.map(|c| f.value_def(c)) {
                            if let InstKind::Cast { op: frc_ir::CastOp::Sext | frc_ir::CastOp::Zext | frc_ir::CastOp::Trunc, arg } = f.inst(ci).kind {
                                if f.value_type(arg).is_int() && !count_casts.contains(&ci) {
                                    count_casts.push(ci);
                                }
                            }
                        }
                    }
                    frc_ir::IntBinOp::Sdiv | frc_ir::IntBinOp::Udiv | frc_ir::IntBinOp::Srem | frc_ir::IntBinOp::Urem => {
                        // `mov rax, lhs; cqo; div rhs; mov dst, rax/rdx`: the
                        // dividend is read before rdx is written (it may be
                        // there when it dies here, unless it is the divisor
                        // too), the result written after.
                        rdx_fixed.push((2 * pos, [l.filter(|_| lhs != rhs), r]));
                        rdx_fixed.push((2 * pos + 1, [r, None]));
                    }
                    frc_ir::IntBinOp::Umulhi => {
                        // `mov rax, lhs; mul rhs; mov dst, rdx` (audit R3a):
                        // `mul` writes rdx:rax after reading both operands.
                        // The first operand may be in rdx when it dies here
                        // (read into rax first); the second stays live until
                        // the result is defined (a two-address instruction),
                        // so it never gets rdx; the result is written last.
                        rdx_fixed.push((2 * pos, [l, r]));
                        rdx_fixed.push((2 * pos + 1, [r, None]));
                    }
                    _ => {}
                }
            }
            if features.alloc_rcx_rdx && f.inst(i).kind.is_atomic() {
                // G9: the emitter uses rdx (and rax) for the value an atomic
                // operation stores and the old value it returns, and reads
                // the address after writing rdx: only the result (written
                // last) may be there.
                let r = f.inst(i).result.map(Value::index);
                rdx_fixed.push((2 * pos, [r, None]));
                rdx_fixed.push((2 * pos + 1, [r, None]));
            }
            match &f.inst(i).kind {
                InstKind::Call { .. } | InstKind::CallIndirect { .. } => {
                    clobbers.push(pos);
                    clobber_insts.push((i, b));
                }
                InstKind::Memcpy { size, .. } | InstKind::Memset { size, .. } if *size > INLINE_MEM_LIMIT => {
                    clobbers.push(pos);
                    clobber_insts.push((i, b));
                }
                // G10: the general-dynamic TLS access calls `__tls_get_addr`
                // (an unused one emits nothing, like any pure instruction).
                InstKind::GlobalAddr(g) if m.global(*g).thread_local && f.inst(i).result.is_some_and(|r| use_counts[r.index()] > 0) => {
                    clobbers.push(pos);
                    clobber_insts.push((i, b));
                }
                // G11: an inline `asm` is a call for the code around it:
                // its operands are loaded into the registers it names just
                // before it, and it may change any caller-saved register
                // (the callee-saved ones it names are saved around it).
                InstKind::Asm(_) => {
                    clobbers.push(pos);
                    clobber_insts.push((i, b));
                }
                _ => {}
            }
            pos += 1;
        }
        term_pos[b.index()] = pos;
        pos += 1;
    }

    // Liveness: the blocks every allocatable value is live into, found by
    // path exploration from its uses (SSA: walk up the predecessors of a
    // use's block until the block that defines the value; Brandner et al.,
    // "Computing Liveness Sets for SSA-Form Programs", 2011). The cost is
    // proportional to the size of the live-in sets. (The bit-vector data
    // flow it replaces cost blocks × values per round: 150–250 ms for one
    // function of 10 000 blocks and 100 000 values.) Every list is sorted.
    let succs = |b: Block| f.terminator(b).map(Terminator::successors).unwrap_or_default();
    let preds = frc_ir::cfg::predecessors(f);
    let mut def_block = vec![usize::MAX; n];
    for &b in &f.layout {
        for &p in &f.block(b).params {
            def_block[p.index()] = b.index();
        }
        for &i in &f.block(b).insts {
            // A `result2` value is defined by its call (same block).
            if let Some(r) = f.inst(i).result {
                def_block[r.index()] = b.index();
            }
            for r in seconds.get(&i).into_iter().flatten() {
                def_block[r.index()] = b.index();
            }
        }
    }
    let mut uses: Vec<(u32, u32)> = Vec::new(); // (value, block of a use outside its definition's block)
    for &b in &f.layout {
        let bi = b.index();
        let mut note = |v: Value| {
            if alloc_needed[v.index()] && def_block[v.index()] != bi {
                uses.push((v.0, bi as u32));
            }
        };
        for &i in &f.block(b).insts {
            for v in f.inst(i).kind.operands().flat_map(expand).flatten() {
                note(v);
            }
        }
        if let Some(t) = f.terminator(b) {
            for v in t.operands() {
                note(v);
            }
        }
    }
    uses.sort_unstable();
    uses.dedup();
    let mut live_in: Vec<Vec<u32>> = vec![Vec::new(); nblocks];
    let mut stack: Vec<usize> = Vec::new();
    for &(v, b) in &uses {
        stack.push(b as usize);
        while let Some(b) = stack.pop() {
            if b == def_block[v as usize] || live_in[b].last() == Some(&v) {
                continue;
            }
            live_in[b].push(v);
            stack.extend(preds[b].iter().map(|p| p.index()));
        }
    }

    // Live ranges with holes, on doubled positions: an instruction at
    // position p uses its operands at 2p and defines its result at 2p —
    // except a two-address instruction (see `two_address` below), whose
    // result is defined at 2p+1 and whose operands other than the first
    // stay live until 2p+1, so that only the first operand can hand its
    // register to the result.
    // Move coalescing hints. Two-address instructions: the result may take
    // the register of its first operand when that operand dies right
    // there (the emitter copies the first operand into the destination
    // before it reads any other operand). Block parameters and the
    // arguments passed to them prefer each other's registers.
    let mut two_address: Vec<Option<Value>> = vec![None; n];
    // Results of casts: their two-address hint comes after the ABI and
    // block-parameter hints (see the preferences below).
    let mut cast_result = vec![false; n];
    let mut related: Vec<Vec<Value>> = vec![Vec::new(); n];
    // One set for every block, emptied through the list of what was put in.
    let mut live = BitSet::new(n);
    let mut touched: Vec<usize> = Vec::new();
    for &b in &f.layout {
        // Which operands die at their instruction: walk the block backwards
        // from its live-out set. For a commutative operation whose second
        // operand dies and whose first does not, the second becomes the
        // "first" (the emitter then computes `dst = rhs op lhs`).
        for v in touched.drain(..) {
            live.remove(v);
        }
        for sb in succs(b) {
            for &v in &live_in[sb.index()] {
                live.insert(v as usize);
                touched.push(v as usize);
            }
        }
        if let Some(t) = f.terminator(b) {
            for v in t.operands() {
                live.insert(v.index());
                touched.push(v.index());
            }
        }
        let is_live = |live: &BitSet, v: Value| (live.words[v.index() / 64] >> (v.index() % 64)) & 1 == 1;
        for &i in f.block(b).insts.iter().rev() {
            let d = f.inst(i);
            if let Some(r) = d.result {
                let first = match d.kind {
                    InstKind::IntBinary { op, lhs, rhs } if !op.can_trap() => {
                        let commutative = matches!(op, frc_ir::IntBinOp::Add | frc_ir::IntBinOp::Mul | frc_ir::IntBinOp::And | frc_ir::IntBinOp::Or | frc_ir::IntBinOp::Xor);
                        // (A fused load is never the first: the emitter
                        // swaps it to the memory operand, audit R5.)
                        Some(if commutative && lhs != rhs && (fused_loads.contains_key(&lhs) || (is_live(&live, lhs) && !is_live(&live, rhs))) { rhs } else { lhs })
                    }
                    InstKind::FloatBinary { op, lhs, rhs } => {
                        let commutative = matches!(op, frc_ir::FloatBinOp::Fadd | frc_ir::FloatBinOp::Fmul);
                        Some(if commutative && lhs != rhs && is_live(&live, lhs) && !is_live(&live, rhs) { rhs } else { lhs })
                    }
                    InstKind::PtrAdd { ptr, .. } => Some(ptr),
                    InstKind::Ineg(v) | InstKind::Bnot(v) | InstKind::IntUnary { op: frc_ir::IntUnOp::Bswap, arg: v } => Some(v),
                    InstKind::Cast { arg, .. } if count_casts.contains(&i) => Some(arg),
                    // An integer extension, truncation or pointer cast reads
                    // its operand in its one instruction (or copy) before it
                    // writes the result: the result may take the operand's
                    // register (audit R6c; a truncation then emits nothing).
                    InstKind::Cast { op: frc_ir::CastOp::Sext | frc_ir::CastOp::Zext | frc_ir::CastOp::Trunc | frc_ir::CastOp::IntToPtr | frc_ir::CastOp::PtrToInt, arg } if features.coalesce_casts && (f.value_type(arg).is_int() || f.value_type(arg).is_ptr()) => Some(arg),
                    _ => None,
                };
                if features.coalesce {
                    two_address[r.index()] = first;
                    cast_result[r.index()] = first.is_some() && matches!(d.kind, InstKind::Cast { .. });
                }
                live.remove(r.index());
            }
            for r in seconds.get(&i).into_iter().flatten() {
                live.remove(r.index());
            }
            for v in d.kind.operands().flat_map(expand).flatten() {
                live.insert(v.index());
                touched.push(v.index());
            }
        }
        if let Some(t) = f.terminator(b) {
            let edges: Vec<(Block, &[Value])> = match t {
                Terminator::Br { target, args } => vec![(*target, args.as_slice())],
                Terminator::CondBr { then, then_args, els, els_args, .. } => vec![(*then, then_args.as_slice()), (*els, els_args.as_slice())],
                _ => Vec::new(),
            };
            for (target, args) in edges.into_iter().filter(|_| features.coalesce) {
                for (&p, &a) in f.block(target).params.iter().zip(args) {
                    related[p.index()].push(a);
                    related[a.index()].push(p);
                }
            }
        }
    }
    // Fixed-register preferences: a parameter arrives in its argument
    // register and a call argument leaves in one; a value that gets that
    // register (when it is in the value's pool and free) needs no move
    // there. Without them the parameters were assigned in pool order
    // (`rsi` first), and a two-parameter function began by swapping
    // `rdi` and `rsi` through `rax`.
    let mut fixed: Vec<Option<u8>> = vec![None; n];
    if features.coalesce && features.abi_hints {
        let mut prefer = |list: Vec<(Value, Option<u8>)>| {
            for (v, r) in list {
                if let (Some(r), None) = (r, fixed[v.index()]) {
                    fixed[v.index()] = Some(r);
                }
            }
        };
        if let Some(entry) = f.entry() {
            let params = &f.block(entry).params;
            prefer(arg_registers(params.iter().enumerate().map(|(k, &p)| (p, f.value_type(p), f.sig.ext_of(k)))));
        }
        for &b in &f.layout {
            for &i in &f.block(b).insts {
                let (sig, args) = match &f.inst(i).kind {
                    InstKind::Call { callee, args } => (&m.func(*callee).sig, args),
                    InstKind::CallIndirect { sig, args, .. } => (&f.signatures[sig.index()], args),
                    _ => continue,
                };
                prefer(arg_registers(args.iter().enumerate().map(|(k, &a)| (a, f.value_type(a), sig.ext_of(k)))));
            }
        }
    }
    // Shift counts that may stay in rcx prefer it (`counts` is empty
    // without `alloc_rcx_rdx`).
    let mut is_count = vec![false; n];
    if features.coalesce {
        for &v in &counts {
            is_count[v.index()] = true;
        }
    }
    let use_pos = |i: Inst, v: Value| -> u32 {
        let p = 2 * inst_pos[i.index()];
        match f.inst(i).result.and_then(|r| two_address[r.index()]) {
            Some(first) if first != v => p + 1,
            _ => p,
        }
    };
    let def_pos = |i: Inst| -> u32 {
        let p = 2 * inst_pos[i.index()];
        if f.inst(i).result.is_some_and(|r| two_address[r.index()].is_some()) { p + 1 } else { p }
    };
    // Ranges per value, built backwards (blocks and instructions are
    // visited in reverse layout order), so in descending order: the range
    // that a new one may merge with is the last. Reversed afterwards.
    let mut ranges: Vec<Vec<(u32, u32)>> = vec![Vec::new(); n];
    // Add [from, to] below the existing ranges, merging with the lowest
    // when they meet.
    let add_range = |ranges: &mut Vec<Vec<(u32, u32)>>, v: usize, from: u32, to: u32| {
        let r = &mut ranges[v];
        if let Some(low) = r.last_mut() {
            if to + 1 >= low.0 {
                low.0 = low.0.min(from);
                low.1 = low.1.max(to);
                return;
            }
        }
        r.push((from, to));
    };
    // The definition shortens the range that reaches it.
    let set_from = |ranges: &mut Vec<Vec<(u32, u32)>>, v: usize, from: u32| {
        let r = &mut ranges[v];
        match r.last_mut() {
            Some(low) => low.0 = low.0.max(from).min(low.1),
            None => r.push((from, from)),
        }
    };
    let mut out: Vec<u32> = Vec::new();
    for &b in f.layout.iter().rev() {
        let bi = b.index();
        let (bs, te) = (2 * block_start[bi], 2 * term_pos[bi]);
        out.clear();
        for s in succs(b) {
            out.extend_from_slice(&live_in[s.index()]);
        }
        out.sort_unstable();
        out.dedup();
        for &v in &out {
            add_range(&mut ranges, v as usize, bs, te);
        }
        if let Some(t) = f.terminator(b) {
            for v in t.operands() {
                if alloc_needed[v.index()] {
                    add_range(&mut ranges, v.index(), bs, te);
                }
            }
        }
        for &i in f.block(b).insts.iter().rev() {
            let d = f.inst(i);
            if let Some(r) = d.result.filter(|_| !matches!(d.kind, InstKind::Result2(_))) {
                if alloc_needed[r.index()] {
                    set_from(&mut ranges, r.index(), def_pos(i));
                }
            }
            for r in seconds.get(&i).into_iter().flatten() {
                if alloc_needed[r.index()] {
                    set_from(&mut ranges, r.index(), 2 * inst_pos[i.index()]);
                }
            }
            for v in d.kind.operands().flat_map(expand).flatten() {
                if alloc_needed[v.index()] {
                    // (An address component is used by the load or store.)
                    add_range(&mut ranges, v.index(), bs, use_pos(i, v));
                }
            }
        }
        for &p in &f.block(b).params {
            if alloc_needed[p.index()] {
                set_from(&mut ranges, p.index(), bs);
            }
        }
    }
    for r in &mut ranges {
        r.reverse();
    }
    let clobbers: Vec<u32> = clobbers.iter().map(|c| 2 * c).collect();
    // Is a call (a clobber) strictly inside one of the ranges?
    let crosses = |r: &[(u32, u32)]| -> bool {
        r.iter().any(|&(s, e)| {
            let i = clobbers.partition_point(|&c| c <= s);
            i < clobbers.len() && clobbers[i] < e
        })
    };
    // (Both lists are sorted and disjoint: skip the ranges of `a` that end
    // before `b` starts.)
    fn intersects(a: &[(u32, u32)], b: &[(u32, u32)]) -> bool {
        let Some(&(b0, _)) = b.first() else { return false };
        let (mut i, mut j) = (a.partition_point(|r| r.1 < b0), 0);
        while i < a.len() && j < b.len() {
            if a[i].1 < b[j].0 {
                i += 1;
            } else if b[j].1 < a[i].0 {
                j += 1;
            } else {
                return true;
            }
        }
        false
    }
    fn covers(r: &[(u32, u32)], pos: u32) -> bool {
        let k = r.partition_point(|x| x.1 < pos);
        k < r.len() && r[k].0 <= pos
    }
    // Calls strictly inside a range: `clobbers[lo..hi]`; the cost of saving
    // and restoring around them from prefix sums (two accesses each,
    // weighted by the call's loop depth).
    let inside = |s: u32, e: u32| (clobbers.partition_point(|&c| c <= s), clobbers.partition_point(|&c| c < e));
    let mut save_prefix = vec![0f64; clobbers.len() + 1];
    for (k, (_, cb)) in clobber_insts.iter().enumerate() {
        save_prefix[k + 1] = save_prefix[k] + 2.0 * w_of(*cb);
    }

    // Linear scan over intervals with holes (Wimmer & Franz): `active`
    // intervals cover the current position, `inactive` ones are in a hole
    // and resume later. A register is free for the current interval when
    // no active interval holds it and no inactive one holding it meets the
    // current interval again.
    #[derive(Clone, Copy)]
    struct Iv {
        v: usize,
        s: u32,
        e: u32,
        float: bool,
        cross: bool,
    }
    let mut ivs: Vec<Iv> = (0..n)
        .filter(|&v| alloc_needed[v] && !ranges[v].is_empty())
        .map(|v| {
            let float = is_float(f.value_type(Value(v as u32)));
            let r = &ranges[v];
            Iv { v, s: r[0].0, e: r[r.len() - 1].1, float, cross: crosses(r) }
        })
        .collect();
    ivs.sort_by_key(|iv| (iv.s, iv.v));
    let mut active: Vec<(Iv, u8)> = Vec::new();
    let mut inactive: Vec<(Iv, u8)> = Vec::new();
    let mut spilled: Vec<Iv> = Vec::new();
    let mut split_values: Vec<Iv> = Vec::new();
    // Spill priority: weighted uses per position of the interval. The
    // value with the lowest density is the cheapest to keep in memory.
    let density = |iv: &Iv| weight[iv.v] / f64::from(iv.e - iv.s + 1);
    let xmm_pool: Vec<u8> = (0..14).collect();
    let callee_pool: Vec<u8> = GPR_CALLEE_SAVED.iter().map(|g| g.0).collect();
    let mut any_pool: Vec<u8> = match (features.alloc_rcx_rdx, features.rex_order) {
        (true, true) => GPR_ANY_REX_ORDER.iter().map(|g| g.0).collect(),
        (true, false) => GPR_ANY_RCX_RDX.iter().map(|g| g.0).collect(),
        (false, _) => GPR_ANY.iter().map(|g| g.0).collect(),
    };
    // Audit R4c: `r11` after the other caller-saved registers (it needs a
    // REX prefix, like r8-r10), or first (`r11-order` off: a stress test).
    if r11.is_some() {
        let at = if features.r11_order { any_pool.iter().position(|&r| r == RBX.0).unwrap_or(any_pool.len()) } else { 0 };
        any_pool.insert(at, R11.0);
    }
    // Fixed intervals of r11, like those of rcx and rdx: the positions
    // where an earlier try's code wrote it.
    let mut r11_fixed: Vec<(u32, [Option<usize>; 2])> = r11.map(|b| b.spans.iter().flat_map(|&(lo, hi, kept, died)| (2 * lo..=2 * hi + 1).map(move |p| (p, [kept.map(Value::index), died.map(Value::index)]))).collect()).unwrap_or_default();
    r11_fixed.sort_by_key(|e| e.0);
    // Does a fixed position that does not allow `v` meet the ranges `me`?
    let fixed_meets = |list: &[(u32, [Option<usize>; 2])], me: &[(u32, u32)], v: usize| {
        me.iter().any(|&(s, e)| {
            let mut k = list.partition_point(|c| c.0 < s);
            while k < list.len() && list[k].0 <= e {
                if !list[k].1.contains(&Some(v)) {
                    return true;
                }
                k += 1;
            }
            false
        })
    };
    // Audit R4c: values that `r11` comes last for — those whose
    // two-address result (which may share their register) an earlier try
    // kept out of `r11`: in `r11`, the value would cost a copy there. Only
    // the next result, not the whole chain of them: keeping whole chains
    // out of `r11` leaves it idle where registers are scarce (measured in
    // `docs/COMPAT_AUDIT.md` §45.3: fewer copies, more spills).
    let mut r11_last = vec![false; if r11.is_some() { n } else { 0 }];
    if let Some(b) = r11 {
        for (y, x) in two_address.iter().enumerate() {
            if let Some(x) = x {
                r11_last[x.index()] |= b.values.contains(&Value(y as u32)) || fixed_meets(&r11_fixed, &ranges[y], y);
            }
        }
    }
    let mut newly_inactive: Vec<(Iv, u8)> = Vec::new();
    for iv in ivs {
        let pos = iv.s;
        // Advance the sets to `pos` (in place; the order of both lists is
        // kept, it decides ties).
        active.retain(|&(a, r)| {
            if a.e < pos {
                false
            } else if covers(&ranges[a.v], pos) {
                true
            } else {
                newly_inactive.push((a, r));
                false
            }
        });
        inactive.retain(|&(a, r)| {
            if a.e < pos {
                false
            } else if covers(&ranges[a.v], pos) {
                active.push((a, r));
                false
            } else {
                true
            }
        });
        inactive.append(&mut newly_inactive);
        let me = &ranges[iv.v];
        // A remat candidate live across a call is recomputed after it
        // rather than kept in a callee-saved register or saved around it.
        if remat[iv.v].is_some() && iv.cross {
            spilled.push(iv);
            continue;
        }
        // Which registers of this interval's class are taken: by how many
        // active intervals (and which one), or by an inactive interval that
        // meets this one again.
        let mut act_count = [0u8; 16];
        let mut act_owner = [usize::MAX; 16];
        for (a, r) in &active {
            if a.float == iv.float {
                act_count[*r as usize] += 1;
                act_owner[*r as usize] = a.v;
            }
        }
        let mut inact_block = [false; 16];
        for (a, r) in &inactive {
            if a.float == iv.float && !inact_block[*r as usize] && intersects(&ranges[a.v], me) {
                inact_block[*r as usize] = true;
            }
        }
        if !iv.float {
            inact_block[RCX.0 as usize] |= fixed_meets(&rcx_fixed, me, iv.v);
            inact_block[RDX.0 as usize] |= fixed_meets(&rdx_fixed, me, iv.v);
            // (Values the emitted code wrote `r11` over in an earlier try,
            // and positions where it wrote `r11`.)
            inact_block[R11.0 as usize] |= r11.is_some_and(|b| b.values.contains(&Value(iv.v as u32))) || fixed_meets(&r11_fixed, me, iv.v);
        }
        // Is register `r` free for it, ignoring the active interval `except`?
        let usable = |r: u8, except: Option<usize>| -> bool {
            let r = r as usize;
            !inact_block[r] && (act_count[r] == 0 || (act_count[r] == 1 && Some(act_owner[r]) == except))
        };
        // A value live across calls without a callee-saved register (floats
        // never have one) may still live in a caller-saved register, saved
        // to memory around every call it crosses, when that costs less
        // than a memory access at every use (both weighted by loop depth).
        let split_ok = iv.cross && {
            let save_cost: f64 = me.iter().map(|&(s, e)| inside(s, e)).map(|(lo, hi)| save_prefix[hi.max(lo)] - save_prefix[lo]).sum();
            save_cost < weight[iv.v]
        };
        let callee_free = !iv.float && iv.cross && GPR_CALLEE_SAVED.iter().any(|g| usable(g.0, None));
        // Saves around calls are 8 bytes: a vector across a call lives in
        // its (16-byte) spill slot instead.
        let vector = f.value_type(Value(iv.v as u32)).is_vector();
        let split = features.split_calls && split_ok && !callee_free && !vector;
        let pool: &[u8] = if iv.float {
            if iv.cross && !split {
                spilled.push(iv);
                continue;
            }
            &xmm_pool
        } else if iv.cross && !split {
            &callee_pool
        } else {
            &any_pool
        };
        // Preferences: the first operand of a two-address instruction,
        // then values related through block parameters, then the pool.
        let reg_of = |v: Value| match locs[v.index()] {
            Loc::Gpr(g) if !iv.float => Some(g.0),
            Loc::Xmm(x) if iv.float => Some(x.0),
            _ => None,
        };
        // (A shift count prefers rcx first: that saves a copy into cl at
        // every shift, the operand's register one copy at most.)
        let count_first = is_count[iv.v].then_some(RCX.0);
        // A cast writes any register at the same cost (`movzx`, `movsx`,
        // `mov r32`), or is one copy wherever it goes: its operand's
        // register saves at most that copy, an argument register or a
        // block parameter's saves one later. Those come first for it: a
        // compare's `zext` passed as an argument is `movzx ecx, sil`, not
        // `movzx esi, sil; mov rcx, rsi` (audit R6c, measured in
        // `docs/COMPAT_AUDIT.md` §41.2).
        let late = |v: usize| related[v].iter().filter_map(|h| reg_of(*h));
        let (cast_first, cast_related) = if cast_result[iv.v] { (fixed[iv.v], Some(late(iv.v))) } else { (None, None) };
        let preferred = count_first.into_iter().chain(cast_first).chain(cast_related.into_iter().flatten()).chain(two_address[iv.v].and_then(reg_of)).chain(fixed[iv.v]).chain(late(iv.v));
        // (`r11` last, `r11_last` above: after every preference too.)
        let last = !iv.float && r11_last.get(iv.v).copied().unwrap_or(false);
        let pick = preferred.chain(pool.iter().copied()).filter(|&r| !(last && r == R11.0)).chain(last.then_some(R11.0)).find(|r| pool.contains(r) && usable(*r, None));
        let assign = |locs: &mut Vec<Loc>, v: usize, r: u8| {
            locs[v] = if iv.float { Loc::Xmm(Xmm(r)) } else { Loc::Gpr(Gpr(r)) };
        };
        if let Some(r) = pick {
            assign(&mut locs, iv.v, r);
            if split && !(GPR_CALLEE_SAVED.contains(&Gpr(r)) && !iv.float) {
                split_values.push(iv);
            }
            active.push((iv, r));
            continue;
        }
        // No free register: spill the active interval of this class with
        // the lowest priority if it is lower than this one's (and its
        // register is then free for this interval).
        let victim = active
            .iter()
            .enumerate()
            .filter(|(_, (a, r))| a.float == iv.float && pool.contains(r) && usable(*r, Some(a.v)))
            .min_by(|(_, (a, _)), (_, (b, _))| density(a).total_cmp(&density(b)).then(b.e.cmp(&a.e)))
            .map(|(k, _)| k);
        match victim {
            Some(k) if density(&active[k].0) < density(&iv) => {
                let (victim, r) = active.remove(k);
                split_values.retain(|x| x.v != victim.v);
                spilled.push(victim);
                assign(&mut locs, iv.v, r);
                if split && !(GPR_CALLEE_SAVED.contains(&Gpr(r)) && !iv.float) {
                    split_values.push(iv);
                }
                active.push((iv, r));
            }
            _ => spilled.push(iv),
        }
    }
    // Saves around the calls each split value crosses.
    let mut call_saves: HashMap<Inst, Vec<Value>> = HashMap::new();
    for iv in &split_values {
        for &(s, e) in &ranges[iv.v] {
            let (lo, hi) = inside(s, e);
            for (ci, _) in clobber_insts.iter().take(hi).skip(lo) {
                call_saves.entry(*ci).or_default().push(Value(iv.v as u32));
            }
        }
    }
    for v in call_saves.values_mut() {
        v.sort();
    }

    // Spill slots, reused between non-overlapping intervals; split values
    // get one too (their home), but keep their register.
    let mut homes: Vec<Option<u32>> = vec![None; n];
    let is_home: std::collections::HashSet<usize> = split_values.iter().map(|iv| iv.v).collect();
    spilled.extend(split_values.iter().copied());
    spilled.sort_by_key(|iv| (iv.s, iv.v));
    let mut slot_active: Vec<(u32, u32)> = Vec::new(); // (end, slot)
    let mut free_slots: Vec<u32> = Vec::new();
    let mut nslots = 0u32;
    for iv in spilled {
        // A spilled remat candidate is recomputed at its uses.
        if let Some(l) = remat[iv.v] {
            locs[iv.v] = l;
            continue;
        }
        slot_active.retain(|(e, s)| {
            if *e < iv.s {
                free_slots.push(*s);
                false
            } else {
                true
            }
        });
        free_slots.sort_unstable_by(|a, b| b.cmp(a));
        let s = free_slots.pop().unwrap_or_else(|| {
            nslots += 1;
            nslots - 1
        });
        if is_home.contains(&iv.v) {
            homes[iv.v] = Some(s);
        } else {
            locs[iv.v] = Loc::Spill(s);
        }
        slot_active.push((iv.e, s));
    }

    let mut callee_saved: Vec<Gpr> = locs
        .iter()
        .filter_map(|l| match l {
            Loc::Gpr(g) if GPR_CALLEE_SAVED.contains(g) => Some(*g),
            _ => None,
        })
        .collect();
    callee_saved.sort();
    callee_saved.dedup();
    let owners: Vec<(Value, Vec<(u32, u32)>)> = (0..n).filter(|&v| locs[v] == Loc::Gpr(R11)).map(|v| (Value(v as u32), ranges[v].clone())).collect();
    let r11 = (!owners.is_empty()).then(|| R11Values { owners, inst_pos, term_pos, block_start });
    Allocation { addrs, locs, call_saves, homes, spill_slots: nslots, callee_saved, max_stack_args, use_counts, fused_loads, order, wide_spills: f.values.iter().any(|v| v.ty.is_vector()), ymm: f.values.iter().any(|v| v.ty.is_vector() && v.ty.bits() == 256), r11 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frc_ir::{IntBinOp, Linkage, Signature};

    /// Which symbols are reached through the GOT, for an executable and for
    /// a shared library: gcc 15.2's `-fPIE` and `-fPIC` (measured), except
    /// that an undefined hidden symbol goes through the GOT too (gcc refers
    /// to it directly; the linker resolves both).
    #[test]
    fn symbols_reached_through_the_got() {
        use frc_ir::{Global, GlobalInit, SymAttrs, Visibility};
        let vis = |visibility| SymAttrs { visibility, ..Default::default() };
        let global = |linkage, init: Option<GlobalInit>, sym| Global { name: "g".into(), linkage, size: 4, align: 4, init, is_const: false, thread_local: false, sym };
        let weak = SymAttrs { weak: true, ..Default::default() };
        // (global, executable, shared library)
        let globals = [
            (global(Linkage::Local, Some(GlobalInit::Zero), SymAttrs::default()), false, false),
            (global(Linkage::Export, Some(GlobalInit::Zero), SymAttrs::default()), false, true),
            (global(Linkage::Export, Some(GlobalInit::Zero), vis(Visibility::Protected)), false, true),
            (global(Linkage::Export, Some(GlobalInit::Zero), vis(Visibility::Hidden)), false, false),
            (global(Linkage::Export, Some(GlobalInit::Zero), vis(Visibility::Internal)), false, false),
            (global(Linkage::Export, Some(GlobalInit::Zero), weak.clone()), false, true),
            (global(Linkage::Import, None, SymAttrs::default()), true, true),
            (global(Linkage::Import, None, vis(Visibility::Hidden)), true, true),
        ];
        for (g, exe, so) in &globals {
            assert_eq!((global_via_got(g, false), global_via_got(g, true)), (*exe, *so), "{g:?}");
        }
        let mut m = Module::new("t");
        let sig = Signature::new(vec![], None, false);
        let mut func = |linkage, sym: SymAttrs, defined: bool| {
            let fr = m.declare_function(format!("f{}", m.functions.len()), sig.clone(), linkage);
            let f = m.func_mut(fr);
            f.sym = sym;
            if defined {
                let e = f.create_block();
                f.ins(e).ret(None);
            }
            fr
        };
        let funcs = [
            (func(Linkage::Local, SymAttrs::default(), true), false, false),
            (func(Linkage::Export, SymAttrs::default(), true), false, true),
            (func(Linkage::Export, vis(Visibility::Protected), true), false, false),
            (func(Linkage::Export, vis(Visibility::Hidden), true), false, false),
            (func(Linkage::Export, vis(Visibility::Internal), true), false, false),
            (func(Linkage::Export, weak, true), false, true),
            (func(Linkage::Import, SymAttrs::default(), false), true, true),
        ];
        for (fr, exe, so) in funcs {
            let f = m.func(fr);
            assert_eq!((func_via_got(f, false), func_via_got(f, true)), (exe, so), "{} {:?} {:?}", f.name, f.linkage, f.sym);
        }
    }

    #[test]
    fn values_live_across_calls_get_callee_saved_registers() {
        let mut m = Module::new("t");
        let ext = m.declare_function("g", Signature::new(vec![], Some(Type::I32), false), Linkage::Import);
        let fr = m.declare_function("f", Signature::new(vec![Type::I32], Some(Type::I32), false), Linkage::Export);
        {
            let f = m.func_mut(fr);
            let e = f.create_block();
            let x = f.append_block_param(e, Type::I32);
            let one = f.ins(e).iconst(Type::I32, 1);
            let y = f.ins(e).int_binary(IntBinOp::Add, x, one);
            let r = f.ins(e).call(ext, vec![], Some(Type::I32)).unwrap();
            let s = f.ins(e).int_binary(IntBinOp::Add, y, r);
            f.ins(e).ret(Some(s));
        }
        let f = m.func(fr);
        let syms = [Sym(0), Sym(1)];
        let a = allocate(f, &m, &syms, &[]);
        let y = Value(2);
        assert!(matches!(a.locs[y.index()], Loc::Gpr(g) if GPR_CALLEE_SAVED.contains(&g)), "{:?}", a.locs);
        assert_eq!(a.locs[1], Loc::Imm(1));
        assert!(!a.callee_saved.is_empty());
    }

    #[test]
    fn pressure_spills_but_never_shares_live_registers() {
        // 30 values all live at the same time.
        let mut m = Module::new("t");
        let fr = m.declare_function("f", Signature::new(vec![Type::I64], Some(Type::I64), false), Linkage::Export);
        let f = m.func_mut(fr);
        let e = f.create_block();
        let x = f.append_block_param(e, Type::I64);
        let mut vals = Vec::new();
        for _ in 0..30 {
            let v = f.ins(e).int_binary(IntBinOp::Mul, x, x);
            vals.push(v);
        }
        let mut acc = x;
        for v in &vals {
            acc = f.ins(e).int_binary(IntBinOp::Add, acc, *v);
        }
        f.ins(e).ret(Some(acc));
        let f = m.func(fr);
        let a = allocate(f, &m, &[Sym(0)], &[]);
        assert!(a.spill_slots > 0);
        let regs: Vec<Gpr> = vals.iter().filter_map(|v| match a.locs[v.index()] {
            Loc::Gpr(g) => Some(g),
            _ => None,
        }).collect();
        let mut dedup = regs.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(regs.len(), dedup.len(), "simultaneously live values share a register");
    }

    use frc_ir::FloatBinOp;

    fn one_block(params: Vec<Type>, ret: Type, body: impl FnOnce(&mut Function, Block, &[Value], FuncRef) -> Value) -> (Module, FuncRef) {
        let mut m = Module::new("t");
        let ext = m.declare_function("g", Signature::new(vec![], Some(Type::I32), false), Linkage::Import);
        let fr = m.declare_function("f", Signature::new(params.clone(), Some(ret), false), Linkage::Export);
        let f = m.func_mut(fr);
        let e = f.create_block();
        let ps: Vec<Value> = params.iter().map(|t| f.append_block_param(e, *t)).collect();
        let r = body(f, e, &ps, ext);
        f.ins(e).ret(Some(r));
        (m, fr)
    }

    use frc_ir::FuncRef;

    #[test]
    fn two_address_result_takes_the_register_of_its_dying_first_operand() {
        let (m, fr) = one_block(vec![Type::I64, Type::I64], Type::I64, |f, e, p, _| {
            let s = f.ins(e).int_binary(IntBinOp::Sub, p[0], p[1]); // p0, p1 die
            f.ins(e).int_binary(IntBinOp::Xor, s, s)
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        let s = Value(2);
        assert!(matches!(a.locs[s.index()], Loc::Gpr(_)));
        assert_eq!(a.locs[s.index()], a.locs[0], "{:?}", a.locs);
        assert_ne!(a.locs[0], a.locs[1]);
    }

    #[test]
    fn commutative_result_takes_the_register_of_its_dying_second_operand() {
        // `s = a + b` where `a` is still needed and `b` dies: `s` reuses
        // `b`'s register (the emitter computes `b + a`).
        let (m, fr) = one_block(vec![Type::I64, Type::I64], Type::I64, |f, e, p, _| {
            let s = f.ins(e).int_binary(IntBinOp::Add, p[0], p[1]);
            f.ins(e).int_binary(IntBinOp::Sub, s, p[0])
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert_eq!(a.locs[2], a.locs[1], "{:?}", a.locs);
        assert_ne!(a.locs[2], a.locs[0]);
    }

    #[test]
    fn a_float_used_often_after_a_call_is_split_around_it() {
        let (m, fr) = one_block(vec![Type::F64], Type::F64, |f, e, p, g| {
            let x = p[0];
            f.ins(e).call(g, vec![], Some(Type::I32));
            let y = f.ins(e).float_binary(FloatBinOp::Fadd, x, x);
            let z = f.ins(e).float_binary(FloatBinOp::Fmul, y, x);
            f.ins(e).float_binary(FloatBinOp::Fadd, z, x)
        });
        let f = m.func(fr);
        let a = allocate(f, &m, &[Sym(0), Sym(1)], &[]);
        let x = Value(0);
        assert!(matches!(a.locs[0], Loc::Xmm(_)), "{:?}", a.locs);
        let call = f.block(f.layout[0]).insts[0];
        assert_eq!(a.call_saves.get(&call), Some(&vec![x]));
        assert!(a.homes[0].is_some());
    }

    #[test]
    fn a_float_used_once_after_a_call_lives_in_memory() {
        // y is written once and read once (weight 2): a save and a reload
        // around the call would cost as much, so it is simply spilled.
        let (m, fr) = one_block(vec![Type::F64, Type::F64], Type::F64, |f, e, p, g| {
            let y = f.ins(e).float_binary(FloatBinOp::Fadd, p[0], p[1]);
            f.ins(e).call(g, vec![], Some(Type::I32));
            y
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert!(matches!(a.locs[2], Loc::Spill(_)), "{:?}", a.locs);
        assert!(a.call_saves.is_empty());
    }

    #[test]
    fn constants_used_repeatedly_get_registers_and_are_rematerialized_when_spilled() {
        // A float constant used twice is kept in a register when one is free.
        let (m, fr) = one_block(vec![Type::F64], Type::F64, |f, e, p, _| {
            let c = f.ins(e).fconst(Type::F64, 2.5);
            let y = f.ins(e).float_binary(FloatBinOp::Fmul, p[0], c);
            f.ins(e).float_binary(FloatBinOp::Fmul, y, c)
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert!(matches!(a.locs[1], Loc::Xmm(_)), "{:?}", a.locs);
        assert_eq!(a.spill_slots, 0);

        // Used once: rematerialized at the use, as before.
        let (m, fr) = one_block(vec![Type::F64], Type::F64, |f, e, p, _| {
            let c = f.ins(e).fconst(Type::F64, 2.5);
            f.ins(e).float_binary(FloatBinOp::Fmul, p[0], c)
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert_eq!(a.locs[1], Loc::FImm { bits: 2.5f64.to_bits(), double: true });

        // Live across a call: recomputed after it, never saved.
        let (m, fr) = one_block(vec![Type::I64], Type::I64, |f, e, p, g| {
            let c = f.ins(e).iconst(Type::I64, 1 << 40);
            let y = f.ins(e).int_binary(IntBinOp::Add, p[0], c);
            f.ins(e).call(g, vec![], Some(Type::I32));
            let z = f.ins(e).int_binary(IntBinOp::Add, y, c);
            f.ins(e).int_binary(IntBinOp::Add, z, c)
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert_eq!(a.locs[1], Loc::Imm(1 << 40));
        assert!(a.homes[1].is_none());

        // Under pressure (20 floats live at once) the constant loses its
        // register and is rematerialized: no spill slot for it.
        let (m, fr) = one_block(vec![Type::F64], Type::F64, |f, e, p, _| {
            let c = f.ins(e).fconst(Type::F64, 0.5);
            let vals: Vec<Value> = (0..20).map(|_| f.ins(e).float_binary(FloatBinOp::Fmul, p[0], p[0])).collect();
            let mut acc = f.ins(e).float_binary(FloatBinOp::Fadd, p[0], c);
            for v in vals {
                acc = f.ins(e).float_binary(FloatBinOp::Fadd, acc, v);
            }
            f.ins(e).float_binary(FloatBinOp::Fmul, acc, c)
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert!(a.spill_slots > 0);
        assert_eq!(a.locs[1], Loc::FImm { bits: 0.5f64.to_bits(), double: true }, "{:?}", a.locs);
    }

    #[test]
    fn a_load_extended_right_after_it_is_fused_into_the_extension() {
        use frc_ir::CastOp;
        // Fused: the extension is the only use and comes right after the
        // load — also a volatile load (it stays one access of its width).
        for volatile in [false, true] {
            let (m, fr) = one_block(vec![Type::Ptr], Type::I64, |f, e, p, _| {
                let v = f.ins(e).load_volatile(Type::I8, p[0], 3, volatile);
                f.ins(e).cast(CastOp::Sext, v, Type::I64)
            });
            let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
            assert_eq!(a.fused_loads.get(&Value(1)), Some(&(Value(0), 3)), "volatile {volatile}");
            assert_eq!(a.locs[1], Loc::None);
        }
        // Not fused: a second use, something in between, an unused
        // extension (it would emit nothing and lose the load).
        let (m, fr) = one_block(vec![Type::Ptr], Type::I32, |f, e, p, _| {
            let v = f.ins(e).load(Type::I16, p[0], 0);
            let x = f.ins(e).cast(CastOp::Zext, v, Type::I32);
            let y = f.ins(e).cast(CastOp::Sext, v, Type::I32);
            f.ins(e).int_binary(IntBinOp::Add, x, y)
        });
        assert!(allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]).fused_loads.is_empty());
        let (m, fr) = one_block(vec![Type::Ptr, Type::I64], Type::I64, |f, e, p, _| {
            let v = f.ins(e).load(Type::I32, p[0], 0);
            let k = f.ins(e).int_binary(IntBinOp::Add, p[1], p[1]);
            let x = f.ins(e).cast(CastOp::Sext, v, Type::I64);
            f.ins(e).int_binary(IntBinOp::Add, x, k)
        });
        assert!(allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]).fused_loads.is_empty());
        let (m, fr) = one_block(vec![Type::Ptr], Type::Ptr, |f, e, p, _| {
            let v = f.ins(e).load_volatile(Type::I8, p[0], 0, true);
            f.ins(e).cast(CastOp::Zext, v, Type::I64);
            p[0]
        });
        assert!(allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]).fused_loads.is_empty());
    }

    /// `n` values live across the instruction `mid` builds (from `x` and a
    /// count `k` in 0..256 used again after it); returns (module, function,
    /// the values, k, mid's result).
    fn live_across(mid: impl FnOnce(&mut Function, Block, Value, Value) -> Value, n: usize) -> (Module, FuncRef, Vec<Value>, Value, Value) {
        let mut out = (Vec::new(), Value(0), Value(0));
        let (m, fr) = one_block(vec![Type::I64, Type::I64], Type::I64, |f, e, p, _| {
            // (Not two-address: a result that may take its operand's
            // register prefers that one.)
            let t = f.ins(e).cast(frc_ir::CastOp::Trunc, p[1], Type::I8);
            let k = f.ins(e).cast(frc_ir::CastOp::Zext, t, Type::I64);
            let vals: Vec<Value> = (0..n)
                .map(|i| {
                    let c = f.ins(e).iconst(Type::I64, i as i64 + 3);
                    f.ins(e).int_binary(IntBinOp::Mul, p[0], c)
                })
                .collect();
            let r = mid(f, e, p[0], k);
            let mut acc = f.ins(e).int_binary(IntBinOp::Add, r, k);
            for v in &vals {
                acc = f.ins(e).int_binary(IntBinOp::Add, acc, *v);
            }
            out = (vals, k, r);
            acc
        });
        (m, fr, out.0, out.1, out.2)
    }

    fn gpr_of(a: &Allocation, v: Value) -> Option<Gpr> {
        match a.locs[v.index()] {
            Loc::Gpr(g) => Some(g),
            _ => None,
        }
    }

    #[test]
    fn rcx_is_allocated_except_across_a_variable_shift_and_keeps_its_count() {
        // 11 values live across `x << k`: with 12 registers every one of
        // them would fit, but rcx holds the count there.
        let (m, fr, vals, k, r) = live_across(|f, e, x, k| f.ins(e).int_binary(IntBinOp::Shl, x, k), 11);
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert_eq!(gpr_of(&a, k), Some(RCX), "the count prefers rcx: {:?}", a.locs);
        assert_ne!(gpr_of(&a, r), Some(RCX));
        for v in &vals {
            assert_ne!(gpr_of(&a, *v), Some(RCX), "{v} lives across the shift: {:?}", a.locs);
        }
        assert!(vals.iter().any(|v| gpr_of(&a, *v) == Some(RDX)), "rdx is free here: {:?}", a.locs);
        // The count computed after the values that live across the shift:
        // rcx is free when they are allocated, and still not theirs.
        let (m, fr) = one_block(vec![Type::I64, Type::I64], Type::I64, |f, e, p, _| {
            let vals: Vec<Value> = (0..10)
                .map(|i| {
                    let c = f.ins(e).iconst(Type::I64, i + 3);
                    f.ins(e).int_binary(IntBinOp::Mul, p[0], c)
                })
                .collect();
            let t = f.ins(e).cast(frc_ir::CastOp::Trunc, p[1], Type::I8);
            let k = f.ins(e).cast(frc_ir::CastOp::Zext, t, Type::I64);
            let s = f.ins(e).int_binary(IntBinOp::Shl, p[0], k);
            let mut acc = f.ins(e).int_binary(IntBinOp::Add, s, k);
            for v in &vals {
                acc = f.ins(e).int_binary(IntBinOp::Add, acc, *v);
            }
            acc
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        let vals: Vec<Value> = (0..10).map(|i| Value(3 + 2 * i)).collect();
        for v in &vals {
            assert!(matches!(a.locs[v.index()], Loc::Gpr(_) | Loc::Spill(_)), "{v}: {:?}", a.locs);
            assert_ne!(gpr_of(&a, *v), Some(RCX), "{v} lives across the shift: {:?}", a.locs);
        }
        assert_eq!(gpr_of(&a, Value(23)), Some(RCX), "{:?}", a.locs);
        // A shift by a constant does not need cl.
        let (m, fr, vals, _, _) = live_across(
            |f, e, x, _| {
                let c = f.ins(e).iconst(Type::I64, 5);
                f.ins(e).int_binary(IntBinOp::Shl, x, c)
            },
            11,
        );
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert!(vals.iter().any(|v| gpr_of(&a, *v) == Some(RCX)), "{:?}", a.locs);
    }

    #[test]
    fn a_count_extended_from_an_int_takes_rcx_with_its_operand() {
        // `x >> (a + b)` with an int count: sext(a + b) is the count. It
        // takes rcx before the register of the sum (the extension moves it
        // there), so no copy into cl is needed at either shift — while
        // values live across the shifts stay out of rcx.
        use frc_ir::CastOp;
        let (m, fr) = one_block(vec![Type::I64, Type::I64, Type::I64], Type::I64, |f, e, p, _| {
            let a = f.ins(e).cast(CastOp::Trunc, p[1], Type::I32);
            let b = f.ins(e).cast(CastOp::Trunc, p[2], Type::I32);
            let n = f.ins(e).int_binary(IntBinOp::Add, a, b);
            let k = f.ins(e).cast(CastOp::Sext, n, Type::I64);
            let s = f.ins(e).int_binary(IntBinOp::Ushr, p[0], k);
            let t = f.ins(e).int_binary(IntBinOp::Shl, s, k);
            f.ins(e).int_binary(IntBinOp::Add, t, p[0])
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert_eq!(gpr_of(&a, Value(6)), Some(RCX), "{:?}", a.locs);
        assert_ne!(gpr_of(&a, Value(0)), Some(RCX), "{:?}", a.locs);
        // An operand that has to take rcx (every other register is busy)
        // does not keep the count out of it: the extension shares it.
        let (m, fr, _, k, _) = live_across(|f, e, x, k| f.ins(e).int_binary(IntBinOp::Ushr, x, k), 10);
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert_eq!(gpr_of(&a, k), Some(RCX), "{:?}", a.locs);
    }

    #[test]
    fn a_narrow_shift_count_used_later_does_not_get_rcx() {
        // A shift narrower than 32 bits masks ecx in place: its count may
        // not stay in rcx when it is used again.
        use frc_ir::CastOp;
        let (m, fr) = one_block(vec![Type::I64, Type::I64], Type::I64, |f, e, p, _| {
            let x = f.ins(e).cast(CastOp::Trunc, p[0], Type::I8);
            let k = f.ins(e).cast(CastOp::Trunc, p[1], Type::I8);
            let s = f.ins(e).int_binary(IntBinOp::Ushr, x, k);
            let t = f.ins(e).int_binary(IntBinOp::Add, s, k);
            f.ins(e).cast(CastOp::Zext, t, Type::I64)
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        let k = Value(3);
        assert!(matches!(a.locs[k.index()], Loc::Gpr(_)), "{:?}", a.locs);
        assert_ne!(gpr_of(&a, k), Some(RCX), "{:?}", a.locs);
    }

    #[test]
    fn rdx_is_allocated_except_across_a_division() {
        for op in [IntBinOp::Sdiv, IntBinOp::Udiv, IntBinOp::Srem, IntBinOp::Urem] {
            let (m, fr, vals, k, r) = live_across(|f, e, x, k| f.ins(e).int_binary(op, x, k), 11);
            let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
            for v in vals.iter().chain([&k]) {
                assert_ne!(gpr_of(&a, *v), Some(RDX), "{op:?}: {v} meets the division: {:?}", a.locs);
            }
            let _ = r;
            assert!(vals.iter().chain([&k]).any(|v| gpr_of(&a, *v) == Some(RCX)), "{op:?}: rcx is free here: {:?}", a.locs);
        }
    }

    #[test]
    fn a_dividend_that_dies_at_the_division_may_stay_in_rdx() {
        // c arrives in rdx; c - 1 takes its register (two-address) and is
        // the dividend: it is copied to rax before cqo writes rdx. The
        // divisor may not be there, nor a dividend used again.
        let (m, fr) = one_block(vec![Type::I64, Type::I64, Type::I64], Type::I64, |f, e, p, _| {
            let one = f.ins(e).iconst(Type::I64, 1);
            let d = f.ins(e).int_binary(IntBinOp::Sub, p[2], one);
            let q = f.ins(e).int_binary(IntBinOp::Sdiv, d, p[1]);
            f.ins(e).int_binary(IntBinOp::Add, q, p[0])
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert_eq!(gpr_of(&a, Value(4)), Some(RDX), "{:?}", a.locs);
        let (m, fr) = one_block(vec![Type::I64, Type::I64, Type::I64], Type::I64, |f, e, p, _| {
            let one = f.ins(e).iconst(Type::I64, 1);
            let d = f.ins(e).int_binary(IntBinOp::Sub, p[2], one);
            let q = f.ins(e).int_binary(IntBinOp::Sdiv, d, d);
            f.ins(e).int_binary(IntBinOp::Add, q, p[0])
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert_ne!(gpr_of(&a, Value(4)), Some(RDX), "d / d: d is the divisor too: {:?}", a.locs);
        // c (arriving in rdx) divided and used again: not in rdx.
        let (m, fr) = one_block(vec![Type::I64, Type::I64, Type::I64], Type::I64, |f, e, p, _| {
            let q = f.ins(e).int_binary(IntBinOp::Udiv, p[2], p[1]);
            let t = f.ins(e).int_binary(IntBinOp::Add, q, p[0]);
            f.ins(e).int_binary(IntBinOp::Add, t, p[2])
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert!(matches!(a.locs[2], Loc::Gpr(_)), "{:?}", a.locs);
        assert_ne!(gpr_of(&a, Value(2)), Some(RDX), "c is used after its division: {:?}", a.locs);
    }

    #[test]
    fn parameters_three_and_four_stay_in_rdx_and_rcx() {
        let (m, fr) = one_block(vec![Type::I64; 4], Type::I64, |f, e, p, _| {
            let s = f.ins(e).int_binary(IntBinOp::Sub, p[2], p[3]);
            let t = f.ins(e).int_binary(IntBinOp::Mul, p[0], p[1]);
            f.ins(e).int_binary(IntBinOp::Xor, s, t)
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert_eq!((gpr_of(&a, Value(2)), gpr_of(&a, Value(3))), (Some(RDX), Some(RCX)), "{:?}", a.locs);
        // The fourth shifted by the second leaves rcx to the count.
        let (m, fr) = one_block(vec![Type::I64; 4], Type::I64, |f, e, p, _| {
            let s = f.ins(e).int_binary(IntBinOp::Shl, p[3], p[1]);
            f.ins(e).int_binary(IntBinOp::Add, s, p[0])
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert!(matches!(a.locs[3], Loc::Gpr(_)), "{:?}", a.locs);
        assert_ne!(gpr_of(&a, Value(3)), Some(RCX), "{:?}", a.locs);
    }

    /// A compare's `zext` passed as the fourth argument is computed into
    /// rcx (`movzx ecx, sil`), not into its operand's register and copied
    /// (audit R6c: the ABI hint comes before a cast's operand). A
    /// truncation of a parameter that dies there still takes its register.
    #[test]
    fn a_cast_passed_as_an_argument_takes_the_argument_register() {
        use frc_ir::{CastOp, IntCC};
        let mut m = Module::new("t");
        let g = m.declare_function("g", Signature::new(vec![Type::I64, Type::I64, Type::I64, Type::I32], Some(Type::I32), false), Linkage::Import);
        let fr = m.declare_function("f", Signature::new(vec![Type::I64, Type::I64, Type::I64, Type::I64], Some(Type::I32), false), Linkage::Export);
        let f = m.func_mut(fr);
        let e = f.create_block();
        let p: Vec<Value> = (0..4).map(|_| f.append_block_param(e, Type::I64)).collect();
        let c = f.ins(e).icmp(IntCC::Ult, p[0], p[1]);
        let z = f.ins(e).cast(CastOp::Zext, c, Type::I32);
        let r = f.ins(e).call(g, vec![p[0], p[1], p[2], z], Some(Type::I32)).expect("result");
        let t = f.ins(e).cast(CastOp::Trunc, p[3], Type::I32);
        let s = f.ins(e).int_binary(IntBinOp::Add, r, t);
        f.ins(e).ret(Some(s));
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert_eq!(gpr_of(&a, z), Some(RCX), "{:?}", a.locs);
        assert!(matches!(a.locs[t.index()], Loc::Gpr(_)), "{:?}", a.locs);
        assert_eq!(a.locs[t.index()], a.locs[p[3].index()], "{:?}", a.locs);
    }

    #[test]
    fn without_the_feature_rcx_and_rdx_are_never_allocated() {
        let off = Features { alloc_rcx_rdx: false, ..Features::ALL };
        let (m, fr, _, _, _) = live_across(|f, e, x, k| f.ins(e).int_binary(IntBinOp::Add, x, k), 11);
        let a = allocate_with(m.func(fr), &m, &[Sym(0), Sym(1)], &[], off, false);
        assert!(a.spill_slots > 0);
        assert!(a.locs.iter().all(|l| !matches!(l, Loc::Gpr(g) if *g == RCX || *g == RDX)), "{:?}", a.locs);
        // With it: the same function needs fewer spill slots.
        let b = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert!(b.spill_slots < a.spill_slots, "{} vs {}", b.spill_slots, a.spill_slots);
    }

    #[test]
    fn scaled_index_addresses_fold_into_loads() {
        let (m, fr) = one_block(vec![Type::Ptr, Type::I64], Type::I64, |f, e, p, _| {
            let three = f.ins(e).iconst(Type::I64, 3);
            let off = f.ins(e).int_binary(IntBinOp::Shl, p[1], three);
            let a = f.ins(e).ptr_add(p[0], off);
            f.ins(e).load(Type::I64, a, 16)
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        let (off, addr) = (Value(3), Value(4));
        assert_eq!(a.addrs[addr.index()], Some(Addr { base: Value(0), index: Some((Value(1), 8)), disp: 0 }));
        assert_eq!(a.locs[addr.index()], Loc::None);
        assert_eq!(a.locs[off.index()], Loc::None, "the scaled index is folded too");

        // An offset also used elsewhere is computed once and used as index.
        let (m, fr) = one_block(vec![Type::Ptr, Type::I64], Type::I64, |f, e, p, _| {
            let three = f.ins(e).iconst(Type::I64, 3);
            let off = f.ins(e).int_binary(IntBinOp::Shl, p[1], three);
            let a = f.ins(e).ptr_add(p[0], off);
            let v = f.ins(e).load(Type::I64, a, 0);
            f.ins(e).int_binary(IntBinOp::Add, v, off)
        });
        let a = allocate(m.func(fr), &m, &[Sym(0), Sym(1)], &[]);
        assert_eq!(a.addrs[4], Some(Addr { base: Value(0), index: Some((Value(3), 1)), disp: 0 }));
        assert!(matches!(a.locs[3], Loc::Gpr(_)));
    }

    /// Twelve loads from one pointer, then all of them xored: thirteen
    /// integer values live at the last load (the pointer dies there), one
    /// more than the allocatable registers without `r11` (audit R4c).
    fn thirteen_live() -> (Module, FuncRef) {
        one_block(vec![Type::Ptr], Type::I64, |f, e, p, _| {
            let vs: Vec<Value> = (0..12).map(|k| f.ins(e).load(Type::I64, p[0], 8 * k)).collect();
            let mut x = f.ins(e).int_binary(IntBinOp::Xor, vs[0], vs[1]);
            for &v in &vs[2..] {
                x = f.ins(e).int_binary(IntBinOp::Xor, x, v);
            }
            x
        })
    }

    #[test]
    fn r11_holds_a_value_only_when_asked_and_not_where_banned() {
        let (m, fr) = thirteen_live();
        let f = m.func(fr);
        let spills = |a: &Allocation| a.locs.iter().filter(|l| matches!(l, Loc::Spill(_))).count();
        let in_r11 = |a: &Allocation| -> Vec<usize> { (0..a.locs.len()).filter(|&v| a.locs[v] == Loc::Gpr(R11)).collect() };
        let with = |bans: &R11Bans| allocate_r11(f, &m, &[Sym(0), Sym(1)], &[], Features::ALL, false, bans);
        // Without `r11`: one value spilled, none in `r11`.
        let a = allocate(f, &m, &[Sym(0), Sym(1)], &[]);
        assert!(a.r11.is_none() && in_r11(&a).is_empty(), "{:?}", a.locs);
        assert!(spills(&a) >= 1, "{:?}", a.locs);
        // With it: no spill, and `Allocation::r11` lists what is there.
        let b = with(&R11Bans::default());
        assert_eq!(spills(&b), 0, "{:?}", b.locs);
        let owners: Vec<usize> = b.r11.as_ref().expect("a value in r11").owners.iter().map(|(v, _)| v.index()).collect();
        assert_eq!(owners, in_r11(&b));
        // A banned value is kept out of `r11`.
        let v = Value(owners[0] as u32);
        let c = with(&R11Bans { values: [v].into_iter().collect(), spans: vec![] });
        assert_ne!(c.locs[v.index()], Loc::Gpr(R11), "{:?}", c.locs);
        // A span of writes over the whole function keeps every value out…
        let d = with(&R11Bans { values: Default::default(), spans: vec![(0, 100, None, None)] });
        assert!(d.r11.is_none() && in_r11(&d).is_empty(), "{:?}", d.locs);
        // …but the two it names (the result it kept, the value that died).
        let w = Value(owners.last().copied().unwrap_or(0) as u32);
        let e = with(&R11Bans { values: Default::default(), spans: vec![(0, 100, Some(v), Some(w))] });
        assert!(in_r11(&e).iter().all(|&x| x == v.index() || x == w.index()), "{:?}", e.locs);
    }

    #[test]
    fn r11_comes_last_for_a_value_whose_result_is_kept_out_of_it() {
        // `x = a + b; y = x ^ c; ...` (`a` and `b` live on, `x` dies at
        // `y`): once `y` (the two-address result of `x`) is banned from
        // `r11`, `x` does not take `r11` either while another register is
        // free (it would cost a copy at `y`).
        let (m, fr) = one_block(vec![Type::I64, Type::I64, Type::I64], Type::I64, |f, e, p, _| {
            let x = f.ins(e).int_binary(IntBinOp::Add, p[0], p[1]);
            let y = f.ins(e).int_binary(IntBinOp::Xor, x, p[2]);
            let z = f.ins(e).int_binary(IntBinOp::Sub, y, p[0]);
            f.ins(e).int_binary(IntBinOp::Sub, z, p[1])
        });
        let f = m.func(fr);
        let x = Value(3);
        let y = Value(4);
        let stress = Features { r11_order: false, ..Features::ALL };
        let first = allocate_r11(f, &m, &[Sym(0), Sym(1)], &[], stress, false, &R11Bans::default());
        assert_eq!(first.locs[x.index()], Loc::Gpr(R11), "r11 first in the pool: {:?}", first.locs);
        let next = allocate_r11(f, &m, &[Sym(0), Sym(1)], &[], stress, false, &R11Bans { values: [y].into_iter().collect(), spans: vec![] });
        assert_ne!(next.locs[y.index()], Loc::Gpr(R11), "{:?}", next.locs);
        assert_ne!(next.locs[x.index()], Loc::Gpr(R11), "{:?}", next.locs);
        assert_eq!(next.locs[x.index()], next.locs[y.index()], "{:?}", next.locs);
    }
}

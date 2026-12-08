//! Instruction selection and emission: FIR + register allocation → x86-64.

use crate::regalloc::{second_results, Allocation, Loc, R11Span, INLINE_MEM_LIMIT, INT_ARGS, XMM_ARG_REGS};
use frc_codegen::sysv::ArgPlace;
use crate::x64::*;
use frc_ir::{ArgExt, Block, CastOp, FloatBinOp, FloatCC, Function, Inst as FInst, InstKind, IntBinOp, IntCC, Module, StackSlot, Terminator, Type, Value};

mod asm;
mod x87;

const XMM14: Xmm = Xmm(14);
const XMM15: Xmm = Xmm(15);
const XMM0: Xmm = Xmm(0);
const XMM1: Xmm = Xmm(1);

/// SysV return registers of a (first, second) value pair: each value takes
/// the next free register of its own class (`rax`, `rdx` / `xmm0`, `xmm1`).
fn return_regs(first_float: bool, second_float: bool) -> (Dst, Dst) {
    match (first_float, second_float) {
        (false, false) => (Dst::G(RAX), Dst::G(RDX)),
        (true, true) => (Dst::X(XMM0), Dst::X(XMM1)),
        (false, true) => (Dst::G(RAX), Dst::X(XMM0)),
        (true, false) => (Dst::X(XMM0), Dst::G(RAX)),
    }
}

/// Symbols the emitter refers to.
#[allow(missing_debug_implementations)]
pub struct Syms<'a> {
    pub funcs: &'a [Sym],
    pub globals: &'a [Sym],
    pub memcpy: Option<Sym>,
    pub memset: Option<Sym>,
    /// `__tls_get_addr`, when a function accesses a thread-local global.
    pub tls_get_addr: Option<Sym>,
    pub name: &'a (dyn Fn(Sym) -> String + Sync),
    /// The machine code of the module's inline `asm` statements (G11), and
    /// the symbol of every name they refer to.
    pub asm: Option<&'a frc_codegen::asm::Snippets>,
    pub asm_syms: &'a std::collections::HashMap<String, Sym>,
}

#[derive(Debug)]
pub struct Emitted {
    pub code: Code,
    pub listing: Option<String>,
    /// What the peephole pass did.
    pub peephole: crate::peephole::Stats,
    /// CFA instructions of the function's FDE (`unwind.rs`); `None` when
    /// unwind information is turned off.
    pub cfi: Option<Vec<u8>>,
    /// Alignment of the function's start: 32 when its branches were
    /// aligned (their placement assumes it), else 16; at least that of
    /// an inline `asm` template that aligns its code (`Blob::align`).
    pub align: u64,
    /// Audit R4c: values the allocator put in `r11` that the code wrote
    /// `r11` over ("r11 check" below). When there are any, the rest of the
    /// result is not usable: the function is allocated again without them
    /// in `r11` (`lib.rs` `with_r11`).
    pub r11_bans: Vec<Value>,
    /// The spans whose code writes `r11` (`regalloc::R11Span`): the next
    /// try keeps every other value out of `r11` there.
    pub r11_writes: Vec<R11Span>,
}

/// Audit R4c, the r11 check. `r11` is the emitter's second scratch
/// register (results computed before they are stored to their spill slot,
/// addresses, the callee of an indirect call, a `switch` value, …); when
/// the allocator also put values there (`Allocation::r11`), the code of
/// every instruction is looked at once emitted. A *span* is that code: of
/// the positions from the one after the previous span to the
/// instruction's own (so it covers the compares, carries and the call a
/// later instruction emits with it). If anything in a span writes `r11`
/// (`Inst::may_write`), every value in `r11` live in the span is banned —
/// except the span's own result, a value that dies there unharmed, and
/// the destinations of parallel moves:
/// * A result in `r11` is emitted as if spilled to a slot that does not
///   exist (`SENTINEL_SLOT`): the code of a spilled result computes it in
///   `r11` (`dst_gpr`) and stores it last. When that store is the slot's
///   only use in the span, every write of `r11` comes before it, and the
///   span goes straight on to its end from there, the store becomes
///   `mov r11, src` (or goes, when `src` is `r11`); otherwise the result
///   is banned.
/// * A value in `r11` dead after the span is unharmed when nothing after
///   the span's first write of `r11` reads `r11` (`Inst::may_read`): until
///   that write `r11` holds it, and that write may read it (a two-address
///   operation whose operand dies in `r11` and whose result is kept
///   there). Not in a span with parallel moves.
/// * A parallel move (block parameters, call results, incoming parameters)
///   writes a destination in `r11` as the definition of that value; it
///   reads every source before it overwrites it, as for any register.
///   Its moves between two memory locations go through `xmm14` instead of
///   `r11` where a value in `r11` is live in the span or a move has
///   already written `r11` (`r11_busy`); elsewhere through `r11` (2 bytes
///   shorter each: functions with thousands of such moves and a value in
///   `r11` somewhere grew by up to 18 %).
/// Writes outside every span ban every value in `r11`.
#[derive(Default)]
struct R11Check {
    /// The span being emitted: its first and last position (not doubled),
    /// where its code starts in `insts`, the instructions in it that write
    /// `r11` — as a parallel move's destination (`moves`) or otherwise
    /// (`writes`).
    lo: u32,
    hi: u32,
    start: usize,
    writes: Vec<usize>,
    moves: Vec<usize>,
    in_span: bool,
    /// A parallel move is writing its destination `r11`.
    move_dst: bool,
    /// The span's result, in `r11` (emitted as if spilled).
    result: Option<Value>,
    /// `r11` was written outside every span.
    outside: bool,
    bans: Vec<Value>,
    /// The spans that wrote `r11` (`Emitted::r11_writes`).
    spans: Vec<R11Span>,
}

/// The spill slot that does not exist (`R11Check`), and its address.
const SENTINEL_SLOT: u32 = u32::MAX;
const SENTINEL_DISP: i32 = i32::MIN + 0x5ead;

struct Frame {
    slot_off: Vec<i32>,
    spill_off: Vec<i32>,
    pushed: Vec<Gpr>,
    sub: i32,
    /// Variadic functions: rbp-relative offset of the register save area
    /// (176 bytes: rdi, rsi, rdx, rcx, r8, r9, then xmm0–xmm7 in 16-byte
    /// slots), as the SysV `va_list` expects it.
    va_area: Option<i32>,
    /// Variadic functions: integer and SSE registers and stack eightbytes
    /// taken by the fixed parameters (set by the prologue).
    va_used: (i32, i32, i32),
    /// rbp-relative 16-byte home of every used `f80` value (`emit/x87.rs`);
    /// parameters get their incoming stack slot (set by the prologue).
    x87_home: Vec<Option<i32>>,
    /// rbp-relative 16-byte scratch area of functions with `f80` values.
    x87_scratch: i32,
    /// The function has `f80` values (x87 code; `emit/x87.rs`).
    x87: bool,
    /// Functions with `alloca`: the offset from `rsp` of a block just
    /// allocated (the outgoing-argument area rounded up to 16 bytes).
    alloca_base: i32,
    /// Functions with inline `asm` (G11): rbp-relative offset of the asm
    /// area (`emit/asm.rs`): five words for the callee-saved registers a
    /// template may change, then one word per operand value.
    asm_area: i32,
    /// rsp stays `8 * pushed.len() + sub` below the saved rbp in the whole
    /// body: no `alloca` moves it (calls and inline `asm` leave it as they
    /// found it).
    rsp_fixed: bool,
    /// Audit S1b: no frame at all (`Em::needs_no_frame`): no `push rbp;
    /// mov rbp, rsp`, the epilogue is `ret`, rbp keeps the caller's value
    /// and nothing addresses the frame.
    frameless: bool,
}

fn isize_of(t: Type) -> Size {
    match t {
        Type::I1 | Type::I8 => Size::B,
        Type::I16 => Size::W,
        Type::I32 | Type::F32 => Size::D,
        Type::I64 | Type::Ptr | Type::F64 => Size::Q,
        Type::Vector(..) => unreachable!("vectors are not integer operands"),
        // `f80` values never reach here: `emit/x87.rs` handles them.
        Type::F80 => unreachable!("f80 is not an integer operand"),
    }
}

fn opsize(t: Type) -> Size {
    if t.bits() > 32 {
        Size::Q
    } else {
        Size::D
    }
}

fn fits_i32(v: i64) -> bool {
    i32::try_from(v).is_ok()
}

fn int_cond(cc: IntCC) -> Cond {
    match cc {
        IntCC::Eq => Cond::E,
        IntCC::Ne => Cond::Ne,
        IntCC::Slt => Cond::L,
        IntCC::Sle => Cond::Le,
        IntCC::Sgt => Cond::G,
        IntCC::Sge => Cond::Ge,
        IntCC::Ult => Cond::B,
        IntCC::Ule => Cond::Be,
        IntCC::Ugt => Cond::A,
        IntCC::Uge => Cond::Ae,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Dst {
    G(Gpr),
    X(Xmm),
    M(Mem),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum MSrc {
    G(Gpr),
    X(Xmm),
    M(Mem),
    Imm(i64),
    /// A constant of a value of 32 bits or fewer: only its low 32 bits are
    /// defined (`mov r32, imm32` writes them in 5 bytes, where `mov r64,
    /// -1` takes 7; audit R6d).
    Low32(i64),
    FImm(u64),
    Addr(Mem),
    Got(Sym),
}

impl MSrc {
    fn reads(&self, d: &Dst) -> bool {
        match (self, d) {
            (MSrc::G(a), Dst::G(b)) => a == b,
            (MSrc::X(a), Dst::X(b)) => a == b,
            (MSrc::M(a), Dst::M(b)) => a == b,
            _ => false,
        }
    }

    fn is_location(&self) -> bool {
        matches!(self, MSrc::G(_) | MSrc::X(_) | MSrc::M(_))
    }
}

fn same(d: &Dst, s: &MSrc) -> bool {
    s.reads(d)
}

struct Em<'a> {
    f: &'a Function,
    m: &'a Module,
    a: &'a Allocation,
    syms: &'a Syms<'a>,
    code: Code,
    /// The function's instructions, encoded after the peephole pass.
    insts: Vec<Inst>,
    want_listing: bool,
    /// Listing comments for jump tables (by the table's label).
    table_notes: std::collections::HashMap<Label, String>,
    frame: Frame,
    block_label: Vec<Label>,
    fn_index: usize,
    /// `result2` values defined by each call.
    seconds: std::collections::HashMap<FInst, Vec<Value>>,
    /// Integer selects whose condition is the single-use `icmp` right
    /// before them: the compare is emitted with the select (`cmp; cmovcc`)
    /// instead of as `setcc` + `test`.
    select_cmp: std::collections::HashMap<FInst, FInst>,
    /// A fused load (`regalloc::fuse_loads`, `alu_loads`) that some path
    /// asked for in a register (`gpr`): it has none, so that would be wrong
    /// code; the function fails to compile instead.
    fused_misuse: Option<Value>,
    /// `Features::branch_flags`: a branch on a compare that ends its block
    /// but is also used as a value reads the flags of its `cmp`.
    branch_flags: bool,
    /// `Features::mul_pairs`: an `i64` `umulhi` and `mul` of the same
    /// operands, next to each other in their block, share one `mul`.
    mul_pairs: bool,
    /// The first of such a pair (it emits the `mul`), and the second with
    /// the register its half is left in (`rax`: the low half, `rdx`: the
    /// high one).
    mul_first: std::collections::HashSet<FInst>,
    mul_second: std::collections::HashMap<FInst, Gpr>,
    /// `Features::carry_chains`: an add or subtract of a carry or borrow
    /// is `adc`/`sbb` (audit R3b).
    carry_chains: bool,
    /// Those adds and subtracts in the current block, and the instructions
    /// they absorb (the compare, its `zext`, a merged high-half add or
    /// subtract), which emit nothing.
    carry: std::collections::HashMap<FInst, Carry>,
    carry_skip: std::collections::HashSet<FInst>,
    /// `Features::short_epilogues`, `Features::shared_epilogues` (audit
    /// S1a).
    short_epilogues: bool,
    shared_epilogues: bool,
    /// The shared epilogue: its label, and the return block that emits it
    /// (the last in the layout); the other returns jump to it.
    shared_epilogue: Option<(Label, Block)>,
    /// The block whose terminator is being emitted.
    cur_block: Option<Block>,
    /// `Features::tail_calls` (audit S2), and the blocks that end in a
    /// tail call, with the call (`find_tail_calls`).
    tail_feature: bool,
    tail_calls: std::collections::HashMap<Block, FInst>,
    /// `Features::frameless` (audit S1b).
    frameless_feature: bool,
    /// The r11 check (audit R4c; `None` when no value is in `r11`).
    r11: Option<R11Check>,
    /// The instructions each carry chain absorbs (for its span).
    carry_from: std::collections::HashMap<FInst, Vec<FInst>>,
}

/// An add or subtract of a carry (`zext` of `icmp ult x, y`) emitted as
/// `adc`/`sbb` (audit R3b).
#[derive(Debug, Clone, Copy)]
struct Carry {
    /// `sbb` (a subtract) rather than `adc`.
    sub: bool,
    /// `Some((x, y))`: `cmp x, y` sets CF (x <u y) right before; `None`:
    /// CF is still the one the low half's `add`/`sub` left.
    cmp: Option<(Value, Value)>,
    /// The operand the carry is added to (or subtracted from).
    base: Value,
    /// `Some((a, b))` when `base` is `a + b` (`a - b`) merged into the
    /// instruction: `adc`/`sbb` then adds (subtracts) `b` as well.
    merged: Option<(Value, Value)>,
}

/// Can the address of a stack slot reach anything but this function's own
/// loads, stores, compares and block copies (audit S2: after a tail call
/// nothing may point into the popped frame)? Pointers made from a slot's
/// address with `ptr_add` are followed; every other use — a call argument,
/// a stored value, a block argument, a returned value, a cast, a select,
/// inline `asm`, an atomic operation — counts as an escape.
fn stack_escapes(f: &Function) -> bool {
    let mut derived = vec![false; f.values.len()];
    // To a fixed point: the layout need not follow dominance.
    let mut changed = true;
    while changed {
        changed = false;
        for &b in &f.layout {
            for &i in &f.block(b).insts {
                let d = f.inst(i);
                let Some(r) = d.result else { continue };
                let slot = match d.kind {
                    InstKind::StackAddr(_) => true,
                    InstKind::PtrAdd { ptr, .. } => derived[ptr.index()],
                    _ => false,
                };
                if slot && !derived[r.index()] {
                    derived[r.index()] = true;
                    changed = true;
                }
            }
        }
    }
    let slot = |v: Value| derived[v.index()];
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            let escapes = match &f.inst(i).kind {
                InstKind::Load { .. } | InstKind::Icmp { .. } | InstKind::Memcpy { .. } | InstKind::Memset { .. } => false,
                InstKind::PtrAdd { offset, .. } => slot(*offset),
                InstKind::Store { value, .. } => slot(*value),
                kind => kind.operands().any(slot),
            };
            if escapes {
                return true;
            }
        }
        if f.terminator(b).is_some_and(|t| t.operands().any(slot)) {
            return true;
        }
    }
    false
}

/// Audit S1b: the code of a frameless function must leave the frame
/// alone: no push, pop, call or inline `asm` (rsp would be misaligned at a
/// call, and the unwind rows assume CFA = rsp+8 throughout), and no
/// instruction that names rbp or rsp (rbp is the caller's frame pointer
/// there). `Em::needs_no_frame` rules all of this out; this check turns a
/// case it missed into an error instead of wrong code. (The registers are
/// read from the listing text: symbols and labels are left out of it.)
fn check_frameless(insts: &[Inst]) -> Result<(), String> {
    for i in insts {
        let touches = match i {
            Inst::Push(_) | Inst::Pop(_) | Inst::Leave | Inst::CallSym(_) | Inst::CallR(_) | Inst::TlsGd { .. } | Inst::Blob(_) => true,
            Inst::Ret | Inst::TailSym(_) | Inst::TailR(_) | Inst::Bind(_) => false,
            other => format_inst(other, &|_| String::new(), &|_| String::new()).split(|c: char| !c.is_ascii_alphanumeric()).any(|w| matches!(w, "rbp" | "ebp" | "bp" | "bpl" | "rsp" | "esp" | "sp" | "spl")),
        };
        if touches {
            return Err(format!("frameless function: {i:?} uses the frame"));
        }
    }
    Ok(())
}

/// Emit machine code for one defined function.
pub fn emit_function(f: &Function, m: &Module, a: &Allocation, syms: &Syms<'_>, fn_index: usize, want_listing: bool, features: crate::Features) -> Result<Emitted, String> {
    // Frame layout (rbp-relative).
    let k = a.callee_saved.len() as i64;
    let mut off: i64 = 8 * k;
    let va_area = if f.uses_va_start() {
        off = (off + 176 + 15) / 16 * 16;
        Some(i32::try_from(-off).map_err(|_| "stack frame too large".to_string())?)
    } else {
        None
    };
    let mut slot_off = Vec::with_capacity(f.stack_slots.len());
    for s in &f.stack_slots {
        if s.align > 16 {
            return Err(format!("stack object alignment {} > 16 is not supported", s.align));
        }
        let al = s.align.max(1) as i64;
        off = (off + s.size as i64 + al - 1) / al * al;
        slot_off.push(i32::try_from(-off).map_err(|_| "stack frame too large".to_string())?);
    }
    // `f80` homes: 16 bytes, 16-aligned (rbp is), for every used value but
    // the parameters, plus the x87 scratch area.
    let mut x87_home = vec![None; f.values.len()];
    let mut x87_scratch = 0;
    let x87 = f.values.iter().any(|v| v.ty == Type::F80);
    if x87 {
        let mut is_param = vec![false; f.values.len()];
        for p in f.entry().map(|e| f.block(e).params.as_slice()).unwrap_or_default() {
            is_param[p.index()] = true;
        }
        for (k, v) in f.values.iter().enumerate() {
            if v.ty == Type::F80 && a.use_counts[k] > 0 && !is_param[k] {
                off = (off + 16 + 15) / 16 * 16;
                x87_home[k] = Some(i32::try_from(-off).map_err(|_| "stack frame too large".to_string())?);
            }
        }
        off = (off + 16 + 15) / 16 * 16;
        x87_scratch = i32::try_from(-off).map_err(|_| "stack frame too large".to_string())?;
    }
    // The asm area: big enough for the `asm` with the most operand values.
    let asm_words = f.layout.iter().flat_map(|&b| f.block(b).insts.iter()).filter_map(|&i| if let InstKind::Asm(a) = &f.inst(i).kind { Some(asm::SAVED_WORDS + a.args.len()) } else { None }).max();
    let asm_area = match asm_words {
        Some(w) => {
            off = (off + 8 * w as i64 + 7) / 8 * 8;
            i32::try_from(-off).map_err(|_| "stack frame too large".to_string())?
        }
        None => 0,
    };
    let mut spill_off = Vec::with_capacity(a.spill_slots as usize);
    // A function with vector values has 16-byte spill slots (accessed
    // with `movups`, so 8-byte alignment is enough).
    let spill_bytes: i64 = if a.ymm { 32 } else if a.wide_spills { 16 } else { 8 };
    for _ in 0..a.spill_slots {
        off = (off + spill_bytes + 7) / 8 * 8;
        spill_off.push(i32::try_from(-off).map_err(|_| "stack frame too large".to_string())?);
    }
    let mut outgoing = 8 * i64::from(a.max_stack_args);
    // With `alloca` the outgoing-argument area is rounded up to 16 bytes, so
    // that a block allocated below it ends where the fixed frame begins.
    let has_alloca = f.layout.iter().flat_map(|&b| f.block(b).insts.iter()).any(|&i| matches!(f.inst(i).kind, InstKind::Alloca { .. }));
    if has_alloca {
        outgoing = (outgoing + 15) / 16 * 16;
    }
    let alloca_base = i32::try_from(outgoing).map_err(|_| "stack frame too large".to_string())?;
    let total = (off + outgoing + 15) / 16 * 16;
    let sub = i32::try_from(total - 8 * k).map_err(|_| "stack frame too large".to_string())?;
    let mut em = Em {
        f,
        m,
        a,
        syms,
        code: Code::new(),
        insts: Vec::new(),
        want_listing,
        table_notes: std::collections::HashMap::new(),
        frame: Frame { slot_off, spill_off, pushed: a.callee_saved.clone(), sub, va_area, va_used: (0, 0, 0), x87_home, x87_scratch, x87, alloca_base, asm_area, rsp_fixed: !has_alloca, frameless: false },
        block_label: Vec::new(),
        fn_index,
        seconds: second_results(f),
        select_cmp: std::collections::HashMap::new(),
        fused_misuse: None,
        branch_flags: features.branch_flags,
        mul_pairs: features.mul_pairs,
        mul_first: std::collections::HashSet::new(),
        mul_second: std::collections::HashMap::new(),
        carry_chains: features.carry_chains,
        carry: std::collections::HashMap::new(),
        carry_skip: std::collections::HashSet::new(),
        short_epilogues: features.short_epilogues,
        shared_epilogues: features.shared_epilogues,
        shared_epilogue: None,
        cur_block: None,
        tail_feature: features.tail_calls,
        tail_calls: std::collections::HashMap::new(),
        frameless_feature: features.frameless,
        r11: a.r11.as_ref().map(|_| R11Check::default()),
        carry_from: std::collections::HashMap::new(),
    };
    em.block_label = (0..f.blocks.len()).map(|_| em.code.new_label()).collect();
    em.function()?;
    if let Some(v) = em.fused_misuse {
        return Err(format!("internal: the fused load {v} was read as a register"));
    }
    // Audit R4c: values the code wrote `r11` over (the function is
    // allocated again; nothing else of this result is used).
    if let (Some(c), Some(info)) = (&em.r11, &a.r11) {
        let mut bans = c.bans.clone();
        if c.outside {
            bans.extend(info.owners.iter().map(|(v, _)| *v));
        }
        bans.sort();
        bans.dedup();
        if !bans.is_empty() {
            return Ok(Emitted { code: em.code, listing: None, peephole: crate::peephole::Stats::default(), cfi: None, align: 16, r11_bans: bans, r11_writes: c.spans.clone() });
        }
    }
    // Peephole rules, then encoding with the shortest branches.
    let spills = match (em.frame.spill_off.iter().min(), em.frame.spill_off.iter().max()) {
        (Some(&low), Some(&high)) => (low, high + if a.ymm { 32 } else if a.wide_spills { 16 } else { 8 }),
        _ => (0, 0),
    };
    // (Reload reuse, audit R4a, needs the labels that jump tables reach:
    // other paths join there.)
    let tables: std::collections::HashSet<Label> = em.code.table_targets().collect();
    let (insts, peep) = if features.peephole { crate::peephole::run_with(std::mem::take(&mut em.insts), spills, features.reload_reuse.then_some(&tables)) } else { (std::mem::take(&mut em.insts), crate::peephole::Stats::default()) };
    if em.frame.frameless {
        check_frameless(&insts)?;
    }
    let listing = em.want_listing.then(|| {
        let name = em.syms.name;
        let mut l = Vec::with_capacity(insts.len());
        for i in &insts {
            let text = format_inst(i, name, &|lab| format!(".L{fn_index}_{}", lab.0));
            if matches!(i, Inst::Bind(_)) {
                l.push(text);
            } else {
                l.push(format!("    {text}"));
            }
            if let Inst::Lea { mem: Mem::RipLabel(t), .. } = i {
                if let Some(note) = em.table_notes.get(t) {
                    l.push(format!("    ; {note}"));
                }
            }
        }
        l.join("\n")
    });
    // Branch alignment in the blocks of loops (`x64::Code::assemble`).
    let depth = &crate::layout::loops(f).depth;
    let hot = (features.branch_align && depth.iter().any(|&d| d > 0)).then(|| {
        let mut hot = vec![0u8; em.code.label_count()];
        for &b in &f.layout {
            hot[em.block_label[b.index()].0 as usize] = if depth[b.index()] > 0 { 2 } else { 1 };
        }
        hot
    });
    em.code.assemble_aligned(&insts, features.short_branches, hot.as_deref());
    let cfi = if features.unwind { Some(crate::unwind::cfi_program(&insts, &em.code.inst_offsets)?) } else { None };
    em.code.inst_offsets = Vec::new();
    em.code.inst_pads = Vec::new();
    em.code.finish()?;
    // (Aligned `asm` templates need their alignment from the function's
    // start too.)
    let align = (if hot.is_some() { 32 } else { 16 }).max(crate::x64::Code::blob_align(&insts));
    Ok(Emitted { code: em.code, listing, peephole: peep, cfi, align, r11_bans: Vec::new(), r11_writes: Vec::new() })
}

impl Em<'_> {
    fn e(&mut self, i: Inst) {
        // Leave the upper halves of the ymm registers clean for code
        // outside (SSE code after dirty upper halves runs slower).
        if self.a.ymm && matches!(i, Inst::CallSym(_) | Inst::CallR(_) | Inst::TlsGd { .. } | Inst::Ret | Inst::TailSym(_) | Inst::TailR(_)) {
            self.insts.push(Inst::Vzeroupper);
        }
        if let Some(c) = &mut self.r11 {
            if i.may_write(R11) {
                let k = self.insts.len();
                if !c.in_span {
                    c.outside = true;
                } else if c.move_dst {
                    c.moves.push(k);
                } else {
                    c.writes.push(k);
                }
            }
        }
        self.insts.push(i);
    }

    fn loc(&self, v: Value) -> Loc {
        // (The result of the span being emitted, in `r11`: R11Check.)
        if let Some(c) = &self.r11 {
            if c.result == Some(v) {
                return Loc::Spill(SENTINEL_SLOT);
            }
        }
        self.a.locs[v.index()]
    }

    fn spill_mem(&self, k: u32) -> Mem {
        if k == SENTINEL_SLOT {
            return Mem::base(RBP, SENTINEL_DISP);
        }
        Mem::base(RBP, self.frame.spill_off[k as usize])
    }

    fn slot_mem(&self, s: StackSlot, extra: i32) -> Mem {
        Mem::base(RBP, self.frame.slot_off[s.index()] + extra)
    }

    /// The constant `i` of value `v` in `r`. A value of 32 bits or fewer
    /// needs only its low half: a 32-bit `mov` writes it for every
    /// constant (`int` -1 included).
    fn mov_value_imm(&mut self, r: Gpr, v: Value, i: i64) {
        if self.f.value_type(v).bits() <= 32 {
            self.e(Inst::MovRI { size: Size::D, dst: r, imm: i64::from(i as u32) });
        } else {
            self.mov_imm(r, i);
        }
    }

    fn mov_imm(&mut self, r: Gpr, i: i64) {
        if (0..=i64::from(u32::MAX)).contains(&i) {
            self.e(Inst::MovRI { size: Size::D, dst: r, imm: i });
        } else {
            self.e(Inst::MovRI { size: Size::Q, dst: r, imm: i });
        }
    }

    /// Register holding integer value `v` (materialized into `scratch` if needed).
    fn gpr(&mut self, v: Value, scratch: Gpr) -> Gpr {
        if self.a.fused_loads.contains_key(&v) {
            self.fused_misuse.get_or_insert(v);
        }
        match self.loc(v) {
            Loc::Gpr(r) => r,
            Loc::Spill(k) => {
                let m = self.spill_mem(k);
                self.e(Inst::MovRM { size: Size::Q, dst: scratch, src: m });
                scratch
            }
            Loc::Imm(i) => {
                self.mov_value_imm(scratch, v, i);
                scratch
            }
            Loc::Slot(s) => {
                let m = self.slot_mem(s, 0);
                self.e(Inst::Lea { dst: scratch, mem: m });
                scratch
            }
            Loc::Sym { sym, got: false } => {
                self.e(Inst::Lea { dst: scratch, mem: Mem::Rip { sym, addend: 0 } });
                scratch
            }
            Loc::Sym { sym, got: true } => {
                self.e(Inst::MovRM { size: Size::Q, dst: scratch, src: Mem::Got { sym } });
                scratch
            }
            Loc::FImm { bits, .. } => {
                self.mov_imm(scratch, bits as i64);
                scratch
            }
            Loc::Xmm(x) => {
                self.e(Inst::MovFromXmm { size: Size::Q, dst: scratch, src: x });
                scratch
            }
            Loc::None => scratch,
        }
    }

    fn copy_to(&mut self, dst: Gpr, v: Value) {
        let r = self.gpr(v, dst);
        if r != dst {
            self.e(Inst::MovRR { size: Size::Q, dst, src: r });
        }
    }

    fn dst_gpr(&self, v: Value) -> Gpr {
        match self.loc(v) {
            Loc::Gpr(r) => r,
            _ => R11,
        }
    }

    /// The old value of an atomic operation, in `src` (`rax` or `rdx`), as
    /// the result `r` (a narrow one zero-extended, as loads give it).
    fn atomic_result(&mut self, r: Value, src: Gpr, size: Size) {
        let dg = self.dst_gpr(r);
        match size {
            Size::B | Size::W => self.e(Inst::Movzx { from: size, dst: dg, src: Rm::R(src) }),
            _ => {
                if dg != src {
                    self.e(Inst::MovRR { size: Size::Q, dst: dg, src });
                }
            }
        }
        self.finish_gpr(r, dg);
    }

    fn finish_gpr(&mut self, v: Value, r: Gpr) {
        if let Loc::Spill(k) = self.loc(v) {
            let m = self.spill_mem(k);
            self.e(Inst::MovMR { size: Size::Q, dst: m, src: r });
        }
    }

    /// Register-or-memory form of an integer operand.
    fn int_rm(&mut self, v: Value, scratch: Gpr) -> Rm {
        // A fused load is read by its extension directly from memory.
        if let Some(&(ptr, offset)) = self.a.fused_loads.get(&v) {
            return Rm::M(self.mem_operand(ptr, offset, R11));
        }
        match self.loc(v) {
            Loc::Gpr(r) => Rm::R(r),
            Loc::Spill(k) => Rm::M(self.spill_mem(k)),
            _ => Rm::R(self.gpr(v, scratch)),
        }
    }

    fn alu(&mut self, op: AluOp, size: Size, d: Gpr, rhs: Value, scratch: Gpr) {
        match self.loc(rhs) {
            Loc::Imm(k) if size != Size::Q || fits_i32(k) => self.e(Inst::AluRI { op, size, dst: d, imm: k as i32 }),
            Loc::Spill(k) => {
                let m = self.spill_mem(k);
                self.e(Inst::AluRM { op, size, dst: d, src: m });
            }
            _ => {
                let r = self.gpr(rhs, scratch);
                self.e(Inst::AluRR { op, size, dst: d, src: r });
            }
        }
    }

    fn double(&self, v: Value) -> bool {
        self.f.value_type(v) == Type::F64
    }

    fn xmm(&mut self, v: Value, scratch: Xmm) -> Xmm {
        match self.loc(v) {
            Loc::Xmm(x) => x,
            Loc::Spill(k) => {
                let m = self.spill_mem(k);
                self.e(Inst::SseMov { double: true, dst: scratch, src: XRm::M(m) });
                scratch
            }
            Loc::FImm { bits, .. } => {
                self.mov_imm(R11, bits as i64);
                self.e(Inst::MovToXmm { size: Size::Q, dst: scratch, src: R11 });
                scratch
            }
            _ => scratch,
        }
    }

    fn xsrc(&mut self, v: Value, scratch: Xmm) -> XRm {
        match self.loc(v) {
            Loc::Xmm(x) => XRm::X(x),
            Loc::Spill(k) => XRm::M(self.spill_mem(k)),
            _ => XRm::X(self.xmm(v, scratch)),
        }
    }

    fn dst_xmm(&self, v: Value) -> Xmm {
        match self.loc(v) {
            Loc::Xmm(x) => x,
            _ => XMM15,
        }
    }

    fn finish_xmm(&mut self, v: Value, x: Xmm) {
        if let Loc::Spill(k) = self.loc(v) {
            let m = self.spill_mem(k);
            self.e(Inst::SseStore { double: true, dst: m, src: x });
        }
    }

    /// Register holding vector `v`, loaded into `scratch` when it is spilled.
    fn vreg(&mut self, v: Value, scratch: Xmm) -> Result<Xmm, String> {
        match self.loc(v) {
            Loc::Xmm(x) => Ok(x),
            Loc::Spill(k) => {
                let m = self.spill_mem(k);
                self.e(Inst::VecMov { dst: scratch, src: XRm::M(m) });
                Ok(scratch)
            }
            l => Err(format!("vector value {v} without a register or spill slot ({l:?})")),
        }
    }

    /// Store a vector result computed in `x` to its spill slot if it has one.
    fn vfinish(&mut self, v: Value, x: Xmm) {
        if let Loc::Spill(k) = self.loc(v) {
            let m = self.spill_mem(k);
            self.e(Inst::VecStore { dst: m, src: x });
        }
    }

    /// Instructions on 128-bit vectors (SSE2). Operands are always in
    /// registers: SSE arithmetic with a memory operand needs 16-byte
    /// alignment, which spill slots do not have.
    fn vector_inst(&mut self, kind: &InstKind, r: Option<Value>) -> Result<(), String> {
        match *kind {
            InstKind::Load { ptr, offset, .. } => {
                let r = r.expect("result");
                let mem = self.mem_operand(ptr, offset, R11);
                let x = self.dst_xmm(r);
                self.e(Inst::VecMov { dst: x, src: XRm::M(mem) });
                self.vfinish(r, x);
            }
            InstKind::Store { value, ptr, offset, .. } => {
                let x = self.vreg(value, XMM15)?;
                let mem = self.mem_operand(ptr, offset, R11);
                self.e(Inst::VecStore { dst: mem, src: x });
            }
            InstKind::Splat(v) => {
                let r = r.expect("result");
                let x = self.dst_xmm(r);
                match self.f.value_type(v) {
                    t @ (Type::F32 | Type::F64) => {
                        let a = self.xmm(v, XMM14);
                        if a != x {
                            self.e(Inst::VecMov { dst: x, src: XRm::X(a) });
                        }
                        if t == Type::F32 {
                            self.e(Inst::Shufps { dst: x, src: XRm::X(x), imm: 0 });
                        } else {
                            self.e(Inst::Movlhps { dst: x, src: x });
                        }
                    }
                    Type::I8 | Type::I16 | Type::I32 | Type::I64 if self.loc(v) == Loc::Imm(0) => {
                        self.e(Inst::VecArith { op: VecOp::Pxor, dst: x, src: XRm::X(x) });
                    }
                    t @ (Type::I8 | Type::I16) => {
                        // Duplicate the low byte/word into the low dword.
                        let g = self.gpr(v, RAX);
                        self.e(Inst::MovToXmm { size: Size::D, dst: x, src: g });
                        if t == Type::I8 {
                            self.e(Inst::VecArith { op: VecOp::PunpcklBw, dst: x, src: XRm::X(x) });
                        }
                        self.e(Inst::VecArith { op: VecOp::PunpcklWd, dst: x, src: XRm::X(x) });
                        self.e(Inst::Pshufd { dst: x, src: XRm::X(x), imm: 0 });
                    }
                    Type::I32 => {
                        let g = self.gpr(v, RAX);
                        self.e(Inst::MovToXmm { size: Size::D, dst: x, src: g });
                        self.e(Inst::Pshufd { dst: x, src: XRm::X(x), imm: 0 });
                    }
                    Type::I64 => {
                        let g = self.gpr(v, RAX);
                        self.e(Inst::MovToXmm { size: Size::Q, dst: x, src: g });
                        self.e(Inst::Movlhps { dst: x, src: x });
                    }
                    t => return Err(format!("splat of {}", t.name())),
                }
                self.vfinish(r, x);
            }
            InstKind::IntBinary { op: op @ (IntBinOp::Shl | IntBinOp::Ushr | IntBinOp::Sshr), lhs, rhs } => {
                let r = r.expect("result");
                let lane = self.f.value_type(r).lane().expect("vector");
                let Loc::Imm(k) = self.loc(rhs) else { return Err("vector shift by a non-constant amount".into()) };
                let sop = match (op, lane) {
                    (IntBinOp::Shl, Type::I16) => VecShiftOp::Psllw,
                    (IntBinOp::Ushr, Type::I16) => VecShiftOp::Psrlw,
                    (IntBinOp::Sshr, Type::I16) => VecShiftOp::Psraw,
                    (IntBinOp::Shl, Type::I32) => VecShiftOp::Pslld,
                    (IntBinOp::Ushr, Type::I32) => VecShiftOp::Psrld,
                    (IntBinOp::Sshr, Type::I32) => VecShiftOp::Psrad,
                    (IntBinOp::Shl, Type::I64) => VecShiftOp::Psllq,
                    (IntBinOp::Ushr, Type::I64) => VecShiftOp::Psrlq,
                    _ => return Err(format!("vector {} of {}", op.name(), lane.name())),
                };
                let x = self.dst_xmm(r);
                let a = self.vreg(lhs, XMM14)?;
                if a != x {
                    self.e(Inst::VecMov { dst: x, src: XRm::X(a) });
                }
                self.e(Inst::VecShift { op: sop, dst: x, imm: (k as u64 & u64::from(lane.bits() - 1)) as u8 });
                self.vfinish(r, x);
            }
            InstKind::IntBinary { op, lhs, rhs } => {
                let r = r.expect("result");
                let lane = self.f.value_type(r).lane().expect("vector");
                let vop = match (op, lane) {
                    (IntBinOp::Add, Type::I8) => VecOp::PaddB,
                    (IntBinOp::Add, Type::I16) => VecOp::PaddW,
                    (IntBinOp::Add, Type::I32) => VecOp::PaddD,
                    (IntBinOp::Add, Type::I64) => VecOp::PaddQ,
                    (IntBinOp::Sub, Type::I8) => VecOp::PsubB,
                    (IntBinOp::Sub, Type::I16) => VecOp::PsubW,
                    (IntBinOp::Sub, Type::I32) => VecOp::PsubD,
                    (IntBinOp::Sub, Type::I64) => VecOp::PsubQ,
                    (IntBinOp::UsubSat, Type::I8) => VecOp::PsubusB,
                    (IntBinOp::UsubSat, Type::I16) => VecOp::PsubusW,
                    (IntBinOp::Mul, Type::I16) => VecOp::PmullW,
                    (IntBinOp::And, _) => VecOp::Pand,
                    (IntBinOp::Or, _) => VecOp::Por,
                    (IntBinOp::Xor, _) => VecOp::Pxor,
                    _ => return Err(format!("vector {} of {}", op.name(), lane.name())),
                };
                self.vec_binary(vop, op.is_commutative(), r, lhs, rhs)?;
            }
            InstKind::FloatBinary { op, lhs, rhs } => {
                let r = r.expect("result");
                let d = self.f.value_type(r) == Type::F64X2;
                let (vop, comm) = match op {
                    FloatBinOp::Fadd => (if d { VecOp::AddPd } else { VecOp::AddPs }, true),
                    FloatBinOp::Fsub => (if d { VecOp::SubPd } else { VecOp::SubPs }, false),
                    FloatBinOp::Fmul => (if d { VecOp::MulPd } else { VecOp::MulPs }, true),
                    FloatBinOp::Fdiv => (if d { VecOp::DivPd } else { VecOp::DivPs }, false),
                };
                self.vec_binary(vop, comm, r, lhs, rhs)?;
            }
            InstKind::Icmp { cc, lhs, rhs } => {
                let r = r.expect("result");
                let lane = self.f.value_type(lhs).lane().expect("vector");
                let (eq, gt) = match lane {
                    Type::I8 => (VecOp::PcmpeqB, VecOp::PcmpgtB),
                    Type::I16 => (VecOp::PcmpeqW, VecOp::PcmpgtW),
                    _ => (VecOp::PcmpeqD, VecOp::PcmpgtD),
                };
                // (first operand, second, operation, negate)
                let (a, b, op, not) = match cc {
                    IntCC::Eq => (lhs, rhs, eq, false),
                    IntCC::Ne => (lhs, rhs, eq, true),
                    IntCC::Sgt => (lhs, rhs, gt, false),
                    IntCC::Sle => (lhs, rhs, gt, true),
                    IntCC::Slt => (rhs, lhs, gt, false),
                    IntCC::Sge => (rhs, lhs, gt, true),
                    _ => return Err(format!("vector icmp {} (unsigned compares are rewritten by the vectorizer)", cc.name())),
                };
                if lane == Type::I64 && op != eq {
                    return Err("ordered compare of i64 lanes (needs SSE4.2)".into());
                }
                self.vto(a, XMM15)?;
                let y = self.vreg(b, XMM14)?;
                self.e(Inst::VecArith { op, dst: XMM15, src: XRm::X(y) });
                if lane == Type::I64 {
                    // Both dwords of a lane equal.
                    self.e(Inst::Pshufd { dst: XMM14, src: XRm::X(XMM15), imm: 0xB1 });
                    self.e(Inst::VecArith { op: VecOp::Pand, dst: XMM15, src: XRm::X(XMM14) });
                }
                if not {
                    self.e(Inst::VecArith { op: VecOp::PcmpeqD, dst: XMM14, src: XRm::X(XMM14) });
                    self.e(Inst::VecArith { op: VecOp::Pxor, dst: XMM15, src: XRm::X(XMM14) });
                }
                self.vdone(r, XMM15);
            }
            InstKind::Fcmp { cc, lhs, rhs } => {
                let r = r.expect("result");
                let double = self.f.value_type(lhs).lane() == Some(Type::F64);
                let (a, b, pred) = match cc {
                    FloatCC::Eq => (lhs, rhs, 0),
                    FloatCC::Lt => (lhs, rhs, 1),
                    FloatCC::Le => (lhs, rhs, 2),
                    FloatCC::Ne => (lhs, rhs, 4),
                    FloatCC::Gt => (rhs, lhs, 1),
                    FloatCC::Ge => (rhs, lhs, 2),
                };
                self.vto(a, XMM15)?;
                let y = self.vreg(b, XMM14)?;
                self.e(Inst::VecCmp { double, dst: XMM15, src: XRm::X(y), pred });
                self.vdone(r, XMM15);
            }
            InstKind::Select { cond, then, els } => {
                // els ^ ((els ^ then) & cond), one scratch per step.
                let r = r.expect("result");
                self.vto(els, XMM15)?;
                for (op, v) in [(VecOp::Pxor, then), (VecOp::Pand, cond), (VecOp::Pxor, els)] {
                    let y = self.vreg(v, XMM14)?;
                    self.e(Inst::VecArith { op, dst: XMM15, src: XRm::X(y) });
                }
                self.vdone(r, XMM15);
            }
            InstKind::Cast { op: CastOp::Sitofp, arg } => {
                let r = r.expect("result");
                let y = self.vreg(arg, XMM14)?;
                self.e(Inst::VecArith { op: VecOp::Cvtdq2ps, dst: XMM15, src: XRm::X(y) });
                self.vdone(r, XMM15);
            }
            InstKind::Widen { op, arg, high } => {
                let r = r.expect("result");
                let from = self.f.value_type(arg).lane().expect("vector");
                self.vto(arg, XMM15)?;
                let x = XMM15;
                let unpack = match (from, high) {
                    (Type::I8, false) => VecOp::PunpcklBw,
                    (Type::I8, true) => VecOp::PunpckhBw,
                    (Type::I16, false) => VecOp::PunpcklWd,
                    (Type::I16, true) => VecOp::PunpckhWd,
                    (_, false) => VecOp::PunpcklDq,
                    (_, true) => VecOp::PunpckhDq,
                };
                match (op, from) {
                    (CastOp::Zext, _) => {
                        self.e(Inst::VecArith { op: VecOp::Pxor, dst: XMM14, src: XRm::X(XMM14) });
                        self.e(Inst::VecArith { op: unpack, dst: x, src: XRm::X(XMM14) });
                    }
                    (CastOp::Sext, Type::I32) => {
                        // Sign mask (0 > x) as the high dwords.
                        self.e(Inst::VecArith { op: VecOp::Pxor, dst: XMM14, src: XRm::X(XMM14) });
                        self.e(Inst::VecArith { op: VecOp::PcmpgtD, dst: XMM14, src: XRm::X(x) });
                        self.e(Inst::VecArith { op: unpack, dst: x, src: XRm::X(XMM14) });
                    }
                    (CastOp::Sext, _) => {
                        // Duplicate each lane, then shift the copy's sign in.
                        self.e(Inst::VecArith { op: unpack, dst: x, src: XRm::X(x) });
                        let (sop, k) = if from == Type::I8 { (VecShiftOp::Psraw, 8) } else { (VecShiftOp::Psrad, 16) };
                        self.e(Inst::VecShift { op: sop, dst: x, imm: k });
                    }
                    (CastOp::Sitofp | CastOp::Fpromote, _) => {
                        if high {
                            self.e(Inst::VecArith { op: VecOp::Movhlps, dst: x, src: XRm::X(x) });
                        }
                        let cvt = if op == CastOp::Sitofp { VecOp::Cvtdq2pd } else { VecOp::Cvtps2pd };
                        self.e(Inst::VecArith { op: cvt, dst: x, src: XRm::X(x) });
                    }
                    _ => return Err(format!("widen {}", op.name())),
                }
                self.vdone(r, x);
            }
            InstKind::Narrow { op, lo, hi } => {
                let r = r.expect("result");
                let from = self.f.value_type(lo).lane().expect("vector");
                self.vto(lo, XMM15)?;
                self.vto(hi, XMM14)?;
                match (op, from) {
                    (CastOp::Trunc, Type::I64) => self.e(Inst::Shufps { dst: XMM15, src: XRm::X(XMM14), imm: 0x88 }),
                    (CastOp::Trunc, Type::I32 | Type::I16) => {
                        // Sign-extend the low half of every lane in place, so
                        // the saturating pack keeps it exactly.
                        let (sl, sr, k, pack) = if from == Type::I32 { (VecShiftOp::Pslld, VecShiftOp::Psrad, 16, VecOp::Packssdw) } else { (VecShiftOp::Psllw, VecShiftOp::Psraw, 8, VecOp::Packsswb) };
                        for x in [XMM15, XMM14] {
                            self.e(Inst::VecShift { op: sl, dst: x, imm: k });
                            self.e(Inst::VecShift { op: sr, dst: x, imm: k });
                        }
                        self.e(Inst::VecArith { op: pack, dst: XMM15, src: XRm::X(XMM14) });
                    }
                    (CastOp::Fdemote, _) => {
                        self.e(Inst::VecArith { op: VecOp::Cvtpd2ps, dst: XMM15, src: XRm::X(XMM15) });
                        self.e(Inst::VecArith { op: VecOp::Cvtpd2ps, dst: XMM14, src: XRm::X(XMM14) });
                        self.e(Inst::Movlhps { dst: XMM15, src: XMM14 });
                    }
                    _ => return Err(format!("narrow {}", op.name())),
                }
                self.vdone(r, XMM15);
            }
            ref k => return Err(format!("vector instruction not supported by franker-native: {k:?}")),
        }
        Ok(())
    }

    /// Register holding the 256-bit vector `v`, loaded into `scratch` when
    /// it is spilled.
    fn yreg(&mut self, v: Value, scratch: Xmm) -> Result<Xmm, String> {
        match self.loc(v) {
            Loc::Xmm(x) => Ok(x),
            Loc::Spill(k) => {
                let m = self.spill_mem(k);
                self.e(Inst::AvxMov { dst: scratch, src: XRm::M(m) });
                Ok(scratch)
            }
            l => Err(format!("vector value {v} without a register or spill slot ({l:?})")),
        }
    }

    /// The 256-bit result `r`, computed in `x`, to its location.
    fn ydone(&mut self, r: Value, x: Xmm) {
        match self.loc(r) {
            Loc::Xmm(d) if d != x => self.e(Inst::AvxMov { dst: d, src: XRm::X(x) }),
            Loc::Spill(k) => {
                let m = self.spill_mem(k);
                self.e(Inst::AvxStore { dst: m, src: x });
            }
            _ => {}
        }
    }

    /// Instructions on 256-bit vectors (AVX2, `-m avx2`). Three-operand
    /// VEX forms: results are computed in xmm15 (or written directly) and
    /// moved to their location; operands are registers (spilled ones are
    /// loaded into xmm14/xmm15 first).
    fn avx_inst(&mut self, kind: &InstKind, r: Option<Value>) -> Result<(), String> {
        let lane_of = |s: &Self, v: Value| s.f.value_type(v).lane().expect("vector");
        match *kind {
            InstKind::Load { ptr, offset, .. } => {
                let r = r.expect("result");
                let mem = self.mem_operand(ptr, offset, R11);
                self.e(Inst::AvxMov { dst: XMM15, src: XRm::M(mem) });
                self.ydone(r, XMM15);
            }
            InstKind::Store { value, ptr, offset, .. } => {
                let x = self.yreg(value, XMM15)?;
                let mem = self.mem_operand(ptr, offset, R11);
                self.e(Inst::AvxStore { dst: mem, src: x });
            }
            InstKind::Splat(v) => {
                let r = r.expect("result");
                let t = self.f.value_type(v);
                if t.is_int() && self.loc(v) == Loc::Imm(0) {
                    self.e(Inst::Avx { op: AvxOp::Pxor, dst: XMM15, src1: XMM15, src2: XRm::X(XMM15) });
                } else {
                    let op = match t {
                        Type::F32 => AvxOp::BroadcastSs,
                        Type::F64 => AvxOp::BroadcastSd,
                        Type::I8 => AvxOp::PbroadcastB,
                        Type::I16 => AvxOp::PbroadcastW,
                        Type::I32 => AvxOp::PbroadcastD,
                        Type::I64 => AvxOp::PbroadcastQ,
                        t => return Err(format!("splat of {}", t.name())),
                    };
                    let src = if t.is_float() {
                        self.xmm(v, XMM14)
                    } else {
                        let g = self.gpr(v, RAX);
                        self.e(Inst::MovToXmm { size: if t == Type::I64 { Size::Q } else { Size::D }, dst: XMM14, src: g });
                        XMM14
                    };
                    self.e(Inst::Avx { op, dst: XMM15, src1: XMM15, src2: XRm::X(src) });
                }
                self.ydone(r, XMM15);
            }
            InstKind::IntBinary { op: op @ (IntBinOp::Shl | IntBinOp::Ushr | IntBinOp::Sshr), lhs, rhs } => {
                let r = r.expect("result");
                let lane = lane_of(self, r);
                let Loc::Imm(k) = self.loc(rhs) else { return Err("vector shift by a non-constant amount".into()) };
                let sop = match (op, lane) {
                    (IntBinOp::Shl, Type::I16) => AvxShiftOp::Psllw,
                    (IntBinOp::Ushr, Type::I16) => AvxShiftOp::Psrlw,
                    (IntBinOp::Sshr, Type::I16) => AvxShiftOp::Psraw,
                    (IntBinOp::Shl, Type::I32) => AvxShiftOp::Pslld,
                    (IntBinOp::Ushr, Type::I32) => AvxShiftOp::Psrld,
                    (IntBinOp::Sshr, Type::I32) => AvxShiftOp::Psrad,
                    (IntBinOp::Shl, Type::I64) => AvxShiftOp::Psllq,
                    (IntBinOp::Ushr, Type::I64) => AvxShiftOp::Psrlq,
                    _ => return Err(format!("vector {} of {}", op.name(), lane.name())),
                };
                let a = self.yreg(lhs, XMM14)?;
                self.e(Inst::AvxShift { op: sop, dst: XMM15, src: a, imm: (k as u64 & u64::from(lane.bits() - 1)) as u8 });
                self.ydone(r, XMM15);
            }
            InstKind::IntBinary { op, lhs, rhs } => {
                let r = r.expect("result");
                let lane = lane_of(self, r);
                let aop = match (op, lane) {
                    (IntBinOp::Add, Type::I8) => AvxOp::PaddB,
                    (IntBinOp::Add, Type::I16) => AvxOp::PaddW,
                    (IntBinOp::Add, Type::I32) => AvxOp::PaddD,
                    (IntBinOp::Add, Type::I64) => AvxOp::PaddQ,
                    (IntBinOp::Sub, Type::I8) => AvxOp::PsubB,
                    (IntBinOp::Sub, Type::I16) => AvxOp::PsubW,
                    (IntBinOp::Sub, Type::I32) => AvxOp::PsubD,
                    (IntBinOp::Sub, Type::I64) => AvxOp::PsubQ,
                    (IntBinOp::UsubSat, Type::I8) => AvxOp::PsubusB,
                    (IntBinOp::UsubSat, Type::I16) => AvxOp::PsubusW,
                    (IntBinOp::Mul, Type::I16) => AvxOp::PmullW,
                    (IntBinOp::Mul, Type::I32) => AvxOp::PmullD,
                    (IntBinOp::And, _) => AvxOp::Pand,
                    (IntBinOp::Or, _) => AvxOp::Por,
                    (IntBinOp::Xor, _) => AvxOp::Pxor,
                    _ => return Err(format!("vector {} of {}", op.name(), lane.name())),
                };
                self.avx3(aop, r, lhs, rhs)?;
            }
            InstKind::FloatBinary { op, lhs, rhs } => {
                let r = r.expect("result");
                let d = lane_of(self, r) == Type::F64;
                let aop = match op {
                    FloatBinOp::Fadd => if d { AvxOp::AddPd } else { AvxOp::AddPs },
                    FloatBinOp::Fsub => if d { AvxOp::SubPd } else { AvxOp::SubPs },
                    FloatBinOp::Fmul => if d { AvxOp::MulPd } else { AvxOp::MulPs },
                    FloatBinOp::Fdiv => if d { AvxOp::DivPd } else { AvxOp::DivPs },
                };
                self.avx3(aop, r, lhs, rhs)?;
            }
            InstKind::Icmp { cc, lhs, rhs } => {
                let r = r.expect("result");
                let (eq, gt) = match lane_of(self, lhs) {
                    Type::I8 => (AvxOp::PcmpeqB, AvxOp::PcmpgtB),
                    Type::I16 => (AvxOp::PcmpeqW, AvxOp::PcmpgtW),
                    Type::I32 => (AvxOp::PcmpeqD, AvxOp::PcmpgtD),
                    _ => (AvxOp::PcmpeqQ, AvxOp::PcmpgtQ),
                };
                let (a, b, op, not) = match cc {
                    IntCC::Eq => (lhs, rhs, eq, false),
                    IntCC::Ne => (lhs, rhs, eq, true),
                    IntCC::Sgt => (lhs, rhs, gt, false),
                    IntCC::Sle => (lhs, rhs, gt, true),
                    IntCC::Slt => (rhs, lhs, gt, false),
                    IntCC::Sge => (rhs, lhs, gt, true),
                    _ => return Err(format!("vector icmp {} (unsigned compares are rewritten by the vectorizer)", cc.name())),
                };
                let x = self.yreg(a, XMM14)?;
                let y = self.yreg(b, XMM15)?;
                self.e(Inst::Avx { op, dst: XMM15, src1: x, src2: XRm::X(y) });
                if not {
                    self.e(Inst::Avx { op: AvxOp::PcmpeqD, dst: XMM14, src1: XMM14, src2: XRm::X(XMM14) });
                    self.e(Inst::Avx { op: AvxOp::Pxor, dst: XMM15, src1: XMM15, src2: XRm::X(XMM14) });
                }
                self.ydone(r, XMM15);
            }
            InstKind::Fcmp { cc, lhs, rhs } => {
                let r = r.expect("result");
                let double = lane_of(self, lhs) == Type::F64;
                let (a, b, pred) = match cc {
                    FloatCC::Eq => (lhs, rhs, 0),
                    FloatCC::Lt => (lhs, rhs, 1),
                    FloatCC::Le => (lhs, rhs, 2),
                    FloatCC::Ne => (lhs, rhs, 4),
                    FloatCC::Gt => (rhs, lhs, 1),
                    FloatCC::Ge => (rhs, lhs, 2),
                };
                let x = self.yreg(a, XMM14)?;
                let y = self.yreg(b, XMM15)?;
                self.e(Inst::AvxCmp { double, dst: XMM15, src1: x, src2: XRm::X(y), pred });
                self.ydone(r, XMM15);
            }
            InstKind::Select { cond, then, els } => {
                // els ^ ((els ^ then) & cond).
                let r = r.expect("result");
                let e = self.yreg(els, XMM14)?;
                let t = self.yreg(then, XMM15)?;
                self.e(Inst::Avx { op: AvxOp::Pxor, dst: XMM15, src1: e, src2: XRm::X(t) });
                let c = self.yreg(cond, XMM14)?;
                self.e(Inst::Avx { op: AvxOp::Pand, dst: XMM15, src1: XMM15, src2: XRm::X(c) });
                let e = self.yreg(els, XMM14)?;
                self.e(Inst::Avx { op: AvxOp::Pxor, dst: XMM15, src1: XMM15, src2: XRm::X(e) });
                self.ydone(r, XMM15);
            }
            InstKind::Cast { op: CastOp::Sitofp, arg } => {
                let r = r.expect("result");
                let a = self.yreg(arg, XMM14)?;
                self.e(Inst::Avx { op: AvxOp::Cvtdq2ps, dst: XMM15, src1: XMM15, src2: XRm::X(a) });
                self.ydone(r, XMM15);
            }
            InstKind::Widen { op, arg, high } => {
                let r = r.expect("result");
                let from = lane_of(self, arg);
                // The half of the lanes: the low 128 bits are the xmm
                // register itself.
                let a = self.yreg(arg, XMM14)?;
                let src = if high {
                    self.e(Inst::AvxExtractHigh { dst: XMM14, src: a });
                    XMM14
                } else {
                    a
                };
                let aop = match (op, from) {
                    (CastOp::Sext, Type::I8) => AvxOp::PmovsxBw,
                    (CastOp::Sext, Type::I16) => AvxOp::PmovsxWd,
                    (CastOp::Sext, Type::I32) => AvxOp::PmovsxDq,
                    (CastOp::Zext, Type::I8) => AvxOp::PmovzxBw,
                    (CastOp::Zext, Type::I16) => AvxOp::PmovzxWd,
                    (CastOp::Zext, Type::I32) => AvxOp::PmovzxDq,
                    (CastOp::Sitofp, _) => AvxOp::Cvtdq2pd,
                    (CastOp::Fpromote, _) => AvxOp::Cvtps2pd,
                    _ => return Err(format!("widen {}", op.name())),
                };
                self.e(Inst::Avx { op: aop, dst: XMM15, src1: XMM15, src2: XRm::X(src) });
                self.ydone(r, XMM15);
            }
            InstKind::Narrow { op, lo, hi } => {
                let r = r.expect("result");
                let from = lane_of(self, lo);
                match (op, from) {
                    (CastOp::Trunc, Type::I64) => {
                        let a = self.yreg(lo, XMM15)?;
                        let b = self.yreg(hi, XMM14)?;
                        self.e(Inst::AvxShufps { dst: XMM15, src1: a, src2: b, imm: 0x88 });
                        self.e(Inst::AvxPermq { dst: XMM15, src: XMM15, imm: 0xD8 });
                    }
                    (CastOp::Trunc, Type::I32 | Type::I16) => {
                        // Sign-extend the low half of every lane in place so
                        // the saturating pack keeps it, pack (within each
                        // 128-bit half), put the quadwords in order.
                        let (sl, sr, k, pack) = if from == Type::I32 { (AvxShiftOp::Pslld, AvxShiftOp::Psrad, 16, AvxOp::Packssdw) } else { (AvxShiftOp::Psllw, AvxShiftOp::Psraw, 8, AvxOp::Packsswb) };
                        let a = self.yreg(lo, XMM15)?;
                        self.e(Inst::AvxShift { op: sl, dst: XMM15, src: a, imm: k });
                        self.e(Inst::AvxShift { op: sr, dst: XMM15, src: XMM15, imm: k });
                        let b = self.yreg(hi, XMM14)?;
                        self.e(Inst::AvxShift { op: sl, dst: XMM14, src: b, imm: k });
                        self.e(Inst::AvxShift { op: sr, dst: XMM14, src: XMM14, imm: k });
                        self.e(Inst::Avx { op: pack, dst: XMM15, src1: XMM15, src2: XRm::X(XMM14) });
                        self.e(Inst::AvxPermq { dst: XMM15, src: XMM15, imm: 0xD8 });
                    }
                    (CastOp::Fdemote, _) => {
                        let b = self.yreg(hi, XMM14)?;
                        self.e(Inst::Avx { op: AvxOp::Cvtpd2ps, dst: XMM14, src1: XMM14, src2: XRm::X(b) });
                        let a = self.yreg(lo, XMM15)?;
                        self.e(Inst::Avx { op: AvxOp::Cvtpd2ps, dst: XMM15, src1: XMM15, src2: XRm::X(a) });
                        self.e(Inst::AvxInsertHigh { dst: XMM15, src1: XMM15, src2: XMM14 });
                    }
                    _ => return Err(format!("narrow {}", op.name())),
                }
                self.ydone(r, XMM15);
            }
            ref k => return Err(format!("256-bit vector instruction not supported by franker-native: {k:?}")),
        }
        Ok(())
    }

    /// `r = lhs op rhs` on ymm registers (three-operand).
    fn avx3(&mut self, op: AvxOp, r: Value, lhs: Value, rhs: Value) -> Result<(), String> {
        let a = self.yreg(lhs, XMM14)?;
        let b = self.yreg(rhs, XMM15)?;
        let d = match self.loc(r) {
            Loc::Xmm(d) => d,
            _ => XMM15,
        };
        self.e(Inst::Avx { op, dst: d, src1: a, src2: XRm::X(b) });
        self.ydone(r, d);
        Ok(())
    }

    /// Copy vector `v` into register `x`.
    fn vto(&mut self, v: Value, x: Xmm) -> Result<(), String> {
        let y = self.vreg(v, x)?;
        if y != x {
            self.e(Inst::VecMov { dst: x, src: XRm::X(y) });
        }
        Ok(())
    }

    /// The vector result `r`, computed in `x`, to its location.
    fn vdone(&mut self, r: Value, x: Xmm) {
        let d = self.dst_xmm(r);
        if d != x {
            self.e(Inst::VecMov { dst: d, src: XRm::X(x) });
        }
        self.vfinish(r, d);
    }

    /// `r = lhs op rhs` on vectors, two-address.
    fn vec_binary(&mut self, op: VecOp, commutative: bool, r: Value, lhs: Value, rhs: Value) -> Result<(), String> {
        let x = self.dst_xmm(r);
        // The destination may have taken the second operand's register
        // (a commutative operation whose second operand dies): swap.
        let swapped = commutative && lhs != rhs && self.loc(rhs) == Loc::Xmm(x) && matches!(self.loc(r), Loc::Xmm(_));
        let (lhs, rhs) = if swapped { (rhs, lhs) } else { (lhs, rhs) };
        // Otherwise the second operand is never in the destination; keep a
        // copy if it were, rather than overwrite it.
        let mut b = if lhs != rhs && self.loc(rhs) == Loc::Xmm(x) {
            self.e(Inst::VecMov { dst: XMM14, src: XRm::X(x) });
            Some(XMM14)
        } else {
            None
        };
        let a = self.vreg(lhs, if b.is_some() { XMM15 } else { XMM14 })?;
        if a != x {
            self.e(Inst::VecMov { dst: x, src: XRm::X(a) });
        }
        if b.is_none() {
            b = Some(if lhs == rhs { x } else { self.vreg(rhs, XMM14)? });
        }
        self.e(Inst::VecArith { op, dst: x, src: XRm::X(b.expect("set")) });
        self.vfinish(r, x);
        Ok(())
    }

    /// The memory operand of a load or store: the base is materialized in
    /// `scratch` (r11) when it is not in a register, a folded index in rax.
    fn mem_operand(&mut self, ptr: Value, offset: i32, scratch: Gpr) -> Mem {
        self.addr_with(ptr, offset, scratch, RAX)
    }

    /// [`mem_operand`](Self::mem_operand) with the registers a base and an
    /// index not in registers are put in.
    fn addr_with(&mut self, ptr: Value, offset: i32, scratch: Gpr, index_scratch: Gpr) -> Mem {
        if let Some(a) = self.a.addrs[ptr.index()] {
            // A folded address (the allocator checked that the
            // displacement fits).
            let disp = a.disp + offset;
            let index = a.index.map(|(x, s)| (self.gpr(x, index_scratch), s));
            return match (self.loc(a.base), index) {
                (Loc::Slot(s), None) => self.slot_mem(s, disp),
                (Loc::Slot(s), Some((i, sc))) => Mem::Index { base: RBP, index: i, scale: sc, disp: self.frame.slot_off[s.index()] + disp },
                (Loc::Sym { sym, got: false }, None) => Mem::Rip { sym, addend: disp },
                (_, index) => {
                    let b = self.gpr(a.base, scratch);
                    match index {
                        None => Mem::base(b, disp),
                        Some((i, sc)) => Mem::Index { base: b, index: i, scale: sc, disp },
                    }
                }
            };
        }
        match self.loc(ptr) {
            Loc::Slot(s) => self.slot_mem(s, offset),
            Loc::Sym { sym, got: false } => Mem::Rip { sym, addend: offset },
            Loc::Gpr(p) => Mem::base(p, offset),
            _ => {
                let p = self.gpr(ptr, scratch);
                Mem::base(p, offset)
            }
        }
    }

    /// A load fused into the instruction being emitted (audit R5,
    /// `regalloc::alu_loads`), which writes `keep` (if any) before it reads
    /// this operand: its memory operand, any base or index not in a
    /// register put in rax or r11 but not in `keep`. When the address needs
    /// both and `keep` is one of them, the value is loaded into the other
    /// first (the address may use `keep` then: nothing is in it yet).
    /// Called before the instruction writes anything. `None` for any other
    /// value.
    fn fused_operand(&mut self, v: Value, keep: Option<Gpr>) -> Option<Rm> {
        let &(ptr, offset) = self.a.fused_loads.get(&v)?;
        let (base, index) = match self.a.addrs[ptr.index()] {
            Some(a) => (a.base, a.index.map(|(x, _)| x)),
            None => (ptr, None),
        };
        let base_needs = match self.loc(base) {
            Loc::Gpr(_) | Loc::Slot(_) => false,
            Loc::Sym { got: false, .. } => index.is_some(),
            _ => true,
        };
        let index_needs = index.is_some_and(|x| !matches!(self.loc(x), Loc::Gpr(_)));
        let other = if keep == Some(R11) { RAX } else { R11 };
        if base_needs && index_needs && matches!(keep, Some(RAX) | Some(R11)) {
            let m = self.addr_with(ptr, offset, R11, RAX);
            let t = self.f.value_type(v);
            self.load_int(other, m, t);
            return Some(Rm::R(other));
        }
        let m = if base_needs && index_needs { self.addr_with(ptr, offset, R11, RAX) } else { self.addr_with(ptr, offset, other, other) };
        Some(Rm::M(m))
    }

    /// An integer load of type `t` into `dst` (zero-extended when narrower
    /// than 32 bits).
    fn load_int(&mut self, dst: Gpr, mem: Mem, t: Type) {
        match isize_of(t) {
            Size::B => self.e(Inst::Movzx { from: Size::B, dst, src: Rm::M(mem) }),
            Size::W => self.e(Inst::Movzx { from: Size::W, dst, src: Rm::M(mem) }),
            s => self.e(Inst::MovRM { size: s, dst, src: mem }),
        }
    }

    /// [`mem_operand`](Self::mem_operand) that leaves rax free (for the
    /// value of a store): an index materialized in rax is folded into r11
    /// with `lea` first.
    fn mem_operand_no_rax(&mut self, ptr: Value, offset: i32) -> Mem {
        let m = self.mem_operand(ptr, offset, R11);
        match m {
            Mem::Index { index, .. } if index == RAX => {
                self.e(Inst::Lea { dst: R11, mem: m });
                Mem::base(R11, 0)
            }
            m => m,
        }
    }

    fn msrc(&self, v: Value) -> MSrc {
        match self.loc(v) {
            Loc::Gpr(r) => MSrc::G(r),
            Loc::Xmm(x) => MSrc::X(x),
            Loc::Spill(k) => MSrc::M(self.spill_mem(k)),
            Loc::Imm(i) if self.f.value_type(v).bits() <= 32 => MSrc::Low32(i),
            Loc::Imm(i) => MSrc::Imm(i),
            Loc::FImm { bits, .. } => MSrc::FImm(bits),
            Loc::Slot(s) => MSrc::Addr(self.slot_mem(s, 0)),
            Loc::Sym { sym, got: false } => MSrc::Addr(Mem::Rip { sym, addend: 0 }),
            Loc::Sym { sym, got: true } => MSrc::Got(sym),
            Loc::None => MSrc::Imm(0),
        }
    }

    fn mdst(&self, v: Value) -> Option<Dst> {
        match self.loc(v) {
            Loc::Gpr(r) => Some(Dst::G(r)),
            Loc::Xmm(x) => Some(Dst::X(x)),
            Loc::Spill(k) => Some(Dst::M(self.spill_mem(k))),
            _ => None,
        }
    }

    // --- parallel moves -----------------------------------------------------

    fn do_move(&mut self, d: Dst, s: MSrc) {
        // (Audit R4c: a destination in `r11` is that value's definition.)
        let own = d == Dst::G(R11);
        if let Some(c) = self.r11.as_mut().filter(|_| own) {
            c.move_dst = true;
        }
        self.do_move_to(d, s);
        if let Some(c) = self.r11.as_mut().filter(|_| own) {
            c.move_dst = false;
        }
    }

    fn do_move_to(&mut self, d: Dst, s: MSrc) {
        match (d, s) {
            (Dst::G(d), MSrc::G(s)) => self.e(Inst::MovRR { size: Size::Q, dst: d, src: s }),
            (Dst::G(d), MSrc::X(s)) => self.e(Inst::MovFromXmm { size: Size::Q, dst: d, src: s }),
            (Dst::G(d), MSrc::M(m)) => self.e(Inst::MovRM { size: Size::Q, dst: d, src: m }),
            (Dst::G(d), MSrc::Imm(i)) => self.mov_imm(d, i),
            (Dst::G(d), MSrc::Low32(i)) => self.e(Inst::MovRI { size: Size::D, dst: d, imm: i64::from(i as u32) }),
            (Dst::G(d), MSrc::FImm(bits)) => self.mov_imm(d, bits as i64),
            (Dst::G(d), MSrc::Addr(m)) => self.e(Inst::Lea { dst: d, mem: m }),
            (Dst::G(d), MSrc::Got(sym)) => self.e(Inst::MovRM { size: Size::Q, dst: d, src: Mem::Got { sym } }),
            (Dst::X(d), MSrc::X(s)) => self.e(Inst::SseMov { double: true, dst: d, src: XRm::X(s) }),
            (Dst::X(d), MSrc::G(s)) => self.e(Inst::MovToXmm { size: Size::Q, dst: d, src: s }),
            (Dst::X(d), MSrc::M(m)) => self.e(Inst::SseMov { double: true, dst: d, src: XRm::M(m) }),
            (Dst::X(d), other) => {
                self.do_move(Dst::G(RAX), other);
                self.e(Inst::MovToXmm { size: Size::Q, dst: d, src: RAX });
            }
            (Dst::M(m), MSrc::G(s)) => self.e(Inst::MovMR { size: Size::Q, dst: m, src: s }),
            (Dst::M(m), MSrc::X(s)) => self.e(Inst::SseStore { double: true, dst: m, src: s }),
            // (Through xmm14 where r11 holds a value, audit R4c: `movsd`
            // moves the 8 bytes unchanged.)
            (Dst::M(m), MSrc::M(s)) if self.r11_busy() => {
                self.e(Inst::SseMov { double: true, dst: XMM14, src: XRm::M(s) });
                self.e(Inst::SseStore { double: true, dst: m, src: XMM14 });
            }
            (Dst::M(m), MSrc::M(s)) => {
                self.e(Inst::MovRM { size: Size::Q, dst: R11, src: s });
                self.e(Inst::MovMR { size: Size::Q, dst: m, src: R11 });
            }
            (Dst::M(m), MSrc::Imm(i)) if fits_i32(i) => self.e(Inst::MovMI { size: Size::Q, dst: m, imm: i as i32 }),
            // (A spill slot of a narrow value: its upper half is not read.)
            (Dst::M(m), MSrc::Low32(i)) => self.e(Inst::MovMI { size: Size::Q, dst: m, imm: i as i32 }),
            (Dst::M(m), other) => {
                self.do_move(Dst::G(RAX), other);
                self.e(Inst::MovMR { size: Size::Q, dst: m, src: RAX });
            }
        }
    }

    /// Perform `moves` as if simultaneously. Location sources are resolved
    /// first (cycles broken through rax / xmm15); constants and addresses
    /// are materialized afterwards (they use rax as a temporary).
    fn parallel_move(&mut self, moves: Vec<(Dst, MSrc)>) {
        self.parallel_move_w(moves.into_iter().map(|(d, s)| (d, s, 0)).collect());
    }

    /// [`parallel_move`](Self::parallel_move) where each move has a width:
    /// 0 (scalar), 16 or 32 (a vector: that many bytes in registers and
    /// spill slots).
    fn parallel_move_w(&mut self, moves: Vec<(Dst, MSrc, u8)>) {
        let (mut p1, p2): (Vec<(Dst, MSrc, u8)>, Vec<(Dst, MSrc, u8)>) = moves.into_iter().partition(|(_, s, _)| s.is_location());
        p1.retain(|(d, s, _)| !same(d, s));
        while !p1.is_empty() {
            let ready = (0..p1.len()).find(|&i| !p1.iter().enumerate().any(|(j, (_, s, _))| j != i && s.reads(&p1[i].0)));
            match ready {
                Some(i) => {
                    let (d, s, w) = p1.remove(i);
                    self.do_move_w(d, s, w);
                }
                None => {
                    // Cycle: save the first destination's current value.
                    let (d0, _, w0) = p1[0];
                    let (temp_d, temp_s) = match d0 {
                        Dst::X(_) => (Dst::X(XMM15), MSrc::X(XMM15)),
                        Dst::M(_) if w0 > 0 => (Dst::X(XMM15), MSrc::X(XMM15)),
                        _ => (Dst::G(RAX), MSrc::G(RAX)),
                    };
                    let src_of_d0 = match d0 {
                        Dst::G(g) => MSrc::G(g),
                        Dst::X(x) => MSrc::X(x),
                        Dst::M(m) => MSrc::M(m),
                    };
                    self.do_move_w(temp_d, src_of_d0, w0);
                    for (_, s, _) in &mut p1 {
                        if s.reads(&d0) {
                            *s = temp_s;
                        }
                    }
                }
            }
        }
        for (d, s, w) in p2 {
            self.do_move_w(d, s, w);
        }
    }

    fn do_move_w(&mut self, d: Dst, s: MSrc, width: u8) {
        if width == 0 {
            return self.do_move(d, s);
        }
        if width == 32 {
            match (d, s) {
                (Dst::X(d), MSrc::X(s)) => self.e(Inst::AvxMov { dst: d, src: XRm::X(s) }),
                (Dst::X(d), MSrc::M(m)) => self.e(Inst::AvxMov { dst: d, src: XRm::M(m) }),
                (Dst::M(m), MSrc::X(s)) => self.e(Inst::AvxStore { dst: m, src: s }),
                (Dst::M(m), MSrc::M(s)) => {
                    self.e(Inst::AvxMov { dst: XMM14, src: XRm::M(s) });
                    self.e(Inst::AvxStore { dst: m, src: XMM14 });
                }
                (d, s) => unreachable!("vector move {s:?} -> {d:?}"),
            }
            return;
        }
        match (d, s) {
            (Dst::X(d), MSrc::X(s)) => self.e(Inst::VecMov { dst: d, src: XRm::X(s) }),
            (Dst::X(d), MSrc::M(m)) => self.e(Inst::VecMov { dst: d, src: XRm::M(m) }),
            (Dst::M(m), MSrc::X(s)) => self.e(Inst::VecStore { dst: m, src: s }),
            (Dst::M(m), MSrc::M(s)) => {
                self.e(Inst::VecMov { dst: XMM14, src: XRm::M(s) });
                self.e(Inst::VecStore { dst: m, src: XMM14 });
            }
            (d, s) => unreachable!("vector move {s:?} -> {d:?}"),
        }
    }

    fn edge_moves(&mut self, target: Block, args: &[Value]) {
        let copies = self.x87_edge_copies(target, args);
        self.x87_parallel_copy(copies);
        let params = self.f.block(target).params.clone();
        let mut moves = Vec::new();
        for (p, a) in params.iter().zip(args) {
            if let Some(d) = self.mdst(*p) {
                let t = self.f.value_type(*p);
                moves.push((d, self.msrc(*a), if t.is_vector() { t.bytes() as u8 } else { 0 }));
            }
        }
        self.parallel_move_w(moves);
    }

    // --- function -------------------------------------------------------------

    fn function(&mut self) -> Result<(), String> {
        let f = self.f;
        let entry = f.entry().expect("defined");
        // Audit S2 and S1b: the blocks that end in a tail call, and whether
        // the function needs a frame. Without one the epilogue is a bare
        // `ret`, so every eligible call is a tail call (the size rule of
        // `find_tail_calls` holds); the function stays frameless only if
        // all its calls are tail calls (a call needs rsp 16-byte aligned,
        // which it is only after `push rbp`).
        self.frame.frameless = self.frameless_feature && self.needs_no_frame();
        if self.tail_feature {
            self.tail_calls = self.find_tail_calls();
        }
        if self.frame.frameless && !self.only_tail_calls() {
            self.frame.frameless = false;
            if self.tail_feature {
                self.tail_calls = self.find_tail_calls();
            }
        }
        // Prologue.
        if !self.frame.frameless {
            self.e(Inst::Push(RBP));
            self.e(Inst::MovRR { size: Size::Q, dst: RBP, src: RSP });
        }
        for r in self.frame.pushed.clone() {
            self.e(Inst::Push(r));
        }
        if self.frame.sub > 0 {
            self.e(Inst::AluRI { op: AluOp::Sub, size: Size::Q, dst: RSP, imm: self.frame.sub });
        }
        // A variadic function saves every argument register before the
        // parameters are moved: `va_arg` reads the ones after the fixed
        // parameters from here.
        if let Some(area) = self.frame.va_area {
            for (k, r) in INT_ARGS.iter().enumerate() {
                self.e(Inst::MovMR { size: Size::Q, dst: Mem::base(RBP, area + 8 * k as i32), src: *r });
            }
            for k in 0..XMM_ARG_REGS {
                self.e(Inst::SseStore { double: true, dst: Mem::base(RBP, area + 48 + 16 * k as i32), src: Xmm(k as u8) });
            }
        }
        // Incoming parameters (`frc_codegen::sysv::layout`); the r11 check
        // sees the prologue as a span at the entry block's start.
        let alloc = self.a;
        if let Some(info) = &alloc.r11 {
            self.span_at(info.block_start[entry.index()]);
            self.span_begin(None, None, info.block_start[entry.index()]);
        }
        let mut moves = Vec::new();
        let params = f.block(entry).params.clone();
        let l = frc_codegen::sysv::layout(params.iter().enumerate().map(|(k, &p)| (f.value_type(p), f.sig.ext_of(k))));
        for (k, (&p, place)) in params.iter().zip(&l.places).enumerate() {
            let incoming = |e: u32| Mem::base(RBP, 16 + 8 * e as i32);
            let src = match *place {
                // `long double` (class X87): its 16-byte aligned stack slot
                // is its home.
                ArgPlace::Stack(e) if f.value_type(p) == Type::F80 => {
                    self.frame.x87_home[p.index()] = Some(16 + 8 * e as i32);
                    continue;
                }
                // The parameter is the address of the caller's copy in the
                // incoming argument area.
                ArgPlace::Stack(e) if matches!(f.sig.ext_of(k), ArgExt::ByVal { .. }) => MSrc::Addr(incoming(e)),
                ArgPlace::Stack(e) => MSrc::M(incoming(e)),
                ArgPlace::Xmm(i) => MSrc::X(Xmm(i)),
                ArgPlace::Gp(i) => MSrc::G(INT_ARGS[usize::from(i)]),
            };
            if let Some(d) = self.mdst(p) {
                moves.push((d, src));
            }
        }
        self.frame.va_used = (l.gp as i32, l.sse as i32, l.stack_words as i32);
        self.parallel_move(moves);
        if let Some(info) = &alloc.r11 {
            self.span_end(info.block_start[entry.index()]);
        }

        let layout = self.a.order.clone();
        // Audit S1a: one epilogue for every return when it takes 6 bytes or
        // more (a jump to it takes 2 or 5), emitted by the last return in
        // the layout, so the other returns jump forward to it. Shorter
        // epilogues (`pop rbp; ret`, `leave; ret`, one popped register) stay
        // at each return, as gcc keeps them.
        // Audit S2: the blocks that end in a tail call return through the
        // callee, not through an epilogue of their own.
        let returns: Vec<Block> = layout.iter().copied().filter(|&b| !self.tail_calls.contains_key(&b) && matches!(f.terminator(b), Some(Terminator::Ret(_) | Terminator::Ret2(..)))).collect();
        if self.shared_epilogues && returns.len() >= 2 && self.epilogue_bytes() >= 6 {
            self.shared_epilogue = Some((self.code.new_label(), *returns.last().expect("returns")));
        }
        for (bi, &b) in layout.iter().enumerate() {
            let next = layout.get(bi + 1).copied();
            let l = self.block_label[b.index()];
            self.e(Inst::Bind(l));
            let insts = &f.block(b).insts;
            // Fuse a final single-use icmp into the conditional branch. A
            // final icmp used elsewhere too is emitted (`cmp; setcc`), and
            // the branch reads the flags of its `cmp`: nothing in between
            // writes them (`setcc`, the store to a spill slot). Audit R8.
            let mut fused: Option<FInst> = None;
            let mut flags_of: Option<FInst> = None;
            if let (Some(Terminator::CondBr { cond, .. }), Some(&last)) = (f.terminator(b), insts.last()) {
                if f.inst(last).result == Some(*cond) && matches!(f.inst(last).kind, InstKind::Icmp { .. }) {
                    if self.a.use_counts[cond.index()] == 1 {
                        fused = Some(last);
                    } else if self.branch_flags {
                        flags_of = Some(last);
                    }
                }
            }
            // A single-use icmp right before the integer select it decides:
            // compared there (nothing runs in between, so its operands are
            // still in their registers; the select's result, defined after,
            // may take a register an operand left, which `cmp` reads first).
            self.select_cmp.clear();
            for w in insts.windows(2) {
                let (c, s) = (w[0], w[1]);
                if let (InstKind::Icmp { .. }, InstKind::Select { cond, .. }) = (&f.inst(c).kind, &f.inst(s).kind) {
                    let r = f.inst(s).result.expect("select result");
                    if f.inst(c).result == Some(*cond) && self.a.use_counts[cond.index()] == 1 && !f.value_type(r).is_float() && !f.value_type(r).is_vector() {
                        self.select_cmp.insert(s, c);
                    }
                }
            }
            // Audit R3a: an i64 `umulhi` and `mul` of the same operands
            // next to each other are one `mul` (rdx:rax = a·b). The first
            // emits it and moves its own half; the second only moves the
            // other half from rax or rdx. Nothing in between writes them
            // (a spilled result is stored through r11, and rax is never
            // allocated). The high half stays in rdx from the low half's
            // `mul` to its own instruction: the allocator keeps rdx free of
            // live values at the `umulhi` (`regalloc`, fixed intervals),
            // so only the low half could be there, which the check below
            // excludes.
            self.mul_first.clear();
            self.mul_second.clear();
            if self.mul_pairs {
                for w in insts.windows(2) {
                    if self.mul_first.contains(&w[0]) {
                        continue;
                    }
                    if let Some(src) = self.mul_pair(w[0], w[1]) {
                        self.mul_first.insert(w[0]);
                        self.mul_second.insert(w[1], src);
                    }
                }
            }
            self.find_carry_chains(insts);
            let skip: std::collections::HashSet<FInst> = self.select_cmp.values().copied().collect();
            let tail = self.tail_calls.get(&b).copied();
            // The r11 check's spans (`R11Check`): positions of the
            // instructions and the terminator, the block's start.
            let pos = alloc.r11.as_ref().map(|info| (info.block_start[b.index()], |i: FInst| info.inst_pos[i.index()], info.term_pos[b.index()]));
            if let Some((bs, _, _)) = pos {
                self.span_at(bs);
            }
            for &i in insts {
                if Some(i) == fused || Some(i) == tail || skip.contains(&i) || self.carry_skip.contains(&i) {
                    continue;
                }
                if let Some((_, at, _)) = pos {
                    // (A carry chain's span reaches back to what it absorbs.)
                    let from = self.carry_from.get(&i).and_then(|a| a.iter().map(|&x| at(x)).min());
                    self.span_begin(from, f.inst(i).result, at(i));
                }
                self.inst(i)?;
                if let Some((_, at, _)) = pos {
                    self.span_end(at(i));
                }
            }
            if let Some((_, at, te)) = pos {
                self.span_begin(tail.map(at), None, te);
                if let Some(c) = tail {
                    self.tail_call(c)?;
                    self.span_end(te);
                    continue;
                }
            } else if let Some(c) = tail {
                self.tail_call(c)?;
                continue;
            }
            let term = f.terminator(b).ok_or("block without terminator")?.clone();
            self.cur_block = Some(b);
            self.terminator(&term, fused, flags_of, next)?;
            if let Some((_, _, te)) = pos {
                self.span_end(te);
            }
        }
        Ok(())
    }

    /// Audit R4c: the next span of the r11 check (`R11Check`) begins at
    /// position `p` (a block's start).
    fn span_at(&mut self, p: u32) {
        if let Some(c) = self.r11.as_mut() {
            c.lo = p;
        }
    }

    /// A span begins where the last one ended, or at position `from` when
    /// that is lower (what a carry chain absorbs, a tail call), and ends at
    /// position `hi`, with the result `result` (an instruction's) if that
    /// is in `r11`.
    fn span_begin(&mut self, from: Option<u32>, result: Option<Value>, hi: u32) {
        let a = self.a;
        let start = self.insts.len();
        let Some(c) = self.r11.as_mut() else { return };
        if let Some(p) = from {
            c.lo = c.lo.min(p);
        }
        c.hi = hi;
        c.in_span = true;
        c.start = start;
        c.writes.clear();
        c.moves.clear();
        c.result = result.filter(|r| a.locs[r.index()] == Loc::Gpr(R11));
    }

    /// Audit R4c: may writing `r11` here harm a value in it? A value in
    /// `r11` is live in the span being emitted, a parallel move has
    /// written `r11` in it, or no span is being emitted (`R11Check`).
    fn r11_busy(&self) -> bool {
        match (&self.r11, self.a.r11.as_ref()) {
            (Some(c), Some(info)) => !c.in_span || !c.moves.is_empty() || info.live_in(c.lo, c.hi).next().is_some(),
            _ => false,
        }
    }

    /// The span ends at position `hi`: its result's store, and the values
    /// in `r11` it wrote over (`R11Check`).
    fn span_end(&mut self, hi: u32) {
        let a = self.a;
        let Some(info) = a.r11.as_ref() else { return };
        let Some(c) = self.r11.as_mut() else { return };
        c.in_span = false;
        let mut kept = None;
        if let Some(r) = c.result.take() {
            let slot = Mem::base(RBP, SENTINEL_DISP);
            let needle = format!("disp: {SENTINEL_DISP}");
            let refs: Vec<usize> = (c.start..self.insts.len()).filter(|&k| format!("{:?}", self.insts[k]).contains(&needle)).collect();
            let store = match refs[..] {
                [k] => match self.insts[k] {
                    Inst::MovMR { size: Size::Q, dst, src } if dst == slot => Some((k, src)),
                    _ => None,
                },
                _ => None,
            };
            let straight = |k: usize| !self.insts[k + 1..].iter().any(|i| matches!(i, Inst::Bind(_) | Inst::Jmp(_) | Inst::Jcc(..) | Inst::JmpR(_) | Inst::Ret | Inst::Ud2 | Inst::TailSym(_) | Inst::TailR(_)));
            match store {
                Some((k, src)) if c.writes.iter().chain(&c.moves).all(|&w| w < k) && straight(k) => {
                    if src == R11 {
                        self.insts.remove(k);
                    } else {
                        self.insts[k] = Inst::MovRR { size: Size::Q, dst: R11, src };
                        c.writes.push(k);
                    }
                    kept = Some(r);
                }
                _ => c.bans.push(r),
            }
        }
        // A write after a parallel move wrote a value into `r11` (a block
        // parameter: live only after the span, so not seen below) may
        // overwrite it: every value in `r11` is banned then.
        if c.moves.first().is_some_and(|&m| c.writes.iter().any(|&w| w > m)) {
            c.bans.extend(info.owners.iter().map(|(v, _)| *v));
        }
        if let Some(&first) = c.writes.iter().min() {
            // (Values that die unharmed: see `R11Check`.)
            let unread = c.moves.is_empty() && !self.insts[first + 1..].iter().any(|i| i.may_read(R11));
            let mut died = None;
            for v in info.live_in(c.lo, hi).filter(|&v| Some(v) != kept) {
                if unread && info.dead_after(v, hi) {
                    died.get_or_insert(v);
                } else {
                    c.bans.push(v);
                }
            }
            c.spans.push((c.lo, hi, kept, died));
        }
        c.lo = hi + 1;
    }

    /// Are `a` and then `b` an i64 `mul` and `umulhi` (either order) of
    /// the same two operands, both emitted? Then: the register `b`'s half
    /// is left in by `a`'s `mul` (`rax`: low, `rdx`: high).
    fn mul_pair(&self, a: FInst, b: FInst) -> Option<Gpr> {
        let f = self.f;
        let (InstKind::IntBinary { op: oa, lhs: la, rhs: ra }, InstKind::IntBinary { op: ob, lhs: lb, rhs: rb }) = (&f.inst(a).kind, &f.inst(b).kind) else { return None };
        let (rsa, rsb) = (f.inst(a).result?, f.inst(b).result?);
        if f.value_type(rsa) != Type::I64 || f.value_type(rsb) != Type::I64 {
            return None;
        }
        let same = (la == lb && ra == rb) || (la == rb && ra == lb);
        let emitted = |v: Value| matches!(self.loc(v), Loc::Gpr(_) | Loc::Spill(_));
        if !same || !emitted(rsa) || !emitted(rsb) {
            return None;
        }
        match (oa, ob) {
            (IntBinOp::Umulhi, IntBinOp::Mul) => Some(RAX),
            // The low half must not be put in rdx, where the high half
            // waits (the allocator never puts it there: see above).
            (IntBinOp::Mul, IntBinOp::Umulhi) if self.dst_gpr(rsa) != RDX => Some(RDX),
            _ => None,
        }
    }

    /// Audit R3b: find the adds and subtracts of a carry in this block that
    /// become `adc`/`sbb` (`Self::carry`), and what they absorb
    /// (`Self::carry_skip`).
    ///
    /// `f = v + zext(icmp ult x, y)` (or `v - …`, or `zext(…) + v`) of
    /// `i32`/`i64`, the `zext` and the compare used only there. CF must
    /// hold `x <u y` when `f` runs, with no code in between:
    ///
    /// - Either the last instruction emitted before `f` is the low half's
    ///   `add` with result `x` and operand `y` (its carry: `x <u y`), or
    ///   `sub x, y` (its borrow): it left CF so.
    /// - Or no code is emitted from the compare to `f`: `f` compares `x`
    ///   with `y` itself (`cmp x, y`), where both are still in their
    ///   places.
    ///
    /// The compare, the `zext` and the instructions that emit nothing in
    /// between are left out. So is `v` when it is `a + b` (`a - b` for a
    /// subtract) used only by `f` and computed after that `add`/`sub` or
    /// compare: `f` adds (subtracts) both with the carry. Nothing is
    /// emitted from `v` to `f` either, so `a` and `b` are still where
    /// they were: a register that the allocator gave to another value
    /// after `a` or `b` died holds nothing new until `f`. Every
    /// instruction `adc`/`sbb` replaces had no other user, so skipping
    /// them changes no value.
    fn find_carry_chains(&mut self, insts: &[FInst]) {
        self.carry.clear();
        self.carry_skip.clear();
        self.carry_from.clear();
        if !self.carry_chains {
            return;
        }
        let f = self.f;
        let pos: std::collections::HashMap<Value, usize> = insts.iter().enumerate().filter_map(|(k, &i)| f.inst(i).result.map(|r| (r, k))).collect();
        for k in 0..insts.len() {
            if let Some((chain, absorbed)) = self.carry_chain(insts, &pos, k) {
                self.carry.insert(insts[k], chain);
                self.carry_from.insert(insts[k], absorbed.clone());
                self.carry_skip.extend(absorbed);
            }
        }
    }

    /// The `adc`/`sbb` form of `insts[k]` and the instructions it absorbs
    /// (`Self::find_carry_chains`).
    fn carry_chain(&self, insts: &[FInst], pos: &std::collections::HashMap<Value, usize>, k: usize) -> Option<(Carry, Vec<FInst>)> {
        let f = self.f;
        let fi = insts[k];
        let InstKind::IntBinary { op, lhs, rhs } = f.inst(fi).kind else { return None };
        let sub = match op {
            IntBinOp::Add => false,
            IntBinOp::Sub => true,
            _ => return None,
        };
        let r = f.inst(fi).result?;
        let t = f.value_type(r);
        let int = |t: Type| matches!(t, Type::I32 | Type::I64);
        let emitted = |v: Value| matches!(self.loc(v), Loc::Gpr(_) | Loc::Spill(_));
        if !int(t) || !emitted(r) {
            return None;
        }
        // An instruction of this block that is free to be absorbed: used
        // only once, not taken by an earlier chain.
        let own = |v: Value| -> Option<(usize, FInst)> {
            let &p = pos.get(&v)?;
            let i = insts[p];
            (p < k && self.a.use_counts[v.index()] == 1 && !self.carry_skip.contains(&i) && !self.carry.contains_key(&i)).then_some((p, i))
        };
        // The carry operand: `zext.T (icmp ult x, y)`.
        let carry_of = |z: Value| -> Option<(FInst, usize, FInst, Value, Value)> {
            let (_, zi) = own(z)?;
            let InstKind::Cast { op: CastOp::Zext, arg: c } = f.inst(zi).kind else { return None };
            if f.value_type(z) != t {
                return None;
            }
            let (pc, ci) = own(c)?;
            let InstKind::Icmp { cc, lhs: a, rhs: b } = f.inst(ci).kind else { return None };
            let (x, y) = match cc {
                IntCC::Ult => (a, b),
                IntCC::Ugt => (b, a),
                _ => return None,
            };
            int(f.value_type(x)).then_some((zi, pc, ci, x, y))
        };
        let (base, (zi, pc, ci, x, y)) = match (carry_of(rhs), sub) {
            (Some(c), _) => (lhs, c),
            (None, false) => (rhs, carry_of(lhs)?),
            (None, true) => return None,
        };
        // `base` = `a op b`, a candidate for merging.
        let merge = own(base).and_then(|(pv, vi)| match f.inst(vi).kind {
            InstKind::IntBinary { op: o, lhs: a, rhs: b } if o == op && f.value_type(base) == t => Some((pv, vi, a, b)),
            _ => None,
        });
        // Emits no code (`Self::inst`'s early returns).
        let silent = |i: FInst| {
            let d = f.inst(i);
            let Some(v) = d.result else { return false };
            let plain = f.value_type(v) != Type::F80 && !d.kind.operands().any(|o| f.value_type(o) == Type::F80);
            let none = self.loc(v) == Loc::None && !matches!(d.kind, InstKind::Load { .. });
            let remat = matches!(self.loc(v), Loc::Imm(_) | Loc::FImm { .. } | Loc::Slot(_) | Loc::Sym { .. });
            plain && d.kind.is_pure() && (none || remat) && !self.a.fused_loads.contains_key(&v)
        };
        // Emits no code once the chain is formed (the merge candidate
        // counted as merged: below, it is merged exactly when it lies in
        // the window, where this is asked).
        let transparent = |p: usize| {
            let i = insts[p];
            i == zi || i == ci || merge.is_some_and(|(_, vi, _, _)| vi == i) || silent(i)
        };
        // The low half's `add`/`sub`: the last instruction emitted before
        // `f`.
        let low = (0..k).rev().find(|&p| !transparent(p));
        let flags_from_low = low.is_some_and(|pl| {
            let li = insts[pl];
            let Some(lr) = f.inst(li).result else { return false };
            let ok = match f.inst(li).kind {
                InstKind::IntBinary { op: IntBinOp::Add, lhs: a, rhs: b } => lr == x && (y == a || y == b),
                InstKind::IntBinary { op: IntBinOp::Sub, lhs: a, rhs: b } => a == x && b == y,
                _ => false,
            };
            ok && f.value_type(lr) == f.value_type(x) && emitted(lr) && !self.carry.contains_key(&li) && !self.carry_skip.contains(&li)
        });
        // Where the window with no code starts: after the low half's
        // instruction, or at the compare.
        let start = if flags_from_low {
            low.expect("low")
        } else {
            if (pc + 1..k).any(|p| !transparent(p)) {
                return None;
            }
            pc
        };
        // `base` is merged only when computed inside the window; before
        // it, it is emitted on its own.
        let merged = merge.filter(|&(pv, ..)| pv > start);
        // The chain's own code reads `base` and the merged operands into
        // registers: a fused load (audit R5) among them is left to the
        // plain instructions. (The compare reads `x` and `y` with
        // `emit_cmp`, which handles fused loads.)
        let fused = |v: Value| self.a.fused_loads.contains_key(&v);
        if fused(base) || merged.is_some_and(|(_, _, a, b)| fused(a) || fused(b)) {
            return None;
        }
        let mut absorbed = vec![zi, ci];
        if let Some((_, vi, _, _)) = merged {
            absorbed.push(vi);
        }
        let chain = Carry { sub, cmp: (!flags_from_low).then_some((x, y)), base, merged: merged.map(|(_, _, a, b)| (a, b)) };
        Some((chain, absorbed))
    }

    /// The epilogue: rsp back to the saved registers, which are popped,
    /// then `ret`. With `short_epilogues` (audit S1a) rsp is not set when
    /// it is already there (no `alloca`, no `sub rsp` in the prologue), and
    /// when only rbp was pushed, `leave` sets it and pops rbp at once.
    fn epilogue_insts(&self) -> Vec<Inst> {
        // Audit S1b: nothing to take down.
        if self.frame.frameless {
            return vec![Inst::Ret];
        }
        let k = self.frame.pushed.len() as i32;
        let in_place = self.short_epilogues && self.frame.rsp_fixed && self.frame.sub == 0;
        let mut v = Vec::new();
        if k > 0 {
            if !in_place {
                v.push(Inst::Lea { dst: RSP, mem: Mem::base(RBP, -8 * k) });
            }
            v.extend(self.frame.pushed.iter().rev().map(|&r| Inst::Pop(r)));
            v.push(Inst::Pop(RBP));
        } else if in_place {
            v.push(Inst::Pop(RBP));
        } else if self.short_epilogues {
            v.push(Inst::Leave);
        } else {
            v.push(Inst::MovRR { size: Size::Q, dst: RSP, src: RBP });
            v.push(Inst::Pop(RBP));
        }
        v.push(Inst::Ret);
        v
    }

    /// The size of the epilogue in bytes (`lea rsp, [rbp-8k]` takes a
    /// one-byte displacement: at most five registers are pushed).
    fn epilogue_bytes(&self) -> usize {
        self.epilogue_insts()
            .iter()
            .map(|i| match i {
                Inst::Lea { .. } => 4,
                Inst::MovRR { .. } => 3,
                Inst::Pop(r) if r.0 >= 8 => 2,
                _ => 1,
            })
            .sum()
    }

    /// Audit S2: the blocks that end in a call whose result the function
    /// returns unchanged (both of the same type and extension), or whose
    /// function returns nothing, directly or through an empty block that
    /// only returns (a block parameter): each becomes `jmp callee` after
    /// the epilogue, and the callee returns to this function's caller.
    ///
    /// None in a function the callee may still need the frame of: a stack
    /// slot whose address escapes (`stack_escapes`: the callee could read
    /// or write the slot, which is gone), `alloca` (its memory too),
    /// `va_start` (the register save area), or a call to a function that
    /// returns twice (`setjmp`: a later `longjmp` comes back into the
    /// frame). Not for a callee with stack arguments (they would overwrite
    /// this function's return address and its caller's frame), with
    /// vector or `long double` arguments or results, or with two results.
    ///
    /// Only where it does not make the code larger: the jump replaces the
    /// call and the `ret` (and the move of the result), but repeats the
    /// epilogue without its `ret`. That is shorter when the epilogue is
    /// shorter than 6 bytes (each return has its own then, audit S1a), or
    /// when the call ends the function's only return. A longer epilogue
    /// is otherwise shared, and the call is followed by a 2-byte jump to it
    /// or to the return block: the tail call would cost the epilogue's size
    /// minus 3 to 6 bytes (`docs/COMPAT_AUDIT.md` §44.2 measures it).
    fn find_tail_calls(&self) -> std::collections::HashMap<Block, FInst> {
        let f = self.f;
        let mut out = std::collections::HashMap::new();
        if f.uses_va_start() || !self.frame.rsp_fixed || stack_escapes(f) || self.calls_returns_twice() {
            return out;
        }
        let long_epilogue = self.epilogue_bytes() >= 6;
        let returns = f.layout.iter().filter(|&&b| matches!(f.terminator(b), Some(Terminator::Ret(_) | Terminator::Ret2(..)))).count();
        // (Without shared epilogues every return has its own.)
        let own_epilogue = returns == 1 || !self.shared_epilogues;
        for &b in &self.a.order {
            if long_epilogue && !(own_epilogue && matches!(f.terminator(b), Some(Terminator::Ret(_)))) {
                continue;
            }
            let Some(&c) = f.block(b).insts.last() else { continue };
            let (args, sig) = match &f.inst(c).kind {
                InstKind::Call { callee, args } => (args, &self.m.func(*callee).sig),
                InstKind::CallIndirect { sig, args, .. } => (args, &f.signatures[sig.index()]),
                _ => continue,
            };
            if self.a.call_saves.get(&c).is_some_and(|v| !v.is_empty()) || self.seconds.contains_key(&c) {
                continue;
            }
            let plain = |t: Type| !t.is_vector() && t != Type::F80;
            if !args.iter().all(|&a| plain(f.value_type(a))) || !sig.ret.is_none_or(plain) || sig.ret2.is_some() || f.sig.ret2.is_some() {
                continue;
            }
            let l = frc_codegen::sysv::layout(args.iter().enumerate().map(|(k, &a)| (f.value_type(a), sig.ext_of(k))));
            if l.places.iter().any(|p| matches!(p, ArgPlace::Stack(_))) {
                continue;
            }
            // What the function returns after the call: `Some(v)` (`None`
            // for nothing), here or in an empty block that only returns.
            let returned = match f.terminator(b) {
                Some(Terminator::Ret(v)) => Some(*v),
                Some(Terminator::Br { target, args }) if f.block(*target).insts.is_empty() => match f.terminator(*target) {
                    Some(Terminator::Ret(Some(p))) => f.block(*target).params.iter().position(|q| q == p).map(|j| Some(args[j])),
                    Some(Terminator::Ret(None)) => Some(None),
                    _ => None,
                },
                _ => None,
            };
            let ok = match returned {
                None => false,
                Some(None) => f.sig.ret.is_none(),
                Some(Some(v)) => f.inst(c).result == Some(v) && f.sig.ret == sig.ret && f.sig.ret_ext == sig.ret_ext,
            };
            if ok {
                out.insert(b, c);
            }
        }
        out
    }

    /// Audit S1b: can the function do without a frame? Nothing may live in
    /// it (stack slots, spill slots, `long double` homes and scratch, the
    /// `va_start` register save area, the inline `asm` area), no
    /// callee-saved register is written, rsp stays where the call left it
    /// (no `alloca`, no outgoing stack arguments), no incoming parameter is
    /// on the stack (it is addressed from rbp), and nothing reads the frame
    /// pointer (`__builtin_frame_address`, `__builtin_return_address`).
    /// A thread-local access calls `__tls_get_addr`. Calls are checked once
    /// the tail calls are known (`only_tail_calls`).
    fn needs_no_frame(&self) -> bool {
        let f = self.f;
        let fr = &self.frame;
        if !self.a.callee_saved.is_empty() || self.a.spill_slots > 0 || !f.stack_slots.is_empty() || self.a.max_stack_args > 0 || fr.sub != 0 || fr.x87 || fr.va_area.is_some() || !fr.rsp_fixed {
            return false;
        }
        let Some(entry) = f.entry() else { return false };
        let params = &f.block(entry).params;
        let l = frc_codegen::sysv::layout(params.iter().enumerate().map(|(k, &p)| (f.value_type(p), f.sig.ext_of(k))));
        if l.places.iter().any(|p| matches!(p, ArgPlace::Stack(_))) {
            return false;
        }
        !f.layout.iter().flat_map(|&b| f.block(b).insts.iter()).any(|&i| match &f.inst(i).kind {
            InstKind::Asm(_) | InstKind::FrameAddr | InstKind::ReturnAddr | InstKind::Alloca { .. } => true,
            InstKind::GlobalAddr(g) => self.m.global(*g).thread_local,
            _ => false,
        })
    }

    /// Is every call the function makes (a call, or a `memcpy`/`memset` too
    /// large to inline) one of its tail calls?
    fn only_tail_calls(&self) -> bool {
        let f = self.f;
        let tails: std::collections::HashSet<FInst> = self.tail_calls.values().copied().collect();
        f.layout.iter().flat_map(|&b| f.block(b).insts.iter()).all(|&i| match &f.inst(i).kind {
            InstKind::Call { .. } | InstKind::CallIndirect { .. } => tails.contains(&i),
            InstKind::Memcpy { size, .. } | InstKind::Memset { size, .. } => *size <= INLINE_MEM_LIMIT,
            _ => true,
        })
    }

    /// Does the function call `setjmp` or another function that returns
    /// twice (by name, as gcc recognizes them)?
    fn calls_returns_twice(&self) -> bool {
        let f = self.f;
        f.layout.iter().flat_map(|&b| f.block(b).insts.iter()).any(|&i| match &f.inst(i).kind {
            InstKind::Call { callee, .. } => {
                matches!(self.m.func(*callee).name.trim_start_matches('_'), "setjmp" | "sigsetjmp" | "savectx" | "vfork" | "getcontext" | "qsetjmp")
            }
            _ => false,
        })
    }

    /// A tail call (audit S2): the arguments as for a call, the epilogue
    /// without its `ret`, then `jmp callee` (`jmp r11` for a pointer). The
    /// arguments are in registers the epilogue does not restore (rdi …
    /// r9, xmm0–7, rax for a variadic callee, r11).
    fn tail_call(&mut self, c: FInst) -> Result<(), String> {
        let f = self.f;
        let (target, args, sig) = match f.inst(c).kind.clone() {
            InstKind::Call { callee, args } => (CallTarget::Sym(self.syms.funcs[callee.index()]), args, self.m.func(callee).sig.clone()),
            InstKind::CallIndirect { sig, callee, args } => (CallTarget::Ptr(callee), args, f.signatures[sig.index()].clone()),
            _ => return Err("tail call of an instruction that is not a call".into()),
        };
        self.call_args(target, &args, &sig)?;
        let mut epilogue = self.epilogue_insts();
        epilogue.pop();
        for i in epilogue {
            self.e(i);
        }
        match target {
            CallTarget::Sym(s) => self.e(Inst::TailSym(s)),
            CallTarget::Ptr(_) => self.e(Inst::TailR(R11)),
        }
        Ok(())
    }

    /// A return's epilogue, or the jump to the shared one (audit S1a).
    fn epilogue(&mut self) {
        if let Some((l, host)) = self.shared_epilogue {
            if self.cur_block != Some(host) {
                self.e(Inst::Jmp(l));
                return;
            }
            self.e(Inst::Bind(l));
        }
        for i in self.epilogue_insts() {
            self.e(i);
        }
    }

    fn extend_in_place(&mut self, r: Gpr, t: Type, ext: ArgExt) {
        match (ext, t) {
            (ArgExt::Sext, Type::I8) => self.e(Inst::Movsx { from: Size::B, to: Size::D, dst: r, src: Rm::R(r) }),
            (ArgExt::Sext, Type::I16) => self.e(Inst::Movsx { from: Size::W, to: Size::D, dst: r, src: Rm::R(r) }),
            (ArgExt::Zext, Type::I1 | Type::I8) => self.e(Inst::Movzx { from: Size::B, dst: r, src: Rm::R(r) }),
            (ArgExt::Zext, Type::I16) => self.e(Inst::Movzx { from: Size::W, dst: r, src: Rm::R(r) }),
            _ => {}
        }
    }

    // --- terminators ------------------------------------------------------------

    fn terminator(&mut self, t: &Terminator, fused: Option<FInst>, flags_of: Option<FInst>, next: Option<Block>) -> Result<(), String> {
        match t {
            Terminator::Ret(v) => {
                if let Some(v) = v {
                    let ty = self.f.value_type(*v);
                    if ty == Type::F80 {
                        // In st0 (class X87).
                        self.fld80(*v)?;
                    } else if ty.is_float() {
                        let x = self.xmm(*v, XMM0);
                        if x != XMM0 {
                            self.e(Inst::SseMov { double: true, dst: XMM0, src: XRm::X(x) });
                        }
                    } else {
                        self.copy_to(RAX, *v);
                        let ext = self.f.sig.ret_ext;
                        self.extend_in_place(RAX, ty, ext);
                    }
                }
                self.epilogue();
            }
            Terminator::Ret2(a, b) if self.f.value_type(*a) == Type::F80 && self.f.value_type(*b) == Type::F80 => {
                // `_Complex long double` (class COMPLEX_X87): the real part
                // in st0, the imaginary part in st1.
                self.fld80(*b)?;
                self.fld80(*a)?;
                self.epilogue();
            }
            Terminator::Ret2(a, b) => {
                if self.f.value_type(*a) == Type::F80 || self.f.value_type(*b) == Type::F80 {
                    return Err("franker-native: returning an f80 (long double) together with a value of another type is not supported".into());
                }
                let (da, db) = return_regs(self.f.value_type(*a).is_float(), self.f.value_type(*b).is_float());
                let moves = [(da, self.msrc(*a)), (db, self.msrc(*b))];
                // SSE destinations first: materializing a float constant
                // goes through rax, which may be an integer return register.
                // Integer destinations never disturb an XMM register.
                let (sse, int): (Vec<_>, Vec<_>) = moves.into_iter().partition(|(d, _)| matches!(d, Dst::X(_)));
                self.parallel_move(sse);
                self.parallel_move(int);
                self.epilogue();
            }
            Terminator::Unreachable | Terminator::Trap => self.e(Inst::Ud2),
            Terminator::Br { target, args } => {
                self.edge_moves(*target, args);
                if Some(*target) != next {
                    let l = self.block_label[target.index()];
                    self.e(Inst::Jmp(l));
                }
            }
            Terminator::CondBr { cond, then, then_args, els, els_args } => {
                let cc = match fused {
                    Some(i) => {
                        let InstKind::Icmp { cc, lhs, rhs } = self.f.inst(i).kind.clone() else { unreachable!() };
                        self.emit_cmp(lhs, rhs);
                        int_cond(cc)
                    }
                    None => match flags_of {
                        Some(i) => {
                            let InstKind::Icmp { cc, .. } = self.f.inst(i).kind else { unreachable!() };
                            int_cond(cc)
                        }
                        None => {
                            let c = self.gpr(*cond, RAX);
                            self.e(Inst::Test { size: Size::B, a: c, b: c });
                            Cond::Ne
                        }
                    },
                };
                let (tl, el) = (self.block_label[then.index()], self.block_label[els.index()]);
                let then_moves = self.has_moves(*then, then_args);
                let else_moves = self.has_moves(*els, els_args);
                match (then_moves, else_moves) {
                    (false, false) => {
                        if Some(*then) == next {
                            self.e(Inst::Jcc(cc.invert(), el));
                        } else {
                            self.e(Inst::Jcc(cc, tl));
                            if Some(*els) != next {
                                self.e(Inst::Jmp(el));
                            }
                        }
                    }
                    (true, false) => {
                        self.e(Inst::Jcc(cc.invert(), el));
                        self.edge_moves(*then, then_args);
                        if Some(*then) != next {
                            self.e(Inst::Jmp(tl));
                        }
                    }
                    (false, true) => {
                        self.e(Inst::Jcc(cc, tl));
                        self.edge_moves(*els, els_args);
                        if Some(*els) != next {
                            self.e(Inst::Jmp(el));
                        }
                    }
                    (true, true) => {
                        let stub = self.code.new_label();
                        self.e(Inst::Jcc(cc, stub));
                        self.edge_moves(*els, els_args);
                        self.e(Inst::Jmp(el));
                        self.e(Inst::Bind(stub));
                        self.edge_moves(*then, then_args);
                        if Some(*then) != next {
                            self.e(Inst::Jmp(tl));
                        }
                    }
                }
            }
            Terminator::Switch { value, default, cases } => self.switch(*value, *default, cases),
        }
        Ok(())
    }

    fn has_moves(&self, target: Block, args: &[Value]) -> bool {
        !self.x87_edge_copies(target, args).is_empty()
            || self.f.block(target).params.iter().zip(args).any(|(p, a)| {
                let d = self.mdst(*p);
                d.is_some_and(|d| !same(&d, &self.msrc(*a)))
            })
    }

    fn switch(&mut self, value: Value, default: Block, cases: &[(i64, Block)]) {
        let t = self.f.value_type(value);
        let bits = t.bits();
        let norm = |k: i64| -> u64 {
            if bits >= 64 {
                k as u64
            } else {
                (k as u64) & ((1u64 << bits) - 1)
            }
        };
        // Zero-extend the value into r11.
        match isize_of(t) {
            Size::B => {
                let src = self.int_rm(value, R11);
                self.e(Inst::Movzx { from: Size::B, dst: R11, src });
            }
            Size::W => {
                let src = self.int_rm(value, R11);
                self.e(Inst::Movzx { from: Size::W, dst: R11, src });
            }
            Size::D => match self.int_rm(value, R11) {
                Rm::R(r) => self.e(Inst::MovRR { size: Size::D, dst: R11, src: r }),
                Rm::M(m) => self.e(Inst::MovRM { size: Size::D, dst: R11, src: m }),
            },
            Size::Q => self.copy_to(R11, value),
        }
        let dl = self.block_label[default.index()];
        let mut sorted: Vec<(u64, Block)> = cases.iter().map(|(k, b)| (norm(*k), *b)).collect();
        sorted.sort_by_key(|c| c.0);
        let n = sorted.len() as u64;
        if n >= 4 {
            let (min, max) = (sorted[0].0, sorted[sorted.len() - 1].0);
            // `span` cannot overflow; `max - min + 1` could (cases -1 and 0
            // of a 64-bit switch).
            let span = max - min;
            if span < 3 * n && span < 4096 {
                let range = span + 1;
                if min != 0 {
                    if fits_i32(min as i64) {
                        self.e(Inst::AluRI { op: AluOp::Sub, size: Size::Q, dst: R11, imm: min as i32 });
                    } else {
                        self.mov_imm(RAX, min as i64);
                        self.e(Inst::AluRR { op: AluOp::Sub, size: Size::Q, dst: R11, src: RAX });
                    }
                }
                self.e(Inst::AluRI { op: AluOp::Cmp, size: Size::Q, dst: R11, imm: (range - 1) as i32 });
                self.e(Inst::Jcc(Cond::A, dl));
                let table = self.code.new_label();
                self.e(Inst::Lea { dst: RAX, mem: Mem::RipLabel(table) });
                self.e(Inst::Movsx { from: Size::D, to: Size::Q, dst: R11, src: Rm::M(Mem::Index { base: RAX, index: R11, scale: 4, disp: 0 }) });
                self.e(Inst::AluRR { op: AluOp::Add, size: Size::Q, dst: R11, src: RAX });
                self.e(Inst::JmpR(R11));
                let mut entries = vec![dl; range as usize];
                for (k, b) in &sorted {
                    entries[(k - min) as usize] = self.block_label[b.index()];
                }
                if self.want_listing {
                    self.table_notes.insert(table, format!("jump table .L{}_{} ({range} entries)", self.fn_index, table.0));
                }
                self.code.add_jump_table(table, entries);
                return;
            }
        }
        for (k, b) in sorted {
            let l = self.block_label[b.index()];
            if fits_i32(k as i64) {
                self.e(Inst::AluRI { op: AluOp::Cmp, size: Size::Q, dst: R11, imm: k as i32 });
            } else {
                self.mov_imm(RAX, k as i64);
                self.e(Inst::AluRR { op: AluOp::Cmp, size: Size::Q, dst: R11, src: RAX });
            }
            self.e(Inst::Jcc(Cond::E, l));
        }
        self.e(Inst::Jmp(dl));
    }

    fn emit_cmp(&mut self, lhs: Value, rhs: Value) {
        let size = isize_of(self.f.value_type(lhs));
        // Audit R5: a fused load compared with a constant, `cmp [m], imm`;
        // with anything else, `cmp [m], r` (the other operand in rax if
        // it is in no register), or `cmp r, [m]` when it is second.
        if self.a.fused_loads.contains_key(&lhs) {
            if let Loc::Imm(k) = self.loc(rhs) {
                if size != Size::Q || fits_i32(k) {
                    match self.fused_operand(lhs, None).expect("a fused load") {
                        Rm::M(m) => self.e(Inst::AluMI { op: AluOp::Cmp, size, dst: m, imm: k as i32 }),
                        Rm::R(a) => self.e(Inst::AluRI { op: AluOp::Cmp, size, dst: a, imm: k as i32 }),
                    }
                    return;
                }
            }
            let src = self.fused_operand(lhs, Some(RAX)).expect("a fused load");
            let b = self.gpr(rhs, RAX);
            match src {
                Rm::M(m) => self.e(Inst::AluMR { op: AluOp::Cmp, size, dst: m, src: b }),
                Rm::R(a) => self.e(Inst::AluRR { op: AluOp::Cmp, size, dst: a, src: b }),
            }
            return;
        }
        if let Some(src) = self.fused_operand(rhs, Some(R11)) {
            let a = self.gpr(lhs, R11);
            match src {
                Rm::M(m) => self.e(Inst::AluRM { op: AluOp::Cmp, size, dst: a, src: m }),
                Rm::R(b) => self.e(Inst::AluRR { op: AluOp::Cmp, size, dst: a, src: b }),
            }
            return;
        }
        let a = self.gpr(lhs, R11);
        match self.loc(rhs) {
            Loc::Imm(k) if size != Size::Q || fits_i32(k) => self.e(Inst::AluRI { op: AluOp::Cmp, size, dst: a, imm: k as i32 }),
            Loc::Gpr(r) => self.e(Inst::AluRR { op: AluOp::Cmp, size, dst: a, src: r }),
            Loc::Spill(k) => {
                let m = self.spill_mem(k);
                self.e(Inst::AluRM { op: AluOp::Cmp, size, dst: a, src: m });
            }
            _ => {
                let b = self.gpr(rhs, RAX);
                self.e(Inst::AluRR { op: AluOp::Cmp, size, dst: a, src: b });
            }
        }
    }

    // --- instructions -------------------------------------------------------------

    fn fconst(&mut self, x: Xmm, value: f64, double: bool) {
        let bits = if double { value.to_bits() as i64 } else { i64::from((value as f32).to_bits()) };
        self.mov_imm(RAX, bits);
        self.e(Inst::MovToXmm { size: if double { Size::Q } else { Size::D }, dst: x, src: RAX });
    }

    /// The `i1` result of a float compare from the flags of `ucomis a, b`
    /// (or an x87 `fucomip`/`fcomip` of `a` in st0 with `b`), where the
    /// operands of `<` and `<=` were swapped: unordered sets ZF, PF and CF.
    fn float_flags_to_bool(&mut self, cc: FloatCC, r: Value) {
        let dg = self.dst_gpr(r);
        match cc {
            FloatCC::Eq => {
                self.e(Inst::Setcc { cc: Cond::E, dst: dg });
                self.e(Inst::Setcc { cc: Cond::Np, dst: RAX });
                self.e(Inst::AluRR { op: AluOp::And, size: Size::B, dst: dg, src: RAX });
            }
            FloatCC::Ne => {
                self.e(Inst::Setcc { cc: Cond::Ne, dst: dg });
                self.e(Inst::Setcc { cc: Cond::P, dst: RAX });
                self.e(Inst::AluRR { op: AluOp::Or, size: Size::B, dst: dg, src: RAX });
            }
            FloatCC::Gt | FloatCC::Lt => self.e(Inst::Setcc { cc: Cond::A, dst: dg }),
            FloatCC::Ge | FloatCC::Le => self.e(Inst::Setcc { cc: Cond::Ae, dst: dg }),
        }
        self.finish_gpr(r, dg);
    }

    fn inst(&mut self, i: FInst) -> Result<(), String> {
        let f = self.f;
        let d = f.inst(i);
        let r = d.result;
        // `long double` values (calls handle them themselves).
        let f80 = |v: Value| f.value_type(v) == Type::F80;
        if self.frame.x87 && !matches!(d.kind, InstKind::Call { .. } | InstKind::CallIndirect { .. }) && (r.is_some_and(f80) || d.kind.operands().any(f80)) {
            return self.x87_inst(i);
        }
        // Pure instructions whose result is unused emit nothing.
        if let Some(r) = r {
            if self.loc(r) == Loc::None && d.kind.is_pure() && !matches!(d.kind, InstKind::Load { .. }) {
                return Ok(());
            }
            if matches!(self.loc(r), Loc::Imm(_) | Loc::FImm { .. } | Loc::Slot(_) | Loc::Sym { .. }) {
                return Ok(()); // rematerialized at uses
            }
        }
        let y256 = |t: Type| t.is_vector() && t.bits() == 256;
        if r.is_some_and(|r| y256(f.value_type(r))) || matches!(&d.kind, InstKind::Store { value, .. } if y256(f.value_type(*value))) {
            return self.avx_inst(&d.kind, r);
        }
        let vector = r.is_some_and(|r| f.value_type(r).is_vector()) || matches!(&d.kind, InstKind::Store { value, .. } if f.value_type(*value).is_vector());
        if vector {
            return self.vector_inst(&d.kind, r);
        }
        match d.kind.clone() {
            // A constant the allocator kept in a register (a remat candidate
            // that won one) is materialized where it is defined.
            InstKind::Iconst(k) => {
                if let (Some(r), Some(Loc::Gpr(g))) = (r, r.map(|r| self.loc(r))) {
                    self.mov_value_imm(g, r, k);
                }
            }
            InstKind::Fconst(v) => {
                if let Some(Loc::Xmm(x)) = r.map(|r| self.loc(r)) {
                    let double = f.value_type(r.expect("result")) == Type::F64;
                    self.fconst(x, v, double);
                }
            }
            InstKind::F80const(_) => unreachable!("handled by x87_inst"),
            // G10: the current thread's instance of a thread-local global
            // (the allocator gave it a register or spill slot, and treats
            // the access as a call): the general-dynamic sequence, which
            // leaves the address in rax.
            InstKind::GlobalAddr(g) if self.m.global(g).thread_local => {
                let get_addr = self.syms.tls_get_addr.ok_or("__tls_get_addr symbol missing")?;
                self.save_around(i);
                self.e(Inst::TlsGd { var: self.syms.globals[g.index()], get_addr });
                if let Some(d) = r.and_then(|r| self.mdst(r)) {
                    self.parallel_move(vec![(d, MSrc::G(RAX))]);
                }
                self.restore_after(i);
            }
            InstKind::Asm(a) => self.asm_inst(i, &a, r)?,
            InstKind::StackAddr(_) | InstKind::GlobalAddr(_) | InstKind::FuncAddr(_) => {
                // Only reached for unused results (see above); nothing to do.
            }
            // The frame pointer register (every frame has one) and the
            // return address it sits above.
            InstKind::FrameAddr => {
                let r = r.expect("result");
                let dg = self.dst_gpr(r);
                self.e(Inst::MovRR { size: Size::Q, dst: dg, src: RBP });
                self.finish_gpr(r, dg);
            }
            InstKind::ReturnAddr => {
                let r = r.expect("result");
                let dg = self.dst_gpr(r);
                self.e(Inst::MovRM { size: Size::Q, dst: dg, src: Mem::base(RBP, 8) });
                self.finish_gpr(r, dg);
            }
            // `alloca`: the stack pointer moves down by the size rounded up
            // to 16, and the block starts above the outgoing-argument area
            // (which stays at the new `rsp`; the frame reserves room for
            // it, so the block ends where the fixed frame begins). The
            // epilogue restores `rsp` from `rbp`.
            InstKind::Alloca { size, align } => {
                if align > 16 {
                    return Err(format!("alloca alignment {align} > 16 is not supported"));
                }
                let r = r.expect("result");
                let dg = self.dst_gpr(r);
                self.copy_to(RAX, size);
                self.e(Inst::AluRI { op: AluOp::Add, size: Size::Q, dst: RAX, imm: 15 });
                self.e(Inst::AluRI { op: AluOp::And, size: Size::Q, dst: RAX, imm: -16 });
                self.e(Inst::AluRR { op: AluOp::Sub, size: Size::Q, dst: RSP, src: RAX });
                self.e(Inst::Lea { dst: dg, mem: Mem::base(RSP, self.frame.alloca_base) });
                self.finish_gpr(r, dg);
            }
            // Byte swaps are baseline x86-64: `bswap r32/r64`, and for 16
            // bits `rol r16, 8` (as gcc; audit R2a). The upper bits of a
            // 16-bit result are not defined, so the copy may bring any.
            InstKind::IntUnary { op: frc_ir::IntUnOp::Bswap, arg } => {
                let r = r.expect("result");
                let t = f.value_type(r);
                let dg = self.dst_gpr(r);
                self.copy_to(dg, arg);
                match t.bits() {
                    16 => self.e(Inst::Shift { op: ShiftOp::Rol, size: Size::W, dst: dg, amount: Some(8) }),
                    32 => self.e(Inst::Bswap { size: Size::D, dst: dg }),
                    64 => self.e(Inst::Bswap { size: Size::Q, dst: dg }),
                    b => unreachable!("bswap of {b} bits (the verifier allows 16, 32 and 64)"),
                }
                self.finish_gpr(r, dg);
            }
            InstKind::IntUnary { .. } => unreachable!("clz, ctz and popcnt are legalized before allocation (legalize.rs)"),
            // G9: atomic operations. x86-64 is TSO: a plain load is an
            // acquire (also a sequentially consistent) load and a plain store
            // a release store; a sequentially consistent store is `xchg`, a
            // sequentially consistent fence `mfence` (acquire/release fences
            // need no instruction); read-modify-writes are `lock`-prefixed —
            // `xadd` for add/sub, `xchg`, and a `lock cmpxchg` loop for
            // and/or/xor/nand. rax and rdx are scratch here: no value is in
            // rdx at an atomic instruction (`regalloc`, fixed intervals).
            InstKind::AtomicLoad { ptr, .. } => {
                let r = r.expect("result");
                let t = f.value_type(r);
                let mem = self.mem_operand_no_rax(ptr, 0);
                let dg = match self.loc(r) {
                    Loc::Gpr(g) => g,
                    Loc::Spill(SENTINEL_SLOT) => R11,
                    _ => RDX,
                };
                match isize_of(t) {
                    Size::B => self.e(Inst::Movzx { from: Size::B, dst: dg, src: Rm::M(mem) }),
                    Size::W => self.e(Inst::Movzx { from: Size::W, dst: dg, src: Rm::M(mem) }),
                    s => self.e(Inst::MovRM { size: s, dst: dg, src: mem }),
                }
                self.finish_gpr(r, dg);
            }
            InstKind::AtomicStore { value, ptr, order } => {
                let size = isize_of(f.value_type(value));
                let mem = self.mem_operand_no_rax(ptr, 0);
                self.copy_to(RDX, value);
                if order == frc_ir::AtomicOrder::SeqCst {
                    self.e(Inst::Xchg { size, mem, reg: RDX });
                } else {
                    self.e(Inst::MovMR { size, dst: mem, src: RDX });
                }
            }
            InstKind::AtomicRmw { op, ptr, value, .. } => {
                let r = r.expect("result");
                let t = f.value_type(value);
                let size = isize_of(t);
                let mem = self.mem_operand_no_rax(ptr, 0);
                let old = match op {
                    frc_ir::AtomicRmwOp::Add | frc_ir::AtomicRmwOp::Sub | frc_ir::AtomicRmwOp::Xchg => {
                        self.copy_to(RDX, value);
                        if op == frc_ir::AtomicRmwOp::Sub {
                            self.e(Inst::Neg { size: opsize(t), dst: RDX });
                        }
                        if op == frc_ir::AtomicRmwOp::Xchg {
                            self.e(Inst::Xchg { size, mem, reg: RDX });
                        } else {
                            self.e(Inst::LockXadd { size, mem, reg: RDX });
                        }
                        RDX
                    }
                    _ => {
                        // rax = *p; loop { rdx = rax op v; if *p == rax then
                        // *p = rdx (done) else rax = *p }.
                        match size {
                            Size::B | Size::W => self.e(Inst::Movzx { from: size, dst: RAX, src: Rm::M(mem) }),
                            s => self.e(Inst::MovRM { size: s, dst: RAX, src: mem }),
                        }
                        let top = self.code.new_label();
                        self.e(Inst::Bind(top));
                        self.copy_to(RDX, value);
                        let aop = match op {
                            frc_ir::AtomicRmwOp::Or => AluOp::Or,
                            frc_ir::AtomicRmwOp::Xor => AluOp::Xor,
                            _ => AluOp::And,
                        };
                        self.e(Inst::AluRR { op: aop, size: opsize(t), dst: RDX, src: RAX });
                        if op == frc_ir::AtomicRmwOp::Nand {
                            self.e(Inst::Not { size: opsize(t), dst: RDX });
                        }
                        self.e(Inst::LockCmpxchg { size, mem, reg: RDX });
                        self.e(Inst::Jcc(Cond::Ne, top));
                        RAX
                    }
                };
                self.atomic_result(r, old, size);
            }
            InstKind::AtomicCas { ptr, expected, desired, .. } => {
                let r = r.expect("result");
                let size = isize_of(f.value_type(expected));
                let mem = self.mem_operand_no_rax(ptr, 0);
                self.copy_to(RAX, expected);
                self.copy_to(RDX, desired);
                self.e(Inst::LockCmpxchg { size, mem, reg: RDX });
                self.atomic_result(r, RAX, size);
            }
            InstKind::Fence { order, signal_only } => {
                if !signal_only && order == frc_ir::AtomicOrder::SeqCst {
                    self.e(Inst::Mfence);
                }
            }
            InstKind::IntBinary { op, lhs, rhs } => {
                let r = r.expect("result");
                let t = f.value_type(r);
                let size = opsize(t);
                let dg = self.dst_gpr(r);
                // An i64 `umulhi`/`mul` pair sharing one `mul` (audit R3a):
                // the second only takes its half where the first left it.
                if let Some(&src) = self.mul_second.get(&i) {
                    if dg != src {
                        self.e(Inst::MovRR { size: Size::Q, dst: dg, src });
                    }
                    self.finish_gpr(r, dg);
                    return Ok(());
                }
                // Audit R3b: `adc`/`sbb` (`Self::carry_chain`). Only `mov`s
                // (which leave the flags alone) come between the instruction
                // that set CF and this one.
                if let Some(ch) = self.carry.get(&i).copied() {
                    let aop = if ch.sub { AluOp::Sbb } else { AluOp::Adc };
                    if let Some((x, y)) = ch.cmp {
                        self.emit_cmp(x, y);
                    }
                    match ch.merged {
                        // The result's register holds `b`: `adc d, a` (`a +
                        // b` either way); a subtract goes through rax.
                        Some((a, b)) if a != b && self.loc(b) == Loc::Gpr(dg) => {
                            if ch.sub {
                                self.copy_to(RAX, a);
                                self.alu(AluOp::Sbb, size, RAX, b, R11);
                                self.e(Inst::MovRR { size: Size::Q, dst: dg, src: RAX });
                            } else {
                                self.alu(AluOp::Adc, size, dg, a, RAX);
                            }
                        }
                        Some((a, b)) => {
                            self.copy_to(dg, a);
                            self.alu(aop, size, dg, b, RAX);
                        }
                        None => {
                            self.copy_to(dg, ch.base);
                            self.e(Inst::AluRI { op: aop, size, dst: dg, imm: 0 });
                        }
                    }
                    self.finish_gpr(r, dg);
                    return Ok(());
                }
                if self.mul_first.contains(&i) {
                    self.copy_to(RAX, lhs);
                    let src = self.int_rm(rhs, R11);
                    self.e(Inst::MulWide { signed: false, size: Size::Q, src });
                    let half = if op == IntBinOp::Umulhi { RDX } else { RAX };
                    if dg != half {
                        self.e(Inst::MovRR { size: Size::Q, dst: dg, src: half });
                    }
                    self.finish_gpr(r, dg);
                    return Ok(());
                }
                // A fused load (audit R5) is the memory operand: first only
                // in a commutative operation, which is swapped.
                let commutes = matches!(op, IntBinOp::Add | IntBinOp::Mul | IntBinOp::And | IntBinOp::Or | IntBinOp::Xor);
                let (lhs, rhs) = if commutes && self.a.fused_loads.contains_key(&lhs) { (rhs, lhs) } else { (lhs, rhs) };
                // The allocator gives the destination the register of the
                // second operand only of a commutative operation whose
                // second operand dies here: compute `rhs op lhs` then.
                let swapped = lhs != rhs && matches!(op, IntBinOp::Add | IntBinOp::Mul | IntBinOp::And | IntBinOp::Or | IntBinOp::Xor) && self.loc(rhs) == Loc::Gpr(dg) && matches!(self.loc(r), Loc::Gpr(_));
                let (lhs, rhs) = if swapped { (rhs, lhs) } else { (lhs, rhs) };
                // `and x, 0xff / 0xffff / 0xffffffff` narrower than the
                // type: a zero-extending move (`movzx r32, r8/r16`, `mov
                // r32, r32`), which needs no copy first and no constant in a
                // register (audit R6b).
                let low = match self.loc(rhs) {
                    Loc::Imm(k) if op == IntBinOp::And => match if t.bits() >= 64 { k as u64 } else { (k as u64) & ((1u64 << t.bits()) - 1) } {
                        0xff if t.bits() > 8 => Some(Size::B),
                        0xffff if t.bits() > 16 => Some(Size::W),
                        0xffff_ffff if t.bits() > 32 => Some(Size::D),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(from) = low {
                    let src = self.int_rm(lhs, dg);
                    match (from, src) {
                        (Size::D, Rm::R(x)) => self.e(Inst::MovRR { size: Size::D, dst: dg, src: x }),
                        (Size::D, Rm::M(m)) => self.e(Inst::MovRM { size: Size::D, dst: dg, src: m }),
                        (from, src) => self.e(Inst::Movzx { from, dst: dg, src }),
                    }
                    self.finish_gpr(r, dg);
                    return Ok(());
                }
                match op {
                    IntBinOp::Add | IntBinOp::Sub | IntBinOp::And | IntBinOp::Or | IntBinOp::Xor => {
                        let fused = self.fused_operand(rhs, Some(dg));
                        self.copy_to(dg, lhs);
                        let aop = match op {
                            IntBinOp::Add => AluOp::Add,
                            IntBinOp::Sub => AluOp::Sub,
                            IntBinOp::And => AluOp::And,
                            IntBinOp::Or => AluOp::Or,
                            _ => AluOp::Xor,
                        };
                        match fused {
                            Some(Rm::M(m)) => self.e(Inst::AluRM { op: aop, size, dst: dg, src: m }),
                            Some(Rm::R(x)) => self.e(Inst::AluRR { op: aop, size, dst: dg, src: x }),
                            None => self.alu(aop, size, dg, rhs, RAX),
                        }
                    }
                    IntBinOp::Mul => {
                        let fused = self.fused_operand(rhs, Some(dg));
                        self.copy_to(dg, lhs);
                        match self.loc(rhs) {
                            _ if fused.is_some() => self.e(Inst::Imul { size, dst: dg, src: fused.expect("a fused load") }),
                            Loc::Imm(k) if fits_i32(k) || size != Size::Q => self.e(Inst::ImulI { size, dst: dg, src: Rm::R(dg), imm: k as i32 }),
                            _ => {
                                let src = self.int_rm(rhs, RAX);
                                self.e(Inst::Imul { size, dst: dg, src });
                            }
                        }
                    }
                    IntBinOp::UsubSat => return Err("usub_sat of a scalar (vectors only)".into()),
                    IntBinOp::Shl | IntBinOp::Sshr | IntBinOp::Ushr => {
                        let bits = t.bits().max(8);
                        self.copy_to(dg, lhs);
                        if op != IntBinOp::Shl && bits < 32 {
                            let from = if bits == 8 { Size::B } else { Size::W };
                            if op == IntBinOp::Sshr {
                                self.e(Inst::Movsx { from, to: Size::D, dst: dg, src: Rm::R(dg) });
                            } else {
                                self.e(Inst::Movzx { from, dst: dg, src: Rm::R(dg) });
                            }
                        }
                        let xop = match op {
                            IntBinOp::Shl => ShiftOp::Shl,
                            IntBinOp::Sshr => ShiftOp::Sar,
                            _ => ShiftOp::Shr,
                        };
                        let mask = u64::from(bits - 1);
                        match self.loc(rhs) {
                            Loc::Imm(k) => {
                                let amt = ((k as u64) & mask) as u8;
                                if amt != 0 {
                                    self.e(Inst::Shift { op: xop, size, dst: dg, amount: Some(amt) });
                                }
                            }
                            _ => {
                                self.copy_to(RCX, rhs);
                                // The processor takes the count modulo 32
                                // (32-bit operation) or 64 (64-bit): exactly
                                // the mask of those widths. Narrower values
                                // are shifted as 32-bit registers and need it.
                                if bits < 32 {
                                    self.e(Inst::AluRI { op: AluOp::And, size: Size::D, dst: RCX, imm: mask as i32 });
                                }
                                self.e(Inst::Shift { op: xop, size, dst: dg, amount: None });
                            }
                        }
                    }
                    IntBinOp::Rotl | IntBinOp::Rotr => {
                        // At the value's own width (`rol r8/r16/r32/r64`):
                        // unlike a shift, a rotate of the 32-bit register
                        // would bring in the bits above the value. The
                        // processor takes the count modulo 32 (64 for 64
                        // bits), then rotates cyclically: modulo the width
                        // for every width, as FIR defines it, so a count in
                        // `cl` needs no mask.
                        let bits = t.bits();
                        let rsize = match bits {
                            8 => Size::B,
                            16 => Size::W,
                            32 => Size::D,
                            64 => Size::Q,
                            _ => return Err(format!("rotate of {}", t.name())),
                        };
                        let xop = if op == IntBinOp::Rotl { ShiftOp::Rol } else { ShiftOp::Ror };
                        self.copy_to(dg, lhs);
                        match self.loc(rhs) {
                            Loc::Imm(k) => {
                                let amt = ((k as u64) & u64::from(bits - 1)) as u8;
                                if amt != 0 {
                                    self.e(Inst::Shift { op: xop, size: rsize, dst: dg, amount: Some(amt) });
                                }
                            }
                            _ => {
                                self.copy_to(RCX, rhs);
                                self.e(Inst::Shift { op: xop, size: rsize, dst: dg, amount: None });
                            }
                        }
                    }
                    IntBinOp::Sdiv | IntBinOp::Udiv | IntBinOp::Srem | IntBinOp::Urem => {
                        // rdx is written (`cqo`/`xor edx`) before `div` reads
                        // the divisor: the allocator keeps the divisor and
                        // every value live through here out of rdx; only a
                        // dividend dying here (read into rax first) and the
                        // result (written last) may be there (`regalloc`,
                        // fixed intervals).
                        let signed = matches!(op, IntBinOp::Sdiv | IntBinOp::Srem);
                        let bits = t.bits().max(8);
                        self.copy_to(RAX, lhs);
                        let divisor = if bits < 32 {
                            let from = if bits == 8 { Size::B } else { Size::W };
                            self.copy_to(R11, rhs);
                            for reg in [RAX, R11] {
                                if signed {
                                    self.e(Inst::Movsx { from, to: Size::D, dst: reg, src: Rm::R(reg) });
                                } else {
                                    self.e(Inst::Movzx { from, dst: reg, src: Rm::R(reg) });
                                }
                            }
                            Rm::R(R11)
                        } else {
                            // Read where it is: a register, or its spill slot
                            // (the low 4 bytes of the slot for 32 bits).
                            self.int_rm(rhs, R11)
                        };
                        if signed {
                            self.e(Inst::SignExtendAx { size });
                        } else {
                            self.e(Inst::AluRR { op: AluOp::Xor, size: Size::D, dst: RDX, src: RDX });
                        }
                        self.e(Inst::Div { signed, size, src: divisor });
                        let res = if matches!(op, IntBinOp::Sdiv | IntBinOp::Udiv) { RAX } else { RDX };
                        self.e(Inst::MovRR { size: Size::Q, dst: dg, src: res });
                    }
                    IntBinOp::Umulhi => {
                        // `mov rax, lhs; mul rhs; mov dst, rdx` (audit R3a).
                        // `mul` writes rdx:rax: the allocator keeps every
                        // value live through here out of rdx, as for a
                        // division; only the first operand dying here
                        // (copied to rax first) and the result may be there.
                        // `mul` has no immediate form: a constant goes to
                        // r11.
                        if t != Type::I64 {
                            return Err(format!("umulhi of {}", t.name()));
                        }
                        self.copy_to(RAX, lhs);
                        let src = self.int_rm(rhs, R11);
                        self.e(Inst::MulWide { signed: false, size: Size::Q, src });
                        if dg != RDX {
                            self.e(Inst::MovRR { size: Size::Q, dst: dg, src: RDX });
                        }
                    }
                }
                self.finish_gpr(r, dg);
            }
            InstKind::Ineg(v) | InstKind::Bnot(v) => {
                let r = r.expect("result");
                let t = f.value_type(r);
                let dg = self.dst_gpr(r);
                self.copy_to(dg, v);
                if matches!(d.kind, InstKind::Ineg(_)) {
                    self.e(Inst::Neg { size: opsize(t), dst: dg });
                } else {
                    self.e(Inst::Not { size: opsize(t), dst: dg });
                    if t == Type::I1 {
                        self.e(Inst::AluRI { op: AluOp::And, size: Size::D, dst: dg, imm: 1 });
                    }
                }
                self.finish_gpr(r, dg);
            }
            InstKind::Fneg(v) => {
                let r = r.expect("result");
                let double = self.double(r);
                match self.loc(v) {
                    Loc::Xmm(x) => self.e(Inst::MovFromXmm { size: Size::Q, dst: R11, src: x }),
                    Loc::Spill(k) => {
                        let m = self.spill_mem(k);
                        self.e(Inst::MovRM { size: Size::Q, dst: R11, src: m });
                    }
                    Loc::FImm { bits, .. } => self.mov_imm(R11, bits as i64),
                    _ => {}
                }
                self.e(Inst::Btc { size: if double { Size::Q } else { Size::D }, dst: R11, bit: if double { 63 } else { 31 } });
                match self.loc(r) {
                    Loc::Xmm(x) => self.e(Inst::MovToXmm { size: Size::Q, dst: x, src: R11 }),
                    Loc::Spill(k) => {
                        let m = self.spill_mem(k);
                        self.e(Inst::MovMR { size: Size::Q, dst: m, src: R11 });
                    }
                    _ => {}
                }
            }
            InstKind::Fsqrt(v) => {
                let r = r.expect("result");
                let double = self.double(r);
                let x = self.dst_xmm(r);
                let src = self.xsrc(v, XMM14);
                self.e(Inst::SseArith { op: SseOp::Sqrt, double, dst: x, src });
                self.finish_xmm(r, x);
            }
            InstKind::FloatBinary { op, lhs, rhs } => {
                let r = r.expect("result");
                let double = self.double(r);
                let x = self.dst_xmm(r);
                // See the integer case: commutative and the destination
                // took the second operand's register.
                let swapped = lhs != rhs && matches!(op, FloatBinOp::Fadd | FloatBinOp::Fmul) && self.loc(rhs) == Loc::Xmm(x) && matches!(self.loc(r), Loc::Xmm(_));
                let (lhs, rhs) = if swapped { (rhs, lhs) } else { (lhs, rhs) };
                let a = self.xmm(lhs, XMM14);
                if a != x {
                    self.e(Inst::SseMov { double: true, dst: x, src: XRm::X(a) });
                }
                let b = self.xsrc(rhs, XMM14);
                let sop = match op {
                    FloatBinOp::Fadd => SseOp::Add,
                    FloatBinOp::Fsub => SseOp::Sub,
                    FloatBinOp::Fmul => SseOp::Mul,
                    FloatBinOp::Fdiv => SseOp::Div,
                };
                self.e(Inst::SseArith { op: sop, double, dst: x, src: b });
                self.finish_xmm(r, x);
            }
            InstKind::Icmp { cc, lhs, rhs } => {
                let r = r.expect("result");
                self.emit_cmp(lhs, rhs);
                let dg = self.dst_gpr(r);
                self.e(Inst::Setcc { cc: int_cond(cc), dst: dg });
                self.finish_gpr(r, dg);
            }
            InstKind::Fcmp { cc, lhs, rhs } => {
                let r = r.expect("result");
                let double = self.double(lhs);
                let (a, b) = match cc {
                    FloatCC::Lt | FloatCC::Le => (rhs, lhs),
                    _ => (lhs, rhs),
                };
                let ax = self.xmm(a, XMM15);
                let bx = self.xsrc(b, XMM14);
                self.e(Inst::Ucomis { double, a: ax, b: bx });
                self.float_flags_to_bool(cc, r);
            }
            InstKind::Cast { op, arg } => self.cast(op, arg, r.expect("result")),
            InstKind::Select { cond, then, els } => {
                let r = r.expect("result");
                if f.value_type(r).is_float() {
                    let x = self.dst_xmm(r);
                    let e = self.xsrc(els, XMM14);
                    self.e(Inst::SseMov { double: true, dst: x, src: e });
                    let c = self.gpr(cond, RAX);
                    self.e(Inst::Test { size: Size::B, a: c, b: c });
                    let skip = self.code.new_label();
                    self.e(Inst::Jcc(Cond::E, skip));
                    let tv = self.xsrc(then, XMM14);
                    self.e(Inst::SseMov { double: true, dst: x, src: tv });
                    self.e(Inst::Bind(skip));
                    self.finish_xmm(r, x);
                } else {
                    // The compare first when it is fused (see the block
                    // loop): `mov`, `lea` and loads below keep the flags.
                    // Otherwise the condition is tested first too, so that
                    // rax is free again for `then`.
                    let cc = match self.select_cmp.get(&i).map(|&c| self.f.inst(c).kind.clone()) {
                        Some(InstKind::Icmp { cc, lhs, rhs }) => {
                            self.emit_cmp(lhs, rhs);
                            int_cond(cc)
                        }
                        _ => {
                            let c = self.gpr(cond, RAX);
                            self.e(Inst::Test { size: Size::B, a: c, b: c });
                            Cond::Ne
                        }
                    };
                    let dg = self.dst_gpr(r);
                    let tsrc = match self.loc(then) {
                        Loc::Gpr(g) => Rm::R(g),
                        Loc::Spill(k) => Rm::M(self.spill_mem(k)),
                        _ => Rm::R(self.gpr(then, RAX)),
                    };
                    self.copy_to(dg, els);
                    self.e(Inst::Cmov { cc, size: Size::Q, dst: dg, src: tsrc });
                    self.finish_gpr(r, dg);
                }
            }
            InstKind::PtrAdd { ptr, offset } => {
                let r = r.expect("result");
                let dg = self.dst_gpr(r);
                match (self.loc(ptr), self.loc(offset)) {
                    (Loc::Slot(s), Loc::Imm(k)) if fits_i32(k) => {
                        let m = self.slot_mem(s, k as i32);
                        self.e(Inst::Lea { dst: dg, mem: m });
                    }
                    (Loc::Sym { sym, got: false }, Loc::Imm(k)) if fits_i32(k) => self.e(Inst::Lea { dst: dg, mem: Mem::Rip { sym, addend: k as i32 } }),
                    (Loc::Gpr(p), Loc::Imm(k)) if fits_i32(k) => self.e(Inst::Lea { dst: dg, mem: Mem::base(p, k as i32) }),
                    (Loc::Gpr(p), Loc::Gpr(o)) => self.e(Inst::Lea { dst: dg, mem: Mem::Index { base: p, index: o, scale: 1, disp: 0 } }),
                    _ => {
                        self.copy_to(dg, ptr);
                        self.alu(AluOp::Add, Size::Q, dg, offset, RAX);
                    }
                }
                self.finish_gpr(r, dg);
            }
            InstKind::Load { .. } if r.is_some_and(|r| self.a.fused_loads.contains_key(&r)) => {
                // Emitted by the extension that follows (`fuse_loads`).
            }
            InstKind::Load { ptr, offset, .. } => {
                let r = r.expect("result");
                let t = f.value_type(r);
                let mem = self.mem_operand(ptr, offset, R11);
                if t.is_float() {
                    let x = self.dst_xmm(r);
                    self.e(Inst::SseMov { double: t == Type::F64, dst: x, src: XRm::M(mem) });
                    self.finish_xmm(r, x);
                } else {
                    // (A result in r11, R4c: loaded there, not through rax.)
                    let dg = match self.loc(r) {
                        Loc::Gpr(g) => g,
                        Loc::Spill(SENTINEL_SLOT) => R11,
                        _ => RAX,
                    };
                    self.load_int(dg, mem, t);
                    self.finish_gpr(r, dg);
                }
            }
            InstKind::Store { value, ptr, offset, .. } => {
                let vt = f.value_type(value);
                // The value may need rax (a constant, a spilled integer):
                // the address must not hold it then.
                let needs_rax = match self.loc(value) {
                    Loc::Gpr(_) | Loc::Xmm(_) => false,
                    Loc::Spill(_) => !vt.is_float(),
                    Loc::Imm(k) => isize_of(vt) == Size::Q && !fits_i32(k),
                    _ => true,
                };
                let mem = if needs_rax { self.mem_operand_no_rax(ptr, offset) } else { self.mem_operand(ptr, offset, R11) };
                if vt.is_float() {
                    let double = vt == Type::F64;
                    match self.loc(value) {
                        Loc::Xmm(x) => self.e(Inst::SseStore { double, dst: mem, src: x }),
                        Loc::Spill(k) => {
                            let m = self.spill_mem(k);
                            self.e(Inst::SseMov { double, dst: XMM15, src: XRm::M(m) });
                            self.e(Inst::SseStore { double, dst: mem, src: XMM15 });
                        }
                        Loc::FImm { bits, .. } => {
                            self.mov_imm(RAX, bits as i64);
                            self.e(Inst::MovMR { size: if double { Size::Q } else { Size::D }, dst: mem, src: RAX });
                        }
                        _ => return Err("store of a float value without a location".into()),
                    }
                } else {
                    let size = isize_of(vt);
                    match self.loc(value) {
                        Loc::Imm(k) if size != Size::Q || fits_i32(k) => self.e(Inst::MovMI { size, dst: mem, imm: k as i32 }),
                        Loc::Gpr(g) => self.e(Inst::MovMR { size, dst: mem, src: g }),
                        _ => {
                            let g = self.gpr(value, RAX);
                            self.e(Inst::MovMR { size, dst: mem, src: g });
                        }
                    }
                }
            }
            InstKind::Call { callee, args } => {
                let target = self.m.func(callee);
                let sig = target.sig.clone();
                let sym = self.syms.funcs[callee.index()];
                self.call(i, CallTarget::Sym(sym), &args, &sig, r)?;
            }
            InstKind::CallIndirect { sig, callee, args } => {
                let sig = f.signatures[sig.index()].clone();
                self.call(i, CallTarget::Ptr(callee), &args, &sig, r)?;
            }
            // Defined by the call (see `call`): nothing to emit here.
            InstKind::Result2(_) => {}
            InstKind::Reduce { op, arg } => {
                // Fold the upper half onto the lower one (and, for four
                // lanes, the odd lanes onto the even ones), then lane 0.
                let r = r.expect("result");
                let q = f.value_type(arg).lane() == Some(Type::I64);
                let vop = match op {
                    IntBinOp::Add => if q { VecOp::PaddQ } else { VecOp::PaddD },
                    IntBinOp::And => VecOp::Pand,
                    IntBinOp::Or => VecOp::Por,
                    IntBinOp::Xor => VecOp::Pxor,
                    _ => return Err(format!("reduce {}", op.name())),
                };
                let mut x = self.vreg(arg, XMM15)?;
                if f.value_type(arg).bits() == 256 {
                    // The two halves combined first (the low half of a
                    // ymm register is the xmm register).
                    let y = self.yreg(arg, XMM15)?;
                    self.e(Inst::AvxExtractHigh { dst: XMM14, src: y });
                    self.e(Inst::VecArith { op: vop, dst: XMM14, src: XRm::X(y) });
                    self.e(Inst::VecMov { dst: XMM15, src: XRm::X(XMM14) });
                    x = XMM15;
                }
                self.e(Inst::Pshufd { dst: XMM14, src: XRm::X(x), imm: 0x4E });
                self.e(Inst::VecArith { op: vop, dst: XMM14, src: XRm::X(x) });
                let mut out = XMM14;
                if !q {
                    self.e(Inst::Pshufd { dst: XMM15, src: XRm::X(XMM14), imm: 0xB1 });
                    self.e(Inst::VecArith { op: vop, dst: XMM15, src: XRm::X(XMM14) });
                    out = XMM15;
                }
                let d = self.dst_gpr(r);
                self.e(Inst::MovFromXmm { size: if q { Size::Q } else { Size::D }, dst: d, src: out });
                self.finish_gpr(r, d);
            }
            InstKind::Splat(_) | InstKind::Widen { .. } | InstKind::Narrow { .. } => return Err("vector instruction with a scalar result".into()),
            InstKind::Memcpy { dst, src, size } => {
                if size > INLINE_MEM_LIMIT {
                    let sym = self.syms.memcpy.ok_or("memcpy symbol missing")?;
                    self.save_around(i);
                    let moves = vec![(Dst::G(RDI), self.msrc(dst)), (Dst::G(RSI), self.msrc(src)), (Dst::G(RDX), MSrc::Imm(size as i64))];
                    self.parallel_move(moves);
                    self.e(Inst::CallSym(sym));
                    self.restore_after(i);
                } else {
                    let dm = self.mem_operand(dst, 0, R11);
                    let sm = self.mem_operand(src, 0, RAX);
                    self.copy_chunks(dm, Some((src, sm)), size);
                }
            }
            InstKind::VaStart { ap } => {
                let area = self.frame.va_area.ok_or("va_start in a function that is not variadic")?;
                let (ni, nf, ns) = self.frame.va_used;
                let p = self.gpr(ap, R11);
                self.e(Inst::MovMI { size: Size::D, dst: Mem::base(p, 0), imm: 8 * ni });
                self.e(Inst::MovMI { size: Size::D, dst: Mem::base(p, 4), imm: 48 + 16 * nf });
                self.e(Inst::Lea { dst: RAX, mem: Mem::base(RBP, 16 + 8 * ns) });
                self.e(Inst::MovMR { size: Size::Q, dst: Mem::base(p, 8), src: RAX });
                self.e(Inst::Lea { dst: RAX, mem: Mem::base(RBP, area) });
                self.e(Inst::MovMR { size: Size::Q, dst: Mem::base(p, 16), src: RAX });
            }
            InstKind::Memset { dst, byte, size } => {
                if size > INLINE_MEM_LIMIT {
                    let sym = self.syms.memset.ok_or("memset symbol missing")?;
                    self.save_around(i);
                    let moves = vec![(Dst::G(RDI), self.msrc(dst)), (Dst::G(RSI), MSrc::Imm(i64::from(byte))), (Dst::G(RDX), MSrc::Imm(size as i64))];
                    self.parallel_move(moves);
                    self.e(Inst::CallSym(sym));
                    self.restore_after(i);
                } else {
                    let dm = self.mem_operand(dst, 0, R11);
                    let pattern = u64::from(byte) * 0x0101_0101_0101_0101;
                    self.mov_imm(RAX, pattern as i64);
                    self.copy_chunks(dm, None, size);
                }
            }
        }
        Ok(())
    }

    /// Copy from `src` (its value and its address operand) to the address
    /// `dm`, or fill `dm` with the pattern in rax (`src = None`). Only rax
    /// and r11 (and xmm15) are used: the data goes through whichever of
    /// them neither address needs, else through xmm15 — and the 2- and
    /// 1-byte tail through rax, after the source address is formed in it
    /// again for each piece.
    fn copy_chunks(&mut self, dm: Mem, src: Option<(Value, Mem)>, size: u64) {
        let at = |m: Mem, off: i32| match m {
            Mem::Base { base, disp } => Mem::Base { base, disp: disp + off },
            Mem::Index { base, index, scale, disp } => Mem::Index { base, index, scale, disp: disp + off },
            Mem::Rip { sym, addend } => Mem::Rip { sym, addend: addend + off },
            m => unreachable!("copy through {m:?}"),
        };
        let uses = |m: &Mem, r: Gpr| matches!(m, Mem::Base { base, .. } if *base == r);
        // (The source address is formed in rax when it needs a register.)
        let data = match src {
            None => Some(RAX),
            Some(_) if !uses(&dm, R11) => Some(R11),
            Some((_, sm)) if !uses(&sm, RAX) => Some(RAX),
            Some(_) => None,
        };
        let mut off: i32 = 0;
        let mut left = size;
        for (chunk, sz) in [(8u64, Size::Q), (4, Size::D), (2, Size::W), (1, Size::B)] {
            while left >= chunk {
                match (src, data) {
                    (None, Some(d)) => self.e(Inst::MovMR { size: sz, dst: at(dm, off), src: d }),
                    (Some((_, sm)), Some(d)) => {
                        self.e(Inst::MovRM { size: sz, dst: d, src: at(sm, off) });
                        self.e(Inst::MovMR { size: sz, dst: at(dm, off), src: d });
                    }
                    (Some((_, sm)), None) if chunk >= 4 => {
                        let double = chunk == 8;
                        self.e(Inst::SseMov { double, dst: XMM15, src: XRm::M(at(sm, off)) });
                        self.e(Inst::SseStore { double, dst: at(dm, off), src: XMM15 });
                    }
                    (Some((v, _)), None) => {
                        let p = self.gpr(v, RAX);
                        self.e(Inst::MovRM { size: sz, dst: RAX, src: Mem::base(p, off) });
                        self.e(Inst::MovMR { size: sz, dst: at(dm, off), src: RAX });
                    }
                    (None, None) => unreachable!("a fill has its pattern in rax"),
                }
                off += chunk as i32;
                left -= chunk;
            }
        }
    }

    /// Copy `size` bytes (a multiple of 8) from the object `src` points to
    /// into the outgoing argument area at `[rsp + disp]`, through rax, r11
    /// and xmm15 only: the argument registers may already hold arguments
    /// (rcx and rdx are allocated).
    fn copy_to_outgoing(&mut self, src: Value, disp: i32, size: u32) {
        let sp = self.gpr(src, RAX);
        if u64::from(size) <= INLINE_MEM_LIMIT {
            for off in (0..size as i32).step_by(8) {
                self.e(Inst::MovRM { size: Size::Q, dst: R11, src: Mem::base(sp, off) });
                self.e(Inst::MovMR { size: Size::Q, dst: Mem::base(RSP, disp + off), src: R11 });
            }
            return;
        }
        // Word loop from the top down: r11 = bytes left, the data in xmm15
        // (`movsd` moves the 8 bytes unchanged).
        let top = self.code.new_label();
        self.mov_imm(R11, i64::from(size));
        self.e(Inst::Bind(top));
        self.e(Inst::SseMov { double: true, dst: XMM15, src: XRm::M(Mem::Index { base: sp, index: R11, scale: 1, disp: -8 }) });
        self.e(Inst::SseStore { double: true, dst: Mem::Index { base: RSP, index: R11, scale: 1, disp: disp - 8 }, src: XMM15 });
        self.e(Inst::AluRI { op: AluOp::Sub, size: Size::Q, dst: R11, imm: 8 });
        self.e(Inst::Jcc(Cond::Ne, top));
    }

    /// Interval splitting: store the values kept in caller-saved registers
    /// across `inst` (a call) to their home slots…
    fn save_around(&mut self, inst: FInst) {
        for v in self.a.call_saves.get(&inst).cloned().unwrap_or_default() {
            let home = self.spill_mem(self.a.homes[v.index()].expect("split values have a home"));
            match self.loc(v) {
                Loc::Gpr(g) => self.e(Inst::MovMR { size: Size::Q, dst: home, src: g }),
                Loc::Xmm(x) => self.e(Inst::SseStore { double: true, dst: home, src: x }),
                _ => {}
            }
        }
    }

    /// …and reload them after it.
    fn restore_after(&mut self, inst: FInst) {
        for v in self.a.call_saves.get(&inst).cloned().unwrap_or_default() {
            let home = self.spill_mem(self.a.homes[v.index()].expect("split values have a home"));
            match self.loc(v) {
                Loc::Gpr(g) => self.e(Inst::MovRM { size: Size::Q, dst: g, src: home }),
                Loc::Xmm(x) => self.e(Inst::SseMov { double: true, dst: x, src: XRm::M(home) }),
                _ => {}
            }
        }
    }

    fn call(&mut self, inst: FInst, target: CallTarget, args: &[Value], sig: &frc_ir::Signature, result: Option<Value>) -> Result<(), String> {
        self.save_around(inst);
        self.call_args(target, args, sig)?;
        match target {
            CallTarget::Sym(s) => self.e(Inst::CallSym(s)),
            CallTarget::Ptr(_) => self.e(Inst::CallR(R11)),
        }
        self.call_results(inst, sig, result)
    }

    /// The arguments of a call in their registers and stack slots, the
    /// callee pointer in r11, and for a variadic callee the number of
    /// vector registers used in `al`.
    fn call_args(&mut self, target: CallTarget, args: &[Value], sig: &frc_ir::Signature) -> Result<(), String> {
        let f = self.f;
        let mut moves: Vec<(Dst, MSrc)> = Vec::new();
        let mut exts: Vec<(Gpr, Type, ArgExt)> = Vec::new();
        let mut stack: Vec<(i32, Value, ArgExt)> = Vec::new();
        // `frc_codegen::sysv::layout`: aggregates in memory occupy whole
        // stack slots, `long double`s and 16-byte aligned aggregates start
        // at even ones.
        let l = frc_codegen::sysv::layout(args.iter().enumerate().map(|(idx, &a)| (f.value_type(a), sig.ext_of(idx))));
        for (idx, (&a, place)) in args.iter().zip(&l.places).enumerate() {
            let (t, ext) = (f.value_type(a), sig.ext_of(idx));
            match *place {
                ArgPlace::Gp(i) => {
                    let r = INT_ARGS[usize::from(i)];
                    moves.push((Dst::G(r), self.msrc(a)));
                    exts.push((r, t, ext));
                }
                ArgPlace::Xmm(i) => moves.push((Dst::X(Xmm(i)), self.msrc(a))),
                ArgPlace::Stack(j) => stack.push((j as i32, a, ext)),
            }
        }
        let nf = l.sse;
        for (j, a, ext) in stack {
            let t = f.value_type(a);
            let m = Mem::base(RSP, 8 * j);
            if let ArgExt::ByVal { size: n, .. } = ext {
                self.copy_to_outgoing(a, 8 * j, n);
            } else if t == Type::F80 {
                self.fld80(a)?;
                self.x87m(X87MemOp::FstpT, m);
            } else if t.is_float() {
                let x = self.xmm(a, XMM15);
                self.e(Inst::SseStore { double: true, dst: m, src: x });
            } else {
                self.copy_to(RAX, a);
                self.extend_in_place(RAX, t, ext);
                self.e(Inst::MovMR { size: Size::Q, dst: m, src: RAX });
            }
        }
        if let CallTarget::Ptr(p) = target {
            self.copy_to(R11, p);
        }
        self.parallel_move(moves);
        for (r, t, ext) in exts {
            self.extend_in_place(r, t, ext);
        }
        if sig.variadic {
            self.e(Inst::MovRI { size: Size::D, dst: RAX, imm: nf as i64 });
        }
        Ok(())
    }

    /// After a call: its results to their homes, the values saved around
    /// it back.
    fn call_results(&mut self, inst: FInst, sig: &frc_ir::Signature, result: Option<Value>) -> Result<(), String> {
        // A `long double` result is in st0: to its home, or dropped (the
        // x87 stack must be empty again).
        let x87_pair = sig.ret == Some(Type::F80) && sig.ret2 == Some(Type::F80);
        if !x87_pair && (sig.ret2 == Some(Type::F80) || (sig.ret == Some(Type::F80) && sig.ret2.is_some())) {
            return Err("franker-native: an f80 (long double) result together with a result of another type is not supported".into());
        }
        if sig.ret == Some(Type::F80) {
            self.fstp80(result);
        }
        if x87_pair {
            // `_Complex long double` (class COMPLEX_X87): the imaginary
            // part was in st1, now st0 — to the home of the `result2`
            // value (copied to any other one), or dropped.
            let seconds = self.seconds.get(&inst).cloned().unwrap_or_default();
            let homes: Vec<Mem> = seconds.iter().filter_map(|&v| self.x87_home(v)).collect();
            match homes.split_first() {
                Some((&first, rest)) => {
                    self.x87m(X87MemOp::FstpT, first);
                    for &m in rest {
                        self.x87m(X87MemOp::FldT, first);
                        self.x87m(X87MemOp::FstpT, m);
                    }
                }
                None => self.fstp80(None),
            }
            self.restore_after(inst);
            return Ok(());
        }
        // Results: the first in rax/xmm0, the second (read by `result2`)
        // in the next return register of its class. Moved simultaneously:
        // a destination may be the other value's return register.
        let first_float = sig.ret.is_some_and(Type::is_float);
        let second_float = sig.ret2.is_some_and(Type::is_float);
        let (r1, r2) = return_regs(first_float, second_float);
        let as_src = |d: Dst| match d {
            Dst::G(g) => MSrc::G(g),
            Dst::X(x) => MSrc::X(x),
            Dst::M(m) => MSrc::M(m),
        };
        let mut results: Vec<(Dst, MSrc)> = Vec::new();
        if let Some(d) = result.and_then(|r| self.mdst(r)) {
            results.push((d, as_src(r1)));
        }
        for v in self.seconds.get(&inst).cloned().unwrap_or_default() {
            if let Some(d) = self.mdst(v) {
                results.push((d, as_src(r2)));
            }
        }
        self.parallel_move(results);
        self.restore_after(inst);
        Ok(())
    }

    fn cast(&mut self, op: CastOp, arg: Value, r: Value) {
        let f = self.f;
        let from = f.value_type(arg);
        let to = f.value_type(r);
        match op {
            CastOp::Sext | CastOp::Zext => {
                let dg = self.dst_gpr(r);
                let src = self.int_rm(arg, dg);
                match (op, from) {
                    (_, Type::I1) | (CastOp::Zext, Type::I8) => self.e(Inst::Movzx { from: Size::B, dst: dg, src }),
                    (CastOp::Zext, Type::I16) => self.e(Inst::Movzx { from: Size::W, dst: dg, src }),
                    (CastOp::Zext, Type::I32) => match src {
                        Rm::R(x) => self.e(Inst::MovRR { size: Size::D, dst: dg, src: x }),
                        Rm::M(m) => self.e(Inst::MovRM { size: Size::D, dst: dg, src: m }),
                    },
                    (CastOp::Sext, Type::I8) => self.e(Inst::Movsx { from: Size::B, to: if to.bits() > 32 { Size::Q } else { Size::D }, dst: dg, src }),
                    (CastOp::Sext, Type::I16) => self.e(Inst::Movsx { from: Size::W, to: if to.bits() > 32 { Size::Q } else { Size::D }, dst: dg, src }),
                    (CastOp::Sext, Type::I32) => self.e(Inst::Movsx { from: Size::D, to: Size::Q, dst: dg, src }),
                    _ => self.copy_to(dg, arg),
                }
                self.finish_gpr(r, dg);
            }
            CastOp::Trunc | CastOp::IntToPtr | CastOp::PtrToInt => {
                let dg = self.dst_gpr(r);
                self.copy_to(dg, arg);
                if to == Type::I1 {
                    self.e(Inst::AluRI { op: AluOp::And, size: Size::D, dst: dg, imm: 1 });
                }
                self.finish_gpr(r, dg);
            }
            CastOp::Sitofp | CastOp::Uitofp => {
                let double = to == Type::F64;
                let x = self.dst_xmm(r);
                let fb = from.bits();
                if fb < 32 {
                    self.copy_to(R11, arg);
                    let fs = if fb <= 8 { Size::B } else { Size::W };
                    if op == CastOp::Sitofp && from != Type::I1 {
                        self.e(Inst::Movsx { from: fs, to: Size::D, dst: R11, src: Rm::R(R11) });
                    } else {
                        self.e(Inst::Movzx { from: fs, dst: R11, src: Rm::R(R11) });
                    }
                    self.e(Inst::CvtIntToFp { double, size: Size::D, dst: x, src: Rm::R(R11) });
                } else if op == CastOp::Sitofp {
                    let size = if fb == 64 { Size::Q } else { Size::D };
                    let src = self.int_rm(arg, R11);
                    self.e(Inst::CvtIntToFp { double, size, dst: x, src });
                } else if fb == 32 {
                    match self.int_rm(arg, R11) {
                        Rm::R(g) => self.e(Inst::MovRR { size: Size::D, dst: R11, src: g }),
                        Rm::M(m) => self.e(Inst::MovRM { size: Size::D, dst: R11, src: m }),
                    }
                    self.e(Inst::CvtIntToFp { double, size: Size::Q, dst: x, src: Rm::R(R11) });
                } else {
                    let big = self.code.new_label();
                    let done = self.code.new_label();
                    self.copy_to(R11, arg);
                    self.e(Inst::Test { size: Size::Q, a: R11, b: R11 });
                    self.e(Inst::Jcc(Cond::S, big));
                    self.e(Inst::CvtIntToFp { double, size: Size::Q, dst: x, src: Rm::R(R11) });
                    self.e(Inst::Jmp(done));
                    self.e(Inst::Bind(big));
                    self.e(Inst::MovRR { size: Size::Q, dst: RAX, src: R11 });
                    self.e(Inst::Shift { op: ShiftOp::Shr, size: Size::Q, dst: RAX, amount: Some(1) });
                    self.e(Inst::AluRI { op: AluOp::And, size: Size::D, dst: R11, imm: 1 });
                    self.e(Inst::AluRR { op: AluOp::Or, size: Size::Q, dst: RAX, src: R11 });
                    self.e(Inst::CvtIntToFp { double, size: Size::Q, dst: x, src: Rm::R(RAX) });
                    self.e(Inst::SseArith { op: SseOp::Add, double, dst: x, src: XRm::X(x) });
                    self.e(Inst::Bind(done));
                }
                self.finish_xmm(r, x);
            }
            CastOp::Fptosi | CastOp::Fptoui => self.fp_to_int(op == CastOp::Fptosi, arg, r),
            CastOp::Fpromote | CastOp::Fdemote => {
                let x = self.dst_xmm(r);
                let src = self.xsrc(arg, XMM14);
                self.e(Inst::CvtFpToFp { to_double: op == CastOp::Fpromote, dst: x, src });
                self.finish_xmm(r, x);
            }
        }
    }

    /// Saturating float → integer conversion (NaN → 0), as FIR specifies.
    fn fp_to_int(&mut self, signed: bool, arg: Value, r: Value) {
        let double = self.double(arg);
        let n = self.f.value_type(r).bits();
        let xs = XMM14;
        let src = self.xsrc(arg, XMM14);
        if src != XRm::X(XMM14) {
            self.e(Inst::SseMov { double: true, dst: xs, src });
        }
        let nan = self.code.new_label();
        let done = self.code.new_label();
        let max = self.code.new_label();
        self.e(Inst::Ucomis { double, a: xs, b: XRm::X(xs) });
        self.e(Inst::Jcc(Cond::P, nan));
        let cvt_size = if n > 32 { Size::Q } else { Size::D };
        let (max_val, min_label) = if signed {
            let min = self.code.new_label();
            self.fconst(XMM15, 2f64.powi(n as i32 - 1), double);
            self.e(Inst::Ucomis { double, a: xs, b: XRm::X(XMM15) });
            self.e(Inst::Jcc(Cond::Ae, max));
            self.fconst(XMM15, -(2f64.powi(n as i32 - 1)), double);
            self.e(Inst::Ucomis { double, a: xs, b: XRm::X(XMM15) });
            self.e(Inst::Jcc(Cond::B, min));
            self.e(Inst::CvtFpToInt { double, size: cvt_size, dst: R11, src: XRm::X(xs) });
            self.e(Inst::Jmp(done));
            let mx = if n >= 64 { i64::MAX } else { (1i64 << (n - 1)) - 1 };
            (mx, Some(min))
        } else {
            self.e(Inst::Xorps { dst: XMM15, src: XMM15 });
            self.e(Inst::Ucomis { double, a: xs, b: XRm::X(XMM15) });
            self.e(Inst::Jcc(Cond::Be, nan));
            self.fconst(XMM15, 2f64.powi(n as i32), double);
            self.e(Inst::Ucomis { double, a: xs, b: XRm::X(XMM15) });
            self.e(Inst::Jcc(Cond::Ae, max));
            if n < 64 {
                self.e(Inst::CvtFpToInt { double, size: Size::Q, dst: R11, src: XRm::X(xs) });
                self.e(Inst::Jmp(done));
            } else {
                let big = self.code.new_label();
                self.fconst(XMM15, 2f64.powi(63), double);
                self.e(Inst::Ucomis { double, a: xs, b: XRm::X(XMM15) });
                self.e(Inst::Jcc(Cond::Ae, big));
                self.e(Inst::CvtFpToInt { double, size: Size::Q, dst: R11, src: XRm::X(xs) });
                self.e(Inst::Jmp(done));
                self.e(Inst::Bind(big));
                self.e(Inst::SseArith { op: SseOp::Sub, double, dst: xs, src: XRm::X(XMM15) });
                self.e(Inst::CvtFpToInt { double, size: Size::Q, dst: R11, src: XRm::X(xs) });
                self.e(Inst::Btc { size: Size::Q, dst: R11, bit: 63 });
                self.e(Inst::Jmp(done));
            }
            let mx = if n >= 64 { -1 } else { ((1u64 << n) - 1) as i64 };
            (mx, None)
        };
        self.e(Inst::Bind(max));
        self.mov_imm(R11, max_val);
        self.e(Inst::Jmp(done));
        if let Some(min) = min_label {
            self.e(Inst::Bind(min));
            let mn = if n >= 64 { i64::MIN } else { -(1i64 << (n - 1)) };
            self.e(Inst::MovRI { size: Size::Q, dst: R11, imm: mn });
            self.e(Inst::Jmp(done));
        }
        self.e(Inst::Bind(nan));
        self.e(Inst::MovRI { size: Size::D, dst: R11, imm: 0 });
        self.e(Inst::Bind(done));
        self.finish_conversion(r);
    }

    /// The result of a float → integer conversion, computed in r11, to the
    /// location of `r`. An `i1` result is its low bit: the conversion
    /// saturated it to [-1, 0] or [0, 1], and FIR's `i1` values are 0/1
    /// (as `fold::sat_*_to_int` and the Cranelift backend give them).
    fn finish_conversion(&mut self, r: Value) {
        if self.f.value_type(r) == Type::I1 {
            self.e(Inst::AluRI { op: AluOp::And, size: Size::D, dst: R11, imm: 1 });
        }
        match self.loc(r) {
            Loc::Gpr(g) => self.e(Inst::MovRR { size: Size::Q, dst: g, src: R11 }),
            Loc::Spill(k) => {
                let m = self.spill_mem(k);
                self.e(Inst::MovMR { size: Size::Q, dst: m, src: R11 });
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
enum CallTarget {
    Sym(Sym),
    Ptr(Value),
}

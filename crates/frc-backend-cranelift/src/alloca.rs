//! `alloca` with Cranelift (docs/COMPAT_AUDIT.md §35).
//!
//! Cranelift lays a function's frame out once, in its prologue, and
//! addresses its stack slots and spill slots from `rsp`
//! (cranelift-codegen 0.135: `SyntheticAmode::SlotOffset` is `rsp +
//! outgoing_args_size + offset`), so a function compiled by it can never
//! move `rsp` itself. The memory of an `alloca` must lie on the stack
//! above every frame made after it (callees, signal handlers) and stay
//! until the function returns, so it goes *between* the function's frame
//! and the frames of the code after the `alloca`:
//!
//! * the function `f` stops at an `alloca` and calls its *trampoline*
//!   (`__frcc_alloca.N`, machine code of its own, [`trampoline_code`])
//!   with the size, the alignment, the *environment* (a block in `f`'s
//!   frame), the number of the `alloca` (its *site*) and the address of
//!   `f`'s *continuation*;
//! * the trampoline moves `rsp` down by the size (rounded up to 16, then
//!   down to the alignment) and calls the continuation with the
//!   environment, the new memory and the site;
//! * the continuation (`f.alloca_cont`, a copy of `f`) starts where that
//!   `alloca` returned and runs the rest of `f` — another `alloca` repeats
//!   the step from it — and returns `f`'s result, which the trampoline and
//!   `f` return as they get it (the trampoline touches no result
//!   register: `rax`, `rdx`, `xmm0`, `xmm1`, `st0`).
//!
//! So the memory is freed when `f` returns (the trampolines' frames go
//! with it) or when `longjmp` leaves `f`, as with gcc. A value computed
//! before an `alloca` and used after it goes through the environment: `f`
//! stores it there after computing it, and the continuation loads it (once,
//! on entry, when the continuation never computes it itself; else at each
//! use, after storing it at each computation). Constants and addresses of
//! globals and functions are computed again. `f`'s stack slots stay in
//! `f`'s frame: the continuation reaches them through addresses `f` puts
//! in the environment (an `asm` output, which FIR stores to a slot of the
//! function itself, goes to a slot of the continuation and is copied).
//!
//! The differences from a function that moves its own `rsp`: each
//! `alloca` takes a trampoline frame (16 bytes) and a continuation frame
//! on top of its memory, and the code after an `alloca` runs in a frame
//! of its own. Refused there (a precise error, with the way out): the
//! frame and return address (`__builtin_frame_address`,
//! `__builtin_return_address`: the continuation's own would not be `f`'s,
//! and `f`'s would not be what its callees see as their caller's frame).
//! `va_start` there copies a `va_list` that `f` starts on entry (the
//! continuation has no variable arguments; the state `va_start` gives does
//! not depend on where it runs, and the registers it points to are saved
//! in `f`'s frame). As the
//! `asm` trampolines and the x87 helpers, the trampolines have no unwind
//! information. x86-64 System V only: other targets keep the precise
//! refusal ([`frc_codegen::refuse_alloca`]).

use frc_codegen::CodegenError;
use frc_ir::asm::AsmOperandKind;
use frc_ir::{cfg, Block, FuncRef, Function, Inst, InstKind, Linkage, Module, Signature, StackSlot, SymAttrs, Terminator, Type, Value, ValueDef};
use std::collections::{BTreeMap, HashMap};

/// The module with every function that uses `alloca` split.
pub(crate) struct Lowered {
    pub(crate) module: Module,
    /// The trampolines: declarations in `module`, to be defined with
    /// [`trampoline_code`] as local functions.
    pub(crate) trampolines: Vec<usize>,
    /// Continuation → the function it continues (statistics, errors).
    pub(crate) continues: HashMap<usize, usize>,
}

/// The size of a `va_list` (x86-64 System V: `gp_offset`, `fp_offset`,
/// `overflow_arg_area`, `reg_save_area`).
const VA_LIST_BYTES: u64 = 24;

fn uses_alloca(f: &Function) -> bool {
    f.layout.iter().any(|&b| f.block(b).insts.iter().any(|&i| matches!(f.inst(i).kind, InstKind::Alloca { .. })))
}

/// Split every function of `m` that uses `alloca`; `None` when none does.
pub(crate) fn lower(m: &Module) -> Result<Option<Lowered>, CodegenError> {
    let todo: Vec<usize> = m.functions.iter().enumerate().filter(|(_, f)| !f.is_declaration() && uses_alloca(f)).map(|(i, _)| i).collect();
    if todo.is_empty() {
        return Ok(None);
    }
    let mut module = m.clone();
    let mut trampolines = Vec::new();
    let mut continues = HashMap::new();
    for fi in todo {
        let f = &m.functions[fi];
        let mut tsig = Signature::new(vec![Type::I64, Type::I64, Type::Ptr, Type::I32, Type::Ptr], f.sig.ret, false);
        tsig.ret2 = f.sig.ret2;
        tsig.ret_ext = f.sig.ret_ext;
        let tramp = module.declare_function(format!("__frcc_alloca.{}", trampolines.len()), tsig, Linkage::Local);
        let mut csig = Signature::new(vec![Type::Ptr, Type::Ptr, Type::I32], f.sig.ret, false);
        csig.ret2 = f.sig.ret2;
        csig.ret_ext = f.sig.ret_ext;
        let cont = module.declare_function(format!("{}.alloca_cont", f.name), csig.clone(), Linkage::Local);
        let (head, c) = split_function(f, tramp, cont, csig).map_err(|e| CodegenError::unsupported(e).in_function(f.name.clone()))?;
        module.functions[fi] = head;
        module.functions[cont.index()] = c;
        trampolines.push(tramp.index());
        continues.insert(cont.index(), fi);
        for i in [fi, cont.index()] {
            let errs = frc_ir_verifier::verify_function(&module.functions[i], &module);
            if let Some(e) = errs.first() {
                return Err(CodegenError::new(format!("alloca lowering produced invalid FIR: {e}")).in_function(f.name.clone()));
            }
        }
    }
    Ok(Some(Lowered { module, trampolines, continues }))
}

/// A set of values (bit per value).
#[derive(Clone, PartialEq, Eq)]
struct Bits(Vec<u64>);

impl Bits {
    fn new(n: usize) -> Self {
        Bits(vec![0; n.div_ceil(64)])
    }
    fn get(&self, v: Value) -> bool {
        self.0[v.index() / 64] >> (v.index() % 64) & 1 != 0
    }
    fn set(&mut self, v: Value) {
        self.0[v.index() / 64] |= 1 << (v.index() % 64);
    }
    fn remove(&mut self, v: Value) {
        self.0[v.index() / 64] &= !(1 << (v.index() % 64));
    }
    fn union_with(&mut self, o: &Bits) {
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            *a |= b;
        }
    }
    fn subtract(&mut self, o: &Bits) {
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            *a &= !b;
        }
    }
    fn values(&self) -> impl Iterator<Item = Value> + '_ {
        self.0.iter().enumerate().flat_map(|(w, &bits)| (0..64).filter(move |k| bits >> k & 1 != 0).map(move |k| Value((w * 64 + k) as u32)))
    }
}

/// The values live at the end of each block (by block index).
fn live_out(f: &Function) -> Vec<Bits> {
    let n = f.values.len();
    let order = cfg::reverse_postorder(f);
    let mut gen = vec![Bits::new(n); f.blocks.len()];
    let mut kill = vec![Bits::new(n); f.blocks.len()];
    for &b in &order {
        let bd = f.block(b);
        let (g, k) = (&mut gen[b.index()], &mut kill[b.index()]);
        for &p in &bd.params {
            k.set(p);
        }
        for &i in &bd.insts {
            for v in f.inst(i).kind.operands() {
                if !k.get(v) {
                    g.set(v);
                }
            }
            if let Some(r) = f.inst(i).result {
                k.set(r);
            }
        }
        if let Some(t) = &bd.term {
            for v in t.operands() {
                if !k.get(v) {
                    g.set(v);
                }
            }
        }
    }
    let mut live_in = vec![Bits::new(n); f.blocks.len()];
    let mut out = vec![Bits::new(n); f.blocks.len()];
    loop {
        let mut changed = false;
        for &b in order.iter().rev() {
            let mut o = Bits::new(n);
            if let Some(t) = &f.block(b).term {
                for s in t.successors() {
                    o.union_with(&live_in[s.index()]);
                }
            }
            let mut i = o.clone();
            i.subtract(&kill[b.index()]);
            i.union_with(&gen[b.index()]);
            if i != live_in[b.index()] {
                live_in[b.index()] = i;
                changed = true;
            }
            out[b.index()] = o;
        }
        if !changed {
            return out;
        }
    }
}

/// Computed again where it is needed instead of going through the
/// environment (the same value wherever it is computed).
fn rematerializable(f: &Function, v: Value) -> Option<InstKind> {
    let ValueDef::Inst(i) = f.value_def(v) else { return None };
    let k = &f.inst(i).kind;
    matches!(k, InstKind::Iconst(_) | InstKind::Fconst(_) | InstKind::F80const(_) | InstKind::GlobalAddr(_) | InstKind::FuncAddr(_) | InstKind::StackAddr(_)).then(|| k.clone())
}

/// The `alloca`s of `f` (layout order).
fn sites(f: &Function) -> Vec<Inst> {
    f.layout.iter().flat_map(|&b| f.block(b).insts.iter().copied()).filter(|&i| matches!(f.inst(i).kind, InstKind::Alloca { .. })).collect()
}

/// Cut `x` at each of its `alloca`s (`site_of`: instruction → site number):
/// the block ends with a call of the trampoline and returns its result;
/// what followed the `alloca` goes to a new block (the site's *tail*, in
/// the layout when `in_layout`). Returns the tail of each site.
fn cut(x: &mut Function, site_of: &HashMap<Inst, usize>, env: Value, tramp: FuncRef, cont: FuncRef, in_layout: bool) -> Vec<Option<Block>> {
    let mut tails = vec![None; site_of.len()];
    for b in x.layout.clone() {
        let here: Vec<(usize, usize)> = x.block(b).insts.iter().enumerate().filter_map(|(j, i)| site_of.get(i).map(|&k| (j, k))).collect();
        // From the last: a tail keeps the cuts made after it.
        for (j, k) in here.into_iter().rev() {
            let tail = if in_layout { x.create_block() } else { x.create_detached_block() };
            let rest = x.block_mut(b).insts.split_off(j + 1);
            let alloca = x.block_mut(b).insts.pop().expect("the alloca");
            let term = x.block_mut(b).term.take();
            x.block_mut(tail).insts = rest;
            x.block_mut(tail).term = term;
            let InstKind::Alloca { size, align } = x.inst(alloca).kind else { unreachable!("a site is an alloca") };
            let (_, a) = x.append_inst(b, InstKind::Iconst(i64::from(align.max(1))), Some(Type::I64));
            let (_, s) = x.append_inst(b, InstKind::Iconst(Type::I32.canonical_int(k as i64)), Some(Type::I32));
            let (_, c) = x.append_inst(b, InstKind::FuncAddr(cont), Some(Type::Ptr));
            let (ret, ret2) = (x.sig.ret, x.sig.ret2);
            let (_, r) = x.append_inst(b, InstKind::Call { callee: tramp, args: vec![size, a.expect("iconst"), env, s.expect("iconst"), c.expect("func_addr")] }, ret);
            let term = match (r, ret2) {
                (None, _) => Terminator::Ret(None),
                (Some(r), None) => Terminator::Ret(Some(r)),
                (Some(r), Some(t2)) => {
                    let (_, r2) = x.append_inst(b, InstKind::Result2(r), Some(t2));
                    Terminator::Ret2(r, r2.expect("result2"))
                }
            };
            x.set_terminator(b, term);
            tails[k] = Some(tail);
        }
    }
    tails
}

/// Replace every use of a value in `map` (instructions and terminators).
fn replace_uses(x: &mut Function, map: &HashMap<Value, Value>) {
    if map.is_empty() {
        return;
    }
    for b in x.layout.clone() {
        for i in x.block(b).insts.clone() {
            for v in x.inst_mut(i).kind.operands_mut() {
                if let Some(&n) = map.get(v) {
                    *v = n;
                }
            }
        }
        if let Some(t) = &mut x.block_mut(b).term {
            for v in t.operands_mut() {
                if let Some(&n) = map.get(v) {
                    *v = n;
                }
            }
        }
    }
}

/// Insert a store of each value in `store` (with its environment offset)
/// right after its definition: block parameters at the start of their
/// block (after the first `skip_entry` instructions of the entry block),
/// results after their instruction.
fn store_after_defs(x: &mut Function, env: Value, store: &BTreeMap<Value, i32>, skip_entry: usize) {
    let entry = x.entry();
    for b in x.layout.clone() {
        let mut at = if Some(b) == entry { skip_entry } else { 0 };
        for p in x.block(b).params.clone() {
            if let Some(&off) = store.get(&p) {
                x.insert_inst(b, at, InstKind::Store { value: p, ptr: env, offset: off, volatile: false }, None);
                at += 1;
            }
        }
        let mut j = at;
        while j < x.block(b).insts.len() {
            let i = x.block(b).insts[j];
            j += 1;
            if let Some(r) = x.inst(i).result {
                if let Some(&off) = store.get(&r) {
                    x.insert_inst(b, j, InstKind::Store { value: r, ptr: env, offset: off, volatile: false }, None);
                    j += 1;
                }
            }
        }
    }
}

/// `f` cut at its `alloca`s (calling `tramp`) and its continuation `cont`
/// (signature `csig`), or why it cannot be done.
fn split_function(f: &Function, tramp: FuncRef, cont: FuncRef, csig: Signature) -> Result<(Function, Function), String> {
    let site_list = sites(f);
    let site_of: HashMap<Inst, usize> = site_list.iter().enumerate().map(|(k, &i)| (i, k)).collect();
    let results: Vec<Value> = site_list.iter().map(|&i| f.inst(i).result.expect("alloca result")).collect();
    for &i in &site_list {
        if !matches!(f.value_type(f.inst(i).result.expect("alloca result")), Type::Ptr) {
            return Err("alloca with a result that is not a pointer".into());
        }
        let InstKind::Alloca { size, .. } = f.inst(i).kind else { unreachable!() };
        if f.value_type(size) != Type::I64 {
            return Err("alloca with a size that is not i64".into());
        }
    }
    // 1. The values live right after each `alloca` (its own result aside):
    // the continuation needs them from the code before.
    let out = live_out(f);
    let mut across = Bits::new(f.values.len());
    for &b in &f.layout {
        let insts = &f.block(b).insts;
        for (j, &i) in insts.iter().enumerate() {
            let Some(&k) = site_of.get(&i) else { continue };
            let mut live = out[b.index()].clone();
            if let Some(t) = &f.block(b).term {
                t.operands().for_each(|v| live.set(v));
            }
            for &later in insts[j + 1..].iter().rev() {
                if let Some(r) = f.inst(later).result {
                    live.remove(r);
                }
                f.inst(later).kind.operands().for_each(|v| live.set(v));
            }
            live.remove(results[k]);
            across.union_with(&live);
        }
    }
    let remat: HashMap<Value, InstKind> = across.values().filter_map(|v| rematerializable(f, v).map(|k| (v, k))).collect();
    if across.values().any(|v| f.layout.iter().any(|&b| f.block(b).insts.iter().any(|&i| matches!(f.inst(i).kind, InstKind::Result2(x) if x == v)))) {
        return Err("alloca between a call and its second result".into());
    }

    // 2. The continuation: `f` from each `alloca` on.
    let mut c = f.clone();
    c.name = format!("{}.alloca_cont", f.name);
    c.sig = csig;
    c.linkage = Linkage::Local;
    c.sym = SymAttrs::default();
    let e = c.create_block();
    c.layout.retain(|&b| b != e);
    c.layout.insert(0, e);
    let env = c.append_block_param(e, Type::Ptr);
    let mem = c.append_block_param(e, Type::Ptr);
    let site = c.append_block_param(e, Type::I32);
    let tails = cut(&mut c, &site_of, env, tramp, cont, true);
    let tails: Vec<Block> = tails.into_iter().map(|t| t.expect("every site is in the layout")).collect();
    if let [only] = tails.as_slice() {
        c.set_terminator(e, Terminator::Br { target: *only, args: Vec::new() });
    } else {
        let bad = c.create_block();
        c.set_terminator(bad, Terminator::Unreachable);
        c.set_terminator(e, Terminator::Switch { value: site, default: bad, cases: tails.iter().enumerate().map(|(k, &t)| (k as i64, t)).collect() });
    }
    cfg::remove_unreachable_blocks(&mut c);
    let mut va_start_after = false;
    for &b in &c.layout {
        for &i in &c.block(b).insts {
            let what = match c.inst(i).kind {
                InstKind::FrameAddr => "__builtin_frame_address",
                InstKind::ReturnAddr => "__builtin_return_address",
                InstKind::VaStart { .. } => {
                    va_start_after = true;
                    continue;
                }
                _ => continue,
            };
            return Err(format!(
                "'{what}' after 'alloca' is not supported by the Cranelift backend: the code after an 'alloca' runs in a frame of its own; use --backend franker-native"
            ));
        }
    }
    // What the continuation computes itself.
    let mut computed = Bits::new(c.values.len());
    for &b in &c.layout {
        c.block(b).params.iter().for_each(|&p| computed.set(p));
        for &i in &c.block(b).insts {
            if let Some(r) = c.inst(i).result {
                computed.set(r);
            }
        }
    }
    // The environment: the values that go through it, then the addresses
    // of `f`'s stack slots the continuation uses.
    let mut size = 0i64;
    let mut place = |bytes: u64| {
        let a = bytes.clamp(1, 16) as i64;
        size = (size + a - 1) / a * a;
        let off = size;
        size += bytes as i64;
        off
    };
    let mut env_off: BTreeMap<Value, i32> = BTreeMap::new();
    for v in across.values().filter(|v| !remat.contains_key(v)) {
        env_off.insert(v, place(f.value_type(v).bytes()) as i32);
    }
    let mut slots: BTreeMap<StackSlot, i32> = BTreeMap::new();
    let mut slot_of = |s: StackSlot, slots: &mut BTreeMap<StackSlot, i32>| {
        slots.entry(s).or_insert_with(|| place(8) as i32);
    };
    for &b in &c.layout {
        for &i in &c.block(b).insts {
            if let InstKind::StackAddr(s) = c.inst(i).kind {
                slot_of(s, &mut slots);
            }
        }
    }
    for k in remat.values() {
        if let InstKind::StackAddr(s) = k {
            slot_of(*s, &mut slots);
        }
    }
    // `va_start` in the continuation: the address of a `va_list` that `f`
    // starts on entry (`va_start` gives the same state wherever it runs in
    // a function; the register save area it points to is in `f`'s frame).
    let va_off = va_start_after.then(|| place(8) as i32);
    let env_size = size.max(8) as u64;

    // 3. In the continuation: on entry, the values it never computes
    // (loaded) and those computed again (constants, addresses, slot
    // addresses); a value it computes too is stored where it is computed
    // and loaded where it is used; an `alloca`'s own result is the new
    // memory (stored at its tail when a later `alloca` needs it).
    let mut map: HashMap<Value, Value> = HashMap::new();
    let mut at = 0;
    let mut slot_addr: BTreeMap<StackSlot, Value> = BTreeMap::new();
    for (&s, &off) in &slots {
        let (_, v) = c.insert_inst(e, at, InstKind::Load { ptr: env, offset: off, volatile: false }, Some(Type::Ptr));
        slot_addr.insert(s, v.expect("load"));
        at += 1;
    }
    if let Some(off) = va_off {
        let (_, v) = c.insert_inst(e, at, InstKind::Load { ptr: env, offset: off, volatile: false }, Some(Type::Ptr));
        let started = v.expect("load");
        at += 1;
        for b in c.layout.clone() {
            for i in c.block(b).insts.clone() {
                if let InstKind::VaStart { ap } = c.inst(i).kind {
                    c.inst_mut(i).kind = InstKind::Memcpy { dst: ap, src: started, size: VA_LIST_BYTES };
                }
            }
        }
    }
    for (&v, k) in &remat {
        let k = match k {
            InstKind::StackAddr(s) => {
                map.insert(v, slot_addr[s]);
                continue;
            }
            k => k.clone(),
        };
        let (_, n) = c.insert_inst(e, at, k, Some(f.value_type(v)));
        map.insert(v, n.expect("result"));
        at += 1;
    }
    let mut varying: BTreeMap<Value, i32> = BTreeMap::new();
    for (&v, &off) in &env_off {
        if computed.get(v) || results.contains(&v) {
            varying.insert(v, off);
        } else {
            let (_, n) = c.insert_inst(e, at, InstKind::Load { ptr: env, offset: off, volatile: false }, Some(f.value_type(v)));
            map.insert(v, n.expect("load"));
            at += 1;
        }
    }
    // The continuation's own stack-slot addresses: the slots are `f`'s.
    for b in c.layout.clone() {
        let insts = c.block(b).insts.clone();
        let mut keep = Vec::with_capacity(insts.len());
        for i in insts {
            match (c.inst(i).kind.clone(), c.inst(i).result) {
                (InstKind::StackAddr(s), Some(r)) => {
                    map.insert(r, slot_addr[&s]);
                }
                _ => keep.push(i),
            }
        }
        c.block_mut(b).insts = keep;
    }
    // The memory of each `alloca`.
    for (k, &t) in tails.iter().enumerate() {
        if c.layout.contains(&t) {
            match varying.get(&results[k]) {
                Some(&off) => {
                    c.insert_inst(t, 0, InstKind::Store { value: mem, ptr: env, offset: off, volatile: false }, None);
                }
                None => {
                    map.insert(results[k], mem);
                }
            }
        }
    }
    replace_uses(&mut c, &map);
    // Values computed in the continuation too: loaded at each use, stored
    // at each computation.
    if !varying.is_empty() {
        for b in c.layout.clone() {
            if b == e {
                continue;
            }
            let mut j = 0;
            while j < c.block(b).insts.len() {
                let i = c.block(b).insts[j];
                let used: Vec<Value> = c.inst(i).kind.operands().filter(|v| varying.contains_key(v)).collect();
                let mut fresh = HashMap::new();
                for v in used {
                    if let std::collections::hash_map::Entry::Vacant(slot) = fresh.entry(v) {
                        let (_, n) = c.insert_inst(b, j, InstKind::Load { ptr: env, offset: varying[&v], volatile: false }, Some(c.value_type(v)));
                        slot.insert(n.expect("load"));
                        j += 1;
                    }
                }
                if !fresh.is_empty() {
                    for v in c.inst_mut(i).kind.operands_mut() {
                        if let Some(&n) = fresh.get(v) {
                            *v = n;
                        }
                    }
                }
                j += 1;
            }
            let used: Vec<Value> = c.block(b).term.as_ref().map(|t| t.operands().filter(|v| varying.contains_key(v)).collect()).unwrap_or_default();
            let mut fresh = HashMap::new();
            for v in used {
                if let std::collections::hash_map::Entry::Vacant(slot) = fresh.entry(v) {
                    let (_, n) = c.append_inst(b, InstKind::Load { ptr: env, offset: varying[&v], volatile: false }, Some(c.value_type(v)));
                    slot.insert(n.expect("load"));
                }
            }
            if let Some(t) = &mut c.block_mut(b).term {
                for v in t.operands_mut() {
                    if let Some(&n) = fresh.get(v) {
                        *v = n;
                    }
                }
            }
        }
        let computed_varying: BTreeMap<Value, i32> = varying.iter().filter(|(v, _)| !results.contains(v)).map(|(&v, &o)| (v, o)).collect();
        store_after_defs(&mut c, env, &computed_varying, 0);
    }
    c.stack_slots.clear();
    c.slot_names.clear();
    // An `asm` stores a register or flag output into a stack slot of its
    // own function (FIR's rule: the backends address it from the frame,
    // with no register for it). `f`'s slots are reached through the
    // environment here, so the output goes to a slot of the continuation
    // and is copied to `f`'s slot right after the template.
    for b in c.layout.clone() {
        let mut j = 0;
        while j < c.block(b).insts.len() {
            let i = c.block(b).insts[j];
            let InstKind::Asm(a) = &c.inst(i).kind else {
                j += 1;
                continue;
            };
            let outs: Vec<(usize, u64)> = a
                .operands
                .iter()
                .filter(|o| o.output && matches!(o.kind, AsmOperandKind::Gpr(_) | AsmOperandKind::Xmm(_) | AsmOperandKind::Flag(_)))
                .filter_map(|o| o.arg.map(|k| (k as usize, u64::from(o.size))))
                .collect();
            let mut copies = Vec::with_capacity(outs.len());
            for (k, bytes) in outs {
                let s = c.create_stack_slot(bytes.max(1), bytes.max(1).next_power_of_two().min(16));
                let (_, t) = c.insert_inst(b, j, InstKind::StackAddr(s), Some(Type::Ptr));
                let t = t.expect("stack_addr");
                j += 1;
                let InstKind::Asm(a) = &mut c.inst_mut(i).kind else { unreachable!() };
                let dst = std::mem::replace(&mut a.args[k], t);
                copies.push(InstKind::Memcpy { dst, src: t, size: bytes });
            }
            let n = copies.len();
            for (m, k) in copies.into_iter().enumerate() {
                c.insert_inst(b, j + 1 + m, k, None);
            }
            j += 1 + n;
        }
    }

    // 4. `f` itself, up to its first `alloca`s: the environment in its
    // frame, the slot addresses stored on entry, every value the
    // continuation needs stored where it is computed.
    let mut head = f.clone();
    let env_slot = head.create_stack_slot(env_size, 16);
    let entry = head.entry().expect("a definition");
    let (_, henv) = head.insert_inst(entry, 0, InstKind::StackAddr(env_slot), Some(Type::Ptr));
    let henv = henv.expect("stack_addr");
    let mut at = 1;
    for (&s, &off) in &slots {
        let (_, a) = head.insert_inst(entry, at, InstKind::StackAddr(s), Some(Type::Ptr));
        head.insert_inst(entry, at + 1, InstKind::Store { value: a.expect("stack_addr"), ptr: henv, offset: off, volatile: false }, None);
        at += 2;
    }
    if let Some(off) = va_off {
        let s = head.create_stack_slot(VA_LIST_BYTES, 16);
        let (_, a) = head.insert_inst(entry, at, InstKind::StackAddr(s), Some(Type::Ptr));
        let a = a.expect("stack_addr");
        head.insert_inst(entry, at + 1, InstKind::VaStart { ap: a }, None);
        head.insert_inst(entry, at + 2, InstKind::Store { value: a, ptr: henv, offset: off, volatile: false }, None);
        at += 3;
    }
    cut(&mut head, &site_of, henv, tramp, cont, false);
    cfg::remove_unreachable_blocks(&mut head);
    let stored: BTreeMap<Value, i32> = env_off.iter().filter(|(v, _)| !results.contains(v)).map(|(&v, &o)| (v, o)).collect();
    store_after_defs(&mut head, henv, &stored, at);
    Ok((head, c))
}

/// The machine code of a trampoline (x86-64 System V): called as
/// `tramp(size, align, env, site, cont)`, it moves `rsp` down by `size`
/// rounded up to 16 and then down to a multiple of `align` (a power of
/// two), calls `cont(env, memory, site)` and returns what it returns
/// (`rax`, `rdx`, `xmm0`, `xmm1`, `st0` untouched), its frame — and the
/// memory — gone.
pub(crate) fn trampoline_code() -> Result<Vec<u8>, String> {
    use frc_backend_native::x64::{AluOp, Code, Inst as X, Mem, Size, R8, RBP, RCX, RDI, RDX, RSI, RSP};
    let v = vec![
        X::Push(RBP),
        X::MovRR { size: Size::Q, dst: RBP, src: RSP },
        X::AluRI { op: AluOp::Add, size: Size::Q, dst: RDI, imm: 15 },
        X::AluRI { op: AluOp::And, size: Size::Q, dst: RDI, imm: -16 },
        X::AluRR { op: AluOp::Sub, size: Size::Q, dst: RSP, src: RDI },
        X::Neg { size: Size::Q, dst: RSI },
        X::AluRR { op: AluOp::And, size: Size::Q, dst: RSP, src: RSI },
        X::MovRR { size: Size::Q, dst: RSI, src: RSP },
        X::MovRR { size: Size::Q, dst: RDI, src: RDX },
        X::MovRR { size: Size::D, dst: RDX, src: RCX },
        X::CallR(R8),
        X::Lea { dst: RSP, mem: Mem::base(RBP, 0) },
        X::Pop(RBP),
        X::Ret,
    ];
    let mut c = Code::new();
    c.assemble(&v, true);
    c.finish()?;
    Ok(c.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Module {
        frc_ir::parser::parse_module(text).unwrap_or_else(|e| panic!("{e}"))
    }

    /// The trampoline is the code its documentation describes (checked
    /// against GNU as where it is installed).
    #[test]
    fn trampoline_bytes() {
        let b = trampoline_code().unwrap();
        assert_eq!(
            b,
            [
                0x55, 0x48, 0x89, 0xE5, 0x48, 0x83, 0xC7, 0x0F, 0x48, 0x83, 0xE7, 0xF0, 0x48, 0x29, 0xFC, 0x48, 0xF7, 0xDE, 0x48, 0x21, 0xF4, 0x48, 0x89, 0xE6, 0x48, 0x89, 0xD7, 0x89, 0xCA,
                0x41, 0xFF, 0xD0, 0x48, 0x8D, 0x65, 0x00, 0x5D, 0xC3
            ]
        );
    }

    /// Two `alloca`s, one in a loop; values from before the first used
    /// after both; a value computed in the loop and used after the next
    /// `alloca`; the slot of a local: the head ends at the first `alloca`,
    /// the continuation starts at each, both are valid FIR.
    #[test]
    fn functions_are_split_at_each_alloca() {
        let m = parse(
            "module \"t\"\n\nfunc export @f(i64, i32) -> i64 {\n  ss0 = stack_slot size 4 align 4\nbb0(v0: i64, v1: i32):\n  v2 = stack_addr.ptr ss0\n  store v1, v2+0\n  v3 = alloca.ptr v0, 16\n  store v0, v3+0\n  br bb1(v0)\nbb1(v4: i64):\n  v5 = alloca.ptr v4, 16\n  v6 = load.i64 v3+0\n  v7 = add.i64 v6, v4\n  store v7, v5+0\n  v8 = load.i32 v2+0\n  v9 = sext.i64 v8\n  v10 = iconst.i64 1\n  v11 = sub.i64 v4, v10\n  v12 = icmp.i1 ne v11, v9\n  condbr v12, bb1(v11), bb2\nbb2:\n  v13 = load.i64 v5+0\n  ret v13\n}\n",
        );
        let l = lower(&m).unwrap().unwrap();
        assert_eq!(l.trampolines.len(), 1);
        let text = frc_ir::printer::print_module(&l.module);
        assert!(frc_ir_verifier::verify_module(&l.module).is_empty(), "{text}");
        assert!(text.contains("@__frcc_alloca.0") && text.contains("@f.alloca_cont"), "{text}");
        let head = &l.module.functions[0];
        assert!(!uses_alloca(head) && !uses_alloca(&l.module.functions[l.trampolines[0] + 1]), "{text}");
    }

    /// After the `alloca`: `va_start` (the continuation copies the
    /// `va_list` the head starts on entry) and an `asm` with a register
    /// output (stored to a slot of the continuation, then copied to the
    /// head's slot): both functions are valid FIR.
    #[test]
    fn va_start_and_asm_outputs_after_alloca() {
        let m = parse(
            "module \"t\"\n\nfunc export @h(i64, ...) -> i64 {\n  ss0 = stack_slot size 8 align 8\n  ss1 = stack_slot size 24 align 8\nbb0(v0: i64):\n  v1 = alloca.ptr v0, 16\n  v2 = stack_addr.ptr ss1\n  va_start v2\n  v3 = stack_addr.ptr ss0\n  asm \"leaq 7(%1), %0\" [out gpr:0xffcf 8, in gpr:0xffcf 8] (v3, v0) clobber(gpr 0x0000, xmm 0x0000) labels 0\n  v4 = load.i64 v3+0\n  store v4, v1+0\n  v5 = load.i64 v1+0\n  ret v5\n}\n",
        );
        let l = lower(&m).unwrap().unwrap();
        let text = frc_ir::printer::print_module(&l.module);
        assert!(frc_ir_verifier::verify_module(&l.module).is_empty(), "{text}");
        let head = &l.module.functions[0];
        let cont = &l.module.functions[l.trampolines[0] + 1];
        assert!(head.uses_va_start() && !cont.sig.variadic, "{text}");
        let kinds = |f: &Function| f.layout.iter().flat_map(|&b| f.block(b).insts.clone()).map(|i| f.inst(i).kind.clone()).collect::<Vec<_>>();
        let ck = kinds(cont);
        assert!(!ck.iter().any(|k| matches!(k, InstKind::VaStart { .. })), "{text}");
        assert_eq!(ck.iter().filter(|k| matches!(k, InstKind::Memcpy { size: VA_LIST_BYTES, .. })).count(), 1, "{text}");
        assert_eq!(ck.iter().filter(|k| matches!(k, InstKind::Memcpy { size: 8, .. })).count(), 1, "{text}");
        assert_eq!(cont.stack_slots.len(), 1, "{text}");
    }

    #[test]
    fn frame_address_after_alloca_is_refused() {
        let m = parse("module \"t\"\n\nfunc export @g(i64) -> ptr {\nbb0(v0: i64):\n  v1 = frame_addr.ptr\n  v2 = alloca.ptr v0, 16\n  v3 = frame_addr.ptr\n  ret v3\n}\n");
        let e = lower(&m).err().expect("refused").to_string();
        assert!(e.contains("'__builtin_frame_address' after 'alloca'") && e.contains("franker-native") && e.contains("in function 'g'"), "{e}");
        // Before the first `alloca` it is the function's own frame.
        let m = parse("module \"t\"\n\nfunc export @g(i64) -> ptr {\nbb0(v0: i64):\n  v1 = frame_addr.ptr\n  v2 = alloca.ptr v0, 16\n  store v1, v2+0\n  ret v1\n}\n");
        assert!(lower(&m).is_ok());
    }
}

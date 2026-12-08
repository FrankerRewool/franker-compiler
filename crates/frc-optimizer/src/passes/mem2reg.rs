//! Promote stack slots to SSA values (Cytron et al. with block parameters).
//!
//! A slot is promotable when every use of every `stack_addr` of it is the
//! address operand of a non-volatile `load`/`store` at offset 0 with one
//! consistent scalar type whose size equals the slot size. Block parameters
//! are inserted on the iterated dominance frontier of the stores; switch
//! edges into such blocks are split because `switch` cannot carry arguments.
//!
//! The same machinery powers the uninitialized-use analysis of
//! `frcc analyze`: run on a copy of the function with `analyze = true`.

use super::replace_uses;
use crate::FunctionPass;
use frc_ir::cfg::{predecessors, remove_unreachable_blocks, DomTree};
use frc_ir::{Block, Function, Inst, InstKind, Module, SourceLoc, StackSlot, Terminator, Type, Value, ValueDef};
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Default)]
pub struct Mem2Reg;

impl FunctionPass for Mem2Reg {
    fn name(&self) -> &'static str {
        "mem2reg"
    }

    fn run(&self, f: &mut Function, _m: &Module) -> bool {
        promote(f, false).promoted > 0
    }
}

/// Initialization state of a promoted variable at one of its reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum InitState {
    Initialized,
    /// Uninitialized on some paths that reach the read.
    MaybeUninitialized,
    /// Uninitialized on every path that reaches the read.
    Uninitialized,
}

/// A read of a promoted variable that is not initialized on all paths.
#[derive(Debug, Clone)]
pub struct UninitUse {
    pub name: Option<String>,
    pub loc: Option<SourceLoc>,
    pub state: InitState,
}

#[derive(Debug, Default)]
pub struct PromoteResult {
    pub promoted: usize,
    pub uninit: Vec<UninitUse>,
}

#[derive(Debug, Clone)]
struct SlotInfo {
    ok: bool,
    ty: Option<Type>,
}

/// Promote all promotable slots of `f`.
pub fn promote(f: &mut Function, analyze: bool) -> PromoteResult {
    let mut result = PromoteResult::default();
    if f.is_declaration() || f.stack_slots.is_empty() {
        return result;
    }
    remove_unreachable_blocks(f);
    let nslots = f.stack_slots.len();
    let mut info = vec![SlotInfo { ok: true, ty: None }; nslots];
    let mut addr_slot: HashMap<Value, StackSlot> = HashMap::new();
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            if let (InstKind::StackAddr(s), Some(r)) = (&f.inst(i).kind, f.inst(i).result) {
                addr_slot.insert(r, *s);
            }
        }
    }
    if addr_slot.is_empty() {
        return result;
    }
    let set_ty = |si: &mut SlotInfo, t: Type| match si.ty {
        None => si.ty = Some(t),
        Some(x) if x == t => {}
        Some(_) => si.ok = false,
    };
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            let d = f.inst(i);
            match &d.kind {
                InstKind::Load { ptr, offset, volatile } if addr_slot.contains_key(ptr) => {
                    let si = &mut info[addr_slot[ptr].index()];
                    if *offset != 0 || *volatile {
                        si.ok = false;
                    } else {
                        set_ty(si, f.value_type(d.result.expect("load result")));
                    }
                }
                InstKind::Store { value, ptr, offset, volatile } if addr_slot.contains_key(ptr) && !addr_slot.contains_key(value) => {
                    let si = &mut info[addr_slot[ptr].index()];
                    if *offset != 0 || *volatile {
                        si.ok = false;
                    } else {
                        set_ty(si, f.value_type(*value));
                    }
                }
                InstKind::StackAddr(_) => {}
                kind => {
                    for op in kind.operands() {
                        if let Some(s) = addr_slot.get(&op) {
                            info[s.index()].ok = false;
                        }
                    }
                }
            }
        }
        if let Some(t) = f.terminator(b) {
            for op in t.operands() {
                if let Some(s) = addr_slot.get(&op) {
                    info[s.index()].ok = false;
                }
            }
        }
    }
    for (i, si) in info.iter_mut().enumerate() {
        if let Some(t) = si.ty {
            if t.bytes() != f.stack_slots[i].size {
                si.ok = false;
            }
        }
    }
    // Promotable slots, densely numbered.
    let mut prom_index: Vec<Option<usize>> = vec![None; nslots];
    let mut prom: Vec<StackSlot> = Vec::new();
    for (i, si) in info.iter().enumerate() {
        if si.ok && addr_slot.values().any(|s| s.index() == i) {
            prom_index[i] = Some(prom.len());
            prom.push(StackSlot(i as u32));
        }
    }
    if prom.is_empty() {
        return result;
    }

    // Def blocks per promoted slot.
    let nblocks = f.blocks.len();
    let mut def_blocks: Vec<BTreeSet<Block>> = vec![BTreeSet::new(); prom.len()];
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            if let InstKind::Store { ptr, .. } = &f.inst(i).kind {
                if let Some(k) = addr_slot.get(ptr).and_then(|s| prom_index[s.index()]) {
                    def_blocks[k].insert(b);
                }
            }
        }
    }
    let dom = DomTree::compute(f);
    let preds = predecessors(f);
    let entry = f.entry().expect("defined function");
    let mut df: Vec<BTreeSet<Block>> = vec![BTreeSet::new(); nblocks];
    for &b in &dom.rpo {
        let ps = &preds[b.index()];
        if ps.len() < 2 {
            continue;
        }
        for &p in ps {
            if !dom.is_reachable(p) {
                continue;
            }
            let mut runner = p;
            loop {
                if Some(runner) == dom.idom(b) {
                    break;
                }
                df[runner.index()].insert(b);
                match dom.idom(runner) {
                    Some(r) => runner = r,
                    None => break,
                }
            }
        }
    }
    // Iterated dominance frontier per slot.
    let mut phi_blocks: Vec<BTreeSet<Block>> = vec![BTreeSet::new(); prom.len()];
    let mut dropped = vec![false; prom.len()];
    for k in 0..prom.len() {
        let mut work: Vec<Block> = def_blocks[k].iter().copied().collect();
        let mut queued: BTreeSet<Block> = def_blocks[k].clone();
        while let Some(x) = work.pop() {
            for &y in &df[x.index()] {
                if phi_blocks[k].insert(y) && queued.insert(y) {
                    work.push(y);
                }
            }
        }
        if phi_blocks[k].contains(&entry) {
            // The entry block's parameters are the function's; give up on
            // this slot (only possible with branches back to the entry).
            dropped[k] = true;
        }
    }
    if dropped.iter().any(|d| *d) {
        for (k, d) in dropped.iter().enumerate() {
            if *d {
                prom_index[prom[k].index()] = None;
                phi_blocks[k].clear();
            }
        }
    }

    // Split switch edges into blocks that receive parameters.
    let needs_params: BTreeSet<Block> = phi_blocks.iter().flat_map(|s| s.iter().copied()).collect();
    let layout_snapshot = f.layout.clone();
    for b in layout_snapshot {
        let Some(Terminator::Switch { default, cases, .. }) = f.terminator(b).cloned() else { continue };
        let mut targets: Vec<Block> = vec![default];
        targets.extend(cases.iter().map(|(_, t)| *t));
        targets.sort();
        targets.dedup();
        for t in targets {
            if needs_params.contains(&t) {
                let fwd = f.create_block();
                f.ins(fwd).br(t, vec![]);
                if let Some(term) = f.block_mut(b).term.as_mut() {
                    term.retarget(t, fwd);
                }
            }
        }
    }
    let dom = DomTree::compute(f);

    // Insert parameters.
    let mut block_phis: Vec<Vec<(usize, Value)>> = vec![Vec::new(); f.blocks.len()];
    let mut phi_values: BTreeSet<Value> = BTreeSet::new();
    for k in 0..prom.len() {
        if dropped[k] {
            continue;
        }
        let ty = info[prom[k].index()].ty.unwrap_or(Type::I32);
        for &b in &phi_blocks[k] {
            let p = f.append_block_param(b, ty);
            block_phis[b.index()].push((k, p));
            phi_values.insert(p);
        }
    }

    // Rename along the dominator tree.
    let mut children: Vec<Vec<Block>> = vec![Vec::new(); f.blocks.len()];
    for &b in &f.layout {
        if let Some(d) = dom.idom(b) {
            children[d.index()].push(b);
        }
    }
    let mut stacks: Vec<Vec<Value>> = vec![Vec::new(); prom.len()];
    let mut undef: Vec<Option<Value>> = vec![None; prom.len()];
    let mut undef_insts: Vec<Inst> = Vec::new();
    let mut undef_values: BTreeSet<Value> = BTreeSet::new();
    let mut replace: HashMap<Value, Value> = HashMap::new();
    let mut reads: Vec<(Inst, usize, Value)> = Vec::new();
    let is_prom = |v: &Value, addr_slot: &HashMap<Value, StackSlot>, prom_index: &[Option<usize>]| addr_slot.get(v).and_then(|s| prom_index[s.index()]);

    enum Step {
        Enter(Block),
        Exit(Vec<usize>),
    }
    let mut work = vec![Step::Enter(entry)];
    while let Some(step) = work.pop() {
        match step {
            Step::Exit(pushed) => {
                for (k, n) in pushed.iter().enumerate() {
                    for _ in 0..*n {
                        stacks[k].pop();
                    }
                }
            }
            Step::Enter(b) => {
                let mut pushed = vec![0usize; prom.len()];
                for &(k, p) in &block_phis[b.index()] {
                    stacks[k].push(p);
                    pushed[k] += 1;
                }
                let insts = f.block(b).insts.clone();
                let mut kept = Vec::with_capacity(insts.len());
                for i in insts {
                    let kind = f.inst(i).kind.clone();
                    match kind {
                        InstKind::Load { ptr, .. } if is_prom(&ptr, &addr_slot, &prom_index).is_some() => {
                            let k = is_prom(&ptr, &addr_slot, &prom_index).expect("checked");
                            let cur = current(f, k, &stacks, &mut undef, &mut undef_insts, &mut undef_values, &info, &prom);
                            let r = f.inst(i).result.expect("load result");
                            replace.insert(r, cur);
                            if analyze {
                                reads.push((i, k, cur));
                            }
                        }
                        InstKind::Store { value, ptr, .. } if is_prom(&ptr, &addr_slot, &prom_index).is_some() => {
                            let k = is_prom(&ptr, &addr_slot, &prom_index).expect("checked");
                            stacks[k].push(value);
                            pushed[k] += 1;
                        }
                        InstKind::StackAddr(s) if prom_index[s.index()].is_some() => {}
                        _ => kept.push(i),
                    }
                }
                f.block_mut(b).insts = kept;
                // Branch arguments for successors' new parameters.
                if let Some(term) = f.terminator(b).cloned() {
                    let mut args_for = |t: Block, f: &mut Function| -> Vec<Value> {
                        block_phis[t.index()]
                            .iter()
                            .map(|&(k, _)| current(f, k, &stacks, &mut undef, &mut undef_insts, &mut undef_values, &info, &prom))
                            .collect()
                    };
                    let new_term = match term {
                        Terminator::Br { target, mut args } => {
                            args.extend(args_for(target, f));
                            Terminator::Br { target, args }
                        }
                        Terminator::CondBr { cond, then, mut then_args, els, mut els_args } => {
                            then_args.extend(args_for(then, f));
                            els_args.extend(args_for(els, f));
                            Terminator::CondBr { cond, then, then_args, els, els_args }
                        }
                        Terminator::Switch { value, default, cases } => {
                            debug_assert!(block_phis[default.index()].is_empty());
                            debug_assert!(cases.iter().all(|(_, t)| block_phis[t.index()].is_empty()));
                            Terminator::Switch { value, default, cases }
                        }
                        other => other,
                    };
                    f.set_terminator(b, new_term);
                }
                work.push(Step::Exit(pushed));
                for &c in children[b.index()].iter().rev() {
                    work.push(Step::Enter(c));
                }
            }
        }
    }
    // Materialize undefined initial values at the top of the entry block.
    if !undef_insts.is_empty() {
        let mut insts = undef_insts.clone();
        insts.extend(f.block(entry).insts.iter().copied());
        f.block_mut(entry).insts = insts;
    }
    replace_uses(f, &replace);

    if analyze {
        result.uninit = classify_reads(f, &reads, &replace, &undef_values, &phi_values, &prom);
    }

    // Drop promoted slots and renumber the rest.
    let mut remap: Vec<Option<StackSlot>> = vec![None; nslots];
    let mut new_slots = Vec::new();
    let mut new_names = Vec::new();
    for i in 0..nslots {
        if prom_index[i].is_none() {
            remap[i] = Some(StackSlot(new_slots.len() as u32));
            new_slots.push(f.stack_slots[i]);
            new_names.push(f.slot_names.get(i).cloned().flatten());
        }
    }
    for inst in &mut f.insts {
        if let InstKind::StackAddr(s) = &mut inst.kind {
            if let Some(n) = remap.get(s.index()).copied().flatten() {
                *s = n;
            }
        }
    }
    result.promoted = nslots - new_slots.len();
    f.stack_slots = new_slots;
    f.slot_names = new_names;
    result
}

#[allow(clippy::too_many_arguments)]
fn current(
    f: &mut Function,
    k: usize,
    stacks: &[Vec<Value>],
    undef: &mut [Option<Value>],
    undef_insts: &mut Vec<Inst>,
    undef_values: &mut BTreeSet<Value>,
    info: &[SlotInfo],
    prom: &[StackSlot],
) -> Value {
    if let Some(v) = stacks[k].last() {
        return *v;
    }
    if let Some(v) = undef[k] {
        return v;
    }
    // Reading an uninitialized variable is undefined behaviour in C; FRC
    // deterministically yields zero.
    let ty = info[prom[k].index()].ty.unwrap_or(Type::I32);
    let kind = match ty {
        Type::F80 => InstKind::F80const(frc_ir::F80::ZERO),
        _ if ty.is_float() => InstKind::Fconst(0.0),
        _ => InstKind::Iconst(0),
    };
    let (inst, v) = f.create_inst(kind, Some(ty));
    let v = v.expect("result");
    undef_insts.push(inst);
    undef_values.insert(v);
    undef[k] = Some(v);
    v
}

fn classify_reads(
    f: &Function,
    reads: &[(Inst, usize, Value)],
    replace: &HashMap<Value, Value>,
    undef_values: &BTreeSet<Value>,
    phi_values: &BTreeSet<Value>,
    prom: &[StackSlot],
) -> Vec<UninitUse> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum S {
        Unknown,
        Def,
        Undef,
        Maybe,
    }
    let resolve = |mut v: Value| {
        while let Some(&r) = replace.get(&v) {
            v = r;
        }
        v
    };
    // Incoming arguments of each inserted parameter.
    let mut incoming: HashMap<Value, Vec<Value>> = HashMap::new();
    for &b in &f.layout {
        let Some(t) = f.terminator(b) else { continue };
        let mut edge = |target: Block, args: &[Value]| {
            for (p, a) in f.block(target).params.iter().zip(args) {
                if phi_values.contains(p) {
                    incoming.entry(*p).or_default().push(*a);
                }
            }
        };
        match t {
            Terminator::Br { target, args } => edge(*target, args),
            Terminator::CondBr { then, then_args, els, els_args, .. } => {
                edge(*then, then_args);
                edge(*els, els_args);
            }
            _ => {}
        }
    }
    let mut state: HashMap<Value, S> = phi_values.iter().map(|p| (*p, S::Unknown)).collect();
    let base = |v: Value, state: &HashMap<Value, S>| -> S {
        if undef_values.contains(&v) {
            S::Undef
        } else if let Some(s) = state.get(&v) {
            *s
        } else {
            S::Def
        }
    };
    let mut changed = true;
    while changed {
        changed = false;
        for p in phi_values {
            let mut acc = S::Unknown;
            for a in incoming.get(p).map(Vec::as_slice).unwrap_or(&[]) {
                let s = base(*a, &state);
                acc = match (acc, s) {
                    (x, S::Unknown) | (S::Unknown, x) => x,
                    (S::Maybe, _) | (_, S::Maybe) => S::Maybe,
                    (a, b) if a == b => a,
                    _ => S::Maybe,
                };
            }
            if state[p] != acc {
                state.insert(*p, acc);
                changed = true;
            }
        }
    }
    // Parameters fed only by cycles never see a definition.
    let final_state = |v: Value| match base(v, &state) {
        S::Unknown | S::Undef => InitState::Uninitialized,
        S::Maybe => InitState::MaybeUninitialized,
        S::Def => InitState::Initialized,
    };
    let mut out = Vec::new();
    for &(inst, k, v) in reads {
        let st = final_state(resolve(v));
        if st == InitState::Initialized {
            continue;
        }
        let name = f.slot_names.get(prom[k].index()).cloned().flatten();
        out.push(UninitUse { name, loc: f.inst_locs.get(&inst).copied(), state: st });
    }
    let _ = ValueDef::Param;
    out
}

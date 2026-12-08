//! Store promotion (scalar promotion of memory in loops).
//!
//! A memory location `ptr + offset` of type `T`, with `ptr` defined
//! outside the loop, that the loop reads and writes only through loads and
//! stores of exactly that location is kept in a loop variable: loaded once
//! in the preheader, stored once when the loop exits.
//!
//! ```text
//!   PH: br B(..)                        PH: v0 = load p; br B(.., v0)
//!   B(..): x = load p; ...              B(.., cur): ... (x is cur)
//!          store y, p; ...       =>            ...      (cur' = y)
//!          condbr c, B(..), X           condbr c, B(.., cur'), Y
//!                                       Y: store cur', p; br X
//! ```
//!
//! Conditions, each needed for the result to be the same:
//! * every instruction of the loop that may read or write the location
//!   (alias analysis, type-based included) is a non-volatile load or store
//!   of exactly that location — no call, `memcpy` or other pointer may
//!   reach it;
//! * all of them are in blocks that run in every iteration (that dominate
//!   the latch), so the value at each one is known in order;
//! * one of them is a store: the loop writes the location whenever it is
//!   entered, so loading it in the preheader cannot fault, and the store
//!   at the exit writes a location the loop wrote anyway (with the value
//!   it wrote last);
//! * the loop leaves only from its latch, so the exit block runs once,
//!   after the last iteration. Rotated loops (`rotate`) have this shape.

use crate::analysis::alias::Alias;
use crate::analysis::loops::{ensure_preheaders, find_loops, preheader, Loop};
use crate::passes::replace_uses;
use crate::FunctionPass;
use frc_ir::cfg::DomTree;
use frc_ir::{Block, Function, Inst, InstKind, Module, Terminator, Type, Value};
use std::collections::HashMap;

/// Locations promoted per loop at most (each one occupies a register).
const MAX_PER_LOOP: usize = 4;

#[derive(Debug, Default)]
pub struct Promote;

type Key = (Value, i32, Type);

impl FunctionPass for Promote {
    fn name(&self) -> &'static str {
        "promote"
    }

    fn run(&self, f: &mut Function, m: &Module) -> bool {
        if f.is_declaration() {
            return false;
        }
        ensure_preheaders(f);
        let mut changed = false;
        // One loop at a time: promotion adds blocks and parameters.
        for _ in 0..f.blocks.len() {
            let loops = find_loops(f);
            if loops.is_empty() {
                break;
            }
            let alias = Alias::compute(f, m);
            let dom = DomTree::compute(f);
            let mut done = false;
            for l in &loops {
                if let Some(plan) = plan(f, l, &alias, &dom) {
                    apply(f, l, plan);
                    done = true;
                    break;
                }
            }
            if !done {
                break;
            }
            changed = true;
        }
        changed
    }
}

struct Plan {
    ph: Block,
    latch: Block,
    /// Blocks that run in every iteration, in dominance order.
    spine: Vec<Block>,
    keys: Vec<Key>,
}

fn plan(f: &Function, l: &Loop, alias: &Alias, dom: &DomTree) -> Option<Plan> {
    let ph = preheader(f, l)?;
    let [latch] = l.latches.as_slice() else { return None };
    let latch = *latch;
    // Only the latch leaves the loop, through a conditional branch.
    for &b in &l.blocks {
        let t = f.terminator(b)?;
        let leaves = t.successors().any(|s| !l.contains(s));
        if leaves != (b == latch) {
            return None;
        }
    }
    let Some(Terminator::CondBr { then, els, .. }) = f.terminator(latch) else { return None };
    if l.contains(*then) == l.contains(*els) {
        return None;
    }
    let mut spine: Vec<Block> = l.blocks.iter().copied().filter(|&b| dom.dominates(b, latch)).collect();
    let rpo_pos: HashMap<Block, usize> = dom.rpo.iter().enumerate().map(|(k, &b)| (b, k)).collect();
    spine.sort_by_key(|b| rpo_pos.get(b).copied().unwrap_or(usize::MAX));
    let on_spine = |b: Block| spine.contains(&b);

    let defined_in_loop = |v: Value| match f.value_def(v) {
        frc_ir::ValueDef::Param(b, _) => l.contains(b),
        frc_ir::ValueDef::Inst(i) => l.blocks.iter().any(|&b| f.block(b).insts.contains(&i)),
    };
    // Candidate locations and whether they are stored.
    let mut keys: Vec<(Key, bool)> = Vec::new();
    let mut memory_insts: Vec<(Block, Inst)> = Vec::new();
    for &b in &l.blocks {
        for &i in &f.block(b).insts {
            let d = f.inst(i);
            let key = match &d.kind {
                InstKind::Load { ptr, offset, volatile: false } => Some(((*ptr, *offset, f.value_type(d.result.expect("load result"))), false)),
                InstKind::Store { value, ptr, offset, volatile: false } => Some(((*ptr, *offset, f.value_type(*value)), true)),
                _ => None,
            };
            if !matches!(alias.effect(f, i), crate::analysis::alias::Effect::None) {
                memory_insts.push((b, i));
            }
            if let Some((k, is_store)) = key {
                if on_spine(b) && !defined_in_loop(k.0) {
                    match keys.iter_mut().find(|(x, _)| *x == k) {
                        Some((_, s)) => *s |= is_store,
                        None => keys.push((k, is_store)),
                    }
                }
            }
        }
    }
    let key_of = |i: Inst| -> Option<Key> {
        match &f.inst(i).kind {
            InstKind::Load { ptr, offset, volatile: false } => Some((*ptr, *offset, f.value_type(f.inst(i).result?))),
            InstKind::Store { value, ptr, offset, volatile: false } => Some((*ptr, *offset, f.value_type(*value))),
            _ => None,
        }
    };
    let mut chosen = Vec::new();
    for (k, stored) in keys {
        if !stored || chosen.len() == MAX_PER_LOOP {
            continue;
        }
        // The location as the alias analysis sees it: typed only when every
        // access of it in the loop is (otherwise it may legitimately be
        // reached through another type).
        let accesses: Vec<Inst> = memory_insts.iter().filter(|(_, i)| key_of(*i) == Some(k)).map(|&(_, i)| i).collect();
        let Some(mut loc) = accesses.first().and_then(|&i| alias.access_loc(f, i)) else { continue };
        if !accesses.iter().all(|i| f.typed_accesses.contains(i)) {
            loc.ty = None;
        }
        let ok = memory_insts.iter().all(|&(b, i)| if key_of(i) == Some(k) { on_spine(b) } else { !alias.reads(f, i, &loc) && !alias.writes(f, i, &loc) });
        if ok {
            chosen.push(k);
        }
    }
    if chosen.is_empty() {
        return None;
    }
    Some(Plan { ph, latch, spine, keys: chosen })
}

fn apply(f: &mut Function, l: &Loop, p: Plan) {
    let h = l.header;
    // Initial values, loaded in the preheader.
    let mut init = Vec::with_capacity(p.keys.len());
    for &(ptr, offset, ty) in &p.keys {
        let (_, v) = f.append_inst(p.ph, InstKind::Load { ptr, offset, volatile: false }, Some(ty));
        init.push(v.expect("load result"));
    }
    if let Some(Terminator::Br { args, .. }) = f.block_mut(p.ph).term.as_mut() {
        args.extend(init.iter().copied());
    }
    let mut cur: Vec<Value> = p.keys.iter().map(|&(_, _, ty)| f.append_block_param(h, ty)).collect();
    // Replace the accesses along the spine.
    let mut replace: HashMap<Value, Value> = HashMap::new();
    for &b in &p.spine {
        let insts = f.block(b).insts.clone();
        let mut kept = Vec::with_capacity(insts.len());
        for i in insts {
            let d = f.inst(i).clone();
            let hit = |ptr: Value, offset: i32, ty: Type| p.keys.iter().position(|&k| k == (ptr, offset, ty));
            match &d.kind {
                InstKind::Load { ptr, offset, volatile: false } => {
                    let r = d.result.expect("load result");
                    if let Some(k) = hit(*ptr, *offset, f.value_type(r)) {
                        replace.insert(r, cur[k]);
                        continue;
                    }
                }
                InstKind::Store { value, ptr, offset, volatile: false } => {
                    if let Some(k) = hit(*ptr, *offset, f.value_type(*value)) {
                        cur[k] = *value;
                        continue;
                    }
                }
                _ => {}
            }
            kept.push(i);
        }
        f.block_mut(b).insts = kept;
    }
    // Back edge: the values at the end of the iteration. Exit: a new block
    // that stores them.
    let Some(Terminator::CondBr { cond, then, then_args, els, els_args }) = f.terminator(p.latch).cloned() else { unreachable!("checked") };
    let exit_is_then = !l.contains(then);
    let (x, x_args) = if exit_is_then { (then, then_args.clone()) } else { (els, els_args.clone()) };
    let y = f.create_detached_block();
    let mut y_params = Vec::with_capacity(x_args.len());
    for &a in &x_args {
        let ty = f.value_type(a);
        y_params.push(f.append_block_param(y, ty));
    }
    for (k, &(ptr, offset, _)) in p.keys.iter().enumerate() {
        f.append_inst(y, InstKind::Store { value: cur[k], ptr, offset, volatile: false }, None);
    }
    f.set_terminator(y, Terminator::Br { target: x, args: y_params });
    let back_args = |args: &Vec<Value>| -> Vec<Value> {
        let mut a = args.clone();
        a.extend(cur.iter().copied());
        a
    };
    let t = if exit_is_then {
        Terminator::CondBr { cond, then: y, then_args: x_args, els, els_args: back_args(&els_args) }
    } else {
        Terminator::CondBr { cond, then, then_args: back_args(&then_args), els: y, els_args: x_args }
    };
    f.set_terminator(p.latch, t);
    let pos = f.layout.iter().position(|&b| b == p.latch).expect("latch in layout");
    f.layout.insert(pos + 1, y);
    replace_uses(f, &replace);
}

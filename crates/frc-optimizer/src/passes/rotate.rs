//! Loop rotation: a loop that tests at the top becomes a guarded loop that
//! tests at the bottom.
//!
//! ```text
//!   PH: br H(a0)                      PH: <H with a0>; condbr c0, B(..), X(..)
//!   H(p): <insts>; condbr c, B, E      B(..): body ...
//!   B: body ...                 =>     L: ...; <H with a1>; condbr c1, B(..), X(..)
//!   L: ...; br H(a1)                   X(..): br E(..)
//! ```
//!
//! Every execution of the old header becomes an execution of exactly one
//! of its two copies (the guard on entry, the bottom test on the back
//! edge), so the header may contain any instruction without side effects
//! (loads included). The body runs at least once whenever the rotated loop
//! is entered: its loads can be hoisted by LICM ("the load is in the
//! header"), and stores in it can be promoted (`promote`).
//!
//! Values of the header used in the loop become parameters of the new
//! header `B`; values used after the loop become parameters of the new
//! exit block `X`, which both copies of the test branch to.
//!
//! Conditions: one latch that branches back unconditionally, the header's
//! conditional branch is the only way out of the loop, the in-loop
//! successor `B` has the header as its only predecessor, and the header is
//! small (it is duplicated).

use crate::analysis::loops::{ensure_preheaders, find_loops, preheader, Loop};
use crate::FunctionPass;
use frc_ir::{Block, Function, InstKind, Module, Terminator, Value};
use std::collections::HashMap;

/// Largest header that is duplicated.
const MAX_HEADER_INSTS: usize = 16;

#[derive(Debug, Default)]
pub struct Rotate {
    /// Rotate every loop that can be, not only those where rotation
    /// enables LICM or promotion: for a code generator that lays loops out
    /// in the order it is given (Cranelift), a loop tested at the top runs
    /// a not-taken `jcc` and a taken `jmp` per iteration, a rotated one a
    /// single taken `jcc`.
    pub all: bool,
}

impl FunctionPass for Rotate {
    fn name(&self) -> &'static str {
        "rotate"
    }

    fn run(&self, f: &mut Function, _m: &Module) -> bool {
        if f.is_declaration() {
            return false;
        }
        ensure_preheaders(f);
        let mut changed = false;
        // Rotating changes the CFG: find the loops again after each one.
        // A rotated loop's latch ends in a conditional branch, so it is not
        // rotated twice; the bound guards against anything unforeseen.
        for _ in 0..f.blocks.len() {
            let loops = find_loops(f);
            let Some((l, ph)) = loops.iter().find_map(|l| rotatable(f, l, self.all).map(|ph| (l.clone(), ph))) else { break };
            rotate(f, &l, ph);
            changed = true;
        }
        changed
    }
}

/// The loop's preheader, if the loop can be rotated.
fn rotatable(f: &Function, l: &Loop, all: bool) -> Option<Block> {
    let h = l.header;
    let ph = preheader(f, l)?;
    let [latch] = l.latches.as_slice() else { return None };
    if *latch == h || !matches!(f.terminator(*latch), Some(Terminator::Br { target, .. }) if *target == h) {
        return None;
    }
    let Some(Terminator::CondBr { then, els, .. }) = f.terminator(h) else { return None };
    let (b, _e) = match (l.contains(*then), l.contains(*els)) {
        (true, false) => (*then, *els),
        (false, true) => (*els, *then),
        _ => return None,
    };
    if b == h {
        return None;
    }
    let insts = &f.block(h).insts;
    if insts.len() > MAX_HEADER_INSTS {
        return None;
    }
    for &i in insts {
        match &f.inst(i).kind {
            InstKind::Load { volatile: false, .. } => {}
            InstKind::Load { .. } | InstKind::Store { .. } | InstKind::Call { .. } | InstKind::CallIndirect { .. } | InstKind::Memcpy { .. } | InstKind::Memset { .. } | InstKind::VaStart { .. } | InstKind::Result2(_) | InstKind::Asm(_) => return None,
            kind if kind.is_atomic() => return None,
            _ => {}
        }
    }
    // Rotation pays off only through what it enables: a load or store at a
    // loop-invariant address in the body, which LICM can then hoist (the
    // body runs whenever the loop is entered) or `promote` keep in a
    // register. Otherwise the test at the top is as good (franker-native
    // emits loops rotated anyway), and a rotated loop whose test and back
    // edge both carry values costs the native backend moves on both edges.
    let invariant = |v: Value| match f.value_def(v) {
        frc_ir::ValueDef::Param(blk, _) => !l.contains(blk),
        frc_ir::ValueDef::Inst(i) => !l.blocks.iter().any(|&blk| f.block(blk).insts.contains(&i)),
    };
    let enables = l.blocks.iter().filter(|&&blk| blk != h).any(|&blk| {
        f.block(blk).insts.iter().any(|&i| match f.inst(i).kind {
            InstKind::Load { ptr, volatile: false, .. } | InstKind::Store { ptr, volatile: false, .. } => invariant(ptr),
            _ => false,
        })
    });
    if !enables && !all {
        return None;
    }
    // Only the header leaves the loop; `B` is entered only from it.
    for &blk in &l.blocks {
        if blk == h {
            continue;
        }
        if f.terminator(blk)?.successors().any(|s| !l.contains(s)) {
            return None;
        }
        if f.terminator(blk)?.successors().any(|s| s == b) {
            return None;
        }
    }
    Some(ph)
}

/// Copy the header's instructions to the end of `at` with its parameters
/// bound to `args`; returns the map from header values to their copies.
fn clone_header(f: &mut Function, h: Block, at: Block, args: &[Value]) -> HashMap<Value, Value> {
    let mut map: HashMap<Value, Value> = f.block(h).params.iter().copied().zip(args.iter().copied()).collect();
    for i in f.block(h).insts.clone() {
        let d = f.inst(i).clone();
        let mut kind = d.kind.clone();
        for op in kind.operands_mut() {
            if let Some(&n) = map.get(op) {
                *op = n;
            }
        }
        let ty = d.result.map(|r| f.value_type(r));
        let (ni, r) = f.append_inst(at, kind, ty);
        if f.typed_accesses.contains(&i) {
            f.typed_accesses.insert(ni);
        }
        if let (Some(old), Some(new)) = (d.result, r) {
            map.insert(old, new);
        }
    }
    map
}

fn rotate(f: &mut Function, l: &Loop, ph: Block) {
    let h = l.header;
    let latch = l.latches[0];
    let Some(Terminator::CondBr { cond, then, then_args, els, els_args }) = f.terminator(h).cloned() else { unreachable!("checked") };
    let b_is_then = l.contains(then);
    let (b, b_args, e, e_args) = if b_is_then { (then, then_args, els, els_args) } else { (els, els_args, then, then_args) };

    // Values the header defines, and where they are used.
    let mut hvals: Vec<Value> = f.block(h).params.clone();
    hvals.extend(f.block(h).insts.iter().filter_map(|&i| f.inst(i).result));
    let is_hval: HashMap<Value, usize> = hvals.iter().enumerate().map(|(k, &v)| (v, k)).collect();
    let mut in_loop = vec![false; hvals.len()];
    let mut outside = vec![false; hvals.len()];
    for &blk in &f.layout {
        if blk == h {
            continue;
        }
        let target = if l.contains(blk) { &mut in_loop } else { &mut outside };
        for &i in &f.block(blk).insts {
            for op in f.inst(i).kind.operands() {
                if let Some(&k) = is_hval.get(&op) {
                    target[k] = true;
                }
            }
        }
        if let Some(t) = f.terminator(blk) {
            for op in t.operands() {
                if let Some(&k) = is_hval.get(&op) {
                    target[k] = true;
                }
            }
        }
    }
    let carried: Vec<Value> = hvals.iter().zip(&in_loop).filter(|(_, u)| **u).map(|(v, _)| *v).collect();
    let live_out: Vec<Value> = hvals.iter().zip(&outside).filter(|(_, u)| **u).map(|(v, _)| *v).collect();

    // New parameters of the body (the new header) and the exit block.
    let mut body_param: HashMap<Value, Value> = HashMap::new();
    for &v in &carried {
        let ty = f.value_type(v);
        body_param.insert(v, f.append_block_param(b, ty));
    }
    let x = f.create_detached_block();
    let mut x_args = Vec::with_capacity(e_args.len());
    for &a in &e_args {
        let ty = f.value_type(a);
        x_args.push(f.append_block_param(x, ty));
    }
    let mut exit_param: HashMap<Value, Value> = HashMap::new();
    for &v in &live_out {
        let ty = f.value_type(v);
        exit_param.insert(v, f.append_block_param(x, ty));
    }
    f.set_terminator(x, Terminator::Br { target: e, args: x_args });

    // The two copies of the test.
    for (at, args) in [(ph, ph_args(f, ph)), (latch, ph_args(f, latch))] {
        let map = clone_header(f, h, at, &args);
        let m = |v: Value| map.get(&v).copied().unwrap_or(v);
        let mut to_b: Vec<Value> = b_args.iter().map(|&v| m(v)).collect();
        to_b.extend(carried.iter().map(|&v| m(v)));
        let mut to_x: Vec<Value> = e_args.iter().map(|&v| m(v)).collect();
        to_x.extend(live_out.iter().map(|&v| m(v)));
        let c = m(cond);
        let t = if b_is_then {
            Terminator::CondBr { cond: c, then: b, then_args: to_b, els: x, els_args: to_x }
        } else {
            Terminator::CondBr { cond: c, then: x, then_args: to_x, els: b, els_args: to_b }
        };
        f.set_terminator(at, t);
    }

    // Uses of header values: in the loop, the body's parameters; after
    // it, the exit block's.
    let blocks: Vec<Block> = f.layout.clone();
    for blk in blocks {
        if blk == h || blk == ph {
            continue;
        }
        let map = if l.contains(blk) { &body_param } else { &exit_param };
        if map.is_empty() {
            continue;
        }
        for i in f.block(blk).insts.clone() {
            for op in f.inst_mut(i).kind.operands_mut() {
                if let Some(&n) = map.get(op) {
                    *op = n;
                }
            }
        }
        // (The latch's new terminator refers to copies, and to header
        // values only through the latch's arguments: those are this
        // iteration's values, the body's parameters.)
        if let Some(t) = f.block_mut(blk).term.as_mut() {
            for op in t.operands_mut() {
                if let Some(&n) = map.get(op) {
                    *op = n;
                }
            }
        }
    }
    // Layout: the header goes away, the exit block follows the latch.
    let pos = f.layout.iter().position(|&x| x == latch).expect("latch in layout");
    f.layout.insert(pos + 1, x);
    f.remove_from_layout(h);
}

/// Arguments `from` passes to the header (its unconditional branch);
/// the terminator is replaced by the caller.
fn ph_args(f: &Function, from: Block) -> Vec<Value> {
    match f.terminator(from) {
        Some(Terminator::Br { args, .. }) => args.clone(),
        _ => unreachable!("preheader and latch branch unconditionally to the header"),
    }
}

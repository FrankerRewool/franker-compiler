//! Induction-variable widening: an `i32` loop counter whose sign (or zero)
//! extension addresses memory becomes an `i64` counter.
//!
//! C indexes arrays with `int`; on x86-64 every `a[i]` then needs `i`
//! sign-extended (`movsxd`) in every iteration. When the loop test is
//! `i < n` (signed, or unsigned with zero extension) and `i` steps by +1,
//! `i + 1` cannot wrap on the back edge (the latch runs only after the test
//! held, so `i < n <= MAX`), hence `ext(i + 1) == ext(i) + 1` and
//! `ext(i)` is itself a counter: start `ext(i0)`, step +1, test
//! `ext(i) < ext(n)` (extension keeps the order). The extensions in the
//! loop become the new counter; any other use of `i` reads `trunc` of it;
//! the old counter, then used only by its own increment, is removed.

use crate::analysis::loops::{ensure_preheaders, find_loops, preheader, Loop};
use crate::passes::strength::{edge_args, stay_condition, step_of};
use crate::passes::replace_uses;
use crate::FunctionPass;
use frc_ir::{CastOp, Function, InstKind, IntBinOp, IntCC, Module, Terminator, Type, Value, ValueDef};
use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct WidenIv;

impl FunctionPass for WidenIv {
    fn name(&self) -> &'static str {
        "iv-widen"
    }

    fn run(&self, f: &mut Function, _m: &Module) -> bool {
        if f.is_declaration() {
            return false;
        }
        ensure_preheaders(f);
        let mut changed = false;
        for l in find_loops(f) {
            while widen_one(f, &l) {
                changed = true;
            }
        }
        changed
    }
}

/// Widen one counter of `l`; returns whether something changed.
fn widen_one(f: &mut Function, l: &Loop) -> bool {
    let h = l.header;
    let Some(ph) = preheader(f, l) else { return false };
    let [latch] = l.latches.as_slice() else { return false };
    let latch = *latch;
    let in_loop = |f: &Function, v: Value| match f.value_def(v) {
        ValueDef::Param(b, _) => l.contains(b),
        ValueDef::Inst(i) => l.blocks.iter().any(|&b| f.block(b).insts.contains(&i)),
    };
    let params = f.block(h).params.clone();
    for (k, &iv) in params.iter().enumerate() {
        if f.value_type(iv) != Type::I32 {
            continue;
        }
        let Some(back) = edge_args(f, latch, h) else { return false };
        let next = back[k];
        if step_of(f, iv, next) != Some(1) {
            continue;
        }
        let Some((cc, bound, _)) = stay_condition(f, l, iv) else { continue };
        let ext = match cc {
            IntCC::Slt => CastOp::Sext,
            IntCC::Ult => CastOp::Zext,
            _ => continue,
        };
        if in_loop(f, bound) {
            continue;
        }
        // The extensions of `iv` in the loop.
        let exts: Vec<Value> = l
            .blocks
            .iter()
            .flat_map(|&b| f.block(b).insts.iter().copied())
            .filter_map(|i| match f.inst(i).kind {
                InstKind::Cast { op, arg } if op == ext && arg == iv && f.inst(i).result.is_some_and(|r| f.value_type(r) == Type::I64) => f.inst(i).result,
                _ => None,
            })
            .collect();
        if exts.is_empty() {
            continue;
        }
        let ValueDef::Inst(next_inst) = f.value_def(next) else { continue };

        // New counter.
        let Some(Terminator::Br { args: ph_args, .. }) = f.terminator(ph).cloned() else { return false };
        let w0 = f.ins(ph).cast(ext, ph_args[k], Type::I64);
        let nb = f.ins(ph).cast(ext, bound, Type::I64);
        let w = f.append_block_param(h, Type::I64);
        if let Some(Terminator::Br { args, .. }) = f.block_mut(ph).term.as_mut() {
            args.push(w0);
        }
        let one = f.ins(ph).iconst(Type::I64, 1);
        let wn = f.ins(latch).int_binary(IntBinOp::Add, w, one);
        if let Some(args) = crate::passes::strength::edge_args_mut(f, latch, h) {
            args.push(wn);
        }
        // The test: `ext(bound)` against the new counter.
        let ci = match f.terminator(h) {
            Some(Terminator::CondBr { cond, .. }) => match f.value_def(*cond) {
                ValueDef::Inst(ci) => ci,
                ValueDef::Param(..) => unreachable!("stay_condition found an icmp"),
            },
            _ => unreachable!("stay_condition found a conditional branch"),
        };
        if let InstKind::Icmp { lhs, rhs, .. } = &mut f.inst_mut(ci).kind {
            if *lhs == iv {
                *lhs = w;
                *rhs = nb;
            } else {
                *lhs = nb;
                *rhs = w;
            }
        }
        // Other uses of `iv` read the truncated new counter.
        let (ti, t) = f.insert_inst(h, 0, InstKind::Cast { op: CastOp::Trunc, arg: w }, Some(Type::I32));
        let t = t.expect("trunc result");
        let mut truncated = 0usize;
        let blocks = f.layout.clone();
        for b in blocks {
            for i in f.block(b).insts.clone() {
                if i == next_inst || i == ti {
                    continue;
                }
                // The extensions that become the new counter do not count.
                let is_ext = f.inst(i).result.is_some_and(|r| exts.contains(&r));
                for op in f.inst_mut(i).kind.operands_mut() {
                    if *op == iv {
                        *op = t;
                        truncated += usize::from(!is_ext);
                    }
                }
            }
            if let Some(term) = f.block_mut(b).term.as_mut() {
                for op in term.operands_mut() {
                    if *op == iv {
                        *op = t;
                        truncated += 1;
                    }
                }
            }
        }
        if truncated == 0 {
            f.block_mut(h).insts.retain(|&i| i != ti);
        }
        let map: HashMap<Value, Value> = exts.iter().map(|&e| (e, w)).collect();
        replace_uses(f, &map);
        // The extensions are the new counter now.
        for &b in &l.blocks {
            let keep: Vec<_> = f.block(b).insts.iter().copied().filter(|&i| !f.inst(i).result.is_some_and(|r| exts.contains(&r))).collect();
            f.block_mut(b).insts = keep;
        }
        // The old counter: used only by its increment, which only goes back
        // to it. Remove both (and the parameter) when that is so.
        remove_dead_counter(f, l, ph, latch, k, iv, next, next_inst);
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn remove_dead_counter(f: &mut Function, l: &Loop, ph: frc_ir::Block, latch: frc_ir::Block, k: usize, iv: Value, next: Value, next_inst: frc_ir::Inst) {
    let h = l.header;
    let mut uses_iv = 0;
    let mut uses_next = 0;
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            for op in f.inst(i).kind.operands() {
                uses_iv += usize::from(op == iv);
                uses_next += usize::from(op == next);
            }
        }
        if let Some(t) = f.terminator(b) {
            for op in t.operands() {
                uses_iv += usize::from(op == iv);
                uses_next += usize::from(op == next);
            }
        }
    }
    // `iv` is used by `next` once; `next` once, by the back edge.
    if uses_iv != 1 || uses_next != 1 {
        return;
    }
    f.block_mut(h).params.remove(k);
    // Renumber the parameter definitions after it.
    for (i, p) in f.block(h).params.clone().into_iter().enumerate() {
        f.values[p.index()].def = ValueDef::Param(h, i as u32);
    }
    if let Some(Terminator::Br { args, .. }) = f.block_mut(ph).term.as_mut() {
        args.remove(k);
    }
    if let Some(args) = crate::passes::strength::edge_args_mut(f, latch, h) {
        args.remove(k);
    }
    for &b in &l.blocks {
        f.block_mut(b).insts.retain(|&i| i != next_inst);
    }
}

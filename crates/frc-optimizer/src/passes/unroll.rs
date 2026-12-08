//! Full unrolling of counted loops.
//!
//! A loop is unrolled completely when its number of iterations is a
//! constant: the header ends in `condbr (icmp cc i, C)` that leaves the
//! loop on one edge, `i` is a basic induction variable (one preheader,
//! one latch, `i + step` on the back edge) that starts at a constant, and
//! no other block of the loop leaves it (`ret` included). The trip count
//! is found by evaluating the test in the exact (wrapping) arithmetic of
//! `i`'s type, so it is right also for unusual bounds and steps; a loop
//! whose test does not end within the limit is left alone.
//!
//! The unrolled code is `trips + 1` copies of the header and `trips`
//! copies of the other blocks, chained: copy `j`'s back edge goes to copy
//! `j + 1`'s header, the last header branches to the exit. Every
//! intermediate test is replaced by a branch to the body, the last one by
//! a branch to the exit, so the only way out is the last header: values
//! of the header used after the loop are taken from that copy.

use crate::analysis::alias::const_value;
use crate::analysis::loops::{ensure_preheaders, find_loops, preheader, Loop};
use crate::passes::strength::{edge_args, step_of};
use crate::passes::{replace_uses, wrap, zext_bits};
use crate::{FunctionPass, GrowthLimits, OptLevel};
use frc_ir::cfg::{predecessors, reverse_postorder};
use frc_ir::{Block, Function, InstKind, IntCC, Module, Terminator, Type, Value, ValueDef};
use std::collections::HashMap;

/// How far unrolling may go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnrollLimits {
    /// Most iterations of a loop that is unrolled.
    pub max_trips: u64,
    /// Most instructions of the unrolled code.
    pub max_insts: usize,
}

impl UnrollLimits {
    pub fn for_level(level: OptLevel) -> Self {
        let g = GrowthLimits::for_level(level);
        Self { max_trips: g.unroll_trips, max_insts: g.unroll_insts }
    }
}

#[derive(Debug)]
pub struct Unroll {
    limits: UnrollLimits,
}

impl Unroll {
    pub fn new(limits: UnrollLimits) -> Self {
        Self { limits }
    }
}

/// Loops unrolled per function and run at most (nests multiply).
const MAX_UNROLLS: usize = 16;

impl FunctionPass for Unroll {
    fn name(&self) -> &'static str {
        "unroll"
    }

    fn run(&self, f: &mut Function, _m: &Module) -> bool {
        if f.is_declaration() || self.limits.max_trips == 0 {
            return false;
        }
        let mut changed = false;
        for _ in 0..MAX_UNROLLS {
            ensure_preheaders(f);
            let loops = find_loops(f);
            // Innermost first: unrolling an inner loop makes its parent
            // straight-line and perhaps unrollable on the next round.
            if !loops.iter().any(|l| try_unroll(f, l, self.limits)) {
                break;
            }
            changed = true;
        }
        changed
    }
}

/// Evaluate `a cc b` on values of type `ty`.
pub(crate) fn eval_icmp(cc: IntCC, a: i64, b: i64, ty: Type) -> bool {
    let (sa, sb) = (wrap(i128::from(a), ty), wrap(i128::from(b), ty));
    let (ua, ub) = (zext_bits(a, ty), zext_bits(b, ty));
    match cc {
        IntCC::Eq => ua == ub,
        IntCC::Ne => ua != ub,
        IntCC::Slt => sa < sb,
        IntCC::Sle => sa <= sb,
        IntCC::Sgt => sa > sb,
        IntCC::Sge => sa >= sb,
        IntCC::Ult => ua < ub,
        IntCC::Ule => ua <= ub,
        IntCC::Ugt => ua > ub,
        IntCC::Uge => ua >= ub,
    }
}

fn try_unroll(f: &mut Function, l: &Loop, limits: UnrollLimits) -> bool {
    let Some(ph) = preheader(f, l) else { return false };
    let [latch] = l.latches[..] else { return false };
    let h = l.header;
    let preds = predecessors(f);
    if preds[h.index()].iter().any(|&p| p != ph && p != latch) || ph == latch {
        return false;
    }
    let Some(Terminator::CondBr { cond, then, then_args, els, els_args }) = f.terminator(h).cloned() else { return false };
    let (stay, stay_args, exit, exit_args, stay_on_true) = match (l.contains(then), l.contains(els)) {
        (true, false) => (then, then_args, els, els_args, true),
        (false, true) => (els, els_args, then, then_args, false),
        _ => return false,
    };
    // No other way out of the loop.
    for &b in &l.blocks {
        if b == h {
            continue;
        }
        match f.terminator(b) {
            None | Some(Terminator::Ret(_) | Terminator::Ret2(..)) => return false,
            Some(t) => {
                if t.successors().any(|s| !l.contains(s)) {
                    return false;
                }
            }
        }
    }
    let ValueDef::Inst(ci) = f.value_def(cond) else { return false };
    let InstKind::Icmp { cc, lhs, rhs } = f.inst(ci).kind else { return false };
    let params = f.block(h).params.clone();
    let (Some(init_args), Some(next_args)) = (edge_args(f, ph, h), edge_args(f, latch, h)) else { return false };
    let (k, iv_is_lhs) = match (params.iter().position(|&p| p == lhs), params.iter().position(|&p| p == rhs)) {
        (Some(k), None) => (k, true),
        (None, Some(k)) => (k, false),
        _ => return false,
    };
    let iv = params[k];
    let ty = f.value_type(iv);
    let (Some(step), Some(bound), Some(init)) = (step_of(f, iv, next_args[k]), const_value(f, if iv_is_lhs { rhs } else { lhs }), const_value(f, init_args[k])) else { return false };
    // Trip count by evaluation.
    let stays = |v: i64| {
        let r = if iv_is_lhs { eval_icmp(cc, v, bound, ty) } else { eval_icmp(cc, bound, v, ty) };
        r == stay_on_true
    };
    let mut trips: u64 = 0;
    let mut v = init;
    while stays(v) {
        trips += 1;
        if trips > limits.max_trips {
            return false;
        }
        v = wrap(i128::from(v) + i128::from(step), ty);
    }
    let body: usize = l.blocks.iter().map(|&b| f.block(b).insts.len() + 1).sum();
    let header = f.block(h).insts.len() + 1;
    if (body as u64).saturating_mul(trips).saturating_add(header as u64) > limits.max_insts as u64 {
        return false;
    }
    let order: Vec<Block> = reverse_postorder(f).into_iter().filter(|b| l.contains(*b)).collect();
    // Copies: blocks and value maps.
    let copies = trips as usize + 1;
    let mut bmaps: Vec<HashMap<Block, Block>> = Vec::with_capacity(copies);
    let mut vmaps: Vec<HashMap<Value, Value>> = Vec::with_capacity(copies);
    let mut new_layout: Vec<Block> = Vec::new();
    for j in 0..copies {
        let mut bmap = HashMap::new();
        let mut vmap = HashMap::new();
        for &b in &order {
            if j == copies - 1 && b != h {
                continue;
            }
            let nb = f.create_detached_block();
            for p in f.block(b).params.clone() {
                let np = f.append_block_param(nb, f.value_type(p));
                vmap.insert(p, np);
            }
            bmap.insert(b, nb);
            new_layout.push(nb);
        }
        bmaps.push(bmap);
        vmaps.push(vmap);
    }
    for j in 0..copies {
        for &b in &order {
            let Some(&nb) = bmaps[j].get(&b) else { continue };
            for i in f.block(b).insts.clone() {
                let d = f.inst(i).clone();
                let mut kind = d.kind;
                for op in kind.operands_mut() {
                    if let Some(&n) = vmaps[j].get(op) {
                        *op = n;
                    }
                }
                let (_, r) = f.append_inst(nb, kind, d.result.map(|r| f.value_type(r)));
                if let (Some(old), Some(new)) = (d.result, r) {
                    vmaps[j].insert(old, new);
                }
            }
        }
        for &b in &order {
            let Some(&nb) = bmaps[j].get(&b) else { continue };
            let map = |v: &Value| vmaps[j].get(v).copied().unwrap_or(*v);
            let t = if b == h {
                if j + 1 < copies {
                    // In a one-block loop the header is its own latch: its
                    // in-loop edge is the back edge, to the next copy.
                    let to = if stay == h { bmaps[j + 1][&h] } else { bmaps[j][&stay] };
                    Terminator::Br { target: to, args: stay_args.iter().map(map).collect() }
                } else {
                    Terminator::Br { target: exit, args: exit_args.iter().map(map).collect() }
                }
            } else {
                let target = |s: Block| if s == h { bmaps[j + 1][&h] } else { bmaps[j][&s] };
                match f.terminator(b).expect("loop blocks have terminators").clone() {
                    Terminator::Br { target: t, args } => Terminator::Br { target: target(t), args: args.iter().map(map).collect() },
                    Terminator::CondBr { cond, then, then_args, els, els_args } => Terminator::CondBr {
                        cond: map(&cond),
                        then: target(then),
                        then_args: then_args.iter().map(map).collect(),
                        els: target(els),
                        els_args: els_args.iter().map(map).collect(),
                    },
                    Terminator::Switch { value, default, cases } => Terminator::Switch { value: map(&value), default: target(default), cases: cases.into_iter().map(|(c, s)| (c, target(s))).collect() },
                    Terminator::Unreachable => Terminator::Unreachable,
                    Terminator::Trap => Terminator::Trap,
                    Terminator::Ret(_) | Terminator::Ret2(..) => unreachable!("loops with returns are not unrolled"),
                }
            };
            f.set_terminator(nb, t);
        }
    }
    // Enter the first copy; values of the header used after the loop come
    // from the last one.
    if let Some(t) = f.block_mut(ph).term.as_mut() {
        t.retarget(h, bmaps[0][&h]);
    }
    let last = &vmaps[copies - 1];
    let mut outside: HashMap<Value, Value> = HashMap::new();
    for &p in &params {
        outside.insert(p, last[&p]);
    }
    for &i in &f.block(h).insts {
        if let Some(r) = f.inst(i).result {
            outside.insert(r, last[&r]);
        }
    }
    // Where the header was, counted without the loop's blocks.
    let pos = f.layout.iter().take_while(|&&b| b != h).filter(|b| !l.contains(**b)).count();
    for &b in &l.blocks {
        f.block_mut(b).insts.clear();
        f.block_mut(b).term = None;
    }
    f.layout.retain(|b| !l.contains(*b));
    f.layout.splice(pos..pos, new_layout);
    replace_uses(f, &outside);
    true
}

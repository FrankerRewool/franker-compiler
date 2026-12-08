//! Partial unrolling of counted loops whose trip count is not known.
//!
//! ```text
//!   PH: br H(a0)                          PH: br UC
//!   H(p): c = icmp slt|ult i, n           UC: uend = i0 + ((n - i0) & -(U*s))
//!         condbr c, B, E                      condbr i0 < n, UH(a0), H(a0)
//!   B:  body; br H(next)          =>      UH(p): condbr i < uend, UB, H(p)
//!                                         UB: body; body; ... (U copies)
//!                                             br UH(next of the last copy)
//!                                         H, B: the original loop runs the
//!                                             remaining iterations
//! ```
//!
//! `i` is a header parameter stepping by a constant `s > 0`; `U * s` is a
//! power of two, so the mask rounds the distance to `n` down to whole
//! groups of `U` iterations, each of which the original loop would have
//! run (`i0 < n` makes `n - i0` the true distance even when it wraps).
//! Copy `k + 1` of the body starts from the values copy `k` passes to the
//! back edge, so loop-carried values (sums, pointers) thread through the
//! copies in the original order: the result is the same sequence of
//! operations, with one test per `U` iterations instead of one per
//! iteration.
//!
//! Heuristic (code size): only innermost loops of one body block of at most
//! [`MAX_BODY`] instructions without calls, unrolled [`FACTOR`] times. Not
//! used when optimizing for size.

use crate::analysis::alias::const_value;
use crate::analysis::loops::{ensure_preheaders, find_loops, has_cycle, preheader, Loop};
use crate::FunctionPass;
use frc_ir::{Block, Function, InstKind, IntBinOp, IntCC, Module, Terminator, Type, Value, ValueDef};
use std::collections::{HashMap, HashSet};

/// Largest body that is unrolled.
pub(crate) const MAX_BODY: usize = 16;
/// Copies of the body per iteration. (Four copies of small bodies made
/// the measured programs no faster than two and their code 8 % bigger.)
pub(crate) const FACTOR: i64 = 2;

#[derive(Debug, Default)]
pub struct UnrollPartial;

impl FunctionPass for UnrollPartial {
    fn name(&self) -> &'static str {
        "unroll-partial"
    }

    fn run(&self, f: &mut Function, _m: &Module) -> bool {
        if f.is_declaration() || !has_cycle(f) {
            return false;
        }
        ensure_preheaders(f);
        let loops = find_loops(f);
        // Loops the vectorizer (which runs next) will take are left to it:
        // it unrolls its vector loop itself, and the scalar loop it keeps
        // runs fewer than a vector's iterations.
        let vectorizing = !crate::disabled("vectorize");
        let alias = crate::analysis::alias::Alias::compute(f, _m);
        let mut changed = false;
        let mut touched: HashSet<Block> = HashSet::new();
        for l in &loops {
            if l.blocks.iter().any(|b| touched.contains(b)) {
                continue;
            }
            if vectorizing && crate::passes::vectorize::vectorizable(f, l, &alias) {
                continue;
            }
            if let Some(p) = analyze(f, l) {
                touched.extend(l.blocks.iter().copied());
                touched.insert(p.ph);
                transform(f, l, &p);
                changed = true;
            }
        }
        changed
    }
}

struct Plan {
    ph: Block,
    body: Block,
    /// Index of the counter among the header parameters.
    k: usize,
    n: Value,
    cc: IntCC,
    step: i64,
    factor: i64,
}

fn analyze(f: &Function, l: &Loop) -> Option<Plan> {
    let h = l.header;
    let [x, y] = l.blocks.as_slice() else { return None };
    let b = if *x == h { *y } else { *x };
    if l.latches.as_slice() != [b] {
        return None;
    }
    let ph = preheader(f, l)?;
    let [ci] = f.block(h).insts.as_slice() else { return None };
    let InstKind::Icmp { cc, lhs: iv, rhs: n } = f.inst(*ci).kind else { return None };
    if !matches!(cc, IntCC::Slt | IntCC::Ult) {
        return None;
    }
    let k = f.block(h).params.iter().position(|&p| p == iv)?;
    let ity = f.value_type(iv);
    if !matches!(ity, Type::I32 | Type::I64) {
        return None;
    }
    let in_loop = |v: Value| match f.value_def(v) {
        ValueDef::Param(blk, _) => l.contains(blk),
        ValueDef::Inst(i) => f.block(h).insts.contains(&i) || f.block(b).insts.contains(&i),
    };
    if in_loop(n) {
        return None;
    }
    let Some(Terminator::CondBr { cond, then, then_args, .. }) = f.terminator(h) else { return None };
    if Some(*cond) != f.inst(*ci).result || *then != b || !then_args.is_empty() || !f.block(b).params.is_empty() {
        return None;
    }
    let Some(Terminator::Br { args: back, .. }) = f.terminator(b) else { return None };
    // The counter steps by a positive constant.
    let ValueDef::Inst(ni) = f.value_def(back[k]) else { return None };
    let InstKind::IntBinary { op: IntBinOp::Add, lhs, rhs } = f.inst(ni).kind else { return None };
    let step = match (lhs == iv, rhs == iv) {
        (true, _) => const_value(f, rhs)?,
        (_, true) => const_value(f, lhs)?,
        _ => return None,
    };
    if step <= 0 {
        return None;
    }
    let insts = &f.block(b).insts;
    if insts.len() > MAX_BODY {
        return None;
    }
    if insts.iter().any(|&i| matches!(f.inst(i).kind, InstKind::Call { .. } | InstKind::CallIndirect { .. } | InstKind::Memcpy { .. } | InstKind::Memset { .. } | InstKind::VaStart { .. } | InstKind::Asm(_))) {
        return None;
    }
    // Values of the body are used only in the body (and by its back edge).
    let body_vals: HashSet<Value> = insts.iter().filter_map(|&i| f.inst(i).result).collect();
    for &blk in &f.layout {
        if blk == b {
            continue;
        }
        let used = f.block(blk).insts.iter().any(|&i| f.inst(i).kind.operands().any(|v| body_vals.contains(&v)));
        if used || f.terminator(blk).is_some_and(|t| t.operands().any(|v| body_vals.contains(&v))) {
            return None;
        }
    }
    let factor = FACTOR;
    let group = step.checked_mul(factor)?;
    if group.count_ones() != 1 || group > 1 << 20 {
        return None;
    }
    Some(Plan { ph, body: b, k, n, cc, step, factor })
}

fn transform(f: &mut Function, l: &Loop, p: &Plan) {
    let h = l.header;
    let b = p.body;
    let ity = f.value_type(f.block(h).params[p.k]);
    let Some(Terminator::Br { args: a0, .. }) = f.terminator(p.ph).cloned() else { unreachable!("preheader") };
    let i0 = a0[p.k];
    let uc = f.create_detached_block();
    let uh = f.create_detached_block();
    let ub = f.create_detached_block();

    let cnt = f.ins(uc).int_binary(IntBinOp::Sub, p.n, i0);
    let mask = f.ins(uc).iconst(ity, -(p.step * p.factor));
    let ucnt = f.ins(uc).int_binary(IntBinOp::And, cnt, mask);
    let uend = f.ins(uc).int_binary(IntBinOp::Add, i0, ucnt);
    let ok = f.ins(uc).icmp(p.cc, i0, p.n);
    f.set_terminator(uc, Terminator::CondBr { cond: ok, then: uh, then_args: a0.clone(), els: h, els_args: a0.clone() });

    let hparams = f.block(h).params.clone();
    let uparams: Vec<Value> = hparams.iter().map(|&v| {
        let ty = f.value_type(v);
        f.append_block_param(uh, ty)
    }).collect();
    let c = f.ins(uh).icmp(p.cc, uparams[p.k], uend);
    f.set_terminator(uh, Terminator::CondBr { cond: c, then: ub, then_args: vec![], els: h, els_args: uparams.clone() });

    // The copies of the body.
    let Some(Terminator::Br { args: back, .. }) = f.terminator(b).cloned() else { unreachable!("body") };
    let body = f.block(b).insts.clone();
    let mut cur = uparams;
    for _ in 0..p.factor {
        let mut map: HashMap<Value, Value> = hparams.iter().copied().zip(cur.iter().copied()).collect();
        for &i in &body {
            let d = f.inst(i).clone();
            let mut kind = d.kind.clone();
            for op in kind.operands_mut() {
                if let Some(&nv) = map.get(op) {
                    *op = nv;
                }
            }
            let ty = d.result.map(|r| f.value_type(r));
            let (ni, r) = f.append_inst(ub, kind, ty);
            if f.typed_accesses.contains(&i) {
                f.typed_accesses.insert(ni);
            }
            if let (Some(old), Some(new)) = (d.result, r) {
                map.insert(old, new);
            }
        }
        cur = back.iter().map(|v| map.get(v).copied().unwrap_or(*v)).collect();
    }
    f.set_terminator(ub, Terminator::Br { target: uh, args: cur });

    if let Some(Terminator::Br { target, args }) = f.block_mut(p.ph).term.as_mut() {
        *target = uc;
        args.clear();
    }
    let pos = f.layout.iter().position(|&x| x == h).expect("header in layout");
    f.layout.splice(pos..pos, [uc, uh, ub]);
}

//! If-conversion of a loop body, for the vectorizer.
//!
//! The body of an innermost loop whose only exit is its header — blocks
//! `B .. L` between the header's in-loop successor `B` and the latch `L`,
//! without cycles — becomes one block: the blocks' instructions in
//! topological order, every block guarded by an i1 *predicate* (the `and`
//! of its predecessor's predicate and the branch condition, `or`ed over
//! its incoming edges), and every block parameter replaced by a `select`
//! chain over the incoming edges' predicates. Blocks on every path from `B`
//! to `L` (`B`, `L`, the join of a full diamond) need no predicate.
//!
//! The instructions of a conditional block then run in every iteration, so
//! they must be safe to run when their block would not: no stores, calls,
//! `memcpy`/`memset`, volatile accesses or divisions; a load only of an
//! address (base, index, offset, type) that the iteration also accesses
//! unconditionally. Their results are used only under their predicate (by
//! the selects), so a value computed for an iteration that would not run
//! the block is never observed.
//!
//! This is a scalar transformation; the vectorizer applies it only to loops
//! it then vectorizes (it tries it on a copy of the function first).

use crate::analysis::loops::Loop;
use crate::passes::replace_uses;
use frc_ir::{Block, Function, InstKind, Terminator, Type, Value};
use std::collections::{HashMap, HashSet};

/// Body blocks at most.
const MAX_BLOCKS: usize = 8;

/// The address of an access as a key: base, index value, offset, type.
type Key = (Value, Option<Value>, i32, Type);

fn key(f: &Function, ptr: Value, offset: i32, ty: Type) -> Key {
    match f.value_def(ptr) {
        frc_ir::ValueDef::Inst(i) => match f.inst(i).kind {
            InstKind::PtrAdd { ptr: base, offset: idx } => (base, Some(idx), offset, ty),
            _ => (ptr, None, offset, ty),
        },
        frc_ir::ValueDef::Param(..) => (ptr, None, offset, ty),
    }
}

/// Successors of a body block (with the arguments passed on each edge).
fn edges(t: &Terminator) -> Vec<(Block, Vec<Value>)> {
    match t {
        Terminator::Br { target, args } => vec![(*target, args.clone())],
        Terminator::CondBr { then, then_args, els, els_args, .. } => vec![(*then, then_args.clone()), (*els, els_args.clone())],
        _ => Vec::new(),
    }
}

/// If-convert `l`'s body into one block; returns the loop of the header and
/// that block, or `None` (and `f` unchanged) when the body does not
/// qualify.
pub(crate) fn if_convert(f: &mut Function, l: &Loop) -> Option<Loop> {
    let h = l.header;
    let Some(Terminator::CondBr { then: b0, then_args, els: exit, .. }) = f.terminator(h).cloned() else { return None };
    if !then_args.is_empty() || l.contains(exit) || !l.contains(b0) || b0 == h {
        return None;
    }
    let body: Vec<Block> = l.blocks.iter().copied().filter(|&b| b != h).collect();
    let [latch] = l.latches.as_slice() else { return None };
    let latch = *latch;
    if body.len() < 2 || body.len() > MAX_BLOCKS || !f.block(b0).params.is_empty() {
        return None;
    }
    let in_body: HashSet<Block> = body.iter().copied().collect();
    // Edges stay in the body, except the latch's branch to the header.
    let mut preds: HashMap<Block, Vec<Block>> = HashMap::new();
    for &x in &body {
        let t = f.terminator(x)?;
        match t {
            Terminator::Br { target, .. } if x == latch && *target == h => continue,
            Terminator::Br { .. } | Terminator::CondBr { .. } => {}
            _ => return None,
        }
        if x == latch {
            return None;
        }
        for (s, _) in edges(t) {
            if !in_body.contains(&s) || s == b0 {
                return None;
            }
            preds.entry(s).or_default().push(x);
        }
    }
    // Topological order from `b0` (Kahn).
    let mut indeg: HashMap<Block, usize> = body.iter().map(|&x| (x, preds.get(&x).map_or(0, |p| p.len()))).collect();
    let mut order = Vec::new();
    let mut ready = vec![b0];
    while let Some(x) = ready.pop() {
        order.push(x);
        if x == latch {
            continue;
        }
        let mut succ: Vec<Block> = edges(f.terminator(x)?).into_iter().map(|(s, _)| s).collect();
        succ.dedup();
        for s in succ {
            let d = indeg.get_mut(&s)?;
            *d -= preds[&s].iter().filter(|&&p| p == x).count();
            if *d == 0 {
                ready.push(s);
            }
        }
    }
    if order.len() != body.len() || *order.last()? != latch {
        return None;
    }
    // Blocks on every path from b0 to the latch.
    let reaches_latch_without = |skip: Block| {
        let mut seen = HashSet::new();
        let mut work = vec![b0];
        while let Some(x) = work.pop() {
            if x == skip || !seen.insert(x) {
                continue;
            }
            if x == latch {
                return true;
            }
            if let Some(t) = f.terminator(x) {
                work.extend(edges(t).into_iter().map(|(s, _)| s));
            }
        }
        false
    };
    let always: HashSet<Block> = body.iter().copied().filter(|&x| x == b0 || x == latch || !reaches_latch_without(x)).collect();
    // What the iteration accesses unconditionally.
    let mut safe: HashSet<Key> = HashSet::new();
    for &x in &always {
        for &i in &f.block(x).insts {
            match f.inst(i).kind {
                InstKind::Load { ptr, offset, volatile: false } => {
                    safe.insert(key(f, ptr, offset, f.value_type(f.inst(i).result?)));
                }
                InstKind::Store { value, ptr, offset, volatile: false } => {
                    safe.insert(key(f, ptr, offset, f.value_type(value)));
                }
                _ => {}
            }
        }
    }
    for &x in &body {
        if always.contains(&x) {
            continue;
        }
        for &i in &f.block(x).insts {
            match f.inst(i).kind {
                InstKind::Load { ptr, offset, volatile: false } => {
                    if !safe.contains(&key(f, ptr, offset, f.value_type(f.inst(i).result?))) {
                        return None;
                    }
                }
                InstKind::Store { .. } | InstKind::Load { .. } | InstKind::Call { .. } | InstKind::CallIndirect { .. } | InstKind::Memcpy { .. } | InstKind::Memset { .. } | InstKind::VaStart { .. } | InstKind::Asm(_) => return None,
                ref kind if kind.is_atomic() => return None,
                InstKind::IntBinary { op, .. } if op.can_trap() => return None,
                _ => {}
            }
        }
    }

    // Transform.
    let nb = f.create_detached_block();
    // Predicate of each block (`None`: always).
    let mut pred: HashMap<Block, Option<Value>> = HashMap::new();
    let mut replace: HashMap<Value, Value> = HashMap::new();
    let and = |f: &mut Function, a: Option<Value>, c: Value| match a {
        None => c,
        Some(a) => f.ins(nb).int_binary(frc_ir::IntBinOp::And, a, c),
    };
    for &x in &order {
        if x != b0 {
            // Incoming edges: (predicate of the edge, arguments).
            let mut incoming: Vec<(Option<Value>, Vec<Value>)> = Vec::new();
            // (Predecessors in layout order, once each: deterministic.)
            let mut ps = preds[&x].clone();
            ps.dedup();
            for p in ps {
                let pp = pred[&p];
                match f.terminator(p).cloned()? {
                    Terminator::Br { args, .. } => incoming.push((pp, args)),
                    // (Both edges may lead to `x`, with different arguments.)
                    Terminator::CondBr { cond, then, then_args, els, els_args } => {
                        if then == x {
                            let m = and(f, pp, cond);
                            incoming.push((Some(m), then_args));
                        }
                        if els == x {
                            let not = f.ins(nb).bnot(cond);
                            let m = and(f, pp, not);
                            incoming.push((Some(m), els_args));
                        }
                    }
                    _ => return None,
                }
            }
            let p = if always.contains(&x) {
                None
            } else {
                let mut acc: Option<Value> = None;
                for (m, _) in &incoming {
                    let m = (*m)?; // an always-true edge into a conditional block cannot happen
                    acc = Some(match acc {
                        None => m,
                        Some(a) => f.ins(nb).int_binary(frc_ir::IntBinOp::Or, a, m),
                    });
                }
                acc
            };
            pred.insert(x, p);
            // Block parameters: a select chain (the last edge's value
            // where no other edge's predicate holds).
            let params = f.block(x).params.clone();
            for (k, &param) in params.iter().enumerate() {
                let (last, rest) = incoming.split_last()?;
                let mut v = last.1[k];
                for (m, args) in rest.iter().rev() {
                    v = match m {
                        Some(m) => f.ins(nb).select(*m, args[k], v),
                        None => args[k],
                    };
                }
                replace.insert(param, v);
            }
        } else {
            pred.insert(x, None);
        }
        let insts = std::mem::take(&mut f.blocks[x.index()].insts);
        f.blocks[nb.index()].insts.extend(insts);
    }
    let term = f.blocks[latch.index()].term.take()?;
    f.set_terminator(nb, term);
    for &x in &body {
        f.blocks[x.index()].term = None;
        f.blocks[x.index()].params.clear();
    }
    if let Some(Terminator::CondBr { then, .. }) = f.blocks[h.index()].term.as_mut() {
        *then = nb;
    }
    let pos = f.layout.iter().position(|&x| x == b0)?;
    f.layout[pos] = nb;
    f.layout.retain(|x| !in_body.contains(x));
    replace_uses(f, &replace);
    Some(Loop::of_blocks(f, h, vec![h, nb], vec![nb]))
}

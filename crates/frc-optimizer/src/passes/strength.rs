//! Strength reduction of induction-variable expressions.
//!
//! A *basic induction variable* is a header parameter `i` of a loop with
//! one preheader and one latch whose value on the back edge is
//! `i + c` / `i - c` for a constant `c`. An expression built from `i` by
//! multiplication or shift by a constant, addition of a loop-invariant
//! value and `ptr_add` with a loop-invariant pointer is an affine function
//! of `i` and changes by a constant every iteration (exactly, in the
//! wrapping arithmetic of its type). Such an expression that contains a
//! multiplication or shift becomes a new loop parameter: computed once in
//! the preheader, advanced by the constant on the back edge.
//!
//! Only innermost loops are transformed (an outer loop's new variable
//! would occupy a register throughout the inner loop).
//!
//! A sign or zero extension of `i` is only linear when `i` cannot wrap:
//! this is proven from the loop test — `i < n` (signed) with step `+1`
//! means `i + 1` never overflows when the latch runs, because the latch is
//! only reached through the test's in-loop edge. Unsigned tests prove the
//! same for zero extension.

use crate::analysis::alias::const_value;
use crate::analysis::loops::{ensure_preheaders, find_loops, Loop};
use crate::passes::{replace_uses, wrap};
use crate::FunctionPass;
use frc_ir::cfg::{predecessors, DomTree};
use frc_ir::{Block, CastOp, Function, InstKind, IntBinOp, IntCC, Module, Terminator, Type, Value, ValueDef};
use std::collections::HashMap;

/// New loop variables per loop at most (each one occupies a register).
pub(crate) const MAX_NEW_IVS: usize = 4;

#[derive(Debug, Default)]
pub struct StrengthReduce;

/// A value that changes by `delta` every iteration.
#[derive(Debug, Clone, Copy)]
struct Affine {
    delta: i64,
    /// Contains a multiplication or a shift by more than 3. Extensions and
    /// shifts by up to 3 are free in an x86-64 address (`[base +
    /// index*8]`), so an expression made only of those is cheaper to
    /// recompute than to carry as another loop variable (measured:
    /// carrying them made `matmul` 22 % slower with Cranelift).
    costly: bool,
}

/// Arguments passed to `to` by the terminator of `from`, when exactly one
/// edge leads there.
pub(crate) fn edge_args(f: &Function, from: Block, to: Block) -> Option<Vec<Value>> {
    match f.terminator(from)? {
        Terminator::Br { target, args } if *target == to => Some(args.clone()),
        Terminator::CondBr { then, then_args, els, els_args, .. } => match (*then == to, *els == to) {
            (true, false) => Some(then_args.clone()),
            (false, true) => Some(els_args.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Mutable access to the arguments of the single edge `from -> to`.
pub(crate) fn edge_args_mut(f: &mut Function, from: Block, to: Block) -> Option<&mut Vec<Value>> {
    match f.block_mut(from).term.as_mut()? {
        Terminator::Br { target, args } if *target == to => Some(args),
        Terminator::CondBr { then, then_args, els, els_args, .. } => match (*then == to, *els == to) {
            (true, false) => Some(then_args),
            (false, true) => Some(els_args),
            _ => None,
        },
        _ => None,
    }
}

/// The condition under which the header's test keeps control in the loop,
/// as `iv cc bound`, when the header ends in such a test of `iv`.
pub(crate) fn stay_condition(f: &Function, l: &Loop, iv: Value) -> Option<(IntCC, Value, Block)> {
    let Terminator::CondBr { cond, then, els, .. } = f.terminator(l.header)? else { return None };
    let (stay, negate) = match (l.contains(*then), l.contains(*els)) {
        (true, false) => (*then, false),
        (false, true) => (*els, true),
        _ => return None,
    };
    let ValueDef::Inst(ci) = f.value_def(*cond) else { return None };
    let InstKind::Icmp { cc, lhs, rhs } = f.inst(ci).kind else { return None };
    let (cc, bound) = if lhs == iv {
        (cc, rhs)
    } else if rhs == iv {
        (swap(cc), lhs)
    } else {
        return None;
    };
    Some((if negate { inverse(cc) } else { cc }, bound, stay))
}

pub(crate) fn swap(cc: IntCC) -> IntCC {
    match cc {
        IntCC::Slt => IntCC::Sgt,
        IntCC::Sle => IntCC::Sge,
        IntCC::Sgt => IntCC::Slt,
        IntCC::Sge => IntCC::Sle,
        IntCC::Ult => IntCC::Ugt,
        IntCC::Ule => IntCC::Uge,
        IntCC::Ugt => IntCC::Ult,
        IntCC::Uge => IntCC::Ule,
        c => c,
    }
}

pub(crate) fn inverse(cc: IntCC) -> IntCC {
    match cc {
        IntCC::Eq => IntCC::Ne,
        IntCC::Ne => IntCC::Eq,
        IntCC::Slt => IntCC::Sge,
        IntCC::Sle => IntCC::Sgt,
        IntCC::Sgt => IntCC::Sle,
        IntCC::Sge => IntCC::Slt,
        IntCC::Ult => IntCC::Uge,
        IntCC::Ule => IntCC::Ugt,
        IntCC::Ugt => IntCC::Ule,
        IntCC::Uge => IntCC::Ult,
    }
}

/// [`preheader`] with the predecessor table at hand.
fn preheader_of(f: &Function, l: &Loop, preds: &frc_ir::cfg::Predecessors) -> Option<Block> {
    let mut outside: Vec<Block> = preds[l.header.index()].iter().copied().filter(|p| !l.contains(*p)).collect();
    outside.dedup();
    match outside.as_slice() {
        [p] if matches!(f.terminator(*p), Some(Terminator::Br { target, .. }) if *target == l.header) => Some(*p),
        _ => None,
    }
}

/// The step of a basic induction variable: `next` is `iv + c` or `iv - c`.
pub(crate) fn step_of(f: &Function, iv: Value, next: Value) -> Option<i64> {
    let ValueDef::Inst(i) = f.value_def(next) else { return None };
    let ty = f.value_type(iv);
    if !ty.is_int() || ty == Type::I1 {
        return None;
    }
    match f.inst(i).kind {
        InstKind::IntBinary { op: IntBinOp::Add, lhs, rhs } if lhs == iv => const_value(f, rhs),
        InstKind::IntBinary { op: IntBinOp::Add, lhs, rhs } if rhs == iv => const_value(f, lhs),
        InstKind::IntBinary { op: IntBinOp::Sub, lhs, rhs } if lhs == iv => const_value(f, rhs).map(|c| wrap(-i128::from(c), ty)),
        _ => None,
    }
}

impl FunctionPass for StrengthReduce {
    fn name(&self) -> &'static str {
        "strength-reduce"
    }

    fn run(&self, f: &mut Function, _m: &Module) -> bool {
        if f.is_declaration() {
            return false;
        }
        ensure_preheaders(f);
        let loops = find_loops(f);
        if loops.is_empty() {
            return false;
        }
        // The pass adds parameters and instructions, never blocks or
        // edges: the CFG analyses hold for every loop.
        let preds = predecessors(f);
        let dom = DomTree::compute(f);
        let mut changed = false;
        // Only innermost loops: a new variable of an outer loop stays live
        // across the inner loop, where it costs a register in the hot code
        // (measured: reducing `k * 2048` in the middle loop of `matmul` made
        // it 23 % slower with Cranelift), while the multiplication it saves
        // runs once per inner loop.
        for l in loops.iter().filter(|l| !loops.iter().any(|o| o.header != l.header && l.contains(o.header))) {
            changed |= reduce_loop(f, l, &preds, &dom);
        }
        changed
    }
}

fn reduce_loop(f: &mut Function, l: &Loop, preds: &frc_ir::cfg::Predecessors, dom: &DomTree) -> bool {
    let Some(ph) = preheader_of(f, l, preds) else { return false };
    let [latch] = l.latches[..] else { return false };
    let h = l.header;
    let mut hp: Vec<Block> = preds[h.index()].to_vec();
    hp.sort();
    let mut expect = vec![ph, latch];
    expect.sort();
    if hp != expect || ph == latch {
        return false;
    }
    let (Some(init_args), Some(next_args)) = (edge_args(f, ph, h), edge_args(f, latch, h)) else { return false };
    let mut def_block = vec![None; f.values.len()];
    for &b in &f.layout {
        for &p in &f.block(b).params {
            def_block[p.index()] = Some(b);
        }
        for &i in &f.block(b).insts {
            if let Some(r) = f.inst(i).result {
                def_block[r.index()] = Some(b);
            }
        }
    }
    let invariant = |v: Value| def_block[v.index()].is_none_or(|b| !l.contains(b));
    // Basic induction variables: index, step, may extend signed / unsigned.
    let mut basic: HashMap<Value, (usize, bool, bool)> = HashMap::new();
    let mut affine: HashMap<Value, Affine> = HashMap::new();
    for (k, &p) in f.block(h).params.iter().enumerate() {
        let Some(step) = step_of(f, p, next_args[k]) else { continue };
        let (mut nsw, mut nuw) = (false, false);
        if let Some((cc, bound, stay)) = stay_condition(f, l, p) {
            let only_from_header = preds[stay.index()].iter().all(|&q| q == h);
            if invariant(bound) && only_from_header && dom.dominates(stay, latch) {
                nsw = matches!((step, cc), (1, IntCC::Slt) | (-1, IntCC::Sgt));
                nuw = matches!((step, cc), (1, IntCC::Ult) | (-1, IntCC::Ugt));
            }
        }
        basic.insert(p, (k, nsw, nuw));
        affine.insert(p, Affine { delta: step, costly: false });
    }
    if basic.is_empty() {
        return false;
    }
    let order: Vec<Block> = dom.rpo.iter().copied().filter(|b| l.contains(*b)).collect();
    let mut candidates: Vec<Value> = Vec::new();
    for &b in &order {
        for &i in &f.block(b).insts {
            let d = f.inst(i);
            let Some(r) = d.result else { continue };
            let ty = f.value_type(r);
            let a = |v: Value| affine.get(&v).copied();
            let found = match d.kind {
                InstKind::Cast { op: CastOp::Sext, arg } if basic.get(&arg).is_some_and(|x| x.1) => a(arg).map(|x| Affine { delta: x.delta, costly: false }),
                InstKind::Cast { op: CastOp::Zext, arg } if basic.get(&arg).is_some_and(|x| x.2) => a(arg).map(|x| Affine { delta: x.delta, costly: false }),
                InstKind::IntBinary { op: IntBinOp::Mul, lhs, rhs } => match (a(lhs), a(rhs), const_value(f, lhs), const_value(f, rhs)) {
                    (Some(x), None, _, Some(c)) | (None, Some(x), Some(c), _) => Some(Affine { delta: wrap(i128::from(x.delta) * i128::from(c), ty), costly: true }),
                    _ => None,
                },
                InstKind::IntBinary { op: IntBinOp::Shl, lhs, rhs } => match (a(lhs), const_value(f, rhs)) {
                    (Some(x), Some(c)) if (0..i64::from(ty.bits())).contains(&c) => Some(Affine { delta: wrap(i128::from(x.delta) << c, ty), costly: x.costly || c > 3 }),
                    _ => None,
                },
                InstKind::IntBinary { op: IntBinOp::Add, lhs, rhs } => match (a(lhs), a(rhs)) {
                    (Some(x), None) if invariant(rhs) => Some(x),
                    (None, Some(x)) if invariant(lhs) => Some(x),
                    _ => None,
                },
                InstKind::IntBinary { op: IntBinOp::Sub, lhs, rhs } => match (a(lhs), a(rhs)) {
                    (Some(x), None) if invariant(rhs) => Some(x),
                    (None, Some(x)) if invariant(lhs) => Some(Affine { delta: wrap(-i128::from(x.delta), ty), costly: x.costly }),
                    _ => None,
                },
                InstKind::PtrAdd { ptr, offset } => match (a(ptr), a(offset)) {
                    (None, Some(x)) if invariant(ptr) => Some(x),
                    (Some(x), None) if invariant(offset) => Some(x),
                    _ => None,
                },
                _ => None,
            };
            if let Some(x) = found {
                affine.insert(r, x);
                if x.costly && x.delta != 0 && !matches!(d.kind, InstKind::Cast { .. }) {
                    candidates.push(r);
                }
            }
        }
    }
    if candidates.is_empty() {
        return false;
    }
    let is_candidate: std::collections::HashSet<Value> = candidates.iter().copied().collect();
    // Roots: candidates used by something that is not a candidate.
    let mut root = std::collections::HashSet::new();
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            let d = f.inst(i);
            if d.result.is_some_and(|r| is_candidate.contains(&r)) {
                continue;
            }
            for op in d.kind.operands() {
                if is_candidate.contains(&op) {
                    root.insert(op);
                }
            }
        }
        if let Some(t) = f.terminator(b) {
            for op in t.operands() {
                if is_candidate.contains(&op) {
                    root.insert(op);
                }
            }
        }
    }
    let roots: Vec<Value> = candidates.iter().copied().filter(|v| root.contains(v)).take(MAX_NEW_IVS).collect();
    if roots.is_empty() {
        return false;
    }
    let mut replace: HashMap<Value, Value> = HashMap::new();
    let mut cloned: HashMap<Value, Value> = HashMap::new();
    for r in roots {
        let ty = f.value_type(r);
        let init = materialize(f, ph, r, &basic, &affine, &init_args, &mut cloned);
        let p = f.append_block_param(h, ty);
        edge_args_mut(f, ph, h).expect("preheader edge").push(init);
        let delta = affine[&r].delta;
        let (step_ty, kind_of) = if ty == Type::Ptr { (Type::I64, true) } else { (ty, false) };
        let (_, c) = f.append_inst(latch, InstKind::Iconst(step_ty.canonical_int(delta)), Some(step_ty));
        let c = c.expect("iconst result");
        let next_kind = if kind_of { InstKind::PtrAdd { ptr: p, offset: c } } else { InstKind::IntBinary { op: IntBinOp::Add, lhs: p, rhs: c } };
        let (_, next) = f.append_inst(latch, next_kind, Some(ty));
        edge_args_mut(f, latch, h).expect("latch edge").push(next.expect("result"));
        replace.insert(r, p);
    }
    replace_uses(f, &replace);
    true
}

/// The value of the affine expression `v` in the first iteration,
/// computed at the end of the preheader.
fn materialize(f: &mut Function, ph: Block, v: Value, basic: &HashMap<Value, (usize, bool, bool)>, affine: &HashMap<Value, Affine>, init_args: &[Value], cloned: &mut HashMap<Value, Value>) -> Value {
    if let Some(&(k, _, _)) = basic.get(&v) {
        return init_args[k];
    }
    if let Some(&c) = cloned.get(&v) {
        return c;
    }
    if !affine.contains_key(&v) {
        // A loop-invariant operand: defined outside the loop, except the
        // constant factors and shift amounts, which may be defined inside
        // it (before LICM ran) and are copied.
        if let Some(c) = const_value(f, v) {
            let t = f.value_type(v);
            let (_, r) = f.append_inst(ph, InstKind::Iconst(t.canonical_int(c)), Some(t));
            let r = r.expect("iconst result");
            cloned.insert(v, r);
            return r;
        }
        return v;
    }
    let ValueDef::Inst(i) = f.value_def(v) else { unreachable!("affine values are instructions or basic variables") };
    let mut kind = f.inst(i).kind.clone();
    let ops: Vec<Value> = kind.operands().collect();
    let mapped: Vec<Value> = ops.iter().map(|&o| materialize(f, ph, o, basic, affine, init_args, cloned)).collect();
    for (slot, m) in kind.operands_mut().zip(mapped) {
        *slot = m;
    }
    let (_, r) = f.append_inst(ph, kind, Some(f.value_type(v)));
    let r = r.expect("result");
    cloned.insert(v, r);
    r
}

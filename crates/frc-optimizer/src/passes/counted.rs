//! Bottom-tested counted loops in the vectorizer's form.
//!
//! A `do … while` loop that counts down (or up) by one to an invariant
//! bound and walks pointers by constant steps,
//!
//! ```text
//!   PH: br H(n0, p0, s0 ...)
//!   H(n, p, s ...): ... body ...                     (more blocks allowed)
//!   L:  n' = add n, -1; c = icmp ne n', X; condbr c, H(n', ptr_add p, k, s' ...), E
//! ```
//!
//! (`n' = n + 1` and `icmp eq` with the exit on the true edge are accepted
//! too), runs its body `T = zext64(D - 1) + 1` times, where `D` is the
//! distance `n0 - X` (or `X - n0`) in the counter's 32 bits: one to 2^32
//! iterations, `D = 0` meaning 2^32. It becomes the top-tested loop on an
//! i64 counter that the vectorizer takes:
//!
//! ```text
//!   PH: T = ...; br NH(0, s0 ...)
//!   NH(i, s ...): c = icmp ult i, T; condbr c, H, E
//!   H: n = n0 - trunc(i); p = ptr_add p0, i * k; ... body ...
//!   L: br NH(i + 1, s' ...)
//! ```
//!
//! Parameters that are neither the counter nor stepped by a constant
//! (`s`, e.g. reductions) are carried by `NH`. Nothing defined in the loop
//! may be used after it, and the exit edge passes no values, so only the
//! loop's own blocks change. The body is the same code on the same values:
//! the counter and every stepped value are recomputed from `i` exactly
//! (wrap-around arithmetic in their own width), and the body runs exactly
//! `T` times in both forms.
//!
//! This is a scalar transformation; the vectorizer applies it only to loops
//! it then vectorizes (it tries it on a copy of the function first).

use crate::analysis::alias::const_value;
use crate::analysis::loops::{preheader, Loop};
use crate::passes::replace_uses;
use frc_ir::{CastOp, Function, InstKind, IntBinOp, IntCC, Terminator, Type, Value, ValueDef};
use std::collections::{HashMap, HashSet};

/// What a header parameter becomes.
enum Param {
    /// The counter: `n0 + k * trunc(i)`.
    Counter(i64),
    /// `p0 + i * k` (a pointer stepped by `k` bytes).
    Ptr(i64),
    /// `v0 + trunc(i) * k` (an integer stepped by `k`).
    Int(i64),
    /// Carried by the new header.
    Carried,
}

/// `v` is `x + c` (or `x - c`) for a constant `c`: returns `c`.
fn step_of(f: &Function, v: Value, x: Value) -> Option<i64> {
    let ValueDef::Inst(i) = f.value_def(v) else { return None };
    match f.inst(i).kind {
        InstKind::IntBinary { op: IntBinOp::Add, lhs, rhs } if lhs == x => const_value(f, rhs),
        InstKind::IntBinary { op: IntBinOp::Add, lhs, rhs } if rhs == x => const_value(f, lhs),
        InstKind::IntBinary { op: IntBinOp::Sub, lhs, rhs } if lhs == x => const_value(f, rhs)?.checked_neg(),
        InstKind::PtrAdd { ptr, offset } if ptr == x => const_value(f, offset),
        _ => None,
    }
}

/// Rewrite `l` into the counted top-tested form; returns the new loop (its
/// header is the new block) or `None` with `f` unchanged.
pub(crate) fn canonicalize(f: &mut Function, l: &Loop) -> Option<Loop> {
    let h = l.header;
    let [latch] = l.latches.as_slice() else { return None };
    let latch = *latch;
    // The latch's test is the only exit.
    let Some(Terminator::CondBr { cond, then, then_args, els, els_args }) = f.terminator(latch).cloned() else { return None };
    let (back, exit, exit_args, exit_when_true) = if then == h && !l.contains(els) {
        (then_args, els, els_args, false)
    } else if els == h && !l.contains(then) {
        (els_args, then, then_args, true)
    } else {
        return None;
    };
    if !exit_args.is_empty() {
        return None;
    }
    for &b in &l.blocks {
        if b == latch {
            continue;
        }
        match f.terminator(b)? {
            Terminator::Br { .. } | Terminator::CondBr { .. } => {}
            _ => return None,
        }
        if f.terminator(b)?.successors().any(|s| !l.contains(s)) {
            return None;
        }
    }
    let ph = preheader(f, l)?;
    let Some(Terminator::Br { args: inits, .. }) = f.terminator(ph).cloned() else { return None };
    let params = f.block(h).params.clone();
    if params.len() != inits.len() || params.len() != back.len() {
        return None;
    }
    // Values defined in the loop.
    let mut defined: HashSet<Value> = HashSet::new();
    for &b in &l.blocks {
        defined.extend(f.block(b).params.iter().copied());
        defined.extend(f.block(b).insts.iter().filter_map(|&i| f.inst(i).result));
    }
    // None of them is used after the loop.
    for &b in &f.layout {
        if l.contains(b) {
            continue;
        }
        let used = f.block(b).insts.iter().any(|&i| f.inst(i).kind.operands().any(|v| defined.contains(&v)));
        if used || f.terminator(b).is_some_and(|t| t.operands().any(|v| defined.contains(&v))) {
            return None;
        }
    }
    // The test: `icmp ne|eq n', X` on the counter's update.
    let ValueDef::Inst(ci) = f.value_def(cond) else { return None };
    let InstKind::Icmp { cc, lhs, rhs } = f.inst(ci).kind else { return None };
    if cc != if exit_when_true { IntCC::Eq } else { IntCC::Ne } {
        return None;
    }
    let mut counter = None;
    for (j, &p) in params.iter().enumerate() {
        if f.value_type(p) != Type::I32 {
            continue;
        }
        let bound = if lhs == back[j] {
            rhs
        } else if rhs == back[j] {
            lhs
        } else {
            continue;
        };
        if defined.contains(&bound) {
            continue;
        }
        if let Some(k @ (1 | -1)) = step_of(f, back[j], p) {
            counter = Some((j, k, bound));
            break;
        }
    }
    let (cj, ck, bound) = counter?;
    let kinds: Vec<Param> = params
        .iter()
        .enumerate()
        .map(|(j, &p)| {
            if j == cj {
                return Param::Counter(ck);
            }
            match (f.value_type(p), step_of(f, back[j], p)) {
                (Type::Ptr, Some(k)) => Param::Ptr(k),
                (Type::I32 | Type::I64, Some(k)) => Param::Int(k),
                _ => Param::Carried,
            }
        })
        .collect();

    // PH: the trip count, and the constants the new code uses (outside the
    // loop, so the vectorizer sees them as invariants).
    let n0 = inits[cj];
    let d = if ck < 0 { f.ins(ph).int_binary(IntBinOp::Sub, n0, bound) } else { f.ins(ph).int_binary(IntBinOp::Sub, bound, n0) };
    let m1 = f.ins(ph).iconst(Type::I32, -1);
    let dm1 = f.ins(ph).int_binary(IntBinOp::Add, d, m1);
    let dz = f.ins(ph).cast(CastOp::Zext, dm1, Type::I64);
    let one = f.ins(ph).iconst(Type::I64, 1);
    let trip = f.ins(ph).int_binary(IntBinOp::Add, dz, one);
    let zero = f.ins(ph).iconst(Type::I64, 0);
    let mut steps: HashMap<(i64, Type), Value> = HashMap::new();
    for (j, kind) in kinds.iter().enumerate() {
        let (k, t) = match kind {
            Param::Ptr(k) => (*k, Type::I64),
            Param::Int(k) => (*k, f.value_type(params[j])),
            _ => continue,
        };
        if !steps.contains_key(&(k, t)) {
            let c = f.ins(ph).iconst(t, k);
            steps.insert((k, t), c);
        }
    }

    // NH: the test on the new counter.
    let nh = f.create_detached_block();
    let iv = f.append_block_param(nh, Type::I64);
    let mut ph_args = vec![zero];
    let mut map: HashMap<Value, Value> = HashMap::new();
    for (j, kind) in kinds.iter().enumerate() {
        if matches!(kind, Param::Carried) {
            let q = f.append_block_param(nh, f.value_type(params[j]));
            ph_args.push(inits[j]);
            map.insert(params[j], q);
        }
    }
    let c = f.ins(nh).icmp(IntCC::Ult, iv, trip);
    f.set_terminator(nh, Terminator::CondBr { cond: c, then: h, then_args: vec![], els: exit, els_args: vec![] });
    f.set_terminator(ph, Terminator::Br { target: nh, args: ph_args });

    // H: the stepped values from `i`, in front of the body.
    let mut at = 0;
    let mut put = |f: &mut Function, kind: InstKind, ty: Type| {
        let v = f.insert_inst(h, at, kind, Some(ty)).1.expect("result");
        at += 1;
        v
    };
    let mut narrow: Option<Value> = None;
    for (j, kind) in kinds.iter().enumerate() {
        let p = params[j];
        let t = f.value_type(p);
        let v = match kind {
            Param::Carried => continue,
            Param::Ptr(k) => {
                let off = if *k == 1 { iv } else { put(f, InstKind::IntBinary { op: IntBinOp::Mul, lhs: iv, rhs: steps[&(*k, Type::I64)] }, Type::I64) };
                put(f, InstKind::PtrAdd { ptr: inits[j], offset: off }, Type::Ptr)
            }
            Param::Counter(k) => {
                let ti = *narrow.get_or_insert_with(|| put(f, InstKind::Cast { op: CastOp::Trunc, arg: iv }, Type::I32));
                let op = if *k < 0 { IntBinOp::Sub } else { IntBinOp::Add };
                put(f, InstKind::IntBinary { op, lhs: inits[j], rhs: ti }, Type::I32)
            }
            Param::Int(k) => {
                let ti = if t == Type::I64 { iv } else { *narrow.get_or_insert_with(|| put(f, InstKind::Cast { op: CastOp::Trunc, arg: iv }, Type::I32)) };
                let m = put(f, InstKind::IntBinary { op: IntBinOp::Mul, lhs: ti, rhs: steps[&(*k, t)] }, t);
                put(f, InstKind::IntBinary { op: IntBinOp::Add, lhs: inits[j], rhs: m }, t)
            }
        };
        map.insert(p, v);
    }
    replace_uses(f, &map);
    f.block_mut(h).params.clear();

    // The latch goes back to NH with `i + 1` and the carried values.
    let Some(Terminator::CondBr { then_args, els_args, .. }) = f.terminator(latch).cloned() else { unreachable!("checked") };
    let back = if exit_when_true { els_args } else { then_args };
    let next = f.ins(latch).int_binary(IntBinOp::Add, iv, one);
    let mut args = vec![next];
    for (j, kind) in kinds.iter().enumerate() {
        if matches!(kind, Param::Carried) {
            args.push(back[j]);
        }
    }
    f.set_terminator(latch, Terminator::Br { target: nh, args });
    let pos = f.layout.iter().position(|&b| b == h).expect("header in layout");
    f.layout.insert(pos, nh);

    // The old updates and test are dead now; drop them so the loop holds
    // only its work.
    let mut blocks = l.blocks.clone();
    blocks.push(nh);
    remove_dead(f, &blocks);
    Some(Loop::of_blocks(f, nh, blocks, vec![latch]))
}

/// Remove pure instructions of `blocks` whose results nothing uses.
fn remove_dead(f: &mut Function, blocks: &[frc_ir::Block]) {
    loop {
        let mut used: HashSet<Value> = HashSet::new();
        for &b in &f.layout {
            for &i in &f.block(b).insts {
                used.extend(f.inst(i).kind.operands());
            }
            if let Some(t) = f.terminator(b) {
                used.extend(t.operands());
            }
        }
        let mut changed = false;
        for &b in blocks {
            let before = f.block(b).insts.len();
            let insts = std::mem::take(&mut f.block_mut(b).insts);
            let kept: Vec<_> = insts.into_iter().filter(|&i| {
                let d = f.inst(i);
                !(d.kind.is_pure() && d.result.is_some_and(|r| !used.contains(&r)))
            }).collect();
            changed |= kept.len() != before;
            f.block_mut(b).insts = kept;
        }
        if !changed {
            return;
        }
    }
}

//! Individual passes.

mod builtins;
mod counted;
mod cse;
mod divconst;
mod dse;
mod ifconvert;
pub(crate) mod fold;
mod inline;
mod instcombine;
mod ivwiden;
mod licm;
pub mod mem2reg;
mod params;
mod promote;
mod rotate;
mod sccp;
mod selectform;
mod sroa;
pub(crate) mod strength;
mod unroll;
mod unroll_partial;
pub(crate) mod vectorize;

pub use builtins::Builtins;
pub use cse::Cse;
pub use dse::Dse;
pub use inline::{GlobalDce, Inline, Ipcp};
pub use instcombine::InstCombine;
pub use ivwiden::WidenIv;
pub use licm::Licm;
pub use mem2reg::Mem2Reg;
pub use params::DeadParams;
pub use promote::Promote;
pub use rotate::Rotate;
pub use selectform::SelectForm;
pub use sccp::Sccp;
pub use sroa::Sroa;
pub use strength::StrengthReduce;
pub use vectorize::Vectorize;
pub use unroll::{Unroll, UnrollLimits};
pub use unroll_partial::UnrollPartial;

use crate::FunctionPass;
use frc_ir::cfg::{predecessors, remove_unreachable_blocks};
use frc_ir::{Block, CastOp, Function, InstKind, IntBinOp, IntCC, Module, Terminator, Type, Value};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Helpers

/// Rewrite every operand in the function through `map` (chasing chains).
pub(crate) fn replace_uses(f: &mut Function, map: &HashMap<Value, Value>) {
    if map.is_empty() {
        return;
    }
    // The map is acyclic (a value is only ever replaced by an older one),
    // so chasing terminates.
    let resolve = |mut v: Value| {
        while let Some(&r) = map.get(&v) {
            debug_assert_ne!(r, v, "self-referential replacement");
            v = r;
        }
        v
    };
    for inst in &mut f.insts {
        for op in inst.kind.operands_mut() {
            *op = resolve(*op);
        }
    }
    for bd in &mut f.blocks {
        if let Some(t) = &mut bd.term {
            for op in t.operands_mut() {
                *op = resolve(*op);
            }
        }
    }
}

/// Drop stack slots no instruction in the layout takes the address of,
/// and renumber the rest. Returns `true` if a slot was removed.
pub(crate) fn remove_unused_slots(f: &mut Function) -> bool {
    let n = f.stack_slots.len();
    if n == 0 {
        return false;
    }
    let mut used = vec![false; n];
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            if let InstKind::StackAddr(s) = f.inst(i).kind {
                used[s.index()] = true;
            }
        }
    }
    if used.iter().all(|&u| u) {
        return false;
    }
    let mut remap = vec![None; n];
    let mut slots = Vec::new();
    let mut names = Vec::new();
    for i in 0..n {
        if used[i] {
            remap[i] = Some(frc_ir::StackSlot(slots.len() as u32));
            slots.push(f.stack_slots[i]);
            names.push(f.slot_names.get(i).cloned().flatten());
        }
    }
    for d in &mut f.insts {
        if let InstKind::StackAddr(s) = &mut d.kind {
            // Instructions outside the layout keep a valid (if arbitrary)
            // slot number.
            *s = remap.get(s.index()).copied().flatten().unwrap_or(frc_ir::StackSlot(0));
        }
    }
    f.stack_slots = slots;
    f.slot_names = names;
    true
}

/// Wrap an i64 constant to the width of `ty` (sign-extended).
pub(crate) fn wrap(v: i128, ty: Type) -> i64 {
    let bits = ty.bits();
    if ty == Type::I1 {
        // Booleans are 0/1, never sign-extended.
        return (v & 1) as i64;
    }
    if bits >= 64 {
        return v as i64;
    }
    let mask = (1i128 << bits) - 1;
    let u = v & mask;
    if (u >> (bits - 1)) & 1 == 1 {
        (u - (1i128 << bits)) as i64
    } else {
        u as i64
    }
}

pub(crate) fn zext_bits(v: i64, ty: Type) -> u64 {
    let bits = ty.bits();
    if bits >= 64 {
        v as u64
    } else {
        (v as u64) & ((1u64 << bits) - 1)
    }
}

// ---------------------------------------------------------------------------
// Constant folding

/// Folds instructions whose operands are all constants, and simple
/// algebraic identities (`x + 0`, `x * 1`, ...).
#[derive(Debug, Default)]
pub struct ConstantFold;

impl FunctionPass for ConstantFold {
    fn name(&self) -> &'static str {
        "const-fold"
    }

    fn run(&self, f: &mut Function, _m: &Module) -> bool {
        let mut changed = false;
        // Known integer constants by value.
        let mut consts: HashMap<Value, i64> = HashMap::new();
        let mut fconsts: HashMap<Value, f64> = HashMap::new();
        // `f80` constants: folded only through `fold::eval` (frc-float).
        let mut x87: HashMap<Value, frc_ir::F80> = HashMap::new();
        let mut replace: HashMap<Value, Value> = HashMap::new();
        // Iterate in layout order; dominance guarantees defs precede uses
        // along any path, and layout order from irgen keeps defs first in
        // the common case. We loop to a fixpoint for the rest.
        loop {
            let mut progress = false;
            for bi in 0..f.layout.len() {
                let b = f.layout[bi];
                let insts = f.block(b).insts.clone();
                for i in insts {
                    let (kind, result) = {
                        let d = f.inst(i);
                        (d.kind.clone(), d.result)
                    };
                    let Some(r) = result else { continue };
                    let rty = f.value_type(r);
                    // Anything that produces or reads an `f80` is evaluated
                    // by the shared evaluator (x87 results); the code below
                    // computes floats in `f64` and must never see one. (A
                    // `select` only picks an operand: handled below.)
                    if !matches!(kind, InstKind::Select { .. }) && (rty == Type::F80 || kind.operands().any(|o| f.value_type(o) == Type::F80)) {
                        let get = |v: Value| -> Option<fold::C> {
                            consts.get(&v).map(|&c| fold::C::I(c)).or_else(|| fconsts.get(&v).map(|&c| fold::C::F(c))).or_else(|| x87.get(&v).map(|&c| fold::C::X(c)))
                        };
                        let new_kind = match fold::eval(f, &kind, rty, &get) {
                            Some(fold::C::X(c)) => {
                                if x87.insert(r, c).is_none() {
                                    progress = true;
                                }
                                InstKind::F80const(c)
                            }
                            Some(fold::C::I(c)) => {
                                consts.insert(r, c);
                                InstKind::Iconst(c)
                            }
                            Some(fold::C::F(c)) => {
                                fconsts.insert(r, c);
                                InstKind::Fconst(c)
                            }
                            None => continue,
                        };
                        if new_kind != kind {
                            f.inst_mut(i).kind = new_kind;
                            changed = true;
                            progress = true;
                        }
                        continue;
                    }
                    let fold: Option<InstKind> = match &kind {
                        InstKind::Iconst(v) => {
                            if consts.insert(r, *v).is_none() {
                                progress = true;
                            }
                            None
                        }
                        InstKind::Fconst(v) => {
                            if fconsts.insert(r, *v).is_none() {
                                progress = true;
                            }
                            None
                        }
                        InstKind::IntBinary { op, lhs, rhs } => {
                            let (a, b_) = (consts.get(lhs).copied(), consts.get(rhs).copied());
                            match (a, b_) {
                                (Some(x), Some(y)) => fold_int_binary(*op, x, y, rty).map(InstKind::Iconst),
                                _ => {
                                    // Algebraic identities.
                                    let ident = match (op, a, b_) {
                                        (IntBinOp::Add | IntBinOp::Or | IntBinOp::Xor | IntBinOp::Shl | IntBinOp::Sshr | IntBinOp::Ushr, _, Some(0)) => Some(*lhs),
                                        (IntBinOp::Sub, _, Some(0)) => Some(*lhs),
                                        // A rotate by a multiple of the width,
                                        // or of all zeros or all ones.
                                        (IntBinOp::Rotl | IntBinOp::Rotr, _, Some(k)) if zext_bits(k, rty) % u64::from(rty.bits()) == 0 => Some(*lhs),
                                        (IntBinOp::Rotl | IntBinOp::Rotr, Some(0 | -1), _) => Some(*lhs),
                                        (IntBinOp::Add | IntBinOp::Or | IntBinOp::Xor, Some(0), _) => Some(*rhs),
                                        (IntBinOp::Mul | IntBinOp::Sdiv | IntBinOp::Udiv, _, Some(1)) => Some(*lhs),
                                        (IntBinOp::Mul, Some(1), _) => Some(*rhs),
                                        (IntBinOp::And, _, Some(-1)) => Some(*lhs),
                                        (IntBinOp::And, Some(-1), _) => Some(*rhs),
                                        _ => None,
                                    };
                                    if let Some(v) = ident {
                                        if !replace.contains_key(&r) {
                                            replace.insert(r, v);
                                            progress = true;
                                            changed = true;
                                        }
                                        None
                                    } else {
                                        match (op, a, b_) {
                                            (IntBinOp::Mul | IntBinOp::And, _, Some(0)) | (IntBinOp::Mul | IntBinOp::And, Some(0), _) => Some(InstKind::Iconst(0)),
                                            // The high half of x·0 and x·1 (x < 2^64).
                                            (IntBinOp::Umulhi, _, Some(0 | 1)) | (IntBinOp::Umulhi, Some(0 | 1), _) => Some(InstKind::Iconst(0)),
                                            _ => None,
                                        }
                                    }
                                }
                            }
                        }
                        InstKind::Ineg(v) => consts.get(v).map(|x| InstKind::Iconst(wrap(-i128::from(*x), rty))),
                        InstKind::Bnot(v) => consts.get(v).map(|x| InstKind::Iconst(wrap(!i128::from(*x), rty))),
                        InstKind::IntUnary { op, arg } => consts.get(arg).map(|x| InstKind::Iconst(wrap(i128::from(op.eval(*x as u64, f.value_type(*arg).bits())), rty))),
                        InstKind::Icmp { cc, lhs, rhs } => match (consts.get(lhs), consts.get(rhs)) {
                            (Some(&x), Some(&y)) => {
                                let t = f.value_type(*lhs);
                                let (x, y) = (zext_bits(x, t), zext_bits(y, t));
                                // Compare in the operand width: sign-extend for signed conditions.
                                let (sx, sy) = (wrap(x as i128, t), wrap(y as i128, t));
                                let res = match cc {
                                    IntCC::Eq => x == y,
                                    IntCC::Ne => x != y,
                                    IntCC::Slt => sx < sy,
                                    IntCC::Sle => sx <= sy,
                                    IntCC::Sgt => sx > sy,
                                    IntCC::Sge => sx >= sy,
                                    IntCC::Ult => x < y,
                                    IntCC::Ule => x <= y,
                                    IntCC::Ugt => x > y,
                                    IntCC::Uge => x >= y,
                                };
                                Some(InstKind::Iconst(i64::from(res)))
                            }
                            _ => None,
                        },
                        InstKind::Cast { op, arg } => {
                            let at = f.value_type(*arg);
                            match op {
                                CastOp::Sext => consts.get(arg).map(|&x| InstKind::Iconst(wrap(i128::from(wrap(i128::from(x), at)), rty))),
                                CastOp::Zext => consts.get(arg).map(|&x| InstKind::Iconst(wrap(i128::from(zext_bits(x, at)), rty))),
                                CastOp::Trunc => consts.get(arg).map(|&x| InstKind::Iconst(wrap(i128::from(x), rty))),
                                CastOp::Sitofp => consts.get(arg).map(|&x| {
                                    let v = wrap(i128::from(x), at);
                                    InstKind::Fconst(if rty == Type::F32 { f64::from(v as f32) } else { v as f64 })
                                }),
                                CastOp::Uitofp => consts.get(arg).map(|&x| {
                                    let v = zext_bits(x, at);
                                    InstKind::Fconst(if rty == Type::F32 { f64::from(v as f32) } else { v as f64 })
                                }),
                                CastOp::Fpromote | CastOp::Fdemote => fconsts.get(arg).map(|&x| InstKind::Fconst(round(x, rty))),
                                _ => None,
                            }
                        }
                        InstKind::Select { cond, then, els } => consts.get(cond).map(|&c| if c & 1 != 0 { *then } else { *els }).and_then(|v| {
                            if !replace.contains_key(&r) {
                                replace.insert(r, v);
                                progress = true;
                                changed = true;
                            }
                            None
                        }),
                        InstKind::FloatBinary { op, lhs, rhs } => match (fconsts.get(lhs), fconsts.get(rhs)) {
                            (Some(&x), Some(&y)) => {
                                let v = match op {
                                    frc_ir::FloatBinOp::Fadd => x + y,
                                    frc_ir::FloatBinOp::Fsub => x - y,
                                    frc_ir::FloatBinOp::Fmul => x * y,
                                    frc_ir::FloatBinOp::Fdiv => x / y,
                                };
                                Some(InstKind::Fconst(round(v, rty)))
                            }
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(new_kind) = fold {
                        if new_kind != kind {
                            match &new_kind {
                                InstKind::Iconst(v) => {
                                    consts.insert(r, *v);
                                }
                                InstKind::Fconst(v) => {
                                    fconsts.insert(r, *v);
                                }
                                _ => {}
                            }
                            f.inst_mut(i).kind = new_kind;
                            changed = true;
                            progress = true;
                        }
                    }
                }
            }
            if !progress {
                break;
            }
        }
        replace_uses(f, &replace);
        changed
    }
}

fn round(v: f64, ty: Type) -> f64 {
    if ty == Type::F32 {
        f64::from(v as f32)
    } else {
        v
    }
}

pub(crate) fn fold_int_binary(op: IntBinOp, x: i64, y: i64, ty: Type) -> Option<i64> {
    let (sx, sy) = (i128::from(wrap(i128::from(x), ty)), i128::from(wrap(i128::from(y), ty)));
    let (ux, uy) = (i128::from(zext_bits(x, ty)), i128::from(zext_bits(y, ty)));
    let bits = i128::from(ty.bits());
    let r: i128 = match op {
        IntBinOp::Add => sx + sy,
        IntBinOp::Sub => sx - sy,
        IntBinOp::Mul => sx * sy,
        // The operands are i64 (the verifier): their product fits in u128.
        IntBinOp::Umulhi => ((ux as u128 * uy as u128) >> 64) as i128,
        IntBinOp::Sdiv => {
            if sy == 0 || (sx == i128::from(i64::MIN) && sy == -1 && bits == 64) {
                return None;
            }
            sx / sy
        }
        IntBinOp::Udiv => {
            if uy == 0 {
                return None;
            }
            ux / uy
        }
        IntBinOp::Srem => {
            if sy == 0 {
                return None;
            }
            sx % sy
        }
        IntBinOp::Urem => {
            if uy == 0 {
                return None;
            }
            ux % uy
        }
        IntBinOp::And => sx & sy,
        IntBinOp::Or => sx | sy,
        IntBinOp::Xor => sx ^ sy,
        IntBinOp::Shl => {
            if uy >= bits {
                return None; // undefined in C; leave to the backend
            }
            ux << uy
        }
        IntBinOp::Sshr => {
            if uy >= bits {
                return None;
            }
            sx >> uy
        }
        IntBinOp::Ushr => {
            if uy >= bits {
                return None;
            }
            ux >> uy
        }
        // Every count is defined: modulo the width.
        IntBinOp::Rotl | IntBinOp::Rotr => {
            let n = if op == IntBinOp::Rotl { uy % bits } else { (bits - uy % bits) % bits };
            if n == 0 {
                ux
            } else {
                (ux << n) | (ux >> (bits - n))
            }
        }
        // Vectors only (the verifier rejects it on scalars).
        IntBinOp::UsubSat => return None,
    };
    Some(wrap(r, ty))
}

// ---------------------------------------------------------------------------
// Dead code elimination

/// Removes pure instructions whose results are never used, and calls of
/// `const` / `pure` functions (G5, docs/COMPAT_AUDIT.md §24) whose results
/// are never used.
#[derive(Debug, Default)]
pub struct Dce;

impl FunctionPass for Dce {
    fn name(&self) -> &'static str {
        "dce"
    }

    fn run(&self, f: &mut Function, m: &Module) -> bool {
        let mut changed = false;
        // A call without effect on memory (`const`, `pure`) and that
        // returns: removable as a pure instruction.
        let removable = |k: &InstKind| match k {
            InstKind::Call { callee, .. } => m.functions.get(callee.index()).is_some_and(|g| g.sym.effect != frc_ir::CallEffect::Any && !g.sym.noreturn),
            k => k.is_pure(),
        };
        loop {
            let mut uses = vec![0u32; f.values.len()];
            for &b in &f.layout {
                for &i in &f.block(b).insts {
                    for v in f.inst(i).kind.operands() {
                        uses[v.index()] += 1;
                    }
                }
                if let Some(t) = f.terminator(b) {
                    for v in t.operands() {
                        uses[v.index()] += 1;
                    }
                }
            }
            let mut removed = false;
            for bi in 0..f.layout.len() {
                let b = f.layout[bi];
                let before = f.block(b).insts.len();
                let insts: Vec<_> = f.block(b).insts.clone();
                let kept: Vec<_> = insts
                    .into_iter()
                    .filter(|&i| {
                        let d = f.inst(i);
                        match d.result {
                            Some(r) => uses[r.index()] > 0 || !removable(&d.kind),
                            None => true,
                        }
                    })
                    .collect();
                if kept.len() != before {
                    removed = true;
                    f.block_mut(b).insts = kept;
                }
            }
            if !removed {
                break;
            }
            changed = true;
        }
        changed | remove_unused_slots(f)
    }
}

// ---------------------------------------------------------------------------
// CFG simplification

/// Resolves constant conditional branches, merges blocks with a single
/// predecessor into that predecessor, and removes unreachable blocks.
#[derive(Debug, Default)]
pub struct SimplifyCfg;

impl FunctionPass for SimplifyCfg {
    fn name(&self) -> &'static str {
        "simplify-cfg"
    }

    fn run(&self, f: &mut Function, _m: &Module) -> bool {
        let mut changed = false;
        // 1. condbr on constant / same targets → br.
        let consts: HashMap<Value, i64> = f
            .layout
            .iter()
            .flat_map(|b| f.block(*b).insts.iter())
            .filter_map(|&i| match (f.inst(i).kind.clone(), f.inst(i).result) {
                (InstKind::Iconst(v), Some(r)) => Some((r, v)),
                _ => None,
            })
            .collect();
        for bi in 0..f.layout.len() {
            let b = f.layout[bi];
            let new_term = match f.terminator(b) {
                Some(Terminator::CondBr { cond, then, then_args, els, els_args }) => {
                    if let Some(&c) = consts.get(cond) {
                        if c & 1 != 0 {
                            Some(Terminator::Br { target: *then, args: then_args.clone() })
                        } else {
                            Some(Terminator::Br { target: *els, args: els_args.clone() })
                        }
                    } else if then == els && then_args == els_args {
                        Some(Terminator::Br { target: *then, args: then_args.clone() })
                    } else {
                        None
                    }
                }
                Some(Terminator::Switch { value, default, cases }) => {
                    if let Some(&c) = consts.get(value) {
                        let t = f.value_type(*value);
                        let cv = zext_bits(c, t);
                        let target = cases.iter().find(|(k, _)| zext_bits(*k, t) == cv).map_or(*default, |(_, b)| *b);
                        Some(Terminator::Br { target, args: vec![] })
                    } else if cases.is_empty() {
                        Some(Terminator::Br { target: *default, args: vec![] })
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(t) = new_term {
                f.set_terminator(b, t);
                changed = true;
            }
        }
        // 2. Remove unreachable blocks.
        if remove_unreachable_blocks(f) > 0 {
            changed = true;
        }
        // 3. Thread jumps through empty forwarding blocks:
        //    `f: br t(args)` with no params and no instructions.
        if thread_empty_blocks(f) {
            changed = true;
            if remove_unreachable_blocks(f) > 0 {
                changed = true;
            }
        }
        // 4. Merge `a: ...; br b` into `a` when b has exactly one predecessor
        //    (and is not the entry). Predecessor lists are kept up to date
        //    incrementally, so this is linear in the number of blocks.
        let mut preds = predecessors(f);
        let entry = f.entry();
        let mut removed = vec![false; f.blocks.len()];
        for bi in 0..f.layout.len() {
            let a = f.layout[bi];
            if removed[a.index()] {
                continue;
            }
            loop {
                let Some(Terminator::Br { target: b, args }) = f.terminator(a).cloned() else { break };
                if b == a || Some(b) == entry || preds[b.index()].len() != 1 || removed[b.index()] {
                    break;
                }
                let params = f.block(b).params.clone();
                let map: HashMap<Value, Value> = params.iter().copied().zip(args.iter().copied()).collect();
                replace_uses(f, &map);
                let b_insts = std::mem::take(&mut f.block_mut(b).insts);
                let b_term = f.block_mut(b).term.take();
                f.block_mut(b).params.clear();
                if let Some(t) = &b_term {
                    for s in t.successors() {
                        for p in &mut preds[s.index()] {
                            if *p == b {
                                *p = a;
                            }
                        }
                    }
                }
                let ab = f.block_mut(a);
                ab.insts.extend(b_insts);
                ab.term = b_term;
                removed[b.index()] = true;
                changed = true;
            }
        }
        f.layout.retain(|b| !removed[b.index()]);
        changed
    }
}

/// Redirect edges into empty forwarding blocks straight to their target.
fn thread_empty_blocks(f: &mut Function) -> bool {
    let entry = f.entry();
    let mut forward: HashMap<Block, (Block, Vec<Value>)> = HashMap::new();
    for &b in &f.layout {
        let bd = f.block(b);
        if Some(b) == entry || !bd.params.is_empty() || !bd.insts.is_empty() {
            continue;
        }
        if let Some(Terminator::Br { target, args }) = &bd.term {
            if *target != b {
                forward.insert(b, (*target, args.clone()));
            }
        }
    }
    if forward.is_empty() {
        return false;
    }
    // Resolve chains (bounded to avoid cycles of empty blocks).
    let resolve = |b: Block, args: &[Value]| -> Option<(Block, Vec<Value>)> {
        let mut cur = (b, args.to_vec());
        let mut steps = 0;
        let mut moved = false;
        while let Some((t, a)) = forward.get(&cur.0) {
            // Only thread through a forwarding block when we do not pass
            // arguments into it (it has no params, so args are empty).
            if !cur.1.is_empty() || steps > 64 {
                break;
            }
            cur = (*t, a.clone());
            steps += 1;
            moved = true;
        }
        moved.then_some(cur)
    };
    let mut changed = false;
    for b in f.layout.clone() {
        let Some(term) = f.terminator(b).cloned() else { continue };
        let new = match term {
            Terminator::Br { target, args } => resolve(target, &args).map(|(t, a)| Terminator::Br { target: t, args: a }),
            Terminator::CondBr { cond, then, then_args, els, els_args } => {
                let nt = resolve(then, &then_args);
                let ne = resolve(els, &els_args);
                if nt.is_none() && ne.is_none() {
                    None
                } else {
                    let (then, then_args) = nt.unwrap_or((then, then_args));
                    let (els, els_args) = ne.unwrap_or((els, els_args));
                    Some(Terminator::CondBr { cond, then, then_args, els, els_args })
                }
            }
            Terminator::Switch { value, default, cases } => {
                // Switch edges carry no arguments: only thread to targets
                // reached with no arguments.
                let fwd = |t: Block| match resolve(t, &[]) {
                    Some((nt, a)) if a.is_empty() => Some(nt),
                    _ => None,
                };
                let nd = fwd(default);
                let ncases: Vec<(i64, Block)> = cases.iter().map(|(k, t)| (*k, fwd(*t).unwrap_or(*t))).collect();
                if nd.is_none() && ncases == cases {
                    None
                } else {
                    Some(Terminator::Switch { value, default: nd.unwrap_or(default), cases: ncases })
                }
            }
            _ => None,
        };
        if let Some(t) = new {
            f.set_terminator(b, t);
            changed = true;
        }
    }
    changed
}

/// Convenience for tests: run a single pass once.
pub fn run_once(p: &dyn FunctionPass, f: &mut Function, m: &Module) -> bool {
    p.run(f, m)
}

#[allow(dead_code)]
fn _unused(_: Block) {}

#[cfg(test)]
mod tests {
    use super::*;
    use frc_ir::{Linkage, Signature};

    fn module() -> Module {
        Module::new("t")
    }

    #[test]
    fn folds_constants_and_cleans_up() {
        let mut m = module();
        let fr = m.declare_function("f", Signature::new(vec![], Some(Type::I32), false), Linkage::Export);
        {
            let f = m.func_mut(fr);
            let e = f.create_block();
            let a = f.ins(e).iconst(Type::I32, 6);
            let b = f.ins(e).iconst(Type::I32, 7);
            let c = f.ins(e).int_binary(IntBinOp::Mul, a, b);
            let z = f.ins(e).iconst(Type::I32, 0);
            let d = f.ins(e).int_binary(IntBinOp::Add, c, z);
            let cmp = f.ins(e).icmp(IntCC::Sgt, d, z);
            let t = f.create_block();
            let el = f.create_block();
            f.ins(e).condbr(cmp, t, vec![], el, vec![]);
            f.ins(t).ret(Some(d));
            let neg = f.ins(el).ineg(d);
            f.ins(el).ret(Some(neg));
        }
        let pm = {
            let mut pm = crate::PassManager::for_level(crate::OptLevel::O2);
            pm.verify = true;
            pm
        };
        let stats = pm.run(&mut m);
        let f = m.func(fr);
        let s = {
            let mut s = String::new();
            frc_ir::printer::print_function(&mut s, f, &m);
            s
        };
        assert_eq!(f.layout.len(), 1, "{s}");
        assert!(s.contains("iconst.i32 42"), "{s}");
        assert!(!s.contains("mul"), "{s}");
        assert!(!s.contains("condbr"), "{s}");
        assert!(stats.instructions_after < stats.instructions_before);
    }

    #[test]
    fn wrap_semantics() {
        assert_eq!(wrap(0x1_0000_0000, Type::I32), 0);
        assert_eq!(wrap(0xFFFF_FFFF, Type::I32), -1);
        assert_eq!(wrap(200, Type::I8), -56);
        assert_eq!(fold_int_binary(IntBinOp::Udiv, -1, 2, Type::I32), Some(0x7FFF_FFFF));
        assert_eq!(fold_int_binary(IntBinOp::Sdiv, -7, 2, Type::I32), Some(-3));
        assert_eq!(fold_int_binary(IntBinOp::Sdiv, 1, 0, Type::I32), None);
        assert_eq!(fold_int_binary(IntBinOp::Ushr, -1, 28, Type::I32), Some(0xF));
        assert_eq!(fold_int_binary(IntBinOp::Sshr, -16, 2, Type::I32), Some(-4));
        assert_eq!(fold_int_binary(IntBinOp::Shl, 1, 31, Type::I32), Some(i64::from(i32::MIN)));
    }

    /// Rotates fold for every count, taken modulo the width (audit R1),
    /// as Rust's `rotate_left`/`rotate_right` compute them.
    #[test]
    fn rotates_fold_for_every_count() {
        let xs: [i64; 5] = [0x0123_4567_89ab_cdef, -2, 1, 0x80, -0x7654_3210_fedc_ba99];
        let counts: Vec<i64> = (-70..140).collect();
        for &x in &xs {
            for &n in &counts {
                let r = |op, ty| fold_int_binary(op, wrap(i128::from(x), ty), wrap(i128::from(n), ty), ty);
                let k8 = (n as u8) as u32;
                let k16 = (n as u16) as u32;
                let k32 = n as u32;
                let k64 = ((n as u64) % 64) as u32;
                assert_eq!(r(IntBinOp::Rotl, Type::I8), Some(i64::from((x as u8).rotate_left(k8 % 8) as i8)), "rotl.i8 {x} {n}");
                assert_eq!(r(IntBinOp::Rotr, Type::I8), Some(i64::from((x as u8).rotate_right(k8 % 8) as i8)), "rotr.i8 {x} {n}");
                assert_eq!(r(IntBinOp::Rotl, Type::I16), Some(i64::from((x as u16).rotate_left(k16 % 16) as i16)), "rotl.i16 {x} {n}");
                assert_eq!(r(IntBinOp::Rotr, Type::I16), Some(i64::from((x as u16).rotate_right(k16 % 16) as i16)), "rotr.i16 {x} {n}");
                assert_eq!(r(IntBinOp::Rotl, Type::I32), Some(i64::from((x as u32).rotate_left(k32 % 32) as i32)), "rotl.i32 {x} {n}");
                assert_eq!(r(IntBinOp::Rotr, Type::I32), Some(i64::from((x as u32).rotate_right(k32 % 32) as i32)), "rotr.i32 {x} {n}");
                assert_eq!(r(IntBinOp::Rotl, Type::I64), Some((x as u64).rotate_left(k64) as i64), "rotl.i64 {x} {n}");
                assert_eq!(r(IntBinOp::Rotr, Type::I64), Some((x as u64).rotate_right(k64) as i64), "rotr.i64 {x} {n}");
            }
        }
    }

    #[test]
    fn dce_keeps_side_effects() {
        let mut m = module();
        let fr = m.declare_function("f", Signature::new(vec![Type::Ptr], None, false), Linkage::Export);
        let f = m.func_mut(fr);
        let e = f.create_block();
        let p = f.append_block_param(e, Type::Ptr);
        let a = f.ins(e).iconst(Type::I32, 1);
        let _unused = f.ins(e).iconst(Type::I32, 2);
        let _unused_load = f.ins(e).load(Type::I32, p, 0);
        f.ins(e).store(a, p, 0);
        f.ins(e).ret(None);
        let changed = Dce.run(f, &module());
        assert!(changed);
        assert_eq!(f.block(e).insts.len(), 2); // iconst 1 + store
    }

    /// G11: an `asm` whose result nothing uses (an `asm goto` whose ways
    /// out all reach one place) is kept by DCE and by the -O2 pipeline.
    #[test]
    fn asm_with_an_unused_result_is_kept() {
        let text = "module \"t\"\nfunc export @f() {\nbb0:\n  v0 = asm.i32 \"jmp %l0\" [] () clobber(gpr 0x0000, xmm 0x0000, memory, cc) labels 1\n  ret\n}\n";
        let has_asm = |f: &frc_ir::Function| f.layout.iter().flat_map(|&b| f.block(b).insts.iter()).any(|&i| matches!(f.inst(i).kind, frc_ir::InstKind::Asm(_)));
        let mut m = frc_ir::parser::parse_module(text).unwrap_or_else(|e| panic!("{e}"));
        assert!(has_asm(&m.functions[0]));
        Dce.run(&mut m.functions[0], &module());
        assert!(has_asm(&m.functions[0]), "DCE removed the asm");
        let mut m = frc_ir::parser::parse_module(text).unwrap();
        let mut pm = crate::PassManager::for_level(crate::OptLevel::O2);
        pm.verify = true;
        pm.run(&mut m);
        assert!(has_asm(&m.functions[0]), "-O2 removed the asm");
    }

    /// G11: CSE's flow across blocks forgets what an `asm` may write. A
    /// load before the asm must not stand for a load of the same memory in
    /// a later block (without the asm it does: the flow is exercised).
    #[test]
    fn cse_flow_forgets_memory_across_an_asm() {
        let text = |asm: &str| {
            format!(
                "module \"t\"\nglobal export @g size 4 align 4 = zero  ; g0\n\nfunc export @f(i1) -> i32 {{\nbb0(v0: i1):\n  v1 = global_addr.ptr @g\n  v2 = load.i32 v1+0\n{asm}  condbr v0, bb1, bb2\nbb1:\n  v3 = load.i32 v1+0\n  v4 = add.i32 v2, v3\n  ret v4\nbb2:\n  ret v2\n}}\n"
            )
        };
        let loads = |asm: &str| {
            let mut m = frc_ir::parser::parse_module(&text(asm)).unwrap_or_else(|e| panic!("{e}"));
            let snapshot = m.clone();
            Cse.run(&mut m.functions[0], &snapshot);
            let errs = frc_ir_verifier::verify_function(&m.functions[0], &snapshot);
            assert!(errs.is_empty(), "{errs:?}");
            let f = &m.functions[0];
            f.layout.iter().flat_map(|&b| f.block(b).insts.iter()).filter(|&&i| matches!(f.inst(i).kind, frc_ir::InstKind::Load { .. })).count()
        };
        assert_eq!(loads(""), 1, "without an asm the second load is replaced");
        assert_eq!(loads("  asm basic \"movl $7, g(%rip)\" [] () clobber(gpr 0x0000, xmm 0x0000, memory) labels 0\n"), 2, "the load after the asm was replaced");
    }

    #[test]
    fn merges_blocks_with_params() {
        let mut m = module();
        let fr = m.declare_function("f", Signature::new(vec![Type::I32], Some(Type::I32), false), Linkage::Export);
        let f = m.func_mut(fr);
        let e = f.create_block();
        let x = f.append_block_param(e, Type::I32);
        let j = f.create_block();
        let p = f.append_block_param(j, Type::I32);
        f.ins(e).br(j, vec![x]);
        let one = f.ins(j).iconst(Type::I32, 1);
        let r = f.ins(j).int_binary(IntBinOp::Add, p, one);
        f.ins(j).ret(Some(r));
        assert!(SimplifyCfg.run(f, &module()));
        assert_eq!(f.layout.len(), 1);
        let errs = frc_ir_verifier::verify_function(f, &module());
        assert!(errs.is_empty(), "{errs:?}");
        // The add now uses the entry param directly.
        let add = f.block(e).insts.iter().find(|&&i| matches!(f.inst(i).kind, InstKind::IntBinary { .. })).unwrap();
        assert_eq!(f.inst(*add).kind.operands().next(), Some(x));
    }
}

/// Drops the type-based alias information of every function
/// (`FRCC_DISABLE_PASSES=tbaa`, the equivalent of `-fno-strict-aliasing`).
#[derive(Debug, Default)]
pub struct DropTypedAccesses;

impl crate::ModulePass for DropTypedAccesses {
    fn name(&self) -> &'static str {
        "drop-tbaa"
    }

    fn run(&self, m: &mut frc_ir::Module, _level: crate::OptLevel) -> crate::ModuleChange {
        let mut changed = false;
        for f in &mut m.functions {
            changed |= !f.typed_accesses.is_empty();
            f.typed_accesses.clear();
        }
        crate::ModuleChange { changed, functions: Vec::new() }
    }
}

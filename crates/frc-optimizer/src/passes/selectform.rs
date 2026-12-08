//! Small conditional diamonds and triangles as `select`.
//!
//! ```text
//!   H: ...; condbr c, T, F            H: ...; <T's insts>; <F's insts>
//!   T: <insts>; br J(a ...)      =>      s = select c, a, b ...
//!   F: <insts>; br J(b ...)              br J(s ...)
//! ```
//!
//! (also with `T` or `F` absent: an edge of the `condbr` straight to `J`
//! with its arguments). The arms' instructions then run whatever `c` is,
//! so they must be safe and cheap to run when their arm would not: at most
//! [`MAX_ARM`] of them per arm, none that can trap, read or write memory,
//! call, or divide (floats too: a division costs more than the branch it
//! saves). Their results are used only through the join's arguments,
//! which the selects choose by `c`, so a value computed for the arm not
//! taken is never observed.
//!
//! Only integer and pointer values are selected: both backends turn those
//! into `cmov` (a float select is a branch again in franker-native, and a
//! blend that costs more than it saves in Cranelift). A branch whose
//! direction the processor would mispredict often (data-dependent `max`,
//! `clamp`, `abs`, …) then costs nothing; one it predicts well costs a
//! `cmov` (one cycle) and the arms' instructions.

use crate::FunctionPass;
use frc_ir::{Block, FloatBinOp, Function, InstKind, Module, Terminator, Value, ValueDef};
use std::collections::HashMap;

/// Instructions of an arm at most (constants not counted).
const MAX_ARM: usize = 2;
/// Selects per conversion at most.
const MAX_SELECTS: usize = 2;

#[derive(Debug, Default)]
pub struct SelectForm;

impl FunctionPass for SelectForm {
    fn name(&self) -> &'static str {
        "select-form"
    }

    fn run(&self, f: &mut Function, _m: &Module) -> bool {
        if f.is_declaration() {
            return false;
        }
        // Sweeps over the blocks until nothing changes (an inner diamond
        // made straight makes its outer arm convertible). A conversion
        // changes only the predecessors of its join, which has parameters
        // and so is never taken for an arm block: the list stays right
        // for the rest of a sweep.
        let mut changed = false;
        loop {
            let preds = predecessors(f);
            let uses = use_counts(f);
            let mut any = false;
            for h in f.layout.clone() {
                // (A block removed earlier in the sweep has no terminator:
                // `plan` declines it.)
                if let Some(p) = plan(f, h, &preds) {
                    apply(f, h, p, &uses);
                    any = true;
                }
            }
            if !any {
                return changed;
            }
            changed = true;
        }
    }
}

fn predecessors(f: &Function) -> HashMap<Block, Vec<Block>> {
    let mut preds: HashMap<Block, Vec<Block>> = HashMap::new();
    for &b in &f.layout {
        if let Some(t) = f.terminator(b) {
            for s in t.successors() {
                preds.entry(s).or_default().push(b);
            }
        }
    }
    preds
}

/// Can `i` run when its block would not (and is it cheap)?
fn speculatable(f: &Function, kind: &InstKind, result: Option<Value>) -> bool {
    if result.is_some_and(|r| f.value_type(r).is_vector()) {
        return false;
    }
    match kind {
        InstKind::IntBinary { op, .. } => !op.can_trap(),
        InstKind::FloatBinary { op, .. } => *op != FloatBinOp::Fdiv,
        InstKind::Iconst(_)
        | InstKind::Fconst(_)
        | InstKind::Ineg(_)
        | InstKind::Bnot(_)
        | InstKind::Fneg(_)
        | InstKind::Icmp { .. }
        | InstKind::Fcmp { .. }
        | InstKind::Cast { .. }
        | InstKind::Select { .. }
        | InstKind::PtrAdd { .. }
        | InstKind::StackAddr(_)
        | InstKind::GlobalAddr(_)
        | InstKind::FuncAddr(_) => true,
        _ => false,
    }
}

/// One side of the condition: the block whose instructions are hoisted
/// (none for an edge straight to the join), the join, the join's arguments.
struct Arm {
    block: Option<Block>,
    join: Block,
    args: Vec<Value>,
}

fn arm(f: &Function, h: Block, target: Block, args: &[Value], preds: &HashMap<Block, Vec<Block>>) -> Option<Arm> {
    if !f.block(target).params.is_empty() {
        return Some(Arm { block: None, join: target, args: args.to_vec() });
    }
    if target == h || preds.get(&target).map(Vec::as_slice) != Some(&[h]) {
        return None;
    }
    let Some(Terminator::Br { target: join, args: jargs }) = f.terminator(target) else { return None };
    let insts = &f.block(target).insts;
    let counted = insts.iter().filter(|&&i| !matches!(f.inst(i).kind, InstKind::Iconst(_) | InstKind::Fconst(_))).count();
    if counted > MAX_ARM || !insts.iter().all(|&i| speculatable(f, &f.inst(i).kind, f.inst(i).result)) {
        return None;
    }
    Some(Arm { block: Some(target), join: *join, args: jargs.clone() })
}

struct Plan {
    cond: Value,
    then: Arm,
    els: Arm,
}

fn plan(f: &Function, h: Block, preds: &HashMap<Block, Vec<Block>>) -> Option<Plan> {
    let Some(Terminator::CondBr { cond, then, then_args, els, els_args }) = f.terminator(h) else { return None };
    let t = arm(f, h, *then, then_args, preds)?;
    let e = arm(f, h, *els, els_args, preds)?;
    if t.join != e.join || t.join == h || (t.block.is_none() && e.block.is_none() && then != els) {
        return None;
    }
    if t.block.is_some() && t.block == e.block {
        return None;
    }
    let params = &f.block(t.join).params;
    if params.is_empty() || t.args.len() != params.len() || e.args.len() != params.len() {
        return None;
    }
    let mut selects = 0;
    for (k, &p) in params.iter().enumerate() {
        if t.args[k] == e.args[k] {
            continue;
        }
        let ty = f.value_type(p);
        if !(ty.is_int() || ty.is_ptr()) {
            return None;
        }
        selects += 1;
    }
    (selects > 0 && selects <= MAX_SELECTS).then_some(Plan { cond: *cond, then: t, els: e })
}

/// Uses of every value (a conversion only adds uses of its own condition).
fn use_counts(f: &Function) -> HashMap<Value, usize> {
    let mut n: HashMap<Value, usize> = HashMap::new();
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            for v in f.inst(i).kind.operands() {
                *n.entry(v).or_default() += 1;
            }
        }
        if let Some(t) = f.terminator(b) {
            for v in t.operands() {
                *n.entry(v).or_default() += 1;
            }
        }
    }
    n
}

fn apply(f: &mut Function, h: Block, p: Plan, uses: &HashMap<Value, usize>) {
    for arm in [&p.then, &p.els] {
        if let Some(b) = arm.block {
            let insts = std::mem::take(&mut f.block_mut(b).insts);
            f.block_mut(h).insts.extend(insts);
            f.block_mut(b).term = None;
            f.remove_from_layout(b);
        }
    }
    let mut args = Vec::with_capacity(p.then.args.len());
    let mut made = Vec::new();
    for (&a, &b) in p.then.args.iter().zip(&p.els.args) {
        args.push(if a == b {
            a
        } else {
            let s = f.ins(h).select(p.cond, a, b);
            made.push(s);
            s
        });
    }
    f.set_terminator(h, Terminator::Br { target: p.then.join, args });
    // A compare that only decided the branch goes right before its single
    // select, where code generators fuse the two (`cmp; cmovcc`); the arms'
    // instructions hoisted in between would otherwise separate them.
    // (The branch was its only use before: now the select is.)
    if let ([_], ValueDef::Inst(ci)) = (made.as_slice(), f.value_def(p.cond)) {
        let only_use = uses.get(&p.cond) == Some(&1);
        let insts = &f.block(h).insts;
        if only_use && matches!(f.inst(ci).kind, InstKind::Icmp { .. }) && insts.contains(&ci) {
            let insts = &mut f.block_mut(h).insts;
            insts.retain(|&i| i != ci);
            let at = insts.len() - 1;
            insts.insert(at, ci);
        }
    }
}

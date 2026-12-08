//! Calls of standard library functions the processor computes directly.
//!
//! `sqrt(x)` and `sqrtf(x)` — declared, not defined in the module, with
//! the standard prototype (the names are reserved by C11 7.1.3 for the
//! library's functions with external linkage) — become
//!
//! ```text
//!   s = fsqrt x
//!   c = fcmp ne s, s          ; NaN: x < 0 or x is a NaN
//!   condbr c, SLOW, JOIN(s)
//! SLOW:
//!   r = call @sqrt(x)         ; sets errno to EDOM for x < 0
//!   br JOIN(r)
//! JOIN(v): ... the rest of the block, with v for the call's result
//! ```
//!
//! The square root instruction is correctly rounded (IEEE 754), as the
//! library's `sqrt` must be, and gives the same NaN for a negative operand;
//! only then is the library called, so `errno` is set exactly as before
//! (this is what gcc does without `-fno-math-errno`). A call in a loop no
//! longer forces every live floating-point value to memory around it (SysV
//! has no callee-saved XMM register).

use crate::passes::replace_uses;
use crate::FunctionPass;
use frc_ir::{Block, FloatCC, Function, Inst, InstKind, Module, Terminator, Type, ValueDef};
use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct Builtins;

impl FunctionPass for Builtins {
    fn name(&self) -> &'static str {
        "builtins"
    }

    fn run(&self, f: &mut Function, m: &Module) -> bool {
        if f.is_declaration() {
            return false;
        }
        let mut changed = false;
        while let Some((b, i)) = find(f, m) {
            split(f, b, i);
            changed = true;
        }
        changed
    }
}

/// The type of the square-root function `callee` computes, if it is one.
fn sqrt_type(m: &Module, callee: frc_ir::FuncRef) -> Option<Type> {
    let g = m.func(callee);
    let t = match g.name.as_str() {
        "sqrt" => Type::F64,
        "sqrtf" => Type::F32,
        _ => return None,
    };
    (g.is_declaration() && !g.sig.variadic && g.sig.params == [t] && g.sig.ret == Some(t) && g.sig.ret2.is_none()).then_some(t)
}

/// A call to rewrite: not one already on the slow path of a rewritten call
/// (its block's only predecessor tests `fsqrt` of the same operand).
fn find(f: &Function, m: &Module) -> Option<(Block, Inst)> {
    let mut preds: HashMap<Block, Vec<Block>> = HashMap::new();
    for &b in &f.layout {
        if let Some(t) = f.terminator(b) {
            for s in t.successors() {
                preds.entry(s).or_default().push(b);
            }
        }
    }
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            let InstKind::Call { callee, ref args } = f.inst(i).kind else { continue };
            if args.len() != 1 || f.inst(i).result.is_none() || sqrt_type(m, callee).is_none() {
                continue;
            }
            if !guarded(f, preds.get(&b).map(Vec::as_slice).unwrap_or(&[]), args[0]) {
                return Some((b, i));
            }
        }
    }
    None
}

fn guarded(f: &Function, preds: &[Block], x: frc_ir::Value) -> bool {
    let [p] = preds else { return false };
    let Some(Terminator::CondBr { cond, .. }) = f.terminator(*p) else { return false };
    let def = |v| match f.value_def(v) {
        ValueDef::Inst(i) => Some(f.inst(i).kind.clone()),
        ValueDef::Param(..) => None,
    };
    let Some(InstKind::Fcmp { cc: FloatCC::Ne, lhs, rhs }) = def(*cond) else { return false };
    lhs == rhs && def(lhs) == Some(InstKind::Fsqrt(x))
}

fn split(f: &mut Function, b: Block, call: Inst) {
    let InstKind::Call { ref args, .. } = f.inst(call).kind else { unreachable!("a call") };
    let x = args[0];
    let r = f.inst(call).result.expect("result");
    let t = f.value_type(r);
    debug_assert_eq!(t, f.value_type(x));
    let pos = f.block(b).insts.iter().position(|&i| i == call).expect("in its block");
    let slow = f.create_detached_block();
    let join = f.create_detached_block();
    let v = f.append_block_param(join, t);
    // The rest of the block moves to JOIN.
    let rest = f.block_mut(b).insts.split_off(pos + 1);
    f.block_mut(b).insts.pop();
    f.block_mut(join).insts = rest;
    let term = f.block_mut(b).term.take().expect("terminator");
    f.set_terminator(join, term);
    // Uses of the call's result read JOIN's parameter.
    replace_uses(f, &HashMap::from([(r, v)]));
    let s = f.ins(b).fsqrt(x);
    let c = f.ins(b).fcmp(FloatCC::Ne, s, s);
    f.set_terminator(b, Terminator::CondBr { cond: c, then: slow, then_args: vec![], els: join, els_args: vec![s] });
    f.block_mut(slow).insts.push(call);
    f.set_terminator(slow, Terminator::Br { target: join, args: vec![r] });
    // JOIN falls out of B; the slow path goes last.
    let at = f.layout.iter().position(|&x| x == b).expect("in layout");
    f.layout.insert(at + 1, join);
    f.layout.push(slow);
}

//! Remove block parameters whose values are never used (other than being
//! passed around between dead parameters), together with their arguments.

use crate::FunctionPass;
use frc_ir::{Block, Function, Module, Terminator, Value};
use std::collections::HashSet;

#[derive(Debug, Default)]
pub struct DeadParams;

impl FunctionPass for DeadParams {
    fn name(&self) -> &'static str {
        "dead-params"
    }

    fn run(&self, f: &mut Function, _m: &Module) -> bool {
        let Some(entry) = f.entry() else { return false };
        // Branch edges: (target, args).
        let mut edges: Vec<(Block, Vec<Value>)> = Vec::new();
        let mut live: HashSet<Value> = HashSet::new();
        for &b in &f.layout {
            for &i in &f.block(b).insts {
                live.extend(f.inst(i).kind.operands());
            }
            match f.terminator(b) {
                Some(Terminator::Br { target, args }) => edges.push((*target, args.clone())),
                Some(Terminator::CondBr { cond, then, then_args, els, els_args }) => {
                    live.insert(*cond);
                    edges.push((*then, then_args.clone()));
                    edges.push((*els, els_args.clone()));
                }
                Some(Terminator::Switch { value, .. }) => {
                    live.insert(*value);
                }
                // Returned values (one or two) are live.
                Some(t @ (Terminator::Ret(_) | Terminator::Ret2(..))) => live.extend(t.operands()),
                Some(Terminator::Unreachable | Terminator::Trap) | None => {}
            }
        }
        // Propagate: an argument is live if the parameter it feeds is live.
        let mut changed = true;
        while changed {
            changed = false;
            for (target, args) in &edges {
                for (p, a) in f.block(*target).params.iter().zip(args) {
                    if live.contains(p) && live.insert(*a) {
                        changed = true;
                    }
                }
            }
        }
        let mut removed_any = false;
        let layout = f.layout.clone();
        let mut dead_idx: Vec<Vec<usize>> = vec![Vec::new(); f.blocks.len()];
        for &b in &layout {
            if b == entry {
                continue;
            }
            for (i, p) in f.block(b).params.iter().enumerate() {
                if !live.contains(p) {
                    dead_idx[b.index()].push(i);
                }
            }
        }
        let strip = |args: &mut Vec<Value>, dead: &[usize]| {
            for &i in dead.iter().rev() {
                if i < args.len() {
                    args.remove(i);
                }
            }
        };
        for &b in &layout {
            if let Some(t) = f.block_mut(b).term.as_mut() {
                match t {
                    Terminator::Br { target, args } => strip(args, &dead_idx[target.index()]),
                    Terminator::CondBr { then, then_args, els, els_args, .. } => {
                        strip(then_args, &dead_idx[then.index()]);
                        strip(els_args, &dead_idx[els.index()]);
                    }
                    _ => {}
                }
            }
        }
        for &b in &layout {
            let dead = &dead_idx[b.index()];
            if dead.is_empty() {
                continue;
            }
            removed_any = true;
            let params = &mut f.blocks[b.index()].params;
            for &i in dead.iter().rev() {
                params.remove(i);
            }
            // Renumber parameter definitions.
            let params = f.blocks[b.index()].params.clone();
            for (i, p) in params.iter().enumerate() {
                f.values[p.index()].def = frc_ir::ValueDef::Param(b, i as u32);
            }
        }
        removed_any
    }
}

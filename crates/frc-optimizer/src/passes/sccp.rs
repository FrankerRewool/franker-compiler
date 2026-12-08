//! Sparse conditional constant propagation (Wegman & Zadeck), in its
//! straightforward iterative form over reverse post-order.
//!
//! Values start at ⊤ (unknown) and only move down the lattice
//! ⊤ → constant → ⊥. Branches whose condition is a constant mark only the
//! taken edge executable, so constants flow through code that a plain
//! constant folder would consider merged with dead paths.

use super::fold::{self, C};
use super::{replace_uses, zext_bits};
use crate::FunctionPass;
use frc_ir::cfg::reverse_postorder;
use frc_ir::{Block, Function, InstKind, Module, Terminator, Type, Value, ValueDef};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default)]
pub struct Sccp;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Lat {
    Top,
    Int(i64),
    Float(u64),
    /// An `f80` constant (bits).
    X87(u128),
    Bottom,
}

fn meet(a: Lat, b: Lat) -> Lat {
    match (a, b) {
        (Lat::Top, x) | (x, Lat::Top) => x,
        (Lat::Bottom, _) | (_, Lat::Bottom) => Lat::Bottom,
        (Lat::Int(x), Lat::Int(y)) if x == y => a,
        (Lat::Float(x), Lat::Float(y)) if x == y => a,
        (Lat::X87(x), Lat::X87(y)) if x == y => a,
        _ => Lat::Bottom,
    }
}

impl FunctionPass for Sccp {
    fn name(&self) -> &'static str {
        "sccp"
    }

    fn run(&self, f: &mut Function, _m: &Module) -> bool {
        let Some(entry) = f.entry() else { return false };
        let rpo = reverse_postorder(f);
        let mut lat = vec![Lat::Top; f.values.len()];
        for &p in &f.block(entry).params {
            lat[p.index()] = Lat::Bottom;
        }
        let mut exec_block = vec![false; f.blocks.len()];
        exec_block[entry.index()] = true;
        let mut exec_edge: HashSet<(Block, Block)> = HashSet::new();
        // Incoming argument lists per block: (pred, args).
        let mut incoming: Vec<Vec<(Block, Vec<Value>)>> = vec![Vec::new(); f.blocks.len()];
        for &b in &f.layout {
            match f.terminator(b) {
                Some(Terminator::Br { target, args }) => incoming[target.index()].push((b, args.clone())),
                Some(Terminator::CondBr { then, then_args, els, els_args, .. }) => {
                    incoming[then.index()].push((b, then_args.clone()));
                    incoming[els.index()].push((b, els_args.clone()));
                }
                _ => {}
            }
        }
        let to_c = |l: Lat| match l {
            Lat::Int(v) => Some(C::I(v)),
            Lat::Float(b) => Some(C::F(f64::from_bits(b))),
            Lat::X87(b) => Some(C::X(frc_ir::F80::from_bits(b))),
            _ => None,
        };
        loop {
            let mut changed = false;
            for &b in &rpo {
                if !exec_block[b.index()] {
                    continue;
                }
                if b != entry {
                    let params = f.block(b).params.clone();
                    for (pi, p) in params.iter().enumerate() {
                        let mut l = Lat::Top;
                        for (pred, args) in &incoming[b.index()] {
                            if exec_edge.contains(&(*pred, b)) {
                                if let Some(a) = args.get(pi) {
                                    l = meet(l, lat[a.index()]);
                                }
                            }
                        }
                        let new = meet(lat[p.index()], l);
                        if new != lat[p.index()] {
                            lat[p.index()] = new;
                            changed = true;
                        }
                    }
                }
                for &i in &f.block(b).insts {
                    let d = f.inst(i);
                    let Some(r) = d.result else { continue };
                    let rty = f.value_type(r);
                    let ops = d.kind.operands();
                    let evaluated = if !is_foldable(&d.kind) || rty.is_vector() {
                        Lat::Bottom
                    } else if let InstKind::Select { cond, then, els } = &d.kind {
                        match lat[cond.index()] {
                            Lat::Top => Lat::Top,
                            Lat::Int(c) => lat[if c & 1 != 0 { then } else { els }.index()],
                            _ => meet(lat[then.index()], lat[els.index()]),
                        }
                    } else if ops.clone().any(|o| lat[o.index()] == Lat::Bottom) {
                        Lat::Bottom
                    } else if ops.clone().any(|o| lat[o.index()] == Lat::Top) {
                        Lat::Top
                    } else {
                        match fold::eval(f, &d.kind, rty, &|v| to_c(lat[v.index()])) {
                            Some(C::I(v)) => Lat::Int(v),
                            Some(C::F(x)) => Lat::Float(x.to_bits()),
                            Some(C::X(x)) => Lat::X87(x.to_bits()),
                            None => Lat::Bottom,
                        }
                    };
                    let new = meet(lat[r.index()], evaluated);
                    if new != lat[r.index()] {
                        lat[r.index()] = new;
                        changed = true;
                    }
                }
                let mut mark = |s: Block, exec_block: &mut Vec<bool>| {
                    let mut ch = exec_edge.insert((b, s));
                    if !exec_block[s.index()] {
                        exec_block[s.index()] = true;
                        ch = true;
                    }
                    ch
                };
                match f.terminator(b) {
                    Some(Terminator::Br { target, .. }) => changed |= mark(*target, &mut exec_block),
                    Some(Terminator::CondBr { cond, then, els, .. }) => match lat[cond.index()] {
                        Lat::Top => {}
                        Lat::Int(c) => changed |= mark(if c & 1 != 0 { *then } else { *els }, &mut exec_block),
                        _ => {
                            changed |= mark(*then, &mut exec_block);
                            changed |= mark(*els, &mut exec_block);
                        }
                    },
                    Some(Terminator::Switch { value, default, cases }) => {
                        let t = f.value_type(*value);
                        match lat[value.index()] {
                            Lat::Top => {}
                            Lat::Int(c) => {
                                let target = cases.iter().find(|(k, _)| zext_bits(*k, t) == zext_bits(c, t)).map_or(*default, |(_, b)| *b);
                                changed |= mark(target, &mut exec_block);
                            }
                            _ => {
                                changed |= mark(*default, &mut exec_block);
                                for (_, s) in cases {
                                    changed |= mark(*s, &mut exec_block);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !changed {
                break;
            }
        }

        // Rewrite.
        let mut changed = false;
        let mut consts: HashMap<(Type, u128), Value> = HashMap::new();
        let mut new_insts = Vec::new();
        let mut replace: HashMap<Value, Value> = HashMap::new();
        for &b in &f.layout.clone() {
            if !exec_block[b.index()] {
                continue;
            }
            let mut defs: Vec<Value> = f.block(b).params.clone();
            defs.extend(f.block(b).insts.iter().filter_map(|&i| f.inst(i).result));
            for v in defs {
                let already_const = matches!(f.value_def(v), ValueDef::Inst(i) if matches!(f.inst(i).kind, InstKind::Iconst(_) | InstKind::Fconst(_) | InstKind::F80const(_)));
                if already_const {
                    continue;
                }
                let ty = f.value_type(v);
                let (key, kind) = match lat[v.index()] {
                    Lat::Int(c) => ((ty, u128::from(c as u64)), InstKind::Iconst(c)),
                    Lat::Float(bits) => ((ty, u128::from(bits)), InstKind::Fconst(f64::from_bits(bits))),
                    Lat::X87(bits) => ((ty, bits), InstKind::F80const(frc_ir::F80::from_bits(bits))),
                    _ => continue,
                };
                let cv = *consts.entry(key).or_insert_with(|| {
                    let (inst, r) = f.create_inst(kind, Some(ty));
                    new_insts.push(inst);
                    r.expect("result")
                });
                replace.insert(v, cv);
            }
            // Constant terminators.
            let new_term = match f.terminator(b) {
                Some(Terminator::CondBr { cond, then, then_args, els, els_args }) => match lat[cond.index()] {
                    Lat::Int(c) => Some(if c & 1 != 0 {
                        Terminator::Br { target: *then, args: then_args.clone() }
                    } else {
                        Terminator::Br { target: *els, args: els_args.clone() }
                    }),
                    _ => None,
                },
                Some(Terminator::Switch { value, default, cases }) => match lat[value.index()] {
                    Lat::Int(c) => {
                        let t = f.value_type(*value);
                        let target = cases.iter().find(|(k, _)| zext_bits(*k, t) == zext_bits(c, t)).map_or(*default, |(_, b)| *b);
                        Some(Terminator::Br { target, args: vec![] })
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some(t) = new_term {
                f.set_terminator(b, t);
                changed = true;
            }
        }
        if !new_insts.is_empty() {
            new_insts.extend(f.block(entry).insts.iter().copied());
            f.block_mut(entry).insts = new_insts;
        }
        if !replace.is_empty() {
            changed = true;
            replace_uses(f, &replace);
        }
        changed
    }
}

fn is_foldable(k: &InstKind) -> bool {
    matches!(
        k,
        InstKind::Iconst(_)
            | InstKind::Fconst(_)
            | InstKind::F80const(_)
            | InstKind::IntBinary { .. }
            | InstKind::FloatBinary { .. }
            | InstKind::Ineg(_)
            | InstKind::Bnot(_)
            | InstKind::IntUnary { .. }
            | InstKind::Fneg(_)
            | InstKind::Fsqrt(_)
            | InstKind::Icmp { .. }
            | InstKind::Fcmp { .. }
            | InstKind::Cast { .. }
            | InstKind::Select { .. }
    )
}

//! Compares recomputed at the branches that test them (audit R8 of
//! `docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md`), before register
//! allocation.
//!
//! The emitter fuses an `icmp` into the conditional branch that tests it
//! when the compare is the last instruction of the branch's block and has
//! no other use: `cmp a, b; jcc`. Any other compare is materialized with
//! `setcc` into a byte register, and every branch on it tests that byte
//! again (`test r8, r8; jne`): OpenSSL's `wpacket_intern_close` tests one
//! `packlen == 0` in two blocks that way.
//!
//! When every use of an `icmp` is the condition of a `condbr`, this pass
//! gives each branch that cannot fuse it a copy of the compare, placed
//! last in the branch's block, so that the copy fuses — provided that both
//! operands are available there anyway: constants (immediates, or
//! rematerialized at each use) or values live at the end of the block. The
//! original compare then fuses into the branch of its own block, when it
//! is that block's last instruction, or is removed, having no use left.
//! It is all or nothing for one compare: when one branch cannot have a
//! copy, the `setcc` stays and no branch gets one (a copy would cost a
//! `cmp` and save nothing). No live range grows: the operands are live at
//! the end of every block that gets a copy, and each copy's result lives
//! only up to its branch. A compare also used as a value (stored,
//! extended, selected, passed) keeps its `setcc`; when it is the last
//! instruction of its block, the emitter makes the branch read the flags
//! of its `cmp` instead of testing the byte (`emit.rs`).

use std::collections::HashSet;

use frc_ir::{Block, Function, Inst, InstKind, Terminator, Value, ValueDef};

/// `f` with compares recomputed at their branches, or `None` when no
/// compare qualifies.
pub fn run(f: &Function) -> Option<Function> {
    let n = f.values.len();
    let mut uses = vec![0u32; n];
    let mut branch_uses = vec![0u32; n];
    let mut def_block = vec![u32::MAX; n];
    let mut conds: Vec<(Value, Block)> = Vec::new();
    for &b in &f.layout {
        for &p in &f.block(b).params {
            def_block[p.index()] = b.0;
        }
        for &i in &f.block(b).insts {
            let d = f.inst(i);
            if let Some(r) = d.result {
                def_block[r.index()] = b.0;
            }
            for v in d.kind.operands() {
                uses[v.index()] += 1;
            }
        }
        if let Some(t) = f.terminator(b) {
            for v in t.operands() {
                uses[v.index()] += 1;
            }
            if let Terminator::CondBr { cond, .. } = t {
                branch_uses[cond.index()] += 1;
                conds.push((*cond, b));
            }
        }
    }
    let icmp = |c: Value| match f.value_def(c) {
        ValueDef::Inst(i) => match f.inst(i).kind {
            InstKind::Icmp { lhs, rhs, .. } => Some((i, lhs, rhs)),
            _ => None,
        },
        ValueDef::Param(..) => None,
    };
    // Is the compare the last instruction of `b` (so it fuses there)?
    let last_of = |b: Block, i: Inst| f.block(b).insts.last() == Some(&i);
    // The branches that need a copy, compare by compare.
    let mut need: Vec<(Value, Block)> = conds
        .iter()
        .copied()
        .filter(|&(c, b)| uses[c.index()] == branch_uses[c.index()] && icmp(c).is_some_and(|(i, ..)| !(def_block[c.index()] == b.0 && last_of(b, i))))
        .collect();
    if need.is_empty() {
        return None;
    }
    need.sort_unstable_by_key(|&(c, b)| (c.0, b.0));

    // Liveness of the operands that are not constants: the blocks where
    // each is live on entry, from its uses outside its own block upwards
    // to its definition.
    let constant = |v: Value| matches!(f.value_def(v), ValueDef::Inst(i) if matches!(f.inst(i).kind, InstKind::Iconst(_)));
    let mut wanted = vec![false; n];
    for &(c, _) in &need {
        let (_, lhs, rhs) = icmp(c).expect("a compare");
        for v in [lhs, rhs] {
            wanted[v.index()] = !constant(v);
        }
    }
    let mut seeds: Vec<(u32, u32)> = Vec::new();
    for &b in &f.layout {
        let mut note = |v: Value| {
            if wanted[v.index()] && def_block[v.index()] != b.0 {
                seeds.push((v.0, b.0));
            }
        };
        for &i in &f.block(b).insts {
            for v in f.inst(i).kind.operands() {
                note(v);
            }
        }
        if let Some(t) = f.terminator(b) {
            for v in t.operands() {
                note(v);
            }
        }
    }
    seeds.sort_unstable();
    seeds.dedup();
    let preds = frc_ir::cfg::predecessors(f);
    let mut live_in: HashSet<(u32, u32)> = HashSet::new();
    let mut stack: Vec<u32> = Vec::new();
    for &(v, b) in &seeds {
        stack.push(b);
        while let Some(b) = stack.pop() {
            if b == def_block[v as usize] || !live_in.insert((v, b)) {
                continue;
            }
            stack.extend(preds[b as usize].iter().map(|p| p.0));
        }
    }
    // Is `v` available at the end of `b`: a constant, live into a
    // successor, or used by `b`'s terminator?
    let available = |v: Value, b: Block| {
        constant(v) || f.terminator(b).is_some_and(|t| t.successors().any(|s| live_in.contains(&(v.0, s.0))) || t.operands().any(|u| u == v))
    };

    let mut out: Option<Function> = None;
    for group in need.chunk_by(|x, y| x.0 == y.0) {
        let c = group[0].0;
        let (i, lhs, rhs) = icmp(c).expect("a compare");
        if !group.iter().all(|&(_, b)| available(lhs, b) && available(rhs, b)) {
            continue;
        }
        let g = out.get_or_insert_with(|| f.clone());
        let kind = g.inst(i).kind.clone();
        let ty = g.value_type(c);
        for &(_, b) in group {
            let (_, copy) = g.append_inst(b, kind.clone(), Some(ty));
            let copy = copy.expect("a result");
            let Some(Terminator::CondBr { cond, .. }) = g.blocks[b.index()].term.as_mut() else { unreachable!("the branch") };
            *cond = copy;
        }
        // No use left: the branch of its own block did not test it (or did
        // and could not fuse it, and has a copy now).
        if group.len() as u32 == branch_uses[c.index()] {
            let home = Block(def_block[c.index()]);
            g.blocks[home.index()].insts.retain(|&x| x != i);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use frc_ir::parser::parse_module;

    /// The function of `text` after the pass, printed (and verified), or
    /// `None` when the pass changes nothing.
    fn after(text: &str) -> Option<String> {
        let mut m = parse_module(&format!("module \"t\"\n\n{text}")).unwrap_or_else(|e| panic!("{e}\n{text}"));
        assert_eq!(frc_ir_verifier::verify_module(&m), vec![], "{text}");
        let g = run(&m.functions[0])?;
        m.functions[0] = g;
        assert_eq!(frc_ir_verifier::verify_module(&m), vec![], "{text}");
        Some(frc_ir::printer::print_module(&m))
    }

    /// `wpacket_intern_close`: one compare, a branch in its own block and
    /// one in another block where the difference is still live.
    const TWO_BRANCHES: &str = "func export @f(i64, i64, i32) -> i64 {
bb0(v0: i64, v1: i64, v2: i32):
  v3 = sub.i64 v0, v1
  v4 = iconst.i64 0
  v5 = icmp.i1 eq v3, v4
  condbr v5, bb1, bb2
bb1:
  v6 = iconst.i32 1
  v7 = and.i32 v2, v6
  v8 = iconst.i32 0
  v9 = icmp.i1 ne v7, v8
  condbr v9, bb3, bb2
bb2:
  condbr v5, bb4, bb5
bb3:
  ret v4
bb4:
  v10 = iconst.i64 1
  ret v10
bb5:
  ret v3
}
";

    #[test]
    fn a_branch_in_another_block_gets_a_copy() {
        let out = after(TWO_BRANCHES).expect("changed");
        // bb0 keeps the compare (now used once, last: it fuses); bb2 gets
        // its own, last in the block, tested by its branch.
        assert!(out.contains("v5 = icmp.i1 eq v3, v4\n  condbr v5, bb1, bb2"), "{out}");
        assert!(out.contains("bb2:\n  v11 = icmp.i1 eq v3, v4\n  condbr v11, bb4, bb5"), "{out}");
    }

    #[test]
    fn an_operand_not_live_at_the_branch_keeps_the_setcc() {
        // v3 is not used after bb0's compare: a copy in bb2 would make it
        // live longer.
        let text = TWO_BRANCHES.replace("bb5:\n  ret v3", "bb5:\n  ret v4");
        assert_eq!(after(&text), None);
    }

    #[test]
    fn a_compare_used_as_a_value_keeps_its_setcc() {
        let text = TWO_BRANCHES.replace("bb4:\n  v10 = iconst.i64 1\n  ret v10", "bb4:\n  v10 = zext.i64 v5\n  ret v10");
        assert_eq!(after(&text), None);
    }

    #[test]
    fn a_compare_whose_branches_all_get_copies_is_removed() {
        // The compare is not last in bb0 (an `add` follows it) and both
        // its operands are parameters live to the end of every block.
        let text = "func export @f(i64, i64) -> i64 {
bb0(v0: i64, v1: i64):
  v2 = icmp.i1 slt v0, v1
  v3 = add.i64 v0, v1
  condbr v2, bb1, bb2
bb1:
  condbr v2, bb3, bb2
bb2:
  ret v3
bb3:
  v4 = add.i64 v3, v0
  v5 = add.i64 v4, v1
  ret v5
}
";
        let out = after(text).expect("changed");
        assert!(!out.contains("v2 = icmp"), "{out}");
        assert!(out.contains("v3 = add.i64 v0, v1\n  v6 = icmp.i1 slt v0, v1\n  condbr v6, bb1, bb2"), "{out}");
        assert!(out.contains("bb1:\n  v7 = icmp.i1 slt v0, v1\n  condbr v7, bb3, bb2"), "{out}");
    }

    #[test]
    fn a_compare_that_already_fuses_is_left_alone() {
        let text = "func export @f(i64, i64) -> i64 {
bb0(v0: i64, v1: i64):
  v2 = icmp.i1 ult v0, v1
  condbr v2, bb1, bb2
bb1:
  ret v0
bb2:
  ret v1
}
";
        assert_eq!(after(text), None);
    }

    #[test]
    fn a_constant_operand_is_always_available() {
        // v0 lives into bb2 (returned there); the other operand is a
        // constant, live nowhere.
        let text = "func export @f(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 100
  v2 = icmp.i1 sgt v0, v1
  v3 = iconst.i32 5
  condbr v2, bb1, bb3
bb1:
  condbr v2, bb2, bb3
bb2:
  ret v0
bb3:
  ret v3
}
";
        let out = after(text).expect("changed");
        assert!(!out.contains("v2 = icmp"), "{out}");
        assert_eq!(out.matches("icmp.i1 sgt v0, v1").count(), 2, "{out}");
    }
}

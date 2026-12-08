//! Natural loops and the order in which blocks are emitted.
//!
//! **Loop rotation.** FIR from `for`/`while` loops is laid out with the test
//! at the top:
//!
//! ```text
//!   H: cmp; jcc E          ; header: leave the loop when done
//!   B: …                   ; body
//!   L: …; jmp H            ; latch
//!   E:
//! ```
//!
//! Every iteration runs the `jcc` (not taken) and the `jmp` (taken). Emitted
//! with the header after the latch,
//!
//! ```text
//!      jmp H               ; once, on entry
//!   B: …
//!   L: …                   ; falls into H
//!   H: cmp; jcc B          ; taken while looping
//!   E:
//! ```
//!
//! an iteration runs one branch. The count of taken branches is never
//! higher (one `jmp` on entry replaces the taken `jcc` on exit), and the
//! code is no larger. This only changes the order of emission: FIR, the
//! register allocation and the moves on every edge stay as they are.

use frc_ir::{Block, Function, Terminator};

/// A natural loop: the blocks that reach a back edge into `header`
/// without passing through it.
#[derive(Debug, Clone)]
pub struct Loop {
    pub header: Block,
    pub members: Vec<Block>,
}

/// Natural loops of a function.
#[derive(Debug)]
pub struct LoopInfo {
    /// Loop nesting depth of every block: the number of natural loops (one
    /// per back-edge target) that contain it.
    pub depth: Vec<u32>,
    /// The loops, outer before inner (reverse postorder of the headers).
    pub loops: Vec<Loop>,
    /// Predecessors of every block (computed on the way).
    pub preds: frc_ir::cfg::Predecessors,
}

/// Find the natural loops of `f`.
pub fn loops(f: &Function) -> LoopInfo {
    let mut depth = vec![0u32; f.blocks.len()];
    let mut loops = Vec::new();
    let dom = frc_ir::cfg::DomTree::compute(f);
    let preds = frc_ir::cfg::predecessors(f);
    // A back edge `p → h` is a retreating edge (p not before h in reverse
    // postorder): test that first, `dominates` walks the dominator tree.
    let mut rpo_index = vec![usize::MAX; f.blocks.len()];
    for (k, b) in dom.rpo.iter().enumerate() {
        rpo_index[b.index()] = k;
    }
    let mut member = vec![false; f.blocks.len()];
    for &h in &dom.rpo {
        let latches: Vec<Block> = preds[h.index()].iter().copied().filter(|&p| rpo_index[p.index()] != usize::MAX && rpo_index[p.index()] >= rpo_index[h.index()] && dom.dominates(h, p)).collect();
        if latches.is_empty() {
            continue;
        }
        let mut members = vec![h];
        member[h.index()] = true;
        let mut work = latches;
        while let Some(b) = work.pop() {
            if member[b.index()] || !dom.is_reachable(b) {
                continue;
            }
            member[b.index()] = true;
            members.push(b);
            work.extend(preds[b.index()].iter().copied());
        }
        for &b in &members {
            member[b.index()] = false;
            depth[b.index()] += 1;
        }
        loops.push(Loop { header: h, members });
    }
    LoopInfo { depth, loops, preds }
}

/// The order in which the blocks of `f` are emitted: `f.layout` with every
/// loop rotated where that saves a branch per iteration (module comment),
/// inner loops first. The entry block stays first.
pub fn block_order(f: &Function, info: &LoopInfo, rotate: bool) -> Vec<Block> {
    let mut order = f.layout.clone();
    let (loops, preds) = (&info.loops, &info.preds);
    if !rotate || loops.is_empty() {
        return order;
    }
    let entry = order.first().copied();
    let mut pos = vec![usize::MAX; f.blocks.len()];
    let mut in_loop = vec![false; f.blocks.len()];
    let mut inner_first: Vec<&Loop> = loops.iter().collect();
    inner_first.sort_by_key(|l| l.members.len());
    for l in inner_first {
        if Some(l.header) == entry {
            continue;
        }
        for &b in &l.members {
            in_loop[b.index()] = true;
        }
        if let Some(exit) = rotate_loop(f, l, &mut order, &mut pos, &in_loop) {
            place_exit(f, l.header, exit, preds, &mut order, entry);
        }
        for &b in &l.members {
            in_loop[b.index()] = false;
        }
    }
    order
}

/// Rotate loop `l` in `order` if its header tests and leaves (one
/// successor in the loop, one out) and the loop's last block in the order
/// is a latch that only jumps back to the header: the header moves to just
/// after that latch, which then falls into it. Returns the exit block.
fn rotate_loop(f: &Function, l: &Loop, order: &mut [Block], pos: &mut [usize], in_loop: &[bool]) -> Option<Block> {
    let h = l.header;
    let Some(Terminator::CondBr { then, els, .. }) = f.terminator(h) else { return None };
    if in_loop[then.index()] == in_loop[els.index()] {
        return None;
    }
    let exit = if in_loop[then.index()] { *els } else { *then };
    for (k, &b) in order.iter().enumerate() {
        pos[b.index()] = k;
    }
    let last = l.members.iter().copied().max_by_key(|b| pos[b.index()])?;
    if last == h || !matches!(f.terminator(last), Some(Terminator::Br { target, .. }) if *target == h) {
        return None;
    }
    let (from, to) = (pos[h.index()], pos[last.index()]);
    if from == usize::MAX || to == usize::MAX || from > to {
        return None;
    }
    order[from..=to].rotate_left(1);
    Some(exit)
}

/// After a rotation the header ends the loop; its exit should follow it.
/// The exit block moves there when the header is its only predecessor
/// (nothing else falls into it) and it does not fall through where it is
/// now (moving it would cost a `jmp`). In nested loops this brings the
/// outer latch right after the inner loop, so the outer loop can be
/// rotated in turn.
fn place_exit(f: &Function, h: Block, exit: Block, preds: &frc_ir::cfg::Predecessors, order: &mut Vec<Block>, entry: Option<Block>) {
    if Some(exit) == entry || preds[exit.index()].len() != 1 {
        return;
    }
    let (Some(e), Some(hp)) = (order.iter().position(|&b| b == exit), order.iter().position(|&b| b == h)) else { return };
    if e == hp + 1 {
        return;
    }
    let next = order.get(e + 1).copied();
    let falls = match f.terminator(exit) {
        Some(Terminator::Br { target, .. }) => Some(*target) == next,
        Some(Terminator::CondBr { then, els, .. }) => Some(*then) == next || Some(*els) == next,
        Some(Terminator::Switch { .. }) | None => true,
        Some(Terminator::Ret(_) | Terminator::Ret2(..) | Terminator::Unreachable | Terminator::Trap) => false,
    };
    if falls {
        return;
    }
    order.remove(e);
    let hp = if e < hp { hp - 1 } else { hp };
    order.insert(hp + 1, exit);
}

#[cfg(test)]
mod tests {
    use super::*;
    use frc_ir::{IntCC, IntBinOp, Linkage, Module, Signature, Type};

    /// `for (i = 0; i < n; i++) s += i;` as irgen lays it out.
    fn counting_loop(m: &mut Module) -> (frc_ir::FuncRef, [Block; 4]) {
        let fr = m.declare_function("f", Signature::new(vec![Type::I32], Some(Type::I32), false), Linkage::Export);
        let f = m.func_mut(fr);
        let entry = f.create_block();
        let head = f.create_block();
        let body = f.create_block();
        let exit = f.create_block();
        let n = f.append_block_param(entry, Type::I32);
        let i = f.append_block_param(head, Type::I32);
        let s = f.append_block_param(head, Type::I32);
        let r = f.append_block_param(exit, Type::I32);
        let zero = f.ins(entry).iconst(Type::I32, 0);
        f.ins(entry).br(head, vec![zero, zero]);
        let c = f.ins(head).icmp(IntCC::Slt, i, n);
        f.ins(head).condbr(c, body, vec![], exit, vec![s]);
        let s2 = f.ins(body).int_binary(IntBinOp::Add, s, i);
        let one = f.ins(body).iconst(Type::I32, 1);
        let i2 = f.ins(body).int_binary(IntBinOp::Add, i, one);
        f.ins(body).br(head, vec![i2, s2]);
        f.ins(exit).ret(Some(r));
        (fr, [entry, head, body, exit])
    }

    #[test]
    fn natural_loops_and_depths() {
        let mut m = Module::new("t");
        let (fr, [entry, head, body, exit]) = counting_loop(&mut m);
        let f = m.func(fr);
        let info = loops(f);
        let depth = &info.depth;
        assert_eq!(info.loops.len(), 1);
        assert_eq!(info.loops[0].header, head);
        let mut members = info.loops[0].members.clone();
        members.sort();
        assert_eq!(members, [head, body]);
        assert_eq!((depth[entry.index()], depth[head.index()], depth[body.index()], depth[exit.index()]), (0, 1, 1, 0));
    }

    #[test]
    fn header_moves_after_the_latch() {
        let mut m = Module::new("t");
        let (fr, [entry, head, body, exit]) = counting_loop(&mut m);
        let f = m.func(fr);
        let info = loops(f);
        assert_eq!(block_order(f, &info, true), [entry, body, head, exit]);
        assert_eq!(block_order(f, &info, false), [entry, head, body, exit]);
    }

    #[test]
    fn header_that_does_not_exit_stays() {
        // do-while: the test is in the latch, the header is the body.
        let mut m = Module::new("t");
        let fr = m.declare_function("f", Signature::new(vec![Type::I32], Some(Type::I32), false), Linkage::Export);
        let f = m.func_mut(fr);
        let entry = f.create_block();
        let head = f.create_block();
        let exit = f.create_block();
        let n = f.append_block_param(entry, Type::I32);
        let i = f.append_block_param(head, Type::I32);
        f.ins(entry).br(head, vec![n]);
        let one = f.ins(head).iconst(Type::I32, 1);
        let i2 = f.ins(head).int_binary(IntBinOp::Sub, i, one);
        let c = f.ins(head).icmp(IntCC::Sgt, i2, one);
        f.ins(head).condbr(c, head, vec![i2], exit, vec![]);
        f.ins(exit).ret(Some(i2));
        let f = m.func(fr);
        let info = loops(f);
        assert_eq!(info.loops.len(), 1);
        assert_eq!(block_order(f, &info, true), [entry, head, exit]);
    }

    /// Two nested loops in the order irgen produces for nested `for`s
    /// after simplification: the outer increment between the outer body
    /// and the inner loop. The inner loop rotates, the outer increment
    /// (the inner loop's exit) moves after it, then the outer loop rotates:
    /// no iteration of either loop runs a `jmp`.
    #[test]
    fn nested_loops_rotate_inside_out() {
        let mut m = Module::new("t");
        let fr = m.declare_function("f", Signature::new(vec![Type::I32], Some(Type::I32), false), Linkage::Export);
        let f = m.func_mut(fr);
        let entry = f.create_block();
        let h1 = f.create_block();
        let b1 = f.create_block();
        let l1 = f.create_block();
        let h2 = f.create_block();
        let b2 = f.create_block();
        let e1 = f.create_block();
        let n = f.append_block_param(entry, Type::I32);
        let i = f.append_block_param(h1, Type::I32);
        let j = f.append_block_param(h2, Type::I32);
        let zero = f.ins(entry).iconst(Type::I32, 0);
        f.ins(entry).br(h1, vec![zero]);
        let c1 = f.ins(h1).icmp(IntCC::Slt, i, n);
        f.ins(h1).condbr(c1, b1, vec![], e1, vec![]);
        let z = f.ins(b1).iconst(Type::I32, 0);
        f.ins(b1).br(h2, vec![z]);
        let one = f.ins(l1).iconst(Type::I32, 1);
        let i2 = f.ins(l1).int_binary(IntBinOp::Add, i, one);
        f.ins(l1).br(h1, vec![i2]);
        let c2 = f.ins(h2).icmp(IntCC::Slt, j, n);
        f.ins(h2).condbr(c2, b2, vec![], l1, vec![]);
        let one2 = f.ins(b2).iconst(Type::I32, 1);
        let j2 = f.ins(b2).int_binary(IntBinOp::Add, j, one2);
        f.ins(b2).br(h2, vec![j2]);
        f.ins(e1).ret(Some(i));
        let f = m.func(fr);
        let info = loops(f);
        let depth = &info.depth;
        assert_eq!((depth[b1.index()], depth[b2.index()], depth[e1.index()]), (1, 2, 0));
        assert_eq!(block_order(f, &info, true), [entry, b1, b2, h2, l1, h1, e1]);
    }

    /// An exit block that falls through where it is, or that has another
    /// predecessor, is not moved.
    #[test]
    fn exit_with_other_predecessors_stays() {
        let mut m = Module::new("t");
        let (fr, [entry, head, body, exit]) = counting_loop(&mut m);
        // Give the exit a second predecessor: entry branches to it too.
        {
            let f = m.func_mut(fr);
            let n = f.block(entry).params[0];
            let zero = f.ins(entry).iconst(Type::I32, 0);
            let c = f.ins(entry).icmp(IntCC::Slt, n, zero);
            f.ins(entry).condbr(c, exit, vec![zero], head, vec![zero, zero]);
        }
        let f = m.func(fr);
        let info = loops(f);
        assert_eq!(block_order(f, &info, true), [entry, body, head, exit]);
    }
}

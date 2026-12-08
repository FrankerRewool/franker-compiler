//! Control-flow graph utilities: predecessors, reverse post-order,
//! dominator tree (Cooper, Harvey & Kennedy, 2001).

use crate::function::{Block, Function};

/// Predecessor lists of all blocks, indexed by block index: `preds[i]` is
/// the slice of blocks that branch to block `i`, in layout order, a block
/// once per edge. Stored in two vectors whatever the number of blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Predecessors {
    /// `list[start[i]..start[i + 1]]` are the predecessors of block `i`.
    start: Vec<u32>,
    list: Vec<Block>,
}

impl Predecessors {
    /// Number of blocks.
    pub fn len(&self) -> usize {
        self.start.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl std::ops::Index<usize> for Predecessors {
    type Output = [Block];

    fn index(&self, i: usize) -> &[Block] {
        &self.list[self.start[i] as usize..self.start[i + 1] as usize]
    }
}

impl std::ops::IndexMut<usize> for Predecessors {
    fn index_mut(&mut self, i: usize) -> &mut [Block] {
        &mut self.list[self.start[i] as usize..self.start[i + 1] as usize]
    }
}

/// Predecessor lists indexed by block index.
pub fn predecessors(f: &Function) -> Predecessors {
    // Count, then fill in the same order.
    let mut start = vec![0u32; f.blocks.len() + 1];
    for &b in &f.layout {
        if let Some(t) = f.terminator(b) {
            for s in t.successors() {
                start[s.index() + 1] += 1;
            }
        }
    }
    for i in 1..start.len() {
        start[i] += start[i - 1];
    }
    let mut next = start.clone();
    let mut list = vec![Block(0); start[start.len() - 1] as usize];
    for &b in &f.layout {
        if let Some(t) = f.terminator(b) {
            for s in t.successors() {
                list[next[s.index()] as usize] = b;
                next[s.index()] += 1;
            }
        }
    }
    Predecessors { start, list }
}

/// Reverse post-order of blocks reachable from the entry.
pub fn reverse_postorder(f: &Function) -> Vec<Block> {
    let Some(entry) = f.entry() else { return Vec::new() };
    let mut visited = vec![false; f.blocks.len()];
    let mut post = Vec::with_capacity(f.layout.len());
    // Iterative DFS; the stack holds at most every block once.
    let mut stack: Vec<(Block, usize)> = Vec::with_capacity(f.layout.len());
    stack.push((entry, 0));
    visited[entry.index()] = true;
    while let Some(&mut (b, ref mut i)) = stack.last_mut() {
        if let Some(s) = f.terminator(b).and_then(|t| t.successor(*i)) {
            *i += 1;
            if !visited[s.index()] {
                visited[s.index()] = true;
                stack.push((s, 0));
            }
        } else {
            post.push(b);
            stack.pop();
        }
    }
    post.reverse();
    post
}

/// Remove blocks that are not reachable from the entry from the layout.
/// Returns the number of blocks removed.
pub fn remove_unreachable_blocks(f: &mut Function) -> usize {
    let rpo = reverse_postorder(f);
    let mut reachable = vec![false; f.blocks.len()];
    for b in rpo {
        reachable[b.index()] = true;
    }
    let before = f.layout.len();
    f.layout.retain(|b| reachable[b.index()]);
    for (i, bd) in f.blocks.iter_mut().enumerate() {
        if !reachable[i] {
            bd.insts.clear();
            bd.term = None;
        }
    }
    before - f.layout.len()
}

/// Dominator tree over reachable blocks.
#[derive(Debug, Clone)]
pub struct DomTree {
    /// Immediate dominator per block index; `None` for the entry and for
    /// unreachable blocks.
    idom: Vec<Option<Block>>,
    /// RPO number per block index; `usize::MAX` if unreachable.
    rpo_num: Vec<usize>,
    pub rpo: Vec<Block>,
}

impl DomTree {
    pub fn compute(f: &Function) -> DomTree {
        let n = f.blocks.len();
        let rpo = reverse_postorder(f);
        let mut rpo_num = vec![usize::MAX; n];
        for (i, &b) in rpo.iter().enumerate() {
            rpo_num[b.index()] = i;
        }
        let preds = predecessors(f);
        let mut idom: Vec<Option<Block>> = vec![None; n];
        let Some(&entry) = rpo.first() else {
            return DomTree { idom, rpo_num, rpo };
        };
        idom[entry.index()] = Some(entry);
        let mut changed = true;
        while changed {
            changed = false;
            for &b in rpo.iter().skip(1) {
                let mut new_idom: Option<Block> = None;
                for &p in &preds[b.index()] {
                    if idom[p.index()].is_none() {
                        continue; // not yet processed / unreachable
                    }
                    new_idom = Some(match new_idom {
                        None => p,
                        Some(cur) => intersect(&idom, &rpo_num, p, cur),
                    });
                }
                if idom[b.index()] != new_idom {
                    idom[b.index()] = new_idom;
                    changed = true;
                }
            }
        }
        idom[entry.index()] = None;
        DomTree { idom, rpo_num, rpo }
    }

    pub fn is_reachable(&self, b: Block) -> bool {
        self.rpo_num[b.index()] != usize::MAX
    }

    pub fn idom(&self, b: Block) -> Option<Block> {
        self.idom[b.index()]
    }

    /// Does `a` dominate `b`? (Reflexive.) Unreachable blocks dominate
    /// nothing and are dominated by nothing.
    pub fn dominates(&self, a: Block, b: Block) -> bool {
        if !self.is_reachable(a) || !self.is_reachable(b) {
            return false;
        }
        let mut cur = b;
        loop {
            if cur == a {
                return true;
            }
            match self.idom[cur.index()] {
                Some(d) => cur = d,
                None => return false,
            }
        }
    }
}

fn intersect(idom: &[Option<Block>], rpo_num: &[usize], mut a: Block, mut b: Block) -> Block {
    while a != b {
        while rpo_num[a.index()] > rpo_num[b.index()] {
            a = idom[a.index()].expect("processed");
        }
        while rpo_num[b.index()] > rpo_num[a.index()] {
            b = idom[b.index()].expect("processed");
        }
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Linkage, Signature, Type};

    #[test]
    fn diamond_dominators() {
        let mut f = Function::new("f", Signature::new(vec![], None, false), Linkage::Local);
        let e = f.create_block();
        let a = f.create_block();
        let b = f.create_block();
        let j = f.create_block();
        let x = f.create_block(); // unreachable
        let c = f.ins(e).iconst(Type::I1, 1);
        f.ins(e).condbr(c, a, vec![], b, vec![]);
        f.ins(a).br(j, vec![]);
        f.ins(b).br(j, vec![]);
        f.ins(j).ret(None);
        f.ins(x).br(j, vec![]);
        let dt = DomTree::compute(&f);
        assert_eq!(dt.rpo[0], e);
        assert_eq!(dt.idom(a), Some(e));
        assert_eq!(dt.idom(b), Some(e));
        assert_eq!(dt.idom(j), Some(e));
        assert!(dt.dominates(e, j));
        assert!(!dt.dominates(a, j));
        assert!(dt.dominates(j, j));
        assert!(!dt.is_reachable(x));
        assert!(!dt.dominates(x, j));
        let preds = predecessors(&f);
        assert_eq!(preds[j.index()], [a, b, x]);
    }

    #[test]
    fn loop_dominators() {
        let mut f = Function::new("f", Signature::new(vec![], None, false), Linkage::Local);
        let e = f.create_block();
        let h = f.create_block();
        let body = f.create_block();
        let exit = f.create_block();
        f.ins(e).br(h, vec![]);
        let c = f.ins(h).iconst(Type::I1, 1);
        f.ins(h).condbr(c, body, vec![], exit, vec![]);
        f.ins(body).br(h, vec![]);
        f.ins(exit).ret(None);
        let dt = DomTree::compute(&f);
        assert_eq!(dt.idom(h), Some(e));
        assert_eq!(dt.idom(body), Some(h));
        assert_eq!(dt.idom(exit), Some(h));
        assert!(dt.dominates(h, body));
        assert!(!dt.dominates(body, exit));
    }

    #[test]
    fn operand_and_successor_iterators_cover_every_variant_in_order() {
        use crate::function::{InstKind, Terminator};
        use crate::{CastOp, FloatBinOp, FloatCC, FuncRef, GlobalRef, IntBinOp, IntCC, SigRef, StackSlot, Value};
        let v = Value;
        let insts: Vec<(InstKind, Vec<u32>)> = vec![
            (InstKind::Iconst(1), vec![]),
            (InstKind::Fconst(1.0), vec![]),
            (InstKind::F80const(crate::F80::ONE), vec![]),
            (InstKind::IntBinary { op: IntBinOp::Add, lhs: v(1), rhs: v(2) }, vec![1, 2]),
            (InstKind::FloatBinary { op: FloatBinOp::Fadd, lhs: v(3), rhs: v(4) }, vec![3, 4]),
            (InstKind::Ineg(v(5)), vec![5]),
            (InstKind::Bnot(v(6)), vec![6]),
            (InstKind::Fneg(v(7)), vec![7]),
            (InstKind::Icmp { cc: IntCC::Eq, lhs: v(8), rhs: v(9) }, vec![8, 9]),
            (InstKind::Fcmp { cc: FloatCC::Lt, lhs: v(10), rhs: v(11) }, vec![10, 11]),
            (InstKind::Cast { op: CastOp::Sext, arg: v(12) }, vec![12]),
            (InstKind::Select { cond: v(13), then: v(14), els: v(15) }, vec![13, 14, 15]),
            (InstKind::PtrAdd { ptr: v(16), offset: v(17) }, vec![16, 17]),
            (InstKind::Load { ptr: v(18), offset: 4, volatile: false }, vec![18]),
            (InstKind::Store { value: v(19), ptr: v(20), offset: 0, volatile: true }, vec![19, 20]),
            (InstKind::StackAddr(StackSlot(0)), vec![]),
            (InstKind::GlobalAddr(GlobalRef(0)), vec![]),
            (InstKind::FuncAddr(FuncRef(0)), vec![]),
            (InstKind::Call { callee: FuncRef(0), args: vec![] }, vec![]),
            (InstKind::Call { callee: FuncRef(0), args: vec![v(21), v(22), v(23), v(24), v(25)] }, vec![21, 22, 23, 24, 25]),
            (InstKind::CallIndirect { sig: SigRef(0), callee: v(26), args: vec![v(27), v(28)] }, vec![26, 27, 28]),
            (InstKind::Result2(v(29)), vec![29]),
            (InstKind::Memcpy { dst: v(30), src: v(31), size: 8 }, vec![30, 31]),
            (InstKind::Memset { dst: v(32), byte: 0, size: 8 }, vec![32]),
            (InstKind::VaStart { ap: v(33) }, vec![33]),
        ];
        for (mut kind, expected) in insts {
            let got: Vec<u32> = kind.operands().map(|x| x.0).collect();
            assert_eq!(got, expected, "{kind:?}");
            assert_eq!(kind.operands().len(), expected.len(), "{kind:?}");
            // operands_mut visits the same values in the same order.
            let name = format!("{kind:?}");
            for (k, op) in kind.operands_mut().enumerate() {
                assert_eq!(op.0, expected[k], "{name}");
                op.0 += 100;
            }
            let after: Vec<u32> = kind.operands().map(|x| x.0).collect();
            assert_eq!(after, expected.iter().map(|x| x + 100).collect::<Vec<_>>(), "{kind:?}");
        }
        let b = Block;
        let terms: Vec<(Terminator, Vec<u32>, Vec<u32>)> = vec![
            (Terminator::Ret(None), vec![], vec![]),
            (Terminator::Ret(Some(v(1))), vec![1], vec![]),
            (Terminator::Ret2(v(2), v(3)), vec![2, 3], vec![]),
            (Terminator::Br { target: b(4), args: vec![v(4), v(5)] }, vec![4, 5], vec![4]),
            (Terminator::CondBr { cond: v(6), then: b(7), then_args: vec![v(7)], els: b(8), els_args: vec![v(8), v(9)] }, vec![6, 7, 8, 9], vec![7, 8]),
            (Terminator::CondBr { cond: v(6), then: b(7), then_args: vec![], els: b(7), els_args: vec![] }, vec![6], vec![7, 7]),
            (Terminator::Switch { value: v(10), default: b(1), cases: vec![(5, b(2)), (6, b(3)), (9, b(2))] }, vec![10], vec![1, 2, 3, 2]),
            (Terminator::Unreachable, vec![], vec![]),
        ];
        for (mut t, operands, successors) in terms {
            assert_eq!(t.operands().map(|x| x.0).collect::<Vec<_>>(), operands, "{t:?}");
            assert_eq!(t.successors().map(|x| x.0).collect::<Vec<_>>(), successors, "{t:?}");
            assert_eq!(t.successor_count(), successors.len(), "{t:?}");
            for (i, s) in successors.iter().enumerate() {
                assert_eq!(t.successor(i), Some(b(*s)), "{t:?}");
            }
            assert_eq!(t.successor(successors.len()), None, "{t:?}");
            let name = format!("{t:?}");
            for (k, op) in t.operands_mut().enumerate() {
                assert_eq!(op.0, operands[k], "{name}");
                op.0 += 1;
            }
            assert_eq!(t.operands().map(|x| x.0).collect::<Vec<_>>(), operands.iter().map(|x| x + 1).collect::<Vec<_>>(), "{t:?}");
        }
    }
}

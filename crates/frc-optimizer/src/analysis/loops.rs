//! Natural loops and preheaders.
//!
//! A back edge is an edge `t -> h` where `h` dominates `t`; the loop of
//! header `h` is `h` plus every block that reaches a back-edge source
//! without passing `h`. Irreducible cycles have no such header and are not
//! loops for the passes.

use frc_ir::cfg::{predecessors, DomTree};
use frc_ir::{Block, Function, Terminator};

#[derive(Debug, Clone)]
pub struct Loop {
    pub header: Block,
    /// Blocks of the loop in layout order (the header included).
    pub blocks: Vec<Block>,
    /// Sources of the back edges.
    pub latches: Vec<Block>,
    member: Vec<bool>,
}

impl Loop {
    /// The loop of `header` made of `blocks` (for a pass that rebuilt it).
    pub(crate) fn of_blocks(f: &Function, header: Block, blocks: Vec<Block>, latches: Vec<Block>) -> Loop {
        let mut member = vec![false; f.blocks.len()];
        for b in &blocks {
            member[b.index()] = true;
        }
        let blocks = f.layout.iter().copied().filter(|b| member[b.index()]).collect();
        Loop { header, blocks, latches, member }
    }

    pub fn contains(&self, b: Block) -> bool {
        self.member.get(b.index()).copied().unwrap_or(false)
    }
}

/// All natural loops, innermost first (fewer blocks first; equal sizes in
/// layout order of the header). Loops with the same header are one loop.
pub fn find_loops(f: &Function) -> Vec<Loop> {
    if !has_cycle(f) {
        return Vec::new();
    }
    let dom = DomTree::compute(f);
    let preds = predecessors(f);
    let mut loops = Vec::new();
    for &h in &dom.rpo {
        let mut latches: Vec<Block> = preds[h.index()].iter().copied().filter(|&p| dom.dominates(h, p)).collect();
        latches.dedup();
        if latches.is_empty() {
            continue;
        }
        let mut member = vec![false; f.blocks.len()];
        member[h.index()] = true;
        let mut work = latches.clone();
        while let Some(b) = work.pop() {
            if member[b.index()] || !dom.is_reachable(b) {
                continue;
            }
            member[b.index()] = true;
            work.extend(preds[b.index()].iter().copied());
        }
        let blocks = f.layout.iter().copied().filter(|b| member[b.index()]).collect();
        loops.push(Loop { header: h, blocks, latches, member });
    }
    let position: Vec<usize> = {
        let mut p = vec![usize::MAX; f.blocks.len()];
        for (i, b) in f.layout.iter().enumerate() {
            p[b.index()] = i;
        }
        p
    };
    loops.sort_by_key(|l: &Loop| (l.blocks.len(), position[l.header.index()]));
    loops
}

/// Does the reachable CFG contain a cycle? A cycle needs an edge to a block
/// that is not later in reverse post-order; checking that is much cheaper
/// than the dominator tree, and most functions have no loop at all.
pub fn has_cycle(f: &Function) -> bool {
    let rpo = frc_ir::cfg::reverse_postorder(f);
    let mut num = vec![usize::MAX; f.blocks.len()];
    for (i, b) in rpo.iter().enumerate() {
        num[b.index()] = i;
    }
    rpo.iter().any(|&b| f.terminator(b).is_some_and(|t| t.successors().any(|s| num[s.index()] <= num[b.index()])))
}

/// The preheader of `l`: its only predecessor outside the loop, when that
/// block ends in an unconditional branch to the header.
pub fn preheader(f: &Function, l: &Loop) -> Option<Block> {
    let preds = predecessors(f);
    let mut outside: Vec<Block> = preds[l.header.index()].iter().copied().filter(|p| !l.contains(*p)).collect();
    outside.dedup();
    match outside.as_slice() {
        [p] if matches!(f.terminator(*p), Some(Terminator::Br { target, .. }) if *target == l.header) => Some(*p),
        _ => None,
    }
}

/// Give every loop a preheader. Returns `true` if blocks were added (the
/// loops must then be computed again).
pub fn ensure_preheaders(f: &mut Function) -> bool {
    if !has_cycle(f) {
        return false;
    }
    let mut changed = false;
    loop {
        let loops = find_loops(f);
        let Some(l) = loops.iter().find(|l| preheader(f, l).is_none()) else { return changed };
        insert_preheader(f, l);
        changed = true;
    }
}

fn insert_preheader(f: &mut Function, l: &Loop) {
    let h = l.header;
    let preds = predecessors(f);
    let mut outside: Vec<Block> = preds[h.index()].iter().copied().filter(|p| !l.contains(*p)).collect();
    outside.sort();
    outside.dedup();
    let ph = f.create_detached_block();
    let types: Vec<_> = f.block(h).params.iter().map(|&p| f.value_type(p)).collect();
    let args: Vec<_> = types.into_iter().map(|t| f.append_block_param(ph, t)).collect();
    for p in outside {
        if let Some(t) = f.block_mut(p).term.as_mut() {
            t.retarget(h, ph);
        }
    }
    f.set_terminator(ph, Terminator::Br { target: h, args });
    let pos = f.layout.iter().position(|&b| b == h).expect("header in layout");
    // When the header is the entry block (its implicit predecessor is the
    // caller), the preheader goes in front of it and becomes the entry: the
    // function parameters are then its parameters.
    f.layout.insert(pos, ph);
}

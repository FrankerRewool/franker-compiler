//! Common subexpression elimination over the dominator tree, plus
//! redundant-load elimination and store-to-load forwarding.
//!
//! **Memory values across blocks.** A forward data flow over the CFG
//! computes, for the start of every block, the memory locations (pointer
//! value, offset, type) whose content is a known SSA value on *every* path
//! reaching it: the same value from each predecessor (a load's result or
//! a stored value), with nothing on the way that may write the location
//! (alias analysis, TBAA included; calls, `memcpy`/`memset`, `va_start` as
//! the alias analysis says; a volatile access forgets everything). A call
//! also forgets float and vector values (see [`in_xmm`]). The
//! value is then defined on every path from the entry — its definition
//! dominates the block — so a load there can be replaced by it. Loops are
//! handled by the usual optimistic iteration (back edges ignored until
//! their source has been seen, then intersected) to the fixed point.
//! Within a block the walk below goes on from that set exactly as it did
//! from an empty one. Functions of more than [`MAX_FLOW_BLOCKS`] blocks
//! keep the block-local form (`FRCC_DISABLE_PASSES=cse-blocks` too).

use super::replace_uses;
use crate::analysis::alias::{Alias, Loc};
use crate::FunctionPass;
use frc_ir::cfg::{predecessors, reverse_postorder, DomTree};
use frc_ir::{Block, CastOp, Inst, FloatBinOp, FloatCC, FuncRef, Function, GlobalRef, InstKind, IntBinOp, IntCC, Module, StackSlot, Type, Value};
use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct Cse;

/// Blocks at most for the data flow of memory values across blocks.
const MAX_FLOW_BLOCKS: usize = 4000;
/// Rounds of that data flow at most (it converges in a few; past this the
/// function keeps the block-local form).
const MAX_FLOW_ROUNDS: usize = 64;

/// Known memory values: (pointer, offset, type) -> (value, location).
type Avail = HashMap<(Value, i32, Type), (Value, Loc)>;

/// One memory effect of a block, for the data flow (computed once).
enum Event {
    /// A load of a location (key) giving a value.
    Load((Value, i32, Type), Value, Loc),
    /// A store of a value to a location.
    Store((Value, i32, Type), Value, Loc),
    /// A call (`true`) or `memcpy`/`memset`/`va_start`: forgets what it
    /// may write (a call: and float values, see [`in_xmm`]).
    Clobber(Inst, bool),
    /// A volatile access: forgets everything.
    Clear,
}

/// The memory effects of block `b`, in order.
fn events(f: &Function, alias: &Alias, b: Block) -> Vec<Event> {
    let mut ev = Vec::new();
    for &i in &f.block(b).insts {
        let d = f.inst(i);
        match &d.kind {
            InstKind::Load { ptr, offset, volatile: false } => {
                let r = d.result.expect("load result");
                ev.push(Event::Load((*ptr, *offset, f.value_type(r)), r, alias.access_loc(f, i).expect("load")));
            }
            InstKind::Store { value, ptr, offset, volatile: false } => {
                ev.push(Event::Store((*ptr, *offset, f.value_type(*value)), *value, alias.access_loc(f, i).expect("store")));
            }
            InstKind::Call { .. } | InstKind::CallIndirect { .. } | InstKind::Asm(_) => ev.push(Event::Clobber(i, true)),
            InstKind::Memcpy { .. } | InstKind::Memset { .. } | InstKind::VaStart { .. } => ev.push(Event::Clobber(i, false)),
            kind if kind.is_atomic() => ev.push(Event::Clobber(i, false)),
            InstKind::Load { .. } | InstKind::Store { .. } => ev.push(Event::Clear),
            _ => {}
        }
    }
    ev
}

/// What a block's memory effects do to the known memory values (the same
/// rules as the walk in `run`, without rewriting anything).
fn transfer(f: &Function, alias: &Alias, ev: &[Event], avail: &mut Avail) {
    for e in ev {
        match e {
            Event::Load(k, r, loc) => {
                avail.entry(*k).or_insert((*r, *loc));
            }
            Event::Store(k, v, loc) => {
                avail.retain(|_, (_, l)| !alias.may_alias(l, loc));
                avail.insert(*k, (*v, *loc));
            }
            Event::Clobber(i, call) => avail.retain(|_, (v, l)| !alias.writes(f, *i, l) && !(*call && in_xmm(f, *v))),
            Event::Clear => avail.clear(),
        }
    }
}

/// A float or vector value: SysV keeps no XMM register across a call, so
/// such a value used after a call is stored before it and loaded after it
/// — loading it from its memory again costs less. Calls forget them
/// (measured: `struct_abi` 3 % slower when they were kept; integer values
/// can take callee-saved registers and stay).
fn in_xmm(f: &Function, v: Value) -> bool {
    let t = f.value_type(v);
    t.is_float() || t.is_vector()
}

/// Is some location loaded in one block and loaded or stored in another?
/// Otherwise the flow cannot replace anything (the cleanup runs `cse` many
/// times; after the first, this is the common case).
fn worth_a_flow(f: &Function) -> bool {
    // (pointer, offset, type) -> (first block it is accessed in, loaded
    // somewhere)
    let mut seen: HashMap<(Value, i32, Type), (Block, bool)> = HashMap::new();
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            let d = f.inst(i);
            let (k, load) = match &d.kind {
                InstKind::Load { ptr, offset, volatile: false } => ((*ptr, *offset, f.value_type(d.result.expect("load result"))), true),
                InstKind::Store { value, ptr, offset, volatile: false } => ((*ptr, *offset, f.value_type(*value)), false),
                _ => continue,
            };
            match seen.get_mut(&k) {
                None => {
                    seen.insert(k, (b, load));
                }
                Some((first, loaded)) => {
                    if *first != b && (load || *loaded) {
                        return true;
                    }
                    *loaded |= load;
                }
            }
        }
    }
    false
}

/// The same locations with the same values?
fn same(a: &Avail, b: &Avail) -> bool {
    a.len() == b.len() && a.iter().all(|(k, (v, _))| b.get(k).is_some_and(|(w, _)| w == v))
}

/// The known memory values at the start of every reachable block (module
/// comment), or `None` when the function is too large or the flow does
/// not settle in time.
fn entry_values(f: &Function, alias: &Alias, entry: Block) -> Option<Vec<Avail>> {
    if f.layout.len() > MAX_FLOW_BLOCKS || !worth_a_flow(f) {
        return None;
    }
    let rpo = reverse_postorder(f);
    let preds = predecessors(f);
    let n = f.blocks.len();
    let mut evs: Vec<Vec<Event>> = (0..n).map(|_| Vec::new()).collect();
    for &b in &rpo {
        evs[b.index()] = events(f, alias, b);
    }
    // Without a cycle every predecessor comes first in reverse postorder:
    // one round is exact.
    let rounds = if crate::analysis::loops::has_cycle(f) { MAX_FLOW_ROUNDS } else { 1 };
    let mut ins: Vec<Avail> = vec![Avail::new(); n];
    let mut outs: Vec<Option<Avail>> = vec![None; n];
    for _ in 0..rounds {
        let mut changed = false;
        for &b in &rpo {
            let inn = if b == entry {
                Avail::new()
            } else {
                // The values every predecessor seen so far agrees on.
                let mut seen = preds[b.index()].iter().filter_map(|p| outs[p.index()].as_ref());
                let Some(first) = seen.next() else { continue };
                let mut inn = first.clone();
                for o in seen {
                    inn.retain(|k, (v, _)| o.get(k).is_some_and(|(w, _)| w == v));
                }
                inn
            };
            let mut out = inn.clone();
            transfer(f, alias, &evs[b.index()], &mut out);
            ins[b.index()] = inn;
            if !outs[b.index()].as_ref().is_some_and(|o| same(o, &out)) {
                outs[b.index()] = Some(out);
                changed = true;
            }
        }
        if !changed || rounds == 1 {
            return Some(ins);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Iconst(Type, i64),
    Fconst(Type, u64),
    F80const(u128),
    IBin(IntBinOp, Value, Value, Type),
    FBin(FloatBinOp, Value, Value, Type),
    Unary(u8, Value, Type),
    Icmp(IntCC, Value, Value),
    Fcmp(FloatCC, Value, Value),
    Cast(CastOp, Value, Type),
    Select(Value, Value, Value),
    PtrAdd(Value, Value),
    StackAddr(StackSlot),
    GlobalAddr(GlobalRef),
    FuncAddr(FuncRef),
    FrameAddr,
    ReturnAddr,
}

fn key_of(kind: &InstKind, ty: Type) -> Option<Key> {
    let ord = |a: Value, b: Value| if a <= b { (a, b) } else { (b, a) };
    Some(match kind {
        InstKind::Iconst(v) => Key::Iconst(ty, *v),
        InstKind::Fconst(v) => Key::Fconst(ty, v.to_bits()),
        InstKind::F80const(v) => Key::F80const(v.to_bits()),
        InstKind::IntBinary { op, lhs, rhs } => {
            let (a, b) = if op.is_commutative() { ord(*lhs, *rhs) } else { (*lhs, *rhs) };
            Key::IBin(*op, a, b, ty)
        }
        InstKind::FloatBinary { op, lhs, rhs } => {
            let (a, b) = if matches!(op, FloatBinOp::Fadd | FloatBinOp::Fmul) { ord(*lhs, *rhs) } else { (*lhs, *rhs) };
            Key::FBin(*op, a, b, ty)
        }
        InstKind::Ineg(v) => Key::Unary(0, *v, ty),
        InstKind::Bnot(v) => Key::Unary(1, *v, ty),
        InstKind::Fneg(v) => Key::Unary(2, *v, ty),
        InstKind::Fsqrt(v) => Key::Unary(3, *v, ty),
        InstKind::IntUnary { op, arg } => Key::Unary(4 + *op as u8, *arg, ty),
        InstKind::FrameAddr => Key::FrameAddr,
        InstKind::ReturnAddr => Key::ReturnAddr,
        InstKind::Icmp { cc, lhs, rhs } => {
            let (a, b) = if matches!(cc, IntCC::Eq | IntCC::Ne) { ord(*lhs, *rhs) } else { (*lhs, *rhs) };
            Key::Icmp(*cc, a, b)
        }
        InstKind::Fcmp { cc, lhs, rhs } => Key::Fcmp(*cc, *lhs, *rhs),
        InstKind::Cast { op, arg } => Key::Cast(*op, *arg, ty),
        InstKind::Select { cond, then, els } => Key::Select(*cond, *then, *els),
        InstKind::PtrAdd { ptr, offset } => Key::PtrAdd(*ptr, *offset),
        InstKind::StackAddr(s) => Key::StackAddr(*s),
        InstKind::GlobalAddr(g) => Key::GlobalAddr(*g),
        InstKind::FuncAddr(fr) => Key::FuncAddr(*fr),
        _ => return None,
    })
}

impl FunctionPass for Cse {
    fn name(&self) -> &'static str {
        "cse"
    }

    fn run(&self, f: &mut Function, m: &Module) -> bool {
        let Some(entry) = f.entry() else { return false };
        let dom = DomTree::compute(f);
        let alias = Alias::compute(f, m);
        let mut children: Vec<Vec<Block>> = vec![Vec::new(); f.blocks.len()];
        for &b in &f.layout {
            if let Some(d) = dom.idom(b) {
                children[d.index()].push(b);
            }
        }
        let flow = if crate::disabled("cse-blocks") { None } else { entry_values(f, &alias, entry) };
        let mut table: HashMap<Key, Value> = HashMap::new();
        let mut replace: HashMap<Value, Value> = HashMap::new();
        let resolve = |replace: &HashMap<Value, Value>, mut v: Value| {
            while let Some(&r) = replace.get(&v) {
                v = r;
            }
            v
        };
        enum Step {
            Enter(Block),
            Exit(Vec<Key>),
        }
        let mut work = vec![Step::Enter(entry)];
        while let Some(step) = work.pop() {
            match step {
                Step::Exit(keys) => {
                    for k in keys {
                        table.remove(&k);
                    }
                }
                Step::Enter(b) => {
                    let mut added = Vec::new();
                    // (ptr, offset, type) -> known value of that memory,
                    // and the memory it is: what every path to the block
                    // agrees on (in terms of the values that replaced
                    // others so far — the dominators are done), or nothing.
                    let mut avail = Avail::new();
                    if let Some(ins) = &flow {
                        for (&(p, o, t), &(v, l)) in &ins[b.index()] {
                            // Two pointers made one by CSE may meet: keep the
                            // older value (equal content; independent of the
                            // map's order, so the output is deterministic).
                            let (k, v) = ((resolve(&replace, p), o, t), resolve(&replace, v));
                            match avail.get(&k) {
                                Some(&(w, _)) if w.index() <= v.index() => {}
                                _ => {
                                    avail.insert(k, (v, l));
                                }
                            }
                        }
                    }
                    let insts = f.block(b).insts.clone();
                    let mut kept = Vec::with_capacity(insts.len());
                    for i in insts {
                        // Canonicalize operands first.
                        {
                            let d = f.inst_mut(i);
                            for op in d.kind.operands_mut() {
                                *op = resolve(&replace, *op);
                            }
                        }
                        let d = f.inst(i).clone();
                        match &d.kind {
                            InstKind::Load { ptr, offset, volatile: false } => {
                                let r = d.result.expect("load result");
                                let ty = f.value_type(r);
                                let k = (*ptr, *offset, ty);
                                if let Some(&(v, _)) = avail.get(&k) {
                                    replace.insert(r, v);
                                    continue;
                                }
                                avail.insert(k, (r, alias.access_loc(f, i).expect("load")));
                            }
                            InstKind::Store { value, ptr, offset, volatile: false } => {
                                // Only memory the store may overlap is
                                // forgotten (alias analysis).
                                let ty = f.value_type(*value);
                                let loc = alias.access_loc(f, i).expect("store");
                                avail.retain(|_, (_, l)| !alias.may_alias(l, &loc));
                                avail.insert((*ptr, *offset, ty), (*value, loc));
                            }
                            kind @ (InstKind::Call { .. } | InstKind::CallIndirect { .. } | InstKind::Memcpy { .. } | InstKind::Memset { .. } | InstKind::VaStart { .. } | InstKind::Asm(_))
                            | kind @ (InstKind::AtomicLoad { .. } | InstKind::AtomicStore { .. } | InstKind::AtomicRmw { .. } | InstKind::AtomicCas { .. } | InstKind::Fence { .. }) => {
                                let _ = kind;
                                let call = matches!(d.kind, InstKind::Call { .. } | InstKind::CallIndirect { .. } | InstKind::Asm(_));
                                avail.retain(|_, (v, l)| !alias.writes(f, i, l) && !(call && in_xmm(f, *v)));
                            }
                            InstKind::Load { .. } | InstKind::Store { .. } => {
                                avail.clear();
                            }
                            kind => {
                                if let Some(r) = d.result {
                                    if let Some(key) = key_of(kind, f.value_type(r)) {
                                        if let Some(&v) = table.get(&key) {
                                            replace.insert(r, v);
                                            continue;
                                        }
                                        table.insert(key.clone(), r);
                                        added.push(key);
                                    }
                                }
                            }
                        }
                        kept.push(i);
                    }
                    f.block_mut(b).insts = kept;
                    work.push(Step::Exit(added));
                    for &c in children[b.index()].iter().rev() {
                        work.push(Step::Enter(c));
                    }
                }
            }
        }
        let changed = !replace.is_empty();
        replace_uses(f, &replace);
        changed
    }
}

//! Dead store elimination: stores overwritten before any possible read
//! (block-local), and all writes to stack slots that are never read.

use crate::FunctionPass;
use frc_ir::{Function, Inst, InstKind, Module, StackSlot, Value};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default)]
pub struct Dse;

impl FunctionPass for Dse {
    fn name(&self) -> &'static str {
        "dse"
    }

    fn run(&self, f: &mut Function, _m: &Module) -> bool {
        let mut dead: HashSet<Inst> = HashSet::new();
        // 1. Overwritten stores within a block.
        for &b in &f.layout {
            let mut pending: HashMap<(Value, i32), (Inst, u64)> = HashMap::new();
            for &i in &f.block(b).insts {
                match &f.inst(i).kind {
                    InstKind::Store { value, ptr, offset, volatile: false } => {
                        let size = f.value_type(*value).bytes();
                        if let Some((prev, psize)) = pending.get(&(*ptr, *offset)) {
                            if *psize <= size {
                                dead.insert(*prev);
                            }
                        }
                        pending.insert((*ptr, *offset), (i, size));
                    }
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
                    | InstKind::PtrAdd { .. }
                    | InstKind::StackAddr(_)
                    | InstKind::GlobalAddr(_)
                    | InstKind::FuncAddr(_) => {}
                    // Anything that may read memory (or is volatile) ends
                    // the window.
                    _ => pending.clear(),
                }
            }
        }
        // 2. Stack slots that are only ever written.
        let mut derived: HashMap<Value, StackSlot> = HashMap::new();
        for &b in &f.layout {
            for &i in &f.block(b).insts {
                if let (InstKind::StackAddr(s), Some(r)) = (&f.inst(i).kind, f.inst(i).result) {
                    derived.insert(r, *s);
                }
            }
        }
        // Follow ptr_add chains to a fixpoint (layout order may not be
        // dominance order).
        loop {
            let mut grew = false;
            for &b in &f.layout {
                for &i in &f.block(b).insts {
                    if let (InstKind::PtrAdd { ptr, .. }, Some(r)) = (&f.inst(i).kind, f.inst(i).result) {
                        if let Some(&s) = derived.get(ptr) {
                            if derived.insert(r, s).is_none() {
                                grew = true;
                            }
                        }
                    }
                }
            }
            if !grew {
                break;
            }
        }
        let mut read: HashSet<StackSlot> = HashSet::new();
        let mut writes: HashMap<StackSlot, Vec<Inst>> = HashMap::new();
        for &b in &f.layout {
            for &i in &f.block(b).insts {
                let kind = &f.inst(i).kind;
                match kind {
                    InstKind::Store { value, ptr, volatile: false, .. } => {
                        if let Some(s) = derived.get(value) {
                            read.insert(*s); // address escapes
                        }
                        if let Some(s) = derived.get(ptr) {
                            writes.entry(*s).or_default().push(i);
                        }
                    }
                    InstKind::Memset { dst, .. } | InstKind::VaStart { ap: dst } => {
                        if let Some(s) = derived.get(dst) {
                            writes.entry(*s).or_default().push(i);
                        }
                    }
                    InstKind::Memcpy { dst, src, .. } => {
                        if let Some(s) = derived.get(src) {
                            read.insert(*s);
                        }
                        if let Some(s) = derived.get(dst) {
                            writes.entry(*s).or_default().push(i);
                        }
                    }
                    InstKind::PtrAdd { offset, .. } => {
                        if let Some(s) = derived.get(offset) {
                            read.insert(*s);
                        }
                    }
                    InstKind::StackAddr(_) => {}
                    k => {
                        for op in k.operands() {
                            if let Some(s) = derived.get(&op) {
                                read.insert(*s);
                            }
                        }
                    }
                }
            }
            if let Some(t) = f.terminator(b) {
                for op in t.operands() {
                    if let Some(s) = derived.get(&op) {
                        read.insert(*s);
                    }
                }
            }
        }
        for (s, ws) in writes {
            if !read.contains(&s) {
                dead.extend(ws);
            }
        }
        if dead.is_empty() {
            return false;
        }
        for b in f.layout.clone() {
            f.block_mut(b).insts.retain(|i| !dead.contains(i));
        }
        true
    }
}

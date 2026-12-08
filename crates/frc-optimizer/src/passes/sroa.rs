//! Scalar replacement of aggregates: a stack slot that does not escape and
//! is only accessed by loads and stores at constant offsets is split into
//! one slot per accessed field, which `mem2reg` can then promote.
//!
//! A slot is split only when the accessed ranges are pairwise equal (same
//! offset and type) or disjoint; type punning (a field read with another
//! type or width) keeps the slot whole. Slots used by `memcpy`/`memset`
//! or by volatile accesses are not split.

use crate::analysis::alias::{Alias, Base};
use crate::FunctionPass;
use frc_ir::{Function, Inst, InstKind, Module, StackSlot, Type};
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub struct Sroa;

/// One access of a slot: the instruction, its byte offset and type.
struct Access {
    inst: Inst,
    offset: i64,
    ty: Type,
}

impl FunctionPass for Sroa {
    fn name(&self) -> &'static str {
        "sroa"
    }

    fn run(&self, f: &mut Function, m: &Module) -> bool {
        if f.is_declaration() || f.stack_slots.is_empty() {
            return false;
        }
        let alias = Alias::compute(f, m);
        let nslots = f.stack_slots.len();
        let mut accesses: Vec<Vec<Access>> = (0..nslots).map(|_| Vec::new()).collect();
        let mut splittable: Vec<bool> = (0..nslots).map(|s| !alias.escaped(StackSlot(s as u32))).collect();
        for &b in &f.layout {
            for &i in &f.block(b).insts {
                let d = f.inst(i);
                let (ptr, off, ty, volatile) = match &d.kind {
                    InstKind::Load { ptr, offset, volatile } => (*ptr, *offset, f.value_type(d.result.expect("load result")), *volatile),
                    InstKind::Store { value, ptr, offset, volatile } => (*ptr, *offset, f.value_type(*value), *volatile),
                    InstKind::Memcpy { dst, src, .. } => {
                        for v in [*dst, *src] {
                            if let Base::Slot(s) = alias.ptr(v).base {
                                splittable[s.index()] = false;
                            }
                        }
                        continue;
                    }
                    InstKind::Memset { dst, .. } | InstKind::VaStart { ap: dst } => {
                        if let Base::Slot(s) = alias.ptr(*dst).base {
                            splittable[s.index()] = false;
                        }
                        continue;
                    }
                    _ => continue,
                };
                let p = alias.ptr(ptr);
                let Base::Slot(s) = p.base else { continue };
                match p.offset.and_then(|o| o.checked_add(i64::from(off))) {
                    Some(o) if !volatile && o >= 0 && (o as u64) + ty.bytes() <= f.stack_slots[s.index()].size => {
                        accesses[s.index()].push(Access { inst: i, offset: o, ty });
                    }
                    _ => splittable[s.index()] = false,
                }
            }
        }
        // Accesses to rewrite: instruction index -> new slot.
        let mut rewrite: Vec<Option<StackSlot>> = vec![None; f.insts.len()];
        for s in 0..nslots {
            if !splittable[s] || accesses[s].is_empty() {
                continue;
            }
            // Distinct fields: (offset, type) -> new slot.
            let mut fields: BTreeMap<(i64, u64), Type> = BTreeMap::new();
            let mut ok = true;
            for a in &accesses[s] {
                match fields.get(&(a.offset, a.ty.bytes())) {
                    Some(t) if *t != a.ty => ok = false,
                    _ => {
                        fields.insert((a.offset, a.ty.bytes()), a.ty);
                    }
                }
            }
            // Fields must not overlap.
            let ranges: Vec<(i64, u64)> = fields.keys().copied().collect();
            for w in ranges.windows(2) {
                if w[0].0 + w[0].1 as i64 > w[1].0 {
                    ok = false;
                }
            }
            if !ok {
                continue;
            }
            // Already a single scalar covering the slot: mem2reg's job.
            if fields.len() == 1 && ranges[0] == (0, f.stack_slots[s].size) {
                continue;
            }
            let align = f.stack_slots[s].align;
            let name = f.slot_name(StackSlot(s as u32)).map(str::to_string);
            let mut new_slot: BTreeMap<(i64, u64), StackSlot> = BTreeMap::new();
            for (&(off, size), _) in &fields {
                let field_align = size.min(align).max(1);
                let ns = f.create_stack_slot(size, field_align);
                if let Some(n) = &name {
                    f.set_slot_name(ns, format!("{n}.{off}"));
                }
                new_slot.insert((off, size), ns);
            }
            for a in &accesses[s] {
                rewrite[a.inst.index()] = Some(new_slot[&(a.offset, a.ty.bytes())]);
            }
        }
        if rewrite.iter().all(Option::is_none) {
            return false;
        }
        // Each rewritten access gets the address of its field slot right
        // in front of it (one pass over every block).
        for b in f.layout.clone() {
            let old = std::mem::take(&mut f.block_mut(b).insts);
            let mut new = Vec::with_capacity(old.len());
            for i in old {
                if let Some(ns) = rewrite.get(i.index()).copied().flatten() {
                    let (ai, addr) = f.create_inst(InstKind::StackAddr(ns), Some(Type::Ptr));
                    let addr = addr.expect("stack_addr result");
                    new.push(ai);
                    match &mut f.inst_mut(i).kind {
                        InstKind::Load { ptr, offset, .. } | InstKind::Store { ptr, offset, .. } => {
                            *ptr = addr;
                            *offset = 0;
                        }
                        _ => unreachable!("accesses are loads and stores"),
                    }
                }
                new.push(i);
            }
            f.block_mut(b).insts = new;
        }
        true
    }
}

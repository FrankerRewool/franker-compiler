//! Loop-invariant code motion.
//!
//! Instructions of a loop whose operands are all defined outside the loop
//! (or hoisted already) move to the loop's preheader when that is safe:
//!
//! * pure instructions that cannot trap (no division by a non-constant);
//! * non-volatile loads whose memory no instruction of the loop may write
//!   (alias analysis) and that cannot fault where they are placed: either
//!   the address is inside a known object, or the load is in the header
//!   (which runs whenever the preheader does).
//!
//! Inner loops are handled first, so an instruction can leave a whole
//! nest one level at a time.

use crate::analysis::alias::Alias;
use crate::analysis::loops::{ensure_preheaders, find_loops, preheader};
use crate::FunctionPass;
use frc_ir::{Function, Inst, InstKind, Module, Value};

#[derive(Debug, Default)]
pub struct Licm;

/// Can this instruction run where it would not have run before (before
/// the loop, also when the loop body would not have executed)? Loads are
/// decided separately.
pub(crate) fn speculatable(f: &Function, kind: &InstKind) -> bool {
    match kind {
        InstKind::IntBinary { op, rhs, .. } if op.can_trap() => {
            // Division by a constant that is neither 0 nor -1 (the
            // overflowing `MIN / -1`) cannot trap.
            matches!(crate::analysis::alias::const_value(f, *rhs), Some(c) if c != 0 && c != -1)
        }
        InstKind::Load { .. } | InstKind::Store { .. } | InstKind::Call { .. } | InstKind::CallIndirect { .. } | InstKind::Memcpy { .. } | InstKind::Memset { .. } | InstKind::VaStart { .. } | InstKind::Result2(_) | InstKind::Asm(_) => false,
        kind if kind.is_atomic() => false,
        _ => kind.is_pure(),
    }
}

impl FunctionPass for Licm {
    fn name(&self) -> &'static str {
        "licm"
    }

    fn needs_cleanup(&self) -> bool {
        false
    }

    fn run(&self, f: &mut Function, m: &Module) -> bool {
        if f.is_declaration() {
            return false;
        }
        // A preheader created here and not used is merged away again by
        // simplify-cfg; only moved instructions count as a change, so the
        // pipeline does not iterate on that.
        ensure_preheaders(f);
        let loops = find_loops(f);
        if loops.is_empty() {
            return false;
        }
        let mut changed = false;
        let rpo = frc_ir::cfg::reverse_postorder(f);
        let alias = Alias::compute(f, m);
        // Block of every value's definition (None for values outside the
        // layout).
        let mut def_block = vec![None; f.values.len()];
        for &b in &f.layout {
            for &p in &f.block(b).params {
                def_block[p.index()] = Some(b);
            }
            for &i in &f.block(b).insts {
                if let Some(r) = f.inst(i).result {
                    def_block[r.index()] = Some(b);
                }
            }
        }
        for l in &loops {
            let Some(ph) = preheader(f, l) else { continue };
            // Memory written anywhere in the loop.
            let mut writers: Vec<Inst> = Vec::new();
            for &b in &l.blocks {
                for &i in &f.block(b).insts {
                    if !matches!(alias.effect(f, i), crate::analysis::alias::Effect::None | crate::analysis::alias::Effect::Read(_) | crate::analysis::alias::Effect::CallRead) {
                        writers.push(i);
                    }
                }
            }
            let invariant = |def_block: &[Option<frc_ir::Block>], v: Value| def_block[v.index()].is_none_or(|b| !l.contains(b));
            let order: Vec<_> = rpo.iter().copied().filter(|b| l.contains(*b)).collect();
            let mut hoisted: Vec<Inst> = Vec::new();
            for b in order {
                let insts = f.block(b).insts.clone();
                let mut kept = Vec::with_capacity(insts.len());
                for i in insts {
                    let d = f.inst(i);
                    let operands_invariant = d.kind.operands().all(|v| invariant(&def_block, v));
                    let hoist = operands_invariant
                        && match &d.kind {
                            InstKind::Load { volatile: false, .. } => {
                                let crate::analysis::alias::Effect::Read(loc) = alias.effect(f, i) else { unreachable!("load reads") };
                                let safe = b == l.header || alias.in_bounds(&loc);
                                safe && !writers.iter().any(|&w| alias.writes(f, w, &loc))
                            }
                            kind => speculatable(f, kind),
                        };
                    if hoist {
                        hoisted.push(i);
                        if let Some(r) = d.result {
                            def_block[r.index()] = Some(ph);
                        }
                    } else {
                        kept.push(i);
                    }
                }
                f.block_mut(b).insts = kept;
            }
            if !hoisted.is_empty() {
                f.block_mut(ph).insts.extend(hoisted);
                changed = true;
            }
        }
        changed
    }
}

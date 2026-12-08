//! Inline `asm` statements (docs/COMPAT_AUDIT.md §33, step G11).
//!
//! An `asm` becomes one FIR `asm` instruction (docs/FIR.md "Inline
//! assembly"):
//!
//! * a register or flag output gets a temporary stack slot: the backend
//!   stores the register there after the template, and the value is then
//!   assigned to the output's place like any assignment (a bit-field, a
//!   `volatile` or `_Atomic` object, a struct of 1, 2, 4 or 8 bytes);
//! * a memory output or input passes the object's address;
//! * a register input passes its value (a struct's bytes as an integer);
//! * the input a `+` output adds is the place's value before the `asm`;
//! * an input tied to a memory output is that output's own object (gcc;
//!   sema checks it), so it adds nothing;
//! * `asm goto` has an `i32` result (0: the template fell through, k + 1:
//!   it jumped to label k) that a `switch` after the outputs dispatches on.
//!
//! The registers are given by `frc_ir::asm::allocate`, the function both
//! backends use: when the operands do not fit, the statement is reported
//! here with gcc's message.

use crate::{FnCtx, Lowerer};
use frc_diagnostics::Span;
use frc_ir::{AsmClobbers, AsmData, AsmOperand, AsmOperandKind as K, Block, Type, Value};
use frc_sema::hir::{self, AsmKind, Expr};
use frc_sema::types::TypeKind;

impl Lowerer<'_> {
    /// A struct, union or array: copied as bytes, a register holds them.
    fn asm_bytes(&self, e: &Expr) -> bool {
        // (A `_Complex float` in a register: its 8 bytes, as gcc's SCmode.)
        matches!(self.types.kind(e.type_id()), TypeKind::Record(_) | TypeKind::Array(..) | TypeKind::Complex(_))
    }

    fn asm_size(&self, e: &Expr) -> u32 {
        self.types.size_of(e.type_id()).map_or(0, |s| u32::try_from(s).unwrap_or(u32::MAX))
    }

    /// The value of a register operand: a scalar's value, the bytes of a
    /// struct, array or `_Complex float` of 1, 2, 4 or 8 bytes as an
    /// integer.
    fn asm_value(&mut self, c: &mut FnCtx, e: &Expr) -> Value {
        let v = self.expr(c, e).expect("an 'asm' operand has a value");
        if self.asm_bytes(e) {
            let size = self.asm_size(e);
            let t = Type::int_of_bits(size * 8).expect("sema: a register operand has 1, 2, 4 or 8 bytes");
            let b = c.block();
            c.f.ins(b).load(t, v, 0)
        } else {
            v
        }
    }

    /// The source location of the `asm` instruction just appended to `b`
    /// (errors of the assembler are reported there).
    fn asm_loc(c: &mut FnCtx, b: Block, span: Span) {
        if let Some(&inst) = c.f.block(b).insts.last() {
            c.f.inst_locs.insert(inst, frc_ir::SourceLoc { file: span.file.0, start: span.start, end: span.end });
        }
    }

    pub(crate) fn asm_stmt(&mut self, c: &mut FnCtx, a: &hir::AsmStmt, span: Span) {
        self.stats.asm += 1;
        let clobbers = AsmClobbers { gpr: a.clobbers.gpr, xmm: a.clobbers.xmm, memory: a.clobbers.memory, cc: a.clobbers.cc };
        if a.basic {
            let data = AsmData { template: a.template.clone(), basic: true, operands: Vec::new(), args: Vec::new(), clobbers, labels: 0 };
            let b = c.block();
            c.f.ins(b).asm(data);
            Self::asm_loc(c, b, span);
            return;
        }
        // The outputs' places, in order.
        let places: Vec<Value> = a.outputs.iter().map(|o| self.place(c, &o.place)).collect();
        let mut operands = Vec::with_capacity(a.outputs.len() + a.inputs.len());
        let mut args = Vec::new();
        // Temporary slot of each register or flag output.
        let mut temps: Vec<Option<Value>> = Vec::with_capacity(a.outputs.len());
        for (o, &addr) in a.outputs.iter().zip(&places) {
            let size = self.asm_size(&o.place);
            let kind = match o.kind {
                AsmKind::Gpr(m) => K::Gpr(m),
                AsmKind::Xmm(m) => K::Xmm(m),
                AsmKind::Mem => K::Mem,
                AsmKind::Flag(cc) => K::Flag(cc),
                AsmKind::Imm(_) | AsmKind::Tied(_) => unreachable!("sema: not an output kind"),
            };
            let arg = if kind == K::Mem {
                temps.push(None);
                addr
            } else {
                let slot = c.new_slot(u64::from(size), u64::from(size.clamp(1, 8)));
                let b = c.block();
                let t = c.slot_addr(b, slot);
                temps.push(Some(t));
                t
            };
            operands.push(AsmOperand { kind, output: true, early_clobber: o.early_clobber, size, arg: Some(args.len() as u32) });
            args.push(arg);
        }
        // Inputs (one tied to a memory output is that output's own object:
        // sema).
        for i in &a.inputs {
            let (kind, size, arg) = match (i.kind, &i.value) {
                (AsmKind::Gpr(m), Some(e)) => (K::Gpr(m), self.asm_size(e), Some(self.asm_value(c, e))),
                (AsmKind::Xmm(m), Some(e)) => (K::Xmm(m), self.asm_size(e), Some(self.asm_value(c, e))),
                (AsmKind::Mem, Some(e)) => (K::Mem, self.asm_size(e), Some(self.place(c, e))),
                (AsmKind::Imm(v), None) => (K::Imm(v), 0, None),
                (AsmKind::Tied(k), value) => {
                    let out = &a.outputs[k as usize];
                    let addr = places[k as usize];
                    match (out.kind, value) {
                        (AsmKind::Mem, None) => (K::Tied(k), self.asm_size(&out.place), None),
                        (_, Some(e)) => (K::Tied(k), self.asm_size(e), Some(self.asm_value(c, e))),
                        // The input of a `+` register output: the place's value.
                        (_, None) => {
                            let size = self.asm_size(&out.place);
                            let v = if self.asm_bytes(&out.place) {
                                let t = Type::int_of_bits(size * 8).expect("sema: a register operand has 1, 2, 4 or 8 bytes");
                                let b = c.block();
                                c.f.ins(b).load(t, addr, 0)
                            } else {
                                let lv = self.lvalue_at(&out.place, addr);
                                self.load_lv(c, &lv, None)
                            };
                            (K::Tied(k), size, Some(v))
                        }
                    }
                }
                (kind, value) => unreachable!("sema: input {kind:?} with value {}", value.is_some()),
            };
            let index = arg.map(|v| {
                args.push(v);
                args.len() as u32 - 1
            });
            operands.push(AsmOperand { kind, output: false, early_clobber: false, size, arg: index });
        }
        if let Err(msg) = frc_ir::asm::allocate(&operands, &clobbers) {
            self.stats.errors.push((span, msg));
            return;
        }
        let labels = u32::try_from(a.labels.len()).expect("at most 30 operands");
        let data = AsmData { template: a.template.clone(), basic: false, operands, args, clobbers, labels };
        let b = c.block();
        let taken = c.f.ins(b).asm(data);
        Self::asm_loc(c, b, span);
        // The outputs: from the temporary slots to their places (on every
        // path out of an `asm goto`).
        for ((o, &addr), temp) in a.outputs.iter().zip(&places).zip(&temps) {
            let Some(t) = *temp else { continue };
            let size = self.asm_size(&o.place);
            if self.asm_bytes(&o.place) {
                let b = c.block();
                c.f.ins(b).memcpy(addr, t, u64::from(size));
            } else {
                let lv = self.lvalue_at(&o.place, addr);
                let b = c.block();
                let v = c.f.ins(b).load(lv.fty, t, 0);
                self.store_lv(c, &lv, v);
            }
        }
        if let Some(r) = taken {
            let fallthrough = c.f.create_block();
            let cases: Vec<(i64, Block)> = a.labels.iter().enumerate().map(|(k, &l)| (k as i64 + 1, c.label_block(l))).collect();
            let b = c.block();
            c.f.ins(b).switch(r, fallthrough, cases);
            c.cur = None;
            c.switch_to(fallthrough);
        }
    }
}

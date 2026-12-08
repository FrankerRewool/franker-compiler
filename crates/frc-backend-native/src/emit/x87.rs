//! `long double` (`f80`) code generation with the x87 unit.
//!
//! **Values live in memory.** The register allocator gives `f80` values
//! no location; every used one has a 16-byte *home* in the frame (a
//! parameter: its incoming stack slot), of which `fstp tbyte` writes the
//! 10 significant bytes. An instruction loads its operands onto the x87
//! register stack (`fld tbyte`), computes there and pops the result to the
//! home of its value (`fstp tbyte`): the x87 stack is empty between FIR
//! instructions, so calls, branches and the allocator never see it. `fld`
//! and `fstp` of the 80-bit format copy any bit pattern unchanged (no
//! exception, even for signalling NaNs), so a value is never altered by
//! being moved.
//!
//! **Precision.** The code relies on the Linux default control word:
//! 64-bit significands, round to nearest even, every exception masked.
//! Conversions to integers set round-toward-zero around one `fistp` and
//! restore the caller's control word.
//!
//! **Calling convention** (SysV class X87): arguments in memory, at a
//! 16-byte aligned offset of the argument area; results in `st0`. A
//! `_Complex long double` result (class `COMPLEX_X87`, FIR `ret`/`ret2`
//! `f80`) is a pair: the real part in `st0`, the imaginary part in `st1`.
//!
//! A 16-byte scratch area per function holds the control words (offsets
//! 0 and 2), an f32 constant (4) and an integer or f32/f64 in transit (8).

use super::*;

impl Em<'_> {
    /// The home of `f80` value `v`, if it is used.
    pub(super) fn x87_home(&self, v: Value) -> Option<Mem> {
        self.frame.x87_home.get(v.index()).copied().flatten().map(|d| Mem::base(RBP, d))
    }

    fn x87_scratch(&self, off: i32) -> Mem {
        Mem::base(RBP, self.frame.x87_scratch + off)
    }

    pub(super) fn x87m(&mut self, op: X87MemOp, mem: Mem) {
        self.e(Inst::X87M { op, mem });
    }

    fn x87(&mut self, op: X87Op, i: u8) {
        self.e(Inst::X87 { op, i });
    }

    /// Push `f80` value `v` onto the x87 stack.
    pub(super) fn fld80(&mut self, v: Value) -> Result<(), String> {
        let m = self.x87_home(v).ok_or_else(|| format!("f80 value {v} has no home"))?;
        self.x87m(X87MemOp::FldT, m);
        Ok(())
    }

    /// Pop `st0` into the home of `v`, or drop it when `v` is unused.
    pub(super) fn fstp80(&mut self, v: Option<Value>) {
        match v.and_then(|v| self.x87_home(v)) {
            Some(m) => self.x87m(X87MemOp::FstpT, m),
            None => self.x87(X87Op::FstpSt, 0),
        }
    }

    /// The scratch area as the shared x87 sequences (`crate::x87seq`) use
    /// it: control words at 0 and 2, an f32 constant at 4, an integer at 8.
    fn x87_scratch_layout(&self) -> crate::x87seq::Scratch {
        crate::x87seq::Scratch { saved_cw: self.x87_scratch(0), trunc_cw: self.x87_scratch(2), konst: self.x87_scratch(4), int: self.x87_scratch(8) }
    }

    /// An instruction that reads or produces `f80` values (other than
    /// calls, which `call` handles).
    pub(super) fn x87_inst(&mut self, i: FInst) -> Result<(), String> {
        let f = self.f;
        let d = f.inst(i);
        let r = d.result;
        if let Some(r) = r {
            let unused = if f.value_type(r) == Type::F80 { self.x87_home(r).is_none() } else { self.loc(r) == Loc::None };
            if unused && d.kind.is_pure() && !matches!(d.kind, InstKind::Load { .. }) {
                return Ok(());
            }
        }
        match d.kind.clone() {
            InstKind::F80const(c) => {
                if let Some(m) = r.and_then(|r| self.x87_home(r)) {
                    let b = c.to_le_bytes();
                    let word = |k: usize| i32::from_le_bytes([b[k], b[k + 1], b[k + 2], b[k + 3]]);
                    let Mem::Base { base, disp } = m else { unreachable!("homes are rbp-relative") };
                    self.e(Inst::MovMI { size: Size::D, dst: m, imm: word(0) });
                    self.e(Inst::MovMI { size: Size::D, dst: Mem::base(base, disp + 4), imm: word(4) });
                    self.e(Inst::MovMI { size: Size::W, dst: Mem::base(base, disp + 8), imm: i32::from(i16::from_le_bytes([b[8], b[9]])) });
                }
            }
            InstKind::Load { ptr, offset, .. } => {
                let mem = self.mem_operand(ptr, offset, R11);
                self.x87m(X87MemOp::FldT, mem);
                self.fstp80(r);
            }
            InstKind::Store { value, ptr, offset, .. } => {
                let mem = self.mem_operand(ptr, offset, R11);
                self.fld80(value)?;
                self.x87m(X87MemOp::FstpT, mem);
            }
            InstKind::FloatBinary { op, lhs, rhs } => {
                self.fld80(lhs)?;
                self.fld80(rhs)?;
                // st1 = st1 op st0 = lhs op rhs, pop.
                let op = match op {
                    FloatBinOp::Fadd => X87Op::Faddp,
                    FloatBinOp::Fsub => X87Op::Fsubp,
                    FloatBinOp::Fmul => X87Op::Fmulp,
                    FloatBinOp::Fdiv => X87Op::Fdivp,
                };
                self.x87(op, 1);
                self.fstp80(r);
            }
            InstKind::Fneg(v) => {
                self.fld80(v)?;
                self.x87(X87Op::Fchs, 0);
                self.fstp80(r);
            }
            InstKind::Fcmp { cc, lhs, rhs } => {
                let r = r.expect("result");
                // `a ? b` with a in st0, b in st1: the flags of `ucomisd a, b`.
                let (a, b) = match cc {
                    FloatCC::Lt | FloatCC::Le => (rhs, lhs),
                    _ => (lhs, rhs),
                };
                self.fld80(b)?;
                self.fld80(a)?;
                // As gcc: the relational operators signal invalid for quiet
                // NaNs too (`fcomip`), equality does not (`fucomip`).
                let op = if matches!(cc, FloatCC::Eq | FloatCC::Ne) { X87Op::Fucomip } else { X87Op::Fcomip };
                self.x87(op, 1);
                self.x87(X87Op::FstpSt, 0);
                self.float_flags_to_bool(cc, r);
            }
            InstKind::Select { cond, then, els } => {
                // The address of the chosen home, then one load.
                let c = self.gpr(cond, RAX);
                self.e(Inst::Test { size: Size::B, a: c, b: c });
                let (t, e) = (self.x87_home(then).ok_or("f80 select operand without a home")?, self.x87_home(els).ok_or("f80 select operand without a home")?);
                self.e(Inst::Lea { dst: R11, mem: t });
                self.e(Inst::Lea { dst: RAX, mem: e });
                self.e(Inst::Cmov { cc: Cond::E, size: Size::Q, dst: R11, src: Rm::R(RAX) });
                self.x87m(X87MemOp::FldT, Mem::base(R11, 0));
                self.fstp80(r);
            }
            InstKind::Cast { op, arg } => self.x87_cast(op, arg, r.expect("result"))?,
            // The second `f80` result of a call (`_Complex long double`'s
            // imaginary part): `call` popped it to this value's home.
            InstKind::Result2(_) => {}
            other => {
                let name = format!("{other:?}");
                let name = name.split([' ', '(', '{']).next().unwrap_or_default().to_string();
                return Err(format!("franker-native: instruction '{name}' on f80 (long double) values is not supported"));
            }
        }
        Ok(())
    }

    fn x87_cast(&mut self, op: CastOp, arg: Value, r: Value) -> Result<(), String> {
        let f = self.f;
        let (from, to) = (f.value_type(arg), f.value_type(r));
        match op {
            CastOp::Sitofp | CastOp::Uitofp => {
                // The integer, extended to 64 bits, through memory.
                let fb = from.bits();
                self.copy_to(R11, arg);
                let signed = op == CastOp::Sitofp && from != Type::I1;
                match (signed, fb) {
                    (true, 8) => self.e(Inst::Movsx { from: Size::B, to: Size::Q, dst: R11, src: Rm::R(R11) }),
                    (true, 16) => self.e(Inst::Movsx { from: Size::W, to: Size::Q, dst: R11, src: Rm::R(R11) }),
                    (true, 32) => self.e(Inst::Movsx { from: Size::D, to: Size::Q, dst: R11, src: Rm::R(R11) }),
                    (false, 1 | 8) => self.e(Inst::Movzx { from: Size::B, dst: R11, src: Rm::R(R11) }),
                    (false, 16) => self.e(Inst::Movzx { from: Size::W, dst: R11, src: Rm::R(R11) }),
                    (false, 32) => self.e(Inst::MovRR { size: Size::D, dst: R11, src: R11 }),
                    _ => {}
                }
                let tmp = self.x87_scratch(8);
                self.e(Inst::MovMR { size: Size::Q, dst: tmp, src: R11 });
                self.x87m(X87MemOp::FildQ, tmp);
                if op == CastOp::Uitofp && fb == 64 {
                    // `fild` read it as signed.
                    let konst = self.x87_scratch(4);
                    for i in crate::x87seq::from_u64_fixup(&mut self.code, R11, konst) {
                        self.e(i);
                    }
                }
                self.fstp80(Some(r));
            }
            CastOp::Fptosi | CastOp::Fptoui => self.x87_to_int(op == CastOp::Fptosi, arg, r)?,
            CastOp::Fpromote => {
                // f32/f64 → f80 (exact; an f32/f64 signalling NaN is quieted,
                // as by C's conversion).
                let double = from == Type::F64;
                let src = match self.loc(arg) {
                    Loc::Spill(k) => self.spill_mem(k),
                    _ => {
                        let x = self.xmm(arg, XMM15);
                        let tmp = self.x87_scratch(8);
                        self.e(Inst::SseStore { double, dst: tmp, src: x });
                        tmp
                    }
                };
                self.x87m(if double { X87MemOp::FldD } else { X87MemOp::FldS }, src);
                self.fstp80(Some(r));
            }
            CastOp::Fdemote => {
                // f80 → f64/f32: one rounding, by `fstp` to the narrower format.
                let double = to == Type::F64;
                self.fld80(arg)?;
                let tmp = self.x87_scratch(8);
                self.x87m(if double { X87MemOp::FstpD } else { X87MemOp::FstpS }, tmp);
                let x = self.dst_xmm(r);
                self.e(Inst::SseMov { double, dst: x, src: XRm::M(tmp) });
                self.finish_xmm(r, x);
            }
            _ => return Err(format!("franker-native: cast {op:?} from {from:?} to {to:?}")),
        }
        Ok(())
    }

    /// Saturating `f80` → integer conversion (NaN → 0), as FIR specifies
    /// (`crate::x87seq::to_int`), the result through r11.
    fn x87_to_int(&mut self, signed: bool, arg: Value, r: Value) -> Result<(), String> {
        let n = self.f.value_type(r).bits();
        self.fld80(arg)?;
        let s = self.x87_scratch_layout();
        for i in crate::x87seq::to_int(&mut self.code, &s, signed, n, R11) {
            self.e(i);
        }
        self.finish_conversion(r);
        Ok(())
    }

    /// Copy `f80` homes as if simultaneously (`(destination, source)`
    /// displacements from rbp; every destination once; `x87_edge_copies`
    /// leaves out copies onto themselves, which would be correct but cost a
    /// saved value). A cycle is broken by keeping the first destination's
    /// old value on the x87 stack; at most two registers of it are in use.
    pub(super) fn x87_parallel_copy(&mut self, moves: Vec<(i32, i32)>) {
        // Source `None`: the saved value in st0.
        let mut pending: Vec<(i32, Option<i32>)> = moves.into_iter().map(|(d, s)| (d, Some(s))).collect();
        while !pending.is_empty() {
            let ready = (0..pending.len()).find(|&k| !pending.iter().any(|&(_, s)| s == Some(pending[k].0)));
            match ready {
                Some(k) => {
                    // A saved source is popped by its (only) reader.
                    let (d, s) = pending.remove(k);
                    if let Some(s) = s {
                        self.x87m(X87MemOp::FldT, Mem::base(RBP, s));
                    }
                    self.x87m(X87MemOp::FstpT, Mem::base(RBP, d));
                }
                None => {
                    // Every pending destination is read by a pending copy:
                    // with each destination written once, the copies form
                    // disjoint cycles, so the saved value has exactly one
                    // reader, and no saved value is still pending (the
                    // broken cycle drains first: its head is always ready).
                    debug_assert!(pending.iter().all(|&(_, s)| s.is_some()));
                    let d0 = pending[0].0;
                    self.x87m(X87MemOp::FldT, Mem::base(RBP, d0));
                    for (_, s) in &mut pending {
                        if *s == Some(d0) {
                            *s = None;
                        }
                    }
                }
            }
        }
    }

    /// The `f80` copies of an edge: (destination, source) homes, without
    /// the ones that copy a home onto itself (none at all in a function
    /// without `f80` values).
    pub(super) fn x87_edge_copies(&self, target: Block, args: &[Value]) -> Vec<(i32, i32)> {
        if !self.frame.x87 {
            return Vec::new();
        }
        let f = self.f;
        f.block(target)
            .params
            .iter()
            .zip(args)
            .filter(|(p, _)| f.value_type(**p) == Type::F80)
            .filter_map(|(p, a)| Some((self.frame.x87_home[p.index()]?, self.frame.x87_home[a.index()]?)))
            .filter(|(d, s)| d != s)
            .collect()
    }
}

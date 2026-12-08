//! FIR verifier.
//!
//! Checks every function of a module for: well-formed layout (terminators,
//! entry block parameters match the signature), type correctness of every
//! instruction and terminator, branch argument/parameter agreement, and the
//! SSA dominance property (every use is dominated by its definition).

use frc_ir::cfg::DomTree;
use frc_ir::{ArgExt, Block, CastOp, Function, Inst, InstKind, Module, Terminator, Type, Value, ValueDef};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifierError {
    pub function: String,
    pub block: Option<Block>,
    pub message: String,
}

impl fmt::Display for VerifierError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "in function '{}'", self.function)?;
        if let Some(b) = self.block {
            write!(f, ", block {b}")?;
        }
        write!(f, ": {}", self.message)
    }
}

/// Verify a whole module. Returns all errors found (empty if valid).
pub fn verify_module(m: &Module) -> Vec<VerifierError> {
    let mut errs = Vec::new();
    // The address of a thread-local global (G10) differs between threads:
    // it is no link-time constant, so no initializer may contain it.
    for g in &m.globals {
        let Some(frc_ir::GlobalInit::Bytes { relocs, .. }) = &g.init else { continue };
        for r in relocs {
            if let frc_ir::RelocTarget::Global(t) = r.target {
                if m.globals.get(t.index()).is_some_and(|t| t.thread_local) {
                    let message = format!("initializer of @{} refers to thread-local @{} (not a link-time constant)", g.name, m.globals[t.index()].name);
                    errs.push(VerifierError { function: format!("<global @{}>", g.name), block: None, message });
                }
            }
        }
    }
    for f in &m.functions {
        errs.extend(verify_function(f, m));
    }
    errs
}

/// Verify one function.
pub fn verify_function(f: &Function, m: &Module) -> Vec<VerifierError> {
    let mut v = Verifier { f, m, errs: Vec::new(), block: None };
    v.run();
    v.errs
}

struct Verifier<'a> {
    f: &'a Function,
    m: &'a Module,
    errs: Vec<VerifierError>,
    block: Option<Block>,
}

impl Verifier<'_> {
    fn err(&mut self, msg: impl Into<String>) {
        self.errs.push(VerifierError { function: self.f.name.clone(), block: self.block, message: msg.into() });
    }

    /// Well-formedness of a signature's calling-convention attributes.
    fn check_sig(&mut self, what: &str, sig: &frc_ir::Signature) {
        // A variadic call-site signature may carry attributes for the
        // extra arguments of that call (beyond the fixed parameters).
        let n = sig.param_ext.len();
        if n != 0 && (n < sig.params.len() || (n > sig.params.len() && !sig.variadic)) {
            self.err(format!("{what}: {n} parameter attributes for {} parameters", sig.params.len()));
        }
        for (k, e) in sig.param_ext.iter().enumerate() {
            if let ArgExt::ByVal { size: n, align } = e {
                if let Some(t) = sig.params.get(k).filter(|t| **t != Type::Ptr) {
                    self.err(format!("{what}: byval parameter {k} must have type ptr, not {}", t.name()));
                }
                if *n == 0 || n % 8 != 0 {
                    self.err(format!("{what}: byval size {n} of parameter {k} must be a non-zero multiple of 8"));
                }
                if !matches!(align, 8 | 16) {
                    self.err(format!("{what}: byval alignment {align} of parameter {k} must be 8 or 16"));
                }
            }
        }
        if matches!(sig.ret_ext, ArgExt::ByVal { .. }) {
            self.err(format!("{what}: byval is not valid on a return value"));
        }
        if sig.ret2.is_some() && sig.ret.is_none() {
            self.err(format!("{what}: second return value without a first"));
        }
    }

    fn run(&mut self) {
        let f = self.f;
        self.check_sig("signature", &f.sig);
        for (k, sig) in f.signatures.iter().enumerate() {
            self.check_sig(&format!("sig{k}"), sig);
        }
        if f.is_declaration() {
            return;
        }
        // Layout sanity.
        let mut seen = vec![false; f.blocks.len()];
        for &b in &f.layout {
            if b.index() >= f.blocks.len() {
                self.err(format!("layout references nonexistent block {b}"));
                return;
            }
            if seen[b.index()] {
                self.err(format!("block {b} appears twice in layout"));
            }
            seen[b.index()] = true;
        }
        // Entry block params must match the signature.
        let entry = f.entry().expect("non-empty layout");
        let eparams = &f.block(entry).params;
        if eparams.len() != f.sig.params.len() {
            self.err(format!("entry block has {} parameters but signature has {}", eparams.len(), f.sig.params.len()));
        } else {
            for (p, t) in eparams.iter().zip(&f.sig.params) {
                if f.value_type(*p) != *t {
                    self.err(format!("entry parameter {p} has type {} but signature says {}", f.value_type(*p).name(), t.name()));
                }
            }
        }
        // Value definitions consistent with where they appear.
        let mut defined = vec![false; f.values.len()];
        let mut inst_block = vec![None::<Block>; f.insts.len()];
        let mut inst_pos = vec![0usize; f.insts.len()];
        for &b in &f.layout {
            self.block = Some(b);
            for (i, &p) in f.block(b).params.iter().enumerate() {
                match f.value_def(p) {
                    ValueDef::Param(bb, idx) if bb == b && idx as usize == i => {}
                    d => self.err(format!("block parameter {p} has inconsistent definition {d:?}")),
                }
                if defined[p.index()] {
                    self.err(format!("value {p} defined more than once"));
                }
                defined[p.index()] = true;
            }
            for (pos, &i) in f.block(b).insts.iter().enumerate() {
                if i.index() >= f.insts.len() {
                    self.err(format!("block references nonexistent instruction {i}"));
                    continue;
                }
                if inst_block[i.index()].is_some() {
                    self.err(format!("instruction {i} appears in more than one block"));
                }
                inst_block[i.index()] = Some(b);
                inst_pos[i.index()] = pos;
                if let Some(r) = f.inst(i).result {
                    if f.value_def(r) != ValueDef::Inst(i) {
                        self.err(format!("result {r} of {i} has inconsistent definition"));
                    }
                    if defined[r.index()] {
                        self.err(format!("value {r} defined more than once"));
                    }
                    defined[r.index()] = true;
                }
            }
            if f.terminator(b).is_none() {
                self.err("block has no terminator");
            }
        }
        if !self.errs.is_empty() {
            return; // structural errors make later checks noisy
        }
        let dom = DomTree::compute(f);
        for &b in &f.layout {
            self.block = Some(b);
            let bd = f.block(b);
            for (pos, &i) in bd.insts.iter().enumerate() {
                let inst = f.inst(i);
                for op in inst.kind.operands() {
                    self.check_use(op, b, pos, &dom, &inst_block, &inst_pos);
                }
                self.check_inst_types(i);
            }
            let term = bd.term.as_ref().expect("checked");
            for op in term.operands() {
                self.check_use(op, b, usize::MAX, &dom, &inst_block, &inst_pos);
            }
            self.check_terminator(term);
        }
        self.block = None;
    }

    /// A use at (`block`, `pos`) of `v` must be dominated by `v`'s def.
    fn check_use(&mut self, v: Value, block: Block, pos: usize, dom: &DomTree, inst_block: &[Option<Block>], inst_pos: &[usize]) {
        if v.index() >= self.f.values.len() {
            self.err(format!("use of nonexistent value {v}"));
            return;
        }
        if !dom.is_reachable(block) {
            return; // unreachable code is not checked for dominance
        }
        match self.f.value_def(v) {
            ValueDef::Param(db, _) => {
                if !dom.dominates(db, block) {
                    self.err(format!("use of {v} (parameter of {db}) is not dominated by its definition"));
                }
            }
            ValueDef::Inst(di) => match inst_block[di.index()] {
                None => self.err(format!("use of {v} whose defining instruction is not in any block")),
                Some(db) => {
                    if db == block {
                        if inst_pos[di.index()] >= pos {
                            self.err(format!("use of {v} before its definition in the same block"));
                        }
                    } else if !dom.dominates(db, block) {
                        self.err(format!("use of {v} (defined in {db}) is not dominated by its definition"));
                    }
                }
            },
        }
    }

    fn ty(&self, v: Value) -> Type {
        self.f.value_type(v)
    }

    fn expect_same(&mut self, what: &str, a: Value, b: Value) {
        if self.ty(a) != self.ty(b) {
            self.err(format!("{what}: operand types differ ({a}: {}, {b}: {})", self.ty(a).name(), self.ty(b).name()));
        }
    }

    fn check_inst_types(&mut self, i: Inst) {
        let inst = self.f.inst(i);
        let res = inst.result.map(|r| self.ty(r));
        let want_result = |s: &mut Self, pred: fn(Type) -> bool, desc: &str| {
            match res {
                Some(t) if pred(t) => {}
                Some(t) => s.err(format!("{i}: result type {} is not {desc}", t.name())),
                None => s.err(format!("{i}: missing result")),
            }
        };
        match &inst.kind {
            InstKind::Iconst(v) => {
                want_result(self, |t| t.is_int() || t.is_ptr(), "an integer or pointer");
                // One form per value (`Type::canonical_int`): the identities
                // of the optimizer compare operands as 64-bit numbers.
                if let Some(t) = res.filter(|t| t.is_int() && t.canonical_int(*v) != *v) {
                    let form = if t == Type::I1 { "0 or 1".to_string() } else { format!("the low {} bits sign-extended", t.bits()) };
                    self.err(format!("{i}: iconst.{} {v} is not in canonical form ({form}: {})", t.name(), t.canonical_int(*v)));
                }
            }
            InstKind::Fconst(_) => want_result(self, |t| t == Type::F32 || t == Type::F64, "f32 or f64 (f80 constants are x87:…)"),
            InstKind::F80const(_) => want_result(self, |t| t == Type::F80, "f80"),
            InstKind::IntBinary { op, lhs, rhs } if res.is_some_and(Type::is_vector) => {
                // Lane-wise: add, sub, bitwise operations, shifts by a scalar
                // amount (the result type is the first operand's).
                if !res.and_then(Type::lane).is_some_and(Type::is_int) {
                    self.err(format!("{i}: integer vector operation on a float vector"));
                }
                // Multiplication: 16- and 32-bit lanes (`pmullw`, `pmulld`).
                let mul_ok = *op == frc_ir::IntBinOp::Mul && matches!(res.and_then(Type::lane), Some(Type::I16 | Type::I32));
                // Saturating subtraction: 8- and 16-bit lanes (`psubusb`, `psubusw`).
                let sat_ok = *op == frc_ir::IntBinOp::UsubSat && matches!(res.and_then(Type::lane), Some(Type::I8 | Type::I16));
                if !mul_ok && !sat_ok && !matches!(op, frc_ir::IntBinOp::Add | frc_ir::IntBinOp::Sub | frc_ir::IntBinOp::And | frc_ir::IntBinOp::Or | frc_ir::IntBinOp::Xor | frc_ir::IntBinOp::Shl | frc_ir::IntBinOp::Ushr | frc_ir::IntBinOp::Sshr) {
                    self.err(format!("{i}: '{}' is not defined on vectors", op.name()));
                }
                if Some(self.ty(*lhs)) != res {
                    self.err(format!("{i}: result type differs from operand type"));
                }
                let shift = matches!(op, frc_ir::IntBinOp::Shl | frc_ir::IntBinOp::Ushr | frc_ir::IntBinOp::Sshr);
                if shift && !self.ty(*rhs).is_int() || !shift && self.ty(*rhs) != self.ty(*lhs) {
                    self.err(format!("{i}: bad vector operand types"));
                }
            }
            InstKind::FloatBinary { lhs, rhs, .. } if res.is_some_and(Type::is_vector) => {
                if !matches!(res.and_then(Type::lane), Some(Type::F32 | Type::F64)) {
                    self.err(format!("{i}: float vector operation on an integer vector"));
                }
                self.expect_same(&format!("{i}"), *lhs, *rhs);
                if Some(self.ty(*lhs)) != res {
                    self.err(format!("{i}: result type differs from operand type"));
                }
            }
            InstKind::Splat(v) => {
                if res.and_then(Type::lane) != Some(self.ty(*v)) {
                    self.err(format!("{i}: splat result must be a vector of the operand's type"));
                }
            }
            InstKind::Widen { op, arg, .. } => {
                let a = self.ty(*arg);
                let (al, rl) = (a.lane(), res.and_then(Type::lane));
                let shape = res.is_some_and(|r| r.is_vector() && r.bits() == a.bits() && 2 * r.lanes() == a.lanes());
                let lanes = match (op, al, rl) {
                    (CastOp::Sext | CastOp::Zext, Some(x), Some(y)) => x.is_int() && y.is_int() && y.bits() == 2 * x.bits(),
                    (CastOp::Sitofp, Some(Type::I32), Some(Type::F64)) | (CastOp::Fpromote, Some(Type::F32), Some(Type::F64)) => true,
                    _ => false,
                };
                if !shape || !lanes {
                    self.err(format!("{i}: invalid widen {} from {}", op.name(), a.name()));
                }
            }
            InstKind::Narrow { op, lo, hi } => {
                self.expect_same(&format!("{i}"), *lo, *hi);
                let a = self.ty(*lo);
                let (al, rl) = (a.lane(), res.and_then(Type::lane));
                let shape = res.is_some_and(|r| r.is_vector() && r.bits() == a.bits() && r.lanes() == 2 * a.lanes());
                let lanes = match (op, al, rl) {
                    (CastOp::Trunc, Some(x), Some(y)) => x.is_int() && y.is_int() && 2 * y.bits() == x.bits(),
                    (CastOp::Fdemote, Some(Type::F64), Some(Type::F32)) => true,
                    _ => false,
                };
                if !shape || !lanes {
                    self.err(format!("{i}: invalid narrow {} from {}", op.name(), a.name()));
                }
            }
            InstKind::Cast { op, arg } if self.ty(*arg).is_vector() || res.is_some_and(Type::is_vector) => {
                // Same lane count and width: only i32 -> f32 (`cvtdq2ps`).
                let (a, r) = (self.ty(*arg), res.unwrap_or(Type::I1));
                if !(*op == CastOp::Sitofp && a.lane() == Some(Type::I32) && r.lane() == Some(Type::F32) && a.lanes() == r.lanes()) {
                    self.err(format!("{i}: invalid vector {} from {} to {}", op.name(), a.name(), r.name()));
                }
            }
            InstKind::Icmp { lhs, rhs, .. } | InstKind::Fcmp { lhs, rhs, .. } if self.ty(*lhs).is_vector() => {
                // Lane-wise: the result is a mask (all ones / zero) of
                // integer lanes as wide as the operands'.
                self.expect_same(&format!("{i}"), *lhs, *rhs);
                let a = self.ty(*lhs);
                let float = matches!(inst.kind, InstKind::Fcmp { .. });
                if a.lane().is_some_and(Type::is_float) != float {
                    self.err(format!("{i}: {} on {}", if float { "fcmp" } else { "icmp" }, a.name()));
                }
                let mask = a.lane().and_then(|l| Type::int_of_bits(l.bits())).and_then(|l| a.with_lane(l));
                if res != mask {
                    self.err(format!("{i}: vector compare result must be the integer vector of the operand's shape"));
                }
            }
            InstKind::Select { cond, then, els } if self.ty(*cond).is_vector() => {
                self.expect_same(&format!("{i}"), *then, *els);
                let (c, t) = (self.ty(*cond), self.ty(*then));
                if !c.lane().is_some_and(Type::is_int) || c.bits() != t.bits() || c.lanes() != t.lanes() || Some(t) != res {
                    self.err(format!("{i}: vector select needs a mask of the operands' shape"));
                }
            }
            InstKind::Reduce { op, arg } => {
                let t = self.ty(*arg);
                if !matches!(t.lane(), Some(Type::I32 | Type::I64)) {
                    self.err(format!("{i}: reduce operand must be an integer vector"));
                }
                if !matches!(op, frc_ir::IntBinOp::Add | frc_ir::IntBinOp::And | frc_ir::IntBinOp::Or | frc_ir::IntBinOp::Xor) {
                    self.err(format!("{i}: '{}' is not a reduction (add/and/or/xor)", op.name()));
                }
                if res != t.lane() {
                    self.err(format!("{i}: reduce result must be the operand's lane type"));
                }
            }
            InstKind::IntBinary { op, lhs, rhs } => {
                want_result(self, |t| t.is_int(), "an integer");
                if res == Some(Type::I1) && !matches!(op, frc_ir::IntBinOp::And | frc_ir::IntBinOp::Or | frc_ir::IntBinOp::Xor) {
                    self.err(format!("{i}: '{}' is not defined on i1 (only and/or/xor)", op.name()));
                }
                if *op == frc_ir::IntBinOp::UsubSat {
                    self.err(format!("{i}: 'usub_sat' is defined only on vectors"));
                }
                if *op == frc_ir::IntBinOp::Umulhi && res != Some(Type::I64) {
                    self.err(format!("{i}: 'umulhi' is defined only on i64"));
                }
                self.expect_same(&format!("{i}"), *lhs, *rhs);
                if Some(self.ty(*lhs)) != res {
                    self.err(format!("{i}: result type differs from operand type"));
                }
            }
            InstKind::FloatBinary { lhs, rhs, .. } => {
                want_result(self, Type::is_float, "a float");
                self.expect_same(&format!("{i}"), *lhs, *rhs);
                if Some(self.ty(*lhs)) != res {
                    self.err(format!("{i}: result type differs from operand type"));
                }
            }
            InstKind::Ineg(v) | InstKind::Bnot(v) => {
                if matches!(inst.kind, InstKind::Ineg(_)) && self.ty(*v) == Type::I1 {
                    self.err(format!("{i}: ineg is not defined on i1"));
                }
                if !self.ty(*v).is_int() {
                    self.err(format!("{i}: operand must be an integer"));
                }
                if Some(self.ty(*v)) != res {
                    self.err(format!("{i}: result type differs from operand type"));
                }
            }
            InstKind::IntUnary { op, arg } => {
                let t = self.ty(*arg);
                // 8, 16, 32 and 64 bits (not `i1`, not vectors); a byte
                // swap needs at least two bytes.
                if !matches!(t, Type::I8 | Type::I16 | Type::I32 | Type::I64) || (*op == frc_ir::IntUnOp::Bswap && t == Type::I8) {
                    self.err(format!("{i}: '{}' is not defined on {}", op.name(), t.name()));
                }
                if Some(t) != res {
                    self.err(format!("{i}: result type differs from operand type"));
                }
            }
            InstKind::FrameAddr | InstKind::ReturnAddr => want_result(self, Type::is_ptr, "a pointer"),
            InstKind::Alloca { size, align } => {
                want_result(self, Type::is_ptr, "a pointer");
                if self.ty(*size) != Type::I64 {
                    self.err(format!("{i}: the size of an alloca must be i64"));
                }
                if !align.is_power_of_two() || *align > 4096 {
                    self.err(format!("{i}: alloca alignment {align} is not a power of two up to 4096"));
                }
            }
            InstKind::Fneg(v) | InstKind::Fsqrt(v) => {
                if !self.ty(*v).is_float() || Some(self.ty(*v)) != res {
                    self.err(format!("{i}: fneg/fsqrt operand/result must be the same float type"));
                }
                if matches!(inst.kind, InstKind::Fsqrt(_)) && res == Some(Type::F80) {
                    self.err(format!("{i}: fsqrt is not defined on f80"));
                }
            }
            InstKind::Icmp { lhs, rhs, .. } => {
                self.expect_same(&format!("{i}"), *lhs, *rhs);
                if !(self.ty(*lhs).is_int() || self.ty(*lhs).is_ptr()) {
                    self.err(format!("{i}: icmp operands must be integers or pointers"));
                }
                if res != Some(Type::I1) {
                    self.err(format!("{i}: icmp result must be i1"));
                }
            }
            InstKind::Fcmp { lhs, rhs, .. } => {
                self.expect_same(&format!("{i}"), *lhs, *rhs);
                if !self.ty(*lhs).is_float() {
                    self.err(format!("{i}: fcmp operands must be floats"));
                }
                if res != Some(Type::I1) {
                    self.err(format!("{i}: fcmp result must be i1"));
                }
            }
            InstKind::Cast { op, arg } => {
                let from = self.ty(*arg);
                let Some(to) = res else {
                    self.err(format!("{i}: missing result"));
                    return;
                };
                let ok = match op {
                    CastOp::Sext | CastOp::Zext => from.is_int() && to.is_int() && to.bits() > from.bits(),
                    CastOp::Trunc => from.is_int() && to.is_int() && to.bits() < from.bits(),
                    CastOp::Sitofp | CastOp::Uitofp => from.is_int() && to.is_float(),
                    CastOp::Fptosi | CastOp::Fptoui => from.is_float() && to.is_int(),
                    CastOp::Fpromote => from.is_float() && to.is_float() && to.bits() > from.bits(),
                    CastOp::Fdemote => from.is_float() && to.is_float() && to.bits() < from.bits(),
                    CastOp::IntToPtr => from == Type::I64 && to == Type::Ptr,
                    CastOp::PtrToInt => from == Type::Ptr && to == Type::I64,
                };
                if !ok {
                    self.err(format!("{i}: invalid {} from {} to {}", op.name(), from.name(), to.name()));
                }
            }
            InstKind::Select { cond, then, els } => {
                if self.ty(*cond) != Type::I1 {
                    self.err(format!("{i}: select condition must be i1"));
                }
                self.expect_same(&format!("{i}"), *then, *els);
                if Some(self.ty(*then)) != res {
                    self.err(format!("{i}: select result type differs from operands"));
                }
            }
            InstKind::PtrAdd { ptr, offset } => {
                if self.ty(*ptr) != Type::Ptr || self.ty(*offset) != Type::I64 || res != Some(Type::Ptr) {
                    self.err(format!("{i}: ptr_add requires (ptr, i64) -> ptr"));
                }
            }
            InstKind::Load { ptr, .. } => {
                if self.ty(*ptr) != Type::Ptr {
                    self.err(format!("{i}: load address must be ptr"));
                }
                if res.is_none() {
                    self.err(format!("{i}: load must have a result"));
                }
            }
            InstKind::Store { ptr, .. } => {
                if self.ty(*ptr) != Type::Ptr {
                    self.err(format!("{i}: store address must be ptr"));
                }
                if res.is_some() {
                    self.err(format!("{i}: store must not have a result"));
                }
            }
            InstKind::StackAddr(ss) => {
                if ss.index() >= self.f.stack_slots.len() {
                    self.err(format!("{i}: nonexistent stack slot {ss}"));
                }
                if res != Some(Type::Ptr) {
                    self.err(format!("{i}: stack_addr result must be ptr"));
                }
            }
            InstKind::GlobalAddr(g) => {
                if g.index() >= self.m.globals.len() {
                    self.err(format!("{i}: nonexistent global {g:?}"));
                }
                if res != Some(Type::Ptr) {
                    self.err(format!("{i}: global_addr result must be ptr"));
                }
            }
            InstKind::FuncAddr(fr) => {
                if fr.index() >= self.m.functions.len() {
                    self.err(format!("{i}: nonexistent function {fr:?}"));
                }
                if res != Some(Type::Ptr) {
                    self.err(format!("{i}: func_addr result must be ptr"));
                }
            }
            InstKind::Call { callee, args } => {
                if callee.index() >= self.m.functions.len() {
                    self.err(format!("{i}: nonexistent function {callee:?}"));
                    return;
                }
                let sig = self.m.func(*callee).sig.clone();
                self.check_call_sig(i, &sig, args, res);
            }
            InstKind::CallIndirect { sig, callee, args } => {
                if self.ty(*callee) != Type::Ptr {
                    self.err(format!("{i}: indirect callee must be ptr"));
                }
                if sig.index() >= self.f.signatures.len() {
                    self.err(format!("{i}: nonexistent signature {sig}"));
                    return;
                }
                let sig = self.f.signatures[sig.index()].clone();
                self.check_call_sig(i, &sig, args, res);
            }
            InstKind::Memcpy { dst, src, .. } => {
                if self.ty(*dst) != Type::Ptr || self.ty(*src) != Type::Ptr {
                    self.err(format!("{i}: memcpy operands must be ptr"));
                }
            }
            InstKind::Memset { dst, .. } => {
                if self.ty(*dst) != Type::Ptr {
                    self.err(format!("{i}: memset destination must be ptr"));
                }
            }
            // G9: an integer of 8 to 64 bits at a pointer; orders a load
            // cannot have (release) or a store cannot have (acquire), and a
            // failed compare-exchange is only a load.
            InstKind::AtomicLoad { .. } | InstKind::AtomicStore { .. } | InstKind::AtomicRmw { .. } | InstKind::AtomicCas { .. } => {
                use frc_ir::AtomicOrder as O;
                let atomic_int = |t: Type| matches!(t, Type::I8 | Type::I16 | Type::I32 | Type::I64);
                let (ptr, data, load_order, store_order) = match &inst.kind {
                    InstKind::AtomicLoad { ptr, order } => (*ptr, None, Some(*order), None),
                    InstKind::AtomicStore { value, ptr, order } => (*ptr, Some(*value), None, Some(*order)),
                    InstKind::AtomicRmw { ptr, value, .. } => (*ptr, Some(*value), None, None),
                    InstKind::AtomicCas { ptr, expected, desired, failure, .. } => {
                        self.expect_same(&format!("{i}"), *expected, *desired);
                        (*ptr, Some(*expected), Some(*failure), None)
                    }
                    _ => unreachable!(),
                };
                if self.ty(ptr) != Type::Ptr {
                    self.err(format!("{i}: the address of an atomic operation must be ptr"));
                }
                let t = data.map(|v| self.ty(v)).or(res);
                if !t.is_some_and(atomic_int) {
                    self.err(format!("{i}: atomic operations are defined on i8, i16, i32 and i64"));
                }
                match (&inst.kind, res) {
                    (InstKind::AtomicStore { .. }, Some(_)) => self.err(format!("{i}: atomic_store has no result")),
                    (InstKind::AtomicStore { .. }, None) => {}
                    (_, r) if r != t => self.err(format!("{i}: result type differs from the atomic operand type")),
                    _ => {}
                }
                if load_order.is_some_and(|o| matches!(o, O::Release | O::AcqRel)) {
                    self.err(format!("{i}: invalid memory order for an atomic load"));
                }
                if store_order.is_some_and(|o| matches!(o, O::Acquire | O::AcqRel)) {
                    self.err(format!("{i}: invalid memory order for an atomic store"));
                }
            }
            InstKind::Fence { .. } => {
                if res.is_some() {
                    self.err(format!("{i}: a fence has no result"));
                }
            }
            InstKind::Asm(a) => self.check_asm(i, a, res),
            InstKind::VaStart { ap } => {
                if self.ty(*ap) != Type::Ptr {
                    self.err(format!("{i}: va_start operand must be ptr"));
                }
                if !self.f.sig.variadic {
                    self.err(format!("{i}: va_start in a function that is not variadic"));
                }
            }
            InstKind::Result2(first) => {
                let ret2 = match self.f.value_def(*first) {
                    ValueDef::Inst(ci) => match &self.f.inst(ci).kind {
                        InstKind::Call { callee, .. } if callee.index() < self.m.functions.len() => Some(self.m.func(*callee).sig.ret2),
                        InstKind::CallIndirect { sig, .. } if sig.index() < self.f.signatures.len() => Some(self.f.signatures[sig.index()].ret2),
                        _ => None,
                    },
                    ValueDef::Param(..) => None,
                };
                match ret2 {
                    None => self.err(format!("{i}: result2 operand {first} is not the result of a call")),
                    Some(None) => self.err(format!("{i}: result2 of a call whose signature has no second return value")),
                    Some(t) => {
                        if res != t {
                            self.err(format!("{i}: result2 type {res:?} does not match the signature's second return {t:?}"));
                        }
                    }
                }
            }
        }
    }

    /// G11: an inline `asm` (docs/FIR.md "Inline assembly").
    fn check_asm(&mut self, i: Inst, a: &frc_ir::AsmData, res: Option<Type>) {
        use frc_ir::AsmOperandKind as K;
        let want = (a.labels > 0).then_some(Type::I32);
        if res != want {
            self.err(format!("{i}: an asm has an i32 result exactly when it has labels"));
        }
        if a.basic && (!a.operands.is_empty() || a.labels > 0) {
            self.err(format!("{i}: a basic asm has no operands and no labels"));
        }
        let outputs = a.operands.iter().take_while(|o| o.output).count();
        if a.operands[outputs..].iter().any(|o| o.output) {
            self.err(format!("{i}: asm outputs must come before its inputs"));
        }
        let mut next = 0u32;
        for (n, o) in a.operands.iter().enumerate() {
            if let Some(k) = o.arg {
                if k != next || k as usize >= a.args.len() {
                    self.err(format!("{i}: asm operand {n} has value index {k}, expected {next}"));
                    return;
                }
                next += 1;
            }
            let arg_ty = o.arg.map(|k| self.ty(a.args[k as usize]));
            let fits = |t: Type| matches!(t, Type::I8 | Type::I16 | Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Ptr) && u64::from(o.size) == t.bytes();
            let ok = match (o.output, o.kind) {
                (_, K::Gpr(m)) if m == 0 || m & !frc_ir::asm::GPR_ALL != 0 || !matches!(o.size, 1 | 2 | 4 | 8) => false,
                (_, K::Xmm(m)) if m == 0 || !matches!(o.size, 4 | 8) => false,
                (true, K::Gpr(_) | K::Xmm(_) | K::Mem) => arg_ty == Some(Type::Ptr),
                (true, K::Flag(cc)) => cc < 16 && matches!(o.size, 1 | 2 | 4 | 8) && arg_ty == Some(Type::Ptr),
                (true, _) => false,
                (false, K::Gpr(_) | K::Xmm(_)) => arg_ty.is_some_and(fits),
                (false, K::Mem) => arg_ty == Some(Type::Ptr),
                (false, K::Imm(_)) => arg_ty.is_none(),
                (false, K::Tied(k)) => match a.operands.get(k as usize).filter(|t| t.output).map(|t| t.kind) {
                    Some(K::Gpr(_) | K::Xmm(_)) => arg_ty.is_some_and(fits),
                    Some(K::Mem) => arg_ty.is_none(),
                    _ => false,
                },
                (false, K::Flag(_)) => false,
            };
            if !ok {
                self.err(format!("{i}: invalid asm operand {n} ({:?}, size {}, value {arg_ty:?})", o.kind, o.size));
            }
            // The backends store a register or flag output into its stack
            // slot after the template, without a register for the address.
            if o.output && matches!(o.kind, K::Gpr(_) | K::Xmm(_) | K::Flag(_)) {
                let slot = o.arg.and_then(|k| match self.f.value_def(a.args[k as usize]) {
                    frc_ir::ValueDef::Inst(d) => match self.f.inst(d).kind {
                        InstKind::StackAddr(s) => Some(s),
                        _ => None,
                    },
                    frc_ir::ValueDef::Param(..) => None,
                });
                if slot.is_none() {
                    self.err(format!("{i}: asm output {n} must be stored to a stack slot address (stack_addr)"));
                }
            }
        }
        if next as usize != a.args.len() {
            self.err(format!("{i}: asm has {} values, its operands use {next}", a.args.len()));
        }
        if let Err(e) = frc_ir::asm::allocate(&a.operands, &a.clobbers) {
            self.err(format!("{i}: {e}"));
        }
    }

    fn check_call_sig(&mut self, i: Inst, sig: &frc_ir::Signature, args: &[Value], res: Option<Type>) {
        if args.len() < sig.params.len() || (!sig.variadic && args.len() > sig.params.len()) {
            self.err(format!("{i}: call passes {} arguments but signature has {}{}", args.len(), sig.params.len(), if sig.variadic { "+" } else { "" }));
        }
        for (a, t) in args.iter().zip(&sig.params) {
            if self.ty(*a) != *t {
                self.err(format!("{i}: argument {a} has type {} but parameter type is {}", self.ty(*a).name(), t.name()));
            }
        }
        for (k, a) in args.iter().enumerate() {
            if matches!(sig.ext_of(k), ArgExt::ByVal { .. }) && self.ty(*a) != Type::Ptr {
                self.err(format!("{i}: byval argument {a} must be a ptr, not {}", self.ty(*a).name()));
            }
        }
        if res != sig.ret {
            self.err(format!("{i}: call result {:?} does not match signature return {:?}", res, sig.ret));
        }
    }

    fn check_branch_args(&mut self, target: Block, args: &[Value]) {
        if target.index() >= self.f.blocks.len() || !self.f.layout.contains(&target) {
            self.err(format!("branch to block {target} which is not in the layout"));
            return;
        }
        let params = &self.f.block(target).params;
        if params.len() != args.len() {
            self.err(format!("branch to {target} passes {} arguments but it has {} parameters", args.len(), params.len()));
            return;
        }
        for (a, p) in args.iter().zip(params) {
            if self.ty(*a) != self.ty(*p) {
                self.err(format!("branch argument {a} ({}) does not match parameter {p} ({})", self.ty(*a).name(), self.ty(*p).name()));
            }
        }
    }

    fn check_terminator(&mut self, t: &Terminator) {
        match t {
            Terminator::Ret(Some(_)) if self.f.sig.ret2.is_some() => self.err("ret with one value in a function that returns two values"),
            Terminator::Ret(v) => match (v, self.f.sig.ret) {
                (None, None) => {}
                (Some(v), Some(t)) => {
                    if self.ty(*v) != t {
                        self.err(format!("ret {v} has type {} but function returns {}", self.ty(*v).name(), t.name()));
                    }
                }
                (None, Some(_)) => self.err("ret without value in a function that returns a value"),
                (Some(_), None) => self.err("ret with value in a function that returns nothing"),
            },
            Terminator::Ret2(a, b) => match (self.f.sig.ret, self.f.sig.ret2) {
                (Some(ta), Some(tb)) => {
                    if self.ty(*a) != ta || self.ty(*b) != tb {
                        self.err(format!(
                            "ret {a}, {b} has types ({}, {}) but function returns ({}, {})",
                            self.ty(*a).name(),
                            self.ty(*b).name(),
                            ta.name(),
                            tb.name()
                        ));
                    }
                }
                _ => self.err("ret with two values in a function that does not return two values"),
            },
            Terminator::Br { target, args } => self.check_branch_args(*target, args),
            Terminator::CondBr { cond, then, then_args, els, els_args } => {
                if self.ty(*cond) != Type::I1 {
                    self.err(format!("condbr condition {cond} must be i1"));
                }
                self.check_branch_args(*then, then_args);
                self.check_branch_args(*els, els_args);
            }
            Terminator::Switch { value, default, cases } => {
                if !self.ty(*value).is_int() {
                    self.err("switch value must be an integer");
                }
                self.check_branch_args(*default, &[]);
                let mut seen = std::collections::HashSet::new();
                for (v, b) in cases {
                    if !seen.insert(*v) {
                        self.err(format!("duplicate switch case {v}"));
                    }
                    self.check_branch_args(*b, &[]);
                }
            }
            Terminator::Unreachable | Terminator::Trap => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frc_ir::{IntBinOp, IntCC, Linkage, Signature};

    fn module_with(f: impl FnOnce(&mut Function)) -> Module {
        let mut m = Module::new("t");
        let fr = m.declare_function("f", Signature::new(vec![Type::I32], Some(Type::I32), false), Linkage::Export);
        f(m.func_mut(fr));
        m
    }

    /// G10: an initializer may hold the address of an ordinary global, not
    /// of a thread-local one (each thread has its own instance).
    #[test]
    fn thread_local_addresses_are_not_constants() {
        let ok = frc_ir::parser::parse_module("module \"t\"\nglobal export @plain size 4 align 4 = zero\nglobal export @p size 8 align 8 thread_local = [00 00 00 00 00 00 00 00] reloc +0 -> @plain\n").unwrap();
        assert!(verify_module(&ok).is_empty());
        let bad = frc_ir::parser::parse_module("module \"t\"\nglobal export @t size 4 align 4 thread_local = zero\nglobal export @q size 16 align 8 = [00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00] reloc +8 -> @t+4\n").unwrap();
        let errs = verify_module(&bad);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(errs[0].to_string(), "in function '<global @q>': initializer of @q refers to thread-local @t (not a link-time constant)");
    }

    #[test]
    fn va_start_only_in_variadic_functions() {
        let body = |f: &mut Function| {
            let e = f.create_block();
            let x = f.append_block_param(e, Type::I32);
            let slot = f.create_stack_slot(24, 8);
            let ap = f.ins(e).stack_addr(slot);
            f.ins(e).va_start(ap);
            f.ins(e).va_start(x);
            f.ins(e).ret(Some(x));
        };
        let msgs: Vec<String> = verify_module(&module_with(body)).into_iter().map(|e| e.message).collect();
        assert!(msgs.iter().any(|m| m.contains("va_start in a function that is not variadic")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("va_start operand must be ptr")), "{msgs:?}");
        let mut m = Module::new("t");
        let fr = m.declare_function("f", Signature::new(vec![Type::I32], Some(Type::I32), true), Linkage::Export);
        body(m.func_mut(fr));
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        assert!(!msgs.iter().any(|m| m.contains("not variadic")), "{msgs:?}");
        assert_eq!(msgs.len(), 1, "{msgs:?}");
    }

    /// `f80` values (since L3): arithmetic, comparison, conversions from
    /// and to every other float and integer type, select, memory; the
    /// constant kind must match the type; no `fsqrt` on `f80`.
    #[test]
    fn f80_values() {
        use frc_ir::{FloatBinOp, FloatCC, F80};
        let mut m = Module::new("t");
        let fr = m.declare_function("g", Signature::new(vec![Type::F80, Type::F64, Type::Ptr], Some(Type::F80), false), Linkage::Export);
        let f = m.func_mut(fr);
        let e = f.create_block();
        let a = f.append_block_param(e, Type::F80);
        let d = f.append_block_param(e, Type::F64);
        let p = f.append_block_param(e, Type::Ptr);
        let one = f.ins(e).f80const(F80::ONE);
        let s = f.ins(e).float_binary(FloatBinOp::Fadd, a, one);
        let w = f.ins(e).cast(CastOp::Fpromote, d, Type::F80);
        let n = f.ins(e).cast(CastOp::Fdemote, s, Type::F32);
        let _ = f.ins(e).cast(CastOp::Fdemote, w, Type::F64);
        let _ = f.ins(e).cast(CastOp::Fptoui, s, Type::I64);
        let k = f.ins(e).iconst(Type::I32, 7);
        let _ = f.ins(e).cast(CastOp::Sitofp, k, Type::F80);
        let c = f.ins(e).fcmp(FloatCC::Lt, s, w);
        let r = f.ins(e).select(c, s, w);
        f.ins(e).store(r, p, 0);
        let l = f.ins(e).load(Type::F80, p, 16);
        let _ = n;
        f.ins(e).ret(Some(l));
        assert_eq!(verify_module(&m), vec![], "{}", frc_ir::printer::print_module(&m));
        let f = m.func_mut(fr);
        let e = f.entry().unwrap();
        let bad_const = f.ins(e).fconst(Type::F32, 1.0);
        f.values[bad_const.index()].ty = Type::F80;
        let x = f.ins(e).f80const(F80::ONE);
        let _ = f.ins(e).cast(CastOp::Fpromote, x, Type::F64);
        let _ = f.ins(e).cast(CastOp::Fdemote, x, Type::F80);
        let _ = f.ins(e).fsqrt(x);
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        assert!(msgs.iter().any(|m| m.contains("result type f80 is not f32 or f64")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("invalid fpromote from f80 to f64")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("invalid fdemote from f80 to f80")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("fsqrt is not defined on f80")), "{msgs:?}");
    }

    #[test]
    fn valid_function_passes() {
        let m = module_with(|f| {
            let e = f.create_block();
            let x = f.append_block_param(e, Type::I32);
            let one = f.ins(e).iconst(Type::I32, 1);
            let y = f.ins(e).int_binary(IntBinOp::Add, x, one);
            f.ins(e).ret(Some(y));
        });
        assert_eq!(verify_module(&m), vec![]);
    }

    #[test]
    fn detects_missing_terminator_and_bad_entry() {
        let m = module_with(|f| {
            let e = f.create_block();
            let _ = f.ins(e).iconst(Type::I32, 1);
        });
        let errs = verify_module(&m);
        assert!(errs.iter().any(|e| e.message.contains("entry block has 0 parameters")));
        assert!(errs.iter().any(|e| e.message.contains("no terminator")));
    }

    #[test]
    fn detects_type_errors() {
        let m = module_with(|f| {
            let e = f.create_block();
            let x = f.append_block_param(e, Type::I32);
            let w = f.ins(e).iconst(Type::I64, 1);
            let y = f.ins(e).int_binary(IntBinOp::Add, x, w);
            let c = f.ins(e).icmp(IntCC::Eq, y, w);
            let b = f.create_block();
            f.ins(e).condbr(c, b, vec![], b, vec![x]);
            f.ins(b).ret(Some(w));
        });
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        assert!(msgs.iter().any(|m| m.contains("operand types differ")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("passes 1 arguments but it has 0")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("ret v1 has type i64")), "{msgs:?}");
    }

    #[test]
    fn checks_reductions() {
        let m = module_with(|f| {
            let e = f.create_block();
            let x = f.append_block_param(e, Type::I32);
            let (_, fx) = f.append_inst(e, InstKind::Fconst(1.0), Some(Type::F32));
            let fx = fx.unwrap();
            let (_, v) = f.append_inst(e, InstKind::Splat(x), Some(Type::I32X4));
            let v = v.unwrap();
            let (_, fv) = f.append_inst(e, InstKind::Splat(fx), Some(Type::F32X4));
            let fv = fv.unwrap();
            f.append_inst(e, InstKind::Reduce { op: IntBinOp::Add, arg: v }, Some(Type::I32));
            f.append_inst(e, InstKind::Reduce { op: IntBinOp::Mul, arg: v }, Some(Type::I32));
            f.append_inst(e, InstKind::Reduce { op: IntBinOp::Add, arg: fv }, Some(Type::F32));
            f.append_inst(e, InstKind::Reduce { op: IntBinOp::Xor, arg: v }, Some(Type::I64));
            f.append_inst(e, InstKind::Reduce { op: IntBinOp::Or, arg: x }, Some(Type::I32));
            f.ins(e).ret(Some(x));
        });
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        assert_eq!(msgs.iter().filter(|m| m.contains("'mul' is not a reduction")).count(), 1, "{msgs:?}");
        assert_eq!(msgs.iter().filter(|m| m.contains("reduce operand must be an integer vector")).count(), 2, "{msgs:?}");
        assert_eq!(msgs.iter().filter(|m| m.contains("reduce result must be the operand's lane type")).count(), 2, "{msgs:?}");
        assert_eq!(msgs.len(), 5, "{msgs:?}");
    }

    #[test]
    fn saturating_subtraction_only_on_narrow_vectors() {
        let m = module_with(|f| {
            let e = f.create_block();
            let x = f.append_block_param(e, Type::I32);
            let mut ins = |k: InstKind, t: Type| f.append_inst(e, k, Some(t)).1.unwrap();
            let h = ins(InstKind::Cast { op: CastOp::Trunc, arg: x }, Type::I16);
            let b = ins(InstKind::Cast { op: CastOp::Trunc, arg: x }, Type::I8);
            let vh = ins(InstKind::Splat(h), Type::I16X8);
            let vb = ins(InstKind::Splat(b), Type::I8X16);
            let vw = ins(InstKind::Splat(x), Type::I32X4);
            // Valid: i16 and i8 lanes.
            ins(InstKind::IntBinary { op: IntBinOp::UsubSat, lhs: vh, rhs: vh }, Type::I16X8);
            ins(InstKind::IntBinary { op: IntBinOp::UsubSat, lhs: vb, rhs: vb }, Type::I8X16);
            // Invalid: i32 lanes, a scalar.
            ins(InstKind::IntBinary { op: IntBinOp::UsubSat, lhs: vw, rhs: vw }, Type::I32X4);
            ins(InstKind::IntBinary { op: IntBinOp::UsubSat, lhs: x, rhs: x }, Type::I32);
            f.ins(e).ret(Some(x));
        });
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        assert!(msgs.iter().any(|m| m.contains("'usub_sat' is not defined on vectors")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("'usub_sat' is defined only on vectors")), "{msgs:?}");
        assert_eq!(msgs.len(), 2, "{msgs:?}");
    }

    #[test]
    fn high_multiplication_only_on_i64() {
        let m = module_with(|f| {
            let e = f.create_block();
            let w = f.append_block_param(e, Type::I32);
            let mut ins = |k: InstKind, t: Type| f.append_inst(e, k, Some(t)).1.unwrap();
            let x = ins(InstKind::Cast { op: CastOp::Zext, arg: w }, Type::I64);
            let v = ins(InstKind::Splat(x), Type::I64X2);
            // Valid: i64.
            ins(InstKind::IntBinary { op: IntBinOp::Umulhi, lhs: x, rhs: x }, Type::I64);
            // Invalid: i32, a vector.
            ins(InstKind::IntBinary { op: IntBinOp::Umulhi, lhs: w, rhs: w }, Type::I32);
            ins(InstKind::IntBinary { op: IntBinOp::Umulhi, lhs: v, rhs: v }, Type::I64X2);
            f.ins(e).ret(Some(w));
        });
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        assert!(msgs.iter().any(|m| m.contains("'umulhi' is defined only on i64")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("'umulhi' is not defined on vectors")), "{msgs:?}");
        assert_eq!(msgs.len(), 2, "{msgs:?}");
    }

    #[test]
    fn checks_vector_conversions_and_masks() {
        let m = module_with(|f| {
            let e = f.create_block();
            let x = f.append_block_param(e, Type::I32);
            let mut ins = |k: InstKind, t: Type| f.append_inst(e, k, Some(t)).1.unwrap();
            let v = ins(InstKind::Splat(x), Type::I32X4);
            let one = ins(InstKind::Fconst(1.0), Type::F64);
            let d = ins(InstKind::Splat(one), Type::F64X2);
            // Valid.
            let w = ins(InstKind::Widen { op: CastOp::Sext, arg: v, high: true }, Type::I64X2);
            ins(InstKind::Narrow { op: CastOp::Trunc, lo: w, hi: w }, Type::I32X4);
            ins(InstKind::Widen { op: CastOp::Sitofp, arg: v, high: false }, Type::F64X2);
            let mask = ins(InstKind::Fcmp { cc: frc_ir::FloatCC::Lt, lhs: d, rhs: d }, Type::I64X2);
            ins(InstKind::Select { cond: mask, then: d, els: d }, Type::F64X2);
            // Invalid: widening to the same lane width, narrowing to a
            // float from integers, a compare whose result is not the mask
            // shape, a select whose mask has other lanes, a vector cast
            // other than i32 -> f32.
            ins(InstKind::Widen { op: CastOp::Sext, arg: v, high: false }, Type::I32X4);
            ins(InstKind::Narrow { op: CastOp::Fdemote, lo: w, hi: w }, Type::F32X4);
            ins(InstKind::Icmp { cc: IntCC::Eq, lhs: v, rhs: v }, Type::I1);
            ins(InstKind::Select { cond: v, then: d, els: d }, Type::F64X2);
            ins(InstKind::Cast { op: CastOp::Sitofp, arg: w }, Type::F64X2);
            f.ins(e).ret(Some(x));
        });
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        assert!(msgs.iter().any(|m| m.contains("invalid widen sext")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("invalid narrow fdemote")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("vector compare result")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("vector select needs a mask")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("invalid vector sitofp")), "{msgs:?}");
        assert_eq!(msgs.len(), 5, "{msgs:?}");
    }

    #[test]
    fn detects_dominance_violation() {
        let m = module_with(|f| {
            let e = f.create_block();
            let x = f.append_block_param(e, Type::I32);
            let a = f.create_block();
            let b = f.create_block();
            let j = f.create_block();
            let zero = f.ins(e).iconst(Type::I32, 0);
            let c = f.ins(e).icmp(IntCC::Eq, x, zero);
            f.ins(e).condbr(c, a, vec![], b, vec![]);
            let va = f.ins(a).iconst(Type::I32, 1);
            f.ins(a).br(j, vec![]);
            f.ins(b).br(j, vec![]);
            f.ins(j).ret(Some(va)); // va does not dominate j
        });
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        assert!(msgs.iter().any(|m| m.contains("not dominated")), "{msgs:?}");
    }

    #[test]
    fn rejects_arithmetic_on_i1() {
        let m = module_with(|f| {
            let e = f.create_block();
            let _x = f.append_block_param(e, Type::I32);
            let a = f.ins(e).iconst(Type::I1, 1);
            let s = f.ins(e).int_binary(IntBinOp::Add, a, a);
            let ok = f.ins(e).int_binary(IntBinOp::Xor, a, s);
            let _ = ok;
            let r = f.ins(e).iconst(Type::I32, 0);
            f.ins(e).ret(Some(r));
        });
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].contains("'add' is not defined on i1"));
    }

    /// The G7 instructions: well-formed ones pass; a bit operation on
    /// `i1` or a byte swap of one byte, an `alloca` of a 32-bit size or of an
    /// alignment that is not a power of two, and a frame address that is not
    /// a pointer are rejected.
    #[test]
    fn builtin_instructions_are_checked() {
        use frc_ir::IntUnOp;
        // A `void (i32, i64)` function.
        let module_with = |build: &dyn Fn(&mut Function)| {
            let mut m = Module::new("t");
            let fr = m.declare_function("f", Signature::new(vec![Type::I32, Type::I64], None, false), Linkage::Export);
            build(m.func_mut(fr));
            m
        };
        let good = module_with(&|f| {
            let e = f.create_block();
            let x = f.append_block_param(e, Type::I32);
            let n = f.append_block_param(e, Type::I64);
            let c = f.ins(e).int_unary(IntUnOp::Clz, x);
            let _ = f.ins(e).int_unary(IntUnOp::Bswap, x);
            let _ = f.ins(e).frame_addr();
            let _ = f.ins(e).return_addr();
            let _ = f.ins(e).alloca(n, 16);
            let t = f.create_block();
            let z = f.ins(e).iconst(Type::I32, 0);
            let cond = f.ins(e).icmp(frc_ir::IntCC::Eq, c, z);
            let r = f.create_block();
            f.ins(e).condbr(cond, t, vec![], r, vec![]);
            f.ins(t).trap();
            f.ins(r).ret(None);
        });
        assert_eq!(verify_module(&good), vec![]);
        let bad = module_with(&|f| {
            let e = f.create_block();
            let x = f.append_block_param(e, Type::I32);
            let n = f.append_block_param(e, Type::I64);
            let b8 = f.ins(e).iconst(Type::I8, 1);
            let b1 = f.ins(e).iconst(Type::I1, 1);
            let _ = f.ins(e).int_unary(IntUnOp::Popcnt, b1);
            let _ = f.ins(e).int_unary(IntUnOp::Bswap, b8);
            let _ = f.ins(e).alloca(x, 16);
            let _ = f.ins(e).alloca(n, 24);
            let _ = f.append_inst(e, InstKind::FrameAddr, Some(Type::I64));
            let _ = f.append_inst(e, InstKind::IntUnary { op: IntUnOp::Clz, arg: x }, Some(Type::I64));
            f.ins(e).ret(None);
        });
        let msgs: Vec<String> = verify_module(&bad).into_iter().map(|e| e.message).collect();
        assert!(msgs.iter().any(|m| m.contains("'popcnt' is not defined on i1")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("'bswap' is not defined on i8")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("the size of an alloca must be i64")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("alloca alignment 24")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("a pointer")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("result type differs from operand type")), "{msgs:?}");
    }

    /// G9: atomic operations on an integer of 8 to 64 bits at a pointer, with
    /// orders a load / store can have.
    #[test]
    fn atomic_instructions_are_checked() {
        use frc_ir::{AtomicOrder as O, AtomicRmwOp};
        let mut m = Module::new("t");
        let fr = m.declare_function("f", Signature::new(vec![Type::Ptr, Type::I32, Type::F64], None, false), Linkage::Export);
        {
            let f = m.func_mut(fr);
            let e = f.create_block();
            let p = f.append_block_param(e, Type::Ptr);
            let x = f.append_block_param(e, Type::I32);
            let d = f.append_block_param(e, Type::F64);
            let ok = f.ins(e).atomic_load(Type::I32, p, O::SeqCst);
            f.ins(e).atomic_store(ok, p, O::Release);
            let _ = f.ins(e).atomic_rmw(AtomicRmwOp::Add, p, x, O::Relaxed);
            let _ = f.ins(e).atomic_cas(p, x, x, O::AcqRel, O::Acquire);
            f.ins(e).fence(O::SeqCst, false);
            // Errors: a float, a load with release, a store with acquire, a
            // pointer that is not one, a failed compare-exchange that stores.
            let _ = f.ins(e).atomic_rmw(AtomicRmwOp::Add, p, d, O::Relaxed);
            let _ = f.ins(e).atomic_load(Type::I64, p, O::Release);
            f.ins(e).atomic_store(x, p, O::Acquire);
            let _ = f.ins(e).atomic_load(Type::I32, x, O::Relaxed);
            let _ = f.ins(e).atomic_cas(p, x, x, O::SeqCst, O::Release);
            f.ins(e).ret(None);
        }
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        assert_eq!(msgs.len(), 5, "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("defined on i8, i16, i32 and i64")), "{msgs:?}");
        assert_eq!(msgs.iter().filter(|m| m.contains("invalid memory order for an atomic load")).count(), 2, "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("invalid memory order for an atomic store")), "{msgs:?}");
        assert!(msgs.iter().any(|m| m.contains("must be ptr")), "{msgs:?}");
    }
    /// G11: the shape of an `asm`: outputs first, operand kinds and sizes
    /// that fit their values, register outputs through a stack slot, the
    /// `i32` result exactly with labels, operands that can be allocated.
    #[test]
    fn asm_instructions_are_checked() {
        use frc_ir::asm::GPR_ALL;
        use frc_ir::{AsmClobbers, AsmData, AsmOperand, AsmOperandKind as K};
        let op = |kind, output, size, arg| AsmOperand { kind, output, early_clobber: false, size, arg };
        let data = |operands: Vec<AsmOperand>, args: Vec<Value>, clobbers: AsmClobbers, labels: u32| AsmData { template: String::new(), basic: false, operands, args, clobbers, labels };
        let mut m = Module::new("t");
        let fr = m.declare_function("f", Signature::new(vec![Type::Ptr, Type::I32], None, false), Linkage::Export);
        {
            let f = m.func_mut(fr);
            let e = f.create_block();
            let p = f.append_block_param(e, Type::Ptr);
            let x = f.append_block_param(e, Type::I32);
            let s = f.create_stack_slot(4, 4);
            let t = f.append_inst(e, InstKind::StackAddr(s), Some(Type::Ptr)).1.unwrap();
            let none = AsmClobbers::default();
            // Valid: "=r" through a slot, "m" by address, "r", "i".
            let ok = vec![op(K::Gpr(GPR_ALL), true, 4, Some(0)), op(K::Mem, false, 4, Some(1)), op(K::Gpr(GPR_ALL), false, 4, Some(2)), op(K::Imm(3), false, 0, None)];
            f.append_inst(e, InstKind::Asm(Box::new(data(ok, vec![t, p, x], none, 0))), None);
            // Errors: an output through a pointer that is not a slot; an
            // output after an input; an 8-byte register input of an i32; a
            // result without labels; no register left.
            f.append_inst(e, InstKind::Asm(Box::new(data(vec![op(K::Gpr(GPR_ALL), true, 4, Some(0))], vec![p], none, 0))), None);
            f.append_inst(e, InstKind::Asm(Box::new(data(vec![op(K::Gpr(GPR_ALL), false, 4, Some(0)), op(K::Gpr(GPR_ALL), true, 4, Some(1))], vec![x, t], none, 0))), None);
            f.append_inst(e, InstKind::Asm(Box::new(data(vec![op(K::Gpr(GPR_ALL), false, 8, Some(0))], vec![x], none, 0))), None);
            f.append_inst(e, InstKind::Asm(Box::new(data(Vec::new(), Vec::new(), none, 0))), Some(Type::I32));
            let all = AsmClobbers { gpr: GPR_ALL, ..AsmClobbers::default() };
            f.append_inst(e, InstKind::Asm(Box::new(data(vec![op(K::Gpr(GPR_ALL), false, 4, Some(0))], vec![x], all, 0))), None);
            f.ins(e).ret(None);
        }
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        for want in ["asm output 0 must be stored to a stack slot address", "asm outputs must come before its inputs", "invalid asm operand 0 (Gpr(65487), size 8, value Some(I32))", "an asm has an i32 result exactly when it has labels", frc_ir::asm::IMPOSSIBLE] {
            assert!(msgs.iter().any(|m| m.contains(want)), "missing '{want}' in {msgs:#?}");
        }
        assert_eq!(msgs.len(), 5, "{msgs:#?}");
    }

    /// R6 (docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md): a constant is kept
    /// sign-extended from its type's width; any other form is rejected.
    #[test]
    fn constants_must_be_canonical() {
        let mut m = Module::new("t");
        let fr = m.declare_function("f", Signature::new(vec![], None, false), Linkage::Export);
        let f = m.func_mut(fr);
        let e = f.create_block();
        for (v, t) in [(-1, Type::I32), (-128, Type::I8), (0x7fff, Type::I16), (1, Type::I1), (0xffff_ffff, Type::I64), (-1, Type::Ptr)] {
            f.append_inst(e, InstKind::Iconst(v), Some(t));
        }
        f.ins(e).ret(None);
        assert_eq!(verify_module(&m), vec![]);
        let f = m.func_mut(fr);
        for (v, t) in [(0xffff_ffff, Type::I32), (255, Type::I8), (0x8000, Type::I16), (-1, Type::I1)] {
            f.append_inst(e, InstKind::Iconst(v), Some(t));
        }
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        for want in ["iconst.i32 4294967295 is not in canonical form (the low 32 bits sign-extended: -1)", "iconst.i8 255 is not in canonical form (the low 8 bits sign-extended: -1)", "iconst.i16 32768 is not in canonical form (the low 16 bits sign-extended: -32768)", "iconst.i1 -1 is not in canonical form (0 or 1: 1)"] {
            assert!(msgs.iter().any(|m| m.contains(want)), "missing '{want}' in {msgs:#?}");
        }
        assert_eq!(msgs.len(), 4, "{msgs:#?}");
        // The builder and the parser produce the canonical form.
        let f = m.func_mut(fr);
        let e2 = f.create_block();
        let c = f.ins(e2).iconst(Type::I32, 0xffff_ffff);
        let frc_ir::ValueDef::Inst(ci) = f.value_def(c) else { panic!("an instruction") };
        assert!(matches!(f.inst(ci).kind, InstKind::Iconst(-1)));
        let text = "module \"t\"\n\nfunc export @g() -> i32 {\nbb0:\n  v0 = iconst.i32 4294967295\n  v1 = iconst.i8 200\n  ret v0\n}\n";
        let parsed = frc_ir::parser::parse_module(text).expect("parses");
        let g = &parsed.functions[0];
        let kinds: Vec<_> = g.insts.iter().map(|d| d.kind.clone()).collect();
        assert!(matches!(kinds[..], [InstKind::Iconst(-1), InstKind::Iconst(-56)]), "{kinds:?}");
        assert_eq!(verify_module(&parsed), vec![]);
    }

    #[test]
    fn use_before_def_in_block() {
        let mut m = Module::new("t");
        let fr = m.declare_function("f", Signature::new(vec![], None, false), Linkage::Export);
        let f = m.func_mut(fr);
        let e = f.create_block();
        let (_, v) = f.append_inst(e, InstKind::Iconst(1), Some(Type::I32));
        let v = v.unwrap();
        // Manually append a use before the def by reordering.
        let (_, w) = f.append_inst(e, InstKind::Ineg(v), Some(Type::I32));
        let _ = w;
        f.block_mut(e).insts.swap(0, 1);
        f.ins(e).ret(None);
        let msgs: Vec<String> = verify_module(&m).into_iter().map(|e| e.message).collect();
        assert!(msgs.iter().any(|m| m.contains("before its definition")), "{msgs:?}");
    }

    #[test]
    fn aggregate_conventions_are_checked() {
        use frc_ir::ArgExt;
        let two = |ret2| Signature { ret2, ..Signature::new(vec![], Some(Type::I64), false) };
        // Well-formed: two results, result2 of a call, ret with two values.
        let mut m = Module::new("t");
        let callee = m.declare_function("callee", two(Some(Type::F64)), Linkage::Import);
        let single = m.declare_function("single", two(None), Linkage::Import);
        let fr = m.declare_function("f", two(Some(Type::F64)), Linkage::Export);
        {
            let f = m.func_mut(fr);
            let e = f.create_block();
            let a = f.ins(e).call(callee, vec![], Some(Type::I64)).unwrap();
            let b = f.ins(e).result2(a, Type::F64);
            f.ins(e).ret2(a, b);
        }
        assert_eq!(verify_module(&m), vec![]);

        let msgs = |m: &Module| -> Vec<String> { verify_module(m).into_iter().map(|e| e.message).collect() };
        // result2 with the wrong type / of a non-call / of a single-result call.
        let mut bad = m.clone();
        {
            let f = bad.func_mut(fr);
            *f = Function::new("f", two(Some(Type::F64)), Linkage::Export);
            let e = f.create_block();
            let a = f.ins(e).call(callee, vec![], Some(Type::I64)).unwrap();
            let wrong = f.ins(e).result2(a, Type::I64);
            let k = f.ins(e).iconst(Type::I64, 1);
            let not_call = f.ins(e).result2(k, Type::F64);
            let s = f.ins(e).call(single, vec![], Some(Type::I64)).unwrap();
            let no_second = f.ins(e).result2(s, Type::F64);
            let _ = (wrong, no_second);
            f.ins(e).ret(Some(not_call));
        }
        let got = msgs(&bad);
        assert!(got.iter().any(|m| m.contains("does not match the signature's second return")), "{got:?}");
        assert!(got.iter().any(|m| m.contains("is not the result of a call")), "{got:?}");
        assert!(got.iter().any(|m| m.contains("has no second return value")), "{got:?}");
        assert!(got.iter().any(|m| m.contains("ret with one value in a function that returns two values")), "{got:?}");

        // ret2 in a single-result function; malformed byval attributes.
        let mut bad = Module::new("t");
        let mut sig = Signature::new(vec![Type::I64, Type::Ptr], Some(Type::I64), false);
        sig.param_ext = vec![ArgExt::byval(16), ArgExt::byval(12)];
        bad.declare_function("g", sig, Linkage::Import);
        let fr = bad.declare_function("g2", Signature::new(vec![Type::I64], Some(Type::I64), false), Linkage::Export);
        {
            let f = bad.func_mut(fr);
            let e = f.create_block();
            let a = f.append_block_param(e, Type::I64);
            f.ins(e).ret2(a, a);
        }
        let got = msgs(&bad);
        assert!(got.iter().any(|m| m.contains("byval parameter 0 must have type ptr")), "{got:?}");
        assert!(got.iter().any(|m| m.contains("byval size 12")), "{got:?}");
        assert!(got.iter().any(|m| m.contains("does not return two values")), "{got:?}");
        let mut bad = Module::new("t");
        let mut sig = Signature::new(vec![Type::Ptr, Type::Ptr], None, false);
        sig.param_ext = vec![ArgExt::ByVal { size: 32, align: 16 }, ArgExt::ByVal { size: 32, align: 32 }];
        bad.declare_function("a", sig, Linkage::Import);
        let got = msgs(&bad);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].contains("byval alignment 32 of parameter 1 must be 8 or 16"), "{got:?}");

        // Attributes beyond the parameters are only valid on variadic
        // (call-site) signatures.
        let mut bad = Module::new("t");
        let mut sig = Signature::new(vec![Type::I32], None, false);
        sig.param_ext = vec![ArgExt::None, ArgExt::byval(8)];
        bad.declare_function("h", sig.clone(), Linkage::Import);
        assert!(msgs(&bad).iter().any(|m| m.contains("2 parameter attributes for 1 parameters")));
        let mut good = Module::new("t");
        sig.variadic = true;
        good.declare_function("h", sig, Linkage::Import);
        assert_eq!(verify_module(&good), vec![]);
    }
}

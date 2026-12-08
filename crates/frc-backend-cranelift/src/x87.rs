//! `long double` (FIR `f80`) in the Cranelift backend (docs/COMPAT_AUDIT.md,
//! step L5).
//!
//! Cranelift 0.135 has no 80-bit float, no x87 code and no way to express
//! the SysV X87 convention (16-byte aligned memory arguments, results in
//! `%st0`). So:
//!
//! * **Values**: an `f80` is an `i128` holding the 80-bit pattern in its
//!   low 80 bits (the rest zero). Loads read 8 + 2 bytes, stores write the
//!   10 significant bytes; `fneg` flips bit 79; `select` and block
//!   parameters move `i128`s.
//! * **Operations** call local helper functions written in x87 machine code
//!   (`Helper`), with the value as two `i64` halves (`isplit`/`iconcat`):
//!   arithmetic, compares, conversions. They are leaf functions that work
//!   in the red zone.
//! * **Calls** whose signature or arguments have an `f80` go through one
//!   generic trampoline (as libffi does): the caller fills an *argument
//!   block* in its frame — the six integer and eight SSE argument
//!   registers, the stack words of the call laid out by the SysV rules
//!   (`classify`), the callee's address and `%al` — and calls
//!   `__frc_x87_call(block)`, which loads the registers, copies the stack
//!   words, calls, and writes `rax`, `rdx`, `xmm0`, `xmm1` (and `%st0`,
//!   popped, in the `_st0` variant; `%st0` and `%st1`, a `_Complex long
//!   double`, in the `_st01` variant) back into the block.
//! * **Definitions** of functions whose signature has an `f80`: the
//!   function's symbol is an *entry adapter* in machine code that stores
//!   the argument registers into a block in its frame, records where the
//!   stack arguments are, calls the Cranelift body (`(block) -> ()`, a
//!   local symbol `<name>.x87body`) and returns the results the body left
//!   in the block (an `f80` one in `%st0`; a `_Complex long double` in
//!   `%st0`, real part, and `%st1`, imaginary part). The block's first 176 bytes
//!   are laid out like the SysV register save area, so `va_start` in such
//!   a function points `reg_save_area` at it.
//!
//! The machine code is assembled with franker-native's x86-64 encoder
//! (`frc_backend_native::x64`, checked against GNU `as`).

use super::*;
use frc_backend_native::x64::{AluOp, Code, Cond, Gpr, Inst as X, Mem, Rm, ShiftOp, Size, Sym, X87MemOp, X87Op, XRm, Xmm, R11, R12, R8, R9, RAX, RBP, RBX, RCX, RDI, RDX, RSI, RSP};

// Argument block layout (byte offsets).
/// rdi, rsi, rdx, rcx, r8, r9 (8 bytes each).
pub(crate) const B_GP: i32 = 0;
/// xmm0–xmm7 (16 bytes each, the low 8 used).
pub(crate) const B_XMM: i32 = 48;
pub(crate) const B_RAX: i32 = 176;
pub(crate) const B_RDX: i32 = 184;
/// An `f80` result (10 bytes).
pub(crate) const B_ST0: i32 = 192;
/// Call: the callee's address. Definition: the address of the incoming
/// stack arguments.
pub(crate) const B_TARGET: i32 = 208;
/// Call: the number of 8-byte stack words (even).
pub(crate) const B_NSTACK: i32 = 216;
/// Call: the value of `%al` (SSE registers used, for variadic callees).
pub(crate) const B_AL: i32 = 224;
/// A second `f80` result (10 bytes): the imaginary part of a `_Complex
/// long double`, returned in `%st1`.
pub(crate) const B_ST1: i32 = 240;
/// Call: the stack words, copied to the outgoing argument area.
pub(crate) const B_STACK: i32 = 256;

const INT_ARGS: [Gpr; 6] = [RDI, RSI, RDX, RCX, R8, R9];

/// Helper functions in x87 machine code (local symbols of every module
/// that has `f80` code).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Helper {
    Add,
    Sub,
    Mul,
    Div,
    /// Compare (`fcomip`: invalid for quiet NaNs too, C's `<` `<=` `>`
    /// `>=`) and quiet compare (`fucomip`, `==` `!=`): 0 less, 1 equal,
    /// 2 greater, 3 unordered.
    Cmp,
    Ucmp,
    FromI64,
    FromU64,
    /// Saturating conversions (NaN → 0), as FIR specifies.
    ToI64,
    ToU64,
    FromF32,
    FromF64,
    ToF32,
    ToF64,
    /// The trampoline, without an `f80` result, with one (`%st0`), with
    /// two (`%st0`, `%st1`: a `_Complex long double`).
    Call,
    CallSt0,
    CallSt01,
}

impl Helper {
    pub(crate) const ALL: [Helper; 17] = [
        Helper::Add,
        Helper::Sub,
        Helper::Mul,
        Helper::Div,
        Helper::Cmp,
        Helper::Ucmp,
        Helper::FromI64,
        Helper::FromU64,
        Helper::ToI64,
        Helper::ToU64,
        Helper::FromF32,
        Helper::FromF64,
        Helper::ToF32,
        Helper::ToF64,
        Helper::Call,
        Helper::CallSt0,
        Helper::CallSt01,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Helper::Add => "__frc_x87_add",
            Helper::Sub => "__frc_x87_sub",
            Helper::Mul => "__frc_x87_mul",
            Helper::Div => "__frc_x87_div",
            Helper::Cmp => "__frc_x87_cmp",
            Helper::Ucmp => "__frc_x87_ucmp",
            Helper::FromI64 => "__frc_x87_from_i64",
            Helper::FromU64 => "__frc_x87_from_u64",
            Helper::ToI64 => "__frc_x87_to_i64",
            Helper::ToU64 => "__frc_x87_to_u64",
            Helper::FromF32 => "__frc_x87_from_f32",
            Helper::FromF64 => "__frc_x87_from_f64",
            Helper::ToF32 => "__frc_x87_to_f32",
            Helper::ToF64 => "__frc_x87_to_f64",
            Helper::Call => "__frc_x87_call",
            Helper::CallSt0 => "__frc_x87_call_st0",
            Helper::CallSt01 => "__frc_x87_call_st01",
        }
    }

    pub(crate) fn signature(self, call_conv: CallConv) -> ir::Signature {
        use types::{F32, F64, I32, I64};
        let (params, rets): (&[types::Type], &[types::Type]) = match self {
            Helper::Add | Helper::Sub | Helper::Mul | Helper::Div => (&[I64, I64, I64, I64], &[I64, I64]),
            Helper::Cmp | Helper::Ucmp => (&[I64, I64, I64, I64], &[I32]),
            Helper::FromI64 | Helper::FromU64 => (&[I64], &[I64, I64]),
            Helper::ToI64 | Helper::ToU64 => (&[I64, I64], &[I64]),
            Helper::FromF32 => (&[F32], &[I64, I64]),
            Helper::FromF64 => (&[F64], &[I64, I64]),
            Helper::ToF32 => (&[I64, I64], &[F32]),
            Helper::ToF64 => (&[I64, I64], &[F64]),
            Helper::Call | Helper::CallSt0 | Helper::CallSt01 => (&[I64], &[]),
        };
        let mut s = ir::Signature::new(call_conv);
        s.params.extend(params.iter().map(|t| AbiParam::new(*t)));
        s.returns.extend(rets.iter().map(|t| AbiParam::new(*t)));
        s
    }

    /// The machine code.
    pub(crate) fn code(self) -> Vec<u8> {
        let mut c = Code::new();
        let insts = match self {
            Helper::Add | Helper::Sub | Helper::Mul | Helper::Div => {
                let op = match self {
                    Helper::Add => X87Op::Faddp,
                    Helper::Sub => X87Op::Fsubp,
                    Helper::Mul => X87Op::Fmulp,
                    _ => X87Op::Fdivp,
                };
                let mut v = Vec::new();
                put80(&mut v, RDI, RSI, -32);
                put80(&mut v, RDX, RCX, -16);
                v.push(fld(X87MemOp::FldT, -32));
                v.push(fld(X87MemOp::FldT, -16));
                // st1 = st1 op st0 (a op b), pop.
                v.push(X::X87 { op, i: 1 });
                v.push(fld(X87MemOp::FstpT, -32));
                get80(&mut v, -32);
                v.push(X::Ret);
                v
            }
            Helper::Cmp | Helper::Ucmp => {
                let (done, ret0) = (c.new_label(), c.new_label());
                let mut v = Vec::new();
                put80(&mut v, RDI, RSI, -32);
                put80(&mut v, RDX, RCX, -16);
                v.push(fld(X87MemOp::FldT, -16));
                v.push(fld(X87MemOp::FldT, -32));
                // a (st0) against b (st1): the flags of `ucomisd a, b`.
                v.push(X::X87 { op: if self == Helper::Cmp { X87Op::Fcomip } else { X87Op::Fucomip }, i: 1 });
                v.push(X::X87 { op: X87Op::FstpSt, i: 0 });
                // `mov` leaves the flags alone.
                v.push(X::MovRI { size: Size::D, dst: RAX, imm: 3 });
                v.push(X::Jcc(Cond::P, done));
                v.push(X::MovRI { size: Size::D, dst: RAX, imm: 0 });
                v.push(X::Jcc(Cond::B, ret0));
                v.push(X::MovRI { size: Size::D, dst: RAX, imm: 1 });
                v.push(X::Jcc(Cond::E, done));
                v.push(X::MovRI { size: Size::D, dst: RAX, imm: 2 });
                v.push(X::Bind(done));
                v.push(X::Bind(ret0));
                v.push(X::Ret);
                v
            }
            Helper::FromI64 | Helper::FromU64 => {
                let mut v = vec![X::MovMR { size: Size::Q, dst: Mem::base(RSP, -16), src: RDI }, fld(X87MemOp::FildQ, -16)];
                if self == Helper::FromU64 {
                    // `fild` read it as signed.
                    v.extend(frc_backend_native::x87seq::from_u64_fixup(&mut c, RDI, Mem::base(RSP, -4)));
                }
                v.push(fld(X87MemOp::FstpT, -32));
                get80(&mut v, -32);
                v.push(X::Ret);
                v
            }
            Helper::ToI64 | Helper::ToU64 => {
                // Saturating, in the red zone (`x87seq::to_int`).
                let mut v = Vec::new();
                put80(&mut v, RDI, RSI, -32);
                v.push(fld(X87MemOp::FldT, -32));
                let s = frc_backend_native::x87seq::Scratch { saved_cw: Mem::base(RSP, -8), trunc_cw: Mem::base(RSP, -6), konst: Mem::base(RSP, -4), int: Mem::base(RSP, -16) };
                v.extend(frc_backend_native::x87seq::to_int(&mut c, &s, self == Helper::ToI64, 64, RAX));
                v.push(X::Ret);
                v
            }
            Helper::FromF32 | Helper::FromF64 => {
                let double = self == Helper::FromF64;
                let mut v = vec![
                    X::SseStore { double, dst: Mem::base(RSP, -16), src: Xmm(0) },
                    // `fld` of an f32/f64 quiets a signalling NaN (C's conversion).
                    fld(if double { X87MemOp::FldD } else { X87MemOp::FldS }, -16),
                    fld(X87MemOp::FstpT, -32),
                ];
                get80(&mut v, -32);
                v.push(X::Ret);
                v
            }
            Helper::ToF32 | Helper::ToF64 => {
                // One rounding, by `fstp` to the narrower format.
                let double = self == Helper::ToF64;
                let mut v = Vec::new();
                put80(&mut v, RDI, RSI, -32);
                v.push(fld(X87MemOp::FldT, -32));
                v.push(fld(if double { X87MemOp::FstpD } else { X87MemOp::FstpS }, -16));
                v.push(X::SseMov { double, dst: Xmm(0), src: XRm::M(Mem::base(RSP, -16)) });
                v.push(X::Ret);
                v
            }
            Helper::Call => trampoline(&mut c, 0),
            Helper::CallSt0 => trampoline(&mut c, 1),
            Helper::CallSt01 => trampoline(&mut c, 2),
        };
        c.assemble(&insts, true);
        c.finish().expect("x87 helper labels are bound");
        c.bytes
    }
}

/// The entry adapter of a defined function whose signature has an `f80`
/// and which returns `x87_results` of them (`x87_results`): machine code
/// and the offset of the 4-byte PC-relative call to its body.
pub(crate) fn entry_adapter(x87_results: u8) -> (Vec<u8>, u32) {
    let mut v = vec![X::Push(RBP), X::MovRR { size: Size::Q, dst: RBP, src: RSP }, X::AluRI { op: AluOp::Sub, size: Size::Q, dst: RSP, imm: B_STACK }];
    for (k, r) in INT_ARGS.iter().enumerate() {
        v.push(X::MovMR { size: Size::Q, dst: Mem::base(RSP, B_GP + 8 * k as i32), src: *r });
    }
    for k in 0..8u8 {
        v.push(X::SseStore { double: true, dst: Mem::base(RSP, B_XMM + 16 * i32::from(k)), src: Xmm(k) });
    }
    v.push(X::Lea { dst: RAX, mem: Mem::base(RBP, 16) });
    v.push(X::MovMR { size: Size::Q, dst: Mem::base(RSP, B_TARGET), src: RAX });
    v.push(X::MovRR { size: Size::Q, dst: RDI, src: RSP });
    v.push(X::CallSym(Sym(0)));
    // A pair: the imaginary part first, so that it ends in st1.
    if x87_results == 2 {
        v.push(X::X87M { op: X87MemOp::FldT, mem: Mem::base(RSP, B_ST1) });
    }
    if x87_results >= 1 {
        v.push(X::X87M { op: X87MemOp::FldT, mem: Mem::base(RSP, B_ST0) });
    }
    v.push(X::MovRM { size: Size::Q, dst: RAX, src: Mem::base(RSP, B_RAX) });
    v.push(X::MovRM { size: Size::Q, dst: RDX, src: Mem::base(RSP, B_RDX) });
    v.push(X::SseMov { double: true, dst: Xmm(0), src: XRm::M(Mem::base(RSP, B_XMM)) });
    v.push(X::SseMov { double: true, dst: Xmm(1), src: XRm::M(Mem::base(RSP, B_XMM + 16)) });
    v.push(X::MovRR { size: Size::Q, dst: RSP, src: RBP });
    v.push(X::Pop(RBP));
    v.push(X::Ret);
    let mut c = Code::new();
    c.assemble(&v, true);
    c.finish().expect("no labels");
    let reloc = c.relocs.first().expect("the call to the body");
    (c.bytes.clone(), reloc.offset as u32)
}

fn fld(op: X87MemOp, disp: i32) -> X {
    X::X87M { op, mem: Mem::base(RSP, disp) }
}

/// The 80-bit value in `lo`:`hi` to `[rsp + disp]` (10 bytes).
fn put80(v: &mut Vec<X>, lo: Gpr, hi: Gpr, disp: i32) {
    v.push(X::MovMR { size: Size::Q, dst: Mem::base(RSP, disp), src: lo });
    v.push(X::MovMR { size: Size::W, dst: Mem::base(RSP, disp + 8), src: hi });
}

/// The 80-bit value at `[rsp + disp]` to `rax`:`rdx` (the high 48 bits zero).
fn get80(v: &mut Vec<X>, disp: i32) {
    v.push(X::MovRM { size: Size::Q, dst: RAX, src: Mem::base(RSP, disp) });
    v.push(X::Movzx { from: Size::W, dst: RDX, src: Rm::M(Mem::base(RSP, disp + 8)) });
}

/// `__frc_x87_call(block)`: the call the block describes (module comment),
/// popping `x87_results` results off the x87 stack (0, `%st0`, or `%st0`
/// and `%st1`).
fn trampoline(c: &mut Code, x87_results: u8) -> Vec<X> {
    let (top, done) = (c.new_label(), c.new_label());
    // rbx (the block) and r12 (alignment) are saved: rsp is 16-aligned
    // after the three pushes, and stays so (an even number of words).
    let mut v = vec![X::Push(RBP), X::MovRR { size: Size::Q, dst: RBP, src: RSP }, X::Push(RBX), X::Push(R12), X::MovRR { size: Size::Q, dst: RBX, src: RDI }];
    v.push(X::MovRM { size: Size::Q, dst: RCX, src: Mem::base(RBX, B_NSTACK) });
    v.push(X::MovRR { size: Size::Q, dst: RAX, src: RCX });
    v.push(X::Shift { op: ShiftOp::Shl, size: Size::Q, dst: RAX, amount: Some(3) });
    v.push(X::AluRR { op: AluOp::Sub, size: Size::Q, dst: RSP, src: RAX });
    // Copy the stack words, r11 counting up.
    v.push(X::MovRI { size: Size::D, dst: R11, imm: 0 });
    v.push(X::Bind(top));
    v.push(X::AluRR { op: AluOp::Cmp, size: Size::Q, dst: R11, src: RCX });
    v.push(X::Jcc(Cond::Ae, done));
    v.push(X::MovRM { size: Size::Q, dst: RAX, src: Mem::Index { base: RBX, index: R11, scale: 8, disp: B_STACK } });
    v.push(X::MovMR { size: Size::Q, dst: Mem::Index { base: RSP, index: R11, scale: 8, disp: 0 }, src: RAX });
    v.push(X::AluRI { op: AluOp::Add, size: Size::Q, dst: R11, imm: 1 });
    v.push(X::Jmp(top));
    v.push(X::Bind(done));
    for k in 0..8u8 {
        v.push(X::SseMov { double: true, dst: Xmm(k), src: XRm::M(Mem::base(RBX, B_XMM + 16 * i32::from(k))) });
    }
    for (k, r) in INT_ARGS.iter().enumerate() {
        v.push(X::MovRM { size: Size::Q, dst: *r, src: Mem::base(RBX, B_GP + 8 * k as i32) });
    }
    v.push(X::MovRM { size: Size::D, dst: RAX, src: Mem::base(RBX, B_AL) });
    v.push(X::MovRM { size: Size::Q, dst: R11, src: Mem::base(RBX, B_TARGET) });
    v.push(X::CallR(R11));
    v.push(X::MovMR { size: Size::Q, dst: Mem::base(RBX, B_RAX), src: RAX });
    v.push(X::MovMR { size: Size::Q, dst: Mem::base(RBX, B_RDX), src: RDX });
    v.push(X::SseStore { double: true, dst: Mem::base(RBX, B_XMM), src: Xmm(0) });
    v.push(X::SseStore { double: true, dst: Mem::base(RBX, B_XMM + 16), src: Xmm(1) });
    // The callee's `long double` result(s): popped, so the x87 stack is
    // empty again (a pair: the real part, then the imaginary part).
    if x87_results >= 1 {
        v.push(X::X87M { op: X87MemOp::FstpT, mem: Mem::base(RBX, B_ST0) });
    }
    if x87_results == 2 {
        v.push(X::X87M { op: X87MemOp::FstpT, mem: Mem::base(RBX, B_ST1) });
    }
    v.push(X::Lea { dst: RSP, mem: Mem::base(RBP, -16) });
    v.push(X::Pop(R12));
    v.push(X::Pop(RBX));
    v.push(X::Pop(RBP));
    v.push(X::Ret);
    v
}

pub(crate) use frc_codegen::sysv::ArgPlace as Place;

/// The places of arguments of types `tys` with the attributes of `sig`
/// (`frc_codegen::sysv::layout`), the eightbytes of stack they take, and
/// the integer and SSE registers used.
pub(crate) fn classify(sig: &Signature, tys: &[Type]) -> (Vec<Place>, u32, u32, u32) {
    let l = frc_codegen::sysv::layout(tys.iter().enumerate().map(|(i, t)| (*t, sig.ext_of(i))));
    (l.places, l.stack_words, l.gp, l.sse)
}

/// How many `f80` results a signature returns on the x87 stack: 1 in
/// `%st0`, 2 (`_Complex long double`, class `COMPLEX_X87`) in `%st0` and
/// `%st1`.
pub(crate) fn x87_results(sig: &Signature) -> u8 {
    match (sig.ret, sig.ret2) {
        (Some(Type::F80), Some(Type::F80)) => 2,
        (Some(Type::F80), _) => 1,
        _ => 0,
    }
}

/// Block offsets of the first and second result (SysV: each in the next
/// register of its class; an `f80` in `%st0`, a second one in `%st1`).
pub(crate) fn result_offsets(ret: Option<Type>, ret2: Option<Type>) -> (i32, i32) {
    let first = match ret {
        Some(Type::F80) => B_ST0,
        Some(t) if t.is_float() => B_XMM,
        _ => B_RAX,
    };
    let second = match (ret, ret2) {
        (Some(Type::F80), Some(Type::F80)) => B_ST1,
        (Some(a), Some(b)) if b.is_float() && a.is_float() => B_XMM + 16,
        (_, Some(b)) if b.is_float() => B_XMM,
        (Some(a), Some(_)) if !a.is_float() => B_RDX,
        _ => B_RAX,
    };
    (first, second)
}

/// Is `sig` beyond Cranelift's ABI code: an `f80` parameter or result
/// (class X87), or a 16-byte aligned by-value argument (Cranelift places
/// `StructArgument`s 8-byte aligned)? Calls with such a signature go
/// through the trampoline, definitions get an entry adapter.
pub(crate) fn needs_adapter(sig: &Signature) -> bool {
    sig.uses_f80() || sig.param_ext.iter().any(|e| matches!(e, ArgExt::ByVal { align, .. } if *align > 8))
}

/// Does this call go through the trampoline (an `f80` argument or result,
/// or a signature `needs_adapter`)?
pub(crate) fn is_x87_call(f: &frc_ir::Function, sig: &Signature, args: &[Value]) -> bool {
    needs_adapter(sig) || args.iter().any(|a| f.value_type(*a) == Type::F80)
}

/// Eightbytes of stack (even) of the largest trampoline call of `f`.
pub(crate) fn max_call_words(m: &Module, f: &frc_ir::Function) -> Option<u32> {
    let mut max = None;
    for &bl in &f.layout {
        for &i in &f.block(bl).insts {
            let (sig, args) = match &f.inst(i).kind {
                InstKind::Call { callee, args } => (&m.func(*callee).sig, args),
                InstKind::CallIndirect { sig, args, .. } => (&f.signatures[sig.index()], args),
                _ => continue,
            };
            if is_x87_call(f, sig, args) {
                let tys: Vec<Type> = args.iter().map(|a| f.value_type(*a)).collect();
                let words = classify(sig, &tys).1.next_multiple_of(2);
                max = Some(max.unwrap_or(0).max(words));
            }
        }
    }
    max
}

/// What lowering a function needs for `f80`.
pub(crate) struct X87Fn {
    /// Definition with an `f80` signature: the argument block (the body's
    /// parameter) and the address of the incoming stack arguments.
    pub(crate) def: Option<(ir::Value, ir::Value)>,
    /// The argument block of trampoline calls (one for all calls).
    pub(crate) call_block: Option<ir::StackSlot>,
    /// Helpers imported into the function.
    pub(crate) refs: HashMap<Helper, ir::FuncRef>,
}

fn flags() -> MemFlagsData {
    MemFlagsData::new()
}

impl FnLower<'_> {
    fn helper(&mut self, b: &mut FunctionBuilder<'_>, h: Helper, args: &[ir::Value]) -> Result<Vec<ir::Value>, LowerError> {
        let fref = match self.x87.refs.get(&h) {
            Some(r) => *r,
            None => {
                let id = *self.x87_helpers.get(&h).ok_or("x87 helpers were not declared")?;
                let sref = b.import_signature(h.signature(self.call_conv));
                let name = b.func.declare_imported_user_function(ir::UserExternalName { namespace: 0, index: id.as_u32() });
                let r = b.func.import_function(ir::ExtFuncData { name: ir::ExternalName::user(name), signature: sref, colocated: true, patchable: false });
                self.x87.refs.insert(h, r);
                r
            }
        };
        let call = b.ins().call(fref, args);
        Ok(b.inst_results(call).to_vec())
    }

    fn split80(&self, b: &mut FunctionBuilder<'_>, v: Value) -> Result<(ir::Value, ir::Value), LowerError> {
        let x = self.v(v)?;
        Ok(b.ins().isplit(x))
    }

    /// The `f80` at `p + off`: 8 + 2 bytes.
    pub(crate) fn load80(b: &mut FunctionBuilder<'_>, p: ir::Value, off: i32) -> ir::Value {
        let lo = b.ins().load(types::I64, flags(), p, Offset32::new(off));
        let hi = b.ins().uload16(types::I64, flags(), p, Offset32::new(off + 8));
        b.ins().iconcat(lo, hi)
    }

    /// Store the 10 significant bytes of `x` (an `i128`) at `p + off`.
    pub(crate) fn store80(b: &mut FunctionBuilder<'_>, x: ir::Value, p: ir::Value, off: i32) {
        let (lo, hi) = b.ins().isplit(x);
        b.ins().store(flags(), lo, p, Offset32::new(off));
        b.ins().istore16(flags(), hi, p, Offset32::new(off + 8));
    }

    /// An instruction that reads or produces `f80` values (other than
    /// calls, which `x87_call` handles).
    pub(crate) fn x87_inst(&mut self, b: &mut FunctionBuilder<'_>, i: frc_ir::Inst) -> Result<(), LowerError> {
        let f = self.f;
        let d = f.inst(i);
        let out = match &d.kind {
            InstKind::F80const(c) => {
                let bits = c.to_bits();
                let lo = b.ins().iconst(types::I64, bits as u64 as i64);
                let hi = b.ins().iconst(types::I64, (bits >> 64) as u64 as i64);
                b.ins().iconcat(lo, hi)
            }
            InstKind::Load { ptr, offset, .. } => {
                let p = self.v(*ptr)?;
                Self::load80(b, p, *offset)
            }
            InstKind::Store { value, ptr, offset, .. } => {
                let (x, p) = (self.v(*value)?, self.v(*ptr)?);
                Self::store80(b, x, p, *offset);
                return Ok(());
            }
            InstKind::FloatBinary { op, lhs, rhs } => {
                let (a0, a1) = self.split80(b, *lhs)?;
                let (c0, c1) = self.split80(b, *rhs)?;
                let h = match op {
                    FloatBinOp::Fadd => Helper::Add,
                    FloatBinOp::Fsub => Helper::Sub,
                    FloatBinOp::Fmul => Helper::Mul,
                    FloatBinOp::Fdiv => Helper::Div,
                };
                let r = self.helper(b, h, &[a0, a1, c0, c1])?;
                b.ins().iconcat(r[0], r[1])
            }
            InstKind::Fneg(v) => {
                // The sign is bit 79 (as `fchs`, also for NaNs).
                let (lo, hi) = self.split80(b, *v)?;
                let hi = b.ins().bxor_imm_u(hi, 0x8000);
                b.ins().iconcat(lo, hi)
            }
            InstKind::Fcmp { cc, lhs, rhs } => {
                let (a0, a1) = self.split80(b, *lhs)?;
                let (c0, c1) = self.split80(b, *rhs)?;
                let h = if matches!(cc, FloatCC::Eq | FloatCC::Ne) { Helper::Ucmp } else { Helper::Cmp };
                // 0 less, 1 equal, 2 greater, 3 unordered.
                let k = self.helper(b, h, &[a0, a1, c0, c1])?[0];
                use condcodes::IntCC as C;
                match cc {
                    FloatCC::Lt => b.ins().icmp_imm_u(C::Equal, k, 0),
                    FloatCC::Le => b.ins().icmp_imm_u(C::UnsignedLessThanOrEqual, k, 1),
                    FloatCC::Gt => b.ins().icmp_imm_u(C::Equal, k, 2),
                    FloatCC::Ge => {
                        let m = b.ins().iadd_imm_s(k, -1);
                        b.ins().icmp_imm_u(C::UnsignedLessThanOrEqual, m, 1)
                    }
                    FloatCC::Eq => b.ins().icmp_imm_u(C::Equal, k, 1),
                    FloatCC::Ne => b.ins().icmp_imm_u(C::NotEqual, k, 1),
                }
            }
            InstKind::Select { cond, then, els } => b.ins().select(self.v(*cond)?, self.v(*then)?, self.v(*els)?),
            InstKind::Cast { op, arg } => {
                let r = d.result.ok_or("cast without result")?;
                let (from, to) = (f.value_type(*arg), f.value_type(r));
                match op {
                    CastOp::Sitofp | CastOp::Uitofp => {
                        // To 64 bits first (an i1 is 0/1).
                        let x = self.v(*arg)?;
                        let signed = *op == CastOp::Sitofp && from != Type::I1;
                        let x = if from.bits() >= 64 {
                            x
                        } else if signed {
                            b.ins().sextend(types::I64, x)
                        } else {
                            b.ins().uextend(types::I64, x)
                        };
                        let h = if *op == CastOp::Uitofp && from.bits() >= 64 { Helper::FromU64 } else { Helper::FromI64 };
                        let r = self.helper(b, h, &[x])?;
                        b.ins().iconcat(r[0], r[1])
                    }
                    CastOp::Fptosi | CastOp::Fptoui => {
                        // A narrower result is the 64-bit saturated one,
                        // clamped (exactly `fold::sat_x87_to_int`).
                        let (lo, hi) = self.split80(b, *arg)?;
                        let n = to.bits();
                        let signed = *op == CastOp::Fptosi;
                        let h = if !signed && n >= 64 { Helper::ToU64 } else { Helper::ToI64 };
                        let mut x = self.helper(b, h, &[lo, hi])?[0];
                        if n < 64 {
                            let (min, max) = if signed { (-(1i64 << (n - 1)), (1i64 << (n - 1)) - 1) } else { (0, (1i64 << n) - 1) };
                            let (cmin, cmax) = (b.ins().iconst(types::I64, min), b.ins().iconst(types::I64, max));
                            x = b.ins().smax(x, cmin);
                            x = b.ins().smin(x, cmax);
                            x = b.ins().ireduce(cl_type(to), x);
                            if to == Type::I1 {
                                x = b.ins().band_imm_u(x, 1);
                            }
                        }
                        x
                    }
                    CastOp::Fpromote => {
                        let x = self.v(*arg)?;
                        let r = self.helper(b, if from == Type::F32 { Helper::FromF32 } else { Helper::FromF64 }, &[x])?;
                        b.ins().iconcat(r[0], r[1])
                    }
                    CastOp::Fdemote => {
                        let (lo, hi) = self.split80(b, *arg)?;
                        self.helper(b, if to == Type::F32 { Helper::ToF32 } else { Helper::ToF64 }, &[lo, hi])?[0]
                    }
                    _ => return Err(LowerError::Internal(format!("cast {op:?} from {from:?} to {to:?}"))),
                }
            }
            k => return Err(LowerError::Unsupported(format!("instruction {k:?} on f80 (long double) values"))),
        };
        if let Some(r) = d.result {
            self.values.insert(r, out);
        }
        Ok(())
    }

    /// An integer argument or result widened to the 8 bytes of its register
    /// (sign- or zero-extended as its attribute says).
    fn widen64(b: &mut FunctionBuilder<'_>, x: ir::Value, t: Type, ext: ArgExt) -> ir::Value {
        if t.bits() >= 64 {
            x
        } else if ext == ArgExt::Sext && t != Type::I1 {
            b.ins().sextend(types::I64, x)
        } else {
            b.ins().uextend(types::I64, x)
        }
    }

    /// A call that passes or receives an `f80`, through the trampoline.
    /// Returns the first and second results.
    pub(crate) fn x87_call(&mut self, b: &mut FunctionBuilder<'_>, sig: &Signature, args: &[Value], target: ir::Value) -> Result<(Option<ir::Value>, Option<ir::Value>), LowerError> {
        let st = x87_results(sig);
        if st < 2 && (sig.ret2 == Some(Type::F80) || (sig.ret == Some(Type::F80) && sig.ret2.is_some())) {
            return Err(LowerError::Unsupported("an f80 (long double) result together with a result of another type".into()));
        }
        let f = self.f;
        let tys: Vec<Type> = args.iter().map(|a| f.value_type(*a)).collect();
        let (places, words, _, sse) = classify(sig, &tys);
        let slot = self.x87.call_block.ok_or("no argument block for an x87 call")?;
        let blk = b.ins().stack_addr(types::I64, slot, 0);
        b.ins().store(flags(), target, blk, Offset32::new(B_TARGET));
        let n = b.ins().iconst(types::I64, i64::from(words.next_multiple_of(2)));
        b.ins().store(flags(), n, blk, Offset32::new(B_NSTACK));
        let al = b.ins().iconst(types::I64, i64::from(sse));
        b.ins().store(flags(), al, blk, Offset32::new(B_AL));
        for (k, (&a, place)) in args.iter().zip(&places).enumerate() {
            let (t, ext) = (tys[k], sig.ext_of(k));
            let x = self.v(a)?;
            let off = match *place {
                Place::Gp(r) => B_GP + 8 * i32::from(r),
                Place::Xmm(r) => B_XMM + 16 * i32::from(r),
                Place::Stack(e) => B_STACK + 8 * e as i32,
            };
            if let ArgExt::ByVal { size, .. } = ext {
                let dst = b.ins().iadd_imm_s(blk, i64::from(off));
                if size > 128 {
                    let len = b.ins().iconst(types::I64, i64::from(size));
                    b.call_memcpy(self.config, dst, x, len);
                } else {
                    b.emit_small_memory_copy(self.config, dst, x, u64::from(size), 1, 1, true, flags());
                }
            } else if t == Type::F80 {
                Self::store80(b, x, blk, off);
            } else if t.is_float() {
                b.ins().store(flags(), x, blk, Offset32::new(off));
            } else {
                let w = Self::widen64(b, x, t, ext);
                b.ins().store(flags(), w, blk, Offset32::new(off));
            }
        }
        let h = match st {
            2 => Helper::CallSt01,
            1 => Helper::CallSt0,
            _ => Helper::Call,
        };
        self.helper(b, h, &[blk])?;
        let (o1, o2) = result_offsets(sig.ret, sig.ret2);
        let load = |b: &mut FunctionBuilder<'_>, t: Type, off: i32| if t == Type::F80 { Self::load80(b, blk, off) } else { b.ins().load(cl_type(t), flags(), blk, Offset32::new(off)) };
        let first = sig.ret.map(|t| load(b, t, o1));
        let second = sig.ret2.map(|t| load(b, t, o2));
        Ok((first, second))
    }

    /// Entry of a function defined with an `f80` signature: its parameters
    /// from the argument block the entry adapter filled.
    pub(crate) fn x87_params(&mut self, b: &mut FunctionBuilder<'_>) -> Result<(), LowerError> {
        let f = self.f;
        let (blk, sp) = self.x87.def.ok_or("not an x87 definition")?;
        let entry = f.entry().ok_or("no entry block")?;
        let (places, ..) = classify(&f.sig, &f.sig.params);
        for (k, (&p, place)) in f.block(entry).params.iter().zip(&places).enumerate() {
            let t = f.value_type(p);
            let x = match (*place, f.sig.ext_of(k)) {
                // The caller's copy in the incoming argument area.
                (Place::Stack(e), ArgExt::ByVal { .. }) => b.ins().iadd_imm_s(sp, 8 * i64::from(e)),
                (Place::Stack(e), _) if t == Type::F80 => Self::load80(b, sp, 8 * e as i32),
                (Place::Stack(e), _) => b.ins().load(cl_type(t), flags(), sp, Offset32::new(8 * e as i32)),
                (Place::Gp(r), _) => b.ins().load(cl_type(t), flags(), blk, Offset32::new(B_GP + 8 * i32::from(r))),
                (Place::Xmm(r), _) => b.ins().load(cl_type(t), flags(), blk, Offset32::new(B_XMM + 16 * i32::from(r))),
            };
            let x = if t == Type::I1 { b.ins().band_imm_u(x, 1) } else { x };
            self.values.insert(p, x);
        }
        Ok(())
    }

    /// `ret` of a function defined with an `f80` signature: the results to
    /// the argument block, where the entry adapter reads them.
    pub(crate) fn x87_ret(&mut self, b: &mut FunctionBuilder<'_>, vals: &[Value]) -> Result<(), LowerError> {
        let f = self.f;
        let (blk, _) = self.x87.def.ok_or("not an x87 definition")?;
        let (o1, o2) = result_offsets(f.sig.ret, f.sig.ret2);
        for (k, &v) in vals.iter().enumerate() {
            let (t, off) = if k == 0 { (f.sig.ret, o1) } else { (f.sig.ret2, o2) };
            let t = t.ok_or("return value without a result type")?;
            let x = self.v(v)?;
            if t == Type::F80 {
                Self::store80(b, x, blk, off);
            } else if t.is_float() {
                b.ins().store(flags(), x, blk, Offset32::new(off));
            } else {
                let ext = if k == 0 { f.sig.ret_ext } else { ArgExt::None };
                let w = Self::widen64(b, x, t, ext);
                b.ins().store(flags(), w, blk, Offset32::new(off));
            }
        }
        b.ins().return_(&[]);
        Ok(())
    }

    /// `va_start` in a function defined with an `f80` signature: the
    /// block's first 176 bytes are the register save area.
    pub(crate) fn x87_va_start(&mut self, b: &mut FunctionBuilder<'_>, ap: ir::Value) -> Result<(), LowerError> {
        let f = self.f;
        let (blk, sp) = self.x87.def.ok_or("not an x87 definition")?;
        let (_, stack, gp, sse) = classify(&f.sig, &f.sig.params);
        let g = b.ins().iconst(types::I32, i64::from(8 * gp));
        b.ins().store(flags(), g, ap, Offset32::new(0));
        let x = b.ins().iconst(types::I32, i64::from(48 + 16 * sse));
        b.ins().store(flags(), x, ap, Offset32::new(4));
        let overflow = b.ins().iadd_imm_s(sp, 8 * i64::from(stack));
        b.ins().store(flags(), overflow, ap, Offset32::new(8));
        b.ins().store(flags(), blk, ap, Offset32::new(16));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The helpers assemble (every label bound) and the classification of
    /// arguments follows gcc: holes before `long double`s, registers kept
    /// for later arguments.
    #[test]
    fn helpers_assemble_and_arguments_are_placed_like_gcc() {
        for h in Helper::ALL {
            let code = h.code();
            assert!(!code.is_empty() && code.ends_with(&[0xC3]), "{h:?}");
        }
        for n in 0..=2 {
            let (code, at) = entry_adapter(n);
            assert_eq!(code[at as usize - 1], 0xE8);
        }
        let sig = Signature::new(vec![Type::I64; 7].into_iter().chain([Type::F80, Type::I64, Type::F64, Type::F80]).collect(), None, false);
        let (places, words, gp, sse) = classify(&sig, &sig.params);
        assert_eq!(&places[5..], &[Place::Gp(5), Place::Stack(0), Place::Stack(2), Place::Stack(4), Place::Xmm(0), Place::Stack(6)]);
        assert_eq!((words, gp, sse), (8, 6, 1));
        assert_eq!(result_offsets(Some(Type::F80), None).0, B_ST0);
        assert_eq!(result_offsets(Some(Type::F80), Some(Type::F80)), (B_ST0, B_ST1));
        assert_eq!(x87_results(&Signature::new(vec![], Some(Type::F80), false)), 1);
        let mut pair = Signature::new(vec![], Some(Type::F80), false);
        pair.ret2 = Some(Type::F80);
        assert_eq!(x87_results(&pair), 2);
        assert_eq!(result_offsets(Some(Type::I64), Some(Type::F64)), (B_RAX, B_XMM));
        assert_eq!(result_offsets(Some(Type::F64), Some(Type::I64)), (B_XMM, B_RAX));
        assert_eq!(result_offsets(Some(Type::F32), Some(Type::F64)), (B_XMM, B_XMM + 16));
        assert_eq!(result_offsets(Some(Type::I32), Some(Type::I64)), (B_RAX, B_RDX));
    }
}

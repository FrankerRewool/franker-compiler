//! FIR → Cranelift IR → native object file.
//!
//! The lowering is one-to-one: FIR values map to Cranelift values, FIR
//! blocks (with parameters) to Cranelift blocks, stack slots to explicit
//! stack slots. Cranelift's `i1` does not exist as a value type, so FIR `i1`
//! becomes `i8` holding 0 or 1. Pointers are `i64` on all supported targets.
//!
//! Code generation is split in two so that functions can be compiled on
//! several threads: lowering a function to Cranelift IR and compiling it
//! (`compile_function`) reads only the FIR module, the ISA and the
//! module's declarations and owns its `Context`; the `ObjectModule`
//! (sections, symbols, relocations) is written by one thread only, which
//! defines the compiled functions in function order.

use cranelift_codegen::ir::{self, condcodes, types, AbiParam, InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, TrapCode};
use cranelift_codegen::ir::immediates::Offset32;
use cranelift_codegen::isa::{self, CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::Configurable;
use cranelift_codegen::{settings, Context};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch};
use cranelift_codegen::control::ControlPlane;
use cranelift_module::{DataDescription, DataId, FuncId, Linkage as ClLinkage, Module as _, ModuleDeclarations, ModuleError, ModuleReloc};
use cranelift_object::{ObjectBuilder, ObjectModule};
use frc_codegen::{Backend, CodegenError, CodegenOptLevel, CodegenOptions, CodegenStats, ObjectFile, Target};
use frc_ir::{
    ArgExt, CastOp, FloatBinOp, FloatCC, FuncRef, GlobalInit, GlobalRef, InstKind, IntBinOp, IntCC, Linkage, Module, RelocTarget,
    Signature, Terminator, Type, Value,
};
use std::collections::{BTreeMap, HashMap};
use std::time::Instant;
use x87::Helper;

mod alloca;
mod asm;
mod symbols;
mod x87;

/// The Cranelift backend.
#[derive(Debug)]
pub struct CraneliftBackend {
    target: Target,
}

impl CraneliftBackend {
    /// Create a backend for `target`; fails if Cranelift has no ISA for it.
    pub fn new(target: Target) -> Result<Self, CodegenError> {
        // Validate ISA availability eagerly.
        let _ = make_isa(&target, &CodegenOptions::default())?;
        Ok(Self { target })
    }

    pub fn host() -> Result<Self, CodegenError> {
        Self::new(Target::host())
    }
}

fn err(message: impl Into<String>) -> CodegenError {
    CodegenError::new(message)
}

fn make_isa(target: &Target, opts: &CodegenOptions) -> Result<OwnedTargetIsa, CodegenError> {
    let mut flags = settings::builder();
    let set = |b: &mut settings::Builder, k: &str, v: &str| b.set(k, v).map_err(|e| err(format!("cranelift setting {k}={v}: {e}")));
    set(&mut flags, "use_colocated_libcalls", "false")?;
    set(&mut flags, "is_pic", if opts.pic { "true" } else { "false" })?;
    set(&mut flags, "enable_verifier", if opts.verify { "true" } else { "false" })?;
    // x86-64 Cranelift always keeps a frame pointer; the flag only allows
    // `get_frame_pointer`, which `va_start` uses to find the caller's
    // stack arguments.
    if target.triple.architecture == target_lexicon::Architecture::X86_64 {
        set(&mut flags, "preserve_frame_pointers", "true")?;
    }
    // G10: thread-local globals are accessed with the ELF general-dynamic
    // model (`__tls_get_addr`), valid in executables and shared objects
    // alike; the linker relaxes it in an executable. Other targets refuse
    // thread-local storage before this (`symbols::check_thread_local`).
    if target.object_format() == frc_codegen::ObjectFormat::Elf && target.triple.architecture == target_lexicon::Architecture::X86_64 {
        set(&mut flags, "tls_model", "elf_gd")?;
    }
    set(
        &mut flags,
        "opt_level",
        match opts.opt_level {
            CodegenOptLevel::None => "none",
            CodegenOptLevel::Speed => "speed",
            CodegenOptLevel::SpeedAndSize => "speed_and_size",
        },
    )?;
    let flags = settings::Flags::new(flags);
    let mut builder = if target.is_host() {
        cranelift_native::builder().map_err(|e| err(format!("host ISA not supported by cranelift: {e}")))?
    } else {
        isa::lookup(target.triple.clone()).map_err(|e| err(format!("target '{}' not supported by cranelift: {e}", target.name())))?
    };
    // The host's own CPU features are detected above. For another x86-64
    // target `isa::lookup` knows no CPU: the bare baseline, where a
    // general byte shuffle (the vectorizer's narrowing and demotion) has
    // no `pshufb` and becomes a call of `__cranelift_x86_pshufb`, a function
    // that only Wasmtime's runtime defines: the object does not link. The
    // x86-64-v2 level is assumed instead (every CPU since 2009 has it).
    if !target.is_host() && target.triple.architecture == target_lexicon::Architecture::X86_64 {
        for feature in X86_64_V2 {
            builder.enable(feature).map_err(|e| err(format!("cranelift ISA feature {feature}: {e}")))?;
        }
    }
    builder.finish(flags).map_err(|e| err(format!("cannot create cranelift ISA: {e}")))
}

/// Cranelift's names for the x86-64-v2 features (the level of
/// SSE3, SSSE3, SSE4.1, SSE4.2 and POPCNT).
const X86_64_V2: [&str; 5] = ["has_sse3", "has_ssse3", "has_sse41", "has_sse42", "has_popcnt"];

/// A text that identifies the instruction set Cranelift generates code for
/// when compiling for `target` on this machine: the triple and the
/// ISA-specific settings. For the host target those are detected from the
/// CPU, so the same compiler emits different machine code on different
/// machines; whoever keeps objects (the object cache) has to key them by
/// this.
pub fn isa_fingerprint(target: &Target) -> Result<String, CodegenError> {
    let isa = make_isa(target, &CodegenOptions::default())?;
    let mut text = isa.triple().to_string();
    for v in isa.isa_flags() {
        text.push_str(&format!(" {}={}", v.name, v.value_string()));
    }
    Ok(text)
}

/// A lane mask with the type of `like` (Cranelift's `bitselect` wants the
/// mask to have the type of the values: an integer mask selecting floats
/// is reinterpreted).
fn mask_as(b: &mut FunctionBuilder<'_>, mask: ir::Value, like: ir::Value) -> ir::Value {
    let ty = b.func.dfg.value_type(like);
    if b.func.dfg.value_type(mask) == ty {
        mask
    } else {
        b.ins().bitcast(ty, MemFlagsData::new().with_endianness(ir::Endianness::Little), mask)
    }
}

/// Is `t` a 256-bit vector (lowered as two halves)?
fn wide(t: Type) -> bool {
    t.is_vector() && t.bits() == 256
}

fn int_bin(b: &mut FunctionBuilder<'_>, op: IntBinOp, x: ir::Value, y: ir::Value) -> ir::Value {
    match op {
        IntBinOp::Add => b.ins().iadd(x, y),
        IntBinOp::Sub => b.ins().isub(x, y),
        IntBinOp::Mul => b.ins().imul(x, y),
        IntBinOp::Sdiv => b.ins().sdiv(x, y),
        IntBinOp::Udiv => b.ins().udiv(x, y),
        IntBinOp::Srem => b.ins().srem(x, y),
        IntBinOp::Urem => b.ins().urem(x, y),
        IntBinOp::And => b.ins().band(x, y),
        IntBinOp::Or => b.ins().bor(x, y),
        IntBinOp::Xor => b.ins().bxor(x, y),
        IntBinOp::Shl => b.ins().ishl(x, y),
        IntBinOp::Sshr => b.ins().sshr(x, y),
        IntBinOp::Ushr => b.ins().ushr(x, y),
        // The count modulo the width, as in FIR.
        IntBinOp::Rotl => b.ins().rotl(x, y),
        IntBinOp::Rotr => b.ins().rotr(x, y),
        IntBinOp::Umulhi => b.ins().umulhi(x, y),
        IntBinOp::UsubSat => b.ins().usub_sat(x, y),
    }
}

fn float_bin(b: &mut FunctionBuilder<'_>, op: FloatBinOp, x: ir::Value, y: ir::Value) -> ir::Value {
    match op {
        FloatBinOp::Fadd => b.ins().fadd(x, y),
        FloatBinOp::Fsub => b.ins().fsub(x, y),
        FloatBinOp::Fmul => b.ins().fmul(x, y),
        FloatBinOp::Fdiv => b.ins().fdiv(x, y),
    }
}

/// `op` over the lanes of a 128-bit integer vector, lane by lane (runs
/// once per vector loop, after it).
fn reduce128(b: &mut FunctionBuilder<'_>, op: IntBinOp, x: ir::Value, lanes: u8) -> Result<ir::Value, LowerError> {
    let mut acc = b.ins().extractlane(x, 0);
    for k in 1..lanes {
        let lane = b.ins().extractlane(x, k);
        acc = match op {
            IntBinOp::Add => b.ins().iadd(acc, lane),
            IntBinOp::And => b.ins().band(acc, lane),
            IntBinOp::Or => b.ins().bor(acc, lane),
            IntBinOp::Xor => b.ins().bxor(acc, lane),
            _ => return Err(format!("reduce {}", op.name()).into()),
        };
    }
    Ok(acc)
}

/// FIR `widen` of a 128-bit vector into a 128-bit vector of type `to`.
fn widen128(b: &mut FunctionBuilder<'_>, op: CastOp, x: ir::Value, high: bool, to: types::Type) -> Result<ir::Value, LowerError> {
    Ok(match (op, high) {
        (CastOp::Sext, false) => b.ins().swiden_low(x),
        (CastOp::Sext, true) => b.ins().swiden_high(x),
        (CastOp::Zext, false) => b.ins().uwiden_low(x),
        (CastOp::Zext, true) => b.ins().uwiden_high(x),
        (CastOp::Sitofp, _) => {
            // Two lanes, converted one by one (Cranelift 0.135 has no
            // vector i32 -> f64 conversion).
            let base = if high { 2 } else { 0 };
            let l0 = b.ins().extractlane(x, base);
            let f0 = b.ins().fcvt_from_sint(types::F64, l0);
            let l1 = b.ins().extractlane(x, base + 1);
            let f1 = b.ins().fcvt_from_sint(types::F64, l1);
            let v = b.ins().splat(to, f0);
            b.ins().insertlane(v, f1, 1)
        }
        (CastOp::Fpromote, _) => {
            let x = if high {
                let ty = b.func.dfg.value_type(x);
                let mask: [u8; 16] = std::array::from_fn(|k| 8 + (k as u8 % 8));
                shuffle_bytes(b, x, x, mask, ty)
            } else {
                x
            };
            b.ins().fvpromote_low(x)
        }
        _ => return Err(format!("widen {}", op.name()).into()),
    })
}

/// FIR `narrow` of two 128-bit vectors with lanes of `bits` bits.
fn narrow128(b: &mut FunctionBuilder<'_>, op: CastOp, x: ir::Value, y: ir::Value, bits: u32, to: types::Type) -> Result<ir::Value, LowerError> {
    Ok(match op {
        CastOp::Trunc => {
            // The low bytes of every lane of `x`, then of `y`.
            let w = (bits / 8) as u8;
            let mask: [u8; 16] = std::array::from_fn(|k| {
                let (lane, byte) = (k as u8 / (w / 2), k as u8 % (w / 2));
                lane * w + byte
            });
            shuffle_bytes(b, x, y, mask, to)
        }
        CastOp::Fdemote => {
            let (a, c) = (b.ins().fvdemote(x), b.ins().fvdemote(y));
            let mask: [u8; 16] = std::array::from_fn(|k| if k < 8 { k as u8 } else { 8 + k as u8 });
            shuffle_bytes(b, a, c, mask, to)
        }
        _ => return Err(format!("narrow {}", op.name()).into()),
    })
}

/// `shuffle` of the bytes of two 128-bit vectors (`mask[k]` < 16: byte of
/// `x`, else byte `mask[k] - 16` of `y`), as a vector of type `to`.
fn shuffle_bytes(b: &mut FunctionBuilder<'_>, x: ir::Value, y: ir::Value, mask: [u8; 16], to: types::Type) -> ir::Value {
    let le = MemFlagsData::new().with_endianness(ir::Endianness::Little);
    let bx = b.ins().bitcast(types::I8X16, le, x);
    let by = b.ins().bitcast(types::I8X16, le, y);
    let imm = b.func.dfg.immediates.push(ir::ConstantData::from(&mask[..]));
    let r = b.ins().shuffle(bx, by, imm);
    b.ins().bitcast(to, le, r)
}

fn cl_type(t: Type) -> types::Type {
    match t {
        Type::I1 | Type::I8 => types::I8,
        Type::I16 => types::I16,
        Type::I32 => types::I32,
        Type::I64 | Type::Ptr => types::I64,
        Type::F32 => types::F32,
        Type::F64 => types::F64,
        // Cranelift has no 80-bit float: an `f80` value is its bit pattern
        // in the low 80 bits of an `i128` (`x87.rs`).
        Type::F80 => types::I128,
        // A 256-bit vector is lowered as two 128-bit halves (Cranelift
        // 0.135 has no 256-bit vectors on x86-64): this is a half's type.
        Type::Vector(l, n) => cl_type(l.scalar()).by(if t.bits() == 256 { u32::from(n) / 2 } else { u32::from(n) }).expect("vector type"),
    }
}

fn abi_param(t: Type, ext: ArgExt) -> AbiParam {
    let p = AbiParam::new(cl_type(t));
    match ext {
        ArgExt::None => p,
        ArgExt::Sext => p.sext(),
        ArgExt::Zext => p.uext(),
        // The value is a pointer; Cranelift copies `n` bytes into the
        // outgoing argument area and hands the callee the copy's address.
        // (8-byte aligned; a 16-byte aligned one goes through the x87
        // trampoline or entry adapter: `x87::needs_adapter`.)
        ArgExt::ByVal { size, .. } => AbiParam::special(types::I64, ir::ArgumentPurpose::StructArgument(size)),
    }
}

/// Does this signature use the aggregate conventions (by-value stack
/// arguments, two return registers) whose meaning FIR defines only for
/// x86-64 SysV?
fn uses_sysv_aggregates(sig: &Signature) -> bool {
    sig.ret2.is_some() || sig.param_ext.iter().any(|e| matches!(e, ArgExt::ByVal { .. }))
}

/// Cranelift signature of one call site: `args` are the FIR types of all
/// arguments (for variadic callees: fixed and extra ones).
fn cl_call_sig(sig: &Signature, args: &[Type], call_conv: CallConv) -> ir::Signature {
    let mut s = ir::Signature::new(call_conv);
    for (i, t) in args.iter().enumerate() {
        s.params.push(abi_param(*t, sig.ext_of(i)));
    }
    push_returns(&mut s, sig);
    s
}

fn push_returns(s: &mut ir::Signature, sig: &Signature) {
    if let Some(r) = sig.ret {
        s.returns.push(abi_param(r, sig.ret_ext));
    }
    if let Some(r2) = sig.ret2 {
        s.returns.push(AbiParam::new(cl_type(r2)));
    }
}

fn cl_sig(sig: &Signature, call_conv: CallConv) -> ir::Signature {
    let mut s = ir::Signature::new(call_conv);
    for (i, p) in sig.params.iter().enumerate() {
        s.params.push(abi_param(*p, sig.ext_of(i)));
    }
    push_returns(&mut s, sig);
    s
}

/// Integer registers, SSE registers and stack eightbytes the fixed
/// parameters of `sig` take (x86-64 SysV, `frc_codegen::sysv::layout`).
fn va_used(sig: &Signature) -> (u32, u32, u32) {
    let l = frc_codegen::sysv::layout(sig.params.iter().enumerate().map(|(i, t)| (*t, sig.ext_of(i))));
    (l.gp, l.sse, l.stack_words)
}

/// Signature of a function defined here. Cranelift has no variadic
/// functions: a variadic definition also receives the argument registers
/// its fixed parameters leave free (as extra `i64` and `f64` parameters,
/// which SysV assigns to exactly those registers), for `va_start`.
fn cl_def_sig(f: &frc_ir::Function, call_conv: CallConv) -> ir::Signature {
    // A function whose signature Cranelift cannot express (an `f80`
    // parameter or result, or a 16-byte aligned `byval`:
    // `x87::needs_adapter`) is never called directly: calls go through the
    // x87 trampoline with its address, and a definition's symbol is its
    // entry adapter (`x87.rs`). Cranelift lays out the ABI of every
    // signature a function imports, and an `i128` parameter has no SysV
    // layout there, so such a function is declared without parameters: the
    // symbol is all that an address needs.
    if x87::needs_adapter(&f.sig) {
        return ir::Signature::new(call_conv);
    }
    let mut s = cl_sig(&f.sig, call_conv);
    if f.uses_va_start() {
        let (gp, sse, _) = va_used(&f.sig);
        for _ in gp..6 {
            s.params.push(AbiParam::new(types::I64));
        }
        for _ in sse..8 {
            s.params.push(AbiParam::new(types::F64));
        }
    }
    s
}

/// Signature of the body of a definition with an `f80` signature: the
/// argument block its entry adapter passes (`x87.rs`).
fn x87_body_sig(call_conv: CallConv) -> ir::Signature {
    let mut s = ir::Signature::new(call_conv);
    s.params.push(AbiParam::new(types::I64));
    s
}

/// Does this call pass floating-point variadic arguments to a function
/// that may read %al (one not defined in this module, or an unknown one)?
/// SysV wants %al to bound the number of vector registers used, and
/// Cranelift cannot set it: such calls go through a thunk.
fn needs_al(m: &Module, f: &frc_ir::Function, kind: &InstKind) -> bool {
    let (sig, args) = match kind {
        InstKind::Call { callee, args } if m.func(*callee).is_declaration() => (&m.func(*callee).sig, args),
        InstKind::CallIndirect { sig, args, .. } => (&f.signatures[sig.index()], args),
        _ => return false,
    };
    // A call with `f80`s goes through the x87 trampoline, which sets %al.
    sig.variadic && !x87::is_x87_call(f, sig, args) && args.iter().skip(sig.params.len()).any(|a| f.value_type(*a).is_float())
}

/// Where a call that needs %al passes the callee's address to the thunk
/// that sets %al (x86-64): in the first integer argument register the call
/// leaves free (index into rdi, rsi, rdx, rcx, r8, r9), or in the stack
/// argument slot after the call's own `n` eightbytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum AlThunk {
    Reg(u8),
    Stack(u32),
}

impl AlThunk {
    /// The call with arguments of types `tys`; `None` for by-value struct
    /// arguments (their stack placement is not tracked here).
    fn of(sig: &Signature, tys: &[Type]) -> Option<AlThunk> {
        if (0..tys.len()).any(|i| matches!(sig.ext_of(i), ArgExt::ByVal { .. })) {
            return None;
        }
        let l = frc_codegen::sysv::layout(tys.iter().enumerate().map(|(i, t)| (*t, sig.ext_of(i))));
        Some(if l.gp < 6 { AlThunk::Reg(l.gp as u8) } else { AlThunk::Stack(l.stack_words) })
    }

    fn name(self) -> String {
        match self {
            AlThunk::Reg(r) => format!("__frc_va_thunk_{}", ["rdi", "rsi", "rdx", "rcx", "r8", "r9"][r as usize]),
            AlThunk::Stack(n) => format!("__frc_va_thunk_stack{n}"),
        }
    }

    /// `mov eax, 8` (a valid upper bound of the vector registers used),
    /// then a jump to the callee. The extra argument lies beyond the
    /// callee's own arguments.
    fn code(self) -> Vec<u8> {
        let mut c = vec![0xb8, 8, 0, 0, 0];
        match self {
            AlThunk::Reg(r) => {
                // jmp rdi / rsi / rdx / rcx / r8 / r9
                let enc: [&[u8]; 6] = [&[0xff, 0xe7], &[0xff, 0xe6], &[0xff, 0xe2], &[0xff, 0xe1], &[0x41, 0xff, 0xe0], &[0x41, 0xff, 0xe1]];
                c.extend_from_slice(enc[r as usize]);
            }
            AlThunk::Stack(n) => {
                // jmp qword [rsp + 8 + 8n] (past the return address)
                let disp = 8 + 8 * n;
                c.extend_from_slice(&[0xff, 0xa4, 0x24]);
                c.extend_from_slice(&disp.to_le_bytes());
            }
        }
        c
    }
}

/// The %al thunk a call needs, if it needs one.
fn al_thunk_of(m: &Module, f: &frc_ir::Function, kind: &InstKind) -> Option<Option<AlThunk>> {
    if !needs_al(m, f, kind) {
        return None;
    }
    let (sig, args) = match kind {
        InstKind::Call { callee, args } => (&m.func(*callee).sig, args),
        InstKind::CallIndirect { sig, args, .. } => (&f.signatures[sig.index()], args),
        _ => return None,
    };
    let tys: Vec<Type> = args.iter().map(|a| f.value_type(*a)).collect();
    Some(AlThunk::of(sig, &tys))
}

fn cl_linkage(l: Linkage) -> ClLinkage {
    match l {
        Linkage::Export => ClLinkage::Export,
        Linkage::Local => ClLinkage::Local,
        Linkage::Import => ClLinkage::Import,
    }
}

fn int_cc(cc: IntCC) -> condcodes::IntCC {
    use condcodes::IntCC as C;
    match cc {
        IntCC::Eq => C::Equal,
        IntCC::Ne => C::NotEqual,
        IntCC::Slt => C::SignedLessThan,
        IntCC::Sle => C::SignedLessThanOrEqual,
        IntCC::Sgt => C::SignedGreaterThan,
        IntCC::Sge => C::SignedGreaterThanOrEqual,
        IntCC::Ult => C::UnsignedLessThan,
        IntCC::Ule => C::UnsignedLessThanOrEqual,
        IntCC::Ugt => C::UnsignedGreaterThan,
        IntCC::Uge => C::UnsignedGreaterThanOrEqual,
    }
}

fn float_cc(cc: FloatCC) -> condcodes::FloatCC {
    use condcodes::FloatCC as C;
    match cc {
        FloatCC::Eq => C::Equal,
        FloatCC::Ne => C::NotEqual,
        FloatCC::Lt => C::LessThan,
        FloatCC::Le => C::LessThanOrEqual,
        FloatCC::Gt => C::GreaterThan,
        FloatCC::Ge => C::GreaterThanOrEqual,
    }
}

/// Immediate for `iconst` of a narrow type: Cranelift requires the unused
/// high bits to be zero.
fn imm_for(ty: types::Type, v: i64) -> i64 {
    let bits = ty.bits();
    if bits >= 64 {
        v
    } else {
        (v as u64 & ((1u64 << bits) - 1)) as i64
    }
}

impl Backend for CraneliftBackend {
    fn name(&self) -> &'static str {
        "cranelift"
    }

    fn target(&self) -> &Target {
        &self.target
    }

    fn compile_module(&mut self, m: &Module, opts: &CodegenOptions) -> Result<(ObjectFile, CodegenStats), CodegenError> {
        let start = Instant::now();
        // `long double` is the x87 80-bit format: x86-64 only.
        if self.target.triple.architecture != target_lexicon::Architecture::X86_64 {
            frc_codegen::refuse_f80(m, &format!("cranelift backend for target '{}' (x87 code is x86-64 only)", self.target.name()))?;
        }
        if self.target.triple.architecture != target_lexicon::Architecture::X86_64 {
            let sigs = m.functions.iter().flat_map(|f| std::iter::once((&f.name, &f.sig)).chain(f.signatures.iter().map(move |s| (&f.name, s))));
            for (name, sig) in sigs {
                if uses_sysv_aggregates(sig) {
                    return Err(CodegenError::unsupported(format!(
                        "structs/unions passed or returned by value are only implemented for the x86-64 SysV ABI, not for target '{}'",
                        self.target.name()
                    ))
                    .in_function(name.clone()));
                }
            }
        }
        symbols::check_target(m, &self.target)?;
        symbols::check_thread_local(m, &self.target)?;
        // `alloca` (§35): every function that uses it is split at its
        // `alloca`s (`alloca.rs`), on x86-64 System V; elsewhere it is a
        // precise refusal.
        let sysv_x64 = self.target.triple.architecture == target_lexicon::Architecture::X86_64 && self.target.object_format() == frc_codegen::ObjectFormat::Elf;
        let lowered = if sysv_x64 {
            alloca::lower(m)?
        } else {
            frc_codegen::refuse_alloca(m, "Cranelift backend")?;
            None
        };
        let m = lowered.as_ref().map_or(m, |l| &l.module);
        let isa = make_isa(&self.target, opts)?;
        let call_conv = isa.default_call_conv();
        let builder = ObjectBuilder::new(isa, m.name.clone(), cranelift_module::default_libcall_names()).map_err(|e| err(e.to_string()))?;
        let mut module = ObjectModule::new(builder);

        // Declare functions. A definition with an `f80` signature also has
        // a body, called by its entry adapter (`x87.rs`).
        let mut func_ids: Vec<FuncId> = Vec::with_capacity(m.functions.len());
        let mut x87_bodies: HashMap<usize, FuncId> = HashMap::new();
        for (i, f) in m.functions.iter().enumerate() {
            let sig = cl_def_sig(f, call_conv);
            let id = module
                .declare_function(&f.name, cl_linkage(f.linkage), &sig)
                .map_err(|e| CodegenError::new(e.to_string()).in_function(f.name.clone()))?;
            func_ids.push(id);
            if !f.is_declaration() && x87::needs_adapter(&f.sig) {
                let body = module.declare_function(&format!("{}.x87body", f.name), ClLinkage::Local, &x87_body_sig(call_conv)).map_err(|e| err(e.to_string()))?;
                x87_bodies.insert(i, body);
            }
        }
        // The x87 helpers and the trampoline, when some function computes
        // with `f80` or makes a call Cranelift cannot express.
        let mut x87_helpers: BTreeMap<Helper, FuncId> = BTreeMap::new();
        if m.functions.iter().any(|f| !f.is_declaration() && (f.uses_f80() || x87::max_call_words(m, f).is_some())) {
            for h in Helper::ALL {
                x87_helpers.insert(h, module.declare_function(h.name(), ClLinkage::Local, &h.signature(call_conv)).map_err(|e| err(e.to_string()))?);
            }
        }
        // Declare data.
        let mut data_ids: Vec<DataId> = Vec::with_capacity(m.globals.len());
        for g in &m.globals {
            let id = module
                .declare_data(&g.name, cl_linkage(g.linkage), !g.is_const, g.thread_local)
                .map_err(|e| err(format!("global '{}': {e}", g.name)))?;
            data_ids.push(id);
        }
        // Define data.
        for (i, g) in m.globals.iter().enumerate() {
            let Some(init) = &g.init else { continue };
            let mut desc = DataDescription::new();
            desc.set_align(g.align.max(1));
            if let Some(sec) = &g.sym.section {
                // GNU `section("s")`; zero-initialized data there is
                // `PROGBITS`, as with gcc.
                desc.set_custom_section(sec);
            }
            match init {
                GlobalInit::Zero if g.sym.section.is_some() => desc.define(vec![0u8; g.size as usize].into_boxed_slice()),
                GlobalInit::Zero => desc.define_zeroinit(g.size as usize),
                GlobalInit::Bytes { bytes, relocs } => {
                    desc.define(bytes.clone().into_boxed_slice());
                    for r in relocs {
                        match r.target {
                            RelocTarget::Global(gr) => {
                                let gv = desc.import_global_value(data_ids[gr.index()].into());
                                desc.write_data_addr(r.offset as u32, gv, r.addend);
                            }
                            RelocTarget::Func(fr) => {
                                let fref = desc.import_function(func_ids[fr.index()].into());
                                desc.write_function_addr(r.offset as u32, fref);
                                if r.addend != 0 {
                                    return Err(err(format!("global '{}': function address with non-zero addend is not supported", g.name)));
                                }
                            }
                        }
                    }
                }
            }
            module.define_data(data_ids[i], &desc).map_err(|e| err(format!("global '{}': {e}", g.name)))?;
        }
        // Thunks for variadic calls that need %al (x86-64 only), one per
        // way of passing the callee's address.
        let mut va_thunks: BTreeMap<AlThunk, FuncId> = BTreeMap::new();
        if self.target.triple.architecture == target_lexicon::Architecture::X86_64 {
            for f in &m.functions {
                for &b in &f.layout {
                    for &i in &f.block(b).insts {
                        if let Some(Some(t)) = al_thunk_of(m, f, &f.inst(i).kind) {
                            if let std::collections::btree_map::Entry::Vacant(e) = va_thunks.entry(t) {
                                e.insert(module.declare_function(&t.name(), ClLinkage::Local, &ir::Signature::new(call_conv)).map_err(|e| err(e.to_string()))?);
                            }
                        }
                    }
                }
            }
        }
        // Compile the functions: independent of each other, on as many
        // threads as `opts.threads` allows. Nothing here writes to the
        // module.
        // Inline `asm` (G11): the machine code of every template (the same
        // as franker-native's), and a local trampoline function for each
        // (`asm.rs`).
        let mut asm_ids: HashMap<(usize, frc_ir::Inst), FuncId> = HashMap::new();
        let mut asm_defs: Vec<(FuncId, Vec<u8>, Vec<asm::RawReloc>, u64)> = Vec::new();
        if frc_codegen::asm::has_asm(m) {
            if !(self.target.triple.architecture == target_lexicon::Architecture::X86_64 && self.target.object_format() == frc_codegen::ObjectFormat::Elf) {
                return Err(CodegenError::unsupported(format!("inline 'asm' is only implemented for x86-64 ELF targets (target '{}')", self.target.name())));
            }
            let snippets = frc_codegen::asm::assemble(m).map_err(|e| frc_codegen::asm::codegen_error(m, &e))?;
            let mut tsig = ir::Signature::new(call_conv);
            tsig.params.push(AbiParam::new(types::I64));
            tsig.returns.push(AbiParam::new(types::I32));
            for (n, (fi, inst, s)) in snippets.entries().into_iter().enumerate() {
                let fname = &m.functions[fi].name;
                if s.uses_frame_registers {
                    return Err(CodegenError::unsupported(
                        "an 'asm' template that names 'rsp' or 'rbp' itself is not supported by the Cranelift backend (the template runs in a trampoline with a frame of its own); use --backend franker-native (or --backend auto)",
                    )
                    .in_function(fname.clone()));
                }
                let InstKind::Asm(a) = &m.functions[fi].inst(inst).kind else { return Err(err("inline asm snippet of a non-asm instruction")) };
                let (bytes, relocs) = asm::trampoline(a, s).map_err(|e| CodegenError::new(e).in_function(fname.clone()))?;
                let id = module.declare_function(&format!("__frcc_asm.{n}"), ClLinkage::Local, &tsig).map_err(|e| err(e.to_string()))?;
                asm_ids.insert((fi, inst), id);
                // (A template that aligns its code is placed at a
                // multiple of its alignment in the trampoline: `x64::Code`.)
                asm_defs.push((id, bytes, relocs, s.align.max(16)));
            }
        }
        let shared = Shared { m, isa: module.isa(), decls: module.declarations(), func_ids: &func_ids, data_ids: &data_ids, call_conv, want_asm: opts.want_asm, va_thunks: &va_thunks, x87_helpers: &x87_helpers, x87_bodies: &x87_bodies, asm: &asm_ids };
        let (compiled, how) = frc_codegen::compile_functions(m, opts, Scratch::new, |scratch, i, f| compile_function(&shared, scratch, i, f))?;
        // Define them, in function order: the layout of `.text`, the order
        // of relocation records and of the symbols created for library
        // calls are the same for every number of threads.
        let mut asm = if opts.want_asm { Some(String::new()) } else { None };
        let defined = compiled.len();
        // Functions with GNU `section("s")`: placed after `finish()`.
        let mut in_sections: Vec<symbols::Placed> = Vec::new();
        for (i, c) in compiled {
            let f = &m.functions[i];
            if let Some(sec) = &f.sym.section {
                if x87_bodies.contains_key(&i) {
                    return Err(CodegenError::unsupported(format!("'section' on a function with a 'long double' signature ('{}') is not supported by the Cranelift backend", f.name)));
                }
                if let Some(a) = &mut asm {
                    a.push_str(&format!("{}:\n", f.name));
                    if let Some(v) = &c.vcode {
                        a.push_str(v);
                    }
                    a.push('\n');
                }
                // The bytes go to their own section in `symbols::finish`.
                // `cranelift-object` still wants every exported or local
                // function defined (it asserts so in debug builds, where
                // this was an internal error), and the symbol to exist, so
                // the module gets an empty definition: no bytes, no
                // padding (`symbol_alignment` is 1 on x86-64), and
                // `finish` moves the symbol to the real section.
                module.define_function_bytes(func_ids[i], 1, &[], &[]).map_err(|e| module_error(&e).in_function(f.name.clone()))?;
                in_sections.push(symbols::Placed { func: func_ids[i], section: sec.clone(), align: c.alignment, bytes: c.bytes, relocs: c.relocs });
                continue;
            }
            match x87_bodies.get(&i) {
                Some(&body) => {
                    module.define_function_bytes(body, c.alignment, &c.bytes, &c.relocs).map_err(|e| module_error(&e).in_function(f.name.clone()))?;
                    let (code, at) = x87::entry_adapter(x87::x87_results(&f.sig));
                    let call = ModuleReloc { offset: at, kind: cranelift_codegen::binemit::Reloc::X86CallPLTRel4, name: cranelift_module::ModuleRelocTarget::user(0, body.as_u32()), addend: -4 };
                    module.define_function_bytes(func_ids[i], 16, &code, &[call]).map_err(|e| module_error(&e).in_function(f.name.clone()))?;
                }
                None => module.define_function_bytes(func_ids[i], c.alignment, &c.bytes, &c.relocs).map_err(|e| module_error(&e).in_function(f.name.clone()))?,
            }
            if let Some(a) = &mut asm {
                a.push_str(&format!("{}:\n", f.name));
                if let Some(v) = &c.vcode {
                    a.push_str(v);
                }
                a.push('\n');
            }
        }
        for (t, id) in &va_thunks {
            module.define_function_bytes(*id, 16, &t.code(), &[]).map_err(|e| module_error(&e))?;
        }
        for (h, id) in &x87_helpers {
            module.define_function_bytes(*id, 16, &h.code(), &[]).map_err(|e| module_error(&e))?;
        }
        // The trampolines' relocations are ELF types as the assembler gave
        // them (some have no Cranelift kind): added after `finish()`.
        let mut asm_relocs = Vec::with_capacity(asm_defs.len());
        for (id, bytes, relocs, align) in asm_defs {
            module.define_function_bytes(id, align, &bytes, &[]).map_err(|e| module_error(&e))?;
            asm_relocs.push((id, relocs));
        }
        // The `alloca` trampolines (`alloca.rs`).
        if let Some(l) = &lowered {
            let code = alloca::trampoline_code().map_err(err)?;
            for &t in &l.trampolines {
                module.define_function_bytes(func_ids[t], 16, &code, &[]).map_err(|e| module_error(&e))?;
            }
        }
        let mut product = module.finish();
        symbols::add_asm_relocs(&mut product, &asm_relocs)?;
        symbols::finish(&mut product, m, &func_ids, &data_ids, in_sections, self.target.object_format() == frc_codegen::ObjectFormat::Elf)?;
        let bytes = product.emit().map_err(|e| err(format!("object emission failed: {e}")))?;
        let object_bytes = bytes.len();
        Ok((
            ObjectFile { bytes, format: self.target.object_format() },
            CodegenStats {
                functions: defined,
                object_bytes,
                elapsed: start.elapsed(),
                asm,
                threads: how.threads,
                // (An `alloca` continuation's time is its function's: the
                // caller knows the module it gave.)
                function_times: how.function_times.into_iter().map(|(i, t)| (lowered.as_ref().and_then(|l| l.continues.get(&i).copied()).unwrap_or(i), t)).collect(),
            },
        ))
    }
}

/// What compiling one function needs besides the function: read-only, and
/// shared by all threads.
struct Shared<'a> {
    m: &'a Module,
    isa: &'a dyn isa::TargetIsa,
    decls: &'a ModuleDeclarations,
    func_ids: &'a [FuncId],
    data_ids: &'a [DataId],
    call_conv: CallConv,
    want_asm: bool,
    /// The %al thunks the calls need.
    va_thunks: &'a BTreeMap<AlThunk, FuncId>,
    /// The x87 helpers (`x87.rs`), when the module has `f80` code.
    x87_helpers: &'a BTreeMap<Helper, FuncId>,
    /// Bodies of the definitions with an `f80` signature.
    x87_bodies: &'a HashMap<usize, FuncId>,
    /// The trampoline of every inline `asm` (G11), by (function, inst).
    asm: &'a HashMap<(usize, frc_ir::Inst), FuncId>,
}

/// Reusable Cranelift state of one thread.
struct Scratch {
    ctx: Context,
    fb_ctx: FunctionBuilderContext,
}

impl Scratch {
    fn new() -> Self {
        Self { ctx: Context::new(), fb_ctx: FunctionBuilderContext::new() }
    }
}

/// Machine code of one function, ready for `define_function_bytes`.
struct CompiledFunction {
    bytes: Vec<u8>,
    alignment: u64,
    relocs: Vec<ModuleReloc>,
    /// VCode listing (only with `want_asm`).
    vcode: Option<String>,
}

fn module_error(e: &ModuleError) -> CodegenError {
    // The Display form of a verifier failure omits the findings.
    CodegenError::new(match e {
        ModuleError::Compilation(cranelift_codegen::CodegenError::Verifier(errs)) => format!("{e}: {errs}"),
        _ => e.to_string(),
    })
}

/// Lower function `i` of the module to Cranelift IR and compile it. This
/// is what `ObjectModule::define_function` does before it touches the
/// object (unwind information is not enabled for the module).
fn compile_function(sh: &Shared<'_>, scratch: &mut Scratch, i: usize, f: &frc_ir::Function) -> Result<CompiledFunction, CodegenError> {
    let Scratch { ctx, fb_ctx } = scratch;
    ctx.clear();
    let x87_body = sh.x87_bodies.get(&i).copied();
    ctx.func.signature = if x87_body.is_some() { x87_body_sig(sh.call_conv) } else { cl_def_sig(f, sh.call_conv) };
    ctx.func.name = ir::UserFuncName::user(0, i as u32);
    if sh.want_asm {
        ctx.set_disasm(true);
    }
    let config = sh.isa.frontend_config();
    {
        let mut b = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let mut lw = FnLower {
            m: sh.m,
            f,
            decls: sh.decls,
            config,
            func_ids: sh.func_ids,
            data_ids: sh.data_ids,
            call_conv: sh.call_conv,
            va_thunks: sh.va_thunks,
            x87_helpers: sh.x87_helpers,
            values: HashMap::new(),
            second: HashMap::new(),
            hi: HashMap::new(),
            blocks: Vec::new(),
            slots: Vec::new(),
            va: None,
            x87: x87::X87Fn { def: None, call_block: None, refs: HashMap::new() },
            x87_def: x87_body.is_some(),
            index: i,
            asm: sh.asm,
        };
        lw.lower(&mut b).map_err(|e| e.in_function(f.name.clone()))?;
        b.seal_all_blocks();
        b.finalize(config);
    }
    let alignment = match ctx.compile(sh.isa, &mut ControlPlane::default()) {
        Ok(code) => u64::from(code.buffer.alignment),
        Err(e) => return Err(module_error(&ModuleError::Compilation(e.inner)).in_function(f.name.clone())),
    };
    let code = ctx.compiled_code().expect("compiled above");
    let relocs = code.buffer.relocs().iter().map(|r| ModuleReloc::from_mach_reloc(r, &ctx.func, x87_body.unwrap_or(sh.func_ids[i]))).collect();
    Ok(CompiledFunction { bytes: code.buffer.data().to_vec(), alignment, relocs, vcode: if sh.want_asm { code.vcode.clone() } else { None } })
}

/// Largest total size of the stack slots of one function.
const MAX_FRAME_BYTES: u64 = i32::MAX as u64;

enum LowerError {
    Unsupported(String),
    Internal(String),
}

impl From<String> for LowerError {
    fn from(s: String) -> Self {
        LowerError::Internal(s)
    }
}

impl From<&str> for LowerError {
    fn from(s: &str) -> Self {
        LowerError::Internal(s.to_string())
    }
}

struct FnLower<'a> {
    m: &'a Module,
    f: &'a frc_ir::Function,
    decls: &'a ModuleDeclarations,
    config: isa::TargetFrontendConfig,
    func_ids: &'a [FuncId],
    data_ids: &'a [DataId],
    call_conv: CallConv,
    va_thunks: &'a BTreeMap<AlThunk, FuncId>,
    x87_helpers: &'a BTreeMap<Helper, FuncId>,
    values: HashMap<Value, ir::Value>,
    /// Second result of a call, keyed by the call's first FIR result.
    second: HashMap<Value, ir::Value>,
    /// High halves of 256-bit vector values (`values` holds the low ones).
    hi: HashMap<Value, ir::Value>,
    blocks: Vec<Option<ir::Block>>,
    slots: Vec<ir::StackSlot>,
    /// Variadic function: the register save area, the registers and stack
    /// eightbytes of the fixed parameters, and the extra entry parameters
    /// (the free argument registers) to store in the area.
    va: Option<VaFrame>,
    /// `f80` state: argument blocks, imported helpers.
    x87: x87::X87Fn,
    /// This is the body of a definition with an `f80` signature (its only
    /// parameter is the argument block of its entry adapter).
    x87_def: bool,
    /// The function's index in the module, and the trampoline of every
    /// inline `asm` of the module (G11, `asm.rs`).
    index: usize,
    asm: &'a HashMap<(usize, frc_ir::Inst), FuncId>,
}

struct VaFrame {
    area: ir::StackSlot,
    used: (u32, u32, u32),
    regs: Vec<ir::Value>,
}

impl FnLower<'_> {
    /// `x & m` keeps the low byte, word or half of a scalar `x` wider than
    /// that: the narrow type. Such an `and` is lowered as `uextend(ireduce
    /// x)` (`movzx`, `mov r32`): Cranelift's x64 backend emits `and r, imm`
    /// for it (`and r32, 0xffff` takes 6 bytes, `movzx` 3), and needs the
    /// mask in a register for `0xffffffff` on `i64`. The optimizer makes
    /// `zext(trunc x)` such an `and` (audit R6b).
    fn low_mask(&self, x: Value, m: Value) -> Option<ir::Type> {
        let t = self.f.value_type(x);
        let frc_ir::ValueDef::Inst(i) = self.f.value_def(m) else { return None };
        let InstKind::Iconst(k) = self.f.inst(i).kind else { return None };
        if !t.is_int() {
            return None;
        }
        let u = if t.bits() >= 64 { k as u64 } else { (k as u64) & ((1u64 << t.bits()) - 1) };
        match u {
            0xff if t.bits() > 8 => Some(types::I8),
            0xffff if t.bits() > 16 => Some(types::I16),
            0xffff_ffff if t.bits() > 32 => Some(types::I32),
            _ => None,
        }
    }

    fn v(&self, v: Value) -> Result<ir::Value, String> {
        self.values.get(&v).copied().ok_or_else(|| format!("value {v} used before definition"))
    }

    fn h(&self, v: Value) -> Result<ir::Value, String> {
        self.hi.get(&v).copied().ok_or_else(|| format!("high half of {v} used before definition"))
    }

    /// Both halves of a 256-bit value; a scalar operand is both.
    fn pair(&self, v: Value) -> Result<(ir::Value, ir::Value), String> {
        if wide(self.f.value_type(v)) {
            Ok((self.v(v)?, self.h(v)?))
        } else {
            let x = self.v(v)?;
            Ok((x, x))
        }
    }

    fn block(&self, b: frc_ir::Block) -> ir::Block {
        self.blocks[b.index()].expect("block created")
    }

    fn lower(&mut self, b: &mut FunctionBuilder<'_>) -> Result<(), CodegenError> {
        self.lower_inner(b).map_err(|e| match e {
            LowerError::Unsupported(m) => CodegenError::unsupported(m),
            LowerError::Internal(m) => CodegenError::new(m),
        })
    }

    fn lower_inner(&mut self, b: &mut FunctionBuilder<'_>) -> Result<(), LowerError> {
        let f = self.f;
        // Stack slots. Cranelift addresses them with 32-bit offsets and
        // panics while lowering `stack_addr` when the slots of a function
        // add up to more than 2 GiB, so that is refused here.
        let mut frame: u64 = 0;
        for ss in &f.stack_slots {
            if ss.size > u64::from(u32::MAX) {
                return Err(LowerError::Unsupported(format!("stack object of {} bytes exceeds the backend limit of 4 GiB", ss.size)));
            }
            let align = ss.align.max(1);
            frame = frame.div_ceil(align) * align + ss.size;
            if frame > MAX_FRAME_BYTES {
                return Err(LowerError::Unsupported(format!("stack frame too large: the local objects need more than {MAX_FRAME_BYTES} bytes (the backend limit is 2 GiB)")));
            }
            let align_shift = ss.align.max(1).trailing_zeros() as u8;
            let slot = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, ss.size as u32, align_shift));
            self.slots.push(slot);
        }
        // Blocks and their parameters.
        self.blocks = vec![None; f.blocks.len()];
        for (k, &fb) in f.layout.iter().enumerate() {
            let cb = b.create_block();
            self.blocks[fb.index()] = Some(cb);
            if k == 0 && self.x87_def {
                // The parameters are read from the argument block at the
                // start of the entry block (`x87_params`).
                b.append_block_params_for_function_params(cb);
            } else if k == 0 {
                b.append_block_params_for_function_params(cb);
                let params = b.block_params(cb).to_vec();
                let fixed = f.block(fb).params.len();
                for (p, cv) in f.block(fb).params.iter().zip(&params) {
                    self.values.insert(*p, *cv);
                }
                if f.uses_va_start() {
                    // rdi..r9 (8 bytes each), then xmm0..xmm7 (16 bytes each).
                    let area = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 176, 4));
                    self.va = Some(VaFrame { area, used: va_used(&f.sig), regs: params.get(fixed..).unwrap_or_default().to_vec() });
                }
            } else {
                for &p in &f.block(fb).params {
                    let cv = b.append_block_param(cb, cl_type(f.value_type(p)));
                    self.values.insert(p, cv);
                    if wide(f.value_type(p)) {
                        let ch = b.append_block_param(cb, cl_type(f.value_type(p)));
                        self.hi.insert(p, ch);
                    }
                }
            }
        }
        // Instructions, in reverse post-order: every definition is visited
        // before its uses (dominators come first), which layout order does
        // not guarantee after CFG simplification. Unreachable blocks (none
        // after the optimizer, possible at -O0 from hand-written FIR) are
        // appended in layout order.
        let mut order = frc_ir::cfg::reverse_postorder(f);
        let mut seen = vec![false; f.blocks.len()];
        for b in &order {
            seen[b.index()] = true;
        }
        order.extend(f.layout.iter().copied().filter(|b| !seen[b.index()]));
        // One argument block for all the x87 trampoline calls.
        if let Some(words) = x87::max_call_words(self.m, f) {
            let size = x87::B_STACK as u32 + 8 * words;
            self.x87.call_block = Some(b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, size, 4)));
        }
        for fb in order {
            let cb = self.block(fb);
            b.switch_to_block(cb);
            if Some(fb) == f.entry() && self.x87_def {
                let blk = b.block_params(cb)[0];
                let sp = b.ins().load(types::I64, MemFlagsData::new(), blk, Offset32::new(x87::B_TARGET));
                self.x87.def = Some((blk, sp));
                self.x87_params(b)?;
            }
            if Some(fb) == f.entry() {
                if let Some(va) = &self.va {
                    let (gp, sse, _) = va.used;
                    let (mut ngp, mut nsse) = (gp, sse);
                    for &r in &va.regs {
                        let off = if b.func.dfg.value_type(r) == types::I64 {
                            ngp += 1;
                            8 * (ngp - 1)
                        } else {
                            nsse += 1;
                            48 + 16 * (nsse - 1)
                        };
                        b.ins().stack_store(types::I64, r, va.area, off as i32);
                    }
                }
            }
            for &i in &f.block(fb).insts {
                self.inst(b, i)?;
            }
            let term = f.terminator(fb).ok_or("block without terminator")?;
            self.terminator(b, term)?;
        }
        Ok(())
    }

    /// A variadic call with floating-point arguments to a function that
    /// may read %al: through the thunk that sets it, with the callee's
    /// address `addr` as an extra argument in the first free integer
    /// argument register.
    fn call_with_al(&mut self, b: &mut FunctionBuilder<'_>, sig: &Signature, args: &[Value], mut argv: Vec<ir::Value>, addr: ir::Value, name: &str) -> Result<ir::Inst, LowerError> {
        let tys: Vec<Type> = args.iter().map(|a| self.f.value_type(*a)).collect();
        let Some(&thunk) = AlThunk::of(sig, &tys).and_then(|t| self.va_thunks.get(&t)) else {
            return Err(LowerError::Unsupported(format!(
                "floating-point arguments to the variadic function '{name}' are not supported by the cranelift backend in this call (it sets %al per the SysV ABI through a thunk on x86-64 only, and not with struct arguments passed by value); use --backend franker-native"
            )));
        };
        let mut csig = cl_call_sig(sig, &tys, self.call_conv);
        csig.params.push(AbiParam::new(types::I64));
        argv.push(addr);
        let sref = b.import_signature(csig);
        let name = b.func.declare_imported_user_function(ir::UserExternalName { namespace: 0, index: thunk.as_u32() });
        let fref = b.func.import_function(ir::ExtFuncData { name: ir::ExternalName::user(name), signature: sref, colocated: true, patchable: false });
        Ok(b.ins().call(fref, &argv))
    }

    /// First result of a call; the second (if any) is remembered for the
    /// `result2` instruction that reads it.
    fn call_results(&mut self, b: &FunctionBuilder<'_>, call: ir::Inst, first: Option<Value>) -> Option<ir::Value> {
        let results = b.inst_results(call);
        if let (Some(f), Some(&second)) = (first, results.get(1)) {
            self.second.insert(f, second);
        }
        results.first().copied()
    }

    fn block_args(&self, vs: &[Value]) -> Result<Vec<ir::BlockArg>, String> {
        let mut out = Vec::with_capacity(vs.len());
        for &v in vs {
            out.push(ir::BlockArg::Value(self.v(v)?));
            if wide(self.f.value_type(v)) {
                out.push(ir::BlockArg::Value(self.h(v)?));
            }
        }
        Ok(out)
    }

    /// An instruction on 256-bit vectors, as two 128-bit halves.
    fn wide_inst(&mut self, b: &mut FunctionBuilder<'_>, i: frc_ir::Inst) -> Result<(), LowerError> {
        let d = self.f.inst(i).clone();
        let half = d.result.map(|r| cl_type(self.f.value_type(r)));
        let half_ty = || half.ok_or_else(|| LowerError::from("vector instruction without result"));
        let (lo, hi) = match &d.kind {
            InstKind::Splat(v) => {
                let x = b.ins().splat(half_ty()?, self.v(*v)?);
                (x, x)
            }
            InstKind::Load { ptr, offset, .. } => {
                let p = self.v(*ptr)?;
                let ty = half_ty()?;
                (b.ins().load(ty, MemFlagsData::new(), p, Offset32::new(*offset)), b.ins().load(ty, MemFlagsData::new(), p, Offset32::new(*offset + 16)))
            }
            InstKind::Store { value, ptr, offset, .. } => {
                let (x, y) = self.pair(*value)?;
                let p = self.v(*ptr)?;
                b.ins().store(MemFlagsData::new(), x, p, Offset32::new(*offset));
                b.ins().store(MemFlagsData::new(), y, p, Offset32::new(*offset + 16));
                return Ok(());
            }
            InstKind::IntBinary { op, lhs, rhs } => {
                let (a0, a1) = self.pair(*lhs)?;
                let (c0, c1) = self.pair(*rhs)?;
                (int_bin(b, *op, a0, c0), int_bin(b, *op, a1, c1))
            }
            InstKind::FloatBinary { op, lhs, rhs } => {
                let (a0, a1) = self.pair(*lhs)?;
                let (c0, c1) = self.pair(*rhs)?;
                (float_bin(b, *op, a0, c0), float_bin(b, *op, a1, c1))
            }
            InstKind::Icmp { cc, lhs, rhs } => {
                let (a0, a1) = self.pair(*lhs)?;
                let (c0, c1) = self.pair(*rhs)?;
                (b.ins().icmp(int_cc(*cc), a0, c0), b.ins().icmp(int_cc(*cc), a1, c1))
            }
            InstKind::Fcmp { cc, lhs, rhs } => {
                let (a0, a1) = self.pair(*lhs)?;
                let (c0, c1) = self.pair(*rhs)?;
                (b.ins().fcmp(float_cc(*cc), a0, c0), b.ins().fcmp(float_cc(*cc), a1, c1))
            }
            InstKind::Select { cond, then, els } => {
                let (m0, m1) = self.pair(*cond)?;
                let (t0, t1) = self.pair(*then)?;
                let (e0, e1) = self.pair(*els)?;
                let (m0, m1) = (mask_as(b, m0, t0), mask_as(b, m1, t1));
                (b.ins().bitselect(m0, t0, e0), b.ins().bitselect(m1, t1, e1))
            }
            InstKind::Cast { op: CastOp::Sitofp, arg } => {
                let (a0, a1) = self.pair(*arg)?;
                let ty = half_ty()?;
                (b.ins().fcvt_from_sint(ty, a0), b.ins().fcvt_from_sint(ty, a1))
            }
            // The low (high) half of the lanes is the low (high) 128 bits.
            InstKind::Widen { op, arg, high } => {
                let src = if *high { self.h(*arg)? } else { self.v(*arg)? };
                let ty = half_ty()?;
                (widen128(b, *op, src, false, ty)?, widen128(b, *op, src, true, ty)?)
            }
            InstKind::Narrow { op, lo, hi } => {
                let bits = self.f.value_type(*lo).lane().ok_or("narrow of a scalar")?.bits();
                let ty = half_ty()?;
                let (l0, l1) = self.pair(*lo)?;
                let (h0, h1) = self.pair(*hi)?;
                (narrow128(b, *op, l0, l1, bits, ty)?, narrow128(b, *op, h0, h1, bits, ty)?)
            }
            InstKind::Reduce { op, arg } => {
                let (x, y) = self.pair(*arg)?;
                let both = int_bin(b, *op, x, y);
                let r = reduce128(b, *op, both, (self.f.value_type(*arg).lanes() / 2) as u8)?;
                self.values.insert(d.result.ok_or("reduce without result")?, r);
                return Ok(());
            }
            k => return Err(LowerError::Unsupported(format!("256-bit vector instruction {k:?}"))),
        };
        let r = d.result.ok_or("vector instruction without result")?;
        self.values.insert(r, lo);
        self.hi.insert(r, hi);
        Ok(())
    }

    fn terminator(&mut self, b: &mut FunctionBuilder<'_>, t: &Terminator) -> Result<(), LowerError> {
        if self.x87_def {
            match t {
                Terminator::Ret(v) => return self.x87_ret(b, v.as_slice()),
                Terminator::Ret2(v, w) => return self.x87_ret(b, &[*v, *w]),
                _ => {}
            }
        }
        match t {
            Terminator::Ret(None) => {
                b.ins().return_(&[]);
            }
            Terminator::Ret(Some(v)) => {
                let v = self.v(*v)?;
                b.ins().return_(&[v]);
            }
            Terminator::Ret2(v, w) => {
                let (v, w) = (self.v(*v)?, self.v(*w)?);
                b.ins().return_(&[v, w]);
            }
            Terminator::Br { target, args } => {
                let args = self.block_args(args)?;
                b.ins().jump(self.block(*target), &args);
            }
            Terminator::CondBr { cond, then, then_args, els, els_args } => {
                let c = self.v(*cond)?;
                let ta = self.block_args(then_args)?;
                let ea = self.block_args(els_args)?;
                b.ins().brif(c, self.block(*then), &ta, self.block(*els), &ea);
            }
            Terminator::Switch { value, default, cases } => {
                let v = self.v(*value)?;
                let ty = self.f.value_type(*value);
                let mut sw = Switch::new();
                for (k, blk) in cases {
                    let key = imm_for(cl_type(ty), *k) as u64;
                    sw.set_entry(u128::from(key), self.block(*blk));
                }
                sw.emit(b, v, self.block(*default));
            }
            Terminator::Unreachable => {
                b.ins().trap(TrapCode::user(1).expect("valid user trap code"));
            }
            // GNU `__builtin_trap`: `ud2`, like the other trap (the
            // difference is only in what the optimizer may assume).
            Terminator::Trap => {
                b.ins().trap(TrapCode::user(2).expect("valid user trap code"));
            }
        }
        Ok(())
    }

    fn inst(&mut self, b: &mut FunctionBuilder<'_>, i: frc_ir::Inst) -> Result<(), LowerError> {
        let d = self.f.inst(i);
        if d.result.is_some_and(|r| wide(self.f.value_type(r))) || d.kind.operands().any(|v| wide(self.f.value_type(v))) {
            return self.wide_inst(b, i);
        }
        let f80 = |v: Value| self.f.value_type(v) == Type::F80;
        // Calls handle `f80`s themselves, and so does `result2` (the
        // imaginary part of a `_Complex long double` result, read from the
        // argument block by `x87_call`).
        if !matches!(d.kind, InstKind::Call { .. } | InstKind::CallIndirect { .. } | InstKind::Result2(_)) && (d.result.is_some_and(f80) || d.kind.operands().any(f80)) {
            return self.x87_inst(b, i);
        }
        let rty = d.result.map(|r| cl_type(self.f.value_type(r)));
        let out: Option<ir::Value> = match &d.kind {
            InstKind::Iconst(v) => {
                let ty = rty.ok_or("iconst without result")?;
                Some(b.ins().iconst(ty, imm_for(ty, *v)))
            }
            InstKind::Fconst(v) => Some(if rty == Some(types::F32) { b.ins().f32const(*v as f32) } else { b.ins().f64const(*v) }),
            InstKind::F80const(_) => unreachable!("handled by x87_inst"),
            InstKind::IntBinary { op: IntBinOp::And, lhs, rhs } if self.low_mask(*lhs, *rhs).or(self.low_mask(*rhs, *lhs)).is_some() => {
                let (x, n) = match self.low_mask(*lhs, *rhs) {
                    Some(n) => (*lhs, n),
                    None => (*rhs, self.low_mask(*rhs, *lhs).ok_or("mask")?),
                };
                let x = self.v(x)?;
                let t = b.func.dfg.value_type(x);
                let low = b.ins().ireduce(n, x);
                Some(b.ins().uextend(t, low))
            }
            InstKind::IntBinary { op, lhs, rhs } => Some(int_bin(b, *op, self.v(*lhs)?, self.v(*rhs)?)),
            InstKind::FloatBinary { op, lhs, rhs } => Some(float_bin(b, *op, self.v(*lhs)?, self.v(*rhs)?)),
            InstKind::Ineg(v) => Some(b.ins().ineg(self.v(*v)?)),
            InstKind::Bnot(v) => {
                let x = self.v(*v)?;
                let r = b.ins().bnot(x);
                // Keep i1 values canonical (0/1).
                if self.f.value_type(*v) == Type::I1 {
                    Some(b.ins().band_imm_u(r, 1))
                } else {
                    Some(r)
                }
            }
            InstKind::Fneg(v) => Some(b.ins().fneg(self.v(*v)?)),
            InstKind::Fsqrt(v) => Some(b.ins().sqrt(self.v(*v)?)),
            // Cranelift's own `clz`/`ctz`/`popcnt`/`bswap`: the hardware
            // instruction where the ISA has it, a sequence otherwise; zero
            // gives the width, as in FIR.
            InstKind::IntUnary { op, arg } => {
                let x = self.v(*arg)?;
                Some(match op {
                    frc_ir::IntUnOp::Clz => b.ins().clz(x),
                    frc_ir::IntUnOp::Ctz => b.ins().ctz(x),
                    frc_ir::IntUnOp::Popcnt => b.ins().popcnt(x),
                    frc_ir::IntUnOp::Bswap => b.ins().bswap(x),
                })
            }
            InstKind::FrameAddr => Some(b.ins().get_frame_pointer(types::I64)),
            InstKind::ReturnAddr => Some(b.ins().get_return_address(types::I64)),
            InstKind::Alloca { .. } => return Err("alloca (the module should have been refused)".into()),
            InstKind::Icmp { cc, lhs, rhs } => Some(b.ins().icmp(int_cc(*cc), self.v(*lhs)?, self.v(*rhs)?)),
            InstKind::Fcmp { cc, lhs, rhs } => Some(b.ins().fcmp(float_cc(*cc), self.v(*lhs)?, self.v(*rhs)?)),
            InstKind::Cast { op, arg } => {
                let x = self.v(*arg)?;
                let to = rty.ok_or("cast without result")?;
                let from = cl_type(self.f.value_type(*arg));
                Some(match op {
                    CastOp::Sext => {
                        if from == to {
                            x // i1 -> i8
                        } else if self.f.value_type(*arg) == Type::I1 {
                            // i1 is 0/1: sign-extension of a boolean is zero-extension.
                            b.ins().uextend(to, x)
                        } else {
                            b.ins().sextend(to, x)
                        }
                    }
                    CastOp::Zext => {
                        if from == to {
                            x
                        } else {
                            b.ins().uextend(to, x)
                        }
                    }
                    CastOp::Trunc => {
                        if from == to {
                            // i8 -> i1: keep only the low bit.
                            b.ins().band_imm_u(x, 1)
                        } else {
                            let r = b.ins().ireduce(to, x);
                            if d.result.is_some_and(|r| self.f.value_type(r) == Type::I1) {
                                b.ins().band_imm_u(r, 1)
                            } else {
                                r
                            }
                        }
                    }
                    CastOp::Sitofp => b.ins().fcvt_from_sint(to, x),
                    CastOp::Uitofp => b.ins().fcvt_from_uint(to, x),
                    // A result narrower than 32 bits: Cranelift saturates to
                    // i32 (it has no narrower conversion on x86-64), then the
                    // value is clamped to the type's range — FIR saturates
                    // to it, as `fold::sat_fp_to_int` — and an `i1` keeps
                    // its low bit.
                    CastOp::Fptosi | CastOp::Fptoui if d.result.is_some_and(|r| self.f.value_type(r).bits() < 32) => {
                        let n = d.result.map_or(32, |r| self.f.value_type(r).bits());
                        let v = if *op == CastOp::Fptosi {
                            let v = b.ins().fcvt_to_sint_sat(types::I32, x);
                            let (lo, hi) = (b.ins().iconst(types::I32, -(1i64 << (n - 1))), b.ins().iconst(types::I32, (1i64 << (n - 1)) - 1));
                            let v = b.ins().smax(v, lo);
                            b.ins().smin(v, hi)
                        } else {
                            let v = b.ins().fcvt_to_uint_sat(types::I32, x);
                            let hi = b.ins().iconst(types::I32, (1i64 << n) - 1);
                            b.ins().umin(v, hi)
                        };
                        let v = b.ins().ireduce(to, v);
                        if n == 1 {
                            b.ins().band_imm_u(v, 1)
                        } else {
                            v
                        }
                    }
                    CastOp::Fptosi => b.ins().fcvt_to_sint_sat(to, x),
                    CastOp::Fptoui => b.ins().fcvt_to_uint_sat(to, x),
                    CastOp::Fpromote => b.ins().fpromote(to, x),
                    CastOp::Fdemote => b.ins().fdemote(to, x),
                    CastOp::IntToPtr | CastOp::PtrToInt => x,
                })
            }
            // A vector mask selects bit by bit.
            InstKind::Select { cond, then, els } if self.f.value_type(*cond).is_vector() => {
                let (t, e) = (self.v(*then)?, self.v(*els)?);
                let m = mask_as(b, self.v(*cond)?, t);
                Some(b.ins().bitselect(m, t, e))
            }
            InstKind::Select { cond, then, els } => Some(b.ins().select(self.v(*cond)?, self.v(*then)?, self.v(*els)?)),
            InstKind::Widen { op, arg, high } => {
                let to = rty.ok_or("widen without result")?;
                Some(widen128(b, *op, self.v(*arg)?, *high, to)?)
            }
            InstKind::Narrow { op, lo, hi } => {
                let to = rty.ok_or("narrow without result")?;
                let bits = self.f.value_type(*lo).lane().ok_or("narrow of a scalar")?.bits();
                Some(narrow128(b, *op, self.v(*lo)?, self.v(*hi)?, bits, to)?)
            }
            InstKind::PtrAdd { ptr, offset } => Some(b.ins().iadd(self.v(*ptr)?, self.v(*offset)?)),
            InstKind::Load { ptr, offset, .. } => {
                // Cranelift never removes or merges loads it is given without
                // `readonly`/`can_move`, so volatile needs no special flag.
                let ty = rty.ok_or("load without result")?;
                let p = self.v(*ptr)?;
                let r = b.ins().load(ty, MemFlagsData::new(), p, Offset32::new(*offset));
                Some(r)
            }
            InstKind::Store { value, ptr, offset, .. } => {
                let (v, p) = (self.v(*value)?, self.v(*ptr)?);
                b.ins().store(MemFlagsData::new(), v, p, Offset32::new(*offset));
                None
            }
            // G9: Cranelift's atomic instructions are sequentially consistent
            // whatever the order asked for (on x86-64: `mov` loads, `xchg`
            // stores, `lock`-prefixed read-modify-writes, `lock cmpxchg`
            // loops, `mfence`), which is at least as strong. A signal fence
            // orders only against the compiler: Cranelift does not move
            // memory accesses across calls or other accesses, so it needs no
            // instruction.
            InstKind::AtomicLoad { ptr, .. } => {
                let ty = rty.ok_or("atomic load without result")?;
                let p = self.v(*ptr)?;
                Some(b.ins().atomic_load(ty, MemFlagsData::new(), p))
            }
            InstKind::AtomicStore { value, ptr, .. } => {
                let (v, p) = (self.v(*value)?, self.v(*ptr)?);
                b.ins().atomic_store(MemFlagsData::new(), v, p);
                None
            }
            InstKind::AtomicRmw { op, ptr, value, .. } => {
                let ty = rty.ok_or("atomic rmw without result")?;
                let (p, v) = (self.v(*ptr)?, self.v(*value)?);
                let op = match op {
                    frc_ir::AtomicRmwOp::Add => ir::AtomicRmwOp::Add,
                    frc_ir::AtomicRmwOp::Sub => ir::AtomicRmwOp::Sub,
                    frc_ir::AtomicRmwOp::And => ir::AtomicRmwOp::And,
                    frc_ir::AtomicRmwOp::Or => ir::AtomicRmwOp::Or,
                    frc_ir::AtomicRmwOp::Xor => ir::AtomicRmwOp::Xor,
                    frc_ir::AtomicRmwOp::Nand => ir::AtomicRmwOp::Nand,
                    frc_ir::AtomicRmwOp::Xchg => ir::AtomicRmwOp::Xchg,
                };
                Some(b.ins().atomic_rmw(ty, MemFlagsData::new(), op, p, v))
            }
            InstKind::AtomicCas { ptr, expected, desired, .. } => {
                let (p, e, x) = (self.v(*ptr)?, self.v(*expected)?, self.v(*desired)?);
                Some(b.ins().atomic_cas(MemFlagsData::new(), p, e, x))
            }
            InstKind::Fence { order, signal_only } => {
                if !*signal_only && *order != frc_ir::AtomicOrder::Relaxed {
                    b.ins().fence();
                }
                None
            }
            // G11: a call of the statement's trampoline (`asm.rs`) with the
            // address of a block holding the operand values.
            InstKind::Asm(a) => {
                let id = *self.asm.get(&(self.index, i)).ok_or("inline asm without a trampoline")?;
                let words = u32::try_from(a.args.len().max(1)).map_err(|_| "too many asm operands")?;
                let blk = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8 * words, 3));
                for (k, &v) in a.args.iter().enumerate() {
                    let x = self.v(v)?;
                    b.ins().stack_store(types::I64, x, blk, 8 * k as i32);
                }
                let addr = b.ins().stack_addr(types::I64, blk, 0);
                let decl = self.decls.get_function_decl(id);
                let signature = b.func.import_signature(decl.signature.clone());
                let name = b.func.declare_imported_user_function(ir::UserExternalName { namespace: 0, index: id.as_u32() });
                let fref = b.func.import_function(ir::ExtFuncData { name: ir::ExternalName::user(name), signature, colocated: true, patchable: false });
                let call = b.ins().call(fref, &[addr]);
                d.result.map(|_| b.inst_results(call)[0])
            }
            InstKind::StackAddr(ss) => Some(b.ins().stack_addr(types::I64, self.slots[ss.index()], 0)),
            InstKind::GlobalAddr(g) => Some(self.global_addr(b, *g)),
            InstKind::FuncAddr(fr) => {
                let fref = self.func_ref(b, *fr);
                Some(b.ins().func_addr(types::I64, fref))
            }
            InstKind::Call { callee, args } if x87::is_x87_call(self.f, &self.m.func(*callee).sig, args) => {
                let fref = self.func_ref(b, *callee);
                let addr = b.ins().func_addr(types::I64, fref);
                let (first, second) = self.x87_call(b, &self.m.func(*callee).sig, args, addr)?;
                if let (Some(r), Some(s)) = (d.result, second) {
                    self.second.insert(r, s);
                }
                first
            }
            InstKind::CallIndirect { sig, callee, args } if x87::is_x87_call(self.f, &self.f.signatures[sig.index()], args) => {
                let c = self.v(*callee)?;
                let (first, second) = self.x87_call(b, &self.f.signatures[sig.index()], args, c)?;
                if let (Some(r), Some(s)) = (d.result, second) {
                    self.second.insert(r, s);
                }
                first
            }
            InstKind::Call { callee, args } => {
                let argv: Vec<ir::Value> = args.iter().map(|a| self.v(*a)).collect::<Result<_, _>>()?;
                let target = self.m.func(*callee);
                // A variadic function defined in this module saves every
                // vector register whatever %al says; others may not.
                let call = if needs_al(self.m, self.f, &d.kind) {
                    let fref = self.func_ref(b, *callee);
                    let addr = b.ins().func_addr(types::I64, fref);
                    self.call_with_al(b, &target.sig, args, argv, addr, &target.name)?
                } else if target.sig.variadic {
                    // Variadic call: Cranelift has no variadic signatures
                    // (and a variadic function defined here is declared
                    // with extra register parameters), so call indirectly
                    // with the exact argument types of this call site.
                    let tys: Vec<Type> = args.iter().map(|a| self.f.value_type(*a)).collect();
                    let sref = b.import_signature(cl_call_sig(&target.sig, &tys, self.call_conv));
                    let fref = self.func_ref(b, *callee);
                    let addr = b.ins().func_addr(types::I64, fref);
                    b.ins().call_indirect(sref, addr, &argv)
                } else {
                    let fref = self.func_ref(b, *callee);
                    b.ins().call(fref, &argv)
                };
                self.call_results(b, call, d.result)
            }
            InstKind::CallIndirect { sig, callee, args } => {
                let argv: Vec<ir::Value> = args.iter().map(|a| self.v(*a)).collect::<Result<_, _>>()?;
                let fsig = &self.f.signatures[sig.index()];
                let c = self.v(*callee)?;
                let call = if needs_al(self.m, self.f, &d.kind) {
                    // Name the callee when its address is known (irgen calls
                    // through `func_addr` for call-site signatures).
                    let name = match self.f.value_def(*callee) {
                        frc_ir::ValueDef::Inst(ci) => match self.f.inst(ci).kind {
                            InstKind::FuncAddr(fr) => self.m.func(fr).name.clone(),
                            _ => "(function pointer)".to_string(),
                        },
                        frc_ir::ValueDef::Param(..) => "(function pointer)".to_string(),
                    };
                    self.call_with_al(b, fsig, args, argv, c, &name)?
                } else {
                    let csig = if fsig.variadic {
                        let tys: Vec<Type> = args.iter().map(|a| self.f.value_type(*a)).collect();
                        cl_call_sig(fsig, &tys, self.call_conv)
                    } else {
                        cl_sig(fsig, self.call_conv)
                    };
                    let sref = b.import_signature(csig);
                    b.ins().call_indirect(sref, c, &argv)
                };
                self.call_results(b, call, d.result)
            }
            InstKind::Splat(v) => Some(b.ins().splat(rty.ok_or("splat without result")?, self.v(*v)?)),
            InstKind::Reduce { op, arg } => {
                let x = self.v(*arg)?;
                Some(reduce128(b, *op, x, self.f.value_type(*arg).lanes() as u8)?)
            }
            InstKind::Result2(first) => Some(*self.second.get(first).ok_or_else(|| format!("result2 of {first}, which is not a call with two results"))?),
            InstKind::Memcpy { dst, src, size } => {
                let (d_, s_) = (self.v(*dst)?, self.v(*src)?);
                let config = self.config;
                if *size > 128 {
                    // Large copies call libc instead of unrolling.
                    let n = b.ins().iconst(types::I64, *size as i64);
                    b.call_memcpy(config, d_, s_, n);
                } else {
                    b.emit_small_memory_copy(config, d_, s_, *size, 1, 1, true, MemFlagsData::new());
                }
                None
            }
            InstKind::VaStart { ap } if self.x87_def => {
                let p = self.v(*ap)?;
                self.x87_va_start(b, p)?;
                None
            }
            InstKind::VaStart { ap } => {
                let p = self.v(*ap)?;
                let va = self.va.as_ref().ok_or("va_start in a function that is not variadic")?;
                let (gp, sse, stack) = va.used;
                let area = va.area;
                let flags = MemFlagsData::new();
                let g = b.ins().iconst(types::I32, i64::from(8 * gp));
                b.ins().store(flags, g, p, Offset32::new(0));
                let x = b.ins().iconst(types::I32, i64::from(48 + 16 * sse));
                b.ins().store(flags, x, p, Offset32::new(4));
                // x86-64 Cranelift always keeps a frame pointer: the
                // caller's stack arguments start 16 bytes above it.
                let fp = b.ins().get_frame_pointer(types::I64);
                let overflow = b.ins().iadd_imm_s(fp, 16 + 8 * i64::from(stack));
                b.ins().store(flags, overflow, p, Offset32::new(8));
                let save = b.ins().stack_addr(types::I64, area, 0);
                b.ins().store(flags, save, p, Offset32::new(16));
                None
            }
            InstKind::Memset { dst, byte, size } => {
                let d_ = self.v(*dst)?;
                let config = self.config;
                if *size > 128 {
                    // `call_memset` takes the fill byte as an i8 and widens
                    // it to the C `int` parameter itself.
                    let ch = b.ins().iconst(types::I8, i64::from(*byte));
                    let n = b.ins().iconst(types::I64, *size as i64);
                    b.call_memset(config, d_, ch, n);
                } else {
                    b.emit_small_memset(config, d_, *byte, *size, 1, MemFlagsData::new());
                }
                None
            }
        };
        if let (Some(r), Some(cv)) = (d.result, out) {
            self.values.insert(r, cv);
        }
        Ok(())
    }

    /// `Module::declare_func_in_func`, from the declarations alone (the
    /// module itself belongs to the thread that assembles the object).
    fn func_ref(&self, b: &mut FunctionBuilder<'_>, fr: FuncRef) -> ir::FuncRef {
        let id = self.func_ids[fr.index()];
        let decl = self.decls.get_function_decl(id);
        let signature = b.func.import_signature(decl.signature.clone());
        let name = b.func.declare_imported_user_function(ir::UserExternalName { namespace: 0, index: id.as_u32() });
        b.func.import_function(ir::ExtFuncData { name: ir::ExternalName::user(name), signature, colocated: decl.linkage.is_final(), patchable: false })
    }

    /// `Module::declare_data_in_func`, from the declarations alone.
    fn global_addr(&mut self, b: &mut FunctionBuilder<'_>, g: GlobalRef) -> ir::Value {
        let id = self.data_ids[g.index()];
        let decl = self.decls.get_data_decl(id);
        let name = b.func.declare_imported_user_function(ir::UserExternalName { namespace: 1, index: id.as_u32() });
        let gv = b.func.create_global_value(ir::GlobalValueData::Symbol { name: ir::ExternalName::user(name), offset: ir::immediates::Imm64::new(0), colocated: decl.linkage.is_final(), tls: decl.tls });
        if decl.tls {
            // G10: the current thread's instance (general dynamic, a call of
            // `__tls_get_addr`; `tls_model` is set in `make_isa`).
            b.ins().tls_value(types::I64, gv)
        } else {
            b.ins().symbol_value(types::I64, gv)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frc_ir::{Function, Linkage, Signature, Type, Visibility, DEFAULT_PRIORITY};

    /// The backend for `triple`; ELF output is asked for by name, so the
    /// tests mean the same on every host (the host target of a Windows
    /// machine is COFF).
    fn backend(triple: &str) -> CraneliftBackend {
        CraneliftBackend::new(Target::parse(triple).unwrap()).unwrap()
    }

    const LINUX: &str = "x86_64-unknown-linux-gnu";

    fn opts() -> CodegenOptions {
        CodegenOptions { pic: true, verify: true, ..Default::default() }
    }

    /// `int name(void) { return 1; }`
    fn leaf(m: &mut Module, name: &str, linkage: Linkage) -> FuncRef {
        let fr = m.declare_function(name, Signature::new(vec![], Some(Type::I32), false), linkage);
        let f: &mut Function = m.func_mut(fr);
        let e = f.create_block();
        let one = f.ins(e).iconst(Type::I32, 1);
        f.ins(e).ret(Some(one));
        fr
    }

    /// Narrowing vectors needs a general byte shuffle (`pshufb`). Without
    /// SSSE3 Cranelift calls `__cranelift_x86_pshufb`, which no C library
    /// defines: an object for a target other than the host (Windows to
    /// Linux, `musl` on a glibc host) did not link.
    #[test]
    fn vector_narrowing_for_another_x86_64_target_needs_no_pshufb_libcall() {
        // The truncation of `i16x8` to `i8x16` is a shuffle that no single
        // SSE2 instruction does; its result is used (an unused vector
        // instruction is not even lowered).
        let m = frc_ir::parser::parse_module(
            "module \"t\"\n\nfunc export @narrow(i8) -> i32 {\nbb0(v0: i8):\n  v1 = splat.i8x16 v0\n  v2 = widen.i16x8 sext hi v1\n  v3 = narrow.i8x16 trunc v2, v2\n  v4 = widen.i16x8 sext lo v3\n  v5 = widen.i32x4 sext lo v4\n  v6 = reduce.i32 add v5\n  ret v6\n}\n",
        )
        .unwrap();
        for triple in ["x86_64-unknown-linux-musl", "x86_64-pc-windows-msvc"] {
            let (obj, _) = backend(triple).compile_module(&m, &opts()).unwrap_or_else(|e| panic!("{triple}: {e}"));
            assert!(!obj.bytes.windows(20).any(|w| w == b"__cranelift_x86_pshu"), "{triple}: the object calls __cranelift_x86_pshufb");
        }
    }

    /// G7: the bit operations, the frame and return address and `trap`
    /// compile (on the ELF and the COFF target); `alloca` compiles on
    /// x86-64 System V (split at it since §35, `alloca.rs`) and is a
    /// precise error that names the way out elsewhere, never a Cranelift
    /// internal error.
    #[test]
    fn g7_instructions_compile_and_alloca_is_refused_precisely() {
        let text = "module \"t\"\n\nfunc export @f(i32, i64, i16, i64) -> i64 {\nbb0(v0: i32, v1: i64, v2: i16, v3: i64):\n  v4 = clz.i32 v0\n  v5 = ctz.i64 v1\n  v6 = popcnt.i16 v2\n  v7 = bswap.i64 v1\n  v8 = frame_addr.ptr\n  v9 = return_addr.ptr\n  v10 = ptrtoint.i64 v8\n  v11 = ptrtoint.i64 v9\n  v12 = add.i64 v10, v11\n  v13 = add.i64 v12, v7\n  v14 = icmp.i1 eq v4, v0\n  condbr v14, bb1, bb2\nbb1:\n  trap\nbb2:\n  ret v13\n}\n";
        let m = frc_ir::parser::parse_module(text).unwrap_or_else(|e| panic!("{e}"));
        for triple in [LINUX, "x86_64-pc-windows-msvc"] {
            let (obj, _) = backend(triple).compile_module(&m, &opts()).unwrap_or_else(|e| panic!("{triple}: {e}"));
            assert!(!obj.bytes.is_empty());
        }
        let alloca = frc_ir::parser::parse_module("module \"t\"\n\nfunc export @g(i64) -> ptr {\nbb0(v0: i64):\n  v1 = alloca.ptr v0, 16\n  ret v1\n}\n").unwrap();
        let (obj, _) = backend(LINUX).compile_module(&alloca, &opts()).unwrap_or_else(|e| panic!("{e}"));
        assert!(obj.bytes.windows(16).any(|w| w == b"__frcc_alloca.0 "), "the trampoline is in the object");
        let e = backend("x86_64-pc-windows-msvc").compile_module(&alloca, &opts()).unwrap_err().to_string();
        assert!(e.contains("dynamic stack allocation") && e.contains("franker-native") && e.contains("in function 'g'"), "{e}");
    }

    /// G11: inline `asm` is x86-64 ELF only. The driver refuses any other
    /// target first; called directly, the backend refuses it too ("not
    /// implemented"), never an object without the template. (No assembler
    /// runs: the check comes first, on every host.)
    #[test]
    fn inline_asm_for_another_target_is_refused() {
        let m = frc_ir::parser::parse_module("module \"t\"\n\nfunc export @f() {\nbb0:\n  asm basic \"nop\" [] () clobber(gpr 0x0000, xmm 0x0000, memory, cc) labels 0\n  ret\n}\n").unwrap_or_else(|e| panic!("{e}"));
        for triple in ["x86_64-pc-windows-msvc", "aarch64-unknown-linux-gnu"] {
            let e = backend(triple).compile_module(&m, &opts()).unwrap_err();
            assert!(e.unsupported && e.to_string().contains("only implemented for x86-64 ELF targets"), "{triple}: {e}");
        }
    }

    #[test]
    fn compiles_simple_module_to_elf() {
        let mut m = Module::new("t.c");
        let fr = m.declare_function("main", Signature::new(vec![], Some(Type::I32), false), Linkage::Export);
        let f: &mut Function = m.func_mut(fr);
        let e = f.create_block();
        let a = f.ins(e).iconst(Type::I32, 40);
        let b = f.ins(e).iconst(Type::I32, 2);
        let c = f.ins(e).int_binary(IntBinOp::Add, a, b);
        f.ins(e).ret(Some(c));
        let mut be = backend(LINUX);
        let (obj, stats) = be.compile_module(&m, &CodegenOptions { pic: true, verify: true, ..Default::default() }).unwrap();
        assert_eq!(&obj.bytes[..4], b"\x7fELF");
        assert_eq!(stats.functions, 1);
    }

    /// A function with GNU `section` is placed after `finish()`; its
    /// declaration must still count as defined for `cranelift-object`,
    /// which asserts it in debug builds (`cargo test` and `cargo run` were
    /// an internal error on any such function; the release profile, where
    /// the assertion is gone, hid it).
    #[test]
    fn a_function_in_a_section_compiles_in_debug_builds() {
        for linkage in [Linkage::Export, Linkage::Local] {
            let mut m = Module::new("t.c");
            let fr = leaf(&mut m, "fsec", linkage);
            m.func_mut(fr).sym.section = Some(".mytext".to_string());
            let (obj, stats) = backend(LINUX).compile_module(&m, &opts()).unwrap_or_else(|e| panic!("{linkage:?}: {e}"));
            assert_eq!(stats.functions, 1);
            assert!(obj.bytes.windows(7).any(|w| w == b".mytext"), "{linkage:?}: no .mytext section name in the object");
        }
    }

    /// An attribute the object writer of a target cannot express is a
    /// precise error naming the attribute and the target, not a dropped
    /// attribute, an `object` writer message or a wrong relocation type.
    #[test]
    fn symbol_attributes_of_other_targets_are_precise_errors() {
        type Build<'a> = &'a dyn Fn(&mut Module);
        let windows = "x86_64-pc-windows-msvc";
        let aarch64 = "aarch64-unknown-linux-gnu";
        let weak = |m: &mut Module| {
            let fr = leaf(m, "w", Linkage::Export);
            m.func_mut(fr).sym.weak = true;
        };
        let section = |m: &mut Module| {
            let fr = leaf(m, "s", Linkage::Export);
            m.func_mut(fr).sym.section = Some(".s".to_string());
        };
        let ctor = |m: &mut Module| {
            let fr = leaf(m, "c", Linkage::Local);
            m.ctors.push((DEFAULT_PRIORITY, fr));
        };
        let dtor = |m: &mut Module| {
            let fr = leaf(m, "d", Linkage::Local);
            m.dtors.push((101, fr));
        };
        let cases: [(&str, Build, &str, &str); 6] = [
            (windows, &weak, "'weak' on function 'w'", "ELF"),
            (windows, &section, "'section' on function 's'", "x86-64 ELF"),
            (windows, &ctor, "'constructor' on function 'c'", "x86-64 ELF"),
            (aarch64, &section, "'section' on function 's'", "x86-64 ELF"),
            (aarch64, &ctor, "'constructor' on function 'c'", "x86-64 ELF"),
            (aarch64, &dtor, "'destructor' on function 'd'", "x86-64 ELF"),
        ];
        for (triple, build, what, only) in cases {
            let mut m = Module::new("t.c");
            build(&mut m);
            let e = backend(triple).compile_module(&m, &opts()).expect_err(what);
            let msg = e.to_string();
            assert!(msg.contains(what) && msg.contains(&format!("implemented for {only} targets only")) && msg.contains(triple), "{triple}: {msg}");
        }
        // What the target can express still compiles: weak and sections of
        // data on any ELF target, a visibility on COFF (ignored, as gcc does).
        let mut m = Module::new("t.c");
        weak(&mut m);
        backend(aarch64).compile_module(&m, &opts()).unwrap();
        let mut m = Module::new("t.c");
        let fr = leaf(&mut m, "h", Linkage::Export);
        m.func_mut(fr).sym.visibility = Visibility::Hidden;
        let (obj, _) = backend(windows).compile_module(&m, &opts()).unwrap();
        assert!(!obj.bytes.starts_with(b"\x7fELF"));
    }
}

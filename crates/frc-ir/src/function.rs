//! Functions: values, instructions, blocks, stack slots, and the builder.

use crate::module::{FuncRef, GlobalRef};
use crate::{CastOp, FloatBinOp, FloatCC, IntBinOp, IntCC, Type};

macro_rules! entity {
    ($(#[$m:meta])* $name:ident, $prefix:literal) => {
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);

        impl $name {
            pub fn index(self) -> usize {
                self.0 as usize
            }
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}{}", $prefix, self.0)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}{}", $prefix, self.0)
            }
        }
    };
}

entity!(
    /// An SSA value.
    Value,
    "v"
);
entity!(
    /// A basic block.
    Block,
    "bb"
);
entity!(
    /// An instruction.
    Inst,
    "inst"
);
entity!(
    /// A stack slot (the memory of an `alloca`).
    StackSlot,
    "ss"
);
entity!(
    /// An indirect-call signature.
    SigRef,
    "sig"
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linkage {
    /// Defined here, visible to other objects.
    Export,
    /// Defined here, private to this module.
    Local,
    /// Defined elsewhere.
    Import,
}

/// ELF symbol visibility (`st_other`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    #[default]
    Default,
    Hidden,
    Protected,
    Internal,
}

/// Symbol attributes of a function or global (GNU `weak`, `visibility`,
/// `section`, `used`; docs/COMPAT_AUDIT.md §22).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SymAttrs {
    /// Weak binding: a definition another object may replace, or an
    /// undefined reference whose address may be null.
    pub weak: bool,
    pub visibility: Visibility,
    /// The object file section to place the definition in.
    pub section: Option<String>,
    /// Emitted even if nothing refers to it.
    pub used: bool,
    /// Functions (docs/COMPAT_AUDIT.md §24): a call never returns.
    pub noreturn: bool,
    pub inline: InlineHint,
    /// Memory effect of a call (GNU `pure`, `const`).
    pub effect: CallEffect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InlineHint {
    #[default]
    Default,
    /// GNU `noinline`.
    Never,
    /// GNU `always_inline`.
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CallEffect {
    /// May read and write any memory.
    #[default]
    Any,
    /// Reads memory, writes none (GNU `pure`).
    ReadOnly,
    /// Neither reads nor writes memory (GNU `const`).
    None,
}

/// Calling-convention attribute of a parameter or return value.
///
/// `Sext`/`Zext` say how a narrow integer (`i8`/`i16`) is extended to 32
/// bits. `ByVal` marks an aggregate passed in memory on the stack (SysV
/// class MEMORY): the FIR value is a `ptr` to the bytes; the caller's
/// backend copies `size` bytes into the outgoing argument area, and in the
/// callee the parameter is the address of that incoming copy. `size` is a
/// non-zero multiple of 8 and the pointed-to object is at least that large;
/// the copy starts at an offset of the argument area that is a multiple of
/// `align` (8, or 16 for an aggregate with a `long double`; SysV aligns a
/// memory argument to its type's alignment, at least 8). `ByVal` is only
/// valid on parameters. Text: `byval(size)` (align 8), `byval(size, 16)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ArgExt {
    #[default]
    None,
    Sext,
    Zext,
    ByVal { size: u32, align: u32 },
}

impl ArgExt {
    /// Size in bytes of a by-value stack argument.
    pub fn byval_size(self) -> Option<u32> {
        match self {
            ArgExt::ByVal { size, .. } => Some(size),
            _ => None,
        }
    }

    /// A by-value stack argument of `size` bytes, 8-byte aligned.
    pub fn byval(size: u32) -> ArgExt {
        ArgExt::ByVal { size, align: 8 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Signature {
    pub params: Vec<Type>,
    pub ret: Option<Type>,
    pub variadic: bool,
    /// Attribute of each parameter (same length as `params`, or empty for
    /// "no information"). The signature of a variadic *call site* may be
    /// longer: the extra entries describe that call's variadic arguments
    /// (needed for `ByVal` ones).
    pub param_ext: Vec<ArgExt>,
    pub ret_ext: ArgExt,
    /// Type of the second return value (requires `ret`). The first value
    /// is returned in the first return register of its class (`rax` or
    /// `xmm0` on x86-64 SysV), the second in the next free one of its own
    /// class (`rdx`/`rax` or `xmm1`/`xmm0`). Used for small aggregates
    /// returned in two registers.
    pub ret2: Option<Type>,
}

impl Signature {
    pub fn new(params: Vec<Type>, ret: Option<Type>, variadic: bool) -> Self {
        Self { params, ret, variadic, param_ext: Vec::new(), ret_ext: ArgExt::None, ret2: None }
    }

    /// Does a parameter or result have type `f80`?
    pub fn uses_f80(&self) -> bool {
        self.params.contains(&Type::F80) || self.ret == Some(Type::F80) || self.ret2 == Some(Type::F80)
    }

    /// Attribute of parameter `i` (`None` when no information is recorded).
    pub fn ext_of(&self, i: usize) -> ArgExt {
        self.param_ext.get(i).copied().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueDef {
    /// Result of an instruction.
    Inst(Inst),
    /// Parameter `idx` of a block.
    Param(Block, u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValueData {
    pub ty: Type,
    pub def: ValueDef,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InstKind {
    /// Integer constant (sign-agnostic bit pattern, sign-extended to i64
    /// from the result type's width: `iconst.i32 -1`, never `4294967295`;
    /// `i1` is 0 or 1. See [`crate::Type::canonical_int`].)
    Iconst(i64),
    /// Floating constant stored as f64 (f32 constants are exactly
    /// representable). Never of type `f80`.
    Fconst(f64),
    /// `f80` constant (printed `fconst.f80 x87:SSSS:MMMMMMMMMMMMMMMM`:
    /// sign and exponent, significand with its explicit integer bit).
    F80const(crate::F80),
    IntBinary { op: IntBinOp, lhs: Value, rhs: Value },
    FloatBinary { op: FloatBinOp, lhs: Value, rhs: Value },
    /// Integer negation / bitwise not.
    Ineg(Value),
    Bnot(Value),
    /// `clz`, `ctz`, `popcnt`, `bswap` (docs/COMPAT_AUDIT.md G7).
    IntUnary { op: crate::IntUnOp, arg: Value },
    /// The frame pointer of the current function (GNU
    /// `__builtin_frame_address(0)`; ptr). A function using it is not
    /// inlined: the value would be the caller's.
    FrameAddr,
    /// The address this function returns to (GNU
    /// `__builtin_return_address(0)`; ptr). Not inlined either.
    ReturnAddr,
    /// `size` bytes (an `i64`, not zero) of the stack frame of the current
    /// function, `align` aligned (a power of two, at most 4096): GNU
    /// `__builtin_alloca`. Freed when the function returns. ptr.
    Alloca { size: Value, align: u32 },
    Fneg(Value),
    /// IEEE square root (correctly rounded; NaN for negative operands).
    Fsqrt(Value),
    Icmp { cc: IntCC, lhs: Value, rhs: Value },
    Fcmp { cc: FloatCC, lhs: Value, rhs: Value },
    Cast { op: CastOp, arg: Value },
    /// `select cond, a, b`.
    Select { cond: Value, then: Value, els: Value },
    /// `ptr + offset` where `offset` is an i64 byte offset.
    PtrAdd { ptr: Value, offset: Value },
    /// Load a value of the result type from `ptr + offset`. Volatile
    /// accesses are never removed, merged or reordered by the optimizer.
    Load { ptr: Value, offset: i32, volatile: bool },
    /// Store `value` to `ptr + offset`.
    Store { value: Value, ptr: Value, offset: i32, volatile: bool },
    /// Address of a stack slot.
    StackAddr(StackSlot),
    /// Address of a global.
    GlobalAddr(GlobalRef),
    /// Address of a function.
    FuncAddr(FuncRef),
    /// Direct call.
    Call { callee: FuncRef, args: Vec<Value> },
    /// Indirect call through a pointer with the given signature.
    CallIndirect { sig: SigRef, callee: Value, args: Vec<Value> },
    /// `memcpy(dst, src, size)` for non-overlapping memory.
    Memcpy { dst: Value, src: Value, size: u64 },
    /// `memset(dst, byte, size)`.
    Memset { dst: Value, byte: u8, size: u64 },
    /// Second return value of the call that defined the operand (the
    /// call's first result). The callee signature must have `ret2`.
    Result2(Value),
    /// A vector (the result type) with every lane equal to the scalar
    /// operand.
    Splat(Value),
    /// Horizontal reduction of an integer vector: `op` (`add`, `and`,
    /// `or`, `xor`) applied to all lanes; the result is the lane type.
    /// Wrap-around arithmetic, so the order of the lanes does not matter.
    Reduce { op: IntBinOp, arg: Value },
    /// Lane conversion of the low (`high: false`) or high half of the lanes
    /// of vector `arg` into a vector of the same size with half as many,
    /// twice as wide lanes: `sext`/`zext` (integers), `sitofp` (i32 → f64),
    /// `fpromote` (f32 → f64).
    Widen { op: CastOp, arg: Value, high: bool },
    /// Lane conversion of two vectors into one of the same size with twice
    /// as many, half as wide lanes: the lanes of `lo`, then those of `hi`.
    /// `trunc` (integers), `fdemote` (f64 → f32).
    Narrow { op: CastOp, lo: Value, hi: Value },
    /// `va_start`: initialize the x86-64 SysV `va_list` object at `ap`
    /// (`struct { u32 gp_offset; u32 fp_offset; ptr overflow_arg_area;
    /// ptr reg_save_area; }`, 24 bytes) for the variadic arguments of the
    /// current function, which must be variadic. Writes exactly those 24
    /// bytes; the pointers stored point to memory of the function's frame
    /// and its caller's argument area.
    VaStart { ap: Value },
    /// Atomic operations (docs/COMPAT_AUDIT.md G9) on the naturally aligned
    /// integer of 8, 16, 32 or 64 bits at `ptr` (the type of the result,
    /// or of `value`). Never removed, merged or moved across other memory
    /// accesses by the optimizer (a barrier, like a volatile access); the
    /// `order` decides what the backends emit around them.
    /// The value at `ptr`.
    AtomicLoad { ptr: Value, order: crate::AtomicOrder },
    AtomicStore { value: Value, ptr: Value, order: crate::AtomicOrder },
    /// Store `op(old, value)`; the result is the old value.
    AtomicRmw { op: crate::AtomicRmwOp, ptr: Value, value: Value, order: crate::AtomicOrder },
    /// If the value at `ptr` is `expected`, store `desired`; the result
    /// is the old value either way (equal to `expected` on success).
    /// `failure` is the order of the load when it fails.
    AtomicCas { ptr: Value, expected: Value, desired: Value, order: crate::AtomicOrder, failure: crate::AtomicOrder },
    /// A memory fence (`fence ORDER`); `signal_only`: only against the
    /// compiler (C11 `atomic_signal_fence`; `compiler_fence ORDER`), no
    /// instruction.
    Fence { order: crate::AtomicOrder, signal_only: bool },
    /// GNU inline `asm` (docs/COMPAT_AUDIT.md §33, G11; docs/FIR.md). For
    /// the code around it, a call: it may read and write any memory a call
    /// may, and is never removed, merged or moved. With `asm goto` labels
    /// its result (i32) says where the template went (0: it fell through,
    /// `k + 1`: to label `k`).
    Asm(Box<crate::AsmData>),
}

impl InstKind {
    /// Operand values, in order.
    pub fn operands(&self) -> Operands<'_> {
        let none: &[Value] = &[];
        match self {
            InstKind::Iconst(_) | InstKind::Fconst(_) | InstKind::F80const(_) | InstKind::StackAddr(_) | InstKind::GlobalAddr(_) | InstKind::FuncAddr(_) | InstKind::FrameAddr | InstKind::ReturnAddr | InstKind::Fence { .. } => Operands::new(&[], none, none),
            InstKind::IntBinary { lhs, rhs, .. } | InstKind::FloatBinary { lhs, rhs, .. } | InstKind::Icmp { lhs, rhs, .. } | InstKind::Fcmp { lhs, rhs, .. } => Operands::new(&[*lhs, *rhs], none, none),
            InstKind::Ineg(v) | InstKind::Bnot(v) | InstKind::Fneg(v) | InstKind::Fsqrt(v) | InstKind::Cast { arg: v, .. } | InstKind::Load { ptr: v, .. } | InstKind::Result2(v) | InstKind::Splat(v) | InstKind::Reduce { arg: v, .. } | InstKind::Widen { arg: v, .. } | InstKind::IntUnary { arg: v, .. } | InstKind::Alloca { size: v, .. } => Operands::new(&[*v], none, none),
            InstKind::Narrow { lo, hi, .. } => Operands::new(&[*lo, *hi], none, none),
            InstKind::Select { cond, then, els } => Operands::new(&[*cond, *then, *els], none, none),
            InstKind::PtrAdd { ptr, offset } => Operands::new(&[*ptr, *offset], none, none),
            InstKind::Store { value, ptr, .. } => Operands::new(&[*value, *ptr], none, none),
            InstKind::Call { args, .. } => Operands::new(&[], args, none),
            InstKind::CallIndirect { callee, args, .. } => Operands::new(&[*callee], args, none),
            InstKind::Memcpy { dst, src, .. } => Operands::new(&[*dst, *src], none, none),
            InstKind::Memset { dst, .. } | InstKind::VaStart { ap: dst } | InstKind::AtomicLoad { ptr: dst, .. } => Operands::new(&[*dst], none, none),
            InstKind::AtomicStore { value, ptr, .. } => Operands::new(&[*value, *ptr], none, none),
            InstKind::AtomicRmw { ptr, value, .. } => Operands::new(&[*ptr, *value], none, none),
            InstKind::AtomicCas { ptr, expected, desired, .. } => Operands::new(&[*ptr, *expected, *desired], none, none),
            InstKind::Asm(a) => Operands::new(&[], &a.args, none),
        }
    }

    /// Mutable references to all operand values, in the order of
    /// [`operands`](Self::operands).
    pub fn operands_mut(&mut self) -> OperandsMut<'_> {
        match self {
            InstKind::Iconst(_) | InstKind::Fconst(_) | InstKind::F80const(_) | InstKind::StackAddr(_) | InstKind::GlobalAddr(_) | InstKind::FuncAddr(_) | InstKind::FrameAddr | InstKind::ReturnAddr | InstKind::Fence { .. } => OperandsMut::new([None, None, None], &mut [], &mut []),
            InstKind::IntBinary { lhs, rhs, .. } | InstKind::FloatBinary { lhs, rhs, .. } | InstKind::Icmp { lhs, rhs, .. } | InstKind::Fcmp { lhs, rhs, .. } => OperandsMut::new([Some(lhs), Some(rhs), None], &mut [], &mut []),
            InstKind::Ineg(v) | InstKind::Bnot(v) | InstKind::Fneg(v) | InstKind::Fsqrt(v) | InstKind::Cast { arg: v, .. } | InstKind::Load { ptr: v, .. } | InstKind::Result2(v) | InstKind::Splat(v) | InstKind::Reduce { arg: v, .. } | InstKind::Widen { arg: v, .. } | InstKind::IntUnary { arg: v, .. } | InstKind::Alloca { size: v, .. } => OperandsMut::new([Some(v), None, None], &mut [], &mut []),
            InstKind::Narrow { lo, hi, .. } => OperandsMut::new([Some(lo), Some(hi), None], &mut [], &mut []),
            InstKind::Select { cond, then, els } => OperandsMut::new([Some(cond), Some(then), Some(els)], &mut [], &mut []),
            InstKind::PtrAdd { ptr, offset } => OperandsMut::new([Some(ptr), Some(offset), None], &mut [], &mut []),
            InstKind::Store { value, ptr, .. } => OperandsMut::new([Some(value), Some(ptr), None], &mut [], &mut []),
            InstKind::Call { args, .. } => OperandsMut::new([None, None, None], args, &mut []),
            InstKind::CallIndirect { callee, args, .. } => OperandsMut::new([Some(callee), None, None], args, &mut []),
            InstKind::Memcpy { dst, src, .. } => OperandsMut::new([Some(dst), Some(src), None], &mut [], &mut []),
            InstKind::Memset { dst, .. } | InstKind::VaStart { ap: dst } | InstKind::AtomicLoad { ptr: dst, .. } => OperandsMut::new([Some(dst), None, None], &mut [], &mut []),
            InstKind::AtomicStore { value, ptr, .. } => OperandsMut::new([Some(value), Some(ptr), None], &mut [], &mut []),
            InstKind::AtomicRmw { ptr, value, .. } => OperandsMut::new([Some(ptr), Some(value), None], &mut [], &mut []),
            InstKind::AtomicCas { ptr, expected, desired, .. } => OperandsMut::new([Some(ptr), Some(expected), Some(desired)], &mut [], &mut []),
            InstKind::Asm(a) => OperandsMut::new([None, None, None], &mut a.args, &mut []),
        }
    }

    /// An atomic operation or a fence (G9): a barrier for every memory
    /// optimization.
    pub fn is_atomic(&self) -> bool {
        matches!(self, InstKind::AtomicLoad { .. } | InstKind::AtomicStore { .. } | InstKind::AtomicRmw { .. } | InstKind::AtomicCas { .. } | InstKind::Fence { .. })
    }

    /// True if removing this instruction (when its result is unused) is safe.
    pub fn is_pure(&self) -> bool {
        match self {
            InstKind::Store { .. } | InstKind::Call { .. } | InstKind::CallIndirect { .. } | InstKind::Memcpy { .. } | InstKind::Memset { .. } | InstKind::VaStart { .. } | InstKind::Alloca { .. } => false,
            InstKind::AtomicLoad { .. } | InstKind::AtomicStore { .. } | InstKind::AtomicRmw { .. } | InstKind::AtomicCas { .. } | InstKind::Fence { .. } => false,
            InstKind::Asm(_) => false,
            InstKind::IntBinary { op, .. } => !op.can_trap(),
            // Non-volatile loads have no side effects and may be removed when
            // unused; volatile loads must be kept.
            InstKind::Load { volatile, .. } => !volatile,
            _ => true,
        }
    }
}

/// The values read by an instruction or a terminator, without
/// allocating: up to three single operands, then up to two lists (call
/// arguments, branch arguments).
#[derive(Debug, Clone)]
pub struct Operands<'a> {
    fixed: [Value; 3],
    len: u8,
    next: u8,
    first: std::slice::Iter<'a, Value>,
    second: std::slice::Iter<'a, Value>,
}

impl<'a> Operands<'a> {
    fn new(fixed: &[Value], first: &'a [Value], second: &'a [Value]) -> Self {
        let mut f = [Value(0); 3];
        f[..fixed.len()].copy_from_slice(fixed);
        Self { fixed: f, len: fixed.len() as u8, next: 0, first: first.iter(), second: second.iter() }
    }
}

impl Iterator for Operands<'_> {
    type Item = Value;

    fn next(&mut self) -> Option<Value> {
        if self.next < self.len {
            self.next += 1;
            return Some(self.fixed[usize::from(self.next - 1)]);
        }
        self.first.next().or_else(|| self.second.next()).copied()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = usize::from(self.len - self.next) + self.first.len() + self.second.len();
        (n, Some(n))
    }
}

impl ExactSizeIterator for Operands<'_> {}

/// Mutable references to the values read by an instruction or a
/// terminator (see [`Operands`]).
#[derive(Debug)]
pub struct OperandsMut<'a> {
    fixed: [Option<&'a mut Value>; 3],
    next: usize,
    first: std::slice::IterMut<'a, Value>,
    second: std::slice::IterMut<'a, Value>,
}

impl<'a> OperandsMut<'a> {
    fn new(fixed: [Option<&'a mut Value>; 3], first: &'a mut [Value], second: &'a mut [Value]) -> Self {
        Self { fixed, next: 0, first: first.iter_mut(), second: second.iter_mut() }
    }
}

impl<'a> Iterator for OperandsMut<'a> {
    type Item = &'a mut Value;

    fn next(&mut self) -> Option<&'a mut Value> {
        while self.next < 3 {
            self.next += 1;
            if let Some(v) = self.fixed[self.next - 1].take() {
                return Some(v);
            }
        }
        self.first.next().or_else(|| self.second.next())
    }
}

/// The successor blocks of a terminator, without allocating.
#[derive(Debug, Clone)]
pub struct Successors<'a> {
    fixed: [Option<Block>; 2],
    next: usize,
    cases: std::slice::Iter<'a, (i64, Block)>,
}

impl Default for Successors<'_> {
    /// No successors.
    fn default() -> Self {
        Successors { fixed: [None, None], next: 0, cases: [].iter() }
    }
}

impl Iterator for Successors<'_> {
    type Item = Block;

    fn next(&mut self) -> Option<Block> {
        while self.next < 2 {
            self.next += 1;
            if let Some(b) = self.fixed[self.next - 1] {
                return Some(b);
            }
        }
        self.cases.next().map(|c| c.1)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstData {
    pub kind: InstKind,
    pub result: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Terminator {
    Ret(Option<Value>),
    /// Return two values (signature with `ret2`).
    Ret2(Value, Value),
    Br { target: Block, args: Vec<Value> },
    CondBr { cond: Value, then: Block, then_args: Vec<Value>, els: Block, els_args: Vec<Value> },
    Switch { value: Value, default: Block, cases: Vec<(i64, Block)> },
    /// Control never gets here (undefined behavior if it does).
    Unreachable,
    /// Abnormal termination (`ud2`): GNU `__builtin_trap`. Unlike
    /// [`Unreachable`](Self::Unreachable) it is reached by correct programs
    /// and ends them; the code before it must be kept.
    Trap,
}

impl Terminator {
    /// The blocks this terminator can branch to, in order (a block that
    /// is the target of several edges appears several times).
    pub fn successors(&self) -> Successors<'_> {
        match self {
            Terminator::Ret(_) | Terminator::Ret2(..) | Terminator::Unreachable | Terminator::Trap => Successors { fixed: [None, None], next: 0, cases: [].iter() },
            Terminator::Br { target, .. } => Successors { fixed: [Some(*target), None], next: 0, cases: [].iter() },
            Terminator::CondBr { then, els, .. } => Successors { fixed: [Some(*then), Some(*els)], next: 0, cases: [].iter() },
            Terminator::Switch { default, cases, .. } => Successors { fixed: [Some(*default), None], next: 0, cases: cases.iter() },
        }
    }

    /// Number of successors (see [`successors`](Self::successors)).
    pub fn successor_count(&self) -> usize {
        match self {
            Terminator::Ret(_) | Terminator::Ret2(..) | Terminator::Unreachable | Terminator::Trap => 0,
            Terminator::Br { .. } => 1,
            Terminator::CondBr { .. } => 2,
            Terminator::Switch { cases, .. } => 1 + cases.len(),
        }
    }

    /// Successor number `i` (see [`successors`](Self::successors)).
    pub fn successor(&self, i: usize) -> Option<Block> {
        match self {
            Terminator::Ret(_) | Terminator::Ret2(..) | Terminator::Unreachable | Terminator::Trap => None,
            Terminator::Br { target, .. } => (i == 0).then_some(*target),
            Terminator::CondBr { then, els, .. } => [*then, *els].get(i).copied(),
            Terminator::Switch { default, cases, .. } => if i == 0 { Some(*default) } else { cases.get(i - 1).map(|c| c.1) },
        }
    }

    /// Values read by this terminator, including branch arguments.
    pub fn operands(&self) -> Operands<'_> {
        let none: &[Value] = &[];
        match self {
            Terminator::Ret(v) => Operands::new(v.as_slice(), none, none),
            Terminator::Ret2(a, b) => Operands::new(&[*a, *b], none, none),
            Terminator::Br { args, .. } => Operands::new(&[], args, none),
            Terminator::CondBr { cond, then_args, els_args, .. } => Operands::new(&[*cond], then_args, els_args),
            Terminator::Switch { value, .. } => Operands::new(&[*value], none, none),
            Terminator::Unreachable | Terminator::Trap => Operands::new(&[], none, none),
        }
    }

    /// Mutable references to the values read by this terminator, in the
    /// order of [`operands`](Self::operands).
    pub fn operands_mut(&mut self) -> OperandsMut<'_> {
        match self {
            Terminator::Ret(v) => OperandsMut::new([v.as_mut(), None, None], &mut [], &mut []),
            Terminator::Ret2(a, b) => OperandsMut::new([Some(a), Some(b), None], &mut [], &mut []),
            Terminator::Br { args, .. } => OperandsMut::new([None, None, None], args, &mut []),
            Terminator::CondBr { cond, then_args, els_args, .. } => OperandsMut::new([Some(cond), None, None], then_args, els_args),
            Terminator::Switch { value, .. } => OperandsMut::new([Some(value), None, None], &mut [], &mut []),
            Terminator::Unreachable | Terminator::Trap => OperandsMut::new([None, None, None], &mut [], &mut []),
        }
    }

    /// Replace every occurrence of block `from` by `to` in targets.
    pub fn retarget(&mut self, from: Block, to: Block) {
        match self {
            Terminator::Br { target, .. } => {
                if *target == from {
                    *target = to;
                }
            }
            Terminator::CondBr { then, els, .. } => {
                if *then == from {
                    *then = to;
                }
                if *els == from {
                    *els = to;
                }
            }
            Terminator::Switch { default, cases, .. } => {
                if *default == from {
                    *default = to;
                }
                for (_, b) in cases {
                    if *b == from {
                        *b = to;
                    }
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct BlockData {
    pub params: Vec<Value>,
    pub insts: Vec<Inst>,
    pub term: Option<Terminator>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackSlotData {
    pub size: u64,
    pub align: u64,
}

/// A function definition (or declaration when `blocks` is empty).
#[derive(Debug, Clone)]
pub struct Function {
    pub name: String,
    pub sig: Signature,
    pub linkage: Linkage,
    pub sym: SymAttrs,
    pub values: Vec<ValueData>,
    pub insts: Vec<InstData>,
    pub blocks: Vec<BlockData>,
    /// Blocks in layout order; the first is the entry block.
    pub layout: Vec<Block>,
    pub stack_slots: Vec<StackSlotData>,
    pub signatures: Vec<Signature>,
    /// Debug info: source variable name of each stack slot (if any).
    pub slot_names: Vec<Option<String>>,
    /// Debug info: source location of selected instructions (loads and
    /// stores of named variables, calls).
    pub inst_locs: std::collections::HashMap<Inst, SourceLoc>,
    /// Type-based alias information: loads and stores that access a C
    /// object through an lvalue of the access's own scalar type — not a
    /// character type, not a bit-field, not through a union member. By C's
    /// aliasing rules (C11 6.5p7) two such accesses of different FIR types
    /// cannot refer to the same object. An access missing from the set may
    /// alias anything (the safe default for code made by passes). Printed
    /// as `!tbaa` after the address.
    pub typed_accesses: std::collections::HashSet<Inst>,
}

/// A source location carried as debug information. Opaque to FIR; the
/// frontend maps it back to its own span type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceLoc {
    pub file: u32,
    pub start: u32,
    pub end: u32,
}

impl Function {
    pub fn new(name: impl Into<String>, sig: Signature, linkage: Linkage) -> Self {
        Self {
            name: name.into(),
            sig,
            linkage,
            sym: SymAttrs::default(),
            values: Vec::new(),
            insts: Vec::new(),
            blocks: Vec::new(),
            layout: Vec::new(),
            stack_slots: Vec::new(),
            signatures: Vec::new(),
            slot_names: Vec::new(),
            inst_locs: std::collections::HashMap::new(),
            typed_accesses: std::collections::HashSet::new(),
        }
    }

    /// Does a (variadic) function body contain `va_start`? Only then do
    /// the backends save the argument registers on entry.
    pub fn uses_va_start(&self) -> bool {
        self.sig.variadic && self.layout.iter().any(|&b| self.block(b).insts.iter().any(|&i| matches!(self.inst(i).kind, InstKind::VaStart { .. })))
    }

    pub fn is_declaration(&self) -> bool {
        self.layout.is_empty()
    }

    /// The instructions of the blocks in the layout: the ones that are
    /// compiled. Instructions a pass removed stay in `insts`.
    pub fn live_insts(&self) -> impl Iterator<Item = &InstData> + '_ {
        self.layout.iter().flat_map(move |&b| self.block(b).insts.iter().map(move |&i| self.inst(i)))
    }

    /// Does this function mention the `f80` type in its signature or in any
    /// value? Code generation does not implement `f80` yet.
    pub fn uses_f80(&self) -> bool {
        self.sig.uses_f80() || self.values.iter().any(|v| v.ty == Type::F80)
    }

    pub fn entry(&self) -> Option<Block> {
        self.layout.first().copied()
    }

    // --- entities -----------------------------------------------------------

    pub fn create_block(&mut self) -> Block {
        let b = Block(self.blocks.len() as u32);
        self.blocks.push(BlockData::default());
        self.layout.push(b);
        b
    }

    /// Create a block without adding it to the layout.
    pub fn create_detached_block(&mut self) -> Block {
        let b = Block(self.blocks.len() as u32);
        self.blocks.push(BlockData::default());
        b
    }

    pub fn append_block_param(&mut self, block: Block, ty: Type) -> Value {
        let idx = self.blocks[block.index()].params.len() as u32;
        let v = self.new_value(ty, ValueDef::Param(block, idx));
        self.blocks[block.index()].params.push(v);
        v
    }

    fn new_value(&mut self, ty: Type, def: ValueDef) -> Value {
        let v = Value(self.values.len() as u32);
        self.values.push(ValueData { ty, def });
        v
    }

    pub fn value_type(&self, v: Value) -> Type {
        self.values[v.index()].ty
    }

    pub fn value_def(&self, v: Value) -> ValueDef {
        self.values[v.index()].def
    }

    pub fn create_stack_slot(&mut self, size: u64, align: u64) -> StackSlot {
        let s = StackSlot(self.stack_slots.len() as u32);
        self.stack_slots.push(StackSlotData { size, align });
        self.slot_names.push(None);
        s
    }

    /// Attach a source variable name to a stack slot (debug info).
    pub fn set_slot_name(&mut self, slot: StackSlot, name: impl Into<String>) {
        if self.slot_names.len() < self.stack_slots.len() {
            self.slot_names.resize(self.stack_slots.len(), None);
        }
        self.slot_names[slot.index()] = Some(name.into());
    }

    pub fn slot_name(&self, slot: StackSlot) -> Option<&str> {
        self.slot_names.get(slot.index()).and_then(|n| n.as_deref())
    }

    pub fn import_signature(&mut self, sig: Signature) -> SigRef {
        if let Some(i) = self.signatures.iter().position(|s| *s == sig) {
            return SigRef(i as u32);
        }
        let r = SigRef(self.signatures.len() as u32);
        self.signatures.push(sig);
        r
    }

    pub fn block(&self, b: Block) -> &BlockData {
        &self.blocks[b.index()]
    }

    pub fn block_mut(&mut self, b: Block) -> &mut BlockData {
        &mut self.blocks[b.index()]
    }

    pub fn inst(&self, i: Inst) -> &InstData {
        &self.insts[i.index()]
    }

    pub fn inst_mut(&mut self, i: Inst) -> &mut InstData {
        &mut self.insts[i.index()]
    }

    pub fn set_terminator(&mut self, b: Block, t: Terminator) {
        self.blocks[b.index()].term = Some(t);
    }

    pub fn terminator(&self, b: Block) -> Option<&Terminator> {
        self.blocks[b.index()].term.as_ref()
    }

    /// Append an instruction to `block`, creating a result value of type
    /// `result_ty` if given.
    pub fn append_inst(&mut self, block: Block, kind: InstKind, result_ty: Option<Type>) -> (Inst, Option<Value>) {
        let i = Inst(self.insts.len() as u32);
        let result = result_ty.map(|t| self.new_value(t, ValueDef::Inst(i)));
        self.insts.push(InstData { kind, result });
        self.blocks[block.index()].insts.push(i);
        (i, result)
    }

    /// Create an instruction and insert it into `block` at position `index`
    /// (0 = first instruction).
    pub fn insert_inst(&mut self, block: Block, index: usize, kind: InstKind, result_ty: Option<Type>) -> (Inst, Option<Value>) {
        let i = Inst(self.insts.len() as u32);
        let result = result_ty.map(|t| self.new_value(t, ValueDef::Inst(i)));
        self.insts.push(InstData { kind, result });
        let insts = &mut self.blocks[block.index()].insts;
        let index = index.min(insts.len());
        insts.insert(index, i);
        (i, result)
    }

    /// Create an instruction that is not (yet) placed in any block.
    pub fn create_inst(&mut self, kind: InstKind, result_ty: Option<Type>) -> (Inst, Option<Value>) {
        let i = Inst(self.insts.len() as u32);
        let result = result_ty.map(|t| self.new_value(t, ValueDef::Inst(i)));
        self.insts.push(InstData { kind, result });
        (i, result)
    }

    /// Create a value defined by a (new) block parameter at the end of
    /// `block`'s parameter list. Alias of [`Function::append_block_param`].
    pub fn add_block_param(&mut self, block: Block, ty: Type) -> Value {
        self.append_block_param(block, ty)
    }

    /// Instruction builder appending to `block`.
    pub fn ins(&mut self, block: Block) -> InsBuilder<'_> {
        InsBuilder { func: self, block }
    }

    /// Number of instructions in the layout (for statistics).
    pub fn inst_count(&self) -> usize {
        self.layout.iter().map(|b| self.blocks[b.index()].insts.len() + usize::from(self.blocks[b.index()].term.is_some())).sum()
    }

    /// Remove blocks not in the layout is a no-op; this removes `b` from
    /// the layout (its data stays allocated).
    pub fn remove_from_layout(&mut self, b: Block) {
        self.layout.retain(|x| *x != b);
    }
}

/// Appends instructions to one block. Every method returns the result value
/// (or `()` for instructions without results).
#[derive(Debug)]
pub struct InsBuilder<'f> {
    func: &'f mut Function,
    block: Block,
}

impl InsBuilder<'_> {
    fn push(&mut self, kind: InstKind, ty: Type) -> Value {
        self.func.append_inst(self.block, kind, Some(ty)).1.expect("has result")
    }

    fn push_void(&mut self, kind: InstKind) -> Inst {
        self.func.append_inst(self.block, kind, None).0
    }

    /// The constant `v` of type `ty`, in canonical form
    /// ([`Type::canonical_int`]: the low bits of `v`, sign-extended).
    pub fn iconst(&mut self, ty: Type, v: i64) -> Value {
        debug_assert!(ty.is_int() || ty.is_ptr());
        self.push(InstKind::Iconst(ty.canonical_int(v)), ty)
    }

    pub fn fconst(&mut self, ty: Type, v: f64) -> Value {
        debug_assert!(ty == Type::F32 || ty == Type::F64, "f80 constants are F80const");
        self.push(InstKind::Fconst(v), ty)
    }

    pub fn f80const(&mut self, v: crate::F80) -> Value {
        self.push(InstKind::F80const(v), Type::F80)
    }

    /// A float constant of type `ty` (f32, f64 or f80) with value `v`
    /// (exact for f80: every f64 is an f80).
    pub fn float_const(&mut self, ty: Type, v: f64) -> Value {
        if ty == Type::F80 {
            self.f80const(crate::F80::from_f64(v))
        } else {
            self.fconst(ty, v)
        }
    }

    pub fn int_binary(&mut self, op: IntBinOp, lhs: Value, rhs: Value) -> Value {
        let ty = self.func.value_type(lhs);
        self.push(InstKind::IntBinary { op, lhs, rhs }, ty)
    }

    pub fn float_binary(&mut self, op: FloatBinOp, lhs: Value, rhs: Value) -> Value {
        let ty = self.func.value_type(lhs);
        self.push(InstKind::FloatBinary { op, lhs, rhs }, ty)
    }

    pub fn ineg(&mut self, v: Value) -> Value {
        let ty = self.func.value_type(v);
        self.push(InstKind::Ineg(v), ty)
    }

    pub fn bnot(&mut self, v: Value) -> Value {
        let ty = self.func.value_type(v);
        self.push(InstKind::Bnot(v), ty)
    }

    pub fn fneg(&mut self, v: Value) -> Value {
        let ty = self.func.value_type(v);
        self.push(InstKind::Fneg(v), ty)
    }

    pub fn fsqrt(&mut self, v: Value) -> Value {
        let ty = self.func.value_type(v);
        self.push(InstKind::Fsqrt(v), ty)
    }

    /// `clz`, `ctz`, `popcnt` or `bswap` of `v` (an integer of the same
    /// type as the result).
    pub fn int_unary(&mut self, op: crate::IntUnOp, v: Value) -> Value {
        let ty = self.func.value_type(v);
        self.push(InstKind::IntUnary { op, arg: v }, ty)
    }

    pub fn frame_addr(&mut self) -> Value {
        self.push(InstKind::FrameAddr, Type::Ptr)
    }

    pub fn return_addr(&mut self) -> Value {
        self.push(InstKind::ReturnAddr, Type::Ptr)
    }

    pub fn alloca(&mut self, size: Value, align: u32) -> Value {
        self.push(InstKind::Alloca { size, align }, Type::Ptr)
    }

    pub fn atomic_load(&mut self, ty: Type, ptr: Value, order: crate::AtomicOrder) -> Value {
        self.push(InstKind::AtomicLoad { ptr, order }, ty)
    }

    pub fn atomic_store(&mut self, value: Value, ptr: Value, order: crate::AtomicOrder) -> Inst {
        self.push_void(InstKind::AtomicStore { value, ptr, order })
    }

    pub fn atomic_rmw(&mut self, op: crate::AtomicRmwOp, ptr: Value, value: Value, order: crate::AtomicOrder) -> Value {
        let ty = self.func.value_type(value);
        self.push(InstKind::AtomicRmw { op, ptr, value, order }, ty)
    }

    pub fn atomic_cas(&mut self, ptr: Value, expected: Value, desired: Value, order: crate::AtomicOrder, failure: crate::AtomicOrder) -> Value {
        let ty = self.func.value_type(expected);
        self.push(InstKind::AtomicCas { ptr, expected, desired, order, failure }, ty)
    }

    pub fn fence(&mut self, order: crate::AtomicOrder, signal_only: bool) -> Inst {
        self.push_void(InstKind::Fence { order, signal_only })
    }

    pub fn icmp(&mut self, cc: IntCC, lhs: Value, rhs: Value) -> Value {
        self.push(InstKind::Icmp { cc, lhs, rhs }, Type::I1)
    }

    pub fn fcmp(&mut self, cc: FloatCC, lhs: Value, rhs: Value) -> Value {
        self.push(InstKind::Fcmp { cc, lhs, rhs }, Type::I1)
    }

    pub fn cast(&mut self, op: CastOp, arg: Value, to: Type) -> Value {
        self.push(InstKind::Cast { op, arg }, to)
    }

    pub fn select(&mut self, cond: Value, then: Value, els: Value) -> Value {
        let ty = self.func.value_type(then);
        self.push(InstKind::Select { cond, then, els }, ty)
    }

    pub fn ptr_add(&mut self, ptr: Value, offset: Value) -> Value {
        self.push(InstKind::PtrAdd { ptr, offset }, Type::Ptr)
    }

    pub fn load(&mut self, ty: Type, ptr: Value, offset: i32) -> Value {
        self.push(InstKind::Load { ptr, offset, volatile: false }, ty)
    }

    pub fn load_volatile(&mut self, ty: Type, ptr: Value, offset: i32, volatile: bool) -> Value {
        self.push(InstKind::Load { ptr, offset, volatile }, ty)
    }

    pub fn store(&mut self, value: Value, ptr: Value, offset: i32) -> Inst {
        self.push_void(InstKind::Store { value, ptr, offset, volatile: false })
    }

    pub fn store_volatile(&mut self, value: Value, ptr: Value, offset: i32, volatile: bool) -> Inst {
        self.push_void(InstKind::Store { value, ptr, offset, volatile })
    }

    /// The block this builder appends to.
    pub fn block(&self) -> Block {
        self.block
    }

    pub fn stack_addr(&mut self, slot: StackSlot) -> Value {
        self.push(InstKind::StackAddr(slot), Type::Ptr)
    }

    pub fn global_addr(&mut self, g: GlobalRef) -> Value {
        self.push(InstKind::GlobalAddr(g), Type::Ptr)
    }

    pub fn func_addr(&mut self, f: FuncRef) -> Value {
        self.push(InstKind::FuncAddr(f), Type::Ptr)
    }

    pub fn call(&mut self, callee: FuncRef, args: Vec<Value>, ret: Option<Type>) -> Option<Value> {
        self.func.append_inst(self.block, InstKind::Call { callee, args }, ret).1
    }

    pub fn call_indirect(&mut self, sig: SigRef, callee: Value, args: Vec<Value>, ret: Option<Type>) -> Option<Value> {
        self.func.append_inst(self.block, InstKind::CallIndirect { sig, callee, args }, ret).1
    }

    pub fn memcpy(&mut self, dst: Value, src: Value, size: u64) -> Inst {
        self.push_void(InstKind::Memcpy { dst, src, size })
    }

    pub fn memset(&mut self, dst: Value, byte: u8, size: u64) -> Inst {
        self.push_void(InstKind::Memset { dst, byte, size })
    }

    pub fn va_start(&mut self, ap: Value) -> Inst {
        self.push_void(InstKind::VaStart { ap })
    }

    /// An inline `asm` (G11); the i32 result exists iff it has labels.
    pub fn asm(&mut self, data: crate::AsmData) -> Option<Value> {
        let ret = (data.labels > 0).then_some(Type::I32);
        self.func.append_inst(self.block, InstKind::Asm(Box::new(data)), ret).1
    }

    // Terminators.

    pub fn ret(&mut self, v: Option<Value>) {
        self.func.set_terminator(self.block, Terminator::Ret(v));
    }

    pub fn ret2(&mut self, a: Value, b: Value) {
        self.func.set_terminator(self.block, Terminator::Ret2(a, b));
    }

    /// Second result of the call that produced `first`.
    pub fn result2(&mut self, first: Value, ty: Type) -> Value {
        self.push(InstKind::Result2(first), ty)
    }

    pub fn br(&mut self, target: Block, args: Vec<Value>) {
        self.func.set_terminator(self.block, Terminator::Br { target, args });
    }

    pub fn condbr(&mut self, cond: Value, then: Block, then_args: Vec<Value>, els: Block, els_args: Vec<Value>) {
        self.func.set_terminator(self.block, Terminator::CondBr { cond, then, then_args, els, els_args });
    }

    pub fn switch(&mut self, value: Value, default: Block, cases: Vec<(i64, Block)>) {
        self.func.set_terminator(self.block, Terminator::Switch { value, default, cases });
    }

    pub fn unreachable(&mut self) {
        self.func.set_terminator(self.block, Terminator::Unreachable);
    }

    pub fn trap(&mut self) {
        self.func.set_terminator(self.block, Terminator::Trap);
    }
}

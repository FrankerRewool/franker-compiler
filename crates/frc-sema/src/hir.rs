//! Typed high-level IR produced by semantic analysis.
//!
//! Every expression carries its C type. Implicit conversions are explicit
//! `Cast` nodes, lvalue-to-rvalue conversion is an explicit `Load`, and
//! array/function decay is an explicit `Decay`.

use crate::types::{BitField, FuncType, QualType, TypeId};
use frc_ast::{BinaryOp, Symbol};
use frc_diagnostics::Span;
pub use frc_lexer::builtins::OverflowOp;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LocalId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GlobalId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FuncId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StringId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LabelId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linkage {
    External,
    Internal,
}

#[derive(Debug, Default)]
pub struct Module {
    pub globals: Vec<Global>,
    pub functions: Vec<Function>,
    /// String literal bytes, without terminating NUL (added at emission).
    pub strings: Vec<Vec<u8>>,
    /// `#pragma weak name = target` for a name the unit does not declare:
    /// a weak alias of `target`.
    pub weak_aliases: Vec<(String, String)>,
}

/// ELF symbol visibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    #[default]
    Default,
    Hidden,
    Protected,
    Internal,
}

/// GNU symbol attributes of a function or file-scope object
/// (docs/COMPAT_AUDIT.md §22), merged over its declarations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SymAttrs {
    pub weak: bool,
    /// Explicit, or from `#pragma GCC visibility`.
    pub visibility: Option<Visibility>,
    pub section: Option<String>,
    pub used: bool,
    /// `alias("target")`: this name is another name of `target`.
    pub alias: Option<String>,
    /// Constructor / destructor priority (65535: the default).
    pub ctor: Option<u16>,
    pub dtor: Option<u16>,
    /// G5 (docs/COMPAT_AUDIT.md §24): `noreturn` / `_Noreturn`.
    pub noreturn: bool,
    pub noinline: bool,
    pub always_inline: bool,
    /// `const` (no memory access) or `pure` (reads only).
    pub effect: Option<Effect>,
    /// `deprecated` / `unavailable`, with the message.
    pub deprecated: Option<String>,
    pub unavailable: Option<String>,
    pub warn_unused_result: bool,
    /// `nonnull`: the 1-based parameters (empty: all pointer parameters).
    pub nonnull: Option<Vec<u32>>,
    /// `format(printf | scanf, m, n)`: kind, format parameter, first
    /// checked argument (0: none, a `va_list`).
    pub format: Option<(FormatKind, u32, u32)>,
    /// `unused` / `maybe_unused`: no unused lint.
    pub unused: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Const,
    Pure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatKind {
    Printf,
    Scanf,
}

impl SymAttrs {
    /// Add the attributes of another declaration of the same symbol.
    pub fn merge(&mut self, other: &SymAttrs) {
        self.weak |= other.weak;
        self.used |= other.used;
        if other.visibility.is_some() {
            self.visibility = other.visibility;
        }
        if other.section.is_some() {
            self.section.clone_from(&other.section);
        }
        if other.alias.is_some() {
            self.alias.clone_from(&other.alias);
        }
        self.ctor = other.ctor.or(self.ctor);
        self.dtor = other.dtor.or(self.dtor);
        self.noreturn |= other.noreturn;
        self.noinline |= other.noinline;
        self.always_inline |= other.always_inline;
        // `const` wins over `pure` in either order (gcc ignores `pure` on
        // a `const` function).
        self.effect = match (self.effect, other.effect) {
            (Some(Effect::Const), _) | (_, Some(Effect::Const)) => Some(Effect::Const),
            (a, b) => b.or(a),
        };
        if other.deprecated.is_some() {
            self.deprecated.clone_from(&other.deprecated);
        }
        if other.unavailable.is_some() {
            self.unavailable.clone_from(&other.unavailable);
        }
        self.warn_unused_result |= other.warn_unused_result;
        if other.nonnull.is_some() {
            self.nonnull.clone_from(&other.nonnull);
        }
        self.format = other.format.or(self.format);
        self.unused |= other.unused;
    }

    pub fn is_empty(&self) -> bool {
        *self == SymAttrs::default()
    }
}

#[derive(Debug)]
pub struct Global {
    pub name: String,
    pub ty: QualType,
    pub linkage: Linkage,
    /// `true` for `extern` declarations without a definition in this unit.
    pub is_extern: bool,
    /// Definition (zero-initialized when `Some(Initializer::Zero)`).
    pub init: Option<Initializer>,
    /// Alignment declared with `aligned(N)` / `_Alignas` (0: the type's).
    pub align: u64,
    /// `_Thread_local` / `__thread`: one instance per thread (G10).
    pub thread_local: bool,
    pub sym: SymAttrs,
    pub span: Span,
    /// G11: another declaration of the same symbol (an `asm` label made two
    /// names one): references to this global are references to that one.
    pub same_as: Option<GlobalId>,
}

#[derive(Debug)]
pub struct Function {
    /// The symbol name: the C name, or the `asm` label (G11).
    pub name: String,
    pub ty: FuncType,
    pub linkage: Linkage,
    /// `None` for declarations without a body in this translation unit.
    pub body: Option<Stmt>,
    pub params: Vec<LocalId>,
    pub locals: Vec<Local>,
    pub label_count: u32,
    /// Labels whose address is taken with `&&label`, in order of first use.
    pub addr_labels: Vec<LabelId>,
    /// What each [`StmtKind::PendingGoto`] of the body stands for, by its
    /// `id` (the cleanups to run, then the jump).
    pub goto_fixups: Vec<(u32, Stmt)>,
    pub sym: SymAttrs,
    pub span: Span,
    /// G11: another declaration of the same symbol (see `Global::same_as`).
    pub same_as: Option<FuncId>,
}

#[derive(Debug, Clone)]
pub struct Local {
    pub name: Symbol,
    /// Source spelling of the name (debug info for later stages).
    pub display_name: String,
    pub ty: QualType,
    /// Alignment declared with `aligned(N)` / `_Alignas` (0: the type's).
    pub align: u64,
    pub span: Span,
}

/// Initializer tree, with byte offsets relative to the object start.
#[derive(Debug, Clone)]
pub enum Initializer {
    Zero,
    /// A scalar value (an rvalue expression of the target type).
    Scalar(Expr),
    /// Raw bytes (string literal into char array), zero-padded to the object.
    Bytes(Vec<u8>),
    /// Subobjects at offsets; uncovered bytes are zero.
    Fields(Vec<FieldInit>),
}

#[derive(Debug, Clone)]
pub struct FieldInit {
    pub offset: u64,
    pub ty: QualType,
    pub init: Initializer,
    /// Set when the subobject is a bit-field (`offset` is its unit).
    pub bit: Option<BitField>,
}

#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: QualType,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CastKind {
    IntToInt,
    IntToFloat,
    FloatToInt,
    FloatToFloat,
    PtrToInt,
    IntToPtr,
    /// Pointer to pointer (no-op), or array-decayed pointer to pointer.
    PtrToPtr,
    /// Any scalar to `_Bool`: `x != 0` (a complex value: either part).
    ToBool,
    /// Discard the value (cast to void).
    ToVoid,
    /// G13: an integer or real floating value to a complex type: the real
    /// part converted, the imaginary part zero (C11 6.3.1.7p1).
    RealToComplex,
    /// A complex value to an integer or real floating type (not `_Bool`,
    /// which is `ToBool`): the real part converted, the imaginary part
    /// discarded (C11 6.3.1.7p2).
    ComplexToReal,
    /// Between two complex types: each part converted.
    ComplexToComplex,
}

/// Scalar class used by arithmetic operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArithClass {
    Signed,
    Unsigned,
    Float,
    /// G13: the result (`Binary`) or the common type (`Cmp`) is complex.
    /// One operand of a `Binary` may be real instead: then it has the
    /// complex type's real type, and the operation is computed on parts as
    /// gcc's C front end does (`x * (a + bi)` is `xa + xbi`, never through
    /// `x + 0i`; `build_binary_op`): for `+`, `-`, `*`, and for `/` with a
    /// real divisor.
    Complex,
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    /// Integer constant; `bits` holds the two's-complement value truncated
    /// to the type width.
    IntConst(u64),
    /// A `float` (exact in the `f64`) or `double` constant.
    FloatConst(f64),
    /// A `long double` constant (x87 80-bit value).
    LongDoubleConst(frc_lexer::literal::F80),
    /// String literal; type is `char[N]`, an lvalue.
    StringLit(StringId),
    /// lvalue: a local variable.
    Local(LocalId),
    /// lvalue: a global variable (incl. hoisted static locals).
    Global(GlobalId),
    /// Function designator (type: function).
    FuncRef(FuncId),
    /// lvalue-to-rvalue conversion.
    Load(Box<Expr>),
    /// lvalue: `*p`.
    Deref(Box<Expr>),
    /// rvalue pointer to an lvalue.
    AddrOf(Box<Expr>),
    /// Array or function designator decaying to a pointer.
    Decay(Box<Expr>),
    /// lvalue: field of a struct/union lvalue.
    Member { base: Box<Expr>, offset: u64, bit: Option<BitField> },
    Unary(UnaryOp, Box<Expr>),
    /// Arithmetic/bitwise binary operation on operands of the result type.
    Binary { op: BinaryOp, class: ArithClass, lhs: Box<Expr>, rhs: Box<Expr> },
    /// Comparison; operands have the same type; result is `int`.
    Cmp { op: BinaryOp, class: ArithClass, lhs: Box<Expr>, rhs: Box<Expr> },
    /// `ptr + idx * elem_size` (idx is a signed/unsigned integer of pointer width).
    PtrAdd { ptr: Box<Expr>, index: Box<Expr>, elem_size: u64, negate: bool },
    /// `(a - b) / elem_size`, result type `long`.
    PtrDiff { lhs: Box<Expr>, rhs: Box<Expr>, elem_size: u64 },
    LogAnd(Box<Expr>, Box<Expr>),
    LogOr(Box<Expr>, Box<Expr>),
    Cast(CastKind, Box<Expr>),
    /// Simple assignment; `value` already has the type of `place`.
    Assign { place: Box<Expr>, value: Box<Expr> },
    /// `place op= rhs`: load place, convert both to `compute_ty`, apply,
    /// convert back, store. Result is the stored value.
    CompoundAssign { op: BinaryOp, place: Box<Expr>, rhs: Box<Expr>, compute_ty: QualType },
    /// `place op= rhs` where place is a pointer and rhs an integer.
    PtrCompoundAssign { place: Box<Expr>, rhs: Box<Expr>, elem_size: u64, negate: bool },
    /// `++x`, `x--`, etc. `elem_size` is 1 for arithmetic, the element size
    /// for pointers. Result is the new (pre) or old (post) value.
    IncDec { place: Box<Expr>, is_inc: bool, is_pre: bool, elem_size: u64 },
    Call { callee: Box<Expr>, args: Vec<Expr>, fn_ty: FuncType },
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Comma(Box<Expr>, Box<Expr>),
    /// lvalue: a block-scope compound literal, (re)initialized each time the
    /// expression is evaluated (C11 6.5.2.5p16).
    CompoundLiteral { local: LocalId, init: Box<Initializer> },
    /// `va_start`: initialize the `va_list` object the operand (a pointer
    /// to `struct __va_list_tag`) points to. Type `void`.
    VaStart(Box<Expr>),
    /// `va_arg`: the next variadic argument, of the expression's type, from
    /// the `va_list` the operand points to (a struct: its address).
    VaArg(Box<Expr>),
    /// GNU statement expression (docs/COMPAT_AUDIT.md G6): run `body`, then
    /// evaluate `value` (its type is the expression's; `None`: `void`). An
    /// rvalue. Locals declared in `body` belong to the function.
    StmtExpr { body: Box<Stmt>, value: Option<Box<Expr>> },
    /// A GNU builtin that has no C equivalent (docs/COMPAT_AUDIT.md G7); the
    /// arguments are already converted to the types the builtin takes.
    Builtin { op: BuiltinOp, args: Vec<Expr> },
    /// `__builtin_add_overflow(a, b, &r)` and the like: the exact result of
    /// `lhs op rhs` (operands of their own integer types, no promotions) is
    /// stored converted to `result` through `dest` (a pointer to it; none for
    /// the `_p` forms) and the value is whether that changed it (type
    /// `_Bool`).
    /// A GNU atomic builtin (docs/COMPAT_AUDIT.md G9) on the `size`-byte
    /// object `args[0]` points to (1, 2, 4 or 8 bytes; `pointer`: the object
    /// is a pointer, the operation works on its 64 bits). The other
    /// arguments, by `op`: `Load` `[]` / generic `[ret *]`; `Store` `[value]`
    /// / `[value *]`; `Exchange` `[value]` / `[value *, ret *]`;
    /// `CompareExchange` `[expected *, desired]` / `[expected *, desired *]`;
    /// `FetchOp`, `OpFetch` `[value]`; `ValCas`, `BoolCas` `[old, new]`;
    /// `TestAndSet`, `Clear` `[]` (a byte); `Fence` has no object.
    Atomic { op: AtomicOp, args: Vec<Expr>, order: MemOrder, failure: MemOrder, size: u8, pointer: bool },
    Overflow { op: OverflowOp, lhs: Box<Expr>, rhs: Box<Expr>, dest: Option<Box<Expr>>, result: TypeId },
    /// G13: the complex value with these parts (rvalues of the complex
    /// type's real type): an imaginary constant (`2.0i` is `(0.0, 2.0)`),
    /// `__builtin_complex(re, im)`. The real part is evaluated first.
    MakeComplex(Box<Expr>, Box<Expr>),
}

pub use frc_lexer::builtins::AtomicArith;

/// Memory order of an atomic operation (`__ATOMIC_CONSUME` is `Acquire`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemOrder {
    Relaxed,
    Acquire,
    Release,
    AcqRel,
    SeqCst,
}

/// The operation of an [`ExprKind::Atomic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtomicOp {
    /// The value (or, `generic`, stored through a pointer).
    Load { generic: bool },
    Store { generic: bool },
    /// The old value.
    Exchange { generic: bool },
    /// Whether it succeeded (`_Bool`); on failure the current value is
    /// written to `*expected`.
    CompareExchange { generic: bool },
    /// The old value / the new value.
    FetchOp(AtomicArith),
    OpFetch(AtomicArith),
    /// `__sync_val_compare_and_swap` (old value) / `bool_` (`_Bool`).
    ValCas,
    BoolCas,
    /// Set the byte to 1; whether it was set before (`_Bool`).
    TestAndSet,
    /// Store 0 to the byte.
    Clear,
    /// `__atomic_thread_fence` / `__atomic_signal_fence` (`signal`).
    Fence { signal: bool },
}

/// Builtins that [`ExprKind::Builtin`] stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinOp {
    /// `__builtin_unreachable()`: control never gets here.
    Unreachable,
    /// `__builtin_trap()`: abnormal termination (`ud2`).
    Trap,
    /// One unsigned operand of 32 or 64 bits (the expression is an `int`):
    /// leading and trailing zero bits (the width for zero), one bits, and
    /// the parity of the one bits.
    Clz,
    Ctz,
    Popcount,
    Parity,
    /// One signed operand (`int`, `long`, `long long`): `ffs` (the index of
    /// the least significant one bit, one-based; 0 for 0) and `clrsb`
    /// (redundant sign bits).
    Ffs,
    Clrsb,
    /// One unsigned operand of 16, 32 or 64 bits, bytes reversed (the
    /// expression has the operand's type).
    Bswap,
    /// `__builtin_frame_address(level)` / `__builtin_return_address(level)`:
    /// of the function that many frames up (`void *`).
    FrameAddress(u32),
    ReturnAddress(u32),
    /// `__builtin_alloca(size)`: `size` (a `size_t` operand) bytes of the
    /// frame, aligned to this many bytes (16 for plain `alloca`); freed when
    /// the function returns.
    Alloca(u32),
}

/// The value of `&&label` (GNU labels as values): a nonzero integer of the
/// pointer's width that identifies the label inside its function. No
/// backend can name a block's address (Cranelift has no such thing), so a
/// computed `goto` is a `switch` over the labels whose address is taken.
/// The values are consecutive multiples of 16, so a difference of two
/// label addresses and an offset added to one behave as they do with real
/// addresses.
pub const LABEL_ADDR_BASE: u64 = 0x4000;

pub fn label_address(l: LabelId) -> u64 {
    LABEL_ADDR_BASE + 16 * u64::from(l.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    /// Bitwise complement; of a complex value, GNU's conjugate (`~z`).
    BitNot,
    /// Logical not; result is int 0/1.
    Not,
}

#[derive(Debug, Clone)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum StmtKind {
    Expr(Expr),
    Block(Vec<Stmt>),
    /// Initialize a local at declaration time.
    LocalInit { local: LocalId, init: Initializer },
    If { cond: Expr, then: Box<Stmt>, els: Option<Box<Stmt>> },
    While { cond: Expr, body: Box<Stmt> },
    DoWhile { body: Box<Stmt>, cond: Expr },
    For { init: Option<Box<Stmt>>, cond: Option<Expr>, step: Option<Expr>, body: Box<Stmt> },
    /// `cond` is an integer rvalue; `cases` map values to labels inside
    /// `body`; GNU `case lo ... hi:` are the inclusive `ranges`.
    Switch { cond: Expr, cases: Vec<(i64, LabelId)>, ranges: Vec<(i64, i64, LabelId)>, default: Option<LabelId>, body: Box<Stmt> },
    Label(LabelId),
    Goto(LabelId),
    /// GNU computed goto `goto *target;`: `target` is a `void *` made of
    /// [`label_address`] values; the function's `addr_labels` are the
    /// possible destinations.
    GotoIndirect(Expr),
    Return(Option<Expr>),
    Break,
    Continue,
    Nop,
    /// A `goto` before sema knows its label's scope (a forward `goto`, or
    /// one leaving the scope of `cleanup` variables): when the function is
    /// complete, [`Function::goto_fixups`] holds the calls and the `Goto`
    /// it stands for (irgen lowers that). It is in a table, not in the
    /// tree, because a statement expression can hold statements inside
    /// any expression.
    PendingGoto { label: LabelId, id: u32 },
    /// GNU `asm` statement (docs/COMPAT_AUDIT.md G11).
    Asm(Box<AsmStmt>),
}

/// A GNU `asm` statement after analysis (docs/COMPAT_AUDIT.md G11). The
/// operands are numbered as in gcc: the outputs, the inputs written, the
/// inputs that `+` outputs add (in the order of those outputs), then the
/// labels.
#[derive(Debug, Clone)]
pub struct AsmStmt {
    /// Extended `asm`: `%%`, `%=` and `%` + optional modifier letter +
    /// operand number only (names resolved, `{AT&T|Intel}` alternatives
    /// reduced to AT&T, `%{` `%|` `%}` to the plain characters). Basic
    /// `asm`: the text as written.
    pub template: String,
    pub basic: bool,
    pub volatile: bool,
    pub outputs: Vec<AsmOutput>,
    pub inputs: Vec<AsmInput>,
    pub clobbers: AsmClobbers,
    pub labels: Vec<LabelId>,
}

#[derive(Debug, Clone)]
pub struct AsmOutput {
    /// The lvalue written (its type is the operand's).
    pub place: Expr,
    /// `Gpr`, `Xmm`, `Mem` or `Flag`.
    pub kind: AsmKind,
    /// `&`: the register is written before the inputs are all read.
    pub early_clobber: bool,
}

#[derive(Debug, Clone)]
pub struct AsmInput {
    /// The value (an rvalue) of a register or tied operand; the object (an
    /// lvalue) of a memory operand; `None` for an immediate, for the input
    /// a `+` memory output adds and for one tied to a memory output (the
    /// same memory: sema checks that it names the output's object).
    pub value: Option<Expr>,
    /// `Gpr`, `Xmm`, `Mem`, `Imm` or `Tied`.
    pub kind: AsmKind,
}

/// Where an operand is, as its constraint and operand allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsmKind {
    /// A general-purpose register from this set (bit n: the register with
    /// encoding n, `rax` = 0 … `r15` = 15).
    Gpr(u16),
    /// An SSE register from this set (bit n: `xmmN`).
    Xmm(u16),
    /// Memory (`(%reg)`).
    Mem,
    /// An integer constant, sign-extended from the operand's size (as gcc
    /// prints it).
    Imm(i64),
    /// A flag output `=@cc<cond>`: the condition (x86 `cc` encoding, as in
    /// `setcc`); the output gets 1 or 0.
    Flag(u8),
    /// The same place as output N.
    Tied(u32),
}

/// What an `asm` statement clobbers besides its outputs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AsmClobbers {
    pub gpr: u16,
    pub xmm: u16,
    pub memory: bool,
    pub cc: bool,
}

impl Expr {
    pub fn type_id(&self) -> TypeId {
        self.ty.ty
    }

    /// Bit-field information if this is a bit-field lvalue (or the load of
    /// one).
    pub fn bitfield(&self) -> Option<BitField> {
        match &self.kind {
            ExprKind::Member { bit, .. } => *bit,
            ExprKind::Load(inner) => inner.bitfield(),
            _ => None,
        }
    }

    /// Does this expression denote an object (lvalue)?
    pub fn is_lvalue(&self) -> bool {
        match &self.kind {
            ExprKind::Local(_) | ExprKind::Global(_) | ExprKind::Deref(_) | ExprKind::StringLit(_) | ExprKind::CompoundLiteral { .. } => true,
            // `s.x` is an lvalue iff `s` is (C11 6.5.2.3p3); a member of a
            // function result or of an assignment/conditional value is not.
            ExprKind::Member { base, .. } => base.is_lvalue(),
            _ => false,
        }
    }
}

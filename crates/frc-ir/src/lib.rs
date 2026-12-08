//! Franker IR (FIR).
//!
//! FIR is a typed SSA IR with basic blocks and block parameters (instead of
//! phi nodes). Values are scalars: integers of 1/8/16/32/64 bits, floats of
//! 32/64 bits and the x87 80-bit type `f80`, and pointers. Aggregates exist only in memory (stack slots and
//! globals). Signedness is a property of instructions, not of types.
//!
//! The textual form printed by [`printer`] is the format of `frcc emit-ir`.

pub mod asm;
pub mod cfg;
pub mod function;
pub mod module;
pub mod parser;
pub mod printer;

pub use function::{ArgExt, Block, BlockData, Function, InsBuilder, Inst, InstData, InstKind, Linkage, SigRef, Signature, SourceLoc, StackSlot, StackSlotData, SymAttrs, Terminator, Value, ValueData, ValueDef, Visibility, InlineHint, CallEffect};
pub use asm::{AsmClobbers, AsmData, AsmOperand, AsmOperandKind, AsmReg};
pub use frc_float::F80;
pub use module::{Alias, Global, GlobalInit, GlobalRef, FuncRef, Module, Reloc, RelocTarget, DEFAULT_PRIORITY};

/// Lane type of a vector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
}

impl Lane {
    /// The scalar type of one lane.
    pub fn scalar(self) -> Type {
        match self {
            Lane::I8 => Type::I8,
            Lane::I16 => Type::I16,
            Lane::I32 => Type::I32,
            Lane::I64 => Type::I64,
            Lane::F32 => Type::F32,
            Lane::F64 => Type::F64,
        }
    }

    fn of(t: Type) -> Option<Lane> {
        Some(match t {
            Type::I8 => Lane::I8,
            Type::I16 => Lane::I16,
            Type::I32 => Lane::I32,
            Type::I64 => Lane::I64,
            Type::F32 => Lane::F32,
            Type::F64 => Lane::F64,
            _ => return None,
        })
    }
}

/// Value type: a scalar, or a vector (made only by the vectorizer).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Type {
    I1,
    I8,
    I16,
    I32,
    I64,
    F32,
    F64,
    /// x87 80-bit extended precision (C `long double` on x86-64 SysV):
    /// 16 bytes in memory, of which a store writes the low 10 (the other 6
    /// are unspecified). Arithmetic, comparisons and conversions follow the
    /// x87 unit (`frc_float::F80`); see `docs/FIR.md`. Code generation does
    /// not implement it yet.
    F80,
    Ptr,
    /// A vector of 128 or 256 bits: lane type and number of lanes. Lane-wise
    /// arithmetic, loads and stores (no alignment required), `splat`,
    /// `reduce`, lane conversions (`widen`, `narrow`, casts of equal lane
    /// width) and compares; see `docs/FIR.md`.
    Vector(Lane, u8),
}

impl Type {
    pub const I8X16: Type = Type::Vector(Lane::I8, 16);
    pub const I16X8: Type = Type::Vector(Lane::I16, 8);
    pub const I32X4: Type = Type::Vector(Lane::I32, 4);
    pub const I64X2: Type = Type::Vector(Lane::I64, 2);
    pub const F32X4: Type = Type::Vector(Lane::F32, 4);
    pub const F64X2: Type = Type::Vector(Lane::F64, 2);
    pub const I8X32: Type = Type::Vector(Lane::I8, 32);
    pub const I16X16: Type = Type::Vector(Lane::I16, 16);
    pub const I32X8: Type = Type::Vector(Lane::I32, 8);
    pub const I64X4: Type = Type::Vector(Lane::I64, 4);
    pub const F32X8: Type = Type::Vector(Lane::F32, 8);
    pub const F64X4: Type = Type::Vector(Lane::F64, 4);

    /// Every vector type FIR has (128 and 256 bits).
    pub const VECTORS: [Type; 12] = [Type::I8X16, Type::I16X8, Type::I32X4, Type::I64X2, Type::F32X4, Type::F64X2, Type::I8X32, Type::I16X16, Type::I32X8, Type::I64X4, Type::F32X8, Type::F64X4];

    /// `v` as the operand of an `iconst` of this type: cut to the type's
    /// width and sign-extended to 64 bits (`i1`: 0 or 1; `i64` and `ptr`
    /// unchanged). Constants are kept in this one form, so that equal
    /// values have equal operands and an identity such as `and x, -1`
    /// matches at every width (`docs/FIR.md`; the verifier rejects any
    /// other form).
    pub fn canonical_int(self, v: i64) -> i64 {
        match self {
            Type::I1 => v & 1,
            Type::I8 => i64::from(v as i8),
            Type::I16 => i64::from(v as i16),
            Type::I32 => i64::from(v as i32),
            _ => v,
        }
    }

    pub fn bits(self) -> u32 {
        match self {
            Type::I1 => 1,
            Type::I8 => 8,
            Type::I16 => 16,
            Type::I32 | Type::F32 => 32,
            Type::I64 | Type::F64 | Type::Ptr => 64,
            Type::F80 => 80,
            Type::Vector(l, n) => l.scalar().bits() * u32::from(n),
        }
    }

    /// Size in bytes when stored in memory.
    pub fn bytes(self) -> u64 {
        match self {
            Type::I1 | Type::I8 => 1,
            Type::I16 => 2,
            Type::I32 | Type::F32 => 4,
            Type::I64 | Type::F64 | Type::Ptr => 8,
            Type::F80 => 16,
            Type::Vector(..) => u64::from(self.bits() / 8),
        }
    }

    pub fn is_int(self) -> bool {
        matches!(self, Type::I1 | Type::I8 | Type::I16 | Type::I32 | Type::I64)
    }

    pub fn is_float(self) -> bool {
        matches!(self, Type::F32 | Type::F64 | Type::F80)
    }

    pub fn is_ptr(self) -> bool {
        self == Type::Ptr
    }

    pub fn is_vector(self) -> bool {
        matches!(self, Type::Vector(..))
    }

    /// The lane type of a vector type (`None` for scalars).
    pub fn lane(self) -> Option<Type> {
        match self {
            Type::Vector(l, _) => Some(l.scalar()),
            _ => None,
        }
    }

    /// Number of lanes (1 for scalars).
    pub fn lanes(self) -> u32 {
        match self {
            Type::Vector(_, n) => u32::from(n),
            _ => 1,
        }
    }

    /// The 128-bit vector of lanes of this scalar type, if there is one.
    pub fn vector_of(self) -> Option<Type> {
        self.vector_of_bits(128)
    }

    /// The vector of `bits` (128 or 256) of lanes of this scalar type.
    pub fn vector_of_bits(self, bits: u32) -> Option<Type> {
        let l = Lane::of(self)?;
        let n = bits / self.bits();
        matches!(bits, 128 | 256).then(|| Type::Vector(l, n as u8))
    }

    /// A vector type with the same number of lanes as this one, of lanes
    /// of type `lane` (`None` when that is not a 128/256-bit vector).
    pub fn with_lane(self, lane: Type) -> Option<Type> {
        let v = Type::Vector(Lane::of(lane)?, u8::try_from(self.lanes()).ok()?);
        Type::VECTORS.contains(&v).then_some(v)
    }

    pub fn name(self) -> &'static str {
        match self {
            Type::I1 => "i1",
            Type::I8 => "i8",
            Type::I16 => "i16",
            Type::I32 => "i32",
            Type::I64 => "i64",
            Type::F32 => "f32",
            Type::F64 => "f64",
            Type::F80 => "f80",
            Type::Ptr => "ptr",
            Type::I8X16 => "i8x16",
            Type::I16X8 => "i16x8",
            Type::I32X4 => "i32x4",
            Type::I64X2 => "i64x2",
            Type::F32X4 => "f32x4",
            Type::F64X2 => "f64x2",
            Type::I8X32 => "i8x32",
            Type::I16X16 => "i16x16",
            Type::I32X8 => "i32x8",
            Type::I64X4 => "i64x4",
            Type::F32X8 => "f32x8",
            Type::F64X4 => "f64x4",
            Type::Vector(..) => "<bad vector>",
        }
    }

    /// Integer type of the given bit width.
    pub fn int_of_bits(bits: u32) -> Option<Type> {
        Some(match bits {
            1 => Type::I1,
            8 => Type::I8,
            16 => Type::I16,
            32 => Type::I32,
            64 => Type::I64,
            _ => return None,
        })
    }
}

/// Integer binary operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntBinOp {
    Add,
    Sub,
    Mul,
    Sdiv,
    Udiv,
    Srem,
    Urem,
    And,
    Or,
    Xor,
    Shl,
    Sshr,
    Ushr,
    /// Rotations of `i8`–`i64` scalars by the second operand taken modulo
    /// the width (every count is defined, 0 gives the operand); made by
    /// `instcombine` from C's shift-and-or idioms (audit R1).
    Rotl,
    Rotr,
    /// The high 64 bits of the unsigned 128-bit product of two `i64`
    /// scalars (only `i64`); made by irgen for `__int128` multiplication
    /// (audit R3a). The low half is `mul` of the same operands.
    Umulhi,
    /// Unsigned saturating subtraction `a > b ? a - b : 0`, lane-wise; only
    /// on vectors of i8 or i16 lanes (`psubusb`, `psubusw`).
    UsubSat,
}

impl IntBinOp {
    pub fn name(self) -> &'static str {
        match self {
            IntBinOp::Add => "add",
            IntBinOp::Sub => "sub",
            IntBinOp::Mul => "mul",
            IntBinOp::Sdiv => "sdiv",
            IntBinOp::Udiv => "udiv",
            IntBinOp::Srem => "srem",
            IntBinOp::Urem => "urem",
            IntBinOp::And => "and",
            IntBinOp::Or => "or",
            IntBinOp::Xor => "xor",
            IntBinOp::Shl => "shl",
            IntBinOp::Sshr => "sshr",
            IntBinOp::Ushr => "ushr",
            IntBinOp::Rotl => "rotl",
            IntBinOp::Rotr => "rotr",
            IntBinOp::Umulhi => "umulhi",
            IntBinOp::UsubSat => "usub_sat",
        }
    }

    pub fn is_commutative(self) -> bool {
        matches!(self, IntBinOp::Add | IntBinOp::Mul | IntBinOp::Umulhi | IntBinOp::And | IntBinOp::Or | IntBinOp::Xor)
    }

    /// Can trap (division by zero / overflow).
    pub fn can_trap(self) -> bool {
        matches!(self, IntBinOp::Sdiv | IntBinOp::Udiv | IntBinOp::Srem | IntBinOp::Urem)
    }
}

/// Integer unary operations on `i8`, `i16`, `i32` and `i64` (`bswap`: only
/// 16, 32 and 64 bits); the result has the type of the operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntUnOp {
    /// Number of leading zero bits; the width of the type for zero.
    Clz,
    /// Number of trailing zero bits; the width of the type for zero.
    Ctz,
    /// Number of one bits.
    Popcnt,
    /// The bytes in reverse order.
    Bswap,
}

impl IntUnOp {
    pub fn name(self) -> &'static str {
        match self {
            IntUnOp::Clz => "clz",
            IntUnOp::Ctz => "ctz",
            IntUnOp::Popcnt => "popcnt",
            IntUnOp::Bswap => "bswap",
        }
    }

    /// The operation on the low `bits` bits of `x` (the other bits of the
    /// 64-bit pattern are ignored), as an unsigned `bits`-bit number.
    pub fn eval(self, x: u64, bits: u32) -> u64 {
        let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
        let x = x & mask;
        match self {
            IntUnOp::Clz => u64::from(x.leading_zeros()) - u64::from(64 - bits),
            IntUnOp::Ctz => u64::from(x.trailing_zeros().min(bits)),
            IntUnOp::Popcnt => u64::from(x.count_ones()),
            IntUnOp::Bswap => x.swap_bytes() >> (64 - bits),
        }
    }
}

/// Memory order of an atomic operation (C11 `memory_order`, gcc's
/// `__ATOMIC_*`; `consume` is treated as `acquire`, as gcc does).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AtomicOrder {
    Relaxed,
    Acquire,
    Release,
    AcqRel,
    SeqCst,
}

impl AtomicOrder {
    pub fn name(self) -> &'static str {
        match self {
            AtomicOrder::Relaxed => "relaxed",
            AtomicOrder::Acquire => "acquire",
            AtomicOrder::Release => "release",
            AtomicOrder::AcqRel => "acq_rel",
            AtomicOrder::SeqCst => "seq_cst",
        }
    }

    pub fn from_name(s: &str) -> Option<AtomicOrder> {
        Some(match s {
            "relaxed" => AtomicOrder::Relaxed,
            "acquire" => AtomicOrder::Acquire,
            "release" => AtomicOrder::Release,
            "acq_rel" => AtomicOrder::AcqRel,
            "seq_cst" => AtomicOrder::SeqCst,
            _ => return None,
        })
    }
}

/// The operation of an atomic read-modify-write (the result is the old
/// value; `nand` stores `!(old & value)`, `xchg` stores `value`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AtomicRmwOp {
    Add,
    Sub,
    And,
    Or,
    Xor,
    Nand,
    Xchg,
}

impl AtomicRmwOp {
    pub fn name(self) -> &'static str {
        match self {
            AtomicRmwOp::Add => "add",
            AtomicRmwOp::Sub => "sub",
            AtomicRmwOp::And => "and",
            AtomicRmwOp::Or => "or",
            AtomicRmwOp::Xor => "xor",
            AtomicRmwOp::Nand => "nand",
            AtomicRmwOp::Xchg => "xchg",
        }
    }

    pub fn from_name(s: &str) -> Option<AtomicRmwOp> {
        Some(match s {
            "add" => AtomicRmwOp::Add,
            "sub" => AtomicRmwOp::Sub,
            "and" => AtomicRmwOp::And,
            "or" => AtomicRmwOp::Or,
            "xor" => AtomicRmwOp::Xor,
            "nand" => AtomicRmwOp::Nand,
            "xchg" => AtomicRmwOp::Xchg,
            _ => return None,
        })
    }

    /// The value stored, from the old one and the operand (wrapping).
    pub fn apply(self, old: u64, v: u64) -> u64 {
        match self {
            AtomicRmwOp::Add => old.wrapping_add(v),
            AtomicRmwOp::Sub => old.wrapping_sub(v),
            AtomicRmwOp::And => old & v,
            AtomicRmwOp::Or => old | v,
            AtomicRmwOp::Xor => old ^ v,
            AtomicRmwOp::Nand => !(old & v),
            AtomicRmwOp::Xchg => v,
        }
    }
}

/// Floating-point binary operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatBinOp {
    Fadd,
    Fsub,
    Fmul,
    Fdiv,
}

impl FloatBinOp {
    pub fn name(self) -> &'static str {
        match self {
            FloatBinOp::Fadd => "fadd",
            FloatBinOp::Fsub => "fsub",
            FloatBinOp::Fmul => "fmul",
            FloatBinOp::Fdiv => "fdiv",
        }
    }
}

/// Integer comparison conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntCC {
    Eq,
    Ne,
    Slt,
    Sle,
    Sgt,
    Sge,
    Ult,
    Ule,
    Ugt,
    Uge,
}

impl IntCC {
    pub fn name(self) -> &'static str {
        match self {
            IntCC::Eq => "eq",
            IntCC::Ne => "ne",
            IntCC::Slt => "slt",
            IntCC::Sle => "sle",
            IntCC::Sgt => "sgt",
            IntCC::Sge => "sge",
            IntCC::Ult => "ult",
            IntCC::Ule => "ule",
            IntCC::Ugt => "ugt",
            IntCC::Uge => "uge",
        }
    }

    pub fn evaluate(self, a: i64, b: i64) -> bool {
        match self {
            IntCC::Eq => a == b,
            IntCC::Ne => a != b,
            IntCC::Slt => a < b,
            IntCC::Sle => a <= b,
            IntCC::Sgt => a > b,
            IntCC::Sge => a >= b,
            IntCC::Ult => (a as u64) < (b as u64),
            IntCC::Ule => (a as u64) <= (b as u64),
            IntCC::Ugt => (a as u64) > (b as u64),
            IntCC::Uge => (a as u64) >= (b as u64),
        }
    }
}

/// Floating-point comparison conditions (ordered unless noted).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatCC {
    /// Ordered and equal.
    Eq,
    /// Unordered or not equal.
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl FloatCC {
    pub fn name(self) -> &'static str {
        match self {
            FloatCC::Eq => "eq",
            FloatCC::Ne => "ne",
            FloatCC::Lt => "lt",
            FloatCC::Le => "le",
            FloatCC::Gt => "gt",
            FloatCC::Ge => "ge",
        }
    }

    /// The condition for operands whose order is `o` (`None`: unordered,
    /// a NaN is involved).
    pub fn holds(self, o: Option<std::cmp::Ordering>) -> bool {
        use std::cmp::Ordering::{Equal, Greater, Less};
        match self {
            FloatCC::Eq => o == Some(Equal),
            FloatCC::Ne => o != Some(Equal),
            FloatCC::Lt => o == Some(Less),
            FloatCC::Le => matches!(o, Some(Less | Equal)),
            FloatCC::Gt => o == Some(Greater),
            FloatCC::Ge => matches!(o, Some(Greater | Equal)),
        }
    }

    pub fn evaluate(self, a: f64, b: f64) -> bool {
        match self {
            FloatCC::Eq => a == b,
            FloatCC::Ne => a != b,
            FloatCC::Lt => a < b,
            FloatCC::Le => a <= b,
            FloatCC::Gt => a > b,
            FloatCC::Ge => a >= b,
        }
    }
}

/// Conversions between scalar types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CastOp {
    /// Integer sign-extension to a wider integer.
    Sext,
    /// Integer zero-extension to a wider integer.
    Zext,
    /// Integer truncation to a narrower integer.
    Trunc,
    /// Signed integer to float.
    Sitofp,
    /// Unsigned integer to float.
    Uitofp,
    /// Float to signed integer (truncating; saturates on overflow).
    Fptosi,
    /// Float to unsigned integer (truncating; saturates on overflow).
    Fptoui,
    /// To a wider float type: f32 → f64, f32/f64 → f80 (exact).
    Fpromote,
    /// To a narrower float type: f64 → f32, f80 → f64/f32 (rounded to
    /// nearest even).
    Fdemote,
    /// i64 → ptr.
    IntToPtr,
    /// ptr → i64.
    PtrToInt,
}

impl CastOp {
    pub fn name(self) -> &'static str {
        match self {
            CastOp::Sext => "sext",
            CastOp::Zext => "zext",
            CastOp::Trunc => "trunc",
            CastOp::Sitofp => "sitofp",
            CastOp::Uitofp => "uitofp",
            CastOp::Fptosi => "fptosi",
            CastOp::Fptoui => "fptoui",
            CastOp::Fpromote => "fpromote",
            CastOp::Fdemote => "fdemote",
            CastOp::IntToPtr => "inttoptr",
            CastOp::PtrToInt => "ptrtoint",
        }
    }
}

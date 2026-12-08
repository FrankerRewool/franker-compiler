//! The C type system: interned types, qualifiers, layout (x86-64 SysV).

use frc_ast::{Symbol, TypeQualifiers};
use std::collections::HashMap;

/// Interned, unqualified type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeId(pub u32);

/// Struct or union definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RecordId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntKind {
    Bool,
    Char,
    SChar,
    UChar,
    Short,
    UShort,
    Int,
    UInt,
    Long,
    ULong,
    LongLong,
    ULongLong,
    /// GNU `__int128` / `unsigned __int128` (docs/COMPAT_AUDIT.md G8):
    /// 16 bytes, aligned to 16.
    Int128,
    UInt128,
}

impl IntKind {
    pub fn size(self) -> u64 {
        match self {
            IntKind::Bool | IntKind::Char | IntKind::SChar | IntKind::UChar => 1,
            IntKind::Short | IntKind::UShort => 2,
            IntKind::Int | IntKind::UInt => 4,
            IntKind::Long | IntKind::ULong | IntKind::LongLong | IntKind::ULongLong => 8,
            IntKind::Int128 | IntKind::UInt128 => 16,
        }
    }

    pub fn bits(self) -> u32 {
        (self.size() * 8) as u32
    }

    /// `__int128` or `unsigned __int128`: wider than a register (a value of
    /// it is two eightbytes in memory for irgen and the calling convention).
    pub fn is_wide(self) -> bool {
        matches!(self, IntKind::Int128 | IntKind::UInt128)
    }

    /// Plain `char` is signed on x86-64 Linux.
    pub fn is_signed(self) -> bool {
        matches!(self, IntKind::Char | IntKind::SChar | IntKind::Short | IntKind::Int | IntKind::Long | IntKind::LongLong | IntKind::Int128)
    }

    /// Integer conversion rank (C11 6.3.1.1).
    pub fn rank(self) -> u8 {
        match self {
            IntKind::Bool => 0,
            IntKind::Char | IntKind::SChar | IntKind::UChar => 1,
            IntKind::Short | IntKind::UShort => 2,
            IntKind::Int | IntKind::UInt => 3,
            IntKind::Long | IntKind::ULong => 4,
            IntKind::LongLong | IntKind::ULongLong => 5,
            IntKind::Int128 | IntKind::UInt128 => 6,
        }
    }

    pub fn to_unsigned(self) -> IntKind {
        match self {
            IntKind::Char | IntKind::SChar => IntKind::UChar,
            IntKind::Short => IntKind::UShort,
            IntKind::Int => IntKind::UInt,
            IntKind::Long => IntKind::ULong,
            IntKind::LongLong => IntKind::ULongLong,
            IntKind::Int128 => IntKind::UInt128,
            k => k,
        }
    }

    pub fn max_value(self) -> u128 {
        if self.is_signed() {
            (1u128 << (self.bits() - 1)) - 1
        } else if self == IntKind::Bool {
            1
        } else {
            u128::MAX >> (128 - self.bits())
        }
    }

    pub fn min_value(self) -> i128 {
        if self.is_signed() {
            // (Not `-(1 << (bits - 1))`: that overflows for 128 bits.)
            i128::MIN >> (128 - self.bits())
        } else {
            0
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            IntKind::Bool => "_Bool",
            IntKind::Char => "char",
            IntKind::SChar => "signed char",
            IntKind::UChar => "unsigned char",
            IntKind::Short => "short",
            IntKind::UShort => "unsigned short",
            IntKind::Int => "int",
            IntKind::UInt => "unsigned int",
            IntKind::Long => "long",
            IntKind::ULong => "unsigned long",
            IntKind::LongLong => "long long",
            IntKind::ULongLong => "unsigned long long",
            IntKind::Int128 => "__int128",
            IntKind::UInt128 => "unsigned __int128",
        }
    }

    /// Truncate/extend `v` to this type's range (two's complement wrap).
    /// The 128-bit types keep the bit pattern: an `unsigned __int128` of
    /// 2^127 or more is a negative `i128` (see [`IntKind::is_wide`]).
    pub fn wrap(self, v: i128) -> i128 {
        if self == IntKind::Bool {
            return i128::from(v != 0);
        }
        if self.bits() == 128 {
            return v;
        }
        let bits = self.bits();
        let mask: u128 = if bits == 64 { u128::from(u64::MAX) } else { (1u128 << bits) - 1 };
        let u = (v as u128) & mask;
        if self.is_signed() && (u >> (bits - 1)) & 1 == 1 {
            (u as i128) - (1i128 << bits)
        } else {
            u as i128
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatKind {
    Float,
    Double,
    LongDouble,
}

impl FloatKind {
    pub fn size(self) -> u64 {
        match self {
            FloatKind::Float => 4,
            FloatKind::Double => 8,
            FloatKind::LongDouble => 16,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            FloatKind::Float => "float",
            FloatKind::Double => "double",
            FloatKind::LongDouble => "long double",
        }
    }
}

/// Qualified type: an interned type plus qualifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QualType {
    pub ty: TypeId,
    pub quals: Quals,
}

/// Type qualifiers relevant to semantics (`restrict` accepted, ignored).
/// `_Atomic` (G9): every access to the object is a sequentially consistent
/// atomic operation (irgen).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Quals {
    pub is_const: bool,
    pub is_volatile: bool,
    pub is_atomic: bool,
}

impl Quals {
    pub const NONE: Quals = Quals { is_const: false, is_volatile: false, is_atomic: false };

    pub fn from_ast(q: TypeQualifiers) -> Quals {
        Quals { is_const: q.is_const, is_volatile: q.is_volatile, is_atomic: q.is_atomic }
    }

    pub fn union(self, o: Quals) -> Quals {
        Quals { is_const: self.is_const || o.is_const, is_volatile: self.is_volatile || o.is_volatile, is_atomic: self.is_atomic || o.is_atomic }
    }

    /// `self` has at least the qualifiers of `o`.
    pub fn includes(self, o: Quals) -> bool {
        (self.is_const || !o.is_const) && (self.is_volatile || !o.is_volatile) && (self.is_atomic || !o.is_atomic)
    }
}

impl QualType {
    pub const fn new(ty: TypeId) -> QualType {
        QualType { ty, quals: Quals::NONE }
    }

    pub fn with_quals(self, quals: Quals) -> QualType {
        QualType { ty: self.ty, quals: self.quals.union(quals) }
    }

    pub fn unqualified(self) -> QualType {
        QualType::new(self.ty)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FuncType {
    pub ret: QualType,
    pub params: Vec<QualType>,
    pub variadic: bool,
    /// `false` for `int f()` (unspecified parameters).
    pub has_prototype: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TypeKind {
    Void,
    Int(IntKind),
    Float(FloatKind),
    Pointer(QualType),
    /// Element type and length; `None` is an incomplete array type.
    Array(QualType, Option<u64>),
    Function(FuncType),
    Record(RecordId),
    /// `_Complex float`, `_Complex double`, `_Complex long double` (G13,
    /// `docs/COMPAT_AUDIT.md` §38): the real part, then the imaginary part,
    /// each laid out as the real type (C11 6.2.5p13).
    Complex(FloatKind),
}

#[derive(Debug, Clone)]
pub struct Field {
    /// `None` for an anonymous struct/union member (C11 6.7.2.1p13).
    pub name: Option<Symbol>,
    pub ty: QualType,
    /// Byte offset of the member, or of the bit-field's storage unit.
    pub offset: u64,
    pub bit: Option<BitField>,
}

/// Placement of a bit-field inside its storage unit: a naturally aligned
/// object of the declared type at the field's `offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BitField {
    pub width: u32,
    /// Bit position of the least significant bit within the unit.
    pub shift: u32,
    pub signed: bool,
    /// Bytes of the unit read and written to access it (1, 2, 4 or 8), at
    /// the field's offset: the type's size, except in packed records,
    /// where it is the smallest window inside the record holding the bits
    /// (docs/COMPAT_AUDIT.md §20).
    pub unit: u32,
}

/// GNU attributes of a member (`packed`, `aligned(N)` or `_Alignas(N)`).
#[derive(Debug, Clone, Copy, Default)]
pub struct FieldAttrs {
    pub packed: bool,
    pub align: Option<u64>,
}

/// Layout options of a record: its own `packed` / `aligned(N)` and the
/// `#pragma pack` value in effect where it is defined.
#[derive(Debug, Clone, Copy, Default)]
pub struct RecordOpts {
    pub packed: bool,
    pub align: Option<u64>,
    pub pack: Option<u64>,
}

/// A member as declared, input to [`TypeCtx::complete_record`].
#[derive(Debug, Clone)]
pub struct FieldDecl {
    pub name: Option<Symbol>,
    pub ty: QualType,
    /// Width for bit-fields (0 = unnamed zero-width alignment request).
    pub bit_width: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Record {
    pub name: Option<Symbol>,
    pub is_union: bool,
    /// `None` while incomplete.
    pub fields: Option<Vec<Field>>,
    pub size: u64,
    pub align: u64,
    /// The last member is a flexible array member.
    pub has_flexible: bool,
    /// A member is a bit-field (named or not, of any width).
    pub has_bit_fields: bool,
    /// gcc's `transparent_union` (docs/COMPAT_AUDIT.md §34): a parameter
    /// of this union type takes an argument of any member's type, and the
    /// value is passed as the first member is.
    pub transparent: bool,
}

/// Largest struct/union (in bytes) that may be passed or returned by value.
/// Stack frames and by-value argument copies are addressed with 32-bit
/// offsets.
pub const MAX_BY_VALUE_SIZE: u64 = i32::MAX as u64;

/// Interner and layout engine for types.
#[derive(Debug)]
pub struct TypeCtx {
    kinds: Vec<TypeKind>,
    map: HashMap<TypeKind, TypeId>,
    /// gcc's *variant types* (`aligned` on a typedef, docs/COMPAT_AUDIT.md
    /// §35): a variant has its own `TypeId` but the kind (and so the size,
    /// the members, the conversions) of its main variant; only its
    /// alignment differs. Not in `map`: the kind names the main variant.
    /// Variant → (main variant, alignment).
    variants: HashMap<TypeId, (TypeId, u64)>,
    /// (main variant, alignment) → variant.
    variant_of: HashMap<(TypeId, u64), TypeId>,
    pub records: Vec<Record>,
    // Cached primitives.
    pub void: TypeId,
    pub bool_: TypeId,
    pub char_: TypeId,
    pub schar: TypeId,
    pub uchar: TypeId,
    pub short: TypeId,
    pub ushort: TypeId,
    pub int: TypeId,
    pub uint: TypeId,
    pub long: TypeId,
    pub ulong: TypeId,
    pub longlong: TypeId,
    pub ulonglong: TypeId,
    pub float: TypeId,
    pub double: TypeId,
    pub long_double: TypeId,
    pub complex_float: TypeId,
    pub complex_double: TypeId,
    pub complex_long_double: TypeId,
}

impl Default for TypeCtx {
    fn default() -> Self {
        Self::new()
    }
}

impl TypeCtx {
    pub fn new() -> Self {
        let mut c = TypeCtx {
            kinds: Vec::new(),
            map: HashMap::new(),
            variants: HashMap::new(),
            variant_of: HashMap::new(),
            records: Vec::new(),
            void: TypeId(0),
            bool_: TypeId(0),
            char_: TypeId(0),
            schar: TypeId(0),
            uchar: TypeId(0),
            short: TypeId(0),
            ushort: TypeId(0),
            int: TypeId(0),
            uint: TypeId(0),
            long: TypeId(0),
            ulong: TypeId(0),
            longlong: TypeId(0),
            ulonglong: TypeId(0),
            float: TypeId(0),
            double: TypeId(0),
            long_double: TypeId(0),
            complex_float: TypeId(0),
            complex_double: TypeId(0),
            complex_long_double: TypeId(0),
        };
        c.void = c.intern(TypeKind::Void);
        c.bool_ = c.intern(TypeKind::Int(IntKind::Bool));
        c.char_ = c.intern(TypeKind::Int(IntKind::Char));
        c.schar = c.intern(TypeKind::Int(IntKind::SChar));
        c.uchar = c.intern(TypeKind::Int(IntKind::UChar));
        c.short = c.intern(TypeKind::Int(IntKind::Short));
        c.ushort = c.intern(TypeKind::Int(IntKind::UShort));
        c.int = c.intern(TypeKind::Int(IntKind::Int));
        c.uint = c.intern(TypeKind::Int(IntKind::UInt));
        c.long = c.intern(TypeKind::Int(IntKind::Long));
        c.ulong = c.intern(TypeKind::Int(IntKind::ULong));
        c.longlong = c.intern(TypeKind::Int(IntKind::LongLong));
        c.ulonglong = c.intern(TypeKind::Int(IntKind::ULongLong));
        c.float = c.intern(TypeKind::Float(FloatKind::Float));
        c.double = c.intern(TypeKind::Float(FloatKind::Double));
        c.long_double = c.intern(TypeKind::Float(FloatKind::LongDouble));
        c.complex_float = c.intern(TypeKind::Complex(FloatKind::Float));
        c.complex_double = c.intern(TypeKind::Complex(FloatKind::Double));
        c.complex_long_double = c.intern(TypeKind::Complex(FloatKind::LongDouble));
        c
    }

    /// The complex type whose real and imaginary parts have type `k`.
    pub fn complex_of(&self, k: FloatKind) -> TypeId {
        match k {
            FloatKind::Float => self.complex_float,
            FloatKind::Double => self.complex_double,
            FloatKind::LongDouble => self.complex_long_double,
        }
    }

    /// The real floating type `k`.
    pub fn float_of(&self, k: FloatKind) -> TypeId {
        match k {
            FloatKind::Float => self.float,
            FloatKind::Double => self.double,
            FloatKind::LongDouble => self.long_double,
        }
    }

    /// The kind of a real floating type (`None` for every other type).
    pub fn float_kind(&self, id: TypeId) -> Option<FloatKind> {
        match self.kind(id) {
            TypeKind::Float(k) => Some(*k),
            _ => None,
        }
    }

    /// The part type of a complex type (`None` for every other type).
    pub fn complex_kind(&self, id: TypeId) -> Option<FloatKind> {
        match self.kind(id) {
            TypeKind::Complex(k) => Some(*k),
            _ => None,
        }
    }

    pub fn is_complex(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::Complex(_))
    }

    /// C11 6.2.5p18's *corresponding real type*: the part type of a complex
    /// type, the type itself for every other.
    pub fn real_type_of(&self, id: TypeId) -> TypeId {
        self.complex_kind(id).map_or(id, |k| self.float_of(k))
    }

    pub fn intern(&mut self, k: TypeKind) -> TypeId {
        if let Some(&id) = self.map.get(&k) {
            return id;
        }
        let id = TypeId(self.kinds.len() as u32);
        self.kinds.push(k.clone());
        self.map.insert(k, id);
        id
    }

    pub fn kind(&self, id: TypeId) -> &TypeKind {
        &self.kinds[id.0 as usize]
    }

    /// The variant of `base` with alignment `align` (a power of two):
    /// gcc's `typedef T name __attribute__((aligned(align)))`, which may
    /// raise or lower the alignment and keeps the size (§35). The main
    /// variant when `align` is its own alignment; `None` for `void` and
    /// function types.
    pub fn aligned_variant(&mut self, base: TypeId, align: u64) -> Option<TypeId> {
        let main = self.main_variant(base);
        if matches!(self.kind(main), TypeKind::Void | TypeKind::Function(_)) {
            return None;
        }
        // (An incomplete struct or array gets a variant too; its size, and
        // so the variant's, comes with its completion.)
        if self.size_align(main).is_some_and(|(_, a)| a == align) {
            return Some(main);
        }
        if let Some(&v) = self.variant_of.get(&(main, align)) {
            return Some(v);
        }
        let id = TypeId(self.kinds.len() as u32);
        self.kinds.push(self.kinds[main.0 as usize].clone());
        self.variants.insert(id, (main, align));
        self.variant_of.insert((main, align), id);
        Some(id)
    }

    /// The main variant of `id`: the type without a typedef's `aligned`
    /// (`id` itself for every other type). gcc passes arguments as their
    /// main variant (`ix86_function_arg_boundary`).
    pub fn main_variant(&self, id: TypeId) -> TypeId {
        self.variants.get(&id).map_or(id, |&(m, _)| m)
    }

    /// Is `id` a variant with an alignment of its own (§35)?
    pub fn is_variant(&self, id: TypeId) -> bool {
        self.variants.contains_key(&id)
    }

    pub fn int_kind(&self, id: TypeId) -> Option<IntKind> {
        match self.kind(id) {
            TypeKind::Int(k) => Some(*k),
            _ => None,
        }
    }

    pub fn int(&mut self, k: IntKind) -> TypeId {
        self.intern(TypeKind::Int(k))
    }

    pub fn pointer_to(&mut self, pointee: QualType) -> TypeId {
        self.intern(TypeKind::Pointer(pointee))
    }

    pub fn array_of(&mut self, elem: QualType, len: Option<u64>) -> TypeId {
        self.intern(TypeKind::Array(elem, len))
    }

    pub fn function(&mut self, f: FuncType) -> TypeId {
        self.intern(TypeKind::Function(f))
    }

    pub fn new_record(&mut self, name: Option<Symbol>, is_union: bool) -> RecordId {
        let id = RecordId(self.records.len() as u32);
        self.records.push(Record { name, is_union, fields: None, size: 0, align: 1, has_flexible: false, has_bit_fields: false, transparent: false });
        id
    }

    /// A new record with the tag, members and layout of the complete record
    /// `id`: another type, compatible with no other (gcc's
    /// `build_duplicate_type`, which `transparent_union` on a typedef uses).
    pub fn duplicate_record(&mut self, id: RecordId) -> RecordId {
        let dup = RecordId(self.records.len() as u32);
        let r = self.records[id.0 as usize].clone();
        self.records.push(r);
        dup
    }

    /// Make the complete union `id` transparent (§34).
    pub fn set_transparent(&mut self, id: RecordId) {
        self.records[id.0 as usize].transparent = true;
    }

    /// The type of the first member of a transparent union `t`, which gcc
    /// passes in its place (`None` for any other type).
    pub fn transparent_first(&self, t: TypeId) -> Option<QualType> {
        match self.kind(t) {
            TypeKind::Record(r) if self.record(*r).transparent => self.record(*r).fields.as_ref().and_then(|f| f.first()).map(|f| f.ty),
            _ => None,
        }
    }

    pub fn record(&self, id: RecordId) -> &Record {
        &self.records[id.0 as usize]
    }

    pub fn record_type(&mut self, id: RecordId) -> TypeId {
        self.intern(TypeKind::Record(id))
    }

    /// Complete a record with the given members, computing the x86-64 SysV
    /// layout (bit-fields follow GCC: a bit-field never straddles a naturally
    /// aligned unit of its declared type; only named bit-fields affect the
    /// record's alignment; an unnamed zero-width bit-field aligns the next
    /// member to its type).
    pub fn complete_record(&mut self, id: RecordId, fields: Vec<FieldDecl>) {
        self.complete_record_with(id, fields, &[], RecordOpts::default()).expect("no attributes");
    }

    /// Lay out a record as gcc 13 does on x86-64 (docs/COMPAT_AUDIT.md
    /// §20): `attrs[k]` are member `k`'s attributes (missing: none). A
    /// member's alignment is its type's, 1 when it or the record is packed,
    /// raised by its `aligned`, capped by `#pragma pack`; the record's is
    /// the largest, raised by its own `aligned`. Bit-fields of a packed or
    /// `pack`ed record are laid out contiguously (gcc drops the rule that
    /// they may not straddle a unit of their type then). Errors name a
    /// bit-field no 1/2/4/8-byte window inside the record holds.
    pub fn complete_record_with(&mut self, id: RecordId, fields: Vec<FieldDecl>, attrs: &[FieldAttrs], opts: RecordOpts) -> Result<(), String> {
        let is_union = self.records[id.0 as usize].is_union;
        let mut laid = Vec::with_capacity(fields.len());
        let mut bit_off = 0u64; // structs: current position in bits
        let mut size = 0u64; // unions: max member size in bytes
        let mut align = 1u64;
        let mut has_flexible = false;
        let has_bit_fields = fields.iter().any(|f| f.bit_width.is_some());
        // Contiguous bit-fields, placed by bit position (`(index in laid,
        // bit position from the record's start)`), given windows at the end.
        let mut contiguous: Vec<(usize, u64)> = Vec::new();
        let n = fields.len();
        let cap = |a: u64| opts.pack.map_or(a, |p| a.min(p));
        for (idx, fd) in fields.into_iter().enumerate() {
            let fa = attrs.get(idx).copied().unwrap_or_default();
            let packed = opts.packed || fa.packed;
            let flexible = !is_union && idx + 1 == n && matches!(self.kind(fd.ty.ty), TypeKind::Array(_, None));
            let (fsize, natural) = if flexible {
                let elem = self.element(fd.ty.ty).expect("array");
                (0, self.size_align(elem.ty).map_or(1, |(_, a)| a))
            } else {
                self.size_align(fd.ty.ty).unwrap_or((0, 1))
            };
            let falign = cap(fa.align.map_or(if packed { 1 } else { natural }, |a| a.max(if packed { 1 } else { natural })));
            if let Some(w) = fd.bit_width {
                let w = u64::from(w);
                let unit_bits = natural * 8;
                let signed = self.int_kind(fd.ty.ty).is_some_and(IntKind::is_signed);
                if packed || opts.pack.is_some() {
                    if w == 0 {
                        // Still aligns to its type (capped by `pack`).
                        if !is_union {
                            bit_off = align_up(bit_off, cap(natural) * 8);
                        }
                        continue;
                    }
                    if fd.name.is_some() {
                        align = align.max(falign);
                    }
                    let at = if is_union {
                        size = size.max(w.div_ceil(8));
                        0
                    } else {
                        let at = bit_off;
                        bit_off += w;
                        at
                    };
                    if fd.name.is_some() {
                        contiguous.push((laid.len(), at));
                        laid.push(Field { name: fd.name, ty: fd.ty, offset: 0, bit: Some(BitField { width: w as u32, shift: 0, signed, unit: fsize as u32 }) });
                    }
                    continue;
                }
                if w == 0 {
                    if !is_union {
                        bit_off = align_up(bit_off, unit_bits);
                    }
                    continue;
                }
                let (unit_off, shift) = if is_union {
                    size = size.max(fsize);
                    (0, 0)
                } else {
                    if (bit_off % unit_bits) + w > fsize * 8 {
                        bit_off = align_up(bit_off, unit_bits);
                    }
                    let unit_off = (bit_off / unit_bits) * natural;
                    let shift = bit_off - unit_off * 8;
                    bit_off += w;
                    (unit_off, shift)
                };
                if fd.name.is_some() {
                    align = align.max(natural);
                    laid.push(Field { name: fd.name, ty: fd.ty, offset: unit_off, bit: Some(BitField { width: w as u32, shift: shift as u32, signed, unit: fsize as u32 }) });
                }
                continue;
            }
            align = align.max(falign);
            if is_union {
                laid.push(Field { name: fd.name, ty: fd.ty, offset: 0, bit: None });
                size = size.max(fsize);
            } else {
                bit_off = align_up(bit_off, falign * 8);
                laid.push(Field { name: fd.name, ty: fd.ty, offset: bit_off / 8, bit: None });
                bit_off += fsize * 8;
                has_flexible |= flexible;
            }
        }
        if !is_union {
            size = bit_off.div_ceil(8);
        }
        if let Some(a) = opts.align {
            align = align.max(a);
        }
        let total = align_up(size, align);
        // Windows of the contiguous bit-fields: the smallest 1/2/4/8 bytes
        // inside the record that hold their bits.
        for (k, at) in contiguous {
            let f = &mut laid[k];
            let bf = f.bit.as_mut().expect("bit-field");
            let (lo, hi) = (at / 8, (at + u64::from(bf.width) - 1) / 8);
            let window = [1u64, 2, 4, 8].into_iter().find_map(|w| {
                if w < hi - lo + 1 || w > total {
                    return None;
                }
                let start = if lo + w <= total { lo } else { total - w };
                (start <= lo && start + w > hi).then_some((start, w))
            });
            let Some((start, w)) = window else {
                return Err(format!("a bit-field of {} bits at bit {at} of a packed record, which no access of 8 bytes or less inside the record holds,", bf.width));
            };
            f.offset = start;
            bf.shift = (at - start * 8) as u32;
            bf.unit = w as u32;
        }
        let r = &mut self.records[id.0 as usize];
        r.fields = Some(laid);
        r.align = align;
        r.size = total;
        r.has_flexible = has_flexible;
        r.has_bit_fields = has_bit_fields;
        Ok(())
    }

    /// Set the alignment of a complete record, keeping its size (gcc's
    /// `aligned` on the typedef of an anonymous struct or union, which no
    /// other name reaches: `typedef struct { … } T aligned(16)`).
    pub fn set_record_alignment(&mut self, id: RecordId, align: u64) {
        self.records[id.0 as usize].align = align;
    }

    /// Find member `name` of a record, looking through anonymous members.
    /// The returned field's offset is relative to the start of `rec`.
    pub fn find_field(&self, rec: RecordId, name: Symbol) -> Option<Field> {
        let fields = self.record(rec).fields.as_ref()?;
        if let Some(f) = fields.iter().find(|f| f.name == Some(name)) {
            return Some(f.clone());
        }
        for f in fields.iter().filter(|f| f.name.is_none() && f.bit.is_none()) {
            if let TypeKind::Record(inner) = self.kind(f.ty.ty) {
                if let Some(mut found) = self.find_field(*inner, name) {
                    found.offset += f.offset;
                    found.ty = QualType { ty: found.ty.ty, quals: found.ty.quals.union(f.ty.quals) };
                    return Some(found);
                }
            }
        }
        None
    }

    /// Index of the direct member that is or contains `name`.
    pub fn field_path_start(&self, rec: RecordId, name: Symbol) -> Option<usize> {
        let fields = self.record(rec).fields.as_ref()?;
        if let Some(i) = fields.iter().position(|f| f.name == Some(name)) {
            return Some(i);
        }
        fields.iter().position(|f| {
            f.name.is_none() && f.bit.is_none() && matches!(self.kind(f.ty.ty), TypeKind::Record(inner) if self.find_field(*inner, name).is_some())
        })
    }

    /// All member names reachable from a record (through anonymous members).
    pub fn member_names(&self, rec: RecordId) -> Vec<Symbol> {
        let mut out = Vec::new();
        if let Some(fields) = &self.record(rec).fields {
            for f in fields {
                match f.name {
                    Some(n) => out.push(n),
                    None => {
                        if let TypeKind::Record(inner) = self.kind(f.ty.ty) {
                            out.extend(self.member_names(*inner));
                        }
                    }
                }
            }
        }
        out
    }

    pub fn is_complete(&self, id: TypeId) -> bool {
        match self.kind(id) {
            TypeKind::Void => false,
            TypeKind::Array(_, None) => false,
            TypeKind::Array(e, Some(_)) => self.is_complete(e.ty),
            TypeKind::Record(r) => self.record(*r).fields.is_some(),
            TypeKind::Function(_) => false,
            _ => true,
        }
    }

    /// `(size, align)` of a complete object type.
    pub fn size_align(&self, id: TypeId) -> Option<(u64, u64)> {
        if let Some(&(main, align)) = self.variants.get(&id) {
            return self.size_align(main).map(|(s, _)| (s, align));
        }
        Some(match self.kind(id) {
            TypeKind::Void | TypeKind::Function(_) => return None,
            TypeKind::Int(k) => (k.size(), k.size()),
            TypeKind::Float(k) => (k.size(), k.size()),
            // Two parts, aligned as one (gcc: 8/4, 16/8, 32/16).
            TypeKind::Complex(k) => (2 * k.size(), k.size()),
            TypeKind::Pointer(_) => (8, 8),
            TypeKind::Array(e, Some(n)) => {
                let (s, a) = self.size_align(e.ty)?;
                (s * n, a)
            }
            TypeKind::Array(_, None) => return None,
            TypeKind::Record(r) => {
                let rec = self.record(*r);
                rec.fields.as_ref()?;
                (rec.size, rec.align)
            }
        })
    }

    pub fn size_of(&self, id: TypeId) -> Option<u64> {
        self.size_align(id).map(|(s, _)| s)
    }

    pub fn is_integer(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::Int(_))
    }

    pub fn is_float(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::Float(_))
    }

    /// Integer, real floating or complex (C11 6.2.5p18).
    pub fn is_arithmetic(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::Int(_) | TypeKind::Float(_) | TypeKind::Complex(_))
    }

    /// Integer or real floating: the arithmetic types that are not complex.
    pub fn is_real(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::Int(_) | TypeKind::Float(_))
    }

    pub fn is_pointer(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::Pointer(_))
    }

    /// Arithmetic or pointer (C11 6.2.5p21): complex types are scalar.
    pub fn is_scalar(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::Int(_) | TypeKind::Float(_) | TypeKind::Complex(_) | TypeKind::Pointer(_))
    }

    pub fn is_array(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::Array(..))
    }

    pub fn is_function(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::Function(_))
    }

    pub fn is_record(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::Record(_))
    }

    /// `__int128` / `unsigned __int128` (see [`IntKind::is_wide`]).
    pub fn is_wide_int(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::Int(k) if k.is_wide())
    }

    pub fn is_union(&self, id: TypeId) -> bool {
        match self.kind(id) {
            TypeKind::Record(r) => self.record(*r).is_union,
            _ => false,
        }
    }

    pub fn is_void(&self, id: TypeId) -> bool {
        matches!(self.kind(id), TypeKind::Void)
    }

    pub fn pointee(&self, id: TypeId) -> Option<QualType> {
        match self.kind(id) {
            TypeKind::Pointer(p) => Some(*p),
            _ => None,
        }
    }

    pub fn element(&self, id: TypeId) -> Option<QualType> {
        match self.kind(id) {
            TypeKind::Array(e, _) => Some(*e),
            _ => None,
        }
    }

    pub fn func_type(&self, id: TypeId) -> Option<&FuncType> {
        match self.kind(id) {
            TypeKind::Function(f) => Some(f),
            _ => None,
        }
    }

    /// Integer promotion (C11 6.3.1.1p2).
    pub fn promote_int(&self, k: IntKind) -> IntKind {
        if k.rank() < IntKind::Int.rank() {
            IntKind::Int
        } else {
            k
        }
    }

    /// Usual arithmetic conversions: common type of two arithmetic types.
    /// With a complex operand (C11 6.3.1.8p1) the common real type comes
    /// from the corresponding real types, and the result is complex.
    pub fn usual_arithmetic(&mut self, a: TypeId, b: TypeId) -> TypeId {
        if self.is_complex(a) || self.is_complex(b) {
            let real = self.usual_arithmetic(self.real_type_of(a), self.real_type_of(b));
            let TypeKind::Float(k) = *self.kind(real) else { unreachable!("a complex type's real type is floating") };
            return self.complex_of(k);
        }
        match (self.kind(a).clone(), self.kind(b).clone()) {
            (TypeKind::Float(x), TypeKind::Float(y)) => {
                if x.size() >= y.size() {
                    a
                } else {
                    b
                }
            }
            (TypeKind::Float(_), _) => a,
            (_, TypeKind::Float(_)) => b,
            (TypeKind::Int(x), TypeKind::Int(y)) => {
                let x = self.promote_int(x);
                let y = self.promote_int(y);
                let r = if x == y {
                    x
                } else if x.is_signed() == y.is_signed() {
                    if x.rank() > y.rank() {
                        x
                    } else {
                        y
                    }
                } else {
                    let (s, u) = if x.is_signed() { (x, y) } else { (y, x) };
                    if u.rank() >= s.rank() {
                        u
                    } else if s.size() > u.size() {
                        s
                    } else {
                        s.to_unsigned()
                    }
                };
                self.int(r)
            }
            _ => a,
        }
    }

    /// C11 6.2.7 type compatibility (ignoring qualifiers at the top level).
    pub fn compatible(&self, a: TypeId, b: TypeId) -> bool {
        // A variant (§35) is compatible with its main variant, as in gcc.
        if a == b || self.main_variant(a) == self.main_variant(b) {
            return true;
        }
        match (self.kind(a), self.kind(b)) {
            (TypeKind::Pointer(x), TypeKind::Pointer(y)) => x.quals == y.quals && self.compatible(x.ty, y.ty),
            (TypeKind::Array(x, nx), TypeKind::Array(y, ny)) => {
                x.quals == y.quals && self.compatible(x.ty, y.ty) && (nx.is_none() || ny.is_none() || nx == ny)
            }
            (TypeKind::Function(f), TypeKind::Function(g)) => {
                if !self.compatible(f.ret.ty, g.ret.ty) {
                    return false;
                }
                if !f.has_prototype || !g.has_prototype {
                    return true;
                }
                f.variadic == g.variadic
                    && f.params.len() == g.params.len()
                    && f.params.iter().zip(&g.params).all(|(p, q)| self.compatible(p.ty, q.ty))
            }
            _ => false,
        }
    }

    /// Composite of two compatible types (fills in array sizes/prototypes).
    pub fn composite(&mut self, a: TypeId, b: TypeId) -> TypeId {
        if a == b || self.main_variant(a) == self.main_variant(b) {
            return a;
        }
        match (self.kind(a).clone(), self.kind(b).clone()) {
            // gcc's `composite_type` keeps a complete array as it is (a
            // typedef variant with its alignment, §35): the first, else the
            // second when its element is the same; two incomplete: the first.
            (TypeKind::Array(_, Some(_)), TypeKind::Array(..)) | (TypeKind::Array(_, None), TypeKind::Array(_, None)) => a,
            (TypeKind::Array(x, None), TypeKind::Array(y, ny)) => {
                if x == y {
                    b
                } else {
                    self.array_of(x, ny)
                }
            }
            (TypeKind::Function(f), TypeKind::Function(g)) => {
                if f.has_prototype {
                    a
                } else if g.has_prototype {
                    b
                } else {
                    a
                }
            }
            _ => a,
        }
    }

    /// Human-readable type name (C syntax, declarator-less).
    pub fn display(&self, qt: QualType, interner: &frc_ast::Interner) -> String {
        let mut s = String::new();
        if qt.quals.is_const {
            s.push_str("const ");
        }
        if qt.quals.is_volatile {
            s.push_str("volatile ");
        }
        if qt.quals.is_atomic {
            s.push_str("_Atomic ");
        }
        s.push_str(&self.display_kind(qt.ty, interner));
        s
    }

    fn display_kind(&self, id: TypeId, interner: &frc_ast::Interner) -> String {
        match self.kind(id) {
            TypeKind::Void => "void".into(),
            TypeKind::Int(k) => k.name().into(),
            TypeKind::Float(k) => k.name().into(),
            TypeKind::Complex(k) => format!("_Complex {}", k.name()),
            TypeKind::Pointer(p) => {
                let inner = self.display(*p, interner);
                if self.is_function(p.ty) {
                    format!("{inner} *")
                } else {
                    format!("{inner} *")
                }
            }
            TypeKind::Array(e, n) => {
                let inner = self.display(*e, interner);
                match n {
                    Some(n) => format!("{inner}[{n}]"),
                    None => format!("{inner}[]"),
                }
            }
            TypeKind::Function(f) => {
                let mut s = self.display(f.ret, interner);
                s.push_str(" (");
                if !f.has_prototype {
                    s.push(')');
                    return s;
                }
                if f.params.is_empty() {
                    s.push_str("void");
                }
                for (i, p) in f.params.iter().enumerate() {
                    if i > 0 {
                        s.push_str(", ");
                    }
                    s.push_str(&self.display(*p, interner));
                }
                if f.variadic {
                    s.push_str(", ...");
                }
                s.push(')');
                s
            }
            TypeKind::Record(r) => {
                let rec = self.record(*r);
                let kw = if rec.is_union { "union" } else { "struct" };
                match rec.name {
                    Some(n) => format!("{kw} {}", interner.resolve(n)),
                    None => format!("{kw} <anonymous>"),
                }
            }
        }
    }
}

pub fn align_up(v: u64, a: u64) -> u64 {
    if a <= 1 {
        v
    } else {
        v.div_ceil(a) * a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interning_and_layout() {
        let mut t = TypeCtx::new();
        let p1 = t.pointer_to(QualType::new(t.int));
        let p2 = t.pointer_to(QualType::new(t.int));
        assert_eq!(p1, p2);
        let cq = QualType { ty: t.int, quals: Quals { is_const: true, ..Quals::NONE } };
        let p3 = t.pointer_to(cq);
        assert_ne!(p1, p3);
        let arr = t.array_of(QualType::new(t.int), Some(10));
        assert_eq!(t.size_align(arr), Some((40, 4)));
        let r = t.new_record(None, false);
        let sym = frc_ast::Symbol(0);
        let sym2 = frc_ast::Symbol(1);
        let sym3 = frc_ast::Symbol(2);
        let rt0 = t.record_type(r);
        assert!(!t.is_complete(rt0));
        let fd = |n: Symbol, ty: TypeId| FieldDecl { name: Some(n), ty: QualType::new(ty), bit_width: None };
        let (c, i) = (t.char_, t.int);
        t.complete_record(r, vec![fd(sym, c), fd(sym2, i), fd(sym3, c)]);
        let rt = t.record_type(r);
        assert_eq!(t.size_align(rt), Some((12, 4)));
        let f = &t.record(r).fields.as_ref().unwrap()[1];
        assert_eq!(f.offset, 4);
        let u = t.new_record(None, true);
        let (c, d) = (t.char_, t.double);
        t.complete_record(u, vec![fd(sym, c), fd(sym2, d)]);
        let ut = t.record_type(u);
        assert_eq!(t.size_align(ut), Some((8, 8)));
    }

    #[test]
    fn bitfield_layout_matches_gcc() {
        let mut t = TypeCtx::new();
        let bf = |n: u32, ty: TypeId, w: u32| FieldDecl { name: Some(frc_ast::Symbol(n)), ty: QualType::new(ty), bit_width: Some(w) };
        let (int, uint, char_, long) = (t.int, t.uint, t.char_, t.long);
        // struct { int a:3; int b:5; unsigned c:30; char d:4; }  -> size 12, align 4
        let r = t.new_record(None, false);
        t.complete_record(r, vec![bf(0, int, 3), bf(1, int, 5), bf(2, uint, 30), bf(3, char_, 4)]);
        let rec = t.record(r);
        let f = rec.fields.as_ref().unwrap();
        assert_eq!((rec.size, rec.align), (12, 4));
        assert_eq!((f[0].offset, f[0].bit.unwrap().shift), (0, 0));
        assert_eq!((f[1].offset, f[1].bit.unwrap().shift), (0, 3));
        assert_eq!((f[2].offset, f[2].bit.unwrap().shift), (4, 0)); // would straddle: next int unit
        // d (char:4) would straddle the char unit at byte 7 (bits 62..66): it
        // moves to byte 8. Verified against gcc 13 by dumping object bytes.
        assert_eq!((f[3].offset, f[3].bit.unwrap().shift), (8, 0));
        assert!(f[0].bit.unwrap().signed && !f[2].bit.unwrap().signed);
        // struct { char a; int : 0; char b; } -> b at offset 4, size 8? GCC: size 5, align 1
        let r2 = t.new_record(None, false);
        t.complete_record(
            r2,
            vec![
                FieldDecl { name: Some(frc_ast::Symbol(0)), ty: QualType::new(char_), bit_width: None },
                FieldDecl { name: None, ty: QualType::new(int), bit_width: Some(0) },
                FieldDecl { name: Some(frc_ast::Symbol(1)), ty: QualType::new(char_), bit_width: None },
            ],
        );
        let rec = t.record(r2);
        assert_eq!(rec.fields.as_ref().unwrap()[1].offset, 4);
        assert_eq!((rec.size, rec.align), (5, 1));
        // struct { long x:40; long y:30; } -> y in the same 8-byte unit at bit 40? 40+30 > 64 -> new unit.
        let r3 = t.new_record(None, false);
        t.complete_record(r3, vec![bf(0, long, 40), bf(1, long, 20)]);
        let rec = t.record(r3);
        let f = rec.fields.as_ref().unwrap();
        assert_eq!((f[1].offset, f[1].bit.unwrap().shift), (0, 40));
        assert_eq!((rec.size, rec.align), (8, 8));
    }

    #[test]
    fn arithmetic_conversions() {
        let mut t = TypeCtx::new();
        assert_eq!(t.usual_arithmetic(t.char_, t.short), t.int);
        assert_eq!(t.usual_arithmetic(t.int, t.uint), t.uint);
        assert_eq!(t.usual_arithmetic(t.uint, t.long), t.long);
        assert_eq!(t.usual_arithmetic(t.ulong, t.longlong), t.ulonglong);
        assert_eq!(t.usual_arithmetic(t.int, t.float), t.float);
        assert_eq!(t.usual_arithmetic(t.float, t.double), t.double);
        assert_eq!(IntKind::Char.wrap(200), -56);
        assert_eq!(IntKind::UChar.wrap(-1), 255);
        assert_eq!(IntKind::Int.wrap(1 << 31), i128::from(i32::MIN));
        assert_eq!(IntKind::Bool.wrap(5), 1);
        assert_eq!(IntKind::ULong.wrap(-1), i128::from(u64::MAX));
    }

    #[test]
    fn compatibility() {
        let mut t = TypeCtx::new();
        let f1 = t.function(FuncType { ret: QualType::new(t.int), params: vec![], variadic: false, has_prototype: false });
        let f2 = t.function(FuncType { ret: QualType::new(t.int), params: vec![QualType::new(t.int)], variadic: false, has_prototype: true });
        let f3 = t.function(FuncType { ret: QualType::new(t.int), params: vec![QualType::new(t.char_)], variadic: false, has_prototype: true });
        assert!(t.compatible(f1, f2));
        assert!(!t.compatible(f2, f3));
        assert_eq!(t.composite(f1, f2), f2);
        let a1 = t.array_of(QualType::new(t.int), None);
        let a2 = t.array_of(QualType::new(t.int), Some(3));
        assert!(t.compatible(a1, a2));
        assert_eq!(t.composite(a1, a2), a2);
    }
}

//! x86-64 System V calling convention for aggregates (psABI §3.2.3).
//!
//! Structs and unions passed or returned by value are classified per
//! *eightbyte*. An aggregate of at most 16 bytes whose eightbytes are all
//! INTEGER or SSE travels in up to two registers; everything else is class
//! MEMORY: arguments are copied onto the stack, return values are written
//! through a hidden pointer (`sret`).
//!
//! `__int128` (G8) and the complex types (G13) are classified as the
//! aggregates they are lowered as: an `__int128` is INTEGER, INTEGER; a
//! `_Complex float` is one SSE eightbyte holding both parts, a `_Complex
//! double` SSE, SSE (each part its own eightbyte), so both travel in SSE
//! registers or, when those are exhausted, on the stack. A `_Complex long
//! double` on its own is the psABI class `COMPLEX_X87`
//! (`AggClass::ComplexX87`): an argument in memory, a result in `%st0` (real part) and
//! `%st1` (imaginary part); inside a struct or union it is 32 bytes, and
//! the aggregate is MEMORY. FRC has no vector types or over-aligned /
//! packed records, so the class SSEUP never occurs. A `long double`
//! member makes its two eightbytes X87 and X87UP. Merged with an
//! INTEGER they become INTEGER (psABI rule (d) comes before (e): `union {
//! long double; long[2]; }` is INTEGER, INTEGER, in registers), with SSE
//! they become MEMORY (rule (e)); an X87UP not preceded by X87 makes the
//! whole aggregate MEMORY (`union { long double; int; }`: INTEGER, X87UP).
//! A member that is MEMORY on its own makes the whole MEMORY, as gcc
//! classifies members recursively. An aggregate whose classes are exactly
//! X87, X87UP (`struct { long double x; }`, nested, `x[1]`, a union of
//! `long double`s) is `AggClass::X87`: passed in memory like class MEMORY,
//! returned in `%st0` (as a scalar `long double`). Memory arguments are
//! aligned to their type's alignment, at least 8: 16 with a `long double`.

use frc_ir::Type;
use frc_sema::types::{FloatKind, TypeCtx, TypeId, TypeKind};

/// Number of integer / SSE argument registers.
pub const INT_ARG_REGS: u32 = 6;
pub const SSE_ARG_REGS: u32 = 8;

/// Class of one eightbyte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Padding only: occupies no register.
    NoClass,
    Integer,
    Sse,
    /// The low / high eightbyte of a `long double` (only during
    /// classification: `classify` turns them into `AggClass::X87` or
    /// `AggClass::Memory`).
    X87,
    X87Up,
    /// A merge that makes the aggregate MEMORY (during classification).
    Memory,
}

/// Classification of a whole aggregate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AggClass {
    /// In memory (stack copy for arguments, hidden pointer for returns).
    Memory,
    /// In registers: one class per eightbyte (0, 1 or 2 entries; a
    /// zero-sized aggregate has none), each INTEGER, SSE or NO_CLASS.
    Regs(Vec<Class>),
    /// Exactly one `long double` (classes X87, X87UP): an argument in
    /// memory, a result in `%st0`.
    X87,
    /// A `_Complex long double` itself (class `COMPLEX_X87`): an argument in
    /// memory, a result in `%st0` (real part) and `%st1` (imaginary part).
    ComplexX87,
}

/// One register-sized part of an aggregate passed in registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    /// FIR type of the value in the register: `i64` for INTEGER, `f64` or
    /// `f32` (a trailing 4-byte eightbyte) for SSE.
    pub ty: Type,
    /// Byte offset of the eightbyte inside the aggregate.
    pub offset: u32,
    /// Bytes of the aggregate that live in this eightbyte (1..=8).
    pub bytes: u32,
}

/// The psABI merge rules, in their order: (a) equal classes, (b) NO_CLASS
/// gives the other, (c) MEMORY wins, (d) then INTEGER — before (e) X87 or
/// X87UP with anything else gives MEMORY, (f) SSE. (So a `long double`
/// sharing an eightbyte with an integer leaves it INTEGER, as gcc does.)
fn merge(a: Class, b: Class) -> Class {
    match (a, b) {
        (x, y) if x == y => x,
        (Class::NoClass, x) | (x, Class::NoClass) => x,
        (Class::Memory, _) | (_, Class::Memory) => Class::Memory,
        (Class::Integer, _) | (_, Class::Integer) => Class::Integer,
        (Class::X87 | Class::X87Up, _) | (_, Class::X87 | Class::X87Up) => Class::Memory,
        (Class::Sse, Class::Sse) => Class::Sse,
    }
}

/// Classify the bytes `[offset, offset + len)` as `class`.
fn mark(classes: &mut [Class], offset: u64, len: u64, class: Class) {
    if len == 0 {
        return;
    }
    let (first, last) = (offset / 8, (offset + len - 1) / 8);
    for k in first..=last {
        if let Some(c) = classes.get_mut(k as usize) {
            *c = merge(*c, class);
        }
    }
}

/// Classify the object of type `t` at `offset`. Returns `false` when the
/// aggregate must be passed in memory.
fn classify_at(types: &TypeCtx, t: TypeId, offset: u64, classes: &mut [Class]) -> bool {
    match types.kind(t) {
        TypeKind::Int(k) => {
            if offset % k.size() != 0 {
                return false; // unaligned field
            }
            mark(classes, offset, k.size(), Class::Integer);
            true
        }
        TypeKind::Pointer(_) => {
            if offset % 8 != 0 {
                return false;
            }
            mark(classes, offset, 8, Class::Integer);
            true
        }
        TypeKind::Float(FloatKind::LongDouble) => {
            if offset % 16 != 0 {
                return false;
            }
            mark(classes, offset, 8, Class::X87);
            mark(classes, offset + 8, 8, Class::X87Up);
            true
        }
        TypeKind::Float(k) => {
            if offset % k.size() != 0 {
                return false;
            }
            mark(classes, offset, k.size(), Class::Sse);
            true
        }
        // Two parts. (A `_Complex long double` makes 32 bytes: MEMORY, or
        // COMPLEX_X87 on its own, which `classify` decides first.)
        TypeKind::Complex(k) => {
            let part = types.float_of(*k);
            classify_at(types, part, offset, classes) && classify_at(types, part, offset + k.size(), classes)
        }
        // A zero-length array (GNU) has no bytes. gcc gives it no class at
        // an eightbyte boundary; elsewhere it classifies the element there
        // and merges the class of its first eightbyte into the one holding
        // `offset` (`struct { float f; char d[0]; }` is INTEGER: `rdi`),
        // and an element reaching past two eightbytes makes it MEMORY.
        TypeKind::Array(elem, Some(0)) => {
            let within = offset % 8;
            if within == 0 {
                return true;
            }
            let Some(es) = types.size_of(elem.ty) else { return false };
            if within + es > 16 {
                return false;
            }
            let mut first = vec![Class::NoClass; (within + es).div_ceil(8).max(1) as usize];
            if !classify_at(types, elem.ty, within, &mut first) {
                return false;
            }
            mark(classes, offset, 1, first[0]);
            true
        }
        TypeKind::Array(elem, Some(n)) => {
            let Some(es) = types.size_of(elem.ty) else { return false };
            (0..*n).all(|i| classify_at(types, elem.ty, offset + i * es, classes))
        }
        // A flexible array member has no size and is not passed.
        TypeKind::Array(_, None) => true,
        TypeKind::Record(r) => {
            let Some(fields) = &types.record(*r).fields else { return false };
            // A member that is an aggregate is classified on its own first,
            // as gcc does (with its post-merger cleanup): if it alone is
            // MEMORY, so is the whole (`union { int[4]; union { long
            // double; int; } }` — flattened it would look INTEGER, INTEGER).
            // A flexible array member is not part of the value (gcc ignores
            // it too), whatever its element type.
            let nested_memory = |t: TypeId| {
                let mut t = t;
                loop {
                    match types.kind(t) {
                        // (A zero-length array: see `classify_at`.)
                        TypeKind::Array(_, None | Some(0)) => return false,
                        TypeKind::Array(e, Some(_)) => t = e.ty,
                        _ => break,
                    }
                }
                types.is_record(t) && classify(types, t) == Some(AggClass::Memory)
            };
            if fields.iter().any(|f| f.bit.is_none() && nested_memory(f.ty.ty)) {
                return false;
            }
            fields.iter().all(|f| match f.bit {
                // A bit-field is INTEGER in the bytes it actually occupies.
                Some(bf) => {
                    let lo = u64::from(bf.shift) / 8;
                    let hi = (u64::from(bf.shift) + u64::from(bf.width) - 1) / 8;
                    mark(classes, offset + f.offset + lo, hi - lo + 1, Class::Integer);
                    true
                }
                None => classify_at(types, f.ty.ty, offset + f.offset, classes),
            })
        }
        TypeKind::Void | TypeKind::Function(_) => false,
    }
}

/// Classify a complete struct/union type. `None` if the type is incomplete.
pub fn classify(types: &TypeCtx, t: TypeId) -> Option<AggClass> {
    if types.complex_kind(t) == Some(FloatKind::LongDouble) {
        return Some(AggClass::ComplexX87);
    }
    let (size, _) = types.size_align(t)?;
    if size > 16 {
        return Some(AggClass::Memory);
    }
    let mut classes = vec![Class::NoClass; size.div_ceil(8) as usize];
    if !classify_at(types, t, 0, &mut classes) {
        return Some(AggClass::Memory);
    }
    // Post-merger cleanup: MEMORY anywhere, or an X87UP not preceded by
    // X87 (`union { long double; int; }`: INTEGER, X87UP), makes it all
    // MEMORY; so does an X87 without its X87UP (no C type gives one).
    if classes == [Class::X87, Class::X87Up] {
        return Some(AggClass::X87);
    }
    if classes.iter().any(|c| matches!(c, Class::Memory | Class::X87 | Class::X87Up)) {
        return Some(AggClass::Memory);
    }
    Some(AggClass::Regs(classes))
}

/// The register pieces of an aggregate of `size` bytes with the given
/// eightbyte classes. NO_CLASS eightbytes produce no piece.
pub fn pieces(classes: &[Class], size: u64) -> Vec<Piece> {
    let mut out = Vec::with_capacity(classes.len());
    for (k, c) in classes.iter().enumerate() {
        let offset = 8 * k as u64;
        let bytes = (size - offset).min(8);
        let ty = match c {
            Class::NoClass => continue,
            Class::Integer => Type::I64,
            // An SSE eightbyte holds only floats/doubles (and padding), so
            // a partial one is exactly one trailing `float`.
            Class::Sse if bytes == 4 => Type::F32,
            Class::Sse => Type::F64,
            Class::X87 | Class::X87Up | Class::Memory => unreachable!("classify never returns them in Regs"),
        };
        out.push(Piece { ty, offset: offset as u32, bytes: bytes as u32 });
    }
    out
}

/// Argument registers consumed so far while laying out a call.
#[derive(Debug, Clone, Copy, Default)]
pub struct RegState {
    pub int: u32,
    pub sse: u32,
}

impl RegState {
    /// Account for a scalar argument (it goes on the stack when its
    /// register class is exhausted; later arguments of the other class
    /// still use registers).
    pub fn scalar(&mut self, ty: Type) {
        if ty == Type::F80 {
            // Class X87: always passed in memory, takes no register.
            return;
        }
        if ty.is_float() {
            if self.sse < SSE_ARG_REGS {
                self.sse += 1;
            }
        } else if self.int < INT_ARG_REGS {
            self.int += 1;
        }
    }

    /// Try to reserve registers for all pieces of an aggregate. Per the
    /// psABI an aggregate is never split: if it does not fit entirely, no
    /// register is consumed and the whole aggregate goes to memory.
    pub fn aggregate(&mut self, pieces: &[Piece]) -> bool {
        let ni = pieces.iter().filter(|p| !p.ty.is_float()).count() as u32;
        let nf = pieces.len() as u32 - ni;
        if self.int + ni > INT_ARG_REGS || self.sse + nf > SSE_ARG_REGS {
            return false;
        }
        self.int += ni;
        self.sse += nf;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frc_sema::types::{FieldDecl, IntKind, QualType};

    /// A record with named members `(type, bit-field width)`.
    fn record(t: &mut TypeCtx, is_union: bool, fields: &[(TypeId, Option<u32>)]) -> TypeId {
        named_record(t, is_union, fields, true)
    }

    fn named_record(t: &mut TypeCtx, is_union: bool, fields: &[(TypeId, Option<u32>)], named: bool) -> TypeId {
        let r = t.new_record(None, is_union);
        let decls = fields
            .iter()
            .enumerate()
            .map(|(i, &(ty, bit_width))| FieldDecl { name: named.then_some(frc_ast::Symbol(i as u32)), ty: QualType::new(ty), bit_width })
            .collect();
        t.complete_record(r, decls);
        t.record_type(r)
    }

    fn st(t: &mut TypeCtx, fields: &[TypeId]) -> TypeId {
        let f: Vec<_> = fields.iter().map(|&x| (x, None)).collect();
        record(t, false, &f)
    }

    use Class::{Integer as I, NoClass as N, Sse as S};

    fn regs(c: &[Class]) -> Option<AggClass> {
        Some(AggClass::Regs(c.to_vec()))
    }

    #[test]
    fn integer_and_sse_eightbytes() {
        let mut t = TypeCtx::new();
        let (int, long, ch, fl, db) = (t.int, t.long, t.char_, t.float, t.double);
        let s = st(&mut t, &[int, int]);
        assert_eq!(classify(&t, s), regs(&[I]));
        let s = st(&mut t, &[long, long]);
        assert_eq!(classify(&t, s), regs(&[I, I]));
        let s = st(&mut t, &[db, db]);
        assert_eq!(classify(&t, s), regs(&[S, S]));
        let s = st(&mut t, &[fl, fl]);
        assert_eq!(classify(&t, s), regs(&[S]));
        let s = st(&mut t, &[fl, fl, fl]);
        assert_eq!(classify(&t, s), regs(&[S, S]));
        assert_eq!(pieces(&[S, S], 12), vec![Piece { ty: Type::F64, offset: 0, bytes: 8 }, Piece { ty: Type::F32, offset: 8, bytes: 4 }]);
        // float + int share an eightbyte: INTEGER wins.
        let s = st(&mut t, &[fl, int]);
        assert_eq!(classify(&t, s), regs(&[I]));
        let s = st(&mut t, &[db, long]);
        assert_eq!(classify(&t, s), regs(&[S, I]));
        let s = st(&mut t, &[long, db]);
        assert_eq!(classify(&t, s), regs(&[I, S]));
        // float, padding, double.
        let s = st(&mut t, &[fl, db]);
        assert_eq!(classify(&t, s), regs(&[S, S]));
        let s = st(&mut t, &[ch]);
        assert_eq!(classify(&t, s), regs(&[I]));
        assert_eq!(pieces(&[I], 1), vec![Piece { ty: Type::I64, offset: 0, bytes: 1 }]);
        let p = t.pointer_to(QualType::new(int));
        let s = st(&mut t, &[p, ch]);
        assert_eq!(classify(&t, s), regs(&[I, I]));
    }

    #[test]
    fn large_aggregates_are_memory() {
        let mut t = TypeCtx::new();
        let (long, db, ch) = (t.long, t.double, t.char_);
        let s = st(&mut t, &[long, long, long]);
        assert_eq!(classify(&t, s), Some(AggClass::Memory));
        let s = st(&mut t, &[db, db, ch]);
        assert_eq!(classify(&t, s), Some(AggClass::Memory));
        let a = t.array_of(QualType::new(ch), Some(17));
        let s = st(&mut t, &[a]);
        assert_eq!(classify(&t, s), Some(AggClass::Memory));
        let a = t.array_of(QualType::new(ch), Some(16));
        let s = st(&mut t, &[a]);
        assert_eq!(classify(&t, s), regs(&[I, I]));
    }

    #[test]
    fn nested_arrays_unions_bitfields() {
        let mut t = TypeCtx::new();
        let (int, long, fl, db, ch) = (t.int, t.long, t.float, t.double, t.char_);
        // struct { struct { float x, y; } p; double d; }
        let inner = st(&mut t, &[fl, fl]);
        let s = st(&mut t, &[inner, db]);
        assert_eq!(classify(&t, s), regs(&[S, S]));
        // union { double d; long l; } -> INTEGER
        let u = record(&mut t, true, &[(db, None), (long, None)]);
        assert_eq!(classify(&t, u), regs(&[I]));
        // union { float f[4]; double d; } -> SSE, SSE
        let fa = t.array_of(QualType::new(fl), Some(4));
        let u = record(&mut t, true, &[(fa, None), (db, None)]);
        assert_eq!(classify(&t, u), regs(&[S, S]));
        // struct { double d; int a : 3; }: the bit-field makes eightbyte 1 INTEGER.
        let s = record(&mut t, false, &[(db, None), (int, Some(3))]);
        assert_eq!(classify(&t, s), regs(&[S, I]));
        // struct { char c[3]; } -> 3-byte INTEGER piece.
        let a3 = t.array_of(QualType::new(ch), Some(3));
        let s = st(&mut t, &[a3]);
        assert_eq!(classify(&t, s), regs(&[I]));
        assert_eq!(pieces(&[I], 3)[0].bytes, 3);
        // A bit-field inside the first eightbyte only.
        let s = record(&mut t, false, &[(int, Some(7)), (db, None)]);
        assert_eq!(classify(&t, s), regs(&[I, S]));
        // struct { long a; long : 64; }: the unnamed bit-field is padding
        // (members without a name stand for the unnamed bit-field here).
        let r = t.new_record(None, false);
        t.complete_record(
            r,
            vec![
                FieldDecl { name: Some(frc_ast::Symbol(0)), ty: QualType::new(long), bit_width: None },
                FieldDecl { name: None, ty: QualType::new(long), bit_width: Some(64) },
            ],
        );
        let s = t.record_type(r);
        assert_eq!(t.size_of(s), Some(16));
        assert_eq!(classify(&t, s), regs(&[I, N]));
        assert_eq!(pieces(&[I, N], 16).len(), 1);
        // Empty struct (GNU extension): nothing is passed.
        let s = st(&mut t, &[]);
        assert_eq!(classify(&t, s), regs(&[]));
        // Incomplete record.
        let r = t.new_record(None, false);
        let inc = t.record_type(r);
        assert_eq!(classify(&t, inc), None);
        let _ = (IntKind::Int, named_record(&mut t, false, &[], false));
    }

    #[test]
    fn register_exhaustion_never_splits() {
        let two_int = [Piece { ty: Type::I64, offset: 0, bytes: 8 }, Piece { ty: Type::I64, offset: 8, bytes: 8 }];
        let mut r = RegState { int: 5, sse: 0 };
        assert!(!r.aggregate(&two_int), "needs 2 integer registers, 1 left");
        assert_eq!(r.int, 5, "no register consumed by a memory aggregate");
        r.scalar(Type::I32);
        assert_eq!(r.int, 6);
        let mixed = [Piece { ty: Type::F64, offset: 0, bytes: 8 }, Piece { ty: Type::I64, offset: 8, bytes: 8 }];
        let mut r = RegState { int: 6, sse: 0 };
        assert!(!r.aggregate(&mixed));
        assert_eq!(r.sse, 0);
        let mut r = RegState { int: 0, sse: 7 };
        assert!(r.aggregate(&mixed));
        assert_eq!((r.int, r.sse), (1, 8));
        r.scalar(Type::F64);
        assert_eq!(r.sse, 8);
    }

    /// The complex types (G13, as gcc 15 passes them): `_Complex float` is
    /// one SSE eightbyte, `_Complex double` two; `_Complex long double` on
    /// its own is `COMPLEX_X87`, in a record (32 bytes or more) `MEMORY`.
    #[test]
    fn complex_types() {
        use frc_sema::types::FloatKind;
        let mut t = TypeCtx::new();
        let (cf, cd, cl) = (t.complex_of(FloatKind::Float), t.complex_of(FloatKind::Double), t.complex_of(FloatKind::LongDouble));
        let (fl, int) = (t.float, t.int);
        assert_eq!(classify(&t, cf), regs(&[S]));
        assert_eq!(pieces(&[S], 8), vec![Piece { ty: Type::F64, offset: 0, bytes: 8 }]);
        assert_eq!(classify(&t, cd), regs(&[S, S]));
        assert_eq!(classify(&t, cl), Some(AggClass::ComplexX87));
        let s = st(&mut t, &[cl]);
        assert_eq!(classify(&t, s), Some(AggClass::Memory));
        // Two `_Complex float`s: SSE, SSE; a float then one at offset 4:
        // SSE, SSE (the imaginary part alone in the second eightbyte).
        let s = st(&mut t, &[cf, cf]);
        assert_eq!(classify(&t, s), regs(&[S, S]));
        let s = st(&mut t, &[fl, cf]);
        assert_eq!(classify(&t, s), regs(&[S, S]));
        assert_eq!(pieces(&[S, S], 12), vec![Piece { ty: Type::F64, offset: 0, bytes: 8 }, Piece { ty: Type::F32, offset: 8, bytes: 4 }]);
        // An int beside a `_Complex float` part: INTEGER wins its eightbyte.
        let s = st(&mut t, &[int, cf]);
        assert_eq!(classify(&t, s), regs(&[I, S]));
        // A `_Complex double` and anything more: over 16 bytes.
        let s = st(&mut t, &[cd, int]);
        assert_eq!(classify(&t, s), Some(AggClass::Memory));
    }

    /// Aggregates with a `long double` (as measured with gcc 13): exactly
    /// one `long double` is X87 (returned in `%st0`); with integers in the
    /// same eightbytes it is INTEGER; otherwise MEMORY.
    #[test]
    fn long_double_aggregates() {
        let mut t = TypeCtx::new();
        let ld = t.long_double;
        let (int, dbl, ch) = (t.int, t.double, t.char_);
        let a = st(&mut t, &[ld]);
        assert_eq!(classify(&t, a), Some(AggClass::X87));
        let b = st(&mut t, &[ch, ld]);
        assert_eq!(classify(&t, b), Some(AggClass::Memory));
        let u = record(&mut t, true, &[(ld, None), (int, None)]);
        assert_eq!(classify(&t, u), Some(AggClass::Memory));
        let ud = record(&mut t, true, &[(ld, None), (dbl, None)]);
        assert_eq!(classify(&t, ud), Some(AggClass::Memory));
        let v = record(&mut t, true, &[(ld, None), (ld, None)]);
        assert_eq!(classify(&t, v), Some(AggClass::X87));
        let arr = t.array_of(QualType::new(ld), Some(1));
        let inner = st(&mut t, &[arr]);
        let w = st(&mut t, &[inner]);
        assert_eq!(classify(&t, w), Some(AggClass::X87));
        let d = st(&mut t, &[dbl, ld]);
        assert_eq!(classify(&t, d), Some(AggClass::Memory));
        // INTEGER wins over X87/X87UP in an eightbyte (merge rule (d)
        // before (e)): two INTEGER eightbytes.
        let longs = t.array_of(QualType::new(t.long), Some(2));
        let ul = record(&mut t, true, &[(ld, None), (longs, None)]);
        assert_eq!(classify(&t, ul), regs(&[I, I]));
        let (flt, ush, lng) = (t.float, t.ushort, t.long);
        let t0 = st(&mut t, &[flt, lng]);
        let t0a = t.array_of(QualType::new(t0), Some(1));
        let fuzz19 = record(&mut t, true, &[(ush, None), (t0a, None), (ld, None)]);
        assert_eq!(classify(&t, fuzz19), regs(&[I, I]));
        // SSE with X87 is MEMORY.
        let dbls = t.array_of(QualType::new(dbl), Some(2));
        let ud2 = record(&mut t, true, &[(ld, None), (dbls, None)]);
        assert_eq!(classify(&t, ud2), Some(AggClass::Memory));
        // A member that is MEMORY on its own makes the whole MEMORY (gcc
        // classifies members recursively; fuzz seed 1285); a member of
        // class X87 merges like its eightbytes.
        let ints = t.array_of(QualType::new(int), Some(4));
        let ptr = t.pointer_to(QualType::new(t.void));
        let seed1285 = record(&mut t, true, &[(ints, None), (ptr, None), (u, None)]);
        assert_eq!(classify(&t, seed1285), Some(AggClass::Memory));
        let with_x87 = record(&mut t, true, &[(ints, None), (a, None)]);
        assert_eq!(classify(&t, with_x87), regs(&[I, I]));
        let two = t.array_of(QualType::new(ld), Some(2));
        let s2 = st(&mut t, &[two]);
        assert_eq!(classify(&t, s2), Some(AggClass::Memory));
        // A flexible array member is ignored, also when its element is
        // MEMORY on its own (gcc: `struct { long n; struct Big fam[]; }`
        // and `struct { long n; struct { char; long double; } fam[]; }`
        // are INTEGER, passed in rdi).
        let big = st(&mut t, &[lng, lng, lng]);
        let fam_big = t.array_of(QualType::new(big), None);
        let with_fam = st(&mut t, &[lng, fam_big]);
        assert_eq!(classify(&t, with_fam), regs(&[I]));
        let fam_b = t.array_of(QualType::new(b), None);
        let with_fam_ld = st(&mut t, &[lng, fam_b]);
        assert_eq!(classify(&t, with_fam_ld), regs(&[I, N]));
    }

    /// A `long double` (class X87) is passed in memory and takes neither an
    /// SSE nor an integer register, so later aggregates still fit
    /// (`void f(long double, struct { double a, b; })` passes the struct in
    /// `xmm0`/`xmm1` with gcc).
    #[test]
    fn long_double_takes_no_register() {
        let mut r = RegState::default();
        for _ in 0..10 {
            r.scalar(Type::F80);
        }
        assert_eq!((r.int, r.sse), (0, 0));
        let two_sse = [Piece { ty: Type::F64, offset: 0, bytes: 8 }, Piece { ty: Type::F64, offset: 8, bytes: 8 }];
        let mut r = RegState { int: 0, sse: 6 };
        r.scalar(Type::F80);
        assert!(r.aggregate(&two_sse));
        assert_eq!(r.sse, 8);
    }
}

//! Peephole simplifications (instcombine-style). Every rewrite is an exact
//! identity in two's-complement / IEEE semantics; see the tests.

use super::{replace_uses, wrap, zext_bits};
use crate::FunctionPass;
use frc_ir::{CastOp, Function, GlobalInit, GlobalRef, Inst, InstKind, IntBinOp, IntCC, IntUnOp, Linkage, Module, Type, Value, ValueDef};
use std::collections::HashMap;

#[derive(Debug, Default)]
pub struct InstCombine;

impl FunctionPass for InstCombine {
    fn name(&self) -> &'static str {
        "instcombine"
    }

    fn run(&self, f: &mut Function, m: &Module) -> bool {
        let mut replace: HashMap<Value, Value> = HashMap::new();
        let uses = use_counts(f);
        let mut changed = false;
        for b in f.layout.clone() {
            let insts = f.block(b).insts.clone();
            let mut out: Vec<Inst> = Vec::with_capacity(insts.len());
            for i in insts {
                {
                    let d = f.inst_mut(i);
                    for op in d.kind.operands_mut() {
                        while let Some(&r) = replace.get(op) {
                            *op = r;
                        }
                    }
                }
                match simplify(f, m, &uses, i, &mut out) {
                    Action::Keep => out.push(i),
                    Action::Replace(v) => {
                        let r = f.inst(i).result.expect("replaced inst has a result");
                        replace.insert(r, v);
                        changed = true;
                    }
                    Action::Rewrite(kind) => {
                        f.inst_mut(i).kind = kind;
                        out.push(i);
                        changed = true;
                    }
                }
            }
            f.block_mut(b).insts = out;
        }
        replace_uses(f, &replace);
        changed
    }
}

enum Action {
    Keep,
    Replace(Value),
    Rewrite(InstKind),
}

/// Uses of every value when the pass starts (values it creates have no
/// entry). Rewrites change them as the pass goes; they only decide
/// whether a rewrite pays, never whether it is correct.
fn use_counts(f: &Function) -> Vec<u32> {
    let mut n = vec![0u32; f.values.len()];
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            for v in f.inst(i).kind.operands() {
                n[v.index()] += 1;
            }
        }
        if let Some(t) = f.terminator(b) {
            for v in t.operands() {
                n[v.index()] += 1;
            }
        }
    }
    n
}

fn const_of(f: &Function, v: Value) -> Option<i64> {
    match f.value_def(v) {
        ValueDef::Inst(i) => match f.inst(i).kind {
            InstKind::Iconst(c) => Some(c),
            _ => None,
        },
        ValueDef::Param(..) => None,
    }
}

fn def_of(f: &Function, v: Value) -> Option<&InstKind> {
    match f.value_def(v) {
        ValueDef::Inst(i) if (i.index()) < f.insts.len() => Some(&f.inst(i).kind),
        _ => None,
    }
}

/// Create a constant just before the instruction being simplified.
fn mk_const(f: &mut Function, out: &mut Vec<Inst>, ty: Type, v: i64) -> Value {
    let (inst, r) = f.create_inst(InstKind::Iconst(wrap(i128::from(v), ty)), Some(ty));
    out.push(inst);
    r.expect("result")
}

/// What a load of `ty` at byte `off` of global `g` reads, when the program
/// cannot change it (audit R7): `g` is a `static` (`Local`), `const`,
/// non-weak, non-thread-local object defined in this module, the bytes lie
/// inside it and none of them belongs to a relocation (8 bytes from each
/// relocation's offset are treated as its, which covers every size).
/// Integers only (an `i1` is not read from memory as such). An exported
/// `const` object is left alone: in a shared library another definition
/// may take its place (the backends' interposition rule).
fn const_load(m: &Module, g: GlobalRef, off: i64, ty: Type) -> Option<i64> {
    let gl = m.globals.get(g.index())?;
    if !gl.is_const || gl.thread_local || gl.sym.weak || gl.linkage != Linkage::Local || !ty.is_int() || ty == Type::I1 {
        return None;
    }
    let n = u64::from(ty.bits() / 8);
    let off = u64::try_from(off).ok()?;
    if off.checked_add(n)? > gl.size {
        return None;
    }
    let mut v = 0u64;
    match gl.init.as_ref()? {
        GlobalInit::Zero => {}
        GlobalInit::Bytes { bytes, relocs } => {
            if relocs.iter().any(|r| r.offset < off + n && off < r.offset.saturating_add(8)) {
                return None;
            }
            for k in 0..n {
                let b = *bytes.get(usize::try_from(off + k).ok()?)?;
                v |= u64::from(b) << (8 * k);
            }
        }
    }
    Some(ty.canonical_int(v as i64))
}

/// `2^bits - 1` for `bits` below 64.
fn low_mask(bits: u32) -> u64 {
    (1u64 << bits) - 1
}

/// Are the bits of `v` from bit `bits` up known to be zero? Exact only:
/// a zero-extension from at most `bits` bits, an `and` with a mask that
/// fits (or of an operand that is), an unsigned shift right by at least
/// the excess width, and `or`/`xor`/`select` of two such values (up to
/// `depth` definitions deep).
fn upper_bits_zero(f: &Function, v: Value, bits: u32, depth: u32) -> bool {
    let w = f.value_type(v).bits();
    if bits >= w {
        return true;
    }
    if depth == 0 {
        return false;
    }
    match def_of(f, v) {
        Some(InstKind::Iconst(c)) => zext_bits(*c, f.value_type(v)) <= low_mask(bits),
        Some(InstKind::Cast { op: CastOp::Zext, arg }) => f.value_type(*arg).bits() <= bits,
        Some(&InstKind::IntBinary { op: IntBinOp::And, lhs, rhs }) => upper_bits_zero(f, lhs, bits, depth - 1) || upper_bits_zero(f, rhs, bits, depth - 1),
        Some(&InstKind::IntBinary { op: IntBinOp::Ushr, rhs, .. }) => const_of(f, rhs).is_some_and(|k| (u64::from(w - bits)..u64::from(w)).contains(&zext_bits(k, f.value_type(v)))),
        Some(&InstKind::IntBinary { op: IntBinOp::Or | IntBinOp::Xor, lhs, rhs }) => upper_bits_zero(f, lhs, bits, depth - 1) && upper_bits_zero(f, rhs, bits, depth - 1),
        Some(&InstKind::Select { then, els, .. }) => upper_bits_zero(f, then, bits, depth - 1) && upper_bits_zero(f, els, bits, depth - 1),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Rotates (audit R1)
//
// `(x << a) | (x >> b)` is replaced by a rotate only where the two agree
// for every count, with the counts taken modulo the width as both
// backends shift: nothing relies on C leaving a shift by the width or more
// undefined. With `a + b ≡ 0 (mod w)` the two effective counts are both 0
// (`x | x`: `x`, a rotate by 0) or add up to `w` (`x` rotated left by `a`).
// `^` and `+` agree with `|` only when the counts are not both 0: constant
// counts. The counts are compared as linear forms of one value.

/// A shift count as `coef · base + off`, known modulo `2^bits`, with an
/// upper bound on its unsigned value when one is known.
#[derive(Clone, Copy, Debug)]
struct Count {
    base: Option<Value>,
    coef: i64,
    off: i64,
    bits: u32,
    max: Option<u64>,
}

/// `x ≡ y (mod 2^bits)`.
fn congruent(x: i64, y: i64, bits: u32) -> bool {
    bits == 0 || (x.wrapping_sub(y) as u64) << (64 - bits.min(64)) == 0
}

fn combine(a: Count, b: Count, sign: i64) -> Option<Count> {
    let base = match (a.base, b.base) {
        (Some(x), Some(y)) if x != y => return None,
        (x, y) => x.or(y),
    };
    let coef = a.coef.wrapping_add(sign.wrapping_mul(b.coef));
    Some(Count { base: if coef == 0 { None } else { base }, coef, off: a.off.wrapping_add(sign.wrapping_mul(b.off)), bits: a.bits.min(b.bits), max: None })
}

/// The form of the count `v`, up to `depth` definitions deep: constants,
/// `add`, `sub`, `ineg`, integer extensions and truncations (the value
/// modulo the narrower width) and `and` with `2^j - 1` (modulo `2^j`).
fn count_form(f: &Function, v: Value, depth: u32) -> Count {
    let ty = f.value_type(v);
    let w = ty.bits();
    let leaf = Count { base: Some(v), coef: 1, off: 0, bits: w, max: None };
    if depth == 0 {
        return leaf;
    }
    match def_of(f, v) {
        Some(&InstKind::Iconst(c)) => Count { base: None, coef: 0, off: c, bits: w, max: Some(zext_bits(c, ty)) },
        Some(&InstKind::Cast { op: op @ (CastOp::Zext | CastOp::Sext | CastOp::Trunc), arg }) if f.value_type(arg).is_int() && f.value_type(arg).bits() >= 8 => {
            let a = count_form(f, arg, depth - 1);
            let from = f.value_type(arg).bits();
            let max = match op {
                CastOp::Zext => a.max,
                CastOp::Sext => a.max.filter(|&m| m < 1u64 << (from - 1)),
                _ => a.max.filter(|&m| w >= 64 || m <= low_mask(w)),
            };
            Count { bits: a.bits.min(w), max, ..a }
        }
        Some(&InstKind::IntBinary { op: op @ (IntBinOp::Add | IntBinOp::Sub), lhs, rhs }) => {
            combine(count_form(f, lhs, depth - 1), count_form(f, rhs, depth - 1), if op == IntBinOp::Add { 1 } else { -1 }).map_or(leaf, |c| Count { bits: c.bits.min(w), ..c })
        }
        Some(&InstKind::Ineg(a)) => {
            let c = count_form(f, a, depth - 1);
            Count { coef: c.coef.wrapping_neg(), off: c.off.wrapping_neg(), max: None, ..c }
        }
        Some(&InstKind::IntBinary { op: IntBinOp::And, lhs, rhs }) => match const_of(f, rhs).map(|m| zext_bits(m, ty)) {
            Some(m) if m != 0 && m & m.wrapping_add(1) == 0 => {
                let c = count_form(f, lhs, depth - 1);
                Count { bits: c.bits.min(m.trailing_ones()), max: Some(m), ..c }
            }
            Some(m) => Count { max: Some(m), ..leaf },
            None => leaf,
        },
        _ => leaf,
    }
}

/// `shl X, a` and an unsigned shift right `X >> b` (`ushr`, or `sshr`
/// when the sign bit of `X` is zero), in either order: `(X, a, b)`.
fn shift_pair(f: &Function, lhs: Value, rhs: Value) -> Option<(Value, Value, Value)> {
    let get = |l: Value, r: Value| -> Option<(Value, Value, Value)> {
        let &InstKind::IntBinary { op: IntBinOp::Shl, lhs: x, rhs: a } = def_of(f, l)? else { return None };
        let &InstKind::IntBinary { op: sop @ (IntBinOp::Ushr | IntBinOp::Sshr), lhs: x2, rhs: b } = def_of(f, r)? else { return None };
        let w = f.value_type(x).bits();
        (x == x2 && (sop == IntBinOp::Ushr || upper_bits_zero(f, x, w - 1, 4))).then_some((x, a, b))
    };
    get(lhs, rhs).or_else(|| get(rhs, lhs))
}

/// Is `(X << a) op (X >> b)`, shifts of width `w` (counts modulo `w`), the
/// rotate left by `a` of `X`'s low `n` bits for every count (`n` = `w`, or
/// `X` zero from bit `n` up)?
fn is_rotate(f: &Function, op: IntBinOp, a: Value, b: Value, n: u32, w: u32) -> bool {
    let (fa, fb) = (count_form(f, a, 6), count_form(f, b, 6));
    let Some(s) = combine(fa, fb, 1) else { return false };
    let ln = n.trailing_zeros();
    // a + b ≡ 0 (mod n), whatever the counts are.
    if s.base.is_some() || s.bits < ln || !congruent(s.off, 0, ln) {
        return false;
    }
    let ty = f.value_type(a);
    let consts = const_of(f, a).zip(const_of(f, b)).map(|(x, y)| (zext_bits(x, ty), zext_bits(y, ty)));
    if n == w {
        // The effective counts are both 0 or add up to w.
        return op == IntBinOp::Or || consts.is_some_and(|(x, _)| x % u64::from(w) != 0);
    }
    // Narrow: shifts of the zero-extended value. Constants in 0..=n adding
    // up to n: exact for every op (`X >> n` is 0). Variable counts both
    // below n (masks): they add up to 0 or n, and 0 is right for `or` only.
    if let Some((x, y)) = consts {
        return x + y == u64::from(n);
    }
    let below = |c: Count| c.max.is_some_and(|m| m < u64::from(n));
    op == IntBinOp::Or && below(fa) && below(fb)
}

/// Is the count `v` its form's base itself modulo `n` (`n`, `n & 31`)?
fn plain_count(f: &Function, v: Value, n: u32) -> bool {
    let c = count_form(f, v, 6);
    let ln = n.trailing_zeros();
    c.base.is_some() && c.coef == 1 && c.bits >= ln && congruent(c.off, 0, ln)
}

/// A rotate of a value of `w` bits by `cnt`, without what the modulo-`w`
/// count makes redundant: `and n, 2^j - 1` (2^j ≥ w) is `n`; `ineg n` and
/// `sub k·w, n` rotate the other way by `n`.
fn canonical_rotate(f: &Function, mut op: IntBinOp, mut cnt: Value, w: u32) -> (IntBinOp, Value) {
    let flip = |op| if op == IntBinOp::Rotl { IntBinOp::Rotr } else { IntBinOp::Rotl };
    let ty = f.value_type(cnt);
    for _ in 0..4 {
        match def_of(f, cnt) {
            Some(&InstKind::IntBinary { op: IntBinOp::And, lhs, rhs }) if const_of(f, rhs).map(|m| zext_bits(m, ty)).is_some_and(|m| m & m.wrapping_add(1) == 0 && m.trailing_ones() >= w.trailing_zeros()) => cnt = lhs,
            Some(&InstKind::Ineg(n)) => (op, cnt) = (flip(op), n),
            Some(&InstKind::IntBinary { op: IntBinOp::Sub, lhs, rhs }) if const_of(f, lhs).is_some_and(|k| zext_bits(k, ty) % u64::from(w) == 0) => (op, cnt) = (flip(op), rhs),
            _ => break,
        }
    }
    (op, cnt)
}

/// The rotate for `(X << a) | (X >> b)` known to be one: left by `a`,
/// or right by `b` when `b` is the plain count and `a` is not (`(w >> c)
/// | (w << (64 - c))` is `rotr w, c`).
fn rotate_of(f: &Function, a: Value, b: Value, n: u32) -> (IntBinOp, Value) {
    if const_of(f, a).is_none() && !plain_count(f, a, n) && plain_count(f, b, n) {
        (IntBinOp::Rotr, b)
    } else {
        (IntBinOp::Rotl, a)
    }
}

/// `k == 0 ? x : rotate(x, c)` where `k == 0` makes `c` a multiple of the
/// width (`ROL64`'s guard): the rotate gives `x` then, so it is the value.
fn guarded_rotate(f: &Function, cond: Value, then: Value, els: Value) -> Option<Value> {
    let &InstKind::Icmp { cc, lhs: k, rhs: z } = def_of(f, cond)? else { return None };
    if const_of(f, z) != Some(0) {
        return None;
    }
    let (x, rot) = match cc {
        IntCC::Eq => (then, els),
        IntCC::Ne => (els, then),
        _ => return None,
    };
    let &InstKind::IntBinary { op: IntBinOp::Rotl | IntBinOp::Rotr, lhs, rhs: cnt } = def_of(f, rot)? else { return None };
    let ln = f.value_type(rot).bits().trailing_zeros();
    let c = count_form(f, cnt, 6);
    let zero_count = cnt == k || (c.base == Some(k) && c.bits >= ln && congruent(c.off, 0, ln));
    (lhs == x && zero_count).then_some(rot)
}

/// A rotate by a constant becomes `rotl` by the count modulo the width
/// (none: the operand); a variable count loses what is redundant modulo
/// the width (`canonical_rotate`).
fn rotate_count(f: &mut Function, out: &mut Vec<Inst>, op: IntBinOp, lhs: Value, rhs: Value, ty: Type) -> Action {
    let w = u64::from(ty.bits());
    if let Some(k) = const_of(f, rhs) {
        let kk = zext_bits(k, ty) % w;
        let left = if op == IntBinOp::Rotl { kk } else { (w - kk) % w };
        if left == 0 {
            return Action::Replace(lhs);
        }
        if op == IntBinOp::Rotl && left == zext_bits(k, ty) {
            return Action::Keep;
        }
        let c = mk_const(f, out, ty, left as i64);
        return Action::Rewrite(InstKind::IntBinary { op: IntBinOp::Rotl, lhs, rhs: c });
    }
    let (op2, cnt) = canonical_rotate(f, op, rhs, ty.bits());
    if (op2, cnt) == (op, rhs) {
        Action::Keep
    } else {
        Action::Rewrite(InstKind::IntBinary { op: op2, lhs, rhs: cnt })
    }
}

// ---------------------------------------------------------------------------
// Load combining (audit R2b)
//
// `p[0] | p[1] << 8 | p[2] << 16 | (u32)p[3] << 24` (little-endian) and
// `(u32)p[0] << 24 | ... | p[3]` (big-endian), also with `^` or `+`, and in
// 16 and 64 bits, read bytes one at a time; one load of the whole (with
// `bswap` for big-endian order) reads the same bytes. FIR's memory is
// little-endian (the front end lays data out that way for every target).
// The rule applies when:
// * every piece is a non-volatile load (possibly byte-swapped,
//   zero-extended, shifted left by a multiple of 8 without losing bits)
//   from one base address at constant offsets;
// * the pieces cover a run of 2, 4 or 8 bytes of the value, each bit once
//   (then `|`, `^` and `+` agree), in one byte order;
// * every load is in this block, before the instruction, and nothing from
//   the first of them on may write memory or order accesses (a store, a
//   call, `memcpy`, an atomic access, a fence, `asm`, a volatile access:
//   every instruction that is not pure). The wide load then reads what the
//   byte loads read; it covers exactly their bytes, so it cannot fault
//   where they did not. x86 loads need no alignment, and neither backend
//   claims any for a load.
// Inner `|`s are combined first (`p[0] | p[1] << 8` becomes a 16-bit
// load); the outer ones take such loads as pieces.
// ---------------------------------------------------------------------------

/// `bytes` bytes loaded by `load` from `base + off` (in memory order, or
/// reversed when `rev`), at bit `shift` of the value being built.
#[derive(Debug, Clone, Copy)]
struct Piece {
    load: Inst,
    base: Value,
    off: i64,
    bytes: u32,
    rev: bool,
    shift: u32,
}

/// The base and constant offset of the address `ptr + offset`.
fn address(f: &Function, ptr: Value, offset: i32) -> (Value, i64) {
    let (mut p, mut off) = (ptr, i64::from(offset));
    for _ in 0..4 {
        let Some(&InstKind::PtrAdd { ptr: b, offset: o }) = def_of(f, p) else { break };
        let Some(next) = const_of(f, o).and_then(|k| off.checked_add(k)) else { break };
        (p, off) = (b, next);
    }
    (p, off)
}

/// `v` as a non-volatile load of 1, 2, 4 or 8 bytes, or a `bswap` of one.
fn load_piece(f: &Function, v: Value) -> Option<Piece> {
    let (v, rev) = match def_of(f, v) {
        Some(&InstKind::IntUnary { op: IntUnOp::Bswap, arg }) => (arg, true),
        _ => (v, false),
    };
    let ValueDef::Inst(i) = f.value_def(v) else { return None };
    let InstKind::Load { ptr, offset, volatile: false } = f.inst(i).kind else { return None };
    let bytes = match f.value_type(v) {
        Type::I8 => 1,
        Type::I16 => 2,
        Type::I32 => 4,
        Type::I64 => 8,
        _ => return None,
    };
    let (base, off) = address(f, ptr, offset);
    Some(Piece { load: i, base, off, bytes, rev, shift: 0 })
}

/// Adds the pieces `v` is made of to `acc`: loads, zero-extended, shifted
/// left by multiples of 8 (no bit shifted out of its type), combined with
/// `or`, `xor` or `add`. False when `v` is anything else.
fn pieces(f: &Function, v: Value, depth: u32, acc: &mut Vec<Piece>) -> bool {
    if depth == 0 || acc.len() >= 8 {
        return false;
    }
    if let Some(p) = load_piece(f, v) {
        acc.push(p);
        return true;
    }
    let ty = f.value_type(v);
    match def_of(f, v) {
        Some(&InstKind::IntBinary { op: IntBinOp::Or | IntBinOp::Xor | IntBinOp::Add, lhs, rhs }) => pieces(f, lhs, depth - 1, acc) && pieces(f, rhs, depth - 1, acc),
        Some(&InstKind::Cast { op: CastOp::Zext, arg }) => pieces(f, arg, depth - 1, acc),
        Some(&InstKind::IntBinary { op: IntBinOp::Shl, lhs, rhs }) => {
            let Some(k) = const_of(f, rhs).map(|k| zext_bits(k, ty)) else { return false };
            if k % 8 != 0 || k >= u64::from(ty.bits()) {
                return false;
            }
            let start = acc.len();
            if !pieces(f, lhs, depth - 1, acc) {
                return false;
            }
            acc[start..].iter_mut().all(|p| {
                p.shift += k as u32;
                p.shift + 8 * p.bytes <= ty.bits()
            })
        }
        _ => false,
    }
}

/// Every piece's load is in `out` (this block, before the instruction
/// being simplified), and every instruction from the first of them on is
/// pure.
fn loads_ready(f: &Function, out: &[Inst], ps: &[Piece]) -> bool {
    let mut missing: Vec<Inst> = ps.iter().map(|p| p.load).collect();
    missing.sort_unstable();
    missing.dedup();
    for &i in out.iter().rev() {
        if let Some(k) = missing.iter().position(|&l| l == i) {
            missing.swap_remove(k);
            if missing.is_empty() {
                return true;
            }
        } else if !f.inst(i).kind.is_pure() {
            return false;
        }
    }
    false
}

/// `lhs op rhs` (`op` one of `or`, `xor`, `add`, of type `ty`) as one load
/// of the bytes it puts together (see the section comment), built before
/// the instruction: the load, `bswap` for big-endian order, `zext` when the
/// bytes are fewer than the type's, `shl` when they do not start at bit 0.
fn combine_loads(f: &mut Function, out: &mut Vec<Inst>, lhs: Value, rhs: Value, ty: Type) -> Option<Value> {
    let mut ps = Vec::new();
    if !(pieces(f, lhs, 12, &mut ps) && pieces(f, rhs, 12, &mut ps)) || ps.len() < 2 {
        return None;
    }
    let base = ps[0].base;
    if ps.iter().any(|p| p.base != base) {
        return None;
    }
    ps.sort_by_key(|p| p.shift);
    let lo = ps[0].shift;
    let mut end = lo;
    for p in &ps {
        if p.shift != end {
            return None;
        }
        end += 8 * p.bytes;
    }
    let n = (end - lo) / 8;
    if !matches!(n, 2 | 4 | 8) {
        return None;
    }
    let lty = Type::int_of_bits(8 * n)?;
    let first = ps.iter().map(|p| p.off).min()?;
    let at = |p: &Piece| p.off - first;
    let little = ps.iter().all(|p| (!p.rev || p.bytes == 1) && 8 * at(p) == i64::from(p.shift - lo));
    let big = ps.iter().all(|p| (p.rev || p.bytes == 1) && 8 * (i64::from(n) - i64::from(p.bytes) - at(p)) == i64::from(p.shift - lo));
    if !little && !big {
        return None;
    }
    let offset = i32::try_from(first).ok()?;
    if !loads_ready(f, out, &ps) {
        return None;
    }
    let mut emit = |f: &mut Function, kind: InstKind, t: Type| {
        let (inst, r) = f.create_inst(kind, Some(t));
        out.push(inst);
        r.expect("result")
    };
    let mut v = emit(f, InstKind::Load { ptr: base, offset, volatile: false }, lty);
    if !little {
        v = emit(f, InstKind::IntUnary { op: IntUnOp::Bswap, arg: v }, lty);
    }
    if lty != ty {
        v = emit(f, InstKind::Cast { op: CastOp::Zext, arg: v }, ty);
    }
    if lo > 0 {
        let c = emit(f, InstKind::Iconst(i64::from(lo)), ty);
        v = emit(f, InstKind::IntBinary { op: IntBinOp::Shl, lhs: v, rhs: c }, ty);
    }
    Some(v)
}

fn simplify(f: &mut Function, m: &Module, uses: &[u32], i: Inst, out: &mut Vec<Inst>) -> Action {
    let kind = f.inst(i).kind.clone();
    let Some(r) = f.inst(i).result else {
        // Store: fold constant ptr_add offsets into the addressing mode.
        if let InstKind::Store { value, ptr, offset, volatile } = kind {
            if let Some(InstKind::PtrAdd { ptr: base, offset: off }) = def_of(f, ptr).cloned() {
                if let Some(k) = const_of(f, off) {
                    if let Ok(new) = i32::try_from(i64::from(offset) + k) {
                        return Action::Rewrite(InstKind::Store { value, ptr: base, offset: new, volatile });
                    }
                }
            }
        }
        return Action::Keep;
    };
    let ty = f.value_type(r);
    // Vector instructions (made by the vectorizer) are left alone: the
    // identities below would make scalar constants of vector type.
    if ty.is_vector() {
        return Action::Keep;
    }
    match kind {
        InstKind::IntBinary { op, mut lhs, mut rhs } => {
            if lhs == rhs {
                match op {
                    IntBinOp::Sub | IntBinOp::Xor => return Action::Rewrite(InstKind::Iconst(0)),
                    IntBinOp::And | IntBinOp::Or => return Action::Replace(lhs),
                    _ => {}
                }
            }
            if op.is_commutative() && const_of(f, lhs).is_some() && const_of(f, rhs).is_none() {
                std::mem::swap(&mut lhs, &mut rhs);
                return Action::Rewrite(InstKind::IntBinary { op, lhs, rhs });
            }
            // Bytes loaded one at a time and put together, as one load
            // (audit R2b).
            if matches!(op, IntBinOp::Or | IntBinOp::Xor | IntBinOp::Add) && matches!(ty, Type::I16 | Type::I32 | Type::I64) && !crate::disabled("load-combine") {
                if let Some(v) = combine_loads(f, out, lhs, rhs, ty) {
                    return Action::Replace(v);
                }
            }
            // `(x << a) | (x >> b)` (also `^`, `+`) as a rotate (audit R1).
            if matches!(op, IntBinOp::Or | IntBinOp::Xor | IntBinOp::Add) && ty != Type::I1 && !crate::disabled("rotates") {
                if let Some((x, a, b)) = shift_pair(f, lhs, rhs) {
                    let w = ty.bits();
                    if is_rotate(f, op, a, b, w, w) {
                        let (rop, cnt) = rotate_of(f, a, b, w);
                        let (rop, cnt) = canonical_rotate(f, rop, cnt, w);
                        return Action::Rewrite(InstKind::IntBinary { op: rop, lhs: x, rhs: cnt });
                    }
                }
            }
            if matches!(op, IntBinOp::Rotl | IntBinOp::Rotr) {
                return rotate_count(f, out, op, lhs, rhs, ty);
            }
            let Some(k) = const_of(f, rhs) else { return Action::Keep };
            let ku = zext_bits(k, ty);
            // Division and remainder by a constant without a divide
            // instruction (`divconst.rs`; unsigned powers of two below).
            let unsigned_pow2 = matches!(op, IntBinOp::Udiv | IntBinOp::Urem) && ku.is_power_of_two();
            if matches!(op, IntBinOp::Sdiv | IntBinOp::Srem | IntBinOp::Udiv | IntBinOp::Urem) && !unsigned_pow2 && !crate::disabled("div-const") {
                if let Some(rw) = super::divconst::expand(f, out, op, lhs, k, ty) {
                    return match rw {
                        super::divconst::Rewrite::Kind(kind) => Action::Rewrite(kind),
                        super::divconst::Rewrite::Value(v) => Action::Replace(v),
                    };
                }
            }
            // `x & (2^b - 1)` when the bits of `x` from `b` up are zero
            // already (`zext(trunc x)` below makes such masks). `ku` may be
            // all ones (`and.i64 x, -1`): no `ku + 1`, it overflows.
            if op == IntBinOp::And && ku != 0 && ku & ku.wrapping_add(1) == 0 && upper_bits_zero(f, lhs, ku.trailing_ones(), 4) {
                return Action::Replace(lhs);
            }
            match op {
                IntBinOp::Mul if ku > 1 && ku.is_power_of_two() => {
                    let s = mk_const(f, out, ty, i64::from(ku.trailing_zeros()));
                    Action::Rewrite(InstKind::IntBinary { op: IntBinOp::Shl, lhs, rhs: s })
                }
                // The high half of x·2^k (1 <= k <= 63; i64 only).
                IntBinOp::Umulhi if ku > 1 && ku.is_power_of_two() => {
                    let s = mk_const(f, out, ty, i64::from(64 - ku.trailing_zeros()));
                    Action::Rewrite(InstKind::IntBinary { op: IntBinOp::Ushr, lhs, rhs: s })
                }
                IntBinOp::Udiv if ku > 1 && ku.is_power_of_two() => {
                    let s = mk_const(f, out, ty, i64::from(ku.trailing_zeros()));
                    Action::Rewrite(InstKind::IntBinary { op: IntBinOp::Ushr, lhs, rhs: s })
                }
                IntBinOp::Urem if ku.is_power_of_two() => {
                    let m = mk_const(f, out, ty, (ku - 1) as i64);
                    Action::Rewrite(InstKind::IntBinary { op: IntBinOp::And, lhs, rhs: m })
                }
                IntBinOp::Sub if k != 0 => {
                    let n = mk_const(f, out, ty, wrap(-i128::from(k), ty));
                    Action::Rewrite(InstKind::IntBinary { op: IntBinOp::Add, lhs, rhs: n })
                }
                IntBinOp::Add | IntBinOp::And | IntBinOp::Or | IntBinOp::Xor => {
                    // (x op k2) op k  ==>  x op (k2 op k)
                    let Some(InstKind::IntBinary { op: op2, lhs: x, rhs: r2 }) = def_of(f, lhs).cloned() else { return Action::Keep };
                    if op2 != op {
                        return Action::Keep;
                    }
                    let Some(k2) = const_of(f, r2) else { return Action::Keep };
                    let c = match op {
                        IntBinOp::Add => wrap(i128::from(k) + i128::from(k2), ty),
                        IntBinOp::And => wrap(i128::from(k & k2), ty),
                        IntBinOp::Or => wrap(i128::from(k | k2), ty),
                        _ => wrap(i128::from(k ^ k2), ty),
                    };
                    let identity = match op {
                        IntBinOp::And => wrap(-1, ty),
                        _ => 0,
                    };
                    if c == identity {
                        return Action::Replace(x);
                    }
                    let cv = mk_const(f, out, ty, c);
                    Action::Rewrite(InstKind::IntBinary { op, lhs: x, rhs: cv })
                }
                IntBinOp::Shl => {
                    let Some(InstKind::IntBinary { op: IntBinOp::Shl, lhs: x, rhs: r2 }) = def_of(f, lhs).cloned() else { return Action::Keep };
                    let Some(k2) = const_of(f, r2) else { return Action::Keep };
                    let bits = i64::from(ty.bits());
                    let (k, k2) = (zext_bits(k, ty) as i64, zext_bits(k2, ty) as i64);
                    if k >= bits || k2 >= bits {
                        return Action::Keep;
                    }
                    if k + k2 >= bits {
                        return Action::Rewrite(InstKind::Iconst(0));
                    }
                    let cv = mk_const(f, out, ty, k + k2);
                    Action::Rewrite(InstKind::IntBinary { op: IntBinOp::Shl, lhs: x, rhs: cv })
                }
                _ => Action::Keep,
            }
        }
        InstKind::Icmp { cc, lhs, rhs } => {
            if lhs == rhs {
                let v = matches!(cc, IntCC::Eq | IntCC::Sle | IntCC::Sge | IntCC::Ule | IntCC::Uge);
                return Action::Rewrite(InstKind::Iconst(i64::from(v)));
            }
            // Put a constant on the right for eq/ne.
            if matches!(cc, IntCC::Eq | IntCC::Ne) && const_of(f, lhs).is_some() && const_of(f, rhs).is_none() {
                return Action::Rewrite(InstKind::Icmp { cc, lhs: rhs, rhs: lhs });
            }
            let Some(k) = const_of(f, rhs) else { return Action::Keep };
            let t = f.value_type(lhs);
            if zext_bits(k, t) == 0 {
                match cc {
                    IntCC::Ult => return Action::Rewrite(InstKind::Iconst(0)),
                    IntCC::Uge => return Action::Rewrite(InstKind::Iconst(1)),
                    IntCC::Ugt => return Action::Rewrite(InstKind::Icmp { cc: IntCC::Ne, lhs, rhs }),
                    IntCC::Ule => return Action::Rewrite(InstKind::Icmp { cc: IntCC::Eq, lhs, rhs }),
                    IntCC::Eq | IntCC::Ne => {
                        // (a - b) ==/!= 0 is a ==/!= b (subtraction wraps).
                        // Only for a difference nothing else uses: the
                        // backends then compare instead of copying and
                        // subtracting; a difference that stays computed
                        // gives its flags to the branch already (audit R8).
                        if let Some(&InstKind::IntBinary { op: IntBinOp::Sub, lhs: a, rhs: b }) = def_of(f, lhs) {
                            if uses.get(lhs.index()) == Some(&1) {
                                return Action::Rewrite(InstKind::Icmp { cc, lhs: a, rhs: b });
                            }
                        }
                        // (zext/sext b:i1) ==/!= 0
                        if let Some(InstKind::Cast { op: CastOp::Zext | CastOp::Sext, arg }) = def_of(f, lhs).cloned() {
                            if f.value_type(arg) == Type::I1 {
                                if cc == IntCC::Ne {
                                    return Action::Replace(arg);
                                }
                                let one = mk_const(f, out, Type::I1, 1);
                                return Action::Rewrite(InstKind::IntBinary { op: IntBinOp::Xor, lhs: arg, rhs: one });
                            }
                        }
                    }
                    _ => {}
                }
            }
            Action::Keep
        }
        InstKind::Cast { op, arg } => {
            // A rotate of a promoted narrow value (audit R1):
            // `(T)((x << a) | (x >> b))` with `x` a zero-extended `T`.
            if op == CastOp::Trunc && ty.is_int() && ty != Type::I1 && !crate::disabled("rotates") {
                if let Some(&InstKind::IntBinary { op: bop @ (IntBinOp::Or | IntBinOp::Xor | IntBinOp::Add), lhs, rhs }) = def_of(f, arg) {
                    if let Some((xx, a, b)) = shift_pair(f, lhs, rhs) {
                        if let Some(&InstKind::Cast { op: CastOp::Zext, arg: x }) = def_of(f, xx) {
                            let (n, w) = (ty.bits(), f.value_type(xx).bits());
                            if f.value_type(x) == ty && is_rotate(f, bop, a, b, n, w) {
                                let (rop, cnt) = rotate_of(f, a, b, n);
                                let c = match const_of(f, cnt) {
                                    Some(k) => mk_const(f, out, ty, k),
                                    None => {
                                        let (inst, c) = f.create_inst(InstKind::Cast { op: CastOp::Trunc, arg: cnt }, Some(ty));
                                        out.push(inst);
                                        c.expect("result")
                                    }
                                };
                                return Action::Rewrite(InstKind::IntBinary { op: rop, lhs: x, rhs: c });
                            }
                        }
                    }
                }
            }
            let Some(InstKind::Cast { op: op2, arg: a2 }) = def_of(f, arg).cloned() else { return Action::Keep };
            let t2 = f.value_type(a2);
            match (op, op2) {
                (CastOp::Zext, CastOp::Zext) | (CastOp::Sext, CastOp::Zext) => Action::Rewrite(InstKind::Cast { op: CastOp::Zext, arg: a2 }),
                (CastOp::Sext, CastOp::Sext) => Action::Rewrite(InstKind::Cast { op: CastOp::Sext, arg: a2 }),
                (CastOp::Trunc, CastOp::Trunc) => Action::Rewrite(InstKind::Cast { op: CastOp::Trunc, arg: a2 }),
                // zext(trunc x) back to x's type keeps the low bits of x: one
                // `and` instead of two casts (a copy and a 32-bit move in
                // franker-native; R6 of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md).
                (CastOp::Zext, CastOp::Trunc) if t2 == ty && ty.is_int() => {
                    let m = mk_const(f, out, ty, low_mask(f.value_type(arg).bits()) as i64);
                    Action::Rewrite(InstKind::IntBinary { op: IntBinOp::And, lhs: a2, rhs: m })
                }
                (CastOp::Trunc, CastOp::Zext | CastOp::Sext) => {
                    if t2 == ty {
                        Action::Replace(a2)
                    } else if t2.bits() > ty.bits() {
                        Action::Rewrite(InstKind::Cast { op: CastOp::Trunc, arg: a2 })
                    } else {
                        Action::Rewrite(InstKind::Cast { op: op2, arg: a2 })
                    }
                }
                _ => Action::Keep,
            }
        }
        InstKind::Select { then, els, .. } if then == els => Action::Replace(then),
        InstKind::Select { cond, then, els } if !crate::disabled("rotates") => guarded_rotate(f, cond, then, els).map_or(Action::Keep, Action::Replace),
        InstKind::Bnot(v) => match def_of(f, v) {
            Some(InstKind::Bnot(x)) => Action::Replace(*x),
            _ => Action::Keep,
        },
        InstKind::Ineg(v) => match def_of(f, v) {
            Some(InstKind::Ineg(x)) => Action::Replace(*x),
            _ => Action::Keep,
        },
        InstKind::Fneg(v) => match def_of(f, v) {
            Some(InstKind::Fneg(x)) => Action::Replace(*x),
            _ => Action::Keep,
        },
        InstKind::PtrAdd { ptr, offset } => {
            let Some(k) = const_of(f, offset) else { return Action::Keep };
            if k == 0 {
                return Action::Replace(ptr);
            }
            if let Some(InstKind::PtrAdd { ptr: p2, offset: o2 }) = def_of(f, ptr).cloned() {
                if let Some(k2) = const_of(f, o2) {
                    let cv = mk_const(f, out, Type::I64, k.wrapping_add(k2));
                    return Action::Rewrite(InstKind::PtrAdd { ptr: p2, offset: cv });
                }
            }
            Action::Keep
        }
        InstKind::Load { ptr, offset, volatile } => {
            // A load from a constant table at a constant offset (audit R7:
            // Keccak's rotation counts, then a rotate by a constant).
            if !volatile {
                let (base, extra) = match def_of(f, ptr) {
                    Some(&InstKind::PtrAdd { ptr: b, offset: o }) => const_of(f, o).map_or((ptr, 0), |k| (b, k)),
                    _ => (ptr, 0),
                };
                if let Some(&InstKind::GlobalAddr(g)) = def_of(f, base) {
                    if let Some(v) = extra.checked_add(i64::from(offset)).and_then(|o| const_load(m, g, o, ty)) {
                        return Action::Replace(mk_const(f, out, ty, v));
                    }
                }
            }
            if let Some(InstKind::PtrAdd { ptr: base, offset: off }) = def_of(f, ptr).cloned() {
                if let Some(k) = const_of(f, off) {
                    if let Ok(new) = i32::try_from(i64::from(offset) + k) {
                        return Action::Rewrite(InstKind::Load { ptr: base, offset: new, volatile });
                    }
                }
            }
            Action::Keep
        }
        _ => Action::Keep,
    }
}

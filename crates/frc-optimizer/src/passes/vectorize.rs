//! Loop vectorization for 128-bit SSE2 vectors.
//!
//! An innermost loop of the form
//!
//! ```text
//!   PH: br H(i0, s0 ...)
//!   H(i, s ...): c = icmp slt|ult i, n; condbr c, B, E      (n invariant)
//!   B:  ... lane-wise work on a[i], b[i], ... ; br H(i + 1, s' ...)
//! ```
//!
//! gets a vector loop in front of it that does `VF` iterations at a time;
//! the original loop then runs the remaining (fewer than `VF`) iterations —
//! or all of them, when the vector loop may not run:
//!
//! ```text
//!   PH: br VC
//!   VC: vend = i0 + ((n - i0) & -VF); splats; checks
//!       condbr (i0 < n) & checks, VH(i0, acc0 ...), H(i0, s0 ...)
//!   VH(vi, acc ...): condbr vi < vend, VB, VX
//!   VB: the body on lanes vi .. vi+VF-1; br VH(vi + VF, acc' ...)
//!   VX: s1 = s0 op reduce(acc) ...; br H(vi, s1 ...)
//! ```
//!
//! (`VX` exists only when there are reductions; otherwise `VH` leaves to
//! `H(vi)` directly.)
//!
//! **Widths.** `VF = 16 / size of the narrowest element type` of the body
//! (i8 i16 i32 i64 f32 f64). A value of a wider type takes several vectors
//! ("parts", at most 8): with `VF = 4`, an `i64` value is two `i64x2`.
//! Conversions between lane types are chains of `widen` (each part becomes
//! the conversions of its low and its high half) and `narrow` (two parts
//! become one).
//!
//! What the body may contain:
//! * the address of element `i` of an array: `ptr_add base, ext(i) << k`
//!   (or `* c`) with `base` loop-invariant, and loads and stores through it
//!   whose size is the element size (unit stride, so lanes are consecutive
//!   elements);
//! * lane-wise arithmetic on loaded values and loop-invariant scalars
//!   (which become splats): `fadd fsub fmul fdiv` (IEEE operations are
//!   exact per lane, so the results are the scalar loop's), integer
//!   `add sub and or xor ineg`, `mul` of i16, shifts by a constant (not of i8;
//!   `sshr` not of i64: SSE2 has no 64-bit arithmetic shift);
//! * conversions: `sext zext trunc` between integer lanes, `sitofp` of i32
//!   to f32 or f64, `fpromote`, `fdemote`;
//! * compares (`icmp` — not ordered compares of i64, which SSE2 lacks —
//!   and `fcmp`), whose i1 results are masks (all ones / zero per lane, as
//!   wide as the compared lanes): `and or xor bnot` of masks, `select` by a
//!   mask, `zext`/`sext` of a mask to an integer. Unsigned compares become
//!   signed compares of operands with the sign bit flipped;
//! * integer reductions: a header parameter `s` (`i32`/`i64`) updated once
//!   per iteration as `s' = s op x` with `op` one of `add and or xor`
//!   (either operand order) or `s' = s - x`, `x` a lane value, and used for
//!   nothing else in the loop.
//!
//! Anything else — calls, divisions of integers, `fptosi`, other uses of
//! `i`, other values carried from one iteration to the next — leaves the
//! loop alone. Float reductions are not done: they would change the order
//! of the roundings (gcc does not do them either without `-ffast-math`).
//!
//! **Reductions.** Each lane of a vector accumulator, which starts as the
//! operation's identity (0, or all ones for `and`), combines the elements
//! of its own lane; on leaving the vector loop the parts and then the lanes
//! are combined (`reduce`), and that is combined with `s`'s value before the
//! loop, which then enters the scalar loop. The operations are associative
//! and commutative in wrap-around arithmetic, so the result is exactly the
//! scalar loop's. A subtraction accumulates `-x` per lane and is combined
//! by addition.
//!
//! **Memory.** Two accesses through the same base pointer must be the same
//! element of the same type (lane `j` then touches exactly what iteration
//! `i + j` touched). Accesses through different bases are proven
//! independent by the alias analysis (different objects, or different types
//! by C's aliasing rules); otherwise, for elements of the same size, the
//! vector loop runs only when, at run time, the distance `d` between the
//! two is 0 or at least `VF` elements: the pointers advance together, so
//! iterations of one vector step never touch an element another lane of it
//! writes. Elements of different sizes that may overlap are not vectorized.

use crate::analysis::alias::{const_value, Alias, Loc};
use crate::analysis::loops::{ensure_preheaders, find_loops, has_cycle, preheader, Loop};
use crate::passes::counted::canonicalize;
use crate::passes::ifconvert::if_convert;
use crate::FunctionPass;
use frc_ir::{Block, CastOp, Function, Inst, InstKind, IntBinOp, IntCC, Module, Terminator, Type, Value, ValueDef};
use std::collections::{HashMap, HashSet};

/// Pairs of accesses checked at run time at most.
const MAX_CHECKS: usize = 6;

/// Vector bodies up to this many instructions are emitted twice per
/// iteration of the vector loop (interleaving: one test and increment per
/// two vectors, two independent chains of work) — when every value fits in
/// one vector.
const INTERLEAVE_BODY: usize = 12;

/// Bytes of a vector.
const VBYTES: u64 = 16;

/// Vectors per value at most (the widest type over the narrowest).
const MAX_PARTS: u64 = 8;

/// Will the vectorizer transform this loop?
pub(crate) fn vectorizable(f: &Function, l: &Loop, alias: &Alias) -> bool {
    analyze(f, l, alias, VBYTES).is_some()
}

/// The loop vectorizer; `vector_bytes` is 16 (SSE2) or 32 (AVX2).
#[derive(Debug)]
pub struct Vectorize {
    pub vector_bytes: u64,
}

impl Default for Vectorize {
    fn default() -> Self {
        Self { vector_bytes: VBYTES }
    }
}

impl FunctionPass for Vectorize {
    fn name(&self) -> &'static str {
        "vectorize"
    }

    fn run(&self, f: &mut Function, m: &Module) -> bool {
        if f.is_declaration() || !has_cycle(f) {
            return false;
        }
        ensure_preheaders(f);
        let loops = find_loops(f);
        let alias = Alias::compute(f, m);
        let mut changed = false;
        let mut touched: HashSet<Block> = HashSet::new();
        for l in &loops {
            if l.blocks.iter().any(|b| touched.contains(b)) {
                continue;
            }
            if let Some(plan) = analyze(f, l, &alias, self.vector_bytes) {
                touched.extend(l.blocks.iter().copied());
                touched.insert(plan.ph);
                transform(f, l, &plan);
                changed = true;
                continue;
            }
            if l.blocks.len() > 2 && !crate::disabled("if-convert") && counter_only_addresses(f, l) {
                // A body of several blocks: if-convert it on a copy first,
                // and only when the result vectorizes, here.
                let mut g = f.clone();
                let ok = if_convert(&mut g, l).is_some_and(|nl| analyze(&g, &nl, &alias, self.vector_bytes).is_some());
                if ok {
                    let nl = if_convert(f, l).expect("if-conversion is deterministic");
                    let plan = analyze(f, &nl, &alias, self.vector_bytes).expect("same function as the copy");
                    touched.extend(l.blocks.iter().copied());
                    touched.extend(nl.blocks.iter().copied());
                    touched.insert(plan.ph);
                    transform(f, &nl, &plan);
                    changed = true;
                    continue;
                }
            }
            if !crate::disabled("counted-loops") {
                // A bottom-tested counted loop (`do … while (--n)`): in the
                // counted top-tested form (then if-converted when it has
                // several blocks) on a copy first, here when that vectorizes.
                let mut g = f.clone();
                let ok = canonicalize(&mut g, l).is_some_and(|cl| plan_for(&mut g, &cl, &alias, self.vector_bytes).is_some());
                if ok {
                    let cl = canonicalize(f, l).expect("canonicalization is deterministic");
                    let (nl, plan) = plan_for(f, &cl, &alias, self.vector_bytes).expect("same function as the copy");
                    touched.extend(l.blocks.iter().copied());
                    touched.extend(cl.blocks.iter().copied());
                    touched.extend(nl.blocks.iter().copied());
                    touched.insert(plan.ph);
                    transform(f, &nl, &plan);
                    changed = true;
                }
            }
        }
        changed
    }
}

/// The plan for a loop in the counted top-tested form: directly when it has
/// two blocks, after if-converting its body (which changes `f`) when it
/// has more.
fn plan_for(f: &mut Function, l: &Loop, alias: &Alias, vb: u64) -> Option<(Loop, Plan)> {
    if l.blocks.len() == 2 {
        return Some((l.clone(), analyze(f, l, alias, vb)?));
    }
    if crate::disabled("if-convert") || !counter_only_addresses(f, l) {
        return None;
    }
    let nl = if_convert(f, l)?;
    let plan = analyze(f, &nl, alias, vb)?;
    Some((nl, plan))
}

/// A cheap test before trying if-conversion on a copy of the function:
/// the vectorizer accepts the header's counter only in its test, its step
/// and address computations (extension, shift/multiplication, `ptr_add`),
/// so a body that uses it otherwise (`s += i * k`, `i ^ b`) cannot
/// vectorize.
fn counter_only_addresses(f: &Function, l: &Loop) -> bool {
    let h = l.header;
    let Some(InstKind::Icmp { lhs: iv, .. }) = f.block(h).insts.first().map(|&i| f.inst(i).kind.clone()) else { return false };
    let mut derived: HashSet<Value> = HashSet::from([iv]);
    for &b in &l.blocks {
        if b == h {
            continue;
        }
        for &i in &f.block(b).insts {
            let d = f.inst(i);
            if !d.kind.operands().any(|v| derived.contains(&v)) {
                continue;
            }
            match d.kind {
                InstKind::Cast { .. } | InstKind::IntBinary { op: IntBinOp::Add | IntBinOp::Shl | IntBinOp::Mul, .. } => {
                    if let Some(r) = d.result {
                        derived.insert(r);
                    }
                }
                InstKind::PtrAdd { .. } => {}
                _ => return false,
            }
        }
    }
    true
}

/// What a value of the loop body is, for vectorization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The loop counter `i`.
    Iv,
    /// `i` as an i64 (its extension, or `i` itself when it is an i64).
    IvExt,
    /// `ext(i) * scale` (bytes; negative: the loop walks down).
    Index(i64),
    /// `base + ext(i) * scale`.
    Addr(i64),
    /// A loaded or computed value: one lane per iteration.
    Vec(Type),
    /// An i1 per iteration, as a mask of lanes of this many bytes.
    Mask(u64),
    /// `i + 1` (only for the back edge).
    Next,
    /// Reduction parameter `reds[k].param` of the header.
    Red(usize),
    /// Its update `s op x` (only for the back edge), or the `select`
    /// between that and `s` (a reduction under a condition).
    RedNext(usize),
    /// `s op x` of a reduction under a condition (only for the select).
    RedPart(usize),
    /// A load of a loop-invariant address nothing in the loop writes: done
    /// once before the vector loop (behind a guard that the loop runs).
    Inv,
}

struct Access {
    base: Value,
    offset: i32,
    ty: Type,
    store: bool,
    inst: Inst,
}

/// A reduction `s' = s op x` carried by header parameter `param`.
struct Red {
    /// Position among the header parameters.
    pos: usize,
    param: Value,
    /// The update (its value on the back edge).
    next: Value,
    op: IntBinOp,
    ty: Type,
    /// Under a condition: `s' = select(cond, s op x, s)` (or the arms
    /// swapped: `inverted`) — (cond, inverted, x).
    masked: Option<(Value, bool, Value)>,
}

impl Red {
    /// The lane-wise accumulator's start value in every lane.
    fn identity(&self) -> i64 {
        self.identity_of_op()
    }

    /// The value `x` for which `s op x == s`.
    fn identity_of_op(&self) -> i64 {
        if self.op == IntBinOp::And { -1 } else { 0 }
    }

    /// How the parts and lanes of the accumulator, and the result with the
    /// value before the loop, are combined.
    fn combine(&self) -> IntBinOp {
        if self.op == IntBinOp::Sub { IntBinOp::Add } else { self.op }
    }
}

struct Plan {
    ph: Block,
    /// The preheader's arguments to the header (`i0` and the reductions'
    /// start values), in header parameter order.
    ph_args: Vec<Value>,
    /// Position of `iv` among the header parameters.
    iv_pos: usize,
    reds: Vec<Red>,
    i0: Value,
    iv: Value,
    n: Value,
    cc: IntCC,
    /// Iterations per vector step.
    vf: u64,
    /// Bytes of a vector (16 or 32).
    vbytes: u64,
    kinds: HashMap<Value, Kind>,
    /// Pairs of accesses (indices into `accesses`) to check at run time.
    checks: Vec<(usize, usize)>,
    /// Pairs of accesses of different sizes whose whole ranges (all
    /// iterations) must be disjoint at run time.
    range_checks: Vec<(usize, usize)>,
    accesses: Vec<Access>,
    /// The element addresses decrease from one iteration to the next.
    reverse: bool,
}

/// Can a lane of type `a` be converted to one of type `b` by `op`?
fn convertible(op: CastOp, a: Type, b: Type) -> bool {
    let int = |t: Type| matches!(t, Type::I8 | Type::I16 | Type::I32 | Type::I64);
    match op {
        CastOp::Sext | CastOp::Zext => int(a) && int(b) && b.bits() > a.bits(),
        CastOp::Trunc => int(a) && int(b) && b.bits() < a.bits(),
        CastOp::Sitofp => a == Type::I32 && matches!(b, Type::F32 | Type::F64),
        CastOp::Fpromote => a == Type::F32 && b == Type::F64,
        CastOp::Fdemote => a == Type::F64 && b == Type::F32,
        _ => false,
    }
}

fn analyze(f: &Function, l: &Loop, alias: &Alias, vb: u64) -> Option<Plan> {
    // 256-bit vectors mean AVX2: i32 multiplication and ordered i64
    // compares exist there.
    let avx2 = vb == 32;
    let h = l.header;
    let [hb, bb] = l.blocks.as_slice() else { return None };
    let b = if *hb == h { *bb } else { *hb };
    if l.latches.as_slice() != [b] {
        return None;
    }
    let ph = preheader(f, l)?;
    let Some(Terminator::Br { args: ph_args, .. }) = f.terminator(ph) else { return None };
    let params = &f.block(h).params;
    if ph_args.len() != params.len() {
        return None;
    }
    // Header: `c = icmp cc iv, n; condbr c, B, E`.
    let [ci] = f.block(h).insts.as_slice() else { return None };
    let InstKind::Icmp { cc, lhs, rhs: n } = f.inst(*ci).kind else { return None };
    let iv_pos = params.iter().position(|&p| p == lhs)?;
    let (iv, i0) = (&params[iv_pos], &ph_args[iv_pos]);
    let ity = f.value_type(*iv);
    if !matches!(ity, Type::I32 | Type::I64) || !matches!(cc, IntCC::Slt | IntCC::Ult) {
        return None;
    }
    let in_loop = |v: Value| match f.value_def(v) {
        ValueDef::Param(blk, _) => l.contains(blk),
        ValueDef::Inst(i) => f.block(h).insts.contains(&i) || f.block(b).insts.contains(&i),
    };
    if in_loop(n) {
        return None;
    }
    let Some(Terminator::CondBr { cond, then, then_args, .. }) = f.terminator(h) else { return None };
    if *cond != f.inst(*ci).result? || *then != b || !then_args.is_empty() || !f.block(b).params.is_empty() {
        return None;
    }
    // Back edge: `br H(i + 1, s' ...)`.
    let Some(Terminator::Br { args: back, .. }) = f.terminator(b) else { return None };
    if back.len() != params.len() {
        return None;
    }
    let next = &back[iv_pos];

    let mut kinds: HashMap<Value, Kind> = HashMap::new();
    // An i64 counter is its own extension.
    kinds.insert(*iv, if ity == Type::I64 { Kind::IvExt } else { Kind::Iv });
    // Every other header parameter must be a reduction (its operation is
    // filled in when its update is found).
    let mut reds: Vec<Red> = Vec::new();
    for (pos, &p) in params.iter().enumerate() {
        if pos == iv_pos {
            continue;
        }
        let ty = f.value_type(p);
        if !matches!(ty, Type::I32 | Type::I64) || back[pos] == p {
            return None;
        }
        kinds.insert(p, Kind::Red(reds.len()));
        reds.push(Red { pos, param: p, next: back[pos], op: IntBinOp::Add, ty, masked: None });
    }
    // The operation of each reduction, once its update is found.
    let mut red_ops: Vec<Option<IntBinOp>> = vec![None; reds.len()];
    // `s op x` of a reduction under a condition, waiting for its select.
    let mut red_parts: Vec<Option<(Value, Value)>> = vec![None; reds.len()];
    let invariant = |v: Value| !in_loop(v);
    let lane_type = |t: Type| t.vector_of().is_some();
    // What the loop's stores may write (for loads that can be hoisted).
    let mut written: Vec<Loc> = Vec::new();
    for &i in &f.block(b).insts {
        if let InstKind::Store { value, ptr, .. } = f.inst(i).kind {
            let p = alias.ptr(base_of(f, ptr));
            written.push(Loc { base: p.base, offset: None, size: u64::MAX, ty: f.typed_accesses.contains(&i).then_some(f.value_type(value)), root: p.root });
        }
    }
    let mut accesses = Vec::new();
    // Whether the accesses walk down (all of them must agree).
    let mut reverse: Option<bool> = None;
    // Sizes of all lane types of the body.
    let mut sizes: Vec<u64> = Vec::new();
    for &i in &f.block(b).insts {
        let d = f.inst(i);
        let r = d.result;
        let k = |v: Value| kinds.get(&v).copied();
        // A loop-invariant scalar operand (it becomes a splat).
        let inv = |v: Value| (invariant(v) && !kinds.contains_key(&v)) || k(v) == Some(Kind::Inv);
        // Both operands lanes of type `ty` or invariant scalars of that
        // type, at least one a lane.
        let lanes = |ty: Type, a: Value, c: Value| {
            let lane = |v: Value| k(v) == Some(Kind::Vec(ty));
            let ok = |v: Value| lane(v) || (inv(v) && f.value_type(v) == ty);
            ok(a) && ok(c) && (lane(a) || lane(c))
        };
        // `s' = s op x` of reduction `j`, with `x` a lane value.
        let red_update = match d.kind {
            InstKind::IntBinary { op: op @ (IntBinOp::Add | IntBinOp::Sub | IntBinOp::And | IntBinOp::Or | IntBinOp::Xor), lhs, rhs } => match (k(lhs), k(rhs)) {
                (Some(Kind::Red(j)), _) => Some((j, op, rhs)),
                (_, Some(Kind::Red(j))) if op != IntBinOp::Sub => Some((j, op, lhs)),
                _ => None,
            },
            _ => None,
        };
        let kind = match d.kind {
            _ if red_update.is_some() => {
                let (j, op, x) = red_update?;
                let red = &reds[j];
                if red_ops[j].is_some() || k(x) != Some(Kind::Vec(red.ty)) {
                    return None;
                }
                red_ops[j] = Some(op);
                if r == Some(red.next) {
                    Kind::RedNext(j)
                } else {
                    red_parts[j] = Some((r?, x));
                    Kind::RedPart(j)
                }
            }
            // `s' = select(c, s op x, s)`.
            InstKind::Select { cond, then, els } if reds.iter().any(|red| r == Some(red.next)) => {
                let j = reds.iter().position(|red| r == Some(red.next))?;
                let (u, x) = red_parts[j]?;
                let s = reds[j].param;
                let inverted = match (then, els) {
                    (t, e) if t == u && e == s => false,
                    (t, e) if t == s && e == u => true,
                    _ => return None,
                };
                if !matches!(k(cond), Some(Kind::Mask(_))) {
                    return None;
                }
                reds[j].masked = Some((cond, inverted, x));
                Kind::RedNext(j)
            }
            InstKind::IntBinary { op: IntBinOp::Add, lhs, rhs } if Some(lhs) == Some(*iv) && const_value(f, rhs) == Some(1) && r == Some(*next) => Kind::Next,
            InstKind::Cast { op: CastOp::Sext, arg } if k(arg) == Some(Kind::Iv) && cc == IntCC::Slt => Kind::IvExt,
            InstKind::Cast { op: CastOp::Zext, arg } if k(arg) == Some(Kind::Iv) && cc == IntCC::Ult => Kind::IvExt,
            InstKind::IntBinary { op: IntBinOp::Shl, lhs, rhs } if matches!(k(lhs), Some(Kind::IvExt | Kind::Index(_))) => {
                let s = if let Some(Kind::Index(s)) = k(lhs) { s } else { 1 };
                match const_value(f, rhs) {
                    Some(c @ 0..=3) => Kind::Index(s << c),
                    _ => return None,
                }
            }
            InstKind::IntBinary { op: IntBinOp::Mul, lhs, rhs } if matches!(k(lhs), Some(Kind::IvExt | Kind::Index(_))) => {
                let s = if let Some(Kind::Index(s)) = k(lhs) { s } else { 1 };
                match const_value(f, rhs) {
                    Some(c @ (1 | 2 | 4 | 8 | -1 | -2 | -4 | -8)) => Kind::Index(s * c),
                    _ => return None,
                }
            }
            InstKind::Load { ptr, offset, volatile: false } if inv(ptr) => {
                let ty = f.value_type(r?);
                let mut loc = alias.loc(ptr, offset, ty.bytes());
                loc.ty = f.typed_accesses.contains(&i).then_some(ty);
                if written.iter().any(|w| alias.may_alias(&loc, w)) {
                    return None;
                }
                Kind::Inv
            }
            InstKind::PtrAdd { ptr, offset } if inv(ptr) => match k(offset) {
                Some(Kind::Index(s)) => Kind::Addr(s),
                Some(Kind::IvExt) => Kind::Addr(1),
                _ => return None,
            },
            // (Offsets leave room for the parts and the interleaved copy.)
            InstKind::Load { ptr, offset, volatile: false } if offset.checked_add(256).is_some() && offset.checked_sub(1024).is_some() => {
                let ty = f.value_type(r?);
                let Some(Kind::Addr(s)) = k(ptr) else { return None };
                if !lane_type(ty) || ty.bytes() as i64 != s.abs() || *reverse.get_or_insert(s < 0) != (s < 0) {
                    return None;
                }
                accesses.push(Access { base: base_of(f, ptr), offset, ty, store: false, inst: i });
                Kind::Vec(ty)
            }
            InstKind::Store { value, ptr, offset, volatile: false } if offset.checked_add(256).is_some() && offset.checked_sub(1024).is_some() => {
                let ty = f.value_type(value);
                let Some(Kind::Addr(s)) = k(ptr) else { return None };
                if !lane_type(ty) || ty.bytes() as i64 != s.abs() || *reverse.get_or_insert(s < 0) != (s < 0) {
                    return None;
                }
                if !(k(value) == Some(Kind::Vec(ty)) || inv(value)) {
                    return None;
                }
                sizes.push(ty.bytes());
                accesses.push(Access { base: base_of(f, ptr), offset, ty, store: true, inst: i });
                continue;
            }
            InstKind::FloatBinary { lhs, rhs, .. } => {
                let ty = f.value_type(r?);
                if !lanes(ty, lhs, rhs) {
                    return None;
                }
                Kind::Vec(ty)
            }
            // Logic on masks (the second converted to the first's width).
            InstKind::IntBinary { op: IntBinOp::And | IntBinOp::Or | IntBinOp::Xor, lhs, rhs } if f.value_type(r?) == Type::I1 => match (k(lhs), k(rhs)) {
                (Some(Kind::Mask(m)), Some(Kind::Mask(_))) => Kind::Mask(m),
                // A constant: all ones or zero.
                (Some(Kind::Mask(m)), None) if const_value(f, rhs).is_some() => Kind::Mask(m),
                (None, Some(Kind::Mask(m))) if const_value(f, lhs).is_some() => Kind::Mask(m),
                _ => return None,
            },
            InstKind::IntBinary { op: op @ (IntBinOp::Add | IntBinOp::Sub | IntBinOp::And | IntBinOp::Or | IntBinOp::Xor | IntBinOp::Mul), lhs, rhs } => {
                let ty = f.value_type(r?);
                let mul_ok = ty == Type::I16 || (avx2 && ty == Type::I32);
                if !matches!(ty, Type::I8 | Type::I16 | Type::I32 | Type::I64) || (op == IntBinOp::Mul && !mul_ok) || !lanes(ty, lhs, rhs) {
                    return None;
                }
                Kind::Vec(ty)
            }
            InstKind::IntBinary { op: op @ (IntBinOp::Shl | IntBinOp::Ushr | IntBinOp::Sshr), lhs, rhs } => {
                let ty = f.value_type(r?);
                if k(lhs) != Some(Kind::Vec(ty)) || !matches!(ty, Type::I16 | Type::I32 | Type::I64) || (op == IntBinOp::Sshr && ty == Type::I64) {
                    return None;
                }
                if !matches!(const_value(f, rhs), Some(c) if c >= 0 && c < i64::from(ty.bits())) {
                    return None;
                }
                Kind::Vec(ty)
            }
            // A rotate by a constant (audit R1): two shifts and an `or` per
            // vector, as before `instcombine` recognized it.
            InstKind::IntBinary { op: IntBinOp::Rotl | IntBinOp::Rotr, lhs, rhs } => {
                let ty = f.value_type(r?);
                if k(lhs) != Some(Kind::Vec(ty)) || !matches!(ty, Type::I16 | Type::I32 | Type::I64) || const_value(f, rhs).is_none() {
                    return None;
                }
                Kind::Vec(ty)
            }
            InstKind::Icmp { cc, lhs, rhs } => {
                let ty = f.value_type(lhs);
                if !matches!(ty, Type::I8 | Type::I16 | Type::I32 | Type::I64) || !lanes(ty, lhs, rhs) {
                    return None;
                }
                if ty == Type::I64 && !avx2 && !matches!(cc, IntCC::Eq | IntCC::Ne) {
                    return None;
                }
                sizes.push(ty.bytes());
                Kind::Mask(ty.bytes())
            }
            InstKind::Fcmp { lhs, rhs, .. } => {
                let ty = f.value_type(lhs);
                if !lanes(ty, lhs, rhs) {
                    return None;
                }
                sizes.push(ty.bytes());
                Kind::Mask(ty.bytes())
            }
            InstKind::Select { cond, then, els } => {
                let ty = f.value_type(r?);
                let ok = |v: Value| k(v) == Some(Kind::Vec(ty)) || (inv(v) && f.value_type(v) == ty);
                if !matches!(k(cond), Some(Kind::Mask(_))) || !lane_type(ty) || !ok(then) || !ok(els) {
                    return None;
                }
                Kind::Vec(ty)
            }
            InstKind::Ineg(v) => {
                let ty = f.value_type(r?);
                if k(v) != Some(Kind::Vec(ty)) || !matches!(ty, Type::I8 | Type::I16 | Type::I32 | Type::I64) {
                    return None;
                }
                Kind::Vec(ty)
            }
            InstKind::Bnot(v) => match k(v) {
                Some(Kind::Mask(m)) => Kind::Mask(m),
                _ => return None,
            },
            InstKind::Cast { op, arg } => {
                let to = f.value_type(r?);
                match k(arg) {
                    Some(Kind::Mask(_)) if matches!(op, CastOp::Sext | CastOp::Zext) && matches!(to, Type::I8 | Type::I16 | Type::I32 | Type::I64) => Kind::Vec(to),
                    Some(Kind::Vec(from)) if convertible(op, from, to) => Kind::Vec(to),
                    _ => return None,
                }
            }
            _ => return None,
        };
        if let Kind::Vec(t) = kind {
            sizes.push(t.bytes());
        }
        kinds.insert(r?, kind);
    }
    // Every reduction was updated.
    for ((red, op), part) in reds.iter_mut().zip(&red_ops).zip(&red_parts) {
        red.op = (*op)?;
        if part.is_some() && red.masked.is_none() {
            return None;
        }
    }
    if !accesses.iter().any(|a| a.store) && reds.is_empty() {
        return None;
    }
    let (min, max) = (*sizes.iter().min()?, *sizes.iter().max()?);
    let vf = vb / min;
    if vf * max / vb > MAX_PARTS {
        return None;
    }
    // Index values are only used to address; `i` and `i + 1` only as the
    // header and the back edge use them.
    for &i in &f.block(b).insts {
        let d = f.inst(i);
        for op in d.kind.operands() {
            let ok = match kinds.get(&op) {
                Some(Kind::Iv) => matches!(d.kind, InstKind::Cast { .. } | InstKind::IntBinary { op: IntBinOp::Add, .. }) && kinds.get(&d.result?).is_some_and(|k| matches!(k, Kind::IvExt | Kind::Next)),
                Some(Kind::Next | Kind::RedNext(_)) => false,
                Some(Kind::Red(j)) => d.result.is_some_and(|r| matches!(kinds.get(&r), Some(&Kind::RedNext(x) | &Kind::RedPart(x)) if x == *j)),
                Some(Kind::RedPart(j)) => d.result.is_some_and(|r| kinds.get(&r) == Some(&Kind::RedNext(*j))),
                Some(Kind::IvExt | Kind::Index(_)) => d.result.is_some_and(|r| matches!(kinds.get(&r), Some(Kind::Index(_) | Kind::Addr(_) | Kind::Next))),
                Some(Kind::Addr(_)) => matches!(d.kind, InstKind::Load { .. } | InstKind::Store { .. }) && !matches!(d.kind, InstKind::Store { value, .. } if value == op),
                _ => true,
            };
            if !ok {
                return None;
            }
        }
    }
    // The vector values are used only in the body (the header's parameters,
    // `i` and the reductions, are the loop's results).
    for &blk in &f.layout {
        if blk == b {
            continue;
        }
        let body_value = |v: Value| v != *iv && kinds.get(&v).is_some_and(|k| !matches!(k, Kind::Red(_)));
        let used = f.block(blk).insts.iter().any(|&i| f.inst(i).kind.operands().any(body_value));
        let used_t = f.terminator(blk).is_some_and(|t| t.operands().any(body_value));
        if used || used_t {
            return None;
        }
    }
    // Memory dependences.
    let mut checks = Vec::new();
    let mut range_checks = Vec::new();
    for (si, s) in accesses.iter().enumerate() {
        if !s.store {
            continue;
        }
        for (ai, a) in accesses.iter().enumerate() {
            if ai == si || (a.store && ai < si) {
                continue;
            }
            if a.base == s.base {
                if a.offset != s.offset || a.ty != s.ty {
                    return None;
                }
                continue;
            }
            let loc = |x: &Access| {
                let p = alias.ptr(x.base);
                Loc { base: p.base, offset: None, size: u64::MAX, ty: f.typed_accesses.contains(&x.inst).then_some(x.ty), root: p.root }
            };
            if alias.may_alias(&loc(s), &loc(a)) {
                if a.ty.bytes() != s.ty.bytes() {
                    range_checks.push((si, ai));
                } else {
                    checks.push((si, ai));
                }
            }
        }
    }
    let reverse = reverse.unwrap_or(false);
    if checks.len() + range_checks.len() > MAX_CHECKS || (reverse && !range_checks.is_empty()) {
        return None;
    }
    Some(Plan { ph, ph_args: ph_args.clone(), iv_pos, reds, i0: *i0, iv: *iv, n, cc, vf, vbytes: vb, kinds, checks, range_checks, accesses, reverse })
}

/// Where copy `copy` of the vector body accesses elements of type `ty`,
/// relative to the element of iteration `vi`: it handles the `VF`
/// iterations from `vi + copy * VF`. Walking down, the lowest of their
/// addresses is that of the last one, so the vectors hold the iterations
/// in reverse lane order — the same order for every access and value of
/// the body, which works lane by lane (reductions do not depend on the
/// order of the lanes).
fn step_offset(p: &Plan, copy: i64, ty: Type) -> i32 {
    let (vf, size) = (p.vf as i64, ty.bytes() as i64);
    let bytes = if p.reverse { -size * (copy * vf + vf - 1) } else { size * copy * vf };
    i32::try_from(bytes).expect("small offset")
}

/// Unsigned saturating subtraction written out: `trunc.t(select(c, x - w,
/// 0))` with `c` one of `x >= w`, `x > w` (or the negations with the arms
/// swapped, through `bnot` too), `x = zext(y)` of a lane value `y` of the
/// narrow type `t` (i8 or i16) and `w` loop-invariant. That is
/// `usub_sat(y, min(w, max(t)))` in every lane: when the subtraction is
/// taken, `w <= x <= max(t)`, so `x - w` fits in `t` and equals `y - w`;
/// otherwise the result is 0, and so is the saturating subtraction (`y <
/// w`, or `w > max(t) >= y`). Returns `(y, w)`.
fn usub_sat_idiom(f: &Function, kinds: &HashMap<Value, Kind>, arg: Value, t: Type) -> Option<(Value, Value)> {
    if !matches!(t, Type::I8 | Type::I16) {
        return None;
    }
    let def = |v: Value| match f.value_def(v) {
        ValueDef::Inst(i) => Some(f.inst(i).kind.clone()),
        ValueDef::Param(..) => None,
    };
    let InstKind::Select { mut cond, then, els } = def(arg)? else { return None };
    let (mut on_true, mut on_false) = (then, els);
    while let Some(InstKind::Bnot(c)) = def(cond) {
        cond = c;
        std::mem::swap(&mut on_true, &mut on_false);
    }
    let InstKind::Icmp { cc, lhs, rhs } = def(cond)? else { return None };
    let is_zext = |v: Value| matches!(def(v), Some(InstKind::Cast { op: CastOp::Zext, .. }));
    // As `x cc w`.
    let (cc, x, w) = if is_zext(lhs) {
        (cc, lhs, rhs)
    } else if is_zext(rhs) {
        let swapped = match cc {
            IntCC::Uge => IntCC::Ule,
            IntCC::Ugt => IntCC::Ult,
            IntCC::Ule => IntCC::Uge,
            IntCC::Ult => IntCC::Ugt,
            _ => return None,
        };
        (swapped, rhs, lhs)
    } else {
        return None;
    };
    let (sub, zero) = match cc {
        IntCC::Uge | IntCC::Ugt => (on_true, on_false),
        IntCC::Ult | IntCC::Ule => (on_false, on_true),
        _ => return None,
    };
    if const_value(f, zero) != Some(0) || def(sub)? != (InstKind::IntBinary { op: IntBinOp::Sub, lhs: x, rhs: w }) {
        return None;
    }
    let Some(InstKind::Cast { op: CastOp::Zext, arg: y }) = def(x) else { return None };
    let invariant = matches!(kinds.get(&w), None | Some(Kind::Inv));
    (f.value_type(y) == t && kinds.get(&y) == Some(&Kind::Vec(t)) && invariant).then_some((y, w))
}

/// The base pointer of an element address `ptr_add base, index`.
fn base_of(f: &Function, addr: Value) -> Value {
    match f.value_def(addr) {
        ValueDef::Inst(i) => match f.inst(i).kind {
            InstKind::PtrAdd { ptr, .. } => ptr,
            _ => addr,
        },
        ValueDef::Param(..) => addr,
    }
}

/// The vector of `vbytes` bytes of lanes of `t`.
fn vtb(t: Type, vbytes: u64) -> Type {
    t.vector_of_bits(8 * vbytes as u32).expect("lane type")
}

/// Integer lane type of `bytes` bytes.
fn int_lane(bytes: u64) -> Type {
    Type::int_of_bits(8 * bytes as u32).expect("lane size")
}

/// Emission of the vector body: the vectors ("parts") of every value.
struct Emit<'a> {
    f: &'a mut Function,
    /// Where splats and other constants go (runs once, before the loop).
    vc: Block,
    vb: Block,
    vf: u64,
    vbytes: u64,
    splats: HashMap<(Value, Type), Value>,
    consts: HashMap<(i64, Type), Value>,
    parts: HashMap<Value, Vec<Value>>,
    /// Loads moved before the loop: old value -> new.
    hoist: HashMap<Value, Value>,
}

impl Emit<'_> {
    /// Vectors per value of lane type `t`.
    fn count(&self, t: Type) -> usize {
        (self.vf * t.bytes() / self.vbytes) as usize
    }

    fn inst(&mut self, kind: InstKind, ty: Type) -> Value {
        self.f.append_inst(self.vb, kind, Some(ty)).1.expect("result")
    }

    /// A splat of the invariant scalar `v` (of lane type `t`), made in VC.
    fn splat(&mut self, v: Value, t: Type) -> Value {
        if let Some(&s) = self.splats.get(&(v, t)) {
            return s;
        }
        let src = self.hoist.get(&v).copied().unwrap_or(v);
        let s = self.f.append_inst(self.vc, InstKind::Splat(src), Some(vtb(t, self.vbytes))).1.expect("splat");
        self.splats.insert((v, t), s);
        s
    }

    /// A vector of lanes of type `t` all equal to `c`.
    fn constant(&mut self, c: i64, t: Type) -> Value {
        if let Some(&s) = self.consts.get(&(c, t)) {
            return s;
        }
        let k = self.f.ins(self.vc).iconst(t, c);
        let s = self.splat(k, t);
        self.consts.insert((c, t), s);
        s
    }

    /// The parts of `v` (a lane value or an invariant scalar of type `t`).
    fn get(&mut self, v: Value, t: Type) -> Vec<Value> {
        if let Some(p) = self.parts.get(&v) {
            return p.clone();
        }
        let s = self.splat(v, t);
        vec![s; self.count(t)]
    }

    /// The same lanes as integers of `to` bytes, sign-extended or
    /// truncated (masks: all ones stay all ones).
    fn resize(&mut self, mut parts: Vec<Value>, mut from: u64, to: u64, op: CastOp) -> Vec<Value> {
        while from < to {
            let t = int_lane(2 * from);
            let vt = vtb(t, self.vbytes);
            parts = parts.iter().flat_map(|&p| [false, true].map(|high| (p, high))).collect::<Vec<_>>().into_iter().map(|(p, high)| self.inst(InstKind::Widen { op, arg: p, high }, vt)).collect();
            from *= 2;
        }
        while from > to {
            let t = int_lane(from / 2);
            let vt = vtb(t, self.vbytes);
            parts = parts.chunks(2).map(|c| (c[0], c[1])).collect::<Vec<_>>().into_iter().map(|(lo, hi)| self.inst(InstKind::Narrow { op: CastOp::Trunc, lo, hi }, vt)).collect();
            from /= 2;
        }
        parts
    }

    /// Lane-wise `op` of two lists of parts.
    fn zip(&mut self, a: &[Value], b: &[Value], ty: Type, make: impl Fn(Value, Value) -> InstKind) -> Vec<Value> {
        a.iter().zip(b).map(|(&x, &y)| (x, y)).collect::<Vec<_>>().into_iter().map(|(x, y)| self.inst(make(x, y), ty)).collect()
    }
}

fn transform(f: &mut Function, l: &Loop, p: &Plan) {
    let vt = |t: Type| vtb(t, p.vbytes);
    let h = l.header;
    let b = *l.blocks.iter().find(|&&x| x != h).expect("two blocks");
    let ity = f.value_type(p.iv);
    let vf = p.vf as i64;
    let body: Vec<Inst> = f.block(b).insts.clone();
    // Copies of the vector body per iteration of the vector loop: copy `c`
    // handles lanes `vi + c*VF ..`; they run one after the other, so each
    // is one more step of the vector loop as far as memory is concerned.
    let one_part = p.kinds.values().all(|k| match k {
        Kind::Vec(t) => p.vf * t.bytes() <= p.vbytes,
        Kind::Mask(m) => p.vf * m <= p.vbytes,
        _ => true,
    });
    let ic: i64 = if body.len() <= INTERLEAVE_BODY && one_part && !crate::disabled("interleave") { 2 } else { 1 };
    let vc = f.create_detached_block();
    let vh = f.create_detached_block();
    let vb = f.create_detached_block();
    // Loads hoisted out of the loop run only when the loop runs: behind a
    // guard block (VG).
    let hoisted: Vec<Inst> = body.iter().copied().filter(|&i| f.inst(i).result.is_some_and(|r| p.kinds.get(&r) == Some(&Kind::Inv))).collect();
    let vg = (!hoisted.is_empty()).then(|| {
        let vg = f.create_detached_block();
        let c = f.ins(vg).icmp(p.cc, p.i0, p.n);
        f.set_terminator(vg, Terminator::CondBr { cond: c, then: vc, then_args: vec![], els: h, els_args: p.ph_args.clone() });
        vg
    });
    let mut hoist: HashMap<Value, Value> = HashMap::new();
    for &i in &hoisted {
        let d = f.inst(i).clone();
        let mut kind = d.kind.clone();
        for op in kind.operands_mut() {
            *op = hoist.get(op).copied().unwrap_or(*op);
        }
        let r = d.result.expect("load result");
        let (ni, nv) = f.append_inst(vc, kind, Some(f.value_type(r)));
        if f.typed_accesses.contains(&i) {
            f.typed_accesses.insert(ni);
        }
        hoist.insert(r, nv.expect("load result"));
    }
    let base = |v: Value| hoist.get(&v).copied().unwrap_or(v);

    // VC: the vector trip count and the checks.
    let cnt = f.ins(vc).int_binary(IntBinOp::Sub, p.n, p.i0);
    let mask = f.ins(vc).iconst(ity, -vf * ic);
    let vcnt = f.ins(vc).int_binary(IntBinOp::And, cnt, mask);
    let vend = f.ins(vc).int_binary(IntBinOp::Add, p.i0, vcnt);
    let step = f.ins(vc).iconst(ity, vf * ic);
    let mut ok = f.ins(vc).icmp(p.cc, p.i0, p.n);
    for &(si, ai) in &p.checks {
        let (s, a) = (&p.accesses[si], &p.accesses[ai]);
        let ps = f.ins(vc).cast(CastOp::PtrToInt, base(s.base), Type::I64);
        let pa = f.ins(vc).cast(CastOp::PtrToInt, base(a.base), Type::I64);
        let diff = f.ins(vc).int_binary(IntBinOp::Sub, pa, ps);
        let adj = f.ins(vc).iconst(Type::I64, i64::from(a.offset) - i64::from(s.offset));
        let d = f.ins(vc).int_binary(IntBinOp::Add, diff, adj);
        let zero = f.ins(vc).iconst(Type::I64, 0);
        let same = f.ins(vc).icmp(IntCC::Eq, d, zero);
        // Bytes of one vector step of these accesses.
        let k = vf * s.ty.bytes() as i64;
        let bias = f.ins(vc).iconst(Type::I64, k - 1);
        let shifted = f.ins(vc).int_binary(IntBinOp::Add, d, bias);
        let lim = f.ins(vc).iconst(Type::I64, 2 * k - 1);
        let far = f.ins(vc).icmp(IntCC::Uge, shifted, lim);
        let pair = f.ins(vc).int_binary(IntBinOp::Or, same, far);
        ok = f.ins(vc).int_binary(IntBinOp::And, ok, pair);
    }
    if !p.range_checks.is_empty() {
        // [base + offset + i0 * size, base + offset + n * size) of each
        // access; the vector loop runs only when the ranges are disjoint
        // (only then is `i0 < n`, so the ends are above the starts).
        let wide = |f: &mut Function, v: Value| {
            if ity == Type::I64 {
                v
            } else {
                f.ins(vc).cast(if p.cc == IntCC::Slt { CastOp::Sext } else { CastOp::Zext }, v, Type::I64)
            }
        };
        let (i0e, ne) = (wide(f, p.i0), wide(f, p.n));
        let range = |f: &mut Function, x: &Access| {
            let b0 = f.ins(vc).cast(CastOp::PtrToInt, base(x.base), Type::I64);
            let off = f.ins(vc).iconst(Type::I64, i64::from(x.offset));
            let at = f.ins(vc).int_binary(IntBinOp::Add, b0, off);
            let size = f.ins(vc).iconst(Type::I64, x.ty.bytes() as i64);
            let s0 = f.ins(vc).int_binary(IntBinOp::Mul, i0e, size);
            let s1 = f.ins(vc).int_binary(IntBinOp::Mul, ne, size);
            (f.ins(vc).int_binary(IntBinOp::Add, at, s0), f.ins(vc).int_binary(IntBinOp::Add, at, s1))
        };
        for &(si, ai) in &p.range_checks {
            let (ss, se) = range(f, &p.accesses[si]);
            let (as_, ae) = range(f, &p.accesses[ai]);
            let below = f.ins(vc).icmp(IntCC::Ule, ae, ss);
            let above = f.ins(vc).icmp(IntCC::Ule, se, as_);
            let disjoint = f.ins(vc).int_binary(IntBinOp::Or, below, above);
            ok = f.ins(vc).int_binary(IntBinOp::And, ok, disjoint);
        }
    }
    let mut e = Emit { f, vc, vb, vf: p.vf, vbytes: p.vbytes, splats: HashMap::new(), consts: HashMap::new(), parts: HashMap::new(), hoist: hoist.clone() };

    // The reductions' accumulators start as their identity in every lane.
    let mut inits = vec![p.i0];
    for red in &p.reds {
        let id = e.constant(red.identity(), red.ty);
        inits.extend(std::iter::repeat_n(id, e.count(red.ty)));
    }
    let f = &mut *e.f;
    f.set_terminator(vc, Terminator::CondBr { cond: ok, then: vh, then_args: inits, els: h, els_args: p.ph_args.clone() });

    // VH: the vector loop's test.
    let vi = f.append_block_param(vh, ity);
    let mut accs: Vec<Vec<Value>> = Vec::new();
    for red in &p.reds {
        let n = (p.vf * red.ty.bytes() / p.vbytes) as usize;
        accs.push((0..n).map(|_| f.append_block_param(vh, vt(red.ty))).collect());
    }
    let vcond = f.ins(vh).icmp(p.cc, vi, vend);
    // VX: combine the parts and lanes of the accumulators and the values
    // before the loop; the scalar loop goes on from there.
    let vx = if p.reds.is_empty() {
        f.set_terminator(vh, Terminator::CondBr { cond: vcond, then: vb, then_args: vec![], els: h, els_args: vec![vi] });
        None
    } else {
        let vx = f.create_detached_block();
        f.set_terminator(vh, Terminator::CondBr { cond: vcond, then: vb, then_args: vec![], els: vx, els_args: vec![] });
        let mut args = p.ph_args.clone();
        args[p.iv_pos] = vi;
        for (red, acc) in p.reds.iter().zip(&accs) {
            let mut all = acc[0];
            for &part in &acc[1..] {
                all = f.append_inst(vx, InstKind::IntBinary { op: red.combine(), lhs: all, rhs: part }, Some(vt(red.ty))).1.expect("result");
            }
            let (_, lanes) = f.append_inst(vx, InstKind::Reduce { op: red.combine(), arg: all }, Some(red.ty));
            args[red.pos] = f.ins(vx).int_binary(red.combine(), p.ph_args[red.pos], lanes.expect("reduce result"));
        }
        f.set_terminator(vx, Terminator::Br { target: h, args });
        Some(vx)
    };

    // VB: the body on vectors.
    let mut sat_splats: HashMap<(Value, Type), Value> = HashMap::new();
    let mut scal: HashMap<Value, Value> = hoist;
    scal.insert(p.iv, vi);
    for (red, acc) in p.reds.iter().zip(&accs) {
        e.parts.insert(red.param, acc.clone());
    }
    for copy in 0..ic {
        for &i in &body {
            let d = e.f.inst(i).clone();
            let kind = d.result.and_then(|r| p.kinds.get(&r).copied());
            let typed = e.f.typed_accesses.contains(&i);
            let new: Vec<Value> = match (&d.kind, kind) {
                (_, Some(Kind::Next | Kind::RedPart(_) | Kind::Inv)) => continue,
                // A reduction under a condition: acc op select(c, x, identity).
                (InstKind::Select { .. }, Some(Kind::RedNext(j))) => {
                    let red = &p.reds[j];
                    let (cond, inverted, x) = red.masked.expect("masked reduction");
                    let Some(Kind::Mask(m)) = p.kinds.get(&cond).copied() else { unreachable!("mask") };
                    let c = e.parts[&cond].clone();
                    let c = e.resize(c, m, red.ty.bytes(), CastOp::Sext);
                    let xs = e.get(x, red.ty);
                    let id = e.constant(red.identity_of_op(), red.ty);
                    let sel: Vec<Value> = c.iter().zip(&xs).map(|(&c, &x)| (c, x)).collect::<Vec<_>>().into_iter().map(|(c, x)| {
                        let (t, f2) = if inverted { (id, x) } else { (x, id) };
                        e.inst(InstKind::Select { cond: c, then: t, els: f2 }, vt(red.ty))
                    }).collect();
                    let acc = e.parts[&red.param].clone();
                    let op = red.op;
                    e.zip(&acc, &sel, vt(red.ty), |a, b| InstKind::IntBinary { op, lhs: a, rhs: b })
                }
                (_, Some(Kind::IvExt | Kind::Index(_) | Kind::Addr(_))) if copy > 0 => continue,
                (k, Some(Kind::IvExt | Kind::Index(_) | Kind::Addr(_))) => {
                    let mut k = k.clone();
                    for op in k.operands_mut() {
                        *op = scal.get(op).copied().unwrap_or(*op);
                    }
                    let ty = e.f.value_type(d.result.expect("result"));
                    let r = e.inst(k, ty);
                    scal.insert(d.result.expect("result"), r);
                    continue;
                }
                (InstKind::Load { ptr, offset, .. }, Some(Kind::Vec(ty))) => {
                    let base = *offset + step_offset(p, copy, ty);
                    (0..e.count(ty))
                        .map(|k| {
                            let (li, v) = e.f.append_inst(vb, InstKind::Load { ptr: scal[ptr], offset: base + (p.vbytes as i32) * k as i32, volatile: false }, Some(vt(ty)));
                            if typed {
                                e.f.typed_accesses.insert(li);
                            }
                            v.expect("load")
                        })
                        .collect()
                }
                (InstKind::Store { value, ptr, offset, .. }, None) => {
                    let ty = e.f.value_type(*value);
                    let base = *offset + step_offset(p, copy, ty);
                    let vals = e.get(*value, ty);
                    for (k, v) in vals.into_iter().enumerate() {
                        let (si, _) = e.f.append_inst(vb, InstKind::Store { value: v, ptr: scal[ptr], offset: base + (p.vbytes as i32) * k as i32, volatile: false }, None);
                        if typed {
                            e.f.typed_accesses.insert(si);
                        }
                    }
                    continue;
                }
                (InstKind::FloatBinary { op, lhs, rhs }, Some(Kind::Vec(ty))) => {
                    let (a, c) = (e.get(*lhs, ty), e.get(*rhs, ty));
                    let op = *op;
                    e.zip(&a, &c, vt(ty), |x, y| InstKind::FloatBinary { op, lhs: x, rhs: y })
                }
                (InstKind::IntBinary { op: op @ (IntBinOp::Shl | IntBinOp::Ushr | IntBinOp::Sshr), lhs, rhs }, Some(Kind::Vec(ty))) => {
                    let (op, amount) = (*op, *rhs);
                    e.get(*lhs, ty).into_iter().map(|x| e.inst(InstKind::IntBinary { op, lhs: x, rhs: amount }, vt(ty))).collect()
                }
                (InstKind::IntBinary { op: op @ (IntBinOp::Rotl | IntBinOp::Rotr), lhs, rhs }, Some(Kind::Vec(ty))) => {
                    let w = i64::from(ty.bits());
                    let c = const_value(e.f, *rhs).expect("a constant count (checked)").rem_euclid(w);
                    let left = if *op == IntBinOp::Rotl { c } else { (w - c) % w };
                    let xs = e.get(*lhs, ty);
                    if left == 0 {
                        xs
                    } else {
                        let (kl, kr) = (e.inst(InstKind::Iconst(left), ty), e.inst(InstKind::Iconst(w - left), ty));
                        xs.into_iter()
                            .map(|x| {
                                let hi = e.inst(InstKind::IntBinary { op: IntBinOp::Shl, lhs: x, rhs: kl }, vt(ty));
                                let lo = e.inst(InstKind::IntBinary { op: IntBinOp::Ushr, lhs: x, rhs: kr }, vt(ty));
                                e.inst(InstKind::IntBinary { op: IntBinOp::Or, lhs: hi, rhs: lo }, vt(ty))
                            })
                            .collect()
                    }
                }
                // (A reduction's update: the accumulator is the operand
                // that was `s`.)
                (InstKind::IntBinary { op, lhs, rhs }, Some(Kind::Vec(_) | Kind::RedNext(_))) => {
                    let ty = match kind {
                        Some(Kind::RedNext(j)) => p.reds[j].ty,
                        Some(Kind::Vec(t)) => t,
                        _ => unreachable!(),
                    };
                    let (a, c) = (e.get(*lhs, ty), e.get(*rhs, ty));
                    let op = *op;
                    e.zip(&a, &c, vt(ty), |x, y| InstKind::IntBinary { op, lhs: x, rhs: y })
                }
                (InstKind::IntBinary { op, lhs, rhs }, Some(Kind::Mask(m))) => {
                    let mut operand = |v: Value| match p.kinds.get(&v).copied() {
                        Some(Kind::Mask(mv)) => {
                            let a = e.parts[&v].clone();
                            e.resize(a, mv, m, CastOp::Sext)
                        }
                        // A constant i1 (the analysis checked).
                        _ => {
                            let bit = const_value(e.f, v).expect("constant i1") & 1;
                            let c = e.constant(-bit, int_lane(m));
                            vec![c; e.count(int_lane(m))]
                        }
                    };
                    let a = operand(*lhs);
                    let c = operand(*rhs);
                    let op = *op;
                    e.zip(&a, &c, vt(int_lane(m)), |x, y| InstKind::IntBinary { op, lhs: x, rhs: y })
                }
                (InstKind::Ineg(v), Some(Kind::Vec(ty))) => {
                    let zero = e.constant(0, ty);
                    let a = e.parts[v].clone();
                    a.into_iter().map(|x| e.inst(InstKind::IntBinary { op: IntBinOp::Sub, lhs: zero, rhs: x }, vt(ty))).collect()
                }
                (InstKind::Bnot(v), Some(Kind::Mask(m))) => {
                    let ones = e.constant(-1, int_lane(m));
                    let a = e.parts[v].clone();
                    a.into_iter().map(|x| e.inst(InstKind::IntBinary { op: IntBinOp::Xor, lhs: x, rhs: ones }, vt(int_lane(m)))).collect()
                }
                (InstKind::Icmp { cc, lhs, rhs }, Some(Kind::Mask(_))) => {
                    let ty = e.f.value_type(*lhs);
                    let (mut a, mut c) = (e.get(*lhs, ty), e.get(*rhs, ty));
                    // Unsigned: flip the sign bits, compare signed.
                    let signed = match cc {
                        IntCC::Ult => Some(IntCC::Slt),
                        IntCC::Ule => Some(IntCC::Sle),
                        IntCC::Ugt => Some(IntCC::Sgt),
                        IntCC::Uge => Some(IntCC::Sge),
                        _ => None,
                    };
                    if signed.is_some() {
                        let bias = e.constant(i64::MIN >> (64 - ty.bits()), ty);
                        a = a.into_iter().map(|x| e.inst(InstKind::IntBinary { op: IntBinOp::Xor, lhs: x, rhs: bias }, vt(ty))).collect();
                        c = c.into_iter().map(|x| e.inst(InstKind::IntBinary { op: IntBinOp::Xor, lhs: x, rhs: bias }, vt(ty))).collect();
                    }
                    let cc = signed.unwrap_or(*cc);
                    e.zip(&a, &c, vt(ty), |x, y| InstKind::Icmp { cc, lhs: x, rhs: y })
                }
                (InstKind::Fcmp { cc, lhs, rhs }, Some(Kind::Mask(m))) => {
                    let ty = e.f.value_type(*lhs);
                    let (a, c) = (e.get(*lhs, ty), e.get(*rhs, ty));
                    let cc = *cc;
                    e.zip(&a, &c, vt(int_lane(m)), |x, y| InstKind::Fcmp { cc, lhs: x, rhs: y })
                }
                (InstKind::Select { cond, then, els }, Some(Kind::Vec(ty))) => {
                    let Some(Kind::Mask(m)) = p.kinds.get(cond).copied() else { unreachable!("mask") };
                    let c = e.parts[cond].clone();
                    let c = e.resize(c, m, ty.bytes(), CastOp::Sext);
                    let (x, y) = (e.get(*then, ty), e.get(*els, ty));
                    c.iter().zip(x.iter().zip(&y)).map(|(&c, (&x, &y))| (c, x, y)).collect::<Vec<_>>().into_iter().map(|(c, x, y)| e.inst(InstKind::Select { cond: c, then: x, els: y }, vt(ty))).collect()
                }
                // `trunc(x >= w ? x - w : 0)`: one saturating subtraction
                // on the narrow lanes instead of widening, comparing and
                // narrowing again.
                (InstKind::Cast { op: CastOp::Trunc, arg }, Some(Kind::Vec(to))) if usub_sat_idiom(e.f, &p.kinds, *arg, to).is_some() => {
                    let (y, w) = usub_sat_idiom(e.f, &p.kinds, *arg, to).expect("checked");
                    let s = match sat_splats.get(&(w, to)) {
                        Some(&s) => s,
                        None => {
                            // min(w, max of the lane type), in the lane type.
                            let w0 = e.hoist.get(&w).copied().unwrap_or(w);
                            let wt = e.f.value_type(w0);
                            let vc = e.vc;
                            let max = e.f.ins(vc).iconst(wt, (1i64 << to.bits()) - 1);
                            let big = e.f.ins(vc).icmp(IntCC::Ugt, w0, max);
                            let clamped = e.f.ins(vc).select(big, max, w0);
                            let narrow = e.f.ins(vc).cast(CastOp::Trunc, clamped, to);
                            let s = e.splat(narrow, to);
                            sat_splats.insert((w, to), s);
                            s
                        }
                    };
                    let ys = e.parts[&y].clone();
                    ys.into_iter().map(|x| e.inst(InstKind::IntBinary { op: IntBinOp::UsubSat, lhs: x, rhs: s }, vt(to))).collect()
                }
                (InstKind::Cast { op, arg }, Some(Kind::Vec(to))) => match p.kinds.get(arg).copied() {
                    Some(Kind::Mask(m)) => {
                        let c = e.parts[arg].clone();
                        let c = e.resize(c, m, to.bytes(), CastOp::Sext);
                        if *op == CastOp::Zext {
                            let one = e.constant(1, to);
                            c.into_iter().map(|x| e.inst(InstKind::IntBinary { op: IntBinOp::And, lhs: x, rhs: one }, vt(to))).collect()
                        } else {
                            c
                        }
                    }
                    Some(Kind::Vec(from)) => {
                        let a = e.parts[arg].clone();
                        match op {
                            CastOp::Sext | CastOp::Zext | CastOp::Trunc => e.resize(a, from.bytes(), to.bytes(), if *op == CastOp::Trunc { CastOp::Trunc } else { *op }),
                            CastOp::Sitofp if to == Type::F32 => a.into_iter().map(|x| e.inst(InstKind::Cast { op: CastOp::Sitofp, arg: x }, vt(to))).collect(),
                            CastOp::Sitofp | CastOp::Fpromote => {
                                let op = *op;
                                a.iter().flat_map(|&x| [false, true].map(|high| (x, high))).collect::<Vec<_>>().into_iter().map(|(x, high)| e.inst(InstKind::Widen { op, arg: x, high }, vt(to))).collect()
                            }
                            CastOp::Fdemote => a.chunks(2).map(|c| (c[0], c[1])).collect::<Vec<_>>().into_iter().map(|(lo, hi)| e.inst(InstKind::Narrow { op: CastOp::Fdemote, lo, hi }, vt(to))).collect(),
                            k => unreachable!("analysis accepted the conversion {k:?}"),
                        }
                    }
                    k => unreachable!("cast of {k:?}"),
                },
                (k, kind) => unreachable!("analysis accepted {k:?} as {kind:?}"),
            };
            e.parts.insert(d.result.expect("result"), new);
        }
        // The next copy continues from this copy's accumulators.
        for red in &p.reds {
            let acc = e.parts[&red.next].clone();
            e.parts.insert(red.param, acc);
        }
    }
    let f = &mut *e.f;
    let vnext = f.ins(vb).int_binary(IntBinOp::Add, vi, step);
    let mut back = vec![vnext];
    for red in &p.reds {
        back.extend(e.parts[&red.next].iter().copied());
    }
    f.set_terminator(vb, Terminator::Br { target: vh, args: back });

    // Enter through the guard or the check; lay the new blocks out before
    // the loop.
    if let Some(Terminator::Br { target, args }) = f.block_mut(p.ph).term.as_mut() {
        *target = vg.unwrap_or(vc);
        args.clear();
    }
    let pos = f.layout.iter().position(|&x| x == h).expect("header in layout");
    f.layout.splice(pos..pos, vg.into_iter().chain([vc, vh, vb]).chain(vx));
}

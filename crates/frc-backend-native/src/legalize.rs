//! Rewrites the FIR bit operations `clz`, `ctz` and `popcnt` into
//! baseline integer operations before register allocation. (`bswap` is in
//! the baseline: the emitter writes `bswap r32/r64` and `rol r16, 8`,
//! audit R2a; it was expanded here into shifts and masks before.)
//!
//! The backend targets the x86-64 baseline: `popcnt` and `lzcnt`/`tzcnt`
//! are not part of it (and `bsr`/`bsf` leave their result undefined for a
//! zero operand), so each operation becomes a short branch-free sequence of
//! shifts, masks, additions and one multiplication — the textbook
//! "SWAR" population count and the classic smear/lowest-bit tricks that
//! reduce `clz` and `ctz` to it:
//!
//! * `popcnt(x)` — pair, nibble and byte sums, then `* 0x0101…01 >> (w-8)`;
//! * `clz(x)`    — `w - popcnt(smear(x))`, `smear` copying the top set bit
//!   into every lower position (zero stays zero, so `clz(0) = w`);
//! * `ctz(x)`    — `popcnt(!x & (x - 1))`: the bits below the lowest set bit
//!   (for a zero operand all `w` bits, so `ctz(0) = w`; operands narrower
//!   than 32 bits get a sentinel bit `1 << w` first).
//!
//! Narrow operands (8 and 16 bits) are zero-extended to 32 bits, computed
//! there and truncated back. The instruction that defines the original
//! result keeps its identity: it is rewritten in place to be the last step
//! of the sequence, the earlier steps are inserted before it, so no use has
//! to be replaced.

use frc_ir::{Block, CastOp, Function, InstKind, IntBinOp, IntUnOp, Type, Value};

/// Is `op` one this pass rewrites (all but `bswap`)?
fn expanded(op: IntUnOp) -> bool {
    op != IntUnOp::Bswap
}

/// Does `f` have an instruction this pass rewrites?
pub fn needed(f: &Function) -> bool {
    f.layout.iter().flat_map(|&b| f.block(b).insts.iter()).any(|&i| matches!(f.inst(i).kind, InstKind::IntUnary { op, .. } if expanded(op)))
}

/// `f` with its bit operations expanded.
pub fn run(f: &Function) -> Function {
    let mut f = f.clone();
    for b in f.layout.clone() {
        let mut k = 0;
        while k < f.block(b).insts.len() {
            let i = f.block(b).insts[k];
            if let InstKind::IntUnary { op, arg } = f.inst(i).kind {
                if !expanded(op) {
                    k += 1;
                    continue;
                }
                let t = f.value_type(arg);
                let mut s = Seq { f: &mut f, b, at: k };
                let kind = s.expand(op, arg, t);
                k = s.at;
                f.inst_mut(i).kind = kind;
            }
            k += 1;
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;
    use frc_ir::{Linkage, Signature};
    use std::collections::HashMap;

    fn mask(t: Type) -> u64 {
        if t.bits() == 64 {
            u64::MAX
        } else {
            (1u64 << t.bits()) - 1
        }
    }

    /// Run the straight-line integer code of `f`'s entry block on `x`.
    fn interpret(f: &Function, x: u64) -> u64 {
        let b = f.entry().expect("entry");
        let mut env: HashMap<Value, u64> = HashMap::new();
        env.insert(f.block(b).params[0], x & mask(f.value_type(f.block(b).params[0])));
        for &i in &f.block(b).insts {
            let d = f.inst(i);
            let r = d.result.expect("result");
            let t = f.value_type(r);
            let get = |v: &Value| env[v];
            let v = match &d.kind {
                InstKind::Iconst(k) => *k as u64,
                InstKind::Bnot(a) => !get(a),
                InstKind::Cast { op: CastOp::Zext, arg } => get(arg),
                InstKind::Cast { op: CastOp::Trunc, arg } => get(arg),
                InstKind::IntBinary { op, lhs, rhs } => {
                    let (a, b) = (get(lhs), get(rhs));
                    match op {
                        IntBinOp::Add => a.wrapping_add(b),
                        IntBinOp::Sub => a.wrapping_sub(b),
                        IntBinOp::Mul => a.wrapping_mul(b),
                        IntBinOp::And => a & b,
                        IntBinOp::Or => a | b,
                        IntBinOp::Xor => a ^ b,
                        IntBinOp::Shl => a << (b % u64::from(t.bits())),
                        IntBinOp::Ushr => a >> (b % u64::from(t.bits())),
                        other => panic!("unexpected {other:?}"),
                    }
                }
                other => panic!("unexpected instruction {other:?}"),
            };
            env.insert(r, v & mask(t));
        }
        match f.terminator(b) {
            Some(frc_ir::Terminator::Ret(Some(v))) => env[v],
            other => panic!("unexpected terminator {other:?}"),
        }
    }

    fn function(op: IntUnOp, t: Type) -> Function {
        let mut f = Function::new("f", Signature::new(vec![t], Some(t), false), Linkage::Local);
        let e = f.create_block();
        let x = f.append_block_param(e, t);
        let r = f.ins(e).int_unary(op, x);
        f.ins(e).ret(Some(r));
        f
    }

    /// Every bit operation at every width, on the edge values and a few
    /// thousand pseudo-random ones (many with long runs of zeros), gives what
    /// `IntUnOp::eval` does after expansion into baseline integer operations.
    #[test]
    fn expansions_compute_what_the_operation_does() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for op in [IntUnOp::Clz, IntUnOp::Ctz, IntUnOp::Popcnt] {
            for t in [Type::I8, Type::I16, Type::I32, Type::I64] {
                let f = function(op, t);
                assert!(needed(&f));
                let g = run(&f);
                assert!(!needed(&g), "{op:?} {t:?} left in place");
                let m = frc_ir::Module::new("t");
                let mut m2 = m.clone();
                m2.functions.push(g.clone());
                assert_eq!(frc_ir_verifier::verify_module(&m2), vec![], "{op:?} {t:?}");
                let w = t.bits();
                let mut values: Vec<u64> = vec![0, 1, 2, 3, 0x80, 0xff, 0x100, 0x7fff, 0x8000, 0xffff, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff, 0x1_0000_0000, u64::MAX, u64::MAX - 1, 1 << 63, (1 << 63) - 1];
                for i in 0..64 {
                    values.push(1u64 << i);
                    values.push((1u64 << i).wrapping_sub(1));
                    values.push((1u64 << i).wrapping_neg());
                }
                for _ in 0..3000 {
                    let r = next();
                    values.push((r >> (next() % 64)) << (next() % 8));
                }
                for v in values {
                    let want = op.eval(v, w);
                    let got = interpret(&g, v);
                    assert_eq!(got, want, "{op:?} on i{w} of {:#x}", v & mask(t));
                }
            }
        }
    }

    /// `bswap` stays for the emitter (audit R2a), also next to an operation
    /// that is expanded.
    #[test]
    fn byte_swaps_are_left_to_the_emitter() {
        for t in [Type::I16, Type::I32, Type::I64] {
            let f = function(IntUnOp::Bswap, t);
            assert!(!needed(&f), "{t:?}");
            let mut f = Function::new("f", Signature::new(vec![t], Some(t), false), Linkage::Local);
            let e = f.create_block();
            let x = f.append_block_param(e, t);
            let s = f.ins(e).int_unary(IntUnOp::Bswap, x);
            let c = f.ins(e).int_unary(IntUnOp::Popcnt, s);
            f.ins(e).ret(Some(c));
            assert!(needed(&f));
            let g = run(&f);
            let ops: Vec<IntUnOp> = g.block(e).insts.iter().filter_map(|&i| match g.inst(i).kind {
                InstKind::IntUnary { op, .. } => Some(op),
                _ => None,
            }).collect();
            assert_eq!(ops, vec![IntUnOp::Bswap], "{t:?}");
            assert!(!needed(&g));
        }
    }

    #[test]
    fn functions_without_bit_operations_are_left_alone() {
        let mut f = Function::new("f", Signature::new(vec![Type::I32], Some(Type::I32), false), Linkage::Local);
        let e = f.create_block();
        let x = f.append_block_param(e, Type::I32);
        let r = f.ins(e).bnot(x);
        f.ins(e).ret(Some(r));
        assert!(!needed(&f));
        assert_eq!(run(&f).inst_count(), f.inst_count());
    }
}

/// Instructions inserted one after the other before position `at`.
struct Seq<'a> {
    f: &'a mut Function,
    b: Block,
    at: usize,
}

impl Seq<'_> {
    fn put(&mut self, kind: InstKind, ty: Type) -> Value {
        let (_, v) = self.f.insert_inst(self.b, self.at, kind, Some(ty));
        self.at += 1;
        v.expect("an instruction with a result")
    }

    /// The constant `v` (the low bits of it) as a `ty` value.
    fn c(&mut self, ty: Type, v: u64) -> Value {
        let x = match ty.bits() {
            32 => i64::from(v as i32),
            _ => v as i64,
        };
        self.put(InstKind::Iconst(x), ty)
    }

    fn bin(&mut self, op: IntBinOp, lhs: Value, rhs: Value, ty: Type) -> Value {
        self.put(InstKind::IntBinary { op, lhs, rhs }, ty)
    }

    /// `v op k`.
    fn bink(&mut self, op: IntBinOp, v: Value, k: u64, ty: Type) -> Value {
        let c = self.c(ty, k);
        self.bin(op, v, c, ty)
    }

    /// The pattern `byte` repeated over the width of `ty`.
    fn rep(ty: Type, byte: u64) -> u64 {
        if ty.bits() == 64 {
            byte * 0x0101_0101_0101_0101
        } else {
            byte * 0x0101_0101
        }
    }

    /// The last instruction of `kind` (in the domain type `d`), narrowed to
    /// `t` when `t` is narrower.
    fn narrow(&mut self, kind: InstKind, d: Type, t: Type) -> InstKind {
        if d == t {
            return kind;
        }
        let v = self.put(kind, d);
        InstKind::Cast { op: CastOp::Trunc, arg: v }
    }

    /// The last instruction of the sequence computing the number of one
    /// bits of `x` (a `d` value) as a `d` value.
    fn popcnt(&mut self, x: Value, d: Type) -> InstKind {
        use IntBinOp::*;
        let t = self.bink(Ushr, x, 1, d);
        let t = self.bink(And, t, Self::rep(d, 0x55), d);
        let x1 = self.bin(Sub, x, t, d);
        let lo = self.bink(And, x1, Self::rep(d, 0x33), d);
        let hi = self.bink(Ushr, x1, 2, d);
        let hi = self.bink(And, hi, Self::rep(d, 0x33), d);
        let x2 = self.bin(Add, lo, hi, d);
        let s = self.bink(Ushr, x2, 4, d);
        let x3 = self.bin(Add, x2, s, d);
        let x3 = self.bink(And, x3, Self::rep(d, 0x0f), d);
        let p = self.bink(Mul, x3, Self::rep(d, 0x01), d);
        let c = self.c(d, u64::from(d.bits() - 8));
        InstKind::IntBinary { op: Ushr, lhs: p, rhs: c }
    }

    /// The final instruction of `op` on `arg` (of type `t`).
    fn expand(&mut self, op: IntUnOp, arg: Value, t: Type) -> InstKind {
        use IntBinOp::*;
        // The domain: at least 32 bits, the operand zero-extended.
        let d = if t.bits() < 32 { Type::I32 } else { t };
        let x = if d == t { arg } else { self.put(InstKind::Cast { op: CastOp::Zext, arg }, d) };
        match op {
            IntUnOp::Popcnt => {
                let kind = self.popcnt(x, d);
                self.narrow(kind, d, t)
            }
            IntUnOp::Clz => {
                // Smear the top set bit over every lower position.
                let mut y = x;
                let mut k = 1;
                while k < d.bits() {
                    let s = self.bink(Ushr, y, u64::from(k), d);
                    y = self.bin(Or, y, s, d);
                    k *= 2;
                }
                let kind = self.popcnt(y, d);
                let pc = self.put(kind, d);
                let w = self.c(d, u64::from(t.bits()));
                self.narrow(InstKind::IntBinary { op: Sub, lhs: w, rhs: pc }, d, t)
            }
            IntUnOp::Ctz => {
                // A sentinel above a narrow operand makes `ctz(0)` its width.
                let y = if d == t { x } else { self.bink(Or, x, 1u64 << t.bits(), d) };
                let ny = self.put(InstKind::Bnot(y), d);
                let m = self.bink(Sub, y, 1, d);
                let below = self.bin(And, ny, m, d);
                let kind = self.popcnt(below, d);
                self.narrow(kind, d, t)
            }
            IntUnOp::Bswap => unreachable!("byte swaps are emitted as `bswap` (emit.rs)"),
        }
    }
}

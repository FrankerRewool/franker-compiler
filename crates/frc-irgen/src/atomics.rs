//! GNU atomic builtins (`__atomic_*`, `__sync_*`; docs/COMPAT_AUDIT.md G9)
//! to the FIR atomic instructions. They work on the integer of the
//! object's size (a pointer object as its 64 bits; the generic forms move
//! the object's bytes through that integer, whatever its type).

use super::*;
use frc_ir::{AtomicOrder, AtomicRmwOp};
use frc_sema::hir::{AtomicArith, AtomicOp, MemOrder};

fn fir_order(o: MemOrder) -> AtomicOrder {
    match o {
        MemOrder::Relaxed => AtomicOrder::Relaxed,
        MemOrder::Acquire => AtomicOrder::Acquire,
        MemOrder::Release => AtomicOrder::Release,
        MemOrder::AcqRel => AtomicOrder::AcqRel,
        MemOrder::SeqCst => AtomicOrder::SeqCst,
    }
}

fn rmw_op(a: AtomicArith) -> AtomicRmwOp {
    match a {
        AtomicArith::Add => AtomicRmwOp::Add,
        AtomicArith::Sub => AtomicRmwOp::Sub,
        AtomicArith::And => AtomicRmwOp::And,
        AtomicArith::Or => AtomicRmwOp::Or,
        AtomicArith::Xor => AtomicRmwOp::Xor,
        AtomicArith::Nand => AtomicRmwOp::Nand,
    }
}

impl Lowerer<'_> {
    /// An [`ExprKind::Atomic`]; its value (none for a `void` one).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn atomic(&mut self, c: &mut FnCtx, op: AtomicOp, args: &[Expr], order: MemOrder, failure: MemOrder, size: u8, pointer: bool) -> Option<Value> {
        let o = fir_order(order);
        if let AtomicOp::Fence { signal } = op {
            let b = c.block();
            c.f.ins(b).fence(o, signal);
            return None;
        }
        let it = match size {
            1 => Type::I8,
            2 => Type::I16,
            4 => Type::I32,
            _ => Type::I64,
        };
        let p = self.expr(c, &args[0]).expect("object pointer");
        // A value of the object's type as the integer the instruction works
        // on (a pointer as its 64 bits), and back.
        let bits = |c: &mut FnCtx, v: Value| {
            if c.f.value_type(v) == Type::Ptr {
                let b = c.block();
                c.f.ins(b).cast(CastOp::PtrToInt, v, Type::I64)
            } else {
                v
            }
        };
        let unbits = |c: &mut FnCtx, v: Value| {
            if pointer {
                let b = c.block();
                c.f.ins(b).cast(CastOp::IntToPtr, v, Type::Ptr)
            } else {
                v
            }
        };
        let load_plain = |c: &mut FnCtx, at: Value| {
            let b = c.block();
            c.f.ins(b).load(it, at, 0)
        };
        let store_plain = |c: &mut FnCtx, v: Value, at: Value| {
            let b = c.block();
            c.f.ins(b).store(v, at, 0);
        };
        match op {
            AtomicOp::Load { generic } => {
                let ret = generic.then(|| self.expr(c, &args[1]).expect("result pointer"));
                let b = c.block();
                let r = c.f.ins(b).atomic_load(it, p, o);
                match ret {
                    Some(at) => {
                        store_plain(c, r, at);
                        None
                    }
                    None => Some(unbits(c, r)),
                }
            }
            AtomicOp::Store { generic } => {
                let x = self.expr(c, &args[1]).expect("value");
                let v = if generic { load_plain(c, x) } else { bits(c, x) };
                let b = c.block();
                c.f.ins(b).atomic_store(v, p, o);
                None
            }
            AtomicOp::Exchange { generic } => {
                let x = self.expr(c, &args[1]).expect("value");
                let ret = generic.then(|| self.expr(c, &args[2]).expect("result pointer"));
                let v = if generic { load_plain(c, x) } else { bits(c, x) };
                let b = c.block();
                let old = c.f.ins(b).atomic_rmw(AtomicRmwOp::Xchg, p, v, o);
                match ret {
                    Some(at) => {
                        store_plain(c, old, at);
                        None
                    }
                    None => Some(unbits(c, old)),
                }
            }
            AtomicOp::CompareExchange { generic } => {
                let expected_at = self.expr(c, &args[1]).expect("expected pointer");
                let d = self.expr(c, &args[2]).expect("desired");
                let d = if generic { load_plain(c, d) } else { bits(c, d) };
                let e = load_plain(c, expected_at);
                let b = c.block();
                let old = c.f.ins(b).atomic_cas(p, e, d, o, fir_order(failure));
                let ok = c.f.ins(b).icmp(IntCC::Eq, old, e);
                // On failure the current value goes to `*expected`.
                let failed = c.f.create_block();
                let join = c.f.create_block();
                c.f.ins(b).condbr(ok, join, vec![], failed, vec![]);
                c.cur = None;
                c.switch_to(failed);
                store_plain(c, old, expected_at);
                c.br(join);
                c.switch_to(join);
                let b = c.block();
                Some(c.f.ins(b).cast(CastOp::Zext, ok, Type::I8))
            }
            AtomicOp::FetchOp(a) | AtomicOp::OpFetch(a) => {
                let x = self.expr(c, &args[1]).expect("operand");
                let v = bits(c, x);
                let b = c.block();
                let old = c.f.ins(b).atomic_rmw(rmw_op(a), p, v, o);
                let r = if matches!(op, AtomicOp::OpFetch(_)) {
                    let mut i = c.f.ins(b);
                    match a {
                        AtomicArith::Add => i.int_binary(IntBinOp::Add, old, v),
                        AtomicArith::Sub => i.int_binary(IntBinOp::Sub, old, v),
                        AtomicArith::And => i.int_binary(IntBinOp::And, old, v),
                        AtomicArith::Or => i.int_binary(IntBinOp::Or, old, v),
                        AtomicArith::Xor => i.int_binary(IntBinOp::Xor, old, v),
                        AtomicArith::Nand => {
                            let t = i.int_binary(IntBinOp::And, old, v);
                            i.bnot(t)
                        }
                    }
                } else {
                    old
                };
                Some(unbits(c, r))
            }
            AtomicOp::ValCas | AtomicOp::BoolCas => {
                let x = self.expr(c, &args[1]).expect("old value");
                let y = self.expr(c, &args[2]).expect("new value");
                let (e, d) = (bits(c, x), bits(c, y));
                let b = c.block();
                let old = c.f.ins(b).atomic_cas(p, e, d, o, fir_order(failure));
                if op == AtomicOp::ValCas {
                    Some(unbits(c, old))
                } else {
                    let ok = c.f.ins(b).icmp(IntCC::Eq, old, e);
                    Some(c.f.ins(b).cast(CastOp::Zext, ok, Type::I8))
                }
            }
            AtomicOp::TestAndSet => {
                let b = c.block();
                let one = c.f.ins(b).iconst(Type::I8, 1);
                let old = c.f.ins(b).atomic_rmw(AtomicRmwOp::Xchg, p, one, o);
                let zero = c.f.ins(b).iconst(Type::I8, 0);
                let was = c.f.ins(b).icmp(IntCC::Ne, old, zero);
                Some(c.f.ins(b).cast(CastOp::Zext, was, Type::I8))
            }
            AtomicOp::Clear => {
                let b = c.block();
                let zero = c.f.ins(b).iconst(Type::I8, 0);
                c.f.ins(b).atomic_store(zero, p, o);
                None
            }
            AtomicOp::Fence { .. } => unreachable!("handled above"),
        }
    }
}

/// The integer type an atomic access of a value of FIR type `t` works on
/// (a pointer: its 64 bits; a float: its bits).
fn bits_type(t: Type) -> Type {
    match t {
        Type::F32 => Type::I32,
        Type::F64 | Type::Ptr => Type::I64,
        t => t,
    }
}

impl Lowerer<'_> {
    /// `v` as the integer of its bits (a float through a stack temporary:
    /// FIR has no bit cast).
    fn to_bits(c: &mut FnCtx, v: Value) -> Value {
        let t = c.f.value_type(v);
        let b = c.block();
        match t {
            Type::Ptr => c.f.ins(b).cast(CastOp::PtrToInt, v, Type::I64),
            Type::F32 | Type::F64 => {
                let tmp = c.new_slot(8, 8);
                let a = c.slot_addr(b, tmp);
                c.f.ins(b).store(v, a, 0);
                c.f.ins(b).load(bits_type(t), a, 0)
            }
            _ => v,
        }
    }

    /// The value of FIR type `t` whose bits are `bits`.
    fn from_bits(c: &mut FnCtx, bits: Value, t: Type) -> Value {
        let b = c.block();
        match t {
            Type::Ptr => c.f.ins(b).cast(CastOp::IntToPtr, bits, Type::Ptr),
            Type::F32 | Type::F64 => {
                let tmp = c.new_slot(8, 8);
                let a = c.slot_addr(b, tmp);
                c.f.ins(b).store(bits, a, 0);
                c.f.ins(b).load(t, a, 0)
            }
            _ => bits,
        }
    }

    /// Reading an `_Atomic` object: a sequentially consistent load.
    pub(super) fn atomic_load_lv(c: &mut FnCtx, lv: &LVal) -> Value {
        let b = c.block();
        let r = c.f.ins(b).atomic_load(bits_type(lv.fty), lv.addr, AtomicOrder::SeqCst);
        Self::from_bits(c, r, lv.fty)
    }

    /// Assigning an `_Atomic` object: a sequentially consistent store.
    pub(super) fn atomic_store_lv(c: &mut FnCtx, lv: &LVal, v: Value) {
        let bits = Self::to_bits(c, v);
        let b = c.block();
        c.f.ins(b).atomic_store(bits, lv.addr, AtomicOrder::SeqCst);
    }

    /// Replace the value of an `_Atomic` object by `f(old)` with a
    /// compare-exchange loop (sequentially consistent): `f` runs again
    /// when another thread changed the object in between. Returns the old
    /// and the new value.
    fn atomic_cas_loop(&mut self, c: &mut FnCtx, lv: &LVal, f: &mut dyn FnMut(&mut Self, &mut FnCtx, Value) -> Value) -> (Value, Value) {
        let it = bits_type(lv.fty);
        let b = c.block();
        let first = c.f.ins(b).atomic_load(it, lv.addr, AtomicOrder::Relaxed);
        let top = c.f.create_block();
        let old_bits = c.f.append_block_param(top, it);
        c.f.ins(b).br(top, vec![first]);
        c.cur = None;
        c.switch_to(top);
        let cur = Self::from_bits(c, old_bits, lv.fty);
        let new = f(self, c, cur);
        let new_bits = Self::to_bits(c, new);
        let b = c.block();
        let prev = c.f.ins(b).atomic_cas(lv.addr, old_bits, new_bits, AtomicOrder::SeqCst, AtomicOrder::SeqCst);
        let ok = c.f.ins(b).icmp(IntCC::Eq, prev, old_bits);
        let done = c.f.create_block();
        let old_p = c.f.append_block_param(done, lv.fty);
        let new_p = c.f.append_block_param(done, lv.fty);
        c.f.ins(b).condbr(ok, done, vec![cur, new], top, vec![prev]);
        c.cur = None;
        c.switch_to(done);
        (old_p, new_p)
    }

    /// `x op= rhs` on an `_Atomic` object: one atomic read-modify-write for
    /// `+ - & | ^` on an integer computed in its own type, else a
    /// compare-exchange loop. The value is the new value.
    pub(super) fn atomic_compound(&mut self, c: &mut FnCtx, lv: &LVal, op: BinaryOp, place_ty: QualType, compute_ty: QualType, rhs: &Expr) -> Value {
        let r = self.expr(c, rhs).expect("value");
        let int_place = self.types.int_kind(place_ty.ty).is_some_and(|k| k != IntKind::Bool && !k.is_wide());
        let rmw = match op {
            BinaryOp::Add => Some((AtomicRmwOp::Add, IntBinOp::Add)),
            BinaryOp::Sub => Some((AtomicRmwOp::Sub, IntBinOp::Sub)),
            BinaryOp::BitAnd => Some((AtomicRmwOp::And, IntBinOp::And)),
            BinaryOp::BitOr => Some((AtomicRmwOp::Or, IntBinOp::Or)),
            BinaryOp::BitXor => Some((AtomicRmwOp::Xor, IntBinOp::Xor)),
            _ => None,
        };
        if let (true, true, Some((rop, iop))) = (int_place, place_ty.ty == compute_ty.ty, rmw) {
            let b = c.block();
            let old = c.f.ins(b).atomic_rmw(rop, lv.addr, r, AtomicOrder::SeqCst);
            return c.f.ins(b).int_binary(iop, old, r);
        }
        let place = place_ty.unqualified();
        self.atomic_cas_loop(c, lv, &mut |s: &mut Self, c: &mut FnCtx, cur: Value| {
            let cur_c = s.convert(c, cur, place, compute_ty);
            let class = s.class_of(compute_ty.ty);
            let res = s.arith(c, op, class, cur_c, r);
            s.convert(c, res, compute_ty, place)
        })
        .1
    }

    /// `p += n` / `p -= n` (`n` elements of `elem_size` bytes) on an `_Atomic`
    /// pointer: one atomic add. Returns the old and the new pointer.
    pub(super) fn atomic_ptr_add(c: &mut FnCtx, lv: &LVal, n: Value, elem_size: u64, negate: bool) -> (Value, Value) {
        let b = c.block();
        let mut d = n;
        if elem_size != 1 {
            let sz = c.f.ins(b).iconst(Type::I64, elem_size as i64);
            d = c.f.ins(b).int_binary(IntBinOp::Mul, d, sz);
        }
        let (rop, iop) = if negate { (AtomicRmwOp::Sub, IntBinOp::Sub) } else { (AtomicRmwOp::Add, IntBinOp::Add) };
        let old = c.f.ins(b).atomic_rmw(rop, lv.addr, d, AtomicOrder::SeqCst);
        let new = c.f.ins(b).int_binary(iop, old, d);
        let old_p = c.f.ins(b).cast(CastOp::IntToPtr, old, Type::Ptr);
        let new_p = c.f.ins(b).cast(CastOp::IntToPtr, new, Type::Ptr);
        (old_p, new_p)
    }

    /// `++`/`--` on an `_Atomic` object: an atomic add for integers and
    /// pointers, a compare-exchange loop for `_Bool` and floating types.
    pub(super) fn atomic_incdec(&mut self, c: &mut FnCtx, lv: &LVal, place_ty: QualType, is_inc: bool, is_pre: bool, elem_size: u64) -> Value {
        let (old, new) = if lv.fty == Type::Ptr {
            let b = c.block();
            let one = c.f.ins(b).iconst(Type::I64, 1);
            Self::atomic_ptr_add(c, lv, one, elem_size, !is_inc)
        } else if self.types.int_kind(place_ty.ty).is_some_and(|k| k != IntKind::Bool && !k.is_wide()) {
            let b = c.block();
            let one = c.f.ins(b).iconst(lv.fty, 1);
            let (rop, iop) = if is_inc { (AtomicRmwOp::Add, IntBinOp::Add) } else { (AtomicRmwOp::Sub, IntBinOp::Sub) };
            let old = c.f.ins(b).atomic_rmw(rop, lv.addr, one, AtomicOrder::SeqCst);
            let new = c.f.ins(b).int_binary(iop, old, one);
            (old, new)
        } else {
            let fty = lv.fty;
            self.atomic_cas_loop(c, lv, &mut |_s: &mut Self, c: &mut FnCtx, cur: Value| {
                let b = c.block();
                if fty.is_float() {
                    let one = c.f.ins(b).float_const(fty, 1.0);
                    c.f.ins(b).float_binary(if is_inc { FloatBinOp::Fadd } else { FloatBinOp::Fsub }, cur, one)
                } else if is_inc {
                    // `_Bool`: 1 after `++`, `!b` after `--`.
                    c.f.ins(b).iconst(Type::I8, 1)
                } else {
                    let z = c.f.ins(b).iconst(Type::I8, 0);
                    let is_zero = c.f.ins(b).icmp(IntCC::Eq, cur, z);
                    c.f.ins(b).cast(CastOp::Zext, is_zero, Type::I8)
                }
            })
        };
        if is_pre {
            new
        } else {
            old
        }
    }
}
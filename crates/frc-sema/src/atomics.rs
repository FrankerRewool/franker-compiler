//! GNU atomic builtins: `__atomic_*` and `__sync_*` (docs/COMPAT_AUDIT.md
//! G9), checked as gcc checks them and lowered to [`ExprKind::Atomic`].
//!
//! The object is the one the first argument points to: an integer (`_Bool`
//! too, except for arithmetic) or a pointer of 1, 2, 4 or 8 bytes — any
//! type of those sizes for the generic forms (`__atomic_load(p, ret, mo)`).
//! A 16-byte object (`__int128`, gcc: `cmpxchg16b` or libatomic) is
//! `E0900`. Arithmetic on a pointer object is in bytes, not scaled (gcc's
//! documented rule). A memory order that is not a constant is `seq_cst`;
//! one that is invalid for the operation is replaced by `seq_cst` with gcc's
//! warning. `__sync_*` are full barriers (`seq_cst`), except
//! `__sync_lock_test_and_set` (acquire) and `__sync_lock_release` (release).

use crate::hir::{AtomicArith, AtomicOp, Expr, ExprKind, MemOrder};
use crate::types::{IntKind, QualType};
use crate::{SResult, Sema};
use frc_ast as ast;
use frc_diagnostics::Span;
use frc_lexer::builtins::AtomicBuiltin as A;

impl Sema<'_> {
    /// The memory order an argument stands for (`__ATOMIC_*`: 0 to 5).
    fn mem_order(&mut self, name: &str, arg: &ast::Expr) -> SResult<MemOrder> {
        let v = self.expr_rvalue(arg)?;
        if !self.types.is_integer(v.type_id()) {
            return self.error(arg.span, format!("memory order argument to '{name}' is not an integer"));
        }
        Ok(match crate::const_eval::eval(&v, &self.types).and_then(|c| c.as_int()) {
            Some(0) => MemOrder::Relaxed,
            Some(1 | 2) => MemOrder::Acquire,
            Some(3) => MemOrder::Release,
            Some(4) => MemOrder::AcqRel,
            Some(5) => MemOrder::SeqCst,
            Some(_) => {
                self.warn(arg.span, format!("invalid memory model argument to '{name}'"));
                MemOrder::SeqCst
            }
            // Not a constant: the strongest order, as gcc does.
            None => MemOrder::SeqCst,
        })
    }

    /// An order the operation cannot have becomes `seq_cst` (gcc's warning).
    fn checked_order(&mut self, name: &str, span: Span, o: MemOrder, allowed: &[MemOrder]) -> MemOrder {
        if allowed.contains(&o) {
            o
        } else {
            self.warn(span, format!("invalid memory model for '{name}'"));
            MemOrder::SeqCst
        }
    }

    pub(crate) fn atomic_builtin(&mut self, name: &str, b: A, args: &[ast::Expr], span: Span) -> SResult<Expr> {
        use MemOrder::*;
        let void = QualType::new(self.types.void);
        let bool_ty = QualType::new(self.types.bool_);
        let arity = |s: &mut Self, n: usize| -> SResult<()> {
            if args.len() < n {
                return s.error(span, format!("too few arguments to function '{name}'"));
            }
            if args.len() > n {
                return s.error(span, format!("too many arguments to function '{name}'"));
            }
            Ok(())
        };
        let fence = |s: &mut Self, signal: bool, order: MemOrder| s.mk(ExprKind::Atomic { op: AtomicOp::Fence { signal }, args: Vec::new(), order, failure: order, size: 0, pointer: false }, void, span);
        match b {
            A::ThreadFence | A::SignalFence => {
                arity(self, 1)?;
                let o = self.mem_order(name, &args[0])?;
                return Ok(fence(self, b == A::SignalFence, o));
            }
            A::SyncSynchronize => {
                arity(self, 0)?;
                return Ok(fence(self, false, SeqCst));
            }
            A::AlwaysLockFree | A::IsLockFree => {
                arity(self, 2)?;
                let size = self.expr_rvalue(&args[0])?;
                let size_v = crate::const_eval::eval(&size, &self.types).and_then(|c| c.as_int());
                let p = self.expr_rvalue(&args[1])?;
                if !self.types.is_pointer(p.type_id()) && !self.types.is_integer(p.type_id()) {
                    return self.error(args[1].span, format!("second argument to '{name}' must be a pointer"));
                }
                let Some(n) = size_v else {
                    if b == A::AlwaysLockFree {
                        return self.error(args[0].span, format!("non-constant argument 1 to '{name}'"));
                    }
                    return self.unsupported(args[0].span, &format!("'{name}' with a size that is not a constant (gcc calls libatomic)"));
                };
                // Lock-free: the sizes of the atomic instructions (16 bytes
                // needs cmpxchg16b, which the baseline does not have).
                let free = matches!(n, 1 | 2 | 4 | 8);
                return Ok(self.int_lit(u64::from(free), self.types.bool_, span));
            }
            _ => {}
        }
        let (n_args, order_at) = match b {
            A::Load { generic: false } | A::TestAndSet | A::Clear => (2, Some(1)),
            A::Load { generic: true } | A::Store { .. } | A::Exchange { generic: false } | A::FetchOp(_) | A::OpFetch(_) => (3, Some(2)),
            A::Exchange { generic: true } => (4, Some(3)),
            A::CompareExchange { .. } => (6, Some(4)),
            A::SyncBoolCas | A::SyncValCas => (3, None),
            A::SyncLockTestAndSet => (2, None),
            A::SyncLockRelease => (1, None),
            // `__sync_fetch_and_add(p, v, ...)`: gcc ignores further arguments.
            A::SyncFetchOp(_) | A::SyncOpFetch(_) => (args.len().max(2), None),
            A::ThreadFence | A::SignalFence | A::SyncSynchronize | A::AlwaysLockFree | A::IsLockFree => unreachable!("handled above"),
        };
        arity(self, n_args)?;
        // The object.
        let p = self.expr_rvalue(&args[0])?;
        let Some(pointee) = self.types.pointee(p.type_id()) else {
            return self.error(args[0].span, format!("argument 1 of '{name}' must be a pointer type"));
        };
        let t = QualType::new(pointee.ty);
        let generic = matches!(b, A::Load { generic: true } | A::Store { generic: true } | A::Exchange { generic: true } | A::CompareExchange { generic: true });
        let byte_op = matches!(b, A::TestAndSet | A::Clear);
        let arith = match b {
            A::FetchOp(a) | A::OpFetch(a) | A::SyncFetchOp(a) | A::SyncOpFetch(a) => Some(a),
            _ => None,
        };
        let is_ptr = self.types.is_pointer(t.ty);
        let size = if byte_op {
            1
        } else {
            let Some(size) = self.types.size_of(t.ty) else {
                return self.error(args[0].span, format!("argument 1 of '{name}' must be a pointer to a complete type"));
            };
            if !generic && !self.types.is_integer(t.ty) && !is_ptr {
                return self.error(args[0].span, format!("operand type '{}' is incompatible with argument 1 of '{name}'", self.type_name(p.ty)));
            }
            if arith.is_some() && self.types.int_kind(t.ty) == Some(IntKind::Bool) {
                return self.error(args[0].span, format!("operand type '{}' is incompatible with argument 1 of '{name}'", self.type_name(p.ty)));
            }
            if arith.is_some_and(|a| a != AtomicArith::Add && a != AtomicArith::Sub) && is_ptr {
                return self.error(args[0].span, format!("operand type '{}' is incompatible with argument 1 of '{name}'", self.type_name(p.ty)));
            }
            match size {
                1 | 2 | 4 | 8 => size as u8,
                16 => return self.unsupported(args[0].span, &format!("'{name}' on a 16-byte object (gcc uses cmpxchg16b or libatomic)")),
                _ => return self.unsupported(args[0].span, &format!("'{name}' on an object of {size} bytes (gcc calls libatomic)")),
            }
        };
        // A pointer of the object's size (generic forms) / to the object's type.
        let size_ptr = |s: &mut Self, k: usize| -> SResult<Expr> {
            let e = s.expr_rvalue(&args[k])?;
            let ok = s.types.pointee(e.type_id()).is_some_and(|q| s.types.size_of(q.ty) == Some(u64::from(size)));
            if !ok {
                return s.error(args[k].span, format!("size mismatch in argument {} of '{name}'", k + 1));
            }
            Ok(e)
        };
        let value = |s: &mut Self, k: usize| -> SResult<Expr> {
            let e = s.expr_rvalue(&args[k])?;
            // Pointer arithmetic is in bytes: the operand is an integer.
            let to = if is_ptr && arith.is_some() { QualType::new(s.types.long) } else { t };
            s.convert_assign(e, to, "passing argument to parameter of type")
        };
        let order = match order_at {
            Some(k) => self.mem_order(name, &args[k])?,
            None => match b {
                A::SyncLockTestAndSet => Acquire,
                A::SyncLockRelease => Release,
                _ => SeqCst,
            },
        };
        let load_orders = [Relaxed, Acquire, SeqCst];
        let store_orders = [Relaxed, Release, SeqCst];
        let (op, rest, ty, order, failure) = match b {
            A::Load { generic } => {
                let order = self.checked_order(name, args[order_at.unwrap_or(0)].span, order, &load_orders);
                let rest = if generic { vec![size_ptr(self, 1)?] } else { Vec::new() };
                (AtomicOp::Load { generic }, rest, if generic { void } else { t }, order, order)
            }
            A::Store { generic } => {
                let order = self.checked_order(name, args[2].span, order, &store_orders);
                let rest = vec![if generic { size_ptr(self, 1)? } else { value(self, 1)? }];
                (AtomicOp::Store { generic }, rest, void, order, order)
            }
            A::Exchange { generic } => {
                let rest = if generic { vec![size_ptr(self, 1)?, size_ptr(self, 2)?] } else { vec![value(self, 1)?] };
                (AtomicOp::Exchange { generic }, rest, if generic { void } else { t }, order, order)
            }
            A::CompareExchange { generic } => {
                let expected = size_ptr(self, 1)?;
                let desired = if generic { size_ptr(self, 2)? } else { value(self, 2)? };
                // `weak` (no effect: x86-64 has a strong compare-exchange).
                let weak = self.expr_rvalue(&args[3])?;
                if !self.types.is_scalar(weak.type_id()) {
                    return self.error(args[3].span, format!("argument 4 of '{name}' must be a scalar"));
                }
                let mut failure = self.mem_order(name, &args[5])?;
                let mut order = order;
                if matches!(failure, Release | AcqRel) {
                    self.warn(args[5].span, format!("invalid failure memory model for '{name}'"));
                    failure = SeqCst;
                }
                let rank = |o: MemOrder| match o {
                    Relaxed => 0,
                    Acquire | Release => 1,
                    AcqRel => 2,
                    SeqCst => 3,
                };
                if rank(failure) > rank(order) {
                    self.warn(args[5].span, format!("failure memory model cannot be stronger than success memory model for '{name}'"));
                    order = SeqCst;
                    failure = SeqCst;
                }
                (AtomicOp::CompareExchange { generic }, vec![expected, desired], bool_ty, order, failure)
            }
            A::FetchOp(a) | A::SyncFetchOp(a) => (AtomicOp::FetchOp(a), vec![value(self, 1)?], t, order, order),
            A::OpFetch(a) | A::SyncOpFetch(a) => (AtomicOp::OpFetch(a), vec![value(self, 1)?], t, order, order),
            A::SyncBoolCas | A::SyncValCas => {
                let rest = vec![value(self, 1)?, value(self, 2)?];
                (if b == A::SyncBoolCas { AtomicOp::BoolCas } else { AtomicOp::ValCas }, rest, if b == A::SyncBoolCas { bool_ty } else { t }, SeqCst, SeqCst)
            }
            A::SyncLockTestAndSet => (AtomicOp::Exchange { generic: false }, vec![value(self, 1)?], t, Acquire, Acquire),
            A::SyncLockRelease => {
                let zero = self.int_lit(0, self.types.int, span);
                let zero = self.convert_assign(zero, t, "passing argument to parameter of type")?;
                (AtomicOp::Store { generic: false }, vec![zero], void, Release, Release)
            }
            A::TestAndSet => (AtomicOp::TestAndSet, Vec::new(), bool_ty, order, order),
            A::Clear => {
                let order = self.checked_order(name, args[1].span, order, &store_orders);
                (AtomicOp::Clear, Vec::new(), void, order, order)
            }
            A::ThreadFence | A::SignalFence | A::SyncSynchronize | A::AlwaysLockFree | A::IsLockFree => unreachable!("handled above"),
        };
        // The pointer operand as `void *` for the byte operations (any
        // object pointer is accepted, as with gcc).
        let p = if byte_op {
            let vp = QualType::new(self.types.pointer_to(QualType::new(self.types.void)));
            self.cast_to(p, vp)
        } else {
            p
        };
        let mut all = vec![p];
        all.extend(rest);
        // `_Atomic` and other qualifiers of the object do not reach the value.
        let ty = QualType::new(ty.ty);
        Ok(self.mk(ExprKind::Atomic { op, args: all, order, failure, size, pointer: is_ptr && !generic }, ty, span))
    }
}

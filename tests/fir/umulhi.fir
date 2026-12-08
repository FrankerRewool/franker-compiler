; R3a of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: `umulhi.i64 a, b`, the
; high 64 bits of the unsigned 128-bit product (irgen makes it for
; `__int128` multiplication). Folded: two constants (2^64-1 squared has
; the high half 2^64-2), a factor 0 or 1 on either side (the high half is
; 0), a power of two 2^k on either side (`ushr` by 64-k: 4096 gives 52,
; 2^63 gives 1). The same product with its operands swapped is one value
; (`umulhi` is commutative). Left alone: two variables, a constant that is
; not a power of two (19), and 2^64-1 (not a power of two as an unsigned
; value; its high half is x-1 for x > 0, which is not rewritten).
; (`instcombine` twice: a constant on the left is first swapped to the
; right, then simplified, as for every commutative operation.)
; RUN: const-fold,instcombine,instcombine,cse,dce
; CHECK: func export @consts
; CHECK-NOT: umulhi
; CHECK: iconst.i64 -2
; CHECK-NEXT: ret
; CHECK: func export @zero_one
; CHECK-NOT: umulhi
; CHECK: func export @pow2
; CHECK-NOT: umulhi
; CHECK: iconst.i64 52
; CHECK-NEXT: ushr.i64 v0,
; CHECK: func export @pow2_left
; CHECK-NOT: umulhi
; CHECK: iconst.i64 1
; CHECK-NEXT: ushr.i64 v0,
; CHECK: func export @swapped
; CHECK: umulhi.i64 v0, v1
; CHECK-NOT: umulhi
; CHECK: ret
; CHECK: func export @kept
; CHECK: umulhi.i64 v0, v1
; CHECK: umulhi.i64 v0,
; CHECK: umulhi.i64 v0,
; CHECK: ret

func export @consts() -> i64 {
bb0:
  v0 = iconst.i64 -1
  v1 = umulhi.i64 v0, v0
  ret v1
}

func export @zero_one(i64, i64) -> i64 {
bb0(v0: i64, v1: i64):
  v2 = iconst.i64 0
  v3 = iconst.i64 1
  v4 = umulhi.i64 v0, v2
  v5 = umulhi.i64 v3, v1
  v6 = umulhi.i64 v2, v1
  v7 = umulhi.i64 v0, v3
  v8 = add.i64 v4, v5
  v9 = add.i64 v8, v6
  v10 = add.i64 v9, v7
  ret v10
}

func export @pow2(i64) -> i64 {
bb0(v0: i64):
  v1 = iconst.i64 4096
  v2 = umulhi.i64 v0, v1
  ret v2
}

func export @pow2_left(i64) -> i64 {
bb0(v0: i64):
  v1 = iconst.i64 -9223372036854775808
  v2 = umulhi.i64 v1, v0
  ret v2
}

func export @swapped(i64, i64) -> i64 {
bb0(v0: i64, v1: i64):
  v2 = umulhi.i64 v0, v1
  v3 = umulhi.i64 v1, v0
  v4 = xor.i64 v2, v3
  v5 = add.i64 v2, v3
  v6 = add.i64 v4, v5
  ret v6
}

func export @kept(i64, i64) -> i64 {
bb0(v0: i64, v1: i64):
  v2 = umulhi.i64 v0, v1
  v3 = iconst.i64 19
  v4 = umulhi.i64 v0, v3
  v5 = iconst.i64 -1
  v6 = umulhi.i64 v0, v5
  v7 = add.i64 v2, v4
  v8 = add.i64 v7, v6
  ret v8
}

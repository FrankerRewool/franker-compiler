; RUN: vectorize
; Integer reductions. @sum: an i32 sum becomes an i32x4 accumulator
; (identity splat), reduced by `reduce add` after the vector loop and
; added to the start value, which enters the scalar loop. @two: an i64
; subtraction (accumulates -x, combined by addition) and an xor whose
; accumulator is the second operand, in one loop with a store. @mask: `and`
; starts from all ones. Negative cases stay scalar: a float sum (would
; reassociate roundings), `x - s` (not a reduction of s), a product (no
; i32 vector multiplication in SSE2), and a sum also read in the loop.
; CHECK: func export @sum(
; CHECK: splat.i32x4 v{{N}}
; CHECK: add.i32x4 v{{N}}, v{{N}}
; CHECK: reduce.i32 add v{{N}}
; CHECK: add.i32 v2, v{{N}}
; CHECK: func export @two(
; CHECK: sub.i64x2
; CHECK: xor.i64x2
; CHECK: reduce.i64 add v{{N}}
; CHECK: reduce.i64 xor v{{N}}
; CHECK: func export @mask(
; CHECK: iconst.i32 -1
; CHECK: reduce.i32 and v{{N}}
; CHECK: func export @fsum(
; CHECK-NOT: x4
; CHECK: func export @rsub(
; CHECK-NOT: x4
; CHECK: func export @product(
; CHECK-NOT: x4
; CHECK: func export @reread(
; CHECK-NOT: x4
; CHECK: ret

module "t"

func export @sum(ptr, i32, i32) -> i32 {
bb0(v0: ptr, v1: i32, v2: i32):
  v3 = iconst.i32 0
  v4 = iconst.i64 2
  v5 = iconst.i32 1
  br bb1(v3, v2)
bb1(v6: i32, v7: i32):
  v8 = icmp.i1 slt v6, v1
  condbr v8, bb2, bb3
bb2:
  v9 = sext.i64 v6
  v10 = shl.i64 v9, v4
  v11 = ptr_add.ptr v0, v10
  v12 = load.i32 v11
  v13 = add.i32 v7, v12
  v14 = add.i32 v6, v5
  br bb1(v14, v13)
bb3:
  ret v7
}

func export @two(ptr, ptr, i64) -> i64 {
bb0(v0: ptr, v1: ptr, v2: i64):
  v3 = iconst.i64 0
  v4 = iconst.i64 3
  v5 = iconst.i64 1
  br bb1(v3, v3, v4)
bb1(v6: i64, v7: i64, v8: i64):
  v9 = icmp.i1 slt v8, v2
  condbr v9, bb2, bb3
bb2:
  v10 = shl.i64 v8, v4
  v11 = ptr_add.ptr v0, v10
  v12 = load.i64 v11
  v13 = sub.i64 v6, v12
  v14 = ptr_add.ptr v1, v10
  v15 = load.i64 v14
  v16 = xor.i64 v15, v7
  store v12, v14
  v17 = add.i64 v8, v5
  br bb1(v13, v16, v17)
bb3:
  v18 = xor.i64 v6, v7
  ret v18
}

func export @mask(ptr, i32) -> i32 {
bb0(v0: ptr, v1: i32):
  v2 = iconst.i32 0
  v3 = iconst.i32 -1
  v4 = iconst.i64 2
  v5 = iconst.i32 1
  br bb1(v2, v3)
bb1(v6: i32, v7: i32):
  v8 = icmp.i1 ult v6, v1
  condbr v8, bb2, bb3
bb2:
  v9 = zext.i64 v6
  v10 = shl.i64 v9, v4
  v11 = ptr_add.ptr v0, v10
  v12 = load.i32 v11
  v13 = and.i32 v7, v12
  v14 = add.i32 v6, v5
  br bb1(v14, v13)
bb3:
  ret v7
}

func export @fsum(ptr, i32) -> f64 {
bb0(v0: ptr, v1: i32):
  v2 = iconst.i32 0
  v3 = fconst.f64 0.0
  v4 = iconst.i64 3
  v5 = iconst.i32 1
  br bb1(v2, v3)
bb1(v6: i32, v7: f64):
  v8 = icmp.i1 slt v6, v1
  condbr v8, bb2, bb3
bb2:
  v9 = sext.i64 v6
  v10 = shl.i64 v9, v4
  v11 = ptr_add.ptr v0, v10
  v12 = load.f64 v11
  v13 = fadd.f64 v7, v12
  v14 = add.i32 v6, v5
  br bb1(v14, v13)
bb3:
  ret v7
}

func export @rsub(ptr, i32) -> i32 {
bb0(v0: ptr, v1: i32):
  v2 = iconst.i32 0
  v3 = iconst.i64 2
  v4 = iconst.i32 1
  br bb1(v2, v2)
bb1(v5: i32, v6: i32):
  v7 = icmp.i1 slt v5, v1
  condbr v7, bb2, bb3
bb2:
  v8 = sext.i64 v5
  v9 = shl.i64 v8, v3
  v10 = ptr_add.ptr v0, v9
  v11 = load.i32 v10
  v12 = sub.i32 v11, v6
  v13 = add.i32 v5, v4
  br bb1(v13, v12)
bb3:
  ret v6
}

func export @product(ptr, i32) -> i32 {
bb0(v0: ptr, v1: i32):
  v2 = iconst.i32 0
  v3 = iconst.i64 2
  v4 = iconst.i32 1
  br bb1(v2, v4)
bb1(v5: i32, v6: i32):
  v7 = icmp.i1 slt v5, v1
  condbr v7, bb2, bb3
bb2:
  v8 = sext.i64 v5
  v9 = shl.i64 v8, v3
  v10 = ptr_add.ptr v0, v9
  v11 = load.i32 v10
  v12 = mul.i32 v6, v11
  v13 = add.i32 v5, v4
  br bb1(v13, v12)
bb3:
  ret v6
}

func export @reread(ptr, ptr, i32) -> i32 {
bb0(v0: ptr, v1: ptr, v2: i32):
  v3 = iconst.i32 0
  v4 = iconst.i64 2
  v5 = iconst.i32 1
  br bb1(v3, v3)
bb1(v6: i32, v7: i32):
  v8 = icmp.i1 slt v6, v2
  condbr v8, bb2, bb3
bb2:
  v9 = sext.i64 v6
  v10 = shl.i64 v9, v4
  v11 = ptr_add.ptr v0, v10
  v12 = load.i32 v11
  v13 = add.i32 v7, v12
  v14 = ptr_add.ptr v1, v10
  store v7, v14
  v15 = add.i32 v6, v5
  br bb1(v15, v13)
bb3:
  ret v7
}

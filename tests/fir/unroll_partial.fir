; RUN: unroll-partial
; @sum: a float reduction (which the vectorizer does not take: it would
; reorder the roundings) over an array of unknown length is unrolled
; twice: `uend = 0 + ((n - 0) & -2)`, a loop of two copies of the body
; threading the sum through them, then the original loop for the last
; iteration. @vsum: an i32 sum is left to the vectorizer. @calls: a body
; with a call stays as it is.
; CHECK: func export @sum(
; CHECK: and.i32 v{{N}}, v{{N}}
; CHECK: icmp.i1 slt v{{N}}, v{{N}}
; CHECK: load.f64
; CHECK: fadd.f64
; CHECK: load.f64
; CHECK: fadd.f64
; CHECK: bb1(
; CHECK: func export @vsum(
; CHECK-NOT: and.i32
; CHECK: func export @calls(
; CHECK-NOT: and.i32
; CHECK: call @g()
module "t"

func import @g();

func export @sum(ptr, i32) -> f64 {
bb0(v0: ptr, v1: i32):
  v2 = iconst.i32 0
  v3 = iconst.i64 3
  v4 = iconst.i32 1
  v15 = fconst.f64 0.0
  br bb1(v2, v15)
bb1(v5: i32, v6: f64):
  v7 = icmp.i1 slt v5, v1
  condbr v7, bb2, bb3
bb2:
  v8 = sext.i64 v5
  v9 = shl.i64 v8, v3
  v10 = ptr_add.ptr v0, v9
  v11 = load.f64 v10
  v12 = fadd.f64 v6, v11
  v13 = add.i32 v5, v4
  br bb1(v13, v12)
bb3:
  ret v6
}

func export @vsum(ptr, i32) -> i32 {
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
  v12 = add.i32 v6, v11
  v13 = add.i32 v5, v4
  br bb1(v13, v12)
bb3:
  ret v6
}

func export @calls(i32) {
bb0(v1: i32):
  v2 = iconst.i32 0
  v4 = iconst.i32 1
  br bb1(v2)
bb1(v5: i32):
  v7 = icmp.i1 slt v5, v1
  condbr v7, bb2, bb3
bb2:
  call @g()
  v13 = add.i32 v5, v4
  br bb1(v13)
bb3:
  ret
}

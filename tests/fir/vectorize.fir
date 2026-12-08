; RUN: vectorize
; @axpy: y[i] += a * x[i] through two pointers that may overlap: a vector
; loop of f64x2 behind a run-time distance check (ptrtoint), the scalar
; loop kept for the remainder. @globals: two different globals need no
; check. @reduce stores its running sum in every iteration (a scan, not a
; reduction) and
; @shifted reads a[i+1] while writing a[i]: both stay scalar.
; CHECK: func export @axpy(
; CHECK: ptrtoint.i64
; CHECK: splat.f64x2 v1
; CHECK: load.f64x2
; CHECK: fmul.f64x2
; CHECK: store v{{N}}, v{{N}}
; CHECK: load.f64 v
; CHECK: func export @globals(
; CHECK-NOT: ptrtoint
; CHECK: load.i32x4
; CHECK: add.i32x4
; CHECK: func export @reduce(
; CHECK-NOT: x2
; CHECK: func export @shifted(
; CHECK-NOT: x2
; CHECK: ret
module "t"

global local @ga size 400 align 16 = zero
global local @gb size 400 align 16 = zero

func export @axpy(i32, f64, ptr, ptr) {
bb0(v0: i32, v1: f64, v2: ptr, v3: ptr):
  v4 = iconst.i32 0
  v5 = iconst.i64 3
  v6 = iconst.i32 1
  br bb1(v4)
bb1(v7: i32):
  v8 = icmp.i1 slt v7, v0
  condbr v8, bb2, bb3
bb2:
  v9 = sext.i64 v7
  v10 = shl.i64 v9, v5
  v11 = ptr_add.ptr v3, v10
  v12 = load.f64 v11 !tbaa
  v13 = ptr_add.ptr v2, v10
  v14 = load.f64 v13 !tbaa
  v15 = fmul.f64 v1, v14
  v16 = fadd.f64 v12, v15
  store v16, v11 !tbaa
  v17 = add.i32 v7, v6
  br bb1(v17)
bb3:
  ret
}

func export @globals(i32) {
bb0(v0: i32):
  v1 = iconst.i32 0
  v2 = iconst.i64 2
  v3 = iconst.i32 1
  v4 = global_addr.ptr @ga
  v5 = global_addr.ptr @gb
  br bb1(v1)
bb1(v6: i32):
  v7 = icmp.i1 slt v6, v0
  condbr v7, bb2, bb3
bb2:
  v8 = sext.i64 v6
  v9 = shl.i64 v8, v2
  v10 = ptr_add.ptr v4, v9
  v11 = load.i32 v10
  v12 = ptr_add.ptr v5, v9
  v13 = load.i32 v12
  v14 = add.i32 v11, v13
  store v14, v10
  v15 = add.i32 v6, v3
  br bb1(v15)
bb3:
  ret
}

func export @reduce(ptr, i32) -> i32 {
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
  store v12, v10
  v13 = add.i32 v5, v4
  br bb1(v13, v12)
bb3:
  ret v6
}

func export @shifted(ptr, i32) {
bb0(v0: ptr, v1: i32):
  v2 = iconst.i32 0
  v3 = iconst.i64 2
  v4 = iconst.i32 1
  br bb1(v2)
bb1(v5: i32):
  v6 = icmp.i1 slt v5, v1
  condbr v6, bb2, bb3
bb2:
  v7 = sext.i64 v5
  v8 = shl.i64 v7, v3
  v9 = ptr_add.ptr v0, v8
  v10 = load.i32 v9+4
  store v10, v9
  v11 = add.i32 v5, v4
  br bb1(v11)
bb3:
  ret
}

; RUN: vectorize
; What 128-bit (SSE2) vectors cannot do, and AVX2 can (vectorize_avx.fir):
; i32 multiplication (@smul, @imul) and ordered compares of i64 (@lgt)
; stay scalar; @daxpy is vectorized with f64x2.
; CHECK: func export @smul(
; CHECK-NOT: x4
; CHECK-NOT: x8
; CHECK: func export @imul(
; CHECK-NOT: x4
; CHECK: func export @lgt(
; CHECK-NOT: x2
; CHECK: func export @daxpy(
; CHECK: fmul.f64x2

module "avx.c"

func export @smul(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v41 = iconst.i64 1
  v31 = iconst.i32 3
  v33 = iconst.i32 1
  v43 = iconst.i64 0
  v44 = sext.i64 v2
  br bb1(v43)
bb1(v45: i64):
  v12 = icmp.i1 slt v45, v44
  condbr v12, bb2, bb4
bb2:
  v19 = shl.i64 v45, v41
  v20 = ptr_add.ptr v0, v19
  v28 = ptr_add.ptr v1, v19
  v29 = load.i16 v28 !tbaa
  v30 = sext.i32 v29
  v32 = mul.i32 v30, v31
  v34 = add.i32 v32, v33
  v35 = trunc.i16 v34
  store v35, v20 !tbaa
  v47 = add.i64 v45, v41
  br bb1(v47)
bb4:
  ret
}

func export @imul(ptr, ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: ptr, v3: i32):
  v47 = iconst.i64 2
  v50 = iconst.i64 0
  v51 = sext.i64 v3
  v53 = iconst.i64 1
  br bb1(v50)
bb1(v52: i64):
  v14 = icmp.i1 slt v52, v51
  condbr v14, bb2, bb4
bb2:
  v21 = shl.i64 v52, v47
  v22 = ptr_add.ptr v0, v21
  v30 = ptr_add.ptr v1, v21
  v31 = load.i32 v30 !tbaa
  v39 = ptr_add.ptr v2, v21
  v40 = load.i32 v39 !tbaa
  v41 = mul.i32 v31, v40
  store v41, v22 !tbaa
  v54 = add.i64 v52, v53
  br bb1(v54)
bb4:
  ret
}

func export @lgt(ptr, i64, i32) -> i32 {
bb0(v0: ptr, v1: i64, v2: i32):
  v7 = iconst.i32 0
  v39 = iconst.i64 3
  v40 = iconst.i64 0
  v41 = sext.i64 v2
  v43 = iconst.i64 1
  br bb1(v7, v40)
bb1(v37: i32, v42: i64):
  v14 = icmp.i1 slt v42, v41
  condbr v14, bb2, bb4
bb2:
  v23 = shl.i64 v42, v39
  v24 = ptr_add.ptr v0, v23
  v25 = load.i64 v24 !tbaa
  v28 = icmp.i1 sgt v25, v1
  v29 = zext.i32 v28
  v30 = add.i32 v37, v29
  v44 = add.i64 v42, v43
  br bb1(v30, v44)
bb4:
  ret v37
}

func export @daxpy(i32, f64, ptr, ptr) {
bb0(v0: i32, v1: f64, v2: ptr, v3: ptr):
  v42 = iconst.i64 3
  v44 = iconst.i64 0
  v45 = sext.i64 v0
  v47 = iconst.i64 1
  br bb1(v44)
bb1(v46: i64):
  v14 = icmp.i1 slt v46, v45
  condbr v14, bb2, bb4
bb2:
  v21 = shl.i64 v46, v42
  v22 = ptr_add.ptr v3, v21
  v23 = load.f64 v22 !tbaa
  v33 = ptr_add.ptr v2, v21
  v34 = load.f64 v33 !tbaa
  v35 = fmul.f64 v1, v34
  v36 = fadd.f64 v23, v35
  store v36, v22 !tbaa
  v48 = add.i64 v46, v47
  br bb1(v48)
bb4:
  ret
}

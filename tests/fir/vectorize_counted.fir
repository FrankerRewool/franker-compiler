; RUN: vectorize
; Bottom-tested counted loops (`do ... while (--n)`) are put in counted form
; (an i64 counter from 0 to the trip count zext(n - 1) + 1, the pointers
; recomputed from it) and vectorized. @slide16 walks down an array of i16
; and computes `m >= w ? m - w : 0`: one saturating subtraction per vector,
; at the lowest address of the 8 elements (offset -2 - 2 * 7 = -16), with w
; clamped to 65535 before the splat; the scalar loop is kept for the rest.
; @rev walks two i32 arrays down: a run-time distance check, then two
; interleaved copies at -16 and -32. @sum's running sum is used after the
; loop and @pre tests its counter before the update: both stay scalar.
; CHECK: func export @slide16(
; CHECK: zext.i64
; CHECK: iconst.i32 65535
; CHECK: icmp.i1 ugt v2, v{{N}}
; CHECK: splat.i16x8
; CHECK: load.i16x8 v{{N}}-16
; CHECK: usub_sat.i16x8 v{{N}}, v{{N}}
; CHECK: store v{{N}}, v{{N}}-16
; CHECK: load.i16 v{{N}}-2
; CHECK: func export @rev(
; CHECK: ptrtoint.i64
; CHECK: load.i32x4 v{{N}}-16
; CHECK: load.i32x4 v{{N}}-32
; CHECK: func export @sum(
; CHECK-NOT: x4
; CHECK: func export @pre(
; CHECK-NOT: x4
; CHECK: ret
module "t"

func export @slide16(ptr, i32, i32) {
bb0(v0: ptr, v1: i32, v2: i32):
  v46 = iconst.i32 0
  v11 = zext.i64 v1
  v47 = iconst.i64 1
  v13 = shl.i64 v11, v47
  v14 = ptr_add.ptr v0, v13
  v18 = iconst.i64 -2
  v48 = iconst.i32 -1
  br bb1(v1, v14)
bb1(v43: i32, v44: ptr):
  v19 = ptr_add.ptr v44, v18
  v20 = load.i16 v44-2 !tbaa
  v21 = zext.i32 v20
  v29 = icmp.i1 uge v21, v2
  condbr v29, bb4, bb6(v46)
bb4:
  v34 = sub.i32 v21, v2
  br bb6(v34)
bb6(v24: i32):
  v36 = trunc.i16 v24
  store v36, v44-2 !tbaa
  v40 = add.i32 v43, v48
  v42 = icmp.i1 ne v40, v46
  condbr v42, bb1(v40, v19), bb3
bb3:
  ret
}

func export @rev(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v10 = zext.i64 v2
  v42 = iconst.i64 2
  v12 = shl.i64 v10, v42
  v13 = ptr_add.ptr v0, v12
  v21 = ptr_add.ptr v1, v12
  v24 = iconst.i64 -4
  v31 = iconst.i32 3
  v44 = iconst.i32 -1
  v37 = iconst.i32 0
  br bb1(v13, v21, v2)
bb1(v39: ptr, v40: ptr, v41: i32):
  v25 = ptr_add.ptr v39, v24
  v29 = ptr_add.ptr v40, v24
  v30 = load.i32 v40-4 !tbaa
  v32 = add.i32 v30, v31
  store v32, v39-4 !tbaa
  v36 = add.i32 v41, v44
  v38 = icmp.i1 ne v36, v37
  condbr v38, bb1(v25, v29, v36), bb3
bb3:
  ret
}

func export @sum(ptr, i32) -> i32 {
bb0(v0: ptr, v1: i32):
  v5 = iconst.i32 0
  v10 = iconst.i64 4
  v25 = iconst.i32 -1
  br bb1(v0, v1, v5)
bb1(v22: ptr, v23: i32, v24: i32):
  v11 = ptr_add.ptr v22, v10
  v12 = load.i32 v22 !tbaa
  v13 = add.i32 v24, v12
  v17 = add.i32 v23, v25
  v19 = icmp.i1 ne v17, v5
  condbr v19, bb1(v11, v17, v13), bb3
bb3:
  ret v13
}

func export @pre(ptr, i32) {
bb0(v0: ptr, v1: i32):
  v12 = iconst.i32 5
  v14 = iconst.i32 1
  v18 = iconst.i64 4
  v28 = iconst.i32 -1
  br bb1(v1, v0)
bb1(v26: i32, v27: ptr):
  v11 = load.i32 v27 !tbaa
  v13 = add.i32 v11, v12
  v15 = add.i32 v13, v14
  store v15, v27 !tbaa
  v19 = ptr_add.ptr v27, v18
  v23 = add.i32 v26, v28
  v25 = icmp.i1 ne v26, v14
  condbr v25, bb1(v23, v19), bb3
bb3:
  ret
}

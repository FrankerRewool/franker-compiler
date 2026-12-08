; RUN: rotate,licm,promote
; Store promotion. @sum keeps *p (i64, typed) in a register across the
; loop over an i32 array: one load before, one store after. In @call a
; call in the loop may read *p: nothing is promoted. In @maybe the store
; is conditional (not in every iteration): not promoted. In @alias the
; loop also stores through q, which may be p: not promoted.
; CHECK: func export @sum(
; CHECK: load.i64 v1
; CHECK: bb2(
; CHECK-NOT: load.i64 v1
; CHECK-NOT: store v{{N}}, v1
; CHECK: condbr
; CHECK: store v{{N}}, v1
; CHECK: ret
; CHECK: func export @call(
; CHECK: bb2(
; CHECK: load.i64 v1
; CHECK: call @g()
; CHECK: store v{{N}}, v1
; CHECK: func export @maybe(
; CHECK: bb2(
; CHECK: load.i64 v1
; CHECK: func export @alias(
; CHECK: bb2(
; CHECK: load.i64 v1
; CHECK: store v{{N}}, v1
module "t"

func import @g();

func export @sum(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v3 = iconst.i32 0
  br bb1(v3)
bb1(v4: i32):
  v5 = icmp.i1 slt v4, v2
  condbr v5, bb2, bb3
bb2:
  v6 = sext.i64 v4
  v7 = iconst.i64 2
  v8 = shl.i64 v6, v7
  v9 = ptr_add.ptr v0, v8
  v10 = load.i32 v9 !tbaa
  v11 = sext.i64 v10
  v12 = load.i64 v1 !tbaa
  v13 = add.i64 v12, v11
  store v13, v1 !tbaa
  v14 = iconst.i32 1
  v15 = add.i32 v4, v14
  br bb1(v15)
bb3:
  ret
}

func export @call(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v3 = iconst.i32 0
  br bb1(v3)
bb1(v4: i32):
  v5 = icmp.i1 slt v4, v2
  condbr v5, bb2, bb3
bb2:
  v12 = load.i64 v1 !tbaa
  v13 = iconst.i64 1
  v16 = add.i64 v12, v13
  call @g()
  store v16, v1 !tbaa
  v14 = iconst.i32 1
  v15 = add.i32 v4, v14
  br bb1(v15)
bb3:
  ret
}

func export @maybe(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v3 = iconst.i32 0
  br bb1(v3)
bb1(v4: i32):
  v5 = icmp.i1 slt v4, v2
  condbr v5, bb2, bb3
bb2:
  v12 = load.i64 v1 !tbaa
  v17 = iconst.i32 3
  v18 = icmp.i1 eq v4, v17
  condbr v18, bb4, bb5
bb4:
  v13 = iconst.i64 1
  v16 = add.i64 v12, v13
  store v16, v1 !tbaa
  br bb5
bb5:
  v14 = iconst.i32 1
  v15 = add.i32 v4, v14
  br bb1(v15)
bb3:
  ret
}

func export @alias(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v3 = iconst.i32 0
  br bb1(v3)
bb1(v4: i32):
  v5 = icmp.i1 slt v4, v2
  condbr v5, bb2, bb3
bb2:
  v12 = load.i64 v1 !tbaa
  v13 = iconst.i64 1
  v16 = add.i64 v12, v13
  store v16, v1 !tbaa
  store v13, v0 !tbaa
  v14 = iconst.i32 1
  v15 = add.i32 v4, v14
  br bb1(v15)
bb3:
  ret
}

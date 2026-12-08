; RUN: rotate,licm,promote
; G5 (docs/COMPAT_AUDIT.md §24): store promotion around calls with an
; effect. In @with_const the loop calls a `const` function, which reads
; no memory: *p is kept in a register across the loop. In @with_pure the
; `pure` function may read *p: it must see every store, nothing is
; promoted.
; CHECK: func export @with_const(
; CHECK: load.i64 v1
; CHECK: bb2(
; CHECK-NOT: load.i64 v1
; CHECK-NOT: store v{{N}}, v1
; CHECK: condbr
; CHECK: store v{{N}}, v1
; CHECK: ret
; CHECK: func export @with_pure(
; CHECK: bb2(
; CHECK: load.i64 v1
; CHECK: store v{{N}}, v1
; CHECK: call.i64 @p(v1)
module "t"

func import const @c(i64) -> i64;
func import pure @p(ptr) -> i64;

func export @with_const(ptr, ptr, i32) -> i64 {
bb0(v0: ptr, v1: ptr, v2: i32):
  v3 = iconst.i32 0
  v20 = iconst.i64 0
  br bb1(v3, v20)
bb1(v4: i32, v21: i64):
  v5 = icmp.i1 slt v4, v2
  condbr v5, bb2, bb3
bb2:
  v6 = sext.i64 v4
  v12 = load.i64 v1 !tbaa
  v13 = add.i64 v12, v6
  store v13, v1 !tbaa
  v22 = call.i64 @c(v6)
  v23 = add.i64 v21, v22
  v14 = iconst.i32 1
  v15 = add.i32 v4, v14
  br bb1(v15, v23)
bb3:
  ret v21
}

func export @with_pure(ptr, ptr, i32) -> i64 {
bb0(v0: ptr, v1: ptr, v2: i32):
  v3 = iconst.i32 0
  v20 = iconst.i64 0
  br bb1(v3, v20)
bb1(v4: i32, v21: i64):
  v5 = icmp.i1 slt v4, v2
  condbr v5, bb2, bb3
bb2:
  v6 = sext.i64 v4
  v12 = load.i64 v1 !tbaa
  v13 = add.i64 v12, v6
  store v13, v1 !tbaa
  v22 = call.i64 @p(v1)
  v23 = add.i64 v21, v22
  v14 = iconst.i32 1
  v15 = add.i32 v4, v14
  br bb1(v15, v23)
bb3:
  ret v21
}

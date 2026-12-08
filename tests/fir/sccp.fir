; RUN: sccp,simplify-cfg,dead-params,dce
; The loop-carried value is provably constant only because the branch that
; would change it is never taken.
; CHECK: func export @f() -> i32 {
; CHECK-NOT: condbr
; CHECK-NOT: add.i32
; CHECK: ret
module "t"

func export @f() -> i32 {
bb0:
  v0 = iconst.i32 7
  v1 = iconst.i32 0
  br bb1(v0, v1)
bb1(v2: i32, v3: i32):
  v4 = iconst.i32 7
  v5 = icmp.i1 ne v2, v4
  condbr v5, bb2, bb3
bb2:
  v6 = iconst.i32 1
  v7 = add.i32 v2, v6
  br bb1(v7, v3)
bb3:
  ret v2
}

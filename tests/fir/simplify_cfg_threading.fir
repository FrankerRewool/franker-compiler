; RUN: simplify-cfg
; Empty forwarding blocks are skipped and straight-line chains merged.
; CHECK: condbr v0, bb3, bb4
; CHECK-NOT: bb1:
; CHECK-NOT: bb2:
module "t"

func export @f(i1) -> i32 {
bb0(v0: i1):
  condbr v0, bb1, bb2
bb1:
  br bb3
bb2:
  br bb4
bb3:
  v1 = iconst.i32 1
  ret v1
bb4:
  v2 = iconst.i32 2
  ret v2
}

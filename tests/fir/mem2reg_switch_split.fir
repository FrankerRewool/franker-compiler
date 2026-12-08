; RUN: mem2reg
; A switch edge into a block that needs a parameter is split.
; CHECK: switch v1, default bb{{N}} [1: bb{{N}}]
; CHECK-NOT: stack_slot
module "t"

func export @f(i32, i1) -> i32 {
  ss0 = stack_slot size 4 align 4
bb0(v0: i32, v5: i1):
  v1 = iconst.i32 1
  v2 = stack_addr.ptr ss0
  store v0, v2
  condbr v5, bb1, bb2
bb1:
  v3 = iconst.i32 5
  store v3, v2
  switch v1, default bb2 [1: bb2]
bb2:
  v4 = load.i32 v2
  ret v4
}

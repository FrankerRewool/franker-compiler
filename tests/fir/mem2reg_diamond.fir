; RUN: mem2reg
; A variable assigned on both arms of a diamond becomes a block parameter.
; CHECK: func export @f(i32) -> i32 {
; CHECK-NOT: stack_slot
; CHECK-NOT: load
; CHECK-NOT: store
; CHECK: condbr v3, bb1, bb2
; CHECK: br bb3(v4)
; CHECK: br bb3(v5)
; CHECK: bb3(v{{N}}: i32):
module "t"

func export @f(i32) -> i32 {
  ss0 = stack_slot size 4 align 4 name "x"
bb0(v0: i32):
  v1 = stack_addr.ptr ss0
  v2 = iconst.i32 0
  v3 = icmp.i1 sgt v0, v2
  condbr v3, bb1, bb2
bb1:
  v4 = iconst.i32 10
  store v4, v1
  br bb3
bb2:
  v5 = iconst.i32 20
  store v5, v1
  br bb3
bb3:
  v6 = load.i32 v1
  ret v6
}

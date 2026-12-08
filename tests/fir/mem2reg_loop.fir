; RUN: mem2reg,dead-params,dce
; Loop counter and accumulator become loop-header parameters.
; CHECK-NOT: stack_slot
; CHECK: br bb1(
; CHECK: bb1(v{{N}}: i32, v{{N}}: i32):
; CHECK: icmp.i1 slt
; CHECK: ret
module "t"

func export @sum(i32) -> i32 {
  ss0 = stack_slot size 4 align 4 name "i"
  ss1 = stack_slot size 4 align 4 name "s"
bb0(v0: i32):
  v1 = stack_addr.ptr ss0
  v2 = stack_addr.ptr ss1
  v3 = iconst.i32 0
  store v3, v1
  store v3, v2
  br bb1
bb1:
  v4 = load.i32 v1
  v5 = icmp.i1 slt v4, v0
  condbr v5, bb2, bb3
bb2:
  v6 = load.i32 v2
  v7 = load.i32 v1
  v8 = add.i32 v6, v7
  store v8, v2
  v9 = iconst.i32 1
  v10 = add.i32 v7, v9
  store v10, v1
  br bb1
bb3:
  v11 = load.i32 v2
  ret v11
}

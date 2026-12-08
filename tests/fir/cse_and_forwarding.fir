; RUN: cse,dce
; CHECK: v2 = add.i32 v0, v1
; CHECK-NOT: add.i32 v1, v0
; CHECK: store v2, v6
; CHECK-NOT: load.i32 v6
; CHECK: ret
module "t"

func export @f(i32, i32, ptr) -> i32 {
bb0(v0: i32, v1: i32, v6: ptr):
  v2 = add.i32 v0, v1
  v3 = add.i32 v1, v0
  store v2, v6
  v4 = load.i32 v6
  v5 = mul.i32 v3, v4
  ret v5
}

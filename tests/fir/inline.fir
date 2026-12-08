; RUN: inline,ipcp,globaldce,simplify-cfg,dce
; A small static callee is inlined, including one that returns two values
; (result2) and one taking an aggregate by value (the inlined code works
; on a copy); the static callees are then unused and removed. A recursive
; function is not inlined into itself.
; CHECK-NOT: func local @add1
; CHECK-NOT: func local @pair
; CHECK-NOT: func local @first
; CHECK: func local @fact(i32) -> i32 {
; CHECK: call.i32 @fact
; CHECK: func export @f(i32) -> i32 {
; CHECK-NOT: call
; CHECK: ret
; CHECK: func export @g(i64) -> i64 {
; CHECK-NOT: call
; CHECK: add.i64
; CHECK: func export @h(ptr) -> i64 {
; CHECK: memcpy
; CHECK-NOT: call
; CHECK: func export @k(i32) -> i32 {
module "t"

func local @add1(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 1
  v2 = add.i32 v0, v1
  ret v2
}

func local @pair(i64) -> i64, i64 {
bb0(v0: i64):
  v1 = iconst.i64 3
  v2 = mul.i64 v0, v1
  ret v0, v2
}

func local @first(ptr byval(16)) -> i64 {
bb0(v0: ptr):
  v1 = load.i64 v0
  v2 = iconst.i64 0
  store v2, v0
  ret v1
}

func local @fact(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 1
  v2 = icmp.i1 sle v0, v1
  condbr v2, bb1, bb2
bb1:
  ret v1
bb2:
  v3 = sub.i32 v0, v1
  v4 = call.i32 @fact(v3)
  v5 = mul.i32 v0, v4
  ret v5
}

func export @f(i32) -> i32 {
bb0(v0: i32):
  v1 = call.i32 @add1(v0)
  v2 = call.i32 @add1(v1)
  ret v2
}

func export @g(i64) -> i64 {
bb0(v0: i64):
  v1 = call.i64 @pair(v0)
  v2 = result2.i64 v1
  v3 = add.i64 v1, v2
  ret v3
}

func export @h(ptr) -> i64 {
bb0(v0: ptr):
  v1 = call.i64 @first(v0)
  v3 = load.i64 v0
  v4 = add.i64 v1, v3
  ret v4
}

func export @k(i32) -> i32 {
bb0(v0: i32):
  v1 = call.i32 @fact(v0)
  ret v1
}

; RUN: unroll,sccp,simplify-cfg,dce
; Counted loops become straight-line code: a two-block loop, a one-block
; loop (header = latch; it used to be unrolled into a loop that never
; ended), and an i8 counter that wraps (125, 126, 127, then -128 ends it:
; three iterations). A loop with a variable bound stays a loop.
; CHECK: func export @four() -> i32 {
; CHECK-NOT: condbr
; CHECK: ret
; CHECK: func export @self_loop(i32) -> i32 {
; CHECK-NOT: condbr
; CHECK-NOT: br bb{{N}}(
; CHECK: ret
; CHECK: func export @wraps() -> i32 {
; CHECK-NOT: condbr
; CHECK: iconst.i32 3
; CHECK: func export @unknown(i32) -> i32 {
; CHECK: condbr
module "t"

func export @four() -> i32 {
bb0:
  v0 = iconst.i32 0
  br bb1(v0, v0)
bb1(v1: i32, v2: i32):
  v3 = iconst.i32 4
  v4 = icmp.i1 slt v1, v3
  condbr v4, bb2, bb3
bb2:
  v5 = add.i32 v2, v1
  v6 = iconst.i32 1
  v7 = add.i32 v1, v6
  br bb1(v7, v5)
bb3:
  ret v2
}

func export @self_loop(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 5
  v2 = iconst.i32 -1
  v3 = iconst.i32 0
  br bb1(v1, v0)
bb1(v4: i32, v5: i32):
  v6 = add.i32 v4, v2
  v7 = mul.i32 v5, v5
  v8 = icmp.i1 sgt v4, v3
  condbr v8, bb1(v6, v7), bb2
bb2:
  ret v5
}

func export @wraps() -> i32 {
bb0:
  v0 = iconst.i8 125
  v1 = iconst.i32 0
  br bb1(v0, v1)
bb1(v2: i8, v3: i32):
  v4 = iconst.i8 -128
  v5 = icmp.i1 ne v2, v4
  condbr v5, bb2, bb3
bb2:
  v6 = iconst.i32 1
  v7 = add.i32 v3, v6
  v8 = iconst.i8 1
  v9 = add.i8 v2, v8
  br bb1(v9, v7)
bb3:
  ret v3
}

func export @unknown(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 0
  br bb1(v1)
bb1(v2: i32):
  v3 = icmp.i1 slt v2, v0
  condbr v3, bb2, bb3
bb2:
  v4 = iconst.i32 1
  v5 = add.i32 v2, v4
  br bb1(v5)
bb3:
  ret v2
}

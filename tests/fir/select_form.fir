; RUN: select-form
; Small diamonds and triangles become selects: @diamond (two arms of one
; instruction each), @triangle (one arm, the other edge straight to the
; join), @direct (both edges to the join). The compare that decided the
; branch moves right before its select. Left alone: an arm that loads
; (@load: might fault), divides (@div: might trap), has three
; instructions (@big), a float join (@float), an arm block with another
; predecessor (@shared).
; CHECK: func export @diamond(
; CHECK: add.i32 v1
; CHECK: shl.i32 v1
; CHECK-NEXT: icmp.i1 sgt v0, v1
; CHECK-NEXT: select.i32
; CHECK-NEXT: br bb3(
; CHECK: func export @triangle(
; CHECK: ineg.i32 v0
; CHECK-NEXT: icmp.i1 slt v0,
; CHECK-NEXT: select.i32
; CHECK: func export @direct(
; CHECK: select.i64
; CHECK: func export @load(
; CHECK-NOT: select
; CHECK: func export @div(
; CHECK-NOT: select
; CHECK: func export @big(
; CHECK-NOT: select
; CHECK: func export @float(
; CHECK-NOT: select
; CHECK: func export @shared(
; CHECK-NOT: select
; CHECK: ret
module "t"

func export @diamond(i32, i32) -> i32 {
bb0(v0: i32, v1: i32):
  v2 = icmp.i1 sgt v0, v1
  condbr v2, bb1, bb2
bb1:
  v3 = iconst.i32 1
  v4 = add.i32 v1, v3
  br bb3(v4)
bb2:
  v5 = iconst.i32 1
  v6 = shl.i32 v1, v5
  br bb3(v6)
bb3(v7: i32):
  ret v7
}

func export @triangle(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 0
  v2 = icmp.i1 slt v0, v1
  condbr v2, bb1, bb2(v0)
bb1:
  v3 = ineg.i32 v0
  br bb2(v3)
bb2(v4: i32):
  ret v4
}

func export @direct(i1, i64, i64) -> i64 {
bb0(v0: i1, v1: i64, v2: i64):
  condbr v0, bb1(v1), bb1(v2)
bb1(v3: i64):
  ret v3
}

func export @load(ptr, i32) -> i32 {
bb0(v0: ptr, v1: i32):
  v2 = iconst.i32 0
  v3 = icmp.i1 ne v1, v2
  condbr v3, bb1, bb2(v2)
bb1:
  v4 = load.i32 v0
  br bb2(v4)
bb2(v5: i32):
  ret v5
}

func export @div(i32, i32) -> i32 {
bb0(v0: i32, v1: i32):
  v2 = iconst.i32 0
  v3 = icmp.i1 ne v1, v2
  condbr v3, bb1, bb2(v2)
bb1:
  v4 = sdiv.i32 v0, v1
  br bb2(v4)
bb2(v5: i32):
  ret v5
}

func export @big(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 0
  v2 = icmp.i1 slt v0, v1
  condbr v2, bb1, bb2(v0)
bb1:
  v3 = ineg.i32 v0
  v4 = add.i32 v3, v0
  v5 = mul.i32 v4, v3
  br bb2(v5)
bb2(v6: i32):
  ret v6
}

func export @float(f64, f64) -> f64 {
bb0(v0: f64, v1: f64):
  v2 = fcmp.i1 lt v0, v1
  condbr v2, bb1, bb2(v0)
bb1:
  br bb2(v1)
bb2(v3: f64):
  ret v3
}

func export @shared(i32, i32) -> i32 {
bb0(v0: i32, v1: i32):
  v2 = iconst.i32 0
  v3 = icmp.i1 slt v0, v2
  condbr v3, bb1, bb2
bb2:
  v4 = icmp.i1 slt v1, v2
  condbr v4, bb1, bb3(v1)
bb1:
  v5 = ineg.i32 v0
  br bb3(v5)
bb3(v6: i32):
  ret v6
}

; RUN: rotate
; Loop rotation: the test moves to a guard in the preheader and to the
; bottom of the loop; the counter becomes a parameter of the body, and the
; value the loop leaves with a parameter of the new exit block. (@f's body
; stores to a loop-invariant address: rotation lets `promote` keep it in a
; register.) @two_exits leaves from the body too (`break`) and @plain has
; no access to an invariant address (nothing to gain): both stay.
; CHECK: func export @f(
; CHECK: bb0(v0: i32, v10: ptr):
; CHECK: icmp.i1 slt v1, v0
; CHECK: condbr v{{N}}, bb2(v1), bb{{N}}(v1)
; CHECK: bb2(v{{N}}: i32):
; CHECK: icmp.i1 slt
; CHECK: condbr v{{N}}, bb2(v{{N}}), bb{{N}}(v{{N}})
; CHECK: ret
; CHECK: func export @plain(
; CHECK: bb1(v{{N}}: i32):
; CHECK: condbr v{{N}}, bb2, bb3
; CHECK: func export @two_exits(
; CHECK: bb1(v{{N}}: i32):
; CHECK: condbr v{{N}}, bb2, bb4
module "t"

func export @f(i32, ptr) -> i32 {
bb0(v0: i32, v10: ptr):
  v1 = iconst.i32 0
  br bb1(v1)
bb1(v2: i32):
  v3 = icmp.i1 slt v2, v0
  condbr v3, bb2, bb3
bb2:
  v4 = iconst.i32 1
  v5 = add.i32 v2, v4
  store v5, v10
  br bb1(v5)
bb3:
  ret v2
}

func export @plain(i32) -> i32 {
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

func export @two_exits(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 0
  br bb1(v1)
bb1(v2: i32):
  v3 = icmp.i1 slt v2, v0
  condbr v3, bb2, bb4
bb2:
  v6 = iconst.i32 7
  v7 = icmp.i1 eq v2, v6
  condbr v7, bb4, bb3
bb3:
  v4 = iconst.i32 1
  v5 = add.i32 v2, v4
  br bb1(v5)
bb4:
  ret v0
}

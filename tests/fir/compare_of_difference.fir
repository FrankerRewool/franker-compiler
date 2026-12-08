; R8 of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: `(a - b) == 0` and
; `(a - b) != 0` compare `a` with `b` when nothing else uses the difference
; (the backends then emit `cmp a, b` instead of a copy and a `sub`). A
; difference that is used again stays and is compared (its flags serve
; the branch), and so does an ordered compare: `a - b < 0` is not
; `a < b` (the subtraction may overflow).
; RUN: instcombine,dce
; CHECK: func export @eq_zero
; CHECK-NOT: sub
; CHECK: icmp.i1 eq v0, v1
; CHECK: func export @ne_zero
; CHECK-NOT: sub
; CHECK: icmp.i1 ne v0, v1
; CHECK: func export @difference_used_again
; CHECK: sub.i64 v0, v1
; CHECK: icmp.i1 eq v2,
; CHECK: func export @less_than_zero
; CHECK: sub.i32 v0, v1
; CHECK: icmp.i1 slt v2,
module "t"

func export @eq_zero(i64, i64) -> i32 {
bb0(v0: i64, v1: i64):
  v2 = sub.i64 v0, v1
  v3 = iconst.i64 0
  v4 = icmp.i1 eq v2, v3
  v5 = zext.i32 v4
  ret v5
}

func export @ne_zero(i32, i32) -> i32 {
bb0(v0: i32, v1: i32):
  v2 = sub.i32 v0, v1
  v3 = iconst.i32 0
  v4 = icmp.i1 ne v2, v3
  condbr v4, bb1, bb2
bb1:
  v5 = iconst.i32 7
  ret v5
bb2:
  v6 = iconst.i32 9
  ret v6
}

func export @difference_used_again(i64, i64) -> i64 {
bb0(v0: i64, v1: i64):
  v2 = sub.i64 v0, v1
  v3 = iconst.i64 0
  v4 = icmp.i1 eq v2, v3
  v5 = zext.i64 v4
  v6 = add.i64 v2, v5
  ret v6
}

func export @less_than_zero(i32, i32) -> i32 {
bb0(v0: i32, v1: i32):
  v2 = sub.i32 v0, v1
  v3 = iconst.i32 0
  v4 = icmp.i1 slt v2, v3
  v5 = zext.i32 v4
  ret v5
}

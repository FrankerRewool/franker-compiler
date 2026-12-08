; RUN: sccp,simplify-cfg,dead-params,dce
; SCCP folds f80 values through block parameters and decides a branch on
; an f80 comparison that f64 would decide the other way: 1 + 2^-64 rounds
; to 1 (a tie, to even) but 1 + 3·2^-64 does not, so the loop runs once.
; CHECK: func export @f() -> f80 {
; CHECK-NOT: condbr
; CHECK-NOT: fadd
; CHECK: fconst.f80 x87:3fff:8000000000000002
; CHECK: ret
module "t"

func export @f() -> f80 {
bb0:
  v0 = fconst.f80 x87:3fff:8000000000000000
  v1 = fconst.f80 x87:3fbf:8000000000000000
  v2 = fadd.f80 v0, v1
  v3 = fcmp.i1 eq v2, v0
  condbr v3, bb1, bb2
bb1:
  v4 = fconst.f80 x87:3fc0:c000000000000000
  v5 = fadd.f80 v0, v4
  br bb3(v5)
bb2:
  br bb3(v0)
bb3(v6: f80):
  ret v6
}

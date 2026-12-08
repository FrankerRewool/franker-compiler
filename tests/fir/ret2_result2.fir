; RUN: simplify-cfg,mem2reg,instcombine,const-fold,sccp,dead-params,cse,dse,dce
; Two-value returns and result2 survive the optimizer: a block parameter
; that only feeds the second return value is live, result2 stays tied to
; its call, and an unused result2 is removed.
; CHECK: func export @pick(i64, i64, i64) -> i64, i64 {
; CHECK: bb3(v5: i64):
; CHECK: ret v0, v5
; CHECK: func export @second(f64, i64) -> i64 {
; CHECK: v2 = call.f64 @mk(v0, v1)
; CHECK: v3 = result2.i64 v2
; CHECK-NOT: result2
; CHECK: ret v3
module "t"

func import @mk(f64, i64) -> f64, i64;

func export @pick(i64, i64, i64) -> i64, i64 {
bb0(v0: i64, v1: i64, v2: i64):
  v3 = iconst.i64 0
  v4 = icmp.i1 ne v2, v3
  condbr v4, bb1, bb2
bb1:
  br bb3(v1)
bb2:
  br bb3(v2)
bb3(v5: i64):
  ret v0, v5
}

func export @second(f64, i64) -> i64 {
bb0(v0: f64, v1: i64):
  v2 = call.f64 @mk(v0, v1)
  v3 = result2.i64 v2
  v4 = result2.i64 v2
  ret v3
}

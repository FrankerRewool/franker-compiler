; RUN: sccp,simplify-cfg,dce
; int->f32 folds round once (2^60 + 2^36 + 1 -> 2^60 + 2^37, not 2^60).
; CHECK: fconst.f32 1.1529216420458004e18
module "t"

func export @f() -> f32 {
bb0:
  v0 = iconst.i64 1152921573326323713
  v1 = sitofp.f32 v0
  ret v1
}

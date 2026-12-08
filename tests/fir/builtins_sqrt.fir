; RUN: builtins
; A call of the library's sqrt becomes fsqrt with a slow path that calls
; sqrt only for a NaN result (errno for negative operands); the rest of the
; block reads the join's parameter. sqrtf likewise. A module's own `sqrt`
; (defined here: @mysqrt is not one, and a defined @sqrt would not be) and
; a call with another prototype are left alone. Running the pass again
; changes nothing (the slow path's call is recognized).
; CHECK: func export @f(
; CHECK: fsqrt.f64 v0
; CHECK: fcmp.i1 ne
; CHECK: condbr
; CHECK: fadd.f64
; CHECK: call.f64 @sqrt(v0)
; CHECK: func export @g(
; CHECK: fsqrt.f32 v0
; CHECK: call.f32 @sqrtf(v0)
; CHECK: func export @h(
; CHECK-NOT: fsqrt
; CHECK: call.f64 @mysqrt(v0)
; CHECK: ret
module "t"

func import @sqrt(f64) -> f64;
func import @sqrtf(f32) -> f32;

func export @mysqrt(f64) -> f64 {
bb0(v0: f64):
  ret v0
}

func export @f(f64) -> f64 {
bb0(v0: f64):
  v1 = call.f64 @sqrt(v0)
  v2 = fadd.f64 v1, v0
  ret v2
}

func export @g(f32) -> f32 {
bb0(v0: f32):
  v1 = call.f32 @sqrtf(v0)
  ret v1
}

func export @h(f64) -> f64 {
bb0(v0: f64):
  v1 = call.f64 @mysqrt(v0)
  ret v1
}

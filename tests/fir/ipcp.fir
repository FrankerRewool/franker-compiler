; RUN: ipcp
; Every call of the static @scale passes 3 as the second argument: the
; parameter becomes the constant. The first argument differs between the
; calls and stays. @seven always returns 7: the call stays (it could have
; side effects) but its result is the constant. An exported function is
; not changed (other modules may call it with anything).
; CHECK: func local @scale(i32, i32) -> i32 {
; CHECK: iconst.i32 3
; CHECK: mul.i32 v0, v{{N}}
; CHECK: func export @open(i32) -> i32 {
; CHECK: mul.i32 v0, v0
; CHECK: func export @a(i32) -> i32 {
; CHECK: call.i32 @seven()
; CHECK: v{{N}} = iconst.i32 7
; CHECK: add.i32 v2, v{{N}}
module "t"

func local @scale(i32, i32) -> i32 {
bb0(v0: i32, v1: i32):
  v2 = mul.i32 v0, v1
  ret v2
}

func local @seven() -> i32 {
bb0:
  v0 = iconst.i32 7
  ret v0
}

func export @open(i32) -> i32 {
bb0(v0: i32):
  v1 = mul.i32 v0, v0
  ret v1
}

func export @a(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 3
  v2 = call.i32 @scale(v0, v1)
  v3 = call.i32 @seven()
  v4 = add.i32 v2, v3
  ret v4
}

func export @b(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 3
  v2 = iconst.i32 5
  v3 = call.i32 @scale(v2, v1)
  v4 = call.i32 @open(v1)
  v5 = add.i32 v3, v4
  ret v5
}

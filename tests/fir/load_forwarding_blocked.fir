; RUN: cse
; A call between the store and the load may write the memory: no forwarding.
; CHECK: store v1, v0
; CHECK: call @clobber(
; CHECK: v3 = load.i32 v0
module "t"

func export @f(ptr, i32) -> i32 {
bb0(v0: ptr, v1: i32):
  store v1, v0
  call @clobber(v0)
  v3 = load.i32 v0
  ret v3
}

func import @clobber(ptr);

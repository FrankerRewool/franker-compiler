; RUN: dce,cse,dse
; Volatile accesses are never removed or merged.
; CHECK: v1 = load.i32 volatile v0
; CHECK: v2 = load.i32 volatile v0
; CHECK: store volatile v3, v0
; CHECK: store volatile v3, v0
module "t"

func export @f(ptr) {
bb0(v0: ptr):
  v1 = load.i32 volatile v0
  v2 = load.i32 volatile v0
  v3 = iconst.i32 1
  store volatile v3, v0
  store volatile v3, v0
  ret
}

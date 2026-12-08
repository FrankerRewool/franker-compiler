; RUN: cse,licm,dce
; G9: an atomic operation orders every other memory access: a load after an
; atomic read-modify-write is not merged with the load before it (another
; thread may have written in between, published by the atomic), and an
; atomic load in a spin loop stays in the loop.
; CHECK: func export @f(ptr, ptr) -> i32 {
; CHECK: load.i32 v0
; CHECK: atomic_rmw.i32 add seq_cst v1, v{{N}}
; CHECK: load.i32 v0
; CHECK: func export @across(ptr, ptr) -> i32 {
; CHECK: load.i32 v0
; CHECK: atomic_rmw.i32 add seq_cst
; CHECK: bb1:
; CHECK-NEXT: load.i32 v0
; CHECK: func export @spin(ptr) {
; CHECK: bb1:
; CHECK-NEXT: atomic_load.i32 acquire v0
module "t"

func export @f(ptr, ptr) -> i32 {
bb0(v0: ptr, v1: ptr):
  v2 = load.i32 v0
  v3 = atomic_rmw.i32 add seq_cst v1, v2
  v4 = load.i32 v0
  v5 = add.i32 v2, v4
  v6 = add.i32 v5, v3
  ret v6
}

; The same across blocks (CSE's dataflow over the CFG).
func export @across(ptr, ptr) -> i32 {
bb0(v0: ptr, v1: ptr):
  v2 = load.i32 v0
  v3 = atomic_rmw.i32 add seq_cst v1, v2
  br bb1
bb1:
  v4 = load.i32 v0
  v5 = add.i32 v2, v4
  v6 = add.i32 v5, v3
  ret v6
}

func export @spin(ptr) {
bb0(v0: ptr):
  br bb1
bb1:
  v1 = atomic_load.i32 acquire v0
  v2 = iconst.i32 0
  v3 = icmp.i1 eq v1, v2
  condbr v3, bb1, bb2
bb2:
  ret
}
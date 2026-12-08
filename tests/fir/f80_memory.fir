; RUN: mem2reg,cse,dce
; An f80 local promotes to a register value (an uninitialized read is the
; f80 zero, not an f64 one); store-to-load forwarding needs the same type:
; the f80 store is forwarded to the f80 load, not to the i64 load of its
; low half.
; CHECK: func export @f(f80, ptr) -> f80 {
; CHECK: fconst.f80 x87:0000:0000000000000000
; CHECK: store v0, v1
; CHECK: load.i64 v1
; CHECK-NOT: load.f80
; CHECK: ret
module "t"

func export @f(f80, ptr) -> f80 {
  ss0 = stack_slot size 16 align 16
bb0(v0: f80, v1: ptr):
  v2 = stack_addr.ptr ss0
  v3 = load.f80 v2
  v4 = fadd.f80 v3, v0
  store v4, v1+16
  store v0, v1
  v5 = load.i64 v1
  store v5, v1+32
  v6 = load.f80 v1
  ret v6
}

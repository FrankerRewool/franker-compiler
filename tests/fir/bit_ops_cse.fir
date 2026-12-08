; RUN: cse,dce
; G7: two identical bit operations of one value are one (they are pure); the
; frame and the return address of a function are computed once; two
; `alloca`s are two (a call-like effect: the stack grows twice).
; CHECK: func export @f(i32) -> i32 {
; CHECK: clz.i32 v0
; CHECK-NOT: clz.i32
; CHECK: ctz.i32 v0
; CHECK: func export @g() -> ptr {
; CHECK: frame_addr.ptr
; CHECK-NOT: frame_addr.ptr
; CHECK: func export @h(i64) -> ptr {
; CHECK: alloca.ptr v0, 16
; CHECK: alloca.ptr v0, 16
module "t"

func export @f(i32) -> i32 {
bb0(v0: i32):
  v1 = clz.i32 v0
  v2 = clz.i32 v0
  v3 = ctz.i32 v0
  v4 = add.i32 v1, v2
  v5 = add.i32 v4, v3
  ret v5
}

func export @g() -> ptr {
bb0:
  v0 = frame_addr.ptr
  v1 = frame_addr.ptr
  v2 = ptrtoint.i64 v0
  v3 = ptrtoint.i64 v1
  v4 = add.i64 v2, v3
  v5 = inttoptr.ptr v4
  ret v5
}

func export @h(i64) -> ptr {
bb0(v0: i64):
  v1 = alloca.ptr v0, 16
  v2 = alloca.ptr v0, 16
  v3 = ptrtoint.i64 v1
  v4 = ptrtoint.i64 v2
  v5 = add.i64 v3, v4
  v6 = inttoptr.ptr v5
  ret v6
}
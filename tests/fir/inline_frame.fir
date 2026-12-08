; RUN: inline,globaldce,dce
; G7: a function that observes or grows its own frame (frame address, return
; address, alloca) is never inlined: its frame would be its caller's. A
; function without them is inlined as usual.
; CHECK: func local @frame(i64) -> ptr {
; CHECK: func local @retaddr() -> ptr {
; CHECK: func local @grow(i64) -> ptr {
; CHECK: func export @f(i64) -> i64 {
; CHECK: call.ptr @frame(
; CHECK: call.ptr @retaddr(
; CHECK: call.ptr @grow(
; CHECK-NOT: call.i64 @plain
; CHECK: ret
module "t"

func local @plain(i64) -> i64 {
bb0(v0: i64):
  v1 = iconst.i64 1
  v2 = add.i64 v0, v1
  ret v2
}

func local @frame(i64) -> ptr {
bb0(v0: i64):
  v1 = frame_addr.ptr
  v2 = ptr_add.ptr v1, v0
  ret v2
}

func local @retaddr() -> ptr {
bb0:
  v0 = return_addr.ptr
  ret v0
}

func local @grow(i64) -> ptr {
bb0(v0: i64):
  v1 = alloca.ptr v0, 16
  ret v1
}

func export @f(i64) -> i64 {
bb0(v0: i64):
  v1 = call.ptr @frame(v0)
  v2 = call.ptr @retaddr()
  v3 = call.ptr @grow(v0)
  v4 = call.i64 @plain(v0)
  v5 = ptrtoint.i64 v1
  v6 = ptrtoint.i64 v2
  v7 = ptrtoint.i64 v3
  v8 = add.i64 v5, v6
  v9 = add.i64 v8, v7
  v10 = add.i64 v9, v4
  ret v10
}
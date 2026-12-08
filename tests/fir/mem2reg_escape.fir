; RUN: mem2reg
; Slots whose address escapes (passed to a call), accessed with a different
; type, at a non-zero offset, or volatile are not promoted.
; CHECK: ss0 = stack_slot size 4 align 4
; CHECK: ss1 = stack_slot size 8 align 8
; CHECK: ss2 = stack_slot size 4 align 4
; CHECK: call.i32 @use(v1)
; CHECK: load.i32 volatile
module "t"

func export @f() -> i32 {
  ss0 = stack_slot size 4 align 4
  ss1 = stack_slot size 8 align 8
  ss2 = stack_slot size 4 align 4
  ss3 = stack_slot size 4 align 4
bb0:
  v1 = stack_addr.ptr ss0
  v2 = call.i32 @use(v1)
  v3 = stack_addr.ptr ss1
  v4 = iconst.i32 1
  store v4, v3+4
  v5 = stack_addr.ptr ss2
  store volatile v4, v5
  v6 = load.i32 volatile v5
  v7 = stack_addr.ptr ss3
  store v4, v7
  v8 = load.i32 v7
  v9 = add.i32 v6, v8
  ret v9
}

func import @use(ptr) -> i32;

; RUN: cse
; Store-to-load forwarding with alias analysis: a store to another stack
; slot and a call do not clobber a slot that does not escape, so the
; load of ss0 becomes the stored value; a call may write a global, so the
; second load of @g stays.
; CHECK: call @ext(v3)
; CHECK-NOT: load.i32 v1
; CHECK: load.i32 v4
; CHECK: add.i32 v0, v{{N}}
module "t"

global local @g size 4 align 4 = zero

func import @ext(ptr);

func export @f(i32) -> i32 {
  ss0 = stack_slot size 4 align 4
  ss1 = stack_slot size 4 align 4
  ss2 = stack_slot size 4 align 4
bb0(v0: i32):
  v1 = stack_addr.ptr ss0
  v2 = stack_addr.ptr ss1
  v3 = stack_addr.ptr ss2
  store v0, v1
  store v0, v2
  v4 = global_addr.ptr @g
  v5 = load.i32 v4
  call @ext(v3)
  v6 = load.i32 v1
  v7 = load.i32 v4
  v8 = add.i32 v6, v7
  v9 = add.i32 v8, v5
  ret v9
}

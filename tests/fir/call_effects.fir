; RUN: cse,dce
; G5 (docs/COMPAT_AUDIT.md §24): a `const` call neither reads nor writes
; memory and a `pure` call only reads it, so neither clobbers a global
; stored before it: the loads after them become the stored value. This
; holds for a defined function too (function passes see the attributes of
; the function being optimized elsewhere). A plain call may write the
; global: the load after it stays. An unused result of a `const` or
; `pure` call lets the call go; a plain call stays, and so does a call to
; a `const` function that does not return.
; CHECK: func export @f(i32) -> i32 {
; CHECK: call.i32 @c(v0)
; CHECK: call.i32 @p(v{{N}})
; CHECK: call.i32 @dc(v0)
; CHECK-NOT: load.i32
; CHECK: ret
; CHECK: func export @h(i32) -> i32 {
; CHECK: call.i32 @any(v0)
; CHECK: load.i32
; CHECK: func export @k(i32) {
; CHECK-NOT: call.i32 @c(
; CHECK-NOT: call.i32 @p(
; CHECK-NOT: call.i32 @dc(
; CHECK: call.i32 @any(v0)
; CHECK: call.i32 @stop(v0)
; CHECK: ret
module "t"

global export @g size 4 align 4 = zero

func import const @c(i32) -> i32;
func import pure @p(ptr) -> i32;
func import @any(i32) -> i32;
func import noreturn const @stop(i32) -> i32;

func local const @dc(i32) -> i32 {
bb0(v0: i32):
  v1 = add.i32 v0, v0
  ret v1
}

func export @f(i32) -> i32 {
bb0(v0: i32):
  v1 = global_addr.ptr @g
  store v0, v1
  v2 = call.i32 @c(v0)
  v3 = load.i32 v1
  v4 = call.i32 @p(v1)
  v5 = load.i32 v1
  v6 = call.i32 @dc(v0)
  v7 = load.i32 v1
  v8 = add.i32 v2, v3
  v9 = add.i32 v8, v4
  v10 = add.i32 v9, v5
  v11 = add.i32 v10, v6
  v12 = add.i32 v11, v7
  ret v12
}

func export @h(i32) -> i32 {
bb0(v0: i32):
  v1 = global_addr.ptr @g
  store v0, v1
  v2 = call.i32 @any(v0)
  v3 = load.i32 v1
  v4 = add.i32 v2, v3
  ret v4
}

func export @k(i32) {
bb0(v0: i32):
  v1 = global_addr.ptr @g
  v2 = call.i32 @c(v0)
  v3 = call.i32 @p(v1)
  v4 = call.i32 @dc(v0)
  v5 = call.i32 @any(v0)
  v6 = call.i32 @stop(v0)
  ret
}

; RUN: dse
; The first store is overwritten before any read; the write-only slot's
; stores disappear; the store before the load stays.
; CHECK: store v2, v0
; CHECK-NOT: store v1, v0
; CHECK-NOT: store v1, v4
; CHECK: v3 = load.i32 v0
module "t"

func export @f(ptr) -> i32 {
  ss0 = stack_slot size 8 align 4
bb0(v0: ptr):
  v1 = iconst.i32 1
  v2 = iconst.i32 2
  store v1, v0
  store v2, v0
  v3 = load.i32 v0
  v4 = stack_addr.ptr ss0
  store v1, v4
  v5 = iconst.i64 4
  v6 = ptr_add.ptr v4, v5
  store v2, v6
  ret v3
}

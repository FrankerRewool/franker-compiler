; RUN: licm,cse
; Type-based alias analysis. In @f the f64 store through one unknown
; pointer cannot write the i32 that a typed load reads through another, so
; the load leaves the loop (licm) — but the same load without `!tbaa` (in
; @g) stays: an untyped access may alias anything. In @h, a typed i32 load
; after a typed f64 store through another pointer is forwarded from the
; earlier load (cse); after an i32 store it is not.
; CHECK: func export @f(
; CHECK: v2 = load.i32 v1 !tbaa
; CHECK: bb1(
; CHECK-NOT: load.i32
; CHECK: ret
; CHECK: func export @g(
; CHECK: bb1(
; CHECK: load.i32 v1
; CHECK: func export @h(
; CHECK: v3 = load.i32 v1 !tbaa
; CHECK: store v2, v0 !tbaa
; CHECK-NOT: load.i32 v1 !tbaa
; CHECK: store v6, v4 !tbaa
; CHECK: v8 = load.i32 v1 !tbaa
module "t"

func export @f(ptr, ptr, f64) {
bb0(v0: ptr, v1: ptr, v3: f64):
  v4 = iconst.i32 0
  br bb1(v4)
bb1(v5: i32):
  v2 = load.i32 v1 !tbaa
  v6 = icmp.i1 slt v5, v2
  condbr v6, bb2, bb3
bb2:
  store v3, v0 !tbaa
  v7 = iconst.i32 1
  v8 = add.i32 v5, v7
  br bb1(v8)
bb3:
  ret
}

func export @g(ptr, ptr, f64) {
bb0(v0: ptr, v1: ptr, v3: f64):
  v4 = iconst.i32 0
  br bb1(v4)
bb1(v5: i32):
  v2 = load.i32 v1
  v6 = icmp.i1 slt v5, v2
  condbr v6, bb2, bb3
bb2:
  store v3, v0 !tbaa
  v7 = iconst.i32 1
  v8 = add.i32 v5, v7
  br bb1(v8)
bb3:
  ret
}

func export @h(ptr, ptr, f64, ptr, i32) -> i32 {
bb0(v0: ptr, v1: ptr, v2: f64, v4: ptr, v6: i32):
  v3 = load.i32 v1 !tbaa
  store v2, v0 !tbaa
  v5 = load.i32 v1 !tbaa
  store v6, v4 !tbaa
  v8 = load.i32 v1 !tbaa
  v9 = add.i32 v3, v5
  v10 = add.i32 v9, v8
  ret v10
}

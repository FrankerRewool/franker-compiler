; RUN: cse
; Loads of memory whose value is known on every path to their block are
; replaced across blocks: @cond (a successor reloads), @join (both arms of a
; diamond leave the location alone), @forward (a stored value reaches a
; load in a successor), @loop_ok (a location the loop does not write).
; Kept: an arm stores to the location (@store_arm), an arm calls an
; unknown function (@call_arm), the loop writes the location (@loop_kill),
; an arm accesses volatile memory (@volatile_arm), the arms store different
; values (@two_values). A call forgets a float value (no callee-saved XMM
; register: reloading is cheaper) but not an integer one (@float_call: the
; slot does not escape, the call cannot write it).
; CHECK: func export @cond(
; CHECK: bb1:
; CHECK-NOT: load
; CHECK: ret
; CHECK: func export @join(
; CHECK: bb3(v4: i32):
; CHECK-NOT: load
; CHECK: ret
; CHECK: func export @forward(
; CHECK-NOT: load
; CHECK: ret v1
; CHECK: func export @loop_ok(
; CHECK: bb1(v4: i64, v5: i64):
; CHECK-NOT: load.i64 v0+8
; CHECK: bb2:
; CHECK: func export @store_arm(
; CHECK: bb3(v4: i32):
; CHECK-NEXT: load.i32 v0
; CHECK: func export @call_arm(
; CHECK: bb3(v3: i32):
; CHECK-NEXT: load.i32 v0
; CHECK: func export @loop_kill(
; CHECK: bb1(v4: i32):
; CHECK-NEXT: load.i32 v0
; CHECK: func export @volatile_arm(
; CHECK: bb3(v5: i32):
; CHECK-NEXT: load.i32 v0
; CHECK: func export @two_values(
; CHECK: bb3(v4: i32):
; CHECK-NEXT: load.i32 v0
; CHECK: func export @float_call(
; CHECK: call @ext()
; CHECK-NOT: load.i32
; CHECK: load.f64 v2+8
; CHECK: ret
module "t"

func import @ext();

func export @cond(ptr, i1) -> i32 {
bb0(v0: ptr, v1: i1):
  v2 = load.i32 v0+8 !tbaa
  condbr v1, bb1, bb2(v2)
bb1:
  v3 = load.i32 v0+8 !tbaa
  v4 = add.i32 v2, v3
  br bb2(v4)
bb2(v5: i32):
  ret v5
}

func export @join(ptr, i1) -> i32 {
bb0(v0: ptr, v1: i1):
  v2 = load.i32 v0 !tbaa
  condbr v1, bb1, bb2
bb1:
  v3 = load.i32 v0+4 !tbaa
  br bb3(v3)
bb2:
  store v2, v0+4 !tbaa
  br bb3(v2)
bb3(v4: i32):
  v5 = load.i32 v0 !tbaa
  v6 = add.i32 v4, v5
  ret v6
}

func export @forward(ptr, i32, i1) -> i32 {
bb0(v0: ptr, v1: i32, v2: i1):
  store v1, v0 !tbaa
  condbr v2, bb1, bb2
bb1:
  br bb2
bb2:
  v3 = load.i32 v0 !tbaa
  ret v3
}

func export @loop_ok(ptr, i64) -> i64 {
bb0(v0: ptr, v1: i64):
  v2 = load.i64 v0+8 !tbaa
  v3 = iconst.i64 0
  br bb1(v3, v3)
bb1(v4: i64, v5: i64):
  v6 = load.i64 v0+8 !tbaa
  v7 = add.i64 v5, v6
  store v7, v0+16 !tbaa
  v8 = iconst.i64 1
  v9 = add.i64 v4, v8
  v10 = icmp.i1 slt v9, v1
  condbr v10, bb1(v9, v7), bb2
bb2:
  ret v2
}

func export @store_arm(ptr, i1, i32) -> i32 {
bb0(v0: ptr, v1: i1, v2: i32):
  v3 = load.i32 v0 !tbaa
  condbr v1, bb1, bb2
bb1:
  store v2, v0 !tbaa
  br bb3(v2)
bb2:
  br bb3(v3)
bb3(v4: i32):
  v5 = load.i32 v0 !tbaa
  v6 = add.i32 v4, v5
  ret v6
}

func export @call_arm(ptr, i1) -> i32 {
bb0(v0: ptr, v1: i1):
  v2 = load.i32 v0 !tbaa
  condbr v1, bb1, bb2
bb1:
  call @ext()
  br bb3(v2)
bb2:
  br bb3(v2)
bb3(v3: i32):
  v4 = load.i32 v0 !tbaa
  v5 = add.i32 v3, v4
  ret v5
}

func export @loop_kill(ptr, i32) -> i32 {
bb0(v0: ptr, v1: i32):
  v2 = load.i32 v0 !tbaa
  v3 = iconst.i32 0
  br bb1(v3)
bb1(v4: i32):
  v5 = load.i32 v0 !tbaa
  v6 = iconst.i32 1
  v7 = add.i32 v5, v6
  store v7, v0 !tbaa
  v8 = add.i32 v4, v6
  v9 = icmp.i1 slt v8, v1
  condbr v9, bb1(v8), bb2
bb2:
  ret v2
}

func export @volatile_arm(ptr, ptr, i1) -> i32 {
bb0(v0: ptr, v1: ptr, v2: i1):
  v3 = load.i32 v0 !tbaa
  condbr v2, bb1, bb2
bb1:
  v4 = load.i32 volatile v1
  br bb3(v4)
bb2:
  br bb3(v3)
bb3(v5: i32):
  v6 = load.i32 v0 !tbaa
  v7 = add.i32 v5, v6
  ret v7
}

func export @two_values(ptr, i1, i32, i32) -> i32 {
bb0(v0: ptr, v1: i1, v2: i32, v3: i32):
  condbr v1, bb1, bb2
bb1:
  store v2, v0 !tbaa
  br bb3(v2)
bb2:
  store v3, v0 !tbaa
  br bb3(v3)
bb3(v4: i32):
  v5 = load.i32 v0 !tbaa
  v6 = add.i32 v4, v5
  ret v6
}

func export @float_call(i32, f64) -> f64 {
  ss0 = stack_slot size 16 align 8
bb0(v0: i32, v1: f64):
  v2 = stack_addr.ptr ss0
  store v0, v2
  store v1, v2+8
  call @ext()
  v3 = load.i32 v2
  v4 = load.f64 v2+8
  v5 = sitofp.f64 v3
  v6 = fadd.f64 v4, v5
  ret v6
}

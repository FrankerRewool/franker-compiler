; RUN: iv-widen
; @f: the i32 counter, sign-extended to address a[i], becomes an i64
; counter; its value after the loop is the truncated new counter. @le
; tests `i <= n` (i + 1 may wrap at INT_MAX) and @step2 steps by 2: both
; keep their i32 counter.
; CHECK: func export @f(
; CHECK: sext.i64 v1
; CHECK: sext.i64 v0
; CHECK: bb1(v{{N}}: i64):
; CHECK: trunc.i32
; CHECK: icmp.i1 slt v{{N}}, v{{N}}
; CHECK-NOT: sext
; CHECK: ret v{{N}}
; CHECK: func export @le(
; CHECK: bb1(v{{N}}: i32):
; CHECK: sext.i64
; CHECK: func export @step2(
; CHECK: bb1(v{{N}}: i32):
; CHECK: sext.i64
module "t"

func export @f(i32, ptr) -> i32 {
bb0(v0: i32, v9: ptr):
  v1 = iconst.i32 0
  v2 = iconst.i32 1
  v3 = iconst.i64 2
  br bb1(v1)
bb1(v4: i32):
  v5 = icmp.i1 slt v4, v0
  condbr v5, bb2, bb3
bb2:
  v6 = sext.i64 v4
  v7 = shl.i64 v6, v3
  v8 = ptr_add.ptr v9, v7
  store v4, v8
  v10 = add.i32 v4, v2
  br bb1(v10)
bb3:
  ret v4
}

func export @le(i32, ptr) {
bb0(v0: i32, v9: ptr):
  v1 = iconst.i32 0
  v2 = iconst.i32 1
  v3 = iconst.i64 2
  br bb1(v1)
bb1(v4: i32):
  v5 = icmp.i1 sle v4, v0
  condbr v5, bb2, bb3
bb2:
  v6 = sext.i64 v4
  v7 = shl.i64 v6, v3
  v8 = ptr_add.ptr v9, v7
  store v1, v8
  v10 = add.i32 v4, v2
  br bb1(v10)
bb3:
  ret
}

func export @step2(i32, ptr) {
bb0(v0: i32, v9: ptr):
  v1 = iconst.i32 0
  v2 = iconst.i32 2
  v3 = iconst.i64 2
  br bb1(v1)
bb1(v4: i32):
  v5 = icmp.i1 slt v4, v0
  condbr v5, bb2, bb3
bb2:
  v6 = sext.i64 v4
  v7 = shl.i64 v6, v3
  v8 = ptr_add.ptr v9, v7
  store v1, v8
  v10 = add.i32 v4, v2
  br bb1(v10)
bb3:
  ret
}

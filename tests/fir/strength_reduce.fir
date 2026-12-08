; RUN: strength-reduce,dce
; `a[i * 12]` with i from 0 while i < n: the address `a + sext(i) * 48`
; becomes a pointer that advances by 48. With an `ne` test the sign
; extension is not provably linear (i could wrap), so that loop keeps it.
; `a[i]` (a shift by 2, free in an x86-64 address) is left alone.
; CHECK: func export @sum(ptr, i32) -> i32 {
; CHECK: bb1(v{{N}}: i32, v{{N}}: i32, v{{N}}: ptr):
; CHECK-NOT: mul.i64
; CHECK: load.i32 v{{N}}
; CHECK: ptr_add.ptr v{{N}}, v{{N}}
; CHECK: func export @until(ptr, i32) -> i32 {
; CHECK: mul.i64
; CHECK: func export @scaled(ptr, i32) -> i32 {
; CHECK: bb1(v3: i32, v4: i32):
; CHECK: shl.i64
module "t"

func export @sum(ptr, i32) -> i32 {
bb0(v0: ptr, v1: i32):
  v2 = iconst.i32 0
  br bb1(v2, v2)
bb1(v3: i32, v4: i32):
  v5 = icmp.i1 slt v3, v1
  condbr v5, bb2, bb3
bb2:
  v6 = sext.i64 v3
  v7 = iconst.i64 48
  v8 = mul.i64 v6, v7
  v9 = ptr_add.ptr v0, v8
  v10 = load.i32 v9
  v11 = add.i32 v4, v10
  v12 = iconst.i32 1
  v13 = add.i32 v3, v12
  br bb1(v13, v11)
bb3:
  ret v4
}

func export @until(ptr, i32) -> i32 {
bb0(v0: ptr, v1: i32):
  v2 = iconst.i32 0
  br bb1(v2, v2)
bb1(v3: i32, v4: i32):
  v5 = icmp.i1 ne v3, v1
  condbr v5, bb2, bb3
bb2:
  v6 = sext.i64 v3
  v7 = iconst.i64 48
  v8 = mul.i64 v6, v7
  v9 = ptr_add.ptr v0, v8
  v10 = load.i32 v9
  v11 = add.i32 v4, v10
  v12 = iconst.i32 1
  v13 = add.i32 v3, v12
  br bb1(v13, v11)
bb3:
  ret v4
}

func export @scaled(ptr, i32) -> i32 {
bb0(v0: ptr, v1: i32):
  v2 = iconst.i32 0
  br bb1(v2, v2)
bb1(v3: i32, v4: i32):
  v5 = icmp.i1 slt v3, v1
  condbr v5, bb2, bb3
bb2:
  v6 = sext.i64 v3
  v7 = iconst.i64 2
  v8 = shl.i64 v6, v7
  v9 = ptr_add.ptr v0, v8
  v10 = load.i32 v9
  v11 = add.i32 v4, v10
  v12 = iconst.i32 1
  v13 = add.i32 v3, v12
  br bb1(v13, v11)
bb3:
  ret v4
}

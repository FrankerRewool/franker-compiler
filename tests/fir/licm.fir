; RUN: licm
; Invariant arithmetic, the address of a global and a load from a
; constant global leave the loop; a load from memory the loop writes and
; a division by a variable (it may trap) stay.
; CHECK: func export @f(i32, i32) -> i32 {
; CHECK: bb0(v0: i32, v1: i32):
; CHECK: mul.i32 v1, v1
; CHECK: global_addr.ptr @table
; CHECK: load.i32 v{{N}}+4
; CHECK: br bb1(
; CHECK: bb1(
; CHECK-NOT: mul.i32 v1, v1
; CHECK-NOT: load.i32 v{{N}}+4
; CHECK: load.i32 v{{N}}
; CHECK: sdiv.i32
; CHECK: ret
module "t"

global local @table size 16 align 4 const = [01 00 00 00 02 00 00 00 03 00 00 00 04 00 00 00]
global local @counter size 4 align 4 = zero

func export @f(i32, i32) -> i32 {
bb0(v0: i32, v1: i32):
  v2 = iconst.i32 0
  br bb1(v2, v2)
bb1(v3: i32, v4: i32):
  v5 = icmp.i1 slt v3, v0
  condbr v5, bb2, bb3
bb2:
  v6 = mul.i32 v1, v1
  v7 = global_addr.ptr @table
  v8 = load.i32 v7+4
  v9 = global_addr.ptr @counter
  v10 = load.i32 v9
  v11 = add.i32 v10, v8
  store v11, v9
  v12 = sdiv.i32 v6, v1
  v13 = add.i32 v4, v12
  v14 = add.i32 v13, v6
  v15 = iconst.i32 1
  v16 = add.i32 v3, v15
  br bb1(v16, v14)
bb3:
  ret v4
}

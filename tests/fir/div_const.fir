; RUN: instcombine
; Division and remainder by constants become multiplications and shifts:
; i32 by 10 (unsigned: the high half of a 64-bit product, then a shift),
; i32 remainder by -7 (signed magic, correction, x - q * d), i64 by 8
; (signed power of two: bias for negative dividends, arithmetic shift).
; Left alone: division by zero (it traps), by -1 (INT_MIN / -1), and i64 by
; 10 (needs the high half of a 128-bit product: FIR has `umulhi` since
; audit R3a, but this rewrite does not use it).
; CHECK: func export @udiv10(
; CHECK-NOT: udiv
; CHECK: zext.i64 v0
; CHECK: mul.i64
; CHECK: ushr.i64
; CHECK: trunc.i32
; CHECK: ushr.i32
; CHECK: ret
; CHECK: func export @srem_m7(
; CHECK-NOT: srem
; CHECK: sext.i64 v0
; CHECK: sshr.i64
; CHECK: mul.i32
; CHECK: sub.i32 v0, v{{N}}
; CHECK: func export @sdiv8_64(
; CHECK-NOT: sdiv
; CHECK: sshr.i64 v0, v{{N}}
; CHECK: ushr.i64
; CHECK: add.i64 v0, v{{N}}
; CHECK: sshr.i64
; CHECK: func export @kept(
; CHECK: udiv.i32 v0, v{{N}}
; CHECK: sdiv.i32 v0, v{{N}}
; CHECK: udiv.i64 v1, v{{N}}
module "t"

func export @udiv10(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 10
  v2 = udiv.i32 v0, v1
  ret v2
}

func export @srem_m7(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 -7
  v2 = srem.i32 v0, v1
  ret v2
}

func export @sdiv8_64(i64) -> i64 {
bb0(v0: i64):
  v1 = iconst.i64 8
  v2 = sdiv.i64 v0, v1
  ret v2
}

func export @kept(i32, i64) -> i64 {
bb0(v0: i32, v1: i64):
  v2 = iconst.i32 0
  v3 = udiv.i32 v0, v2
  v4 = iconst.i32 -1
  v5 = sdiv.i32 v0, v4
  v6 = add.i32 v3, v5
  v7 = iconst.i64 10
  v8 = udiv.i64 v1, v7
  v9 = sext.i64 v6
  v10 = add.i64 v8, v9
  ret v10
}

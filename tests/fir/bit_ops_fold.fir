; RUN: const-fold,dce
; G7 (docs/COMPAT_AUDIT.md): clz, ctz, popcnt and bswap of constants fold at
; every width (a zero operand: clz and ctz give the width), and so does a
; chain of them. The same operations on a parameter stay, and so does a
; pure one whose result is used twice only once under CSE (see bit_ops_cse).
; CHECK: func export @f() -> i64 {
; CHECK-NOT: clz
; CHECK-NOT: ctz
; CHECK-NOT: popcnt
; CHECK-NOT: bswap
; CHECK: iconst.i64 578437695752307304
; CHECK: ret
; CHECK: func export @g(i32) -> i32 {
; CHECK: clz.i32 v0
module "t"

func export @f() -> i64 {
bb0:
  v0 = iconst.i32 65536
  v1 = clz.i32 v0
  v2 = iconst.i8 0
  v3 = ctz.i8 v2
  v4 = iconst.i16 -1
  v5 = popcnt.i16 v4
  v6 = iconst.i64 72623859790382856
  v7 = bswap.i64 v6
  v8 = iconst.i64 0
  v9 = clz.i64 v8
  v10 = zext.i64 v1
  v11 = zext.i64 v3
  v12 = zext.i64 v5
  v13 = add.i64 v10, v11
  v14 = add.i64 v13, v12
  v15 = add.i64 v14, v7
  v16 = add.i64 v15, v9
  ret v16
}

func export @g(i32) -> i32 {
bb0(v0: i32):
  v1 = clz.i32 v0
  ret v1
}
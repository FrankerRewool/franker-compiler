; RUN: sccp,simplify-cfg,dce
; G7: SCCP folds the bit operations of values it proves constant (through
; block parameters too), at the operand's width: clz of the i8 1 is 7, ctz of
; the i16 0 is 16, bswap of the i32 0x01020304 is 0x04030201 (67305985).
; CHECK: func export @f() -> i32 {
; CHECK-NOT: clz
; CHECK-NOT: ctz
; CHECK-NOT: bswap
; CHECK: iconst.i32 67305985
; CHECK: func export @g() -> i32 {
; CHECK-NOT: clz
; CHECK-NOT: ctz
; CHECK: iconst.i32 23
module "t"

func export @f() -> i32 {
bb0:
  v0 = iconst.i32 16909060
  br bb1(v0)
bb1(v1: i32):
  v2 = bswap.i32 v1
  ret v2
}

func export @g() -> i32 {
bb0:
  v0 = iconst.i8 1
  v1 = iconst.i16 0
  br bb1(v0, v1)
bb1(v2: i8, v3: i16):
  v4 = clz.i8 v2
  v5 = ctz.i16 v3
  v6 = zext.i32 v4
  v7 = zext.i32 v5
  v8 = add.i32 v6, v7
  ret v8
}
; RUN: dce
; `reduce` parses, verifies and prints back unchanged; dce keeps it while
; it is used and removes it (it is pure) when it is not.
; CHECK: func export @lanes(
; CHECK-NEXT: bb0(v0: i32, v1: i64):
; CHECK-NEXT: v2 = splat.i32x4 v0
; CHECK-NEXT: v3 = reduce.i32 add v2
; CHECK-NEXT: v5 = splat.i64x2 v1
; CHECK-NEXT: v6 = reduce.i64 xor v5
; CHECK-NOT: reduce.i32 or
; CHECK: ret

module "t"

func export @lanes(i32, i64) -> i64 {
bb0(v0: i32, v1: i64):
  v2 = splat.i32x4 v0
  v3 = reduce.i32 add v2
  v4 = reduce.i32 or v2
  v5 = splat.i64x2 v1
  v6 = reduce.i64 xor v5
  v7 = sext.i64 v3
  v8 = add.i64 v7, v6
  ret v8
}

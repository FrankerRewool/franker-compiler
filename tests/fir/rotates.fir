; R1 of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: `(x << a) | (x >> b)`
; as a rotate, only where the two agree for every count (counts taken
; modulo the width, as the backends shift). Recognized: constant counts,
; `n` and `w - n`, the masks `n & (w-1)` and `-n & (w-1)`, counts
; extended from `int`, the mirrored rotate right, `^` and `+` with
; constant counts, promoted 8- and 16-bit values (constant counts adding
; up to the width, or masked counts with `|`), and `ROL64`'s guard
; `n == 0 ? x : rotate`. A rotate by a constant becomes `rotl` by the
; count modulo the width. Left alone: a signed shift of a value whose sign
; bit may be set, counts that do not add up to the width, two different
; values, `^` with variable counts (both 0: `x ^ x` is 0), counts masked
; to fewer bits than the width, a promoted narrow value with unmasked
; variable counts (`x >> (8 - n)` is in range for n up to 8 + 31). A
; promoted 8-bit value whose counts add up to 32 is a 32-bit rotate of
; the extended value, not an 8-bit one.
; RUN: instcombine,dce
; CHECK: func export @const32
; CHECK-NOT: shl
; CHECK: rotl.i32 v0, v1
; CHECK: func export @var32
; CHECK-NOT: shl
; CHECK: rotl.i32 v0, v1
; CHECK: func export @masked32
; CHECK-NOT: shl
; CHECK: rotl.i32 v0, v1
; CHECK: func export @var64
; CHECK-NOT: shl
; CHECK: rotl.i64 v0, v2
; CHECK: func export @rotr64
; CHECK-NOT: shl
; CHECK: rotr.i64 v0, v2
; CHECK: func export @xor_const
; CHECK-NOT: xor
; CHECK: rotl.i32 v0, v1
; CHECK: func export @add_const
; CHECK-NOT: add
; CHECK: rotl.i32 v0, v1
; CHECK: func export @narrow8
; CHECK-NOT: shl
; CHECK: iconst.i8 3
; CHECK: rotl.i8 v0,
; CHECK: func export @narrow16
; CHECK-NOT: shl
; CHECK: iconst.i16 9
; CHECK: rotl.i16 v0,
; CHECK: func export @narrow8_masked
; CHECK-NOT: shl
; CHECK: trunc.i8
; CHECK: rotl.i8 v0,
; CHECK: func export @guard
; CHECK-NOT: select
; CHECK: rotl.i64 v0, v2
; CHECK-NEXT: ret
; CHECK: func export @rotr_const
; CHECK: iconst.i32 24
; CHECK: rotl.i32 v0,
; CHECK: func export @rot_by_width
; CHECK-NOT: rot
; CHECK: ret v0
; CHECK: func export @signed_shift
; CHECK-NOT: rot
; CHECK: sshr.i32
; CHECK: func export @wrong_sum
; CHECK-NOT: rot
; CHECK: ret
; CHECK: func export @two_values
; CHECK-NOT: rot
; CHECK: ret
; CHECK: func export @xor_var
; CHECK-NOT: rot
; CHECK: xor.i32
; CHECK: func export @short_mask
; CHECK-NOT: rot
; CHECK: or.i32
; CHECK: func export @narrow_sum32
; CHECK-NOT: rotl.i8
; CHECK: rotl.i32 v1,
; CHECK-NEXT: trunc.i8
; CHECK: func export @narrow_unmasked
; CHECK-NOT: rot
; CHECK: trunc.i8
; CHECK-NOT: rot
module "t"

func export @const32(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 7
  v2 = shl.i32 v0, v1
  v3 = iconst.i32 25
  v4 = ushr.i32 v0, v3
  v5 = or.i32 v2, v4
  ret v5
}

func export @var32(i32, i32) -> i32 {
bb0(v0: i32, v1: i32):
  v2 = shl.i32 v0, v1
  v3 = iconst.i32 32
  v4 = sub.i32 v3, v1
  v5 = ushr.i32 v0, v4
  v6 = or.i32 v5, v2
  ret v6
}

func export @masked32(i32, i32) -> i32 {
bb0(v0: i32, v1: i32):
  v2 = iconst.i32 31
  v3 = and.i32 v1, v2
  v4 = shl.i32 v0, v3
  v5 = ineg.i32 v1
  v6 = and.i32 v5, v2
  v7 = ushr.i32 v0, v6
  v8 = or.i32 v4, v7
  ret v8
}

func export @var64(i64, i32) -> i64 {
bb0(v0: i64, v1: i32):
  v2 = sext.i64 v1
  v3 = shl.i64 v0, v2
  v4 = iconst.i32 64
  v5 = sub.i32 v4, v1
  v6 = sext.i64 v5
  v7 = ushr.i64 v0, v6
  v8 = or.i64 v3, v7
  ret v8
}

func export @rotr64(i64, i32) -> i64 {
bb0(v0: i64, v1: i32):
  v2 = zext.i64 v1
  v3 = ushr.i64 v0, v2
  v4 = iconst.i32 64
  v5 = sub.i32 v4, v1
  v6 = zext.i64 v5
  v7 = shl.i64 v0, v6
  v8 = or.i64 v3, v7
  ret v8
}

func export @xor_const(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 5
  v2 = shl.i32 v0, v1
  v3 = iconst.i32 27
  v4 = ushr.i32 v0, v3
  v5 = xor.i32 v2, v4
  ret v5
}

func export @add_const(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 5
  v2 = shl.i32 v0, v1
  v3 = iconst.i32 27
  v4 = ushr.i32 v0, v3
  v5 = add.i32 v4, v2
  ret v5
}

func export @narrow8(i8) -> i8 {
bb0(v0: i8):
  v1 = zext.i32 v0
  v2 = iconst.i32 3
  v3 = shl.i32 v1, v2
  v4 = iconst.i32 5
  v5 = sshr.i32 v1, v4
  v6 = or.i32 v3, v5
  v7 = trunc.i8 v6
  ret v7
}

func export @narrow16(i16) -> i16 {
bb0(v0: i16):
  v1 = zext.i32 v0
  v2 = iconst.i32 9
  v3 = shl.i32 v1, v2
  v4 = iconst.i32 7
  v5 = ushr.i32 v1, v4
  v6 = or.i32 v3, v5
  v7 = trunc.i16 v6
  ret v7
}

func export @narrow8_masked(i8, i32) -> i8 {
bb0(v0: i8, v1: i32):
  v2 = zext.i32 v0
  v3 = iconst.i32 7
  v4 = and.i32 v1, v3
  v5 = shl.i32 v2, v4
  v6 = ineg.i32 v1
  v7 = and.i32 v6, v3
  v8 = sshr.i32 v2, v7
  v9 = or.i32 v5, v8
  v10 = trunc.i8 v9
  ret v10
}

func export @guard(i64, i32) -> i64 {
bb0(v0: i64, v1: i32):
  v2 = sext.i64 v1
  v3 = shl.i64 v0, v2
  v4 = iconst.i32 64
  v5 = sub.i32 v4, v1
  v6 = sext.i64 v5
  v7 = ushr.i64 v0, v6
  v8 = or.i64 v3, v7
  v9 = iconst.i32 0
  v10 = icmp.i1 eq v1, v9
  v11 = select.i64 v10, v0, v8
  ret v11
}

func export @rotr_const(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 8
  v2 = rotr.i32 v0, v1
  ret v2
}

func export @rot_by_width(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 64
  v2 = rotl.i32 v0, v1
  ret v2
}

func export @signed_shift(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 7
  v2 = shl.i32 v0, v1
  v3 = iconst.i32 25
  v4 = sshr.i32 v0, v3
  v5 = or.i32 v2, v4
  ret v5
}

func export @wrong_sum(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 7
  v2 = shl.i32 v0, v1
  v3 = iconst.i32 24
  v4 = ushr.i32 v0, v3
  v5 = or.i32 v2, v4
  ret v5
}

func export @two_values(i32, i32) -> i32 {
bb0(v0: i32, v1: i32):
  v2 = iconst.i32 7
  v3 = shl.i32 v0, v2
  v4 = iconst.i32 25
  v5 = ushr.i32 v1, v4
  v6 = or.i32 v3, v5
  ret v6
}

func export @xor_var(i32, i32) -> i32 {
bb0(v0: i32, v1: i32):
  v2 = shl.i32 v0, v1
  v3 = iconst.i32 32
  v4 = sub.i32 v3, v1
  v5 = ushr.i32 v0, v4
  v6 = xor.i32 v2, v5
  ret v6
}

func export @short_mask(i32, i32) -> i32 {
bb0(v0: i32, v1: i32):
  v2 = iconst.i32 15
  v3 = and.i32 v1, v2
  v4 = shl.i32 v0, v3
  v5 = ineg.i32 v1
  v6 = and.i32 v5, v2
  v7 = ushr.i32 v0, v6
  v8 = or.i32 v4, v7
  ret v8
}

func export @narrow_sum32(i8) -> i8 {
bb0(v0: i8):
  v1 = zext.i32 v0
  v2 = iconst.i32 3
  v3 = shl.i32 v1, v2
  v4 = iconst.i32 29
  v5 = ushr.i32 v1, v4
  v6 = or.i32 v3, v5
  v7 = trunc.i8 v6
  ret v7
}

func export @narrow_unmasked(i8, i32) -> i8 {
bb0(v0: i8, v1: i32):
  v2 = zext.i32 v0
  v3 = shl.i32 v2, v1
  v4 = iconst.i32 8
  v5 = sub.i32 v4, v1
  v6 = ushr.i32 v2, v5
  v7 = or.i32 v3, v6
  v8 = trunc.i8 v7
  ret v8
}

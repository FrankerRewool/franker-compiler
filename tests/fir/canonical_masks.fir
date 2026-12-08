; R6 of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: constants are read in
; canonical form (`iconst.i32 4294967295` is -1), so `and x, -1` folds at
; every width; `zext(trunc x)` becomes `and x, mask`; a mask goes when the
; masked bits are known to be zero, and stays when they are not.
; RUN: instcombine,const-fold,dce
; CHECK: func export @all_ones
; CHECK-NEXT: bb0(v0: i32):
; CHECK-NEXT: ret v0
; CHECK: func export @all_ones64
; CHECK-NEXT: bb0(v0: i64):
; CHECK-NEXT: ret v0
; CHECK: func export @roundtrip
; CHECK-NOT: trunc
; CHECK-NOT: zext
; CHECK: and.i64 v0, v{{N}}
; CHECK: func export @known_zero
; CHECK-NOT: and.i64
; CHECK: ret v1
; CHECK: func export @shifted
; CHECK-NOT: and.i64
; CHECK: ret v2
; CHECK: func export @not_known
; CHECK: and.i64 v{{N}}, v{{N}}
; CHECK: func export @byte_roundtrip
; CHECK: and.i32 v0, v{{N}}
; CHECK: func export @byte_of_word
; CHECK: and.i32 v1, v{{N}}
module "t"

func export @all_ones(i32) -> i32 {
bb0(v0: i32):
  v1 = iconst.i32 4294967295
  v2 = and.i32 v0, v1
  ret v2
}

func export @all_ones64(i64) -> i64 {
bb0(v0: i64):
  v1 = iconst.i64 -1
  v2 = and.i64 v0, v1
  ret v2
}

func export @roundtrip(i64) -> i64 {
bb0(v0: i64):
  v1 = trunc.i32 v0
  v2 = zext.i64 v1
  ret v2
}

func export @known_zero(i32) -> i64 {
bb0(v0: i32):
  v1 = zext.i64 v0
  v2 = iconst.i64 4294967295
  v3 = and.i64 v1, v2
  ret v3
}

func export @shifted(i64) -> i64 {
bb0(v0: i64):
  v1 = iconst.i64 40
  v2 = ushr.i64 v0, v1
  v3 = iconst.i64 16777215
  v4 = and.i64 v2, v3
  ret v4
}

func export @not_known(i64) -> i64 {
bb0(v0: i64):
  v1 = iconst.i64 8
  v2 = ushr.i64 v0, v1
  v3 = iconst.i64 4294967295
  v4 = and.i64 v2, v3
  ret v4
}

func export @byte_roundtrip(i32) -> i32 {
bb0(v0: i32):
  v1 = trunc.i8 v0
  v2 = zext.i32 v1
  ret v2
}

func export @byte_of_word(i16) -> i32 {
bb0(v0: i16):
  v1 = zext.i32 v0
  v2 = iconst.i32 255
  v3 = and.i32 v1, v2
  ret v3
}

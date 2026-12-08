; RUN: vectorize
; Widening and narrowing. VF comes from the narrowest element; wider
; values take several vectors. @wsum: `long += int` — VF 4, the i64
; accumulator is two i64x2, each i32x4 load sign-extended in two halves;
; the parts are added before `reduce`. @cadd: u8 + u8 computed in int —
; VF 16, zext i8 -> i16 -> i32 (four i32x4 per operand), truncated back
; in two steps. @i2d: int -> double (sitofp of each half). @d2f: two f64x2
; demoted into one f32x4. @i2c: int >> 1 stored as a char: four loads,
; narrowed to one i8x16. @smul stays scalar: `short * 3` is an i32
; multiplication, which SSE2 does not have.
; CHECK: func export @wsum(
; CHECK: widen.i64x2 sext lo
; CHECK: widen.i64x2 sext hi
; CHECK: add.i64x2
; CHECK: add.i64x2
; CHECK: add.i64x2
; CHECK: reduce.i64 add
; CHECK: func export @cadd(
; CHECK: load.i8x16
; CHECK: widen.i16x8 zext lo
; CHECK: widen.i32x4 zext lo
; CHECK: add.i32x4
; CHECK: narrow.i16x8 trunc
; CHECK: narrow.i8x16 trunc
; CHECK: func export @i2d(
; CHECK: widen.f64x2 sitofp lo
; CHECK: widen.f64x2 sitofp hi
; CHECK: fmul.f64x2
; CHECK: func export @d2f(
; CHECK: narrow.f32x4 fdemote
; CHECK: func export @i2c(
; CHECK: sshr.i32x4
; CHECK: narrow.i8x16 trunc
; CHECK: func export @smul(
; CHECK-NOT: x8
; CHECK: ret

module "w2.c"

func export @wsum(ptr, i32) -> i64 {
bb0(v0: ptr, v1: i32):
  v6 = iconst.i64 0
  v35 = iconst.i64 2
  v37 = sext.i64 v1
  v39 = iconst.i64 1
  br bb1(v6, v6)
bb1(v33: i64, v38: i64):
  v13 = icmp.i1 slt v38, v37
  condbr v13, bb2, bb4
bb2:
  v22 = shl.i64 v38, v35
  v23 = ptr_add.ptr v0, v22
  v24 = load.i32 v23 !tbaa
  v25 = sext.i64 v24
  v26 = add.i64 v33, v25
  v40 = add.i64 v38, v39
  br bb1(v26, v40)
bb4:
  ret v33
}

func export @cadd(ptr, ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: ptr, v3: i32):
  v44 = iconst.i64 0
  v45 = sext.i64 v3
  v47 = iconst.i64 1
  br bb1(v44)
bb1(v46: i64):
  v14 = icmp.i1 slt v46, v45
  condbr v14, bb2, bb4
bb2:
  v20 = ptr_add.ptr v0, v46
  v26 = ptr_add.ptr v1, v46
  v27 = load.i8 v26
  v28 = zext.i32 v27
  v34 = ptr_add.ptr v2, v46
  v35 = load.i8 v34
  v36 = zext.i32 v35
  v37 = add.i32 v28, v36
  v38 = trunc.i8 v37
  store v38, v20
  v48 = add.i64 v46, v47
  br bb1(v48)
bb4:
  ret
}

func export @i2d(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v38 = iconst.i64 3
  v39 = iconst.i64 2
  v31 = fconst.f64 0.5
  v40 = iconst.i64 0
  v41 = sext.i64 v2
  v43 = iconst.i64 1
  br bb1(v40)
bb1(v42: i64):
  v12 = icmp.i1 slt v42, v41
  condbr v12, bb2, bb4
bb2:
  v19 = shl.i64 v42, v38
  v20 = ptr_add.ptr v0, v19
  v27 = shl.i64 v42, v39
  v28 = ptr_add.ptr v1, v27
  v29 = load.i32 v28 !tbaa
  v30 = sitofp.f64 v29
  v32 = fmul.f64 v30, v31
  store v32, v20 !tbaa
  v44 = add.i64 v42, v43
  br bb1(v44)
bb4:
  ret
}

func export @d2f(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v36 = iconst.i64 2
  v37 = iconst.i64 3
  v38 = iconst.i64 0
  v39 = sext.i64 v2
  v41 = iconst.i64 1
  br bb1(v38)
bb1(v40: i64):
  v12 = icmp.i1 slt v40, v39
  condbr v12, bb2, bb4
bb2:
  v19 = shl.i64 v40, v36
  v20 = ptr_add.ptr v0, v19
  v27 = shl.i64 v40, v37
  v28 = ptr_add.ptr v1, v27
  v29 = load.f64 v28 !tbaa
  v30 = fdemote.f32 v29
  store v30, v20 !tbaa
  v42 = add.i64 v40, v41
  br bb1(v42)
bb4:
  ret
}

func export @i2c(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v36 = iconst.i64 2
  v28 = iconst.i32 1
  v37 = iconst.i64 0
  v38 = sext.i64 v2
  v40 = iconst.i64 1
  br bb1(v37)
bb1(v39: i64):
  v12 = icmp.i1 slt v39, v38
  condbr v12, bb2, bb4
bb2:
  v18 = ptr_add.ptr v0, v39
  v25 = shl.i64 v39, v36
  v26 = ptr_add.ptr v1, v25
  v27 = load.i32 v26 !tbaa
  v29 = sshr.i32 v27, v28
  v30 = trunc.i8 v29
  store v30, v18
  v41 = add.i64 v39, v40
  br bb1(v41)
bb4:
  ret
}

func export @smul(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v41 = iconst.i64 1
  v31 = iconst.i32 3
  v33 = iconst.i32 1
  v43 = iconst.i64 0
  v44 = sext.i64 v2
  br bb1(v43)
bb1(v45: i64):
  v12 = icmp.i1 slt v45, v44
  condbr v12, bb2, bb4
bb2:
  v19 = shl.i64 v45, v41
  v20 = ptr_add.ptr v0, v19
  v28 = ptr_add.ptr v1, v19
  v29 = load.i16 v28 !tbaa
  v30 = sext.i32 v29
  v32 = mul.i32 v30, v31
  v34 = add.i32 v32, v33
  v35 = trunc.i16 v34
  store v35, v20 !tbaa
  v47 = add.i64 v45, v41
  br bb1(v47)
bb4:
  ret
}

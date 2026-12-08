; RUN: vectorize
; Conditional bodies (if-conversion) and compares. @absv: a diamond whose
; arms load the element the condition block loads becomes masks and a
; select (`-x` is `0 - x`). @psum: `if (a[i] > 0) s += a[i]` is a
; reduction under a condition: the accumulator adds select(mask, x, 0)
; (here the inverted form: select(!mask, 0, x)). @ucount: an unsigned
; compare becomes a signed compare of operands with the sign bit flipped,
; and `zext` of the mask is `and 1`. Stay scalar: @cstore (a store under a
; condition), @cload (b[i] is loaded only under the condition: speculating
; it could fault), @cdiv (a division under a condition could trap).
; @clampv: `condbr c, bb7(lo), bb7(x)` — both edges to one block with
; different arguments — becomes a select of the two (twice: clamp low,
; then high).
; CHECK: func export @absv(
; CHECK: icmp.i32x4 slt
; CHECK: sub.i32x4
; CHECK: select.i32x4
; CHECK: func export @psum(
; CHECK: icmp.i32x4 sgt
; CHECK: select.i32x4
; CHECK: add.i32x4
; CHECK: reduce.i32 add
; CHECK: func export @cstore(
; CHECK-NOT: x4
; CHECK: func export @cload(
; CHECK-NOT: x4
; CHECK: func export @cdiv(
; CHECK-NOT: x4
; CHECK: func export @ucount(
; CHECK: xor.i32x4
; CHECK: icmp.i32x4 sgt
; CHECK: and.i32x4
; CHECK: reduce.i32 add
; CHECK: func export @clampv(
; CHECK: icmp.i32x4 slt
; CHECK: select.i32x4
; CHECK: icmp.i32x4 sgt
; CHECK: select.i32x4

module "c.c"

func export @absv(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v7 = iconst.i32 0
  v57 = iconst.i64 2
  v61 = iconst.i64 0
  v62 = sext.i64 v2
  v64 = iconst.i64 1
  br bb1(v61)
bb1(v63: i64):
  v12 = icmp.i1 slt v63, v62
  condbr v12, bb2, bb4
bb2:
  v19 = shl.i64 v63, v57
  v20 = ptr_add.ptr v0, v19
  v28 = ptr_add.ptr v1, v19
  v29 = load.i32 v28 !tbaa
  v31 = icmp.i1 slt v29, v7
  condbr v31, bb5, bb6
bb4:
  ret
bb5:
  v41 = load.i32 v28 !tbaa
  v42 = ineg.i32 v41
  br bb7(v42)
bb6:
  v51 = load.i32 v28 !tbaa
  br bb7(v51)
bb7(v32: i32):
  store v32, v20 !tbaa
  v65 = add.i64 v63, v64
  br bb1(v65)
}

func export @psum(ptr, i32) -> i32 {
bb0(v0: ptr, v1: i32):
  v5 = iconst.i32 0
  v45 = iconst.i64 2
  v47 = iconst.i64 0
  v48 = sext.i64 v1
  v50 = iconst.i64 1
  br bb1(v5, v47)
bb1(v42: i32, v49: i64):
  v12 = icmp.i1 slt v49, v48
  condbr v12, bb2, bb4
bb2:
  v19 = shl.i64 v49, v45
  v20 = ptr_add.ptr v0, v19
  v21 = load.i32 v20 !tbaa
  v23 = icmp.i1 sgt v21, v5
  condbr v23, bb5, bb3(v42)
bb3(v43: i32):
  v51 = add.i64 v49, v50
  br bb1(v43, v51)
bb4:
  ret v42
bb5:
  v34 = load.i32 v20 !tbaa
  v35 = add.i32 v42, v34
  br bb3(v35)
}

func export @cstore(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v7 = iconst.i32 0
  v46 = iconst.i64 2
  v49 = iconst.i64 0
  v50 = sext.i64 v2
  v52 = iconst.i64 1
  br bb1(v49)
bb1(v51: i64):
  v12 = icmp.i1 slt v51, v50
  condbr v12, bb2, bb4
bb2:
  v19 = shl.i64 v51, v46
  v20 = ptr_add.ptr v1, v19
  v21 = load.i32 v20 !tbaa
  v23 = icmp.i1 sgt v21, v7
  condbr v23, bb5, bb3
bb3:
  v53 = add.i64 v51, v52
  br bb1(v53)
bb4:
  ret
bb5:
  v31 = ptr_add.ptr v0, v19
  v40 = load.i32 v20 !tbaa
  store v40, v31 !tbaa
  br bb3
}

func export @cload(ptr, ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: ptr, v3: i32):
  v9 = iconst.i32 0
  v50 = iconst.i64 2
  v53 = iconst.i64 0
  v54 = sext.i64 v3
  v56 = iconst.i64 1
  br bb1(v53)
bb1(v55: i64):
  v14 = icmp.i1 slt v55, v54
  condbr v14, bb2, bb4
bb2:
  v21 = shl.i64 v55, v50
  v22 = ptr_add.ptr v0, v21
  v30 = ptr_add.ptr v1, v21
  v31 = load.i32 v30 !tbaa
  v33 = icmp.i1 sgt v31, v9
  condbr v33, bb5, bb7(v9)
bb4:
  ret
bb5:
  v42 = ptr_add.ptr v2, v21
  v43 = load.i32 v42 !tbaa
  br bb7(v43)
bb7(v34: i32):
  store v34, v22 !tbaa
  v57 = add.i64 v55, v56
  br bb1(v57)
}

func export @cdiv(ptr, ptr, i32) {
bb0(v0: ptr, v1: ptr, v2: i32):
  v7 = iconst.i32 0
  v50 = iconst.i64 2
  v33 = iconst.i32 100
  v53 = iconst.i64 0
  v54 = sext.i64 v2
  v56 = iconst.i64 1
  br bb1(v53)
bb1(v55: i64):
  v12 = icmp.i1 slt v55, v54
  condbr v12, bb2, bb4
bb2:
  v19 = shl.i64 v55, v50
  v20 = ptr_add.ptr v0, v19
  v28 = ptr_add.ptr v1, v19
  v29 = load.i32 v28 !tbaa
  v31 = icmp.i1 ne v29, v7
  condbr v31, bb5, bb7(v7)
bb4:
  ret
bb5:
  v42 = load.i32 v28 !tbaa
  v43 = sdiv.i32 v33, v42
  br bb7(v43)
bb7(v32: i32):
  store v32, v20 !tbaa
  v57 = add.i64 v55, v56
  br bb1(v57)
}

func export @ucount(ptr, i32, i32) -> i32 {
bb0(v0: ptr, v1: i32, v2: i32):
  v7 = iconst.i32 0
  v39 = iconst.i64 2
  v40 = iconst.i64 0
  v41 = sext.i64 v2
  v43 = iconst.i64 1
  br bb1(v7, v40)
bb1(v37: i32, v42: i64):
  v14 = icmp.i1 slt v42, v41
  condbr v14, bb2, bb4
bb2:
  v23 = shl.i64 v42, v39
  v24 = ptr_add.ptr v0, v23
  v25 = load.i32 v24 !tbaa
  v28 = icmp.i1 ugt v25, v1
  v29 = zext.i32 v28
  v30 = add.i32 v37, v29
  v44 = add.i64 v42, v43
  br bb1(v30, v44)
bb4:
  ret v37
}

func export @clampv(ptr, ptr, i32, i32, i32) {
bb0(v0: ptr, v1: ptr, v2: i32, v3: i32, v4: i32):
  v63 = iconst.i64 2
  v65 = iconst.i64 0
  v66 = sext.i64 v2
  v68 = iconst.i64 1
  br bb1(v65)
bb1(v67: i64):
  v16 = icmp.i1 slt v67, v66
  condbr v16, bb2, bb4
bb2:
  v24 = shl.i64 v67, v63
  v25 = ptr_add.ptr v1, v24
  v26 = load.i32 v25 !tbaa
  v32 = icmp.i1 slt v26, v3
  condbr v32, bb7(v3), bb7(v26)
bb4:
  ret
bb7(v33: i32):
  v45 = ptr_add.ptr v0, v24
  v50 = icmp.i1 sgt v33, v4
  condbr v50, bb10(v4), bb10(v33)
bb10(v51: i32):
  store v51, v45 !tbaa
  v69 = add.i64 v67, v68
  br bb1(v69)
}

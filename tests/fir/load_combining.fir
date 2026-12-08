; R2b of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: an `or` (also `xor`,
; `add`) of zero-extended byte loads, each shifted by a constant, becomes
; one wider load (16, 32 or 64 bits), with `bswap` for big-endian order,
; then `zext`/`shl` when the bytes fill only part of the value. The bytes
; must be consecutive from the same address, cover the bits exactly once,
; come from non-volatile loads in the same block, and nothing that may
; write memory (a store, a call, an atomic, a fence, asm) may lie between
; the first of them and the combined value. Left alone: a store or a call
; between, loads in another block, volatile and sign-extended bytes, holes,
; overlapping bits, shuffled bytes, two addresses, three bytes.
; RUN: instcombine,dce
; CHECK: func export @le32
; CHECK-NOT: load.i8
; CHECK: load.i32 v0
; CHECK-NEXT: ret
; CHECK: func export @be32
; CHECK-NOT: load.i8
; CHECK: load.i32 v0
; CHECK-NEXT: bswap.i32
; CHECK-NEXT: ret
; CHECK: func export @getu32
; CHECK-NOT: load.i8
; CHECK: load.i32 v0
; CHECK-NEXT: bswap.i32
; CHECK-NEXT: ret
; CHECK: func export @le16
; CHECK-NOT: load.i8
; CHECK: load.i16 v0
; CHECK-NOT: add
; CHECK: ret
; CHECK: func export @be64_halves
; CHECK-NOT: load.i8
; CHECK: load.i64 v0
; CHECK-NEXT: bswap.i64
; CHECK-NEXT: ret
; CHECK: func export @c2l
; CHECK-NOT: load.i8
; CHECK: load.i32 v0
; CHECK-NEXT: bswap.i32
; CHECK-NOT: or
; CHECK: ret
; CHECK: func export @at40
; CHECK-NOT: load.i8
; CHECK: load.i16 v0+3
; CHECK-NEXT: zext.i64
; CHECK: shl.i64
; CHECK-NEXT: ret
; CHECK: func export @ptr_chain
; CHECK-NOT: load.i8
; CHECK: load.i16 v0+5
; CHECK: func export @store_between
; CHECK: load.i16 v0
; CHECK: store
; CHECK-NOT: load.i32
; CHECK: load.i8 v0+2
; CHECK: load.i8 v0+3
; CHECK: func export @call_between
; CHECK-NOT: load.i32
; CHECK: call @poke
; CHECK-NOT: load.i32
; CHECK: ret
; CHECK: func export @two_blocks
; CHECK-NOT: load.i16
; CHECK-NOT: load.i32
; CHECK: bb1:
; CHECK-NOT: load.i32
; CHECK: ret
; CHECK: func export @volatile
; CHECK-NOT: load.i16
; CHECK-NOT: load.i32
; CHECK: ret
; CHECK: func export @sext
; CHECK-NOT: load.i16
; CHECK-NOT: load.i32
; CHECK: ret
; CHECK: func export @holes
; CHECK-NOT: load.i16
; CHECK-NOT: load.i32
; CHECK: ret
; CHECK: func export @overlap
; CHECK-NOT: load.i16
; CHECK-NOT: load.i32
; CHECK: ret
; CHECK: func export @shuffled
; CHECK-NOT: load.i16 v0+
; CHECK-NOT: load.i32
; CHECK: ret
; CHECK: func export @two_bases
; CHECK-NOT: load.i32
; CHECK: ret
; CHECK: func export @three
; CHECK-NOT: load.i32
; CHECK: ret
module "t"

func export @le32(ptr) -> i32 {
bb0(v0: ptr):
  v1 = load.i8 v0
  v2 = zext.i32 v1
  v3 = load.i8 v0+1
  v4 = zext.i32 v3
  v5 = iconst.i32 8
  v6 = shl.i32 v4, v5
  v7 = or.i32 v2, v6
  v8 = load.i8 v0+2
  v9 = zext.i32 v8
  v10 = iconst.i32 16
  v11 = shl.i32 v9, v10
  v12 = or.i32 v7, v11
  v13 = load.i8 v0+3
  v14 = zext.i32 v13
  v15 = iconst.i32 24
  v16 = shl.i32 v14, v15
  v17 = or.i32 v12, v16
  ret v17
}

func export @be32(ptr) -> i32 {
bb0(v0: ptr):
  v1 = load.i8 v0
  v2 = zext.i32 v1
  v3 = iconst.i32 24
  v4 = shl.i32 v2, v3
  v5 = load.i8 v0+1
  v6 = zext.i32 v5
  v7 = iconst.i32 16
  v8 = shl.i32 v6, v7
  v9 = or.i32 v4, v8
  v10 = load.i8 v0+2
  v11 = zext.i32 v10
  v12 = iconst.i32 8
  v13 = shl.i32 v11, v12
  v14 = or.i32 v9, v13
  v15 = load.i8 v0+3
  v16 = zext.i32 v15
  v17 = or.i32 v14, v16
  ret v17
}

func export @getu32(ptr) -> i32 {
bb0(v0: ptr):
  v1 = load.i8 v0
  v2 = zext.i32 v1
  v3 = iconst.i32 24
  v4 = shl.i32 v2, v3
  v5 = load.i8 v0+1
  v6 = zext.i32 v5
  v7 = iconst.i32 16
  v8 = shl.i32 v6, v7
  v9 = xor.i32 v4, v8
  v10 = load.i8 v0+2
  v11 = zext.i32 v10
  v12 = iconst.i32 8
  v13 = shl.i32 v11, v12
  v14 = xor.i32 v9, v13
  v15 = load.i8 v0+3
  v16 = zext.i32 v15
  v17 = xor.i32 v14, v16
  ret v17
}

func export @le16(ptr) -> i16 zext {
bb0(v0: ptr):
  v1 = load.i8 v0
  v2 = zext.i32 v1
  v3 = load.i8 v0+1
  v4 = zext.i32 v3
  v5 = iconst.i32 8
  v6 = shl.i32 v4, v5
  v7 = add.i32 v2, v6
  v8 = trunc.i16 v7
  ret v8
}

func export @be64_halves(ptr) -> i64 {
bb0(v0: ptr):
  v1 = load.i8 v0
  v2 = zext.i32 v1
  v3 = iconst.i32 24
  v4 = shl.i32 v2, v3
  v5 = load.i8 v0+1
  v6 = zext.i32 v5
  v7 = iconst.i32 16
  v8 = shl.i32 v6, v7
  v9 = or.i32 v4, v8
  v10 = load.i8 v0+2
  v11 = zext.i32 v10
  v12 = iconst.i32 8
  v13 = shl.i32 v11, v12
  v14 = or.i32 v9, v13
  v15 = load.i8 v0+3
  v16 = zext.i32 v15
  v17 = or.i32 v14, v16
  v18 = zext.i64 v17
  v19 = iconst.i64 32
  v20 = shl.i64 v18, v19
  v21 = load.i8 v0+4
  v22 = zext.i32 v21
  v23 = shl.i32 v22, v3
  v24 = load.i8 v0+5
  v25 = zext.i32 v24
  v26 = shl.i32 v25, v7
  v27 = or.i32 v23, v26
  v28 = load.i8 v0+6
  v29 = zext.i32 v28
  v30 = shl.i32 v29, v12
  v31 = or.i32 v27, v30
  v32 = load.i8 v0+7
  v33 = zext.i32 v32
  v34 = or.i32 v31, v33
  v35 = zext.i64 v34
  v36 = or.i64 v20, v35
  ret v36
}

func export @c2l(ptr) -> i32 {
bb0(v0: ptr):
  v1 = load.i8 v0
  v2 = zext.i64 v1
  v3 = iconst.i64 24
  v4 = shl.i64 v2, v3
  v5 = load.i8 v0+1
  v6 = zext.i64 v5
  v7 = iconst.i64 16
  v8 = shl.i64 v6, v7
  v9 = or.i64 v4, v8
  v10 = load.i8 v0+2
  v11 = zext.i64 v10
  v12 = iconst.i64 8
  v13 = shl.i64 v11, v12
  v14 = or.i64 v9, v13
  v15 = load.i8 v0+3
  v16 = zext.i64 v15
  v17 = or.i64 v14, v16
  v18 = trunc.i32 v17
  ret v18
}

func export @at40(ptr) -> i64 {
bb0(v0: ptr):
  v1 = load.i8 v0+3
  v2 = zext.i64 v1
  v3 = iconst.i64 40
  v4 = shl.i64 v2, v3
  v5 = load.i8 v0+4
  v6 = zext.i64 v5
  v7 = iconst.i64 48
  v8 = shl.i64 v6, v7
  v9 = or.i64 v8, v4
  ret v9
}

func export @ptr_chain(ptr) -> i32 {
bb0(v0: ptr):
  v1 = iconst.i64 4
  v2 = ptr_add.ptr v0, v1
  v3 = load.i8 v2+1
  v4 = zext.i32 v3
  v5 = iconst.i64 6
  v6 = ptr_add.ptr v0, v5
  v7 = load.i8 v6
  v8 = zext.i32 v7
  v9 = iconst.i32 8
  v10 = shl.i32 v8, v9
  v11 = or.i32 v4, v10
  ret v11
}

func export @store_between(ptr, ptr) -> i32 {
bb0(v0: ptr, v1: ptr):
  v2 = load.i8 v0
  v3 = zext.i32 v2
  v4 = load.i8 v0+1
  v5 = zext.i32 v4
  v6 = iconst.i32 8
  v7 = shl.i32 v5, v6
  v8 = or.i32 v3, v7
  v9 = iconst.i8 90
  store v9, v1
  v10 = load.i8 v0+2
  v11 = zext.i32 v10
  v12 = iconst.i32 16
  v13 = shl.i32 v11, v12
  v14 = or.i32 v8, v13
  v15 = load.i8 v0+3
  v16 = zext.i32 v15
  v17 = iconst.i32 24
  v18 = shl.i32 v16, v17
  v19 = or.i32 v14, v18
  ret v19
}

func import @poke(ptr);

func export @call_between(ptr) -> i32 {
bb0(v0: ptr):
  v1 = load.i8 v0
  v2 = zext.i32 v1
  v3 = load.i8 v0+1
  v4 = zext.i32 v3
  v5 = load.i8 v0+2
  v6 = zext.i32 v5
  call @poke(v0)
  v7 = load.i8 v0+3
  v8 = zext.i32 v7
  v9 = iconst.i32 8
  v10 = shl.i32 v4, v9
  v11 = iconst.i32 16
  v12 = shl.i32 v6, v11
  v13 = iconst.i32 24
  v14 = shl.i32 v8, v13
  v15 = or.i32 v2, v10
  v16 = or.i32 v15, v12
  v17 = or.i32 v16, v14
  ret v17
}

func export @two_blocks(ptr, i32) -> i32 {
bb0(v0: ptr, v1: i32):
  v2 = load.i8 v0
  v3 = zext.i32 v2
  v4 = load.i8 v0+1
  v5 = zext.i32 v4
  v6 = load.i8 v0+2
  v7 = zext.i32 v6
  br bb1
bb1:
  v8 = load.i8 v0+3
  v9 = zext.i32 v8
  v10 = iconst.i32 8
  v11 = shl.i32 v5, v10
  v12 = iconst.i32 16
  v13 = shl.i32 v7, v12
  v14 = iconst.i32 24
  v15 = shl.i32 v9, v14
  v16 = or.i32 v3, v11
  v17 = or.i32 v16, v13
  v18 = or.i32 v17, v15
  ret v18
}

func export @volatile(ptr) -> i32 {
bb0(v0: ptr):
  v1 = load.i8 volatile v0
  v2 = zext.i32 v1
  v3 = load.i8 v0+1
  v4 = zext.i32 v3
  v5 = iconst.i32 8
  v6 = shl.i32 v4, v5
  v7 = or.i32 v2, v6
  v8 = load.i8 v0+2
  v9 = zext.i32 v8
  v10 = iconst.i32 16
  v11 = shl.i32 v9, v10
  v12 = or.i32 v7, v11
  v13 = load.i8 v0+3
  v14 = zext.i32 v13
  v15 = iconst.i32 24
  v16 = shl.i32 v14, v15
  v17 = or.i32 v12, v16
  ret v17
}

func export @sext(ptr) -> i32 {
bb0(v0: ptr):
  v1 = load.i8 v0
  v2 = zext.i32 v1
  v3 = load.i8 v0+1
  v4 = sext.i32 v3
  v5 = iconst.i32 8
  v6 = shl.i32 v4, v5
  v7 = or.i32 v2, v6
  v8 = load.i8 v0+2
  v9 = zext.i32 v8
  v10 = iconst.i32 16
  v11 = shl.i32 v9, v10
  v12 = or.i32 v7, v11
  v13 = load.i8 v0+3
  v14 = zext.i32 v13
  v15 = iconst.i32 24
  v16 = shl.i32 v14, v15
  v17 = or.i32 v12, v16
  ret v17
}

func export @holes(ptr) -> i32 {
bb0(v0: ptr):
  v1 = load.i8 v0
  v2 = zext.i32 v1
  v3 = load.i8 v0+2
  v4 = zext.i32 v3
  v5 = iconst.i32 8
  v6 = shl.i32 v4, v5
  v7 = or.i32 v2, v6
  v8 = load.i8 v0+4
  v9 = zext.i32 v8
  v10 = iconst.i32 16
  v11 = shl.i32 v9, v10
  v12 = or.i32 v7, v11
  v13 = load.i8 v0+6
  v14 = zext.i32 v13
  v15 = iconst.i32 24
  v16 = shl.i32 v14, v15
  v17 = or.i32 v12, v16
  ret v17
}

func export @overlap(ptr) -> i32 {
bb0(v0: ptr):
  v1 = load.i8 v0
  v2 = zext.i32 v1
  v3 = load.i8 v0+1
  v4 = zext.i32 v3
  v5 = iconst.i32 4
  v6 = shl.i32 v4, v5
  v7 = add.i32 v2, v6
  v8 = load.i8 v0+2
  v9 = zext.i32 v8
  v10 = iconst.i32 16
  v11 = shl.i32 v9, v10
  v12 = add.i32 v7, v11
  v13 = load.i8 v0+3
  v14 = zext.i32 v13
  v15 = iconst.i32 24
  v16 = shl.i32 v14, v15
  v17 = add.i32 v12, v16
  ret v17
}

func export @shuffled(ptr) -> i32 {
bb0(v0: ptr):
  v1 = load.i8 v0
  v2 = zext.i32 v1
  v3 = load.i8 v0+2
  v4 = zext.i32 v3
  v5 = iconst.i32 8
  v6 = shl.i32 v4, v5
  v7 = or.i32 v2, v6
  v8 = load.i8 v0+1
  v9 = zext.i32 v8
  v10 = iconst.i32 16
  v11 = shl.i32 v9, v10
  v12 = or.i32 v7, v11
  v13 = load.i8 v0+3
  v14 = zext.i32 v13
  v15 = iconst.i32 24
  v16 = shl.i32 v14, v15
  v17 = or.i32 v12, v16
  ret v17
}

func export @two_bases(ptr, ptr) -> i32 {
bb0(v0: ptr, v1: ptr):
  v2 = load.i8 v0
  v3 = zext.i32 v2
  v4 = load.i8 v0+1
  v5 = zext.i32 v4
  v6 = iconst.i32 8
  v7 = shl.i32 v5, v6
  v8 = or.i32 v3, v7
  v9 = load.i8 v1+2
  v10 = zext.i32 v9
  v11 = iconst.i32 16
  v12 = shl.i32 v10, v11
  v13 = or.i32 v8, v12
  v14 = load.i8 v1+3
  v15 = zext.i32 v14
  v16 = iconst.i32 24
  v17 = shl.i32 v15, v16
  v18 = or.i32 v13, v17
  ret v18
}

func export @three(ptr) -> i32 {
bb0(v0: ptr):
  v1 = load.i8 v0
  v2 = zext.i32 v1
  v3 = load.i8 v0+1
  v4 = zext.i32 v3
  v5 = iconst.i32 8
  v6 = shl.i32 v4, v5
  v7 = or.i32 v2, v6
  v8 = load.i8 v0+2
  v9 = zext.i32 v8
  v10 = iconst.i32 16
  v11 = shl.i32 v9, v10
  v12 = or.i32 v7, v11
  ret v12
}

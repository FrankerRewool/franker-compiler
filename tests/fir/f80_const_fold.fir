; RUN: const-fold,dce
; f80 constants are folded with x87 results, never through f64: every
; value below differs from what f64 arithmetic would give.
;   (1 + 2^-63) - 1 = 2^-63            (f64: 0)
;   1 + 2^-63 == 1 is false            (f64: true)
;   (double)(1 + 2^-63) = 1.0          (rounded once, to nearest even)
;   1/3 = 0x3ffd:aaaaaaaaaaaaaaab
;   (long)(long double)(2^62 + 1) = 2^62 + 1   (f64: 2^62)
;   (long double)UINT64_MAX = 0x403e:ffffffffffffffff (exact)
;   (int)-1e40 saturates to INT_MIN, (unsigned)NaN = 0
;   (double)(1/3L) and (float)(1/3L), each rounded once from f80
; CHECK: func export @f(ptr) -> i32 {
; CHECK-NOT: fadd
; CHECK-NOT: fsub
; CHECK-NOT: fdiv
; CHECK-NOT: fcmp
; CHECK-NOT: sitofp
; CHECK-NOT: uitofp
; CHECK-NOT: fptosi
; CHECK-NOT: fdemote
; CHECK: fconst.f80 x87:3fc0:8000000000000000
; CHECK: fconst.f64 1.0
; CHECK: fconst.f80 x87:3ffd:aaaaaaaaaaaaaaab
; CHECK: iconst.i64 4611686018427387905
; CHECK: fconst.f80 x87:403e:ffffffffffffffff
; CHECK: iconst.i32 -2147483648
; CHECK: iconst.i32 0
; CHECK: fconst.f64 0.3333333333333333
; CHECK: fconst.f32 0.3333333432674408
; CHECK: ret
module "t"

func export @f(ptr) -> i32 {
bb0(v0: ptr):
  v1 = fconst.f80 x87:3fff:8000000000000000
  v2 = fconst.f80 x87:3fc0:8000000000000000
  v3 = fadd.f80 v1, v2
  v4 = fsub.f80 v3, v1
  store v4, v0
  v5 = fcmp.i1 eq v3, v1
  v6 = zext.i32 v5
  store v6, v0+16
  v7 = fdemote.f64 v3
  store v7, v0+24
  v8 = fconst.f80 x87:4000:c000000000000000
  v9 = fdiv.f80 v1, v8
  store v9, v0+32
  v10 = iconst.i64 4611686018427387905
  v11 = sitofp.f80 v10
  v12 = fptosi.i64 v11
  store v12, v0+48
  v13 = iconst.i64 -1
  v14 = uitofp.f80 v13
  store v14, v0+64
  v15 = fconst.f64 -1e40
  v16 = fpromote.f80 v15
  v17 = fptosi.i32 v16
  store v17, v0+80
  v18 = fconst.f80 x87:ffff:c000000000000000
  v19 = fptoui.i32 v18
  store v19, v0+84
  v20 = fdemote.f64 v9
  store v20, v0+88
  v21 = fdemote.f32 v9
  store v21, v0+96
  ret v6
}

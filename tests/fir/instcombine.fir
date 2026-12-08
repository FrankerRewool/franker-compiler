; RUN: instcombine,dce
; CHECK: shl.i32 v0, v{{N}}
; CHECK: ushr.i32 v0, v{{N}}
; CHECK: and.i32 v0, v{{N}}
; CHECK: load.i32 v1+12
; CHECK-NOT: ptr_add
; CHECK-NOT: zext
; CHECK: condbr v{{N}}, bb1, bb2
module "t"

func export @f(i32, ptr) -> i32 {
bb0(v0: i32, v1: ptr):
  v2 = iconst.i32 8
  v3 = mul.i32 v0, v2
  v4 = udiv.i32 v0, v2
  v5 = urem.i32 v0, v2
  v6 = iconst.i64 12
  v7 = ptr_add.ptr v1, v6
  v8 = load.i32 v7
  v9 = icmp.i1 slt v0, v2
  v10 = zext.i32 v9
  v11 = iconst.i32 0
  v12 = icmp.i1 ne v10, v11
  v13 = add.i32 v3, v4
  v14 = add.i32 v13, v5
  v15 = add.i32 v14, v8
  condbr v12, bb1, bb2
bb1:
  ret v15
bb2:
  ret v0
}

; RUN: licm
; The vector forms of FIR parse, verify and print back unchanged (licm does
; nothing here: no loop): i8x16/i16x8 and a 256-bit type, widen/narrow of
; integers and floats, a lane conversion, vector compares (masks), a select
; by a mask, i16 multiplication, reduce.
; CHECK: func export @forms(
; CHECK-NEXT: bb0(v0: i32, v1: f32, v2: i8, v3: f64):
; CHECK-NEXT: v4 = splat.i32x4 v0
; CHECK-NEXT: v5 = widen.i64x2 sext lo v4
; CHECK-NEXT: v6 = widen.i64x2 zext hi v4
; CHECK-NEXT: v7 = narrow.i32x4 trunc v5, v6
; CHECK-NEXT: v8 = sitofp.f32x4 v7
; CHECK-NEXT: v9 = splat.f32x4 v1
; CHECK-NEXT: v10 = fcmp.i32x4 lt v8, v9
; CHECK-NEXT: v11 = icmp.i32x4 sgt v7, v4
; CHECK-NEXT: v12 = and.i32x4 v10, v11
; CHECK-NEXT: v13 = select.i32x4 v12, v7, v4
; CHECK-NEXT: v14 = splat.i8x16 v2
; CHECK-NEXT: v15 = widen.i16x8 sext hi v14
; CHECK-NEXT: v16 = mul.i16x8 v15, v15
; CHECK-NEXT: v17 = narrow.i8x16 trunc v16, v16
; CHECK-NEXT: v18 = splat.f64x2 v3
; CHECK-NEXT: v19 = narrow.f32x4 fdemote v18, v18
; CHECK-NEXT: v20 = widen.f64x2 fpromote hi v19
; CHECK-NEXT: v21 = widen.f64x2 sitofp lo v13
; CHECK-NEXT: v24 = sext.i64 v0
; CHECK-NEXT: v22 = splat.i64x4 v24
; CHECK-NEXT: v23 = reduce.i32 add v13
; CHECK-NEXT: ret v23
; CHECK-NEXT: }
module "t"

func export @forms(i32, f32, i8, f64) -> i32 {
bb0(v0: i32, v1: f32, v2: i8, v3: f64):
  v4 = splat.i32x4 v0
  v5 = widen.i64x2 sext lo v4
  v6 = widen.i64x2 zext hi v4
  v7 = narrow.i32x4 trunc v5, v6
  v8 = sitofp.f32x4 v7
  v9 = splat.f32x4 v1
  v10 = fcmp.i32x4 lt v8, v9
  v11 = icmp.i32x4 sgt v7, v4
  v12 = and.i32x4 v10, v11
  v13 = select.i32x4 v12, v7, v4
  v14 = splat.i8x16 v2
  v15 = widen.i16x8 sext hi v14
  v16 = mul.i16x8 v15, v15
  v17 = narrow.i8x16 trunc v16, v16
  v18 = splat.f64x2 v3
  v19 = narrow.f32x4 fdemote v18, v18
  v20 = widen.f64x2 fpromote hi v19
  v21 = widen.f64x2 sitofp lo v13
  v24 = sext.i64 v0
  v22 = splat.i64x4 v24
  v23 = reduce.i32 add v13
  ret v23
}

; RUN: sroa,mem2reg,dce
; A struct local that does not escape is split into its fields, which
; mem2reg then promotes. A slot passed to a call (escapes) and a slot
; read with another type than written (punning) stay whole.
; CHECK: func export @fields(i32, i32) -> i32 {
; CHECK-NEXT: bb0(v0: i32, v1: i32):
; CHECK-NEXT: add.i32 v0, v1
; CHECK: func export @escapes(i32) -> i32 {
; CHECK-NEXT: ss0 = stack_slot size 8
; CHECK: call @use
; CHECK: func export @punned(i64) -> i32 {
; CHECK-NEXT: ss0 = stack_slot size 8
; CHECK: load.i32
module "t"

func import @use(ptr);

func export @fields(i32, i32) -> i32 {
  ss0 = stack_slot size 8 align 4 name "p"
bb0(v0: i32, v1: i32):
  v2 = stack_addr.ptr ss0
  store v0, v2
  store v1, v2+4
  v3 = load.i32 v2
  v4 = load.i32 v2+4
  v5 = add.i32 v3, v4
  ret v5
}

func export @escapes(i32) -> i32 {
  ss0 = stack_slot size 8 align 4 name "q"
bb0(v0: i32):
  v1 = stack_addr.ptr ss0
  store v0, v1+4
  call @use(v1)
  v2 = load.i32 v1+4
  ret v2
}

func export @punned(i64) -> i32 {
  ss0 = stack_slot size 8 align 8 name "u"
bb0(v0: i64):
  v1 = stack_addr.ptr ss0
  store v0, v1
  v2 = load.i32 v1+4
  ret v2
}

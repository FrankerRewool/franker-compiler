; R7 of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: a load from a `static
; const` object at a constant offset is the constant it reads (little
; endian, sign-extended to the canonical form), also through a `ptr_add`
; by a constant. It stays a load when it is volatile, when the object is
; exported, imported, weak, thread-local or not const, when the bytes are
; (part of) a relocation, when the access leaves the object, and for a
; pointer.
; RUN: instcombine,const-fold,dce
; CHECK: func export @rotation_count
; CHECK-NOT: load
; CHECK: iconst.i8 28
; CHECK: func export @word_through_ptr_add
; CHECK-NOT: load
; CHECK: iconst.i32 3
; CHECK: func export @two_words
; CHECK-NOT: load
; CHECK: iconst.i64 17179869187
; CHECK: func export @negative_byte
; CHECK-NOT: load
; CHECK: iconst.i8 -1
; CHECK: func export @zero_table
; CHECK-NOT: load
; CHECK: iconst.i16 0
; CHECK: func export @after_the_pointer
; CHECK-NOT: load
; CHECK: iconst.i32 7
; CHECK: func export @volatile_read
; CHECK: load.i32 volatile
; CHECK: func export @in_the_pointer
; CHECK: load.i32
; CHECK: func export @exported
; CHECK: load.i32
; CHECK: func export @imported
; CHECK: load.i32
; CHECK: func export @weak_table
; CHECK: load.i32
; CHECK: func export @thread_local_table
; CHECK: load.i32
; CHECK: func export @writable
; CHECK: load.i32
; CHECK: func export @past_the_end
; CHECK: load.i32
; CHECK: func export @pointer
; CHECK: load.ptr
module "t"

global local @rhot size 5 align 1 const = [00 01 3e 1c 1b]
global local @tab size 16 align 4 const = [01 00 00 00 02 00 00 00 03 00 00 00 04 00 00 00]
global local @bytes size 2 align 1 const = [ff 80]
global local @zeros size 8 align 8 const = zero
global local @ptrs size 12 align 8 const = [00 00 00 00 00 00 00 00 07 00 00 00] reloc +0 -> @tab
global export @exp size 4 align 4 const = [05 00 00 00]
global import @ext size 4 align 4 const
global local weak @wk size 4 align 4 const = [05 00 00 00]
global local @tls size 4 align 4 thread_local const = [05 00 00 00]
global local @rw size 4 align 4 = [05 00 00 00]

func export @rotation_count() -> i8 {
bb0:
  v0 = global_addr.ptr @rhot
  v1 = load.i8 v0+3
  ret v1
}

func export @word_through_ptr_add() -> i32 {
bb0:
  v0 = global_addr.ptr @tab
  v1 = iconst.i64 4
  v2 = ptr_add.ptr v0, v1
  v3 = load.i32 v2+4
  ret v3
}

func export @two_words() -> i64 {
bb0:
  v0 = global_addr.ptr @tab
  v1 = load.i64 v0+8
  ret v1
}

func export @negative_byte() -> i8 {
bb0:
  v0 = global_addr.ptr @bytes
  v1 = load.i8 v0
  ret v1
}

func export @zero_table() -> i16 {
bb0:
  v0 = global_addr.ptr @zeros
  v1 = load.i16 v0+6
  ret v1
}

func export @after_the_pointer() -> i32 {
bb0:
  v0 = global_addr.ptr @ptrs
  v1 = load.i32 v0+8
  ret v1
}

func export @volatile_read() -> i32 {
bb0:
  v0 = global_addr.ptr @tab
  v1 = load.i32 volatile v0
  ret v1
}

func export @in_the_pointer() -> i32 {
bb0:
  v0 = global_addr.ptr @ptrs
  v1 = load.i32 v0+4
  ret v1
}

func export @exported() -> i32 {
bb0:
  v0 = global_addr.ptr @exp
  v1 = load.i32 v0
  ret v1
}

func export @imported() -> i32 {
bb0:
  v0 = global_addr.ptr @ext
  v1 = load.i32 v0
  ret v1
}

func export @weak_table() -> i32 {
bb0:
  v0 = global_addr.ptr @wk
  v1 = load.i32 v0
  ret v1
}

func export @thread_local_table() -> i32 {
bb0:
  v0 = global_addr.ptr @tls
  v1 = load.i32 v0
  ret v1
}

func export @writable() -> i32 {
bb0:
  v0 = global_addr.ptr @rw
  v1 = load.i32 v0
  ret v1
}

func export @past_the_end() -> i32 {
bb0:
  v0 = global_addr.ptr @tab
  v1 = load.i32 v0+14
  ret v1
}

func export @pointer() -> ptr {
bb0:
  v0 = global_addr.ptr @ptrs
  v1 = load.ptr v0
  ret v1
}

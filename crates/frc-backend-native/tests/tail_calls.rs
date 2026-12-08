//! Audit S2 (docs/COMPAT_AUDIT.md §44.2): franker-native ends a function
//! with `jmp callee` after its epilogue when a call's result is returned
//! unchanged, and keeps the call wherever the callee could still need the
//! caller's frame or the result needs more work. Whether the programs
//! compute the right values is checked by `tests/programs/79_tail_calls.c`
//! and `frc-fuzz`.

use frc_codegen::{Backend, CodegenOptLevel, CodegenOptions, Target};
use frc_backend_native::NativeBackend;

const DECLS: &str = "func import @g(i32, i32) -> i32;
func import @g8(i32) -> i8 sext;
func import @g8z(i32) -> i8 zext;
func import @gv(i64);
func import @g7(i64, i64, i64, i64, i64, i64, i64) -> i64;
func import @g6(i64, i64, i64, i64, i64, i64) -> i64;
func import @gd(f64, f64, f64, f64, f64, f64, f64, f64, f64) -> f64;
func import @gva(i32, ...) -> i32;
func import @keep(ptr);
func import @_setjmp(ptr) -> i32;
";

/// The assembly listing of `@f`, compiled from FIR text with the
/// declarations above.
fn listing_at(f: &str, level: CodegenOptLevel) -> String {
    let text = format!("module \"t\"\n\n{DECLS}\n{f}");
    let m = frc_ir::parser::parse_module(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(frc_ir_verifier::verify_module(&m), vec![], "{text}");
    let mut be = NativeBackend::new(Target::parse("x86_64-unknown-linux-gnu").unwrap()).unwrap();
    let (_, stats) = be.compile_module(&m, &CodegenOptions { pic: true, verify: true, want_asm: true, opt_level: level, ..Default::default() }).unwrap();
    stats.asm.expect("listing")
}

fn listing(f: &str) -> String {
    listing_at(f, CodegenOptLevel::Speed)
}

/// The instructions of the listing, trimmed (labels and comments left out).
fn insts(l: &str) -> Vec<String> {
    l.lines().filter(|x| x.starts_with("    ") && !x.trim_start().starts_with(';')).map(|x| x.trim().to_string()).collect()
}

fn count(l: &str, mnemonic: &str) -> usize {
    insts(l).iter().filter(|i| i.split_whitespace().next() == Some(mnemonic)).count()
}

/// A tail call: no `call`, no `ret`, and the function ends with the jump.
fn is_tail_call(l: &str, jump: &str) -> bool {
    let i = insts(l);
    count(l, "call") == 0 && count(l, "ret") == 0 && i.last().map(String::as_str) == Some(jump)
}

#[test]
fn a_returned_result_is_a_jump() {
    let l = listing("func export @f(i32) -> i32 {\nbb0(v0: i32):\n  v1 = iconst.i32 1\n  v2 = add.i32 v0, v1\n  v3 = call.i32 @g(v2, v0)\n  ret v3\n}\n");
    assert!(is_tail_call(&l, "jmp g"), "{l}");
    // Its only call is a tail call, so it has no frame at all (audit S1b,
    // `tests/frameless.rs`): the arguments, then the jump.
    assert_eq!((count(&l, "push"), count(&l, "pop")), (0, 0), "{l}");
}

#[test]
fn nothing_returned() {
    // A `void` function calling a `void` function, and one dropping the
    // callee's result.
    let l = listing("func export @f(i64) {\nbb0(v0: i64):\n  call @gv(v0)\n  ret\n}\n");
    assert!(is_tail_call(&l, "jmp gv"), "{l}");
    let l = listing("func export @f(i32) {\nbb0(v0: i32):\n  v1 = call.i32 @g(v0, v0)\n  ret\n}\n");
    assert!(is_tail_call(&l, "jmp g"), "{l}");
}

#[test]
fn through_an_empty_return_block() {
    let l = listing(
        "func export @f(i32) -> i32 {\nbb0(v0: i32):\n  v1 = iconst.i32 0\n  v2 = icmp.i1 slt v0, v1\n  condbr v2, bb1, bb2\nbb1:\n  v3 = call.i32 @g(v0, v1)\n  br bb3(v3)\nbb2:\n  br bb3(v1)\nbb3(v4: i32):\n  ret v4\n}\n",
    );
    assert_eq!(count(&l, "call"), 0, "{l}");
    assert!(insts(&l).iter().any(|i| i == "jmp g"), "{l}");
    assert_eq!(count(&l, "ret"), 1, "{l}");
}

#[test]
fn indirect_and_variadic_callees() {
    let l = listing("func export @f(ptr, i32) -> i32 {\n  sig0 = (i32, i32) -> i32\nbb0(v0: ptr, v1: i32):\n  v2 = call_indirect.i32 sig0, v0(v1, v1)\n  ret v2\n}\n");
    assert!(is_tail_call(&l, "jmp r11"), "{l}");
    // `al`: the number of vector registers, as for a call.
    let l = listing("func export @f(i32) -> i32 {\nbb0(v0: i32):\n  v1 = call.i32 @gva(v0, v0)\n  ret v1\n}\n");
    assert!(is_tail_call(&l, "jmp gva"), "{l}");
    assert!(insts(&l).iter().any(|i| i == "mov eax, 0" || i == "xor eax, eax"), "{l}");
}

#[test]
fn callee_saved_registers_are_restored_before_the_jump() {
    // v1 lives across the first call (a callee-saved register).
    let l = listing("func export @f(i32) -> i32 {\nbb0(v0: i32):\n  v1 = call.i32 @g(v0, v0)\n  v2 = call.i32 @g(v1, v0)\n  v3 = add.i32 v1, v2\n  v4 = call.i32 @g(v3, v1)\n  ret v4\n}\n");
    // The first two calls stay calls.
    assert_eq!((count(&l, "call"), count(&l, "ret")), (2, 0), "{l}");
    let i = insts(&l);
    assert_eq!(i.last().map(String::as_str), Some("jmp g"), "{l}");
    let pushed: Vec<&String> = i.iter().filter(|x| x.starts_with("push ") && *x != "push rbp").collect();
    assert!(!pushed.is_empty(), "{l}");
    let jump = i.len() - 1;
    // The frame is gone before the jump.
    assert_eq!(i[jump - 1], "pop rbp", "{l}");
    for p in pushed {
        let r = &p[5..];
        let pop = i.iter().rposition(|x| *x == format!("pop {r}")).unwrap_or_else(|| panic!("{r} not restored\n{l}"));
        assert!(pop < jump, "{l}");
    }
}

/// Five values live across calls: five callee-saved registers, an epilogue
/// of 11 bytes.
const LIVE: &str = "bb0(v0: i32):\n  v1 = call.i32 @g(v0, v0)\n  v2 = call.i32 @g(v1, v0)\n  v3 = call.i32 @g(v2, v1)\n  v4 = call.i32 @g(v3, v2)\n  v5 = call.i32 @g(v4, v3)\n  v6 = add.i32 v1, v2\n  v7 = add.i32 v3, v4\n  v8 = add.i32 v6, v5\n";

#[test]
fn a_long_shared_epilogue_keeps_the_calls() {
    // Two returns: a tail call would repeat the 11-byte epilogue where a
    // 2-byte jump to the shared one is (audit S1a).
    let two = format!("func export @f(i32) -> i32 {{\n{LIVE}  v9 = icmp.i1 slt v7, v8\n  condbr v9, bb1, bb2\nbb1:\n  v10 = call.i32 @g(v8, v1)\n  ret v10\nbb2:\n  v11 = call.i32 @g(v7, v5)\n  ret v11\n}}\n");
    let l = listing(&two);
    assert!(count(&l, "push") >= 4, "{l}");
    assert_eq!((count(&l, "call"), count(&l, "ret")), (7, 1), "{l}");
    // One return: the jump replaces the call and the `ret`.
    let one = format!("func export @f(i32) -> i32 {{\n{LIVE}  v9 = add.i32 v7, v8\n  v10 = call.i32 @g(v9, v1)\n  ret v10\n}}\n");
    let l = listing(&one);
    assert!(count(&l, "push") >= 4, "{l}");
    assert_eq!((count(&l, "call"), count(&l, "ret")), (5, 0), "{l}");
    assert_eq!(insts(&l).last().map(String::as_str), Some("jmp g"), "{l}");
}

#[test]
fn a_slot_used_only_here_allows_it() {
    let l = listing(
        "func export @f(i32) -> i32 {\n  ss0 = stack_slot size 4 align 4\nbb0(v0: i32):\n  v1 = stack_addr.ptr ss0\n  store volatile v0, v1\n  v2 = load.i32 v1+0\n  v3 = call.i32 @g(v2, v0)\n  ret v3\n}\n",
    );
    assert!(is_tail_call(&l, "jmp g"), "{l}");
}

#[test]
fn an_escaped_slot_keeps_the_call() {
    // The address is the argument; kept by another call before; stored.
    let passed = "func export @f(i32) -> i32 {\n  ss0 = stack_slot size 4 align 4\nbb0(v0: i32):\n  v1 = stack_addr.ptr ss0\n  store v0, v1\n  call @keep(v1)\n  v2 = call.i32 @g(v0, v0)\n  ret v2\n}\n";
    let offset = "func export @f(i32) -> i32 {\n  ss0 = stack_slot size 16 align 4\nbb0(v0: i32):\n  v1 = stack_addr.ptr ss0\n  v2 = iconst.i64 8\n  v3 = ptr_add.ptr v1, v2\n  call @keep(v3)\n  v4 = call.i32 @g(v0, v0)\n  ret v4\n}\n";
    let stored = "func export @f(ptr, i32) -> i32 {\n  ss0 = stack_slot size 4 align 4\nbb0(v0: ptr, v1: i32):\n  v2 = stack_addr.ptr ss0\n  store v2, v0\n  v3 = call.i32 @g(v1, v1)\n  ret v3\n}\n";
    for f in [passed, offset, stored] {
        let l = listing(f);
        assert_eq!(count(&l, "call"), 2 - usize::from(f == stored), "{l}");
        assert!(count(&l, "ret") >= 1, "{l}");
        assert!(!insts(&l).iter().any(|i| i == "jmp g"), "{l}");
    }
}

#[test]
fn stack_arguments_keep_the_call() {
    let args7 = "func export @f(i64) -> i64 {\nbb0(v0: i64):\n  v1 = call.i64 @g7(v0, v0, v0, v0, v0, v0, v0)\n  ret v1\n}\n";
    let l = listing(args7);
    assert_eq!((count(&l, "call"), count(&l, "ret")), (1, 1), "{l}");
    // Six integer arguments are all in registers; a ninth `double` is not.
    let args6 = "func export @f(i64) -> i64 {\nbb0(v0: i64):\n  v1 = call.i64 @g6(v0, v0, v0, v0, v0, v0)\n  ret v1\n}\n";
    assert!(is_tail_call(&listing(args6), "jmp g6"));
    let args9 = "func export @f(f64) -> f64 {\nbb0(v0: f64):\n  v1 = call.f64 @gd(v0, v0, v0, v0, v0, v0, v0, v0, v0)\n  ret v1\n}\n";
    let l = listing(args9);
    assert_eq!((count(&l, "call"), count(&l, "ret")), (1, 1), "{l}");
}

#[test]
fn a_converted_result_keeps_the_call() {
    // Sign-extended to the function's `i64`.
    let l = listing("func export @f(i32) -> i64 {\nbb0(v0: i32):\n  v1 = call.i32 @g(v0, v0)\n  v2 = sext.i64 v1\n  ret v2\n}\n");
    assert_eq!((count(&l, "call"), count(&l, "ret")), (1, 1), "{l}");
    // The same `i8` with another extension promised to the caller.
    let l = listing("func export @f(i32) -> i8 zext {\nbb0(v0: i32):\n  v1 = call.i8 @g8(v0)\n  ret v1\n}\n");
    assert_eq!((count(&l, "call"), count(&l, "ret")), (1, 1), "{l}");
    // The same extension: a tail call.
    let l = listing("func export @f(i32) -> i8 zext {\nbb0(v0: i32):\n  v1 = call.i8 @g8z(v0)\n  ret v1\n}\n");
    assert!(is_tail_call(&l, "jmp g8z"), "{l}");
}

#[test]
fn alloca_va_start_and_setjmp_keep_the_call() {
    let alloca = "func export @f(i64) -> i32 {\nbb0(v0: i64):\n  v1 = alloca.ptr v0, 16\n  v2 = iconst.i32 7\n  store v2, v1\n  v3 = load.i32 v1+0\n  v4 = call.i32 @g(v3, v3)\n  ret v4\n}\n";
    let va = "func export @f(i32, ...) -> i32 {\n  ss0 = stack_slot size 24 align 8\nbb0(v0: i32):\n  v1 = stack_addr.ptr ss0\n  va_start v1\n  v2 = call.i32 @g(v0, v0)\n  ret v2\n}\n";
    let setjmp = "func export @f(ptr, i32) -> i32 {\nbb0(v0: ptr, v1: i32):\n  v2 = call.i32 @_setjmp(v0)\n  v3 = call.i32 @g(v2, v1)\n  ret v3\n}\n";
    for f in [alloca, va, setjmp] {
        let l = listing(f);
        assert!(count(&l, "call") >= 1 && count(&l, "ret") == 1 && !insts(&l).iter().any(|i| i == "jmp g"), "{l}");
    }
}

#[test]
fn not_at_o0() {
    let l = listing_at("func export @f(i32) -> i32 {\nbb0(v0: i32):\n  v1 = call.i32 @g(v0, v0)\n  ret v1\n}\n", CodegenOptLevel::None);
    assert_eq!((count(&l, "call"), count(&l, "ret")), (1, 1), "{l}");
}

//! Audit S1b (docs/COMPAT_AUDIT.md §44.3): franker-native gives a function
//! no frame (`push rbp; mov rbp, rsp`) when nothing needs one: no stack slot
//! or spill slot, no callee-saved register, no call but tail calls, no
//! incoming stack argument, nothing that reads the frame pointer. Unwinding
//! through such functions at every instruction is checked by
//! `tests/programs/23_unwind.c`, the values by every other program.

use frc_codegen::{Backend, CodegenOptLevel, CodegenOptions, Target};
use frc_backend_native::NativeBackend;

const DECLS: &str = "global export @tls size 4 align 4 thread_local = zero
func import @g(i32, i32) -> i32;
func import @h(i32) -> i32;
";

/// The assembly listing of `@f`, compiled from FIR text with the
/// declarations above.
fn listing_at(f: &str, level: CodegenOptLevel) -> String {
    let text = format!("module \"t\"\n{DECLS}\n{f}");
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

/// No frame: nothing pushed or popped, rbp and rsp never named.
fn frameless(l: &str) -> bool {
    count(l, "push") == 0 && count(l, "pop") == 0 && count(l, "leave") == 0 && !insts(l).iter().any(|i| i.contains("rbp") || i.contains("rsp"))
}

fn framed(l: &str) -> bool {
    insts(l).first().map(String::as_str) == Some("push rbp")
}

#[test]
fn a_leaf_has_no_frame() {
    // The `get_b` probe: a field of a struct.
    let l = listing("func export @f(ptr) -> i32 {\nbb0(v0: ptr):\n  v1 = load.i32 v0+4\n  ret v1\n}\n");
    // (The load goes to another register and then to rax: rax is not
    // allocated, audit R4c.)
    assert!(frameless(&l), "{l}");
    assert_eq!(insts(&l).last().map(String::as_str), Some("ret"), "{l}");
}

#[test]
fn every_return_is_a_ret() {
    // The `check` probe: three returns, each a bare `ret` (1 byte: no
    // shared epilogue).
    let l = listing(
        "func export @f(i32, i32) -> i32 {\nbb0(v0: i32, v1: i32):\n  v2 = iconst.i32 0\n  v3 = icmp.i1 slt v0, v2\n  condbr v3, bb1, bb2\nbb1:\n  v4 = iconst.i32 -1\n  ret v4\nbb2:\n  v5 = icmp.i1 sgt v0, v1\n  condbr v5, bb3, bb4\nbb3:\n  v6 = iconst.i32 1\n  ret v6\nbb4:\n  ret v2\n}\n",
    );
    assert!(frameless(&l), "{l}");
    assert_eq!(count(&l, "ret"), 3, "{l}");
}

#[test]
fn a_function_whose_calls_are_tail_calls_has_no_frame() {
    // The `wrapper` probe, and a choice between two callees and a value.
    let l = listing("func export @f(i32) -> i32 {\nbb0(v0: i32):\n  v1 = iconst.i32 1\n  v2 = add.i32 v0, v1\n  v3 = call.i32 @g(v2, v0)\n  ret v3\n}\n");
    assert!(frameless(&l), "{l}");
    assert_eq!(insts(&l).last().map(String::as_str), Some("jmp g"), "{l}");
    let l = listing(
        "func export @f(i32) -> i32 {\nbb0(v0: i32):\n  v1 = iconst.i32 0\n  v2 = icmp.i1 slt v0, v1\n  condbr v2, bb1, bb2\nbb1:\n  v3 = call.i32 @g(v0, v1)\n  ret v3\nbb2:\n  v4 = icmp.i1 eq v0, v1\n  condbr v4, bb3, bb4\nbb3:\n  ret v1\nbb4:\n  v5 = call.i32 @h(v0)\n  ret v5\n}\n",
    );
    assert!(frameless(&l), "{l}");
    assert_eq!((count(&l, "call"), count(&l, "ret")), (0, 1), "{l}");
    assert!(insts(&l).iter().any(|i| i == "jmp g") && insts(&l).iter().any(|i| i == "jmp h"), "{l}");
}

#[test]
fn an_inline_block_copy_needs_no_frame() {
    // 16 bytes are copied with moves; 256 bytes call `memcpy` (below).
    let l = listing("func export @f(ptr, ptr) {\nbb0(v0: ptr, v1: ptr):\n  memcpy v0, v1, 16\n  ret\n}\n");
    assert!(frameless(&l), "{l}");
}

/// `n` values loaded and all live at once, then added: more than the
/// allocatable registers when `n` is 14 (callee-saved registers and spill
/// slots).
fn pressure(n: usize) -> String {
    let mut s = String::from("func export @f(ptr) -> i64 {\nbb0(v0: ptr):\n");
    for k in 1..=n {
        s += &format!("  v{k} = load.i64 v0+{}\n", 8 * k);
    }
    s += &format!("  v{} = add.i64 v1, v2\n", n + 1);
    for k in 3..=n {
        s += &format!("  v{} = add.i64 v{}, v{k}\n", n + k - 1, n + k - 2);
    }
    s += &format!("  ret v{}\n}}\n", 2 * n - 1);
    s
}

#[test]
fn what_needs_a_frame() {
    let cases = [
        // A call that is not a tail call (rsp must be 16-byte aligned there).
        ("call", "func export @f(i32) -> i32 {\nbb0(v0: i32):\n  v1 = call.i32 @g(v0, v0)\n  v2 = add.i32 v1, v0\n  ret v2\n}\n".to_string()),
        // A library call: `memcpy` of 256 bytes.
        ("memcpy", "func export @f(ptr, ptr) {\nbb0(v0: ptr, v1: ptr):\n  memcpy v0, v1, 256\n  ret\n}\n".to_string()),
        // A stack slot.
        ("slot", "func export @f(i32) -> i32 {\n  ss0 = stack_slot size 4 align 4\nbb0(v0: i32):\n  v1 = stack_addr.ptr ss0\n  store volatile v0, v1\n  v2 = load.i32 v1+0\n  ret v2\n}\n".to_string()),
        // Callee-saved registers and spill slots.
        ("pressure", pressure(14)),
        // The seventh integer argument is on the stack.
        ("stack argument", "func export @f(i64, i64, i64, i64, i64, i64, i64) -> i64 {\nbb0(v0: i64, v1: i64, v2: i64, v3: i64, v4: i64, v5: i64, v6: i64):\n  ret v6\n}\n".to_string()),
        // The frame pointer and the return address above it.
        ("frame_addr", "func export @f() -> ptr {\nbb0:\n  v0 = frame_addr.ptr\n  ret v0\n}\n".to_string()),
        ("return_addr", "func export @f() -> ptr {\nbb0:\n  v0 = return_addr.ptr\n  ret v0\n}\n".to_string()),
        // `alloca` moves rsp.
        ("alloca", "func export @f(i64) -> i32 {\nbb0(v0: i64):\n  v1 = alloca.ptr v0, 16\n  v2 = iconst.i32 7\n  store volatile v2, v1\n  v3 = load.i32 v1+0\n  ret v3\n}\n".to_string()),
        // A thread-local variable: `__tls_get_addr` is called.
        ("tls", "func export @f() -> i32 {\nbb0:\n  v0 = global_addr.ptr @tls\n  v1 = load.i32 v0+0\n  ret v1\n}\n".to_string()),
        // `long double` values live in the frame.
        ("f80", "func export @f(ptr) {\nbb0(v0: ptr):\n  v1 = load.f80 v0+0\n  v2 = fadd.f80 v1, v1\n  store v2, v0\n  ret\n}\n".to_string()),
    ];
    for (what, f) in cases {
        let l = listing(&f);
        assert!(framed(&l), "{what}: {l}");
    }
}

#[test]
fn not_at_o0() {
    let l = listing_at("func export @f(ptr) -> i32 {\nbb0(v0: ptr):\n  v1 = load.i32 v0+4\n  ret v1\n}\n", CodegenOptLevel::None);
    assert!(framed(&l), "{l}");
}

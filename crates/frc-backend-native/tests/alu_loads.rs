//! Audit R5 (docs/COMPAT_AUDIT.md §45.1): a load whose only use is the
//! integer operation or compare right after it is that instruction's memory
//! operand.

use frc_backend_native::NativeBackend;
use frc_codegen::{Backend, CodegenOptLevel, CodegenOptions, Target};

fn listing(f: &str) -> String {
    let text = format!("module \"t\"\n\n{f}");
    let m = frc_ir::parser::parse_module(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(frc_ir_verifier::verify_module(&m), vec![], "{text}");
    let mut be = NativeBackend::new(Target::parse("x86_64-unknown-linux-gnu").unwrap()).unwrap();
    let (_, stats) = be.compile_module(&m, &CodegenOptions { pic: true, verify: true, want_asm: true, opt_level: CodegenOptLevel::Speed, ..Default::default() }).unwrap();
    stats.asm.expect("listing")
}

/// The instructions of the listing, trimmed and in lower case.
fn insts(l: &str) -> Vec<String> {
    l.lines().filter(|x| x.starts_with("    ")).map(|x| x.trim().to_lowercase()).collect()
}

fn has(l: &str, want: &str) -> bool {
    insts(l).iter().any(|i| i == want)
}

fn loads(l: &str) -> usize {
    insts(l).iter().filter(|i| (i.starts_with("mov ") || i.starts_with("movzx ")) && i.contains(", ") && i.split(", ").nth(1).is_some_and(|src| src.contains("ptr ["))).count()
}

#[test]
fn an_xor_chain_reads_memory() {
    // The `xor5` probe: a[0] ^ a[5] ^ a[10].
    let l = listing("func export @f(ptr) -> i64 {\nbb0(v0: ptr):\n  v1 = load.i64 v0+0\n  v2 = load.i64 v0+40\n  v3 = xor.i64 v1, v2\n  v4 = load.i64 v0+80\n  v5 = xor.i64 v3, v4\n  ret v5\n}\n");
    assert!(insts(&l).iter().any(|i| i.starts_with("xor") && i.ends_with("qword ptr [rdi+40]")), "{l}");
    assert!(insts(&l).iter().any(|i| i.starts_with("xor") && i.ends_with("qword ptr [rdi+80]")), "{l}");
    assert_eq!(loads(&l), 1, "{l}");
}

#[test]
fn a_commutative_operation_takes_the_load_second() {
    // The load is the first operand: `add` is swapped.
    let l = listing("func export @f(ptr, i32) -> i32 {\nbb0(v0: ptr, v1: i32):\n  v2 = load.i32 v0+4\n  v3 = add.i32 v2, v1\n  ret v3\n}\n");
    assert!(insts(&l).iter().any(|i| i.starts_with("add") && i.ends_with("dword ptr [rdi+4]")), "{l}");
    assert_eq!(loads(&l), 0, "{l}");
}

#[test]
fn a_compare_with_a_constant_reads_memory() {
    let l = listing("func export @f(ptr) -> i32 {\nbb0(v0: ptr):\n  v1 = load.i32 v0+8\n  v2 = iconst.i32 0\n  v3 = icmp.i1 eq v1, v2\n  condbr v3, bb1, bb2\nbb1:\n  v4 = iconst.i32 1\n  ret v4\nbb2:\n  v5 = iconst.i32 2\n  ret v5\n}\n");
    assert!(has(&l, "cmp dword ptr [rdi+8], 0"), "{l}");
    assert_eq!(loads(&l), 0, "{l}");
    // A byte.
    let l = listing("func export @f(ptr) -> i32 {\nbb0(v0: ptr):\n  v1 = load.i8 v0+1\n  v2 = iconst.i8 7\n  v3 = icmp.i1 ugt v1, v2\n  condbr v3, bb1, bb2\nbb1:\n  v4 = iconst.i32 1\n  ret v4\nbb2:\n  v5 = iconst.i32 2\n  ret v5\n}\n");
    assert!(has(&l, "cmp byte ptr [rdi+1], 7"), "{l}");
}

#[test]
fn a_compare_with_a_register_reads_memory_either_way() {
    let l = listing("func export @f(ptr, i64) -> i32 {\nbb0(v0: ptr, v1: i64):\n  v2 = load.i64 v0+16\n  v3 = icmp.i1 ult v1, v2\n  condbr v3, bb1, bb2\nbb1:\n  v4 = iconst.i32 1\n  ret v4\nbb2:\n  v5 = iconst.i32 2\n  ret v5\n}\n");
    assert!(has(&l, "cmp rsi, qword ptr [rdi+16]"), "{l}");
    // The load first: `cmp [m], r`, with the same condition.
    let l = listing("func export @f(ptr, i64) -> i32 {\nbb0(v0: ptr, v1: i64):\n  v2 = load.i64 v0+16\n  v3 = icmp.i1 ult v2, v1\n  condbr v3, bb1, bb2\nbb1:\n  v4 = iconst.i32 1\n  ret v4\nbb2:\n  v5 = iconst.i32 2\n  ret v5\n}\n");
    assert!(has(&l, "cmp qword ptr [rdi+16], rsi"), "{l}");
    assert!(has(&l, "jae .l0_2"), "{l}");
    assert_eq!(loads(&l), 0, "{l}");
}

#[test]
fn what_keeps_its_load() {
    let one = |body: &str| listing(&format!("func export @f(ptr, ptr, i64) -> i64 {{\nbb0(v0: ptr, v1: ptr, v2: i64):\n{body}}}\n"));
    // A volatile load keeps its own `mov`.
    let l = one("  v3 = load.i64 volatile v0+0\n  v4 = add.i64 v2, v3\n  ret v4\n");
    assert_eq!(loads(&l), 1, "{l}");
    // A store between the load and its use (it may write the loaded
    // memory): the load stays before the store.
    let l = one("  v3 = load.i64 v0+0\n  v4 = iconst.i64 9\n  store v4, v1+0\n  v5 = add.i64 v2, v3\n  ret v5\n");
    let i = insts(&l);
    let ld = i.iter().position(|x| x.starts_with("mov") && x.ends_with("qword ptr [rdi]")).unwrap_or_else(|| panic!("{l}"));
    let st = i.iter().position(|x| x.starts_with("mov qword ptr [rsi]")).unwrap_or_else(|| panic!("{l}"));
    assert!(ld < st, "{l}");
    // Used twice.
    let l = one("  v3 = load.i64 v0+0\n  v4 = add.i64 v2, v3\n  v5 = mul.i64 v4, v3\n  ret v5\n");
    assert_eq!(loads(&l), 1, "{l}");
    // The first operand of a subtract.
    let l = one("  v3 = load.i64 v0+0\n  v4 = sub.i64 v3, v2\n  ret v4\n");
    assert_eq!(loads(&l), 1, "{l}");
    // A narrow operation (done in 32 bits).
    let l = listing("func export @f(ptr, i16) -> i16 {\nbb0(v0: ptr, v1: i16):\n  v2 = load.i16 v0+0\n  v3 = add.i16 v1, v2\n  ret v3\n}\n");
    assert!(!insts(&l).iter().any(|i| i.starts_with("add") && i.contains("ptr [")), "{l}");
}

/// A compare right after the load that does not read it: the load is not
/// fused (it is used further on). OpenSSL's `cms_rek_cb` had this shape:
/// the load is the address of a load in another block.
#[test]
fn a_compare_of_other_values_keeps_the_load() {
    let l = listing("func export @f(i32, ptr) -> i32 {\nbb0(v0: i32, v1: ptr):\n  v2 = load.ptr v1+0\n  v3 = iconst.i32 3\n  v4 = icmp.i1 eq v0, v3\n  condbr v4, bb1, bb2\nbb1:\n  v5 = load.i32 v2+16\n  ret v5\nbb2:\n  v6 = iconst.i32 1\n  ret v6\n}\n");
    assert_eq!(loads(&l), 2, "{l}");
}

/// The same, with the load used by an addition after a store to the loaded
/// memory: the load stays before the store (fused, the addition would read
/// the stored value: wrong code, not a compile error). The compare feeds a
/// `select`, so it stays after the load (one that feeds a branch moves to
/// the branch, `compares.rs`).
#[test]
fn a_compare_of_other_values_keeps_the_load_before_a_store() {
    let l = listing("func export @f(ptr, i64, i64) -> i64 {\nbb0(v0: ptr, v1: i64, v2: i64):\n  v3 = load.i64 v0+0\n  v4 = icmp.i1 ult v1, v2\n  v5 = select.i64 v4, v1, v2\n  v6 = iconst.i64 7\n  store v6, v0+0\n  v7 = add.i64 v5, v3\n  ret v7\n}\n");
    let i = insts(&l);
    let ld = i.iter().position(|x| x.starts_with("mov") && x.ends_with("qword ptr [rdi]")).unwrap_or_else(|| panic!("{l}"));
    let st = i.iter().position(|x| x.starts_with("mov qword ptr [rdi]")).unwrap_or_else(|| panic!("{l}"));
    assert!(ld < st, "{l}");
    assert!(!i.iter().any(|x| x.starts_with("add") && x.contains("ptr [")), "{l}");
}

#[test]
fn a_spilled_address_still_works() {
    // Sixteen pointers live at once: some are spilled, and the loads through
    // them are still fused (the address goes through a scratch register).
    let mut body = String::new();
    for k in 0..16 {
        body.push_str(&format!("  v{} = load.ptr v0+{}\n", 10 + k, 8 * k));
    }
    let mut acc = "v1".to_string();
    for k in 0..16 {
        body.push_str(&format!("  v{} = load.i64 v{}+0\n  v{} = add.i64 {acc}, v{}\n", 30 + k, 10 + k, 50 + k, 30 + k));
        acc = format!("v{}", 50 + k);
    }
    let l = listing(&format!("func export @f(ptr, i64) -> i64 {{\nbb0(v0: ptr, v1: i64):\n{body}  ret {acc}\n}}\n"));
    assert!(insts(&l).iter().filter(|i| i.starts_with("add") && i.contains("qword ptr [")).count() >= 8, "{l}");
}

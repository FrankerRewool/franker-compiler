//! Audit S4 (docs/COMPAT_AUDIT.md §44.4): the allocator takes `rdx` and
//! `rcx` before `r8`–`r10`, which need a REX prefix even in 32-bit
//! instructions; `rcx` and `rdx` still go to the values that shifts,
//! divisions and wide multiplications need there.

use frc_codegen::{Backend, CodegenOptLevel, CodegenOptions, Target};
use frc_backend_native::NativeBackend;

fn listing(f: &str) -> String {
    let text = format!("module \"t\"\n\n{f}");
    let m = frc_ir::parser::parse_module(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(frc_ir_verifier::verify_module(&m), vec![], "{text}");
    let mut be = NativeBackend::new(Target::parse("x86_64-unknown-linux-gnu").unwrap()).unwrap();
    let (_, stats) = be.compile_module(&m, &CodegenOptions { pic: true, verify: true, want_asm: true, opt_level: CodegenOptLevel::Speed, ..Default::default() }).unwrap();
    stats.asm.expect("listing")
}

/// The registers the listing names (any size), as words.
fn names(l: &str, regs: &[&str]) -> usize {
    l.lines().filter(|x| x.starts_with("    ")).flat_map(|x| x.split(|c: char| !c.is_ascii_alphanumeric())).filter(|w| regs.contains(w)).count()
}

const R8_R10: &[&str] = &["r8", "r8d", "r8w", "r8b", "r9", "r9d", "r9w", "r9b", "r10", "r10d", "r10w", "r10b"];

#[test]
fn three_live_values_need_no_rex_register() {
    // The pointer arrives in rdi; three loaded values are live at once.
    let l = listing("func export @f(ptr) -> i32 {\nbb0(v0: ptr):\n  v1 = load.i32 v0+0\n  v2 = load.i32 v0+4\n  v3 = load.i32 v0+8\n  v4 = add.i32 v1, v2\n  v5 = mul.i32 v4, v3\n  v6 = add.i32 v5, v1\n  ret v6\n}\n");
    assert_eq!(names(&l, R8_R10), 0, "{l}");
    assert!(names(&l, &["edx", "ecx", "rdx", "rcx"]) > 0, "{l}");
}

#[test]
fn a_shift_count_still_gets_rcx() {
    // Values live across a variable shift stay out of rcx; the count is
    // put there.
    let l = listing("func export @f(i32, i32, i32) -> i32 {\nbb0(v0: i32, v1: i32, v2: i32):\n  v3 = add.i32 v0, v2\n  v4 = shl.i32 v0, v1\n  v5 = add.i32 v4, v3\n  ret v5\n}\n");
    assert!(l.lines().any(|x| x.trim_start().starts_with("shl") && x.trim_end().ends_with(", cl")), "{l}");
}

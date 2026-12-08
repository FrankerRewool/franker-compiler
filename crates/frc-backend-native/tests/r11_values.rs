//! Audit R4c (docs/COMPAT_AUDIT.md §45.3): `r11`, the emitter's scratch
//! register, also holds values where the emitted code leaves it alone.
//! (What must keep a value out of `r11` is checked by running
//! `tests/programs/82_r11_values.c`.)

use frc_backend_native::NativeBackend;
use frc_codegen::{Backend, CodegenOptLevel, CodegenOptions, Target};

fn listing(f: &str) -> String {
    let text = format!("module \"t\"

{f}");
    let m = frc_ir::parser::parse_module(&text).unwrap_or_else(|e| panic!("{e}
{text}"));
    assert_eq!(frc_ir_verifier::verify_module(&m), vec![], "{text}");
    let mut be = NativeBackend::new(Target::parse("x86_64-unknown-linux-gnu").unwrap()).unwrap();
    let (_, stats) = be.compile_module(&m, &CodegenOptions { pic: true, verify: true, want_asm: true, opt_level: CodegenOptLevel::Speed, ..Default::default() }).unwrap();
    stats.asm.expect("listing")
}

/// The instructions of the listing, trimmed and in lower case.
fn insts(l: &str) -> Vec<String> {
    l.lines().filter(|x| x.starts_with("    ")).map(|x| x.trim().to_lowercase()).collect()
}

#[test]
fn thirteen_live_values_need_no_spill() {
    // Twelve loads from one pointer, then all of them xored: thirteen
    // values live at the last load, one more than the allocatable
    // registers other than r11.
    let l = listing("func export @f(ptr) -> i64 {
bb0(v0: ptr):
  v1 = load.i64 v0+0
  v2 = load.i64 v0+8
  v3 = load.i64 v0+16
  v4 = load.i64 v0+24
  v5 = load.i64 v0+32
  v6 = load.i64 v0+40
  v7 = load.i64 v0+48
  v8 = load.i64 v0+56
  v9 = load.i64 v0+64
  v10 = load.i64 v0+72
  v11 = load.i64 v0+80
  v12 = load.i64 v0+88
  v13 = xor.i64 v1, v2
  v14 = xor.i64 v13, v3
  v15 = xor.i64 v14, v4
  v16 = xor.i64 v15, v5
  v17 = xor.i64 v16, v6
  v18 = xor.i64 v17, v7
  v19 = xor.i64 v18, v8
  v20 = xor.i64 v19, v9
  v21 = xor.i64 v20, v10
  v22 = xor.i64 v21, v11
  v23 = xor.i64 v22, v12
  ret v23
}
");
    let i = insts(&l);
    assert!(!i.iter().any(|x| x.contains("ptr [rbp") || x.contains("ptr [rsp")), "{l}");
    // A load whose result is in r11 loads it there, not through rax.
    assert!(i.iter().any(|x| x.starts_with("mov r11, qword ptr [rdi")), "{l}");
    assert!(!i.iter().any(|x| x == "mov r11, rax"), "{l}");
}

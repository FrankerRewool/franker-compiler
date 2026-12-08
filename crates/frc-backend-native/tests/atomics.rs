//! G9 (docs/COMPAT_AUDIT.md): the x86-64 code franker-native emits for the
//! FIR atomic instructions, by memory order. x86-64 is TSO, so only a
//! sequentially consistent store (`xchg`) and a sequentially consistent
//! fence (`mfence`) need more than a plain access; read-modify-writes are
//! `lock`-prefixed whatever the order.

use frc_codegen::{Backend, CodegenOptions, Target};
use frc_backend_native::NativeBackend;

/// The assembly listing of one function compiled from FIR text.
fn listing(body: &str, params: &str, ret: &str) -> String {
    let text = format!("module \"t\"\n\nfunc export @f({params}){ret} {{\n{body}}}\n");
    let m = frc_ir::parser::parse_module(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(frc_ir_verifier::verify_module(&m), vec![], "{text}");
    let mut be = NativeBackend::new(Target::parse("x86_64-unknown-linux-gnu").unwrap()).unwrap();
    let (_, stats) = be.compile_module(&m, &CodegenOptions { pic: true, verify: true, want_asm: true, ..Default::default() }).unwrap();
    stats.asm.expect("listing")
}

#[test]
fn loads_and_stores_by_order() {
    for (order, store, fence) in [("relaxed", "mov ", false), ("release", "mov ", false), ("seq_cst", "xchg ", false)] {
        let l = listing(&format!("bb0(v0: ptr, v1: i32):\n  atomic_store {order} v1, v0\n  ret\n"), "ptr, i32", "");
        assert!(l.contains(&format!("{store}DWORD PTR [")), "{order}: {l}");
        assert_eq!(l.contains("mfence"), fence, "{order}: {l}");
        assert!(!l.contains("lock"), "{order}: {l}");
    }
    for order in ["relaxed", "acquire", "seq_cst"] {
        let l = listing(&format!("bb0(v0: ptr):\n  v1 = atomic_load.i64 {order} v0\n  ret v1\n"), "ptr", " -> i64");
        assert!(l.contains("mov ") && l.contains("QWORD PTR ["), "{order}: {l}");
        assert!(!l.contains("lock") && !l.contains("mfence") && !l.contains("xchg"), "{order}: {l}");
    }
    // Narrow loads are zero-extended.
    let l = listing("bb0(v0: ptr):\n  v1 = atomic_load.i8 seq_cst v0\n  v2 = zext.i32 v1\n  ret v2\n", "ptr", " -> i32");
    assert!(l.contains("movzx"), "{l}");
}

#[test]
fn fences() {
    let l = listing("bb0:\n  fence seq_cst\n  ret\n", "", "");
    assert!(l.contains("mfence"), "{l}");
    for f in ["fence acquire", "fence release", "fence acq_rel", "compiler_fence seq_cst"] {
        let l = listing(&format!("bb0:\n  {f}\n  ret\n"), "", "");
        assert!(!l.contains("mfence"), "{f}: {l}");
    }
}

#[test]
fn read_modify_writes_are_locked() {
    for (op, want) in [("add", "lock xadd"), ("sub", "lock xadd"), ("xchg", "xchg "), ("and", "lock cmpxchg"), ("or", "lock cmpxchg"), ("xor", "lock cmpxchg"), ("nand", "lock cmpxchg")] {
        for (ty, word) in [("i8", "BYTE"), ("i16", "WORD"), ("i32", "DWORD"), ("i64", "QWORD")] {
            let l = listing(&format!("bb0(v0: ptr, v1: {ty}):\n  v2 = atomic_rmw.{ty} {op} relaxed v0, v1\n  ret v2\n"), &format!("ptr, {ty}"), &format!(" -> {ty}"));
            assert!(l.contains(&format!("{} {word} PTR [", want.trim())), "{op}.{ty}: {l}");
            if op == "sub" {
                assert!(l.contains("neg "), "{op}.{ty}: {l}");
            }
            if want == "lock cmpxchg" {
                // The retry loop.
                assert!(l.contains("jne "), "{op}.{ty}: {l}");
            }
        }
    }
    let l = listing("bb0(v0: ptr, v1: i32, v2: i32):\n  v3 = atomic_cas.i32 seq_cst acquire v0, v1, v2\n  ret v3\n", "ptr, i32, i32", " -> i32");
    assert!(l.contains("lock cmpxchg DWORD PTR ["), "{l}");
}

/// A value that lives across an atomic instruction never stays in rdx,
/// which the emitted code uses (the allocator's fixed interval).
#[test]
fn rdx_is_free_at_atomic_instructions() {
    // Many values live across a compare-exchange: with rdx taken by one of
    // them, the result would be wrong; check the code does not read rdx
    // before writing it inside the sequence.
    let body = "bb0(v0: ptr, v1: i64, v2: i64, v3: i64, v4: i64, v5: i64):\n  v6 = atomic_cas.i64 seq_cst seq_cst v0, v1, v2\n  v7 = add.i64 v3, v4\n  v8 = add.i64 v7, v5\n  v9 = add.i64 v8, v6\n  v10 = add.i64 v9, v2\n  v11 = add.i64 v10, v1\n  ret v11\n";
    let l = listing(body, "ptr, i64, i64, i64, i64, i64", " -> i64");
    // rdx carried the third parameter (v2, used again after the
    // compare-exchange): it was copied out before the sequence wrote rdx.
    let at = l.find("lock cmpxchg").expect("cmpxchg");
    let (before, after) = (&l[..at], &l[at..]);
    assert!(before.lines().any(|x| x.trim_start().starts_with("mov ") && x.trim_end().ends_with(", rdx")), "{l}");
    // After it, rdx is written before it is read (it can only hold the result).
    let first = after.lines().skip(1).find(|x| x.contains("rdx")).unwrap_or("");
    assert!(first.is_empty() || first.trim_start().starts_with("mov rdx,"), "rdx read after the cmpxchg:\n{l}");
}

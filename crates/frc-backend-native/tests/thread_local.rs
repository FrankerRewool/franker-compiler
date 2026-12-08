//! G10 (docs/COMPAT_AUDIT.md §32): the code franker-native emits for the
//! address of a thread-local global — the general-dynamic sequence, which
//! calls `__tls_get_addr` (in a shared library; the linker rewrites it in an
//! executable), so the allocator and the emitter treat it as a call.

use frc_backend_native::NativeBackend;
use frc_codegen::{Backend, CodegenOptions, Target};

/// The assembly listing of a module compiled from FIR text.
fn listing(text: &str) -> String {
    let m = frc_ir::parser::parse_module(text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(frc_ir_verifier::verify_module(&m), vec![], "{text}");
    let mut be = NativeBackend::new(Target::parse("x86_64-unknown-linux-gnu").unwrap()).unwrap();
    let (_, stats) = be.compile_module(&m, &CodegenOptions { pic: true, verify: true, want_asm: true, ..Default::default() }).unwrap();
    stats.asm.expect("listing")
}

const SEQUENCE: [&str; 3] = ["data16 lea rdi, [rip + t@tlsgd]", ".value 0x6666", "rex64 call __tls_get_addr@PLT"];

/// A float used often after an access is split around it like around a
/// call (no XMM register survives a call): stored to its home before the
/// sequence, reloaded after it. The address comes back in `rax`.
#[test]
fn values_are_saved_around_the_access() {
    let l = listing(
        "module \"t\"\nglobal export @t size 4 align 4 thread_local = zero\n\nfunc export @f(f64) -> f64 {\nbb0(v0: f64):\n  v1 = global_addr.ptr @t\n  v2 = load.i32 v1\n  v3 = fadd.f64 v0, v0\n  v4 = fmul.f64 v3, v0\n  v5 = fadd.f64 v4, v0\n  v6 = sitofp.f64 v2\n  v7 = fadd.f64 v5, v6\n  v8 = fmul.f64 v7, v0\n  ret v8\n}\n",
    );
    for s in SEQUENCE {
        assert!(l.contains(s), "{s}: {l}");
    }
    let lea = l.find(SEQUENCE[0]).unwrap();
    let call = l.find(SEQUENCE[2]).unwrap();
    let (before, after) = (&l[..lea], &l[call..]);
    assert!(before.contains("movsd QWORD PTR [") && before.contains("], xmm0"), "no save of the argument before the access:\n{l}");
    assert!(after.lines().skip(1).take(4).any(|x| x.contains("movsd xmm") && x.contains("QWORD PTR [")), "no reload after the access:\n{l}");
    assert!(after.contains("rax"), "{l}");
}

/// An access whose address nobody uses emits nothing; two accesses of
/// different objects are two sequences.
#[test]
fn unused_accesses_emit_nothing() {
    let l = listing("module \"t\"\nglobal export @t size 4 align 4 thread_local = zero\n\nfunc export @f() -> i32 {\nbb0:\n  v0 = global_addr.ptr @t\n  v1 = iconst.i32 3\n  ret v1\n}\n");
    assert!(!l.contains("tlsgd") && !l.contains("__tls_get_addr"), "{l}");
    let l = listing(
        "module \"t\"\nglobal export @t size 4 align 4 thread_local = zero\nglobal export @u size 4 align 4 thread_local = zero\n\nfunc export @f() -> i32 {\nbb0:\n  v0 = global_addr.ptr @t\n  v1 = load.i32 v0\n  v2 = global_addr.ptr @u\n  v3 = load.i32 v2\n  v4 = add.i32 v1, v3\n  ret v4\n}\n",
    );
    assert_eq!(l.matches("@tlsgd]").count(), 2, "{l}");
    assert!(l.contains("[rip + u@tlsgd]"), "{l}");
}

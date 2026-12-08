//! Inline `asm` (docs/COMPAT_AUDIT.md §33, G11): the precise refusals (a
//! file-scope `asm`, other targets, impossible operands, templates frcc
//! cannot put into a function, Cranelift with templates that use the
//! frame), the assembler's errors at the statement that caused them, the
//! relocations of templates in the objects of both backends, programs that
//! need more than the test corpus checks (a call from a template, every
//! register taken, outputs to bit-fields and `volatile` objects), and the
//! listing.
//!
//! The tests that run the assembler need GNU `as`; those that link need an
//! x86-64 Linux host. Without them they end early (not tested there).

use std::path::{Path, PathBuf};
use std::process::Command;

mod common;

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").output().is_ok_and(|o| o.status.success())
}

fn linux_x64() -> bool {
    cfg!(all(target_os = "linux", target_arch = "x86_64")) && have("cc")
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-asm-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `frcc emit-object` for `target`: the object, or frcc's stderr.
fn object_for(dir: &Path, name: &str, src: &str, target: &str, backend: &str, opt: &str, env: &[(&str, &str)]) -> Result<PathBuf, String> {
    let c = dir.join(format!("{name}.c"));
    std::fs::write(&c, src).unwrap();
    let obj = dir.join(format!("{name}-{backend}{opt}.o"));
    let mut cmd = Command::new(common::frcc_bin());
    cmd.args(["emit-object", "--verify-ir", "--target", target, "--backend", backend, opt, "-o"]).arg(&obj).arg(&c);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let o = cmd.output().unwrap();
    if o.status.success() {
        Ok(obj)
    } else {
        Err(String::from_utf8_lossy(&o.stderr).into_owned())
    }
}

fn object(dir: &Path, name: &str, src: &str, backend: &str, opt: &str) -> Result<PathBuf, String> {
    object_for(dir, name, src, "x86_64-unknown-linux-gnu", backend, opt, &[])
}

/// Build and run `src` (x86-64 Linux host): stdout, or frcc's stderr.
fn run(dir: &Path, name: &str, src: &str, backend: &str, opt: &str) -> Result<String, String> {
    let c = dir.join(format!("{name}.c"));
    std::fs::write(&c, src).unwrap();
    let exe = dir.join(format!("{name}-{backend}{opt}"));
    let o = Command::new(common::frcc_bin()).args(["build", "--verify-ir", "--backend", backend, opt, "-o"]).arg(&exe).arg(&c).output().unwrap();
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).into_owned());
    }
    let r = Command::new(&exe).output().unwrap();
    assert!(r.status.success(), "{name} ({backend} {opt}) exited with {:?}", r.status);
    Ok(String::from_utf8_lossy(&r.stdout).into_owned())
}

const BACKENDS: [&str; 2] = ["franker-native", "cranelift"];

/// Refusals before any assembler runs: they hold on every host.
#[test]
fn refusals_before_the_assembler() {
    let dir = tmp_dir("refusals");
    let body = "int f(int a) { int r; __asm__(\"movl %1, %0\" : \"=r\"(r) : \"r\"(a)); return r; }\n";
    for be in BACKENDS {
        // A file-scope `asm` (neither object writer can take in an
        // assembler's object).
        let e = object(&dir, "top", "__asm__(\".globl g\");\nint x;\n", be, "-O0").unwrap_err();
        assert!(e.contains("file-scope 'asm'") && e.contains("E0900"), "{e}");
        // Other targets: E0900, not an object without the template.
        for target in ["x86_64-pc-windows-msvc", "aarch64-unknown-linux-gnu"] {
            let e = object_for(&dir, "target", body, target, be, "-O0", &[]).unwrap_err();
            assert!(e.contains("inline 'asm' is only implemented for x86-64 ELF targets") && e.contains("E0900"), "{target}: {e}");
        }
        // gcc's errors for operands that do not fit and for an rbp clobber,
        // at the statement.
        let all = "\"rax\", \"rbx\", \"rcx\", \"rdx\", \"rsi\", \"rdi\", \"r8\", \"r9\", \"r10\", \"r11\", \"r12\", \"r13\", \"r14\", \"r15\"";
        let src = format!("int f(int a) {{\n    int r;\n    __asm__(\"\" : \"=r\"(r) : \"r\"(a) : {all});\n    return r;\n}}\n");
        let e = object(&dir, "full", &src, be, "-O2").unwrap_err();
        assert!(e.contains("full.c:3:") && e.contains("'asm' operand has impossible constraints or there are not enough registers"), "{e}");
        // Each operand fits alone, fifteen do not fit together (irgen).
        let ins: Vec<String> = (0..15).map(|k| format!("\"r\"(a + {k})")).collect();
        let src = format!("int f(int a) {{\n    __asm__(\"\" : : {});\n    return a;\n}}\n", ins.join(", "));
        let e = object(&dir, "many", &src, be, "-O0").unwrap_err();
        assert!(e.contains("many.c:2:") && e.contains("'asm' operand has impossible constraints or there are not enough registers"), "{e}");
        let e = object(&dir, "rbp", "void f(void) { __asm__(\"\" ::: \"rbp\"); }\n", be, "-O0").unwrap_err();
        assert!(e.contains("bp cannot be used in 'asm' here"), "{e}");
        // An assembler that cannot run is reported as such.
        let e = object_for(&dir, "noas", body, "x86_64-unknown-linux-gnu", be, "-O0", &[("FRCC_AS", "/nonexistent/frcc-test-as")]).unwrap_err();
        assert!(e.contains("cannot run the assembler '/nonexistent/frcc-test-as'") && e.contains("noas.c:1:"), "{e}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The assembler's errors, at the statement and line of the template.
#[test]
fn assembler_errors_point_at_the_statement() {
    if !have("as") {
        eprintln!("skipping: GNU as not available");
        return;
    }
    let dir = tmp_dir("aserr");
    let src = "int f(int a) {\n    __asm__(\"nop\\n\\tfrobnicate %0\\n\\tnop\" : \"+r\"(a));\n    __asm__(\"movl $1, %%eax\" ::: \"eax\");\n    __asm__(\"movq %%rax\" ::: \"rax\");\n    return a;\n}\n";
    for be in BACKENDS {
        let e = object(&dir, "aserr", src, be, "-O1").unwrap_err();
        assert!(e.contains("aserr.c:2:") && e.contains("the assembler rejected line 2 of the 'asm' template: no such instruction: `frobnicate"), "{e}");
        assert!(e.contains("aserr.c:4:") && e.contains("the assembler rejected line 1 of the 'asm' template"), "{e}");
        assert!(!e.contains("aserr.c:3:"), "{e}");
        assert!(!e.contains("E0900"), "the template's own errors are not frcc's limits: {e}");
    }
    // A statement inlined into its caller (-O2) is still at its line.
    let src = "static inline int bad(int a) {\n    __asm__(\"frobnicate %0\" : \"+r\"(a));\n    return a;\n}\nint f(int a) { return bad(a) + bad(a + 1); }\n";
    for be in BACKENDS {
        let e = object(&dir, "inl", src, be, "-O2").unwrap_err();
        let lines: Vec<&str> = e.lines().filter(|l| l.contains("the assembler rejected")).collect();
        assert!(!lines.is_empty() && lines.iter().all(|l| l.contains("inl.c:2:")), "{be}: {e}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Templates that do not stay a piece of code in their function: E0900
/// with the reason, never assembled into something else.
#[test]
fn templates_frcc_cannot_splice_are_refused() {
    if !have("as") {
        eprintln!("skipping: GNU as not available");
        return;
    }
    let dir = tmp_dir("splice");
    // (A template that aligns its code is accepted since G11's closing,
    // §35: `templates_that_align_their_code`.)
    let cases: [(&str, &str); 18] = [
        ("__asm__(\".section .data\\n.long 1\");", "switches sections ('.section')"),
        ("__asm__(\".data\\n.long 1\");", "switches sections ('.data')"),
        ("__asm__(\"nop; .pushsection .rodata; .long 1; .popsection\");", "switches sections ('.pushsection')"),
        ("__asm__(\".globl g11_sym\\ng11_sym: nop\");", "defines the global symbol 'g11_sym'"),
        ("__asm__(\"1: .quad 1b\");", "refers to its own address absolutely"),
        ("__asm__ goto(\"jmp %l0\\n.quad %l0\" :::: out); out:;", "'asm goto' label used other than as the target of a jump"),
        ("__asm__(\".Lx: nop\"); __asm__(\"jmp .Lx\");", "refers to a label of another 'asm' statement"),
        // Sections the assembler makes itself.
        ("__asm__(\".ident \\\"g11\\\"\");", "emits code or data outside its own section ('.comment')"),
        ("__asm__(\".cfi_startproc\\nnop\\n.cfi_endproc\");", "emits code or data outside its own section ('.eh_frame')"),
        // Symbols outside the statement (G11 mutation 28: these were
        // dropped without a word).
        ("__asm__(\".comm g11_c, 8\");", "defines the global symbol 'g11_c'"),
        ("__asm__(\".globl g11_k\\n.set g11_k, 1\");", "defines the global symbol 'g11_k'"),
        ("__asm__(\".weak f\");", "with the directive '.weak'"),
        ("__asm__(\"nop; .symver f, f@V1\");", "with the directive '.symver'"),
        ("__asm__(\".hidden f\");", "sets the visibility of the symbol 'f'"),
        ("__asm__(\".type f, @gnu_indirect_function\");", "makes an 'ifunc' of the symbol 'f'"),
        ("__asm__(\".globl f\");", "changes the symbol 'f' with a directive"),
        ("__asm__(\".local f\");", "changes the symbol 'f' with a directive"),
        ("__asm__(\".size f, 10\");", "changes the symbol 'f' with a directive"),
    ];
    for (k, (stmt, want)) in cases.iter().enumerate() {
        let src = format!("void f(void) {{\n    {stmt}\n}}\n");
        for be in BACKENDS {
            let e = object(&dir, &format!("s{k}"), &src, be, "-O0").unwrap_err();
            assert!(e.contains(want) && e.contains("E0900") && e.contains(&format!("s{k}.c:2:")), "{stmt} ({be}): {e}");
        }
    }
    // Neither check belongs to a statement's section: the statement is
    // found by assembling them one by one, and only it is named.
    let src = "void f(void) {\n    __asm__(\"nop\");\n    __asm__(\".ident \\\"g11\\\"\");\n    __asm__(\"call f\");\n    __asm__(\".globl g11_k\\n.set g11_k, 1\");\n}\n";
    for be in BACKENDS {
        let e = object(&dir, "which", src, be, "-O0").unwrap_err();
        assert!(e.contains("which.c:3:") && e.contains("('.comment')"), "{be}: {e}");
        assert!(e.contains("which.c:5:") && e.contains("defines the global symbol 'g11_k'"), "{be}: {e}");
        assert!(!e.contains("which.c:2:") && !e.contains("which.c:4:"), "{be}: {e}");
    }
    // A call and a symbol a template defines and uses inside itself stay.
    let ok = "void g(void);\nvoid f(void) {\n    __asm__(\"call g\\njmp .Lg11_end\\n.Lg11_end:\\nx = 5\\nmovl $x, %%eax\" ::: \"rax\", \"rcx\", \"rdx\", \"rsi\", \"rdi\", \"r8\", \"r9\", \"r10\", \"r11\", \"memory\");\n}\n";
    for be in BACKENDS {
        object(&dir, "ok", ok, be, "-O0").unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cranelift runs a template in a trampoline with a frame of its own: a
/// template that names `rsp`/`rbp` is refused there; franker-native (and
/// `--backend auto`) runs it in the function's frame.
#[test]
fn templates_that_use_the_frame() {
    if !have("as") {
        eprintln!("skipping: GNU as not available");
        return;
    }
    let dir = tmp_dir("frame");
    let src = "#include <stdio.h>\nint main(void) {\n    void *bp;\n    __asm__(\"movq %%rbp, %0\" : \"=r\"(bp));\n    printf(\"%d\\n\", bp == __builtin_frame_address(0));\n    return 0;\n}\n";
    let e = object(&dir, "frame", src, "cranelift", "-O0").unwrap_err();
    assert!(e.contains("names 'rsp' or 'rbp'") && e.contains("franker-native"), "{e}");
    object(&dir, "frame", src, "franker-native", "-O2").unwrap();
    object(&dir, "frame", src, "auto", "-O2").unwrap();
    if linux_x64() {
        for opt in ["-O0", "-O2"] {
            assert_eq!(run(&dir, "frame", src, "franker-native", opt).unwrap(), "1\n");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The relocations of templates reach the object unchanged on both
/// backends: PLT32 for a call, REX_GOTPCRELX for a GOT load, TPOFF32 for a
/// thread-local (`STT_TLS`), 64-bit absolute for `movabs`.
#[test]
fn template_relocations_reach_the_object() {
    if !have("as") || !have("readelf") {
        eprintln!("skipping: GNU as or readelf not available");
        return;
    }
    let dir = tmp_dir("relocs");
    let src = "extern int ext_counter; extern __thread int ext_tls; extern void ext_fn(void);\nlong f(void) {\n    long a, b, c;\n    __asm__(\"call ext_fn\" ::: \"rax\", \"rcx\", \"rdx\", \"rsi\", \"rdi\", \"r8\", \"r9\", \"r10\", \"r11\", \"memory\");\n    __asm__(\"movq ext_counter@GOTPCREL(%%rip), %0\" : \"=r\"(a));\n    __asm__(\"movl %%fs:ext_tls@tpoff, %k0\" : \"=r\"(b));\n    __asm__(\"movabsq $ext_counter+8, %0\" : \"=r\"(c));\n    return a + b + c;\n}\n";
    for be in BACKENDS {
        for opt in ["-O0", "-O2"] {
            let obj = object(&dir, "relocs", src, be, opt).unwrap();
            let r = Command::new("readelf").args(["-rsW"]).arg(&obj).output().unwrap();
            let text = String::from_utf8_lossy(&r.stdout);
            for (ty, sym) in [("R_X86_64_PLT32", "ext_fn"), ("R_X86_64_REX_GOTPCRELX", "ext_counter"), ("R_X86_64_TPOFF32", "ext_tls"), ("R_X86_64_64", "ext_counter")] {
                assert!(text.lines().any(|l| l.contains(ty) && l.contains(sym)), "{be} {opt}: no {ty} against {sym}:\n{text}");
            }
            assert!(text.lines().any(|l| l.contains(" TLS ") && l.contains("ext_tls")), "{be} {opt}: ext_tls is not STT_TLS:\n{text}");
            // The 64-bit field keeps its addend.
            assert!(text.lines().any(|l| l.contains("R_X86_64_64") && l.contains("ext_counter + 8")), "{be} {opt}:\n{text}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Programs beyond the corpus: a call from a template (the frame is
/// aligned, no red zone below rsp), every allocatable register taken by
/// operands, values live across, outputs to a bit-field, a `volatile`
/// object and a struct, early-clobber outputs, an `asm goto` in a loop, an
/// input tied to a memory output (gcc gives 42).
#[test]
fn programs_with_asm_run_on_both_backends() {
    if !linux_x64() || !have("as") {
        eprintln!("skipping: needs an x86-64 Linux host with GNU as and cc");
        return;
    }
    let dir = tmp_dir("programs");
    let src = r#"#include <stdio.h>
int helper(int x) { return x * 7 + 1; }
static int call_from_asm(int x) {
    int r;
    __asm__("movl %1, %%edi\n\tcall helper\n\tmovl %%eax, %0"
            : "=r"(r) : "r"(x)
            : "rax", "rcx", "rdx", "rsi", "rdi", "r8", "r9", "r10", "r11", "memory", "cc");
    return r;
}
static long many(long a, long b, long c, long d, long e, long f, long g, long h, long i, long j, long k, long l, long m) {
    long r;
    __asm__("movq %1, %0\n\taddq %2, %0\n\taddq %3, %0\n\taddq %4, %0\n\taddq %5, %0\n\taddq %6, %0\n\taddq %7, %0\n\t"
            "addq %8, %0\n\taddq %9, %0\n\taddq %10, %0\n\taddq %11, %0\n\taddq %12, %0\n\taddq %13, %0"
            : "=&r"(r) : "r"(a), "r"(b), "r"(c), "r"(d), "r"(e), "r"(f), "r"(g), "r"(h), "r"(i), "r"(j), "r"(k), "r"(l), "r"(m));
    return r;
}
struct bits { unsigned lo : 5, hi : 11; };
struct two { int a, b; };
static int loop_goto(int n) {
    int found = 0;
    for (int i = 0; i < n; i++) {
        __asm__ goto("cmpl $7, %0\n\tje %l[seven]" : : "r"(i) : "cc" : seven);
        continue;
    seven:
        found += i;
    }
    return found;
}
/* An input tied to a memory output: gcc takes only the output's own
   object (a "+m"; it warns that the constraint allows no register, so this
   is not in tests/programs, whose programs compile without a warning). */
static int tied_to_memory(void) {
    int m = 41;
    __asm__("addl $1, %0" : "=m"(m) : "0"(m));
    return m;
}
int main(void) {
    double keep = 2.5;
    int live = 11;
    struct bits bf = {3, 100};
    volatile int vo = 0;
    struct two t = {0, 0};
    __asm__("movl $21, %0" : "=r"(bf.lo));
    __asm__("movl $77, %0" : "=r"(vo));
    __asm__("movq $0x0000000500000004, %0" : "=r"(t));
    unsigned long long e1, e2;
    __asm__("movq $1, %0\n\tmovq %2, %1\n\taddq %0, %1" : "=&r"(e1), "=r"(e2) : "r"(41ULL));
    printf("%d %ld %u %u %d %d %d %llu %d %.1f %d %d\n", call_from_asm(5), many(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13),
           bf.lo, bf.hi, vo, t.a, t.b, e2, loop_goto(20), keep * 2, live + call_from_asm(0), tied_to_memory());
    return 0;
}
"#;
    let want = "36 91 21 100 77 4 5 42 7 5.0 12 42\n";
    for be in BACKENDS {
        for opt in ["-O0", "-O1", "-O2", "-O3", "-Os"] {
            assert_eq!(run(&dir, "prog", src, be, opt).unwrap(), want, "{be} {opt}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Templates that align their code (`.p2align`, `.balign`, `.align`;
/// OpenSSL's `crypto/bn/asm/x86_64-gcc.c` aligns its `adc` loops,
/// docs/COMPAT_AUDIT.md §35): the assembler pads inside the template as if
/// it started at a multiple of its alignment, and both backends start it
/// at one — after code of different sizes, in a loop whose branches
/// franker-native aligns, in an `asm goto`, with a maximum skip
/// (`.p2align 4,,10`), to a page. The alignment is observed (the address of
/// the template's own label) and the results are gcc's.
#[test]
fn templates_that_align_their_code() {
    if !linux_x64() || !have("as") {
        eprintln!("skipping: needs an x86-64 Linux host with GNU as and cc");
        return;
    }
    let dir = tmp_dir("align");
    let src = r#"#include <stdio.h>
/* The address of a label right after `.p2align 5` / `.balign 64` /
   `.align 16` / `.p2align 12`, behind code of different sizes. */
#define ALIGNED(name, dir, pre) \
    static unsigned long name(int x) { \
        unsigned long r; volatile int k = x; k += pre; \
        __asm__("jmp 2f\n\t" dir "\n1:\tnop\n2:\tlea 1b(%%rip), %0" : "=r"(r)); \
        return r + (unsigned long)(k - k); \
    }
ALIGNED(a32, ".p2align 5", 1)
ALIGNED(a64, ".balign 64", 3)
ALIGNED(a16, ".align 16", 7)
ALIGNED(a4096, ".p2align 12", 0)
/* Multi-word addition with carry, as OpenSSL's bn_add_words: the loop
   head aligned to 16. */
static unsigned long add_words(unsigned long *r, const unsigned long *a, const unsigned long *b, long n) {
    unsigned long c; long i = 0;
    __asm__ volatile("subq %0, %0\n\tjmp 1f\n\t.p2align 4\n"
                     "1:\tmovq (%4,%2,8), %0\n\tadcq (%5,%2,8), %0\n\tmovq %0, (%3,%2,8)\n\tlea 1(%2), %2\n\tdec %1\n\tjnz 1b\n\tsbbq %0, %0"
                     : "=&r"(c), "+c"(n), "+r"(i) : "r"(r), "r"(a), "r"(b) : "cc", "memory");
    return c & 1;
}
/* In a loop (franker-native aligns its branches), with a maximum skip. */
static long hot(int n) {
    long s = 0;
    for (int i = 0; i < n; i++) {
        long t;
        __asm__(".p2align 4,,10\n\tleaq 3(%1), %0" : "=r"(t) : "r"((long)i));
        unsigned long p;
        __asm__("jmp 2f\n\t.p2align 5\n1:\tnop\n2:\tlea 1b(%%rip), %0" : "=r"(p));
        s += t + (long)(p % 32);
    }
    return s;
}
static int go(int x) {
    __asm__ goto("testl %0, %0\n\tjz 2f\n\t.p2align 4\n\tjmp %l[yes]\n2:" : : "r"(x) : "cc" : yes);
    return 0;
yes:
    return 1;
}
int main(void) {
    unsigned long a[5] = {~0UL, ~0UL, 5, 0, 1}, b[5] = {1, 0, 7, ~0UL, 2}, r[5];
    unsigned long c = add_words(r, a, b, 5);
    printf("%lu %lu %lu %lu %ld\n", a32(1) % 32, a64(2) % 64, a16(3) % 16, a4096(4) % 4096, hot(3));
    printf("%lu %lu %lu %lu %lu %lu %d %d\n", c, r[0], r[1], r[2], r[3], r[4], go(0), go(5));
    return 0;
}
"#;
    let want = "0 0 0 0 12\n0 0 0 13 18446744073709551615 3 0 1\n";
    if have("gcc") {
        let c = dir.join("gcc.c");
        std::fs::write(&c, src).unwrap();
        let exe = dir.join("gcc-exe");
        let o = Command::new("gcc").args(["-O2", "-o"]).arg(&exe).arg(&c).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        assert_eq!(String::from_utf8_lossy(&Command::new(&exe).output().unwrap().stdout), want, "gcc");
    }
    for be in BACKENDS {
        for opt in ["-O0", "-O1", "-O2", "-O3", "-Os"] {
            assert_eq!(run(&dir, "align", src, be, opt).unwrap(), want, "{be} {opt}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// franker-native's listing shows the template where its bytes are.
#[test]
fn native_listing_shows_the_template() {
    if !have("as") {
        eprintln!("skipping: GNU as not available");
        return;
    }
    let dir = tmp_dir("listing");
    let c = dir.join("l.c");
    std::fs::write(&c, "int f(int a) { __asm__(\"incl %0\" : \"+r\"(a)); return a; }\n").unwrap();
    let o = Command::new(common::frcc_bin()).args(["emit-asm", "--target", "x86_64-unknown-linux-gnu", "--backend", "franker-native", "-O2"]).arg(&c).output().unwrap();
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success() && text.contains("; inline asm (2 bytes): incl %"), "{text}{}", String::from_utf8_lossy(&o.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

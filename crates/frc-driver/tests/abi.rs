//! Calling-convention tests for aggregates (x86-64 SysV).
//!
//! * `fir_aggregate_conventions_match_gcc`: a hand-written FIR module using
//!   `byval` parameters, two-register returns and `result2` is compiled by
//!   both backends, linked with a gcc-compiled harness and run. This checks
//!   the backends directly, independent of the C frontend.
//! * CLI-level checks: other targets are refused, unprototyped calls verify.
//!
//! Randomized C-level coverage (objects from gcc and frcc linked together
//! in both directions) lives in `frc-fuzz` (`--mode abi`).

use frc_driver::stats::CompileStats;
use frc_driver::{codegen, BackendKind, Options};
use frc_optimizer::{OptLevel, PassManager};
use std::path::{Path, PathBuf};
use std::process::Command;

mod common;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn frcc() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_frcc"))
}

fn gcc_available() -> bool {
    Command::new("gcc").arg("--version").output().is_ok_and(|o| o.status.success())
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-abi-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

const FIR: &str = r#"module "abi"

func import @c_mk(f64, i64) -> f64, i64;
func import @c_mk2(i64, f64) -> i64, f64;
func import @c_sum_big(ptr byval(40), i64) -> i64;
func import @c_sum_huge(i64, ptr byval(208), i64) -> i64;
func import @c_stack_mix(i64, i64, i64, i64, i64, i64, i64, ptr byval(40), i64, f64) -> i64;

func export @k_if() -> i64, f64 {
bb0:
  v0 = iconst.i64 41
  v1 = fconst.f64 3.5
  ret v0, v1
}

func export @k_fi() -> f64, i64 {
bb0:
  v0 = fconst.f64 2.5
  v1 = iconst.i64 40
  ret v0, v1
}

func export @k_ff(f64, f64) -> f64, f64 {
bb0(v0: f64, v1: f64):
  ret v1, v0
}

func export @k_ii(i64, i64) -> i64, i64 {
bb0(v0: i64, v1: i64):
  ret v1, v0
}

func export @k_f32(f32, f64) -> f64, f32 {
bb0(v0: f32, v1: f64):
  ret v1, v0
}

func export @call2(f64, i64, i64) -> i64 {
bb0(v0: f64, v1: i64, v2: i64):
  v3 = call.f64 @c_mk(v0, v1)
  v4 = iconst.i64 0
  v5 = icmp.i1 ne v2, v4
  condbr v5, bb1, bb2
bb1:
  v6 = result2.i64 v3
  v7 = fptosi.i64 v3
  v8 = add.i64 v6, v7
  v9 = add.i64 v8, v2
  ret v9
bb2:
  v10 = result2.i64 v3
  ret v10
}

func export @call2_swapped(i64, f64) -> i64 {
bb0(v0: i64, v1: f64):
  v2 = call.i64 @c_mk2(v0, v1)
  v3 = result2.f64 v2
  v4 = fptosi.i64 v3
  v5 = add.i64 v2, v4
  ret v5
}

func export @call2_indirect(ptr, f64, i64) -> f64, i64 {
  sig0 = (f64, i64) -> f64, i64
bb0(v0: ptr, v1: f64, v2: i64):
  v3 = call_indirect.f64 sig0, v0(v1, v2)
  v4 = result2.i64 v3
  ret v3, v4
}

func export @take_big(ptr byval(40), i64) -> i64 {
bb0(v0: ptr, v1: i64):
  v2 = load.i64 v0
  v3 = load.i64 v0+32
  v4 = add.i64 v2, v3
  v5 = add.i64 v4, v1
  ret v5
}

func export @take_mixed(i64, i64, i64, i64, i64, i64, i64, ptr byval(40), i64, ptr byval(16)) -> i64 {
bb0(v0: i64, v1: i64, v2: i64, v3: i64, v4: i64, v5: i64, v6: i64, v7: ptr, v8: i64, v9: ptr):
  v10 = load.i64 v7+8
  v11 = iconst.i64 2
  v12 = mul.i64 v10, v11
  v13 = iconst.i64 3
  v14 = mul.i64 v8, v13
  v15 = add.i64 v6, v12
  v16 = add.i64 v15, v14
  v17 = load.i64 v9+8
  v18 = iconst.i64 5
  v19 = mul.i64 v17, v18
  v20 = add.i64 v16, v19
  v21 = add.i64 v20, v5
  ret v21
}

func export @pass_big(i64) -> i64 {
  ss0 = stack_slot size 40 align 8
bb0(v0: i64):
  v1 = stack_addr.ptr ss0
  store v0, v1
  store v0, v1+8
  store v0, v1+16
  store v0, v1+24
  store v0, v1+32
  v2 = iconst.i64 5
  v3 = call.i64 @c_sum_big(v1, v2)
  ret v3
}

func export @pass_huge(i64) -> i64 {
  ss0 = stack_slot size 208 align 8
bb0(v0: i64):
  v1 = stack_addr.ptr ss0
  memset v1, 1, 208
  store v0, v1+200
  v2 = iconst.i64 7
  v3 = iconst.i64 9
  v4 = call.i64 @c_sum_huge(v2, v1, v3)
  ret v4
}

func export @pass_stack_mix(i64, f64) -> i64 {
  ss0 = stack_slot size 40 align 8
bb0(v0: i64, v1: f64):
  v2 = stack_addr.ptr ss0
  memset v2, 0, 40
  store v0, v2+32
  v3 = iconst.i64 1
  v4 = iconst.i64 100
  v5 = iconst.i64 1000
  v6 = call.i64 @c_stack_mix(v3, v3, v3, v3, v3, v3, v4, v2, v5, v1)
  ret v6
}
"#;

const HARNESS: &str = r#"
struct IF { long n; double d; };
struct FI { double d; long n; };
struct FF { double a, b; };
struct II { long a, b; };
struct DF { double d; float f; };
struct Big { long v[5]; };
struct Huge { char text[200]; long n; };

struct IF k_if(void);
struct FI k_fi(void);
struct FF k_ff(double, double);
struct II k_ii(long, long);
struct DF k_f32(float, double);
long call2(double, long, long);
long call2_swapped(long, double);
struct FI call2_indirect(struct FI (*)(double, long), double, long);
long take_big(struct Big, long);
long take_mixed(long, long, long, long, long, long, long, struct Big, long, struct II);
long pass_big(long);
long pass_huge(long);
long pass_stack_mix(long, double);

struct FI c_mk(double d, long n) { struct FI r = {d * 2, n + 1}; return r; }
struct IF c_mk2(long n, double d) { struct IF r = {n * 3, d * 4}; return r; }
long c_sum_big(struct Big b, long k) { return b.v[0] + b.v[1] + b.v[2] + b.v[3] + b.v[4] + k; }
long c_sum_huge(long a, struct Huge h, long b) {
    long s = a + b + h.n;
    for (int i = 0; i < 200; i++) s += h.text[i];
    return s;
}
long c_stack_mix(long a, long b, long c, long d, long e, long f, long g, struct Big s, long h, double x) {
    return a + b + c + d + e + f + g + s.v[4] * 2 + h + (long)x;
}

int main(void) {
    struct IF a = k_if();
    if (a.n != 41 || a.d != 3.5) return 1;
    struct FI b = k_fi();
    if (b.d != 2.5 || b.n != 40) return 2;
    struct FF c = k_ff(1.25, 7.5);
    if (c.a != 7.5 || c.b != 1.25) return 3;
    struct II d = k_ii(11, 22);
    if (d.a != 22 || d.b != 11) return 4;
    struct DF e = k_f32(0.5f, 9.0);
    if (e.d != 9.0 || e.f != 0.5f) return 5;
    if (call2(10.0, 5, 3) != 6 + 20 + 3) return 6;
    if (call2(10.0, 5, 0) != 6) return 7;
    if (call2_swapped(4, 2.5) != 12 + 10) return 8;
    struct FI g = call2_indirect(c_mk, 1.5, 8);
    if (g.d != 3.0 || g.n != 9) return 9;
    struct Big big = {{1, 2, 3, 4, 5}};
    if (take_big(big, 100) != 106) return 10;
    struct II ii = {7, 9};
    if (take_mixed(0, 0, 0, 0, 0, 6, 10, big, 1000, ii) != 10 + 4 + 3000 + 45 + 6) return 11;
    if (pass_big(3) != 20) return 12;
    if (pass_huge(50) != 7 + 9 + 50 + 200) return 13;
    if (pass_stack_mix(21, 6.0) != 6 + 100 + 42 + 1000 + 6) return 14;
    return 0;
}
"#;

#[test]
fn fir_aggregate_conventions_match_gcc() {
    if !gcc_available() {
        eprintln!("skipping: gcc not available");
        return;
    }
    let tmp = tmp_dir("fir");
    let harness_c = tmp.join("harness.c");
    let harness_o = tmp.join("harness.o");
    std::fs::write(&harness_c, HARNESS).unwrap();
    let g = Command::new("gcc").args(["-std=c11", "-O2", "-c", "-o"]).arg(&harness_o).arg(&harness_c).output().unwrap();
    assert!(g.status.success(), "{}", String::from_utf8_lossy(&g.stderr));

    let parsed = frc_ir::parser::parse_module(FIR).unwrap_or_else(|e| panic!("line {}: {}", e.line, e.message));
    let errs = frc_ir_verifier::verify_module(&parsed);
    assert!(errs.is_empty(), "{errs:#?}");
    // The text form round-trips.
    let printed = frc_ir::printer::print_module(&parsed);
    assert_eq!(printed, frc_ir::printer::print_module(&frc_ir::parser::parse_module(&printed).unwrap()));
    assert!(printed.contains("func import @c_sum_big(ptr byval(40), i64) -> i64;"), "{printed}");
    assert!(printed.contains("v6 = result2.i64 v3"), "{printed}");

    for backend in [BackendKind::Cranelift, BackendKind::Native] {
        for opt in [OptLevel::O0, OptLevel::O2] {
            let mut module = parsed.clone();
            let mut pm = PassManager::for_level(opt);
            pm.verify = true;
            pm.run(&mut module);
            let opts = Options { backend, opt_level: opt, verify_ir: true, ..Options::default() };
            let mut stats = CompileStats::new("abi.fir".into(), opt, &opts.target);
            let obj = codegen(&module, &opts, &mut stats).unwrap_or_else(|e| panic!("{backend:?} {}: {e}", opt.name()));
            let obj_path = tmp.join("abi.o");
            std::fs::write(&obj_path, &obj.bytes).unwrap();
            let exe = tmp.join("abi");
            frc_codegen::link::link_executable(&[harness_o.clone(), obj_path], &exe, &frc_codegen::link::LinkOptions::new()).unwrap();
            let status = Command::new(&exe).status().unwrap();
            assert_eq!(status.code(), Some(0), "check #{:?} failed with backend {backend:?} at -{}", status.code(), opt.name());
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn struct_by_value_is_refused_for_other_abis() {
    let tmp = tmp_dir("target");
    let src = tmp.join("s.c");
    std::fs::write(&src, "struct P { long a, b, c; };\nlong f(struct P p) { return p.a; }\n").unwrap();
    let out = Command::new(frcc()).args(["emit-object", "--target", "aarch64-unknown-linux-gnu", "-o"]).arg(tmp.join("s.o")).arg(&src).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", String::from_utf8_lossy(&out.stderr));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("only implemented for the x86-64 System V ABI"), "{err}");
    // The same file without by-value aggregates still cross-compiles.
    std::fs::write(&src, "struct P { long a, b, c; };\nlong f(struct P *p) { return p->a; }\n").unwrap();
    let out = Command::new(frcc()).args(["emit-object", "--target", "aarch64-unknown-linux-gnu", "-o"]).arg(tmp.join("s.o")).arg(&src).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Regression: a call through a declaration without a prototype (`int g();`)
/// passed arguments to a FIR signature with no parameters, which the
/// verifier rejects and which did not set `%al` for a variadic callee.
#[test]
fn unprototyped_calls_use_the_variadic_convention() {
    let tmp = tmp_dir("unproto");
    std::fs::write(tmp.join("a.c"), "int printf();\nint g();\nint main(void) { printf(\"%d %d\\n\", g(1, 2), g(40, 2)); return 0; }\n").unwrap();
    std::fs::write(tmp.join("b.c"), "int g(int a, int b) { return a + b; }\n").unwrap();
    for backend in ["cranelift", "franker-native"] {
        let exe = tmp.join("unproto");
        let out = Command::new(frcc())
            .env("FRC_INCLUDE_DIR", repo_root().join("lib/include"))
            .args(["build", "--verify-ir", "--backend", backend, "-o"])
            .arg(&exe)
            .arg(tmp.join("a.c"))
            .arg(tmp.join("b.c"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{backend}: {}", String::from_utf8_lossy(&out.stderr));
        let run = Command::new(&exe).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&run.stdout), "3 42\n", "{backend}");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

const GNU_LIB: &str = r#"
#include <stdio.h>
struct Big { long a, b, c; };
struct S3 { float x; };
struct A { float f; char d[0]; };
struct B { float f; float d[0]; };
struct D { long n; struct Big zla[0]; };
struct F { float a; struct S3 z[0]; };
union H { float f; int z[0]; };
struct I { double d; int z[0]; };
struct J { float f; int z[0]; float g; };
struct K { struct Big zla[0]; long n; };
struct M { int n; struct { int a[5]; } z[0]; };
enum U { U1 = 1, U2 = 2 };
enum Mix { MX1 = -1, MX2 = 0x80000000 };
enum UL { UL1 = 0xFFFFFFFFFFFFFFFFul };
float fA(struct A a) { return a.f; }
float fB(struct B a) { return a.f; }
long fD(struct D a) { return a.n; }
float fF(struct F a) { return a.a; }
float fH(union H a) { return a.f; }
double fI(struct I a) { return a.d; }
float fJ(struct J a) { return a.f * 10 + a.g; }
long fK(struct K a) { return a.n; }
int fM(struct M a) { return a.n; }
struct A rA(float f) { struct A a = { f }; return a; }
struct J rJ(float f, float g) { struct J j = { f, .g = g }; return j; }
struct D rD(long n) { struct D d = { n }; return d; }
long fE(enum U u, enum Mix m, enum UL l) { return (long)u * 1000 + (long)m + (long)(l == UL1); }
enum Mix rMix(int k) { return k ? MX2 : MX1; }
enum U rU(int k) { return (enum U)k; }
"#;

const GNU_MAIN: &str = r#"
#include <stdio.h>
struct Big { long a, b, c; };
struct S3 { float x; };
struct A { float f; char d[0]; };
struct B { float f; float d[0]; };
struct D { long n; struct Big zla[0]; };
struct F { float a; struct S3 z[0]; };
union H { float f; int z[0]; };
struct I { double d; int z[0]; };
struct J { float f; int z[0]; float g; };
struct K { struct Big zla[0]; long n; };
struct M { int n; struct { int a[5]; } z[0]; };
enum U { U1 = 1, U2 = 2 };
enum Mix { MX1 = -1, MX2 = 0x80000000 };
enum UL { UL1 = 0xFFFFFFFFFFFFFFFFul };
float fA(struct A); float fB(struct B); long fD(struct D); float fF(struct F);
float fH(union H); double fI(struct I); float fJ(struct J); long fK(struct K); int fM(struct M);
struct A rA(float); struct J rJ(float, float); struct D rD(long);
long fE(enum U, enum Mix, enum UL); enum Mix rMix(int); enum U rU(int);
int main(void) {
    struct A a = { 1.5f }; struct B b = { 2.5f }; struct D d = { 7 }; struct F f = { 3.5f };
    union H h = { 4.5f }; struct I i = { 5.25 }; struct J j = { 1.0f, .g = 2.0f }; struct K k = { .n = 9 };
    struct M m = { 11 };
    printf("%g %g %ld %g\n", fA(a), fB(b), fD(d), fF(f));
    printf("%g %g %g %ld %d\n", fH(h), fI(i), fJ(j), fK(k), fM(m));
    struct A ra = rA(6.5f); struct J rj = rJ(3.0f, 4.0f); struct D rd = rD(12);
    printf("%g %g %g %ld\n", ra.f, rj.f, rj.g, rd.n);
    printf("%ld %ld\n", fE(U2, MX1, UL1), fE((enum U)-1, MX2, (enum UL)0));
    enum Mix x = rMix(1), y = rMix(0); enum U u = rU(-1);
    printf("%ld %ld %lu %d %zu %zu\n", (long)x, (long)y, (unsigned long)u, u > 0, sizeof x, sizeof u);
    return 0;
}
"#;

/// Zero-length arrays (GNU) and enumerations by value, as gcc 13 passes
/// them (docs/COMPAT_AUDIT.md §18): a `[0]` member at an eightbyte boundary
/// has no class, elsewhere its element's class joins the eightbyte
/// (`struct A { float f; char d[0]; }` goes in `rdi`, `struct B` with
/// `float d[0]` in `xmm0`), an element past two eightbytes makes the
/// struct MEMORY (`struct M`); enumerations have gcc's integer types
/// (`unsigned int`, `long`, `unsigned long`).
#[test]
fn zero_length_arrays_and_enums_between_frcc_and_gcc() {
    common::cross_check("gnu", GNU_LIB, GNU_MAIN, 5);
}

const LAYOUT_DECLS: &str = r#"
#include <stdio.h>
struct __attribute__((packed)) P1 { char c; int i; };
struct __attribute__((packed)) P5 { char c; double d; };
struct __attribute__((packed)) P6 { int a; int b; };
struct __attribute__((packed)) P7 { float a; float b; };
struct __attribute__((packed)) P8 { char c; float f; };
struct __attribute__((packed)) P9 { short s; long l; };
struct A1 { char c; } __attribute__((aligned(16)));
struct A9 { double d; } __attribute__((aligned(16)));
struct A8 { long a; } __attribute__((aligned(32)));
#pragma pack(push, 2)
struct PP1 { char c; int i; double d; };
struct R1 { char c; int a : 3; int b : 30; char d; };
#pragma pack(pop)
struct __attribute__((packed)) R6 { char c; short a : 9; short b : 9; };
struct X2 { char c; _Alignas(8) int i; };
"#;

const LAYOUT_LIB: &str = r#"
int fP1(struct P1 p) { return p.c * 1000 + p.i; }
double fP5(struct P5 p) { return p.c + p.d; }
int fP6(struct P6 p) { return p.a - p.b; }
float fP7(struct P7 p) { return p.a * 10 + p.b; }
float fP8(struct P8 p) { return p.c + p.f; }
long fP9(struct P9 p) { return p.s + p.l; }
int fA1(struct A1 a, long n) { return a.c + (int)n; }
double fA9(long n, struct A9 a) { return a.d + n; }
long fPP1(struct PP1 p) { return p.c + p.i + (long)p.d; }
int fR1(struct R1 r) { return r.a * 100 + r.b + r.d; }
int fR6(struct R6 r) { return r.c + r.a * 1000 + r.b; }
int fX2(struct X2 x) { return x.c + x.i; }
struct P1 rP1(int i) { struct P1 p = { 7, i }; return p; }
struct P9 rP9(long l) { struct P9 p = { 3, l }; return p; }
struct A1 rA1(char c) { struct A1 a = { c }; return a; }
struct A8 rA8(long a) { struct A8 x = { a }; return x; }
struct R6 rR6(int a, int b) { struct R6 r = { 1, a, b }; return r; }
long viaPtr(const struct A8 *p) { return p->a + (long)((unsigned long)p % 32); }
"#;

const LAYOUT_MAIN: &str = r#"
int fP1(struct P1); double fP5(struct P5); int fP6(struct P6); float fP7(struct P7); float fP8(struct P8);
long fP9(struct P9); int fA1(struct A1, long); double fA9(long, struct A9); long fPP1(struct PP1);
int fR1(struct R1); int fR6(struct R6); int fX2(struct X2);
struct P1 rP1(int); struct P9 rP9(long); struct A1 rA1(char); struct A8 rA8(long); struct R6 rR6(int, int);
long viaPtr(const struct A8 *);
int main(void) {
    struct P1 p1 = { 2, 345 }; struct P5 p5 = { 1, 2.5 }; struct P6 p6 = { 9, 4 }; struct P7 p7 = { 1.5f, 2.0f };
    struct P8 p8 = { 3, 0.25f }; struct P9 p9 = { -1, 1L << 40 }; struct A1 a1 = { 5 }; struct A9 a9 = { 0.5 };
    struct PP1 pp = { 1, 2, 3.75 }; struct R1 r1 = { 1, -2, 123456789, 4 }; struct R6 r6 = { 2, -3, 100 }; struct X2 x2 = { 6, 7 };
    printf("%d %g %d %g %g %ld\n", fP1(p1), fP5(p5), fP6(p6), fP7(p7), fP8(p8), fP9(p9));
    printf("%d %g %ld %d %d %d\n", fA1(a1, 10), fA9(20, a9), fPP1(pp), fR1(r1), fR6(r6), fX2(x2));
    struct P1 q1 = rP1(-77); struct P9 q9 = rP9(-5); struct A1 qa = rA1('z'); struct A8 q8 = rA8(42); struct R6 q6 = rR6(-200, 255);
    printf("%d %d %d %ld %d %ld %d %d %d\n", q1.c, q1.i, q9.s, q9.l, qa.c, q8.a, q6.c, q6.a, q6.b);
    struct A8 local = { 11 };
    printf("%ld %d\n", viaPtr(&local), (int)((unsigned long)&q8 % 32));
    return 0;
}
"#;

/// `packed`, `aligned`, `_Alignas` and `#pragma pack` records by value
/// (docs/COMPAT_AUDIT.md §20), as gcc 13 passes them: misaligned members
/// make a packed struct MEMORY, an aligned one keeps its registers,
/// bit-fields of packed records are read through their windows, a struct
/// aligned to 32 is returned through a 32-byte aligned buffer.
#[test]
fn layout_attributes_between_frcc_and_gcc() {
    let lib = format!("{LAYOUT_DECLS}{LAYOUT_LIB}");
    let main = format!("{LAYOUT_DECLS}{LAYOUT_MAIN}");
    common::cross_check("layout", &lib, &main, 4);
}

const TU_DECLS: &str = r#"
#include <stdio.h>
#include <stdarg.h>
struct a { int x; };
struct b { long y; };
struct ff { float a, b; };
struct dd { double a, b; };
typedef union { struct a *__restrict pa; struct b *__restrict pb; void *v; } PA __attribute__((__transparent_union__));
typedef union { const struct a *pa; const struct b *pb; } CPA __attribute__((__transparent_union__));
typedef union { short s; unsigned short u; } SH __attribute__((transparent_union));
typedef union { _Bool b; char c; } BO __attribute__((transparent_union));
typedef union { struct ff s; long l; } FF __attribute__((transparent_union));
typedef union { struct dd s; __int128 i; } DD __attribute__((transparent_union));
typedef union { __int128 i; long double ld; } IL __attribute__((transparent_union));
typedef union { char c[8]; long l; } CA __attribute__((transparent_union));
union in_place { int *pi; long *pl; } __attribute__((transparent_union));
"#;

const TU_LIB: &str = r#"
long fPA(PA u, int which) { return which == 0 ? u.pa->x : u.pb->y; }
long fCPA(int k, CPA u) { return k ? u.pb->y : u.pa->x; }
long fSH(SH x) { return x.s; }
int fBO(BO x) { return x.c; }
float fFF(FF u) { return u.s.a * 10 + u.s.b; }
double fDD(DD u, double k) { return u.s.a * k + u.s.b; }
long double fIL(IL u) { return u.ld; }
int fCA(CA u) { return u.c[0] + u.c[7] * 100; }
long fIP(union in_place u, int k) { return k ? *u.pl : *u.pi; }
float fFF9(FF a, FF b, FF c, FF d, FF e, FF f, FF g, FF h, FF i) {
    return a.s.a + b.s.a * 2 + c.s.a * 3 + d.s.a * 4 + e.s.a * 5 + f.s.a * 6 + g.s.a * 7 + h.s.a * 8 + i.s.a * 9 + i.s.b * 1000;
}
long fPA7(PA a, PA b, PA c, PA d, PA e, PA f, PA g) { return a.pa->x + b.pa->x + c.pa->x + d.pa->x + e.pa->x + f.pa->x + g.pb->y * 100; }
long fVar(int n, ...) { va_list ap; va_start(ap, n); long s = 0; for (int k = 0; k < n; k++) { PA u = va_arg(ap, PA); s = s * 10 + u.pa->x; } va_end(ap); return s; }
long fUnproto(PA u) { return u.pb->y; }
FF rFF(long v) { FF u; u.l = v; return u; }
SH rSH(int v) { SH u; u.s = v; return u; }
"#;

const TU_MAIN: &str = r#"
long fPA(PA, int); long fCPA(int, CPA); long fSH(SH); int fBO(BO); float fFF(FF); double fDD(DD, double); long double fIL(IL); int fCA(CA);
long fIP(union in_place, int); float fFF9(FF, FF, FF, FF, FF, FF, FF, FF, FF); long fPA7(PA, PA, PA, PA, PA, PA, PA); long fVar(int, ...);
long fUnproto(); FF rFF(long); SH rSH(int);
int main(void) {
    struct a A = { 7 }; struct b B = { 1L << 40 }; void *vp = &B; const struct a *cA = &A;
    printf("%ld %ld %ld %ld %ld\n", fPA(&A, 0), fPA(&B, 1), fPA(vp, 1), fCPA(0, cA), fCPA(1, &B));
    short s = -5; unsigned short us = 65535; _Bool t = 1;
    printf("%ld %ld %ld %d %d\n", fSH(s), fSH(us), fSH((short)-32768), fBO(t), fBO((char)-7));
    /* gcc does not extend the first member: the callee sees the int's
       upper bits and must not rely on them. */
    volatile int big = 0x5ffff, bigc = 0x1f9;
    printf("%ld %d\n", fSH((short)big), fBO((char)bigc));
    struct ff f = { 1.5f, 2.25f }; struct dd d = { 0.5, -4.0 };
    printf("%g %g %g %g\n", fFF(f), fFF(0x40000000L), fDD(d, 3.0), fDD((__int128)0, 2.0));
    printf("%Lg %d %d\n", fIL(-2.5L), fCA(0x0201000000000003L), fCA("abcdefgh"[0] ? (long)0x6800000000000061 : 0));
    int i = 3; long l = -9;
    printf("%ld %ld\n", fIP(&i, 0), fIP(&l, 1));
    struct ff g[9]; for (int k = 0; k < 9; k++) { g[k].a = k + 1; g[k].b = -k; }
    printf("%g\n", fFF9(g[0], g[1], g[2], g[3], g[4], g[5], g[6], g[7], g[8]));
    struct a as[6] = { { 1 }, { 2 }, { 3 }, { 4 }, { 5 }, { 6 } };
    printf("%ld\n", fPA7(&as[0], &as[1], &as[2], &as[3], &as[4], &as[5], &B));
    PA p1 = { &as[0] }, p2 = { &as[1] }, p3 = { &as[2] };
    printf("%ld\n", fVar(3, p1, p2, p3));
    PA pb = { .pb = &B };
    printf("%ld\n", fUnproto(pb));
    FF r = rFF(0x4040000040000000L); SH rs = rSH(-3);
    printf("%g %g %d\n", r.s.a, r.s.b, rs.s);
    return 0;
}
"#;

/// gcc's `transparent_union` (docs/COMPAT_AUDIT.md §34) between frcc and
/// gcc: an argument of a member's type (a pointer, `void *`, `const`
/// targets, `short`, `_Bool`, a struct, `__int128`, `long double`, a
/// `long` for a `char[8]` first member) becomes the union, which is passed
/// as its first member is: `struct { float, float }` in an SSE register
/// (the union alone would go in a general one), nine of them past the
/// eight SSE registers onto the stack, `struct { double, double }` in two
/// SSE registers, `short` sign-extended by frcc (gcc leaves the upper bits
/// of a `short` or `_Bool` first member as they are, and the callee does
/// not rely on them); also through `...`, an unprototyped call and a union
/// defined transparent in place. A transparent union returned is returned
/// as the union.
#[test]
fn transparent_unions_between_frcc_and_gcc() {
    let lib = format!("{TU_DECLS}{TU_LIB}");
    let main = format!("{TU_DECLS}{TU_MAIN}");
    common::cross_check("transparent", &lib, &main, 11);
}

const ALIGNED_DECLS: &str = r#"
#include <stdio.h>
#include <stddef.h>
typedef size_t size_t_aX __attribute((__aligned__(1)));
typedef int i16a __attribute__((aligned(16)));
typedef double d4 __attribute__((aligned(4)));
typedef char c8 __attribute__((aligned(8)));
struct S { int a, b; };
typedef struct S S16 __attribute__((aligned(16)));
typedef struct S S1 __attribute__((aligned(1)));
struct A { char c; size_t_aX x; };
struct D { char c; S1 s; };
struct E { char c; d4 d; };
struct F { char c; c8 x; char d; };
struct C { char c; S16 s; };
struct G { short h; size_t_aX x; };
struct Big { long a[3]; };
typedef struct Big Big16 __attribute__((aligned(16)));
typedef struct Big Big1 __attribute__((aligned(1)));
typedef Big16 Big8 __attribute__((aligned(8)));
"#;

const ALIGNED_LIB: &str = r#"
long fA(struct A a) { return a.c * 1000 + (long)a.x; }
long fD(struct D d) { return d.c + d.s.a * 10 + d.s.b; }
double fE(struct E e) { return e.c + e.d; }
long fF(struct F f) { return f.c * 10000 + f.x * 100 + f.d; }
long fC(struct C c) { return c.c + c.s.a + c.s.b; }
long fG(struct G g) { return g.h + (long)g.x; }
long fS16(S16 s, long n) { return s.a * 100 + s.b + n; }
long fS1(int a1, int a2, int a3, int a4, int a5, int a6, S1 s, i16a x, size_t_aX y, i16a z) {
    return a1 + a2 + a3 + a4 + a5 + a6 + s.a * 1000 + s.b * 100 + x * 10 + (long)y + z;
}
struct A rA(long x) { struct A a = { 3, x }; return a; }
struct E rE(double d) { struct E e = { 4, d }; return e; }
S16 rS16(int a) { S16 s = { a, a + 1 }; return s; }
long fBig(Big1 z, Big16 x, Big1 w, Big8 y, long n) {
    return z.a[0] + x.a[0] * 10 + x.a[2] * 100 + w.a[1] * 1000 + y.a[0] * 10000 + y.a[2] * 100000 + n * 1000000;
}
Big16 rBig(long v) { Big16 b = { { v, v + 1, v + 2 } }; return b; }
size_t sumU(const unsigned char *p, size_t n) {
    size_t s = 0;
    for (size_t i = 0; i + 8 <= n; i += 8) s += *(const size_t_aX *)(p + i);
    return s;
}
void xorU(unsigned char *out, const unsigned char *in, size_t n) {
    for (size_t i = 0; i + 8 <= n; i += 8) *(size_t_aX *)(out + i) ^= *(const size_t_aX *)(in + i);
}
"#;

const ALIGNED_MAIN: &str = r#"
long fA(struct A); long fD(struct D); double fE(struct E); long fF(struct F); long fC(struct C); long fG(struct G);
long fS16(S16, long); long fS1(int, int, int, int, int, int, S1, i16a, size_t_aX, i16a);
struct A rA(long); struct E rE(double); S16 rS16(int);
long fBig(Big1, Big16, Big1, Big8, long); Big16 rBig(long);
size_t sumU(const unsigned char *, size_t); void xorU(unsigned char *, const unsigned char *, size_t);
int main(void) {
    printf("%zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu\n", sizeof(struct A), _Alignof(struct A), sizeof(struct D), sizeof(struct E),
           offsetof(struct E, d), sizeof(struct F), offsetof(struct F, d), sizeof(struct C), _Alignof(S16), _Alignof(size_t_aX), sizeof(struct G));
    struct A a = { 2, 0x123456789aUL }; struct D d = { 1, { 2, 3 } }; struct E e = { 5, 0.25 }; struct F f = { 1, 2, 3 };
    struct C c = { 7, { 8, 9 } }; struct G g = { -4, 1000 }; S16 s16 = { 4, 5 }; S1 s1 = { 6, 7 };
    printf("%ld %ld %g %ld %ld %ld %ld\n", fA(a), fD(d), fE(e), fF(f), fC(c), fG(g), fS16(s16, 3));
    printf("%ld\n", fS1(1, 2, 3, 4, 5, 6, s1, 11, 12, 13));
    struct A ra = rA(-99); struct E re = rE(1.5); S16 rs = rS16(20);
    printf("%d %ld %d %g %d %d\n", ra.c, (long)ra.x, re.c, re.d, rs.a, rs.b);
    unsigned char buf[80], out[80];
    for (int i = 0; i < 80; i++) { buf[i] = (unsigned char)(i * 7 + 1); out[i] = (unsigned char)i; }
    xorU(out + 3, buf + 1, 64);
    size_t h = 0;
    for (int i = 0; i < 80; i++) h = h * 31 + out[i];
    printf("%zu %zu\n", sumU(buf + 1, 72), h);
    Big1 z = { { 1, 2, 3 } }; Big16 x = { { 4, 5, 6 } }; Big1 w = { { 7, 8, 9 } }; Big8 y = { { 1, 2, 3 } };
    Big16 rb = rBig(40);
    printf("%zu %zu %zu %ld %ld %ld\n", _Alignof(Big16), _Alignof(Big1), _Alignof(Big8), fBig(z, x, w, y, 2), rb.a[0], rb.a[2]);
    return 0;
}
"#;

/// `aligned` on a typedef (docs/COMPAT_AUDIT.md §35): gcc's variant types
/// as members (an under-aligned `size_t` at offset 1, a `double` aligned
/// to 4: misaligned, so the struct is MEMORY; an over-aligned `char`;
/// a struct variant aligned to 16 or 1), by value both ways, on the stack
/// after the six integer registers (as their main variants: gcc's
/// `ix86_function_arg_boundary`; a 24-byte struct aligned to 16, or a
/// variant of that variant aligned back to 8, takes an 8-byte aligned
/// stack slot), returned, and OpenSSL's unaligned loads and stores
/// through `size_t_aX *` at odd addresses.
#[test]
fn aligned_typedef_variants_between_frcc_and_gcc() {
    let lib = format!("{ALIGNED_DECLS}{ALIGNED_LIB}");
    let main = format!("{ALIGNED_DECLS}{ALIGNED_MAIN}");
    common::cross_check("aligned", &lib, &main, 6);
}

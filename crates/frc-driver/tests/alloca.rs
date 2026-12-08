//! `alloca` on both backends (docs/COMPAT_AUDIT.md §35): franker-native
//! moves `rsp` in the function's own frame; the Cranelift backend splits
//! the function at each `alloca` and runs the rest in a continuation
//! above the new memory (`frc-backend-cranelift/src/alloca.rs`). Every
//! program here prints what gcc's build prints.
//!
//! The tests link and run programs: they need an x86-64 Linux host with
//! gcc. Without it they end early (not tested there).

use std::path::{Path, PathBuf};
use std::process::Command;

mod common;

fn linux_x64_gcc() -> bool {
    cfg!(all(target_os = "linux", target_arch = "x86_64")) && common::gcc_available()
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-alloca-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run_exe(exe: &Path) -> String {
    let r = Command::new(exe).output().unwrap();
    assert!(r.status.success(), "{} exited with {:?}: {}", exe.display(), r.status, String::from_utf8_lossy(&r.stderr));
    String::from_utf8_lossy(&r.stdout).into_owned()
}

fn gcc_output(dir: &Path, src: &str) -> String {
    let c = dir.join("gcc.c");
    std::fs::write(&c, src).unwrap();
    let exe = dir.join("gcc-exe");
    let o = Command::new("gcc").args(["-std=gnu11", "-O2", "-w", "-o"]).arg(&exe).arg(&c).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    run_exe(&exe)
}

/// `frcc build` and run: stdout, or frcc's stderr.
fn frcc_output(dir: &Path, name: &str, src: &str, backend: &str, opt: &str) -> Result<String, String> {
    let c = dir.join(format!("{name}.c"));
    std::fs::write(&c, src).unwrap();
    let exe = dir.join(format!("{name}-{backend}{opt}"));
    let o = Command::new(common::frcc_bin()).args(["build", "--verify-ir", "--backend", backend, opt, "-o"]).arg(&exe).arg(&c).output().unwrap();
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).into_owned());
    }
    Ok(run_exe(&exe))
}

const OPTS: [&str; 5] = ["-O0", "-O1", "-O2", "-O3", "-Os"];

const PROGRAM: &str = r#"#include <alloca.h>
#include <setjmp.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static int ok16(const void *p) { return (uintptr_t)p % 16 == 0; }

/* In a loop: each block stays until the function returns. */
static long loop_blocks(int n) {
    long *prev = 0, sum = 0;
    for (int i = 1; i <= n; i++) {
        long *p = alloca(8 * sizeof(long));
        for (int k = 0; k < 8; k++) p[k] = i * 10 + k;
        if (prev) sum += prev[7] - p[0];
        prev = p;
        sum += ok16(p);
    }
    return sum;
}

/* Several blocks, the first used after the others; locals whose address
   was taken before; many values live across. */
static void fill(char *p, int n, char c) { memset(p, c, n); }
static long several(int a, int b, int c, int d, int e, int f, int g, int h) {
    int local = a + b;
    int *pl = &local;
    char *x = alloca(a + 1);
    fill(x, a, 'x'); x[a] = 0;
    long *y = alloca(3 * sizeof(long));
    y[0] = (long)strlen(x); y[1] = *pl; y[2] = c * d;
    local += 100;
    char *z = alloca(0);
    (void)z;
    return y[0] * 100000 + y[1] * 1000 + y[2] + *pl + e + f + g + h + (long)strlen(x);
}

/* Returned in memory, in two registers, in xmm0, in st0. */
struct big { long a[5]; };
struct pair { long a; double d; };
static struct big ret_big(int n) {
    struct big r;
    long *t = alloca(n * sizeof(long));
    for (int i = 0; i < n; i++) t[i] = i * i;
    for (int i = 0; i < 5; i++) r.a[i] = t[i % n] + n;
    return r;
}
static struct pair ret_pair(int n) {
    double *t = alloca(n * sizeof(double));
    for (int i = 0; i < n; i++) t[i] = i * 0.5;
    struct pair p = { n, t[n - 1] };
    return p;
}
static double ret_double(int n) {
    float *t = alloca(n * sizeof(float));
    for (int i = 0; i < n; i++) t[i] = (float)i / 4;
    return t[n - 1] * 2.0;
}
static long double ret_ld(int n) {
    long double *t = alloca(n * sizeof(long double));
    for (int i = 0; i < n; i++) t[i] = (long double)i / 3;
    return t[n - 1] * 3;
}

/* Variable arguments read after the `alloca` (`va_start` before it). */
static long varargs(int n, ...) {
    va_list ap;
    va_start(ap, n);
    long *t = alloca(n * sizeof(long));
    for (int i = 0; i < n; i++) t[i] = va_arg(ap, long);
    double d = va_arg(ap, double);
    va_end(ap);
    long s = 0;
    for (int i = 0; i < n; i++) s += t[i] * (i + 1);
    return s + (long)(d * 10);
}

/* `va_start` after the `alloca`, twice, with arguments in registers and on
   the stack, integers and doubles. */
static double varargs_after(int n, ...) {
    double *t = alloca(n * sizeof(double));
    va_list ap;
    va_start(ap, n);
    for (int i = 0; i < n; i++) t[i] = i % 2 ? va_arg(ap, double) : (double)va_arg(ap, int);
    va_end(ap);
    char *u = alloca(8);
    u[0] = 1;
    va_start(ap, n);
    double first = va_arg(ap, int);
    va_end(ap);
    double s = 0;
    for (int i = 0; i < n; i++) s += t[i] * (i + 1);
    return s + first * 1000 + u[0];
}

/* Recursion: every level's block survives the deeper levels. */
static long recurse(int depth, long *parent) {
    long *mine = alloca(4 * sizeof(long));
    mine[0] = depth;
    mine[1] = parent ? parent[0] : -1;
    if (depth == 0) return mine[1];
    long below = recurse(depth - 1, mine);
    return below + mine[0] * 10 + (mine[1] == depth + 1 || !parent);
}

/* `longjmp` out of a function after its `alloca`: the memory goes with
   it, the stack does not grow from one round to the next. */
static jmp_buf jb;
static void deep(int n) {
    char *p = alloca(n);
    memset(p, 1, n);
    if (p[n - 1] == 1) longjmp(jb, n);
}
static int jumps(void) {
    uintptr_t first = 0, last = 0;
    int total = 0;
    for (volatile int i = 0; i < 1000; i++) {
        int r = setjmp(jb);
        if (r == 0) {
            char here;
            if (!first) first = (uintptr_t)&here;
            last = (uintptr_t)&here;
            deep(4096);
        }
        total += r == 4096;
    }
    return total * 10 + (first == last);
}

/* Stack arguments and a struct by value, used after the `alloca`. */
struct three { long a, b, c; };
static long stack_args(long a, long b, long c, long d, long e, long f, long g, struct three t, long h) {
    long *p = alloca(16);
    p[0] = g + h;
    p[1] = t.a + t.b + t.c;
    return a + b + c + d + e + f + p[0] * 100 + p[1];
}

/* A thread-local and a static, after the `alloca`. */
static __thread long tls = 5;
static long counter;
static long globals(int n) {
    long *p = alloca(n * sizeof(long));
    for (int i = 0; i < n; i++) p[i] = ++counter + tls;
    tls += p[n - 1];
    return tls + counter;
}

/* Through a function pointer, with `inline asm` after the `alloca`. */
static long with_asm(long n) {
    long *p = alloca(32);
    long r;
    __asm__("leaq 7(%1), %0" : "=r"(r) : "r"(n));
    p[0] = r;
    return p[0] + ok16(p);
}

int main(void) {
    printf("loop %ld several %ld\n", loop_blocks(100), several(5, 2, 3, 4, 5, 6, 7, 8));
    struct big b = ret_big(3); struct pair p = ret_pair(7);
    printf("big %ld %ld %ld pair %ld %.2f double %.3f ld %.3Lf\n", b.a[0], b.a[2], b.a[4], p.a, p.d, ret_double(9), ret_ld(4));
    double va2 = varargs_after(14, 1, 0.5, 2, 1.5, 3, 2.5, 4, 3.5, 5, 4.5, 6, 5.5, 7, 6.5);
    printf("varargs %ld %.2f recurse %ld jumps %d\n", varargs(3, 10L, 20L, 30L, 2.5), va2, recurse(20, 0), jumps());
    struct three t = { 1, 2, 3 };
    long (*fp)(long) = with_asm;
    long g1 = globals(4);
    long g2 = globals(2);
    printf("stack %ld globals %ld %ld asm %ld\n", stack_args(1, 2, 3, 4, 5, 6, 7, t, 8), g1, g2, fp(35));
    return 0;
}
"#;

/// Blocks in loops, several blocks, every way of returning a value,
/// `va_arg` and `va_start` after the `alloca`, recursion, `longjmp` out of
/// it, stack arguments, a thread-local, an `asm` statement: gcc's output on
/// both backends at every optimization level.
#[test]
fn alloca_programs_match_gcc() {
    if !linux_x64_gcc() {
        eprintln!("skipping: needs an x86-64 Linux host with gcc");
        return;
    }
    let dir = tmp_dir("programs");
    let want = gcc_output(&dir, PROGRAM);
    assert_eq!(want.lines().count(), 4, "{want}");
    for be in ["franker-native", "cranelift"] {
        for opt in OPTS {
            assert_eq!(frcc_output(&dir, "prog", PROGRAM, be, opt).unwrap_or_else(|e| panic!("{be} {opt}: {e}")), want, "{be} {opt}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The Cranelift backend's limits: the frame and return address after an
/// `alloca` are precise errors (the code after an `alloca` runs in a frame
/// of its own); before the first `alloca` they are the function's own. An
/// alignment above 16 bytes, which franker-native refuses, it gives.
#[test]
fn cranelift_limits_after_alloca() {
    if !linux_x64_gcc() {
        eprintln!("skipping: needs an x86-64 Linux host with gcc");
        return;
    }
    let dir = tmp_dir("limits");
    for (k, (body, what)) in [
        ("char *p = alloca(n); p[0] = 1; return __builtin_frame_address(0) != 0;", "'__builtin_frame_address' after 'alloca'"),
        ("char *p = alloca(n); p[0] = 1; return __builtin_return_address(0) != 0;", "'__builtin_return_address' after 'alloca'"),
    ]
    .iter()
    .enumerate()
    {
        let src = format!("#include <alloca.h>\nint f(int n) {{ {body} }}\nint main(void) {{ return f(3) - 1; }}\n");
        let e = frcc_output(&dir, &format!("l{k}"), &src, "cranelift", "-O0").unwrap_err();
        assert!(e.contains(what) && e.contains("in function 'f'") && e.contains("franker-native"), "{e}");
        assert_eq!(frcc_output(&dir, &format!("l{k}"), &src, "franker-native", "-O0").unwrap(), "");
    }
    let src = r#"#include <alloca.h>
#include <stdint.h>
#include <stdio.h>
int main(void) {
    void *fp = __builtin_frame_address(0);
    char *p = __builtin_alloca_with_align(100, 512);
    p[99] = 7;
    printf("%d %d %d\n", (int)((uintptr_t)p % 64), (char *)p < (char *)fp, p[99]);
    return 0;
}
"#;
    let want = gcc_output(&dir, src);
    assert_eq!(want, "0 1 7\n");
    for opt in OPTS {
        assert_eq!(frcc_output(&dir, "al", src, "cranelift", opt).unwrap(), want, "{opt}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

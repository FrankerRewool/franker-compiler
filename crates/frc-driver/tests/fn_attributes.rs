//! GNU function attributes (docs/COMPAT_AUDIT.md §24) against gcc 13:
//! `cleanup` and `noreturn` / `const` / `pure` / `noinline` /
//! `always_inline` programs run as gcc's, every pairing of gcc and frcc
//! objects, both backends; the code they shape (FIR); and the diagnostics,
//! also after a glibc header has defined `__attribute__` away.

use std::process::Command;

mod common;

/// Where `-o` goes when only the diagnostics of a build matter.
const NULL_DEVICE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

const CLEANUP_LIB: &str = r#"
#include <stdio.h>
#include <stdlib.h>
int trace[64]; int n;
void note(int *p) { trace[n++] = *p; }
void freep(char **p) { trace[n++] = 100 + (*p != 0); free(*p); }
struct pair { int a, b; };
void pair_done(struct pair *p) { trace[n++] = p->a * 10 + p->b; }
int f(int k) {
    int a __attribute__((cleanup(note))) = 1;
    {
        int b __attribute__((cleanup(note))) = 2;
        if (k == 0) return a + b;
    }
    for (int i = 0; i < 3; i++) {
        int c __attribute__((cleanup(note))) = 10 + i;
        if (i == 0) continue;
        if (i == 2) break;
    }
    char *m __attribute__((cleanup(freep))) = malloc(4);
    if (k == 1) goto out;
    a = 7;
out:
    return a * 10;
}
void report(const char *tag) {
    printf("%s:", tag);
    for (int i = 0; i < n; i++) printf(" %d", trace[i]);
    printf("\n");
    n = 0;
}
"#;

const CLEANUP_MAIN: &str = r#"
#include <stdio.h>
void note(int *p);
struct pair { int a, b; };
void pair_done(struct pair *p);
int f(int k);
void report(const char *tag);
static void zero(int *p) { *p = 0; }
/* The value of `return v` is taken before the cleanup changes `v`. */
static int returns_before_cleanup(void) { int v __attribute__((cleanup(zero))) = 42; return v; }
static void sw(int x) {
    int s __attribute__((cleanup(note))) = 50;
    switch (x) {
    case 1: { int y __attribute__((cleanup(note))) = 51; break; }
    case 2: { struct pair p __attribute__((cleanup(pair_done))) = { 5, 6 }; (void)p; }
    default: { int z __attribute__((cleanup(note))) = 52; }
    }
}
static int out_of_nested(int k) {
    int r = 0;
    for (int i = 0; i < 4; i++) {
        int o __attribute__((cleanup(note))) = 60 + i;
        while (1) {
            int in __attribute__((cleanup(note))) = 70 + i;
            if (i == k) goto done;
            break;
        }
        r += i;
    }
done:
    return r;
}
int main(void) {
    int r0 = f(0), r1 = f(1), r2 = f(2);
    printf("%d %d %d\n", r0, r1, r2);
    report("f");
    printf("%d\n", returns_before_cleanup());
    sw(1); sw(2); sw(3);
    report("switch");
    int g2 = out_of_nested(2), g9 = out_of_nested(9);
    printf("%d %d\n", g2, g9);
    report("goto");
    return 0;
}
"#;

/// `cleanup` on every way out of a scope — end of block, `return` (value
/// first), `break`, `continue`, `goto` out of nested loops, a `switch`
/// with fall-through — innermost first, with the cleanup functions in the
/// other unit (any compiler), a struct variable included.
#[test]
fn cleanup_runs_as_with_gcc() {
    common::cross_check("cleanup", CLEANUP_LIB, CLEANUP_MAIN, 6);
}

const EFFECTS_LIB: &str = r#"
#include <stdio.h>
#include <stdlib.h>
int gv = 1;
int calls;
__attribute__((const)) int sq(int x) { return x * x; }
__attribute__((pure)) int get(void) { return gv; }
__attribute__((pure)) int sum(const int *p, int n) { int s = 0; for (int i = 0; i < n; i++) s += p[i]; return s; }
__attribute__((noinline)) int ni(int x) { calls++; return x + 1; }
void bump(void) { gv += 10; }
static void at_exit(void) { printf("exit %d %d\n", gv, calls); }
void setup(void) { atexit(at_exit); }
__attribute__((noreturn)) void fatal(const char *m) { printf("fatal %s\n", m); fflush(stdout); exit(0); }
"#;

const EFFECTS_MAIN: &str = r#"
#include <stdio.h>
extern int gv;
__attribute__((const)) int sq(int x);
__attribute__((pure)) int get(void);
__attribute__((pure)) int sum(const int *p, int n);
__attribute__((noinline)) int ni(int x);
void bump(void);
void setup(void);
_Noreturn void fatal(const char *m);
static inline __attribute__((always_inline)) int twice(int x) { return ni(x) + ni(x); }
static int check(int x) { if (x < 0) fatal("negative"); return x * 2; }
int main(void) {
    setup();
    int t = 0;
    for (int i = 0; i < 10; i++) t += sq(i) + get();
    int a = get(); bump(); int b = get();
    int *p = &gv; *p = 5; int c = get();
    int arr[4] = { 1, 2, 3, 4 };
    int s1 = sum(arr, 4); arr[2] = 30; int s2 = sum(arr, 4);
    gv = 3; (void)sq(7); int after = gv;
    /* A `pure` call reads memory: the global stored in the loop is not
       kept in a register across it. */
    int t2 = 0;
    for (int i = 0; i < 5; i++) { gv += i; t2 += get(); }
    printf("%d %d %d %d %d %d %d %d %d\n", t, a, b, c, s1, s2, after, t2, gv);
    printf("%d %d\n", twice(4), check(21));
    check(-1);
    printf("not reached\n");
    return 1;
}
"#;

/// `const` / `pure` calls that do not clobber memory, and do see each
/// change of it; `noinline` / `always_inline`; a `noreturn` function
/// ending the program from the other unit.
#[test]
fn noreturn_const_pure_as_with_gcc() {
    common::cross_check("effects", EFFECTS_LIB, EFFECTS_MAIN, 4);
}

fn frcc(args: &[&str], src: &str, tag: &str) -> (String, String) {
    let dir = std::env::temp_dir().join(format!("frcc-fnattr-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("t.c");
    std::fs::write(&file, src).unwrap();
    let o = Command::new(common::frcc_bin()).args(args).arg(&file).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
    (String::from_utf8(o.stdout).unwrap(), String::from_utf8(o.stderr).unwrap())
}

/// The function `name` of a printed FIR module.
fn fir_function<'a>(ir: &'a str, name: &str) -> &'a str {
    let start = ir.find(&format!("@{name}(")).and_then(|at| ir[..at].rfind("func ").map(|s| (s, at))).map(|(s, _)| s).unwrap_or_else(|| panic!("no function {name}:\n{ir}"));
    let end = ir[start..].find("\n}\n").map_or(ir.len(), |e| start + e + 3);
    &ir[start..end]
}

const SHAPES: &str = r#"
extern void die(const char *) __attribute__((noreturn));
extern int pick(int) __attribute__((const));
extern int peek(const int *) __attribute__((pure));
extern int plain(int);
static int tiny(int x) __attribute__((noinline));
static int tiny(int x) { return x + 1; }
static inline int large(int x) __attribute__((always_inline));
static inline int large(int x) {
    int s = 0;
    for (int i = 0; i < x; i++) { s += i * x; s ^= s >> 3; s += x / (i + 1); s -= i % 7; s *= 3; s += i << 2; }
    return s;
}
int f(int x) { if (x < 0) die("neg"); return x; }
int g(int x) { pick(x); peek(&x); plain(x); return tiny(x) + large(x) + large(x + 1); }
"#;

/// The code the attributes shape at -O2: `unreachable` after a call that
/// does not return, no call left for an unused `const` / `pure` result, a
/// tiny `noinline` function still called, a large `always_inline` one
/// inlined twice.
#[test]
fn attributes_shape_the_code() {
    let (ir, _) = frcc(&["emit-ir", "-O", "2"], SHAPES, "shape");
    let f = fir_function(&ir, "f");
    assert!(f.contains("call @die(") && f.contains("unreachable"), "{f}");
    // The unused `const` / `pure` calls are gone, and their declarations
    // with them.
    assert!(ir.contains("func import noreturn @die(") && !ir.contains("@pick(") && !ir.contains("@peek("), "{ir}");
    let g = fir_function(&ir, "g");
    assert!(g.contains("call.i32 @plain("), "{g}");
    let (ir0, _) = frcc(&["emit-ir", "-O", "0"], SHAPES, "shape0");
    assert!(ir0.contains("func import const @pick(") && ir0.contains("func import pure @peek("), "{ir0}");
    assert!(g.contains("call.i32 @tiny(") && !g.contains("@large("), "{g}");
    assert!(ir.contains("func local noinline @tiny("), "{ir}");
}

/// Diagnostics through the driver, and the attributes of the program
/// kept when a glibc header has defined `__attribute__` as nothing
/// (`<wchar.h>` includes `<sys/cdefs.h>`).
#[test]
fn diagnostics_after_a_glibc_header() {
    if !common::gcc_available() {
        return;
    }
    let src = r#"
#include <wchar.h>
#include <stddef.h>
#include <stdlib.h>
#include <assert.h>
/* `abort`, `exit` and `__assert_fail` do not return (C11 7.22.4 and
   glibc): no warning for these. */
_Noreturn void fatal(void) { abort(); }
_Noreturn void finish(int c) { exit(c); }
_Noreturn void check(int x) { assert(0 && "never"); }
int pf(const char *, ...) __attribute__((format(printf, 1, 2)));
int must(void) __attribute__((warn_unused_result));
void nn(void *) __attribute__((nonnull));
int old(void) __attribute__((deprecated("use new")));
_Noreturn void quit(void);
__attribute__((noreturn)) void quit2(void);
_Noreturn void leaves(int k) { if (k) quit(); }
int f(int k) { if (k) quit(); if (k > 1) quit2(); pf("%d\n", 1L); must(); nn(NULL); return old(); }
"#;
    let (_, err) = frcc(&["build", "-c", "-o", NULL_DEVICE], src, "diag");
    for quiet in ["'fatal' does return", "'finish' does return", "'check' does return"] {
        assert!(!err.contains(quiet), "unexpected '{quiet}' in:\n{err}");
    }
    for w in [
        "format '%d' does not match argument 2 of type 'long'",
        "ignoring return value of 'must'",
        "argument 1 null where non-null expected",
        "'old' is deprecated: use new",
        "'noreturn' function 'leaves' does return",
    ] {
        assert!(err.contains(w), "missing '{w}' in:\n{err}");
    }
    let (ir, _) = frcc(&["emit-ir", "-O", "0"], src, "keep");
    assert!(ir.contains("func import noreturn @quit(") && ir.contains("func import noreturn @quit2("), "{ir}");
    assert!(ir.contains("func import noreturn @abort(") && ir.contains("func import noreturn @exit(") && ir.contains("func import noreturn @__assert_fail("), "{ir}");
}

const AGG_LIB: &str = r#"
struct big { long a, b, c; };
struct two { long x; double y; };
__attribute__((const)) long total(struct big b) { return b.a + b.b * 10 + b.c * 100; }
__attribute__((const)) struct big make(long v) { struct big r = { v, v + 1, v + 2 }; return r; }
__attribute__((pure)) struct two pair(long v) { struct two r = { v, v / 2.0 }; return r; }
"#;

const AGG_MAIN: &str = r#"
#include <stdio.h>
struct big { long a, b, c; };
struct two { long x; double y; };
__attribute__((const)) long total(struct big b);
__attribute__((const)) struct big make(long v);
__attribute__((pure)) struct two pair(long v);
int main(void) {
    struct big x = { 1, 2, 3 };
    long t1 = total(x);
    x.b = 20;
    long t2 = total(x);
    long s = 0;
    for (int i = 0; i < 4; i++) { x.c = i; s += total(x); }
    struct big m = make(7);
    struct big m2 = make(8);
    struct two p = pair(9);
    printf("%ld %ld %ld\n", t1, t2, s);
    printf("%ld %ld %ld %ld %ld %g\n", m.a, m.c, m2.b, total(m2), p.x, p.y);
    return 0;
}
"#;

/// `const` / `pure` functions taking or returning structs (arguments
/// copied to memory, results through `sret` or in registers): every copy
/// is made before each call, every result read after it.
#[test]
fn aggregate_const_pure_as_with_gcc() {
    common::cross_check("aggregates", AGG_LIB, AGG_MAIN, 2);
}

/// gcc's warnings for a `noreturn` function that may return: after
/// branches on constants are folded (an endless loop, `if (1) abort();`,
/// `assert(0)`, a `switch` whose every case ends the program do not
/// return), and for each `return` statement in one.
#[test]
fn noreturn_warnings_as_gcc() {
    let src = r#"
#include <stdlib.h>
#include <assert.h>
_Noreturn void a1(void) { assert(0); }
_Noreturn void a2(void) { assert(0 && "never"); }
_Noreturn void a3(void) { if (1) abort(); }
_Noreturn void a4(void) { while (1) { } }
_Noreturn void a5(void) { for (;;) ; }
_Noreturn void a6(int x) { if (x) abort(); }
_Noreturn void a7(int x) { switch (x) { case 1: exit(1); default: abort(); } }
_Noreturn void a8(int x) { do { abort(); } while (0); }
_Noreturn void a9(int x) { while (x) { } }
_Noreturn void r1(int x) { if (x) return; for (;;) ; }
"#;
    let (_, err) = frcc(&["build", "-c", "-o", NULL_DEVICE], src, "noreturn");
    let got: Vec<&str> = err.lines().filter(|l| l.contains("warning:")).map(|l| l.split("warning: ").nth(1).unwrap()).collect();
    assert_eq!(
        got,
        [
            "function declared 'noreturn' has a 'return' statement",
            "'noreturn' function 'a6' does return",
            "'noreturn' function 'a9' does return",
            "'noreturn' function 'r1' does return",
        ],
        "{err}"
    );
}

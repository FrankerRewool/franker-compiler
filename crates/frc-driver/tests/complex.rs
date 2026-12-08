//! `_Complex` (`docs/COMPAT_AUDIT.md` G13): the calling convention between
//! frcc and gcc, the refusal on targets other than x86-64 `SysV`, and the
//! precise `E0900`s of what is not implemented.
//!
//! The runtime semantics (arithmetic, conversions, static initializers)
//! are checked by `tests/programs/70_complex.c` against gcc.

use std::path::PathBuf;
use std::process::Command;

mod common;
use common::{cross_check, frcc_bin};

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-complex-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Every pairing of frcc (both backends, -O0 and -O2) and gcc: `_Complex
/// float` in one SSE register (two floats), `_Complex double` in two,
/// both on the stack once the eight SSE argument registers are used,
/// mixed with integer and `double` arguments; `_Complex long double`
/// arguments in memory (class `COMPLEX_X87`, 16-byte aligned); variadic
/// arguments read with `va_arg`; structs with complex members (a struct of
/// two `_Complex float`s is SSE, SSE; one with a `_Complex double` and
/// more is MEMORY); function pointers. Products and quotients of two
/// complex values call libgcc in both compilers. `_Complex long double`
/// results (class `COMPLEX_X87`, stage C2): the real part in `%st0`, the
/// imaginary part in `%st1`, through function pointers too, from
/// `__mulxc3`/`__divxc3`; a discarded result and an unused imaginary part
/// must leave the x87 stack empty (eight leftover registers would turn
/// the next `long double` load into a NaN).
#[test]
fn complex_calls_between_frcc_and_gcc() {
    cross_check("cx", CX_LIB, CX_MAIN, 21);
}

const CX_LIB: &str = r"
#include <stdarg.h>
typedef _Complex float CF;
typedef _Complex double CD;
typedef _Complex long double CL;
CF addf(CF a, CF b) { return a + b; }
CD mul(CD a, CD b) { return a * b; }
CD quot(CD a, CD b) { return a / b; }
CF quotf(CF a, CF b) { return a / b; }
/* Nine complex double arguments: a, b, c, d use xmm0-7, e on the stack;
   the float complex after it is on the stack too, then x. */
CD many(CD a, CD b, CD c, CD d, CD e, CF f, int k, double x) { return a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + k + x; }
/* Integer registers are independent of the SSE ones. */
CD mix(long i, CF f, long j, CD d, long k) { return f * (double)i + d * (double)(j - k); }
/* long double complex: in memory at 16-byte aligned offsets. */
long double ld(int k, CL a, double x, CL b) { return __real__ a * k + __imag__ a + x + __real__ b * 1000 + __imag__ b * 100; }
CD conv_ld(CL a) { return a; }
double vsum(int n, ...) {
    va_list ap;
    va_start(ap, n);
    double s = 0;
    for (int i = 0; i < n; i++) {
        CF f = va_arg(ap, CF);
        CD d = va_arg(ap, CD);
        CL l = va_arg(ap, CL);
        int k = va_arg(ap, int);
        s = s * 2 + __real__ f + __imag__ f * 10 + __real__ d * 100 + __imag__ d * 1000 + (double)__real__ l + (double)__imag__ l / 4 + k;
    }
    va_end(ap);
    return s;
}
struct FF { CF a, b; };            /* SSE, SSE: xmm0, xmm1 */
struct DM { CD d; int tag; };      /* 24 bytes: MEMORY */
struct FD { float x; CF f; };      /* 12 bytes: SSE, SSE */
struct FF swapff(struct FF s) { struct FF r = { s.b * 2, s.a }; return r; }
struct DM scaledm(struct DM s, double k) { s.d *= k; s.tag++; return s; }
struct FD mkfd(float x) { struct FD r = { x, x + 2.0if }; return r; }
CD apply(CD (*f)(CD, CD), CD a, CD b) { return f(a, b); }
CL mull(CL a, CL b) { return a * b; }
CL quotl(CL a, CL b) { return a / b; }
CL mkl(long double re, long double im) { return __builtin_complex(re, im); }
CL many_l(CL a, int k, double x, CL b, CL c) { return a * k + x + b - ~c; }
CL applyl(CL (*f)(CL, CL), CL a, CL b) { return f(a, b) * 2 + ~f(b, a); }
long double sum_mkl(int n) { long double s = 0; for (int i = 0; i < n; i++) { mkl(i, -i); s += __real__ mkl(i, 2 * i) + __imag__ mkl(0, i); } return s; }
";

const CX_MAIN: &str = r#"
#include <stdio.h>
typedef _Complex float CF;
typedef _Complex double CD;
typedef _Complex long double CL;
CF addf(CF, CF);
CD mul(CD, CD);
CD quot(CD, CD);
CF quotf(CF, CF);
CD many(CD, CD, CD, CD, CD, CF, int, double);
CD mix(long, CF, long, CD, long);
long double ld(int, CL, double, CL);
CD conv_ld(CL);
double vsum(int, ...);
struct FF { CF a, b; };
struct DM { CD d; int tag; };
struct FD { float x; CF f; };
struct FF swapff(struct FF);
struct DM scaledm(struct DM, double);
struct FD mkfd(float);
CD apply(CD (*)(CD, CD), CD, CD);
CL mull(CL, CL);
CL quotl(CL, CL);
CL mkl(long double, long double);
CL many_l(CL, int, double, CL, CL);
CL applyl(CL (*)(CL, CL), CL, CL);
long double sum_mkl(int);
static CD sub(CD a, CD b) { return a - b; }
static CL subl(CL a, CL b) { return a - b; }
#define P(s, z) printf("%s %a %a\n", s, (double)__real__ (z), (double)__imag__ (z))
#define PL(s, z) do { CL t_ = (z); printf("%s %La %La\n", s, __real__ t_, __imag__ t_); } while (0)
volatile double v15 = 1.5, v2 = 2.0, v3 = 3.0, vh = -0.5;
int main(void) {
    CD a = v15 + v2 * 1.0i, b = v3 + vh * 1.0i;
    CF fa = (CF)a, fb = (CF)b;
    P("addf", addf(fa, fb));
    P("mul", mul(a, b));
    P("quot", quot(a, b));
    P("quotf", quotf(fa, fb));
    P("many", many(a, b, a, b, a, fb, 7, 0.25));
    P("mix", mix(3, fa, 10, b, 4));
    CL la = a, lb = b;
    printf("ld %La\n", ld(3, la, 0.5, lb));
    P("conv_ld", conv_ld(la * 2));
    printf("vsum %a\n", vsum(2, fa, a, la, 5, fb, b, lb, 6));
    struct FF ff = swapff((struct FF){ fa, fb });
    P("ff.a", ff.a); P("ff.b", ff.b);
    struct DM dm = scaledm((struct DM){ a, 41 }, 4);
    printf("dm %d ", dm.tag); P("", dm.d);
    struct FD fd = mkfd(1.5f);
    printf("fd %a ", (double)fd.x); P("", fd.f);
    P("apply", apply(sub, a, b));
    volatile long double vl1 = 1.25L, vl2 = -3.0L, vl3 = 0.1L;
    CL l1 = vl1 + vl2 * 1.0il, l2 = vl3 - vl1 * 1.0il;
    PL("mull", mull(l1, l2));
    PL("quotl", quotl(l1, l2));
    PL("mkl", mkl(vl3, vl2));
    PL("many_l", many_l(l1, 3, 0.5, l2, l1));
    PL("applyl", applyl(subl, l1, l2));
    /* Discarded results and unused imaginary parts: 40 calls, then x87 work. */
    for (int i = 0; i < 20; i++) { mkl(i, i); (void)__real__ quotl(l1, l2); }
    printf("sum_mkl %La\n", sum_mkl(12));
    PL("after", l1 * vl3 + mull(l2, l2));
    return 0;
}
"#;

/// Complex values by value — arguments, results, and the libgcc
/// products and quotients, whose results come back like a complex
/// result — are SysV-specific: refused for other targets, like structs.
#[test]
fn complex_by_value_is_refused_for_other_abis() {
    let tmp = tmp_dir("target");
    let src = tmp.join("c.c");
    let compile = |code: &str| {
        std::fs::write(&src, code).unwrap();
        Command::new(frcc_bin()).args(["emit-object", "--target", "aarch64-unknown-linux-gnu", "-o"]).arg(tmp.join("c.o")).arg(&src).output().unwrap()
    };
    for code in [
        "double f(_Complex double z) { return __real__ z; }\n",
        "_Complex float f(float x) { return x; }\n",
        "void f(_Complex double *p, _Complex double *q) { *p *= *q; }\n",
        "void f(_Complex float *p, _Complex float *q) { *p /= *q; }\n",
        "_Complex long double f(long double x) { return x; }\n",
        "void f(_Complex long double *p) { *p = *p * *p; }\n",
    ] {
        let out = compile(code);
        assert_eq!(out.status.code(), Some(1), "{code}: {}", String::from_utf8_lossy(&out.stderr));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("complex values by value is only implemented for the x86-64 System V ABI"), "{err}");
    }
    // Complex arithmetic in memory, without a call, still cross-compiles.
    let out = compile("void f(_Complex double *p, _Complex double *q, double k) { *p = *p * k + *q - ~*q; }\n");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&tmp);
}

/// What is not implemented is a precise E0900.
#[test]
fn unimplemented_complex_forms_are_e0900() {
    let tmp = tmp_dir("e0900");
    let src = tmp.join("e.c");
    for (code, what) in [
        ("_Complex int z;\n", "complex integer types"),
        ("int f(void) { return __imag__ 2i; }\n", "imaginary integer constants"),
        ("_Imaginary double z;\n", "'_Imaginary' types"),
        ("_Atomic _Complex double z;\n", "an _Atomic complex type"),
        ("_Complex double z = (1.0 + 2.0i) * (3.0 + 4.0i);\n", "constant folding of a complex multiplication or division"),
    ] {
        std::fs::write(&src, code).unwrap();
        let out = Command::new(frcc_bin()).args(["emit-object", "-o"]).arg(tmp.join("e.o")).arg(&src).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{code}: {err}");
        assert!(err.contains("E0900") && err.contains(what), "{code}: {err}");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

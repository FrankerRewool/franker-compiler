// `_Complex long double` results (docs/COMPAT_AUDIT.md G13, stage C2,
// §39): the psABI class COMPLEX_X87 returns the real part in %st0 and
// the imaginary part in %st1 — from frcc's own functions (recursion, a
// conditional return, through a function pointer), from libgcc's
// __mulxc3 / __divxc3 (with C11 Annex G's recovery of infinities) and
// from the C library (cexpl & co.); discarded results and unused
// imaginary parts must leave the x87 stack empty. Also <complex.h>'s
// CMPLX, CMPLXF, CMPLXL (frcc's lib/include/complex.h: glibc defines them
// for gcc 4.7 and later only), also in static initializers, and the
// absence of __STDC_NO_COMPLEX__. The operands are volatile (gcc -O2
// would fold constant products and quotients with MPC). Expected output:
// gcc (-O0 and -O2 print the same).
// GCC: -std=gnu11
// OUT: complex types supported
// OUT: CMPLX          0x1p+0 -0x0p+0
// OUT: CMPLXF         0x1p+1 inf
// OUT: CMPLXL         0x0p+0 0xcp-2
// OUT: CMPLX(0,inf)   0x0p+0 inf
// OUT: 0+inf*I        -nan inf
// OUT: mk             0xap-3 -0xap-2
// OUT: mul            0x8.7p+0 0xfp-3
// OUT: quot           -0xa.fafafafafafafbp-4 -0x9.696969696969697p-4
// OUT: a*b            0x8.7p+0 0xfp-3
// OUT: a/b            -0xa.fafafafafafafbp-4 -0x9.696969696969697p-4
// OUT: 1/a            0xa.3d70a3d70a3d70ap-6 0xa.3d70a3d70a3d70ap-5
// OUT: a*=b           0x8.7p+0 0xfp-3
// OUT: a/=b           0xap-3 -0xap-2
// OUT: pw             0x8.5026p+5 0xb.fbep+3
// OUT: sel1           0xap-3 -0xap-2
// OUT: sel0           0xcp-4 -0xcp-2
// OUT: wrap 7
// OUT: wrap.z         -0x8.7p+0 0x9p-1
// OUT: use_parts 0x8.8p-1
// OUT: (inf+nani)*2   nan nan
// OUT: (infi)^2       -inf -nan
// OUT: 1/(0+0i)       inf -nan
// OUT: (inf+infi)/(1+i) inf inf
// OUT: (1+i)/inf      0x0p+0 0x0p+0
// OUT: cexpl          -0x8.621d19896fa39a7p-2 0x9.8f5e61b990da51ep-5
// OUT: csqrtl         0xb.60960d73845c408p-3 -0xe.10278adf210f22fp-4
// OUT: clogl          0x9.08099ed6a44a988p-3 0xa.9b464a8f4e7e4d2p-3
// OUT: cpowl          -0x9.70f8632cd25f916p+2 0xb.9e0b96ca6322032p+2
// OUT: conjl          0xap-3 0xap-2
// OUT: cprojl         inf -0x0p+0
// OUT: cabsl 0xc.5e8b8d03f1c5384p-2 cargl 0xa.9b464a8f4e7e4d2p-3
// OUT: after          0x8.fa51407da8345c9p+0 0xa.ddaa91e1219dc08p-2
// OUT: a*d            0xd.cp-1 -0xap-3
// OUT: f/a            0xc.ccccccccccccccdp-5 -0x0p+0
// OUT: (CL)(d*f)      0xbp-2 -0x8p-4
// OUT: eq 1 0
#include <complex.h>
#include <math.h>
#include <stdio.h>

#define PL(s, z) do { long double _Complex t_ = (z); printf("%-14s %La %La\n", s, creall(t_), cimagl(t_)); } while (0)
#define PD(s, z) printf("%-14s %a %a\n", s, creal(z), cimag(z))

typedef long double _Complex CL;
volatile long double va = 1.25L, vb = -2.5L, vc = 0.75L, vd = 3.0L, vinf = __builtin_infl(), vnan = __builtin_nanl(""), vzero = 0.0L, vone = 1.0L;

/* CMPLX (C11 7.3.9.3): the parts, without arithmetic; constant expressions. */
static double _Complex sc = CMPLX(1.0, -0.0);
static float _Complex scf = CMPLXF(2.0f, INFINITY);
static CL scl = CMPLXL(0.0L, 3.0L);

__attribute__((noinline)) CL mk(long double re, long double im) { return re + im * I; }
__attribute__((noinline)) CL mul(CL a, CL b) { return a * b; }
__attribute__((noinline)) CL quot(CL a, CL b) { return a / b; }
__attribute__((noinline)) static CL pw(CL z, int n) { return n == 0 ? 1 : z * pw(z, n - 1); }
__attribute__((noinline)) CL sel(int k, CL a, CL b) {
    if (k)
        return a;
    return ~b;
}
struct W { CL z; int tag; };
__attribute__((noinline)) struct W wrap(CL z) { struct W w = { mul(z, z), 7 }; return w; }
__attribute__((noinline)) long double use_parts(CL (*f)(long double, long double)) { return creall(f(va, vb)) + cimagl(f(vc, vd)); }

int main(void) {
#ifdef __STDC_NO_COMPLEX__
    puts("__STDC_NO_COMPLEX__ defined");
#else
    puts("complex types supported");
#endif
    PD("CMPLX", sc); printf("%-14s %a %a\n", "CMPLXF", (double)crealf(scf), (double)cimagf(scf)); PL("CMPLXL", scl);
    PD("CMPLX(0,inf)", CMPLX(0.0, INFINITY)); PD("0+inf*I", 0.0 + INFINITY * I);

    /* Results in %st0 (real part) and %st1 (imaginary part). */
    CL a = mk(va, vb), b = mk(vc, vd);
    PL("mk", a); PL("mul", mul(a, b)); PL("quot", quot(a, b)); PL("a*b", a * b); PL("a/b", a / b);
    PL("1/a", 1 / a);
    a *= b; PL("a*=b", a);
    a /= b; PL("a/=b", a);
    PL("pw", pw(b, 5)); PL("sel1", sel(1, a, b)); PL("sel0", sel(0, a, b));
    struct W w = wrap(b); printf("wrap %d\n", w.tag); PL("wrap.z", w.z);
    printf("use_parts %La\n", use_parts(mk));

    /* C11 Annex G recovery in __mulxc3 / __divxc3. */
    PL("(inf+nani)*2", mk(vinf, vnan) * mk(2, vzero));
    PL("(infi)^2", mk(vzero, vinf) * mk(vzero, vinf));
    PL("1/(0+0i)", vone / mk(vzero, vzero));
    PL("(inf+infi)/(1+i)", mk(vinf, vinf) / mk(vone, vone));
    PL("(1+i)/inf", mk(vone, vone) / mk(vinf, vzero));

    /* The C library's long double complex functions. */
    PL("cexpl", cexpl(b)); PL("csqrtl", csqrtl(a)); PL("clogl", clogl(b)); PL("cpowl", cpowl(a, b));
    PL("conjl", conjl(a)); PL("cprojl", cprojl(mk(vinf, vb)));
    printf("cabsl %La cargl %La\n", cabsl(b), cargl(b));

    /* Discarded results and unused imaginary parts leave the x87 stack
       empty: 60 calls, then more long double work. */
    for (int i = 0; i < 30; i++) {
        mk(i, -i);
        (void)creall(cexpl(mk(0, i)));
    }
    PL("after", a * b + cexpl(mk(vzero, vone)));

    /* With float and double complex values. */
    double _Complex d = 1.5 + 2.0 * I;
    float _Complex f = 0.5f - 1.0f * I;
    PL("a*d", a * d); PL("f/a", f / a); PL("(CL)(d*f)", (CL)(d * f));
    printf("eq %d %d\n", mul(a, b) == a * b, quot(a, b) != a / b);
    return 0;
}

// `_Complex float`, `_Complex double`, `_Complex long double`
// (docs/COMPAT_AUDIT.md G13): static initializers, gcc's rules for an
// operation with one real operand (computed on parts), products of two
// complex values (inline, libgcc's __muldc3 when a part is a NaN) and
// quotients (__divsc3 / __divdc3), infinities and NaNs, compound
// assignment, `++`, `__real__` / `__imag__` as lvalues, conversions to and
// from every arithmetic type, `==`, conditions, the calling convention
// (SSE registers, the stack, `long double` complex arguments in memory,
// variadic arguments, a struct member), `__builtin_complex`. Values in
// hexadecimal: exact. The operands of products and quotients are volatile
// (gcc -O2 would fold constant ones with MPC, correctly rounded). The NaN
// is `__builtin_nan("")`: frcc's bundled <math.h> defines `NAN` as
// `0.0f / 0.0f`, which frcc folds to -nan (COMPAT_AUDIT §38). Expected
// output: gcc.
// GCC: -std=gnu11
// OUT: sz             0x1p+0 0x1p+1
// OUT: sf             0x1.8p+1 0x0p+0
// OUT: sl             0xcp-3 -0xap-2
// OUT: sp             0x1p+0 0x1p+2
// OUT: sq             0x1.8p+1 0x1p+1
// OUT: sneg           -0x1p+0 -0x1p+1
// OUT: sconj          0x1p+0 -0x1p+1
// OUT: sreal          0x1.8p+1
// OUT: sfromint       0x1.cp+2 0x0p+0
// OUT: slc            0x8p-4 0x8p-5
// OUT: sarr           0x1p+0 0x0p+0
// OUT: sarr           0x0p+0 0x1p+1
// OUT: sarr           0x1.8p+1 0x1.8p+1
// OUT: ss x 42
// OUT: ss.f           0x1p+0 0x1p+0
// OUT: ss.d           -0x0p+0 -0x1p+1
// OUT: ss.l           0xcp-2 0x8p-1
// OUT: sc_eq 1
// OUT: sc_one 1 0
// OUT: sbuiltin       0x1.8p+0 -0x0p+0
// OUT: inf*I          -nan inf
// OUT: I*inf          -nan inf
// OUT: 1+inf*I        -nan inf
// OUT: (1+2i)/inf     0x0p+0 0x0p+0
// OUT: 1/(0+0i)       inf -nan
// OUT: (inf+i)(1+i)   inf inf
// OUT: -1*(0+0i)      -0x0p+0 -0x0p+0
// OUT: (0+0i)-(-1)    0x1p+0 0x0p+0
// OUT: -1-(0+0i)      -0x1p+0 -0x0p+0
// OUT: (nan+i)(1+i)   nan nan
// OUT: (inf+infi)/(1+i) inf inf
// OUT: (inf+nani)*2   nan nan
// OUT: (infi)^2       -inf -nan
// OUT: 2/(1+2i)       0x1.999999999999ap-2 -0x1.999999999999ap-1
// OUT: p+q            0x1p-1 0x1p-1
// OUT: p-q            0x1p+1 -0x1.6p+2
// OUT: p*q            0x1.a4p+2 0x1.68p+2
// OUT: p/q            -0x1.c3c3c3c3c3c3cp-1 -0x1.9191919191919p-3
// OUT: -p             -0x1.4p+0 0x1.4p+1
// OUT: ~p             0x1.4p+0 0x1.4p+1
// OUT: +p             0x1.4p+0 -0x1.4p+1
// OUT: conj           0x1.4p+0 0x1.4p+1
// OUT: p*2            0x1.4p+1 -0x1.4p+2
// OUT: 2*p            0x1.4p+1 -0x1.4p+2
// OUT: p/2            0x1.4p-1 -0x1.4p+0
// OUT: 3/p            0x1.eb851eb851eb8p-2 0x1.eb851eb851eb8p-1
// OUT: p+1            0x1.2p+1 -0x1.4p+1
// OUT: 1-p            -0x1p-2 0x1.4p+1
// OUT: pf*qf          0x1.a4p+2 0x1.68p+2
// OUT: pf/qf          -0x1.c3c3c4p-1 -0x1.919192p-3
// OUT: mulf           0x1.a4p+2 0x1.68p+2
// OUT: divf           -0x1.c3c3c4p-1 -0x1.919192p-3
// OUT: pf*q           0x1.a4p+2 0x1.68p+2
// OUT: pl+ql          0x8p-4 0x8p-4
// OUT: pl-ql          0x8p-2 -0xbp-1
// OUT: pl*2           0xap-2 -0xap-1
// OUT: 2*pl           0xap-2 -0xap-1
// OUT: pl/3           0xd.555555555555555p-5 -0xd.555555555555555p-4
// OUT: -pl            -0xap-3 0xap-2
// OUT: ~pl            0xap-3 0xap-2
// OUT: pl+pf          0xap-2 -0xap-1
// OUT: z+=1           0x1p+1 0x1p+1
// OUT: z-=q           0x1.6p+1 -0x1p+0
// OUT: z*=p           0x1.ep-1 -0x1.04p+3
// OUT: z/=q           -0x1.4fafafafafafbp+1 0x1.5f5f5f5f5f5f6p-2
// OUT: z*=2           -0x1.4fafafafafafbp+2 0x1.5f5f5f5f5f5f6p-1
// OUT: z/=4           -0x1.4fafafafafafbp+0 0x1.5f5f5f5f5f5f6p-3
// OUT: x+=z           0x1.b050505050505p+0
// OUT: x*=z           -0x1.1b70e457cb3ebp+1
// OUT: x/=z           0x1.a9098f38627bdp+0
// OUT: x-=z           0x1.7c5c9f740915cp+1
// OUT: iv+=           12
// OUT: z++ old        -0x1.4fafafafafafbp+0 0x1.5f5f5f5f5f5f6p-3
// OUT: z++ new        -0x1.3ebebebebebecp-2 0x1.5f5f5f5f5f5f6p-3
// OUT: --z            -0x1.4fafafafafafbp+0 0x1.5f5f5f5f5f5f6p-3
// OUT: z              -0x1.4fafafafafafbp+0 0x1.5f5f5f5f5f5f6p-3
// OUT: parts          0x1.4p+3 0x1.2bebebebebebfp+0
// OUT: real lv        0x1.8p+2 0x0p+0
// OUT: zf             0x1.4p+0 -0x1.8p+0
// OUT: int=2 bool=1,0,1,0
// OUT: dc->fc         0x1.4p+0 -0x1.4p+1
// OUT: dc->ldc        0xap-3 -0xap-2
// OUT: ldc->dc        0x1.4p+0 -0x1.4p+1
// OUT: ull 3000000000000000000
// OUT: i128 5 7766279631452241920
// OUT: from i128      0x1.81c8p+13 0x0p+0
// OUT: ldr 0xap-3
// OUT: eq 1 0 1 ne 1 0
// OUT: eq1 0 0 ne1 1 1
// OUT: p true
// OUT: zero false
// OUT: and 1 or 0 tern                -0x1.8p-1 0x1.8p+1
// OUT: elvis          -0x1.8p-1 0x1.8p+1
// OUT: add            0x1p-1 0x1p-1
// OUT: divd           -0x1.c3c3c3c3c3c3cp-1 -0x1.9191919191919p-3
// OUT: many           0x1.3p+3 0x1.8p+0
// OUT: sum_ld -0xap+0
// OUT: mkp            -0x1.8p+0 0x1.8p+2
// OUT: vsum 0x1.1606666666666p+9
// OUT: arr            0x1p-1 0x1p-1
// OUT: loc.d          0x1p+1 -0x1p+1
// OUT: memcpy         0x1.4p+0 -0x1.4p+1
// OUT: sizes 8 16 32 align 4 8 16
// OUT: cplx           0x1p+1 -0x1p+0
// OUT: crealf         -0x1.8p-1 0x1.8p+1
#include <complex.h>
#include <math.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>

#define PD(s, z) printf("%-14s %a %a\n", s, creal(z), cimag(z))
#define PF(s, z) printf("%-14s %a %a\n", s, (double)crealf(z), (double)cimagf(z))
#define PL(s, z) printf("%-14s %La %La\n", s, creall(z), cimagl(z))

/* Static initializers (constant folding on parts). */
static double complex sz = 1.0 + 2.0 * I;
static float complex sf = 3.0f;
static long double complex sl = 1.5L - 2.5L * I;
static double complex sp = 2.0 * (1.0 + 2.0 * I) - 1;
static double complex sq = (4.0 + 6.0i) / 2 + (1.0 - I);
static float complex sneg = -(1.0f + 2.0if);
static float complex sconj = ~(1.0f + 2.0if);
static double sreal = (3.0 + 4.0i);
static _Complex double sfromint = 7;
static long double complex slc = (float complex)(0.5f + 0.25if);
static double complex sarr[3] = {1.0, 2.0i, 3.0 + 3.0i};
struct S { char c; float complex f; double complex d; long double complex l; int tail; };
static struct S ss = {'x', 1.0f + 1.0if, -2.0i, 3.0L + 4.0Li, 42};
static int sc_eq = (1.0 + 2.0i) == (1.0 + 2.0i);
/* One part differs: `==` needs both parts equal, `!=` either unequal. */
static int sc_ne1 = (1.0 + 2.0i) != (1.0 + 3.0i), sc_eq1 = (1.0 + 2.0i) == (5.0 + 2.0i);
static _Complex double sbuiltin = __builtin_complex(1.5, -0.0);

volatile double vy = INFINITY, vn = __builtin_nan(""), vone = 1.0, vzero = 0.0, vm = -1.0, vtwo = 2.0;
/* Opaque operands: gcc -O2 would fold constant complex products and
   quotients with MPC (correctly rounded) where -O0 calls libgcc. */
volatile double vpr = 1.25, vpi = -2.5, vqr = -0.75, vqi = 3.0, vzr = 1.0, vzi = 2.0, vx = 3.0;
volatile float vfpr = 1.25f, vfpi = -2.5f, vfqr = -0.75f, vfqi = 3.0f;
volatile long double vlpr = 1.25L, vlpi = -2.5L, vlqr = -0.75L, vlqi = 3.0L;

__attribute__((noinline)) double complex add(double complex a, double complex b) { return a + b; }
__attribute__((noinline)) float complex mulf(float complex a, float complex b) { return a * b; }
__attribute__((noinline)) double complex divd(double complex a, double complex b) { return a / b; }
__attribute__((noinline)) float complex divf(float complex a, float complex b) { return a / b; }
/* Many arguments: SSE registers run out, the rest go on the stack. */
__attribute__((noinline)) double complex many(double complex a, double complex b, double complex c, double complex d, double complex e, float complex f, float complex g, double x) {
    return a + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + x;
}
/* `long double complex` arguments: in memory (class COMPLEX_X87). */
__attribute__((noinline)) long double sum_ld(long double complex a, int k, long double complex b) { return creall(a) + cimagl(a) * k + creall(b) - cimagl(b); }
struct P { double complex z; };
__attribute__((noinline)) struct P mkp(double complex z) { struct P p = { z * 2 }; return p; }
__attribute__((noinline)) double vsum(int n, ...) {
    va_list ap;
    va_start(ap, n);
    double s = 0;
    for (int i = 0; i < n; i++) {
        double complex z = va_arg(ap, double complex);
        float complex f = va_arg(ap, float complex);
        long double complex l = va_arg(ap, long double complex);
        s += creal(z) * 1000 + cimag(z) * 100 + crealf(f) * 10 + cimagf(f) + (double)creall(l) + (double)cimagl(l) / 10;
    }
    va_end(ap);
    return s;
}

int main(void) {
    double y = vy, n = vn, one = vone, zero = vzero, m = vm, two = vtwo;
    PD("sz", sz); PF("sf", sf); PL("sl", sl); PD("sp", sp); PD("sq", sq); PF("sneg", sneg); PF("sconj", sconj);
    printf("%-14s %a\n", "sreal", sreal); PD("sfromint", sfromint); PL("slc", slc);
    for (int i = 0; i < 3; i++) PD("sarr", sarr[i]);
    printf("ss %c %d\n", ss.c, ss.tail); PF("ss.f", ss.f); PD("ss.d", ss.d); PL("ss.l", ss.l);
    printf("sc_eq %d\n", sc_eq); printf("sc_one %d %d\n", sc_ne1, sc_eq1); PD("sbuiltin", sbuiltin);

    /* gcc's mixed real/complex rules. */
    double complex a = y * I; PD("inf*I", a);
    double complex b = I * y; PD("I*inf", b);
    double complex c = one + y * I; PD("1+inf*I", c);
    double complex d = (one + 2 * I) / y; PD("(1+2i)/inf", d);
    double complex e = one / (zero + 0 * I); PD("1/(0+0i)", e);
    double complex f = (y + one * I) * (one + one * I); PD("(inf+i)(1+i)", f);
    double complex g = m * (zero + zero * I); PD("-1*(0+0i)", g);
    double complex h = (zero + zero * I) - m; PD("(0+0i)-(-1)", h);
    double complex k = m - (zero + zero * I); PD("-1-(0+0i)", k);
    double complex r = (n + one * I) * (one + one * I); PD("(nan+i)(1+i)", r);
    double complex s = (y + y * I) / (one + one * I); PD("(inf+infi)/(1+i)", s);
    double complex t = (y + n * I) * (two + zero * I); PD("(inf+nani)*2", t);
    double complex u = (zero + y * I) * (zero + y * I); PD("(infi)^2", u);
    double complex w = two / (one + two * I); PD("2/(1+2i)", w);

    /* Ordinary values, every operator. */
    double complex p = vpr + vpi * I, q = vqr + vqi * I;
    PD("p+q", p + q); PD("p-q", p - q); PD("p*q", p * q); PD("p/q", p / q);
    PD("-p", -p); PD("~p", ~p); PD("+p", +p); PD("conj", conj(p));
    PD("p*2", p * 2); PD("2*p", 2 * p); PD("p/2", p / 2); PD("3/p", 3 / p); PD("p+1", p + 1); PD("1-p", 1 - p);
    float complex pf = vfpr + vfpi * I, qf = vfqr + vfqi * I;
    PF("pf*qf", pf * qf); PF("pf/qf", pf / qf); PF("mulf", mulf(pf, qf)); PF("divf", divf(pf, qf));
    PD("pf*q", pf * q); /* promoted to double complex */
    long double complex pl = vlpr + vlpi * I, ql = vlqr + vlqi * I;
    PL("pl+ql", pl + ql); PL("pl-ql", pl - ql); PL("pl*2", pl * 2); PL("2*pl", 2 * pl); PL("pl/3", pl / 3); PL("-pl", -pl); PL("~pl", ~pl);
    PL("pl+pf", pl + pf);

    /* Compound assignment, ++/--, parts as lvalues. */
    double complex z = vzr + vzi * I;
    z += 1; PD("z+=1", z); z -= q; PD("z-=q", z); z *= p; PD("z*=p", z); z /= q; PD("z/=q", z);
    z *= 2; PD("z*=2", z); z /= 4; PD("z/=4", z);
    double x = vx;
    x += z; printf("%-14s %a\n", "x+=z", x); x *= z; printf("%-14s %a\n", "x*=z", x); x /= z; printf("%-14s %a\n", "x/=z", x); x -= z; printf("%-14s %a\n", "x-=z", x);
    int iv = 10; iv += 2.5 + 1.0i; printf("%-14s %d\n", "iv+=", iv);
    double complex old = z++; PD("z++ old", old); PD("z++ new", z);
    old = --z; PD("--z", old); PD("z", z);
    __real__ z = 10; __imag__ z += 1; PD("parts", z);
    double xx = 5.0; __real__ xx = 6.0; printf("%-14s %a %a\n", "real lv", xx, __imag__ xx);
    float complex zf = 1.0f; zf *= pf; zf += 1.0i; PF("zf", zf);

    /* Conversions. */
    printf("int=%d bool=%d,%d,%d,%d\n", (int)(2.5 + 3.0 * I), (_Bool)(zero + one * I), (_Bool)(zero + zero * I), (_Bool)(n + zero * I), !(zero + one * I));
    float complex cf = p; PF("dc->fc", cf);
    long double complex cl = p; PL("dc->ldc", cl);
    double complex dl = pl; PD("ldc->dc", dl);
    unsigned long long ull = (unsigned long long)(3.0e18 + 1.0i); printf("ull %llu\n", ull);
    __int128 i128 = (1e20 + 2.0i); printf("i128 %llu %llu\n", (unsigned long long)(i128 >> 64), (unsigned long long)i128);
    double complex fi = (__int128)12345; PD("from i128", fi);
    long double ldr = pl; printf("ldr %La\n", ldr);

    /* Comparisons and conditions. */
    printf("eq %d %d %d ne %d %d\n", p == p, p == q, (1.0 + 0 * I) == one, p != q, p != p);
    double complex pre = vpr + vqi * I, pim = vqr + vpi * I; /* one part differs from p */
    printf("eq1 %d %d ne1 %d %d\n", p == pre, p == pim, p != pre, p != pim);
    if (p) puts("p true");
    if (!(zero + zero * I)) puts("zero false");
    printf("and %d or %d tern ", p && q, (zero + zero * I) || zero);
    PD("", zero ? p : q);
    double complex el = (zero + zero * I) ?: q; PD("elvis", el);

    /* Calls. */
    PD("add", add(p, q)); PD("divd", divd(p, q));
    PD("many", many(p, q, p, q, p, pf, qf, 0.5));
    printf("sum_ld %La\n", sum_ld(pl, 3, ql));
    struct P sp2 = mkp(q); PD("mkp", sp2.z);
    printf("vsum %a\n", vsum(2, p, pf, pl, q, qf, ql));
    double complex arr[2] = { p, q }; double complex *pp = arr; pp[1] += pp[0]; PD("arr", arr[1]);
    struct S loc = ss; loc.d *= loc.f; PD("loc.d", loc.d);
    double complex cpy; memcpy(&cpy, &p, sizeof cpy); PD("memcpy", cpy);
    printf("sizes %zu %zu %zu align %zu %zu %zu\n", sizeof(float complex), sizeof(double complex), sizeof(long double complex), _Alignof(float complex), _Alignof(double complex), _Alignof(long double complex));
    PD("cplx", __builtin_complex(two, m)); PF("crealf", crealf(qf) + cimagf(qf) * I);
    return 0;
}

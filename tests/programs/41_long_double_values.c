// `long double` values (docs/COMPAT_AUDIT.md, steps L4 and L5; both
// backends): x87 80-bit arithmetic that `double` cannot do, `L`
// constants, compares (NaN, signed zero), conversions with every integer
// type and with float and double, compound assignments, increments,
// conditions, arrays, struct members, parameters and results (on the
// stack, 16-byte aligned, with holes), variadic calls (glibc printf, own
// va_arg), libm (fabsl), recursion. Expected output: gcc 13 (-O0 and -O2
// agree).
// OUT: a 0x8.000000000000001p-3 1.00000000000000000010842
// OUT: arith 0x8p-66 0xa.aaaaaaaaaaaaaabp-5 0xc.000000000000002p-2 0x8p-3
// OUT: third 0.333333333333333333342 0.33333333333333331483 0.333333343
// OUT: sum10 0x8.000000000000001p-3 0x8.000000000000001p-3
// OUT: cmp 1 1 0 0 1 | 0 0 0 0 1 | 1 1 1
// OUT: nan 0 0 0 0 1 1 nan
// OUT: zero -0 0 1 0
// OUT: int -128 255 -32768 65535 -2147483648 4294967295 -9223372036854775808 18446744073709551615
// OUT: toint -2 2 127 -100000 4000000000 -4611686018427387903 9223372036854775809 1
// OUT: big 18446744073709551615 9223372036854775807 0x8.000000000000001p+60
// OUT: flt 0.100000000000000005551 0.100000001490116119385 1.00000012 0.1
// OUT: ops 7.5 6.5 13 3.25 4.25 -4.25 1
// OUT: stack 0xd.ap+2 0xdp+0 1001001.75
// OUT: va 6.5 2.75 x 3.5
// OUT: fact20 2432902008176640000 0x8.70ep+58
// OUT: fib 2880067194370816120 2880067194370816000
// OUT: struct 2.5 2.75 2.5 3.75
// OUT: limits 1.18973149535723176502e+4932 3.36210314311209350626e-4932 1.08420217248550443401e-19 64
#include <float.h>
#include <math.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>

typedef long double LD;

struct P {
    char tag;
    LD x;
    int n;
    LD y[2];
};

static LD g_sum;
LD g_arr[3];

static LD third(LD x) { return x / 3; }

static LD many(LD a, double d, LD b, int i, long l, LD c, char ch, LD e, float f) {
    return a + d + b * 2 + i + l + c * 4 + ch + e * 8 + f;
}

static LD stacked(long a1, long a2, long a3, long a4, long a5, long a6, long a7, LD x, long a8, LD y) {
    return x * 1000000 + a7 * 1000 + a8 + y + a1 + a2 + a3 + a4 + a5 + a6 - 21;
}

static LD vsum(int n, ...) {
    va_list ap;
    va_start(ap, n);
    LD s = 0;
    for (int i = 0; i < n; i++) {
        if (i % 2 == 0) {
            s += va_arg(ap, LD);
        } else {
            s += va_arg(ap, double);
        }
    }
    va_end(ap);
    return s;
}

static LD vpick(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    LD r = 0;
    for (const char *p = fmt; *p; p++) {
        if (*p == 'L') r = va_arg(ap, LD);
        else if (*p == 'd') (void)va_arg(ap, double);
        else (void)va_arg(ap, int);
    }
    va_end(ap);
    return r;
}

static LD fact(int n) { return n <= 1 ? 1 : n * fact(n - 1); }

static void scale(struct P *p, LD k) {
    p->x *= k;
    p->y[0] += p->x;
    p->y[1] = p->y[0] - k;
}

int main(void) {
    LD one = 1;
    LD a = one + 0x1p-63L;
    printf("a %La %.24Lg\n", a, a);
    printf("arith %La %La %La %La\n", a - one, third(one), a * 3 / 2 * 2, (a - 0x1p-63L) / one);
    LD t = third(1.0L);
    printf("third %.21Lg %.20g %.9g\n", t, (double)t, (float)t);

    LD s = 0;
    for (int i = 0; i < 10; i++) s += 0.1L;
    LD s2 = 0;
    for (int i = 0; i < 10; i++) s2 = s2 + 0.1L;
    printf("sum10 %La %La\n", s, s2);

    LD x = 2, y = 3;
    printf("cmp %d %d %d %d %d | ", x < y, x <= y, x > y, x >= y, x != y);
    printf("%d %d %d %d %d | ", y < x, y <= x, y == x, x == y - 0.5L, !(x != x));
    printf("%d %d %d\n", a > one, (double)a == (double)one, a != one);

    LD n = NAN;
    printf("nan %d %d %d %d %d %d %Lg\n", n < 1, n > 1, n <= n, n == n, n != n, isnan(n) != 0, fabsl(n));

    LD nz = -0.0L;
    printf("zero %Lg %Lg %d %d\n", nz, -nz, nz == 0, signbit(-nz) != 0);

    signed char c8 = -128;
    unsigned char u8 = 255;
    short i16 = -32768;
    unsigned short u16 = 65535;
    int i32 = -2147483647 - 1;
    unsigned u32 = 4294967295u;
    long i64 = -9223372036854775807L - 1;
    unsigned long u64 = 18446744073709551615UL;
    LD f8 = c8, fu8 = u8, f16 = i16, fu16 = u16, f32 = i32, fu32 = u32, f64 = i64, fu64 = u64;
    printf("int %.0Lf %.0Lf %.0Lf %.0Lf %.0Lf %.0Lf %.0Lf %.0Lf\n", f8, fu8, f16, fu16, f32, fu32, f64, fu64);

    LD m = -2.75L;
    signed char back8 = (signed char)127.9L;
    int back32 = (int)-100000.5L;
    unsigned ub32 = (unsigned)4000000000.75L;
    long bl = (long)-4611686018427387903.0L;
    unsigned long bul = (unsigned long)9223372036854775809.0L;
    _Bool bb = 0.25L;
    printf("toint %d %d %d %d %u %ld %lu %d\n", (int)m, (int)-m, back8, back32, ub32, bl, bul, bb);

    LD lu = (LD)u64;
    printf("big %lu %ld %La\n", (unsigned long)lu, (long)9223372036854775807.0L, (LD)(1UL << 63 | 1));

    double d = 0.1;
    float fl = 0.1f;
    LD ld = d, lf = fl;
    LD near = 1 + 0x1p-24L + 0x1p-60L;
    printf("flt %.21Lg %.21Lg %.9g %g\n", ld, lf, (float)near, (double)0.1L);

    LD v = 5;
    v += 2.5L;
    LD w = v;
    w--;
    LD z = v + w - 1;
    z /= 4;
    LD q = z;
    ++q;
    printf("ops %Lg %Lg %Lg %Lg %Lg %Lg %d\n", v, w, z * 4, z, q, -q, v > w ? 1 : 0);

    printf("stack %La %La %.2Lf\n", many(1, 2, 3, 4, 5, 6, 7, 0.5L, 1.5f) - 0, many(0, 0, 1, 0, 0, 2, 3, 0, 0), stacked(1, 2, 3, 4, 5, 6, 1, 1.0L, 1, 0.75L));

    char pick = 'x';
    printf("va %Lg %Lg %c %Lg\n", vsum(4, 1.5L, 2.0, 2.0L, 1.0), vpick("dLiL", 1.0, 3.5L, 7, 2.75L) + 0, pick, vpick("iLd", 1, 3.5L, 2.0));

    LD f20 = fact(20);
    printf("fact20 %.0Lf %.3La\n", f20, f20);

    LD fa = 0, fb = 1;
    double da = 0, db = 1;
    for (int i = 0; i < 90; i++) {
        LD fc = fa + fb;
        fa = fb;
        fb = fc;
        double dc = da + db;
        da = db;
        db = dc;
    }
    printf("fib %.0Lf %.0f\n", fa, da);

    struct P p;
    memset(&p, 0, sizeof p);
    p.x = 1.25L;
    p.y[0] = 0.25L;
    scale(&p, 2);
    g_sum += p.x;
    g_arr[1] = p.y[1];
    g_arr[2] = g_arr[1] * 2;
    printf("struct %Lg %Lg %Lg %Lg\n", g_sum, g_arr[1] + 2, g_arr[2] + p.n + 1, p.y[0] + p.y[1] - 0.75L + 1);

    printf("limits %.21Lg %.21Lg %.21Lg %d\n", LDBL_MAX, LDBL_MIN, LDBL_EPSILON, LDBL_MANT_DIG);
    return 0;
}

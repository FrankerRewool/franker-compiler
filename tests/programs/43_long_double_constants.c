// `long double` in constant expressions (docs/COMPAT_AUDIT.md, step L7):
// static data initialized with `long double` constants and constant
// expressions (globals, arrays, structs, local statics; 10 significant
// bytes, 6 zero), conversions folded with one rounding, saturation as gcc
// folds it, integer constant expressions (enum, array size, case label),
// and the library: glibc's printf formats, strtold, libm (sqrtl, sinl,
// fabsl, ldexpl, frexpl, fmodl, nanl, nexttoward, nextafterl, HUGE_VALL).
// Expected output: gcc 13 (-O0 and -O2).
// OUT: data 0xa.aaaaaaaaaaaaaabp-5 0x8.000000000000001p-3 0xc.cccccccccccdp-7 0xf.fffffffffffffffp+60
// OUT: conv 0x1.5555555555555p-2 0x1.000002p+0 2147483647 9223372036854775809
// OUT: table 0x8p-3 0xap-2 -0x0p+0 0xd.1ba8323fe558c61p+13284
// OUT: structs a 0xdp-2 7 b -0x9.249249249249249p-6 9
// OUT: bytes 00 00 00 00 00 00 00 a0 00 40 00 00 00 00 00 00
// OUT: ice 3 4 2 10 20
// OUT: static 0x9p-1
// OUT: fmt 0.33333333333333333334|3.333333333333333e+299|1|            -0.33333|1e-40       |
// OUT: strtold 0xc.90fdaa22168c235p-2 1
// OUT: libm 0xb.504f333f9de6484p-3 0.841470984807896507 0xa.aaaaaaaaaaaaaabp-5 0x8p+16380 333 0x9.24d692ca61be758p-4 0xc.cccccccccccccep-7
// OUT: hdr inf 1 1 0x1.0000000000001p+0 0xf.fffffffffffffffp-4 0x8.000000000000001p-3
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef long double LD;
struct C { char tag; LD v; short n; };

static LD third = 1.0L / 3;
LD tiny = 1 + 0x1p-63L;
static LD from_double = 0.1;
static LD from_u64 = 18446744073709551615UL;
static double demoted = 1.0L / 3;
static float once = 1 + 0x1p-24L + 0x1p-60L;
static int sat = (int)1e30L;
static unsigned long big = (unsigned long)(LD)0x8000000000000001UL;
LD table[4] = {1, 2.5L, -0.0L, 1e4000L};
struct C cs[2] = {{'a', 3.25L, 7}, {'b', -1.0L / 7, 9}};
enum { E3 = (int)3.99L, E4 = (int)(2.0L * 2) };
static char sized[(int)(10.0L / 4)];

static int classify(int k) {
    switch (k) {
    case (int)1.5L: return 10;
    case (int)(2 * 1.25L): return 20;
    default: return 0;
    }
}

static LD counter(void) {
    static LD acc = 0.5L;
    acc *= 3;
    return acc;
}

int main(void) {
    printf("data %La %La %La %La\n", third, tiny, from_double, from_u64);
    printf("conv %a %a %d %lu\n", demoted, (double)once, sat, big);
    printf("table %La %La %La %La\n", table[0], table[1], table[2], table[3]);
    printf("structs %c %La %d %c %La %d\n", cs[0].tag, cs[0].v, cs[0].n, cs[1].tag, cs[1].v, cs[1].n);
    unsigned char bytes[16];
    memcpy(bytes, &table[1], 16);
    printf("bytes");
    for (int i = 0; i < 16; i++) printf(" %02x", bytes[i]);
    printf("\n");
    printf("ice %d %d %d %d %d\n", E3, E4, (int)sizeof sized, classify(1), classify(2));
    counter();
    printf("static %La\n", counter());
    printf("fmt %.20Lf|%.15Le|%Lg|%20.5Lf|%-12.3Lg|\n", third, third * 1e300L, tiny, -third, 1e-40L);
    char *end;
    LD p = strtold("3.14159265358979323846264338327950288", &end);
    printf("strtold %La %d\n", p, *end == 0);
    int ex;
    LD m = frexpl(1e100L, &ex);
    printf("libm %La %.18Lg %La %La %d %La %La\n", sqrtl(2), sinl(1), fabsl(-third), ldexpl(1, 16383), ex, m, fmodl(10, 3.3L));
    printf("hdr %La %d %d %a %La %La\n", HUGE_VALL, isnan(nanl("")) != 0, isinf(HUGE_VALF) != 0, nexttoward(1.0, 2.0L), nexttowardl(1, 0), nextafterl(1, 2));
    return 0;
}

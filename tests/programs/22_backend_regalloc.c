/* Backend stress (M6): register pressure, values live across calls
 * (integers and doubles: SysV has no callee-saved XMM register, so the
 * doubles are split around the calls), scaled-index addresses of every
 * element size, adjacent volatile accesses, commutative operations whose
 * second operand dies, branches over long and short distances, narrow
 * loads extended where they are used (fused into one movzx/movsx, also
 * when volatile) and floats and 64-bit constants used in loops. The
 * expected lines were produced by gcc. */
// OUT: calls 62921 298125
// OUT: pressure 1110665401 -2045
// OUT: index 1912 30233 2147483647 9223372036854775807 3500
// OUT: volatile 3 7
// OUT: commute 194 4096
// OUT: branches 4950 12 10
// OUT: narrow 16896 2057536 -21 65 4294967295 -1
// OUT: consts 5005000 1234567890123 8999000000
// EXIT: 0
#include <stdio.h>

static int noinline_counter;
int bump(int x) { noinline_counter += x; return x + 1; }
double halve(double d) { return d / 2.0; }
/* Called through volatile pointers: real calls, never inlined. */
int (*volatile bump_p)(int) = bump;
double (*volatile halve_p)(double) = halve;

static long calls(void) {
    long acc = 0;
    double dacc = 0.0;
    int a = 1, b = 2, c = 3, d = 4, e = 5, f = 6, g = 7;
    double x = 1.5, y = 2.5, z = 3.5;
    for (int i = 0; i < 40; i++) {
        int t = bump_p(i);               /* a..g, x..z live across the call */
        double h = halve_p(x + y + z + i);
        acc += t + a + b + c + d + e + f + g;
        dacc += h + x * y - z;
        a += 1; b ^= i; c += b; d -= 1; e = e * 3 % 101; f += e; g = g + a - d;
        x += 0.25; y -= 0.125; z *= 1.0;
    }
    printf("calls %ld %ld\n", acc + noinline_counter, (long)(dacc * 1000));
    return acc;
}

static void pressure(void) {
    /* Sixteen values live through the whole loop: more than registers. */
    unsigned v0 = 1, v1 = 2, v2 = 3, v3 = 4, v4 = 5, v5 = 6, v6 = 7, v7 = 8;
    unsigned v8 = 9, v9 = 10, v10 = 11, v11 = 12, v12 = 13, v13 = 14, v14 = 15, v15 = 16;
    int neg = 0;
    for (int i = 0; i < 1000; i++) {
        v0 += v15; v1 += v0; v2 += v1; v3 += v2; v4 += v3; v5 += v4; v6 += v5; v7 += v6;
        v8 ^= v7; v9 += v8 >> 3; v10 += v9 & 255; v11 -= v10; v12 += v11 * 3; v13 ^= v12; v14 += v13 >> 5; v15 = v14 % 1000;
        neg -= (i & 3) - 1;
    }
    printf("pressure %u %d\n", v0 + v1 + v2 + v3 + v4 + v5 + v6 + v7 + v8 + v9 + v10 + v11 + v12 + v13 + v14 + v15, neg - 1545);
}

static void indexing(void) {
    signed char c8[64];
    short s16[64];
    int i32[64];
    long i64[64];
    double f64[64];
    for (int i = 0; i < 64; i++) {
        c8[i] = (signed char)(i * 3);
        s16[i] = (short)(i * 1000 - 32767 * (i == 63));
        i32[i] = i * 7;
        i64[i] = (long)i << 40;
        f64[i] = i * 0.5;
    }
    long sum = 0;
    for (int i = 1; i < 63; i++) sum += c8[i - 1] + c8[i + 1] + i32[i] - i32[i - 1];
    short s = s16[63] - (short)(s16[0] * 0);
    int mx = 0;
    for (int i = 0; i < 64; i++) if (i32[i] > mx) mx = i32[i];
    i32[5] = 2147483647;
    i64[7] = 9223372036854775807L;
    printf("index %ld %d %d %ld %ld\n", sum + mx * 0 + 0 * i64[1], s, i32[5], i64[7], (long)(f64[7] * 1000));
}

static void volatiles(void) {
    volatile int v = 3;
    int a = v;
    v = 7;
    int b = v;
    printf("volatile %d %d\n", a, b);
}

static void commute(void) {
    int keep = 97;
    int acc = 0;
    double d = 1.0, dk = 2.0;
    for (int i = 0; i < 12; i++) {
        int t = i * 2;
        acc = keep + t * 0 + (acc - acc);   /* keep stays live, t dies */
        d = dk * d;                         /* dk stays live, d dies */
    }
    printf("commute %d %ld\n", acc + keep, (long)d);
}

static int branches(int n) {
    int s = 0, small = 0, big = 0;
    for (int i = 0; i < n; i++) {
        s += i;
        if (i % 9 == 0) {
            /* A long body: the branch around it needs rel32. */
            small += 1;
            for (int k = 0; k < 3; k++) {
                big += (i * 31 + k * 17) % 7 == 0;
                big -= (i * 13 + k * 5) % 11 == 0;
                big += (i * 7 + k * 3) % 13 == 0;
                big += (i ^ k) % 5 == 0;
            }
        }
    }
    printf("branches %d %d %d\n", s, small, big);
    return s;
}

/* Every narrow type, signed and unsigned, extended to int and long right
 * after the load. */
static signed char sc[64];
static unsigned char uc[64];
static short ss[64];
static unsigned short us[64];
static int si[64];
static unsigned ui[64];
static volatile signed char vsc = -21;
static volatile unsigned short vus = 65;
static void narrow(void) {
    for (int i = 0; i < 64; i++) {
        sc[i] = (signed char)(i * 37 - 100);
        uc[i] = (unsigned char)(i * 37 - 100);
        ss[i] = (short)(i * 3000 - 90000);
        us[i] = (unsigned short)(i * 3000 - 90000);
        si[i] = i * -7;
        ui[i] = 0u - (unsigned)i;
    }
    long a = 0, b = 0;
    for (int i = 0; i < 64; i++) {
        a += sc[i] + (long)ss[i] - uc[i];
        b += us[i] + (long)si[i] * 0 + (unsigned long)(ui[i] == 0u - (unsigned)i);
    }
    (void)vsc;                         /* a volatile read whose value is unused */
    int x = vsc;                       /* sign extension of a volatile char */
    long y = vus;                      /* zero extension of a volatile short */
    unsigned long z = ui[1];           /* zero extension of a 32-bit load */
    long w = si[0] - 1;
    printf("narrow %ld %ld %d %ld %lu %ld\n", a, b, x, y, z, w);
}

/* Constants that no instruction takes as an immediate, used in loops. */
static void consts(void) {
    double d = 0;
    long big = 0, k = 0;
    for (int i = 0; i < 1000; i++) {
        d += 0.1 * i + 0.1;
        big = 1234567890123L + (big & 0);
        k += 9000000000L / 1000000 - 9;  /* folded: 8991 */
    }
    printf("consts %ld %ld %ld\n", (long)(d * 100), big, k * 1000 + 8000000);
}

int main(void) {
    calls();
    pressure();
    indexing();
    volatiles();
    commute();
    branches(100);
    narrow();
    consts();
    return 0;
}

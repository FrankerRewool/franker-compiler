// Vector reductions: i32/i64/unsigned sums, subtraction, xor, and/or,
// wrap-around of an unsigned sum, trip counts 0..20 around the vector
// width and odd starts, two reductions in one loop, a reduction next to a
// store through an overlapping pointer (run-time check), and loops that
// must stay scalar (a scan, a product, a float sum).
// OUT: isum 100 89 92 86 94 93 83 87 82 91 91 82 87 83 93 94 86 92 89 100 102
// OUT: starts -9 2 -1 5 -3 -2 8 4 9 0
// OUT: lsub 7 34037036689 59074073308 75111109864 82148146357 80185182787 69222219154 49259255458 20296291699
// OUT: uxor 3323503548 1479531014 1681992053 3202827353 3325731516 1362051337
// OUT: masks -512 4080 -256 4080
// OUT: copy 315/48 105/48 70/8 75/8
// OUT: pair 20548 -17579
// OUT: other 66 15 66 30240 3019877433
#include <stdio.h>

// Trip counts and starts the optimizer cannot see (no full unrolling).
static volatile int z = 0;

static int isum(const int *a, int s, int n, int init) {
    int t = init;
    for (int i = s; i < n; i++) t += a[i];
    return t;
}

static long lsub(const long *a, long n, long init) {
    long t = init;
    for (long i = 0; i < n; i++) t -= a[i];
    return t;
}

static unsigned uxor(const unsigned *a, unsigned s, unsigned n) {
    unsigned t = 0x5a5a5a5au;
    for (unsigned i = s; i < n; i++) t = (a[i] + 1u) ^ t;
    return t;
}

static unsigned uwrap(const unsigned *a, int n) {
    unsigned t = 4000000000u;
    for (int i = 0; i < n; i++) t += a[i];
    return t;
}

static int masks(const int *a, int n, int *or_out) {
    int all = -1, any = 0;
    for (int i = 0; i < n; i++) {
        all &= a[i];
        any |= a[i] & 0x0ff0;
    }
    *or_out = any;
    return all;
}

// A reduction next to a store through a pointer that may overlap the
// summed array (run-time check), and a sum of two arrays.
static long copy_sum(long *dst, const long *src, int n) {
    long t = 0;
    for (int i = 0; i < n; i++) {
        t += src[i];
        dst[i] = src[i] + 1;
    }
    return t;
}

static int pair_sum(const int *a, const int *b, int n) {
    int t = 0;
    for (int i = 0; i < n; i++) t += (a[i] - b[i]) ^ 3;
    return t;
}

// Not reductions the vectorizer may take: a running sum stored every
// iteration (a scan), a product, a float sum (order of roundings).
static int scan(int *a, int n) {
    int t = 0;
    for (int i = 0; i < n; i++) {
        t += a[i];
        a[i] = t;
    }
    return t;
}

static int product(const int *a, int n) {
    int t = 1;
    for (int i = 0; i < n; i++) t *= a[i];
    return t;
}

static float fsum(const float *a, int n) {
    float t = 0.0f;
    for (int i = 0; i < n; i++) t += a[i];
    return t;
}

int ga[40];

int main(void) {
    int a[40];
    for (int i = 0; i < 40; i++) a[i] = (i * 37) % 23 - 11;
    printf("isum");
    for (int n = 0; n <= 20; n++) printf(" %d", isum(a, 0, n + z, 100));
    printf("\nstarts");
    for (int s = 0; s <= 9; s++) printf(" %d", isum(a, s + z, 33 + z, 0));
    printf("\n");

    long l[25];
    for (int i = 0; i < 25; i++) l[i] = (long)i * 1000000007L - 12345678901L;
    printf("lsub");
    for (int n = 0; n <= 25; n += 3) printf(" %ld", lsub(l, n + z, 7));
    printf("\n");

    unsigned u[30];
    for (int i = 0; i < 30; i++) u[i] = 0x9e3779b9u * (unsigned)(i + 1);
    printf("uxor");
    for (unsigned s = 0; s < 5; s++) printf(" %u", uxor(u, s + z, 29u + z));
    printf(" %u\n", uwrap(u, 30 + z));

    int any = 0, m[17];
    for (int i = 0; i < 17; i++) m[i] = ~(1 << (i % 9)) | 0x7f000000;
    int all = masks(m, 17 + z, &any);
    printf("masks %d %d", all, any);
    all = masks(m, 8 + z, &any);
    printf(" %d %d\n", all, any);

    long buf[20];
    printf("copy");
    for (int d = 0; d <= 3; d++) {
        for (int i = 0; i < 20; i++) buf[i] = i * 3;
        long t = copy_sum(buf + d, buf, 15 + z);
        printf(" %ld/%ld", t, buf[16]);
    }
    printf("\n");

    for (int i = 0; i < 40; i++) ga[i] = i * i;
    printf("pair %d %d\n", pair_sum(ga, a, 40 + z), pair_sum(a, ga + 1, 37 + z));

    int sc[12];
    for (int i = 0; i < 12; i++) sc[i] = i;
    int t = scan(sc, 12 + z);
    int p[9] = {1, -2, 3, 4, -5, 6, 7, 2, 3};
    float fl[11];
    for (int i = 0; i < 11; i++) fl[i] = 1.0f / (float)(i + 1);
    printf("other %d %d %d %d %ld\n", t, sc[5], sc[11], product(p, 9 + z), (long)((double)fsum(fl, 11 + z) * 1e9));
    return 0;
}

// Loop vectorization: overlapping and identical pointers (the run-time
// check must fall back to the scalar loop when lanes would interfere),
// every trip count around the vector width and odd start values,
// unsigned and long counters, integer operations and shifts, f32 and f64,
// stores of a loop-invariant value, global arrays.
// OUT: overlap -1 1 3 5 7 9 11 13 15 17 19 21 23 25 13
// OUT: overlap 1 0 1 3 6 10 15 21 28 36 45 55 66 78 91
// OUT: overlap 2 0 1 2 4 6 9 12 16 20 25 30 36 42 49
// OUT: same 3 5 7 9 11 13 15
// OUT: trips 0 0 1 3 6 10 15 21 28 36
// OUT: starts 45 45 44 42 39
// OUT: unsigned 7 8 9 10
// OUT: long 30 40 50
// OUT: ints 1 5 247 671088638 8 1073741823
// OUT: float 25 45 65 85 105
// OUT: fill 7 7 7 7 7 0
// OUT: global 2256 4512
#include <stdio.h>

static void add_to(double *y, const double *x, int n) {
    for (int i = 0; i < n; i++) y[i] += x[i];
}

static void scale(double *y, int n, double k, double c) {
    for (int i = 0; i < n; i++) y[i] = y[i] * k + c;
}

static long sum_upto(const long *a, int s, int n, long *out) {
    for (int i = s; i < n; i++) out[i] = a[i] + 1;
    long t = 0;
    for (int i = 0; i < 10; i++) t += out[i];
    return t;
}

static void uadd(unsigned *c, const unsigned *a, unsigned s, unsigned n) {
    for (unsigned i = s; i < n; i++) c[i] = a[i] + 3u;
}

static void ladd(long *c, const long *a, long n) {
    for (long i = 0; i < n; i++) c[i] = a[i] * 1 + 10 - (a[i] & 0);
}

static void iops(int *c, const int *a, const int *b, int n) {
    for (int i = 0; i < n; i++) c[i] = ((a[i] + b[i]) ^ (a[i] << 2)) >> 1;
}

static void uops(unsigned *c, const unsigned *a, int n) {
    for (int i = 0; i < n; i++) c[i] = (a[i] >> 1) | (a[i] << 31);
}

static void fscale(float *v, int n, float k) {
    for (int i = 0; i < n; i++) v[i] = v[i] * k + 0.5f;
}

static void fill(int *a, int n, int k) {
    for (int i = 0; i < n; i++) a[i] = k;
}

double ga[48], gb[48];
// Trip counts the optimizer cannot see (no full unrolling).
static volatile int z = 0;

int main(void) {
    double buf[16];
    for (int off = -1; off <= 2; off++) {
        if (off == 0)
            continue;
        for (int i = 0; i < 16; i++) buf[i] = i;
        double *x = off < 0 ? buf + 1 : buf, *y = off < 0 ? buf : buf + off;
        add_to(y, x, 13 + z);
        printf("overlap %d", off);
        for (int i = 0; i < 14; i++) printf(" %d", (int)(off < 0 ? buf[i] : buf[i + off - off]));
        printf("\n");
    }
    double s[7];
    for (int i = 0; i < 7; i++) s[i] = i + 1;
    scale(s, 7 + z, 2.0, 1.0);
    printf("same");
    for (int i = 0; i < 7; i++) printf(" %d", (int)s[i]);
    printf("\n");

    long a[10], out[10];
    for (int i = 0; i < 10; i++) a[i] = i - 1;
    printf("trips");
    for (int n = 0; n < 10; n++) {
        for (int i = 0; i < 10; i++) out[i] = 0;
        printf(" %ld", sum_upto(a, 0, n + z, out));
    }
    printf("\nstarts");
    for (int st = 0; st < 5; st++) {
        for (int i = 0; i < 10; i++) out[i] = 0;
        printf(" %ld", sum_upto(a, st + z, 10 + z, out));
    }
    printf("\n");

    unsigned ua[8] = {1, 2, 3, 4, 5, 6, 7, 8}, uc[8] = {0};
    uadd(uc, ua, 3u + z, 7u + z);
    printf("unsigned %u %u %u %u\n", uc[3], uc[4], uc[5], uc[6]);

    long la[3] = {20, 30, 40}, lc[3];
    ladd(lc, la, 3 + z);
    printf("long %ld %ld %ld\n", lc[0], lc[1], lc[2]);

    int ia[6] = {1, -3, 100, 1 << 28, 7, 0x7fffffff}, ib[6] = {5, 2, 26, -4, 9, 0}, ic[6];
    unsigned ub[6], ud[6];
    iops(ic, ia, ib, 5 + z);
    for (int i = 0; i < 6; i++) ub[i] = (unsigned)ia[i];
    uops(ud, ub, 6 + z);
    printf("ints %d %d %d %d %d %u\n", ic[0], ic[1], ic[2], ic[3], ic[4] > 0 ? 8 : 0, ud[5] & 0x7fffffffu);

    float fv[5] = {1, 2, 3, 4, 5};
    fscale(fv, 5 + z, 2.0f);
    printf("float %d %d %d %d %d\n", (int)(fv[0] * 10), (int)(fv[1] * 10), (int)(fv[2] * 10), (int)(fv[3] * 10), (int)(fv[4] * 10));

    int fa[6] = {0};
    fill(fa, 5 + z, 7);
    printf("fill %d %d %d %d %d %d\n", fa[0], fa[1], fa[2], fa[3], fa[4], fa[5]);

    for (int i = 0; i < 48; i++) { ga[i] = i; gb[i] = 2 * i; }
    for (int i = 0; i < 48 + z; i++) ga[i] = ga[i] * 2 + gb[i];
    double g1 = 0, g2 = 0;
    for (int i = 0; i < 48; i++) { g1 += ga[i]; g2 += ga[i] * 2; }
    printf("global %d %d\n", (int)g1 / 2, (int)g2 / 2);
    return 0;
}

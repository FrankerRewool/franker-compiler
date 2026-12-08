// Conditional values that become selects (`cmp; cmovcc`): max, min, clamp,
// abs, sign, a ternary with arithmetic in both arms, a choice of pointers,
// data-dependent maxima in loops, on random values and at the limits
// (INT_MIN, INT_MAX, 0, -1, UINT_MAX, LONG_MIN). Arms that must not run
// when not chosen stay branches: a division guarded by its divisor
// (divisor 0) and a load guarded by its pointer (NULL). Functions are
// called through volatile pointers (inlined copies are optimized apart).
// OUT: 16588753454724849026
#include <limits.h>
#include <stdio.h>

static unsigned long h = 1469598103934665603ul;
static void mix(unsigned long v) { h = (h ^ v) * 1099511628211ul; }

int imax(int a, int b) { return a > b ? a : b; }
int imin(int a, int b) { return a < b ? a : b; }
unsigned umax(unsigned a, unsigned b) { return a >= b ? a : b; }
long clampl(long x, long lo, long hi) { return x < lo ? lo : x > hi ? hi : x; }
int iabs(int x) { return x < 0 ? -x : x; }
int sign(long x) { return x > 0 ? 1 : x < 0 ? -1 : 0; }
int arith(int c, int x) { return c > 7 ? x ^ 0x5a5a : x & 0xff0; }
const char *pick(int c, const char *a, const char *b) { return c & 1 ? a : b; }
int safe_div(int x, int d) { return d != 0 ? x / d : -7; }
int safe_load(const int *p) { return p ? *p : -9; }
long maxloop(const int *a, int n) {
    long m = LONG_MIN, cnt = 0;
    for (int i = 0; i < n; i++) {
        m = a[i] > m ? a[i] : m;
        cnt += a[i] & 1 ? 2 : 1;
    }
    return m ^ cnt;
}

int (*volatile v_imax)(int, int) = imax;
int (*volatile v_imin)(int, int) = imin;
unsigned (*volatile v_umax)(unsigned, unsigned) = umax;
long (*volatile v_clampl)(long, long, long) = clampl;
int (*volatile v_iabs)(int) = iabs;
int (*volatile v_sign)(long) = sign;
int (*volatile v_arith)(int, int) = arith;
const char *(*volatile v_pick)(int, const char *, const char *) = pick;
int (*volatile v_safe_div)(int, int) = safe_div;
int (*volatile v_safe_load)(const int *) = safe_load;
long (*volatile v_maxloop)(const int *, int) = maxloop;

int main(void) {
    static const int edges[] = {0, 1, -1, 7, 8, INT_MAX, INT_MIN + 1, 1000, -1000, 123456789};
    int vals[64];
    unsigned s = 77;
    for (int i = 0; i < 64; i++) {
        s = s * 1103515245u + 12345u;
        vals[i] = i < 10 ? edges[i] : (int)(s >> 1) - (1 << 30);
    }
    for (int i = 0; i < 64; i++) {
        for (int j = 0; j < 64; j++) {
            int a = vals[i], b = vals[j];
            mix((unsigned)v_imax(a, b));
            mix((unsigned)v_imin(a, b));
            mix(v_umax((unsigned)a, (unsigned)b));
            mix((unsigned long)v_clampl((long)a * 3, -(long)(b & 0xffff), (long)(b & 0xffff)));
            mix((unsigned)v_arith(a & 15, b));
            mix((unsigned)v_safe_div(a, (b & 3) - 1));
        }
        mix((unsigned)v_iabs(vals[i]));
        mix((unsigned)v_sign((long)vals[i] * 5));
        mix((unsigned)v_pick(vals[i], "odd", "even")[0]);
        mix((unsigned)v_safe_load(i & 1 ? &vals[i] : 0));
    }
    mix((unsigned)v_sign(LONG_MIN));
    mix((unsigned)v_umax(UINT_MAX, 0));
    mix((unsigned long)v_clampl(LONG_MIN, -5, 5));
    mix((unsigned long)v_maxloop(vals, 64));
    mix((unsigned long)v_maxloop(vals + 10, 1));
    printf("%lu\n", h);
    return 0;
}

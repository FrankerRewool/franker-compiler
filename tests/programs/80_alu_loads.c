/* Phase 6, R5 of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: a load whose
   only use is the integer operation or compare right after it becomes that
   instruction's memory operand (`add r, [m]`, `cmp [m], imm`). Each case
   below either is one (every operation, the load first in a commutative
   one, compares of every width with a constant and with a register, a
   select and a branch on such a compare, table lookups through an index
   under register pressure, carry chains) or must not be one (a store in
   between that writes the loaded object, a volatile load, a load used
   twice, the first operand of a subtract, a load followed by a compare of
   other values and used later: OpenSSL's `cms_rek_cb` failed to compile
   with that shape, and with a store in between it was wrong code), and
   every result is printed.
   The output is checked against gcc. */
#include <stdint.h>
#include <stdio.h>

#define NI __attribute__((noinline))

NI long add_m(const long *p, long x) { return x + p[1]; }
NI long add_first(const long *p, long x) { return p[2] + x; }
NI int sub_m(const int *p, int x) { return x - p[1]; }
NI int sub_first(const int *p, int x) { return p[1] - x; }
NI unsigned and_or_xor(const unsigned *p, unsigned x) { return ((x & p[0]) | p[1]) ^ p[2]; }
NI long mul_m(const long *p, long x) { return x * p[3]; }
NI int mul32(const int *p, int x) { return x * p[0]; }

/* The store may write the loaded object: the load stays before it. */
NI int alias(int *p, int *q, int x) {
    int a = *p;
    *q = 5;
    return x + a;
}
NI int vol(volatile int *p, int x) { return x + *p; }
NI long twice(const long *p, long x) {
    long a = *p;
    return (x + a) * a;
}

NI int cmp8(const signed char *p) { return *p > 7 ? 1 : *p < -7 ? -1 : 0; }
NI int cmpu8(const unsigned char *p) { return *p >= 200; }
NI int cmp16(const short *p) { return *p == -2 ? 3 : 4; }
NI int cmp32(const int *p, int x) { return x < p[2]; }
NI int cmp64(const long *p, long x) {
    if (x >= p[0]) return 11;
    return 22;
}
NI int cmpptr(void *const *p) { return p[1] == 0; }
NI long cmpbig(const long *p) { return p[0] == 0x123456789aLL ? 1 : 2; }
NI long sel(const unsigned *p, long a, long b) { return p[0] > 5u ? a : b; }

/* A compare of other values right after the load, the load used later:
   not fused (it must not be read after the store, nor as a register). */
NI long late(long *p, long a, long b) {
    long v = *p;
    long m = a < b ? a : b;
    *p = 7;
    return m + v;
}
struct holder {
    long *q;
};
NI int deref_if(int k, const struct holder *h) {
    const long *q = h->q;
    if (k == 3) return (int)q[2];
    return 1;
}

/* A loop with the compare at the bottom and a block argument. */
NI long count_until(const int *p, int stop) {
    long n = 0;
    for (int i = 0; p[i] != stop; i++) n += i;
    return n;
}

/* Table lookups through an index, with many values live at once (some of
   them, and some indexes, in memory). */
static uint32_t T0[256], T1[256], T2[256], T3[256];
NI uint32_t rounds(const uint32_t *in, int n) {
    uint32_t s0 = in[0], s1 = in[1], s2 = in[2], s3 = in[3];
    uint32_t k0 = in[4], k1 = in[5], k2 = in[6], k3 = in[7], k4 = in[8], k5 = in[9];
    for (int r = 0; r < n; r++) {
        uint32_t t0 = T0[s0 & 255] ^ T1[(s1 >> 8) & 255] ^ T2[(s2 >> 16) & 255] ^ T3[s3 >> 24] ^ k0;
        uint32_t t1 = T0[s1 & 255] ^ T1[(s2 >> 8) & 255] ^ T2[(s3 >> 16) & 255] ^ T3[s0 >> 24] ^ k1;
        uint32_t t2 = T0[s2 & 255] ^ T1[(s3 >> 8) & 255] ^ T2[(s0 >> 16) & 255] ^ T3[s1 >> 24] ^ k2;
        uint32_t t3 = T0[s3 & 255] ^ T1[(s0 >> 8) & 255] ^ T2[(s1 >> 16) & 255] ^ T3[s2 >> 24] ^ k3;
        s0 = t0 + k4;
        s1 = t1 - k5;
        s2 = t2 ^ (k4 + k5);
        s3 = t3 + (k0 ^ k3);
        k0 += in[r & 7];
        k3 ^= in[(r + 3) & 7];
    }
    return s0 ^ s1 ^ s2 ^ s3;
}

/* Carries: a + b with the carry out, over arrays (as BN code writes it). */
NI uint64_t add_words(uint64_t *r, const uint64_t *a, const uint64_t *b, int n) {
    uint64_t c = 0;
    for (int i = 0; i < n; i++) {
        uint64_t t = a[i] + c;
        c = t < c;
        uint64_t s = t + b[i];
        c += s < t;
        r[i] = s;
    }
    return c;
}

int main(void) {
    long l[4] = {7, 100, -40, 6};
    int i4[4] = {9, 30, 500, -1};
    unsigned u3[3] = {0xff00ff0u, 0x1010u, 0x5555aaaau};
    printf("ops %ld %ld %d %d %u %ld %d\n", add_m(l, 5), add_first(l, 5), sub_m(i4, 50), sub_first(i4, 50), and_or_xor(u3, 0x0f0f0f0fu), mul_m(l, -3), mul32(i4, 11));

    int x = 10;
    int r1 = alias(&x, &x, 1);
    printf("alias %d %d\n", r1, x);
    int y = 4;
    x = 10;
    int r2 = alias(&y, &x, 1);
    printf("alias2 %d %d %d\n", r2, x, y);
    volatile int v = 21;
    long t = 6;
    printf("vol %d twice %ld\n", vol(&v, 2), twice(&t, 4));

    signed char c8[3] = {8, -8, 0};
    unsigned char u8[2] = {200, 199};
    short s16[2] = {-2, 2};
    long l1[1] = {0x123456789aLL};
    void *pp[2] = {&x, 0};
    printf("cmp %d %d %d %d %d %d %d %d %d %d %d %ld %ld %ld %ld\n", cmp8(&c8[0]), cmp8(&c8[1]), cmp8(&c8[2]), cmpu8(&u8[0]), cmpu8(&u8[1]), cmp16(&s16[0]), cmp16(&s16[1]), cmp32(i4, 499), cmp32(i4, 500), cmp64(l, 7), cmp64(l, 6), (long)cmpptr(pp), cmpbig(l1), sel(u3, 1, 2), sel(u3 + 1, 3, 4));

    long z = 100, arr3[3] = {5, 6, 7};
    struct holder h = {arr3};
    long lr = late(&z, 4, 9);
    int d1 = deref_if(3, &h), d2 = deref_if(2, &h);
    printf("late %ld %ld %d %d\n", lr, z, d1, d2);

    int seq[8] = {4, 5, 6, 7, 8, 9, 10, 11};
    printf("loop %ld %ld\n", count_until(seq, 9), count_until(seq, 4));

    for (int k = 0; k < 256; k++) {
        T0[k] = (uint32_t)k * 0x01010101u;
        T1[k] = (uint32_t)k * 0x9e3779b1u;
        T2[k] = ((uint32_t)k << 13) ^ 0x5bd1e995u;
        T3[k] = (uint32_t)(k * k) ^ 0xdeadbeefu;
    }
    uint32_t in[10] = {1, 2, 3, 4, 0x11111111u, 0x22222222u, 0x33333333u, 0x44444444u, 0x55555555u, 0x66666666u};
    printf("rounds %08x %08x\n", rounds(in, 1), rounds(in, 10));

    uint64_t a[3] = {~0ull, ~0ull, 5}, b[3] = {1, 0, 7}, r[3];
    uint64_t co = add_words(r, a, b, 3);
    printf("carry %llu %llu %llu %llu\n", (unsigned long long)r[0], (unsigned long long)r[1], (unsigned long long)r[2], (unsigned long long)co);
    uint64_t a2[2] = {~0ull, ~0ull}, b2[2] = {~0ull, ~0ull};
    co = add_words(r, a2, b2, 2);
    printf("carry2 %llu %llu %llu\n", (unsigned long long)r[0], (unsigned long long)r[1], (unsigned long long)co);
    return 0;
}

// OUT: ops 105 -35 20 -20 1515566522 -18 99
// OUT: alias 11 5
// OUT: alias2 5 5 4
// OUT: vol 23 twice 60
// OUT: cmp 1 -1 0 1 0 3 4 1 0 11 22 1 1 1 3
// OUT: late 104 7 7 1
// OUT: loop 10 0
// OUT: rounds c0513c35 d3f34f4f
// OUT: carry 0 0 13 0
// OUT: carry2 18446744073709551614 18446744073709551615 1

/* Phase 6, R4a of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: a register
   that already holds a spill slot's value (loaded from it, or stored to it)
   and was not written since serves a later load of that slot. Each case
   puts many values live at once, so that pointers and counters are spilled
   and reloaded, and puts between two reloads of one slot what must or must
   not end the reuse: stores through the reloaded pointer, stores to local
   arrays next to the spill slots, calls, loop heads, a branch whose
   fall-through block reloads again, and a `switch` whose cases fall into
   each other (a jump table enters each case directly, not only from the
   case before it; `table_stores` has a case entered both ways that
   reloads what the case before it loaded). Every result is printed and
   checked against gcc. */
#include <stdint.h>
#include <stdio.h>

#define NI __attribute__((noinline))

static uint32_t ror(uint32_t x, int n) { return (x >> n) | (x << (32 - n)); }

/* sha256-like rounds, then eight updates of ctx->h through one pointer. */
struct ctx {
    uint32_t h[8];
    uint64_t n;
};
NI void block(struct ctx *c, const uint32_t *w, int rounds) {
    uint32_t a = c->h[0], b = c->h[1], d0 = c->h[2], d = c->h[3], e = c->h[4], f = c->h[5], g = c->h[6], h = c->h[7];
    for (int i = 0; i < rounds; i++) {
        uint32_t t1 = h + (ror(e, 6) ^ ror(e, 11) ^ ror(e, 25)) + ((e & f) ^ (~e & g)) + w[i & 15] + 0x428a2f98u * (uint32_t)i;
        uint32_t t2 = (ror(a, 2) ^ ror(a, 13) ^ ror(a, 22)) + ((a & b) ^ (a & d0) ^ (b & d0));
        h = g;
        g = f;
        f = e;
        e = d + t1;
        d = d0;
        d0 = b;
        b = a;
        a = t1 + t2;
    }
    c->h[0] += a;
    c->h[1] += b;
    c->h[2] += d0;
    c->h[3] += d;
    c->h[4] += e;
    c->h[5] += f;
    c->h[6] += g;
    c->h[7] += h;
    c->n += (uint64_t)rounds;
}

/* Local arrays next to the spill slots, written between reloads. */
NI long locals(const long *p, int n) {
    long x0 = p[0], x1 = p[1], x2 = p[2], x3 = p[3], x4 = p[4], x5 = p[5], x6 = p[6], x7 = p[7];
    long x8 = p[8], x9 = p[9], x10 = p[10], x11 = p[11], x12 = p[12], x13 = p[13];
    volatile long arr[6];
    long s = 0;
    for (int i = 0; i < n; i++) {
        arr[i % 6] = x0 * i + x7;
        s += p[i % 14] * x1;
        arr[(i + 1) % 6] = x2 ^ s;
        s += p[(i + 3) % 14] + arr[i % 6] + arr[(i + 1) % 6];
        x0 += x3;
        x3 ^= x5 + i;
        x7 -= x9;
        x9 += x11;
        x11 ^= x13;
        x13 += x2;
    }
    return s + x0 + x1 + x2 + x3 + x4 + x5 + x6 + x7 + x8 + x9 + x10 + x11 + x12 + x13;
}

static long calls_seen;
NI long bump(long v) {
    calls_seen += v;
    return v * 3;
}

/* A call between two uses of a spilled pointer (the call may leave
   anything in the caller-saved registers). */
NI long across_calls(long *p, long a, long b, long c, long d, long e, long f, long g) {
    long s = p[0] + a;
    p[1] = s;
    s += bump(p[2]);
    p[3] = s + b;
    s += bump(p[4] + c);
    p[5] = s ^ d;
    return s + a + b + c + d + e + f + g + p[1] + p[3] + p[5];
}

/* A branch: the fall-through block reloads what the block before it
   loaded; the other block is entered by a jump. */
NI long branches(long *p, long *q, int n, long k0, long k1, long k2, long k3, long k4) {
    long s = 0;
    for (int i = 0; i < n; i++) {
        long v = p[i] + k0;
        if (v & 1) {
            q[i] = v * k1;
            s += q[i] ^ k2;
        } else {
            q[i] = v + k3;
            s -= q[i] + k4;
        }
        p[i] = s;
        k0 += k1 ^ i;
        k1 += k2;
        k2 ^= k3 + i;
        k3 -= k4;
        k4 += 7;
    }
    return s + k0 + k1 + k2 + k3 + k4;
}

/* Cases that fall into each other: a jump table enters each case directly. */
NI long cases(long *p, int k, long a, long b, long c, long d, long e) {
    long x0 = p[0] * a, x1 = p[1] * b, x2 = p[2] * c, x3 = p[3] * d, x4 = p[4] * e, x5 = p[5] + a;
    long x6 = p[6] + b, x7 = p[7] + c, x8 = p[8] + d, x9 = p[9] + e, x10 = p[10] ^ a, x11 = p[11] ^ b;
    long r = 0;
    switch (k) {
    case 0:
        r += p[12] * x0;
        p[20] = r;
        /* fall through */
    case 1:
        r += p[13] * x1;
        p[21] = r;
        /* fall through */
    case 2:
        r += p[14] * x2;
        p[22] = r;
        /* fall through */
    case 3:
        r += p[15] * x3;
        p[23] = r;
        break;
    case 4:
        r += p[16] * x4;
        /* fall through */
    case 5:
        r += p[17] * x5;
        break;
    default:
        r = p[18];
    }
    return r + x0 + x1 + x2 + x3 + x4 + x5 + x6 + x7 + x8 + x9 + x10 + x11 + p[20] + p[21] + p[22] + p[23];
}

/* Cases without block parameters: the jump table enters each case's own
   block, which the case before falls into. Case 4 loads a spilled value
   into a register and case 5 loads it again: that second load must stay
   (entered from the table, the register holds something else). */
NI long table_stores(const long *p, long *q, int k) {
    long x0 = p[0] * 3, x1 = p[1] * 5, x2 = p[2] * 7, x3 = p[3] * 9;
    long y0 = p[4] * 11, y1 = p[5] * 13, y2 = p[6] * 15, y3 = p[7] * 17, y4 = p[8] * 19, y5 = p[9] * 21;
    long y6 = p[10] * 23, y7 = p[11] * 25, y8 = p[12] * 27, y9 = p[13] * 29, y10 = p[14] * 31, y11 = p[15] * 33;
    switch (k) {
    case 0:
        q[0] = x0;
        /* fall through */
    case 1:
        q[1] = x0 + x1;
        /* fall through */
    case 2:
        q[2] = x1 - x2;
        /* fall through */
    case 3:
        q[3] = x2;
        break;
    case 4:
        q[4] = x3;
        /* fall through */
    case 5:
        q[5] = x3 - x0;
        break;
    default:
        q[6] = x1;
    }
    long s = (y0 * y1 + y2 * y3) ^ (y4 * y5 + y6 * y7) ^ (y8 * y9 + y10 * y11);
    s += (y0 ^ y2 ^ y4 ^ y6 ^ y8 ^ y10) * (y1 ^ y3 ^ y5 ^ y7 ^ y9 ^ y11);
    return s + x0 + x1 + x2 + x3 + q[7];
}

int main(void) {
    struct ctx c = {{0x6a09e667u, 0xbb67ae85u, 0x3c6ef372u, 0xa54ff53au, 0x510e527fu, 0x9b05688cu, 0x1f83d9abu, 0x5be0cd19u}, 0};
    uint32_t w[16];
    for (int i = 0; i < 16; i++) w[i] = 0x01000193u * (uint32_t)(i + 1);
    block(&c, w, 64);
    block(&c, w, 5);
    printf("block %08x %08x %08x %08x %08x %08x %08x %08x %llu\n", c.h[0], c.h[1], c.h[2], c.h[3], c.h[4], c.h[5], c.h[6], c.h[7], (unsigned long long)c.n);

    long p[14];
    for (int i = 0; i < 14; i++) p[i] = 3 * i - 11;
    long l1 = locals(p, 1), l2 = locals(p, 40);
    printf("locals %ld %ld\n", l1, l2);

    long q[6] = {5, 0, 9, 0, 2, 0};
    long ac = across_calls(q, 1, 2, 3, 4, 5, 6, 7);
    printf("calls %ld %ld %ld %ld %ld\n", ac, q[1], q[3], q[5], calls_seen);

    long bp[10], bq[10];
    for (int i = 0; i < 10; i++) bp[i] = i * i - 7;
    long br = branches(bp, bq, 10, 1, 2, 3, 4, 5);
    printf("branches %ld %ld %ld %ld %ld\n", br, bp[9], bq[0], bq[5], bq[9]);

    long sum = 0;
    for (int k = -1; k <= 6; k++) {
        long cp[24];
        for (int i = 0; i < 24; i++) cp[i] = i + 2;
        long r = cases(cp, k, 3, -5, 7, 11, -13);
        sum = sum * 31 + r;
        printf("case %d %ld %ld %ld %ld %ld\n", k, r, cp[20], cp[21], cp[22], cp[23]);
    }
    printf("cases %ld\n", sum);

    long tp[16];
    for (int i = 0; i < 16; i++) tp[i] = 2 * i + 1;
    for (int k = -1; k <= 6; k++) {
        long tq[8] = {0, 0, 0, 0, 0, 0, 0, 100};
        long tr = table_stores(tp, tq, k);
        printf("table %d %ld %ld %ld %ld %ld %ld %ld %ld\n", k, tr, tq[0], tq[1], tq[2], tq[3], tq[4], tq[5], tq[6]);
    }
    return 0;
}

// OUT: block f57e731d 8940294d 6cebfdff e7efda09 cd721f2b 1445c2a9 e5d1f8c1 df0b63ac 69
// OUT: locals 105 -44882
// OUT: calls 169 6 35 52 14
// OUT: branches -78821 -79503 -2 -35 79065
// OUT: case -1 163 22 23 24 25
// OUT: case 0 2783 84 -141 307 1242
// OUT: case 1 2385 22 -225 223 1158
// OUT: case 2 3308 22 23 448 1383
// OUT: case 3 1988 22 23 24 935
// OUT: case 4 -1071 22 23 24 25
// OUT: case 5 333 22 23 24 25
// OUT: case 6 163 22 23 24 25
// OUT: cases 7025872582682
// OUT: table -1 1338274 0 0 0 0 0 0 15
// OUT: table 0 1338274 3 18 -20 35 0 0 0
// OUT: table 1 1338274 0 18 -20 35 0 0 0
// OUT: table 2 1338274 0 0 -20 35 0 0 0
// OUT: table 3 1338274 0 0 0 35 0 0 0
// OUT: table 4 1338274 0 0 0 0 63 60 0
// OUT: table 5 1338274 0 0 0 0 0 60 0
// OUT: table 6 1338274 0 0 0 0 0 0 15

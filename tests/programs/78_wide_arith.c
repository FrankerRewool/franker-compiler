/* Phase 4, R3 of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: `__int128`
   arithmetic, which irgen lowers to 64-bit halves (the high half of a
   64x64-bit product is FIR `umulhi`, one `mul` on franker-native; the carry
   of an addition is `lo < a`). Every operation is compared with a
   reference that works on two 64-bit halves without `__int128` and with
   other formulas (products from 32-bit pieces, the carry from the top bits,
   the borrow from Hacker's Delight 2-13, shifts with branches): products
   (64x64 unsigned and signed, 128x128, by constants, multiply-accumulate,
   both halves through pointers), additions and subtractions with carries,
   shifts by every count 0..127, comparisons, loops in the style of
   OpenSSL's `bn_mul_add_words` and 51-bit-limb field multiplication, and
   carries written in C (`c += l < t` as in the no-asm `bn_add_words`,
   borrows, counts of compares, 32-bit halves; R3b: `adc`/`sbb`). The
   inputs are the edge values 0, 1, 2, 2^32-1, 2^32, 2^63-1, 2^63, 2^64-2,
   2^64-1 (in either half of a 128-bit value: also 2^127 and 2^128-1) and
   random values. The hash of the results is checked against gcc. */
#include <stdio.h>

typedef unsigned long u64;
typedef long i64;
typedef unsigned __int128 u128;
typedef __int128 i128;

#define NI __attribute__((noinline))

static u64 state = 0x9E3779B97F4A7C15ul;
static u64 rnd(void)
{
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    return state * 0x2545F4914F6CDD1Dul;
}

static const u64 edges[] = {0, 1, 2, 0xfffffffful, 0x100000000ul, 0x7ffffffffffffffful, 0x8000000000000000ul, 0xfffffffffffffffeul, 0xfffffffffffffffful};
#define NE (int)(sizeof edges / sizeof edges[0])

static long bad;
static u64 hash = 0xcbf29ce484222325ul;
static void mix(u64 v)
{
    hash ^= v;
    hash *= 0x100000001b3ul;
}
static void check(int ok)
{
    if (!ok)
        bad++;
}
static void report(const char *what)
{
    printf("%s: bad %ld hash %016lx\n", what, bad, hash);
    bad = 0;
    hash = 0xcbf29ce484222325ul;
}

/* --- References: two halves, no __int128 --------------------------------- */

typedef struct {
    u64 lo, hi;
} w128;

static w128 w(u64 hi, u64 lo)
{
    w128 r = {lo, hi};
    return r;
}
static u128 to128(w128 a) { return (u128)a.hi << 64 | a.lo; }
static w128 from128(u128 a) { return w((u64)(a >> 64), (u64)a); }
static int eq(u128 a, w128 b) { return (u64)a == b.lo && (u64)(a >> 64) == b.hi; }

static w128 ref_mul(u64 a, u64 b)
{
    u64 a0 = a & 0xffffffff, a1 = a >> 32, b0 = b & 0xffffffff, b1 = b >> 32;
    u64 p00 = a0 * b0, p01 = a0 * b1, p10 = a1 * b0, p11 = a1 * b1;
    u64 mid = (p00 >> 32) + (p01 & 0xffffffff) + (p10 & 0xffffffff);
    return w(p11 + (p01 >> 32) + (p10 >> 32) + (mid >> 32), mid << 32 | (p00 & 0xffffffff));
}
/* The carry out of a + b: the top bit of the 65-bit sum, from halves. */
static u64 carry(u64 a, u64 b) { return ((a >> 1) + (b >> 1) + (a & b & 1)) >> 63; }
/* The borrow of a - b (Hacker's Delight 2-13). */
static u64 borrow(u64 a, u64 b) { return ((~a & b) | (~(a ^ b) & (a - b))) >> 63; }
static w128 ref_add(w128 a, w128 b) { return w(a.hi + b.hi + carry(a.lo, b.lo), a.lo + b.lo); }
static w128 ref_sub(w128 a, w128 b) { return w(a.hi - b.hi - borrow(a.lo, b.lo), a.lo - b.lo); }
static w128 ref_mul128(w128 a, w128 b)
{
    w128 p = ref_mul(a.lo, b.lo);
    return w(p.hi + a.lo * b.hi + a.hi * b.lo, p.lo);
}
static w128 ref_smul(i64 a, i64 b)
{
    w128 p = ref_mul((u64)a, (u64)b);
    if (a < 0)
        p.hi -= (u64)b;
    if (b < 0)
        p.hi -= (u64)a;
    return p;
}
static w128 ref_shl(w128 a, int n)
{
    if (n == 0)
        return a;
    if (n < 64)
        return w(a.hi << n | a.lo >> (64 - n), a.lo << n);
    return w(a.lo << (n - 64), 0);
}
static w128 ref_shr(w128 a, int n, int arith)
{
    u64 fill = arith && (a.hi >> 63) ? ~0ul : 0;
    if (n == 0)
        return a;
    if (n < 64)
        return w(a.hi >> n | (n ? fill << (64 - n) : 0), a.lo >> n | a.hi << (64 - n));
    if (n == 64)
        return w(fill, a.hi);
    return w(fill, a.hi >> (n - 64) | fill << (128 - n));
}
static int ref_ult(w128 a, w128 b) { return a.hi < b.hi || (a.hi == b.hi && a.lo < b.lo); }
static int ref_slt(w128 a, w128 b) { return (i64)a.hi < (i64)b.hi || (a.hi == b.hi && a.lo < b.lo); }

/* --- Products --------------------------------------------------------------- */

NI u64 mulhi(u64 a, u64 b) { return (u64)(((u128)a * b) >> 64); }
NI u128 mul64(u64 a, u64 b) { return (u128)a * b; }
NI u128 mac(u128 acc, u64 a, u64 b) { return acc + (u128)a * b; }
NI u128 mul128(u128 a, u128 b) { return a * b; }
NI i128 smul(i64 a, i64 b) { return (i128)a * b; }
NI u128 mul19(u64 a) { return (u128)a * 19; }
NI u128 mul_p2(u64 a) { return (u128)a * 4096; }
NI u128 mul_top(u64 a) { return (u128)a * 0x8000000000000000ul; }
NI u128 mul_m1(u64 a) { return (u128)a * 0xfffffffffffffffful; }
NI u128 mul_k(u64 a) { return (u128)a * 0x1000003D1ul; }
NI void lohi(u64 *lo, u64 *hi, u64 a, u64 b)
{
    u128 t = (u128)a * b;
    *lo = (u64)t;
    *hi = (u64)(t >> 64);
}
/* The low product used apart from the high one, and the product twice. */
NI u64 mixed(u64 a, u64 b) { return a * b + mulhi(a, b) + (u64)(((u128)a * b) >> 64) * 3; }

static void products(u64 a, u64 b, u64 c, u64 d)
{
    u128 r;
    u64 lo, hi;
    check(mulhi(a, b) == ref_mul(a, b).hi);
    mix(mulhi(a, b));
    r = mul64(a, b);
    check(eq(r, ref_mul(a, b)));
    mix((u64)r ^ (u64)(r >> 64));
    r = mac(to128(w(c, d)), a, b);
    check(eq(r, ref_add(w(c, d), ref_mul(a, b))));
    mix((u64)r + (u64)(r >> 64));
    r = mul128(to128(w(a, b)), to128(w(c, d)));
    check(eq(r, ref_mul128(w(a, b), w(c, d))));
    mix((u64)r * 3 + (u64)(r >> 64));
    r = (u128)smul((i64)a, (i64)b);
    check(eq(r, ref_smul((i64)a, (i64)b)));
    mix((u64)r - (u64)(r >> 64));
    check(eq(mul19(a), ref_mul(a, 19)));
    check(eq(mul_p2(a), ref_mul(a, 4096)));
    check(eq(mul_top(a), ref_mul(a, 0x8000000000000000ul)));
    check(eq(mul_m1(a), ref_mul(a, 0xfffffffffffffffful)));
    check(eq(mul_k(a), ref_mul(a, 0x1000003D1ul)));
    mix((u64)(mul19(a) >> 64) ^ (u64)mul_k(a) ^ (u64)(mul_m1(b) >> 64));
    lohi(&lo, &hi, a, b);
    check(lo == ref_mul(a, b).lo && hi == ref_mul(a, b).hi);
    check(mixed(a, b) == a * b + ref_mul(a, b).hi * 4);
    mix(lo ^ hi ^ mixed(a, b));
}

/* --- Additions, subtractions, negation ---------------------------------------- */

NI u128 add(u128 a, u128 b) { return a + b; }
NI u128 sub(u128 a, u128 b) { return a - b; }
NI u128 add64(u128 a, u64 b) { return a + b; }
NI u128 sub64(u128 a, u64 b) { return a - b; }
NI u128 neg(u128 a) { return -a; }
/* Three terms: two carries in a row. */
NI u128 add3(u128 a, u128 b, u128 c) { return a + b + c; }
NI u128 addsub(u128 a, u128 b, u128 c) { return a + b - c; }
/* Signed, without overflow: the operands are cut to 126 bits. */
NI i128 sadd(i128 a, i128 b) { return (a >> 2) + (b >> 2); }
NI i128 ssub(i128 a, i128 b) { return (a >> 2) - (b >> 2); }

static void sums(u64 a, u64 b, u64 c, u64 d)
{
    w128 x = w(a, b), y = w(c, d), z = w(b ^ c, a + d);
    u128 r;
    r = add(to128(x), to128(y));
    check(eq(r, ref_add(x, y)));
    mix((u64)r ^ (u64)(r >> 64));
    r = sub(to128(x), to128(y));
    check(eq(r, ref_sub(x, y)));
    mix((u64)r + (u64)(r >> 64));
    check(eq(add64(to128(x), d), ref_add(x, w(0, d))));
    check(eq(sub64(to128(x), d), ref_sub(x, w(0, d))));
    check(eq(neg(to128(x)), ref_sub(w(0, 0), x)));
    check(eq(add3(to128(x), to128(y), to128(z)), ref_add(ref_add(x, y), z)));
    check(eq(addsub(to128(x), to128(y), to128(z)), ref_sub(ref_add(x, y), z)));
    mix((u64)add3(to128(x), to128(y), to128(z)) ^ (u64)(neg(to128(x)) >> 64) ^ (u64)(addsub(to128(x), to128(y), to128(z)) >> 64));
    r = (u128)sadd((i128)to128(x), (i128)to128(y));
    check(eq(r, ref_add(ref_shr(x, 2, 1), ref_shr(y, 2, 1))));
    mix((u64)r ^ (u64)(r >> 64));
    r = (u128)ssub((i128)to128(x), (i128)to128(y));
    check(eq(r, ref_sub(ref_shr(x, 2, 1), ref_shr(y, 2, 1))));
    mix((u64)r - (u64)(r >> 64));
}

/* --- Shifts and comparisons ---------------------------------------------------- */

NI u128 shl(u128 a, int n) { return a << n; }
NI u128 shr(u128 a, int n) { return a >> n; }
NI i128 sar(i128 a, int n) { return a >> n; }
NI int ult(u128 a, u128 b) { return a < b; }
NI int ule(u128 a, u128 b) { return a <= b; }
NI int slt(i128 a, i128 b) { return a < b; }
NI int sge(i128 a, i128 b) { return a >= b; }
NI int equal(u128 a, u128 b) { return a == b; }

static void shifts(u64 a, u64 b)
{
    w128 x = w(a, b);
    for (int n = 0; n < 128; n++) {
        u128 l = shl(to128(x), n), r = shr(to128(x), n), s = (u128)sar((i128)to128(x), n);
        check(eq(l, ref_shl(x, n)));
        check(eq(r, ref_shr(x, n, 0)));
        check(eq(s, ref_shr(x, n, 1)));
        mix((u64)l ^ (u64)(r >> 64) ^ (u64)s * 7 ^ (u64)(s >> 64) * 5);
    }
}

static void compares(u64 a, u64 b, u64 c, u64 d)
{
    w128 x = w(a, b), y = w(c, d);
    int lt = ult(to128(x), to128(y)), le = ule(to128(x), to128(y)), s = slt((i128)to128(x), (i128)to128(y)),
        ge = sge((i128)to128(x), (i128)to128(y)), e = equal(to128(x), to128(y));
    check(lt == ref_ult(x, y));
    check(le == !ref_ult(y, x));
    check(s == ref_slt(x, y));
    check(ge == !ref_slt(x, y));
    check(e == (a == c && b == d));
    mix((u64)(lt | le << 1 | s << 2 | ge << 3 | e << 4));
}

/* --- Loops ------------------------------------------------------------------------ */

/* r[i] += a[i] * w with the carry, as `bn_mul_add_words` with `BN_ULLONG`. */
NI u64 mul_add_words(u64 *r, const u64 *a, int n, u64 wd)
{
    u64 c = 0;
    for (int i = 0; i < n; i++) {
        u128 t = (u128)a[i] * wd + r[i] + c;
        r[i] = (u64)t;
        c = (u64)(t >> 64);
    }
    return c;
}
static u64 ref_mul_add_words(u64 *r, const u64 *a, int n, u64 wd)
{
    u64 c = 0;
    for (int i = 0; i < n; i++) {
        w128 t = ref_add(ref_add(ref_mul(a[i], wd), w(0, r[i])), w(0, c));
        r[i] = t.lo;
        c = t.hi;
    }
    return c;
}

/* h = f * g mod 2^255 - 19 with 51-bit limbs (as `fe51_mul`, partly reduced). */
#define M51 0x7fffffffffffful
NI void fe_mul(u64 h[5], const u64 f[5], const u64 g[5])
{
    u64 g1 = g[1] * 19, g2 = g[2] * 19, g3 = g[3] * 19, g4 = g[4] * 19;
    u128 h0 = (u128)f[0] * g[0] + (u128)f[1] * g4 + (u128)f[2] * g3 + (u128)f[3] * g2 + (u128)f[4] * g1;
    u128 h1 = (u128)f[0] * g[1] + (u128)f[1] * g[0] + (u128)f[2] * g4 + (u128)f[3] * g3 + (u128)f[4] * g2;
    u128 h2 = (u128)f[0] * g[2] + (u128)f[1] * g[1] + (u128)f[2] * g[0] + (u128)f[3] * g4 + (u128)f[4] * g3;
    u128 h3 = (u128)f[0] * g[3] + (u128)f[1] * g[2] + (u128)f[2] * g[1] + (u128)f[3] * g[0] + (u128)f[4] * g4;
    u128 h4 = (u128)f[0] * g[4] + (u128)f[1] * g[3] + (u128)f[2] * g[2] + (u128)f[3] * g[1] + (u128)f[4] * g[0];
    h1 += (u64)(h0 >> 51);
    h2 += (u64)(h1 >> 51);
    h3 += (u64)(h2 >> 51);
    h4 += (u64)(h3 >> 51);
    h[0] = ((u64)h0 & M51) + (u64)(h4 >> 51) * 19;
    h[1] = (u64)h1 & M51;
    h[2] = (u64)h2 & M51;
    h[3] = (u64)h3 & M51;
    h[4] = (u64)h4 & M51;
}
static void ref_fe_mul(u64 h[5], const u64 f[5], const u64 g[5])
{
    u64 g19[5] = {g[0], g[1] * 19, g[2] * 19, g[3] * 19, g[4] * 19};
    w128 t[5];
    for (int k = 0; k < 5; k++) {
        t[k] = w(0, 0);
        for (int i = 0; i < 5; i++) {
            int j = k - i;
            t[k] = ref_add(t[k], j >= 0 ? ref_mul(f[i], g[j]) : ref_mul(f[i], g19[j + 5]));
        }
    }
    for (int k = 1; k < 5; k++)
        t[k] = ref_add(t[k], w(0, ref_shr(t[k - 1], 51, 0).lo));
    h[0] = (t[0].lo & M51) + ref_shr(t[4], 51, 0).lo * 19;
    for (int k = 1; k < 5; k++)
        h[k] = t[k].lo & M51;
}

/* The sum of products, both halves. */
NI u64 dot(const u64 *a, const u64 *b, int n, u64 *hi)
{
    u128 acc = 0;
    for (int i = 0; i < n; i++)
        acc += (u128)a[i] * b[i];
    *hi = (u64)(acc >> 64);
    return (u64)acc;
}

static void loops(void)
{
    u64 a[9], r[9], s[9], b[9];
    for (int round = 0; round < 400; round++) {
        int n = 1 + round % 9;
        for (int i = 0; i < 9; i++) {
            a[i] = round < 40 ? edges[(round + i) % NE] : rnd();
            b[i] = round < 40 ? edges[(round * 3 + i) % NE] : rnd();
            r[i] = s[i] = round < 20 ? 0xfffffffffffffffful : rnd();
        }
        u64 wd = round < 40 ? edges[round % NE] : rnd();
        u64 c1 = mul_add_words(r, a, n, wd), c2 = ref_mul_add_words(s, a, n, wd);
        check(c1 == c2);
        mix(c1);
        for (int i = 0; i < n; i++) {
            check(r[i] == s[i]);
            mix(r[i]);
        }
        u64 f[5], g[5], h[5], hr[5];
        for (int i = 0; i < 5; i++) {
            f[i] = (round < 20 ? ~0ul : rnd()) & 0xffffffffffffful;
            g[i] = (round < 10 ? ~0ul : rnd()) & 0xffffffffffffful;
        }
        fe_mul(h, f, g);
        ref_fe_mul(hr, f, g);
        for (int i = 0; i < 5; i++) {
            check(h[i] == hr[i]);
            mix(h[i]);
        }
        u64 hi, lo = dot(a, b, n, &hi);
        w128 acc = w(0, 0);
        for (int i = 0; i < n; i++)
            acc = ref_add(acc, ref_mul(a[i], b[i]));
        check(lo == acc.lo && hi == acc.hi);
        mix(lo ^ hi);
    }
}

/* --- Carries written in C (R3b) ---------------------------------------------- */

/* OpenSSL's no-asm `bn_add_words` and `bn_sub_words`. */
NI u64 add_words(u64 *r, const u64 *a, const u64 *b, int n)
{
    u64 c = 0;
    for (int i = 0; i < n; i++) {
        u64 t = a[i] + c;
        c = t < c;
        u64 l = t + b[i];
        c += l < t;
        r[i] = l;
    }
    return c;
}
NI u64 sub_words(u64 *r, const u64 *a, const u64 *b, int n)
{
    u64 c = 0;
    for (int i = 0; i < n; i++) {
        u64 t1 = a[i], t2 = b[i];
        r[i] = t1 - t2 - c;
        if (t1 != t2)
            c = t1 < t2;
    }
    return c;
}
static u64 ref_add_words(u64 *r, const u64 *a, const u64 *b, int n)
{
    u64 c = 0;
    for (int i = 0; i < n; i++) {
        w128 s = ref_add(ref_add(w(0, a[i]), w(0, b[i])), w(0, c));
        r[i] = s.lo;
        c = s.hi;
    }
    return c;
}
static u64 ref_sub_words(u64 *r, const u64 *a, const u64 *b, int n)
{
    u64 c = 0;
    for (int i = 0; i < n; i++) {
        w128 d = ref_sub(ref_sub(w(0, a[i]), w(0, b[i])), w(0, c));
        r[i] = d.lo;
        c = d.hi & 1;
    }
    return c;
}

/* Counts of compares: `k += a < x`, `k -= a > x` (32 bits). */
NI u64 count_below(const u64 *a, u64 x, int n)
{
    u64 k = 0;
    for (int i = 0; i < n; i++)
        k += a[i] < x;
    return k;
}
NI unsigned count_above32(const unsigned *a, unsigned x, int n)
{
    unsigned k = 100;
    for (int i = 0; i < n; i++)
        k -= a[i] > x;
    return k;
}

/* Three limbs: the middle one's carry goes into the top limb. */
NI void add192(u64 *r, const u64 *a, const u64 *b)
{
    u128 t = (u128)a[0] + b[0];
    r[0] = (u64)t;
    t = (t >> 64) + a[1] + b[1];
    r[1] = (u64)t;
    r[2] = a[2] + b[2] + (u64)(t >> 64);
}

/* A chain of products added and subtracted with many values live. */
NI u128 acc4(u128 s, u64 a, u64 b, u64 c, u64 d, u64 e, u64 f, u64 g, u64 h)
{
    s += (u128)a * b;
    s -= (u128)c * d;
    s += (u128)e * f;
    s -= (u128)g * h;
    return s + (u128)(a ^ h) - (u128)(c + f);
}
static w128 ref_acc4(w128 s, u64 a, u64 b, u64 c, u64 d, u64 e, u64 f, u64 g, u64 h)
{
    s = ref_add(s, ref_mul(a, b));
    s = ref_sub(s, ref_mul(c, d));
    s = ref_add(s, ref_mul(e, f));
    s = ref_sub(s, ref_mul(g, h));
    return ref_sub(ref_add(s, w(0, a ^ h)), w(0, c + f));
}

/* A 64-bit add and subtract from 32-bit halves. */
NI u64 add_32x2(unsigned alo, unsigned ahi, unsigned blo, unsigned bhi)
{
    unsigned lo = alo + blo;
    unsigned c = lo < alo;
    unsigned hi = ahi + bhi + c;
    return (u64)hi << 32 | lo;
}
NI u64 sub_32x2(unsigned alo, unsigned ahi, unsigned blo, unsigned bhi)
{
    unsigned lo = alo - blo;
    unsigned b = alo < blo;
    unsigned hi = ahi - bhi - b;
    return (u64)hi << 32 | lo;
}

static void carries(u64 a, u64 b, u64 c, u64 d)
{
    u64 x[4] = {a, b, c, d}, y[4] = {d, c ^ a, b, a + b}, r[4], s[4];
    u64 k = add_words(r, x, y, 4), kr = ref_add_words(s, x, y, 4);
    check(k == kr && r[0] == s[0] && r[1] == s[1] && r[2] == s[2] && r[3] == s[3]);
    mix(k ^ r[0] ^ r[3]);
    k = sub_words(r, x, y, 4);
    kr = ref_sub_words(s, x, y, 4);
    check(k == kr && r[0] == s[0] && r[1] == s[1] && r[2] == s[2] && r[3] == s[3]);
    mix(k + r[1] + r[2]);
    u64 below = 0;
    for (int i = 0; i < 4; i++)
        if (x[i] < b)
            below++;
    k = count_below(x, b, 4);
    check(k == below);
    mix(k);
    unsigned h[4] = {(unsigned)a, (unsigned)(a >> 32), (unsigned)b, (unsigned)c};
    unsigned above = 100;
    for (int i = 0; i < 4; i++)
        if (h[i] > (unsigned)d)
            above--;
    check(count_above32(h, (unsigned)d, 4) == above);
    mix(count_above32(h, (unsigned)d, 4));
    add192(r, x, y);
    w128 l0 = ref_add(w(0, x[0]), w(0, y[0]));
    w128 l1 = ref_add(ref_add(w(0, x[1]), w(0, y[1])), w(0, l0.hi));
    check(r[0] == l0.lo && r[1] == l1.lo && r[2] == x[2] + y[2] + l1.hi);
    mix(r[0] ^ r[1] ^ r[2]);
    u128 q = acc4(to128(w(c, d)), a, b, c, d, a ^ c, b + d, ~a, c);
    check(eq(q, ref_acc4(w(c, d), a, b, c, d, a ^ c, b + d, ~a, c)));
    mix((u64)q ^ (u64)(q >> 64));
    u64 p = add_32x2((unsigned)a, (unsigned)(a >> 32), (unsigned)b, (unsigned)(b >> 32));
    check(p == a + b);
    mix(p);
    p = sub_32x2((unsigned)a, (unsigned)(a >> 32), (unsigned)b, (unsigned)(b >> 32));
    check(p == a - b);
    mix(p);
}

int main(void)
{
    for (int i = 0; i < NE; i++)
        for (int j = 0; j < NE; j++)
            products(edges[i], edges[j], edges[(i + j) % NE], edges[(i * j) % NE]);
    for (int k = 0; k < 20000; k++) {
        u64 a = rnd(), b = rnd(), c = rnd(), d = rnd();
        products(a, b, c, d);
    }
    report("products");
    for (int i = 0; i < NE; i++)
        for (int j = 0; j < NE; j++)
            for (int k = 0; k < NE; k++)
                sums(edges[i], edges[j], edges[k], edges[(i + j + k) % NE]);
    for (int k = 0; k < 20000; k++) {
        u64 a = rnd(), b = rnd(), c = rnd(), d = rnd();
        sums(a, b, c, d);
    }
    report("sums");
    for (int i = 0; i < NE; i++)
        for (int j = 0; j < NE; j++)
            shifts(edges[i], edges[j]);
    for (int k = 0; k < 300; k++) {
        u64 a = rnd(), b = rnd();
        shifts(a, b);
    }
    report("shifts");
    for (int i = 0; i < NE; i++)
        for (int j = 0; j < NE; j++)
            for (int k = 0; k < NE; k++)
                compares(edges[i], edges[j], edges[k], edges[(j + k) % NE]);
    for (int k = 0; k < 20000; k++) {
        u64 a = rnd(), b = rnd();
        u64 c = k & 1 ? a : rnd();
        u64 d = k & 2 ? b : rnd();
        compares(a, b, c, d);
    }
    report("compares");
    loops();
    report("loops");
    for (int i = 0; i < NE; i++)
        for (int j = 0; j < NE; j++)
            for (int k = 0; k < NE; k++)
                carries(edges[i], edges[j], edges[k], edges[(i * k + j) % NE]);
    for (int k = 0; k < 20000; k++) {
        u64 a = rnd(), b = rnd();
        u64 c = k & 1 ? a : rnd();
        u64 d = k & 2 ? ~b : rnd();
        carries(a, b, c, d);
    }
    report("carries");
    return 0;
}
// OUT: products: bad 0 hash 2c9baf25b36350b9
// OUT: sums: bad 0 hash 79d66e33a7bebeb2
// OUT: shifts: bad 0 hash 63731de3fbf05407
// OUT: compares: bad 0 hash ffae9311f357bca3
// OUT: loops: bad 0 hash 6de65f347db4e73c
// OUT: carries: bad 0 hash af548b86bbb8a87c

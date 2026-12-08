/* Phase 2, R8 of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: one compare
   tested by several branches (franker-native recomputes it at each
   instead of `setcc` + `test`), and a compare also kept as a value (the
   branch reads the flags of its `cmp`), for every condition, signed and
   unsigned, 8 to 64 bits, and pointers; operands that are constants
   (small and 64-bit), live across calls, or among many live values in a
   loop; differences compared with zero (`cmp` instead of `sub`). All
   arithmetic that could overflow is unsigned. */
#include <stdio.h>

typedef unsigned long u64;

static u64 calls;
__attribute__((noinline)) long side(long x)
{
    calls = calls * 31 + (u64)x;
    return x;
}

/* `a OP b` tested by three branches, `a` and `b` used at the end (so the
   compare can be recomputed at each branch). */
#define TWO(T, tn, cn, OP)                                          \
    __attribute__((noinline)) long two_##tn##_##cn(T a, T b, int k) \
    {                                                               \
        long r = 0;                                                 \
        if (a OP b && (k & 1))                                      \
            r += 1;                                                 \
        if (a OP b && (k & 2))                                      \
            r += side(2);                                           \
        if (a OP b)                                                 \
            r += side(4);                                           \
        return (long)((u64)r * 3 + (u64)a - (u64)b);                \
    }
/* `a OP b` as a value and as a branch condition. */
#define VAL(T, tn, cn, OP)                                          \
    __attribute__((noinline)) long val_##tn##_##cn(T a, T b, int k) \
    {                                                               \
        int c = a OP b;                                             \
        long r = 0;                                                 \
        if (c)                                                      \
            r += side(k);                                           \
        return r + c * 10;                                          \
    }
#define CONDS(M, T, tn) M(T, tn, eq, ==) M(T, tn, ne, !=) M(T, tn, lt, <) M(T, tn, le, <=) M(T, tn, gt, >) M(T, tn, ge, >=)
#define TYPES(M) CONDS(M, signed char, sc) CONDS(M, unsigned char, uc) CONDS(M, short, ss) CONDS(M, unsigned short, us) \
    CONDS(M, int, si) CONDS(M, unsigned, ui) CONDS(M, long, sl) CONDS(M, u64, ul)
TYPES(TWO)
TYPES(VAL)

#define CALLS(T, tn, cn, OP) h = h * 1000003 ^ (u64)two_##tn##_##cn((T)x, (T)y, k) ^ (u64)val_##tn##_##cn((T)x, (T)y, k) << 7;

/* Pointers. */
__attribute__((noinline)) long ptrs(const char *p, const char *q, int k)
{
    long r = 0;
    if (p < q && (k & 1))
        r += side(1);
    if (p < q && (k & 2))
        r += 2;
    if (p == q)
        r += 8;
    if (p == q && k)
        r += side(16);
    return r + (q - p);
}

/* Constant operands: an immediate and a 64-bit constant. */
__attribute__((noinline)) long consts(long x, int k)
{
    long r = 0;
    if (x > 1000 && (k & 1))
        r += 1;
    if (x > 1000 && (k & 2))
        r += side(2);
    if (x == 0x123456789abcdefL && (k & 1))
        r += 4;
    if (x == 0x123456789abcdefL && (k & 2))
        r += side(8);
    return (long)((u64)r + (u64)x);
}

/* `packlen == 0` tested twice (OpenSSL's wpacket_intern_close), and a
   difference used only by its compare. */
__attribute__((noinline)) long diff(u64 a, u64 b, unsigned flags)
{
    u64 d = a - b;
    if (d == 0 && (flags & 1))
        return 0;
    if (d == 0 && (flags & 2))
        return 1;
    return (long)(d + (u64)side(3));
}
__attribute__((noinline)) int diff_only(int a, int b) { return (unsigned)a - (unsigned)b == 0 ? (int)side(5) : 7; }

/* Many values live in a loop: compares whose operands are spilled. */
__attribute__((noinline)) u64 many(const long *v, int n)
{
    u64 a0 = 1, a1 = 2, a2 = 3, a3 = 4, a4 = 5, a5 = 6, a6 = 7, a7 = 8, a8 = 9, a9 = 10, a10 = 11, a11 = 12;
    for (int i = 0; i < n; i++) {
        long x = v[i];
        if (x < (long)a3 && (i & 1))
            a0 += (u64)x;
        a1 ^= a0 * 3 + (u64)x;
        if (x < (long)a3)
            a2 += a1;
        a4 += (x >= (long)a5);
        if ((u64)x > a6 && (long)a7 > 0)
            a8 -= a4;
        if ((u64)x > a6)
            a9 ^= a8 + a10;
        a10 += a9 >> 3;
        if (a10 != a11 && (i & 2))
            a11 = a10 - a2;
        a3 = a3 * 5 + 1;
        a5 ^= a1;
        a6 += (u64)x;
        a7 = a7 * 7 - a0;
    }
    return a0 ^ a1 ^ a2 ^ a3 ^ a4 ^ a5 ^ a6 ^ a7 ^ a8 ^ a9 ^ a10 ^ a11;
}

static const long edges[] = {
    0, 1, -1, 2, 127, 128, -128, -129, 255, 256, 32767, 32768, -32768, 65535, 65536,
    2147483647L, 2147483648L, -2147483648L, 4294967295L, 1000, 1001, 0x123456789abcdefL,
    0x7fffffffffffffffL, -0x7fffffffffffffffL - 1,
};

int main(void)
{
    unsigned n = sizeof edges / sizeof edges[0];
    u64 h = 0;
    for (unsigned i = 0; i < n; i++)
        for (unsigned j = 0; j < n; j++)
            for (int k = 0; k < 4; k++) {
                long x = edges[i], y = edges[j];
                TYPES(CALLS)
            }
    printf("compares %016lx calls %016lx\n", h, calls);
    static const char buf[16];
    u64 p = 0;
    for (int i = 0; i < 4; i++)
        for (int j = 0; j < 4; j++)
            for (int k = 0; k < 4; k++)
                p = p * 31 + (u64)ptrs(buf + i * 3, buf + j * 3, k);
    printf("ptrs %016lx\n", p);
    u64 c = 0;
    for (unsigned i = 0; i < n; i++)
        for (int k = 0; k < 4; k++)
            c = c * 7 + (u64)consts(edges[i], k);
    printf("consts %016lx\n", c);
    u64 d = 0;
    for (unsigned i = 0; i < n; i++)
        for (unsigned j = 0; j < 4; j++)
            d = d * 13 + (u64)diff((u64)edges[i], (u64)edges[(i + j) % n] * (j & 1), j) + (u64)diff_only((int)edges[i], (int)edges[j]);
    printf("diff %016lx\n", d);
    printf("many %016lx\n", many(edges, (int)n));
    printf("calls %016lx\n", calls);
    return 0;
}
// OUT: compares 8b958a4b67e3b678 calls e2710e47afa76600
// OUT: ptrs b58c5e95e6b92c4c
// OUT: consts 017eb5f8a8925ebc
// OUT: diff a06760d74b202fe4
// OUT: many c8db3c34956ff111
// OUT: calls 619162a50ee2d0e6

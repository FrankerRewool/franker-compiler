/* Phase 3, R1 of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: rotates
   written as shifts and `|` (also `^`, `+`), for 8, 16, 32 and 64 bits,
   every count, compared with a bit-by-bit reference. Constant counts (a
   switch with one case per count), the variable counts `n` and `w - n`
   (only where C defines both shifts), the masked counts `n & (w-1)` and
   `-n & (w-1)` (any count), rotates right, counts converted from `int`
   (sign-extended) and `unsigned` (zero-extended), the guard of OpenSSL's
   `ROL64`, promoted 8- and 16-bit values, forms that are not rotates
   (they must keep their value), and loops the vectorizer may take. */
#include <stdio.h>

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long u64;

/* The reference: bit i goes to bit (i + n) mod w. */
__attribute__((noinline)) u64 ref_rotl(u64 x, unsigned n, unsigned w)
{
    u64 r = 0;
    n %= w;
    for (unsigned i = 0; i < w; i++)
        if ((x >> i) & 1)
            r |= (u64)1 << ((i + n) % w);
    return r;
}

#define L7(M) M(1) M(2) M(3) M(4) M(5) M(6) M(7)
#define L15(M) L7(M) M(8) M(9) M(10) M(11) M(12) M(13) M(14) M(15)
#define L31(M) L15(M) M(16) M(17) M(18) M(19) M(20) M(21) M(22) M(23) M(24) M(25) M(26) M(27) M(28) M(29) M(30) M(31)
#define L63(M) L31(M) M(32) M(33) M(34) M(35) M(36) M(37) M(38) M(39) M(40) M(41) M(42) M(43) M(44) M(45) M(46) M(47) \
    M(48) M(49) M(50) M(51) M(52) M(53) M(54) M(55) M(56) M(57) M(58) M(59) M(60) M(61) M(62) M(63)

/* Every form for type T of width W (LIST: the constant counts 1..W-1). */
#define FORMS(T, W, LIST)                                                                                   \
    __attribute__((noinline)) T or_const_##T(T x, int k)                                                    \
    {                                                                                                       \
        switch (k) {                                                                                        \
            LIST(OR_CASE_##T)                                                                               \
        }                                                                                                   \
        return x;                                                                                           \
    }                                                                                                       \
    __attribute__((noinline)) T xor_const_##T(T x, int k)                                                   \
    {                                                                                                       \
        switch (k) {                                                                                        \
            LIST(XOR_CASE_##T)                                                                              \
        }                                                                                                   \
        return x;                                                                                           \
    }                                                                                                       \
    __attribute__((noinline)) T add_const_##T(T x, int k)                                                   \
    {                                                                                                       \
        switch (k) {                                                                                        \
            LIST(ADD_CASE_##T)                                                                              \
        }                                                                                                   \
        return x;                                                                                           \
    }                                                                                                       \
    __attribute__((noinline)) T rotl_##T(T x, int n) { return (T)((x << n) | (x >> (W - n))); }            \
    __attribute__((noinline)) T rotr_##T(T x, unsigned n) { return (T)((x >> n) | (x << (W - n))); }       \
    __attribute__((noinline)) T rotl_mask_##T(T x, unsigned n) { return (T)((x << (n & (W - 1))) | (x >> (-n & (W - 1)))); } \
    __attribute__((noinline)) T rotr_mask_##T(T x, unsigned n) { return (T)((x >> (n & (W - 1))) | (x << ((W - n) & (W - 1)))); } \
    __attribute__((noinline)) T guard_##T(T x, int n)                                                       \
    {                                                                                                       \
        if (n == 0)                                                                                         \
            return x;                                                                                       \
        return (T)((x << n) | (x >> (W - n)));                                                              \
    }                                                                                                       \
    __attribute__((noinline)) T sel_##T(T x, int n) { return n == 0 ? x : (T)((x << n) | (x >> (W - n))); }

#define OR_CASE_u8(k) case k: return (u8)((x << k) | (x >> (8 - k)));
#define XOR_CASE_u8(k) case k: return (u8)((x << k) ^ (x >> (8 - k)));
#define ADD_CASE_u8(k) case k: return (u8)((x << k) + (x >> (8 - k)));
#define OR_CASE_u16(k) case k: return (u16)((x << k) | (x >> (16 - k)));
#define XOR_CASE_u16(k) case k: return (u16)((x << k) ^ (x >> (16 - k)));
#define ADD_CASE_u16(k) case k: return (u16)((x << k) + (x >> (16 - k)));
#define OR_CASE_u32(k) case k: return (x << k) | (x >> (32 - k));
#define XOR_CASE_u32(k) case k: return (x << k) ^ (x >> (32 - k));
#define ADD_CASE_u32(k) case k: return (x << k) + (x >> (32 - k));
#define OR_CASE_u64(k) case k: return (x << k) | (x >> (64 - k));
#define XOR_CASE_u64(k) case k: return (x << k) ^ (x >> (64 - k));
#define ADD_CASE_u64(k) case k: return (x << k) + (x >> (64 - k));

FORMS(u8, 8, L7)
FORMS(u16, 16, L15)
FORMS(u32, 32, L31)
FORMS(u64, 64, L63)

/* md32_common.inc's ROTATE (with its mask), and a 32-bit rotate with an
   `^` and a variable count (not a rotate for every count: kept). */
__attribute__((noinline)) u32 md32_rotate(u32 a, int n) { return ((a << n) | ((a & 0xffffffff) >> (32 - n))); }
__attribute__((noinline)) u32 xor_var(u32 a, int n) { return (a << n) ^ (a >> (32 - n)); }
/* Not rotates: a signed shift, counts that do not add up, two values. */
__attribute__((noinline)) int signed_shift(int a) { return (int)((unsigned)a << 7) | (a >> 25); }
__attribute__((noinline)) u32 wrong_sum(u32 a) { return (a << 7) | (a >> 24); }
__attribute__((noinline)) u32 two_values(u32 a, u32 b) { return (a << 7) | (b >> 25); }
__attribute__((noinline)) u32 short_mask(u32 a, unsigned n) { return (a << (n & 15)) | (a >> (-n & 15)); }
/* A promoted u8 shifted as a 32-bit value: a 32-bit rotate, truncated. */
__attribute__((noinline)) u8 sum32_u8(u8 x) { return (u8)((x << 3) | (x >> 29)); }

/* Loops (vectorized at -O3 where the backend can). */
__attribute__((noinline)) void loop32(u32 *a, int n)
{
    for (int i = 0; i < n; i++)
        a[i] = (a[i] << 7) | (a[i] >> 25);
}
__attribute__((noinline)) void loop64(u64 *a, int n)
{
    for (int i = 0; i < n; i++)
        a[i] = ((a[i] >> 19) | (a[i] << 45)) ^ a[i];
}
__attribute__((noinline)) void loop16(u16 *a, int n)
{
    for (int i = 0; i < n; i++)
        a[i] = (u16)((a[i] << 4) | (a[i] >> 12));
}
/* Many rotates live at once, variable counts (rcx). */
__attribute__((noinline)) u64 many(const u64 *v, int n, int k)
{
    u64 a = 1, b = 2, c = 3, d = 4, e = 5, f = 6, g = 7, h = 8;
    for (int i = 0; i < n; i++) {
        u64 x = v[i];
        unsigned s = (unsigned)(k + i);
        a ^= (x << (s & 63)) | (x >> (-s & 63));
        b += (a >> (s & 63)) | (a << (-s & 63));
        c ^= (b << 13) | (b >> 51);
        d += (u32)(((u32)c << (s & 31)) | ((u32)c >> (-s & 31)));
        e ^= (d << 1) | (d >> 63);
        f += (e >> 17) | (e << 47);
        g ^= (f << (s & 63)) | (f >> (-s & 63));
        h += g + a;
    }
    return a ^ b ^ c ^ d ^ e ^ f ^ g ^ h;
}

static u64 seed = 0x0123456789abcdefUL;
static u64 next(void)
{
    seed = seed * 6364136223846793005UL + 1442695040888963407UL;
    return seed ^ (seed >> 29);
}

static unsigned bad;
static u64 hash;
static void check(const char *what, unsigned w, u64 x, unsigned n, u64 got, u64 want)
{
    hash = hash * 1000003 ^ got;
    if (got != want && bad++ < 10)
        printf("FAIL %s w=%u x=%016lx n=%u: %016lx, want %016lx\n", what, w, x, n, got, want);
}

static const u64 edges[8] = {0, 1, 0x80, 0xff, 0x8000, 0xffff, 0x80000000UL, ~0UL};

#define RUN(T, W)                                                                                    \
    for (int t = 0; t < 40; t++) {                                                                   \
        u64 xx = t < 8 ? edges[t] : next();                                                          \
        T x = (T)xx;                                                                                 \
        for (int n = 0; n < W; n++) {                                                                \
            u64 l = ref_rotl(x, n, W), r = ref_rotl(x, W - n, W);                                    \
            if (n > 0) {                                                                             \
                check("or_const", W, x, n, or_const_##T(x, n), l);                                   \
                check("xor_const", W, x, n, xor_const_##T(x, n), l);                                 \
                check("add_const", W, x, n, add_const_##T(x, n), l);                                 \
            }                                                                                        \
            if (n > 0 || W < 32) /* (x >> 8 of a promoted u8 is defined) */                          \
                check("rotl", W, x, n, rotl_##T(x, n), l);                                           \
            if (n > 0) /* (x << 16 of a promoted u16 may overflow) */                                \
                check("rotr", W, x, n, rotr_##T(x, n), r);                                           \
            check("guard", W, x, n, guard_##T(x, n), l);                                             \
            check("sel", W, x, n, sel_##T(x, n), l);                                                 \
        }                                                                                            \
        for (unsigned n = 0; n < 3 * W + 5; n++) {                                                   \
            check("rotl_mask", W, x, n, rotl_mask_##T(x, n), ref_rotl(x, n, W));                     \
            check("rotr_mask", W, x, n, rotr_mask_##T(x, n), ref_rotl(x, W - n % W, W));             \
        }                                                                                            \
    }

int main(void)
{
    RUN(u8, 8)
    RUN(u16, 16)
    RUN(u32, 32)
    RUN(u64, 64)
    printf("forms: bad %u hash %016lx\n", bad, hash);
    hash = 0;
    for (int t = 0; t < 64; t++) {
        u32 x = (u32)next();
        for (int n = 1; n < 32; n++) {
            check("md32_rotate", 32, x, n, md32_rotate(x, n), ref_rotl(x, n, 32));
            check("xor_var", 32, x, n, xor_var(x, n), ref_rotl(x, n, 32));
        }
        check("signed_shift", 32, x, 7, (u32)signed_shift((int)x), (u32)(((u32)x << 7) | (u32)((int)x >> 25)));
        check("wrong_sum", 32, x, 7, wrong_sum(x), (x << 7) | (x >> 24));
        check("two_values", 32, x, 7, two_values(x, ~x), (x << 7) | (~x >> 25));
        for (unsigned n = 0; n < 40; n++)
            check("short_mask", 32, x, n, short_mask(x, n), (x << (n & 15)) | (x >> (-n & 15)));
        check("sum32_u8", 8, x, 3, sum32_u8((u8)x), (u8)((u8)x << 3));
    }
    printf("others: bad %u hash %016lx\n", bad, hash);
    static u32 a32[67];
    static u64 a64[67], v[100];
    static u16 a16[67];
    for (int i = 0; i < 67; i++)
        a32[i] = (u32)next(), a64[i] = next(), a16[i] = (u16)next();
    for (int i = 0; i < 100; i++)
        v[i] = next();
    hash = 0;
    for (int r = 0; r < 3; r++) {
        loop32(a32, 67);
        loop64(a64, 67);
        loop16(a16, 67);
    }
    for (int i = 0; i < 67; i++)
        hash = hash * 31 + a32[i] + a64[i] + a16[i];
    printf("loops: %016lx\n", hash);
    printf("many: %016lx %016lx\n", many(v, 100, 0), many(v, 100, 37));
    return 0;
}
// OUT: forms: bad 0 hash 6d8465ed13c859a2
// OUT: others: bad 0 hash 36de822a42c7ac4b
// OUT: loops: d2b049b41ee007a7
// OUT: many: 819c79354fdc1a9b 5e97b8d84814cc2a

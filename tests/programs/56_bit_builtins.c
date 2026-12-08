// GNU bit-operation builtins (docs/COMPAT_AUDIT.md G7): `__builtin_clz`,
// `ctz`, `popcount`, `parity`, `ffs`, `clrsb` (int, long and long long forms)
// and `bswap16/32/64`, on constants the front end folds, on values only known
// at run time, and over a long pseudo-random sweep. Expected output: gcc.
// GCC: -std=gnu11
// OUT: folded: 15 16 16 64 1 7 28 3412 78563412 0807060504030201 63
// OUT: 32 00000000: clz -1 ctz -1 pop 0 par 0 ffs 0 clrsb 31 bswap 00000000 bswap16 0000
// OUT: 32 00000001: clz 31 ctz 0 pop 1 par 1 ffs 1 clrsb 30 bswap 01000000 bswap16 0100
// OUT: 32 00000002: clz 30 ctz 1 pop 1 par 1 ffs 2 clrsb 29 bswap 02000000 bswap16 0200
// OUT: 32 00000003: clz 30 ctz 0 pop 2 par 0 ffs 1 clrsb 29 bswap 03000000 bswap16 0300
// OUT: 32 0000007f: clz 25 ctz 0 pop 7 par 1 ffs 1 clrsb 24 bswap 7f000000 bswap16 7f00
// OUT: 32 00000080: clz 24 ctz 7 pop 1 par 1 ffs 8 clrsb 23 bswap 80000000 bswap16 8000
// OUT: 32 000000ff: clz 24 ctz 0 pop 8 par 0 ffs 1 clrsb 23 bswap ff000000 bswap16 ff00
// OUT: 32 00000100: clz 23 ctz 8 pop 1 par 1 ffs 9 clrsb 22 bswap 00010000 bswap16 0001
// OUT: 32 0000ffff: clz 16 ctz 0 pop 16 par 0 ffs 1 clrsb 15 bswap ffff0000 bswap16 ffff
// OUT: 32 00010000: clz 15 ctz 16 pop 1 par 1 ffs 17 clrsb 14 bswap 00000100 bswap16 0000
// OUT: 32 00ff00ff: clz 8 ctz 0 pop 16 par 0 ffs 1 clrsb 7 bswap ff00ff00 bswap16 ff00
// OUT: 32 12345678: clz 3 ctz 3 pop 13 par 1 ffs 4 clrsb 2 bswap 78563412 bswap16 7856
// OUT: 32 7fffffff: clz 1 ctz 0 pop 31 par 1 ffs 1 clrsb 0 bswap ffffff7f bswap16 ffff
// OUT: 32 80000000: clz 0 ctz 31 pop 1 par 1 ffs 32 clrsb 0 bswap 00000080 bswap16 0000
// OUT: 32 80000001: clz 0 ctz 0 pop 2 par 0 ffs 1 clrsb 0 bswap 01000080 bswap16 0100
// OUT: 32 deadbeef: clz 0 ctz 0 pop 24 par 0 ffs 1 clrsb 1 bswap efbeadde bswap16 efbe
// OUT: 32 fffffffe: clz 0 ctz 1 pop 31 par 1 ffs 2 clrsb 30 bswap feffffff bswap16 feff
// OUT: 32 ffffffff: clz 0 ctz 0 pop 32 par 0 ffs 1 clrsb 31 bswap ffffffff bswap16 ffff
// OUT: 64 0000000000000000: clz -1 ctz -1 pop 0 par 0 ffs 0 clrsb 63 bswap 0000000000000000
// OUT: 64 0000000000000001: clz 63 ctz 0 pop 1 par 1 ffs 1 clrsb 62 bswap 0100000000000000
// OUT: 64 0000000000000002: clz 62 ctz 1 pop 1 par 1 ffs 2 clrsb 61 bswap 0200000000000000
// OUT: 64 0000000000000080: clz 56 ctz 7 pop 1 par 1 ffs 8 clrsb 55 bswap 8000000000000000
// OUT: 64 00000000ffffffff: clz 32 ctz 0 pop 32 par 0 ffs 1 clrsb 31 bswap ffffffff00000000
// OUT: 64 0000000100000000: clz 31 ctz 32 pop 1 par 1 ffs 33 clrsb 30 bswap 0000000001000000
// OUT: 64 0102030405060708: clz 7 ctz 3 pop 13 par 1 ffs 4 clrsb 6 bswap 0807060504030201
// OUT: 64 7fffffffffffffff: clz 1 ctz 0 pop 63 par 1 ffs 1 clrsb 0 bswap ffffffffffffff7f
// OUT: 64 8000000000000000: clz 0 ctz 63 pop 1 par 1 ffs 64 clrsb 0 bswap 0000000000000080
// OUT: 64 8000000000000001: clz 0 ctz 0 pop 2 par 0 ffs 1 clrsb 0 bswap 0100000000000080
// OUT: 64 deadbeefcafebabe: clz 0 ctz 1 pop 46 par 0 ffs 2 clrsb 1 bswap bebafecaefbeadde
// OUT: 64 fffffffffffffffe: clz 0 ctz 1 pop 63 par 1 ffs 2 clrsb 62 bswap feffffffffffffff
// OUT: 64 ffffffffffffffff: clz 0 ctz 0 pop 64 par 0 ffs 1 clrsb 63 bswap ffffffffffffffff
// OUT: 64 00000000ffff0000: clz 32 ctz 16 pop 16 par 0 ffs 17 clrsb 31 bswap 0000ffff00000000
// OUT: single bits: 796440445884914672
// OUT: sweep[0] = 10416139372549108374
// OUT: sweep[1] = 88062
// OUT: sweep[2] = 161661
// OUT: sweep[3] = 21507
// OUT: sweep[4] = 860173
// OUT: sweep[5] = 26404
// OUT: sweep[6] = 3849756
// OUT: sweep[7] = 28486583
// OUT: table: 32988
#include <stdio.h>
#include <limits.h>

typedef unsigned long long u64;

static u64 rng = 88172645463325252ull;
static u64 next(void) {
    rng ^= rng << 13;
    rng ^= rng >> 7;
    rng ^= rng << 17;
    return rng;
}

// Constant expressions: the folded values are checked against the run-time ones below.
enum {
    K_CLZ = __builtin_clz(0x00010000u),
    K_CTZ = __builtin_ctz(0x00010000u),
    K_POP = __builtin_popcount(0xf0f0f0f0u),
    K_POPLL = __builtin_popcountll(0xffffffffffffffffull),
    K_PAR = __builtin_parity(7u),
    K_FFS = __builtin_ffs(0x40),
    K_CLRSB = __builtin_clrsb(-8),
    K_BSWAP16 = __builtin_bswap16(0x1234),
};
static const unsigned k_bswap32 = __builtin_bswap32(0x12345678u);
static const u64 k_bswap64 = __builtin_bswap64(0x0102030405060708ull);
static const int k_ctzll = __builtin_ctzll(1ull << 63);

static const unsigned v32[] = {0u, 1u, 2u, 3u, 0x7fu, 0x80u, 0xffu, 0x100u, 0xffffu, 0x10000u, 0x00ff00ffu, 0x12345678u, 0x7fffffffu, 0x80000000u, 0x80000001u, 0xdeadbeefu, 0xfffffffeu, 0xffffffffu};
static const u64 v64[] = {0ull, 1ull, 2ull, 0x80ull, 0xffffffffull, 0x100000000ull, 0x0102030405060708ull, 0x7fffffffffffffffull, 0x8000000000000000ull, 0x8000000000000001ull, 0xdeadbeefcafebabeull, 0xfffffffffffffffeull, 0xffffffffffffffffull, 0x00000000ffff0000ull};

// The 32-bit forms apply to `unsigned`, the 64-bit ones to `unsigned long long`.
static void one32(unsigned x) {
    int s = (int)x;
    printf("32 %08x: clz %d ctz %d pop %d par %d ffs %d clrsb %d bswap %08x bswap16 %04x\n", x, x ? __builtin_clz(x) : -1, x ? __builtin_ctz(x) : -1, __builtin_popcount(x), __builtin_parity(x), __builtin_ffs(s),
           __builtin_clrsb(s), __builtin_bswap32(x), __builtin_bswap16((unsigned short)x));
}

static void one64(u64 x) {
    long long s = (long long)x;
    printf("64 %016llx: clz %d ctz %d pop %d par %d ffs %d clrsb %d bswap %016llx\n", x, x ? __builtin_clzll(x) : -1, x ? __builtin_ctzll(x) : -1, __builtin_popcountll(x), __builtin_parityll(x), __builtin_ffsll(s),
           __builtin_clrsbll(s), (u64)__builtin_bswap64(x));
}

int main(void) {
    printf("folded: %d %d %d %d %d %d %d %04x %08x %016llx %d\n", K_CLZ, K_CTZ, K_POP, K_POPLL, K_PAR, K_FFS, K_CLRSB, K_BSWAP16, k_bswap32, k_bswap64, k_ctzll);
    for (unsigned i = 0; i < sizeof v32 / sizeof v32[0]; i++) {
        volatile unsigned x = v32[i];
        one32(x);
    }
    for (unsigned i = 0; i < sizeof v64 / sizeof v64[0]; i++) {
        volatile u64 x = v64[i];
        one64(x);
    }
    // Every single bit and the bit below it.
    u64 h = 0;
    for (int i = 0; i < 64; i++) {
        volatile u64 x = 1ull << i;
        volatile u64 y = (1ull << i) - 1;
        h = h * 31 + (unsigned)__builtin_clzll(x) + 64 * (unsigned)__builtin_ctzll(x) + 4096 * (unsigned)__builtin_popcountll(y);
        if (i < 32) {
            volatile unsigned a = 1u << i;
            h = h * 31 + (unsigned)__builtin_clz(a) + 64 * (unsigned)__builtin_ctz(a) + 4096 * (unsigned)__builtin_popcount(a - 1);
        }
    }
    printf("single bits: %llu\n", h);
    // A pseudo-random sweep over numbers with many leading and trailing zeros too.
    u64 acc[8] = {0};
    for (int i = 0; i < 20000; i++) {
        u64 r = next();
        volatile u64 x64 = (r >> (next() % 64)) << (next() % 8);
        volatile unsigned x32 = (unsigned)(x64 >> (next() % 32));
        if (x64) {
            acc[0] += (unsigned)__builtin_clzll(x64);
            acc[1] += (unsigned)__builtin_ctzll(x64);
        }
        if (x32) {
            acc[2] += (unsigned)__builtin_clz(x32);
            acc[3] += (unsigned)__builtin_ctz(x32);
        }
        acc[4] += (unsigned)__builtin_popcountll(x64) + 3 * (unsigned)__builtin_popcount(x32);
        acc[5] += (unsigned)__builtin_parityll(x64) + 2 * (unsigned)__builtin_parity(x32);
        acc[6] += (unsigned)__builtin_ffsll((long long)x64) + 100 * (unsigned)__builtin_ffs((int)x32);
        acc[7] += (unsigned)__builtin_clrsbll((long long)x64) + 100 * (unsigned)__builtin_clrsb((int)x32);
        acc[0] ^= __builtin_bswap64(x64) + __builtin_bswap32(x32) + __builtin_bswap16((unsigned short)x32);
    }
    for (int i = 0; i < 8; i++)
        printf("sweep[%d] = %llu\n", i, acc[i]);
    // A builtin in a branch condition and as an array index / loop bound.
    int table[65] = {0};
    for (int i = 0; i < 1000; i++) {
        volatile u64 x = next() >> (i % 64);
        table[x ? __builtin_clzll(x) : 64]++;
    }
    int sum = 0;
    for (int i = 0; i <= 64; i++)
        sum += table[i] * (i + 1);
    printf("table: %d\n", sum);
    return 0;
}

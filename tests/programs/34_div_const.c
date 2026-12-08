// Division and remainder by constants (rewritten without a divide
// instruction): signed and unsigned, 32 and 64 bits, powers of two and
// other divisors (small, 2^k +- 1, primes, near the type's limits,
// negative), on dividends around zero, the type's limits, multiples of the
// divisor and pseudo-random values. Results are hashed (unsigned, no UB).
// OUT: 18208516906395788621
#include <stdio.h>

static unsigned long h = 1469598103934665603ul;
static void mix(unsigned long v) { h = (h ^ v) * 1099511628211ul; }

#define U32(d) static void u32_##d(unsigned x) { mix(x / d##u); mix(x % d##u); }
#define S32(n, d) static void s32_##n(int x) { mix((unsigned)(x / (d))); mix((unsigned)(x % (d))); }
#define S64(n, d) static void s64_##n(long x) { mix((unsigned long)(x / (d))); mix((unsigned long)(x % (d))); }
#define U64(d) static void u64_##d(unsigned long x) { mix(x / d##ul); mix(x % d##ul); }

U32(3) U32(5) U32(6) U32(7) U32(10) U32(26) U32(100) U32(641) U32(1000) U32(1000003) U32(4294967295) U32(2147483649) U32(65537) U32(16)
S32(3, 3) S32(5, 5) S32(7, 7) S32(10, 10) S32(m3, -3) S32(m7, -7) S32(1000, 1000) S32(m1000, -1000) S32(big, 2147483647) S32(mbig, -2147483647) S32(8, 8) S32(1024, 1024) S32(m8, -8) S32(2p30, 1 << 30)
S64(8, 8) S64(1024, 1024) S64(2p40, 1l << 40) S64(10, 10) S64(m4, -4)
U64(10) U64(1024)

int main(void) {
    static const unsigned edges[] = {0u, 1u, 2u, 3u, 6u, 7u, 9u, 10u, 11u, 99u, 100u, 101u, 640u, 641u, 642u, 999u, 1000u,
                                     65535u, 65536u, 65537u, 1000002u, 1000003u, 2147483646u, 2147483647u, 2147483648u,
                                     2147483649u, 4294967294u, 4294967295u};
    unsigned s = 12345;
    for (int pass = 0; pass < 2; pass++) {
        for (unsigned i = 0; i < sizeof edges / sizeof edges[0] + 3000; i++) {
            unsigned x;
            if (i < sizeof edges / sizeof edges[0]) {
                x = edges[i];
            } else {
                s = s * 1103515245u + 12345u;
                x = s ^ (s >> 7) << (i % 13);
            }
            if (pass) x = ~x;
            u32_3(x); u32_5(x); u32_6(x); u32_7(x); u32_10(x); u32_26(x); u32_100(x); u32_641(x); u32_1000(x);
            u32_1000003(x); u32_4294967295(x); u32_2147483649(x); u32_65537(x); u32_16(x);
            int sx = (int)x;
            s32_3(sx); s32_5(sx); s32_7(sx); s32_10(sx); s32_m3(sx); s32_m7(sx); s32_1000(sx); s32_m1000(sx);
            s32_big(sx); s32_mbig(sx); s32_8(sx); s32_1024(sx); s32_m8(sx); s32_2p30(sx);
            long lx = (long)sx * 3000017l + (long)(i & 7) - 3;
            if (i % 5 == 0) lx = (long)((unsigned long)lx << 20);
            s64_8(lx); s64_1024(lx); s64_2p40(lx); s64_10(lx); s64_m4(lx);
            u64_10((unsigned long)lx); u64_1024((unsigned long)lx);
        }
    }
    s64_8(-9223372036854775807l - 1); s64_1024(-9223372036854775807l - 1); s64_2p40(9223372036854775807l);
    s32_8(-2147483647 - 1); s32_1024(-2147483647 - 1); s32_3(-2147483647 - 1); s32_m7(-2147483647 - 1);
    printf("%lu\n", h);
    return 0;
}

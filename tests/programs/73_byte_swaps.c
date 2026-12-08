/* Phase 2, R2a of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: byte swaps
   emitted as `bswap r32/r64` and `rol r16, 8` on franker-native. The
   16-bit swap of a value whose register holds other bits above it, swaps
   whose operand stays live, results extended, passed, returned, stored,
   swapped twice, constants (folded, and not folded at -O0), and many swaps
   live at once in a loop. */
#include <stdio.h>
#include <string.h>

typedef unsigned long u64;
typedef unsigned int u32;
typedef unsigned short u16;

__attribute__((noinline)) u16 sw16(u16 x) { return __builtin_bswap16(x); }
__attribute__((noinline)) u32 sw32(u32 x) { return __builtin_bswap32(x); }
__attribute__((noinline)) u64 sw64(u64 x) { return __builtin_bswap64(x); }

/* The low 16 bits of a wide value: the register keeps the bits above. */
__attribute__((noinline)) u64 sw16_of_wide(u64 x) { return __builtin_bswap16((u16)x); }
/* A signed view of the swapped half word, sign-extended. */
__attribute__((noinline)) long sw16_signed(u64 x) { return (short)__builtin_bswap16((u16)(x >> 8)); }
__attribute__((noinline)) long sw32_signed(u64 x) { return (int)__builtin_bswap32((u32)x); }
/* The operand stays live after the swap. */
__attribute__((noinline)) u64 keep32(u32 x) { return (u64)(x ^ __builtin_bswap32(x)) << 1 | x; }
__attribute__((noinline)) u64 keep64(u64 x) { return x - __builtin_bswap64(x) + (x >> 3); }
/* Swapped twice: the value comes back. */
__attribute__((noinline)) u64 twice(u64 x) { return __builtin_bswap64(__builtin_bswap64(x)) ^ __builtin_bswap32(__builtin_bswap32((u32)x)); }
/* Big-endian load and store through memory (htonl style). */
__attribute__((noinline)) u32 load_be(const unsigned char *p) { u32 w; memcpy(&w, p, 4); return __builtin_bswap32(w); }
__attribute__((noinline)) void store_be64(unsigned char *p, u64 v) { v = __builtin_bswap64(v); memcpy(p, &v, 8); }
__attribute__((noinline)) u64 args(u16 a, u32 b, u64 c, u16 d) { return ((u64)__builtin_bswap16(a) << 48) ^ ((u64)__builtin_bswap32(b) << 8) ^ __builtin_bswap64(c) ^ __builtin_bswap16(d); }

/* Many swaps live at once. */
__attribute__((noinline)) u64 many(const u64 *v, int n)
{
    u64 a0 = 1, a1 = 2, a2 = 3, a3 = 4, a4 = 5, a5 = 6, a6 = 7, a7 = 8, a8 = 9, a9 = 10, a10 = 11, a11 = 12;
    for (int i = 0; i < n; i++) {
        u64 x = v[i];
        a0 += __builtin_bswap64(x);
        a1 ^= __builtin_bswap32((u32)x);
        a2 += __builtin_bswap16((u16)x);
        a3 ^= __builtin_bswap64(a0 + x);
        a4 += __builtin_bswap32((u32)(a1 >> 3));
        a5 ^= __builtin_bswap16((u16)(a2 * 3));
        a6 += __builtin_bswap64(a3 ^ a4);
        a7 ^= __builtin_bswap32((u32)a6) + a5;
        a8 += __builtin_bswap16((u16)(a7 >> 5)) * 7;
        a9 ^= __builtin_bswap64(a8) >> 1;
        a10 += __builtin_bswap32((u32)(a9 >> 32));
        a11 ^= __builtin_bswap16((u16)a10) + x;
    }
    return a0 ^ a1 ^ a2 ^ a3 ^ a4 ^ a5 ^ a6 ^ a7 ^ a8 ^ a9 ^ a10 ^ a11;
}

static const u64 vals[] = {
    0, 1, 0xff, 0x100, 0x8000, 0xffff, 0x12345678, 0x80000000, 0xffffffff,
    0x0123456789abcdef, 0xfedcba9876543210, 0x8000000000000000, 0xffffffffffffffff, 0xdeadbeefcafebabe,
};

int main(void)
{
    u64 h = 0;
    unsigned n = sizeof vals / sizeof vals[0];
    for (unsigned i = 0; i < n; i++) {
        u64 x = vals[i];
        u64 r[] = { sw16((u16)x), sw32((u32)x), sw64(x), sw16_of_wide(x), (u64)sw16_signed(x), (u64)sw32_signed(x), keep32((u32)x), keep64(x), twice(x), args((u16)x, (u32)(x >> 8), x, (u16)(x >> 40)) };
        for (unsigned k = 0; k < sizeof r / sizeof r[0]; k++)
            h = h * 1000003 ^ r[k];
    }
    printf("swaps %016lx\n", h);
    printf("16 %04x %04x %04x\n", sw16(0x1234), sw16(0xff00), sw16(0x0080));
    printf("32 %08x %08x\n", sw32(0x12345678), sw32(0x80000001));
    printf("64 %016lx\n", sw64(0x0123456789abcdef));
    printf("const %04x %08x %016lx\n", __builtin_bswap16(0xabcd), __builtin_bswap32(0xdeadbeef), __builtin_bswap64(0x1122334455667788));
    printf("signed %ld %ld\n", sw16_signed(0x80ff00), sw32_signed(0x80));
    unsigned char buf[8] = { 0xde, 0xad, 0xbe, 0xef, 1, 2, 3, 4 };
    printf("load %08x\n", load_be(buf));
    store_be64(buf, 0x0102030405060708);
    printf("store %02x %02x %02x %02x %02x %02x %02x %02x\n", buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7]);
    printf("many %016lx\n", many(vals, (int)n));
    return 0;
}
// OUT: swaps 3350e058f96831b1
// OUT: 16 3412 00ff 8000
// OUT: 32 78563412 01000080
// OUT: 64 efcdab8967452301
// OUT: const cdab efbeadde 8877665544332211
// OUT: signed -128 -2147483648
// OUT: load deadbeef
// OUT: store 01 02 03 04 05 06 07 08
// OUT: many 5456f7b89e9409b2

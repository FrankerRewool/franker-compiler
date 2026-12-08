/* Phase 2, R6 of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: masks with
   0xff / 0xffff / 0xffffffff, truncation and extension round trips, and
   narrow constants with the upper bit set (canonical FIR constants,
   32-bit moves) through calls, returns, memory and compares. */
#include <stdio.h>

typedef unsigned long u64;
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned char u8;

__attribute__((noinline)) u64 mask8(u64 x) { return x & 0xff; }
__attribute__((noinline)) u64 mask16(u64 x) { return x & 0xffff; }
__attribute__((noinline)) u64 mask32(u64 x) { return x & 0xffffffff; }
__attribute__((noinline)) u32 mask8_32(u32 x) { return x & 0xff; }
__attribute__((noinline)) u32 mask16_32(u32 x) { return x & 0xffff; }
__attribute__((noinline)) u64 round32(u64 x) { return (u64)(u32)x; }
__attribute__((noinline)) u32 round8(u32 x) { return (u32)(u8)x; }
__attribute__((noinline)) long sround32(long x) { return (long)(int)x; }
__attribute__((noinline)) long sround16(long x) { return (long)(short)x; }
__attribute__((noinline)) u64 zext_then_mask(u32 x) { return (u64)x & 0xffffffff; }
__attribute__((noinline)) u64 shift_then_mask(u64 x) { return (x >> 40) & 0xffffff; }
__attribute__((noinline)) u64 shift_less_then_mask(u64 x) { return (x >> 8) & 0xffffffff; }

__attribute__((noinline)) int ret_m1(void) { return -1; }
__attribute__((noinline)) short ret_s_m1(void) { return -1; }
__attribute__((noinline)) signed char ret_c_m1(void) { return -1; }
__attribute__((noinline)) unsigned char ret_uc_255(void) { return 255; }
__attribute__((noinline)) unsigned short ret_us_65535(void) { return 65535; }
__attribute__((noinline)) u32 ret_u_max(void) { return 0xffffffffu; }
__attribute__((noinline)) int ret_min(void) { return -2147483647 - 1; }

__attribute__((noinline)) long take(unsigned char a, signed char b, unsigned short c, short d, u32 e, int f)
{
    return (long)a * 1000003 + (long)b * 10007 + (long)c * 101 + (long)d * 13 + (long)e * 7 + f;
}

struct mix { u8 a; signed char b; u16 c; short d; u32 e; int f; u64 g; };

__attribute__((noinline)) void fill(struct mix *m)
{
    m->a = 255;
    m->b = -1;
    m->c = 65535;
    m->d = -32768;
    m->e = 0xffffffffu;
    m->f = -1;
    m->g = 0xffffffffu;
}

/* Many values live at once, so that some masks read spilled values. */
__attribute__((noinline)) u64 spilled(const u64 *p, int n)
{
    u64 a0 = 0, a1 = 0, a2 = 0, a3 = 0, a4 = 0, a5 = 0, a6 = 0, a7 = 0, a8 = 0, a9 = 0, a10 = 0, a11 = 0, a12 = 0, a13 = 0;
    for (int i = 0; i < n; i++) {
        u64 x = p[i];
        a0 += x & 0xff;
        a1 += x & 0xffff;
        a2 += x & 0xffffffff;
        a3 += (u32)(x >> 3);
        a4 ^= (u8)(x >> 11);
        a5 += (u16)(x >> 7) * 3;
        a6 += (u64)(u32)(x * 5);
        a7 ^= x;
        a8 += a7 & 0xffffffff;
        a9 += (a8 >> 13) & 0xffff;
        a10 += (long)(int)(x >> 17);
        a11 ^= (long)(short)x;
        a12 += a10 & 0xff;
        a13 += (a11 + a12) & 0xffffffff;
    }
    return a0 ^ (a1 << 1) ^ (a2 << 2) ^ (a3 << 3) ^ (a4 << 4) ^ (a5 << 5) ^ (a6 << 6) ^ (a7 << 7) ^ (a8 << 8) ^ (a9 << 9) ^ (a10 << 10) ^ (a11 << 11) ^ (a12 << 12) ^ (a13 << 13);
}

static const u64 edges[] = {
    0, 1, 0x7f, 0x80, 0xff, 0x100, 0x7fff, 0x8000, 0xffff, 0x10000, 0x7fffffff, 0x80000000, 0xffffffff, 0x100000000,
    0x7fffffffffffffff, 0x8000000000000000, 0xffffffffffffffff, 0x0123456789abcdef, 0xfedcba9876543210, 0xdeadbeefcafebabe,
};

int main(void)
{
    u64 h = 0;
    unsigned n = sizeof edges / sizeof edges[0];
    for (unsigned i = 0; i < n; i++) {
        u64 x = edges[i];
        u64 r[] = { mask8(x), mask16(x), mask32(x), mask8_32((u32)x), mask16_32((u32)x), round32(x), round8((u32)x), (u64)sround32((long)x), (u64)sround16((long)x), zext_then_mask((u32)x), shift_then_mask(x), shift_less_then_mask(x) };
        for (unsigned k = 0; k < sizeof r / sizeof r[0]; k++)
            h = h * 1000003 ^ r[k];
    }
    printf("masks %016lx\n", h);
    printf("spilled %016lx\n", spilled(edges, (int)n));
    printf("ret %d %d %d %d %d %u %d\n", ret_m1(), ret_s_m1(), ret_c_m1(), ret_uc_255(), ret_us_65535(), ret_u_max(), ret_min());
    printf("ret wide %ld %ld %lu %lu\n", (long)ret_m1(), (long)ret_c_m1(), (u64)ret_u_max(), (u64)ret_uc_255());
    printf("args %ld\n", take(255, -1, 65535, -1, 0xffffffffu, -1));
    printf("args2 %ld\n", take(ret_uc_255(), ret_c_m1(), ret_us_65535(), ret_s_m1(), ret_u_max(), ret_m1()));
    struct mix m;
    fill(&m);
    printf("mem %u %d %u %d %u %d %lu\n", m.a, m.b, m.c, m.d, m.e, m.f, m.g);
    volatile u32 vu = 0xffffffffu;
    volatile unsigned char vc = 255;
    printf("cmp %d %d %d %d\n", vu == 0xffffffffu, vc == 255, (int)vu == -1, (signed char)vc == -1);
    return 0;
}
// OUT: masks 08dc71e3c0b3f953
// OUT: spilled 56df1391f036d4b2
// OUT: ret -1 -1 -1 255 65535 4294967295 -2147483648
// OUT: ret wide -1 -1 4294967295 255
// OUT: args 30326380844
// OUT: args2 30326380844
// OUT: mem 255 -1 65535 -32768 4294967295 -1 4294967295
// OUT: cmp 1 1 1 1

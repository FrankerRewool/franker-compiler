// GNU `__int128` / `unsigned __int128` (docs/COMPAT_AUDIT.md G8): layout,
// constants, arithmetic on edge values (division and remainder through
// libgcc, as gcc), shifts, comparisons, conversions from and to every other
// arithmetic type, the calling convention (registers, the stack when the
// registers run out, variadic arguments, returns, structs), objects,
// compound assignment, `switch`. Expected output: gcc.
// GCC: -std=gnu11
// OUT: one<<100 00000010000000000000000000000000
// OUT: g_neg -1267650600228229401496703217721
// OUT: g_big 55555555555555555555555555555555
// OUT: table2 ffffffffffffffffffffffffffffffff
// OUT: g_s a 7 x -2
// OUT: int128 min -170141183460469231731687303715884105728
// OUT: int128 max 170141183460469231731687303715884105727
// OUT: uint128 max ffffffffffffffffffffffffffffffff
// OUT: arith digest 8e6a0eba19bdb1e4097815bde11993e5
// OUT: divisions 390
// OUT: shift digest 3229d8afb3c447ac89d6d1478bd12a04
// OUT: 30! 265252859812191058636308480000000
// OUT: 34! de1bc4d19efcac82445da75b00000000
// OUT: 33!/-1000003 -8683291568937179683979142463852
// OUT: 33!%-1000003 608444
// OUT: -33!%7 0
// OUT: from double -123456789012345680
// OUT: from float 00000025dd85c0000000000000000000
// OUT: from long double 149999999999999999996807172851761152
// OUT: to double -1.2379400392853803e+27 1.7014118346046923e+38
// OUT: to float -1.23794004e+27 1.70141183e+38
// OUT: to long double -1.2379400392853802749e+27 1.70141183460469231732e+38
// OUT: to int -3 5 -3 5 5 1
// OUT: from int -5
// OUT: from unsigned long 18446744073709551615
// OUT: from char -3
// OUT: from bool 1
// OUT: pointer round trip 1
// OUT: add3 590295810358705651717
// OUT: regs_out 18133887294219437620592633
// OUT: on_stack 1267650600209782657422993653673
// OUT: sum_va 03000000000000010000000000000005
// OUT: pass_struct z 1000 x 110680464442257310818
// OUT: arr 151115727451828646834176
// OUT: arr 915536888
// OUT: arr 5270498306774157604
// OUT: arr 0
// OUT: old 915536887
// OUT: cnt 00000000000000000000000000000001
// OUT: aligned 0
// OUT: acc -1.2379400392853803e+27
// OUT: mixed -2475880078570760549798248448
// OUT: conds 1 0 1 1
// OUT: switch minus one
// OUT: switch zero
// OUT: switch small
// OUT: switch int64 max
// OUT: switch other
// OUT: switch other
// OUT: switch_u zero uint64 max other
#include <limits.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdio.h>

typedef __int128 i128;
typedef unsigned __int128 u128;

_Static_assert(sizeof(__int128) == 16 && _Alignof(__int128) == 16, "layout");
_Static_assert(sizeof(__int128_t) == 16 && sizeof(__uint128_t) == 16 && __SIZEOF_INT128__ == 16, "names");
_Static_assert((u128)-1 > 0 && (i128)-1 < 0, "signedness");
_Static_assert(((u128)1 << 100) >> 99 == 2, "constant shifts");
_Static_assert((u128)0xffffffffffffffffull * 0xffffffffffffffffull == ((u128)0xfffffffffffffffeull << 64) + 1, "128-bit product");
_Static_assert(-(i128)7 / 2 == -3 && -(i128)7 % 2 == -1 && (u128)-7 / ((u128)1 << 64) == 0xffffffffffffffffull, "division");

struct S {
    char c;
    i128 x;
    short s;
};
_Static_assert(offsetof(struct S, x) == 16 && sizeof(struct S) == 48 && _Alignof(struct S) == 16, "member");

static void pu(const char *tag, u128 v) { printf("%s %016llx%016llx\n", tag, (unsigned long long)(v >> 64), (unsigned long long)v); }

static void dec(const char *tag, i128 v) {
    char buf[64];
    int n = 0;
    int neg = v < 0;
    u128 u = neg ? -(u128)v : (u128)v;
    do {
        buf[n++] = (char)('0' + (int)(u % 10));
        u /= 10;
    } while (u);
    printf("%s %s", tag, neg ? "-" : "");
    while (n)
        putchar(buf[--n]);
    putchar('\n');
}

// Static data: constants folded by the compiler.
static i128 g_neg = -((i128)1 << 100) - 12345;
static u128 g_big = ~(u128)0 / 3;
static const u128 g_table[3] = {1, (u128)1 << 64, (u128)-1};
static struct S g_s = {'a', (i128)-2, 7};

// Run-time values (volatile: nothing is folded).
static volatile unsigned long long vpat[] = {0, 1, 2, 3, 7, 0x7fffffffffffffffull, 0x8000000000000000ull, 0xffffffffffffffffull, 0x123456789abcdef0ull, 0xfedcba9876543210ull};
#define NP (sizeof vpat / sizeof vpat[0])

static u128 make(unsigned i, unsigned j) { return ((u128)vpat[i] << 64) | vpat[j]; }

static u128 mix(u128 h, u128 v) { return (h ^ v) * (((u128)0x100000001b3ull << 64) | 0x1000193u) + (h >> 61); }

// The calling convention.
static __attribute__((noinline)) i128 add3(i128 a, i128 b, i128 c) { return a + b + c; }
static __attribute__((noinline)) i128 regs_out(int a, int b, int c, int d, int e, i128 x, int f) { return x * (a + b + c + d + e) + f; }
static __attribute__((noinline)) i128 on_stack(i128 a, i128 b, i128 c, i128 d, long e) { return a - b + c - d + e; }
static __attribute__((noinline)) u128 sum_va(int n, ...) {
    va_list ap;
    va_start(ap, n);
    u128 s = 0;
    for (int i = 0; i < n; i++) {
        s += va_arg(ap, u128);
        s += (u128)va_arg(ap, int);
    }
    va_end(ap);
    return s;
}
static __attribute__((noinline)) struct S pass_struct(struct S s) {
    s.x = s.x * 3 + s.c + s.s;
    return s;
}
static __attribute__((noinline)) u128 factorial(unsigned n) { return n <= 1 ? 1 : n * factorial(n - 1); }

static const char *classify(i128 v) {
    switch (v) {
    case -1: return "minus one";
    case 0: return "zero";
    case 1 ... 9: return "small";
    case 0x7fffffffffffffffll: return "int64 max";
    default: return "other";
    }
}

static const char *classify_u(u128 v) {
    switch (v) {
    case 0: return "zero";
    case 0xffffffffffffffffull: return "uint64 max";
    default: return "other";
    }
}

int main(void) {
    // Constants and static data.
    pu("one<<100", (u128)1 << 100);
    dec("g_neg", g_neg);
    pu("g_big", g_big);
    pu("table2", g_table[2]);
    printf("g_s %c %d ", g_s.c, g_s.s);
    dec("x", g_s.x);
    dec("int128 min", (i128)((u128)1 << 127));
    dec("int128 max", (i128)(((u128)1 << 127) - 1));
    pu("uint128 max", ~(u128)0);
    // Arithmetic over every pair of run-time values, signed and unsigned.
    u128 h = 0;
    unsigned divs = 0;
    for (unsigned i = 0; i < NP; i++)
        for (unsigned j = 0; j < NP; j++)
            for (unsigned k = 0; k < NP; k += 3) {
                u128 a = make(i, j), b = make(k, (i + j) % NP);
                i128 sa = (i128)a, sb = (i128)b;
                h = mix(h, a + b);
                h = mix(h, a - b);
                h = mix(h, a * b);
                h = mix(h, (u128)(sa * sb));
                h = mix(h, a & b);
                h = mix(h, a | ~b);
                h = mix(h, a ^ b);
                h = mix(h, -a);
                unsigned n = (unsigned)(vpat[k] % 128);
                h = mix(h, a << n);
                h = mix(h, a >> n);
                h = mix(h, (u128)(sa >> n));
                h = mix(h, (u128)((a < b) | (a <= b) << 1 | (a > b) << 2 | (a >= b) << 3 | (a == b) << 4 | (a != b) << 5));
                h = mix(h, (u128)((sa < sb) | (sa <= sb) << 1 | (sa > sb) << 2 | (sa >= sb) << 3));
                if (b != 0) {
                    h = mix(h, a / b);
                    h = mix(h, a % b);
                    divs++;
                    if (!(sb == -1 && sa == (i128)((u128)1 << 127))) {
                        h = mix(h, (u128)(sa / sb));
                        h = mix(h, (u128)(sa % sb));
                    }
                }
            }
    pu("arith digest", h);
    printf("divisions %u\n", divs);
    // Shifts by every amount.
    u128 sh = 0;
    for (int n = 0; n < 128; n++) {
        volatile int vn = n;
        u128 x = make(8, 9);
        i128 y = (i128)make(9, 8);
        sh = mix(sh, x << vn);
        sh = mix(sh, x >> vn);
        sh = mix(sh, (u128)(y >> vn));
        sh = mix(sh, (u128)1 << vn);
    }
    pu("shift digest", sh);
    // Products and quotients printed exactly.
    dec("30!", (i128)factorial(30));
    pu("34!", factorial(34));
    volatile i128 big = (i128)factorial(33);
    dec("33!/-1000003", big / -1000003);
    dec("33!%-1000003", big % -1000003);
    dec("-33!%7", -big % 7);
    // Conversions.
    volatile double d = -123456789012345678.0;
    volatile float f = 3.0e30f;
    volatile long double ld = 1.5e35L;
    i128 from_d = (i128)d;
    u128 from_f = (u128)f;
    i128 from_ld = (i128)ld;
    dec("from double", from_d);
    pu("from float", from_f);
    dec("from long double", from_ld);
    volatile i128 vi = -((i128)1 << 90) - 3;
    volatile u128 vu = ((u128)1 << 127) + 5;
    printf("to double %.17g %.17g\n", (double)vi, (double)vu);
    printf("to float %.9g %.9g\n", (double)(float)vi, (double)(float)vu);
    printf("to long double %.21Lg %.21Lg\n", (long double)vi, (long double)vu);
    printf("to int %d %u %ld %lu %d %d\n", (int)vi, (unsigned)vu, (long)vi, (unsigned long)vu, (signed char)vu, (_Bool)vi);
    volatile int neg = -5;
    volatile unsigned long ul = 0xffffffffffffffffull;
    volatile char ch = -3;
    volatile _Bool bt = 1;
    dec("from int", neg);
    dec("from unsigned long", ul);
    dec("from char", ch);
    dec("from bool", bt);
    int obj;
    i128 ptr_bits = (i128)(long)&obj;
    printf("pointer round trip %d\n", (int *)(long)ptr_bits == &obj);
    // The calling convention.
    dec("add3", add3((i128)1 << 70, -((i128)1 << 69), 5));
    dec("regs_out", regs_out(1, 2, 3, 4, 5, (i128)1 << 80, -7));
    dec("on_stack", on_stack((i128)1 << 100, 1, (i128)-1 << 64, 77, -9));
    pu("sum_va", sum_va(3, (u128)1 << 64, 1, ~(u128)0, 2, (u128)3 << 120, 3));
    struct S s = {'z', (i128)1 << 65, 1000};
    struct S r = pass_struct(s);
    printf("pass_struct %c %d ", r.c, r.s);
    dec("x", r.x);
    // Objects: arrays, pointers, compound assignment, ++/--.
    i128 arr[4];
    for (int k = 0; k < 4; k++)
        arr[k] = (i128)k << (32 * k);
    i128 *p = &arr[1];
    *p += arr[3];
    p[1] -= 1;
    arr[0] |= arr[2] << 3;
    arr[3] *= -arr[3];
    arr[2] /= 7;
    arr[1] %= 1000000007;
    arr[0] <<= 9;
    arr[3] >>= 77;
    u128 cnt = 0;
    cnt++;
    ++cnt;
    cnt--;
    i128 old = arr[1]++;
    for (int k = 0; k < 4; k++)
        dec("arr", arr[k]);
    dec("old", old);
    pu("cnt", cnt);
    printf("aligned %d\n", (int)((unsigned long)&arr[1] % 16));
    double acc = 1.0;
    acc *= vi;
    i128 mixed = vi;
    mixed += 1.5;
    mixed *= 2;
    printf("acc %.17g\n", acc);
    dec("mixed", mixed);
    // Conditions, switch.
    printf("conds %d %d %d %d\n", vi ? 1 : 0, !vu, vi && vu, (vi < 0) ? 1 : 2);
    volatile i128 cases[] = {-1, 0, 5, 0x7fffffffffffffffll, (i128)1 << 64, -((i128)1 << 64)};
    for (int k = 0; k < 6; k++)
        printf("switch %s\n", classify(cases[k]));
    printf("switch_u %s %s %s\n", classify_u(0), classify_u(0xffffffffffffffffull), classify_u((u128)1 << 64));
    return 0;
}

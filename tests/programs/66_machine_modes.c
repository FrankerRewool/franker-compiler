// Machine modes (docs/COMPAT_AUDIT.md G12, §34): gcc's `mode` attribute on
// typedefs, objects, members, bit-fields, parameters, type names and an
// enumeration; integer, floating and pointer modes. Values of the types the
// modes give are converted (and truncated), passed to and returned from
// functions, kept in structs passed by value and in bit-fields; glibc's
// `register_t` (`mode(__word__)`: 8 bytes) and `fpu_control_t`
// (`mode(__HI__)`: 2 bytes, here the C library's `__fpu_control` word).
// Expected output: gcc.
// OUT: sizes 1 2 4 8 8 16 8 4 16 rec 16 bits 8 small 1 wide 8
// OUT: narrow -68 188 -25924 add16 4464 widen -6784 4294967295
// OUT: float 1.25 0.416667 rec 1099511627982 -2 4 2 mul 0xffffffffffffc000:0x80007fffffff
// OUT: bits -3 4095 -536870912 then 61 4094 536870911
// OUT: enum -3 100 1 1 32767 local 4464 cast 44 ptr 7
// OUT: register_t 8 -5 fpu_control_t 2 0x37f
#define _DEFAULT_SOURCE
#include <stdio.h>
#include <sys/types.h>
#include <fpu_control.h>

typedef int s8 __attribute__((mode(QI)));
typedef unsigned u8 __attribute__((mode(QI)));
typedef int s16 __attribute__((__mode__(__HI__)));
typedef unsigned u16 __attribute__((mode(HI)));
typedef unsigned u32 __attribute__((mode(SI)));
typedef int s64 __attribute__((mode(DI)));
typedef unsigned u64 __attribute__((mode(word)));
typedef int s128 __attribute__((mode(TI)));
typedef float f64 __attribute__((mode(DF)));
typedef double f32 __attribute__((mode(SF)));
typedef float f80 __attribute__((mode(XF)));
typedef int *ptr __attribute__((mode(pointer)));

struct rec {
    s8 a;
    int b __attribute__((mode(HI)));
    u8 c;
    s64 d;
};

struct bits {
    int a : 7 __attribute__((mode(QI)));
    unsigned b : 12 __attribute__((mode(HI)));
    int c : 30 __attribute__((mode(DI)));
};

enum __attribute__((mode(QI))) small { S_A = -3, S_B = 100 };
// The mode in the enumeration's specifier, so it is the enumerated type's
// own (on the typedef's declarator gcc gives another type: E0900, §34).
typedef enum __attribute__((mode(DI))) { W_A = 1, W_B = 0x7fff } wide;

static u16 add16(u16 a, u16 b) { return a + b; }
static s64 widen(s8 a, s16 b, u8 c) { return (s64)a * b + c; }
static u32 all_ones(int x __attribute__((mode(DI)))) { return x; }
static f32 halve(f64 x) { return x / 2; }
static f80 third(f32 x) { return x / 3; }
static struct rec make(s8 a, s16 b) {
    struct rec r = { a, b, (u8)(a + b), (s64)a << 40 };
    return r;
}
static s64 sum(struct rec r) { return r.a + r.b + r.c + r.d; }
static s128 mul(s64 a, s64 b) { return (s128)a * b; }
static struct bits bump(struct bits b) {
    b.a += 64;
    b.b -= 1;
    b.c -= 1;
    return b;
}

int main(void) {
    volatile s64 big = 0x123456789abcLL;
    s8 n = big;
    u8 un = big;
    s16 h = big;
    printf("sizes %zu %zu %zu %zu %zu %zu %zu %zu %zu rec %zu bits %zu small %zu wide %zu\n", sizeof(s8), sizeof(s16), sizeof(u32),
           sizeof(s64), sizeof(u64), sizeof(s128), sizeof(f64), sizeof(f32), sizeof(f80), sizeof(struct rec), sizeof(struct bits),
           sizeof(enum small), sizeof(wide));
    printf("narrow %d %d %d add16 %d widen %ld %u\n", n, un, h, add16(40000, 30000), (long)widen(-53, 128, 0), all_ones(-1));
    struct rec r = make(-2, 4);
    s128 m = mul(-0x7fffffffL, 0x7fffffffffffL);
    printf("float %g %g rec %ld %d %d %d mul %#llx:%#llx\n", (double)halve(2.5), (double)third(1.25f), (long)sum(make(1, -26)), r.a, r.b, r.c,
           (unsigned long long)(m >> 64), (unsigned long long)m);
    struct bits b = { -3, 4095, -536870912 };
    struct bits b2 = bump(b);
    printf("bits %d %d %d then %d %d %d\n", b.a, b.b, (int)b.c, b2.a, b2.b, (int)b2.c);
    enum small e = S_A;
    wide w = W_B;
    int x = 7;
    ptr p = &x;
    int local __attribute__((mode(HI))) = x * 10000;
    printf("enum %d %d %zu %d %ld local %d cast %d ptr %d\n", e, S_B, sizeof e, (int)W_A, (long)w, local, (int)(int __attribute__((mode(QI))))300, *p);
    register_t reg = -5;
    long *lp = &reg;
    fpu_control_t cw = __fpu_control;
    printf("register_t %zu %ld fpu_control_t %zu %#x\n", sizeof reg, *lp, sizeof cw, (unsigned)cw);
    return 0;
}

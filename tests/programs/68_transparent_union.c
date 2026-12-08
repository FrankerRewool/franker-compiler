// gcc's `transparent_union` (docs/COMPAT_AUDIT.md G12, §34): a parameter
// of a transparent union type takes an argument of any member's type (a
// pointer to a member's target, `void *`, a null pointer constant, a
// pointer to a less qualified target, an integer, a struct, a `long
// double`), converted into that member; the call passes the union as its
// first member is passed. Unions made transparent by a typedef (glibc's
// `__SOCKADDR_ARG` form), in place, through a function pointer and
// through `...`; a transparent union assigned, returned and passed whole.
// The cross-compiler calling convention is checked by
// crates/frc-driver/tests/abi.rs. Expected output: gcc.
// GCC: -std=gnu11
// OUT: ptr 7 1099511627776 1099511627776 0 7 1099511627776
// OUT: int -5 -1 -32768 1 -7 big 255 -1
// OUT: struct 17.25 20 -2.5 0 ld -2.5 arr 203
// OUT: place 3 -9 fp 9 var 123 whole 1099511627776
// OUT: many -7.99972e+06 109951162777621 ret 2 3 -3
#include <stdarg.h>
#include <stdio.h>

struct a { int x; };
struct b { long y; };
struct ff { float a, b; };
struct dd { double a, b; };
typedef union {
    struct a *__restrict pa;
    struct b *__restrict pb;
    void *v;
} PA __attribute__((__transparent_union__));
typedef union {
    const struct a *pa;
    const struct b *pb;
} CPA __attribute__((__transparent_union__));
typedef union { short s; unsigned short u; } SH __attribute__((transparent_union));
typedef union { _Bool b; char c; } BO __attribute__((transparent_union));
typedef union { unsigned char c; signed char s; } UC __attribute__((transparent_union));
typedef union { struct ff s; long l; } FF __attribute__((transparent_union));
typedef union { struct dd s; __int128 i; } DD __attribute__((transparent_union));
typedef union { __int128 i; long double ld; } IL __attribute__((transparent_union));
typedef union { char c[8]; long l; } CA __attribute__((transparent_union));
union in_place { int *pi; long *pl; } __attribute__((transparent_union));

static long fPA(PA u, int which) { return which == 0 ? u.pa->x : which == 1 ? u.pb->y : u.v == 0; }
static long fCPA(int k, CPA u) { return k ? u.pb->y : u.pa->x; }
static long fSH(SH x) { return x.s; }
static int fBO(BO x) { return x.c; }
static int fUC(UC x) { return x.c; }
static int fUCs(UC x) { return x.s; }
static float fFF(FF u) { return u.s.a * 10 + u.s.b; }
static double fDD(DD u, double k) { return u.s.a * k + u.s.b; }
static long double fIL(IL u) { return u.ld; }
static int fCA(CA u) { return u.c[0] + u.c[7] * 100; }
static long fIP(union in_place u, int k) { return k ? *u.pl : *u.pi; }
static float fFF9(FF a, FF b, FF c, FF d, FF e, FF f, FF g, FF h, FF i) {
    return a.s.a + b.s.a * 2 + c.s.a * 3 + d.s.a * 4 + e.s.a * 5 + f.s.a * 6 + g.s.a * 7 + h.s.a * 8 + i.s.a * 9 + i.s.b * 1000000;
}
static long fPA7(PA a, PA b, PA c, PA d, PA e, PA f, PA g) { return a.pa->x + b.pa->x + c.pa->x + d.pa->x + e.pa->x + f.pa->x + g.pb->y * 100; }
static long fVar(int n, ...) {
    va_list ap;
    va_start(ap, n);
    long s = 0;
    for (int k = 0; k < n; k++) {
        PA u = va_arg(ap, PA);
        s = s * 10 + u.pa->x;
    }
    va_end(ap);
    return s;
}
static FF rFF(long v) {
    FF u;
    u.l = v;
    return u;
}
static SH rSH(int v) {
    SH u;
    u.s = v;
    return u;
}

int main(void) {
    struct a A = { 7 };
    struct b B = { 1L << 40 };
    void *vp = &B;
    const struct a *cA = &A;
    printf("ptr %ld %ld %ld %ld %ld %ld\n", fPA(&A, 0), fPA(&B, 1), fPA(vp, 1), fPA(0, 2) - 1, fCPA(0, cA), fCPA(1, &B));
    short s = -5;
    unsigned short us = 65535;
    _Bool t = 1;
    unsigned char uc = 255;
    signed char sc = -1;
    printf("int %ld %ld %ld %d %d big %d %d\n", fSH(s), fSH(us), fSH((short)-32768), fBO(t), fBO((char)-7), fUC(uc), fUCs(sc));
    struct ff f = { 1.5f, 2.25f };
    struct dd d = { 0.5, -4.0 };
    printf("struct %g %g %g %g ld %Lg arr %d\n", fFF(f), fFF(0x40000000L), fDD(d, 3.0), fDD((__int128)0, 2.0), fIL(-2.5L), fCA(0x0201000000000003L));
    int i = 3;
    long l = -9;
    long (*fp)(union in_place, int) = fIP;
    struct a as[6] = { { 1 }, { 2 }, { 3 }, { 4 }, { 5 }, { 6 } };
    PA p1 = { &as[0] }, p2 = { &as[1] }, p3 = { &as[2] };
    PA whole = { .pb = &B };
    PA copy;
    copy = whole;
    long nine = 9;
    printf("place %ld %ld fp %ld var %ld whole %ld\n", fIP(&i, 0), fIP(&l, 1), fp(&nine, 1), fVar(3, p1, p2, p3), fPA(copy, 1));
    struct ff g[9];
    for (int k = 0; k < 9; k++) {
        g[k].a = k + 1;
        g[k].b = -k;
    }
    FF r = rFF(0x4040000040000000L);
    SH rs = rSH(-3);
    printf("many %g %ld ret %g %g %d\n", fFF9(g[0], g[1], g[2], g[3], g[4], g[5], g[6], g[7], g[8]),
           fPA7(&as[0], &as[1], &as[2], &as[3], &as[4], &as[5], &B), r.s.a, r.s.b, rs.s);
    return 0;
}

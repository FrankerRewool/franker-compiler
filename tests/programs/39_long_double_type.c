// `long double` as a type (docs/COMPAT_AUDIT.md, step L1): x86-64 SysV
// layout of objects, arrays, structs and unions with `long double`
// members, pointer arithmetic, struct copies that carry the 80-bit
// bytes unchanged, glibc headers that declare `long double` functions
// (<wchar.h>, <syslog.h> reach `typedef long double _Float64x;`), the
// address of such a function, and gcc's <float.h>. No value of the type
// is used, so both backends run it (values: 41_long_double_values.c).
// OUT: ld 16 16 48 16
// OUT: A 32 16 16
// OUT: B 32 0 16
// OUT: U 32 16
// OUT: C 96 16 80
// OUT: ptr 2 16 1
// OUT: copy 0 3fff:c000000000000000 3fff:c000000000000000
// OUT: wcstold 1
// OUT: flt 7f7fffff 00800000 34000000 00000001
// OUT: dbl 7fefffffffffffff 0010000000000000 3cb0000000000000 0000000000000001
// OUT: int 24 53 64 6 15 18 -125 -1021 -16381 128 1024 16384 38 308 4932 -37 -307 -4931
// OUT: misc 2 0 1 21 9 17 21
#include <float.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <syslog.h>
#include <wchar.h>

typedef long double LD;
struct A { char c; long double x; };
struct B { long double x; int i; };
union U { long double ld; int i[5]; };
struct C { int i; struct A a[2]; LD tail; };

static long double zero_g;
long double arr_g[3];
struct A sa_g;

static unsigned fbits(float f) { unsigned u; memcpy(&u, &f, sizeof u); return u; }
static unsigned long dbits(double d) { unsigned long u; memcpy(&u, &d, sizeof u); return u; }

// The sign/exponent and the mantissa of the 80-bit value stored at `p`.
static void show(const long double *p) {
    unsigned short se;
    unsigned long m;
    memcpy(&m, p, 8);
    memcpy(&se, (const char *)p + 8, 2);
    printf(" %04x:%016lx", se, m);
}

static ptrdiff_t distance(const long double *a, const long double *b) { return b - a; }

int main(void) {
    printf("ld %zu %zu %zu %zu\n", sizeof(long double), _Alignof(long double), sizeof(LD[3]), _Alignof(struct A));
    printf("A %zu %zu %zu\n", sizeof(struct A), offsetof(struct A, x), _Alignof(struct A));
    printf("B %zu %zu %zu\n", sizeof(struct B), offsetof(struct B, x), offsetof(struct B, i));
    printf("U %zu %zu\n", sizeof(union U), _Alignof(union U));
    printf("C %zu %zu %zu\n", sizeof(struct C), offsetof(struct C, a), offsetof(struct C, tail));

    long double loc;
    long double *p = &loc, *q = arr_g + 2;
    printf("ptr %td %d %d\n", distance(arr_g, q), (int)((char *)(p + 1) - (char *)p), ((unsigned long)&arr_g[1]) % 16 == 0 && sizeof zero_g == 16 && sizeof sa_g == 32);

    // 1.5L: exponent 0x3fff, mantissa 0xc000000000000000 (explicit
    // integer bit). Written as bytes, then copied as part of structs.
    struct A a1, a2;
    memset(&a1, 0, sizeof a1);
    unsigned char bytes[16] = {0, 0, 0, 0, 0, 0, 0, 0xc0, 0xff, 0x3f};
    memcpy(&a1.x, bytes, sizeof bytes);
    a2 = a1;
    sa_g = a2;
    printf("copy %d", memcmp(&a1, &sa_g, sizeof a1));
    show(&a2.x);
    show(&sa_g.x);
    printf("\n");

    long double (*conv)(const wchar_t *, wchar_t **) = wcstold;
    printf("wcstold %d\n", conv != 0);

    printf("flt %08x %08x %08x %08x\n", fbits(FLT_MAX), fbits(FLT_MIN), fbits(FLT_EPSILON), fbits(FLT_TRUE_MIN));
    printf("dbl %016lx %016lx %016lx %016lx\n", dbits(DBL_MAX), dbits(DBL_MIN), dbits(DBL_EPSILON), dbits(DBL_TRUE_MIN));
    printf("int %d %d %d %d %d %d %d %d %d %d %d %d %d %d %d %d %d %d\n", FLT_MANT_DIG, DBL_MANT_DIG, LDBL_MANT_DIG, FLT_DIG, DBL_DIG, LDBL_DIG, FLT_MIN_EXP, DBL_MIN_EXP, LDBL_MIN_EXP, FLT_MAX_EXP, DBL_MAX_EXP, LDBL_MAX_EXP, FLT_MAX_10_EXP, DBL_MAX_10_EXP, LDBL_MAX_10_EXP, FLT_MIN_10_EXP, DBL_MIN_10_EXP, LDBL_MIN_10_EXP);
    printf("misc %d %d %d %d %d %d %d\n", FLT_RADIX, FLT_EVAL_METHOD, FLT_ROUNDS, DECIMAL_DIG, FLT_DECIMAL_DIG, DBL_DECIMAL_DIG, LDBL_DECIMAL_DIG);
    return 0;
}

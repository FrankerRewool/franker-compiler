// GNU builtins that are values known to the compiler (docs/COMPAT_AUDIT.md
// G7): `__builtin_offsetof`, `__builtin_types_compatible_p`,
// `__builtin_choose_expr`, `__builtin_constant_p`, `__builtin_expect`,
// `__builtin_assume_aligned`, `__builtin_prefetch`, `huge_val`/`inf`/`nan`
// with their bit patterns, `sizeof(void)`; and `__builtin_<libc function>`
// calls (`__builtin_memcpy`, `__builtin_strlen`, `__builtin_printf`,
// `__builtin_sqrt`, `__builtin_abs`, ...). Expected output: gcc.
// GCC: -std=gnu11
// OUT: constant_p: 1 1 0 0 1 0 1 1 0
// OUT: nested constant_p: 1 1
// OUT: nan 7ff8000000000000
// OUT: nan1 7ff8000000000001
// OUT: nan0x7 7ff8000000000007
// OUT: nan12345 7ff8000000003039
// OUT: nan010 7ff8000000000008
// OUT: nans 7ff4000000000000
// OUT: nans5 7ff0000000000005
// OUT: inf 7ff0000000000000
// OUT: huge 7ff0000000000000
// OUT: nanf 7fc00000
// OUT: nanf3 7fc00003
// OUT: inff 7f800000
// OUT: nanl 7fffc000000000000000
// OUT: nanl9 7fffc000000000000009
// OUT: nansl 7fffa000000000000000
// OUT: infl 7fff8000000000000000
// OUT: offsetof: 0 4 12 24 32 16 36
// OUT: dynamic offsetof: 8 12 16
// OUT: compat: 1 1 0 0 0 0 1 1 1 0
// OUT: expect: 5 1 7
// OUT: choose: 7 2.500000 12
// OUT: library: 4 hello 5 5 3 ab
// OUT: math: 3.000000 2.500000 8.000000 2 7
// OUT: aligned 1 0
// OUT: sizeofvoid: 1
// OUT: static: 24 1 3 2
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stddef.h>
#include <math.h>

int g;
volatile int vg;
struct S { char c; int a[3]; struct { short s; long l; } in; union { int u; char b; }; int tail[2]; };
typedef struct { char x; double d; } Pair;
enum E { E1, E2 };

static void bits_d(const char *tag, double d) {
    unsigned long long u;
    memcpy(&u, &d, 8);
    printf("%s %016llx\n", tag, u);
}
static void bits_f(const char *tag, float f) {
    unsigned u;
    memcpy(&u, &f, 4);
    printf("%s %08x\n", tag, u);
}
static void bits_l(const char *tag, long double x) {
    unsigned char b[16] = { 0 };
    memcpy(b, &x, 10);
    printf("%s ", tag);
    for (int i = 9; i >= 0; i--) printf("%02x", b[i]);
    printf("\n");
}

// Constant expressions: array sizes, static initializers, `case` labels.
static int table[__builtin_offsetof(struct S, in.l) / 4];
static const int kstatic[] = { __builtin_offsetof(struct S, in.l), __builtin_types_compatible_p(int, const int), __builtin_choose_expr(1, 3, 4), (int)sizeof(table) / 12 };

int main(int argc, char **argv) {
    int local = argc;
    printf("constant_p: %d %d %d %d %d %d %d %d %d\n", __builtin_constant_p(1), __builtin_constant_p(1 + 2 * 3), __builtin_constant_p(g), __builtin_constant_p(local),
           __builtin_constant_p("abc"), __builtin_constant_p(&g), __builtin_constant_p(1.5), __builtin_constant_p(sizeof(int)), __builtin_constant_p(vg));
    printf("nested constant_p: %d %d\n", __builtin_constant_p(__builtin_constant_p(g)), __builtin_constant_p((char)3));
    bits_d("nan", __builtin_nan(""));
    bits_d("nan1", __builtin_nan("1"));
    bits_d("nan0x7", __builtin_nan("0x7"));
    bits_d("nan12345", __builtin_nan("12345"));
    bits_d("nan010", __builtin_nan("010"));
    bits_d("nans", __builtin_nans(""));
    bits_d("nans5", __builtin_nans("5"));
    bits_d("inf", __builtin_inf());
    bits_d("huge", __builtin_huge_val());
    bits_f("nanf", __builtin_nanf(""));
    bits_f("nanf3", __builtin_nanf("3"));
    bits_f("inff", __builtin_inff());
    bits_l("nanl", __builtin_nanl(""));
    bits_l("nanl9", __builtin_nanl("9"));
    bits_l("nansl", __builtin_nansl(""));
    bits_l("infl", __builtin_infl());
    printf("offsetof: %zu %zu %zu %zu %zu %zu %zu\n", __builtin_offsetof(struct S, c), __builtin_offsetof(struct S, a), __builtin_offsetof(struct S, a[2]), __builtin_offsetof(struct S, in.l),
           __builtin_offsetof(struct S, u), __builtin_offsetof(struct S, in.s), offsetof(struct S, tail[1]) - 4);
    int i = argc; // 1
    printf("dynamic offsetof: %zu %zu %zu\n", __builtin_offsetof(struct S, a[i]), __builtin_offsetof(struct S, a[i + 1]) - 4 + 4, __builtin_offsetof(struct S, a[i + 2]) - 4 * 0);
    printf("compat: %d %d %d %d %d %d %d %d %d %d\n", __builtin_types_compatible_p(int, int), __builtin_types_compatible_p(int, const int), __builtin_types_compatible_p(int, long),
           __builtin_types_compatible_p(int[4], int *), __builtin_types_compatible_p(char, signed char), __builtin_types_compatible_p(const char *, char *),
           __builtin_types_compatible_p(int[], int[5]), __builtin_types_compatible_p(unsigned, unsigned int), __builtin_types_compatible_p(Pair, Pair), __builtin_types_compatible_p(Pair, struct S));
    printf("expect: %ld %ld %ld\n", __builtin_expect(5, 1), __builtin_expect(local, 0), __builtin_expect_with_probability(7, 7, 0.5));
    printf("choose: %d %f %d\n", __builtin_choose_expr(1, 7, 2.5), __builtin_choose_expr(0, 7, 2.5), __builtin_choose_expr(sizeof(int) == 4, 12, "x"));

    char buf[16];
    __builtin_memcpy(buf, "hello", 6);
    char buf2[16];
    __builtin_memset(buf2, 'a', 2);
    buf2[2] = 'b';
    buf2[3] = 0;
    __builtin_memmove(buf2 + 1, buf2, 2);
    buf2[0] = 'a';
    printf("library: %d %s %d %d %d ", (int)__builtin_strlen("abcd"), buf, __builtin_strcmp("a", "a") + 5, __builtin_abs(-5), __builtin_memcmp("abc", "abd", 2) + 3);
    __builtin_printf("%s\n", __builtin_strchr("xaby", 'a') + 0 == 0 ? "no" : "ab");
    char *copy = __builtin_malloc(8);
    __builtin_strcpy(copy, "xyz");
    __builtin_free(copy);
    printf("math: %f %f %f %d %d\n", __builtin_sqrt(9.0), __builtin_fabs(-2.5), __builtin_pow(2.0, 3.0), (int)__builtin_floorf(2.9f), (int)__builtin_fmaxf(3.0f, 7.0f));

    void *p = __builtin_assume_aligned(buf, 16);
    __builtin_prefetch(buf);
    __builtin_prefetch(buf, 1, 3);
    printf("aligned %d %d\n", p == (void *)buf, __builtin_assume_aligned(buf, 8, 0) == 0);
    printf("sizeofvoid: %zu\n", sizeof(void));
    printf("static: %d %d %d %d\n", kstatic[0], kstatic[1], kstatic[2], kstatic[3]);
    _Static_assert(__builtin_offsetof(struct S, a) == 4, "offsetof is a constant");
    _Static_assert(__builtin_types_compatible_p(enum E, unsigned) || 1, "types");
    switch (argc) {
    case __builtin_offsetof(struct S, a) - 3: break;
    default: break;
    }
    return 0;
}

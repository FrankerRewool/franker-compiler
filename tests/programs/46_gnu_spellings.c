// GNU C spellings and small extensions (docs/COMPAT_AUDIT.md §18, step
// G2): the keywords `__signed__`, `__const__`, `__volatile__`,
// `__restrict__`, `__inline__` (and the forms without trailing
// underscores), `__alignof__` of types and expressions, `__extension__`,
// zero-length arrays (layout, use as a trailing buffer, initializers),
// `_Pragma`, `__has_include`. Expected output: gcc 13 -std=c11 (-O0, -O2).
// OUT: kw -56 -3 5 6 7 8 5 1 2
// OUT: alignof 8 8 16 8 4 | 8 1 8 8
// OUT: ext 7 1
// OUT: zla 4 4 4 8 4 0 4 | 16 8 0 0 4
// OUT: buf 3 abc 6 | 1 2 9
// OUT: pragma has 1 1 0
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

struct D { char c; double d; };
struct Z1 { int n; char d[0]; };
struct Z2 { char c; int z[0]; };
struct Z3 { int a; char z[0]; int b; };
struct Z4 { char d[0]; };
union Z5 { int a; char d[0]; };
struct Z6 { struct Z1 inner; long after; };
int g0[0];
struct Z3 three = { 1, {}, 2 };
struct Z6 six = { { 9 }, 7 };

static __inline__ int twice(int x) { return 2 * x; }
static __inline int once(int x) { return twice(x) / 2; }

#define DIAG_PUSH _Pragma("GCC diagnostic push")
#define DIAG_POP _Pragma("GCC diagnostic pop")

int main(void) {
    __signed__ char sc = (__signed__ char)200;
    __signed s2 = -3;
    __const__ int k1 = 5;
    __const int k2 = 6;
    __volatile__ int v1 = 7;
    __volatile int v2 = 8;
    int *__restrict__ rp = (int *)&k1;
    int *__restrict rp2 = 0;
    printf("kw %d %d %d %d %d %d %d %d %d\n", sc, s2, k1, k2, v1, v2, *rp, rp2 == 0, once(2));

    struct D dd;
    char cc;
    double arr[4];
    printf("alignof %zu %zu %zu %zu %zu | %zu %zu %zu %zu\n", __alignof__(double), __alignof__(long long),
           __alignof(long double), __alignof__(struct D), __alignof__(int[3]), __alignof__(dd.d), __alignof__ cc,
           __alignof__(arr), _Alignof(dd));

    __extension__ long long ll = 1;
    int e1 = __extension__ (3 + 4);
    printf("ext %d %lld\n", e1, ll);

    printf("zla %zu %zu %zu %zu %zu %zu %zu | %zu %zu %zu %zu %zu\n", sizeof(struct Z1), sizeof(struct Z2),
           offsetof(struct Z2, z), sizeof(struct Z3), offsetof(struct Z3, b), sizeof(struct Z4), sizeof(union Z5),
           sizeof(struct Z6), offsetof(struct Z6, after), sizeof g0, sizeof(int[0]), _Alignof(struct Z2));

    struct Z1 *z = malloc(sizeof(struct Z1) + 4);
    z->n = 3;
    memcpy(z->d, "abc", 4);
    int sum = 0;
    for (int i = 0; i < z->n; i++)
        sum += z->d[i] - 'a' + 1;
    printf("buf %d %s %d | %d %d %d\n", z->n, z->d, sum, three.a, three.b, six.inner.n);
    free(z);

    DIAG_PUSH
    int has = 0, missing = 1;
#if __has_include(<stdio.h>) && defined(__has_include)
    has = 1;
#endif
#if __has_include("no_such_header_g2.h")
    missing = 0;
#endif
    DIAG_POP
    printf("pragma has %d %d %d\n", has, missing, six.after == 0);
    return 0;
}

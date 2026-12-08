/* Optimizer depth (M4): code that the loop passes, scalar replacement,
 * inlining and interprocedural constant propagation transform. Every
 * expected line was produced by gcc. */
// OUT: unroll 6 wrap 3 nested 30 self 120
// OUT: licm 8010 sr 4950 down 210
// OUT: struct 25 array 30 punned 2 escaped 11
// OUT: inline 13 pair 9 rec 120 ipcp 34 const 7
// OUT: alias 15 call 21
// EXIT: 0
#include <stdio.h>

struct point { int x, y; };
struct box { long a; int b; short c; char d; };

static int counter;
static int bump(int *p) { *p += 1; return *p; }
static int add3(int x) { return x + 3; }
static int scale(int x, int k) { return x * k; }
static int seven(void) { return 7; }
static long sq(long v) { return v * v; }
static int fact(int n) { return n <= 1 ? 1 : n * fact(n - 1); }
static struct point mk(int a, int b) { struct point p = { a, b }; return p; }
static int sum_point(struct point p) { return p.x + p.y; }

static int unroll_cases(int *wrap_out, int *nested_out, int *self_out) {
    int s = 0;
    for (int i = 0; i < 4; i++) s += i;            /* 0+1+2+3 = 6 */
    int w = 0;
    for (signed char c = 125; c != -128; c++) w++; /* wraps after 3 */
    *wrap_out = w;
    int n = 0;
    for (int i = 0; i < 3; i++)
        for (int j = 0; j < 4; j++) n += i + j;     /* 30 */
    *nested_out = n;
    int k = 5, p = 1;
    do { p *= k; } while (--k > 0);                  /* 120 */
    *self_out = p;
    return s;
}

static long licm_case(const int *t, int n, int m) {
    long acc = 0;
    for (int i = 0; i < n; i++) {
        int inv = m * m + t[3];                       /* invariant */
        acc += inv + i;
    }
    return acc;
}

int main(void) {
    static const int table[8] = { 1, 2, 3, 4, 5, 6, 7, 8 };
    int wrap, nested, self;
    int u = unroll_cases(&wrap, &nested, &self);
    printf("unroll %d wrap %d nested %d self %d\n", u, wrap, nested, self);

    long l = licm_case(table, 60, 10);               /* 60*104 + 1770 = 8010 */
    int arr[100];
    for (int i = 0; i < 100; i++) arr[i] = i;
    long sr = 0;
    for (int i = 0; i < 100; i++) sr += arr[i];      /* 4950 */
    long down = 0;
    for (int i = 20; i > 0; i--) down += i;          /* 210 */
    printf("licm %ld sr %ld down %ld\n", l, sr, down);

    struct point pt = { 10, 15 };
    int a4[3] = { 5, 10, 15 };
    union { long l; int i[2]; } pun;
    pun.l = 0x0000000200000001L;
    struct box bx = { 4, 3, 2, 1 };
    int escaped = bump(&bx.b) + 7;                    /* 4 + 7 */
    printf("struct %d array %d punned %d escaped %d\n", pt.x + pt.y, a4[0] + a4[1] + a4[2], pun.i[1], escaped);

    int inl = add3(add3(7));                          /* 13 */
    struct point q = mk(4, 5);
    int ip = scale(10, 3) + scale(2, 3) - 2;          /* 30 + 6 - 2 */
    printf("inline %d pair %d rec %d ipcp %d const %d\n", inl, sum_point(q), fact(5), ip, seven());

    int x = 5, y = 10;
    int *px = &x;
    *px += y;                                         /* 15 */
    counter = 20;
    bump(&counter);                                   /* 21 */
    printf("alias %d call %d\n", x, counter);
    return (int)(sq(3) - 9);
}

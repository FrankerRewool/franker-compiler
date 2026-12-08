// Structs and unions with `long double` passed and returned by value
// (docs/COMPAT_AUDIT.md, step L6), within one program on both backends:
// exactly one `long double` (returned in %st0), with an integer in the
// same eightbytes (INTEGER: rax:rdx), with an int or after a char
// (MEMORY: hidden pointer), as arguments at 16-byte aligned stack offsets
// among integer and double ones, through function pointers, in variadic
// calls read with va_arg (overflow area aligned to 16), in arrays of
// structs, and struct copies. Expected output: gcc 13 (-O0 and -O2 agree).
// OUT: ret 0xa.aaaaaaaaaaaaaabp-4 q 0xa.aaaaaaaaaaaaaabp-3 0xa.aaaaaaaaaaaaaabp-7 -0xa.aaaaaaaaaaaaaabp-2 -0xa.aaaaaaaaaaaaaabp-5 41 -41
// OUT: args 0xe.33eaaaaaaaaaaabp+9
// OUT: ptr 0xa.aaaaaaaaaaaaaabp-4 0xf.49bap+13
// OUT: va 0x8.071c71c71c71c71p+6 0xa.74p+4
// OUT: copy 0xcp-2 0x8p-3 0xfp-1 0xa.aaaaaaaaaaaaaabp-5 0x8p-1
#include <stdarg.h>
#include <stdio.h>

typedef long double LD;
struct A { LD x; };
struct B { char c; LD x; };
union U { LD x; int i; };
union V { LD x; LD y; };
struct W { struct { LD x[1]; } in; };
union L { LD x; long a[2]; };
struct P { int n; struct A pts[3]; };

static struct A mk_a(LD x) { struct A r = {x * 2}; return r; }
static struct B mk_b(char c, LD x) { struct B r = {c, x + 1}; return r; }
static union U mk_u(LD x) { union U r; r.x = x / 4; return r; }
static union V mk_v(LD x) { union V r; r.y = x - 3; return r; }
static struct W mk_w(LD x) { struct W r; r.in.x[0] = -x; return r; }
static union L mk_l(long k) { union L r; r.a[0] = k; r.a[1] = -k; return r; }

static LD take(long r1, long r2, long r3, long r4, long r5, long r6, long s0, struct A a, double d, long s1,
               struct B b, union U u, int s2, LD x, struct A a2, union V v, struct W w, union L l) {
    return a.x + b.x * 10 + b.c + u.x * 100 + x * 1000 + a2.x * 10000 + v.y + w.in.x[0] + l.a[0] * 3 + l.a[1] + s0 + s1 * 2 + s2 * 3 + r1 + r6 + d;
}

static LD vtake(int n, ...) {
    va_list ap;
    va_start(ap, n);
    LD s = 0;
    for (int i = 0; i < n; i++) {
        int k = va_arg(ap, int);
        struct A a = va_arg(ap, struct A);
        struct B b = va_arg(ap, struct B);
        union U u = va_arg(ap, union U);
        LD x = va_arg(ap, LD);
        s = s * 3 + k + a.x + b.c + b.x * 2 + u.x * 7 + x;
    }
    va_end(ap);
    return s;
}

static struct P scale(struct P p, LD k) {
    for (int i = 0; i < p.n; i++) p.pts[i].x *= k;
    return p;
}

int main(void) {
    LD t = 1.0L / 3;
    struct A a = mk_a(t);
    struct B b = mk_b('q', t);
    union U u = mk_u(t);
    union V v = mk_v(t);
    struct W w = mk_w(t);
    union L l = mk_l(41);
    printf("ret %La %c %La %La %La %La %ld %ld\n", a.x, b.c, b.x, u.x, v.y, w.in.x[0], l.a[0], l.a[1]);
    printf("args %La\n", take(1, 2, 3, 4, 5, 6, 7, a, 0.5, 8, b, u, 9, t, a, v, w, l));
    struct A (*fa)(LD) = mk_a;
    LD (*ft)(long, long, long, long, long, long, long, struct A, double, long, struct B, union U, int, LD, struct A, union V, struct W, union L) = take;
    printf("ptr %La %La\n", fa(t).x, ft(6, 5, 4, 3, 2, 1, 0, fa(1), 0.25, 1, mk_b('a', 2), mk_u(3), 4, 5, mk_a(6), mk_v(7), mk_w(8), mk_l(9)));
    printf("va %La %La\n", vtake(2, 11, a, b, u, t, 12, a, b, u, t * t), vtake(1, 13, mk_a(5), mk_b('z', 2), mk_u(9), 0.5L));
    struct P p = {3, {{1}, {t}, {2.5L}}};
    struct P q = scale(p, 3);
    struct A arr[2] = {a, mk_a(1)};
    struct A c = arr[1];
    arr[0] = c;
    printf("copy %La %La %La %La %La\n", q.pts[0].x, q.pts[1].x, q.pts[2].x, p.pts[1].x, arr[0].x + arr[1].x);
    return 0;
}

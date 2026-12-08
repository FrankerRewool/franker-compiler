// OUT: pair 3 4 sum 7
// OUT: wide 1000000000000 -7 sum 999999999993
// OUT: vec2 240 vec3f 321
// OUT: mixed 72
// OUT: tiny 321 odd 1089
// OUT: big 150 huge 21885
// OUT: bits 123456788017 num -42 nest 15
// OUT: clobber 24 kept 10 3
// OUT: exhaust 6000000000121
// OUT: exhaust_sse 161
// OUT: nested 999999999993 630
// OUT: member 9 52 115
// OUT: cond 4 110
// OUT: comma 50 assign 4
// OUT: fib 6765 10946
// OUT: fnptr 11 99 5
// OUT: div 9 2 ldiv -1000000000 -7 inline 2
// OUT: array 0 4 2 4
// EXIT: 21
#include <stdio.h>
#include <stdlib.h>

/* Structs and unions passed and returned by value (x86-64 SysV classes). */
struct Pair { int a, b; };                    /* one INTEGER eightbyte */
struct Wide { long lo, hi; };                 /* two INTEGER eightbytes */
struct Vec2 { double x, y; };                 /* two SSE eightbytes */
struct Vec3f { float x, y, z; };              /* SSE (2 floats) + SSE (1 float) */
struct Mixed { double d; long n; };           /* SSE + INTEGER */
struct Mixed2 { long n; double d; };          /* INTEGER + SSE */
struct Tiny { char c[3]; };                   /* 3-byte INTEGER piece */
struct Odd { char c[7]; short s; char t[5]; };/* 14 bytes in two pieces */
struct Big { long v[5]; };                    /* MEMORY */
struct Huge { char text[200]; int n; };       /* MEMORY, copied with a loop */
struct Bits { unsigned a : 3; int b : 9; unsigned long c : 40; };
union Num { double d; long l; char c; };      /* INTEGER (merged) */
struct Nest { struct Pair p; struct Vec3f v; };/* 20 bytes: MEMORY */

struct Pair mk_pair(int a, int b) { struct Pair p = {a, b}; return p; }
struct Wide mk_wide(long lo, long hi) { struct Wide w; w.lo = lo; w.hi = hi; return w; }
struct Vec2 mk_vec2(double x, double y) { return (struct Vec2){x, y}; }
struct Vec3f mk_vec3f(float x, float y, float z) { struct Vec3f v = {x, y, z}; return v; }
struct Mixed mk_mixed(double d, long n) { struct Mixed m = {d, n}; return m; }
struct Mixed2 mk_mixed2(long n, double d) { struct Mixed2 m = {n, d}; return m; }
struct Tiny mk_tiny(char a, char b, char c) { struct Tiny t = {{a, b, c}}; return t; }
struct Big mk_big(long k) { struct Big b; for (int i = 0; i < 5; i++) b.v[i] = k * (i + 1); return b; }
struct Bits mk_bits(unsigned a, int b, unsigned long c) { struct Bits x; x.a = a; x.b = b; x.c = c; return x; }
union Num mk_num(long l) { union Num n; n.l = l; return n; }

struct Huge mk_huge(int n) {
    struct Huge h;
    for (int i = 0; i < 200; i++) h.text[i] = (char)('a' + (i + n) % 26);
    h.n = n;
    return h;
}

struct Odd mk_odd(int k) {
    struct Odd o;
    for (int i = 0; i < 7; i++) o.c[i] = (char)(k + i);
    o.s = (short)(k * 100);
    for (int i = 0; i < 5; i++) o.t[i] = (char)(k - i);
    return o;
}

int sum_pair(struct Pair p) { return p.a + p.b; }
long sum_wide(struct Wide w) { return w.lo + w.hi; }
int sum_vec2(struct Vec2 v) { return (int)(v.x * 10 + v.y * 100); }
int sum_vec3f(struct Vec3f v) { return (int)(v.x + v.y * 10 + v.z * 100); }
long sum_mixed(struct Mixed m, struct Mixed2 n) { return (long)(m.d * 4) + m.n + n.n * 3 + (long)(n.d * 8); }
int sum_tiny(struct Tiny t) { return t.c[0] + t.c[1] * 10 + t.c[2] * 100; }
long sum_big(struct Big b) { long s = 0; for (int i = 0; i < 5; i++) s += b.v[i]; return s; }
long sum_bits(struct Bits x) { return x.a + x.b * 10 + (long)x.c; }
long sum_num(union Num n) { return n.l; }
int sum_huge(struct Huge h) { int s = h.n; for (int i = 0; i < 200; i++) s += h.text[i]; return s; }
int sum_odd(struct Odd o) { int s = o.s; for (int i = 0; i < 7; i++) s += o.c[i]; for (int i = 0; i < 5; i++) s += o.t[i] * 3; return s; }
int sum_nest(struct Nest n) { return n.p.a + n.p.b + (int)(n.v.x + n.v.y + n.v.z); }

/* The callee modifies its copy; the caller's object must not change. */
int clobber(struct Big b, struct Pair p) { b.v[0] = -1; p.a = -1; return (int)b.v[1] + p.b; }

/* Register exhaustion: w does not fit in the one remaining integer
   register and goes to the stack as a whole; `last` still gets a register. */
long exhaust(long a, long b, long c, long d, long e, struct Wide w, long last, struct Pair p) {
    return a + b * 2 + c * 3 + d * 4 + e * 5 + w.lo * 6 + w.hi * 7 + last * 8 + p.a * 9 + p.b * 10;
}

/* Same for SSE registers, mixed with a struct in memory. */
int exhaust_sse(double a, double b, double c, double d, double e, double f, double g, struct Vec2 v, double h, struct Big big, struct Mixed m) {
    return (int)(a + b + c + d + e + f + g + v.x * 2 + v.y * 3 + h * 4) + (int)big.v[4] + (int)m.n + (int)m.d;
}

struct Wide swap(struct Wide w) { return mk_wide(w.hi, w.lo); }
struct Vec2 scale(struct Vec2 v, double k) { v.x *= k; v.y *= k; return v; }
struct Big bump(struct Big b) { for (int i = 0; i < 5; i++) b.v[i] += 1; return b; }

struct Pair fib_pair(int n) {
    if (n == 0) return mk_pair(0, 1);
    struct Pair p = fib_pair(n - 1);
    return mk_pair(p.b, p.a + p.b);
}

typedef struct Big (*big_fn)(struct Big);
typedef struct Mixed (*mixed_fn)(double, long);

int main(void) {
    struct Pair p = mk_pair(3, 4);
    struct Wide w = mk_wide(1000000000000L, -7);
    struct Vec2 v = mk_vec2(1.5, 2.25);
    struct Vec3f v3 = mk_vec3f(1.0f, 2.0f, 3.0f);
    struct Mixed m = mk_mixed(2.5, 40);
    struct Mixed2 m2 = mk_mixed2(7, 0.125);
    struct Tiny t = mk_tiny(1, 2, 3);
    struct Big b = mk_big(10);
    struct Bits bits = mk_bits(5, -100, 123456789012UL);
    union Num num = mk_num(-42);
    struct Huge h = mk_huge(3);
    struct Odd o = mk_odd(9);
    struct Nest nest = {{1, 2}, {3.0f, 4.0f, 5.0f}};

    printf("pair %d %d sum %d\n", p.a, p.b, sum_pair(p));
    printf("wide %ld %ld sum %ld\n", w.lo, w.hi, sum_wide(w));
    printf("vec2 %d vec3f %d\n", sum_vec2(v), sum_vec3f(v3));
    printf("mixed %ld\n", sum_mixed(m, m2));
    printf("tiny %d odd %d\n", sum_tiny(t), sum_odd(o));
    printf("big %ld huge %d\n", sum_big(b), sum_huge(h));
    printf("bits %ld num %ld nest %d\n", sum_bits(bits), sum_num(num), sum_nest(nest));

    /* By-value semantics. */
    printf("clobber %d kept %ld %d\n", clobber(b, p), b.v[0], p.a);

    /* Register exhaustion. */
    printf("exhaust %ld\n", exhaust(1, 2, 3, 4, 5, w, 6, p));
    printf("exhaust_sse %d\n", exhaust_sse(1, 2, 3, 4, 5, 6, 7, v, 8, b, m));

    /* Rvalues: nested calls, member access, conditional, comma, assignment. */
    printf("nested %ld %d\n", sum_wide(swap(swap(w))), sum_vec2(scale(mk_vec2(1.0, 2.0), 3.0)));
    printf("member %d %ld %d\n", mk_pair(8, 9).b, bump(bump(b)).v[4], mk_huge(1).text[199]);
    struct Pair q = {50, 60};
    printf("cond %d %d\n", (p.a > 0 ? p : q).b, sum_pair(p.a > 100 ? p : q));
    printf("comma %d", (p.a++, q).a);
    printf(" assign %d\n", (q = p).a);
    printf("fib %d %d\n", fib_pair(20).a, fib_pair(20).b);

    /* Through function pointers. */
    big_fn bf = bump;
    mixed_fn mf = mk_mixed;
    struct Mixed mm = mf(0.5, 99);
    printf("fnptr %ld %ld %d\n", bf(b).v[0], mm.n, (int)(mm.d * 10));

    /* libc functions that return structs in registers. */
    div_t dv = div(47, 5);
    ldiv_t ldv = ldiv(-1000000000007L, 1000L);
    printf("div %d %d ldiv %ld %ld inline %d\n", dv.quot, dv.rem, ldv.quot, ldv.rem, div(100, 7).rem);

    /* Struct assignment from calls, arrays of results. */
    struct Wide ws[3];
    for (int i = 0; i < 3; i++) ws[i] = mk_wide(i, i * i);
    ws[1] = swap(ws[2]);
    printf("array %ld %ld %ld %ld\n", ws[0].lo, ws[1].lo, ws[1].hi, ws[2].hi);
    return sum_tiny(mk_tiny(1, 1, 0)) + 10;
}

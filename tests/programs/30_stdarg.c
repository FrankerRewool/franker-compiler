// OUT: ints 6 21 -3
// OUT: longs 1 9223372036854775807 -9223372036854775807
// OUT: ptrs a bc def
// OUT: doubles 1500 -2250 3000
// OUT: mixed 1+0.5+2+0.25+3+0.125=6875
// OUT: many 210 20000
// OUT: small 3 4 | 1500 2500 | 7 750 | 9 8 7
// OUT: big 1 2 3 4 5 | 10 20 30 40 50
// OUT: copy 10 20 30 | 10 20 30
// OUT: vsn [x=42 y=hello z=7]
// OUT: nested 15
// OUT: chars 65 66 -1 255
// OUT: fixed-many 1 2 3 4 5 6 7 8000 9000 10000 11000 | 101 102000
#include <stdarg.h>
#include <stdio.h>

/* Doubles are printed in thousandths: no floating-point arguments to
   printf, so that the Cranelift backend runs this program too. */
#define M(x) ((long)((x) * 1000))

static int sum_ints(int n, ...) {
    va_list ap;
    va_start(ap, n);
    int s = 0;
    for (int i = 0; i < n; i++) s += va_arg(ap, int);
    va_end(ap);
    return s;
}

static void longs(int n, ...) {
    va_list ap;
    va_start(ap, n);
    printf("longs");
    for (int i = 0; i < n; i++) printf(" %ld", va_arg(ap, long));
    printf("\n");
    va_end(ap);
}

static void ptrs(const char *tag, ...) {
    va_list ap;
    va_start(ap, tag);
    printf("%s", tag);
    const char *s;
    while ((s = va_arg(ap, const char *)) != 0) printf(" %s", s);
    printf("\n");
    va_end(ap);
}

static double sum_doubles(int n, ...) {
    va_list ap;
    va_start(ap, n);
    double s = 0;
    for (int i = 0; i < n; i++) s += va_arg(ap, double);
    va_end(ap);
    return s;
}

/* Alternating int and double: both register classes, then the stack. */
static double mixed(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    double s = 0;
    for (const char *p = fmt; *p; p++) s += *p == 'i' ? (double)va_arg(ap, int) : va_arg(ap, double);
    va_end(ap);
    return s;
}

struct ii { int a, b; };
struct dd { double x, y; };
struct id { long k; double d; };
struct c3 { char a, b, c; };
struct big { long v[5]; };

static void small(int n, ...) {
    va_list ap;
    va_start(ap, n);
    struct ii a = va_arg(ap, struct ii);
    struct dd b = va_arg(ap, struct dd);
    struct id c = va_arg(ap, struct id);
    struct c3 d = va_arg(ap, struct c3);
    printf("small %d %d | %ld %ld | %ld %ld | %d %d %d\n", a.a, a.b, M(b.x), M(b.y), c.k, M(c.d), d.a, d.b, d.c);
    va_end(ap);
}

static void big(int n, ...) {
    va_list ap;
    va_start(ap, n);
    printf("big");
    for (int k = 0; k < n; k++) {
        struct big b = va_arg(ap, struct big);
        if (k) printf(" |");
        for (int i = 0; i < 5; i++) printf(" %ld", b.v[i]);
    }
    printf("\n");
    va_end(ap);
}

static void copy(int n, ...) {
    va_list ap, ap2;
    va_start(ap, n);
    va_copy(ap2, ap);
    printf("copy");
    for (int i = 0; i < n; i++) printf(" %d", va_arg(ap, int));
    printf(" |");
    for (int i = 0; i < n; i++) printf(" %d", va_arg(ap2, int));
    printf("\n");
    va_end(ap2);
    va_end(ap);
}

static int vsum(int n, va_list ap) {
    int s = 0;
    for (int i = 0; i < n; i++) s += va_arg(ap, int);
    return s;
}

static int nested(int n, ...) {
    va_list ap;
    va_start(ap, n);
    int s = vsum(n, ap);
    va_end(ap);
    return s;
}

static void vsn(char *buf, int size, const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(buf, size, fmt, ap);
    va_end(ap);
}

static void chars(int n, ...) {
    va_list ap;
    va_start(ap, n);
    printf("chars");
    for (int i = 0; i < n; i++) printf(" %d", va_arg(ap, int));
    printf("\n");
    va_end(ap);
}

/* Fixed parameters fill every register; variadic ones are on the stack. */
static void fixed_many(int a, int b, int c, int d, int e, int f, int g, double x1, double x2, double x3, double x4, double x5, double x6, double x7, double x8, double x9, ...) {
    va_list ap;
    va_start(ap, x9);
    int p = va_arg(ap, int);
    double q = va_arg(ap, double);
    printf("fixed-many %d %d %d %d %d %d %d %ld %ld %ld %ld | %d %ld\n", a, b, c, d, e, f, g, M(x1 + 7), M(x2 + 7), M(x3 + 7), M(x9 + 2), p, M(q));
    va_end(ap);
}

int main(void) {
    printf("ints %d %d %d\n", sum_ints(3, 1, 2, 3), sum_ints(6, 1, 2, 3, 4, 5, 6), sum_ints(2, -1, -2));
    longs(3, 1L, 9223372036854775807L, -9223372036854775807L);
    ptrs("ptrs", "a", "bc", "def", (char *)0);
    double d1 = sum_doubles(1, 1.5), d2 = sum_doubles(2, -1.0, -1.25), d3 = sum_doubles(9, 1.0, -1.0, 0.5, 0.5, 0.25, 0.25, 0.25, 0.25, 1.0);
    printf("doubles %ld %ld %ld\n", M(d1), M(d2), M(d3));
    double m = mixed("ididid", 1, 0.5, 2, 0.25, 3, 0.125);
    printf("mixed 1+0.5+2+0.25+3+0.125=%ld\n", M(m));
    int many = sum_ints(20, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20);
    double dm = sum_doubles(10, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 11.0);
    printf("many %d %ld\n", many, M(dm));
    struct ii a = {3, 4};
    struct dd b = {1.5, 2.5};
    struct id c = {7, 0.75};
    struct c3 e = {9, 8, 7};
    small(4, a, b, c, e);
    struct big b1 = {{1, 2, 3, 4, 5}}, b2 = {{10, 20, 30, 40, 50}};
    big(2, b1, b2);
    copy(3, 10, 20, 30);
    char buf[64];
    vsn(buf, sizeof buf, "[x=%d y=%s z=%ld]", 42, "hello", 7L);
    printf("vsn %s\n", buf);
    printf("nested %d\n", nested(5, 1, 2, 3, 4, 5));
    chars(4, 'A', (char)66, (signed char)-1, (unsigned char)255);
    fixed_many(1, 2, 3, 4, 5, 6, 7, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 101, 102.0);
    return 0;
}

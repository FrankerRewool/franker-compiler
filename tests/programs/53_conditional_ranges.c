// GNU `x ?: y`, `case lo ... hi:` and designator ranges `[lo ... hi] = v`
// (docs/COMPAT_AUDIT.md G6). `x ?: y` evaluates `x` once and has the type
// `x ? x : y` has; case ranges next to single cases, `default`, signed and
// unsigned conditions, `char`; designator ranges in arrays, nested ones,
// of structs, with a value that has a side effect (evaluated once, as in
// gcc), mixed with ordinary designators. Expected output: gcc.
// GCC: -std=gnu11
// OUT: 5 7 0 3
// OUT: 1 1 4 3
// OUT: 1 2 3 3 3 5 0 1 6 4
// OUT: low mid mid mid high other
// OUT: neg small small big big big other
// OUT: letter letter digit digit other
// OUT: 4000000000 big small
// OUT: 7 7 7 7 7 0 0 9 9 0
// OUT: 1 2 2 2 2 5 5
// OUT: 3 3 3 3
// OUT: 4 4 1 4 4 0
// OUT: 2 2 2 5 5 5 5
// OUT: 2 5
#include <stdio.h>

static int calls;
static int tick(int v) { calls++; return v; }

static const char *range(int x) {
    switch (x) {
    case 1 ... 3: return "low";
    case 4 ... 6: return "mid";
    case 7: return "high";
    default: return "other";
    }
}

static const char *mixed(int x) {
    switch (x) {
    case -100 ... -1: return "neg";
    case 0: case 1 ... 2: return "small";
    case 3 ... 1000: return "big";
    default: return "other";
    }
}

static const char *chars(char c) {
    switch (c) {
    case 'a' ... 'z':
    case 'A' ... 'Z': return "letter";
    case '0' ... '9': return "digit";
    }
    return "other";
}

static const char *unsigned_range(unsigned u) {
    switch (u) {
    case 0 ... 99: return "small";
    case 3000000000u ... 4000000000u: return "big";
    }
    return "none";
}

struct Pair { int a, b; };

int main(void) {
    int i = 5, z = 0;
    long l = 7;
    char *np = 0;
    char buf[2] = "x";
    printf("%d %ld %d %d\n", i ?: 9, z ?: l, (z ?: z), ({ int q = 3; q ?: 8; }));
    int t1 = tick(1) ?: tick(2);
    int t2 = tick(0) ?: 1;
    int t3 = tick(4) ?: tick(9);
    printf("%d %d %d %d\n", t1, t2, t3, calls);
    int seen = calls + 1;
    printf("%d %d %d %d %d %d %d %d %d %d\n", 1 ?: 2, 0 ?: 2, 3 ?: 0, 3 ?: 4, z ?: 3, i ?: 0, np ? 1 : 0, (buf ? 1 : 0) ?: 5, (np ? 1 : 0) ?: 6, seen);

    printf("%s %s %s %s %s %s\n", range(1), range(4), range(5), range(6), range(7), range(8));
    printf("%s %s %s %s %s %s %s\n", mixed(-50), mixed(0), mixed(2), mixed(3), mixed(500), mixed(1000), mixed(1001));
    printf("%s %s %s %s %s\n", chars('q'), chars('Z'), chars('0'), chars('9'), chars('-'));
    unsigned big = 4000000000u;
    printf("%u %s %s\n", big, unsigned_range(3500000000u), unsigned_range(50));

    int a[10] = { [0 ... 4] = 7, [7 ... 8] = 9 };
    for (int k = 0; k < 10; k++) printf("%d%c", a[k], k == 9 ? '\n' : ' ');
    int b[] = { 1, [1 ... 2] = 2, 3, [4 ... 6] = 5 };
    printf("%d %d %d %d %d %d %d\n", b[0], b[1], b[2], b[3] - 1, b[4] - 3, b[5], b[6]);
    int w[2][2] = { [0 ... 1][0 ... 1] = 3 };
    printf("%d %d %d %d\n", w[0][0], w[0][1], w[1][0], w[1][1]);
    struct Pair ps[3] = { [0 ... 2] = { .a = 4, .b = 1 } };
    ps[1].b = 4;
    printf("%d %d %d %d %d %d\n", ps[0].a, ps[1].a, ps[0].b, ps[1].b, ps[2].a, ps[2].b - 1);
    calls = 0;
    int c[4] = { [0 ... 3] = tick(2) };
    int d[4] = { [1 ... 2] = 5, [0] = tick(2), [3 ... 3] = 5 };
    printf("%d %d %d %d %d %d %d\n", c[0], c[1], c[3], d[0] + 3, d[1], d[2], d[3] + 0 * calls);
    printf("%d %d\n", calls, (int)sizeof(b) / 4 - 2);
    return 0;
}

// Loop rotation and store promotion: zero-trip loops, loops left by
// `break`, accumulators in memory reached through pointers that may or may
// not alias, a call inside the loop, stores that run only in some
// iterations, and a counter in a global that a called function reads.
// OUT: zero 5 7
// OUT: sum 4950 99
// OUT: alias 2 2
// OUT: break 21 6
// OUT: cond 33 3
// OUT: global 10 45
// OUT: nested 300 25
// OUT: while 6
#include <stdio.h>

struct acc { long sum; long last; };
long counter;

static void add_all(const int *a, int n, struct acc *s) {
    for (int i = 0; i < n; i++) {
        s->sum += a[i];
        s->last = a[i];
    }
}

// *p and *q may be the same object.
static void bump(long *p, long *q, int n) {
    for (int i = 0; i < n; i++) {
        *p += 1;
        *q = *p;
    }
}

static long peek(void) { return counter; }

int main(void) {
    int a[100];
    for (int i = 0; i < 100; i++) a[i] = i;
    struct acc s = {5, 7};
    add_all(a, 0, &s);
    printf("zero %ld %ld\n", s.sum, s.last);
    s.sum = 0;
    add_all(a, 100, &s);
    printf("sum %ld %ld\n", s.sum, s.last);

    long x = 0;
    bump(&x, &x, 2);
    printf("alias %ld %ld\n", x, x);

    long t = 0;
    int i;
    for (i = 0; i < 100; i++) {
        t += i;
        if (t > 3 * i + 1) break;
    }
    printf("break %ld %d\n", t, i);

    long c = 0, hits = 0;
    for (i = 0; i < 10; i++) {
        c += i;
        if (i % 4 == 1) hits++;
    }
    printf("cond %ld %ld\n", c - 12, hits);

    long seen = 0;
    for (i = 0; i < 10; i++) {
        counter += 1;
        seen += peek() - 1;
    }
    printf("global %ld %ld\n", counter, seen);

    struct acc grid = {0, 0};
    for (int r = 0; r < 3; r++)
        for (int k = 0; k < 25; k++) {
            grid.sum += 4;
            grid.last = k + 1;
        }
    printf("nested %ld %ld\n", grid.sum, grid.last);

    int n = 0;
    while (a[n] < 6) n++;
    printf("while %d\n", n);
    return 0;
}

// Induction-variable widening and loop rotation at the edges of the
// counter's range: loops ending at INT_MAX and UINT_MAX, negative starts,
// the counter's value after the loop and inside it, loops that run zero
// times, and `<=` tests (not widened).
// OUT: intmax 20 1
// OUT: uintmax 6 1
// OUT: negative 670 10
// OUT: zero 5 -1
// OUT: le 8 14
// OUT: body 20535 40
// OUT: reduce 8711408906441531712
#include <limits.h>
#include <stdio.h>

static volatile int z = 0;

int main(void) {
    int a[64];
    long s = 0;
    int i;
    for (i = INT_MAX - 5 + z; i < INT_MAX; i++) a[i - (INT_MAX - 5)] = i & 7;
    for (int k = 0; k < 5; k++) s += a[k];
    printf("intmax %ld %d\n", s, i == INT_MAX);

    unsigned u, cnt = 0;
    for (u = UINT_MAX - 4 + z; u < UINT_MAX; u++) a[u - (UINT_MAX - 4)] = (int)(u & 3);
    for (int k = 0; k < 4; k++) cnt += a[k];
    printf("uintmax %u %d\n", cnt, u == UINT_MAX);

    int b[20];
    for (i = -10 + z; i < 10; i++) b[i + 10] = i * i;
    s = 0;
    for (int k = 0; k < 20; k++) s += b[k];
    printf("negative %ld %d\n", s, i);

    int n = 0 + z, last = -1;
    for (i = 5; i < n; i++) last = a[i];
    printf("zero %d %d\n", i, last);

    for (i = 0; i <= 7 + z; i++) a[i] = 2 * i;
    printf("le %d %d\n", i, a[7]);

    long w = 0;
    for (i = 3 + z; i < 40; i++) {
        a[i] = i;
        w += (long)a[i] * i;
    }
    printf("body %ld %d\n", w, i);

    // Reductions of every length around the unroll factor, from several
    // starts (the unrolled loop and the loop for the remaining iteration).
    unsigned long red = 0;
    for (int st = 0; st < 3; st++)
        for (int len = 0; len < 10; len++) {
            unsigned long r = 0;
            for (i = st + z; i < st + len; i++) r = r * 3 + a[i];
            red = red * 7 + r;
        }
    printf("reduce %lu\n", red);
    return 0;
}

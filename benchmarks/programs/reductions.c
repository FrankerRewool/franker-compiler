/* Integer reductions over arrays reached through pointers: an int sum, a
   long sum, an xor checksum, and/or masks, and a copy that also sums what
   it copies. The loops a vectorizer with reductions is meant for (widening
   reductions, int -> long, are in kernels.c). */
#include <stdio.h>
#include <stdlib.h>
#define N 4096
#define REPS 20000

int isum(const int *a, int n) {
    int s = 0;
    for (int i = 0; i < n; i++) s += a[i];
    return s;
}

long lsum(const long *a, int n) {
    long s = 0;
    for (int i = 0; i < n; i++) s += a[i];
    return s;
}

unsigned checksum(const unsigned *a, int n, unsigned seed) {
    unsigned h = seed;
    for (int i = 0; i < n; i++) h ^= a[i] + 0x9e3779b9u;
    return h;
}

int masks(const int *a, int n, int *any) {
    int all = -1, or = 0;
    for (int i = 0; i < n; i++) {
        all &= a[i];
        or |= a[i];
    }
    *any = or;
    return all;
}

long copy_sum(long *dst, const long *src, int n) {
    long s = 0;
    for (int i = 0; i < n; i++) {
        s += src[i];
        dst[i] = src[i];
    }
    return s;
}

int main(void) {
    int *a = malloc(N * sizeof(int));
    long *l = malloc(N * sizeof(long)), *c = malloc(N * sizeof(long));
    unsigned *u = malloc(N * sizeof(unsigned));
    for (int i = 0; i < N; i++) {
        a[i] = (i * 7919) % 2001 - 1000;
        l[i] = (long)i * 104729 - 200000000L;
        u[i] = (unsigned)i * 2654435761u;
    }
    long total = 0;
    unsigned h = 0;
    int any = 0, all = 0;
    for (int r = 0; r < REPS; r++) {
        a[r % N] ^= 1;
        total += isum(a, N);
        total += lsum(l, N) >> 8;
        h = checksum(u, N, h + (unsigned)r);
        all += masks(a, N, &any) + (any & r);
        total += copy_sum(c, l, N) & 0xffff;
    }
    printf("%ld %u %d %d %ld\n", total, h, all, any, c[N - 1]);
    return 0;
}

/* Array kernels on heap data, reached through pointers: BLAS-1 style
   loops, a vector described by a struct, statistics kept in a struct,
   an integer reduction. The loops a vectorizer, type-based alias analysis
   and store promotion are meant for. */
#include <stdio.h>
#include <stdlib.h>
#define N 4000
#define REPS 15000

struct fvec { int n; float *data; };
struct stats { long sum; long positive; };

void daxpy(int n, double a, const double *x, double *y) {
    for (int i = 0; i < n; i++) y[i] += a * x[i];
}

void vscale(struct fvec *v, float k) {
    for (int i = 0; i < v->n; i++) v->data[i] = v->data[i] * k + 1.0f;
}

void accumulate(const int *a, int n, struct stats *s) {
    for (int i = 0; i < n; i++) {
        s->sum += a[i];
        s->positive += a[i] > 0;
    }
}

long isum(const int *a, int n) {
    long s = 0;
    for (int i = 0; i < n; i++) s += a[i];
    return s;
}

void iadd(int n, const int *a, const int *b, int *c) {
    for (int i = 0; i < n; i++) c[i] = a[i] + b[i];
}

int main(void) {
    double *x = malloc(N * sizeof(double)), *y = malloc(N * sizeof(double));
    int *a = malloc(N * sizeof(int)), *b = malloc(N * sizeof(int)), *c = malloc(N * sizeof(int));
    struct fvec v;
    struct stats st = {0, 0};
    v.n = N;
    v.data = malloc(N * sizeof(float));
    for (int i = 0; i < N; i++) {
        x[i] = (i % 17) * 0.25;
        y[i] = (i % 5) - 2.0;
        a[i] = (i * 7919) % 2001 - 1000;
        b[i] = (i * 104729) % 1001 - 500;
        v.data[i] = (float)(i % 13);
    }
    long total = 0;
    for (int r = 0; r < REPS; r++) {
        daxpy(N, 1e-4, x, y);
        vscale(&v, 0.5f);
        accumulate(a, N, &st);
        iadd(N, a, b, c);
        total += isum(c, N) + c[r % N];
    }
    double ys = 0, vs = 0;
    for (int i = 0; i < N; i++) { ys += y[i] * (i % 7 + 1); vs += v.data[i]; }
    printf("%ld %ld %ld %ld %ld\n", (long)(ys * 1000), (long)(vs * 1000), st.sum, st.positive, total);
    return 0;
}

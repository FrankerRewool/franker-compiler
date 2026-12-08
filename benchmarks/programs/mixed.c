/* Loops over elements of different sizes and with conditions: an 8-bit
   image brightened with saturation, the sum of absolute differences of two
   8-bit images (a widening reduction), 16-bit samples scaled into doubles,
   a conditional sum, and a count of elements in a range. The loops the
   widening/narrowing and conditional parts of the vectorizer are meant for. */
#include <stdio.h>
#include <stdlib.h>
#define N 8192
#define REPS 6000

void brighten(unsigned char *dst, const unsigned char *src, int n, int add) {
    for (int i = 0; i < n; i++) {
        int v = src[i] + add;
        dst[i] = v > 255 ? 255 : v;
    }
}

long sad(const unsigned char *a, const unsigned char *b, int n) {
    long s = 0;
    for (int i = 0; i < n; i++) {
        int d = a[i] - b[i];
        s += d < 0 ? -d : d;
    }
    return s;
}

void scale(double *out, const short *in, int n, double k) {
    for (int i = 0; i < n; i++) out[i] = in[i] * k;
}

long positive_sum(const int *a, int n) {
    long s = 0;
    for (int i = 0; i < n; i++)
        if (a[i] > 0) s += a[i];
    return s;
}

int in_range(const float *x, int n, float lo, float hi) {
    int c = 0;
    for (int i = 0; i < n; i++) c += x[i] >= lo && x[i] <= hi;
    return c;
}

int main(void) {
    unsigned char *img = malloc(N), *out = malloc(N), *ref = malloc(N);
    short *pcm = malloc(N * sizeof(short));
    double *sig = malloc(N * sizeof(double));
    int *a = malloc(N * sizeof(int));
    float *x = malloc(N * sizeof(float));
    for (int i = 0; i < N; i++) {
        img[i] = (unsigned char)(i * 37);
        ref[i] = (unsigned char)(i * 91 + 7);
        pcm[i] = (short)(i * 1237 - 20000);
        a[i] = (i * 7919) % 2001 - 1000;
        x[i] = (float)((i * 31) % 1000) / 100.0f;
    }
    long total = 0;
    double acc = 0;
    for (int r = 0; r < REPS; r++) {
        brighten(out, img, N, r % 64);
        total += sad(out, ref, N);
        scale(sig, pcm, N, 1.0 / (r + 1));
        acc += sig[r % N];
        total += positive_sum(a, N) + in_range(x, N, 2.5f, 7.5f);
        a[r % N] = -a[r % N];
    }
    printf("%ld %ld %d\n", total, (long)(acc * 1000), out[N - 1]);
    return 0;
}

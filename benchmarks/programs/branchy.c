/* Data-dependent conditions the processor cannot predict: clamp, abs, a
   threshold count and a sign choice on uniformly random values. Branches
   mispredict about half the time; conditional moves do not. */
#include <stdio.h>
#include <stdlib.h>
#define NN (1 << 20)
static int clampi(int x, int lo, int hi) { return x < lo ? lo : x > hi ? hi : x; }
int main(void) {
    int *a = malloc(NN * sizeof(int));
    unsigned s = 1;
    for (int i = 0; i < NN; i++) { s = s * 1103515245u + 12345u; a[i] = (int)(s >> 8) % 2001 - 1000; }
    long acc = 0;
    for (int r = 0; r < 60; r++)
        for (int i = 0; i < NN; i++) {
            int x = a[i];
            int ab = x < 0 ? -x : x;
            acc += clampi(x, -300, 300) + (ab > 500 ? 1 : 0) + (x & 1 ? x : -x);
        }
    printf("%ld\n", acc);
    free(a);
    return 0;
}

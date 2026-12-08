/* Mathematical workload: 256x256 double matrix multiply, 3 iterations. */
#include <stdio.h>
#include <stdlib.h>
#define N 256

double a[N][N], b[N][N], c[N][N];

int main(void) {
    for (int i = 0; i < N; i++)
        for (int j = 0; j < N; j++) { a[i][j] = (i * j % 7) * 0.5; b[i][j] = (i + j) % 5 - 2.0; }
    for (int rep = 0; rep < 3; rep++)
        for (int i = 0; i < N; i++)
            for (int k = 0; k < N; k++) {
                double aik = a[i][k];
                for (int j = 0; j < N; j++) c[i][j] += aik * b[k][j];
            }
    /* Position-weighted checksum: a plain sum of c is 0 for these inputs. */
    double sum = 0;
    for (int i = 0; i < N; i++) for (int j = 0; j < N; j++) sum += c[i][j] * (double)((i * 7 + j * 3) % 11 + 1);
    printf("%ld\n", (long)sum);
    return 0;
}

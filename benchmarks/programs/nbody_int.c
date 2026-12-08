/* CPU-intensive integer workload: fixed-point n-body style simulation. */
#include <stdio.h>
#define N 64
#define STEPS 2000
#define SCALE 1024

long px[N], py[N], vx[N], vy[N];

int main(void) {
    for (int i = 0; i < N; i++) {
        px[i] = (i * 7919) % 1000 * SCALE;
        py[i] = (i * 104729) % 1000 * SCALE;
        vx[i] = vy[i] = 0;
    }
    for (int s = 0; s < STEPS; s++) {
        for (int i = 0; i < N; i++) {
            long ax = 0, ay = 0;
            for (int j = 0; j < N; j++) {
                if (i == j) continue;
                long dx = px[j] - px[i], dy = py[j] - py[i];
                long d2 = (dx * dx + dy * dy) / SCALE + SCALE;
                ax += dx * SCALE / d2;
                ay += dy * SCALE / d2;
            }
            vx[i] += ax / 16;
            vy[i] += ay / 16;
        }
        for (int i = 0; i < N; i++) { px[i] += vx[i] / SCALE; py[i] += vy[i] / SCALE; }
    }
    long checksum = 0;
    for (int i = 0; i < N; i++) checksum += px[i] ^ py[i];
    printf("%ld\n", checksum);
    return 0;
}

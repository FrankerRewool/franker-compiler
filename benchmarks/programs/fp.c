/* Floating-point workload: a 2-D Jacobi stencil on doubles (loads of
   neighbours, adds and a multiply), a float n-body step with a square root
   and a division per pair, and polynomial evaluation by Horner's rule (a
   dependent chain of multiply-adds). Every operation is a single IEEE
   operation in source order (no reassociation), so all compilers must
   print the same numbers. */
#include <math.h>
#include <stdio.h>

#define W 512
#define H 512
#define STEPS 40
#define BODIES 400
#define NSTEPS 12

static double grid[2][H][W];

static void jacobi(void) {
    for (int y = 0; y < H; y++)
        for (int x = 0; x < W; x++) grid[0][y][x] = (double)((x * 7 + y * 13) % 101) / 101.0;
    for (int s = 0; s < STEPS; s++) {
        double(*a)[W] = grid[s & 1], (*b)[W] = grid[(s + 1) & 1];
        for (int y = 1; y < H - 1; y++)
            for (int x = 1; x < W - 1; x++) b[y][x] = 0.25 * (a[y - 1][x] + a[y + 1][x] + a[y][x - 1] + a[y][x + 1]);
    }
}

static float px[BODIES], py[BODIES], pz[BODIES], vx[BODIES], vy[BODIES], vz[BODIES], m[BODIES];

static void nbody(void) {
    for (int i = 0; i < BODIES; i++) {
        px[i] = (float)(i % 17) - 8.0f;
        py[i] = (float)(i % 23) - 11.0f;
        pz[i] = (float)(i % 29) * 0.5f;
        vx[i] = vy[i] = vz[i] = 0.0f;
        m[i] = 1.0f + (float)(i % 5);
    }
    for (int s = 0; s < NSTEPS; s++) {
        for (int i = 0; i < BODIES; i++) {
            float ax = 0.0f, ay = 0.0f, az = 0.0f;
            for (int j = 0; j < BODIES; j++) {
                float dx = px[j] - px[i], dy = py[j] - py[i], dz = pz[j] - pz[i];
                float d2 = dx * dx + dy * dy + dz * dz + 0.01f;
                float inv = m[j] / (d2 * sqrtf(d2));
                ax += dx * inv;
                ay += dy * inv;
                az += dz * inv;
            }
            vx[i] += 0.001f * ax;
            vy[i] += 0.001f * ay;
            vz[i] += 0.001f * az;
        }
        for (int i = 0; i < BODIES; i++) {
            px[i] += 0.001f * vx[i];
            py[i] += 0.001f * vy[i];
            pz[i] += 0.001f * vz[i];
        }
    }
}

static double horner(const double *c, int n, double x) {
    double r = c[n - 1];
    for (int i = n - 2; i >= 0; i--) r = r * x + c[i];
    return r;
}

int main(void) {
    jacobi();
    double g = 0.0;
    for (int y = 0; y < H; y += 7)
        for (int x = 0; x < W; x += 5) g += grid[STEPS & 1][y][x];
    nbody();
    double e = 0.0;
    for (int i = 0; i < BODIES; i++) e += (double)px[i] * 0.5 + (double)vy[i];
    static double c[16];
    for (int i = 0; i < 16; i++) c[i] = 1.0 / (double)(i + 1);
    double h = 0.0;
    for (int k = 0; k < 2000000; k++) h += horner(c, 16, (double)(k % 1000) * 0.001);
    printf("%.10f %.6f %.6f\n", g, e, h);
    return 0;
}

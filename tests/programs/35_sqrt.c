// sqrt and sqrtf computed by the processor's instruction, the library
// called only for a NaN result: values at the edges (0, -0, denormals,
// the largest, infinities, NaN), negative operands (errno must be EDOM and
// the result a NaN, as the library's), a loop summing square roots (the
// hot path) and a sqrt whose result is unused (the library is still
// called for errno). Results are printed as bits.
// OUT: edges 16767406389763622273
// OUT: inf 7ff0000000000000 7f800000
// OUT: neg nan=1 edom=1
// OUT: negf nan=1 edom=1
// OUT: unused edom=1
// OUT: ok errno=0 4001db3d742c2655
// OUT: sum 41687578a246e70a 49b5d557
#include <errno.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

static unsigned long bits(double d) { unsigned long u; memcpy(&u, &d, sizeof u); return u; }
static unsigned fbits(float f) { unsigned u; memcpy(&u, &f, sizeof u); return u; }

int main(void) {
    static const double xs[] = {0.0, -0.0, 1.0, 2.0, 0.25, 1e-310, 5e-324, 1.7976931348623157e308, 1e300, 3.0, 10.0, 1e-20};
    unsigned long h = 1469598103934665603ul;
    for (unsigned i = 0; i < sizeof xs / sizeof xs[0]; i++) {
        h = (h ^ bits(sqrt(xs[i]))) * 1099511628211ul;
        h = (h ^ fbits(sqrtf((float)xs[i]))) * 1099511628211ul;
    }
    printf("edges %lu\n", h);
    double inf = xs[7] * 10.0;
    printf("inf %lx %x\n", bits(sqrt(inf)), fbits(sqrtf((float)inf)));
    errno = 0;
    double n = sqrt(-xs[3]);
    printf("neg nan=%d edom=%d\n", n != n, errno == EDOM);
    errno = 0;
    float nf = sqrtf((float)-xs[2]);
    printf("negf nan=%d edom=%d\n", nf != nf, errno == EDOM);
    errno = 0;
    (void)sqrt(-xs[10]);
    printf("unused edom=%d\n", errno == EDOM);
    errno = 0;
    double q = sqrt(xs[9]) + sqrt(xs[4]);
    printf("ok errno=%d %lx\n", errno, bits(q));
    double s = 0.0;
    float sf = 0.0f;
    for (int i = 0; i < 100000; i++) {
        s += sqrt((double)i * 0.37);
        sf += sqrtf((float)(i % 1000) * 0.5f);
    }
    printf("sum %lx %x\n", bits(s), fbits(sf));
    return 0;
}

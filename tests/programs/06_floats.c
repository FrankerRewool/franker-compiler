// OUT: 3 7 2 1
// OUT: 5 2 3141
// OUT: 1 0 1
// OUT: 42 -42 1
// OUT: 2 4
#include <stdio.h>
#include <math.h>

int as_int(double d) { return (int)d; }
double half(double x) { return x / 2.0; }
float fsum(float a, float b) { return a + b; }

int main(void) {
    double a = 1.5, b = 2.25;
    printf("%d %d %d %d\n", as_int(a + b), as_int(a * b * 2.0 + 0.25), as_int(b - 0.25), as_int(a - 0.5));
    double s = sqrt(25.0);
    printf("%d %d %d\n", (int)s, (int)half(4.5), (int)(3.14159 * 1000.0));
    printf("%d %d %d\n", a < b, a > b, a != b);
    float f = 42.9f;
    int neg = -f;
    unsigned char uc = fsum(0.5f, 0.75f);
    printf("%d %d %d\n", (int)f, neg, uc);
    int i = 7;
    double d = i / 2;
    double e = i / 2.0;
    printf("%d %d\n", (int)(d * 0.75), (int)(e + 0.5));
    return 0;
}

// OUT: pi=3.141593 e=2.72 f=0.500000 mixed 7 1.250 x
// OUT: sum=8.000000 sci=1.500000e+10
// OUT: many 1 2 3 4 5 6 7 8.5 9.5 10.5
#include <stdio.h>
#include <math.h>

int main(void) {
    double pi = 3.14159265358979;
    float f = 0.5f;
    printf("pi=%f e=%.2f f=%f mixed %d %.3f %c\n", pi, exp(1.0), f, 7, 1.25, 'x');
    double sum = 0;
    for (int i = 0; i < 4; i++) sum += i + 0.125 * 4;
    printf("sum=%f sci=%e\n", sum, 1.5e10);
    printf("many %d %d %d %d %d %d %d %.1f %.1f %.1f\n", 1, 2, 3, 4, 5, 6, 7, 8.5, 9.5, 10.5);
    return 0;
}

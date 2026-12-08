// OUT: calls=1 r=0
// OUT: calls=2 r=1
// OUT: 1 0 1 0
// OUT: 3 2 2
// OUT: 5 1 0
#include <stdio.h>

int calls = 0;
int side(int v) { calls++; return v; }

int main(void) {
    int r = side(0) && side(1);
    printf("calls=%d r=%d\n", calls, r);
    calls = 0;
    r = side(0) || side(1);
    printf("calls=%d r=%d\n", calls, r);
    int a = 5, b = 0;
    printf("%d %d %d %d\n", !b, !a, a && !b, a && b);
    int c = a ? 3 : 4;
    int d = b ? 1 : 2;
    int e = (a > 3 && b == 0) ? 2 : 9;
    printf("%d %d %d\n", c, d, e);
    int x = 0;
    int y = (x = 5, x);
    int z = 7, w;
    w = !z;
    printf("%d %d %d\n", y, (x == 5), w);
    return 0;
}

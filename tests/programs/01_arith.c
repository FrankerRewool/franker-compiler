// OUT: 7 -1 12 1 1
// OUT: 4294967295 2147483647 -2147483648
// OUT: 255 -1 65535 -1
// OUT: 1 0 1 1 0
// OUT: 6 -6 -2 -2
// EXIT: 3
#include <stdio.h>

int main(void) {
    int a = 3, b = 4;
    printf("%d %d %d %d %d\n", a + b, a - b, a * b, b / a, b % a);
    unsigned u = 0xFFFFFFFFu;
    int big = 2147483647;
    printf("%u %d %d\n", u, big, (int)((unsigned)big + 1u));
    unsigned char uc = 255;
    signed char sc = -1;
    unsigned short us = 65535;
    short ss = -1;
    printf("%d %d %d %d\n", uc, sc, us, ss);
    printf("%d %d %d %d %d\n", a < b, a > b, a <= 3, a != b, a == b);
    int n = -7;
    printf("%d %d %d %d\n", n / -1 - 1, n / 1 + 1, n % 3 ? n / 3 : 0, (-n) / -3);
    return 3;
}

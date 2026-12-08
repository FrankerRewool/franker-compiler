// OUT: 14 6 8 3 48 1
// OUT: 4294967293 1073741823 -1
// OUT: 1 1 0 1
// OUT: 255 0 128
// OUT: 18446744073709551615 9223372036854775807
#include <stdio.h>

int main(void) {
    unsigned a = 12, b = 10;
    printf("%u %u %u %u %u %u\n", a | b, a ^ b, a & b, a >> 2, a << 2, (a & 4) != 0);
    unsigned x = -3;
    int neg = -4;
    printf("%u %u %d\n", x, x >> 2, neg >> 2);
    printf("%d %d %d %d\n", 3u > -1 ? 0 : 1, (unsigned)-1 == 4294967295u, -1 > 0, (long)-1 < 0);
    unsigned char c = 0xFF;
    unsigned char d = c + 1;
    unsigned char e = 1 << 7;
    printf("%d %d %d\n", c, d, e);
    unsigned long big = -1;
    long maxl = (long)(big >> 1);
    printf("%lu %ld\n", big, maxl);
    return 0;
}

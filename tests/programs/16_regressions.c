// OUT: calls=1 r=0 i=1
// OUT: 5 0
// OUT: 7 7
// OUT: 1 2 0 0 3
// OUT: -1 255 -2 65534
// OUT: cast-bitfield 4294967288 18446744073709551608
// OUT: switch64 a b c d e
// OUT: f32 1
#include <stdio.h>

int calls = 0;
int side(void) { calls++; return 3; }
int seven(void) { return 7; }
char neg_char(char c) { return c; }
unsigned char uchar_id(unsigned char c) { return c; }
short short_id(short s) { return s; }
unsigned short ushort_id(unsigned short s) { return s; }

struct S { int a; int b[3]; int c; };
struct BF { unsigned u : 3; int s : 5; };

int main(void) {
    int i = 0;
    int r = !side();
    int j = !i++;
    printf("calls=%d r=%d i=%d\n", calls, r, i + j - 1);
    int a[2] = {1, [0] = 5};
    printf("%d %d\n", a[0], a[1]);
    int (*fp)(void) = seven;
    int (*fq)(void) = &*fp;
    printf("%d %d\n", fq(), (*fp)());
    struct S s = {1, {2}, .c = 3};
    printf("%d %d %d %d %d\n", s.a, s.b[0], s.b[1], s.b[2], s.c);
    printf("%d %d %d %d\n", neg_char(-1), uchar_id(255), short_id(-2), ushort_id(65534));
    /* fuzz seed 19: a cast of a bit-field to its own type is a plain value
       and must not promote to int afterwards. */
    struct BF bf = { 7, -3 };
    unsigned long x = (unsigned long)(~((unsigned)bf.u));
    unsigned long y = (unsigned long)(~bf.u);
    printf("cast-bitfield %lu %lu\n", x, y);
    /* review: dense-switch range must not overflow for cases -1 and 0 of a
       64-bit switch. */
    for (long k = -1; k <= 3; k++) {
        switch (k) {
        case -1: printf("switch64 a"); break;
        case 0: printf(" b"); break;
        case 1: printf(" c"); break;
        case 2: printf(" d"); break;
        default: printf(" e\n"); break;
        }
    }
    /* review: int -> float conversion is rounded once, at compile time too. */
    long big = 0x1000001000000001L;
    volatile long vbig = big;
    printf("f32 %d\n", (float)big == (float)vbig);
    return 0;
}

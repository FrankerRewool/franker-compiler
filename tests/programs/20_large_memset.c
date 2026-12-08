// OUT: 0 0 7 40
// OUT: 300 0
#include <stdio.h>

/* Regression: zero-initializing a large local lowers to a `memset` of more
   than 128 bytes, which the Cranelift backend turns into a libc call. The
   fill byte was built with the wrong type and failed Cranelift's verifier. */
struct Block { char bytes[300]; };

int main(void) {
    int a[100] = {0};
    long b[40] = {7};
    struct Block blk = {{0}};
    int n = 0;
    for (int i = 0; i < 300; i++) n += blk.bytes[i] == 0;
    printf("%d %d %ld %d\n", a[0], a[99], b[0], (int)(sizeof b / sizeof b[0]));
    printf("%d %ld\n", n, b[39]);
    return 0;
}

// OUT: max=9 min=2 sq=16
// OUT: debug off, version 3
// OUT: x+y "x+y" 2
// OUT: line 26
#include <stdio.h>
#define MAX(a, b) ((a) > (b) ? (a) : (b))
#define MIN(a, b) ((a) < (b) ? (a) : (b))
#define SQUARE(x) ((x) * (x))
#define VERSION 3
#define STR(x) #x
#define CAT(a, b) a##b
#define PRINT_SUM(fmt, ...) printf(fmt, __VA_ARGS__)

int main(void) {
    printf("max=%d min=%d sq=%d\n", MAX(2, 9), MIN(2, 9), SQUARE(2 + 2));
#ifdef DEBUG
    printf("debug on\n");
#elif VERSION >= 3
    printf("debug off, version %d\n", VERSION);
#else
    printf("old\n");
#endif
    int xy = 2;
    printf("%s \"%s\" %d\n", STR(x+y), STR(x+y), CAT(x, y));
#if defined(__STDC__) && __STDC_VERSION__ >= 201112L
    PRINT_SUM("line %d\n", __LINE__);
#endif
    return 0;
}

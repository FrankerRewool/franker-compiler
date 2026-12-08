#include <stdio.h>
static int helper(int x) { return x * 2; }
static int counter;
int compute(int a, int unused_param) {
    int never;
    int set_only;
    int maybe;
    int definitely;
    int ok = 1;
    set_only = 5;
    if (a > 0)
        maybe = a;
    printf("%d %d %d\n", maybe, definitely, ok);
    char c = a;
    float f = 3.5;
    double d = 1.25;
    float g = d;
    unsigned u = -1;
    int fits = 'x';
    short s = 70000;
    long big = a;
    int narrow = big;
    int arr[4];
    arr[0] = 1;
    int addr_taken;
    scanf("%d", &addr_taken);
    return c + (int)g + (int)u + fits + s + narrow + arr[0] + addr_taken + (int)f;
}

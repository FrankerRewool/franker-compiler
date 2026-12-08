// OUT: fib(10)=55 fact(10)=3628800
// OUT: sum=45 evens=20
// OUT: 0 1 2 3 5 6 7
// OUT: one two+ three default many
// OUT: loop 3
// OUT: goto ok
#include <stdio.h>

int fib(int n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
long fact(int n) { long r = 1; while (n > 1) r *= n--; return r; }

const char *classify(int x) {
    switch (x) {
    case 1: return "one";
    case 2:
    case 3: return "two+";
    case 4: { int y = x - 1; if (y == 3) return "three"; }
    default: return "default";
    case 100: return "many";
    }
}

int main(void) {
    printf("fib(10)=%d fact(10)=%ld\n", fib(10), fact(10));
    int sum = 0, evens = 0;
    for (int i = 0; i < 10; i++) {
        sum += i;
        if (i % 2) continue;
        evens += i;
    }
    printf("sum=%d evens=%d\n", sum, evens);
    int i = 0;
    do {
        if (i == 4) { i++; continue; }
        if (i > 7) break;
        printf(i ? " %d" : "%d", i);
        i++;
    } while (1);
    printf("\n");
    printf("%s %s %s %s %s\n", classify(1), classify(3), classify(4), classify(50), classify(100));
    int k = 0;
    while (k < 3) k++;
    printf("loop %d\n", k);
    int j = 0;
again:
    j++;
    if (j < 5) goto again;
    if (j == 5) printf("goto ok\n");
    return 0;
}

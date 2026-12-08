// OUT: 1 4 9 16 25
// OUT: 25 16 9 4 1
// OUT: hanoi(10)=1023
// OUT: ackermann(2,3)=9
// OUT: apply 15 15
#include <stdio.h>
#include <stdlib.h>

int cmp_asc(const void *a, const void *b) { return *(const int *)a - *(const int *)b; }
int cmp_desc(const void *a, const void *b) { return *(const int *)b - *(const int *)a; }

int hanoi(int n) { return n == 0 ? 0 : 2 * hanoi(n - 1) + 1; }
int ack(int m, int n) {
    if (m == 0) return n + 1;
    if (n == 0) return ack(m - 1, 1);
    return ack(m - 1, ack(m, n - 1));
}
int apply(int (*f)(int, int), int a, int b) { return f(a, b); }
int add(int a, int b) { return a + b; }

int main(void) {
    int v[5] = {9, 1, 25, 4, 16};
    qsort(v, 5, sizeof(int), cmp_asc);
    for (int i = 0; i < 5; i++) printf("%d%c", v[i], i == 4 ? '\n' : ' ');
    qsort(v, 5, sizeof(int), cmp_desc);
    for (int i = 0; i < 5; i++) printf("%d%c", v[i], i == 4 ? '\n' : ' ');
    printf("hanoi(10)=%d\n", hanoi(10));
    printf("ackermann(2,3)=%d\n", ack(2, 3));
    int (*op)(int, int) = add;
    printf("apply %d %d\n", apply(add, 7, 8), apply(op, 10, 5));
    return 0;
}

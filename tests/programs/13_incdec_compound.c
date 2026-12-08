// OUT: 1 1 2 1 1
// OUT: 10 5 50 25 1 7 28 7
// OUT: 3 103 101
// OUT: 1 1 0
#include <stdio.h>

int main(void) {
    int i = 0;
    int a = ++i;
    int b = i++;
    int c = i--;
    printf("%d %d %d %d %d\n", a, i, c, b, i);
    int v = 10;
    printf("%d ", v);
    v -= 5; printf("%d ", v);
    v *= 10; printf("%d ", v);
    v /= 2; printf("%d ", v);
    v %= 3; printf("%d ", v);
    v |= 6; printf("%d ", v);
    v <<= 2; printf("%d ", v);
    v >>= 2; v &= 7; v ^= 0; printf("%d\n", v);
    int arr[4] = {100, 101, 102, 103};
    int *p = arr;
    p++;
    int x = *p++;
    int y = *++p;
    printf("%d %d %d\n", (int)(p - arr), y, x);
    _Bool flag = 0;
    flag++;
    printf("%d ", flag);
    flag++;
    printf("%d ", flag);
    flag--;
    printf("%d\n", flag);
    return 0;
}

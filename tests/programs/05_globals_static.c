// OUT: 1 2 3
// OUT: counter 3
// OUT: table 1 4 9 16 25 0
// OUT: g=11 str=global string 14
// OUT: ptr 4 fn 7
#include <stdio.h>

int g = 10;
static int table[6] = {1, 4, 9, 16, 25};
const char *str = "global string";
int *gp = &table[1];
int seven(void) { return 7; }
int (*fp)(void) = seven;
int uninit[3];

int counter(void) { static int n = 0; return ++n; }

int main(void) {
    int c1 = counter();
    int c2 = counter();
    int c3 = uninit[0] + counter();
    printf("%d %d %d\n", c1, c2, c3);
    printf("counter %d\n", 3);
    printf("table");
    for (int i = 0; i < 6; i++) printf(" %d", table[i]);
    printf("\n");
    g++;
    printf("g=%d str=%s %d\n", g, str, (int)(sizeof("global string")));
    printf("ptr %d fn %d\n", *gp, fp());
    return 0;
}

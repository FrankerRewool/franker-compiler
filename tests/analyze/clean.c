#include <stdio.h>
/* A file with no findings: guards against false positives. */
struct P { int x, y; };
static int twice(int v) { return v * 2; }
int main(int argc, char **argv) {
    int total = 0;
    int arr[8];
    for (int i = 0; i < 8; i++) arr[i] = i;
    for (int i = 0; i < 8; i++) total += arr[i];
    int read_later;
    if (argc > 0) read_later = 1; else read_later = 2;
    int out;
    if (scanf("%d", &out) != 1) out = 0;
    struct P p;
    p.x = 1;
    p.y = 2;
    char c = 'a';
    unsigned u = 7;
    (void)argv;
    printf("%d %d %d %d %c %u\n", twice(total), read_later, out, p.x + p.y, c, u);
    return 0;
}

// OUT: 0 1 10 11 4
// OUT: 1 2 4 8 8 8
// OUT: 20 5 4
// OUT: 8 16
#include <stdio.h>
#include <stdint.h>
#include <stddef.h>

enum Color { RED, GREEN, BLUE = 10, ALPHA };
typedef unsigned int u32;
typedef struct { int32_t a; int64_t b; } Pair;

int main(void) {
    enum Color c = ALPHA;
    printf("%d %d %d %d %d\n", RED, GREEN, BLUE, c, (int)sizeof(c));
    printf("%d %d %d %d %d %d\n", (int)sizeof(char), (int)sizeof(short), (int)sizeof(int), (int)sizeof(long), (int)sizeof(void *), (int)sizeof(size_t));
    int arr[5];
    printf("%d %d %d\n", (int)sizeof(arr), (int)(sizeof(arr) / sizeof(arr[0])), (int)sizeof(u32));
    printf("%d %d\n", (int)offsetof(Pair, b), (int)sizeof(Pair));
    return 0;
}

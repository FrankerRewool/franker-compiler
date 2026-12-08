/* String/pointer workload: tokenizing and hashing a generated buffer. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define SIZE (1 << 22)

unsigned hash(const char *s, int n) { unsigned h = 2166136261u; for (int i = 0; i < n; i++) { h ^= (unsigned char)s[i]; h *= 16777619u; } return h; }

int main(void) {
    char *buf = malloc(SIZE + 1);
    unsigned seed = 12345;
    for (int i = 0; i < SIZE; i++) { seed = seed * 1103515245u + 12345u; buf[i] = (seed >> 16) % 8 == 0 ? ' ' : 'a' + (seed >> 20) % 26; }
    buf[SIZE] = 0;
    unsigned acc = 0;
    long words = 0;
    for (int rep = 0; rep < 4; rep++) {
        char *p = buf;
        while (*p) {
            while (*p == ' ') p++;
            char *start = p;
            while (*p && *p != ' ') p++;
            /* Rotate-and-add: an XOR of the same hashes over 4 passes cancels to 0. */
            if (p > start) { acc = ((acc << 5) | (acc >> 27)) + hash(start, (int)(p - start)); words++; }
        }
    }
    printf("%u %ld\n", acc, words);
    free(buf);
    return 0;
}

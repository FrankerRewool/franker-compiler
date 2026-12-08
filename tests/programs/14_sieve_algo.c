// OUT: primes below 100: 25
// OUT: 2 3 5 7 11 13 17 19 23 29
// OUT: bubble: 1 2 3 5 8 9
// OUT: gcd 6 lcm 36 pow 1024
// OUT: binsearch 7
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int gcd(int a, int b) { while (b) { int t = a % b; a = b; b = t; } return a; }
int ipow(int b, int e) { int r = 1; while (e-- > 0) r *= b; return r; }
int binsearch(const int *a, int n, int key) {
    int lo = 0, hi = n - 1;
    while (lo <= hi) {
        int mid = lo + (hi - lo) / 2;
        if (a[mid] == key) return mid;
        if (a[mid] < key) lo = mid + 1; else hi = mid - 1;
    }
    return -1;
}

int main(void) {
    char *sieve = calloc(100, 1);
    int count = 0;
    for (int i = 2; i < 100; i++) {
        if (sieve[i]) continue;
        count++;
        for (int j = i * i; j < 100; j += i) sieve[j] = 1;
    }
    printf("primes below 100: %d\n", count);
    int shown = 0;
    for (int i = 2; shown < 10; i++) if (!sieve[i]) { printf("%d%c", i, ++shown == 10 ? '\n' : ' '); }
    free(sieve);
    int v[6] = {5, 3, 9, 1, 8, 2};
    for (int i = 0; i < 6; i++)
        for (int j = 0; j + 1 < 6 - i; j++)
            if (v[j] > v[j + 1]) { int t = v[j]; v[j] = v[j + 1]; v[j + 1] = t; }
    printf("bubble:");
    for (int i = 0; i < 6; i++) printf(" %d", v[i]);
    printf("\n");
    printf("gcd %d lcm %d pow %d\n", gcd(12, 18), 12 * 18 / gcd(12, 18), ipow(2, 10));
    int sorted[10];
    for (int i = 0; i < 10; i++) sorted[i] = i * 3;
    printf("binsearch %d\n", binsearch(sorted, 10, 21));
    return 0;
}

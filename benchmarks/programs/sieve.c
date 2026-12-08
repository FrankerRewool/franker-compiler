/* Memory-intensive workload: sieve of Eratosthenes over 20M entries, repeated. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define LIMIT 20000000

int main(void) {
    unsigned char *sieve = malloc(LIMIT);
    long total = 0;
    for (int rep = 0; rep < 3; rep++) {
        memset(sieve, 1, LIMIT);
        sieve[0] = sieve[1] = 0;
        for (long i = 2; i * i < LIMIT; i++)
            if (sieve[i])
                for (long j = i * i; j < LIMIT; j += i) sieve[j] = 0;
        long count = 0;
        for (long i = 0; i < LIMIT; i++) count += sieve[i];
        total += count;
    }
    printf("%ld\n", total);
    free(sieve);
    return 0;
}

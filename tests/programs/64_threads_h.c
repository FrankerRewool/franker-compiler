// C11 threads and `thread_local` from `<threads.h>` (glibc's header: the
// macro is the keyword `_Thread_local`; docs/COMPAT_AUDIT.md G10): each
// thread created with `thrd_create` changes its own instance, initialized
// from the image, and returns it through `thrd_join`; a `tss_t` key next to
// it. Expected output: gcc.
// GCC: -std=gnu11 -pthread
// OUT: results 3 14 25 36
// OUT: tss 0 10 20 30
// OUT: main 3 1
#include <stdio.h>
#include <threads.h>

#define N 4

thread_local int tl = 3;
static thread_local int calls;
static tss_t key;
static int seen[N];

static int worker(void *p) {
    int id = (int)(long)p;
    tl += id * 11;
    calls++;
    tss_set(key, &seen[id]);
    *(int *)tss_get(key) = id * 10;
    return tl + calls - 1;
}

int main(void) {
    thrd_t t[N];
    int r[N];
    if (tss_create(&key, 0) != thrd_success) {
        return 1;
    }
    for (long k = 0; k < N; k++) {
        thrd_create(&t[k], worker, (void *)k);
    }
    for (int k = 0; k < N; k++) {
        thrd_join(t[k], &r[k]);
    }
    tss_delete(key);
    printf("results %d %d %d %d\n", r[0], r[1], r[2], r[3]);
    printf("tss %d %d %d %d\n", seen[0], seen[1], seen[2], seen[3]);
    calls++;
    printf("main %d %d\n", tl, calls);
    return 0;
}

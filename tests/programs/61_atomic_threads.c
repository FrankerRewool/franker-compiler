// Atomics across threads (docs/COMPAT_AUDIT.md G9): atomicity of
// read-modify-writes (`__atomic_fetch_add`, `__sync_fetch_and_add`, a
// compare-exchange loop, `fetch_or`/`and` bit sets) under contention, a
// spinlock from `__atomic_test_and_set`/`__atomic_clear` protecting plain
// data (acquire/release), message passing with release/acquire, and the
// store-buffering litmus test, where only sequentially consistent stores
// and loads — or a seq_cst fence between relaxed ones — forbid both threads
// reading 0 (on x86-64 the plain-`mov` relaxed version shows it). Every
// count printed is exact. Expected output: gcc.
// GCC: -std=gnu11 -pthread
// OUT: fetch_add 80000 (want 80000)
// OUT: sync_fetch_and_add 160000 (want 160000)
// OUT: cas loop 240000 (want 240000)
// OUT: spinlock 80000 (want 80000)
// OUT: bits a9a9a9a9
// OUT: message passing errors 0
// OUT: store buffering, seq_cst: both zero 0 times
// OUT: store buffering, seq_cst fence: both zero 0 times
#include <pthread.h>
#include <stdio.h>

#define THREADS 4
#define ROUNDS 20000

static long counter_add, counter_sync, counter_cas, plain;
static unsigned long bits_set;
static char lock;

static void *rmw_worker(void *arg) {
    long id = (long)arg;
    for (int i = 0; i < ROUNDS; i++) {
        __atomic_fetch_add(&counter_add, 1, __ATOMIC_RELAXED);
        __sync_fetch_and_add(&counter_sync, 2);
        long cur = __atomic_load_n(&counter_cas, __ATOMIC_RELAXED);
        while (!__atomic_compare_exchange_n(&counter_cas, &cur, cur + 3, 1, __ATOMIC_ACQ_REL, __ATOMIC_RELAXED)) {
        }
        // Spinlock around plain data.
        while (__atomic_test_and_set(&lock, __ATOMIC_ACQUIRE)) {
        }
        plain += 1;
        __atomic_clear(&lock, __ATOMIC_RELEASE);
    }
    __atomic_fetch_or(&bits_set, 1ul << (id * 8), __ATOMIC_SEQ_CST);
    __atomic_fetch_and(&bits_set, ~(1ul << (id * 8 + 1)), __ATOMIC_SEQ_CST);
    return 0;
}

// Message passing: the reader must see the data the writer published.
static int data[64];
static int ready;
static int mp_errors;

static void *mp_writer(void *arg) {
    (void)arg;
    for (int r = 1; r <= ROUNDS; r++) {
        for (int k = 0; k < 64; k++)
            data[k] = r + k;
        __atomic_store_n(&ready, r, __ATOMIC_RELEASE);
        // Wait for the reader to take it.
        while (__atomic_load_n(&ready, __ATOMIC_ACQUIRE) != -r) {
        }
    }
    return 0;
}

static void *mp_reader(void *arg) {
    (void)arg;
    for (int r = 1; r <= ROUNDS; r++) {
        while (__atomic_load_n(&ready, __ATOMIC_ACQUIRE) != r) {
        }
        for (int k = 0; k < 64; k++)
            if (data[k] != r + k)
                mp_errors++;
        __atomic_store_n(&ready, -r, __ATOMIC_RELEASE);
    }
    return 0;
}

// Store buffering: x = 1; r0 = y || y = 1; r1 = x. With seq_cst (or a
// seq_cst fence in between) r0 == r1 == 0 is impossible.
static int x, y, r0, r1;
static int round_go[2], round_done[2];
static int sb_mode;

static void sb_wait(int *flag, int value) {
    while (__atomic_load_n(flag, __ATOMIC_ACQUIRE) != value) {
    }
}

static void *sb_thread(void *arg) {
    long me = (long)arg;
    int *mine = me ? &y : &x, *theirs = me ? &x : &y, *res = me ? &r1 : &r0;
    for (int r = 1; r <= ROUNDS; r++) {
        sb_wait(&round_go[me], r);
        if (sb_mode == 0) {
            __atomic_store_n(mine, 1, __ATOMIC_SEQ_CST);
            *res = __atomic_load_n(theirs, __ATOMIC_SEQ_CST);
        } else {
            __atomic_store_n(mine, 1, __ATOMIC_RELAXED);
            __atomic_thread_fence(__ATOMIC_SEQ_CST);
            *res = __atomic_load_n(theirs, __ATOMIC_RELAXED);
        }
        __atomic_store_n(&round_done[me], r, __ATOMIC_RELEASE);
    }
    return 0;
}

static int store_buffering(int mode) {
    sb_mode = mode;
    round_go[0] = round_go[1] = round_done[0] = round_done[1] = 0;
    pthread_t t[2];
    for (long k = 0; k < 2; k++)
        pthread_create(&t[k], 0, sb_thread, (void *)k);
    int both_zero = 0;
    for (int r = 1; r <= ROUNDS; r++) {
        __atomic_store_n(&x, 0, __ATOMIC_RELAXED);
        __atomic_store_n(&y, 0, __ATOMIC_RELAXED);
        __atomic_store_n(&round_go[0], r, __ATOMIC_RELEASE);
        __atomic_store_n(&round_go[1], r, __ATOMIC_RELEASE);
        sb_wait(&round_done[0], r);
        sb_wait(&round_done[1], r);
        if (r0 == 0 && r1 == 0)
            both_zero++;
    }
    for (int k = 0; k < 2; k++)
        pthread_join(t[k], 0);
    return both_zero;
}

int main(void) {
    pthread_t t[THREADS];
    __atomic_store_n(&bits_set, 0xaaaaaaaaul, __ATOMIC_SEQ_CST);
    for (long k = 0; k < THREADS; k++)
        pthread_create(&t[k], 0, rmw_worker, (void *)k);
    for (int k = 0; k < THREADS; k++)
        pthread_join(t[k], 0);
    printf("fetch_add %ld (want %d)\n", counter_add, THREADS * ROUNDS);
    printf("sync_fetch_and_add %ld (want %d)\n", counter_sync, 2 * THREADS * ROUNDS);
    printf("cas loop %ld (want %d)\n", counter_cas, 3 * THREADS * ROUNDS);
    printf("spinlock %ld (want %d)\n", plain, THREADS * ROUNDS);
    printf("bits %lx\n", bits_set);
    pthread_t w, rd;
    pthread_create(&w, 0, mp_writer, 0);
    pthread_create(&rd, 0, mp_reader, 0);
    pthread_join(w, 0);
    pthread_join(rd, 0);
    printf("message passing errors %d\n", mp_errors);
    printf("store buffering, seq_cst: both zero %d times\n", store_buffering(0));
    printf("store buffering, seq_cst fence: both zero %d times\n", store_buffering(1));
    return 0;
}

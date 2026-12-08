// Thread-local storage (docs/COMPAT_AUDIT.md G10): `__thread` and
// `_Thread_local` objects — external, `static`, static locals, `extern`
// redeclarations, arrays, structs, `long double`, `__int128`, `_Atomic`,
// pointers initialized with addresses of ordinary objects — in `.tdata` and
// `.tbss`. Every thread starts from the initial image (not from what the
// main thread wrote before creating it) and has its own instance; the
// address of one thread's instance, passed to another thread, reaches that
// instance (the threads wait at a barrier while it is used). Accesses with
// many integer and floating-point values live around them: the
// general-dynamic access calls `__tls_get_addr`. Expected output: gcc.
// GCC: -std=gnu11 -pthread
// OUT: t0 counter 100 -> 4100 calls 1 same 1 zero 0 tp 1 atom 105
// OUT: t0 mix 1099511734895 wide 1000000000:7 ld 2.5000 name t0 greeting hello
// OUT: t0 point 1 2 3.50 sum 837
// OUT: t1 counter 110 -> 1110 calls 2 same 1 zero 0 tp 1 atom 106
// OUT: t1 mix 1099512079416 wide 1000000000:8 ld 3.7500 name t1 greeting hello
// OUT: t1 point 2 2 7.00 sum 918
// OUT: t2 counter 120 -> 2120 calls 3 same 1 zero 0 tp 1 atom 107
// OUT: t2 mix 1099512614188 wide 1000000000:9 ld 5.0000 name t2 greeting hello
// OUT: t2 point 3 2 10.50 sum 999
// OUT: t3 counter 130 -> 3130 calls 4 same 1 zero 0 tp 1 atom 108
// OUT: t3 mix 1099513372229 wide 1000000000:a ld 6.2500 name t3 greeting hello
// OUT: t3 point 4 2 14.00 sum 1080
// OUT: main counter 5 zero 9 name MAIN point -1 calls 2 tp 1 greeting changed
// OUT: main mix 1099511647800 sizeof 16 4000
#define _POSIX_C_SOURCE 200809L
#include <pthread.h>
#include <stdio.h>
#include <string.h>

#define THREADS 4

int shared_global = 77;
__thread int counter = 100;
_Thread_local long big = 1L << 40;
static __thread int hidden;
static _Thread_local char name[16] = "main";
extern __thread int counter;
__thread struct pt {
    int x, y;
    double d;
} point = {1, 2, 3.5};
__thread long double ld = 1.25L;
__thread __int128 wide = ((__int128)1 << 100) + 7;
__thread _Atomic int atom = 5;
__thread int arr[8] = {1, 2, 3, 4, 5, 6, 7, 8};
_Thread_local int zero_arr[1000];
__thread int *tp = &shared_global;
__thread const char *greeting = "hello";

static int bump(void) {
    static __thread int calls;
    return ++calls;
}

static int *my_counter(void) {
    return &counter;
}

// Integer and floating-point values live across every access.
static long mix(long a, long b, long c, long d, long e, long f, double x, double y) {
    long s = a * 3 + counter;
    double t = x * y + point.d;
    s ^= b + big;
    t -= (double)ld;
    s += c * (hidden + 1);
    t *= arr[e & 7];
    s -= d + arr[f & 7];
    s += f * point.x + atom;
    t += point.y;
    return s + a + b + c + d + e + f + (long)(t * 1000) + (long)(x + y);
}

struct result {
    int counter_before, counter_after, calls, same_addr, zero_tail, tp_ok, atom;
    long mix;
    long long wide_hi, wide_lo;
    long double ld;
    char name[16];
    char greeting[16];
    struct pt point;
    int arr_sum;
};

static pthread_barrier_t barrier;
static int *slots[THREADS];
static struct result results[THREADS];

static void *worker(void *arg) {
    int id = (int)(long)arg;
    struct result *r = &results[id];
    r->zero_tail = zero_arr[999];
    r->tp_ok = tp == &shared_global && *tp == 77;
    snprintf(r->greeting, sizeof r->greeting, "%s", greeting);
    // Own instance: start from the initial image.
    counter += id * 10;
    hidden = id;
    snprintf(name, sizeof name, "t%d", id);
    for (int i = 0; i <= id; i++) {
        r->calls = bump();
    }
    point.x += id;
    point.d *= id + 1;
    ld *= id + 2;
    wide += id;
    atom += id;
    __atomic_fetch_add(&atom, 100, __ATOMIC_SEQ_CST);
    for (int i = 0; i < 8; i++) {
        arr[i] += counter;
    }
    zero_arr[id] = id + 1;
    r->same_addr = my_counter() == &counter;
    r->mix = mix(id, id + 1, id + 2, id + 3, id + 4, id + 5, id * 0.5, id + 0.25);
    // Another thread's instance, through its address.
    slots[id] = &counter;
    pthread_barrier_wait(&barrier);
    r->counter_before = counter;
    pthread_barrier_wait(&barrier);
    *slots[(id + 1) % THREADS] += (id + 1) * 1000;
    pthread_barrier_wait(&barrier);
    r->counter_after = counter;
    r->atom = atom;
    r->wide_hi = (long long)(wide >> 64);
    r->wide_lo = (long long)(unsigned long long)wide;
    r->ld = ld;
    memcpy(r->name, name, sizeof name);
    r->point = point;
    int sum = 0;
    for (int i = 0; i < 1000; i++) {
        sum += zero_arr[i];
    }
    for (int i = 0; i < 8; i++) {
        sum += arr[i];
    }
    r->arr_sum = sum;
    return 0;
}

int main(void) {
    // The main thread's instance: changed before the threads start, which
    // must not see it.
    counter = 5;
    zero_arr[999] = 9;
    strcpy(name, "MAIN");
    point.x = -1;
    tp = 0;
    greeting = "changed";
    bump();
    pthread_barrier_init(&barrier, 0, THREADS);
    pthread_t t[THREADS];
    for (long k = 0; k < THREADS; k++) {
        pthread_create(&t[k], 0, worker, (void *)k);
    }
    for (int k = 0; k < THREADS; k++) {
        pthread_join(t[k], 0);
    }
    pthread_barrier_destroy(&barrier);
    for (int k = 0; k < THREADS; k++) {
        struct result *r = &results[k];
        printf("t%d counter %d -> %d calls %d same %d zero %d tp %d atom %d\n", k, r->counter_before, r->counter_after, r->calls, r->same_addr, r->zero_tail, r->tp_ok, r->atom);
        printf("t%d mix %ld wide %llx:%llx ld %.4Lf name %s greeting %s\n", k, r->mix, r->wide_hi, r->wide_lo, r->ld, r->name, r->greeting);
        printf("t%d point %d %d %.2f sum %d\n", k, r->point.x, r->point.y, r->point.d, r->arr_sum);
    }
    // The main thread's own instance, unchanged by the threads.
    printf("main counter %d zero %d name %s point %d calls %d tp %d greeting %s\n", counter, zero_arr[999], name, point.x, bump(), tp == 0, greeting);
    printf("main mix %ld sizeof %zu %zu\n", mix(1, 2, 3, 4, 5, 6, 0.5, 1.5), sizeof point, sizeof zero_arr);
    return 0;
}

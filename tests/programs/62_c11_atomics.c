// C11 `_Atomic` and <stdatomic.h> (docs/COMPAT_AUDIT.md G9): the qualifier
// and the `_Atomic(T)` specifier on integers, `_Bool`, pointers, `float`
// and `double`; loads, stores, compound assignment (an atomic
// read-modify-write, or a compare-exchange loop for `*=`, `/=`, shifts and
// floating types) and `++`/`--` (pointers scaled), across threads with exact
// totals; the <stdatomic.h> functions and macros, `atomic_flag`, and
// `atomic_fetch_add` on a pointer adding bytes as gcc's does. Expected
// output: gcc (which needs libatomic: its floating-point compound
// assignment calls `__atomic_feraiseexcept`).
// GCC: -std=gnu11 -pthread -latomic
// OUT: sizes 4 1 8 8 8
// OUT: lock free 2 2 1 1
// OUT: int 5 17 15 45 11 44 2 50 48 49
// OUT: incdec 50 50 49
// OUT: bool 0 1 0 1
// OUT: double 5 4.5 4.5 5.5
// OUT: float 1.25
// OUT: pointers 3 3 16
// OUT: functions 40 40 7 12 10 266 10 9
// OUT: cas 0 9 1 1
// OUT: flag 0 1
// OUT: kill_dependency 3
// OUT: threads 80000 240000 128 40000 -80000 80000 43046721
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>

#define THREADS 4
#define ROUNDS 20000

static atomic_int ai;
static _Atomic long al;
static _Atomic(unsigned char) ac;
static _Atomic double ad;
static _Atomic float af;
static atomic_ullong mul = 1;
static int arr[8];
static int *_Atomic ap = arr;
static atomic_flag flag = ATOMIC_FLAG_INIT;
static long guarded;

static void *worker(void *arg) {
    (void)arg;
    for (int i = 0; i < ROUNDS; i++) {
        ai++;
        al += 3;
        ac -= 1;
        ad += 0.5;
        --af;
        while (atomic_flag_test_and_set_explicit(&flag, memory_order_acquire)) {
        }
        guarded++;
        atomic_flag_clear_explicit(&flag, memory_order_release);
    }
    // A compare-exchange loop (`*=`) from every thread.
    for (int i = 0; i < 4; i++)
        mul *= 3;
    return 0;
}

int main(void) {
    printf("sizes %zu %zu %zu %zu %zu\n", sizeof(atomic_int), sizeof(_Atomic(char)), sizeof(ad), sizeof(ap), _Alignof(atomic_llong));
    printf("lock free %d %d %d %d\n", ATOMIC_INT_LOCK_FREE, ATOMIC_POINTER_LOCK_FREE, atomic_is_lock_free(&al), atomic_is_lock_free(&ac));
    // Single thread: every operation and its value.
    atomic_init(&ai, 5);
    int v = ai;
    ai = v * 2;
    int a1 = ai += 7;
    int a2 = ai -= 2;
    int a3 = ai *= 3;
    int a4 = ai /= 4;
    int a5 = ai <<= 2;
    int a6 = ai %= 7;
    int a7 = ai |= 0x30;
    int a8 = ai &= 0x3c;
    int a9 = ai ^= 1;
    printf("int %d %d %d %d %d %d %d %d %d %d\n", v, a1, a2, a3, a4, a5, a6, a7, a8, a9);
    int pre = ++ai;
    int post = ai--;
    printf("incdec %d %d %d\n", pre, post, atomic_load(&ai));
    _Atomic _Bool b = 0;
    _Bool b1 = b++;
    _Bool b2 = b;
    b--;
    _Bool b3 = b;
    b--;
    printf("bool %d %d %d %d\n", b1, b2, b3, (int)b);
    ad = 1.25;
    double d1 = ad *= 4;
    double d2 = ad -= 0.5;
    double d3 = ad++;
    printf("double %g %g %g %g\n", d1, d2, d3, atomic_load(&ad));
    af = 2.5f;
    af /= 2;
    printf("float %g\n", (double)af);
    // Pointers: `p += n` and `++` are scaled, atomic_fetch_add adds bytes.
    int *p0 = ap;
    ap += 2;
    ap++;
    int scaled = (int)(ap - p0);
    int *was = atomic_fetch_add(&ap, 4);
    printf("pointers %d %d %d\n", scaled, (int)(was - arr), (int)((char *)ap - (char *)arr));
    ap = arr;
    // <stdatomic.h> functions.
    atomic_store_explicit(&al, 40, memory_order_release);
    long l1 = atomic_load_explicit(&al, memory_order_acquire);
    long l2 = atomic_exchange(&al, 7);
    long l3 = atomic_fetch_add_explicit(&al, 5, memory_order_relaxed);
    long l4 = atomic_fetch_sub(&al, 2);
    long l5 = atomic_fetch_or(&al, 0x100);
    long l6 = atomic_fetch_and(&al, 0xff);
    long l7 = atomic_fetch_xor(&al, 3);
    printf("functions %ld %ld %ld %ld %ld %ld %ld %ld\n", l1, l2, l3, l4, l5, l6, l7, atomic_load(&al));
    long expected = 99;
    _Bool c1 = atomic_compare_exchange_strong(&al, &expected, 1);
    printf("cas %d %ld", c1, expected);
    _Bool c2 = atomic_compare_exchange_weak_explicit(&al, &expected, 1, memory_order_acq_rel, memory_order_acquire);
    while (!c2)
        c2 = atomic_compare_exchange_weak(&al, &expected, 1);
    printf(" %d %ld\n", c2, atomic_load(&al));
    _Bool f1 = atomic_flag_test_and_set(&flag);
    _Bool f2 = atomic_flag_test_and_set(&flag);
    atomic_flag_clear(&flag);
    printf("flag %d %d\n", f1, f2);
    atomic_thread_fence(memory_order_seq_cst);
    atomic_signal_fence(memory_order_acq_rel);
    printf("kill_dependency %d\n", kill_dependency(3));
    // Threads.
    atomic_store(&ai, 0);
    al = 0;
    ac = 0;
    ad = 0;
    af = 0;
    pthread_t t[THREADS];
    for (int k = 0; k < THREADS; k++)
        pthread_create(&t[k], 0, worker, 0);
    for (int k = 0; k < THREADS; k++)
        pthread_join(t[k], 0);
    printf("threads %d %ld %u %g %g %ld %llu\n", atomic_load(&ai), atomic_load(&al), (unsigned)ac, (double)ad, (double)af, guarded, atomic_load(&mul));
    return 0;
}

// GNU atomic builtins (docs/COMPAT_AUDIT.md G9), single-threaded semantics:
// every `__atomic_*` (each memory order) and `__sync_*` builtin on objects of
// 1, 2, 4 and 8 bytes and pointers (arithmetic in bytes, not scaled), the
// value each returns, compare-exchange success and failure (the current
// value written back to `*expected`), the generic forms on a struct, the
// lock-free queries, the predefined macros. (One atomic operation per
// statement: the order in which arguments are evaluated is unspecified.)
// Expected output: gcc.
// GCC: -std=gnu11
// OUT: macros 0 1 2 3 4 5 2 1
// OUT: has 1 1 0
// OUT: __atomic_load_n(&gi, __ATOMIC_SEQ_CST) 12
// OUT: __atomic_load_n(&gi, __ATOMIC_CONSUME) 12
// OUT: __atomic_exchange_n(&gi, 100, __ATOMIC_ACQ_REL) 12
// OUT: gi                           100
// OUT: __atomic_fetch_add(&gc, 2, __ATOMIC_RELAXED) -1
// OUT: __atomic_add_fetch(&gc, 127, __ATOMIC_SEQ_CST) -128
// OUT: __atomic_fetch_add(&gs, 1, __ATOMIC_SEQ_CST) 65535
// OUT: __atomic_sub_fetch(&gs, 2, __ATOMIC_RELEASE) 65534
// OUT: __atomic_fetch_sub(&gi, 1, __ATOMIC_ACQUIRE) 100
// OUT: __atomic_and_fetch(&gi, 0x3c, __ATOMIC_SEQ_CST) 32
// OUT: __atomic_or_fetch(&gi, 0x101, __ATOMIC_SEQ_CST) 289
// OUT: __atomic_xor_fetch(&gi, 0xff, __ATOMIC_SEQ_CST) 478
// OUT: __atomic_fetch_nand(&gi, 0xf0, __ATOMIC_SEQ_CST) 478
// OUT: gi                           -209
// OUT: __atomic_fetch_or(&gl, 1, __ATOMIC_RELAXED) 1099511627776
// OUT: __atomic_fetch_xor(&gl, 3, __ATOMIC_SEQ_CST) 1099511627777
// OUT: __atomic_nand_fetch(&gl, -4L, __ATOMIC_SEQ_CST) -1099511627777
// OUT: __atomic_fetch_add(&gu, 1, __ATOMIC_SEQ_CST) 18446744073709551615
// OUT: __atomic_fetch_and(&gu, 0xffff, __ATOMIC_SEQ_CST) 0
// OUT: gu                           0
// OUT: cas 0 -209 -209
// OUT: cas 1 -209 7
// OUT: cas long 0 -1099511627777 -1099511627777
// OUT: ptr 0 4 20
// OUT: ptr cas 0 4
// OUT: ptr xchg 4 30
// OUT: (long)((char *)__atomic_sub_fetch(&gp, 8, __ATOMIC_SEQ_CST) - (char *)arr) 0
// OUT: __atomic_load_n(&gb, __ATOMIC_SEQ_CST) 1
// OUT: __atomic_exchange_n(&gb, 0, __ATOMIC_SEQ_CST) 1
// OUT: bool cas 0 0 0
// OUT: __atomic_test_and_set(&flag, __ATOMIC_ACQUIRE) 0
// OUT: __atomic_test_and_set(&flag, __ATOMIC_SEQ_CST) 1
// OUT: flag                         0
// OUT: __atomic_test_and_set(&flag, __ATOMIC_RELAXED) 0
// OUT: generic 1 2 3 4 1 2
// OUT: generic cas 0 1 2 1 5 6
// OUT: __sync_fetch_and_add(&s, 5)  10
// OUT: __sync_add_and_fetch(&s, 1)  16
// OUT: __sync_fetch_and_sub(&s, 6)  16
// OUT: __sync_or_and_fetch(&s, 64)  74
// OUT: __sync_fetch_and_and(&s, 0x4f) 74
// OUT: __sync_xor_and_fetch(&s, 1)  75
// OUT: __sync_nand_and_fetch(&s, 0x3) -4
// OUT: __sync_fetch_and_xor(&s, 0x10) -4
// OUT: __sync_fetch_and_nand(&s, 0x7) -20
// OUT: __sync_bool_compare_and_swap(&s, cur, 77) 1
// OUT: __sync_val_compare_and_swap(&s, 1, 2) 77
// OUT: __sync_val_compare_and_swap(&s, 77, 3) 77
// OUT: s                            3
// OUT: __sync_lock_test_and_set(&lk, 1) 0
// OUT: lk                           1
// OUT: lk                           0
// OUT: lock free 1 1 0 1 1
// OUT: __atomic_load_n(&gi, mo)     42
#include <stdio.h>

static signed char gc = -1;
static unsigned short gs = 65535;
static int gi;
static long gl = 1L << 40;
static unsigned long long gu = ~0ull;
static _Bool gb;
static char flag;
static int arr[4] = {10, 20, 30, 40};
static int *gp = arr;
struct P {
    int a, b;
};
static struct P pair = {1, 2};

#define SHOW(fmt, e)                                                                                       \
    do {                                                                                                   \
        printf("%-28s " fmt "\n", #e, e);                                                                  \
    } while (0)

int main(void) {
    printf("macros %d %d %d %d %d %d %d %d\n", __ATOMIC_RELAXED, __ATOMIC_CONSUME, __ATOMIC_ACQUIRE, __ATOMIC_RELEASE, __ATOMIC_ACQ_REL, __ATOMIC_SEQ_CST, __GCC_ATOMIC_INT_LOCK_FREE, __GCC_HAVE_SYNC_COMPARE_AND_SWAP_8);
#if __has_builtin(__atomic_load_n) && __has_builtin(__sync_fetch_and_add) && !__has_builtin(__atomic_fetch_mul)
    printf("has 1 1 0\n");
#else
    printf("has: wrong answer\n");
#endif
    // Loads and stores, every valid order.
    __atomic_store_n(&gi, 5, __ATOMIC_RELAXED);
    int t = __atomic_load_n(&gi, __ATOMIC_RELAXED);
    __atomic_store_n(&gi, t + 1, __ATOMIC_RELEASE);
    t = __atomic_load_n(&gi, __ATOMIC_ACQUIRE);
    __atomic_store_n(&gi, t * 2, __ATOMIC_SEQ_CST);
    SHOW("%d", __atomic_load_n(&gi, __ATOMIC_SEQ_CST));
    SHOW("%d", __atomic_load_n(&gi, __ATOMIC_CONSUME));
    // Exchange.
    SHOW("%d", __atomic_exchange_n(&gi, 100, __ATOMIC_ACQ_REL));
    SHOW("%d", gi);
    // Fetch-and-op and op-and-fetch on every size, with wrap-around.
    SHOW("%d", __atomic_fetch_add(&gc, 2, __ATOMIC_RELAXED));
    SHOW("%d", __atomic_add_fetch(&gc, 127, __ATOMIC_SEQ_CST));
    SHOW("%u", __atomic_fetch_add(&gs, 1, __ATOMIC_SEQ_CST));
    SHOW("%u", __atomic_sub_fetch(&gs, 2, __ATOMIC_RELEASE));
    SHOW("%d", __atomic_fetch_sub(&gi, 1, __ATOMIC_ACQUIRE));
    SHOW("%d", __atomic_and_fetch(&gi, 0x3c, __ATOMIC_SEQ_CST));
    SHOW("%d", __atomic_or_fetch(&gi, 0x101, __ATOMIC_SEQ_CST));
    SHOW("%d", __atomic_xor_fetch(&gi, 0xff, __ATOMIC_SEQ_CST));
    SHOW("%d", __atomic_fetch_nand(&gi, 0xf0, __ATOMIC_SEQ_CST));
    SHOW("%d", gi);
    SHOW("%ld", __atomic_fetch_or(&gl, 1, __ATOMIC_RELAXED));
    SHOW("%ld", __atomic_fetch_xor(&gl, 3, __ATOMIC_SEQ_CST));
    SHOW("%ld", __atomic_nand_fetch(&gl, -4L, __ATOMIC_SEQ_CST));
    SHOW("%llu", __atomic_fetch_add(&gu, 1, __ATOMIC_SEQ_CST));
    SHOW("%llu", __atomic_fetch_and(&gu, 0xffff, __ATOMIC_SEQ_CST));
    SHOW("%llu", gu);
    // Compare-exchange: success, then failure (expected gets the value).
    int expected = 0;
    _Bool ok = __atomic_compare_exchange_n(&gi, &expected, 7, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
    printf("cas %d %d %d\n", ok, expected, gi);
    expected = gi;
    ok = __atomic_compare_exchange_n(&gi, &expected, 7, 1, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE);
    printf("cas %d %d %d\n", ok, expected, gi);
    long le = 99;
    ok = __atomic_compare_exchange_n(&gl, &le, 5L, 0, __ATOMIC_RELEASE, __ATOMIC_RELAXED);
    printf("cas long %d %ld %ld\n", ok, le, gl);
    // Pointers: arithmetic in bytes, compare-exchange, exchange.
    int *was = __atomic_fetch_add(&gp, 4, __ATOMIC_SEQ_CST);
    printf("ptr %d %d %d\n", (int)(was - arr), (int)((char *)gp - (char *)arr), *gp);
    int *e = arr;
    ok = __atomic_compare_exchange_n(&gp, &e, arr + 3, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
    printf("ptr cas %d %d\n", ok, (int)((char *)e - (char *)arr));
    was = __atomic_exchange_n(&gp, arr + 2, __ATOMIC_SEQ_CST);
    printf("ptr xchg %d", (int)((char *)was - (char *)arr));
    printf(" %d\n", *__atomic_load_n(&gp, __ATOMIC_SEQ_CST));
    SHOW("%ld", (long)((char *)__atomic_sub_fetch(&gp, 8, __ATOMIC_SEQ_CST) - (char *)arr));
    // _Bool objects.
    __atomic_store_n(&gb, 1, __ATOMIC_SEQ_CST);
    SHOW("%d", __atomic_load_n(&gb, __ATOMIC_SEQ_CST));
    SHOW("%d", __atomic_exchange_n(&gb, 0, __ATOMIC_SEQ_CST));
    _Bool bf = 1;
    ok = __atomic_compare_exchange_n(&gb, &bf, 1, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
    printf("bool cas %d %d %d\n", ok, bf, gb);
    // test_and_set / clear on a byte.
    SHOW("%d", __atomic_test_and_set(&flag, __ATOMIC_ACQUIRE));
    SHOW("%d", __atomic_test_and_set(&flag, __ATOMIC_SEQ_CST));
    __atomic_clear(&flag, __ATOMIC_RELEASE);
    SHOW("%d", flag);
    SHOW("%d", __atomic_test_and_set(&flag, __ATOMIC_RELAXED));
    // Generic forms on an 8-byte struct.
    struct P a = {3, 4}, b, c;
    __atomic_load(&pair, &b, __ATOMIC_SEQ_CST);
    __atomic_store(&pair, &a, __ATOMIC_SEQ_CST);
    __atomic_exchange(&pair, &b, &c, __ATOMIC_SEQ_CST);
    printf("generic %d %d %d %d %d %d\n", b.a, b.b, c.a, c.b, pair.a, pair.b);
    struct P want = {9, 9}, put = {5, 6};
    _Bool g1 = __atomic_compare_exchange(&pair, &want, &put, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
    printf("generic cas %d %d %d", g1, want.a, want.b);
    _Bool g2 = __atomic_compare_exchange(&pair, &want, &put, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
    printf(" %d %d %d\n", g2, pair.a, pair.b);
    // __sync_*.
    long s = 10;
    SHOW("%ld", __sync_fetch_and_add(&s, 5));
    SHOW("%ld", __sync_add_and_fetch(&s, 1));
    SHOW("%ld", __sync_fetch_and_sub(&s, 6));
    SHOW("%ld", __sync_or_and_fetch(&s, 64));
    SHOW("%ld", __sync_fetch_and_and(&s, 0x4f));
    SHOW("%ld", __sync_xor_and_fetch(&s, 1));
    SHOW("%ld", __sync_nand_and_fetch(&s, 0x3));
    SHOW("%ld", __sync_fetch_and_xor(&s, 0x10));
    SHOW("%ld", __sync_fetch_and_nand(&s, 0x7));
    long cur = s;
    SHOW("%d", __sync_bool_compare_and_swap(&s, cur, 77));
    SHOW("%ld", __sync_val_compare_and_swap(&s, 1, 2));
    SHOW("%ld", __sync_val_compare_and_swap(&s, 77, 3));
    SHOW("%ld", s);
    int lk = 0;
    SHOW("%d", __sync_lock_test_and_set(&lk, 1));
    SHOW("%d", lk);
    __sync_lock_release(&lk);
    __sync_synchronize();
    SHOW("%d", lk);
    // Lock-free queries: constants.
    printf("lock free %d %d %d %d %d\n", __atomic_always_lock_free(1, 0), __atomic_always_lock_free(8, 0), __atomic_always_lock_free(16, 0), __atomic_is_lock_free(4, &gi), __atomic_always_lock_free(sizeof(long), &gl));
    __atomic_thread_fence(__ATOMIC_SEQ_CST);
    __atomic_thread_fence(__ATOMIC_ACQUIRE);
    __atomic_signal_fence(__ATOMIC_SEQ_CST);
    // A memory order that is not a constant counts as seq_cst.
    volatile int mo = __ATOMIC_RELAXED;
    __atomic_store_n(&gi, 42, mo);
    SHOW("%d", __atomic_load_n(&gi, mo));
    return 0;
}

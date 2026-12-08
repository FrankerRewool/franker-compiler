// GNU builtins that touch the frame and the control flow (docs/COMPAT_AUDIT.md
// G7): `__builtin_alloca` (and `alloca.h`), `__builtin_alloca_with_align`,
// `__builtin_frame_address`, `__builtin_return_address`,
// `__builtin_unreachable`, `__builtin_trap` (raises SIGILL). Expected output:
// gcc. Both backends (Cranelift since §35: it splits a function at its
// `alloca`s).
// GCC: -std=gnu11
// OUT: sum_squares: 0 285 332833500
// OUT: mixed: 4325 100275
// OUT: loop_alloca: 63000
// OUT: aligned: 0 sizes: 0
// OUT: frame address above locals: 1, 16-aligned: 1
// OUT: callee frame below ours: 1
// OUT: return address: 1 1
// OUT: parent frame is ours: 1, not two up: 1
// OUT: classify: 10 20
// OUT: trapping
// OUT: trap: SIGILL
// EXIT: 3
#include <alloca.h>
#include <stdio.h>
#include <stdint.h>
#include <string.h>

// (From <signal.h> and <unistd.h>.)
#define SIGILL 4
typedef void (*sighandler_t)(int);
extern sighandler_t signal(int, sighandler_t);
extern long write(int, const void *, unsigned long);
extern void _exit(int);

// Dynamically sized local array, filled and summed.
static long sum_squares(int n) {
    long *a = alloca(n * sizeof(long));
    for (int i = 0; i < n; i++)
        a[i] = (long)i * i;
    long s = 0;
    for (int i = 0; i < n; i++)
        s += a[i];
    return s;
}

// Several blocks, one of them freed with the function and used by a callee
// that also allocates and makes calls with stack arguments.
static long many_args(long a, long b, long c, long d, long e, long f, long g, long h, long i, long j) {
    return a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g + 8 * h + 9 * i + 10 * j;
}

static long mixed(int n) {
    char *p = alloca(n);
    memset(p, 'x', n);
    p[n - 1] = 0;
    long *q = alloca(3 * sizeof(long));
    q[0] = (long)strlen(p);
    q[1] = many_args(1, 2, 3, 4, 5, 6, 7, 8, 9, q[0]);
    q[2] = (long)(uintptr_t)q % 16;
    return q[0] * 1000 + q[1] + q[2];
}

// alloca in a loop: the stack grows until the function returns.
static int loop_alloca(int n) {
    int total = 0;
    for (int i = 1; i <= n; i++) {
        int *p = alloca(64 * sizeof(int));
        for (int k = 0; k < 64; k++)
            p[k] = i + k;
        total += p[63] - p[0];
    }
    return total;
}

static int aligned_block(void) {
    void *p = __builtin_alloca_with_align(100, 128);
    return (int)((uintptr_t)p % 16);
}

static int sizes(void) {
    int bad = 0;
    for (int n = 0; n < 200; n += 7) {
        unsigned char *p = alloca(n + 1);
        if ((uintptr_t)p % 16)
            bad++;
        memset(p, n, n + 1);
        for (int i = 0; i <= n; i++)
            if (p[i] != (unsigned char)n)
                bad++;
    }
    return bad;
}

static void *frame_of(void) { return __builtin_frame_address(0); }
static void *ret_of(void) { return __builtin_return_address(0); }
// One frame up: the frame of the caller (both compilers keep frame pointers here).
static __attribute__((noinline)) void *parent_frame(void) { return __builtin_frame_address(1); }
// The add after the call keeps it out of tail position. A tail call leaves no
// grandparent frame on the chain: gcc -O2 -fno-omit-frame-pointer and
// franker-native since audit S2 (docs/COMPAT_AUDIT.md §44.2) printed
// "not two up: 0" before. (Plain gcc -O2 prints 0 as well: it keeps no frame
// pointer in `grandparent_frame`.)
static volatile int frame_zero;
static __attribute__((noinline)) void *grandparent_frame(void) { return (char *)parent_frame() + frame_zero; }

static int classify(int x) {
    switch (x) {
    case 0: return 10;
    case 1: return 20;
    default: __builtin_unreachable();
    }
}

static void on_ill(int sig) {
    static const char msg[] = "trap: SIGILL\n";
    (void)sig;
    write(1, msg, sizeof msg - 1);
    _exit(3);
}

int main(int argc, char **argv) {
    (void)argv;
    printf("sum_squares: %ld %ld %ld\n", sum_squares(1), sum_squares(10), sum_squares(1000));
    printf("mixed: %ld %ld\n", mixed(5), mixed(100));
    printf("loop_alloca: %d\n", loop_alloca(1000));
    printf("aligned: %d sizes: %d\n", aligned_block(), sizes());
    int local;
    void *fp = __builtin_frame_address(0);
    printf("frame address above locals: %d, 16-aligned: %d\n", (char *)fp > (char *)&local, (uintptr_t)fp % 16 == 0);
    void *callee_fp = frame_of();
    printf("callee frame below ours: %d\n", (char *)callee_fp < (char *)fp);
    void *ra = ret_of();
    // The return address of `ret_of` is in `main` (the call site), not on the stack.
    printf("return address: %d %d\n", ra != NULL, (uintptr_t)ra - (uintptr_t)main < 16384);
    printf("parent frame is ours: %d, not two up: %d\n", parent_frame() == fp, grandparent_frame() != fp);
    printf("classify: %d %d\n", classify(argc - 1), classify(argc));
    signal(SIGILL, on_ill);
    if (argc > 5)
        __builtin_trap();
    printf("trapping\n");
    fflush(stdout);
    __builtin_trap();
    return 0;
}

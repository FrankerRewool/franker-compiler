// Unwind information (.eh_frame) of the native backend.
//
// The program single-steps its own code: a SIGUSR1 handler sets the trap
// flag (TF) in the interrupted context, so the CPU raises SIGTRAP after
// every instruction until `stop` is set. At every one of those instruction
// boundaries — inside prologues, epilogues, between pushes of callee-saved
// registers, after `ret` in the middle of a function — the SIGTRAP handler
// unwinds the stack with glibc's backtrace() and checks that it reaches
// main and its callers exactly as a synchronous backtrace from `run` did.
// Wrong or missing CFI breaks the chain or misplaces a frame.
//
// A synchronous backtrace through recursion is checked too.
//
// The system structures are declared here (the bundled headers have no
// signal.h): glibc x86-64 layouts of `struct sigaction` and `ucontext_t`.
// BACKEND: franker-native
// OUT: sync depth ok=1
// OUT: traps>500=1 bad=0
// OUT: result=2257
// OUT: tail=830
// OUT: leaf=24

int printf(const char *fmt, ...);
int backtrace(void **buffer, int size);
int raise(int sig);

struct k_sigaction {
    void (*handler)(int, void *, void *);
    unsigned long mask[16];
    int flags;
    void (*restorer)(void);
};
int sigaction(int sig, const struct k_sigaction *act, struct k_sigaction *old);

#define SIGTRAP 5
#define SIGUSR1 10
#define SA_SIGINFO 4
#define EFLAGS_OFFSET 176 /* uc_mcontext.gregs[REG_EFL] */
#define TF 0x100UL

static void *ref[64];
static int ref_n;
static volatile int stop;
static volatile int traps;
static volatile int bad;

static void set_tf(void *uc, int on) {
    unsigned long *efl = (unsigned long *)((char *)uc + EFLAGS_OFFSET);
    if (on)
        *efl |= TF;
    else
        *efl &= ~TF;
}

static void on_usr1(int sig, void *info, void *uc) {
    (void)sig;
    (void)info;
    set_tf(uc, 1);
}

static void on_trap(int sig, void *info, void *uc) {
    void *buf[64];
    int n, i, tail;
    (void)sig;
    (void)info;
    if (stop) {
        set_tf(uc, 0);
        return;
    }
    traps = traps + 1;
    n = backtrace(buf, 64);
    // Frames of main and its callers: everything but `run` itself.
    tail = ref_n - 1;
    if (n < tail + 3) {
        bad = bad + 1;
        return;
    }
    for (i = 0; i < tail; i++) {
        if (buf[n - tail + i] != ref[ref_n - tail + i]) {
            bad = bad + 1;
            return;
        }
    }
}

// Values live across calls (callee-saved registers), several returns.
static int work(int depth, int x) {
    int a, b, c, r;
    if (depth == 0)
        return x * 3 + 1;
    a = x + depth;
    b = x ^ depth;
    c = x * depth;
    r = work(depth - 1, a) + work(depth - 1, b);
    if (r & 1)
        return r + a + b + c;
    return r - c;
}

static double fwork(double d, int n) {
    if (n == 0)
        return d;
    return fwork(d * 0.5, n - 1) + d;
}

static volatile int sink;
static int (*volatile deep_ptr)(int, void **);

static int deep(int n, void **buf) {
    int r;
    if (n == 0)
        return backtrace(buf, 64);
    r = deep_ptr(n - 1, buf);
    sink = n;
    return r;
}

static int (*volatile work_ptr)(int, int) = work;

// Tail calls (audit S2, docs/COMPAT_AUDIT.md §44.2): the epilogue runs before
// the `jmp`, so the callee starts on the caller's return address. The steps
// cover the restores before the jump (`y` lives in a callee-saved register
// across the first call) and the jump through a register.
static int tail_saved(int x, int y) {
    int a = work(2, x);
    return work(3, a + y);
}
static int tail_indirect(int x, int y) { return work_ptr(2, x * y); }
static int (*volatile tail_saved_ptr)(int, int) = tail_saved;
static int (*volatile tail_indirect_ptr)(int, int) = tail_indirect;
static int tail_total;

// Functions without a frame (audit S1b, docs/COMPAT_AUDIT.md §44.3): CFA =
// rsp+8 at every instruction, rbp still the caller's. `tail_indirect` above
// is one (its only call is a tail call); this leaf has two returns.
static int leaf_mix(int x, int y) {
    if (x > y)
        return (x - y) * 3;
    return (y ^ x) + 7;
}
static int (*volatile leaf_ptr)(int, int) = leaf_mix;
static int leaf_total;

static int run(void) {
    struct k_sigaction sa;
    int i, total = 0;
    ref_n = backtrace(ref, 64);
    for (i = 0; i < 16; i++)
        sa.mask[i] = 0;
    sa.flags = SA_SIGINFO;
    sa.restorer = 0;
    sa.handler = on_usr1;
    sigaction(SIGUSR1, &sa, 0);
    sa.handler = on_trap;
    sigaction(SIGTRAP, &sa, 0);
    raise(SIGUSR1);
    for (i = 0; i < 3; i++)
        total += work_ptr(5, i * 7 + 1);
    total += (int)fwork(3.0, 4);
    tail_total = tail_saved_ptr(1, 2) + tail_indirect_ptr(4, 9);
    leaf_total = leaf_ptr(5, 2) + leaf_ptr(1, 9);
    stop = 1;
    return total;
}

int main(void) {
    void *buf[64];
    int n;
    deep_ptr = deep;
    n = deep(20, buf);
    printf("sync depth ok=%d\n", n >= 20 + 3);
    int r = run();
    printf("traps>500=%d bad=%d\n", traps > 500, bad);
    printf("result=%d\n", r);
    printf("tail=%d\n", tail_total);
    printf("leaf=%d\n", leaf_total);
    return 0;
}

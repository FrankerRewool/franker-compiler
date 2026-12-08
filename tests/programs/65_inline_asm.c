// Inline `asm` (docs/COMPAT_AUDIT.md §33, G11): basic and extended `asm`
// with register, memory, immediate, matching, fixed-register, SSE and flag
// operands, clobbers (also of callee-saved registers), `asm goto` with and
// without outputs (an output read on the way the template jumps to too),
// `%=` in a function inlined twice, operand modifiers (`%h` of rsi too),
// flag outputs of pointer and struct type, the "memory" clobber against
// the optimizer, symbol references from the template (a global, its GOT entry, a thread-local by `@tpoff`) and
// `asm` labels on declarations. Every
// template is position-independent and keeps to its own frame, so the
// program runs the same with both backends. Expected output: gcc.
// GCC: -std=gnu11
// OUT: add 42 rmw 22 mem 12 101202 mul 0x1:0xfffffffc
// OUT: saved 31 sum 1022
// OUT: flags 1 0 0 1 0 classify -1 0 1
// OUT: goto 1 0 4 1:-20 0:2 popcount 3 8
// OUT: sse 3.75 1.5 imm 24 42 -5 1001
// OUT: modifiers 0x1212 0xffff0034 64
// OUT: symbols 10 10 5 labels 21 21 3 3
// OUT: struct 7:9 bytes 6 cpuid ok
// OUT: memory 708 same 6 si 0xffff5678 flagtypes 10 1
#include <stdio.h>
#include <string.h>

int counter = 10;
int mem_word = 1;
__thread int tv = 5;

static int add(int a, int b) {
    int r;
    __asm__("addl %2, %0" : "=r"(r) : "0"(a), "r"(b));
    return r;
}

static long rmw(long x) {
    __asm__("imulq $3, %0\n\taddq $1, %0" : "+r"(x));
    return x;
}

static int mem_ops(int v) {
    int m;
    __asm__("movl %1, %0" : "=m"(m) : "r"(v));
    __asm__("addl $5, %0" : "+m"(m));
    return m;
}

// Two memory outputs: each address in a register of its own.
static int two_mems(int a, int b) {
    int x = a, y = b;
    __asm__("addl %2, %0\n\taddl %3, %1" : "+m"(x), "+m"(y) : "r"(100), "r"(200));
    return x * 1000 + y;
}

static unsigned long long mul64(unsigned a, unsigned b) {
    unsigned lo, hi;
    __asm__("mull %3" : "=a"(lo), "=d"(hi) : "0"(a), "r"(b) : "cc");
    return ((unsigned long long)hi << 32) | lo;
}

// Callee-saved registers clobbered: the code around keeps its values.
static int callee_saved(int x) {
    int r;
    __asm__("movl %1, %%ebx\n\tmovl %%ebx, %%r12d\n\tleal 1(%%r12), %0\n\txorl %%r13d, %%r13d\n\txorl %%r14d, %%r14d\n\txorl %%r15d, %%r15d"
            : "=r"(r)
            : "r"(x)
            : "rbx", "r12", "r13", "r14", "r15");
    return r;
}

// Values live across an `asm` that clobbers every allocatable register.
static int live_across(int a, int b, int c) {
    int x = a * 3, y = b * 5, z = c * 7;
    __asm__ volatile("xorl %%eax, %%eax\n\txorl %%ebx, %%ebx\n\txorl %%ecx, %%ecx\n\txorl %%edx, %%edx\n\t"
                     "xorl %%esi, %%esi\n\txorl %%edi, %%edi\n\txorl %%r8d, %%r8d\n\txorl %%r9d, %%r9d\n\t"
                     "xorl %%r10d, %%r10d\n\txorl %%r11d, %%r11d\n\txorl %%r12d, %%r12d\n\txorl %%r13d, %%r13d\n\t"
                     "xorl %%r14d, %%r14d\n\txorl %%r15d, %%r15d\n\txorps %%xmm0, %%xmm0\n\txorps %%xmm8, %%xmm8"
                     :
                     :
                     : "rax", "rbx", "rcx", "rdx", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15", "xmm0", "xmm8", "cc");
    return x + y + z;
}

static int is_zero(unsigned x) {
    int z;
    __asm__("testl %1, %1" : "=@ccz"(z) : "r"(x));
    return z;
}

static int below(unsigned a, unsigned b) {
    _Bool c;
    __asm__("cmpl %2, %1" : "=@ccb"(c) : "r"(a), "r"(b));
    return c;
}

static int classify(int x) {
    __asm__ goto("testl %0, %0\n\tjs %l1\n\tjz %l[zero]" : : "r"(x) : "cc" : negative, zero);
    return 1;
negative:
    return -1;
zero:
    return 0;
}

// `asm goto` with an output, valid on both ways out.
static int dec_hits_zero(int x, int *out) {
    int r = x;
    __asm__ goto("subl $1, %0\n\tjz %l[hit]" : "+r"(r) : : "cc" : hit);
    *out = r;
    return 0;
hit:
    *out = r;
    return 1;
}

// `asm goto` with an output read on the way it jumps to (gcc: with `+`
// the output is valid on every way out).
static int dec_below_zero(int x, int *out) {
    int r = x;
    __asm__ goto("subl $3, %0\n\tjs %l[neg]" : "+r"(r) : : "cc" : neg);
    *out = r;
    return 0;
neg:
    *out = r * 10;
    return 1;
}

// Inlined twice at -O2: `%=` keeps the labels of the copies apart.
static inline int popcount(unsigned x) {
    int n;
    __asm__("xorl %0, %0\n"
            ".Ltop%=:\n\t"
            "testl %1, %1\n\t"
            "jz .Lend%=\n\t"
            "leal -1(%q1), %%ecx\n\t"
            "andl %%ecx, %1\n\t"
            "incl %0\n\t"
            "jmp .Ltop%=\n"
            ".Lend%=:"
            : "=&r"(n), "+r"(x)
            :
            : "ecx", "cc");
    return n;
}

static double addsd(double a, double b) {
    __asm__("addsd %1, %0" : "+x"(a) : "x"(b));
    return a;
}

static float sqrtss(float a) {
    float r;
    __asm__("sqrtss %1, %0" : "=x"(r) : "x"(a));
    return r;
}

#define SHIFT 3
static unsigned shl(unsigned x) {
    __asm__("shll %1, %0" : "+r"(x) : "i"(SHIFT));
    return x;
}

static long imm_c(void) {
    long r;
    __asm__("movq $%c1 + 2, %0" : "=r"(r) : "i"(40));
    return r;
}

static int imm_n(void) {
    int r = 0;
    __asm__("addl $%n1, %0" : "+r"(r) : "n"(5));
    return r;
}

static int imm_or_reg(int x) {
    __asm__("addl %1, %0" : "+r"(x) : "ri"(1000));
    return x;
}

// %h (high byte), %b, %w, %k, %q.
static unsigned modifiers(unsigned x, unsigned *w, int *q) {
    unsigned r = x;
    __asm__("movb %h0, %b0" : "+Q"(r));
    unsigned v = 0xffffffffu;
    __asm__("movw %w1, %w0" : "+r"(v) : "r"(0x34u));
    *w = v;
    long big = 0;
    int k = 64;
    __asm__("movslq %k1, %q0" : "=r"(big) : "r"(k));
    *q = (int)big;
    return r;
}

static int read_global(void) {
    int r;
    __asm__("movl counter(%%rip), %0" : "=r"(r));
    return r;
}

static int read_through_got(void) {
    int r;
    __asm__("movq counter@GOTPCREL(%%rip), %%rax\n\tmovl (%%rax), %0" : "=r"(r) : : "rax");
    return r;
}

static int read_tls(void) {
    int r;
    __asm__("movl %%fs:tv@tpoff, %0" : "=r"(r));
    return r;
}

// `asm` labels on declarations (glibc's `__REDIRECT`): two names for one
// symbol, and a definition under another symbol name.
int times_seven(int x) { return 7 * x; }
extern int by_label(int) __asm__("times_seven");
int renamed(void) __asm__("renamed_impl");
int renamed(void) { return 3; }
extern int renamed_again(void) __asm__("renamed_impl");

struct pair { short a, b; };

static struct pair swap_halves(struct pair p) {
    __asm__("roll $16, %0" : "+r"(p));
    return p;
}

static int copy_bytes(char *dst, const char *src, unsigned long n) {
    __asm__ volatile("rep movsb" : "+D"(dst), "+S"(src), "+c"(n) : : "memory");
    return (int)n;
}

// The "memory" clobber: a store before the statement is not carried past
// it, a load before it is not reused after it.
static int memory_clobber(void) {
    mem_word = 1;
    __asm__ volatile("addl $6, mem_word(%%rip)" ::: "memory");
    int a = mem_word;
    __asm__ volatile("incl mem_word(%%rip)" ::: "memory");
    int b = mem_word;
    return a * 100 + b;
}

// `asm goto` whose ways out all reach the same place still runs.
static int goto_same_place(int x) {
    __asm__ goto("addl $5, %0\n\tjc %l[done]" : "+r"(x) : : "cc" : done);
done:
    return x;
}

// %h of rsi: gcc prints its 16-bit name.
static unsigned high_of_si(unsigned x) {
    unsigned r = 0xffff0000u;
    __asm__("movw %h1, %w0" : "+r"(r) : "S"(x));
    return r;
}

// Flag outputs of pointer and struct type: 0 or 1 in all their bytes.
struct flag_word { short lo, hi; };
static int flag_types(int x) {
    void *p;
    struct flag_word w;
    __asm__("testl %2, %2" : "=@ccz"(p), "=@ccnz"(w) : "r"(x));
    return (p != 0) * 10 + w.lo + w.hi;
}

static int cpuid_ok(void) {
    unsigned a, b, c, d;
    __asm__ volatile("cpuid" : "=a"(a), "=b"(b), "=c"(c), "=d"(d) : "0"(0u), "2"(0u));
    return a > 0 && b != 0;
}

int main(void) {
    __asm__("nop");
    __asm__ volatile("" ::: "memory");
    printf("add %d rmw %ld mem %d %d mul %#x:%#x\n", add(40, 2), rmw(7), mem_ops(7), two_mems(1, 2), (unsigned)(mul64(0xfffffffeu, 2) >> 32), (unsigned)mul64(0xfffffffeu, 2));
    printf("saved %d sum %d\n", callee_saved(30), live_across(100, 101, 31));
    // (0x12300: an `int` flag output is 0 or 1 in all its bytes.)
    printf("flags %d %d %d %d %d classify %d %d %d\n", is_zero(0), is_zero(5), is_zero(0x12300), below(1, 2), below(2, 1), classify(-4), classify(0), classify(9));
    int out = 0, out2 = 0, out3 = 0, out4 = 0;
    int h1 = dec_hits_zero(1, &out), h2 = dec_hits_zero(5, &out2);
    int n1 = dec_below_zero(1, &out3), n2 = dec_below_zero(5, &out4);
    printf("goto %d %d %d %d:%d %d:%d popcount %d %d\n", h1, h2, out2, n1, out3, n2, out4, popcount(0x13), popcount(0xff));
    unsigned w;
    int q;
    unsigned m = modifiers(0x1234, &w, &q);
    printf("sse %.2f %.1f imm %u %ld %d %d\n", addsd(1.25, 2.5), (double)sqrtss(2.25f), shl(3), imm_c(), imm_n(), imm_or_reg(1));
    printf("modifiers %#x %#x %d\n", m, w, q);
    printf("symbols %d %d %d labels %d %d %d %d\n", read_global(), read_through_got(), read_tls(), by_label(3), times_seven(3), renamed(), renamed_again());
    struct pair p = swap_halves((struct pair){9, 7});
    char buf[8] = {0};
    int left = copy_bytes(buf, "abcdef", 6);
    printf("struct %d:%d bytes %d cpuid %s\n", p.a, p.b, (int)strlen(buf) + left, cpuid_ok() ? "ok" : "no");
    printf("memory %d same %d si %#x flagtypes %d %d\n", memory_clobber(), goto_same_place(1), high_of_si(0x12345678u), flag_types(0), flag_types(5));
    return 0;
}

// GNU cast to a union, arithmetic on `void *` and function pointers,
// `sizeof(void)`, and labels as values with computed `goto`
// (docs/COMPAT_AUDIT.md G6). `(union U)x` holds `x` in the member of its
// type; `void *` moves in bytes; `&&label` and `goto *p` dispatch an
// interpreter loop, a state table in a `static` array, label differences
// as offsets. Expected output: gcc.
// GCC: -std=gnu11
// OUT: 42 3.5 7
// OUT: 1 1 1 0
// OUT: 12 3 8 1
// OUT: 4 4
// OUT: 10 20 30 0 done
// OUT: 11006 9
// OUT: 12 12 2
// OUT: 100 200 300
#include <stdio.h>
#include <string.h>

union U { int i; double d; char c[8]; };
union V { long l; float f; };

static union U make_u(int x) { return (union U)x; }
static double as_double(double d) { union U u = (union U)d; return u.d; }

// A tiny bytecode interpreter dispatched through label addresses.
static int run(const unsigned char *code) {
    static const void *const dispatch[] = { &&op_halt, &&op_inc, &&op_dec, &&op_double, &&op_jnz };
    int acc = 0, steps = 0;
    const unsigned char *pc = code;
#define NEXT goto *dispatch[*pc++]
    NEXT;
op_inc:
    acc += 1; steps++;
    NEXT;
op_dec:
    acc -= 1; steps++;
    NEXT;
op_double:
    acc *= 2; steps++;
    NEXT;
op_jnz:
    if (acc != 0) pc = code + *pc; else pc++;
    steps++;
    NEXT;
op_halt:
    return acc * 1000 + steps;
#undef NEXT
}

static int state_machine(int start) {
    void *state = start == 0 ? &&s0 : start == 1 ? &&s1 : &&s2;
    int trace = 0;
    goto *state;
s0: trace = trace * 10 + 0; state = &&s1; goto *state;
s1: trace = trace * 10 + 1; state = &&s2; goto *state;
s2: trace = trace * 10 + 2;
    return trace;
}

static int offsets(int k) {
    static const int off[] = { &&a - &&a, &&b - &&a, &&c - &&a };
    goto *(&&a + off[k]);
a:  return 100;
b:  return 200;
c:  return 300;
}

static int twice(int x) { return 2 * x; }

int main(void) {
    union U u = (union U)42;
    union U d = (union U)3.5;
    union V v = (union V)7L;
    printf("%d %.1f %ld\n", u.i, d.d, v.l);
    printf("%d %d %d %d\n", make_u(1).i, (int)as_double(1.0), ((union U)1).i, (int)(make_u(0).c[3]));

    // (Room for the terminating NUL: the corpus builds without diagnostics.)
    char buf[17] = "0123456789abcdef";
    void *p = buf;
    void *q = p + 12;
    printf("%d %d %d %d\n", (int)(q - p), (int)((char *)(p + 3))[0] - '0', (int)(sizeof(void)) * 8, (int)(p - p + 1));
    char *cq = (char *)p;
    cq += 2;
    void *r = cq;
    r += 2;
    r -= 1;
    ++r;
    printf("%d %d\n", (int)(r - p), (int)((char *)r - buf));

    // Function pointers move by one byte, as `sizeof` of a function is 1.
    int (*fp)(int) = twice;
    int (*fp2)(int) = fp + 1;
    printf("%d %d %d %d done\n", (int)((char *)fp2 - (char *)fp) * 10, (int)(sizeof(twice)) * 20, 30, 0 * (int)(fp2 - fp));

    static const unsigned char prog[] = { 1, 1, 1, 3, 3, 2, 0 };   // inc inc inc double double dec halt
    static const unsigned char loop[] = { 1, 1, 1, 2, 4, 3, 0 };   // inc x3; 3: dec; jnz 3; halt
    printf("%d %d\n", run(prog), run(loop));
    printf("%d %d %d\n", state_machine(0), state_machine(1), state_machine(2));
    printf("%d %d %d\n", offsets(0), offsets(1), offsets(2));
    return 0;
}

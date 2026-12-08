// GNU function attributes (docs/COMPAT_AUDIT.md §24-25, step G5) in one
// program: `cleanup` on every way out of a scope (block end, `return` with
// the value computed first, `break`, `continue`, `goto`, nested scopes in
// reverse order), `pure`/`const` calls that see each change of memory and
// are not merged across it, `noinline`, `always_inline`, and a `noreturn`
// function that ends the program with its exit status. Expected output:
// gcc 13 (also checked against it by the e2e harness where gcc exists).
// OUT: cleanup 2
// OUT: cleanup 1
// OUT: r1 12
// OUT: cleanup 2
// OUT: cleanup 3
// OUT: cleanup 1
// OUT: r0 3
// OUT: body 0
// OUT: cleanup 10
// OUT: cleanup 11
// OUT: body 2
// OUT: cleanup 12
// OUT: cleanup 13
// OUT: cleanup 200
// OUT: after goto
// OUT: cleanup 100
// OUT: ret_g 5 g 105
// OUT: pure 1 2 sq 18 noinl 7 twice 8
// OUT: dying 3
// EXIT: 3
#include <stdio.h>
#include <stdlib.h>

static void cleanup_int(int *p) { printf("cleanup %d\n", *p); }

static int f_return(int n) {
    int a __attribute__((cleanup(cleanup_int))) = 1;
    {
        int b __attribute__((cleanup(cleanup_int))) = 2;
        if (n) return b + a * 10;
    }
    int c __attribute__((cleanup(cleanup_int))) = 3;
    return c;
}

static void loop(void) {
    for (int i = 0; i < 4; i++) {
        int v __attribute__((cleanup(cleanup_int))) = 10 + i;
        if (i == 1) continue;
        if (i == 3) break;
        printf("body %d\n", i);
    }
}

static void jump(void) {
    int a __attribute__((cleanup(cleanup_int))) = 100;
    {
        int b __attribute__((cleanup(cleanup_int))) = 200;
        goto out;
    }
out:
    printf("after goto\n");
}

static int g;
static void bump(int *p) { (void)p; g += 100; }
/* The returned value is computed before the cleanup runs. */
static int ret_g(void) {
    int x __attribute__((cleanup(bump))) = 0;
    g = 5;
    return g;
}

static int counter;
__attribute__((noinline)) static int noinl(int x) { return x + counter; }
__attribute__((pure)) static int peek(void) { return counter; }
__attribute__((const)) static int sq(int x) { return x * x; }
static inline __attribute__((always_inline)) int twice(int x) { return x * 2; }

__attribute__((noreturn)) static void die(int c) {
    printf("dying %d\n", c);
    exit(c);
}

int main(int argc, char **argv) {
    (void)argv;
    printf("r1 %d\n", f_return(1));
    printf("r0 %d\n", f_return(0));
    loop();
    jump();
    int r = ret_g();
    printf("ret_g %d g %d\n", r, g);
    counter = 1;
    int a = peek();
    counter = 2;
    int b = peek();
    int t = sq(3) + sq(3);
    printf("pure %d %d sq %d noinl %d twice %d\n", a, b, t, noinl(5), twice(4));
    if (argc > 0) die(3);
    printf("not reached\n");
    return 0;
}

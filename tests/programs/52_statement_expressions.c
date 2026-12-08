// GNU statement expressions `({ ...; value; })` (docs/COMPAT_AUDIT.md G6):
// the value of the last expression statement, `void` when the last
// statement is another kind; declarations, loops and `cleanup` variables
// inside; macros that evaluate their arguments once; jumps out of one
// (`return`, `break`, `continue`, `goto`); struct and pointer values;
// nested statement expressions; the value computed before the `cleanup`s
// run. Expected output: gcc.
// GCC: -std=gnu11
// OUT: 7 12 5
// OUT: 3 5 2
// OUT: 21 1
// OUT: sum 10 fact 120
// OUT: 4 9
// OUT: cleanup 2
// OUT: cleanup 1
// OUT: 42
// OUT: 42 100
// OUT: a b 3 7
// OUT: 5 hello
// OUT: 0 1 3 6
// OUT: found 3
// OUT: 9
// OUT: void ok
// OUT: 5
// OUT: 25 25
#include <stdio.h>
#include <string.h>

#define MAX(a, b) ({ __typeof__(a) a_ = (a); __typeof__(b) b_ = (b); a_ > b_ ? a_ : b_; })
#define SQUARE(x) ({ int x_ = (x); x_ * x_; })

struct P { int x, y; };
static int calls;
static int next(void) { return ++calls; }

static void cleanup_print(int *p) { printf("cleanup %d\n", *p); }
static void zap(int *p) { *p = 0; }

static int with_cleanup(void) {
    int r = ({
        int a __attribute__((cleanup(cleanup_print))) = 1;
        int b __attribute__((cleanup(cleanup_print))) = 2;
        a + b + 39;
    });
    return r;
}

static int early(int n) {
    for (int i = 0; i < 10; i++) {
        int v = ({ if (i == n) return i * 10; i + 1; });
        if (v > 100) break;
    }
    return -1;
}

static int find(const int *a, int n, int key) {
    int idx = ({ int k = -1; for (int i = 0; i < n; i++) if (a[i] == key) { k = i; break; } k; });
    return idx;
}

int main(void) {
    int x = 3;
    int m = MAX(next(), 7);          // next() evaluated once
    printf("%d %d %d\n", m, MAX(x, 12), calls + 4);
    printf("%d %d %d\n", ({ 3; }), ({ int t = 2; t + 3; }), ({ ({ 1; }) + 1; }));
    printf("%d %d\n", SQUARE(3) + SQUARE(2 + 2) - 4, SQUARE(1));

    int sum = 0;
    ({ for (int i = 1; i <= 4; i++) sum += i; });
    int fact = ({ int f = 1; for (int i = 2; i <= 5; i++) f *= i; f; });
    printf("sum %d fact %d\n", sum, fact);

    // Statement expressions are rvalues of the last expression's type.
    long wide = ({ long q = 4; q; });
    double dv = ({ double e = 2.5; e * 2; });
    printf("%d %d\n", (int)sizeof(({ char c = 1; c; })) + 3, (int)(wide + dv));

    printf("%d\n", with_cleanup());
    printf("%d %d\n", early(4) + 2, early(10) * 0 + 100);

    struct P p = ({ struct P t = { 1, 2 }; t.x += 6; t.y += 5; t; });
    char *names[2] = { "a", "b" };
    char *n0 = ({ names[0]; });
    char *n1 = ({ names[1]; });
    printf("%s %s %d %d\n", n0, n1, p.x - 4, p.y);

    const char *greet = ({ static const char g[] = "hello"; g; });
    printf("%d %s\n", (int)strlen(greet), greet);

    int arr[] = { 5, 3, 8, 1 };
    printf("%d %d %d %d\n", ({ 0; }), ({ int t = arr[3]; t; }), ({ arr[1]; }), ({ arr[0] + arr[3]; }));
    printf("found %d\n", find(arr, 4, 1));
    int g = 0;
    {
        int k = ({ int a2 = 2; goto skip; a2; });
        g = k;
    }
skip:
    printf("%d\n", g + 9);
    ({ printf("void "); });
    ({ ; });
    printf("ok\n");
    // The value is taken before the cleanup (which zeroes the variable).
    int kept = ({ int z __attribute__((cleanup(zap))) = 5; z; });
    printf("%d\n", kept);
    int lz = 0;
    int sq = ({ int s = 5; lz += s; s * s; });
    printf("%d %d\n", sq, sq + lz - 5);
    return 0;
}

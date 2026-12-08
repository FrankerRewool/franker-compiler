// GNU `typeof` / `__typeof__` / `__typeof` and `__auto_type`
// (docs/COMPAT_AUDIT.md G6): of an expression (not evaluated; arrays and
// functions do not decay; qualifiers kept) and of a type name, in
// declarations, casts, `sizeof`, parameters and results; `__auto_type`
// takes the type of its initializer after lvalue conversion. Expected
// output: gcc (the reference is compiled with -std=gnu11, where `typeof`
// is a keyword).
// GCC: -std=gnu11
// OUT: 4 8 4 8 8 8 4
// OUT: 10 42 16 1 120
// OUT: abc 8
// OUT: 7 3 -1 4294967295
// OUT: 1 0
// OUT: 4 8 8 8 8 8 8
// OUT: 3 8 4 8 8 8 8 1 42
// OUT: 12
// OUT: 0 1 2
// OUT: 6 5 6
// OUT: 3 1 5
#include <stdio.h>

struct S { int a; char b; double c; };
typedef int arr3[3];

#define SWAP(a, b) do { typeof(a) t_ = (a); (a) = (b); (b) = t_; } while (0)

static int twice(int x) { return 2 * x; }
static int calls;
static int counted(void) { return ++calls; }

typeof(twice) *table[1] = { twice };
static typeof(int) square(typeof(int) x) { return x * x; }
typeof(1L + 1) global_long = 5;
__auto_type global_auto = 3.5f;

int main(void) {
    int i = 5, j = 6;
    long l = 7;
    const int ci = 9;
    double d = 1.5;
    char s[10] = "hi";

    typeof(i) i2 = 6;
    __typeof__(l) l2 = 8;
    __typeof(ci) c2 = 3;
    typeof(i + l) sum = i + l;
    typeof(d * 2) dd = d * 2;
    typeof(&i) pi = &i;
    typeof(*pi) v = *pi;
    typeof(s) s2;
    typeof(twice) *fp = twice;
    typeof(int[4]) a4 = { 1, 2, 3, 4 };
    typeof(struct S) st = { 1, 'x', 2.5 };
    typeof(const char *) cp = "abc";
    typeof(1 ? i : l) cond = 11;
    printf("%zu %zu %zu %zu %zu %zu %zu\n", sizeof i2, sizeof l2, sizeof c2, sizeof sum, sizeof dd, sizeof pi, sizeof v);
    printf("%zu %d %zu %d %d\n", sizeof s2, fp(21), sizeof a4, st.a, st.b);
    printf("%s %zu\n", cp, sizeof cond);

    // The operand of typeof is not evaluated.
    int before = calls;
    typeof(counted()) unused = 0;
    (void)unused;
    unsigned u = 1;
    typeof(u) u2 = -1;
    typeof(-1) minus = -1;
    printf("%d %d %d %u\n", calls - before + 7 + (int)sizeof(typeof(counted())) - 4, 3, minus, u2);

    // Qualifiers of the operand are kept: `ci2` is const, `cu` is not.
    typeof(ci) ci2 = 1;
    typeof(ci + 0) cu = 2;
    cu = 3;
    printf("%d %d\n", ci2 == 1, cu == 2);

    SWAP(i, j);
    typeof(arr3) t3 = { 1, 2, 3 };
    typeof(typeof(i)) nested = 4;
    printf("%zu %zu %zu %zu %zu %zu %zu\n", sizeof(t3) / 3, sizeof(typeof(l)), sizeof(typeof(s)) - 2, sizeof(typeof(&s)), sizeof(typeof(twice(1))) + 4, sizeof(typeof(table[0])), sizeof(typeof(nested)) + 4);

    // `__auto_type`.
    __auto_type a = 3;
    __auto_type b = 4L;
    __auto_type c = 1.5f;
    __auto_type p = &i;
    __auto_type str = "hello";
    __auto_type arr = a4;
    __auto_type f = twice;
    __auto_type whole = st;
    __auto_type k = ci;
    k = 42;
    const __auto_type cq = 12;
    printf("%d %zu %zu %zu %zu %zu %zu %d %d\n", a, sizeof b, sizeof c, sizeof p, sizeof str, sizeof arr, sizeof f, whole.a, k);
    printf("%d\n", cq);
    printf("%d %d %d\n", twice(0), square(1), (int)(global_long - 3));
    printf("%d %d %d\n", i, j, (int)global_auto * 2);
    // typeof in casts and sizeof.
    printf("%d %d %d\n", (int)(typeof(l))3, (int)sizeof(typeof(char)), (int)(typeof(i2)) 5);
    return 0;
}

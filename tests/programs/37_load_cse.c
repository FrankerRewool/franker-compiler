// Loads of memory whose value is known on every path are reused across
// blocks — and not when something on some path may change the memory: a
// store through another pointer to the same object (offset 0 and others),
// a char store into an int, a union member, a call that writes a global,
// a volatile access, a loop that writes, two arms storing different
// values. Functions are called through volatile pointers with aliasing
// OUT: 4054266380067754533
// and non-aliasing arguments; results are hashed.
#include <stdio.h>

static unsigned long h = 1469598103934665603ul;
static void mix(unsigned long v) { h = (h ^ v) * 1099511628211ul; }

struct s { int a, b; long c; };
union u { int i; float f; unsigned char c[4]; };
int g;
volatile int vg;

void bump(void) { g += 7; }

int reload_after_store(int *p, int *q, int c) {
    int x = *p;
    if (c) *q = x + 1;
    return x + *p;
}
int reload_char(int *p, char *q, int c) {
    int x = *p;
    if (c) *q = 5;
    return x * 3 + *p;
}
int reload_struct(struct s *s, int c) {
    int x = s->a;
    if (c & 1) s->b = x * 2;
    else s->c = 9;
    return x + s->a + s->b;
}
int reload_union(union u *u, int c) {
    int x = u->i;
    if (c) u->f = 1.5f;
    return x ^ u->i;
}
int reload_call(int c) {
    int x = g;
    if (c) bump();
    return x * 10 + g;
}
int reload_volatile(int *p, int c) {
    int x = *p;
    if (c) vg = x;
    return x + *p + vg;
}
long reload_loop(long *p, int n) {
    long x = *p, s = 0;
    for (int i = 0; i < n; i++) {
        s += *p;
        if (i & 1) *p = s;
    }
    return x + s + *p;
}
int two_values(int *p, int c, int a, int b) {
    if (c) *p = a;
    else *p = b;
    return *p * 2;
}
int forward(int *p, int v, int c) {
    *p = v;
    if (c) v += 3;
    return v + *p;
}

int (*volatile v1)(int *, int *, int) = reload_after_store;
int (*volatile v2)(int *, char *, int) = reload_char;
int (*volatile v3)(struct s *, int) = reload_struct;
int (*volatile v4)(union u *, int) = reload_union;
int (*volatile v5)(int) = reload_call;
int (*volatile v6)(int *, int) = reload_volatile;
long (*volatile v7)(long *, int) = reload_loop;
int (*volatile v8)(int *, int, int, int) = two_values;
int (*volatile v9)(int *, int, int) = forward;

int main(void) {
    for (int c = 0; c < 4; c++) {
        int arr[4] = {10, 20, 30, 40};
        mix((unsigned)v1(&arr[0], &arr[0], c));
        mix((unsigned)v1(&arr[1], &arr[2], c));
        int w = 0x01020304;
        mix((unsigned)v2(&w, (char *)&w, c));
        mix((unsigned)v2(&w, (char *)&arr[3], c));
        struct s s = {c, 2, 3};
        mix((unsigned)v3(&s, c));
        mix((unsigned)s.b ^ (unsigned)s.c);
        union u u;
        u.i = 0x3fc00000 + c;
        mix((unsigned)v4(&u, c));
        g = c;
        mix((unsigned)v5(c));
        vg = c * 3;
        mix((unsigned)v6(&arr[1], c));
        long L = c + 100;
        mix((unsigned long)v7(&L, c + 3));
        mix((unsigned)v8(&arr[2], c & 1, c * 11, c * 13));
        mix((unsigned)v9(&arr[3], c * 5, c & 2));
        mix((unsigned)arr[0] + (unsigned)arr[1] * 3 + (unsigned)arr[2] * 5 + (unsigned)arr[3] * 7);
    }
    printf("%lu\n", h);
    return 0;
}

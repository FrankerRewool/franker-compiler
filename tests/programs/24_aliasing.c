// Type-based alias analysis must keep every access C allows across types:
// union members (through the union, locally and through a pointer),
// character accesses to any object, bit-fields sharing bytes with other
// members, memcpy between objects of different types, and accesses of
// the same type through different pointers. Loops make LICM/CSE try to
// move or merge the loads.
// OUT: union local 1078530011
// OUT: union ptr 1065353216 1073741824
// OUT: union array 1084227584
// OUT: char 4 3 2 1 sum 10
// OUT: bitfield 300 5 7
// OUT: bitfield rmw 305 9
// OUT: memcpy 1072693248
// OUT: same type 43 43
// OUT: loop 3 8
#include <stdio.h>
#include <string.h>

union fi { float f; int i; };
union arr { float f[4]; int i[4]; };
struct bits { short s; unsigned a : 4; unsigned b : 4; };

static int via_union_ptr(union fi *u, float x) {
    u->f = x;
    return u->i;
}

static int pun_loop(union fi *u, int n) {
    int last = 0;
    for (int k = 0; k < n; k++) {
        u->f = (float)(k + 1);
        last = u->i;
    }
    return last;
}

static void set_short(struct bits *p, short v) { p->s = v; }

// The bit-field's read-modify-write of its storage unit covers the bytes
// of `s`: it must see the store to `s` before it.
static int bitfield_rmw(struct bits *p) {
    int before = p->a;
    p->s = 300;
    p->a = 9;
    return p->s + before;
}

static int same_type(int *p, int *q) {
    *p = 42;
    *q = 43;
    return *p;
}

int main(void) {
    union fi u;
    u.f = 3.14159265f;
    printf("union local %d\n", u.i);
    int a = via_union_ptr(&u, 1.0f);
    int b = pun_loop(&u, 2);
    printf("union ptr %d %d\n", a, b);
    union arr ua;
    ua.f[2] = 5.0f;
    printf("union array %d\n", ua.i[2]);

    int x = 0x01020304;
    unsigned char *cp = (unsigned char *)&x;
    int sum = 0;
    for (int k = 0; k < 4; k++) sum += cp[k];
    printf("char %d %d %d %d sum %d\n", cp[0], cp[1], cp[2], cp[3], sum);

    struct bits bs;
    bs.a = 5;
    bs.b = 7;
    set_short(&bs, 300);
    printf("bitfield %d %u %u\n", bs.s, bs.a, bs.b);
    bs.s = 1;
    int rmw = bitfield_rmw(&bs);
    printf("bitfield rmw %d %u\n", rmw, bs.a);

    double d = 1.0;
    long l;
    memcpy(&l, &d, sizeof l);
    printf("memcpy %ld\n", l >> 32);

    int y;
    int r = same_type(&y, &y);
    printf("same type %d %d\n", r, y);

    // A loop whose bound is read through a pointer of the stored type.
    int buf[8], n = 3, *np = &n, count = 0;
    for (int k = 0; k < *np; k++) {
        buf[k] = k;
        count++;
        if (k == 1) *np = 3;
    }
    printf("loop %d %d\n", count, (int)sizeof buf / 4);
    return 0;
}

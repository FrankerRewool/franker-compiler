// OUT: flags 5 -3 1 63 sizeof=4
// OUT: wrap 0 -4 3 7
// OUT: packed 12 1 2 1000 9
// OUT: ops 6 -2 12 1
// OUT: static 3 -1 1 21
// OUT: anon 10 20 30 2.5 sizeof=24
// OUT: fam 4 1 4 9 16 sizeof=8
// OUT: lit 6 9 3 4
// OUT: litg 7 11
#include <stdio.h>
#include <stdlib.h>

struct Flags {
    unsigned a : 3;
    signed int b : 4;
    _Bool c : 1;
    unsigned d : 6;
};

struct Packed {
    unsigned char kind : 4;
    unsigned char sub : 4;
    unsigned short id : 12;
    unsigned int big : 20;
    int s : 5;
};

struct Shape {
    int tag;
    union {
        struct { int w, h; };
        double radius;
    };
    int extra;
};

struct Vec {
    int n;
    int data[];
};

struct Flags gf = {3, -1, 1, 21};

struct P { int x, y; };
struct P *gp = &(struct P){7, 11};

int sum(const int *v, int n) { int s = 0; for (int i = 0; i < n; i++) s += v[i]; return s; }
int px(struct P p) ;
int area(struct Shape *s) { return s->w * s->h; }

int main(void) {
    struct Flags f = {0};
    f.a = 5;
    f.b = -3;
    f.c = 7;          /* _Bool: any nonzero becomes 1 */
    f.d = 63;
    printf("flags %d %d %d %d sizeof=%d\n", f.a, f.b, f.c, f.d, (int)sizeof(struct Flags));

    f.a = 8;          /* wraps to 0 in 3 bits */
    f.b = 12;         /* 12 in 4 signed bits = -4 */
    int r1 = (f.a = 11);   /* value of assignment is the stored value (3) */
    f.a++;
    f.a += 3;         /* 4 + 3 = 7 */
    printf("wrap %d %d %d %d\n", (int)(f.a - 7), f.b, r1, f.a);

    struct Packed p = { .kind = 12, .sub = 1, .id = 2, .big = 1000, .s = 9 };
    printf("packed %d %d %d %d %d\n", p.kind, p.sub, p.id, p.big, p.s);

    struct Flags g = {2, -2, 0, 3};
    int promoted = g.a * 3;            /* unsigned:3 promotes to int */
    int neg = g.b;
    int cmp = (g.a - 3) < 0;           /* int arithmetic: -1 < 0 */
    printf("ops %d %d %d %d\n", promoted, neg, g.d * 4, cmp);
    printf("static %d %d %d %d\n", gf.a, gf.b, gf.c, gf.d);

    struct Shape s = { 1, { { 10, 20 } }, 30 };
    struct Shape c;
    c.tag = 2;
    c.radius = 2.5;
    printf("anon %d %d %d %d.%d sizeof=%d\n", s.w, s.h, s.extra, (int)c.radius, (int)(c.radius * 10) % 10, (int)sizeof(struct Shape));
    (void)area;

    struct Vec *v = malloc(sizeof(struct Vec) + 4 * sizeof(int));
    v->n = 4;
    for (int i = 0; i < v->n; i++) v->data[i] = (i + 1) * (i + 1);
    printf("fam %d %d %d %d %d sizeof=%d\n", v->n, v->data[0], v->data[1], v->data[2], v->data[3], (int)sizeof(struct Vec) * 2);
    free(v);

    int total = sum((int[]){1, 2, 3}, 3);
    int *lit = (int[]){4, 5};
    struct P *pp = &(struct P){.y = 9};
    int acc = 0;
    for (int i = 0; i < 2; i++) {
        int *q = (int[2]){i + 1, i + 2};  /* fresh object each iteration */
        acc += q[0] + q[1];
    }
    printf("lit %d %d %d %d\n", total, pp->y + pp->x, acc - 5, lit[0]);
    printf("litg %d %d\n", gp->x, gp->y);
    return 0;
}

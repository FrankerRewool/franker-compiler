/* Call-heavy workload on structs passed and returned by value:
   two INTEGER eightbytes (Vec), two SSE eightbytes (Vd) and a 32-byte
   MEMORY-class struct (Mat). Functions are reached through a table of
   function pointers so the calls stay real calls. */
#include <stdio.h>
#define ITERS 6000000

struct Vec { long x, y; };
struct Vd { double x, y; };
struct Mat { long a, b, c, d; };

struct Vec vadd(struct Vec p, struct Vec q) { struct Vec r = {p.x + q.x, p.y + q.y}; return r; }
struct Vec vrot(struct Vec p, struct Vec q) { struct Vec r = {p.y - q.x, q.y - p.x}; return r; }
struct Vd dmix(struct Vd p, struct Vd q) { struct Vd r = {p.x * 0.5 + q.y, p.y * 0.25 + q.x}; return r; }
struct Vd dswap(struct Vd p, struct Vd q) { struct Vd r = {q.y - p.x * 0.125, q.x + p.y * 0.5}; return r; }
struct Mat mmul(struct Mat m, struct Mat n) {
    struct Mat r = {m.a * n.a + m.b * n.c, m.a * n.b + m.b * n.d, m.c * n.a + m.d * n.c, m.c * n.b + m.d * n.d};
    r.a &= 0xffff; r.b &= 0xffff; r.c &= 0xffff; r.d &= 0xffff;
    return r;
}
struct Vec apply(struct Mat m, struct Vec v) { struct Vec r = {(m.a * v.x + m.b * v.y) & 0xfffff, (m.c * v.x + m.d * v.y) & 0xfffff}; return r; }

struct Vec (*vops[2])(struct Vec, struct Vec) = {vadd, vrot};
struct Vd (*dops[2])(struct Vd, struct Vd) = {dmix, dswap};
struct Mat (*mop)(struct Mat, struct Mat) = mmul;
struct Vec (*aop)(struct Mat, struct Vec) = apply;

int main(void) {
    struct Vec v = {1, 2}, w = {3, 5};
    struct Vd d = {1.0, 2.0}, e = {0.5, 0.25};
    struct Mat m = {1, 1, 1, 0}, n = {2, 1, 1, 3};
    for (int i = 0; i < ITERS; i++) {
        v = vops[i & 1](v, w);
        w = vops[(i >> 1) & 1](w, v);
        v.x &= 0xfffff; v.y &= 0xfffff; w.x &= 0xfffff; w.y &= 0xfffff;
        d = dops[i & 1](d, e);
        e = dops[(i >> 2) & 1](e, d);
        if (d.x > 1000.0 || d.x < -1000.0) d.x = 1.0;
        if (d.y > 1000.0 || d.y < -1000.0) d.y = 2.0;
        if (e.x > 1000.0 || e.x < -1000.0) e.x = 0.5;
        if (e.y > 1000.0 || e.y < -1000.0) e.y = 0.25;
        m = mop(m, n);
        n.b = (n.b + m.d) & 0xff;
        v = aop(m, v);
    }
    long checksum = v.x + v.y * 3 + w.x * 5 + w.y * 7 + m.a + m.b + m.c + m.d + (long)(d.x * 16) + (long)(d.y * 16) + (long)(e.x * 16) + (long)(e.y * 16);
    printf("%ld\n", checksum);
    return 0;
}

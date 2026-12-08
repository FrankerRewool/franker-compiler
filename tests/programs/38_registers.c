// Register allocation around the instructions with fixed registers and
// the argument registers rcx/rdx: variable shifts (the count in cl, other
// values live across them, the count reused after), divisions and
// remainders of every width (rdx written by cqo, values live across),
// calls with four and more arguments (parameters 3 and 4 in rdx/rcx),
// direct, indirect, nested and recursive calls that permute their
// arguments, by-value aggregates copied while argument registers are set,
// two-register returns, jump tables, inline copies of odd sizes (also
// through pointers kept in memory), selects of constants and stores whose
// address and value both need a scratch register — under low and high
// register pressure. Results are hashed.
// OUT: 9513756381906873143
#include <stdio.h>
#include <string.h>

static unsigned long h = 1469598103934665603ul;
static void mix(unsigned long v) { h = (h ^ v) * 1099511628211ul; }

/* Shifts: the count lives on after the shift; values live across it. */
unsigned long shifts(unsigned long x, unsigned n, unsigned m) {
    unsigned long a = x << (n & 63);
    unsigned long b = x >> (m & 63);
    unsigned c = (unsigned)x << (n & 31);
    int d = (int)x >> (m & 31);
    unsigned long e = a ^ b;
    long f = (long)e >> (n & 63);
    return a + b + c + (unsigned long)d + e + (unsigned long)f + n * 3 + m * 5;
}

unsigned long self_shift(unsigned long x) {
    unsigned k = (unsigned)x & 31;
    return (x << k) + ((unsigned long)k << k) + (k >> (k & 3));
}

unsigned char narrow_shift(unsigned char a, unsigned char k) {
    unsigned char s = (unsigned char)(a >> (k & 7));
    unsigned short t = (unsigned short)(a << (k & 7));
    return (unsigned char)(s + t + k);
}

/* Divisions: quotient and remainder, every width, values live across. */
long divs(long a, long b, int c, int d, unsigned u, unsigned v) {
    long q = a / b, r = a % b;
    int s = c / d, t = c % d;
    unsigned w = u / v, z = u % v;
    short p = (short)c, pq = (short)(d | 1);
    signed char sc = (signed char)a, sd = (signed char)(b | 1);
    unsigned long ul = (unsigned long)a / (unsigned long)(b | 1);
    return q * 7 + r * 11 + s * 13 + t * 17 + w * 19 + z * 23 + p / pq + p % pq + sc / sd + sc % sd + (long)(ul & 0xffff) + a + b + c + d;
}

/* The third parameter (arriving in rdx) divided and used again, or
   dying at the division; the fourth (rcx) shifted and used again. */
long div_keep(long a, long b, long c) {
    long q = c / b;
    return q * 3 + c + a;
}
long div_dies(long a, long b, long c) {
    long q = (c - 1) / b;
    return q * 3 + a;
}
unsigned long shift_keep(unsigned long a, unsigned b, unsigned long c, unsigned long d) {
    unsigned long s = d << (b & 63);
    return s + d * 3 + a + c;
}

/* Many arguments: 3rd and 4th in rdx and rcx, stack arguments too. */
long many(long a, long b, long c, long d, long e, long f, long g, long h2) {
    return a * 1 + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + h2 * 8;
}

/* Arguments permuted at the next call: parallel moves with cycles. */
long rot(long a, long b, long c, long d, long e, long f, int n) {
    if (n == 0)
        return a ^ (b << 1) ^ (c << 2) ^ (d << 3) ^ (e << 4) ^ (f << 5);
    return rot(f, a, b, c, d, e, n - 1) + rot(b, a, d, c, f, e, n / 2) % 1000;
}

/* Recursion with values live across both calls and a division. */
long tree(long n, long k, long m) {
    if (n < 2)
        return n + k;
    long x = tree(n - 1, k + 1, m);
    long y = tree(n - 2, k * 3 % m, m);
    return (x * 31 + y) % m + n / (k % 7 + 1);
}

struct big { long v[20]; };
struct small { int a, b; char c; };
struct pair { long lo, hi; };

long take_big(long a, struct big b, long c, long d) {
    long s = a * 3 + c * 5 + d * 7;
    for (int i = 0; i < 20; i++)
        s += b.v[i] * (i + 1);
    return s;
}

long take_small(long a, long b, long c, struct small s, long d) {
    return a + b * 2 + c * 3 + s.a * 5 + s.b * 7 + s.c * 11 + d * 13;
}

struct pair two(long a, long b, long c) {
    struct pair p = { a * b + c, a - b * c };
    return p;
}

/* Dense switch: a jump table, many values live around it. */
int classify(int x, int y, int z) {
    int r;
    switch (x & 15) {
    case 0: r = y; break;
    case 1: r = z; break;
    case 2: r = y + z; break;
    case 3: r = y - z; break;
    case 4: r = y * z; break;
    case 5: r = y ^ z; break;
    case 6: r = y | 7; break;
    case 7: r = z & 12; break;
    case 9: r = 99; break;
    case 11: r = -y; break;
    default: r = x; break;
    }
    return r + y * 3 + z;
}

struct odd7 { char c[7]; };
struct odd13 { char c[13]; };
struct mid { int a; short b; char c; long d; char e[3]; };

/* Inline copies and fills of odd sizes, pointers under pressure. */
unsigned long copies(struct odd7 *a, struct odd7 *b, struct odd13 *c, struct odd13 *d, struct mid *e, struct mid *f, int k) {
    unsigned long v0 = (unsigned long)k * 3, v1 = v0 + 7, v2 = v1 * 5, v3 = v2 ^ v0, v4 = v3 + v1, v5 = v4 * v2;
    unsigned long v6 = v5 - v3, v7 = v6 + v4, v8 = v7 ^ v5, v9 = v8 * 9 + v6, v10 = v9 + v7 * 2;
    *a = *b;
    *c = *d;
    *e = *f;
    memset(b, k, sizeof *b);
    memset(d->c, k + 1, 11);
    unsigned long s = 0;
    for (int i = 0; i < 7; i++)
        s = s * 31 + (unsigned char)a->c[i] + (unsigned char)b->c[i];
    for (int i = 0; i < 13; i++)
        s = s * 31 + (unsigned char)c->c[i] + (unsigned char)d->c[i];
    s = s * 31 + (unsigned long)e->a + (unsigned long)e->b + (unsigned long)e->c + (unsigned long)e->d + (unsigned char)e->e[2];
    return s + v0 + v1 + v2 + v3 + v4 + v5 + v6 + v7 + v8 + v9 + v10;
}

/* Selects of constants, stores with computed indices, high pressure. */
unsigned long pressure(unsigned *arr, int n, unsigned sh) {
    unsigned long a = 1, b = 2, c = 3, d = 4, e = 5, f = 6, g = 7, i8 = 8, j = 9, k = 10, l = 11, m = 12, o = 13, p = 14, q = 15;
    for (int i = 0; i < n; i++) {
        unsigned x = arr[i];
        a += x; b ^= a << (sh & 31); c += b >> (sh & 15); d += c / (x | 1); e ^= d % (x + 3);
        f += e > d ? 5 : 9; g += (x & 1) ? f : 3; i8 += g << (x & 7); j ^= i8 >> (x & 15);
        k += j / ((x & 255) + 1); l += k % 97; m ^= l * 3; o += m >> (sh & 7); p ^= o + a; q += p % ((x & 15) + 1);
        arr[(i * 7 + (int)(x & 3)) % n] = (unsigned)(a + q);
    }
    return a + b * 3 + c * 5 + d * 7 + e * 11 + f * 13 + g * 17 + i8 * 19 + j * 23 + k * 29 + l * 31 + m * 37 + o * 41 + p * 43 + q * 47;
}

/* Values live across calls in a loop. */
unsigned long across(long n) {
    unsigned long s = 0, t = 1, u = 2, w = 3;
    for (long i = 0; i < n; i++) {
        long r = many(i, (long)(s & 0xffff), (long)(t & 0xffff), (long)(u & 0xffff), (long)(w & 0xffff), i * 2, i * 3, i * 4);
        struct pair pr = two(r, i, (long)(t & 0xff));
        s += (unsigned long)pr.lo % 1000003;
        t ^= (unsigned long)pr.hi;
        u += (unsigned long)r % (unsigned long)(i + 1) + (t << (i & 15));
        w = w * 3 + u / (s % 5 + 1);
    }
    return s + t + u + w;
}

/* Pointers used once, after a loop that keeps many values busy: they
   live in memory, and the copies through them need both scratch
   registers (13 = 8 + 4 + 1 and 7 = 4 + 2 + 1 bytes). */
struct s13 { char c[13]; };
struct s7 { char c[7]; };
unsigned long spilled_copies(struct s13 **pp, struct s7 **qq, unsigned *w, int n) {
    struct s13 *d13 = pp[0], *s13 = pp[1];
    struct s7 *d7 = qq[0], *s7 = qq[1];
    unsigned long a = 1, b = 2, c = 3, d = 4, e = 5, f = 6, g = 7, h2 = 8, i2 = 9, j = 10, k = 11, l = 12, m = 13;
    for (int i = 0; i < n; i++) {
        unsigned x = w[i];
        a += x; b ^= a * 3; c += b >> 3; d ^= c + x; e += d * 5; f ^= e >> 7; g += f ^ x;
        h2 ^= g * 9; i2 += h2 >> 2; j ^= i2 + a; k += j * 7; l ^= k >> 5; m += l ^ b;
    }
    *d13 = *s13;
    *d7 = *s7;
    return a + b + c + d + e + f + g + h2 + i2 + j + k + l + m;
}

/* An index and a base used once, after such a loop: the address of the
   store is formed from memory, and the stored constants need rax too. */
unsigned long spilled_stores(long *p, double *dp, unsigned *w, int n) {
    long i1 = (long)(w[0] & 15), i2 = (long)(w[1] & 15);
    unsigned long a = 1, b = 2, c = 3, d = 4, e = 5, f = 6, g = 7, h2 = 8, i3 = 9, j = 10, k = 11, l = 12, m = 13;
    for (int i = 0; i < n; i++) {
        unsigned x = w[i];
        a += x; b ^= a * 3; c += b >> 3; d ^= c + x; e += d * 5; f ^= e >> 7; g += f ^ x;
        h2 ^= g * 9; i3 += h2 >> 2; j ^= i3 + a; k += j * 7; l ^= k >> 5; m += l ^ b;
    }
    p[i1] = 0x123456789abcdefL;
    dp[i2] = 1.5;
    p[i2 + 16] = -0x76543210fedcbaL;
    return a + b + c + d + e + f + g + h2 + i3 + j + k + l + m;
}

/* Selects of constants in a loop without shifts or divisions: rcx holds
   a live value, and the constant chosen when true needs a register. */
unsigned long selects(unsigned *w, int n) {
    unsigned long a = 1, b = 2, c = 3, d = 4, e = 5, f = 6, g = 7, h2 = 8, i2 = 9, j = 10, k = 11, l = 12, m = 13;
    for (int i = 0; i < n; i++) {
        unsigned x = w[i];
        a += x > 0x80000000u ? 0x123456789ul : 9; b ^= (x & 1) ? 3 : a; c += x < 0x40000000u ? 7 : b;
        d ^= c + x; e += (x & 4) ? 0xabcdef012ul : d; f ^= e >> 7; g += f ^ x; h2 ^= (x & 8) ? 11 : g;
        i2 += h2 * 3; j ^= i2 + a; k += (x & 16) ? 0x7777777777ul : j; l ^= k * 5; m += l ^ b;
    }
    return a + b * 3 + c * 5 + d * 7 + e * 11 + f * 13 + g * 17 + h2 * 19 + i2 * 23 + j * 29 + k * 31 + l * 37 + m * 41;
}

/* Parameters 3 and 4 (rdx, rcx) passed on next to aggregates copied to
   the stack (40 bytes: word by word; 160 bytes: a loop) before the
   argument registers are set. */
struct m40 { long v[5]; };
long take_m40(long a, long b, long c, long d, struct m40 s, long e) {
    return a + b * 3 + c * 5 + d * 7 + s.v[0] * 11 + s.v[1] * 13 + s.v[2] * 17 + s.v[3] * 19 + s.v[4] * 23 + e * 29;
}
long take_big4(long a, long b, long c, long d, struct big s) {
    long t = a + b * 3 + c * 5 + d * 7;
    for (int i = 0; i < 20; i++)
        t += s.v[i] * (i + 2);
    return t;
}
long (*volatile take_m40_p)(long, long, long, long, struct m40, long) = take_m40;
long (*volatile take_big4_p)(long, long, long, long, struct big) = take_big4;
long fwd_m40(long a, long b, long c, long d, struct m40 *s) {
    return take_m40_p(d, c, b, a, *s, c + d);
}
long fwd_big(long a, long b, long c, long d, struct big *s) {
    return take_big4_p(a, b, c, d, *s) + take_big4_p(d, c, b, a, *s);
}

/* Called through volatile pointers: real (indirect) calls. */
unsigned long (*volatile shifts_p)(unsigned long, unsigned, unsigned) = shifts;
long (*volatile divs_p)(long, long, int, int, unsigned, unsigned) = divs;
long (*volatile many_p)(long, long, long, long, long, long, long, long) = many;
long (*volatile take_big_p)(long, struct big, long, long) = take_big;
long (*volatile take_small_p)(long, long, long, struct small, long) = take_small;
struct pair (*volatile two_p)(long, long, long) = two;
int (*volatile classify_p)(int, int, int) = classify;
unsigned long (*volatile copies_p)(struct odd7 *, struct odd7 *, struct odd13 *, struct odd13 *, struct mid *, struct mid *, int) = copies;
unsigned long (*volatile pressure_p)(unsigned *, int, unsigned) = pressure;
unsigned long (*volatile spilled_copies_p)(struct s13 **, struct s7 **, unsigned *, int) = spilled_copies;
unsigned long (*volatile spilled_stores_p)(long *, double *, unsigned *, int) = spilled_stores;
unsigned long (*volatile selects_p)(unsigned *, int) = selects;
long (*volatile div_keep_p)(long, long, long) = div_keep;
long (*volatile div_dies_p)(long, long, long) = div_dies;
unsigned long (*volatile shift_keep_p)(unsigned long, unsigned, unsigned long, unsigned long) = shift_keep;
long (*volatile fwd_m40_p)(long, long, long, long, struct m40 *) = fwd_m40;
long (*volatile fwd_big_p)(long, long, long, long, struct big *) = fwd_big;

int main(void) {
    for (unsigned i = 0; i < 70; i++) {
        mix(shifts_p(0x9e3779b97f4a7c15ul * (i + 1), i, i * 3 + 1));
        mix(self_shift(0x12345678ul * i + i));
        mix(narrow_shift((unsigned char)(i * 37), (unsigned char)i));
    }
    for (long i = 1; i < 60; i++) {
        mix((unsigned long)divs_p(i * 1234567 - 900000, i * 13 - 400, (int)(i * 99991), (int)(i * 7 - 200), (unsigned)(i * 7777777), (unsigned)(i * 3 + 1)));
        mix((unsigned long)divs_p(-i * 98765, i + 3, -(int)i * 31, 5, (unsigned)i, 7));
    }
    mix((unsigned long)many(1, 2, 3, 4, 5, 6, 7, 8));
    mix((unsigned long)many_p(many_p(1, 2, 3, 4, 5, 6, 7, 8), many(8, 7, 6, 5, 4, 3, 2, 1), 3, many_p(2, 2, 2, 2, 2, 2, 2, 2), 5, 6, 7, 8));
    mix((unsigned long)rot(1, 2, 3, 4, 5, 6, 12));
    mix((unsigned long)tree(18, 1, 1000003));
    struct big bg;
    for (int i = 0; i < 20; i++)
        bg.v[i] = i * i - 7;
    struct small sm = { 3, -4, 5 };
    for (long i = 0; i < 5; i++) {
        mix((unsigned long)take_big_p(i, bg, i * 2, i * 3));
        mix((unsigned long)take_small_p(i, i + 1, i + 2, sm, i + 3));
        struct pair p = two_p(i, i + 5, i * 7);
        mix((unsigned long)p.lo);
        mix((unsigned long)p.hi);
    }
    for (int i = 0; i < 40; i++)
        mix((unsigned long)classify_p(i, i * 3 - 7, 11 - i));
    struct odd7 a = { "abcdef" }, b = { "ghijkl" };
    struct odd13 c = { "0123456789ab" }, d = { "zyxwvutsrqpo" };
    struct mid e = { 1, 2, 3, 4, "xy" }, f = { -5, -6, -7, -8, "uv" };
    for (int k = 0; k < 4; k++)
        mix(copies_p(&a, &b, &c, &d, &e, &f, k + 40));
    unsigned arr[97];
    for (int i = 0; i < 97; i++)
        arr[i] = (unsigned)(i * 2654435761u);
    for (unsigned sh = 0; sh < 6; sh++)
        mix(pressure_p(arr, 97, sh * 5 + 1));
    mix(across(300));
    struct s13 x13[2] = { { "lmnopqrstuvw" }, { "ABCDEFGHIJKL" } };
    struct s7 x7[2] = { { "abcdef" }, { "UVWXYZ" } };
    struct s13 *pp[2] = { &x13[0], &x13[1] };
    struct s7 *qq[2] = { &x7[0], &x7[1] };
    mix(spilled_copies_p(pp, qq, arr, 97));
    for (int i = 0; i < 13; i++)
        mix((unsigned char)x13[0].c[i]);
    for (int i = 0; i < 7; i++)
        mix((unsigned char)x7[0].c[i]);
    long pl[40] = { 0 };
    double pd[16] = { 0 };
    mix(spilled_stores_p(pl, pd, arr, 97));
    for (int i = 0; i < 40; i++)
        mix((unsigned long)pl[i]);
    for (int i = 0; i < 16; i++)
        mix((unsigned long)(pd[i] * 4));
    mix(selects_p(arr, 97));
    for (long i = 1; i < 30; i++) {
        mix((unsigned long)div_keep_p(i, i * 3 - 50, i * 977 - 12345));
        mix((unsigned long)div_dies_p(i, -i - 2, i * 31337));
        mix(shift_keep_p((unsigned long)i, (unsigned)i * 5, (unsigned long)i * 7, 0x8765432112345678ul + (unsigned long)i));
    }
    struct m40 s40 = { { 3, -1, 4, -1, 5 } };
    for (long i = 0; i < 4; i++) {
        mix((unsigned long)fwd_m40_p(i, i * 2 + 1, i * 3 + 2, i * 5 + 3, &s40));
        mix((unsigned long)fwd_big_p(i + 9, i * 7, i - 4, i * i, &bg));
    }
    printf("%lu\n", h);
    return 0;
}

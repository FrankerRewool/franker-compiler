// Bottom-tested counted loops (`do ... while (--n)`, `while (++k != end)`)
// with pointers walking up and down, which the vectorizer takes after
// putting them in counted form: the saturating subtraction written out
// (`m >= w ? m - w : 0` and its variants on 16- and 8-bit elements, with
// `w` 0, inside, at and above the element range), reversed loops of one and
// of two element sizes, overlapping pointers 1, 4 and 0 elements apart,
// trip counts 1..40. Loops that must stay scalar: a value used after the
// loop, a counter tested before its update. Then short-circuit conditions
// (`&&`, `||`, `!`, comma) whose operands have side effects, in loop
// conditions, `if`, `?:` and as values: the order of the calls is printed.
// Vectorized functions are called through volatile pointers (inlined
// copies would be optimized differently).
// OUT: s16 11655910330891794458
// OUT: s8 14051857602713470252
// OUT: lt 4629739796367363425
// OUT: up 643845293458772685
// OUT: rev 10435215234884818066
// OUT: wid 17541506509470354631
// OUT: sum 49486098 744452447
// OUT: pre 16011091682283923145
// OUT: log 1 2 3 5 6 7 8 9 10 11 13 14 15 18 19 20 21 22 23 22 23 22 26 24 30 30 31
// OUT: find 3/4 2/3 12/13 40/40 40/40
#include <stdio.h>

static unsigned long hash = 1469598103934665603ul;
static void mix(unsigned long v) { hash = (hash ^ v) * 1099511628211ul; }

void slide16(unsigned short *a, unsigned n, unsigned w) {
    unsigned short *p = &a[n];
    do {
        unsigned m = *--p;
        *p = (unsigned short)(m >= w ? m - w : 0);
    } while (--n);
}

void slide8(unsigned char *a, unsigned n, unsigned w) {
    unsigned char *p = a;
    do {
        unsigned m = *p;
        *p++ = (unsigned char)(m > w ? m - w : 0);
    } while (--n);
}

void slide_lt(unsigned short *a, unsigned n, unsigned w) {
    unsigned short *p = &a[n];
    do {
        unsigned m = *--p;
        *p = (unsigned short)(m < w ? 0 : m - w);
    } while (--n);
}

void up(unsigned *d, const unsigned *s, unsigned k, unsigned end) {
    do {
        *d++ = *s++ * 2 - 5;
    } while (++k != end);
}

void rev(unsigned *d, const unsigned *s, unsigned n) {
    d += n;
    s += n;
    do {
        *--d = *--s + 3;
    } while (--n);
}

static unsigned char g8[64];
static unsigned short g16[64];

void wid(unsigned n) {
    unsigned short *d = &g16[n];
    unsigned char *s = &g8[n];
    do {
        *--d = (unsigned short)((*--s << 2) + 7);
    } while (--n);
}

unsigned sum(const unsigned *p, unsigned n) {
    unsigned s = 0;
    do {
        s += *p++;
    } while (--n);
    return s;
}

void pre(unsigned *a, unsigned n) {
    unsigned *p = a;
    do {
        *p = *p * 5 + 1;
        p++;
    } while (n-- != 1);
}

void (*volatile v_slide16)(unsigned short *, unsigned, unsigned) = slide16;
void (*volatile v_slide8)(unsigned char *, unsigned, unsigned) = slide8;
void (*volatile v_slide_lt)(unsigned short *, unsigned, unsigned) = slide_lt;
void (*volatile v_up)(unsigned *, const unsigned *, unsigned, unsigned) = up;
void (*volatile v_rev)(unsigned *, const unsigned *, unsigned) = rev;
void (*volatile v_wid)(unsigned) = wid;
unsigned (*volatile v_sum)(const unsigned *, unsigned) = sum;
void (*volatile v_pre)(unsigned *, unsigned) = pre;

static unsigned short a16[64];
static unsigned char a8[64];
static unsigned ai[128];

static void fill(unsigned seed) {
    for (int i = 0; i < 64; i++) {
        seed = seed * 1103515245u + 12345u;
        a16[i] = (unsigned short)(seed >> 8);
        a8[i] = (unsigned char)(seed >> 16);
        g8[i] = (unsigned char)(seed >> 12);
        g16[i] = 0;
    }
    for (int i = 0; i < 128; i++) {
        seed = seed * 1103515245u + 12345u;
        ai[i] = seed >> 4;
    }
}

static int calls[64];
static int ncalls;
static int f(int k, int v) {
    calls[ncalls++] = k;
    return v;
}

int main(void) {
    static const unsigned ws[] = {0, 1, 255, 256, 300, 40000, 65535, 65536, 70000, 4294967295u};
    for (unsigned n = 1; n <= 40; n++) {
        for (unsigned wi = 0; wi < sizeof ws / sizeof ws[0]; wi++) {
            fill(n * 31 + wi);
            v_slide16(a16 + 3, n, ws[wi]);
            for (int i = 0; i < 64; i++) mix(a16[i]);
        }
    }
    printf("s16 %lu\n", hash);
    hash = 1469598103934665603ul;
    for (unsigned n = 1; n <= 40; n++) {
        for (unsigned wi = 0; wi < sizeof ws / sizeof ws[0]; wi++) {
            fill(n * 17 + wi);
            v_slide8(a8 + 1, n, ws[wi]);
            for (int i = 0; i < 64; i++) mix(a8[i]);
        }
    }
    printf("s8 %lu\n", hash);
    hash = 1469598103934665603ul;
    for (unsigned n = 1; n <= 40; n++) {
        for (unsigned wi = 0; wi < sizeof ws / sizeof ws[0]; wi++) {
            fill(n * 13 + wi);
            v_slide_lt(a16 + 5, n, ws[wi]);
            for (int i = 0; i < 64; i++) mix(a16[i]);
        }
    }
    printf("lt %lu\n", hash);
    hash = 1469598103934665603ul;
    for (unsigned n = 1; n <= 40; n++) {
        static const int off[] = {0, 1, -1, 4, -4, 20};
        for (int o = 0; o < 6; o++) {
            fill(n * 7 + (unsigned)o);
            // d and s overlap when |off| < n.
            v_up(ai + 30 + off[o], ai + 30, 5u + n, 5u + 2 * n);
            for (int i = 0; i < 128; i++) mix(ai[i]);
            fill(n * 11 + (unsigned)o);
            v_rev(ai + 30 + off[o], ai + 30, n);
            for (int i = 0; i < 128; i++) mix(ai[i] * 3u);
        }
    }
    printf("up %lu\n", hash);
    hash = 1469598103934665603ul;
    for (unsigned n = 1; n <= 40; n++) {
        fill(n);
        v_rev(ai, ai + 40, n);
        for (int i = 0; i < 128; i++) mix(ai[i]);
    }
    printf("rev %lu\n", hash);
    hash = 1469598103934665603ul;
    for (unsigned n = 1; n <= 64; n++) {
        fill(n * 5);
        v_wid(n);
        for (int i = 0; i < 64; i++) mix(g16[i]);
    }
    printf("wid %lu\n", hash);
    fill(99);
    printf("sum %u %u\n", v_sum(ai, 1), v_sum(ai + 3, 37));
    hash = 1469598103934665603ul;
    for (unsigned n = 1; n <= 40; n++) {
        fill(n * 3);
        v_pre(ai + 2, n);
        for (int i = 0; i < 128; i++) mix(ai[i]);
    }
    printf("pre %lu\n", hash);

    // Short-circuit conditions with side effects.
    ncalls = 0;
    if (f(1, 1) && (f(2, 0) || f(3, 0)) && f(4, 1)) f(99, 0);
    if (f(5, 0) || !f(6, 1)) f(98, 0);
    int x = (f(7, 1), f(8, 0)) ? f(97, 0) : f(9, 5);
    int y = f(10, 0) || (f(11, 0) && f(12, 1));
    if (!(f(13, 1) && f(14, 2) && !f(15, 0))) f(96, 0);
    int z = (f(18, 3) && f(19, 0)) || (f(20, 1) && f(21, 1));
    int k = 0;
    while (f(22, k < 2) && (k++, f(23, 1))) {
    }
    do {
        k++;
    } while ((k < 5 && f(24 + (k == 3) * 2, k != 4)) || !f(26 + k, 1));
    for (int j = 0; f(30 + j, j < 2) && j < 1; j++) {
    }
    printf("log");
    for (int i = 0; i < ncalls; i++) printf(" %d", calls[i]);
    printf("\n");
    // A search loop: `i < n && a[i] != key` with a side effect counting
    // the tests that ran.
    int keys[] = {3, 7, 12, 1000, -1};
    printf("find");
    for (int q = 0; q < 5; q++) {
        int i = 0, tests = 0;
        static const int arr[40] = {9, 8, 7, 3, 5, 6, 1, 7, 0, 2, 4, 11, 12};
        while (i < 40 && (tests++, arr[i] != keys[q])) i++;
        printf(" %d/%d", i, tests);
    }
    printf("\n");
    return (x == 5) + y + z == 2 ? 0 : 1;
}

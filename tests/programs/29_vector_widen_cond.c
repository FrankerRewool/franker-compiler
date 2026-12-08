// Vectorization with several element sizes and conditions: widening
// reductions (int/uchar/schar/short into int and long), conversions
// (int -> double/float, float -> double, double -> float, long -> int,
// int -> char), u8 arithmetic, compares as masks (signed/unsigned i8, i16,
// i32, i64 ==/!=, floats with NaN), selects, if-converted diamonds (abs,
// clamp, max, a conditional sum), a char store into the int array being
// read (run-time range check), a load hoisted out of a loop that must not
// run when the loop does not (NULL pointer, zero trips), and loops that
// stay scalar (short * 3: no i32 multiplication in SSE2).
// OUT: n0 0 1 0 0 0 0 0 0 0 0
// OUT: n7 -518 12793478022 777 59 184023 4 1 4 7 4
// OUT: n14 -2490 26805289452 1575 37 307433 5 1 4 14 7
// OUT: n21 87 42035434291 2394 84 370230 11 1 9 19 11
// OUT: n28 -791 58483912539 3234 64 372414 14 1 11 19 14
// OUT: n35 -2008 71855756900 4095 7 313985 16 1 13 19 18
// OUT: n42 1324 86445934670 4977 -35 194943 23 1 17 19 21
// OUT: n49 -800 102254445849 5880 48 15288 25 1 19 19 25
// OUT: n56 -376 119281290437 6804 16 102700 29 1 22 19 28
// OUT: n63 1710 133231501138 7749 35 260571 34 1 26 19 32
// OUT: t1 10179361664784267675
// OUT: t2 13075721505907000034
// OUT: t3 9406256100234802562
// OUT: ov0 5138207088462576097
// OUT: ov1 411382593
// OUT: ov2 7665625995620381315
// OUT: cred 16080 11517 2122 82329145
// OUT: nan 2 15 7317149990020555066
// OUT: cmp 26 29 66 5753
// OUT: mix0 11764682969760473068
// OUT: mix1 1919323672161470583
// OUT: mix2 3771903651452859562
// OUT: hoist 776339118468879768
#include <stdio.h>
static volatile int z = 0;
long wsum(const int *a, int n) { long s = 0; for (int i = 0; i < n; i++) s += a[i]; return s; }
unsigned long usum(const unsigned *a, int n) { unsigned long s = 1; for (int i = 0; i < n; i++) s += a[i]; return s; }
int bsum(const unsigned char *a, int n) { int s = 0; for (int i = 0; i < n; i++) s += a[i]; return s; }
int csum(const signed char *a, int n) { int s = 0; for (int i = 0; i < n; i++) s ^= a[i]; return s; }
long hsum(const short *a, int n) { long s = 0; for (int i = 0; i < n; i++) s -= a[i]; return s; }
void cadd(unsigned char *c, const unsigned char *a, const unsigned char *b, int n) { for (int i = 0; i < n; i++) c[i] = a[i] + b[i]; }
void smul(short *c, const short *a, int n) { for (int i = 0; i < n; i++) c[i] = a[i] * 3 + 1; }
void i2d(double *d, const int *a, int n) { for (int i = 0; i < n; i++) d[i] = a[i] * 0.5; }
void i2f(float *d, const int *a, int n) { for (int i = 0; i < n; i++) d[i] = a[i] + 0.25f; }
void f2d(double *d, const float *a, int n) { for (int i = 0; i < n; i++) d[i] = a[i] * 2.0; }
void d2f(float *f, const double *d, int n) { for (int i = 0; i < n; i++) f[i] = (float)d[i]; }
void l2i(int *o, const long *a, int n) { for (int i = 0; i < n; i++) o[i] = (int)a[i]; }
void i2c(signed char *o, const int *a, int n) { for (int i = 0; i < n; i++) o[i] = (signed char)(a[i] >> 1); }
long pos(const int *a, int n) { long c = 0; for (int i = 0; i < n; i++) c += a[i] > 0; return c; }
void absv(int *o, const int *a, int n) { for (int i = 0; i < n; i++) o[i] = a[i] < 0 ? -a[i] : a[i]; }
void clampv(int *o, const int *a, int n, int lo, int hi) { for (int i = 0; i < n; i++) { int x = a[i]; x = x < lo ? lo : x; o[i] = x > hi ? hi : x; } }
void umax(unsigned *o, const unsigned *a, const unsigned *b, int n) { for (int i = 0; i < n; i++) o[i] = a[i] > b[i] ? a[i] : b[i]; }
void fsel(double *o, const double *a, int n) { for (int i = 0; i < n; i++) o[i] = a[i] >= 1.5 ? a[i] : 0.0; }
int lcount(const long *a, long k, int n) { int c = 0; for (int i = 0; i < n; i++) c += a[i] == k; return c; }
int mix(const int *a, const int *b, int n) { int c = 0; for (int i = 0; i < n; i++) c += (a[i] > 3 && b[i] < 10) | (a[i] == b[i]); return c; }
int ucnt(const unsigned char *a, int n) { int c = 0; for (int i = 0; i < n; i++) c += a[i] > 200; return c; }
int nz(const short *a, int n) { int c = 0; for (int i = 0; i < n; i++) c += !(a[i] & 1); return c; }
int nanc(const double *a, int n) { int c = 0; for (int i = 0; i < n; i++) c += a[i] != a[i]; return c; }
int fle(const float *a, float k, int n) { int c = 0; for (int i = 0; i < n; i++) c += a[i] <= k; return c; }
int us16(const unsigned short *a, int n) { int c = 0; for (int i = 0; i < n; i++) c += a[i] > 40000; return c; }
int sc8(const signed char *a, int n) { int c = 0; for (int i = 0; i < n; i++) c += a[i] < -5; return c; }
int lne(const long *a, const long *b, int n) { int c = 0; for (int i = 0; i < n; i++) c += a[i] != b[i]; return c; }
long sad(const unsigned char *a, const unsigned char *b, int n) { long s = 0; for (int i = 0; i < n; i++) { int d = a[i] - b[i]; s += d < 0 ? -d : d; } return s; }
long gtsum(const int *a, int k, int n) { long s = 0; for (int i = 0; i < n; i++) if (a[i] > k) s += a[i]; return s; }
int csub(const int *a, int n) { int s = 1000; for (int i = 0; i < n; i++) { if (a[i] & 1) continue; s -= a[i]; } return s; }
unsigned cxor(const unsigned *a, int n) { unsigned s = 0; for (int i = 0; i < n; i++) if (a[i] < 0x80000000u) s ^= a[i]; return s; }
struct V { int n; float *data; };
void vscale(struct V *v, int m, float k) { for (int i = 0; i < m; i++) v->data[i] = v->data[i] * k + 1.0f; }
/* Called through volatile pointers: the vectorized functions themselves
   run (an inlined copy may be optimized differently). */
static long (*volatile wsum_p)(const int *a, int n) = wsum;
static unsigned long (*volatile usum_p)(const unsigned *a, int n) = usum;
static int (*volatile bsum_p)(const unsigned char *a, int n) = bsum;
static int (*volatile csum_p)(const signed char *a, int n) = csum;
static long (*volatile hsum_p)(const short *a, int n) = hsum;
static void (*volatile cadd_p)(unsigned char *c, const unsigned char *a, const unsigned char *b, int n) = cadd;
static void (*volatile smul_p)(short *c, const short *a, int n) = smul;
static void (*volatile i2d_p)(double *d, const int *a, int n) = i2d;
static void (*volatile i2f_p)(float *d, const int *a, int n) = i2f;
static void (*volatile f2d_p)(double *d, const float *a, int n) = f2d;
static void (*volatile d2f_p)(float *f, const double *d, int n) = d2f;
static void (*volatile l2i_p)(int *o, const long *a, int n) = l2i;
static void (*volatile i2c_p)(signed char *o, const int *a, int n) = i2c;
static long (*volatile pos_p)(const int *a, int n) = pos;
static void (*volatile absv_p)(int *o, const int *a, int n) = absv;
static void (*volatile clampv_p)(int *o, const int *a, int n, int lo, int hi) = clampv;
static void (*volatile umax_p)(unsigned *o, const unsigned *a, const unsigned *b, int n) = umax;
static void (*volatile fsel_p)(double *o, const double *a, int n) = fsel;
static int (*volatile lcount_p)(const long *a, long k, int n) = lcount;
static int (*volatile mix_p)(const int *a, const int *b, int n) = mix;
static int (*volatile ucnt_p)(const unsigned char *a, int n) = ucnt;
static int (*volatile nz_p)(const short *a, int n) = nz;
static int (*volatile nanc_p)(const double *a, int n) = nanc;
static int (*volatile fle_p)(const float *a, float k, int n) = fle;
static int (*volatile us16_p)(const unsigned short *a, int n) = us16;
static int (*volatile sc8_p)(const signed char *a, int n) = sc8;
static int (*volatile lne_p)(const long *a, const long *b, int n) = lne;
static long (*volatile sad_p)(const unsigned char *a, const unsigned char *b, int n) = sad;
static void (*volatile vscale_p)(struct V *v, int m, float k) = vscale;
static long (*volatile gtsum_p)(const int *a, int k, int n) = gtsum;
static int (*volatile csub_p)(const int *a, int n) = csub;
static unsigned (*volatile cxor_p)(const unsigned *a, int n) = cxor;
int main(void) {
  int a[70], b[70], o[70] = {0}; unsigned u[70], u2[70], uo[70] = {0}; unsigned char ub[70], uc[70], uo8[70] = {0}; signed char sc[70], so8[70] = {0};
  short h[70], ho[70] = {0}; long l[70]; double d[70], dd[70] = {0}; float f[70], ff[70] = {0};
  for (int i = 0; i < 70; i++) {
    a[i] = (i * 2654435761u) % 2001 - 1000; b[i] = (i * 7) % 13; u[i] = i * 2654435761u; u2[i] = (i * 2246822519u) ^ 0x80000000u;
    ub[i] = i * 37; uc[i] = 255 - i * 3; sc[i] = (signed char)(i * 29); h[i] = (short)(i * 1237 - 30000);
    l[i] = (long)i * 0x123456789L - (i % 3 == 0 ? 0 : 7); d[i] = i * 0.37 - 5; f[i] = i * 1.5f - 20;
  }
  for (int n = 0; n < 70; n += 7) {
    int m = n + z;
    printf("n%d %ld %lu %d %d %ld %ld %d %d", n, wsum_p(a, m), usum_p(u, m), bsum_p(ub, m), csum_p(sc, m), hsum_p(h, m), pos_p(a, m), lcount_p(l, l[3], m), mix_p(a, b, m));
    printf(" %d %d\n", ucnt_p(uc, m), nz_p(h, m));
  }
  int m = 67 + z;
  cadd_p(uo8, ub, uc, m); smul_p(ho, h, m); i2d_p(dd, a, m); i2f_p(ff, a, m); l2i_p(o, l, m);
  unsigned long t = 0; for (int i = 0; i < 70; i++) t = t * 31 + uo8[i] + ho[i] + (long)(dd[i] * 4) + (long)(ff[i] * 4) + o[i]; printf("t1 %lu\n", t);
  f2d_p(dd, f, m); d2f_p(ff, d, m); i2c_p(so8, a, m); absv_p(o, a, m);
  t = 0; for (int i = 0; i < 70; i++) t = t * 31 + (long)(dd[i] * 4) + (long)(ff[i] * 1024) + so8[i] + o[i]; printf("t2 %lu\n", t);
  clampv_p(o, a, m, -300, 450); umax_p(uo, u, u2, m); fsel_p(dd, d, m);
  t = 0; for (int i = 0; i < 70; i++) t = t * 31 + o[i] + uo[i] + (long)(dd[i] * 8); printf("t3 %lu\n", t);
  /* overlapping char add (run-time check) */
  for (int k = 0; k < 3; k++) { for (int i = 0; i < 70; i++) uo8[i] = i; cadd_p(uo8 + k, uo8, uo8, 60 + z); t = 0; for (int i = 0; i < 70; i++) t = t * 7 + uo8[i]; printf("ov%d %lu\n", k, t); }
  printf("cred %ld %ld %d %u\n", gtsum_p(a, 0, m), gtsum_p(a, -500, m - 3), csub_p(a, m), cxor_p(u2, m));
  /* NaN compares: != is true, <= and >= false */
  volatile double zz = 0.0; d[5] = zz / zz; d[40] = -zz / zz; f[7] = (float)(zz / zz);
  fsel_p(dd, d, m);
  t = 0; for (int i = 0; i < 70; i++) t = t * 31 + (long)(dd[i] * 8); printf("nan %d %d %lu\n", nanc_p(d, m), fle_p(f, 3.0f, m), t);
  unsigned short us[70]; for (int i = 0; i < 70; i++) us[i] = (unsigned short)(i * 977);
  printf("cmp %d %d %d %ld\n", us16_p(us, m), sc8_p(sc, m), lne_p(l, l + 1, m - 1), sad_p(ub, uc, m));
  /* a char store into the int array being read (ranges of different element sizes) */
  for (int k = 0; k < 3; k++) { for (int i = 0; i < 70; i++) a[i] = i * 1000003; i2c_p((signed char *)a + 4 * k + 40, a + k, 40 + z); t = 0; for (int i = 0; i < 70; i++) t = t * 31 + a[i]; printf("mix%d %lu\n", k, t); }
  /* a load hoisted out of the loop must not run when the loop does not */
  struct V *nv = 0; vscale_p(nv, z, 2.0f);
  float vd[21]; for (int i = 0; i < 21; i++) vd[i] = (float)i; struct V vv = {21, vd}; vscale_p(&vv, 21 + z, 0.5f);
  t = 0; for (int i = 0; i < 21; i++) t = t * 31 + (long)(vd[i] * 4); printf("hoist %lu\n", t);
  return 0;
}

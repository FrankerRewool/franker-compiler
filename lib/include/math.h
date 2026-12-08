/* Franker Compiler bundled header: <math.h> — prototypes for libm (linked automatically). */
#ifndef _FRC_MATH_H
#define _FRC_MATH_H
#define M_PI 3.14159265358979323846
#define M_E 2.7182818284590452354
#define HUGE_VAL (1.0 / 0.0)
#define HUGE_VALF (1.0f / 0.0f)
#define HUGE_VALL (1.0L / 0.0L)
#define INFINITY (1.0f / 0.0f)
#define NAN (0.0f / 0.0f)

/* Classification (evaluates the argument more than once, unlike glibc's
   builtins; float arguments are converted to double, which keeps the sign
   and the class). */
static inline int __frc_signbit(double x) {
    union { double d; unsigned long u; } v;
    v.d = x;
    return (int)(v.u >> 63);
}
#define signbit(x) __frc_signbit((double)(x))
#define isnan(x) ((x) != (x))
#define isinf(x) (!isnan(x) && isnan((x) - (x)))
#define isfinite(x) (!isnan((x) - (x)))

double sqrt(double x);
double cbrt(double x);
double pow(double x, double y);
double exp(double x);
double exp2(double x);
double log(double x);
double log2(double x);
double log10(double x);
double sin(double x);
double cos(double x);
double tan(double x);
double asin(double x);
double acos(double x);
double atan(double x);
double atan2(double y, double x);
double sinh(double x);
double cosh(double x);
double tanh(double x);
double asinh(double x);
double acosh(double x);
double atanh(double x);
double expm1(double x);
double log1p(double x);
double logb(double x);
double erf(double x);
double erfc(double x);
double tgamma(double x);
double lgamma(double x);
double rint(double x);
double nearbyint(double x);
long lround(double x);
long lrint(double x);
double remainder(double x, double y);
double copysign(double x, double y);
double nextafter(double x, double y);
double fdim(double x, double y);
double fma(double x, double y, double z);
double scalbn(double x, int n);
int ilogb(double x);
double fabs(double x);
double floor(double x);
double ceil(double x);
double round(double x);
double trunc(double x);
double fmod(double x, double y);
double fmin(double x, double y);
double fmax(double x, double y);
double hypot(double x, double y);
double ldexp(double x, int exp);
double frexp(double x, int *exp);
double modf(double x, double *iptr);
double nan(const char *tag);
double nexttoward(double x, long double y);

float sqrtf(float x);
float powf(float x, float y);
float expf(float x);
float logf(float x);
float sinf(float x);
float cosf(float x);
float tanf(float x);
float fabsf(float x);
float floorf(float x);
float ceilf(float x);
float roundf(float x);
float fmodf(float x, float y);
float nanf(const char *tag);
float nexttowardf(float x, long double y);
/* long double (x87 80-bit; frcc computes it on the franker-native
   backend: docs/C_SUBSET.md). */
long double sqrtl(long double x);
long double cbrtl(long double x);
long double powl(long double x, long double y);
long double expl(long double x);
long double exp2l(long double x);
long double logl(long double x);
long double log2l(long double x);
long double log10l(long double x);
long double sinl(long double x);
long double cosl(long double x);
long double tanl(long double x);
long double asinl(long double x);
long double acosl(long double x);
long double atanl(long double x);
long double atan2l(long double y, long double x);
long double sinhl(long double x);
long double coshl(long double x);
long double tanhl(long double x);
long double asinhl(long double x);
long double acoshl(long double x);
long double atanhl(long double x);
long double expm1l(long double x);
long double log1pl(long double x);
long double logbl(long double x);
long double erfl(long double x);
long double erfcl(long double x);
long double tgammal(long double x);
long double lgammal(long double x);
long double rintl(long double x);
long double nearbyintl(long double x);
long lroundl(long double x);
long lrintl(long double x);
long double remainderl(long double x, long double y);
long double copysignl(long double x, long double y);
long double nextafterl(long double x, long double y);
long double fdiml(long double x, long double y);
long double fmal(long double x, long double y, long double z);
long double scalbnl(long double x, int n);
int ilogbl(long double x);
long double fabsl(long double x);
long double floorl(long double x);
long double ceill(long double x);
long double roundl(long double x);
long double truncl(long double x);
long double fmodl(long double x, long double y);
long double fminl(long double x, long double y);
long double fmaxl(long double x, long double y);
long double hypotl(long double x, long double y);
long double ldexpl(long double x, int exp);
long double frexpl(long double x, int *exp);
long double modfl(long double x, long double *iptr);
long double nanl(const char *tag);
long double nexttowardl(long double x, long double y);
#endif

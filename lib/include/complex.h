/* <complex.h> for frcc (docs/COMPAT_AUDIT.md G13, docs/C_SUBSET.md): the C
   library's header, plus C11's CMPLX macros (7.3.9.3).

   glibc defines CMPLX, CMPLXF and CMPLXL only for gcc 4.7 and later
   (`__GNUC_PREREQ (4, 7)`); frcc claims gcc 4.2.1, so they are defined here
   as glibc defines them for gcc: with `__builtin_complex`, which builds the
   value from its parts without arithmetic, so CMPLX(0.0, INFINITY) is
   (0, inf) and not (nan, inf), and the result is a constant expression when
   the parts are. */
#ifndef _FRCC_COMPLEX_H
#define _FRCC_COMPLEX_H 1

#include_next <complex.h>

#if defined __STDC_VERSION__ && __STDC_VERSION__ >= 201112L
#ifndef CMPLX
#define CMPLX(x, y) __builtin_complex((double)(x), (double)(y))
#endif
#ifndef CMPLXF
#define CMPLXF(x, y) __builtin_complex((float)(x), (float)(y))
#endif
#ifndef CMPLXL
#define CMPLXL(x, y) __builtin_complex((long double)(x), (long double)(y))
#endif
#endif

#endif

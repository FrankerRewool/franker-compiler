#ifndef _ALLOCA_H
#define _ALLOCA_H 1

#include <stddef.h>

/* The stack block lives until the function returns (GNU extension, a builtin
   of the compiler: franker-native only; see docs/COMPAT_AUDIT.md G7). */
#define alloca(size) __builtin_alloca(size)

#endif

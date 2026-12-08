/* stdarg.h — variable arguments for FRC (x86-64 System V va_list). */
#ifndef _FRC_STDARG_H
#define _FRC_STDARG_H

typedef __builtin_va_list va_list;
/* glibc's headers declare v*printf with this name. */
typedef __builtin_va_list __gnuc_va_list;
#define __GNUC_VA_LIST 1

#define va_start(ap, last) __builtin_va_start(ap, last)
#define va_arg(ap, type) __builtin_va_arg(ap, type)
#define va_end(ap) __builtin_va_end(ap)
#define va_copy(dst, src) __builtin_va_copy(dst, src)
#define __va_copy(dst, src) __builtin_va_copy(dst, src)

#endif

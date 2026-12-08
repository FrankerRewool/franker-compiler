/* Franker Compiler bundled header: <assert.h> */
#ifndef _FRC_ASSERT_H
#define _FRC_ASSERT_H
/* Does not return (glibc: `__attribute__((__noreturn__))`). */
_Noreturn void __assert_fail(const char *assertion, const char *file, unsigned int line, const char *function);
#endif

#undef assert
#ifdef NDEBUG
#define assert(expr) ((void)0)
#else
#define assert(expr) ((expr) ? (void)0 : __assert_fail(#expr, __FILE__, __LINE__, __func__))
#endif
#define static_assert _Static_assert

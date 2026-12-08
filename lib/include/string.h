/* Franker Compiler bundled header: <string.h> — prototypes for the glibc C library. */
#ifndef _FRC_STRING_H
#define _FRC_STRING_H
#include <stddef.h>

void *memcpy(void *dest, const void *src, size_t n);
void *memmove(void *dest, const void *src, size_t n);
void *memset(void *s, int c, size_t n);
int memcmp(const void *s1, const void *s2, size_t n);
void *memchr(const void *s, int c, size_t n);

size_t strlen(const char *s);
size_t strnlen(const char *s, size_t maxlen);
char *strcpy(char *dest, const char *src);
char *strncpy(char *dest, const char *src, size_t n);
char *strcat(char *dest, const char *src);
char *strncat(char *dest, const char *src, size_t n);
int strcmp(const char *s1, const char *s2);
int strncmp(const char *s1, const char *s2, size_t n);
char *strchr(const char *s, int c);
char *strrchr(const char *s, int c);
char *strstr(const char *haystack, const char *needle);
char *strdup(const char *s);
char *strndup(const char *s, size_t n);
char *strtok(char *str, const char *delim);
char *strerror(int errnum);
/* `strerror_r` as glibc chooses it: the GNU flavour (returns the string)
   when `__USE_GNU` is set, or `_GNU_SOURCE` was defined before
   `<features.h>` was read; otherwise the POSIX flavour (returns 0 or an
   error number), which glibc exports as `__xpg_strerror_r`. */
#if defined(__USE_GNU) || (defined(_GNU_SOURCE) && !defined(_FEATURES_H))
char *strerror_r(int errnum, char *buf, size_t buflen);
#else
int __xpg_strerror_r(int errnum, char *buf, size_t buflen);
#define strerror_r __xpg_strerror_r
#endif
size_t strspn(const char *s, const char *accept);
size_t strcspn(const char *s, const char *reject);
char *strpbrk(const char *s, const char *accept);

#endif

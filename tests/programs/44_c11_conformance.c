// C11 conformance (docs/COMPAT_AUDIT.md §16, step G1): a file-scope object
// is in scope in its own initializer (C11 6.2.1p7; OpenSSL's
// `NON_EMPTY_TRANSLATION_UNIT` is `static void *dummy = &dummy;`), and the
// POSIX declarations of the bundled headers without `_GNU_SOURCE`:
// `strerror_r` is the POSIX flavour (glibc's `__xpg_strerror_r`),
// `posix_memalign`, `gmtime_r`, `isascii`. Expected output: gcc 13 (-O0
// and -O2).
// OUT: self 1 1 4 8 1
// OUT: strerror_r 0 No such file or directory|34
// OUT: posix_memalign 0 0 22
// OUT: gmtime_r 1 70 0 1 4
// OUT: ascii 1 0 65
// (POSIX declarations need a feature macro under gcc -std=c11.)
#define _XOPEN_SOURCE 700
#include <ctype.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static void *dummy = &dummy;
struct node {
    struct node *next;
    int v;
};
struct node ring[2] = { { &ring[1], 1 }, { &ring[0], 2 } };
struct node self = { &self, 0 };
long size_of_itself = sizeof size_of_itself;
static const char *const names[] = { "a", (const char *)&names };

int main(void) {
    printf("self %d %d %d %ld %d\n", dummy == &dummy, self.next == &self, ring[0].next->v + ring[1].next->next->v,
           size_of_itself, names[1] == (const char *)names);
    char buf[64];
    int r = strerror_r(ENOENT, buf, sizeof buf);
    char tiny[4];
    int small = strerror_r(ENOENT, tiny, sizeof tiny);
    printf("strerror_r %d %s|%d\n", r, buf, small);
    void *p = NULL;
    int a = posix_memalign(&p, 64, 100);
    int misaligned = (int)((uintptr_t)p % 64);
    free(p);
    int bad = posix_memalign(&p, 3, 8);
    printf("posix_memalign %d %d %d\n", a, misaligned, bad);
    time_t t0 = 0;
    struct tm tm;
    struct tm *g = gmtime_r(&t0, &tm);
    printf("gmtime_r %d %d %d %d %d\n", g == &tm, tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_wday);
    printf("ascii %d %d %d\n", isascii('A') != 0, isascii(200) != 0, toascii(193));
    return 0;
}

// OUT: scope 16 1 3 3
// OUT: fam 4 9 1
// OUT: errno 110 28 21 1 1
// OUT: math 1 0 1 1 1 0 1 1.3170 0.0010
// OUT: env 1
// OUT: time 1 500 1
// C and header compatibility needed by SQLite: the scope of a declared
// object begins at its declarator, a struct with a flexible array member
// in a union, Linux errno values, math classification, glibc and bundled
// headers together.
/* POSIX declarations (setenv, struct stat members) also under -std=c11. */
#define _DEFAULT_SOURCE 1
#include <errno.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <sys/stat.h> /* glibc's: struct timespec again, guarded */

struct node { struct node *next; int v; };

/* A struct with a flexible array member inside a union (GCC extension
   that SQLite uses for a fake list with room for one element). */
struct list { int n; int a[]; };
union list_space { struct list l; char space[sizeof(struct list) + 4 * sizeof(int)]; };

int ring_len(void) {
    /* In scope from the end of its declarator: also in its initializer. */
    static struct node self = { &self, 7 };
    int n = 0;
    for (struct node *p = &self; n < 3; p = p->next) n += p->v == 7;
    return n;
}

int main(void) {
    struct node *p = malloc(sizeof(*p));
    p->next = 0;
    p->v = (int)sizeof(*p);
    void *self = &self;
    int arr[] = { 1, 2, 3 };
    printf("scope %d %d %d %d\n", p->v, self == (void *)&self, (int)(sizeof arr / sizeof arr[0]), ring_len());
    free(p);
    union list_space u;
    memset(&u, 0, sizeof u);
    u.l.n = 4;
    for (int i = 0; i < u.l.n; i++) u.l.a[i] = i * i;
    printf("fam %d %d %d\n", u.l.n, u.l.a[3], (int)(sizeof u >= sizeof(struct list) + 16));
    printf("errno %d %d %d %d %d\n", ETIMEDOUT, ENOSPC, EISDIR, EWOULDBLOCK == EAGAIN, ENOTSUP == EOPNOTSUPP);
    double nz = -0.0, inf = 1.0 / 0.0, nan = 0.0 / 0.0;
    printf("math %d %d %d %d %d %d %d %.4f %.4f\n", signbit(nz) != 0, signbit(1.0) != 0, signbit(-2.5f) != 0, isnan(nan) != 0, isinf(-inf) != 0, isinf(nan) != 0, isfinite(2.0) != 0, acosh(2.0), log1p(1e-3));
    setenv("FRC_TEST_VAR", "1", 1);
    unsetenv("FRC_TEST_VAR");
    printf("env %d\n", getenv("FRC_TEST_VAR") == 0);
    struct timespec ts = { 1, 500 };
    struct stat st;
    printf("time %ld %ld %d\n", (long)ts.tv_sec, ts.tv_nsec, (int)(sizeof st.st_mtim == sizeof ts));
    return 0;
}

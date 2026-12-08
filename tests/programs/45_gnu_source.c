// The GNU declarations of the bundled headers with `_GNU_SOURCE`
// (docs/COMPAT_AUDIT.md §16, step G1): `secure_getenv` and the GNU
// `strerror_r` (returns the string). `<unistd.h>` comes first, so glibc's
// `<features.h>` has already decided (`__USE_GNU`) when the bundled
// `<string.h>` and `<stdlib.h>` are read. Expected output: gcc 13.
// OUT: gnu No such file or directory 1
// OUT: secure x 1
#define _GNU_SOURCE
#include <unistd.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    char buf[64];
    char *s = strerror_r(ENOENT, buf, sizeof buf);
    printf("gnu %s %d\n", s, s != NULL);
    setenv("FRC_G1_SECURE", "x", 1);
    const char *e = secure_getenv("FRC_G1_SECURE");
    printf("secure %s %d\n", e ? e : "(null)", secure_getenv("FRC_G1_UNSET_VARIABLE") == NULL);
    return 0;
}

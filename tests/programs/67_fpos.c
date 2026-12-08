// fpos_t (docs/COMPAT_AUDIT.md G12, §34): the bundled <stdio.h> declares
// glibc's fpos_t (16 bytes, aligned to 8: an offset and an mbstate_t; it
// was `long` before G12, which the first line shows), so structs holding
// one have gcc's layout; fgetpos/fsetpos round-trip a position through it
// and through a copy. (glibc writes the mbstate_t half only for wide
// streams in a stateful encoding, so the guards after the objects are not
// what tells the layouts apart.) <wchar.h> and <uchar.h> come first here
// (39_long_double_type.c includes <wchar.h> after <stdio.h>): glibc's
// __mbstate_t and the bundled one are the same type, defined once.
// Expected output: gcc.
// OUT: fpos 16 8 slot 24 16 mbstate 8 4
// OUT: guard 0x5a5a5a5a5a5a5a5a 0x5a5a5a5a5a5a5a5a
// OUT: read c d back c d tell 4 4 copy c
#include <wchar.h>
#include <uchar.h>
#include <stdio.h>
#include <stddef.h>

struct slot {
    fpos_t pos;
    unsigned long guard;
};

int main(void) {
    FILE *f = tmpfile();
    if (!f)
        return 1;
    fputs("abcdef", f);
    rewind(f);
    fgetc(f);
    fgetc(f);
    struct slot s[2];
    s[0].guard = s[1].guard = 0x5a5a5a5a5a5a5a5aUL;
    if (fgetpos(f, &s[0].pos) || fgetpos(f, &s[1].pos))
        return 2;
    int c1 = fgetc(f), d1 = fgetc(f);
    long t1 = ftell(f);
    if (fsetpos(f, &s[0].pos))
        return 3;
    int c2 = fgetc(f), d2 = fgetc(f);
    long t2 = ftell(f);
    // A copy of the object (passed through a struct assignment) is a
    // position too.
    struct slot copy = s[1];
    if (fsetpos(f, &copy.pos))
        return 4;
    int c3 = fgetc(f);
    mbstate_t st = { 0 };
    printf("fpos %zu %zu slot %zu %zu mbstate %zu %zu\n", sizeof(fpos_t), _Alignof(fpos_t), sizeof(struct slot), offsetof(struct slot, guard),
           sizeof st, _Alignof(mbstate_t));
    printf("guard %#lx %#lx\n", s[0].guard, s[1].guard);
    printf("read %c %c back %c %c tell %ld %ld copy %c\n", c1, d1, c2, d2, t1, t2, c3);
    fclose(f);
    return mbsinit(&st) ? 0 : 5;
}

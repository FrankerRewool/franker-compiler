// Floating literals rounded once, directly to their type (regressions of
// docs/COMPAT_AUDIT.md: hexadecimal literals lost subnormals and the
// sticky bit, `float` literals were rounded through `double`). Bits are
// printed; gcc rounds every one of them correctly.
// OUT: dbl 0000000000000001 3ff0000000000001 4000000000000000 0000000000000001 3ff0000000000000 3ff0000000000002 7fefffffffffffff 7ff0000000000000
// OUT: flt 3f800001 3f800000 3f800001 00000001 3dcccccd 7f7fffff 00000001 3f800002
// OUT: mix 1 1
#include <stdio.h>
#include <string.h>

static unsigned long db(double d) { unsigned long u; memcpy(&u, &d, 8); return u; }
static unsigned fb(float f) { unsigned u; memcpy(&u, &f, 4); return u; }

static const double tab[] = {0x1p-1074, 0x1.000000000000081p0, 0x1.fffffffffffff8p0, 0x.0000000000001p-1022, 0x1.0000000000000800p0, 0x1.0000000000001800p0, 0x1.fffffffffffff7ffp1023, 0x1.fffffffffffff8p1023};

int main(void) {
    printf("dbl");
    for (unsigned i = 0; i < sizeof tab / sizeof tab[0]; i++)
        printf(" %016lx", db(tab[i]));
    printf("\n");
    float fs[] = {1.0000000596046447753906250001f, 1.00000005960464477539062499f, 0x1.000001000000000000001p0f, 0x1p-149f, 0.1f, 3.40282346638528859811704183484516925e+38f, 7.0064923216240854e-46f, 1.00000017881393432617187500001f};
    printf("flt");
    for (unsigned i = 0; i < sizeof fs / sizeof fs[0]; i++)
        printf(" %08x", fb(fs[i]));
    printf("\n");
    volatile float v = 0x1.000001000000000000001p0f;
    printf("mix %d %d\n", v == 1.0000001192092896f, (double)1.0000000596046447753906250001f > 1.0);
    return 0;
}

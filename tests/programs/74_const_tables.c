/* Phase 2, R7 of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: loads from
   `static const` tables at constant indexes fold to the values they read;
   everything else stays a load. Arrays of const elements (C11 6.7.3p9),
   one and two dimensions and through typedefs, elements of every width
   and signedness, structures in a const array, tables with pointers
   (relocations: the pointers stay loads, the bytes after them fold), a
   const volatile table, an exported const table, a zero-initialized one,
   floating-point tables, and variable indexes into the same tables. */
#include <stdio.h>
#include <string.h>

typedef unsigned long u64;

/* keccak1600.c's rhotates. */
static const unsigned char rhot[5][5] = {
    { 0, 1, 62, 28, 27 }, { 36, 44, 6, 55, 20 }, { 3, 10, 43, 25, 39 }, { 41, 45, 15, 21, 8 }, { 18, 2, 61, 56, 14 },
};
static const signed char sc[4] = { -1, -128, 127, 5 };
static const short ss[3] = { -32768, -2, 32767 };
static const unsigned short us[3] = { 65535, 0x8000, 7 };
static const int si[3] = { -2147483647 - 1, -1, 123456789 };
static const unsigned int ui[2] = { 0xffffffffu, 0x80000000u };
static const long sl[2] = { -1, 0x7fffffffffffffffL };
static const u64 ul[2] = { 0xdeadbeefcafebabeUL, 0x8000000000000000UL };
typedef const int cint;
static cint td[3] = { 11, 22, 33 };
typedef int int3[3];
static const int3 td2 = { 44, 55, 66 };
struct pair { short a; int b; char c; };
static const struct pair pairs[2] = { { -7, 70000, 'x' }, { 8, -80000, 'y' } };
static const char *const names[3] = { "zero", "one", "two" };
struct named { const char *name; int value; short tag; };
static const struct named nm[2] = { { "a", 1, -3 }, { "b", 2, -4 } };
static const volatile int cv[2] = { 5, 6 };
const int exported_tab[2] = { 9, 10 };
static const int zeros[4];
static const char str[] = "hello";
static const double dt[2] = { 1.5, -2.25 };
static const float ft[2] = { 0.5f, 3.0f };
static int writable[2] = { 12, 13 };

static u64 ROL64(u64 v, int n) { return n == 0 ? v : (v << n) | (v >> (64 - n)); }

/* Constant indexes: every count is a constant (and the `n == 0` test with it). */
__attribute__((noinline)) u64 rho_const(const u64 *a)
{
    return ROL64(a[0], rhot[0][0]) ^ ROL64(a[1], rhot[0][1]) ^ ROL64(a[2], rhot[0][2]) ^ ROL64(a[3], rhot[1][3]) ^ ROL64(a[4], rhot[2][4])
        ^ ROL64(a[5], rhot[3][0]) ^ ROL64(a[6], rhot[4][4]);
}

/* The same table with variable indexes. */
__attribute__((noinline)) u64 rho_loop(const u64 *a)
{
    u64 h = 0;
    for (int y = 0; y < 5; y++)
        for (int x = 0; x < 5; x++)
            h = h * 31 ^ ROL64(a[y * 5 + x], rhot[y][x]);
    return h;
}

/* A pointer into the table at a constant offset. */
__attribute__((noinline)) int through_pointer(void)
{
    const unsigned char *p = &rhot[2][0];
    return p[3] * 100 + p[4];
}

__attribute__((noinline)) long widths(void)
{
    return sc[0] + sc[1] * 3 + sc[2] * 5 + ss[0] + ss[1] * 7 + us[0] + us[1] * 11 + si[0] + si[1] * 13L + si[2] + ui[0] + ui[1] * 17L + sl[0] + (sl[1] >> 40);
}

__attribute__((noinline)) int typedefs(void) { return td[0] + td[1] * 2 + td[2] * 3 + td2[0] * 5 + td2[2] * 7; }

__attribute__((noinline)) long structs(void) { return pairs[0].a * 1000L + pairs[1].b + pairs[0].c + pairs[1].c * 3 + nm[1].value * 10 + nm[0].tag * 100 + nm[1].tag; }

__attribute__((noinline)) int pointers(void) { return (int)strlen(names[0]) * 10 + names[1][1] + nm[0].name[0] + nm[1].name[0]; }

__attribute__((noinline)) int not_folded(void) { return cv[0] + cv[1] * 2 + exported_tab[0] * 3 + exported_tab[1] * 4 + writable[1]; }

__attribute__((noinline)) int zero_and_string(void) { return zeros[0] + zeros[3] + str[0] + str[4] * 2 + str[5]; }

__attribute__((noinline)) double floats(void) { return dt[0] * dt[1] + ft[0] + ft[1]; }

__attribute__((noinline)) u64 variable(int i, int j) { return (u64)sc[i & 3] + (u64)ss[i % 3] + us[j % 3] + (u64)si[j % 3] + ul[i & 1] + (u64)pairs[i & 1].b + (u64)nm[j & 1].tag + (u64)td2[i % 3]; }

int main(void)
{
    u64 a[25];
    for (int i = 0; i < 25; i++)
        a[i] = 0x0123456789abcdefUL * (u64)(i + 1) ^ (u64)i << 17;
    printf("rho %016lx %016lx\n", rho_const(a), rho_loop(a));
    printf("pointer %d\n", through_pointer());
    printf("widths %ld %016lx %016lx\n", widths(), ul[0], ul[1]);
    printf("typedefs %d\n", typedefs());
    printf("structs %ld\n", structs());
    printf("pointers %d\n", pointers());
    writable[1] = 14;
    printf("not folded %d\n", not_folded());
    printf("zero %d\n", zero_and_string());
    printf("floats %g\n", floats());
    u64 v = 0;
    for (int i = 0; i < 12; i++)
        for (int j = 0; j < 7; j++)
            v = v * 7 + variable(i, j);
    printf("variable %016lx\n", v);
    return 0;
}
// OUT: rho 1226b31e105d6dea a26d0eb0dad2e522
// OUT: pointer 2539
// OUT: widths 38786944496 deadbeefcafebabe 8000000000000000
// OUT: typedefs 836
// OUT: structs -86801
// OUT: pointers 345
// OUT: not folded 98
// OUT: zero 326
// OUT: floats 0.125
// OUT: variable 2d0ecd3721fc9959

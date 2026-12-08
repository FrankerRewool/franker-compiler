// Enumerations typed as gcc 13 types them (C23's rules in every mode;
// docs/COMPAT_AUDIT.md §18, step G2): an enumerated type without negative
// values is `unsigned int`; values beyond `int` widen it (`long`,
// `unsigned long`) and give every enumerator the enumerated type; an
// implicit value past `INT_MAX` continues. Before G2 frcc made every
// enumeration `int` (`(long)e` was -1 below, 4294967295 with gcc).
// Expected output: gcc 13 -std=c11 (-O0, -O2).
// OUT: sizes 4 4 8 8 4 | 4 4 8 8 8
// OUT: signs 0 1 1 2147483648 1 1
// OUT: conv 4294967295 2147483648 0 4294967295
// OUT: body 4 4 8 | 4 8
// OUT: next 4 2147483648 8 4294967296 8 2147483648 1
// OUT: ops 2147483647 1 3 4294967294 9223372036854775808
// OUT: switch 2 big mix 7
#include <stdio.h>

enum U { U1 = 1, U2 = 2 };
enum Big { BG = 1u << 31 };
enum Mix { MX1 = -1, MX2 = 0x80000000 };
enum UL { UL1 = 0xFFFFFFFFFFFFFFFFul };
enum Neg { NG1 = -5, NG2 = 3 };
enum Body { BD1 = 0x80000000, BD2 = sizeof(BD1), BD3 = -1, BD4 = sizeof(BD1) };
enum Body2 { B21 = -1, B22 = 0x80000000, B23 = sizeof(B22) };
enum A1 { AA = 2147483647, AB };
enum A2 { CA = 0xFFFFFFFFu, CB };
enum A3 { DA = -1, DB = 2147483647, DC };
enum A4 { EA = 0x7FFFFFFFFFFFFFFFL, EB };

static const char *name(enum Mix m) {
    switch (m) {
    case MX1: return "mix";
    case MX2: return "big";
    }
    return "?";
}

int main(void) {
    printf("sizes %zu %zu %zu %zu %zu | %zu %zu %zu %zu %zu\n", sizeof(enum U), sizeof(enum Big), sizeof(enum Mix),
           sizeof(enum UL), sizeof(enum Neg), sizeof(U1), sizeof(BG), sizeof(MX1), sizeof(MX2), sizeof(UL1));
    enum U u = -1;
    enum Neg n = -1;
    printf("signs %d %d %d %ld %d %d\n", u < 0, n < 0, BG > 0, (long)MX2, (enum U)-1 > 0, U1 - 2 < 0);
    long lu = u;
    enum Big b = BG;
    unsigned long lb = b;
    unsigned int ru = (unsigned)(enum U)-1;
    printf("conv %ld %lu %d %u\n", lu, lb, (int)(U1 / -1 > 0), ru);
    printf("body %d %d %zu | %d %zu\n", BD2, BD4, sizeof(BD1), B23, sizeof(B22));
    printf("next %zu %ld %zu %ld %zu %ld %d\n", sizeof(enum A1), (long)AB, sizeof(enum A2), (long)CB, sizeof(enum A3),
           (long)DC, EB > 0);
    enum U big = (enum U)0x7FFFFFFF;
    enum U half = big / 2 + 1;
    printf("ops %u %d %d %u %lu\n", (unsigned)big, half > 0, U1 + U2, (unsigned)(enum U)-2, (unsigned long)EB);
    int k = 0;
    switch ((enum U)2) {
    case U1: k = 1; break;
    case U2: k = 2; break;
    }
    printf("switch %d %s %s %d\n", k, name(MX2), name(MX1), (int)(NG2 - NG1 - 1));
    return 0;
}

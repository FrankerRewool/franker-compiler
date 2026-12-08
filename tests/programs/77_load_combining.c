/* Phase 3, R2b of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: values put
   together from byte loads (`p[0] | p[1] << 8 | ...`, also with `^` and
   `+`), which the optimizer may turn into one wider load (with `bswap` for
   big-endian order). Every function is compared with the same expression
   read through a `volatile` pointer (never combined): all 65,536 values of
   two bytes, every value of every byte of 4- and 8-byte groups, at every
   offset from 0 to 7 (unaligned), and random bytes. Forms that must not
   become one load keep their value: a store or a call between the byte
   loads (also into those bytes), loads in two blocks, `volatile` and
   signed bytes, holes, overlapping bits, shuffled bytes, a byte twice, two
   pointers, three bytes. */
#include <stdio.h>
#include <string.h>

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long u64;

#define NI __attribute__((noinline))

/* `name` and `name_ref`: the same expression, the second through a
   `volatile` pointer. */
#define DEF(T, name, body)                                                     \
    NI T name(const u8 *p) { return (T)(body); }                               \
    NI T name##_ref(const u8 *p0)                                              \
    {                                                                          \
        const volatile u8 *p = p0;                                             \
        return (T)(body);                                                      \
    }

#define LE32(p) ((p)[0] | (p)[1] << 8 | (p)[2] << 16 | (u32)(p)[3] << 24)
#define BE32(p) ((u32)(p)[0] << 24 | (p)[1] << 16 | (p)[2] << 8 | (p)[3])

/* One load each (16, 32 or 64 bits, either byte order). */
DEF(u16, le16, p[0] | p[1] << 8)
DEF(u16, be16, p[0] << 8 | p[1])
DEF(u32, le16_in32, p[0] | p[1] << 8)
DEF(u32, be16_in32, p[0] << 8 | p[1])
DEF(u32, le32, LE32(p))
DEF(u32, be32, BE32(p))
DEF(u32, be32_low_first, p[3] | p[2] << 8 | p[1] << 16 | (u32)p[0] << 24)
DEF(u32, le32_mixed, p[2] << 16 | p[0] | (u32)p[3] << 24 | p[1] << 8)
DEF(u32, getu32, ((u32)p[0] << 24) ^ ((u32)p[1] << 16) ^ ((u32)p[2] << 8) ^ ((u32)p[3]))
DEF(u32, le32_add, p[0] + (p[1] << 8) + (p[2] << 16) + ((u32)p[3] << 24))
DEF(u32, le32_off3, LE32(p + 3))
DEF(u64, le64,
    (u64)p[0] | (u64)p[1] << 8 | (u64)p[2] << 16 | (u64)p[3] << 24 | (u64)p[4] << 32 | (u64)p[5] << 40 |
        (u64)p[6] << 48 | (u64)p[7] << 56)
DEF(u64, be64,
    (u64)p[0] << 56 | (u64)p[1] << 48 | (u64)p[2] << 40 | (u64)p[3] << 32 | (u64)p[4] << 24 | (u64)p[5] << 16 |
        (u64)p[6] << 8 | (u64)p[7])
DEF(u64, be64_halves, (u64)BE32(p) << 32 | BE32(p + 4))
DEF(u64, le64_halves, LE32(p) | (u64)LE32(p + 4) << 32)
DEF(u64, le32_in64, (u64)p[0] | (u64)p[1] << 8 | (u64)p[2] << 16 | (u64)p[3] << 24)
DEF(u64, le16_at40, (u64)p[0] << 40 | (u64)p[1] << 48)
DEF(u64, be16_at24, (u64)p[0] << 32 | (u64)p[1] << 24)

/* Not one load. */
DEF(u32, shuffled, p[0] | p[2] << 8 | p[1] << 16 | (u32)p[3] << 24)
DEF(u32, holes, p[0] | p[2] << 8 | p[4] << 16 | (u32)p[6] << 24)
DEF(u32, overlap_or, p[0] | p[1] << 4 | p[2] << 16 | (u32)p[3] << 24)
DEF(u32, overlap_add, p[0] + (p[1] << 4) + (p[2] << 16) + ((u32)p[3] << 24))
DEF(u32, overlap_xor, p[0] ^ (p[1] << 4) ^ (p[2] << 16) ^ ((u32)p[3] << 24))
DEF(u32, three, p[0] | p[1] << 8 | p[2] << 16)
DEF(u32, twice, p[0] | p[0] << 8 | p[1] << 16 | (u32)p[1] << 24)
DEF(u32, sext_top, p[0] | p[1] << 8 | p[2] << 16 | (u32)(signed char)p[3] << 24)

#define ALL(M)                                                                                                        \
    M(le16) M(be16) M(le16_in32) M(be16_in32) M(le32) M(be32) M(be32_low_first) M(le32_mixed) M(getu32) M(le32_add)  \
        M(le32_off3) M(le64) M(be64) M(be64_halves) M(le64_halves) M(le32_in64) M(le16_at40) M(be16_at24)            \
            M(shuffled) M(holes) M(overlap_or) M(overlap_add) M(overlap_xor) M(three) M(twice) M(sext_top)

NI u32 signed_bytes(const signed char *p) { return (u32)p[0] | (u32)p[1] << 8 | (u32)p[2] << 16 | (u32)p[3] << 24; }
NI u32 signed_bytes_ref(const signed char *p0)
{
    const volatile signed char *p = p0;
    return (u32)p[0] | (u32)p[1] << 8 | (u32)p[2] << 16 | (u32)p[3] << 24;
}
NI u32 vol(const volatile u8 *p) { return LE32(p); }
NI u32 two_ptrs(const u8 *p, const u8 *q) { return p[0] | p[1] << 8 | q[2] << 16 | (u32)q[3] << 24; }
NI u32 two_ptrs_ref(const u8 *p0, const u8 *q0)
{
    const volatile u8 *p = p0, *q = q0;
    return p[0] | p[1] << 8 | q[2] << 16 | (u32)q[3] << 24;
}
NI u32 store_between(u8 *p, u8 *q)
{
    u32 a = p[0] | p[1] << 8;
    *q = 0x5a;
    return a | p[2] << 16 | (u32)p[3] << 24;
}
NI u32 store_between_ref(u8 *p0, u8 *q)
{
    volatile u8 *p = p0;
    u32 a = p[0] | p[1] << 8;
    *q = 0x5a;
    return a | p[2] << 16 | (u32)p[3] << 24;
}
NI void poke(u8 *p)
{
    p[0] ^= 0xff;
    p[3] ^= 0x0f;
}
NI u32 call_between(u8 *p)
{
    u32 a = p[0] | p[1] << 8;
    poke(p);
    return a | p[2] << 16 | (u32)p[3] << 24;
}
NI u32 call_between_ref(u8 *p0)
{
    volatile u8 *p = p0;
    u32 a = p[0] | p[1] << 8;
    poke(p0);
    return a | p[2] << 16 | (u32)p[3] << 24;
}
NI u32 two_blocks(u8 *p, int c)
{
    u32 a = p[0] | p[1] << 8;
    if (c)
        p[2] = 1;
    return a | p[2] << 16 | (u32)p[3] << 24;
}
NI u32 two_blocks_ref(u8 *p0, int c)
{
    volatile u8 *p = p0;
    u32 a = p[0] | p[1] << 8;
    if (c)
        p[2] = 1;
    return a | p[2] << 16 | (u32)p[3] << 24;
}

/* Loops: ChaCha's U8TO32_LITTLE, md32_common's HOST_c2l (both orders,
   an `unsigned long` accumulator and a pointer that moves), 64-bit words
   from two halves. */
NI void words_le(u32 *w, const u8 *p, int n)
{
    for (int i = 0; i < n; i++)
        w[i] = LE32(p + 4 * i);
}
NI void words_be64(u64 *w, const u8 *p, int n)
{
    for (int i = 0; i < n; i++)
        w[i] = (u64)BE32(p + 8 * i) << 32 | BE32(p + 8 * i + 4);
}
#define HOST_c2l_be(c, l)                                                                                             \
    (l = (((unsigned long)(*((c)++))) << 24), l |= (((unsigned long)(*((c)++))) << 16),                               \
     l |= (((unsigned long)(*((c)++))) << 8), l |= (((unsigned long)(*((c)++)))))
#define HOST_c2l_le(c, l)                                                                                             \
    (l = (((unsigned long)(*((c)++)))), l |= (((unsigned long)(*((c)++))) << 8),                                     \
     l |= (((unsigned long)(*((c)++))) << 16), l |= (((unsigned long)(*((c)++))) << 24))
NI void block_be(u32 *X, const u8 *data)
{
    unsigned long l;
    for (int i = 0; i < 16; i++) {
        HOST_c2l_be(data, l);
        X[i] = (u32)l;
    }
}
NI void block_le(u32 *X, const u8 *data)
{
    unsigned long l;
    for (int i = 0; i < 16; i++) {
        HOST_c2l_le(data, l);
        X[i] = (u32)l;
    }
}

static u64 seed = 0x243f6a8885a308d3;
static u8 rnd(void)
{
    seed = seed * 6364136223846793005UL + 1442695040888963407UL;
    return (u8)(seed >> 56);
}
static u64 hash;
static long bad;
static void chk(u64 got, u64 want)
{
    hash = (hash ^ got) * 0x100000001b3UL;
    if (got != want)
        bad++;
}
static void start(void)
{
    hash = 0xcbf29ce484222325UL;
    bad = 0;
}
static void report(const char *what) { printf("%s: bad %ld hash %016lx\n", what, bad, hash); }

/* The bytes from p[0] up, little- or big-endian, read one at a time. */
NI u64 bytes_le(const u8 *p0, int n)
{
    const volatile u8 *p = p0;
    u64 r = 0;
    for (int k = n - 1; k >= 0; k--)
        r = r << 8 | p[k];
    return r;
}
NI u64 bytes_be(const u8 *p0, int n)
{
    const volatile u8 *p = p0;
    u64 r = 0;
    for (int k = 0; k < n; k++)
        r = r << 8 | p[k];
    return r;
}

static void all_at(const u8 *p)
{
#define C(n) chk(n(p), n##_ref(p));
    ALL(C)
#undef C
    chk(le16(p), bytes_le(p, 2));
    chk(be16(p), bytes_be(p, 2));
    chk(le32(p), bytes_le(p, 4));
    chk(be32(p), bytes_be(p, 4));
    chk(le64(p), bytes_le(p, 8));
    chk(be64(p), bytes_be(p, 8));
    chk(be64_halves(p), bytes_be(p, 8));
    chk(le64_halves(p), bytes_le(p, 8));
    chk(le32_off3(p), bytes_le(p + 3, 4));
}

static u8 buf[96];
static void fill(void)
{
    for (int i = 0; i < (int)sizeof buf; i++)
        buf[i] = rnd();
}

int main(void)
{
    /* Every value of two bytes, at an odd address. */
    start();
    for (int a = 0; a < 256; a++)
        for (int b = 0; b < 256; b++) {
            buf[1] = (u8)a;
            buf[2] = (u8)b;
            chk(le16(buf + 1), le16_ref(buf + 1));
            chk(be16(buf + 1), be16_ref(buf + 1));
            chk(le16_in32(buf + 1), (u32)a | (u32)b << 8);
            chk(be16_in32(buf + 1), (u32)a << 8 | (u32)b);
            chk(le16_at40(buf + 1), le16_at40_ref(buf + 1));
            chk(be16_at24(buf + 1), be16_at24_ref(buf + 1));
        }
    report("pairs");

    /* Every value of every byte of the group, at offsets 0 to 7. */
    start();
    for (int off = 0; off < 8; off++)
        for (int pos = 0; pos < 11; pos++)
            for (int v = 0; v < 256; v++) {
                fill();
                buf[off + pos] = (u8)v;
                all_at(buf + off);
            }
    report("bytes");

    start();
    for (int i = 0; i < 4000; i++) {
        fill();
        all_at(buf + (i & 15));
    }
    report("random");

    /* Forms that keep their byte loads. */
    start();
    for (int i = 0; i < 2000; i++) {
        u8 save[sizeof buf];
        fill();
        memcpy(save, buf, sizeof buf);
        u8 *p = buf + 8 + (i & 7);
        chk(signed_bytes((const signed char *)p), signed_bytes_ref((const signed char *)p));
        chk(vol(p), bytes_le(p, 4));
        chk(two_ptrs(p, p), bytes_le(p, 4));
        chk(two_ptrs(p, p + 8), two_ptrs_ref(p, p + 8));
        chk(two_ptrs(p, p + 1), two_ptrs_ref(p, p + 1));
        for (int k = 0; k < 6; k++) {
            u8 *q = k < 4 ? p + k : k == 4 ? p + 40 : p - 1;
            u32 got = store_between(p, q);
            u8 after[sizeof buf];
            memcpy(after, buf, sizeof buf);
            memcpy(buf, save, sizeof buf);
            u32 want = store_between_ref(p, q);
            chk(got, want);
            chk(memcmp(after, buf, sizeof buf) == 0, 1);
            memcpy(buf, save, sizeof buf);
        }
        u32 got = call_between(p);
        memcpy(buf, save, sizeof buf);
        chk(got, call_between_ref(p));
        memcpy(buf, save, sizeof buf);
        for (int c = 0; c < 2; c++) {
            got = two_blocks(p, c);
            memcpy(buf, save, sizeof buf);
            chk(got, two_blocks_ref(p, c));
            memcpy(buf, save, sizeof buf);
        }
    }
    report("others");

    /* Loops. */
    start();
    for (int i = 0; i < 200; i++) {
        u32 w[16];
        u64 w64[8];
        fill();
        const u8 *p = buf + (i & 7);
        words_le(w, p, 16);
        for (int k = 0; k < 16; k++)
            chk(w[k], le32_ref(p + 4 * k));
        words_be64(w64, p, 8);
        for (int k = 0; k < 8; k++)
            chk(w64[k], be64_ref(p + 8 * k));
        block_be(w, p);
        for (int k = 0; k < 16; k++)
            chk(w[k], be32_ref(p + 4 * k));
        block_le(w, p);
        for (int k = 0; k < 16; k++)
            chk(w[k], le32_ref(p + 4 * k));
    }
    report("loops");
    return 0;
}
// OUT: pairs: bad 0 hash bf5a59f291b2ff25
// OUT: bytes: bad 0 hash c94a2b5b705bdb83
// OUT: random: bad 0 hash d744bf7d658c404a
// OUT: others: bad 0 hash 20412eb9239698e9
// OUT: loops: bad 0 hash bef1d95f7e54dad1

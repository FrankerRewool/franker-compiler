/* Phase 6, R4c of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: r11, the
   emitter's scratch register, also holds values wherever the emitted code
   leaves it alone. Each case keeps many values live at once, so that r11
   is wanted, around code that uses r11 as scratch: a switch through a
   jump table, indirect and tail calls, calls with stack arguments, 64-bit
   constants, conversions between integers and floats, selects, atomics,
   struct copies, inline asm that clobbers r11, divisions and variable
   shifts, pointers that are spilled, and many loop-carried values that
   rotate (block parameters moved between spill slots). Run with the
   default order and with FRCC_DISABLE_PASSES=r11-order (r11 first in the
   pool: a stress test); both must print what gcc prints. */
#include <stdint.h>
#include <stdio.h>

#define NI __attribute__((noinline))

typedef uint64_t u64;
typedef int64_t i64;

static const u64 seed[8] = {0x0123456789abcdefull, 0xfedcba9876543210ull, 0x9e3779b97f4a7c15ull, 0x5851f42d4c957f2dull,
                            0x2545f4914f6cdd1dull, 0xd6e8feb86659fd93ull, 0xa0761d6478bd642full, 0xe7037ed1a0b428dbull};

/* A switch (a jump table: its index goes through r11) with eight values
   that live across it. */
NI u64 sw(const u64 *p, int n) {
    u64 a = p[0], b = p[1], c = p[2], d = p[3], e = p[4], f = p[5], g = p[6], h = p[7];
    u64 acc = 0;
    for (int i = 0; i < n; i++) {
        switch ((unsigned)(i * 7 + (int)(a & 3)) % 9u) {
        case 0: a += b ^ c; break;
        case 1: b = (b << 3) | (c >> 61); break;
        case 2: c ^= d * 0x9e3779b97f4a7c15ull; break;
        case 3: d += e + f; break;
        case 4: e = ~e + g; break;
        case 5: f ^= h >> 7; break;
        case 6: g += a * 3; break;
        case 7: h = h * 5 + 0x123456789abcdefull; break;
        default: acc ^= a + b + c + d; break;
        }
        acc += a ^ b ^ c ^ d ^ e ^ f ^ g ^ h;
    }
    return acc;
}

/* Indirect calls (the callee through r11) with the arguments computed from
   many values just before. */
typedef u64 (*fn2)(u64, u64);
NI u64 f_add(u64 x, u64 y) { return x + y; }
NI u64 f_mix(u64 x, u64 y) { return x * 31 + (y >> 3); }
NI u64 indirect(fn2 *fs, const u64 *p, int n) {
    u64 acc = 1;
    for (int i = 0; i < n; i++) {
        u64 a = p[i & 7], b = p[(i + 1) & 7], c = p[(i + 2) & 7] ^ acc, d = a * b + c;
        u64 e = d ^ (a >> 3), f = e + (b << 2), g = f - c, h = g * 0x5851f42d4c957f2dull;
        fn2 fp = fs[(h >> 60) & 1];
        acc = fp(acc ^ h, a + b + c + d + e + f + g);
    }
    return acc;
}

/* A tail call through a pointer. */
NI u64 tail(fn2 fp, u64 x, u64 y) {
    u64 a = x * 3, b = y ^ x, c = a + b, d = c * 0xff51afd7ed558ccdull;
    return fp(a ^ d, b + c);
}

/* Ten arguments: four go on the stack. */
NI u64 many(u64 a, u64 b, u64 c, u64 d, u64 e, u64 f, u64 g, u64 h, u64 i, u64 j) {
    return a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g + 8 * h + 9 * i + 10 * j;
}
NI u64 stackargs(const u64 *p, int n) {
    u64 acc = 0;
    for (int k = 0; k < n; k++) {
        u64 a = p[k & 7] + (u64)k, b = a * 3, c = b ^ p[(k + 3) & 7], d = c + a, e = d * 7;
        u64 f = e ^ b, g = f + c, h = g - d, i = h ^ e, j = i + f;
        acc += many(a, b, c, d, e, f, g, h, i, j);
    }
    return acc;
}

/* Conversions: unsigned 64-bit to double and back, float, signed. */
NI double conv(const u64 *p, int n) {
    double s = 0;
    u64 a = p[0], b = p[1], c = p[2], d = p[3], e = p[4], f = p[5], g = p[6], h = p[7];
    for (int i = 0; i < n; i++) {
        double x = (double)(a ^ ((u64)i << 60));
        u64 y = (u64)(x * 0.25);
        a += y ^ b;
        b ^= c + d;
        c += e >> 3;
        d ^= f;
        e += g * 3;
        f ^= h;
        g += a;
        h ^= (u64)(float)(b & 0xffffff);
        s += x / 1e18 + (double)(i64)(c & 0xffff);
    }
    return s + (double)((a ^ b ^ c ^ d ^ e ^ f ^ g ^ h) >> 11);
}

/* Selects, and compares and stores of 64-bit constants (through r11). */
NI u64 sel(u64 *out, const u64 *p, int n) {
    u64 a = p[0], b = p[1], c = p[2], d = p[3], e = p[4], f = p[5], g = p[6], h = p[7];
    for (int i = 0; i < n; i++) {
        u64 m = a > 0x8000000000000000ull ? b : c;
        d = (e & 0xff) == 0x1d ? d + 1 : d ^ m;
        e = e < 0x7fffffffffffull ? e * 9 : e - 0x123456789abull;
        f += m > d ? 0xdeadbeefcafebabeull : 0x0badf00dull;
        g ^= f;
        h += g > h ? a : b;
        a = (a << 1) ^ (a >> 63) ^ h;
        b += c;
        c ^= d;
        out[i & 3] = 0xfedcba9876543210ull;
        out[(i + 1) & 3] ^= m;
    }
    return a ^ b ^ c ^ d ^ e ^ f ^ g ^ h ^ out[0] ^ out[1] ^ out[2] ^ out[3];
}

/* Atomics (rax and rdx fixed, the address maybe in r11). */
NI u64 atom(u64 *cell, const u64 *p, int n) {
    u64 a = p[0], b = p[1], c = p[2], d = p[3], e = p[4], f = p[5], g = p[6], h = p[7];
    u64 acc = 0;
    for (int i = 0; i < n; i++) {
        acc += __atomic_fetch_add(&cell[0], a, __ATOMIC_SEQ_CST);
        acc ^= __atomic_exchange_n(&cell[1], b + acc, __ATOMIC_SEQ_CST);
        u64 want = cell[2];
        __atomic_compare_exchange_n(&cell[2], &want, want ^ c, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST);
        acc += __atomic_fetch_or(&cell[3], d >> (i & 31), __ATOMIC_SEQ_CST);
        acc ^= __atomic_fetch_and(&cell[4], e | f, __ATOMIC_SEQ_CST);
        __atomic_store_n(&cell[5], g + h + acc, __ATOMIC_SEQ_CST);
        a += h;
        b ^= a;
        c += b;
        d ^= c;
        e += d;
        f ^= e;
        g += f;
        h ^= g;
    }
    return acc ^ a ^ b ^ c ^ d ^ e ^ f ^ g ^ h;
}

/* Struct copies (inline: through a scratch register). */
struct big {
    u64 v[6];
};
NI u64 copies(struct big *dst, const struct big *src, const u64 *p, int n) {
    u64 a = p[0], b = p[1], c = p[2], d = p[3], e = p[4], f = p[5], g = p[6], h = p[7];
    for (int i = 0; i < n; i++) {
        struct big t = src[i & 3];
        t.v[0] += a;
        t.v[5] ^= b;
        dst[(i + 1) & 3] = t;
        a += c ^ t.v[1];
        b ^= d + t.v[2];
        c += e;
        d ^= f;
        e += g;
        f ^= h;
        g += a;
        h ^= b;
    }
    u64 s = a ^ b ^ c ^ d ^ e ^ f ^ g ^ h;
    for (int k = 0; k < 4; k++)
        for (int j = 0; j < 6; j++) s += dst[k].v[j] * (u64)(k * 6 + j + 1);
    return s;
}

/* Inline asm that clobbers r11, and one that names it as an operand. */
NI u64 asmclob(const u64 *p, int n) {
    u64 a = p[0], b = p[1], c = p[2], d = p[3], e = p[4], f = p[5], g = p[6], h = p[7];
    for (int i = 0; i < n; i++) {
        u64 t = a ^ b;
        __asm__ volatile("movq $-1, %%r11" ::: "r11");
        u64 u = c + t;
        __asm__ volatile("xorq %%r11, %%r11" ::: "r11", "cc");
        register u64 w __asm__("r11") = u ^ d;
        __asm__("addq $3, %0" : "+r"(w));
        a += w;
        b ^= u;
        c += e;
        d ^= f;
        e += g;
        f ^= h;
        g += a;
        h ^= b;
    }
    return a ^ b ^ c ^ d ^ e ^ f ^ g ^ h;
}

/* Divisions and variable shifts (rax, rdx, rcx fixed). */
NI u64 divshift(const u64 *p, int n) {
    u64 a = p[0], b = p[1], c = p[2], d = p[3], e = p[4], f = p[5], g = p[6], h = p[7];
    for (int i = 0; i < n; i++) {
        u64 q = a / ((b & 0xffff) | 1);
        i64 r = (i64)c % (i64)((d & 0xfff) | 1);
        a = (a << (e & 63)) ^ (q >> (f & 31));
        b += (u64)r;
        c ^= b >> (g & 7);
        d += h / ((e & 0xff) | 1);
        e ^= q;
        f += (u64)r * 3;
        g ^= a;
        h += c;
    }
    return a ^ b ^ c ^ d ^ e ^ f ^ g ^ h;
}

/* Many pointers live: some are spilled, their addresses go through r11. */
NI u64 pointers(u64 *p0, u64 *p1, u64 *p2, u64 *p3, u64 *p4, u64 *p5, int n) {
    u64 a = 1, b = 2, c = 3, d = 4, e = 5, f = 6, g = 7, h = 8;
    for (int i = 0; i < n; i++) {
        int k = i & 3;
        a += p0[k] ^ b;
        b ^= p1[k] + c;
        c += p2[k] ^ d;
        d ^= p3[k] + e;
        e += p4[k] ^ f;
        f ^= p5[k] + g;
        p0[k] = g ^ h;
        p3[(k + 1) & 3] = a + f;
        g += a;
        h ^= c;
    }
    return a ^ b ^ c ^ d ^ e ^ f ^ g ^ h ^ p0[0] ^ p3[1];
}

/* Sixteen loop-carried values that rotate every iteration: more than the
   registers, so some block parameters move between spill slots. */
NI u64 rotate(const u64 *p, int n) {
    u64 v0 = p[0], v1 = p[1], v2 = p[2], v3 = p[3], v4 = p[4], v5 = p[5], v6 = p[6], v7 = p[7];
    u64 v8 = ~p[0], v9 = ~p[1], v10 = ~p[2], v11 = ~p[3], v12 = ~p[4], v13 = ~p[5], v14 = ~p[6], v15 = ~p[7];
    for (int i = 0; i < n; i++) {
        u64 t = v0 + (v15 ^ v7) + (u64)i;
        v0 = v1;
        v1 = v2;
        v2 = v3 ^ t;
        v3 = v4;
        v4 = v5;
        v5 = v6 + t;
        v6 = v7;
        v7 = v8;
        v8 = v9 ^ (t >> 7);
        v9 = v10;
        v10 = v11;
        v11 = v12 + (t << 5);
        v12 = v13;
        v13 = v14;
        v14 = v15;
        v15 = t;
    }
    return v0 ^ v1 ^ v2 ^ v3 ^ v4 ^ v5 ^ v6 ^ v7 ^ (v8 + v9 + v10 + v11 + v12 + v13 + v14 + v15) * 3;
}

int main(void) {
    u64 p[8];
    for (int i = 0; i < 8; i++) p[i] = seed[i];
    printf("sw %llx\n", (unsigned long long)sw(p, 100));
    fn2 fs[2] = {f_add, f_mix};
    printf("indirect %llx\n", (unsigned long long)indirect(fs, p, 50));
    printf("tail %llx %llx\n", (unsigned long long)tail(f_add, 5, 7), (unsigned long long)tail(f_mix, p[0], p[1]));
    printf("stackargs %llx\n", (unsigned long long)stackargs(p, 40));
    printf("conv %.17g\n", conv(p, 30));
    u64 out[4] = {1, 2, 3, 4};
    printf("sel %llx\n", (unsigned long long)sel(out, p, 60));
    u64 cell[6] = {1, 2, 3, 4, 0xffffffffffffffffull, 6};
    u64 at = atom(cell, p, 25);
    printf("atom %llx %llx %llx %llx %llx %llx %llx\n", (unsigned long long)at, (unsigned long long)cell[0], (unsigned long long)cell[1], (unsigned long long)cell[2], (unsigned long long)cell[3], (unsigned long long)cell[4], (unsigned long long)cell[5]);
    struct big src[4], dst[4];
    for (int k = 0; k < 4; k++)
        for (int j = 0; j < 6; j++) {
            src[k].v[j] = seed[(k + j) & 7] ^ (u64)(k * 10 + j);
            dst[k].v[j] = 0;
        }
    printf("copies %llx\n", (unsigned long long)copies(dst, src, p, 20));
    printf("asm %llx\n", (unsigned long long)asmclob(p, 30));
    printf("divshift %llx\n", (unsigned long long)divshift(p, 40));
    u64 q[6][4];
    for (int k = 0; k < 6; k++)
        for (int j = 0; j < 4; j++) q[k][j] = seed[(k * 4 + j) & 7] + (u64)(k + j);
    printf("pointers %llx\n", (unsigned long long)pointers(q[0], q[1], q[2], q[3], q[4], q[5], 33));
    printf("rotate %llx\n", (unsigned long long)rotate(p, 77));
    return 0;
}

// OUT: sw f9851319005b7f49
// OUT: indirect 2fea2a43aded118d
// OUT: tail f46cad56c2ae59a5 ef6bbdb132547dc8
// OUT: stackargs 6bdbe42bc4a50176
// OUT: conv 6353640396039032
// OUT: sel b20a9bbcef6239af
// OUT: atom 43e937e0910b27ab e39ff78a96033e31 4a8799ac467644e5 7c49de1938fa06f8 7fffffffffffffff 100 703f6cbd06d1f693
// OUT: copies 980cadd928a2f1ff
// OUT: asm ce65824e465e6c79
// OUT: divshift 91ca518a01fad9f9
// OUT: pointers b02dccc4c16f58f6
// OUT: rotate 533fcc358727a8c1

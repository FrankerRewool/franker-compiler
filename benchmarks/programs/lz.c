/* Compression and decompression: an LZ77 compressor with hash chains and
   lazy matching (the structure of deflate's inner loops: a rolling hash,
   chain walks, byte-wise match extension), its decompressor (overlapping
   copies), and a table-driven CRC-32 over the input and the output. The
   input is generated text with repetitions at many distances. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define N (3 << 20)
#define WBITS 15
#define WSIZE (1u << WBITS)
#define WMASK (WSIZE - 1)
#define HBITS 15
#define HSIZE (1u << HBITS)
#define MIN_MATCH 3
#define MAX_MATCH 257
#define CHAIN 64

static unsigned crc_table[256];

static void crc_init(void) {
    for (unsigned n = 0; n < 256; n++) {
        unsigned c = n;
        for (int k = 0; k < 8; k++) c = c & 1 ? 0xedb88320u ^ (c >> 1) : c >> 1;
        crc_table[n] = c;
    }
}

static unsigned crc32(unsigned crc, const unsigned char *p, size_t n) {
    crc = ~crc;
    while (n--) crc = crc_table[(crc ^ *p++) & 0xff] ^ (crc >> 8);
    return ~crc;
}

static unsigned head[HSIZE];
static unsigned prev[WSIZE];

/* Longest match for position `pos` among the chain starting at `cur`. */
static unsigned longest(const unsigned char *in, unsigned pos, unsigned avail, unsigned cur, unsigned *dist) {
    unsigned best = MIN_MATCH - 1, chain = CHAIN;
    unsigned limit = pos > WSIZE ? pos - WSIZE : 0;
    unsigned maxlen = avail < MAX_MATCH ? avail : MAX_MATCH;
    while (cur > limit && chain--) {
        const unsigned char *a = in + pos, *b = in + cur;
        if (b[best] == a[best] && b[0] == a[0] && b[1] == a[1]) {
            unsigned len = 2;
            while (len < maxlen && a[len] == b[len]) len++;
            if (len > best) {
                best = len;
                *dist = pos - cur;
                if (len >= maxlen) break;
            }
        }
        cur = prev[cur & WMASK];
    }
    return best;
}

/* Tokens: a literal byte as (0, byte); a match as (len, dist16). */
static size_t compress(const unsigned char *in, size_t n, unsigned char *out) {
    size_t o = 0;
    unsigned h = 0;
    memset(head, 0, sizeof head);
    unsigned pos = 1;
    out[o++] = 0;
    out[o++] = in[0];
    for (unsigned i = 0; i + 2 < n && i < 2; i++) h = ((h << 5) ^ in[i]) & (HSIZE - 1);
    unsigned prev_len = 0, prev_dist = 0, have_prev = 0;
    while (pos + MIN_MATCH <= n) {
        h = ((h << 5) ^ in[pos + 2]) & (HSIZE - 1);
        unsigned cur = head[h];
        prev[pos & WMASK] = cur;
        head[h] = pos;
        unsigned dist = 0, len = 0;
        if (cur && cur < pos) len = longest(in, pos, (unsigned)(n - pos), cur, &dist);
        if (have_prev && prev_len >= MIN_MATCH && prev_len >= len) {
            out[o++] = (unsigned char)(prev_len - MIN_MATCH + 1);
            out[o++] = (unsigned char)prev_dist;
            out[o++] = (unsigned char)(prev_dist >> 8);
            unsigned end = pos - 1 + prev_len;
            for (pos++; pos < end && pos + MIN_MATCH <= n; pos++) {
                h = ((h << 5) ^ in[pos + 2]) & (HSIZE - 1);
                prev[pos & WMASK] = head[h];
                head[h] = pos;
            }
            pos = end;
            have_prev = 0;
            continue;
        }
        if (have_prev) {
            out[o++] = 0;
            out[o++] = in[pos - 1];
        }
        prev_len = len, prev_dist = dist, have_prev = 1;
        pos++;
    }
    if (have_prev) {
        out[o++] = 0;
        out[o++] = in[pos - 1];
    }
    while (pos < n) {
        out[o++] = 0;
        out[o++] = in[pos++];
    }
    return o;
}

static size_t decompress(const unsigned char *in, size_t n, unsigned char *out) {
    size_t i = 0, o = 0;
    while (i < n) {
        unsigned t = in[i++];
        if (t == 0) {
            out[o++] = in[i++];
        } else {
            unsigned len = t + MIN_MATCH - 1;
            unsigned dist = in[i] | (unsigned)in[i + 1] << 8;
            i += 2;
            const unsigned char *s = out + o - dist;
            unsigned char *d = out + o;
            for (unsigned k = 0; k < len; k++) d[k] = s[k];
            o += len;
        }
    }
    return o;
}

int main(void) {
    static const char *words[] = {"the ", "compiler ", "loop ", "register ", "vector ", "of ", "and ", "a ", "memory ",
                                  "branch ", "function ", "pointer ", "\n", "data ", "inline ", "x86 "};
    unsigned char *in = malloc(N), *z = malloc(N * 2), *back = malloc(N);
    unsigned seed = 12345;
    size_t n = 0;
    while (n + 16 < N) {
        seed = seed * 1103515245u + 12345u;
        const char *w = words[(seed >> 16) & 15];
        size_t l = strlen(w);
        if ((seed >> 8) % 7 == 0) {
            /* an occasional random byte breaks the matches */
            in[n++] = (unsigned char)(seed >> 24);
        }
        memcpy(in + n, w, l);
        n += l;
    }
    crc_init();
    size_t zn = 0, bn = 0;
    unsigned c = 0;
    for (int rep = 0; rep < 2; rep++) {
        zn = compress(in, n, z);
        bn = decompress(z, zn, back);
        c = crc32(c, z, zn);
        c = crc32(c, back, bn);
    }
    printf("%zu -> %zu, round trip %s, crc %08x\n", n, zn, bn == n && memcmp(in, back, n) == 0 ? "ok" : "BAD", c);
    free(in);
    free(z);
    free(back);
    return 0;
}

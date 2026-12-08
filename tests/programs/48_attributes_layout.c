// GNU attributes for layout (docs/COMPAT_AUDIT.md §20, step G3):
// `packed` and `aligned` on records, members, objects and the typedef of
// an anonymous struct, `_Alignas`, `#pragma pack`; packed members and
// bit-fields read and written at run time (misaligned, through access
// windows), static data, over-aligned stack objects, and glibc's own
// `struct epoll_event` (packed) and `__pthread_unwind_buf_t` (aligned),
// which frcc now lays out as gcc does. Expected output: gcc 13 -std=c11.
// OUT: sizes 5 1 8 2 4 6 8 4 16 16 16 8 6 2 16 16 | 14 2 9 1 28 4 12 | 8 2 10 4 4 1
// OUT: packed 1 305419896 -2 | 5 2 30541989 | 7 5
// OUT: bits 7 -1 357913941 9 | 255 -86 | -1 -171 -1 | 3 -3
// OUT: static 66 -2 287454020 1 -5 | 7 -1 3 9
// OUT: aligned 0 0 0 0 0 | 32 64 16 16
// OUT: glibc 12 4 104 16
#include <pthread.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/epoll.h>

struct __attribute__((packed)) P1 { char c; int i; };
struct P3 { char c; int i __attribute__((packed)); short s; };
union __attribute__((packed)) U1 { char c; int i; };
struct A4 { char c; int i __attribute__((packed, aligned(2))); };
struct __attribute__((packed, aligned(4))) P4 { char c; int i; };
struct A1 { char c; } __attribute__((aligned(16)));
struct X2 { char c; _Alignas(8) int i; };
struct A2 { char c; int i __attribute__((aligned(8))); };
#pragma pack(push, 2)
struct PP1 { char c; int i; double d; };
struct R1 { char c; int a : 3; int b : 30; char d; };
#pragma pack(pop)
#pragma pack(1)
struct PP2 { char c; long l; };
#pragma pack()
#pragma pack(push, 4)
struct PP4 { char c; double d; struct A1 a; };
#pragma pack(pop)
struct __attribute__((packed)) R6 { char c; short a : 9; short b : 9; };
struct __attribute__((packed)) Q5 { char c; long l : 60; };
struct __attribute__((packed)) S8 { unsigned char tag; unsigned u : 2; int s : 3; };

static struct P1 sp1 = { 'B', -2 };
static struct R1 sr1 = { 1, -1, 0x11223344, 3 };
static struct S8 ss8 = { 7, 3, -1 };
static struct P1 table[3] = { { 1, 10 }, { 2, 20 }, { 3, 30 } };
static int galigned __attribute__((aligned(32))) = 3;
static _Alignas(64) char gbuf[3];

static int deref(const int *p) {
    int v;
    memcpy(&v, p, sizeof v);
    return v;
}

int main(void) {
    printf("sizes %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu %zu | %zu %zu %zu %zu %zu %zu %zu | %zu %zu %zu %zu %zu %zu\n",
           sizeof(struct P1), _Alignof(struct P1), sizeof(struct P3), _Alignof(struct P3), sizeof(union U1), sizeof(struct A4),
           sizeof(struct P4), _Alignof(struct P4), sizeof(struct A1), _Alignof(struct A1), sizeof(struct X2), _Alignof(struct X2),
           offsetof(struct P3, s), offsetof(struct A4, i), sizeof(struct A2), offsetof(struct X2, i) * 2,
           sizeof(struct PP1), _Alignof(struct PP1), sizeof(struct PP2), _Alignof(struct PP2), sizeof(struct PP4), _Alignof(struct PP4),
           offsetof(struct PP4, a), sizeof(struct R1), _Alignof(struct R1), sizeof(struct Q5) + 1, _Alignof(struct R1) * 2, sizeof(struct R6),
           _Alignof(struct R6));

    struct P1 p = { 1, 0x12345678 };
    struct P1 arr[2];
    arr[0] = p;
    arr[1].c = 2;
    arr[1].i = -2;
    struct P3 p3 = { 'x', 0, 0 };
    p3.i = 30541989;
    p3.i += 0;
    p3.s = 7;
    int *ip = (int *)((char *)&p + 1);
    printf("packed %d %d %d | %zu %d %d | %d %d\n", arr[0].c, deref(ip), arr[1].i, sizeof arr / 2, arr[1].c, p3.i, p3.s,
           (int)((char *)&arr[1] - (char *)&arr[0]));

    struct R1 r = { 0 };
    r.a = -1;
    r.b = 0x55555555;
    r.d = 9;
    struct R6 r6 = { 0 };
    r6.a = 0x1ff;
    r6.b = 0x155;
    r6.c = (char)0xaa;
    struct S8 s8 = { 0 };
    s8.u = 2;
    s8.s = -3;
    s8.u += 1;
    struct Q5 q5 = { 1, 0 };
    q5.l = 0xfffffffffffffff;
    q5.l -= 1;
    printf("bits %d %d %d %d | %d %d | %d %d %d | %d %d\n", r.a & 7, r.a, r.b, r.d, (unsigned char)r6.a, r6.c, r6.a, r6.b,
           (int)(q5.l >> 59), s8.u, s8.s);

    printf("static %d %d %d %d %d | %d %d %d %d\n", sp1.c, sp1.i, sr1.b, sr1.c, ss8.s * 5, ss8.tag, sr1.a, ss8.u, table[2].i / 3 - 1);

    __attribute__((aligned(32))) int local = 1;
    _Alignas(64) char lbuf[5] = { 0 };
    struct A1 a1[2];
    printf("aligned %d %d %d %d %d | %zu %zu %zu %zu\n", (int)((uintptr_t)&local % 32), (int)((uintptr_t)lbuf % 64),
           (int)((uintptr_t)&galigned % 32), (int)((uintptr_t)gbuf % 64), (int)((uintptr_t)&a1[1] % 16), __alignof__(local),
           __alignof__(gbuf), sizeof a1 / 2, _Alignof(struct A1) + local - lbuf[0] - galigned + 2);

    printf("glibc %zu %zu %zu %zu\n", sizeof(struct epoll_event), offsetof(struct epoll_event, data), sizeof(__pthread_unwind_buf_t),
           _Alignof(__pthread_unwind_buf_t));
    return 0;
}

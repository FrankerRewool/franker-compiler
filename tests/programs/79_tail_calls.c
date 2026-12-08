/* Phase 5, S2 of docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md: calls in
   tail position. franker-native ends a function with `jmp callee` when the
   call's result is returned unchanged (or both are `void`), every argument
   is in a register, no address of the caller's stack escapes, and the
   function has no `alloca`, no `va_start` and no `setjmp`. Each case
   below is either one (a wrapper of every return class, an indirect call,
   a variadic callee, a tail-recursive loop deep enough to need it at -O2,
   callee-saved registers restored before the jump) or must not become one
   (a local whose address is passed or kept, a stack argument, a result
   converted to another type, a function with `alloca` or `setjmp`), and
   every result is printed. The output is checked against gcc. */
#include <setjmp.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>

#define NI __attribute__((noinline))

struct pair { long a, b; };
struct dpair { double x, y; };
struct big { long v[5]; };

NI int add1(int x) { return x + 1; }
NI int wrapper(int x) { return add1(x + 1); }

NI long lcallee(long a, long b, long c) { return a * 3 + b * 5 + c; }
NI long lwrap(long a, long b, long c) { return lcallee(c, a, b); }

NI signed char sccallee(int x) { return (signed char)(x * 7); }
NI signed char scwrap(int x) { return sccallee(x + 100); }
NI unsigned short uscallee(int x) { return (unsigned short)(x * 9001); }
NI unsigned short uswrap(int x) { return uscallee(x); }
NI _Bool bcallee(int x) { return x > 10; }
NI _Bool bwrap(int x) { return bcallee(x * 2); }

NI double dcallee(double x, int k) { return x * k + 0.5; }
NI double dwrap(double x) { return dcallee(x * 2.0, 3); }
NI float fcallee(float x) { return x / 4.0f; }
NI float fwrap(float x, float y) { return fcallee(x + y); }

NI struct pair pcallee(long x) { struct pair p = { x, -x * 2 }; return p; }
NI struct pair pwrap(long x) { return pcallee(x + 5); }
NI struct dpair dpcallee(double x) { struct dpair p = { x, x * x }; return p; }
NI struct dpair dpwrap(double x) { return dpcallee(x - 1.0); }
NI struct big bcallee5(long x) { struct big b; for (int i = 0; i < 5; i++) b.v[i] = x + i; return b; }
NI struct big bigwrap(long x) { return bcallee5(x * 10); }

static long vsink;
NI void vcallee(long x) { vsink += x; }
NI void vwrap(long x) { vcallee(x * 2); }
NI void vwrap_drop(int x) { add1(x); } /* void caller, result dropped */

NI long sum_va(int n, ...)
{
    va_list ap;
    long s = 0;
    va_start(ap, n);
    for (int i = 0; i < n; i++)
        s += va_arg(ap, long);
    va_end(ap);
    return s;
}
NI long vawrap(long a, long b) { return sum_va(3, a, b, a + b); }
NI double dsum_va(int n, ...)
{
    va_list ap;
    double s = 0;
    va_start(ap, n);
    for (int i = 0; i < n; i++)
        s += va_arg(ap, double);
    va_end(ap);
    return s;
}
NI double dvawrap(double a) { return dsum_va(2, a, a * 3.0); }

/* Seven and eight arguments: the seventh is on the stack (no tail call). */
NI long seven(long a, long b, long c, long d, long e, long f, long g) { return a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g; }
NI long sevenwrap(long x) { return seven(x, x + 1, x + 2, x + 3, x + 4, x + 5, x + 6); }
NI long six(long a, long b, long c, long d, long e, long f) { return a - b + c - d + e - f; }
NI long sixwrap(long x, long y) { return six(y, x, y * 2, x * 2, y * 3, x * 3); }
NI double nine_d(double a, double b, double c, double d, double e, double f, double g, double h, double i) { return a + b + c + d + e + f + g + h + 2 * i; }
NI double nine_dwrap(double x) { return nine_d(x, x, x, x, x, x, x, x, x); }

/* Conversions of the result: not a tail call. */
NI int icallee(int x) { return x - 1000; }
NI long widen(int x) { return icallee(x); }           /* sign extension */
NI unsigned long uwiden(int x) { return (unsigned)icallee(x); }
NI short narrow(int x) { return icallee(x * 1000); }  /* truncation */
NI double todouble(int x) { return icallee(x); }

/* Addresses of locals: not a tail call. Each callee first overwrites the
   stack below it, where a popped caller frame would be. */
#define CLOBBER volatile int pad[32]; for (int i_ = 0; i_ < 32; i_++) pad[i_] = -1
NI int deref_plus(const int *p) { CLOBBER; return *p + 2 + pad[5]; }
NI int esc_direct(int x) { int l = x * 3; return deref_plus(&l); }
static int *kept;
NI void keep(int *p) { kept = p; }
NI int read_kept(void) { CLOBBER; return *kept + 1 + pad[7]; }
NI int esc_kept(int x) { int l = x + 7; keep(&l); return read_kept(); }
NI int sum_arr(const int *a, int n) { CLOBBER; int s = 1 + pad[9]; for (int i = 0; i < n; i++) s += a[i]; return s; }
NI int esc_array(int x) { int a[6]; for (int i = 0; i < 6; i++) a[i] = x * i; return sum_arr(a, 6); }
struct holder { int *p; };
NI int read_holder(struct holder h) { CLOBBER; return *h.p * 2 + 1 + pad[2]; }
NI int esc_struct(int x) { int l = x; struct holder h = { &l }; return read_holder(h); }

/* Callee-saved registers live across earlier calls, restored before the
   jump. */
NI long mix(long a, long b) { return a * 31 + b; }
NI long many(long a, long b, long c)
{
    long x = mix(a, b);
    long y = mix(b, c);
    long z = mix(c, a);
    long w = mix(x, y);
    return mix(w + z, x - y);
}

/* Indirect calls. */
static int (*fp)(int) = add1;
NI int indwrap(int x) { return fp(x * 2); }
typedef long (*lfn)(long, long, long);
NI long indwrap3(lfn f, long a) { return f(a, a + 1, a + 2); }

/* Tail recursion and mutual recursion. */
NI long sum_to(long n, long acc) { if (n == 0) return acc; return sum_to(n - 1, acc + n); }
NI int is_odd(unsigned n);
NI int is_even(unsigned n) { if (n == 0) return 1; return is_odd(n - 1); }
NI int is_odd(unsigned n) { if (n == 0) return 0; return is_even(n - 1); }

/* Early returns and a tail call on one path. */
NI int pick(int x)
{
    if (x < 0)
        return -1;
    if (x == 0)
        return 0;
    if (x > 1000)
        return add1(x);
    return x * 2;
}

/* `alloca` and `setjmp`: no tail call. */
NI int alloca_tail(int n)
{
    int *a = __builtin_alloca(sizeof(int) * (unsigned)n);
    for (int i = 0; i < n; i++)
        a[i] = i;
    return deref_plus(&a[n - 1]) + add1(n);
}
static jmp_buf jb;
NI int jumper(int x) { if (x > 3) longjmp(jb, x); return x; }
NI int setjmp_tail(int x)
{
    int r = setjmp(jb);
    if (r)
        return r * 100;
    return jumper(x);
}

/* A callee that gets the caller's caller's stack argument through a
   register only after the caller loaded it: the caller has stack
   parameters itself, the callee has none. */
NI long seven_to_two(long a, long b, long c, long d, long e, long f, long g) { return lcallee(g, a, f); }

int main(void)
{
    printf("wrapper %d %d\n", wrapper(5), wrapper(-2));
    printf("lwrap %ld\n", lwrap(1, 2, 3));
    printf("sc %d %d us %u %u bool %d %d\n", scwrap(30), scwrap(-300), uswrap(12345), uswrap(-1), bwrap(3), bwrap(6));
    printf("d %.3f f %.3f\n", dwrap(1.25), fwrap(1.5f, 2.5f));
    struct pair p = pwrap(9);
    struct dpair dp = dpwrap(4.0);
    struct big b = bigwrap(3);
    printf("pair %ld %ld dpair %.1f %.1f big %ld %ld %ld %ld %ld\n", p.a, p.b, dp.x, dp.y, b.v[0], b.v[1], b.v[2], b.v[3], b.v[4]);
    vwrap(21);
    vwrap_drop(5);
    printf("void %ld\n", vsink);
    printf("va %ld %.2f\n", vawrap(10, 32), dvawrap(1.5));
    printf("seven %ld six %ld nine %.1f s2 %ld\n", sevenwrap(1), sixwrap(4, 9), nine_dwrap(0.5), seven_to_two(1, 2, 3, 4, 5, 6, 7));
    printf("conv %ld %lu %d %.1f\n", widen(5), uwiden(5), narrow(77), todouble(1));
    printf("esc %d %d %d %d\n", esc_direct(4), esc_kept(5), esc_array(3), esc_struct(11));
    printf("many %ld\n", many(1, 2, 3));
    printf("ind %d %ld\n", indwrap(20), indwrap3(lcallee, 4));
    printf("sum_to %ld even %d %d\n", sum_to(10000, 0), is_even(1000), is_even(777));
    printf("pick %d %d %d %d\n", pick(-5), pick(0), pick(5000), pick(7));
    printf("alloca %d setjmp %d %d\n", alloca_tail(8), setjmp_tail(2), setjmp_tail(9));
    return 0;
}

// OUT: wrapper 7 0
// OUT: lwrap 16
// OUT: sc -114 -120 us 33825 56535 bool 0 1
// OUT: d 8.000 f 1.000
// OUT: pair 14 -28 dpair 3.0 9.0 big 30 31 32 33 34
// OUT: void 42
// OUT: va 84 6.00
// OUT: seven 140 six 30 nine 5.0 s2 32
// OUT: conv -995 4294966301 10464 -999.0
// OUT: esc 13 12 45 22
// OUT: many 36610
// OUT: ind 41 43
// OUT: sum_to 50005000 even 1 0
// OUT: pick -1 0 5001 14
// OUT: alloca 17 setjmp 2 900

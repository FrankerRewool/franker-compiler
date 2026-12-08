// OUT: reg 3.142 7 2.500000e+10 x
// OUT: 0.5|1e-09|42|0.333333
// OUT: six 1 2 3 4 9.5
// OUT: stack 1 2 3 4 5 6 7 8.25 -9.50
// OUT: doubles 1 2 3 4 5 6 7 8 9 10 11
// OUT: both 1 2 3 4 5 6 7 8 0.5 1.5 2.5 3.5 4.5 5.5 6.5 7.5 8.5
// OUT: ptr 1.50 -2.25 3
// OUT: float 0.125000 0.5
// Floating-point arguments to the C library's variadic functions: the callee
// reads %al (SysV), which the Cranelift backend sets through a thunk.
#include <stdio.h>
#include <string.h>

typedef int (*printf_fn)(const char *, ...);

int main(void) {
    char buf[200];
    /* The callee's address in a free integer register. */
    printf("reg %.3f %d %e %s\n", 3.14159, 7, 2.5e10, "x");
    snprintf(buf, sizeof buf, "%g|%g|%d|%g", 0.5, 1e-9, 42, 1.0 / 3);
    puts(buf);
    /* Six integer arguments: the address goes on the stack. */
    fprintf(stdout, "six %d %d %d %d %.1f\n", 1, 2, 3, 4, 9.5);
    printf("stack %d %d %d %d %d %d %d %.2f %.2f\n", 1, 2, 3, 4, 5, 6, 7, 8.25, -9.5);
    /* More than eight doubles: some are passed on the stack. */
    printf("doubles %.0f %.0f %.0f %.0f %.0f %.0f %.0f %.0f %.0f %.0f %d\n", 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11);
    printf("both %d %d %d %d %d %d %d %d %.1f %.1f %.1f %.1f %.1f %.1f %.1f %.1f %.1f\n", 1, 2, 3, 4, 5, 6, 7, 8, 0.5, 1.5, 2.5, 3.5, 4.5, 5.5, 6.5, 7.5, 8.5);
    /* Through a function pointer. */
    printf_fn p = printf;
    p("ptr %.2f %.2f %d\n", 1.5, -2.25, 3);
    float f = 0.125f;
    p("float %f %.1f\n", f, (double)f * 4);
    return (int)strlen(buf) - 21;
}

// GNU symbol attributes (docs/COMPAT_AUDIT.md §22-23, step G4) in one
// program: a weak definition and weak references (an undefined weak
// function and object have the address 0 and are not folded to non-null),
// a weak definition used by its own unit, aliases of a function and of an
// object (also a weak one), a table in a section of its own walked with the
// linker's `__start_`/`__stop_` symbols, and constructors and destructors
// with and without priorities (priorities run first, destructors in the
// reverse order). The two-unit cases (a weak definition overridden from
// another file) are in crates/frc-driver/tests/symbols.rs. Expected output:
// gcc 13 (also checked against it by the e2e harness where gcc exists).
// OUT: ctor 101
// OUT: ctor 200
// OUT: ctor default
// OUT: over 1
// OUT: absent -1 0
// OUT: wvar 10
// OUT: alias 42 2 14
// OUT: same addr 1
// OUT: table 321 count 3
// OUT: main
// OUT: dtor default
// OUT: dtor 300
// OUT: dtor 150
#include <stdio.h>

int over(void) __attribute__((weak));
int over(void) { return 1; }
extern int absent(void) __attribute__((weak));
extern int absent_var __attribute__((weak));
int wvar __attribute__((weak)) = 10;

int real_fn(int x) { return x + 1; }
int alias_fn(int) __attribute__((alias("real_fn")));
int weak_alias_fn(int) __attribute__((weak, alias("real_fn")));
int real_var = 7;
extern int alias_var __attribute__((alias("real_var")));

static int t1 __attribute__((section("mytab"), used)) = 1;
static int t2 __attribute__((section("mytab"), used)) = 20;
static int t3 __attribute__((section("mytab"), used)) = 300;
extern int __start_mytab[], __stop_mytab[];

static void c_def(void) __attribute__((constructor));
static void c_def(void) { printf("ctor default\n"); }
static void c_200(void) __attribute__((constructor(200)));
static void c_200(void) { printf("ctor 200\n"); }
static void c_101(void) __attribute__((constructor(101)));
static void c_101(void) { printf("ctor 101\n"); }
static void d_def(void) __attribute__((destructor));
static void d_def(void) { printf("dtor default\n"); }
static void d_300(void) __attribute__((destructor(300)));
static void d_300(void) { printf("dtor 300\n"); }
static void d_150(void) __attribute__((destructor(150)));
static void d_150(void) { printf("dtor 150\n"); }

int main(void) {
    printf("over %d\n", over());
    printf("absent %d %d\n", absent ? absent() : -1, &absent_var != 0);
    printf("wvar %d\n", wvar);
    printf("alias %d %d %d\n", alias_fn(41), weak_alias_fn(1), alias_var + real_var);
    printf("same addr %d\n", &alias_var == &real_var);
    int s = 0;
    for (int *p = __start_mytab; p < __stop_mytab; p++) s += *p;
    printf("table %d count %d\n", s, (int)(__stop_mytab - __start_mytab));
    printf("main\n");
    return 0;
}

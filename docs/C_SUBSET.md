# Supported C (milestone 1)

This is the authoritative list of what `frcc` accepts today. Anything not
listed is either rejected with an error naming the construct (code `E0900`
"… is not supported by this version of frcc") or is a bug: please report it.
Target: x86-64 Linux (LP64, SysV ABI, `char` is signed).

## Preprocessor (C11 translation phases 1–4)
* Line splicing, comments, `#include "file"` and `#include <file>`
  (`-I` dirs, then the bundled `lib/include`, then the host's header
  directories), `#pragma once`.
* `#include_next` with GCC's semantics: the search resumes after the
  search-path entry the current file was found in; in a file found next to
  its includer it starts at the beginning of the search path; in the main
  file (warning "#include_next in primary source file") and in a file named
  by an absolute path it is an `#include`. Duplicate search-path entries
  are searched once.
* Object-like and function-like macros, variadic macros (`...`,
  `__VA_ARGS__`, GNU `args...`), `#`, `##`, `#undef`, recursion blocking per
  C11 6.10.3.4.
* `#if/#ifdef/#ifndef/#elif/#else/#endif` with `defined`, full integer
  constant expressions (intmax/uintmax semantics, short-circuit evaluation).
* `#error`, `#warning`, `#line` (accepted, ignored). `#pragma pack` —
  `(n)`, `()`, `(push)`, `(push, n)`, `(pop)`, macro-expanded — between
  declarations (passed to the parser as `__frc_pragma_pack(…)`); inside a
  struct body or with identifiers it is `E0900`. `#pragma weak f` /
  `#pragma weak a = b` and `#pragma GCC visibility push(v)` / `pop` at
  file scope, as gcc (passed on as `__frc_pragma_weak` /
  `__frc_pragma_visibility`; inside a function `E0900`). `#pragma`s gcc
  gives a meaning frcc does not implement — `push_macro`, `pop_macro`,
  `redefine_extname`, `scalar_storage_order` — are `E0900`; other pragmas
  (hints, `GCC diagnostic`, `STDC`, `omp`) are ignored.
* glibc's `<sys/cdefs.h>` defines `__attribute__(xyz)` as nothing for
  compilers without `__GNUC__` (since G12 frcc defines `__GNUC__`, so this
  applies under `-U__GNUC__` or to headers that do the same). When that macro would remove an
  attribute frcc implements (`packed`, `aligned`, the symbol attributes,
  `cleanup`) or a hint it acts on (`noreturn`, `format`, `nonnull`,
  `const`, `pure`, …), frcc keeps it for the parser (so `struct
  epoll_event` and `__pthread_unwind_buf_t` get gcc's layout, and a
  program including `<wchar.h>` keeps its `format` checks); other hints
  are removed; another attribute with a meaning is `E0900` in the
  program's own code (in system headers glibc's own statement holds that
  omitting it is fine).
* Builtins: `__FILE__`, `__LINE__`, `__COUNTER__`, `__DATE__`, `__TIME__`
  (`SOURCE_DATE_EPOCH` honoured), `__STDC__`, `__STDC_VERSION__ 201112L`,
  `__STDC_NO_VLA__` (C11 6.10.8.3: VLAs are `E0900`; atomics and complex
  types are implemented, so `__STDC_NO_ATOMICS__` and
  `__STDC_NO_COMPLEX__` are not defined), `__ATOMIC_RELAXED` … `__ATOMIC_SEQ_CST`,
  `__GCC_ATOMIC_*_LOCK_FREE`, `__GCC_HAVE_SYNC_COMPARE_AND_SWAP_1/2/4/8`,
  `__x86_64__`, `__linux__`, `__LP64__`, `__SIZEOF_*__`, `__INT_MAX__`, …, `__FRC__`.
  `__GNUC__ 4`, `__GNUC_MINOR__ 2`, `__GNUC_PATCHLEVEL__ 1`,
  `__GNUC_STDC_INLINE__ 1` (G12, docs/COMPAT_AUDIT.md §34: gcc 4.2.1, the
  version clang claims; glibc and programs take their GNU paths — measured
  over glibc's headers, 4.2.1 is the only version that breaks none);
  `__OPTIMIZE__`, `__clang__`, `__STRICT_ANSI__` are not defined. The
  predefined macros are the same for every `--target` (the PE/COFF target
  is still the SysV/LP64 ABI in a COFF object; Windows' own macros belong
  to M8).
* `_Pragma("…")` (C99): destringized and executed as `#pragma` where it
  appears after macro expansion (also from macro arguments).
* `__has_include(…)`, `__has_include_next(…)` in `#if`/`#elif` (`"…"`,
  `<…>` or a macro expanding to either); `#ifdef __has_include` holds, so
  glibc includes `linux/stat.h` & co. as it does with gcc. A file found is
  a dependency of the unit.

## Headers shipped in `lib/include`
`stdio.h stdlib.h string.h stddef.h stdint.h stdbool.h limits.h assert.h
ctype.h math.h errno.h time.h stdarg.h` — prototypes and macros for the host
glibc (`errno.h` has every Linux error number; `math.h` the C99 functions
and `signbit`/`isnan`/`isinf`/`isfinite` as macros that may evaluate their
argument twice; `time.h` uses glibc's guards, so glibc headers that define
the same types can be included with it; `string.h` declares glibc's POSIX
`strerror_r` (`__xpg_strerror_r`) or, with `_GNU_SOURCE`, the GNU one,
decided as glibc does; `stdlib.h` has `posix_memalign` and, with
`_GNU_SOURCE`, `secure_getenv`; `time.h` has `gmtime_r` and
`localtime_r`; `ctype.h` `isascii` and `toascii`). Not shipped: `setjmp.h`,
`signal.h`, `wchar.h`, POSIX headers. The host's headers are searched after
`lib/include` (detected by the driver: GCC's internal headers, the
directory `gcc -print-file-name=include` names, found from the
installation layout without running GCC unless several versions make it
ambiguous, `/usr/local/include`, `/usr/include/<arch>-linux-gnu`,
`/usr/include`; `$FRC_HOST_INCLUDE_DIRS`, `:`-separated, replaces the
list, empty for none; `frcc doctor` shows it and checks it against GCC;
not used for other targets). Some glibc headers compile (checked:
`unistd.h`, `sys/types.h`, `sys/stat.h`, `fcntl.h`, `dirent.h`, all that the
SQLite 3.55 amalgamation and its shell include); others need extensions FRC
does not parse. Only the functions and objects a unit uses become undefined
symbols of its object (not everything a header declares).

## Types
* `void`, `_Bool`, `char`, `signed/unsigned char`, `short`, `int`, `long`,
  `long long` and unsigned variants, `float`, `double`.
* GNU `__int128` and `unsigned __int128` (docs/COMPAT_AUDIT.md G8; also
  `signed __int128`, `__int128_t`, `__uint128_t`; `__SIZEOF_INT128__` is
  16): 16 bytes, aligned to 16, rank above `long long`; every operator,
  conversions from and to every arithmetic type and pointers, constant
  expressions folded at 128 bits, static initializers, the SysV calling
  convention (two registers, or the stack 16-byte aligned; returned in
  `rax:rdx`; `va_arg`), as members, in arrays, `switch` (case values of up
  to 64 bits). Division, remainder and conversions to and from floating
  types call libgcc's `__divti3`, `__udivti3`, `__modti3`, `__umodti3`,
  `__floattidf`, `__fixdfti`, … as gcc does (every gcc/clang driver links
  libgcc). Not supported (`E0900`): bit-fields of these types, case values
  beyond 64 bits, the overflow builtins on them; there are no 128-bit
  integer literals (as in gcc).
* Pointers (incl. to functions), arrays of constant size (multi-dimensional),
  incomplete arrays completed by initializers (`int a[] = {…}`, `char s[] = "…"`).
* `struct` and `union` with complete layout (SysV alignment/padding),
  nested, self-referential through pointers, forward declarations, `typedef`.
* `enum`, typed as gcc 13 types it (C23's rules, which gcc applies in
  every mode): the enumerated type is `unsigned int` when no value is
  negative and 32 bits hold them, `int`, `unsigned long` or `long`
  (values beyond 64 bits, for which gcc chooses `__int128`, are still
  `E0900`); enumerators
  are `int` when every value fits `int`, otherwise all have the
  enumerated type (`enum { A = 1u << 31 }` as in glibc's `EPOLLET`).
* Zero-length arrays (GNU, `T a[0]`): size 0, `T`'s alignment, anywhere in
  a struct or union and as objects; passed by value as gcc passes them
  (no class at an eightbyte boundary, else the element's class joins the
  eightbyte). Subtracting pointers to zero-sized objects is an error, as
  with gcc.
* Qualifiers `const`, `volatile` (accepted; `const` enforced on assignment,
  `volatile` not yet honoured by the optimizer), `restrict` (ignored).
* Bit-fields of any integer type (plain `int` bit-fields are signed, as in
  GCC), with the GCC/SysV x86-64 layout; unnamed and zero-width bit-fields.
* C11 anonymous struct/union members (including designators reaching into
  them), flexible array members (last member of a struct).
* `long double`: a distinct type (never `double`) with the x86-64 SysV
  layout (16 bytes, 16-byte aligned; in structs, unions and arrays like
  gcc) and x87 80-bit values computed exactly: `L` constants (correctly
  rounded), arithmetic, comparisons, conversions with every integer and
  floating type, assignments, `++`/`--`, conditions, function parameters
  and results (SysV class X87: memory arguments, `%st0` results), variadic
  calls and `va_arg(ap, long double)`, structs and unions containing a
  `long double` passed and returned by value (also with `va_arg`), on both
  backends (x86-64 only; for other targets the Cranelift backend refuses
  such functions with an error naming them), and in constant expressions:
  static initializers, integer constant expressions (casts to integers),
  computed with x87 precision and rounding. A NaN made by constant folding
  (`static long double n = 0.0L / 0.0L;`) has the sign the x87 unit gives
  (negative), where gcc's folder makes it positive (C leaves it open).
  gcc's `<float.h>` works (`LDBL_MAX` & co. are `L` constants); the bundled
  `<math.h>` declares the `l` functions of libm, `<stdlib.h>` `strtold`.
  Steps and verification: `docs/COMPAT_AUDIT.md`.
* Alignment: `_Alignas(N)` / `_Alignas(type)` on objects and members
  (C11's constraints), `__attribute__((aligned(N)))` / `aligned` (16) on
  records, members, objects and the typedef of an anonymous struct or
  union defined in it, `packed` on records and members, `#pragma pack`,
  with gcc 13's layout (bit-fields of packed or `pack`ed records are
  contiguous, accessed through the smallest 1/2/4/8-byte window inside
  the record; one that no window holds is `E0900`). Objects aligned to
  more than 16 bytes, also on the stack; passing a type aligned to more
  than 16 by value is `E0900`. `aligned` on a typedef of another type
  makes gcc's *variant type* (docs/COMPAT_AUDIT.md §35): the type's size
  with the given alignment, raised or lowered (`typedef size_t size_t_aX
  __attribute__((aligned(1)))`, OpenSSL's unaligned loads), compatible
  with the type itself (pointers to them too, no warning); members,
  objects and array elements of it have that alignment (`struct { char c;
  size_t_aX x; }` has 9 bytes, `x` at offset 1), a variant of a variant
  takes the last alignment, and an argument of a variant type is passed
  as the type itself (gcc's `ix86_function_arg_boundary`: an `int`
  aligned to 16 takes an 8-byte stack slot); a typedef redefined with the
  other variant keeps the first, as gcc; an object declared with a
  variant and with its type has the largest alignment of its
  declarations, and gcc's composite type (`merge_decls`,
  `composite_type`). Arrays of a variant type have
  gcc's errors: `alignment of array elements is greater than element
  size`, `size of array element is not a multiple of its alignment`.
  `aligned` on a typedef of `void` or of a function type is `E0900` (gcc
  accepts it).
* `_Atomic` (C11; docs/COMPAT_AUDIT.md G9), as a qualifier and as the
  `_Atomic(type-name)` specifier, on integers, `_Bool`, pointers, `float` and
  `double` (1 to 8 bytes, lock-free): every read is a sequentially
  consistent atomic load and every assignment an atomic store;
  `+= -= &= |= ^=` on an integer and `++`/`--` on integers and pointers
  are one atomic read-modify-write, every other compound assignment and
  `_Bool`/floating `++`/`--` a compare-exchange loop (C11 6.5.16.2).
  Initialization is not atomic (as in C11). `<stdatomic.h>` is bundled:
  `memory_order`, the `atomic_*` typedefs, `atomic_load`/`store`/
  `exchange`/`compare_exchange_*` (generic: `float`/`double` too),
  `atomic_fetch_*` (on a pointer they add bytes, as gcc's do; `p += n`
  is scaled), `atomic_flag`, fences, `atomic_is_lock_free`,
  `ATOMIC_*_LOCK_FREE`. Not supported (`E0900`): `_Atomic` structs and
  unions, 16-byte atomics (`long double`, `__int128`: gcc needs
  `cmpxchg16b` or libatomic).
* GNU atomic builtins: `__atomic_*` (`load`/`store`/`exchange`/
  `compare_exchange` with their `_n` forms, `fetch_op`/`op_fetch` for
  add sub and or xor nand, `test_and_set`, `clear`, `thread_fence`,
  `signal_fence`, `always_lock_free`, `is_lock_free`) and the `__sync_*`
  builtins (full barriers), on objects of 1, 2, 4 and 8 bytes. A memory
  order that is not a constant is `seq_cst`; one that is invalid for the
  operation is `seq_cst` with gcc's warning.
* Complex types (G13, docs/COMPAT_AUDIT.md §38–§39): `_Complex float`,
  `_Complex double`, `_Complex long double` (plain `_Complex` is `_Complex
  double`; gcc's spellings `__complex__`, `__complex`), imaginary floating
  constants (`2.0i`, `1.0fi`, `1.0Li`; also `j`), `<complex.h>` (`I`,
  `_Complex_I`, `CMPLX`/`CMPLXF`/`CMPLXL` — frcc's `lib/include/complex.h`
  defines them with `__builtin_complex`, as glibc does for gcc 4.7 and
  later; `creal`, `cimag`, `conj` and their `f`/`l` forms with the
  standard prototype become builtins, so they need no `-lm`), GNU
  `__real__` / `__imag__` (also `__real`, `__imag`; lvalues of a complex
  lvalue; `__real__` of a real lvalue is that lvalue, `__imag__` of a real
  operand is 0), `~z` (the conjugate), `__builtin_complex`,
  `__builtin_creal` & co. The arithmetic is gcc's: an operation with one
  real operand works on parts (no conversion of it to complex, so no NaN
  from `0 * inf`); a product of two complex values is computed inline and
  by libgcc's `__mulsc3` / `__muldc3` / `__mulxc3` when a part of it is a
  NaN; a quotient by a complex value calls `__divsc3` / `__divdc3` /
  `__divxc3`; `==` and
  `!=`; conversions to and from every arithmetic type (to a real type: the
  real part; to `_Bool`: either part nonzero); `++`/`--` change the real
  part; conditions; static initializers (constant sums and differences,
  products and quotients with a real operand, conversions). The x86-64
  SysV calling convention (docs/ABI.md), including `_Complex long double`
  results in `%st0`/`%st1` (stage C2), so the C library's `cexpl` & co.
  can be called. Not supported (`E0900`): a constant
  complex product or quotient by a complex value in a static initializer
  (gcc folds it with MPC, correctly rounded; inside a function it is
  computed at run time); complex integer types (`_Complex int`, GNU);
  imaginary integer constants (`2i`); `_Atomic` complex types and a
  compound assignment of a complex value to an `_Atomic` object;
  `_Imaginary` (C11 Annex G; gcc has none either); complex values by value
  on targets other than x86-64 SysV. `__STDC_NO_COMPLEX__` is not
  defined (since stage C2). `<tgmath.h>` does not work with frcc at all,
  for real types too and before G13 as well: glibc's `bits/floatn.h`
  under `__GNUC__` 4.2.1 gives a combination of `_Float64x` and
  `_Float128` that its `<tgmath.h>` refuses with `#error`, and without
  `__GNUC__` it is an "unsupported compiler".
* Not yet: variable-length arrays.

## Declarations
* Thread-local storage (G10, docs/COMPAT_AUDIT.md §32): C11 `_Thread_local`
  (anywhere among the specifiers) and GNU `__thread` (after `static` or
  `extern`, as gcc requires) on file-scope objects, `static` and `extern`
  objects in blocks; with gcc's errors for a thread-local function,
  automatic object (`function-scope 'x' implicitly auto and declared
  '__thread'`), parameter, `typedef`, `register`/`auto`, a redeclaration
  that disagrees (`non-thread-local declaration of 'x' follows thread-local
  declaration` and the reverse), and the address of a thread-local object
  in a static initializer (not a constant). An alias must be thread-local
  exactly when its target is. Every thread has its own instance,
  initialized from the program's image (`.tdata`/`.tbss`); accesses use the
  ELF general-dynamic model on x86-64 (both backends), which the linker
  relaxes in executables; `<threads.h>`'s `thread_local` is the C11
  keyword. Not supported (`E0900` or a precise backend error):
  `tls_model`, other targets (COFF, non-x86-64), `section` on a
  thread-local object with the Cranelift backend (franker-native and
  `--backend auto` implement it).
* `asm` labels (G11, docs/COMPAT_AUDIT.md §33): `int f(int) __asm__("name");`,
  `extern int x asm("name");` (also on `static` locals and block-scope
  `extern`s) — the declaration's symbol is `name`, as glibc's `__REDIRECT`
  needs; declarations that end up with one symbol name are one function or
  one object (`extern int by_label(int) asm("times_seven");` *is*
  `times_seven`). The first label wins: a different one later, or one after
  the definition, is ignored with gcc's warning (`'asm' declaration ignored
  due to conflict with previous rename`); a label that is not an assembler
  symbol name is an error; on an automatic variable a label is ignored with
  gcc's warning. The label comes right after the declarator, before its
  attributes (`int x asm("y") __attribute__((used))`); after them it is
  gcc's error `expected ',' or ';' before '__asm__'`. An invalid register
  name and an `rbp` clobber are errors at every level (gcc gives them at
  `-O0`). `register T x asm("reg");` (an explicit register
  variable) gives the `asm` operands that use `x` that register. `E0900`: a
  global register variable, a register variable in `rsp`/`rbp`, a function
  and an object with the same assembler name.
* File-scope and block-scope variables, `static` (incl. static locals, hoisted
  with internal linkage), `extern`, tentative definitions, `typedef`,
  `register`/`auto` (accepted), `inline` (treated as a hint; `inline` without
  `extern`/`static` gets internal linkage).
* Function prototypes, definitions, `(void)` and unspecified `()` parameter
  lists, function pointers, recursion, mutual recursion.
* Initializers: scalar, string literal into char arrays, brace lists with
  designators (`.x`, `[i]`), nested, brace elision, zero-fill of the rest,
  struct copy-initialization, constant initializers for statics (incl.
  address constants `&x`, `&arr[3]`, `"str"`, function addresses).
* `_Static_assert`.
* Compound literals at block scope (a new object each evaluation) and file
  scope (static storage).
* Structs and unions passed and returned **by value** (x86-64 SysV
  classification, compatible with gcc/clang objects and libc — e.g.
  `div()`), including through function pointers and to variadic callees;
  member access on a returned struct (`f().x`), struct-valued `?:`, comma
  and assignment expressions. Limits and unsupported ABI cases are listed
  in `docs/ABI.md` (x86-64 SysV targets only; aggregates up to 2 GiB).
* Variadic function definitions with `<stdarg.h>`: `va_start`, `va_arg`
  (scalars, pointers, `double`, structs and unions by value), `va_end`,
  `va_copy`, `va_list` parameters passed on (`vprintf`); the x86-64 SysV
  `va_list` (`__builtin_va_list`, 24 bytes, an array of one
  `struct __va_list_tag`), so a `va_list` can be handed to gcc-compiled
  code and back. x86-64 SysV targets only (`E0900` elsewhere).
* The scope of a declared object begins after its declarator (C11
  6.2.1p7), in blocks and at file scope: `T *p = malloc(sizeof *p);`,
  `static struct node n = { &n };`, `static void *dummy = &dummy;`.
* A struct with a flexible array member as a union member (GCC/Clang
  extension).
* GNU spellings of keywords: `__signed(__)`, `__inline(__)`,
  `__restrict(__)`, `__const(__)`, `__volatile(__)`, `__alignof(__)` (also
  of an expression: `__alignof__ x`, `__alignof__(s.m)`; gcc's
  `_Alignof(expr)` too); `__extension__` before a declaration (external,
  in a block, of a struct member) and before an expression.
* GNU attributes (`__attribute__((…))`, `__attribute`) in every position
  gcc accepts (`frc_lexer::attributes`) — also at the start of a
  parameter declaration (`f(__attribute__((unused)) void *p)`, G12), and
  only there gcc accepts them: a bit-field's width comes before the
  member's attributes (`unsigned a : 3 __attribute__((x))`; after them,
  gcc's syntax error, as for an `asm` label):
  * layout: `packed` and `aligned` as above (on a variable or typedef
    `packed` is ignored with a warning, as gcc does);
  * symbols (functions and file-scope objects; `static` locals:
    `section`, `used`): `weak` (definitions and undefined references),
    `alias("t")`, `visibility("default" | "hidden" | "protected" |
    "internal")`, `section("s")`, `used`, `constructor[(prio)]`,
    `destructor[(prio)]` — ELF symbols, sections and `.init_array` /
    `.fini_array` entries as gcc writes them, on both backends;
  * functions: `noreturn` (and `_Noreturn`: the code after a call is
    unreachable; gcc's warnings when such a function can return, after
    folding branches on constants, and for a `return` in it; the bundled
    `exit`, `_Exit`, `abort` are `_Noreturn` as C11 declares them),
    `noinline`, `always_inline` (inlined at -O1 and above
    whatever its size), `const` / `pure` (calls do not clobber memory
    the optimizer knows; an unused result removes the call; weakened for
    functions passing or returning structs);
  * `cleanup(f)` on automatic variables: `f(&var)` on every way out of
    the scope (end of block, `return` after its value is taken, `break`,
    `continue`, `goto` out), innermost first; a jump *into* the scope of
    such a variable is an error (as clang; gcc accepts it and runs the
    cleanup on the uninitialized variable); not in a `for` init;
  * diagnostics, as gcc's default warnings: `deprecated[(msg)]` (warning
    at each use), `unavailable[(msg)]` (error at each use),
    `warn_unused_result` / `nodiscard` (also through a `(void)` cast, as
    gcc), `nonnull[(i…)]` (a null pointer constant argument),
    `format(printf | scanf, m, n)` (number and kind of the arguments of a
    literal format; `strftime` & co. and positional `%1$d` unchecked),
    `unused` / `maybe_unused` / `used` (no unused lint);
  * other hints (`cold`, `hot`, `malloc`, `alloc_size`, `leaf`,
    `nothrow`, `target`, `access`, `sentinel`, … — `HINTS`) are accepted
    and have no effect (only code differs from gcc's);
  * `mode(M)` (G12): on typedefs, objects, members, bit-fields,
    parameters, type names and enumerations, as gcc's
    `handle_mode_attribute`: an integer mode (`QI`, `HI`, `SI`, `DI`,
    `TI`, `byte`, `word`, `pointer`, `unwind_word`, …) gives the first
    standard integer type of that size with the declared signedness,
    `SF`/`DF`/`XF` give `float`/`double`/`long double`, a pointer takes
    only `DI`/`pointer`; gcc's errors for unknown, unusable and
    inappropriate modes. On an enumeration's own definition (`enum
    __attribute__((mode(QI))) E { … }`) the mode is the enumerated
    type's; on any other declaration of an enumerated type (`typedef enum
    { … } E __attribute__((mode(QI)))`, an object, member or parameter of
    one) gcc gives a new integer type compatible with no other, which
    frcc does not have: `E0900` (a `__typeof__` of an expression of
    enumerated type is not recognized as one: there frcc gives the
    standard type of that size). Vector modes and `TF`/`HF`/`BF` are
    `E0900`;
  * `transparent_union` (G12) on a union definition or a typedef of a
    union (gcc's distinct transparent duplicate), with gcc's mode check
    and warnings: a parameter of that type takes an argument of any
    member's type (gcc's rules for pointers, `void *`, qualifiers — its
    "discards qualifier" warning — and null pointer constants), and the
    call passes the union as its first member (docs/ABI.md). A union
    with a bit-field member or of a size no integer mode has, and the
    attribute on a type name, are `E0900`;
  * every other attribute (`vector_size`, `may_alias`, `returns_twice`,
    `tls_model`, …) is `E0900`.
* GNU expression extensions (docs/COMPAT_AUDIT.md G6):
  * `typeof(expr)` / `typeof(type)` (also `__typeof__`, `__typeof`): the
    operand is not evaluated, qualifiers are kept, arrays and functions do
    not decay; `__auto_type x = e;` takes the type of `e` after lvalue
    conversion (one declarator, a plain identifier, an expression as
    initializer);
  * statement expressions `({ …; value; })`: the value of the last
    expression statement (`void` when another kind of statement is last);
    `return`, `break`, `continue` and `goto` may leave one; the value is
    taken before the `cleanup`s of its variables run;
  * `a ?: b` (`a` evaluated once, the type of `a ? a : b`);
  * `case lo ... hi:` and `[lo ... hi] = value` (a value that is not a
    constant is evaluated once);
  * a cast to a union type from a value of a member's type;
  * arithmetic on `void *` and on function pointers (`sizeof(void)` and the
    size of a function are 1);
  * labels as values: `&&label` and `goto *expr;`. An address is a small
    integer that identifies the label in its function and a computed `goto`
    is a `switch` over the labels whose address the function takes (no
    backend can name a block's address): everything a correct program does
    works — tables of labels, differences of labels as offsets, comparing
    addresses — but the value differs from gcc's code address, and the
    addresses cannot be converted into a function or used in another
    function. Not in the scope of a `cleanup` variable (`E0900`);
  * nested functions are a precise `E0900`.
* GNU builtins (docs/COMPAT_AUDIT.md G7); `__has_builtin(name)` is true
  exactly for these, and a program's own declaration of a `__builtin_*` name
  wins:
  * bit operations `__builtin_clz`/`ctz`/`popcount`/`parity`/`ffs`/`clrsb`
    (also `l` and `ll`), `__builtin_bswap16`/`32`/`64`: constant arguments
    fold (usable in enumerators, static initializers and `_Static_assert`);
    `clz(0)` and `ctz(0)` are the width of the type (gcc: undefined);
  * `__builtin_{add,sub,mul}_overflow(a, b, &r)` for operands and result of
    any integer types of up to 64 bits, `__builtin_*_overflow_p(a, b, (T)0)`
    (constants fold) and `__builtin_{s,u}{add,sub,mul}{,l,ll}_overflow`;
  * `__builtin_alloca`, `__builtin_alloca_with_align` (`alloca.h`) on
    x86-64 ELF with both backends: franker-native moves `rsp` (an
    alignment above 16 is a precise error there); Cranelift, whose frames
    cannot move `rsp`, runs the code after each `alloca` in a continuation
    of the function above the new memory (any power-of-two alignment;
    after an `alloca`, `__builtin_frame_address` and
    `__builtin_return_address` are a precise error naming
    `--backend franker-native`, docs/COMPAT_AUDIT.md §35); other targets:
    Cranelift refuses `alloca` and says so; `__builtin_frame_address(n)` and
    `__builtin_return_address(n)` (`n > 0` walks the saved frame pointers,
    as unsafe as in gcc); `__builtin_unreachable`, `__builtin_trap` (`ud2`);
  * values the compiler knows: `__builtin_offsetof` (members, nested
    members, array elements; a run-time index too), `__builtin_types_compatible_p`,
    `__builtin_choose_expr`, `__builtin_constant_p`, `__builtin_expect`
    (and `_with_probability`), `__builtin_assume_aligned`,
    `__builtin_prefetch` (the address is evaluated), `__builtin_huge_val`,
    `__builtin_inf`, `__builtin_nan`, `__builtin_nans` (`f`, `l` forms; not
    a signaling `float` NaN: `E0900`);
  * `__builtin_<libc function>` (`memcpy`, `strlen`, `printf`, `abs`, `sqrt`,
    …): a call of the function itself, with its prototype.
  Every other `__builtin_*` is an undeclared function, as in gcc.
* `__func__`, and GNU `__FUNCTION__` and `__PRETTY_FUNCTION__` (G12): in a
  function, the function's name as a `const char[N]` lvalue (C does not
  give `__PRETTY_FUNCTION__` a signature, as in gcc); outside a function,
  `__FUNCTION__` is `""`, `__PRETTY_FUNCTION__` is `"top level"`, and
  `__func__` is `""` with gcc's warning. They are not macros (`#ifdef
  __FUNCTION__` is false) and cannot be declared (an object, parameter,
  member, enumerator or label of that name is an error, as in gcc).
* Not yet: K&R-style definitions, `_Generic`.

## Expressions
All C11 operators with standard semantics: arithmetic, bitwise, shifts,
comparisons, logical with short-circuit, `?:`, comma, assignment and all
compound assignments, `++`/`--` (pre/post, including on pointers and `_Bool`),
`sizeof`/`_Alignof`, casts between all scalar types, pointer arithmetic and
differences, subscripts, `.`/`->`, calls (direct and through pointers,
including variadic callees), `&`/`*`. Integer promotions, usual arithmetic
conversions, default argument promotions, null-pointer constants,
`void *` conversions, implicit conversions at assignment/argument/return with
GCC-style warnings for incompatible pointers. As in gcc without `-Wpedantic`
(which frcc does not have), `void *` converts to and from a pointer to a
function without a warning, and qualifiers are not compared when one side
points to a function (a `const` function type may be used where a plain one
is wanted; the reverse warns). Integer constant expressions are
folded at compile time (array bounds, `case`, enumerators, static initializers).
Passing `float`/`double` to a **variadic** function (`printf("%f")`) works
with both backends (Cranelift sets the SysV `%al` register through a small
thunk, see `docs/ABI.md`); only floating-point variadic arguments together
with a struct passed by value in the same call are unsupported with
Cranelift (diagnosed, use `--backend franker-native`).

## Statements
`if`/`else`, `while`, `do`/`while`, `for` (with declarations), `switch`/`case`/
`default` (lowered to a jump table / compare chain by the backend), `break`,
`continue`, `return`, `goto` and labels, compound statements with block scopes,
expression and empty statements. `main` falling off the end returns 0.

Inline `asm` (G11, docs/COMPAT_AUDIT.md §33), for x86-64 ELF targets with
both backends; templates are assembled by the GNU assembler (`as --64`, or
the command in `FRCC_AS`), which must be installed:
* basic `asm("…")` (volatile; clobbers memory and the flags) and extended
  `asm [volatile] [inline] [goto] ("template" : outputs : inputs : clobbers
  [: labels])` with gcc's syntax and messages; `asm goto`, also with outputs
  (their values are valid on every way out, as gcc documents for `+`);
* constraints `r q Q R U l p a b c d S D x v Yz m o g X i n I J K L M N O e
  Z`, alternatives (`,`), matching operands (`0`…`9`, `[name]`), `=`, `+`,
  `&`, `%` and the preference characters; flag outputs `=@cc<cond>` (all of
  gcc's condition names) of every type gcc takes, by its machine mode:
  integers, enums, pointers and structs/unions of an integer mode (`struct
  { short a, b; }`, `union { float f; }`; not `float`, `struct { double d;
  }` or a 3-byte struct: gcc's `invalid type for 'asm' flag output`);
  explicit register variables as operands; an input tied to a memory output
  names that output's own object (otherwise gcc's `inconsistent operand
  constraints in an 'asm'` or `memory input N is not directly addressable`;
  gcc refuses `a[i]` and `p->x` there at `-O0` only, frcc at no level);
* in the template: `%N`, `%[name]`, `%lN` / `%l[label]`, `%=`, `%%` and the
  operand codes `b h w k q z V a P p c n H x t g l`, each checked against the
  operand as gcc does (`%h` of rsi/rdi prints `%si`/`%di` as gcc does; an
  operand printed with `%h` is given one of rax–rdi, where gcc's allocation
  could end in r8–r15 and gcc's `extended registers have no high halves`);
  clobbers: register names, `cc`, `memory`, `redzone`;
* gcc's errors where gcc gives one (`impossible constraint in 'asm'`, `'asm'
  operand has impossible constraints or there are not enough registers`,
  `bp cannot be used in 'asm' here`, an operand code that does not fit its
  operand, …) and the assembler's errors at the statement and template line
  they belong to;
* every `asm` is treated as `volatile` (never removed, merged or moved) and
  as a call for the code around it;
* a template may align its code (`.align`, `.p2align`, `.balign`, with a
  fill value and a maximum skip; OpenSSL's `x86_64-gcc.c`): the statement
  starts at a multiple of the largest alignment it asks for (`nop`s before
  it) and its function is aligned at least as much, so the padding the
  assembler put in the template is right in the linked program, as with
  gcc (G11/G12 closing, docs/COMPAT_AUDIT.md §35).
`E0900` (with the reason): a file-scope `asm`; any other target (PE/COFF,
non-x86-64); x87, MMX and AVX-512 mask operands (`t u f y k`), `A`,
floating-point immediates, 16-byte register operands (`__int128`, `long
double`) and 16-byte flag outputs, a matching constraint combined with
others; templates that switch sections, emit anything outside their own
section (`.ident`, `.cfi_*`, `.comm`, `.lcomm`), define a global symbol, change a symbol outside the statement (`.globl`, `.local`,
`.weak`, `.weakref`, `.symver`, `.hidden` and the other visibilities,
`.type`, `.size` on a symbol the statement does not define), refer to their
own address absolutely or to another statement's label, or use an `asm
goto` label other than as a jump target. With the Cranelift backend a
template that names `rsp`/`rbp` itself is a precise backend error ("code
generation failed: …"; franker-native and `--backend auto` run it).

## Implementation limits
* **Nesting: 2048 levels** of syntax-tree height per construct, counting
  parentheses, unary operators and casts, nested statements and blocks
  (an `else if` chain nests one level per `else`), declarators,
  initializer braces and struct bodies, and also the length of operator
  chains (`a + b + c + …`, `a.b.c…`, `a, b, c`), which build a tree as deep
  as they are long. One declarator may have at most 2048 pointer, array
  and function derivations. Beyond the limit: `error: nesting is too deep
  here (the limit is 2048 levels); parsing stops` — one error, the rest of
  the file is not parsed. (C11 §5.2.4.1 requires 63 levels of nested
  parentheses and 127 of blocks.) The number of statements, declarations
  and functions is not limited. See `docs/PARALLEL.md` for why the limit
  exists.
* `#include` nesting: 200 levels.
* Objects passed or returned by value: 2 GiB (`docs/ABI.md`).
* Local objects of one function: 2 GiB in total. Beyond that both backends
  report `code generation failed: in function 'f': stack frame too large`
  (exit status 3); Cranelift additionally refuses frames somewhere below
  that with its own `Implementation limit exceeded` (1 GiB is accepted,
  2 000 000 000 bytes is not).

## Diagnostics
Clang-style `file:line:col: error: …` with source excerpt and caret,
notes ("previous definition is here"), `--json` lines, `-Werror`, `-w`.
Parser error recovery continues after a bad statement/declaration.
The excerpt of a line longer than 200 bytes is a 200-byte window around
the reported position (`...` marks the cut).

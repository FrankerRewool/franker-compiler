# Calling convention (x86-64 System V)

FRC implements the x86-64 System V psABI for C on Linux (LP64). This
document describes how arguments and return values are passed, where the
implementation lives, how it is tested, and what is **not** supported.

Scalars (integers, pointers, `float`, `double`) follow the psABI directly in
both backends: six integer registers (`rdi rsi rdx rcx r8 r9`), eight SSE
registers (`xmm0`–`xmm7`), remaining arguments in 8-byte stack slots in
argument order, results in `rax` / `xmm0`. Callers extend `char`/`short`
arguments to 32 bits and callees extend narrow return values (the de-facto
rule gcc- and clang-compiled code relies on). For variadic calls
franker-native sets `%al` to the number of SSE registers used. Cranelift
cannot set `%al` itself: a call that passes floating-point variadic
arguments to a function not defined in the same unit (or through a
pointer) goes through a local thunk of the object, `mov eax, 8` (a valid
upper bound) and a jump to the callee, whose address the call passes as
one more argument in the first integer argument register it leaves free,
or in the next stack slot when all six are taken (`__frc_va_thunk_*`).
Variadic functions defined by FRC save every argument register whatever
`%al` says.

### Variadic definitions (`va_start`, `va_arg`)

`va_list` is the SysV `struct { u32 gp_offset, fp_offset; void
*overflow_arg_area, *reg_save_area; }` (an array of one). A function that
calls `va_start` saves `rdi`…`r9` and `xmm0`…`xmm7` in a 176-byte register
save area in its prologue (franker-native: in the frame; Cranelift: the
free argument registers arrive as extra `i64`/`f64` parameters of the
definition and are stored in a stack slot); FIR `va_start` fills the four
fields from the registers and stack slots the fixed parameters took (the
caller's stack arguments start 16 bytes above the frame pointer). `va_arg`
is lowered in irgen per psABI §3.5.7: an argument whose eightbytes (by the
aggregate classification above) fit in the remaining registers is read from
the save area (a struct is reassembled in a temporary), anything else from
the overflow area.

## Structs and unions by value

Aggregates are lowered **once, in `frc-irgen`** (`crates/frc-irgen/src/abi.rs`
and `Lowerer::fn_abi`), so the Cranelift backend and the Franker native
backend share one implementation and cannot disagree with each other.
Where each FIR argument then goes (registers, stack offsets with the
16-byte alignment of `long double`s and `byval(N, 16)`) is computed once
too, by `frc_codegen::sysv::layout`, for both backends and both sides of
a call.

### Classification (psABI §3.2.3)

`abi::classify` assigns a class to each *eightbyte* of the aggregate:

| Class | Members | Passed in |
|-------|---------|-----------|
| INTEGER | integers, `_Bool`, enums, pointers, bit-fields (in the bytes they occupy) | next integer register |
| SSE | `float`, `double` | next SSE register |
| X87, X87UP | the two eightbytes of a `long double` | memory (argument) / `%st0` (result) |
| NO_CLASS | padding only (e.g. after an unnamed bit-field) | nothing |
| MEMORY | whole aggregate larger than 16 bytes, or with an unaligned member | stack / hidden pointer |

Rules implemented:

* Nested structs, unions and arrays are classified recursively at their
  byte offsets; when two members share an eightbyte, INTEGER wins over SSE
  (`struct { float f; int i; }` is one INTEGER eightbyte; a union of
  `double` and `long` is INTEGER).
* An aggregate is **never split** between registers and memory: if its
  eightbytes do not all fit in the registers that are still free, it is
  passed in memory as a whole and consumes no register. Later arguments
  still use the remaining registers.
* Merging follows the psABI order: equal classes, NO_CLASS, MEMORY, then
  INTEGER — *before* X87/X87UP with anything else giving MEMORY. So a
  `long double` sharing both eightbytes with integers is INTEGER, INTEGER
  (`union { long double x; long a[2]; }`, in `rax`/`rdx` as with gcc), but
  `union { long double x; int i; }` is INTEGER, X87UP and the post-merger
  rule "X87UP not preceded by X87" makes it MEMORY (gcc notes this ABI
  changed in GCC 4.4). An aggregate whose classes are exactly X87, X87UP
  (`struct { long double x; }`, nested, `x[1]`, a union of `long double`s)
  is class X87 (`AggClass::X87`): passed in memory, returned in `%st0` (FIR:
  `-> f80`, the caller stores it into the temporary). Found by the ABI fuzzer
  against gcc: an earlier version applied X87 → MEMORY before INTEGER.
* A member that is itself a struct or union is classified on its own
  first (as gcc does): if it alone is MEMORY, the whole aggregate is
  MEMORY (`union { int i[4]; union { long double x; int j; } u; }`), even
  where merging its eightbytes into the parent's would give INTEGER. Also
  found by the ABI fuzzer.
* A memory argument is placed at a multiple of its type's alignment, at
  least 8 — 16 for an aggregate with a `long double`, leaving a hole after
  an odd number of eightbytes (FIR `byval(N, 16)`); `va_arg` aligns the
  overflow area the same way.
* A zero-sized aggregate (GNU empty struct) passes nothing.
* A flexible array member is not part of the value.

### Arguments

| Case | FIR | Machine level |
|------|-----|---------------|
| In registers | one value per eightbyte: `i64` (INTEGER), `f64` or `f32` (SSE; `f32` for a trailing 4-byte eightbyte) | integer / SSE argument registers |
| In memory | one `ptr` parameter with the attribute `byval(N)` or `byval(N, 16)` | the caller copies `N` bytes into the outgoing argument area, in argument order with other stack arguments, at a multiple of 8 (or 16); the callee's parameter is the address of that copy |

`N` is the object size rounded up to 8. irgen pads the source to `N` bytes
first when the object is smaller, so a backend never reads past an object.
A partial INTEGER eightbyte (for example the 3 bytes of `struct { char c[3]; }`)
is loaded without reading past the object; the unused upper bits of the
register are unspecified, as the psABI allows.

### Return values

| Case | FIR | Machine level |
|------|-----|---------------|
| One eightbyte | `-> T` | `rax` or `xmm0` |
| Two eightbytes | `-> T, U` (`ret v, w`; the caller reads the second with `result2`) | each value takes the next free return register of its class: `rax`,`rdx` / `xmm0`,`xmm1` / `rax`+`xmm0` |
| X87 (exactly one `long double`) | `-> f80` | `%st0` |
| MEMORY | hidden first `ptr` parameter, returned as `ptr` | buffer address in `rdi`, returned in `rax` |

The caller always passes a fresh temporary as the return buffer and copies
from it, so `s = f(s)` and `s = f(&s)` are safe.

### Variadic and unprototyped calls

Aggregates passed to a variadic callee are classified exactly like named
arguments. Because a FIR signature lists only the fixed parameters, a call
that passes a MEMORY-class aggregate as a variadic argument is emitted as
`call_indirect` with a call-site signature whose attribute list also covers
the extra arguments. A function declared without a prototype (`int f();`)
is called with the variadic convention (extra arguments allowed, `%al`
handled as for variadic callees).

## Backends

* **Cranelift**: `byval(N)` maps to `ArgumentPurpose::StructArgument(N)`;
  two return values map to a two-result signature. Cranelift places
  `StructArgument`s only 8-byte aligned, so a signature with `byval(N, 16)`
  goes through the x87 trampoline (calls) and entry adapter (definitions)
  described below, like one with a `long double`.
* **franker-native**: `byval` arguments are copied into the outgoing
  argument area with an inline word copy (≤ 128 bytes) or a word loop
  (larger); incoming `byval` parameters are `lea`s of `[rbp + 16 + …]`.
  A call defines both its results at once (the `result2` value is live
  from the call), and results / `ret v, w` operands are placed with
  parallel moves.

### `__int128` (scalar, class INTEGER, INTEGER)

GNU `__int128` / `unsigned __int128` (docs/COMPAT_AUDIT.md G8) have no FIR
type: irgen treats a value of them like a 16-byte aggregate, and
`abi::classify` classifies the type itself as two INTEGER eightbytes. So,
as with gcc: an argument takes two consecutive integer registers (low half
first) when two are left, otherwise it goes whole to the stack at a 16-byte
aligned offset (`byval(16, 16)`) and later arguments still use the
remaining registers; a result comes back in `rax:rdx`; `va_arg` takes it
from two consecutive saved registers or from the 16-byte aligned overflow
area. Checked against gcc by `frc-fuzz --mode abi` (caller and callee from
different compilers, `__int128` as parameters, results, members and
variadic arguments) and `tests/programs/59_int128.c`.

### `long double` (scalar, class X87)

Implemented by both backends, as gcc 13 does it:

* an argument goes to the stack at the next 16-byte aligned offset of the
  argument area (an 8-byte argument before it leaves a hole), taking 16
  bytes; it uses no register, so later arguments keep theirs;
* a result is returned in `%st0`; a caller that does not use it still pops
  it, so the x87 stack is empty after every call;
* variadic calls pass it on the stack (`%al` counts XMM registers only);
  `va_arg(ap, long double)` (irgen) reads it from the overflow area aligned
  up to 16;
* a variadic definition's `overflow_arg_area` starts after the fixed
  parameters' stack slots, holes included.

franker-native emits these placements directly. Cranelift cannot express
them (memory arguments at 16-byte aligned offsets, `%st0` results), so
`frc-backend-cranelift/src/x87.rs` does: a call with an `f80` argument or
result fills an *argument block* in the caller's frame (the six integer
and eight SSE registers, the stack words laid out by the rules above —
by-value aggregates copied in — the callee's address and `%al`) and calls
the trampoline `__frc_x87_call` (`_st0` for an `f80` result, `_st01`
for a `_Complex long double` one), which loads the registers, copies the
stack words, calls, and stores `rax`, `rdx`, `xmm0`, `xmm1` and the
popped `%st0` (and `%st1`) back into the block. A function
defined with an `f80` parameter or result is an *entry adapter* (its
symbol, machine code) that saves the argument registers into a block in
its frame — laid out like the register save area, so `va_start` uses it —
and calls the Cranelift body `<name>.x87body(block)`, which reads its
parameters from the block and the incoming stack area and leaves its
results there.

### Complex types (G13)

`_Complex float`, `_Complex double` and `_Complex long double`
(docs/COMPAT_AUDIT.md §38) have no FIR type either: irgen treats a value
as the address of its two parts (the real part at offset 0, the imaginary
part at the size of a part: 4, 8, or 16 for the x87 format) and
`abi::classify` classifies the type itself, as gcc 15 does:

* `_Complex float`: one SSE eightbyte holding both parts. An argument
  takes one XMM register (or 8 bytes of stack), a result comes back in
  `%xmm0`.
* `_Complex double`: SSE, SSE. An argument takes two XMM registers when
  two are left, otherwise the whole value goes to the stack and later
  arguments still use the remaining registers; a result comes back in
  `%xmm0` (real part) and `%xmm1` (imaginary part).
* `_Complex long double`: the class COMPLEX_X87 (`AggClass::ComplexX87`).
  An argument goes to the stack at a 16-byte aligned offset, 32 bytes,
  like a `long double`; a result comes back in `%st0` (real part) and
  `%st1` (imaginary part); FIR `ret`/`ret2` `f80`. Both backends handle
  this pair (stage C2, §39). franker-native loads the imaginary part,
  then the real part, before `ret`. After a call it pops `%st0` to the
  home of the first result and `%st1` to the home of the `result2`
  value, or drops them, so a caller always empties the x87 stack.
  Cranelift uses the `_st01` trampoline and an entry adapter that loads
  the two results from the argument block (`B_ST0`, `B_ST1`).
* As members, the parts are classified like `float` or `double` members
  (`struct { float x; _Complex float f; }`: SSE, SSE, the imaginary part
  alone in the second eightbyte); a record with a `_Complex long double`
  has at least 32 bytes, so it is MEMORY.
* `va_arg` reads them like structs of the same classes: from the XMM save
  slots or the overflow area (16-byte aligned for `_Complex long
  double`). A `_Complex float` variadic argument is not promoted.

The products and quotients that call libgcc (`__mulsc3`, `__muldc3`,
`__divsc3`, `__divdc3`, `__mulxc3`, `__divxc3`) pass the four parts as
`float`, `double` or `long double` arguments and get the result back like
a complex result of the same type,
so they count as passing a value by value: on other targets they are
refused like structs. Checked against gcc by `crates/frc-driver/tests/
complex.rs` (frcc and gcc objects linked both ways, both backends, -O0 and
-O2) and `tests/programs/70_complex.c`, `71_complex_long_double.c`.

### Thread-local storage (ELF TLS, G10)

A `_Thread_local` / `__thread` object follows the ELF TLS ABI for x86-64
(Drepper, "ELF Handling For Thread-Local Storage"), as gcc's objects do, so
units of the two compilers share thread-local objects: an `STT_TLS` symbol
(undefined ones too), the initialization image in `.tdata`/`.tbss`
(`SHF_TLS`), and accesses in the general-dynamic model
(`R_X86_64_TLSGD` + a call of `__tls_get_addr`, the exact sequence the
linker relaxes) from both backends — valid in executables, shared
libraries and libraries loaded with `dlopen`. gcc's own local- and
initial-exec accesses in an executable and frcc's relaxed ones reach the
same instance. Checked by `crates/frc-driver/tests/thread_local.rs`
(object tables against gcc's, gcc↔frcc units with threads, shared
libraries linked and `dlopen`ed, the relaxation). Other object formats
(COFF's `.tls$`/`_tls_index`) are not implemented: a precise error.

### Inline `asm` and `asm` labels (G11)

An `asm` label (`int f(int) __asm__("name");`) makes `name` the symbol of
the declaration, exactly as gcc does — the mechanism behind glibc's
`__REDIRECT` (a header declares `foo` with the label `__foo64`, and calls go
to `__foo64`): objects of both compilers name the same symbol.

For a template, the registers, the frame and the symbols are what gcc
gives it: operands in the registers their constraints allow (an input's
upper bits beyond its size, as in gcc, are not specified), the
callee-saved registers it lists as clobbered (or gets as operands) saved
and restored around it, `rbp` the frame pointer (a template must not
change it; an `rbp` clobber is gcc's error), the direction flag clear, no
red zone, and its relocations (`@PLT`, `@GOTPCREL`, `@tpoff`, absolute
ones) passed to the object unchanged, so it links like gcc's. A template
that calls a function must follow the ABI itself, as with gcc: frcc does
not promise a 16-byte aligned `rsp` at the template with franker-native
(gcc does not either); Cranelift runs it in a trampoline whose `rsp` is
aligned. A flag output (`=@cc…`) is 0 or 1 in all bytes of its object,
which may have any type gcc gives an integer machine mode (integers,
pointers, records and unions by gcc's `compute_record_mode`); `%h` of an
operand in `rsi`/`rdi` is `%si`/`%di`, as gcc prints it. A file-scope `asm`
and any target other than x86-64 ELF are `E0900`. Checked by `crates/frc-driver/tests/inline_asm.rs` (the
relocations in the objects of both backends, a call from a template,
every register taken by operands, outputs to bit-fields, `volatile`
objects and structs) and `tests/programs/65_inline_asm.c` against gcc.

### Transparent unions (G12)

gcc passes an argument whose parameter type is a `transparent_union` as
the union's **first member** would be passed, not by the union's own
classification: `union { struct sockaddr *a; struct sockaddr_in *b; }` is
an INTEGER pointer in `rdi`, `union { short s; unsigned short u; }` a
`short` (frcc's caller extends it to 32 bits, as for a `short` parameter;
gcc's caller does not — measured, gcc 15.2 `-O2` passes the register as
it is — so a callee must not rely on the upper bits, and neither frcc's
nor gcc's does),
`union { struct { float a, b; } s; long l; }` the struct's SSE eightbyte
in `xmm0` — although the union itself is INTEGER. This holds for fixed
and variadic arguments and for unprototyped calls; a transparent union is
**returned** by its own classification, and `va_arg(ap, U)` reads it by
its own classification too (gcc's own `va_arg` does, so for a union whose
first member is classified differently than the union, gcc's caller and
gcc's `va_arg` disagree; frcc follows gcc on both sides). gcc only makes a
union transparent when its first member has the union's machine mode, so
the first member always has the union's size. frcc lowers this in `fn_abi`
(`ArgPass::First`: the first member's value is loaded from the union and
passed as a scalar, or the first member's aggregate classification is
used); the conversion of an argument of a member's type into the union is
done by sema (docs/COMPAT_AUDIT.md §34). A union with a bit-field member
and one of a size no integer mode has (gcc's BLK mode, where the first
member may be smaller) are `E0900`. Checked by
`crates/frc-driver/tests/abi.rs` (`transparent_unions_between_frcc_and_gcc`:
pointer, `const` pointer, `short`, `_Bool`, float-pair struct,
double-pair struct, `__int128` (with a `long double` member) and `char[8]`
first members, a union made transparent in place, nine arguments past the
registers, variadic, a `short` and a `_Bool` first member whose register
has other upper bits; frcc and gcc objects linked in both directions, both
backends), irgen's `transparent_unions_are_passed_as_their_first_member`
(the extension; a union passed through `...` is not a fixed parameter of
the call's signature), `tests/programs/68_transparent_union.c` (also
through a function pointer) and `frc-fuzz --mode abi`.

### glibc's `fpos_t` (G12)

frcc's bundled `<stdio.h>` declares `fpos_t` as glibc does (`struct
_G_fpos_t { long __pos; __mbstate_t __state; }`: 16 bytes, aligned 8);
until G12 it was a `long`, so a structure holding an `fpos_t` and every
`fgetpos`/`fsetpos` buffer differed from gcc's (glibc writes 16 bytes).
Checked by `tests/programs/67_fpos.c`.

### `aligned` typedef variants (G11/G12 closing)

`typedef T N __attribute__((aligned(A)))` of an existing type `T` makes
gcc's variant type (docs/COMPAT_AUDIT.md §35): `T`'s size with alignment
`A`, raised or lowered. As a member it is placed at a multiple of `A`, so
a lowered variant gives members at unaligned offsets (`struct { char c;
size_t_aX x; }`: 9 bytes, `x` at 1, alignment 1); such an aggregate is
MEMORY by the psABI's unaligned-member rule, and a raised one moves the
member and the aggregate's alignment up (`struct { char c; int_a16 x; }`:
32 bytes, aligned 16). A *scalar or record argument of a variant type* is
passed as its type itself (gcc's `ix86_function_arg_boundary` uses the
main variant): an `int` aligned to 16 takes the next 8-byte stack slot,
not a 16-byte aligned one, and so does a 24-byte (MEMORY) struct aligned
to 16 or a variant of that variant aligned back to 8 (gcc's callee copies
an over-aligned one to an aligned place of its own). Checked by
`crates/frc-driver/tests/abi.rs`
`aligned_typedef_variants_between_frcc_and_gcc` (structs with lowered and
raised members by value, variants of `int` and of a struct as register
and stack arguments and as results, 24-byte struct variants aligned to
1, 16 and 8 at offsets 0, 24, 48 and 72 of the argument area, unaligned
loads through a pointer; frcc and gcc objects linked both ways, both
backends, `-O0`/`-O2`) and by `frc-fuzz --mode abi`, which generates
variants of every scalar as members, parameters and return values.

### `alloca` with the Cranelift backend (G11/G12 closing)

Cranelift addresses its frame from `rsp`, so a function compiled by it
cannot move `rsp`. With `alloca` (x86-64 ELF), the function `f` calls a
trampoline `__frcc_alloca.N(size, align, env, site, cont)` (local, machine
code of its own) at each `alloca`: it pushes `rbp`, moves `rsp` down by
the size rounded up to 16 and then to the alignment, and calls the
continuation `f.alloca_cont(env, memory, site)`, a local function holding
the rest of `f`, with `rsp` 16-byte aligned as the psABI requires; it
returns the continuation's result untouched (`rax`, `rdx`, `xmm0`,
`xmm1`, `%st0`) and restores `rsp` from `rbp`. So the stack, from the
caller down, is: `f`'s frame (with the environment block: the values and
slot addresses the rest of `f` needs), the trampoline's 16 bytes, the
memory, the continuation's frame. The memory lives until `f` returns or
`longjmp` leaves it, as with gcc. The trampolines have no unwind
information (as the `asm` and x87 trampolines). A program sees the
difference only through frame addresses: after an `alloca`,
`__builtin_frame_address` and `__builtin_return_address` are refused (a
precise error naming `--backend franker-native`); `va_start` there copies
a `va_list` started by `f` on entry (its register save area is in `f`'s
frame). Checked by `crates/frc-driver/tests/alloca.rs` (gcc's output on
both backends at every level) and `tests/programs/58_alloca_frame_trap.c`.

## Verification

* `crates/frc-irgen/src/abi.rs` — unit tests of the classifier and of
  register exhaustion.
* `crates/frc-driver/tests/abi.rs` — a hand-written FIR module using
  `byval`, two-value returns and `result2`, compiled by both backends at
  `-O0` and `-O2` and linked against a gcc-compiled harness.
* `tests/programs/19_struct_by_value.c` — end-to-end program (both
  backends × `-O0`/`-O2`, output compared with gcc), including libc
  `div`/`ldiv`.
* `crates/frc-driver/tests/x87.rs` — `long double`: a FIR module with
  every `f80` operation and call shape against a gcc harness (franker-native,
  `-O0`…`-O3`, x87 stack depth checked), and C files with `long double`
  parameters among integer/float ones (holes, XMM registers exhausted,
  variadic with stack integers before `long double`s) linked frcc↔gcc in
  both directions at `-O0`/`-O2`, both backends, also native↔Cranelift;
  the same for structs and unions with a `long double` (X87 returns,
  INTEGER and MEMORY unions, 16-byte aligned arguments, `va_arg`).
* `frc-fuzz --mode abi` — random struct/union shapes (scalars including
  `long double`, arrays, nesting, unions, bit-fields; from one byte to
  several hundred bytes; `struct { long double }`, unions of a `long
  double` with itself or an integer; transparent unions, on the union or
  through a typedef, given the union or a member's value, also in the
  variadic part) passed and returned by value,
  with scalar runs that exhaust the integer or SSE registers. The caller
  and the callee are compiled separately and **linked across compilers in
  both directions** (frcc→gcc, gcc→frcc, frcc→frcc; gcc objects at `-O2`)
  for every backend and optimization level; a variadic function reads
  aggregates with `va_arg`, compiled by gcc and by frcc (the frcc one
  linked with the gcc caller and callee). Ten seeds run in `cargo test`.

## Not supported

Rejected with a diagnostic, never miscompiled:

* **Targets other than x86-64 System V** (AArch64, RISC-V, Windows x64):
  passing or returning a struct/union, an `__int128` or a complex value by
  value is an error (`E0900`) for these targets, because the lowering above
  is SysV-specific; so is a complex product or quotient that calls libgcc
  (its result comes back like a complex result). Code that only uses
  pointers to aggregates still cross-compiles.
* **Aggregates larger than 2 GiB** by value (`MAX_BY_VALUE_SIZE`).
* **Floating-point variadic arguments together with a struct passed by value
  in the same call, with the Cranelift backend** (the `%al` thunk does not
  track by-value stack copies). Use `--backend franker-native` (or `auto`).
* **`va_start`/`va_arg` for targets other than x86-64 SysV** (`E0900`).

Not reachable because the frontend lacks the types (sema rejects them):

* vector types (`__m128`/`__m256`, class SSEUP),
* records aligned to more than 16 bytes passed by value (`E0900`,
  docs/C_SUBSET.md). (Packed records and `aligned` typedef variants are
  supported: a member at an unaligned offset makes the aggregate MEMORY,
  above.)

Known gaps in guarantees (documented, not diagnosed):

* The content of padding bytes and of the unused bits of a partial eightbyte
  is unspecified (as in the psABI).
* No unwind information is emitted for the native backend, so C++ exceptions
  cannot propagate through FRC frames.
* Resolved in G12 (docs/COMPAT_AUDIT.md §34): glibc types declared with
  `mode` lost it while frcc did not define `__GNUC__` — `register_t`
  (`<sys/types.h>`) had 4 bytes instead of gcc's 8, `fpu_control_t`
  (`<fpu_control.h>`) 4 instead of 2. frcc implements `mode` and defines
  `__GNUC__` (4.2.1); the types of the 1 033 glibc headers the layout probe
  builds all equal gcc's.
* frcc's bundled `<stdio.h>`, `<stdlib.h>`, `<string.h>`, `<math.h>`,
  `<assert.h>`, … (lib/include) replace glibc's, and they do not follow
  glibc's feature-macro redirections: with `_GNU_SOURCE` (glibc's C23
  mode) gcc's `strtol` is `__isoc23_strtol` (`0b101` is 5), frcc's is
  the old `strtol` (0); likewise `strtoll`, `strtoul`, `sscanf` &
  co. (`__isoc99_`/`__isoc23_`). Headers frcc does not bundle
  (`<inttypes.h>`, `<wchar.h>`) are glibc's and redirect as with gcc
  (found in G12, §34).

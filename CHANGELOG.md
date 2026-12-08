# Changelog

All notable changes to Franker Compiler are documented here. The format is
based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased] — milestone 2, milestone 6 started, milestone 3 (3.1–3.4), milestone 4, milestone 6 backend optimization

### Added
- `benchmarks/tools/patterns.py`: counts of the code patterns of
  `docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md` §4.2 in the `.text` of a
  library, and their change between two builds (`docs/PROFILING.md`).
- Performance harness of `docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md`
  §8, phase 0 of its implementation order (`docs/COMPAT_AUDIT.md` §40,
  `docs/PROFILING.md`): `crates/frc-driver/tests/idioms.rs`, the audit's 11
  idiom probes (rotate, byte-order loads, 64×64→128 multiply,
  multiply-accumulate, tail call, getter, early returns, memory operand,
  `x*3`), each checked against `frcc emit-asm --backend franker-native`
  with a recorded state (all `Missing` today), and each check verified on
  gcc's code; `benchmarks/tools/objcmp.py`, object identity of two build
  trees with the differing ELF sections named;
  `benchmarks/tools/opt_scaling.py`, the optimizer's time per function at
  500–4,000 functions (fails above 1.5× growth) and `optimize` of given
  units against a limit.
- `_Complex`, step G13 stage C2 (`docs/COMPAT_AUDIT.md` §39,
  `docs/ABI.md`, `docs/NATIVE_BACKEND.md`, `docs/C_SUBSET.md`):
  `_Complex long double` results (psABI class `COMPLEX_X87`: the real part
  in `%st0`, the imaginary part in `%st1`) on both backends, so functions
  returning `_Complex long double` can be defined and called (the C
  library's `cexpl`, `csqrtl`, `clogl`, `cpowl`, …), and products and
  quotients of `_Complex long double` values call libgcc's `__mulxc3`/
  `__divxc3`. franker-native returns the pair with `fld` of the imaginary
  part, then the real part, and after a call pops both parts to their
  homes (or drops them), so the x87 stack is empty after every call.
  Cranelift calls such functions through a new trampoline,
  `__frc_x87_call_st01`, that stores `%st0` and `%st1` in the argument
  block (`B_ST1` at 240; stack arguments now at 256), and a definition's
  entry adapter loads both. The stage C1 `E0900`s for these are removed.
  `__STDC_NO_COMPLEX__` is no longer predefined. New bundled
  `lib/include/complex.h`: C11's `CMPLX`/`CMPLXF`/`CMPLXL` with
  `__builtin_complex` (glibc defines them only for gcc 4.7 and later).
  Tests: `tests/programs/71_complex_long_double.c` (37 lines equal to
  gcc's on both backends at every optimization level: results through
  calls, recursion, function pointers and structs, Annex G recovery in
  `__mulxc3`/`__divxc3`, the C library's functions, 60 discarded
  results), more calls between frcc and gcc in `frc-driver/tests/complex.rs`
  (21 lines), the Cranelift trampoline and adapter unit tests.
- `_Complex`, step G13 stage C1 (`docs/COMPAT_AUDIT.md` §38,
  `docs/C_SUBSET.md`, `docs/ABI.md`): `_Complex float`, `_Complex double`
  and `_Complex long double` (also gcc's `__complex__`), imaginary
  floating constants (`2.0i`, `1.5fi`, suffixes `i`/`I`/`j`/`J`),
  `__real__`/`__imag__` (lvalues of a complex lvalue), `~z` (conjugate),
  `__builtin_complex`, `creal`/`cimag`/`conj` and their `f`/`l` forms as
  part accesses, conversions to and from every arithmetic type and
  `_Bool`, `== !=`, `+ - * /` and their compound assignments, `++`/`--`,
  static initializers, `va_arg`, inline `asm` operands. The arithmetic
  is gcc 15.2's (measured): a real operand keeps its domain (`inf * I` is
  `(-nan, inf)`, not `(nan, nan)`), a product of two complex values is
  the textbook formula with `__mulsc3`/`__muldc3` when a part is NaN, a
  quotient by a complex value calls `__divsc3`/`__divdc3`. In irgen a
  complex value is the address of its two parts (`frc-irgen/src/complex.rs`),
  so both backends compile it with no backend change. The x86-64 SysV
  calling convention: `_Complex float` one SSE eightbyte, `_Complex
  double` two, `_Complex long double` arguments in memory (class
  `COMPLEX_X87`); complex values by value on another target are refused
  like structs. Precise `E0900` until stage C2: defining or calling a
  function that returns `_Complex long double` and the `__mulxc3`/
  `__divxc3` products and quotients (results in `%st0`/`%st1`); also
  complex integer types, imaginary integer constants, `_Atomic` complex
  types, `_Imaginary`, and a constant product or quotient of two complex
  values in a static initializer (gcc folds it with correct rounding).
  `__STDC_NO_COMPLEX__` stays defined until C2. OpenSSL's
  `test/rsa_complex.c` (`<complex.h>`) now compiles, which closes the G12
  exception: `make` exits 0. Tests: `tests/programs/70_complex.c` (105
  lines equal to gcc's on both backends at every optimization level),
  `frc-driver/tests/complex.rs` (calls between frcc and gcc in every
  pairing, the target refusal, the `E0900`s), `frc-sema` and `frc-irgen`
  unit tests.
- Code for shared libraries on franker-native (`docs/COMPAT_AUDIT.md` §37,
  `docs/NATIVE_BACKEND.md`): `frcc build --shared-pic` (gcc's `-fPIC`;
  `CodegenOptions::shared_pic`) reaches the unit's symbols another module
  can preempt — global with default visibility (weak and tentative ones
  too), and protected data — through the GOT, as gcc 15.2 does
  (measured); `static`, hidden and internal symbols and the address of a
  protected function stay direct. The default stays code for an
  executable (gcc's `-fPIE`), which `ld -shared` refuses. `frcc-cc` maps
  `-fPIC`/`-fpic` to it for both backends (before: an error with
  franker-native), and the last of `-fPIC`/`-fPIE`/`-fno-pic`/`-fno-pie`
  counts, as with gcc. OpenSSL's default configuration (shared libraries,
  modules) now builds with franker-native: `make run_tests` PASS (382 ok,
  32 skipped by OpenSSL, 0 failed); a manual build guide with the checks
  of which backend built the libraries is `docs/OPENSSL_FRANKER_NATIVE.md`.
  `frc-fuzz --levels` takes
  `+pic` (`o2+pic`): `--shared-pic` code, linked with `-Wl,--no-relax` so
  that its GOT loads stay loads.
- OpenSSL `openssl-master` (`docs/COMPAT_AUDIT.md` §36,
  `docs/reports/2026-12-05-openssl-master.md`): gcc's preprocessor and
  dependency options, so that OpenSSL's default `./Configure` recognizes
  frcc as gcc-compatible and tracks header dependencies:
  - `frcc preprocess --dump-macros` (`frcc-cc -dM -E`): a `#define` line
    per macro defined at the end of the unit, sorted;
    `-dM -E -x c /dev/null` gives Configure `__GNUC__` (before: an error,
    so `makedepend` was "unavailable" and no header dependency was
    tracked).
  - `frcc build --dep-file F` with `--dep-target`, `--dep-no-system`,
    `--dep-phony` (`frcc-cc -MD`/`-MMD` with `-MF`, `-MT`, `-MQ`, `-MP`):
    a make rule `object: source header…` from the files `#include` read,
    in the order of first inclusion, named as gcc 15 names them (each
    spelling once, another spelling of a file again unless `#pragma once`
    skipped it, no leading `./`); `-MMD` leaves out system headers; no
    rule for a unit with errors. The preprocessor records the files it
    includes (`Dependencies::included`).
  - `frcc-cc -E` (one input, `-o` or standard output) and `-P`: `frcc
    preprocess`, without line markers. `-M`, `-MM`, `-S`, other `-d…`
    remain errors, as do `-MF`/`-MT`/`-MQ`/`-MP` without `-MD`/`-MMD`.
- Closing G11/G12 (`docs/COMPAT_AUDIT.md` §35; the three limits that kept
  OpenSSL's `__GNUC__` paths from building):
  - gcc's *variant types*: `aligned` on a typedef of an existing type
    (`typedef size_t size_t_aX __attribute__((aligned(1)))`) gives the
    type's size with that alignment, raised or lowered, compatible with
    the type; members, objects and array elements of it have that
    alignment, arguments of it are passed as the type itself (gcc's
    `ix86_function_arg_boundary`), a redefinition with the other variant
    keeps the first, and arrays have gcc's two errors. On `void` or a
    function type: `E0900`. Sema's `TypeCtx::aligned_variant` /
    `main_variant`. An object declared more than once has the largest
    alignment of its declarations' types (gcc's `merge_decls`:
    `extern int m; extern i16a m;` is aligned to 16), and its type is
    gcc's composite: the first declaration's, or the complete array of
    the two (`extern int a[]; extern A32 a;` has `A32`'s alignment).
    `frc-fuzz --mode abi` generates variants of every scalar (aligned 1 to
    16) as members, parameters and return values.
  - Inline `asm` templates that align their code (`.align`, `.p2align`,
    `.balign`, with fill and maximum skip): the statement starts at a
    multiple of the largest alignment in it and the function is aligned at
    least as much, on both backends (was `E0900`).
  - `alloca` (`__builtin_alloca`, `__builtin_alloca_with_align`) with the
    Cranelift backend on x86-64 ELF (was refused): the function is split
    at each `alloca` into a head and a continuation that runs above the
    new memory, through a trampoline that moves `rsp`
    (`frc-backend-cranelift/src/alloca.rs`); any power-of-two alignment;
    `va_start` after an `alloca` works; `__builtin_frame_address` and
    `__builtin_return_address` after one are a precise error naming
    `--backend franker-native`.
  - With them OpenSSL builds under the default `__GNUC__` 4.2.1 (1828 of
    1829 C files, links, `make test` PASS). G12 is closed (2026-12-05, the
    user's decision) with one exception: `test/rsa_complex.c` still fails
    (`_Complex`, `E0900`, outside ETAP 2), so OpenSSL's `make` exits 2.
- Step G12 of `docs/COMPAT_AUDIT.md` (`__GNUC__`, §34): frcc defines
  `__GNUC__` 4, `__GNUC_MINOR__` 2, `__GNUC_PATCHLEVEL__` 1 and
  `__GNUC_STDC_INLINE__` (gcc 4.2.1, the version clang claims; measured
  over glibc's 1334 headers that gcc compiles alone: 4.2.1 is the only
  version that makes none fail — 4.3, 7.0 and 15.2 break 9, 2 and 52, and
  `__OPTIMIZE__` 49 more), so glibc and programs take their GNU paths
  (`register_t` has gcc's 8 bytes). Before it: gcc's `mode` attribute
  (integer, `SF`/`DF`/`XF` and pointer modes on typedefs, objects,
  members, bit-fields, parameters, type names and enumerations, with
  gcc's errors; vector and `TF`/`HF`/`BF` modes, and `mode` on a
  declaration of an enumerated type, are `E0900`); gcc's
  `transparent_union` (on a union or a typedef, gcc's mode check and
  warnings; an argument of any member's type converted with gcc's rules
  and passed as the first member — glibc's `__SOCKADDR_ARG`); gcc's
  `__FUNCTION__` and `__PRETTY_FUNCTION__` (`"top level"` outside a
  function). `frc-fuzz --mode abi` generates transparent unions. The
  bundled `<stdio.h>` has glibc's 16-byte `fpos_t`.
- Step G11 of `docs/COMPAT_AUDIT.md` (inline `asm`, §33): basic and
  extended `asm` statements with gcc's syntax, constraints (register
  classes and fixed registers, `m`, `g`, immediates with their ranges,
  matching and named operands, `=@cc` flag outputs of every type gcc takes
  by its machine mode, alternatives, early clobbers), operand codes (`%h`
  of rsi/rdi as gcc prints it), clobbers, `%=` and `asm goto` (also with
  outputs, valid on every way out), with gcc's errors and messages (an
  input tied to a memory output must name that output's object, as in gcc);
  explicit register variables as operands; `asm` labels on declarations
  (glibc's `__REDIRECT`: the symbol name, declarations merged by symbol;
  a label after the declarator's attributes is gcc's syntax error — frcc
  accepted it until the gcc probe comparison found it).
  FIR `asm` instruction (text format, verifier; never removed, merged or
  moved; a call for the alias analysis); `frc_ir::asm::allocate` gives the
  operands their registers for irgen and both backends; the templates of a
  module are assembled by one run of the GNU assembler (`as --64` or
  `FRCC_AS`), its errors reported at the statement and template line.
  franker-native splices the machine code into the function (a clobber
  point for the allocator, operands through an asm area of the frame,
  callee-saved registers saved around it); Cranelift calls a local
  trampoline per statement. `E0900`: file-scope `asm`, targets other than
  x86-64 ELF, x87/MMX/AVX-512-mask/`A` operands, 16-byte register operands
  and flag outputs, templates that leave their section or emit anything
  outside it, align, define global symbols, change a symbol outside the
  statement (`.globl`, `.weak`, `.symver`, `.hidden`, `.type`, … — found by
  mutation testing: the assembler's object kept no trace of some of them,
  and they were dropped) or refer to their own address absolutely or to
  another statement's label; Cranelift refuses templates that name
  `rsp`/`rbp` (precise error). `frc-fuzz` adds `asm` statements to half of
  its diff programs.
- Step G10 of `docs/COMPAT_AUDIT.md` (thread-local storage): C11
  `_Thread_local` and GNU `__thread` (with gcc's ordering rules and errors)
  on file-scope, `static`/`extern` block-scope objects and static locals; a
  `thread_local` flag on FIR globals (text format, verifier: no initializer
  may hold a thread-local address); ELF TLS in both backends — `STT_TLS`
  symbols, `.tdata`/`.tbss` (`WAT`), the general-dynamic access sequence
  (`R_X86_64_TLSGD` + `__tls_get_addr`, relaxed by the linker in
  executables, valid in shared libraries and with `dlopen`); `section` on
  thread-local objects (franker-native). `tls_model`, non-ELF/non-x86-64
  targets and `section` with the Cranelift backend are precise errors.
  `frc-fuzz` makes some globals thread-local in diff mode.
- Step G9 of `docs/COMPAT_AUDIT.md` (atomics): FIR atomic instructions
  (`atomic_load`, `atomic_store`, `atomic_rmw`, `atomic_cas`, `fence`,
  `compiler_fence`) with memory orders, barriers for every memory
  optimization, lowered by both backends (franker-native: `mov`/`xchg`/
  `lock xadd`/`lock cmpxchg`/`mfence` by order; Cranelift: sequentially
  consistent); the GNU `__atomic_*` and `__sync_*` builtins; C11 `_Atomic`
  (qualifier and `_Atomic(T)`) on integers, pointers, `float` and `double`;
  `<stdatomic.h>`; gcc's `__ATOMIC_*`/`__GCC_ATOMIC_*` macros.
  `__STDC_NO_ATOMICS__` is no longer defined.
- Step G8 of `docs/COMPAT_AUDIT.md`: GNU `__int128` and `unsigned __int128`
  (also `signed __int128`, `__int128_t`, `__uint128_t`, `__SIZEOF_INT128__`):
  16 bytes aligned to 16, every operator and conversion, constants folded at
  128 bits, static data, the SysV calling convention (two registers or the
  stack 16-byte aligned, `rax:rdx`, `va_arg`), `switch`; division and
  floating conversions through libgcc as with gcc. FIR gets no 128-bit type:
  irgen works on the two 64-bit halves (`frc-irgen/src/wide.rs`), so the
  optimizer and both backends are unchanged. `frc-fuzz` generates
  `__int128` expressions (diff mode) and parameters/members (abi mode).
- Step G7 of `docs/COMPAT_AUDIT.md` (GNU C builtins): the bit operations
  (`__builtin_clz`/`ctz`/`popcount`/`parity`/`ffs`/`clrsb`, `bswap16/32/64`;
  constants fold in constant expressions), overflow-checking arithmetic
  (`__builtin_{add,sub,mul}_overflow`, `_p` and typed forms), `alloca`
  (`alloca.h`; franker-native only, Cranelift says so precisely),
  `__builtin_frame_address`/`return_address`, `__builtin_trap`/`unreachable`,
  `offsetof`, `types_compatible_p`, `choose_expr`, `constant_p`, `expect`,
  `assume_aligned`, `prefetch`, `huge_val`/`inf`/`nan`, the
  `__builtin_<libc function>` aliases, `__has_builtin`/`__has_attribute`
  (one table shared by the preprocessor and sema). New FIR instructions
  `clz`/`ctz`/`popcnt`/`bswap`, `frame_addr`, `return_addr`, `alloca` and the
  terminator `trap` (verifier, text format, optimizer, both backends; the
  native backend expands the bit operations into baseline integer code).
- Step G6 of `docs/COMPAT_AUDIT.md` (GNU C expressions): `typeof`/
  `__typeof__`/`__auto_type`, statement expressions, `a ?: b`, case ranges,
  designator ranges, a cast to a union, arithmetic on `void *` and function
  pointers, labels as values and computed `goto` (labels are per-function
  integers, not code addresses); nested functions are a precise `E0900`.
- `symbol_tables_are_as_documented` (`tests/symbols.rs`): the G4 symbol
  table and sections checked against gcc 13's documented rules for both
  backends, reading the ELF directly (no gcc, no readelf).
- Step G5 of `docs/COMPAT_AUDIT.md` (GNU C): `noreturn`/`_Noreturn` (code
  after the call is unreachable), `noinline`, `always_inline`, `const`
  and `pure` (FIR call effects: alias analysis, LICM, removal of unused
  calls), `cleanup` (calls on every way out of the scope), and gcc's
  default diagnostics for `deprecated`, `unavailable`,
  `warn_unused_result`/`nodiscard`, `nonnull`, `format(printf|scanf)`;
  `unused`/`maybe_unused`/`used` silence `frcc analyze`'s unused lints.
  glibc's empty `__attribute__` macro no longer removes them. The bundled
  `exit`, `_Exit`, `abort` and `__assert_fail` are `_Noreturn` (C11
  7.22.4).
- Step G4 of `docs/COMPAT_AUDIT.md` (GNU C): symbol attributes `weak`,
  `alias`, `visibility`, `section`, `used`, `constructor`, `destructor`
  (with priorities), `#pragma weak` and `#pragma GCC visibility
  push/pop`; FIR symbol attributes, aliases and constructor/destructor
  lists; ELF output equal to gcc's symbol table on both backends.
- `scripts/frcc-cc` (`docs/FRCC_CC.md`): a gcc-compatible command line
  for `frcc build` — `-I`/`-D`/`-U` in both spellings, quoting, `-c`/`-o`,
  several inputs, linking through the system driver, assembler sources to
  the system compiler, an error for every option it cannot honour.
  OpenSSL 4.1 with `make -j4`: 1 795 of 1 796 C objects.
- Step G3 of `docs/COMPAT_AUDIT.md` (GNU C): `__attribute__((…))` parsed in
  every position gcc accepts (hints accepted without effect, other
  attributes `E0900`); `packed`, `aligned` and `_Alignas` with gcc 13's
  layout (records, members, objects, the typedef of an anonymous struct);
  `#pragma pack` (`push`/`pop`); bit-fields of packed records through
  access windows; objects aligned beyond 16 bytes on the stack (both
  backends); glibc's empty `__attribute__` macro no longer removes
  `packed`/`aligned`, so `struct epoll_event` (12 bytes) and
  `__pthread_unwind_buf_t` (alignment 16) match gcc.
- Step G2 of `docs/COMPAT_AUDIT.md` (GNU C): the keyword spellings
  `__signed__`, `__inline__`, `__restrict__`, `__const__`, `__volatile__`,
  `__alignof__` (and without trailing underscores; `__alignof__` of an
  expression), `__extension__`; zero-length arrays (layout and SysV
  classification as gcc's); enumerators outside `int` (`EPOLLET = 1u <<
  31`); `_Pragma`; `__has_include`, `__has_include_next`.
- Step G1 of `docs/COMPAT_AUDIT.md` (ETAP 2, GNU C): `__STDC_NO_ATOMICS__`,
  `__STDC_NO_COMPLEX__`, `__STDC_NO_VLA__` (C11 6.10.8.3; OpenSSL now
  takes its non-`<stdatomic.h>` path); `posix_memalign`, `secure_getenv`
  (`_GNU_SOURCE`), both flavours of `strerror_r` (chosen as glibc
  chooses), `gmtime_r`, `localtime_r`, `isascii` and `toascii` in the
  bundled headers.
- `long double` values (step L4 of `docs/COMPAT_AUDIT.md`): `L` constants
  (exact), arithmetic, comparisons, conversions, assignments, calls and
  definitions with `long double` parameters and results (SysV class X87),
  variadic calls and `va_arg`, compiled by franker-native with x87 code
  (`emit/x87.rs`; encoder checked against GNU `as`, results bit for bit
  against gcc, both link directions). The Cranelift backend refuses
  `long double` code with a precise error (`frc_codegen::refuse_f80`).
  Step L5: the Cranelift backend compiles `long double` too (`i128`
  values, x87 helper functions, a SysV call trampoline and entry adapters
  for the X87 convention; `frc-backend-cranelift/src/x87.rs`), checked
  against gcc and against franker-native in both link directions; the
  refusal remains for targets other than x86-64. Step L6: structs and
  unions containing a `long double` passed and returned by value (SysV
  classes X87/X87UP: `%st0` returns, 16-byte aligned memory arguments,
  FIR `byval(N, 16)`, `va_arg`); `frc-fuzz --mode abi` generates
  `long double`s and found two classification bugs on the way (merge
  rule order, members classified on their own), fixed. Step L7: `long double` in constant expressions and
  static initializers (`ConstValue::LongDouble`, x87 rounding, gcc's
  saturation), `strtold` in the bundled `<stdlib.h>`, `long double` in the
  differential fuzzer; `frc-sema/src/ldouble.rs` and its `E0900` are gone.
  The bundled `<math.h>` declares the `long double` functions of libm.
- FIR `f80` values (step L3 of `docs/COMPAT_AUDIT.md`): constants
  (`fconst.f80 x87:…`), arithmetic, comparisons, conversions, memory,
  `select`; `const-fold`/`sccp` fold them with x87 results (`frc-float`),
  never in `f64`; `mem2reg` zero, `cse`/`ipcp` constants.
- Crate `frc-float` (step L2 of `docs/COMPAT_AUDIT.md`): exact x87 80-bit
  arithmetic, comparisons and conversions, and correctly rounded parsing
  of C floating literals into `float`, `double` and `long double`,
  checked bit for bit against the x87 unit and glibc (`tests/x87.rs`).
- `long double` as a type (step L1 of `docs/COMPAT_AUDIT.md`): a distinct
  type with gcc's x86-64 layout (16 bytes, alignment 16) in declarations,
  typedefs, records, arrays, pointers and function declarations; FIR type
  `f80` in the signatures of declared functions (verifier and code
  generation refuse its values); every use of a `long double` value is a
  precise `E0900` (`frc-sema/src/ldouble.rs`), never a `double`.
  Predefined `__SIZEOF_LONG_DOUBLE__` and the `__FLT_*__`/`__DBL_*__`/`__LDBL_*__`
  characteristics, so gcc's `<float.h>` works. glibc headers that declare
  `long double` functions now compile (OpenSSL: the four files stopped by
  `typedef long double _Float64x;` compile).
- Code generation found by profiling zlib and by a code-quality audit
  (`docs/CODEGEN_AUDIT.md`, 2026-11-21): `&&`/`||`/`!` in conditions as
  branches, blocks in emission order (irgen); the vectorizer takes
  bottom-tested counted loops, loops walking down and the saturating
  subtraction idiom (new FIR `usub_sat`, `psubusw`); division and
  remainder by constants without `div` (i32 magic numbers, signed powers
  of two); `sqrt`/`sqrtf` as the new FIR `fsqrt` with a library slow path
  for `errno`; every loop rotated for the Cranelift backend; small
  conditional diamonds as `select` (`select-form`) and `cmp; cmovcc` in
  franker-native (benchmark `branchy`); redundant loads and
  store-to-load forwarding across blocks in `cse`.
  franker-native: `rcx` and `rdx` allocatable (12 GPRs; fixed intervals
  at variable shifts and divisions, `FRCC_DISABLE_PASSES=alloc-rcx-rdx`),
  branch alignment against the JCC erratum, parameters in
  their ABI registers, `cmp r, 0` → `test`/nothing, `movaps` for float
  register copies and `xorps` against false dependencies, no `and` before
  32/64-bit variable shifts, repeated-copy peephole. Benchmarks `lz`,
  `fp`, `ptrs`, `interp`; `runtime.sh GCC_ALSO=-O3`.
- Variadic function definitions: `<stdarg.h>` (`va_start`, `va_arg` of
  scalars, doubles and structs/unions by value, `va_end`, `va_copy`) with
  the x86-64 SysV `va_list`, in both backends (new FIR instruction
  `va_start`). `frc-fuzz --mode abi` also links an frcc-compiled `va_arg`
  function with gcc code.
- Cranelift backend: floating-point arguments to variadic functions
  (`printf("%f")`) through a thunk that sets `%al`.
- The SQLite 3.55 amalgamation and its shell compile, link and pass a
  comparison against a gcc build (both backends, `-O0`/`-O2`).
- `#include_next` with GCC's search-continuation semantics; every open
  file records the search-path entry it was found in. The driver detects
  the host's header directories (GCC's internal headers, the directory
  `gcc -print-file-name=include` names, found from the installation
  layout without running GCC on every command, `/usr/local/include`,
  `/usr/include/<arch>-linux-gnu`, `/usr/include`) and searches them after
  `lib/include` (`$FRC_HOST_INCLUDE_DIRS` overrides; `frcc doctor` lists
  them; part of the incremental cache key).
- Vectorization of loops with several element sizes (i8–i64, f32/f64:
  `widen`/`narrow` lane conversions in FIR), compares and selects as
  masks, if-converted conditional bodies and reductions under a condition;
  loads of invariant addresses hoisted out of vector loops. New `mixed`
  benchmark −63 % (franker-native) / −75 % (Cranelift).
- `-m avx2`: 256-bit vectors (opt-in; the default stays SSE2), VEX
  encoding in franker-native, two 128-bit halves in Cranelift.
- `frc-fuzz --mode print`; the generator emits loops over u8–u64 arrays
  with conversions and conditions; `--levels` accepts `+avx2`.
- Vector reductions: the vectorizer takes integer `add`/`sub`/`and`/`or`/
  `xor` reductions (i32/i64) with a new FIR instruction `reduce`, in both
  backends (franker-native also moves 128-bit block parameters). New
  `reductions` benchmark −69 % (franker-native) / −71 % (Cranelift).
  `frc-fuzz` now generates vectorizable array loops.
- Loop and memory optimizations (`docs/OPTIMIZER.md`): type-based alias
  analysis (C's strict aliasing; `FRCC_DISABLE_PASSES=tbaa` turns it off),
  loop rotation in FIR, store promotion, induction-variable widening,
  partial unrolling, and SSE2 loop vectorization with run-time alias
  checks (vector types in FIR, both backends). Native `matmul` −40 %, the
  new `kernels` benchmark −65 %.
- franker-native writes unwind information: an FDE in `.eh_frame` for every
  function, exact at every instruction (prologue, epilogues, mid-function
  returns). `backtrace()`, profilers and debuggers unwind through frcc
  frames, and C++ exceptions cross them. `FRCC_DISABLE_PASSES=unwind`
  leaves it out.
- franker-native loop rotation: loops are emitted with the test at the
  bottom, inner loops first, the exit after the test (one branch per
  iteration instead of two). `FRCC_DISABLE_PASSES=loop-rotation`.
- Milestone 6, franker-native code quality (`docs/NATIVE_BACKEND.md`):
  register allocation on live ranges with holes (active/inactive linear
  scan), spill choice by loop-weighted use density, move coalescing
  (two-address results, commutative operand swap, block parameters ↔
  arguments), values kept in caller-saved registers across calls and saved
  around them when cheaper (floats included), rematerialization-aware
  spilling of float and 64-bit constants; addressing-mode selection
  (`[base + index*scale + disp]`) and load + extension fusion
  (`movzx`/`movsx` from memory); short branches by branch relaxation
  (byte-identical to GNU `as`); a peephole pass. Native `.text` of the
  benchmark and end-to-end programs at `-O2`: −19.5 % against milestone 4.
- `FRCC_DISABLE_PASSES` also turns off the native backend's optimizations
  (`peephole`, `short-branches`, `fold-addresses`, `fuse-loads`, `remat`,
  `split-calls`, `coalesce`).
- End-to-end program `22_backend_regalloc.c`.
- Milestone 4 (optimizer depth, `docs/OPTIMIZER.md`): loop analysis with
  preheaders; pointer provenance, escape analysis of stack slots and alias
  queries; passes `sroa` (scalar replacement of aggregates), `licm`,
  `strength-reduce`, `unroll` (full unrolling of counted loops), and module
  passes `inline`, `ipcp` (interprocedural constant propagation) and
  `globaldce`. New `-O1`/`-O2`/`-O3`/`-Os`/`-Oz` pipelines with per-level
  growth limits (`GrowthLimits`); `-O3` and `-Os`/`-Oz` now differ from
  `-O2`.
- `ModulePass` and `PassManager::add_module`; cleanups after module and
  loop passes run only on changed functions.
- `FRCC_DISABLE_PASSES=a,b`: leave passes out of the standard pipelines
  (debugging aid).
- `frc-fuzz --levels all|o0,o1,…`: differential fuzzing at every level.
- `benchmarks/runtime.sh`: run time across several code layouts and code
  size, against an older compiler and gcc.
- End-to-end program `21_optimizer_depth.c`; every end-to-end program also
  runs at `-O1`, `-O3`, `-Os` and `-Oz` with both backends.
- Incremental compilation: `frcc build --incremental` reuses objects from a
  content-addressed cache (`--cache-dir`, `$FRCC_CACHE_DIR`,
  `~/.cache/frcc`) when the compiler, the options, the source, every
  included header and every header search miss are unchanged; replays the
  diagnostics; never caches failures or units using `__DATE__`/`__TIME__`.
  Atomic writes, checksummed files, safe for concurrent builds.
  `frcc cache stats|clean [--max-size]|verify`. New crate
  `frc-incremental`; `docs/INCREMENTAL.md`.
- The optimizer runs the pipeline for several functions at the same time
  (the same thread budget as units and code generation); the optimized
  FIR is identical for every number of threads. `emit-ir` accepts `-j`.
- `frcc profile FILE`: every phase (min/median/max of `--runs`), every
  optimizer pass, the slowest functions to optimize and to compile, peak
  RSS. `--stats` reports `optimize_threads` and `cache`.
- `benchmarks/tools/allocprof.py` (allocation counts and the functions
  responsible, via `LD_PRELOAD`), `benchmarks/startup.sh` (startup time
  budget); `docs/PROFILING.md`.
- The preprocessor reports what a unit depended on
  (`Preprocessor::preprocess_with_dependencies`).
- Parallel code generation inside a translation unit, in both backends:
  the machine code of the functions of a unit is generated on several
  threads; object files, listings and errors are identical for every
  thread count and identical to what the compiler produced before
  (`docs/PARALLEL.md`).
- `-j N` of `frcc build` is one thread budget for translation units and
  for the functions of a unit (never more than `N` working threads);
  `frcc emit-object`, `emit-asm` and `stats` accept `-j N`.
- `--stats` reports `codegen_threads` per unit and the build's `threads`.
- Crate `frc-parallel` (the former `frc_driver::parallel`, still
  re-exported under that name): `Threads` (shared budget), `run_workers`,
  `run_here`, `JobPanic::resume`; `frc_codegen::compile_functions`,
  `CodegenOptions::threads`.
- `frc-fuzz --mode diff` also checks that the object generated on one
  thread equals the one generated on four; `benchmarks/function_codegen.sh`.
- Parallel builds are specified and tested (`docs/PARALLEL.md`): objects,
  executable, diagnostics and exit status of `frcc build` are identical
  for every `-j N`; every unit is compiled even after another one failed;
  a failed build writes nothing. `frc_driver::parallel` (`run_ordered`,
  `run_on_compiler_stack`).
- A panic while compiling one unit is reported as `internal compiler error
  while compiling '<file>'` (exit status 3) and no longer aborts the other
  units of the build.
- Nesting limit of 2048 syntax-tree levels (`frc_parser::MAX_NESTING_DEPTH`)
  with a diagnostic instead of a stack overflow; see `docs/C_SUBSET.md`.
- `--stats` reports the number of jobs; `benchmarks/parallel_build.sh`
  measures build scaling.
- Structs and unions passed and returned by value following the x86-64
  SysV ABI (eightbyte classification, register/stack placement, hidden
  return pointer), in both backends; member access on struct rvalues and
  struct-valued `?:`. See `docs/ABI.md`.
- FIR: `byval(N)` parameters, a second return value (`-> T, U`, `ret v, w`)
  and the `result2` instruction; verifier, printer and parser support.
- `frc-fuzz --mode abi`: ABI differential fuzzing that links gcc- and
  frcc-compiled objects in both directions; frontend-robustness fuzzing
  also mutates struct-by-value programs.
- Benchmark `struct_abi` (call-heavy struct passing).
- FIR: volatile loads/stores, debug info (slot names, source locations),
  text parser with exact round trip, `frcc fir`, `--verify` alias,
  FileCheck-style tests in `tests/fir/`.
- Optimizer: mem2reg, SCCP, CSE with load forwarding, DSE, instcombine,
  dead block parameters; jump threading and linear block merging in
  simplify-cfg. -O1/-O2 pipelines rebuilt around them.
- C: bit-fields (GCC layout), anonymous struct/union members, flexible
  array members, compound literals; float arguments to variadic calls.
- `frcc analyze` with confirmed/potential classification and JSON output.
- `frc-backend-native`: Franker's own x86-64 backend (experimental) and
  `--backend cranelift|franker-native|auto`.
- `frc-fuzz`: differential fuzzing against gcc and frontend robustness
  fuzzing; short campaigns run in `cargo test`.
- Cranelift is built with x86, arm64 and riscv64 so `--target` cross
  compilation to object files works.

### Changed
- Code generation, phase 2 of `docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md`
  (`docs/COMPAT_AUDIT.md` §41):
  - franker-native's peephole removes the 64-bit `mov b, a` after a
    64-bit `mov a, b` (audit S3a), mostly `call; mov r, rax; mov rax, r`.
    OpenSSL libcrypto: 3,998 fewer instructions (12.0 KB of code), `.text`
    −6.3 KB after function alignment; libssl 534 fewer. Cranelift output
    is unchanged.
  - Integer constants in FIR are canonical (the low bits sign-extended;
    the verifier checks), so `and x, 0xffffffffu` folds. `instcombine`
    makes `zext(trunc x)` an `and` with a mask and drops a mask whose bits
    are known zero; both backends lower such masks as `movzx`/`mov r32`.
    franker-native writes narrow constants with `mov r32, imm32` and
    coalesces extensions and truncations after the ABI hints
    (`FRCC_DISABLE_PASSES=coalesce-casts`). Audit R6. OpenSSL libcrypto on
    franker-native: 9,741 fewer instructions, `.text` −45.5 KB (libssl
    −7.6 KB); on Cranelift `.text` −4.4 KB (libssl −2.1 KB). Found on the
    way and fixed: an overflow in the new mask rule (debug builds
    panicked on `and.i64 x, -1`).
  - franker-native emits `bswap r32/r64` and `rol r16, 8` for
    `__builtin_bswap16/32/64` instead of expanding them into shifts and
    masks (`bswap64`: one instruction instead of 20). Audit R2a. OpenSSL's
    objects are unchanged (its x86-64 byte swaps are inline `asm`).
  - `instcombine` folds loads from `static const` tables at constant
    indexes into the values they read (not from exported, imported, weak,
    thread-local or writable globals, nor volatile loads, pointers or
    bytes of a relocation). Audit R7. Keccak's C `Round`: 582 → 353
    instructions, the 24 tests of its rotation counts gone. For that the
    front end now marks an array of `const` elements as a `const` object
    (C11 6.7.3p9; it looked only at the array type's own qualifiers): such
    tables move from `.data` to `.rodata`/`.data.rel.ro`, on both
    backends, as with gcc. OpenSSL libcrypto `.data` 715,596 → 5,560 B;
    `.text` −10.6 KB (franker-native), −18.2 KB (Cranelift). franker-native
    makes a GNU `section("s")` that holds constant data with relocations
    `WA` (it was `A`: text relocations in a shared library), as gcc -fPIC
    and Cranelift do.
  - A compare tested by branches in several blocks is no longer
    `setcc` + `test r8, r8` at each: franker-native recomputes it at each
    branch when its operands are live there anyway (`compares::run`,
    `FRCC_DISABLE_PASSES=remat-compares`), a branch on a compare that is
    also kept as a value reads the `cmp`'s flags (`branch-flags`), and the
    peephole's `cmp r, 0` removal looks past block labels. `instcombine`
    compares `a` with `b` instead of `a - b` with zero when nothing else
    uses the difference (both backends). Audit R8. OpenSSL libcrypto on
    franker-native: `setcc; test` 826 → 156, 3,081 fewer instructions,
    `.text` −11.4 KB (libssl: 665 → 94, −1,584, −4.9 KB); Cranelift
    libcrypto `.text` −48 B, libssl unchanged.
- Code generation, phase 6 of `docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md`
  (`docs/COMPAT_AUDIT.md` §45):
  - Loads in ALU instructions. franker-native makes a non-volatile load
    whose only use is the next instruction (constants aside) that
    instruction's memory operand: `add`/`sub`/`and`/`or`/`xor`/`imul` of
    32 or 64 bits with the load second (or first, swapped, when the
    operation commutes), and compares of any width with the load on
    either side (`cmp r, [m]`, the new `cmp [m], r`, `cmp [m], imm`)
    (`FRCC_DISABLE_PASSES=alu-loads`). Not with a constant operand,
    narrower operations, `sub` with the load first, or in carry chains. A
    path that would read such a load from a register fails the function
    with an internal error. Audit R5. OpenSSL on franker-native: libcrypto
    instructions −10,425, loads −11,061 (from the stack −2,099), `test`
    −5,662, `.text` −25.5 KB (−0.54 %); libssl −9.4 KB; `no-asm` libcrypto
    −26.0 KB (`AES_encrypt` 418 → 362 instructions). Cranelift unchanged.
    Probe `xor5` `Done`. New `crates/frc-backend-native/tests/alu_loads.rs`
    and `tests/programs/80_alu_loads.c`. The first version also fused a
    load followed by a compare of other values (45 OpenSSL objects failed
    to compile; with a store before the real use it was wrong code); fixed
    before validation, both shapes are tests.
  - Reloads reused. franker-native's peephole follows, through
    straight-line code, which registers still hold a spill slot's value
    (loaded from it, stored to it, or copied from such a register): a later
    load of the slot is removed or becomes a register copy, and a store of
    that value back to its slot is removed
    (`FRCC_DISABLE_PASSES=reload-reuse`). The knowledge ends at a write of
    the register, a store that may overlap the slot, a call, inline `asm`,
    and any label something jumps to (jump-table targets included).
    Audit R4a. OpenSSL on franker-native: libcrypto stack loads −2,386
    (−5.2 %), instructions −3,342, `.text` −23.0 KB (−0.49 %), no function
    grew; libssl −3.7 KB; `no-asm` libcrypto −20.1 KB
    (`sha256_block_data_order` stack loads 152 → 121). Cranelift unchanged.
    New `tests/programs/81_reload_reuse.c`.
- Code generation, phase 5 of `docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md`
  (`docs/COMPAT_AUDIT.md` §44):
  - Epilogues. franker-native leaves out the `lea rsp, [rbp-8k]` of an
    epilogue when rsp is already there (no `alloca`, nothing subtracted by
    the prologue) and ends a frame that saves no other register with
    `leave` (`FRCC_DISABLE_PASSES=short-epilogues`); a function whose
    epilogue takes 6 bytes or more emits it once, and its other returns
    jump to it (`shared-epilogues`). The unwind rows know `leave`. The
    peephole's `mov r, 0` → `xor` now looks past labels for a reader of
    the flags (the shared epilogue starts with one). Audit S1a. OpenSSL
    on franker-native (default configuration): libcrypto `ret` 25,994 →
    15,636, 74,270 fewer instructions, `.text` −138.6 KB (−2.8 %); libssl
    `.text` −46.3 KB (−3.9 %); `no-asm` libcrypto −137.4 KB. Cranelift
    unchanged.
  - Tail calls. At `-O1` and above, franker-native ends a block whose
    call's result the function returns unchanged (or a call in a function
    that returns nothing) with the epilogue and `jmp callee` (`jmp r11`
    for a pointer; `FRCC_DISABLE_PASSES=tail-calls`): only register
    arguments, one result that is not a vector or `long double`, nothing
    saved around the call, no stack slot whose address escapes, no
    `alloca`, `va_start` or call to `setjmp`-like functions, and only where
    the code does not grow (an epilogue under 6 bytes, or the function's
    only return). The unwind rows and the peephole treat the jump as a
    return. Audit S2. OpenSSL on franker-native: 3,143 tail jumps, libcrypto
    `ret` 15,636 → 11,915, `.text` −13.0 KB; libssl −1.9 KB; `no-asm`
    libcrypto −12.9 KB. Cranelift unchanged. `tests/programs/58` no longer
    relies on a call in tail position keeping its frame (gcc -O2
    `-fno-omit-frame-pointer` printed the other answer too);
    `tests/programs/23` single-steps through two tail calls; new
    `tests/programs/79_tail_calls.c`.
  - Functions without a frame. At `-O1` and above, franker-native emits
    no `push rbp; mov rbp, rsp` for a function that needs no frame (no
    stack slot, spill slot, callee-saved register, `long double`,
    `va_start`, `alloca`, inline `asm`, stack parameter, frame or return
    address builtin, thread-local access, and no call but tail calls):
    its returns are bare `ret`s, its tail calls bare `jmp`s
    (`FRCC_DISABLE_PASSES=frameless`). Its FDE keeps the CIE's row (CFA =
    rsp+8); the unwind rows accept a mid-function `ret` without an
    epilogue there, and a frameless function that would touch rbp or rsp
    is an error of code generation. Audit S1b. OpenSSL on franker-native:
    5,467 libcrypto functions without a frame, `.text` −32.8 KB (−0.68 %);
    libssl −4.3 KB; `no-asm` libcrypto −32.4 KB. Cranelift unchanged.
    Probes `check` and `get_b` match gcc; `tests/programs/23` single-steps
    two functions without a frame.
  - Register order. franker-native gives a value without a usable hint
    the first free register of `rsi rdi rdx rcx r8 r9 r10 rbx r12–r15`
    (was `rsi rdi r8 r9 r10 rdx rcx rbx …`): `rdx` and `rcx` need no REX
    prefix in 32-bit instructions (`FRCC_DISABLE_PASSES=rex-order`). The
    fixed intervals of shifts, divisions, `umulhi` and atomic operations
    still keep values out of `rcx`/`rdx` where those need them. Audit S4.
    OpenSSL on franker-native: libcrypto REX share 51.26 % → 50.10 %,
    `.text` −15.7 KB (−0.33 %); libssl −6.8 KB (−0.60 %); `no-asm`
    libcrypto −15.3 KB. Cranelift unchanged. Three other orders were
    measured and not taken (`docs/COMPAT_AUDIT.md` §44.4). New
    `crates/frc-backend-native/tests/register_order.rs`.
  - Phase 5 in total (`docs/COMPAT_AUDIT.md` §44.5): libcrypto `.text` on
    franker-native 4,949,456 → 4,749,360 (−200.1 KB, −4.0 %), libssl
    −59.2 KB (−5.0 %), `no-asm` libcrypto −198.1 KB (−5.3 %); libcrypto
    instructions −97,601; no run time measured yet (phase 7).
  - `benchmarks/tools/patterns.py` counts the new epilogue forms
    (`leave; ret`, `pop … pop rbp; ret`), a `call` followed by a `jmp` to
    an epilogue, and direct jumps out of a function (`tail jumps`); a
    `mov rsp, rbp` after a call is no longer taken for a register move
    (the `call followed by an epilogue` count was too low: 2,631 → 6,388
    in libcrypto at the same code).
- Code generation, phase 4 of `docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md`
  (`docs/COMPAT_AUDIT.md` §43):
  - Wide multiplication. FIR has `umulhi.i64` (the high half of the
    unsigned 128-bit product); irgen uses it for `__int128` multiplication
    instead of four 32×32-bit partial products. It folds (constants, a
    factor 0, 1 or 2^k) and is commutative for `cse`. franker-native emits
    `mov rax, a; mul b` with `rdx` kept free by a fixed interval, as at a
    division, and an `i64` `umulhi` and `mul` of the same operands next to
    each other share one `mul` (`FRCC_DISABLE_PASSES=mul-pairs`);
    Cranelift lowers to its `umulhi`. Audit R3a. OpenSSL on franker-native
    (default configuration): Ed448/X448's `ossl_gf_sqr` 1,116 → 537
    instructions (138 `imul` → 30 `mul`, stack accesses 198 → 50),
    `ossl_gf_mul` 444 → 297, `sc_montmul` 764 → 480, libcrypto `.text`
    −5.2 KB; Cranelift −5.9 KB. Probe `mulhi` now matches gcc.
  - Carry chains. franker-native emits an add or subtract of a carry or
    borrow (`v ± zext(icmp ult x, y)`, the compare and `zext` used only
    there) as `adc`/`sbb`, with CF from the low half's `add`/`sub` right
    before it or from a `cmp` it emits itself, and a high-half `a ± b`
    merged into it (`FRCC_DISABLE_PASSES=carry-chains`); the peephole
    treats `adc`/`sbb` as flag readers. Covers every `__int128` addition
    and subtraction and carries written in C (`c += l < t`). Audit R3b.
    OpenSSL on franker-native (default configuration): `ossl_gf_sqr` 537 →
    391 instructions (37 `setb` → 37 `adc`; gcc: 299), `sc_montmul` 480 →
    337, libcrypto `.text` −2.3 KB; `no-asm`: `fe51_mul` 369 → 268,
    `bn_mul_comba8` 2,301 → 1,776, `.text` −6.6 KB. Cranelift unchanged.
    Probe `mac` now matches gcc.
  - `__int128` in register pairs (audit R3c): not needed. After `sroa`
    no `__int128` value of OpenSSL is in memory (its 16-byte buffers are
    gone in every file that uses it); closed without an implementation
    (`docs/COMPAT_AUDIT.md` §43.3).
- Code generation, phase 3 of `docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md`
  (`docs/COMPAT_AUDIT.md` §42):
  - Rotates. FIR has `rotl`/`rotr` (count modulo the width, every count
    defined); `instcombine` makes them from `(x << a) | (x >> b)` and its
    variants (`n` and `w - n`, masked counts, counts extended from `int`,
    `^`/`+` with constant counts, promoted 8- and 16-bit values, the
    `n == 0 ? x : rotate` guard of `ROL64`) only where the shifts and the
    rotate agree for every count, so no undefined behaviour is relied on
    (`FRCC_DISABLE_PASSES=rotates`). franker-native emits `rol`/`ror`,
    Cranelift its `rotl`/`rotr`; constant rotates of `i16`–`i64` lanes
    vectorize. Audit R1. OpenSSL libcrypto on franker-native: `rol`/`ror`
    2,052 → 4,294, 6,475 fewer instructions, `.text` −25.0 KB (SM3,
    BLAKE2, Ascon, RIPEMD-160, Argon2, MD4, ARIA, SipHash, SM4); Cranelift
    `.text` −3.6 KB. Keccak's C `Round` (no-asm builds): 353 → 264
    instructions, 29 `rol`. `scryptBlockMix` grows (its Salsa20/8 loop is
    now small enough to be fully unrolled at `-O3`).
  - Load combining. `instcombine` turns `p[0] | p[1] << 8 | ...` (also
    with `^`/`+`, 16, 32 and 64 bits, either byte order, values built in a
    wider type) into one load, with `bswap` for big-endian order, when the
    byte loads are non-volatile, consecutive from one base, in the same
    block, and nothing that may write memory lies between them
    (`FRCC_DISABLE_PASSES=load-combine`). FIR's memory is now documented as
    little-endian. Audit R2b. OpenSSL on franker-native: libcrypto byte
    loads 4,122 → 3,168, `.text` −8.3 KB; libssl (TLS parsing in network
    byte order) byte loads 1,668 → 1,137, 204 `rol r16, 8`, `.text`
    −2.1 KB; Cranelift libcrypto −13.6 KB, libssl −3.3 KB. Probes
    `load_be32` and `load_le32` now match gcc.
- Compile time, phase 1 of `docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md`
  (`docs/COMPAT_AUDIT.md` §40):
  - The alias analysis reads the module's tables (constness and size of
    globals, call effects) in place instead of copying them for every
    function. `cse` and `sroa` are linear in the number of functions
    again: at 4,000 functions `cse` takes 18.9 ms instead of 103.3 ms.
    Output is byte-identical (OpenSSL, both backends).
  - `globaldce` runs before the first cleanup at `-O1` and above, so
    unused `static inline` functions of headers are removed before any
    pass works on them. `ssl/ssl_utst.c`: 1,083 pass runs instead of
    29,409, `optimize` 3.6 ms instead of 25 ms; `ssl/ssl_lib.c`: 141 ms
    instead of 175 ms. Inlining no longer counts unreachable callers: in
    OpenSSL 114 of 2,798 objects change (smaller `.text` in all but three
    pairs), and `make run_tests` passes on both backends.
  - `scripts/frcc-cc` starts no process before `exec`ing frcc (bash's
    `$HOSTTYPE` instead of `uname -m`; `readlink` only when `FRCC` is
    unset): 6.2 ms per call instead of 12.2 ms. Under a parallel make
    (`MAKEFLAGS` with `-jN`, N > 1, or `-j`) it compiles with `frcc build
    -j 1`; `FRCC_JOBS` overrides. OpenSSL objects are identical; `make
    -j6` on franker-native took 136 s wall, 519 s user, 187 s sys instead
    of 156 s, 570 s, 231 s (one build each).
- `cse` forwards stored values across stores and calls that cannot touch
  the location (alias analysis); `dce` removes unused stack slots.
- `-O2` output is no longer that of milestone 3: functions are inlined and
  removed, loops unrolled, declarations nobody calls dropped from the
  object.
- `InstKind::operands`, `operands_mut`, `Terminator::operands`,
  `operands_mut` and `successors` return allocation-free iterators instead
  of `Vec`s; `cfg::predecessors` returns a flat `Predecessors` table. With
  the parallel pass manager this halves the allocations of an `-O2`
  compilation and makes the optimizer 12–28 % faster on one thread
  (`docs/PROFILING.md`); the output is unchanged.
- `FunctionPass` requires `Send + Sync`; a pass must not read other
  functions' bodies.
- An internal error (panic) during code generation names the function:
  `internal compiler error while compiling 'x.c': in function 'f': …`.
- `frcc build -j 0` is a usage error (it silently meant `-j 1`).
- `frcc build -c` rejects two inputs that map to the same object file.
- Every `frcc` command runs the compiler on a thread with a 64 MiB stack,
  independent of `ulimit -s`; a panic in a single-file command exits with
  status 3 (was 101).

### Fixed
- Undefined symbols for code the optimizer removed (§36): a call, an
  object's address or a thread-local access in code removed after
  `globaldce` left an `UND` symbol in the object (`if (zero())
  removed_call();` gave `U removed_call`; franker-native also added `U
  memcpy`, `U memset`, `U __tls_get_addr` for dead instructions). In a
  shared library the symbol reaches `.dynsym`: OpenSSL's `libssl.so` needed
  `ossl_cleanup_destructor`, hidden in `libcrypto.so`, and `apps/openssl`
  and 24 test programs did not link. `Module::remove_unused_imports` and
  the backend's runtime-helper scan now count only instructions in the
  layout (`Function::live_insts`); dead references to removed imports
  become constants. Also: `used`, `constructor` and `destructor` on a
  function declaration without a body no longer keep the import (gcc
  emits nothing for them).
- A quoted `#include` searched the canonical directory of the including
  header (symbolic links and `..` resolved, an absolute path), so a header
  found there was named by that absolute path in `__FILE__`, diagnostics
  and dependencies (`/build/crypto/aes/aes_local.h`; gcc:
  `crypto/aes/aes_local.h`) and a link to a header elsewhere searched the
  link target's directory. The including file's directory is now taken as
  spelt, as gcc takes it; `#pragma once` still identifies files by their
  canonical path.
- `frcc preprocess` pasted tokens of different expansions together:
  `-NEG` with `#define NEG -1` printed `--1` (a decrement when compiled
  again); a space is now inserted wherever two adjacent tokens would read
  as another token, as gcc does.
- G12: the bundled `<stdio.h>` declared `fpos_t` as `long` (8 bytes); glibc
  and gcc use `struct _G_fpos_t` (16 bytes, alignment 8), so `fgetpos`
  wrote 8 bytes past a frcc `fpos_t` and every struct holding one had
  another layout — silently.
- G12: glibc's empty `__attribute__` macro (frcc did not define
  `__GNUC__`) erased `mode` in system headers: `register_t` had 4 bytes
  (gcc 8) and `fpu_control_t` 4 (gcc 2, so `_FPU_GETCW` left half of it
  unwritten) — silently.
- G12: `__func__` had the type `char[N]`; it is `const char[N]` (C11
  6.4.2.2), so writing through it is an error and `char *p = __func__`
  warns, as in gcc.
- G12: a parameter's attributes were analyzed twice in a function
  definition (each warning about them came twice, and a struct defined in
  the parameter list got two types).
- G12: attributes between a member's declarator and its bit-field width
  (`unsigned a __attribute__((x)) : 3`) were accepted; gcc's syntax error
  (`expected ',', ';' or '}' before ':' token`), as for an `asm` label
  after the attributes.
- G12: an enumerator or a label named `__func__` (or the new
  `__FUNCTION__`, `__PRETTY_FUNCTION__`) was accepted; they are gcc's
  keywords, so declaring one is an error, as for an object or a parameter.
- G12: a conversion between `void *` and a pointer to a function (`fp =
  NULL` with glibc's `NULL`, `void *v = fp`, returning one as the other)
  warned "incompatible pointer types"; gcc warns only under `-Wpedantic`
  (and never for a null pointer constant). About 3100 of the warnings in
  an OpenSSL build were this one. frcc also warned that `void (*)(void)`
  from `const F *` (a qualified function type) discards qualifiers, and
  not for the other direction; as gcc: a qualified function may be used
  where an unqualified one is wanted, not the other way round.
- G10: `_Thread_local` together with `static` or `extern` (either order)
  was accepted and silently dropped — the object was one instance shared
  by every thread (only `_Thread_local` alone was an `E0900`); now it is
  thread-local, and every combination gcc rejects is an error.
- G10: the FIR text parser ignored any word between a global's `align` and
  its initializer (`const thread_local` read as `const` alone); now an
  error.
- G7: with glibc headers (`<sys/cdefs.h>` defines `__glibc_has_attribute(x)`
  as `__has_attribute (x)` once `__has_attribute` exists) every
  `#include` of a glibc header was an error: a `__has_attribute` or
  `__has_builtin` produced by a macro inside `#if` is now evaluated, as gcc
  does (docs/COMPAT_AUDIT.md §29).
- Constant expressions: the product of two 64-bit unsigned constants
  (`ULLONG_MAX * ULLONG_MAX`) overflowed the 128-bit evaluator (a panic in
  debug builds); it wraps now (§30).
- Windows host (docs/COMPAT_AUDIT.md §26): a function with GNU `section`
  was an internal compiler error in every debug build of the Cranelift
  backend (`cranelift-object` asserts that every exported function is
  defined; only `--release` hid it); it is defined empty in the module now
  and placed in its section as before. GNU symbol attributes on a target
  whose object writer cannot express them (`weak`/`alias`/`section`/
  constructors on COFF, `section`/constructors on non-x86-64 ELF) are a
  precise error naming the attribute and the target, not an `object`
  writer message or a wrong relocation type; a bare `visibility` is ignored
  on COFF, as gcc does.
- Tests on a Windows host: `frcc_cc.rs` (a POSIX shell wrapper) is
  Unix-only; `-o /dev/null`, `/`-separated path assertions and an ELF
  assertion on the host target no longer assume Linux.
- Enumerated types had type `int` always; they now have gcc's types
  (`unsigned int` without negative values, …): `enum E { A = 1 } e = -1;`
  made `(long)e` -1 and `e < 0` true, where gcc gives 4294967295 and
  false.
- Subtracting pointers to zero-sized objects (`struct E {}`) compiled into
  a division by zero (the program died on `ud2`); it is gcc's error now.
- An erased `packed` attribute in a system header is `E0900` too
  (`struct epoll_event` would have been 16 bytes instead of 12).
- A file-scope object is in scope in its own initializer (C11 6.2.1p7):
  `static void *dummy = &dummy;` (OpenSSL's `NON_EMPTY_TRANSLATION_UNIT`)
  was "use of undeclared identifier".
- Silent divergences from gcc are now `E0900`: `#pragma pack`,
  `push_macro`, `pop_macro`, `weak`, `redefine_extname`,
  `scalar_storage_order` were ignored (`pack(1)` structs had gcc's
  unpacked layout); attributes with a meaning (`packed`, `aligned`,
  `section`, `may_alias`, …) removed by glibc's empty `__attribute__`
  macro (defined for compilers without `__GNUC__`) — e.g. `struct
  rseq_cs` lost its 32-byte alignment.
- `IntKind::min_value` overflowed for 64-bit kinds (a panic in debug
  builds in `long double` constant folding; release builds wrapped to the
  right value).
- FIR `fptosi`/`fptoui` to `i1` (only in hand-written FIR: irgen never
  emits it): franker-native left the saturated value (-1) unmasked where
  `i1` is 0/1, unlike constant folding; the Cranelift backend panicked on
  a conversion of a `double` to a type narrower than 32 bits (Cranelift
  0.135 has no such conversion on x86-64) and now converts to `i32` and
  clamps. Regression tests in `crates/frc-driver/tests/x87.rs`.
- Hexadecimal floating literals: subnormal values (`0x1p-1074` was `0.0`)
  and correct rounding (the sticky bit was lost); `float` literals were
  rounded twice (decimal → `double` → `float`, e.g.
  `1.0000000596046447753906250001f`). Now one rounding to the literal's
  type, as gcc.
- The scope of a block-scope object begins after its declarator, so
  `T *p = malloc(sizeof *p)` and `static struct n s = { &s }` compile.
- A struct with a flexible array member is accepted as a union member.
- `extern` objects of incomplete type (`extern const char v[];`) no longer
  crash IR generation.
- Only used declarations become undefined symbols (no linker warnings or
  errors for unused libc declarations from headers).
- Bundled headers: every Linux `errno` value, C99 `math.h` functions and
  classification macros, `realpath`/`unsetenv`/`mkstemp`, v*printf, and
  `time.h` types guarded like glibc's.
- `frcc build --incremental` ignored `FRCC_DISABLE_PASSES`: a build with
  passes left out reused the objects of a build with all of them (the set
  of disabled passes is now part of the cache key).
- `mem2reg` (and the new slot removal) indexed out of bounds when
  renumbering stack slots on stale instructions outside the layout (found
  through `sroa`).
- The Cranelift backend panicked (internal compiler error) on a function
  whose local objects exceed 2 GiB; it is now the error `stack frame too
  large`, as with franker-native.
- `frcc build` compiled on worker threads with a 2 MiB stack and aborted
  (stack overflow, losing every unit of the build) on nesting that
  `frcc emit-object` accepted on the main thread.
- Deeply nested input (parentheses, blocks, operator chains, declarators,
  initializers, …) overflowed the stack in the parser, sema or irgen.
- The `--backend auto` fallback messages were printed by worker threads in
  completion order instead of command-line order.
- Every diagnostic echoed the whole source line: many errors on a
  megabyte-long line exhausted memory. Excerpts are clipped to 200 bytes.
- The temporary directory of the link step was left behind when writing a
  temporary object failed.
- Cranelift backend: `memset` of more than 128 bytes (e.g. zero-initializing
  a large local) built the fill byte with the wrong type and failed
  Cranelift's verifier under `--verify-ir`.
- Calls through a declaration without a prototype (`int f();`) passed
  arguments to a parameterless, non-variadic FIR signature (verifier
  failure; `%al` not set for variadic callees).
- `dead-params` now treats every returned value as live (hardening for
  two-value returns).
- `.gitignore` no longer hides `tests/fir/*.fir`.
- `!expr` evaluated its operand twice; preprocessor lost the "painted
  blue" mark of macro names inside arguments; duplicate designators
  skipped zero-filling (found by code review).
- A cast of a bit-field to its own type kept promoting like a bit-field
  (found by the fuzzer).
- Cranelift lowering visited blocks in layout order and failed on IR where
  a later block dominates an earlier one (found by the fuzzer).
- Large memcpy/memset were fully unrolled by the Cranelift backend.

## [0.1.0-m1] — milestone 1

### Added
- Workspace of 13 crates: diagnostics, lexer, preprocessor, AST, parser,
  sema, FIR, verifier, irgen, optimizer, codegen interface, Cranelift
  backend, `frcc` driver.
- C11 subset frontend (see `docs/C_SUBSET.md`): full preprocessor with
  `#`/`##`/variadic macros, structs/unions/enums, pointers, arrays,
  initializers with designators, function pointers, `switch`, `goto`.
- Franker IR with textual printer, CFG utilities, dominator tree, verifier.
- Optimizer: pass manager with `-O0..-O3/-Os/-Oz` pipelines; constant
  folding, dead-code elimination, CFG simplification.
- Cranelift backend producing PIC ELF objects; linking via system `cc`.
- `frcc build` (parallel translation units, `-c`, `-j`, `-l/-L`), `emit-ir`,
  `emit-asm`, `emit-object`, `preprocess`, `stats`, `info`, `doctor`,
  `completions`; JSON output; measured per-phase statistics and peak RSS.
- Bundled headers in `lib/include` for the host C library.
- End-to-end test suite (`tests/programs`) with differential checks against gcc.
- Initial benchmark harness and `BENCHMARKS.md`.
- `frc-playground`: local web UI (source → output / diagnostics / FIR /
  machine code / stats), std-only HTTP server bound to 127.0.0.1.

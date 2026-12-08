# `scripts/frcc-cc`: a gcc-compatible command line for `frcc build`

Build systems call `$(CC)` with gcc's options; `frcc build` has its own
command line. `scripts/frcc-cc` translates one into the other. It adds no
compiler functionality: C sources are compiled by `frcc build -c`, and
linking is done by the system compiler driver, which is what `frcc build`
links with too. Tests: `crates/frc-driver/tests/frcc_cc.rs`.

Environment: `FRCC` (default: `target/release/frcc` of this repository),
`FRCC_BACKEND` (`cranelift`, the default, or `franker-native`),
`FRCC_SYSTEM_CC` (default `cc`), `FRCC_JOBS` (threads of one compile,
passed as `frcc build -j`; see below). Use it as `CC=/path/to/scripts/frcc-cc`
(OpenSSL: `~/openssl-frcc/bin/frcc-cc` and `~/.local/bin/frcc-cc` exec
it). A `frcc-cc` on `PATH` must run this script: one that runs `frcc
build "$@"` itself hands gcc's options to frcc's command line, which
reads `-pthread` as `-p` ("unexpected argument '-p' found" — the
`~/.local/bin/frcc-cc` of 2026-11-22 did, and shadowed the wrapper for
`make` without `~/openssl-frcc/bin` first on `PATH`).

**Threads of one compile.** Under a parallel make (`MAKEFLAGS` of the
recipe has `-jN` with N > 1, or `-j` alone, as GNU make passes them) the
wrapper compiles with `frcc build -j 1`: make already runs a compile per
core, and the threads `frcc build` would otherwise start for the
functions of a unit (one per CPU) only add CPU time
(`docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md` §5.3: on `ssl/ssl_lib.c`,
user 456 ms and sys 70 ms with `-j 1` against 529 ms and 94 ms). A serial
`make` (and `make -j1`) keeps frcc's default. `FRCC_JOBS=N` gives `-j N`
in every case. The objects do not depend on the number of threads.

**Cost per compile.** The wrapper runs for every compile, so it starts no
process before it `exec`s frcc: the machine type is bash's `$HOSTTYPE`
(not `uname -m`), and `readlink -f` runs only when `FRCC` is unset, to find
the repository's `target/release/frcc` (`${self%/*}` instead of
`dirname`). Each of those forks cost about 3 ms per compile (audit §5.4).

## What `frcc build` itself accepts (measured)

| Option | `frcc build` | Note |
|---|---|---|
| `-c`, `-o file` | yes | `-o` with `-c` and several inputs: error (as gcc) |
| `-Idir`, `-I dir` | yes | |
| `-DNAME`, `-DNAME=VALUE`, `-D NAME=…` | yes | values with spaces and quotes pass unchanged |
| `-UNAME`, `-U NAME` | yes | |
| `-O0`…`-O3`, `-Os`, `-Oz` | yes | |
| several inputs | yes | without `-o` each `x.c` gives `x.o` **next to the source** (gcc: in the current directory) |
| object files as inputs | no | `frcc build` only links what it compiled |
| `-m64` | no | `-m` takes `avx2`/`sse2` |
| `-fPIC` | no | `--shared-pic` (code for a shared library); frcc's default is position-independent code for an executable (PIE) |
| `-pthread` | no | |
| `-Wall` | no | parsed as `-W` (warnings as errors) plus unknown letters |

## Mapping

| gcc option | frcc-cc |
|---|---|
| `-c`, `-o`, `-I`, `-D`, `-U` (both spellings) | passed on; without `-o`, `-o x.o` per input in the current directory, as gcc |
| `-O`, `-O0`…`-O3`, `-Os`, `-Oz`, `-Og` | `-O …` (`-O`, `-Og`: 1) |
| `-Ofast` | error (enables fast-math semantics) |
| `-w`, `-Werror` | `-w`, `--Werror` |
| `-W…`, `-Werror=…`, `-pedantic`, `-fdiagnostics-…` | accepted, no effect (diagnostics only) |
| `-Wa,--noexecstack` | accepted: frcc objects carry `.note.GNU-stack` (non-executable stack); any other `-Wa,` option is an error |
| `-Wl,…`, `-L`, `-l`, `-shared`, `-static`, `-rdynamic`, `-pie`, `-no-pie`, `-Xlinker`, `-T`, `-z`, `-u`, `-s`, `-nostdlib`… | to the link step (ignored when only compiling, as gcc) |
| `-fPIC`, `-fpic` | `--shared-pic`: code for a shared library, both backends (franker-native: the unit's symbols another module can preempt — global, default visibility; protected data — through the GOT, as gcc 15.2; Cranelift: every global symbol through the GOT, in both modes). On x86-64 `-fpic` and `-fPIC` are the same |
| `-fPIE`, `-fpie` | default (code for an executable: franker-native refers directly to the symbols the unit defines, which `ld -shared` refuses — "recompile with -fPIC", as for gcc's `-fPIE` objects) |
| `-fno-pic`, `-fno-PIC`, `-fno-pie`, `-fno-PIE` | `--no-pic` |
| several of these | the last one counts, as gcc 15.2 (measured: `-fno-pic -fPIC` is `-fPIC`, `-fPIC -fno-pie` is no PIC, `-fPIC -fPIE` is `-fPIE`). frcc predefines neither `__PIC__` nor `__PIE__` in any mode (gcc: `__PIC__`/`__pic__` 2, and `__PIE__`/`__pie__` 2 for an executable); not changed |
| `-fno-strict-aliasing` | `FRCC_DISABLE_PASSES=tbaa` (frcc's existing switch) |
| `-fno-builtin`, `-fno-builtin-…` | `FRCC_DISABLE_PASSES=builtins` |
| `-fno-common`, `-fstrict-aliasing`, `-fno-stack-protector`, `-fvisibility=default` | frcc's behaviour already (tentative definitions are not COMMON symbols) |
| any other `-f…` | error |
| `-m64` | accepted (frcc targets x86-64; the machine is checked) |
| `-mavx2`, `-msse2` | `-m avx2`, `-m sse2` |
| `-mtune=…` | accepted (scheduling only) |
| any other `-m…` (`-m32`, `-march=…`) | error |
| `-pthread` | compile: `-D _REENTRANT` (gcc's `%{pthread:-D_REENTRANT}`: `_REENTRANT` is 1); link: passed to the system driver, which adds `-lpthread` (a stub since glibc 2.34); never passed to `frcc build` |
| `-std=gnu11`, `-std=gnu1x` | default |
| `-std=c11`, `-std=c1x`, `-std=iso9899:2011` | `-D __STRICT_ANSI__` (as gcc: glibc then hides non-ISO declarations) |
| other `-std=…`, `-ansi` | error (frcc implements C11) |
| `-x c`, `-x none` | accepted; `-x assembler…` → system compiler |
| `-g…` | accepted with a warning: frcc emits no debug information |
| `-E` (one input; `-o file` or standard output), `-P` | `frcc preprocess`. The text has no line markers (gcc `-E -P`); tokens from different expansions that would read as one token are separated by a space, as gcc does (`-NEG` with `NEG` = `-1` → `- -1`). With dependency options: error |
| `-dM` (with `-E`) | `frcc preprocess --dump-macros`: a `#define` line per macro defined at the end of the unit (predefined, `-D`, the file's and its headers'), sorted (gcc prints them in its hash-table order); `-dM -E -x c /dev/null` is how OpenSSL's Configure learns `__GNUC__`. Without `-E`, or any other `-d…`: error |
| `-MD`, `-MMD` (with `-c`) | the object as gcc compiles it, plus a make rule (`frcc build --dep-file`; `-MMD`: `--dep-no-system`, no header found in a system directory): `object: source header…` with the headers `#include` read (not `__has_include` probes) in the order of their first inclusion. File: `-MF`, else the object's name with `.d`. Names as gcc writes them (measured with gcc 15.2): through the search directory as given or the including file's directory as spelt (`inc/./h.h` from `inc/./g.h`), without a leading `./` (`-I.` finds `providers/x.inc`, not `./providers/x.inc`; also the source and the targets); a file opened again under another spelling (`test/helpers/../testutil.h` after `test/testutil.h`) is listed again unless `#pragma once` skipped it. A unit with errors writes no rule (and no object). One difference from gcc: each name once (gcc repeats a name it reached from two directories, `inc/h.h` through `-Iinc` and as `"inc/h.h"`); make reads both the same |
| `-MF file`, `-MT target`, `-MQ target`, `-MP` | with `-MD`/`-MMD`: the file, the target as given, the target quoted for make (`$` → `$$`, space → `\ `, `#` → `\#`), a line `header:` per header (as gcc 15). Without `-MD`/`-MMD`: error; `-MF` with several C inputs: error (as gcc) |
| `-M`, `-MM` (dependencies instead of compiling), `-S` | error |
| `-include`, `-imacros`, `-isystem`, `-iquote`, `-idirafter`, `-isysroot`, `-` | error |
| any other option | error naming it |
| `.s`, `.S`, `.sx` inputs, `-x assembler…` | the whole command goes to the system compiler (frcc has no assembler) |
| `--version`, `-v`, `-dumpversion` alone | frcc's version |
| link command (no `-c`) | each `.c` input compiled by frcc into a temporary object; then the system driver runs with the original arguments, those objects in place of the sources |

## OpenSSL 4.1 with frcc (2026-11-23)

Configuration of the tree (`~/Documents/openssl-frcc`): `no-shared`,
`no-makedepend`, assembler enabled (perlasm `.s` files to the system `cc`);
`CC=frcc-cc` (the Cranelift backend, -O3 as the Makefile says).

* Real Makefile commands checked one by one (C object of libcrypto, of
  apps, a perlasm object), then `make -j4`: it stopped at the only file
  frcc rejects, then `make -j4 -k` built everything else.
* **1 795 of the 1 796 C objects** of the Makefile (libraries, providers,
  apps, tests) compiled by frcc; the 44 assembler objects by `cc`.
  `libcrypto.a`, `libssl.a`, `apps/openssl` and the shared module
  `providers/legacy.so` (`-fPIC -shared`) link.
* Not compiled: `test/rsa_complex.c` — `<complex.h>`: `_Complex` is
  `E0900` (not in ETAP 2). (Compiles since `_Complex` stage C1,
  COMPAT_AUDIT §38, 2026-12-05.)
* `apps/openssl` works: `version`, SHA-256 equal to `sha256sum`,
  AES-256-CBC with PBKDF2 encrypts and decrypts, a 2048-bit RSA key is
  generated and checks valid, `speed sha256`.
* `make -k test` runs no test: the `test` target depends on every program
  being built, and `test/rsa_complex` is not. Running the test suite
  without that program is left for ETAP 3.

## OpenSSL with the default configuration (2026-12-05)

`./Configure CC=…/scripts/frcc-cc` with nothing else (shared libraries,
`pic`, header dependencies; COMPAT_AUDIT §36): Configure reads
`__GNUC__` from `frcc-cc -dM -E -x c /dev/null` and chooses gcc's
dependency scheme (`-MMD -MF x.d.tmp`, merged by `make depend`); the
rules name the files as gcc does (the same names as gcc's on 291 sampled
objects). `libcrypto.so`, `libssl.so` and `apps/openssl` link, and `make
run_tests` passes (Cranelift). With `FRCC_BACKEND=franker-native`,
the same default configuration now builds too: `-fPIC` becomes
`--shared-pic` (COMPAT_AUDIT §37), `libcrypto.so`/`libssl.so` link with
no text relocation, and `make run_tests` passes (382 ok, 32 skipped by
OpenSSL, 0 failed). Before §37 franker-native needed `no-pic`. Since
`_Complex` stage C1 (COMPAT_AUDIT §38) `test/rsa_complex.c` compiles,
and `make` exits 0 on both backends; before that it exited 2 on that one
file. The steps, the
environment and how to check which backend built the libraries:
`docs/OPENSSL_FRANKER_NATIVE.md`.

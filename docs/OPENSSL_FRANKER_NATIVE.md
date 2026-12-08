# OpenSSL with frcc's franker-native backend (WSL, default configuration)

How to build OpenSSL 4.2.0-dev (`C:\Users\jedrz\Documents\openssl-master`)
in this machine's WSL with frcc and its own code generator,
**franker-native**, in OpenSSL's **default configuration**:
`./Configure` with no options, so shared libraries, position-independent
code, assembler modules and header dependencies are all on. It also
covers running OpenSSL's test suite and checking which compiler built the
libraries. No `no-pic`, `no-shared` or other workaround is used:
OpenSSL's `-fPIC` is compiled by franker-native's shared-library mode
(`--shared-pic`; `docs/COMPAT_AUDIT.md` §37, `docs/FRCC_CC.md`).

**Validated result (2026-12-05):**
- `make` builds 2798 objects, `libcrypto.so.4`, `libssl.so.4`, the
  modules and `apps/openssl`, and **exits with status 0**. This is true
  since `_Complex` stage C1 (`docs/COMPAT_AUDIT.md` §38). Before that,
  `make` exited 2 on one test program, `test/rsa_complex.c`, because
  frcc did not support `_Complex`. That program now builds and runs
  (exit 0).
- `make run_tests` gives **`Result: PASS`**: 413 test files, 3743 tests;
  382 recipes ok, 32 skipped by OpenSSL itself, 0 failed. This was
  checked again after §38 with the same counts.
- The outputs shown below come from the first validated build, before
  §38. Only these changed: `make`'s exit status, the object count and
  the list of failed targets. They are marked where they appear.

## How to read this guide

* **[verified]**: the command ran as shown during the validation of
  2026-12-05, and the output shown is what it printed (shortened where
  marked). The only differences are the directory names explained below
  and, in sections 5 to 7, the `echo` of the exit status (the validation
  script wrote the status to its own status file).
* **[not tested]**: written for this guide and not run.

The validation built OpenSSL in `/root/ssl-master-nativepic` and wrote its
logs to `/root/out/b3/chain7/nativepic.*.log` (the session's script
`chain7.sh`). The inspection commands of sections 8 and 9 were then run
on that tree; they only read it. This guide uses `/root/ssl-master-manual`
and `/root/out/ssl-manual/` instead, so that following it does not
overwrite the validated tree. Apart from those names, the commands are the
ones that were run.

## 1. The environment

| What | Where / version |
|---|---|
| Linux | WSL2, distribution `Ubuntu` (Ubuntu 26.04.1 LTS), used as `root`; 6 CPUs |
| Toolchain used by frcc-cc for assembler files and linking | `cc` = gcc 15.2.0 (`Ubuntu 15.2.0-16ubuntu1`), GNU Binutils 2.46 (`ld.bfd`), glibc 2.43 |
| Build tools | GNU Make 4.4.1, Perl 5.40.1 |
| Rust (only to build frcc) | `cargo-1.97`, `/usr/bin/rustc-1.97` |
| frcc sources (Windows checkout) | `/mnt/c/Users/jedrz/Documents/franker_compiler` (`C:\Users\jedrz\Documents\franker_compiler`) |
| frcc build copy (ext4) | `/root/frcc-close` |
| frcc binary | `/root/frcc-close/target-rel/release/frcc` |
| gcc-compatible wrapper (`CC`) | `/root/frcc-close/scripts/frcc-cc` |
| frcc's bundled headers | `/root/frcc-close/lib/include` |
| OpenSSL sources, **only read** | `/mnt/c/Users/jedrz/Documents/openssl-master` (OpenSSL 4.2.0-dev) |
| OpenSSL build copy | `/root/ssl-master-manual` (validated as `/root/ssl-master-nativepic`) |

Never build in `/mnt/c/Users/jedrz/Documents/openssl-master` or in
`/home/franker/openssl-frcc` (the other copy of the same sources): both
stay untouched, and builds happen in copies on WSL's own disk.

Open the shell from Windows PowerShell:

```powershell
wsl -d Ubuntu -u root
```

Everything below runs in that shell (bash).

## 2. frcc

The validated binary was built from the frcc working tree of 2026-12-05:
branch `feature/m3-performance-engine`, base commit `26f518f`, with the
B3 changes uncommitted.

**[verified]** Check that the binary exists and runs:

```bash
/root/frcc-close/target-rel/release/frcc --version
```

```
frcc 0.1.0
```

### 2.1 Rebuild frcc (only after its sources changed)

**[verified]**: the commands the validation ran (the release build is
the exact command of the validation of §36; the B3 validation also named
`-p frc-fuzz` in it, which with `--bin frcc` builds nothing more, and
built the fuzzer separately: it is not needed for OpenSSL):

```bash
export RUSTC=/usr/bin/rustc-1.97
rsync -rlpgoD --checksum --delete --exclude target --exclude target-rel --exclude .git --exclude .claude /mnt/c/Users/jedrz/Documents/franker_compiler/ /root/frcc-close/
find /root/frcc-close/crates -name '*.rs' -exec touch {} +
cd /root/frcc-close
CARGO_TARGET_DIR=/root/frcc-close/target-rel cargo-1.97 build --release -p frc-driver --bin frcc
```

Expected last line (about 3 minutes):

```
    Finished `release` profile [optimized + debuginfo] target(s) in 2m 44s
```

* `rsync --checksum --delete` makes `/root/frcc-close` an exact copy of
  the Windows checkout by content. It deletes files there that the
  checkout does not have; `target`, `target-rel`, `.git` and `.claude`
  are left alone. Use this directory for nothing else.
* `touch` of every Rust source makes cargo recompile everything. Windows
  file times copied into the mirror once let cargo keep stale artifacts.
* Building on `/mnt/c` directly is slow and was not used.

## 3. Environment variables

**[verified]**: the values of the validation:

```bash
export FRCC=/root/frcc-close/target-rel/release/frcc
export FRC_INCLUDE_DIR=/root/frcc-close/lib/include
```

and `FRCC_BACKEND=franker-native` in front of **every** `./Configure` and
`make` command (sections 5 to 7), as the validation ran them.

| Variable | Value | Read by | Without it |
|---|---|---|---|
| `FRCC` | `/root/frcc-close/target-rel/release/frcc` | `frcc-cc` | `frcc-cc` runs `/root/frcc-close/target/release/frcc`: an **old binary** in this mirror (it once lost the gcc dependency scheme of a Configure run). Always set it. |
| `FRC_INCLUDE_DIR` | `/root/frcc-close/lib/include` | `frcc` | frcc finds the same directory from its own location (`../../lib/include`); it is set to make that explicit. |
| `FRCC_BACKEND` | `franker-native` | `frcc-cc` | `cranelift`, the default backend. The Makefile does **not** record it: a `make` without it compiles what it rebuilds with Cranelift (section 11). |
| `FRCC_SYSTEM_CC` | not set (`cc`) | `frcc-cc` | — (assembler files and links go to `cc`, gcc 15.2) |
| `RUSTC` | `/usr/bin/rustc-1.97` | cargo | only for section 2.1 |
| `CC` | `/root/frcc-close/scripts/frcc-cc` | OpenSSL's `Configure` | not an environment variable here: an argument of `./Configure`, written into the Makefile |

Nothing else is set: no `CFLAGS`, `LDFLAGS`, `PATH` change or
`LD_LIBRARY_PATH` (the test harness sets that itself).

## 4. A fresh copy of the OpenSSL sources

**[verified]**:

```bash
rm -rf /root/ssl-master-manual
mkdir -p /root/ssl-master-manual /root/out/ssl-manual
rsync -rlD /mnt/c/Users/jedrz/Documents/openssl-master/ /root/ssl-master-manual/
chmod -R u+w /root/ssl-master-manual
cd /root/ssl-master-manual
```

(`-rlD` copies the tree without Windows times and permissions; `chmod`
makes the copy writable.)

## 5. Configure

**[verified]**:

```bash
FRCC_BACKEND=franker-native ./Configure CC=/root/frcc-close/scripts/frcc-cc > /root/out/ssl-manual/configure.log 2>&1; echo "configure exit=$?"
```

Expected: `configure exit=0`, and the log:

```
Configuring OpenSSL version 4.2.0-dev for target linux-x86_64
Using os-specific seed configuration
Created configdata.pm
Running configdata.pm
Created Makefile.in
Created Makefile
Created include/openssl/configuration.h
Created apps/include/app_conf.h
…
***   OpenSSL has been successfully configured                     ***
```

**[verified]**: what Configure chose:

```bash
grep -E "^ *\"(CC|makedep_scheme)\" => \"" configdata.pm | head -2; grep -E "^ *\"(shared_target|shared_cflag|module_cflags|perlasm_scheme)\" =>" configdata.pm
```

```
    "CC" => "/root/frcc-close/scripts/frcc-cc",
    "makedep_scheme" => "gcc",
    "module_cflags" => "-fPIC",
    "perlasm_scheme" => "elf",
    "shared_cflag" => "-fPIC",
    "shared_target" => "linux-shared",
```

* `makedep_scheme` `gcc` means Configure recognized `frcc-cc` as
  gcc-compatible (from `frcc-cc -dM -E`), so header dependencies are
  tracked with `-MMD`.
* `shared_cflag` `-fPIC` is what `frcc-cc` turns into `--shared-pic` for
  franker-native.
* `perlasm_scheme` `elf` means the assembler modules are on.

**[verified]**: shared libraries, PIC, assembler, dependencies and
modules are all enabled (OpenSSL's `%disabled` table of `configdata.pm`):

```bash
perl -I. -Mconfigdata -e 'print join(" ", map { "$_=" . ($disabled{$_} ? "disabled" : "enabled") } qw(shared pic asm makedepend module)), "\n"'
```

```
shared=enabled pic=enabled asm=enabled makedepend=enabled module=enabled
```

## 6. Build

**[verified]**:

```bash
FRCC_BACKEND=franker-native make -k -j4 > /root/out/ssl-manual/build.log 2>&1; echo "make exit=$?"
```

Expected: **`make exit=0`** after about 3 to 3.5 minutes (179 s in the
§38 validation). `-k` is a safety net only: it keeps `make` building
everything else if one target fails.

**[verified]**: what failed. Nothing is printed:

```bash
grep -E '\*\*\* \[' /root/out/ssl-manual/build.log | grep -v build_sw
```

Before `_Complex` stage C1 (`docs/COMPAT_AUDIT.md` §38) this printed
one line, `make[1]: *** [Makefile:34951:
test/rsa_complex-bin-rsa_complex.o] Error 1`, and `make` exited 2.
That file includes `<complex.h>`, which was `E0900` at the time.

**[verified]**: what was built:

```bash
find . -name "*.o" | wc -l
ls -l libcrypto.so libcrypto.so.4 libssl.so libssl.so.4 apps/openssl providers/legacy.so | cut -c1-10,24-
```

```
2798
-rwxr-xr-x 1943792 Dec  5 17:26 apps/openssl
lrwxrwxrwx      14 Dec  5 17:26 libcrypto.so -> libcrypto.so.4
-rwxr-xr-x10194352 Dec  5 17:26 libcrypto.so.4
lrwxrwxrwx      11 Dec  5 17:26 libssl.so -> libssl.so.4
-rwxr-xr-x 2138056 Dec  5 17:26 libssl.so.4
-rwxr-xr-x  243976 Dec  5 17:26 providers/legacy.so
```

(Sizes are those of the validated build; dates will differ.)

**[verified]**: the program works with the tree's own libraries:

```bash
LD_LIBRARY_PATH=$PWD apps/openssl version
printf abc | LD_LIBRARY_PATH=$PWD apps/openssl dgst -sha256 -r
```

```
OpenSSL 4.2.0-dev  (Library: OpenSSL 4.2.0-dev )
ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad *stdin
```

(The SHA-256 of `abc` is the standard test vector, the same as
`printf abc | sha256sum`.)

## 7. Run the test suite

**[verified]**:

```bash
FRCC_BACKEND=franker-native make run_tests HARNESS_JOBS=3 > /root/out/ssl-manual/tests.log 2>&1; echo "run_tests exit=$?"
tail -3 /root/out/ssl-manual/tests.log
```

Expected (about 3.5 minutes; 206 s in the validation):

```
run_tests exit=0
All tests successful.
Files=413, Tests=3743, 205 wallclock secs (10.54 usr  1.31 sys + 377.32 cusr 80.40 csys = 469.57 CPU)
Result: PASS
```

**[verified]**: recipes passed, skipped and failed:

```bash
grep -cE '\.t \.+ ok' /root/out/ssl-manual/tests.log; grep -cE '\.t \.+ skipped' /root/out/ssl-manual/tests.log; grep -cE '\.t \.+ (Dubious|Failed)' /root/out/ssl-manual/tests.log
```

```
382
32
0
```

**[verified]**: why the 32 were skipped (OpenSSL's own decisions for
this configuration, not failures):

```bash
grep -E '\.t \.+ skipped' /root/out/ssl-manual/tests.log | sed -E 's/.*skipped: *//' | sort | uniq -c | sort -rn
```

```
     10 No external tests in this configuration
      2 Test only supported in a fips build
      1 test_tls13certcomp needs compression and algorithms enabled
      1 test_tfo_cli needs tfo enabled
      1 test_sslkeylogfile requires SSLKEYLOGFILE support
      1 requires allocfail-tests to be enabled
      1 rc5 is not supported by this OpenSSL build
      1 cmake is not available
      1 Windows registry tests are only available on windows
      1 This test requires enable-tfo
      1 This test requires a git checkout
      1 These tests are unsupported in a non fips build
      1 Test only supported in a fips build with security checks
      1 Test is disabled with disabled fips
      1 No unit tests built (enable-unit-tests not set?)
      1 No compression algorithms
      1 Net::Curl::Easy is not available
      1 LMS isn't supported in this build
      1 LMS is not supported in this build
      1 FIPS module config file only supported in a fips build
      1 Certificate compression is disabled in this OpenSSL build
      1 ACVP is not supported by this test
```

(32 in all: options that are off by default, such as FIPS, TFO,
compression, RC5, LMS and unit tests, and tools the system lacks, such as
`cmake`, `Net::Curl::Easy` and a git checkout. The Cranelift build of the
same configuration skips the same 32.)

Use `make run_tests`; that is what was validated. `make test` first
builds every program. Before §38 it stopped on `test/rsa_complex`, which
now builds, but `make test` itself was **not tested**. `test/rsa_complex.c`
has no test recipe; it only checks that `<complex.h>` compiles alongside
`<openssl/rsa.h>`. So nothing in the suite depended on it.

## 8. Checking that franker-native built the libraries

There is no single flag that records which backend compiled an object,
so the evidence comes in layers. Together they show that every C object
of `libcrypto.so.4` and `libssl.so.4` was compiled by frcc's
franker-native in shared-library mode, and which parts frcc did not
compile.

### 8.1 Compiler and commands

* `configdata.pm` names `frcc-cc` as `CC` (section 5).
* **[verified]**: every compile command of the build went through
  `frcc-cc`. C sources:

  ```bash
  grep -cE 'scripts/frcc-cc .* -c -o [^ ]+\.o [^ ]+\.c$' /root/out/ssl-manual/build.log
  grep -cE 'scripts/frcc-cc .* -c -o [^ ]+\.o [^ ]+\.s$' /root/out/ssl-manual/build.log
  ```

  ```
  2704
  90
  ```

  2704 C compile commands (one of them `rsa_complex.c`) and 90 assembler
  ones. `frcc-cc` compiles every `.c` with `frcc build -c`, nothing a C
  file means goes to another compiler, and with
  `FRCC_BACKEND=franker-native` the backend is franker-native. `.s` files
  go to `cc` (GNU as): frcc has no assembler. Links (`-shared`) go
  through `frcc-cc` to `cc`, which runs `ld`: frcc has no linker
  (`docs/FRCC_CC.md`).

### 8.2 One object

**[verified]**: gcc writes a `.comment` section (`GCC: (Ubuntu
15.2.0-16ubuntu1) 15.2.0`), frcc does not:

```bash
readelf -p .comment crypto/libcrypto-shlib-cryptlib.o
```

```
readelf: Warning: Section '.comment' was not dumped because it does not exist
```

**[verified]**: franker-native writes unwind information (`.eh_frame`,
docs/NATIVE_BACKEND.md); the Cranelift backend does not:

```bash
readelf -SW crypto/libcrypto-shlib-cryptlib.o | grep -E "\] \.(eh_frame|comment) "
```

```
  [13] .eh_frame         X86_64_UNWIND   0000000000000000 000658 000078 00   A  0   0  8
```

(An `.eh_frame` section and no `.comment`. The same command on the
Cranelift build of this configuration prints nothing.)

**[verified]**: the object was compiled in shared-library mode
(`--shared-pic`, from OpenSSL's `-fPIC`). `BN_nist_mod_192` is a global
function of default visibility defined in this very object, and its
address is loaded from the GOT (`R_X86_64_REX_GOTPCRELX`). Code for an
executable (franker-native without `--shared-pic`) refers to it directly
(`R_X86_64_PC32`), which `ld -shared` rejects:

```bash
readelf -sW crypto/bn/libcrypto-shlib-bn_nist.o | grep -w BN_nist_mod_192
readelf -rW crypto/bn/libcrypto-shlib-bn_nist.o | grep -w BN_nist_mod_192
```

```
    28: 0000000000000078    24 OBJECT  LOCAL  DEFAULT    5 BN_nist_mod_192.ossl_bignum_nist_p_192_sqr.1
    40: 0000000000000000  1099 FUNC    GLOBAL DEFAULT    1 BN_nist_mod_192
000000000000003f  0000001c00000002 R_X86_64_PC32          0000000000000078 BN_nist_mod_192.ossl_bignum_nist_p_192_sqr.1 - 4
0000000000001bc5  000000280000002a R_X86_64_REX_GOTPCRELX 0000000000000000 BN_nist_mod_192 - 4
```

(The `static` object `BN_nist_mod_192.…sqr.1` stays PC32: a local symbol
cannot be preempted.)

### 8.3 Every object of the two libraries

**[verified]**: this script reads the link command of a library from the
build log and classifies its objects:
- **from-C**: compiled from a `.c` file, so a `.d` dependency rule sits
  next to the object;
- **from-asm**: assembled from a perlasm `.s` file;
- **gcc-comment**: gcc's `.comment` mark;
- **C-with-eh_frame**: the franker-native mark;
- **C-with-GOT-load-of-own-global**: the shared-library mode, as in 8.2.

```bash
cat > /root/out/ssl-manual/frcc-classify.sh <<'EOF'
# Usage: bash frcc-classify.sh BUILD_LOG LIBRARY   (in the build tree)
log=$1 lib=$2
objs=$(awk -v l="-o $lib " 'index($0, l) {p=1} p {print} p && !/\\$/ {exit}' "$log" | grep -oE '[^ ]+\.o')
c=0 asm=0 gcc=0 eh=0 got=0
for o in $objs; do
  readelf -p .comment "$o" 2>/dev/null | grep -q 'GCC:' && gcc=$((gcc + 1))
  if [ -f "${o%.o}.d" ]; then
    c=$((c + 1))
    readelf -SW "$o" | grep -qE '\] \.eh_frame ' && eh=$((eh + 1))
    defs=$(readelf -sW "$o" | awk '$7 != "UND" && $5 == "GLOBAL" {print $8}' | sort -u)
    readelf -rW "$o" | awk '/GOTPCREL/ {print $5}' | sort -u | grep -qxF -e "$defs" -e '#none#' 2>/dev/null && got=$((got + 1))
  else
    asm=$((asm + 1))
  fi
done
echo "$lib: objects=$(echo $objs | wc -w) from-C=$c from-asm=$asm gcc-comment=$gcc C-with-eh_frame=$eh C-with-GOT-load-of-own-global=$got"
EOF
bash /root/out/ssl-manual/frcc-classify.sh /root/out/ssl-manual/build.log libcrypto.so.4
bash /root/out/ssl-manual/frcc-classify.sh /root/out/ssl-manual/build.log libssl.so.4
```

```
libcrypto.so.4: objects=832 from-C=787 from-asm=45 gcc-comment=0 C-with-eh_frame=787 C-with-GOT-load-of-own-global=35
libssl.so.4: objects=115 from-C=115 from-asm=0 gcc-comment=0 C-with-eh_frame=115 C-with-GOT-load-of-own-global=10
```

How to read it:
- **No gcc objects:** `gcc-comment=0`.
- **Every C object is franker-native's:** `C-with-eh_frame` equals
  `from-C`. In the Cranelift build of the same configuration (same
  commands, `FRCC_BACKEND=cranelift`, validated as
  `/root/ssl-master-def`) it is 0:

  ```
  libcrypto.so.4: objects=832 from-C=787 from-asm=45 gcc-comment=0 C-with-eh_frame=0 C-with-GOT-load-of-own-global=37
  libssl.so.4: objects=115 from-C=115 from-asm=0 gcc-comment=0 C-with-eh_frame=0 C-with-GOT-load-of-own-global=10
  ```

- **Shared-library mode:** 35 and 10 objects load the address of their
  own global symbols from the GOT. Most objects take no such address and
  have nothing to show. This column tells franker-native's shared-library
  mode from its executable mode, where it is 0: in the validated tree no
  object of `apps/openssl` itself (compiled without `-fPIC`) has such a
  load, and neither has any of the 864 C objects of a `no-pic` build. It
  does not tell the backends apart, since Cranelift reaches every global
  symbol through the GOT in both modes.
- **Not frcc's:** the 45 `from-asm` objects of `libcrypto.so.4` are
  OpenSSL's assembler modules (AES-NI, SHA, ChaCha, …), assembled by GNU
  as.

### 8.4 What else is in the libraries

`libcrypto.so.4` also contains gcc's start-up files (`crti.o`,
`crtbeginS.o`, `crtendS.o`, `crtn.o`), which the system `cc` adds to
every shared library; that is where its only `.comment` string comes
from. **[verified]**:

```bash
readelf -p .comment libcrypto.so.4
```

```
String dump of section '.comment':
  [     0]  GCC: (Ubuntu 15.2.0-16ubuntu1) 15.2.0
```

### 8.5 A byte-for-byte check **[not tested]**

frcc's output does not depend on timing or threads, so recompiling one
object with the Makefile's own command should give the same bytes with
franker-native and different ones with Cranelift. This was **not run**
for this guide:

```bash
cd /root/ssl-master-manual
cmd=$(make -n -W crypto/bn/bn_nist.c crypto/bn/libcrypto-shlib-bn_nist.o | grep -E 'frcc-cc .* -o crypto/bn/libcrypto-shlib-bn_nist.o ')
cmd=$(printf '%s' "$cmd" | sed -e 's# -MF [^ ]*# -MF /tmp/bn_nist.d#' -e 's# -o crypto/bn/libcrypto-shlib-bn_nist.o # -o /tmp/bn_nist.o #')
FRCC_BACKEND=franker-native bash -c "$cmd" && cmp /tmp/bn_nist.o crypto/bn/libcrypto-shlib-bn_nist.o && echo "franker-native: identical"
FRCC_BACKEND=cranelift bash -c "$cmd" && cmp -s /tmp/bn_nist.o crypto/bn/libcrypto-shlib-bn_nist.o || echo "cranelift: different"
```

Use `make -n -W file object` only. **Never use `make -n -B`**: GNU make
still remakes the Makefile itself, which reruns `configdata.pm -r`.

## 9. Relocations and dynamic symbols

All **[verified]**, in `/root/ssl-master-manual` (validated in
`/root/ssl-master-nativepic`).

The file type, needed libraries, `SONAME`, flags and text relocations:

```bash
file -L libcrypto.so.4 libssl.so.4
readelf -d libcrypto.so.4 | grep -E "NEEDED|SONAME|TEXTREL|FLAGS"
readelf -d libssl.so.4 | grep -E "NEEDED|SONAME|TEXTREL|FLAGS"
for f in libcrypto.so.4 libssl.so.4 providers/legacy.so; do echo "$f: $(readelf -d $f | grep -c TEXTREL)"; done
LD_LIBRARY_PATH=$PWD ldd apps/openssl | grep -E "libcrypto|libssl"
```

```
libcrypto.so.4: ELF 64-bit LSB shared object, x86-64, version 1 (SYSV), dynamically linked, BuildID[sha1]=fd4c6d4c14a68618d927e1a1a1060ea44cd54033, not stripped
libssl.so.4:    ELF 64-bit LSB shared object, x86-64, version 1 (SYSV), dynamically linked, BuildID[sha1]=865986ad89e54b11dd077f0912976a193f036a69, not stripped
 0x0000000000000001 (NEEDED)             Shared library: [libc.so.6]
 0x000000000000000e (SONAME)             Library soname: [libcrypto.so.4]
 0x000000000000001e (FLAGS)              SYMBOLIC
 0x000000006ffffffb (FLAGS_1)            Flags: NODELETE
 0x0000000000000001 (NEEDED)             Shared library: [libcrypto.so.4]
 0x0000000000000001 (NEEDED)             Shared library: [libc.so.6]
 0x000000000000000e (SONAME)             Library soname: [libssl.so.4]
 0x000000000000001e (FLAGS)              SYMBOLIC
 0x000000006ffffffb (FLAGS_1)            Flags: NODELETE
libcrypto.so.4: 0
libssl.so.4: 0
providers/legacy.so: 0
	libssl.so.4 => /root/ssl-master-nativepic/libssl.so.4 (0x00007c5d919e1000)
	libcrypto.so.4 => /root/ssl-master-nativepic/libcrypto.so.4 (0x00007c5d91000000)
```

Notes on that output:
- **No `TEXTREL`:** no relocation patches code at load time; the linker
  printed no "relocation in read-only section" warning either.
- **`SYMBOLIC`:** OpenSSL links with `-Wl,-Bsymbolic` and a version
  script.
- Build IDs, paths and addresses differ in another build.
- `ldd` without `LD_LIBRARY_PATH` finds no `libcrypto.so.4`: the program
  has no run path, and the system has OpenSSL 3, not 4.

The dynamic relocations, by type:

```bash
readelf -rW libcrypto.so.4 | awk "/R_X86_64/ {print \$3}" | sort | uniq -c
readelf -rW libssl.so.4 | awk "/R_X86_64/ {print \$3}" | sort | uniq -c
readelf -rW libcrypto.so.4 | grep GLOB_DAT | awk "{print \$3, \$5}"
```

```
      7 R_X86_64_GLOB_DAT
    153 R_X86_64_JUMP_SLOT
  31810 R_X86_64_RELATIVE
     28 R_X86_64_64
     77 R_X86_64_GLOB_DAT
    610 R_X86_64_JUMP_SLOT
   2595 R_X86_64_RELATIVE
R_X86_64_GLOB_DAT __gmon_start__
R_X86_64_GLOB_DAT _ITM_deregisterTMCloneTable
R_X86_64_GLOB_DAT _ITM_registerTMCloneTable
R_X86_64_GLOB_DAT __cxa_finalize@GLIBC_2.2.5
R_X86_64_GLOB_DAT stdin@GLIBC_2.2.5
R_X86_64_GLOB_DAT strcmp@GLIBC_2.2.5
R_X86_64_GLOB_DAT stderr@GLIBC_2.2.5
```

- **Few `GLOB_DAT`/`JUMP_SLOT` in `libcrypto.so.4`:** with
  `-Bsymbolic` and the version script, the linker binds the library's
  references to its own symbols inside the library. It turns their GOT
  loads (the `GOTPCRELX` of 8.2) into direct addresses and their pointers
  in data into `RELATIVE` relocations. What stays symbolic refers to
  glibc and gcc's start-up files.
- **`libssl.so.4`:** its `GLOB_DAT`/`JUMP_SLOT`/`R_X86_64_64` relocations
  mostly refer to `libcrypto.so.4`.
- The order of the `GLOB_DAT` lines may differ.

The relocations of one object (code; section 8.2 for a GOT load of the
object's own symbol):

```bash
readelf -rW crypto/libcrypto-shlib-cryptlib.o | grep -E "GOTPCREL|PLT32" | awk "{print \$3, \$5}"
```

```
R_X86_64_PLT32 OPENSSL_showfatal
R_X86_64_PLT32 abort
R_X86_64_REX_GOTPCRELX stderr
R_X86_64_PLT32 vfprintf
```

(Calls go through the PLT, data defined elsewhere through the GOT.)

The dynamic symbols:

```bash
readelf --dyn-syms -W libcrypto.so.4 | awk "\$7 != \"UND\" && \$5 == \"GLOBAL\"" | wc -l
readelf --dyn-syms -W libssl.so.4 | awk "\$7 != \"UND\" && \$5 == \"GLOBAL\"" | wc -l
nm -D --defined-only libcrypto.so.4 | grep -wE "EVP_sha256|OPENSSL_init_crypto|EVP_MD_fetch"
nm -D --undefined-only libssl.so.4 | grep -c "@OPENSSL_"
nm -D --undefined-only libcrypto.so.4 | head -5
```

```
6206
630
000000000027d770 T EVP_MD_fetch@@OPENSSL_4.0.0
0000000000299ef0 T EVP_sha256@@OPENSSL_4.0.0
00000000002d3080 T OPENSSL_init_crypto@@OPENSSL_4.0.0
646
                 w _ITM_deregisterTMCloneTable
                 w _ITM_registerTMCloneTable
                 U __cmsg_nxthdr@GLIBC_2.2.5
                 w __cxa_finalize@GLIBC_2.2.5
                 U __errno_location@GLIBC_2.2.5
```

- **Exports:** `libcrypto.so.4` exports 6206 global symbols and
  `libssl.so.4` 630, versioned `OPENSSL_4.0.0` by the version script.
- **`libssl.so.4`** takes 646 symbols from `libcrypto.so.4`.
- Addresses differ in another build.

## 10. Known limitations

* **`test/rsa_complex.c`: resolved by `_Complex` stage C1**
  (`docs/COMPAT_AUDIT.md` §38). It was the exception with which G12 was
  closed (§34–§37), because `_Complex` was `E0900` and `make` exited 2.
  It now compiles and `make` exits 0. A `_Complex long double` *result*,
  `__mulxc3` and `__divxc3` were `E0900` after C1 and are implemented
  since stage C2 (§39, 2026-12-06), which built and tested this
  configuration again on both backends (`make` exit 0, `make run_tests`
  PASS). `rsa_complex.c` now reads `<complex.h>` through frcc's
  `lib/include/complex.h`, which adds `CMPLX`.
* **The assembler modules are not compiled by frcc.** 45 of the 832
  objects of `libcrypto.so.4` (90 `.s` files in the whole build) are
  OpenSSL's perlasm output, assembled by GNU as through `cc`. A
  `libcrypto` made of frcc objects only would need `no-asm`, which is a
  different configuration and was **not tested** with franker-native.
* **Linking is done by the system `cc`/`ld`** (frcc has no linker); `cc`
  adds gcc's start-up files (section 8.4).
* **32 recipes are skipped by OpenSSL** for this configuration
  (section 7). They are not run and are not counted as passed.
* frcc predefines neither `__PIC__` nor `__PIE__` (gcc does). OpenSSL does
  not depend on them here: its commands pass `-DOPENSSL_PIC` themselves.
* In shared-library code, frcc's optimizer may inline a function of
  default visibility into its callers in the same file. That is clang's
  default (`-fno-semantic-interposition`), not gcc's. With OpenSSL's
  `-Bsymbolic` the library's references bind inside it anyway.
* **Not tested:**
  - `make install`;
  - `make depend` in this tree;
  - other configurations with franker-native (`no-shared` with `pic`,
    `no-asm`, `enable-fips`, other `CFLAGS`);
  - a build on the Windows host (frcc's Windows target is COFF, and
    native Windows support is milestone M8);
  - section 8.5.

## 11. Mistakes to avoid

* **A `make` without `FRCC_BACKEND=franker-native`.** frcc-cc then uses
  Cranelift for whatever make rebuilds. Since make rebuilds only
  outdated objects, the tree silently mixes backends. Detect it with
  section 8.3: `C-with-eh_frame` lower than `from-C`.
* **`FRCC` not set.** frcc-cc falls back to
  `/root/frcc-close/target/release/frcc`, an old binary.
* **Building in the source directories on `/mnt/c` or in
  `/home/franker/openssl-frcc`.** Always use a copy (section 4).
* **`make test` instead of `make run_tests`**: `make test` was not
  validated (section 7).
* **`make -n -B`** to look at commands: it reconfigures the tree
  (section 8.5).
* **`no-pic`.** It was the workaround before franker-native had
  `--shared-pic`, and is not needed any more. It disables shared
  libraries and modules; 65 recipes are then skipped.

# Benchmarks

All numbers below were produced by `frcc bench` on the stated machine and are
stored raw in `benchmarks/results/`. Nothing is estimated. FRC is at
milestone 1; these are baseline measurements, not a performance claim.

## Methodology

* Harness: `crates/frc-bench`, driven by
  `frcc bench --compare=gcc,clang --runs 5 --save benchmarks/results/<date>.json`.
* Programs: `benchmarks/programs/*.c` — a CPU-bound integer n-body
  (`nbody_int`), a memory-bound sieve over 20 M bytes (`sieve`), a 256³ double
  matrix multiply (`matmul`), a string tokenizing/hashing loop (`strings`),
  a compile-time stress file with 80 functions and an 80-way switch
  (`compile_large`) and, since milestone 3.1, a call-heavy struct-by-value
  workload (`struct_abi`).
* For each program × optimization flag × compiler: the compiler is invoked
  5 times producing an executable (**compile time includes linking** for both
  frcc and gcc, since both drive `cc`/`ld`); the executable is run 5 times.
  Minimum and median wall-clock times are reported. Peak RSS is read from
  GNU `time -f %M` on the first compile (it is the maximum RSS over the
  compiler process tree, so it includes the linker). Binary size is the final
  executable size.
* Identical machine, flags as listed under "Compilers", programs' output is
  checked to be identical across compilers.
* Known limitations of the methodology: wall-clock on a desktop machine (no
  CPU pinning, no frequency locking); only one host; clang was not installed
  on the benchmark machine; 5 runs is a small sample.

## Results — rcx and rdx allocatable in franker-native (2026-11-22)

The native allocator hands out `rcx` and `rdx` too (12 GPRs;
`docs/CODEGEN_AUDIT.md`, N6). Three native builds measured interleaved
(compiler before N6, N6 with `FRCC_DISABLE_PASSES=alloc-rcx-rdx`, N6), 5
layouts; raw: `benchmarks/results/2026-11-22-n6-rcx-rdx-x86_64-linux.md`.
zlib compress of realistic data 1425 → 1226 ms (gcc -O2: 1208), of text
310 → 303; decompression unchanged (±1 %, 2.5 % fewer instructions).
`lz` −23 %, `strings` −3.6 %, `struct_abi` −2.8 %, `mixed` −2.6 %,
`matmul` −2.2 %, `kernels` −1.2 %; `sieve` identical code; `branchy`
+1.9 % (same instructions, a padding `nop` moved into the vector loop),
`interp` +0.2 %. zlib `.text` −4.3 %, stack-operand instructions −22 %;
compile time unchanged.

## Results — loads across blocks (2026-11-22)

`cse` reuses loaded and stored values across blocks (`docs/CODEGEN_AUDIT.md`,
N9). A/B of one binary (`FRCC_DISABLE_PASSES=cse-blocks`), raw:
`benchmarks/results/2026-11-22-load-cse-blocks-x86_64-linux.md`. Code
changed only in `ptrs` (−4.5 % Cranelift / −2.6 % native), `mixed` (−0.6 % /
−1.8 %), `kernels` (−0.5 % / +0.9 %), `strings` (native +1.0 %),
`struct_abi` (+0.5 % / +1.9 %); zlib compress of realistic data 1352 → 1301
ms (Cranelift), 1466 → 1438 (native). Compile time of zlib at `-O2` +8 %.

## Results — select formation (2026-11-21)

`select-form` and native `cmp; cmovcc` (`docs/CODEGEN_AUDIT.md`, N3). A/B
of one binary (`FRCC_DISABLE_PASSES=select-form`), raw:
`benchmarks/results/2026-11-21-select-form-x86_64-linux.md`. New program
`branchy` (unpredictable clamp/abs/threshold/sign on random data), one
layout, cycles: Cranelift 2982 M → **143 M**, native 2544 M → **259 M**,
gcc -O2 169 M (branch misses 100 M → 0). The other twelve programs move
within ±2 % (`interp` −1.5 %, Cranelift `lz` −3.6 %); zlib native
compress of realistic data 1485 → 1455 ms.

## Results — code-quality audit fixes (2026-11-21, after the zlib work)

`docs/CODEGEN_AUDIT.md`: parameters in their ABI registers (N1),
division by constants without `div` (N2), every loop rotated for
Cranelift (N4), `cmp r, 0` → `test`/nothing (N7a), `sqrt` as an
instruction (F1), no false dependencies in scalar float code (F2).
Median over 5 code layouts of the best of 5 runs (ms); "before" = commit
`84af0b9` for the first eight programs, the working tree before these
fixes for the four new ones. Raw:
`benchmarks/results/2026-11-21-codegen-audit-x86_64-linux.md`.

| Program | native before | native now | Cranelift before | Cranelift now | gcc -O2 | gcc -O3 |
|---|---:|---:|---:|---:|---:|---:|
| fp (new) | 102.2 | **44.3** | 50.2 | **47.5** | 36.0 | 29.4 |
| nbody_int | 196.3 | **131.8** | 130.4 | 131.4 | 125.4 | 123.5 |
| strings | 70.1 | **50.4** | 66.4 | **57.4** | 41.3 | 42.9 |
| interp (new) | 347.3 | **321.3** | 360.6 | 353.1 | 335.4 | 335.5 |
| reductions | 52.3 | **48.6** | 86.8 | **61.0** | 82.0 | 74.4 |
| kernels | 83.9 | 82.8 | 100.7 | **81.1** | 71.7 | 66.0 |
| matmul | 18.2 | 18.2 | 23.0 | **17.7** | 22.6 | 13.4 |
| struct_abi | 214.9 | 206.3 | 192.7 | 186.8 | 414.7 | 414.6 |
| mixed | 123.5 | 125.4 | 109.6 | 106.3 | 101.1 | 100.4 |
| lz (new) | 342.0 | 339.5 | 294.0 | 287.4 | 240.8 | 225.7 |
| ptrs (new) | 337.2 | 323.9 | 339.9 | 328.4 | 306.2 | 312.0 |
| sieve | 621.2 | 481.4 | 435.4 | 549.0 | 549.0 | 519.2 |

`sieve` and `ptrs` are memory-bound and were noisy in the "now" run (gcc's
own `sieve` moved from 416 to 549 ms between runs): no conclusion from
them. frcc is now faster than gcc -O2 on `interp` (native), `reductions`,
`matmul` (both), `struct_abi`; +5 % on `nbody_int`; the largest
remaining gaps are `strings` (+22 % native), `fp` (+23 %), `lz` (+19 %
Cranelift, +41 % native) and `mixed` (+24 % native). zlib `minigzip -6`
(ms): compress txt native 312 / Cranelift 311 (gcc 407), compress mixed
native 1502 / Cranelift 1355 (gcc 1239), decompress txt 88 / 77 (gcc 78).

## Results — zlib code quality (2026-11-21)

Short-circuit conditions as branches and blocks in emission order (irgen),
bottom-tested counted loops / loops walking down / saturating subtraction
in the vectorizer (`docs/OPTIMIZER.md`), branch alignment against the JCC
erratum, no mask before 32/64-bit variable shifts and a repeated-copy
peephole in franker-native (`docs/NATIVE_BACKEND.md`). Raw data and
methods: `benchmarks/results/2026-11-21-zlib-code-quality-x86_64-linux.md`.

zlib `minigzip` (develop), ms, median over 5 code layouts of the best of 3
runs (min–max); `txt` 82 MB of one repeated line, `mixed` 34 MB of text
and an executable:

| Build | compress txt | compress mixed | decompress txt | decompress mixed |
|---|---:|---:|---:|---:|
| gcc -O2 | 406 (370–407) | **1221** | **77** | **132** |
| frcc Cranelift before | 574 | 1696 | 90 | 151 |
| frcc Cranelift now | **313** (305–423) | 1358 | 82 | 143 |
| frcc native before | 479 | 1877 | 97 | 158 |
| frcc native now | **313** (312–314) | 1467 | 89 | 141 |

Benchmark programs, `-O2`, median over 5 layouts of the best of 5 runs
(ms), against `84af0b9`:

| Program | native before | native now | Cranelift before | Cranelift now | gcc -O2 |
|---|---:|---:|---:|---:|---:|
| strings | 70.1 | **55.9** | 66.4 | 63.7 | 41.3 |
| sieve | 621.2 (432–712) | **418.1** (411–454) | 435.4 | 433.9 | 430.4 |
| reductions | 52.3 | **47.4** | 86.8 | 86.9 | 82.8 |
| struct_abi | 214.9 | 212.3 | 192.7 | 186.9 | 414.7 |
| kernels | 83.9 | 83.1 | 100.7 | 100.4 | 72.0 |
| matmul | 18.2 | 18.0 | 23.0 | 22.9 | 22.8 |
| nbody_int | 196.3 | 196.8 | 130.4 | 130.3 | 125.2 |
| mixed | 123.5 | 123.6 | 109.6 | 109.5 | 100.4 |

No program got slower beyond the layout noise. Native `.text` −1 % to +4 %
(branch alignment), Cranelift unchanged. On zlib the remaining gap is the
`mixed` input (realistic data: Cranelift +11 %, native +20 % against gcc
-O2); Cranelift keeps 2 of 5 layouts about 40 % slower on `txt` (it places
the branches; frcc cannot pad them).

## Results — M4 follow-ups: widening/narrowing, conditional bodies, AVX2 (2026-11-18)

`docs/OPTIMIZER.md` ("Widening/narrowing, conditional bodies, AVX,
LFTR"). `-O2`, median over 5 code layouts of the best of 5 runs (ms), idle
i5-9400 (AVX2), against `a3972a0` (before the vector reductions). Full
tables (ranges, code sizes, compile time):
`benchmarks/results/2026-11-18-vector-widen-cond-avx-x86_64-linux.md`;
reproduce with `BASELINE=<older frcc> sh benchmarks/runtime.sh
target/release/frcc 5` and `EXTRA=-mavx2 sh benchmarks/runtime.sh
target/release/frcc 5`. New program `mixed.c` (u8 image with saturation,
sum of absolute differences, i16 → double, conditional sum, range count).

| Program | native before | native now | native -m avx2 | Cranelift before | Cranelift now | gcc -O2 | gcc -O2 -mavx2 |
|---|---:|---:|---:|---:|---:|---:|---:|
| mixed | 333.0 | **123.7** | **59.7** | 430.7 | **108.6** | 103.6 | 72.8 |
| reductions | 170.6 | **51.9** | **39.0** | 299.1 | **86.4** | 81.6 | 47.3 |
| kernels | 82.5 | 83.8 | **68.9** | 105.4 | 100.2 | 71.2 | 42.1 |
| matmul | 18.1 | 18.2 | **13.5** | 23.0 | 23.0 | 22.7 | 10.0 |
| nbody_int | 196.0 | 195.5 | 195.5 | 130.7 | 130.2 | 125.2 | 125.2 |
| strings | 70.0 | 69.9 | 69.9 | 66.4 | 66.4 | 41.2 | 41.2 |
| struct_abi | 214.8 | 214.9 | 215.0 | 193.9 | 193.7 | 414.5 | 423.9 |
| sieve | 452.3 | 440.2 | 433.5 | 540.0 | 610.3 | 426.5 | 427.0 |

`sieve` is noisy (Cranelift ranges 518–652 vs 511–792 ms). `-m avx2` is
opt-in (the default runs on every x86-64 CPU). Code size: `.text` of
`mixed` 1718 → 6843 bytes (native), `sieve` 779 → 1998 (a vectorized
count loop in three unrolled copies), `kernels` +5 %. Compile time
unchanged except −33 % on a reduction-heavy unit.

## Results — M4 follow-up: vector reductions (2026-11-17)

Integer reductions in the vectorizer (`docs/OPTIMIZER.md`, "Vector
reductions"). `-O2`, median over 5 code layouts of the best of 5 runs (ms),
idle i5-9400, against `a3972a0`. Full tables (ranges, code sizes, compile
time): `benchmarks/results/2026-11-17-vector-reductions-x86_64-linux.md`;
reproduce with `BASELINE=<older frcc> sh benchmarks/runtime.sh
target/release/frcc 5`. New program `reductions.c` (int and long sums, an
xor checksum, and/or masks, a copy that sums what it copies).

| Program | native before | native now | Cranelift before | Cranelift now | gcc -O2 |
|---|---:|---:|---:|---:|---:|
| reductions | 171.3 | **52.4** | 298.7 | **86.4** | 81.8 |
| matmul | 18.1 | 18.0 | 22.8 | 22.9 | 22.6 |
| kernels | 83.8 | 82.6 | 105.7 | 105.8 | 71.5 |
| nbody_int | 195.0 | 196.4 | 130.8 | 130.5 | 125.3 |
| strings | 69.9 | 69.8 | 66.3 | 66.3 | 41.1 |
| struct_abi | 214.5 | 214.8 | 192.3 | 192.5 | 414.2 |
| sieve | 406.8 | 411.1 | 427.4 | 501.5 | 396.4 |

`sieve`'s code is byte-identical before and after (the Cranelift
difference is noise; ranges 418–446 vs 480–580 ms); the other differences
outside `reductions` are within the measured ranges. Code size: `.text` of
`reductions` +24 % (native) / +16 % (Cranelift), unchanged for the other
programs except `nbody_int` (+22 bytes: a checksum loop run once). Compile
time (`-j1`, min of 15 runs): unchanged on 5000 small functions with loops
and `compile_large.c`; a unit of 2000 reduction loops optimizes 33 % faster
and is 45 % larger.

## Results — milestone 6: franker-native code quality (2026-11-17)

Register allocation with live ranges with holes, loop-weighted spilling,
move coalescing, splitting around calls and rematerialization-aware
spilling; addressing modes, load + extension fusion, short branches,
peephole (`docs/NATIVE_BACKEND.md`). Only franker-native changed. `-O2`,
median over 5 code layouts of the best of 5 runs (ms), idle machine. Full
tables (with ranges, code sizes, compile time):
`benchmarks/results/2026-11-17-m6-native-x86_64-linux.md`; reproduce with
`BASELINE=<older frcc> sh benchmarks/runtime.sh target/release/frcc 5`
and `BASELINE=… sh benchmarks/function_codegen.sh target/release/frcc 5`.

| Program | native before M4 | native M4 | native now | Cranelift | gcc -O2 |
|---|---:|---:|---:|---:|---:|
| matmul | 78.6 | 81.4 | **33.2** | 55.4 | 22.5 |
| nbody_int | 213.0 | 216.6 | **197.4** | 132.9 | 125.1 |
| sieve | 592.7 | 573.0 | 467–561 | 493.5 | 415.0 |
| strings | 89.0 | 102.0 | **71.8** | 67.3 | 41.1 |
| struct_abi | 260.1 | 232.6 | **214.7** | 191.0 | 414.8 |

* Against milestone 4: −59 % `matmul`, −30 % `strings`, −9 % `nbody_int`,
  −8 % `struct_abi`; `sieve` is memory-bound and moves by ±15 % with the
  layout (two runs: 467 and 561 ms), no change is claimed for it. Every
  program is now faster than before milestone 4 — the slowdowns M4's
  inlining caused with this backend are gone.
* `.text` of the 6 benchmark and 22 end-to-end programs: 39 475 → 31 766
  bytes (−19.5 %); move coalescing alone accounts for 12 %, short
  branches for 5 %.
* Compile time (one thread): native code generation of 4 functions × 2500
  branches 809 → 160 ms, of 5000 small functions 74 → 120 ms; whole
  `-O2` compilations −33 % and +5 % respectively; Cranelift unchanged.

## Results — milestone 4: optimizer depth (2026-11-17)

Run time of the benchmark programs, `-O2`, median over 5 code layouts of
the best of 3 runs (ms; the range over the layouts in parentheses where it
is wide). "before" = `b0f89c6` (milestone 3 code generation). Full table
with `-O3`, `-Os`, code sizes and gcc:
`benchmarks/results/2026-11-17-m4-optimizer-x86_64-linux.md`; reproduce
with `BASELINE=… sh benchmarks/runtime.sh target/release/frcc 3 "-O2 -O3 -Os"`.

| Program | cranelift before | cranelift M4 | native before | native M4 | gcc -O2 |
|---|---:|---:|---:|---:|---:|
| matmul | 55.1 | 55.4 | 78.7 | 81.5 | 22.5 |
| nbody_int | 133.9 | 133.4 | 213.3 | 216.6 | 125.2 |
| sieve | 536 (459–628) | 571 (459–629) | 491 | 502 | 525 |
| strings | 72.0 (65–80) | 67.4 (65–74) | 88.7 | 102.0 | 41.2 |
| struct_abi | 240.8 | 190.1 | 260.5 | 232.6 | 415.0 |

Reading these numbers:

* With Cranelift (the default backend) the deeper optimizer is faster or
  equal everywhere: −21 % on the call-heavy `struct_abi` (inlining,
  SROA), −6 % on `strings`; `matmul` and `nbody_int` are unchanged within
  0.5 %. `sieve` is memory-bound and its run time moves by ±15 % with the
  code layout for both compilers; no difference can be read from it.
* With franker-native, `struct_abi` is 11 % faster but `strings` is 15 %
  slower, `matmul` 4 % and `nbody_int` 1.5 %. In each case the optimized
  FIR is better (fewer instructions, no calls in the hot loop) and the
  native register allocator spills a value of the hot loop of the bigger
  function: it chooses spill victims by "interval ends last", not by uses
  in loops. Milestone 6's allocator work targets exactly this.
* `-Os` keeps code at or below the milestone-3 `-O2` size for most
  programs (`.text` columns of the full table) while being as fast as
  `-O2` with Cranelift.
* Code layout matters: a single binary's run time moves by up to 25 %
  between layouts (the reason for the five-layout method, see
  `docs/OPTIMIZER.md`).
* Compile time: the optimizer costs 1.5–2.5× the milestone-3 optimizer on
  units with many functions and loops when run on one thread; whole
  compilations with the default `-j` are faster than before milestone 4
  (`docs/OPTIMIZER.md`, "Compile time").

## Results — milestone 3 complete: parallel optimizer, fewer allocations (2026-11-16)

Same workloads and machine as the next section; "before" is `b0f89c6`
(no parallelism inside a unit), "after" the finished milestone 3 (the
optimizer and code generation of a unit run on the threads of the build,
FIR accessors no longer allocate). Best of 5 runs, ms. Full tables:
`benchmarks/results/2026-11-16-m3-complete-x86_64-linux.md`.

Optimizer phase, `-O2`:

| Workload | Backend | before | after -j1 | after -j2 | after -j4 | after -j6 |
|---|---|---:|---:|---:|---:|---:|
| medium (300 functions) | cranelift | 18.7 | 16.1 | 9.0 | 5.1 | 3.9 |
| many (5000 functions) | cranelift | 317.1 | 273.4 | 155.7 | 85.9 | 66.0 |
| many | franker-native | 313.7 | 270.1 | 155.3 | 85.1 | 64.0 |
| large (4 functions) | cranelift | 518.1 | 410.9 | 240.2 | 166.4 | 171.2 |
| large | franker-native | 514.8 | 442.4 | 259.0 | 169.6 | 163.8 |

Whole compilation of one unit (wall clock of `frcc build -c`):

| Workload | Backend | before (-j6) | after -j1 | after -j6 | before / after -j6 |
|---|---|---:|---:|---:|---:|
| medium, `-O2` | cranelift | 62.5 | 59.5 | 26.9 | 2.32x |
| medium, `-O2` | franker-native | 39.7 | 37.0 | 22.0 | 1.80x |
| many, `-O0` | cranelift | 653.9 | 652.4 | 352.4 | 1.86x |
| many, `-O2` | cranelift | 1017.8 | 980.4 | 425.3 | 2.39x |
| many, `-O0` | franker-native | 339.2 | 323.3 | 312.2 | 1.09x |
| many, `-O2` | franker-native | 657.3 | 607.7 | 342.3 | 1.92x |
| large, `-O2` | cranelift | 1859.1 | 1699.8 | 723.6 | 2.57x |
| large, `-O2` | franker-native | 1618.0 | 1505.7 | 842.9 | 1.92x |

Reading these numbers:

* On one thread the optimizer is 14–21 % faster than before in this run
  (fewer allocations, `docs/PROFILING.md`; a separate best-of-7
  measurement there gives 12–28 %); the output is byte-identical.
* On 6 cores the optimizer phase of a 5000-function unit is 4.1–4.2×
  faster than on one thread; the four large functions reach 2.4–2.7×
  (four jobs; memory-bound, see the code generation section below).
* For a big unit at `-O2` the whole compilation is 1.9–2.6× faster than
  before at `-j6`. What remains is mostly the sequential frontend
  (preprocess, parse, sema, irgen: about 200 ms of the 5000-function
  unit). `franker-native -O0` gains little: there is little to
  parallelize (no optimizer, code generation is 20 % of the time).
* Small units (fewer than about 1500 FIR instructions) run exactly the
  serial code path; `tiny` and `small` rows in the raw table are equal
  within noise.
* Builds of many units are unchanged (48 × 300 functions, `-j6`):
  cranelift `-O0` 346 ms (4.57×), `-O2` 557 ms (5.08×), franker-native
  `-O0` 182 ms (3.36×), `-O2` 310 ms (4.72×) — the same as at M3.2 within
  the run-to-run noise.

Startup (`benchmarks/startup.sh`): `frcc --version` 1.25 ms, `emit-object`
of a tiny file 1.6–1.8 ms, an incremental build that hits the cache
1.7 ms (minimum of 300 runs; medians and budgets in `docs/PROFILING.md`).

## Results — parallel code generation inside a unit (2026-11-16)

One translation unit per build (six for `mixed`), `frcc build -c -j N`,
best of 5 runs, milliseconds, 6-core machine described below. "before" is
commit `b0f89c6` (code generation on one thread). Full table for every
`-j` and both compilers:
`benchmarks/results/2026-11-16-function-codegen-x86_64-linux.md`;
reproduce with `sh benchmarks/function_codegen.sh` (generated sources).

Workloads: `tiny` 1 function; `small` 20 functions (185 lines); `medium`
300 functions (2 705 lines); `many` 5000 functions (45 005 lines); `large`
4 functions of 2500 branches each (20 017 lines); `mixed` = `many` plus
five `small` units in one build.

Code generation phase (`times_ms.codegen`):

| Workload | Backend | before | -j1 | -j2 | -j4 | -j6 | -j1 / -j6 |
|---|---|---:|---:|---:|---:|---:|---:|
| medium | cranelift -O0 | 23.5 | 23.5 | 12.2 | 6.7 | 5.1 | 4.62x |
| medium | cranelift -O2 | 26.3 | 25.9 | 13.5 | 7.4 | 5.7 | 4.56x |
| medium | franker-native -O0 | 4.3 | 4.2 | 2.5 | 1.6 | 1.4 | 2.90x |
| medium | franker-native -O2 | 4.0 | 4.2 | 2.3 | 1.4 | 1.5 | 2.82x |
| many | cranelift -O0 | 397.2 | 392.9 | 198.9 | 102.6 | 96.5 | 4.07x |
| many | cranelift -O2 | 431.0 | 429.5 | 223.0 | 118.4 | 84.0 | 5.11x |
| many | franker-native -O0 | 71.2 | 75.2 | 40.8 | 23.3 | 18.1 | 4.16x |
| many | franker-native -O2 | 71.5 | 74.1 | 42.7 | 24.6 | 20.4 | 3.63x |
| large | cranelift -O0 | 461.0 | 433.6 | 265.6 | 182.9 | 185.1 | 2.34x |
| large | cranelift -O2 | 1101.9 | 1068.8 | 564.3 | 360.3 | 323.7 | 3.30x |
| large | franker-native -O0 | 660.5 | 636.9 | 377.9 | 306.3 | 307.5 | 2.07x |
| large | franker-native -O2 | 821.5 | 824.1 | 588.5 | 478.2 | 509.0 | 1.62x |
| mixed | cranelift -O0 | 398.0 | 401.5 | 207.4 | 115.8 | 98.5 | 4.07x |
| mixed | cranelift -O2 | 464.7 | 447.9 | 234.6 | 130.2 | 101.1 | 4.43x |
| mixed | franker-native -O0 | 71.7 | 75.4 | 41.3 | 24.3 | 20.7 | 3.64x |
| mixed | franker-native -O2 | 69.0 | 73.9 | 43.0 | 25.9 | 21.6 | 3.42x |

Whole compilation (wall clock of the `frcc` process):

| Workload | Backend | before | -j1 | -j2 | -j4 | -j6 | -j1 / -j6 |
|---|---|---:|---:|---:|---:|---:|---:|
| tiny | cranelift -O0 | 2.8 | 3.9 | 3.7 | 3.1 | 3.0 | — |
| tiny | franker-native -O0 | 2.6 | 2.5 | 2.5 | 2.6 | 2.5 | — |
| small | cranelift -O0 | 5.6 | 5.5 | 5.5 | 9.9 | 5.6 | — |
| small | franker-native -O0 | 3.9 | 3.7 | 3.7 | 3.9 | 5.0 | — |
| medium | cranelift -O0 | 41.5 | 41.6 | 30.3 | 24.2 | 22.4 | 1.86x |
| medium | cranelift -O2 | 63.1 | 62.3 | 49.5 | 43.0 | 42.0 | 1.48x |
| medium | franker-native -O0 | 22.1 | 21.0 | 20.7 | 19.5 | 19.0 | 1.11x |
| medium | franker-native -O2 | 41.5 | 40.8 | 38.8 | 37.8 | 38.4 | 1.06x |
| many | cranelift -O0 | 659.8 | 654.8 | 458.0 | 367.7 | 378.4 | 1.73x |
| many | cranelift -O2 | 1019.8 | 1011.2 | 799.8 | 725.3 | 659.8 | 1.53x |
| many | franker-native -O0 | 353.6 | 357.4 | 328.1 | 277.1 | 291.1 | 1.23x |
| many | franker-native -O2 | 674.8 | 667.0 | 628.1 | 616.6 | 607.7 | 1.10x |
| large | cranelift -O0 | 685.7 | 649.5 | 493.9 | 402.4 | 410.8 | 1.58x |
| large | cranelift -O2 | 1868.8 | 1809.3 | 1295.6 | 1207.3 | 1033.2 | 1.75x |
| large | franker-native -O0 | 885.3 | 854.2 | 596.4 | 522.4 | 521.9 | 1.64x |
| large | franker-native -O2 | 1603.9 | 1631.5 | 1443.3 | 1268.1 | 1344.6 | 1.21x |
| mixed | cranelift -O0 | 665.4 | 672.0 | 458.1 | 371.7 | 361.6 | 1.86x |
| mixed | cranelift -O2 | 1127.5 | 1037.8 | 800.2 | 697.3 | 662.2 | 1.57x |
| mixed | franker-native -O0 | 339.2 | 348.2 | 296.4 | 281.4 | 280.5 | 1.24x |
| mixed | franker-native -O2 | 654.9 | 685.5 | 628.8 | 599.8 | 588.6 | 1.16x |

Reading these numbers:

* **The code generation phase scales 3.6–5.1× on 6 cores for units with
  thousands of small functions** and 2.8–4.6× for 300 functions. The
  objects are byte-identical in every column.
* **The whole compilation gains far less: 1.5–1.9× with Cranelift, 1.1–1.2×
  with franker-native** on the many-function units. Code generation is
  60 % of a Cranelift `-O0` compilation of `many` but 20 % of a
  franker-native one (11 % at `-O2`); the frontend (about 220 ms for
  `many`) and the optimizer (about 320 ms at `-O2`) run on one thread.
  With franker-native the remaining time is almost entirely frontend and
  optimizer.
* **Few large functions scale worse (1.6–3.3× for four equal functions).**
  At most four threads have work. Four *separate processes* compiling the
  same unit at once are each 1.33–1.40× slower than one alone on this
  machine (442 → 590 ms with Cranelift, 642 → 900 ms with franker-native),
  so about 3× is what the hardware gives for this workload (memory
  bandwidth and cache: one such function has a working set of tens of
  megabytes); the rest is page-fault contention inside one process (system
  time doubles). franker-native `-O2` does not improve beyond four threads
  and is slightly worse at `-j6` than at `-j4`.
* **Small units are not affected**: `tiny` and `small` have no work for a
  second thread (the threshold is 1500 FIR instructions per thread) and
  run exactly the serial code path. The differences in those rows
  (±1 ms, single outliers such as 9.9 ms) are process start-up noise;
  both compilers show the same outliers.
* **`-j1` against the compiler before the change**: equal within noise for
  Cranelift. franker-native's code generation phase of the 5000-function
  unit is 3–5 ms slower (71 → 74–75 ms, about 5 %; 1 % of the whole
  compilation): the functions' code is now kept until all functions are
  done instead of being copied into `.text` one by one. Not optimized
  away.
* `mixed` shows the shared budget: with six units and `-j6` the large unit
  still gets helpers, because the five small units finish within a few
  milliseconds and return their threads.
* One machine, no CPU pinning, best of 5.

Builds of many units behave as in milestone 3.2 (`sh
benchmarks/parallel_build.sh`, 48 units × 300 functions, best of 5; the
M3.2 numbers of the table below in parentheses): with at least as many
units as threads no helper is started until the queue is empty.

| Compiler | -j1 (ms) | -j6 (ms) | speedup at -j6 |
|---|---:|---:|---:|
| frcc cranelift -O0 | 1591 (1578) | 360 (354) | 4.42x (4.46x) |
| frcc cranelift -O2 | 2673 (2698) | 515 (529) | 5.19x (5.10x) |
| frcc franker-native -O0 | 645 (617) | 186 (200) | 3.47x (3.08x) |
| frcc franker-native -O2 | 1588 (1521) | 331 (310) | 4.80x (4.91x) |

The two runs were hours apart on a desktop machine; differences of up to
±7 % go in both directions and are not attributed to the change.

## Results — milestone 3.2, parallel build scaling (2026-11-16)

`frcc build -c -j N` over 48 generated translation units (300 functions
each, 129 840 lines of C in total), wall-clock of the whole command, best
of 5 runs, on the 6-core machine described below (i5-9400, no SMT). Raw
table: `benchmarks/results/2026-11-16-m3.2-parallel-x86_64-linux.md`.
Reproduce with `sh benchmarks/parallel_build.sh` (the sources are generated
deterministically by the script).

| Compiler | -j1 (ms) | -j2 (ms) | -j3 (ms) | -j4 (ms) | -j5 (ms) | -j6 (ms) | speedup at -j6 |
|---|---:|---:|---:|---:|---:|---:|---:|
| frcc cranelift -O0 | 1578 | 806 | 574 | 458 | 391 | 354 | 4.46x |
| frcc cranelift -O2 | 2698 | 1322 | 905 | 713 | 603 | 529 | 5.10x |
| frcc franker-native -O0 | 617 | 339 | 245 | 203 | 190 | 200 | 3.08x |
| frcc franker-native -O2 | 1521 | 783 | 541 | 423 | 359 | 310 | 4.91x |
| gcc -O0 (`xargs -P N`) | 10714 | 5459 | 3712 | 2810 | 2355 | 2003 | 5.35x |
| gcc -O2 (`xargs -P N`) | 68665 | 36623 | 24495 | 18814 | 16177 | 14474 | 4.74x |

Reading these numbers:

* Scaling is close to linear up to 4 jobs (3.4–3.8× at `-j4` for the three
  larger configurations) and reaches 4.5–5.1× on 6 cores. The objects and
  diagnostics are byte-identical for every column (`docs/PARALLEL.md`).
* `franker-native -O0` stops scaling at 5 jobs: the whole build is 0.2 s,
  i.e. 4 ms per unit, and the serial part (process start, starting the
  threads, writing 48 objects from the main thread after all units
  finished) is a visible share of that.
* The gcc rows are a reference for how the same sources scale with one
  process per unit; they are **not** a like-for-like speed comparison:
  gcc `-O2` inlines the 300 static functions of a unit into one caller,
  frcc has no inliner, and frcc's generated code is slower (see below).
* One run on a desktop machine without CPU pinning; best-of-5 hides
  scheduling noise but not thermal or frequency effects.

Single-unit builds are unaffected by the M3.2 changes (nesting counters in
the parser, the driver running on its own 64 MiB-stack thread): the
`frcc bench` programs compile in the same time as in the milestone-3.1 run
(differences within ±1.7 ms on 20–34 ms, both directions), peak RSS is
within ±300 KiB and every binary has the same size and output. Raw data:
`benchmarks/results/2026-11-16-m3.2-x86_64-linux.{json,md}`.

## Results — milestone 3.1, struct passing by value (2026-11-15)

Same machine and method as the milestone-2 section below. Raw data:
`benchmarks/results/2026-11-15-m3.1-x86_64-linux.{json,md}` (all six
programs). New program `struct_abi`: 6 M iterations of calls through
function pointers that pass and return structs by value — two INTEGER
eightbytes, two SSE eightbytes and a 32-byte MEMORY-class struct.

| program | opt | compiler | compile min / median (ms) | compiler peak RSS (KiB) | binary (bytes) | run min / median (ms) | output |
|---|---|---|---|---|---|---|---|
| struct_abi | -O0 | frcc | 21.1 / 21.4 | 9928 | 17952 | 267.9 / 270.9 | `72603` |
| struct_abi | -O0 | frcc-franker-native | 20.0 / 20.3 | 9944 | 17976 | 315.9 / 319.7 | `72603` |
| struct_abi | -O0 | gcc | 37.6 / 38.6 | 24484 | 16360 | 234.3 / 235.5 | `72603` |
| struct_abi | -O2 | frcc | 22.1 / 22.9 | 9968 | 17952 | 238.2 / 240.0 | `72603` |
| struct_abi | -O2 | frcc-franker-native | 20.6 / 20.9 | 9908 | 17976 | 260.6 / 260.7 | `72603` |
| struct_abi | -O2 | gcc | 62.9 / 65.7 | 28056 | 16360 | 413.6 / 415.5 | `72603` |

Observations (measured, not explained beyond what was checked):

* The five existing programs are unchanged within noise against the
  milestone-2 table (-O2 run time, Cranelift / native: matmul 55.2 / 108.1,
  nbody_int 134.4 / 214.6, strings 56.2 / 89.6 ms; sieve varies by ±10 %
  between runs on this machine for every compiler). The ABI work added no
  compile-time cost: 20–22 ms per small file, as before.
* On `struct_abi` both frcc backends are faster at `-O2` than gcc 13 `-O2`
  on this machine, and gcc `-O2` is slower than gcc `-O0`. The cause in
  gcc's code was not investigated (a store-forwarding stall around the
  struct returns is the usual suspect); it is one program on one CPU and
  not a general claim.
* frcc does not optimize aggregate passing yet: a struct parameter is
  always spilled to a stack slot and re-loaded (no scalar replacement of
  aggregates), a MEMORY-class argument is copied twice (caller's argument
  area, then the callee's local) and a returned struct goes through a
  temporary. `-O2` gains only 11–17 % over `-O0` here.

## Results — milestone 2, both backends (2026-11-15)

Same machine and method as below. `frcc` is the Cranelift backend,
`frcc-franker-native` is Franker's own x86-64 backend. The `matmul` and
`strings` checksums were changed to position-weighted ones in this round
(the old ones were always 0), so their run times are not directly
comparable with the milestone-1 table.

Date: 2026-11-15 · CPU: Intel(R) Core(TM) i5-9400 CPU @ 2.90GHz · runs per measurement: 5

Compilers:
- `frcc`: frcc 0.1.0 (`/home/franker/Documents/franker_compiler/target/release/frcc build --backend cranelift`)
- `frcc-franker-native`: frcc 0.1.0 (`/home/franker/Documents/franker_compiler/target/release/frcc build --backend franker-native`)
- `gcc`: gcc (Ubuntu 13.3.0-6ubuntu2~24.04.1) 13.3.0 (`gcc -std=c11 -w`)

| program | opt | compiler | compile min / median (ms) | compiler peak RSS (KiB) | binary (bytes) | run min / median (ms) | output |
|---|---|---|---|---|---|---|---|
| compile_large | -O0 | frcc | 29.3 / 30.9 | 10864 | 32128 | 0.6 / 0.7 | `16107236` |
| compile_large | -O0 | frcc-franker-native | 23.8 / 24.4 | 9856 | 36296 | 0.6 / 0.6 | `16107236` |
| compile_large | -O0 | gcc | 77.6 / 77.8 | 25720 | 26424 | 0.5 / 0.6 | `16107236` |
| compile_large | -O2 | frcc | 33.8 / 34.5 | 11456 | 23936 | 0.5 / 0.6 | `16107236` |
| compile_large | -O2 | frcc-franker-native | 28.2 / 28.5 | 9980 | 28104 | 0.5 / 0.5 | `16107236` |
| compile_large | -O2 | gcc | 233.7 / 234.6 | 33120 | 22336 | 0.5 / 0.5 | `16107236` |
| matmul | -O0 | frcc | 20.5 / 21.1 | 9984 | 18984 | 111.4 / 111.7 | `510` |
| matmul | -O0 | frcc-franker-native | 19.8 / 20.5 | 9956 | 18984 | 128.2 / 128.3 | `510` |
| matmul | -O0 | gcc | 32.7 / 33.0 | 23216 | 16040 | 126.3 / 126.7 | `510` |
| matmul | -O2 | frcc | 21.1 / 21.5 | 10096 | 18984 | 55.4 / 55.4 | `510` |
| matmul | -O2 | frcc-franker-native | 20.6 / 20.9 | 9844 | 18984 | 107.6 / 107.7 | `510` |
| matmul | -O2 | gcc | 51.9 / 52.3 | 27636 | 16040 | 22.4 / 22.6 | `510` |
| nbody_int | -O0 | frcc | 20.0 / 20.5 | 9824 | 17680 | 232.0 / 232.4 | `34976455` |
| nbody_int | -O0 | frcc-franker-native | 19.7 / 20.0 | 9980 | 17752 | 237.2 / 237.3 | `34976455` |
| nbody_int | -O0 | gcc | 33.7 / 34.4 | 22568 | 16072 | 154.2 / 154.8 | `34976455` |
| nbody_int | -O2 | frcc | 20.6 / 20.9 | 9928 | 17680 | 134.3 / 134.4 | `34976455` |
| nbody_int | -O2 | frcc-franker-native | 20.0 / 20.3 | 9776 | 17752 | 214.4 / 214.5 | `34976455` |
| nbody_int | -O2 | gcc | 51.2 / 51.2 | 26888 | 16080 | 125.0 / 125.1 | `34976455` |
| sieve | -O0 | frcc | 20.4 / 20.9 | 10008 | 24000 | 638.8 / 654.8 | `3811821` |
| sieve | -O0 | frcc-franker-native | 20.2 / 20.4 | 9884 | 24000 | 609.8 / 667.5 | `3811821` |
| sieve | -O0 | gcc | 32.0 / 32.3 | 21388 | 16088 | 655.1 / 673.8 | `3811821` |
| sieve | -O2 | frcc | 20.8 / 21.2 | 9896 | 24000 | 487.0 / 503.7 | `3811821` |
| sieve | -O2 | frcc-franker-native | 20.2 / 20.7 | 9976 | 24000 | 473.6 / 490.7 | `3811821` |
| sieve | -O2 | gcc | 44.1 / 44.4 | 25592 | 16096 | 428.3 / 442.4 | `3811821` |
| strings | -O0 | frcc | 20.5 / 20.8 | 9912 | 24032 | 128.2 / 128.5 | `3007831126 1835040` |
| strings | -O0 | frcc-franker-native | 20.1 / 20.5 | 9972 | 24032 | 133.2 / 133.3 | `3007831126 1835040` |
| strings | -O0 | gcc | 33.3 / 33.4 | 22196 | 16080 | 103.5 / 103.6 | `3007831126 1835040` |
| strings | -O2 | frcc | 21.3 / 21.6 | 10008 | 24032 | 56.6 / 56.7 | `3007831126 1835040` |
| strings | -O2 | frcc-franker-native | 20.7 / 20.8 | 9940 | 24032 | 89.4 / 89.6 | `3007831126 1835040` |
| strings | -O2 | gcc | 51.1 / 52.0 | 24924 | 16080 | 41.1 / 41.2 | `3007831126 1835040` |

### Reading these numbers

* **Optimizer**: the new SSA passes (mem2reg, SCCP, CSE, DSE, instcombine)
  made Cranelift-backend code at -O2 faster than at milestone 1:
  `nbody_int` 143 → 134 ms; `sieve` 627 → 487 ms (min). gcc -O2 is still
  ahead: about 2.5× on `matmul`, 1.4× on `strings`, 1.1× on `sieve` and
  `nbody_int`.
* **franker-native vs Cranelift**: the native backend compiles a little
  faster (`compile_large`: 24 vs 31 ms at -O0) but its code is slower at
  -O2: 1.9× on `matmul`, 1.6× on `nbody_int` and `strings`; equal on
  `sieve`. Expected for a first version: whole-interval linear scan without
  splitting, no addressing-mode selection, rel32 branches only, and no
  peephole pass. These are the next M6 items.
* Every program printed the same output with all three compilers.

## Results — milestone 1, 2026-11-15, x86-64 Linux (frcc 0.1.0, Cranelift backend)

Date: 2026-11-15 · CPU: Intel(R) Core(TM) i5-9400 CPU @ 2.90GHz · runs per measurement: 5

Compilers:
- `frcc`: frcc 0.1.0 (`/home/franker/Documents/franker_compiler/target/release/frcc build`)
- `gcc`: gcc (Ubuntu 13.3.0-6ubuntu2~24.04.1) 13.3.0 (`gcc -std=c11 -w`)

| program | opt | compiler | compile min / median (ms) | compiler peak RSS (KiB) | binary (bytes) | run min / median (ms) | output |
|---|---|---|---|---|---|---|---|
| compile_large | -O0 | frcc | 28.3 / 28.4 | 9904 | 32128 | 0.6 / 0.6 | `16107236` |
| compile_large | -O0 | gcc | 74.6 / 75.2 | 25244 | 26424 | 0.5 / 0.5 | `16107236` |
| compile_large | -O2 | frcc | 31.5 / 31.5 | 9872 | 28032 | 0.5 / 0.5 | `16107236` |
| compile_large | -O2 | gcc | 232.0 / 239.3 | 32700 | 22336 | 0.4 / 0.5 | `16107236` |
| matmul | -O0 | frcc | 20.7 / 21.4 | 9976 | 18984 | 105.0 / 105.4 | `0` |
| matmul | -O0 | gcc | 32.4 / 32.9 | 22788 | 16040 | 126.0 / 126.4 | `0` |
| matmul | -O2 | frcc | 20.8 / 21.0 | 9940 | 18984 | 83.0 / 83.3 | `0` |
| matmul | -O2 | gcc | 50.1 / 51.3 | 27064 | 16040 | 16.1 / 16.2 | `0` |
| nbody_int | -O0 | frcc | 19.9 / 20.3 | 9892 | 17680 | 231.9 / 232.0 | `34976455` |
| nbody_int | -O0 | gcc | 32.2 / 32.5 | 22328 | 16072 | 154.2 / 154.2 | `34976455` |
| nbody_int | -O2 | frcc | 20.4 / 20.5 | 9900 | 17680 | 142.7 / 143.1 | `34976455` |
| nbody_int | -O2 | gcc | 51.3 / 51.4 | 26624 | 16080 | 125.2 / 125.3 | `34976455` |
| sieve | -O0 | frcc | 20.3 / 20.3 | 9884 | 24000 | 623.9 / 630.0 | `3811821` |
| sieve | -O0 | gcc | 31.8 / 32.0 | 21296 | 16088 | 645.4 / 653.7 | `3811821` |
| sieve | -O2 | frcc | 20.4 / 20.9 | 9948 | 24000 | 627.1 / 653.7 | `3811821` |
| sieve | -O2 | gcc | 45.3 / 45.4 | 25528 | 16096 | 407.5 / 410.9 | `3811821` |
| strings | -O0 | frcc | 20.5 / 20.9 | 9848 | 24032 | 126.5 / 126.8 | `0 1835040` |
| strings | -O0 | gcc | 33.1 / 33.3 | 21912 | 16080 | 103.8 / 103.9 | `0 1835040` |
| strings | -O2 | frcc | 20.9 / 21.1 | 9912 | 24032 | 99.0 / 99.0 | `0 1835040` |
| strings | -O2 | gcc | 52.7 / 54.0 | 24684 | 16080 | 44.2 / 44.3 | `0 1835040` |

## Reading the numbers honestly

* **Compile time**: frcc is faster than gcc on every program here
  (roughly 1.5× at -O0 on tiny files, 2–7× at -O2 on `compile_large`), and uses
  less than half the peak memory. About 18 ms of every frcc compile is the
  external `cc` link step, so the frontend+backend itself is a few
  milliseconds on these inputs. This is the expected profile for a
  Cranelift-based pipeline; it is not evidence about large real-world
  projects, which are not in the suite yet.
* **Generated code**: gcc -O2 produces clearly faster code: 1.1× on
  `nbody_int`, 1.5× on `sieve`, 2.2× on `strings`, 5× on `matmul`. FRC's
  optimizer at milestone 1 only folds constants, removes dead code and
  simplifies the CFG; every C local still lives in a stack slot (no
  mem2reg, no loop optimizations, no vectorization). Closing this gap is the
  subject of roadmap milestones M2 and M4.
* **-O0 run time** is comparable (frcc slightly faster on `matmul`/`sieve`,
  slower on `nbody_int`/`strings`), which mostly reflects Cranelift's
  register allocation versus gcc's -O0 spilling.
* **Binary size**: frcc executables are larger (17–32 KB vs 16–26 KB) because
  the Cranelift backend emits no size-oriented codegen yet.

## Reproducing

```bash
cargo build --release
./target/release/frcc bench --compare=gcc,clang --runs 5 --save benchmarks/results/$(date -u +%F)-$(uname -m).json
```
Parallel build scaling (prints a Markdown table; `GCC_RUNS=0` skips the gcc
reference rows):

```bash
sh benchmarks/parallel_build.sh target/release/frcc 48 300 5
```

Parallel optimization and code generation inside a unit (optimizer and
code generation phases and wall clock per `-j`; `BASELINE` adds rows for an
older compiler):

```bash
BASELINE=/path/to/older/frcc sh benchmarks/function_codegen.sh target/release/frcc 5
```

Run time and code size of the benchmark programs across code layouts,
against an older compiler and gcc:

```bash
BASELINE=/path/to/older/frcc sh benchmarks/runtime.sh target/release/frcc 3 "-O2 -O3 -Os"
```

Startup budget (exit status 1 when a median is over budget) and an
allocation profile:

```bash
sh benchmarks/startup.sh target/release/frcc 300
python3 benchmarks/tools/allocprof.py --sample 97 target/release/frcc emit-object -O2 big.c -o /dev/null -j1
```

Commit the JSON and update this file with the Markdown table printed by the
command. Please include the CPU model and compiler versions (the harness
records them).

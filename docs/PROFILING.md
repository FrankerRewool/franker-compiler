# Compile-time profiling, allocations and startup

Milestone 3.4. Everything here is measured; the commands that produced
the numbers are given so that they can be reproduced. Reference machine:
Intel Core i5-9400 (6 cores, no SMT), 16 GB, Linux x86-64, release build
(`lto = "thin"`, `debug = 1`).

## Tools

| What | Command |
|------|---------|
| Phases of one build | `frcc build … --stats [--json]`: preprocess, parse, sema, irgen, verify, optimize (with threads), codegen (with threads), link, total, peak RSS, object cache state |
| Profile of one file | `frcc profile FILE [-O2] [--runs N] [-j N] [--top K] [--json]`: min/median/max of every phase over N compilations in one process, time per optimizer pass, the K slowest functions to optimize and to generate code for, peak RSS. Serial by default (`-j 1`), so that the times add up to the work done |
| Allocations | `python3 benchmarks/tools/allocprof.py [--sample N] [--top K] FRCC ARGS…`: number of allocations, bytes requested, peak of live heap, and with `--sample N` the functions responsible for every Nth allocation (inline frames resolved with `addr2line -i`) |
| Startup budget | `sh benchmarks/startup.sh [FRCC] [RUNS]`: median of small commands against a budget; exit status 1 when over |
| Scaling | `benchmarks/parallel_build.sh` (many units), `benchmarks/function_codegen.sh` (one unit, optimizer and code generation phases, optionally against a `BASELINE` compiler) |
| Optimizer scaling with module size | `python3 benchmarks/tools/opt_scaling.py [--frcc PATH] [--sizes 500,1000,2000,4000] [--unit FILE --unit-arg=-I…]`: `frcc profile -O 3 --backend franker-native` of units of N small functions; fails (exit 1) when `cse` or `sroa` time per function at the largest N exceeds 1.5× its value at the smallest N, or when `optimize` of a given unit exceeds `--unit-max-optimize-ms` (default 5). Refuses to run while `openssl speed` runs (`--force` overrides) |
| Object identity of two builds | `python3 benchmarks/tools/objcmp.py BEFORE AFTER [--list]`: compares every `.o` of two build trees (same relative paths); for an ELF object that differs, names the sections that differ. Exit 0 only when every object is identical. Build OpenSSL with `SOURCE_DATE_EPOCH` set, or its `cversion` objects differ by the build date |
| Code patterns of a library | `python3 benchmarks/tools/patterns.py --json OUT.json libcrypto.so.4 …`, then `patterns.py --compare BEFORE.json AFTER.json`: counts the patterns of `docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md` §4.2 in `.text` (`objdump -d -M intel`): redundant moves, epilogues, `and r32,0xffffffff`, `mov r64,-1`, `setcc; test`, rotates, `bswap`, `mul`, `adc`, the REX share, instructions and their bytes. Padding (`nop`, `int3`) and the jump tables frcc puts after a function's code are not counted as instructions. Adjacent instructions only: every row is a lower bound |
| Idiom probes (franker-native) | `cargo test -p frc-driver --test idioms`: 11 functions copied from OpenSSL idioms (rotate, byte-order loads, 64×64→128 multiply, tail call, …), each with a check of gcc's form applied to `frcc emit-asm`; the recorded state of each is a ratchet (`docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md` §8.2) |

`allocprof` is a small C library loaded with `LD_PRELOAD` (built on demand
by the script with gcc): the workspace forbids `unsafe` code, so frcc
cannot install a counting allocator itself. It counts `malloc`, `calloc`,
`realloc`, `posix_memalign` and `aligned_alloc`, which is everything
Rust's system allocator calls.

## Where the time goes

`frcc profile` of the 5000-function unit used throughout (45 005 lines,
`benchmarks/function_codegen.sh` workload `many`), `-O2`, one thread,
best of 7 runs, milliseconds:

| Phase | Cranelift | franker-native |
|-------|---:|---:|
| preprocess | 31 | 31 |
| parse | 53 | 53 |
| sema | 65 | 67 |
| irgen | 49 | 51 |
| optimize | 263 | 268 |
| codegen | 433 | 69 |
| total | 896 | 542 |

Before this milestone the optimizer took 316 ms (Cranelift run) / 320 ms
on the same input. On 6 threads (`-j6`) the optimizer takes 64–70 ms and
code generation 18 ms (native) / 111 ms (Cranelift); the sequential
frontend (~200 ms) is then the largest part.

Inside the optimizer (`frcc profile`, 300-function unit): `mem2reg` 26 %,
`cse` 24 %, `sccp` 16 %, `const-fold` 10 %, `dead-params` 10 %, the rest
under 5 % each.

## Allocation reduction

Sampling the allocations of an `-O2` compilation showed that most of them
came from four FIR accessors that every pass calls in its inner loops and
that returned a freshly allocated `Vec` each time:
`Terminator::successors` (17.5 % of all allocations),
`InstKind::operands` (11.9 %), `InstKind::operands_mut` (10.0 %) and
`Terminator::operands`/`operands_mut`; `cfg::reverse_postorder` called
`successors()` once per step of its depth-first search, and
`cfg::predecessors` allocated one `Vec` per block.

Changes (no change of the produced code — the FIR and the objects of all
end-to-end and benchmark programs and of generated units were compared
byte for byte with the compiler before the change, 552 outputs):

* `operands()`, `operands_mut()` and `successors()` return iterators
  that hold up to three operands inline and borrow the argument lists
  (`frc_ir::Operands`, `OperandsMut`, `Successors`); no `unsafe`.
* `Terminator::successor(i)` / `successor_count()`; the DFS of
  `reverse_postorder` uses them and presizes its stack.
* `cfg::predecessors` returns `Predecessors`: two flat vectors indexed
  like the old `Vec<Vec<Block>>`.

Measured with `allocprof.py` (allocation calls, one thread):

| Compilation | before | after | change |
|-------------|---:|---:|---:|
| 5000 functions, `-O0`, `emit-ir` | 1 976 860 | 1 871 922 | −5 % |
| 5000 functions, `-O2`, Cranelift | 8 021 693 | 4 166 610 | −48 % |
| 5000 functions, `-O2`, franker-native | 8 510 357 | 4 255 897 | −50 % |
| 4 large functions, `-O2`, Cranelift | 8 916 222 | 2 795 258 | −69 % |

Optimizer phase on one thread (best of 7, ms): 5000 functions 316 → 263
(−17 %, Cranelift run) and 320 → 268 (−16 %, native run); four large
functions 566 → 410 (−28 %) and 515 → 451 (−12 %).

Peak live heap is 3.5 MB (2 %) higher at `-O2` on the 5000-function unit
(145.3 → 148.8 MB): the parallel pass manager keeps a stand-in and a slot
per function while it runs.

What remains (sampled, `-O2`, 5000 functions, after the change):
`cfg::predecessors` and `cfg::reverse_postorder` (8–9 % each, one table
per call: several calls per pass and function), `mem2reg::promote`
(8.5 %), `cse` (7 %), `sccp` (7 %); the frontend's share is small
(parser and sema 2 % each). Caching the CFG between passes would remove
most of the first two; not done.

## Startup

`sh benchmarks/startup.sh target/release/frcc 300`, median of 300 runs:

| Command | median | min | budget | |
|---|---:|---:|---:|---|
| process start (/bin/true, reference) | 0.96 | 0.43 | 2 | ok |
| frcc --version | 2.73 | 1.25 | 5 | ok |
| frcc preprocess tiny.c | 2.04 | 1.39 | 6 | ok |
| frcc emit-object tiny.c (cranelift) | 3.41 | 1.83 | 8 | ok |
| frcc emit-object tiny.c (franker-native) | 2.65 | 1.60 | 8 | ok |
| frcc emit-object hello.c (stdio.h) | 2.42 | 2.16 | 10 | ok |
| frcc build -c --incremental tiny.c (hit) | 2.14 | 1.73 | 10 | ok |
| frcc build hello.c (with cc link) | 20.61 | 19.44 | 80 | ok |

The medians of this run are noisy (the reference `/bin/true` itself had a
median of 0.96 ms against 0.50 ms in a quieter run); the minimums are the
stable numbers: `--version` 1.25 ms, `emit-object` of a tiny file 1.6 ms
(franker-native) to 1.8 ms (Cranelift), a cache hit 1.7 ms.

The fixed cost of `frcc` is about 1 ms above process creation: dynamic
loading of a 57 MB executable (most of it debug info that is not
loaded), about 150 system calls, ~310 page faults, the 64 MiB compiler
stack (reserved, not committed), CPU feature detection for Cranelift
(which also accounts for ~3 MB more resident memory than franker-native
on a tiny file). A `build` that links is dominated by the external `cc`
(about 18 ms of 20 ms).

Budgets (checked by the script, about three times the medians above):
`--version` 5 ms, `preprocess` of a tiny file 6 ms, `emit-object` of a
tiny file 8 ms (either backend), of a file including `<stdio.h>` 10 ms,
an incremental build that hits the cache 10 ms, a build with link 80 ms.

## Reproducible benchmarks

All workloads are generated by the scripts from fixed parameters (no
random numbers); every script prints Markdown with the machine, the
number of runs and best/median values; raw tables are kept in
`benchmarks/results/`. Measurements are wall-clock on a desktop machine
without CPU pinning or frequency locking: differences below about 5 %
(or below 1 ms on small inputs) are not attributed to a change.

# Franker Compiler — Roadmap

Milestones are sequential; a milestone is done only when its exit criterion is
verified by automated tests. Status legend: ✅ done · 🚧 in progress · ⬜ planned.

## M1 — First working compiler (✅ reached 2026-11-15)
Exit criterion: `frcc build prog.c -o prog && ./prog` works for a documented C
subset, verified by end-to-end tests. Met: 15 end-to-end programs run at -O0
and -O2 with output identical to gcc (`cargo test --workspace`).

- ✅ ARCHITECTURE.md, ROADMAP.md, workspace, rustfmt/clippy config, CI
- ✅ `frc-diagnostics`: spans, source map, pretty + JSON diagnostics
- ✅ `frc-lexer`: full C11 tokenizer with tests
- ✅ `frc-preprocessor`: includes, macros (`#`, `##`, variadic), conditionals, bundled headers
- ✅ `frc-ast` + `frc-parser`: C subset (see docs/C_SUBSET.md), error recovery
- ✅ `frc-sema`: scopes, types, conversions, constant evaluation, typed HIR
- ✅ `frc-ir`: FIR data structures, builder, printer, CFG, dominators; `frc-ir-verifier`
- ✅ `frc-irgen`: HIR → FIR
- ✅ `frc-optimizer`: pass manager, const fold, DCE, CFG simplification
- ✅ `frc-backend-cranelift`: FIR → object file; link via system `cc`
- ✅ `frcc build (-c, -j, -l) / emit-ir / emit-asm / emit-object / preprocess / stats / info / doctor / bench / completions`
- ✅ end-to-end tests + differential tests against gcc
- ✅ initial benchmark suite (`benchmarks/`, `frc-bench`, BENCHMARKS.md)

Known M1 limitations (all diagnosed, none silent): see docs/C_SUBSET.md —
no struct by value in calls, no `va_arg`, no bit-fields, no VLAs, no
`long double`, floating arguments to variadic callees rejected, locals are
not promoted to registers (mem2reg is the first M2 item).

## M2 — C11 coverage and IR tooling (✅ 2026-11-15)
- ✅ bit-fields (GCC/SysV layout, verified byte-for-byte), anonymous
  struct/union members, flexible array members, compound literals;
  designated initializers (done in M1)
- ✅ struct/union passed or returned **by value** — done in M3.1
- ✅ `switch` via jump tables (franker-native: dense tables / compare
  chains; cranelift: its `Switch` lowering), `goto`/labels (M1)
- ✅ `#`/`##`, variadic macros, `__VA_ARGS__`, predefined macros (M1)
- ✅ FIR text parser with exact round trip, `frcc fir`, `--verify`,
  FileCheck-style tests in `tests/fir/`
- ✅ mem2reg, SCCP, CSE (+ block-local load forwarding), DSE, instcombine,
  dead block parameters, faster simplify-cfg with jump threading
- ✅ `frcc analyze`: unused variables/parameters/static functions and
  globals, set-but-unused, uninitialized reads (confirmed vs potential),
  value-changing implicit conversions; JSON output
- ✅ fuzzing: differential (UB-free generated programs vs gcc, 2 backends
  × 2 opt levels) and frontend robustness (mutations, no panics);
  libFuzzer/cargo-fuzz targets are not set up (needs nightly)

## M3 — Performance engine (✅ reached 2026-11-16)
- ✅ M3.1 ABI completeness: struct/union arguments and return values by
  value (SysV AMD64 classification, register and stack placement, hidden
  return pointer) in both backends; verified by linking gcc- and
  frcc-compiled objects in both directions (`frc-fuzz --mode abi`, 600
  programs × 4 configurations × 3 mixes, 0 mismatches) — see `docs/ABI.md`
  for the unsupported cases
- ✅ M3.2 parallel compilation of translation units (`frcc build -j N`):
  objects, executable, diagnostics and exit status are byte-identical for
  every job count (tested for `-j1…64`, both backends, text and JSON
  diagnostics); every unit is compiled after a failure, a failed build
  writes nothing, a panic in one unit is an internal error of that unit
  only; nesting limit (2048 levels) and a 64 MiB compiler stack so that a
  deeply nested unit cannot abort the build. 4.9–5.1× on 6 cores at `-O2`.
  See `docs/PARALLEL.md`
- ✅ Parallel function code generation within a module (2026-11-16, both
  backends): object files, listings and errors are byte-identical for
  every thread count (tested for `-j1…16`, units of 1 to 2500 functions,
  `-O0`/`-O2`; symbols and relocations checked with `readelf`) and
  identical to the output before the change; `-j N` is one thread budget
  for units and functions (never more than `N` working threads); a panic
  in one function does not stop the others; `-j1` starts no thread. On 6
  cores the code generation phase of a 5000-function unit is 3.6–5.1×
  faster, the whole compilation 1.5–1.9× (Cranelift) and 1.1–1.2×
  (franker-native): frontend and optimizer of a unit are still
  sequential. See `docs/PARALLEL.md`, `BENCHMARKS.md`
- ✅ Parallel optimizer passes within a module (2026-11-16): the pipeline
  runs per function on the build's threads; the optimized FIR, the pass
  statistics and the objects are identical for every thread count
  (tests, and `frc-fuzz --mode diff` compares one and four threads for
  every program). 5000-function unit at `-O2`, 6 cores: optimizer 4.1×,
  whole compilation 2.4× (Cranelift) / 1.9× (native) faster than at M3.2
- ✅ M3.3 Incremental compilation (2026-11-16): `frcc build --incremental`
  with a content-addressed object cache keyed by the compiler (version,
  executable, CPU-specific Cranelift settings), every output-relevant
  option, the source, every included header (content and canonical path)
  and every header search miss; diagnostics are replayed; failures and
  `__DATE__`/`__TIME__` are never cached; atomic, checksummed files safe
  under concurrent builds; `frcc cache stats/clean/verify`. Every test
  step compares the cached build with a fresh one byte for byte. See
  `docs/INCREMENTAL.md`
- ✅ M3.4 Compile-time profiling (2026-11-16): `frcc profile` (phases,
  passes, slowest functions), `benchmarks/tools/allocprof.py` (allocation
  counts and sources), `benchmarks/startup.sh` (startup budget, checked);
  allocation-free FIR accessors halve the allocations of `-O2` (−48…−69 %)
  and speed the optimizer up by 12–28 % on one thread, output unchanged.
  See `docs/PROFILING.md`

## M4 — Optimizer depth (✅ reached 2026-11-17)
Exit criterion: the listed optimizations exist, every optimization level is
differentially tested against gcc with both backends, and the effect on
run time, code size and compile time is measured. Met — see
`docs/OPTIMIZER.md` and `BENCHMARKS.md`.

- ✅ Alias analysis: pointer provenance (stack slot / global / unknown,
  constant offsets), alias queries, read-only `const` globals; used by
  CSE load forwarding and LICM
- ✅ Escape analysis for stack slots, and SROA built on it (non-escaping
  aggregates become scalars that mem2reg promotes)
- ✅ LICM (pure instructions and loads nothing in the loop writes, with
  speculation safety), natural loops with preheaders
- ✅ Strength reduction of induction-variable multiplications (innermost
  loops; sign extension only when the loop test proves no wrap)
- ✅ Loop unrolling: full unrolling of counted loops, exact trip count in
  the counter's wrapping arithmetic; partial unrolling ×2 of one-block
  loops (2026-11-17)
- ✅ Inlining (bottom-up over the call graph, two return values and
  by-value aggregates supported, caller growth bounded) and removal of
  unused functions
- ✅ Interprocedural constant propagation (constant arguments and results
  of `static` functions)
- ✅ `-O1/-O2/-O3/-Os/-Oz` pipelines with measured growth limits; `-Os`
  and `-Oz` are equal today (a smaller `-Oz` limit produced bigger code)
- ✅ Differential testing at all six levels × both backends against gcc
  (`frc-fuzz --levels all`, end-to-end programs at every level); clang is
  not available on the reference machine, so not against clang
- ✅ Follow-ups done 2026-11-17 (`docs/OPTIMIZER.md`): type-based alias
  analysis, loop rotation in FIR, store promotion, induction-variable
  widening, SSE2 loop vectorization with run-time alias checks (native
  `matmul` −40 %, `kernels` −65 %)
- ✅ Vector reductions (2026-11-17, `docs/OPTIMIZER.md`): integer
  `add sub and or xor` reductions (i32/i64) in the vectorizer, FIR
  `reduce`, both backends; new `reductions` benchmark −69 % native, −71 %
  Cranelift; float, product and min/max reductions not done (widening
  ones since 2026-11-18)
- ✅ Widening/narrowing and conditional vector bodies (2026-11-18,
  `docs/OPTIMIZER.md`): i8–i64/f32/f64 lanes in one loop (VF from the
  narrowest element, wider values as several vectors), `widen`/`narrow`
  lane conversions, compares as masks, selects, if-conversion of loop
  bodies, reductions under a condition; new `mixed` benchmark −63 %
  native, −75 % Cranelift
- ✅ AVX (2026-11-18): `-m avx2` (opt-in; the default stays SSE2): 256-bit
  vectors, VEX encoding in franker-native (checked against GNU as),
  Cranelift as two 128-bit halves; native `-m avx2` against SSE2: `mixed`
  −52 %, `matmul` −26 %, `reductions` −25 %, `kernels` −18 %
- ⬜ LFTR beyond widening — evaluated 2026-11-18, not implemented: no
  candidate in a hot loop of the benchmarks, and a derived induction
  variable cannot be proven not to wrap in FIR (see `docs/OPTIMIZER.md`)

## M5 — Security analysis (⬜)
- `frcc analyze --security`: buffer overflow, use-after-free, uninitialized
  reads, integer truncation, with confirmed/potential classification and JSON

## M6 — Native backends (🚧 started 2026-11-15)
- ✅ `frc-backend-native` (experimental): x86-64 SysV instruction
  selection, linear-scan register allocation, own encoder (checked against
  GNU as), own ELF64 object writer; `--backend franker-native|auto`.
  Passes every end-to-end program and the differential fuzzer at -O0/-O2.
- ✅ Better allocation (2026-11-17, `docs/NATIVE_BACKEND.md`): live
  ranges with holes, spill choice by loop-weighted use density, move
  coalescing (two-address, commutative swap, block parameters), splitting
  around calls (save/restore in caller-saved registers, floats included),
  rematerialization-aware spilling of float and 64-bit constants
- ✅ Addressing-mode selection (`[base + index*scale + disp]`) and load +
  extension fusion; short branches (branch relaxation, identical to GNU
  `as`); peephole pass. Native code −19.5 % `.text`, run time −8 … −59 %
  against M4; every benchmark faster than before M4
- ✅ Unwind information (2026-11-17): `.eh_frame` with CFI exact at every
  instruction (checked by single-stepping a program and unwinding at each
  step, and by a C++ exception crossing frcc frames)
- ✅ Loop-aware block layout (2026-11-17): loop rotation, inner loops
  first, exits after the test (`matmul` −10 %, `strings` −9 %)
- ⬜ General interval splitting (at arbitrary points, second-chance
  allocation), spill-code placement
- ⬜ Debug information (DWARF)
- ⬜ ARM64, RISC-V; PE/COFF, Mach-O; built-in linker

## M7 — Adaptive optimization (experimental, ⬜)
- Program-characteristic analysis, pass selection, stored profiles, A/B
  evaluation with correctness checks

## M8 — Windows platform support (⬜)
Exit criterion: on a native Windows x86-64 machine, `frcc build prog.c -o
prog.exe` produces a working PE32+ executable for the documented C subset,
verified by the end-to-end and differential test suites in Windows CI.

Starting point (as of 2026-11-15): FRC runs and is tested only on x86-64
Linux. `frc_codegen::Target::object_format` already maps Windows triples to
COFF and Cranelift can emit COFF objects, but this path is untested; the
franker-native backend emits ELF with the SysV ABI only; linking always
invokes a Unix `cc`; `lib/include` declares glibc prototypes.

1. ⬜ **Cross-platform compiler architecture**: a per-target description
   (ABI, object format, data layout, predefined macros, default libraries,
   linker flavour) consumed by sema, irgen, backends and the driver instead
   of x86-64 Linux assumptions.
2. ⬜ **Native Windows x86_64 support**: `frcc` itself builds, runs and
   passes `cargo test` on Windows (paths, process spawning, temp files).
3. ⬜ **Microsoft x64 ABI**: LLP64 data model (`long` is 32 bits), the
   4-register argument convention with 32-byte shadow space, callee-saved
   `rsi`/`rdi`/`xmm6`–`xmm15`, aggregate and variadic passing rules; in both
   backends.
4. ⬜ **COFF object files**: tested Cranelift COFF output and a COFF writer
   in franker-native (sections, symbols, relocations, `.pdata`/`.xdata`
   unwind data).
5. ⬜ **PE/PE32+ executables and linking**: drive `link.exe` / `lld-link`
   (MSVC flavour), with a built-in PE linker as a later option.
6. ⬜ **MSVC and Windows SDK integration**: locate Visual Studio and SDK
   installs (vswhere, registry, environment), CRT and SDK include/library
   paths; `frcc doctor` reports what was found.
7. ⬜ **Windows system libraries**: link against UCRT / `vcruntime` and
   Win32 import libraries (`kernel32.lib`, …); Windows variants of the
   bundled headers or use of SDK headers.
8. ⬜ **Windows filesystem and path compatibility**: drive letters, `\`
   and `/` separators, UNC and long paths, case-insensitive include lookup,
   CRLF sources, non-UTF-8 code pages in diagnostics.
9. ⬜ **Windows CI/CD in GitHub Actions**: `windows-latest` jobs for
   build, tests and release artifacts next to the Linux jobs.
10. ⬜ **Native Windows regression and compatibility tests**: run
    `tests/programs` and the differential fuzzer against MSVC (`cl.exe`)
    and clang-cl as references; link frcc objects with MSVC objects in both
    directions.
11. ⬜ **WinGet, Chocolatey and Scoop distribution**: package manifests
    generated from release artifacts.
12. ⬜ **Windows installer and binary releases**: signed `frcc.exe`, zip
    archive and MSI installer published by the release workflow.

## Later
- C17/C23 features, C++20 frontend, Rust interop, LTO

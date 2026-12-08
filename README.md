# Franker Compiler (FRC)

**An independent, open-source C compiler infrastructure written in Rust.**
CLI: `frcc`. License: Apache-2.0.

FRC owns its whole pipeline: a hand-written C11 lexer and preprocessor,
a recursive-descent parser, a semantic analyzer with a full C type system,
its own SSA intermediate representation (Franker IR, **FIR**), an IR verifier
and an SSA optimizer (mem2reg, SCCP, CSE, DSE, instcombine, …). Machine code
comes from a pluggable backend: [Cranelift](https://cranelift.dev/)
(default) or **franker-native**, Franker's own x86-64 register allocator,
instruction encoder and ELF writer (experimental). Executables are linked
with the system C compiler driver (`cc`), the same way clang does.

> Status: **milestone 2 done, milestone 6 started**. FRC compiles and runs
> a documented subset of C11 on x86-64 Linux, checked against gcc by
> end-to-end tests and a differential fuzzer. See [ROADMAP.md](ROADMAP.md) for
> what is and is not implemented, and [docs/C_SUBSET.md](docs/C_SUBSET.md)
> for the exact language coverage. FRC makes no claim of superiority over
> GCC or Clang; see [BENCHMARKS.md](BENCHMARKS.md) for measured numbers.

## Quick start

```bash
cargo build --release
./target/release/frcc doctor                 # checks backend, headers, linker; compiles and runs a test program
./target/release/frcc build examples/hello.c -o hello
./hello
```

Requirements: stable Rust (1.85+), a C toolchain for linking (`gcc` or
`clang` providing `cc`), Linux x86-64.

## Commands

| Command | What it does |
|---------|--------------|
| `frcc build a.c b.c -o prog [-O0..3,s,z] [-c] [-j N] [-I dir] [-D X=1] [-l m]` | Compile (translation units in parallel, and the functions of a unit are optimized and compiled on the threads that are left; output is identical for every `-j`, see `docs/PARALLEL.md`) and link |
| `frcc build main.c --stats` | Build and print **measured** per-phase statistics (`--json` for machine-readable) |
| `frcc build -c --incremental src/*.c` | Reuse unchanged objects from the object cache (same output as without; see `docs/INCREMENTAL.md`) |
| `frcc cache stats` / `clean [--max-size 500M]` / `verify` | Inspect and maintain the object cache |
| `frcc profile main.c -O2 [--runs 5] [-j N]` | Time every phase (min/median/max), every optimizer pass and the slowest functions (`docs/PROFILING.md`) |
| `frcc emit-ir main.c [-O2]` | Print Franker IR after optimization |
| `frcc emit-asm main.c` | Print the generated machine-code listing (Cranelift VCode) |
| `frcc emit-object main.c -o main.o [-j N]` | Produce a native object file (function code is generated on up to `N` threads; same object for every `N`) |
| `frcc preprocess main.c` | Run only the preprocessor |
| `frcc stats main.c` | Compile without output and print statistics |
| `frcc analyze main.c [--format json] [-W]` | Static analysis: unused entities, uninitialized reads (confirmed/potential), value-changing conversions |
| `frcc fir file.fir --passes mem2reg,sccp` | Run optimizer passes on textual FIR |
| `frcc build main.c --backend franker-native` | Use Franker's own x86-64 code generator (experimental); `auto` falls back to Cranelift |
| `frcc build main.c -O2 -m avx2` | Vectorize with 256-bit AVX2 vectors (the program then needs an AVX2 CPU; default: SSE2) |
| `frcc bench [files] --compare=gcc,clang --runs 5` | Measure compile time, memory, binary size, run time (see BENCHMARKS.md) |
| `frcc info` / `frcc doctor` | Configuration / toolchain health check |
| `frcc completions bash` | Shell completions (bash, zsh, fish, …) |
| `frcc --version`, `frcc --help` | |

Global flags: `--json`, `--color auto|always|never`, `-v`, `-q`.
Exit codes: `0` success · `1` compile errors · `2` usage error · `3`
internal/I-O error · `4` link error.

Only commands with working implementations are exposed; `cache`, `optimize`,
`profile` and `analyze --security` from the project plan are not implemented
yet.

## Playground (local web UI)

```bash
cargo run -p frc-playground          # http://127.0.0.1:8787
```
A single-binary local web page: edit C on the left, see program output,
diagnostics, FIR, the machine-code listing and measured statistics on the
right. It compiles and runs the submitted code on your machine (5 s timeout),
so it binds to localhost only.

## Repository layout

```
crates/
  frc-diagnostics     spans, source map, diagnostics (text + JSON)
  frc-lexer           C11 tokenizer
  frc-preprocessor    #include / #define / #if, bundled headers
  frc-ast, frc-parser AST and recursive-descent parser with error recovery
  frc-sema            scopes, C type system, conversions, typed HIR
  frc-ir              Franker IR (FIR): SSA, blocks with parameters, printer, CFG/dominators
  frc-ir-verifier     FIR verifier (structure, types, dominance)
  frc-irgen           HIR → FIR lowering
  frc-optimizer       pass manager, scalar, loop and interprocedural passes, alias analysis
  frc-parallel        ordered parallel execution, the thread budget of a build
  frc-incremental     object cache (SHA-256 keys, atomic store, dependency manifests)
  frc-codegen         Backend trait, targets, linker invocation, parallel per-function codegen
  frc-backend-cranelift  FIR → native objects via Cranelift
  frc-backend-native  Franker's own x86-64 code generator and ELF writer (experimental)
  frc-fuzz            differential (vs gcc) and frontend-robustness fuzzing
  frc-driver          the frcc binary
  frc-bench           benchmark harness (frcc bench)
  frc-playground      local web playground
lib/include/          headers shipped with frcc (prototypes for the host libc)
tests/programs/       end-to-end C programs (run and compared against gcc)
tests/fir/            FileCheck-style optimizer tests on textual FIR
tests/analyze/        fixtures for frcc analyze
benchmarks/           benchmark programs, scripts and raw results
docs/                 ARCHITECTURE, FIR format, C subset, development guide
```

## Documentation

* [ARCHITECTURE.md](ARCHITECTURE.md) — how the pieces fit together
* [ROADMAP.md](ROADMAP.md) — milestones and status
* [docs/C_SUBSET.md](docs/C_SUBSET.md) — supported C
* [docs/FIR.md](docs/FIR.md) — the IR
* [docs/OPTIMIZER.md](docs/OPTIMIZER.md) — optimization pipelines and passes
* [docs/NATIVE_BACKEND.md](docs/NATIVE_BACKEND.md) — the franker-native x86-64 backend: register allocation, addressing modes, peephole
* [DEVELOPMENT.md](DEVELOPMENT.md) — building, testing, adding passes
* [BENCHMARKS.md](BENCHMARKS.md) — methodology and raw numbers
* [CHANGELOG.md](CHANGELOG.md)

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Security issues: [SECURITY.md](SECURITY.md).

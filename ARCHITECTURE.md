# Franker Compiler (FRC) — Architecture

Status: milestone 1 complete (see [ROADMAP.md](ROADMAP.md)). This document
describes the architecture as actually implemented, plus the planned extension
points. Items marked **planned** are not implemented yet.

## 1. Design goals

* **Independent pipeline.** FRC owns its frontend, its intermediate
  representation (Franker IR, FIR), its optimizer and its backend interface.
  Third-party code generators (Cranelift today, LLVM optionally later) are
  pluggable leaf components behind the `Backend` trait; they never see the AST
  and the optimizer never depends on them.
* **Correctness first.** Every FIR transformation runs the IR verifier in debug
  builds and under `--verify-ir`. Unsupported constructs are hard errors with a
  source location, never silently dropped.
* **Measured, not estimated.** Every phase is timed with `std::time::Instant`
  and counted (functions, blocks, instructions). `frcc build --stats` prints
  these numbers; `frcc stats` emits them as JSON.
* **Small, auditable dependency set.** Each crate has one job and a short
  dependency list. See "Dependencies" below.

## 2. Pipeline

```
 source.c
   │  frc-lexer         bytes → tokens (with spans, no allocation per token)
   ▼
 frc-preprocessor      #include / #define / #if, bundled FRC headers (lib/include)
   │
   ▼
 frc-parser            tokens → AST (frc-ast), error recovery per declaration/statement
   │
   ▼
 frc-sema              name resolution, type checking, constant evaluation
   │                   → typed HIR with explicit implicit conversions
   ▼
 frc-irgen             HIR → FIR (SSA, basic blocks, explicit memory ops)
   │
   ▼
 frc-ir-verifier       structural + dominance + type checks on FIR
   │
   ▼
 frc-optimizer         pass manager, -O0..-O3/-Os/-Oz pipelines
   │
   ▼
 frc-codegen           `Backend` trait, target triples, object emission
   │   └─ frc-backend-cranelift   FIR → Cranelift IR → native object (.o)
   ▼
 linker driver         system `cc` invoked by frc-driver to produce executable
```

The driver (`frc-driver`, binary `frcc`) orchestrates the pipeline, collects
statistics, and owns the CLI.

## 3. Crates

| Crate | Responsibility | Depends on |
|-------|----------------|------------|
| `frc-diagnostics` | `Span`, `SourceMap`, `Diagnostic`, rendering (text/JSON, color) | — |
| `frc-float` | exact `f32`/`f64`/x87 80-bit arithmetic and literal parsing for compile-time constants (one rounding, checked against the x87 unit) | — |
| `frc-lexer` | C11 tokenizer; pp-tokens; no heap per token | diagnostics, float |
| `frc-preprocessor` | Macro expansion, includes, conditionals | lexer, diagnostics |
| `frc-ast` | AST node definitions, `Type` syntax, visitor helpers | diagnostics |
| `frc-parser` | Recursive-descent + precedence-climbing parser, error recovery | lexer, ast, diagnostics |
| `frc-sema` | Scopes, symbol tables, C type system, implicit conversions, HIR | ast, diagnostics |
| `frc-ir` | FIR data structures, builder, textual printer | — |
| `frc-ir-verifier` | FIR verifier (types, CFG, dominance) | ir |
| `frc-irgen` | HIR → FIR lowering | sema, ir |
| `frc-optimizer` | Pass trait, pass manager, passes, opt-level pipelines | ir, ir-verifier |
| `frc-parallel` | Ordered parallel execution with panic isolation, the thread budget shared by units and functions, the compiler stack size | — |
| `frc-incremental` | Object cache of incremental builds: SHA-256, keys, atomic on-disk store with checksums, dependency manifests, `stats`/`clean`/`verify` | — |
| `frc-codegen` | `Backend` trait, `Target`, object/linker abstraction, `compile_functions` (parallel per-function code generation shared by the backends), `sysv::layout` (where the arguments of an x86-64 SysV call go, for both backends) | ir, parallel |
| `frc-backend-cranelift` | Cranelift lowering | codegen, ir, cranelift-*, backend-native (x86-64 encoder, for the x87 helpers) |
| `frc-backend-native` | Franker's own x86-64 code generator (experimental) | codegen, ir |
| `frc-fuzz` | Differential and frontend-robustness fuzzing | driver |
| `frc-driver` | `frcc` CLI, pipeline orchestration, stats, linking | all above |
| `frc-bench` | Benchmark harness (`frcc bench`, compare with gcc/clang) | serde |
| `frc-playground` | Local web UI over the driver library (dev tool) | driver, serde |

Planned crates (not created until they contain real code): `frc-security`,
`frc-backend-llvm`.

## 4. Frontend

### 4.1 Lexer
Hand-written DFA-style lexer over `&[u8]`. Produces `Token { kind, span }`;
identifier/literal text is sliced from the source on demand via `Span`, so the
token stream is `Copy` and allocation-free. Supports C11 keywords, all
punctuators (incl. digraphs), integer literals (dec/oct/hex, suffixes),
floating literals, char and string literals (escapes, no wide/UTF prefixes yet),
comments, line splicing (`\` newline).

### 4.2 Preprocessor
Token-based (not text-based). Handles `#include "x"` relative to the including
file and `#include <x>` searched in `-I` dirs then the bundled FRC include dir
(`lib/include`, which ships prototypes for the hosted C library functions FRC
currently supports), then the host's header directories the driver detects
(GCC's internal headers, `/usr/include`, ...). Every open file remembers the
search-path entry it was found in, for `#include_next`. Object-like and function-like macros, `#undef`,
`#ifdef/#ifndef/#if/#elif/#else/#endif` with `defined`, `#error`, `#pragma
once`, `__FILE__`, `__LINE__`, `__COUNTER__`, `__DATE__`/`__TIME__`,
stringification and pasting (`#`, `##`), variadic macros. Expansion uses a
GCC-style context stack: a macro is disabled while its expansion is being
rescanned, and identifiers naming a disabled macro are painted blue.

### 4.3 Parser & AST
Recursive descent with precedence climbing for expressions. Declarations are
parsed with the standard "declaration-specifiers + declarator" scheme; the
typedef-name ambiguity is resolved with a parser-side scope stack of typedef
names. Error recovery: on a syntax error inside a statement/declaration, skip
to the next `;` or `}` at the same nesting level, record the diagnostic and
continue, so one bad line yields one error, not fifty. The height of the
syntax tree is limited to `MAX_NESTING_DEPTH` (2048) levels, because every
later phase recurses over the tree; exceeding it is a fatal parse error
(`docs/PARALLEL.md`).

### 4.4 Semantic analysis
Produces a typed HIR: every expression carries its C type; lvalue-to-rvalue
conversion, integer promotions, usual arithmetic conversions, array/function
decay and pointer arithmetic scaling are inserted as explicit nodes. Integer
constant expressions are folded here (array bounds, `case` labels, `#if` reuse
the same evaluator). Scopes form a tree; symbols are interned.

## 5. Franker IR (FIR)

FIR is a typed SSA IR with basic blocks and block parameters (no phi nodes),
modelled on Cranelift/MLIR rather than LLVM.

* **Types**: `i1 i8 i16 i32 i64 f32 f64 ptr` as value types; aggregates
  (`[N x T]`, `{T,...}`) only describe memory (allocas/globals), never values.
  Signedness lives in instructions (`sdiv`/`udiv`, `sext`/`zext`, `icmp slt`).
* **Values**: `Value` is an index; `Function` owns `values: Vec<ValueData>`
  (type + definition). Instructions and blocks live in arenas indexed by
  `InstId`/`BlockId`; blocks hold `Vec<InstId>` so passes can splice cheaply.
* **Memory**: explicit `alloca`, `load`, `store`, `gep`-style `ptr_add`,
  `global_addr`. Locals are allocas at `-O0`; `mem2reg` (planned) promotes them.
* **Control flow**: terminators `ret`, `br bb(args)`, `condbr v, bb1(args),
  bb2(args)`, `switch`, `unreachable`. The CFG is derived on demand
  (`cfg::predecessors`), dominators via Cooper-Harvey-Kennedy.
* **Text format**: `frcc emit-ir` prints a stable textual form (see
  `docs/FIR.md`). A text parser for round-tripping is planned (M2).
* **Verifier**: run after irgen and after every pass in debug builds and
  with `--verify-ir`.
* **Statistics**: all numbers reported by `--stats` are measured
  (`Instant` timers per phase, instruction/block counts from the IR, peak RSS
  from `/proc/self/status`).

## 6. Optimizer

`FunctionPass` and `ModulePass` traits; `PassManager` builds pipelines
from `OptLevel` (or from pass names, `frcc fir --passes`) and can verify
after every pass. Analyses (`frc-optimizer/src/analysis/`): natural loops
with preheaders, pointer provenance with escape analysis of stack slots
and alias queries. Pipelines, limits and measurements: `docs/OPTIMIZER.md`.
Implemented passes:

| Pass | What it does |
|------|--------------|
| `mem2reg` | promotes stack slots to SSA (Cytron, block parameters, switch-edge splitting); also provides the uninitialized-use analysis for `frcc analyze` |
| `sccp` | sparse conditional constant propagation |
| `instcombine` | exact peephole identities, constant reassociation, strength reduction (mul/udiv/urem by powers of two), address-offset folding into loads/stores |
| `const-fold` | folding of constant instructions and simple identities |
| `cse` | dominator-scoped value numbering; redundant-load elimination and store-to-load forwarding across blocks (a forward flow of the memory values known on every path) |
| `dse` | overwritten stores (block-local) and stores to never-read stack slots |
| `dead-params` | removes unused block parameters and their arguments |
| `simplify-cfg` | constant branches, unreachable blocks, jump threading through empty blocks, linear block merging |
| `dce` | removes unused pure instructions and unused stack slots |
| `sroa` | splits non-escaping aggregates accessed at constant offsets into scalar slots |
| `licm` | hoists invariant pure instructions and loads nothing in the loop writes |
| `strength-reduce` | turns multiplications of induction variables into added loop variables |
| `unroll` | fully unrolls counted loops within per-level limits |
| `inline` (module) | inlines small and single-use callees, bottom-up over the call graph |
| `ipcp` (module) | constant parameters and results of `static` functions |
| `globaldce` (module) | removes unreferenced `static` functions and unused declarations |

Each group of function passes repeats (twice at -O1, up to four times
otherwise) until nothing changes; the groups after inlining and after the
loop passes only revisit changed functions. Volatile loads and stores are never removed,
merged or forwarded.

The pipeline runs per function, so the pass manager optimizes several
functions at the same time when the build's thread budget allows
(`PassManager::threads`); a `FunctionPass` must be `Send + Sync` and may
read only signatures and globals from the module, never another
function's body (during the run the other functions are body-less
stand-ins). The result does not depend on the number of threads
(`docs/PARALLEL.md`). FIR accessors used by every pass
(`InstKind::operands`, `Terminator::successors`, `cfg::predecessors`)
iterate without allocating.

## 7. Backends

Selected with `--backend cranelift|franker-native|auto` (default
`cranelift`). `auto` uses franker-native and falls back to Cranelift when
the target or a construct is unsupported; an internal error in
franker-native also falls back but prints a warning.

### Parallel code generation
Both backends generate the code of a module's functions through
`frc_codegen::compile_functions`: functions are compiled independently, on
the calling thread and on helper threads taken from the build's thread
budget (`CodegenOptions::threads`), and the results come back in module
order. The backend then assembles the object on one thread in that order,
so the object file, the listing and the reported error are the same for
every number of threads (`docs/PARALLEL.md`). franker-native runs register
allocation and emission of a function on the threads; the Cranelift backend
runs lowering and `Context::compile` there (one `Context` per thread) and
hands the machine code to `ObjectModule::define_function_bytes` in order.

### franker-native (experimental)
Per function: `regalloc.rs` first folds `ptr_add` chains into x86-64
addressing modes (`[base + index*scale + disp]`), then computes liveness
(bit sets) and live ranges with holes, and runs linear scan with active
and inactive sets. Spill choice by loop-weighted use density; move
coalescing (two-address results, commutative operand swap, block
parameters ↔ arguments); values live across a call get callee-saved
registers (`rbx`, `r12`–`r15`), or stay in a caller-saved register and are
saved around the calls when that is cheaper than living in memory (always
the case to consider for floats: SysV has no callee-saved XMM); constants
are rematerialized, and float or 64-bit constants used repeatedly compete
for registers. `rax r11 xmm14 xmm15` are reserved as scratch; `rcx` and
`rdx` are allocated except where a variable shift or a division writes
them (fixed intervals; the shift count itself may stay in `rcx`).
`emit.rs` selects instructions directly from FIR with the allocation in
hand into an instruction list: SysV calls (stack arguments, narrow
argument extension, `%al` for variadic calls, `byval` aggregate copies and
two-register returns — the aggregate classification itself is done in
`frc-irgen`, see `docs/ABI.md`), parallel moves with cycle breaking on
CFG edges, compare-and-branch fusion, jump tables for dense switches,
saturating float→int conversion matching FIR. `peephole.rs` rewrites the
list; `x64.rs` encodes it with branch relaxation (`rel8` where it reaches;
encoder and relaxation verified against GNU `as`) and `elf.rs` writes
ELF64 relocatable objects. Design and measurements: `docs/NATIVE_BACKEND.md`.

### cranelift

`frc_codegen::Backend`:

```rust
pub trait Backend {
    fn name(&self) -> &'static str;
    fn target(&self) -> &Target;
    fn compile_module(&mut self, m: &fir::Module, opts: &CodegenOptions) -> Result<(ObjectFile, CodegenStats)>;
}
```

`frc-backend-cranelift` lowers FIR 1:1 onto Cranelift IR: FIR values map to
Cranelift values, FIR block params to Cranelift block params, stack slots to
explicit stack slots (FIR `i1` becomes Cranelift `i8`). Calls to variadic
functions use per-call-site signatures (`call_indirect` through `func_addr`)
because Cranelift has no variadic signatures. Object files are produced with
`cranelift-object` (PIC by default, so PIE linking works).
Executables are produced by invoking the system C compiler driver as a linker
(`cc a.o -o a`), exactly as clang does; FRC does not yet ship a linker.

Cranelift does not set `%al` for variadic calls; calls that pass
floating-point variadic arguments to code compiled elsewhere go through
small thunks emitted into the object (`docs/ABI.md`). Variadic definitions
receive the free argument registers as extra parameters for `va_start`;
`va_start` finds the caller's stack arguments through the frame pointer
(`preserve_frame_pointers` is set on x86-64, where Cranelift keeps a frame
pointer anyway).

Cranelift has no 80-bit float and no x87: `long double` (FIR `f80`) values
are `i128`s computed by local helper functions in x87 machine code; calls
with `f80`s go through a generic trampoline that fills the SysV argument
registers and stack from an argument block, and a definition with an `f80`
signature is an entry adapter around a Cranelift body
(`frc-backend-cranelift/src/x87.rs`, `docs/ABI.md`). The machine code is
assembled with franker-native's x86-64 encoder, and the conversion
sequences are franker-native's own (`frc_backend_native::x87seq`), hence
that crate dependency.

## 8. Driver, statistics, exit codes

`frcc` subcommands exist only when fully implemented. Exit codes: `0` success,
`1` compilation errors (diagnostics printed), `2` CLI usage error, `3`
internal/IO error, `4` link error. Statistics are measured per phase with
monotonic timers and emitted as text or JSON. `frcc build` compiles
translation units in parallel (`-j`, default: CPU count) with one
`SourceMap`/`Diagnostics` per unit. Workers print nothing; objects,
diagnostics and driver messages are emitted by the main thread in input
order, so the output is byte-identical for every job count. A unit that
fails (or panics: reported as an internal compiler error, exit 3) does not
stop the others, and a failed build writes no object. `-j N` is one thread
budget for two levels: units first, and threads no unit needs generate the
code of several functions of a unit at the same time (`emit-object`,
`emit-asm` and `stats` take `-j` for that as well); never more than `N`
threads work at once (the optimizer of a unit uses the free threads in the
same way). With `--incremental`, units go through the object cache of
`frc-incremental` (`frc_driver::incremental`, `docs/INCREMENTAL.md`):
reused when the compiler, the options, the source, every header and every
header search miss are unchanged, with the diagnostics replayed; `frcc
cache stats|clean|verify` maintain it. `frcc profile` times every phase,
pass and function (`docs/PROFILING.md`). All compilation runs on threads with a 64 MiB stack
(`frc-parallel`, re-exported as `frc_driver::parallel`), the workers as
well as the thread every other command runs on. Guarantees, design and
tests: `docs/PARALLEL.md`.

## 9. Dependencies (runtime)

`clap` + `clap_complete` (CLI, completions), `cranelift-codegen/-frontend/
-module/-object/-native` (backend, Apache-2.0 WITH LLVM-exception),
`target-lexicon` (triples), `serde`/`serde_json` (JSON output). All frontend,
IR and optimizer crates are dependency-free apart from each other. No
`unsafe` code anywhere in the workspace (`unsafe_code = "forbid"`).

## 10. Testing

* Unit tests per crate (`cargo test`).
* `tests/` : end-to-end tests compile C programs with `frcc`, run them, and
  compare exit status/stdout against expectations; when `gcc` is present the
  same programs are compiled with gcc and outputs are compared (differential).
* IR verifier runs in all tests.
* Fuzzing of the lexer/parser (planned, `cargo-fuzz`).

# Parallel builds (`frcc build -j N`)

`frcc build a.c b.c … [-j N]` compiles on up to `N` threads (default: the
number of CPUs; `-j 0` is a usage error). The build is parallel on two
levels that share the `N` threads:

1. **translation units**: up to `min(N, units)` units are compiled at the
   same time (milestone 3.2);
2. **functions of one unit**: threads that no unit needs optimize and
   generate the machine code of several functions of a unit at the same
   time ("Parallel optimization and code generation inside a unit"
   below).

This document states what is guaranteed, how it is implemented and tested,
and what is not covered.

## Guarantees

For a given command line, source tree and compiler, **nothing that `frcc
build` produces depends on `N` or on thread scheduling**:

| Output | Guarantee |
|--------|-----------|
| Object files (`-c`) | byte-identical for every `N`; an object depends only on its own unit and the options, not on the other units or their order |
| Executable | byte-identical for every `N` (objects are passed to the linker in command-line order) |
| Diagnostics (text and `--json`) | identical bytes on stderr for every `N`: units are reported in command-line order, each unit's diagnostics in source order |
| Driver messages about a unit (`--backend auto` fallback, `-v`) | printed with that unit, in command-line order |
| `--stats` | one entry per unit in command-line order (the timings themselves vary, of course) |
| Exit status | the most severe failure of any unit: `3` internal/I/O error, else `1` compile error, else `4` link error, else `0` |

Failure behaviour:

* **Every unit is compiled**, also after another unit failed. There is no
  "stop at first error": which units had been started when the first one
  failed would depend on scheduling, and so would the diagnostics.
* **All or nothing.** If any unit fails, no object file is written and
  nothing is linked. Objects from an earlier successful build are neither
  overwritten nor deleted.
* **A unit cannot take the others down.** A panic while compiling one unit
  (an internal compiler error) is caught: the unit is reported as
  `internal compiler error while compiling 'x.c': <message> (at
  <file:line:col>)`, the build exits with status 3, and all other units are
  still compiled and reported.
* **Nothing is left behind.** The temporary objects of the link step live
  in `$TMPDIR/frcc-<pid>/` and are removed on every exit path (success,
  write error, link error).
* Two inputs that would be written to the same object file (`a.c a.c`,
  `a.c ./a.c`) are rejected up front (usage error) instead of letting the
  last writer win.

## Implementation

`crates/frc-parallel/src/lib.rs` (re-exported as `frc_driver::parallel`):

* `run_ordered(count, jobs, f)` runs jobs `0..count` on scoped worker
  threads that pull the next index from an atomic counter and store the
  result in slot `i`. The caller gets `Vec<Result<T, JobPanic>>` in job
  order. Each job runs inside `catch_unwind`; a process-wide panic hook
  keeps captured panics off stderr and records their location.
* Workers **print nothing**. `cmd_build` (in `main.rs`) compiles a unit to
  a `TuResult` (object bytes or error, rendered diagnostics, summary line,
  driver notes) and the main thread prints the results in input order.
* A translation unit owns all of its state (`SourceMap`, `Diagnostics`,
  interner, type table, module, backend context); units share only the
  read-only `Options`. There is no global mutable state in the pipeline,
  which is why objects cannot depend on the neighbours of a unit.

### Stack size and the nesting limit

The frontend is recursive descent, and semantic analysis, IR generation and
the destructor of the syntax tree recurse once per level of the tree.
Without a bound, a deeply nested input overflows the stack; a stack
overflow cannot be caught, aborts the process and would take every other
unit of a parallel build with it. Two measures make this impossible for
nesting:

1. **One stack size for all compilation**: every thread that runs the
   pipeline has `COMPILER_STACK_SIZE` = 64 MiB of (lazily committed) stack:
   the workers of `build`, and the thread on which every other `frcc`
   command runs (`run_on_compiler_stack`). Before this, workers had Rust's
   default 2 MiB while single-file commands ran on the 8 MiB main thread,
   so `frcc build` aborted on files `frcc emit-object` compiled.
2. **A nesting limit in the parser**: `frc_parser::MAX_NESTING_DEPTH` =
   2048 levels of syntax-tree height, counting recursion (parentheses,
   unary operators, casts, nested statements and blocks, `else if` chains,
   declarators, initializers, struct bodies) *and* the height added by
   left-deep chains that the parser builds in a loop (`a + b + c + …`,
   `a.b.c…`, `f()()…`, `a, b, c`). Pointer/array/function derivations of
   one declarator are limited to the same number. Exceeding the limit is
   an ordinary error (`nesting is too deep here (the limit is 2048
   levels); parsing stops`), reported once; the rest of the file is
   skipped.

The deepest accepted input (2048 nested blocks) needs less than 16 MiB of
stack in a test-profile build, a factor of four below the stack size.
Long but flat code (many statements, many functions) is not nested and is
not limited.

### Diagnostics of long lines

A rendered diagnostic shows at most `MAX_EXCERPT_WIDTH` = 200 bytes of the
source line, a window around the reported position marked with `...`.
Before, every diagnostic echoed the whole line, so a few thousand errors in
a file with a multi-megabyte line (minified or generated code) needed
gigabytes of memory.

## Parallel optimization and code generation inside a unit

After the frontend (sequential per unit), the optimizer and the backend
work function by function. Functions do not depend on each other there,
so both run on several threads.

### The optimizer

`PassManager::run` takes every defined function out of the module (it
leaves a stand-in with the same name, signature and linkage), runs the
whole pipeline on each function as one job through
`Threads::run_weighted`, and puts the functions back in module order.
This is safe because a `FunctionPass` sees only its own function: the
passes read the module for signatures and globals, never for another
function's body (checked: no pass reads `m.functions[..]` beyond
signatures; the trait now says so and requires `Send + Sync`, and a test
pass asserts that every other function is a stand-in while it runs). The
optimized module, the per-pass change counts and `pass_runs` are the same
for every number of threads (`frc-optimizer/tests/parallel.rs`,
`function_codegen.rs`, and `frc-fuzz --mode diff`, which compares the
printed FIR of one thread and four threads for every program). A panic in
a pass (or a verifier failure with `--verify-ir`) does not stop the other
functions; afterwards the panic of the first such function in module
order is passed on with `in function 'f': …`. `-j1` and library users
that leave `PassManager::threads` at its default start no thread.

### Code generation

### Guarantees

For a given module and options, **nothing the backend produces depends on
the number of threads**:

| Output | Guarantee |
|--------|-----------|
| Object file | byte-identical for every thread count: functions are placed in `.text` in module order, symbols keep their order and values, relocations are recorded function by function in module order |
| Listing (`emit-asm`) | identical: functions in module order |
| Errors | the error of the **first failing function in module order**, whichever function failed first in time; every function is still compiled |
| Internal errors | a panic while compiling one function does not stop the others; afterwards the unit fails with the panic of the first panicking function in module order (`internal compiler error while compiling 'x.c': in function 'f': <message> (at <location>)`, exit status 3) |
| `-j 1` | no thread is started: the functions are compiled by a plain loop on the thread that compiles the unit, in module order |

The output is also byte-identical to what the compiler produced before
code generation was parallel (checked against commit `b0f89c6` for 1098
objects and listings, both backends, `-O0/-O1/-O2`, `-j1…16`, and for
`aarch64`/`riscv64` objects).

### The thread budget

`-j N` is one budget (`frc_parallel::Threads`) for both levels. Every
working thread holds one token:

* a unit is compiled by a worker thread that holds a token for as long as
  there are units left; at most `min(N, units)` workers exist;
* when a unit reaches code generation it takes the tokens that are **free
  at that moment** (never waiting for one) and starts that many helper
  threads next to its own; helpers return their tokens when the unit's
  functions are done;
* a worker that runs out of units returns its token, so the units still
  being compiled can use it.

So at most `N` threads work at any time, however the levels combine: one
unit with `-j 6` generates code on 6 threads; 48 units with `-j 6` use 6
workers and no helpers until the queue is empty; with one large and five
small units the large one picks up the threads of the small ones once
they are finished. How many helpers a unit got depends on timing
(`codegen_threads` in `--stats`), what it produced does not.

A unit does not start more threads than it has work for: one thread per
`frc_codegen::MIN_INSTS_PER_THREAD` (1500) FIR instructions in its defined
functions, and never more than it has functions. Small units (most
hand-written files) are compiled exactly as before, without any thread.
Threads take the largest functions first, so one big function is compiled
next to the small ones instead of alone at the end.

`emit-object`, `emit-asm` and `stats` take `-j N` as well (default: the
number of CPUs); they compile one unit, so the whole budget goes to its
functions.

### Implementation

* `frc_parallel::Threads::run_here(count, max_threads, init, f)`: the
  calling thread runs jobs itself and is joined by helpers from the free
  tokens; results come back in job order as `Result<T, JobPanic>`. Each
  thread owns one scratch state made by `init` (replaced after a panic).
* `frc_codegen::compile_functions(module, options, init, compile)` is the
  part both backends share: it selects the defined functions, decides the
  number of threads, calls `run_here`, puts the results back into module
  order and turns the first failure in module order into the result
  (`Err` for an error, `JobPanic::resume` for a panic).
* **franker-native** needed no restructuring: `regalloc::allocate` and
  `emit::emit_function` are functions of the FIR function, the module and
  the read-only symbol tables. They run on the threads; the object
  (`.text` placement, relocations, symbol definitions) is assembled by the
  calling thread in module order.
* **Cranelift**: `ObjectModule::define_function` compiles *and* writes to
  the object, so it cannot run on several threads. It is split the way
  `cranelift-object` itself is built: lowering to Cranelift IR plus
  `Context::compile` runs on the threads (each with its own `Context` and
  `FunctionBuilderContext`; they read the ISA, which is `Sync`, and the
  module's declarations), and the calling thread passes the machine code
  and relocations to `define_function_bytes` in module order. That is the
  same sequence of calls `define_function` makes internally, because
  unwind information is not enabled for the module (it would be skipped by
  `define_function_bytes`; if `.eh_frame` output is added, it has to be
  created on the threads and added in module order as well).

### Measured effect

See `BENCHMARKS.md` ("parallel optimization and code generation inside a
unit"), where the numbers of the current compiler are compared with
`b0f89c6` (before any parallelism inside a unit). The frontend
(preprocessor, parser, semantic analysis, IR generation) of a unit is
still sequential and bounds what one large unit can gain. Units without
work for a second thread (fewer than about 1500 FIR instructions) are
compiled exactly as before.

## Tests

* `crates/frc-parallel/src/lib.rs` (unit): result order for every job
  count, every job runs exactly once, a panicking job does not stop the
  others, the worker survives a panic, panic message and location are
  captured, workers have the compiler stack; `run_here`: job order for
  every budget, a budget of one runs everything on the calling thread in
  order, `max_threads` and the job count limit the threads, one state per
  thread and a new one after a panic; nested levels never run more
  threads than the budget (counted while running) and return every token;
  a single unit gets the whole budget; a resumed panic keeps its message
  and location.
* `crates/frc-codegen/src/lib.rs` (unit, `compile_functions`): results in
  module order without declarations, number of threads from budget and
  work, largest functions first, the first failing function in module
  order is reported after all were compiled, a panic is passed on with
  the function's name after all others were compiled.
* `crates/frc-driver/tests/function_codegen.rs`:
  * objects and listings of units with 1, 300 and 2500 functions and with
    4 large functions are byte-identical for `-j1/2/3/6/16` and the
    default, both backends, `-O0` and `-O2`;
  * `readelf` symbol tables and relocations are identical for every `-j`;
    every function has a `FUNC` symbol with the right binding, functions
    lie in `.text` in source order without overlap, `.rela.text` is sorted
    by offset and contains the imports (`sink`, `memcpy`) and the globals;
  * a program with 2000 functions gives the same executable for `-j1` and
    `-j6`, and the same output as when compiled by gcc, for both backends
    at `-O0` and `-O2`;
  * a unit in which functions 150 and 450 (of 600) cannot be compiled
    reports function 150 for `-j1/2/3/6/16`, alone and inside a build with
    a healthy unit; nothing is written;
  * budget: `-j1` uses one thread per unit, one unit with `-j4` uses four,
    a unit without work for a second thread uses one, three units with
    `-j2…16` never report more code generation threads than the budget;
    the objects equal those of the units compiled alone with `-j1`;
    `-j 0` is a usage error for `emit-object`, `emit-asm` and `stats`;
  * library interface: both backends return the same object and listing
    for budgets of 1, 2, 3 and 8 threads.
* `frc-fuzz --mode diff`: for every generated program and configuration
  the object generated on one thread equals the one generated on four
  threads with every function a job of its own.
* `crates/frc-driver/tests/parallel.rs` (the `frcc` binary):
  * objects of all end-to-end programs are byte-identical for `-j1/2/5/64`,
    repeated builds, reversed input order and a unit compiled alone, for
    both backends at `-O0` and `-O2`;
  * the linked executable is byte-identical for `-j1/2/4/16`;
  * twelve units mixing correct code, warnings, semantic and syntax errors,
    a missing header, a unit nested 100 000 levels deep and a file that is
    not UTF-8: stderr is identical for `-j1/2/3/7/12/64` in text and JSON
    mode, in command-line order, exit status 3, no object written;
  * recovery: a build with broken units writes nothing; fixing them one by
    one, then a link failure, then a successful build; no temporary files
    are left at any step; a failed `-c` build leaves existing objects
    untouched;
  * `-j 0`, `-j -1`, `-j many` and clashing object paths are usage errors;
    the job count is clamped and reported (`--stats --json`, `-v`);
  * near-limit nesting (17 shapes × 1900 levels) builds on workers with
    both backends and produces the same object as `emit-object`; one level
    too many is a single error for `build`, `emit-object`, `emit-ir` and
    `analyze`;
  * `--backend auto` fallback messages come out in command-line order.
* `crates/frc-parser/src/tests.rs`: 37 nesting shapes are accepted below
  the limit and give exactly one error at 2148 and at 200 000 levels;
  chain length adds to the depth of the surrounding code and of the first
  operand; flat code is unlimited; parsing stops at the limit.
* `crates/frc-diagnostics/src/render.rs`: a 1 MiB line renders in under
  600 bytes with the carets under the right text.

Scaling measurements: `BENCHMARKS.md` (reproduce with
`benchmarks/parallel_build.sh`).

## Not covered

* **The frontend of a unit is sequential** (preprocessing, parsing,
  semantic analysis and IR generation see the whole unit). A build of a
  single large file gains only as much as the optimizer and code
  generation share allows (measured in `BENCHMARKS.md`).
* **One function is optimized and compiled by one thread**: a unit
  consisting of one huge function does not get faster.
* Interprocedural passes (an inliner) would need other functions' bodies
  and cannot be `FunctionPass`es; none exists today.
* **A panic of one function fails the unit** (reported once, after the
  other functions were compiled); there is no object without that
  function. The panic path is covered by unit tests only: the one input
  known to make a backend panic (a stack frame over 2 GiB with Cranelift)
  is now an ordinary error.
* **No job server**: `frcc build -j N` started from `make -j M` runs up to
  `N × M` threads. Use `-j 1` under an outer parallel build.
* **Out-of-memory is not isolated.** An allocation failure aborts the
  process, and with it all units. Two known inputs with super-linear
  memory use (both exist independently of `-j`): function-like macro calls
  nested tens of thousands of levels deep (`F(F(F(…)))`), and, with
  `--backend franker-native`, a single function with tens of thousands of
  basic blocks (liveness sets are blocks × values).
* **No error limit**: a unit with many errors reports all of them (each
  diagnostic is small and bounded, see above).
* `#if` expressions are evaluated by the preprocessor's own recursive
  parser and are not subject to the nesting limit; 100 000 nested
  parentheses in an `#if` are accepted with the 64 MiB stack, far deeper
  nesting is not guarded.
* Library users of `frc_driver::compile_to_object` choose their own thread:
  the nesting limit applies, the stack size is the caller's (use
  `frc_driver::parallel::run_on_compiler_stack`, as `frc-playground` does).
* `frcc analyze` with several inputs is sequential.

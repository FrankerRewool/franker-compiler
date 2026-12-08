# Developing Franker Compiler

## Build and test
```bash
cargo build                      # debug build (opt-level 1, verifier on by default)
cargo build --release
cargo test --workspace           # unit tests + tests/programs end-to-end (uses gcc if present for differential checks)
cargo run -p frc-driver -- doctor
```
`frcc` finds its headers through `FRC_INCLUDE_DIR`, or relative to the
executable (`../lib/include`, `../../lib/include`), or the source tree.
After them it searches the host's headers (GCC's internal include
directory, `/usr/local/include`, `/usr/include/<arch>-linux-gnu`,
`/usr/include`); `FRC_HOST_INCLUDE_DIRS` (`:`-separated, empty for none)
replaces that list.

Formatting and lints: `rustfmt.toml` and the `[workspace.lints]` table in
`Cargo.toml` (clippy pedantic, `unsafe_code = "forbid"`) are checked in CI
(`cargo fmt --all --check`, `cargo clippy --workspace --all-targets`). On a
machine without `rustfmt`/`clippy` (e.g. distro-packaged rustc without rustup)
install them with `rustup component add rustfmt clippy`.

## Debugging a compilation
```bash
frcc preprocess x.c              # tokens after the preprocessor
frcc emit-ir x.c                 # FIR at -O0 (straight from irgen)
frcc emit-ir x.c -O2             # FIR after the pipeline
frcc emit-asm x.c -O2            # machine-code listing (Cranelift VCode)
frcc build x.c --verify-ir       # verify FIR after irgen and after every pass (default in debug builds)
frcc build x.c --stats --json    # measured timings, counts, peak RSS
```
Set `RUST_BACKTRACE=1` for internal errors. Internal errors exit with code 3.

## Adding a language feature
1. Lexer/preprocessor/parser as needed (unit tests in the crate).
2. `frc-sema`: typing rules and HIR nodes; add tests in `crates/frc-sema/src/tests.rs`.
3. `frc-irgen`: lowering; make sure `cargo test -p frc-irgen` (runs the verifier).
4. Add an end-to-end program under `tests/programs/` with `// OUT:` / `// EXIT:`
   expectations; the harness also compares against gcc.
5. Update `docs/C_SUBSET.md`, `ROADMAP.md`, `CHANGELOG.md`.

## Adding an optimization pass
Implement `frc_optimizer::FunctionPass` in `crates/frc-optimizer/src/passes.rs`,
add it to `PassManager::for_level`, write a test that builds FIR with the
builder API, runs the pass with `pm.verify = true`, and asserts on the printed
IR. Passes must preserve semantics for *all* inputs; when unsure, don't fold
(see `fold_int_binary` returning `None` for division by zero).

## Testing optimizer passes on FIR
Write a `.fir` file in `tests/fir/` with `; RUN: pass1,pass2` and
`; CHECK:` / `; CHECK-NEXT:` / `; CHECK-NOT:` lines (`{{N}}` matches a
number), or try passes interactively:
```bash
frcc emit-ir x.c > x.fir
frcc fir x.fir --passes mem2reg,instcombine,sccp,dce
```

## Fuzzing
```bash
cargo run --release -p frc-fuzz -- --iterations 1000 --seed 1          # differential vs gcc
cargo run --release -p frc-fuzz -- --mode frontend --iterations 5000  # mutations, no panics
```
Generated programs avoid undefined behaviour, so any difference from gcc
is a bug in frcc (or in the generator). Failing programs are saved to
`fuzz-failures/seed-N.c`; reduce them and add the reduced case to
`tests/programs/16_regressions.c`. `cargo test` runs a short campaign.

## Adding a backend
Implement `frc_codegen::Backend` in a new `frc-backend-*` crate and add it
to `frc_driver::BackendKind` / `make_backend`. Backends never see the AST or
HIR, only `frc_ir::Module`. Return `CodegenError::unsupported(..)` for
constructs you do not handle yet, so `--backend auto` can fall back.
For franker-native, `cargo test -p frc-backend-native` checks every
instruction encoding against GNU `as`; run the e2e suite and the fuzzer
with `--backend franker-native` after any change.

## Crate dependency rules
diagnostics ← lexer ← preprocessor ← parser(ast) ← sema ← irgen ← driver;
ir ← ir-verifier ← optimizer; ir ← codegen ← backend-*; parallel ← optimizer,
codegen, driver; incremental ← driver (`frc-parallel` and `frc-incremental`
depend on nothing). Frontend crates must not depend
on the optimizer or any backend.

A backend generates function code through `frc_codegen::compile_functions`:
the closure it passes runs on several threads, so it must read only the
module and data prepared before the call and return everything it produced;
whatever writes to the object (sections, symbols, relocations) stays on the
calling thread and happens in function order. After backend changes run
`cargo test -p frc-driver --test function_codegen` (objects must be
identical for every `-j`) and `frc-fuzz --mode diff` (it compares the
FIR and the object generated on one thread with those generated on four).

An optimizer pass (`FunctionPass`) runs on several functions at the same
time: it must be `Send + Sync` and must not look at the body of any
function but its own (the others are body-less stand-ins while the pass
manager runs). Anything a pass needs across functions belongs in a
module-level step before or after the pass manager.

Anything that changes what a unit compiles to must be part of the object
cache key (`crates/frc-driver/src/incremental.rs`, `config_key`): a new
option that changes code generation or diagnostics goes there, and
`crates/frc-driver/tests/incremental.rs` gets a case for it.

Measuring: `frcc profile FILE -O2` (phases, passes, slowest functions),
`python3 benchmarks/tools/allocprof.py [--sample N] FRCC ARGS…`
(allocation counts and the functions responsible; `LD_PRELOAD`, gcc),
`sh benchmarks/startup.sh` (startup budget), and the build benchmarks in
`BENCHMARKS.md`.

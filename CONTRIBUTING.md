# Contributing to Franker Compiler

Thank you for considering a contribution. FRC is a serious systems project;
the bar is correctness first, then performance, then everything else.

## Ground rules

1. **No fake implementations.** A feature exists when it is implemented and
   tested, never as a stub or placeholder. If something is unsupported, the
   compiler must say so with a clear diagnostic.
2. **Tests with every change.** Unit tests in the crate, and an end-to-end
   program in `tests/programs/` for language features. Optimizer passes need
   tests showing the transformation and must keep the verifier happy.
3. **Never fabricate numbers.** Benchmark claims go through
   `benchmarks/` with raw data committed; see BENCHMARKS.md.
4. **Keep dependencies minimal and auditable.** Adding a crate needs a
   justification in the PR and a license compatible with Apache-2.0.
5. **Documentation moves with code.** Update ARCHITECTURE.md / ROADMAP.md /
   CHANGELOG.md / docs/C_SUBSET.md when behaviour changes.

## Workflow

```bash
cargo build
cargo test --workspace          # unit + end-to-end (needs gcc for differential tests)
cargo fmt --all                 # rustfmt.toml is checked in
cargo clippy --workspace --all-targets   # lints are configured in Cargo.toml
```

* Branch from `main`, keep commits focused, write commit messages that
  explain *why*.
* Open a pull request using the template; CI must be green.
* Code review looks at correctness, memory/concurrency safety, performance
  implications and architectural fit (a pass must not depend on a backend,
  the frontend must not depend on the optimizer, and so on).

## Reporting bugs

Use the bug-report issue template. Include the smallest C program that
reproduces the problem, the `frcc` command line, the output of
`frcc info`, and (for miscompilations) what `gcc`/`clang` produce.

## Code of conduct

This project follows the [Contributor Covenant](CODE_OF_CONDUCT.md).

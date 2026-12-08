# Security Policy

## Supported versions

FRC is pre-1.0. Only the `main` branch receives fixes.

## Reporting a vulnerability

Please do **not** open a public issue for security problems. Report them
privately through GitHub's "Report a vulnerability" (Security Advisories) on
the repository, or to the maintainers listed in the repository's
`Cargo.toml` authors field. You will receive an acknowledgement within 7 days.

What counts as a security issue for a compiler:

* Miscompilations that silently change program semantics (memory safety of
  generated code, wrong arithmetic, dropped side effects).
* Crashes or hangs in `frcc` triggered by crafted source files that could be
  used to attack build infrastructure.
* Unsafe handling of paths or environment (e.g. writing outside the output
  path, following untrusted include paths in unexpected ways).

The compiler itself is written in safe Rust (`unsafe_code = "forbid"` across
the workspace); the generated code is only as safe as the C program being
compiled.

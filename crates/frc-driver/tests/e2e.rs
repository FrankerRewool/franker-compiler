//! End-to-end tests: compile every program in `tests/programs`, run it and
//! compare stdout / exit status with the `// OUT:` and `// EXIT:` comments.
//! When `gcc` is available, the same program is compiled with gcc and its
//! output must match too (differential testing).

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn frcc() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_frcc"))
}

struct Expect {
    stdout: String,
    exit: i32,
    /// Backend the program requires (`// BACKEND: franker-native`).
    backend: Option<String>,
    /// Options for the gcc reference instead of `-std=c11`
    /// (`// GCC: -std=gnu11`: GNU extensions such as the keyword `typeof`).
    gcc_flags: Vec<String>,
}

fn parse_expect(src: &str) -> Expect {
    let mut out = String::new();
    let mut exit = 0;
    let mut backend = None;
    let mut gcc_flags = Vec::new();
    for line in src.lines() {
        if let Some(rest) = line.strip_prefix("// BACKEND:") {
            backend = Some(rest.trim().to_string());
            continue;
        }
        if let Some(rest) = line.strip_prefix("// GCC:") {
            gcc_flags = rest.split_whitespace().map(str::to_string).collect();
            continue;
        }
        if let Some(rest) = line.strip_prefix("// OUT:") {
            out.push_str(rest.strip_prefix(' ').unwrap_or(rest));
            out.push('\n');
        } else if let Some(rest) = line.strip_prefix("// EXIT:") {
            exit = rest.trim().parse().unwrap();
        }
    }
    Expect { stdout: out, exit, backend, gcc_flags }
}

fn gcc_available() -> bool {
    Command::new("gcc").arg("--version").output().is_ok_and(|o| o.status.success())
}

fn run_program(exe: &Path) -> (String, i32) {
    let out = Command::new(exe).output().unwrap_or_else(|e| panic!("cannot run {}: {e}", exe.display()));
    (String::from_utf8_lossy(&out.stdout).into_owned(), out.status.code().unwrap_or(-1))
}

fn compile_and_check(src: &Path, opt: &str, tmp: &Path, backend: Option<&str>) {
    compile_and_check_with(src, opt, tmp, backend, &[]);
}

fn compile_and_check_with(src: &Path, opt: &str, tmp: &Path, backend: Option<&str>, extra: &[&str]) {
    let expect = parse_expect(&std::fs::read_to_string(src).unwrap());
    let backend = backend.map(str::to_string).or(expect.backend.clone()).unwrap_or_else(|| "cranelift".into());
    let name = src.file_stem().unwrap().to_string_lossy().into_owned();
    let exe = tmp.join(format!("{name}.{opt}.{backend}{}.frcc", extra.concat()));
    let out = Command::new(frcc())
        .env("FRC_INCLUDE_DIR", repo_root().join("lib/include"))
        .args(["build", "--verify-ir", "--backend", &backend, &format!("-O{opt}")])
        .args(extra)
        .arg("-o")
        .arg(&exe)
        .arg(src)
        .output()
        .expect("run frcc");
    assert!(
        out.status.success(),
        "frcc failed on {} at -O{opt} ({backend}):\n{}{}",
        src.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let (stdout, code) = run_program(&exe);
    assert_eq!(stdout, expect.stdout, "stdout mismatch for {} at -O{opt} ({backend})", src.display());
    assert_eq!(code, expect.exit, "exit code mismatch for {} at -O{opt} ({backend})", src.display());

    if gcc_available() {
        let gexe = tmp.join(format!("{name}.gcc"));
        let std_flags = if expect.gcc_flags.is_empty() { vec!["-std=c11".to_string()] } else { expect.gcc_flags.clone() };
        // Libraries (`-latomic`) after the source, where the linker uses them.
        let (libs, flags): (Vec<String>, Vec<String>) = std_flags.into_iter().partition(|f| f.starts_with("-l"));
        let g = Command::new("gcc").args(&flags).args(["-w", "-o"]).arg(&gexe).arg(src).args(&libs).arg("-lm").output().expect("run gcc");
        assert!(g.status.success(), "gcc failed on {}: {}", src.display(), String::from_utf8_lossy(&g.stderr));
        let (gout, gcode) = run_program(&gexe);
        assert_eq!(stdout, gout, "frcc and gcc disagree on stdout for {}", src.display());
        assert_eq!(code, gcode, "frcc and gcc disagree on exit code for {}", src.display());
    }
}

fn programs() -> Vec<PathBuf> {
    let dir = repo_root().join("tests/programs");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "c")).collect();
    v.sort();
    assert!(!v.is_empty(), "no test programs in {}", dir.display());
    v
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-e2e-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The programs that exercise the vectorizer, with 256-bit vectors
/// (`-m avx2`) at -O2 and -O3, both backends (Cranelift lowers each 256-bit
/// value as two 128-bit halves). Skipped on a CPU without AVX2.
#[test]
fn vector_programs_run_correctly_with_avx2() {
    #[cfg(target_arch = "x86_64")]
    let avx2 = std::arch::is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    let avx2 = false;
    if !avx2 {
        eprintln!("skipping: this CPU has no AVX2");
        return;
    }
    let tmp = tmp_dir("avx2");
    for p in programs() {
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        if !["24_", "25_", "26_", "27_", "28_", "29_", "21_", "33_"].iter().any(|k| name.starts_with(k)) {
            continue;
        }
        for level in ["2", "3"] {
            compile_and_check_with(&p, level, &tmp, None, &["-m", "avx2"]);
            compile_and_check_with(&p, level, &tmp, Some("franker-native"), &["-m", "avx2"]);
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn programs_run_correctly_at_o0() {
    let tmp = tmp_dir("o0");
    for p in programs() {
        compile_and_check(&p, "0", &tmp, None);
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn programs_run_correctly_at_o2() {
    let tmp = tmp_dir("o2");
    for p in programs() {
        compile_and_check(&p, "2", &tmp, None);
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn native_backend_runs_every_program_at_o0() {
    let tmp = tmp_dir("native-o0");
    for p in programs() {
        compile_and_check(&p, "0", &tmp, Some("franker-native"));
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn native_backend_runs_every_program_at_o2() {
    let tmp = tmp_dir("native-o2");
    for p in programs() {
        compile_and_check(&p, "2", &tmp, Some("franker-native"));
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The levels that are not run by the tests above: every program, both
/// backends, compared with the expected output (and gcc when present).
#[test]
fn programs_run_correctly_at_every_other_level() {
    let tmp = tmp_dir("levels");
    for level in ["1", "3", "s", "z"] {
        for p in programs() {
            compile_and_check(&p, level, &tmp, None);
            compile_and_check(&p, level, &tmp, Some("franker-native"));
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn backend_selection() {
    let tmp = tmp_dir("backend");
    let src = repo_root().join("tests/programs/18_variadic_floats.c");
    let inc = repo_root().join("lib/include");
    // cranelift passes floating-point variadic arguments (it sets %al
    // through a thunk) ...
    let out = Command::new(frcc()).env("FRC_INCLUDE_DIR", &inc).args(["build", "--backend", "cranelift", "-o"]).arg(tmp.join("a")).arg(&src).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(run_program(&tmp.join("a")).0, parse_expect(&std::fs::read_to_string(&src).unwrap()).stdout);
    // ... except together with structs passed by value: a clear message.
    let byval = tmp.join("byval.c");
    std::fs::write(&byval, "#include <stdio.h>\nstruct B { long v[5]; };\nint main(void) { struct B b = {{1, 2, 3, 4, 5}}; printf(\"%f\\n\", 1.5, b); return 0; }\n").unwrap();
    let out = Command::new(frcc()).env("FRC_INCLUDE_DIR", &inc).args(["build", "--backend", "cranelift", "-o"]).arg(tmp.join("b")).arg(&byval).output().unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("use --backend franker-native"), "{}", String::from_utf8_lossy(&out.stderr));
    // auto picks franker-native and reports it.
    let out = Command::new(frcc()).env("FRC_INCLUDE_DIR", &inc).args(["--json", "stats", "--backend", "auto"]).arg(&src).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["backend"], "franker-native");
    // Non-x86 targets: auto falls back to cranelift for object emission.
    let simple = repo_root().join("examples/hello.c");
    let out = Command::new(frcc())
        .env("FRC_INCLUDE_DIR", &inc)
        .args(["--json", "stats", "--backend", "auto", "--target", "aarch64-unknown-linux-gnu"])
        .arg(&simple)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["backend"], "cranelift");
    assert!(v["backend_fallback"].as_str().unwrap().contains("x86_64"));
    // Unknown backend name is a usage error.
    let out = Command::new(frcc()).args(["build", "--backend", "llvm", "-o", "x"]).arg(&simple).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn multi_file_build_and_compile_only() {
    let tmp = tmp_dir("multi");
    std::fs::write(tmp.join("a.c"), "int helper(int x);\nint main(void) { return helper(20) + 2; }\n").unwrap();
    std::fs::write(tmp.join("b.c"), "int helper(int x) { return x * 2; }\n").unwrap();
    let exe = tmp.join("multi");
    let out = Command::new(frcc()).args(["build", "-j", "2", "-o"]).arg(&exe).arg(tmp.join("a.c")).arg(tmp.join("b.c")).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(run_program(&exe).1, 42);
    // -c produces an object file next to the source.
    let out = Command::new(frcc()).args(["build", "-c"]).arg(tmp.join("b.c")).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let obj = std::fs::read(tmp.join("b.o")).unwrap();
    assert_eq!(&obj[..4], b"\x7fELF");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn diagnostics_and_exit_codes() {
    let tmp = tmp_dir("diag");
    let bad = tmp.join("bad.c");
    std::fs::write(&bad, "int main(void) { int x = \"str\"; return y; }\n").unwrap();
    let out = Command::new(frcc()).args(["build", "-o"]).arg(tmp.join("bad")).arg(&bad).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("bad.c:1:"), "{err}");
    assert!(err.contains("undeclared identifier 'y'"), "{err}");
    // JSON diagnostics.
    let out = Command::new(frcc()).args(["--json", "build", "-o"]).arg(tmp.join("bad")).arg(&bad).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    let lines: Vec<serde_json::Value> = err.lines().map(|l| serde_json::from_str(l).expect("json line")).collect();
    assert!(lines.iter().any(|v| v["severity"] == "warning"), "{err}");
    let e = lines.iter().find(|v| v["severity"] == "error").expect("an error");
    assert_eq!(e["location"]["line"], 1);
    assert!(e["message"].as_str().unwrap().contains("undeclared"));
    // Usage error.
    let out = Command::new(frcc()).args(["build", "-O9", "-o", "x"]).arg(&bad).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    // Missing file.
    let out = Command::new(frcc()).args(["build", "-o", "x", "/nonexistent/file.c"]).output().unwrap();
    assert_eq!(out.status.code(), Some(3));
    // Link error (undefined symbol).
    let undef = tmp.join("undef.c");
    std::fs::write(&undef, "int missing(void); int main(void) { return missing(); }\n").unwrap();
    let out = Command::new(frcc()).args(["build", "-o"]).arg(tmp.join("undef")).arg(&undef).output().unwrap();
    assert_eq!(out.status.code(), Some(4), "{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A conditional value becomes `cmp; cmovcc` with franker-native: the
/// optimizer forms the select (`select-form`) and the backend fuses the
/// compare into it (no `setcc`/`test` in between); a guarded division
/// stays a branch.
#[test]
fn conditional_values_become_conditional_moves() {
    let tmp = tmp_dir("cmov");
    let src = tmp.join("m.c");
    std::fs::write(&src, "int imax(int a, int b) { return a > b ? a : b; }\nint guarded(int x, int d) { return d != 0 ? x / d : 0; }\n").unwrap();
    let out = Command::new(frcc()).args(["emit-asm", "-O2", "--backend", "franker-native"]).arg(&src).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let asm = String::from_utf8_lossy(&out.stdout);
    let body = |name: &str| asm.split(&format!("{name}:")).nth(1).and_then(|r| r.split("\n\n").next()).unwrap_or_else(|| panic!("{name} in {asm}")).to_string();
    let imax = body("imax");
    assert!(imax.contains("cmovg") && imax.contains("cmp") && !imax.contains("set") && !imax.contains(" j"), "{imax}");
    let guarded = body("guarded");
    assert!(guarded.contains("idiv") && !guarded.contains("cmov"), "{guarded}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn emit_commands_and_stats() {
    let tmp = tmp_dir("emit");
    let src = tmp.join("e.c");
    std::fs::write(&src, "int sq(int x) { return x * x; }\nint main(void) { return sq(3) - 9; }\n").unwrap();
    let out = Command::new(frcc()).args(["emit-ir", "-O2"]).arg(&src).output().unwrap();
    assert!(out.status.success());
    let ir = String::from_utf8_lossy(&out.stdout);
    assert!(ir.contains("func export @sq(i32) -> i32 {"), "{ir}");
    assert!(ir.contains("func export @main() -> i32 {"), "{ir}");
    let out = Command::new(frcc()).args(["emit-asm"]).arg(&src).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let asm = String::from_utf8_lossy(&out.stdout);
    assert!(asm.contains("sq:") && asm.contains("main:"), "{asm}");
    let obj = tmp.join("e.o");
    let out = Command::new(frcc()).args(["emit-object", "-o"]).arg(&obj).arg(&src).output().unwrap();
    assert!(out.status.success());
    assert_eq!(&std::fs::read(&obj).unwrap()[..4], b"\x7fELF");
    let out = Command::new(frcc()).args(["--json", "stats", "-O1"]).arg(&src).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["functions"], 2);
    assert!(v["times_ms"]["codegen"].as_f64().unwrap() > 0.0);
    let out = Command::new(frcc()).args(["preprocess"]).arg(&src).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("int sq(int x)"));
    let out = Command::new(frcc()).args(["info"]).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("cranelift"));
    let out = Command::new(frcc()).args(["doctor"]).env("FRC_INCLUDE_DIR", repo_root().join("lib/include")).output().unwrap();
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn analyze_finds_seeded_problems_and_nothing_else() {
    let root = repo_root();
    let out = Command::new(frcc()).env("FRC_INCLUDE_DIR", root.join("lib/include")).args(["analyze", "--format", "json"]).arg(root.join("tests/analyze/findings.c")).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let findings: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let codes: Vec<&str> = findings.iter().map(|f| f["code"].as_str().unwrap()).collect();
    let mut sorted = codes.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, vec!["W0101", "W0102", "W0103", "W0104", "W0105", "W0201", "W0202", "W0301", "W0301", "W0301", "W0302", "W0304"], "{findings:#?}");
    let uninit = findings.iter().find(|f| f["code"] == "W0201").unwrap();
    assert_eq!(uninit["category"], "confirmed");
    assert!(uninit["message"].as_str().unwrap().contains("'definitely'"));
    let maybe = findings.iter().find(|f| f["code"] == "W0202").unwrap();
    assert_eq!(maybe["category"], "potential");
    assert_eq!(maybe["location"]["line"], 13);

    let out = Command::new(frcc()).env("FRC_INCLUDE_DIR", root.join("lib/include")).args(["analyze"]).arg(root.join("tests/analyze/clean.c")).output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "", "clean file must have no findings");

    // --warnings-as-errors turns findings into a failing exit code.
    let out = Command::new(frcc()).env("FRC_INCLUDE_DIR", root.join("lib/include")).args(["analyze", "--warnings-as-errors"]).arg(root.join("tests/analyze/findings.c")).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
}

/// `-m` takes avx2 or sse2; anything else is a usage error (status 2)
/// naming the value.
#[test]
fn unknown_instruction_set_extension_is_a_usage_error() {
    let tmp = tmp_dir("mflag");
    let src = tmp.join("m.c");
    std::fs::write(&src, "int main(void) { return 0; }\n").unwrap();
    let out = Command::new(frcc()).env("FRC_INCLUDE_DIR", repo_root().join("lib/include")).args(["build", "-m", "sse4", "-o"]).arg(tmp.join("m")).arg(&src).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("'-m sse4'"), "{}", String::from_utf8_lossy(&out.stderr));
    for ok in ["avx2", "sse2"] {
        let out = Command::new(frcc()).env("FRC_INCLUDE_DIR", repo_root().join("lib/include")).args(["build", "-m", ok, "-o"]).arg(tmp.join("m")).arg(&src).output().unwrap();
        assert!(out.status.success(), "-m {ok}: {}", String::from_utf8_lossy(&out.stderr));
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// `#include_next` through `frcc`: wrappers in `-I` directories reaching
/// the bundled headers and the host's headers (`$FRC_HOST_INCLUDE_DIRS`
/// replaces the detected ones, so the test does not depend on the
/// machine), a header found next to its includer, `#pragma once`, and a
/// wrapper with nothing to wrap.
#[test]
fn include_next_through_frcc() {
    let tmp = tmp_dir("include-next");
    let write = |name: &str, text: &str| {
        let p = tmp.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    // A wrapper of the bundled stdio.h.
    write("a/stdio.h", "#pragma once\n#include_next <stdio.h>\n#define WRAPPED_STDIO 1\n");
    // A chain through two -I directories into a host directory.
    write("a/chain.h", "#define CHAIN_A 1\n#include_next <chain.h>\n");
    write("b/chain.h", "#pragma once\n#define CHAIN_B 20\n#include_next \"chain.h\"\n");
    write("host/chain.h", "#define CHAIN_HOST 300\n");
    // Found next to main.c; its `#include_next` searches the whole path.
    write("src/local.h", "#define LOCAL 4000\n#include_next \"local.h\"\n");
    write("b/local.h", "#define LOCAL_B 50000\n");
    write(
        "src/main.c",
        "#include <stdio.h>\n#include <chain.h>\n#include <chain.h>\n#include \"local.h\"\n\
         int main(void) { printf(\"%d %d\\n\", WRAPPED_STDIO, CHAIN_A + CHAIN_B + CHAIN_HOST + LOCAL + LOCAL_B); return 0; }\n",
    );
    let frcc_in = |args: &[&str]| {
        Command::new(frcc())
            .current_dir(tmp.join("src"))
            .env("FRC_INCLUDE_DIR", repo_root().join("lib/include"))
            .env("FRC_HOST_INCLUDE_DIRS", tmp.join("host"))
            .args(args)
            .output()
            .unwrap()
    };
    for backend in ["cranelift", "franker-native"] {
        let out = frcc_in(&["build", "-I", "../a", "-I", "../b", "--backend", backend, "-o", "prog", "main.c"]);
        assert!(out.status.success(), "{backend}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(out.stderr.is_empty(), "{backend}: {}", String::from_utf8_lossy(&out.stderr));
        let (stdout, status) = run_program(&tmp.join("src/prog"));
        assert_eq!((stdout.as_str(), status), ("1 54321\n", 0), "{backend}");
    }
    // Without the host directory the chain ends in b: an error at the
    // directive in b/chain.h.
    let out = Command::new(frcc())
        .current_dir(tmp.join("src"))
        .env("FRC_INCLUDE_DIR", repo_root().join("lib/include"))
        .env("FRC_HOST_INCLUDE_DIRS", "")
        .args(["build", "-I", "../a", "-I", "../b", "-o", "prog", "main.c"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("b/chain.h:3:") && err.contains("'chain.h' file not found"), "{err}");
    // In the main file: a warning, then an ordinary include.
    write("src/primary.c", "#include_next <chain.h>\nint v = CHAIN_A + CHAIN_B + CHAIN_HOST;\n");
    let out = frcc_in(&["preprocess", "-I", "../a", "-I", "../b", "primary.c"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("#include_next in primary source file"), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "int v = 1 + 20 + 300;");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Only what a unit uses becomes an undefined symbol of its object: the C
/// library's headers declare far more (a reference to each made the linker
/// resolve, and warn about, all of them). An `extern` array of unknown size
/// declared and used here, defined elsewhere, needs no size.
#[test]
fn only_used_declarations_become_undefined_symbols() {
    let tmp = tmp_dir("imports");
    let src = tmp.join("u.c");
    std::fs::write(
        &src,
        "#include <stdio.h>\n#include <stdlib.h>\nextern const char version[];\nextern int unused_var;\nint unused_fn(int);\n\
         const char *get(void) { return version; }\nint show(void) { return puts(get()); }\n",
    )
    .unwrap();
    for backend in ["cranelift", "franker-native"] {
        let obj = tmp.join(format!("u-{backend}.o"));
        let out = Command::new(frcc()).env("FRC_INCLUDE_DIR", repo_root().join("lib/include")).args(["emit-object", "--backend", backend, "-o"]).arg(&obj).arg(&src).output().unwrap();
        assert!(out.status.success(), "{backend}: {}", String::from_utf8_lossy(&out.stderr));
        let syms = Command::new("readelf").args(["-sW"]).arg(&obj).output().expect("readelf");
        let mut undefined: Vec<String> = String::from_utf8_lossy(&syms.stdout)
            .lines()
            .filter(|l| l.split_whitespace().nth(6) == Some("UND"))
            .filter_map(|l| l.split_whitespace().nth(7).map(str::to_string))
            .collect();
        undefined.sort();
        assert_eq!(undefined, ["puts", "version"], "{backend}");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

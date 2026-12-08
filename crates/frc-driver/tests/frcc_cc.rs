//! `scripts/frcc-cc`, the gcc-compatible command line for `frcc build`
//! (docs/FRCC_CC.md): the options of OpenSSL's Makefile in both spellings,
//! quoting, `-c`/`-o`, several inputs, linking through the system driver
//! (executables and shared libraries), assembler sources and probes going
//! to the system compiler, and a clear error for every option that would
//! change the result and has no frcc equivalent.
//!
//! The wrapper is a POSIX shell script that drives a Linux toolchain
//! (`/usr/bin/cc`, ELF objects), so these tests exist only on Unix hosts.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-cc-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("inc")).unwrap();
    std::fs::create_dir_all(d.join("sub")).unwrap();
    d
}

fn gcc_available() -> bool {
    Command::new("cc").arg("--version").output().is_ok_and(|o| o.status.success())
}

/// Run the wrapper in `dir` with `args` (no shell: arguments reach it as
/// given, spaces and quotes included).
fn cc(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut c = Command::new(repo_root().join("scripts/frcc-cc"));
    c.current_dir(dir).args(args).env("FRCC", env!("CARGO_BIN_EXE_frcc")).env_remove("FRCC_BACKEND").env_remove("FRCC_DISABLE_PASSES").env_remove("FRCC_JOBS").env_remove("MAKEFLAGS");
    for (k, v) in env {
        c.env(k, v);
    }
    c.output().unwrap()
}

fn ok(o: &Output) {
    assert!(o.status.success(), "status {:?}\nstdout: {}\nstderr: {}", o.status, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

fn err(o: &Output, needle: &str) {
    let e = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(2), "expected an error with '{needle}', got {:?}: {e}", o.status);
    assert!(e.contains(needle), "expected '{needle}' in: {e}");
}

fn run(path: &Path) -> String {
    let o = Command::new(path).output().unwrap();
    assert!(o.status.success(), "{}", path.display());
    String::from_utf8(o.stdout).unwrap()
}

const LIB: &str = r#"#include "h.h"
int counter = 1;
int bump(void) { return ++counter; }
const char *where(void) { return DIR_NAME; }
#ifdef UNDEF_ME
#error UNDEF_ME is still defined
#endif
#ifndef _REENTRANT
#error -pthread defines _REENTRANT
#endif
int value(void) { return FROM_INC * 100 + VAL + OPT; }
"#;

const MAIN: &str = r#"#include <stdio.h>
int bump(void); int value(void); const char *where(void);
int main(void) { printf("%d %d %s\n", bump(), value(), where()); return 0; }
"#;

fn setup(tag: &str) -> PathBuf {
    let d = tmp_dir(tag);
    std::fs::write(d.join("inc/h.h"), "#define FROM_INC 7\n").unwrap();
    std::fs::write(d.join("sub/lib.c"), LIB).unwrap();
    std::fs::write(d.join("main.c"), MAIN).unwrap();
    d
}

/// The flags of OpenSSL's compile commands, in both spellings, with a
/// quoted `-D` value containing spaces and quotes.
#[test]
fn compiles_with_openssl_flags() {
    if !gcc_available() {
        return;
    }
    let d = setup("flags");
    for (sep, out) in [(false, "a.o"), (true, "b.o")] {
        let mut a: Vec<&str> = Vec::new();
        if sep {
            a.extend(["-I", "inc", "-D", "VAL=2", "-D", "DIR_NAME=\"b \\\"q\\\" dir\"", "-D", "UNDEF_ME", "-U", "UNDEF_ME", "-D", "OPT=0"]);
        } else {
            a.extend(["-Iinc", "-DVAL=2", "-DDIR_NAME=\"b \\\"q\\\" dir\"", "-DUNDEF_ME", "-UUNDEF_ME", "-DOPT=0"]);
        }
        a.extend(["-fPIC", "-pthread", "-m64", "-Wall", "-O3", "-Wa,--noexecstack", "-c", "-o", out, "sub/lib.c"]);
        ok(&cc(&d, &a, &[]));
        ok(&cc(&d, &["-O3", "-c", "-o", &format!("m{out}"), "main.c"], &[]));
        ok(&cc(&d, &[&format!("m{out}"), out, "-o", &format!("prog-{out}"), "-pthread", "-Wl,--as-needed"], &[]));
        assert_eq!(run(&d.join(format!("prog-{out}"))), "2 702 b \"q\" dir\n");
    }
}

/// `-c` without `-o` puts `x.o` in the current directory, as gcc does, for
/// every input; `-o` with several inputs is an error.
#[test]
fn several_inputs() {
    if !gcc_available() {
        return;
    }
    let d = setup("several");
    let common = ["-Iinc", "-DVAL=1", "-DDIR_NAME=\"x\"", "-DOPT=0", "-pthread"];
    let mut a = common.to_vec();
    a.extend(["-c", "sub/lib.c", "main.c"]);
    ok(&cc(&d, &a, &[]));
    assert!(d.join("lib.o").exists() && d.join("main.o").exists() && !d.join("sub/lib.o").exists());
    let mut a = common.to_vec();
    a.extend(["-c", "-o", "x.o", "sub/lib.c", "main.c"]);
    err(&cc(&d, &a, &[]), "multiple files");
    // Compile and link in one command, C sources and an object mixed.
    let mut a = common.to_vec();
    a.extend(["sub/lib.c", "main.o", "-o", "mixed"]);
    ok(&cc(&d, &a, &[]));
    assert_eq!(run(&d.join("mixed")), "2 701 x\n");
}

/// A shared library from frcc objects of each backend (`-fPIC -shared`, as
/// OpenSSL's `libcrypto.so`), and a program linked against it.
#[test]
fn shared_library() {
    if !gcc_available() {
        return;
    }
    for be in ["cranelift", "franker-native"] {
        let d = setup(&format!("shared-{be}"));
        let env = [("FRCC_BACKEND", be)];
        ok(&cc(&d, &["-Iinc", "-DVAL=3", "-DDIR_NAME=\"so\"", "-DOPT=0", "-fPIC", "-pthread", "-O2", "-c", "-o", "lib.o", "sub/lib.c"], &env));
        ok(&cc(&d, &["-fPIC", "-pthread", "-L.", "-Wl,-znodelete", "-shared", "-Wl,-Bsymbolic", "-o", "libx.so", "lib.o"], &env));
        let rpath = format!("-Wl,-rpath,{}", d.display());
        ok(&cc(&d, &["-pthread", "-O2", "-L.", "-o", "uses", "main.c", "-lx", &rpath], &env));
        assert_eq!(run(&d.join("uses")), "2 703 so\n", "{be}");
    }
}

/// Of `-fPIC`, `-fPIE` and `-fno-pic`/`-fno-pie`, the last one counts, as
/// with gcc 15: franker-native's object links into a shared library only
/// when it is `-fPIC` (`--shared-pic`). Code for an executable refers
/// directly to the unit's `counter`, which `ld -shared` refuses.
#[test]
fn the_last_pic_option_counts() {
    if !gcc_available() {
        return;
    }
    let d = setup("picorder");
    let env = [("FRCC_BACKEND", "franker-native")];
    for (opts, shared) in [
        (&["-fPIC"][..], true),
        (&["-fpic"], true),
        (&["-fno-pic", "-fPIC"], true),
        (&["-fPIE", "-fPIC"], true),
        (&["-fPIC", "-fPIE"], false),
        (&["-fPIC", "-fno-pie"], false),
        (&["-fPIC", "-fno-PIC"], false),
        (&[], false),
    ] {
        let mut a = vec!["-Iinc", "-DVAL=3", "-DDIR_NAME=\"so\"", "-DOPT=0", "-pthread", "-O2", "-c", "-o", "lib.o", "sub/lib.c"];
        a.extend_from_slice(opts);
        ok(&cc(&d, &a, &env));
        let link = cc(&d, &["-shared", "-o", "libx.so", "lib.o"], &env);
        if shared {
            ok(&link);
        } else {
            assert!(!link.status.success() && String::from_utf8_lossy(&link.stderr).contains("recompile with -fPIC"), "{opts:?}: {}", String::from_utf8_lossy(&link.stderr));
        }
    }
}

/// Assembler sources and the assembler probe of OpenSSL's perlasm scripts
/// go to the system compiler; version queries answer for frcc.
#[test]
fn assembler_goes_to_the_system_compiler() {
    if !gcc_available() {
        return;
    }
    let d = setup("asm");
    std::fs::write(d.join("f.s"), ".text\n.globl seven\nseven:\n movl $7, %eax\n ret\n.section .note.GNU-stack,\"\",@progbits\n").unwrap();
    ok(&cc(&d, &["-fPIC", "-c", "-o", "f.o", "f.s"], &[]));
    assert!(d.join("f.o").exists());
    let probe = cc(&d, &["-Wa,-v", "-c", "-o", "/dev/null", "-x", "assembler", "/dev/null"], &[]);
    assert!(String::from_utf8_lossy(&probe.stderr).contains("GNU assembler version"));
    let v = cc(&d, &["--version"], &[]);
    ok(&v);
    assert!(String::from_utf8_lossy(&v.stdout).starts_with("frcc "));
}

/// Options frcc implements another way or not at all: mapped, or a clear
/// error — never ignored when they would change the result.
#[test]
fn unsupported_options_are_errors() {
    if !gcc_available() {
        return;
    }
    let d = setup("errors");
    let base = ["-Iinc", "-DVAL=0", "-DDIR_NAME=\"e\"", "-DOPT=0", "-pthread", "-c", "-o", "e.o", "sub/lib.c"];
    let with = |extra: &[&str]| -> Vec<String> { extra.iter().chain(base.iter()).map(|s| s.to_string()).collect() };
    for (extra, needle) in [
        (&["-fwrapv"][..], "unsupported option '-fwrapv'"),
        (&["-m32"], "unsupported machine option '-m32'"),
        (&["-std=gnu99"], "frcc implements C11"),
        (&["-Ofast"], "fast-math"),
        (&["-M"], "use -MD or -MMD"),
        (&["-MM"], "use -MD or -MMD"),
        (&["-MF", "x.d"], "'-MF' needs -MD or -MMD"),
        (&["-MP"], "'-MP' needs -MD or -MMD"),
        (&["-S"], "not supported"),
        (&["-dD"], "only -dM"),
        (&["-dM"], "only supported with -E"),
        (&["-include", "inc/h.h"], "'-include' is not supported"),
        (&["-Wa,-mrelax-relocations=no"], "assembler option"),
        (&["-fvisibility=hidden"], "unsupported option"),
        (&["--param=x=1"], "unsupported option"),
    ] {
        let a = with(extra);
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        err(&cc(&d, &a, &[]), needle);
    }
    // -fPIC with franker-native: code for a shared library (`--shared-pic`).
    let a = with(&["-fPIC"]);
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    ok(&cc(&d, &a, &[("FRCC_BACKEND", "franker-native")]));
    // Mapped: -fno-strict-aliasing / -fno-builtin (FRCC_DISABLE_PASSES),
    // -fPIE with franker-native, -std=c11 (__STRICT_ANSI__), diagnostics.
    for extra in [&["-fno-strict-aliasing", "-fno-builtin"][..], &["-fPIE", "-Werror=format", "-Wextra", "-pedantic"], &["-std=c11"], &["-g"]] {
        let a = with(extra);
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        ok(&cc(&d, &a, &[("FRCC_BACKEND", "franker-native")]));
    }
    let g = cc(&d, &with(&["-g"]).iter().map(String::as_str).collect::<Vec<_>>(), &[]);
    assert!(String::from_utf8_lossy(&g.stderr).contains("no debug information"));
}

const THREAD_LIB: &str = r#"#include <pthread.h>
#if !defined _REENTRANT || _REENTRANT != 1
#error -pthread defines _REENTRANT as 1, as gcc does
#endif
static void *work(void *p) { *(int *)p *= 6; return p; }
int run_thread(int v) {
    pthread_t t; int x = v; void *r;
    if (pthread_create(&t, 0, work, &x) != 0 || pthread_join(t, &r) != 0) return -1;
    return *(int *)r;
}
"#;

const THREAD_MAIN: &str = r#"#include <stdio.h>
int run_thread(int);
int main(void) { printf("%d\n", run_thread(7)); return 0; }
"#;

/// A command that records its arguments (one line per call) in `log` and
/// runs `real`.
fn logging(dir: &Path, name: &str, real: &Path, log: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n", log.display(), real.display())).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

/// `-pthread` as gcc gives it a meaning: compiling, `-D_REENTRANT` (so
/// `<pthread.h>` code sees `_REENTRANT == 1`); linking, the system driver
/// gets `-pthread` (libpthread). `frcc build` itself never receives it
/// (its command line would read `-p`). OpenSSL's command for its test
/// programs, a separate link and a one-step build, both backends; the
/// thread really runs.
#[test]
fn pthread_compile_and_link() {
    if !gcc_available() {
        return;
    }
    let d = tmp_dir("pthread");
    for sub in ["include", "apps/include", "test"] {
        std::fs::create_dir_all(d.join(sub)).unwrap();
    }
    std::fs::write(d.join("test/thr.c"), THREAD_LIB).unwrap();
    std::fs::write(d.join("main.c"), THREAD_MAIN).unwrap();
    let (frcc_log, cc_log) = (d.join("frcc.log"), d.join("cc.log"));
    let frcc = logging(&d, "frcc-logged", Path::new(env!("CARGO_BIN_EXE_frcc")), &frcc_log);
    let sys_cc = logging(&d, "cc-logged", Path::new("/usr/bin/cc"), &cc_log);
    let (frcc, sys_cc) = (frcc.to_str().unwrap(), sys_cc.to_str().unwrap());
    for backend in ["cranelift", "franker-native"] {
        let _ = std::fs::remove_file(&frcc_log);
        let _ = std::fs::remove_file(&cc_log);
        let env = [("FRCC", frcc), ("FRCC_SYSTEM_CC", sys_cc), ("FRCC_BACKEND", backend)];
        // The command of OpenSSL's Makefile for test/rsa_complex.c, on a
        // source that needs `-pthread`.
        ok(&cc(&d, &["-Iinclude", "-Iapps/include", "-pthread", "-m64", "-Wall", "-O3", "-DNDEBUG", "-c", "-o", "test/thr-bin-thr.o", "test/thr.c"], &env));
        ok(&cc(&d, &["-pthread", "-m64", "-O3", "-c", "-o", "main.o", "main.c"], &env));
        ok(&cc(&d, &["-pthread", "-m64", "-O3", "-o", "prog", "test/thr-bin-thr.o", "main.o"], &env));
        assert_eq!(run(&d.join("prog")), "42\n", "{backend}");
        // Compile and link in one command.
        ok(&cc(&d, &["-pthread", "-O2", "-o", "prog2", "test/thr.c", "main.c"], &env));
        assert_eq!(run(&d.join("prog2")), "42\n", "{backend}");
        let frcc_calls = std::fs::read_to_string(&frcc_log).unwrap();
        assert_eq!(frcc_calls.lines().count(), 4, "{frcc_calls}");
        assert!(frcc_calls.lines().all(|l| l.starts_with("build ") && l.contains("-D _REENTRANT") && !l.contains("-pthread")), "{frcc_calls}");
        let cc_calls = std::fs::read_to_string(&cc_log).unwrap();
        assert_eq!(cc_calls.lines().count(), 2, "{cc_calls}");
        assert!(cc_calls.lines().all(|l| l.contains("-pthread") && !l.contains(".c ") && !l.ends_with(".c")), "{cc_calls}");
    }
    // Without `-pthread` the source is compiled without `_REENTRANT`.
    let o = cc(&d, &["-Iinclude", "-O3", "-c", "-o", "x.o", "test/thr.c"], &[]);
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("-pthread defines _REENTRANT"), "{}", String::from_utf8_lossy(&o.stderr));
}

/// `-dM -E -x c /dev/null`, OpenSSL's Configure probe (`Configure`,
/// `compiler_predefined`): every line is a `#define` its pattern reads,
/// and `__GNUC__` is there, so Configure takes frcc for a gcc-compatible
/// compiler. `-E` prints the preprocessed source (to `-o` or stdout) with
/// the options of the command (`-I`, `-D`, `-pthread`); `-P` is accepted.
#[test]
fn preprocess_and_macro_list() {
    if !gcc_available() {
        return;
    }
    let d = setup("preprocess");
    let o = cc(&d, &["-dM", "-E", "-x", "c", "/dev/null"], &[]);
    ok(&o);
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(text.lines().all(|l| l.starts_with("#define ") && l["#define ".len()..].split([' ', '(']).next().is_some_and(|n| !n.is_empty())), "{text}");
    for want in ["#define __GNUC__ 4", "#define __x86_64__ 1", "#define __linux__ 1"] {
        assert!(text.lines().any(|l| l == want), "{want}:\n{text}");
    }
    std::fs::write(d.join("p.c"), "#include \"h.h\"\n#define NEG -1\nint a = FROM_INC + VAL;\nint b = -NEG;\n#ifdef _REENTRANT\nint threads;\n#endif\n").unwrap();
    for backend in ["cranelift", "franker-native"] {
        let o = cc(&d, &["-Iinc", "-DVAL=3", "-pthread", "-E", "-P", "p.c"], &[("FRCC_BACKEND", backend)]);
        ok(&o);
        assert_eq!(String::from_utf8_lossy(&o.stdout), "int a = 7 + 3;\nint b = - -1;\nint threads;\n", "{backend}");
        ok(&cc(&d, &["-Iinc", "-DVAL=3", "-E", "-o", "p.i", "p.c"], &[("FRCC_BACKEND", backend)]));
        assert_eq!(std::fs::read_to_string(d.join("p.i")).unwrap(), "int a = 7 + 3;\nint b = - -1;\n");
    }
    err(&cc(&d, &["-E", "p.c", "main.c"], &[]), "exactly one input");
    err(&cc(&d, &["-E", "-MMD", "p.c"], &[]), "dependency options with -E");
}

/// The prerequisites of the rule in a dependency file, as absolute paths
/// (gcc and frcc may spell a header differently: `inc/h.h`, `./inc/h.h`),
/// each once in the order of its first mention: gcc repeats a name it
/// found again from another directory (`inc/h.h` through `-Iinc` and as
/// `"inc/h.h"`), frcc writes every spelling once; make ignores the
/// repetition.
fn prerequisites(dir: &Path, rule: &str) -> (String, Vec<PathBuf>) {
    let lines = logical_lines(rule);
    let (target, deps) = lines[0].split_once(':').unwrap();
    (target.trim().to_string(), unique_paths(dir, deps.split_whitespace()))
}

/// The lines of a dependency file with the continuations joined.
fn logical_lines(text: &str) -> Vec<String> {
    text.replace("\\\n", " ").lines().map(str::to_string).collect()
}

/// `names` as canonical paths below `dir`, each once, in order.
fn unique_paths<'a>(dir: &Path, names: impl Iterator<Item = &'a str>) -> Vec<PathBuf> {
    let mut seen = Vec::new();
    for name in names {
        let p = dir.join(name).canonicalize().unwrap_or_else(|e| panic!("{name}: {e}"));
        if !seen.contains(&p) {
            seen.push(p);
        }
    }
    seen
}

/// OpenSSL's compile command with dependencies (`-MMD -MF x.d.tmp -c -o
/// x.o x.c`, both backends): the same rule as gcc's — target, source and
/// the user headers, no system header. `-MD` adds the system headers
/// (frcc's bundled ones, gcc's glibc ones: only those are compared by
/// name); without `-MF` the rule goes next to the object (`out/x.d`, or
/// `x.d` in the current directory); `-MT`, `-MQ` (quoted for make) and
/// `-MP`; `-MD` needs `-c`, `-MF` one input.
#[test]
fn make_dependencies_as_gcc() {
    if !gcc_available() {
        return;
    }
    let d = setup("deps");
    std::fs::create_dir_all(d.join("out")).unwrap();
    std::fs::write(d.join("inc/g.h"), "#include \"h.h\"\n#define G 1\n").unwrap();
    std::fs::write(d.join("x.c"), "#include <stdio.h>\n#include \"g.h\"\n#include \"inc/h.h\"\nint x(void) { return FROM_INC + G; }\n").unwrap();
    let cmd = ["-Iinc", "-O2", "-MMD", "-MF", "x.d.tmp", "-c", "-o", "x.o", "x.c"];
    let o = Command::new("cc").current_dir(&d).args(cmd).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let gcc_text = std::fs::read_to_string(d.join("x.d.tmp")).unwrap();
    let gcc_rule = prerequisites(&d, &gcc_text);
    // The names as written, each once: a header found next to the header
    // that included it is named through that header's directory as spelt.
    let written = |t: &str| {
        let mut names: Vec<String> = Vec::new();
        for n in logical_lines(t)[0].split_once(':').unwrap().1.split_whitespace() {
            if !names.iter().any(|m| m == n) {
                names.push(n.to_string());
            }
        }
        names
    };
    assert_eq!(written(&gcc_text), ["x.c", "inc/g.h", "inc/h.h"], "{gcc_text}");
    for backend in ["cranelift", "franker-native"] {
        std::fs::remove_file(d.join("x.d.tmp")).unwrap();
        ok(&cc(&d, &cmd, &[("FRCC_BACKEND", backend)]));
        let text = std::fs::read_to_string(d.join("x.d.tmp")).unwrap();
        assert_eq!(prerequisites(&d, &text), gcc_rule, "{backend}: {text}");
        assert_eq!(written(&text), written(&gcc_text), "{backend}: {text}");
        assert!(d.join("x.o").is_file());
    }
    assert_eq!(gcc_rule.1.len(), 3, "{gcc_rule:?}");
    // -MD: the system headers too.
    ok(&cc(&d, &["-Iinc", "-MD", "-MF", "all.d", "-c", "-o", "x.o", "x.c"], &[]));
    let (_, all) = prerequisites(&d, &std::fs::read_to_string(d.join("all.d")).unwrap());
    assert!(all.iter().any(|p| p.ends_with("stdio.h")) && all.len() > 3, "{all:?}");
    // The default file: next to the object, or in the current directory.
    ok(&cc(&d, &["-Iinc", "-MMD", "-c", "-o", "out/y.o", "x.c"], &[]));
    assert_eq!(prerequisites(&d, &std::fs::read_to_string(d.join("out/y.d")).unwrap()).0, "out/y.o");
    ok(&cc(&d, &["-Iinc", "-MMD", "-c", "x.c", "main.c"], &[]));
    assert_eq!(prerequisites(&d, &std::fs::read_to_string(d.join("x.d")).unwrap()).0, "x.o");
    assert_eq!(prerequisites(&d, &std::fs::read_to_string(d.join("main.d")).unwrap()).0, "main.o");
    // Targets and phony rules, as gcc writes them.
    let extra = ["-Iinc", "-MMD", "-MF", "t.d", "-MT", "$(O)/t.o", "-MQ", "a b$.o", "-MP", "-c", "-o", "x.o", "x.c"];
    let o = Command::new("cc").current_dir(&d).args(extra).output().unwrap();
    assert!(o.status.success());
    let gcc_text = std::fs::read_to_string(d.join("t.d")).unwrap();
    ok(&cc(&d, &extra, &[]));
    let text = std::fs::read_to_string(d.join("t.d")).unwrap();
    assert_eq!(text.split_once(':').unwrap().0, gcc_text.split_once(':').unwrap().0, "{text}\n{gcc_text}");
    assert_eq!(text.split_once(':').unwrap().0, "$(O)/t.o a\\ b$$.o");
    // One line `header:` per header after the rule (gcc repeats the one of
    // a header it lists twice, see `prerequisites`).
    let phony = |t: &str| {
        let lines = logical_lines(t);
        assert!(lines[1..].iter().all(|l| l.ends_with(':') && !l.contains(": ")), "{t}");
        unique_paths(&d, lines[1..].iter().map(|l| l.trim_end_matches(':')))
    };
    assert_eq!(phony(&text), phony(&gcc_text), "{text}\n{gcc_text}");
    assert_eq!(phony(&text).len(), 2, "{text}");
    // A leading `./` is not written (gcc drops it: OpenSSL's `-I.` finds
    // `providers/…/sm2_enc.inc`): a header through `-I.`, the source and a
    // target named with `./`; inner `./` and `..` stay.
    std::fs::write(d.join("dot.c"), "#include \"inc/h.h\"\n#include \"inc/./g.h\"\n#include \"inc/../inc/h.h\"\nint dot(void) { return FROM_INC + G; }\n").unwrap();
    let dot = ["-I.", "-I.//inc", "-MMD", "-MF", "dot.d", "-MT", "./dot.o", "-MT", ".//other.o", "-c", "-o", "dot.o", "./dot.c"];
    let o = Command::new("cc").current_dir(&d).args(dot).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let gcc_text = std::fs::read_to_string(d.join("dot.d")).unwrap();
    for backend in ["cranelift", "franker-native"] {
        ok(&cc(&d, &dot, &[("FRCC_BACKEND", backend)]));
        let text = std::fs::read_to_string(d.join("dot.d")).unwrap();
        assert_eq!(text.split_once(':').unwrap().0, "dot.o other.o", "{backend}: {text}");
        assert_eq!(text.split_once(':').unwrap().0, gcc_text.split_once(':').unwrap().0, "{backend}: {text}\n{gcc_text}");
        assert_eq!(written(&text), written(&gcc_text), "{backend}: {text}\n{gcc_text}");
        // Every spelling once: `h.h` next to `inc/./g.h` is `inc/./h.h`.
        assert_eq!(written(&text), ["dot.c", "inc/h.h", "inc/./g.h", "inc/./h.h", "inc/../inc/h.h"], "{backend}: {text}");
    }
    // Errors.
    err(&cc(&d, &["-Iinc", "-MMD", "-o", "prog", "x.c", "main.c"], &[]), "need -c");
    err(&cc(&d, &["-Iinc", "-MMD", "-MF", "two.d", "-c", "x.c", "main.c"], &[]), "-MF with multiple input files");
}

/// The threads of one compile (docs/FRCC_CC.md): `-j 1` under a parallel
/// make (`MAKEFLAGS` as GNU make 4.4 passes it to a recipe: `-jN` and the
/// jobserver, or `-j` alone), nothing under a serial make or `make -j1`;
/// `FRCC_JOBS` overrides both.
#[test]
fn one_thread_per_compile_under_a_parallel_make() {
    let d = tmp_dir("jobs");
    std::fs::write(d.join("x.c"), "int f(int a) { return a + 1; }
").unwrap();
    let log = d.join("frcc.log");
    let frcc = logging(&d, "frcc-logged", Path::new(env!("CARGO_BIN_EXE_frcc")), &log);
    let frcc = frcc.to_str().unwrap();
    let cases: &[(&[(&str, &str)], Option<&str>)] = &[
        (&[], None),
        (&[("MAKEFLAGS", "s")], None),
        (&[("MAKEFLAGS", "ks -j4 --jobserver-auth=fifo:/tmp/GMfifo1")], Some("1")),
        (&[("MAKEFLAGS", "s -j3 --jobserver-auth=3,4")], Some("1")),
        (&[("MAKEFLAGS", "s -j")], Some("1")),
        (&[("MAKEFLAGS", "s -j1")], None),
        (&[("MAKEFLAGS", "ks -j4 --jobserver-auth=fifo:/tmp/GMfifo1"), ("FRCC_JOBS", "3")], Some("3")),
        (&[("FRCC_JOBS", "2")], Some("2")),
    ];
    for (env, want) in cases {
        let _ = std::fs::remove_file(&log);
        let mut e = vec![("FRCC", frcc)];
        e.extend_from_slice(env);
        ok(&cc(&d, &["-O2", "-c", "-o", "x.o", "x.c"], &e));
        let line = std::fs::read_to_string(&log).unwrap();
        assert_eq!(line.lines().count(), 1, "{line}");
        let words: Vec<&str> = line.split_whitespace().collect();
        let got = words.windows(2).find(|w| w[0] == "-j").map(|w| w[1]);
        assert_eq!(got, *want, "{env:?}: {line}");
        assert!(d.join("x.o").exists());
    }
}

/// Run a command whose executable this test process has just written.
/// While the file was open for writing, another test thread may have
/// forked: its child holds the descriptor until it `exec`s, and executing
/// the file in that window fails with `ETXTBSY`. Retrying is the remedy.
fn output_of_new_executable(c: &mut Command) -> Output {
    for _ in 0..50 {
        match c.output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => std::thread::sleep(std::time::Duration::from_millis(20)),
            r => return r.unwrap(),
        }
    }
    c.output().unwrap()
}

/// Without `FRCC`, the wrapper runs `target/release/frcc` of the
/// repository it is in, also when it is called through a symbolic link
/// (`CC=/usr/local/bin/cc` pointing at `scripts/frcc-cc`).
#[test]
fn finds_frcc_of_its_repository() {
    use std::os::unix::fs::symlink;
    let d = tmp_dir("self");
    for sub in ["repo/scripts", "repo/target/release", "bin"] {
        std::fs::create_dir_all(d.join(sub)).unwrap();
    }
    std::fs::copy(repo_root().join("scripts/frcc-cc"), d.join("repo/scripts/frcc-cc")).unwrap();
    let log = d.join("frcc.log");
    logging(&d.join("repo/target/release"), "frcc", Path::new(env!("CARGO_BIN_EXE_frcc")), &log);
    symlink(d.join("repo/scripts/frcc-cc"), d.join("bin/cc")).unwrap();
    std::fs::write(d.join("x.c"), "int f(void) { return 1; }
").unwrap();
    for frcc in [None, Some("")] {
        let _ = std::fs::remove_file(&log);
        let mut c = Command::new(d.join("bin/cc"));
        c.current_dir(&d).args(["-O2", "-c", "-o", "x.o", "x.c"]).env_remove("FRCC_BACKEND").env_remove("FRCC_DISABLE_PASSES").env_remove("FRCC_JOBS").env_remove("MAKEFLAGS");
        match frcc {
            None => c.env_remove("FRCC"),
            Some(v) => c.env("FRCC", v),
        };
        ok(&output_of_new_executable(&mut c));
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(calls.starts_with("build -c -q "), "{frcc:?}: {calls}");
        assert!(d.join("x.o").exists());
    }
}

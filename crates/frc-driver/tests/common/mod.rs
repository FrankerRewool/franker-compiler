//! Helpers shared by the integration tests.

#![allow(dead_code)]

use std::path::PathBuf;
use std::process::Command;

pub(crate) fn gcc_available() -> bool {
    Command::new("gcc").arg("--version").output().is_ok_and(|o| o.status.success())
}

pub(crate) fn frcc_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_frcc"))
}

/// Compile `lib` and `main` with gcc and with frcc (both backends, -O0 and
/// -O2) and check that every pairing — (frcc callee, gcc caller), (gcc
/// callee, frcc caller), frcc alone, the two backends with each other —
/// prints exactly what gcc alone prints (`lines` lines).
pub(crate) fn cross_check(tag: &str, lib: &str, main: &str, lines: usize) {
    if !gcc_available() {
        eprintln!("skipping: gcc not available");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("frcc-xcheck-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("lib.c"), lib).unwrap();
    std::fs::write(tmp.join("main.c"), main).unwrap();
    let gcc = |src: &str, obj: &str| {
        let o = Command::new("gcc").args(["-std=gnu11", "-O2", "-w", "-c", "-o"]).arg(tmp.join(obj)).arg(tmp.join(src)).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    };
    let frcc = |src: &str, obj: &str, backend: &str, opt: &str| {
        let o = Command::new(frcc_bin()).args(["emit-object", "--verify-ir", "--backend", backend, opt, "-o"]).arg(tmp.join(obj)).arg(tmp.join(src)).output().unwrap();
        assert!(o.status.success(), "{src} {backend} {opt}: {}", String::from_utf8_lossy(&o.stderr));
    };
    let run = |objs: [&str; 2], exe: &str| -> String {
        let paths: Vec<PathBuf> = objs.iter().map(|o| tmp.join(o)).collect();
        frc_codegen::link::link_executable(&paths, &tmp.join(exe), &frc_codegen::link::LinkOptions::new()).unwrap();
        let out = Command::new(tmp.join(exe)).output().unwrap();
        assert!(out.status.success(), "{exe}");
        String::from_utf8(out.stdout).unwrap()
    };
    gcc("lib.c", "lib.gcc.o");
    gcc("main.c", "main.gcc.o");
    let want = run(["main.gcc.o", "lib.gcc.o"], "gg");
    assert_eq!(want.lines().count(), lines, "{want}");
    for opt in ["-O0", "-O2"] {
        for be in ["franker-native", "cranelift"] {
            frcc("lib.c", &format!("lib.{be}.o"), be, opt);
            frcc("main.c", &format!("main.{be}.o"), be, opt);
            assert_eq!(run(["main.gcc.o", &format!("lib.{be}.o")], "gf"), want, "{be} callee {opt}");
            assert_eq!(run([&format!("main.{be}.o"), "lib.gcc.o"], "fg"), want, "{be} caller {opt}");
            assert_eq!(run([&format!("main.{be}.o"), &format!("lib.{be}.o")], "ff"), want, "{be} both {opt}");
        }
        // The two backends with each other.
        assert_eq!(run(["main.franker-native.o", "lib.cranelift.o"], "nc"), want, "native caller, cranelift callee {opt}");
        assert_eq!(run(["main.cranelift.o", "lib.franker-native.o"], "cn"), want, "cranelift caller, native callee {opt}");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

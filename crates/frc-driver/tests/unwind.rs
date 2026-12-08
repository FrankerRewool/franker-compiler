//! Unwind information (`.eh_frame`) of the franker-native backend.
//!
//! `tests/programs/23_unwind.c` checks unwinding at every instruction
//! boundary by single-stepping; these tests check what a program cannot:
//! that a C++ exception crosses frames compiled by frcc, and that every
//! object frcc writes has well-formed CFI with one FDE per function.

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn frcc() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_frcc"))
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-unwind-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn tool(name: &str) -> bool {
    Command::new(name).arg("--version").output().is_ok_and(|o| o.status.success())
}

/// Compile `src` to an object with the native backend.
fn native_object(src: &Path, opt: &str, obj: &Path) {
    let out = Command::new(frcc())
        .env("FRC_INCLUDE_DIR", repo_root().join("lib/include"))
        .args(["emit-object", "--backend", "franker-native", &format!("-O{opt}"), "-o"])
        .arg(obj)
        .arg(src)
        .output()
        .expect("run frcc");
    assert!(out.status.success(), "frcc failed on {} at -O{opt}:\n{}", src.display(), String::from_utf8_lossy(&out.stderr));
}

/// A C++ exception thrown in a callback propagates through a C function
/// compiled by frcc (with values in callee-saved registers across the
/// call) to the C++ caller. Without an FDE for the C frame the unwinder
/// stops there and the program terminates.
#[test]
fn cxx_exception_crosses_native_frames() {
    if !tool("g++") {
        eprintln!("g++ not available; skipped");
        return;
    }
    let tmp = tmp_dir("cxx");
    let c = tmp.join("c_side.c");
    std::fs::write(
        &c,
        "int apply_all(int (*cb)(int), int n) {\n\
         \x20   int i, sum = 0, a = n * 3, b = n ^ 5;\n\
         \x20   for (i = 0; i < n; i++)\n\
         \x20       sum += cb(i) + a + b;\n\
         \x20   return sum + a * b;\n\
         }\n\
         int twice(int (*cb)(int), int n) { return apply_all(cb, n) + apply_all(cb, n + 1); }\n",
    )
    .unwrap();
    let cpp = tmp.join("main.cpp");
    std::fs::write(
        &cpp,
        "#include <cstdio>\n\
         extern \"C\" int twice(int (*cb)(int), int n);\n\
         static int cb(int i) { if (i == 3) throw 42; return i; }\n\
         static int ok(int i) { return i; }\n\
         int main() {\n\
         \x20   std::printf(\"%d\\n\", twice(ok, 2));\n\
         \x20   try { twice(cb, 10); std::puts(\"no throw\"); return 1; }\n\
         \x20   catch (int e) { std::printf(\"caught %d\\n\", e); return 0; }\n\
         }\n",
    )
    .unwrap();
    for opt in ["0", "2"] {
        let obj = tmp.join(format!("c_side.{opt}.o"));
        native_object(&c, opt, &obj);
        let exe = tmp.join(format!("mixed.{opt}"));
        let g = Command::new("g++").arg("-o").arg(&exe).arg(&cpp).arg(&obj).output().expect("run g++");
        assert!(g.status.success(), "g++ failed: {}", String::from_utf8_lossy(&g.stderr));
        let run = Command::new(&exe).output().unwrap();
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert_eq!(run.status.code(), Some(0), "-O{opt}: exception did not cross the C frame (stdout: {stdout:?}, status {:?})", run.status);
        assert_eq!(stdout, "171\ncaught 42\n", "-O{opt}");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Every object of the end-to-end programs: `readelf` decodes the CFI
/// without a warning, and every defined function has exactly one FDE whose
/// range is the function's.
#[test]
fn every_function_has_one_well_formed_fde() {
    if !tool("readelf") {
        eprintln!("readelf not available; skipped");
        return;
    }
    let tmp = tmp_dir("fde");
    let dir = repo_root().join("tests/programs");
    let mut programs: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "c")).collect();
    programs.sort();
    for src in &programs {
        for opt in ["0", "2"] {
            let obj = tmp.join("a.o");
            native_object(src, opt, &obj);
            let frames = Command::new("readelf").args(["--debug-dump=frames", "-W"]).arg(&obj).output().unwrap();
            let text = String::from_utf8_lossy(&frames.stdout);
            let err = String::from_utf8_lossy(&frames.stderr);
            let what = format!("{} -O{opt}", src.display());
            assert!(frames.status.success() && err.trim().is_empty(), "{what}: readelf: {err}");
            assert!(!text.to_lowercase().contains("warning"), "{what}:\n{text}");
            // FDE ranges (`pc=start..end`) against the function symbols.
            let mut fdes: Vec<(u64, u64)> = text
                .lines()
                .filter(|l| l.contains(" FDE "))
                .map(|l| {
                    let pc = l.split("pc=").nth(1).expect("pc=");
                    let (a, b) = pc.trim().split_once("..").unwrap();
                    (u64::from_str_radix(a, 16).unwrap(), u64::from_str_radix(b.trim(), 16).unwrap())
                })
                .collect();
            let syms = Command::new("readelf").args(["-s", "-W"]).arg(&obj).output().unwrap();
            let mut funcs: Vec<(u64, u64)> = String::from_utf8_lossy(&syms.stdout)
                .lines()
                .filter(|l| l.contains(" FUNC ") && !l.contains(" UND "))
                .map(|l| {
                    let f: Vec<&str> = l.split_whitespace().collect();
                    let value = u64::from_str_radix(f[1], 16).unwrap();
                    let size: u64 = f[2].parse().unwrap();
                    (value, value + size)
                })
                .collect();
            fdes.sort();
            funcs.sort();
            // An alias (GNU `alias`, `#pragma weak a = b`) is another symbol
            // of the same function: one FDE for all its names.
            funcs.dedup();
            assert!(!funcs.is_empty(), "{what}: no functions");
            assert_eq!(fdes, funcs, "{what}: FDE ranges differ from the functions\n{text}");
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The rows of one function, decoded by `readelf`: the CFA is `rsp+8` at
/// entry, `rsp+16` after `push rbp`, `rbp+16` from `mov rbp, rsp` to the
/// `pop rbp` of each epilogue and again after its `ret`; callee-saved
/// registers are recorded where they were pushed.
#[test]
fn cfi_rows_follow_prologue_and_epilogues() {
    if !tool("readelf") {
        eprintln!("readelf not available; skipped");
        return;
    }
    let tmp = tmp_dir("rows");
    let c = tmp.join("f.c");
    // Two returns (an epilogue in the middle), values across a call.
    std::fs::write(
        &c,
        "int g(int);\n\
         int f(int x) {\n\
         \x20   int a = x * 3, b = x ^ 7;\n\
         \x20   if (x > 10) return g(a) + a + b;\n\
         \x20   return g(b) * a - b;\n\
         }\n",
    )
    .unwrap();
    let obj = tmp.join("f.o");
    native_object(&c, "2", &obj);
    let frames = Command::new("readelf").args(["--debug-dump=frames-interp", "-W"]).arg(&obj).output().unwrap();
    let text = String::from_utf8_lossy(&frames.stdout).into_owned();
    // The CFA column of the FDE's rows (after the CIE's).
    let fde = text.split(" FDE ").nth(1).unwrap_or_else(|| panic!("no FDE:\n{text}"));
    let cfas: Vec<&str> = fde.lines().filter_map(|l| l.split_whitespace().nth(1)).filter(|c| c.starts_with("rsp+") || c.starts_with("rbp+")).collect();
    // Entry, after push rbp, after mov rbp,rsp, then rbp+16 until the
    // first epilogue's pop rbp, rsp+8 until its ret, rbp+16 again, ...
    assert!(cfas.len() >= 6, "{text}");
    assert_eq!(&cfas[..3], ["rsp+8", "rsp+16", "rbp+16"], "{text}");
    assert_eq!(cfas.last(), Some(&"rsp+8"), "{text}");
    let back = cfas.windows(2).filter(|w| w[0] == "rsp+8" && w[1] == "rbp+16").count();
    assert!(back >= 1, "the state after a mid-function epilogue is restored:\n{text}");
    assert!(text.contains("rbx") || text.contains("r12"), "a callee-saved register is recorded:\n{text}");
    let _ = std::fs::remove_dir_all(&tmp);
}

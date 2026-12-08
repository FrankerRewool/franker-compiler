//! FileCheck-style tests over `tests/fir/*.fir`.
//!
//! Each file starts with `; RUN: pass1,pass2,...` and contains `; CHECK:`,
//! `; CHECK-NEXT:` and `; CHECK-NOT:` directives. The module is parsed,
//! verified, each pass (function or module pass) is run once in order
//! (verifying after each), and the
//! printed result is matched against the directives. In patterns, `{{N}}`
//! matches any decimal number.

use frc_ir::parser::parse_module;
use frc_ir::printer::print_module;
use frc_optimizer::PassManager;
use std::path::{Path, PathBuf};

fn fir_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fir")
}

/// Does `line` contain `pattern`, where `{{N}}` stands for a number?
fn matches(line: &str, pattern: &str) -> bool {
    let parts: Vec<&str> = pattern.split("{{N}}").collect();
    if parts.len() == 1 {
        return line.contains(pattern);
    }
    let mut start = 0;
    while let Some(off) = line[start..].find(parts[0]) {
        let mut pos = start + off + parts[0].len();
        let mut ok = true;
        for part in &parts[1..] {
            let digits = line[pos..].chars().take_while(char::is_ascii_digit).count();
            if digits == 0 || !line[pos + digits..].starts_with(part) {
                ok = false;
                break;
            }
            pos += digits + part.len();
        }
        if ok {
            return true;
        }
        start += off + 1;
        if start >= line.len() {
            break;
        }
    }
    false
}

fn run_file(path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut passes: Vec<String> = Vec::new();
    let mut checks: Vec<(&'static str, String)> = Vec::new();
    for l in text.lines() {
        let l = l.trim();
        if let Some(r) = l.strip_prefix("; RUN:") {
            passes = r.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        } else if let Some(r) = l.strip_prefix("; CHECK-NEXT:") {
            checks.push(("NEXT", r.trim().into()));
        } else if let Some(r) = l.strip_prefix("; CHECK-NOT:") {
            checks.push(("NOT", r.trim().into()));
        } else if let Some(r) = l.strip_prefix("; CHECK:") {
            checks.push(("CHECK", r.trim().into()));
        }
    }
    let mut m = parse_module(&text).map_err(|e| format!("parse error: {e}"))?;
    let errs = frc_ir_verifier::verify_module(&m);
    if !errs.is_empty() {
        return Err(format!("input does not verify: {errs:?}"));
    }
    // Every pass once, in order (module passes included), verifying after
    // each one.
    let names: Vec<&str> = passes.iter().map(String::as_str).collect();
    let mut pm = PassManager::from_names(&names)?;
    pm.verify = true;
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pm.run(&mut m)));
    if let Err(e) = run {
        let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| (*s).to_string())).unwrap_or_default();
        return Err(format!("a pass failed: {msg}"));
    }
    let errs = frc_ir_verifier::verify_module(&m);
    if !errs.is_empty() {
        return Err(format!("the passes produced invalid IR: {errs:?}\n{}", print_module(&m)));
    }
    let out = print_module(&m);
    let lines: Vec<&str> = out.lines().collect();
    let mut cur = 0usize;
    let mut pending_not: Vec<String> = Vec::new();
    let check_nots = |from: usize, to: usize, nots: &[String]| -> Result<(), String> {
        for n in nots {
            if let Some(l) = lines[from..to].iter().find(|l| matches(l, n)) {
                return Err(format!("CHECK-NOT: '{n}' matched line '{l}'\n{out}"));
            }
        }
        Ok(())
    };
    for (kind, pat) in &checks {
        match *kind {
            "NOT" => pending_not.push(pat.clone()),
            "NEXT" => {
                let l = lines.get(cur).ok_or_else(|| format!("CHECK-NEXT: '{pat}' at end of output\n{out}"))?;
                if !matches(l, pat) {
                    return Err(format!("CHECK-NEXT: expected '{pat}', got '{l}'\n{out}"));
                }
                cur += 1;
            }
            _ => {
                let found = lines[cur..].iter().position(|l| matches(l, pat)).ok_or_else(|| format!("CHECK: '{pat}' not found after line {cur}\n{out}"))?;
                check_nots(cur, cur + found, &pending_not)?;
                pending_not.clear();
                cur += found + 1;
            }
        }
    }
    check_nots(cur, lines.len(), &pending_not)?;
    Ok(())
}

#[test]
fn fir_filecheck_suite() {
    let mut files: Vec<PathBuf> = std::fs::read_dir(fir_dir()).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "fir")).collect();
    files.sort();
    assert!(files.len() >= 5);
    let mut failures = Vec::new();
    for f in &files {
        if let Err(e) = run_file(f) {
            failures.push(format!("{}: {e}", f.display()));
        }
    }
    assert!(failures.is_empty(), "{} of {} FIR tests failed:\n\n{}", failures.len(), files.len(), failures.join("\n\n"));
}

#[test]
fn pattern_matcher() {
    assert!(matches("  v12 = add.i32 v3, v4", "add.i32 v{{N}}, v4"));
    assert!(!matches("  v12 = add.i32 vx, v4", "add.i32 v{{N}}, v4"));
    assert!(matches("bb3(v7: i32):", "bb3(v{{N}}: i32):"));
}

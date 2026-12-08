//! `frc-fuzz`: run differential or frontend-robustness fuzzing.
//!
//! ```text
//! frc-fuzz [--mode diff|abi|frontend|print] [--iterations N] [--seed S] [--out DIR]
//! ```

use frc_fuzz::{abi, abi_differential, differential, frontend_robustness, gen, rng::Rng, Config, Outcome};
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut mode = "diff".to_string();
    let mut iterations = 100u64;
    let mut seed = 1u64;
    let mut out = PathBuf::from("fuzz-failures");
    let mut levels = "o0,o2".to_string();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let val = args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--mode" => mode = val,
            "--iterations" | "-n" => iterations = val.parse().unwrap_or(iterations),
            "--seed" => seed = val.parse().unwrap_or(seed),
            "--out" => out = PathBuf::from(val),
            "--levels" => levels = val.to_ascii_lowercase(),
            "-h" | "--help" => {
                println!("frc-fuzz [--mode diff|abi|frontend] [--iterations N] [--seed S] [--out DIR] [--levels all|o0,o1,o2,o3,os,oz; a level may end in +avx2 and +pic (--shared-pic), in that order]");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown argument '{other}'");
                return ExitCode::from(2);
            }
        }
        i += 2;
    }
    if mode == "print" {
        // The generated program of each seed, for inspection.
        for it in 0..iterations {
            print!("{}", frc_fuzz::gen::generate(seed + it));
        }
        return ExitCode::SUCCESS;
    }
    let work = std::env::temp_dir().join(format!("frc-fuzz-{}", std::process::id()));
    std::fs::create_dir_all(&work).expect("work dir");
    let _ = std::fs::create_dir_all(&out);
    let configs = match Config::for_levels(&levels) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let mut failures = 0u64;
    for it in 0..iterations {
        let s = seed + it;
        if mode == "abi" {
            // Struct/union by value across gcc- and frcc-compiled objects.
            let prog = abi::generate(s);
            let save = |out: &PathBuf| {
                for (name, text) in [("caller", &prog.caller), ("callee", &prog.callee), ("va", &prog.va)] {
                    let _ = std::fs::write(out.join(format!("abi-seed-{s}-{name}.c")), text);
                }
            };
            match abi_differential(&prog, &work, &configs, None) {
                Outcome::Agree => {}
                Outcome::ReferenceFailed(e) => {
                    failures += 1;
                    save(&out);
                    eprintln!("seed {s}: reference failed: {e}");
                }
                Outcome::Mismatch { config, expected, got } => {
                    failures += 1;
                    save(&out);
                    eprintln!("seed {s}: ABI MISMATCH with {config}:\n--- expected\n{}--- got (status {:?})\n{}(sources saved to {}/abi-seed-{s}-*.c)", expected.stdout, got.status, got.stdout, out.display());
                }
                Outcome::CompileError { config, message } => {
                    failures += 1;
                    save(&out);
                    eprintln!("seed {s}: frcc {config} failed: {message} (sources saved to {}/abi-seed-{s}-*.c)", out.display());
                }
            }
            if (it + 1) % 25 == 0 {
                eprintln!("{} / {iterations} done, {failures} failure(s)", it + 1);
            }
            continue;
        }
        // Frontend robustness alternates between the general generator and
        // the struct-by-value programs.
        let prog = if mode == "frontend" && s % 2 == 1 {
            let p = abi::generate(s);
            if s % 4 == 1 {
                p.caller
            } else {
                p.callee
            }
        } else {
            gen::generate(s)
        };
        match mode.as_str() {
            "frontend" => {
                let mut rng = Rng::new(s ^ 0xDEAD_BEEF);
                if let Some(p) = frontend_robustness(&prog, &mut rng, &out) {
                    failures += 1;
                    eprintln!("seed {s}: frontend panic: {p}");
                }
            }
            _ => match differential(&prog, &work, &configs, None) {
                Outcome::Agree => {}
                Outcome::ReferenceFailed(e) => eprintln!("seed {s}: reference failed (skipped): {e}"),
                Outcome::Mismatch { config, expected, got } => {
                    failures += 1;
                    let path = out.join(format!("seed-{s}.c"));
                    let _ = std::fs::write(&path, &prog);
                    eprintln!("seed {s}: MISMATCH with {config}: expected {expected:?}, got {got:?} (program saved to {})", path.display());
                }
                Outcome::CompileError { config, message } => {
                    failures += 1;
                    let path = out.join(format!("seed-{s}.c"));
                    let _ = std::fs::write(&path, &prog);
                    eprintln!("seed {s}: frcc {config} failed: {message} (program saved to {})", path.display());
                }
            },
        }
        if (it + 1) % 25 == 0 {
            eprintln!("{} / {iterations} done, {failures} failure(s)", it + 1);
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    println!("{iterations} iteration(s), {failures} failure(s)");
    if failures == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

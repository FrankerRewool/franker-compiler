//! Short fuzzing runs executed by `cargo test` (longer campaigns: run the
//! `frc-fuzz` binary).

use frc_fuzz::{abi, abi_differential, differential, frontend_robustness, gen, rng::Rng, Config, Outcome};
use std::path::{Path, PathBuf};

fn include_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lib/include")
}

fn gcc() -> bool {
    std::process::Command::new("gcc").arg("--version").output().is_ok_and(|o| o.status.success())
}

#[test]
fn generator_is_deterministic() {
    assert_eq!(gen::generate(42), gen::generate(42));
    assert_ne!(gen::generate(42), gen::generate(43));
}

#[test]
fn differential_against_gcc() {
    if !gcc() {
        eprintln!("skipping: gcc not available");
        return;
    }
    let work = std::env::temp_dir().join(format!("frc-fuzz-test-{}", std::process::id()));
    std::fs::create_dir_all(&work).unwrap();
    let configs = Config::all();
    for seed in 1..=12u64 {
        let prog = gen::generate(seed);
        match differential(&prog, &work, &configs, Some(include_dir())) {
            Outcome::Agree => {}
            Outcome::ReferenceFailed(e) => panic!("seed {seed}: gcc rejected a generated program: {e}\n{prog}"),
            Outcome::Mismatch { config, expected, got } => panic!("seed {seed}: {config} disagrees with gcc: {expected:?} vs {got:?}\n{prog}"),
            Outcome::CompileError { config, message } => panic!("seed {seed}: {config} failed: {message}\n{prog}"),
        }
    }
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn frontend_never_panics_on_mutated_programs() {
    let work = std::env::temp_dir().join(format!("frc-fuzz-fe-{}", std::process::id()));
    std::fs::create_dir_all(&work).unwrap();
    for seed in 0..150u64 {
        let prog = gen::generate(seed);
        let mut rng = Rng::new(seed);
        if let Some(p) = frontend_robustness(&prog, &mut rng, &work) {
            panic!("seed {seed}: {p}");
        }
    }
    // Struct-by-value programs: mutations hit the aggregate lowering.
    for seed in 0..60u64 {
        let prog = abi::generate(seed);
        let mut rng = Rng::new(seed ^ 0x5EED);
        for text in [&prog.caller, &prog.callee] {
            if let Some(p) = frontend_robustness(text, &mut rng, &work) {
                panic!("abi seed {seed}: {p}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn abi_generator_is_deterministic() {
    let (a, b) = (abi::generate(7), abi::generate(7));
    assert_eq!((a.caller, a.callee, a.va), (b.caller, b.callee, b.va));
    assert_ne!(abi::generate(7).callee, abi::generate(8).callee);
}

/// Structs and unions by value across the compiler boundary: objects from
/// gcc and from frcc are linked together in both directions.
#[test]
fn struct_abi_agrees_with_gcc() {
    if !gcc() {
        eprintln!("skipping: gcc not available");
        return;
    }
    let work = std::env::temp_dir().join(format!("frc-fuzz-abi-{}", std::process::id()));
    std::fs::create_dir_all(&work).unwrap();
    let configs = Config::all();
    for seed in 1..=10u64 {
        let prog = abi::generate(seed);
        let dump = || format!("--- caller\n{}\n--- callee\n{}\n--- va\n{}", prog.caller, prog.callee, prog.va);
        match abi_differential(&prog, &work, &configs, Some(include_dir())) {
            Outcome::Agree => {}
            Outcome::ReferenceFailed(e) => panic!("seed {seed}: gcc rejected a generated program: {e}\n{}", dump()),
            Outcome::Mismatch { config, expected, got } => panic!("seed {seed}: {config} disagrees with gcc: {expected:?} vs {got:?}\n{}", dump()),
            Outcome::CompileError { config, message } => panic!("seed {seed}: {config} failed: {message}\n{}", dump()),
        }
    }
    let _ = std::fs::remove_dir_all(&work);
}

/// The array loops of the generator reach the vectorizer: across the
/// programs of a few seeds there are vector reductions, loads, lane
/// conversions and compares/selects
/// (otherwise the differential runs would not test it).
#[test]
fn generated_programs_exercise_the_vectorizer() {
    use frc_diagnostics::{Diagnostics, SourceMap};
    let work = std::env::temp_dir().join(format!("frc-fuzz-vec-{}", std::process::id()));
    std::fs::create_dir_all(&work).unwrap();
    // The generated programs are x86-64 Linux programs: that target on
    // every host. Without their inline `asm` (G11): an `asm` needs the GNU
    // assembler, which a Windows host lacks, and has nothing to do with
    // the vectorizer.
    let target = frc_codegen::Target::parse("x86_64-unknown-linux-gnu").unwrap();
    let opts = frc_driver::Options { opt_level: frc_optimizer::OptLevel::O2, target, ..frc_driver::Options::default() };
    let (mut reductions, mut loads, mut conversions, mut masks) = (0, 0, 0, 0);
    for seed in 1..=40u64 {
        let src = work.join(format!("p{seed}.c"));
        std::fs::write(&src, gen::generate_without_asm(seed)).unwrap();
        let (mut sm, mut diags) = (SourceMap::new(), Diagnostics::new());
        let Ok(fe) = frc_driver::compile_to_ir(&src, &opts, &mut sm, &mut diags) else {
            let msgs: Vec<String> = diags.iter().map(|d| d.message.clone()).collect();
            panic!("seed {seed} does not compile: {msgs:?}");
        };
        let text = frc_ir::printer::print_module(&fe.module);
        reductions += text.matches("= reduce.").count();
        loads += text.lines().filter(|l| l.contains("= load.i") && l.contains('x')).count();
        conversions += text.matches("= widen.").count() + text.matches("= narrow.").count();
        masks += text.lines().filter(|l| (l.contains("= select.") || l.contains("= icmp.")) && (l.contains("x4 ") || l.contains("x2 ") || l.contains("x8 ") || l.contains("x16 "))).count();
    }
    let _ = std::fs::remove_dir_all(&work);
    eprintln!("40 programs: {reductions} vector reductions, {loads} vector loads, {conversions} widen/narrow, {masks} vector compares/selects");
    assert!(reductions >= 10, "only {reductions} vector reductions in 40 programs");
    assert!(loads >= 10, "only {loads} vector loads in 40 programs");
    assert!(conversions >= 10, "only {conversions} vector conversions in 40 programs");
    assert!(masks >= 10, "only {masks} vector compares/selects in 40 programs");
}

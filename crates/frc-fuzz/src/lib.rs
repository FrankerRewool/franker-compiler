//! Fuzzing for FRC.
//!
//! * [`gen::generate`] produces random C programs that are free of undefined
//!   behaviour (arithmetic is unsigned or guarded, calls happen only at
//!   statement level so evaluation order never matters, every loop is
//!   bounded, every variable is initialized).
//! * [`differential`] compiles such a program with gcc (the reference) and
//!   with frcc in several configurations, runs everything and compares the
//!   output and exit status.
//!   Every configuration also compiles the program on one thread and on
//!   four ([`thread_independence`]); the optimized FIR and the objects
//!   must be identical.
//! * [`abi_differential`] links objects compiled by gcc with objects
//!   compiled by frcc (caller and callee swapped both ways) to check that
//!   structs and unions passed and returned by value follow the same ABI.
//! * [`frontend_robustness`] mutates programs and checks that the frontend
//!   never panics, whatever the input.

pub mod abi;
pub mod gen;
pub mod rng;

use frc_diagnostics::{Diagnostics, SourceMap};
use frc_driver::{compile_to_object, BackendKind, Options};
use frc_optimizer::OptLevel;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// One frcc configuration under test.
#[derive(Debug, Clone, Copy)]
pub struct Config {
    pub backend: BackendKind,
    pub opt: OptLevel,
    /// `-m avx2` (256-bit vectors).
    pub avx2: bool,
    /// `--shared-pic`: code for a shared library (symbols another module
    /// can preempt reached through the GOT). The program is linked with
    /// `-Wl,--no-relax`, so the GOT loads stay loads: the linker would
    /// otherwise turn them into `lea` in an executable.
    pub shared_pic: bool,
}

/// Can this machine run code built with `-m avx2`?
pub fn host_has_avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

impl Config {
    pub fn all() -> Vec<Config> {
        let mut v = Vec::new();
        for backend in [BackendKind::Cranelift, BackendKind::Native] {
            for opt in [OptLevel::O0, OptLevel::O2] {
                v.push(Config { backend, opt, avx2: false, shared_pic: false });
            }
        }
        v
    }

    /// Both backends at the levels in `list` (comma separated: `o0`,
    /// `o1`, `o2`, `o3`, `os`, `oz`, a level with `+avx2` (`o2+avx2`) and
    /// with `+pic` (`--shared-pic`: `o2+pic`, `o3+avx2+pic`), or
    /// `all`: every level, and `-O2`/`-O3` with AVX2 when this machine has
    /// it).
    pub fn for_levels(list: &str) -> Result<Vec<Config>, String> {
        let names: Vec<String> = if list == "all" {
            let mut v: Vec<String> = ["0", "1", "2", "3", "s", "z"].iter().map(|s| s.to_string()).collect();
            if host_has_avx2() {
                v.extend(["2+avx2".to_string(), "3+avx2".to_string()]);
            }
            v
        } else {
            list.split(',').map(|l| l.trim().trim_start_matches(['o', 'O']).to_string()).collect()
        };
        let mut levels = Vec::new();
        for n in names {
            let (rest, shared_pic) = match n.strip_suffix("+pic") {
                Some(l) => (l, true),
                None => (n.as_str(), false),
            };
            let (lvl, avx2) = match rest.strip_suffix("+avx2") {
                Some(l) => (l, true),
                None => (rest, false),
            };
            levels.push((OptLevel::parse(lvl).ok_or_else(|| format!("unknown optimization level '{n}'"))?, avx2, shared_pic));
        }
        let mut v = Vec::new();
        for backend in [BackendKind::Cranelift, BackendKind::Native] {
            for &(opt, avx2, shared_pic) in &levels {
                v.push(Config { backend, opt, avx2, shared_pic });
            }
        }
        Ok(v)
    }

    pub fn name(&self) -> String {
        let b = match self.backend {
            BackendKind::Cranelift => "cranelift",
            BackendKind::Native => "franker-native",
            BackendKind::Auto => "auto",
        };
        format!("{b}/{}{}{}", self.opt.name(), if self.avx2 { "+avx2" } else { "" }, if self.shared_pic { "+pic" } else { "" })
    }

    /// How programs of this configuration are linked.
    pub fn link_options(&self) -> frc_codegen::link::LinkOptions {
        let mut l = frc_codegen::link::LinkOptions::new();
        if self.shared_pic {
            l.extra_args.push("-Wl,--no-relax".into());
        }
        l
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutput {
    pub stdout: String,
    pub status: Option<i32>,
    pub timed_out: bool,
}

/// Outcome of one differential test.
#[derive(Debug)]
pub enum Outcome {
    Agree,
    /// The reference compiler failed (generator bug or environment issue).
    ReferenceFailed(String),
    Mismatch { config: String, expected: RunOutput, got: RunOutput },
    CompileError { config: String, message: String },
}

pub fn run_with_timeout(exe: &Path, timeout: Duration) -> std::io::Result<RunOutput> {
    let mut child = Command::new(exe).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let start = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(RunOutput { stdout: String::new(), status: None, timed_out: true });
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let out = child.wait_with_output()?;
    Ok(RunOutput { stdout: String::from_utf8_lossy(&out.stdout).into_owned(), status: out.status.code(), timed_out: false })
}

/// Compile `src` with frcc (in-process) and link it.
pub fn build_frcc(src: &Path, exe: &Path, cfg: Config, include_dir: Option<PathBuf>) -> Result<(), String> {
    let mut opts = Options { opt_level: cfg.opt, backend: cfg.backend, verify_ir: true, avx2: cfg.avx2, shared_pic: cfg.shared_pic, ..Options::default() };
    if include_dir.is_some() {
        opts.system_include_dir = include_dir;
    }
    let mut sm = SourceMap::new();
    let mut diags = Diagnostics::new();
    let (obj, _, _) = compile_to_object(src, &opts, &mut sm, &mut diags).map_err(|e| {
        let d = frc_driver::render_diagnostics(&diags, &sm, false, false, true);
        format!("{e}\n{d}")
    })?;
    let o = exe.with_extension("o");
    std::fs::write(&o, &obj.bytes).map_err(|e| e.to_string())?;
    frc_codegen::link::link_executable(std::slice::from_ref(&o), exe, &cfg.link_options()).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&o);
    Ok(())
}

/// Compile `src` twice, on one thread and on four (with every function a
/// job of its own in the optimizer and in the code generator, however
/// small the program is): the optimized FIR and the object files must be
/// identical, whatever the functions look like and whichever thread
/// worked on which function after which.
pub fn thread_independence(src: &Path, cfg: Config, include_dir: Option<PathBuf>) -> Result<(), String> {
    let compile = |threads: usize| {
        let mut opts = Options { opt_level: cfg.opt, backend: cfg.backend, verify_ir: true, avx2: cfg.avx2, shared_pic: cfg.shared_pic, threads: frc_codegen::Threads::new(threads), insts_per_thread: Some(1), ..Options::default() };
        if include_dir.is_some() {
            opts.system_include_dir.clone_from(&include_dir);
        }
        let mut sm = SourceMap::new();
        let mut diags = Diagnostics::new();
        compile_to_object(src, &opts, &mut sm, &mut diags).map_err(|e| e.to_string())
    };
    let (serial, serial_module, serial_stats) = compile(1)?;
    let (parallel, parallel_module, parallel_stats) = compile(4)?;
    if (serial_stats.optimize_threads, serial_stats.codegen_threads) != (1, 1) {
        return Err(format!("{} optimizer and {} code generation threads used with a budget of one", serial_stats.optimize_threads, serial_stats.codegen_threads));
    }
    // Code generation sees the final module; the optimizer starts before
    // inlining removed functions, so it may use more threads than that.
    let defined = serial_module.functions.iter().filter(|f| !f.is_declaration()).count().clamp(1, 4);
    if parallel_stats.codegen_threads != defined || (cfg.opt.optimizes() && !(defined..=4).contains(&parallel_stats.optimize_threads)) {
        return Err(format!("{} optimizer and {} code generation threads used with a budget of four ({defined} expected)", parallel_stats.optimize_threads, parallel_stats.codegen_threads));
    }
    if frc_ir::printer::print_module(&serial_module) != frc_ir::printer::print_module(&parallel_module) {
        return Err("the FIR optimized on four threads differs from the FIR optimized on one thread".into());
    }
    if serial.bytes != parallel.bytes {
        return Err("the object generated on four threads differs from the one generated on one thread".into());
    }
    if (serial_stats.pass_runs, &serial_stats.passes) != (parallel_stats.pass_runs, &parallel_stats.passes) {
        return Err("the pass statistics depend on the number of threads".into());
    }
    Ok(())
}

/// Compile `src` to an object file with frcc (in-process).
pub fn frcc_object(src: &Path, obj: &Path, cfg: Config, include_dir: Option<PathBuf>) -> Result<(), String> {
    let mut opts = Options { opt_level: cfg.opt, backend: cfg.backend, verify_ir: true, shared_pic: cfg.shared_pic, ..Options::default() };
    if include_dir.is_some() {
        opts.system_include_dir = include_dir;
    }
    let mut sm = SourceMap::new();
    let mut diags = Diagnostics::new();
    let (o, _, _) = compile_to_object(src, &opts, &mut sm, &mut diags).map_err(|e| {
        let d = frc_driver::render_diagnostics(&diags, &sm, false, false, true);
        format!("{e}\n{d}")
    })?;
    std::fs::write(obj, &o.bytes).map_err(|e| e.to_string())
}

fn gcc_object(src: &Path, obj: &Path) -> Result<(), String> {
    // -O2: optimized gcc code relies on the ABI's guarantees (argument
    // extension, register contents) more than -O0 code does.
    match Command::new("gcc").args(["-std=c11", "-O2", "-w", "-c", "-o"]).arg(obj).arg(src).output() {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(String::from_utf8_lossy(&o.stderr).into_owned()),
        Err(e) => Err(e.to_string()),
    }
}

/// ABI differential test: the reference is the program built entirely by
/// gcc. For every configuration, three mixed builds must behave the same:
/// frcc caller + gcc callee, gcc caller + frcc callee, and frcc for both.
/// The variadic part is always compiled by gcc.
pub fn abi_differential(prog: &abi::AbiProgram, work: &Path, configs: &[Config], include_dir: Option<PathBuf>) -> Outcome {
    let write = |name: &str, text: &str| -> Result<PathBuf, String> {
        let p = work.join(name);
        std::fs::write(&p, text).map_err(|e| e.to_string())?;
        Ok(p)
    };
    let sources = (|| Ok::<_, String>((write("abi_caller.c", &prog.caller)?, write("abi_callee.c", &prog.callee)?, write("abi_va.c", &prog.va)?)))();
    let (caller, callee, va) = match sources {
        Ok(s) => s,
        Err(e) => return Outcome::ReferenceFailed(e),
    };
    let (g_caller, g_callee, g_va) = (work.join("g_caller.o"), work.join("g_callee.o"), work.join("g_va.o"));
    for (src, obj) in [(&caller, &g_caller), (&callee, &g_callee), (&va, &g_va)] {
        if let Err(e) = gcc_object(src, obj) {
            return Outcome::ReferenceFailed(e);
        }
    }
    let link_with = |objs: &[&PathBuf], exe: &Path, opts: &frc_codegen::link::LinkOptions| -> Result<(), String> {
        let objs: Vec<PathBuf> = objs.iter().map(|p| (*p).clone()).collect();
        frc_codegen::link::link_executable(&objs, exe, opts).map(|_| ()).map_err(|e| e.to_string())
    };
    let link = |objs: &[&PathBuf], exe: &Path| link_with(objs, exe, &frc_codegen::link::LinkOptions::new());
    let reference = work.join("abi_ref");
    if let Err(e) = link(&[&g_caller, &g_callee, &g_va], &reference) {
        return Outcome::ReferenceFailed(e);
    }
    let expected = match run_with_timeout(&reference, Duration::from_secs(10)) {
        Ok(r) if !r.timed_out && r.status == Some(0) => r,
        Ok(r) => return Outcome::ReferenceFailed(format!("reference did not exit cleanly: {:?}", r.status)),
        Err(e) => return Outcome::ReferenceFailed(e.to_string()),
    };
    for cfg in configs {
        let tag = cfg.name().replace('/', "-");
        let (f_caller, f_callee, f_va) = (work.join(format!("f_caller-{tag}.o")), work.join(format!("f_callee-{tag}.o")), work.join(format!("f_va-{tag}.o")));
        for (src, obj) in [(&caller, &f_caller), (&callee, &f_callee), (&va, &f_va)] {
            if let Err(message) = frcc_object(src, obj, *cfg, include_dir.clone()) {
                return Outcome::CompileError { config: cfg.name(), message };
            }
        }
        let mixes: [(&str, [&PathBuf; 3]); 4] = [
            ("frcc caller + gcc callee", [&f_caller, &g_callee, &g_va]),
            ("gcc caller + frcc callee", [&g_caller, &f_callee, &g_va]),
            ("frcc caller + frcc callee", [&f_caller, &f_callee, &g_va]),
            ("gcc caller + frcc va_arg", [&g_caller, &g_callee, &f_va]),
        ];
        for (what, objs) in mixes {
            let config = format!("{} ({what})", cfg.name());
            let exe = work.join(format!("abi-{tag}"));
            if let Err(message) = link_with(&objs, &exe, &cfg.link_options()) {
                return Outcome::CompileError { config, message };
            }
            let got = match run_with_timeout(&exe, Duration::from_secs(10)) {
                Ok(r) => r,
                Err(e) => return Outcome::CompileError { config, message: format!("cannot run: {e}") },
            };
            if got != expected {
                return Outcome::Mismatch { config, expected, got };
            }
        }
    }
    Outcome::Agree
}

/// Differential test of one program.
pub fn differential(src_text: &str, work: &Path, configs: &[Config], include_dir: Option<PathBuf>) -> Outcome {
    let src = work.join("prog.c");
    if let Err(e) = std::fs::write(&src, src_text) {
        return Outcome::ReferenceFailed(e.to_string());
    }
    let reference = work.join("ref");
    let g = Command::new("gcc").args(["-std=c11", "-O0", "-w", "-o"]).arg(&reference).arg(&src).output();
    match g {
        Ok(o) if o.status.success() => {}
        Ok(o) => return Outcome::ReferenceFailed(String::from_utf8_lossy(&o.stderr).into_owned()),
        Err(e) => return Outcome::ReferenceFailed(e.to_string()),
    }
    let expected = match run_with_timeout(&reference, Duration::from_secs(10)) {
        Ok(r) if !r.timed_out => r,
        Ok(_) => return Outcome::ReferenceFailed("reference timed out".into()),
        Err(e) => return Outcome::ReferenceFailed(e.to_string()),
    };
    for cfg in configs {
        let exe = work.join(format!("frcc-{}", cfg.name().replace('/', "-")));
        if let Err(message) = build_frcc(&src, &exe, *cfg, include_dir.clone()) {
            return Outcome::CompileError { config: cfg.name(), message };
        }
        let got = match run_with_timeout(&exe, Duration::from_secs(10)) {
            Ok(r) => r,
            Err(e) => return Outcome::CompileError { config: cfg.name(), message: format!("cannot run: {e}") },
        };
        if got != expected {
            return Outcome::Mismatch { config: cfg.name(), expected, got };
        }
        if let Err(message) = thread_independence(&src, *cfg, include_dir.clone()) {
            return Outcome::CompileError { config: cfg.name(), message };
        }
    }
    Outcome::Agree
}

/// Mutate `text` and check that the frontend (preprocessor through IR
/// generation) does not panic. Returns the panic message, if any.
pub fn frontend_robustness(text: &str, rng: &mut rng::Rng, work: &Path) -> Option<String> {
    let mutated = mutate(text, rng);
    let src = work.join("mut.c");
    std::fs::write(&src, &mutated).ok()?;
    let opts = Options { opt_level: OptLevel::O2, verify_ir: true, ..Options::default() };
    let result = std::panic::catch_unwind(|| {
        let mut sm = SourceMap::new();
        let mut diags = Diagnostics::new();
        let _ = frc_driver::compile_to_ir(&src, &opts, &mut sm, &mut diags);
    });
    match result {
        Ok(()) => None,
        Err(p) => {
            let msg = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| (*s).to_string())).unwrap_or_else(|| "panic".into());
            let keep = work.join(format!("panic-{}.c", rng.next_u64() % 1_000_000));
            let _ = std::fs::write(&keep, &mutated);
            Some(format!("{msg} (input saved to {})", keep.display()))
        }
    }
}

fn mutate(text: &str, rng: &mut rng::Rng) -> String {
    let mut b: Vec<u8> = text.as_bytes().to_vec();
    let n = 1 + rng.below(6) as usize;
    const PIECES: [&str; 22] = ["(", ")", "{", "}", ";", ",", "*", "&", "[", "]", "0x", "1e", "'", "\"", "#define X(", "struct", "int", "->", ".", "?", ":", "\\\n"];
    for _ in 0..n {
        if b.is_empty() {
            break;
        }
        let pos = rng.below(b.len() as u64) as usize;
        match rng.below(4) {
            0 => {
                let len = (1 + rng.below(8) as usize).min(b.len() - pos);
                b.drain(pos..pos + len);
            }
            1 => {
                let p = PIECES[rng.below(PIECES.len() as u64) as usize];
                b.splice(pos..pos, p.bytes());
            }
            2 => {
                // Duplicate a slice.
                let len = (1 + rng.below(16) as usize).min(b.len() - pos);
                let s: Vec<u8> = b[pos..pos + len].to_vec();
                let at = rng.below(b.len() as u64) as usize;
                b.splice(at..at, s);
            }
            _ => b[pos] = b"(){};,*+-<>=!&|^~?:[]0123456789aZ_ \n\"'#"[rng.below(39) as usize],
        }
    }
    String::from_utf8_lossy(&b).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `--levels`: a level, with `+avx2` and `+pic`, for both backends.
    #[test]
    fn levels_with_suffixes() {
        let names = |l: &str| Config::for_levels(l).map(|v| v.iter().map(Config::name).collect::<Vec<_>>());
        assert_eq!(names("o2,o0+pic").unwrap(), ["cranelift/O2", "cranelift/O0+pic", "franker-native/O2", "franker-native/O0+pic"]);
        assert_eq!(names("o3+avx2+pic").unwrap(), ["cranelift/O3+avx2+pic", "franker-native/O3+avx2+pic"]);
        let pic = Config::for_levels("o1+pic").unwrap();
        assert!(pic.iter().all(|c| c.shared_pic && !c.avx2 && c.link_options().extra_args == ["-Wl,--no-relax"]));
        assert!(Config::for_levels("o2").unwrap().iter().all(|c| !c.shared_pic && c.link_options().extra_args.is_empty()));
        assert!(Config::for_levels("o2+pic+avx2").is_err());
    }
}

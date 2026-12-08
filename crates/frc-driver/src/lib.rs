//! Compilation pipeline used by the `frcc` binary and by tests.

/// Deterministic parallel execution (the `frc-parallel` crate).
pub use frc_parallel as parallel;
pub mod depfile;
pub mod incremental;
pub mod stats;

use frc_ast::Interner;
use frc_codegen::{Backend, CodegenOptLevel, CodegenOptions, ObjectFile, Target};
use frc_diagnostics::{Diagnostic, Diagnostics, SourceMap};
use frc_optimizer::{OptLevel, PassManager};
use stats::{CompileStats, PhaseTimer};
use std::path::{Path, PathBuf};

/// Which code generator to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackendKind {
    /// Cranelift (default).
    #[default]
    Cranelift,
    /// Franker's own x86-64 code generator (experimental).
    Native,
    /// Franker native when it supports the target and the module, otherwise
    /// Cranelift.
    Auto,
}

impl BackendKind {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "cranelift" => BackendKind::Cranelift,
            "franker-native" | "native" => BackendKind::Native,
            "auto" => BackendKind::Auto,
            _ => return None,
        })
    }
}

/// Options shared by all compilation commands.
#[derive(Debug, Clone)]
pub struct Options {
    pub opt_level: OptLevel,
    pub include_dirs: Vec<PathBuf>,
    pub system_include_dir: Option<PathBuf>,
    /// Header directories of the host system (GCC's internal headers,
    /// `/usr/include`, ...), searched after `system_include_dir`; see
    /// [`find_host_include_dirs`]. Only searched: GCC is never run to
    /// compile anything.
    pub host_include_dirs: Vec<PathBuf>,
    pub defines: Vec<(String, String)>,
    pub undefines: Vec<String>,
    pub target: Target,
    /// Run the FIR verifier after irgen and every pass.
    pub verify_ir: bool,
    pub warnings_as_errors: bool,
    pub suppress_warnings: bool,
    pub pic: bool,
    /// Position-independent code for a shared library (`--shared-pic`,
    /// gcc's `-fPIC`): with `pic`, symbols another module can preempt are
    /// referred to through the GOT (`CodegenOptions::shared_pic`).
    pub shared_pic: bool,
    /// Ask the backend for an assembly listing.
    pub want_asm: bool,
    /// Lints computed during semantic analysis.
    pub lints: frc_sema::LintOptions,
    pub backend: BackendKind,
    /// Use AVX2 (`-m avx2`): 256-bit vectors in the vectorizer and VEX
    /// instructions in franker-native. Off by default: the x86-64 baseline
    /// (SSE2) runs on every x86-64 CPU.
    pub avx2: bool,
    /// Thread budget of the build this compilation is part of. The
    /// optimizer and the backend use free threads of it to work on several
    /// functions at the same time; the output does not depend on it.
    /// Clones share the budget. Default: one thread.
    pub threads: parallel::Threads,
    /// FIR instructions of work per thread for the optimizer and the code
    /// generator; `None` is their default. Only the number of threads
    /// used depends on it. Tests and the fuzzer set `Some(1)`, so that
    /// small units are optimized and compiled on several threads too.
    pub insts_per_thread: Option<usize>,
    /// Measure every optimizer pass (`CompileStats::pass_times`).
    pub time_passes: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            opt_level: OptLevel::O0,
            include_dirs: Vec::new(),
            system_include_dir: find_include_dir(),
            host_include_dirs: find_host_include_dirs(),
            defines: Vec::new(),
            undefines: Vec::new(),
            target: Target::host(),
            verify_ir: cfg!(debug_assertions),
            warnings_as_errors: false,
            suppress_warnings: false,
            pic: true,
            shared_pic: false,
            want_asm: false,
            lints: frc_sema::LintOptions::default(),
            backend: BackendKind::default(),
            avx2: false,
            threads: parallel::Threads::default(),
            insts_per_thread: None,
            time_passes: false,
        }
    }
}

/// Locate the bundled headers: `$FRC_INCLUDE_DIR`, then relative to the
/// executable (installed and cargo layouts), then the source tree.
pub fn find_include_dir() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("FRC_INCLUDE_DIR") {
        let p = PathBuf::from(d);
        if p.is_dir() {
            return Some(p);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("../lib/include"));
            candidates.push(dir.join("../../lib/include"));
            candidates.push(dir.join("../../../lib/include"));
        }
    }
    candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lib/include"));
    candidates.into_iter().find(|p| p.join("stdio.h").is_file()).and_then(|p| std::fs::canonicalize(&p).ok().or(Some(p)))
}

/// The host's header directories, in GCC's order, to be searched after the
/// bundled headers: GCC's internal headers (`gcc -print-file-name=include`),
/// `/usr/local/include`, `/usr/include/<arch>-linux-gnu`, `/usr/include`;
/// the ones that exist. `$FRC_HOST_INCLUDE_DIRS` (a `:`-separated list,
/// empty for none) replaces the detection. Detected once per process.
pub fn find_host_include_dirs() -> Vec<PathBuf> {
    if let Some(list) = std::env::var_os("FRC_HOST_INCLUDE_DIRS") {
        return std::env::split_paths(&list).filter(|p| !p.as_os_str().is_empty() && p.is_dir()).collect();
    }
    static DETECTED: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    DETECTED
        .get_or_init(|| {
            if !cfg!(target_os = "linux") {
                return Vec::new();
            }
            let mut dirs: Vec<PathBuf> = gcc_internal_include_dir().into_iter().collect();
            dirs.push(PathBuf::from("/usr/local/include"));
            dirs.push(PathBuf::from(format!("/usr/include/{}-linux-gnu", std::env::consts::ARCH)));
            dirs.push(PathBuf::from("/usr/include"));
            dirs.retain(|d| d.is_dir());
            dirs
        })
        .clone()
}

/// GCC's directory of internal headers (`stddef.h`, `stdarg.h`, ...), the
/// one `gcc -print-file-name=include` reports; `None` without GCC. Found
/// from the installation layout (`<prefix>/lib/gcc/<triple>/<version>/include`
/// next to the `gcc` on `$PATH`) without running GCC, which would cost about
/// a millisecond per command; GCC is asked only when the layout does not
/// decide (several versions and nothing in the executable's name).
pub fn gcc_internal_include_dir() -> Option<PathBuf> {
    let gcc = std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join("gcc")).find(|p| p.is_file())?;
    let real = std::fs::canonicalize(&gcc).ok()?;
    let name = real.file_name()?.to_str()?;
    let lib_gcc = real.parent()?.parent()?.join("lib/gcc");
    let mut installed: Vec<(String, String, PathBuf)> = Vec::new();
    for triple in std::fs::read_dir(&lib_gcc).ok()?.flatten() {
        let triple_name = triple.file_name().to_string_lossy().into_owned();
        if !triple_name.starts_with(std::env::consts::ARCH) {
            continue;
        }
        for version in std::fs::read_dir(triple.path()).into_iter().flatten().flatten() {
            let include = version.path().join("include");
            if include.join("stddef.h").is_file() {
                installed.push((triple_name.clone(), version.file_name().to_string_lossy().into_owned(), include));
            }
        }
    }
    pick_gcc_include_dir(name, &installed).or_else(gcc_reported_include_dir)
}

/// The internal header directory of the GCC whose executable is named
/// `exe` (`gcc`, `gcc-13`, `x86_64-linux-gnu-gcc-13`) among the installed
/// `(triple, version, include directory)`; `None` when that is ambiguous.
fn pick_gcc_include_dir(exe: &str, installed: &[(String, String, PathBuf)]) -> Option<PathBuf> {
    let (triple, version) = match exe.rsplit_once("gcc") {
        Some((before, after)) => (before.strip_suffix('-'), after.strip_prefix('-')),
        None => (None, None),
    };
    let matching: Vec<&PathBuf> = installed
        .iter()
        .filter(|(t, v, _)| {
            triple.is_none_or(|want| t == want) && version.is_none_or(|want| v == want || v.strip_prefix(want).is_some_and(|rest| rest.starts_with('.')))
        })
        .map(|(_, _, dir)| dir)
        .collect();
    match matching.as_slice() {
        [one] => Some((*one).clone()),
        _ => None,
    }
}

/// What `gcc -print-file-name=include` prints (runs GCC); `None` without
/// GCC or when it has no such directory.
pub fn gcc_reported_include_dir() -> Option<PathBuf> {
    let out = std::process::Command::new("gcc").arg("-print-file-name=include").stderr(std::process::Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    // Without the directory GCC prints the name it was given.
    let dir = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim());
    (dir.is_absolute() && dir.is_dir()).then_some(dir)
}

/// The preprocessor's options for `opts`: `-I` directories, then the
/// bundled headers, then the host's headers.
pub fn preprocessor_options(opts: &Options) -> frc_preprocessor::Options {
    let mut pp_opts = frc_preprocessor::Options::new();
    pp_opts.include_dirs.clone_from(&opts.include_dirs);
    pp_opts.system_include_dirs.extend(opts.system_include_dir.iter().cloned());
    pp_opts.system_include_dirs.extend(opts.host_include_dirs.iter().cloned());
    pp_opts.defines.clone_from(&opts.defines);
    pp_opts.undefines.clone_from(&opts.undefines);
    pp_opts
}

/// Why a compilation did not produce output.
#[derive(Debug)]
pub enum CompileError {
    /// Source-level errors were reported in the diagnostics.
    Diagnostics,
    /// Reading the input failed.
    Io(String),
    /// An internal error (verifier failure, backend failure).
    Internal(String),
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompileError::Diagnostics => write!(f, "compilation failed due to errors"),
            CompileError::Io(m) => write!(f, "{m}"),
            CompileError::Internal(m) => write!(f, "internal compiler error: {m}"),
        }
    }
}

/// Everything produced for one translation unit up to (optimized) FIR.
#[derive(Debug)]
pub struct Frontend {
    pub module: frc_ir::Module,
    pub stats: CompileStats,
}

/// Compile one C source file to FIR (preprocess, parse, analyze, lower,
/// verify, optimize). Diagnostics go to `diags`; sources to `sm`.
pub fn compile_to_ir(path: &Path, opts: &Options, sm: &mut SourceMap, diags: &mut Diagnostics) -> Result<Frontend, CompileError> {
    let src = read_source(path)?;
    let pre = preprocess_unit(path, src, opts, sm, diags)?;
    compile_preprocessed(pre, path, opts, sm, diags)
}

/// Read a source file; it has to be UTF-8.
pub fn read_source(path: &Path) -> Result<String, CompileError> {
    let src = std::fs::read(path).map_err(|e| CompileError::Io(format!("cannot read '{}': {e}", path.display())))?;
    String::from_utf8(src).map_err(|_| CompileError::Io(format!("'{}' is not valid UTF-8", path.display())))
}

/// A translation unit after preprocessing: the first half of
/// [`compile_to_ir`], continued by [`compile_preprocessed`].
#[derive(Debug)]
pub struct Preprocessed {
    pub tokens: Vec<frc_lexer::Token>,
    /// What the tokens depended on besides the source and the options.
    pub dependencies: frc_preprocessor::Dependencies,
    pub stats: CompileStats,
    total: PhaseTimer,
}

/// Preprocess the source `src` of the file `path`.
pub fn preprocess_unit(path: &Path, src: String, opts: &Options, sm: &mut SourceMap, diags: &mut Diagnostics) -> Result<Preprocessed, CompileError> {
    let mut stats = CompileStats::new(path.display().to_string(), opts.opt_level, &opts.target);
    let total = PhaseTimer::start();
    diags.warnings_as_errors = opts.warnings_as_errors;
    stats.source_bytes = src.len();
    let file = sm.add_file(path.display().to_string(), src);

    // Preprocess (includes lexing).
    let t = PhaseTimer::start();
    let pp_opts = preprocessor_options(opts);
    let pp = frc_preprocessor::Preprocessor::new(sm, diags, &pp_opts);
    let (tokens, dependencies) = pp.preprocess_with_dependencies(file, path);
    stats.tokens = tokens.len();
    stats.times.preprocess = t.stop();
    if diags.has_errors() {
        return Err(CompileError::Diagnostics);
    }
    Ok(Preprocessed { tokens, dependencies, stats, total })
}

/// Parse, analyze, lower, verify and optimize a preprocessed unit.
pub fn compile_preprocessed(pre: Preprocessed, path: &Path, opts: &Options, sm: &mut SourceMap, diags: &mut Diagnostics) -> Result<Frontend, CompileError> {
    let Preprocessed { tokens, mut stats, total, .. } = pre;

    // Parse.
    let t = PhaseTimer::start();
    let mut interner = Interner::new();
    let tu = frc_parser::parse_translation_unit(&tokens, sm, diags, &mut interner);
    stats.times.parse = t.stop();
    stats.external_declarations = tu.decls.len();
    if diags.has_errors() {
        return Err(CompileError::Diagnostics);
    }

    // Semantic analysis.
    let t = PhaseTimer::start();
    let analysis = frc_sema::analyze_with(&tu, &mut interner, diags, opts.lints);
    stats.times.sema = t.stop();
    if diags.has_errors() {
        return Err(CompileError::Diagnostics);
    }

    // IR generation.
    let t = PhaseTimer::start();
    let module_name = path.file_name().map_or_else(|| "module".to_string(), |n| n.to_string_lossy().into_owned());
    let (mut module, ir_stats) = frc_irgen::lower(&analysis, &module_name);
    stats.times.irgen = t.stop();
    stats.functions = ir_stats.functions;
    for (span, msg) in &ir_stats.warnings {
        diags.warning(*span, msg.clone());
    }
    for (span, msg) in &ir_stats.errors {
        diags.error(*span, msg.clone());
    }
    if !ir_stats.errors.is_empty() {
        return Err(CompileError::Diagnostics);
    }
    // Inline `asm` is x86-64 assembly for the GNU assembler, spliced into
    // an ELF object (docs/COMPAT_AUDIT.md §33); not for other targets (a
    // native Windows PE/COFF object included).
    if ir_stats.asm > 0 && !(sysv_amd64(&opts.target) && opts.target.triple.binary_format == target_lexicon::BinaryFormat::Elf) {
        diags.report(frc_diagnostics::Diagnostic::error(format!("inline 'asm' is only implemented for x86-64 ELF targets, not for target '{}'", opts.target.name())).with_code("E0900"));
        return Err(CompileError::Diagnostics);
    }
    stats.blocks_before_opt = ir_stats.blocks;
    stats.instructions_before_opt = ir_stats.instructions;
    // The lowering of aggregates passed or returned by value implements
    // the x86-64 SysV ABI only. Refuse other targets instead of emitting
    // objects that silently disagree with the platform ABI.
    if ir_stats.aggregates_by_value > 0 && !sysv_amd64(&opts.target) {
        diags.report(
            frc_diagnostics::Diagnostic::error(format!(
                "passing or returning structs/unions, __int128 or complex values by value is only implemented for the x86-64 System V ABI, not for target '{}'",
                opts.target.name()
            ))
            .with_code("E0900"),
        );
        return Err(CompileError::Diagnostics);
    }
    if ir_stats.stdarg > 0 && !sysv_amd64(&opts.target) {
        diags.report(
            frc_diagnostics::Diagnostic::error(format!("'va_start'/'va_arg' are only implemented for the x86-64 System V ABI, not for target '{}'", opts.target.name()))
                .with_code("E0900"),
        );
        return Err(CompileError::Diagnostics);
    }

    if opts.verify_ir {
        let t = PhaseTimer::start();
        let errs = frc_ir_verifier::verify_module(&module);
        stats.times.verify = t.stop();
        if !errs.is_empty() {
            let msg = errs.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n");
            return Err(CompileError::Internal(format!("FIR verification failed after irgen:\n{msg}")));
        }
    }

    // Optimize.
    let t = PhaseTimer::start();
    let cfg = frc_optimizer::OptConfig { vector_bytes: if opts.avx2 { 32 } else { 16 }, rotate_all: opts.backend == BackendKind::Cranelift };
    let mut pm = PassManager::for_level_with(opts.opt_level, &cfg);
    pm.verify = opts.verify_ir;
    pm.threads = opts.threads.clone();
    pm.insts_per_thread = opts.insts_per_thread;
    pm.time_passes = opts.time_passes;
    let pass_stats = pm.run(&mut module);
    module.remove_unused_imports();
    stats.optimize_threads = pass_stats.threads;
    // A pass may appear several times in a pipeline: one entry per name,
    // in the order of first appearance, with the time of all its runs.
    for ((name, _), t) in pass_stats.per_pass.iter().zip(&pass_stats.pass_times) {
        match stats.pass_times.iter_mut().find(|(n, _)| n == name) {
            Some((_, total)) => *total += *t,
            None => stats.pass_times.push(((*name).to_string(), *t)),
        }
    }
    stats.optimize_function_times.clone_from(&pass_stats.function_times);
    stats.times.optimize = t.stop();
    stats.passes = pm.pass_names().iter().map(|s| (*s).to_string()).collect();
    stats.pass_runs = pass_stats.pass_runs;
    stats.instructions_after_opt = pass_stats.instructions_after;
    stats.blocks_after_opt = module.functions.iter().map(|f| f.layout.len()).sum();

    // Inline `asm` (G11): the templates are assembled here, so that the
    // assembler's errors and the templates frcc refuses are reported at
    // their statements (the backend reuses this run of the assembler).
    if frc_codegen::asm::has_asm(&module) {
        if let Err(errors) = frc_codegen::asm::assemble(&module) {
            for e in &errors {
                let loc = module.functions[e.function].inst_locs.get(&e.inst);
                let mut d = frc_diagnostics::Diagnostic::error(e.message.clone());
                if let Some(l) = loc {
                    d = d.with_span(frc_diagnostics::Span::new(frc_diagnostics::FileId(l.file), l.start, l.end));
                }
                if e.unsupported {
                    d = d.with_code("E0900");
                }
                diags.report(d);
            }
            return Err(CompileError::Diagnostics);
        }
    }

    stats.times.frontend_total = total.stop();
    Ok(Frontend { module, stats })
}

/// Does `target` use the x86-64 System V calling convention?
fn sysv_amd64(target: &Target) -> bool {
    use target_lexicon::{Architecture, OperatingSystem};
    target.triple.architecture == Architecture::X86_64 && !matches!(target.triple.operating_system, OperatingSystem::Windows | OperatingSystem::Uefi)
}

/// Create a backend for the target.
pub fn make_backend(kind: BackendKind, target: &Target) -> Result<Box<dyn Backend>, frc_codegen::CodegenError> {
    Ok(match kind {
        BackendKind::Native => Box::new(frc_backend_native::NativeBackend::new(target.clone())?),
        BackendKind::Cranelift | BackendKind::Auto => Box::new(frc_backend_cranelift::CraneliftBackend::new(target.clone())?),
    })
}

/// Generate an object file from FIR.
pub fn codegen(module: &frc_ir::Module, opts: &Options, stats: &mut CompileStats) -> Result<ObjectFile, CompileError> {
    let t = PhaseTimer::start();
    let cg_opts = CodegenOptions {
        opt_level: match opts.opt_level {
            OptLevel::O0 => CodegenOptLevel::None,
            OptLevel::Os | OptLevel::Oz => CodegenOptLevel::SpeedAndSize,
            _ => CodegenOptLevel::Speed,
        },
        pic: opts.pic,
        shared_pic: opts.shared_pic,
        verify: opts.verify_ir,
        want_asm: opts.want_asm,
        threads: opts.threads.clone(),
        insts_per_thread: opts.insts_per_thread,
    };
    let run = |kind: BackendKind| -> Result<(ObjectFile, frc_codegen::CodegenStats, &'static str), frc_codegen::CodegenError> {
        let mut be = make_backend(kind, &opts.target)?;
        let name = be.name();
        let (o, s) = be.compile_module(module, &cg_opts)?;
        Ok((o, s, name))
    };
    let fail = |e: frc_codegen::CodegenError| CompileError::Internal(format!("code generation failed: {e}"));
    let (obj, cg_stats, name) = match opts.backend {
        BackendKind::Auto => match run(BackendKind::Native) {
            Ok(r) => r,
            Err(e) => {
                stats.backend_fallback = Some(format!("{}franker-native: {e}", if e.unsupported { "" } else { "internal error in " }));
                stats.backend_fallback_internal = !e.unsupported;
                run(BackendKind::Cranelift).map_err(fail)?
            }
        },
        kind => run(kind).map_err(fail)?,
    };
    stats.times.codegen = t.stop();
    stats.object_bytes = cg_stats.object_bytes;
    stats.backend = name.to_string();
    stats.codegen_threads = cg_stats.threads;
    stats.codegen_function_times = cg_stats.function_times.iter().map(|(i, t)| (module.functions[*i].name.clone(), *t)).collect();
    stats.asm = cg_stats.asm;
    Ok(obj)
}

/// Compile a C file all the way to an object file.
pub fn compile_to_object(path: &Path, opts: &Options, sm: &mut SourceMap, diags: &mut Diagnostics) -> Result<(ObjectFile, frc_ir::Module, CompileStats), CompileError> {
    let fe = compile_to_ir(path, opts, sm, diags)?;
    let mut stats = fe.stats;
    let obj = codegen(&fe.module, opts, &mut stats)?;
    stats.times.total = stats.times.frontend_total + stats.times.codegen;
    Ok((obj, fe.module, stats))
}

/// Result of `frcc analyze` on one file.
#[derive(Debug, Default, Clone, Copy)]
pub struct AnalyzeSummary {
    pub functions: usize,
    pub findings: usize,
}

/// Static analysis of one file: everything the compiler checks, plus
/// unused-entity and conversion lints and the uninitialized-variable
/// analysis (promotable locals only, so address-taken variables never
/// produce false positives from unknown callee behaviour).
pub fn analyze_file(path: &Path, opts: &Options, sm: &mut SourceMap, diags: &mut Diagnostics) -> Result<AnalyzeSummary, CompileError> {
    let mut o = opts.clone();
    o.opt_level = OptLevel::O0;
    o.verify_ir = false;
    o.lints = frc_sema::LintOptions { unused: true, conversions: true };
    let before = diags.len();
    let fe = compile_to_ir(path, &o, sm, diags)?;
    let mut summary = AnalyzeSummary::default();
    for f in &fe.module.functions {
        if f.is_declaration() {
            continue;
        }
        summary.functions += 1;
        let mut copy = f.clone();
        let res = frc_optimizer::passes::mem2reg::promote(&mut copy, true);
        // One finding per variable: the strongest classification, at its
        // earliest read.
        let mut best: Vec<frc_optimizer::passes::mem2reg::UninitUse> = Vec::new();
        for u in res.uninit {
            match best.iter_mut().find(|b| b.name == u.name) {
                Some(b) => {
                    let earlier = u.loc.map(|l| l.start) < b.loc.map(|l| l.start);
                    if u.state > b.state || (u.state == b.state && earlier) {
                        *b = u;
                    }
                }
                None => best.push(u),
            }
        }
        best.sort_by_key(|u| u.loc.map(|l| (l.file, l.start)));
        for u in best {
            let name = u.name.as_deref().unwrap_or("<unnamed>");
            let span = u.loc.map(|l| frc_diagnostics::Span::new(frc_diagnostics::FileId(l.file), l.start, l.end));
            let d = match u.state {
                frc_optimizer::passes::mem2reg::InitState::Uninitialized => Diagnostic::warning(format!("variable '{name}' is used uninitialized"))
                    .with_code("W0201")
                    .with_category("confirmed")
                    .with_note(None, format!("no path from the declaration of '{name}' to this read assigns it")),
                _ => Diagnostic::warning(format!("variable '{name}' may be used uninitialized"))
                    .with_code("W0202")
                    .with_category("potential")
                    .with_note(None, format!("'{name}' is unassigned on at least one path to this read")),
            };
            diags.report(match span {
                Some(s) => d.with_span(s),
                None => d,
            });
        }
    }
    summary.findings = diags.len() - before;
    Ok(summary)
}

/// Render all diagnostics to a string (text or JSON lines).
pub fn render_diagnostics(diags: &Diagnostics, sm: &SourceMap, json: bool, color: bool, suppress_warnings: bool) -> String {
    let mut out = String::new();
    for d in diags.iter() {
        if suppress_warnings && d.severity == frc_diagnostics::Severity::Warning {
            continue;
        }
        if json {
            out.push_str(&frc_diagnostics::render_json(d, sm));
            out.push('\n');
        } else {
            out.push_str(&frc_diagnostics::render_text(d, sm, color));
        }
    }
    out
}

/// Summary line like `2 errors and 1 warning generated.`
pub fn summary_line(diags: &Diagnostics) -> Option<String> {
    let (e, w) = (diags.error_count(), diags.warning_count());
    if e == 0 && w == 0 {
        return None;
    }
    let plural = |n: usize, s: &str| if n == 1 { format!("1 {s}") } else { format!("{n} {s}s") };
    Some(match (e, w) {
        (0, w) => format!("{} generated.", plural(w, "warning")),
        (e, 0) => format!("{} generated.", plural(e, "error")),
        (e, w) => format!("{} and {} generated.", plural(e, "error"), plural(w, "warning")),
    })
}

/// Convenience for internal errors reported as diagnostics.
pub fn internal_error(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::error(msg).with_code("E9999")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gcc_include_directory_follows_the_executable_name() {
        let entry = |t: &str, v: &str| (t.to_string(), v.to_string(), PathBuf::from(format!("/usr/lib/gcc/{t}/{v}/include")));
        let debian = [entry("x86_64-linux-gnu", "13"), entry("x86_64-linux-gnu", "14")];
        let pick = |exe: &str, installed: &[(String, String, PathBuf)]| pick_gcc_include_dir(exe, installed).map(|p| p.display().to_string());
        assert_eq!(pick("x86_64-linux-gnu-gcc-13", &debian).as_deref(), Some("/usr/lib/gcc/x86_64-linux-gnu/13/include"));
        assert_eq!(pick("gcc-14", &debian).as_deref(), Some("/usr/lib/gcc/x86_64-linux-gnu/14/include"));
        // Two versions and no version in the name: GCC has to be asked.
        assert_eq!(pick("gcc", &debian), None);
        assert_eq!(pick("x86_64-linux-gnu-gcc-12", &debian), None);
        // One installation: the executable's name does not matter.
        assert_eq!(pick("gcc", &[entry("x86_64-redhat-linux", "14")]).as_deref(), Some("/usr/lib/gcc/x86_64-redhat-linux/14/include"));
        // A full version directory matches the major version in the name.
        let arch = [entry("x86_64-pc-linux-gnu", "14.2.1"), entry("x86_64-pc-linux-gnu", "13.3.0")];
        assert_eq!(pick("gcc-14", &arch).as_deref(), Some("/usr/lib/gcc/x86_64-pc-linux-gnu/14.2.1/include"));
        assert_eq!(pick("gcc-1", &arch), None);
        assert_eq!(pick("gcc", &[]), None);
    }

    /// Without running GCC, the same directory GCC reports.
    #[test]
    fn the_gcc_include_directory_is_the_one_gcc_reports() {
        let Some(reported) = gcc_reported_include_dir() else {
            return; // no GCC here
        };
        let found = gcc_internal_include_dir().expect("GCC is installed");
        assert_eq!(std::fs::canonicalize(found).unwrap(), std::fs::canonicalize(reported).unwrap());
    }
}

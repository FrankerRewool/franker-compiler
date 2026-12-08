//! `frcc` — the Franker Compiler driver.
//!
//! Exit codes: 0 success, 1 compilation errors, 2 usage error, 3 internal
//! or I/O error, 4 link error.

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use frc_codegen::link::{self, LinkOptions};
use frc_codegen::Target;
use frc_diagnostics::{Diagnostics, SourceMap};
use frc_driver::{compile_to_ir, compile_to_object, render_diagnostics, summary_line, CompileError, Options};
use frc_optimizer::OptLevel;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const EXIT_OK: u8 = 0;
const EXIT_COMPILE: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_INTERNAL: u8 = 3;
const EXIT_LINK: u8 = 4;

#[derive(Parser, Debug)]
#[command(name = "frcc", version, about = "Franker Compiler (FRC): an independent C compiler", long_about = None, disable_help_subcommand = true)]
struct Cli {
    #[command(flatten)]
    global: GlobalArgs,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args, Debug, Clone)]
struct GlobalArgs {
    /// Machine-readable JSON output (diagnostics as JSON lines, stats as JSON).
    #[arg(long, global = true)]
    json: bool,
    /// Colored output.
    #[arg(long, global = true, value_enum, default_value_t = ColorMode::Auto)]
    color: ColorMode,
    /// Print progress and the commands that are run.
    #[arg(short, long, global = true)]
    verbose: bool,
    /// Suppress non-error output.
    #[arg(short, long, global = true)]
    quiet: bool,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Text,
    Json,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
enum ColorMode {
    Auto,
    Always,
    Never,
}

/// Options accepted by every compiling command.
#[derive(Args, Debug, Clone)]
struct CompileArgs {
    /// Optimization level: 0, 1, 2, 3, s, z.
    #[arg(short = 'O', value_name = "LEVEL", default_value = "0")]
    opt: String,
    /// Add a directory to the include search path.
    #[arg(short = 'I', value_name = "DIR")]
    include: Vec<PathBuf>,
    /// Define a macro: NAME or NAME=VALUE.
    #[arg(short = 'D', value_name = "NAME[=VALUE]")]
    define: Vec<String>,
    /// Undefine a macro.
    #[arg(short = 'U', value_name = "NAME")]
    undefine: Vec<String>,
    /// Target triple (default: host). Code generation only; linking
    /// non-host targets needs --linker.
    #[arg(long, value_name = "TRIPLE")]
    target: Option<String>,
    /// Treat warnings as errors.
    #[arg(long = "warnings-as-errors", short = 'W', visible_alias = "Werror")]
    werror: bool,
    /// Suppress all warnings.
    #[arg(short = 'w')]
    no_warnings: bool,
    /// Verify FIR after IR generation and after every optimization pass.
    #[arg(long, visible_alias = "verify")]
    verify_ir: bool,
    /// Code generator: cranelift (default), franker-native (experimental,
    /// x86-64 ELF only) or auto (franker-native with fallback to cranelift).
    #[arg(long, value_name = "NAME", default_value = "cranelift")]
    backend: String,
    /// Prefer compilation speed: same as --backend cranelift.
    #[arg(long)]
    fast: bool,
    /// Generate position-dependent code (default is PIC/PIE).
    #[arg(long)]
    no_pic: bool,
    /// Position-independent code for a shared library (gcc's -fPIC): the
    /// unit's symbols another module can preempt (global, default
    /// visibility) are referred to through the GOT. Without it the code is
    /// for an executable (PIE), which `-shared` may reject.
    #[arg(long, conflicts_with = "no_pic")]
    shared_pic: bool,
    /// Instruction-set extension: avx2 (256-bit vectors; the program then
    /// needs a CPU with AVX2) or sse2 (the default, every x86-64 CPU).
    #[arg(short = 'm', value_name = "FEATURE")]
    machine: Vec<String>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Compile C sources and link an executable (or objects with -c).
    Build {
        /// Input C source files.
        #[arg(required = true, value_name = "FILE")]
        inputs: Vec<PathBuf>,
        /// Output path (default: a.out, or <input>.o with -c).
        #[arg(short, long, value_name = "PATH")]
        output: Option<PathBuf>,
        /// Compile only; do not link.
        #[arg(short = 'c')]
        compile_only: bool,
        /// Number of threads (default: CPUs). Translation units are
        /// compiled in parallel; threads not needed for units optimize and
        /// generate the code of several functions of a unit at the same
        /// time. Output and diagnostics do not depend on this number.
        #[arg(short = 'j', long, value_name = "N", value_parser = parse_jobs)]
        jobs: Option<usize>,
        /// Link against a library (passed as -l to the linker).
        #[arg(short = 'l', value_name = "LIB")]
        libs: Vec<String>,
        /// Add a library search directory.
        #[arg(short = 'L', value_name = "DIR")]
        lib_dirs: Vec<PathBuf>,
        /// Link statically.
        #[arg(long)]
        r#static: bool,
        /// Linker driver to use (default: $CC or cc).
        #[arg(long, value_name = "PROGRAM")]
        linker: Option<String>,
        /// Extra arguments passed to the linker verbatim.
        #[arg(long = "link-arg", value_name = "ARG")]
        link_args: Vec<String>,
        /// Print measured compilation statistics.
        #[arg(long)]
        stats: bool,
        /// Reuse objects from the object cache and store new ones there
        /// (see `frcc cache`). The output is the same as without.
        #[arg(long)]
        incremental: bool,
        /// Cache directory (default: $FRCC_CACHE_DIR, else
        /// $XDG_CACHE_HOME/frcc, else ~/.cache/frcc).
        #[arg(long, value_name = "DIR")]
        cache_dir: Option<PathBuf>,
        /// Also write the make dependencies of the unit to PATH (gcc's
        /// `-MD -MF PATH`): the object depends on its source and on every
        /// file an `#include` read. Needs -c and one input; written only
        /// when the unit compiles.
        #[arg(long, value_name = "PATH")]
        dep_file: Option<PathBuf>,
        /// Target of the dependency rule, used as given (default: the
        /// object file). Repeatable.
        #[arg(long, value_name = "NAME", requires = "dep_file")]
        dep_target: Vec<String>,
        /// Leave the system headers out of the dependencies (gcc's -MMD).
        #[arg(long, requires = "dep_file")]
        dep_no_system: bool,
        /// Add an empty rule for every header (gcc's -MP), so that make
        /// does not stop when a header is deleted.
        #[arg(long, requires = "dep_file")]
        dep_phony: bool,
        #[command(flatten)]
        compile: CompileArgs,
    },
    /// Print the Franker IR (after optimization) of a source file.
    EmitIr {
        #[arg(value_name = "FILE")]
        input: PathBuf,
        /// Output file (default: stdout).
        #[arg(short, long, value_name = "PATH")]
        output: Option<PathBuf>,
        /// Number of threads that optimize functions (default: CPUs). The
        /// output does not depend on this number.
        #[arg(short = 'j', long, value_name = "N", value_parser = parse_jobs)]
        jobs: Option<usize>,
        #[command(flatten)]
        compile: CompileArgs,
    },
    /// Print the generated machine-code listing (Cranelift VCode: the final
    /// machine instructions with registers allocated, before encoding).
    EmitAsm {
        #[arg(value_name = "FILE")]
        input: PathBuf,
        #[arg(short, long, value_name = "PATH")]
        output: Option<PathBuf>,
        /// Number of threads that optimize functions and generate their
        /// code (default: CPUs). The output does not depend on this number.
        #[arg(short = 'j', long, value_name = "N", value_parser = parse_jobs)]
        jobs: Option<usize>,
        #[command(flatten)]
        compile: CompileArgs,
    },
    /// Compile a source file to a native object file.
    EmitObject {
        #[arg(value_name = "FILE")]
        input: PathBuf,
        /// Output file (default: <input>.o).
        #[arg(short, long, value_name = "PATH")]
        output: Option<PathBuf>,
        /// Number of threads that optimize functions and generate their
        /// code (default: CPUs). The output does not depend on this number.
        #[arg(short = 'j', long, value_name = "N", value_parser = parse_jobs)]
        jobs: Option<usize>,
        #[command(flatten)]
        compile: CompileArgs,
    },
    /// Parse a textual FIR file, run passes on it, verify and print the result.
    Fir {
        #[arg(value_name = "FILE.fir", required_unless_present = "list_passes")]
        input: Option<PathBuf>,
        /// Passes to run, in order (comma-separated). See --list-passes.
        #[arg(long, value_name = "LIST", value_delimiter = ',')]
        passes: Vec<String>,
        /// Run the standard pipeline of an optimization level instead.
        #[arg(short = 'O', value_name = "LEVEL")]
        opt: Option<String>,
        /// Print the available pass names and exit.
        #[arg(long)]
        list_passes: bool,
        #[arg(short, long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Static analysis: compiler errors and warnings plus unused variables,
    /// parameters and static functions, variables set but never read,
    /// uninitialized reads (confirmed vs potential) and value-changing
    /// implicit conversions.
    Analyze {
        #[arg(required = true, value_name = "FILE")]
        inputs: Vec<PathBuf>,
        /// Output format.
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
        #[command(flatten)]
        compile: CompileArgs,
    },
    /// Run only the preprocessor and print the token stream as text (no
    /// line markers).
    Preprocess {
        #[arg(value_name = "FILE")]
        input: PathBuf,
        #[arg(short, long, value_name = "PATH")]
        output: Option<PathBuf>,
        /// Print the macros defined at the end of the file instead, one
        /// `#define` line each (gcc's `-dM -E`).
        #[arg(long)]
        dump_macros: bool,
        #[command(flatten)]
        compile: CompileArgs,
    },
    /// Compile a source file and print measured statistics (no output file).
    Stats {
        #[arg(value_name = "FILE")]
        input: PathBuf,
        /// Number of threads that optimize functions and generate their
        /// code (default: CPUs). The output does not depend on this number.
        #[arg(short = 'j', long, value_name = "N", value_parser = parse_jobs)]
        jobs: Option<usize>,
        #[command(flatten)]
        compile: CompileArgs,
    },
    /// Profile the compilation of one file: every phase (best, median and
    /// worst of several runs in one process), every optimizer pass, the
    /// functions that take longest to optimize and to compile, peak memory.
    /// No output file. (Allocation counts: benchmarks/tools/allocprof.py.)
    Profile {
        #[arg(value_name = "FILE")]
        input: PathBuf,
        /// Number of compilations.
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..=1000))]
        runs: u32,
        /// Number of slowest functions to list.
        #[arg(long, default_value_t = 10)]
        top: usize,
        /// Number of threads (default: 1, so that the times add up to the
        /// work done; the threads used are reported).
        #[arg(short = 'j', long, value_name = "N", value_parser = parse_jobs)]
        jobs: Option<usize>,
        #[command(flatten)]
        compile: CompileArgs,
    },
    /// Benchmark compile time, memory, binary size and run time of C programs,
    /// optionally comparing with gcc/clang. Prints Markdown (or --json).
    Bench {
        /// C programs to benchmark (default: the bundled benchmarks/programs).
        #[arg(value_name = "FILE")]
        inputs: Vec<PathBuf>,
        /// Comma-separated compilers to compare against (gcc, clang).
        #[arg(long, value_name = "LIST", value_delimiter = ',')]
        compare: Vec<String>,
        /// Optimization flags to benchmark, comma-separated.
        #[arg(long, value_name = "LIST", value_delimiter = ',', default_value = "-O0,-O2")]
        opt: Vec<String>,
        /// Repetitions per measurement.
        #[arg(long, default_value_t = 5)]
        runs: usize,
        /// Write the JSON report to this path (in addition to stdout output).
        #[arg(long, value_name = "PATH")]
        save: Option<PathBuf>,
        /// frcc backends to benchmark, comma-separated.
        #[arg(long, value_name = "LIST", value_delimiter = ',', default_value = "cranelift,franker-native")]
        backends: Vec<String>,
    },
    /// Show version, target, backend and configuration.
    Info,
    /// Check that the toolchain can compile and link on this machine.
    Doctor,
    /// Generate shell completion scripts.
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Inspect or maintain the object cache of `frcc build --incremental`.
    Cache {
        #[command(subcommand)]
        action: CacheAction,
        /// Cache directory (default: $FRCC_CACHE_DIR, else
        /// $XDG_CACHE_HOME/frcc, else ~/.cache/frcc).
        #[arg(long, value_name = "DIR", global = true)]
        cache_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
enum CacheAction {
    /// Size of the cache and its hit and miss counters.
    Stats,
    /// Remove cached objects: everything, or with --max-size the least
    /// recently used objects until the rest fits.
    Clean {
        /// Keep at most this many bytes of objects (suffixes K, M, G).
        #[arg(long, value_name = "SIZE", value_parser = parse_size)]
        max_size: Option<u64>,
    },
    /// Check every file of the cache; damaged files are removed.
    Verify,
}

fn parse_size(s: &str) -> Result<u64, String> {
    let (digits, factor) = match s.chars().last() {
        Some('K' | 'k') => (&s[..s.len() - 1], 1u64 << 10),
        Some('M' | 'm') => (&s[..s.len() - 1], 1 << 20),
        Some('G' | 'g') => (&s[..s.len() - 1], 1 << 30),
        _ => (s, 1),
    };
    digits.parse::<u64>().map_err(|e| e.to_string())?.checked_mul(factor).ok_or_else(|| "size too large".to_string())
}

fn parse_jobs(s: &str) -> Result<usize, String> {
    match s.parse::<usize>() {
        Ok(0) => Err("the number of jobs must be at least 1".to_string()),
        Ok(n) => Ok(n),
        Err(e) => Err(e.to_string()),
    }
}

fn main() -> ExitCode {
    // The whole driver runs on a thread with the compiler's stack size, so
    // every command accepts the same nesting depth as a `build` worker.
    let code = match frc_driver::parallel::run_on_compiler_stack(run) {
        Ok(Ok(code)) => code,
        Ok(Err(_)) => {
            // The panic hook has already printed the message and location.
            eprintln!("error: internal compiler error (this is a bug in frcc; please report it)");
            EXIT_INTERNAL
        }
        Err(e) => {
            eprintln!("error: cannot start the compiler thread: {e}");
            EXIT_INTERNAL
        }
    };
    ExitCode::from(code)
}

fn run() -> u8 {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            // clap prints help/version itself; usage errors exit with 2.
            let code = if e.use_stderr() { EXIT_USAGE } else { EXIT_OK };
            let _ = e.print();
            return code;
        }
    };
    let color = match cli.global.color {
        ColorMode::Always => true,
        ColorMode::Never => false,
        ColorMode::Auto => std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
    };
    let ctx = Ctx { global: cli.global.clone(), color };
    match cli.command {
        Command::Build { inputs, output, compile_only, jobs, libs, lib_dirs, r#static, linker, link_args, stats, incremental, cache_dir, dep_file, dep_target, dep_no_system, dep_phony, compile } => {
            let cache = BuildCache { enabled: incremental, dir: cache_dir };
            let deps = dep_file.map(|path| (path, frc_driver::depfile::DepRule { targets: dep_target, system_headers: !dep_no_system, phony: dep_phony }));
            cmd_build(&ctx, &inputs, output, compile_only, jobs, BuildLink { libs, lib_dirs, static_link: r#static, linker, link_args }, stats, &cache, deps, &compile)
        }
        Command::EmitIr { input, output, jobs, compile } => cmd_emit_ir(&ctx, &input, output, jobs, &compile),
        Command::EmitAsm { input, output, jobs, compile } => cmd_emit_asm(&ctx, &input, output, jobs, &compile),
        Command::EmitObject { input, output, jobs, compile } => cmd_emit_object(&ctx, &input, output, jobs, &compile),
        Command::Preprocess { input, output, dump_macros, compile } => cmd_preprocess(&ctx, &input, output, dump_macros, &compile),
        Command::Analyze { inputs, format, compile } => {
            let mut g = ctx.global.clone();
            g.json |= format == Format::Json;
            let actx = Ctx { global: g, color: ctx.color && format == Format::Text };
            cmd_analyze(&actx, &inputs, &compile)
        }
        Command::Fir { input, passes, opt, list_passes, output } => cmd_fir(&ctx, input.as_deref(), &passes, opt.as_deref(), list_passes, output),
        Command::Stats { input, jobs, compile } => cmd_stats(&ctx, &input, jobs, &compile),
        Command::Profile { input, runs, top, jobs, compile } => cmd_profile(&ctx, &input, runs as usize, top, jobs, &compile),
        Command::Bench { inputs, compare, opt, runs, save, backends } => cmd_bench(&ctx, &inputs, &compare, &opt, runs, save.as_deref(), &backends),
        Command::Info => cmd_info(&ctx),
        Command::Doctor => cmd_doctor(&ctx),
        Command::Completions { shell } => {
            let mut cmd = Cli::command();
            clap_complete::generate(shell, &mut cmd, "frcc", &mut std::io::stdout());
            EXIT_OK
        }
        Command::Cache { action, cache_dir } => cmd_cache(&ctx, &action, cache_dir),
    }
}

/// `--incremental` and `--cache-dir` of `frcc build`.
struct BuildCache {
    enabled: bool,
    dir: Option<PathBuf>,
}

fn cache_root(ctx: &Ctx, dir: Option<PathBuf>) -> Result<PathBuf, u8> {
    dir.or_else(frc_driver::incremental::Cache::default_root).ok_or_else(|| {
        ctx.err("no cache directory: pass --cache-dir or set FRCC_CACHE_DIR (or HOME)");
        EXIT_USAGE
    })
}

fn cmd_cache(ctx: &Ctx, action: &CacheAction, dir: Option<PathBuf>) -> u8 {
    let root = match cache_root(ctx, dir) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let cache = match frc_driver::incremental::Cache::open(&root) {
        Ok(c) => c,
        Err(e) => {
            ctx.err(&format!("cannot use the cache directory '{}': {e}", root.display()));
            return EXIT_INTERNAL;
        }
    };
    match action {
        CacheAction::Stats => {
            let st = cache.stats();
            let c = st.counters;
            let hits = c.direct_hits + c.preprocessed_hits;
            let lookups = hits + c.misses;
            if ctx.global.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "directory": root.display().to_string(),
                        "objects": st.entries, "object_bytes": st.entry_bytes,
                        "manifests": st.manifests, "manifest_bytes": st.manifest_bytes,
                        "temporary_files": st.temporary_files,
                        "direct_hits": c.direct_hits, "preprocessed_hits": c.preprocessed_hits,
                        "misses": c.misses, "stored": c.stored, "uncacheable": c.uncacheable, "corrupt": c.corrupt,
                    }))
                    .expect("json")
                );
            } else {
                println!("Cache directory     : {}", root.display());
                println!("Objects             : {} ({} bytes)", st.entries, st.entry_bytes);
                println!("Manifests           : {} ({} bytes)", st.manifests, st.manifest_bytes);
                println!("Temporary files     : {}", st.temporary_files);
                println!("Hits                : {hits} ({} direct, {} after preprocessing)", c.direct_hits, c.preprocessed_hits);
                println!("Misses              : {}", c.misses);
                if lookups > 0 {
                    println!("Hit rate            : {:.1} %", hits as f64 * 100.0 / lookups as f64);
                }
                println!("Objects stored      : {}", c.stored);
                println!("Not cacheable       : {} (use __DATE__/__TIME__ or changed while compiled)", c.uncacheable);
                println!("Damaged files found : {}", c.corrupt);
            }
            EXIT_OK
        }
        CacheAction::Clean { max_size } => {
            let r = cache.clean(*max_size);
            if ctx.global.json {
                println!("{}", serde_json::json!({"removed_files": r.removed_files, "removed_bytes": r.removed_bytes, "kept_files": r.kept_files, "kept_bytes": r.kept_bytes}));
            } else {
                println!("Removed {} file(s), {} bytes; kept {} object(s), {} bytes", r.removed_files, r.removed_bytes, r.kept_files, r.kept_bytes);
            }
            EXIT_OK
        }
        CacheAction::Verify => {
            let r = cache.verify();
            if ctx.global.json {
                let removed: Vec<String> = r.removed.iter().map(|p| p.display().to_string()).collect();
                println!("{}", serde_json::json!({"objects_ok": r.entries_ok, "manifests_ok": r.manifests_ok, "removed": removed, "stale_temporary_files": r.stale_temporary_files}));
            } else {
                println!("Objects ok          : {}", r.entries_ok);
                println!("Manifests ok        : {}", r.manifests_ok);
                for p in &r.removed {
                    println!("removed damaged file: {}", p.display());
                }
                println!("Stale temporary files removed: {}", r.stale_temporary_files);
            }
            // Damage is repaired (removed), but it is reported.
            if r.removed.is_empty() {
                EXIT_OK
            } else {
                EXIT_COMPILE
            }
        }
    }
}

struct Ctx {
    global: GlobalArgs,
    color: bool,
}

impl Ctx {
    fn err(&self, msg: &str) {
        if self.global.json {
            eprintln!("{}", serde_json::json!({"severity": "error", "message": msg}));
        } else if self.color {
            eprintln!("\x1b[1;31merror\x1b[0m: {msg}");
        } else {
            eprintln!("error: {msg}");
        }
    }

    fn note(&self, msg: &str) {
        if !self.global.quiet && !self.global.json {
            eprintln!("{msg}");
        }
    }

    fn verbose(&self, msg: &str) {
        if self.global.verbose && !self.global.quiet {
            eprintln!("frcc: {msg}");
        }
    }
}

fn parse_define(d: &str) -> (String, String) {
    match d.split_once('=') {
        Some((n, v)) => (n.to_string(), v.to_string()),
        None => (d.to_string(), "1".to_string()),
    }
}

fn options_from(ctx: &Ctx, c: &CompileArgs) -> Result<Options, u8> {
    let Some(opt_level) = OptLevel::parse(&c.opt) else {
        ctx.err(&format!("invalid optimization level '-O{}' (expected 0, 1, 2, 3, s or z)", c.opt));
        return Err(EXIT_USAGE);
    };
    let target = match &c.target {
        Some(t) => match Target::parse(t) {
            Ok(t) => t,
            Err(e) => {
                ctx.err(&e);
                return Err(EXIT_USAGE);
            }
        },
        None => Target::host(),
    };
    let mut opts = Options { opt_level, target, ..Options::default() };
    opts.include_dirs.clone_from(&c.include);
    opts.defines = c.define.iter().map(|d| parse_define(d)).collect();
    opts.undefines.clone_from(&c.undefine);
    opts.verify_ir = opts.verify_ir || c.verify_ir;
    opts.warnings_as_errors = c.werror;
    opts.suppress_warnings = c.no_warnings;
    opts.pic = !c.no_pic;
    opts.shared_pic = c.shared_pic;
    opts.backend = match frc_driver::BackendKind::parse(&c.backend) {
        Some(b) => b,
        None => {
            ctx.err(&format!("unknown backend '{}' (expected cranelift, franker-native or auto)", c.backend));
            return Err(EXIT_USAGE);
        }
    };
    if c.fast {
        opts.backend = frc_driver::BackendKind::Cranelift;
    }
    for m in &c.machine {
        match m.as_str() {
            "avx2" => opts.avx2 = true,
            "sse2" | "no-avx2" => opts.avx2 = false,
            _ => {
                ctx.err(&format!("unknown instruction-set extension '-m {m}' (expected avx2 or sse2)"));
                return Err(EXIT_USAGE);
            }
        }
    }
    if opts.avx2 && !opts.target.name().starts_with("x86_64") {
        ctx.err("-m avx2 needs an x86-64 target");
        return Err(EXIT_USAGE);
    }
    // The host's headers belong to the host target only.
    if opts.target != Target::host() {
        opts.host_include_dirs.clear();
    }
    if opts.system_include_dir.is_none() {
        ctx.note("warning: bundled include directory not found; set FRC_INCLUDE_DIR (see `frcc doctor`)");
    }
    Ok(opts)
}

/// The thread budget of a command: `-j N`, or one thread per CPU.
fn thread_budget(jobs: Option<usize>) -> frc_driver::parallel::Threads {
    frc_driver::parallel::Threads::new(jobs.unwrap_or_else(frc_driver::parallel::default_jobs))
}

/// Print diagnostics for one translation unit.
fn flush_diags(ctx: &Ctx, diags: &Diagnostics, sm: &SourceMap, opts: &Options) {
    let text = render_diagnostics(diags, sm, ctx.global.json, ctx.color, opts.suppress_warnings);
    if !text.is_empty() {
        eprint!("{text}");
    }
    if !ctx.global.json && !ctx.global.quiet {
        if let Some(s) = summary_line(diags) {
            if !(opts.suppress_warnings && diags.error_count() == 0) {
                eprintln!("{s}");
            }
        }
    }
}

fn report_compile_error(ctx: &Ctx, e: &CompileError) -> u8 {
    match e {
        CompileError::Diagnostics => EXIT_COMPILE,
        CompileError::Io(m) => {
            ctx.err(m);
            EXIT_INTERNAL
        }
        CompileError::Internal(m) => {
            ctx.err(m);
            EXIT_INTERNAL
        }
    }
}

fn write_output(ctx: &Ctx, output: Option<&Path>, bytes: &[u8]) -> u8 {
    match output {
        Some(p) => match std::fs::write(p, bytes) {
            Ok(()) => EXIT_OK,
            Err(e) => {
                ctx.err(&format!("cannot write '{}': {e}", p.display()));
                EXIT_INTERNAL
            }
        },
        None => {
            let mut out = std::io::stdout().lock();
            if out.write_all(bytes).and_then(|()| out.flush()).is_err() {
                return EXIT_INTERNAL;
            }
            EXIT_OK
        }
    }
}

struct BuildLink {
    libs: Vec<String>,
    lib_dirs: Vec<PathBuf>,
    static_link: bool,
    linker: Option<String>,
    link_args: Vec<String>,
}

/// Removes the directory with its content when dropped.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn cmd_build(ctx: &Ctx, inputs: &[PathBuf], output: Option<PathBuf>, compile_only: bool, jobs: Option<usize>, link: BuildLink, want_stats: bool, cache: &BuildCache, deps: Option<(PathBuf, frc_driver::depfile::DepRule)>, c: &CompileArgs) -> u8 {
    let mut opts = match options_from(ctx, c) {
        Ok(o) => o,
        Err(code) => return code,
    };
    if deps.is_some() && !(compile_only && inputs.len() == 1) {
        ctx.err("--dep-file needs -c and one input file");
        return EXIT_USAGE;
    }
    // One budget for both levels: units take what they need, the code
    // generation of a unit uses what is free (never more than `-j` threads
    // in total).
    let threads = thread_budget(jobs);
    opts.threads = threads.clone();
    if compile_only && inputs.len() > 1 && output.is_some() {
        ctx.err("cannot specify -o with -c and multiple input files");
        return EXIT_USAGE;
    }
    for i in inputs {
        if !i.is_file() {
            ctx.err(&format!("no such file: '{}'", i.display()));
            return EXIT_INTERNAL;
        }
    }
    // Object paths for -c. Two units must not write the same file: which
    // one survived would depend on nothing the user can see.
    let object_paths: Vec<PathBuf> = match (&output, compile_only) {
        (Some(o), true) => vec![o.clone()],
        (None, true) => inputs.iter().map(|i| i.with_extension("o")).collect(),
        (_, false) => Vec::new(),
    };
    if object_paths.len() > 1 {
        // Compare resolved paths: `a.c` and `./a.c` are the same file.
        let resolved: Vec<PathBuf> = inputs.iter().map(|i| i.canonicalize().unwrap_or_else(|_| i.clone()).with_extension("o")).collect();
        for (n, p) in resolved.iter().enumerate() {
            if let Some(first) = resolved[..n].iter().position(|q| q == p) {
                ctx.err(&format!("'{}' and '{}' would both be compiled to '{}'", inputs[first].display(), inputs[n].display(), object_paths[n].display()));
                return EXIT_USAGE;
            }
        }
    }
    let jobs = threads.limit().clamp(1, inputs.len().max(1));
    ctx.verbose(&format!("compiling {} file(s) with {} job(s), target {}", inputs.len(), jobs, opts.target.name()));
    ctx.verbose(&format!("thread budget: {} (units first, free threads optimize and generate function code)", threads.limit()));
    let build_start = std::time::Instant::now();

    // Compile all translation units in parallel. Every unit is compiled,
    // also after another one failed, and results come back in input
    // order: what is printed below does not depend on `jobs`.
    let object_cache = if cache.enabled {
        let root = match cache_root(ctx, cache.dir.clone()) {
            Ok(r) => r,
            Err(code) => return code,
        };
        match frc_driver::incremental::ObjectCache::open(&root, &opts.target) {
            Ok(c) => {
                ctx.verbose(&format!("object cache: {}", root.display()));
                Some(c)
            }
            Err(e) => {
                // The cache is an optimization: without it the build is
                // the same, only slower. Said once, not silently.
                if !ctx.global.quiet {
                    if ctx.global.json {
                        eprintln!("{}", serde_json::json!({"severity": "warning", "message": format!("{e}; compiling without the object cache")}));
                    } else {
                        eprintln!("frcc: warning: {e}; compiling without the object cache");
                    }
                }
                None
            }
        }
    } else {
        None
    };
    let render = frc_driver::incremental::Render { json: ctx.global.json, color: ctx.color, verbose: ctx.global.verbose };
    let results = match threads.run_workers(inputs.len(), |i| frc_driver::incremental::compile_unit(&inputs[i], &opts, render, object_cache.as_ref())) {
        Ok(r) => r,
        Err(e) => {
            ctx.err(&format!("cannot start a compiler thread: {e}"));
            return EXIT_INTERNAL;
        }
    };

    let mut code = EXIT_OK;
    let mut objects: Vec<(usize, Vec<u8>, frc_driver::stats::CompileStats)> = Vec::new();
    let mut counters = frc_driver::incremental::Counters::default();
    for (index, r) in results.into_iter().enumerate() {
        let r = match r {
            Ok((r, c)) => {
                counters.add(&c);
                r
            }
            Err(panic) => {
                ctx.err(&format!("internal compiler error while compiling '{}': {panic}", inputs[index].display()));
                ctx.note("note: this is a bug in frcc; please report it");
                code = code.max(EXIT_INTERNAL);
                continue;
            }
        };
        if !r.diag_text.is_empty() {
            eprint!("{}", r.diag_text);
        }
        if !ctx.global.json && !ctx.global.quiet {
            if let Some(s) = r.summary {
                eprintln!("{s}");
            }
        }
        if !r.notes.is_empty() {
            eprint!("{}", r.notes);
        }
        match r.object {
            Ok((bytes, st)) => objects.push((index, bytes, st)),
            Err(e) => code = code.max(report_compile_error(ctx, &e)),
        }
    }
    if let Some(oc) = &object_cache {
        oc.cache().record(&counters);
        ctx.verbose(&format!(
            "object cache: {} direct hit(s), {} after preprocessing, {} miss(es), {} stored",
            counters.direct_hits, counters.preprocessed_hits, counters.misses, counters.stored
        ));
    }
    // All or nothing: no object is written and nothing is linked unless
    // every unit compiled.
    if code != EXIT_OK {
        return code;
    }

    if compile_only {
        for ((_, bytes, _), path) in objects.iter().zip(&object_paths) {
            let rc = write_output(ctx, Some(path), bytes);
            if rc != EXIT_OK {
                return rc;
            }
            ctx.verbose(&format!("wrote {}", path.display()));
        }
        if let Some((dep_path, mut rule)) = deps {
            if rule.targets.is_empty() {
                rule.targets.push(object_paths[0].display().to_string());
            }
            let text = match frc_driver::depfile::dependency_rule(&inputs[0], &opts, &rule) {
                Ok(t) => t,
                Err(e) => return report_compile_error(ctx, &e),
            };
            let rc = write_output(ctx, Some(&dep_path), text.as_bytes());
            if rc != EXIT_OK {
                return rc;
            }
            ctx.verbose(&format!("wrote {}", dep_path.display()));
        }
        if want_stats {
            print_stats(ctx, &mut objects, None, build_start.elapsed(), jobs, threads.limit());
        }
        return EXIT_OK;
    }

    // Link.
    let out_path = output.unwrap_or_else(|| PathBuf::from("a.out"));
    let tmp_dir = TempDir(std::env::temp_dir().join(format!("frcc-{}", std::process::id())));
    if let Err(e) = std::fs::create_dir_all(&tmp_dir.0) {
        ctx.err(&format!("cannot create temporary directory '{}': {e}", tmp_dir.0.display()));
        return EXIT_INTERNAL;
    }
    let mut obj_paths = Vec::new();
    for (i, bytes, _) in &objects {
        let stem = inputs[*i].file_stem().map_or_else(|| format!("tu{i}"), |s| s.to_string_lossy().into_owned());
        let p = tmp_dir.0.join(format!("{i}-{stem}.o"));
        if let Err(e) = std::fs::write(&p, bytes) {
            ctx.err(&format!("cannot write '{}': {e}", p.display()));
            return EXIT_INTERNAL;
        }
        obj_paths.push(p);
    }
    let mut lopts = LinkOptions::new();
    lopts.libs = link.libs;
    lopts.lib_dirs = link.lib_dirs;
    lopts.static_link = link.static_link;
    lopts.linker = link.linker;
    lopts.extra_args = link.link_args;
    if !opts.target.is_host() && lopts.linker.is_none() && std::env::var_os("CC").is_none() {
        ctx.err(&format!("linking for non-host target '{}' requires --linker (or $CC) pointing at a cross linker; use -c to produce an object file instead", opts.target.name()));
        return EXIT_USAGE;
    }
    let link_result = link::link_executable(&obj_paths, &out_path, &lopts);
    drop(tmp_dir);
    match link_result {
        Ok(ls) => {
            ctx.verbose(&format!("linked with: {}", ls.command));
            if want_stats {
                print_stats(ctx, &mut objects, Some(ls.elapsed), build_start.elapsed(), jobs, threads.limit());
            }
            EXIT_OK
        }
        Err(e) => {
            ctx.err(&e.to_string());
            ctx.verbose(&format!("link command was: {}", e.command));
            EXIT_LINK
        }
    }
}

fn print_stats(ctx: &Ctx, objects: &mut [(usize, Vec<u8>, frc_driver::stats::CompileStats)], link_time: Option<std::time::Duration>, wall: std::time::Duration, jobs: usize, threads: usize) {
    for (_, _, st) in objects.iter_mut() {
        if let Some(l) = link_time {
            st.times.link = l;
            st.times.total += l;
        }
        st.finish();
    }
    if ctx.global.json {
        let all: Vec<&frc_driver::stats::CompileStats> = objects.iter().map(|(_, _, s)| s).collect();
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({"units": all, "wall_ms": wall.as_secs_f64() * 1000.0, "jobs": jobs, "threads": threads})).expect("json"));
    } else {
        for (_, _, st) in objects.iter() {
            print!("{}", st.to_text());
        }
        println!("Build wall time             : {:>9.3} ms", wall.as_secs_f64() * 1000.0);
        println!("Parallel jobs               : {jobs:>9}");
        println!("Thread budget               : {threads:>9}");
    }
}

fn cmd_emit_ir(ctx: &Ctx, input: &Path, output: Option<PathBuf>, jobs: Option<usize>, c: &CompileArgs) -> u8 {
    let mut opts = match options_from(ctx, c) {
        Ok(o) => o,
        Err(code) => return code,
    };
    opts.threads = thread_budget(jobs);
    let mut sm = SourceMap::new();
    let mut diags = Diagnostics::new();
    let r = compile_to_ir(input, &opts, &mut sm, &mut diags);
    flush_diags(ctx, &diags, &sm, &opts);
    match r {
        Ok(fe) => write_output(ctx, output.as_deref(), frc_ir::printer::print_module(&fe.module).as_bytes()),
        Err(e) => report_compile_error(ctx, &e),
    }
}

fn cmd_emit_asm(ctx: &Ctx, input: &Path, output: Option<PathBuf>, jobs: Option<usize>, c: &CompileArgs) -> u8 {
    let mut opts = match options_from(ctx, c) {
        Ok(o) => o,
        Err(code) => return code,
    };
    opts.threads = thread_budget(jobs);
    opts.want_asm = true;
    let mut sm = SourceMap::new();
    let mut diags = Diagnostics::new();
    let r = compile_to_object(input, &opts, &mut sm, &mut diags);
    flush_diags(ctx, &diags, &sm, &opts);
    match r {
        Ok((_, _, st)) => {
            let asm = st.asm.unwrap_or_default();
            let header = format!("; frcc machine-code listing for {} (target {}, backend {}, {})\n", input.display(), opts.target.name(), st.backend, opts.opt_level.name());
            write_output(ctx, output.as_deref(), format!("{header}{asm}").as_bytes())
        }
        Err(e) => report_compile_error(ctx, &e),
    }
}

fn cmd_emit_object(ctx: &Ctx, input: &Path, output: Option<PathBuf>, jobs: Option<usize>, c: &CompileArgs) -> u8 {
    let mut opts = match options_from(ctx, c) {
        Ok(o) => o,
        Err(code) => return code,
    };
    opts.threads = thread_budget(jobs);
    let mut sm = SourceMap::new();
    let mut diags = Diagnostics::new();
    let r = compile_to_object(input, &opts, &mut sm, &mut diags);
    flush_diags(ctx, &diags, &sm, &opts);
    match r {
        Ok((obj, _, _)) => {
            let out = output.unwrap_or_else(|| input.with_extension("o"));
            write_output(ctx, Some(&out), &obj.bytes)
        }
        Err(e) => report_compile_error(ctx, &e),
    }
}

fn cmd_analyze(ctx: &Ctx, inputs: &[PathBuf], c: &CompileArgs) -> u8 {
    let opts = match options_from(ctx, c) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let mut code = EXIT_OK;
    let mut total = frc_driver::AnalyzeSummary::default();
    let (mut errors, mut warnings) = (0usize, 0usize);
    for input in inputs {
        let mut sm = SourceMap::new();
        let mut diags = Diagnostics::new();
        diags.warnings_as_errors = opts.warnings_as_errors;
        let r = frc_driver::analyze_file(input, &opts, &mut sm, &mut diags);
        let text = render_diagnostics(&diags, &sm, ctx.global.json, ctx.color, opts.suppress_warnings);
        if !text.is_empty() {
            // Findings are the command's output: stdout.
            print!("{text}");
        }
        errors += diags.iter().filter(|d| d.severity == frc_diagnostics::Severity::Error).count();
        warnings += diags.warning_count();
        match r {
            Ok(s) => {
                total.functions += s.functions;
                total.findings += s.findings;
                if diags.has_errors() {
                    code = code.max(EXIT_COMPILE);
                }
            }
            Err(e) => code = code.max(report_compile_error(ctx, &e)),
        }
    }
    if !ctx.global.json && !ctx.global.quiet {
        eprintln!("analyzed {} file(s), {} function(s): {} error(s), {} warning(s)", inputs.len(), total.functions, errors, warnings);
    }
    code
}

fn cmd_fir(ctx: &Ctx, input: Option<&Path>, passes: &[String], opt: Option<&str>, list_passes: bool, output: Option<PathBuf>) -> u8 {
    if list_passes {
        for p in frc_optimizer::pass_names() {
            println!("{p}");
        }
        return EXIT_OK;
    }
    let Some(input) = input else {
        ctx.err("no input file");
        return EXIT_USAGE;
    };
    let text = match std::fs::read_to_string(input) {
        Ok(t) => t,
        Err(e) => {
            ctx.err(&format!("cannot read '{}': {e}", input.display()));
            return EXIT_INTERNAL;
        }
    };
    let mut module = match frc_ir::parser::parse_module(&text) {
        Ok(m) => m,
        Err(e) => {
            ctx.err(&format!("{}:{}: {}", input.display(), e.line, e.message));
            return EXIT_COMPILE;
        }
    };
    let errs = frc_ir_verifier::verify_module(&module);
    if !errs.is_empty() {
        for e in &errs {
            ctx.err(&format!("{}: {e}", input.display()));
        }
        return EXIT_COMPILE;
    }
    let mut pm = match (opt, passes.is_empty()) {
        (Some(_), false) => {
            ctx.err("use either -O or --passes, not both");
            return EXIT_USAGE;
        }
        (Some(level), true) => match OptLevel::parse(level) {
            Some(l) => frc_optimizer::PassManager::for_level(l),
            None => {
                ctx.err(&format!("invalid optimization level '-O{level}'"));
                return EXIT_USAGE;
            }
        },
        (None, _) => {
            let names: Vec<&str> = passes.iter().map(String::as_str).collect();
            match frc_optimizer::PassManager::from_names(&names) {
                Ok(pm) => pm,
                Err(e) => {
                    ctx.err(&e);
                    return EXIT_USAGE;
                }
            }
        }
    };
    pm.verify = true;
    let stats = pm.run(&mut module);
    ctx.verbose(&format!("{} pass runs, {} -> {} instructions", stats.pass_runs, stats.instructions_before, stats.instructions_after));
    write_output(ctx, output.as_deref(), frc_ir::printer::print_module(&module).as_bytes())
}

fn cmd_preprocess(ctx: &Ctx, input: &Path, output: Option<PathBuf>, dump_macros: bool, c: &CompileArgs) -> u8 {
    let opts = match options_from(ctx, c) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let src = match std::fs::read_to_string(input) {
        Ok(s) => s,
        Err(e) => {
            ctx.err(&format!("cannot read '{}': {e}", input.display()));
            return EXIT_INTERNAL;
        }
    };
    let mut sm = SourceMap::new();
    let mut diags = Diagnostics::new();
    diags.warnings_as_errors = opts.warnings_as_errors;
    let file = sm.add_file(input.display().to_string(), src);
    let pp_opts = frc_driver::preprocessor_options(&opts);
    let pp = frc_preprocessor::Preprocessor::new(&mut sm, &mut diags, &pp_opts);
    let text = if dump_macros {
        pp.preprocess_macro_definitions(file, input)
    } else {
        let toks = pp.preprocess(file, input);
        let mut text = frc_preprocessor::tokens_to_string(&sm, &toks);
        text.push('\n');
        text
    };
    flush_diags(ctx, &diags, &sm, &opts);
    if diags.has_errors() {
        return EXIT_COMPILE;
    }
    write_output(ctx, output.as_deref(), text.as_bytes())
}

fn cmd_stats(ctx: &Ctx, input: &Path, jobs: Option<usize>, c: &CompileArgs) -> u8 {
    let mut opts = match options_from(ctx, c) {
        Ok(o) => o,
        Err(code) => return code,
    };
    opts.threads = thread_budget(jobs);
    let mut sm = SourceMap::new();
    let mut diags = Diagnostics::new();
    let r = compile_to_object(input, &opts, &mut sm, &mut diags);
    flush_diags(ctx, &diags, &sm, &opts);
    match r {
        Ok((_, _, mut st)) => {
            st.finish();
            if ctx.global.json {
                println!("{}", st.to_json());
            } else {
                print!("{}", st.to_text());
            }
            EXIT_OK
        }
        Err(e) => report_compile_error(ctx, &e),
    }
}

fn cmd_profile(ctx: &Ctx, input: &Path, runs: usize, top: usize, jobs: Option<usize>, c: &CompileArgs) -> u8 {
    use std::collections::HashMap;
    use std::time::Duration;
    let mut opts = match options_from(ctx, c) {
        Ok(o) => o,
        Err(code) => return code,
    };
    opts.threads = frc_driver::parallel::Threads::new(jobs.unwrap_or(1));
    opts.time_passes = true;
    let mut all: Vec<frc_driver::stats::CompileStats> = Vec::with_capacity(runs);
    for run in 0..runs {
        let mut sm = SourceMap::new();
        let mut diags = Diagnostics::new();
        let r = compile_to_object(input, &opts, &mut sm, &mut diags);
        if run == 0 {
            flush_diags(ctx, &diags, &sm, &opts);
        }
        match r {
            Ok((_, _, st)) => all.push(st),
            Err(e) => return report_compile_error(ctx, &e),
        }
    }
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    // (min, median, max) of one quantity over the runs.
    let spread = |f: &dyn Fn(&frc_driver::stats::CompileStats) -> Duration| {
        let mut v: Vec<f64> = all.iter().map(|s| ms(f(s))).collect();
        v.sort_by(f64::total_cmp);
        (v[0], v[v.len() / 2], v[v.len() - 1])
    };
    let phases: Vec<(&str, (f64, f64, f64))> = vec![
        ("preprocess", spread(&|s| s.times.preprocess)),
        ("parse", spread(&|s| s.times.parse)),
        ("sema", spread(&|s| s.times.sema)),
        ("irgen", spread(&|s| s.times.irgen)),
        ("verify", spread(&|s| s.times.verify)),
        ("optimize", spread(&|s| s.times.optimize)),
        ("codegen", spread(&|s| s.times.codegen)),
        ("total", spread(&|s| s.times.total)),
    ];
    // Per pass and per function: the best run of each (least noise).
    let best_of = |get: &dyn Fn(&frc_driver::stats::CompileStats) -> &Vec<(String, Duration)>| {
        let mut order: Vec<String> = Vec::new();
        let mut best: HashMap<String, Duration> = HashMap::new();
        for st in &all {
            for (name, t) in get(st) {
                let e = best.entry(name.clone()).or_insert_with(|| {
                    order.push(name.clone());
                    *t
                });
                *e = (*e).min(*t);
            }
        }
        order.into_iter().map(|n| {
            let t = best[&n];
            (n, ms(t))
        }).collect::<Vec<(String, f64)>>()
    };
    let passes = best_of(&|s| &s.pass_times);
    let slowest = |mut v: Vec<(String, f64)>| {
        v.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v.truncate(top);
        v
    };
    let opt_fns = slowest(best_of(&|s| &s.optimize_function_times));
    let cg_fns = slowest(best_of(&|s| &s.codegen_function_times));
    let last = all.last().expect("at least one run");
    let rss = frc_driver::stats::peak_rss_kb();
    if ctx.global.json {
        let phase_json: serde_json::Map<String, serde_json::Value> = phases.iter().map(|(n, (a, b, c))| ((*n).to_string(), serde_json::json!({"min_ms": a, "median_ms": b, "max_ms": c}))).collect();
        let list = |v: &[(String, f64)]| v.iter().map(|(n, t)| serde_json::json!({"name": n, "ms": t})).collect::<Vec<_>>();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "input": input.display().to_string(), "runs": runs, "opt_level": last.opt_level, "backend": last.backend,
                "functions": last.functions, "instructions_after_opt": last.instructions_after_opt,
                "optimize_threads": last.optimize_threads, "codegen_threads": last.codegen_threads,
                "phases": phase_json, "passes": list(&passes),
                "slowest_to_optimize": list(&opt_fns), "slowest_to_compile": list(&cg_fns),
                "peak_rss_kb": rss,
            }))
            .expect("json")
        );
        return EXIT_OK;
    }
    println!("Profile of {} ({} run(s), {}, backend {}, {} function(s), {} FIR instructions after optimization)", input.display(), runs, last.opt_level, last.backend, last.functions, last.instructions_after_opt);
    println!("Threads: optimizer {}, code generation {}", last.optimize_threads, last.codegen_threads);
    println!();
    println!("{:<14} {:>10} {:>10} {:>10}", "phase", "min ms", "median ms", "max ms");
    for (name, (a, b, c)) in &phases {
        println!("{name:<14} {a:>10.3} {b:>10.3} {c:>10.3}");
    }
    if !passes.is_empty() {
        let total: f64 = passes.iter().map(|p| p.1).sum();
        println!();
        println!("{:<14} {:>10} {:>7}   (best run; summed over functions and threads)", "pass", "ms", "%");
        for (n, t) in &passes {
            println!("{n:<14} {t:>10.3} {:>6.1}%", if total > 0.0 { t * 100.0 / total } else { 0.0 });
        }
    }
    for (title, v) in [("slowest to optimize", &opt_fns), ("slowest to compile (code generation)", &cg_fns)] {
        if v.is_empty() {
            continue;
        }
        println!();
        println!("{title}:");
        for (n, t) in v {
            println!("  {t:>10.3} ms  {n}");
        }
    }
    if let Some(kb) = rss {
        println!();
        println!("Peak RSS: {kb} KiB");
    }
    EXIT_OK
}

fn cmd_bench(ctx: &Ctx, inputs: &[PathBuf], compare: &[String], opts: &[String], runs: usize, save: Option<&Path>, backends: &[String]) -> u8 {
    for b in backends {
        if frc_driver::BackendKind::parse(b).is_none() {
            ctx.err(&format!("unknown backend '{b}'"));
            return EXIT_USAGE;
        }
    }
    let backends: Vec<&str> = backends.iter().map(String::as_str).collect();
    let programs: Vec<PathBuf> = if inputs.is_empty() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks/programs");
        match std::fs::read_dir(&dir) {
            Ok(rd) => {
                let mut v: Vec<PathBuf> = rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "c")).collect();
                v.sort();
                v
            }
            Err(e) => {
                ctx.err(&format!("no inputs given and bundled benchmarks not found at {}: {e}", dir.display()));
                return EXIT_USAGE;
            }
        }
    } else {
        inputs.to_vec()
    };
    for p in &programs {
        if !p.is_file() {
            ctx.err(&format!("no such file: '{}'", p.display()));
            return EXIT_INTERNAL;
        }
    }
    let Ok(frcc) = std::env::current_exe() else {
        ctx.err("cannot determine the path of frcc");
        return EXIT_INTERNAL;
    };
    let work = std::env::temp_dir().join(format!("frcc-bench-{}", std::process::id()));
    if let Err(e) = std::fs::create_dir_all(&work) {
        ctx.err(&format!("cannot create '{}': {e}", work.display()));
        return EXIT_INTERNAL;
    }
    let compare: Vec<&str> = compare.iter().map(String::as_str).collect();
    let opts: Vec<&str> = opts.iter().map(String::as_str).collect();
    ctx.verbose(&format!("benchmarking {} program(s), {} run(s) each", programs.len(), runs));
    let report = frc_bench::run_suite(&frcc, &backends, &programs, &opts, &compare, runs.max(1), &work);
    let _ = std::fs::remove_dir_all(&work);
    let json = serde_json::to_string_pretty(&report).expect("json");
    if let Some(p) = save {
        if let Err(e) = std::fs::write(p, &json) {
            ctx.err(&format!("cannot write '{}': {e}", p.display()));
            return EXIT_INTERNAL;
        }
    }
    if ctx.global.json {
        println!("{json}");
    } else {
        print!("{}", frc_bench::markdown(&report));
    }
    if report.measurements.iter().all(|m| m.ok) {
        EXIT_OK
    } else {
        EXIT_INTERNAL
    }
}

fn cmd_info(ctx: &Ctx) -> u8 {
    let include = frc_driver::find_include_dir();
    let host = Target::host();
    if ctx.global.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "name": "Franker Compiler",
                "version": env!("CARGO_PKG_VERSION"),
                "host_target": host.name(),
                "backends": ["cranelift", "franker-native (experimental)"],
                "default_backend": "cranelift",
                "include_dir": include.as_ref().map(|p| p.display().to_string()),
                "languages": ["C11 (subset, see docs/C_SUBSET.md)"],
                "optimization_levels": ["O0", "O1", "O2", "O3", "Os", "Oz"],
                "linker": link::linker_program(&LinkOptions::new()),
            }))
            .expect("json")
        );
    } else {
        println!("Franker Compiler (frcc) {}", env!("CARGO_PKG_VERSION"));
        println!("  host target      : {}", host.name());
        println!("  backends         : cranelift (default), franker-native (experimental, x86-64 ELF), auto");
        println!("  include dir      : {}", include.as_ref().map_or_else(|| "<not found>".to_string(), |p| p.display().to_string()));
        println!("  linker driver    : {}", link::linker_program(&LinkOptions::new()));
        println!("  languages        : C11 subset (docs/C_SUBSET.md)");
        println!("  opt levels       : O0 O1 O2 O3 Os Oz");
    }
    EXIT_OK
}

fn cmd_doctor(ctx: &Ctx) -> u8 {
    let mut ok = true;
    let mut report: Vec<(&str, bool, String)> = Vec::new();
    // Backend for host.
    match frc_backend_cranelift::CraneliftBackend::host() {
        Ok(_) => report.push(("backend", true, format!("cranelift supports host target {}", Target::host().name()))),
        Err(e) => {
            ok = false;
            report.push(("backend", false, e.to_string()));
        }
    }
    // Headers.
    match frc_driver::find_include_dir() {
        Some(p) => report.push(("headers", true, format!("bundled headers at {}", p.display()))),
        None => {
            ok = false;
            report.push(("headers", false, "bundled include directory not found; set FRC_INCLUDE_DIR to <repo>/lib/include".to_string()));
        }
    }
    // The host's headers: searched after the bundled ones; informational
    // (FRC does not need them).
    let host = frc_driver::find_host_include_dirs();
    let gcc = frc_driver::gcc_internal_include_dir();
    let detail = if host.is_empty() {
        "none found; only the bundled headers are searched".to_string()
    } else {
        let list: Vec<String> = host.iter().map(|d| d.display().to_string()).collect();
        format!("searched after the bundled headers: {}", list.join(", "))
    };
    report.push(("sys headers", true, detail));
    // Found without running GCC; checked against what GCC says.
    let (gcc_ok, gcc_detail) = match (gcc, frc_driver::gcc_reported_include_dir()) {
        (None, None) => (true, "gcc not found (gcc -print-file-name=include)".to_string()),
        (Some(d), Some(r)) if std::fs::canonicalize(&d).ok() == std::fs::canonicalize(&r).ok() => (true, format!("GCC internal headers at {}", d.display())),
        (d, r) => (
            false,
            format!(
                "detected {}, but gcc -print-file-name=include says {}",
                d.map_or_else(|| "nothing".to_string(), |d| d.display().to_string()),
                r.map_or_else(|| "nothing".to_string(), |r| r.display().to_string())
            ),
        ),
    };
    ok &= gcc_ok;
    report.push(("gcc headers", gcc_ok, gcc_detail));
    // Linker.
    match link::linker_available(&LinkOptions::new()) {
        Some(v) => report.push(("linker", true, v)),
        None => {
            ok = false;
            report.push(("linker", false, format!("linker driver '{}' not found; install gcc or clang, or set $CC", link::linker_program(&LinkOptions::new()))));
        }
    }
    // End-to-end smoke test: compile, link and run a tiny program.
    if ok {
        let dir = std::env::temp_dir().join(format!("frcc-doctor-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("doctor.c");
        let exe = dir.join("doctor");
        let _ = std::fs::write(&src, "#include <stdio.h>\nint main(void) { printf(\"%d\\n\", 6 * 7); return 3; }\n");
        let mut sm = SourceMap::new();
        let mut diags = Diagnostics::new();
        let opts = Options::default();
        let result = compile_to_object(&src, &opts, &mut sm, &mut diags).map_err(|e| e.to_string()).and_then(|(obj, _, _)| {
            let o = dir.join("doctor.o");
            std::fs::write(&o, &obj.bytes).map_err(|e| e.to_string())?;
            link::link_executable(&[o], &exe, &LinkOptions::new()).map_err(|e| e.to_string())?;
            let out = std::process::Command::new(&exe).output().map_err(|e| e.to_string())?;
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if stdout == "42" && out.status.code() == Some(3) {
                Ok(())
            } else {
                Err(format!("unexpected program behaviour: stdout={stdout:?} status={:?}", out.status.code()))
            }
        });
        let _ = std::fs::remove_dir_all(&dir);
        match result {
            Ok(()) => report.push(("smoke test", true, "compiled, linked and ran a hello-world program".to_string())),
            Err(e) => {
                ok = false;
                report.push(("smoke test", false, e));
            }
        }
    }
    if ctx.global.json {
        let items: Vec<_> = report.iter().map(|(k, ok, m)| serde_json::json!({"check": k, "ok": ok, "detail": m})).collect();
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({"ok": ok, "checks": items})).expect("json"));
    } else {
        for (k, good, m) in &report {
            let mark = if *good { "ok  " } else { "FAIL" };
            println!("[{mark}] {k:<11} {m}");
        }
        println!("{}", if ok { "frcc is ready." } else { "frcc has problems; see above." });
    }
    if ok {
        EXIT_OK
    } else {
        EXIT_INTERNAL
    }
}

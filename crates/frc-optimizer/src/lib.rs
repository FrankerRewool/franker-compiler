//! Optimization framework for FIR.
//!
//! Passes implement [`FunctionPass`]. A [`PassManager`] runs a pipeline
//! selected by [`OptLevel`] over every defined function, optionally running
//! the verifier after every pass.
//!
//! Function passes are independent per function, so the pass manager runs
//! the pipeline for several functions at the same time when its thread
//! budget ([`PassManager::threads`]) allows. The optimized module and the
//! statistics are the same for every number of threads.

pub mod analysis;
pub mod passes;

use frc_ir::{Function, Module};
pub use frc_parallel::Threads;
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

/// The pass manager uses one more thread per this many FIR instructions
/// in the defined functions of a module (the same grain as code
/// generation, `frc_codegen::MIN_INSTS_PER_THREAD`).
pub const MIN_INSTS_PER_THREAD: usize = 1500;

/// Optimization level as selected on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OptLevel {
    #[default]
    O0,
    O1,
    O2,
    O3,
    Os,
    Oz,
}

impl OptLevel {
    pub fn parse(s: &str) -> Option<OptLevel> {
        Some(match s {
            "0" | "O0" => OptLevel::O0,
            "1" | "O1" => OptLevel::O1,
            "2" | "O2" => OptLevel::O2,
            "3" | "O3" => OptLevel::O3,
            "s" | "Os" => OptLevel::Os,
            "z" | "Oz" => OptLevel::Oz,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            OptLevel::O0 => "O0",
            OptLevel::O1 => "O1",
            OptLevel::O2 => "O2",
            OptLevel::O3 => "O3",
            OptLevel::Os => "Os",
            OptLevel::Oz => "Oz",
        }
    }

    pub fn optimizes(self) -> bool {
        self != OptLevel::O0
    }

    pub fn prefers_size(self) -> bool {
        matches!(self, OptLevel::Os | OptLevel::Oz)
    }
}

/// A transformation over one function. Returns `true` if it changed anything.
///
/// Passes run for several functions at the same time, so a pass must be
/// `Sync` and its result may depend only on the function it is given and
/// on what the module says *about* other functions and globals (names,
/// signatures, linkage, global definitions). **The bodies of other
/// functions are not available**: while the pass manager runs, every
/// defined function of `m` is a body-less stand-in with the right name,
/// signature and linkage. A transformation that needs other bodies (an
/// inliner, interprocedural analysis) is not a `FunctionPass`.
pub trait FunctionPass: Send + Sync {
    fn name(&self) -> &'static str;
    fn run(&self, f: &mut Function, m: &Module) -> bool;

    /// Does a change by this pass give the scalar cleanup new work? A pass
    /// that only moves instructions (LICM) does not, so it does not make a
    /// function run the cleanup that follows it again.
    fn needs_cleanup(&self) -> bool {
        true
    }
}

/// A transformation of the whole module (inlining, interprocedural
/// propagation, removal of unused functions). Runs on one thread, between
/// groups of function passes.
pub trait ModulePass: Send + Sync {
    fn name(&self) -> &'static str;
    fn run(&self, m: &mut Module, level: OptLevel) -> ModuleChange;
}

/// What a module pass changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleChange {
    pub changed: bool,
    /// Functions whose bodies changed (by name): the following cleanup
    /// passes run on them.
    pub functions: Vec<String>,
}

/// Names of all available passes (function and module passes).
pub fn pass_names() -> Vec<&'static str> {
    vec![
        "simplify-cfg",
        "mem2reg",
        "sroa",
        "instcombine",
        "const-fold",
        "sccp",
        "dead-params",
        "cse",
        "dse",
        "dce",
        "licm",
        "rotate",
        "rotate-all",
        "builtins",
        "select-form",
        "promote",
        "vectorize",
        "iv-widen",
        "unroll-partial",
        "strength-reduce",
        "unroll",
        "inline",
        "ipcp",
        "globaldce",
    ]
}

/// Instantiate a function pass by name.
pub fn pass_by_name(name: &str) -> Option<Box<dyn FunctionPass>> {
    Some(match name {
        "simplify-cfg" => Box::new(passes::SimplifyCfg),
        "mem2reg" => Box::new(passes::Mem2Reg),
        "sroa" => Box::new(passes::Sroa),
        "instcombine" => Box::new(passes::InstCombine),
        "const-fold" => Box::new(passes::ConstantFold),
        "sccp" => Box::new(passes::Sccp),
        "dead-params" => Box::new(passes::DeadParams),
        "cse" => Box::new(passes::Cse),
        "dse" => Box::new(passes::Dse),
        "dce" => Box::new(passes::Dce),
        "licm" => Box::new(passes::Licm),
        "rotate" => Box::new(passes::Rotate::default()),
        "rotate-all" => Box::new(passes::Rotate { all: true }),
        "builtins" => Box::new(passes::Builtins),
        "select-form" => Box::new(passes::SelectForm),
        "promote" => Box::new(passes::Promote),
        "vectorize" => Box::new(passes::Vectorize::default()),
        "vectorize-avx" => Box::new(passes::Vectorize { vector_bytes: 32 }),
        "iv-widen" => Box::new(passes::WidenIv),
        "unroll-partial" => Box::new(passes::UnrollPartial),
        "strength-reduce" => Box::new(passes::StrengthReduce),
        "unroll" => Box::new(passes::Unroll::new(passes::UnrollLimits::for_level(OptLevel::O2))),
        _ => return None,
    })
}

/// Instantiate a module pass by name.
pub fn module_pass_by_name(name: &str) -> Option<Box<dyn ModulePass>> {
    Some(match name {
        "inline" => Box::new(passes::Inline),
        "ipcp" => Box::new(passes::Ipcp),
        "globaldce" => Box::new(passes::GlobalDce),
        _ => return None,
    })
}

/// Statistics of one pass-manager run.
#[derive(Debug, Default, Clone)]
pub struct PassStats {
    /// `(pass name, number of functions changed)` for every pass of the
    /// pipeline in order (a pass that appears twice has two entries; a
    /// module pass counts 1 when it changed the module).
    pub per_pass: Vec<(&'static str, usize)>,
    pub pass_runs: usize,
    /// Defined functions before the run.
    pub functions: usize,
    pub elapsed: std::time::Duration,
    pub instructions_before: usize,
    pub instructions_after: usize,
    /// Most threads that ran function passes at the same time (1 = the
    /// calling thread only).
    pub threads: usize,
    /// Time spent in function passes on each function that is still
    /// defined after the run: `(name, duration)`, in module order.
    pub function_times: Vec<(String, std::time::Duration)>,
    /// With [`PassManager::time_passes`]: time per pass of the pipeline
    /// (same order as `per_pass`), summed over all functions and threads.
    pub pass_times: Vec<std::time::Duration>,
}

/// One step of a pipeline.
enum Step {
    /// Function passes, run in order on every function (or, with
    /// `only_dirty`, on the functions that changed since they were last
    /// cleaned up, see [`PassManager::run`]), repeated up to `iterations`
    /// times while they change it.
    Functions { passes: Vec<Box<dyn FunctionPass>>, iterations: usize, only_dirty: bool },
    Module(Box<dyn ModulePass>),
}

pub struct PassManager {
    steps: Vec<Step>,
    /// Optimization level the module passes tune for.
    pub level: OptLevel,
    /// Run the verifier after each pass and panic on failure (debug aid).
    pub verify: bool,
    /// Repeat each group of function passes up to this many times while it
    /// keeps changing (groups created by [`add`](Self::add)).
    pub max_iterations: usize,
    /// Thread budget for optimizing several functions at the same time.
    /// The default is one thread. The result does not depend on it.
    pub threads: Threads,
    /// FIR instructions of work that justify one more thread; `None` is
    /// [`MIN_INSTS_PER_THREAD`]. Tests and the fuzzer set `Some(1)`.
    pub insts_per_thread: Option<usize>,
    /// Measure the time of every pass run ([`PassStats::pass_times`]);
    /// costs a clock read per pass run.
    pub time_passes: bool,
}

impl Default for PassManager {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for PassManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PassManager").field("passes", &self.pass_names()).field("verify", &self.verify).finish()
    }
}

/// Is the pass named in `$FRCC_DISABLE_PASSES` (comma separated)? A
/// debugging aid: leaving passes out of the standard pipelines finds the
/// pass responsible for a wrong result without rebuilding the compiler.
pub(crate) fn disabled(name: &str) -> bool {
    std::env::var("FRCC_DISABLE_PASSES").is_ok_and(|v| v.split(',').any(|p| p.trim() == name))
}

/// What the target offers the optimizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptConfig {
    /// Bytes of the vectors the vectorizer makes: 16 (SSE2, the x86-64
    /// baseline) or 32 (AVX2, `-m avx2`).
    pub vector_bytes: u64,
    /// Rotate every loop (`passes::Rotate::all`): for code generators that
    /// do not lay loops out rotated themselves (Cranelift; franker-native
    /// does it in its block layout, where rotated FIR costs edge moves).
    pub rotate_all: bool,
}

impl Default for OptConfig {
    fn default() -> Self {
        Self { vector_bytes: 16, rotate_all: false }
    }
}

/// Size limits of the transformations that make code bigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrowthLimits {
    /// Inline a callee of at most this many FIR instructions.
    pub inline_insts: usize,
    /// Fully unroll loops of at most this many iterations…
    pub unroll_trips: u64,
    /// …whose unrolled body has at most this many instructions.
    pub unroll_insts: usize,
}

impl GrowthLimits {
    pub fn for_level(level: OptLevel) -> Self {
        match level {
            OptLevel::O0 => Self { inline_insts: 0, unroll_trips: 0, unroll_insts: 0 },
            OptLevel::O1 => Self { inline_insts: 12, unroll_trips: 0, unroll_insts: 0 },
            OptLevel::O2 => Self { inline_insts: 40, unroll_trips: 16, unroll_insts: 160 },
            OptLevel::O3 => Self { inline_insts: 100, unroll_trips: 64, unroll_insts: 600 },
            // Size: inline only callees about as small as a call with its
            // argument set-up, unroll only loops of at most two short
            // iterations (the loop control that disappears pays for the
            // copy). Measured on `compile_large`: smaller limits (3
            // instructions, one iteration) made -Oz 8 % bigger than -Os,
            // so -Oz uses the -Os limits.
            OptLevel::Os | OptLevel::Oz => Self { inline_insts: 8, unroll_trips: 2, unroll_insts: 16 },
        }
    }
}

impl PassManager {
    pub fn new() -> Self {
        Self { steps: Vec::new(), level: OptLevel::O2, verify: false, max_iterations: 1, threads: Threads::default(), insts_per_thread: None, time_passes: false }
    }

    /// Append a function pass to the current group of function passes.
    pub fn add(&mut self, p: impl FunctionPass + 'static) -> &mut Self {
        self.add_boxed(Box::new(p));
        self
    }

    fn add_boxed(&mut self, p: Box<dyn FunctionPass>) {
        if disabled(p.name()) {
            return;
        }
        match self.steps.last_mut() {
            Some(Step::Functions { passes, .. }) => passes.push(p),
            _ => self.steps.push(Step::Functions { passes: vec![p], iterations: 0, only_dirty: false }),
        }
    }

    /// Append a module pass; function passes added after it form a new
    /// group.
    pub fn add_module(&mut self, p: impl ModulePass + 'static) -> &mut Self {
        if !disabled(p.name()) {
            self.steps.push(Step::Module(Box::new(p)));
        }
        self
    }

    /// Names of all passes of the pipeline, in order.
    pub fn pass_names(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        for s in &self.steps {
            match s {
                Step::Functions { passes, .. } => v.extend(passes.iter().map(|p| p.name())),
                Step::Module(p) => v.push(p.name()),
            }
        }
        v
    }

    /// The scalar cleanup passes every optimizing level runs.
    fn scalar(&mut self, level: OptLevel) {
        self.add(passes::SimplifyCfg).add(passes::Sroa).add(passes::Mem2Reg).add(passes::InstCombine).add(passes::ConstantFold).add(passes::Sccp).add(passes::SimplifyCfg).add(passes::DeadParams).add(passes::Cse).add(passes::SelectForm);
        if level != OptLevel::O1 {
            self.add(passes::Dse);
        }
        self.add(passes::Dce).add(passes::SimplifyCfg);
    }

    /// The standard pipeline for an optimization level.
    ///
    /// * `-O1`: scalar cleanup (twice), small inlining.
    /// * `-O2`: scalar cleanup; inlining and interprocedural constant
    ///   propagation; scalar cleanup again; loop passes (LICM, strength
    ///   reduction, full unrolling of short counted loops) followed by
    ///   cleanup.
    /// * `-O3`: as `-O2` with larger inlining and unrolling limits.
    /// * `-Os` / `-Oz`: as `-O2` with limits that do not let code grow
    ///   (`GrowthLimits`) and no strength reduction (it adds loop
    ///   variables and instructions to the preheader).
    pub fn for_level(level: OptLevel) -> Self {
        Self::for_level_with(level, &OptConfig::default())
    }

    /// The pipeline of `level` for a target described by `cfg`.
    pub fn for_level_with(level: OptLevel, cfg: &OptConfig) -> Self {
        let mut pm = Self::new();
        pm.level = level;
        if !level.optimizes() {
            return pm;
        }
        // The cleanups after the module passes and after the loop passes
        // run only on the functions those passes changed (and on functions
        // whose first cleanup did not reach a fixed point): a function
        // inlining did not touch is already clean (measured: cleaning every
        // function three times made -O2 2.3 times slower to compile than
        // before milestone 4).
        let iterations = if level == OptLevel::O1 { 2 } else { 4 };
        if disabled("tbaa") {
            // Like `-fno-strict-aliasing`: no type-based alias information.
            pm.steps.push(Step::Module(Box::new(passes::DropTypedAccesses)));
        }
        // Library calls the processor computes (once: the slow path keeps
        // the call).
        if !disabled("builtins") {
            pm.add(passes::Builtins);
            pm.close_group(1, false);
        }
        // Functions nothing can reach (unused `static inline` functions of
        // headers: 1,079 of them in OpenSSL's ssl/ssl_utst.c) go before
        // the first cleanup, which otherwise cleans each of them up to
        // four times (docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md §5.1, C1a).
        // No pass adds a reference to a function the module does not
        // already reach: `builtins` only rewrites calls it finds, inlining
        // copies bodies of reachable functions, and function passes cannot
        // add functions. The `globaldce` after inlining stays for the
        // functions inlining leaves unused.
        pm.add_module(passes::GlobalDce);
        pm.scalar(level);
        pm.close_group(iterations, false);
        pm.add_module(passes::Inline).add_module(passes::Ipcp).add_module(passes::GlobalDce);
        pm.scalar(level);
        pm.close_group(iterations, true);
        if level == OptLevel::O1 {
            return pm;
        }
        pm.add(passes::Licm);
        if !level.prefers_size() {
            pm.add(passes::StrengthReduce);
        }
        pm.add(passes::Unroll::new(passes::UnrollLimits::for_level(level)));
        pm.close_group(1, false);
        pm.scalar(level);
        pm.close_group(iterations, true);
        // Vector loops (not when optimizing for size: the vector loop comes
        // in addition to the scalar one).
        pm.add(passes::WidenIv);
        if !level.prefers_size() {
            pm.add(passes::UnrollPartial);
            pm.add(passes::Vectorize { vector_bytes: cfg.vector_bytes });
        }
        pm.close_group(1, false);
        // Loops tested at the bottom (after the passes that recognize the
        // test at the top): the body then runs whenever the loop is entered,
        // so LICM may hoist its loads and stores can be promoted.
        pm.add(passes::Rotate { all: cfg.rotate_all && !disabled("rotate-all") });
        pm.add(passes::Licm);
        pm.add(passes::Promote);
        pm.close_group(1, false);
        pm.scalar(level);
        pm.add(passes::Licm);
        pm.close_group(iterations, true);
        pm
    }

    /// Close the last group of function passes with `n` iterations; with
    /// `dirty`, it runs only on functions that changed since they were last
    /// cleaned up.
    fn close_group(&mut self, n: usize, dirty: bool) {
        if let Some(Step::Functions { iterations, only_dirty, .. }) = self.steps.last_mut() {
            *iterations = n;
            *only_dirty = dirty;
        }
        self.steps.push(Step::Functions { passes: Vec::new(), iterations: 0, only_dirty: false });
    }

    /// Build a pipeline from pass names (see [`pass_names`]): every pass
    /// runs once, in order.
    pub fn from_names(names: &[&str]) -> Result<Self, String> {
        let mut pm = Self::new();
        for n in names {
            if let Some(p) = pass_by_name(n) {
                pm.add_boxed(p);
            } else if let Some(p) = module_pass_by_name(n) {
                pm.steps.push(Step::Module(p));
            } else {
                return Err(format!("unknown pass '{n}' (available: {})", pass_names().join(", ")));
            }
        }
        Ok(pm)
    }

    fn iterations_of(&self, step_iterations: usize) -> usize {
        if step_iterations == 0 { self.max_iterations.max(1) } else { step_iterations }
    }

    /// Run one group of passes on one function; returns which passes
    /// changed it, the number of pass runs, and whether the group reached a
    /// fixed point (its last iteration changed nothing).
    fn optimize(&self, passes: &[Box<dyn FunctionPass>], iterations: usize, f: &mut Function, m: &Module, pass_times: &mut [std::time::Duration]) -> (Vec<bool>, usize, bool) {
        let mut changed_by = vec![false; passes.len()];
        let mut runs = 0;
        let mut converged = false;
        for _ in 0..iterations {
            let mut changed_any = false;
            for (pi, p) in passes.iter().enumerate() {
                runs += 1;
                let started = self.time_passes.then(Instant::now);
                let changed = p.run(f, m);
                if let Some(t) = started {
                    pass_times[pi] += t.elapsed();
                }
                if changed {
                    changed_by[pi] = true;
                    changed_any = true;
                }
                if self.verify {
                    let errs = frc_ir_verifier::verify_function(f, m);
                    assert!(errs.is_empty(), "pass '{}' broke function '{}': {errs:#?}\n{}", p.name(), f.name, {
                        let mut s = String::new();
                        frc_ir::printer::print_function(&mut s, f, m);
                        s
                    });
                }
            }
            if !changed_any {
                converged = true;
                break;
            }
        }
        (changed_by, runs, converged)
    }

    /// Run the pipeline on the module.
    ///
    /// Function passes optimize the functions independently, on the
    /// calling thread and on as many helper threads as
    /// [`threads`](Self::threads) has free and the module has work for;
    /// module passes run on the calling thread. The module and the
    /// statistics (except [`PassStats::threads`] and the times) are the
    /// same for every number of threads.
    ///
    /// # Panics
    /// When a pass panics or (with [`verify`](Self::verify)) breaks a
    /// function: the other functions are still optimized, then the panic
    /// of the first such function in module order is passed on.
    pub fn run(&self, m: &mut Module) -> PassStats {
        let start = Instant::now();
        let names = self.pass_names();
        let mut stats = PassStats { per_pass: names.iter().map(|n| (*n, 0)).collect(), threads: 1, ..Default::default() };
        if self.time_passes {
            stats.pass_times = vec![std::time::Duration::ZERO; names.len()];
        }
        stats.instructions_before = m.functions.iter().map(Function::inst_count).sum();
        stats.functions = m.functions.iter().filter(|f| !f.is_declaration()).count();
        let mut times: HashMap<String, std::time::Duration> = HashMap::new();
        // Functions changed since their last cleanup (by name).
        let mut dirty: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut first = 0;
        for step in &self.steps {
            match step {
                Step::Functions { passes, iterations, only_dirty } => {
                    if !passes.is_empty() {
                        let only = only_dirty.then_some(&dirty);
                        let (changed, unconverged) = self.run_functions(passes, self.iterations_of(*iterations), m, &mut stats, first, &mut times, only);
                        if *only_dirty {
                            // Cleaned up now; still dirty if not at a fixed point.
                            dirty = unconverged;
                        } else {
                            dirty.extend(changed);
                            // A group of one iteration that changed something
                            // has not reached a fixed point by definition;
                            // what matters then is only what it changed.
                            if self.iterations_of(*iterations) > 1 {
                                dirty.extend(unconverged);
                            }
                        }
                    }
                    first += passes.len();
                }
                Step::Module(p) => {
                    let started = Instant::now();
                    stats.pass_runs += 1;
                    let change = p.run(m, self.level);
                    if change.changed {
                        stats.per_pass[first].1 += 1;
                    }
                    dirty.extend(change.functions);
                    if self.time_passes {
                        stats.pass_times[first] += started.elapsed();
                    }
                    if self.verify {
                        let errs = frc_ir_verifier::verify_module(m);
                        assert!(errs.is_empty(), "module pass '{}' broke the module: {errs:#?}\n{}", p.name(), frc_ir::printer::print_module(m));
                    }
                    first += 1;
                }
            }
        }
        stats.function_times = m.functions.iter().filter(|f| !f.is_declaration()).map(|f| (f.name.clone(), times.get(&f.name).copied().unwrap_or_default())).collect();
        stats.instructions_after = m.functions.iter().map(Function::inst_count).sum();
        stats.elapsed = start.elapsed();
        stats
    }

    /// One group of function passes over every defined function (or the
    /// ones named in `only`). Returns the functions it changed and those
    /// that did not reach a fixed point.
    #[allow(clippy::too_many_arguments)]
    fn run_functions(&self, passes: &[Box<dyn FunctionPass>], iterations: usize, m: &mut Module, stats: &mut PassStats, first: usize, times: &mut HashMap<String, std::time::Duration>, only: Option<&std::collections::HashSet<String>>) -> (Vec<String>, std::collections::HashSet<String>) {
        let defined: Vec<usize> = (0..m.functions.len()).filter(|&i| !m.functions[i].is_declaration() && only.is_none_or(|d| d.contains(&m.functions[i].name))).collect();
        let mut changed_fns = Vec::new();
        let mut unconverged = std::collections::HashSet::new();
        if defined.is_empty() {
            return (changed_fns, unconverged);
        }
        // Take the functions out, leaving stand-ins with the name, the
        // signature, the linkage and the symbol attributes: passes and the
        // verifier read the module (callee signatures and effects, globals)
        // while they change a function.
        let weights: Vec<usize> = defined.iter().map(|&i| m.functions[i].insts.len()).collect();
        let taken: Vec<Mutex<Option<Function>>> = defined
            .iter()
            .map(|&i| {
                let mut stand_in = Function::new(m.functions[i].name.clone(), m.functions[i].sig.clone(), m.functions[i].linkage);
                stand_in.sym = m.functions[i].sym.clone();
                Mutex::new(Some(std::mem::replace(&mut m.functions[i], stand_in)))
            })
            .collect();
        let module: &Module = m;
        let (results, threads) = self.threads.run_weighted(&weights, self.insts_per_thread.unwrap_or(MIN_INSTS_PER_THREAD), || (), |(), k| {
            let started = Instant::now();
            let mut f = taken[k].lock().unwrap_or_else(PoisonError::into_inner).take().expect("each function is one job");
            let mut pass_times = vec![std::time::Duration::ZERO; passes.len()];
            let (changed_by, runs, converged) = self.optimize(passes, iterations, &mut f, module, &mut pass_times);
            (f, changed_by, runs, converged, pass_times, started.elapsed())
        });
        stats.threads = stats.threads.max(threads);
        let mut first_panic = None;
        for (k, r) in results.into_iter().enumerate() {
            match r {
                Ok((f, changed_by, runs, converged, pass_times, elapsed)) => {
                    stats.pass_runs += runs;
                    if changed_by.iter().zip(passes).any(|(&c, p)| c && p.needs_cleanup()) {
                        changed_fns.push(f.name.clone());
                    }
                    if !converged {
                        unconverged.insert(f.name.clone());
                    }
                    *times.entry(f.name.clone()).or_default() += elapsed;
                    if self.time_passes {
                        for (total, t) in stats.pass_times[first..].iter_mut().zip(pass_times) {
                            *total += t;
                        }
                    }
                    for (pi, changed) in changed_by.into_iter().enumerate() {
                        stats.per_pass[first + pi].1 += usize::from(changed);
                    }
                    m.functions[defined[k]] = f;
                }
                Err(panic) => {
                    if first_panic.is_none() {
                        first_panic = Some(panic.context(format_args!("in function '{}'", m.functions[defined[k]].name)));
                    }
                }
            }
        }
        if let Some(panic) = first_panic {
            panic.resume();
        }
        (changed_fns, unconverged)
    }
}

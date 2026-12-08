//! Backend-independent code generation interface.
//!
//! A [`Backend`] turns a FIR [`Module`] into an [`ObjectFile`]. Linking into
//! an executable is done by invoking the system C compiler driver as a
//! linker ([`link`]), the same way clang does.

pub mod asm;
pub mod link;
pub mod sysv;

use frc_ir::{Function, Module};
pub use frc_parallel::Threads;
use std::fmt;
use std::time::Duration;
use target_lexicon::Triple;

/// Code generation optimization level (independent of the FIR optimizer).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CodegenOptLevel {
    #[default]
    None,
    Speed,
    SpeedAndSize,
}

#[derive(Debug, Clone, Default)]
pub struct CodegenOptions {
    pub opt_level: CodegenOptLevel,
    /// Position-independent code (required for PIE executables, the default
    /// on modern Linux distributions).
    pub pic: bool,
    /// Code for a shared library (gcc's `-fPIC`; with `pic`): a reference
    /// to a symbol another module can preempt — the unit's global symbols
    /// of default visibility, and its protected data, which an
    /// executable's copy relocation moves — goes through the GOT, as gcc
    /// 15 does (calls go through the PLT in every mode). Without it,
    /// position-independent code is for an executable (gcc's `-fPIE`):
    /// franker-native refers directly to every symbol the unit defines,
    /// which `ld -shared` rejects. The Cranelift backend refers to every
    /// global symbol through the GOT in both modes.
    pub shared_pic: bool,
    /// Run the backend's own IR verifier (slower).
    pub verify: bool,
    /// Produce a textual listing of the generated machine code.
    pub want_asm: bool,
    /// Thread budget for generating the code of several functions at the
    /// same time (see [`compile_functions`]). The default is one thread:
    /// everything runs on the calling thread. The object file does not
    /// depend on this.
    pub threads: Threads,
    /// FIR instructions of work that justify one more thread; `None` is
    /// [`MIN_INSTS_PER_THREAD`]. Only how many threads are used depends
    /// on it. Tests and the fuzzer set `Some(1)`, so that modules of a
    /// few small functions are compiled on several threads as well.
    pub insts_per_thread: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectFormat {
    Elf,
    Coff,
    MachO,
}

#[derive(Debug, Clone)]
pub struct ObjectFile {
    pub bytes: Vec<u8>,
    pub format: ObjectFormat,
}

#[derive(Debug, Clone, Default)]
pub struct CodegenStats {
    pub functions: usize,
    pub object_bytes: usize,
    pub elapsed: Duration,
    /// Per-function assembly listing when requested.
    pub asm: Option<String>,
    /// Threads that generated function code (1 = the calling thread only).
    pub threads: usize,
    /// Time spent on each defined function: `(index in the module,
    /// duration)`, in module order (see [`compile_functions`]).
    pub function_times: Vec<(usize, Duration)>,
}

#[derive(Debug, Clone)]
pub struct CodegenError {
    pub message: String,
    pub function: Option<String>,
    /// The backend does not implement something the module needs (as
    /// opposed to an internal failure). `--backend auto` falls back to
    /// another backend on such errors.
    pub unsupported: bool,
}

impl CodegenError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), function: None, unsupported: false }
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self { message: message.into(), function: None, unsupported: true }
    }

    #[must_use]
    pub fn in_function(mut self, name: impl Into<String>) -> Self {
        self.function = Some(name.into());
        self
    }
}

impl fmt::Display for CodegenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.function {
            Some(func) => write!(f, "in function '{func}': {}", self.message),
            None => write!(f, "{}", self.message),
        }
    }
}

impl std::error::Error for CodegenError {}

/// A compilation target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub triple: Triple,
}

impl Target {
    pub fn host() -> Target {
        Target { triple: Triple::host() }
    }

    pub fn parse(s: &str) -> Result<Target, String> {
        s.parse::<Triple>().map(|triple| Target { triple }).map_err(|e| format!("invalid target triple '{s}': {e}"))
    }

    pub fn is_host(&self) -> bool {
        self.triple == Triple::host()
    }

    pub fn pointer_width(&self) -> Result<u8, String> {
        self.triple.pointer_width().map(|w| w.bits()).map_err(|()| "unknown pointer width for target".to_string())
    }

    pub fn object_format(&self) -> ObjectFormat {
        use target_lexicon::BinaryFormat;
        match self.triple.binary_format {
            BinaryFormat::Coff => ObjectFormat::Coff,
            BinaryFormat::Macho => ObjectFormat::MachO,
            _ => ObjectFormat::Elf,
        }
    }

    pub fn name(&self) -> String {
        self.triple.to_string()
    }
}

/// A machine-code backend.
pub trait Backend {
    fn name(&self) -> &'static str;
    fn target(&self) -> &Target;
    fn compile_module(&mut self, m: &Module, opts: &CodegenOptions) -> Result<(ObjectFile, CodegenStats), CodegenError>;
}

/// A module gets one more code generation thread per this many FIR
/// instructions in its defined functions. Below that, starting a thread
/// costs more than it saves (measured: `benchmarks/function_codegen.sh`).
pub const MIN_INSTS_PER_THREAD: usize = 1500;

/// Generate code for every defined function of `m`, on the calling thread
/// and on as many helper threads as `opts.threads` has free and the module
/// has work for.
///
/// `compile` gets the index of a function in `m.functions` and must depend
/// on nothing but its arguments and read-only data; `init` makes the
/// scratch state of one thread. The results come back **in function
/// order**, so a backend that places them into the object in that order
/// writes the same bytes for every number of threads.
///
/// The threads take the largest functions first (the output does not
/// depend on the order functions are compiled in).
///
/// Every function is compiled, also after another one failed. The result
/// is the failure of the first failing function in function order (not in
/// the order failures happened), so errors do not depend on the number of
/// threads either.
///
/// Returns the results as `(function index, result)` and how they were
/// compiled ([`Compiled`]).
///
/// # Errors
/// The error `compile` returned for the first function that failed.
///
/// # Panics
/// When `compile` panics for a function, with the panic of the first such
/// function in function order ([`frc_parallel::JobPanic::resume`]): an
/// internal compiler error, as if the function had been compiled on the
/// calling thread. The other functions are still compiled first.
/// For a backend (or target) without x87 code for `f80` (C `long double`)
/// values and the x87 calling convention: the first defined function of
/// `m` that uses them, as an "unsupported" error naming `backend` (declared
/// functions may mention `f80` in their signatures: they are only called by
/// functions that would be refused). Checked before any code is generated,
/// so such FIR is never miscompiled. Both backends implement `f80` on
/// x86-64; the Cranelift backend calls this for other targets.
pub fn refuse_f80(m: &Module, backend: &str) -> Result<(), CodegenError> {
    match m.functions.iter().find(|f| !f.is_declaration() && f.uses_f80()) {
        Some(f) => Err(CodegenError::unsupported(format!("f80 (long double, x87 80-bit) values are not supported by the {backend}")).in_function(f.name.clone())),
        None => Ok(()),
    }
}

/// Refuse a module with a dynamic stack allocation (FIR `alloca`, GNU
/// `__builtin_alloca`) for a backend that cannot grow a frame: Cranelift's
/// stack slots are fixed-size and addressed from the stack pointer, so a
/// function that moved it would read its own variables from the wrong place.
/// franker-native keeps a frame pointer and implements `alloca`; the
/// Cranelift backend splits a function at its `alloca`s on x86-64 System V
/// (docs/COMPAT_AUDIT.md §35) and calls this for other targets.
pub fn refuse_alloca(m: &Module, backend: &str) -> Result<(), CodegenError> {
    for f in m.functions.iter().filter(|f| !f.is_declaration()) {
        let uses = f.layout.iter().any(|&b| f.block(b).insts.iter().any(|&i| matches!(f.inst(i).kind, frc_ir::InstKind::Alloca { .. })));
        if uses {
            return Err(CodegenError::unsupported(format!(
                "dynamic stack allocation (alloca, __builtin_alloca) is not supported by the {backend}: its frame has fixed slots; use --backend franker-native (or --backend auto)"
            ))
            .in_function(f.name.clone()));
        }
    }
    Ok(())
}

pub fn compile_functions<S, T, I, F>(m: &Module, opts: &CodegenOptions, init: I, compile: F) -> Result<(Vec<(usize, T)>, Compiled), CodegenError>
where
    T: Send,
    I: Fn() -> S + Sync,
    F: Fn(&mut S, usize, &Function) -> Result<T, CodegenError> + Sync,
{
    let defined: Vec<usize> = m.functions.iter().enumerate().filter(|(_, f)| !f.is_declaration()).map(|(i, _)| i).collect();
    // Largest functions first when there may be helpers; the results come
    // back in function order whatever order they were compiled in.
    let weights: Vec<usize> = defined.iter().map(|&i| m.functions[i].insts.len()).collect();
    let (results, threads) = opts.threads.run_weighted(&weights, opts.insts_per_thread.unwrap_or(MIN_INSTS_PER_THREAD), init, |state, k| {
        let started = std::time::Instant::now();
        let r = compile(state, defined[k], &m.functions[defined[k]]);
        (r, started.elapsed())
    });
    let mut function_times = Vec::with_capacity(defined.len());
    let mut out = Vec::with_capacity(defined.len());
    for (k, r) in results.into_iter().enumerate() {
        match r {
            Ok((Ok(t), elapsed)) => {
                function_times.push((defined[k], elapsed));
                out.push((defined[k], t));
            }
            Ok((Err(e), _)) => return Err(e),
            Err(panic) => panic.context(format_args!("in function '{}'", m.functions[defined[k]].name)).resume(),
        }
    }
    Ok((out, Compiled { threads, function_times }))
}

/// How [`compile_functions`] ran.
#[derive(Debug, Clone, Default)]
pub struct Compiled {
    /// Threads used (1 = the calling thread only).
    pub threads: usize,
    /// `(function index, time)` of every defined function, module order.
    pub function_times: Vec<(usize, Duration)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        let t = Target::parse("x86_64-unknown-linux-gnu").unwrap();
        assert_eq!(t.pointer_width().unwrap(), 64);
        assert_eq!(t.object_format(), ObjectFormat::Elf);
        let w = Target::parse("x86_64-pc-windows-msvc").unwrap();
        assert_eq!(w.object_format(), ObjectFormat::Coff);
        assert!(Target::parse("not-a-triple-at-all-really").is_err());
        assert!(Target::host().is_host());
    }

    use frc_ir::{Linkage, Signature, Type};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// `funcs` functions named `f0`, `f1`, …: every third one a
    /// declaration, the others defined with `insts` instructions.
    fn module(funcs: usize, insts: usize) -> Module {
        let mut m = Module::new("t.c");
        for i in 0..funcs {
            let declaration = i % 3 == 1;
            let fr = m.declare_function(format!("f{i}"), Signature::new(vec![], Some(Type::I32), false), if declaration { Linkage::Import } else { Linkage::Export });
            if declaration {
                continue;
            }
            let f = m.func_mut(fr);
            let e = f.create_block();
            let mut v = f.ins(e).iconst(Type::I32, 1);
            for _ in 1..insts {
                v = f.ins(e).ineg(v);
            }
            f.ins(e).ret(Some(v));
        }
        m
    }

    fn defined(m: &Module) -> Vec<usize> {
        (0..m.functions.len()).filter(|i| !m.functions[*i].is_declaration()).collect()
    }

    fn options(threads: usize) -> CodegenOptions {
        CodegenOptions { threads: Threads::new(threads), ..Default::default() }
    }

    /// For a backend or target without x87 code: a declared function may mention
    /// `f80` (C `long double`); a defined function that uses it is refused
    /// as unsupported, naming the backend and the function.
    #[test]
    fn f80_is_refused_except_in_declarations() {
        let mut m = module(3, 2);
        m.declare_function("sinl", Signature::new(vec![Type::F80], Some(Type::F80), false), Linkage::Import);
        assert!(refuse_f80(&m, "cranelift").is_ok());
        let fr = m.declare_function("uses_f80", Signature::new(vec![Type::F80], None, false), Linkage::Export);
        let f = m.func_mut(fr);
        let e = f.create_block();
        f.append_block_param(e, Type::F80);
        f.ins(e).ret(None);
        let err = refuse_f80(&m, "cranelift").unwrap_err();
        assert!(err.unsupported, "{err:?}");
        assert_eq!(err.function.as_deref(), Some("uses_f80"));
        assert!(err.message.contains("f80") && err.message.contains("cranelift"), "{err:?}");
    }

    #[test]
    fn results_are_in_function_order_and_skip_declarations() {
        let m = module(90, 400);
        for threads in [1, 2, 3, 8] {
            // Later functions finish first.
            let (out, used) = compile_functions(&m, &options(threads), || (), |(), i, f| {
                std::thread::sleep(Duration::from_micros(((90 - i) % 7) as u64 * 300));
                Ok((i, f.name.clone()))
            })
            .unwrap();
            assert_eq!(out.iter().map(|(i, _)| *i).collect::<Vec<_>>(), defined(&m), "threads = {threads}");
            for (i, (j, name)) in &out {
                assert_eq!(i, j);
                assert_eq!(*name, format!("f{i}"));
            }
            assert_eq!(used.threads, threads, "threads = {threads}");
            // A time for every function, in function order.
            assert_eq!(used.function_times.iter().map(|(i, _)| *i).collect::<Vec<_>>(), defined(&m));
            assert!(used.function_times.iter().all(|(i, t)| (90 - i) % 7 == 0 || *t >= Duration::from_micros(300)), "{:?}", used.function_times);
        }
    }

    #[test]
    fn the_number_of_threads_follows_the_budget_and_the_work() {
        let threads_for = |m: &Module, budget: usize| compile_functions(m, &options(budget), || (), |(), _, _| Ok(())).unwrap().1.threads;
        // 60 defined functions of 400 instructions: work for 16 threads.
        let big = module(90, 400);
        assert_eq!(threads_for(&big, 1), 1);
        assert_eq!(threads_for(&big, 4), 4);
        assert_eq!(threads_for(&big, 64), 60 * 400 / MIN_INSTS_PER_THREAD);
        // Not enough work for a second thread, whatever the budget.
        assert_eq!(threads_for(&module(6, 100), 8), 1);
        // One function cannot be split.
        assert_eq!(threads_for(&module(1, 20_000), 8), 1);
        // Two functions: two threads.
        assert_eq!(threads_for(&module(3, 20_000), 8), 2);
        // No function at all.
        let empty = Module::new("e.c");
        let (out, used) = compile_functions(&empty, &options(8), || (), |(), _, _| Ok(())).unwrap();
        assert!(out.is_empty());
        assert_eq!(used.threads, 1);
        // The amount of work per thread can be set.
        let eager = CodegenOptions { threads: Threads::new(8), insts_per_thread: Some(1), ..Default::default() };
        assert_eq!(compile_functions(&module(6, 100), &eager, || (), |(), _, _| Ok(())).unwrap().1.threads, 4);
        // The default options are one thread.
        assert_eq!(compile_functions(&big, &CodegenOptions::default(), || (), |(), _, _| Ok(())).unwrap().1.threads, 1);
    }

    #[test]
    fn large_functions_are_started_first_when_there_are_helpers() {
        // f0 small … f8 large; f9 is the smallest again.
        let mut m = Module::new("t.c");
        for (i, insts) in [1000, 2000, 3000, 4000, 5000, 6000, 7000, 8000, 9000, 10].into_iter().enumerate() {
            let fr = m.declare_function(format!("f{i}"), Signature::new(vec![], Some(Type::I32), false), Linkage::Export);
            let f = m.func_mut(fr);
            let e = f.create_block();
            let mut v = f.ins(e).iconst(Type::I32, 1);
            for _ in 1..insts {
                v = f.ins(e).ineg(v);
            }
            f.ins(e).ret(Some(v));
        }
        let started = |opts: &CodegenOptions| {
            let order = std::sync::Mutex::new(Vec::new());
            let (out, _) = compile_functions(&m, opts, || (), |(), i, _| {
                order.lock().unwrap().push(i);
                Ok(i)
            })
            .unwrap();
            // The results are in function order either way.
            assert_eq!(out, (0..10).map(|i| (i, i)).collect::<Vec<_>>());
            order.into_inner().unwrap()
        };
        // One thread: the plain loop.
        assert_eq!(started(&options(1)), (0..10).collect::<Vec<_>>());
        // A budget of three threads, the other two busy until this one is
        // done: it takes all functions itself, largest first.
        let budget = Threads::new(3);
        let done = std::sync::atomic::AtomicBool::new(false);
        let (r, used) = budget.run_here(3, 3, || (), |(), job| {
            if job == 0 {
                let order = started(&CodegenOptions { threads: budget.clone(), ..Default::default() });
                done.store(true, Ordering::SeqCst);
                return Some(order);
            }
            while !done.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            None
        });
        assert_eq!(used, 3);
        assert_eq!(r[0].as_ref().unwrap().as_deref(), Some(&[8, 7, 6, 5, 4, 3, 2, 1, 0, 9][..]));
    }

    #[test]
    fn each_thread_reuses_its_own_state() {
        let m = module(90, 400);
        for threads in [1, 5] {
            let states = AtomicUsize::new(0);
            let (out, used) = compile_functions(
                &m,
                &options(threads),
                || {
                    states.fetch_add(1, Ordering::SeqCst);
                    0usize
                },
                |seen, _, _| {
                    *seen += 1;
                    Ok(*seen)
                },
            )
            .unwrap();
            assert_eq!(used.threads, threads);
            assert!(states.load(Ordering::SeqCst) <= threads);
            // Every function was counted by exactly one state.
            assert_eq!(out.len(), 60);
            if threads == 1 {
                assert_eq!(out.iter().map(|(_, n)| *n).collect::<Vec<_>>(), (1..=60).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn the_first_failing_function_in_order_is_reported_after_all_were_compiled() {
        let m = module(90, 400);
        for threads in [1, 2, 8] {
            let compiled = AtomicUsize::new(0);
            let e = compile_functions(&m, &options(threads), || (), |(), i, f| {
                compiled.fetch_add(1, Ordering::SeqCst);
                // f66 fails at once, f12 after the others are done.
                match i {
                    12 => {
                        std::thread::sleep(Duration::from_millis(20));
                        Err(CodegenError::new("first in order").in_function(f.name.clone()))
                    }
                    30 => Err(CodegenError::unsupported("second in order").in_function(f.name.clone())),
                    66 => Err(CodegenError::new("third in order").in_function(f.name.clone())),
                    _ => Ok(()),
                }
            })
            .unwrap_err();
            assert_eq!(e.to_string(), "in function 'f12': first in order", "threads = {threads}");
            assert!(!e.unsupported);
            assert_eq!(compiled.load(Ordering::SeqCst), 60, "threads = {threads}");
        }
    }

    #[test]
    fn a_panic_in_one_function_does_not_stop_the_others_and_is_reported_in_order() {
        let m = module(90, 400);
        for threads in [1, 2, 8] {
            let compiled = AtomicUsize::new(0);
            let states = AtomicUsize::new(0);
            let caught = frc_parallel::catch(|| {
                compile_functions(
                    &m,
                    &options(threads),
                    || {
                        states.fetch_add(1, Ordering::SeqCst);
                    },
                    |(), i, f| {
                        compiled.fetch_add(1, Ordering::SeqCst);
                        if i == 15 {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        assert!(i != 15 && i != 72, "codegen bug in {}", f.name);
                        // An error after the first panic does not win.
                        if i == 40 {
                            return Err(CodegenError::new("an error"));
                        }
                        Ok(())
                    },
                )
                .map(|_| ())
            });
            let panic = caught.expect_err("the panic is passed on");
            assert_eq!(panic.message, "in function 'f15': codegen bug in f15", "threads = {threads}");
            // (`file!()` uses the host's separators.)
            assert!(panic.location.as_deref().is_some_and(|l| l.replace('\\', "/").contains("frc-codegen/src/lib.rs")), "{panic:?}");
            assert_eq!(compiled.load(Ordering::SeqCst), 60, "threads = {threads}");
            // A thread whose function panicked got a new state.
            assert!(states.load(Ordering::SeqCst) <= threads + 2);
        }
        // An error in an earlier function wins over a later panic.
        let e = frc_parallel::catch(|| {
            compile_functions(&m, &options(4), || (), |(), i, _| {
                assert!(i != 50, "later panic");
                if i == 9 {
                    return Err(CodegenError::new("earlier error"));
                }
                Ok(())
            })
            .map(|_| ())
        })
        .expect("no panic reaches the caller");
        assert_eq!(e.unwrap_err().message, "earlier error");
    }
}

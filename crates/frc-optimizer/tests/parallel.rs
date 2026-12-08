//! The pass manager optimizes the functions of a module on several
//! threads: the optimized module and the statistics must not depend on
//! how many, and a pass that fails on one function must not keep the
//! others from being optimized.

use frc_ir::{Function, Module};
use frc_optimizer::{FunctionPass, OptLevel, PassManager, Threads};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// A module of `n` functions of three different shapes (locals in stack
/// slots, a branch, a loop), plus a declaration between every five.
fn module(n: usize) -> Module {
    let mut s = String::from("module \"t.fir\"\n\nfunc import @sink(i32) -> i32;\n\n");
    for i in 0..n {
        if i % 5 == 4 {
            writeln!(s, "func import @ext{i}(i32) -> i32;\n").unwrap();
        }
        writeln!(s, "func export @f{i}(i32, i32) -> i32 {{").unwrap();
        s.push_str("  ss0 = stack_slot size 4 align 4 name \"a\"\n  ss1 = stack_slot size 4 align 4 name \"s\"\n");
        s.push_str("bb0(v0: i32, v1: i32):\n  v2 = stack_addr.ptr ss0\n  store v0, v2\n  v3 = stack_addr.ptr ss1\n");
        writeln!(s, "  v4 = iconst.i32 {i}\n  store v4, v3").unwrap();
        match i % 3 {
            0 => {
                // Straight-line code with a foldable constant.
                s.push_str("  v5 = stack_addr.ptr ss1\n  v6 = load.i32 v5\n  v7 = iconst.i32 0\n  v8 = add.i32 v6, v7\n  v9 = call.i32 @sink(v8)\n  ret v9\n");
            }
            1 => {
                s.push_str("  v5 = stack_addr.ptr ss0\n  v6 = load.i32 v5\n  v7 = icmp.i1 slt v6, v1\n  condbr v7, bb1, bb2\n");
                writeln!(s, "bb1:\n  v8 = stack_addr.ptr ss1\n  v9 = load.i32 v8\n  v10 = iconst.i32 {}\n  v11 = add.i32 v9, v10\n  store v11, v8\n  br bb2", i % 7 + 1).unwrap();
                s.push_str("bb2:\n  v12 = stack_addr.ptr ss1\n  v13 = load.i32 v12\n  ret v13\n");
            }
            _ => {
                // while (a < b) { s += a; a += 1; }
                s.push_str("  br bb1\nbb1:\n  v5 = stack_addr.ptr ss0\n  v6 = load.i32 v5\n  v7 = icmp.i1 slt v6, v1\n  condbr v7, bb2, bb3\n");
                s.push_str("bb2:\n  v8 = stack_addr.ptr ss1\n  v9 = load.i32 v8\n  v10 = stack_addr.ptr ss0\n  v11 = load.i32 v10\n  v12 = add.i32 v9, v11\n  store v12, v8\n");
                s.push_str("  v13 = iconst.i32 1\n  v14 = add.i32 v11, v13\n  store v14, v10\n  br bb1\n");
                s.push_str("bb3:\n  v15 = stack_addr.ptr ss1\n  v16 = load.i32 v15\n  ret v16\n");
            }
        }
        s.push_str("}\n\n");
    }
    let m = frc_ir::parser::parse_module(&s).unwrap_or_else(|e| panic!("line {}: {}", e.line, e.message));
    let errs = frc_ir_verifier::verify_module(&m);
    assert!(errs.is_empty(), "{errs:#?}");
    m
}

fn manager(level: OptLevel, threads: usize) -> PassManager {
    let mut pm = PassManager::for_level(level);
    pm.verify = true;
    pm.threads = Threads::new(threads);
    pm.insts_per_thread = Some(1);
    pm
}

#[test]
fn the_optimized_module_does_not_depend_on_the_number_of_threads() {
    for level in [OptLevel::O1, OptLevel::O2] {
        let original = module(60);
        let mut serial = original.clone();
        let serial_stats = manager(level, 1).run(&mut serial);
        assert_eq!(serial_stats.threads, 1);
        assert_eq!(serial_stats.functions, 60);
        assert!(serial_stats.instructions_after < serial_stats.instructions_before, "the pipeline did something");
        let text = frc_ir::printer::print_module(&serial);
        // Declarations nothing calls are removed, the used one stays, and
        // everything is still valid.
        assert!(!text.contains("@ext4"), "{text}");
        assert!(text.contains("func import @sink(i32) -> i32;"));
        assert!(frc_ir_verifier::verify_module(&serial).is_empty());
        for threads in [2, 3, 8, 8] {
            let mut parallel = original.clone();
            let stats = manager(level, threads).run(&mut parallel);
            assert_eq!(stats.threads, threads);
            assert!(frc_ir::printer::print_module(&parallel) == text, "{threads} threads at {}", level.name());
            assert_eq!(stats.per_pass, serial_stats.per_pass);
            assert_eq!(stats.pass_runs, serial_stats.pass_runs);
            assert_eq!((stats.functions, stats.instructions_before, stats.instructions_after), (60, serial_stats.instructions_before, serial_stats.instructions_after));
        }
    }
}

#[test]
fn the_number_of_threads_follows_the_budget_and_the_work() {
    let original = module(60);
    let threads_used = |budget: usize, grain: Option<usize>, level: OptLevel| {
        let mut pm = PassManager::for_level(level);
        pm.threads = Threads::new(budget);
        pm.insts_per_thread = grain;
        pm.run(&mut original.clone()).threads
    };
    // The default manager is serial.
    assert_eq!(PassManager::for_level(OptLevel::O2).run(&mut original.clone()).threads, 1);
    // 60 small functions are not worth a second thread at the default
    // grain; with a grain of one instruction they are.
    assert_eq!(threads_used(8, None, OptLevel::O2), 1);
    assert_eq!(threads_used(8, Some(1), OptLevel::O2), 8);
    assert_eq!(threads_used(64, Some(1), OptLevel::O2), 60);
    // Nothing to do at -O0: no thread, the module is untouched.
    let mut untouched = original.clone();
    let stats = manager(OptLevel::O0, 8).run(&mut untouched);
    assert_eq!((stats.threads, stats.pass_runs, stats.functions), (1, 0, 60));
    assert_eq!(frc_ir::printer::print_module(&untouched), frc_ir::printer::print_module(&original));
}

/// Counts the functions it sees; panics on `f7` and `f31`; and checks
/// what a pass is promised about the module.
struct Fragile(Arc<AtomicUsize>);

impl FunctionPass for Fragile {
    fn name(&self) -> &'static str {
        "fragile"
    }

    fn run(&self, f: &mut Function, m: &Module) -> bool {
        self.0.fetch_add(1, Ordering::SeqCst);
        // Every function of the module is there by name and signature…
        let callee = m.find_function("f0").expect("other functions are declared");
        assert_eq!(m.func(callee).sig.params.len(), 2);
        // …and without its body.
        assert!(m.functions.iter().all(Function::is_declaration), "a body of another function is visible");
        if f.name == "f31" {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(f.name != "f7" && f.name != "f31", "cannot optimize {}", f.name);
        false
    }
}

#[test]
fn a_failing_pass_does_not_stop_the_other_functions() {
    for threads in [1, 4] {
        let seen = Arc::new(AtomicUsize::new(0));
        let mut pm = PassManager::new();
        pm.add(Fragile(Arc::clone(&seen)));
        pm.threads = Threads::new(threads);
        pm.insts_per_thread = Some(1);
        let mut m = module(40);
        let panic = panic_message(|| pm.run(&mut m));
        assert_eq!(panic, "in function 'f7': cannot optimize f7", "threads = {threads}");
        assert_eq!(seen.load(Ordering::SeqCst), 40, "threads = {threads}");
    }
}

/// The message of the panic `f` ends with.
fn panic_message<T>(f: impl FnOnce() -> T) -> String {
    let payload = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).err().expect("a panic");
    let text = payload.downcast_ref::<String>().cloned().or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string())).expect("a message");
    // Outside a capturing job the location is appended to the message.
    text.split(" (at ").next().unwrap().to_string()
}

/// A pass that reports a change it did not make keeps every function
/// "dirty" and makes the pipeline repeat cleanups for nothing (compile
/// time). After `-O2`, no function pass may claim to change the printed
/// function without changing it.
#[test]
fn passes_at_a_fixed_point_report_no_change() {
    let mut inputs: Vec<Module> = vec![module(30)];
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fir");
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "fir") {
            inputs.push(frc_ir::parser::parse_module(&std::fs::read_to_string(&p).unwrap()).unwrap());
        }
    }
    for mut m in inputs {
        let mut pm = PassManager::for_level(OptLevel::O2);
        pm.verify = true;
        pm.run(&mut m);
        for name in frc_optimizer::pass_names() {
            let Some(p) = frc_optimizer::pass_by_name(name) else { continue };
            for i in 0..m.functions.len() {
                if m.functions[i].is_declaration() {
                    continue;
                }
                let mut f = m.functions[i].clone();
                let before = { let mut s = String::new(); frc_ir::printer::print_function(&mut s, &f, &m); s };
                let changed = p.run(&mut f, &m);
                let after = { let mut s = String::new(); frc_ir::printer::print_function(&mut s, &f, &m); s };
                assert!(!changed || before != after, "pass '{name}' reports a change of '{}' but changed nothing:\n{before}", f.name);
            }
        }
    }
}

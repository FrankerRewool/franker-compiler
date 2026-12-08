//! Parallel optimization and code generation of the functions of one
//! translation unit: the optimized FIR, the object file (code, symbols,
//! relocations), the listing, the errors and the linked program must be
//! the same for every number of threads, for both backends, and a unit
//! must never use more threads than the build's budget.

use frc_driver::parallel::Threads;
use frc_driver::{compile_to_ir, make_backend, BackendKind, Options};
use frc_optimizer::OptLevel;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BACKENDS: [&str; 2] = ["cranelift", "franker-native"];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn work_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-fncodegen-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn frcc(dir: &Path, args: &[&str]) -> Output {
    frcc_env(dir, args, &[])
}

fn frcc_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_frcc"))
        .current_dir(dir)
        .env("FRC_INCLUDE_DIR", repo_root().join("lib/include"))
        .env("NO_COLOR", "1")
        .envs(env.iter().copied())
        .args(args)
        .output()
        .expect("run frcc")
}

/// Keeps every function of a generated unit through `-O2`: without the
/// interprocedural passes, the small `static` functions are neither
/// inlined nor removed (these tests are about how functions are laid out
/// in the object, not about which ones survive optimization).
const KEEP_FUNCTIONS: (&str, &str) = ("FRCC_DISABLE_PASSES", "inline,ipcp,globaldce");

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn tool_available(name: &str) -> bool {
    Command::new(name).arg("--version").output().is_ok_and(|o| o.status.success())
}

/// A translation unit with `n` small functions `f0 … f{n-1}` and one
/// function that calls them all (`main`, which prints a checksum, or
/// `unit`). The functions differ, alternate between external and internal
/// linkage, call each other and `sink` (imported), read a constant table,
/// write a global, and some copy a 300-byte struct (a `memcpy` library
/// call): every kind of symbol and relocation the backends produce.
/// Unsigned arithmetic only, so the result is defined.
fn many_functions(n: usize, with_main: bool) -> String {
    let mut s = String::new();
    if with_main {
        s.push_str("#include <stdio.h>\nunsigned sink(unsigned x) { return x ^ (x >> 3); }\n");
    } else {
        s.push_str("extern unsigned sink(unsigned);\n");
    }
    s.push_str("static const unsigned tab[8] = {3, 1, 4, 1, 5, 9, 2, 6};\nunsigned counter;\nstruct blob { unsigned char c[300]; };\n");
    for i in 0..n {
        let linkage = if i % 2 == 1 { "static " } else { "" };
        writeln!(s, "{linkage}unsigned f{i}(unsigned a, unsigned b) {{").unwrap();
        writeln!(s, "    unsigned s = {}u;", (i * 31) % 97).unwrap();
        writeln!(s, "    for (unsigned j = 0; j < (a & 7u) + 1u; j++) {{").unwrap();
        writeln!(s, "        if ((j ^ b) & {}u) s += tab[j & 7u] * {}u; else s -= b >> {};", i % 7 + 1, i % 13 + 2, i % 5).unwrap();
        writeln!(s, "        s ^= s << {};\n    }}", i % 11 + 1).unwrap();
        if i % 3 == 1 {
            writeln!(s, "    s += f{}(a >> 1, s);", i - 1).unwrap();
        }
        if i % 17 == 4 {
            s.push_str("    s = sink(s);\n");
        }
        if i % 50 == 7 {
            s.push_str("    { struct blob x, y; x.c[0] = (unsigned char)s; x.c[299] = (unsigned char)a; y = x; s += y.c[0] + y.c[299]; }\n");
        }
        if i % 11 == 5 {
            s.push_str("    counter += s;\n");
        }
        writeln!(s, "    return s + a * {}u;\n}}", i % 17).unwrap();
    }
    s.push_str(if with_main { "int main(void) {\n    unsigned t = 0;\n" } else { "unsigned unit(unsigned t) {\n" });
    for i in 0..n {
        writeln!(s, "    t += f{i}(t + {}u, {i}u);", i % 9).unwrap();
    }
    s.push_str(if with_main { "    printf(\"%u %u\\n\", t, counter);\n    return 0;\n}\n" } else { "    return sink(t);\n}\n" });
    s
}

/// A unit with `n` functions of `k` branches each: few, large functions.
fn large_functions(n: usize, k: usize) -> String {
    let mut s = String::from("extern unsigned sink(unsigned);\n");
    for i in 0..n {
        writeln!(s, "unsigned big{i}(unsigned a, unsigned b) {{\n    unsigned s = {}u, t = b;", i + 1).unwrap();
        for j in 0..k {
            writeln!(s, "    if ((s ^ t) & {}u) s += a * {}u; else t -= s >> {};", j % 7 + 1, j % 13 + 2, j % 5).unwrap();
            writeln!(s, "    s ^= t << {}; t += sink(s) % {}u;", j % 11 + 1, j % 23 + 3).unwrap();
        }
        s.push_str("    return s + t;\n}\n");
    }
    s
}

/// `frcc emit-object` with the given flags; the object's bytes.
fn object(dir: &Path, src: &str, flags: &[&str]) -> Vec<u8> {
    let mut args = vec!["emit-object", src, "-o", "out.o"];
    args.extend_from_slice(flags);
    let o = frcc(dir, &args);
    assert!(o.status.success(), "frcc {args:?} failed:\n{}", stderr(&o));
    assert_eq!(stderr(&o), "", "frcc {args:?} printed diagnostics");
    std::fs::read(dir.join("out.o")).unwrap()
}

#[test]
fn objects_and_listings_do_not_depend_on_the_number_of_threads() {
    let dir = work_dir("objects");
    let units: [(&str, String, &[&str]); 4] = [
        ("one.c", "int only(int x) { return x * 3 + 1; }\n".to_string(), &["2", "6"]),
        ("hundreds.c", many_functions(300, false), &["2", "3", "6", "16", "16"]),
        ("thousands.c", many_functions(2500, false), &["6", "6"]),
        ("large.c", large_functions(4, 300), &["2", "3", "6"]),
    ];
    for (name, text, job_counts) in &units {
        std::fs::write(dir.join(name), text).unwrap();
        // The optimizer: the FIR is the same for every number of threads.
        for opt in ["-O1", "-O2"] {
            let fir = |jobs: &str| {
                let o = frcc(&dir, &["emit-ir", name, opt, "--verify-ir", "-j", jobs]);
                assert!(o.status.success(), "{}", stderr(&o));
                o.stdout
            };
            let serial = fir("1");
            assert!(!serial.is_empty());
            for jobs in *job_counts {
                assert!(fir(jobs) == serial, "{name}: the FIR differs between -j1 and -j{jobs} ({opt})");
            }
        }
        for backend in BACKENDS {
            for opt in ["-O0", "-O2"] {
                let serial = object(&dir, name, &["--backend", backend, opt, "-j", "1"]);
                assert!(serial.starts_with(b"\x7fELF"));
                for jobs in *job_counts {
                    let parallel = object(&dir, name, &["--backend", backend, opt, "-j", jobs]);
                    assert!(parallel == serial, "{name}: the object differs between -j1 and -j{jobs} ({backend} {opt})");
                }
                // The default (one thread per CPU) is no different.
                assert!(object(&dir, name, &["--backend", backend, opt]) == serial, "{name}: default -j ({backend} {opt})");
            }
            // The listing is assembled in function order as well.
            let listing = |jobs: &str| {
                let o = frcc(&dir, &["emit-asm", name, "-O2", "--backend", backend, "-j", jobs]);
                assert!(o.status.success(), "{}", stderr(&o));
                o.stdout
            };
            let serial = listing("1");
            assert!(!serial.is_empty());
            assert!(listing("6") == serial, "{name}: the listing differs between -j1 and -j6 ({backend})");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `readelf` output with the given flag.
fn readelf(dir: &Path, flag: &str, object: &str) -> String {
    let o = Command::new("readelf").current_dir(dir).env("LC_ALL", "C").args([flag, object]).output().expect("run readelf");
    assert!(o.status.success(), "readelf {flag} {object}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn symbols_and_relocations_are_in_function_order_for_every_number_of_threads() {
    if !tool_available("readelf") {
        eprintln!("skipped: readelf is not installed");
        return;
    }
    let dir = work_dir("symbols");
    let n = 400;
    std::fs::write(dir.join("unit.c"), many_functions(n, false)).unwrap();
    for backend in BACKENDS {
        for opt in ["-O0", "-O2"] {
            let dump = |jobs: &str| {
                let o = frcc_env(&dir, &["emit-object", "unit.c", "-o", "unit.o", "--backend", backend, opt, "-j", jobs], &[KEEP_FUNCTIONS]);
                assert!(o.status.success(), "{}", stderr(&o));
                (readelf(&dir, "-sW", "unit.o"), readelf(&dir, "-rW", "unit.o"))
            };
            let (symbols, relocs) = dump("1");
            for jobs in ["2", "6", "16"] {
                let (s, r) = dump(jobs);
                assert!(s == symbols, "symbol table differs between -j1 and -j{jobs} ({backend} {opt})");
                assert!(r == relocs, "relocations differ between -j1 and -j{jobs} ({backend} {opt})");
            }
            // Every function has a FUNC symbol with the right binding, and
            // the functions lie in `.text` in source order without overlap.
            // Columns: Num Value Size Type Bind Vis Ndx Name.
            let mut funcs: Vec<(String, u64, u64, String)> = Vec::new();
            for line in symbols.lines() {
                let c: Vec<&str> = line.split_whitespace().collect();
                if c.len() == 8 && c[3] == "FUNC" {
                    funcs.push((c[7].to_string(), u64::from_str_radix(c[1], 16).unwrap(), c[2].parse().unwrap(), c[4].to_string()));
                }
            }
            assert_eq!(funcs.len(), n + 1, "{backend} {opt}: FUNC symbols");
            let find = |name: &str| funcs.iter().find(|f| f.0 == name).unwrap_or_else(|| panic!("no symbol {name} ({backend} {opt})"));
            let mut end = 0;
            for i in 0..n {
                let (_, value, size, bind) = find(&format!("f{i}"));
                assert_eq!(bind, if i % 2 == 1 { "LOCAL" } else { "GLOBAL" }, "f{i}");
                assert!(*size > 0, "f{i} is empty");
                assert!(*value >= end, "f{i} at {value:#x} overlaps or precedes its predecessor ending at {end:#x} ({backend} {opt})");
                end = value + size;
            }
            assert!(find("unit").1 >= end, "unit comes last");
            // Undefined symbols for what the unit imports.
            for import in ["sink", "memcpy"] {
                assert!(symbols.lines().any(|l| l.ends_with(&format!(" UND {import}"))), "{backend} {opt}: no undefined symbol {import}:\n{symbols}");
            }
            // Relocations of `.text` are sorted by offset: they were added
            // function by function, in function order.
            let text: Vec<&str> = relocs.split("Relocation section '").find(|s| s.starts_with(".rela.text'")).expect(".rela.text").lines().skip(2).collect();
            let offsets: Vec<u64> = text.iter().filter_map(|l| l.split_whitespace().next()).filter_map(|o| u64::from_str_radix(o, 16).ok()).collect();
            assert!(offsets.len() > n, "{backend} {opt}: only {} relocations", offsets.len());
            assert!(offsets.windows(2).all(|w| w[0] < w[1]), "{backend} {opt}: relocations are not in ascending order");
            assert!(*offsets.last().unwrap() < find("unit").1 + find("unit").2);
            for target in ["sink", "memcpy", "counter"] {
                assert!(text.iter().any(|l| l.contains(target)), "{backend} {opt}: no relocation against {target}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_program_with_thousands_of_functions_runs_the_same_for_every_number_of_threads() {
    let dir = work_dir("program");
    std::fs::write(dir.join("prog.c"), many_functions(2000, true)).unwrap();
    let run = |exe: &str| {
        let o = Command::new(dir.join(exe)).output().unwrap_or_else(|e| panic!("cannot run {exe}: {e}"));
        assert_eq!(o.status.code(), Some(0), "{exe}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let mut expected: Option<String> = None;
    if tool_available("gcc") {
        let g = Command::new("gcc").current_dir(&dir).args(["-std=c11", "-w", "-O1", "-o", "prog.gcc", "prog.c"]).output().unwrap();
        assert!(g.status.success(), "{}", String::from_utf8_lossy(&g.stderr));
        expected = Some(run("prog.gcc"));
    }
    for backend in BACKENDS {
        for opt in ["-O0", "-O2"] {
            let build = |jobs: &str| {
                let o = frcc(&dir, &["build", "prog.c", "--verify-ir", "--backend", backend, opt, "-j", jobs, "-o", "prog"]);
                assert!(o.status.success(), "-j{jobs} {backend} {opt}:\n{}", stderr(&o));
                (std::fs::read(dir.join("prog")).unwrap(), run("prog"))
            };
            let (serial_exe, serial_out) = build("1");
            assert_eq!(serial_out.split_whitespace().count(), 2, "{serial_out}");
            let (parallel_exe, parallel_out) = build("6");
            assert!(parallel_exe == serial_exe, "the executable differs between -j1 and -j6 ({backend} {opt})");
            assert_eq!(parallel_out, serial_out);
            // All configurations (and gcc) compute the same checksum.
            assert_eq!(expected.get_or_insert_with(|| serial_out.clone()), &serial_out, "{backend} {opt}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn codegen_errors_do_not_depend_on_the_number_of_threads() {
    let dir = work_dir("errors");
    // Functions 150 and 450 of 600 need a frame both backends refuse; the
    // error must name the first one in source order, never the one that
    // happened to fail first. (Cranelift used to panic on such a frame:
    // an internal compiler error instead of this message.)
    let mut frames = many_functions(600, false);
    for i in [450, 150] {
        let head = format!("unsigned f{i}(unsigned a, unsigned b) {{\n");
        assert!(frames.contains(&head));
        frames = frames.replace(&head, &format!("{head}    {{ char big[3000000000u]; big[a] = 1; b += big[a + 1]; }}\n"));
    }
    std::fs::write(dir.join("frames.c"), frames).unwrap();
    // Cranelift cannot pass floating-point variadic arguments together with
    // a struct passed by value in the same call.
    let mut floats = String::from("#include <stdio.h>\nstruct B { long v[5]; };\n");
    for i in 0..600 {
        if i == 200 || i == 500 {
            writeln!(floats, "void p{i}(double d, struct B b) {{ printf(\"%f\\n\", d * {i}.0, b); }}").unwrap();
        } else {
            writeln!(floats, "int p{i}(int a, int b) {{ int s = a; for (int j = 0; j < b; j++) s = s * {} + j; return s; }}", i % 5 + 2).unwrap();
        }
    }
    std::fs::write(dir.join("floats.c"), floats).unwrap();
    let cases = [
        ("frames.c", "cranelift", "error: code generation failed: in function 'f150': stack frame too large: the local objects need more than 2147483647 bytes"),
        ("frames.c", "franker-native", "error: code generation failed: in function 'f150': stack frame too large\n"),
        ("floats.c", "cranelift", "error: code generation failed: in function 'p200': floating-point arguments to the variadic function 'printf'"),
    ];
    for (src, backend, message) in cases {
        for opt in ["-O0", "-O2"] {
            let run = |jobs: &str| {
                let o = frcc(&dir, &["emit-object", src, "-o", "bad.o", "--backend", backend, opt, "-j", jobs]);
                assert_eq!(o.status.code(), Some(3), "{src} {backend} {opt} -j{jobs}: {}", stderr(&o));
                assert!(!dir.join("bad.o").exists(), "an object was written");
                stderr(&o)
            };
            let serial = run("1");
            assert!(serial.starts_with(message), "{src} {backend} {opt}: {serial}");
            assert_eq!(serial.lines().count(), 1, "{serial}");
            for jobs in ["2", "3", "6", "16", "16"] {
                assert_eq!(run(jobs), serial, "{src} {backend} {opt} -j{jobs}");
            }
        }
    }
    // The same through `build`, next to a unit that is fine: one error
    // for the bad unit, in input order, nothing written.
    std::fs::write(dir.join("ok.c"), many_functions(300, false)).unwrap();
    let run = |jobs: &str| {
        let o = frcc(&dir, &["build", "-c", "ok.c", "frames.c", "--backend", "franker-native", "-j", jobs]);
        assert_eq!(o.status.code(), Some(3), "-j{jobs}: {}", stderr(&o));
        assert!(!dir.join("ok.o").exists() && !dir.join("frames.o").exists());
        stderr(&o)
    };
    let serial = run("1");
    assert!(serial.contains("in function 'f150': stack frame too large"), "{serial}");
    for jobs in ["2", "6", "16"] {
        assert_eq!(run(jobs), serial, "-j{jobs}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `frcc build -c --stats --json`: the parsed statistics.
fn build_stats(dir: &Path, inputs: &[&str], flags: &[&str]) -> serde_json::Value {
    let mut args = vec!["--json", "build", "-c", "--stats"];
    args.extend_from_slice(flags);
    args.extend_from_slice(inputs);
    let o = frcc(dir, &args);
    assert!(o.status.success(), "frcc {args:?}:\n{}", stderr(&o));
    serde_json::from_slice(&o.stdout).expect("stats json")
}

#[test]
fn units_and_functions_share_one_thread_budget() {
    let dir = work_dir("budget");
    std::fs::write(dir.join("big.c"), many_functions(600, false)).unwrap();
    std::fs::write(dir.join("big2.c"), many_functions(500, false)).unwrap();
    std::fs::write(dir.join("small.c"), "int small(int x) { return x + 1; }\n").unwrap();
    let field = |stats: &serde_json::Value, name: &str| -> Vec<u64> { stats["units"].as_array().unwrap().iter().map(|u| u[name].as_u64().unwrap()).collect() };
    let threads_of = |stats: &serde_json::Value| field(stats, "codegen_threads");
    for backend in BACKENDS {
        let flags = |jobs: &'static str| vec!["--backend", backend, "-O2", "-j", jobs];
        // References: every unit alone, on one thread.
        let reference: Vec<Vec<u8>> = ["big.c", "big2.c", "small.c"].iter().map(|u| object(&dir, u, &["--backend", backend, "-O2", "-j", "1"])).collect();
        let check_objects = |what: &str| {
            for (unit, expected) in ["big.o", "big2.o", "small.o"].iter().zip(&reference) {
                assert!(std::fs::read(dir.join(unit)).unwrap() == *expected, "{unit} differs ({backend}, {what})");
            }
        };
        // -j1: no thread besides the one that compiles the unit.
        let s = build_stats(&dir, &["big.c", "big2.c", "small.c"], &flags("1"));
        assert_eq!((s["jobs"].as_u64(), s["threads"].as_u64()), (Some(1), Some(1)));
        assert_eq!(threads_of(&s), [1, 1, 1], "{backend}");
        assert_eq!(field(&s, "optimize_threads"), [1, 1, 1], "{backend}");
        let pass_runs = field(&s, "pass_runs");
        check_objects("-j1");
        // One unit, four threads: all four generate its code.
        let s = build_stats(&dir, &["big.c"], &flags("4"));
        assert_eq!((s["jobs"].as_u64(), s["threads"].as_u64()), (Some(1), Some(4)));
        assert_eq!(threads_of(&s), [4], "{backend}");
        assert_eq!(field(&s, "optimize_threads"), [4], "{backend}");
        assert_eq!(field(&s, "pass_runs"), pass_runs[..1], "{backend}");
        // A unit too small to share is compiled by its own thread.
        let s = build_stats(&dir, &["small.c"], &flags("4"));
        assert_eq!(threads_of(&s), [1], "{backend}");
        // Several units: each uses its own thread plus what is free, never
        // more than the budget; the objects are the same as ever.
        for jobs in ["2", "3", "6", "16"] {
            for _ in 0..3 {
                let s = build_stats(&dir, &["big.c", "big2.c", "small.c"], &flags(jobs));
                let budget: u64 = jobs.parse().unwrap();
                assert_eq!(s["threads"].as_u64(), Some(budget));
                assert_eq!(s["jobs"].as_u64(), Some(budget.min(3)));
                let used = threads_of(&s);
                assert!(used.iter().all(|t| (1..=budget).contains(t)), "{backend} -j{jobs}: {used:?}");
                assert_eq!(used[2], 1, "small.c has no work to share");
                let optimizing = field(&s, "optimize_threads");
                assert!(optimizing.iter().all(|t| (1..=budget).contains(t)) && optimizing[2] == 1, "{backend} -j{jobs}: {optimizing:?}");
                // What the optimizer did is the same as on one thread.
                assert_eq!(field(&s, "pass_runs"), pass_runs, "{backend} -j{jobs}");
                // Two units and two threads: nothing is free while both
                // units are being compiled, so at most one of them (the
                // one that outlives the other) gets a helper.
                if budget == 2 {
                    assert!(used[0] + used[1] <= 3, "{backend}: {used:?}");
                }
                check_objects(jobs);
            }
        }
    }
    // The job count of the single-file commands is checked like `build`'s.
    for command in ["emit-object", "emit-asm", "emit-ir", "stats"] {
        let o = frcc(&dir, &[command, "small.c", "-j", "0"]);
        assert_eq!(o.status.code(), Some(2), "{command} -j 0");
        assert!(stderr(&o).contains("the number of jobs must be at least 1"), "{}", stderr(&o));
    }
    let o = frcc(&dir, &["--json", "stats", "big.c", "-j", "3"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let stats: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(stats["codegen_threads"], 3);
    assert_eq!(stats["optimize_threads"], 1, "-O0 runs no pass");
    let o = frcc(&dir, &["--json", "stats", "big.c", "-O2", "-j", "3"]);
    let stats: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!((stats["optimize_threads"].as_u64(), stats["codegen_threads"].as_u64()), (Some(3), Some(3)));
    let o = frcc(&dir, &["stats", "big.c", "-j", "1"]);
    assert!(String::from_utf8_lossy(&o.stdout).contains("(1 thread)"), "{}", String::from_utf8_lossy(&o.stdout));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn backends_give_the_same_object_for_every_thread_budget() {
    // The library interface, without the driver in between: a module is
    // compiled by a backend with budgets of 1 to 8 threads.
    let dir = work_dir("library");
    let src = dir.join("unit.c");
    std::fs::write(&src, many_functions(350, false)).unwrap();
    for opt in [OptLevel::O0, OptLevel::O2] {
        let opts = Options { opt_level: opt, verify_ir: true, system_include_dir: Some(repo_root().join("lib/include")), ..Options::default() };
        let mut sm = frc_diagnostics::SourceMap::new();
        let mut diags = frc_diagnostics::Diagnostics::new();
        let module = compile_to_ir(&src, &opts, &mut sm, &mut diags).expect("frontend").module;
        let defined = module.functions.iter().filter(|f| !f.is_declaration()).count();
        // At -O2 the static functions are inlined into `unit` and removed.
        assert!(if opt == OptLevel::O0 { defined == 351 } else { (170..351).contains(&defined) }, "{defined} functions at {}", opt.name());
        for kind in [BackendKind::Cranelift, BackendKind::Native] {
            let compile = |threads: Threads| {
                let mut backend = make_backend(kind, &opts.target).unwrap();
                let cg = frc_codegen::CodegenOptions { pic: true, verify: true, want_asm: true, threads, ..Default::default() };
                backend.compile_module(&module, &cg).unwrap_or_else(|e| panic!("{kind:?}: {e}"))
            };
            let (serial, serial_stats) = compile(Threads::default());
            assert_eq!(serial_stats.threads, 1);
            assert_eq!(serial_stats.functions, defined);
            for budget in [2, 3, 8, 8] {
                let threads = Threads::new(budget);
                let (parallel, stats) = compile(threads.clone());
                assert!(parallel.bytes == serial.bytes, "{kind:?} {}: object differs with {budget} threads", opt.name());
                assert!(stats.asm == serial_stats.asm, "{kind:?} {}: listing differs with {budget} threads", opt.name());
                assert_eq!(stats.functions, defined);
                assert_eq!(stats.threads, budget, "{kind:?} {}", opt.name());
                // Every helper returned its token.
                assert_eq!(threads.free(), budget - 1);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn profile_reports_phases_passes_and_functions() {
    let dir = work_dir("profile");
    std::fs::write(dir.join("unit.c"), many_functions(120, false)).unwrap();
    std::fs::write(dir.join("large.c"), large_functions(3, 150)).unwrap();
    let o = frcc(&dir, &["--json", "profile", "unit.c", "-O2", "--runs", "3", "--top", "4"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let p: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(p["runs"], 3);
    assert_eq!(p["functions"], 121);
    // Serial by default: the times add up to the work.
    assert_eq!((p["optimize_threads"].as_u64(), p["codegen_threads"].as_u64()), (Some(1), Some(1)));
    for phase in ["preprocess", "parse", "sema", "irgen", "optimize", "codegen", "total"] {
        let ph = &p["phases"][phase];
        let (a, b, c) = (ph["min_ms"].as_f64().unwrap(), ph["median_ms"].as_f64().unwrap(), ph["max_ms"].as_f64().unwrap());
        assert!(a <= b && b <= c, "{phase}: {ph}");
    }
    assert!(p["phases"]["total"]["min_ms"].as_f64().unwrap() > 0.0);
    // One entry per pass name, in the order of their first run
    // (simplify-cfg runs three times per round, the scalar passes in three
    // rounds; `builtins` once, first, then `globaldce`, which runs again
    // after `inline` and `ipcp`).
    let names: Vec<&str> = p["passes"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["builtins", "globaldce", "simplify-cfg", "sroa", "mem2reg", "instcombine", "const-fold", "sccp", "dead-params", "cse", "select-form", "dse", "dce", "inline", "ipcp", "licm", "strength-reduce", "unroll", "iv-widen", "unroll-partial", "vectorize", "rotate", "promote"]);
    let pass_sum: f64 = p["passes"].as_array().unwrap().iter().map(|x| x["ms"].as_f64().unwrap()).sum();
    assert!(pass_sum > 0.0 && pass_sum <= p["phases"]["optimize"]["max_ms"].as_f64().unwrap() * 1.05, "{pass_sum} vs {}", p["phases"]["optimize"]);
    // The function that calls all others is the largest one.
    for list in ["slowest_to_optimize", "slowest_to_compile"] {
        let v = p[list].as_array().unwrap();
        assert_eq!(v.len(), 4, "{list}");
        assert_eq!(v[0]["name"], "unit", "{list}: {v:?}");
        assert!(v.windows(2).all(|w| w[0]["ms"].as_f64() >= w[1]["ms"].as_f64()), "{list} is sorted");
    }
    // Text output, threads, -O0 (no passes), errors.
    let o = frcc(&dir, &["profile", "large.c", "-j", "3", "--runs", "1", "--backend", "franker-native"]);
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(text.contains("Threads: optimizer 1, code generation 3") && text.contains("slowest to compile") && !text.contains("pass   "), "{text}");
    assert_eq!(frcc(&dir, &["profile", "unit.c", "--runs", "0"]).status.code(), Some(2));
    std::fs::write(dir.join("bad.c"), "int f(void) { return x; }\n").unwrap();
    let o = frcc(&dir, &["profile", "bad.c"]);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(stderr(&o).matches("error:").count(), 1, "diagnostics are printed once: {}", stderr(&o));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Functions nothing can reach (unused `static inline` functions: what a
/// header-heavy unit mostly consists of, 1,079 of them in OpenSSL's
/// `ssl/ssl_utst.c`) are removed before the first cleanup
/// (`docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md` §5.1, C1a). At every
/// optimizing level each costs exactly one pass run (`builtins`, which
/// comes first), and the object is byte for byte the one of the unit
/// without them. A reachable `static` function that an unreachable one also
/// calls stays.
#[test]
fn unreachable_functions_are_removed_before_the_first_cleanup() {
    const N: u64 = 300;
    let live = "static int used(int x) { int a[4] = { x, x + 1, x + 2, x + 3 }; int s = 0; for (int i = 0; i < 4; i++) s += a[i] * a[i]; return s; }\n\
                int live(int x) { return used(x) * 2; }\n\
                int (*keep(void))(int) { return used; }\n";
    let mut dead = String::new();
    for k in 0..N {
        let prev = if k == 0 { "used(x)".to_string() } else { format!("d{}(x)", k - 1) };
        writeln!(dead, "static inline int d{k}(int x) {{ struct {{ int a, b; }} t = {{ x, x + {k} }}; return t.a * t.b + {prev}; }}").unwrap();
    }
    let root = work_dir("unreachable");
    let (with, without) = (root.join("with"), root.join("without"));
    for (d, text) in [(&with, format!("{live}{dead}")), (&without, live.to_string())] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("unit.c"), text).unwrap();
    }
    let runs = |dir: &Path, flags: &[&str]| -> u64 {
        let mut args = vec!["--json", "stats", "unit.c"];
        args.extend_from_slice(flags);
        let o = frcc(dir, &args);
        assert!(o.status.success(), "frcc {args:?}:\n{}", stderr(&o));
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).expect("stats json");
        v["pass_runs"].as_u64().unwrap()
    };
    for backend in BACKENDS {
        for opt in ["-O1", "-O2", "-O3", "-Os"] {
            let flags = ["--target", "x86_64-unknown-linux-gnu", "--backend", backend, opt, "-j", "1"];
            assert_eq!(runs(&with, &flags), runs(&without, &flags) + N, "{backend} {opt}");
            let (a, b) = (object(&with, "unit.c", &flags), object(&without, "unit.c", &flags));
            assert!(a == b, "{backend} {opt}: the object depends on the unreachable functions");
            // `used` is reachable (its address is returned), so it stays.
            assert!(a.windows(6).any(|w| w == b"\0used\0"), "{backend} {opt}: `used` is missing");
        }
    }
}

//! Parallel builds (`frcc build -j N`): the objects, the executable, the
//! diagnostics and the exit status must not depend on the number of jobs,
//! a failing translation unit must not disturb the others, and a build
//! that failed must leave nothing behind that a later build could trip
//! over.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

/// A fresh, empty directory for one test.
fn work_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-parallel-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run `frcc` in `dir` (so that diagnostics show relative paths).
fn frcc(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_frcc"))
        .current_dir(dir)
        .env("FRC_INCLUDE_DIR", repo_root().join("lib/include"))
        .env("NO_COLOR", "1")
        .args(args)
        .output()
        .expect("run frcc")
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn write(dir: &Path, name: &str, text: &str) {
    std::fs::write(dir.join(name), text).unwrap();
}

/// Names of the files in `dir` with the given extension, sorted.
fn files_with_extension(dir: &Path, ext: &str) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == ext))
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// The end-to-end programs a backend can compile, copied into `dir`.
fn copy_programs(dir: &Path, backend: &str) -> Vec<String> {
    let mut names = Vec::new();
    for e in std::fs::read_dir(repo_root().join("tests/programs")).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_none_or(|e| e != "c") {
            continue;
        }
        let text = std::fs::read_to_string(&p).unwrap();
        // `// BACKEND: franker-native` marks programs Cranelift refuses.
        if backend == "cranelift" && text.lines().any(|l| l.starts_with("// BACKEND:")) {
            continue;
        }
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        write(dir, &name, &text);
        names.push(name);
    }
    names.sort();
    assert!(names.len() >= 15, "expected the end-to-end programs, found {names:?}");
    names
}

/// Build `inputs` with `-c` and return the bytes of every object, by name.
fn objects(dir: &Path, flags: &[&str], inputs: &[String]) -> Vec<(String, Vec<u8>)> {
    for o in files_with_extension(dir, "o") {
        std::fs::remove_file(dir.join(o)).unwrap();
    }
    let mut args = vec!["build", "-c"];
    args.extend_from_slice(flags);
    args.extend(inputs.iter().map(String::as_str));
    let out = frcc(dir, &args);
    assert!(out.status.success(), "frcc {args:?} failed:\n{}", stderr(&out));
    assert_eq!(stderr(&out), "", "frcc {args:?} printed diagnostics");
    files_with_extension(dir, "o").into_iter().map(|n| (n.clone(), std::fs::read(dir.join(n)).unwrap())).collect()
}

#[test]
fn objects_do_not_depend_on_the_number_of_jobs() {
    for (backend, opt) in [("franker-native", "-O2"), ("cranelift", "-O2"), ("franker-native", "-O0"), ("cranelift", "-O0")] {
        let dir = work_dir(&format!("objects-{backend}{opt}"));
        let inputs = copy_programs(&dir, backend);
        let flags = |jobs: &'static str| vec!["--backend", backend, opt, "-j", jobs];
        let serial = objects(&dir, &flags("1"), &inputs);
        assert_eq!(serial.len(), inputs.len());
        // More jobs than units, fewer jobs than units, and the same build
        // twice: byte-identical objects every time.
        for jobs in ["2", "5", "64", "64"] {
            let parallel = objects(&dir, &flags(jobs), &inputs);
            for ((name, a), (_, b)) in serial.iter().zip(&parallel) {
                assert!(a == b, "{name} differs between -j1 and -j{jobs} ({backend} {opt})");
            }
        }
        // An object does not depend on the other units of the build or on
        // their order either.
        let mut reversed = inputs.clone();
        reversed.reverse();
        assert!(objects(&dir, &flags("3"), &reversed) == serial, "objects depend on the input order ({backend} {opt})");
        let alone = objects(&dir, &flags("3"), &inputs[4..5]);
        assert!(alone[0] == serial[4], "{} differs when compiled alone ({backend} {opt})", inputs[4]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn the_executable_does_not_depend_on_the_number_of_jobs() {
    let dir = work_dir("exe");
    write(&dir, "main.c", "#include <stdio.h>\nint a(int); int b(int); int c(int);\nint main(void) { printf(\"%d\\n\", a(3) + b(4) + c(5)); return 0; }\n");
    write(&dir, "a.c", "int a(int x) { return x * 2; }\n");
    write(&dir, "b.c", "static int twice(int x) { return x + x; }\nint b(int x) { return twice(x) + 5; }\n");
    write(&dir, "c.c", "int c(int x) { int s = 0; for (int i = 0; i < x; i++) s += i; return s; }\n");
    for backend in ["cranelift", "franker-native"] {
        let build = |jobs: &str, out: &str| {
            let o = frcc(&dir, &["build", "--backend", backend, "-O2", "-j", jobs, "main.c", "a.c", "b.c", "c.c", "-o", out]);
            assert!(o.status.success(), "{}", stderr(&o));
            std::fs::read(dir.join(out)).unwrap()
        };
        let serial = build("1", "serial");
        for jobs in ["2", "4", "16"] {
            assert!(build(jobs, "parallel") == serial, "executable differs between -j1 and -j{jobs} ({backend})");
        }
        let run = Command::new(dir.join("parallel")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&run.stdout), "29\n");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Twelve units: correct ones, warnings, semantic and syntax errors, a
/// missing header, a unit nested beyond the limit and one that is not
/// valid UTF-8 (an I/O-class failure, exit status 3).
fn mixed_units(dir: &Path) -> Vec<&'static str> {
    write(dir, "ok1.c", "int ok1(void) { return 1; }\n");
    write(dir, "warn1.c", "int warn1(void) { int x = \"str\"; return x; }\n");
    write(dir, "err1.c", "int err1(void) { return undeclared1; }\nint err1b(void) { return also_undeclared; }\n");
    write(dir, "ok2.c", "int ok2(int x) { return x + 2; }\n");
    write(dir, "syntax.c", "int syntax(void) { return 0 }\nint after(void) { return (1; }\n");
    write(dir, "header.c", "#include \"no_such_header.h\"\nint header(void) { return 3; }\n");
    write(dir, "deep.c", &format!("int deep(void) {{ return {}1{}; }}\n", "(".repeat(100_000), ")".repeat(100_000)));
    write(dir, "ok3.c", "double ok3(double x) { return x * 0.5; }\n");
    std::fs::write(dir.join("binary.c"), b"int binary(void) { return 1; }\n\xff\xfe\n").unwrap();
    write(dir, "err2.c", "struct S; int err2(struct S s) { return s.x; }\n");
    write(dir, "warn2.c", "char *warn2(void) { return 7; }\n");
    write(dir, "ok4.c", "int ok4(void) { return 4; }\n");
    vec!["ok1.c", "warn1.c", "err1.c", "ok2.c", "syntax.c", "header.c", "deep.c", "ok3.c", "binary.c", "err2.c", "warn2.c", "ok4.c"]
}

#[test]
fn diagnostics_do_not_depend_on_the_number_of_jobs() {
    let dir = work_dir("diagnostics");
    let units = mixed_units(&dir);
    for json in [false, true] {
        let run = |jobs: &str| {
            let mut args = if json { vec!["--json"] } else { vec![] };
            args.extend_from_slice(&["build", "-c", "-j", jobs]);
            args.extend_from_slice(&units);
            frcc(&dir, &args)
        };
        let serial = run("1");
        let text = stderr(&serial);
        // The worst failure decides the exit status: 3 (I/O) beats 1.
        assert_eq!(serial.status.code(), Some(3), "{text}");
        // Every failing unit is reported, in the order of the command
        // line, and the units after a failure are still compiled.
        let needles = ["warn1.c", "undeclared1", "also_undeclared", "expected ';'", "expected ')'", "no_such_header.h", "nesting is too deep", "binary.c", "err2.c", "warn2.c"];
        let mut from = 0;
        for n in needles {
            let at = text[from..].find(n).unwrap_or_else(|| panic!("'{n}' missing or out of order in:\n{text}"));
            from += at;
        }
        // The megabyte-long line of deep.c is not echoed.
        assert!(text.len() < 20_000, "{} bytes of diagnostics", text.len());
        for jobs in ["2", "3", "7", "12", "64", "12", "12"] {
            let parallel = run(jobs);
            assert_eq!(parallel.status.code(), Some(3), "-j{jobs}");
            assert!(stderr(&parallel) == text, "diagnostics differ between -j1 and -j{jobs} (json: {json}):\n--- -j1\n{text}\n--- -j{jobs}\n{}", stderr(&parallel));
            assert!(parallel.stdout.is_empty());
        }
        // All or nothing: a failed build writes no object at all.
        assert_eq!(files_with_extension(&dir, "o"), Vec::<String>::new());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_build_leaves_nothing_behind_and_the_next_one_succeeds() {
    let dir = work_dir("recovery");
    // Temporary objects of the link step go to a directory of our own, so
    // that leftovers are visible.
    let tmp = dir.join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let build = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_frcc"))
            .current_dir(&dir)
            .env("FRC_INCLUDE_DIR", repo_root().join("lib/include"))
            .env("TMPDIR", &tmp)
            .arg("build")
            .args(args)
            .output()
            .unwrap()
    };
    let leftovers = || std::fs::read_dir(&tmp).unwrap().count();
    let units: Vec<String> = (0..8).map(|i| format!("u{i}.c")).collect();
    let mut args: Vec<&str> = vec!["-j", "4", "-o", "prog"];
    args.extend(units.iter().map(String::as_str));
    for i in 0..8 {
        write(&dir, &units[i], &format!("int u{i}(void) {{ return {i}; }}\n"));
    }
    write(&dir, "u0.c", "#include <stdio.h>\nint u1(void); int u5(void); int u7(void);\nint main(void) { printf(\"%d\\n\", u1() + u5() + u7()); return 0; }\n");

    // 1. Two of eight units are broken: compile errors, nothing written.
    write(&dir, "u5.c", "int u5(void) { return missing_name; }\n");
    write(&dir, "u2.c", "int u2(void) { return 2 +; }\n");
    let o = build(&args);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(stderr(&o).find("u2.c").unwrap() < stderr(&o).find("u5.c").unwrap());
    assert!(!dir.join("prog").exists());
    assert_eq!(leftovers(), 0);

    // 2. One fixed, one still broken.
    write(&dir, "u2.c", "int u2(void) { return 2; }\n");
    let o = build(&args);
    assert_eq!(o.status.code(), Some(1));
    assert!(!stderr(&o).contains("u2.c") && stderr(&o).contains("u5.c"), "{}", stderr(&o));
    assert!(!dir.join("prog").exists());

    // 3. Everything compiles but the link fails (u7 is gone): exit 4, no
    //    temporary objects left.
    write(&dir, "u5.c", "int u5(void) { return 5; }\n");
    write(&dir, "u7.c", "int renamed(void) { return 7; }\n");
    let o = build(&args);
    assert_eq!(o.status.code(), Some(4), "{}", stderr(&o));
    assert_eq!(leftovers(), 0);

    // 4. Fixed: the build succeeds and the program runs.
    write(&dir, "u7.c", "int u7(void) { return 7; }\n");
    let o = build(&args);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert_eq!(stderr(&o), "");
    assert_eq!(leftovers(), 0);
    let run = Command::new(dir.join("prog")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&run.stdout), "13\n");

    // 5. With -c a failure keeps the objects of an earlier good build
    //    untouched (nothing is written, nothing is deleted).
    let mut c_args: Vec<&str> = vec!["-c", "-j", "8"];
    c_args.extend(units.iter().map(String::as_str));
    assert_eq!(build(&c_args).status.code(), Some(0));
    let good: Vec<Vec<u8>> = units.iter().map(|u| std::fs::read(dir.join(u).with_extension("o")).unwrap()).collect();
    write(&dir, "u3.c", "int u3(void) { return }\n");
    write(&dir, "u4.c", "int u4(void) { return 44; }\n");
    assert_eq!(build(&c_args).status.code(), Some(1));
    let after: Vec<Vec<u8>> = units.iter().map(|u| std::fs::read(dir.join(u).with_extension("o")).unwrap()).collect();
    assert!(good == after, "a failed -c build modified existing objects");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn job_count_and_output_clashes_are_usage_errors() {
    let dir = work_dir("usage");
    write(&dir, "a.c", "int a(void) { return 1; }\n");
    write(&dir, "b.c", "int b(void) { return 2; }\n");
    for bad in ["0", "-1", "many", ""] {
        let o = frcc(&dir, &["build", "-c", "-j", bad, "a.c"]);
        assert_eq!(o.status.code(), Some(2), "-j '{bad}': {}", stderr(&o));
    }
    assert!(stderr(&frcc(&dir, &["build", "-c", "-j", "0", "a.c"])).contains("the number of jobs must be at least 1"));
    // Two units that would be written to the same object file.
    for pair in [["a.c", "a.c"], ["a.c", "./a.c"]] {
        let o = frcc(&dir, &["build", "-c", "b.c", pair[0], pair[1]]);
        assert_eq!(o.status.code(), Some(2), "{pair:?}");
        assert!(stderr(&o).contains("would both be compiled to"), "{}", stderr(&o));
    }
    assert_eq!(files_with_extension(&dir, "o"), Vec::<String>::new());
    // The job count is clamped to the number of units and reported.
    let o = frcc(&dir, &["--json", "build", "-c", "-j", "64", "--stats", "a.c", "b.c"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let stats: serde_json::Value = serde_json::from_slice(&o.stdout).expect("stats json");
    assert_eq!(stats["jobs"], 2);
    assert_eq!(stats["units"].as_array().unwrap().len(), 2);
    let o = frcc(&dir, &["-v", "build", "-c", "a.c", "b.c", "-j", "1"]);
    assert!(stderr(&o).contains("compiling 2 file(s) with 1 job(s)"), "{}", stderr(&o));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Valid programs nested close to the limit of 2048 levels.
fn deep_units(dir: &Path) -> Vec<String> {
    let n = 1900;
    let rep = |s: &str, n: usize| s.repeat(n);
    let shapes = [
        ("parens", format!("int parens(int x) {{ return {}x{}; }}", rep("(", n), rep(")", n))),
        ("unary", format!("int unary(int x) {{ return {}x; }}", rep("-", 1).repeat(1) + &rep(" -", n))),
        ("chain", format!("int chain(int x) {{ return {}; }}", vec!["x"; n].join(" + "))),
        ("logical", format!("int logical(int x) {{ return {}; }}", vec!["x"; n].join(" && "))),
        ("assign", format!("int assign(int x) {{ return {}1; }}", rep("x = ", n))),
        ("conditional", format!("int conditional(int x) {{ return {}2; }}", rep("x ? 1 : ", n))),
        ("member", format!("struct S {{ struct S *n; int v; }};\nint member(struct S *p) {{ return p{}->v; }}", rep("->n", n))),
        ("calls", format!("int g(int);\nint calls(int x) {{ return {}x{}; }}", rep("g(", n / 2), rep(")", n / 2))),
        ("blocks", format!("int blocks(int x) {{ {}x++;{} return x; }}", rep("{", n), rep("}", n))),
        ("ifs", format!("int ifs(int x) {{ {}x++; return x; }}", rep("if (x) ", n))),
        ("elseif", format!("int elseif(int x) {{ {}x = 0; return x; }}", (0..n).map(|i| format!("if (x == {i}) x += {i}; else ")).collect::<String>())),
        ("loops", format!("int loops(int x) {{ {}x--; return x; }}", rep("while (x) ", n))),
        ("cases", format!("int cases(int x) {{ switch (x) {{ {}x = 1; }} return x; }}", (0..n).map(|i| format!("case {i}: ")).collect::<String>())),
        ("pointers", format!("int pointers(void) {{ int {}p = 0; return p == 0; }}", rep("*", n))),
        ("arrays", format!("int arrays{};\nunsigned long size(void) {{ return sizeof arrays; }}", rep("[1]", n))),
        ("init", format!("int init{} = {}1{};", rep("[1]", n), rep("{", n), rep("}", n))),
        ("structs", format!("{}int x;{}", rep("struct {", n), rep("} m;", n))),
    ];
    shapes
        .into_iter()
        .map(|(name, text)| {
            let file = format!("{name}.c");
            write(dir, &file, &(text + "\n"));
            file
        })
        .collect()
}

#[test]
fn workers_accept_the_same_nesting_as_the_single_file_commands() {
    // Regression: workers used to run on 2 MiB stacks while `emit-object`
    // ran on the main thread, so `build` aborted (stack overflow, taking
    // every other unit with it) on files that `emit-object` compiled.
    let dir = work_dir("deep");
    let units = deep_units(&dir);
    for (backend, opt) in [("cranelift", "-O0"), ("cranelift", "-O2"), ("franker-native", "-O0"), ("franker-native", "-O2")] {
        let mut args = vec!["build", "-c", "-j", "4", "--verify-ir", "--backend", backend, opt];
        args.extend(units.iter().map(String::as_str));
        let o = frcc(&dir, &args);
        assert_eq!(o.status.code(), Some(0), "{backend} {opt}:\n{}", stderr(&o).chars().take(2000).collect::<String>());
        assert_eq!(files_with_extension(&dir, "o").len(), units.len());
        // The same file through a single-file command: the same object.
        for u in [&units[0], &units[8]] {
            let o = frcc(&dir, &["emit-object", "--backend", backend, opt, u, "-o", "single.obj"]);
            assert_eq!(o.status.code(), Some(0), "emit-object {u}: {}", stderr(&o));
            assert!(std::fs::read(dir.join("single.obj")).unwrap() == std::fs::read(dir.join(u).with_extension("o")).unwrap(), "{u}: build and emit-object disagree");
        }
    }
    // One level too many is an error for both commands, not a crash.
    write(&dir, "over.c", &format!("int over(int x) {{ return {}x{}; }}\n", "(".repeat(2100), ")".repeat(2100)));
    for args in [vec!["build", "-c", "over.c", "parens.c"], vec!["emit-object", "over.c", "-o", "over.obj"], vec!["emit-ir", "over.c"], vec!["analyze", "over.c"]] {
        let o = frcc(&dir, &args);
        assert_eq!(o.status.code(), Some(1), "{args:?}");
        let text = String::from_utf8_lossy(&o.stderr).into_owned() + &String::from_utf8_lossy(&o.stdout);
        assert_eq!(text.matches("nesting is too deep here (the limit is 2048 levels)").count(), 1, "{args:?}: {text}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn driver_messages_about_units_are_printed_in_input_order() {
    // Regression: the "using cranelift" message of `--backend auto` was
    // printed by the worker that compiled the unit, i.e. in completion
    // order. Units of very different size make that order vary.
    let dir = work_dir("notes");
    let units: Vec<String> = (0..16).map(|i| format!("n{i}.c")).collect();
    for (i, u) in units.iter().enumerate() {
        let body: String = (0..(16 - i) * 40).map(|k| format!("int n{i}_{k}(int x) {{ return x * {k} + {i}; }}\n")).collect();
        write(&dir, u, &body);
    }
    let expected: Vec<String> = units.iter().map(|u| format!("frcc: {u}: franker-native: franker-native supports only x86_64 targets (got 'aarch64-unknown-linux-gnu'); using cranelift")).collect();
    for jobs in ["1", "4", "16", "16", "16"] {
        let mut args = vec!["-v", "build", "-c", "--backend", "auto", "--target", "aarch64-unknown-linux-gnu", "-j", jobs];
        args.extend(units.iter().map(String::as_str));
        let o = frcc(&dir, &args);
        assert!(o.status.success(), "{}", stderr(&o));
        let text = stderr(&o);
        let notes: Vec<&str> = text.lines().filter(|l| l.contains("using cranelift")).collect();
        assert_eq!(notes, expected, "-j{jobs}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

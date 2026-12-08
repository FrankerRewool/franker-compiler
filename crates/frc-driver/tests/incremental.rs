//! `frcc build --incremental`: an object taken from the cache must be the
//! object a fresh compilation produces, with the same diagnostics, after
//! any change to the source, a header, the options or the compiler; the
//! cache must survive concurrent builds and damaged files.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn work_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-incremental-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("src")).unwrap();
    d
}

fn run(exe: &Path, dir: &Path, args: &[&str]) -> Output {
    run_env(exe, dir, &[], args)
}

fn run_env(exe: &Path, dir: &Path, envs: &[(&str, &str)], args: &[&str]) -> Output {
    let mut attempts = 0;
    loop {
        let r = Command::new(exe)
            .current_dir(dir.join("src"))
            .env("FRC_INCLUDE_DIR", repo_root().join("lib/include"))
            .env("FRCC_CACHE_DIR", dir.join("cache"))
            .env("NO_COLOR", "1")
            .env_remove("FRCC_DISABLE_PASSES")
            .envs(envs.iter().copied())
            .args(args)
            .output();
        match r {
            // A copied executable can be "busy" for a moment: a test on
            // another thread may have forked while the copy was open for
            // writing, and the child holds that descriptor until it execs.
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 50 => {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            r => return r.expect("run frcc"),
        }
    }
}

fn frcc(dir: &Path, args: &[&str]) -> Output {
    run(Path::new(env!("CARGO_BIN_EXE_frcc")), dir, args)
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn write(dir: &Path, name: &str, text: &str) {
    let p = dir.join("src").join(name);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// One build of `units` with `-c`: (cache state of every unit, object
/// bytes of every unit, stderr, exit status).
struct Build {
    cache: Vec<String>,
    objects: Vec<Vec<u8>>,
    stderr: String,
    status: Option<i32>,
}

fn build_with(exe: &Path, dir: &Path, flags: &[&str], units: &[&str]) -> Build {
    build_env(exe, dir, &[], flags, units)
}

fn build_env(exe: &Path, dir: &Path, envs: &[(&str, &str)], flags: &[&str], units: &[&str]) -> Build {
    for u in units {
        let _ = std::fs::remove_file(dir.join("src").join(Path::new(u).with_extension("o")));
    }
    let mut args = vec!["build", "-c", "--stats"];
    args.extend_from_slice(flags);
    args.extend_from_slice(units);
    // `--json` changes how diagnostics look, so it is only used when the
    // test asks for it; text-mode statistics have an "object cache" line.
    let json = flags.contains(&"--json");
    let o = run_env(exe, dir, envs, &args);
    let status = o.status.code();
    let objects: Vec<Vec<u8>> = units.iter().map(|u| std::fs::read(dir.join("src").join(Path::new(u).with_extension("o"))).unwrap_or_default()).collect();
    let cache = if status == Some(0) {
        if json {
            let v: serde_json::Value = serde_json::from_slice(&o.stdout).expect("stats json");
            v["units"].as_array().unwrap().iter().map(|u| u["cache"].as_str().unwrap().to_string()).collect()
        } else {
            String::from_utf8_lossy(&o.stdout).lines().filter_map(|l| l.strip_prefix("  object cache             : ")).map(str::to_string).collect()
        }
    } else {
        Vec::new()
    };
    Build { cache, objects, stderr: stderr(&o), status }
}

fn build(dir: &Path, flags: &[&str], units: &[&str]) -> Build {
    build_with(Path::new(env!("CARGO_BIN_EXE_frcc")), dir, flags, units)
}

/// Build with the cache and without it: the objects and the diagnostics
/// must be identical. Returns the cache states.
fn check(dir: &Path, flags: &[&str], units: &[&str]) -> Vec<String> {
    let mut with = flags.to_vec();
    with.push("--incremental");
    let cached = build(dir, &with, units);
    let fresh = build(dir, flags, units);
    assert_eq!(cached.status, fresh.status, "exit status differs ({flags:?}):\n{}\n---\n{}", cached.stderr, fresh.stderr);
    assert_eq!(cached.stderr, fresh.stderr, "diagnostics differ ({flags:?}, cache {:?})", cached.cache);
    for (k, u) in units.iter().enumerate() {
        assert!(cached.objects[k] == fresh.objects[k], "{u}: the object from the cache ({:?}) differs from a fresh compilation ({flags:?})", cached.cache.get(k));
    }
    assert!(fresh.cache.iter().all(|c| c == "off"));
    cached.cache
}

fn states(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn every_change_that_matters_invalidates_and_nothing_else_does() {
    let dir = work_dir("invalidate");
    let units = ["main.c", "other.c"];
    for backend in ["cranelift", "franker-native"] {
        let _ = std::fs::remove_dir_all(dir.join("cache"));
        write(&dir, "inc/config.h", "#ifndef CONFIG_H\n#define CONFIG_H\n#define SCALE 3\n#include \"detail.h\"\n#endif\n");
        write(&dir, "inc/detail.h", "static int scale(int x) { return x * SCALE; }\n");
        write(&dir, "main.c", "#include <stdio.h>\n#include \"config.h\"\nint other(int);\nint main(void) { printf(\"%d\\n\", scale(other(14))); return 0; }\n");
        write(&dir, "other.c", "/* other */\nint other(int x) { return x + 1; }\n");
        let flags = ["--backend", backend, "-I", "inc"];
        let check = |extra: &[&str]| {
            let mut f = flags.to_vec();
            f.extend_from_slice(extra);
            check(&dir, &f, &units)
        };
        assert_eq!(check(&[]), states(&["miss", "miss"]), "{backend}: cold");
        assert_eq!(check(&[]), states(&["direct", "direct"]), "{backend}: warm");
        // A change the compiler proper does not see: found after
        // preprocessing, then directly.
        write(&dir, "other.c", "/* other, edited */\nint other(int x) { return x + 1; }\n");
        assert_eq!(check(&[]), states(&["direct", "preprocessed"]), "{backend}: comment");
        assert_eq!(check(&[]), states(&["direct", "direct"]), "{backend}: comment, again");
        // A real change of the source.
        write(&dir, "other.c", "/* other, edited */\nint other(int x) { return x + 2; }\n");
        assert_eq!(check(&[]), states(&["direct", "miss"]), "{backend}: source");
        // Back to an earlier version: still in the cache.
        write(&dir, "other.c", "/* other */\nint other(int x) { return x + 1; }\n");
        assert_eq!(check(&[]), states(&["direct", "direct"]), "{backend}: source reverted");
        // A header two levels down.
        write(&dir, "inc/detail.h", "static int scale(int x) { return x * SCALE + 1; }\n");
        assert_eq!(check(&[]), states(&["miss", "direct"]), "{backend}: nested header");
        // A header that is only touched (same content).
        let detail = std::fs::read(dir.join("src/inc/detail.h")).unwrap();
        std::fs::write(dir.join("src/inc/detail.h"), &detail).unwrap();
        assert_eq!(check(&[]), states(&["direct", "direct"]), "{backend}: touched header");
        // A header appears earlier on the search path and shadows the old
        // one: same source, same old headers, different program.
        // (`"config.h"` from main.c is looked for next to main.c first.)
        write(&dir, "config.h", "#define SCALE 100\n#include \"detail.h\"\n");
        assert_eq!(check(&[]), states(&["miss", "direct"]), "{backend}: shadowing header");
        assert_eq!(check(&[]), states(&["direct", "direct"]), "{backend}: shadowing header, again");
        std::fs::remove_file(dir.join("src/config.h")).unwrap();
        assert_eq!(check(&[]), states(&["direct", "direct"]), "{backend}: shadowing header removed");
        // A file in a place that is never searched for that directive
        // (`"detail.h"` from inc/config.h is found next to config.h).
        write(&dir, "detail.h", "static int scale(int x) { return x * SCALE * 100; }\n");
        assert_eq!(check(&[]), states(&["direct", "direct"]), "{backend}: irrelevant file");
        std::fs::remove_file(dir.join("src/detail.h")).unwrap();
        // Options.
        assert_eq!(check(&["-DSCALE_UNUSED=1"]), states(&["miss", "miss"]), "{backend}: -D");
        assert_eq!(check(&["-O2"]), states(&["miss", "miss"]), "{backend}: -O2");
        assert_eq!(check(&["-O2"]), states(&["direct", "direct"]), "{backend}: -O2 again");
        assert_eq!(check(&["--no-pic"]), states(&["miss", "miss"]), "{backend}: --no-pic");
        // (Cranelift's code is the same with --shared-pic; the key does not
        // depend on what a backend makes of an option.)
        assert_eq!(check(&["--shared-pic"]), states(&["miss", "miss"]), "{backend}: --shared-pic");
        assert_eq!(check(&["--shared-pic"]), states(&["direct", "direct"]), "{backend}: --shared-pic again");
        assert_eq!(check(&["-O2", "-m", "avx2"]), states(&["miss", "miss"]), "{backend}: -m avx2");
        assert_eq!(check(&["-O2", "-m", "avx2"]), states(&["direct", "direct"]), "{backend}: -m avx2 again");
        assert_eq!(check(&["-w"]), states(&["miss", "miss"]), "{backend}: -w");
        // The job count is not part of the key.
        assert_eq!(check(&["-j", "1"]), states(&["direct", "direct"]), "{backend}: -j1");
        assert_eq!(check(&["-j", "7"]), states(&["direct", "direct"]), "{backend}: -j7");
        // The program built from cached objects runs.
        let mut args = vec!["build", "--incremental", "-o", "prog"];
        args.extend_from_slice(&flags);
        args.extend_from_slice(&units);
        let o = frcc(&dir, &args);
        assert!(o.status.success(), "{}", stderr(&o));
        let out = Command::new(dir.join("src/prog")).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "46\n", "{backend}");
    }
    // The cache now holds franker-native objects of these sources only
    // (it was emptied before that round): Cranelift must not get them.
    let a = check(&dir, &["--backend", "cranelift", "-I", "inc"], &units);
    let b = check(&dir, &["--backend", "franker-native", "-I", "inc"], &units);
    assert_eq!((a, b), (states(&["miss", "miss"]), states(&["direct", "direct"])));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Regression: `FRCC_DISABLE_PASSES` changes the generated code but was not
/// part of the key, so a build with passes left out got the objects of a
/// build with all of them.
#[test]
fn passes_left_out_through_the_environment_are_part_of_the_key() {
    let dir = work_dir("disabled-passes");
    write(&dir, "main.c", "static int sq(int x) { return x * x; }\nint f(int y) { int s = 0; for (int i = 0; i < y; i++) s += sq(i); return s; }\n");
    let exe = Path::new(env!("CARGO_BIN_EXE_frcc"));
    for (backend, pass) in [("cranelift", "inline"), ("franker-native", "inline"), ("franker-native", "short-branches")] {
        let _ = std::fs::remove_dir_all(dir.join("cache"));
        let flags = ["--backend", backend, "-O2", "--incremental"];
        let all = build_env(exe, &dir, &[], &flags, &["main.c"]);
        let env = [("FRCC_DISABLE_PASSES", pass)];
        let fewer = build_env(exe, &dir, &env, &flags, &["main.c"]);
        let fresh = build_env(exe, &dir, &env, &flags[..3], &["main.c"]);
        assert_eq!((all.status, fewer.status), (Some(0), Some(0)), "{}{}", all.stderr, fewer.stderr);
        assert_eq!(fewer.cache, states(&["miss"]), "{backend} without {pass}");
        assert!(fewer.objects == fresh.objects, "{backend} without {pass}: the cached object is not a fresh one");
        assert!(fewer.objects != all.objects, "{backend}: leaving out {pass} changes nothing in this test");
        let again = build_env(exe, &dir, &env, &flags, &["main.c"]);
        assert_eq!(again.cache, states(&["direct"]), "{backend} without {pass}, again");
        // The order of the names does not matter.
        let env2 = [("FRCC_DISABLE_PASSES", &*format!(" {pass} ,{pass}"))];
        assert_eq!(build_env(exe, &dir, &env2, &flags, &["main.c"]).cache, states(&["direct"]), "{backend}: same set of passes");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_header_that_becomes_a_link_to_another_is_noticed() {
    let dir = work_dir("symlink");
    write(&dir, "one.h", "#pragma once\nint one(void);\n");
    write(&dir, "two.h", "#pragma once\nint one(void);\n");
    write(&dir, "main.c", "#include \"one.h\"\n#include \"two.h\"\nint main(void) { return 0; }\n");
    assert_eq!(check(&dir, &[], &["main.c"]), states(&["miss"]));
    assert_eq!(check(&dir, &[], &["main.c"]), states(&["direct"]));
    std::fs::remove_file(dir.join("src/two.h")).unwrap();
    std::os::unix::fs::symlink("one.h", dir.join("src/two.h")).unwrap();
    // Same content at the same path, but now the second include is
    // skipped (the declaration appears once): not a hit.
    assert_eq!(check(&dir, &[], &["main.c"]), states(&["miss"]));
    assert_eq!(check(&dir, &[], &["main.c"]), states(&["direct"]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn diagnostics_are_replayed_and_failures_are_never_cached() {
    let dir = work_dir("diagnostics");
    write(&dir, "warn.c", "int f(int *p) { int *q = 5; return *q + (p == 0); }\n#warning from the preprocessor\n");
    write(&dir, "bad.c", "int g(void) { return undeclared; }\n");
    for flags in [&[][..], &["--json"][..], &["-W"][..]] {
        let _ = std::fs::remove_dir_all(dir.join("cache"));
        let cold = check(&dir, flags, &["warn.c"]);
        let warm = check(&dir, flags, &["warn.c"]);
        if flags == ["-W"] {
            // Warnings as errors: a failure, compiled every time.
            assert!(cold.is_empty() && warm.is_empty(), "{flags:?}");
            let b = build(&dir, &["--incremental", "-W"], &["warn.c"]);
            assert!(b.stderr.contains("error"), "{}", b.stderr);
            continue;
        }
        assert_eq!((cold, warm), (states(&["miss"]), states(&["direct"])), "{flags:?}");
        let b = build(&dir, &[flags, &["--incremental"][..]].concat(), &["warn.c"]);
        assert!(b.stderr.contains("incompatible integer to pointer conversion") && b.stderr.contains("from the preprocessor"), "{flags:?}: {}", b.stderr);
    }
    // A change that only moves a warning: the excerpt and the column
    // change, so the cached text must not be used.
    let _ = std::fs::remove_dir_all(dir.join("cache"));
    check(&dir, &[], &["warn.c"]);
    write(&dir, "warn.c", "int f(int *p) {  int *q = 5; return *q + (p == 0); }\n#warning from the preprocessor\n");
    assert_eq!(check(&dir, &[], &["warn.c"]), states(&["miss"]));
    // An error: nothing stored, the unit fails the same way every time,
    // and the fixed unit compiles.
    for _ in 0..3 {
        let b = build(&dir, &["--incremental"], &["warn.c", "bad.c"]);
        assert_eq!(b.status, Some(1));
        assert!(b.stderr.contains("undeclared"), "{}", b.stderr);
        assert!(b.objects.iter().all(Vec::is_empty), "a failed build wrote an object");
    }
    write(&dir, "bad.c", "int g(void) { return 1; }\n");
    assert_eq!(check(&dir, &[], &["warn.c", "bad.c"]), states(&["direct", "miss"]));
    // The clock: never cached.
    write(&dir, "clock.c", "const char *when = __DATE__ \" \" __TIME__;\n");
    let b = build(&dir, &["--incremental"], &["clock.c"]);
    let b2 = build(&dir, &["--incremental"], &["clock.c"]);
    assert_eq!((b.cache, b2.cache), (states(&["uncacheable"]), states(&["uncacheable"])));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn another_compiler_does_not_reuse_these_objects() {
    let dir = work_dir("compiler");
    write(&dir, "a.c", "int a(int x) { return x * 7; }\n");
    assert_eq!(check(&dir, &[], &["a.c"]), states(&["miss"]));
    assert_eq!(check(&dir, &[], &["a.c"]), states(&["direct"]));
    // A rebuilt compiler: same version string, different executable.
    let copy = dir.join("frcc-rebuilt");
    std::fs::copy(env!("CARGO_BIN_EXE_frcc"), &copy).unwrap();
    let f = std::fs::File::options().write(true).open(&copy).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60)).unwrap();
    drop(f);
    let b = build_with(&copy, &dir, &["--incremental"], &["a.c"]);
    assert_eq!(b.cache, states(&["miss"]));
    let b = build_with(&copy, &dir, &["--incremental"], &["a.c"]);
    assert_eq!(b.cache, states(&["direct"]));
    // Both compilers keep their own objects.
    assert_eq!(check(&dir, &[], &["a.c"]), states(&["direct"]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn concurrent_builds_share_the_cache_safely() {
    let dir = work_dir("concurrent");
    let units: Vec<String> = (0..12).map(|i| format!("u{i}.c")).collect();
    for (i, u) in units.iter().enumerate() {
        let mut text = String::from("#include \"common.h\"\n");
        for f in 0..40 {
            text.push_str(&format!("int u{i}_f{f}(int x) {{ int s = COMMON; for (int j = 0; j < x; j++) s += j * {f}; return s; }}\n"));
        }
        write(&dir, u, &text);
    }
    write(&dir, "common.h", "#define COMMON 17\n");
    let names: Vec<&str> = units.iter().map(String::as_str).collect();
    // Reference objects, without the cache.
    let reference = build(&dir, &["-j", "1"], &names).objects;
    // Six processes build the same units into six output directories at
    // the same time, three times over, sharing one cache.
    for round in 0..3 {
        let children: Vec<_> = (0..6)
            .map(|p| {
                let out = dir.join(format!("out{p}"));
                let _ = std::fs::remove_dir_all(&out);
                std::fs::create_dir_all(&out).unwrap();
                for u in &units {
                    std::fs::copy(dir.join("src").join(u), out.join(u)).unwrap();
                }
                std::fs::copy(dir.join("src/common.h"), out.join("common.h")).unwrap();
                let mut args = vec!["build".to_string(), "-c".into(), "--incremental".into(), "-j".into(), "3".into()];
                args.extend(units.iter().cloned());
                Command::new(env!("CARGO_BIN_EXE_frcc"))
                    .current_dir(&out)
                    .env("FRC_INCLUDE_DIR", repo_root().join("lib/include"))
                    .env("FRCC_CACHE_DIR", dir.join("cache"))
                    .args(&args)
                    .spawn()
                    .unwrap()
            })
            .collect();
        for (p, mut c) in children.into_iter().enumerate() {
            assert!(c.wait().unwrap().success(), "round {round}, process {p}");
        }
        for p in 0..6 {
            for (k, u) in units.iter().enumerate() {
                let got = std::fs::read(dir.join(format!("out{p}")).join(Path::new(u).with_extension("o"))).unwrap();
                assert!(got == reference[k], "round {round}, process {p}: {u} differs from the reference");
            }
        }
    }
    // Different directories, different paths: each unit was compiled at
    // most once per directory; the cache is intact and has no leftovers.
    let o = frcc(&dir, &["--json", "cache", "verify"]);
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), stderr(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["removed"].as_array().unwrap().len(), 0);
    let o = frcc(&dir, &["--json", "cache", "stats"]);
    let st: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(st["temporary_files"], 0);
    assert_eq!(st["corrupt"], 0);
    let lookups = st["misses"].as_u64().unwrap() + st["direct_hits"].as_u64().unwrap() + st["preprocessed_hits"].as_u64().unwrap();
    assert_eq!(lookups, 3 * 6 * 12);
    // The objects depend on the file name only (a.c in out0 and in out1
    // are the same unit): after the first round every lookup hits.
    assert!(st["misses"].as_u64().unwrap() <= 6 * 12, "{st}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn damaged_cache_files_are_detected_and_replaced() {
    let dir = work_dir("damage");
    write(&dir, "a.c", "int a(int x) { return x * 7; }\n");
    write(&dir, "b.c", "int b(int x) { return x - 7; }\n");
    let units = ["a.c", "b.c"];
    assert_eq!(check(&dir, &[], &units), states(&["miss", "miss"]));
    // Damage every stored object (flip a byte in the middle).
    let objects_dir = dir.join("cache/v1/objects");
    let mut damaged = 0;
    for shard in std::fs::read_dir(&objects_dir).unwrap() {
        for f in std::fs::read_dir(shard.unwrap().path()).unwrap() {
            let p = f.unwrap().path();
            let mut bytes = std::fs::read(&p).unwrap();
            let mid = bytes.len() / 2;
            bytes[mid] ^= 0x40;
            std::fs::write(&p, bytes).unwrap();
            damaged += 1;
        }
    }
    assert_eq!(damaged, 2);
    // The build is still right: both compiled again.
    assert_eq!(check(&dir, &[], &units), states(&["miss", "miss"]));
    assert_eq!(check(&dir, &[], &units), states(&["direct", "direct"]));
    let o = frcc(&dir, &["--json", "cache", "stats"]);
    let st: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(st["corrupt"], 2, "{st}");
    // `cache verify` finds damage that no lookup has seen yet.
    let shard = std::fs::read_dir(&objects_dir).unwrap().next().unwrap().unwrap().path();
    let victim = std::fs::read_dir(&shard).unwrap().next().unwrap().unwrap().path();
    let len = std::fs::metadata(&victim).unwrap().len();
    std::fs::File::options().write(true).open(&victim).unwrap().set_len(len - 3).unwrap();
    let o = frcc(&dir, &["cache", "verify"]);
    assert_eq!(o.status.code(), Some(1), "damage is reported");
    assert!(String::from_utf8_lossy(&o.stdout).contains("removed damaged file"), "{}", String::from_utf8_lossy(&o.stdout));
    assert!(frcc(&dir, &["cache", "verify"]).status.success(), "and repaired");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cache_commands_report_clean_and_verify() {
    let dir = work_dir("commands");
    for i in 0..5 {
        write(&dir, &format!("u{i}.c"), &format!("int u{i}(int x) {{ return x * {i}; }}\n"));
    }
    let units = ["u0.c", "u1.c", "u2.c", "u3.c", "u4.c"];
    build(&dir, &["--incremental"], &units);
    build(&dir, &["--incremental"], &units);
    let stats = || -> serde_json::Value { serde_json::from_slice(&frcc(&dir, &["--json", "cache", "stats"]).stdout).unwrap() };
    let st = stats();
    assert_eq!((st["objects"].as_u64(), st["misses"].as_u64(), st["direct_hits"].as_u64(), st["stored"].as_u64()), (Some(5), Some(5), Some(5), Some(5)), "{st}");
    let text = String::from_utf8_lossy(&frcc(&dir, &["cache", "stats"]).stdout).into_owned();
    assert!(text.contains("Hit rate            : 50.0 %"), "{text}");
    // A size limit keeps the most recently used objects.
    let one = st["object_bytes"].as_u64().unwrap() / 5;
    let o = frcc(&dir, &["--json", "cache", "clean", "--max-size", &format!("{}", 2 * one)]);
    let r: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!((r["removed_files"].as_u64(), r["kept_files"].as_u64()), (Some(3), Some(2)), "{r}");
    assert_eq!(stats()["objects"], 2);
    // The build still works: three units are compiled again.
    let b = build(&dir, &["--incremental"], &units);
    assert_eq!(b.cache.iter().filter(|c| *c == "miss").count(), 3, "{:?}", b.cache);
    for bad in ["x", "1Q", "-5", "99999999999999999999G"] {
        assert_eq!(frcc(&dir, &["cache", "clean", "--max-size", bad]).status.code(), Some(2), "{bad}");
    }
    assert!(frcc(&dir, &["cache", "clean", "--max-size", "1M"]).status.success());
    // Everything.
    assert!(frcc(&dir, &["cache", "clean"]).status.success());
    let st = stats();
    assert_eq!((st["objects"].as_u64(), st["manifests"].as_u64(), st["misses"].as_u64()), (Some(0), Some(0), Some(0)), "{st}");
    let o = frcc(&dir, &["cache", "verify"]);
    assert!(o.status.success());
    // An explicit directory instead of the environment.
    let other = dir.join("elsewhere");
    let o = frcc(&dir, &["build", "-c", "--incremental", "--cache-dir", other.to_str().unwrap(), "u0.c"]);
    assert!(o.status.success(), "{}", stderr(&o));
    let o = frcc(&dir, &["--json", "cache", "stats", "--cache-dir", other.to_str().unwrap()]);
    let st: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(st["objects"], 1);
    // A cache directory that cannot be created: a warning, and the build
    // works without the cache.
    std::fs::write(dir.join("not-a-dir"), b"x").unwrap();
    let o = frcc(&dir, &["build", "-c", "--incremental", "--cache-dir", dir.join("not-a-dir/cache").to_str().unwrap(), "u1.c"]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stderr(&o).contains("compiling without the object cache"), "{}", stderr(&o));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The cache sees what `#include_next` read and where it looked: a header
/// that appears between the wrapper and the wrapped header changes the
/// program, one where the search does not look does not. The host's
/// header directories are part of the key.
#[test]
fn include_next_lookups_are_dependencies() {
    let dir = work_dir("include-next");
    write(&dir, "inc1/w.h", "#include_next <w.h>\n");
    write(&dir, "inc3/w.h", "#define V 3\n");
    write(&dir, "main.c", "#include <w.h>\nint main(void) { return V; }\n");
    let flags = ["-I", "inc1", "-I", "inc2", "-I", "inc3"];
    assert_eq!(check(&dir, &flags, &["main.c"]), states(&["miss"]), "cold");
    assert_eq!(check(&dir, &flags, &["main.c"]), states(&["direct"]), "warm");
    // The wrapped header changes.
    write(&dir, "inc3/w.h", "#define V 33\n");
    assert_eq!(check(&dir, &flags, &["main.c"]), states(&["miss"]), "wrapped header edited");
    // A header appears where the `#include_next` looked in vain.
    write(&dir, "inc2/w.h", "#define V 2\n");
    assert_eq!(check(&dir, &flags, &["main.c"]), states(&["miss"]), "header between wrapper and wrapped");
    std::fs::remove_file(dir.join("src/inc2/w.h")).unwrap();
    assert_eq!(check(&dir, &flags, &["main.c"]), states(&["direct"]), "header between removed");
    // `<w.h>` is not looked for next to main.c.
    write(&dir, "w.h", "#define V 99\n");
    assert_eq!(check(&dir, &flags, &["main.c"]), states(&["direct"]), "file never searched");
    // The host's header directories.
    let host1 = dir.join("host1");
    let host2 = dir.join("host2");
    std::fs::create_dir_all(&host1).unwrap();
    std::fs::create_dir_all(&host2).unwrap();
    let exe = Path::new(env!("CARGO_BIN_EXE_frcc"));
    let mut with = flags.to_vec();
    with.push("--incremental");
    let one = host1.display().to_string();
    let both = std::env::join_paths([&host1, &host2]).unwrap().into_string().unwrap();
    let cache = |hosts: &str| build_env(exe, &dir, &[("FRC_HOST_INCLUDE_DIRS", hosts)], &with, &["main.c"]).cache;
    assert_eq!(cache(&one), states(&["miss"]), "host directories");
    assert_eq!(cache(&one), states(&["direct"]), "host directories again");
    assert_eq!(cache(&both), states(&["miss"]), "another host directory");
    assert_eq!(cache(&one), states(&["direct"]), "first host directories again");
    let _ = std::fs::remove_dir_all(&dir);
}

//! `frcc build --dep-file` (make dependencies, gcc's `-MD`/`-MMD` with
//! `-MF`/`-MT`/`-MP`) and `frcc preprocess --dump-macros` (gcc's
//! `-dM -E`), on every host: the objects are compiled for the Linux target
//! and never linked.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

mod common;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn frcc(dir: &Path, args: &[&str]) -> Output {
    Command::new(common::frcc_bin()).current_dir(dir).env("FRC_INCLUDE_DIR", repo_root().join("lib/include")).args(args).output().unwrap()
}

fn ok(o: &Output) {
    assert!(o.status.success(), "status {:?}\nstdout: {}\nstderr: {}", o.status, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

fn project(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-depfile-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    for sub in ["src", "inc"] {
        std::fs::create_dir_all(d.join(sub)).unwrap();
    }
    let w = |name: &str, text: &str| std::fs::write(d.join(name), text).unwrap();
    w("src/x.c", "#include <stddef.h>\n#include \"local.h\"\n#include \"shared.h\"\n#include \"local.h\"\nsize_t f(void) { return LOCAL + SHARED; }\n");
    w("src/local.h", "#pragma once\n#define LOCAL 1\n");
    w("inc/shared.h", "#ifndef SHARED\n#define SHARED 2\n#include \"deeper.h\"\n#endif\n");
    w("inc/deeper.h", "#define DEEPER 3\n");
    d
}

const TARGET: &str = "--target=x86_64-unknown-linux-gnu";

/// The prerequisites of a rule (`target: a \ b …`, the first logical line),
/// the targets apart.
fn rule(text: &str) -> (String, Vec<String>) {
    let joined = text.replace(" \\\n", " ");
    let first = joined.lines().next().unwrap();
    let (targets, deps) = first.split_once(": ").unwrap();
    (targets.to_string(), deps.split_whitespace().map(str::to_string).collect())
}

fn name(p: &Path) -> String {
    p.display().to_string()
}

/// The object depends on its source and on every header `#include` read,
/// in the order of first inclusion, each once (a `#pragma once` header and
/// one behind an include guard included twice); `--dep-no-system` (-MMD)
/// leaves out the bundled `<stddef.h>`, which a full rule (-MD) lists.
#[test]
fn rules_list_the_source_and_the_headers() {
    let d = project("rules");
    let local = Path::new("src").join("local.h");
    let shared = Path::new("inc").join("shared.h");
    // `deeper.h` is found next to `shared.h`: named through the directory
    // `shared.h` was found by, as gcc names it.
    let deeper = Path::new("inc").join("deeper.h");
    let src = Path::new("src").join("x.c");
    ok(&frcc(&d, &["build", "-c", TARGET, "-I", "inc", "-o", "x.o", "--dep-file", "x.d", "--dep-no-system", &name(&src)]));
    let text = std::fs::read_to_string(d.join("x.d")).unwrap();
    let (targets, deps) = rule(&text);
    assert_eq!(targets, "x.o", "{text}");
    assert_eq!(deps, [name(&src), name(&local), name(&shared), name(&deeper)], "{text}");
    assert!(d.join("x.o").is_file());
    // With the system headers: `<stddef.h>` first, from the bundled directory.
    ok(&frcc(&d, &["build", "-c", TARGET, "-I", "inc", "-o", "x.o", "--dep-file", "all.d", &name(&src)]));
    let (_, all) = rule(&std::fs::read_to_string(d.join("all.d")).unwrap());
    assert_eq!(all.len(), deps.len() + 1, "{all:?}");
    assert!(all[1].ends_with("stddef.h"), "{all:?}");
    assert_eq!(&all[2..], &deps[1..]);
    let _ = std::fs::remove_dir_all(&d);
}

/// `--dep-target` (repeatable, used as given) replaces the object as the
/// target; `--dep-phony` adds `header:` for every header; without `-o` the
/// target is the object `frcc build -c` writes.
#[test]
fn targets_and_phony_rules() {
    let d = project("targets");
    let src = name(&Path::new("src").join("x.c"));
    ok(&frcc(&d, &["build", "-c", TARGET, "-I", "inc", "-o", "x.o", "--dep-file", "t.d", "--dep-no-system", "--dep-target", "a.o", "--dep-target", "$(OBJ)/b.o", "--dep-phony", &src]));
    let text = std::fs::read_to_string(d.join("t.d")).unwrap();
    let (targets, deps) = rule(&text);
    assert_eq!(targets, "a.o $(OBJ)/b.o", "{text}");
    // The rule takes one line per prerequisite; a line per header follows.
    let phony: Vec<&str> = text.lines().skip(deps.len()).collect();
    let want: Vec<String> = deps[1..].iter().map(|h| format!("{h}:")).collect();
    assert_eq!(phony, want, "{text}");
    ok(&frcc(&d, &["build", "-c", TARGET, "-I", "inc", "--dep-file", "n.d", "--dep-no-system", &src]));
    let (targets, _) = rule(&std::fs::read_to_string(d.join("n.d")).unwrap());
    assert_eq!(targets, name(&Path::new("src").join("x.o")));
    let _ = std::fs::remove_dir_all(&d);
}

/// No rule for a unit that does not compile (as no object); usage errors
/// without `-c`, with two inputs, and for the rule options without
/// `--dep-file`.
#[test]
fn errors_write_no_rule() {
    let d = project("errors");
    std::fs::write(d.join("src/bad.c"), "#include \"local.h\"\nint f(void) { return undeclared; }\n").unwrap();
    let bad = name(&Path::new("src").join("bad.c"));
    let o = frcc(&d, &["build", "-c", TARGET, "-o", "bad.o", "--dep-file", "bad.d", &bad]);
    assert_eq!(o.status.code(), Some(1), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(!d.join("bad.d").exists() && !d.join("bad.o").exists());
    let src = name(&Path::new("src").join("x.c"));
    for args in [
        &["build", TARGET, "-I", "inc", "-o", "x", "--dep-file", "x.d", &src][..],
        &["build", "-c", TARGET, "-I", "inc", "--dep-file", "x.d", &src, &bad],
    ] {
        let o = frcc(&d, args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&o.stderr).contains("--dep-file needs -c and one input file"), "{}", String::from_utf8_lossy(&o.stderr));
    }
    for opt in [&["--dep-target", "t"][..], &["--dep-phony"], &["--dep-no-system"]] {
        let mut args = vec!["build", "-c", TARGET, "-I", "inc", "-o", "x.o"];
        args.extend_from_slice(opt);
        args.push(&src);
        let o = frcc(&d, &args);
        assert_eq!(o.status.code(), Some(2), "{opt:?}");
        assert!(String::from_utf8_lossy(&o.stderr).contains("--dep-file"), "{}", String::from_utf8_lossy(&o.stderr));
    }
    assert!(!d.join("x.d").exists());
    let _ = std::fs::remove_dir_all(&d);
}

/// `frcc preprocess --dump-macros`: the macros at the end of the unit as
/// `#define` lines — predefined (`__GNUC__` 4.2.1, `__x86_64__`), `-D`,
/// the file's and its headers' own, sorted; `-U` removes one. An empty
/// file (`/dev/null` in build scripts) lists the predefined ones.
#[test]
fn dump_macros() {
    let d = project("macros");
    let src = name(&Path::new("src").join("x.c"));
    let o = frcc(&d, &["preprocess", TARGET, "-I", "inc", "-D", "FROM_CMD=7", "-U", "__FRC__", "--dump-macros", &src]);
    ok(&o);
    let text = String::from_utf8(o.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    for want in ["#define FROM_CMD 7", "#define LOCAL 1", "#define SHARED 2", "#define DEEPER 3", "#define __GNUC__ 4", "#define __GNUC_MINOR__ 2", "#define __GNUC_PATCHLEVEL__ 1", "#define __x86_64__ 1", "#define __STDC__ 1"] {
        assert!(lines.contains(&want), "{want} missing:\n{text}");
    }
    assert!(!lines.iter().any(|l| l.starts_with("#define __FRC__ ")), "{text}");
    assert!(!text.contains("size_t f"), "{text}");
    let mut sorted = lines.clone();
    sorted.sort_unstable();
    assert_eq!(lines, sorted);
    std::fs::write(d.join("empty.c"), "").unwrap();
    let o = frcc(&d, &["preprocess", TARGET, "--dump-macros", "-o", "m.txt", "empty.c"]);
    ok(&o);
    let m = std::fs::read_to_string(d.join("m.txt")).unwrap();
    assert!(m.lines().any(|l| l == "#define __GNUC__ 4") && !m.contains("LOCAL"), "{m}");
    let _ = std::fs::remove_dir_all(&d);
}

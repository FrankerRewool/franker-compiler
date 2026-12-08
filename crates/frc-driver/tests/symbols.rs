//! GNU symbol attributes (docs/COMPAT_AUDIT.md §22) against gcc 13: the
//! symbol table and sections of one unit compiled by gcc and by frcc (both
//! backends), and units linked across the two compilers.

use std::path::{Path, PathBuf};
use std::process::Command;

mod common;

const UNIT: &str = r#"
extern void note(int);
int wdef __attribute__((weak)) = 1;
int wfun(void) __attribute__((weak));
int wfun(void) { return 1; }
extern int wref __attribute__((weak));
extern int wfref(void) __attribute__((weak));
int target_fn(void) { return 2; }
int alias_fn(void) __attribute__((alias("target_fn")));
int weak_alias(void) __attribute__((weak, alias("target_fn")));
int target_var = 3;
extern int alias_var __attribute__((alias("target_var")));
int hid __attribute__((visibility("hidden"))) = 4;
int prot __attribute__((visibility("protected"))) = 5;
int intl __attribute__((visibility("internal"))) = 6;
extern int hid_ext __attribute__((visibility("hidden")));
int hfun(void) __attribute__((visibility("hidden")));
int hfun(void) { return hid_ext; }
int in_sec __attribute__((section(".mydata"))) = 7;
const int in_rosec __attribute__((section(".myro"))) = 8;
int zero_sec __attribute__((section(".mybss")));
int fsec(void) __attribute__((section(".mytext")));
int fsec(void) { return 9; }
static int kept __attribute__((used)) = 10;
static void kept_fn(void) __attribute__((used));
static void kept_fn(void) { note(0); }
static void ctor(void) __attribute__((constructor));
static void ctor(void) { note(1); }
static void ctor101(void) __attribute__((constructor(101)));
static void ctor101(void) { note(2); }
void dtor(void) __attribute__((destructor));
void dtor(void) { note(3); }
static void dtor200(void) __attribute__((destructor(200)));
static void dtor200(void) { note(4); }
#pragma weak pw
int pw = 12;
#pragma weak pwalias = target_fn
#pragma GCC visibility push(hidden)
int pv = 13;
extern int pvx;
int usepvx(void) { return pvx + (&wref ? 1 : 0) + (wfref ? wfref() : 0); }
#pragma GCC visibility pop
"#;

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").output().is_ok_and(|o| o.status.success())
}

/// Name, type (defined symbols), binding, visibility, defined or not; and
/// the sections of interest with their type and flags.
fn table(obj: &Path) -> Vec<String> {
    let s = Command::new("readelf").args(["-sW"]).arg(obj).output().unwrap();
    let mut out: Vec<String> = String::from_utf8_lossy(&s.stdout)
        .lines()
        .skip(3)
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            if w.len() < 8 || matches!(w[3], "SECTION" | "FILE") || w[7].starts_with('.') || w[7].starts_with("_GLOBAL_OFFSET") {
                return None;
            }
            let defined = w[6] != "UND";
            Some(format!("{} {} {} {} {}", w[7], if defined { w[3] } else { "-" }, w[4], w[5], if defined { "DEF" } else { "UND" }))
        })
        .collect();
    let h = Command::new("readelf").args(["-SW"]).arg(obj).output().unwrap();
    for l in String::from_utf8_lossy(&h.stdout).lines() {
        let Some(at) = l.find(']') else { continue };
        let w: Vec<&str> = l[at + 1..].split_whitespace().collect();
        if w.len() >= 8 && (w[0].starts_with(".my") || w[0].starts_with(".init_array") || w[0].starts_with(".fini_array")) && w[1] != "RELA" {
            out.push(format!("SECTION {} {} {}", w[0], w[1], w[6]));
        }
    }
    out.sort();
    out.dedup();
    out
}

#[test]
fn symbol_tables_match_gcc() {
    if !have("gcc") || !have("readelf") {
        return;
    }
    let dir = std::env::temp_dir().join(format!("frcc-symbols-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("unit.c");
    std::fs::write(&src, UNIT).unwrap();
    let gcc_obj = dir.join("gcc.o");
    assert!(Command::new("gcc").args(["-O2", "-fPIC", "-c", "-o"]).arg(&gcc_obj).arg(&src).status().unwrap().success());
    let want = table(&gcc_obj);
    assert!(want.iter().any(|l| l == "SECTION .init_array.00101 INIT_ARRAY WA"), "{want:?}");
    for backend in ["cranelift", "franker-native"] {
        for opt in ["-O0", "-O2"] {
            let obj: PathBuf = dir.join(format!("{backend}{opt}.o"));
            let o = Command::new(common::frcc_bin()).args(["emit-object", "--verify-ir", "--backend", backend, opt, "-o"]).arg(&obj).arg(&src).output().unwrap();
            assert!(o.status.success(), "{backend} {opt}: {}", String::from_utf8_lossy(&o.stderr));
            assert_eq!(table(&obj), want, "{backend} {opt}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The symbols and sections of interest of an ELF64 object, in the form of
/// [`table`] (`readelf -sW` / `-SW`), read directly so that no gcc and no
/// readelf is needed.
fn table_of(elf: &[u8]) -> Vec<String> {
    assert!(elf.starts_with(b"\x7fELF"), "not an ELF object");
    let u16_at = |o: usize| u16::from_le_bytes(elf[o..o + 2].try_into().unwrap());
    let u32_at = |o: usize| u32::from_le_bytes(elf[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| usize::try_from(u64::from_le_bytes(elf[o..o + 8].try_into().unwrap())).unwrap();
    let cstr = |o: usize| {
        let len = elf[o..].iter().position(|&c| c == 0).unwrap();
        String::from_utf8_lossy(&elf[o..o + len]).into_owned()
    };
    let (shoff, shentsize, shnum, shstrndx) = (u64_at(0x28), usize::from(u16_at(0x3a)), usize::from(u16_at(0x3c)), usize::from(u16_at(0x3e)));
    // Section header: (name, type, flags, offset, size, link).
    let header = |i: usize| {
        let b = shoff + i * shentsize;
        (u32_at(b) as usize, u32_at(b + 4), u64_at(b + 8), u64_at(b + 0x18), u64_at(b + 0x20), u32_at(b + 0x28) as usize)
    };
    let names = header(shstrndx).3;
    let mut out = Vec::new();
    for i in 0..shnum {
        let (name, ty, flags, off, size, link) = header(i);
        let section = cstr(names + name);
        match ty {
            // SHT_SYMTAB
            2 => {
                let strtab = header(link).3;
                for s in 0..size / 24 {
                    let b = off + s * 24;
                    let sym = cstr(strtab + u32_at(b) as usize);
                    let (info, other, shndx) = (elf[b + 4], elf[b + 5], u16_at(b + 6));
                    let (st_type, bind) = (info & 0xf, info >> 4);
                    // Section and file symbols, the unnamed one, compiler labels.
                    if sym.is_empty() || matches!(st_type, 3 | 4) || sym.starts_with('.') || sym.starts_with("_GLOBAL_OFFSET") {
                        continue;
                    }
                    let defined = shndx != 0;
                    let ty = if defined { ["NOTYPE", "OBJECT", "FUNC"].get(usize::from(st_type)).copied().unwrap_or("OTHER") } else { "-" };
                    let bind = ["LOCAL", "GLOBAL", "WEAK"].get(usize::from(bind)).copied().unwrap_or("OTHER");
                    let vis = ["DEFAULT", "INTERNAL", "HIDDEN", "PROTECTED"][usize::from(other & 3)];
                    out.push(format!("{sym} {ty} {bind} {vis} {}", if defined { "DEF" } else { "UND" }));
                }
            }
            // SHT_PROGBITS, SHT_INIT_ARRAY, SHT_FINI_ARRAY
            1 | 14 | 15 if section.starts_with(".my") || section.starts_with(".init_array") || section.starts_with(".fini_array") => {
                let ty = match ty {
                    1 => "PROGBITS",
                    14 => "INIT_ARRAY",
                    _ => "FINI_ARRAY",
                };
                let flags: String = [(1, 'W'), (2, 'A'), (4, 'X')].iter().filter(|(bit, _)| flags & bit != 0).map(|&(_, c)| c).collect();
                out.push(format!("SECTION {section} {ty} {flags}"));
            }
            _ => {}
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The symbol table of [`UNIT`] as docs/COMPAT_AUDIT.md §22 gives gcc 13's
/// rules (`weak` and `#pragma weak` bind weakly, also for undefined
/// references; `visibility`, also through `#pragma GCC visibility push`,
/// sets `st_other`, also for undefined symbols; `section` names the
/// section, `AX` for code, `A` for `const` data, `WA` otherwise, also for a
/// zero-initialized object; `used` statics are kept; constructors and
/// destructors are in `.init_array` / `.fini_array`, with `.NNNNN` for a
/// priority), checked for both backends at -O0 and -O2 on the ELF target —
/// the check against gcc itself (`symbol_tables_match_gcc`) needs gcc and
/// readelf, this one runs on every host.
#[test]
fn symbol_tables_are_as_documented() {
    const SYMBOLS: [&str; 30] = [
        "alias_fn FUNC GLOBAL DEFAULT DEF",
        "alias_var OBJECT GLOBAL DEFAULT DEF",
        "ctor FUNC LOCAL DEFAULT DEF",
        "ctor101 FUNC LOCAL DEFAULT DEF",
        "dtor FUNC GLOBAL DEFAULT DEF",
        "dtor200 FUNC LOCAL DEFAULT DEF",
        "fsec FUNC GLOBAL DEFAULT DEF",
        "hfun FUNC GLOBAL HIDDEN DEF",
        "hid OBJECT GLOBAL HIDDEN DEF",
        "hid_ext - GLOBAL HIDDEN UND",
        "in_rosec OBJECT GLOBAL DEFAULT DEF",
        "in_sec OBJECT GLOBAL DEFAULT DEF",
        "intl OBJECT GLOBAL INTERNAL DEF",
        "kept OBJECT LOCAL DEFAULT DEF",
        "kept_fn FUNC LOCAL DEFAULT DEF",
        "note - GLOBAL DEFAULT UND",
        "prot OBJECT GLOBAL PROTECTED DEF",
        "pv OBJECT GLOBAL HIDDEN DEF",
        "pvx - GLOBAL HIDDEN UND",
        "pw OBJECT WEAK DEFAULT DEF",
        "pwalias FUNC WEAK DEFAULT DEF",
        "target_fn FUNC GLOBAL DEFAULT DEF",
        "target_var OBJECT GLOBAL DEFAULT DEF",
        "usepvx FUNC GLOBAL HIDDEN DEF",
        "wdef OBJECT WEAK DEFAULT DEF",
        "weak_alias FUNC WEAK DEFAULT DEF",
        "wfref - WEAK DEFAULT UND",
        "wfun FUNC WEAK DEFAULT DEF",
        "wref - WEAK DEFAULT UND",
        "zero_sec OBJECT GLOBAL DEFAULT DEF",
    ];
    const SECTIONS: [&str; 8] = [
        "SECTION .fini_array FINI_ARRAY WA",
        "SECTION .fini_array.00200 FINI_ARRAY WA",
        "SECTION .init_array INIT_ARRAY WA",
        "SECTION .init_array.00101 INIT_ARRAY WA",
        "SECTION .mybss PROGBITS WA",
        "SECTION .mydata PROGBITS WA",
        "SECTION .myro PROGBITS A",
        "SECTION .mytext PROGBITS AX",
    ];
    let mut want: Vec<String> = SYMBOLS.iter().chain(SECTIONS.iter()).map(|s| (*s).to_string()).collect();
    want.sort();
    let dir = std::env::temp_dir().join(format!("frcc-symbols-doc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("unit.c");
    std::fs::write(&src, UNIT).unwrap();
    for backend in ["cranelift", "franker-native"] {
        for opt in ["-O0", "-O2"] {
            let obj: PathBuf = dir.join(format!("{backend}{opt}.o"));
            let o = Command::new(common::frcc_bin()).args(["emit-object", "--verify-ir", "--target", "x86_64-unknown-linux-gnu", "--backend", backend, opt, "-o"]).arg(&obj).arg(&src).output().unwrap();
            assert!(o.status.success(), "{backend} {opt}: {}", String::from_utf8_lossy(&o.stderr));
            assert_eq!(table_of(&std::fs::read(&obj).unwrap()), want, "{backend} {opt}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// What gcc emits no symbol for: `destructor`, `constructor` and `used` on a
/// mere declaration, and the references of code the optimizer removed — a
/// call, an object, a thread-local object and a large copy (`memcpy`) in a
/// branch that folds away once `zero` is inlined. (The inlined call of
/// `zero` stays in the arena referring to the first function after
/// `globaldce`, the declaration of `decl_dtor`: OpenSSL's `libssl.so` got an
/// undefined `ossl_cleanup_destructor` that way.)
const REMOVED: &str = r"
void decl_dtor(void) __attribute__((destructor));
void decl_ctor(void) __attribute__((constructor(150)));
extern void decl_used(void) __attribute__((used));
extern void removed_call(void);
extern int removed_obj;
extern __thread int removed_tls;
struct big { char b[4096]; };
static int zero(void) { return 0; }
int folded(struct big *d, const struct big *s) {
    if (zero()) {
        removed_call();
        *d = *s;
        return removed_obj + removed_tls;
    }
    return 1;
}
";

/// [`REMOVED`] at every optimizing level, both backends: only `folded`,
/// no section of constructors or destructors — the same as gcc -O2 where
/// gcc and readelf exist.
#[test]
fn no_symbol_for_declarations_or_removed_references() {
    let dir = std::env::temp_dir().join(format!("frcc-symbols-removed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("removed.c");
    std::fs::write(&src, REMOVED).unwrap();
    let want = vec!["folded FUNC GLOBAL DEFAULT DEF".to_string()];
    if have("gcc") && have("readelf") {
        let gcc_obj = dir.join("gcc.o");
        assert!(Command::new("gcc").args(["-O2", "-fPIC", "-c", "-o"]).arg(&gcc_obj).arg(&src).status().unwrap().success());
        assert_eq!(table(&gcc_obj), want, "gcc");
    }
    for backend in ["cranelift", "franker-native"] {
        for opt in ["-O1", "-O2", "-O3"] {
            let obj: PathBuf = dir.join(format!("{backend}{opt}.o"));
            let o = Command::new(common::frcc_bin()).args(["emit-object", "--verify-ir", "--target", "x86_64-unknown-linux-gnu", "--backend", backend, opt, "-o"]).arg(&obj).arg(&src).output().unwrap();
            assert!(o.status.success(), "{backend} {opt}: {}", String::from_utf8_lossy(&o.stderr));
            assert_eq!(table_of(&std::fs::read(&obj).unwrap()), want, "{backend} {opt}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

const LIB: &str = r#"
#include <stdio.h>
int hook(void) __attribute__((weak));
int hook(void) { return 1; }
int lib_default(void) __attribute__((weak));
int lib_default(void) { return 10; }
extern int maybe(void) __attribute__((weak));
int target_fn(int x) { return x * 3; }
int alias_fn(int) __attribute__((alias("target_fn")));
#pragma weak lib_alias = target_fn
int counter = 0;
static void early(void) __attribute__((constructor(101)));
static void early(void) { counter = counter * 10 + 1; }
static void late(void) __attribute__((constructor));
static void late(void) { counter = counter * 10 + 2; }
static void bye(void) __attribute__((destructor));
static void bye(void) { printf("bye %d\n", counter); }
struct entry { const char *name; long value; };
static const struct entry e1 __attribute__((used, section("frc_reg"))) = { "one", 1 };
static const struct entry e2 __attribute__((used, section("frc_reg"))) = { "two", 2 };
int hidden_helper(void) __attribute__((visibility("hidden")));
int hidden_helper(void) { return 7; }
int use_hidden(void) { return hidden_helper(); }
int report(void) { return hook() * 100 + lib_default() + (maybe ? 1000 : 0); }
"#;

const MAIN: &str = r#"
#include <stdio.h>
struct entry { const char *name; long value; };
extern const struct entry __start_frc_reg[], __stop_frc_reg[];
int hook(void) { return 2; }
int report(void); int alias_fn(int); int lib_alias(int); int use_hidden(void);
extern int counter;
int main(void) {
    long sum = 0; int n = 0;
    for (const struct entry *e = __start_frc_reg; e < __stop_frc_reg; e++) { sum += e->value; n++; }
    printf("%d %d %d %d %d %d %ld\n", report(), alias_fn(5), lib_alias(4), use_hidden(), counter, n, sum);
    return 0;
}
"#;

/// A weak definition overridden from the other unit, a weak undefined
/// function (null), aliases called from the other unit, constructor order
/// (priority 101 before the default), a destructor, a table in a named
/// section walked with the linker's `__start_`/`__stop_` symbols, a hidden
/// function — every pairing of gcc and frcc objects, both backends.
#[test]
fn symbols_between_frcc_and_gcc() {
    common::cross_check("symbols", LIB, MAIN, 2);
}

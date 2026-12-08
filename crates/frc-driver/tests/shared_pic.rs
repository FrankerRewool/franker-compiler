//! Code for shared libraries (`--shared-pic`, gcc's `-fPIC`; frcc-cc maps
//! `-fPIC` to it): the relocations of each kind of symbol against gcc
//! 15.2's (measured: `docs/COMPAT_AUDIT.md` §37), and shared libraries built by gcc
//! and by each backend behind programs of both compilers — copy
//! relocations, interposition, function-pointer equality, aliases and
//! tables of pointers behave as with gcc's library.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

mod common;

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-shpic-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `frcc emit-object` for x86-64 Linux.
fn frcc_object(src: &Path, obj: &Path, backend: &str, opt: &str, extra: &[&str]) {
    let o = Command::new(common::frcc_bin())
        .args(["emit-object", "--verify-ir", "--target", "x86_64-unknown-linux-gnu", "--backend", backend, opt])
        .args(extra)
        .arg("-o")
        .arg(obj)
        .arg(src)
        .output()
        .unwrap();
    assert!(o.status.success(), "{backend} {opt} {extra:?}: {}", String::from_utf8_lossy(&o.stderr));
}

/// The relocations of an ELF64 object's `.text`, by symbol: `pc32`
/// (`R_X86_64_PC32`, a direct reference), `plt` (`R_X86_64_PLT32`, a call)
/// or `got` (`R_X86_64_GOTPCREL`, `GOTPCRELX`, `REX_GOTPCRELX`: the
/// address loaded from the GOT); another type by its number.
fn text_references(bytes: &[u8]) -> BTreeMap<String, Vec<String>> {
    struct Section {
        name: String,
        ty: u32,
        off: usize,
        size: usize,
        link: usize,
        info: usize,
    }
    assert!(bytes.starts_with(b"\x7fELF\x02\x01"), "not an ELF64 little-endian object");
    let u16_at = |o: usize| usize::from(u16::from_le_bytes(bytes[o..o + 2].try_into().unwrap()));
    let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap());
    let cstr = |o: usize| {
        let len = bytes[o..].iter().position(|&c| c == 0).unwrap();
        String::from_utf8_lossy(&bytes[o..o + len]).into_owned()
    };
    let (shoff, shentsize, shnum, shstrndx) = (u64_at(0x28) as usize, u16_at(0x3a), u16_at(0x3c), u16_at(0x3e));
    let header = |i: usize| shoff + i * shentsize;
    let names_off = u64_at(header(shstrndx) + 0x18) as usize;
    let sections: Vec<Section> = (0..shnum)
        .map(|i| {
            let h = header(i);
            Section {
                name: cstr(names_off + u32_at(h) as usize),
                ty: u32_at(h + 4),
                off: u64_at(h + 0x18) as usize,
                size: u64_at(h + 0x20) as usize,
                link: u32_at(h + 0x28) as usize,
                info: u32_at(h + 0x2c) as usize,
            }
        })
        .collect();
    let text = sections.iter().position(|s| s.name == ".text").expect("a .text section");
    let symtab = sections.iter().find(|s| s.ty == 2).expect("a symbol table");
    let strtab = sections[symtab.link].off;
    let symbol = |k: usize| -> String {
        let e = symtab.off + k * 24;
        if bytes[e + 4] & 0xf == 3 {
            // A section symbol: the section's name.
            sections[u16_at(e + 6)].name.clone()
        } else {
            cstr(strtab + u32_at(e) as usize)
        }
    };
    let mut refs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for s in sections.iter().filter(|s| s.ty == 4 && s.info == text) {
        for k in 0..s.size / 24 {
            let info = u64_at(s.off + k * 24 + 8);
            let kind = match info & 0xffff_ffff {
                2 => "pc32".to_string(),
                4 => "plt".to_string(),
                9 | 41 | 42 => "got".to_string(),
                t => t.to_string(),
            };
            let v = refs.entry(symbol((info >> 32) as usize)).or_default();
            if !v.contains(&kind) {
                v.push(kind);
                v.sort();
            }
        }
    }
    refs
}

/// Every kind of symbol, referred to as data (load, address) and as a
/// function (call, address).
const KINDS: &str = r#"
static int s_data = 1;
int g_data = 2;
__attribute__((visibility("hidden"))) int h_data = 3;
__attribute__((visibility("protected"))) int p_data = 4;
__attribute__((visibility("internal"))) int i_data = 5;
__attribute__((weak)) int w_data = 6;
const int c_data = 7;
int t_data;
extern int e_data;
extern __attribute__((visibility("hidden"))) int eh_data;
extern __attribute__((weak)) int ew_data;
extern int a_data __attribute__((alias("g_data")));

#define NI __attribute__((noinline))
NI static int s_fn(int x) { return x + 1; }
NI int g_fn(int x) { return x + 2; }
NI __attribute__((visibility("hidden"))) int h_fn(int x) { return x + 3; }
NI __attribute__((visibility("protected"))) int p_fn(int x) { return x + 4; }
NI __attribute__((visibility("internal"))) int i_fn(int x) { return x + 5; }
NI __attribute__((weak)) int w_fn(int x) { return x + 6; }
extern int e_fn(int);
extern __attribute__((visibility("hidden"))) int eh_fn(int);
int a_fn(int) __attribute__((alias("g_fn")));

int loads(void) { return s_data + g_data + h_data + p_data + i_data + w_data + t_data + e_data + eh_data + ew_data + a_data; }
const int *addr_c(void) { return &c_data; }
int calls(int x) { return s_fn(x) + g_fn(x) + h_fn(x) + p_fn(x) + i_fn(x) + w_fn(x) + e_fn(x) + eh_fn(x) + a_fn(x); }
typedef int (*fn)(int);
fn addr_fn(int k) {
    switch (k) {
    case 0: return s_fn;
    case 1: return g_fn;
    case 2: return h_fn;
    case 3: return p_fn;
    case 4: return i_fn;
    case 5: return w_fn;
    case 6: return e_fn;
    case 7: return eh_fn;
    default: return a_fn;
    }
}
"#;

fn table(rows: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
    rows.iter().map(|(s, k)| ((*s).to_string(), k.iter().map(ToString::to_string).collect())).collect()
}

/// franker-native: with `--shared-pic` a symbol another module can preempt
/// (global, default visibility; protected data) is reached through the GOT,
/// as gcc 15.2's `-fPIC` (measured), and every other symbol the unit
/// defines directly; without it (an executable, as gcc's `-fPIE`) every
/// symbol the unit defines is referred to directly. Undefined symbols go
/// through the GOT in both modes — also a hidden one, which gcc refers to
/// directly (the linker resolves both). Calls use the PLT. The Cranelift
/// backend refers to every global symbol through the GOT, so neither mode
/// has a direct reference to a symbol another module can preempt.
#[test]
fn references_follow_gccs_fpic() {
    let dir = tmp_dir("refs");
    let src = dir.join("kinds.c");
    std::fs::write(&src, KINDS).unwrap();
    let shared = table(&[
        ("a_data", &["got"]),
        ("a_fn", &["got", "plt"]),
        ("c_data", &["got"]),
        ("e_data", &["got"]),
        ("e_fn", &["got", "plt"]),
        ("eh_data", &["got"]),
        ("eh_fn", &["got", "plt"]),
        ("ew_data", &["got"]),
        ("g_data", &["got"]),
        ("g_fn", &["got", "plt"]),
        ("h_data", &["pc32"]),
        ("h_fn", &["pc32", "plt"]),
        ("i_data", &["pc32"]),
        ("i_fn", &["pc32", "plt"]),
        ("p_data", &["got"]),
        ("p_fn", &["pc32", "plt"]),
        ("s_data", &["pc32"]),
        ("s_fn", &["pc32", "plt"]),
        ("t_data", &["got"]),
        ("w_data", &["got"]),
        ("w_fn", &["got", "plt"]),
    ]);
    let mut executable = shared.clone();
    for (s, k) in [("c_data", &["pc32"][..]), ("g_data", &["pc32"]), ("g_fn", &["pc32", "plt"]), ("p_data", &["pc32"]), ("t_data", &["pc32"]), ("w_data", &["pc32"]), ("w_fn", &["pc32", "plt"])] {
        executable.insert(s.to_string(), k.iter().map(ToString::to_string).collect());
    }
    let preemptible = ["a_data", "a_fn", "c_data", "e_data", "e_fn", "ew_data", "g_data", "g_fn", "p_data", "t_data", "w_data", "w_fn"];
    for opt in ["-O0", "-O2"] {
        for (mode, extra, want) in [("shared", &["--shared-pic"][..], &shared), ("executable", &[], &executable)] {
            let obj = dir.join(format!("native{opt}-{mode}.o"));
            frcc_object(&src, &obj, "franker-native", opt, extra);
            let got = text_references(&std::fs::read(&obj).unwrap());
            assert_eq!(&got, want, "franker-native {opt} {mode}");
            let obj = dir.join(format!("cranelift{opt}-{mode}.o"));
            frcc_object(&src, &obj, "cranelift", opt, extra);
            let got = text_references(&std::fs::read(&obj).unwrap());
            for s in preemptible {
                let kinds = got.get(s).unwrap_or_else(|| panic!("cranelift {opt} {mode}: no reference to {s}: {got:?}"));
                assert!(kinds.iter().all(|k| k == "got" || k == "plt"), "cranelift {opt} {mode}: {s} {kinds:?}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `--shared-pic` asks for position-independent code: with `--no-pic` it
/// is a usage error.
#[test]
fn shared_pic_conflicts_with_no_pic() {
    let dir = tmp_dir("conflict");
    let src = dir.join("u.c");
    std::fs::write(&src, "int x;\n").unwrap();
    let o = Command::new(common::frcc_bin()).args(["emit-object", "--shared-pic", "--no-pic", "-o"]).arg(dir.join("u.o")).arg(&src).output().unwrap();
    assert!(!o.status.success());
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(e.contains("--shared-pic") && e.contains("--no-pic"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
const SO_LIB: &str = r#"
int lib_counter = 5;
int lib_arr[8] = {1, 2, 3, 4, 5, 6, 7, 8};
static int lib_static = 40;
__attribute__((visibility("hidden"))) int lib_hidden = 50;
__attribute__((weak)) int lib_weak_data = 60;
const int lib_const = 70;
extern int lib_alias_data __attribute__((alias("lib_counter")));
typedef int (*fn)(int);
#define NI __attribute__((noinline))
NI int lib_hook(int x) { return x + 1; }
NI int lib_twice(int x) { return 2 * x; }
NI __attribute__((weak)) int lib_weak_fn(int x) { return x - 1; }
NI __attribute__((visibility("hidden"))) int lib_hidden_fn(int x) { return x * 10; }
NI static int lib_static_fn(int x) { return x * 100; }
int lib_alias_fn(int) __attribute__((alias("lib_twice")));
fn lib_ops[] = {lib_hook, lib_twice, lib_weak_fn, lib_hidden_fn, lib_static_fn};
const char *const lib_names[] = {"hook", "twice", "weak", "hidden", "static"};
int lib_bump(void) { return ++lib_counter; }
int *lib_counter_addr(void) { return &lib_counter; }
int *lib_alias_addr(void) { return &lib_alias_data; }
int *lib_weak_data_addr(void) { return &lib_weak_data; }
fn lib_fn_addr(int k) {
    static const fn t[] = {lib_hook, lib_twice, lib_weak_fn, lib_alias_fn};
    return k < 4 ? t[k] : k == 4 ? lib_hook : lib_twice;
}
int lib_sum(int i) { return lib_arr[i] + lib_arr[i + 1] + lib_static + lib_hidden + lib_weak_data + lib_const; }
int lib_calls(int x) { return lib_hook(x) + lib_twice(x) + lib_weak_fn(x) + lib_hidden_fn(x) + lib_static_fn(x) + lib_alias_fn(x); }
int lib_table(int k, int x) { return lib_ops[k](x); }
const char *lib_name(int k) { return lib_names[k]; }
"#;

/// The program defines `lib_hook`, `lib_weak_fn` and `lib_weak_data`
/// itself: the library's references to them must reach the program's.
#[cfg(unix)]
const SO_MAIN: &str = r#"
#include <stdio.h>
extern int lib_counter, lib_arr[8], lib_alias_data;
typedef int (*fn)(int);
int lib_twice(int), lib_alias_fn(int), lib_bump(void), lib_sum(int), lib_calls(int), lib_table(int, int);
int *lib_counter_addr(void), *lib_alias_addr(void), *lib_weak_data_addr(void);
fn lib_fn_addr(int);
const char *lib_name(int);
int lib_hook(int x) { return x + 1000; }
int lib_weak_fn(int x) { return x - 2000; }
int lib_weak_data = 6000;
int main(void) {
    lib_counter = 100;
    lib_arr[3] = 30;
    int b = lib_bump();
    printf("bump %d %d\n", b, lib_counter);
    printf("addr %d %d\n", lib_counter_addr() == &lib_counter, lib_weak_data_addr() == &lib_weak_data);
    printf("alias %d\n", lib_alias_addr() == &lib_alias_data);
    printf("fn %d %d %d %d %d %d\n", lib_fn_addr(0) == lib_hook, lib_fn_addr(1) == lib_twice, lib_fn_addr(2) == lib_weak_fn, lib_fn_addr(3) == lib_alias_fn, lib_fn_addr(4) == lib_hook, lib_fn_addr(5) == lib_twice);
    printf("sum %d %d\n", lib_sum(2), lib_sum(3));
    printf("calls %d\n", lib_calls(7));
    for (int k = 0; k < 5; k++) printf("%s %d\n", lib_name(k), lib_table(k, 3));
    return 0;
}
"#;

/// A shared library from gcc's `-fPIC` object and from each backend's
/// `--shared-pic` object (-O0, -O2), behind programs of gcc (PIE, and
/// non-PIE: copy relocations of the library's data) and of each backend:
/// every program prints with each library what it prints with gcc's. The
/// program's own `lib_hook`, `lib_weak_fn` and `lib_weak_data` interpose
/// the library's — in its calls, its table of function pointers and its
/// data accesses — and the library's function and data addresses equal
/// the program's. franker-native's object without `--shared-pic` (code for
/// an executable) is refused by `ld -shared`, as gcc's `-fPIE` object.
#[cfg(unix)]
#[test]
fn shared_libraries_between_frcc_and_gcc() {
    if !common::gcc_available() {
        eprintln!("skipping: gcc not available");
        return;
    }
    let dir = tmp_dir("so");
    std::fs::write(dir.join("lib.c"), SO_LIB).unwrap();
    std::fs::write(dir.join("main.c"), SO_MAIN).unwrap();
    let ok = |o: std::process::Output, what: &str| assert!(o.status.success(), "{what}: {}", String::from_utf8_lossy(&o.stderr));
    let gcc = |args: &[&str], what: &str| ok(Command::new("gcc").current_dir(&dir).args(args).output().unwrap(), what);
    gcc(&["-std=gnu11", "-O2", "-fPIC", "-c", "-o", "lib-gcc.o", "lib.c"], "lib-gcc.o");
    gcc(&["-std=gnu11", "-O2", "-fPIE", "-c", "-o", "main-gcc-pie.o", "main.c"], "main-gcc-pie.o");
    gcc(&["-std=gnu11", "-O2", "-fno-pic", "-c", "-o", "main-gcc-nopie.o", "main.c"], "main-gcc-nopie.o");
    let mut libs = vec!["gcc".to_string()];
    for be in ["cranelift", "franker-native"] {
        for opt in ["-O0", "-O2"] {
            frcc_object(&dir.join("lib.c"), &dir.join(format!("lib-{be}{opt}.o")), be, opt, &["--shared-pic"]);
            libs.push(format!("{be}{opt}"));
        }
        frcc_object(&dir.join("main.c"), &dir.join(format!("main-{be}.o")), be, "-O2", &[]);
    }
    // Code for an executable does not link into a shared library.
    frcc_object(&dir.join("lib.c"), &dir.join("lib-exe.o"), "franker-native", "-O2", &[]);
    let o = Command::new("cc").current_dir(&dir).args(["-shared", "-o", "libexe.so", "lib-exe.o"]).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("recompile with -fPIC"), "{}", String::from_utf8_lossy(&o.stderr));
    for lib in &libs {
        let libdir = dir.join(format!("l-{lib}"));
        std::fs::create_dir_all(&libdir).unwrap();
        ok(Command::new("cc").current_dir(&dir).args(["-shared", "-o"]).arg(libdir.join("libx.so")).arg(format!("lib-{lib}.o")).output().unwrap(), &format!("libx.so from {lib}"));
    }
    let programs: [(&str, &[&str]); 4] = [("gcc-pie", &[]), ("gcc-nopie", &["-no-pie"]), ("cranelift", &[]), ("franker-native", &[])];
    for (main, link) in programs {
        let mut want: Option<String> = None;
        for lib in &libs {
            let libdir = dir.join(format!("l-{lib}"));
            let exe = dir.join(format!("m-{main}-{lib}"));
            let rpath = format!("-Wl,-rpath,{}", libdir.display());
            ok(Command::new("cc").current_dir(&dir).args(link).arg("-o").arg(&exe).arg(format!("main-{main}.o")).arg("-L").arg(&libdir).args(["-lx", &rpath]).output().unwrap(), &format!("{main} with {lib}"));
            let o = Command::new(&exe).output().unwrap();
            assert!(o.status.success(), "{main} with {lib}: {:?}", o.status);
            let out = String::from_utf8(o.stdout).unwrap();
            match &want {
                None => {
                    // gcc's library: the program's definitions interpose
                    // (lib_hook 7 + 1000, lib_weak_fn 7 - 2000, data 6000:
                    // lib_sum(2) = 3 + 30 + 40 + 50 + 6000 + 70), every
                    // address is the program's.
                    let lines: Vec<&str> = out.lines().collect();
                    assert_eq!(lines.len(), 11, "{main} with gcc's library:\n{out}");
                    assert_eq!(&lines[..7], &["bump 101 101", "addr 1 1", "alias 1", "fn 1 1 1 1 1 1", "sum 6193 6195", "calls -188", "hook 1003"], "{main} with gcc's library:\n{out}");
                    want = Some(out);
                }
                Some(w) => assert_eq!(&out, w, "{main} with the library of {lib}"),
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

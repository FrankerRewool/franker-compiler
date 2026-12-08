//! Thread-local storage (docs/COMPAT_AUDIT.md §32, G10): the objects both
//! backends write (`STT_TLS` symbols, `.tdata`/`.tbss`, the general-dynamic
//! access sequence with its `R_X86_64_TLSGD` and `__tls_get_addr`
//! relocations, byte for byte as the linker needs it to relax), compared
//! with gcc's; units linked across frcc and gcc; shared libraries, linked
//! and loaded with `dlopen`; the linker's relaxation in executables; and the
//! precise refusals (Cranelift with `section`, non-ELF targets).

use std::path::{Path, PathBuf};
use std::process::Command;

mod common;

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").output().is_ok_and(|o| o.status.success())
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-tls-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `frcc emit-object` for x86-64 Linux; the object's bytes, or frcc's
/// diagnostics.
fn frcc_object(dir: &Path, src: &str, backend: &str, opt: &str, extra: &[&str]) -> Result<Vec<u8>, String> {
    let c = dir.join(format!("u-{backend}{opt}.c"));
    std::fs::write(&c, src).unwrap();
    let obj = dir.join(format!("u-{backend}{opt}.o"));
    let o = Command::new(common::frcc_bin())
        .args(["emit-object", "--verify-ir", "--target", "x86_64-unknown-linux-gnu", "--backend", backend, opt])
        .args(extra)
        .arg("-o")
        .arg(&obj)
        .arg(&c)
        .output()
        .unwrap();
    if o.status.success() {
        Ok(std::fs::read(&obj).unwrap())
    } else {
        Err(String::from_utf8_lossy(&o.stderr).into_owned())
    }
}

// --- a small ELF64 reader -----------------------------------------------------

struct Section {
    name: String,
    ty: u32,
    flags: u64,
    off: usize,
    size: usize,
    link: usize,
    info: usize,
}

struct Symbol {
    name: String,
    ty: u8,
    bind: u8,
    vis: u8,
    defined: bool,
}

struct Rela {
    /// The section the relocation applies to.
    target: usize,
    offset: usize,
    ty: u32,
    sym: usize,
    addend: i64,
}

struct Elf {
    bytes: Vec<u8>,
    sections: Vec<Section>,
    symbols: Vec<Symbol>,
    relas: Vec<Rela>,
}

const STT_TLS: u8 = 6;
const R_X86_64_64: u32 = 1;
const R_X86_64_PLT32: u32 = 4;
const R_X86_64_TLSGD: u32 = 19;

fn parse(bytes: Vec<u8>) -> Elf {
    assert!(bytes.starts_with(b"\x7fELF\x02\x01"), "not an ELF64 little-endian object");
    let b = &bytes;
    let u16_at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
    let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let cstr = |o: usize| {
        let len = b[o..].iter().position(|&c| c == 0).unwrap();
        String::from_utf8_lossy(&b[o..o + len]).into_owned()
    };
    let (shoff, shentsize, shnum, shstrndx) = (u64_at(0x28) as usize, usize::from(u16_at(0x3a)), usize::from(u16_at(0x3c)), usize::from(u16_at(0x3e)));
    let raw: Vec<(usize, Section)> = (0..shnum)
        .map(|i| {
            let h = shoff + i * shentsize;
            let s = Section {
                name: String::new(),
                ty: u32_at(h + 4),
                flags: u64_at(h + 8),
                off: u64_at(h + 0x18) as usize,
                size: u64_at(h + 0x20) as usize,
                link: u32_at(h + 0x28) as usize,
                info: u32_at(h + 0x2c) as usize,
            };
            (u32_at(h) as usize, s)
        })
        .collect();
    let names = raw[shstrndx].1.off;
    let sections: Vec<Section> = raw.into_iter().map(|(n, s)| Section { name: cstr(names + n), ..s }).collect();
    let mut symbols = Vec::new();
    if let Some(symtab) = sections.iter().find(|s| s.ty == 2) {
        let strtab = sections[symtab.link].off;
        for k in 0..symtab.size / 24 {
            let e = symtab.off + k * 24;
            let info = b[e + 4];
            symbols.push(Symbol { name: cstr(strtab + u32_at(e) as usize), ty: info & 0xf, bind: info >> 4, vis: b[e + 5] & 3, defined: u16_at(e + 6) != 0 });
        }
    }
    let mut relas = Vec::new();
    for s in sections.iter().filter(|s| s.ty == 4) {
        for k in 0..s.size / 24 {
            let e = s.off + k * 24;
            let info = u64_at(e + 8);
            relas.push(Rela { target: s.info, offset: u64_at(e) as usize, ty: (info & 0xffff_ffff) as u32, sym: (info >> 32) as usize, addend: u64_at(e + 16) as i64 });
        }
    }
    Elf { bytes, sections, symbols, relas }
}

impl Elf {
    /// The named symbols (not section or file symbols, compiler labels or
    /// static locals, whose names differ between compilers) and the TLS
    /// and `.my*` sections, as `name TYPE BIND VIS DEF|UND` and
    /// `SECTION name TYPE FLAGS` (flags `W`, `A`, `X`, `T`). An undefined
    /// symbol's type is shown only when it is `TLS`.
    fn table(&self) -> Vec<String> {
        let mut out = Vec::new();
        for s in &self.symbols {
            if s.name.is_empty() || matches!(s.ty, 3 | 4) || s.name.starts_with('.') || s.name.contains('.') || s.name.starts_with("_GLOBAL_OFFSET") {
                continue;
            }
            let ty = match (s.defined, s.ty) {
                (_, STT_TLS) => "TLS",
                (false, _) => "-",
                (true, t) => ["NOTYPE", "OBJECT", "FUNC"].get(usize::from(t)).copied().unwrap_or("OTHER"),
            };
            let bind = ["LOCAL", "GLOBAL", "WEAK"].get(usize::from(s.bind)).copied().unwrap_or("OTHER");
            let vis = ["DEFAULT", "INTERNAL", "HIDDEN", "PROTECTED"][usize::from(s.vis)];
            out.push(format!("{} {ty} {bind} {vis} {}", s.name, if s.defined { "DEF" } else { "UND" }));
        }
        for s in &self.sections {
            if s.name.starts_with(".tdata") || s.name.starts_with(".tbss") || s.name.starts_with(".my") {
                let ty = match s.ty {
                    1 => "PROGBITS",
                    8 => "NOBITS",
                    _ => "OTHER",
                };
                let flags: String = [(1, 'W'), (2, 'A'), (4, 'X'), (0x400, 'T')].iter().filter(|(bit, _)| s.flags & bit != 0).map(|&(_, c)| c).collect();
                out.push(format!("SECTION {} {ty} {flags}", s.name));
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn section(&self, name: &str) -> Option<usize> {
        self.sections.iter().position(|s| s.name == name)
    }

    /// Every access of a thread-local object in `.text` is the
    /// general-dynamic sequence of the x86-64 TLS ABI, byte for byte as the
    /// linker requires it to relax it (Drepper, "ELF Handling For
    /// Thread-Local Storage", §4.1.6):
    /// `66 48 8d 3d <TLSGD sym-4>` `66 66 48 e8 <PLT32 __tls_get_addr-4>`.
    /// No other relocation in `.text` refers to a thread-local symbol.
    /// Returns the number of accesses.
    fn general_dynamic_accesses(&self) -> Result<usize, String> {
        let text = self.section(".text").ok_or("no .text")?;
        let code = &self.bytes[self.sections[text].off..self.sections[text].off + self.sections[text].size];
        let in_text: Vec<&Rela> = self.relas.iter().filter(|r| r.target == text).collect();
        let mut n = 0;
        for r in &in_text {
            let sym = &self.symbols[r.sym];
            if sym.ty == STT_TLS && r.ty != R_X86_64_TLSGD {
                return Err(format!("relocation type {} against thread-local '{}' at {:#x}", r.ty, sym.name, r.offset));
            }
            if r.ty != R_X86_64_TLSGD {
                continue;
            }
            let o = r.offset;
            if sym.ty != STT_TLS || r.addend != -4 {
                return Err(format!("R_X86_64_TLSGD against '{}' (type {}) addend {}", sym.name, sym.ty, r.addend));
            }
            if o < 4 || code.get(o - 4..o) != Some(&[0x66, 0x48, 0x8d, 0x3d][..]) || code.get(o + 4..o + 8) != Some(&[0x66, 0x66, 0x48, 0xe8][..]) {
                return Err(format!("not the general-dynamic sequence at {:#x}: {:02x?}", o, code.get(o.saturating_sub(4)..(o + 12).min(code.len()))));
            }
            let call = in_text.iter().find(|c| c.offset == o + 8).ok_or_else(|| format!("no relocation for the call at {:#x}", o + 8))?;
            if call.ty != R_X86_64_PLT32 || self.symbols[call.sym].name != "__tls_get_addr" || call.addend != -4 {
                return Err(format!("the call at {:#x}: type {} against '{}' addend {}", o + 8, call.ty, self.symbols[call.sym].name, call.addend));
            }
            n += 1;
        }
        Ok(n)
    }

    /// The relocation types in `section`'s relocation records.
    fn reloc_types_in(&self, section: &str) -> Vec<u32> {
        let Some(s) = self.section(section) else { return Vec::new() };
        self.relas.iter().filter(|r| r.target == s).map(|r| r.ty).collect()
    }
}

// --- objects -------------------------------------------------------------------

const UNIT: &str = r#"
__thread int t_init = 1;
__thread int t_zero;
static __thread int t_static = 2;
static __thread long t_static_zero;
extern __thread int t_ext;
extern __thread int t_wund __attribute__((weak));
__thread int t_weak __attribute__((weak)) = 3;
__thread int t_hidden __attribute__((visibility("hidden"))) = 4;
_Thread_local int t_arr[100];
__thread const char *t_ptr = "s";
const __thread int t_const = 9;
extern __thread int t_alias __attribute__((alias("t_init")));
int plain = 5;
int use(int k) {
    static __thread int t_local = 5;
    t_static += k;
    t_static_zero += k;
    t_local += k;
    t_arr[k & 63] += k;
    return t_init + t_zero + t_static + (int)t_static_zero + t_ext + t_weak + t_hidden + t_arr[3] + *t_ptr + t_local + t_const + t_alias + plain + (&t_wund != 0);
}
"#;

/// The symbols and sections of [`UNIT`] as docs/COMPAT_AUDIT.md §32 gives
/// gcc's rules: every thread-local symbol is `STT_TLS`, an undefined one
/// too (also a weak one, and an alias); initialized data in `.tdata`
/// (`const` too), zero-initialized in `.tbss`, both `WAT`.
const UNIT_TABLE: [&str; 17] = [
    "SECTION .tbss NOBITS WAT",
    "SECTION .tdata PROGBITS WAT",
    "__tls_get_addr - GLOBAL DEFAULT UND",
    "plain OBJECT GLOBAL DEFAULT DEF",
    "t_alias TLS GLOBAL DEFAULT DEF",
    "t_arr TLS GLOBAL DEFAULT DEF",
    "t_const TLS GLOBAL DEFAULT DEF",
    "t_ext TLS GLOBAL DEFAULT UND",
    "t_hidden TLS GLOBAL HIDDEN DEF",
    "t_init TLS GLOBAL DEFAULT DEF",
    "t_ptr TLS GLOBAL DEFAULT DEF",
    "t_static TLS LOCAL DEFAULT DEF",
    "t_static_zero TLS LOCAL DEFAULT DEF",
    "t_weak TLS WEAK DEFAULT DEF",
    "t_wund TLS WEAK DEFAULT UND",
    "t_zero TLS GLOBAL DEFAULT DEF",
    "use FUNC GLOBAL DEFAULT DEF",
];

/// `section` on thread-local objects: `PROGBITS`, `WAT`, zero-initialized
/// and `const` ones too (franker-native; the Cranelift backend refuses it).
const SECTION_UNIT: &str = r#"
__thread int ts __attribute__((section(".mytls"))) = 1;
__thread int tz __attribute__((section(".mytbss")));
const __thread int tc __attribute__((section(".mytc"))) = 2;
int g(void) { return ts + tz + tc; }
"#;

const SECTION_TABLE: [&str; 8] = [
    "SECTION .mytbss PROGBITS WAT",
    "SECTION .mytc PROGBITS WAT",
    "SECTION .mytls PROGBITS WAT",
    "__tls_get_addr - GLOBAL DEFAULT UND",
    "g FUNC GLOBAL DEFAULT DEF",
    "tc TLS GLOBAL DEFAULT DEF",
    "ts TLS GLOBAL DEFAULT DEF",
    "tz TLS GLOBAL DEFAULT DEF",
];

fn sorted(t: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = t.iter().map(|s| (*s).to_string()).collect();
    v.sort();
    v
}

/// Both backends, -O0 and -O2, on every host (the object is read here, no
/// gcc or readelf needed): the symbols and sections of [`UNIT`] are as
/// documented, every access is the general-dynamic sequence, and the
/// initialization image's pointer has its `R_X86_64_64` relocation.
#[test]
fn tls_objects_are_as_documented() {
    let dir = tmp_dir("doc");
    for backend in ["cranelift", "franker-native"] {
        for opt in ["-O0", "-O2"] {
            let elf = parse(frcc_object(&dir, UNIT, backend, opt, &[]).unwrap_or_else(|e| panic!("{backend} {opt}: {e}")));
            assert_eq!(elf.table(), sorted(&UNIT_TABLE), "{backend} {opt}");
            let n = elf.general_dynamic_accesses().unwrap_or_else(|e| panic!("{backend} {opt}: {e}"));
            // At least one access per object read in `use` (some are
            // combined or folded at -O2; `t_const` is constant).
            assert!(n >= 10, "{backend} {opt}: {n} accesses");
            assert!(elf.reloc_types_in(".tdata").contains(&R_X86_64_64), "{backend} {opt}: .tdata relocations {:?}", elf.reloc_types_in(".tdata"));
        }
    }
    let elf = parse(frcc_object(&dir, SECTION_UNIT, "franker-native", "-O2", &[]).unwrap());
    assert_eq!(elf.table(), sorted(&SECTION_TABLE));
    assert_eq!(elf.general_dynamic_accesses(), Ok(3));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same tables from gcc's object (`-O2 -fPIC`: gcc's general- and
/// local-dynamic models; the symbols and sections do not depend on the
/// model).
#[test]
fn tls_objects_match_gcc() {
    if !have("gcc") {
        eprintln!("skipping: gcc not available");
        return;
    }
    let dir = tmp_dir("gcc");
    for (unit, backends) in [(UNIT, &["cranelift", "franker-native"][..]), (SECTION_UNIT, &["franker-native"][..])] {
        std::fs::write(dir.join("g.c"), unit).unwrap();
        let o = Command::new("gcc").args(["-std=gnu11", "-O2", "-fPIC", "-c", "-o"]).arg(dir.join("g.o")).arg(dir.join("g.c")).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let want = parse(std::fs::read(dir.join("g.o")).unwrap()).table();
        for backend in backends {
            for opt in ["-O0", "-O2"] {
                let elf = parse(frcc_object(&dir, unit, backend, opt, &[]).unwrap_or_else(|e| panic!("{backend} {opt}: {e}")));
                assert_eq!(elf.table(), want, "{backend} {opt}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cranelift's object writer puts thread-local data only in `.tdata` and
/// `.tbss`: `section` on such an object is a precise error naming the
/// backend that implements it, which `--backend auto` uses. A target that
/// is not x86-64 ELF has no implementation of thread-local storage (COFF's
/// `.tls$` is another mechanism): a precise error too.
#[test]
fn tls_refusals_are_precise() {
    let dir = tmp_dir("refuse");
    let e = frcc_object(&dir, SECTION_UNIT, "cranelift", "-O0", &[]).unwrap_err();
    assert!(e.contains("'section(\".mytls\")' on thread-local object 'ts' is not supported by the Cranelift backend") && e.contains("--backend franker-native"), "{e}");
    let elf = parse(frcc_object(&dir, SECTION_UNIT, "auto", "-O0", &[]).unwrap());
    assert_eq!(elf.table(), sorted(&SECTION_TABLE));
    for target in ["x86_64-pc-windows-msvc", "aarch64-unknown-linux-gnu"] {
        let c = dir.join("w.c");
        std::fs::write(&c, "__thread int t = 1; int get(void) { return t; }\n").unwrap();
        let o = Command::new(common::frcc_bin()).args(["emit-object", "--target", target, "--backend", "cranelift", "-o"]).arg(dir.join("w.o")).arg(&c).output().unwrap();
        let e = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && e.contains("thread-local storage ('t') is implemented for x86-64 ELF targets only"), "{target}: {e}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// --- linking ---------------------------------------------------------------------

const LIB: &str = r#"
__thread int tl_counter = 10;
_Thread_local long tl_big[4] = {1, 2, 3, 4};
static __thread int tl_state;
int *tl_counter_addr(void) { return &tl_counter; }
int tl_bump(void) { tl_state += 2; return ++tl_counter + tl_state; }
long tl_sum(void) { long s = 0; for (int i = 0; i < 4; i++) s += tl_big[i]; return s; }
"#;

const MAIN: &str = r#"
#include <pthread.h>
#include <stdio.h>
extern __thread int tl_counter;
extern _Thread_local long tl_big[4];
int *tl_counter_addr(void);
int tl_bump(void);
long tl_sum(void);
static int results[4][3];
static void *run(void *p) {
    long id = (long)p;
    tl_counter += (int)id * 100;
    tl_big[id] += 1000;
    int a = tl_bump();
    results[id][0] = a;
    results[id][1] = tl_counter_addr() == &tl_counter;
    results[id][2] = (int)tl_sum();
    return 0;
}
int main(void) {
    pthread_t t[4];
    for (long k = 0; k < 4; k++) pthread_create(&t[k], 0, run, (void *)k);
    for (int k = 0; k < 4; k++) pthread_join(t[k], 0);
    for (int k = 0; k < 4; k++) printf("%d %d %d %d\n", k, results[k][0], results[k][1], results[k][2]);
    printf("main %d %d %ld\n", tl_counter, tl_counter_addr() == &tl_counter, tl_sum());
    return 0;
}
"#;

/// Thread-local objects defined in one unit and used from another, in
/// every pairing of gcc (which accesses them with the initial- and
/// local-exec models in an executable) and frcc (general dynamic, relaxed
/// by the linker), both backends: each thread's instance, the same address
/// from both units.
#[test]
fn tls_between_frcc_and_gcc() {
    common::cross_check("tls", LIB, MAIN, 5);
}

/// In an executable the linker relaxes frcc's general-dynamic accesses to
/// the local-exec model (`%fs`-relative): no call of `__tls_get_addr` is
/// left, and the program runs.
#[test]
fn tls_accesses_are_relaxed_in_executables() {
    if !have("objdump") || !have("gcc") {
        eprintln!("skipping: objdump or gcc not available");
        return;
    }
    let dir = tmp_dir("relax");
    let src = dir.join("p.c");
    std::fs::write(&src, "#include <stdio.h>\n__thread int a = 4;\nstatic __thread long b;\nint main(void) { b += a; a++; printf(\"%d %ld\\n\", a, b); return 0; }\n").unwrap();
    for backend in ["cranelift", "franker-native"] {
        let exe = dir.join(format!("p-{backend}"));
        let o = Command::new(common::frcc_bin()).args(["build", "--verify-ir", "--backend", backend, "-O2", "-o"]).arg(&exe).arg(&src).output().unwrap();
        assert!(o.status.success(), "{backend}: {}", String::from_utf8_lossy(&o.stderr));
        let run = Command::new(&exe).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&run.stdout), "5 4\n", "{backend}");
        let d = Command::new("objdump").args(["-d", "--no-show-raw-insn"]).arg(&exe).output().unwrap();
        let text = String::from_utf8_lossy(&d.stdout);
        let main = text.split("<main>:").nth(1).and_then(|t| t.split("\n\n").next()).unwrap_or_else(|| panic!("{backend}: no main in the disassembly"));
        assert!(main.contains("%fs:0x0") && !main.contains("__tls_get_addr"), "{backend}: main is\n{main}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The library: only thread-local objects and functions, no reference to an
/// ordinary global object, so franker-native's object compiled for an
/// executable (without `--shared-pic`, whose direct references to exported
/// data `ld -shared` refuses; `tests/shared_pic.rs`) links into a shared
/// library too. In a shared library the linker leaves the general-dynamic
/// sequence alone: `__tls_get_addr` is really called, and `lib_mix` keeps
/// its six integer and two floating-point arguments — all in caller-saved
/// registers, `rdi` among them — live across its accesses.
const SO_LIB: &str = r#"
__thread int lib_pub = 7;
static __thread int lib_n = 10;
static __thread long acc = 1;
__thread double lib_scale = 1.5;
int lib_next(void) { return ++lib_n; }
int *lib_pub_addr(void) { return &lib_pub; }
long lib_mix(long a, long b, long c, long d, long e, long f, double x, double y) {
    long s = a * 3 + acc;
    double t = x * y + lib_scale;
    s ^= b + acc * 7;
    t -= lib_scale * 2;
    s += c * (lib_n + 1);
    t *= lib_pub;
    s -= d + lib_pub;
    acc += s & 15;
    s += f * e + acc;
    t += lib_scale;
    return s + a + b + c + d + e + f + (long)(t * 1000) + (long)(x + y);
}
"#;

const SO_MAIN: &str = r#"
#include <pthread.h>
#include <stdio.h>
extern __thread int lib_pub;
int lib_next(void);
int *lib_pub_addr(void);
long lib_mix(long, long, long, long, long, long, double, double);
static int out[3][4];
static long mixes[3][2];
static void *run(void *p) {
    long id = (long)p;
    lib_pub += (int)id;
    out[id][0] = lib_next();
    out[id][1] = lib_next();
    out[id][2] = lib_pub;
    out[id][3] = lib_pub_addr() == &lib_pub;
    for (int k = 0; k < 2; k++) mixes[id][k] = lib_mix(id, id + 1, id + 2, id + 3, id + 4, id + 5, id * 0.5, id + 0.25);
    return 0;
}
int main(void) {
    pthread_t t[3];
    for (long k = 0; k < 3; k++) pthread_create(&t[k], 0, run, (void *)k);
    for (int k = 0; k < 3; k++) pthread_join(t[k], 0);
    for (int k = 0; k < 3; k++) printf("%d %d %d %d %d %ld %ld\n", k, out[k][0], out[k][1], out[k][2], out[k][3], mixes[k][0], mixes[k][1]);
    printf("main %d %d\n", lib_next(), lib_pub);
    return 0;
}
"#;

const DL_MAIN: &str = r#"
#include <dlfcn.h>
#include <pthread.h>
#include <stdio.h>
static void *lib;
static int (*next)(void);
static int *(*pub_addr)(void);
static long (*mix)(long, long, long, long, long, long, double, double);
static int out[3][4];
static long mixes[3][2];
static void *run(void *p) {
    long id = (long)p;
    int *pub = (int *)dlsym(lib, "lib_pub");
    *pub += (int)id * 2;
    out[id][0] = next();
    out[id][1] = next();
    out[id][2] = *pub;
    out[id][3] = pub_addr() == pub;
    for (int k = 0; k < 2; k++) mixes[id][k] = mix(id, id + 1, id + 2, id + 3, id + 4, id + 5, id * 0.5, id + 0.25);
    return 0;
}
int main(int argc, char **argv) {
    lib = dlopen(argv[1], RTLD_NOW);
    if (!lib) { printf("dlopen: %s\n", dlerror()); return 1; }
    next = (int (*)(void))dlsym(lib, "lib_next");
    pub_addr = (int *(*)(void))dlsym(lib, "lib_pub_addr");
    mix = (long (*)(long, long, long, long, long, long, double, double))dlsym(lib, "lib_mix");
    pthread_t t[3];
    for (long k = 0; k < 3; k++) pthread_create(&t[k], 0, run, (void *)k);
    for (int k = 0; k < 3; k++) pthread_join(t[k], 0);
    for (int k = 0; k < 3; k++) printf("%d %d %d %d %d %ld %ld\n", k, out[k][0], out[k][1], out[k][2], out[k][3], mixes[k][0], mixes[k][1]);
    printf("main %d %d\n", next(), *(int *)dlsym(lib, "lib_pub"));
    return 0;
}
"#;

/// Thread-local objects of a shared library: the library built from gcc's
/// object and from each backend's, a program of each compiler linked
/// against it (an executable's accesses to the library's objects are
/// relaxed to initial exec), and one loading it with `dlopen` (the
/// library's instances are then allocated by `__tls_get_addr`, the case the
/// general-dynamic model exists for). Everything prints what gcc's library
/// and gcc's program print.
#[cfg(unix)]
#[test]
fn tls_in_shared_libraries() {
    if !have("cc") || !have("gcc") {
        eprintln!("skipping: cc or gcc not available");
        return;
    }
    let dir = tmp_dir("so");
    let w = |name: &str, s: &str| std::fs::write(dir.join(name), s).unwrap();
    w("lib.c", SO_LIB);
    w("main.c", SO_MAIN);
    w("dl.c", DL_MAIN);
    let ok = |o: std::process::Output, what: &str| assert!(o.status.success(), "{what}: {}", String::from_utf8_lossy(&o.stderr));
    let gcc_c = |src: &str, obj: &str, pic: &str| ok(Command::new("gcc").args(["-std=gnu11", "-O2", pic, "-c", "-o"]).arg(dir.join(obj)).arg(dir.join(src)).output().unwrap(), obj);
    let frcc_c = |src: &str, obj: &str, backend: &str| {
        ok(Command::new(common::frcc_bin()).args(["emit-object", "--verify-ir", "--backend", backend, "-O2", "-o"]).arg(dir.join(obj)).arg(dir.join(src)).output().unwrap(), obj)
    };
    let run = |exe: &str, args: &[&Path]| -> String {
        let o = Command::new(dir.join(exe)).args(args).output().unwrap();
        assert!(o.status.success(), "{exe}: {}", String::from_utf8_lossy(&o.stdout));
        String::from_utf8(o.stdout).unwrap()
    };
    gcc_c("lib.c", "lib-gcc.o", "-fPIC");
    gcc_c("main.c", "main-gcc.o", "-fPIE");
    gcc_c("dl.c", "dl-gcc.o", "-fPIE");
    for be in ["cranelift", "franker-native"] {
        frcc_c("lib.c", &format!("lib-{be}.o"), be);
        frcc_c("main.c", &format!("main-{be}.o"), be);
        frcc_c("dl.c", &format!("dl-{be}.o"), be);
    }
    let mut want: Option<(String, String)> = None;
    for lib in ["gcc", "cranelift", "franker-native"] {
        let libdir = dir.join(format!("l-{lib}"));
        std::fs::create_dir_all(&libdir).unwrap();
        ok(Command::new("cc").args(["-shared", "-o"]).arg(libdir.join("libtl.so")).arg(dir.join(format!("lib-{lib}.o"))).output().unwrap(), &format!("libtl.so from {lib}"));
        for main in ["gcc", "cranelift", "franker-native"] {
            let exe = format!("m-{lib}-{main}");
            let rpath = format!("-Wl,-rpath,{}", libdir.display());
            ok(Command::new("cc").arg("-o").arg(dir.join(&exe)).arg(dir.join(format!("main-{main}.o"))).arg("-L").arg(&libdir).args(["-ltl", &rpath, "-pthread"]).output().unwrap(), &exe);
            let linked = run(&exe, &[]);
            let exe = format!("d-{lib}-{main}");
            ok(Command::new("cc").arg("-o").arg(dir.join(&exe)).arg(dir.join(format!("dl-{main}.o"))).args(["-pthread", "-ldl"]).output().unwrap(), &exe);
            let loaded = run(&exe, &[&libdir.join("libtl.so")]);
            match &want {
                None => {
                    // gcc's library and program: each thread's own
                    // instances (lib_pub 7 + id, or 7 + 2 id through
                    // `dlsym`), the main thread's untouched.
                    let prefixes = |s: &str, pubs: [i32; 3]| {
                        let l: Vec<&str> = s.lines().collect();
                        l.len() == 4 && (0..3).all(|k| l[k].starts_with(&format!("{k} 11 12 {} 1 ", pubs[k]))) && l[3] == "main 11 7"
                    };
                    assert!(prefixes(&linked, [7, 8, 9]) && prefixes(&loaded, [7, 9, 11]), "gcc:\n{linked}\n{loaded}");
                    want = Some((linked, loaded));
                }
                Some((wl, wd)) => {
                    assert_eq!(&linked, wl, "library {lib}, program {main}");
                    assert_eq!(&loaded, wd, "dlopen: library {lib}, program {main}");
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

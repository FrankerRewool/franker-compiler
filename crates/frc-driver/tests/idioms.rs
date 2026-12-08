//! Idiom probes of the franker-native backend
//! (`docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md` §3.1 and §8.2).
//!
//! Each probe is a small function copied from an OpenSSL idiom, together
//! with a check of the instructions gcc emits for it (a rotate, a byte
//! swap, one `mul`, a tail call, …). The test compiles the probes with
//! `frcc emit-asm --backend franker-native -O3`, applies each check to the
//! listing and compares the outcome with the state recorded in
//! [`EXPECTED`]. That makes it a ratchet:
//!
//! * a probe recorded as `Missing` whose check now holds fails the test
//!   until its entry is changed to `Done` (the optimization landed: record
//!   it in `COMPAT_AUDIT.md` and the CHANGELOG);
//! * a probe recorded as `Done` whose check no longer holds is a
//!   regression.
//!
//! The listing is the backend's own (`emit-asm`), so no disassembler is
//! needed and the test runs on any host (`--target` selects the Linux ELF
//! target the backend supports).

mod common;

use std::collections::BTreeMap;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// The check holds: the backend emits gcc's form.
    Done,
    /// Not implemented yet: the check does not hold.
    Missing,
}

use State::{Done, Missing};

/// The probes, without any header (the test runs on hosts without a C
/// library). Every function is exported so that it is kept.
const PROBES: &str = r"
typedef unsigned int u32;
typedef unsigned long u64;
typedef unsigned __int128 u128;

/* md32_common.inc ROTATE with a constant count. */
u32 rot32(u32 a) { return (((a) << (7)) | (((a) & 0xffffffff) >> (32 - (7)))); }

/* keccak1600.c ROL64 with a count from a constant table. */
static const unsigned char rhot[5] = { 0, 1, 62, 28, 27 };
static u64 ROL64(u64 val, int offset)
{
    if (offset == 0)
        return val;
    return (val << offset) | (val >> (64 - offset));
}
u64 rol_tab(u64 x) { return ROL64(x, rhot[3]); }

/* The count alone: loads from the constant table at constant indexes. */
int rol_count(void) { return rhot[3] + rhot[4]; }

/* md32_common.inc HOST_c2l, big-endian. */
u32 load_be32(const unsigned char *c)
{
    unsigned long l;
    u32 r;
    (l = (((unsigned long)(*((c)++))) << 24), l |= (((unsigned long)(*((c)++))) << 16),
     l |= (((unsigned long)(*((c)++))) << 8), l |= (((unsigned long)(*((c)++)))));
    r = (u32)l;
    return r;
}

/* MD5's HOST_c2l, little-endian. */
u32 load_le32(const unsigned char *c)
{
    unsigned long l;
    (l = (((unsigned long)(*((c)++)))), l |= (((unsigned long)(*((c)++))) << 8),
     l |= (((unsigned long)(*((c)++))) << 16), l |= (((unsigned long)(*((c)++))) << 24));
    return (u32)l;
}

/* bn_local.h BN_UMULT_HIGH. */
u64 mulhi(u64 a, u64 b) { return (u64)(((u128)a * b) >> 64); }

/* curve448 f_impl64.c: accum += (dwide)a * b. */
u128 mac(u128 acc, u64 a, u64 b) { return acc + (u128)a * b; }

/* EVP-style wrapper. */
int callee(void *p, int x);
int wrapper(void *p, int x) { return callee(p, x + 1); }

/* Getter. */
struct obj { int a; long b; void *c; };
long get_b(const struct obj *o) { return o->b; }

/* Early returns. */
int check(struct obj *o, int v)
{
    if (o == 0)
        return 0;
    if (v < 0)
        return -1;
    o->a = v;
    return 1;
}

/* An ALU operation with a memory operand used once. */
u64 xor5(const u64 *a) { return a[0] ^ a[5] ^ a[10] ^ a[15] ^ a[20]; }

/* A small multiply. */
long mul3(long x) { return x * 3; }

/* Byte swaps: glibc's htons/htonl/bswap_64 (`__builtin_bswap*`),
   OpenSSL's BSWAP4/BSWAP8/PULL64 where they use the builtins. */
unsigned short bswap16(unsigned short x) { return __builtin_bswap16(x); }
u32 bswap32(u32 x) { return __builtin_bswap32(x); }
u64 bswap64(u64 x) { return __builtin_bswap64(x); }

/* packet.c wpacket_intern_close: one compare tested by two branches. */
struct wsub { u64 pwritten; unsigned flags; };
struct wpkt { u64 written; unsigned char *buf; };
int g(void);
int two_branches(struct wpkt *pkt, struct wsub *sub)
{
    u64 packlen = pkt->written - sub->pwritten;
    if (packlen == 0 && (sub->flags & 1) != 0)
        return 0;
    if (packlen == 0 && (sub->flags & 2) != 0) {
        pkt->written -= 3;
        return 1;
    }
    return (int)packlen + g();
}
";

/// The recorded state of every probe (audit §8.2).
const EXPECTED: &[(&str, State)] = &[
    // Audit R1 (`docs/COMPAT_AUDIT.md` §42.1); `rol_tab` with R7's folded
    // count.
    ("rot32", Done),
    ("rol_tab", Done),
    // Audit R2b (`docs/COMPAT_AUDIT.md` §42.2).
    ("load_be32", Done),
    ("load_le32", Done),
    // Audit R3a (`docs/COMPAT_AUDIT.md` §43.1).
    ("mulhi", Done),
    // Audit R3b (`docs/COMPAT_AUDIT.md` §43.2).
    ("mac", Done),
    // Audit S2 (`docs/COMPAT_AUDIT.md` §44.2).
    ("wrapper", Done),
    // Audit S1b (`docs/COMPAT_AUDIT.md` §44.3).
    ("check", Done),
    ("get_b", Done),
    // Audit R5 (`docs/COMPAT_AUDIT.md` §45.1).
    ("xor5", Done),
    ("mul3", Missing),
    // Audit R2a (`docs/COMPAT_AUDIT.md` §41.3).
    ("bswap16", Done),
    ("bswap32", Done),
    ("bswap64", Done),
    // Audit R7 (`docs/COMPAT_AUDIT.md` §41.4).
    ("rol_count", Done),
    // Audit R8 (`docs/COMPAT_AUDIT.md` §41.5).
    ("two_branches", Done),
];

/// The instructions of one function, lower-case, with single spaces.
type Insts = [String];

fn op(i: &str) -> &str {
    i.split(' ').next().unwrap_or("")
}

fn count(f: &Insts, mnemonic: &str) -> usize {
    f.iter().filter(|i| op(i) == mnemonic).count()
}

fn has(f: &Insts, mnemonic: &str) -> bool {
    count(f, mnemonic) > 0
}

fn mentions(f: &Insts, text: &str) -> usize {
    f.iter().filter(|i| i.contains(text)).count()
}

/// The check of each probe: does the listing have gcc's form (audit §8.2)?
fn check(name: &str, f: &Insts) -> bool {
    match name {
        // A rotate, and neither of the two shifts it replaces.
        "rot32" => (has(f, "rol") || has(f, "ror")) && !has(f, "shl") && !has(f, "shr"),
        // `rol r, 28` (or `ror r, 36`), and no load of the table.
        "rol_tab" => f.iter().any(|i| (op(i) == "rol" && i.ends_with(", 28")) || (op(i) == "ror" && i.ends_with(", 36"))) && mentions(f, "rhot") == 0,
        // One 32-bit load and a byte swap.
        "load_be32" => mentions(f, "dword ptr [") == 1 && mentions(f, "byte ptr [") == 0 && has(f, "bswap"),
        // One 32-bit load.
        "load_le32" => mentions(f, "dword ptr [") == 1 && mentions(f, "byte ptr [") == 0,
        // One one-operand `mul`, no partial products.
        "mulhi" => count(f, "mul") == 1 && !has(f, "imul"),
        // `mul`, then `add` and `adc` for the 128-bit sum.
        "mac" => has(f, "mul") && has(f, "add") && has(f, "adc") && !has(f, "imul"),
        // A tail call: `jmp callee`, no `call`.
        "wrapper" => !has(f, "call") && f.iter().any(|i| op(i) == "jmp" && i.contains("callee")),
        // At most one full epilogue.
        "check" => count(f, "leave") + f.iter().filter(|i| *i == "pop rbp").count() <= 1,
        // No frame.
        "get_b" => !f.iter().any(|i| i == "push rbp"),
        // An `xor` with a memory operand.
        "xor5" => f.iter().any(|i| op(i) == "xor" && i.contains("qword ptr [")),
        // `lea`, no `imul`.
        "mul3" => has(f, "lea") && !has(f, "imul"),
        // `rol r16, 8`, none of the shifts and masks of an expansion.
        "bswap16" => f.iter().any(|i| op(i) == "rol" && i.ends_with(", 8")) && !has(f, "shl") && !has(f, "shr") && !has(f, "or"),
        // `bswap`, no shifts.
        "bswap32" | "bswap64" => has(f, "bswap") && !has(f, "shl") && !has(f, "shr"),
        // A constant: no load, no mention of the table.
        "rol_count" => mentions(f, "rhot") == 0 && mentions(f, "ptr [") == 0,
        // The compare is not materialized: no `setcc`.
        "two_branches" => !f.iter().any(|i| op(i).starts_with("set")),
        _ => panic!("no check for probe {name}"),
    }
}

/// Split a franker-native listing into functions: a function starts at a
/// line `name:` in the first column; local labels start with `.`.
fn functions(listing: &str) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in listing.lines() {
        if line.starts_with(';') || line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            if let Some(name) = line.strip_suffix(':') {
                if !name.starts_with('.') {
                    current = Some(name.to_string());
                    out.entry(name.to_string()).or_default();
                }
                continue;
            }
        }
        let inst = line.split(';').next().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        if let (Some(name), false) = (&current, inst.is_empty()) {
            out.get_mut(name).expect("function started").push(inst);
        }
    }
    out
}

fn listing() -> String {
    let dir = std::env::temp_dir().join(format!("frcc-idioms-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("probes.c");
    std::fs::write(&src, PROBES).unwrap();
    let o = Command::new(common::frcc_bin()).args(["emit-asm", "--target", "x86_64-unknown-linux-gnu", "--backend", "franker-native", "-O3", "--verify-ir"]).arg(&src).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(o.status.success(), "emit-asm failed: {}", String::from_utf8_lossy(&o.stderr));
    assert!(o.stderr.is_empty(), "unexpected diagnostics: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}

#[test]
fn idiom_probes_match_the_recorded_state() {
    let text = listing();
    let fns = functions(&text);
    let mut report = Vec::new();
    for &(name, want) in EXPECTED {
        let f = fns.get(name).unwrap_or_else(|| panic!("probe {name} is not in the listing:\n{text}"));
        assert!(!f.is_empty(), "probe {name} has no instructions:\n{text}");
        let got = if check(name, f) { Done } else { Missing };
        if got != want {
            let what = match got {
                Done => "now has gcc's form: change its entry in EXPECTED to Done and record the change",
                Missing => "lost gcc's form (a regression)",
            };
            report.push(format!("probe {name} {what}:\n    {}", f.join("\n    ")));
        }
    }
    assert!(report.is_empty(), "{}", report.join("\n\n"));
}

#[test]
fn listing_parser_finds_functions_and_skips_labels() {
    let fns = functions("; header\nf:\n    push rbp\n.L0_0:\n    mov eax, 1 ; note\n    ret\n\ng:\n    ret\n");
    assert_eq!(fns.len(), 2);
    assert_eq!(fns["f"], ["push rbp", "mov eax, 1", "ret"]);
    assert_eq!(fns["g"], ["ret"]);
}

/// gcc 15.2's code for the probes (`gcc -O3 -fPIC` with Ubuntu's hardening
/// turned off, `objdump -d -M intel`; audit §3.1), written in the
/// listing's notation: decimal immediates, the symbol of a relocated jump
/// target, local labels for branch targets.
const GCC: &[(&str, &[&str])] = &[
    ("rot32", &["mov eax, edi", "rol eax, 7", "ret"]),
    ("rol_tab", &["mov rax, rdi", "rol rax, 28", "ret"]),
    ("load_be32", &["mov eax, dword ptr [rdi]", "bswap eax", "ret"]),
    ("load_le32", &["mov eax, dword ptr [rdi]", "ret"]),
    ("mulhi", &["mov rax, rdi", "mul rsi", "mov rax, rdx", "ret"]),
    ("mac", &["mov rax, rdx", "mul rcx", "add rax, rdi", "adc rdx, rsi", "ret"]),
    ("wrapper", &["add esi, 1", "jmp callee"]),
    ("check", &["test rdi, rdi", "je .l1", "mov eax, -1", "test esi, esi", "js .l2", "mov dword ptr [rdi], esi", "mov eax, 1", "ret", "xor eax, eax", "ret"]),
    ("get_b", &["mov rax, qword ptr [rdi + 8]", "ret"]),
    ("xor5", &["mov rax, qword ptr [rdi]", "xor rax, qword ptr [rdi + 40]", "xor rax, qword ptr [rdi + 80]", "xor rax, qword ptr [rdi + 120]", "xor rax, qword ptr [rdi + 160]", "ret"]),
    ("mul3", &["lea rax, [rdi + rdi*2]", "ret"]),
    ("bswap16", &["mov eax, edi", "rol ax, 8", "ret"]),
    ("bswap32", &["mov eax, edi", "bswap eax", "ret"]),
    ("bswap64", &["mov rax, rdi", "bswap rax", "ret"]),
    ("rol_count", &["mov eax, 55", "ret"]),
    (
        "two_branches",
        &[
            "mov rdx, qword ptr [rdi]",
            "push rbx",
            "mov rbx, rdx",
            "sub rbx, qword ptr [rsi]",
            "jne .l1",
            "mov ecx, dword ptr [rsi + 8]",
            "xor eax, eax",
            "test cl, 1",
            "jne .l2",
            "and ecx, 2",
            "jne .l3",
            "call g",
            "add eax, ebx",
            "pop rbx",
            "ret",
            "sub rdx, 3",
            "mov eax, 1",
            "pop rbx",
            "mov qword ptr [rdi], rdx",
            "ret",
        ],
    ),
];

#[test]
fn every_check_accepts_gccs_code() {
    assert_eq!(GCC.iter().map(|g| g.0).collect::<Vec<_>>(), EXPECTED.iter().map(|e| e.0).collect::<Vec<_>>());
    for &(name, code) in GCC {
        let f: Vec<String> = code.iter().map(|s| (*s).to_string()).collect();
        assert!(check(name, &f), "the check of {name} rejects gcc's code");
    }
}

#[test]
fn every_entry_is_a_probe_with_a_check() {
    for &(name, _) in EXPECTED {
        assert!(PROBES.contains(&format!(" {name}(")), "probe {name} is not defined in PROBES");
        let ok = std::panic::catch_unwind(|| check(name, &["ret".to_string()]));
        assert!(ok.is_ok(), "probe {name} has no check");
    }
}

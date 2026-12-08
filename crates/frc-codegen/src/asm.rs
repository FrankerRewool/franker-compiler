//! Inline `asm` for both backends (docs/COMPAT_AUDIT.md §33, step G11).
//!
//! Every `asm` instruction of a module becomes machine code here, the same
//! for both backends: its operands get their registers from
//! [`frc_ir::asm::allocate`], its template is expanded with them (gcc's
//! operand printing for x86-64 AT&T syntax, [`expand`]), and all templates
//! of the module are assembled by the GNU assembler in one run, each into
//! a section of its own (`.text.frcc_asm_K`). The object it writes is read
//! back ([`Snippet`]): the bytes of each template and its relocations —
//! against symbols by name, or against the labels of an `asm goto`, which
//! the template refers to as undefined symbols `__frcc_asm_goto_K_N`.
//!
//! A template must stay a piece of code inside its function: one that
//! switches sections, defines a global symbol or refers to its own labels
//! from data (or to another template's labels) is refused with E0900,
//! never assembled into something else. A template that aligns its code
//! (`.align`, `.p2align`, `.balign`: OpenSSL's `x86_64-gcc.c`) is
//! assembled at offset 0 of a section with that alignment
//! ([`Snippet::align`]); the backends place its bytes at a multiple of it,
//! NOPs before them, in a function aligned to at least as much, so every
//! alignment inside it holds where it runs. The
//! assembler's own errors are reported with the line of the template they
//! are on.
//!
//! The assembler is `as --64`, or the command in `FRCC_AS` (words split at
//! whitespace). The result of a run is cached by the assembler input, so
//! the driver (which reports errors with their source location) and the
//! backend after it run the assembler once.

use frc_ir::{AsmData, AsmOperandKind as K, AsmReg, Inst, InstKind, Module};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// ELF x86-64 relocation types the splicer itself looks at.
pub const R_X86_64_64: u32 = 1;
pub const R_X86_64_PC32: u32 = 2;
pub const R_X86_64_PLT32: u32 = 4;

/// The machine code of one `asm` statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    pub bytes: Vec<u8>,
    pub relocs: Vec<SnippetReloc>,
    /// The register of every operand ([`frc_ir::asm::allocate`]).
    pub regs: Vec<Option<AsmReg>>,
    /// The template names `rsp` or `rbp` (in any width) itself: it relies
    /// on the frame of the function it is in.
    pub uses_frame_registers: bool,
    /// The template after operand substitution (listings).
    pub text: String,
    /// The alignment its bytes need (a power of two; 1 when the template
    /// aligns nothing): the assembler's padding inside them is computed
    /// from an address that is a multiple of it.
    pub align: u64,
}

/// A relocation in a snippet: ELF type, the 4- or 8-byte field at `offset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetReloc {
    pub offset: u64,
    pub r_type: u32,
    pub target: SnippetTarget,
    pub addend: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnippetTarget {
    /// A symbol by name (undefined in the template); `tls`: the assembler
    /// marked it thread-local (`STT_TLS`).
    Symbol { name: String, tls: bool },
    /// Label N of an `asm goto`: always a 4-byte PC-relative field
    /// (`R_X86_64_PC32` or `R_X86_64_PLT32`).
    Label(u32),
}

/// The snippets of a module, by (function index, instruction).
#[derive(Debug, Default)]
pub struct Snippets {
    map: HashMap<(usize, Inst), Snippet>,
}

impl Snippets {
    pub fn get(&self, function: usize, inst: Inst) -> Option<&Snippet> {
        self.map.get(&(function, inst))
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Every snippet with its (function index, instruction), in that order.
    pub fn entries(&self) -> Vec<(usize, Inst, &Snippet)> {
        let mut v: Vec<(usize, Inst, &Snippet)> = self.map.iter().map(|(&(f, i), s)| (f, i, s)).collect();
        v.sort_by_key(|&(f, i, _)| (f, i.index()));
        v
    }

    /// Every symbol the snippets refer to, once, sorted by name (the
    /// object's symbol table does not depend on hash order); `true`: the
    /// assembler marked it thread-local.
    pub fn symbols(&self) -> Vec<(String, bool)> {
        let mut out: Vec<(String, bool)> = Vec::new();
        for s in self.map.values() {
            for r in &s.relocs {
                if let SnippetTarget::Symbol { name, tls } = &r.target {
                    out.push((name.clone(), *tls));
                }
            }
        }
        out.sort();
        // (A name marked thread-local in one snippet is thread-local.)
        out.dedup_by(|b, a| {
            if a.0 == b.0 {
                a.1 |= b.1;
                true
            } else {
                false
            }
        });
        out
    }
}

/// The errors of [`assemble`] as one codegen error: the first message, in
/// its function; "unsupported" (E0900) when any of them is.
pub fn codegen_error(m: &Module, errors: &[AsmError]) -> crate::CodegenError {
    let Some(first) = errors.first() else { return crate::CodegenError::new("inline asm: no machine code") };
    let message = format!("inline asm: {}", first.message);
    let e = if errors.iter().any(|e| e.unsupported) { crate::CodegenError::unsupported(message) } else { crate::CodegenError::new(message) };
    e.in_function(m.functions[first.function].name.clone())
}

/// Why an `asm` statement has no machine code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsmError {
    /// The function (index in the module) and the `asm` instruction.
    pub function: usize,
    pub inst: Inst,
    pub message: String,
    /// Not implemented by frcc (E0900), as opposed to an error in the
    /// template or an assembler that cannot run.
    pub unsupported: bool,
}

/// Does the module have inline `asm`?
pub fn has_asm(m: &Module) -> bool {
    m.functions.iter().any(|f| !f.is_declaration() && f.insts.iter().any(|i| matches!(i.kind, InstKind::Asm(_))))
}

/// The `asm` instructions of the defined functions, in module order.
fn collect(m: &Module) -> Vec<(usize, Inst, &AsmData)> {
    let mut out = Vec::new();
    for (fi, f) in m.functions.iter().enumerate() {
        for &b in &f.layout {
            for &i in &f.block(b).insts {
                if let InstKind::Asm(a) = &f.inst(i).kind {
                    out.push((fi, i, &**a));
                }
            }
        }
    }
    out
}

const Q: [&str; 16] = ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
const D: [&str; 16] = ["eax", "ecx", "edx", "ebx", "esp", "ebp", "esi", "edi", "r8d", "r9d", "r10d", "r11d", "r12d", "r13d", "r14d", "r15d"];
const W: [&str; 16] = ["ax", "cx", "dx", "bx", "sp", "bp", "si", "di", "r8w", "r9w", "r10w", "r11w", "r12w", "r13w", "r14w", "r15w"];
const B: [&str; 16] = ["al", "cl", "dl", "bl", "spl", "bpl", "sil", "dil", "r8b", "r9b", "r10b", "r11b", "r12b", "r13b", "r14b", "r15b"];
const H: [&str; 4] = ["ah", "ch", "dh", "bh"];

/// The name of general-purpose register `r` in `size` bytes.
fn gpr_name(r: u8, size: u32) -> &'static str {
    let r = usize::from(r & 15);
    match size {
        1 => B[r],
        2 => W[r],
        4 => D[r],
        _ => Q[r],
    }
}

/// gcc's `%z`: the AT&T suffix of an operand of `size` bytes.
fn suffix(size: u32) -> &'static str {
    match size {
        1 => "b",
        2 => "w",
        4 => "l",
        _ => "q",
    }
}

/// The label symbol of label `n` of snippet `k`.
fn label_symbol(k: usize, n: usize) -> String {
    format!("__frcc_asm_goto_{k}_{n}")
}

/// Print operand `n` with operand code `code` (gcc's `print_operand` for
/// x86-64 AT&T syntax, for the operand kinds and codes semantic analysis
/// lets through: docs/COMPAT_AUDIT.md §33).
fn operand(a: &AsmData, regs: &[Option<AsmReg>], k: usize, code: Option<u8>, n: usize, out: &mut String) {
    let ops = &a.operands;
    if n >= ops.len() {
        // `%lN`: a label.
        out.push_str(&label_symbol(k, n - ops.len()));
        return;
    }
    let size = ops[n].size;
    // A tied input prints as its output's place, in its own size.
    let owner = a.owner(n);
    let reg = regs.get(n).copied().flatten().or_else(|| regs.get(owner).copied().flatten());
    match (ops[owner].kind, reg) {
        (K::Gpr(_), Some(AsmReg::Gpr(r))) => match code {
            None | Some(b'P' | b'p') => {
                let _ = write!(out, "%{}", gpr_name(r, size));
            }
            Some(b'b') => {
                let _ = write!(out, "%{}", gpr_name(r, 1));
            }
            Some(b'h') => {
                // gcc: the high byte of a, b, c, d; the 16-bit name of the
                // other legacy registers (`%si`); sema keeps r8–r15 away
                // ("extended registers have no high halves").
                let name = H.get(usize::from(r)).copied().unwrap_or_else(|| gpr_name(r, 2));
                let _ = write!(out, "%{name}");
            }
            Some(b'w') => {
                let _ = write!(out, "%{}", gpr_name(r, 2));
            }
            Some(b'k') => {
                let _ = write!(out, "%{}", gpr_name(r, 4));
            }
            Some(b'q') => {
                let _ = write!(out, "%{}", gpr_name(r, 8));
            }
            Some(b'z') => out.push_str(suffix(size)),
            Some(b'V') => out.push_str(gpr_name(r, size)),
            Some(b'a') => {
                let _ = write!(out, "(%{})", gpr_name(r, 8));
            }
            Some(_) => {
                let _ = write!(out, "%{}", gpr_name(r, size));
            }
        },
        (K::Xmm(_), Some(AsmReg::Xmm(x))) => {
            let _ = match code {
                Some(b't') => write!(out, "%ymm{x}"),
                Some(b'g') => write!(out, "%zmm{x}"),
                _ => write!(out, "%xmm{x}"),
            };
        }
        (K::Mem, Some(AsmReg::Gpr(r))) => {
            let _ = match code {
                Some(b'z') => write!(out, "{}", suffix(size)),
                Some(b'H') => write!(out, "8(%{})", gpr_name(r, 8)),
                _ => write!(out, "(%{})", gpr_name(r, 8)),
            };
        }
        (K::Imm(v), _) => {
            let _ = match code {
                Some(b'c' | b'P' | b'p' | b'a') => write!(out, "{v}"),
                Some(b'n') => write!(out, "{}", v.wrapping_neg()),
                _ => write!(out, "${v}"),
            };
        }
        // Flags are never printed (semantic analysis refused it); nothing
        // else is left without a register.
        _ => {}
    }
}

/// The template of extended `asm` `a` with its operands, `%=` and `%%`
/// replaced (`k`: the statement's number in the module).
pub fn expand(a: &AsmData, regs: &[Option<AsmReg>], k: usize) -> String {
    if a.basic {
        return a.template.clone();
    }
    let t = a.template.as_bytes();
    let mut out = String::with_capacity(t.len() + 16);
    let mut i = 0;
    let mut lit = 0;
    while i < t.len() {
        if t[i] != b'%' {
            i += 1;
            continue;
        }
        out.push_str(&a.template[lit..i]);
        i += 1;
        match t.get(i) {
            Some(b'%') => {
                out.push('%');
                i += 1;
            }
            Some(b'=') => {
                let _ = write!(out, "{k}");
                i += 1;
            }
            _ => {
                let code = t.get(i).copied().filter(u8::is_ascii_alphabetic);
                if code.is_some() {
                    i += 1;
                }
                let start = i;
                while i < t.len() && t[i].is_ascii_digit() {
                    i += 1;
                }
                match a.template[start..i].parse::<usize>() {
                    Ok(n) => operand(a, regs, k, code, n, &mut out),
                    // (Semantic analysis leaves no other `%` sequence.)
                    Err(_) => out.push('%'),
                }
            }
        }
        lit = i;
    }
    out.push_str(&a.template[lit..]);
    out
}

/// A directive of the template that leaves its section, if any.
fn section_switch(text: &str) -> Option<String> {
    first_directive(text, &[".section", ".pushsection", ".popsection", ".previous", ".text", ".data", ".bss", ".subsection"])
}

/// A directive of the template that changes a symbol and leaves nothing in
/// the assembler's object for the symbol checks to find (GNU `as` drops a
/// `.weak f` that nothing in the object uses; `.weakref` and `.symver`
/// only act at link time), if any.
fn symbol_directive(text: &str) -> Option<String> {
    first_directive(text, &[".weak", ".weakref", ".symver"])
}

/// The first directive of `directives` in the template: it is split into
/// statements (lines and `;`), comments removed, labels in front skipped.
fn first_directive(text: &str, directives: &[&str]) -> Option<String> {
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        for stmt in line.split(';') {
            let mut s = stmt.trim();
            // Labels: `name:` or `1:`.
            while let Some(colon) = s.find(':') {
                let label = &s[..colon];
                if !label.is_empty() && label.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'$')) {
                    s = s[colon + 1..].trim_start();
                } else {
                    break;
                }
            }
            let word = s.split(|c: char| c.is_whitespace() || c == ',').next().unwrap_or("");
            if directives.contains(&word) {
                return Some(word.to_string());
            }
        }
    }
    None
}

/// Does the template name `rsp` or `rbp` (any width) itself?
fn names_frame_registers(text: &str) -> bool {
    const NAMES: [&str; 8] = ["rsp", "esp", "spl", "sp", "rbp", "ebp", "bpl", "bp"];
    let b = text.as_bytes();
    let mut i = 0;
    while let Some(p) = text[i..].find('%') {
        let at = i + p + 1;
        let end = b[at..].iter().position(|c| !c.is_ascii_alphanumeric()).map_or(b.len(), |e| at + e);
        if NAMES.contains(&&text[at..end]) {
            return true;
        }
        i = at;
        if i >= b.len() {
            break;
        }
    }
    false
}

/// What one run of the assembler gave.
#[derive(Debug, Clone)]
enum AsRun {
    Object(Vec<u8>),
    /// It ran and refused the input: its messages.
    Rejected(String),
    /// It could not be run.
    Failed(String),
}

/// Assembler runs by input text (the last few).
static CACHE: Mutex<Vec<(String, Arc<AsRun>)>> = Mutex::new(Vec::new());
static RUNS: AtomicU64 = AtomicU64::new(0);

/// The assembler command: `FRCC_AS` or `as --64`.
fn assembler() -> (String, Vec<String>) {
    match std::env::var("FRCC_AS") {
        Ok(v) if !v.trim().is_empty() => {
            let mut w = v.split_whitespace().map(str::to_string);
            let prog = w.next().unwrap_or_default();
            (prog, w.collect())
        }
        _ => ("as".to_string(), vec!["--64".to_string()]),
    }
}

fn run_assembler(src: &str) -> Arc<AsRun> {
    let (prog, args) = assembler();
    run_with(&prog, &args, src)
}

/// One run of `prog args -o OBJ INPUT` on `src`, cached.
fn run_with(prog: &str, args: &[String], src: &str) -> Arc<AsRun> {
    // (The command is part of the key: `FRCC_AS` may change.)
    let key = format!("{prog} {}\n{src}", args.join(" "));
    if let Ok(cache) = CACHE.lock() {
        if let Some((_, r)) = cache.iter().find(|(s, _)| *s == key) {
            return Arc::clone(r);
        }
    }
    let id = format!("frcc-asm-{}-{}", std::process::id(), RUNS.fetch_add(1, Ordering::Relaxed));
    let dir = std::env::temp_dir();
    let (s_path, o_path) = (dir.join(format!("{id}.s")), dir.join(format!("{id}.o")));
    let run = (|| {
        if let Err(e) = std::fs::write(&s_path, src) {
            return AsRun::Failed(format!("cannot write the assembler input '{}': {e}", s_path.display()));
        }
        let out = std::process::Command::new(prog).args(args).arg("-o").arg(&o_path).arg(&s_path).output();
        let _ = std::fs::remove_file(&s_path);
        match out {
            Err(e) => AsRun::Failed(format!("cannot run the assembler '{prog}': {e} (inline 'asm' needs the GNU assembler for x86-64 ELF; set FRCC_AS to its command)")),
            Ok(o) if o.status.success() => {
                let r = std::fs::read(&o_path).map_or_else(|e| AsRun::Failed(format!("cannot read the assembler output '{}': {e}", o_path.display())), AsRun::Object);
                let _ = std::fs::remove_file(&o_path);
                r
            }
            Ok(o) => {
                let _ = std::fs::remove_file(&o_path);
                AsRun::Rejected(String::from_utf8_lossy(&o.stderr).into_owned())
            }
        }
    })();
    let run = Arc::new(run);
    // (A run that could not start is not cached: the environment may change.)
    if !matches!(*run, AsRun::Failed(_)) {
        if let Ok(mut cache) = CACHE.lock() {
            if cache.len() >= 4 {
                cache.remove(0);
            }
            cache.push((key, Arc::clone(&run)));
        }
    }
    run
}

/// Assemble every `asm` statement of `m`.
///
/// # Errors
/// Every statement that has no machine code, with the reason.
pub fn assemble(m: &Module) -> Result<Arc<Snippets>, Vec<AsmError>> {
    let items = collect(m);
    if items.is_empty() {
        return Ok(Arc::new(Snippets::default()));
    }
    let mut errors = Vec::new();
    let err = |(fi, inst, _): &(usize, Inst, &AsmData), message: String, unsupported: bool| AsmError { function: *fi, inst: *inst, message, unsupported };
    let mut src = String::new();
    // Line (1-based) of the first template line of every statement.
    let mut starts = Vec::with_capacity(items.len());
    let mut texts = Vec::with_capacity(items.len());
    let mut regs_of = Vec::with_capacity(items.len());
    let mut line = 1usize;
    for (k, item) in items.iter().enumerate() {
        let a = item.2;
        let regs = match frc_ir::asm::allocate(&a.operands, &a.clobbers) {
            Ok(r) => r,
            Err(e) => {
                errors.push(err(item, e, false));
                vec![None; a.operands.len()]
            }
        };
        let text = expand(a, &regs, k);
        if let Some(d) = section_switch(&text) {
            errors.push(err(item, format!("an 'asm' statement that switches sections ('{d}') is not supported by this version of frcc"), true));
        } else if let Some(d) = symbol_directive(&text) {
            errors.push(err(item, format!("an 'asm' statement with the directive '{d}' (it changes a symbol outside the statement) is not supported by this version of frcc"), true));
        }
        let _ = writeln!(src, ".section .text.frcc_asm_{k},\"ax\",@progbits");
        line += 1;
        starts.push(line);
        src.push_str(&text);
        if !text.ends_with('\n') {
            src.push('\n');
        }
        line += text.matches('\n').count() + usize::from(!text.ends_with('\n'));
        texts.push(text);
        regs_of.push(regs);
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let obj = match &*run_assembler(&src) {
        AsRun::Object(o) => o.clone(),
        AsRun::Failed(msg) => return Err(items.iter().map(|it| err(it, msg.clone(), false)).take(1).collect()),
        AsRun::Rejected(stderr) => return Err(assembler_errors(stderr, &starts, &items)),
    };
    let elf = match Elf::parse(&obj) {
        Ok(e) => e,
        Err(msg) => return Err(vec![err(&items[0], format!("cannot read the assembler's object: {msg}"), false)]),
    };
    // Only the snippets' sections may hold anything, and no template may
    // define or change a symbol outside them: frcc's object would not have
    // it. Neither belongs to a snippet's section, so the statement is
    // found by assembling the statements one by one (only on this error).
    let checks = |e: &Elf<'_>| e.foreign_section().or_else(|| e.foreign_symbol());
    if let Some(msg) = checks(&elf) {
        for (k, item) in items.iter().enumerate() {
            let one = format!(".section .text.frcc_asm_{k},\"ax\",@progbits\n{}\n", texts[k]);
            let run = run_assembler(&one);
            if let AsRun::Object(o) = &*run {
                if let Some(m) = Elf::parse(o).ok().as_ref().and_then(checks) {
                    errors.push(err(item, m, true));
                }
            }
        }
        if errors.is_empty() {
            errors.push(err(&items[0], msg, true));
        }
        return Err(errors);
    }
    let mut map = HashMap::with_capacity(items.len());
    for (k, item) in items.iter().enumerate() {
        match elf.snippet(k) {
            Ok((bytes, relocs, align)) => {
                let text = std::mem::take(&mut texts[k]);
                let uses_frame_registers = names_frame_registers(&text);
                map.insert((item.0, item.1), Snippet { bytes, relocs, regs: std::mem::take(&mut regs_of[k]), uses_frame_registers, text, align });
            }
            Err(msg) => errors.push(err(item, msg, true)),
        }
    }
    if errors.is_empty() {
        Ok(Arc::new(Snippets { map }))
    } else {
        Err(errors)
    }
}

/// The assembler's error messages, each on the statement its line is in.
fn assembler_errors(stderr: &str, starts: &[usize], items: &[(usize, Inst, &AsmData)]) -> Vec<AsmError> {
    let mut out: Vec<AsmError> = Vec::new();
    for l in stderr.lines() {
        // `file:LINE: Error: message` (the file name may hold colons).
        let Some(at) = l.find(": Error:") else { continue };
        let msg = &l[at + ": Error:".len()..];
        let Some(Ok(n)) = l[..at].rsplit(':').next().map(|n| n.trim().parse::<usize>()) else { continue };
        let k = starts.partition_point(|&s| s <= n).saturating_sub(1);
        let line = n.saturating_sub(starts[k]) + 1;
        let (fi, inst, _) = items[k];
        out.push(AsmError { function: fi, inst, message: format!("the assembler rejected line {line} of the 'asm' template: {}", msg.trim()), unsupported: false });
    }
    if out.is_empty() {
        let (fi, inst, _) = items[0];
        out.push(AsmError { function: fi, inst, message: format!("the assembler rejected the 'asm' statements: {}", stderr.trim()), unsupported: false });
    }
    out
}

/// A relocatable ELF64 little-endian object, as much as the snippets need.
struct Elf<'a> {
    data: &'a [u8],
    sections: Vec<Section>,
    symbols: Vec<Sym>,
}

struct Section {
    name: String,
    kind: u32,
    offset: u64,
    size: u64,
    link: u32,
    info: u32,
    align: u64,
}

struct Sym {
    name: String,
    info: u8,
    other: u8,
    shndx: u16,
}

const SHT_SYMTAB: u32 = 2;
const SHT_RELA: u32 = 4;
const SHT_NOBITS: u32 = 8;
const STT_SECTION: u8 = 3;
const STT_TLS: u8 = 6;
const STT_GNU_IFUNC: u8 = 10;
const STB_LOCAL: u8 = 0;
const STB_WEAK: u8 = 2;
const SHN_UNDEF: u16 = 0;
const SHN_ABS: u16 = 0xfff1;
const SHN_COMMON: u16 = 0xfff2;

fn rd<const N: usize>(d: &[u8], at: u64) -> Result<[u8; N], String> {
    let at = usize::try_from(at).map_err(|_| "offset out of range".to_string())?;
    d.get(at..at + N).and_then(|s| s.try_into().ok()).ok_or_else(|| format!("truncated object (offset {at})"))
}

fn u16_at(d: &[u8], at: u64) -> Result<u16, String> {
    rd::<2>(d, at).map(u16::from_le_bytes)
}

fn u32_at(d: &[u8], at: u64) -> Result<u32, String> {
    rd::<4>(d, at).map(u32::from_le_bytes)
}

fn u64_at(d: &[u8], at: u64) -> Result<u64, String> {
    rd::<8>(d, at).map(u64::from_le_bytes)
}

fn cstr(d: &[u8], at: u64) -> String {
    let at = usize::try_from(at).unwrap_or(usize::MAX);
    let s = d.get(at..).unwrap_or_default();
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf8_lossy(&s[..end]).into_owned()
}

impl<'a> Elf<'a> {
    fn parse(d: &'a [u8]) -> Result<Self, String> {
        if d.get(..4) != Some(b"\x7fELF".as_slice()) || d.get(4) != Some(&2) || d.get(5) != Some(&1) {
            return Err("not an ELF64 little-endian object".into());
        }
        let shoff = u64_at(d, 0x28)?;
        let shentsize = u64::from(u16_at(d, 0x3A)?);
        let shnum = u64::from(u16_at(d, 0x3C)?);
        let shstrndx = u64::from(u16_at(d, 0x3E)?);
        let header = |k: u64| shoff + k * shentsize;
        let str_off = u64_at(d, header(shstrndx) + 24)?;
        let mut sections = Vec::new();
        for k in 0..shnum {
            let h = header(k);
            sections.push(Section {
                name: cstr(d, str_off + u64::from(u32_at(d, h)?)),
                kind: u32_at(d, h + 4)?,
                offset: u64_at(d, h + 24)?,
                size: u64_at(d, h + 32)?,
                link: u32_at(d, h + 40)?,
                info: u32_at(d, h + 44)?,
                align: u64_at(d, h + 48)?,
            });
        }
        let mut symbols = Vec::new();
        if let Some(st) = sections.iter().find(|s| s.kind == SHT_SYMTAB) {
            let strtab = sections.get(st.link as usize).ok_or("symbol table without strings")?.offset;
            for k in 0..st.size / 24 {
                let e = st.offset + 24 * k;
                symbols.push(Sym { name: cstr(d, strtab + u64::from(u32_at(d, e)?)), info: rd::<1>(d, e + 4)?[0], other: rd::<1>(d, e + 5)?[0], shndx: u16_at(d, e + 6)? });
            }
        }
        Ok(Elf { data: d, sections, symbols })
    }

    /// A section other than the snippets' that holds something (`.data`
    /// through a directive the section check missed, `.comment` from
    /// `.ident`, `.eh_frame` from `.cfi_*`, `.bss` from `.lcomm`, …).
    fn foreign_section(&self) -> Option<String> {
        self.sections.iter().find_map(|s| {
            let ours = s.name.starts_with(".text.frcc_asm_") || s.name.starts_with(".rela.text.frcc_asm_");
            let bookkeeping = matches!(s.name.as_str(), "" | ".symtab" | ".strtab" | ".shstrtab" | ".note.GNU-stack" | ".note.gnu.property");
            (!ours && !bookkeeping && s.size > 0).then(|| format!("an 'asm' statement that emits code or data outside its own section ('{}') is not supported by this version of frcc", s.name))
        })
    }

    /// A symbol a template defines or changes outside its section: a
    /// global constant or common block (`.globl x; .set x, 1`, `.comm`),
    /// another symbol made weak, given a visibility or made an `ifunc`
    /// (`.weak f`, `.hidden f`, `.type f, @gnu_indirect_function`), or an
    /// undefined symbol no code refers to: only a directive put it there
    /// (`.globl f`, `.local f`, `.type f, @object`, `.size f, 8`), and for
    /// a symbol of the C file it would change that symbol.
    fn foreign_symbol(&self) -> Option<String> {
        let mut used = vec![false; self.symbols.len()];
        for r in self.sections.iter().filter(|r| r.kind == SHT_RELA) {
            for j in 0..r.size / 24 {
                if let Ok(info) = u64_at(self.data, r.offset + 24 * j + 8) {
                    if let Some(u) = used.get_mut((info >> 32) as usize) {
                        *u = true;
                    }
                }
            }
        }
        // (`as` adds `_GLOBAL_OFFSET_TABLE_` itself for GOT and TLS
        // relocations; the linker defines it.)
        self.symbols.iter().zip(&used).filter(|(s, _)| !s.name.is_empty() && s.name != "_GLOBAL_OFFSET_TABLE_").find_map(|(s, &used)| {
            let what = match (s.shndx, s.info >> 4) {
                (SHN_ABS | SHN_COMMON, b) if b != STB_LOCAL => "defines the global symbol",
                (SHN_UNDEF, STB_WEAK) => "makes the symbol",
                (SHN_UNDEF, _) if s.other & 3 != 0 => "sets the visibility of the symbol",
                _ if s.info & 15 == STT_GNU_IFUNC => "makes an 'ifunc' of the symbol",
                (SHN_UNDEF, _) if !used => "changes the symbol",
                _ => return None,
            };
            let tail = match what {
                "makes the symbol" => " weak",
                "changes the symbol" => " with a directive ('.globl', '.local', '.type', '.size', …)",
                _ => "",
            };
            Some(format!("an 'asm' statement that {what} '{}'{tail} is not supported by this version of frcc", s.name))
        })
    }

    /// The bytes, relocations and alignment of snippet `k` (its section
    /// may be missing: an empty template); an error says why it is
    /// refused. The section's alignment is the largest a `.align`,
    /// `.p2align` or `.balign` of the template asked for (the assembler
    /// raises it to that): the padding it put inside the bytes is right
    /// where they start at a multiple of it.
    fn snippet(&self, k: usize) -> Result<(Vec<u8>, Vec<SnippetReloc>, u64), String> {
        let name = format!(".text.frcc_asm_{k}");
        let Some(idx) = self.sections.iter().position(|s| s.name == name) else { return Ok((Vec::new(), Vec::new(), 1)) };
        let s = &self.sections[idx];
        let align = s.align.max(1);
        if !align.is_power_of_two() {
            return Err(format!("the assembler gave an 'asm' statement the alignment {align}, not a power of two"));
        }
        let bytes = if s.kind == SHT_NOBITS {
            vec![0; usize::try_from(s.size).unwrap_or(0)]
        } else {
            let (a, n) = (usize::try_from(s.offset).unwrap_or(usize::MAX), usize::try_from(s.size).unwrap_or(0));
            self.data.get(a..a + n).ok_or("truncated section")?.to_vec()
        };
        for sym in &self.symbols {
            if usize::from(sym.shndx) == idx && sym.info >> 4 != STB_LOCAL {
                return Err(format!("an 'asm' statement that defines the global symbol '{}' is not supported by this version of frcc", sym.name));
            }
        }
        let mut relocs = Vec::new();
        let label_prefix = format!("__frcc_asm_goto_{k}_");
        for r in self.sections.iter().filter(|r| r.kind == SHT_RELA && r.info as usize == idx) {
            for j in 0..r.size / 24 {
                let e = r.offset + 24 * j;
                let (offset, info, addend) = (u64_at(self.data, e)?, u64_at(self.data, e + 8)?, u64_at(self.data, e + 16)? as i64);
                let (sym_idx, r_type) = ((info >> 32) as usize, (info & 0xffff_ffff) as u32);
                let sym = self.symbols.get(sym_idx).ok_or("relocation against a missing symbol")?;
                let target = if sym.shndx != 0 {
                    // Defined in the object: one of the template's own labels
                    // (a reference the assembler could not resolve: an
                    // absolute one), or another template's.
                    let own = usize::from(sym.shndx) == idx;
                    let shown = if sym.info & 15 == STT_SECTION { String::new() } else { format!(" ('{}')", sym.name) };
                    return Err(if own {
                        format!("an 'asm' statement whose code refers to its own address absolutely{shown} is not supported by this version of frcc")
                    } else {
                        format!("an 'asm' statement that refers to a label of another 'asm' statement{shown} is not supported by this version of frcc")
                    });
                } else if let Some(n) = sym.name.strip_prefix(&label_prefix).and_then(|n| n.parse::<u32>().ok()) {
                    if !matches!(r_type, R_X86_64_PC32 | R_X86_64_PLT32) {
                        return Err("an 'asm goto' label used other than as the target of a jump is not supported by this version of frcc".into());
                    }
                    SnippetTarget::Label(n)
                } else {
                    SnippetTarget::Symbol { name: sym.name.clone(), tls: sym.info & 15 == STT_TLS }
                };
                relocs.push(SnippetReloc { offset, r_type, target, addend });
            }
        }
        relocs.sort_by_key(|r| r.offset);
        Ok((bytes, relocs, align))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frc_ir::{AsmClobbers, AsmOperand};
    use frc_ir::asm::GPR_ALL;

    fn op(kind: K, output: bool, size: u32, arg: Option<u32>) -> AsmOperand {
        AsmOperand { kind, output, early_clobber: false, size, arg }
    }

    fn data(template: &str, operands: Vec<AsmOperand>, labels: u32) -> AsmData {
        let args = operands.iter().filter(|o| o.arg.is_some()).map(|_| frc_ir::Value(0)).collect();
        AsmData { template: template.into(), basic: false, operands, args, clobbers: AsmClobbers { cc: true, ..AsmClobbers::default() }, labels }
    }

    #[test]
    fn operands_print_as_gcc_prints_them() {
        // "=r"(int) : "r"(long), "m"(x), "i"(-5), "0"(short)
        let a = data(
            "mov %1, %q0 # %0 %k1 %b1 %h1 %w1 %z0 %V0 %a1 | %2 %H2 %z2 | %3 %c3 %n3 | %4 %%eax %= %l5",
            vec![op(K::Gpr(1 << 1), true, 4, Some(0)), op(K::Gpr(1 << 2), false, 8, Some(1)), op(K::Mem, false, 4, Some(2)), op(K::Imm(-5), false, 4, None), op(K::Tied(0), false, 2, Some(3))],
            1,
        );
        let regs = frc_ir::asm::allocate(&a.operands, &a.clobbers).unwrap();
        assert_eq!(regs[..2], [Some(AsmReg::Gpr(1)), Some(AsmReg::Gpr(2))]);
        assert_eq!(
            expand(&a, &regs, 7),
            "mov %rdx, %rcx # %ecx %edx %dl %dh %dx l ecx (%rdx) | (%rax) 8(%rax) l | $-5 -5 5 | %cx %eax 7 __frcc_asm_goto_7_0"
        );
        // SSE registers.
        let x = data("%0 %x0 %t0 %g0 %q0", vec![op(K::Xmm(1 << 3), true, 8, Some(0))], 0);
        let regs = frc_ir::asm::allocate(&x.operands, &x.clobbers).unwrap();
        assert_eq!(expand(&x, &regs, 0), "%xmm3 %xmm3 %ymm3 %zmm3 %xmm3");
        // %h of rsi/rdi: gcc prints the 16-bit name.
        let h = data("%h0 %h1 %h2", vec![op(K::Gpr(1 << 6), false, 4, Some(0)), op(K::Gpr(1 << 7), false, 4, Some(1)), op(K::Gpr(1 << 3), false, 4, Some(2))], 0);
        let regs = frc_ir::asm::allocate(&h.operands, &h.clobbers).unwrap();
        assert_eq!(expand(&h, &regs, 0), "%si %di %bh");
        // Basic asm is the text as written.
        let b = AsmData { template: "movl %eax, %ebx # 50%".into(), basic: true, operands: vec![], args: vec![], clobbers: AsmClobbers::default(), labels: 0 };
        assert_eq!(expand(&b, &[], 3), "movl %eax, %ebx # 50%");
        let _ = GPR_ALL;
    }

    /// A run is reused only for the same command and input (`FRCC_AS` may
    /// name another assembler). Cargo stands in for one: it runs on every
    /// host and rejects the arguments, and a rejection is cached.
    #[test]
    fn assembler_runs_are_cached_per_command() {
        let cargo = env!("CARGO");
        let a = run_with(cargo, &["--frcc-probe-a".into()], "nop\n");
        let b = run_with(cargo, &["--frcc-probe-b".into()], "nop\n");
        let again = run_with(cargo, &["--frcc-probe-a".into()], "nop\n");
        assert!(matches!(*a, AsRun::Rejected(_)) && matches!(*b, AsRun::Rejected(_)));
        assert!(!Arc::ptr_eq(&a, &b), "another command, another run");
        assert!(Arc::ptr_eq(&a, &again), "the same command and input: the cached run");
        let other = run_with(cargo, &["--frcc-probe-a".into()], "ret\n");
        assert!(!Arc::ptr_eq(&a, &other), "another input, another run");
    }

    #[test]
    fn templates_that_leave_their_section_are_found() {
        assert_eq!(section_switch("nop\n.pushsection .data\n.long 1\n.popsection"), Some(".pushsection".into()));
        assert_eq!(section_switch("1: .text"), Some(".text".into()));
        assert_eq!(section_switch("nop; .section .rodata,\"a\""), Some(".section".into()));
        assert_eq!(section_switch("movl .text_start(%rip), %eax # .data"), None);
        assert_eq!(section_switch(".textual: nop"), None);
        assert_eq!(symbol_directive("nop\n\t.weak f"), Some(".weak".into()));
        assert_eq!(symbol_directive("x: .weakref g, f"), Some(".weakref".into()));
        assert_eq!(symbol_directive("nop; .symver f, f@V1 # .weak"), Some(".symver".into()));
        assert_eq!(symbol_directive("call .weakly # .weak f"), None);
        assert!(names_frame_registers("movq %rsp, %rax"));
        assert!(names_frame_registers("lea 8(%rbp), %rax"));
        assert!(!names_frame_registers("movq %rspx, %rax; movl %esi, %eax"));
    }

    /// A template's alignment is its section's `sh_addralign` (0 is 1).
    /// GNU as never writes one that is not a power of two (`.balign 3` is
    /// its own error), so only a hand-made object reaches the refusal: the
    /// padding before the blob could not be computed from it.
    #[test]
    fn snippet_alignment_comes_from_the_section() {
        fn object(align: u64) -> Vec<u8> {
            let names = b"\0.shstrtab\0.text.frcc_asm_0\0";
            let mut d = vec![0u8; 128];
            d[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
            d[0x28..0x30].copy_from_slice(&128u64.to_le_bytes());
            d[0x3A..0x3C].copy_from_slice(&64u16.to_le_bytes());
            d[0x3C..0x3E].copy_from_slice(&3u16.to_le_bytes());
            d[0x3E..0x40].copy_from_slice(&1u16.to_le_bytes());
            d[64..64 + names.len()].copy_from_slice(names);
            d[96..100].copy_from_slice(&[0x90; 4]);
            let header = |name: u32, kind: u32, offset: u64, size: u64, align: u64| {
                let mut h = vec![0u8; 64];
                h[..4].copy_from_slice(&name.to_le_bytes());
                h[4..8].copy_from_slice(&kind.to_le_bytes());
                h[24..32].copy_from_slice(&offset.to_le_bytes());
                h[32..40].copy_from_slice(&size.to_le_bytes());
                h[48..56].copy_from_slice(&align.to_le_bytes());
                h
            };
            d.extend(vec![0u8; 64]);
            d.extend(header(1, 3, 64, names.len() as u64, 1));
            d.extend(header(11, 1, 96, 4, align));
            d
        }
        for (align, want) in [(0, 1), (1, 1), (16, 16), (64, 64)] {
            let d = object(align);
            let (bytes, relocs, got) = Elf::parse(&d).unwrap().snippet(0).unwrap();
            assert_eq!((bytes, relocs.len(), got), (vec![0x90; 4], 0, want));
        }
        let d = object(3);
        let e = Elf::parse(&d).unwrap().snippet(0).unwrap_err();
        assert!(e.contains("the alignment 3, not a power of two"), "{e}");
        let d = object(16);
        assert_eq!(Elf::parse(&d).unwrap().snippet(1).unwrap(), (Vec::new(), Vec::new(), 1), "an empty template");
    }
}

//! GNU `asm` (docs/COMPAT_AUDIT.md §33, step G11): `asm` labels on
//! declarations, explicit register variables and `asm` statements.
//!
//! The rules and the messages are gcc's (gcc 15.2 on x86-64, measured; the
//! probes are listed in §33). What gcc accepts and frcc does not is a
//! precise `E0900`; what gcc rejects is an error with gcc's wording.
//!
//! An extended `asm` is analyzed into operands whose places are decided
//! here (register class, memory, immediate, flag); the template is
//! normalized to `%%`, `%=` and `%` + optional operand code + operand
//! number, with every operand code checked against the operand it prints.

use crate::const_eval::{self, ConstValue};
use crate::hir::{self, AsmClobbers, AsmKind, Expr, ExprKind, FuncId, GlobalId, LocalId};
use crate::types::{FloatKind, TypeKind};
use crate::{SResult, Sema, SemaError};
use frc_ast as ast;
use frc_diagnostics::{Diagnostic, Span};
use std::collections::HashMap;

/// The general-purpose registers a register operand may get: all but
/// `rsp` and `rbp` (frcc always keeps a frame pointer; gcc at `-O0` also
/// refuses `rbp`).
pub(crate) const GPR_ALL: u16 = 0xffff & !(1 << 4) & !(1 << 5);
const XMM_ALL: u16 = 0xffff;
/// gcc's `MAX_RECOG_OPERANDS`.
const MAX_OPERANDS: usize = 30;
const RSP: u8 = 4;
const RBP: u8 = 5;

/// The register a GNU register name designates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HardReg {
    /// Encoding: `rax` = 0, `rcx` = 1, `rdx` = 2, `rbx` = 3, `rsp` = 4,
    /// `rbp` = 5, `rsi` = 6, `rdi` = 7, `r8` … `r15` = 8 … 15.
    Gpr(u8),
    Xmm(u8),
    /// x87, MMX and the flag registers: names gcc accepts that no frcc
    /// operand can use.
    Other,
}

/// gcc's register names for x86-64 (`decode_reg_name`), with an optional
/// `%`: case-sensitive; `ah` … `dh` name the whole register (gcc's
/// `ADDITIONAL_REGISTER_NAMES`); `r8d` and the like are not names; `ymmN`
/// and `zmmN` are `xmmN` (16 registers without AVX-512).
pub(crate) fn hard_register(name: &str) -> Option<HardReg> {
    let n = name.strip_prefix('%').unwrap_or(name);
    const GPR: [(u8, &[&str]); 8] = [
        (0, &["rax", "eax", "ax", "al", "ah"]),
        (1, &["rcx", "ecx", "cx", "cl", "ch"]),
        (2, &["rdx", "edx", "dx", "dl", "dh"]),
        (3, &["rbx", "ebx", "bx", "bl", "bh"]),
        (4, &["rsp", "esp", "sp", "spl"]),
        (5, &["rbp", "ebp", "bp", "bpl"]),
        (6, &["rsi", "esi", "si", "sil"]),
        (7, &["rdi", "edi", "di", "dil"]),
    ];
    for (r, names) in GPR {
        if names.contains(&n) {
            return Some(HardReg::Gpr(r));
        }
    }
    let numbered = |prefix: &str, max: u8| -> Option<u8> {
        let d = n.strip_prefix(prefix)?;
        if d.is_empty() || !d.bytes().all(|b| b.is_ascii_digit()) || (d.len() > 1 && d.starts_with('0')) {
            return None;
        }
        d.parse::<u8>().ok().filter(|&k| k <= max)
    };
    if let Some(k) = numbered("r", 15).filter(|&k| k >= 8) {
        return Some(HardReg::Gpr(k));
    }
    for p in ["xmm", "ymm", "zmm"] {
        if let Some(k) = numbered(p, 15) {
            return Some(HardReg::Xmm(k));
        }
    }
    if numbered("mm", 7).is_some() || n == "st" || matches!(n, "flags" | "fpsr" | "frame" | "argp") {
        return Some(HardReg::Other);
    }
    if let Some(d) = n.strip_prefix("st(").and_then(|r| r.strip_suffix(')')) {
        if d.len() == 1 && (b'0'..=b'7').contains(&d.as_bytes()[0]) {
            return Some(HardReg::Other);
        }
    }
    None
}

/// gcc's machine mode of a type on x86-64, as far as a flag output and
/// `transparent_union` (§34) need it: an integer mode of `n` bytes, a
/// floating one, or `BLKmode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Int(u64),
    Float,
    Blk,
}

/// The integer mode of `size` bytes, if there is one (up to TImode).
fn int_mode(size: u64) -> Mode {
    if matches!(size, 1 | 2 | 4 | 8 | 16) {
        Mode::Int(size)
    } else {
        Mode::Blk
    }
}

/// gcc's mode of type `t` (its `layout_type` and `compute_record_mode`):
/// scalars by their kind; a one-element array has its element's mode,
/// another one the integer mode of its size unless the element is BLK; a
/// record or union with a BLK member (other than one of size 0) is BLK; a
/// struct has the mode of a member covering it whole, a union that mode
/// only if it is an integer one, otherwise both the integer mode of their
/// size. Checked against gcc 15 (docs/COMPAT_AUDIT.md §33).
pub(crate) fn gcc_mode(types: &crate::types::TypeCtx, t: crate::types::TypeId) -> Mode {
    match types.kind(t) {
        TypeKind::Int(k) => Mode::Int(k.size()),
        // SCmode, DCmode, XCmode: complex floating modes, never integer.
        TypeKind::Float(_) | TypeKind::Complex(_) => Mode::Float,
        TypeKind::Pointer(_) => Mode::Int(8),
        TypeKind::Array(elem, Some(n)) => {
            let size = types.size_align(t).map_or(0, |(s, _)| s);
            let e = gcc_mode(types, elem.ty);
            if *n == 1 {
                e
            } else if e == Mode::Blk || size == 0 {
                Mode::Blk
            } else {
                int_mode(size)
            }
        }
        TypeKind::Record(r) => {
            let rec = types.record(*r);
            let Some(fields) = &rec.fields else { return Mode::Blk };
            let mut whole = None;
            for f in fields {
                let (mode, bits) = match f.bit {
                    Some(b) if b.width == 0 => continue,
                    Some(b) => (Mode::Int(u64::from(b.unit)), u64::from(b.width)),
                    None => {
                        let size = types.size_align(f.ty.ty).map_or(0, |(s, _)| s);
                        (gcc_mode(types, f.ty.ty), 8 * size)
                    }
                };
                if mode == Mode::Blk {
                    if bits == 0 {
                        continue;
                    }
                    return Mode::Blk;
                }
                if bits == 8 * rec.size && whole.is_none() {
                    whole = Some(mode);
                }
            }
            match whole {
                Some(Mode::Int(_)) => int_mode(rec.size),
                Some(m) if !rec.is_union => m,
                _ => int_mode(rec.size),
            }
        }
        TypeKind::Void | TypeKind::Function(_) | TypeKind::Array(_, None) => Mode::Blk,
    }
}

/// Do `a` and `b` name the same object, without side effects (gcc's
/// `operand_equal_p`, as far as an input tied to a memory output needs it:
/// variables, members, `*p`, `a[i]`)?
fn same_object(a: &Expr, b: &Expr) -> bool {
    use ExprKind as E;
    if a.ty.ty != b.ty.ty {
        return false;
    }
    match (&a.kind, &b.kind) {
        (E::Local(x), E::Local(y)) => x == y,
        (E::Global(x), E::Global(y)) => x == y,
        (E::IntConst(x), E::IntConst(y)) => x == y,
        (E::Deref(x), E::Deref(y)) | (E::Load(x), E::Load(y)) | (E::AddrOf(x), E::AddrOf(y)) | (E::Decay(x), E::Decay(y)) => !x.ty.quals.is_volatile && same_object(x, y),
        (E::Cast(k1, x), E::Cast(k2, y)) => k1 == k2 && same_object(x, y),
        (E::Member { base: x, offset: o1, bit: b1 }, E::Member { base: y, offset: o2, bit: b2 }) => o1 == o2 && b1 == b2 && same_object(x, y),
        (E::PtrAdd { ptr: p1, index: i1, elem_size: s1, negate: n1 }, E::PtrAdd { ptr: p2, index: i2, elem_size: s2, negate: n2 }) => s1 == s2 && n1 == n2 && same_object(p1, p2) && same_object(i1, i2),
        _ => false,
    }
}

/// `=@cc<cond>`: the condition's x86 encoding (as in `setcc`); gcc's list.
fn flag_condition(c: &str) -> Option<u8> {
    Some(match c {
        "o" => 0,
        "no" => 1,
        "b" | "c" | "nae" => 2,
        "nb" | "nc" | "ae" => 3,
        "e" | "z" => 4,
        "ne" | "nz" => 5,
        "be" | "na" => 6,
        "nbe" | "a" => 7,
        "s" => 8,
        "ns" => 9,
        "p" => 10,
        "np" => 11,
        "l" | "nge" => 12,
        "nl" | "ge" => 13,
        "le" | "ng" => 14,
        "nle" | "g" => 15,
        _ => return None,
    })
}

/// What one alternative of a constraint allows.
#[derive(Debug, Clone, Default)]
struct Alt {
    gpr: u16,
    xmm: u16,
    mem: bool,
    /// `X`: any operand.
    any: bool,
    imm: Vec<ImmPred>,
    /// A matching constraint: the output operand.
    tied: Option<usize>,
}

impl Alt {
    fn is_empty(&self) -> bool {
        self.gpr == 0 && self.xmm == 0 && !self.mem && !self.any && self.imm.is_empty() && self.tied.is_none()
    }
}

/// The immediate constraints (`i`/`n` and gcc's x86 ranges).
#[derive(Debug, Clone, Copy)]
enum ImmPred {
    Any,
    Range(i64, i64),
    /// `L`: `0xff`, `0xffff` or `0xffffffff`.
    Mask,
}

impl ImmPred {
    fn matches(self, v: i64) -> bool {
        match self {
            ImmPred::Any => true,
            ImmPred::Range(lo, hi) => lo <= v && v <= hi,
            ImmPred::Mask => v == 0xff || v == 0xffff || v == 0xffff_ffff,
        }
    }
}

#[derive(Debug, Default)]
struct Constraint {
    alts: Vec<Alt>,
    /// `+`: also an input.
    plus: bool,
    /// `&`: early clobber.
    early: bool,
    flag: Option<u8>,
}

/// Why an alternative cannot be used (reported when no alternative can).
#[derive(Debug, Clone)]
struct Fail {
    span: Span,
    msg: String,
    /// `E0900` (gcc accepts it).
    unsupported: bool,
    /// gcc's warning before an "impossible constraint" error.
    warning: Option<String>,
}

impl Fail {
    fn error(span: Span, msg: impl Into<String>) -> Self {
        Fail { span, msg: msg.into(), unsupported: false, warning: None }
    }

    fn unsupported(span: Span, what: impl Into<String>) -> Self {
        Fail { span, msg: format!("{} is not supported by this version of frcc", what.into()), unsupported: true, warning: None }
    }

    fn impossible(span: Span, number: usize) -> Self {
        Fail { span, msg: "impossible constraint in 'asm'".to_string(), unsupported: false, warning: Some(format!("'asm' operand {number} probably does not match constraints")) }
    }
}

/// An operand of an `asm` statement as the template sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Printed {
    Gpr,
    Xmm,
    Mem(u64),
    Imm,
    Flag,
    Label,
}

/// A `%` sequence of an extended template: the operand and its code.
#[derive(Debug)]
struct TemplateUse {
    number: usize,
    code: Option<u8>,
}

/// gcc's `output_asm_insn` rules for an extended template, reduced to
/// `%%`, `%=` and `%` + code + number (see `hir::AsmStmt::template`).
/// Errors: (message, `E0900`?).
fn normalize_template(t: &[u8], names: &HashMap<String, usize>, total: usize) -> Result<(String, Vec<TemplateUse>), (String, bool)> {
    let lossage = |m: &str| (format!("invalid 'asm': {m}"), false);
    let mut out = Vec::with_capacity(t.len());
    let mut uses = Vec::new();
    let mut in_dialect = false;
    let mut i = 0;
    while i < t.len() {
        let c = t[i];
        match c {
            b'{' => {
                if in_dialect {
                    return Err(lossage("nested assembly dialect alternatives"));
                }
                in_dialect = true;
                i += 1;
            }
            b'|' if in_dialect => {
                // Skip the other dialects (Intel) up to the closing brace; a
                // character after `%` is skipped with it.
                i += 1;
                loop {
                    match t.get(i) {
                        None => return Err(lossage("unterminated assembly dialect alternative")),
                        Some(b'%') => i += 2,
                        Some(b'}') => {
                            i += 1;
                            break;
                        }
                        Some(_) => i += 1,
                    }
                }
                in_dialect = false;
            }
            b'}' if in_dialect => {
                in_dialect = false;
                i += 1;
            }
            b'%' => {
                let Some(&n1) = t.get(i + 1) else { return Err(lossage("invalid %-code")) };
                match n1 {
                    b'%' | b'=' => {
                        out.extend_from_slice(&[b'%', n1]);
                        i += 2;
                        continue;
                    }
                    b'{' | b'|' | b'}' => {
                        out.push(n1);
                        i += 2;
                        continue;
                    }
                    // AT&T: the `*` of an indirect jump or call.
                    b'*' => {
                        out.push(b'*');
                        i += 2;
                        continue;
                    }
                    b'+' | b';' | b'~' | b'^' | b'!' | b'&' | b'@' => {
                        return Err((format!("the 'asm' punctuation code '%{}' is not supported by this version of frcc", n1 as char), true));
                    }
                    _ => {}
                }
                let mut j = i + 1;
                let code = if t[j].is_ascii_alphabetic() {
                    j += 1;
                    Some(t[j - 1])
                } else {
                    None
                };
                let number = match t.get(j) {
                    Some(d) if d.is_ascii_digit() => {
                        let start = j;
                        while t.get(j).is_some_and(u8::is_ascii_digit) {
                            j += 1;
                        }
                        let digits = std::str::from_utf8(&t[start..j]).expect("ascii");
                        digits.parse::<usize>().unwrap_or(usize::MAX)
                    }
                    Some(b'[') => {
                        let Some(end) = t[j..].iter().position(|&b| b == b']') else {
                            return Err(("missing close brace for named operand".to_string(), false));
                        };
                        let name = String::from_utf8_lossy(&t[j + 1..j + end]).into_owned();
                        j += end + 1;
                        match names.get(&name) {
                            Some(&k) => k,
                            None => return Err((format!("undefined named operand '{name}'"), false)),
                        }
                    }
                    _ if code.is_some() => return Err(lossage("operand number missing after %-letter")),
                    _ => return Err(lossage("invalid %-code")),
                };
                if number >= total {
                    return Err(lossage("operand number out of range"));
                }
                out.push(b'%');
                if let Some(c) = code {
                    out.push(c);
                }
                out.extend_from_slice(number.to_string().as_bytes());
                uses.push(TemplateUse { number, code });
                i = j;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    match String::from_utf8(out) {
        Ok(s) => Ok((s, uses)),
        Err(_) => Err(("the 'asm' template is not valid UTF-8 (not supported by this version of frcc)".to_string(), true)),
    }
}

/// Whether operand code `code` may print an operand of kind `p` (gcc's
/// x86 `print_operand`, measured): `Ok`, or the error (message, `E0900`?).
fn check_code(p: Printed, code: Option<u8>, number: usize) -> Result<(), (String, bool)> {
    let gcc = |m: &str| Err((format!("invalid 'asm': {m}"), false));
    let unsupported = |what: &str| Err((format!("the 'asm' operand code '%{}' on {what} is not supported by this version of frcc", code.map_or(' ', char::from)), true));
    let Some(c) = code else {
        return match p {
            Printed::Flag => gcc("invalid use of asm flag output"),
            Printed::Label => Err((format!("operand {number} of 'asm' is a label: print it with '%l{number}' (not supported by this version of frcc)"), true)),
            _ => Ok(()),
        };
    };
    if !b"bhwkqzVcnPpaHlxtg".contains(&c) {
        return unsupported("any operand");
    }
    if p == Printed::Flag {
        return gcc("invalid use of asm flag output");
    }
    if c == b'l' {
        return if p == Printed::Label { Ok(()) } else { gcc("'%l' operand isn't a label") };
    }
    match p {
        Printed::Label => unsupported("a label operand"),
        Printed::Gpr => match c {
            b'b' | b'h' | b'w' | b'k' | b'q' | b'z' | b'V' | b'a' | b'P' | b'p' => Ok(()),
            b'c' => gcc("operand is not a condition code, invalid operand code 'c'"),
            b'H' => gcc("operand is not an offsettable memory reference, invalid operand code 'H'"),
            _ => unsupported("a general-purpose register operand"),
        },
        Printed::Xmm => match c {
            b'b' | b'w' | b'k' | b'q' | b'P' | b'p' | b'x' | b't' | b'g' => Ok(()),
            b'V' => Err(("'V' modifier on non-integer register".to_string(), false)),
            b'c' => gcc("operand is not a condition code, invalid operand code 'c'"),
            b'a' => gcc("invalid constraints for operand"),
            _ => unsupported("an SSE register operand"),
        },
        Printed::Mem(size) => match c {
            b'z' if matches!(size, 1 | 2 | 4 | 8) => Ok(()),
            b'H' | b'b' | b'h' | b'w' | b'k' | b'q' | b'x' | b't' | b'g' => Ok(()),
            b'a' => gcc("invalid constraints for operand"),
            b'c' => gcc("operand is not a condition code, invalid operand code 'c'"),
            b'n' => gcc("invalid expression as operand"),
            _ => unsupported("a memory operand"),
        },
        Printed::Imm => match c {
            b'c' | b'P' | b'p' | b'a' | b'n' | b'b' | b'h' | b'w' | b'k' | b'q' | b'x' | b't' => Ok(()),
            b'z' => gcc("invalid operand type used with operand code 'z'"),
            _ => unsupported("an immediate operand"),
        },
        Printed::Flag => unreachable!("handled above"),
    }
}

/// The two's-complement value of `v` in `size` bytes, sign-extended (gcc's
/// `CONST_INT` of the operand's mode).
fn sign_extend(v: i128, size: u64) -> i64 {
    let bits = (size.clamp(1, 8) * 8) as u32;
    let sh = 128 - bits;
    ((v << sh) >> sh) as i64
}

impl Sema<'_> {
    /// The assembler name of an `asm` label: gcc hands it to the assembler,
    /// so it has to be a symbol name the assembler reads as one.
    fn asm_label_name(&mut self, l: &ast::AsmLabel) -> SResult<String> {
        let valid = |s: &str| {
            let mut b = s.bytes();
            matches!(b.next(), Some(c) if c.is_ascii_alphabetic() || c == b'_' || c == b'.' || c == b'$') && b.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'$' | b'@'))
        };
        match std::str::from_utf8(&l.name) {
            Ok(s) if valid(s) => Ok(s.to_string()),
            _ => {
                let shown = String::from_utf8_lossy(&l.name).into_owned();
                self.error(l.span, format!("'asm' label \"{shown}\" is not a valid assembler symbol name"))
            }
        }
    }

    /// An `asm` label on a function declaration: the first label wins; a
    /// different one later, or one after the definition, is ignored with
    /// gcc's warning.
    pub(crate) fn apply_function_label(&mut self, f: FuncId, l: &ast::AsmLabel) -> SResult<()> {
        let name = self.asm_label_name(l)?;
        let i = f.0 as usize;
        match self.asm_func_labels.get(&f) {
            Some(prev) if *prev == name => {}
            Some(_) => self.warn(l.span, "'asm' declaration ignored due to conflict with previous rename"),
            None if self.module.functions[i].body.is_some() => self.warn(l.span, "'asm' declaration ignored due to conflict with previous rename"),
            None => {
                self.asm_func_labels.insert(f, name.clone());
                self.module.functions[i].name = name;
            }
        }
        Ok(())
    }

    /// An `asm` label on an object declaration (as for functions;
    /// `defined_before`: an earlier declaration had an initializer).
    pub(crate) fn apply_global_label(&mut self, g: GlobalId, l: &ast::AsmLabel, defined_before: bool) -> SResult<()> {
        let name = self.asm_label_name(l)?;
        let i = g.0 as usize;
        match self.asm_global_labels.get(&g) {
            Some(prev) if *prev == name => {}
            Some(_) => self.warn(l.span, "'asm' declaration ignored due to conflict with previous rename"),
            None if defined_before => {
                self.warn(l.span, "'asm' declaration ignored due to conflict with previous rename");
            }
            None => {
                self.asm_global_labels.insert(g, name.clone());
                self.module.globals[i].name = name;
            }
        }
        Ok(())
    }

    /// `register T x asm("reg");` (an explicit register variable): the
    /// register it names, for the `asm` operands that use it.
    pub(crate) fn register_variable(&mut self, local: LocalId, name: &str, l: &ast::AsmLabel) -> SResult<()> {
        let reg = std::str::from_utf8(&l.name).ok().and_then(hard_register);
        match reg {
            Some(r) => {
                self.func().local_regs.insert(local, r);
                Ok(())
            }
            None => self.error(l.span, format!("invalid register name for '{name}'")),
        }
    }

    /// `asm` labels that made two declarations one symbol (`extern int a
    /// asm("b"); int b = 5;`): every declaration but one points at that one
    /// (`same_as`); the definition if there is one.
    pub(crate) fn merge_asm_names(&mut self) {
        if self.asm_func_labels.is_empty() && self.asm_global_labels.is_empty() {
            return;
        }
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Ent {
            F(usize),
            G(usize),
        }
        let mut order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, Vec<Ent>> = HashMap::new();
        let names = self.module.functions.iter().enumerate().map(|(i, f)| (f.name.clone(), Ent::F(i))).chain(self.module.globals.iter().enumerate().map(|(i, g)| (g.name.clone(), Ent::G(i))));
        for (name, e) in names.collect::<Vec<_>>() {
            let list = groups.entry(name.clone()).or_default();
            if list.is_empty() {
                order.push(name);
            }
            list.push(e);
        }
        let mut errors: Vec<Diagnostic> = Vec::new();
        for name in order {
            let ents = &groups[&name];
            if ents.len() < 2 {
                continue;
            }
            let m = &self.module;
            let is_def = |e: Ent| match e {
                Ent::F(i) => m.functions[i].body.is_some() || m.functions[i].sym.alias.is_some(),
                Ent::G(i) => !m.globals[i].is_extern || m.globals[i].sym.alias.is_some(),
            };
            let span = |e: Ent| match e {
                Ent::F(i) => m.functions[i].span,
                Ent::G(i) => m.globals[i].span,
            };
            let defs: Vec<Ent> = ents.iter().copied().filter(|&e| is_def(e)).collect();
            if defs.len() > 1 {
                errors.push(Diagnostic::error(format!("symbol '{name}' is already defined")).with_span(span(defs[1])).with_note(Some(span(defs[0])), "previous definition is here"));
                continue;
            }
            let funcs = ents.iter().filter(|e| matches!(e, Ent::F(_))).count();
            if funcs != 0 && funcs != ents.len() {
                let second = ents[1..].iter().copied().find(|e| matches!(e, Ent::F(_)) != matches!(ents[0], Ent::F(_))).expect("mixed");
                errors.push(
                    Diagnostic::error(format!("a function and an object with the same assembler name '{name}' are not supported by this version of frcc"))
                        .with_span(span(second))
                        .with_code("E0900"),
                );
                continue;
            }
            let canonical = defs.first().copied().unwrap_or(ents[0]);
            for &e in ents {
                if e == canonical {
                    continue;
                }
                match (e, canonical) {
                    (Ent::F(i), Ent::F(c)) => {
                        let sym = self.module.functions[i].sym.clone();
                        self.module.functions[c].sym.merge(&sym);
                        self.module.functions[i].same_as = Some(FuncId(c as u32));
                    }
                    (Ent::G(i), Ent::G(c)) => {
                        if self.module.globals[i].thread_local != self.module.globals[c].thread_local {
                            errors.push(Diagnostic::error(format!("thread-local and non-thread-local declarations of the symbol '{name}'")).with_span(self.module.globals[i].span));
                            continue;
                        }
                        let sym = self.module.globals[i].sym.clone();
                        self.module.globals[c].sym.merge(&sym);
                        self.module.globals[i].same_as = Some(GlobalId(c as u32));
                    }
                    _ => unreachable!("checked above"),
                }
            }
        }
        for d in errors {
            self.diags.report(d);
        }
    }

    /// Clobbers: registers, `cc`, `memory` and gcc's other accepted names.
    fn asm_clobbers(&mut self, list: &[(Vec<u8>, Span)]) -> SResult<AsmClobbers> {
        let mut c = AsmClobbers::default();
        for (bytes, span) in list {
            let name = String::from_utf8_lossy(bytes).into_owned();
            match name.as_str() {
                "memory" => c.memory = true,
                "cc" => c.cc = true,
                // gcc: no use of the red zone (frcc never uses it around an
                // `asm`).
                "redzone" => {}
                _ => match hard_register(&name) {
                    Some(HardReg::Gpr(RSP)) => {
                        let shown = name.strip_prefix('%').unwrap_or(&name);
                        self.warn(*span, format!("listing the stack pointer register '{shown}' in a clobber list is deprecated"));
                    }
                    Some(HardReg::Gpr(RBP)) => return self.error(*span, "bp cannot be used in 'asm' here"),
                    Some(HardReg::Gpr(r)) => c.gpr |= 1 << r,
                    Some(HardReg::Xmm(r)) => c.xmm |= 1 << r,
                    // x87 and MMX registers hold nothing across an `asm`
                    // (it is a call for the code around it).
                    Some(HardReg::Other) => {
                        if name.trim_start_matches('%') == "flags" {
                            c.cc = true;
                        }
                    }
                    None => return self.error(*span, format!("unknown register name '{name}' in 'asm'")),
                },
            }
        }
        Ok(c)
    }

    /// One constraint string (`number`: the operand's number; `total`: the
    /// number of written operands).
    fn asm_constraint(&mut self, text: &[u8], span: Span, output: bool, number: usize, total: usize, outputs: &[Option<String>]) -> SResult<Constraint> {
        let Ok(s) = std::str::from_utf8(text) else {
            return self.error(span, "invalid 'asm' constraint");
        };
        let mut c = Constraint::default();
        if output {
            if let Some(rest) = s.strip_prefix("=@cc") {
                return match flag_condition(rest) {
                    Some(cc) => {
                        c.flag = Some(cc);
                        c.alts.push(Alt::default());
                        Ok(c)
                    }
                    None => self.error(span, format!("unknown 'asm' flag output '{s}'")),
                };
            }
            let b = s.as_bytes();
            match b.iter().position(|&x| x == b'=' || x == b'+') {
                None => return self.error(span, "output operand constraint lacks '='"),
                Some(p) => {
                    if p != 0 {
                        self.warn(span, format!("output constraint '{}' for operand {number} is not at the beginning", b[p] as char));
                    }
                    c.plus = b[p] == b'+';
                    if b[p + 1..].iter().any(|&x| x == b'=' || x == b'+') {
                        return self.error(span, "operand constraint contains incorrectly positioned '+' or '='");
                    }
                }
            }
        }
        let b = s.as_bytes();
        let mut alt = Alt::default();
        let mut i = 0;
        while i < b.len() {
            let ch = b[i];
            match ch {
                b',' => c.alts.push(std::mem::take(&mut alt)),
                b'=' | b'+' => {
                    if !output {
                        return self.error(span, format!("input operand constraint contains '{}'", ch as char));
                    }
                }
                b'&' => {
                    if !output {
                        return self.error(span, "input operand constraint contains '&'");
                    }
                    c.early = true;
                }
                b'%' => {
                    if number + 1 == total {
                        return self.error(span, "'%' constraint used with last operand");
                    }
                }
                b'?' | b'!' | b'*' | b'$' | b'^' | b' ' | b'\t' => {}
                // Up to the next alternative: register preferences only.
                b'#' => {
                    while i + 1 < b.len() && b[i + 1] != b',' {
                        i += 1;
                    }
                }
                b'0'..=b'9' | b'[' => {
                    if output {
                        return self.error(span, "matching constraint not valid in output operand");
                    }
                    let k = if ch == b'[' {
                        let Some(end) = b[i..].iter().position(|&x| x == b']') else {
                            return self.error(span, "missing close brace for named operand");
                        };
                        let name = &s[i + 1..i + end];
                        i += end;
                        match outputs.iter().position(|n| n.as_deref() == Some(name)) {
                            Some(k) => k,
                            None => return self.error(span, format!("undefined named operand '{name}'")),
                        }
                    } else {
                        let start = i;
                        while i + 1 < b.len() && b[i + 1].is_ascii_digit() {
                            i += 1;
                        }
                        s[start..=i].parse::<usize>().unwrap_or(usize::MAX)
                    };
                    if k >= outputs.len() {
                        return self.error(span, "matching constraint references invalid operand number");
                    }
                    alt.tied = Some(k);
                }
                b'@' => return self.error(span, "invalid punctuation '@' in constraint"),
                b'g' => {
                    alt.gpr |= GPR_ALL;
                    alt.mem = true;
                    alt.imm.push(ImmPred::Any);
                }
                b'X' => alt.any = true,
                b'r' | b'q' | b'l' | b'p' => alt.gpr |= GPR_ALL,
                b'Q' => alt.gpr |= 0x000f,
                b'R' => alt.gpr |= 0x00cf,
                b'U' => alt.gpr |= 0x0fc7,
                b'a' => alt.gpr |= 1 << 0,
                b'b' => alt.gpr |= 1 << 3,
                b'c' => alt.gpr |= 1 << 1,
                b'd' => alt.gpr |= 1 << 2,
                b'S' => alt.gpr |= 1 << 6,
                b'D' => alt.gpr |= 1 << 7,
                b'x' | b'v' => alt.xmm |= XMM_ALL,
                b'Y' => match b.get(i + 1) {
                    Some(b'z') => {
                        alt.xmm |= 1;
                        i += 1;
                    }
                    other => {
                        let shown = other.map_or(String::new(), |c| (*c as char).to_string());
                        return self.unsupported(span, &format!("the 'asm' constraint 'Y{shown}'"));
                    }
                },
                b'm' | b'o' => alt.mem = true,
                // Not offsettable, auto-increment, symbolic: nothing frcc's
                // operands are (gcc: "impossible constraint" as well).
                b'V' | b'<' | b'>' | b's' => {}
                b'i' | b'n' => alt.imm.push(ImmPred::Any),
                b'I' => alt.imm.push(ImmPred::Range(0, 31)),
                b'J' => alt.imm.push(ImmPred::Range(0, 63)),
                b'K' => alt.imm.push(ImmPred::Range(-128, 127)),
                b'L' => alt.imm.push(ImmPred::Mask),
                b'M' => alt.imm.push(ImmPred::Range(0, 3)),
                b'N' => alt.imm.push(ImmPred::Range(0, 255)),
                b'O' => alt.imm.push(ImmPred::Range(0, 127)),
                b'e' => alt.imm.push(ImmPred::Range(i64::from(i32::MIN), i64::from(i32::MAX))),
                b'Z' => alt.imm.push(ImmPred::Range(0, i64::from(u32::MAX))),
                b't' | b'u' | b'f' => return self.unsupported(span, "x87 'asm' operands (constraints 't', 'u', 'f')"),
                b'y' => return self.unsupported(span, "MMX 'asm' operands (constraint 'y')"),
                b'k' => return self.unsupported(span, "AVX-512 mask 'asm' operands (constraint 'k')"),
                b'A' => return self.unsupported(span, "the 'asm' constraint 'A' (the rdx:rax pair)"),
                b'E' | b'F' | b'G' | b'H' | b'C' => return self.unsupported(span, &format!("floating-point immediate 'asm' operands (constraint '{}')", ch as char)),
                _ if ch.is_ascii_alphabetic() => return self.unsupported(span, &format!("the 'asm' constraint letter '{}'", ch as char)),
                _ => return self.error(span, format!("invalid punctuation '{}' in constraint", ch as char)),
            }
            i += 1;
        }
        c.alts.push(alt);
        for a in &c.alts {
            if a.tied.is_some() && (a.gpr != 0 || a.xmm != 0 || a.mem || a.any || !a.imm.is_empty()) {
                return self.unsupported(span, "a matching constraint combined with other constraints in one alternative");
            }
            if a.is_empty() && c.alts.len() == 1 && !s.contains(['V', '<', '>', 's']) {
                return self.unsupported(span, "an empty 'asm' constraint");
            }
        }
        Ok(c)
    }

    /// The explicit register variable an operand names, if any.
    fn register_variable_of(&self, e: &Expr) -> Option<(LocalId, HardReg)> {
        let mut e = e;
        if let ExprKind::Load(inner) = &e.kind {
            e = inner;
        }
        match e.kind {
            ExprKind::Local(l) => self.func_ref().local_regs.get(&l).map(|r| (l, *r)),
            _ => None,
        }
    }

    /// A local declared `register` (whose address may not be taken).
    pub(crate) fn register_local_of(&self, e: &Expr) -> Option<LocalId> {
        match e.kind {
            ExprKind::Local(l) if self.in_function() && self.func_ref().register_locals.contains(&l) => Some(l),
            _ => None,
        }
    }

    fn local_name(&self, l: LocalId) -> String {
        self.func_ref().locals[l.0 as usize].display_name.clone()
    }

    /// The register class an operand of type `ty` gets in alternative `a`
    /// (`None`: no register; a failure: the register variable cannot be
    /// used).
    fn register_kind(&self, a: &Alt, ty: crate::types::TypeId, regvar: Option<(LocalId, HardReg)>, span: Span) -> Result<Option<AsmKind>, Fail> {
        let size = self.types.size_align(ty).map_or(0, |(s, _)| s);
        let is_float = matches!(self.types.kind(ty), TypeKind::Float(FloatKind::Float | FloatKind::Double));
        let fits_gpr = matches!(size, 1 | 2 | 4 | 8) && !matches!(self.types.kind(ty), TypeKind::Float(FloatKind::LongDouble));
        let fits_xmm = matches!(size, 4 | 8);
        let mut gpr = if fits_gpr { a.gpr } else { 0 };
        let mut xmm = if fits_xmm { a.xmm } else { 0 };
        if a.any {
            if is_float {
                xmm = XMM_ALL;
            } else if fits_gpr {
                gpr = GPR_ALL;
            }
        }
        if gpr == 0 && xmm == 0 {
            return Ok(None);
        }
        match regvar {
            Some((_, HardReg::Gpr(r @ (RSP | RBP)))) => {
                let _ = r;
                return Err(Fail::unsupported(span, "a register variable in 'rsp' or 'rbp' as an 'asm' operand"));
            }
            Some((_, HardReg::Other)) => return Err(Fail::unsupported(span, "a register variable in an x87, MMX or flags register as an 'asm' operand")),
            Some((_, HardReg::Gpr(r))) if gpr & (1 << r) != 0 => return Ok(Some(AsmKind::Gpr(1 << r))),
            Some((_, HardReg::Xmm(r))) if xmm & (1 << r) != 0 => return Ok(Some(AsmKind::Xmm(1 << r))),
            _ => {}
        }
        Ok(Some(if xmm != 0 && (is_float || gpr == 0) { AsmKind::Xmm(xmm) } else { AsmKind::Gpr(gpr) }))
    }

    /// Can the object `x` be a memory operand?
    fn addressable(&self, x: &Expr, ast_expr: &ast::Expr, number: usize, input: bool) -> Result<(), Fail> {
        if !x.is_lvalue() {
            return Err(Fail::error(ast_expr.span, if input { format!("memory input {number} is not directly addressable") } else { "lvalue required in 'asm' statement".to_string() }));
        }
        if x.bitfield().is_some() {
            let name = match &ast_expr.kind {
                ast::ExprKind::Member { member, .. } => self.name(member.name).to_string(),
                _ => String::new(),
            };
            return Err(Fail::error(ast_expr.span, format!("cannot take address of bit-field '{name}'")));
        }
        if let Some(l) = self.register_local_of(x) {
            return Err(Fail::error(ast_expr.span, format!("address of register variable '{}' requested", self.local_name(l))));
        }
        Ok(())
    }

    /// The place of output operand `number` in alternative `a`.
    fn resolve_output(&self, a: &Alt, flag: Option<u8>, place: &Expr, ast_expr: &ast::Expr) -> Result<AsmKind, Fail> {
        if let Some(cc) = flag {
            return Ok(AsmKind::Flag(cc));
        }
        let ty = place.type_id();
        if let Some(k) = self.register_kind(a, ty, self.register_variable_of(place), ast_expr.span)? {
            return Ok(k);
        }
        if a.mem || a.any {
            self.addressable(place, ast_expr, 0, false)?;
            return Ok(AsmKind::Mem);
        }
        let size = self.types.size_align(ty).map_or(0, |(s, _)| s);
        if (a.gpr != 0 || a.xmm != 0) && size == 16 {
            return Err(Fail::unsupported(ast_expr.span, "a 16-byte register 'asm' operand ('__int128', 'long double': gcc uses a register pair)"));
        }
        Err(Fail::error(ast_expr.span, "impossible constraint in 'asm'"))
    }

    /// The place and value of input operand `number` in alternative `a`.
    #[allow(clippy::too_many_arguments)]
    fn resolve_input(&mut self, a: &Alt, x: &Expr, ast_expr: &ast::Expr, number: usize, outs: &[AsmKind], places: &[Expr], warnings: &mut Vec<(Span, String)>) -> Result<(AsmKind, Option<Expr>), Fail> {
        let span = ast_expr.span;
        if let Some(k) = a.tied {
            if outs[k] == AsmKind::Mem {
                // gcc: only the output's own object (a `+m`, read by the
                // template); another object is "inconsistent", a value
                // that is no object "not directly addressable".
                // (gcc folds a cast to the object's own type: `(int)m`.)
                let mut obj = x;
                while let ExprKind::Cast(_, inner) | ExprKind::Load(inner) = &obj.kind {
                    if inner.ty.ty != obj.ty.ty {
                        break;
                    }
                    obj = inner;
                }
                if !obj.is_lvalue() || matches!(obj.kind, ExprKind::StringLit(_)) || self.register_variable_of(obj).is_some() {
                    return Err(Fail::error(span, format!("memory input {number} is not directly addressable")));
                }
                if !same_object(obj, &places[k]) {
                    return Err(Fail::error(span, "inconsistent operand constraints in an 'asm'"));
                }
                warnings.push((span, "matching constraint does not allow a register".to_string()));
                return Ok((AsmKind::Tied(k as u32), None));
            }
            let v = self.rvalue(x.clone());
            let size = self.types.size_align(v.type_id()).map_or(0, |(s, _)| s);
            return match outs[k] {
                AsmKind::Flag(_) => Err(Fail::error(span, "invalid punctuation '@' in constraint")),
                AsmKind::Mem => unreachable!("above"),
                AsmKind::Gpr(_) if matches!(size, 1 | 2 | 4 | 8) => Ok((AsmKind::Tied(k as u32), Some(v))),
                AsmKind::Xmm(_) if matches!(size, 4 | 8) => Ok((AsmKind::Tied(k as u32), Some(v))),
                _ if size == 16 => Err(Fail::unsupported(span, "a 16-byte register 'asm' operand ('__int128', 'long double': gcc uses a register pair)")),
                _ => Err(Fail::impossible(span, number)),
            };
        }
        let v = self.rvalue(x.clone());
        let size = self.types.size_align(v.type_id()).map_or(0, |(s, _)| s);
        if !a.imm.is_empty() || a.any {
            match const_eval::eval(&v, &self.types) {
                Some(ConstValue::Int(c)) if self.types.is_integer(v.type_id()) || self.types.is_pointer(v.type_id()) => {
                    let c = sign_extend(c, size);
                    if a.any || a.imm.iter().any(|p| p.matches(c)) {
                        return Ok((AsmKind::Imm(c), None));
                    }
                }
                Some(ConstValue::Addr { .. }) if a.gpr == 0 && a.xmm == 0 && !a.mem && !a.any => {
                    return Err(Fail::unsupported(span, "an address constant as an immediate 'asm' operand"));
                }
                _ => {}
            }
        }
        if let Some(k) = self.register_kind(a, v.type_id(), self.register_variable_of(x), span)? {
            return Ok((k, Some(v)));
        }
        if a.mem || (a.any && x.is_lvalue()) {
            self.addressable(x, ast_expr, number, true)?;
            return Ok((AsmKind::Mem, Some(x.clone())));
        }
        if (a.gpr != 0 || a.xmm != 0) && size == 16 {
            return Err(Fail::unsupported(span, "a 16-byte register 'asm' operand ('__int128', 'long double': gcc uses a register pair)"));
        }
        if a.gpr != 0 || a.xmm != 0 || !a.imm.is_empty() {
            return Err(Fail::impossible(span, number));
        }
        Err(Fail::error(span, "impossible constraint in 'asm'"))
    }

    /// A file-scope `asm("…");` (basic only; the parser checked). Not
    /// supported: its text may define symbols and sections of any kind,
    /// and neither object writer can take in an assembler's object
    /// (docs/COMPAT_AUDIT.md §33).
    pub(crate) fn toplevel_asm(&mut self, a: &ast::AsmStmt) {
        let _: SResult<()> = self.unsupported(a.span, "a file-scope 'asm' statement");
    }

    /// An `asm` statement in a function.
    pub(crate) fn asm_statement(&mut self, a: &ast::AsmStmt) -> SResult<hir::Stmt> {
        let span = a.span;
        let Some(ops) = &a.operands else {
            // Basic `asm`: the template verbatim (no `%` processing); gcc
            // makes it volatile and a memory clobber.
            let Ok(template) = String::from_utf8(a.template.clone()) else {
                return self.unsupported(a.template_span, "an 'asm' template that is not valid UTF-8");
            };
            let clobbers = AsmClobbers { memory: true, cc: true, ..AsmClobbers::default() };
            let s = hir::AsmStmt { template, basic: true, volatile: true, outputs: Vec::new(), inputs: Vec::new(), clobbers, labels: Vec::new() };
            return Ok(hir::Stmt { kind: hir::StmtKind::Asm(Box::new(s)), span });
        };
        let mut clobbers = self.asm_clobbers(&ops.clobbers)?;
        // x86: gcc always clobbers the flags.
        clobbers.cc = true;
        // Operand names (outputs, inputs and labels share one namespace).
        let mut seen: HashMap<String, ()> = HashMap::new();
        let named = ops.outputs.iter().chain(&ops.inputs).filter_map(|o| o.name).chain(ops.labels.iter().copied());
        for n in named.collect::<Vec<_>>() {
            let s = self.name(n.name).to_string();
            if seen.insert(s.clone(), ()).is_some() {
                return self.error(n.span, format!("duplicate 'asm' operand name '{s}'"));
            }
        }
        let (no, ni) = (ops.outputs.len(), ops.inputs.len());
        let written = no + ni;
        let out_names: Vec<Option<String>> = ops.outputs.iter().map(|o| o.name.map(|n| self.name(n.name).to_string())).collect();
        // Constraints and operands, in gcc's order (outputs, then inputs).
        let mut out_cons = Vec::with_capacity(no);
        let mut places = Vec::with_capacity(no);
        for (k, o) in ops.outputs.iter().enumerate() {
            let c = self.asm_constraint(&o.constraint, o.constraint_span, true, k, written, &out_names)?;
            let place = self.expr(&o.expr)?;
            if !place.is_lvalue() || matches!(place.kind, ExprKind::StringLit(_)) {
                return self.error(o.expr.span, "lvalue required in 'asm' statement");
            }
            if place.ty.quals.is_const {
                let what = match (&o.expr.kind, &place.kind) {
                    (ast::ExprKind::Ident(id), _) => format!("variable '{}'", self.name(id.name)),
                    (ast::ExprKind::Member { member, .. }, _) => format!("member '{}'", self.name(member.name)),
                    _ => "location".to_string(),
                };
                return self.error(o.expr.span, format!("read-only {what} used as 'asm' output"));
            }
            if !self.types.is_complete(place.type_id()) {
                return self.error(o.expr.span, format!("incomplete type '{}' used as 'asm' output", self.type_name(place.ty)));
            }
            if c.flag.is_some() {
                // gcc takes any type of an integer machine mode and stores
                // 0 or 1 in all its bytes (docs/COMPAT_AUDIT.md §33).
                match gcc_mode(&self.types, place.type_id()) {
                    Mode::Int(1 | 2 | 4 | 8) => {}
                    Mode::Int(n) => {
                        let what = format!("an 'asm' flag output of {n} bytes (type '{}')", self.type_name(place.ty));
                        return self.unsupported(o.expr.span, &what);
                    }
                    Mode::Float | Mode::Blk => return self.error(o.expr.span, "invalid type for 'asm' flag output"),
                }
            }
            // An output is written, not read (unless `+`).
            if let (ExprKind::Local(l), false) = (&place.kind, c.plus) {
                let f = self.func();
                f.local_reads[l.0 as usize] = f.local_reads[l.0 as usize].saturating_sub(1);
                f.local_writes[l.0 as usize] += 1;
            } else if let ExprKind::Local(l) = &place.kind {
                self.func().local_writes[l.0 as usize] += 1;
            }
            out_cons.push(c);
            places.push(place);
        }
        let mut in_cons = Vec::with_capacity(ni);
        let mut values = Vec::with_capacity(ni);
        for (k, o) in ops.inputs.iter().enumerate() {
            let c = self.asm_constraint(&o.constraint, o.constraint_span, false, no + k, written, &out_names)?;
            let x = self.expr(&o.expr)?;
            if self.types.is_void(x.type_id()) {
                return self.error(o.expr.span, "invalid use of void expression");
            }
            in_cons.push(c);
            values.push(x);
        }
        let hidden: Vec<usize> = (0..no).filter(|&k| out_cons[k].plus).collect();
        let total = written + hidden.len() + ops.labels.len();
        if total > MAX_OPERANDS {
            return self.error(span, format!("more than {MAX_OPERANDS} operands in 'asm'"));
        }
        // Every operand has the same number of alternatives (a flag output
        // has one, and goes with any number).
        let mut n_alts = None;
        for c in out_cons.iter().chain(&in_cons).filter(|c| c.flag.is_none()) {
            match n_alts {
                None => n_alts = Some(c.alts.len()),
                Some(n) if n != c.alts.len() => return self.error(span, "operand constraints for 'asm' differ in number of alternatives"),
                Some(_) => {}
            }
        }
        // The first alternative every operand can use.
        let out_sizes: Vec<u64> = places.iter().map(|p| self.types.size_align(p.type_id()).map_or(0, |(s, _)| s)).collect();
        let mut first_fail: Option<Fail> = None;
        let mut chosen = None;
        for alt in 0..n_alts.unwrap_or(1) {
            let mut warnings = Vec::new();
            let r = (|| -> Result<(Vec<AsmKind>, Vec<(AsmKind, Option<Expr>)>), Fail> {
                let mut outs = Vec::with_capacity(no);
                for (k, o) in ops.outputs.iter().enumerate() {
                    let c = &out_cons[k];
                    let a = &c.alts[alt.min(c.alts.len() - 1)];
                    outs.push(self.resolve_output(a, c.flag, &places[k], &o.expr)?);
                }
                let mut ins = Vec::with_capacity(ni);
                for (k, o) in ops.inputs.iter().enumerate() {
                    let c = &in_cons[k];
                    let a = c.alts[alt.min(c.alts.len() - 1)].clone();
                    let x = values[k].clone();
                    ins.push(self.resolve_input(&a, &x, &o.expr, no + k, &outs, &places, &mut warnings)?);
                }
                Ok((outs, ins))
            })();
            match r {
                Ok(v) => {
                    chosen = Some((v, warnings));
                    break;
                }
                Err(f) => {
                    if first_fail.is_none() {
                        first_fail = Some(f);
                    }
                }
            }
        }
        let Some(((mut outs, mut ins), warnings)) = chosen else {
            let f = first_fail.expect("a failure");
            if let Some(w) = &f.warning {
                self.warn(f.span, w.clone());
            }
            let mut d = Diagnostic::error(f.msg).with_span(f.span);
            if f.unsupported {
                d = d.with_code("E0900");
            }
            self.diags.report(d);
            return Err(SemaError);
        };
        for (s, w) in warnings {
            self.warn(s, w);
        }
        // Labels.
        let mut labels = Vec::with_capacity(ops.labels.len());
        if !ops.labels.is_empty() && !self.func_ref().cleanups.is_empty() {
            return self.unsupported(span, "'asm goto' in the scope of a variable with 'cleanup'");
        }
        for l in &ops.labels {
            let id = self.label_ref(l.name, l.span);
            self.func().asm_goto_labels.push((id, l.span));
            labels.push(id);
        }
        // The template.
        let mut names: HashMap<String, usize> = HashMap::new();
        for (k, o) in ops.outputs.iter().chain(&ops.inputs).enumerate() {
            if let Some(n) = o.name {
                names.insert(self.name(n.name).to_string(), k);
            }
        }
        for (j, l) in ops.labels.iter().enumerate() {
            names.insert(self.name(l.name).to_string(), written + hidden.len() + j);
        }
        let (template, uses) = match normalize_template(&a.template, &names, total) {
            Ok(t) => t,
            Err((msg, unsupported)) => {
                let mut d = Diagnostic::error(msg).with_span(a.template_span);
                if unsupported {
                    d = d.with_code("E0900");
                }
                self.diags.report(d);
                return Err(SemaError);
            }
        };
        // What each operand number prints, and which operand owns its
        // register (`%h` needs a legacy one: rax–rdi).
        enum Owner {
            Out(usize),
            In(usize),
            None,
        }
        let describe = |n: usize, outs: &[AsmKind], ins: &[(AsmKind, Option<Expr>)], s: &Self| -> (Printed, Owner) {
            let printed = |k: AsmKind, size: u64| match k {
                AsmKind::Gpr(_) => Printed::Gpr,
                AsmKind::Xmm(_) => Printed::Xmm,
                AsmKind::Mem => Printed::Mem(size),
                AsmKind::Imm(_) => Printed::Imm,
                AsmKind::Flag(_) => Printed::Flag,
                AsmKind::Tied(_) => unreachable!("resolved by the caller"),
            };
            if n < no {
                (printed(outs[n], out_sizes[n]), Owner::Out(n))
            } else if n < written {
                let i = n - no;
                match ins[i].0 {
                    AsmKind::Tied(k) => {
                        let size = ins[i].1.as_ref().map_or(0, |v| s.types.size_align(v.type_id()).map_or(0, |(x, _)| x));
                        (printed(outs[k as usize], size), Owner::Out(k as usize))
                    }
                    k => {
                        let size = ins[i].1.as_ref().map_or(0, |v| s.types.size_align(v.type_id()).map_or(0, |(x, _)| x));
                        (printed(k, size), Owner::In(i))
                    }
                }
            } else if n < written + hidden.len() {
                let k = hidden[n - written];
                (printed(outs[k], out_sizes[k]), Owner::Out(k))
            } else {
                (Printed::Label, Owner::None)
            }
        };
        for u in &uses {
            let (p, owner) = describe(u.number, &outs, &ins, self);
            if let Err((msg, unsupported)) = check_code(p, u.code, u.number) {
                let mut d = Diagnostic::error(msg).with_span(a.template_span);
                if unsupported {
                    d = d.with_code("E0900");
                }
                self.diags.report(d);
                return Err(SemaError);
            }
            if u.code == Some(b'h') && p == Printed::Gpr {
                let kind = match owner {
                    Owner::Out(k) => &mut outs[k],
                    Owner::In(i) => &mut ins[i].0,
                    Owner::None => unreachable!("a register operand"),
                };
                if let AsmKind::Gpr(m) = kind {
                    // gcc prints `%h` of a legacy register (the high byte
                    // of a, b, c, d; `%si` for rsi, …) and refuses r8–r15
                    // when its allocation ends there; frcc allocates the
                    // operand among the legacy registers.
                    *m &= 0x00ff;
                    if *m == 0 {
                        return self.error(a.template_span, "extended registers have no high halves");
                    }
                }
            }
        }
        // Registers the clobbers and the other operands leave.
        let regvar_names: Vec<Option<(LocalId, HardReg)>> = places.iter().map(|p| self.register_variable_of(p)).chain(values.iter().map(|v| self.register_variable_of(v))).collect();
        let impossible = "'asm' operand has impossible constraints or there are not enough registers";
        let mut singles_out: Vec<(bool, u16, u16, bool)> = Vec::new();
        let mut singles_in: Vec<(bool, u16)> = Vec::new();
        let kinds: Vec<(AsmKind, bool, Option<bool>)> = outs.iter().enumerate().map(|(k, x)| (*x, true, Some(out_cons[k].early))).chain(ins.iter().map(|x| (x.0, false, None))).collect();
        for (n, (kind, is_out, early)) in kinds.into_iter().enumerate() {
            let (is_gpr, mask, clob) = match kind {
                AsmKind::Gpr(m) => (true, m, clobbers.gpr),
                AsmKind::Xmm(m) => (false, m, clobbers.xmm),
                _ => continue,
            };
            if mask & !clob == 0 {
                if let Some((l, _)) = regvar_names[n] {
                    return self.error(span, format!("'asm' specifier for variable '{}' conflicts with 'asm' clobber list", self.local_name(l)));
                }
                return self.error(span, impossible);
            }
            let mask = mask & !clob;
            if mask.count_ones() == 1 {
                if is_out {
                    if singles_out.iter().any(|&(g, m, _, _)| g == is_gpr && m == mask) {
                        return self.error(span, impossible);
                    }
                    singles_out.push((is_gpr, mask, 0, early.unwrap_or(false)));
                } else {
                    if singles_in.iter().any(|&(g, m)| g == is_gpr && m == mask) {
                        return self.error(span, impossible);
                    }
                    singles_in.push((is_gpr, mask));
                }
            }
            match n {
                n if n < no => outs[n] = if is_gpr { AsmKind::Gpr(mask) } else { AsmKind::Xmm(mask) },
                n => ins[n - no].0 = if is_gpr { AsmKind::Gpr(mask) } else { AsmKind::Xmm(mask) },
            }
        }
        for &(g, m, _, early) in &singles_out {
            if early && singles_in.iter().any(|&(gi, mi)| gi == g && mi == m) {
                return self.error(span, impossible);
            }
        }
        // The HIR operands.
        let outputs = places.into_iter().zip(&outs).zip(&out_cons).map(|((place, kind), c)| hir::AsmOutput { place, kind: *kind, early_clobber: c.early }).collect();
        let mut inputs: Vec<hir::AsmInput> = ins.into_iter().map(|(kind, value)| hir::AsmInput { value, kind }).collect();
        for &k in &hidden {
            inputs.push(hir::AsmInput { value: None, kind: AsmKind::Tied(k as u32) });
        }
        let s = hir::AsmStmt { template, basic: false, volatile: a.volatile || no == 0, outputs, inputs, clobbers, labels };
        Ok(hir::Stmt { kind: hir::StmtKind::Asm(Box::new(s)), span })
    }
}

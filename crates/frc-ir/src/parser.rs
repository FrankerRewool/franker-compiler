//! Parser for the textual FIR produced by [`crate::printer`].
//!
//! The parser preserves entity numbering (`v7`, `bb3`, `ss1`, `sig0`), so
//! `print(parse(text)) == text` for any text the printer produced. This makes
//! FIR files usable as test inputs for individual passes (see
//! `tests/fir/*.fir`) and as a debugging format (`frcc fir`).
//!
//! Comments start with `;` (at line start or after whitespace) and run to
//! the end of the line.

use crate::function::{ArgExt, Block, BlockData, Function, Inst, InstData, InstKind, Linkage, SigRef, Signature, StackSlot, StackSlotData, SymAttrs, Terminator, Value, ValueData, ValueDef, Visibility, InlineHint, CallEffect};
use crate::module::{FuncRef, Global, GlobalInit, GlobalRef, Module, Reloc, RelocTarget};
use crate::{CastOp, FloatBinOp, FloatCC, IntBinOp, IntCC, Type};
use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    /// 1-based line number.
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

type PResult<T> = Result<T, ParseError>;

/// Parse a whole module.
pub fn parse_module(text: &str) -> PResult<Module> {
    let lines: Vec<(usize, &str)> = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, strip_comment(l).trim()))
        .filter(|(_, l)| !l.is_empty())
        .collect();
    let mut idx = 0;
    let mut module = Module::new("module");
    if let Some((ln, l)) = lines.first() {
        if let Some(rest) = l.strip_prefix("module") {
            let mut c = Cursor::new(rest, *ln);
            module.name = c.string()?;
            c.end()?;
            idx = 1;
        }
    }

    // Pass 1: declare globals and functions so bodies can refer to them in
    // any order. Remember where each function body starts.
    let mut globals_lines = Vec::new();
    let mut symbol_lines = Vec::new();
    let mut func_bodies: Vec<(FuncRef, usize, usize)> = Vec::new(); // (func, first body line, end line exclusive)
    let mut i = idx;
    while i < lines.len() {
        let (ln, l) = lines[i];
        if l.starts_with("global ") {
            let g = parse_global_header(l, ln)?;
            module.add_global(g);
            globals_lines.push(i);
            i += 1;
        } else if l.starts_with("func ") {
            let (name, sig, linkage, sym, has_body) = parse_func_header(l, ln)?;
            if module.find_function(&name).is_some() {
                return err(ln, format!("duplicate function '@{name}'"));
            }
            let fr = module.declare_function(name, sig, linkage);
            module.func_mut(fr).sym = sym;
            if has_body {
                let start = i + 1;
                let mut j = start;
                while j < lines.len() && lines[j].1 != "}" {
                    j += 1;
                }
                if j == lines.len() {
                    return err(ln, "unterminated function body (missing '}')");
                }
                func_bodies.push((fr, start, j));
                i = j + 1;
            } else {
                i += 1;
            }
        } else if l.starts_with("alias ") || l.starts_with("ctor ") || l.starts_with("dtor ") {
            symbol_lines.push(i);
            i += 1;
        } else {
            return err(ln, format!("expected 'global', 'func', 'alias', 'ctor' or 'dtor', found '{l}'"));
        }
    }
    let globals_by_name: HashMap<String, GlobalRef> = module.globals.iter().enumerate().map(|(i, g)| (g.name.clone(), GlobalRef(i as u32))).collect();
    let funcs_by_name: HashMap<String, FuncRef> = module.functions.iter().enumerate().map(|(i, f)| (f.name.clone(), FuncRef(i as u32))).collect();
    let names = Names { globals: &globals_by_name, funcs: &funcs_by_name };

    // Global initializers may reference any symbol.
    for &gi in &globals_lines {
        let (ln, l) = lines[gi];
        let gidx = globals_lines.iter().position(|&x| x == gi).expect("present");
        let init = parse_global_init(l, ln, &names)?;
        module.globals[gidx].init = init;
    }
    // `alias <linkage> [attrs] @name = @target`, `ctor N @f`, `dtor N @f`.
    for &si in &symbol_lines {
        let (ln, l) = lines[si];
        let mut c = Cursor::new(l, ln);
        let target = |c: &mut Cursor<'_>| -> PResult<RelocTarget> {
            let t = c.sym()?;
            if let Some(&f) = names.funcs.get(t) {
                return Ok(RelocTarget::Func(f));
            }
            match names.globals.get(t) {
                Some(&g) => Ok(RelocTarget::Global(g)),
                None => c.fail(format!("unknown symbol '@{t}'")),
            }
        };
        if c.eat("alias ") {
            let linkage = parse_linkage(&mut c)?;
            let sym = parse_sym_attrs(&mut c)?;
            let name = c.sym()?.to_string();
            c.expect("=")?;
            let t = target(&mut c)?;
            c.end()?;
            module.aliases.push(crate::module::Alias { name, target: t, linkage, sym });
        } else {
            let ctor = c.eat("ctor ");
            if !ctor {
                c.keyword("dtor")?;
            }
            let prio = u16::try_from(c.uint()?).map_err(|_| ParseError { line: ln, message: "priority out of range".into() })?;
            let RelocTarget::Func(f) = target(&mut c)? else { return c.fail("a constructor or destructor must be a function") };
            c.end()?;
            if ctor { module.ctors.push((prio, f)) } else { module.dtors.push((prio, f)) }
        }
    }

    // Pass 2: bodies.
    for (fr, start, end) in func_bodies {
        let body = &lines[start..end];
        let f = parse_body(module.func(fr).clone(), body, &names, &module)?;
        *module.func_mut(fr) = f;
    }
    Ok(module)
}

fn strip_comment(l: &str) -> &str {
    // `;` never appears inside a FIR token except in string literals of the
    // `module "..."`/`name "..."` forms, which are handled by checking quotes.
    let mut in_str = false;
    let mut prev = '\0';
    for (i, ch) in l.char_indices() {
        if ch == '"' && prev != '\\' {
            in_str = !in_str;
        } else if ch == ';' && !in_str && (i == 0 || prev.is_whitespace()) {
            // A comment starts at `;` at line start or after whitespace; a
            // `;` glued to a token terminates a function declaration.
            return &l[..i];
        }
        prev = ch;
    }
    l
}

fn err<T>(line: usize, msg: impl Into<String>) -> PResult<T> {
    Err(ParseError { line, message: msg.into() })
}

struct Names<'a> {
    globals: &'a HashMap<String, GlobalRef>,
    funcs: &'a HashMap<String, FuncRef>,
}

/// Character cursor over one line.
struct Cursor<'a> {
    s: &'a str,
    pos: usize,
    line: usize,
}

impl<'a> Cursor<'a> {
    fn new(s: &'a str, line: usize) -> Self {
        Self { s, pos: 0, line }
    }

    fn rest(&self) -> &'a str {
        &self.s[self.pos..]
    }

    fn ws(&mut self) {
        while self.rest().starts_with([' ', '\t']) {
            self.pos += 1;
        }
    }

    fn at_end(&mut self) -> bool {
        self.ws();
        self.pos >= self.s.len()
    }

    fn end(&mut self) -> PResult<()> {
        if self.at_end() {
            Ok(())
        } else {
            self.fail(format!("unexpected trailing text '{}'", self.rest()))
        }
    }

    fn fail<T>(&self, msg: impl Into<String>) -> PResult<T> {
        err(self.line, msg)
    }

    fn peek_str(&mut self, t: &str) -> bool {
        self.ws();
        self.rest().starts_with(t)
    }

    fn eat(&mut self, t: &str) -> bool {
        if self.peek_str(t) {
            self.pos += t.len();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, t: &str) -> PResult<()> {
        if self.eat(t) {
            Ok(())
        } else {
            let found: String = self.rest().chars().take(16).collect();
            self.fail(format!("expected '{t}', found '{found}'"))
        }
    }

    /// Identifier-like word: letters, digits, `_`, `.`.
    fn word(&mut self) -> PResult<&'a str> {
        self.ws();
        let start = self.pos;
        while let Some(c) = self.rest().chars().next() {
            if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
        if self.pos == start {
            let found: String = self.rest().chars().take(16).collect();
            return self.fail(format!("expected a word, found '{found}'"));
        }
        Ok(&self.s[start..self.pos])
    }

    fn keyword(&mut self, k: &str) -> PResult<()> {
        let w = self.word()?;
        if w == k {
            Ok(())
        } else {
            self.fail(format!("expected '{k}', found '{w}'"))
        }
    }

    /// `@name` (symbol names may contain `.` and `$`).
    fn sym(&mut self) -> PResult<&'a str> {
        self.expect("@")?;
        let start = self.pos;
        while let Some(c) = self.rest().chars().next() {
            if c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$' {
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
        if self.pos == start {
            return self.fail("empty symbol name after '@'");
        }
        Ok(&self.s[start..self.pos])
    }

    fn int(&mut self) -> PResult<i64> {
        self.ws();
        let start = self.pos;
        if self.rest().starts_with(['-', '+']) {
            self.pos += 1;
        }
        while self.rest().starts_with(|c: char| c.is_ascii_digit()) {
            self.pos += 1;
        }
        let t = &self.s[start..self.pos];
        t.parse::<i64>().or_else(|_| self.fail(format!("invalid integer '{t}'")))
    }

    fn uint(&mut self) -> PResult<u64> {
        let v = self.int()?;
        u64::try_from(v).or_else(|_| self.fail(format!("expected a non-negative integer, found {v}")))
    }

    fn float(&mut self) -> PResult<f64> {
        self.ws();
        let start = self.pos;
        while let Some(c) = self.rest().chars().next() {
            if c.is_whitespace() || c == ',' || c == ')' {
                break;
            }
            self.pos += c.len_utf8();
        }
        let t = &self.s[start..self.pos];
        t.parse::<f64>().or_else(|_| self.fail(format!("invalid float '{t}'")))
    }

    /// An `f80` constant: `x87:SSSS:MMMMMMMMMMMMMMMM` (hex sign/exponent
    /// and significand).
    fn x87(&mut self) -> PResult<crate::F80> {
        self.ws();
        self.expect("x87:")?;
        let start = self.pos;
        while self.rest().starts_with(|c: char| c.is_ascii_hexdigit() || c == ':') {
            self.pos += 1;
        }
        let t = &self.s[start..self.pos];
        let parsed = t.split_once(':').and_then(|(se, m)| Some((u16::from_str_radix(se, 16).ok().filter(|_| se.len() == 4)?, u64::from_str_radix(m, 16).ok().filter(|_| m.len() == 16)?)));
        match parsed {
            Some((se, m)) => Ok(crate::F80::from_bits(u128::from(se) << 64 | u128::from(m))),
            None => self.fail(format!("invalid f80 constant 'x87:{t}' (want x87:SSSS:MMMMMMMMMMMMMMMM)")),
        }
    }

    fn string(&mut self) -> PResult<String> {
        self.ws();
        self.expect("\"")?;
        let mut out = String::new();
        loop {
            let Some(c) = self.rest().chars().next() else {
                return self.fail("unterminated string");
            };
            self.pos += c.len_utf8();
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(e) = self.rest().chars().next() else {
                        return self.fail("unterminated escape");
                    };
                    self.pos += e.len_utf8();
                    match e {
                        // (G11: `asm` templates span lines.)
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'x' => {
                            let h = self.rest().get(..2).and_then(|h| u8::from_str_radix(h, 16).ok());
                            let Some(b) = h else { return self.fail("invalid \\x escape (want two hex digits)") };
                            self.pos += 2;
                            out.push(char::from(b));
                        }
                        e => out.push(e),
                    }
                }
                c => out.push(c),
            }
        }
    }

    fn numbered(&mut self, prefix: &str) -> PResult<u32> {
        self.ws();
        if !self.rest().starts_with(prefix) {
            let found: String = self.rest().chars().take(16).collect();
            return self.fail(format!("expected '{prefix}N', found '{found}'"));
        }
        self.pos += prefix.len();
        let start = self.pos;
        while self.rest().starts_with(|c: char| c.is_ascii_digit()) {
            self.pos += 1;
        }
        let t = &self.s[start..self.pos];
        t.parse::<u32>().or_else(|_| self.fail(format!("invalid {prefix} number '{t}'")))
    }

    fn value(&mut self) -> PResult<Value> {
        self.numbered("v").map(Value)
    }

    fn block(&mut self) -> PResult<Block> {
        self.numbered("bb").map(Block)
    }

    fn ty(&mut self) -> PResult<Type> {
        let w = self.word()?;
        parse_type(w).ok_or_else(|| ParseError { line: self.line, message: format!("unknown type '{w}'") })
    }

    fn ext(&mut self) -> PResult<ArgExt> {
        Ok(if self.eat("sext") {
            ArgExt::Sext
        } else if self.eat("zext") {
            ArgExt::Zext
        } else if self.eat("byval") {
            self.expect("(")?;
            let n = self.uint()?;
            let align = if self.eat(",") { self.uint()? } else { 8 };
            self.expect(")")?;
            let n = u32::try_from(n).or_else(|_| self.fail("byval size out of range"))?;
            let align = u32::try_from(align).or_else(|_| self.fail("byval alignment out of range"))?;
            ArgExt::ByVal { size: n, align }
        } else {
            ArgExt::None
        })
    }
}

fn parse_type(w: &str) -> Option<Type> {
    Some(match w {
        "i1" => Type::I1,
        "i8" => Type::I8,
        "i16" => Type::I16,
        "i32" => Type::I32,
        "i64" => Type::I64,
        "f32" => Type::F32,
        "f64" => Type::F64,
        "f80" => Type::F80,
        "ptr" => Type::Ptr,
        _ => return Type::VECTORS.into_iter().find(|t| t.name() == w),
    })
}

/// Symbol attributes after a linkage: `weak`, `hidden` / `protected` /
/// `internal`, `used`, `section "name"` (docs/COMPAT_AUDIT.md §22).
fn parse_sym_attrs(c: &mut Cursor<'_>) -> PResult<SymAttrs> {
    let mut a = SymAttrs::default();
    loop {
        if c.eat("weak ") {
            a.weak = true;
        } else if c.eat("hidden ") {
            a.visibility = Visibility::Hidden;
        } else if c.eat("protected ") {
            a.visibility = Visibility::Protected;
        } else if c.eat("internal ") {
            a.visibility = Visibility::Internal;
        } else if c.eat("used ") {
            a.used = true;
        } else if c.eat("noreturn ") {
            a.noreturn = true;
        } else if c.eat("noinline ") {
            a.inline = InlineHint::Never;
        } else if c.eat("alwaysinline ") {
            a.inline = InlineHint::Always;
        } else if c.eat("pure ") {
            a.effect = CallEffect::ReadOnly;
        } else if c.eat("const ") {
            a.effect = CallEffect::None;
        } else if c.eat("section ") {
            a.section = Some(c.string()?);
        } else {
            return Ok(a);
        }
    }
}

fn parse_linkage(c: &mut Cursor<'_>) -> PResult<Linkage> {
    match c.word()? {
        "export" => Ok(Linkage::Export),
        "local" => Ok(Linkage::Local),
        "import" => Ok(Linkage::Import),
        w => c.fail(format!("unknown linkage '{w}'")),
    }
}

/// `(T [ext], ..., [...]) [-> T [ext]]`
fn parse_sig(c: &mut Cursor<'_>) -> PResult<Signature> {
    c.expect("(")?;
    let mut params = Vec::new();
    let mut param_ext = Vec::new();
    let mut variadic = false;
    if !c.eat(")") {
        loop {
            if c.eat("...") {
                variadic = true;
                c.expect(")")?;
                break;
            }
            params.push(c.ty()?);
            param_ext.push(c.ext()?);
            if c.eat(")") {
                break;
            }
            c.expect(",")?;
        }
    }
    let (ret, ret_ext, ret2) = if c.eat("->") {
        let t = c.ty()?;
        let e = c.ext()?;
        let t2 = if c.eat(",") { Some(c.ty()?) } else { None };
        (Some(t), e, t2)
    } else {
        (None, ArgExt::None, None)
    };
    if param_ext.iter().all(|e| *e == ArgExt::None) {
        param_ext.clear();
    }
    Ok(Signature { params, ret, variadic, param_ext, ret_ext, ret2 })
}

fn parse_func_header(l: &str, ln: usize) -> PResult<(String, Signature, Linkage, SymAttrs, bool)> {
    let mut c = Cursor::new(l, ln);
    c.keyword("func")?;
    let linkage = parse_linkage(&mut c)?;
    let sym = parse_sym_attrs(&mut c)?;
    let name = c.sym()?.to_string();
    let sig = parse_sig(&mut c)?;
    let has_body = if c.eat("{") {
        true
    } else {
        c.expect(";")?;
        false
    };
    c.end()?;
    Ok((name, sig, linkage, sym, has_body))
}

fn parse_global_header(l: &str, ln: usize) -> PResult<Global> {
    let mut c = Cursor::new(l, ln);
    c.keyword("global")?;
    let linkage = parse_linkage(&mut c)?;
    let sym = parse_sym_attrs(&mut c)?;
    let name = c.sym()?.to_string();
    c.keyword("size")?;
    let size = c.uint()?;
    c.keyword("align")?;
    let align = c.uint()?;
    let thread_local = c.eat("thread_local");
    let is_const = c.eat("const");
    // Then only the initializer or the comment: an unknown word (or the two
    // above in the other order) is an error, never dropped.
    if !(c.at_end() || c.rest().starts_with(['=', ';'])) {
        let found: String = c.rest().chars().take(16).collect();
        return c.fail(format!("unexpected '{found}' in the header of global '@{name}'"));
    }
    Ok(Global { name, linkage, size, align, init: None, is_const, thread_local, sym })
}

fn parse_global_init(l: &str, ln: usize, names: &Names<'_>) -> PResult<Option<GlobalInit>> {
    let Some(eq) = l.find(" = ") else { return Ok(None) };
    let mut c = Cursor::new(&l[eq + 3..], ln);
    if c.eat("zero") {
        c.end()?;
        return Ok(Some(GlobalInit::Zero));
    }
    c.expect("[")?;
    let mut bytes = Vec::new();
    while !c.eat("]") {
        let w = c.word()?;
        let b = u8::from_str_radix(w, 16).or_else(|_| c.fail(format!("invalid byte '{w}'")))?;
        bytes.push(b);
    }
    let mut relocs = Vec::new();
    while c.eat("reloc") {
        c.expect("+")?;
        let offset = c.uint()?;
        c.expect("->")?;
        let name = c.sym()?;
        let addend = if c.peek_str("+") || c.peek_str("-") { c.int()? } else { 0 };
        let target = if let Some(g) = names.globals.get(name) {
            RelocTarget::Global(*g)
        } else if let Some(f) = names.funcs.get(name) {
            RelocTarget::Func(*f)
        } else {
            return c.fail(format!("unknown symbol '@{name}' in relocation"));
        };
        relocs.push(Reloc { offset, target, addend });
    }
    c.end()?;
    Ok(Some(GlobalInit::Bytes { bytes, relocs }))
}

/// One parsed body line before entity allocation.
enum Line<'a> {
    Slot(u32, StackSlotData, Option<String>),
    Sig(u32, Signature),
    Block(Block, Vec<(Value, Type)>),
    Inst(usize, Option<(Value, Type)>, &'a str, &'a str),
    Term(usize, &'a str),
}

fn parse_body(mut f: Function, body: &[(usize, &str)], names: &Names<'_>, module: &Module) -> PResult<Function> {
    // Pass A: classify lines and collect every definition (block params and
    // instruction results) with its type, so uses may precede definitions.
    let mut parsed: Vec<Line<'_>> = Vec::new();
    let mut max_value: i64 = -1;
    let mut max_block: i64 = -1;
    let mut current_block_open = false;
    for &(ln, l) in body {
        let mut c = Cursor::new(l, ln);
        if l.starts_with("ss") && l.contains("stack_slot") {
            let n = c.numbered("ss")?;
            c.expect("=")?;
            c.keyword("stack_slot")?;
            c.keyword("size")?;
            let size = c.uint()?;
            c.keyword("align")?;
            let align = c.uint()?;
            let name = if c.eat("name") { Some(c.string()?) } else { None };
            c.end()?;
            parsed.push(Line::Slot(n, StackSlotData { size, align }, name));
        } else if l.starts_with("sig") {
            let n = c.numbered("sig")?;
            c.expect("=")?;
            let sig = parse_sig(&mut c)?;
            c.end()?;
            parsed.push(Line::Sig(n, sig));
        } else if l.starts_with("bb") && l.ends_with(':') {
            let b = c.block()?;
            let mut params = Vec::new();
            if c.eat("(") {
                if !c.eat(")") {
                    loop {
                        let v = c.value()?;
                        c.expect(":")?;
                        let t = c.ty()?;
                        max_value = max_value.max(i64::from(v.0));
                        params.push((v, t));
                        if c.eat(")") {
                            break;
                        }
                        c.expect(",")?;
                    }
                }
            }
            c.expect(":")?;
            c.end()?;
            max_block = max_block.max(i64::from(b.0));
            parsed.push(Line::Block(b, params));
            current_block_open = true;
        } else {
            if !current_block_open {
                return err(ln, "instruction outside of a block");
            }
            let first = l.split_whitespace().next().unwrap_or("");
            if matches!(first, "ret" | "br" | "condbr" | "switch" | "unreachable" | "trap") {
                parsed.push(Line::Term(ln, l));
                current_block_open = false;
                continue;
            }
            // `vN = op.T operands` or `op operands`
            let (result, rest) = if l.starts_with('v') && l.contains(" = ") {
                let v = c.value()?;
                c.expect("=")?;
                (Some(v), c.rest().trim_start())
            } else {
                (None, l)
            };
            let (mnemonic, operands) = match rest.find(char::is_whitespace) {
                Some(i) => (&rest[..i], rest[i..].trim()),
                None => (rest, ""),
            };
            let (op, ty) = match mnemonic.split_once('.') {
                Some((op, t)) => (op, Some(parse_type(t).ok_or_else(|| ParseError { line: ln, message: format!("unknown type '{t}'") })?)),
                None => (mnemonic, None),
            };
            let res = match (result, ty) {
                (Some(v), Some(t)) => {
                    max_value = max_value.max(i64::from(v.0));
                    Some((v, t))
                }
                (Some(_), None) => return err(ln, format!("instruction '{op}' with a result needs a type suffix")),
                (None, Some(_)) => return err(ln, format!("type suffix on '{op}' without a result")),
                (None, None) => None,
            };
            parsed.push(Line::Inst(ln, res, op, operands));
        }
    }
    if current_block_open {
        let ln = body.last().map_or(0, |x| x.0);
        return err(ln, "last block has no terminator");
    }

    // Allocate entities with the textual numbering.
    let placeholder = ValueData { ty: Type::I32, def: ValueDef::Param(Block(u32::MAX), 0) };
    f.values = vec![placeholder; usize::try_from(max_value + 1).unwrap_or(0)];
    f.blocks = vec![BlockData::default(); usize::try_from(max_block + 1).unwrap_or(0)];
    f.layout.clear();
    f.insts.clear();
    let mut defined = vec![false; f.values.len()];
    let mut define = |f: &mut Function, v: Value, data: ValueData, ln: usize| -> PResult<()> {
        if defined[v.index()] {
            return err(ln, format!("value {v} defined more than once"));
        }
        defined[v.index()] = true;
        f.values[v.index()] = data;
        Ok(())
    };
    let mut slots: Vec<(u32, StackSlotData, Option<String>)> = Vec::new();
    let mut sigs: Vec<(u32, Signature)> = Vec::new();
    let mut cur: Option<Block> = None;
    let mut seen_blocks = vec![false; f.blocks.len()];
    // Instruction lines are materialized in pass B; first create blocks and
    // result values (instruction ids are assigned in order).
    let mut pending: Vec<(Block, usize, Option<Value>, &str, &str)> = Vec::new();
    let mut terms: Vec<(Block, usize, &str)> = Vec::new();
    for line in &parsed {
        match line {
            Line::Slot(n, d, name) => slots.push((*n, *d, name.clone())),
            Line::Sig(n, s) => sigs.push((*n, s.clone())),
            Line::Block(b, params) => {
                let ln = body.iter().find(|x| x.1.starts_with(&format!("{b}"))).map_or(0, |x| x.0);
                if seen_blocks[b.index()] {
                    return err(ln, format!("block {b} defined more than once"));
                }
                seen_blocks[b.index()] = true;
                f.layout.push(*b);
                for (i, (v, t)) in params.iter().enumerate() {
                    define(&mut f, *v, ValueData { ty: *t, def: ValueDef::Param(*b, i as u32) }, ln)?;
                    f.blocks[b.index()].params.push(*v);
                }
                cur = Some(*b);
            }
            Line::Inst(ln, res, op, operands) => {
                let b = cur.expect("checked");
                let inst = Inst(f.insts.len() as u32);
                f.insts.push(InstData { kind: InstKind::Iconst(0), result: res.map(|r| r.0) });
                f.blocks[b.index()].insts.push(inst);
                if let Some((v, t)) = res {
                    define(&mut f, *v, ValueData { ty: *t, def: ValueDef::Inst(inst) }, *ln)?;
                }
                pending.push((b, *ln, res.map(|r| r.0), op, operands));
            }
            Line::Term(ln, l) => terms.push((cur.expect("checked"), *ln, l)),
        }
    }
    // Stack slots and signatures, numbered densely.
    slots.sort_by_key(|s| s.0);
    for (i, (n, d, name)) in slots.into_iter().enumerate() {
        if n as usize != i {
            return err(body[0].0, format!("stack slots must be numbered ss0, ss1, ... (found ss{n})"));
        }
        f.stack_slots.push(d);
        f.slot_names.push(name);
    }
    sigs.sort_by_key(|s| s.0);
    for (i, (n, s)) in sigs.into_iter().enumerate() {
        if n as usize != i {
            return err(body[0].0, format!("signatures must be numbered sig0, sig1, ... (found sig{n})"));
        }
        f.signatures.push(s);
    }

    // Pass B: operands.
    let nvalues = f.values.len();
    let check = |v: Value, ln: usize| -> PResult<Value> {
        if v.index() < nvalues && defined[v.index()] {
            Ok(v)
        } else {
            err(ln, format!("use of undefined value {v}"))
        }
    };
    for (k, (_, ln, _, op, operands)) in pending.iter().enumerate() {
        let mut c = Cursor::new(operands, *ln);
        let mut kind = parse_inst_kind(op, &mut c, names, &f, &check)?;
        // `iconst.i32 4294967295` is read as the canonical `-1`.
        if let (InstKind::Iconst(v), Some(r)) = (&mut kind, f.insts[k].result) {
            *v = f.values[r.index()].ty.canonical_int(*v);
        }
        c.ws();
        if matches!(kind, InstKind::Load { .. } | InstKind::Store { .. }) && c.eat("!tbaa") {
            f.typed_accesses.insert(Inst(k as u32));
        }
        c.end()?;
        f.insts[k].kind = kind;
    }
    for (b, ln, l) in terms {
        let mut c = Cursor::new(l, ln);
        let t = parse_terminator(&mut c, &check)?;
        c.end()?;
        f.blocks[b.index()].term = Some(t);
    }
    let _ = module;
    Ok(f)
}

fn parse_inst_kind(op: &str, c: &mut Cursor<'_>, names: &Names<'_>, f: &Function, check: &dyn Fn(Value, usize) -> PResult<Value>) -> PResult<InstKind> {
    let ln = c.line;
    let mut val = |c: &mut Cursor<'_>| -> PResult<Value> {
        let v = c.value()?;
        check(v, ln)
    };
    let int_op = |name: &str| -> Option<IntBinOp> {
        Some(match name {
            "add" => IntBinOp::Add,
            "sub" => IntBinOp::Sub,
            "mul" => IntBinOp::Mul,
            "sdiv" => IntBinOp::Sdiv,
            "udiv" => IntBinOp::Udiv,
            "srem" => IntBinOp::Srem,
            "urem" => IntBinOp::Urem,
            "and" => IntBinOp::And,
            "or" => IntBinOp::Or,
            "xor" => IntBinOp::Xor,
            "shl" => IntBinOp::Shl,
            "sshr" => IntBinOp::Sshr,
            "ushr" => IntBinOp::Ushr,
            "rotl" => IntBinOp::Rotl,
            "rotr" => IntBinOp::Rotr,
            "umulhi" => IntBinOp::Umulhi,
            "usub_sat" => IntBinOp::UsubSat,
            _ => return None,
        })
    };
    let float_op = |name: &str| -> Option<FloatBinOp> {
        Some(match name {
            "fadd" => FloatBinOp::Fadd,
            "fsub" => FloatBinOp::Fsub,
            "fmul" => FloatBinOp::Fmul,
            "fdiv" => FloatBinOp::Fdiv,
            _ => return None,
        })
    };
    let atomic_order = |c: &mut Cursor<'_>| -> PResult<crate::AtomicOrder> {
        let w = c.word()?;
        match crate::AtomicOrder::from_name(w) {
            Some(o) => Ok(o),
            None => c.fail(format!("unknown memory order '{w}'")),
        }
    };
    let cast_op = |name: &str| -> Option<CastOp> {
        Some(match name {
            "sext" => CastOp::Sext,
            "zext" => CastOp::Zext,
            "trunc" => CastOp::Trunc,
            "sitofp" => CastOp::Sitofp,
            "uitofp" => CastOp::Uitofp,
            "fptosi" => CastOp::Fptosi,
            "fptoui" => CastOp::Fptoui,
            "fpromote" => CastOp::Fpromote,
            "fdemote" => CastOp::Fdemote,
            "inttoptr" => CastOp::IntToPtr,
            "ptrtoint" => CastOp::PtrToInt,
            _ => return None,
        })
    };
    let mem = |c: &mut Cursor<'_>, val: &mut dyn FnMut(&mut Cursor<'_>) -> PResult<Value>| -> PResult<(Value, i32)> {
        let p = val(c)?;
        let off = if c.rest().starts_with(['+', '-']) { c.int()? } else { 0 };
        let off = i32::try_from(off).or_else(|_| c.fail("offset out of i32 range"))?;
        Ok((p, off))
    };
    let args = |c: &mut Cursor<'_>, val: &mut dyn FnMut(&mut Cursor<'_>) -> PResult<Value>| -> PResult<Vec<Value>> {
        c.expect("(")?;
        let mut v = Vec::new();
        if !c.eat(")") {
            loop {
                v.push(val(c)?);
                if c.eat(")") {
                    break;
                }
                c.expect(",")?;
            }
        }
        Ok(v)
    };
    if let Some(o) = int_op(op) {
        let lhs = val(c)?;
        c.expect(",")?;
        let rhs = val(c)?;
        return Ok(InstKind::IntBinary { op: o, lhs, rhs });
    }
    if let Some(o) = float_op(op) {
        let lhs = val(c)?;
        c.expect(",")?;
        let rhs = val(c)?;
        return Ok(InstKind::FloatBinary { op: o, lhs, rhs });
    }
    if let Some(o) = cast_op(op) {
        return Ok(InstKind::Cast { op: o, arg: val(c)? });
    }
    let unary_op = match op {
        "clz" => Some(crate::IntUnOp::Clz),
        "ctz" => Some(crate::IntUnOp::Ctz),
        "popcnt" => Some(crate::IntUnOp::Popcnt),
        "bswap" => Some(crate::IntUnOp::Bswap),
        _ => None,
    };
    if let Some(o) = unary_op {
        return Ok(InstKind::IntUnary { op: o, arg: val(c)? });
    }
    Ok(match op {
        "frame_addr" => InstKind::FrameAddr,
        "return_addr" => InstKind::ReturnAddr,
        "alloca" => {
            let size = val(c)?;
            c.expect(",")?;
            let align = c.int()?;
            let Ok(align) = u32::try_from(align) else { return c.fail("alloca alignment out of range") };
            InstKind::Alloca { size, align }
        }
        "iconst" => InstKind::Iconst(c.int()?),
        "fconst" if c.rest().trim_start().starts_with("x87:") => InstKind::F80const(c.x87()?),
        "fconst" => InstKind::Fconst(c.float()?),
        "ineg" => InstKind::Ineg(val(c)?),
        "bnot" => InstKind::Bnot(val(c)?),
        "fneg" => InstKind::Fneg(val(c)?),
        "fsqrt" => InstKind::Fsqrt(val(c)?),
        "icmp" => {
            let cc = match c.word()? {
                "eq" => IntCC::Eq,
                "ne" => IntCC::Ne,
                "slt" => IntCC::Slt,
                "sle" => IntCC::Sle,
                "sgt" => IntCC::Sgt,
                "sge" => IntCC::Sge,
                "ult" => IntCC::Ult,
                "ule" => IntCC::Ule,
                "ugt" => IntCC::Ugt,
                "uge" => IntCC::Uge,
                w => return c.fail(format!("unknown icmp condition '{w}'")),
            };
            let lhs = val(c)?;
            c.expect(",")?;
            InstKind::Icmp { cc, lhs, rhs: val(c)? }
        }
        "fcmp" => {
            let cc = match c.word()? {
                "eq" => FloatCC::Eq,
                "ne" => FloatCC::Ne,
                "lt" => FloatCC::Lt,
                "le" => FloatCC::Le,
                "gt" => FloatCC::Gt,
                "ge" => FloatCC::Ge,
                w => return c.fail(format!("unknown fcmp condition '{w}'")),
            };
            let lhs = val(c)?;
            c.expect(",")?;
            InstKind::Fcmp { cc, lhs, rhs: val(c)? }
        }
        "select" => {
            let cond = val(c)?;
            c.expect(",")?;
            let then = val(c)?;
            c.expect(",")?;
            InstKind::Select { cond, then, els: val(c)? }
        }
        "ptr_add" => {
            let ptr = val(c)?;
            c.expect(",")?;
            InstKind::PtrAdd { ptr, offset: val(c)? }
        }
        "load" => {
            let volatile = c.eat("volatile");
            let (ptr, offset) = mem(c, &mut val)?;
            InstKind::Load { ptr, offset, volatile }
        }
        "store" => {
            let volatile = c.eat("volatile");
            let value = val(c)?;
            c.expect(",")?;
            let (ptr, offset) = mem(c, &mut val)?;
            InstKind::Store { value, ptr, offset, volatile }
        }
        "stack_addr" => {
            let n = c.numbered("ss")?;
            if n as usize >= f.stack_slots.len() {
                return c.fail(format!("unknown stack slot ss{n}"));
            }
            InstKind::StackAddr(StackSlot(n))
        }
        "global_addr" => {
            let n = c.sym()?;
            InstKind::GlobalAddr(*names.globals.get(n).ok_or_else(|| ParseError { line: ln, message: format!("unknown global '@{n}'") })?)
        }
        "func_addr" => {
            let n = c.sym()?;
            InstKind::FuncAddr(*names.funcs.get(n).ok_or_else(|| ParseError { line: ln, message: format!("unknown function '@{n}'") })?)
        }
        "call" => {
            let n = c.sym()?;
            let callee = *names.funcs.get(n).ok_or_else(|| ParseError { line: ln, message: format!("unknown function '@{n}'") })?;
            InstKind::Call { callee, args: args(c, &mut val)? }
        }
        "call_indirect" => {
            let n = c.numbered("sig")?;
            if n as usize >= f.signatures.len() {
                return c.fail(format!("unknown signature sig{n}"));
            }
            c.expect(",")?;
            let callee = val(c)?;
            InstKind::CallIndirect { sig: SigRef(n), callee, args: args(c, &mut val)? }
        }
        "memcpy" => {
            let dst = val(c)?;
            c.expect(",")?;
            let src = val(c)?;
            c.expect(",")?;
            InstKind::Memcpy { dst, src, size: c.uint()? }
        }
        "memset" => {
            let dst = val(c)?;
            c.expect(",")?;
            let byte = u8::try_from(c.uint()?).or_else(|_| c.fail("memset byte out of range"))?;
            c.expect(",")?;
            InstKind::Memset { dst, byte, size: c.uint()? }
        }
        "va_start" => InstKind::VaStart { ap: val(c)? },
        "atomic_load" => {
            let order = atomic_order(c)?;
            InstKind::AtomicLoad { order, ptr: val(c)? }
        }
        "atomic_store" => {
            let order = atomic_order(c)?;
            let value = val(c)?;
            c.expect(",")?;
            InstKind::AtomicStore { order, value, ptr: val(c)? }
        }
        "atomic_rmw" => {
            let w = c.word()?;
            let Some(op) = crate::AtomicRmwOp::from_name(w) else { return c.fail(format!("unknown atomic_rmw operation '{w}'")) };
            let order = atomic_order(c)?;
            let ptr = val(c)?;
            c.expect(",")?;
            InstKind::AtomicRmw { op, order, ptr, value: val(c)? }
        }
        "atomic_cas" => {
            let order = atomic_order(c)?;
            let failure = atomic_order(c)?;
            let ptr = val(c)?;
            c.expect(",")?;
            let expected = val(c)?;
            c.expect(",")?;
            InstKind::AtomicCas { order, failure, ptr, expected, desired: val(c)? }
        }
        "fence" => InstKind::Fence { order: atomic_order(c)?, signal_only: false },
        // (Not `signal_fence`: a line starting with `sig` declares a signature.)
        "compiler_fence" => InstKind::Fence { order: atomic_order(c)?, signal_only: true },
        "result2" => InstKind::Result2(val(c)?),
        "splat" => InstKind::Splat(val(c)?),
        "reduce" => {
            let w = c.word()?;
            let Some(op) = int_op(w) else { return c.fail(format!("unknown reduction '{w}'")) };
            InstKind::Reduce { op, arg: val(c)? }
        }
        "widen" => {
            let w = c.word()?;
            let Some(op) = cast_op(w) else { return c.fail(format!("unknown conversion '{w}'")) };
            let high = match c.word()? {
                "lo" => false,
                "hi" => true,
                h => return c.fail(format!("expected 'lo' or 'hi', found '{h}'")),
            };
            InstKind::Widen { op, arg: val(c)?, high }
        }
        "narrow" => {
            let w = c.word()?;
            let Some(op) = cast_op(w) else { return c.fail(format!("unknown conversion '{w}'")) };
            let lo = val(c)?;
            c.expect(",")?;
            InstKind::Narrow { op, lo, hi: val(c)? }
        }
        // `asm basic? "template" [operands] (args) clobber(gpr M, xmm M,
        // memory?, cc?) labels N` (G11; see the printer).
        "asm" => {
            let basic = c.eat("basic");
            let template = c.string()?;
            c.expect("[")?;
            let mut operands = Vec::new();
            let mut nargs = 0u32;
            if !c.eat("]") {
                loop {
                    let output = match c.word()? {
                        "in" => false,
                        "out" => true,
                        w => return c.fail(format!("expected 'in' or 'out', found '{w}'")),
                    };
                    let early_clobber = c.eat("&");
                    let kw = c.word()?;
                    let kind = match kw {
                        "mem" => crate::AsmOperandKind::Mem,
                        "gpr" | "xmm" => {
                            c.expect(":")?;
                            let w = c.word()?;
                            let mask = w.strip_prefix("0x").and_then(|h| u16::from_str_radix(h, 16).ok());
                            let Some(mask) = mask else { return c.fail(format!("invalid register mask '{w}'")) };
                            if kw == "gpr" { crate::AsmOperandKind::Gpr(mask) } else { crate::AsmOperandKind::Xmm(mask) }
                        }
                        "imm" => {
                            c.expect(":")?;
                            crate::AsmOperandKind::Imm(c.int()?)
                        }
                        "flag" | "tied" => {
                            c.expect(":")?;
                            let n = u32::try_from(c.uint()?).or_else(|_| c.fail("operand number out of range"))?;
                            if kw == "flag" { crate::AsmOperandKind::Flag(u8::try_from(n).or_else(|_| c.fail("condition out of range"))?) } else { crate::AsmOperandKind::Tied(n) }
                        }
                        w => return c.fail(format!("unknown asm operand kind '{w}'")),
                    };
                    let size = u32::try_from(c.uint()?).or_else(|_| c.fail("operand size out of range"))?;
                    let arg = if c.eat("noarg") {
                        None
                    } else {
                        nargs += 1;
                        Some(nargs - 1)
                    };
                    operands.push(crate::AsmOperand { kind, output, early_clobber, size, arg });
                    if c.eat("]") {
                        break;
                    }
                    c.expect(",")?;
                }
            }
            let a = args(c, &mut val)?;
            if a.len() != nargs as usize {
                return c.fail(format!("asm has {} operand values, its operands want {nargs}", a.len()));
            }
            c.keyword("clobber")?;
            c.expect("(")?;
            let mut clobbers = crate::AsmClobbers::default();
            for (k, mask) in [("gpr", &mut clobbers.gpr), ("xmm", &mut clobbers.xmm)] {
                c.keyword(k)?;
                let w = c.word()?;
                let Some(m) = w.strip_prefix("0x").and_then(|h| u16::from_str_radix(h, 16).ok()) else { return c.fail(format!("invalid register mask '{w}'")) };
                *mask = m;
                if k == "gpr" {
                    c.expect(",")?;
                }
            }
            while c.eat(",") {
                match c.word()? {
                    "memory" => clobbers.memory = true,
                    "cc" => clobbers.cc = true,
                    w => return c.fail(format!("unknown clobber '{w}'")),
                }
            }
            c.expect(")")?;
            c.keyword("labels")?;
            let labels = u32::try_from(c.uint()?).or_else(|_| c.fail("label count out of range"))?;
            InstKind::Asm(Box::new(crate::AsmData { template, basic, operands, args: a, clobbers, labels }))
        }
        other => return c.fail(format!("unknown instruction '{other}'")),
    })
}

fn parse_terminator(c: &mut Cursor<'_>, check: &dyn Fn(Value, usize) -> PResult<Value>) -> PResult<Terminator> {
    let ln = c.line;
    let val = |c: &mut Cursor<'_>| -> PResult<Value> {
        let v = c.value()?;
        check(v, ln)
    };
    let target = |c: &mut Cursor<'_>| -> PResult<(Block, Vec<Value>)> {
        let b = c.block()?;
        let mut args = Vec::new();
        if c.rest().starts_with('(') {
            c.expect("(")?;
            if !c.eat(")") {
                loop {
                    args.push(val(c)?);
                    if c.eat(")") {
                        break;
                    }
                    c.expect(",")?;
                }
            }
        }
        Ok((b, args))
    };
    let kw = c.word()?;
    Ok(match kw {
        "ret" => {
            if c.at_end() {
                Terminator::Ret(None)
            } else {
                let a = val(c)?;
                if c.eat(",") {
                    Terminator::Ret2(a, val(c)?)
                } else {
                    Terminator::Ret(Some(a))
                }
            }
        }
        "unreachable" => Terminator::Unreachable,
        "trap" => Terminator::Trap,
        "br" => {
            let (target, args) = target(c)?;
            Terminator::Br { target, args }
        }
        "condbr" => {
            let cond = val(c)?;
            c.expect(",")?;
            let (then, then_args) = target(c)?;
            c.expect(",")?;
            let (els, els_args) = target(c)?;
            Terminator::CondBr { cond, then, then_args, els, els_args }
        }
        "switch" => {
            let value = val(c)?;
            c.expect(",")?;
            c.keyword("default")?;
            let default = c.block()?;
            c.expect("[")?;
            let mut cases = Vec::new();
            if !c.eat("]") {
                loop {
                    let k = c.int()?;
                    c.expect(":")?;
                    let b = c.block()?;
                    cases.push((k, b));
                    if c.eat("]") {
                        break;
                    }
                    c.expect(",")?;
                }
            }
            Terminator::Switch { value, default, cases }
        }
        other => return c.fail(format!("unknown terminator '{other}'")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::printer::print_module;

    const SAMPLE: &str = r#"module "t.c"
global local @.str.0 size 3 align 1 const = [68 69 00]  ; g0
global export @counter size 4 align 4 = zero  ; g1
global import @stdout size 8 align 8  ; g2
global export @table size 16 align 8 = [00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00] reloc +0 -> @.str.0+1 reloc +8 -> @f  ; g3

func export @f(i32, i8 sext) -> i32 {
  ss0 = stack_slot size 4 align 4 name "x"
  sig0 = (ptr, ...) -> i32
bb0(v0: i32, v1: i8):
  v2 = stack_addr.ptr ss0
  store volatile v0, v2
  v3 = load.i32 v2+0
  br bb2(v3)
bb2(v4: i32):
  v5 = iconst.i32 -7
  v6 = add.i32 v4, v9
  v7 = icmp.i1 slt v6, v5
  condbr v7, bb1, bb3(v6)
bb1:
  v8 = fconst.f64 1.5
  v9 = iconst.i32 1
  v10 = global_addr.ptr @.str.0
  v11 = call_indirect.i32 sig0, v12(v10)
  v12 = func_addr.ptr @puts
  switch v9, default bb3(v9) [1: bb2(v9)]
bb3(v13: i32):
  ret v13
}

func import @puts(ptr) -> i32;
"#;

    #[test]
    fn va_start_round_trips() {
        let text = "module \"t\"\nfunc export @f(i32, ...) -> i32 {\n  ss0 = stack_slot size 24 align 8\nbb0(v0: i32):\n  v1 = stack_addr.ptr ss0\n  va_start v1\n  v2 = load.i32 v1+0\n  ret v2\n}\n";
        let m = parse_module(text).unwrap();
        assert!(matches!(m.functions[0].insts[1].kind, crate::InstKind::VaStart { .. }));
        assert!(m.functions[0].uses_va_start());
        let printed = crate::printer::print_module(&m);
        assert!(printed.contains("va_start v1"), "{printed}");
        assert_eq!(crate::printer::print_module(&parse_module(&printed).unwrap()), printed);
    }

    /// G11: inline `asm` and its clobbers (each one read back as written).
    #[test]
    fn asm_round_trips() {
        let text = "module \"t\"\nfunc export @f(i32) -> i32 {\n  ss0 = stack_slot size 4 align 4\nbb0(v0: i32):\n  v1 = stack_addr.ptr ss0\n  asm \"addl %1, %0\" [out gpr:0xffcf 4, in gpr:0xffcf 4] (v1, v0) clobber(gpr 0x0000, xmm 0x0000, cc) labels 0\n  asm basic \"nop\" [] () clobber(gpr 0x0008, xmm 0x0002, memory) labels 0\n  v2 = load.i32 v1+0\n  ret v2\n}\n";
        let m = parse_module(text).unwrap_or_else(|e| panic!("{e}"));
        let asms: Vec<&crate::AsmData> = m.functions[0].insts.iter().filter_map(|i| if let crate::InstKind::Asm(a) = &i.kind { Some(&**a) } else { None }).collect();
        assert_eq!(asms.len(), 2);
        let c = (asms[0].clobbers.gpr, asms[0].clobbers.xmm, asms[0].clobbers.memory, asms[0].clobbers.cc);
        assert_eq!(c, (0, 0, false, true));
        let c = (asms[1].clobbers.gpr, asms[1].clobbers.xmm, asms[1].clobbers.memory, asms[1].clobbers.cc);
        assert_eq!(c, (0x0008, 0x0002, true, false));
        assert!(asms[1].basic && !asms[0].basic && asms[0].operands.len() == 2);
        let printed = crate::printer::print_module(&m);
        assert!(printed.contains("clobber(gpr 0x0000, xmm 0x0000, cc) labels 0"), "{printed}");
        assert!(printed.contains("asm basic \"nop\" [] () clobber(gpr 0x0008, xmm 0x0002, memory) labels 0"), "{printed}");
        assert_eq!(crate::printer::print_module(&parse_module(&printed).unwrap()), printed);
    }

    /// `f80` (C `long double`) appears in the signatures of declared
    /// functions (`strtold`, `sinl`, … in glibc headers) and round-trips.
    #[test]
    fn f80_signatures_round_trip() {
        let text = "module \"t\"\nfunc import @sinl(f80) -> f80;\nfunc import @strtold(ptr, ptr) -> f80;\n";
        let m = parse_module(text).unwrap();
        assert_eq!(m.functions[0].sig.params, vec![Type::F80]);
        assert_eq!(m.functions[1].sig.ret, Some(Type::F80));
        assert!(m.functions[0].uses_f80() && m.functions[1].uses_f80());
        assert_eq!((Type::F80.bits(), Type::F80.bytes()), (80, 16));
        assert!(Type::F80.is_float() && Type::F80.vector_of().is_none());
        let printed = crate::printer::print_module(&m);
        assert!(printed.contains("func import @sinl(f80) -> f80;"), "{printed}");
        assert_eq!(crate::printer::print_module(&parse_module(&printed).unwrap()), printed);
    }

    /// A by-value argument's alignment (step L6): 8 is the default and is
    /// not printed; 16 (an aggregate with a `long double`) is.
    #[test]
    fn byval_alignment_round_trips() {
        let text = "module \"t\"\n\nfunc import @g(ptr byval(40), ptr byval(32, 16), i64) -> f80;\n";
        let m = parse_module(text).unwrap();
        assert_eq!(m.functions[0].sig.param_ext[0], crate::ArgExt::ByVal { size: 40, align: 8 });
        assert_eq!(m.functions[0].sig.param_ext[1], crate::ArgExt::ByVal { size: 32, align: 16 });
        assert_eq!(crate::printer::print_module(&m), text);
    }

    /// Symbol attributes, aliases, constructors and destructors (GNU
    /// `weak`, `visibility`, `used`, `section`, `alias`, `constructor`,
    /// `destructor`; docs/COMPAT_AUDIT.md §22) round-trip exactly.
    #[test]
    fn symbol_attributes_round_trip() {
        let text = "module \"t\"\nglobal export weak hidden section \"my \\\"data\\\"\" @g size 4 align 4 = zero  ; g0\nglobal import weak @w size 4 align 4  ; g1\nalias export weak protected @ga = @g\nalias local @fa = @f\nctor 101 @f\nctor 65535 @f\ndtor 200 @f\n\nfunc local used section \".mytext\" @f() {\nbb0:\n  ret\n}\n\nfunc import weak internal @h();\n\nfunc import noreturn noinline const @n();\n\nfunc import alwaysinline pure @q();\n";
        let m = parse_module(text).unwrap();
        // G5 (§24).
        assert!(m.functions[2].sym.noreturn && m.functions[2].sym.inline == crate::InlineHint::Never && m.functions[2].sym.effect == crate::CallEffect::None);
        assert!(m.functions[3].sym.inline == crate::InlineHint::Always && m.functions[3].sym.effect == crate::CallEffect::ReadOnly);
        assert_eq!(m.globals[0].sym, crate::SymAttrs { weak: true, visibility: crate::Visibility::Hidden, section: Some("my \"data\"".into()), ..Default::default() });
        assert_eq!(m.aliases.len(), 2);
        assert_eq!((m.ctors.len(), m.dtors[0].0), (2, 200));
        let printed = crate::printer::print_module(&m);
        assert_eq!(printed, text, "{printed}");
        assert!(parse_module("module \"t\"\nalias export @a = @nothing\n").is_err());
        assert!(parse_module("module \"t\"\nglobal export @g size 4 align 4 = zero\nctor 1 @g\n").is_err());
    }

    /// `f80` values: constants (`x87:` bit patterns), arithmetic,
    /// comparison, conversions, memory, select round-trip exactly.
    #[test]
    fn f80_instructions_round_trip() {
        let text = "module \"t\"\n\nfunc export @f(f80, f64, ptr) -> f80 {\nbb0(v0: f80, v1: f64, v2: ptr):\n  v3 = fconst.f80 x87:3ffd:aaaaaaaaaaaaaaab\n  v4 = fmul.f80 v0, v3\n  v5 = fpromote.f80 v1\n  v6 = fcmp.i1 lt v4, v5\n  v7 = select.f80 v6, v4, v5\n  v8 = fdemote.f32 v7\n  v9 = fptoui.i64 v7\n  v10 = uitofp.f80 v9\n  store v10, v2+16\n  v11 = load.f80 v2\n  v12 = fneg.f80 v11\n  ret v12\n}\n";
        let m = parse_module(text).unwrap();
        assert_eq!(m.functions[0].insts[0].kind, crate::InstKind::F80const(crate::F80::from_bits(0x3ffd_aaaa_aaaa_aaaa_aaab)));
        let printed = crate::printer::print_module(&m);
        assert_eq!(printed, text, "{printed}");
        for bad in ["x87:3fff:8", "x87:3fff8000000000000000", "x87:3fff:800000000000000g", "x87:"] {
            let e = parse_module(&format!("func export @f() -> f80 {{\nbb0:\n  v0 = fconst.f80 {bad}\n  ret v0\n}}\n")).unwrap_err();
            assert!(e.message.contains("f80 constant") || e.message.contains("unexpected"), "{bad}: {e}");
        }
    }

    /// The G7 instructions (bit operations, frame and return address,
    /// `alloca`) and the `trap` terminator round-trip exactly.
    #[test]
    fn builtin_instructions_round_trip() {
        let text = "module \"t\"\n\nfunc export @f(i32, i64, i16, i64) -> ptr {\nbb0(v0: i32, v1: i64, v2: i16, v3: i64):\n  v4 = clz.i32 v0\n  v5 = ctz.i64 v1\n  v6 = popcnt.i16 v2\n  v7 = bswap.i64 v1\n  v8 = frame_addr.ptr\n  v9 = return_addr.ptr\n  v10 = alloca.ptr v3, 16\n  v11 = icmp.i1 eq v4, v0\n  condbr v11, bb1, bb2\nbb1:\n  trap\nbb2:\n  ret v10\n}\n";
        let m = parse_module(text).unwrap();
        let f = &m.functions[0];
        assert!(matches!(f.insts[0].kind, crate::InstKind::IntUnary { op: crate::IntUnOp::Clz, .. }));
        assert!(matches!(f.insts[4].kind, crate::InstKind::FrameAddr));
        assert!(matches!(f.insts[6].kind, crate::InstKind::Alloca { align: 16, .. }));
        assert!(matches!(f.terminator(f.layout[1]), Some(crate::Terminator::Trap)));
        // Pure except `alloca`; `trap` has no successors.
        assert!(f.insts[0].kind.is_pure() && f.insts[4].kind.is_pure() && !f.insts[6].kind.is_pure());
        assert_eq!(f.terminator(f.layout[1]).unwrap().successor_count(), 0);
        assert_eq!(crate::printer::print_module(&m), text);
        assert!(parse_module("func export @f(i32) -> i32 {\nbb0(v0: i32):\n  v1 = clz v0\n  ret v1\n}\n").is_err(), "a type suffix is required");
    }

    /// The G9 atomic instructions and fences round-trip exactly.
    #[test]
    fn atomic_instructions_round_trip() {
        let text = "module \"t\"\n\nfunc export @f(ptr, i32, i64) -> i64 {\nbb0(v0: ptr, v1: i32, v2: i64):\n  v3 = atomic_load.i32 acquire v0\n  atomic_store seq_cst v1, v0\n  atomic_store release v3, v0\n  v4 = atomic_rmw.i64 nand relaxed v0, v2\n  v5 = atomic_rmw.i32 xchg acq_rel v0, v1\n  v6 = atomic_cas.i64 seq_cst acquire v0, v2, v4\n  fence seq_cst\n  fence acquire\n  compiler_fence seq_cst\n  ret v6\n}\n";
        let m = parse_module(text).unwrap();
        let f = &m.functions[0];
        assert!(matches!(f.insts[0].kind, crate::InstKind::AtomicLoad { order: crate::AtomicOrder::Acquire, .. }));
        assert!(matches!(f.insts[3].kind, crate::InstKind::AtomicRmw { op: crate::AtomicRmwOp::Nand, .. }));
        assert!(matches!(f.insts[8].kind, crate::InstKind::Fence { signal_only: true, .. }));
        assert!(f.insts.iter().all(|i| !i.kind.is_pure() && i.kind.is_atomic()));
        assert_eq!(crate::printer::print_module(&m), text);
        assert!(parse_module("func export @f(ptr) {\nbb0(v0: ptr):\n  fence sometimes\n  ret\n}\n").is_err());
        assert_eq!(crate::AtomicRmwOp::Nand.apply(0b1100, 0b1010), !0b1000u64);
    }
    /// G10: `thread_local` globals (after the alignment, before `const`)
    /// round-trip exactly; `global_addr` of one is the current thread's
    /// instance (the instruction is the same).
    #[test]
    fn thread_local_globals_round_trip() {
        let text = "module \"t\"\nglobal export @t size 4 align 4 thread_local = [01 00 00 00]  ; g0\nglobal local @z size 8 align 8 thread_local = zero  ; g1\nglobal export @c size 4 align 4 thread_local const = [02 00 00 00]  ; g2\nglobal import weak @e size 4 align 4 thread_local  ; g3\nglobal export @p size 8 align 8 thread_local = [00 00 00 00 00 00 00 00] reloc +0 -> @plain  ; g4\nglobal export @plain size 4 align 4 = zero  ; g5\n\nfunc export @f() -> ptr {\nbb0:\n  v0 = global_addr.ptr @t\n  ret v0\n}\n";
        let m = parse_module(text).unwrap();
        let tl: Vec<bool> = m.globals.iter().map(|g| g.thread_local).collect();
        assert_eq!(tl, [true, true, true, true, true, false]);
        assert!(m.globals[2].is_const && !m.globals[0].is_const);
        assert_eq!(crate::printer::print_module(&m), text);
        // The order is fixed: `thread_local` before `const`.
        assert!(parse_module("module \"t\"\nglobal export @c size 4 align 4 const thread_local = zero\n").is_err());
    }

    #[test]
    fn rejects_bad_input_with_line_numbers() {
        let e = parse_module("module \"m\"\nfunc export @f() -> i32 {\nbb0:\n  v0 = frob.i32 1\n  ret v0\n}\n").unwrap_err();
        assert_eq!(e.line, 4);
        assert!(e.message.contains("unknown instruction 'frob'"), "{e}");
        let e = parse_module("func export @f() {\nbb0:\n  ret v3\n}\n").unwrap_err();
        assert!(e.message.contains("undefined value v3"), "{e}");
        let e = parse_module("func export @f() {\nbb0:\n  v1 = iconst 1\n  ret\n}\n").unwrap_err();
        assert!(e.message.contains("type suffix"), "{e}");
        let e = parse_module("func export @f() {\nbb0:\n  v1 = iconst.i32 1\n").unwrap_err();
        assert!(e.message.contains("unterminated"), "{e}");
    }

    #[test]
    fn sample_parses_with_forward_references() {
        // The sample is deliberately not valid SSA (switch with args, use
        // before def) — the parser only checks syntax and names.
        let sample = SAMPLE.replace("switch v9, default bb3(v9) [1: bb2(v9)]", "switch v9, default bb3 [1: bb2]");
        let e = parse_module(&sample);
        // bb3 / bb2 have parameters but switch passes none: still parses.
        let m = e.unwrap();
        assert_eq!(m.functions.len(), 2);
        assert_eq!(m.globals.len(), 4);
        let f = &m.functions[0];
        assert_eq!(f.layout.len(), 4);
        assert_eq!(f.slot_names[0].as_deref(), Some("x"));
        assert_eq!(f.sig.param_ext, vec![ArgExt::None, ArgExt::Sext]);
        assert!(matches!(m.globals[0].init, Some(GlobalInit::Bytes { .. })));
        assert!(m.globals[2].init.is_none());
    }

    #[test]
    fn round_trip_is_exact() {
        let sample = SAMPLE.replace("switch v9, default bb3(v9) [1: bb2(v9)]", "switch v9, default bb3 [1: bb2]").replace("v3 = load.i32 v2+0", "v3 = load.i32 v2");
        let m = parse_module(&sample).unwrap();
        let printed = print_module(&m);
        let m2 = parse_module(&printed).unwrap();
        assert_eq!(printed, print_module(&m2));
        // Spot-check exact preservation of numbering and syntax.
        assert!(printed.contains("  v6 = add.i32 v4, v9\n"), "{printed}");
        assert!(printed.contains("store volatile v0, v2\n"), "{printed}");
        assert!(printed.contains("reloc +0 -> @.str.0+1 reloc +8 -> @f"), "{printed}");
        assert!(printed.contains("func export @f(i32, i8 sext) -> i32 {"), "{printed}");
    }
}

//! Token-based C preprocessor.
//!
//! The preprocessor consumes the token stream of the main file (and of every
//! included file) and produces a flat token vector with directives executed
//! and macros expanded. Expansion follows the GCC "context stack" model: a
//! macro's replacement list is pushed as a context that disables that macro
//! until the context is exhausted; identifiers that name a disabled macro are
//! permanently marked non-expandable ("painted blue"), as C11 6.10.3.4 requires.

mod expr;

use frc_diagnostics::{Diagnostic, Diagnostics, FileId, SourceMap, Span};
use frc_lexer::{attributes, Keyword, Lexer, Punct, Token, TokenKind};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Configuration for a preprocessing run.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `-I` directories, searched for both `"..."` and `<...>` includes.
    pub include_dirs: Vec<PathBuf>,
    /// System include directories (the bundled FRC headers), searched last.
    pub system_include_dirs: Vec<PathBuf>,
    /// `-D NAME[=VALUE]` definitions, applied in order.
    pub defines: Vec<(String, String)>,
    /// `-U NAME`, applied after `defines`.
    pub undefines: Vec<String>,
    /// Maximum include nesting depth.
    pub max_include_depth: usize,
}

impl Options {
    pub fn new() -> Self {
        Self { max_include_depth: 200, ..Default::default() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Builtin {
    File,
    Line,
    Counter,
    Date,
    Time,
    /// `__has_include`, `__has_include_next`: operators of `#if` (handled
    /// in `eval_condition`); defined, so that `#ifdef __has_include` holds.
    HasInclude,
    /// `__has_builtin(name)`, `__has_attribute(name)`: likewise.
    HasFeature,
}

#[derive(Debug)]
struct Macro {
    /// `None` for object-like macros.
    params: Option<Vec<String>>,
    variadic: bool,
    body: Vec<Token>,
    def_span: Span,
    builtin: Option<Builtin>,
}

/// Token plus the "painted blue" flag.
#[derive(Debug, Clone, Copy)]
struct PTok {
    tok: Token,
    no_expand: bool,
}

#[derive(Debug)]
struct Context {
    toks: Vec<PTok>,
    idx: usize,
    /// Macro whose expansion this context is (disabled while active).
    macro_name: Option<Rc<str>>,
    /// Argument pre-expansion barrier: reading never crosses it.
    barrier: bool,
}

#[derive(Debug)]
struct Cond {
    /// Whether the enclosing region is active.
    parent_active: bool,
    /// Whether a branch of this conditional has already been taken.
    taken: bool,
    /// Whether tokens are currently emitted.
    active: bool,
    seen_else: bool,
    span: Span,
}

/// Where a file on the file stack was found. Decides where `#include_next`
/// in that file starts searching (GCC semantics).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// The main file (or a `-D` definition): `#include_next` there is an
    /// `#include`, with a warning.
    Primary,
    /// Named by an absolute path: `#include_next` works like `#include`.
    Absolute,
    /// Found in the directory of the including file (a quoted include):
    /// `#include_next` searches the whole search path.
    Includer,
    /// Found in entry `n` of the search path: `#include_next` resumes at
    /// entry `n + 1`.
    SearchPath(usize),
}

#[derive(Debug)]
struct FileState {
    file: FileId,
    /// The file's canonical path for an included file (the key of
    /// `#pragma once`), the path as given for the main file.
    path: PathBuf,
    /// The directory a quoted `#include` in this file searches first: the
    /// directory of the path the file was opened by, as spelt (`inc` for
    /// `inc/g.h`), so that a header found there is named as gcc names it
    /// (`inc/h.h`, in `__FILE__`, diagnostics and make dependencies) and
    /// symbolic links are not resolved, as gcc does not resolve them.
    dir: PathBuf,
    /// The search-path entry the file was found in.
    origin: Origin,
    toks: Vec<Token>,
    idx: usize,
    conds: Vec<Cond>,
}

/// What the result of preprocessing a file depended on besides the file
/// itself and the options: the input of dependency tracking (incremental
/// compilation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dependencies {
    /// Every file an `#include` resolved to (or a `__has_include` found),
    /// as the path it was opened with, in the order of the first use;
    /// each path once. The `FileId`
    /// is the content that was used (in the `SourceMap`); `None` when the
    /// file could not be read (the unit has an error then).
    pub files: Vec<(PathBuf, Option<FileId>)>,
    /// Paths an `#include` looked for and did not find (earlier entries of
    /// the search path than the file that was used, or all of them when
    /// nothing was found). If one of them appears later, the same
    /// directive resolves to a different file.
    pub missing: Vec<PathBuf>,
    /// `__DATE__` or `__TIME__` was expanded: the result changes with the
    /// clock.
    pub time_dependent: bool,
    /// A file that was included more than once had different content the
    /// second time: it was modified while the unit was being preprocessed,
    /// so no single content describes what was compiled.
    pub changed_while_reading: bool,
    /// The files `#include` and `#include_next` named (not those only a
    /// `__has_include` found), as the paths they were opened with, in the
    /// order of their first inclusion, each spelling once — a file opened
    /// again under another spelling (`inc/../inc/h.h` after `inc/h.h`) is
    /// listed again unless `#pragma once` skips it, as gcc lists it —; with
    /// whether each is a system header (found in a system directory, or
    /// next to a system header that included it). What `gcc -MD` lists,
    /// and `-MMD` without the system headers.
    pub included: Vec<(PathBuf, bool)>,
}

/// The preprocessor. Create with [`Preprocessor::new`], run with
/// [`Preprocessor::preprocess`].
#[derive(Debug)]
pub struct Preprocessor<'a> {
    sm: &'a mut SourceMap,
    diags: &'a mut Diagnostics,
    opts: &'a Options,
    macros: HashMap<String, Rc<Macro>>,
    contexts: Vec<Context>,
    files: Vec<FileState>,
    /// `-I` directories followed by the system directories, each directory
    /// once (by canonical path, first occurrence kept), so that
    /// `#include_next` never finds the same file again through a duplicate.
    search_path: Vec<PathBuf>,
    /// Which entries of `search_path` are system directories
    /// (`Options::system_include_dirs`; an `-I` directory that is also one
    /// stays one, as with gcc).
    system_dir: Vec<bool>,
    /// Files found in a system directory (or included by such a file from
    /// its own directory): the system headers.
    system_files: HashSet<FileId>,
    once: HashSet<PathBuf>,
    counter: u32,
    /// Expanding the controlling expression of a `#if`/`#elif`: a
    /// `__has_attribute` / `__has_builtin` a macro expands to is kept for
    /// the evaluation (glibc's `__glibc_has_attribute(attr)` expands to
    /// `__has_attribute (attr)`).
    in_if: bool,
    /// Span of the most recent token read from a file (for `__LINE__`).
    last_file_span: Span,
    /// Number of `#include` directives processed.
    pub include_count: usize,
    /// Number of macro expansions performed.
    pub expansion_count: usize,
    deps: Dependencies,
    deps_seen: HashSet<PathBuf>,
    /// The paths in `deps.included`, as text: `inc/./h.h` and `inc/h.h`
    /// are two spellings (equal as `Path`s).
    included_seen: HashSet<OsString>,
    /// Content of every included file, by canonical path (an include
    /// skipped by `#pragma once` still depends on that content).
    included: HashMap<PathBuf, FileId>,
}

const MAX_SYNTH: u32 = u32::MAX;

impl<'a> Preprocessor<'a> {
    pub fn new(sm: &'a mut SourceMap, diags: &'a mut Diagnostics, opts: &'a Options) -> Self {
        let mut search_path: Vec<PathBuf> = Vec::new();
        let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
        let canonical = |dir: &PathBuf| std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone());
        let system_dirs: HashSet<PathBuf> = opts.system_include_dirs.iter().map(canonical).collect();
        let mut system_dir = Vec::new();
        for dir in opts.include_dirs.iter().chain(&opts.system_include_dirs) {
            let c = canonical(dir);
            if !seen_dirs.contains(&c) {
                system_dir.push(system_dirs.contains(&c));
                seen_dirs.insert(c);
                search_path.push(dir.clone());
            }
        }
        let mut pp = Self {
            sm,
            diags,
            opts,
            macros: HashMap::new(),
            contexts: Vec::new(),
            files: Vec::new(),
            search_path,
            system_dir,
            system_files: HashSet::new(),
            once: HashSet::new(),
            counter: 0,
            in_if: false,
            last_file_span: Span::DUMMY,
            include_count: 0,
            expansion_count: 0,
            deps: Dependencies::default(),
            deps_seen: HashSet::new(),
            included_seen: HashSet::new(),
            included: HashMap::new(),
        };
        pp.define_predefined();
        pp
    }

    fn define_predefined(&mut self) {
        let predefined: &[(&str, &str)] = &[
            ("__STDC__", "1"),
            ("__STDC_VERSION__", "201112L"),
            ("__STDC_HOSTED__", "1"),
            // C11 6.10.8.3: the optional features frcc does not implement
            // (VLAs are E0900). Atomics (G9) and complex types (G13,
            // docs/COMPAT_AUDIT.md §38–§39) are implemented, so neither
            // `__STDC_NO_ATOMICS__` nor `__STDC_NO_COMPLEX__` is defined.
            ("__STDC_NO_VLA__", "1"),
            ("__FRC__", "1"),
            ("__FRANKER__", "1"),
            ("__FRC_VERSION__", "\"0.1.0\""),
            // G12 (docs/COMPAT_AUDIT.md §34): gcc 4.2.1, the version clang
            // claims. glibc and the programs built on it take their GNU
            // paths (`__attribute__` instead of an empty macro, asm labels,
            // the transparent `__SOCKADDR_ARG`, `__extension__` statement
            // expressions). Measured over the 1334 glibc headers gcc
            // compiles alone: with 4.2.1 the same 1292 compile as without
            // `__GNUC__` and all their types' layouts equal gcc's (without
            // it 87 headers have a 4-byte `register_t`); 4.3, 7.0 and 15.2
            // break 9, 2 and 52 of them (builtins, `_Float32`, `gnu_inline`,
            // `may_alias`). `__OPTIMIZE__` stays undefined: it selects
            // glibc's `extern inline` and fortify paths (49 more failures).
            ("__GNUC__", "4"),
            ("__GNUC_MINOR__", "2"),
            ("__GNUC_PATCHLEVEL__", "1"),
            ("__GNUC_STDC_INLINE__", "1"),
            ("__x86_64__", "1"),
            ("__x86_64", "1"),
            ("__amd64__", "1"),
            ("__linux__", "1"),
            ("__linux", "1"),
            ("__unix__", "1"),
            ("__unix", "1"),
            ("__gnu_linux__", "1"),
            ("__LP64__", "1"),
            ("_LP64", "1"),
            ("__CHAR_BIT__", "8"),
            ("__SIZEOF_SHORT__", "2"),
            ("__SIZEOF_INT__", "4"),
            ("__SIZEOF_LONG__", "8"),
            ("__SIZEOF_LONG_LONG__", "8"),
            // `__int128` exists (G8); code tests this macro before using it.
            ("__SIZEOF_INT128__", "16"),
            // G11: ELF has no prefix on symbol or register names (gcc
            // defines both empty; glibc builds `asm` labels with the first).
            ("__USER_LABEL_PREFIX__", ""),
            ("__REGISTER_PREFIX__", ""),
            // G9: gcc's memory orders for `__atomic_*`, and what is lock-free
            // (every size up to 8 bytes; 16 needs cmpxchg16b).
            ("__ATOMIC_RELAXED", "0"),
            ("__ATOMIC_CONSUME", "1"),
            ("__ATOMIC_ACQUIRE", "2"),
            ("__ATOMIC_RELEASE", "3"),
            ("__ATOMIC_ACQ_REL", "4"),
            ("__ATOMIC_SEQ_CST", "5"),
            ("__GCC_ATOMIC_BOOL_LOCK_FREE", "2"),
            ("__GCC_ATOMIC_CHAR_LOCK_FREE", "2"),
            ("__GCC_ATOMIC_CHAR16_T_LOCK_FREE", "2"),
            ("__GCC_ATOMIC_CHAR32_T_LOCK_FREE", "2"),
            ("__GCC_ATOMIC_WCHAR_T_LOCK_FREE", "2"),
            ("__GCC_ATOMIC_SHORT_LOCK_FREE", "2"),
            ("__GCC_ATOMIC_INT_LOCK_FREE", "2"),
            ("__GCC_ATOMIC_LONG_LOCK_FREE", "2"),
            ("__GCC_ATOMIC_LLONG_LOCK_FREE", "2"),
            ("__GCC_ATOMIC_POINTER_LOCK_FREE", "2"),
            ("__GCC_ATOMIC_TEST_AND_SET_TRUEVAL", "1"),
            ("__GCC_HAVE_SYNC_COMPARE_AND_SWAP_1", "1"),
            ("__GCC_HAVE_SYNC_COMPARE_AND_SWAP_2", "1"),
            ("__GCC_HAVE_SYNC_COMPARE_AND_SWAP_4", "1"),
            ("__GCC_HAVE_SYNC_COMPARE_AND_SWAP_8", "1"),
            ("__SIZEOF_POINTER__", "8"),
            ("__SIZEOF_FLOAT__", "4"),
            ("__SIZEOF_DOUBLE__", "8"),
            ("__SIZEOF_LONG_DOUBLE__", "16"),
            ("__SIZEOF_SIZE_T__", "8"),
            ("__SIZE_TYPE__", "unsigned long"),
            ("__PTRDIFF_TYPE__", "long"),
            ("__INTPTR_TYPE__", "long"),
            ("__UINTPTR_TYPE__", "unsigned long"),
            ("__INTMAX_TYPE__", "long"),
            ("__UINTMAX_TYPE__", "unsigned long"),
            ("__WCHAR_TYPE__", "int"),
            ("__CHAR16_TYPE__", "unsigned short"),
            ("__CHAR32_TYPE__", "unsigned int"),
            ("__SCHAR_MAX__", "127"),
            ("__SHRT_MAX__", "32767"),
            ("__INT_MAX__", "2147483647"),
            ("__LONG_MAX__", "9223372036854775807L"),
            ("__LONG_LONG_MAX__", "9223372036854775807LL"),
            ("__ORDER_LITTLE_ENDIAN__", "1234"),
            ("__ORDER_BIG_ENDIAN__", "4321"),
            ("__BYTE_ORDER__", "__ORDER_LITTLE_ENDIAN__"),
        ];
        for (name, value) in predefined.iter().chain(FLOAT_MACROS) {
            self.define_from_string(name, value);
        }
        for b in [
            ("__FILE__", Builtin::File),
            ("__LINE__", Builtin::Line),
            ("__COUNTER__", Builtin::Counter),
            ("__DATE__", Builtin::Date),
            ("__TIME__", Builtin::Time),
            ("__has_include", Builtin::HasInclude),
            ("__has_include_next", Builtin::HasInclude),
            ("__has_builtin", Builtin::HasFeature),
            ("__has_attribute", Builtin::HasFeature),
        ] {
            self.macros.insert(
                b.0.to_string(),
                Rc::new(Macro {
                    params: None,
                    variadic: false,
                    body: Vec::new(),
                    def_span: Span::DUMMY,
                    builtin: Some(b.1),
                }),
            );
        }
        let defines = self.opts.defines.clone();
        for (name, value) in &defines {
            self.define_from_string(name, value);
        }
        for name in &self.opts.undefines {
            self.macros.remove(name);
        }
    }

    /// Define a macro from `-D NAME=VALUE` style strings (or predefined).
    fn define_from_string(&mut self, name: &str, value: &str) {
        let text = format!("#define {name} {value}\n");
        let file = self.sm.add_file(format!("<command line: -D{name}>"), text.clone());
        let toks = Lexer::new(file, &text).tokenize(self.diags);
        // toks: Hash, define, NAME, body..., Newline, Eof
        self.files.push(FileState { file, path: PathBuf::new(), dir: PathBuf::new(), origin: Origin::Primary, toks, idx: 0, conds: Vec::new() });
        let hash = self.next_file_token().expect("has tokens");
        debug_assert!(hash.is_punct(Punct::Hash));
        self.handle_directive(hash);
        self.files.pop();
    }

    /// Preprocess the file `main`, whose on-disk path is `path` (used to
    /// resolve quoted includes). Returns the token stream ending with `Eof`.
    pub fn preprocess(self, main: FileId, path: &Path) -> Vec<Token> {
        self.preprocess_with_dependencies(main, path).0
    }

    /// [`preprocess`](Self::preprocess), also returning what the result
    /// depended on (files read by `#include`, files looked for in vain,
    /// the clock).
    pub fn preprocess_with_dependencies(mut self, main: FileId, path: &Path) -> (Vec<Token>, Dependencies) {
        let toks = self.run_main(main, path);
        (toks, self.deps)
    }

    /// Preprocess the file `main` as [`preprocess`](Self::preprocess) does
    /// and return the macros defined at its end, one `#define` line each
    /// (`#define NAME BODY`, `#define NAME(a,b) BODY`; a space after the
    /// name or parameter list also when the body is empty), sorted: the
    /// lines `gcc -dM -E` prints, which gcc writes in the order of its hash
    /// table. The built-in macros
    /// (`__FILE__`, `__LINE__`, `__COUNTER__`, `__DATE__`, `__TIME__`,
    /// `__has_include`, `__has_builtin`, `__has_attribute`) are not listed,
    /// as gcc does not list them.
    pub fn preprocess_macro_definitions(mut self, main: FileId, path: &Path) -> String {
        let _ = self.run_main(main, path);
        let mut lines: Vec<String> = self.macros.iter().filter(|(_, m)| m.builtin.is_none()).map(|(name, m)| self.definition_line(name, m)).collect();
        lines.sort_unstable();
        let mut text = lines.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        text
    }

    fn run_main(&mut self, main: FileId, path: &Path) -> Vec<Token> {
        let src = self.sm.source(main).to_owned();
        let toks = Lexer::new(main, &src).tokenize(self.diags);
        self.files.push(FileState { file: main, path: path.to_path_buf(), dir: spelt_dir(path), origin: Origin::Primary, toks, idx: 0, conds: Vec::new() });
        let mut out: Vec<PTok> = Vec::with_capacity(self.files[0].toks.len());
        self.run(&mut out, 0);
        let eof_span = self.sm.file(main).src.len() as u32;
        let mut toks: Vec<Token> = out.into_iter().map(|p| p.tok).collect();
        toks.push(Token::new(TokenKind::Eof, Span::new(main, eof_span, eof_span), false, true));
        toks
    }

    /// The `#define` line of a macro, as gcc's `-dM` writes it.
    fn definition_line(&self, name: &str, m: &Macro) -> String {
        let mut s = format!("#define {name}");
        if let Some(params) = &m.params {
            s.push('(');
            for (i, p) in params.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                if m.variadic && i + 1 == params.len() {
                    // `...` (`__VA_ARGS__`) or GNU `args...`.
                    if p != "__VA_ARGS__" {
                        s.push_str(p);
                    }
                    s.push_str("...");
                } else {
                    s.push_str(p);
                }
            }
            s.push(')');
        }
        s.push(' ');
        for (i, t) in m.body.iter().enumerate() {
            if i > 0 && t.leading_space() {
                s.push(' ');
            }
            s.push_str(&Self::text(self.sm, *t));
        }
        s
    }

    // ----------------------------------------------------------------------
    // Token sources

    /// Text of a token, with line splices removed.
    fn text(sm: &SourceMap, tok: Token) -> Cow<'_, str> {
        Lexer::text(sm.source(tok.span.file), tok.span)
    }

    fn tok_string(&self, tok: Token) -> String {
        Self::text(self.sm, tok).into_owned()
    }

    fn is_name(tok: Token) -> bool {
        matches!(tok.kind, TokenKind::Ident | TokenKind::Keyword(_))
    }

    /// Next token from the current file stack (not from macro contexts),
    /// skipping inactive conditional regions and popping finished includes.
    /// Returns `None` when the main file is exhausted.
    fn next_file_token(&mut self) -> Option<Token> {
        loop {
            let fs = self.files.last_mut()?;
            if fs.idx >= fs.toks.len() {
                // Exhausted (should have seen Eof). Pop include.
                if self.files.len() == 1 {
                    return None;
                }
                self.pop_file();
                continue;
            }
            let tok = fs.toks[fs.idx];
            fs.idx += 1;
            self.last_file_span = tok.span;
            if tok.kind == TokenKind::Eof {
                if !fs.conds.is_empty() {
                    let span = fs.conds.last().expect("non-empty").span;
                    self.diags.error(span, "unterminated conditional directive");
                    self.files.last_mut().expect("file").conds.clear();
                }
                if self.files.len() == 1 {
                    return None;
                }
                self.pop_file();
                continue;
            }
            return Some(tok);
        }
    }

    fn pop_file(&mut self) {
        self.files.pop();
    }

    fn cond_active(&self) -> bool {
        self.files.last().and_then(|f| f.conds.last()).is_none_or(|c| c.active)
    }

    /// Read the remaining tokens of the current directive line (up to and
    /// excluding the newline).
    fn read_line(&mut self) -> Vec<Token> {
        let mut v = Vec::new();
        let fs = self.files.last_mut().expect("in a file");
        while fs.idx < fs.toks.len() {
            let t = fs.toks[fs.idx];
            if matches!(t.kind, TokenKind::Newline | TokenKind::Eof) {
                break;
            }
            fs.idx += 1;
            v.push(t);
        }
        v
    }

    /// Get the next raw token (from contexts first, then file), honoring the
    /// argument barrier. Processes directives and inactive regions.
    fn next_raw(&mut self) -> Option<PTok> {
        loop {
            if let Some(ctx) = self.contexts.last_mut() {
                if ctx.idx < ctx.toks.len() {
                    let t = ctx.toks[ctx.idx];
                    ctx.idx += 1;
                    return Some(t);
                }
                if ctx.barrier {
                    return None;
                }
                self.contexts.pop();
                continue;
            }
            let tok = self.next_file_token()?;
            if tok.kind == TokenKind::Newline {
                continue;
            }
            if tok.is_punct(Punct::Hash) && tok.at_bol() {
                self.handle_directive(tok);
                continue;
            }
            if !self.cond_active() {
                continue;
            }
            return Some(PTok { tok, no_expand: false });
        }
    }

    /// Peek the next raw token without consuming it. Exhausted non-barrier
    /// contexts are popped (this re-enables their macros, matching GCC).
    fn peek_raw(&mut self) -> Option<PTok> {
        loop {
            if let Some(ctx) = self.contexts.last() {
                if ctx.idx < ctx.toks.len() {
                    return Some(ctx.toks[ctx.idx]);
                }
                if ctx.barrier {
                    return None;
                }
                self.contexts.pop();
                continue;
            }
            // Peek in file: need to skip newlines/directives/inactive regions.
            // Simplest correct approach: consume with next_raw and push back
            // as a one-token context.
            let t = self.next_raw()?;
            self.contexts.push(Context { toks: vec![t], idx: 0, macro_name: None, barrier: false });
            return Some(t);
        }
    }

    fn is_disabled(&self, name: &str) -> bool {
        self.contexts.iter().any(|c| c.macro_name.as_deref() == Some(name))
    }

    // ----------------------------------------------------------------------
    // Main loop

    /// Run until the context stack depth drops to `base_depth` and the file
    /// stack is exhausted (base_depth == 0) or the barrier context at
    /// `base_depth - 1` is exhausted.
    fn run(&mut self, out: &mut Vec<PTok>, base_depth: usize) {
        loop {
            let Some(pt) = self.next_raw() else {
                if base_depth == 0 {
                    return;
                }
                // Barrier hit.
                debug_assert!(self.contexts.len() == base_depth && self.contexts[base_depth - 1].barrier);
                return;
            };
            if base_depth == 0 && pt.tok.span.end - pt.tok.span.start == 7 && Self::is_name(pt.tok) && Self::text(self.sm, pt.tok) == "_Pragma" {
                // Executed where it appears after macro expansion; left
                // alone while macro arguments are pre-expanded
                // (base_depth > 0), so it runs when they are rescanned.
                self.pragma_operator(pt.tok);
                continue;
            }
            if Self::is_name(pt.tok) && !pt.no_expand {
                // try_expand pushes the token itself when it is not expanded.
                self.try_expand(pt, out);
                continue;
            }
            out.push(pt);
        }
    }

    /// Attempt to expand the macro named by `pt`. Pushes the token to `out`
    /// if it is not an expandable macro. Returns true if an expansion was
    /// pushed as a new context.
    fn try_expand(&mut self, pt: PTok, out: &mut Vec<PTok>) -> bool {
        let name = Self::text(self.sm, pt.tok);
        let Some(mac) = self.macros.get(name.as_ref()).cloned() else {
            out.push(pt);
            return false;
        };
        if self.is_disabled(&name) {
            // Painted blue (C11 6.10.3.4p2): never expandable again, even
            // when rescanned later as part of an argument.
            out.push(PTok { tok: pt.tok, no_expand: true });
            return false;
        }
        let name: Rc<str> = Rc::from(name.as_ref());
        if let Some(b) = mac.builtin {
            if self.in_if && b == Builtin::HasFeature {
                // Evaluated with its argument after the expansion.
                out.push(PTok { tok: pt.tok, no_expand: true });
                return false;
            }
            let t = self.expand_builtin(b, pt.tok);
            out.push(PTok { tok: t, no_expand: false });
            self.expansion_count += 1;
            return false;
        }
        let Some(params) = &mac.params else {
            // Object-like.
            let mut toks: Vec<PTok> = mac.body.iter().map(|&t| PTok { tok: t, no_expand: false }).collect();
            if let Some(first) = toks.first_mut() {
                first.tok = first.tok.with_flags(pt.tok.leading_space(), pt.tok.at_bol());
            }
            self.expansion_count += 1;
            self.contexts.push(Context { toks, idx: 0, macro_name: Some(name), barrier: false });
            return true;
        };
        // Function-like: need `(`.
        match self.peek_raw() {
            Some(n) if n.tok.is_punct(Punct::LParen) => {}
            _ => {
                out.push(pt);
                return false;
            }
        }
        let lparen = self.next_raw().expect("peeked");
        let Some(args) = self.collect_args(lparen.tok) else {
            return true; // error reported; nothing to output
        };
        let nparams = params.len();
        let args = if args.len() == 1 && args[0].is_empty() && nparams == 0 && !mac.variadic {
            Vec::new()
        } else {
            args
        };
        if mac.variadic {
            if args.len() + 1 < nparams {
                self.diags.error(
                    pt.tok.span,
                    format!("macro '{name}' requires at least {} arguments, but {} given", nparams - 1, args.len()),
                );
                return true;
            }
        } else if args.len() != nparams {
            self.diags.error(
                pt.tok.span,
                format!("macro '{name}' requires {nparams} arguments, but {} given", args.len()),
            );
            return true;
        }
        if mac.body.is_empty() && name.as_ref() == "__attribute__" {
            let toks = self.filter_erased_attributes(pt, &args, mac.def_span);
            self.expansion_count += 1;
            self.contexts.push(Context { toks, idx: 0, macro_name: Some(name), barrier: false });
            return true;
        }
        let toks = self.substitute(&mac, params, args, pt.tok);
        self.expansion_count += 1;
        self.contexts.push(Context { toks, idx: 0, macro_name: Some(name), barrier: false });
        true
    }

    /// `__attribute__((a, b(x)))` about to be removed by an empty
    /// `__attribute__` macro: glibc's `<sys/cdefs.h>` defines one for
    /// compilers without `__GNUC__` (since G12 frcc defines it, so this
    /// happens under `-U__GNUC__` or with headers of their own that do
    /// the same). The attributes frcc implements
    /// (`packed`, `aligned`; docs/COMPAT_AUDIT.md §20) are not removed:
    /// they are returned as `__attribute__((…))` tokens for the parser (the
    /// macro is meant for compilers that do not understand them, and the
    /// name is reserved to the implementation). Removing a hint is
    /// harmless; removing an attribute with a meaning that the program
    /// itself wrote would compile a different program than gcc does, so
    /// each such attribute is an `E0900` (§16). Attributes written in
    /// system headers are left to glibc's promise ("All of the ways we use
    /// this do fine if they are omitted").
    fn filter_erased_attributes(&mut self, at: PTok, args: &[Vec<PTok>], def_span: Span) -> Vec<PTok> {
        let toks: Vec<PTok> = args.iter().flatten().copied().collect();
        // `( entry, entry, … )`: split at the commas of depth 1 (the
        // macro's own parentheses are not in `args`).
        let mut entries: Vec<Vec<PTok>> = Vec::new();
        let mut depth = 0usize;
        for pt in &toks {
            match pt.tok.kind {
                TokenKind::Punct(Punct::LParen) => {
                    depth += 1;
                    if depth == 1 {
                        entries.push(Vec::new());
                        continue;
                    }
                }
                TokenKind::Punct(Punct::RParen) => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        continue;
                    }
                }
                TokenKind::Punct(Punct::Comma) if depth == 1 => {
                    entries.push(Vec::new());
                    continue;
                }
                _ => {}
            }
            if depth >= 1 {
                if let Some(e) = entries.last_mut() {
                    e.push(*pt);
                }
            }
        }
        let mut kept: Vec<Vec<PTok>> = Vec::new();
        for entry in entries {
            let Some(&name) = entry.first().filter(|p| Self::is_name(p.tok)) else { continue };
            let spelled = self.tok_string(name.tok);
            if attributes::is_implemented(&spelled) {
                kept.push(entry);
                continue;
            }
            if attributes::is_hint(&spelled) || self.system_files.contains(&name.tok.span.file) {
                continue;
            }
            self.diags.report(
                Diagnostic::error(format!("attribute '{}' is not supported by this version of frcc", attributes::normalize(&spelled)))
                    .with_span(name.tok.span)
                    .with_code("E0900")
                    .with_note(Some(def_span), "removed by this `__attribute__` macro (glibc defines it for compilers without `__GNUC__`); gcc gives the attribute a meaning"),
            );
        }
        if kept.is_empty() {
            return Vec::new();
        }
        let punct = |pp: &mut Self, text: &str| PTok { tok: pp.synth_token(text, None), no_expand: true };
        let mut out = vec![PTok { tok: at.tok, no_expand: true }, punct(self, "("), punct(self, "(")];
        for (k, entry) in kept.into_iter().enumerate() {
            if k > 0 {
                out.push(punct(self, ","));
            }
            out.extend(entry);
        }
        out.push(punct(self, ")"));
        out.push(punct(self, ")"));
        out
    }

    /// Collect macro arguments after the `(`. Each argument is a token list.
    fn collect_args(&mut self, lparen: Token) -> Option<Vec<Vec<PTok>>> {
        let mut args: Vec<Vec<PTok>> = vec![Vec::new()];
        let mut depth = 0usize;
        loop {
            let Some(pt) = self.next_raw() else {
                self.diags.error(lparen.span, "unterminated argument list invoking macro");
                return None;
            };
            match pt.tok.kind {
                TokenKind::Punct(Punct::LParen) => {
                    depth += 1;
                    args.last_mut().expect("arg").push(pt);
                }
                TokenKind::Punct(Punct::RParen) => {
                    if depth == 0 {
                        return Some(args);
                    }
                    depth -= 1;
                    args.last_mut().expect("arg").push(pt);
                }
                TokenKind::Punct(Punct::Comma) if depth == 0 => args.push(Vec::new()),
                _ => args.last_mut().expect("arg").push(pt),
            }
        }
    }

    /// Fully macro-expand a token list in isolation.
    fn expand_list(&mut self, toks: Vec<PTok>) -> Vec<PTok> {
        self.contexts.push(Context { toks, idx: 0, macro_name: None, barrier: true });
        let depth = self.contexts.len();
        let mut out = Vec::new();
        self.run(&mut out, depth);
        // Pop the barrier (and anything above it, which should be nothing).
        while self.contexts.len() >= depth {
            self.contexts.pop();
        }
        // Painted tokens keep their flag; everything else stays expandable.
        out
    }

    /// Build the replacement list for a function-like macro invocation.
    fn substitute(&mut self, mac: &Macro, params: &[String], args: Vec<Vec<PTok>>, name_tok: Token) -> Vec<PTok> {
        let param_index = |pp: &Self, t: Token| -> Option<usize> {
            if !Self::is_name(t) {
                return None;
            }
            let s = Self::text(pp.sm, t);
            params.iter().position(|p| *p == s.as_ref())
        };
        // Resolve args: variadic tail collapses into the last param.
        let nparams = params.len();
        let mut resolved: Vec<Vec<PTok>> = Vec::with_capacity(nparams);
        if mac.variadic {
            let fixed = nparams - 1;
            for a in args.iter().take(fixed) {
                resolved.push(a.clone());
            }
            if args.len() > fixed {
                let mut va = Vec::new();
                for (i, a) in args[fixed..].iter().enumerate() {
                    if i > 0 {
                        // Re-insert the comma that split the arguments.
                        let comma = self.synth_token(",", Some(TokenKind::Punct(Punct::Comma)));
                        va.push(PTok { tok: comma, no_expand: false });
                    }
                    va.extend_from_slice(a);
                }
                resolved.push(va);
            } else {
                resolved.push(Vec::new());
            }
        } else {
            resolved = args;
        }

        let body = &mac.body;
        let mut out: Vec<PTok> = Vec::with_capacity(body.len() * 2);
        // Positions in `out` where a `##` operator sits (to be applied after).
        let mut paste_at: Vec<usize> = Vec::new();
        let mut i = 0;
        while i < body.len() {
            let t = body[i];
            // `#` param -> stringify.
            if t.is_punct(Punct::Hash) {
                if let Some(pi) = body.get(i + 1).and_then(|&n| param_index(self, n)) {
                    let s = self.stringify(&resolved[pi]);
                    let mut st = self.synth_token(&s, Some(TokenKind::StrLit));
                    st = st.with_flags(t.leading_space(), false);
                    out.push(PTok { tok: st, no_expand: false });
                    i += 2;
                    continue;
                }
            }
            if t.is_punct(Punct::HashHash) {
                paste_at.push(out.len());
                out.push(PTok { tok: t, no_expand: true });
                i += 1;
                continue;
            }
            if let Some(pi) = param_index(self, t) {
                let next_is_paste = body.get(i + 1).is_some_and(|n| n.is_punct(Punct::HashHash));
                let prev_is_paste = i > 0 && body[i - 1].is_punct(Punct::HashHash);
                let arg = &resolved[pi];
                let mut toks = if next_is_paste || prev_is_paste {
                    arg.clone()
                } else {
                    self.expand_list(arg.clone())
                };
                if let Some(f) = toks.first_mut() {
                    f.tok = f.tok.with_flags(t.leading_space(), false);
                }
                if toks.is_empty() && (next_is_paste || prev_is_paste) {
                    // Placemarker: represented by pushing nothing; pasting
                    // handles a missing operand.
                }
                out.extend(toks);
                i += 1;
                continue;
            }
            out.push(PTok { tok: t, no_expand: false });
            i += 1;
        }
        if !paste_at.is_empty() {
            out = self.apply_pastes(out, name_tok);
        }
        if let Some(f) = out.first_mut() {
            f.tok = f.tok.with_flags(name_tok.leading_space(), name_tok.at_bol());
        }
        out
    }

    /// Apply all `##` operators in a substituted list.
    fn apply_pastes(&mut self, toks: Vec<PTok>, name_tok: Token) -> Vec<PTok> {
        let mut out: Vec<PTok> = Vec::with_capacity(toks.len());
        let mut i = 0;
        while i < toks.len() {
            let t = toks[i];
            if t.tok.is_punct(Punct::HashHash) && t.no_expand {
                // Left operand is out.last(), right operand is toks[i+1]
                // (unless it is another ## or end).
                let right = toks.get(i + 1).filter(|r| !(r.tok.is_punct(Punct::HashHash) && r.no_expand)).copied();
                let left = out.pop();
                match (left, right) {
                    (Some(l), Some(r)) => {
                        let text = format!("{}{}", self.tok_string(l.tok), self.tok_string(r.tok));
                        match self.relex_one(&text) {
                            Some(mut nt) => {
                                nt = nt.with_flags(l.tok.leading_space(), false);
                                out.push(PTok { tok: nt, no_expand: false });
                            }
                            None => {
                                self.diags.error(
                                    name_tok.span,
                                    format!(
                                        "pasting \"{}\" and \"{}\" does not give a valid preprocessing token",
                                        self.tok_string(l.tok),
                                        self.tok_string(r.tok)
                                    ),
                                );
                                out.push(l);
                                out.push(r);
                            }
                        }
                        i += 2;
                    }
                    (Some(l), None) => {
                        out.push(l);
                        i += 1;
                    }
                    (None, Some(r)) => {
                        out.push(r);
                        i += 2;
                    }
                    (None, None) => i += 1,
                }
                continue;
            }
            out.push(t);
            i += 1;
        }
        out
    }

    /// Re-lex `text` and return the single token it forms, or `None`.
    fn relex_one(&mut self, text: &str) -> Option<Token> {
        let mut d = Diagnostics::new();
        let file = self.sm.add_file("<paste>", text.to_owned());
        let toks = Lexer::new(file, text).tokenize(&mut d);
        if d.has_errors() || toks.len() != 2 || toks[1].kind != TokenKind::Eof {
            return None;
        }
        Some(toks[0])
    }

    /// Create a token from scratch by lexing `text`.
    fn synth_token(&mut self, text: &str, expect: Option<TokenKind>) -> Token {
        let file = self.sm.add_file("<builtin>", text.to_owned());
        let mut d = Diagnostics::new();
        let toks = Lexer::new(file, text).tokenize(&mut d);
        debug_assert!(!d.has_errors(), "synthesized text must lex: {text:?}");
        let t = toks[0];
        if let Some(k) = expect {
            debug_assert_eq!(t.kind, k, "synthesized token kind mismatch for {text:?}");
        }
        t.with_flags(false, false)
    }

    /// C11 6.10.3.2 stringification of an argument.
    fn stringify(&self, toks: &[PTok]) -> String {
        let mut s = String::from("\"");
        for (i, pt) in toks.iter().enumerate() {
            if i > 0 && pt.tok.leading_space() {
                s.push(' ');
            }
            let text = Self::text(self.sm, pt.tok);
            if matches!(pt.tok.kind, TokenKind::StrLit | TokenKind::CharLit) {
                for ch in text.chars() {
                    if ch == '"' || ch == '\\' {
                        s.push('\\');
                    }
                    s.push(ch);
                }
            } else {
                s.push_str(&text);
            }
        }
        s.push('"');
        s
    }

    fn expand_builtin(&mut self, b: Builtin, at: Token) -> Token {
        let text = match b {
            Builtin::File => {
                let name = self.files.last().map_or("<unknown>", |f| self.sm.file(f.file).name.as_str()).to_owned();
                let mut s = String::from("\"");
                for ch in name.chars() {
                    if ch == '"' || ch == '\\' {
                        s.push('\\');
                    }
                    s.push(ch);
                }
                s.push('"');
                s
            }
            Builtin::Line => {
                // Line of the most recently read source token, i.e. the line
                // of the (outermost) macro invocation, as GCC does.
                let sp = if self.last_file_span.is_dummy() { at.span } else { self.last_file_span };
                let line = if sp.is_dummy() { 0 } else { self.sm.line_col(sp).line };
                line.to_string()
            }
            Builtin::Counter => {
                let c = self.counter;
                self.counter = self.counter.wrapping_add(1);
                c.to_string()
            }
            Builtin::HasInclude | Builtin::HasFeature => {
                self.diags.error(at.span, format!("'{}' may only be used in a #if or #elif expression", Self::text(self.sm, at)));
                "0".to_string()
            }
            Builtin::Date | Builtin::Time => {
                self.deps.time_dependent = true;
                let (date, time) = now_strings();
                if b == Builtin::Date {
                    format!("\"{date}\"")
                } else {
                    format!("\"{time}\"")
                }
            }
        };
        let t = self.synth_token(&text, None);
        t.with_flags(at.leading_space(), at.at_bol())
    }

    // ----------------------------------------------------------------------
    // Directives

    fn handle_directive(&mut self, hash: Token) {
        let line = self.read_line();
        let Some(&dir) = line.first() else {
            return; // null directive
        };
        let active = self.cond_active();
        if !Self::is_name(dir) {
            // `# 1 "file"` line markers or garbage: ignore line markers,
            // error on anything else (only in active regions).
            if active && dir.kind != TokenKind::IntLit {
                self.diags.error(dir.span, "invalid preprocessing directive");
            }
            return;
        }
        let name = self.tok_string(dir);
        let rest = &line[1..];
        match name.as_str() {
            "if" => self.directive_if(hash, rest, active),
            "ifdef" | "ifndef" => {
                let truth = if active {
                    match rest.first() {
                        Some(t) if Self::is_name(*t) => {
                            let n = self.tok_string(*t);
                            let defined = self.macros.contains_key(&n);
                            if rest.len() > 1 {
                                self.diags.warning(rest[1].span, format!("extra tokens at end of #{name} directive"));
                            }
                            defined == (name == "ifdef")
                        }
                        Some(t) => {
                            self.diags.error(t.span, "macro name must be an identifier");
                            false
                        }
                        None => {
                            self.diags.error(hash.span, format!("#{name} with no macro name"));
                            false
                        }
                    }
                } else {
                    false
                };
                self.push_cond(hash.span, truth, active);
            }
            "elif" => {
                let fs = self.files.last_mut().expect("in file");
                let Some(c) = fs.conds.last_mut() else {
                    self.diags.error(hash.span, "#elif without #if");
                    return;
                };
                if c.seen_else {
                    self.diags.error(hash.span, "#elif after #else");
                    return;
                }
                let eval_needed = c.parent_active && !c.taken;
                let (parent_active, taken) = (c.parent_active, c.taken);
                let truth = if eval_needed { self.eval_condition(hash, rest) } else { false };
                let c = self.files.last_mut().expect("in file").conds.last_mut().expect("cond");
                c.active = parent_active && !taken && truth;
                if c.active {
                    c.taken = true;
                }
            }
            "else" => {
                let fs = self.files.last_mut().expect("in file");
                let Some(c) = fs.conds.last_mut() else {
                    self.diags.error(hash.span, "#else without #if");
                    return;
                };
                if c.seen_else {
                    self.diags.error(hash.span, "#else after #else");
                    return;
                }
                c.seen_else = true;
                c.active = c.parent_active && !c.taken;
                c.taken = true;
            }
            "endif" => {
                let fs = self.files.last_mut().expect("in file");
                if fs.conds.pop().is_none() {
                    self.diags.error(hash.span, "#endif without #if");
                }
            }
            _ if !active => {}
            "define" => self.directive_define(hash, rest),
            "undef" => match rest.first() {
                Some(t) if Self::is_name(*t) => {
                    let n = self.tok_string(*t);
                    self.macros.remove(&n);
                }
                Some(t) => self.diags.error(t.span, "macro name must be an identifier"),
                None => self.diags.error(hash.span, "no macro name given in #undef directive"),
            },
            "include" => self.directive_include(hash, rest, false),
            "include_next" => self.directive_include(hash, rest, true),
            "error" | "warning" => {
                let msg = self.line_text(rest);
                let d = if name == "error" {
                    Diagnostic::error(format!("#error {msg}"))
                } else {
                    Diagnostic::warning(format!("#warning {msg}"))
                };
                self.diags.report(d.with_span(hash.span.to(dir.span)));
            }
            "pragma" => self.handle_pragma(hash.span, rest),
            "line" => {
                // Accepted and ignored: FRC reports physical locations.
            }
            _ => self.diags.error(dir.span, format!("invalid preprocessing directive #{name}")),
        }
    }

    /// A `#pragma` directive, or the pragma of a `_Pragma` operator (`at`:
    /// where it was written).
    fn handle_pragma(&mut self, at: Span, rest: &[Token]) {
        let Some(&t) = rest.first() else { return };
        let what = if Self::is_name(t) { self.tok_string(t) } else { String::new() };
        if what == "once" {
            if let Some(fs) = self.files.last() {
                self.once.insert(fs.path.clone());
            }
        } else if what == "pack" {
            // Passed on to the parser as `__frc_pragma_pack(…)`, which
            // places it between declarations (docs/COMPAT_AUDIT.md §20).
            let kw = self.synth_token("__frc_pragma_pack", None);
            let mut toks = vec![PTok { tok: kw.with_flags(true, true), no_expand: true }];
            toks.extend(rest[1..].iter().map(|&tok| PTok { tok, no_expand: false }));
            if toks.len() == 1 {
                toks.push(PTok { tok: self.synth_token("(", None), no_expand: true });
                toks.push(PTok { tok: self.synth_token(")", None), no_expand: true });
            }
            self.contexts.push(Context { toks, idx: 0, macro_name: None, barrier: false });
        } else if what == "weak" || (what == "GCC" && rest.get(1).is_some_and(|t| Self::text(self.sm, *t) == "visibility")) {
            // Passed on as `__frc_pragma_weak(name [= target])` and
            // `__frc_pragma_visibility(push, v)` / `(pop)` (§22).
            let (kw, skip) = if what == "weak" { ("__frc_pragma_weak", 1) } else { ("__frc_pragma_visibility", 2) };
            let kw = self.synth_token(kw, None);
            let mut toks = vec![PTok { tok: kw.with_flags(true, true), no_expand: true }];
            let args = &rest[skip..];
            let paren = args.first().is_some_and(|t| t.is_punct(Punct::LParen));
            if !paren {
                toks.push(PTok { tok: self.synth_token("(", None), no_expand: true });
            }
            // (Names, not macro-expanded, as gcc.)
            toks.extend(args.iter().map(|&tok| PTok { tok, no_expand: true }));
            if !paren {
                toks.push(PTok { tok: self.synth_token(")", None), no_expand: true });
            }
            self.contexts.push(Context { toks, idx: 0, macro_name: None, barrier: false });
        } else if UNSUPPORTED_PRAGMAS.contains(&what.as_str()) {
            // gcc gives these a meaning (layout, macro definitions,
            // symbols): ignoring them would compile a different program
            // without a word.
            let span = if t.span.file == at.file { at.to(t.span) } else { at };
            self.diags.report(
                Diagnostic::error(format!("#pragma {what} is not supported by this version of frcc"))
                    .with_span(span)
                    .with_code("E0900")
                    .with_note(None, "gcc gives this pragma a meaning; see docs/C_SUBSET.md"),
            );
        }
        // Other pragmas are ignored, as the standard permits (hints,
        // diagnostics control, `STDC`, `omp`).
    }

    /// The `_Pragma ( string-literal )` operator (C11 6.10.9), its name
    /// already read: the literal is destringized and executed as the
    /// tokens of a `#pragma` directive.
    fn pragma_operator(&mut self, at: Token) {
        let malformed = |pp: &mut Self| pp.diags.error(at.span, "_Pragma takes a parenthesized string literal");
        if !self.next_raw().is_some_and(|p| p.tok.is_punct(Punct::LParen)) {
            return malformed(self);
        }
        let Some(lit) = self.next_raw().filter(|p| p.tok.kind == TokenKind::StrLit) else {
            return malformed(self);
        };
        if !self.next_raw().is_some_and(|p| p.tok.is_punct(Punct::RParen)) {
            return malformed(self);
        }
        // Delete the encoding prefix and the quotes; `\"` → `"`, `\\` → `\`.
        let spelled = self.tok_string(lit.tok);
        let body = &spelled[spelled.find('"').map_or(0, |q| q + 1)..spelled.len().saturating_sub(1)];
        let mut text = String::with_capacity(body.len() + 1);
        let mut chars = body.chars().peekable();
        while let Some(c) = chars.next() {
            match (c, chars.peek()) {
                ('\\', Some(&n @ ('"' | '\\'))) => {
                    text.push(n);
                    chars.next();
                }
                _ => text.push(c),
            }
        }
        text.push('\n');
        let file = self.sm.add_file("<_Pragma>", text.clone());
        let toks: Vec<Token> = Lexer::new(file, &text).tokenize(self.diags).into_iter().filter(|t| !matches!(t.kind, TokenKind::Newline | TokenKind::Eof)).collect();
        self.handle_pragma(at.span, &toks);
    }

    /// `__has_include ( header-name )` (or `__has_include_next`) in a `#if`
    /// expression; `toks` follow the name. The header name is `"…"`, `<…>`
    /// or macros expanding to either. Returns whether the file exists and
    /// the tokens used; `None` after an error.
    fn has_include(&mut self, name: Token, toks: &[Token], next: bool) -> Option<(bool, usize)> {
        let what = self.tok_string(name);
        if !toks.first().is_some_and(|t| t.is_punct(Punct::LParen)) {
            self.diags.error(name.span, format!("missing '(' after '{what}'"));
            return None;
        }
        let mut depth = 0usize;
        let Some(close) = toks.iter().position(|t| {
            if t.is_punct(Punct::LParen) {
                depth += 1;
            } else if t.is_punct(Punct::RParen) {
                depth -= 1;
            }
            depth == 0
        }) else {
            self.diags.error(name.span, format!("missing ')' after '{what}' operand"));
            return None;
        };
        let inner = &toks[1..close];
        let header = match inner.first() {
            Some(t) if t.kind == TokenKind::StrLit && inner.len() == 1 => {
                let s = self.tok_string(*t);
                Some((s[1..s.len() - 1].to_string(), false))
            }
            Some(t) if t.is_punct(Punct::Lt) => {
                // Raw text between `<` and `>` (a header name, not tokens).
                let src = self.sm.source(t.span.file);
                let start = t.span.end as usize;
                src[start..].find('>').map(|off| (src[start..start + off].to_string(), true))
            }
            Some(_) => {
                let ex = self.expand_list(inner.iter().map(|&tok| PTok { tok, no_expand: false }).collect());
                match ex.first() {
                    Some(p) if p.tok.kind == TokenKind::StrLit => {
                        let s = self.tok_string(p.tok);
                        Some((s[1..s.len() - 1].to_string(), false))
                    }
                    Some(p) if p.tok.is_punct(Punct::Lt) => ex[1..].iter().position(|q| q.tok.is_punct(Punct::Gt)).map(|end| (ex[1..=end].iter().map(|q| self.tok_string(q.tok)).collect(), true)),
                    _ => None,
                }
            }
            None => None,
        };
        let Some((path, angled)) = header else {
            self.diags.error(name.span, format!("'{what}' expects \"FILENAME\" or <FILENAME>"));
            return None;
        };
        let found = match self.resolve_include(&path, angled, next) {
            Some((resolved, _)) => {
                // A dependency: if the file goes away, the answer changes.
                if self.deps_seen.insert(resolved.clone()) {
                    let file = std::fs::read_to_string(&resolved).ok().map(|text| self.sm.add_file(resolved.to_string_lossy().into_owned(), text));
                    self.deps.files.push((resolved, file));
                }
                true
            }
            None => false,
        };
        Some((found, close + 1))
    }

    /// `__has_builtin ( name )` / `__has_attribute ( name )` in a `#if`
    /// expression; `toks` follow the operator. The operand is one name,
    /// not macro-expanded (`noreturn` stays `noreturn` although
    /// `<stdnoreturn.h>` defines it). Whether frcc implements the builtin
    /// ([`frc_lexer::builtins`]) or accepts the attribute (an implemented one
    /// or a hint, [`frc_lexer::attributes`]; the others are `E0900`, and with
    /// the `__name__` spelling too). Returns the answer and the tokens used.
    fn has_feature(&mut self, op: Token, toks: &[Token], builtin: bool) -> Option<(bool, usize)> {
        let what = self.tok_string(op);
        let (Some(open), Some(name), Some(close)) = (toks.first(), toks.get(1), toks.get(2)) else {
            self.diags.error(op.span, format!("missing '(' after '{what}'"));
            return None;
        };
        if !open.is_punct(Punct::LParen) {
            self.diags.error(op.span, format!("missing '(' after '{what}'"));
            return None;
        }
        if !Self::is_name(*name) || !close.is_punct(Punct::RParen) {
            self.diags.error(op.span, format!("'{what}' expects one identifier"));
            return None;
        }
        let n = self.tok_string(*name);
        let known = if builtin {
            // `__builtin_memcpy`, and gcc also answers for the library
            // function `memcpy` it stands for.
            frc_lexer::builtins::lookup(&n).is_some() || matches!(frc_lexer::builtins::lookup(&format!("__builtin_{n}")), Some(frc_lexer::builtins::Builtin::Library(_)))
        } else {
            frc_lexer::attributes::is_hint(&n) || frc_lexer::attributes::is_implemented(&n)
        };
        Some((known, 3))
    }

    fn line_text(&self, toks: &[Token]) -> String {
        let mut s = String::new();
        for (i, t) in toks.iter().enumerate() {
            if i > 0 && t.leading_space() {
                s.push(' ');
            }
            s.push_str(&Self::text(self.sm, *t));
        }
        s
    }

    fn push_cond(&mut self, span: Span, truth: bool, parent_active: bool) {
        let active = parent_active && truth;
        self.files
            .last_mut()
            .expect("in file")
            .conds
            .push(Cond { parent_active, taken: active, active, seen_else: false, span });
    }

    fn directive_if(&mut self, hash: Token, rest: &[Token], active: bool) {
        let truth = if active { self.eval_condition(hash, rest) } else { false };
        self.push_cond(hash.span, truth, active);
    }

    /// Evaluate a `#if`/`#elif` controlling expression.
    fn eval_condition(&mut self, hash: Token, rest: &[Token]) -> bool {
        if rest.is_empty() {
            self.diags.error(hash.span, "#if with no expression");
            return false;
        }
        // Step 1: replace `defined X` / `defined(X)` before macro expansion.
        let mut pre: Vec<PTok> = Vec::with_capacity(rest.len());
        let mut i = 0;
        while i < rest.len() {
            let t = rest[i];
            if Self::is_name(t) && matches!(Self::text(self.sm, t).as_ref(), "__has_include" | "__has_include_next") {
                let next = Self::text(self.sm, t) == "__has_include_next";
                let Some((found, used)) = self.has_include(t, &rest[i + 1..], next) else {
                    return false;
                };
                let st = self.synth_token(if found { "1" } else { "0" }, Some(TokenKind::IntLit));
                pre.push(PTok { tok: st, no_expand: true });
                i += 1 + used;
                continue;
            }
            if Self::is_name(t) && matches!(Self::text(self.sm, t).as_ref(), "__has_builtin" | "__has_attribute") {
                let is_builtin = Self::text(self.sm, t) == "__has_builtin";
                let Some((known, used)) = self.has_feature(t, &rest[i + 1..], is_builtin) else {
                    return false;
                };
                let st = self.synth_token(if known { "1" } else { "0" }, Some(TokenKind::IntLit));
                pre.push(PTok { tok: st, no_expand: true });
                i += 1 + used;
                continue;
            }
            if Self::is_name(t) && Self::text(self.sm, t) == "defined" {
                let (name_tok, consumed) = match rest.get(i + 1) {
                    Some(p) if p.is_punct(Punct::LParen) => match (rest.get(i + 2), rest.get(i + 3)) {
                        (Some(n), Some(r)) if Self::is_name(*n) && r.is_punct(Punct::RParen) => (Some(*n), 4),
                        _ => (None, 1),
                    },
                    Some(n) if Self::is_name(*n) => (Some(*n), 2),
                    _ => (None, 1),
                };
                match name_tok {
                    Some(n) => {
                        let s = self.tok_string(n);
                        let v = if self.macros.contains_key(&s) { "1" } else { "0" };
                        let st = self.synth_token(v, Some(TokenKind::IntLit));
                        pre.push(PTok { tok: st, no_expand: true });
                        i += consumed;
                    }
                    None => {
                        self.diags.error(t.span, "operator 'defined' requires an identifier");
                        return false;
                    }
                }
                continue;
            }
            pre.push(PTok { tok: t, no_expand: false });
            i += 1;
        }
        // Step 2: macro-expand.
        self.in_if = true;
        let expanded = self.expand_list(pre);
        self.in_if = false;
        let expanded: Vec<Token> = expanded.into_iter().map(|p| p.tok).collect();
        // `__has_attribute (x)` / `__has_builtin (x)` that came out of a
        // macro (gcc evaluates them there too).
        let mut toks: Vec<Token> = Vec::with_capacity(expanded.len());
        let mut i = 0;
        while i < expanded.len() {
            let t = expanded[i];
            if Self::is_name(t) && matches!(Self::text(self.sm, t).as_ref(), "__has_builtin" | "__has_attribute") {
                let is_builtin = Self::text(self.sm, t) == "__has_builtin";
                let Some((known, used)) = self.has_feature(t, &expanded[i + 1..], is_builtin) else {
                    return false;
                };
                toks.push(self.synth_token(if known { "1" } else { "0" }, Some(TokenKind::IntLit)));
                i += 1 + used;
                continue;
            }
            toks.push(t);
            i += 1;
        }
        // Step 3: evaluate. Remaining identifiers are 0.
        match expr::evaluate(&toks, self.sm) {
            Ok(v) => v,
            Err((span, msg)) => {
                self.diags.error(span.unwrap_or(hash.span), msg);
                false
            }
        }
    }

    fn directive_define(&mut self, hash: Token, rest: &[Token]) {
        let Some(&name_tok) = rest.first() else {
            self.diags.error(hash.span, "no macro name given in #define directive");
            return;
        };
        if !Self::is_name(name_tok) {
            self.diags.error(name_tok.span, "macro name must be an identifier");
            return;
        }
        let name = self.tok_string(name_tok);
        if name == "defined" {
            self.diags.error(name_tok.span, "'defined' cannot be used as a macro name");
            return;
        }
        let mut i = 1;
        let mut params: Option<Vec<String>> = None;
        let mut variadic = false;
        if rest.get(1).is_some_and(|t| t.is_punct(Punct::LParen) && !t.leading_space()) {
            let mut ps = Vec::new();
            i = 2;
            loop {
                let Some(&t) = rest.get(i) else {
                    self.diags.error(name_tok.span, "missing ')' in macro parameter list");
                    return;
                };
                if t.is_punct(Punct::RParen) {
                    i += 1;
                    break;
                }
                if t.is_punct(Punct::Ellipsis) {
                    variadic = true;
                    ps.push("__VA_ARGS__".to_string());
                    i += 1;
                    match rest.get(i) {
                        Some(r) if r.is_punct(Punct::RParen) => {
                            i += 1;
                            break;
                        }
                        _ => {
                            self.diags.error(t.span, "missing ')' after '...' in macro parameter list");
                            return;
                        }
                    }
                }
                if !Self::is_name(t) {
                    self.diags.error(t.span, "expected parameter name in macro parameter list");
                    return;
                }
                let p = self.tok_string(t);
                if ps.contains(&p) {
                    self.diags.error(t.span, format!("duplicate macro parameter '{p}'"));
                    return;
                }
                ps.push(p);
                i += 1;
                match rest.get(i) {
                    Some(c) if c.is_punct(Punct::Comma) => i += 1,
                    Some(c) if c.is_punct(Punct::RParen) => {}
                    Some(c) if c.is_punct(Punct::Ellipsis) => {
                        // GNU named variadic: `args...`
                        variadic = true;
                        i += 1;
                    }
                    Some(c) => {
                        self.diags.error(c.span, "expected ',' or ')' in macro parameter list");
                        return;
                    }
                    None => {
                        self.diags.error(name_tok.span, "missing ')' in macro parameter list");
                        return;
                    }
                }
            }
            params = Some(ps);
        }
        let body: Vec<Token> = rest[i..].to_vec();
        if let (Some(f), Some(l)) = (body.first(), body.last()) {
            if f.is_punct(Punct::HashHash) || l.is_punct(Punct::HashHash) {
                self.diags.error(f.span.to(l.span), "'##' cannot appear at either end of a macro expansion");
                return;
            }
        }
        if let Some(ps) = &params {
            for (k, t) in body.iter().enumerate() {
                if t.is_punct(Punct::Hash) {
                    let ok = body.get(k + 1).is_some_and(|n| Self::is_name(*n) && ps.contains(&self.tok_string(*n)));
                    if !ok {
                        self.diags.error(t.span, "'#' is not followed by a macro parameter");
                        return;
                    }
                }
            }
        }
        let mac = Macro { params, variadic, body, def_span: name_tok.span, builtin: None };
        if let Some(old) = self.macros.get(&name) {
            if old.builtin.is_some() {
                self.diags.warning(name_tok.span, format!("redefining builtin macro '{name}'"));
            } else if !self.same_definition(old, &mac) {
                self.diags.report(
                    Diagnostic::warning(format!("'{name}' macro redefined"))
                        .with_span(name_tok.span)
                        .with_note(Some(old.def_span), "previous definition is here"),
                );
            }
        }
        self.macros.insert(name, Rc::new(mac));
    }

    fn same_definition(&self, a: &Macro, b: &Macro) -> bool {
        if a.params != b.params || a.variadic != b.variadic || a.body.len() != b.body.len() {
            return false;
        }
        a.body.iter().zip(&b.body).enumerate().all(|(i, (x, y))| {
            x.kind == y.kind
                && Self::text(self.sm, *x) == Self::text(self.sm, *y)
                && (i == 0 || x.leading_space() == y.leading_space())
        })
    }

    /// `#include` (`next == false`) or `#include_next` (`next == true`).
    fn directive_include(&mut self, hash: Token, rest: &[Token], next: bool) {
        let directive = if next { "#include_next" } else { "#include" };
        if next && self.files.len() == 1 {
            self.diags.warning(hash.span, "#include_next in primary source file");
        }
        let Some(&first) = rest.first() else {
            self.diags.error(hash.span, format!("{directive} expects \"FILENAME\" or <FILENAME>"));
            return;
        };
        let (path, angled, span): (String, bool, Span) = if first.kind == TokenKind::StrLit {
            let t = self.tok_string(first);
            (t[1..t.len() - 1].to_string(), false, first.span)
        } else if first.is_punct(Punct::Lt) {
            // Raw text between < and > on this line.
            let src = self.sm.source(first.span.file);
            let start = first.span.end as usize;
            let line_end = src[start..].find('\n').map_or(src.len(), |n| start + n);
            match src[start..line_end].find('>') {
                Some(off) => {
                    let name = src[start..start + off].to_string();
                    let span = Span::new(first.span.file, first.span.start, (start + off + 1) as u32);
                    (name, true, span)
                }
                None => {
                    self.diags.error(first.span, "missing terminating '>' character");
                    return;
                }
            }
        } else {
            // Macro-expanded form.
            let pre: Vec<PTok> = rest.iter().map(|&t| PTok { tok: t, no_expand: false }).collect();
            let ex = self.expand_list(pre);
            match ex.first() {
                Some(p) if p.tok.kind == TokenKind::StrLit => {
                    let t = self.tok_string(p.tok);
                    (t[1..t.len() - 1].to_string(), false, first.span)
                }
                Some(p) if p.tok.is_punct(Punct::Lt) => {
                    let mut s = String::new();
                    let mut closed = false;
                    for q in &ex[1..] {
                        if q.tok.is_punct(Punct::Gt) {
                            closed = true;
                            break;
                        }
                        s.push_str(&self.tok_string(q.tok));
                    }
                    if !closed {
                        self.diags.error(first.span, "missing terminating '>' character");
                        return;
                    }
                    (s, true, first.span)
                }
                _ => {
                    self.diags.error(first.span, format!("{directive} expects \"FILENAME\" or <FILENAME>"));
                    return;
                }
            }
        };
        if self.files.len() > self.opts.max_include_depth {
            self.diags.error(span, format!("#include nested depth {} exceeds maximum", self.files.len()));
            return;
        }
        let Some((resolved, origin)) = self.resolve_include(&path, angled, next) else {
            self.diags.error(span, format!("'{path}' file not found"));
            return;
        };
        let system = match origin {
            Origin::SearchPath(n) => self.system_dir[n],
            Origin::Includer => self.files.last().is_some_and(|f| self.system_files.contains(&f.file)),
            Origin::Primary | Origin::Absolute => false,
        };
        // A dependency also when `#pragma once` skips it or reading fails:
        // the directive resolved to this file.
        let new_dependency = self.deps_seen.insert(resolved.clone()).then(|| {
            self.deps.files.push((resolved.clone(), None));
            self.deps.files.len() - 1
        });
        let canonical = std::fs::canonicalize(&resolved).unwrap_or_else(|_| resolved.clone());
        if self.once.contains(&canonical) {
            if let Some(d) = new_dependency {
                self.deps.files[d].1 = self.included.get(&canonical).copied();
            }
            return;
        }
        // Once per spelling, as gcc lists them (not when `#pragma once`
        // skipped it above, as gcc does not list that spelling either).
        if self.included_seen.insert(resolved.as_os_str().to_owned()) {
            self.deps.included.push((resolved.clone(), system));
        }
        let text = match std::fs::read(&resolved) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(s) => s,
                Err(_) => {
                    self.diags.error(span, format!("'{}' is not valid UTF-8", resolved.display()));
                    return;
                }
            },
            Err(e) => {
                self.diags.error(span, format!("cannot read '{}': {e}", resolved.display()));
                return;
            }
        };
        self.include_count += 1;
        if let Some(&first) = self.included.get(&canonical) {
            if self.sm.source(first) != text {
                self.deps.changed_while_reading = true;
            }
        }
        let file = self.sm.add_file(resolved.to_string_lossy().into_owned(), text);
        if let Some(d) = new_dependency {
            self.deps.files[d].1 = Some(file);
        }
        self.included.entry(canonical.clone()).or_insert(file);
        let src = self.sm.source(file).to_owned();
        let toks = Lexer::new(file, &src).tokenize(self.diags);
        if system {
            self.system_files.insert(file);
        }
        self.files.push(FileState { file, path: canonical, dir: spelt_dir(&resolved), origin, toks, idx: 0, conds: Vec::new() });
    }

    /// Find the file an include directive names. Searched: the directory of
    /// the including file as spelt (quoted `#include` only; `FileState::dir`),
    /// then the search path.
    /// `#include_next` (`next`) starts after the search-path entry the
    /// including file was found in, as GCC does: at the start of the search
    /// path for a file found next to its includer, and like `#include` in
    /// the main file and in a file named by an absolute path.
    fn resolve_include(&mut self, name: &str, angled: bool, next: bool) -> Option<(PathBuf, Origin)> {
        if Path::new(name).is_absolute() {
            let p = PathBuf::from(name);
            if p.is_file() {
                return Some((p, Origin::Absolute));
            }
            if self.deps_seen.insert(p.clone()) {
                self.deps.missing.push(p);
            }
            return None;
        }
        let (origin, includer_dir) = match self.files.last() {
            Some(cur) => (cur.origin, Some(cur.dir.clone())),
            None => (Origin::Primary, None),
        };
        let start = match origin {
            _ if !next => None,
            Origin::SearchPath(n) => Some(n + 1),
            Origin::Includer => Some(0),
            Origin::Primary | Origin::Absolute => None,
        };
        let mut candidates: Vec<(PathBuf, Origin)> = Vec::new();
        if start.is_none() && !angled {
            if let Some(dir) = includer_dir {
                candidates.push((dir, Origin::Includer));
            }
        }
        let first = start.unwrap_or(0).min(self.search_path.len());
        candidates.extend(self.search_path[first..].iter().enumerate().map(|(k, d)| (d.clone(), Origin::SearchPath(first + k))));
        for (dir, origin) in candidates {
            let p = dir.join(name);
            if p.is_file() {
                return Some((p, origin));
            }
            // Looked for and not found: recorded, because a file created
            // here later changes what the directive means.
            if self.deps_seen.insert(p.clone()) {
                self.deps.missing.push(p);
            }
        }
        None
    }

    /// Names of all currently defined macros (for `frcc info`/debugging).
    pub fn macro_names(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.macros.keys().map(String::as_str).collect();
        v.sort_unstable();
        v
    }
}

/// `("Mmm dd yyyy", "hh:mm:ss")` for `__DATE__`/`__TIME__`, from the system
/// clock (UTC). Deterministic builds can override via `SOURCE_DATE_EPOCH`.
fn now_strings() -> (String, String) {
    let secs = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
        });
    let days = secs / 86400;
    let rem = secs % 86400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mth = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mth <= 2 { y + 1 } else { y };
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    (format!("{} {:2} {}", MONTHS[(mth - 1) as usize], d, y), format!("{h:02}:{m:02}:{s:02}"))
}

/// Pragmas gcc gives a meaning frcc does not implement (`E0900`): the
/// layout of records (`scalar_storage_order`), the macro table
/// (`push_macro`, `pop_macro`) and symbols (`redefine_extname`).
const UNSUPPORTED_PRAGMAS: &[&str] = &["push_macro", "pop_macro", "redefine_extname", "scalar_storage_order"];


/// Characteristics of `float`, `double` and `long double` (x87 80-bit) on
/// x86-64, as gcc 13 predefines them: gcc's `<float.h>` (found in its
/// internal include directory) is written in terms of these. The `double`
/// limits are plain decimal constants (gcc spells them `((double)…L)`,
/// which would need a `long double` constant); each parses to the same
/// value. The `long double` ones keep their `L` suffix.
const FLOAT_MACROS: &[(&str, &str)] = &[
    ("__FLT_RADIX__", "2"),
    ("__FLT_EVAL_METHOD__", "0"),
    ("__FLT_EVAL_METHOD_TS_18661_3__", "0"),
    ("__DECIMAL_DIG__", "21"),
    ("__FLT_MANT_DIG__", "24"),
    ("__FLT_DIG__", "6"),
    ("__FLT_DECIMAL_DIG__", "9"),
    ("__FLT_MIN_EXP__", "(-125)"),
    ("__FLT_MIN_10_EXP__", "(-37)"),
    ("__FLT_MAX_EXP__", "128"),
    ("__FLT_MAX_10_EXP__", "38"),
    ("__FLT_MAX__", "3.40282346638528859811704183484516925e+38F"),
    ("__FLT_NORM_MAX__", "3.40282346638528859811704183484516925e+38F"),
    ("__FLT_MIN__", "1.17549435082228750796873653722224568e-38F"),
    ("__FLT_EPSILON__", "1.19209289550781250000000000000000000e-7F"),
    ("__FLT_DENORM_MIN__", "1.40129846432481707092372958328991613e-45F"),
    ("__FLT_HAS_DENORM__", "1"),
    ("__FLT_HAS_INFINITY__", "1"),
    ("__FLT_HAS_QUIET_NAN__", "1"),
    ("__FLT_IS_IEC_60559__", "1"),
    ("__DBL_MANT_DIG__", "53"),
    ("__DBL_DIG__", "15"),
    ("__DBL_DECIMAL_DIG__", "17"),
    ("__DBL_MIN_EXP__", "(-1021)"),
    ("__DBL_MIN_10_EXP__", "(-307)"),
    ("__DBL_MAX_EXP__", "1024"),
    ("__DBL_MAX_10_EXP__", "308"),
    ("__DBL_MAX__", "1.79769313486231570814527423731704357e+308"),
    ("__DBL_NORM_MAX__", "1.79769313486231570814527423731704357e+308"),
    ("__DBL_MIN__", "2.22507385850720138309023271733240406e-308"),
    ("__DBL_EPSILON__", "2.22044604925031308084726333618164062e-16"),
    ("__DBL_DENORM_MIN__", "4.94065645841246544176568792868221372e-324"),
    ("__DBL_HAS_DENORM__", "1"),
    ("__DBL_HAS_INFINITY__", "1"),
    ("__DBL_HAS_QUIET_NAN__", "1"),
    ("__DBL_IS_IEC_60559__", "1"),
    ("__LDBL_MANT_DIG__", "64"),
    ("__LDBL_DIG__", "18"),
    ("__LDBL_DECIMAL_DIG__", "21"),
    ("__LDBL_MIN_EXP__", "(-16381)"),
    ("__LDBL_MIN_10_EXP__", "(-4931)"),
    ("__LDBL_MAX_EXP__", "16384"),
    ("__LDBL_MAX_10_EXP__", "4932"),
    ("__LDBL_MAX__", "1.18973149535723176502126385303097021e+4932L"),
    ("__LDBL_NORM_MAX__", "1.18973149535723176502126385303097021e+4932L"),
    ("__LDBL_MIN__", "3.36210314311209350626267781732175260e-4932L"),
    ("__LDBL_EPSILON__", "1.08420217248550443400745280086994171e-19L"),
    ("__LDBL_DENORM_MIN__", "3.64519953188247460252840593361941982e-4951L"),
    ("__LDBL_HAS_DENORM__", "1"),
    ("__LDBL_HAS_INFINITY__", "1"),
    ("__LDBL_HAS_QUIET_NAN__", "1"),
    ("__LDBL_IS_IEC_60559__", "1"),
];

#[cfg(test)]
mod tests;

/// Convenience used by tests and tools: preprocess source text in memory.
pub fn preprocess_str(
    sm: &mut SourceMap,
    diags: &mut Diagnostics,
    opts: &Options,
    name: &str,
    src: &str,
) -> Vec<Token> {
    let file = sm.add_file(name, src);
    Preprocessor::new(sm, diags, opts).preprocess(file, Path::new(name))
}

/// Render a token stream back to text (for `frcc -E` and tests). Tokens are
/// separated by a space where the original had whitespace; lines are kept
/// roughly where the original had them.
pub fn tokens_to_string(sm: &SourceMap, toks: &[Token]) -> String {
    let mut s = String::new();
    let mut prev: Option<(Token, Cow<'_, str>)> = None;
    for t in toks {
        if t.kind == TokenKind::Eof {
            break;
        }
        let text = Lexer::text(sm.source(t.span.file), t.span);
        if let Some((p, p_text)) = &prev {
            if t.at_bol() {
                s.push('\n');
            } else if t.leading_space() {
                s.push(' ');
            } else {
                // Tokens next to each other in a file were read as two
                // already; others (from different macro expansions or
                // arguments) get a space where the text would be read back
                // as other tokens, as gcc's `-E` does: `-NEG` with
                // `#define NEG -1` is `- -1`, not `--1`.
                let adjacent = p.span.file == t.span.file && p.span.end == t.span.start;
                if !adjacent && would_paste(p_text, &text) {
                    s.push(' ');
                }
            }
        }
        s.push_str(&text);
        prev = Some((*t, text));
    }
    s
}

/// The directory of `path` as spelt, as gcc takes it (the text up to the
/// last separator): `inc/` for `inc/g.h`, `./inc/./` for `./inc/./g.h`
/// (`Path::parent` would drop the inner `.`), empty for `x.c` (the
/// current directory). A path that is not UTF-8 falls back to its parent.
fn spelt_dir(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(s) => s.rfind(std::path::is_separator).map_or_else(PathBuf::new, |i| PathBuf::from(&s[..=i])),
        None => path.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf),
    }
}

/// Would the text `a` followed directly by the text `b` be read back as
/// other tokens than `a` and `b` (`-` `-` as `--`, `a` `b` as `ab`, `/` `*`
/// as the start of a comment)?
fn would_paste(a: &str, b: &str) -> bool {
    let joined = format!("{a}{b}");
    let mut diags = Diagnostics::new();
    let toks = Lexer::new(FileId(0), &joined).tokenize(&mut diags);
    let mut toks = toks.iter().filter(|t| !matches!(t.kind, TokenKind::Eof | TokenKind::Newline));
    let same = match (toks.next(), toks.next(), toks.next()) {
        (Some(x), Some(y), None) => x.span.start == 0 && x.span.end as usize == a.len() && y.span.start as usize == a.len() && y.span.end as usize == joined.len(),
        _ => false,
    };
    !same || diags.has_errors()
}

#[allow(dead_code)]
const _: () = assert!(MAX_SYNTH > 0);

// Silence unused warning for Keyword import in non-test builds.
#[allow(dead_code)]
fn _kw(_: Keyword) {}


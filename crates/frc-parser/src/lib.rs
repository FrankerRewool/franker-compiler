//! Recursive-descent parser for C11 producing `frc_ast` trees.
//!
//! Error recovery: parsing functions return `Result<_, ParseError>`; the
//! diagnostic is emitted at the point of failure, and the nearest enclosing
//! statement / declaration synchronizes by skipping to the next `;` or `}`.
//! Repeated errors at the same token are suppressed to avoid cascades.

mod asm;
mod decl;
mod expr;
mod stmt;

use frc_ast::{Interner, Symbol, TranslationUnit};
use frc_diagnostics::{Diagnostics, SourceMap, Span};
use frc_lexer::{Keyword, Lexer, Punct, Token, TokenKind};
use std::collections::HashMap;

/// Marker error: the diagnostic has already been reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseError;

type PResult<T> = Result<T, ParseError>;

/// Maximum nesting depth of a translation unit: the height of the syntax
/// tree of any expression, statement, declarator, initializer or struct
/// body. Exceeding it is an ordinary error.
///
/// The parser, the semantic analysis and IR generation recurse once (a few
/// frames) per tree level; the limit keeps that recursion far below the
/// stack the driver gives a compiler thread, so a deeply nested input
/// cannot overflow the stack and abort a whole (parallel) build.
pub const MAX_NESTING_DEPTH: u32 = 2048;

/// Parse a complete translation unit from a preprocessed token stream.
pub fn parse_translation_unit(
    toks: &[Token],
    sm: &SourceMap,
    diags: &mut Diagnostics,
    interner: &mut Interner,
) -> TranslationUnit {
    let mut p = Parser::new(toks, sm, diags, interner);
    p.translation_unit()
}

#[derive(Debug)]
pub struct Parser<'a> {
    toks: &'a [Token],
    pos: usize,
    sm: &'a SourceMap,
    diags: &'a mut Diagnostics,
    interner: &'a mut Interner,
    /// Scope stack mapping identifiers to "is a typedef name" (false means
    /// an ordinary identifier shadows an outer typedef).
    scopes: Vec<HashMap<Symbol, bool>>,
    last_error_pos: Option<usize>,
    /// Number of syntax errors reported.
    pub error_count: usize,
    /// Current nesting depth (see [`MAX_NESTING_DEPTH`]).
    depth: u32,
    /// Upper bound of the depth of the deepest tree node built since the
    /// innermost enclosing `chain` started.
    peak: u32,
    /// The position right after the last GNU attribute list read (an `asm`
    /// label there follows attributes, which gcc refuses).
    attrs_end: usize,
}

impl<'a> Parser<'a> {
    pub fn new(toks: &'a [Token], sm: &'a SourceMap, diags: &'a mut Diagnostics, interner: &'a mut Interner) -> Self {
        assert!(toks.last().is_some_and(|t| t.kind == TokenKind::Eof), "token stream must end with Eof");
        // `__builtin_va_list` is a type name (the `va_list` of <stdarg.h>).
        let va_list = interner.intern("__builtin_va_list");
        // gcc's predefined `__int128_t` / `__uint128_t` are type names too.
        let i128_t = interner.intern("__int128_t");
        let u128_t = interner.intern("__uint128_t");
        let file_scope = HashMap::from([(va_list, true), (i128_t, true), (u128_t, true)]);
        Self { toks, pos: 0, sm, diags, interner, scopes: vec![file_scope], last_error_pos: None, error_count: 0, depth: 0, peak: 0, attrs_end: usize::MAX }
    }

    // --- token access -----------------------------------------------------

    #[inline]
    fn peek(&self) -> Token {
        self.toks[self.pos.min(self.toks.len() - 1)]
    }

    #[inline]
    fn peek_at(&self, n: usize) -> Token {
        self.toks[(self.pos + n).min(self.toks.len() - 1)]
    }

    #[inline]
    fn at_punct(&self, p: Punct) -> bool {
        self.peek().is_punct(p)
    }

    #[inline]
    fn at_kw(&self, k: Keyword) -> bool {
        self.peek().is_kw(k)
    }

    #[inline]
    fn at_eof(&self) -> bool {
        self.peek().kind == TokenKind::Eof
    }

    #[inline]
    fn bump(&mut self) -> Token {
        let t = self.peek();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn eat_punct(&mut self, p: Punct) -> bool {
        if self.at_punct(p) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, k: Keyword) -> bool {
        if self.at_kw(k) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_punct(&mut self, p: Punct) -> PResult<Token> {
        if self.at_punct(p) {
            Ok(self.bump())
        } else {
            self.error_expected(&format!("'{}'", p.as_str()))
        }
    }

    fn text(&self, t: Token) -> std::borrow::Cow<'a, str> {
        Lexer::text(self.sm.source(t.span.file), t.span)
    }

    /// Span of the previously consumed token.
    fn prev_span(&self) -> Span {
        if self.pos == 0 {
            self.peek().span
        } else {
            self.toks[self.pos - 1].span
        }
    }

    // --- nesting limit ----------------------------------------------------
    //
    // Recursion is counted by `nested`. Loops that build left-deep trees
    // (`a + b + c`, `a.b.c`, `a, b, c`) do not recurse but still make the
    // tree one level taller per iteration, pushing everything parsed so
    // far one level down: `deepen` accounts for that inside a `chain`.

    /// Parse one nesting level deeper.
    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> PResult<T>) -> PResult<T> {
        if self.depth >= MAX_NESTING_DEPTH {
            return self.too_deep();
        }
        self.depth += 1;
        self.peak = self.peak.max(self.depth);
        let r = f(self);
        self.depth -= 1;
        r
    }

    /// Measure the tree built by `f` on its own (`deepen` only pushes down
    /// what `f` has parsed so far).
    fn chain<T>(&mut self, f: impl FnOnce(&mut Self) -> PResult<T>) -> PResult<T> {
        let outer = self.peak;
        self.peak = self.depth;
        let r = f(self);
        self.peak = self.peak.max(outer);
        r
    }

    /// The tree parsed so far in the current `chain` becomes the child of
    /// a new node.
    fn deepen(&mut self) -> PResult<()> {
        if self.peak >= MAX_NESTING_DEPTH {
            return self.too_deep();
        }
        self.peak += 1;
        Ok(())
    }

    /// Report the nesting limit and stop parsing: the rest of the file is
    /// skipped, so the error is reported once instead of cascading through
    /// every enclosing construct (a fatal error, as in other compilers).
    fn too_deep<T>(&mut self) -> PResult<T> {
        let span = self.peek().span;
        let r = self.error(span, format!("nesting is too deep here (the limit is {MAX_NESTING_DEPTH} levels); parsing stops"));
        self.pos = self.toks.len() - 1;
        self.last_error_pos = Some(self.pos);
        r
    }

    // --- diagnostics ------------------------------------------------------

    fn error<T>(&mut self, span: Span, msg: impl Into<String>) -> PResult<T> {
        if self.last_error_pos != Some(self.pos) {
            self.last_error_pos = Some(self.pos);
            self.error_count += 1;
            self.diags.error(span, msg);
        }
        Err(ParseError)
    }

    fn error_expected<T>(&mut self, what: &str) -> PResult<T> {
        let t = self.peek();
        let found = match t.kind {
            TokenKind::Ident => format!("identifier '{}'", self.text(t)),
            TokenKind::Eof => "end of file".to_string(),
            TokenKind::Keyword(k) => format!("'{}'", k.as_str()),
            TokenKind::Punct(p) => format!("'{}'", p.as_str()),
            k => k.describe().to_string(),
        };
        let span = if t.kind == TokenKind::Eof { self.prev_span() } else { t.span };
        self.error(span, format!("expected {what}, found {found}"))
    }

    /// The names of the enclosing function (C11's `__func__`, gcc's
    /// `__FUNCTION__` and `__PRETTY_FUNCTION__`; docs/COMPAT_AUDIT.md §34)
    /// are keywords for gcc: an identifier `t` about to be declared (an
    /// object, function, parameter, member, typedef, enumerator or label)
    /// must not be one of them.
    fn not_a_function_name(&mut self, t: Token) -> PResult<()> {
        let text = self.text(t);
        if matches!(text.as_ref(), "__func__" | "__FUNCTION__" | "__PRETTY_FUNCTION__") {
            return self.error(t.span, format!("'{text}' names the enclosing function and cannot be declared"));
        }
        Ok(())
    }

    /// Skip tokens until a synchronization point. Consumes a `;`, stops
    /// before `}` (unless `consume_brace`), balances nested braces/parens.
    fn synchronize(&mut self, consume_brace: bool) {
        let mut depth_paren = 0i32;
        let mut depth_brace = 0i32;
        loop {
            let t = self.peek();
            match t.kind {
                TokenKind::Eof => return,
                TokenKind::Punct(Punct::Semi) if depth_paren == 0 && depth_brace == 0 => {
                    self.bump();
                    return;
                }
                TokenKind::Punct(Punct::LBrace) => {
                    depth_brace += 1;
                    self.bump();
                }
                TokenKind::Punct(Punct::RBrace) => {
                    if depth_brace == 0 {
                        if consume_brace {
                            self.bump();
                        }
                        return;
                    }
                    depth_brace -= 1;
                    self.bump();
                    if depth_brace == 0 && depth_paren == 0 {
                        return;
                    }
                }
                TokenKind::Punct(Punct::LParen) => {
                    depth_paren += 1;
                    self.bump();
                }
                TokenKind::Punct(Punct::RParen) => {
                    depth_paren = (depth_paren - 1).max(0);
                    self.bump();
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    // --- scopes -----------------------------------------------------------

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn declare_name(&mut self, sym: Symbol, is_typedef: bool) {
        self.scopes.last_mut().expect("scope").insert(sym, is_typedef);
    }

    fn is_typedef_name(&self, sym: Symbol) -> bool {
        for s in self.scopes.iter().rev() {
            if let Some(&t) = s.get(&sym) {
                return t;
            }
        }
        false
    }

    /// Is the current token an identifier naming a typedef in scope?
    fn at_typedef_name(&self) -> bool {
        self.at_typedef_name_at(0)
    }

    fn at_typedef_name_at(&self, n: usize) -> bool {
        let t = self.peek_at(n);
        if t.kind != TokenKind::Ident {
            return false;
        }
        match self.interner.get(&self.text(t)) {
            Some(sym) => self.is_typedef_name(sym),
            None => false,
        }
    }

    fn intern(&mut self, t: Token) -> Symbol {
        let s = self.text(t);
        self.interner.intern(&s)
    }

    // --- top level --------------------------------------------------------

    fn translation_unit(&mut self) -> TranslationUnit {
        let mut tu = TranslationUnit::default();
        while !self.at_eof() {
            let start = self.pos;
            match self.external_declaration() {
                Ok(Some(d)) => tu.decls.push(d),
                Ok(None) => {}
                Err(ParseError) => {
                    self.synchronize(true);
                    if self.pos == start && !self.at_eof() {
                        self.bump();
                    }
                }
            }
        }
        tu
    }
}

#[cfg(test)]
mod tests;

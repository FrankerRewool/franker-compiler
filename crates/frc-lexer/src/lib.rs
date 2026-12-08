//! C11 lexer.
//!
//! Tokens are `Copy` and carry only a [`TokenKind`] and a [`Span`]; the text
//! of identifiers and literals is sliced from the source when needed. The
//! lexer handles translation phases 1-3 (line splicing, comments, tokenization)
//! and emits `Newline` tokens so the preprocessor can see directive
//! boundaries. Literal decoding (phase 7) lives in [`literal`].

pub mod attributes;
pub mod builtins;
pub mod literal;
mod token;

pub use token::{Keyword, Punct, Token, TokenKind};

use frc_diagnostics::{Diagnostics, FileId, Span};
use std::borrow::Cow;

/// Streaming lexer over one source file.
#[derive(Debug)]
pub struct Lexer<'src> {
    src: &'src [u8],
    file: FileId,
    pos: usize,
    at_bol: bool,
}

impl<'src> Lexer<'src> {
    pub fn new(file: FileId, src: &'src str) -> Self {
        Self { src: src.as_bytes(), file, pos: 0, at_bol: true }
    }

    /// Lex the whole file. The last token is always `Eof`.
    pub fn tokenize(mut self, diags: &mut Diagnostics) -> Vec<Token> {
        let mut out = Vec::with_capacity(self.src.len() / 4 + 1);
        loop {
            let t = self.next_token(diags);
            let eof = t.kind == TokenKind::Eof;
            out.push(t);
            if eof {
                break;
            }
        }
        out
    }

    /// Source text of a span, with line splices (`\`-newline) removed.
    pub fn text(src: &'src str, span: Span) -> Cow<'src, str> {
        strip_splices(&src[span.start as usize..span.end as usize])
    }

    #[inline]
    fn byte(&self, off: usize) -> u8 {
        self.src.get(self.pos + off).copied().unwrap_or(0)
    }

    /// Skip a backslash-newline sequence at the cursor, if any. Returns true
    /// if one was skipped.
    #[inline]
    fn skip_splice(&mut self) -> bool {
        if self.byte(0) == b'\\' {
            if self.byte(1) == b'\n' {
                self.pos += 2;
                return true;
            }
            if self.byte(1) == b'\r' && self.byte(2) == b'\n' {
                self.pos += 3;
                return true;
            }
        }
        false
    }

    /// Current byte after splice removal.
    #[inline]
    fn cur(&mut self) -> u8 {
        while self.skip_splice() {}
        self.byte(0)
    }

    /// Byte after the current one, after splice removal.
    fn peek1(&mut self) -> u8 {
        let save = self.pos;
        let _ = self.cur();
        self.pos += 1;
        let b = self.cur();
        self.pos = save;
        b
    }

    #[inline]
    fn bump(&mut self) {
        let _ = self.cur();
        self.pos += 1;
    }

    fn span_from(&self, start: usize) -> Span {
        Span::new(self.file, start as u32, self.pos as u32)
    }

    /// Skips whitespace and comments. Returns `(saw_space, saw_newline)`.
    fn skip_trivia(&mut self, diags: &mut Diagnostics) -> (bool, bool) {
        let mut space = false;
        let mut newline = false;
        loop {
            match self.cur() {
                b' ' | b'\t' | b'\x0b' | b'\x0c' | b'\r' => {
                    space = true;
                    self.bump();
                }
                b'\n' => {
                    // Newline is a token; stop here.
                    newline = true;
                    return (space, newline);
                }
                b'/' if self.peek1() == b'/' => {
                    space = true;
                    while self.cur() != b'\n' && self.pos < self.src.len() {
                        self.bump();
                    }
                }
                b'/' if self.peek1() == b'*' => {
                    space = true;
                    let start = self.pos;
                    self.bump();
                    self.bump();
                    loop {
                        if self.pos >= self.src.len() {
                            diags.error(self.span_from(start), "unterminated /* comment");
                            break;
                        }
                        if self.cur() == b'*' && self.peek1() == b'/' {
                            self.bump();
                            self.bump();
                            break;
                        }
                        self.bump();
                    }
                }
                _ => return (space, newline),
            }
        }
    }

    /// Produce the next token.
    pub fn next_token(&mut self, diags: &mut Diagnostics) -> Token {
        let (space, _) = self.skip_trivia(diags);
        let at_bol = self.at_bol;
        let start = self.pos;
        let c = self.cur();
        if self.pos >= self.src.len() {
            return Token::new(TokenKind::Eof, self.span_from(start), space, at_bol);
        }
        self.at_bol = false;
        let kind = match c {
            b'\n' => {
                self.bump();
                self.at_bol = true;
                TokenKind::Newline
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'$' => {
                // String/char prefixes: L, u, U, u8.
                let p1 = self.peek1();
                if (c == b'L' || c == b'U' || c == b'u') && (p1 == b'"' || p1 == b'\'') {
                    self.bump();
                    return self.lex_quoted(start, space, at_bol, diags);
                }
                if c == b'u' && p1 == b'8' {
                    let save = self.pos;
                    self.bump();
                    self.bump();
                    if self.cur() == b'"' {
                        return self.lex_quoted(start, space, at_bol, diags);
                    }
                    self.pos = save;
                }
                self.lex_ident_or_keyword(start)
            }
            b'0'..=b'9' => self.lex_number(),
            b'.' if self.peek1().is_ascii_digit() => self.lex_number(),
            b'"' | b'\'' => return self.lex_quoted(start, space, at_bol, diags),
            _ => match self.lex_punct() {
                Some(p) => TokenKind::Punct(p),
                None => {
                    // Consume one UTF-8 scalar so we make progress.
                    let s = std::str::from_utf8(&self.src[self.pos..])
                        .ok()
                        .and_then(|s| s.chars().next())
                        .map_or(1, char::len_utf8);
                    self.pos += s;
                    let sp = self.span_from(start);
                    diags.error(sp, format!("unexpected character '{}'", String::from_utf8_lossy(&self.src[start..self.pos])));
                    TokenKind::Unknown
                }
            },
        };
        Token::new(kind, self.span_from(start), space, at_bol)
    }

    fn lex_ident_or_keyword(&mut self, start: usize) -> TokenKind {
        while matches!(self.cur(), b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'$') {
            self.bump();
        }
        let raw = &self.src[start..self.pos];
        // Fast path: no splice inside.
        let kw = if raw.contains(&b'\\') {
            let s = strip_splices(std::str::from_utf8(raw).unwrap_or(""));
            Keyword::from_str(&s)
        } else {
            Keyword::from_bytes(raw)
        };
        kw.map_or(TokenKind::Ident, TokenKind::Keyword)
    }

    /// Lex a pp-number and classify it as integer or floating literal.
    fn lex_number(&mut self) -> TokenKind {
        let is_hex = self.cur() == b'0' && matches!(self.peek1(), b'x' | b'X');
        if is_hex {
            self.bump();
            self.bump();
        }
        let mut is_float = false;
        loop {
            let c = self.cur();
            match c {
                b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                    // Exponent sign handling.
                    let is_exp = if is_hex { matches!(c, b'p' | b'P') } else { matches!(c, b'e' | b'E') };
                    self.bump();
                    if is_exp {
                        is_float = true;
                        if matches!(self.cur(), b'+' | b'-') {
                            self.bump();
                        }
                    }
                }
                b'.' => {
                    is_float = true;
                    self.bump();
                }
                _ => break,
            }
        }
        if is_float {
            TokenKind::FloatLit
        } else {
            TokenKind::IntLit
        }
    }

    /// Lex a string or character literal; the opening quote is at the cursor
    /// (prefix, if any, has already been consumed).
    fn lex_quoted(&mut self, start: usize, space: bool, at_bol: bool, diags: &mut Diagnostics) -> Token {
        let quote = self.cur();
        self.bump();
        loop {
            let c = self.cur();
            if self.pos >= self.src.len() || c == b'\n' {
                let sp = self.span_from(start);
                diags.error(
                    sp,
                    if quote == b'"' { "missing terminating '\"' character" } else { "missing terminating ' character" },
                );
                break;
            }
            self.bump();
            if c == b'\\' {
                // Escape: skip next char whatever it is (so \" does not end).
                if self.pos < self.src.len() && self.cur() != b'\n' {
                    self.bump();
                }
            } else if c == quote {
                break;
            }
        }
        let kind = if quote == b'"' { TokenKind::StrLit } else { TokenKind::CharLit };
        Token::new(kind, self.span_from(start), space, at_bol)
    }

    fn lex_punct(&mut self) -> Option<Punct> {
        use Punct::*;
        let c0 = self.cur();
        let c1 = self.peek1();
        // Longest match first. Three-character punctuators.
        let three = match (c0, c1) {
            (b'.', b'.') | (b'<', b'<') | (b'>', b'>') | (b'%', b':') => {
                let save = self.pos;
                self.bump();
                self.bump();
                let c2 = self.cur();
                let p = match (c0, c1, c2) {
                    (b'.', b'.', b'.') => Some(Ellipsis),
                    (b'<', b'<', b'=') => Some(ShlEq),
                    (b'>', b'>', b'=') => Some(ShrEq),
                    (b'%', b':', b'%') if self.peek1() == b':' => {
                        self.bump();
                        Some(HashHash)
                    }
                    _ => None,
                };
                if p.is_some() {
                    self.bump();
                    return p;
                }
                self.pos = save;
                None
            }
            _ => None,
        };
        if three.is_some() {
            return three;
        }
        let two = match (c0, c1) {
            (b'-', b'>') => Some(Arrow),
            (b'+', b'+') => Some(PlusPlus),
            (b'-', b'-') => Some(MinusMinus),
            (b'<', b'<') => Some(Shl),
            (b'>', b'>') => Some(Shr),
            (b'<', b'=') => Some(Le),
            (b'>', b'=') => Some(Ge),
            (b'=', b'=') => Some(EqEq),
            (b'!', b'=') => Some(Ne),
            (b'&', b'&') => Some(AmpAmp),
            (b'|', b'|') => Some(PipePipe),
            (b'*', b'=') => Some(StarEq),
            (b'/', b'=') => Some(SlashEq),
            (b'%', b'=') => Some(PercentEq),
            (b'+', b'=') => Some(PlusEq),
            (b'-', b'=') => Some(MinusEq),
            (b'&', b'=') => Some(AmpEq),
            (b'^', b'=') => Some(CaretEq),
            (b'|', b'=') => Some(PipeEq),
            (b'#', b'#') => Some(HashHash),
            // Digraphs.
            (b'<', b':') => Some(LBracket),
            (b':', b'>') => Some(RBracket),
            (b'<', b'%') => Some(LBrace),
            (b'%', b'>') => Some(RBrace),
            (b'%', b':') => Some(Hash),
            _ => None,
        };
        if two.is_some() {
            self.bump();
            self.bump();
            return two;
        }
        let one = match c0 {
            b'(' => LParen,
            b')' => RParen,
            b'[' => LBracket,
            b']' => RBracket,
            b'{' => LBrace,
            b'}' => RBrace,
            b'.' => Dot,
            b'&' => Amp,
            b'*' => Star,
            b'+' => Plus,
            b'-' => Minus,
            b'~' => Tilde,
            b'!' => Bang,
            b'/' => Slash,
            b'%' => Percent,
            b'<' => Lt,
            b'>' => Gt,
            b'^' => Caret,
            b'|' => Pipe,
            b'?' => Question,
            b':' => Colon,
            b';' => Semi,
            b'=' => Eq,
            b',' => Comma,
            b'#' => Hash,
            _ => return None,
        };
        self.bump();
        Some(one)
    }
}

/// Remove backslash-newline sequences from a piece of source text.
pub fn strip_splices(s: &str) -> Cow<'_, str> {
    if !s.contains('\\') {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() && b[i + 1] == b'\n' {
            i += 2;
        } else if b[i] == b'\\' && i + 2 < b.len() && b[i + 1] == b'\r' && b[i + 2] == b'\n' {
            i += 3;
        } else {
            out.push(b[i] as char);
            i += 1;
        }
    }
    // The input was valid UTF-8 and we only removed ASCII bytes, but pushing
    // bytes as chars breaks multibyte sequences; rebuild properly.
    if s.is_ascii() {
        Cow::Owned(out)
    } else {
        let mut v = Vec::with_capacity(s.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'\\' && i + 1 < b.len() && b[i + 1] == b'\n' {
                i += 2;
            } else if b[i] == b'\\' && i + 2 < b.len() && b[i + 1] == b'\r' && b[i + 2] == b'\n' {
                i += 3;
            } else {
                v.push(b[i]);
                i += 1;
            }
        }
        Cow::Owned(String::from_utf8(v).expect("removing ASCII bytes keeps UTF-8 valid"))
    }
}

/// Convenience: lex a string into tokens, dropping `Newline`s.
pub fn lex_no_newlines(file: FileId, src: &str, diags: &mut Diagnostics) -> Vec<Token> {
    Lexer::new(file, src)
        .tokenize(diags)
        .into_iter()
        .filter(|t| t.kind != TokenKind::Newline)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use TokenKind as K;

    fn lex(src: &str) -> (Vec<Token>, Diagnostics) {
        let mut d = Diagnostics::new();
        let toks = Lexer::new(FileId(0), src).tokenize(&mut d);
        (toks, d)
    }

    fn kinds(src: &str) -> Vec<TokenKind> {
        let (t, d) = lex(src);
        assert!(!d.has_errors(), "unexpected lex errors");
        t.into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn keywords_and_idents() {
        assert_eq!(
            kinds("int main _Bool foo_1 $x"),
            vec![
                K::Keyword(Keyword::Int),
                K::Ident,
                K::Keyword(Keyword::Bool),
                K::Ident,
                K::Ident,
                K::Eof
            ]
        );
    }

    #[test]
    fn punctuators_longest_match() {
        use Punct::*;
        assert_eq!(
            kinds("a>>=b<<=c...d->e++f--g&&h||i##j<:k:>l<%m%>n%:o"),
            vec![
                K::Ident,
                K::Punct(ShrEq),
                K::Ident,
                K::Punct(ShlEq),
                K::Ident,
                K::Punct(Ellipsis),
                K::Ident,
                K::Punct(Arrow),
                K::Ident,
                K::Punct(PlusPlus),
                K::Ident,
                K::Punct(MinusMinus),
                K::Ident,
                K::Punct(AmpAmp),
                K::Ident,
                K::Punct(PipePipe),
                K::Ident,
                K::Punct(HashHash),
                K::Ident,
                K::Punct(LBracket),
                K::Ident,
                K::Punct(RBracket),
                K::Ident,
                K::Punct(LBrace),
                K::Ident,
                K::Punct(RBrace),
                K::Ident,
                K::Punct(Hash),
                K::Ident,
                K::Eof
            ]
        );
        assert_eq!(kinds("a..b"), vec![K::Ident, K::Punct(Dot), K::Punct(Dot), K::Ident, K::Eof]);
    }

    #[test]
    fn numbers() {
        assert_eq!(
            kinds("0 123 0x1F 0777 10u 10ULL 1.5 .5 1e10 1.e-3 0x1p4 1.5f"),
            vec![
                K::IntLit,
                K::IntLit,
                K::IntLit,
                K::IntLit,
                K::IntLit,
                K::IntLit,
                K::FloatLit,
                K::FloatLit,
                K::FloatLit,
                K::FloatLit,
                K::FloatLit,
                K::FloatLit,
                K::Eof
            ]
        );
        // 0xE+1 is a single pp-number in C (and an invalid literal); we lex
        // it as one token so the literal parser can diagnose it.
        assert_eq!(kinds("0xE1"), vec![K::IntLit, K::Eof]);
    }

    #[test]
    fn strings_chars_and_prefixes() {
        let src = r#""hello" "a\"b" 'c' '\n' L"w" u8"x" u'y'"#;
        let (t, d) = lex(src);
        assert!(!d.has_errors());
        let k: Vec<_> = t.iter().map(|t| t.kind).collect();
        assert_eq!(
            k,
            vec![K::StrLit, K::StrLit, K::CharLit, K::CharLit, K::StrLit, K::StrLit, K::CharLit, K::Eof]
        );
        assert_eq!(&src[t[1].span.start as usize..t[1].span.end as usize], r#""a\"b""#);
        assert_eq!(&src[t[4].span.start as usize..t[4].span.end as usize], r#"L"w""#);
    }

    #[test]
    fn unterminated_string_is_error() {
        let (t, d) = lex("\"abc\nint");
        assert!(d.has_errors());
        assert_eq!(t[0].kind, K::StrLit);
        assert_eq!(t[1].kind, K::Newline);
        assert_eq!(t[2].kind, K::Keyword(Keyword::Int));
    }

    #[test]
    fn comments_and_newlines_and_flags() {
        let (t, d) = lex("a /* x\n y */ b // c\nc");
        assert!(!d.has_errors());
        let k: Vec<_> = t.iter().map(|t| t.kind).collect();
        assert_eq!(k, vec![K::Ident, K::Ident, K::Newline, K::Ident, K::Eof]);
        assert!(t[0].at_bol());
        assert!(!t[0].leading_space());
        assert!(!t[1].at_bol());
        assert!(t[1].leading_space());
        assert!(t[3].at_bol());
    }

    #[test]
    fn unterminated_comment_is_error() {
        let (_, d) = lex("/* oops");
        assert!(d.has_errors());
    }

    #[test]
    fn line_splice() {
        let src = "in\\\nt x\\\ny = 1;";
        let (t, d) = lex(src);
        assert!(!d.has_errors());
        assert_eq!(t[0].kind, K::Keyword(Keyword::Int));
        assert_eq!(t[1].kind, K::Ident);
        assert_eq!(Lexer::text(src, t[1].span), "xy");
    }

    #[test]
    fn unexpected_char() {
        let (t, d) = lex("a @ b");
        assert!(d.has_errors());
        assert_eq!(t[1].kind, K::Unknown);
        assert_eq!(t[2].kind, K::Ident);
    }

    #[test]
    fn hash_at_bol() {
        let (t, _) = lex("#define X 1\nX");
        assert_eq!(t[0].kind, K::Punct(Punct::Hash));
        assert!(t[0].at_bol());
        assert_eq!(t[1].kind, K::Ident);
        assert_eq!(t[4].kind, K::Newline);
        assert!(t[5].at_bol());
    }
}

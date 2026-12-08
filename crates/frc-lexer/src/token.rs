use frc_diagnostics::Span;

/// A lexical token. 12 bytes + flags; `Copy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    flags: u8,
}

const LEADING_SPACE: u8 = 1;
const AT_BOL: u8 = 2;

impl Token {
    pub fn new(kind: TokenKind, span: Span, leading_space: bool, at_bol: bool) -> Self {
        let mut flags = 0;
        if leading_space {
            flags |= LEADING_SPACE;
        }
        if at_bol {
            flags |= AT_BOL;
        }
        Self { kind, span, flags }
    }

    /// Whitespace (or a comment) preceded this token on the same line.
    pub fn leading_space(&self) -> bool {
        self.flags & LEADING_SPACE != 0
    }

    /// First token on its logical line.
    pub fn at_bol(&self) -> bool {
        self.flags & AT_BOL != 0
    }

    pub fn with_flags(mut self, leading_space: bool, at_bol: bool) -> Self {
        self.flags = 0;
        if leading_space {
            self.flags |= LEADING_SPACE;
        }
        if at_bol {
            self.flags |= AT_BOL;
        }
        self
    }

    pub fn is_punct(&self, p: Punct) -> bool {
        self.kind == TokenKind::Punct(p)
    }

    pub fn is_kw(&self, k: Keyword) -> bool {
        self.kind == TokenKind::Keyword(k)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Ident,
    Keyword(Keyword),
    IntLit,
    FloatLit,
    CharLit,
    StrLit,
    Punct(Punct),
    /// Logical end of line (only meaningful to the preprocessor).
    Newline,
    /// Lexically invalid character; a diagnostic was already reported.
    Unknown,
    Eof,
}

impl TokenKind {
    /// Human-readable description for diagnostics.
    pub fn describe(self) -> &'static str {
        match self {
            TokenKind::Ident => "identifier",
            TokenKind::Keyword(k) => k.as_str(),
            TokenKind::IntLit => "integer literal",
            TokenKind::FloatLit => "floating literal",
            TokenKind::CharLit => "character literal",
            TokenKind::StrLit => "string literal",
            TokenKind::Punct(p) => p.as_str(),
            TokenKind::Newline => "end of line",
            TokenKind::Unknown => "invalid character",
            TokenKind::Eof => "end of file",
        }
    }
}

macro_rules! keywords {
    ($($name:ident => $text:literal),* $(,)?) => {
        /// C11 keywords; GNU's `__extension__` and `__attribute__`; and
        /// `__frc_pragma_pack`, `__frc_pragma_weak`,
        /// `__frc_pragma_visibility`: the reserved names with which the
        /// preprocessor passes `#pragma pack(…)`, `#pragma weak …` and
        /// `#pragma GCC visibility …` on to the parser
        /// (docs/COMPAT_AUDIT.md §20, §22).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Keyword { $($name),* }

        impl Keyword {
            pub fn as_str(self) -> &'static str {
                match self { $(Keyword::$name => $text),* }
            }

            pub fn from_str(s: &str) -> Option<Keyword> {
                match s { $($text => Some(Keyword::$name),)* _ => Self::gnu_spelling(s) }
            }

            pub fn from_bytes(s: &[u8]) -> Option<Keyword> {
                std::str::from_utf8(s).ok().and_then(Self::from_str)
            }
        }
    };
}

keywords! {
    Auto => "auto", Break => "break", Case => "case", Char => "char", Const => "const",
    Continue => "continue", Default => "default", Do => "do", Double => "double",
    Else => "else", Enum => "enum", Extern => "extern", Float => "float", For => "for",
    Goto => "goto", If => "if", Inline => "inline", Int => "int", Long => "long",
    Register => "register", Restrict => "restrict", Return => "return", Short => "short",
    Signed => "signed", Sizeof => "sizeof", Static => "static", Struct => "struct",
    Switch => "switch", Typedef => "typedef", Union => "union", Unsigned => "unsigned",
    Void => "void", Volatile => "volatile", While => "while",
    Alignas => "_Alignas", Alignof => "_Alignof", Atomic => "_Atomic", Bool => "_Bool",
    Complex => "_Complex", Generic => "_Generic", Imaginary => "_Imaginary",
    Noreturn => "_Noreturn", StaticAssert => "_Static_assert", ThreadLocal => "_Thread_local",
    Extension => "__extension__",
    // GNU `__thread` (docs/COMPAT_AUDIT.md G10).
    GnuThread => "__thread",
    Attribute => "__attribute__",
    // GNU `typeof(expr | type)` (also `__typeof__`, `__typeof`) and
    // `__auto_type` (docs/COMPAT_AUDIT.md G6).
    Typeof => "typeof",
    AutoType => "__auto_type",
    // GNU `__int128` (with `signed` / `unsigned`; docs/COMPAT_AUDIT.md G8).
    Int128 => "__int128",
    // GNU `__real__ e` / `__imag__ e` (also `__real`, `__imag`): the parts
    // of a complex value (docs/COMPAT_AUDIT.md G13).
    Real => "__real__",
    Imag => "__imag__",
    // GNU `asm` statements and labels (also `__asm__`, `__asm`;
    // docs/COMPAT_AUDIT.md G11).
    Asm => "asm",
    PragmaPack => "__frc_pragma_pack",
    PragmaWeak => "__frc_pragma_weak",
    PragmaVisibility => "__frc_pragma_visibility",
}

impl Keyword {
    /// GNU's other spellings of C keywords (accepted by gcc in every mode:
    /// the names are reserved). The token keeps its spelling in the source.
    fn gnu_spelling(s: &str) -> Option<Keyword> {
        Some(match s {
            "__signed__" | "__signed" => Keyword::Signed,
            "__inline__" | "__inline" => Keyword::Inline,
            "__restrict__" | "__restrict" => Keyword::Restrict,
            "__const__" | "__const" => Keyword::Const,
            "__volatile__" | "__volatile" => Keyword::Volatile,
            "__alignof__" | "__alignof" => Keyword::Alignof,
            "__attribute" => Keyword::Attribute,
            "__typeof__" | "__typeof" => Keyword::Typeof,
            "__asm__" | "__asm" => Keyword::Asm,
            "__complex__" | "__complex" => Keyword::Complex,
            "__real" => Keyword::Real,
            "__imag" => Keyword::Imag,
            _ => return None,
        })
    }
}

macro_rules! puncts {
    ($($name:ident => $text:literal),* $(,)?) => {
        /// C11 punctuators (digraphs are normalized to their primary form).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Punct { $($name),* }

        impl Punct {
            pub fn as_str(self) -> &'static str {
                match self { $(Punct::$name => $text),* }
            }
        }
    };
}

puncts! {
    LParen => "(", RParen => ")", LBracket => "[", RBracket => "]", LBrace => "{", RBrace => "}",
    Dot => ".", Arrow => "->", PlusPlus => "++", MinusMinus => "--", Amp => "&", Star => "*",
    Plus => "+", Minus => "-", Tilde => "~", Bang => "!", Slash => "/", Percent => "%",
    Shl => "<<", Shr => ">>", Lt => "<", Gt => ">", Le => "<=", Ge => ">=", EqEq => "==",
    Ne => "!=", Caret => "^", Pipe => "|", AmpAmp => "&&", PipePipe => "||", Question => "?",
    Colon => ":", Semi => ";", Ellipsis => "...", Eq => "=", StarEq => "*=", SlashEq => "/=",
    PercentEq => "%=", PlusEq => "+=", MinusEq => "-=", ShlEq => "<<=", ShrEq => ">>=",
    AmpEq => "&=", CaretEq => "^=", PipeEq => "|=", Comma => ",", Hash => "#", HashHash => "##",
}

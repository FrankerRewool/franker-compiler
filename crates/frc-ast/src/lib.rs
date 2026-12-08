//! Abstract syntax tree for C.
//!
//! The AST is a faithful, untyped representation of the source. Declarators
//! are kept in their syntactic form (base specifiers + derived declarator
//! chain); turning them into semantic types is the job of `frc-sema`.

mod dump;
mod interner;

pub use dump::dump_tu;

pub use interner::{Interner, Symbol};

use frc_diagnostics::Span;
use frc_lexer::literal::{Encoding, FloatSuffix, IntBase, IntSuffix};

/// An identifier occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ident {
    pub name: Symbol,
    pub span: Span,
}

#[derive(Debug, Default)]
pub struct TranslationUnit {
    pub decls: Vec<ExternalDecl>,
}

#[derive(Debug)]
pub enum ExternalDecl {
    FunctionDef(FunctionDef),
    Declaration(Declaration),
    StaticAssert(StaticAssert),
    PragmaPack(PragmaPack),
    /// `#pragma weak name` / `#pragma weak name = target`.
    PragmaWeak { name: Ident, target: Option<Ident>, span: Span },
    /// `#pragma GCC visibility push(v)` (`Some(v)`) / `pop` (`None`).
    PragmaVisibility { push: Option<(String, Span)>, span: Span },
    /// GNU file-scope `asm("…");` (docs/COMPAT_AUDIT.md G11).
    Asm(Box<AsmStmt>),
}

/// A GNU `asm` statement (docs/COMPAT_AUDIT.md G11): basic (`operands`
/// is `None`: no colon) or extended.
#[derive(Debug)]
pub struct AsmStmt {
    pub volatile: bool,
    pub inline: bool,
    pub goto: bool,
    /// The template (concatenated narrow string literals, no NUL).
    pub template: Vec<u8>,
    pub template_span: Span,
    pub operands: Option<AsmOperands>,
    pub span: Span,
}

#[derive(Debug, Default)]
pub struct AsmOperands {
    pub outputs: Vec<AsmOperand>,
    pub inputs: Vec<AsmOperand>,
    /// Clobber names as written.
    pub clobbers: Vec<(Vec<u8>, Span)>,
    /// `asm goto` labels.
    pub labels: Vec<Ident>,
}

/// `[name] "constraint" (expr)`.
#[derive(Debug)]
pub struct AsmOperand {
    pub name: Option<Ident>,
    pub constraint: Vec<u8>,
    pub constraint_span: Span,
    pub expr: Expr,
}

/// GNU `asm("name")` after a declarator (an assembler name, or the
/// register of a `register` variable).
#[derive(Debug, Clone)]
pub struct AsmLabel {
    pub name: Vec<u8>,
    pub span: Span,
}

/// `#pragma pack(…)` between declarations (the preprocessor passes it on
/// as `__frc_pragma_pack(…)`).
#[derive(Debug, Clone, Copy)]
pub struct PragmaPack {
    pub action: PackAction,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackAction {
    /// `pack(n)`; `pack()` resets (`None`).
    Set(Option<u32>),
    /// `pack(push)`, `pack(push, n)`.
    Push(Option<u32>),
    /// `pack(pop)`.
    Pop,
}

/// One GNU attribute of an `__attribute__((…))` list: `name` or
/// `name(args)`; `name` without the optional surrounding `__`.
#[derive(Debug)]
pub struct Attribute {
    pub name: String,
    pub args: Vec<AttrArg>,
    pub span: Span,
}

#[derive(Debug)]
pub enum AttrArg {
    /// An identifier first argument (`format(printf, 1, 2)`, `mode(DI)`).
    Ident(Ident),
    Expr(Expr),
}

#[derive(Debug)]
pub struct StaticAssert {
    pub cond: Expr,
    pub message: Option<Vec<u8>>,
    pub span: Span,
}

#[derive(Debug)]
pub struct FunctionDef {
    pub specs: DeclSpecs,
    pub declarator: Declarator,
    pub body: Stmt,
    pub span: Span,
}

#[derive(Debug)]
pub struct Declaration {
    pub specs: DeclSpecs,
    pub declarators: Vec<InitDeclarator>,
    pub span: Span,
}

#[derive(Debug)]
pub struct InitDeclarator {
    pub declarator: Declarator,
    /// GNU `asm("label")` (G11).
    pub asm_label: Option<AsmLabel>,
    pub init: Option<Initializer>,
}

#[derive(Debug)]
pub enum Initializer {
    Expr(Expr),
    List(InitList),
}

impl Initializer {
    pub fn span(&self) -> Span {
        match self {
            Initializer::Expr(e) => e.span,
            Initializer::List(l) => l.span,
        }
    }
}

#[derive(Debug)]
pub struct InitList {
    pub items: Vec<DesignatedInit>,
    pub span: Span,
}

#[derive(Debug)]
pub struct DesignatedInit {
    pub designators: Vec<Designator>,
    pub init: Initializer,
}

#[derive(Debug)]
pub enum Designator {
    Index(Expr),
    /// GNU `[first ... last]`: the same initializer for each element.
    IndexRange(Expr, Expr),
    Member(Ident),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageClass {
    Typedef,
    Extern,
    Static,
    Auto,
    Register,
}

/// The thread storage specifier (docs/COMPAT_AUDIT.md G10), kept apart
/// from the storage class it combines with (`static`, `extern`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadSpec {
    /// C11 `_Thread_local`.
    ThreadLocal,
    /// GNU `__thread`.
    GnuThread,
}

impl ThreadSpec {
    pub fn spelling(self) -> &'static str {
        match self {
            ThreadSpec::ThreadLocal => "_Thread_local",
            ThreadSpec::GnuThread => "__thread",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TypeQualifiers {
    pub is_const: bool,
    pub is_volatile: bool,
    pub is_restrict: bool,
    pub is_atomic: bool,
}

impl TypeQualifiers {
    pub fn union(self, o: TypeQualifiers) -> TypeQualifiers {
        TypeQualifiers {
            is_const: self.is_const || o.is_const,
            is_volatile: self.is_volatile || o.is_volatile,
            is_restrict: self.is_restrict || o.is_restrict,
            is_atomic: self.is_atomic || o.is_atomic,
        }
    }

    pub fn is_empty(self) -> bool {
        self == TypeQualifiers::default()
    }
}

/// Declaration specifiers: storage class, type specifiers, qualifiers and
/// function specifiers, in any order as C allows.
#[derive(Debug)]
pub struct DeclSpecs {
    pub storage: Option<(StorageClass, Span)>,
    /// `_Thread_local` / `__thread`, with or without `static`/`extern`.
    pub thread: Option<(ThreadSpec, Span)>,
    pub type_specs: Vec<TypeSpec>,
    pub qualifiers: TypeQualifiers,
    pub is_inline: bool,
    pub is_noreturn: bool,
    pub alignas: Option<Box<Expr>>,
    /// GNU attributes among the specifiers (they belong to the declared
    /// entities, not to a struct defined in the specifiers).
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

impl DeclSpecs {
    pub fn empty(span: Span) -> Self {
        Self {
            storage: None,
            thread: None,
            type_specs: Vec::new(),
            qualifiers: TypeQualifiers::default(),
            is_inline: false,
            is_noreturn: false,
            alignas: None,
            attrs: Vec::new(),
            span,
        }
    }
}

#[derive(Debug)]
pub enum TypeSpec {
    Void(Span),
    Char(Span),
    Short(Span),
    Int(Span),
    Long(Span),
    Float(Span),
    Double(Span),
    Signed(Span),
    Unsigned(Span),
    Bool(Span),
    Complex(Span),
    Struct(StructSpec),
    Union(StructSpec),
    Enum(EnumSpec),
    TypedefName(Ident),
    /// GNU `typeof(expression)` / `typeof(type-name)`.
    Typeof(TypeofSpec),
    /// GNU `__auto_type`: the declared object has the type of its
    /// initializer.
    AutoType(Span),
    /// GNU `__int128` (with `signed` / `unsigned`).
    Int128(Span),
    /// C11 `_Atomic(type-name)`.
    Atomic(Box<TypeName>, Span),
}

/// The operand of GNU `typeof`.
#[derive(Debug)]
pub struct TypeofSpec {
    pub arg: TypeofArg,
    pub span: Span,
}

#[derive(Debug)]
pub enum TypeofArg {
    Type(Box<TypeName>),
    /// Not evaluated: only its type matters.
    Expr(Box<Expr>),
}

impl TypeSpec {
    pub fn span(&self) -> Span {
        match self {
            TypeSpec::Void(s)
            | TypeSpec::Char(s)
            | TypeSpec::Short(s)
            | TypeSpec::Int(s)
            | TypeSpec::Long(s)
            | TypeSpec::Float(s)
            | TypeSpec::Double(s)
            | TypeSpec::Signed(s)
            | TypeSpec::Unsigned(s)
            | TypeSpec::Bool(s)
            | TypeSpec::Complex(s)
            | TypeSpec::Int128(s)
            | TypeSpec::AutoType(s) => *s,
            TypeSpec::Struct(s) | TypeSpec::Union(s) => s.span,
            TypeSpec::Enum(e) => e.span,
            TypeSpec::TypedefName(i) => i.span,
            TypeSpec::Typeof(t) => t.span,
            TypeSpec::Atomic(_, s) => *s,
        }
    }
}

#[derive(Debug)]
pub struct StructSpec {
    pub name: Option<Ident>,
    /// `None` for a forward reference `struct S`.
    pub members: Option<Vec<StructMemberDecl>>,
    /// Attributes after the keyword and after the closing brace.
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug)]
pub struct StructMemberDecl {
    pub specs: DeclSpecs,
    pub declarators: Vec<StructDeclarator>,
    pub span: Span,
}

#[derive(Debug)]
pub struct StructDeclarator {
    /// `None` only for an anonymous bit-field (`int : 3`).
    pub declarator: Option<Declarator>,
    pub bit_width: Option<Expr>,
    /// Attributes after the bit-field width.
    pub attrs: Vec<Attribute>,
}

#[derive(Debug)]
pub struct EnumSpec {
    pub name: Option<Ident>,
    pub enumerators: Option<Vec<Enumerator>>,
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Enumerator {
    pub name: Ident,
    pub value: Option<Expr>,
}

/// A declarator: optional identifier plus a chain of derived-type
/// constructors. `derived[0]` applies directly to the name: for
/// `int *a[10]`, `derived == [Array(10), Pointer]` and the type of `a` is
/// "array of 10 pointers to int".
#[derive(Debug)]
pub struct Declarator {
    pub name: Option<Ident>,
    pub derived: Vec<DerivedDecl>,
    /// Attributes before and after the declarator (of the declared entity).
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

impl Declarator {
    pub fn is_abstract(&self) -> bool {
        self.name.is_none()
    }

    /// True if the outermost derivation is a function (i.e. this declares a
    /// function, not a pointer to one).
    pub fn is_function(&self) -> bool {
        matches!(self.derived.first(), Some(DerivedDecl::Function(_)))
    }
}

#[derive(Debug)]
pub enum DerivedDecl {
    Pointer(TypeQualifiers),
    Array(ArrayDecl),
    Function(FunctionDecl),
}

#[derive(Debug)]
pub struct ArrayDecl {
    pub size: Option<Expr>,
    pub qualifiers: TypeQualifiers,
    pub is_static: bool,
    /// `[*]` in a prototype.
    pub is_star: bool,
    pub span: Span,
}

#[derive(Debug)]
pub struct FunctionDecl {
    pub params: Vec<ParamDecl>,
    pub variadic: bool,
    /// `false` for the K&R style `f()` with an empty parameter list.
    pub has_prototype: bool,
    pub span: Span,
}

#[derive(Debug)]
pub struct ParamDecl {
    pub specs: DeclSpecs,
    pub declarator: Declarator,
    pub span: Span,
}

/// `type-name` as used in casts, `sizeof`, compound literals.
#[derive(Debug)]
pub struct TypeName {
    pub specs: DeclSpecs,
    pub declarator: Declarator,
    pub span: Span,
}

#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum ExprKind {
    /// `imaginary`: a GNU imaginary constant (`2i`; G13).
    IntLit { value: u64, suffix: IntSuffix, base: IntBase, imaginary: bool },
    /// `long`: the `long double` value of a literal with an `L` suffix.
    /// `imaginary`: a GNU imaginary constant (`1.0iF`; G13).
    FloatLit { value: f64, suffix: FloatSuffix, long: Option<frc_lexer::literal::F80>, imaginary: bool },
    CharLit { value: i64, encoding: Encoding },
    /// Concatenated string literal bytes without the terminating NUL.
    StrLit(Vec<u8>),
    Ident(Ident),
    Unary(UnaryOp, Box<Expr>),
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    /// `lhs op= rhs`; `None` for plain assignment.
    Assign(Option<BinaryOp>, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Member { base: Box<Expr>, member: Ident, arrow: bool },
    Cast(Box<TypeName>, Box<Expr>),
    SizeofExpr(Box<Expr>),
    SizeofType(Box<TypeName>),
    /// `__builtin_va_arg(ap, type)` (what `<stdarg.h>`'s `va_arg` expands to).
    VaArg(Box<Expr>, Box<TypeName>),
    AlignofType(Box<TypeName>),
    /// GNU `__alignof__ expr` / `__alignof__(expr)` (gcc also accepts
    /// `_Alignof(expr)`): the alignment of the expression's type.
    AlignofExpr(Box<Expr>),
    Comma(Box<Expr>, Box<Expr>),
    CompoundLiteral(Box<TypeName>, InitList),
    /// GNU `x ?: y`: `x` is evaluated once, and is the result when nonzero.
    Elvis(Box<Expr>, Box<Expr>),
    /// GNU statement expression `({ ...; value; })`; always a compound
    /// statement.
    StmtExpr(Box<Stmt>),
    /// GNU `&&label`: the address of a label (type `void *`).
    LabelAddr(Ident),
    /// `__builtin_offsetof(type, member-designator)` (type `size_t`).
    OffsetOf(Box<TypeName>, Vec<OffsetStep>),
    /// `__builtin_types_compatible_p(type, type)`.
    TypesCompatible(Box<TypeName>, Box<TypeName>),
}

/// One step of the designator of `__builtin_offsetof`: `.member` (the
/// first one without the dot) or `[index]`.
#[derive(Debug)]
pub enum OffsetStep {
    Member(Ident),
    Index(Expr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Plus,
    Neg,
    Not,
    BitNot,
    Deref,
    AddrOf,
    PreInc,
    PreDec,
    PostInc,
    PostDec,
    /// GNU `__real__ e` / `__imag__ e` (G13).
    Real,
    Imag,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Shl,
    Shr,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    BitAnd,
    BitXor,
    BitOr,
    LogAnd,
    LogOr,
}

impl BinaryOp {
    pub fn as_str(self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Rem => "%",
            BinaryOp::Shl => "<<",
            BinaryOp::Shr => ">>",
            BinaryOp::Lt => "<",
            BinaryOp::Gt => ">",
            BinaryOp::Le => "<=",
            BinaryOp::Ge => ">=",
            BinaryOp::Eq => "==",
            BinaryOp::Ne => "!=",
            BinaryOp::BitAnd => "&",
            BinaryOp::BitXor => "^",
            BinaryOp::BitOr => "|",
            BinaryOp::LogAnd => "&&",
            BinaryOp::LogOr => "||",
        }
    }

    pub fn is_comparison(self) -> bool {
        matches!(self, BinaryOp::Lt | BinaryOp::Gt | BinaryOp::Le | BinaryOp::Ge | BinaryOp::Eq | BinaryOp::Ne)
    }
}

#[derive(Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug)]
pub enum StmtKind {
    /// Expression statement; `None` is the empty statement `;`.
    Expr(Option<Expr>),
    Compound(Vec<BlockItem>),
    If { cond: Expr, then: Box<Stmt>, els: Option<Box<Stmt>> },
    While { cond: Expr, body: Box<Stmt> },
    DoWhile { body: Box<Stmt>, cond: Expr },
    For { init: Option<ForInit>, cond: Option<Expr>, step: Option<Expr>, body: Box<Stmt> },
    Switch { cond: Expr, body: Box<Stmt> },
    /// `case value:`; GNU `case value ... end:` has `end`.
    Case { value: Expr, end: Option<Expr>, body: Box<Stmt> },
    Default(Box<Stmt>),
    Return(Option<Expr>),
    Break,
    Continue,
    Goto(Ident),
    /// GNU computed goto: `goto *expr;`.
    GotoIndirect(Expr),
    /// GNU `asm` statement (G11).
    Asm(Box<AsmStmt>),
    Label { name: Ident, body: Box<Stmt> },
}

#[derive(Debug)]
pub enum BlockItem {
    Decl(Declaration),
    Stmt(Stmt),
    StaticAssert(StaticAssert),
    PragmaPack(PragmaPack),
}

#[derive(Debug)]
pub enum ForInit {
    Decl(Declaration),
    Expr(Expr),
}

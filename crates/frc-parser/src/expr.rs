//! Expressions: precedence climbing for binary operators, recursive descent
//! for the rest.

use crate::{PResult, Parser};
use frc_ast::*;
use frc_lexer::literal;
use frc_lexer::{Keyword, Punct, Token, TokenKind};

fn binary_op(p: Punct) -> Option<(BinaryOp, u8)> {
    Some(match p {
        Punct::PipePipe => (BinaryOp::LogOr, 1),
        Punct::AmpAmp => (BinaryOp::LogAnd, 2),
        Punct::Pipe => (BinaryOp::BitOr, 3),
        Punct::Caret => (BinaryOp::BitXor, 4),
        Punct::Amp => (BinaryOp::BitAnd, 5),
        Punct::EqEq => (BinaryOp::Eq, 6),
        Punct::Ne => (BinaryOp::Ne, 6),
        Punct::Lt => (BinaryOp::Lt, 7),
        Punct::Gt => (BinaryOp::Gt, 7),
        Punct::Le => (BinaryOp::Le, 7),
        Punct::Ge => (BinaryOp::Ge, 7),
        Punct::Shl => (BinaryOp::Shl, 8),
        Punct::Shr => (BinaryOp::Shr, 8),
        Punct::Plus => (BinaryOp::Add, 9),
        Punct::Minus => (BinaryOp::Sub, 9),
        Punct::Star => (BinaryOp::Mul, 10),
        Punct::Slash => (BinaryOp::Div, 10),
        Punct::Percent => (BinaryOp::Rem, 10),
        _ => return None,
    })
}

fn assign_op(p: Punct) -> Option<Option<BinaryOp>> {
    Some(match p {
        Punct::Eq => None,
        Punct::StarEq => Some(BinaryOp::Mul),
        Punct::SlashEq => Some(BinaryOp::Div),
        Punct::PercentEq => Some(BinaryOp::Rem),
        Punct::PlusEq => Some(BinaryOp::Add),
        Punct::MinusEq => Some(BinaryOp::Sub),
        Punct::ShlEq => Some(BinaryOp::Shl),
        Punct::ShrEq => Some(BinaryOp::Shr),
        Punct::AmpEq => Some(BinaryOp::BitAnd),
        Punct::CaretEq => Some(BinaryOp::BitXor),
        Punct::PipeEq => Some(BinaryOp::BitOr),
        _ => return None,
    })
}

impl Parser<'_> {
    /// expression: assignment-expression (',' assignment-expression)*
    pub(crate) fn expression(&mut self) -> PResult<Expr> {
        self.chain(|p| {
            let mut e = p.assignment_expression()?;
            while p.eat_punct(Punct::Comma) {
                p.deepen()?;
                let rhs = p.nested(Self::assignment_expression)?;
                let span = e.span.to(rhs.span);
                e = Expr { kind: ExprKind::Comma(Box::new(e), Box::new(rhs)), span };
            }
            Ok(e)
        })
    }

    pub(crate) fn constant_expression(&mut self) -> PResult<Expr> {
        self.conditional_expression()
    }

    pub(crate) fn assignment_expression(&mut self) -> PResult<Expr> {
        self.chain(|p| {
            let lhs = p.conditional_expression()?;
            if let TokenKind::Punct(punct) = p.peek().kind {
                if let Some(op) = assign_op(punct) {
                    p.bump();
                    p.deepen()?;
                    let rhs = p.nested(Self::assignment_expression)?;
                    let span = lhs.span.to(rhs.span);
                    return Ok(Expr { kind: ExprKind::Assign(op, Box::new(lhs), Box::new(rhs)), span });
                }
            }
            Ok(lhs)
        })
    }

    fn conditional_expression(&mut self) -> PResult<Expr> {
        self.chain(|p| {
            let cond = p.binary_expression(1)?;
            if p.eat_punct(Punct::Question) {
                p.deepen()?;
                if p.eat_punct(Punct::Colon) {
                    // GNU `cond ?: other`.
                    let b = p.nested(Self::conditional_expression)?;
                    let span = cond.span.to(b.span);
                    return Ok(Expr { kind: ExprKind::Elvis(Box::new(cond), Box::new(b)), span });
                }
                let a = p.nested(Self::expression)?;
                p.expect_punct(Punct::Colon)?;
                let b = p.nested(Self::conditional_expression)?;
                let span = cond.span.to(b.span);
                return Ok(Expr { kind: ExprKind::Cond(Box::new(cond), Box::new(a), Box::new(b)), span });
            }
            Ok(cond)
        })
    }

    fn binary_expression(&mut self, min_prec: u8) -> PResult<Expr> {
        self.chain(|p| {
            let mut lhs = p.cast_expression()?;
            loop {
                let TokenKind::Punct(punct) = p.peek().kind else { break };
                let Some((op, prec)) = binary_op(punct) else { break };
                if prec < min_prec {
                    break;
                }
                p.bump();
                p.deepen()?;
                let rhs = p.nested(|p| p.binary_expression(prec + 1))?;
                let span = lhs.span.to(rhs.span);
                lhs = Expr { kind: ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)), span };
            }
            Ok(lhs)
        })
    }

    /// Every operand of every operator goes through here, so this is where
    /// the recursion of the expression grammar is counted.
    fn cast_expression(&mut self) -> PResult<Expr> {
        self.nested(|p| p.chain(Self::cast_expression_unlimited))
    }

    fn cast_expression_unlimited(&mut self) -> PResult<Expr> {
        if self.at_punct(Punct::LParen) && self.at_type_name_start_at(1) {
            let start = self.bump().span;
            let tn = self.type_name()?;
            self.expect_punct(Punct::RParen)?;
            if self.at_punct(Punct::LBrace) {
                return self.compound_literal_operand(start, tn);
            }
            let operand = self.cast_expression()?;
            let span = start.to(operand.span);
            return Ok(Expr { kind: ExprKind::Cast(Box::new(tn), Box::new(operand)), span });
        }
        self.unary_expression()
    }

    fn at_type_name_start_at(&self, n: usize) -> bool {
        let t = self.peek_at(n);
        match t.kind {
            TokenKind::Keyword(k) => matches!(
                k,
                Keyword::Const
                    | Keyword::Volatile
                    | Keyword::Restrict
                    | Keyword::Atomic
                    | Keyword::Void
                    | Keyword::Char
                    | Keyword::Short
                    | Keyword::Int
                    | Keyword::Long
                    | Keyword::Float
                    | Keyword::Double
                    | Keyword::Signed
                    | Keyword::Unsigned
                    | Keyword::Bool
                    | Keyword::Complex
                    | Keyword::Imaginary
                    | Keyword::Struct
                    | Keyword::Union
                    | Keyword::Enum
                    | Keyword::Typeof
                    | Keyword::Int128
            ),
            TokenKind::Ident => self.at_typedef_name_at(n),
            _ => false,
        }
    }

    fn unary_expression(&mut self) -> PResult<Expr> {
        let t = self.peek();
        let (op, is_cast_operand) = match t.kind {
            TokenKind::Punct(Punct::PlusPlus) => (UnaryOp::PreInc, false),
            TokenKind::Punct(Punct::MinusMinus) => (UnaryOp::PreDec, false),
            TokenKind::Punct(Punct::Amp) => (UnaryOp::AddrOf, true),
            TokenKind::Punct(Punct::Star) => (UnaryOp::Deref, true),
            TokenKind::Punct(Punct::Plus) => (UnaryOp::Plus, true),
            TokenKind::Punct(Punct::Minus) => (UnaryOp::Neg, true),
            TokenKind::Punct(Punct::Tilde) => (UnaryOp::BitNot, true),
            TokenKind::Punct(Punct::Bang) => (UnaryOp::Not, true),
            // GNU `__real__ cast-expression`, `__imag__ cast-expression`.
            TokenKind::Keyword(Keyword::Real) => (UnaryOp::Real, true),
            TokenKind::Keyword(Keyword::Imag) => (UnaryOp::Imag, true),
            TokenKind::Keyword(Keyword::Sizeof) => {
                self.bump();
                if self.at_punct(Punct::LParen) && self.at_type_name_start_at(1) {
                    let start = self.bump().span;
                    let tn = self.type_name()?;
                    self.expect_punct(Punct::RParen)?;
                    // `sizeof (T){…}`: the operand is a compound literal.
                    if self.at_punct(Punct::LBrace) {
                        let lit = self.compound_literal_operand(start, tn)?;
                        let span = t.span.to(lit.span);
                        return Ok(Expr { kind: ExprKind::SizeofExpr(Box::new(lit)), span });
                    }
                    let span = t.span.to(self.prev_span());
                    return Ok(Expr { kind: ExprKind::SizeofType(Box::new(tn)), span });
                }
                let e = self.nested(Self::unary_expression)?;
                let span = t.span.to(e.span);
                return Ok(Expr { kind: ExprKind::SizeofExpr(Box::new(e)), span });
            }
            TokenKind::Keyword(Keyword::Alignof) => {
                self.bump();
                if self.at_punct(Punct::LParen) && self.at_type_name_start_at(1) {
                    let start = self.bump().span;
                    let tn = self.type_name()?;
                    self.expect_punct(Punct::RParen)?;
                    if self.at_punct(Punct::LBrace) {
                        let lit = self.compound_literal_operand(start, tn)?;
                        let span = t.span.to(lit.span);
                        return Ok(Expr { kind: ExprKind::AlignofExpr(Box::new(lit)), span });
                    }
                    let span = t.span.to(self.prev_span());
                    return Ok(Expr { kind: ExprKind::AlignofType(Box::new(tn)), span });
                }
                // GNU: `__alignof__ expr` (gcc also takes `_Alignof(expr)`).
                let e = self.nested(Self::unary_expression)?;
                let span = t.span.to(e.span);
                return Ok(Expr { kind: ExprKind::AlignofExpr(Box::new(e)), span });
            }
            TokenKind::Keyword(Keyword::Extension) => {
                // GNU `__extension__ cast-expression`: only silences
                // -pedantic in gcc.
                self.bump();
                return self.cast_expression();
            }
            TokenKind::Punct(Punct::AmpAmp) => {
                // GNU `&&label`: the address of a label.
                self.bump();
                let l = self.peek();
                if l.kind != TokenKind::Ident {
                    return self.error_expected("label name after '&&'");
                }
                self.bump();
                let label = Ident { name: self.intern(l), span: l.span };
                return Ok(Expr { kind: ExprKind::LabelAddr(label), span: t.span.to(l.span) });
            }
            _ => return self.postfix_expression(),
        };
        self.bump();
        let operand = if is_cast_operand { self.cast_expression()? } else { self.nested(Self::unary_expression)? };
        let span = t.span.to(operand.span);
        Ok(Expr { kind: ExprKind::Unary(op, Box::new(operand)), span })
    }

    /// The compound literal `(T){…}` and its postfix operators, from the
    /// `{` after `(T)` (`start`: the `(`).
    fn compound_literal_operand(&mut self, start: frc_diagnostics::Span, tn: TypeName) -> PResult<Expr> {
        let list = self.initializer_list()?;
        let span = start.to(self.prev_span());
        let lit = Expr { kind: ExprKind::CompoundLiteral(Box::new(tn), list), span };
        self.postfix_suffixes(lit)
    }

    fn postfix_expression(&mut self) -> PResult<Expr> {
        let primary = self.primary_expression()?;
        self.postfix_suffixes(primary)
    }

    fn postfix_suffixes(&mut self, mut e: Expr) -> PResult<Expr> {
        loop {
            let t = self.peek();
            match t.kind {
                TokenKind::Punct(Punct::LBracket) => {
                    self.bump();
                    self.deepen()?;
                    let idx = self.nested(Self::expression)?;
                    self.expect_punct(Punct::RBracket)?;
                    let span = e.span.to(self.prev_span());
                    e = Expr { kind: ExprKind::Index(Box::new(e), Box::new(idx)), span };
                }
                TokenKind::Punct(Punct::LParen) => {
                    self.bump();
                    self.deepen()?;
                    let mut args = Vec::new();
                    if !self.at_punct(Punct::RParen) {
                        loop {
                            args.push(self.nested(Self::assignment_expression)?);
                            if !self.eat_punct(Punct::Comma) {
                                break;
                            }
                        }
                    }
                    self.expect_punct(Punct::RParen)?;
                    let span = e.span.to(self.prev_span());
                    e = Expr { kind: ExprKind::Call(Box::new(e), args), span };
                }
                TokenKind::Punct(Punct::Dot | Punct::Arrow) => {
                    self.bump();
                    self.deepen()?;
                    let arrow = t.is_punct(Punct::Arrow);
                    let m = self.peek();
                    if m.kind != TokenKind::Ident {
                        return self.error_expected("member name");
                    }
                    self.bump();
                    let member = Ident { name: self.intern(m), span: m.span };
                    let span = e.span.to(m.span);
                    e = Expr { kind: ExprKind::Member { base: Box::new(e), member, arrow }, span };
                }
                TokenKind::Punct(Punct::PlusPlus) => {
                    self.bump();
                    self.deepen()?;
                    let span = e.span.to(t.span);
                    e = Expr { kind: ExprKind::Unary(UnaryOp::PostInc, Box::new(e)), span };
                }
                TokenKind::Punct(Punct::MinusMinus) => {
                    self.bump();
                    self.deepen()?;
                    let span = e.span.to(t.span);
                    e = Expr { kind: ExprKind::Unary(UnaryOp::PostDec, Box::new(e)), span };
                }
                _ => return Ok(e),
            }
        }
    }

    fn primary_expression(&mut self) -> PResult<Expr> {
        let t = self.peek();
        match t.kind {
            TokenKind::Ident => {
                self.bump();
                let name = self.intern(t);
                if self.at_punct(Punct::LParen) && self.interner.resolve(name) == "__builtin_va_arg" {
                    // `__builtin_va_arg(ap, type-name)`.
                    self.bump();
                    let ap = self.nested(Self::assignment_expression)?;
                    self.expect_punct(Punct::Comma)?;
                    let tn = self.type_name()?;
                    self.expect_punct(Punct::RParen)?;
                    let span = t.span.to(self.prev_span());
                    return Ok(Expr { kind: ExprKind::VaArg(Box::new(ap), Box::new(tn)), span });
                }
                if self.at_punct(Punct::LParen) && self.interner.resolve(name) == "__builtin_types_compatible_p" {
                    // `__builtin_types_compatible_p(type-name, type-name)`.
                    self.bump();
                    let a = self.nested(Self::type_name)?;
                    self.expect_punct(Punct::Comma)?;
                    let b = self.nested(Self::type_name)?;
                    self.expect_punct(Punct::RParen)?;
                    let span = t.span.to(self.prev_span());
                    return Ok(Expr { kind: ExprKind::TypesCompatible(Box::new(a), Box::new(b)), span });
                }
                if self.at_punct(Punct::LParen) && self.interner.resolve(name) == "__builtin_offsetof" {
                    // `__builtin_offsetof(type-name, member-designator)`.
                    self.bump();
                    let tn = self.nested(Self::type_name)?;
                    self.expect_punct(Punct::Comma)?;
                    let mut steps = Vec::new();
                    let first = self.peek();
                    if first.kind != TokenKind::Ident {
                        return self.error_expected("member name in 'offsetof'");
                    }
                    self.bump();
                    steps.push(OffsetStep::Member(Ident { name: self.intern(first), span: first.span }));
                    loop {
                        if self.eat_punct(Punct::Dot) {
                            let m = self.peek();
                            if m.kind != TokenKind::Ident {
                                return self.error_expected("member name after '.'");
                            }
                            self.bump();
                            steps.push(OffsetStep::Member(Ident { name: self.intern(m), span: m.span }));
                        } else if self.eat_punct(Punct::LBracket) {
                            let e = self.nested(Self::expression)?;
                            self.expect_punct(Punct::RBracket)?;
                            steps.push(OffsetStep::Index(e));
                        } else {
                            break;
                        }
                    }
                    self.expect_punct(Punct::RParen)?;
                    let span = t.span.to(self.prev_span());
                    return Ok(Expr { kind: ExprKind::OffsetOf(Box::new(tn), steps), span });
                }
                Ok(Expr { kind: ExprKind::Ident(Ident { name, span: t.span }), span: t.span })
            }
            TokenKind::IntLit => {
                self.bump();
                let text = self.text(t);
                match literal::parse_int(&text) {
                    Ok(l) => Ok(Expr { kind: ExprKind::IntLit { value: l.value, suffix: l.suffix, base: l.base, imaginary: l.imaginary }, span: t.span }),
                    Err(m) => self.error(t.span, m),
                }
            }
            TokenKind::FloatLit => {
                self.bump();
                let text = self.text(t);
                match literal::parse_float(&text) {
                    Ok(l) => Ok(Expr { kind: ExprKind::FloatLit { value: l.value, suffix: l.suffix, long: l.long, imaginary: l.imaginary }, span: t.span }),
                    Err(m) => self.error(t.span, m),
                }
            }
            TokenKind::CharLit => {
                self.bump();
                let text = self.text(t);
                match literal::parse_char(&text) {
                    Ok((encoding, value)) => Ok(Expr { kind: ExprKind::CharLit { value, encoding }, span: t.span }),
                    Err(m) => self.error(t.span, m),
                }
            }
            TokenKind::StrLit => {
                let start = t.span;
                let bytes = self.string_literal()?;
                Ok(Expr { kind: ExprKind::StrLit(bytes), span: start.to(self.prev_span()) })
            }
            TokenKind::Punct(Punct::LParen) if self.peek_at(1).is_punct(Punct::LBrace) => {
                // GNU statement expression `({ ...; value; })`.
                self.bump();
                let body = self.nested(|p| p.compound_statement(true))?;
                self.expect_punct(Punct::RParen)?;
                let span = t.span.to(self.prev_span());
                Ok(Expr { kind: ExprKind::StmtExpr(Box::new(body)), span })
            }
            TokenKind::Punct(Punct::LParen) => {
                self.bump();
                let mut e = self.expression()?;
                self.expect_punct(Punct::RParen)?;
                e.span = t.span.to(self.prev_span());
                Ok(e)
            }
            TokenKind::Keyword(Keyword::Generic) => self.error(t.span, "_Generic is not supported yet"),
            _ => self.error_expected("expression"),
        }
    }

    /// One or more adjacent string literals, concatenated (phase 6).
    pub(crate) fn string_literal(&mut self) -> PResult<Vec<u8>> {
        let mut out = Vec::new();
        let mut any = false;
        while self.peek().kind == TokenKind::StrLit {
            let t: Token = self.bump();
            let text = self.text(t);
            match literal::parse_string(&text) {
                Ok((_, bytes)) => out.extend(bytes),
                Err(m) => return self.error(t.span, m),
            }
            any = true;
        }
        if !any {
            return self.error_expected("string literal");
        }
        Ok(out)
    }
}

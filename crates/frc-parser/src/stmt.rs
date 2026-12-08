//! Statements.

use crate::{PResult, ParseError, Parser};
use frc_ast::*;
use frc_lexer::{Keyword, Punct, TokenKind};

impl Parser<'_> {
    /// Compound statement. `new_scope` controls whether a parser scope is
    /// pushed (function bodies share the parameter scope).
    pub(crate) fn compound_statement(&mut self, new_scope: bool) -> PResult<Stmt> {
        let open = self.expect_punct(Punct::LBrace)?.span;
        if new_scope {
            self.push_scope();
        }
        let mut items = Vec::new();
        while !self.at_punct(Punct::RBrace) && !self.at_eof() {
            let start = self.pos;
            if self.at_kw(Keyword::Extension) && !self.peek_at(1).is_punct(Punct::LParen) {
                // `__extension__ int x;` (`__extension__ (expr)` is an
                // expression statement: the unary operator).
                self.skip_extension();
            }
            if self.at_kw(Keyword::PragmaWeak) || self.at_kw(Keyword::PragmaVisibility) {
                // The keyword and its parentheses are synthesized; the
                // first name is where the pragma was written.
                let mut at = self.bump().span;
                let mut located = false;
                let mut depth = 0usize;
                while !self.at_eof() {
                    let t = self.bump();
                    if !located && t.kind == TokenKind::Ident {
                        at = t.span;
                        located = true;
                    }
                    if t.is_punct(Punct::LParen) {
                        depth += 1;
                    } else if t.is_punct(Punct::RParen) {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                }
                self.diags.report(
                    frc_diagnostics::Diagnostic::error("#pragma weak and #pragma GCC visibility inside a function are not supported by this version of frcc")
                        .with_span(at)
                        .with_code("E0900"),
                );
                self.error_count += 1;
                continue;
            }
            if self.at_kw(Keyword::PragmaPack) {
                match self.pragma_pack() {
                    Ok(Some(p)) => items.push(BlockItem::PragmaPack(p)),
                    Ok(None) => {}
                    Err(ParseError) => self.synchronize(false),
                }
                continue;
            }
            let r = if self.at_kw(Keyword::Attribute) {
                // Attributes of a declaration, or of a null statement
                // (`__attribute__((fallthrough));`).
                match self.attributes() {
                    Ok(attrs) if self.at_punct(Punct::Semi) => {
                        self.hints_only(&attrs, "a statement");
                        let s = self.bump().span;
                        Ok(BlockItem::Stmt(Stmt { kind: StmtKind::Expr(None), span: s }))
                    }
                    Ok(attrs) if self.at_declaration_start() => self.declaration_after(attrs).map(BlockItem::Decl),
                    Ok(attrs) => {
                        self.hints_only(&attrs, "a statement");
                        self.statement().map(BlockItem::Stmt)
                    }
                    Err(e) => Err(e),
                }
            } else if self.at_kw(Keyword::StaticAssert) {
                self.static_assert().map(BlockItem::StaticAssert)
            } else if self.at_declaration_start() && !self.at_label() {
                self.declaration().map(BlockItem::Decl)
            } else {
                self.statement().map(BlockItem::Stmt)
            };
            match r {
                Ok(item) => items.push(item),
                Err(ParseError) => {
                    self.synchronize(false);
                    if self.pos == start && !self.at_eof() && !self.at_punct(Punct::RBrace) {
                        self.bump();
                    }
                }
            }
        }
        if new_scope {
            self.pop_scope();
        }
        if self.at_eof() {
            return self.error(open, "unterminated compound statement; expected '}'");
        }
        self.bump(); // }
        Ok(Stmt { kind: StmtKind::Compound(items), span: open.to(self.prev_span()) })
    }

    /// `ident :` (a typedef name may be used as a label).
    fn at_label(&self) -> bool {
        self.peek().kind == TokenKind::Ident && self.peek_at(1).is_punct(Punct::Colon)
    }

    pub(crate) fn statement(&mut self) -> PResult<Stmt> {
        self.nested(Self::statement_unlimited)
    }

    fn statement_unlimited(&mut self) -> PResult<Stmt> {
        let t = self.peek();
        let start = t.span;
        let kind = match t.kind {
            TokenKind::Punct(Punct::LBrace) => return self.compound_statement(true),
            TokenKind::Punct(Punct::Semi) => {
                self.bump();
                StmtKind::Expr(None)
            }
            TokenKind::Keyword(Keyword::Attribute) => {
                let attrs = self.attributes()?;
                self.hints_only(&attrs, "a statement");
                return self.statement();
            }
            TokenKind::Ident if self.peek_at(1).is_punct(Punct::Colon) => {
                self.not_a_function_name(t)?;
                self.bump();
                self.bump();
                let name = Ident { name: self.intern(t), span: t.span };
                let la = self.attributes()?;
                self.hints_only(&la, "a label");
                let body = self.statement()?;
                StmtKind::Label { name, body: Box::new(body) }
            }
            TokenKind::Keyword(Keyword::Asm) => {
                let a = self.asm_statement(false)?;
                return Ok(Stmt { span: a.span, kind: StmtKind::Asm(Box::new(a)) });
            }
            TokenKind::Keyword(Keyword::If) => {
                self.bump();
                self.expect_punct(Punct::LParen)?;
                let cond = self.expression()?;
                self.expect_punct(Punct::RParen)?;
                let then = Box::new(self.statement()?);
                let els = if self.eat_kw(Keyword::Else) { Some(Box::new(self.statement()?)) } else { None };
                StmtKind::If { cond, then, els }
            }
            TokenKind::Keyword(Keyword::While) => {
                self.bump();
                self.expect_punct(Punct::LParen)?;
                let cond = self.expression()?;
                self.expect_punct(Punct::RParen)?;
                let body = Box::new(self.statement()?);
                StmtKind::While { cond, body }
            }
            TokenKind::Keyword(Keyword::Do) => {
                self.bump();
                let body = Box::new(self.statement()?);
                if !self.eat_kw(Keyword::While) {
                    return self.error_expected("'while' after do-statement body");
                }
                self.expect_punct(Punct::LParen)?;
                let cond = self.expression()?;
                self.expect_punct(Punct::RParen)?;
                self.expect_punct(Punct::Semi)?;
                StmtKind::DoWhile { body, cond }
            }
            TokenKind::Keyword(Keyword::For) => {
                self.bump();
                self.expect_punct(Punct::LParen)?;
                self.push_scope();
                let r = (|| -> PResult<StmtKind> {
                    let init = if self.eat_punct(Punct::Semi) {
                        None
                    } else if self.at_declaration_start() {
                        Some(ForInit::Decl(self.declaration()?))
                    } else {
                        let e = self.expression()?;
                        self.expect_punct(Punct::Semi)?;
                        Some(ForInit::Expr(e))
                    };
                    let cond = if self.at_punct(Punct::Semi) { None } else { Some(self.expression()?) };
                    self.expect_punct(Punct::Semi)?;
                    let step = if self.at_punct(Punct::RParen) { None } else { Some(self.expression()?) };
                    self.expect_punct(Punct::RParen)?;
                    let body = Box::new(self.statement()?);
                    Ok(StmtKind::For { init, cond, step, body })
                })();
                self.pop_scope();
                r?
            }
            TokenKind::Keyword(Keyword::Switch) => {
                self.bump();
                self.expect_punct(Punct::LParen)?;
                let cond = self.expression()?;
                self.expect_punct(Punct::RParen)?;
                let body = Box::new(self.statement()?);
                StmtKind::Switch { cond, body }
            }
            TokenKind::Keyword(Keyword::Case) => {
                self.bump();
                let value = self.constant_expression()?;
                // GNU `case first ... last:`.
                let end = if self.eat_punct(Punct::Ellipsis) { Some(self.constant_expression()?) } else { None };
                self.expect_punct(Punct::Colon)?;
                let body = Box::new(self.statement()?);
                StmtKind::Case { value, end, body }
            }
            TokenKind::Keyword(Keyword::Default) => {
                self.bump();
                self.expect_punct(Punct::Colon)?;
                let body = Box::new(self.statement()?);
                StmtKind::Default(body)
            }
            TokenKind::Keyword(Keyword::Return) => {
                self.bump();
                let e = if self.at_punct(Punct::Semi) { None } else { Some(self.expression()?) };
                self.expect_punct(Punct::Semi)?;
                StmtKind::Return(e)
            }
            TokenKind::Keyword(Keyword::Break) => {
                self.bump();
                self.expect_punct(Punct::Semi)?;
                StmtKind::Break
            }
            TokenKind::Keyword(Keyword::Continue) => {
                self.bump();
                self.expect_punct(Punct::Semi)?;
                StmtKind::Continue
            }
            TokenKind::Keyword(Keyword::Goto) => {
                self.bump();
                if self.eat_punct(Punct::Star) {
                    // GNU computed goto: `goto *expression;`.
                    let target = self.expression()?;
                    self.expect_punct(Punct::Semi)?;
                    return Ok(Stmt { kind: StmtKind::GotoIndirect(target), span: start.to(self.prev_span()) });
                }
                let l = self.peek();
                if l.kind != TokenKind::Ident {
                    return self.error_expected("label name after 'goto'");
                }
                self.bump();
                self.expect_punct(Punct::Semi)?;
                StmtKind::Goto(Ident { name: self.intern(l), span: l.span })
            }
            TokenKind::Keyword(Keyword::Else) => return self.error(t.span, "'else' without a previous 'if'"),
            _ => {
                let e = self.expression()?;
                self.expect_punct(Punct::Semi)?;
                StmtKind::Expr(Some(e))
            }
        };
        Ok(Stmt { kind, span: start.to(self.prev_span()) })
    }
}

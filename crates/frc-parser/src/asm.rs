//! GNU `asm` statements and `asm` labels (docs/COMPAT_AUDIT.md G11).
//!
//! The syntax and the messages are gcc's (gcc 15.2, measured): qualifiers
//! `volatile`, `inline`, `goto` in any order, each at most once; the
//! template and every constraint and clobber a narrow string literal;
//! sections separated by `:` (outputs, inputs, clobbers, labels — the last
//! only with `goto`).

use crate::{PResult, Parser};
use frc_ast::*;
use frc_lexer::{Keyword, Punct, TokenKind};

impl Parser<'_> {
    /// Concatenated narrow string literals: the template, a constraint, a
    /// clobber or a label (`L"…"` and the like are rejected with gcc's
    /// message).
    fn asm_string(&mut self) -> PResult<(Vec<u8>, frc_diagnostics::Span)> {
        let t = self.peek();
        if t.kind != TokenKind::StrLit {
            return self.error_expected("string literal");
        }
        let start = t.span;
        let mut i = 0;
        while self.peek_at(i).kind == TokenKind::StrLit {
            let s = self.peek_at(i);
            if !(self.text(s).starts_with('"') || self.text(s).starts_with("u8\"")) {
                return self.error(s.span, "a wide string is invalid in this context");
            }
            i += 1;
        }
        let bytes = self.string_literal()?;
        Ok((bytes, start.to(self.prev_span())))
    }

    /// `asm ( string-literal )` after a declarator, when present.
    pub(crate) fn asm_label(&mut self) -> PResult<Option<AsmLabel>> {
        if !self.at_kw(Keyword::Asm) {
            return Ok(None);
        }
        if self.pos == self.attrs_end {
            // gcc's order is declarator, label, attributes
            // (`int x asm("y") __attribute__((used))`): a label after the
            // declarator's attributes is refused, a function's too.
            let found = self.describe_next();
            return self.error(self.peek().span, format!("expected ',' or ';' before {found}"));
        }
        let kw = self.bump().span;
        if !self.at_punct(Punct::LParen) {
            let found = self.describe_next();
            return self.error(self.peek().span, format!("expected '(' before {found}"));
        }
        self.bump();
        let (name, span) = self.asm_string()?;
        self.expect_punct(Punct::RParen)?;
        Ok(Some(AsmLabel { name, span: kw.to(span) }))
    }

    /// The next token as gcc names it in "expected … before X".
    pub(crate) fn describe_next(&self) -> String {
        let t = self.peek();
        match t.kind {
            TokenKind::Eof => "end of input".to_string(),
            TokenKind::Punct(_) => format!("'{}' token", self.text(t)),
            _ => format!("'{}'", self.text(t)),
        }
    }

    /// An `asm` statement (after `asm` at the current token), with its
    /// `;`. At file scope only basic `asm` without qualifiers is valid.
    pub(crate) fn asm_statement(&mut self, file_scope: bool) -> PResult<AsmStmt> {
        let start = self.bump().span; // asm
        let (mut volatile, mut inline, mut goto) = (false, false, false);
        loop {
            let t = self.peek();
            let flag = match t.kind {
                TokenKind::Keyword(Keyword::Volatile) => &mut volatile,
                TokenKind::Keyword(Keyword::Inline) => &mut inline,
                TokenKind::Keyword(Keyword::Goto) => &mut goto,
                TokenKind::Keyword(Keyword::Const | Keyword::Restrict | Keyword::Atomic) => {
                    let w = self.text(t).into_owned();
                    return self.error(t.span, format!("'{w}' is not a valid 'asm' qualifier"));
                }
                _ => break,
            };
            if file_scope {
                let found = self.describe_next();
                return self.error(t.span, format!("expected '(' before {found}"));
            }
            if *flag {
                return self.error(t.span, format!("duplicate 'asm' qualifier '{}'", self.text(t)));
            }
            *flag = true;
            self.bump();
        }
        if !self.at_punct(Punct::LParen) {
            let found = self.describe_next();
            return self.error(self.peek().span, format!("expected '(' before {found}"));
        }
        self.bump();
        let (template, template_span) = self.asm_string()?;
        let mut operands = None;
        let mut labels_seen = false;
        if self.at_punct(Punct::Colon) {
            if file_scope {
                // gcc 15 accepts constant operands at file scope; frcc not.
                self.diags.report(
                    frc_diagnostics::Diagnostic::error("'asm' statements with operands at file scope are not supported by this version of frcc")
                        .with_span(self.peek().span)
                        .with_code("E0900"),
                );
                self.error_count += 1;
                return Err(crate::ParseError);
            }
            let mut ops = AsmOperands::default();
            // Outputs, inputs, clobbers, labels.
            for section in 0..4 {
                if !self.eat_punct(Punct::Colon) {
                    break;
                }
                if section == 3 && !goto {
                    // gcc: "expected ')' before ':' token".
                    self.pos -= 1;
                    return self.error(self.peek().span, "expected ')' before ':' token");
                }
                if section == 3 {
                    labels_seen = true;
                }
                if self.at_punct(Punct::Colon) || self.at_punct(Punct::RParen) {
                    if section == 3 {
                        // gcc: `asm goto` names at least one label.
                        let found = self.describe_next();
                        return self.error(self.peek().span, format!("expected identifier before {found}"));
                    }
                    continue;
                }
                loop {
                    match section {
                        0 | 1 => {
                            let op = self.asm_operand()?;
                            if section == 0 { ops.outputs.push(op) } else { ops.inputs.push(op) }
                        }
                        2 => ops.clobbers.push(self.asm_string()?),
                        _ => {
                            let t = self.peek();
                            if t.kind != TokenKind::Ident {
                                return self.error_expected("identifier");
                            }
                            self.bump();
                            ops.labels.push(Ident { name: self.intern(t), span: t.span });
                        }
                    }
                    if !self.eat_punct(Punct::Comma) {
                        break;
                    }
                }
            }
            operands = Some(ops);
        }
        if goto && !labels_seen {
            let found = self.describe_next();
            return self.error(self.peek().span, format!("expected ':' before {found}"));
        }
        if !self.at_punct(Punct::RParen) {
            let found = self.describe_next();
            return self.error(self.peek().span, format!("expected ')' before {found}"));
        }
        self.bump();
        self.expect_punct(Punct::Semi)?;
        Ok(AsmStmt { volatile, inline, goto, template, template_span, operands, span: start.to(self.prev_span()) })
    }

    /// `[name] "constraint" ( expression )`.
    fn asm_operand(&mut self) -> PResult<AsmOperand> {
        let mut name = None;
        if self.eat_punct(Punct::LBracket) {
            let t = self.peek();
            if t.kind != TokenKind::Ident {
                return self.error_expected("identifier");
            }
            self.bump();
            name = Some(Ident { name: self.intern(t), span: t.span });
            self.expect_punct(Punct::RBracket)?;
        }
        let (constraint, constraint_span) = self.asm_string()?;
        self.expect_punct(Punct::LParen)?;
        let expr = self.expression()?;
        self.expect_punct(Punct::RParen)?;
        Ok(AsmOperand { name, constraint, constraint_span, expr })
    }
}

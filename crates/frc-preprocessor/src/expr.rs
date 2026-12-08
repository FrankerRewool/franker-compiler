//! Evaluation of `#if` controlling expressions (C11 6.10.1).
//!
//! Operands have type `intmax_t` or `uintmax_t` (64-bit here). Remaining
//! identifiers evaluate to 0.

use frc_diagnostics::{SourceMap, Span};
use frc_lexer::literal;
use frc_lexer::{Lexer, Punct, Token, TokenKind};

#[derive(Debug, Clone, Copy)]
struct Val {
    bits: u64,
    unsigned: bool,
}

impl Val {
    fn signed(v: i64) -> Self {
        Val { bits: v as u64, unsigned: false }
    }
    fn truth(self) -> bool {
        self.bits != 0
    }
    fn as_i(self) -> i64 {
        self.bits as i64
    }
}

type EvalResult<T> = Result<T, (Option<Span>, String)>;

struct Parser<'a> {
    toks: &'a [Token],
    pos: usize,
    sm: &'a SourceMap,
    /// > 0 while parsing an operand whose value is not needed (short-circuit
    /// or unselected ternary branch); arithmetic errors are suppressed.
    suppress: u32,
}

/// Evaluate the tokens of a `#if` expression (after macro expansion).
pub(crate) fn evaluate(toks: &[Token], sm: &SourceMap) -> EvalResult<bool> {
    let mut p = Parser { toks, pos: 0, sm, suppress: 0 };
    let v = p.cond()?;
    if p.pos < toks.len() {
        return Err((Some(toks[p.pos].span), format!("unexpected token '{}' in #if expression", p.text(toks[p.pos]))));
    }
    Ok(v.truth())
}

impl<'a> Parser<'a> {
    fn text(&self, t: Token) -> String {
        Lexer::text(self.sm.source(t.span.file), t.span).into_owned()
    }

    fn peek(&self) -> Option<Token> {
        self.toks.get(self.pos).copied()
    }

    fn peek_punct(&self) -> Option<Punct> {
        match self.peek()?.kind {
            TokenKind::Punct(p) => Some(p),
            _ => None,
        }
    }

    fn bump(&mut self) -> Option<Token> {
        let t = self.peek();
        self.pos += 1;
        t
    }

    fn expect(&mut self, p: Punct) -> EvalResult<()> {
        match self.peek() {
            Some(t) if t.is_punct(p) => {
                self.pos += 1;
                Ok(())
            }
            Some(t) => Err((Some(t.span), format!("expected '{}' in #if expression", p.as_str()))),
            None => Err((None, format!("expected '{}' in #if expression", p.as_str()))),
        }
    }

    fn cond(&mut self) -> EvalResult<Val> {
        let c = self.binary(0)?;
        if self.peek_punct() == Some(Punct::Question) {
            self.bump();
            let take_a = c.truth();
            if !take_a {
                self.suppress += 1;
            }
            let a = self.cond()?;
            if !take_a {
                self.suppress -= 1;
            }
            self.expect(Punct::Colon)?;
            if take_a {
                self.suppress += 1;
            }
            let b = self.cond()?;
            if take_a {
                self.suppress -= 1;
            }
            let unsigned = a.unsigned || b.unsigned;
            let v = if c.truth() { a } else { b };
            return Ok(Val { bits: v.bits, unsigned });
        }
        Ok(c)
    }

    fn prec(p: Punct) -> Option<u8> {
        Some(match p {
            Punct::PipePipe => 1,
            Punct::AmpAmp => 2,
            Punct::Pipe => 3,
            Punct::Caret => 4,
            Punct::Amp => 5,
            Punct::EqEq | Punct::Ne => 6,
            Punct::Lt | Punct::Gt | Punct::Le | Punct::Ge => 7,
            Punct::Shl | Punct::Shr => 8,
            Punct::Plus | Punct::Minus => 9,
            Punct::Star | Punct::Slash | Punct::Percent => 10,
            _ => return None,
        })
    }

    fn binary(&mut self, min_prec: u8) -> EvalResult<Val> {
        let mut lhs = self.unary()?;
        loop {
            let Some(op) = self.peek_punct() else { break };
            let Some(prec) = Self::prec(op) else { break };
            if prec < min_prec {
                break;
            }
            let op_tok = self.bump().expect("peeked");
            // Short-circuit operators must not evaluate (e.g. divide by 0) in
            // the skipped operand, but must still parse it.
            if op == Punct::AmpAmp || op == Punct::PipePipe {
                let skip = if op == Punct::AmpAmp { !lhs.truth() } else { lhs.truth() };
                if skip {
                    self.suppress += 1;
                }
                let rhs = self.binary(prec + 1)?;
                if skip {
                    self.suppress -= 1;
                }
                let v = if op == Punct::AmpAmp { lhs.truth() && rhs.truth() } else { lhs.truth() || rhs.truth() };
                lhs = Val::signed(i64::from(v));
                continue;
            }
            let rhs = self.binary(prec + 1)?;
            lhs = match apply(op, lhs, rhs) {
                Ok(v) => v,
                Err(_) if self.suppress > 0 => Val::signed(0),
                Err(m) => return Err((Some(op_tok.span), m)),
            };
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> EvalResult<Val> {
        let Some(t) = self.peek() else {
            return Err((None, "expected value in #if expression".to_string()));
        };
        match t.kind {
            TokenKind::Punct(Punct::Plus) => {
                self.bump();
                self.unary()
            }
            TokenKind::Punct(Punct::Minus) => {
                self.bump();
                let v = self.unary()?;
                Ok(Val { bits: v.bits.wrapping_neg(), unsigned: v.unsigned })
            }
            TokenKind::Punct(Punct::Tilde) => {
                self.bump();
                let v = self.unary()?;
                Ok(Val { bits: !v.bits, unsigned: v.unsigned })
            }
            TokenKind::Punct(Punct::Bang) => {
                self.bump();
                let v = self.unary()?;
                Ok(Val::signed(i64::from(!v.truth())))
            }
            TokenKind::Punct(Punct::LParen) => {
                self.bump();
                let v = self.cond()?;
                self.expect(Punct::RParen)?;
                Ok(v)
            }
            TokenKind::IntLit => {
                self.bump();
                let text = self.text(t);
                let lit = literal::parse_int(&text).map_err(|m| (Some(t.span), m))?;
                if lit.imaginary {
                    return Err((Some(t.span), "imaginary number in preprocessor expression".to_string()));
                }
                let unsigned = lit.suffix.unsigned || lit.value > i64::MAX as u64;
                Ok(Val { bits: lit.value, unsigned })
            }
            TokenKind::CharLit => {
                self.bump();
                let text = self.text(t);
                let (_, v) = literal::parse_char(&text).map_err(|m| (Some(t.span), m))?;
                Ok(Val::signed(v))
            }
            TokenKind::FloatLit => Err((Some(t.span), "floating constant in preprocessor expression".to_string())),
            TokenKind::StrLit => Err((Some(t.span), "string literal in preprocessor expression".to_string())),
            TokenKind::Ident | TokenKind::Keyword(_) => {
                self.bump();
                // Function-like macro name without args, or unknown ident: 0.
                // `true`/`false` are plain identifiers in C.
                if self.peek_punct() == Some(Punct::LParen) {
                    return Err((Some(t.span), format!("function-like macro '{}' is not defined", self.text(t))));
                }
                Ok(Val::signed(0))
            }
            _ => Err((Some(t.span), format!("unexpected token '{}' in #if expression", self.text(t)))),
        }
    }
}

fn apply(op: Punct, a: Val, b: Val) -> Result<Val, String> {
    let unsigned = a.unsigned || b.unsigned;
    let (x, y) = (a.bits, b.bits);
    let out = |bits: u64| Val { bits, unsigned };
    let bool_out = |v: bool| Val::signed(i64::from(v));
    Ok(match op {
        Punct::Plus => out(x.wrapping_add(y)),
        Punct::Minus => out(x.wrapping_sub(y)),
        Punct::Star => out(x.wrapping_mul(y)),
        Punct::Slash | Punct::Percent => {
            if y == 0 {
                return Err("division by zero in #if expression".to_string());
            }
            if unsigned {
                out(if op == Punct::Slash { x / y } else { x % y })
            } else {
                let (sx, sy) = (a.as_i(), b.as_i());
                if op == Punct::Slash {
                    out(sx.wrapping_div(sy) as u64)
                } else {
                    out(sx.wrapping_rem(sy) as u64)
                }
            }
        }
        Punct::Shl => Val { bits: if y >= 64 { 0 } else { x << y }, unsigned: a.unsigned },
        Punct::Shr => Val {
            bits: if a.unsigned {
                if y >= 64 { 0 } else { x >> y }
            } else if y >= 64 {
                if a.as_i() < 0 { u64::MAX } else { 0 }
            } else {
                (a.as_i() >> y) as u64
            },
            unsigned: a.unsigned,
        },
        Punct::Lt => bool_out(if unsigned { x < y } else { a.as_i() < b.as_i() }),
        Punct::Gt => bool_out(if unsigned { x > y } else { a.as_i() > b.as_i() }),
        Punct::Le => bool_out(if unsigned { x <= y } else { a.as_i() <= b.as_i() }),
        Punct::Ge => bool_out(if unsigned { x >= y } else { a.as_i() >= b.as_i() }),
        Punct::EqEq => bool_out(x == y),
        Punct::Ne => bool_out(x != y),
        Punct::Amp => out(x & y),
        Punct::Caret => out(x ^ y),
        Punct::Pipe => out(x | y),
        _ => unreachable!("not a binary operator: {op:?}"),
    })
}

//! Declarations, declarators, specifiers, initializers.

use crate::{PResult, ParseError, Parser};
use frc_ast::*;
use frc_diagnostics::Span;
use frc_lexer::{Keyword, Punct, TokenKind};

impl Parser<'_> {
    /// Does the current token start a declaration (specifier or typedef)?
    /// GNU attribute lists: any number of `__attribute__((a, b(x), …))`.
    pub(crate) fn attributes(&mut self) -> PResult<Vec<Attribute>> {
        let mut out = Vec::new();
        while self.at_kw(Keyword::Attribute) {
            self.bump();
            self.expect_punct(Punct::LParen)?;
            self.expect_punct(Punct::LParen)?;
            loop {
                if self.at_punct(Punct::RParen) {
                    break;
                }
                if self.eat_punct(Punct::Comma) {
                    continue;
                }
                let t = self.peek();
                if !matches!(t.kind, TokenKind::Ident | TokenKind::Keyword(_)) {
                    return self.error_expected("attribute name");
                }
                self.bump();
                let name = frc_lexer::attributes::normalize(&self.text(t)).to_string();
                let mut args = Vec::new();
                if self.eat_punct(Punct::LParen) {
                    while !self.at_punct(Punct::RParen) {
                        let a = self.peek();
                        if args.is_empty() && a.kind == TokenKind::Ident && matches!(self.peek_at(1).kind, TokenKind::Punct(Punct::Comma | Punct::RParen)) {
                            self.bump();
                            args.push(AttrArg::Ident(Ident { name: self.intern(a), span: a.span }));
                        } else {
                            args.push(AttrArg::Expr(self.assignment_expression()?));
                        }
                        if !self.eat_punct(Punct::Comma) {
                            break;
                        }
                    }
                    self.expect_punct(Punct::RParen)?;
                }
                out.push(Attribute { name, args, span: t.span.to(self.prev_span()) });
                if !self.eat_punct(Punct::Comma) {
                    break;
                }
            }
            self.expect_punct(Punct::RParen)?;
            self.expect_punct(Punct::RParen)?;
            self.attrs_end = self.pos;
        }
        Ok(out)
    }

    /// Attributes where frcc gives none a meaning (pointer declarators,
    /// enumerators, statements, labels): hints are accepted, every other
    /// attribute is `E0900` (docs/COMPAT_AUDIT.md §20).
    pub(crate) fn hints_only<'b>(&mut self, attrs: impl IntoIterator<Item = &'b Attribute>, place: &str) {
        for a in attrs.into_iter().filter(|a| !frc_lexer::attributes::is_hint(&a.name)) {
            self.diags.report(
                frc_diagnostics::Diagnostic::error(format!("attribute '{}' on {place} is not supported by this version of frcc", a.name))
                    .with_span(a.span)
                    .with_code("E0900")
                    .with_note(None, "see docs/C_SUBSET.md for the supported subset"),
            );
            self.error_count += 1;
        }
    }

    /// Attributes after a declarator's `*`, on that pointer type: hints,
    /// and gcc's `mode`, which a pointer type takes only with its own mode
    /// (8 bytes: `DI`, `word`, `pointer`, …), and then it changes nothing
    /// (docs/COMPAT_AUDIT.md §34). Everything else as [`Self::hints_only`].
    fn pointer_attributes(&mut self, attrs: &[Attribute]) {
        use frc_lexer::attributes::{machine_mode, MachineMode};
        let mut others = Vec::new();
        for a in attrs {
            if a.name != "mode" {
                others.push(a);
                continue;
            }
            let msg = match a.args.as_slice() {
                [AttrArg::Ident(id)] => {
                    let name = self.interner.resolve(id.name).to_string();
                    match machine_mode(&name) {
                        Ok(MachineMode::Int(8)) => continue,
                        Ok(_) => format!("invalid pointer mode '{}'", frc_lexer::attributes::normalize(&name)),
                        Err(e) => e.message(&name),
                    }
                }
                [AttrArg::Expr(_)] => {
                    self.diags.warning(a.span, "'mode' attribute ignored");
                    continue;
                }
                _ => "wrong number of arguments specified for 'mode' attribute".to_string(),
            };
            self.diags.error(a.span, msg);
            self.error_count += 1;
        }
        self.hints_only(others, "a pointer declarator");
    }

    /// `__frc_pragma_pack ( … )`: `#pragma pack` as the preprocessor passes
    /// it on (`()`, `(n)`, `(push)`, `(push, n)`, `(pop)`). `None` when it
    /// is ignored (an alignment that is not a small power of two, as gcc).
    pub(crate) fn pragma_pack(&mut self) -> PResult<Option<PragmaPack>> {
        let start = self.bump().span;
        self.expect_punct(Punct::LParen)?;
        let n = |p: &mut Self| -> PResult<Option<u32>> {
            let t = p.peek();
            if t.kind != TokenKind::IntLit {
                return p.error_expected("an alignment (1, 2, 4, 8 or 16)");
            }
            p.bump();
            let v: u32 = p.text(t).trim_end_matches(['u', 'U', 'l', 'L']).parse().unwrap_or(u32::MAX);
            match v {
                0 => Ok(None),
                1 | 2 | 4 | 8 | 16 => Ok(Some(v)),
                _ => {
                    // gcc: a warning, and the pragma is ignored.
                    p.diags.warning(t.span, format!("alignment must be a small power of two, not {v}; '#pragma pack' ignored"));
                    Ok(Some(u32::MAX))
                }
            }
        };
        let action = if self.at_punct(Punct::RParen) {
            PackAction::Set(None)
        } else if self.peek().kind == TokenKind::Ident && matches!(self.text(self.peek()).as_ref(), "push" | "pop") {
            let word = self.bump();
            let push = self.text(word) == "push";
            let value = if self.eat_punct(Punct::Comma) {
                if self.peek().kind == TokenKind::Ident || !push {
                    let at = self.peek().span;
                    self.diags.report(
                        frc_diagnostics::Diagnostic::error("#pragma pack with an identifier or 'pop' with a value is not supported by this version of frcc")
                            .with_span(at)
                            .with_code("E0900"),
                    );
                    self.error_count += 1;
                    while !self.at_punct(Punct::RParen) && !self.at_eof() {
                        self.bump();
                    }
                    None
                } else {
                    n(self)?
                }
            } else {
                None
            };
            if push { PackAction::Push(value) } else { PackAction::Pop }
        } else {
            PackAction::Set(n(self)?)
        };
        self.expect_punct(Punct::RParen)?;
        let ignored = matches!(action, PackAction::Set(Some(u32::MAX)) | PackAction::Push(Some(u32::MAX)));
        Ok((!ignored).then(|| PragmaPack { action, span: start.to(self.prev_span()) }))
    }

    /// An identifier operand of `#pragma weak` / `GCC visibility`.
    fn pragma_name(&mut self) -> PResult<Ident> {
        let t = self.peek();
        if !matches!(t.kind, TokenKind::Ident | TokenKind::Keyword(_)) {
            return self.error_expected("a name");
        }
        self.bump();
        Ok(Ident { name: self.intern(t), span: t.span })
    }

    /// GNU `__extension__` before a declaration (external, in a block, of
    /// a struct member): only silences -pedantic in gcc.
    pub(crate) fn skip_extension(&mut self) {
        while self.eat_kw(Keyword::Extension) {}
    }

    pub(crate) fn at_declaration_start(&self) -> bool {
        match self.peek().kind {
            TokenKind::Keyword(k) => matches!(
                k,
                Keyword::Typedef
                    | Keyword::Extern
                    | Keyword::Static
                    | Keyword::ThreadLocal
                    | Keyword::GnuThread
                    | Keyword::Auto
                    | Keyword::Register
                    | Keyword::Const
                    | Keyword::Volatile
                    | Keyword::Restrict
                    | Keyword::Atomic
                    | Keyword::Inline
                    | Keyword::Noreturn
                    | Keyword::Alignas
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
                    | Keyword::StaticAssert
                    | Keyword::Typeof
                    | Keyword::AutoType
                    | Keyword::Int128
            ),
            TokenKind::Ident => self.at_typedef_name(),
            _ => false,
        }
    }

    /// Does the current token start a type-name (for casts/sizeof)?
    pub(crate) fn at_type_name_start(&self) -> bool {
        match self.peek().kind {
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
            TokenKind::Ident => self.at_typedef_name(),
            _ => false,
        }
    }

    pub(crate) fn external_declaration(&mut self) -> PResult<Option<ExternalDecl>> {
        self.skip_extension();
        if self.at_kw(Keyword::PragmaPack) {
            return Ok(self.pragma_pack()?.map(ExternalDecl::PragmaPack));
        }
        if self.at_kw(Keyword::PragmaWeak) {
            // `( name [= target] )`
            let start = self.bump().span;
            self.expect_punct(Punct::LParen)?;
            let name = self.pragma_name()?;
            let target = if self.eat_punct(Punct::Eq) { Some(self.pragma_name()?) } else { None };
            self.expect_punct(Punct::RParen)?;
            return Ok(Some(ExternalDecl::PragmaWeak { name, target, span: start.to(self.prev_span()) }));
        }
        if self.at_kw(Keyword::PragmaVisibility) {
            // `( push ( v ) )` / `( pop )`
            let start = self.bump().span;
            self.expect_punct(Punct::LParen)?;
            let word = self.pragma_name()?;
            let push = match self.interner.resolve(word.name) {
                "push" => {
                    self.expect_punct(Punct::LParen)?;
                    let v = self.pragma_name()?;
                    self.expect_punct(Punct::RParen)?;
                    Some((self.interner.resolve(v.name).to_string(), v.span))
                }
                "pop" => None,
                _ => return self.error(word.span, "expected 'push' or 'pop' after '#pragma GCC visibility'"),
            };
            self.expect_punct(Punct::RParen)?;
            return Ok(Some(ExternalDecl::PragmaVisibility { push, span: start.to(self.prev_span()) }));
        }
        if self.at_kw(Keyword::StaticAssert) {
            return self.static_assert().map(|s| Some(ExternalDecl::StaticAssert(s)));
        }
        if self.at_kw(Keyword::Asm) {
            return self.asm_statement(true).map(|s| Some(ExternalDecl::Asm(Box::new(s))));
        }
        if self.eat_punct(Punct::Semi) {
            // Stray semicolon at file scope: accepted with a warning (GCC does).
            self.diags.warning(self.prev_span(), "extra ';' outside of a function");
            return Ok(None);
        }
        let start = self.peek().span;
        let specs = self.decl_specs(true)?;
        if self.eat_punct(Punct::Semi) {
            return Ok(Some(ExternalDecl::Declaration(Declaration {
                specs,
                declarators: Vec::new(),
                span: start.to(self.prev_span()),
            })));
        }
        let mut first = self.declarator(DeclKind::Concrete)?;
        let is_typedef = matches!(specs.storage, Some((StorageClass::Typedef, _)));
        if let Some(name) = first.name {
            self.declare_name(name.name, is_typedef);
        }
        let label = self.asm_label()?;
        if label.is_some() {
            first.attrs.extend(self.attributes()?);
            if self.at_punct(Punct::LBrace) {
                // gcc: a function definition has no asm label (declare it
                // with one first).
                return self.error(self.peek().span, "expected ',' or ';' before '{' token");
            }
        }
        if first.is_function() && self.at_punct(Punct::LBrace) {
            if is_typedef {
                return self.error(first.span, "function definition declared 'typedef'");
            }
            // Function parameters are visible in the body.
            self.push_scope();
            if let Some(DerivedDecl::Function(f)) = first.derived.first() {
                for p in &f.params {
                    if let Some(n) = p.declarator.name {
                        self.declare_name(n.name, false);
                    }
                }
            }
            let body = self.compound_statement(false);
            self.pop_scope();
            let body = body?;
            let span = start.to(body.span);
            return Ok(Some(ExternalDecl::FunctionDef(FunctionDef { specs, declarator: first, body, span })));
        }
        if first.is_function() && !matches!(self.peek().kind, TokenKind::Punct(Punct::Semi | Punct::Comma | Punct::Eq)) {
            if self.at_declaration_start() {
                return self.error(self.peek().span, "K&R-style function definitions are not supported");
            }
            return self.error_expected("';' or '{' after function declarator");
        }
        let decl = self.finish_declaration(specs, first, label, start)?;
        Ok(Some(ExternalDecl::Declaration(decl)))
    }

    /// Parse the rest of a declaration after the first declarator (and its
    /// asm label, already read): optional initializer, more init-declarators,
    /// `;`.
    fn finish_declaration(&mut self, specs: DeclSpecs, first: Declarator, first_label: Option<AsmLabel>, start: Span) -> PResult<Declaration> {
        let is_typedef = matches!(specs.storage, Some((StorageClass::Typedef, _)));
        let mut declarators = Vec::new();
        let mut d = first;
        let mut asm_label = first_label;
        loop {
            let init = if self.eat_punct(Punct::Eq) {
                if is_typedef {
                    return self.error(self.prev_span(), "illegal initializer (only variables can be initialized)");
                }
                Some(self.initializer()?)
            } else {
                None
            };
            declarators.push(InitDeclarator { declarator: d, asm_label: asm_label.take(), init });
            if !self.eat_punct(Punct::Comma) {
                break;
            }
            d = self.declarator(DeclKind::Concrete)?;
            if let Some(name) = d.name {
                self.declare_name(name.name, is_typedef);
            }
            asm_label = self.asm_label()?;
            if asm_label.is_some() {
                d.attrs.extend(self.attributes()?);
            }
        }
        self.expect_punct(Punct::Semi)?;
        Ok(Declaration { specs, declarators, span: start.to(self.prev_span()) })
    }

    /// A declaration inside a block (or `for` init). Names are declared in
    /// the current parser scope.
    pub(crate) fn declaration(&mut self) -> PResult<Declaration> {
        self.declaration_after(Vec::new())
    }

    /// A declaration whose leading attributes `pre` were already read.
    pub(crate) fn declaration_after(&mut self, pre: Vec<Attribute>) -> PResult<Declaration> {
        let start = self.peek().span;
        let mut specs = self.decl_specs(true)?;
        specs.attrs.splice(0..0, pre);
        if self.eat_punct(Punct::Semi) {
            return Ok(Declaration { specs, declarators: Vec::new(), span: start.to(self.prev_span()) });
        }
        let mut first = self.declarator(DeclKind::Concrete)?;
        let is_typedef = matches!(specs.storage, Some((StorageClass::Typedef, _)));
        if let Some(name) = first.name {
            self.declare_name(name.name, is_typedef);
        }
        let label = self.asm_label()?;
        if label.is_some() {
            first.attrs.extend(self.attributes()?);
        }
        if label.is_none() && first.is_function() && self.at_punct(Punct::LBrace) {
            // GNU nested function (docs/COMPAT_AUDIT.md G6): its body would
            // need a static chain for the enclosing function's variables,
            // which no backend has. A precise error, the body skipped.
            let at = first.name.map_or(start, |n| n.span);
            self.diags.report(
                frc_diagnostics::Diagnostic::error("nested functions (a GNU C extension) are not supported by this version of frcc")
                    .with_span(at)
                    .with_code("E0900"),
            );
            self.error_count += 1;
            self.synchronize(false);
            return Ok(Declaration { specs, declarators: vec![InitDeclarator { declarator: first, asm_label: None, init: None }], span: start.to(self.prev_span()) });
        }
        self.finish_declaration(specs, first, label, start)
    }

    pub(crate) fn static_assert(&mut self) -> PResult<StaticAssert> {
        let start = self.bump().span; // _Static_assert
        self.expect_punct(Punct::LParen)?;
        let cond = self.constant_expression()?;
        let message = if self.eat_punct(Punct::Comma) {
            let t = self.peek();
            if t.kind != TokenKind::StrLit {
                return self.error_expected("string literal");
            }
            Some(self.string_literal()?)
        } else {
            None
        };
        self.expect_punct(Punct::RParen)?;
        self.expect_punct(Punct::Semi)?;
        Ok(StaticAssert { cond, message, span: start.to(self.prev_span()) })
    }

    /// declaration-specifiers. With `allow_storage == false` (parameters,
    /// type names) storage classes are errors.
    pub(crate) fn decl_specs(&mut self, allow_storage: bool) -> PResult<DeclSpecs> {
        let start = self.peek().span;
        let mut specs = DeclSpecs::empty(start);
        let mut seen_type = false;
        loop {
            let t = self.peek();
            match t.kind {
                TokenKind::Keyword(k) => {
                    let storage = match k {
                        Keyword::Typedef => Some(StorageClass::Typedef),
                        Keyword::Extern => Some(StorageClass::Extern),
                        Keyword::Static => Some(StorageClass::Static),
                        Keyword::Auto => Some(StorageClass::Auto),
                        Keyword::Register => Some(StorageClass::Register),
                        _ => None,
                    };
                    let thread = match k {
                        Keyword::ThreadLocal => Some(ThreadSpec::ThreadLocal),
                        Keyword::GnuThread => Some(ThreadSpec::GnuThread),
                        _ => None,
                    };
                    if let Some(ts) = thread {
                        // G10: `_Thread_local` / `__thread` combine with
                        // `static` or `extern` (gcc's rules and wording).
                        self.bump();
                        if !allow_storage {
                            return self.error(t.span, format!("storage class '{}' is not allowed here", k.as_str()));
                        }
                        if specs.thread.is_some() {
                            return self.error(t.span, "duplicate '_Thread_local' or '__thread'");
                        }
                        if let Some((sc @ (StorageClass::Typedef | StorageClass::Auto | StorageClass::Register), _)) = specs.storage {
                            return self.error(t.span, format!("'{}' used with '{}'", ts.spelling(), storage_name(sc)));
                        }
                        specs.thread = Some((ts, t.span));
                        continue;
                    }
                    if let Some(sc) = storage {
                        self.bump();
                        if !allow_storage {
                            return self.error(t.span, format!("storage class '{}' is not allowed here", k.as_str()));
                        }
                        if specs.storage.is_some() {
                            return self.error(t.span, "multiple storage classes in declaration specifiers");
                        }
                        if let Some((ts, tsp)) = specs.thread {
                            match sc {
                                StorageClass::Typedef | StorageClass::Auto | StorageClass::Register => {
                                    return self.error(tsp, format!("'{}' used with '{}'", ts.spelling(), storage_name(sc)));
                                }
                                // C11 allows any order; GNU `__thread` must
                                // follow `static`/`extern`.
                                _ if ts == ThreadSpec::GnuThread => {
                                    return self.error(tsp, format!("'__thread' before '{}'", storage_name(sc)));
                                }
                                _ => {}
                            }
                        }
                        specs.storage = Some((sc, t.span));
                        continue;
                    }
                    match k {
                        Keyword::Const => specs.qualifiers.is_const = true,
                        Keyword::Volatile => specs.qualifiers.is_volatile = true,
                        Keyword::Restrict => specs.qualifiers.is_restrict = true,
                        Keyword::Atomic => {
                            if self.peek_at(1).is_punct(Punct::LParen) {
                                // C11 6.7.2.4: `_Atomic` followed by `(` is the
                                // `_Atomic(type-name)` specifier.
                                self.bump();
                                self.expect_punct(Punct::LParen)?;
                                let tn = self.nested(Self::type_name)?;
                                self.expect_punct(Punct::RParen)?;
                                specs.type_specs.push(TypeSpec::Atomic(Box::new(tn), t.span.to(self.prev_span())));
                                seen_type = true;
                                continue;
                            }
                            specs.qualifiers.is_atomic = true;
                        }
                        Keyword::Inline => specs.is_inline = true,
                        Keyword::Noreturn => specs.is_noreturn = true,
                        Keyword::Alignas => {
                            self.bump();
                            self.expect_punct(Punct::LParen)?;
                            let e = if self.at_type_name_start() {
                                let tn = self.type_name()?;
                                let span = tn.span;
                                Expr { kind: ExprKind::AlignofType(Box::new(tn)), span }
                            } else {
                                self.constant_expression()?
                            };
                            self.expect_punct(Punct::RParen)?;
                            specs.alignas = Some(Box::new(e));
                            continue;
                        }
                        Keyword::Attribute => {
                            let a = self.attributes()?;
                            specs.attrs.extend(a);
                            continue;
                        }
                        Keyword::Void => specs.type_specs.push(TypeSpec::Void(t.span)),
                        Keyword::Char => specs.type_specs.push(TypeSpec::Char(t.span)),
                        Keyword::Short => specs.type_specs.push(TypeSpec::Short(t.span)),
                        Keyword::Int => specs.type_specs.push(TypeSpec::Int(t.span)),
                        Keyword::Long => specs.type_specs.push(TypeSpec::Long(t.span)),
                        Keyword::Float => specs.type_specs.push(TypeSpec::Float(t.span)),
                        Keyword::Double => specs.type_specs.push(TypeSpec::Double(t.span)),
                        Keyword::Signed => specs.type_specs.push(TypeSpec::Signed(t.span)),
                        Keyword::Unsigned => specs.type_specs.push(TypeSpec::Unsigned(t.span)),
                        Keyword::Bool => specs.type_specs.push(TypeSpec::Bool(t.span)),
                        Keyword::Complex => specs.type_specs.push(TypeSpec::Complex(t.span)),
                        // C11 Annex G's imaginary types are optional; gcc
                        // does not implement them either (G13).
                        Keyword::Imaginary => {
                            self.diags.report(
                                frc_diagnostics::Diagnostic::error("'_Imaginary' types (C11 Annex G) are not supported by this version of frcc")
                                    .with_span(t.span)
                                    .with_code("E0900"),
                            );
                            self.error_count += 1;
                            self.last_error_pos = Some(self.pos);
                            return Err(crate::ParseError);
                        }
                        Keyword::Int128 => specs.type_specs.push(TypeSpec::Int128(t.span)),
                        Keyword::Struct | Keyword::Union => {
                            let s = self.struct_or_union_spec()?;
                            specs.type_specs.push(if k == Keyword::Struct { TypeSpec::Struct(s) } else { TypeSpec::Union(s) });
                            seen_type = true;
                            continue;
                        }
                        Keyword::Enum => {
                            let e = self.enum_spec()?;
                            specs.type_specs.push(TypeSpec::Enum(e));
                            seen_type = true;
                            continue;
                        }
                        Keyword::Typeof => {
                            // GNU `typeof(expression)` / `typeof(type-name)`.
                            self.bump();
                            self.expect_punct(Punct::LParen)?;
                            let arg = if self.at_type_name_start() {
                                TypeofArg::Type(Box::new(self.nested(Self::type_name)?))
                            } else {
                                TypeofArg::Expr(Box::new(self.nested(Self::expression)?))
                            };
                            self.expect_punct(Punct::RParen)?;
                            specs.type_specs.push(TypeSpec::Typeof(TypeofSpec { arg, span: t.span.to(self.prev_span()) }));
                            seen_type = true;
                            continue;
                        }
                        Keyword::AutoType => {
                            specs.type_specs.push(TypeSpec::AutoType(t.span));
                            self.bump();
                            seen_type = true;
                            continue;
                        }
                        _ => break,
                    }
                    if matches!(
                        k,
                        Keyword::Void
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
                            | Keyword::Int128
                    ) {
                        seen_type = true;
                    }
                    self.bump();
                }
                TokenKind::Ident if !seen_type && self.at_typedef_name() => {
                    let name = self.intern(t);
                    self.bump();
                    specs.type_specs.push(TypeSpec::TypedefName(Ident { name, span: t.span }));
                    seen_type = true;
                }
                _ => break,
            }
        }
        specs.span = start.to(self.prev_span());
        if specs.type_specs.is_empty() && specs.storage.is_none() && specs.qualifiers.is_empty() && !specs.is_inline && !specs.is_noreturn && specs.alignas.is_none() {
            return self.error_expected("declaration specifiers");
        }
        if specs.type_specs.is_empty() {
            // Implicit int is not valid C99+; be explicit.
            self.diags.error(specs.span, "type specifier missing, defaults to 'int' is not allowed in C11");
            self.error_count += 1;
            specs.type_specs.push(TypeSpec::Int(specs.span));
        }
        Ok(specs)
    }

    fn struct_or_union_spec(&mut self) -> PResult<StructSpec> {
        self.nested(Self::struct_or_union_spec_unlimited)
    }

    fn struct_or_union_spec_unlimited(&mut self) -> PResult<StructSpec> {
        let kw = self.bump(); // struct / union
        let mut attrs = self.attributes()?;
        let name = if self.peek().kind == TokenKind::Ident {
            let t = self.bump();
            Some(Ident { name: self.intern(t), span: t.span })
        } else {
            None
        };
        let members = if self.eat_punct(Punct::LBrace) {
            let mut members = Vec::new();
            while !self.at_punct(Punct::RBrace) && !self.at_eof() {
                if self.at_kw(Keyword::PragmaPack) {
                    let at = self.peek().span;
                    self.pragma_pack()?;
                    self.diags.report(
                        frc_diagnostics::Diagnostic::error("#pragma pack inside a struct or union is not supported by this version of frcc")
                            .with_span(at)
                            .with_code("E0900"),
                    );
                    self.error_count += 1;
                    continue;
                }
                if self.at_kw(Keyword::StaticAssert) {
                    // Permitted in C11 struct bodies; parse and drop (sema
                    // currently checks static asserts only at block/file scope).
                    let sa = self.static_assert()?;
                    self.diags.warning(sa.span, "_Static_assert inside struct is parsed but not checked");
                    continue;
                }
                match self.struct_member_decl() {
                    Ok(m) => members.push(m),
                    Err(ParseError) => self.synchronize(false),
                }
            }
            self.expect_punct(Punct::RBrace)?;
            attrs.extend(self.attributes()?);
            Some(members)
        } else {
            if name.is_none() {
                return self.error_expected("identifier or '{' after 'struct'/'union'");
            }
            None
        };
        Ok(StructSpec { name, members, attrs, span: kw.span.to(self.prev_span()) })
    }

    fn struct_member_decl(&mut self) -> PResult<StructMemberDecl> {
        self.skip_extension();
        let start = self.peek().span;
        let specs = self.decl_specs(false)?;
        let mut declarators = Vec::new();
        if !self.at_punct(Punct::Semi) {
            loop {
                let declarator = if self.at_punct(Punct::Colon) { None } else { Some(self.declarator(DeclKind::Concrete)?) };
                if declarator.is_some() && self.at_punct(Punct::Colon) && self.pos == self.attrs_end {
                    // gcc's order is declarator, width, attributes
                    // (`unsigned a : 3 __attribute__((mode(QI)))`): a width
                    // after the declarator's attributes is a syntax error.
                    let found = self.describe_next();
                    return self.error(self.peek().span, format!("expected ',', ';' or '}}' before {found}"));
                }
                let bit_width = if self.eat_punct(Punct::Colon) { Some(self.constant_expression()?) } else { None };
                if declarator.is_none() && bit_width.is_none() {
                    return self.error_expected("member declarator");
                }
                let attrs = self.attributes()?;
                declarators.push(StructDeclarator { declarator, bit_width, attrs });
                if !self.eat_punct(Punct::Comma) {
                    break;
                }
            }
        }
        self.expect_punct(Punct::Semi)?;
        Ok(StructMemberDecl { specs, declarators, span: start.to(self.prev_span()) })
    }

    fn enum_spec(&mut self) -> PResult<EnumSpec> {
        let kw = self.bump();
        let mut attrs = self.attributes()?;
        let name = if self.peek().kind == TokenKind::Ident {
            let t = self.bump();
            Some(Ident { name: self.intern(t), span: t.span })
        } else {
            None
        };
        let enumerators = if self.eat_punct(Punct::LBrace) {
            let mut list = Vec::new();
            while !self.at_punct(Punct::RBrace) {
                let t = self.peek();
                if t.kind != TokenKind::Ident {
                    return self.error_expected("enumerator name");
                }
                self.not_a_function_name(t)?;
                self.bump();
                let name = Ident { name: self.intern(t), span: t.span };
                self.declare_name(name.name, false);
                let ea = self.attributes()?;
                self.hints_only(&ea, "an enumerator");
                let value = if self.eat_punct(Punct::Eq) { Some(self.constant_expression()?) } else { None };
                list.push(Enumerator { name, value });
                if !self.eat_punct(Punct::Comma) {
                    break;
                }
            }
            self.expect_punct(Punct::RBrace)?;
            if list.is_empty() {
                return self.error(kw.span.to(self.prev_span()), "use of empty enum");
            }
            attrs.extend(self.attributes()?);
            Some(list)
        } else {
            if name.is_none() {
                return self.error_expected("identifier or '{' after 'enum'");
            }
            None
        };
        Ok(EnumSpec { name, enumerators, attrs, span: kw.span.to(self.prev_span()) })
    }

    fn type_qualifiers(&mut self) -> TypeQualifiers {
        let mut q = TypeQualifiers::default();
        loop {
            match self.peek().kind {
                TokenKind::Keyword(Keyword::Const) => q.is_const = true,
                TokenKind::Keyword(Keyword::Volatile) => q.is_volatile = true,
                TokenKind::Keyword(Keyword::Restrict) => q.is_restrict = true,
                TokenKind::Keyword(Keyword::Atomic) => q.is_atomic = true,
                _ => return q,
            }
            self.bump();
        }
    }

    /// declarator / abstract-declarator.
    pub(crate) fn declarator(&mut self, kind: DeclKind) -> PResult<Declarator> {
        self.nested(|p| p.declarator_unlimited(kind))
    }

    fn declarator_unlimited(&mut self, kind: DeclKind) -> PResult<Declarator> {
        let start = self.peek().span;
        let mut attrs = self.attributes()?;
        // Pointers (outermost in type construction; applied last).
        let mut pointers: Vec<TypeQualifiers> = Vec::new();
        while self.eat_punct(Punct::Star) {
            let q = self.type_qualifiers();
            // `* __attribute__((…)) const p`: on the pointer type.
            let pa = self.attributes()?;
            self.pointer_attributes(&pa);
            let q2 = self.type_qualifiers();
            pointers.push(TypeQualifiers { is_const: q.is_const || q2.is_const, is_volatile: q.is_volatile || q2.is_volatile, is_restrict: q.is_restrict || q2.is_restrict, is_atomic: q.is_atomic || q2.is_atomic });
        }
        let (name, mut derived, inner_attrs) = self.direct_declarator(kind)?;
        attrs.extend(inner_attrs);
        attrs.extend(self.attributes()?);
        for q in pointers.into_iter().rev() {
            derived.push(DerivedDecl::Pointer(q));
        }
        // Every derivation is one level of the type (`int ***p`, `a[1][2]`).
        if derived.len() > crate::MAX_NESTING_DEPTH as usize {
            return self.error(start, format!("declarator is too complex (the limit is {} pointer, array and function derivations)", crate::MAX_NESTING_DEPTH));
        }
        Ok(Declarator { name, derived, attrs, span: start.to(self.prev_span()) })
    }

    /// Returns the name (if any) and the derived chain of a direct
    /// declarator: inner declarator's chain followed by suffixes.
    fn direct_declarator(&mut self, kind: DeclKind) -> PResult<(Option<Ident>, Vec<DerivedDecl>, Vec<Attribute>)> {
        let t = self.peek();
        let (name, mut derived, attrs): (Option<Ident>, Vec<DerivedDecl>, Vec<Attribute>) = match t.kind {
            TokenKind::Ident if kind != DeclKind::Abstract => {
                self.not_a_function_name(t)?;
                self.bump();
                (Some(Ident { name: self.intern(t), span: t.span }), Vec::new(), Vec::new())
            }
            TokenKind::Punct(Punct::LParen) if self.paren_starts_nested_declarator(kind) => {
                self.bump();
                let inner = self.declarator(kind)?;
                self.expect_punct(Punct::RParen)?;
                (inner.name, inner.derived, inner.attrs)
            }
            _ => {
                if kind == DeclKind::Concrete {
                    return self.error_expected("identifier or '('");
                }
                (None, Vec::new(), Vec::new())
            }
        };
        // Suffixes bind tighter than the pointers but looser than the inner
        // declarator, so they go after inner.derived.
        loop {
            if self.at_punct(Punct::LBracket) {
                let open = self.bump().span;
                let mut is_static = self.eat_kw(Keyword::Static);
                let qualifiers = self.type_qualifiers();
                if !is_static {
                    is_static = self.eat_kw(Keyword::Static);
                }
                let (size, is_star) = if self.at_punct(Punct::Star) && self.peek_at(1).is_punct(Punct::RBracket) {
                    self.bump();
                    (None, true)
                } else if self.at_punct(Punct::RBracket) {
                    (None, false)
                } else {
                    (Some(self.assignment_expression()?), false)
                };
                self.expect_punct(Punct::RBracket)?;
                derived.push(DerivedDecl::Array(ArrayDecl { size, qualifiers, is_static, is_star, span: open.to(self.prev_span()) }));
            } else if self.at_punct(Punct::LParen) {
                let open = self.bump().span;
                let f = self.parameter_list(open)?;
                derived.push(DerivedDecl::Function(f));
            } else {
                break;
            }
        }
        Ok((name, derived, attrs))
    }

    /// After seeing `(` in a direct declarator position, decide whether it
    /// opens a nested declarator (true) or a parameter list (false).
    fn paren_starts_nested_declarator(&self, kind: DeclKind) -> bool {
        let n = self.peek_at(1);
        match n.kind {
            TokenKind::Punct(Punct::Star | Punct::LParen | Punct::LBracket) | TokenKind::Keyword(Keyword::Attribute) => true,
            TokenKind::Punct(Punct::RParen) => false, // `()` = function with no params
            TokenKind::Ident => kind != DeclKind::Abstract && !self.at_typedef_name_at(1),
            TokenKind::Keyword(_) => false,
            _ => false,
        }
    }

    /// Parse `parameter-type-list )` after the opening paren.
    fn parameter_list(&mut self, open: Span) -> PResult<FunctionDecl> {
        if self.eat_punct(Punct::RParen) {
            return Ok(FunctionDecl { params: Vec::new(), variadic: false, has_prototype: false, span: open.to(self.prev_span()) });
        }
        // `(void)`
        if self.at_kw(Keyword::Void) && self.peek_at(1).is_punct(Punct::RParen) {
            self.bump();
            self.bump();
            return Ok(FunctionDecl { params: Vec::new(), variadic: false, has_prototype: true, span: open.to(self.prev_span()) });
        }
        let mut params = Vec::new();
        let mut variadic = false;
        let mut unprototyped = false;
        self.push_scope();
        let result = (|| -> PResult<()> {
            loop {
                if self.eat_punct(Punct::Ellipsis) {
                    variadic = true;
                    break;
                }
                let pstart = self.peek().span;
                // GNU attributes may start a parameter declaration
                // (OpenSSL's `ossl_unused void *vctx` under `__GNUC__`);
                // declaration specifiers must follow, as in gcc.
                let lead = if self.at_kw(Keyword::Attribute) { self.attributes()? } else { Vec::new() };
                if !lead.is_empty() && !self.at_declaration_start() {
                    let t = self.peek();
                    if t.is_punct(Punct::RParen) && params.is_empty() {
                        // `f(__attribute__((…)))`: gcc reads `f()`.
                        self.hints_only(&lead, "an empty parameter list");
                        unprototyped = true;
                        break;
                    }
                    if t.kind == TokenKind::Ident {
                        let name = self.text(t).to_string();
                        return self.error(t.span, format!("unknown type name '{name}'"));
                    }
                    let found = self.describe_next();
                    return self.error(t.span, format!("expected declaration specifiers or '...' before {found}"));
                }
                if !self.at_declaration_start() {
                    if self.peek().kind == TokenKind::Ident {
                        return self.error(self.peek().span, "K&R-style identifier lists are not supported; declare parameter types");
                    }
                    return self.error_expected("parameter declaration");
                }
                let mut specs = self.decl_specs(true)?;
                if !lead.is_empty() {
                    let mut attrs = lead;
                    attrs.append(&mut specs.attrs);
                    specs.attrs = attrs;
                }
                if let Some((sc, span)) = specs.storage {
                    if sc != StorageClass::Register {
                        return self.error(span, "invalid storage class specifier in function declarator");
                    }
                }
                if let Some((ts, span)) = specs.thread {
                    return self.error(span, format!("storage class '{}' specified for a parameter", ts.spelling()));
                }
                let declarator = self.declarator(DeclKind::Either)?;
                if let Some(n) = declarator.name {
                    self.declare_name(n.name, false);
                }
                params.push(ParamDecl { specs, declarator, span: pstart.to(self.prev_span()) });
                if !self.eat_punct(Punct::Comma) {
                    break;
                }
            }
            Ok(())
        })();
        self.pop_scope();
        result?;
        self.expect_punct(Punct::RParen)?;
        Ok(FunctionDecl { params, variadic, has_prototype: !unprototyped, span: open.to(self.prev_span()) })
    }

    /// type-name: specifier-qualifier-list abstract-declarator?
    pub(crate) fn type_name(&mut self) -> PResult<TypeName> {
        let start = self.peek().span;
        let specs = self.decl_specs(false)?;
        let declarator = self.declarator(DeclKind::Abstract)?;
        Ok(TypeName { specs, declarator, span: start.to(self.prev_span()) })
    }

    pub(crate) fn initializer(&mut self) -> PResult<Initializer> {
        self.nested(Self::initializer_unlimited)
    }

    fn initializer_unlimited(&mut self) -> PResult<Initializer> {
        if self.at_punct(Punct::LBrace) {
            Ok(Initializer::List(self.initializer_list()?))
        } else {
            Ok(Initializer::Expr(self.assignment_expression()?))
        }
    }

    pub(crate) fn initializer_list(&mut self) -> PResult<InitList> {
        let open = self.expect_punct(Punct::LBrace)?.span;
        let mut items = Vec::new();
        while !self.at_punct(Punct::RBrace) {
            let mut designators = Vec::new();
            loop {
                if self.eat_punct(Punct::LBracket) {
                    let e = self.constant_expression()?;
                    if self.eat_punct(Punct::Ellipsis) {
                        // GNU `[first ... last]`.
                        let last = self.constant_expression()?;
                        self.expect_punct(Punct::RBracket)?;
                        designators.push(Designator::IndexRange(e, last));
                    } else {
                        self.expect_punct(Punct::RBracket)?;
                        designators.push(Designator::Index(e));
                    }
                } else if self.eat_punct(Punct::Dot) {
                    let t = self.peek();
                    if t.kind != TokenKind::Ident {
                        return self.error_expected("member name after '.'");
                    }
                    self.bump();
                    designators.push(Designator::Member(Ident { name: self.intern(t), span: t.span }));
                } else {
                    break;
                }
            }
            if !designators.is_empty() {
                self.expect_punct(Punct::Eq)?;
            }
            let init = self.initializer()?;
            items.push(DesignatedInit { designators, init });
            if !self.eat_punct(Punct::Comma) {
                break;
            }
        }
        self.expect_punct(Punct::RBrace)?;
        Ok(InitList { items, span: open.to(self.prev_span()) })
    }
}

/// The keyword of a storage class (diagnostics).
fn storage_name(sc: StorageClass) -> &'static str {
    match sc {
        StorageClass::Typedef => "typedef",
        StorageClass::Extern => "extern",
        StorageClass::Static => "static",
        StorageClass::Auto => "auto",
        StorageClass::Register => "register",
    }
}

/// Which kind of declarator is acceptable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeclKind {
    /// Must have an identifier.
    Concrete,
    /// Must not have an identifier (type names).
    Abstract,
    /// Parameters: identifier optional.
    Either,
}

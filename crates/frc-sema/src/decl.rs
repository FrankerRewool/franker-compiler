//! Declarations: specifiers → types, declarators, globals, functions.

use crate::hir::{self, FuncId, GlobalId, Linkage};
use crate::attrs::AttrPlace;
use crate::types::{FieldAttrs, FieldDecl, FuncType, IntKind, QualType, Quals, RecordOpts, TypeId, TypeKind};
use crate::{DeclInfo, DeclKind, FuncCtx, SResult, Sema, SemaError, Tag};
use frc_ast::{self as ast, DeclSpecs, Declarator, DerivedDecl, Ident, StorageClass, Symbol, TypeSpec};
use frc_diagnostics::Span;
use std::collections::HashMap;

impl Sema<'_> {
    // --- specifiers -----------------------------------------------------------

    /// Resolve declaration specifiers to a qualified type. Struct/union/enum
    /// specifiers with bodies are registered as a side effect.
    pub(crate) fn type_from_specs(&mut self, specs: &DeclSpecs) -> SResult<QualType> {
        let t = self.type_from_specs_inner(specs)?;
        self.check_atomic(t, specs.span)?;
        Ok(t)
    }

    /// An `_Atomic` type (G9): an integer, a pointer, `float` or `double`
    /// — what the atomic instructions of 1 to 8 bytes cover. A 16-byte one
    /// (`long double`, `__int128`) or a struct or union would need
    /// `cmpxchg16b` or libatomic (`E0900`); arrays, functions and `void`
    /// cannot be atomic (C11 6.7.2.4, 6.7.3).
    pub(crate) fn check_atomic(&mut self, t: QualType, span: frc_diagnostics::Span) -> SResult<()> {
        if !t.quals.is_atomic {
            return Ok(());
        }
        match self.types.kind(t.ty).clone() {
            TypeKind::Int(k) if k.is_wide() => self.unsupported(span, "_Atomic __int128 (16 bytes: cmpxchg16b or libatomic)"),
            TypeKind::Int(_) | TypeKind::Pointer(_) => Ok(()),
            TypeKind::Float(crate::types::FloatKind::LongDouble) => self.unsupported(span, "_Atomic long double (16 bytes: cmpxchg16b or libatomic)"),
            TypeKind::Float(_) => Ok(()),
            // (8 to 32 bytes accessed as one unit: a 16-byte compare-and-swap
            // or libatomic for most of them.)
            TypeKind::Complex(_) => self.unsupported(span, "an _Atomic complex type"),
            TypeKind::Record(_) => self.unsupported(span, "an _Atomic struct or union"),
            TypeKind::Array(..) => self.error(span, "_Atomic cannot be applied to an array type"),
            TypeKind::Function(_) => self.error(span, "_Atomic cannot be applied to a function type"),
            TypeKind::Void => self.error(span, "_Atomic cannot be applied to 'void'"),
        }
    }

    fn type_from_specs_inner(&mut self, specs: &DeclSpecs) -> SResult<QualType> {
        let quals = Quals::from_ast(specs.qualifiers);
        let (mut void, mut char_, mut short, mut int, mut long, mut float, mut double, mut signed, mut unsigned, mut bool_, mut complex) =
            (0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
        let mut int128 = 0;
        let mut other: Option<TypeId> = None;
        // The qualifiers of the operand of a `typeof`.
        let mut typeof_quals = Quals::default();
        for ts in &specs.type_specs {
            match ts {
                TypeSpec::Void(_) => void += 1,
                TypeSpec::Char(_) => char_ += 1,
                TypeSpec::Short(_) => short += 1,
                TypeSpec::Int(_) => int += 1,
                TypeSpec::Long(_) => long += 1,
                TypeSpec::Float(_) => float += 1,
                TypeSpec::Double(_) => double += 1,
                TypeSpec::Signed(_) => signed += 1,
                TypeSpec::Unsigned(_) => unsigned += 1,
                TypeSpec::Bool(_) => bool_ += 1,
                TypeSpec::Complex(_) => complex += 1,
                TypeSpec::Int128(_) => int128 += 1,
                // C11 `_Atomic(type-name)`.
                TypeSpec::Atomic(tn, _) => {
                    let ty = self.type_name_type(tn)?;
                    if other.is_some() {
                        return self.error(specs.span, "two or more data types in declaration specifiers");
                    }
                    if ty.quals.is_atomic || ty.quals.is_const || ty.quals.is_volatile || self.types.is_array(ty.ty) || self.types.is_function(ty.ty) {
                        return self.error(specs.span, format!("_Atomic cannot be applied to type '{}'", self.type_name(ty)));
                    }
                    other = Some(ty.ty);
                    typeof_quals = Quals { is_atomic: true, ..Quals::NONE };
                }
                TypeSpec::Struct(s) => {
                    let t = self.struct_spec(s, false)?;
                    other = Some(t);
                }
                TypeSpec::Union(s) => {
                    let t = self.struct_spec(s, true)?;
                    other = Some(t);
                }
                TypeSpec::Enum(e) => {
                    let t = self.enum_spec(e)?;
                    other = Some(t);
                }
                TypeSpec::TypedefName(id) => match self.lookup(id.name) {
                    Some(DeclInfo { kind: DeclKind::Typedef, ty, .. }) => {
                        let ty = *ty;
                        // Qualifiers on the typedef combine with the use's.
                        if other.is_some() || void + char_ + short + int + long + float + double + signed + unsigned + bool_ + int128 + complex > 0 {
                            return self.error(id.span, "cannot combine typedef name with other type specifiers");
                        }
                        return Ok(QualType { ty: ty.ty, quals: ty.quals.union(quals) });
                    }
                    _ => return self.error(id.span, format!("unknown type name '{}'", self.name(id.name))),
                },
                TypeSpec::Typeof(t) => {
                    let ty = self.typeof_type(t)?;
                    if other.is_some() {
                        return self.error(t.span, "two or more data types in declaration specifiers");
                    }
                    // Qualifiers of the operand's type and of the use combine.
                    other = Some(ty.ty);
                    typeof_quals = ty.quals;
                }
                TypeSpec::AutoType(sp) => return self.error(*sp, "'__auto_type' needs a declaration with an initializer"),
            }
        }
        let bad = |s: &mut Self| -> SResult<QualType> { s.error(specs.span, "invalid combination of type specifiers") };
        if complex > 0 {
            // G13: `_Complex` with `float`, `double` or `long double`; alone
            // it means `_Complex double` (gcc, a pedantic warning only).
            // gcc's complex integer types (`_Complex int`) do not exist here.
            if complex > 1 || other.is_some() || void + bool_ > 0 {
                return bad(self);
            }
            if char_ + short + int + signed + unsigned + int128 > 0 || (long > 0 && float + double == 0) {
                return self.unsupported(specs.span, "complex integer types (GNU '_Complex int')");
            }
            let k = if float == 1 {
                if double + long > 0 {
                    return bad(self);
                }
                crate::types::FloatKind::Float
            } else if double > 1 || long > 1 {
                return bad(self);
            } else if long == 1 {
                crate::types::FloatKind::LongDouble
            } else {
                crate::types::FloatKind::Double
            };
            return Ok(QualType { ty: self.types.complex_of(k), quals });
        }
        if let Some(t) = other {
            if void + char_ + short + int + long + float + double + signed + unsigned + bool_ + int128 > 0 {
                return bad(self);
            }
            return Ok(QualType { ty: t, quals: quals.union(typeof_quals) });
        }
        if signed + unsigned > 1 || long > 2 || void + char_ + short + int + float + double + bool_ > 2 {
            return bad(self);
        }
        // GNU `__int128`: only `signed` or `unsigned` may go with it.
        if int128 > 0 {
            if int128 > 1 || void + char_ + short + int + long + float + double + bool_ > 0 {
                return bad(self);
            }
            let k = if unsigned == 1 { IntKind::UInt128 } else { IntKind::Int128 };
            return Ok(QualType { ty: self.types.int(k), quals });
        }
        let ty = if void == 1 {
            if char_ + short + int + long + float + double + signed + unsigned + bool_ > 0 {
                return bad(self);
            }
            self.types.void
        } else if bool_ == 1 {
            if char_ + short + int + long + float + double + signed + unsigned > 0 {
                return bad(self);
            }
            self.types.bool_
        } else if float == 1 {
            if char_ + short + int + long + double + signed + unsigned > 0 {
                return bad(self);
            }
            self.types.float
        } else if double == 1 {
            if char_ + short + int + signed + unsigned > 0 || long > 1 {
                return bad(self);
            }
            if long == 1 {
                // A type of its own (x87 80-bit), never `double`.
                self.types.long_double
            } else {
                self.types.double
            }
        } else if char_ == 1 {
            if short + int + long > 0 {
                return bad(self);
            }
            let k = if unsigned == 1 {
                IntKind::UChar
            } else if signed == 1 {
                IntKind::SChar
            } else {
                IntKind::Char
            };
            self.types.int(k)
        } else {
            // short / int / long / long long with optional signedness.
            if int > 1 || (short == 1 && long > 0) {
                return bad(self);
            }
            let k = match (short, long) {
                (1, _) => IntKind::Short,
                (_, 0) => IntKind::Int,
                (_, 1) => IntKind::Long,
                _ => IntKind::LongLong,
            };
            let k = if unsigned == 1 { k.to_unsigned() } else { k };
            self.types.int(k)
        };
        Ok(QualType { ty, quals })
    }

    /// GNU `typeof(type-name)` / `typeof(expression)`: the operand's type
    /// with its qualifiers. An expression is not evaluated (arrays and
    /// functions do not decay, as with `sizeof`); a bit-field has no type of
    /// its own.
    pub(crate) fn typeof_type(&mut self, t: &ast::TypeofSpec) -> SResult<QualType> {
        match &t.arg {
            ast::TypeofArg::Type(tn) => self.type_name_type(tn),
            ast::TypeofArg::Expr(e) => {
                let before = self.stats.expressions_typed;
                let x = self.expr(e)?;
                self.stats.expressions_typed = before;
                if x.bitfield().is_some() {
                    return self.error(t.span, "'typeof' applied to a bit-field");
                }
                Ok(x.ty)
            }
        }
    }

    fn struct_spec(&mut self, s: &ast::StructSpec, is_union: bool) -> SResult<TypeId> {
        let kw = if is_union { "union" } else { "struct" };
        let record = match (&s.name, &s.members) {
            (Some(name), None) => match self.lookup_tag(name.name) {
                Some(Tag::Record(r)) => {
                    if self.types.record(r).is_union != is_union {
                        return self.error(s.span, format!("use of '{}' with tag type that does not match previous declaration", self.name(name.name)));
                    }
                    r
                }
                Some(Tag::Enum { .. }) => {
                    return self.error(s.span, format!("use of '{}' with tag type that does not match previous declaration", self.name(name.name)));
                }
                None => {
                    let r = self.types.new_record(Some(name.name), is_union);
                    self.declare_tag(name.name, Tag::Record(r));
                    r
                }
            },
            (name, Some(members)) => {
                let r = match name.map(|n| (n, self.lookup_tag_current(n.name))) {
                    Some((n, Some(Tag::Record(r)))) => {
                        if self.types.record(r).fields.is_some() {
                            return self.error(s.span, format!("redefinition of '{kw} {}'", self.name(n.name)));
                        }
                        if self.types.record(r).is_union != is_union {
                            return self.error(s.span, format!("use of '{}' with tag type that does not match previous declaration", self.name(n.name)));
                        }
                        r
                    }
                    Some((n, Some(Tag::Enum { .. }))) => {
                        return self.error(s.span, format!("redefinition of '{}' as different kind of tag", self.name(n.name)));
                    }
                    Some((n, None)) => {
                        let r = self.types.new_record(Some(n.name), is_union);
                        self.declare_tag(n.name, Tag::Record(r));
                        r
                    }
                    None => self.types.new_record(None, is_union),
                };
                let rec = self.gnu_attributes(&s.attrs, AttrPlace::Record)?;
                let (fields, attrs) = self.struct_members(members, is_union)?;
                let opts = RecordOpts { packed: rec.packed, align: rec.aligned, pack: self.pack };
                if let Err(what) = self.types.complete_record_with(r, fields, &attrs, opts) {
                    return self.unsupported(s.span, &what);
                }
                // `union __attribute__((transparent_union)) U { … }` or
                // `union U { … } __attribute__((transparent_union))` (§34).
                if let Some(span) = rec.transparent {
                    let t = QualType::new(self.types.record_type(r));
                    self.make_transparent(t, span, true)?;
                }
                r
            }
            (None, None) => unreachable!("parser requires a name or a body"),
        };
        if s.members.is_none() && !s.attrs.is_empty() {
            // `struct __attribute__((…)) S` without a body: only hints.
            // gcc ignores `transparent_union` there without a word (§34).
            let a = self.gnu_attributes(s.attrs.iter().filter(|a| a.name != "transparent_union"), AttrPlace::TypeName)?;
            if let Some(m) = a.mode {
                return self.error(m.span, format!("mode '{}' applied to inappropriate type", m.name));
            }
        }
        Ok(self.types.record_type(record))
    }

    /// Analyze the member declarations of a struct/union body.
    /// Also returns each member's attributes (`packed`, `aligned`,
    /// `_Alignas`).
    fn struct_members(&mut self, members: &[ast::StructMemberDecl], is_union: bool) -> SResult<(Vec<FieldDecl>, Vec<FieldAttrs>)> {
        let mut fields: Vec<FieldDecl> = Vec::new();
        let mut field_attrs: Vec<FieldAttrs> = Vec::new();
        let mut seen: HashMap<Symbol, Span> = HashMap::new();
        let mut named = 0usize;
        let dup = |s: &mut Self, seen: &mut HashMap<Symbol, Span>, name: Symbol, span: Span| -> SResult<()> {
            if let Some(prev) = seen.insert(name, span) {
                s.diags.report(
                    frc_diagnostics::Diagnostic::error(format!("duplicate member '{}'", s.name(name)))
                        .with_span(span)
                        .with_note(Some(prev), "previous declaration is here"),
                );
                return Err(SemaError);
            }
            Ok(())
        };
        for (mi, m) in members.iter().enumerate() {
            let base = self.type_from_specs(&m.specs)?;
            if m.specs.storage.is_some() {
                return self.error(m.span, "storage class specified for a member");
            }
            if m.declarators.is_empty() {
                // C11 anonymous struct/union member: an untagged struct or
                // union definition without a declarator.
                let anonymous = m.specs.type_specs.iter().any(|t| matches!(t, TypeSpec::Struct(s) | TypeSpec::Union(s) if s.name.is_none() && s.members.is_some()));
                if anonymous {
                    let TypeKind::Record(inner) = self.types.kind(base.ty).clone() else { unreachable!("record type") };
                    for n in self.types.member_names(inner) {
                        dup(self, &mut seen, n, m.span)?;
                    }
                    named += 1;
                    let a = self.gnu_attributes(&m.specs.attrs, AttrPlace::Member)?;
                    // A struct or union takes no mode: gcc's error.
                    let base = self.with_mode(base, &a, false)?;
                    let natural = self.types.size_align(base.ty).map_or(1, |(_, a)| a);
                    let alignas = self.alignas(&m.specs, natural)?;
                    field_attrs.push(FieldAttrs { packed: a.packed, align: a.aligned.max(alignas) });
                    fields.push(FieldDecl { name: None, ty: base, bit_width: None });
                } else {
                    self.warn(m.span, "declaration does not declare anything");
                }
                continue;
            }
            for (di, sd) in m.declarators.iter().enumerate() {
                let is_last = mi + 1 == members.len() && di + 1 == m.declarators.len();
                let (ty, name, span) = match &sd.declarator {
                    Some(d) => (self.declarator_type(base, d)?, d.name.map(|n| n.name), d.span),
                    None => (base, None, m.span),
                };
                let shown = |s: &Self| name.map_or_else(|| "<anonymous>".to_string(), |n| s.name(n).to_string());
                let decl_attrs = sd.declarator.iter().flat_map(|d| d.attrs.iter());
                let a = self.gnu_attributes(m.specs.attrs.iter().chain(decl_attrs).chain(sd.attrs.iter()), AttrPlace::Member)?;
                // `mode` gives the member another type (§34); gcc checks a
                // bit-field's width against the type as declared.
                let eb = self.enum_base(&m.specs, sd.declarator.as_ref().map_or(&[][..], |d| &d.derived));
                let moded = self.with_mode(ty, &a, eb)?;
                if let Some(wexpr) = &sd.bit_width {
                    let Some(k) = self.types.int_kind(ty.ty) else {
                        return self.error(span, format!("bit-field '{}' has non-integral type '{}'", shown(self), self.type_name(ty)));
                    };
                    if k.is_wide() || self.types.is_wide_int(moded.ty) {
                        // Bit-field storage units are at most 64 bits here.
                        return self.unsupported(span, &format!("a bit-field of type '{}'", self.type_name(if k.is_wide() { ty } else { moded })));
                    }
                    let ex = self.expr_rvalue(wexpr)?;
                    let w = self.int_const(&ex, wexpr.span)?;
                    if w < 0 {
                        return self.error(wexpr.span, format!("bit-field '{}' has negative width ({w})", shown(self)));
                    }
                    let max = if k == IntKind::Bool { 1 } else { i128::from(k.bits()) };
                    if w > max {
                        return self.error(wexpr.span, format!("width of bit-field '{}' ({w} bits) exceeds the width of its type ({max} bit{})", shown(self), if max == 1 { "" } else { "s" }));
                    }
                    if w == 0 && name.is_some() {
                        return self.error(wexpr.span, format!("named bit-field '{}' has zero width", shown(self)));
                    }
                    let mbits = self.types.int_kind(moded.ty).map_or(0, |k| i128::from(k.bits()));
                    if w > mbits {
                        // gcc keeps the width: a field wider than its type.
                        return self.unsupported(span, &format!("a bit-field of {w} bits whose 'mode' gives it the type '{}'", self.type_name(moded)));
                    }
                    let ty = moded;
                    if let Some(n) = name {
                        dup(self, &mut seen, n, span)?;
                        named += 1;
                    }
                    if a.aligned.is_some() {
                        return self.error(span, format!("alignment may not be specified for bit-field '{}'", shown(self)));
                    }
                    self.no_alignas(&m.specs, "a bit-field")?;
                    field_attrs.push(FieldAttrs { packed: a.packed, align: None });
                    fields.push(FieldDecl { name, ty, bit_width: Some(w as u32) });
                    continue;
                }
                let ty = moded;
                let Some(name) = name else { continue };
                if self.types.is_function(ty.ty) {
                    return self.error(span, format!("field '{}' declared as a function", self.name(name)));
                }
                if !self.types.is_complete(ty.ty) {
                    if matches!(self.types.kind(ty.ty), TypeKind::Array(_, None)) {
                        if is_union {
                            return self.error(span, format!("flexible array member '{}' in a union is not allowed", self.name(name)));
                        }
                        if !is_last {
                            return self.error(span, format!("flexible array member '{}' with type '{}' is not at the end of struct", self.name(name), self.type_name(ty)));
                        }
                        if named == 0 {
                            return self.error(span, format!("flexible array member '{}' in otherwise empty struct", self.name(name)));
                        }
                    } else {
                        return self.error(span, format!("field '{}' has incomplete type '{}'", self.name(name), self.type_name(ty)));
                    }
                }
                // A struct with a flexible array member may be a member of a
                // union (GCC and Clang accept it: the union gives its array
                // storage, `union { struct S s; char space[N]; }`), not of
                // a struct.
                if let TypeKind::Record(rr) = self.types.kind(ty.ty) {
                    if self.types.record(*rr).has_flexible && !is_union {
                        return self.error(span, format!("field '{}' has a type with a flexible array member", self.name(name)));
                    }
                }
                dup(self, &mut seen, name, span)?;
                named += 1;
                let natural = match self.types.kind(ty.ty) {
                    TypeKind::Array(e, None) => self.types.size_align(e.ty).map_or(1, |(_, a)| a),
                    _ => self.types.size_align(ty.ty).map_or(1, |(_, a)| a),
                };
                let alignas = self.alignas(&m.specs, natural)?;
                field_attrs.push(FieldAttrs { packed: a.packed, align: a.aligned.max(alignas) });
                fields.push(FieldDecl { name: Some(name), ty, bit_width: None });
            }
        }
        Ok((fields, field_attrs))
    }

    /// An enumeration, typed as gcc 13 types it (C23's rules, applied by
    /// gcc in every mode; docs/COMPAT_AUDIT.md §18). In the list, an
    /// enumerator that fits `int` is `int`, another has the type of its
    /// expression (at least `int`'s rank), an implicit one the type of the
    /// previous plus one (widened, same signedness, when that overflows).
    /// After the list the enumerated type is `unsigned int` or `int` when
    /// 32 bits hold every value (unsigned if none is negative), else
    /// `unsigned long` or `long`; if every value fits `int` the
    /// enumerators are `int`, otherwise all have the enumerated type.
    fn enum_spec(&mut self, e: &ast::EnumSpec) -> SResult<TypeId> {
        let int = self.types.int;
        let attrs = self.gnu_attributes(&e.attrs, AttrPlace::Enum)?;
        let list = match (&e.name, &e.enumerators) {
            (Some(name), None) => {
                if let Some(m) = attrs.mode {
                    // gcc accepts it; measured, the definition that follows
                    // does not have the mode.
                    return self.unsupported(m.span, "attribute 'mode' on an enumeration declared without its list");
                }
                return match self.lookup_tag(name.name) {
                    Some(Tag::Enum { ty, .. }) => Ok(ty),
                    Some(Tag::Record(_)) => {
                        self.error(e.span, format!("use of '{}' with tag type that does not match previous declaration", self.name(name.name)))
                    }
                    None => {
                        // Forward reference to an enum is a constraint
                        // violation in ISO C but accepted by GCC; we accept
                        // it as incomplete (typed `int` until defined).
                        self.declare_tag(name.name, Tag::Enum { complete: false, ty: int });
                        Ok(int)
                    }
                };
            }
            (name, Some(list)) => {
                if let Some(n) = name {
                    match self.lookup_tag_current(n.name) {
                        Some(Tag::Enum { complete: true, .. }) => {
                            return self.error(e.span, format!("redefinition of 'enum {}'", self.name(n.name)));
                        }
                        Some(Tag::Record(_)) => {
                            return self.error(e.span, format!("redefinition of '{}' as different kind of tag", self.name(n.name)));
                        }
                        // Incomplete during its own list.
                        _ => self.declare_tag(n.name, Tag::Enum { complete: false, ty: int }),
                    }
                }
                list
            }
            (None, None) => unreachable!(),
        };
        let (uint, long, ulong) = (self.types.uint, self.types.long, self.types.ulong);
        let fits = |v: i128, t: TypeId| match t {
            t if t == int => i32::try_from(v).is_ok(),
            t if t == uint => u32::try_from(v).is_ok(),
            t if t == long => i64::try_from(v).is_ok(),
            _ => u64::try_from(v).is_ok(),
        };
        // (value, type in the list) of the previous enumerator.
        let mut prev: Option<(i128, TypeId)> = None;
        let mut decls = Vec::with_capacity(list.len());
        let (mut min, mut max) = (0i128, 0i128);
        for (k, en) in list.iter().enumerate() {
            let (value, ty) = match &en.value {
                Some(ve) => {
                    let ex = self.expr_rvalue(ve)?;
                    let v = self.int_const(&ex, ve.span)?;
                    let ty = if fits(v, int) {
                        int
                    } else {
                        let k = self.types.int_kind(ex.type_id()).expect("integer constant");
                        match (k.size() > 4, k.is_signed()) {
                            (false, false) => uint,
                            (true, false) => ulong,
                            (_, true) => long,
                        }
                    };
                    (v, ty)
                }
                None => match prev {
                    None => (0, int),
                    Some((p, pty)) => {
                        // The previous plus one: `int` if it fits, else the
                        // previous type or a wider one of its signedness
                        // (`unsigned long` past `long`: gcc would use
                        // `__int128` in the list, the same type after it).
                        let v = p + 1;
                        let wider: &[TypeId] = if pty == int || pty == long { &[int, long, ulong] } else { &[int, uint, ulong] };
                        match wider.iter().copied().find(|&t| fits(v, t)) {
                            Some(t) => (v, t),
                            None => return self.unsupported(en.name.span, "an enumerator needing more than 64 bits (gcc gives the enumeration type '__int128')"),
                        }
                    }
                },
            };
            if !fits(value, ty) {
                return self.unsupported(en.name.span, "an enumerator needing more than 64 bits (gcc gives the enumeration type '__int128')");
            }
            prev = Some((value, ty));
            (min, max) = if k == 0 { (value, value) } else { (min.min(value), max.max(value)) };
            if let Some(p) = self.lookup_current(en.name.name) {
                let prev_span = p.span;
                self.diags.report(
                    frc_diagnostics::Diagnostic::error(format!("redefinition of '{}'", self.name(en.name.name)))
                        .with_span(en.name.span)
                        .with_note(Some(prev_span), "previous definition is here"),
                );
                return Err(SemaError);
            }
            // The value's bits (`unsigned long` ones above `i64::MAX` too).
            let bits = if value < 0 { value as i64 } else { value as u64 as i64 };
            decls.push(self.declare(DeclInfo { name: en.name.name, ty: QualType::new(ty), kind: DeclKind::EnumConst(bits), span: en.name.span }));
        }
        let enum_ty = match (min >= 0, i32::try_from(min).is_ok() && i32::try_from(max).is_ok()) {
            (true, _) if u32::try_from(max).is_ok() => uint,
            (false, true) => int,
            (true, _) if u64::try_from(max).is_ok() => ulong,
            (false, _) if i64::try_from(min).is_ok() && i64::try_from(max).is_ok() => long,
            _ => return self.unsupported(e.span, "an enumeration needing more than 64 bits (gcc gives it the type '__int128')"),
        };
        // `enum __attribute__((mode(M))) E { … }` (§34): the enumerated
        // type has the integer mode M, with the signedness of its values,
        // which must fit (gcc's errors); enumerators that fit `int` stay
        // `int`, the others have that type.
        let enum_ty = match attrs.mode {
            None => enum_ty,
            Some(m) => {
                let frc_lexer::attributes::MachineMode::Int(n) = m.mode else {
                    return self.error(m.span, format!("cannot use mode '{}' for enumerated types", m.name));
                };
                let k = crate::attrs::int_kind_of_size(n, min < 0);
                if min < k.min_value() || (max >= 0 && max as u128 > k.max_value()) {
                    return self.error(m.span, "specified mode too small for enumerated values");
                }
                self.types.int(k)
            }
        };
        if !(fits(min, int) && fits(max, int)) {
            for d in decls {
                self.decls[d.0 as usize].ty = QualType::new(enum_ty);
            }
        }
        if let Some(n) = e.name {
            self.declare_tag(n.name, Tag::Enum { complete: true, ty: enum_ty });
        }
        Ok(enum_ty)
    }

    // --- declarators ------------------------------------------------------------

    /// Apply a declarator's derived chain to a base type.
    pub(crate) fn declarator_type(&mut self, base: QualType, d: &Declarator) -> SResult<QualType> {
        let mut cur = base;
        for der in d.derived.iter().rev() {
            cur = match der {
                DerivedDecl::Pointer(q) => QualType { ty: self.types.pointer_to(cur), quals: Quals::from_ast(*q) },
                DerivedDecl::Array(a) => {
                    if self.types.is_function(cur.ty) {
                        return self.error(a.span, "array of functions is not allowed");
                    }
                    if !self.types.is_complete(cur.ty) {
                        return self.error(a.span, format!("array has incomplete element type '{}'", self.type_name(cur)));
                    }
                    if let TypeKind::Record(rr) = self.types.kind(cur.ty) {
                        if self.types.record(*rr).has_flexible {
                            return self.error(a.span, format!("array of '{}', a struct with a flexible array member, is not allowed", self.type_name(cur)));
                        }
                    }
                    if a.is_star {
                        return self.unsupported(a.span, "variable length arrays");
                    }
                    let len = match &a.size {
                        None => None,
                        Some(e) => {
                            let ex = self.expr_rvalue(e)?;
                            match crate::const_eval::eval(&ex, &self.types).and_then(|v| v.as_int()) {
                                Some(v) if v < 0 => return self.error(e.span, "array size is negative"),
                                Some(v) if v > i128::from(u32::MAX) => return self.error(e.span, "array is too large"),
                                Some(v) => Some(v as u64),
                                None => {
                                    if self.types.is_integer(ex.type_id()) {
                                        return self.unsupported(e.span, "variable length arrays");
                                    }
                                    return self.error(e.span, "array size must be an integer constant expression");
                                }
                            }
                        }
                    };
                    // An element type whose alignment its size is not a
                    // multiple of (a typedef variant, §35: `typedef char
                    // c8 __attribute__((aligned(8)))`, `typedef struct
                    // { int a, b, c; } T12 __attribute__((aligned(8)))`):
                    // gcc's two errors (an empty struct may have any).
                    if let Some((size, align)) = self.types.size_align(cur.ty) {
                        if size > 0 && align > size {
                            return self.error(a.span, "alignment of array elements is greater than element size");
                        }
                        if size > 0 && size % align != 0 {
                            return self.error(a.span, "size of array element is not a multiple of its alignment");
                        }
                    }
                    // Qualifiers in `[]` are only valid on parameters; they
                    // apply to the pointer after adjustment, which we ignore.
                    QualType::new(self.types.array_of(cur, len))
                }
                DerivedDecl::Function(f) => {
                    if self.types.is_function(cur.ty) {
                        return self.error(f.span, "function cannot return a function");
                    }
                    if self.types.is_array(cur.ty) {
                        return self.error(f.span, "function cannot return an array");
                    }
                    let (params, variadic, has_prototype) = self.param_types(f)?;
                    let ft = FuncType { ret: cur, params: params.into_iter().map(|(_, t)| t).collect(), variadic, has_prototype };
                    QualType::new(self.types.function(ft))
                }
            };
        }
        Ok(cur)
    }

    /// Types (and names) of a parameter list, after array/function
    /// adjustment.
    pub(crate) fn param_types(&mut self, f: &ast::FunctionDecl) -> SResult<(Vec<(Option<Ident>, QualType)>, bool, bool)> {
        let mut out = Vec::with_capacity(f.params.len());
        self.push_scope();
        let r = (|| -> SResult<()> {
            for p in &f.params {
                let base = self.type_from_specs(&p.specs)?;
                self.no_alignas(&p.specs, "a parameter")?;
                let a = self.gnu_attributes(p.specs.attrs.iter().chain(&p.declarator.attrs), AttrPlace::Param)?;
                let ty = self.declarator_type(base, &p.declarator)?;
                if self.types.is_void(ty.ty) {
                    return self.error(p.span, "parameter cannot have 'void' type");
                }
                // gcc gives the mode to the adjusted type (`int p[2]
                // __attribute__((mode(DI)))` is a pointer: accepted).
                let eb = self.enum_base(&p.specs, &p.declarator.derived);
                let ty = self.adjust_param_type(ty);
                let ty = self.with_mode(ty, &a, eb)?;
                out.push((p.declarator.name, ty));
            }
            Ok(())
        })();
        self.pop_scope();
        r?;
        Ok((out, f.variadic, f.has_prototype))
    }

    /// C11 6.7.6.3p7-8: arrays and functions become pointers.
    pub(crate) fn adjust_param_type(&mut self, ty: QualType) -> QualType {
        match self.types.kind(ty.ty).clone() {
            TypeKind::Array(elem, _) => QualType::new(self.types.pointer_to(elem)),
            TypeKind::Function(_) => QualType::new(self.types.pointer_to(ty)),
            _ => ty,
        }
    }

    // --- declarations -------------------------------------------------------------

    /// Process a declaration. At block scope, returns the statements that
    /// initialize automatic variables.
    pub(crate) fn declaration(&mut self, d: &ast::Declaration) -> SResult<Vec<hir::Stmt>> {
        // GNU `__auto_type x = e;`: the type of `e`, which is analyzed here
        // once (an automatic variable is initialized from it directly; a
        // static one re-reads its constant initializer below).
        let mut auto_init: Option<hir::Expr> = None;
        let base = if d.specs.type_specs.iter().any(|t| matches!(t, TypeSpec::AutoType(_))) {
            let (ty, x) = self.auto_type_base(d)?;
            auto_init = Some(x);
            ty
        } else {
            self.type_from_specs(&d.specs)?
        };
        let storage = d.specs.storage.map(|(s, _)| s);
        if d.declarators.is_empty() {
            // `__attribute__((packed)) struct S { … };`: gcc ignores
            // attributes before the keyword when nothing is declared
            // (`transparent_union` without a word, §34).
            self.gnu_attributes(d.specs.attrs.iter().filter(|a| a.name != "transparent_union"), AttrPlace::Object)?;
            let has_tag = d.specs.type_specs.iter().any(|t| matches!(t, TypeSpec::Struct(_) | TypeSpec::Union(_) | TypeSpec::Enum(_)));
            if !has_tag {
                self.warn(d.span, "declaration does not declare anything");
            }
            return Ok(Vec::new());
        }
        // G10: `_Thread_local` / `__thread` (the parser has checked how it
        // combines with the storage class).
        let thread = d.specs.thread.map(|(t, _)| t);
        let mut stmts = Vec::new();
        for id in &d.declarators {
            let decl = &id.declarator;
            let Some(name) = decl.name else { continue };
            let mut ty = self.declarator_type(base, decl)?;
            if d.specs.is_inline && !self.types.is_function(ty.ty) {
                return self.error(decl.span, "'inline' can only appear on functions");
            }
            match storage {
                Some(StorageClass::Typedef) => {
                    self.no_alignas(&d.specs, "a typedef")?;
                    let a = self.gnu_attributes(d.specs.attrs.iter().chain(&decl.attrs), AttrPlace::Typedef)?;
                    let eb = self.enum_base(&d.specs, &decl.derived);
                    ty = self.with_mode(ty, &a, eb)?;
                    if let Some(n) = a.aligned {
                        ty = self.typedef_alignment(decl, ty, n)?;
                    }
                    // The typedef names a transparent duplicate of the
                    // union (§34; glibc's `__SOCKADDR_ARG`).
                    if let Some(span) = a.transparent {
                        ty = self.make_transparent(ty, span, false)?;
                    }
                    if let Some(prev) = self.lookup_current(name.name) {
                        // A variant of the same type (§35) is accepted and
                        // ignored, as by gcc: the first definition stays.
                        let same = matches!(prev.kind, DeclKind::Typedef)
                            && prev.ty.quals == ty.quals
                            && self.types.main_variant(prev.ty.ty) == self.types.main_variant(ty.ty);
                        if !same {
                            return self.error(decl.span, format!("redefinition of '{}' as different kind of symbol", self.name(name.name)));
                        }
                        continue;
                    }
                    let id = self.declare(DeclInfo { name: name.name, ty, kind: DeclKind::Typedef, span: name.span });
                    if eb {
                        self.enum_typedefs.insert(id.0);
                    }
                }
                _ if self.types.is_function(ty.ty) => {
                    self.no_alignas(&d.specs, "a function")?;
                    let mut fa = self.gnu_attributes(d.specs.attrs.iter().chain(&decl.attrs), AttrPlace::Function)?;
                    fa.sym.noreturn |= d.specs.is_noreturn;
                    if id.init.is_some() {
                        return self.error(decl.span, "function declaration cannot have an initializer");
                    }
                    if matches!(storage, Some(StorageClass::Auto | StorageClass::Register)) {
                        return self.error(decl.span, "invalid storage class for function declaration");
                    }
                    if thread.is_some() {
                        return self.error(decl.span, format!("invalid storage class for function '{}'", self.name(name.name)));
                    }
                    if !self.at_file_scope() && storage == Some(StorageClass::Static) {
                        return self.error(decl.span, "function declared in block scope cannot have 'static' storage class");
                    }
                    let f = self.declare_function(name, ty, storage, d.specs.is_inline, false)?;
                    self.function_symbol_attributes(f, &fa.sym, name.span)?;
                    if let Some(l) = &id.asm_label {
                        self.apply_function_label(f, l)?;
                    }
                }
                // gcc's wording; with a register name, a global register
                // variable (G11).
                Some(sc @ (StorageClass::Auto | StorageClass::Register)) if self.at_file_scope() => {
                    let n = self.name(name.name).to_string();
                    return match (sc, &id.asm_label) {
                        (StorageClass::Auto, _) => self.error(decl.span, format!("file-scope declaration of '{n}' specifies 'auto'")),
                        (_, None) => self.error(decl.span, format!("register name not specified for '{n}'")),
                        (_, Some(_)) => self.unsupported(decl.span, "a global register variable"),
                    };
                }
                Some(StorageClass::Extern) | None | Some(StorageClass::Static) if self.at_file_scope() || storage == Some(StorageClass::Extern) || (storage == Some(StorageClass::Static) && !self.at_file_scope()) => {
                    if !self.at_file_scope() && storage == Some(StorageClass::Extern) && id.init.is_some() {
                        return self.error(decl.span, "'extern' variable cannot have an initializer");
                    }
                    let (mty, align, sym, cleanup) = self.object_attributes(&d.specs, decl, ty)?;
                    ty = mty;
                    if cleanup.is_some() {
                        // gcc: a warning, and no effect.
                        self.warn(decl.span, "'cleanup' attribute ignored on a variable that is not automatic");
                    }
                    if !self.at_file_scope() && storage == Some(StorageClass::Static) {
                        if sym.weak || sym.alias.is_some() || sym.visibility.is_some() {
                            return self.error(decl.span, format!("'weak', 'alias' and 'visibility' need external linkage ('{}' is a static local)", self.name(name.name)));
                        }
                        let g = self.static_local(name, ty, id.init.as_ref(), align, thread.is_some(), decl.span)?;
                        self.module.globals[g.0 as usize].sym.merge(&sym);
                        if let Some(l) = &id.asm_label {
                            self.apply_global_label(g, l, false)?;
                        }
                    } else {
                        if sym.alias.is_some() && id.init.is_some() {
                            return self.error(decl.span, format!("'{}' defined both normally and as 'alias' attribute", self.name(name.name)));
                        }
                        let defined_before = self.globals_by_name.get(&name.name).is_some_and(|g| self.module.globals[g.0 as usize].init.is_some());
                        let g = self.declare_global(name, ty, storage, thread.is_some(), id.init.as_ref(), align, decl.span)?;
                        self.global_symbol_attributes(g, &sym, name.span)?;
                        if let Some(l) = &id.asm_label {
                            self.apply_global_label(g, l, defined_before)?;
                        }
                    }
                }
                _ => {
                    // Automatic variable.
                    if let Some(t) = thread {
                        return self.error(decl.span, format!("function-scope '{}' implicitly auto and declared '{}'", self.name(name.name), t.spelling()));
                    }
                    if self.types.is_void(ty.ty) {
                        return self.error(decl.span, format!("variable '{}' has incomplete type 'void'", self.name(name.name)));
                    }
                    if let Some(prev) = self.lookup_current(name.name) {
                        let prev_span = prev.span;
                        self.diags.report(
                            frc_diagnostics::Diagnostic::error(format!("redefinition of '{}'", self.name(name.name)))
                                .with_span(name.span)
                                .with_note(Some(prev_span), "previous definition is here"),
                        );
                        return Err(SemaError);
                    }
                    let (mty, align, sym, cleanup) = self.object_attributes(&d.specs, decl, ty)?;
                    ty = mty;
                    if sym.weak || sym.alias.is_some() || sym.visibility.is_some() || sym.section.is_some() {
                        return self.error(decl.span, format!("'weak', 'alias', 'visibility' and 'section' cannot be specified for a local variable ('{}')", self.name(name.name)));
                    }
                    if sym.used {
                        self.warn(decl.span, "'used' attribute ignored");
                    }
                    // The scope of the variable begins just after its
                    // declarator, so its own initializer may use it (C11
                    // 6.2.1p7): `T *p = malloc(sizeof *p);`.
                    let local = self.new_local(name.name, ty, name.span);
                    self.func().locals[local.0 as usize].align = align;
                    if sym.unused {
                        self.func().quiet_locals.push(local.0);
                    }
                    // G11: `register` (no address), and explicit register
                    // variables; gcc ignores a label on any other local.
                    if storage == Some(StorageClass::Register) {
                        self.func().register_locals.insert(local);
                        if let Some(l) = &id.asm_label {
                            let n = self.name(name.name).to_string();
                            self.register_variable(local, &n, l)?;
                        }
                    } else if id.asm_label.is_some() {
                        self.warn(decl.span, format!("ignoring 'asm' specifier for non-static local variable '{}'", self.name(name.name)));
                    }
                    let decl_id = self.declare(DeclInfo { name: name.name, ty, kind: DeclKind::Local(local), span: name.span });
                    let init = match (auto_init.take(), &id.init) {
                        (Some(x), _) => {
                            let v = self.convert_assign(x, ty, "initializing")?;
                            Some(hir::Initializer::Scalar(v))
                        }
                        (None, Some(i)) => {
                            let (init, completed) = self.initializer(ty, i, false)?;
                            ty = completed;
                            Some(init)
                        }
                        (None, None) => None,
                    };
                    if !self.types.is_complete(ty.ty) {
                        return self.error(decl.span, format!("variable '{}' has incomplete type '{}'", self.name(name.name), self.type_name(ty)));
                    }
                    // An array completed by its initializer.
                    self.func().locals[local.0 as usize].ty = ty;
                    self.decls[decl_id.0 as usize].ty = ty;
                    if init.is_some() {
                        self.func().local_writes[local.0 as usize] += 1;
                    }
                    if let Some(init) = init {
                        stmts.push(hir::Stmt { kind: hir::StmtKind::LocalInit { local, init }, span: d.span });
                    }
                    if let Some(f) = cleanup {
                        self.register_cleanup(local, ty, f, decl.span)?;
                    }
                }
            }
        }
        Ok(stmts)
    }

    /// The type of the object a GNU `__auto_type` declaration declares and
    /// its analyzed initializer: the initializer's type after the
    /// lvalue-to-rvalue conversion (an array or function decays, qualifiers
    /// of the value drop), with the qualifiers written in the specifiers.
    fn auto_type_base(&mut self, d: &ast::Declaration) -> SResult<(QualType, hir::Expr)> {
        let at = d.specs.type_specs.iter().find_map(|t| if let TypeSpec::AutoType(s) = t { Some(*s) } else { None }).unwrap_or(d.span);
        if d.specs.type_specs.len() != 1 {
            return self.error(at, "'__auto_type' cannot be combined with other type specifiers");
        }
        if d.specs.qualifiers.is_atomic {
            return self.unsupported(d.specs.span, "_Atomic");
        }
        // (`__thread __auto_type x = 1;` is accepted, as by gcc.)
        if let Some((s @ (StorageClass::Typedef | StorageClass::Extern), sp)) = d.specs.storage {
            let what = if s == StorageClass::Typedef { "typedef" } else { "extern" };
            return self.error(sp, format!("'__auto_type' cannot be used with '{what}'"));
        }
        let [id] = d.declarators.as_slice() else {
            return self.error(at, "'__auto_type' requires exactly one declarator");
        };
        let decl = &id.declarator;
        if decl.name.is_none() || !decl.derived.is_empty() {
            return self.error(decl.span, "'__auto_type' requires a plain identifier as declarator");
        }
        let Some(ast::Initializer::Expr(e)) = &id.init else {
            return self.error(decl.span, "'__auto_type' declaration requires an initializer expression");
        };
        let x = self.expr_rvalue(e)?;
        if self.types.is_void(x.type_id()) {
            return self.error(e.span, "initializer for '__auto_type' has type 'void'");
        }
        let quals = Quals::from_ast(d.specs.qualifiers);
        Ok((QualType { ty: x.ty.ty, quals: x.ty.quals.union(quals) }, x))
    }

    /// Declare (or re-declare) a function at file scope and bind the name in
    /// the current scope. Returns its id.
    pub(crate) fn declare_function(
        &mut self,
        name: Ident,
        ty: QualType,
        storage: Option<StorageClass>,
        is_inline: bool,
        is_definition: bool,
    ) -> SResult<FuncId> {
        let fty = self.types.func_type(ty.ty).expect("function type").clone();
        // Conflicts with non-function names in the current scope.
        if let Some(prev) = self.lookup_current(name.name) {
            if !matches!(prev.kind, DeclKind::Func(_)) {
                return self.error(name.span, format!("redefinition of '{}' as different kind of symbol", self.name(name.name)));
            }
        }
        let linkage = if storage == Some(StorageClass::Static) { Linkage::Internal } else { Linkage::External };
        let id = match self.funcs_by_name.get(&name.name).copied() {
            Some(id) => {
                let existing_ty = self.module.functions[id.0 as usize].ty.clone();
                let et = self.types.function(existing_ty);
                if !self.types.compatible(et, ty.ty) {
                    let prev_span = self.module.functions[id.0 as usize].span;
                    self.diags.report(
                        frc_diagnostics::Diagnostic::error(format!("conflicting types for '{}'", self.name(name.name)))
                            .with_span(name.span)
                            .with_note(Some(prev_span), "previous declaration is here"),
                    );
                    return Err(SemaError);
                }
                let composite = self.types.composite(et, ty.ty);
                let f = &mut self.module.functions[id.0 as usize];
                f.ty = self.types.func_type(composite).expect("function").clone();
                if linkage == Linkage::Internal && f.linkage == Linkage::External && (f.body.is_some() || storage.is_some()) {
                    return self.error(name.span, format!("static declaration of '{}' follows non-static declaration", self.name(name.name)));
                }
                if linkage == Linkage::Internal {
                    f.linkage = Linkage::Internal;
                }
                if is_definition && f.body.is_some() {
                    let prev_span = f.span;
                    self.diags.report(
                        frc_diagnostics::Diagnostic::error(format!("redefinition of '{}'", self.name(name.name)))
                            .with_span(name.span)
                            .with_note(Some(prev_span), "previous definition is here"),
                    );
                    return Err(SemaError);
                }
                id
            }
            None => {
                let id = FuncId(self.module.functions.len() as u32);
                let linkage = if is_inline && storage.is_none() {
                    // C99 inline definition without extern: treat as internal
                    // so we never export a possibly-duplicate symbol.
                    Linkage::Internal
                } else {
                    linkage
                };
                self.module.functions.push(hir::Function {
                    name: self.name(name.name).to_string(),
                    ty: fty,
                    linkage,
                    body: None,
                    params: Vec::new(),
                    locals: Vec::new(),
                    label_count: 0,
                    addr_labels: Vec::new(),
                    goto_fixups: Vec::new(),
                    sym: hir::SymAttrs::default(),
                    span: name.span,
                    same_as: None,
                });
                self.funcs_by_name.insert(name.name, id);
                id
            }
        };
        if is_inline {
            self.inline_funcs.insert(id);
        }
        // Bind in current scope if not already bound to this function.
        let bound = matches!(self.lookup_current(name.name), Some(DeclInfo { kind: DeclKind::Func(f), .. }) if *f == id);
        if !bound {
            let ty = QualType::new(self.types.function(self.module.functions[id.0 as usize].ty.clone()));
            self.declare(DeclInfo { name: name.name, ty, kind: DeclKind::Func(id), span: name.span });
        }
        Ok(id)
    }

    /// An object declaration's type with its `mode` (§34), and the
    /// alignment it asks for with `aligned(N)` and `_Alignas` (0: none);
    /// `packed` on it is ignored with a warning, as gcc does.
    fn object_attributes(&mut self, specs: &DeclSpecs, decl: &Declarator, ty: QualType) -> SResult<(QualType, u64, hir::SymAttrs, Option<Ident>)> {
        let a = self.gnu_attributes(specs.attrs.iter().chain(&decl.attrs), AttrPlace::Object)?;
        let eb = self.enum_base(specs, &decl.derived);
        let ty = self.with_mode(ty, &a, eb)?;
        let natural = match self.types.kind(ty.ty) {
            TypeKind::Array(e, None) => self.types.size_align(e.ty).map_or(1, |(_, a)| a),
            _ => self.types.size_align(ty.ty).map_or(1, |(_, a)| a),
        };
        let alignas = self.alignas(specs, natural)?;
        Ok((ty, a.aligned.max(alignas).unwrap_or(0), a.sym, a.cleanup))
    }

    /// Add a declaration's symbol attributes to a function (gcc's checks;
    /// `#pragma GCC visibility` gives the default visibility).
    pub(crate) fn function_symbol_attributes(&mut self, f: FuncId, sym: &hir::SymAttrs, span: Span) -> SResult<()> {
        let internal = self.module.functions[f.0 as usize].linkage == Linkage::Internal;
        self.check_symbol_attributes(sym, internal, span)?;
        let default_vis = self.visibility_stack.last().copied();
        let func = &mut self.module.functions[f.0 as usize];
        func.sym.merge(sym);
        if func.sym.visibility.is_none() && !internal {
            func.sym.visibility = default_vis;
        }
        Ok(())
    }

    pub(crate) fn global_symbol_attributes(&mut self, g: GlobalId, sym: &hir::SymAttrs, span: Span) -> SResult<()> {
        let internal = self.module.globals[g.0 as usize].linkage == Linkage::Internal;
        self.check_symbol_attributes(sym, internal, span)?;
        let default_vis = self.visibility_stack.last().copied();
        let glob = &mut self.module.globals[g.0 as usize];
        glob.sym.merge(sym);
        if glob.sym.visibility.is_none() && !internal {
            glob.sym.visibility = default_vis;
        }
        Ok(())
    }

    fn check_symbol_attributes(&mut self, sym: &hir::SymAttrs, internal: bool, span: Span) -> SResult<()> {
        if internal && (sym.weak || sym.alias.is_some()) {
            // gcc: "weak declaration of 'x' must be public"; an alias of
            // internal linkage would need a local symbol (supported only
            // with external linkage here).
            return self.error(span, "'weak' and 'alias' need external linkage");
        }
        if internal && sym.visibility.is_some() {
            self.warn(span, "'visibility' attribute ignored on a symbol with internal linkage");
        }
        Ok(())
    }

    /// `aligned(N)` on a typedef: as gcc, a *variant* of the type with
    /// alignment N, higher or lower than its own, and the same size; it is
    /// compatible with the type (docs/COMPAT_AUDIT.md §35). OpenSSL's
    /// `typedef size_t size_t_aX __attribute((__aligned__(1)))` is an
    /// under-aligned `size_t` for unaligned accesses.
    fn typedef_alignment(&mut self, decl: &Declarator, ty: QualType, n: u64) -> SResult<QualType> {
        match self.types.aligned_variant(ty.ty, n) {
            Some(v) => Ok(QualType { ty: v, quals: ty.quals }),
            None => self.unsupported(decl.span, "'aligned' on a typedef of 'void' or of a function type"),
        }
    }

    fn declare_global(
        &mut self,
        name: Ident,
        ty: QualType,
        storage: Option<StorageClass>,
        thread_local: bool,
        init: Option<&ast::Initializer>,
        align: u64,
        span: Span,
    ) -> SResult<GlobalId> {
        if self.types.is_void(ty.ty) {
            return self.error(span, format!("variable '{}' has incomplete type 'void'", self.name(name.name)));
        }
        if let Some(prev) = self.lookup_current(name.name) {
            if !matches!(prev.kind, DeclKind::Global(_)) {
                return self.error(name.span, format!("redefinition of '{}' as different kind of symbol", self.name(name.name)));
            }
        }
        // Every declaration of an object says whether it is thread-local
        // (C11 6.7.1p3; gcc's wording), in blocks (`extern`) too.
        if let Some(id) = self.globals_by_name.get(&name.name).copied() {
            let prev = &self.module.globals[id.0 as usize];
            if prev.thread_local != thread_local {
                let prev_span = prev.span;
                let what = if thread_local { "thread-local declaration of '{}' follows non-thread-local declaration" } else { "non-thread-local declaration of '{}' follows thread-local declaration" };
                self.diags.report(
                    frc_diagnostics::Diagnostic::error(what.replace("{}", self.name(name.name)))
                        .with_span(name.span)
                        .with_note(Some(prev_span), "previous declaration is here"),
                );
                return Err(SemaError);
            }
        }
        let is_extern = storage == Some(StorageClass::Extern);
        let linkage = if storage == Some(StorageClass::Static) { Linkage::Internal } else { Linkage::External };
        // In scope from the end of its declarator, so also in its own
        // initializer (C11 6.2.1p7): `static void *p = &p;`. A first
        // declaration is entered here without its initializer and is then
        // completed below like a redeclaration.
        if init.is_some() && self.lookup_current(name.name).is_none() {
            let (id, bound_ty) = match self.globals_by_name.get(&name.name).copied() {
                // Declared before only in a block (`extern`).
                Some(id) => (id, self.module.globals[id.0 as usize].ty),
                None => {
                    let id = GlobalId(self.module.globals.len() as u32);
                    self.module.globals.push(hir::Global { name: self.name(name.name).to_string(), ty, linkage, is_extern: false, init: None, align: 0, thread_local, sym: hir::SymAttrs::default(), span: name.span, same_as: None });
                    self.globals_by_name.insert(name.name, id);
                    self.stats.globals_defined += 1;
                    (id, ty)
                }
            };
            self.declare(DeclInfo { name: name.name, ty: bound_ty, kind: DeclKind::Global(id), span: name.span });
        }
        let mut ty = ty;
        let hir_init = match init {
            Some(i) => {
                let (init, completed) = self.initializer(ty, i, true)?;
                ty = completed;
                Some(init)
            }
            None => None,
        };
        let is_def = hir_init.is_some() || !is_extern;
        // Incomplete arrays may be completed by a later declaration (checked
        // in `finish`); other incomplete types are errors right away.
        if is_def && !self.types.is_complete(ty.ty) && !matches!(self.types.kind(ty.ty), TypeKind::Array(_, None)) {
            return self.error(span, format!("variable '{}' has incomplete type '{}'", self.name(name.name), self.type_name(ty)));
        }
        let id = match self.globals_by_name.get(&name.name).copied() {
            Some(id) => {
                let g = &self.module.globals[id.0 as usize];
                if !self.types.compatible(g.ty.ty, ty.ty) || g.ty.quals != ty.quals {
                    let prev_span = g.span;
                    self.diags.report(
                        frc_diagnostics::Diagnostic::error(format!("conflicting types for '{}'", self.name(name.name)))
                            .with_span(name.span)
                            .with_note(Some(prev_span), "previous declaration is here"),
                    );
                    return Err(SemaError);
                }
                let composite = self.types.composite(g.ty.ty, ty.ty);
                // The object has the largest alignment any declaration's
                // type gives it, as gcc's `merge_decls` (`DECL_ALIGN`): a
                // typedef variant (§35) in one declaration stays, whichever
                // type the composite keeps (`extern int m; extern int_a16
                // m;` is aligned to 16; `size_t_aX` then `size_t`: 8).
                let declared = [g.ty.ty, ty.ty].iter().filter_map(|&t| self.types.size_align(t)).map(|(_, a)| a).max().unwrap_or(0);
                let kept = self.types.size_align(composite).map_or(0, |(_, a)| a);
                let g = &mut self.module.globals[id.0 as usize];
                g.ty = QualType { ty: composite, quals: ty.quals };
                if declared > kept {
                    g.align = g.align.max(declared);
                }
                if linkage == Linkage::Internal && g.linkage == Linkage::External {
                    return self.error(name.span, format!("static declaration of '{}' follows non-static declaration", self.name(name.name)));
                }
                if linkage == Linkage::External && g.linkage == Linkage::Internal && !is_extern {
                    return self.error(name.span, format!("non-static declaration of '{}' follows static declaration", self.name(name.name)));
                }
                if let Some(init) = hir_init {
                    if g.init.is_some() {
                        let prev_span = g.span;
                        self.diags.report(
                            frc_diagnostics::Diagnostic::error(format!("redefinition of '{}'", self.name(name.name)))
                                .with_span(name.span)
                                .with_note(Some(prev_span), "previous definition is here"),
                        );
                        return Err(SemaError);
                    }
                    g.init = Some(init);
                    g.is_extern = false;
                    g.span = name.span;
                } else if !is_extern {
                    g.is_extern = false;
                }
                id
            }
            None => {
                let id = GlobalId(self.module.globals.len() as u32);
                self.module.globals.push(hir::Global {
                    name: self.name(name.name).to_string(),
                    ty,
                    linkage,
                    is_extern: is_extern && hir_init.is_none(),
                    init: hir_init,
                    align: 0,
                    thread_local,
                    sym: hir::SymAttrs::default(),
                    span: name.span,
                    same_as: None,
                });
                self.globals_by_name.insert(name.name, id);
                self.stats.globals_defined += 1;
                id
            }
        };
        // Declarations of one object may each add an alignment.
        let g = &mut self.module.globals[id.0 as usize];
        g.align = g.align.max(align);
        let ty = g.ty;
        let bound = matches!(self.lookup_current(name.name), Some(DeclInfo { kind: DeclKind::Global(g), .. }) if *g == id);
        if bound {
            // Update type (array completion) on redeclaration.
            self.redeclare_current(DeclInfo { name: name.name, ty, kind: DeclKind::Global(id), span: name.span });
        } else {
            self.declare(DeclInfo { name: name.name, ty, kind: DeclKind::Global(id), span: name.span });
        }
        Ok(id)
    }

    /// `static` local: hoisted to a uniquely named internal global.
    fn static_local(&mut self, name: Ident, ty: QualType, init: Option<&ast::Initializer>, align: u64, thread_local: bool, span: Span) -> SResult<GlobalId> {
        if let Some(prev) = self.lookup_current(name.name) {
            let prev_span = prev.span;
            self.diags.report(
                frc_diagnostics::Diagnostic::error(format!("redefinition of '{}'", self.name(name.name)))
                    .with_span(name.span)
                    .with_note(Some(prev_span), "previous definition is here"),
            );
            return Err(SemaError);
        }
        // In scope from the end of its declarator, so also in its own
        // initializer (C11 6.2.1p7): `static struct node n = { &n };`.
        let fname = self.func_ref().name.clone();
        self.static_local_counter += 1;
        let mangled = format!("{fname}.{}.{}", self.name(name.name), self.static_local_counter);
        let id = GlobalId(self.module.globals.len() as u32);
        self.module.globals.push(hir::Global {
            name: mangled,
            ty,
            linkage: Linkage::Internal,
            is_extern: false,
            init: Some(hir::Initializer::Zero),
            align,
            thread_local,
            sym: hir::SymAttrs::default(),
            span: name.span,
            same_as: None,
        });
        let decl_id = self.declare(DeclInfo { name: name.name, ty, kind: DeclKind::Global(id), span: name.span });
        let mut ty = ty;
        let hir_init = match init {
            Some(i) => {
                let (init, completed) = self.initializer(ty, i, true)?;
                ty = completed;
                init
            }
            None => hir::Initializer::Zero,
        };
        if !self.types.is_complete(ty.ty) {
            return self.error(span, format!("variable '{}' has incomplete type '{}'", self.name(name.name), self.type_name(ty)));
        }
        let g = &mut self.module.globals[id.0 as usize];
        g.ty = ty;
        g.init = Some(hir_init);
        self.decls[decl_id.0 as usize].ty = ty;
        Ok(id)
    }

    // --- function definitions -------------------------------------------------------

    pub(crate) fn function_definition(&mut self, f: &ast::FunctionDef) -> SResult<()> {
        let base = self.type_from_specs(&f.specs)?;
        self.no_alignas(&f.specs, "a function")?;
        let storage = f.specs.storage.map(|(s, _)| s);
        if matches!(storage, Some(StorageClass::Typedef | StorageClass::Auto | StorageClass::Register)) {
            return self.error(f.declarator.span, "invalid storage class for a function definition");
        }
        if f.specs.thread.is_some() {
            let name = f.declarator.name.map(|n| self.name(n.name).to_string()).unwrap_or_default();
            return self.error(f.declarator.span, format!("invalid storage class for function '{name}'"));
        }
        let ty = self.declarator_type(base, &f.declarator)?;
        let Some(DerivedDecl::Function(fdecl)) = f.declarator.derived.first() else {
            return self.error(f.declarator.span, "expected a function declarator");
        };
        let name = f.declarator.name.expect("function name");
        let fty = self.types.func_type(ty.ty).expect("function type").clone();
        if !self.types.is_void(fty.ret.ty) && !self.types.is_complete(fty.ret.ty) {
            return self.error(f.declarator.span, format!("incomplete return type '{}'", self.type_name(fty.ret)));
        }
        self.check_by_value(fty.ret, f.declarator.span)?;
        // The parameters: their names, and the types of the function type
        // just built (analyzing the list again would repeat its warnings —
        // found in G12 — and give a struct defined in it a second type).
        debug_assert_eq!(fdecl.params.len(), fty.params.len());
        let params: Vec<(Option<Ident>, QualType)> = fdecl.params.iter().map(|p| p.declarator.name).zip(fty.params.iter().copied()).collect();
        for (pname, pty) in &params {
            if pname.is_none() {
                return self.error(fdecl.span, "parameter name omitted in function definition");
            }
            if !self.types.is_complete(pty.ty) {
                return self.error(fdecl.span, format!("parameter has incomplete type '{}'", self.type_name(*pty)));
            }
            self.check_arg_by_value(*pty, fdecl.span)?;
        }
        let mut fa = self.gnu_attributes(f.specs.attrs.iter().chain(&f.declarator.attrs), AttrPlace::Function)?;
        fa.sym.noreturn |= f.specs.is_noreturn;
        let id = self.declare_function(name, ty, storage, f.specs.is_inline, true)?;
        if fa.sym.alias.is_some() || self.module.functions[id.0 as usize].sym.alias.is_some() {
            return self.error(name.span, format!("'{}' defined both normally and as 'alias' attribute", self.name(name.name)));
        }
        self.function_symbol_attributes(id, &fa.sym, name.span)?;
        let fname = self.name(name.name).to_string();
        self.func = Some(FuncCtx {
            name: fname.clone(),
            ret: fty.ret,
            locals: Vec::new(),
            labels: HashMap::new(),
            label_count: 0,
            breakables: Vec::new(),
            switches: Vec::new(),
            local_reads: Vec::new(),
            local_writes: Vec::new(),
            param_count: params.len(),
            variadic: fty.variadic,
            cleanups: Vec::new(),
            cleanup_next: 0,
            breakable_cleanups: Vec::new(),
            label_cleanups: HashMap::new(),
            pending_gotos: Vec::new(),
            quiet_locals: Vec::new(),
            noreturn: self.module.functions[id.0 as usize].sym.noreturn,
            addr_labels: Vec::new(),
            goto_fixups: Vec::new(),
            register_locals: Default::default(),
            local_regs: HashMap::new(),
            asm_goto_labels: Vec::new(),
        });
        self.push_scope();
        let mut param_locals = Vec::with_capacity(params.len());
        let mut ok = true;
        for (k, (pname, pty)) in params.iter().enumerate() {
            let pname = pname.expect("checked");
            if self.lookup_current(pname.name).is_some() {
                self.report_error(pname.span, format!("redefinition of parameter '{}'", self.name(pname.name)));
                ok = false;
                continue;
            }
            let local = self.new_local(pname.name, *pty, pname.span);
            self.declare(DeclInfo { name: pname.name, ty: *pty, kind: DeclKind::Local(local), span: pname.span });
            param_locals.push(local);
            let quiet = fdecl.params.get(k).is_some_and(|p| p.specs.attrs.iter().chain(&p.declarator.attrs).any(|a| matches!(a.name.as_str(), "unused" | "maybe_unused")));
            if quiet {
                self.func().quiet_locals.push(local.0);
            }
            if fdecl.params.get(k).is_some_and(|p| matches!(p.specs.storage, Some((StorageClass::Register, _)))) {
                self.func().register_locals.insert(local);
            }
        }
        let body = if ok { self.compound_statement(&f.body, false) } else { Err(SemaError) };
        let body = match body {
            Ok(b) => self.resolve_pending_gotos(b),
            e => e,
        };
        self.pop_scope();
        let ctx = self.func.take().expect("ctx");
        if self.lints.unused && body.is_ok() {
            for (i, l) in ctx.locals.iter().enumerate() {
                if l.display_name.is_empty() || l.display_name.starts_with('<') || ctx.quiet_locals.contains(&(i as u32)) {
                    continue;
                }
                let (reads, writes) = (ctx.local_reads[i], ctx.local_writes[i]);
                if reads > 0 {
                    continue;
                }
                if i < ctx.param_count {
                    self.lint(l.span, "W0102", format!("unused parameter '{}'", l.display_name));
                } else if writes == 0 {
                    self.lint(l.span, "W0101", format!("unused variable '{}'", l.display_name));
                } else {
                    self.lint(l.span, "W0103", format!("variable '{}' is set but never read", l.display_name));
                }
            }
        }
        // Undefined labels.
        let mut label_ok = true;
        for (sym, info) in &ctx.labels {
            if info.defined.is_none() {
                self.report_error(info.first_use, format!("use of undeclared label '{}'", self.name(*sym)));
                label_ok = false;
            }
        }
        // G11: an `asm goto` may not jump into the scope of a cleanup
        // variable either.
        for (label, span) in &ctx.asm_goto_labels {
            if ctx.label_cleanups.get(label).is_some_and(|c| !c.is_empty()) {
                self.report_error(*span, "jump into the scope of a variable with 'cleanup'");
                label_ok = false;
            }
        }
        let body = body?;
        if !label_ok {
            return Err(SemaError);
        }
        if fname == "main" {
            let int = self.types.int;
            if self.types.main_variant(fty.ret.ty) != int {
                self.warn(name.span, "return type of 'main' is not 'int'");
            }
        }
        let func = &mut self.module.functions[id.0 as usize];
        func.body = Some(body);
        func.params = param_locals;
        func.locals = ctx.locals;
        func.label_count = ctx.label_count;
        func.addr_labels = ctx.addr_labels;
        func.goto_fixups = ctx.goto_fixups;
        func.span = name.span;
        self.stats.functions_defined += 1;
        Ok(())
    }
}

//! GNU attributes and `_Alignas` (docs/COMPAT_AUDIT.md §20, §22): hints
//! are accepted and have no effect; `packed`, `aligned` and the symbol
//! attributes (`weak`, `alias`, `visibility`, `section`, `used`,
//! `constructor`, `destructor`) have gcc's meaning where frcc implements
//! it; every other attribute is `E0900`.

use crate::hir::{Effect, FormatKind, SymAttrs, Visibility};
use crate::types::{IntKind, QualType, TypeKind};
use crate::{SResult, Sema};
use frc_ast::{self as ast, DeclSpecs};
use frc_diagnostics::Span;
use frc_lexer::attributes::MachineMode;

/// What an attribute list belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttrPlace {
    Record,
    Member,
    Object,
    Typedef,
    Function,
    Param,
    TypeName,
    Enum,
}

impl AttrPlace {
    fn describe(self) -> &'static str {
        match self {
            AttrPlace::Record => "a struct or union",
            AttrPlace::Member => "a member",
            AttrPlace::Object => "a variable",
            AttrPlace::Typedef => "a typedef",
            AttrPlace::Function => "a function",
            AttrPlace::Param => "a parameter",
            AttrPlace::TypeName => "a type name",
            AttrPlace::Enum => "an enumeration",
        }
    }
}

/// The meaning of an attribute list.
#[derive(Debug, Clone, Default)]
pub(crate) struct Layout {
    pub packed: bool,
    /// `aligned(N)` (`aligned` alone: 16), the largest if several.
    pub aligned: Option<u64>,
    /// Symbol attributes (functions and objects).
    pub sym: SymAttrs,
    /// `cleanup(f)` of an automatic variable (§24).
    pub cleanup: Option<frc_ast::Ident>,
    /// `mode(M)` (§34), the last one if several: the caller gives the
    /// declared type that mode ([`Sema::apply_mode`]).
    pub mode: Option<ModeAttr>,
    /// `transparent_union` on a union definition or a typedef (§34): the
    /// caller makes the union transparent ([`Sema::make_transparent`]).
    pub transparent: Option<Span>,
}

/// A `mode(M)` attribute.
#[derive(Debug, Clone)]
pub(crate) struct ModeAttr {
    pub mode: MachineMode,
    /// The mode's name without `__…__`, for messages.
    pub name: String,
    pub span: Span,
}

/// The integer kind gcc gives an integer mode of `size` bytes
/// (`c_common_type_for_mode`: the first standard type of that size, so
/// `DI` is `long`, `QI` `signed char`), with the declared type's signedness.
pub(crate) fn int_kind_of_size(size: u64, signed: bool) -> IntKind {
    match (size, signed) {
        (1, true) => IntKind::SChar,
        (1, false) => IntKind::UChar,
        (2, true) => IntKind::Short,
        (2, false) => IntKind::UShort,
        (4, true) => IntKind::Int,
        (4, false) => IntKind::UInt,
        (8, true) => IntKind::Long,
        (8, false) => IntKind::ULong,
        (_, true) => IntKind::Int128,
        (_, false) => IntKind::UInt128,
    }
}

impl Sema<'_> {
    /// Check the attributes of a `place` and return their meaning.
    pub(crate) fn gnu_attributes<'b>(&mut self, attrs: impl IntoIterator<Item = &'b ast::Attribute>, place: AttrPlace) -> SResult<Layout> {
        let mut out = Layout::default();
        for a in attrs {
            // Hints with a meaning since G5 (§24).
            let fun = place == AttrPlace::Function;
            let used_entity = matches!(place, AttrPlace::Function | AttrPlace::Object | AttrPlace::Typedef | AttrPlace::Param | AttrPlace::Member);
            match a.name.as_str() {
                "noreturn" if fun => out.sym.noreturn = true,
                "noinline" if fun => out.sym.noinline = true,
                "always_inline" if fun => out.sym.always_inline = true,
                "const" if fun => out.sym.effect = Some(Effect::Const),
                "pure" if fun => out.sym.effect = Some(out.sym.effect.unwrap_or(Effect::Pure)),
                "warn_unused_result" | "nodiscard" if fun => out.sym.warn_unused_result = true,
                "deprecated" if used_entity => out.sym.deprecated = Some(self.optional_message(a)?),
                "unavailable" if used_entity => out.sym.unavailable = Some(self.optional_message(a)?),
                "unused" | "maybe_unused" if used_entity => out.sym.unused = true,
                "nonnull" if fun => out.sym.nonnull = Some(self.index_arguments(a)?),
                "format" if fun => out.sym.format = Some(self.format_argument(a)?),
                "cleanup" if place == AttrPlace::Object => match a.args.as_slice() {
                    [ast::AttrArg::Ident(f)] => out.cleanup = Some(*f),
                    _ => return self.error(a.span, "attribute 'cleanup' takes the name of a function"),
                },
                _ => {}
            }
            if frc_lexer::attributes::is_hint(&a.name) || a.name == "cleanup" {
                continue;
            }
            match (a.name.as_str(), place) {
                ("packed", AttrPlace::Record | AttrPlace::Member) => out.packed = true,
                // gcc: a warning, and no effect.
                ("packed", AttrPlace::Object | AttrPlace::Typedef) => self.warn(a.span, "'packed' attribute ignored"),
                ("aligned", AttrPlace::Record | AttrPlace::Member | AttrPlace::Object | AttrPlace::Typedef) => {
                    let n = self.alignment_argument(a)?;
                    out.aligned = Some(out.aligned.map_or(n, |m| m.max(n)));
                }
                ("weak", AttrPlace::Function | AttrPlace::Object) => out.sym.weak = true,
                ("used", AttrPlace::Function | AttrPlace::Object) => out.sym.used = true,
                ("alias", AttrPlace::Function | AttrPlace::Object) => out.sym.alias = Some(self.string_argument(a)?),
                ("section", AttrPlace::Function | AttrPlace::Object) => out.sym.section = Some(self.string_argument(a)?),
                ("visibility", AttrPlace::Function | AttrPlace::Object) => {
                    out.sym.visibility = Some(match self.string_argument(a)?.as_str() {
                        "default" => Visibility::Default,
                        "hidden" => Visibility::Hidden,
                        "protected" => Visibility::Protected,
                        "internal" => Visibility::Internal,
                        v => return self.error(a.span, format!("attribute 'visibility' argument must be one of 'default', 'hidden', 'protected' or 'internal', not '{v}'")),
                    })
                }
                ("constructor", AttrPlace::Function) => out.sym.ctor = Some(self.priority_argument(a)?),
                ("destructor", AttrPlace::Function) => out.sym.dtor = Some(self.priority_argument(a)?),
                // gcc gives the declared type the mode: a function or a
                // struct or union has none it could take.
                ("mode", _) => {
                    if let Some(m) = self.mode_argument(a)? {
                        if matches!(place, AttrPlace::Function | AttrPlace::Record) {
                            return self.error(a.span, format!("mode '{}' applied to inappropriate type", m.name));
                        }
                        out.mode = Some(m);
                    }
                }
                // gcc applies it to a union type: one being defined, or the
                // type a typedef names; on anything else it has no effect.
                ("transparent_union", _) => {
                    if !a.args.is_empty() {
                        return self.error(a.span, "wrong number of arguments specified for 'transparent_union' attribute");
                    }
                    match place {
                        AttrPlace::Record | AttrPlace::Typedef => out.transparent = Some(a.span),
                        AttrPlace::Member | AttrPlace::Object | AttrPlace::Function | AttrPlace::Param | AttrPlace::Enum => {
                            self.warn(a.span, "'transparent_union' attribute ignored")
                        }
                        AttrPlace::TypeName => return self.unsupported(a.span, "attribute 'transparent_union' on a type name"),
                    }
                }
                _ => return self.unsupported(a.span, &format!("attribute '{}' on {}", a.name, place.describe())),
            }
        }
        Ok(out)
    }

    /// The argument of `mode(M)`: a mode name (gcc's errors for an unknown
    /// or unusable one); another argument is ignored with gcc's warning.
    fn mode_argument(&mut self, a: &ast::Attribute) -> SResult<Option<ModeAttr>> {
        match a.args.as_slice() {
            [ast::AttrArg::Ident(id)] => {
                let spelled = self.name(id.name).to_string();
                match frc_lexer::attributes::machine_mode(&spelled) {
                    Ok(mode) => Ok(Some(ModeAttr { mode, name: frc_lexer::attributes::normalize(&spelled).to_string(), span: a.span })),
                    Err(e) => self.error(a.span, e.message(&spelled)),
                }
            }
            [ast::AttrArg::Expr(_)] => {
                self.warn(a.span, "'mode' attribute ignored");
                Ok(None)
            }
            _ => self.error(a.span, "wrong number of arguments specified for 'mode' attribute"),
        }
    }

    /// `ty` with the machine mode of `mode(M)`, as gcc's
    /// `handle_mode_attribute` gives it (docs/COMPAT_AUDIT.md §34): an
    /// integer type (not `_Bool`) takes an integer mode and becomes the
    /// first standard type of that size, keeping its signedness; a floating
    /// type takes `SF`/`DF`/`XF`; a pointer only its own 8-byte mode (no
    /// change); qualifiers stay. A floating mode of a type frcc lacks and a
    /// vector mode are `E0900`; anything else is gcc's error.
    ///
    /// `enum_base`: the declared type is the enumerated type its
    /// specifiers name ([`Sema::enum_base`]). gcc gives such a declaration
    /// a new integer type of the mode's size, compatible with no other
    /// type (not the enumerated type, not the standard type of that size:
    /// measured, gcc 15.2); frcc has no such type, so an integer mode is
    /// `E0900`. Any other mode is gcc's error for enumerated types. (On the
    /// enumeration's own definition the mode belongs to the enumerated
    /// type itself: [`Sema::enum_spec`].)
    pub(crate) fn apply_mode(&mut self, ty: QualType, m: &ModeAttr, enum_base: bool) -> SResult<QualType> {
        if enum_base {
            return match m.mode {
                MachineMode::Int(_) => self.unsupported(m.span, "attribute 'mode' on a declaration of an enumerated type (gcc gives it an integer type compatible with no other)"),
                _ => self.error(m.span, format!("cannot use mode '{}' for enumerated types", m.name)),
            };
        }
        let new = match (self.types.kind(ty.ty).clone(), m.mode) {
            (TypeKind::Int(IntKind::Bool), _) => None,
            (TypeKind::Int(k), MachineMode::Int(n)) => Some(self.types.int(int_kind_of_size(n, k.is_signed()))),
            (TypeKind::Float(_), MachineMode::Float(n)) => Some(match n {
                4 => self.types.float,
                8 => self.types.double,
                _ => self.types.long_double,
            }),
            (TypeKind::Int(_) | TypeKind::Float(_), MachineMode::Vector) => {
                return self.unsupported(m.span, &format!("attribute 'mode' with the vector mode '{}' (vector types)", m.name));
            }
            (TypeKind::Float(_), MachineMode::OtherFloat) => {
                let t = match m.name.as_str() {
                    "TF" => "__float128",
                    "HF" => "_Float16",
                    _ => "__bf16",
                };
                return self.unsupported(m.span, &format!("attribute 'mode' with the floating mode '{}' (type '{t}')", m.name));
            }
            (TypeKind::Pointer(_), MachineMode::Int(8)) => Some(ty.ty),
            (TypeKind::Pointer(_), _) => return self.error(m.span, format!("invalid pointer mode '{}'", m.name)),
            _ => None,
        };
        match new {
            Some(t) => Ok(QualType { ty: t, quals: ty.quals }),
            None => self.error(m.span, format!("mode '{}' applied to inappropriate type", m.name)),
        }
    }

    /// `ty` with the mode of `layout`, if it has one (`enum_base`: see
    /// [`Sema::apply_mode`]).
    pub(crate) fn with_mode(&mut self, ty: QualType, layout: &Layout, enum_base: bool) -> SResult<QualType> {
        match &layout.mode {
            Some(m) => self.apply_mode(ty, m, enum_base),
            None => Ok(ty),
        }
    }

    /// The type a declarator with `derived` gives is the enumerated type
    /// `specs` name: an `enum` specifier, or a typedef name of one
    /// ([`Sema::enum_typedefs`]), with no pointer, array or function
    /// derivation. frcc represents an enumerated type by its integer
    /// type, so only the declaration shows it; a `__typeof__` of an
    /// expression of enumerated type does not (docs/COMPAT_AUDIT.md §34).
    pub(crate) fn enum_base(&self, specs: &DeclSpecs, derived: &[ast::DerivedDecl]) -> bool {
        derived.is_empty()
            && specs.type_specs.iter().any(|t| match t {
                ast::TypeSpec::Enum(_) => true,
                ast::TypeSpec::TypedefName(id) => self.lookup_id(id.name).is_some_and(|d| self.enum_typedefs.contains(&d.0)),
                _ => false,
            })
    }

    /// gcc's `transparent_union` on the type `ty` (`handle_transparent_union_
    /// attribute`, and `finish_struct` for a union being defined; measured
    /// with gcc 15, docs/COMPAT_AUDIT.md §34). `in_place`: the attribute is
    /// part of the union's definition, which it makes transparent. On a
    /// typedef gcc gives the typedef a duplicate of the union that is
    /// transparent, another type than the union (compatible with no other).
    /// The union must be complete and its first member must have the
    /// machine mode of the whole union — else gcc's warning, and no effect —
    /// so the first member has the union's size, and a call passes the
    /// union as it passes that member. A union with a bit-field (gcc gives
    /// a bit-field member the mode of its width) and one of a size no
    /// integer mode has (gcc's BLKmode, where the first member may be
    /// smaller than the union) are `E0900`. Returns the type that results.
    pub(crate) fn make_transparent(&mut self, ty: QualType, span: Span, in_place: bool) -> SResult<QualType> {
        let ignored = if in_place { "union cannot be made transparent" } else { "'transparent_union' attribute ignored" };
        let rec = match self.types.kind(ty.ty) {
            TypeKind::Record(r) if self.types.record(*r).is_union => *r,
            _ => {
                self.warn(span, "'transparent_union' attribute ignored");
                return Ok(ty);
            }
        };
        let (first, bit_fields) = match &self.types.record(rec).fields {
            Some(fields) => (fields.first().map(|f| f.ty.ty), self.types.record(rec).has_bit_fields),
            None => {
                self.warn(span, ignored);
                return Ok(ty);
            }
        };
        if bit_fields {
            return self.unsupported(span, "attribute 'transparent_union' on a union with a bit-field member");
        }
        let union_mode = crate::asm::gcc_mode(&self.types, ty.ty);
        if first.is_none_or(|f| crate::asm::gcc_mode(&self.types, f) != union_mode) {
            self.warn(span, ignored);
            return Ok(ty);
        }
        if union_mode == crate::asm::Mode::Blk {
            let size = self.types.record(rec).size;
            return self.unsupported(span, &format!("attribute 'transparent_union' on a union of {size} bytes (no integer mode has that size)"));
        }
        let id = if in_place { rec } else { self.types.duplicate_record(rec) };
        self.types.set_transparent(id);
        Ok(QualType { ty: self.types.record_type(id), quals: ty.quals })
    }

    fn alignment_argument(&mut self, a: &ast::Attribute) -> SResult<u64> {
        let ident;
        let e = match a.args.as_slice() {
            // The largest alignment of a type on x86-64.
            [] => return Ok(16),
            [ast::AttrArg::Expr(e)] => e,
            [ast::AttrArg::Ident(id)] => {
                ident = ast::Expr { kind: ast::ExprKind::Ident(*id), span: id.span };
                &ident
            }
            _ => return self.error(a.span, "wrong number of arguments specified for 'aligned' attribute"),
        };
        let x = self.expr_rvalue(e)?;
        let v = self.int_const(&x, e.span)?;
        self.alignment_value(v, e.span, "requested alignment")
    }

    /// `deprecated` / `unavailable`: an optional message.
    fn optional_message(&mut self, a: &ast::Attribute) -> SResult<String> {
        if a.args.is_empty() {
            return Ok(String::new());
        }
        self.string_argument(a)
    }

    /// `nonnull(1, 3)`: 1-based parameter numbers (none: all pointers).
    fn index_arguments(&mut self, a: &ast::Attribute) -> SResult<Vec<u32>> {
        let mut out = Vec::new();
        for arg in &a.args {
            let ast::AttrArg::Expr(e) = arg else { return self.error(a.span, format!("'{}' takes parameter numbers", a.name)) };
            let x = self.expr_rvalue(e)?;
            let v = self.int_const(&x, e.span)?;
            match u32::try_from(v) {
                Ok(n) if n > 0 => out.push(n),
                _ => return self.error(e.span, format!("'{}' argument {v} is not a parameter number", a.name)),
            }
        }
        Ok(out)
    }

    /// `format(printf, m, n)` (also `__printf__`, `gnu_printf`, `scanf`).
    fn format_argument(&mut self, a: &ast::Attribute) -> SResult<(FormatKind, u32, u32)> {
        let [ast::AttrArg::Ident(kind), ast::AttrArg::Expr(m), ast::AttrArg::Expr(n)] = a.args.as_slice() else {
            return self.error(a.span, "'format' takes an archetype and two parameter numbers");
        };
        let kind = match frc_lexer::attributes::normalize(self.name(kind.name)) {
            "printf" | "gnu_printf" => FormatKind::Printf,
            "scanf" | "gnu_scanf" => FormatKind::Scanf,
            // strftime & co.: no check (hint).
            _ => return Ok((FormatKind::Printf, 0, 0)),
        };
        let (mx, nx) = (self.expr_rvalue(m)?, self.expr_rvalue(n)?);
        let (mv, nv) = (self.int_const(&mx, m.span)?, self.int_const(&nx, n.span)?);
        match (u32::try_from(mv), u32::try_from(nv)) {
            (Ok(mv), Ok(nv)) if mv > 0 => Ok((kind, mv, nv)),
            _ => self.error(a.span, "'format' parameter numbers out of range"),
        }
    }

    /// The one string-literal argument of `alias`, `section`, `visibility`.
    fn string_argument(&mut self, a: &ast::Attribute) -> SResult<String> {
        if let [ast::AttrArg::Expr(e)] = a.args.as_slice() {
            let x = self.expr(e)?;
            if let crate::hir::ExprKind::StringLit(id) = x.kind {
                if let Ok(s) = String::from_utf8(self.module.strings[id.0 as usize].clone()) {
                    return Ok(s);
                }
            }
        }
        self.error(a.span, format!("attribute '{}' takes one string argument", a.name))
    }

    /// The priority of `constructor` / `destructor` (65535 when absent).
    fn priority_argument(&mut self, a: &ast::Attribute) -> SResult<u16> {
        match a.args.as_slice() {
            [] => Ok(u16::MAX),
            [ast::AttrArg::Expr(e)] => {
                let x = self.expr_rvalue(e)?;
                let v = self.int_const(&x, e.span)?;
                match u16::try_from(v) {
                    Ok(p) => Ok(p),
                    Err(_) => self.error(e.span, format!("{} priorities must be integers from 0 to 65535 inclusive", a.name)),
                }
            }
            _ => self.error(a.span, format!("wrong number of arguments specified for '{}' attribute", a.name)),
        }
    }

    pub(crate) fn alignment_value(&mut self, v: i128, span: Span, what: &str) -> SResult<u64> {
        if v <= 0 || v & (v - 1) != 0 {
            return self.error(span, format!("{what} is not a positive power of 2"));
        }
        if v > 1 << 28 {
            return self.error(span, format!("{what} is too large"));
        }
        Ok(v as u64)
    }

    /// `_Alignas(…)` of declaration specifiers: `None` when absent or 0.
    /// `natural` is the alignment of the declared type: C11 forbids less.
    pub(crate) fn alignas(&mut self, specs: &DeclSpecs, natural: u64) -> SResult<Option<u64>> {
        let Some(e) = &specs.alignas else { return Ok(None) };
        let x = self.expr_rvalue(e)?;
        let v = self.int_const(&x, e.span)?;
        if v == 0 {
            return Ok(None);
        }
        let a = self.alignment_value(v, e.span, "requested alignment")?;
        if a < natural {
            return self.error(e.span, format!("requested alignment {a} is less than minimum alignment of {natural} for type"));
        }
        Ok(Some(a))
    }

    /// `_Alignas` where C11 does not allow it (typedefs, functions,
    /// parameters, type names, bit-fields).
    pub(crate) fn no_alignas(&mut self, specs: &DeclSpecs, place: &str) -> SResult<()> {
        match &specs.alignas {
            Some(e) => self.error(e.span, format!("_Alignas cannot be applied to {place}")),
            None => Ok(()),
        }
    }
}

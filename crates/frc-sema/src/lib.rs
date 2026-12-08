//! Semantic analysis: builds a typed [`hir::Module`] from an AST.
//!
//! Responsibilities: scopes and name lookup, the C type system
//! ([`types`]), implicit conversions, constant evaluation, initializer
//! normalization, control-flow checks (labels, break/continue, switch).
//! Unsupported constructs are rejected with an error that names them.

pub mod const_eval;
pub(crate) mod asm;
mod attrs;
mod atomics;
mod builtins;
mod decl;
mod expr;
pub mod hir;
mod init;
mod stmt;
pub mod types;

use frc_ast::{Interner, Symbol, TranslationUnit};
use frc_diagnostics::{Diagnostic, Diagnostics, Span};
use hir::{FuncId, GlobalId, LabelId, LocalId, StringId};
use std::collections::HashMap;
use types::{QualType, RecordId, TypeCtx};

/// Result of semantic analysis.
#[derive(Debug)]
pub struct Analysis {
    pub module: hir::Module,
    pub types: TypeCtx,
}

/// Analyze a translation unit. Diagnostics are reported to `diags`; the
/// returned module is only meaningful when `!diags.has_errors()`.
pub fn analyze(tu: &TranslationUnit, interner: &mut Interner, diags: &mut Diagnostics) -> Analysis {
    analyze_with(tu, interner, diags, LintOptions::default())
}

/// Optional warnings computed during semantic analysis (`frcc analyze`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LintOptions {
    /// Unused variables, parameters, static functions and static globals;
    /// variables that are set but never read.
    pub unused: bool,
    /// Implicit conversions that may change a value (`-Wconversion`-like).
    pub conversions: bool,
}

/// [`analyze`] with lints enabled.
pub fn analyze_with(tu: &TranslationUnit, interner: &mut Interner, diags: &mut Diagnostics, lints: LintOptions) -> Analysis {
    let mut s = Sema::new(interner, diags);
    s.lints = lints;
    s.translation_unit(tu);
    s.finish()
}

/// Marker: an error diagnostic has been reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SemaError;

pub(crate) type SResult<T> = Result<T, SemaError>;

#[derive(Debug, Clone, Copy)]
pub(crate) struct DeclId(u32);

#[derive(Debug, Clone, Copy)]
pub(crate) enum DeclKind {
    Typedef,
    EnumConst(i64),
    Local(LocalId),
    Global(GlobalId),
    Func(FuncId),
}

#[derive(Debug, Clone)]
pub(crate) struct DeclInfo {
    pub name: Symbol,
    pub ty: QualType,
    pub kind: DeclKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Tag {
    Record(RecordId),
    /// `ty`: the enumerated type's integer type once complete (`int` before).
    Enum { complete: bool, ty: crate::types::TypeId },
}

#[derive(Debug, Default)]
pub(crate) struct Scope {
    ordinary: HashMap<Symbol, DeclId>,
    tags: HashMap<Symbol, Tag>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Breakable {
    Loop,
    Switch,
}

#[derive(Debug)]
pub(crate) struct SwitchCtx {
    pub cond_ty: QualType,
    pub cases: Vec<(i64, LabelId)>,
    pub case_spans: Vec<Span>,
    /// GNU `case lo ... hi:`, inclusive.
    pub ranges: Vec<(i64, i64, LabelId)>,
    pub range_spans: Vec<Span>,
    pub default: Option<LabelId>,
}

#[derive(Debug)]
pub(crate) struct LabelInfo {
    pub id: LabelId,
    pub defined: Option<Span>,
    pub first_use: Span,
}

#[derive(Debug)]
pub(crate) struct FuncCtx {
    pub name: String,
    pub ret: QualType,
    pub locals: Vec<hir::Local>,
    pub labels: HashMap<Symbol, LabelInfo>,
    pub label_count: u32,
    pub breakables: Vec<Breakable>,
    pub switches: Vec<SwitchCtx>,
    /// Number of reads / writes of each local (for unused-variable lints).
    pub local_reads: Vec<u32>,
    pub local_writes: Vec<u32>,
    pub param_count: usize,
    /// The function takes variadic arguments (`va_start` is allowed).
    pub variadic: bool,
    /// GNU `cleanup` (docs/COMPAT_AUDIT.md §24): the variables in scope
    /// with a cleanup, innermost last.
    pub cleanups: Vec<CleanupVar>,
    pub cleanup_next: u32,
    /// `cleanups.len()` when each enclosing loop / switch was entered
    /// (parallel to `breakables`).
    pub breakable_cleanups: Vec<usize>,
    /// The cleanups in scope at each label, and the `goto`s waiting for
    /// their label's (id, label, cleanups in scope at the goto).
    pub label_cleanups: HashMap<LabelId, Vec<u32>>,
    pub pending_gotos: Vec<(u32, LabelId, Vec<CleanupVar>, Span)>,
    /// Locals declared `unused` / `maybe_unused`: no unused lint.
    pub quiet_locals: Vec<u32>,
    /// The function is `noreturn` / `_Noreturn` (§24).
    pub noreturn: bool,
    /// Labels whose address is taken (`&&label`), in order of first use.
    pub addr_labels: Vec<LabelId>,
    /// The replacements of the pending `goto`s (see `hir::Function`).
    pub goto_fixups: Vec<(u32, hir::Stmt)>,
    /// G11: locals declared `register` (their address may not be taken),
    /// and the register of the explicit register variables among them
    /// (`register int x asm("rbx");`: a one-register class).
    pub register_locals: std::collections::HashSet<LocalId>,
    pub local_regs: HashMap<LocalId, asm::HardReg>,
    /// The labels of `asm goto` statements (a jump into the scope of a
    /// cleanup variable is checked at the end of the function).
    pub asm_goto_labels: Vec<(LabelId, Span)>,
}

/// A variable with GNU `cleanup(func)`: `arg` is `&local` converted to
/// the parameter type of `func`.
#[derive(Debug, Clone)]
pub(crate) struct CleanupVar {
    pub id: u32,
    pub func: FuncId,
    pub arg: hir::Expr,
    pub span: Span,
}

impl FuncCtx {
    pub(crate) fn new_label(&mut self) -> LabelId {
        let id = LabelId(self.label_count);
        self.label_count += 1;
        id
    }
}

#[derive(Debug)]
pub(crate) struct Sema<'a> {
    pub types: TypeCtx,
    pub interner: &'a mut Interner,
    pub diags: &'a mut Diagnostics,
    scopes: Vec<Scope>,
    decls: Vec<DeclInfo>,
    pub module: hir::Module,
    func: Option<FuncCtx>,
    /// Function ids by name (file scope).
    funcs_by_name: HashMap<Symbol, FuncId>,
    /// Global ids by name (file scope).
    globals_by_name: HashMap<Symbol, GlobalId>,
    string_map: HashMap<Vec<u8>, StringId>,
    static_local_counter: u32,
    pub stats: Stats,
    pub lints: LintOptions,
    /// Reference counts of functions and globals (lints).
    pub func_refs: Vec<u32>,
    pub global_refs: Vec<u32>,
    pub inline_funcs: std::collections::HashSet<FuncId>,
    /// `struct __va_list_tag`, the element type of `__builtin_va_list`.
    pub va_tag: types::TypeId,
    /// `#pragma pack`: the value in effect (`None`: none) and the stack of
    /// `push`.
    pub(crate) pack: Option<u64>,
    pub(crate) pack_stack: Vec<Option<u64>>,
    /// `#pragma GCC visibility push(v)`: the default visibility of the
    /// declarations after it (the last one).
    pub(crate) visibility_stack: Vec<hir::Visibility>,
    /// `#pragma weak name` and `#pragma weak name = target`, applied at
    /// the end of the unit.
    pub(crate) pragma_weak: Vec<(String, Option<String>, Span)>,
    /// G11: the `asm` label each function / global got (first one wins).
    pub(crate) asm_func_labels: HashMap<FuncId, String>,
    pub(crate) asm_global_labels: HashMap<GlobalId, String>,
    /// G12: the typedefs that name an enumerated type (declared from an
    /// `enum` specifier, or from such a typedef, without a derivation).
    /// frcc represents an enumerated type by its integer type; gcc's
    /// `mode` on a declaration of one gives another type (§34).
    pub(crate) enum_typedefs: std::collections::HashSet<u32>,
}

/// Counters reported by `frcc --stats`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub functions_defined: usize,
    pub globals_defined: usize,
    pub expressions_typed: usize,
}

impl<'a> Sema<'a> {
    pub(crate) fn new(interner: &'a mut Interner, diags: &'a mut Diagnostics) -> Self {
        // `__builtin_va_list`: the x86-64 SysV `va_list`, an array of one
        // `struct __va_list_tag { unsigned gp_offset, fp_offset; void
        // *overflow_arg_area, *reg_save_area; }` (it decays to a pointer
        // when passed, as `vprintf` expects).
        let mut types = TypeCtx::new();
        let tag_rec = types.new_record(Some(interner.intern("__va_list_tag")), false);
        let void_ptr = types.pointer_to(QualType::new(types.void));
        let field = |name: &str, ty: types::TypeId, interner: &mut Interner| types::FieldDecl { name: Some(interner.intern(name)), ty: QualType::new(ty), bit_width: None };
        let fields = vec![field("gp_offset", types.uint, interner), field("fp_offset", types.uint, interner), field("overflow_arg_area", void_ptr, interner), field("reg_save_area", void_ptr, interner)];
        types.complete_record(tag_rec, fields);
        let va_tag = types.record_type(tag_rec);
        let va_list = types.array_of(QualType::new(va_tag), Some(1));
        let va_list_name = interner.intern("__builtin_va_list");
        let mut s = Self {
            types,
            interner,
            diags,
            scopes: vec![Scope::default()],
            decls: Vec::new(),
            module: hir::Module::default(),
            func: None,
            funcs_by_name: HashMap::new(),
            globals_by_name: HashMap::new(),
            string_map: HashMap::new(),
            static_local_counter: 0,
            pack: None,
            pack_stack: Vec::new(),
            visibility_stack: Vec::new(),
            pragma_weak: Vec::new(),
            asm_func_labels: HashMap::new(),
            asm_global_labels: HashMap::new(),
            enum_typedefs: std::collections::HashSet::new(),
            stats: Stats::default(),
            lints: LintOptions::default(),
            func_refs: Vec::new(),
            global_refs: Vec::new(),
            inline_funcs: std::collections::HashSet::new(),
            va_tag,
        };
        s.declare(DeclInfo { name: va_list_name, ty: QualType::new(va_list), kind: DeclKind::Typedef, span: Span::DUMMY });
        // gcc's predefined `__int128_t` and `__uint128_t` (G8).
        for (name, k) in [("__int128_t", types::IntKind::Int128), ("__uint128_t", types::IntKind::UInt128)] {
            let name = s.interner.intern(name);
            let ty = s.types.int(k);
            s.declare(DeclInfo { name, ty: QualType::new(ty), kind: DeclKind::Typedef, span: Span::DUMMY });
        }
        s
    }

    pub(crate) fn lint(&mut self, span: Span, code: &'static str, msg: impl Into<String>) {
        self.diags.report(Diagnostic::warning(msg).with_span(span).with_code(code));
    }

    pub(crate) fn count_func_ref(&mut self, f: FuncId) {
        let i = f.0 as usize;
        if self.func_refs.len() <= i {
            self.func_refs.resize(i + 1, 0);
        }
        self.func_refs[i] += 1;
    }

    pub(crate) fn count_global_ref(&mut self, g: GlobalId) {
        let i = g.0 as usize;
        if self.global_refs.len() <= i {
            self.global_refs.resize(i + 1, 0);
        }
        self.global_refs[i] += 1;
    }

    // --- diagnostics --------------------------------------------------------

    pub(crate) fn error<T>(&mut self, span: Span, msg: impl Into<String>) -> SResult<T> {
        self.diags.error(span, msg);
        Err(SemaError)
    }

    pub(crate) fn report_error(&mut self, span: Span, msg: impl Into<String>) {
        self.diags.error(span, msg);
    }

    pub(crate) fn warn(&mut self, span: Span, msg: impl Into<String>) {
        self.diags.warning(span, msg);
    }

    pub(crate) fn unsupported<T>(&mut self, span: Span, what: &str) -> SResult<T> {
        self.diags.report(
            Diagnostic::error(format!("{what} is not supported by this version of frcc"))
                .with_span(span)
                .with_code("E0900")
                .with_note(None, "see docs/C_SUBSET.md for the supported subset"),
        );
        Err(SemaError)
    }

    pub(crate) fn name(&self, s: Symbol) -> &str {
        self.interner.resolve(s)
    }

    pub(crate) fn type_name(&self, t: QualType) -> String {
        self.types.display(t, self.interner)
    }

    // --- scopes -------------------------------------------------------------

    pub(crate) fn push_scope(&mut self) {
        self.scopes.push(Scope::default());
    }

    pub(crate) fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    pub(crate) fn at_file_scope(&self) -> bool {
        self.scopes.len() == 1
    }

    pub(crate) fn lookup(&self, name: Symbol) -> Option<&DeclInfo> {
        for s in self.scopes.iter().rev() {
            if let Some(&id) = s.ordinary.get(&name) {
                return Some(&self.decls[id.0 as usize]);
            }
        }
        None
    }

    /// The declaration `name` is bound to (innermost scope first).
    pub(crate) fn lookup_id(&self, name: Symbol) -> Option<DeclId> {
        self.scopes.iter().rev().find_map(|s| s.ordinary.get(&name).copied())
    }

    /// Lookup restricted to the innermost scope (for redeclaration checks).
    pub(crate) fn lookup_current(&self, name: Symbol) -> Option<&DeclInfo> {
        self.scopes.last().and_then(|s| s.ordinary.get(&name)).map(|id| &self.decls[id.0 as usize])
    }

    pub(crate) fn declare(&mut self, info: DeclInfo) -> DeclId {
        let id = DeclId(self.decls.len() as u32);
        let name = info.name;
        self.decls.push(info);
        self.scopes.last_mut().expect("scope").ordinary.insert(name, id);
        id
    }

    /// Replace the declaration bound to `name` in the current scope.
    pub(crate) fn redeclare_current(&mut self, info: DeclInfo) {
        let id = DeclId(self.decls.len() as u32);
        let name = info.name;
        self.decls.push(info);
        self.scopes.last_mut().expect("scope").ordinary.insert(name, id);
    }

    pub(crate) fn lookup_tag(&self, name: Symbol) -> Option<Tag> {
        for s in self.scopes.iter().rev() {
            if let Some(&t) = s.tags.get(&name) {
                return Some(t);
            }
        }
        None
    }

    pub(crate) fn lookup_tag_current(&self, name: Symbol) -> Option<Tag> {
        self.scopes.last().and_then(|s| s.tags.get(&name)).copied()
    }

    pub(crate) fn declare_tag(&mut self, name: Symbol, tag: Tag) {
        self.scopes.last_mut().expect("scope").tags.insert(name, tag);
    }

    // --- function context ---------------------------------------------------

    pub(crate) fn func(&mut self) -> &mut FuncCtx {
        self.func.as_mut().expect("inside a function")
    }

    pub(crate) fn func_ref(&self) -> &FuncCtx {
        self.func.as_ref().expect("inside a function")
    }

    pub(crate) fn in_function(&self) -> bool {
        self.func.is_some()
    }

    /// Create an internal static object (file-scope compound literals).
    pub(crate) fn new_static_object(&mut self, ty: QualType, init: hir::Initializer, span: Span) -> GlobalId {
        self.static_local_counter += 1;
        let id = GlobalId(self.module.globals.len() as u32);
        self.module.globals.push(hir::Global {
            name: format!(".compoundliteral.{}", self.static_local_counter),
            ty,
            linkage: hir::Linkage::Internal,
            is_extern: false,
            init: Some(init),
            align: 0,
            thread_local: false,
            sym: hir::SymAttrs::default(),
            same_as: None,
            span,
        });
        id
    }

    pub(crate) fn new_local(&mut self, name: Symbol, ty: QualType, span: Span) -> LocalId {
        let display_name = self.interner.resolve(name).to_string();
        let f = self.func();
        let id = LocalId(f.locals.len() as u32);
        f.locals.push(hir::Local { name, display_name, ty, align: 0, span });
        f.local_reads.push(0);
        f.local_writes.push(0);
        id
    }

    // --- strings ------------------------------------------------------------

    pub(crate) fn intern_string(&mut self, bytes: &[u8]) -> StringId {
        if let Some(&id) = self.string_map.get(bytes) {
            return id;
        }
        let id = StringId(self.module.strings.len() as u32);
        self.module.strings.push(bytes.to_vec());
        self.string_map.insert(bytes.to_vec(), id);
        id
    }

    // --- driver -------------------------------------------------------------

    fn translation_unit(&mut self, tu: &TranslationUnit) {
        for d in &tu.decls {
            match d {
                frc_ast::ExternalDecl::FunctionDef(f) => {
                    let _ = self.function_definition(f);
                }
                frc_ast::ExternalDecl::Declaration(d) => {
                    let _ = self.declaration(d);
                }
                frc_ast::ExternalDecl::StaticAssert(s) => self.static_assert(s),
                frc_ast::ExternalDecl::Asm(a) => self.toplevel_asm(a),
                frc_ast::ExternalDecl::PragmaPack(p) => self.pragma_pack(p),
                frc_ast::ExternalDecl::PragmaWeak { name, target, span } => {
                    let n = self.name(name.name).to_string();
                    let t = target.map(|t| self.name(t.name).to_string());
                    self.pragma_weak.push((n, t, *span));
                }
                frc_ast::ExternalDecl::PragmaVisibility { push, span } => match push {
                    Some((v, vspan)) => {
                        let vis = match v.as_str() {
                            "default" => hir::Visibility::Default,
                            "hidden" => hir::Visibility::Hidden,
                            "protected" => hir::Visibility::Protected,
                            "internal" => hir::Visibility::Internal,
                            _ => {
                                self.report_error(*vspan, format!("#pragma GCC visibility push() must specify default, internal, hidden or protected, not '{v}'"));
                                continue;
                            }
                        };
                        self.visibility_stack.push(vis);
                    }
                    None => {
                        if self.visibility_stack.pop().is_none() {
                            self.warn(*span, "no matching push for '#pragma GCC visibility pop'");
                        }
                    }
                },
            }
        }
    }

    /// `#pragma pack(…)`: the alignment cap of the members of the records
    /// defined after it (docs/COMPAT_AUDIT.md §20).
    pub(crate) fn pragma_pack(&mut self, p: &frc_ast::PragmaPack) {
        match p.action {
            frc_ast::PackAction::Set(n) => self.pack = n.map(u64::from),
            frc_ast::PackAction::Push(n) => {
                self.pack_stack.push(self.pack);
                if let Some(n) = n {
                    self.pack = Some(u64::from(n));
                }
            }
            frc_ast::PackAction::Pop => match self.pack_stack.pop() {
                Some(prev) => self.pack = prev,
                // gcc: a warning, and the value is reset.
                None => {
                    self.warn(p.span, "#pragma pack (pop) encountered without matching #pragma pack (push)");
                    self.pack = None;
                }
            },
        }
    }

    pub(crate) fn static_assert(&mut self, s: &frc_ast::StaticAssert) {
        let Ok(e) = self.expr_rvalue(&s.cond) else { return };
        match self.int_const(&e, s.cond.span) {
            Ok(v) if v == 0 => {
                let msg = s.message.as_ref().map(|m| String::from_utf8_lossy(m).into_owned());
                match msg {
                    Some(m) => self.report_error(s.span, format!("static assertion failed: {m}")),
                    None => self.report_error(s.span, "static assertion failed"),
                }
            }
            _ => {}
        }
    }

    /// Report unused static functions and static globals.
    fn lint_unused_file_scope(&mut self) {
        let mut found = Vec::new();
        for (i, f) in self.module.functions.iter().enumerate() {
            let refs = self.func_refs.get(i).copied().unwrap_or(0);
            if f.linkage == hir::Linkage::Internal && f.body.is_some() && refs == 0 && !self.inline_funcs.contains(&FuncId(i as u32)) && !f.sym.unused && !f.sym.used {
                found.push((f.span, "W0104", format!("function '{}' is defined but never used", f.name)));
            }
        }
        for (i, g) in self.module.globals.iter().enumerate() {
            let refs = self.global_refs.get(i).copied().unwrap_or(0);
            // Hoisted static locals and compound literals contain a '.'.
            if g.linkage == hir::Linkage::Internal && !g.is_extern && refs == 0 && !g.name.contains('.') && !g.sym.unused && !g.sym.used {
                found.push((g.span, "W0105", format!("static variable '{}' is defined but never used", g.name)));
            }
        }
        for (span, code, msg) in found {
            self.lint(span, code, msg);
        }
    }

    fn finish(mut self) -> Analysis {
        if self.lints.unused && !self.diags.has_errors() {
            self.lint_unused_file_scope();
        }
        self.finish_symbols();
        // Tentative definitions become zero-initialized definitions; an
        // array still incomplete at the end of the unit gets one element
        // (C11 6.9.2p5 says `[1]`; GCC warns).
        for i in 0..self.module.globals.len() {
            let (is_extern, has_init, ty, span) = {
                let g = &self.module.globals[i];
                (g.is_extern, g.init.is_some(), g.ty, g.span)
            };
            if is_extern || self.module.globals[i].sym.alias.is_some() {
                continue;
            }
            if let types::TypeKind::Array(elem, None) = self.types.kind(ty.ty).clone() {
                let name = self.module.globals[i].name.clone();
                self.diags.warning(span, format!("array '{name}' assumed to have one element"));
                let t = self.types.array_of(elem, Some(1));
                self.module.globals[i].ty = QualType { ty: t, quals: ty.quals };
            }
            if !has_init {
                self.module.globals[i].init = Some(hir::Initializer::Zero);
            }
        }
        Analysis { module: self.module, types: self.types }
    }

    /// `#pragma weak`, and the targets of aliases (docs/COMPAT_AUDIT.md
    /// §22): `alias("t")` and `#pragma weak a = t` need `t` defined in the
    /// unit, of the same kind (function or object).
    fn finish_symbols(&mut self) {
        // G11: declarations an `asm` label made one symbol.
        self.merge_asm_names();
        let pragmas = std::mem::take(&mut self.pragma_weak);
        for (name, target, span) in pragmas {
            // The C name first (it may have an `asm` label), then the
            // assembler name; a merged declaration stands for its symbol.
            let c_name = self.interner.intern(&name);
            let f = self.funcs_by_name.get(&c_name).map(|f| f.0 as usize).or_else(|| self.module.functions.iter().position(|f| f.name == name));
            let f = f.map(|i| self.module.functions[i].same_as.map_or(i, |c| c.0 as usize));
            let g = self
                .globals_by_name
                .get(&c_name)
                .map(|g| g.0 as usize)
                .filter(|&i| self.module.globals[i].linkage == hir::Linkage::External)
                .or_else(|| self.module.globals.iter().position(|g| g.name == name && g.linkage == hir::Linkage::External));
            let g = g.map(|i| self.module.globals[i].same_as.map_or(i, |c| c.0 as usize));
            let sym = match (f, g) {
                (Some(f), _) => Some(&mut self.module.functions[f].sym),
                (None, Some(g)) => Some(&mut self.module.globals[g].sym),
                (None, None) => None,
            };
            match (sym, target) {
                (Some(s), t) => {
                    s.weak = true;
                    if t.is_some() {
                        s.alias = t;
                    }
                }
                (None, Some(t)) => {
                    let defined = self.module.functions.iter().any(|f| f.name == t && f.body.is_some()) || self.module.globals.iter().any(|g| g.name == t && !g.is_extern && g.linkage == hir::Linkage::External);
                    if defined {
                        self.module.weak_aliases.push((name, t));
                    } else {
                        self.report_error(span, format!("'{name}' aliased to undefined symbol '{t}'"));
                    }
                }
                // gcc: no effect when the name is never declared.
                (None, None) => {}
            }
        }
        // An alias is not a definition of its own.
        for g in &mut self.module.globals {
            if g.sym.alias.is_some() {
                g.is_extern = true;
                g.init = None;
            }
        }
        let defined_fn = |m: &hir::Module, t: &str| m.functions.iter().any(|f| f.name == t && f.body.is_some());
        let defined_obj = |m: &hir::Module, t: &str| m.globals.iter().any(|g| g.name == t && !g.is_extern && g.sym.alias.is_none() && g.linkage == hir::Linkage::External);
        let mut errors = Vec::new();
        for f in &self.module.functions {
            if let Some(t) = &f.sym.alias {
                if !defined_fn(&self.module, t) {
                    let what = if defined_obj(&self.module, t) { "alias between function and variable is not supported" } else { "aliased to undefined symbol" };
                    errors.push((f.span, format!("'{}' {what} '{t}'", f.name)));
                }
            }
        }
        for g in &self.module.globals {
            if let Some(t) = &g.sym.alias {
                if !defined_obj(&self.module, t) {
                    let what = if defined_fn(&self.module, t) { "alias between function and variable is not supported" } else { "aliased to undefined symbol" };
                    errors.push((g.span, format!("'{}' {what} '{t}'", g.name)));
                } else if let Some(target) = self.module.globals.iter().find(|x| x.name == *t && !x.is_extern && x.sym.alias.is_none()).filter(|x| x.thread_local != g.thread_local) {
                    // G10: the alias is accessed as its own declaration says
                    // (gcc: an assembler error for a thread-local alias of an
                    // ordinary object; the other way round, ordinary accesses
                    // of a TLS symbol, which nothing reports).
                    let (a, b) = if g.thread_local { ("thread-local", "is not") } else { ("not thread-local", "is") };
                    errors.push((g.span, format!("alias '{}' is {a} but its target '{}' {b}", g.name, target.name)));
                }
            }
        }
        for (span, msg) in errors {
            self.report_error(span, msg);
        }
    }
}

#[cfg(test)]
mod tests;

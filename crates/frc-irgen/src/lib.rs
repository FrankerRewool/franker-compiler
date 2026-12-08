//! HIR → FIR lowering.
//!
//! Every C object (local, global, string literal) lives in memory: locals
//! are stack slots, parameters are spilled to stack slots on entry. All
//! control flow becomes explicit blocks; `&&`, `||` and `?:` produce block
//! parameters. Struct values are represented by their address and copied
//! with `memcpy`.
//!
//! Structs and unions passed or returned by value follow the x86-64 SysV
//! ABI and are lowered here (see [`abi`]), so both backends share one
//! implementation: register-class aggregates become one scalar FIR value
//! per eightbyte, MEMORY-class arguments become `byval` pointers, and
//! MEMORY-class returns use a hidden first pointer parameter that is also
//! returned.

pub mod abi;
mod asm;
mod atomics;
mod builtins;
mod complex;
mod wide;

use frc_ast::BinaryOp;
use frc_ir::cfg::remove_unreachable_blocks;
use frc_ir::{
    ArgExt, Block, CastOp, FloatBinOp, FloatCC, FuncRef, Function, Global, GlobalInit, GlobalRef, IntBinOp, IntCC, Linkage, Module,
    Reloc, RelocTarget, Signature, StackSlot, Type, Value,
};
use frc_sema::const_eval::{self, AddrBase, ConstValue};
use frc_sema::hir::{self, ArithClass, CastKind, Expr, ExprKind, Initializer, Stmt, StmtKind, UnaryOp};
use frc_sema::types::{BitField, FuncType, IntKind, QualType, TypeCtx, TypeId, TypeKind};
use frc_sema::Analysis;

/// Lowering statistics.
#[derive(Debug, Default, Clone)]
pub struct IrgenStats {
    pub functions: usize,
    pub blocks: usize,
    pub instructions: usize,
    /// Function definitions and calls that pass or return a struct/union,
    /// an `__int128` or a complex value (G13) by value. Their lowering is
    /// specific to the x86-64 `SysV` ABI, so a driver targeting anything
    /// else must reject a non-zero count.
    pub aggregates_by_value: usize,
    /// `va_start` and `va_arg` uses: lowered for the x86-64 SysV `va_list`
    /// only, so the same applies.
    pub stdarg: usize,
    /// Warnings found while lowering (gcc's "'noreturn' function does
    /// return").
    pub warnings: Vec<(frc_diagnostics::Span, String)>,
    /// Inline `asm` statements (G11): x86-64 ELF only, so the same
    /// applies as for `aggregates_by_value`.
    pub asm: usize,
    /// Errors found while lowering (an `asm` whose operands do not fit in
    /// the registers, docs/COMPAT_AUDIT.md §33): the module is not valid.
    pub errors: Vec<(frc_diagnostics::Span, String)>,
}

/// How one C argument is passed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ArgPass {
    /// One FIR value.
    Scalar,
    /// Aggregate in registers: one FIR value per piece (possibly none).
    Regs(Vec<abi::Piece>),
    /// Aggregate in memory: a `byval` pointer to `size` bytes.
    Memory,
    /// A transparent union (docs/COMPAT_AUDIT.md §34) whose first member
    /// is a scalar of this FIR type: passed as that member, one FIR value
    /// read from (and, in the callee, written to) the union's offset 0.
    First(Type),
}

/// How a C return value is passed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RetPass {
    Void,
    Scalar,
    /// Aggregate in up to two return registers.
    Regs(Vec<abi::Piece>),
    /// Aggregate in memory: hidden first parameter, returned as `ptr`.
    Sret,
}

/// A function type lowered to the calling convention.
#[derive(Debug, Clone)]
struct FnAbi {
    sig: Signature,
    /// One entry per C argument (fixed parameters, then extra arguments).
    args: Vec<ArgPass>,
    ret: RetPass,
    /// The signature describes this call site only (it carries attributes
    /// of variadic arguments): the call must be made with `call_indirect`.
    call_site_sig: bool,
    /// Passes or returns an aggregate by value.
    aggregates: bool,
}

/// Lower an analyzed translation unit to a FIR module.
pub fn lower(analysis: &Analysis, module_name: &str) -> (Module, IrgenStats) {
    let mut lw = Lowerer::new(analysis, module_name);
    lw.lower_module();
    let stats = lw.stats;
    (lw.module, stats)
}

struct Lowerer<'a> {
    hir: &'a hir::Module,
    types: &'a TypeCtx,
    module: Module,
    func_refs: Vec<FuncRef>,
    global_refs: Vec<GlobalRef>,
    string_refs: Vec<GlobalRef>,
    stats: IrgenStats,
}

/// A resolved scalar lvalue. For bit-fields, `addr`/`fty` describe the
/// storage unit.
struct LVal {
    addr: Value,
    fty: Type,
    volatile: bool,
    /// An `_Atomic` object (G9): every access is a sequentially consistent
    /// atomic operation (atomics.rs).
    atomic: bool,
    bit: Option<BitField>,
    /// The access may carry type-based alias information
    /// (`Function::typed_accesses`): a scalar of a non-character type,
    /// not a bit-field, no union member on the access path.
    typed: bool,
}

/// Per-function lowering state.
struct FnCtx {
    f: Function,
    /// Stack slot per HIR local.
    slots: Vec<Option<StackSlot>>,
    /// Block per HIR label (created on first reference).
    labels: Vec<Option<Block>>,
    /// `(continue target, break target)` stack.
    loops: Vec<(Option<Block>, Block)>,
    /// Current insertion block; `None` after a terminator.
    cur: Option<Block>,
    /// Index of the HIR function being lowered.
    hir_index: usize,
    /// How this function returns its value.
    ret: RetPass,
    /// Hidden return-buffer pointer of a function returning in memory.
    sret: Option<Value>,
    /// Blocks in the order code was first emitted into them (the final
    /// layout), and which blocks are in it.
    order: Vec<Block>,
    placed: Vec<bool>,
    /// Alignment of the stack slots aligned to more than 16 bytes (by slot
    /// index; 0 for the others): see `new_slot`.
    overaligned: Vec<u64>,
    /// Labels whose address is taken (`&&label`): the destinations of a
    /// computed `goto`.
    addr_labels: Vec<hir::LabelId>,
}

impl FnCtx {
    /// A stack slot of `size` bytes aligned to `align`. The backends align
    /// stack slots to at most 16 bytes, so a slot asking for more
    /// (`aligned(32)` objects and temporaries of such types) gets `align -
    /// 16` more bytes and its address is aligned when taken (`slot_addr`).
    fn new_slot(&mut self, size: u64, align: u64) -> StackSlot {
        if align <= 16 {
            return self.f.create_stack_slot(size, align);
        }
        let slot = self.f.create_stack_slot(size + align - 16, 16);
        if self.overaligned.len() <= slot.index() {
            self.overaligned.resize(slot.index() + 1, 0);
        }
        self.overaligned[slot.index()] = align;
        slot
    }

    /// The address of a stack slot, aligned up for an over-aligned one
    /// (`p + (-p & (align - 1))`: the pointer keeps the slot's provenance).
    fn slot_addr(&mut self, b: Block, slot: StackSlot) -> Value {
        let p = self.f.ins(b).stack_addr(slot);
        let align = self.overaligned.get(slot.index()).copied().unwrap_or(0);
        if align == 0 {
            return p;
        }
        let i = self.f.ins(b).cast(CastOp::PtrToInt, p, Type::I64);
        let neg = self.f.ins(b).ineg(i);
        let mask = self.f.ins(b).iconst(Type::I64, (align - 1) as i64);
        let off = self.f.ins(b).int_binary(IntBinOp::And, neg, mask);
        self.f.ins(b).ptr_add(p, off)
    }

    /// Current block, creating a fresh (unreachable) one if the previous
    /// block was terminated. Such blocks are removed after lowering.
    fn block(&mut self) -> Block {
        match self.cur {
            Some(b) => b,
            None => {
                let b = self.f.create_block();
                self.place(b);
                self.cur = Some(b);
                b
            }
        }
    }

    /// Record that code is emitted into `b` from now on.
    fn place(&mut self, b: Block) {
        let i = b.index();
        if i >= self.placed.len() {
            self.placed.resize(i + 1, false);
        }
        if !self.placed[i] {
            self.placed[i] = true;
            self.order.push(b);
        }
    }

    /// Lay the blocks out in the order code was emitted into them: a
    /// statement's blocks are created before its parts are lowered (an
    /// `if` inside a loop body creates its blocks after the loop's exit
    /// block), and creation order would put such blocks far from the code
    /// that runs before and after them. Blocks only branched through
    /// (filled without becoming current) go last.
    fn finish_layout(&mut self) {
        let mut layout = std::mem::take(&mut self.order);
        layout.extend(self.f.layout.iter().copied().filter(|b| !self.placed.get(b.index()).copied().unwrap_or(false)));
        self.f.layout = layout;
    }

    fn label_block(&mut self, l: hir::LabelId) -> Block {
        if let Some(b) = self.labels[l.0 as usize] {
            return b;
        }
        let b = self.f.create_block();
        self.labels[l.0 as usize] = Some(b);
        b
    }

    fn terminated(&self) -> bool {
        self.cur.is_none()
    }

    fn br(&mut self, target: Block) {
        if let Some(b) = self.cur {
            self.f.ins(b).br(target, vec![]);
            self.cur = None;
        }
    }

    fn switch_to(&mut self, b: Block) {
        self.place(b);
        self.cur = Some(b);
    }
}

/// `v` as the operand of an `iconst` of integer type `ty`: cut to the
/// type's width and sign-extended (the form constants are kept in).
fn int_const_bits(ty: Type, v: i64) -> i64 {
    match ty {
        Type::I8 => i64::from(v as i8),
        Type::I16 => i64::from(v as i16),
        Type::I32 => i64::from(v as i32),
        _ => v,
    }
}

fn int_type(k: IntKind) -> Type {
    match k.size() {
        1 => Type::I8,
        2 => Type::I16,
        4 => Type::I32,
        _ => Type::I64,
    }
}

impl<'a> Lowerer<'a> {
    fn new(analysis: &'a Analysis, name: &str) -> Self {
        Self {
            hir: &analysis.module,
            types: &analysis.types,
            module: Module::new(name),
            func_refs: Vec::new(),
            global_refs: Vec::new(),
            string_refs: Vec::new(),
            stats: IrgenStats::default(),
        }
    }

    /// FIR value type of a scalar C type.
    fn fir_type(&self, t: TypeId) -> Type {
        match self.types.kind(t) {
            // `__int128`: no FIR type, a value is the address of its bytes (wide.rs).
            TypeKind::Int(k) if k.is_wide() => panic!("fir_type of a 128-bit integer type"),
            TypeKind::Int(k) => int_type(*k),
            TypeKind::Float(frc_sema::types::FloatKind::Float) => Type::F32,
            TypeKind::Float(frc_sema::types::FloatKind::Double) => Type::F64,
            // Never `F64`: a `long double` is the x87 80-bit format.
            TypeKind::Float(frc_sema::types::FloatKind::LongDouble) => Type::F80,
            TypeKind::Pointer(_) | TypeKind::Array(..) | TypeKind::Function(_) => Type::Ptr,
            // A complex value is the address of its parts (complex.rs).
            TypeKind::Complex(_) => panic!("fir_type of a complex type"),
            TypeKind::Void | TypeKind::Record(_) => panic!("fir_type of non-scalar type"),
        }
    }

    /// Lower a function type to the SysV calling convention. `extra` are
    /// the types of call arguments beyond the declared parameters (variadic
    /// or unprototyped calls).
    fn fn_abi(&self, ft: &FuncType, extra: &[TypeId]) -> FnAbi {
        // Narrow integers are extended to 32 bits by callers on x86-64 SysV
        // (a de-facto ABI rule that clang-compiled callees rely on).
        let ext = |t: TypeId| match self.types.kind(t) {
            TypeKind::Int(k) if k.size() < 4 => {
                if k.is_signed() {
                    ArgExt::Sext
                } else {
                    ArgExt::Zext
                }
            }
            _ => ArgExt::None,
        };
        let mut regs = abi::RegState::default();
        let mut params = Vec::new();
        let mut param_ext = Vec::new();
        let mut aggregates = false;
        // Return value.
        let (ret_pass, ret, ret2, ret_ext) = if self.types.is_void(ft.ret.ty) {
            (RetPass::Void, None, None, ArgExt::None)
        } else if self.is_mem(ft.ret.ty) {
            aggregates = true;
            match abi::classify(self.types, ft.ret.ty) {
                Some(abi::AggClass::Regs(classes)) => {
                    let ps = abi::pieces(&classes, self.size_align(ft.ret.ty).0);
                    let (r, r2) = (ps.first().map(|p| p.ty), ps.get(1).map(|p| p.ty));
                    (RetPass::Regs(ps), r, r2, ArgExt::None)
                }
                // Exactly one `long double`: returned in `%st0`, as a
                // scalar `long double` (its 10 bytes; the other 6 are
                // padding of the `long double`).
                Some(abi::AggClass::X87) => (RetPass::Regs(vec![abi::Piece { ty: Type::F80, offset: 0, bytes: 16 }]), Some(Type::F80), None, ArgExt::None),
                // A `_Complex long double` (G13): the real part in `%st0`,
                // the imaginary part in `%st1`.
                Some(abi::AggClass::ComplexX87) => {
                    let ps = vec![abi::Piece { ty: Type::F80, offset: 0, bytes: 16 }, abi::Piece { ty: Type::F80, offset: 16, bytes: 16 }];
                    (RetPass::Regs(ps), Some(Type::F80), Some(Type::F80), ArgExt::None)
                }
                // In memory. (An incomplete return type can only appear in a
                // declaration that is never called; any signature will do.)
                Some(abi::AggClass::Memory) | None => {
                    params.push(Type::Ptr);
                    param_ext.push(ArgExt::None);
                    regs.scalar(Type::Ptr);
                    (RetPass::Sret, Some(Type::Ptr), None, ArgExt::None)
                }
            }
        } else {
            (RetPass::Scalar, Some(self.fir_type(ft.ret.ty)), None, ext(ft.ret.ty))
        };
        // Arguments.
        let mut args = Vec::with_capacity(ft.params.len() + extra.len());
        let fixed = ft.params.iter().map(|p| p.ty);
        let mut extra_byval = false;
        for (i, t) in fixed.chain(extra.iter().copied()).enumerate() {
            let is_extra = i >= ft.params.len();
            // gcc passes a transparent union (§34) as its first member,
            // which has the union's size (fixed or variadic arguments; not
            // return values). A scalar member: one value of its type.
            let t = match self.types.transparent_first(t) {
                Some(first) => {
                    aggregates = true;
                    if !self.is_mem(first.ty) && !self.types.is_array(first.ty) {
                        let ty = self.fir_type(first.ty);
                        regs.scalar(ty);
                        params.push(ty);
                        param_ext.push(if is_extra { ArgExt::None } else { ext(first.ty) });
                        args.push(ArgPass::First(ty));
                        continue;
                    }
                    first.ty
                }
                None => t,
            };
            if !self.is_mem(t) && !self.types.is_array(t) {
                let ty = self.fir_type(t);
                regs.scalar(ty);
                params.push(ty);
                param_ext.push(if is_extra { ArgExt::None } else { ext(t) });
                args.push(ArgPass::Scalar);
                continue;
            }
            aggregates = true;
            // Sema rejects definitions and calls whose by-value aggregates
            // are incomplete or larger than `MAX_BY_VALUE_SIZE`; a mere
            // declaration may still mention them. It is never called, so a
            // placeholder parameter is sufficient.
            let too_large = self.types.size_of(t).is_some_and(|s| s > frc_sema::types::MAX_BY_VALUE_SIZE);
            let in_regs = match abi::classify(self.types, t).filter(|_| !too_large) {
                Some(abi::AggClass::Regs(classes)) => {
                    let ps = abi::pieces(&classes, self.size_align(t).0);
                    regs.aggregate(&ps).then_some(ps)
                }
                // Class X87 and COMPLEX_X87 arguments are passed in memory too.
                Some(abi::AggClass::Memory | abi::AggClass::X87 | abi::AggClass::ComplexX87) => None,
                None => {
                    params.push(Type::Ptr);
                    param_ext.push(ArgExt::None);
                    args.push(ArgPass::Scalar);
                    continue;
                }
            };
            match in_regs {
                Some(ps) => {
                    for p in &ps {
                        params.push(p.ty);
                        param_ext.push(ArgExt::None);
                    }
                    args.push(ArgPass::Regs(ps));
                }
                None => {
                    // On the stack at a multiple of its alignment (16 with
                    // a `long double`, else 8): its main variant's, as gcc
                    // (`ix86_function_arg_boundary`): a typedef's
                    // `aligned` (§35) does not change how it is passed.
                    let (size, align) = self.size_align(self.types.main_variant(t));
                    let size = u32::try_from(size.next_multiple_of(8)).expect("at most MAX_BY_VALUE_SIZE, rounded up");
                    params.push(Type::Ptr);
                    param_ext.push(ArgExt::ByVal { size, align: if align > 8 { 16 } else { 8 } });
                    args.push(ArgPass::Memory);
                    extra_byval |= is_extra;
                }
            }
        }
        // FIR signatures of variadic functions list the fixed parameters
        // only; extra arguments are typed by the call. A by-value stack
        // argument among them needs its attribute, so such a call site gets
        // its own signature whose `param_ext` also covers the extra
        // arguments.
        let fixed_values = params.len() - args[ft.params.len()..].iter().map(|a| match a {
            ArgPass::Regs(ps) => ps.len(),
            ArgPass::Scalar | ArgPass::Memory | ArgPass::First(_) => 1,
        }).sum::<usize>();
        let call_site_sig = extra_byval;
        params.truncate(fixed_values);
        if !call_site_sig {
            param_ext.truncate(fixed_values);
        }
        // A function declared without a prototype may be variadic: calls
        // to it follow the variadic convention (extra arguments allowed,
        // `%al` set).
        let variadic = ft.variadic || !ft.has_prototype;
        let sig = Signature { params, ret, variadic, param_ext, ret_ext, ret2 };
        FnAbi { sig, args, ret: ret_pass, call_site_sig, aggregates }
    }

    fn size_align(&self, t: TypeId) -> (u64, u64) {
        self.types.size_align(t).expect("complete type")
    }

    /// Is an object of this type constant? The qualifiers of an array type
    /// are its elements' (C11 6.7.3p9), so `static const char t[5]` and
    /// `const int m[2][3]` are as constant as `const int x`: writing any
    /// part of them is undefined (6.7.3p6). A structure with a `const`
    /// member is not (its other members may be written).
    fn const_object(&self, mut q: QualType) -> bool {
        loop {
            if q.quals.is_const {
                return true;
            }
            match self.types.element(q.ty) {
                Some(e) => q = e,
                None => return false,
            }
        }
    }

    // --- module -------------------------------------------------------------

    fn lower_module(&mut self) {
        // String literals.
        for (i, s) in self.hir.strings.iter().enumerate() {
            let mut bytes = s.clone();
            bytes.push(0);
            let r = self.module.add_global(Global {
                name: format!(".str.{i}"),
                linkage: Linkage::Local,
                size: bytes.len() as u64,
                align: 1,
                init: Some(GlobalInit::Bytes { bytes, relocs: Vec::new() }),
                is_const: true,
                thread_local: false,
                sym: frc_ir::SymAttrs::default(),
            });
            self.string_refs.push(r);
        }
        // Globals: declare first (initializers may reference each other).
        // A declaration that an `asm` label made another name of a symbol
        // (`same_as`, G11) is not a symbol of its own: its references go to
        // that symbol's entity.
        for g in &self.hir.globals {
            if g.same_as.is_some() {
                self.global_refs.push(GlobalRef(u32::MAX));
                continue;
            }
            // An imported object may have an incomplete type (`extern char
            // version[];`): nothing is allocated for it.
            let (size, align) = match self.types.size_align(g.ty.ty) {
                Some(sa) => sa,
                None if g.is_extern => (0, 1),
                None => self.size_align(g.ty.ty),
            };
            let align = align.max(g.align);
            let r = self.module.add_global(Global {
                name: g.name.clone(),
                linkage: if g.is_extern {
                    Linkage::Import
                } else if g.linkage == hir::Linkage::Internal {
                    Linkage::Local
                } else {
                    Linkage::Export
                },
                size,
                align,
                init: None,
                is_const: self.const_object(g.ty),
                thread_local: g.thread_local,
                sym: fir_sym(&g.sym),
            });
            self.global_refs.push(r);
        }
        for (i, g) in self.hir.globals.iter().enumerate() {
            if let Some(c) = g.same_as {
                self.global_refs[i] = self.global_refs[c.0 as usize];
            }
        }
        // Functions: declare all.
        for f in &self.hir.functions {
            if f.same_as.is_some() {
                self.func_refs.push(FuncRef(u32::MAX));
                continue;
            }
            let sig = self.fn_abi(&f.ty, &[]).sig;
            let linkage = if f.body.is_none() {
                Linkage::Import
            } else if f.linkage == hir::Linkage::Internal {
                Linkage::Local
            } else {
                Linkage::Export
            };
            let r = self.module.declare_function(f.name.clone(), sig, linkage);
            let mut sym = fir_sym(&f.sym);
            // `used`, `constructor` and `destructor` keep a definition; on
            // a declaration of a function defined elsewhere gcc emits
            // nothing for them (no symbol, no `.init_array` entry). OpenSSL
            // declares `ossl_cleanup_destructor` so in a header of both
            // libraries.
            if f.body.is_none() {
                sym.used = false;
            }
            // Aggregates travel through memory around the call (a copy of
            // a by-value argument, a result written through `sret`): a
            // `const` function reading such an argument is `pure` here, and
            // one returning a struct or union keeps any effect.
            if sym.effect != frc_ir::CallEffect::Any {
                if self.is_mem(f.ty.ret.ty) {
                    sym.effect = frc_ir::CallEffect::Any;
                } else if f.ty.params.iter().any(|p| self.is_mem(p.ty)) {
                    sym.effect = frc_ir::CallEffect::ReadOnly;
                }
            }
            self.module.func_mut(r).sym = sym;
            self.func_refs.push(r);
        }
        for (i, f) in self.hir.functions.iter().enumerate() {
            if let Some(c) = f.same_as {
                self.func_refs[i] = self.func_refs[c.0 as usize];
            }
        }
        self.lower_symbols();
        // Global initializers.
        for (i, g) in self.hir.globals.iter().enumerate() {
            if let Some(init) = &g.init {
                let size = self.module.global(self.global_refs[i]).size;
                let fir_init = self.static_init(init, size);
                self.module.globals[self.global_refs[i].index()].init = Some(fir_init);
            }
        }
        // Function bodies.
        for (i, f) in self.hir.functions.iter().enumerate() {
            if f.body.is_some() {
                self.lower_function(i);
            }
        }
    }

    /// Aliases (`alias`, `#pragma weak a = b`) and constructors/destructors
    /// (docs/COMPAT_AUDIT.md §22); sema checked that each alias target is
    /// defined in the unit.
    fn lower_symbols(&mut self) {
        let target = |m: &frc_ir::Module, name: &str| -> Option<RelocTarget> {
            m.functions.iter().position(|f| f.name == name && f.linkage != Linkage::Import).map(|i| RelocTarget::Func(frc_ir::FuncRef(i as u32))).or_else(|| {
                m.globals.iter().position(|g| g.name == name && g.linkage != Linkage::Import).map(|i| RelocTarget::Global(frc_ir::GlobalRef(i as u32)))
            })
        };
        let mut aliases = Vec::new();
        // (A `same_as` declaration's attributes are merged into its symbol's.)
        let named = self.hir.functions.iter().filter(|f| f.same_as.is_none()).map(|f| (&f.name, &f.sym, f.linkage)).chain(self.hir.globals.iter().filter(|g| g.same_as.is_none()).map(|g| (&g.name, &g.sym, g.linkage)));
        for (name, sym, linkage) in named {
            if let Some(t) = &sym.alias {
                let t = target(&self.module, t).expect("sema checked the alias target");
                let linkage = if linkage == hir::Linkage::Internal { Linkage::Local } else { Linkage::Export };
                aliases.push(frc_ir::Alias { name: name.clone(), target: t, linkage, sym: frc_ir::SymAttrs { weak: sym.weak, visibility: fir_sym(sym).visibility, ..Default::default() } });
            }
        }
        for (name, t) in &self.hir.weak_aliases {
            let t = target(&self.module, t).expect("sema checked the alias target");
            aliases.push(frc_ir::Alias { name: name.clone(), target: t, linkage: Linkage::Export, sym: frc_ir::SymAttrs { weak: true, ..Default::default() } });
        }
        self.module.aliases = aliases;
        for (i, f) in self.hir.functions.iter().enumerate() {
            if f.body.is_none() {
                continue;
            }
            if let Some(p) = f.sym.ctor {
                self.module.ctors.push((p, self.func_refs[i]));
            }
            if let Some(p) = f.sym.dtor {
                self.module.dtors.push((p, self.func_refs[i]));
            }
        }
    }

    /// Build the byte image + relocations of a static initializer.
    fn static_init(&self, init: &Initializer, size: u64) -> GlobalInit {
        let mut bytes = vec![0u8; size as usize];
        let mut relocs = Vec::new();
        let mut all_zero = true;
        self.fill_static(init, 0, &mut bytes, &mut relocs, &mut all_zero);
        if all_zero && relocs.is_empty() {
            GlobalInit::Zero
        } else {
            GlobalInit::Bytes { bytes, relocs }
        }
    }

    fn fill_static(&self, init: &Initializer, base: u64, bytes: &mut [u8], relocs: &mut Vec<Reloc>, all_zero: &mut bool) {
        match init {
            Initializer::Zero => {}
            Initializer::Bytes(b) => {
                let dst = &mut bytes[base as usize..base as usize + b.len()];
                dst.copy_from_slice(b);
                if b.iter().any(|&x| x != 0) {
                    *all_zero = false;
                }
            }
            Initializer::Fields(fields) => {
                for f in fields {
                    if let (Some(bf), Initializer::Scalar(e)) = (f.bit, &f.init) {
                        let v = const_eval::eval(e, self.types).and_then(|c| c.as_int()).expect("sema verified constant bit-field initializer");
                        let n = bf.unit as usize;
                        let at = (base + f.offset) as usize;
                        let mut unit = [0u8; 8];
                        unit[..n].copy_from_slice(&bytes[at..at + n]);
                        let mut u = u64::from_le_bytes(unit);
                        let mask = if bf.width == 64 { u64::MAX } else { (1u64 << bf.width) - 1 };
                        u &= !(mask << bf.shift);
                        u |= ((v as u64) & mask) << bf.shift;
                        bytes[at..at + n].copy_from_slice(&u.to_le_bytes()[..n]);
                        if (v as u64) & mask != 0 {
                            *all_zero = false;
                        }
                        continue;
                    }
                    self.fill_static(&f.init, base + f.offset, bytes, relocs, all_zero);
                }
            }
            Initializer::Scalar(e) => {
                let v = const_eval::eval(e, self.types).expect("sema verified constant initializer");
                let ty = e.type_id();
                match v {
                    ConstValue::Int(i) => {
                        let n = self.types.size_of(ty).expect("scalar") as usize;
                        let le = (i as u128).to_le_bytes();
                        bytes[base as usize..base as usize + n].copy_from_slice(&le[..n]);
                        if i != 0 {
                            *all_zero = false;
                        }
                    }
                    ConstValue::Float(f) => {
                        let n = self.types.size_of(ty).expect("scalar") as usize;
                        if n == 4 {
                            bytes[base as usize..base as usize + 4].copy_from_slice(&(f as f32).to_le_bytes());
                        } else {
                            bytes[base as usize..base as usize + 8].copy_from_slice(&f.to_le_bytes());
                        }
                        if f.to_bits() != 0 {
                            *all_zero = false;
                        }
                    }
                    // G13: the parts at 0 and at the size of a part.
                    ConstValue::ComplexFloat(re, im) => {
                        let n = self.types.size_of(ty).expect("scalar") as usize;
                        if n == 8 {
                            Self::fill_complex(bytes, base as usize, &(re as f32).to_le_bytes(), &(im as f32).to_le_bytes(), 4);
                        } else {
                            Self::fill_complex(bytes, base as usize, &re.to_le_bytes(), &im.to_le_bytes(), 8);
                        }
                        if re.to_bits() != 0 || im.to_bits() != 0 {
                            *all_zero = false;
                        }
                    }
                    ConstValue::ComplexLongDouble(re, im) => {
                        Self::fill_complex(bytes, base as usize, &re.to_le_bytes(), &im.to_le_bytes(), 16);
                        if re.to_bits() != 0 || im.to_bits() != 0 {
                            *all_zero = false;
                        }
                    }
                    // The 10 significant bytes; the other 6 stay zero (as gcc).
                    ConstValue::LongDouble(x) => {
                        bytes[base as usize..base as usize + 10].copy_from_slice(&x.to_le_bytes());
                        if x.to_bits() != 0 {
                            *all_zero = false;
                        }
                    }
                    ConstValue::Addr { base: ab, offset } => {
                        let target = match ab {
                            AddrBase::Global(g) => RelocTarget::Global(self.global_refs[g.0 as usize]),
                            AddrBase::Func(f) => RelocTarget::Func(self.func_refs[f.0 as usize]),
                            AddrBase::String(s) => RelocTarget::Global(self.string_refs[s.0 as usize]),
                        };
                        relocs.push(Reloc { offset: base, target, addend: offset });
                        *all_zero = false;
                    }
                }
            }
        }
    }

    // --- functions ----------------------------------------------------------

    fn lower_function(&mut self, idx: usize) {
        let hf = &self.hir.functions[idx];
        let fr = self.func_refs[idx];
        let fabi = self.fn_abi(&hf.ty, &[]);
        if fabi.aggregates {
            self.stats.aggregates_by_value += 1;
        }
        let mut f = Function::new(hf.name.clone(), self.module.func(fr).sig.clone(), self.module.func(fr).linkage);
        f.sym = self.module.func(fr).sym.clone();
        let entry = f.create_block();
        let mut ctx = FnCtx {
            f,
            slots: vec![None; hf.locals.len()],
            labels: vec![None; hf.label_count as usize],
            loops: Vec::new(),
            cur: Some(entry),
            hir_index: idx,
            ret: fabi.ret.clone(),
            sret: None,
            order: Vec::new(),
            placed: Vec::new(),
            overaligned: Vec::new(),
            addr_labels: hf.addr_labels.clone(),
        };
        ctx.place(entry);
        // Stack slots for all locals (params included). An aggregate
        // parameter that arrives in registers is stored one whole eightbyte
        // at a time, so its slot is padded to a multiple of 8 bytes.
        for (i, l) in hf.locals.iter().enumerate() {
            let (mut size, align) = self.size_align(l.ty.ty);
            let align = align.max(l.align);
            if let Some(k) = hf.params.iter().position(|p| p.0 as usize == i) {
                if matches!(fabi.args[k], ArgPass::Regs(_)) {
                    size = size.next_multiple_of(8);
                }
            }
            let slot = ctx.new_slot(size.max(1), align.max(1));
            if !l.display_name.is_empty() && !l.display_name.starts_with('<') {
                ctx.f.set_slot_name(slot, l.display_name.clone());
            }
            ctx.slots[i] = Some(slot);
        }
        // Entry parameters → spill to their slots.
        let param_tys: Vec<Type> = ctx.f.sig.params.clone();
        let param_vals: Vec<Value> = param_tys.iter().map(|&t| ctx.f.append_block_param(entry, t)).collect();
        let mut next = 0usize;
        if fabi.ret == RetPass::Sret {
            ctx.sret = Some(param_vals[0]);
            next = 1;
        }
        for (k, &local) in hf.params.iter().enumerate() {
            let slot = ctx.slots[local.0 as usize].expect("slot");
            let addr = ctx.slot_addr(entry, slot);
            match &fabi.args[k] {
                ArgPass::Scalar | ArgPass::First(_) => {
                    ctx.f.ins(entry).store(param_vals[next], addr, 0);
                    next += 1;
                }
                ArgPass::Regs(pieces) => {
                    for p in pieces {
                        ctx.f.ins(entry).store(param_vals[next], addr, p.offset as i32);
                        next += 1;
                    }
                }
                ArgPass::Memory => {
                    // The parameter is the address of the caller's stack
                    // copy; move it into the local's own slot.
                    let size = self.size_align(hf.locals[local.0 as usize].ty.ty).0;
                    ctx.f.ins(entry).memcpy(addr, param_vals[next], size);
                    next += 1;
                }
            }
        }
        debug_assert_eq!(next, param_vals.len());
        self.stmt(&mut ctx, hf.body.as_ref().expect("definition"));
        if hf.sym.noreturn {
            // GNU `noreturn` / `_Noreturn` (§24): returning is undefined.
            // gcc warns when a `return` or the end can be reached once
            // branches on constants are folded (`for (;;)`, `if (1)
            // abort();`, `assert(0)` do not return).
            let end = (!ctx.terminated()).then(|| ctx.block());
            if returns(&ctx.f, end) {
                self.stats.warnings.push((hf.span, format!("'noreturn' function '{}' does return", hf.name)));
            }
            if let Some(b) = end {
                ctx.f.ins(b).unreachable();
                ctx.cur = None;
            }
        }
        if !ctx.terminated() {
            // Falling off the end: `main` returns 0 (C11 5.1.2.2.3); other
            // functions yield an unspecified value, we use 0 (and leave a
            // memory return buffer untouched).
            let b = ctx.block();
            let zero = |c: &mut FnCtx, t: Type| if t.is_float() { c.f.ins(b).float_const(t, 0.0) } else { c.f.ins(b).iconst(t, 0) };
            let (ret, ret2) = (ctx.f.sig.ret, ctx.f.sig.ret2);
            match (ctx.sret, ret, ret2) {
                (Some(p), ..) => ctx.f.ins(b).ret(Some(p)),
                (None, None, _) => ctx.f.ins(b).ret(None),
                (None, Some(t), None) => {
                    let z = zero(&mut ctx, t);
                    ctx.f.ins(b).ret(Some(z));
                }
                (None, Some(t), Some(t2)) => {
                    let (z, z2) = (zero(&mut ctx, t), zero(&mut ctx, t2));
                    ctx.f.ins(b).ret2(z, z2);
                }
            }
        }
        ctx.finish_layout();
        remove_unreachable_blocks(&mut ctx.f);
        self.stats.functions += 1;
        self.stats.blocks += ctx.f.layout.len();
        self.stats.instructions += ctx.f.inst_count();
        *self.module.func_mut(fr) = ctx.f;
    }

    // --- statements ---------------------------------------------------------

    fn stmt(&mut self, c: &mut FnCtx, s: &Stmt) {
        match &s.kind {
            StmtKind::Nop => {}
            StmtKind::Expr(e) => {
                self.expr(c, e);
            }
            StmtKind::Block(items) => {
                for it in items {
                    self.stmt(c, it);
                }
            }
            StmtKind::LocalInit { local, init } => {
                let slot = c.slots[local.0 as usize].expect("slot");
                let b = c.block();
                let addr = c.slot_addr(b, slot);
                let ty = self.hir_local_type(c, *local);
                self.emit_init(c, addr, ty, init);
            }
            StmtKind::If { cond, then, els } => {
                let then_b = c.f.create_block();
                let join = c.f.create_block();
                let else_b = if els.is_some() { c.f.create_block() } else { join };
                self.branch_on(c, cond, then_b, else_b);
                c.switch_to(then_b);
                self.stmt(c, then);
                c.br(join);
                if let Some(e) = els {
                    c.switch_to(else_b);
                    self.stmt(c, e);
                    c.br(join);
                }
                c.switch_to(join);
            }
            StmtKind::While { cond, body } => {
                let header = c.f.create_block();
                let body_b = c.f.create_block();
                let exit = c.f.create_block();
                c.br(header);
                c.switch_to(header);
                self.branch_on(c, cond, body_b, exit);
                c.switch_to(body_b);
                c.loops.push((Some(header), exit));
                self.stmt(c, body);
                c.loops.pop();
                c.br(header);
                c.switch_to(exit);
            }
            StmtKind::DoWhile { body, cond } => {
                let body_b = c.f.create_block();
                let cond_b = c.f.create_block();
                let exit = c.f.create_block();
                c.br(body_b);
                c.switch_to(body_b);
                c.loops.push((Some(cond_b), exit));
                self.stmt(c, body);
                c.loops.pop();
                c.br(cond_b);
                c.switch_to(cond_b);
                self.branch_on(c, cond, body_b, exit);
                c.switch_to(exit);
            }
            StmtKind::For { init, cond, step, body } => {
                if let Some(i) = init {
                    self.stmt(c, i);
                }
                let header = c.f.create_block();
                let body_b = c.f.create_block();
                let step_b = c.f.create_block();
                let exit = c.f.create_block();
                c.br(header);
                c.switch_to(header);
                match cond {
                    Some(cond) => {
                        self.branch_on(c, cond, body_b, exit);
                    }
                    None => c.br(body_b),
                }
                c.switch_to(body_b);
                c.loops.push((Some(step_b), exit));
                self.stmt(c, body);
                c.loops.pop();
                c.br(step_b);
                c.switch_to(step_b);
                if let Some(st) = step {
                    self.expr(c, st);
                }
                c.br(header);
                c.switch_to(exit);
            }
            StmtKind::Switch { cond, cases, ranges, default, body } => {
                let v = self.expr(c, cond).expect("integer value");
                let exit = c.f.create_block();
                let default_b = match default {
                    Some(l) => c.label_block(*l),
                    None => exit,
                };
                // An `__int128` condition: the switch is on its low half once it
                // is known to fit 64 bits (every case value does; wide.rs).
                let v = if self.types.is_wide_int(cond.type_id()) {
                    let signed = self.class_of(cond.type_id()) == ArithClass::Signed;
                    Self::wide_switch_value(c, v, signed, default_b)
                } else {
                    v
                };
                let case_blocks: Vec<(i64, Block)> = cases.iter().map(|(v, l)| (*v, c.label_block(*l))).collect();
                // GNU `case lo ... hi:` first: `(v - lo) <=u (hi - lo)` (one
                // unsigned comparison for either signedness), then the
                // switch on the single values.
                for &(lo, hi, l) in ranges {
                    let target = c.label_block(l);
                    let next = c.f.create_block();
                    let b = c.block();
                    let vty = c.f.value_type(v);
                    let lo_c = c.f.ins(b).iconst(vty, int_const_bits(vty, lo));
                    let d = c.f.ins(b).int_binary(IntBinOp::Sub, v, lo_c);
                    let width = c.f.ins(b).iconst(vty, int_const_bits(vty, hi.wrapping_sub(lo)));
                    let inside = c.f.ins(b).icmp(IntCC::Ule, d, width);
                    c.f.ins(b).condbr(inside, target, vec![], next, vec![]);
                    c.cur = None;
                    c.switch_to(next);
                }
                let b = c.block();
                c.f.ins(b).switch(v, default_b, case_blocks);
                c.cur = None;
                c.loops.push((None, exit));
                self.stmt(c, body);
                c.loops.pop();
                c.br(exit);
                c.switch_to(exit);
            }
            StmtKind::Label(l) => {
                let lb = c.label_block(*l);
                c.br(lb);
                c.switch_to(lb);
            }
            StmtKind::PendingGoto { id, .. } => {
                // The cleanups to run and the jump, from sema's table.
                let hir = self.hir;
                let fix = hir.functions[c.hir_index].goto_fixups.iter().find(|(i, _)| i == id).map(|(_, s)| s).expect("sema recorded this pending goto");
                self.stmt(c, fix);
            }
            StmtKind::Goto(l) => {
                let lb = c.label_block(*l);
                c.br(lb);
            }
            StmtKind::GotoIndirect(target) => {
                // GNU computed goto: a `switch` on the label address values
                // (`hir::label_address`) of the labels whose address the
                // function takes. Any other value is undefined behavior.
                let v = self.expr(c, target).expect("pointer value");
                let cases: Vec<(i64, Block)> = c.addr_labels.clone().into_iter().map(|l| (hir::label_address(l) as i64, c.label_block(l))).collect();
                let b = c.block();
                let dead = c.f.create_block();
                let v = c.f.ins(b).cast(CastOp::PtrToInt, v, Type::I64);
                c.f.ins(b).switch(v, dead, cases);
                c.switch_to(dead);
                let bb = c.block();
                c.f.ins(bb).unreachable();
                c.cur = None;
            }
            StmtKind::Return(e) => {
                let v = e.as_ref().and_then(|e| self.expr(c, e));
                let ret = c.ret.clone();
                match (&ret, e) {
                    (RetPass::Regs(pieces), Some(_)) => {
                        // `v` is the address of the struct value.
                        let vals = self.load_pieces(c, v.expect("struct address"), pieces);
                        if let Some(b) = c.cur {
                            match vals[..] {
                                [] => c.f.ins(b).ret(None),
                                [a] => c.f.ins(b).ret(Some(a)),
                                [a, b2] => c.f.ins(b).ret2(a, b2),
                                _ => unreachable!("at most two return registers"),
                            }
                            c.cur = None;
                        }
                    }
                    (RetPass::Sret, Some(e)) => {
                        let dst = c.sret.expect("sret pointer");
                        let size = self.size_align(e.type_id()).0;
                        let b = c.block();
                        c.f.ins(b).memcpy(dst, v.expect("struct address"), size);
                        c.f.ins(b).ret(Some(dst));
                        c.cur = None;
                    }
                    _ => {
                        if let Some(b) = c.cur {
                            c.f.ins(b).ret(v);
                            c.cur = None;
                        }
                    }
                }
            }
            StmtKind::Break => {
                let target = c.loops.last().expect("sema checked").1;
                c.br(target);
            }
            StmtKind::Continue => {
                let target = c.loops.iter().rev().find_map(|(cont, _)| *cont).expect("sema checked");
                c.br(target);
            }
            StmtKind::Asm(a) => self.asm_stmt(c, a, s.span),
        }
    }

    /// Load the register pieces of the aggregate of `size` bytes at `addr`.
    fn load_pieces(&mut self, c: &mut FnCtx, addr: Value, pieces: &[abi::Piece]) -> Vec<Value> {
        let mut out = Vec::with_capacity(pieces.len());
        for p in pieces {
            let b = c.block();
            let off = p.offset as i32;
            let v = match (p.ty, p.bytes) {
                (Type::F32 | Type::F64 | Type::F80, _) | (_, 8) => c.f.ins(b).load(p.ty, addr, off),
                // A partial INTEGER eightbyte: never read past the object.
                (_, n @ (1 | 2 | 4)) => {
                    let narrow = Type::int_of_bits(n * 8).expect("1, 2 or 4 bytes");
                    let x = c.f.ins(b).load(narrow, addr, off);
                    c.f.ins(b).cast(CastOp::Zext, x, Type::I64)
                }
                (_, n) => {
                    let tmp = c.new_slot(8, 8);
                    let t = c.slot_addr(b, tmp);
                    let o = c.f.ins(b).iconst(Type::I64, i64::from(p.offset));
                    let src = c.f.ins(b).ptr_add(addr, o);
                    c.f.ins(b).memset(t, 0, 8);
                    c.f.ins(b).memcpy(t, src, u64::from(n));
                    c.f.ins(b).load(Type::I64, t, 0)
                }
            };
            out.push(v);
        }
        out
    }

    fn hir_local_type(&self, c: &FnCtx, l: hir::LocalId) -> QualType {
        self.hir.functions[c.hir_index].locals[l.0 as usize].ty
    }

    /// Store an initializer into memory at `addr`.
    fn emit_init(&mut self, c: &mut FnCtx, addr: Value, ty: QualType, init: &Initializer) {
        let (size, _) = self.size_align(ty.ty);
        match init {
            Initializer::Zero => {
                let b = c.block();
                c.f.ins(b).memset(addr, 0, size);
            }
            Initializer::Scalar(e) => {
                if self.types.is_wide_int(ty.ty) {
                    let src = self.expr(c, e).expect("__int128 value");
                    Self::wide_copy(c, addr, src);
                } else if self.types.is_complex(ty.ty) {
                    let src = self.expr(c, e).expect("complex value");
                    let p = self.parts_of(ty.ty);
                    Self::complex_copy(c, p, addr, src, ty.quals.is_volatile);
                } else if self.types.is_record(ty.ty) {
                    let src = self.expr(c, e).expect("struct address");
                    let b = c.block();
                    c.f.ins(b).memcpy(addr, src, size);
                } else {
                    let v = self.expr(c, e).expect("scalar value");
                    let b = c.block();
                    c.f.ins(b).store_volatile(v, addr, 0, ty.quals.is_volatile);
                }
            }
            Initializer::Bytes(bytes) => {
                // Copy from a private constant global.
                let g = self.module.add_global(Global {
                    name: format!(".init.{}", self.module.globals.len()),
                    linkage: Linkage::Local,
                    size: bytes.len() as u64,
                    align: 1,
                    init: Some(GlobalInit::Bytes { bytes: bytes.clone(), relocs: Vec::new() }),
                    is_const: true,
                    thread_local: false,
                    sym: frc_ir::SymAttrs::default(),
                });
                let b = c.block();
                let src = c.f.ins(b).global_addr(g);
                c.f.ins(b).memcpy(addr, src, bytes.len() as u64);
            }
            Initializer::Fields(fields) => {
                if !self.fully_covered(init, size) {
                    let b = c.block();
                    c.f.ins(b).memset(addr, 0, size);
                }
                for fi in fields {
                    let b = c.block();
                    let off = c.f.ins(b).iconst(Type::I64, fi.offset as i64);
                    let p = c.f.ins(b).ptr_add(addr, off);
                    if let (Some(bf), Initializer::Scalar(e)) = (fi.bit, &fi.init) {
                        let v = self.expr(c, e).expect("bit-field value");
                        let lv = LVal { addr: p, fty: self.fir_type(fi.ty.ty), volatile: fi.ty.quals.is_volatile, atomic: false, bit: Some(bf), typed: false };
                        self.store_lv(c, &lv, v);
                        continue;
                    }
                    self.emit_init(c, p, fi.ty, &fi.init);
                }
            }
        }
    }

    /// Does `init` write every byte of an object of `size` bytes exactly
    /// once? Overlapping writes (duplicate designators) or gaps mean the
    /// object must be zero-filled first.
    fn fully_covered(&self, init: &Initializer, size: u64) -> bool {
        let mut ranges: Vec<(u64, u64)> = Vec::new();
        self.covered_ranges(init, 0, size, &mut ranges);
        ranges.sort_unstable();
        let mut end = 0u64;
        for (start, len) in ranges {
            if start != end {
                return false; // gap or overlap
            }
            end = start + len;
        }
        end == size
    }

    fn covered_ranges(&self, init: &Initializer, base: u64, size: u64, out: &mut Vec<(u64, u64)>) {
        match init {
            Initializer::Zero => out.push((base, size)),
            Initializer::Scalar(e) => out.push((base, self.types.size_of(e.type_id()).unwrap_or(0))),
            Initializer::Bytes(b) => out.push((base, b.len() as u64)),
            Initializer::Fields(fs) => {
                for f in fs {
                    if f.bit.is_some() {
                        // Bit-fields write only part of their unit: never
                        // count them as covering (forces a zero-fill first).
                        continue;
                    }
                    let sub_size = self.types.size_of(f.ty.ty).unwrap_or(0);
                    self.covered_ranges(&f.init, base + f.offset, sub_size, out);
                }
            }
        }
    }

    // --- expressions --------------------------------------------------------

    /// Lower a condition expression to an `i1`.
    fn cond(&mut self, c: &mut FnCtx, e: &Expr) -> Value {
        match &e.kind {
            ExprKind::Cast(CastKind::ToBool, inner) => self.is_nonzero(c, inner),
            ExprKind::Cmp { op, class, lhs, rhs } => self.compare(c, *op, *class, lhs, rhs),
            ExprKind::Unary(UnaryOp::Not, inner) => {
                let v = self.is_nonzero(c, inner);
                let b = c.block();
                let one = c.f.ins(b).iconst(Type::I1, 1);
                c.f.ins(b).int_binary(IntBinOp::Xor, v, one)
            }
            _ => self.is_nonzero(c, e),
        }
    }

    /// Branch to `t` when the condition `e` is nonzero and to `f` otherwise,
    /// leaving no current block. `&&`, `||` and `!` become control flow
    /// (as in `if (a && b)`): materializing them as 0/1 values first would
    /// leave a block merging those values and a second test of the merged
    /// value, which every loop running such a condition pays for. The tests
    /// are laid out in evaluation order (blocks are laid out in the order
    /// code is emitted into them), so with `&&` each falls through into the
    /// next one while they hold.
    fn branch_on(&mut self, c: &mut FnCtx, e: &Expr, t: Block, f: Block) {
        match &e.kind {
            ExprKind::LogAnd(lhs, rhs) | ExprKind::LogOr(lhs, rhs) => {
                let rhs_b = c.f.create_block();
                if matches!(e.kind, ExprKind::LogAnd(..)) {
                    self.branch_on(c, lhs, rhs_b, f);
                } else {
                    self.branch_on(c, lhs, t, rhs_b);
                }
                c.switch_to(rhs_b);
                self.branch_on(c, rhs, t, f);
            }
            ExprKind::Unary(UnaryOp::Not, inner) => self.branch_on(c, inner, f, t),
            ExprKind::Cast(CastKind::ToBool, inner) => self.branch_on(c, inner, t, f),
            ExprKind::Comma(a, b_) => {
                self.expr(c, a);
                self.branch_on(c, b_, t, f)
            }
            _ => {
                let v = self.cond(c, e);
                let b = c.block();
                c.f.ins(b).condbr(v, t, vec![], f, vec![]);
                c.cur = None;
            }
        }
    }

    /// `e != 0` as an `i1`.
    fn is_nonzero(&mut self, c: &mut FnCtx, e: &Expr) -> Value {
        if let ExprKind::Cmp { op, class, lhs, rhs } = &e.kind {
            return self.compare(c, *op, *class, lhs, rhs);
        }
        if let ExprKind::Cast(CastKind::ToBool, inner) = &e.kind {
            return self.is_nonzero(c, inner);
        }
        let v = self.expr(c, e).expect("scalar");
        if self.types.is_wide_int(e.type_id()) {
            return Self::wide_nonzero(c, v);
        }
        if self.types.is_complex(e.type_id()) {
            let p = self.parts_of(e.type_id());
            return Self::complex_nonzero(c, p, v);
        }
        let t = c.f.value_type(v);
        let b = c.block();
        if t == Type::I1 {
            return v;
        }
        if t.is_float() {
            let z = c.f.ins(b).float_const(t, 0.0);
            c.f.ins(b).fcmp(FloatCC::Ne, v, z)
        } else {
            let z = c.f.ins(b).iconst(t, 0);
            c.f.ins(b).icmp(IntCC::Ne, v, z)
        }
    }

    fn compare(&mut self, c: &mut FnCtx, op: BinaryOp, class: ArithClass, lhs: &Expr, rhs: &Expr) -> Value {
        let a = self.expr(c, lhs).expect("value");
        let b_ = self.expr(c, rhs).expect("value");
        if self.types.is_wide_int(lhs.type_id()) {
            return Self::wide_compare(c, op, class == ArithClass::Signed, a, b_);
        }
        if class == ArithClass::Complex {
            let p = self.parts_of(lhs.type_id());
            return Self::complex_compare(c, p, op, a, b_);
        }
        let b = c.block();
        if class == ArithClass::Float {
            let cc = match op {
                BinaryOp::Eq => FloatCC::Eq,
                BinaryOp::Ne => FloatCC::Ne,
                BinaryOp::Lt => FloatCC::Lt,
                BinaryOp::Le => FloatCC::Le,
                BinaryOp::Gt => FloatCC::Gt,
                BinaryOp::Ge => FloatCC::Ge,
                _ => unreachable!(),
            };
            c.f.ins(b).fcmp(cc, a, b_)
        } else {
            let signed = class == ArithClass::Signed;
            let cc = match (op, signed) {
                (BinaryOp::Eq, _) => IntCC::Eq,
                (BinaryOp::Ne, _) => IntCC::Ne,
                (BinaryOp::Lt, true) => IntCC::Slt,
                (BinaryOp::Le, true) => IntCC::Sle,
                (BinaryOp::Gt, true) => IntCC::Sgt,
                (BinaryOp::Ge, true) => IntCC::Sge,
                (BinaryOp::Lt, false) => IntCC::Ult,
                (BinaryOp::Le, false) => IntCC::Ule,
                (BinaryOp::Gt, false) => IntCC::Ugt,
                (BinaryOp::Ge, false) => IntCC::Uge,
                _ => unreachable!(),
            };
            c.f.ins(b).icmp(cc, a, b_)
        }
    }

    /// Address of an lvalue expression.
    fn place(&mut self, c: &mut FnCtx, e: &Expr) -> Value {
        match &e.kind {
            ExprKind::Local(l) => {
                let slot = c.slots[l.0 as usize].expect("slot");
                let b = c.block();
                c.slot_addr(b, slot)
            }
            ExprKind::Global(g) => {
                let r = self.global_refs[g.0 as usize];
                let b = c.block();
                c.f.ins(b).global_addr(r)
            }
            ExprKind::StringLit(s) => {
                let r = self.string_refs[s.0 as usize];
                let b = c.block();
                c.f.ins(b).global_addr(r)
            }
            ExprKind::Deref(p) => self.expr(c, p).expect("pointer"),
            ExprKind::CompoundLiteral { local, init } => {
                let slot = c.slots[local.0 as usize].expect("slot");
                let b = c.block();
                let addr = c.slot_addr(b, slot);
                self.emit_init(c, addr, e.ty, init);
                addr
            }
            ExprKind::Member { base, offset, .. } => {
                let base_addr = self.place(c, base);
                if *offset == 0 {
                    return base_addr;
                }
                let b = c.block();
                let off = c.f.ins(b).iconst(Type::I64, *offset as i64);
                c.f.ins(b).ptr_add(base_addr, off)
            }
            // A struct rvalue (result of assignment/call) is its address.
            _ if self.is_mem(e.type_id()) => self.expr(c, e).expect("struct address"),
            other => panic!("place() on non-lvalue expression {other:?}"),
        }
    }

    /// Lower an rvalue expression. Returns `None` for `void`.
    fn expr(&mut self, c: &mut FnCtx, e: &Expr) -> Option<Value> {
        let ty = e.type_id();
        Some(match &e.kind {
            ExprKind::IntConst(v) if self.types.is_wide_int(ty) => {
                let k = self.types.int_kind(ty).expect("integer");
                Self::wide_const(c, k.wrap(i128::from(*v)))
            }
            ExprKind::IntConst(v) => {
                let t = self.fir_type(ty);
                let b = c.block();
                c.f.ins(b).iconst(t, *v as i64)
            }
            ExprKind::FloatConst(v) => {
                let t = self.fir_type(ty);
                let b = c.block();
                c.f.ins(b).fconst(t, *v)
            }
            ExprKind::LongDoubleConst(v) => {
                let b = c.block();
                c.f.ins(b).f80const(*v)
            }
            ExprKind::StringLit(_) | ExprKind::Local(_) | ExprKind::Global(_) | ExprKind::Deref(_) | ExprKind::Member { .. } | ExprKind::CompoundLiteral { .. } => {
                // An lvalue used where sema did not insert a Load: only
                // struct-typed places reach here (their value is the address).
                self.place(c, e)
            }
            ExprKind::FuncRef(f) => {
                let r = self.func_refs[f.0 as usize];
                let b = c.block();
                c.f.ins(b).func_addr(r)
            }
            ExprKind::Load(inner) => {
                if self.is_mem(ty) {
                    return Some(self.place(c, inner));
                }
                let lv = self.lvalue(c, inner);
                self.load_lv(c, &lv, Some(e.span))
            }
            ExprKind::AddrOf(inner) => self.place(c, inner),
            ExprKind::Decay(inner) => match &inner.kind {
                ExprKind::FuncRef(f) => {
                    let r = self.func_refs[f.0 as usize];
                    let b = c.block();
                    c.f.ins(b).func_addr(r)
                }
                _ => self.place(c, inner),
            },
            ExprKind::Unary(UnaryOp::Not, inner) => {
                // The operand is lowered exactly once, by is_nonzero.
                let nz = self.is_nonzero(c, inner);
                let b = c.block();
                let one = c.f.ins(b).iconst(Type::I1, 1);
                let r = c.f.ins(b).int_binary(IntBinOp::Xor, nz, one);
                c.f.ins(b).cast(CastOp::Zext, r, Type::I32)
            }
            ExprKind::MakeComplex(re, im) => {
                let re = self.expr(c, re).expect("real part");
                let im = self.expr(c, im).expect("imaginary part");
                let p = self.parts_of(ty);
                Self::complex_value(c, p, re, im)
            }
            ExprKind::Unary(op @ (UnaryOp::Neg | UnaryOp::BitNot), inner) if self.types.is_complex(ty) => {
                let v = self.expr(c, inner).expect("value");
                let p = self.parts_of(ty);
                Self::complex_unary(c, p, *op, v)
            }
            ExprKind::Unary(op @ (UnaryOp::Neg | UnaryOp::BitNot), inner) if self.types.is_wide_int(ty) => {
                let v = self.expr(c, inner).expect("value");
                Self::wide_unary(c, *op == UnaryOp::Neg, v)
            }
            ExprKind::Unary(op, inner) => {
                let v = self.expr(c, inner).expect("value");
                let b = c.block();
                match op {
                    UnaryOp::Neg => {
                        if c.f.value_type(v).is_float() {
                            c.f.ins(b).fneg(v)
                        } else {
                            c.f.ins(b).ineg(v)
                        }
                    }
                    UnaryOp::BitNot => c.f.ins(b).bnot(v),
                    UnaryOp::Not => unreachable!("handled above"),
                }
            }
            ExprKind::Binary { op, class: ArithClass::Complex, lhs, rhs } => {
                let operand = |s: &mut Self, c: &mut FnCtx, e: &Expr| {
                    let v = s.expr(c, e).expect("value");
                    if s.types.is_complex(e.type_id()) {
                        complex::Operand::Complex(v)
                    } else {
                        complex::Operand::Real(v)
                    }
                };
                let a = operand(self, c, lhs);
                let b_ = operand(self, c, rhs);
                let p = self.parts_of(ty);
                self.complex_binary(c, p, *op, a, b_)
            }
            ExprKind::Binary { op, class, lhs, rhs } if self.types.is_wide_int(ty) => {
                let a = self.expr(c, lhs).expect("value");
                let b_ = self.expr(c, rhs).expect("value");
                self.wide_binary(c, *op, *class == ArithClass::Signed, a, b_)
            }
            ExprKind::Binary { op, class, lhs, rhs } => {
                let a = self.expr(c, lhs).expect("value");
                let b_ = self.expr(c, rhs).expect("value");
                let b = c.block();
                if *class == ArithClass::Float {
                    let fop = match op {
                        BinaryOp::Add => FloatBinOp::Fadd,
                        BinaryOp::Sub => FloatBinOp::Fsub,
                        BinaryOp::Mul => FloatBinOp::Fmul,
                        BinaryOp::Div => FloatBinOp::Fdiv,
                        _ => unreachable!("sema rejects {op:?} on floats"),
                    };
                    c.f.ins(b).float_binary(fop, a, b_)
                } else {
                    let signed = *class == ArithClass::Signed;
                    let iop = match op {
                        BinaryOp::Add => IntBinOp::Add,
                        BinaryOp::Sub => IntBinOp::Sub,
                        BinaryOp::Mul => IntBinOp::Mul,
                        BinaryOp::Div => {
                            if signed {
                                IntBinOp::Sdiv
                            } else {
                                IntBinOp::Udiv
                            }
                        }
                        BinaryOp::Rem => {
                            if signed {
                                IntBinOp::Srem
                            } else {
                                IntBinOp::Urem
                            }
                        }
                        BinaryOp::Shl => IntBinOp::Shl,
                        BinaryOp::Shr => {
                            if signed {
                                IntBinOp::Sshr
                            } else {
                                IntBinOp::Ushr
                            }
                        }
                        BinaryOp::BitAnd => IntBinOp::And,
                        BinaryOp::BitXor => IntBinOp::Xor,
                        BinaryOp::BitOr => IntBinOp::Or,
                        _ => unreachable!(),
                    };
                    c.f.ins(b).int_binary(iop, a, b_)
                }
            }
            ExprKind::Cmp { op, class, lhs, rhs } => {
                let r = self.compare(c, *op, *class, lhs, rhs);
                let b = c.block();
                c.f.ins(b).cast(CastOp::Zext, r, Type::I32)
            }
            ExprKind::PtrAdd { ptr, index, elem_size, negate } => {
                let p = self.expr(c, ptr).expect("ptr");
                let i = self.expr(c, index).expect("index");
                let b = c.block();
                let mut off = i;
                if *elem_size != 1 {
                    let sz = c.f.ins(b).iconst(Type::I64, *elem_size as i64);
                    off = c.f.ins(b).int_binary(IntBinOp::Mul, off, sz);
                }
                if *negate {
                    off = c.f.ins(b).ineg(off);
                }
                c.f.ins(b).ptr_add(p, off)
            }
            ExprKind::PtrDiff { lhs, rhs, elem_size } => {
                let a = self.expr(c, lhs).expect("ptr");
                let b_ = self.expr(c, rhs).expect("ptr");
                let b = c.block();
                let ai = c.f.ins(b).cast(CastOp::PtrToInt, a, Type::I64);
                let bi = c.f.ins(b).cast(CastOp::PtrToInt, b_, Type::I64);
                let d = c.f.ins(b).int_binary(IntBinOp::Sub, ai, bi);
                if *elem_size == 1 {
                    d
                } else {
                    let sz = c.f.ins(b).iconst(Type::I64, *elem_size as i64);
                    c.f.ins(b).int_binary(IntBinOp::Sdiv, d, sz)
                }
            }
            ExprKind::LogAnd(lhs, rhs) | ExprKind::LogOr(lhs, rhs) => {
                let is_and = matches!(e.kind, ExprKind::LogAnd(..));
                let rhs_b = c.f.create_block();
                let join = c.f.create_block();
                let res = c.f.append_block_param(join, Type::I32);
                // The left operand branches (so a nested `a && b && c`
                // tests each operand once); the short-circuit result comes
                // from a block of its own, which simplify-cfg folds into
                // the edge.
                let short_b = c.f.create_block();
                let b = c.block();
                let short = c.f.ins(b).iconst(Type::I32, i64::from(!is_and));
                if is_and {
                    self.branch_on(c, lhs, rhs_b, short_b);
                } else {
                    self.branch_on(c, lhs, short_b, rhs_b);
                }
                c.f.ins(short_b).br(join, vec![short]);
                c.switch_to(rhs_b);
                let r = self.cond(c, rhs);
                let b = c.block();
                let rz = c.f.ins(b).cast(CastOp::Zext, r, Type::I32);
                c.f.ins(b).br(join, vec![rz]);
                c.switch_to(join);
                res
            }
            ExprKind::Cast(kind, inner) => {
                if *kind == CastKind::ToVoid {
                    self.expr(c, inner);
                    return None;
                }
                let v = self.expr(c, inner).expect("value");
                return Some(self.convert(c, v, inner.ty, e.ty));
            }
            ExprKind::Assign { place, value } => {
                let addr = self.place(c, place);
                if self.types.is_wide_int(ty) {
                    let src = self.expr(c, value).expect("__int128 value");
                    Self::wide_copy(c, addr, src);
                    addr
                } else if self.types.is_complex(ty) {
                    let src = self.expr(c, value).expect("complex value");
                    let p = self.parts_of(ty);
                    Self::complex_copy(c, p, addr, src, place.ty.quals.is_volatile);
                    addr
                } else if self.types.is_record(ty) {
                    let addr = addr;
                    let src = self.expr(c, value).expect("struct address");
                    let (size, _) = self.size_align(ty);
                    let b = c.block();
                    c.f.ins(b).memcpy(addr, src, size);
                    addr
                } else {
                    let v = self.expr(c, value).expect("value");
                    let lv = self.lvalue_at(place, addr);
                    self.store_lv(c, &lv, v)
                }
            }
            ExprKind::CompoundAssign { op, place, rhs, compute_ty } if place.ty.quals.is_atomic => {
                let lv = self.lvalue(c, place);
                self.atomic_compound(c, &lv, *op, place.ty, *compute_ty, rhs)
            }
            ExprKind::CompoundAssign { op, place, rhs, compute_ty } if self.types.is_complex(compute_ty.ty) => self.complex_compound(c, *op, place, rhs, *compute_ty),
            ExprKind::CompoundAssign { op, place, rhs, compute_ty } => {
                // An `__int128` object: its value is its address (wide.rs).
                let wide_place = self.types.is_wide_int(place.type_id());
                let (lv, cur) = if wide_place {
                    (None, self.place(c, place))
                } else {
                    let lv = self.lvalue(c, place);
                    let cur = self.load_lv(c, &lv, Some(place.span));
                    (Some(lv), cur)
                };
                let cur_c = self.convert(c, cur, place.ty, *compute_ty);
                let r = self.expr(c, rhs).expect("value");
                let class = self.class_of(compute_ty.ty);
                let res = self.arith(c, *op, class, cur_c, r);
                let back = self.convert(c, res, *compute_ty, place.ty.unqualified());
                match lv {
                    Some(lv) => self.store_lv(c, &lv, back),
                    None => {
                        Self::wide_copy(c, cur, back);
                        cur
                    }
                }
            }
            ExprKind::PtrCompoundAssign { place, rhs, elem_size, negate } if place.ty.quals.is_atomic => {
                let lv = self.lvalue(c, place);
                let i = self.expr(c, rhs).expect("index");
                Self::atomic_ptr_add(c, &lv, i, *elem_size, *negate).1
            }
            ExprKind::PtrCompoundAssign { place, rhs, elem_size, negate } => {
                let lv = self.lvalue(c, place);
                let cur = self.load_lv(c, &lv, Some(place.span));
                let i = self.expr(c, rhs).expect("index");
                let b = c.block();
                let mut off = i;
                if *elem_size != 1 {
                    let sz = c.f.ins(b).iconst(Type::I64, *elem_size as i64);
                    off = c.f.ins(b).int_binary(IntBinOp::Mul, off, sz);
                }
                if *negate {
                    off = c.f.ins(b).ineg(off);
                }
                let new = c.f.ins(b).ptr_add(cur, off);
                self.store_lv(c, &lv, new)
            }
            ExprKind::IncDec { place, is_inc, is_pre, .. } if self.types.is_complex(place.type_id()) => self.complex_incdec(c, place, *is_inc, *is_pre),
            ExprKind::IncDec { place, is_inc, is_pre, .. } if self.types.is_wide_int(place.type_id()) => {
                let addr = self.place(c, place);
                let (lo, hi) = Self::wide_halves(c, addr);
                let old = Self::wide_value(c, lo, hi);
                let one = Self::wide_const(c, 1);
                let signed = self.class_of(place.type_id()) == ArithClass::Signed;
                let new = self.wide_binary(c, if *is_inc { BinaryOp::Add } else { BinaryOp::Sub }, signed, old, one);
                Self::wide_copy(c, addr, new);
                if *is_pre {
                    new
                } else {
                    old
                }
            }
            ExprKind::IncDec { place, is_inc, is_pre, elem_size } if place.ty.quals.is_atomic => {
                let lv = self.lvalue(c, place);
                self.atomic_incdec(c, &lv, place.ty, *is_inc, *is_pre, *elem_size)
            }
            ExprKind::IncDec { place, is_inc, is_pre, elem_size } => {
                let lv = self.lvalue(c, place);
                let pt = lv.fty;
                let cur = self.load_lv(c, &lv, Some(place.span));
                let b = c.block();
                let new = if pt == Type::Ptr {
                    let delta = if *is_inc { *elem_size as i64 } else { -(*elem_size as i64) };
                    let d = c.f.ins(b).iconst(Type::I64, delta);
                    c.f.ins(b).ptr_add(cur, d)
                } else if pt.is_float() {
                    let one = c.f.ins(b).float_const(pt, 1.0);
                    c.f.ins(b).float_binary(if *is_inc { FloatBinOp::Fadd } else { FloatBinOp::Fsub }, cur, one)
                } else if self.types.int_kind(place.type_id()) == Some(IntKind::Bool) {
                    if *is_inc {
                        c.f.ins(b).iconst(Type::I8, 1)
                    } else {
                        let z = c.f.ins(b).iconst(Type::I8, 0);
                        let is_zero = c.f.ins(b).icmp(IntCC::Eq, cur, z);
                        c.f.ins(b).cast(CastOp::Zext, is_zero, Type::I8)
                    }
                } else {
                    let one = c.f.ins(b).iconst(pt, 1);
                    c.f.ins(b).int_binary(if *is_inc { IntBinOp::Add } else { IntBinOp::Sub }, cur, one)
                };
                let new = self.store_lv(c, &lv, new);
                if *is_pre {
                    new
                } else {
                    cur
                }
            }
            ExprKind::Call { callee, args, fn_ty } => {
                let extra: Vec<TypeId> = args.iter().skip(fn_ty.params.len()).map(Expr::type_id).collect();
                let fabi = self.fn_abi(fn_ty, &extra);
                if fabi.aggregates {
                    self.stats.aggregates_by_value += 1;
                }
                let mut argv = Vec::with_capacity(fabi.sig.params.len() + extra.len());
                // A memory return value is written to a fresh temporary
                // (never directly to the destination, which the callee
                // might also read through an argument).
                let ret_size = if self.is_mem(ty) { self.size_align(ty) } else { (0, 1) };
                let ret_tmp = match &fabi.ret {
                    RetPass::Sret => Some(c.new_slot(ret_size.0.max(1), ret_size.1.max(1))),
                    // Register pieces are stored as whole eightbytes.
                    RetPass::Regs(_) => Some(c.new_slot(ret_size.0.next_multiple_of(8).max(1), ret_size.1.max(1))),
                    RetPass::Void | RetPass::Scalar => None,
                };
                if fabi.ret == RetPass::Sret {
                    let b = c.block();
                    argv.push(c.slot_addr(b, ret_tmp.expect("sret temporary")));
                }
                for (a, pass) in args.iter().zip(&fabi.args) {
                    let v = self.expr(c, a).expect("argument value");
                    match pass {
                        ArgPass::Scalar => argv.push(v),
                        // The union's first member (`v` is its address).
                        ArgPass::First(t) => {
                            let b = c.block();
                            argv.push(c.f.ins(b).load(*t, v, 0));
                        }
                        ArgPass::Regs(pieces) => argv.extend(self.load_pieces(c, v, pieces)),
                        ArgPass::Memory => {
                            // The backend copies whole eightbytes: pad the
                            // source when the object is not a multiple of 8.
                            let size = self.size_align(a.type_id()).0;
                            if size % 8 == 0 {
                                argv.push(v);
                            } else {
                                let tmp = c.new_slot(size.next_multiple_of(8), 8);
                                let b = c.block();
                                let t = c.slot_addr(b, tmp);
                                c.f.ins(b).memcpy(t, v, size);
                                argv.push(t);
                            }
                        }
                    }
                }
                let ret = fabi.sig.ret;
                let ret2 = fabi.sig.ret2;
                // Direct call when the callee is a known function (unless
                // this call site needs its own signature).
                // A declaration made another name of a symbol by an `asm`
                // label (G11) may give the function another type: called
                // directly only when the signatures agree.
                let direct = match &callee.kind {
                    ExprKind::Decay(inner) => match &inner.kind {
                        ExprKind::FuncRef(f) => Some((self.func_refs[f.0 as usize], self.hir.functions[f.0 as usize].same_as.is_some())),
                        _ => None,
                    },
                    _ => None,
                };
                let r = match direct {
                    Some((fr, merged)) if !fabi.call_site_sig && (!merged || self.module.func(fr).sig == fabi.sig) => {
                        let b = c.block();
                        let r = c.f.ins(b).call(fr, argv, ret);
                        if self.module.func(fr).sym.noreturn {
                            // The call does not return (§24): the code after it
                            // is unreachable (a fresh block, removed later).
                            c.f.ins(b).unreachable();
                            c.cur = None;
                        }
                        r
                    }
                    _ => {
                        let fv = self.expr(c, callee).expect("function pointer");
                        let sr = c.f.import_signature(fabi.sig.clone());
                        let b = c.block();
                        c.f.ins(b).call_indirect(sr, fv, argv, ret)
                    }
                };
                return match (&fabi.ret, ret_tmp) {
                    (RetPass::Regs(pieces), Some(tmp)) => {
                        let b = c.block();
                        let second = ret2.map(|t| c.f.ins(b).result2(r.expect("first result"), t));
                        let addr = c.slot_addr(b, tmp);
                        let vals = r.into_iter().chain(second);
                        for (p, v) in pieces.iter().zip(vals) {
                            c.f.ins(b).store(v, addr, p.offset as i32);
                        }
                        Some(addr)
                    }
                    (RetPass::Sret, Some(tmp)) => {
                        let b = c.block();
                        Some(c.slot_addr(b, tmp))
                    }
                    _ => r,
                };
            }
            ExprKind::Cond(cond, a, b_) => {
                let then_b = c.f.create_block();
                let else_b = c.f.create_block();
                let join = c.f.create_block();
                let is_void = self.types.is_void(ty);
                // A struct-valued conditional yields the address of the
                // selected operand.
                let res = if is_void {
                    None
                } else {
                    let t = if self.is_mem(ty) { Type::Ptr } else { self.fir_type(ty) };
                    Some(c.f.append_block_param(join, t))
                };
                self.branch_on(c, cond, then_b, else_b);
                c.switch_to(then_b);
                let av = self.expr(c, a);
                if let Some(bb) = c.cur {
                    c.f.ins(bb).br(join, av.into_iter().collect());
                    c.cur = None;
                }
                c.switch_to(else_b);
                let bv = self.expr(c, b_);
                if let Some(bb) = c.cur {
                    c.f.ins(bb).br(join, bv.into_iter().collect());
                    c.cur = None;
                }
                c.switch_to(join);
                return res;
            }
            ExprKind::Comma(a, b_) => {
                self.expr(c, a);
                return self.expr(c, b_);
            }
            ExprKind::StmtExpr { body, value } => {
                // GNU statement expression: the statements, then the value.
                self.stmt(c, body);
                return value.as_ref().and_then(|v| self.expr(c, v));
            }
            ExprKind::VaStart(ap) => {
                self.stats.stdarg += 1;
                let p = self.expr(c, ap).expect("va_list pointer");
                let b = c.block();
                c.f.ins(b).va_start(p);
                return None;
            }
            ExprKind::VaArg(ap) => self.va_arg(c, ap, ty),
            ExprKind::Builtin { op, args } => return self.builtin(c, *op, args),
            ExprKind::Atomic { op, args, order, failure, size, pointer } => return self.atomic(c, *op, args, *order, *failure, *size, *pointer),
            ExprKind::Overflow { op, lhs, rhs, dest, result } => self.overflow(c, *op, lhs, rhs, dest.as_deref(), *result),
        })
    }

    /// `va_arg(ap, T)` per the x86-64 SysV ABI (psABI §3.5.7): from the
    /// register save area while the argument's registers are left, else
    /// from the overflow (stack) area. A struct's value is its address.
    fn va_arg(&mut self, c: &mut FnCtx, ap: &Expr, ty: TypeId) -> Value {
        self.stats.stdarg += 1;
        let ap = self.expr(c, ap).expect("va_list pointer");
        let (size, align) = self.size_align(ty);
        let record = self.is_mem(ty);
        // `long double` (class X87) and aggregates containing one: always
        // in memory, 16-byte aligned.
        let x87 = !record && self.fir_type(ty) == Type::F80;
        debug_assert!(align <= 16, "FRC has no over-aligned types");
        // The eightbytes in registers (None: passed in memory).
        let pieces: Option<Vec<abi::Piece>> = if record {
            match abi::classify(&self.types, ty) {
                Some(abi::AggClass::Regs(classes)) => Some(abi::pieces(&classes, size)),
                _ => None,
            }
        } else if x87 {
            None
        } else {
            let t = self.fir_type(ty);
            Some(vec![abi::Piece { ty: if t.is_float() { t } else { Type::I64 }, offset: 0, bytes: size as u32 }])
        };
        let b = c.block();
        let join = c.f.create_block();
        let addr = c.f.append_block_param(join, Type::Ptr);
        let in_mem = c.f.create_block();
        if let Some(pieces) = &pieces {
            let ngp = pieces.iter().filter(|p| !p.ty.is_float()).count() as i64;
            let nfp = pieces.iter().filter(|p| p.ty.is_float()).count() as i64;
            let in_regs = c.f.create_block();
            let gp = c.f.ins(b).load(Type::I32, ap, 0);
            let fp = c.f.ins(b).load(Type::I32, ap, 4);
            let mut fits = None;
            for (n, cur, limit, step) in [(ngp, gp, 48, 8), (nfp, fp, 176, 16)] {
                if n > 0 {
                    let max = c.f.ins(b).iconst(Type::I32, limit - step * n);
                    let ok = c.f.ins(b).icmp(IntCC::Ule, cur, max);
                    fits = Some(match fits {
                        Some(prev) => c.f.ins(b).int_binary(IntBinOp::And, prev, ok),
                        None => ok,
                    });
                }
            }
            match fits {
                Some(cond) => c.f.ins(b).condbr(cond, in_regs, vec![], in_mem, vec![]),
                None => c.f.ins(b).br(in_regs, vec![]),
            }
            // Registers: the save area holds rdi..r9 at 0..48 and
            // xmm0..xmm7 at 48..176 (16 bytes each).
            let r = in_regs;
            let save = c.f.ins(r).load(Type::Ptr, ap, 16);
            let gp64 = c.f.ins(r).cast(CastOp::Zext, gp, Type::I64);
            let fp64 = c.f.ins(r).cast(CastOp::Zext, fp, Type::I64);
            let result = if record {
                let tmp = c.new_slot(size.next_multiple_of(8).max(1), align.max(8));
                let t = c.slot_addr(r, tmp);
                let (mut ki, mut kf) = (0i64, 0i64);
                for p in pieces {
                    let off = if p.ty.is_float() {
                        kf += 1;
                        let k = c.f.ins(r).iconst(Type::I64, 16 * (kf - 1));
                        c.f.ins(r).int_binary(IntBinOp::Add, fp64, k)
                    } else {
                        ki += 1;
                        let k = c.f.ins(r).iconst(Type::I64, 8 * (ki - 1));
                        c.f.ins(r).int_binary(IntBinOp::Add, gp64, k)
                    };
                    let src = c.f.ins(r).ptr_add(save, off);
                    let v = c.f.ins(r).load(p.ty, src, 0);
                    c.f.ins(r).store(v, t, p.offset as i32);
                }
                t
            } else if pieces[0].ty.is_float() {
                c.f.ins(r).ptr_add(save, fp64)
            } else {
                c.f.ins(r).ptr_add(save, gp64)
            };
            for (n, cur, off, step) in [(ngp, gp, 0, 8), (nfp, fp, 4, 16)] {
                if n > 0 {
                    let k = c.f.ins(r).iconst(Type::I32, step * n);
                    let next = c.f.ins(r).int_binary(IntBinOp::Add, cur, k);
                    c.f.ins(r).store(next, ap, off);
                }
            }
            c.f.ins(r).br(join, vec![result]);
        } else {
            c.f.ins(b).br(in_mem, vec![]);
        }
        // Memory: the next eightbytes of the caller's argument area (a
        // 16-byte aligned type at the next multiple of 16).
        let m = in_mem;
        let mut overflow = c.f.ins(m).load(Type::Ptr, ap, 8);
        if align > 8 {
            let as_int = c.f.ins(m).cast(CastOp::PtrToInt, overflow, Type::I64);
            let k15 = c.f.ins(m).iconst(Type::I64, 15);
            let up = c.f.ins(m).int_binary(IntBinOp::Add, as_int, k15);
            let mask = c.f.ins(m).iconst(Type::I64, -16);
            let aligned = c.f.ins(m).int_binary(IntBinOp::And, up, mask);
            overflow = c.f.ins(m).cast(CastOp::IntToPtr, aligned, Type::Ptr);
        }
        let step = c.f.ins(m).iconst(Type::I64, size.next_multiple_of(8) as i64);
        let next = c.f.ins(m).ptr_add(overflow, step);
        c.f.ins(m).store(next, ap, 8);
        c.f.ins(m).br(join, vec![overflow]);
        c.switch_to(join);
        if record {
            addr
        } else {
            let t = self.fir_type(ty);
            c.f.ins(join).load(t, addr, 0)
        }
    }

    /// Resolve an lvalue expression to its address and access properties.
    fn lvalue(&mut self, c: &mut FnCtx, place: &Expr) -> LVal {
        let addr = self.place(c, place);
        self.lvalue_at(place, addr)
    }

    /// The access properties of lvalue `place`, whose address is `addr`.
    fn lvalue_at(&self, place: &Expr, addr: Value) -> LVal {
        let fty = self.fir_type(place.type_id());
        let bit = place.bitfield();
        let typed = matches!(fty, Type::I16 | Type::I32 | Type::I64 | Type::F32 | Type::F64 | Type::Ptr) && bit.is_none() && !self.union_in_path(place);
        LVal { addr, fty, volatile: place.ty.quals.is_volatile, atomic: place.ty.quals.is_atomic, bit, typed }
    }

    /// Does the expression contain a member access of a union (anywhere,
    /// conservatively)? C allows reading another member of a union than
    /// the one last written when the access goes through the union, so
    /// such accesses get no type-based alias information.
    fn union_in_path(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Member { base, .. } => matches!(self.types.kind(base.type_id()), TypeKind::Record(r) if self.types.record(*r).is_union) || self.union_in_path(base),
            ExprKind::Deref(p) | ExprKind::Load(p) | ExprKind::AddrOf(p) | ExprKind::Decay(p) | ExprKind::Cast(_, p) | ExprKind::Unary(_, p) => self.union_in_path(p),
            ExprKind::PtrAdd { ptr, index, .. } => self.union_in_path(ptr) || self.union_in_path(index),
            ExprKind::Binary { lhs, rhs, .. } | ExprKind::Cmp { lhs, rhs, .. } | ExprKind::PtrDiff { lhs, rhs, .. } | ExprKind::LogAnd(lhs, rhs) | ExprKind::LogOr(lhs, rhs) | ExprKind::Comma(lhs, rhs) | ExprKind::MakeComplex(lhs, rhs) => self.union_in_path(lhs) || self.union_in_path(rhs),
            ExprKind::Cond(a, b, x) => self.union_in_path(a) || self.union_in_path(b) || self.union_in_path(x),
            ExprKind::Assign { place, value } => self.union_in_path(place) || self.union_in_path(value),
            ExprKind::CompoundAssign { place, rhs, .. } | ExprKind::PtrCompoundAssign { place, rhs, .. } => self.union_in_path(place) || self.union_in_path(rhs),
            ExprKind::IncDec { place, .. } => self.union_in_path(place),
            ExprKind::Call { callee, args, .. } => self.union_in_path(callee) || args.iter().any(|a| self.union_in_path(a)),
            ExprKind::VaStart(p) | ExprKind::VaArg(p) => self.union_in_path(p),
            ExprKind::StmtExpr { value, .. } => value.as_ref().is_some_and(|v| self.union_in_path(v)),
            ExprKind::Builtin { args, .. } | ExprKind::Atomic { args, .. } => args.iter().any(|a| self.union_in_path(a)),
            ExprKind::Overflow { lhs, rhs, dest, .. } => self.union_in_path(lhs) || self.union_in_path(rhs) || dest.as_ref().is_some_and(|d| self.union_in_path(d)),
            ExprKind::IntConst(_) | ExprKind::FloatConst(_) | ExprKind::LongDoubleConst(_) | ExprKind::StringLit(_) | ExprKind::Local(_) | ExprKind::Global(_) | ExprKind::FuncRef(_) | ExprKind::CompoundLiteral { .. } => false,
        }
    }

    /// Read an lvalue; `loc` is recorded as debug info on the load.
    fn load_lv(&mut self, c: &mut FnCtx, lv: &LVal, loc: Option<frc_diagnostics::Span>) -> Value {
        if lv.atomic {
            return Self::atomic_load_lv(c, lv);
        }
        let b = c.block();
        if let Some(bf) = lv.bit.filter(|bf| Self::unit_type(*bf) != lv.fty) {
            // A bit-field of a packed record read through a window of
            // another size than its type (docs/COMPAT_AUDIT.md §20).
            let ut = Self::unit_type(bf);
            let u = c.f.ins(b).load_volatile(ut, lv.addr, 0, lv.volatile);
            let x = Self::extract_bits(c, b, u, ut, bf);
            return Self::resize_int(c, b, x, ut, lv.fty, bf.signed);
        }
        let v = c.f.ins(b).load_volatile(lv.fty, lv.addr, 0, lv.volatile);
        if let frc_ir::ValueDef::Inst(inst) = c.f.value_def(v) {
            if let Some(span) = loc {
                c.f.inst_locs.insert(inst, frc_ir::SourceLoc { file: span.file.0, start: span.start, end: span.end });
            }
            if lv.typed {
                c.f.typed_accesses.insert(inst);
            }
        }
        match lv.bit {
            Some(bf) => Self::extract_bits(c, b, v, lv.fty, bf),
            None => v,
        }
    }

    /// Write an lvalue; returns the value of the assignment expression (for
    /// bit-fields: the value actually stored, truncated to the width).
    fn store_lv(&mut self, c: &mut FnCtx, lv: &LVal, v: Value) -> Value {
        if lv.atomic {
            Self::atomic_store_lv(c, lv, v);
            return v;
        }
        let b = c.block();
        let Some(bf) = lv.bit else {
            let st = c.f.ins(b).store_volatile(v, lv.addr, 0, lv.volatile);
            if lv.typed {
                c.f.typed_accesses.insert(st);
            }
            return v;
        };
        let t = Self::unit_type(bf);
        let v = Self::resize_int(c, b, v, lv.fty, t, false);
        let bits = t.bits();
        if bf.width == bits {
            c.f.ins(b).store_volatile(v, lv.addr, 0, lv.volatile);
            return Self::resize_int(c, b, v, t, lv.fty, bf.signed);
        }
        let low_mask: i64 = ((1u64 << bf.width) - 1) as i64;
        let unit = c.f.ins(b).load_volatile(t, lv.addr, 0, lv.volatile);
        let keep = c.f.ins(b).iconst(t, !(low_mask << bf.shift));
        let cleared = c.f.ins(b).int_binary(IntBinOp::And, unit, keep);
        let m = c.f.ins(b).iconst(t, low_mask);
        let vm = c.f.ins(b).int_binary(IntBinOp::And, v, m);
        let sh = c.f.ins(b).iconst(t, i64::from(bf.shift));
        let placed = c.f.ins(b).int_binary(IntBinOp::Shl, vm, sh);
        let new = c.f.ins(b).int_binary(IntBinOp::Or, cleared, placed);
        c.f.ins(b).store_volatile(new, lv.addr, 0, lv.volatile);
        // Value of the assignment: the stored bits, re-extended.
        let back = c.f.ins(b).int_binary(IntBinOp::Shl, vm, sh);
        let x = Self::extract_bits(c, b, back, t, bf);
        Self::resize_int(c, b, x, t, lv.fty, bf.signed)
    }

    /// The integer type of a bit-field's access unit.
    fn unit_type(bf: BitField) -> Type {
        match bf.unit {
            1 => Type::I8,
            2 => Type::I16,
            4 => Type::I32,
            _ => Type::I64,
        }
    }

    /// Convert an integer between the unit and field types of a bit-field
    /// (no instruction when they are the same type).
    fn resize_int(c: &mut FnCtx, b: Block, v: Value, from: Type, to: Type, signed: bool) -> Value {
        match from.bits().cmp(&to.bits()) {
            std::cmp::Ordering::Equal => v,
            std::cmp::Ordering::Greater => c.f.ins(b).cast(CastOp::Trunc, v, to),
            std::cmp::Ordering::Less => c.f.ins(b).cast(if signed { CastOp::Sext } else { CastOp::Zext }, v, to),
        }
    }

    /// Extract a bit-field from its storage unit value `u`.
    fn extract_bits(c: &mut FnCtx, b: Block, u: Value, t: Type, bf: BitField) -> Value {
        let bits = t.bits();
        if bf.width == bits {
            return u;
        }
        if bf.signed {
            let l = c.f.ins(b).iconst(t, i64::from(bits - bf.shift - bf.width));
            let up = c.f.ins(b).int_binary(IntBinOp::Shl, u, l);
            let r = c.f.ins(b).iconst(t, i64::from(bits - bf.width));
            c.f.ins(b).int_binary(IntBinOp::Sshr, up, r)
        } else {
            let s = c.f.ins(b).iconst(t, i64::from(bf.shift));
            let down = c.f.ins(b).int_binary(IntBinOp::Ushr, u, s);
            let m = c.f.ins(b).iconst(t, ((1u64 << bf.width) - 1) as i64);
            c.f.ins(b).int_binary(IntBinOp::And, down, m)
        }
    }

    fn class_of(&self, t: TypeId) -> ArithClass {
        match self.types.kind(t) {
            TypeKind::Int(k) if k.is_signed() => ArithClass::Signed,
            TypeKind::Int(_) => ArithClass::Unsigned,
            TypeKind::Float(_) => ArithClass::Float,
            TypeKind::Complex(_) => ArithClass::Complex,
            _ => ArithClass::Unsigned,
        }
    }

    fn arith(&mut self, c: &mut FnCtx, op: BinaryOp, class: ArithClass, a: Value, b_: Value) -> Value {
        // An integer value that is an address: `__int128` (wide.rs).
        if class != ArithClass::Float && c.f.value_type(a) == Type::Ptr {
            return self.wide_binary(c, op, class == ArithClass::Signed, a, b_);
        }
        let b = c.block();
        if class == ArithClass::Float {
            let fop = match op {
                BinaryOp::Add => FloatBinOp::Fadd,
                BinaryOp::Sub => FloatBinOp::Fsub,
                BinaryOp::Mul => FloatBinOp::Fmul,
                BinaryOp::Div => FloatBinOp::Fdiv,
                _ => unreachable!(),
            };
            return c.f.ins(b).float_binary(fop, a, b_);
        }
        let signed = class == ArithClass::Signed;
        let iop = match op {
            BinaryOp::Add => IntBinOp::Add,
            BinaryOp::Sub => IntBinOp::Sub,
            BinaryOp::Mul => IntBinOp::Mul,
            BinaryOp::Div => {
                if signed {
                    IntBinOp::Sdiv
                } else {
                    IntBinOp::Udiv
                }
            }
            BinaryOp::Rem => {
                if signed {
                    IntBinOp::Srem
                } else {
                    IntBinOp::Urem
                }
            }
            BinaryOp::Shl => IntBinOp::Shl,
            BinaryOp::Shr => {
                if signed {
                    IntBinOp::Sshr
                } else {
                    IntBinOp::Ushr
                }
            }
            BinaryOp::BitAnd => IntBinOp::And,
            BinaryOp::BitXor => IntBinOp::Xor,
            BinaryOp::BitOr => IntBinOp::Or,
            _ => unreachable!(),
        };
        c.f.ins(b).int_binary(iop, a, b_)
    }

    /// Convert a value between two scalar C types.
    fn convert(&mut self, c: &mut FnCtx, v: Value, from: QualType, to: QualType) -> Value {
        let (fk, tk) = (self.types.kind(from.ty).clone(), self.types.kind(to.ty).clone());
        if self.types.is_void(to.ty) {
            return v;
        }
        // A complex type on either side: its value is an address
        // (complex.rs; before `__int128`, which it converts through the
        // part type).
        if self.types.is_complex(from.ty) || self.types.is_complex(to.ty) {
            return self.convert_complex(c, v, from, to);
        }
        // `__int128` on either side: its value is an address (wide.rs).
        if self.types.is_wide_int(from.ty) || self.types.is_wide_int(to.ty) {
            return self.convert_wide(c, v, from.ty, to.ty);
        }
        let from_t = c.f.value_type(v);
        let to_t = self.fir_type(to.ty);
        let b = c.block();
        match (&fk, &tk) {
            (_, TypeKind::Int(IntKind::Bool)) => {
                let nz = if from_t.is_float() {
                    let z = c.f.ins(b).float_const(from_t, 0.0);
                    c.f.ins(b).fcmp(FloatCC::Ne, v, z)
                } else if from_t == Type::I1 {
                    v
                } else {
                    let z = c.f.ins(b).iconst(from_t, 0);
                    c.f.ins(b).icmp(IntCC::Ne, v, z)
                };
                c.f.ins(b).cast(CastOp::Zext, nz, Type::I8)
            }
            (TypeKind::Int(fk_), TypeKind::Int(_)) => {
                if from_t == to_t {
                    v
                } else if to_t.bits() > from_t.bits() {
                    let op = if fk_.is_signed() && *fk_ != IntKind::Bool { CastOp::Sext } else { CastOp::Zext };
                    c.f.ins(b).cast(op, v, to_t)
                } else {
                    c.f.ins(b).cast(CastOp::Trunc, v, to_t)
                }
            }
            (TypeKind::Int(fk_), TypeKind::Float(_)) => {
                // Narrow ints are widened first (Cranelift converts 32/64-bit).
                let mut x = v;
                if from_t.bits() < 32 {
                    let op = if fk_.is_signed() && *fk_ != IntKind::Bool { CastOp::Sext } else { CastOp::Zext };
                    x = c.f.ins(b).cast(op, x, Type::I32);
                }
                let op = if fk_.is_signed() && *fk_ != IntKind::Bool { CastOp::Sitofp } else { CastOp::Uitofp };
                c.f.ins(b).cast(op, x, to_t)
            }
            (TypeKind::Float(_), TypeKind::Int(tk_)) => {
                // Convert to at least 32 bits, then narrow.
                let wide = if to_t.bits() < 32 { Type::I32 } else { to_t };
                let op = if tk_.is_signed() { CastOp::Fptosi } else { CastOp::Fptoui };
                let x = c.f.ins(b).cast(op, v, wide);
                if wide != to_t {
                    c.f.ins(b).cast(CastOp::Trunc, x, to_t)
                } else {
                    x
                }
            }
            (TypeKind::Float(_), TypeKind::Float(_)) => {
                if from_t == to_t {
                    v
                } else if to_t.bits() > from_t.bits() {
                    c.f.ins(b).cast(CastOp::Fpromote, v, to_t)
                } else {
                    c.f.ins(b).cast(CastOp::Fdemote, v, to_t)
                }
            }
            (TypeKind::Pointer(_) | TypeKind::Array(..) | TypeKind::Function(_), TypeKind::Int(_)) => {
                let i = c.f.ins(b).cast(CastOp::PtrToInt, v, Type::I64);
                if to_t == Type::I64 {
                    i
                } else {
                    c.f.ins(b).cast(CastOp::Trunc, i, to_t)
                }
            }
            (TypeKind::Int(fk_), TypeKind::Pointer(_)) => {
                let mut x = v;
                if from_t != Type::I64 {
                    let op = if fk_.is_signed() { CastOp::Sext } else { CastOp::Zext };
                    x = c.f.ins(b).cast(op, x, Type::I64);
                }
                c.f.ins(b).cast(CastOp::IntToPtr, x, Type::Ptr)
            }
            (TypeKind::Pointer(_) | TypeKind::Array(..) | TypeKind::Function(_), TypeKind::Pointer(_)) => v,
            _ => panic!("unsupported conversion {fk:?} -> {tk:?}"),
        }
    }
}

#[cfg(test)]
mod tests;

/// The FIR symbol attributes of a HIR function or object.
/// Can control reach a `ret`, or block `end`, from the entry of `f`? A
/// conditional branch or `switch` on a constant (an `iconst`, or a
/// comparison of two) takes only the edge it would take.
fn returns(f: &frc_ir::Function, end: Option<frc_ir::Block>) -> bool {
    let mut consts: std::collections::HashMap<Value, i64> = std::collections::HashMap::new();
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            let d = f.inst(i);
            let Some(r) = d.result else { continue };
            match &d.kind {
                frc_ir::InstKind::Iconst(v) => {
                    consts.insert(r, *v);
                }
                frc_ir::InstKind::Icmp { cc, lhs, rhs } => {
                    if let (Some(&x), Some(&y)) = (consts.get(lhs), consts.get(rhs)) {
                        consts.insert(r, i64::from(cc.evaluate(x, y)));
                    }
                }
                _ => {}
            }
        }
    }
    let Some(entry) = f.entry() else { return false };
    let mut seen = std::collections::HashSet::new();
    let mut work = vec![entry];
    while let Some(b) = work.pop() {
        if Some(b) == end {
            return true;
        }
        if !seen.insert(b) {
            continue;
        }
        match f.terminator(b) {
            Some(frc_ir::Terminator::Ret(_) | frc_ir::Terminator::Ret2(..)) => return true,
            Some(frc_ir::Terminator::CondBr { cond, then, els, .. }) => match consts.get(cond) {
                Some(0) => work.push(*els),
                Some(_) => work.push(*then),
                None => work.extend([*then, *els]),
            },
            Some(frc_ir::Terminator::Switch { value, default, cases }) => match consts.get(value) {
                Some(v) => work.push(cases.iter().find(|(c, _)| c == v).map_or(*default, |&(_, t)| t)),
                None => work.extend(std::iter::once(*default).chain(cases.iter().map(|&(_, t)| t))),
            },
            Some(t) => work.extend(t.successors()),
            None => {}
        }
    }
    false
}

fn fir_sym(s: &hir::SymAttrs) -> frc_ir::SymAttrs {
    frc_ir::SymAttrs {
        weak: s.weak,
        visibility: match s.visibility {
            None | Some(hir::Visibility::Default) => frc_ir::Visibility::Default,
            Some(hir::Visibility::Hidden) => frc_ir::Visibility::Hidden,
            Some(hir::Visibility::Protected) => frc_ir::Visibility::Protected,
            Some(hir::Visibility::Internal) => frc_ir::Visibility::Internal,
        },
        section: s.section.clone(),
        // Constructors and destructors are referenced by the arrays.
        used: s.used || s.ctor.is_some() || s.dtor.is_some(),
        noreturn: s.noreturn,
        inline: if s.noinline {
            frc_ir::InlineHint::Never
        } else if s.always_inline {
            frc_ir::InlineHint::Always
        } else {
            frc_ir::InlineHint::Default
        },
        effect: match s.effect {
            None => frc_ir::CallEffect::Any,
            Some(hir::Effect::Pure) => frc_ir::CallEffect::ReadOnly,
            Some(hir::Effect::Const) => frc_ir::CallEffect::None,
        },
    }
}

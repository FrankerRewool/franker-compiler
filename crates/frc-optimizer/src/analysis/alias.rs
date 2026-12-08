//! Pointer provenance, escape analysis of stack slots and alias queries.
//!
//! Every pointer value is traced to its *base*: a stack slot, a global, or
//! unknown (a parameter, a loaded pointer, a call result, an integer cast
//! to a pointer). Pointer arithmetic keeps the base (C forbids leaving an
//! object by arithmetic) and a constant byte offset when it is known.
//!
//! **Type-based aliasing.** A load or store in `Function::typed_accesses`
//! accesses an object through an lvalue of its own scalar type (irgen marks
//! them: no character type, no bit-field, no union on the path). By C11
//! 6.5p7 two such accesses of different FIR types do not alias, whatever
//! their pointers are. Every other access (`memcpy`, accesses made by
//! passes, character accesses) may alias anything of any type.
//! `FRCC_DISABLE_PASSES=tbaa` (like gcc's `-fno-strict-aliasing`) drops
//! the information before optimization.
//!
//! A stack slot **escapes** when a pointer into it is used for anything
//! but addressing a load, a store, a `memcpy`/`memset`, further pointer
//! arithmetic or a comparison: stored to memory, passed to a call,
//! returned, passed to a block, converted to an integer, selected. A slot
//! that does not escape can only be accessed through pointers this
//! analysis sees, so an unknown pointer and a call never touch it.

use frc_ir::{Block, Function, GlobalRef, Inst, InstKind, Module, StackSlot, Type, Value, ValueDef};

/// What a pointer points into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Base {
    Slot(StackSlot),
    Global(GlobalRef),
    Unknown,
}

/// A pointer: its base and, when known, the byte offset from the start of
/// the base object. For an unknown base, `root` is the pointer value the
/// pointer is derived from by constant offsets (a parameter, a loaded
/// pointer, …) and `offset` is relative to it: two accesses through the
/// same root at disjoint offsets do not overlap, whatever the root points
/// to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ptr {
    pub base: Base,
    pub offset: Option<i64>,
    pub root: Option<Value>,
}

/// A memory range: `size` bytes at `offset` in `base`, and the type of
/// the access when type-based alias analysis applies to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loc {
    pub base: Base,
    pub offset: Option<i64>,
    pub size: u64,
    pub ty: Option<Type>,
    /// Root of an unknown base (see [`Ptr`]).
    pub root: Option<Value>,
}

/// What an instruction does to memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    None,
    Read(Loc),
    Write(Loc),
    /// `memcpy`: writes the first, reads the second.
    Copy(Loc, Loc),
    /// A call: reads and writes everything a call can reach.
    Call,
    /// A call of a GNU `pure` function: reads everything a call can
    /// reach, writes nothing (a `const` function's call is `None`).
    CallRead,
    /// Volatile access: ordered with respect to every other memory access.
    Barrier,
}

/// Result of the analysis for one function.
///
/// What it needs of the module (whether a global is constant, its size,
/// the memory effect of a callee) is read from the module when asked, not
/// copied: copying three module-sized tables for every function made
/// `cse` and `sroa` quadratic in the number of functions
/// (`docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md` §5.2, C2). Function passes
/// see an unchanging module while they run (`PassManager::run_functions`).
#[derive(Clone)]
pub struct Alias<'m> {
    /// Per value index; `None` for values that are not tracked pointers.
    ptrs: Vec<Option<Ptr>>,
    escaped: Vec<bool>,
    slot_sizes: Vec<u64>,
    /// Constness and sizes of globals, and the memory effect of a call of
    /// each function (§24).
    module: &'m Module,
}

impl std::fmt::Debug for Alias<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Alias").field("ptrs", &self.ptrs).field("escaped", &self.escaped).field("slot_sizes", &self.slot_sizes).finish_non_exhaustive()
    }
}

/// The constant an integer value is defined to, if any.
pub fn const_value(f: &Function, v: Value) -> Option<i64> {
    match f.value_def(v) {
        ValueDef::Inst(i) => match f.inst(i).kind {
            InstKind::Iconst(c) => Some(c),
            _ => None,
        },
        ValueDef::Param(..) => None,
    }
}

impl<'m> Alias<'m> {
    pub fn compute(f: &Function, m: &'m Module) -> Self {
        let mut a = Alias {
            ptrs: vec![None; f.values.len()],
            escaped: vec![false; f.stack_slots.len()],
            slot_sizes: f.stack_slots.iter().map(|s| s.size).collect(),
            module: m,
        };
        // Definitions dominate their uses, so reverse post-order sees the
        // operand pointers of `ptr_add` first (block parameters are
        // unknown pointers anyway).
        for b in frc_ir::cfg::reverse_postorder(f) {
            for &i in &f.block(b).insts {
                let d = f.inst(i);
                let Some(r) = d.result else { continue };
                let p = match &d.kind {
                    InstKind::StackAddr(s) => Some(Ptr { base: Base::Slot(*s), offset: Some(0), root: None }),
                    InstKind::GlobalAddr(g) => Some(Ptr { base: Base::Global(*g), offset: Some(0), root: None }),
                    InstKind::PtrAdd { ptr, offset } => {
                        let base = a.ptr(*ptr);
                        let off = match (base.offset, const_value(f, *offset)) {
                            (Some(x), Some(c)) => x.checked_add(c),
                            _ => None,
                        };
                        Some(Ptr { base: base.base, offset: off, root: base.root })
                    }
                    _ => None,
                };
                a.ptrs[r.index()] = p;
            }
        }
        // Escapes.
        let escape = |a: &mut Alias<'_>, v: Value| {
            if let Some(Ptr { base: Base::Slot(s), .. }) = a.ptrs[v.index()] {
                a.escaped[s.index()] = true;
            }
        };
        for &b in &f.layout {
            for &i in &f.block(b).insts {
                match &f.inst(i).kind {
                    InstKind::Load { .. } | InstKind::PtrAdd { .. } | InstKind::Icmp { .. } | InstKind::Memcpy { .. } | InstKind::Memset { .. } | InstKind::VaStart { .. } | InstKind::StackAddr(_) | InstKind::GlobalAddr(_) => {}
                    InstKind::Store { value, .. } => escape(&mut a, *value),
                    kind => {
                        for op in kind.operands() {
                            escape(&mut a, op);
                        }
                    }
                }
            }
            if let Some(t) = f.terminator(b) {
                for op in t.operands() {
                    escape(&mut a, op);
                }
            }
        }
        // Casts of slot pointers to integers are covered above (operands of
        // `Cast`); the results of `inttoptr` are unknown pointers.
        a
    }

    /// Provenance of a pointer value.
    pub fn ptr(&self, v: Value) -> Ptr {
        self.ptrs.get(v.index()).copied().flatten().unwrap_or(Ptr { base: Base::Unknown, offset: Some(0), root: Some(v) })
    }

    /// The range accessed by a load or store of `size` bytes at `ptr + offset`.
    pub fn loc(&self, ptr: Value, offset: i32, size: u64) -> Loc {
        let p = self.ptr(ptr);
        Loc { base: p.base, offset: p.offset.and_then(|o| o.checked_add(i64::from(offset))), size, ty: None, root: p.root }
    }

    /// The range a load or store accesses, with its type when the access is
    /// typed (`Function::typed_accesses`).
    pub fn access_loc(&self, f: &Function, inst: Inst) -> Option<Loc> {
        match self.effect(f, inst) {
            Effect::Read(l) | Effect::Write(l) => Some(l),
            _ => None,
        }
    }

    pub fn escaped(&self, s: StackSlot) -> bool {
        self.escaped[s.index()]
    }

    /// Can the two ranges overlap?
    pub fn may_alias(&self, a: &Loc, b: &Loc) -> bool {
        if let (Some(x), Some(y)) = (a.ty, b.ty) {
            if x != y {
                return false;
            }
        }
        let overlap = || match (a.offset, b.offset) {
            (Some(x), Some(y)) => {
                let (x, y) = (i128::from(x), i128::from(y));
                x < y + i128::from(b.size) && y < x + i128::from(a.size)
            }
            _ => true,
        };
        match (a.base, b.base) {
            (Base::Slot(x), Base::Slot(y)) => x == y && overlap(),
            (Base::Global(x), Base::Global(y)) => x == y && overlap(),
            (Base::Slot(_), Base::Global(_)) | (Base::Global(_), Base::Slot(_)) => false,
            (Base::Unknown, Base::Slot(s)) | (Base::Slot(s), Base::Unknown) => self.escaped[s.index()],
            (Base::Unknown, Base::Unknown) if a.root.is_some() && a.root == b.root => overlap(),
            _ => true,
        }
    }

    /// Memory that nothing may write (constant globals: writing them is
    /// undefined behaviour).
    pub fn is_readonly(&self, l: &Loc) -> bool {
        matches!(l.base, Base::Global(g) if self.module.globals[g.index()].is_const)
    }

    /// Can a call read or write the range?
    pub fn call_reaches(&self, l: &Loc) -> bool {
        match l.base {
            Base::Slot(s) => self.escaped[s.index()],
            Base::Global(_) | Base::Unknown => true,
        }
    }

    /// Is the whole range inside its object, so that reading it cannot
    /// fault wherever the read is placed?
    pub fn in_bounds(&self, l: &Loc) -> bool {
        let size = match l.base {
            Base::Slot(s) => self.slot_sizes[s.index()],
            Base::Global(g) => self.module.globals[g.index()].size,
            Base::Unknown => return false,
        };
        matches!(l.offset, Some(o) if o >= 0 && (o as u64).checked_add(l.size).is_some_and(|end| end <= size))
    }

    /// What `inst` does to memory.
    pub fn effect(&self, f: &Function, inst: Inst) -> Effect {
        match &f.inst(inst).kind {
            InstKind::Load { volatile: true, .. } | InstKind::Store { volatile: true, .. } => Effect::Barrier,
            InstKind::Load { ptr, offset, .. } => {
                let r = f.inst(inst).result.expect("load result");
                let ty = f.value_type(r);
                // A vector access has the type of its lanes (it accesses
                // objects of that type, as the scalar loop it came from).
                let class = ty.lane().unwrap_or(ty);
                Effect::Read(Loc { ty: f.typed_accesses.contains(&inst).then_some(class), ..self.loc(*ptr, *offset, ty.bytes()) })
            }
            InstKind::Store { value, ptr, offset, .. } => {
                let ty = f.value_type(*value);
                let class = ty.lane().unwrap_or(ty);
                Effect::Write(Loc { ty: f.typed_accesses.contains(&inst).then_some(class), ..self.loc(*ptr, *offset, ty.bytes()) })
            }
            InstKind::Memcpy { dst, src, size } => Effect::Copy(self.loc(*dst, 0, *size), self.loc(*src, 0, *size)),
            InstKind::Memset { dst, size, .. } => Effect::Write(self.loc(*dst, 0, *size)),
            InstKind::VaStart { ap } => Effect::Write(self.loc(*ap, 0, 24)),
            InstKind::Call { callee, .. } => match self.module.functions.get(callee.index()).map(|g| g.sym.effect) {
                Some(frc_ir::CallEffect::None) => Effect::None,
                Some(frc_ir::CallEffect::ReadOnly) => Effect::CallRead,
                _ => Effect::Call,
            },
            // G11: an `asm` reaches what a call reaches (its memory
            // operands' addresses escape, as call arguments do).
            InstKind::CallIndirect { .. } | InstKind::Asm(_) => Effect::Call,
            // Atomic operations and fences (G9) order every other access.
            kind if kind.is_atomic() => Effect::Barrier,
            _ => Effect::None,
        }
    }

    /// May `inst` write any byte of `l`?
    pub fn writes(&self, f: &Function, inst: Inst, l: &Loc) -> bool {
        if self.is_readonly(l) {
            return false;
        }
        match self.effect(f, inst) {
            Effect::None | Effect::Read(_) | Effect::CallRead => false,
            Effect::Write(w) | Effect::Copy(w, _) => self.may_alias(&w, l),
            Effect::Call => self.call_reaches(l),
            Effect::Barrier => true,
        }
    }

    /// May `inst` read any byte of `l`?
    pub fn reads(&self, f: &Function, inst: Inst, l: &Loc) -> bool {
        match self.effect(f, inst) {
            Effect::None | Effect::Write(_) => false,
            Effect::Read(r) | Effect::Copy(_, r) => self.may_alias(&r, l),
            Effect::Call | Effect::CallRead => self.call_reaches(l),
            Effect::Barrier => true,
        }
    }
}

/// The block an instruction-defined value lives in is not stored in FIR;
/// this maps every instruction in the layout to its block.
pub fn inst_blocks(f: &Function) -> Vec<Option<Block>> {
    let mut v = vec![None; f.insts.len()];
    for &b in &f.layout {
        for &i in &f.block(b).insts {
            v[i.index()] = Some(b);
        }
    }
    v
}

//! Modules and globals.

use crate::function::{Function, InstKind, Linkage, Signature, SymAttrs};

macro_rules! entity {
    ($(#[$m:meta])* $name:ident, $prefix:literal) => {
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);

        impl $name {
            pub fn index(self) -> usize {
                self.0 as usize
            }
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}{}", $prefix, self.0)
            }
        }
    };
}

entity!(
    /// Reference to a function in a module.
    FuncRef,
    "fn"
);
entity!(
    /// Reference to a global in a module.
    GlobalRef,
    "g"
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelocTarget {
    Global(GlobalRef),
    Func(FuncRef),
}

/// A pointer-sized relocation inside a global's initializer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reloc {
    pub offset: u64,
    pub target: RelocTarget,
    pub addend: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GlobalInit {
    /// Zero-initialized (goes to .bss).
    Zero,
    /// Explicit bytes plus relocations (pointer fields).
    Bytes { bytes: Vec<u8>, relocs: Vec<Reloc> },
}

#[derive(Debug, Clone)]
pub struct Global {
    pub name: String,
    pub linkage: Linkage,
    pub size: u64,
    pub align: u64,
    /// `None` for imports.
    pub init: Option<GlobalInit>,
    /// Read-only data (string literals, const objects).
    pub is_const: bool,
    /// Thread-local storage (`_Thread_local`, `__thread`; G10): every
    /// thread has its own instance, initialized from `init`, and
    /// `global_addr` gives the current thread's. Its address is not a
    /// link-time constant, so no initializer may refer to it.
    pub thread_local: bool,
    pub sym: SymAttrs,
}

/// Another name for a function or global defined in the module (GNU
/// `alias`, `#pragma weak a = b`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alias {
    pub name: String,
    pub target: RelocTarget,
    /// `Export` or `Local`.
    pub linkage: Linkage,
    /// `weak` and `visibility` (no section: it is the target's).
    pub sym: SymAttrs,
}

/// The default priority of a constructor or destructor (`.init_array`,
/// `.fini_array` without a suffix).
pub const DEFAULT_PRIORITY: u16 = 65535;

#[derive(Debug, Clone)]
pub struct Module {
    pub name: String,
    pub functions: Vec<Function>,
    pub globals: Vec<Global>,
    pub aliases: Vec<Alias>,
    /// `(priority, function)`: GNU `constructor` / `destructor`.
    pub ctors: Vec<(u16, FuncRef)>,
    pub dtors: Vec<(u16, FuncRef)>,
}

impl Module {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), functions: Vec::new(), globals: Vec::new(), aliases: Vec::new(), ctors: Vec::new(), dtors: Vec::new() }
    }

    pub fn declare_function(&mut self, name: impl Into<String>, sig: Signature, linkage: Linkage) -> FuncRef {
        let r = FuncRef(self.functions.len() as u32);
        self.functions.push(Function::new(name, sig, linkage));
        r
    }

    pub fn add_global(&mut self, g: Global) -> GlobalRef {
        let r = GlobalRef(self.globals.len() as u32);
        self.globals.push(g);
        r
    }

    pub fn func(&self, r: FuncRef) -> &Function {
        &self.functions[r.index()]
    }

    pub fn func_mut(&mut self, r: FuncRef) -> &mut Function {
        &mut self.functions[r.index()]
    }

    pub fn global(&self, r: GlobalRef) -> &Global {
        &self.globals[r.index()]
    }

    pub fn find_function(&self, name: &str) -> Option<FuncRef> {
        self.functions.iter().position(|f| f.name == name).map(|i| FuncRef(i as u32))
    }

    /// Drop the imported functions and objects nothing refers to. Headers
    /// declare far more than a unit uses (the C library's), and an
    /// undefined symbol for each would make the linker resolve all of them:
    /// a declaration of something no library linked provides would fail
    /// the link. Renumbers the remaining functions and globals.
    ///
    /// Only the instructions of the blocks count. A call or address the
    /// optimizer removed stays in the function's instruction arena, and gcc
    /// emits no symbol for it; an undefined symbol of a shared library must
    /// be found by every program linked against it (OpenSSL: a removed
    /// reference to a function `libcrypto.so` does not export broke every
    /// link with `libssl.so`). An instruction outside the blocks that
    /// refers to a removed function or object becomes a constant, so that
    /// no reference in the module is left dangling.
    pub fn remove_unused_imports(&mut self) {
        let mut used_f = vec![false; self.functions.len()];
        let mut used_g = vec![false; self.globals.len()];
        for d in self.functions.iter().flat_map(Function::live_insts) {
            match &d.kind {
                InstKind::Call { callee: r, .. } | InstKind::FuncAddr(r) => used_f[r.index()] = true,
                InstKind::GlobalAddr(g) => used_g[g.index()] = true,
                _ => {}
            }
        }
        for g in &self.globals {
            if let Some(GlobalInit::Bytes { relocs, .. }) = &g.init {
                for r in relocs {
                    match r.target {
                        RelocTarget::Func(f) => used_f[f.index()] = true,
                        RelocTarget::Global(x) => used_g[x.index()] = true,
                    }
                }
            }
        }
        for t in self.aliases.iter().map(|a| a.target) {
            match t {
                RelocTarget::Func(f) => used_f[f.index()] = true,
                RelocTarget::Global(x) => used_g[x.index()] = true,
            }
        }
        for (_, f) in self.ctors.iter().chain(&self.dtors) {
            used_f[f.index()] = true;
        }
        let keep_f: Vec<bool> = self.functions.iter().zip(&used_f).map(|(f, &u)| u || f.linkage != Linkage::Import).collect();
        let keep_g: Vec<bool> = self.globals.iter().zip(&used_g).map(|(g, &u)| u || g.linkage != Linkage::Import).collect();
        if keep_f.iter().all(|&k| k) && keep_g.iter().all(|&k| k) {
            return;
        }
        let remap = |keep: &[bool]| -> Vec<u32> {
            let mut next = 0;
            keep.iter().map(|&k| if k { next += 1; next - 1 } else { u32::MAX }).collect()
        };
        let (map_f, map_g) = (remap(&keep_f), remap(&keep_g));
        let mut k = 0;
        self.functions.retain(|_| { k += 1; keep_f[k - 1] });
        let mut k = 0;
        self.globals.retain(|_| { k += 1; keep_g[k - 1] });
        for f in &mut self.functions {
            for d in &mut f.insts {
                let removed = match &d.kind {
                    InstKind::Call { callee: r, .. } | InstKind::FuncAddr(r) => !keep_f[r.index()],
                    InstKind::GlobalAddr(g) => !keep_g[g.index()],
                    _ => false,
                };
                if removed {
                    // Outside every block: a reference from a block keeps
                    // its target.
                    d.kind = InstKind::Iconst(0);
                    continue;
                }
                match &mut d.kind {
                    InstKind::Call { callee: r, .. } | InstKind::FuncAddr(r) => *r = FuncRef(map_f[r.index()]),
                    InstKind::GlobalAddr(g) => *g = GlobalRef(map_g[g.index()]),
                    _ => {}
                }
            }
        }
        let renumber = |t: RelocTarget| match t {
            RelocTarget::Func(f) => RelocTarget::Func(FuncRef(map_f[f.index()])),
            RelocTarget::Global(x) => RelocTarget::Global(GlobalRef(map_g[x.index()])),
        };
        for g in &mut self.globals {
            if let Some(GlobalInit::Bytes { relocs, .. }) = &mut g.init {
                for r in relocs {
                    r.target = renumber(r.target);
                }
            }
        }
        for a in &mut self.aliases {
            a.target = renumber(a.target);
        }
        for (_, f) in self.ctors.iter_mut().chain(self.dtors.iter_mut()) {
            *f = FuncRef(map_f[f.index()]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Type;

    #[test]
    fn unused_imports_are_removed_and_references_renumbered() {
        let mut m = Module::new("t");
        let unused_f = m.declare_function("unused", Signature::new(vec![], None, false), Linkage::Import);
        let called = m.declare_function("called", Signature::new(vec![], Some(Type::I32), false), Linkage::Import);
        let in_table = m.declare_function("in_table", Signature::new(vec![], None, false), Linkage::Import);
        let local_unused = m.declare_function("local_unused", Signature::new(vec![], None, false), Linkage::Local);
        let main = m.declare_function("main", Signature::new(vec![], Some(Type::I32), false), Linkage::Export);
        let g = |name: &str, linkage, init| Global { name: name.to_string(), linkage, size: 8, align: 8, init, is_const: false, thread_local: false, sym: SymAttrs::default() };
        m.add_global(g("unused_obj", Linkage::Import, None));
        let used_obj = m.add_global(g("used_obj", Linkage::Import, None));
        let table = m.add_global(g("table", Linkage::Export, Some(GlobalInit::Bytes { bytes: vec![0; 8], relocs: vec![Reloc { offset: 0, target: RelocTarget::Func(in_table), addend: 0 }] })));
        {
            let f = m.func_mut(local_unused);
            let e = f.create_block();
            f.ins(e).ret(None);
        }
        // Referred to only by instructions the optimizer took out of their
        // block (they stay in the arena).
        let removed_call = m.declare_function("removed_call", Signature::new(vec![], None, false), Linkage::Import);
        let removed_obj = m.add_global(g("removed_obj", Linkage::Import, None));
        let f = m.func_mut(main);
        let e = f.create_block();
        let _ = f.ins(e).global_addr(used_obj);
        let _ = f.ins(e).global_addr(table);
        let r = f.ins(e).call(called, vec![], Some(Type::I32));
        f.ins(e).ret(r);
        let out = f.create_detached_block();
        let _ = f.ins(out).call(removed_call, vec![], None);
        let _ = f.ins(out).global_addr(removed_obj);
        let _ = f.ins(out).call(called, vec![], Some(Type::I32));
        let dead: Vec<crate::Inst> = f.block(out).insts.clone();
        let _ = unused_f;
        m.remove_unused_imports();
        let names: Vec<&str> = m.functions.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["called", "in_table", "local_unused", "main"]);
        let gnames: Vec<&str> = m.globals.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(gnames, ["used_obj", "table"]);
        let main = &m.functions[3];
        let kinds: Vec<&InstKind> = main.block(main.entry().unwrap()).insts.iter().map(|&i| &main.inst(i).kind).collect();
        assert!(matches!(kinds[0], InstKind::GlobalAddr(GlobalRef(0))));
        assert!(matches!(kinds[1], InstKind::GlobalAddr(GlobalRef(1))));
        assert!(matches!(kinds[2], InstKind::Call { callee: FuncRef(0), .. }));
        let Some(GlobalInit::Bytes { relocs, .. }) = &m.globals[1].init else { panic!("table init") };
        assert_eq!(relocs[0].target, RelocTarget::Func(FuncRef(1)));
        // Outside the blocks: references to removed imports became
        // constants; one to a kept function is renumbered.
        let kinds: Vec<&InstKind> = dead.iter().map(|&i| &main.inst(i).kind).collect();
        assert!(matches!(kinds[0], InstKind::Iconst(0)) && matches!(kinds[1], InstKind::Iconst(0)), "{kinds:?}");
        assert!(matches!(kinds[2], InstKind::Call { callee: FuncRef(0), .. }), "{kinds:?}");
    }
}

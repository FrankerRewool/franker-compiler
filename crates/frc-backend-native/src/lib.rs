//! Franker native backend (experimental): FIR → x86-64 machine code →
//! ELF relocatable object, with no third-party code generator.

pub mod compares;
pub mod elf;
pub mod emit;
pub mod layout;
pub mod legalize;
pub mod peephole;
pub mod regalloc;
pub mod unwind;
pub mod x64;
pub mod x87seq;

use elf::{Object, Section, SymKind, Symbol, SHF_ALLOC, SHF_EXECINSTR, SHF_TLS, SHF_WRITE, SHT_FINI_ARRAY, SHT_INIT_ARRAY, SHT_NOBITS, SHT_PROGBITS};
use frc_codegen::{Backend, CodegenError, CodegenOptions, CodegenStats, ObjectFile, ObjectFormat, Target};
use frc_ir::{GlobalInit, InstKind, Linkage, Module, RelocTarget, Visibility};

/// ELF `st_other` of a visibility.
fn st_other(v: Visibility) -> u8 {
    match v {
        Visibility::Default => 0,
        Visibility::Internal => 1,
        Visibility::Hidden => 2,
        Visibility::Protected => 3,
    }
}
use std::time::Instant;
use x64::{Reloc, RelocKind, Sym};

/// The Franker native x86-64 backend (experimental).
#[derive(Debug)]
pub struct NativeBackend {
    target: Target,
}

impl NativeBackend {
    /// Create the backend; only x86-64 ELF targets (Linux and similar) are
    /// supported.
    pub fn new(target: Target) -> Result<Self, CodegenError> {
        use target_lexicon::{Architecture, BinaryFormat};
        let t = &target.triple;
        if t.architecture != Architecture::X86_64 {
            return Err(CodegenError::unsupported(format!("franker-native supports only x86_64 targets (got '{}')", target.name())));
        }
        if !matches!(t.binary_format, BinaryFormat::Elf | BinaryFormat::Unknown) || matches!(t.operating_system, target_lexicon::OperatingSystem::Windows | target_lexicon::OperatingSystem::Darwin(_) | target_lexicon::OperatingSystem::MacOSX(_)) {
            return Err(CodegenError::unsupported(format!("franker-native emits ELF objects with the SysV ABI only (target '{}')", target.name())));
        }
        Ok(Self { target })
    }

    pub fn host() -> Result<Self, CodegenError> {
        Self::new(Target::host())
    }
}

/// The optimizations of this backend that `FRCC_DISABLE_PASSES` (the
/// variable that also leaves out optimizer passes) can turn off, to find
/// the one responsible for a wrong result or to measure what each gains:
/// `peephole`, `short-branches`, `fold-addresses`, `fuse-loads`, `remat`,
/// `split-calls`, `coalesce`, `loop-rotation`, `branch-align`, `abi-hints`,
/// `alloc-rcx-rdx`, `coalesce-casts`, `remat-compares`, `branch-flags`,
/// `mul-pairs`, `carry-chains`, `short-epilogues`, `shared-epilogues`,
/// `tail-calls`, `frameless`, `rex-order`, `alu-loads`, `reload-reuse`,
/// `alloc-r11`, `r11-order`. Each is
/// correct on its own and in any combination.
/// `unwind` leaves out the unwind information (`.eh_frame`), to measure
/// what it costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Features {
    /// Peephole rules on the instruction list (`peephole.rs`).
    pub peephole: bool,
    /// `rel8` branches where they reach (`x64::Code::assemble`).
    pub short_branches: bool,
    /// `ptr_add` folded into `[base + index * scale + disp]` operands.
    pub fold_addresses: bool,
    /// A load and the extension that uses it become one `movzx`/`movsx`.
    pub fuse_loads: bool,
    /// Float and 64-bit constants compete for registers.
    pub remat: bool,
    /// Values kept in caller-saved registers across calls, saved around them.
    pub split_calls: bool,
    /// Move coalescing: two-address results, block parameters and arguments.
    pub coalesce: bool,
    /// Loops emitted with the test at the bottom (`layout.rs`).
    pub loop_rotation: bool,
    /// Unwind information: an FDE in `.eh_frame` for every function.
    pub unwind: bool,
    /// Jumps in loops kept off 32-byte boundaries (`x64::Code::assemble`).
    pub branch_align: bool,
    /// Parameters and call arguments prefer their ABI registers.
    pub abi_hints: bool,
    /// `rcx` and `rdx` are allocated (with constraints at variable shifts
    /// and divisions); without it they stay emitter scratch registers.
    pub alloc_rcx_rdx: bool,
    /// Integer extensions, truncations and pointer casts coalesced like
    /// two-address results (part of `coalesce`; audit R6c).
    pub coalesce_casts: bool,
    /// Compares recomputed at the branches that test them instead of
    /// `setcc` and `test` (`compares.rs`; audit R8).
    pub remat_compares: bool,
    /// A branch on a compare that is also used as a value reads the flags
    /// of its `cmp` when the compare ends the block (`emit.rs`; audit R8).
    pub branch_flags: bool,
    /// An `i64` `umulhi` and `mul` of the same operands next to each other
    /// share one `mul` (`emit.rs`; audit R3a).
    pub mul_pairs: bool,
    /// An add or subtract of a carry or borrow (`zext` of `icmp ult`) is
    /// `adc`/`sbb` reading CF from the low half's `add`/`sub` or a `cmp`
    /// (`emit.rs`; audit R3b).
    pub carry_chains: bool,
    /// An epilogue leaves out restoring rsp when it is already at the
    /// saved registers, and is `leave; ret` when only rbp was pushed
    /// (`emit.rs`; audit S1a).
    pub short_epilogues: bool,
    /// The returns of a function share one epilogue when it is long enough
    /// for a jump to it to be shorter (`emit.rs`; audit S1a).
    pub shared_epilogues: bool,
    /// A call whose result is returned unchanged becomes `jmp callee` after
    /// the epilogue (`emit.rs`; audit S2). Not at `-O0`, as with gcc: the
    /// caller's frame then stays in backtraces.
    pub tail_calls: bool,
    /// A function that needs no frame (no stack slots or spill slots, no
    /// callee-saved register, no call but tail calls, …) gets no
    /// `push rbp; mov rbp, rsp` (`emit.rs`; audit S1b). Not at `-O0`, as
    /// with gcc.
    pub frameless: bool,
    /// The allocator prefers `rdx` and `rcx` to `r8`–`r10`, which need a
    /// REX prefix (`regalloc.rs`; audit S4).
    pub rex_order: bool,
    /// A load whose only use is the integer operation or compare right
    /// after it is that instruction's memory operand (`add r, [m]`,
    /// `cmp [m], imm`; `regalloc.rs`, `emit.rs`; audit R5).
    pub alu_loads: bool,
    /// A register that still holds a spill slot's value serves a later
    /// load of the slot, and a store of that value to its slot is dropped
    /// (`peephole.rs`; audit R4a).
    pub reload_reuse: bool,
    /// `r11`, the emitter's second scratch register, is allocated too where
    /// the emitted code leaves it alone: a function whose allocation
    /// spills or saves registers is allocated again with `r11`, its code
    /// checked for writes of `r11` while a value lives there, and the
    /// values that meet one kept out of `r11` in the next try (audit R4c;
    /// `lib.rs` `with_r11`, `emit.rs` "r11 check").
    pub alloc_r11: bool,
    /// `r11` comes after the other caller-saved registers in the
    /// allocation order. Turned off, it comes first: a stress test of the
    /// `alloc_r11` check (most values then try `r11`), not an optimization.
    pub r11_order: bool,
}

impl Features {
    pub const ALL: Features = Features { peephole: true, short_branches: true, fold_addresses: true, fuse_loads: true, remat: true, split_calls: true, coalesce: true, loop_rotation: true, unwind: true, branch_align: true, abi_hints: true, alloc_rcx_rdx: true, coalesce_casts: true, remat_compares: true, branch_flags: true, mul_pairs: true, carry_chains: true, short_epilogues: true, shared_epilogues: true, tail_calls: true, frameless: true, rex_order: true, alu_loads: true, reload_reuse: true, alloc_r11: true, r11_order: true };

    /// All features except those named in `$FRCC_DISABLE_PASSES`.
    pub fn from_env() -> Self {
        let v = std::env::var("FRCC_DISABLE_PASSES").unwrap_or_default();
        let on = |name: &str| !v.split(',').any(|p| p.trim() == name);
        Features {
            peephole: on("peephole"),
            short_branches: on("short-branches"),
            fold_addresses: on("fold-addresses"),
            fuse_loads: on("fuse-loads"),
            remat: on("remat"),
            split_calls: on("split-calls"),
            coalesce: on("coalesce"),
            loop_rotation: on("loop-rotation"),
            unwind: on("unwind"),
            branch_align: on("branch-align"),
            abi_hints: on("abi-hints"),
            alloc_rcx_rdx: on("alloc-rcx-rdx"),
            coalesce_casts: on("coalesce-casts"),
            remat_compares: on("remat-compares"),
            branch_flags: on("branch-flags"),
            mul_pairs: on("mul-pairs"),
            carry_chains: on("carry-chains"),
            short_epilogues: on("short-epilogues"),
            shared_epilogues: on("shared-epilogues"),
            tail_calls: on("tail-calls"),
            frameless: on("frameless"),
            rex_order: on("rex-order"),
            alu_loads: on("alu-loads"),
            reload_reuse: on("reload-reuse"),
            alloc_r11: on("alloc-r11"),
            r11_order: on("r11-order"),
        }
    }
}

/// Tries of [`with_r11`] before it gives up (measured on hot OpenSSL
/// functions, `docs/COMPAT_AUDIT.md` §45.3: the round functions of
/// SHA-256/512 and `sc_muladd` need 4).
const R11_TRIES: usize = 6;

/// Audit R4c: the function allocated with `r11` too, and emitted; the
/// values whose `r11` the code wrote over (`Emitted::r11_bans`, the r11
/// check of `emit.rs`), and every other value at the positions where it
/// wrote `r11` (`Emitted::r11_writes`), are kept out of `r11` in the next
/// try. `None` when no value gets `r11`, emission fails, or
/// [`R11_TRIES`] tries leave bans: the caller then uses the allocation
/// without `r11`.
#[allow(clippy::too_many_arguments)]
fn with_r11(f: &frc_ir::Function, m: &Module, func_syms: &[Sym], global_syms: &[Sym], syms: &emit::Syms<'_>, i: usize, want_asm: bool, features: Features, shared_pic: bool) -> Option<emit::Emitted> {
    let mut bans = regalloc::R11Bans::default();
    for _ in 0..R11_TRIES {
        let a = regalloc::allocate_r11(f, m, func_syms, global_syms, features, shared_pic, &bans);
        a.r11.as_ref()?;
        let out = emit::emit_function(f, m, &a, syms, i, want_asm, features).ok()?;
        if out.r11_bans.is_empty() {
            return Some(out);
        }
        bans.values.extend(out.r11_bans);
        bans.spans.extend(out.r11_writes);
    }
    None
}

impl Backend for NativeBackend {
    fn name(&self) -> &'static str {
        "franker-native"
    }

    fn target(&self) -> &Target {
        &self.target
    }

    fn compile_module(&mut self, m: &Module, opts: &CodegenOptions) -> Result<(ObjectFile, CodegenStats), CodegenError> {
        let start = Instant::now();
        let mut obj = Object::new();
        // Symbols for every function and global.
        let func_syms: Vec<Sym> = m
            .functions
            .iter()
            .map(|f| {
                obj.add_symbol(Symbol {
                    name: f.name.clone(),
                    kind: if f.is_declaration() { SymKind::NoType } else { SymKind::Func },
                    global: f.linkage != Linkage::Local,
                    weak: f.sym.weak,
                    visibility: st_other(f.sym.visibility),
                    def: None,
                })
            })
            .collect();
        // A thread-local object's symbol is `STT_TLS`, also when it is
        // undefined here (as GNU as marks it): the linker checks that a TLS
        // relocation refers to a TLS definition.
        let global_syms: Vec<Sym> = m
            .globals
            .iter()
            .map(|g| {
                let kind = match (g.thread_local, g.init.is_some()) {
                    (true, _) => SymKind::Tls,
                    (false, true) => SymKind::Object,
                    (false, false) => SymKind::NoType,
                };
                obj.add_symbol(Symbol { name: g.name.clone(), kind, global: g.linkage != Linkage::Local, weak: g.sym.weak, visibility: st_other(g.sym.visibility), def: None })
            })
            .collect();
        // Only compiled instructions: one a pass removed must not leave an
        // undefined symbol (as `Module::remove_unused_imports`).
        let needs = |big: fn(&InstKind) -> bool| m.functions.iter().any(|f| f.live_insts().any(|i| big(&i.kind)));
        let ext = |obj: &mut Object, name: &str| -> Sym {
            match m.find_function(name) {
                Some(fr) => func_syms[fr.index()],
                None => obj.add_symbol(Symbol { name: name.into(), kind: SymKind::NoType, global: true, weak: false, visibility: 0, def: None }),
            }
        };
        let memcpy = needs(|k| matches!(k, InstKind::Memcpy { size, .. } if *size > regalloc::INLINE_MEM_LIMIT)).then(|| ext(&mut obj, "memcpy"));
        let memset = needs(|k| matches!(k, InstKind::Memset { size, .. } if *size > regalloc::INLINE_MEM_LIMIT)).then(|| ext(&mut obj, "memset"));
        // The general-dynamic TLS sequence calls `__tls_get_addr` (G10).
        let tls_access = m.functions.iter().any(|f| f.live_insts().any(|i| matches!(i.kind, InstKind::GlobalAddr(g) if m.global(g).thread_local)));
        let tls_get_addr = tls_access.then(|| ext(&mut obj, "__tls_get_addr"));

        // Data.
        for (i, g) in m.globals.iter().enumerate() {
            let Some(init) = &g.init else { continue };
            let (mut section, bytes, relocs): (Section, Option<&[u8]>, &[frc_ir::Reloc]) = match init {
                GlobalInit::Zero => (if g.is_const { Section::Rodata } else { Section::Bss }, None, &[]),
                GlobalInit::Bytes { bytes, relocs } => {
                    let sec = match (g.is_const, relocs.is_empty()) {
                        (true, true) => Section::Rodata,
                        (true, false) => Section::DataRelRo,
                        (false, _) => Section::Data,
                    };
                    (sec, Some(bytes.as_slice()), relocs.as_slice())
                }
            };
            // GNU `section("s")`: `A` for read-only data, `WA` otherwise
            // (zero-initialized too: `PROGBITS`, as gcc); `WAT` for
            // thread-local data. Constant data with relocations is `WA`,
            // as gcc -fPIC and Cranelift (`ReadOnlyDataWithRel`) make it:
            // the dynamic linker writes the addresses, and in a read-only
            // section they would be text relocations. It may share a
            // section with read-only data (which becomes `WA`), not with
            // writable data (`Object::custom_data_section`).
            if let Some(name) = &g.sym.section {
                let relro = g.is_const && !g.thread_local && !relocs.is_empty();
                let read_only = g.is_const && !g.thread_local && !relro;
                let flags = SHF_ALLOC | if read_only { 0 } else { SHF_WRITE } | if g.thread_local { SHF_TLS } else { 0 };
                section = obj.custom_data_section(name, SHT_PROGBITS, flags, relro).map_err(CodegenError::new)?;
            } else if g.thread_local {
                // The initialization image of every thread's instance (G10):
                // `.tbss` (no bytes) when it is zero, else `.tdata` — also
                // for a `const` object, as gcc does.
                let (name, ty) = if bytes.is_some() { (".tdata", SHT_PROGBITS) } else { (".tbss", SHT_NOBITS) };
                section = obj.custom_section(name, ty, SHF_ALLOC | SHF_WRITE | SHF_TLS).map_err(CodegenError::new)?;
            }
            let off = obj.place(section, g.size, g.align, 0);
            if let Some(b) = bytes {
                obj.section_mut(section)[off as usize..off as usize + b.len()].copy_from_slice(b);
            }
            for r in relocs {
                let sym = match r.target {
                    RelocTarget::Global(gr) => global_syms[gr.index()],
                    RelocTarget::Func(fr) => func_syms[fr.index()],
                };
                let rel = Reloc { offset: off + r.offset, sym, kind: RelocKind::Abs64, addend: r.addend };
                obj.relocs_mut(section).push(rel);
            }
            obj.symbols[global_syms[i].0 as usize].def = Some((section, off, g.size));
        }

        // Code. Allocation and emission of a function read only the module
        // and the symbol tables, so functions are compiled independently
        // (on several threads when `opts.threads` allows); the object is
        // assembled here, in function order, so its bytes do not depend on
        // how many threads there were.
        // Inline `asm` (G11): the machine code of every template, and a
        // symbol for every name the templates refer to — a function or
        // global of the module, or a new undefined one (`STT_TLS` when the
        // assembler marked it thread-local).
        let snippets = if frc_codegen::asm::has_asm(m) { Some(frc_codegen::asm::assemble(m).map_err(|e| frc_codegen::asm::codegen_error(m, &e))?) } else { None };
        let mut asm_syms = std::collections::HashMap::new();
        for (name, tls) in snippets.as_ref().map(|s| s.symbols()).unwrap_or_default() {
            let sym = match obj.symbols.iter().position(|s| s.name == name && s.kind != SymKind::Section) {
                Some(k) => Sym(k as u32),
                None => obj.add_symbol(Symbol { name: name.clone(), kind: if tls { SymKind::Tls } else { SymKind::NoType }, global: true, weak: false, visibility: 0, def: None }),
            };
            asm_syms.insert(name, sym);
        }
        let names: Vec<String> = obj.symbols.iter().map(|s| s.name.clone()).collect();
        let name_of = move |s: Sym| names.get(s.0 as usize).cloned().unwrap_or_else(|| format!("sym{}", s.0));
        let syms = emit::Syms { funcs: &func_syms, globals: &global_syms, memcpy, memset, tls_get_addr, name: &name_of, asm: snippets.as_deref(), asm_syms: &asm_syms };
        let want_asm = opts.want_asm;
        let mut features = Features::from_env();
        let optimized = opts.opt_level != frc_codegen::CodegenOptLevel::None;
        features.tail_calls &= optimized;
        features.frameless &= optimized;
        let (emitted, compiled) = frc_codegen::compile_functions(
            m,
            opts,
            || (),
            |(), i, f| {
                // Bit operations the baseline has no instruction for become
                // sequences of integer operations first.
                let legal;
                let f = if legalize::needed(f) {
                    legal = legalize::run(f);
                    &legal
                } else {
                    f
                };
                // Compares recomputed at their branches (audit R8).
                let recomputed;
                let f = match features.remat_compares.then(|| compares::run(f)).flatten() {
                    Some(g) => {
                        recomputed = g;
                        &recomputed
                    }
                    None => f,
                };
                let alloc = regalloc::allocate_with(f, m, &func_syms, &global_syms, features, opts.shared_pic);
                if features.alloc_r11 && regalloc::r11_may_help(f, &alloc) {
                    if let Some(out) = with_r11(f, m, &func_syms, &global_syms, &syms, i, want_asm, features, opts.shared_pic) {
                        return Ok(out);
                    }
                }
                emit::emit_function(f, m, &alloc, &syms, i, want_asm, features).map_err(|e| CodegenError::new(e).in_function(f.name.clone()))
            },
        )?;
        let mut listing = String::new();
        let defined = emitted.len();
        let mut fdes = Vec::new();
        for (i, out) in emitted {
            let f = &m.functions[i];
            let section = match &f.sym.section {
                Some(name) => obj.custom_section(name, SHT_PROGBITS, SHF_ALLOC | SHF_EXECINSTR).map_err(|e| CodegenError::new(e).in_function(f.name.clone()))?,
                None => Section::Text,
            };
            let off = obj.place(section, out.code.bytes.len() as u64, out.align, 0xCC);
            obj.section_mut(section)[off as usize..off as usize + out.code.bytes.len()].copy_from_slice(&out.code.bytes);
            for r in &out.code.relocs {
                obj.relocs_mut(section).push(Reloc { offset: off + r.offset, ..*r });
            }
            obj.symbols[func_syms[i].0 as usize].def = Some((section, off, out.code.bytes.len() as u64));
            if let Some(program) = out.cfi {
                let base = (section != Section::Text).then_some(func_syms[i]);
                fdes.push(unwind::Fde { start: off, base, len: out.code.bytes.len() as u64, program });
            }
            if let Some(l) = out.listing {
                listing.push_str(&format!("{}:\n{l}\n\n", f.name));
            }
        }
        // Aliases (§22): the alias symbol at its target's place; a
        // declaration of the alias name in the unit becomes it.
        for a in &m.aliases {
            let target = match a.target {
                RelocTarget::Func(f) => func_syms[f.index()],
                RelocTarget::Global(g) => global_syms[g.index()],
            };
            let t = obj.symbols[target.0 as usize].clone();
            let sym = Symbol { name: a.name.clone(), kind: t.kind, global: a.linkage != Linkage::Local, weak: a.sym.weak, visibility: st_other(a.sym.visibility), def: t.def };
            match obj.symbols.iter().position(|s| s.name == a.name && s.def.is_none()) {
                Some(k) => obj.symbols[k] = sym,
                None => {
                    obj.add_symbol(sym);
                }
            }
        }
        // Constructors and destructors: `.init_array[.NNNNN]`,
        // `.fini_array[.NNNNN]`.
        for (list, ty, base) in [(&m.ctors, SHT_INIT_ARRAY, ".init_array"), (&m.dtors, SHT_FINI_ARRAY, ".fini_array")] {
            for &(p, f) in list {
                let name = if p == frc_ir::DEFAULT_PRIORITY { base.to_string() } else { format!("{base}.{p:05}") };
                let sec = obj.custom_section(&name, ty, SHF_ALLOC | SHF_WRITE).map_err(CodegenError::new)?;
                let off = obj.place(sec, 8, 8, 0);
                obj.relocs_mut(sec).push(Reloc { offset: off, sym: func_syms[f.index()], kind: RelocKind::Abs64, addend: 0 });
            }
        }
        if !fdes.is_empty() {
            let text = obj.add_symbol(Symbol { name: String::new(), kind: SymKind::Section, global: false, weak: false, visibility: 0, def: Some((Section::Text, 0, 0)) });
            let (eh, relocs) = unwind::write_eh_frame(&fdes, text);
            obj.eh_frame = eh;
            obj.eh_frame_relocs = relocs;
        }
        let bytes = obj.write();
        let object_bytes = bytes.len();
        Ok((
            ObjectFile { bytes, format: ObjectFormat::Elf },
            CodegenStats { functions: defined, object_bytes, elapsed: start.elapsed(), asm: opts.want_asm.then_some(listing), threads: compiled.threads, function_times: compiled.function_times },
        ))
    }
}

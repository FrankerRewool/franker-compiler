//! GNU symbol attributes on the object `cranelift-object` produced
//! (docs/COMPAT_AUDIT.md §22): `cranelift_module` declares symbols as
//! export, local or import; weak bindings, visibilities, aliases, functions
//! in sections of other names and the constructor/destructor arrays are
//! written here, on the finished `object::write::Object`.

use cranelift_codegen::binemit::Reloc;
use cranelift_module::{DataId, FuncId, ModuleReloc, ModuleRelocTarget};
use cranelift_object::ObjectProduct;
use frc_codegen::{CodegenError, ObjectFormat, Target};
use frc_ir::{Linkage, Module, RelocTarget, SymAttrs, Visibility, DEFAULT_PRIORITY};
use object::write::{Object, Relocation, SectionId, Symbol, SymbolId, SymbolSection};
use object::{elf, RelocationFlags, SectionFlags, SectionKind, SymbolFlags, SymbolKind, SymbolScope};
use std::collections::HashMap;

/// A function compiled for a section of its own (GNU `section`), placed
/// after `finish()`.
pub(crate) struct Placed {
    pub(crate) func: FuncId,
    pub(crate) section: String,
    pub(crate) align: u64,
    pub(crate) bytes: Vec<u8>,
    pub(crate) relocs: Vec<ModuleReloc>,
}

/// The GNU symbol attributes are written for ELF, and the parts that need
/// relocation types (functions in their own section, the constructor and
/// destructor arrays) for x86-64 ELF. For any other target the attribute
/// is a precise error, never dropped silently (docs/COMPAT_AUDIT.md §22).
/// A non-default `visibility` alone is ignored on other object formats, as
/// gcc does there (no such notion in COFF); `used` needs nothing here.
pub(crate) fn check_target(m: &Module, target: &Target) -> Result<(), CodegenError> {
    let elf = target.object_format() == ObjectFormat::Elf;
    let x86_elf = elf && target.triple.architecture == target_lexicon::Architecture::X86_64;
    let refuse = |attr: &str, what: &str, name: &str, only: &str| {
        CodegenError::unsupported(format!("GNU attribute '{attr}' on {what} '{name}' is implemented for {only} targets only (target '{}')", target.name()))
    };
    for f in &m.functions {
        if f.sym.weak && !elf {
            return Err(refuse("weak", "function", &f.name, "ELF"));
        }
        if f.sym.section.is_some() && !x86_elf {
            return Err(refuse("section", "function", &f.name, "x86-64 ELF"));
        }
    }
    for g in &m.globals {
        if g.sym.weak && !elf {
            return Err(refuse("weak", "object", &g.name, "ELF"));
        }
        if g.sym.section.is_some() && !elf {
            return Err(refuse("section", "object", &g.name, "ELF"));
        }
    }
    if let Some(a) = m.aliases.first().filter(|_| !elf) {
        return Err(refuse("alias", "symbol", &a.name, "ELF"));
    }
    for (list, attr) in [(&m.ctors, "constructor"), (&m.dtors, "destructor")] {
        if let Some(&(_, f)) = list.first().filter(|_| !x86_elf) {
            return Err(refuse(attr, "function", &m.functions[f.index()].name, "x86-64 ELF"));
        }
    }
    Ok(())
}

/// G10: thread-local globals (`__thread`, `_Thread_local`) are implemented
/// for x86-64 ELF (general dynamic: `R_X86_64_TLSGD` and a call of
/// `__tls_get_addr`). Any other target is a precise error: COFF's TLS
/// (`.tls$`, `_tls_index`) is a different mechanism, outside the ELF scope
/// (docs/COMPAT_AUDIT.md §32). `cranelift-object` places thread-local data
/// only in `.tdata`/`.tbss`, so a GNU `section` on one is refused too
/// (franker-native implements it).
pub(crate) fn check_thread_local(m: &Module, target: &Target) -> Result<(), CodegenError> {
    let x86_elf = target.object_format() == ObjectFormat::Elf && target.triple.architecture == target_lexicon::Architecture::X86_64;
    for g in m.globals.iter().filter(|g| g.thread_local) {
        if !x86_elf {
            return Err(CodegenError::unsupported(format!(
                "thread-local storage ('{}') is implemented for x86-64 ELF targets only (target '{}')",
                g.name,
                target.name()
            )));
        }
        if let Some(sec) = &g.sym.section {
            return Err(CodegenError::unsupported(format!(
                "GNU attribute 'section(\"{sec}\")' on thread-local object '{}' is not supported by the Cranelift backend (its thread-local data goes to .tdata/.tbss only); use --backend franker-native (or --backend auto)",
                g.name
            )));
        }
    }
    Ok(())
}

/// G11: the relocations of the inline `asm` trampolines (`asm.rs`), with
/// the ELF types the assembler gave them, at their trampoline's place. A
/// target is the module's symbol of that name, or a new undefined one
/// (`STT_TLS` when the assembler marked it thread-local).
pub(crate) fn add_asm_relocs(product: &mut ObjectProduct, trampolines: &[(FuncId, Vec<crate::asm::RawReloc>)]) -> Result<(), CodegenError> {
    for (id, relocs) in trampolines {
        let sym = product.functions[*id].map(|(s, _)| s).ok_or_else(|| CodegenError::new("an asm trampoline has no symbol"))?;
        let obj = &mut product.object;
        let (base, section) = {
            let s = obj.symbol(sym);
            (s.value, s.section)
        };
        let SymbolSection::Section(sec) = section else { return Err(CodegenError::new("an asm trampoline is not in a section")) };
        for r in relocs {
            let target = match obj.symbol_id(r.name.as_bytes()) {
                Some(t) => t,
                None => obj.add_symbol(Symbol {
                    name: r.name.clone().into_bytes(),
                    value: 0,
                    size: 0,
                    kind: if r.tls { SymbolKind::Tls } else { SymbolKind::Text },
                    scope: SymbolScope::Unknown,
                    weak: false,
                    section: SymbolSection::Undefined,
                    flags: SymbolFlags::None,
                }),
            };
            let rel = Relocation { offset: base + r.offset, symbol: target, addend: r.addend, flags: RelocationFlags::Elf { r_type: r.r_type } };
            obj.add_relocation(sec, rel).map_err(|e| CodegenError::new(format!("inline asm relocation against '{}': {e}", r.name)))?;
        }
    }
    Ok(())
}

/// `elf`: the object is ELF (checked by [`check_target`] for the rest).
pub(crate) fn finish(product: &mut ObjectProduct, m: &Module, func_ids: &[FuncId], data_ids: &[DataId], placed: Vec<Placed>, elf: bool) -> Result<(), CodegenError> {
    let fsym = |p: &ObjectProduct, id: FuncId| p.functions[id].map(|(s, _)| s);
    let dsym = |p: &ObjectProduct, id: DataId| p.data_objects[id].map(|(s, _)| s);
    // Functions in sections of other names: their bytes, symbols and
    // relocations.
    let mut sections: HashMap<String, SectionId> = HashMap::new();
    for p in placed {
        let sym = fsym(product, p.func).ok_or_else(|| CodegenError::new("a function placed in a section has no symbol"))?;
        let obj = &mut product.object;
        let sec = *sections.entry(p.section.clone()).or_insert_with(|| obj.add_section(Vec::new(), p.section.clone().into_bytes(), SectionKind::Text));
        let offset = obj.append_section_data(sec, &p.bytes, p.align.max(1));
        let s = obj.symbol_mut(sym);
        s.section = SymbolSection::Section(sec);
        s.value = offset;
        s.size = p.bytes.len() as u64;
        s.kind = SymbolKind::Text;
        for r in &p.relocs {
            let target = match r.name {
                ModuleRelocTarget::User { namespace: 0, index } => fsym(product, FuncId::from_u32(index)),
                ModuleRelocTarget::User { namespace: 1, index } => dsym(product, DataId::from_u32(index)),
                ModuleRelocTarget::LibCall(lc) => {
                    let name = (cranelift_module::default_libcall_names())(lc);
                    let obj = &mut product.object;
                    Some(obj.symbol_id(name.as_bytes()).unwrap_or_else(|| {
                        obj.add_symbol(Symbol { name: name.into_bytes(), value: 0, size: 0, kind: SymbolKind::Text, scope: SymbolScope::Unknown, weak: false, section: SymbolSection::Undefined, flags: SymbolFlags::None })
                    }))
                }
                _ => None,
            };
            let Some(target) = target else {
                return Err(CodegenError::unsupported(format!("relocation {:?} of a function in section '{}'", r.name, p.section)));
            };
            let r_type = match r.kind {
                Reloc::Abs8 => elf::R_X86_64_64,
                Reloc::Abs4 => elf::R_X86_64_32,
                Reloc::X86PCRel4 | Reloc::X86CallPCRel4 => elf::R_X86_64_PC32,
                Reloc::X86CallPLTRel4 => elf::R_X86_64_PLT32,
                Reloc::X86GOTPCRel4 => elf::R_X86_64_GOTPCREL,
                k => return Err(CodegenError::unsupported(format!("relocation kind {k:?} of a function in section '{}'", p.section))),
            };
            let rel = Relocation { offset: offset + u64::from(r.offset), symbol: target, addend: r.addend, flags: RelocationFlags::Elf { r_type } };
            product.object.add_relocation(sec, rel).map_err(|e| CodegenError::new(format!("relocation in section '{}': {e}", p.section)))?;
        }
    }
    // Weak bindings and visibilities of definitions and imports (their
    // flags are ELF's `st_info`/`st_other`).
    for (i, f) in m.functions.iter().enumerate() {
        if let Some(s) = fsym(product, func_ids[i]).filter(|_| elf) {
            set_attributes(&mut product.object, s, &f.sym);
        }
    }
    for (i, g) in m.globals.iter().enumerate() {
        if let Some(s) = dsym(product, data_ids[i]).filter(|_| elf) {
            set_attributes(&mut product.object, s, &g.sym);
        }
    }
    // Aliases: a symbol at the target's place (the declaration of the
    // alias name in the unit, if any, becomes it).
    for a in &m.aliases {
        let target = match a.target {
            RelocTarget::Func(f) => fsym(product, func_ids[f.index()]),
            RelocTarget::Global(g) => dsym(product, data_ids[g.index()]),
        };
        let Some(target) = target else { return Err(CodegenError::new(format!("alias '{}': its target has no symbol", a.name))) };
        let obj = &mut product.object;
        let (t_value, t_size, t_kind, t_section) = {
            let t = obj.symbol(target);
            (t.value, t.size, t.kind, t.section)
        };
        let scope = if a.linkage == Linkage::Local { SymbolScope::Compilation } else { SymbolScope::Dynamic };
        let existing = obj.symbol_id(a.name.as_bytes()).filter(|&s| obj.symbol(s).section == SymbolSection::Undefined);
        let s = match existing {
            Some(s) => s,
            None => obj.add_symbol(Symbol { name: a.name.clone().into_bytes(), value: 0, size: 0, kind: t_kind, scope, weak: false, section: SymbolSection::Undefined, flags: SymbolFlags::None }),
        };
        let sym = obj.symbol_mut(s);
        sym.value = t_value;
        sym.size = t_size;
        sym.kind = t_kind;
        sym.section = t_section;
        sym.scope = scope;
        set_attributes(obj, s, &a.sym);
    }
    // Constructors and destructors: `.init_array[.NNNNN]`,
    // `.fini_array[.NNNNN]` (8-byte entries, `R_X86_64_64`).
    for (list, ty, base) in [(&m.ctors, elf::SHT_INIT_ARRAY, ".init_array"), (&m.dtors, elf::SHT_FINI_ARRAY, ".fini_array")] {
        for &(p, f) in list {
            let name = if p == DEFAULT_PRIORITY { base.to_string() } else { format!("{base}.{p:05}") };
            let Some(target) = fsym(product, func_ids[f.index()]) else { return Err(CodegenError::new("a constructor has no symbol")) };
            let obj = &mut product.object;
            let sec = match sections.get(&name) {
                Some(&s) => s,
                None => {
                    let s = obj.add_section(Vec::new(), name.clone().into_bytes(), SectionKind::Elf(ty));
                    *obj.section_flags_mut(s) = SectionFlags::Elf { sh_flags: u64::from(elf::SHF_ALLOC | elf::SHF_WRITE) };
                    sections.insert(name.clone(), s);
                    s
                }
            };
            let off = obj.append_section_data(sec, &[0u8; 8], 8);
            obj.add_relocation(sec, Relocation { offset: off, symbol: target, addend: 0, flags: RelocationFlags::Elf { r_type: elf::R_X86_64_64 } }).map_err(|e| CodegenError::new(format!("{name}: {e}")))?;
        }
    }
    Ok(())
}

/// Weak binding and visibility (`st_other`) of a symbol.
fn set_attributes(obj: &mut Object<'_>, s: SymbolId, a: &SymAttrs) {
    if !a.weak && a.visibility == Visibility::Default {
        return;
    }
    let sym = obj.symbol_mut(s);
    sym.weak |= a.weak;
    let st_type = match sym.kind {
        SymbolKind::Text => elf::STT_FUNC,
        SymbolKind::Data => elf::STT_OBJECT,
        SymbolKind::Tls => elf::STT_TLS,
        _ => elf::STT_NOTYPE,
    };
    let bind = if sym.weak {
        elf::STB_WEAK
    } else if sym.scope == SymbolScope::Compilation {
        elf::STB_LOCAL
    } else {
        elf::STB_GLOBAL
    };
    let st_other = match a.visibility {
        Visibility::Default => elf::STV_DEFAULT,
        Visibility::Internal => elf::STV_INTERNAL,
        Visibility::Hidden => elf::STV_HIDDEN,
        Visibility::Protected => elf::STV_PROTECTED,
    };
    sym.flags = SymbolFlags::Elf { st_info: (bind << 4) | st_type, st_other };
}

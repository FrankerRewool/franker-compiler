//! Minimal ELF64 relocatable object writer for x86-64.

use crate::x64::{Reloc, RelocKind, Sym};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Text,
    Rodata,
    Data,
    Bss,
    DataRelRo,
    /// `Object::custom[k]`: a section of another name (GNU `section`,
    /// `.init_array`, `.fini_array`).
    Custom(u16),
}

/// A section of any name, with its relocations.
#[derive(Debug, Clone)]
pub struct CustomSection {
    pub name: String,
    pub ty: u32,
    pub flags: u64,
    /// Constant data with relocations (see [`Object::custom_data_section`]).
    pub relro: bool,
    pub data: Vec<u8>,
    pub align: u64,
    pub relocs: Vec<Reloc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymKind {
    Func,
    Object,
    NoType,
    /// The section symbol (`STT_SECTION`) of the section in `def`.
    Section,
    /// A thread-local object (`STT_TLS`, G10), defined or not (GNU as
    /// marks an undefined symbol a TLS relocation refers to as TLS too).
    Tls,
}

#[derive(Debug, Clone)]
pub struct Symbol {
    pub name: String,
    pub kind: SymKind,
    pub global: bool,
    /// `STB_WEAK` instead of `STB_GLOBAL` (with `global`).
    pub weak: bool,
    /// `st_other`: 0 default, 1 internal, 2 hidden, 3 protected.
    pub visibility: u8,
    /// `(section, offset, size)` for defined symbols; `None` = undefined.
    pub def: Option<(Section, u64, u64)>,
}

#[derive(Debug, Default)]
pub struct Object {
    pub text: Vec<u8>,
    pub rodata: Vec<u8>,
    pub data: Vec<u8>,
    pub data_rel_ro: Vec<u8>,
    pub bss_size: u64,
    pub align: [u64; 5],
    pub symbols: Vec<Symbol>,
    pub text_relocs: Vec<Reloc>,
    pub data_relocs: Vec<Reloc>,
    pub data_rel_ro_relocs: Vec<Reloc>,
    /// Unwind information (`unwind.rs`) and its relocations.
    pub eh_frame: Vec<u8>,
    pub eh_frame_relocs: Vec<Reloc>,
    pub custom: Vec<CustomSection>,
}

pub const SHT_PROGBITS: u32 = 1;
pub const SHT_INIT_ARRAY: u32 = 14;
pub const SHT_FINI_ARRAY: u32 = 15;
const SHT_SYMTAB: u32 = 2;
const SHT_STRTAB: u32 = 3;
const SHT_RELA: u32 = 4;
/// No bytes in the file (`.bss`, `.tbss`); a custom section of this type
/// keeps zeros in `data` only for its size.
pub const SHT_NOBITS: u32 = 8;
/// `.eh_frame` on x86-64 (psABI).
const SHT_X86_64_UNWIND: u32 = 0x7000_0001;
pub const SHF_WRITE: u64 = 1;
pub const SHF_ALLOC: u64 = 2;
pub const SHF_EXECINSTR: u64 = 4;
const SHF_INFO_LINK: u64 = 0x40;
/// Thread-local data (`.tdata`, `.tbss`: the initialization image of every
/// thread's instance; G10).
pub const SHF_TLS: u64 = 0x400;

fn sec_index(s: Section) -> usize {
    match s {
        Section::Text => 0,
        Section::Rodata => 1,
        Section::Data => 2,
        Section::Bss => 3,
        Section::DataRelRo => 4,
        // After the 14 fixed sections, each with its `.rela` section.
        Section::Custom(k) => 14 + 2 * k as usize,
    }
}

impl Object {
    pub fn new() -> Self {
        Self { align: [16, 1, 1, 1, 8], ..Default::default() }
    }

    pub fn section_mut(&mut self, s: Section) -> &mut Vec<u8> {
        match s {
            Section::Text => &mut self.text,
            Section::Rodata => &mut self.rodata,
            Section::Data => &mut self.data,
            Section::DataRelRo => &mut self.data_rel_ro,
            Section::Custom(k) => &mut self.custom[k as usize].data,
            Section::Bss => unreachable!("bss has no bytes"),
        }
    }

    /// The section named `name` (created with `ty` and `flags` on first
    /// use); `Err` when it exists with other flags (gcc: "section type
    /// conflict").
    pub fn custom_section(&mut self, name: &str, ty: u32, flags: u64) -> Result<Section, String> {
        self.custom_data_section(name, ty, flags, false)
    }

    /// [`Object::custom_section`], where `relro` is constant data with
    /// relocations (`flags` then has `SHF_WRITE`: the dynamic linker
    /// writes the addresses). As gcc -fPIC does, such data shares a
    /// section with read-only data, which makes the section `WA`; with
    /// writable data it is a conflict.
    pub fn custom_data_section(&mut self, name: &str, ty: u32, flags: u64, relro: bool) -> Result<Section, String> {
        if let Some(k) = self.custom.iter().position(|c| c.name == name) {
            let c = &mut self.custom[k];
            let read_only = |flags: u64, relro: bool| flags & SHF_WRITE == 0 && !relro;
            if c.ty == ty && c.flags == flags && c.relro == relro {
                return Ok(Section::Custom(k as u16));
            }
            if c.ty == ty && c.flags | SHF_WRITE == flags | SHF_WRITE && ((c.relro && read_only(flags, relro)) || (relro && read_only(c.flags, c.relro))) {
                c.flags |= SHF_WRITE;
                c.relro = true;
                return Ok(Section::Custom(k as u16));
            }
            return Err(format!("section type conflict: '{name}' holds code and data, writable and constant data, or thread-local and other data"));
        }
        self.custom.push(CustomSection { name: name.to_string(), ty, flags, relro, data: Vec::new(), align: 1, relocs: Vec::new() });
        Ok(Section::Custom(self.custom.len() as u16 - 1))
    }

    /// The relocations of a section (not `.bss`).
    pub fn relocs_mut(&mut self, s: Section) -> &mut Vec<Reloc> {
        match s {
            Section::Text => &mut self.text_relocs,
            Section::Data => &mut self.data_relocs,
            Section::Custom(k) => &mut self.custom[k as usize].relocs,
            _ => &mut self.data_rel_ro_relocs,
        }
    }

    /// Reserve `size` bytes aligned to `align` in a section; returns the offset.
    pub fn place(&mut self, s: Section, size: u64, align: u64, fill: u8) -> u64 {
        if let Section::Custom(k) = s {
            let c = &mut self.custom[k as usize];
            c.align = c.align.max(align.max(1));
        } else {
            let i = sec_index(s);
            self.align[i] = self.align[i].max(align.max(1));
        }
        if s == Section::Bss {
            let off = self.bss_size.div_ceil(align.max(1)) * align.max(1);
            self.bss_size = off + size;
            return off;
        }
        let buf = self.section_mut(s);
        while buf.len() as u64 % align.max(1) != 0 {
            buf.push(fill);
        }
        let off = buf.len() as u64;
        buf.resize(buf.len() + size as usize, 0);
        off
    }

    pub fn add_symbol(&mut self, s: Symbol) -> Sym {
        self.symbols.push(s);
        Sym(self.symbols.len() as u32 - 1)
    }

    /// Serialize to an ELF64 relocatable object.
    pub fn write(&self) -> Vec<u8> {
        // Symbol table order: null, locals, globals.
        let mut order: Vec<usize> = (0..self.symbols.len()).filter(|&i| !self.symbols[i].global).collect();
        let first_global = order.len() + 1;
        order.extend((0..self.symbols.len()).filter(|&i| self.symbols[i].global));
        let mut elf_index = vec![0u32; self.symbols.len()];
        for (pos, &i) in order.iter().enumerate() {
            elf_index[i] = pos as u32 + 1;
        }
        let mut strtab = vec![0u8];
        let mut symtab = vec![0u8; 24];
        for &i in &order {
            let s = &self.symbols[i];
            let name_off = if s.name.is_empty() {
                0
            } else {
                let o = strtab.len() as u32;
                strtab.extend_from_slice(s.name.as_bytes());
                strtab.push(0);
                o
            };
            let ty: u8 = match s.kind {
                SymKind::Func => 2,
                SymKind::Object => 1,
                SymKind::NoType => 0,
                SymKind::Section => 3,
                SymKind::Tls => 6,
            };
            let bind: u8 = match (s.global, s.weak) {
                (false, _) => 0,
                (true, false) => 1,
                (true, true) => 2,
            };
            let (shndx, value, size) = match s.def {
                Some((sec, off, size)) => (sec_index(sec) as u16 + 1, off, size),
                None => (0, 0, 0),
            };
            symtab.extend_from_slice(&name_off.to_le_bytes());
            symtab.push((bind << 4) | ty);
            symtab.push(s.visibility);
            symtab.extend_from_slice(&shndx.to_le_bytes());
            symtab.extend_from_slice(&value.to_le_bytes());
            symtab.extend_from_slice(&size.to_le_bytes());
        }
        let rela = |rs: &[Reloc]| -> Vec<u8> {
            let mut v = Vec::with_capacity(rs.len() * 24);
            for r in rs {
                let ty: u64 = match r.kind {
                    RelocKind::Abs64 => 1,
                    RelocKind::Pc32 => 2,
                    RelocKind::Plt32 => 4,
                    RelocKind::TlsGd => 19,
                    RelocKind::RexGotPcRelX => 42,
                    RelocKind::Raw(t) => u64::from(t),
                };
                v.extend_from_slice(&r.offset.to_le_bytes());
                v.extend_from_slice(&((u64::from(elf_index[r.sym.0 as usize]) << 32) | ty).to_le_bytes());
                v.extend_from_slice(&r.addend.to_le_bytes());
            }
            v
        };
        let rela_text = rela(&self.text_relocs);
        let rela_data = rela(&self.data_relocs);
        let rela_relro = rela(&self.data_rel_ro_relocs);
        let rela_eh = rela(&self.eh_frame_relocs);
        let rela_custom: Vec<Vec<u8>> = self.custom.iter().map(|c| rela(&c.relocs)).collect();
        let rela_names: Vec<String> = self.custom.iter().map(|c| format!(".rela{}", c.name)).collect();

        // name, type, flags, data, link, info, align, entsize
        struct S<'a> {
            name: &'a str,
            ty: u32,
            flags: u64,
            data: &'a [u8],
            nobits_size: u64,
            link: u32,
            info: u32,
            align: u64,
            entsize: u64,
        }
        let mut sections = vec![
            S { name: ".text", ty: SHT_PROGBITS, flags: SHF_ALLOC | SHF_EXECINSTR, data: &self.text, nobits_size: 0, link: 0, info: 0, align: self.align[0], entsize: 0 },
            S { name: ".rodata", ty: SHT_PROGBITS, flags: SHF_ALLOC, data: &self.rodata, nobits_size: 0, link: 0, info: 0, align: self.align[1], entsize: 0 },
            S { name: ".data", ty: SHT_PROGBITS, flags: SHF_ALLOC | SHF_WRITE, data: &self.data, nobits_size: 0, link: 0, info: 0, align: self.align[2], entsize: 0 },
            S { name: ".bss", ty: SHT_NOBITS, flags: SHF_ALLOC | SHF_WRITE, data: &[], nobits_size: self.bss_size, link: 0, info: 0, align: self.align[3], entsize: 0 },
            S { name: ".data.rel.ro", ty: SHT_PROGBITS, flags: SHF_ALLOC | SHF_WRITE, data: &self.data_rel_ro, nobits_size: 0, link: 0, info: 0, align: self.align[4], entsize: 0 },
            S { name: ".rela.text", ty: SHT_RELA, flags: SHF_INFO_LINK, data: &rela_text, nobits_size: 0, link: 9, info: 1, align: 8, entsize: 24 },
            S { name: ".rela.data", ty: SHT_RELA, flags: SHF_INFO_LINK, data: &rela_data, nobits_size: 0, link: 9, info: 3, align: 8, entsize: 24 },
            S { name: ".rela.data.rel.ro", ty: SHT_RELA, flags: SHF_INFO_LINK, data: &rela_relro, nobits_size: 0, link: 9, info: 5, align: 8, entsize: 24 },
            S { name: ".symtab", ty: SHT_SYMTAB, flags: 0, data: &symtab, nobits_size: 0, link: 10, info: first_global as u32, align: 8, entsize: 24 },
            S { name: ".strtab", ty: SHT_STRTAB, flags: 0, data: &strtab, nobits_size: 0, link: 0, info: 0, align: 1, entsize: 0 },
            S { name: ".shstrtab", ty: SHT_STRTAB, flags: 0, data: &[], nobits_size: 0, link: 0, info: 0, align: 1, entsize: 0 },
            S { name: ".note.GNU-stack", ty: SHT_PROGBITS, flags: 0, data: &[], nobits_size: 0, link: 0, info: 0, align: 1, entsize: 0 },
            S { name: ".eh_frame", ty: SHT_X86_64_UNWIND, flags: SHF_ALLOC, data: &self.eh_frame, nobits_size: 0, link: 0, info: 0, align: 8, entsize: 0 },
            S { name: ".rela.eh_frame", ty: SHT_RELA, flags: SHF_INFO_LINK, data: &rela_eh, nobits_size: 0, link: 9, info: 13, align: 8, entsize: 24 },
        ];
        for (k, c) in self.custom.iter().enumerate() {
            let index = sections.len() as u32 + 1;
            let (data, nobits_size): (&[u8], u64) = if c.ty == SHT_NOBITS { (&[], c.data.len() as u64) } else { (&c.data, 0) };
            sections.push(S { name: &c.name, ty: c.ty, flags: c.flags, data, nobits_size, link: 0, info: 0, align: c.align, entsize: if c.ty == SHT_INIT_ARRAY || c.ty == SHT_FINI_ARRAY { 8 } else { 0 } });
            sections.push(S { name: &rela_names[k], ty: SHT_RELA, flags: SHF_INFO_LINK, data: &rela_custom[k], nobits_size: 0, link: 9, info: index, align: 8, entsize: 24 });
        }
        let mut shstrtab = vec![0u8];
        let mut name_offs = Vec::new();
        for s in &sections {
            name_offs.push(shstrtab.len() as u32);
            shstrtab.extend_from_slice(s.name.as_bytes());
            shstrtab.push(0);
        }
        let mut out = vec![0u8; 64];
        let mut offsets = Vec::new();
        for (i, s) in sections.iter().enumerate() {
            let data: &[u8] = if s.name == ".shstrtab" { &shstrtab } else { s.data };
            let align = s.align.max(1) as usize;
            while out.len() % align != 0 {
                out.push(0);
            }
            offsets.push(out.len() as u64);
            out.extend_from_slice(data);
            let _ = i;
        }
        while out.len() % 8 != 0 {
            out.push(0);
        }
        let shoff = out.len() as u64;
        // Null section header.
        out.extend_from_slice(&[0u8; 64]);
        for (i, s) in sections.iter().enumerate() {
            let size = if s.ty == SHT_NOBITS {
                s.nobits_size
            } else if s.name == ".shstrtab" {
                shstrtab.len() as u64
            } else {
                s.data.len() as u64
            };
            out.extend_from_slice(&name_offs[i].to_le_bytes());
            out.extend_from_slice(&s.ty.to_le_bytes());
            out.extend_from_slice(&s.flags.to_le_bytes());
            out.extend_from_slice(&0u64.to_le_bytes()); // addr
            out.extend_from_slice(&offsets[i].to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&s.link.to_le_bytes());
            out.extend_from_slice(&s.info.to_le_bytes());
            out.extend_from_slice(&s.align.max(1).to_le_bytes());
            out.extend_from_slice(&s.entsize.to_le_bytes());
        }
        let shnum = sections.len() as u16 + 1;
        let shstrndx: u16 = 11;
        // ELF header.
        let mut h = Vec::with_capacity(64);
        h.extend_from_slice(&[0x7F, b'E', b'L', b'F', 2, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        h.extend_from_slice(&1u16.to_le_bytes()); // ET_REL
        h.extend_from_slice(&62u16.to_le_bytes()); // EM_X86_64
        h.extend_from_slice(&1u32.to_le_bytes());
        h.extend_from_slice(&0u64.to_le_bytes()); // entry
        h.extend_from_slice(&0u64.to_le_bytes()); // phoff
        h.extend_from_slice(&shoff.to_le_bytes());
        h.extend_from_slice(&0u32.to_le_bytes()); // flags
        h.extend_from_slice(&64u16.to_le_bytes()); // ehsize
        h.extend_from_slice(&0u16.to_le_bytes()); // phentsize
        h.extend_from_slice(&0u16.to_le_bytes()); // phnum
        h.extend_from_slice(&64u16.to_le_bytes()); // shentsize
        h.extend_from_slice(&shnum.to_le_bytes());
        h.extend_from_slice(&shstrndx.to_le_bytes());
        out[..64].copy_from_slice(&h);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readelf_accepts_object() {
        let mut o = Object::new();
        let f = o.place(Section::Text, 1, 16, 0xCC);
        o.text[f as usize] = 0xC3;
        let d = o.place(Section::Data, 8, 8, 0);
        let fsym = o.add_symbol(Symbol { name: "f".into(), kind: SymKind::Func, global: true, weak: false, visibility: 0, def: Some((Section::Text, f, 1)) });
        let _local = o.add_symbol(Symbol { name: ".str.0".into(), kind: SymKind::Object, global: false, weak: false, visibility: 0, def: Some((Section::Rodata, 0, 0)) });
        let ext = o.add_symbol(Symbol { name: "puts".into(), kind: SymKind::NoType, global: true, weak: false, visibility: 0, def: None });
        let _p = o.add_symbol(Symbol { name: "p".into(), kind: SymKind::Object, global: true, weak: false, visibility: 0, def: Some((Section::Data, d, 8)) });
        o.data_relocs.push(Reloc { offset: d, sym: fsym, kind: RelocKind::Abs64, addend: 0 });
        o.text_relocs.push(Reloc { offset: 0, sym: ext, kind: RelocKind::Plt32, addend: -4 });
        let bytes = o.write();
        assert_eq!(&bytes[..4], b"\x7fELF");
        let path = std::env::temp_dir().join(format!("frc-elf-test-{}.o", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        if let Ok(out) = std::process::Command::new("readelf").arg("-a").arg("-W").arg(&path).output() {
            let text = String::from_utf8_lossy(&out.stdout);
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success() && err.trim().is_empty(), "readelf failed: {err}");
            assert!(text.contains("REL (Relocatable file)"), "{text}");
            assert!(text.contains("R_X86_64_PLT32") && text.contains("puts"), "{text}");
            assert!(text.contains("R_X86_64_64") && text.contains(" f"), "{text}");
            assert!(text.contains("LOCAL  DEFAULT    2 .str.0"), "{text}");
        }
        let _ = std::fs::remove_file(&path);
    }
}

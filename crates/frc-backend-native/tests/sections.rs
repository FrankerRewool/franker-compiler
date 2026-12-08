//! The flags of GNU `section("s")` data sections (docs/COMPAT_AUDIT.md
//! §41.4): read-only data is `A`, writable data `WA`, and constant data
//! with relocations `WA` too, as gcc -fPIC and Cranelift make it (the
//! dynamic linker writes the addresses; in an `A` section they would be
//! text relocations). Constant data with relocations shares a section
//! with read-only data, which then becomes `WA`; writable data next to
//! constant data is a section type conflict, as in gcc.

use frc_backend_native::NativeBackend;
use frc_codegen::{Backend, CodegenOptions, Target};

const SHF_WRITE: u64 = 1;
const SHF_ALLOC: u64 = 2;

fn compile(text: &str) -> Result<Vec<u8>, String> {
    let m = frc_ir::parser::parse_module(text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(frc_ir_verifier::verify_module(&m), vec![], "{text}");
    let mut be = NativeBackend::new(Target::parse("x86_64-unknown-linux-gnu").unwrap()).unwrap();
    be.compile_module(&m, &CodegenOptions { pic: true, verify: true, ..Default::default() }).map(|(o, _)| o.bytes).map_err(|e| e.to_string())
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// The flags and size of the section `name` of an ELF64 object.
fn section(obj: &[u8], name: &str) -> Option<(u64, u64)> {
    let shoff = usize::try_from(u64_at(obj, 0x28)).unwrap();
    let (entsize, count, strndx) = (usize::from(u16_at(obj, 0x3a)), usize::from(u16_at(obj, 0x3c)), usize::from(u16_at(obj, 0x3e)));
    let header = |i: usize| shoff + i * entsize;
    let strtab = usize::try_from(u64_at(obj, header(strndx) + 0x18)).unwrap();
    (0..count).find_map(|i| {
        let start = strtab + usize::try_from(u32_at(obj, header(i))).unwrap();
        let end = start + obj[start..].iter().position(|&c| c == 0).unwrap();
        (&obj[start..end] == name.as_bytes()).then(|| (u64_at(obj, header(i) + 8), u64_at(obj, header(i) + 0x20)))
    })
}

const MODULE: &str = r#"module "t"

global local @target size 4 align 4 = [01 00 00 00]
global local used section "only_const" @a size 4 align 4 const = [02 00 00 00]
global local used section "const_with_relocs" @b size 8 align 8 const = [00 00 00 00 00 00 00 00] reloc +0 -> @target
global local used section "const_then_relocs" @c size 4 align 4 const = [03 00 00 00]
global local used section "const_then_relocs" @d size 8 align 8 const = [00 00 00 00 00 00 00 00] reloc +0 -> @target
global local used section "relocs_then_const" @e size 8 align 8 const = [00 00 00 00 00 00 00 00] reloc +0 -> @target
global local used section "relocs_then_const" @f size 4 align 4 const = [04 00 00 00]
global local used section "writable" @g size 4 align 4 = [05 00 00 00]
"#;

#[test]
fn constant_data_with_relocations_is_writable() {
    let obj = compile(MODULE).unwrap();
    let flags = |name| section(&obj, name).unwrap_or_else(|| panic!("no section {name}")).0;
    assert_eq!(flags("only_const"), SHF_ALLOC);
    assert_eq!(flags("const_with_relocs"), SHF_ALLOC | SHF_WRITE);
    assert_eq!(flags("const_then_relocs"), SHF_ALLOC | SHF_WRITE);
    assert_eq!(flags("relocs_then_const"), SHF_ALLOC | SHF_WRITE);
    assert_eq!(flags("writable"), SHF_ALLOC | SHF_WRITE);
    // Both objects of a shared section are in it: 4 bytes, padding, 8.
    assert_eq!(section(&obj, "const_then_relocs").unwrap().1, 16);
    assert_eq!(section(&obj, "relocs_then_const").unwrap().1, 12);
}

#[test]
fn writable_data_next_to_constant_data_is_a_conflict() {
    let writable = "@w size 8 align 8 = [00 00 00 00 00 00 00 00]";
    for constant in ["@k size 8 align 8 const = [02 00 00 00 00 00 00 00]", "@k size 8 align 8 const = [00 00 00 00 00 00 00 00] reloc +0 -> @target"] {
        for (first, second) in [(writable, constant), (constant, writable)] {
            let text = format!("module \"t\"\n\nglobal local @target size 4 align 4 = [01 00 00 00]\nglobal local used section \"s\" {first}\nglobal local used section \"s\" {second}\n");
            let err = compile(&text).expect_err(&text);
            assert!(err.contains("section type conflict"), "{err}\n{text}");
        }
    }
}

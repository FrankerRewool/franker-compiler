//! Textual FIR.

use crate::function::{CallEffect, Function, InlineHint, InstKind, Linkage, SymAttrs, Terminator, Value, Visibility};
use crate::module::{GlobalInit, Module, RelocTarget};
use std::fmt::Write;

pub fn print_module(m: &Module) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "module \"{}\"", m.name);
    for (i, g) in m.globals.iter().enumerate() {
        let _ = write!(s, "global {}{} @{} size {} align {}", linkage(g.linkage), sym_attrs(&g.sym), g.name, g.size, g.align);
        if g.thread_local {
            s.push_str(" thread_local");
        }
        if g.is_const {
            s.push_str(" const");
        }
        match &g.init {
            None => {}
            Some(GlobalInit::Zero) => s.push_str(" = zero"),
            Some(GlobalInit::Bytes { bytes, relocs }) => {
                s.push_str(" = [");
                for (k, b) in bytes.iter().enumerate() {
                    if k > 0 {
                        s.push(' ');
                    }
                    let _ = write!(s, "{b:02x}");
                }
                s.push(']');
                for r in relocs {
                    let t = match r.target {
                        RelocTarget::Global(g) => format!("@{}", m.globals[g.index()].name),
                        RelocTarget::Func(f) => format!("@{}", m.functions[f.index()].name),
                    };
                    let _ = write!(s, " reloc +{} -> {t}", r.offset);
                    if r.addend != 0 {
                        let _ = write!(s, "{:+}", r.addend);
                    }
                }
            }
        }
        let _ = writeln!(s, "  ; g{i}");
    }
    let target = |t: RelocTarget| match t {
        RelocTarget::Global(g) => &m.globals[g.index()].name,
        RelocTarget::Func(f) => &m.functions[f.index()].name,
    };
    for a in &m.aliases {
        let _ = writeln!(s, "alias {}{} @{} = @{}", linkage(a.linkage), sym_attrs(&a.sym), a.name, target(a.target));
    }
    for (kw, list) in [("ctor", &m.ctors), ("dtor", &m.dtors)] {
        for (p, f) in list {
            let _ = writeln!(s, "{kw} {p} @{}", m.functions[f.index()].name);
        }
    }
    for f in &m.functions {
        s.push('\n');
        print_function(&mut s, f, m);
    }
    s
}

/// ` weak hidden used section "s"` (empty for the defaults).
fn sym_attrs(a: &SymAttrs) -> String {
    let mut s = String::new();
    if a.weak {
        s.push_str(" weak");
    }
    s.push_str(match a.visibility {
        Visibility::Default => "",
        Visibility::Hidden => " hidden",
        Visibility::Protected => " protected",
        Visibility::Internal => " internal",
    });
    if a.used {
        s.push_str(" used");
    }
    if a.noreturn {
        s.push_str(" noreturn");
    }
    s.push_str(match a.inline {
        InlineHint::Default => "",
        InlineHint::Never => " noinline",
        InlineHint::Always => " alwaysinline",
    });
    s.push_str(match a.effect {
        CallEffect::Any => "",
        CallEffect::ReadOnly => " pure",
        CallEffect::None => " const",
    });
    if let Some(sec) = &a.section {
        let _ = write!(s, " section \"{}\"", sec.replace('\\', "\\\\").replace('"', "\\\""));
    }
    s
}

fn linkage(l: Linkage) -> &'static str {
    match l {
        Linkage::Export => "export",
        Linkage::Local => "local",
        Linkage::Import => "import",
    }
}

fn sig_params(f: &Function, params: &[Value]) -> String {
    params.iter().map(|&v| format!("{v}: {}", f.value_type(v).name())).collect::<Vec<_>>().join(", ")
}

fn ext_suffix(e: crate::ArgExt) -> String {
    match e {
        crate::ArgExt::None => String::new(),
        crate::ArgExt::Sext => " sext".into(),
        crate::ArgExt::Zext => " zext".into(),
        crate::ArgExt::ByVal { size, align: 8 } => format!(" byval({size})"),
        crate::ArgExt::ByVal { size, align } => format!(" byval({size}, {align})"),
    }
}

pub(crate) fn sig_string(sig: &crate::Signature) -> String {
    let mut s = String::from("(");
    let params: Vec<String> = sig
        .params
        .iter()
        .enumerate()
        .map(|(i, t)| format!("{}{}", t.name(), ext_suffix(sig.param_ext.get(i).copied().unwrap_or_default())))
        .collect();
    s.push_str(&params.join(", "));
    if sig.variadic {
        if !sig.params.is_empty() {
            s.push_str(", ");
        }
        s.push_str("...");
    }
    s.push(')');
    if let Some(r) = sig.ret {
        let _ = write!(s, " -> {}{}", r.name(), ext_suffix(sig.ret_ext));
        if let Some(r2) = sig.ret2 {
            let _ = write!(s, ", {}", r2.name());
        }
    }
    s
}

pub fn print_function(s: &mut String, f: &Function, m: &Module) {
    let _ = write!(s, "func {}{} @{}{}", linkage(f.linkage), sym_attrs(&f.sym), f.name, sig_string(&f.sig));
    if f.is_declaration() {
        s.push_str(";\n");
        return;
    }
    s.push_str(" {\n");
    for (i, ss) in f.stack_slots.iter().enumerate() {
        let _ = write!(s, "  ss{i} = stack_slot size {} align {}", ss.size, ss.align);
        if let Some(name) = f.slot_names.get(i).and_then(|n| n.as_deref()) {
            let _ = write!(s, " name \"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""));
        }
        s.push('\n');
    }
    for (i, sg) in f.signatures.iter().enumerate() {
        let _ = writeln!(s, "  sig{i} = {}", sig_string(sg));
    }
    for &b in &f.layout {
        let bd = f.block(b);
        let _ = write!(s, "{b}");
        if !bd.params.is_empty() {
            let _ = write!(s, "({})", sig_params(f, &bd.params));
        }
        s.push_str(":\n");
        for &i in &bd.insts {
            let inst = f.inst(i);
            s.push_str("  ");
            if let Some(r) = inst.result {
                let _ = write!(s, "{r} = ");
            }
            print_inst(s, f, m, &inst.kind, inst.result);
            if f.typed_accesses.contains(&i) {
                s.push_str(" !tbaa");
            }
            s.push('\n');
        }
        s.push_str("  ");
        match &bd.term {
            None => s.push_str("<no terminator>"),
            Some(t) => print_term(s, t),
        }
        s.push('\n');
    }
    s.push_str("}\n");
}

fn args(vs: &[Value]) -> String {
    vs.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

fn block_args(b: crate::Block, vs: &[Value]) -> String {
    if vs.is_empty() {
        format!("{b}")
    } else {
        format!("{b}({})", args(vs))
    }
}

fn print_inst(s: &mut String, f: &Function, m: &Module, k: &InstKind, result: Option<Value>) {
    // Every instruction with a result spells the result type as a mnemonic
    // suffix (`add.i32`), so the text form is self-describing and parses
    // without type inference.
    let sfx = result.map(|r| format!(".{}", f.value_type(r).name())).unwrap_or_default();
    let mem = |ptr: &Value, offset: i32| if offset == 0 { format!("{ptr}") } else { format!("{ptr}{offset:+}") };
    let vol = |v: bool| if v { "volatile " } else { "" };
    let _ = match k {
        InstKind::Iconst(v) => write!(s, "iconst{sfx} {v}"),
        InstKind::Fconst(v) => write!(s, "fconst{sfx} {v:?}"),
        InstKind::F80const(v) => {
            let b = v.to_bits();
            write!(s, "fconst{sfx} x87:{:04x}:{:016x}", (b >> 64) as u16, b as u64)
        }
        InstKind::IntBinary { op, lhs, rhs } => write!(s, "{}{sfx} {lhs}, {rhs}", op.name()),
        InstKind::FloatBinary { op, lhs, rhs } => write!(s, "{}{sfx} {lhs}, {rhs}", op.name()),
        InstKind::Ineg(v) => write!(s, "ineg{sfx} {v}"),
        InstKind::Bnot(v) => write!(s, "bnot{sfx} {v}"),
        InstKind::Fneg(v) => write!(s, "fneg{sfx} {v}"),
        InstKind::Fsqrt(v) => write!(s, "fsqrt{sfx} {v}"),
        InstKind::IntUnary { op, arg } => write!(s, "{}{sfx} {arg}", op.name()),
        InstKind::FrameAddr => write!(s, "frame_addr{sfx}"),
        InstKind::ReturnAddr => write!(s, "return_addr{sfx}"),
        InstKind::Alloca { size, align } => write!(s, "alloca{sfx} {size}, {align}"),
        InstKind::Icmp { cc, lhs, rhs } => write!(s, "icmp{sfx} {} {lhs}, {rhs}", cc.name()),
        InstKind::Fcmp { cc, lhs, rhs } => write!(s, "fcmp{sfx} {} {lhs}, {rhs}", cc.name()),
        InstKind::Cast { op, arg } => write!(s, "{}{sfx} {arg}", op.name()),
        InstKind::Select { cond, then, els } => write!(s, "select{sfx} {cond}, {then}, {els}"),
        InstKind::PtrAdd { ptr, offset } => write!(s, "ptr_add{sfx} {ptr}, {offset}"),
        InstKind::Load { ptr, offset, volatile } => write!(s, "load{sfx} {}{}", vol(*volatile), mem(ptr, *offset)),
        InstKind::Store { value, ptr, offset, volatile } => write!(s, "store {}{value}, {}", vol(*volatile), mem(ptr, *offset)),
        InstKind::StackAddr(ss) => write!(s, "stack_addr{sfx} {ss}"),
        InstKind::GlobalAddr(g) => write!(s, "global_addr{sfx} @{}", m.globals[g.index()].name),
        InstKind::FuncAddr(fr) => write!(s, "func_addr{sfx} @{}", m.functions[fr.index()].name),
        InstKind::Call { callee, args: a } => write!(s, "call{sfx} @{}({})", m.functions[callee.index()].name, args(a)),
        InstKind::CallIndirect { sig, callee, args: a } => write!(s, "call_indirect{sfx} {sig}, {callee}({})", args(a)),
        InstKind::Memcpy { dst, src, size } => write!(s, "memcpy {dst}, {src}, {size}"),
        InstKind::Memset { dst, byte, size } => write!(s, "memset {dst}, {byte}, {size}"),
        InstKind::VaStart { ap } => write!(s, "va_start {ap}"),
        InstKind::Result2(v) => write!(s, "result2{sfx} {v}"),
        InstKind::Splat(v) => write!(s, "splat{sfx} {v}"),
        InstKind::Reduce { op, arg } => write!(s, "reduce{sfx} {} {arg}", op.name()),
        InstKind::Widen { op, arg, high } => write!(s, "widen{sfx} {} {} {arg}", op.name(), if *high { "hi" } else { "lo" }),
        InstKind::Narrow { op, lo, hi } => write!(s, "narrow{sfx} {} {lo}, {hi}", op.name()),
        InstKind::AtomicLoad { ptr, order } => write!(s, "atomic_load{sfx} {} {ptr}", order.name()),
        InstKind::AtomicStore { value, ptr, order } => write!(s, "atomic_store {} {value}, {ptr}", order.name()),
        InstKind::AtomicRmw { op, ptr, value, order } => write!(s, "atomic_rmw{sfx} {} {} {ptr}, {value}", op.name(), order.name()),
        InstKind::AtomicCas { ptr, expected, desired, order, failure } => write!(s, "atomic_cas{sfx} {} {} {ptr}, {expected}, {desired}", order.name(), failure.name()),
        InstKind::Fence { order, signal_only } => write!(s, "{} {}", if *signal_only { "compiler_fence" } else { "fence" }, order.name()),
        InstKind::Asm(a) => {
            let ops = a.operands.iter().map(asm_operand).collect::<Vec<_>>().join(", ");
            let mut clob = format!("gpr {:#06x}, xmm {:#06x}", a.clobbers.gpr, a.clobbers.xmm);
            if a.clobbers.memory {
                clob.push_str(", memory");
            }
            if a.clobbers.cc {
                clob.push_str(", cc");
            }
            write!(s, "asm{sfx} {}{} [{ops}] ({}) clobber({clob}) labels {}", if a.basic { "basic " } else { "" }, quote(&a.template), args(&a.args), a.labels)
        }
    };
}

/// A string in the text form: `\\`, `\"`, `\n`, `\t` and `\xHH` for the
/// other control characters (the parser reads them back).
fn quote(t: &str) -> String {
    let mut q = String::with_capacity(t.len() + 2);
    q.push('"');
    for c in t.chars() {
        match c {
            '\\' => q.push_str("\\\\"),
            '"' => q.push_str("\\\""),
            '\n' => q.push_str("\\n"),
            '\t' => q.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                let _ = write!(q, "\\x{:02x}", c as u32);
            }
            c => q.push(c),
        }
    }
    q.push('"');
    q
}

/// `in|out[&] KIND SIZE [noarg]`, KIND: `gpr:0xMASK`, `xmm:0xMASK`, `mem`,
/// `imm:V`, `flag:CC`, `tied:N`.
fn asm_operand(o: &crate::AsmOperand) -> String {
    let kind = match o.kind {
        crate::AsmOperandKind::Gpr(m) => format!("gpr:{m:#06x}"),
        crate::AsmOperandKind::Xmm(m) => format!("xmm:{m:#06x}"),
        crate::AsmOperandKind::Mem => "mem".to_string(),
        crate::AsmOperandKind::Imm(v) => format!("imm:{v}"),
        crate::AsmOperandKind::Flag(cc) => format!("flag:{cc}"),
        crate::AsmOperandKind::Tied(k) => format!("tied:{k}"),
    };
    format!("{}{} {kind} {}{}", if o.output { "out" } else { "in" }, if o.early_clobber { "&" } else { "" }, o.size, if o.arg.is_none() { " noarg" } else { "" })
}

fn print_term(s: &mut String, t: &Terminator) {
    let _ = match t {
        Terminator::Ret(None) => write!(s, "ret"),
        Terminator::Ret(Some(v)) => write!(s, "ret {v}"),
        Terminator::Ret2(a, b) => write!(s, "ret {a}, {b}"),
        Terminator::Br { target, args: a } => write!(s, "br {}", block_args(*target, a)),
        Terminator::CondBr { cond, then, then_args, els, els_args } => {
            write!(s, "condbr {cond}, {}, {}", block_args(*then, then_args), block_args(*els, els_args))
        }
        Terminator::Switch { value, default, cases } => {
            let cs = cases.iter().map(|(v, b)| format!("{v}: {b}")).collect::<Vec<_>>().join(", ");
            write!(s, "switch {value}, default {default} [{cs}]")
        }
        Terminator::Unreachable => write!(s, "unreachable"),
        Terminator::Trap => write!(s, "trap"),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IntBinOp, IntCC, Linkage, Signature, Type};

    #[test]
    fn prints_function() {
        let mut m = Module::new("t.c");
        let sig = Signature::new(vec![Type::I32], Some(Type::I32), false);
        let fr = m.declare_function("twice", sig, Linkage::Export);
        let f = m.func_mut(fr);
        let e = f.create_block();
        let x = f.append_block_param(e, Type::I32);
        let two = f.ins(e).iconst(Type::I32, 2);
        let r = f.ins(e).int_binary(IntBinOp::Mul, x, two);
        let z = f.ins(e).iconst(Type::I32, 0);
        let c = f.ins(e).icmp(IntCC::Sgt, r, z);
        let b1 = f.create_block();
        let b2 = f.create_block();
        f.ins(e).condbr(c, b1, vec![r], b2, vec![]);
        let p = f.append_block_param(b1, Type::I32);
        f.ins(b1).ret(Some(p));
        f.ins(b2).ret(Some(z));
        let s = print_module(&m);
        assert_eq!(
            s,
            "module \"t.c\"\n\nfunc export @twice(i32) -> i32 {\nbb0(v0: i32):\n  v1 = iconst.i32 2\n  v2 = mul.i32 v0, v1\n  v3 = iconst.i32 0\n  v4 = icmp.i1 sgt v2, v3\n  condbr v4, bb1(v2), bb2\nbb1(v5: i32):\n  ret v5\nbb2:\n  ret v3\n}\n"
        );
    }
}

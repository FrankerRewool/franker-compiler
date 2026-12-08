//! Audit R3 (docs/COMPAT_AUDIT.md §43): the x86-64 code franker-native emits
//! for FIR `umulhi` (one-operand `mul`, the high half in `rdx`), for an
//! `i64` `umulhi` and `mul` of the same operands next to each other (one
//! `mul` gives both halves), and for an add or subtract of a carry
//! (`adc`/`sbb`, R3b). Whether the code computes the right values is
//! checked by `tests/programs/78_wide_arith.c` and `frc-fuzz`.

use frc_codegen::{Backend, CodegenOptions, Target};
use frc_backend_native::NativeBackend;

/// The assembly listing of one function compiled from FIR text.
fn listing(body: &str, params: &str, ret: &str) -> String {
    let text = format!("module \"t\"\n\nfunc export @f({params}){ret} {{\n{body}}}\n");
    let m = frc_ir::parser::parse_module(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(frc_ir_verifier::verify_module(&m), vec![], "{text}");
    let mut be = NativeBackend::new(Target::parse("x86_64-unknown-linux-gnu").unwrap()).unwrap();
    let (_, stats) = be.compile_module(&m, &CodegenOptions { pic: true, verify: true, want_asm: true, ..Default::default() }).unwrap();
    stats.asm.expect("listing")
}

/// The number of instructions with this mnemonic.
fn count(l: &str, mnemonic: &str) -> usize {
    l.lines().filter(|line| line.split_whitespace().next() == Some(mnemonic)).count()
}

#[test]
fn high_multiplication_is_one_mul() {
    let l = listing("bb0(v0: i64, v1: i64):\n  v2 = umulhi.i64 v0, v1\n  ret v2\n", "i64, i64", " -> i64");
    assert_eq!(count(&l, "mul"), 1, "{l}");
    assert_eq!(count(&l, "imul"), 0, "{l}");
    assert!(l.lines().any(|i| i.split_whitespace().next() == Some("mov") && i.trim_end().ends_with(", rdx")), "{l}");
}

#[test]
fn a_constant_factor_is_put_in_r11() {
    // `mul` has no immediate form.
    let l = listing("bb0(v0: i64):\n  v1 = iconst.i64 19\n  v2 = umulhi.i64 v0, v1\n  ret v2\n", "i64", " -> i64");
    assert!(l.lines().any(|i| i.trim() == "mul r11"), "{l}");
}

#[test]
fn an_adjacent_pair_shares_one_mul() {
    // Both orders, and the operands of the second swapped.
    for body in [
        "bb0(v0: i64, v1: i64):\n  v2 = umulhi.i64 v0, v1\n  v3 = mul.i64 v0, v1\n  v4 = xor.i64 v2, v3\n  ret v4\n",
        "bb0(v0: i64, v1: i64):\n  v2 = mul.i64 v0, v1\n  v3 = umulhi.i64 v0, v1\n  v4 = xor.i64 v2, v3\n  ret v4\n",
        "bb0(v0: i64, v1: i64):\n  v2 = umulhi.i64 v0, v1\n  v3 = mul.i64 v1, v0\n  v4 = sub.i64 v2, v3\n  ret v4\n",
        "bb0(v0: i64, v1: i64):\n  v2 = mul.i64 v1, v0\n  v3 = umulhi.i64 v0, v1\n  v4 = sub.i64 v2, v3\n  ret v4\n",
    ] {
        let l = listing(body, "i64, i64", " -> i64");
        assert_eq!(count(&l, "mul"), 1, "{body}\n{l}");
        assert_eq!(count(&l, "imul"), 0, "{body}\n{l}");
    }
}

#[test]
fn a_pair_apart_or_of_other_operands_keeps_two_multiplications() {
    for body in [
        // An instruction between the two.
        "bb0(v0: i64, v1: i64):\n  v2 = umulhi.i64 v0, v1\n  v3 = add.i64 v2, v0\n  v4 = mul.i64 v0, v1\n  v5 = xor.i64 v3, v4\n  ret v5\n",
        // Other operands.
        "bb0(v0: i64, v1: i64):\n  v2 = umulhi.i64 v0, v1\n  v3 = mul.i64 v0, v0\n  v4 = xor.i64 v2, v3\n  ret v4\n",
    ] {
        let l = listing(body, "i64, i64", " -> i64");
        assert_eq!(count(&l, "mul"), 1, "{body}\n{l}");
        assert_eq!(count(&l, "imul"), 1, "{body}\n{l}");
    }
}

#[test]
fn a_32_bit_product_is_no_pair() {
    // `umulhi` is i64 only; a 32-bit `mul` next to nothing of the kind.
    let l = listing("bb0(v0: i32, v1: i32):\n  v2 = mul.i32 v0, v1\n  ret v2\n", "i32, i32", " -> i32");
    assert_eq!(count(&l, "mul"), 0, "{l}");
    assert_eq!(count(&l, "imul"), 1, "{l}");
}

/// The number of `setcc` instructions.
fn sets(l: &str) -> usize {
    l.lines().filter(|line| line.split_whitespace().next().is_some_and(|m| m.starts_with("set"))).count()
}

#[test]
fn a_128_bit_add_is_add_and_adc() {
    // As irgen writes it, the carry on either side, compared either way,
    // with either operand of the low add.
    for (carry, body) in [
        ("icmp.i1 ult v4, v0", "v8 = add.i64 v7, v6"),
        ("icmp.i1 ult v4, v2", "v8 = add.i64 v7, v6"),
        ("icmp.i1 ugt v0, v4", "v8 = add.i64 v6, v7"),
    ] {
        let fir = format!("bb0(v0: i64, v1: i64, v2: i64, v3: i64):
  v4 = add.i64 v0, v2
  v5 = {carry}
  v6 = zext.i64 v5
  v7 = add.i64 v1, v3
  {body}
  ret v4, v8
");
        let l = listing(&fir, "i64, i64, i64, i64", " -> i64, i64");
        assert_eq!((count(&l, "add"), count(&l, "adc"), count(&l, "cmp"), sets(&l)), (1, 1, 0, 0), "{fir}
{l}");
    }
}

#[test]
fn a_128_bit_subtract_is_sub_and_sbb() {
    // The borrow compared before or after the low subtract.
    for (first, second) in [("v4 = sub.i64 v0, v2", "v5 = icmp.i1 ult v0, v2"), ("v5 = icmp.i1 ult v0, v2", "v4 = sub.i64 v0, v2")] {
        let fir = format!("bb0(v0: i64, v1: i64, v2: i64, v3: i64):
  {first}
  {second}
  v6 = zext.i64 v5
  v7 = sub.i64 v1, v3
  v8 = sub.i64 v7, v6
  ret v4, v8
");
        let l = listing(&fir, "i64, i64, i64, i64", " -> i64, i64");
        assert_eq!((count(&l, "sub"), count(&l, "sbb"), count(&l, "cmp"), sets(&l)), (1, 1, 0, 0), "{fir}
{l}");
    }
}

#[test]
fn a_carry_from_a_compare_is_cmp_and_adc() {
    // `n += (a < b)`, 64 and 32 bits; `n -= (a > b)`.
    for (ty, f) in [("i64", "add"), ("i32", "add"), ("i64", "sub")] {
        let fir = format!("bb0(v0: {ty}, v1: {ty}, v2: {ty}):
  v3 = icmp.i1 ugt v1, v0
  v4 = zext.{ty} v3
  v5 = {f}.{ty} v2, v4
  ret v5
");
        let l = listing(&fir, &format!("{ty}, {ty}, {ty}"), &format!(" -> {ty}"));
        let carry = if f == "add" { "adc" } else { "sbb" };
        assert_eq!((count(&l, "cmp"), count(&l, carry), sets(&l)), (1, 1, 0), "{fir}
{l}");
        assert!(l.lines().any(|i| i.split_whitespace().next() == Some(carry) && i.trim_end().ends_with(", 0")), "{fir}
{l}");
    }
}

#[test]
fn a_high_add_before_the_low_one_is_not_merged() {
    // Computed before the low add (which may reuse the registers of its
    // operands): emitted on its own, then `adc d, 0`.
    let fir = "bb0(v0: i64, v1: i64, v2: i64, v3: i64):
  v7 = add.i64 v1, v3
  v4 = add.i64 v0, v2
  v5 = icmp.i1 ult v4, v0
  v6 = zext.i64 v5
  v8 = add.i64 v7, v6
  ret v4, v8
";
    let l = listing(fir, "i64, i64, i64, i64", " -> i64, i64");
    assert_eq!((count(&l, "add"), count(&l, "adc"), count(&l, "cmp"), sets(&l)), (2, 1, 0, 0), "{l}");
}

#[test]
fn other_carries_keep_setcc() {
    for body in [
        // A signed compare.
        "bb0(v0: i64, v1: i64, v2: i64):
  v3 = icmp.i1 slt v0, v1
  v4 = zext.i64 v3
  v5 = add.i64 v2, v4
  ret v5
",
        // The carry used twice.
        "bb0(v0: i64, v1: i64, v2: i64):
  v3 = icmp.i1 ult v0, v1
  v4 = zext.i64 v3
  v5 = add.i64 v2, v4
  v6 = xor.i64 v5, v4
  ret v6
",
        // Code between the compare and the add, which is not the low add.
        "bb0(v0: i64, v1: i64, v2: i64):
  v3 = icmp.i1 ult v0, v1
  v9 = mul.i64 v2, v2
  v4 = zext.i64 v3
  v5 = add.i64 v9, v4
  ret v5
",
        // Subtracted from the carry.
        "bb0(v0: i64, v1: i64, v2: i64):
  v3 = icmp.i1 ult v0, v1
  v4 = zext.i64 v3
  v5 = sub.i64 v4, v2
  ret v5
",
        // 16 bits.
        "bb0(v0: i64, v1: i64, v2: i16):
  v3 = icmp.i1 ult v0, v1
  v4 = zext.i16 v3
  v5 = add.i16 v2, v4
  v6 = zext.i64 v5
  ret v6
",
    ] {
        let params = if body.contains("v2: i16") { "i64, i64, i16" } else { "i64, i64, i64" };
        let l = listing(body, params, " -> i64");
        assert_eq!((count(&l, "adc"), count(&l, "sbb"), sets(&l)), (0, 0, 1), "{body}
{l}");
    }
}

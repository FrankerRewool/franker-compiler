//! GNU attribute names, shared by the preprocessor (glibc's empty
//! `__attribute__` macro, docs/COMPAT_AUDIT.md §16) and the parser and
//! sema (§20).

/// Attributes without effect on the meaning of a correct program as gcc
/// compiles it: diagnostics (`format`, `deprecated`, …), assumptions the
/// optimizer may use (`nonnull`, `pure`, `const`, `noreturn`, …) and
/// optimization requests (`always_inline`, `cold`, `target`, …). frcc
/// accepts them anywhere; removing them is harmless. Those in [`USED`]
/// frcc acts on (G5, §24); the others it ignores. (`may_alias` is not
/// one: frcc has type-based alias analysis; nor is `used`.)
pub const HINTS: &[&str] = &[
    "access", "alloc_align", "alloc_size", "always_inline", "artificial", "assume_aligned", "cold", "const",
    "deprecated", "designated_init", "error", "externally_visible", "fallthrough", "fd_arg", "fd_arg_read",
    "fd_arg_write", "flatten", "format", "format_arg", "hot", "leaf", "malloc", "maybe_unused", "no_instrument_function",
    "no_sanitize", "no_sanitize_address", "no_sanitize_undefined", "no_stack_protector", "noclone", "nodiscard",
    "noinline", "noipa", "nonnull", "nonstring", "noreturn", "nothrow", "null_terminated_string_arg", "optimize",
    "pure", "returns_nonnull", "sentinel", "target", "unavailable", "unused", "warn_unused_result", "warning",
];

/// Attributes frcc implements with gcc's meaning (layout, §20; symbols,
/// §22; `cleanup`, §24; `mode` and `transparent_union`, §34): an empty
/// `__attribute__` macro does not remove them.
pub const IMPLEMENTED: &[&str] =
    &["aligned", "packed", "weak", "alias", "visibility", "section", "used", "constructor", "destructor", "cleanup", "mode", "transparent_union"];

/// A machine mode named by gcc's `mode` attribute, as x86-64 gcc knows it
/// (docs/COMPAT_AUDIT.md §34).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MachineMode {
    /// An integer mode of this many bytes: `QI` `HI` `SI` `DI` `TI`, and
    /// the target's `byte` (1), `word`, `pointer`, `unwind_word`,
    /// `libgcc_cmp_return`, `libgcc_shift_count` (8 on x86-64).
    Int(u64),
    /// `SF` (`float`), `DF` (`double`), `XF` (`long double`): their size.
    Float(u64),
    /// A floating mode of a type frcc does not have: `TF` (`__float128`),
    /// `HF` (`_Float16`), `BF` (`__bf16`).
    OtherFloat,
    /// A complex mode (`SC`, `DC`, …, `CQI`, …): frcc has no `_Complex`.
    Complex,
    /// A vector mode (`V4SF`, `V2DI`, …): frcc has no vector types.
    Vector,
}

/// Why a mode name is refused (gcc's two errors).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeError {
    /// "unknown machine mode 'X'".
    Unknown,
    /// "unable to emulate 'X'": a mode gcc knows but no type has (`OI`,
    /// `XI`, `BLK`, the condition-code and fixed-point modes).
    Unusable,
}

impl ModeError {
    /// gcc's message for mode `name` (shown without its `__…__`).
    pub fn message(self, name: &str) -> String {
        match self {
            ModeError::Unknown => format!("unknown machine mode '{}'", normalize(name)),
            ModeError::Unusable => format!("unable to emulate '{}'", normalize(name)),
        }
    }
}

/// The mode an attribute argument names, without GNU's optional `__…__`
/// (`__word__` is `word`); mode names are case-sensitive.
pub fn machine_mode(name: &str) -> Result<MachineMode, ModeError> {
    let n = normalize(name);
    Ok(match n {
        "QI" | "byte" => MachineMode::Int(1),
        "HI" => MachineMode::Int(2),
        "SI" => MachineMode::Int(4),
        "DI" | "word" | "pointer" | "unwind_word" | "libgcc_cmp_return" | "libgcc_shift_count" => MachineMode::Int(8),
        "TI" => MachineMode::Int(16),
        "SF" => MachineMode::Float(4),
        "DF" => MachineMode::Float(8),
        "XF" => MachineMode::Float(16),
        "TF" | "HF" | "BF" => MachineMode::OtherFloat,
        "SC" | "DC" | "XC" | "TC" | "HC" | "BC" | "CQI" | "CHI" | "CSI" | "CDI" | "CTI" => MachineMode::Complex,
        "OI" | "XI" | "BLK" | "QQ" | "HQ" | "SQ" | "DQ" | "TQ" | "UQQ" | "UHQ" | "USQ" | "UDQ" | "UTQ" | "HA" | "SA" | "DA" | "TA" | "UHA" | "USA" | "UDA" | "UTA" => {
            return Err(ModeError::Unusable)
        }
        _ if n.starts_with("CC") && n[2..].chars().all(|c| c.is_ascii_uppercase()) => return Err(ModeError::Unusable),
        _ => match n.strip_prefix('V').map(|r| r.split_at(r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len()))) {
            // `V<n><scalar>`: n a power of two from 1 to 64.
            Some((count, scalar))
                if count.parse::<u32>().is_ok_and(|c| c.is_power_of_two() && c <= 64)
                    && matches!(scalar, "QI" | "HI" | "SI" | "DI" | "TI" | "SF" | "DF" | "HF" | "BF") =>
            {
                MachineMode::Vector
            }
            _ => return Err(ModeError::Unknown),
        },
    })
}

/// Hints frcc acts on (G5, §24: code generation, optimization,
/// diagnostics). An empty `__attribute__` macro (glibc's `cdefs.h` for
/// compilers without `__GNUC__`: frcc defines it since G12, §34, so this
/// happens under `-U__GNUC__` or with a program's own such macro) does not
/// remove them either: a program that includes a glibc header keeps its
/// `noreturn`, `format`, … .
pub const USED: &[&str] = &[
    "noreturn", "noinline", "always_inline", "const", "pure", "warn_unused_result", "nodiscard", "deprecated",
    "unavailable", "unused", "maybe_unused", "nonnull", "format",
];

/// The attribute name without GNU's optional surrounding `__`
/// (`__packed__` is `packed`).
pub fn normalize(name: &str) -> &str {
    name.strip_prefix("__").and_then(|s| s.strip_suffix("__")).unwrap_or(name)
}

pub fn is_hint(name: &str) -> bool {
    HINTS.contains(&normalize(name))
}

/// Kept by the preprocessor when an empty `__attribute__` macro would
/// erase it: implemented attributes and the hints frcc acts on.
pub fn is_implemented(name: &str) -> bool {
    let n = normalize(name);
    IMPLEMENTED.contains(&n) || USED.contains(&n)
}

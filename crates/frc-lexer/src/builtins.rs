//! GNU builtin functions (`__builtin_*`) frcc implements (docs/COMPAT_AUDIT.md
//! G7), shared by the preprocessor (`__has_builtin`) and sema, so that the
//! two cannot disagree about what exists.

/// `int`, `long` or `long long` flavour of a builtin (`__builtin_clz`,
/// `__builtin_clzl`, `__builtin_clzll`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntTy {
    Int,
    Long,
    LongLong,
}

impl IntTy {
    /// Width in bits (x86-64: `long` and `long long` are 64 bits).
    pub fn bits(self) -> u32 {
        match self {
            IntTy::Int => 32,
            IntTy::Long | IntTy::LongLong => 64,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatTy {
    Double,
    Float,
    LongDouble,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowOp {
    Add,
    Sub,
    Mul,
}

/// How an overflow builtin takes its operands and result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowForm {
    /// `__builtin_add_overflow(a, b, &r)`: any integer types.
    Generic,
    /// `__builtin_add_overflow_p(a, b, (T)0)`: only whether it overflows.
    Predicate,
    /// `__builtin_sadd_overflow(int a, int b, int *r)`, `uaddll`, ...
    Typed(IntTy, bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    /// `__builtin_expect(e, c)`, `__builtin_expect_with_probability(e, c, p)`:
    /// the value of `e`.
    Expect,
    AssumeAligned,
    Prefetch,
    Unreachable,
    Trap,
    Clz(IntTy),
    Ctz(IntTy),
    Clrsb(IntTy),
    Popcount(IntTy),
    Parity(IntTy),
    Ffs(IntTy),
    /// `__builtin_bswap16/32/64`.
    Bswap(u32),
    /// `__builtin_types_compatible_p(type, type)`: the arguments are type
    /// names (read by the parser).
    TypesCompatibleP,
    /// `__builtin_offsetof(type, member-designator)` (read by the parser).
    Offsetof,
    ChooseExpr,
    ConstantP,
    Overflow(OverflowOp, OverflowForm),
    Alloca,
    AllocaWithAlign,
    FrameAddress,
    ReturnAddress,
    /// `__builtin_huge_val` (`+inf`; the same as `__builtin_inf`).
    HugeVal(FloatTy),
    Inf(FloatTy),
    /// `__builtin_nan("payload")` (quiet) and `__builtin_nans` (signaling).
    Nan(FloatTy, bool),
    /// `__builtin_va_start`, `_va_arg`, `_va_end`, `_va_copy` (sema and the
    /// parser handle them).
    VaStart,
    VaArg,
    VaEnd,
    VaCopy,
    /// `__builtin_memcpy` and the like: a call of the library function of
    /// that name (index into [`LIBRARY`]).
    Library(u16),
    /// GNU `__atomic_*` and `__sync_*` (docs/COMPAT_AUDIT.md G9).
    Atomic(AtomicBuiltin),
    /// G13: `__builtin_complex(re, im)`, the complex value with those parts
    /// (both of the same real floating type).
    Complex,
    /// G13: `__builtin_creal`, `__builtin_cimag`, `__builtin_conj` and their
    /// `f` / `l` forms (also what calls of the C library's `creal` & co
    /// become, as with gcc: [`complex_library`]).
    ComplexPart(ComplexPart, FloatTy),
}

/// What a [`Builtin::ComplexPart`] computes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComplexPart {
    Real,
    Imag,
    Conj,
}

/// The `<complex.h>` function `name` that gcc treats as a builtin
/// (`creal`, `cimagf`, `conjl`, ...): what it computes and its type.
pub fn complex_library(name: &str) -> Option<(ComplexPart, FloatTy)> {
    for (stem, part) in [("creal", ComplexPart::Real), ("cimag", ComplexPart::Imag), ("conj", ComplexPart::Conj)] {
        if let Some(t) = name.strip_prefix(stem).and_then(float_suffix) {
            return Some((part, t));
        }
    }
    None
}

/// The arithmetic of an atomic fetch-and-op / op-and-fetch builtin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtomicArith {
    Add,
    Sub,
    And,
    Or,
    Xor,
    Nand,
}

/// GNU atomic builtins: `__atomic_*` (with a memory order) and the older
/// `__sync_*` (full barriers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtomicBuiltin {
    /// `__atomic_load_n(p, mo)` / generic `__atomic_load(p, ret, mo)`.
    Load { generic: bool },
    Store { generic: bool },
    Exchange { generic: bool },
    /// `(p, expected *, desired, weak, success mo, failure mo)`.
    CompareExchange { generic: bool },
    /// `__atomic_fetch_add` (old value) / `__atomic_add_fetch` (new value).
    FetchOp(AtomicArith),
    OpFetch(AtomicArith),
    TestAndSet,
    Clear,
    ThreadFence,
    SignalFence,
    AlwaysLockFree,
    IsLockFree,
    /// `__sync_fetch_and_add` & co (old value), `__sync_add_and_fetch` & co.
    SyncFetchOp(AtomicArith),
    SyncOpFetch(AtomicArith),
    SyncBoolCas,
    SyncValCas,
    SyncLockTestAndSet,
    SyncLockRelease,
    SyncSynchronize,
}

/// The `__atomic_*` / `__sync_*` builtin named `name` (the full name).
pub fn lookup_atomic(name: &str) -> Option<AtomicBuiltin> {
    use AtomicArith::*;
    use AtomicBuiltin as A;
    const OPS: [(&str, AtomicArith); 6] = [("add", Add), ("sub", Sub), ("and", And), ("or", Or), ("xor", Xor), ("nand", Nand)];
    if let Some(n) = name.strip_prefix("__atomic_") {
        let simple = match n {
            "load_n" => Some(A::Load { generic: false }),
            "load" => Some(A::Load { generic: true }),
            "store_n" => Some(A::Store { generic: false }),
            "store" => Some(A::Store { generic: true }),
            "exchange_n" => Some(A::Exchange { generic: false }),
            "exchange" => Some(A::Exchange { generic: true }),
            "compare_exchange_n" => Some(A::CompareExchange { generic: false }),
            "compare_exchange" => Some(A::CompareExchange { generic: true }),
            "test_and_set" => Some(A::TestAndSet),
            "clear" => Some(A::Clear),
            "thread_fence" => Some(A::ThreadFence),
            "signal_fence" => Some(A::SignalFence),
            "always_lock_free" => Some(A::AlwaysLockFree),
            "is_lock_free" => Some(A::IsLockFree),
            _ => None,
        };
        if simple.is_some() {
            return simple;
        }
        for (op, a) in OPS {
            if n.strip_prefix("fetch_") == Some(op) {
                return Some(A::FetchOp(a));
            }
            if n.strip_suffix("_fetch") == Some(op) {
                return Some(A::OpFetch(a));
            }
        }
        return None;
    }
    let n = name.strip_prefix("__sync_")?;
    let simple = match n {
        "bool_compare_and_swap" => Some(A::SyncBoolCas),
        "val_compare_and_swap" => Some(A::SyncValCas),
        "lock_test_and_set" => Some(A::SyncLockTestAndSet),
        "lock_release" => Some(A::SyncLockRelease),
        "synchronize" => Some(A::SyncSynchronize),
        _ => None,
    };
    if simple.is_some() {
        return simple;
    }
    for (op, a) in OPS {
        if n.strip_prefix("fetch_and_") == Some(op) {
            return Some(A::SyncFetchOp(a));
        }
        if n.strip_suffix("_and_fetch") == Some(op) {
            return Some(A::SyncOpFetch(a));
        }
    }
    None
}

/// The library functions that `__builtin_<name>` stands for, with their
/// prototypes. Type letters: `v` void, `c` char, `i` int, `I` unsigned,
/// `l` long, `L` unsigned long (`size_t`), `q` long long, `d` double, `f`
/// float, `D` long double, `p` `void *`, `P` `const void *`, `s` `char *`,
/// `S` `const char *`, `.` the variadic part. `name` is the library
/// function; the float and long double forms of the `math` entries
/// (`<name>f`, `<name>l`) are generated by [`lookup`].
pub const LIBRARY: &[(&str, &str)] = &[
    ("memcpy", "p(p,P,L)"),
    ("memmove", "p(p,P,L)"),
    ("memset", "p(p,i,L)"),
    ("memcmp", "i(P,P,L)"),
    ("memchr", "p(P,i,L)"),
    ("strlen", "L(S)"),
    ("strnlen", "L(S,L)"),
    ("strcpy", "s(s,S)"),
    ("strncpy", "s(s,S,L)"),
    ("stpcpy", "s(s,S)"),
    ("strcat", "s(s,S)"),
    ("strncat", "s(s,S,L)"),
    ("strcmp", "i(S,S)"),
    ("strncmp", "i(S,S,L)"),
    ("strchr", "s(S,i)"),
    ("strrchr", "s(S,i)"),
    ("strstr", "s(S,S)"),
    ("strpbrk", "s(S,S)"),
    ("strspn", "L(S,S)"),
    ("strcspn", "L(S,S)"),
    ("strdup", "s(S)"),
    ("strndup", "s(S,L)"),
    ("malloc", "p(L)"),
    ("calloc", "p(L,L)"),
    ("realloc", "p(p,L)"),
    ("free", "v(p)"),
    ("aligned_alloc", "p(L,L)"),
    ("abs", "i(i)"),
    ("labs", "l(l)"),
    ("llabs", "q(q)"),
    ("exit", "v(i)"),
    ("_exit", "v(i)"),
    ("_Exit", "v(i)"),
    ("abort", "v()"),
    ("printf", "i(S,.)"),
    ("fprintf", "i(p,S,.)"),
    ("sprintf", "i(s,S,.)"),
    ("snprintf", "i(s,L,S,.)"),
    ("vprintf", "i(S,p)"),
    ("vfprintf", "i(p,S,p)"),
    ("vsprintf", "i(s,S,p)"),
    ("vsnprintf", "i(s,L,S,p)"),
    ("puts", "i(S)"),
    ("putchar", "i(i)"),
    ("fputs", "i(S,p)"),
    ("fputc", "i(i,p)"),
    ("fwrite", "L(P,L,L,p)"),
    ("isalnum", "i(i)"),
    ("isalpha", "i(i)"),
    ("isdigit", "i(i)"),
    ("islower", "i(i)"),
    ("isupper", "i(i)"),
    ("isspace", "i(i)"),
    ("isxdigit", "i(i)"),
    ("tolower", "i(i)"),
    ("toupper", "i(i)"),
];

/// libm functions with `double`, `float` (`f`) and `long double` (`l`)
/// forms: name and the number of `double` parameters.
pub const MATH: &[(&str, u8)] = &[
    ("fabs", 1),
    ("sqrt", 1),
    ("cbrt", 1),
    ("sin", 1),
    ("cos", 1),
    ("tan", 1),
    ("asin", 1),
    ("acos", 1),
    ("atan", 1),
    ("sinh", 1),
    ("cosh", 1),
    ("tanh", 1),
    ("exp", 1),
    ("exp2", 1),
    ("log", 1),
    ("log2", 1),
    ("log10", 1),
    ("floor", 1),
    ("ceil", 1),
    ("round", 1),
    ("trunc", 1),
    ("rint", 1),
    ("nearbyint", 1),
    ("pow", 2),
    ("fmod", 2),
    ("atan2", 2),
    ("hypot", 2),
    ("copysign", 2),
    ("fmin", 2),
    ("fmax", 2),
    ("fma", 3),
];

/// The prototype code of a library builtin: the function name and its
/// signature.
pub fn library_signature(index: u16) -> (String, String) {
    let i = usize::from(index);
    if let Some((name, sig)) = LIBRARY.get(i) {
        return ((*name).to_string(), (*sig).to_string());
    }
    // The math entries follow: three forms each.
    let k = i - LIBRARY.len();
    let (name, n) = MATH[k / 3];
    let (suffix, letter) = match k % 3 {
        0 => ("", 'd'),
        1 => ("f", 'f'),
        _ => ("l", 'D'),
    };
    let params = vec![letter.to_string(); usize::from(n)].join(",");
    (format!("{name}{suffix}"), format!("{letter}({params})"))
}

/// The type of an `l` / `ll` suffix of `clz` & co (`""`: `int`).
fn int_suffix(s: &str) -> Option<IntTy> {
    match s {
        "" => Some(IntTy::Int),
        "l" => Some(IntTy::Long),
        "ll" => Some(IntTy::LongLong),
        _ => None,
    }
}

/// The type of an `f` / `l` suffix of `inf` & co (`""`: `double`).
fn float_suffix(s: &str) -> Option<FloatTy> {
    match s {
        "" => Some(FloatTy::Double),
        "f" => Some(FloatTy::Float),
        "l" => Some(FloatTy::LongDouble),
        _ => None,
    }
}

/// The builtin named `name` (with its `__builtin_` prefix, or an
/// `__atomic_` / `__sync_` one).
pub fn lookup(name: &str) -> Option<Builtin> {
    if let Some(a) = lookup_atomic(name) {
        return Some(Builtin::Atomic(a));
    }
    let n = name.strip_prefix("__builtin_")?;
    let simple = match n {
        "expect" | "expect_with_probability" => Some(Builtin::Expect),
        "assume_aligned" => Some(Builtin::AssumeAligned),
        "prefetch" => Some(Builtin::Prefetch),
        "unreachable" => Some(Builtin::Unreachable),
        "trap" => Some(Builtin::Trap),
        "bswap16" => Some(Builtin::Bswap(16)),
        "bswap32" => Some(Builtin::Bswap(32)),
        "bswap64" => Some(Builtin::Bswap(64)),
        "types_compatible_p" => Some(Builtin::TypesCompatibleP),
        "offsetof" => Some(Builtin::Offsetof),
        "choose_expr" => Some(Builtin::ChooseExpr),
        "constant_p" => Some(Builtin::ConstantP),
        "alloca" => Some(Builtin::Alloca),
        "alloca_with_align" => Some(Builtin::AllocaWithAlign),
        "frame_address" => Some(Builtin::FrameAddress),
        "return_address" => Some(Builtin::ReturnAddress),
        "va_start" => Some(Builtin::VaStart),
        "va_arg" => Some(Builtin::VaArg),
        "va_end" => Some(Builtin::VaEnd),
        "va_copy" => Some(Builtin::VaCopy),
        "add_overflow" => Some(Builtin::Overflow(OverflowOp::Add, OverflowForm::Generic)),
        "sub_overflow" => Some(Builtin::Overflow(OverflowOp::Sub, OverflowForm::Generic)),
        "mul_overflow" => Some(Builtin::Overflow(OverflowOp::Mul, OverflowForm::Generic)),
        "add_overflow_p" => Some(Builtin::Overflow(OverflowOp::Add, OverflowForm::Predicate)),
        "sub_overflow_p" => Some(Builtin::Overflow(OverflowOp::Sub, OverflowForm::Predicate)),
        "mul_overflow_p" => Some(Builtin::Overflow(OverflowOp::Mul, OverflowForm::Predicate)),
        "complex" => Some(Builtin::Complex),
        _ => None,
    };
    if simple.is_some() {
        return simple;
    }
    // clz, ctz, clrsb, popcount, parity, ffs and their `l` / `ll` forms.
    for (stem, make) in [
        ("clz", Builtin::Clz as fn(IntTy) -> Builtin),
        ("ctz", Builtin::Ctz),
        ("clrsb", Builtin::Clrsb),
        ("popcount", Builtin::Popcount),
        ("parity", Builtin::Parity),
        ("ffs", Builtin::Ffs),
    ] {
        if let Some(t) = n.strip_prefix(stem).and_then(int_suffix) {
            return Some(make(t));
        }
    }
    // The typed overflow forms: `sadd_overflow`, `uaddl_overflow`, ...
    if let Some(body) = n.strip_suffix("_overflow") {
        let (signed, rest) = match body.as_bytes().first()? {
            b's' => (true, &body[1..]),
            b'u' => (false, &body[1..]),
            _ => return None,
        };
        for (stem, op) in [("add", OverflowOp::Add), ("sub", OverflowOp::Sub), ("mul", OverflowOp::Mul)] {
            if let Some(t) = rest.strip_prefix(stem).and_then(int_suffix) {
                return Some(Builtin::Overflow(op, OverflowForm::Typed(t, signed)));
            }
        }
        return None;
    }
    // huge_val, inf, nan, nans with the `f` / `l` suffix.
    for (stem, make) in [
        ("huge_val", Builtin::HugeVal as fn(FloatTy) -> Builtin),
        ("inf", Builtin::Inf),
        ("nans", |t| Builtin::Nan(t, true)),
        ("nan", |t| Builtin::Nan(t, false)),
    ] {
        if let Some(t) = n.strip_prefix(stem).and_then(float_suffix) {
            return Some(make(t));
        }
    }
    if let Some((part, t)) = complex_library(n) {
        return Some(Builtin::ComplexPart(part, t));
    }
    // Library functions.
    if let Some(i) = LIBRARY.iter().position(|(f, _)| *f == n) {
        return Some(Builtin::Library(i as u16));
    }
    for (k, (f, _)) in MATH.iter().enumerate() {
        for (form, sfx) in ["", "f", "l"].iter().enumerate() {
            if n.len() == f.len() + sfx.len() && n.starts_with(f) && n.ends_with(sfx) {
                return Some(Builtin::Library((LIBRARY.len() + k * 3 + form) as u16));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_resolve() {
        assert_eq!(lookup("__builtin_clz"), Some(Builtin::Clz(IntTy::Int)));
        assert_eq!(lookup("__builtin_ctzll"), Some(Builtin::Ctz(IntTy::LongLong)));
        assert_eq!(lookup("__builtin_popcountl"), Some(Builtin::Popcount(IntTy::Long)));
        assert_eq!(lookup("__builtin_clzx"), None);
        assert_eq!(lookup("__builtin_bswap32"), Some(Builtin::Bswap(32)));
        assert_eq!(lookup("__builtin_sadd_overflow"), Some(Builtin::Overflow(OverflowOp::Add, OverflowForm::Typed(IntTy::Int, true))));
        assert_eq!(lookup("__builtin_umulll_overflow"), Some(Builtin::Overflow(OverflowOp::Mul, OverflowForm::Typed(IntTy::LongLong, false))));
        assert_eq!(lookup("__builtin_mul_overflow_p"), Some(Builtin::Overflow(OverflowOp::Mul, OverflowForm::Predicate)));
        assert_eq!(lookup("__builtin_nanf"), Some(Builtin::Nan(FloatTy::Float, false)));
        assert_eq!(lookup("__builtin_nansl"), Some(Builtin::Nan(FloatTy::LongDouble, true)));
        assert_eq!(lookup("__builtin_huge_vall"), Some(Builtin::HugeVal(FloatTy::LongDouble)));
        assert_eq!(lookup("__builtin_inff"), Some(Builtin::Inf(FloatTy::Float)));
        assert_eq!(lookup("__builtin_nope"), None);
        assert_eq!(lookup("memcpy"), None);
        // G9.
        assert_eq!(lookup("__atomic_load_n"), Some(Builtin::Atomic(AtomicBuiltin::Load { generic: false })));
        assert_eq!(lookup("__atomic_fetch_nand"), Some(Builtin::Atomic(AtomicBuiltin::FetchOp(AtomicArith::Nand))));
        assert_eq!(lookup("__atomic_or_fetch"), Some(Builtin::Atomic(AtomicBuiltin::OpFetch(AtomicArith::Or))));
        assert_eq!(lookup("__sync_fetch_and_sub"), Some(Builtin::Atomic(AtomicBuiltin::SyncFetchOp(AtomicArith::Sub))));
        assert_eq!(lookup("__sync_xor_and_fetch"), Some(Builtin::Atomic(AtomicBuiltin::SyncOpFetch(AtomicArith::Xor))));
        assert_eq!(lookup("__sync_synchronize"), Some(Builtin::Atomic(AtomicBuiltin::SyncSynchronize)));
        assert_eq!((lookup("__atomic_fetch_mul"), lookup("__sync_fetch_and_"), lookup("__atomic_")), (None, None, None));
        // G13.
        assert_eq!(lookup("__builtin_complex"), Some(Builtin::Complex));
        assert_eq!(lookup("__builtin_crealf"), Some(Builtin::ComplexPart(ComplexPart::Real, FloatTy::Float)));
        assert_eq!(lookup("__builtin_cimag"), Some(Builtin::ComplexPart(ComplexPart::Imag, FloatTy::Double)));
        assert_eq!(lookup("__builtin_conjl"), Some(Builtin::ComplexPart(ComplexPart::Conj, FloatTy::LongDouble)));
        assert_eq!((lookup("__builtin_conjx"), complex_library("cimagl"), complex_library("creals")), (None, Some((ComplexPart::Imag, FloatTy::LongDouble)), None));
    }

    #[test]
    fn library_aliases_have_their_prototypes() {
        let Some(Builtin::Library(i)) = lookup("__builtin_memcpy") else { panic!("memcpy") };
        assert_eq!(library_signature(i), ("memcpy".to_string(), "p(p,P,L)".to_string()));
        let Some(Builtin::Library(i)) = lookup("__builtin_sqrtf") else { panic!("sqrtf") };
        assert_eq!(library_signature(i), ("sqrtf".to_string(), "f(f)".to_string()));
        let Some(Builtin::Library(i)) = lookup("__builtin_fmal") else { panic!("fmal") };
        assert_eq!(library_signature(i), ("fmal".to_string(), "D(D,D,D)".to_string()));
        let Some(Builtin::Library(i)) = lookup("__builtin_pow") else { panic!("pow") };
        assert_eq!(library_signature(i), ("pow".to_string(), "d(d,d)".to_string()));
        // Every entry resolves through its own name, with the signature of the table.
        for (name, sig) in LIBRARY {
            let Some(Builtin::Library(i)) = lookup(&format!("__builtin_{name}")) else { panic!("{name}") };
            assert_eq!(library_signature(i), ((*name).to_string(), (*sig).to_string()));
        }
        for (name, n) in MATH {
            for (sfx, l) in [("", 'd'), ("f", 'f'), ("l", 'D')] {
                let Some(Builtin::Library(i)) = lookup(&format!("__builtin_{name}{sfx}")) else { panic!("{name}{sfx}") };
                let (fname, sig) = library_signature(i);
                assert_eq!(fname, format!("{name}{sfx}"));
                assert_eq!(sig.chars().next(), Some(l));
                assert_eq!(sig.matches(l).count(), usize::from(*n) + 1);
            }
        }
    }
}

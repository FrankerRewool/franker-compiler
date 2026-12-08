//! Generator for calling-convention tests.
//!
//! [`generate`] produces a three-file C program built around random struct
//! and union types that are passed and returned by value:
//!
//! * `caller` — `main`: builds argument values, calls every function
//!   (directly and through function pointers) and prints a checksum of
//!   each result;
//! * `callee` — the functions: each prints a checksum of everything it
//!   received and returns a value derived from it;
//! * `va` — one variadic function reading aggregates with `va_arg`
//!   (compiled by both compilers; FRC's object is linked with the
//!   reference compiler's caller and callee).
//!
//! Linking a caller object from one compiler with a callee object from
//! another checks that both agree on the ABI in both directions: argument
//! classification, register and stack placement, and return values.
//!
//! Programs are free of undefined behaviour: every object is fully
//! initialized, checksums read members (never padding), floating-point
//! values are small exact binary fractions (`long double` ones carry a full
//! 64-bit integer divided by 1024: exact, but not a `double`), and unions
//! are read through the member that was written.
//!
//! Some unions are gcc's `transparent_union` (G12), on the union or through
//! a typedef: passed as their first member, in the fixed and the variadic
//! part; a caller passes either the union or a value of the member that
//! carries the value (converted into that member).
//!
//! Some members, parameters and results have a typedef *variant* type
//! (`typedef long V __attribute__((aligned(1)))`, §35 of
//! docs/COMPAT_AUDIT.md): the alignment of a scalar type raised or lowered,
//! which moves members, changes the aggregate's alignment and its
//! classification (a member at an offset that is not a multiple of its
//! size makes the aggregate MEMORY), while a scalar of a variant type is
//! passed as the type itself.

use crate::rng::Rng;
use std::fmt::Write;

#[derive(Debug, Clone)]
pub struct AbiProgram {
    pub caller: String,
    pub callee: String,
    pub va: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sc {
    Char,
    SChar,
    UChar,
    Short,
    UShort,
    Int,
    UInt,
    Long,
    ULong,
    Float,
    Double,
    LongDouble,
    Ptr,
    /// GNU `__int128` / `unsigned __int128` (G8): INTEGER, INTEGER; 16-byte
    /// aligned in memory.
    Int128,
    UInt128,
}

const INT_SCALARS: [Sc; 12] = [Sc::Char, Sc::SChar, Sc::UChar, Sc::Short, Sc::UShort, Sc::Int, Sc::UInt, Sc::Long, Sc::ULong, Sc::Ptr, Sc::Int128, Sc::UInt128];
const ALL_SCALARS: [Sc; 15] = [Sc::Char, Sc::SChar, Sc::UChar, Sc::Short, Sc::UShort, Sc::Int, Sc::UInt, Sc::Long, Sc::ULong, Sc::Float, Sc::Double, Sc::LongDouble, Sc::Ptr, Sc::Int128, Sc::UInt128];

impl Sc {
    fn c(self) -> &'static str {
        match self {
            Sc::Char => "char",
            Sc::SChar => "signed char",
            Sc::UChar => "unsigned char",
            Sc::Short => "short",
            Sc::UShort => "unsigned short",
            Sc::Int => "int",
            Sc::UInt => "unsigned int",
            Sc::Long => "long",
            Sc::ULong => "unsigned long",
            Sc::Float => "float",
            Sc::Double => "double",
            Sc::LongDouble => "long double",
            Sc::Ptr => "void *",
            Sc::Int128 => "__int128",
            Sc::UInt128 => "unsigned __int128",
        }
    }

    /// SSE class (`long double` is X87: passed in memory).
    fn is_fp(self) -> bool {
        matches!(self, Sc::Float | Sc::Double)
    }

    /// Size in bytes (x86-64).
    fn size(self) -> u32 {
        match self {
            Sc::Char | Sc::SChar | Sc::UChar => 1,
            Sc::Short | Sc::UShort => 2,
            Sc::Int | Sc::UInt | Sc::Float => 4,
            Sc::Long | Sc::ULong | Sc::Double | Sc::Ptr => 8,
            Sc::LongDouble | Sc::Int128 | Sc::UInt128 => 16,
        }
    }

    /// Expression of this type computed from the `unsigned long` expression `m`.
    fn from_mix(self, m: &str) -> String {
        match self {
            // Small exact binary fractions.
            Sc::Float => format!("((float)(({m}) % 4096UL) / 8.0f)"),
            Sc::Double => format!("((double)(({m}) % 1000000UL) / 16.0)"),
            Sc::LongDouble => format!("((long double)({m}) / 1024.0L)"),
            Sc::Ptr => format!("((void *)({m}))"),
            // Both halves differ.
            Sc::Int128 | Sc::UInt128 => format!("(({0})((((unsigned __int128)({m})) << 64) ^ (unsigned __int128)(({m}) * 0x2545F4914F6CDD1DUL)))", self.c()),
            _ => format!("(({})({m}))", self.c()),
        }
    }

    /// `unsigned long` checksum contribution of the lvalue/expression `e`.
    fn to_sum(self, e: &str) -> String {
        match self {
            Sc::Float => format!("((unsigned long)(({e}) * 8.0f))"),
            Sc::Double => format!("((unsigned long)(({e}) * 16.0))"),
            Sc::LongDouble => format!("((unsigned long)(({e}) * 1024.0L))"),
            Sc::Int128 | Sc::UInt128 => format!("((unsigned long)({e}) ^ ((unsigned long)((unsigned __int128)({e}) >> 64) * 31UL))"),
            _ => format!("((unsigned long)({e}))"),
        }
    }
}

#[derive(Clone)]
enum Field {
    Scalar(Sc),
    Array(Sc, u32),
    Nested(usize),
    NestedArray(usize, u32),
    /// Bit-field of `unsigned int`/`int`/`unsigned long` with a width.
    Bit { base: Sc, width: u32 },
    /// A member of a typedef variant of a scalar type: that alignment.
    Aligned(Sc, u32),
}

/// The alignments a variant gets (up to 16: a type aligned to more is not
/// passed by value).
const VARIANT_ALIGNS: [u32; 5] = [1, 2, 4, 8, 16];

/// The typedef name of the variant of `s` aligned to `a`.
fn variant_name(s: Sc, a: u32) -> String {
    format!("V{}_{a}", s as u8)
}

#[derive(Clone)]
struct Agg {
    is_union: bool,
    fields: Vec<Field>,
    /// Union member that carries the value.
    active: usize,
    /// gcc's `transparent_union` (G12): `Some(false)` on the union itself,
    /// `Some(true)` through a typedef (glibc's `__SOCKADDR_ARG` form).
    transparent: Option<bool>,
}

struct Gen<'a> {
    rng: &'a mut Rng,
    aggs: Vec<Agg>,
    /// The typedef variants used, each declared once.
    variants: Vec<(Sc, u32)>,
}

impl Gen<'_> {
    fn scalar(&mut self) -> Sc {
        *self.rng.pick(&ALL_SCALARS)
    }

    /// A typedef variant of a random scalar type.
    fn variant(&mut self) -> (Sc, u32) {
        let v = (self.scalar(), *self.rng.pick(&VARIANT_ALIGNS));
        if !self.variants.contains(&v) {
            self.variants.push(v);
        }
        v
    }

    fn has_fp(&self, k: usize) -> bool {
        self.aggs[k].fields.iter().any(|f| match f {
            Field::Scalar(s) | Field::Array(s, _) | Field::Aligned(s, _) => s.is_fp(),
            Field::Nested(j) | Field::NestedArray(j, _) => self.has_fp(*j),
            Field::Bit { .. } => false,
        })
    }

    fn field(&mut self, allow_bits: bool) -> Field {
        let n = self.aggs.len();
        match self.rng.below(22) {
            0..=8 => Field::Scalar(self.scalar()),
            9..=11 => {
                let s = self.scalar();
                let len = match self.rng.below(6) {
                    0 => 1,
                    1 => 2,
                    2 => 3,
                    3 => 1 + self.rng.below(8) as u32,
                    4 => 1 + self.rng.below(20) as u32,
                    _ => 4,
                };
                Field::Array(s, len)
            }
            12..=14 if n > 0 => Field::Nested(self.rng.below(n as u64) as usize),
            15 if n > 0 => Field::NestedArray(self.rng.below(n as u64) as usize, 1 + self.rng.below(2) as u32),
            16..=18 if allow_bits => {
                let base = *self.rng.pick(&[Sc::UInt, Sc::UInt, Sc::Int, Sc::ULong]);
                let max = if base == Sc::ULong { 64 } else { 32 };
                let min = if base == Sc::Int { 2 } else { 1 };
                Field::Bit { base, width: min + self.rng.below(u64::from(max - min + 1)) as u32 }
            }
            19 | 20 => {
                let (s, a) = self.variant();
                Field::Aligned(s, a)
            }
            _ => Field::Scalar(self.scalar()),
        }
    }

    fn aggregate(&mut self) -> Agg {
        match self.rng.below(16) {
            // gcc's `transparent_union` (G12, docs/COMPAT_AUDIT.md §34): the
            // union is passed as its first member. Its mode must be the first
            // member's: a scalar first, then integer or pointer members no
            // larger. The other members are what a caller may also pass
            // (converted into that member). A `float` or `double` first
            // member never qualifies — gcc gives a union whose widest member
            // is not an integer the integer mode of its size — so that union
            // stays an ordinary one (both compilers warn), and only the
            // union itself is passed ([`Gen::transparent_member`]).
            14 | 15 => {
                let first = *self.rng.pick(&[
                    Sc::Char,
                    Sc::SChar,
                    Sc::UChar,
                    Sc::Short,
                    Sc::UShort,
                    Sc::Int,
                    Sc::UInt,
                    Sc::Long,
                    Sc::ULong,
                    Sc::Ptr,
                    Sc::Int128,
                    Sc::UInt128,
                    Sc::Float,
                    Sc::Double,
                ]);
                let mut fields = vec![Field::Scalar(first)];
                if !first.is_fp() {
                    let fit: Vec<Sc> = INT_SCALARS.iter().copied().filter(|s| s.size() <= first.size()).collect();
                    for _ in 0..self.rng.below(4) {
                        fields.push(Field::Scalar(*self.rng.pick(&fit)));
                    }
                }
                let active = self.rng.below(fields.len() as u64) as usize;
                let typedef = self.rng.chance(1, 2);
                Agg { is_union: true, fields, active, transparent: Some(typedef) }
            }
            // `long double`: alone (class X87, returned in %st0), in a
            // union with itself (X87) or with an integer (MEMORY), after a
            // char (MEMORY, 16-byte aligned on the stack).
            12 => {
                let fields = match self.rng.below(4) {
                    0 => vec![Field::Scalar(Sc::LongDouble)],
                    1 => vec![Field::Array(Sc::LongDouble, 1)],
                    2 => vec![Field::Scalar(Sc::Char), Field::Scalar(Sc::LongDouble)],
                    _ => vec![Field::Scalar(Sc::LongDouble), Field::Array(Sc::Int, 1 + self.rng.below(3) as u32)],
                };
                Agg { is_union: false, fields, active: 0, transparent: None }
            }
            13 => {
                let other = *self.rng.pick(&[Sc::LongDouble, Sc::Int, Sc::Long]);
                let active = self.rng.below(2) as usize;
                Agg { is_union: true, fields: vec![Field::Scalar(Sc::LongDouble), Field::Scalar(other)], active, transparent: None }
            }
            // Shapes that exercise specific classifications.
            0 => {
                let s = *self.rng.pick(&[Sc::Float, Sc::Double]);
                let n = 1 + self.rng.below(if s == Sc::Float { 4 } else { 2 }) as usize;
                Agg { is_union: false, fields: vec![Field::Scalar(s); n], active: 0, transparent: None }
            }
            1 => {
                let n = 1 + self.rng.below(4) as usize;
                let fields = (0..n).map(|_| Field::Scalar(*self.rng.pick(&INT_SCALARS))).collect();
                Agg { is_union: false, fields, active: 0, transparent: None }
            }
            2 => Agg { is_union: false, fields: vec![Field::Scalar(*self.rng.pick(&[Sc::Double, Sc::Float])), Field::Scalar(*self.rng.pick(&INT_SCALARS))], active: 0, transparent: None },
            3 => Agg { is_union: false, fields: vec![Field::Scalar(*self.rng.pick(&INT_SCALARS)), Field::Scalar(*self.rng.pick(&[Sc::Double, Sc::Float]))], active: 0, transparent: None },
            4 => Agg { is_union: false, fields: vec![Field::Array(Sc::Char, 1 + self.rng.below(17) as u32)], active: 0, transparent: None },
            // Large: copied with a loop / memcpy.
            5 => Agg { is_union: false, fields: vec![Field::Array(*self.rng.pick(&[Sc::Char, Sc::Long, Sc::Double]), 17 + self.rng.below(40) as u32), Field::Scalar(self.scalar())], active: 0, transparent: None },
            6 | 7 => {
                let n = 2 + self.rng.below(2) as usize;
                let fields: Vec<Field> = (0..n).map(|_| self.field(false)).collect();
                let active = self.rng.below(n as u64) as usize;
                Agg { is_union: true, fields, active, transparent: None }
            }
            _ => {
                let n = 1 + self.rng.below(5) as usize;
                let fields = (0..n).map(|_| self.field(true)).collect();
                Agg { is_union: false, fields, active: 0, transparent: None }
            }
        }
    }

    fn type_name(&self, k: usize) -> String {
        if self.aggs[k].transparent == Some(true) {
            return format!("TU{k}");
        }
        format!("{} T{k}", if self.aggs[k].is_union { "union" } else { "struct" })
    }

    /// The scalar member a caller may pass for a transparent union
    /// parameter of type `k` instead of the union (its active member). None
    /// when the first member is floating: the attribute is ignored then.
    fn transparent_member(&self, k: usize) -> Option<Sc> {
        let a = &self.aggs[k];
        match (a.transparent, &a.fields[0], &a.fields[a.active]) {
            (Some(_), Field::Scalar(first), _) if first.is_fp() => None,
            (Some(_), _, Field::Scalar(s)) => Some(*s),
            _ => None,
        }
    }

    /// Type definitions plus `fill_Tk`, `sum_Tk` and `mk_Tk` helpers.
    fn header(&self) -> String {
        let mut s = String::new();
        s.push_str("int printf(const char *, ...);\nvoid *memset(void *, int, unsigned long);\n");
        s.push_str("#define MIX(s, i) ((((unsigned long)(s)) + (unsigned long)(i)) * 0x9E3779B97F4A7C15UL)\n\n");
        for &(sc, a) in &self.variants {
            let _ = writeln!(s, "typedef {} {} __attribute__((aligned({a})));", sc.c(), variant_name(sc, a));
        }
        for (k, a) in self.aggs.iter().enumerate() {
            let tn = self.type_name(k);
            let _ = match a.transparent {
                Some(true) => writeln!(s, "typedef union {{"),
                _ => writeln!(s, "{tn} {{"),
            };
            for (i, f) in a.fields.iter().enumerate() {
                let _ = match f {
                    Field::Scalar(sc) => writeln!(s, "    {} f{i};", sc.c()),
                    Field::Array(sc, n) => writeln!(s, "    {} f{i}[{n}];", sc.c()),
                    Field::Nested(j) => writeln!(s, "    {} f{i};", self.type_name(*j)),
                    Field::NestedArray(j, n) => writeln!(s, "    {} f{i}[{n}];", self.type_name(*j)),
                    Field::Bit { base, width } => writeln!(s, "    {} f{i} : {width};", base.c()),
                    Field::Aligned(sc, al) => writeln!(s, "    {} f{i};", variant_name(*sc, *al)),
                };
            }
            s.push_str(match a.transparent {
                Some(true) => "",
                Some(false) => "} __attribute__((transparent_union));\n",
                None => "};\n",
            });
            if a.transparent == Some(true) {
                let _ = writeln!(s, "}} {tn} __attribute__((__transparent_union__));");
            }
            // fill
            let _ = writeln!(s, "static void fill_T{k}({tn} *p, unsigned long s) {{\n    memset(p, 0, sizeof *p);");
            for (i, f) in a.fields.iter().enumerate() {
                if a.is_union && i != a.active {
                    continue;
                }
                let salt = 3 + 7 * i;
                let _ = match f {
                    Field::Scalar(sc) | Field::Aligned(sc, _) => writeln!(s, "    p->f{i} = {};", sc.from_mix(&format!("MIX(s, {salt})"))),
                    Field::Array(sc, n) => writeln!(s, "    for (int i = 0; i < {n}; i++) p->f{i}[i] = {};", sc.from_mix(&format!("MIX(s, {salt} + i)"))),
                    Field::Nested(j) => writeln!(s, "    fill_T{j}(&p->f{i}, MIX(s, {salt}));"),
                    Field::NestedArray(j, n) => writeln!(s, "    for (int i = 0; i < {n}; i++) fill_T{j}(&p->f{i}[i], MIX(s, {salt} + i));"),
                    Field::Bit { base, width } => {
                        // Stay inside the non-negative range of signed fields.
                        let bits = if *base == Sc::Int { width - 1 } else { *width };
                        let mask = if bits == 64 { "~0UL".to_string() } else { format!("((1UL << {bits}) - 1UL)") };
                        writeln!(s, "    p->f{i} = MIX(s, {salt}) & {mask};")
                    }
                };
            }
            s.push_str("}\n");
            // sum
            let _ = writeln!(s, "static unsigned long sum_T{k}(const {tn} *p) {{\n    unsigned long h = {};", 17 + k);
            for (i, f) in a.fields.iter().enumerate() {
                if a.is_union && i != a.active {
                    continue;
                }
                let _ = match f {
                    Field::Scalar(sc) | Field::Aligned(sc, _) => writeln!(s, "    h = h * 31UL + {};", sc.to_sum(&format!("p->f{i}"))),
                    Field::Array(sc, n) => writeln!(s, "    for (int i = 0; i < {n}; i++) h = h * 31UL + {};", sc.to_sum(&format!("p->f{i}[i]"))),
                    Field::Nested(j) => writeln!(s, "    h = h * 31UL + sum_T{j}(&p->f{i});"),
                    Field::NestedArray(j, n) => writeln!(s, "    for (int i = 0; i < {n}; i++) h = h * 31UL + sum_T{j}(&p->f{i}[i]);"),
                    Field::Bit { .. } => writeln!(s, "    h = h * 31UL + (unsigned long)p->f{i};"),
                };
            }
            s.push_str("    return h;\n}\n");
            let _ = writeln!(s, "static {tn} mk_T{k}(unsigned long s) {{ {tn} v; fill_T{k}(&v, s); return v; }}\n");
        }
        s
    }
}

/// A parameter or return type.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ty {
    Void,
    Sc(Sc),
    /// A typedef variant of a scalar type (not in the variadic part).
    Var(Sc, u32),
    Agg(usize),
}

struct Func {
    ret: Ty,
    params: Vec<Ty>,
}

fn ty_name(g: &Gen<'_>, t: Ty) -> String {
    match t {
        Ty::Void => "void".into(),
        Ty::Sc(s) => s.c().into(),
        Ty::Var(s, a) => variant_name(s, a),
        Ty::Agg(k) => g.type_name(k),
    }
}

fn prototype(g: &Gen<'_>, name: &str, f: &Func, names: bool) -> String {
    let params: Vec<String> = f.params.iter().enumerate().map(|(i, t)| if names { format!("{} a{i}", ty_name(g, *t)) } else { ty_name(g, *t) }).collect();
    format!("{} {name}({})", ty_name(g, f.ret), if params.is_empty() { "void".to_string() } else { params.join(", ") })
}

/// Generate the program for `seed`.
pub fn generate(seed: u64) -> AbiProgram {
    let mut rng = Rng::new(seed ^ 0xAB1_AB1_AB1);
    let mut g = Gen { rng: &mut rng, aggs: Vec::new(), variants: Vec::new() };
    let ntypes = 4 + g.rng.below(5) as usize;
    for _ in 0..ntypes {
        let a = g.aggregate();
        g.aggs.push(a);
    }
    let nfuncs = 5 + g.rng.below(6) as usize;
    let mut funcs = Vec::with_capacity(nfuncs);
    for _ in 0..nfuncs {
        let ret = match g.rng.below(11) {
            0 => Ty::Void,
            1..=3 => Ty::Sc(g.scalar()),
            4 => {
                let (s, a) = g.variant();
                Ty::Var(s, a)
            }
            _ => Ty::Agg(g.rng.below(ntypes as u64) as usize),
        };
        // Sometimes start with a run of scalars to use up the integer or
        // SSE argument registers.
        let mut params = Vec::new();
        match g.rng.below(6) {
            0 => params.extend(std::iter::repeat_n(Ty::Sc(Sc::Long), 3 + g.rng.below(4) as usize)),
            1 => params.extend(std::iter::repeat_n(Ty::Sc(Sc::Double), 5 + g.rng.below(4) as usize)),
            _ => {}
        }
        let n = 1 + g.rng.below(7) as usize;
        for _ in 0..n {
            params.push(if g.rng.chance(3, 5) {
                Ty::Agg(g.rng.below(ntypes as u64) as usize)
            } else if g.rng.chance(1, 4) {
                let (s, a) = g.variant();
                Ty::Var(s, a)
            } else {
                Ty::Sc(g.scalar())
            });
        }
        funcs.push(Func { ret, params });
    }
    // Variadic function: integer-class or memory arguments only (FRC's
    // Cranelift backend cannot pass SSE variadic arguments together with
    // structs by value); `long double`s are in memory.
    let no_fp: Vec<usize> = (0..ntypes).filter(|&k| !g.has_fp(k)).collect();
    let mut va_types: Vec<Ty> = Vec::new();
    for _ in 0..(2 + g.rng.below(6)) {
        if !no_fp.is_empty() && g.rng.chance(2, 3) {
            va_types.push(Ty::Agg(*g.rng.pick(&no_fp)));
        } else {
            va_types.push(Ty::Sc(*g.rng.pick(&[Sc::Int, Sc::Long, Sc::ULong, Sc::Ptr, Sc::LongDouble])));
        }
    }

    let header = g.header();
    let mut protos = String::new();
    for (j, f) in funcs.iter().enumerate() {
        let _ = writeln!(protos, "{};", prototype(&g, &format!("F{j}"), f, false));
    }
    protos.push_str("unsigned long V(unsigned long seed, ...);\n\n");

    // Callee.
    let mut callee = format!("{header}{protos}");
    for (j, f) in funcs.iter().enumerate() {
        let _ = writeln!(callee, "{} {{\n    unsigned long h = {};", prototype(&g, &format!("F{j}"), f, true), 1000 + j);
        for (i, t) in f.params.iter().enumerate() {
            let _ = match t {
                Ty::Sc(s) | Ty::Var(s, _) => writeln!(callee, "    h = h * 131UL + {};", s.to_sum(&format!("a{i}"))),
                Ty::Agg(k) => writeln!(callee, "    h = h * 131UL + sum_T{k}(&a{i});"),
                Ty::Void => Ok(()),
            };
        }
        let _ = writeln!(callee, "    printf(\"F{j} %lu\\n\", h);");
        let _ = match f.ret {
            Ty::Void => Ok(()),
            Ty::Sc(s) | Ty::Var(s, _) => writeln!(callee, "    return {};", s.from_mix("MIX(h, 1)")),
            Ty::Agg(k) => {
                if g.rng.chance(1, 2) {
                    writeln!(callee, "    {} r;\n    fill_T{k}(&r, h);\n    return r;", g.type_name(k))
                } else {
                    writeln!(callee, "    return mk_T{k}(h);")
                }
            }
        };
        callee.push_str("}\n\n");
    }

    // Variadic TU.
    let mut va = format!("#include <stdarg.h>\n{header}unsigned long V(unsigned long seed, ...) {{\n    unsigned long h = seed;\n    va_list ap;\n    va_start(ap, seed);\n");
    for (i, t) in va_types.iter().enumerate() {
        let _ = match t {
            Ty::Sc(s) => writeln!(va, "    {{ {} x{i} = va_arg(ap, {}); h = h * 131UL + {}; }}", s.c(), s.c(), s.to_sum(&format!("x{i}"))),
            Ty::Agg(k) => writeln!(va, "    {{ {} x{i} = va_arg(ap, {}); h = h * 131UL + sum_T{k}(&x{i}); }}", g.type_name(*k), g.type_name(*k)),
            Ty::Var(..) | Ty::Void => Ok(()),
        };
    }
    va.push_str("    va_end(ap);\n    printf(\"V %lu\\n\", h);\n    return h;\n}\n");

    // Caller.
    let mut caller = format!("{header}{protos}int main(void) {{\n");
    let arg_expr = |g: &mut Gen<'_>, t: Ty, pre: &mut String, id: &mut usize, param: bool| -> String {
        let salt = g.rng.next_u64() % 100_000;
        match t {
            Ty::Sc(s) | Ty::Var(s, _) => s.from_mix(&format!("MIX({salt}UL, 5)")),
            // A transparent union parameter also takes a value of its
            // active member's type (converted into the first member of that
            // type: the same bytes) — only a parameter, not `...`.
            Ty::Agg(k) if param && g.transparent_member(k).is_some() && g.rng.chance(1, 2) => {
                g.transparent_member(k).map(|s| s.from_mix(&format!("MIX({salt}UL, 9)"))).unwrap_or_default()
            }
            Ty::Agg(k) => {
                if g.rng.chance(1, 2) {
                    format!("mk_T{k}({salt}UL)")
                } else {
                    *id += 1;
                    let _ = writeln!(pre, "        {} x{id};\n        fill_T{k}(&x{id}, {salt}UL);", g.type_name(k), id = *id);
                    format!("x{id}", id = *id)
                }
            }
            Ty::Void => String::new(),
        }
    };
    let mut id = 0usize;
    for (j, f) in funcs.iter().enumerate() {
        for round in 0..2 {
            let mut pre = String::new();
            let args: Vec<String> = f.params.iter().map(|t| arg_expr(&mut g, *t, &mut pre, &mut id, true)).collect();
            let callee_expr = if round == 1 {
                // Through a function pointer.
                let params: Vec<String> = f.params.iter().map(|t| ty_name(&g, *t)).collect();
                let _ = writeln!(pre, "        {} (*fp)({}) = F{j};", ty_name(&g, f.ret), if params.is_empty() { "void".to_string() } else { params.join(", ") });
                "fp".to_string()
            } else {
                format!("F{j}")
            };
            let call = format!("{callee_expr}({})", args.join(", "));
            caller.push_str("    {\n");
            caller.push_str(&pre);
            let _ = match f.ret {
                Ty::Void => writeln!(caller, "        {call};\n        printf(\"R{j} void\\n\");"),
                Ty::Sc(s) => writeln!(caller, "        {} r = {call};\n        printf(\"R{j} %lu\\n\", {});", s.c(), s.to_sum("r")),
                Ty::Var(s, a) => writeln!(caller, "        {} r = {call};\n        printf(\"R{j} %lu\\n\", {});", variant_name(s, a), s.to_sum("r")),
                Ty::Agg(k) => writeln!(caller, "        {} r = {call};\n        printf(\"R{j} %lu\\n\", sum_T{k}(&r));", g.type_name(k)),
            };
            caller.push_str("    }\n");
        }
    }
    {
        let mut pre = String::new();
        let args: Vec<String> = va_types.iter().map(|t| arg_expr(&mut g, *t, &mut pre, &mut id, false)).collect();
        caller.push_str("    {\n");
        caller.push_str(&pre);
        let _ = writeln!(caller, "        unsigned long r = V(7UL, {});\n        printf(\"RV %lu\\n\", r);", args.join(", "));
        caller.push_str("    }\n");
    }
    caller.push_str("    return 0;\n}\n");
    AbiProgram { caller, callee, va }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The generator exercises `long double`: as a scalar parameter or
    /// result, alone in a struct (class X87), in unions (X87, INTEGER or
    /// MEMORY), and in the variadic function.
    #[test]
    fn long_double_is_generated() {
        let (mut any, mut x87_struct, mut union_ld, mut va) = (0, 0, 0, 0);
        for seed in 0..200u64 {
            let p = generate(seed);
            any += usize::from(p.caller.contains("long double"));
            x87_struct += usize::from(p.callee.contains("{\n    long double f0;\n};") || p.callee.contains("{\n    long double f0[1];\n};"));
            union_ld += usize::from(p.callee.split("union T").skip(1).any(|u| u.split("};").next().is_some_and(|b| b.contains("long double"))));
            va += usize::from(p.va.contains("va_arg(ap, long double)") || p.va.split("va_arg(ap, ").skip(1).any(|t| t.starts_with("struct T") || t.starts_with("union T")) && p.va.contains("long double"));
        }
        eprintln!("of 200 programs: {any} with long double, {x87_struct} with struct {{ long double }}, {union_ld} with a union containing one, {va} with long double in the variadic part");
        assert!(any >= 120 && x87_struct >= 30 && union_ld >= 30 && va >= 30, "{any} {x87_struct} {union_ld} {va}");
    }

    /// `__int128` (G8) as a parameter or result and as a member, and in the
    /// variadic function.
    #[test]
    fn int128_is_generated() {
        let (mut any, mut member, mut va) = (0, 0, 0);
        for seed in 0..200u64 {
            let p = generate(seed);
            any += usize::from(p.caller.contains("__int128"));
            member += usize::from(p.callee.lines().any(|l| l.starts_with("    ") && l.contains("__int128 f")));
            va += usize::from(p.va.contains("__int128"));
        }
        eprintln!("of 200 programs: {any} with __int128, {member} with a member of that type, {va} in the variadic part");
        assert!(any >= 120 && member >= 60 && va >= 30, "{any} {member} {va}");
    }

    /// Transparent unions (G12): on the union and through a typedef, as a
    /// parameter given a member's value, and in the variadic function.
    #[test]
    fn transparent_unions_are_generated() {
        let (mut any, mut typedef, mut member_arg, mut va) = (0, 0, 0, 0);
        for seed in 0..200u64 {
            let p = generate(seed);
            any += usize::from(p.callee.contains("} __attribute__((transparent_union));"));
            typedef += usize::from(p.callee.contains("__attribute__((__transparent_union__));"));
            member_arg += usize::from(p.caller.contains("UL, 9)"));
            va += usize::from(p.va.contains("va_arg(ap, TU") || p.va.lines().any(|l| l.contains("va_arg(ap, union T") && p.va.contains("} __attribute__((transparent_union));")));
        }
        eprintln!("of 200 programs: {any} with a transparent union, {typedef} through a typedef, {member_arg} passing a member, {va} in the variadic part");
        assert!(any >= 60 && typedef >= 60 && member_arg >= 60 && va >= 20, "{any} {typedef} {member_arg} {va}");
    }

    /// Typedef variants (§35): members with a lowered and a raised
    /// alignment, parameters and results of a variant type.
    #[test]
    fn aligned_variants_are_generated() {
        let (mut member, mut lowered, mut raised, mut param, mut ret) = (0, 0, 0, 0, 0);
        for seed in 0..200u64 {
            let p = generate(seed);
            member += usize::from(p.callee.lines().any(|l| l.starts_with("    V") && l.ends_with(';') && !l.contains('(')));
            lowered += usize::from(p.callee.contains(" __attribute__((aligned(1)));"));
            raised += usize::from(p.callee.contains(" __attribute__((aligned(16)));"));
            param += usize::from(p.callee.split(['(', ',']).any(|t| t.trim_start().starts_with('V') && t.contains(" a")));
            ret += usize::from(p.callee.lines().any(|l| l.starts_with('V') && l.contains(" F")));
        }
        eprintln!("of 200 programs: {member} with a variant member, {lowered} aligned(1), {raised} aligned(16), {param} with a variant parameter, {ret} with a variant result");
        assert!(member >= 60 && lowered >= 40 && raised >= 40 && param >= 60 && ret >= 30, "{member} {lowered} {raised} {param} {ret}");
    }

    /// A union whose first member is floating has an integer mode in gcc,
    /// so `transparent_union` is ignored and only the union may be passed
    /// (seeds 3000011, 3000029, 3000040 and 3000071 once passed the member:
    /// gcc refused them).
    #[test]
    fn floating_first_member_is_never_passed_alone() {
        let mut rng = Rng::new(1);
        let mut g = Gen { rng: &mut rng, aggs: Vec::new(), variants: Vec::new() };
        for first in [Sc::Float, Sc::Double] {
            for typedef in [false, true] {
                g.aggs = vec![Agg { is_union: true, fields: vec![Field::Scalar(first)], active: 0, transparent: Some(typedef) }];
                assert!(g.transparent_member(0).is_none());
            }
        }
        g.aggs = vec![Agg { is_union: true, fields: vec![Field::Scalar(Sc::Long), Field::Scalar(Sc::Int)], active: 1, transparent: Some(false) }];
        assert!(g.transparent_member(0) == Some(Sc::Int));
    }
}

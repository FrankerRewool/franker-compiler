//! Random UB-free C program generator.
//!
//! Rules that keep programs well-defined (and identical across conforming
//! compilers on x86-64 Linux):
//! * Arithmetic happens only on `unsigned int` / `unsigned long` operands
//!   (narrow types are always widened through explicit casts first, so no
//!   promotion to signed `int` can overflow).
//! * Shift counts are masked; division and remainder are guarded against 0.
//! * Signed values are produced only by conversions (modulo on GCC, FRC and
//!   Clang) and consumed by comparisons, arithmetic right shifts, or
//!   conversion back to unsigned.
//! * Floating-point values reach integers only through range-checked
//!   conversions. `long double` values (x87 80-bit: constants, conversions
//!   from 64-bit integers that `double` cannot hold, arithmetic, compares,
//!   a global array initialized with constant expressions) may become
//!   infinite or NaN only through overflow; NaNs are only compared or
//!   rejected by those range checks, so their sign and payload (which C
//!   leaves open) never show.
//! * Function calls appear only as whole statements; there is no
//!   recursion; every loop has a constant trip count, except the array
//!   loops below; every variable is initialized.
//! * Array loops (for the vectorizer) run over `va8`..`va64` with run-time
//!   starts and bounds masked so that every index is in bounds: sums,
//!   xor/and/or reductions and element-wise stores, through pointers into
//!   the same array at run-time offsets (overlapping or not).
//! * Inline `asm` statements (in half the programs) compute fixed functions
//!   of their operands: their templates touch nothing but their operands
//!   and the registers they clobber, and read no flag they do not set.

use crate::rng::Rng;
use std::fmt::Write;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ty {
    U8,
    U16,
    U32,
    U64,
    I32,
    I64,
    F64,
    F80,
}

impl Ty {
    fn c(self) -> &'static str {
        match self {
            Ty::U8 => "unsigned char",
            Ty::U16 => "unsigned short",
            Ty::U32 => "unsigned int",
            Ty::U64 => "unsigned long",
            Ty::I32 => "int",
            Ty::I64 => "long",
            Ty::F64 => "double",
            Ty::F80 => "long double",
        }
    }
}

struct Var {
    name: String,
    ty: Ty,
}

struct Ctx<'a> {
    rng: &'a mut Rng,
    out: String,
    indent: usize,
    vars: Vec<Var>,
    /// Read-only loop counters in scope.
    counters: Vec<String>,
    func_index: usize,
    next_id: usize,
    stmt_budget: usize,
    /// Inline `asm` statements (G11): their own random stream, `None` in
    /// the programs without them.
    asm: Option<&'a mut Rng>,
    asm_id: usize,
}

const ARR_LEN: usize = 8;
/// Length of the arrays of the vectorizable loops (`va8` .. `va64`).
const VEC_LEN: usize = 64;

impl Ctx<'_> {
    fn line(&mut self, s: &str) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn fresh(&mut self, p: &str) -> String {
        self.next_id += 1;
        format!("{p}{}", self.next_id)
    }

    fn vars_of(&self, ty: Ty) -> Vec<String> {
        self.vars.iter().filter(|v| v.ty == ty).map(|v| v.name.clone()).collect()
    }

    fn const_u32(&mut self) -> String {
        match self.rng.below(5) {
            0 => format!("{}u", self.rng.below(10)),
            1 => format!("{}u", self.rng.below(1000)),
            2 => "0xFFFFFFFFu".into(),
            3 => format!("0x{:X}u", self.rng.next_u64() as u32),
            _ => format!("{}u", 1u32 << self.rng.below(32)),
        }
    }

    fn const_u64(&mut self) -> String {
        match self.rng.below(4) {
            0 => format!("{}ul", self.rng.below(100)),
            1 => "0xFFFFFFFFFFFFFFFFul".into(),
            2 => format!("0x{:X}ul", self.rng.next_u64()),
            _ => format!("{}ul", 1u64 << self.rng.below(64)),
        }
    }

    /// An `unsigned int` expression.
    fn e32(&mut self, depth: u32) -> String {
        if depth == 0 || self.rng.chance(1, 4) {
            return self.leaf32();
        }
        match self.rng.below(18) {
            0..=3 => {
                let op = *self.rng.pick(&["+", "-", "*", "&", "|", "^"]);
                format!("({} {op} {})", self.e32(depth - 1), self.e32(depth - 1))
            }
            // GNU builtins (docs/COMPAT_AUDIT.md G7): bit operations (the
            // undefined zero argument of clz/ctz is guarded), byte swaps,
            // overflow-checking arithmetic.
            13 => {
                let t = self.fresh("bi");
                let (f, zero) = *self.rng.pick(&[("clz", 32), ("ctz", 32)]);
                format!("({{ unsigned {t} = {}; {t} ? (unsigned)__builtin_{f}({t}) : {zero}u; }})", self.e32(depth - 1))
            }
            14 => {
                let f = *self.rng.pick(&["popcount", "parity"]);
                format!("((unsigned)__builtin_{f}({}))", self.e32(depth - 1))
            }
            15 => match self.rng.below(4) {
                0 => format!("__builtin_bswap32({})", self.e32(depth - 1)),
                1 => format!("((unsigned)__builtin_bswap16((unsigned short)({})))", self.e32(depth - 1)),
                2 => format!("((unsigned)__builtin_ffs((int)({})))", self.e32(depth - 1)),
                _ => format!("((unsigned)__builtin_clrsb((int)({})))", self.e32(depth - 1)),
            },
            16 => self.overflow_expr(depth - 1, false),
            // GNU atomic builtins (docs/COMPAT_AUDIT.md G9), on a temporary.
            17 => self.atomic_expr(depth - 1),
            // GNU (docs/COMPAT_AUDIT.md G6): `a ?: b`, a statement
            // expression, a cast to the `typeof` of an expression.
            9 => format!("(({}) ?: ({}))", self.e32(depth - 1), self.e32(depth - 1)),
            10 => {
                let t = self.fresh("se");
                let op = *self.rng.pick(&["+", "-", "*", "&", "|", "^"]);
                format!("({{ unsigned {t} = {}; {t} {op} {}; }})", self.e32(depth - 1), self.e32(depth - 1))
            }
            11 => format!("((__typeof__({}))({}))", self.e32(depth - 1), self.e64(depth - 1)),
            4 => {
                let op = *self.rng.pick(&["<<", ">>"]);
                format!("({} {op} ({} & 31u))", self.e32(depth - 1), self.e32(depth - 1))
            }
            5 => {
                let op = *self.rng.pick(&["/", "%"]);
                let (a, b) = (self.e32(depth - 1), self.e32(depth - 1));
                format!("(({b}) ? ({a}) {op} ({b}) : ({a}))")
            }
            6 => format!("(~{})", self.e32(depth - 1)),
            7 => format!("((unsigned)({}))", self.boolean(depth - 1)),
            8 => format!("({} ? {} : {})", self.boolean(depth - 1), self.e32(depth - 1), self.e32(depth - 1)),
            _ => match self.rng.below(4) {
                0 => format!("((unsigned)({}))", self.e64(depth - 1)),
                1 => format!("((unsigned)(unsigned char)({}))", self.e32(depth - 1)),
                2 => format!("((unsigned)(unsigned short)({}))", self.e32(depth - 1)),
                _ => format!("((unsigned)((int)({}) >> ({} & 31u)))", self.e32(depth - 1), self.e32(depth - 1)),
            },
        }
    }

    /// `__builtin_{add,sub,mul}_overflow` (or the `_p` form) of two operands
    /// of random integer types into a random result type, as an `unsigned`
    /// (`wide`: `unsigned long`) combining the overflow flag and the result.
    fn overflow_expr(&mut self, depth: u32, wide: bool) -> String {
        const TYPES: [&str; 9] = ["int", "unsigned", "signed char", "unsigned short", "long", "unsigned long", "short", "unsigned char", "long long"];
        let op = *self.rng.pick(&["add", "sub", "mul"]);
        let operand = |g: &mut Self, ty: &str| -> String {
            let wide_ty = matches!(ty, "long" | "unsigned long" | "long long");
            let e = if wide_ty { g.e64(depth) } else { g.e32(depth) };
            format!("({ty})({e})")
        };
        let ta = *self.rng.pick(&TYPES);
        let tb = *self.rng.pick(&TYPES);
        let tr = *self.rng.pick(&TYPES);
        let (a, b) = (operand(self, ta), operand(self, tb));
        let ut = if wide { "unsigned long" } else { "unsigned" };
        if self.rng.chance(1, 4) {
            return format!("(({ut})__builtin_{op}_overflow_p({a}, {b}, ({tr})0))");
        }
        let t = self.fresh("ov");
        let o = self.fresh("of");
        format!("({{ {tr} {t}; {ut} {o} = ({ut})__builtin_{op}_overflow({a}, {b}, &{t}); {o} * 1000003u + ({ut}){t}; }})")
    }

    /// An atomic builtin (G9) on a fresh temporary of a random integer type,
    /// as an `unsigned` combining the builtin's value and the object after it.
    fn atomic_expr(&mut self, depth: u32) -> String {
        const ORDERS: [&str; 5] = ["__ATOMIC_RELAXED", "__ATOMIC_ACQUIRE", "__ATOMIC_RELEASE", "__ATOMIC_ACQ_REL", "__ATOMIC_SEQ_CST"];
        const OPS: [&str; 12] = ["fetch_add", "add_fetch", "fetch_sub", "sub_fetch", "fetch_and", "and_fetch", "fetch_or", "or_fetch", "fetch_xor", "xor_fetch", "fetch_nand", "nand_fetch"];
        let ty = *self.rng.pick(&["unsigned", "unsigned char", "unsigned short", "int", "signed char", "unsigned long"]);
        let (x, y) = (self.e32(depth), self.e32(depth));
        let t = self.fresh("at");
        let r = self.fresh("ar");
        let order = *self.rng.pick(&ORDERS);
        let op = match self.rng.below(10) {
            0..=6 => format!("__atomic_{}(&{t}, ({ty})({y}), {order})", self.rng.pick(&OPS)),
            7 => format!("__atomic_exchange_n(&{t}, ({ty})({y}), {order})"),
            8 => {
                let (s, f) = *self.rng.pick(&[("__ATOMIC_SEQ_CST", "__ATOMIC_SEQ_CST"), ("__ATOMIC_ACQ_REL", "__ATOMIC_ACQUIRE"), ("__ATOMIC_RELEASE", "__ATOMIC_RELAXED"), ("__ATOMIC_RELAXED", "__ATOMIC_RELAXED")]);
                let e = self.fresh("ae");
                let z = self.e32(depth);
                return format!("({{ {ty} {t} = ({ty})({x}); {ty} {e} = ({ty})({y}); unsigned {r} = (unsigned)__atomic_compare_exchange_n(&{t}, &{e}, ({ty})({z}), {}, {s}, {f}); {r} * 31u + (unsigned){t} * 7u + (unsigned){e}; }})", self.rng.below(2));
            }
            _ => format!("__sync_val_compare_and_swap(&{t}, ({ty})({x}), ({ty})({y}))"),
        };
        format!("({{ {ty} {t} = ({ty})({x}); unsigned {r} = (unsigned){op}; {r} * 31u + (unsigned){t}; }})")
    }

    fn leaf32(&mut self) -> String {
        let mut options: Vec<String> = Vec::new();
        for ty in [Ty::U32, Ty::U8, Ty::U16, Ty::I32] {
            for v in self.vars_of(ty) {
                options.push(if ty == Ty::U32 { v } else { format!("((unsigned){v})") });
            }
        }
        for c in self.counters.clone() {
            options.push(format!("((unsigned){c})"));
        }
        options.push(format!("ga32[{}]", self.rng.below(ARR_LEN as u64)));
        options.push("((unsigned)gs.a)".into());
        options.push("((unsigned)gs.b)".into());
        options.push("gs.c".into());
        options.push(self.const_u32());
        options.push(self.const_u32());
        self.rng.pick(&options).clone()
    }

    /// An `unsigned long` expression.
    fn e64(&mut self, depth: u32) -> String {
        if depth == 0 || self.rng.chance(1, 4) {
            return self.leaf64();
        }
        match self.rng.below(15) {
            0..=3 => {
                let op = *self.rng.pick(&["+", "-", "*", "&", "|", "^"]);
                format!("({} {op} {})", self.e64(depth - 1), self.e64(depth - 1))
            }
            // GNU `__int128` (docs/COMPAT_AUDIT.md G8): 128-bit products,
            // quotients (libgcc), shifts and comparisons, cut back to 64 bits;
            // multiply-accumulate, 128x128-bit products and borrows (the
            // `umulhi` and carry chains of audit R3); carries written in C
            // and a 64-bit subtract from 32-bit halves (R3b `adc`/`sbb`).
            14 => {
                let (a, b, c) = (self.e64(depth - 1), self.e64(depth - 1), self.e64(depth - 1));
                match self.rng.below(11) {
                    9 => {
                        let (s, t) = (self.fresh("cs"), self.fresh("ct"));
                        format!("({{ unsigned long {s} = {a}, {t} = {s} + ({b}); ({t} < {s}) + ({c}) - ({s} > {t}) + {t}; }})")
                    }
                    10 => {
                        let (x, y, l) = (self.fresh("bx"), self.fresh("by"), self.fresh("bl"));
                        format!("({{ unsigned long {x} = {a}, {y} = {b}; unsigned {l} = (unsigned){x} - (unsigned){y}; (unsigned long)((unsigned)({x} >> 32) - (unsigned)({y} >> 32) - ((unsigned){x} < (unsigned){y})) << 32 | {l}; }})")
                    }
                    6 => format!("((unsigned long)(((((unsigned __int128)({c}) << 64) | ({a})) + (unsigned __int128)({a}) * ({b})) >> 64))"),
                    7 => format!("((unsigned long)(((((unsigned __int128)({a}) << 64) | ({b})) * ((((unsigned __int128)({c}) << 64) | ({a})))) >> 64))"),
                    8 => format!("((unsigned long)(((((unsigned __int128)({a}) << 64) | ({b})) - (unsigned __int128)({c}) * ({b})) >> 64))"),
                    0 => format!("((unsigned long)(((unsigned __int128)({a}) * ({b})) >> 64))"),
                    1 => format!("((unsigned long)(((__int128)(long)({a}) * (long)({b})) >> (({c}) & 127ul)))"),
                    2 => format!("((unsigned long)((((unsigned __int128)({a}) << 64) | ({b})) / (({c}) | 1ul)))"),
                    // (No signed overflow: the shifted value stays within 2^126.)
                    3 => format!("((unsigned long)(((__int128)((unsigned __int128)(__int128)(long)({a}) << 63) - (long)({b})) % ((__int128)(long)({c}) | 1)))"),
                    4 => format!("((unsigned long)((((unsigned __int128)({a}) << (({c}) & 63ul)) + ({b})) < ((unsigned __int128)({b}) << 40)))"),
                    // Unsigned negation, then the conversion to signed (gcc: wraps).
                    _ => format!("((unsigned long)((__int128)(-(((unsigned __int128)({a}) << 64) ^ (unsigned __int128)(long)({b}))) >> 3))"),
                }
            }
            11 => {
                let t = self.fresh("bi");
                let f = *self.rng.pick(&["clzl", "ctzl", "clzll", "ctzll"]);
                format!("({{ unsigned long {t} = {}; {t} ? (unsigned long)__builtin_{f}({t}) : 64ul; }})", self.e64(depth - 1))
            }
            12 => match self.rng.below(5) {
                0 => format!("((unsigned long)__builtin_popcountl({}))", self.e64(depth - 1)),
                1 => format!("((unsigned long)__builtin_parityll({}))", self.e64(depth - 1)),
                2 => format!("((unsigned long)__builtin_ffsl((long)({})))", self.e64(depth - 1)),
                3 => format!("((unsigned long)__builtin_clrsbll((long long)({})))", self.e64(depth - 1)),
                _ => format!("__builtin_bswap64({})", self.e64(depth - 1)),
            },
            13 => self.overflow_expr(depth - 1, true),
            8 => format!("(({}) ?: ({}))", self.e64(depth - 1), self.e64(depth - 1)),
            9 => {
                let t = self.fresh("se");
                let op = *self.rng.pick(&["+", "-", "*", "&", "|", "^"]);
                format!("({{ unsigned long {t} = {}; {t} {op} {}; }})", self.e64(depth - 1), self.e64(depth - 1))
            }
            4 => {
                let op = *self.rng.pick(&["<<", ">>"]);
                format!("({} {op} ({} & 63ul))", self.e64(depth - 1), self.e64(depth - 1))
            }
            5 => {
                let op = *self.rng.pick(&["/", "%"]);
                let (a, b) = (self.e64(depth - 1), self.e64(depth - 1));
                format!("(({b}) ? ({a}) {op} ({b}) : ({a}))")
            }
            6 => format!("({} ? {} : {})", self.boolean(depth - 1), self.e64(depth - 1), self.e64(depth - 1)),
            7 if self.rng.chance(1, 2) => {
                let d = self.eld(depth - 1);
                format!("((({d}) > -1e18L && ({d}) < 1e18L) ? (unsigned long)(long)({d}) : 9ul)")
            }
            7 => {
                let d = self.ef(depth - 1);
                format!("((({d}) > -1e15 && ({d}) < 1e15) ? (unsigned long)(long)({d}) : 7ul)")
            }
            _ => match self.rng.below(3) {
                0 => format!("((unsigned long)({}))", self.e32(depth - 1)),
                1 => format!("((unsigned long)(long)(int)({}))", self.e32(depth - 1)),
                _ => format!("((unsigned long)((long)({}) >> ({} & 63ul)))", self.e64(depth - 1), self.e64(depth - 1)),
            },
        }
    }

    fn leaf64(&mut self) -> String {
        let mut options: Vec<String> = Vec::new();
        for ty in [Ty::U64, Ty::I64] {
            for v in self.vars_of(ty) {
                options.push(if ty == Ty::U64 { v } else { format!("((unsigned long){v})") });
            }
        }
        options.push(format!("ga64[{}]", self.rng.below(ARR_LEN as u64)));
        options.push("((unsigned long)gs.d)".into());
        options.push(self.const_u64());
        options.push(self.const_u64());
        self.rng.pick(&options).clone()
    }

    /// A `double` expression.
    fn ef(&mut self, depth: u32) -> String {
        if depth == 0 || self.rng.chance(1, 3) {
            let mut options = self.vars_of(Ty::F64);
            options.push(format!("{}.{}", self.rng.below(100), self.rng.below(1000)));
            options.push(format!("((double){})", self.leaf32()));
            options.push(format!("((double)(int){})", self.leaf32()));
            return self.rng.pick(&options).clone();
        }
        match self.rng.below(7) {
            0..=2 => {
                let op = *self.rng.pick(&["+", "-", "*"]);
                format!("({} {op} {})", self.ef(depth - 1), self.ef(depth - 1))
            }
            5 => format!("(({}) ?: ({}))", self.ef(depth - 1), self.ef(depth - 1)),
            6 => {
                let t = self.fresh("sd");
                format!("({{ double {t} = {}; {t} * 0.5 + {}; }})", self.ef(depth - 1), self.ef(depth - 1))
            }
            3 => {
                let (a, b) = (self.ef(depth - 1), self.ef(depth - 1));
                format!("(({b}) != 0.0 ? ({a}) / ({b}) : ({a}))")
            }
            _ if self.rng.chance(1, 3) => format!("((double)({}))", self.eld(depth - 1)),
            _ => format!("((double)({}))", self.e64(depth - 1)),
        }
    }

    /// A `long double` expression.
    fn eld(&mut self, depth: u32) -> String {
        if depth == 0 || self.rng.chance(1, 3) {
            let mut options = self.vars_of(Ty::F80);
            options.push(format!("{}.{}L", self.rng.below(100), self.rng.below(1000)));
            options.push(format!("gld[{}]", self.rng.below(4)));
            // Exact in 64 bits, not in a `double`.
            options.push(format!("((long double){})", self.leaf64()));
            options.push(format!("((long double)(long){})", self.leaf64()));
            options.push(format!("((long double){})", self.leaf32()));
            return self.rng.pick(&options).clone();
        }
        match self.rng.below(6) {
            0..=2 => {
                let op = *self.rng.pick(&["+", "-", "*"]);
                format!("({} {op} {})", self.eld(depth - 1), self.eld(depth - 1))
            }
            3 => {
                let (a, b) = (self.eld(depth - 1), self.eld(depth - 1));
                format!("(({b}) != 0.0L ? ({a}) / ({b}) : ({a}))")
            }
            4 => format!("((long double)({}))", self.e64(depth - 1)),
            _ => format!("((long double)({}))", self.ef(depth - 1)),
        }
    }

    /// An `int` 0/1 expression.
    fn boolean(&mut self, depth: u32) -> String {
        let d = depth.saturating_sub(1);
        match self.rng.below(7) {
            0 => {
                let op = *self.rng.pick(&["<", ">", "<=", ">=", "==", "!="]);
                format!("({} {op} {})", self.e32(d), self.e32(d))
            }
            1 => {
                let op = *self.rng.pick(&["<", ">", "<=", ">=", "==", "!="]);
                format!("({} {op} {})", self.e64(d), self.e64(d))
            }
            2 => {
                let op = *self.rng.pick(&["<", ">", "<=", ">="]);
                format!("((int)({}) {op} (int)({}))", self.e32(d), self.e32(d))
            }
            3 => format!("(!{})", self.e32(d)),
            4 if depth > 0 => format!("({} && {})", self.boolean(d), self.boolean(d)),
            5 if depth > 0 => format!("({} || {})", self.boolean(d), self.boolean(d)),
            _ if self.rng.chance(1, 2) => {
                let op = *self.rng.pick(&["<", ">", "<=", ">=", "==", "!="]);
                format!("({} {op} {})", self.eld(d), self.eld(d))
            }
            _ => {
                let op = *self.rng.pick(&["<", ">", "=="]);
                format!("({} {op} {})", self.ef(d), self.ef(d))
            }
        }
    }

    fn assign_value(&mut self, ty: Ty) -> String {
        match ty {
            Ty::U8 => format!("(unsigned char)({})", self.e32(3)),
            Ty::U16 => format!("(unsigned short)({})", self.e32(3)),
            Ty::U32 => self.e32(3),
            Ty::U64 => self.e64(3),
            Ty::I32 => format!("(int)({})", self.e32(3)),
            Ty::I64 => format!("(long)({})", self.e64(3)),
            Ty::F64 => self.ef(3),
            Ty::F80 => self.eld(3),
        }
    }

    fn stmt(&mut self, depth: u32) {
        if let Some(r) = self.asm.take() {
            if r.chance(1, 4) {
                self.asm_id += 1;
                let s = asm_stmt(r, &self.vars, &self.counters, self.asm_id);
                self.line(&s);
            }
            self.asm = Some(r);
        }
        if self.stmt_budget == 0 {
            // Labels need a statement after them in C11.
            self.line(";");
            return;
        }
        self.stmt_budget -= 1;
        if self.rng.chance(1, 8) {
            if self.rng.chance(1, 3) {
                self.counted_loop();
            } else {
                self.array_loop();
            }
            return;
        }
        let choice = if depth == 0 { self.rng.below(6) } else { self.rng.below(12) };
        match choice {
            0 | 1 => {
                let v = self.rng.below(self.vars.len() as u64) as usize;
                let (name, ty) = (self.vars[v].name.clone(), self.vars[v].ty);
                let val = self.assign_value(ty);
                self.line(&format!("{name} = {val};"));
            }
            2 => {
                let us: Vec<(String, Ty)> = self.vars.iter().filter(|v| matches!(v.ty, Ty::U32 | Ty::U64)).map(|v| (v.name.clone(), v.ty)).collect();
                if let Some((name, ty)) = us.get(self.rng.below(us.len().max(1) as u64) as usize).cloned() {
                    let op = *self.rng.pick(&["+=", "-=", "*=", "^=", "|=", "&="]);
                    let val = if ty == Ty::U32 { self.e32(2) } else { self.e64(2) };
                    self.line(&format!("{name} {op} {val};"));
                } else {
                    self.line("ga32[0]++;");
                }
            }
            3 => {
                let (i, v) = (self.e32(2), self.e32(3));
                self.line(&format!("ga32[({i}) & 7u] = {v};"));
            }
            4 => {
                let field = *self.rng.pick(&["a", "b", "c"]);
                let v = self.e32(3);
                self.line(&format!("gs.{field} = {v};"));
                if self.rng.chance(1, 3) {
                    let v = self.e64(2);
                    // (Added as unsigned: a signed `+=` could overflow.)
                    self.line(&format!("gs.d = (long)((unsigned long)gs.d + (unsigned long)({v}));"));
                }
            }
            5 => {
                let (i, v) = (self.e32(2), self.e64(3));
                self.line(&format!("ga64[({i}) & 7u] ^= {v};"));
            }
            6 => {
                let c = self.boolean(2);
                self.line(&format!("if ({c}) {{"));
                self.block(depth - 1, 3);
                if self.rng.chance(1, 2) {
                    self.line("} else {");
                    self.block(depth - 1, 3);
                }
                self.line("}");
            }
            7 => {
                let i = self.fresh("i");
                let n = 1 + self.rng.below(6);
                self.line(&format!("for (int {i} = 0; {i} < {n}; {i}++) {{"));
                self.counters.push(i);
                self.block(depth - 1, 3);
                self.counters.pop();
                self.line("}");
            }
            8 => {
                let s = self.e32(2);
                self.line(&format!("switch (({s}) & 7u) {{"));
                let cases = 1 + self.rng.below(4);
                let mut used = Vec::new();
                for _ in 0..cases {
                    let k = self.rng.below(8);
                    if used.contains(&k) {
                        continue;
                    }
                    used.push(k);
                    self.line(&format!("case {k}:"));
                    self.indent += 1;
                    self.block(0, 2);
                    if self.rng.chance(3, 4) {
                        self.line("break;");
                    }
                    self.indent -= 1;
                }
                if self.rng.chance(1, 2) {
                    self.line("default:");
                    self.indent += 1;
                    self.block(0, 2);
                    self.indent -= 1;
                }
                self.line("}");
            }
            9 if self.func_index > 0 => {
                let callee = self.rng.below(self.func_index as u64);
                let (a, b, c) = (self.e32(2), self.e64(2), self.e32(2));
                let us: Vec<String> = self.vars_of(Ty::U64);
                let target = us.first().cloned().unwrap_or_else(|| "gacc".into());
                self.line(&format!("{target} += f{callee}({a}, {b}, (int)({c}));"));
            }
            10 => {
                let p = self.fresh("p");
                let (i, v) = (self.e32(2), self.e32(2));
                self.line("{");
                self.indent += 1;
                self.line(&format!("unsigned int *{p} = &ga32[({i}) & 7u];"));
                self.line(&format!("*{p} += {v};"));
                self.indent -= 1;
                self.line("}");
            }
            _ => {
                let i = self.fresh("w");
                let n = 1 + self.rng.below(5);
                self.line(&format!("{{ int {i} = {n}; while ({i}-- > 0) {{"));
                self.indent += 1;
                self.block(depth - 1, 2);
                self.indent -= 1;
                self.line("} }");
            }
        }
    }

    /// A loop over `va8`/`va16`/`va32`/`va64` of the shapes the vectorizer
    /// takes (and some near misses): a reduction into a fresh variable
    /// (plain, under an `if`, or a count of compares), or an element-wise
    /// store (of another element size, through a conversion, or a select)
    /// through a pointer at a run-time offset into an array. Elements are
    /// cast to the computation type (`unsigned int` or `unsigned long`)
    /// before any arithmetic, so no promotion to `int` can overflow. Starts
    /// are below 8, trip counts below 32, pointer offsets below 16, so
    /// every index stays below `VEC_LEN`. Reductions go into the parameter
    /// `b`, never into the global `gacc`: `main` does `gacc += fN(...)`,
    /// and whether that reads `gacc` before or after the call is
    /// unspecified in C.
    fn array_loop(&mut self) {
        const ARRAYS: [(&str, &str); 4] = [("va8", "unsigned char"), ("va16", "unsigned short"), ("va32", "unsigned int"), ("va64", "unsigned long")];
        let (arr, ety) = *self.rng.pick(&ARRAYS);
        let wide = arr == "va64" || self.rng.chance(1, 4);
        let (ty, sfx, bits) = if wide { ("unsigned long", "ul", 64) } else { ("unsigned int", "u", 32) };
        let expr = |c: &mut Self| if wide { c.e64(2) } else { c.e32(2) };
        let (i, k, r) = (self.fresh("i"), self.fresh("k"), self.fresh("r"));
        let (start, bound) = (self.e32(2), self.e32(2));
        let counter = *self.rng.pick(&["int", "unsigned", "long"]);
        let inv = expr(self);
        self.line("{");
        self.indent += 1;
        self.line(&format!("{ty} {k} = {inv};"));
        let head = format!("for ({counter} {i} = ({counter})(({start}) & 7u); {i} < ({counter})(({bound}) & 31u); {i}++)");
        // An element: the array itself or a second pointer into it.
        let src = if self.rng.chance(1, 2) {
            let p = self.fresh("s");
            let off = self.e32(2);
            self.line(&format!("const {ety} *{p} = {arr} + (({off}) & 15u);"));
            p
        } else {
            arr.to_string()
        };
        let x = format!("(({ty}){src}[{i}])");
        let elem = match self.rng.below(7) {
            0 => x.clone(),
            1 => format!("({x} + {k})"),
            2 => format!("({x} ^ {k})"),
            3 => format!("({x} << {})", self.rng.below(bits)),
            4 => format!("({x} & {k})"),
            5 => format!("({x} > {k} ? {x} : {k})"),
            _ => format!("({x} & 1{sfx} ? {x} : ~{x})"),
        };
        match self.rng.below(5) {
            0 | 1 => {
                // Reduction (`x - r` is not one: it must stay scalar and right).
                let init = expr(self);
                let upd = match self.rng.below(6) {
                    0 => format!("{r} += {elem};"),
                    1 => format!("{r} -= {elem};"),
                    2 => format!("{r} ^= {elem};"),
                    3 => format!("{r} |= {elem};"),
                    4 => format!("{r} &= {elem};"),
                    _ => format!("{r} = {elem} - {r};"),
                };
                self.line(&format!("{ty} {r} = {init};"));
                self.line(&format!("{head} {upd}"));
                self.line(&format!("b += {r};"));
            }
            2 => {
                // Under a condition, or a count of compares.
                let cmp = *self.rng.pick(&["<", ">", "<=", ">=", "==", "!="]);
                self.line(&format!("{ty} {r} = 0;"));
                if self.rng.chance(1, 2) {
                    let op = *self.rng.pick(&["+=", "-=", "^=", "|="]);
                    self.line(&format!("{head} {{ if ({x} {cmp} {k}) {r} {op} {elem}; }}"));
                } else {
                    self.line(&format!("{head} {r} += ({elem} {cmp} {k});"));
                }
                self.line(&format!("b += {r};"));
            }
            _ => {
                // A store, possibly of another element size.
                let (darr, dty) = *self.rng.pick(&ARRAYS);
                let d = self.fresh("d");
                let off = self.e32(2);
                self.line(&format!("{dty} *{d} = {darr} + (({off}) & 15u);"));
                let val = match self.rng.below(4) {
                    0 => format!("{elem} + 1{sfx}"),
                    1 => format!("{elem} | ({ty}){d}[{i}]"),
                    2 => k.clone(),
                    _ => format!("{elem} - ({x} >> 1)"),
                };
                if self.rng.chance(1, 3) {
                    // A store and a reduction in one loop.
                    self.line(&format!("{ty} {r} = 0;"));
                    self.line(&format!("{head} {{ {r} += {x}; {d}[{i}] = ({dty})({val}); }}"));
                    self.line(&format!("b += {r};"));
                } else {
                    self.line(&format!("{head} {d}[{i}] = ({dty})({val});"));
                }
            }
        }
        self.indent -= 1;
        self.line("}");
    }

    /// A bottom-tested counted loop: `do { ... } while (--n)` (or `while
    /// (++c != end)`) of 1..32 iterations over pointers walking up (`*p++`)
    /// or down (`*--p`) through one array, or from one array into another
    /// (possibly the same one, overlapping, or of another element size);
    /// the element computation is often the saturating subtraction written
    /// out (`m >= k ? m - k : 0` and its variants). Sometimes a running
    /// sum is used after the loop (it must stay scalar). Starts are below
    /// 16, so every access stays below 48 < `VEC_LEN`.
    fn counted_loop(&mut self) {
        const ARRAYS: [(&str, &str); 4] = [("va8", "unsigned char"), ("va16", "unsigned short"), ("va32", "unsigned int"), ("va64", "unsigned long")];
        let (arr, ety) = *self.rng.pick(&ARRAYS);
        let wide = arr == "va64" || self.rng.chance(1, 4);
        let (ty, bits) = if wide { ("unsigned long", 64) } else { ("unsigned int", 32) };
        let (n, k, m, r) = (self.fresh("n"), self.fresh("k"), self.fresh("m"), self.fresh("r"));
        let (p, q) = (self.fresh("p"), self.fresh("q"));
        let count = self.e32(2);
        let inv = if wide { self.e64(2) } else { self.e32(2) };
        let (o1, o2) = (self.e32(2), self.e32(2));
        let down = self.rng.chance(1, 2);
        self.line("{");
        self.indent += 1;
        self.line(&format!("unsigned {n} = 1u + (({count}) & 31u);"));
        // Sometimes a constant bound around the element range.
        let kval = match self.rng.below(4) {
            0 => format!("({ty}){}", *self.rng.pick(&["0", "1", "255", "256", "65535", "65536", "4294967295"])),
            _ => inv,
        };
        self.line(&format!("{ty} {k} = {kval};"));
        let (sarr, sty) = if self.rng.chance(1, 2) { (arr, ety) } else { *self.rng.pick(&ARRAYS) };
        let two = self.rng.chance(1, 2);
        let end = if down { format!(" + {n}") } else { String::new() };
        self.line(&format!("{ety} *{p} = {arr} + (({o1}) & 15u){end};"));
        if two {
            self.line(&format!("const {sty} *{q} = {sarr} + (({o2}) & 15u){end};"));
        }
        let expr = match self.rng.below(7) {
            0 => format!("({m} >= {k} ? {m} - {k} : 0)"),
            1 => format!("({m} > {k} ? {m} - {k} : 0)"),
            2 => format!("({m} < {k} ? 0 : {m} - {k})"),
            3 => format!("({m} + {k})"),
            4 => format!("({m} ^ {k})"),
            5 => format!("({m} << {})", self.rng.below(bits)),
            _ => format!("({m} > {k} ? {m} : {k})"),
        };
        let sum = self.rng.chance(1, 5);
        if sum {
            self.line(&format!("{ty} {r} = 0;"));
        }
        let load = match (two, down) {
            (true, true) => format!("*--{q}"),
            (true, false) => format!("*{q}++"),
            (false, true) => format!("*--{p}"),
            (false, false) => format!("*{p}"),
        };
        let store = match (two, down) {
            (true, true) => format!("*--{p}"),
            (true, false) | (false, false) => format!("*{p}++"),
            (false, true) => format!("*{p}"),
        };
        let acc = if sum { format!(" {r} += {m};") } else { String::new() };
        let body = format!("{ty} {m} = ({ty}){load}; {store} = ({ety}){expr};{acc}");
        if self.rng.chance(1, 3) {
            let (c, e) = (self.fresh("c"), self.fresh("e"));
            let start = self.e32(2);
            self.line(&format!("unsigned {c} = {start};"));
            self.line(&format!("unsigned {e} = {c} + {n};"));
            self.line(&format!("do {{ {body} }} while (++{c} != {e});"));
        } else {
            self.line(&format!("do {{ {body} }} while (--{n});"));
        }
        if sum {
            self.line(&format!("b += {r};"));
        }
        self.indent -= 1;
        self.line("}");
    }

    fn block(&mut self, depth: u32, max: u64) {
        self.indent += 1;
        let n = 1 + self.rng.below(max);
        for _ in 0..n {
            self.stmt(depth);
        }
        self.indent -= 1;
    }
}

/// An inline `asm` statement (docs/COMPAT_AUDIT.md §33, G11) on the
/// variables in scope, all on one line: register, memory, immediate,
/// matching, fixed-register, early-clobber, SSE and flag operands, operand
/// modifiers and names, clobbers of callee-saved registers, `%=` labels and
/// `asm goto` (with an output only read on the way that falls through).
/// Every template keeps to its operands and the registers it clobbers and
/// reads no flag it does not set, so gcc and frcc agree on what it
/// computes whatever registers they pick.
fn asm_stmt(r: &mut Rng, vars: &[Var], counters: &[String], id: usize) -> String {
    let of = |ty: Ty| -> Vec<&str> { vars.iter().filter(|v| v.ty == ty).map(|v| v.name.as_str()).collect() };
    let (u32s, u64s, i32s) = (of(Ty::U32), of(Ty::U64), of(Ty::I32));
    // An `unsigned int` input: a variable, a loop counter or a constant.
    let input = |r: &mut Rng| -> String {
        match r.below(4) {
            0 if !counters.is_empty() => format!("(unsigned){}", r.pick(counters)),
            1 => format!("{}u", r.below(1 << 20)),
            _ => r.pick(&u32s).to_string(),
        }
    };
    let input64 = |r: &mut Rng| -> String {
        if r.chance(1, 3) {
            format!("{}ul", r.below(1 << 31))
        } else {
            r.pick(&u64s).to_string()
        }
    };
    let x = *r.pick(&u32s);
    let xx = *r.pick(&u64s);
    let mut form = r.below(25);
    // The forms on narrow, signed and floating-point locals, when the
    // function has them.
    let narrow = |ty: Ty| vars.iter().find(|v| v.ty == ty).map(|v| v.name.clone());
    if matches!((form, narrow(Ty::F64), narrow(Ty::U8), narrow(Ty::U16), narrow(Ty::I64)), (13, None, ..) | (14, _, None, ..) | (16, _, _, None, _) | (17, .., None)) {
        form = 0;
    }
    match form {
        0 => format!(r#"__asm__("addl %1, %0" : "+r"({x}) : "g"({}));"#, input(r)),
        1 => format!(r#"__asm__("imull %1, %0" : "+r"({x}) : "rm"({}));"#, input(r)),
        2 => {
            let (z, y) = (input(r), input(r));
            format!(r#"__asm__("xorl %2, %0" : "=r"({x}) : "0"({z}), "r"({y}));"#)
        }
        3 => format!(r#"__asm__("roll %%cl, %0" : "+r"({x}) : "c"({}));"#, input(r)),
        4 => {
            // `bt` sets only the carry flag (and leaves the others
            // undefined or as they were), `cmp` and `test` all of them.
            let op = *r.pick(&["cmpl", "testl", "btl"]);
            let cc = if op == "btl" {
                *r.pick(&["c", "nc", "b", "ae", "nae", "nb"])
            } else {
                *r.pick(&["a", "ae", "b", "be", "c", "nc", "e", "ne", "z", "nz", "g", "ge", "l", "le", "ng", "nle", "s", "ns", "o", "no", "p", "np"])
            };
            let ty = *r.pick(&["_Bool", "unsigned char", "int"]);
            let y = input(r);
            format!(r#"{{ {ty} fl{id}; __asm__("{op} %2, %1" : "=@cc{cc}"(fl{id}) : "r"({x}), "r"({y})); {x} = {x} * 3u + (unsigned)fl{id}; }}"#)
        }
        5 => format!(r#"__asm__("bswap %0" : "+r"({x}));"#),
        6 => {
            let op = *r.pick(&["addq", "subq", "xorq", "andq", "orq", "imulq"]);
            format!(r#"__asm__("{op} %1, %0" : "+r"({xx}) : "er"({}));"#, input64(r))
        }
        7 => {
            let k = r.below(ARR_LEN as u64);
            if r.chance(1, 2) {
                format!(r#"__asm__("addl %1, %0" : "+m"(ga32[{k}]) : "ri"({}));"#, input(r))
            } else {
                format!(r#"__asm__("xorq %1, %0" : "+m"(ga64[{k}]) : "r"({}));"#, input64(r))
            }
        }
        8 => {
            let yy = *r.pick(&u64s);
            format!(r#"{{ unsigned long hi{id}, lo{id}; __asm__("mulq %3" : "=a"(lo{id}), "=d"(hi{id}) : "0"({xx}), "rm"({yy}) : "cc"); {xx} = lo{id} ^ hi{id}; }}"#)
        }
        9 => {
            let (r64, r32) = *r.pick(&[("rbx", "ebx"), ("r12", "r12d"), ("r13", "r13d"), ("r14", "r14d"), ("r15", "r15d")]);
            format!(r#"__asm__("movl %1, %%{r32}\n\taddl %%{r32}, %0" : "+r"({x}) : "r"({}) : "{r64}");"#, input(r))
        }
        10 => {
            let (y, z) = (input(r), input(r));
            format!(r#"__asm__("movl %1, %0\n\tsubl %2, %0" : "=&r"({x}) : "r"({y}), "rm"({z}));"#)
        }
        11 => {
            let (bit, m) = (r.below(32), r.below(1 << 16));
            let label = if r.chance(1, 2) { "%l2".to_string() } else { format!("%l[ag{id}]") };
            format!(r#"{{ __asm__ goto("btl $%c1, %0\n\tjc {label}" : : "r"({x}), "i"({bit}) : "cc" : ag{id}); {x} ^= {m}u; ag{id}: ; }}"#)
        }
        12 => {
            let k = r.below(1 << 12);
            format!(r#"{{ unsigned t{id} = {x}; __asm__ goto("subl ${k}, %0\n\tjbe %l[ag{id}]" : "+r"(t{id}) : : "cc" : ag{id}); {x} = t{id}; ag{id}: ; }}"#)
        }
        13 => {
            let d = narrow(Ty::F64).unwrap_or_default();
            let op = *r.pick(&["addsd", "subsd", "mulsd", "minsd", "maxsd"]);
            if r.chance(1, 2) {
                format!(r#"__asm__("{op} %1, %0" : "+x"({d}) : "x"((double)({})));"#, input(r))
            } else {
                format!(r#"__asm__("{op} %1, %0" : "+x"({d}) : "xm"({d}));"#)
            }
        }
        14 => {
            let b = narrow(Ty::U8).unwrap_or_default();
            format!(r#"__asm__("addb %1, %0" : "+q"({b}) : "q"((unsigned char)({})));"#, input(r))
        }
        15 => format!(r#"__asm__("movzbl %b1, %0" : "=r"({x}) : "q"({}));"#, input(r)),
        16 => {
            let w = narrow(Ty::U16).unwrap_or_default();
            format!(r#"__asm__("rolw $%c1, %0" : "+r"({w}) : "i"({}));"#, 1 + r.below(15))
        }
        17 => {
            let l = narrow(Ty::I64).unwrap_or_default();
            if r.chance(1, 2) {
                format!(r#"__asm__("sarq $%c1, %0" : "+r"({l}) : "n"({}));"#, r.below(64))
            } else {
                format!(r#"__asm__("negq %0" : "+r"({l}));"#)
            }
        }
        18 => format!(r#"__asm__("notl %0" : "+r"({}));"#, r.pick(&i32s)),
        19 => format!(r#"__asm__("testl %1, %1\n\tjz .Lfz%=\n\taddl $7, %0\n.Lfz%=:" : "+r"({x}) : "r"({}) : "cc");"#, input(r)),
        20 => r.pick(&[r#"__asm__("nop");"#, r#"__asm__ volatile("" ::: "memory");"#, r#"__asm__ __volatile__("pause");"#]).to_string(),
        21 => format!(r#"__asm__("movl %k1, %k0" : "=r"({xx}) : "r"({}));"#, input64(r)),
        22 => {
            let (y, z, disp) = (input(r), input(r), r.below(256));
            format!(r#"__asm__("leal {disp}(%q1,%q2), %0" : "=r"({x}) : "r"({y}), "r"({z}));"#)
        }
        23 => format!(r#"__asm__("addl %[src], %[dst]" : [dst] "+r"({x}) : [src] "rm"({}));"#, input(r)),
        _ => {
            let k = r.below(ARR_LEN as u64);
            format!(r#"__asm__ volatile("movl %1, (%0)" : : "r"(&ga32[{k}]), "r"({}) : "memory");"#, input(r))
        }
    }
}

/// Generate a program from a seed.
pub fn generate(seed: u64) -> String {
    program(seed, true)
}

/// The program of a seed without its inline `asm` statements (otherwise
/// the same program): for checks that compile without the GNU assembler,
/// which a Windows host does not have.
pub fn generate_without_asm(seed: u64) -> String {
    program(seed, false)
}

/// The program of a seed; with `asm` false, without its inline `asm`
/// statements (which are drawn from a stream of their own).
fn program(seed: u64, asm: bool) -> String {
    let mut rng = Rng::new(seed);
    // Thread-local storage (docs/COMPAT_AUDIT.md G10): in half the programs
    // some of the globals are `__thread` / `_Thread_local` — read, written,
    // addressed and walked by vectorizable loops like any other, through
    // the general-dynamic access. Drawn from a stream of their own, so a
    // seed's program is otherwise the one it was before.
    let mut tls_rng = Rng::new(seed ^ 0x5448_5245_4144_0010);
    let with_tls = tls_rng.chance(1, 2);
    // ga32, ga64, va8, va16, va32, va64, gs, gld, gacc.
    let tls_of: [&str; 9] = std::array::from_fn(|_| match (with_tls && tls_rng.chance(1, 2), tls_rng.chance(1, 2)) {
        (false, _) => "",
        (true, true) => "__thread ",
        (true, false) => "_Thread_local ",
    });
    // Inline `asm` (docs/COMPAT_AUDIT.md G11): in half the programs, now
    // and then a statement before another one, on a line of its own and
    // from a stream of its own, so without those lines the program is the
    // one the seed has without them.
    let mut asm_rng = Rng::new(seed ^ 0x4153_4D5F_4731_3100);
    let with_asm = asm && asm_rng.chance(1, 2);
    let mut out = String::new();
    let _ = writeln!(out, "/* frc-fuzz program, seed {seed} */");
    out.push_str("#include <stdio.h>\n\n");
    out.push_str("struct S { unsigned a : 3; int b : 5; unsigned int c; long d; };\n");
    let _ = write!(out, "{}unsigned int ga32[{ARR_LEN}] = {{", tls_of[0]);
    for i in 0..ARR_LEN {
        let _ = write!(out, "{}{}u", if i > 0 { ", " } else { "" }, rng.below(1 << 20));
    }
    out.push_str("};\n");
    let _ = write!(out, "{}unsigned long ga64[{ARR_LEN}] = {{", tls_of[1]);
    for i in 0..ARR_LEN {
        let _ = write!(out, "{}{}ul", if i > 0 { ", " } else { "" }, rng.next_u64());
    }
    out.push_str("};\n");
    let _ = write!(out, "{}unsigned char va8[{VEC_LEN}] = {{", tls_of[2]);
    for i in 0..VEC_LEN {
        let _ = write!(out, "{}{}u", if i > 0 { ", " } else { "" }, rng.below(256));
    }
    out.push_str("};\n");
    let _ = write!(out, "{}unsigned short va16[{VEC_LEN}] = {{", tls_of[3]);
    for i in 0..VEC_LEN {
        let _ = write!(out, "{}{}u", if i > 0 { ", " } else { "" }, rng.below(65536));
    }
    out.push_str("};\n");
    let _ = write!(out, "{}unsigned int va32[{VEC_LEN}] = {{", tls_of[4]);
    for i in 0..VEC_LEN {
        let _ = write!(out, "{}{}u", if i > 0 { ", " } else { "" }, rng.next_u64() as u32);
    }
    out.push_str("};\n");
    let _ = write!(out, "{}unsigned long va64[{VEC_LEN}] = {{", tls_of[5]);
    for i in 0..VEC_LEN {
        let _ = write!(out, "{}{}ul", if i > 0 { ", " } else { "" }, rng.next_u64());
    }
    out.push_str("};\n");
    let _ = writeln!(out, "{}struct S gs = {{ {}, {}, {}u, {} }};", tls_of[6], rng.below(8), rng.below(16) as i64 - 8, rng.below(100_000), rng.below(1 << 30));
    // `long double` constants and constant expressions (static data).
    let _ = writeln!(
        out,
        "{}long double gld[4] = {{ {}.{}L, (long double){}ul / 3, -{}.{}L * 4, 1.0L / {} + 0x1p-63L }};",
        tls_of[7],
        rng.below(1000),
        rng.below(1000),
        rng.next_u64(),
        rng.below(100),
        rng.below(10),
        1 + rng.below(9)
    );
    let _ = writeln!(out, "{}unsigned long gacc = 0;\n", tls_of[8]);
    let nfuncs = 2 + rng.below(4) as usize;
    for fi in 0..nfuncs {
        let mut c = Ctx {
            rng: &mut rng,
            out: String::new(),
            indent: 1,
            vars: Vec::new(),
            counters: Vec::new(),
            func_index: fi,
            next_id: 0,
            stmt_budget: 40,
            asm: if with_asm { Some(&mut asm_rng) } else { None },
            asm_id: 0,
        };
        c.vars.push(Var { name: "a".into(), ty: Ty::U32 });
        c.vars.push(Var { name: "b".into(), ty: Ty::U64 });
        c.vars.push(Var { name: "c".into(), ty: Ty::I32 });
        let mut decls = Vec::new();
        for (k, ty) in [Ty::U32, Ty::U64, Ty::U8, Ty::U16, Ty::I64, Ty::F64, Ty::U32, Ty::F80].iter().enumerate() {
            if c.rng.chance(3, 4) || k == 0 {
                let name = format!("l{k}");
                let init = match ty {
                    Ty::F64 => format!("{}.{}", c.rng.below(50), c.rng.below(100)),
                    Ty::F80 => format!("{}.{}L", c.rng.below(50), c.rng.below(100)),
                    _ => format!("{}", c.rng.below(1000)),
                };
                decls.push(format!("    {} {name} = {init};", ty.c()));
                c.vars.push(Var { name, ty: *ty });
            }
        }
        let nstmts = 3 + c.rng.below(8);
        for _ in 0..nstmts {
            c.stmt(3);
        }
        let ret = c.e64(3);
        let body = c.out;
        let _ = writeln!(out, "static unsigned long f{fi}(unsigned int a, unsigned long b, int c) {{");
        for d in decls {
            let _ = writeln!(out, "{d}");
        }
        out.push_str(&body);
        let _ = writeln!(out, "    return {ret};");
        out.push_str("}\n\n");
    }
    out.push_str("int main(void) {\n");
    out.push_str("    unsigned long h = 1469598103934665603ul;\n");
    for fi in 0..nfuncs {
        let _ = writeln!(out, "    gacc += f{fi}({}u, {}ul, {});", rng.below(1 << 16), rng.next_u64() >> 8, rng.below(2000) as i64 - 1000);
        let _ = writeln!(out, "    printf(\"f{fi} %lu\\n\", gacc);");
    }
    out.push_str("    for (int i = 0; i < 8; i++) h = (h ^ ga32[i]) * 1099511628211ul;\n");
    out.push_str("    for (int i = 0; i < 8; i++) h = (h ^ ga64[i]) * 1099511628211ul;\n");
    let _ = writeln!(out, "    for (int i = 0; i < {VEC_LEN}; i++) h = (h ^ va8[i] ^ ((unsigned long)va16[i] << 8) ^ va32[i] ^ va64[i]) * 1099511628211ul;");
    out.push_str("    h = (h ^ gs.a) * 31ul; h = (h ^ (unsigned long)(long)gs.b) * 31ul; h = (h ^ gs.c) * 31ul; h = (h ^ (unsigned long)gs.d) * 31ul;\n");
    // The `long double` statics, exactly (`%La`).
    out.push_str("    printf(\"gld %La %La %La %La\\n\", gld[0], gld[1], gld[2], gld[3]);\n");
    out.push_str("    printf(\"checksum %lu\\n\", h ^ gacc);\n");
    out.push_str("    return (int)(h & 63ul);\n");
    out.push_str("}\n");
    out
}

#[cfg(test)]
mod ld_tests {
    use super::*;

    /// Programs compute with `long double`: every one has constant
    /// expressions in static data, and most functions convert, compare or
    /// assign `long double` values.
    #[test]
    fn long_double_is_generated() {
        let (mut conv, mut cmp, mut var) = (0, 0, 0);
        for seed in 0..200u64 {
            let p = generate(seed);
            assert!(p.contains("long double gld[4] = {"), "seed {seed}");
            conv += usize::from(p.contains("1e18L"));
            cmp += usize::from(p.contains("!= 0.0L") || p.contains("L <") || p.contains("L) <"));
            var += usize::from(p.contains("    long double l7 = "));
        }
        eprintln!("of 200 programs: {conv} convert long double to an integer, {cmp} compare or divide, {var} have a long double local");
        assert!(conv >= 100 && cmp >= 60 && var >= 100, "{conv} {cmp} {var}");
    }

    /// The GNU expressions of G6 appear in the generated programs: `?:`,
    /// statement expressions and `typeof`.
    #[test]
    fn gnu_expressions_are_generated() {
        let (mut elvis, mut stmt, mut typeof_) = (0, 0, 0);
        for seed in 0..200u64 {
            let p = generate(seed);
            elvis += usize::from(p.contains(") ?: ("));
            stmt += usize::from(p.contains("({ unsigned"));
            typeof_ += usize::from(p.contains("(__typeof__("));
        }
        eprintln!("of 200 programs: {elvis} have `?:`, {stmt} a statement expression, {typeof_} a typeof cast");
        assert!(elvis >= 100 && stmt >= 100 && typeof_ >= 60, "{elvis} {stmt} {typeof_}");
    }

    /// Thread-local globals (G10) appear in the generated programs, in both
    /// spellings, and the rest of a seed's program does not depend on them.
    #[test]
    fn thread_locals_are_generated() {
        let (mut any, mut gnu, mut c11, mut arrays) = (0, 0, 0, 0);
        for seed in 0..200u64 {
            let p = generate(seed);
            any += usize::from(p.contains("__thread ") || p.contains("_Thread_local "));
            gnu += usize::from(p.contains("__thread "));
            c11 += usize::from(p.contains("_Thread_local "));
            arrays += usize::from(p.contains("__thread unsigned int va32[") || p.contains("_Thread_local unsigned int va32[") || p.contains("__thread unsigned char va8[") || p.contains("_Thread_local unsigned char va8["));
            let plain = p.replace("__thread ", "").replace("_Thread_local ", "");
            assert!(!plain.contains("thread"), "seed {seed}");
        }
        eprintln!("of 200 programs: {any} with thread-local globals ({gnu} __thread, {c11} _Thread_local), {arrays} with a thread-local vector array");
        assert!(any >= 80 && gnu >= 40 && c11 >= 40 && arrays >= 30, "{any} {gnu} {c11} {arrays}");
    }

    /// Inline `asm` (G11) appears in about half of the generated programs,
    /// in all its kinds, every statement on a line of its own: without
    /// those lines a program is the seed's program without `asm`.
    #[test]
    fn inline_asm_is_generated() {
        let (mut any, mut goto, mut flags, mut mem, mut saved, mut sse) = (0, 0, 0, 0, 0, 0);
        for seed in 0..200u64 {
            let p = generate(seed);
            let stripped: String = p.lines().filter(|l| !l.contains("__asm__")).map(|l| format!("{l}\n")).collect();
            assert_eq!(stripped, program(seed, false), "seed {seed}");
            assert!(!stripped.contains("asm"), "seed {seed}");
            any += usize::from(p.contains("__asm__"));
            goto += usize::from(p.contains("__asm__ goto("));
            flags += usize::from(p.contains("\"=@cc"));
            mem += usize::from(p.contains("\"+m\"(ga"));
            saved += usize::from(p.contains(": \"rbx\")") || p.contains(": \"r12\")") || p.contains(": \"r15\")"));
            sse += usize::from(p.contains("\"+x\"("));
        }
        eprintln!("of 200 programs: {any} with inline asm, {goto} asm goto, {flags} flag outputs, {mem} memory operands, {saved} callee-saved clobbers, {sse} SSE operands");
        assert!((70..=130).contains(&any) && goto >= 30 && flags >= 25 && mem >= 25 && saved >= 20 && sse >= 15, "{any} {goto} {flags} {mem} {saved} {sse}");
    }

    /// Atomic builtins (G9) appear in the generated programs.
    #[test]
    fn atomics_are_generated() {
        let (mut rmw, mut cas) = (0, 0);
        for seed in 0..200u64 {
            let p = generate(seed);
            rmw += usize::from(p.contains("__atomic_fetch_") || p.contains("_fetch(&at"));
            cas += usize::from(p.contains("__atomic_compare_exchange_n(") || p.contains("__sync_val_compare_and_swap("));
        }
        eprintln!("of 200 programs: {rmw} with atomic read-modify-writes, {cas} with compare-exchanges");
        assert!(rmw >= 80 && cas >= 40, "{rmw} {cas}");
    }

    /// `__int128` arithmetic (G8) appears in the generated programs.
    #[test]
    fn int128_is_generated() {
        let (mut any, mut div) = (0, 0);
        for seed in 0..200u64 {
            let p = generate(seed);
            any += usize::from(p.contains("__int128"));
            div += usize::from(p.contains("((unsigned __int128)(") && p.contains(") / ((") || p.contains(") % ((__int128)"));
        }
        eprintln!("of 200 programs: {any} use __int128, {div} divide one");
        assert!(any >= 100 && div >= 40, "{any} {div}");
    }

    /// Audit R3b: the carries written in C (`({ unsigned long csN = …`) and
    /// the 64-bit subtraction from 32-bit halves (`unsigned blN =
    /// (unsigned)bxN - …`) appear.
    #[test]
    fn carries_are_generated() {
        let (mut carry, mut borrow) = (0, 0);
        for seed in 0..200u64 {
            let p = generate(seed);
            carry += usize::from(p.contains("({ unsigned long cs"));
            borrow += usize::from(p.contains(" = (unsigned)bx"));
        }
        eprintln!("of 200 programs: {carry} with a carry in C, {borrow} with a 32-bit borrow");
        assert!(carry >= 20 && borrow >= 20, "{carry} {borrow}");
    }

    /// The GNU builtins of G7 appear in the generated programs: bit
    /// operations, byte swaps and overflow-checking arithmetic.
    #[test]
    fn gnu_builtins_are_generated() {
        let (mut bits, mut swaps, mut ovf, mut pred) = (0, 0, 0, 0);
        for seed in 0..200u64 {
            let p = generate(seed);
            bits += usize::from(p.contains("__builtin_clz") || p.contains("__builtin_ctz") || p.contains("__builtin_popcount"));
            swaps += usize::from(p.contains("__builtin_bswap"));
            ovf += usize::from(p.contains("_overflow("));
            pred += usize::from(p.contains("_overflow_p("));
        }
        eprintln!("of 200 programs: {bits} use bit operations, {swaps} byte swaps, {ovf} overflow builtins, {pred} predicates");
        assert!(bits >= 100 && swaps >= 60 && ovf >= 100 && pred >= 20, "{bits} {swaps} {ovf} {pred}");
    }
}

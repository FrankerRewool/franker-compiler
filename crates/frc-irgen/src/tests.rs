use frc_ast::Interner;
use frc_diagnostics::{Diagnostics, SourceMap};
use frc_ir::printer::print_module;
use frc_preprocessor::{preprocess_str, Options};

fn lower_src(src: &str) -> frc_ir::Module {
    let mut sm = SourceMap::new();
    let mut d = Diagnostics::new();
    let toks = preprocess_str(&mut sm, &mut d, &Options::new(), "t.c", src);
    let mut interner = Interner::new();
    let tu = frc_parser::parse_translation_unit(&toks, &sm, &mut d, &mut interner);
    let a = frc_sema::analyze(&tu, &mut interner, &mut d);
    assert!(!d.has_errors(), "errors: {:?}", d.iter().map(|x| &x.message).collect::<Vec<_>>());
    let (m, _) = crate::lower(&a, "t.c");
    let errs = frc_ir_verifier::verify_module(&m);
    assert!(errs.is_empty(), "verifier errors: {errs:#?}\n{}", print_module(&m));
    m
}

#[test]
fn return_constant() {
    let m = lower_src("int main(void) { return 42; }");
    let s = print_module(&m);
    assert!(s.contains("func export @main() -> i32 {"), "{s}");
    assert!(s.contains("iconst.i32 42"), "{s}");
    assert!(s.contains("ret v0"), "{s}");
}

#[test]
fn params_locals_and_arith() {
    let m = lower_src("int add(int a, int b) { int c = a + b; return c * 2; }");
    let s = print_module(&m);
    assert!(s.contains("bb0(v0: i32, v1: i32):"), "{s}");
    assert!(s.contains("ss0 = stack_slot size 4 align 4"), "{s}");
    assert!(s.contains("add.i32 "), "{s}");
    assert!(s.contains("mul.i32 "), "{s}");
    assert!(s.contains("stack_slot size 4 align 4 name \"a\""), "{s}");
}

#[test]
fn control_flow_verifies() {
    lower_src("int f(int n) { int s = 0; for (int i = 0; i < n; i++) { if (i % 2) continue; s += i; if (s > 100) break; } while (n--) s++; do { s--; } while (s > 0); return s; }");
    lower_src("int g(int x) { switch (x) { case 1: return 10; case 2: x++; case 3: return x; default: break; } return -1; }");
    lower_src("int h(int x) { int r = 0; if (x > 0 && x < 10 || x == 100) r = 1; r = x ? r + 1 : r - 1; return !r; }");
    lower_src("int k(void) { int i = 0; top: i++; if (i < 5) goto top; return i; }");
    lower_src("void v(void) { return; } int early(int x) { if (x) return 1; else return 2; }");
}

/// G10: thread-local objects are `thread_local` FIR globals (a static
/// local too); a string literal they point to and the ordinary objects
/// are not. An access is `global_addr` of the global.
#[test]
fn thread_local_globals() {
    let m = lower_src("__thread int t = 3; static _Thread_local long z; extern __thread int e; __thread const char *s = \"x\"; int plain;\nint f(void) { static __thread int n; n++; z += t; return t + e + n + *s + plain; }");
    let s = print_module(&m);
    assert!(s.contains("global export @t size 4 align 4 thread_local = [03 00 00 00]"), "{s}");
    assert!(s.contains("global local @z size 8 align 8 thread_local = zero"), "{s}");
    assert!(s.contains("global import @e size 4 align 4 thread_local"), "{s}");
    assert!(s.contains("global export @s size 8 align 8 thread_local = [00 00 00 00 00 00 00 00] reloc +0 -> @.str.0"), "{s}");
    assert!(s.contains("global local @.str.0 size 2 align 1 const = [78 00]"), "{s}");
    assert!(s.contains("global export @plain size 4 align 4 = zero"), "{s}");
    assert!(m.globals.iter().any(|g| g.name.starts_with("f.n.") && g.thread_local), "{s}");
    assert!(s.contains("global_addr.ptr @t") && s.contains("global_addr.ptr @e"), "{s}");
}

#[test]
fn pointers_structs_globals_strings() {
    let m = lower_src(
        "struct P { int x; char c; long l; }; struct P gp = {1, 'a', 3}; int arr[4] = {1, 2, 3, 4}; const char *s = \"hi\"; int *ip = &arr[1];\nint puts(const char *);\nint main(void) { struct P p = gp; struct P *q = &p; q->c = 'b'; p.l += 2; arr[2] = *ip + p.x; puts(s); char buf[8] = \"abc\"; return buf[1] + (int)(ip - arr) + sizeof(p); }",
    );
    let s = print_module(&m);
    assert!(s.contains("global local @.str.0 size 3 align 1 const = [68 69 00]"), "{s}");
    assert!(s.contains("global export @gp size 16 align 8 = [01 00 00 00 61 00 00 00 03 00 00 00 00 00 00 00]"), "{s}");
    assert!(s.contains("global export @ip size 8 align 8 = [00 00 00 00 00 00 00 00] reloc +0 -> @arr+4"), "{s}");
    assert!(s.contains("reloc +0 -> @.str.0"), "{s}");
    assert!(s.contains("memcpy"), "{s}");
    assert!(s.contains("call.i32 @puts("), "{s}");
    assert!(s.contains("func import @puts(ptr) -> i32;"), "{s}");
}

#[test]
fn conversions_verify() {
    lower_src("double d(float f, char c, unsigned u, long l, _Bool b) { return f + c + u + l + b; }");
    lower_src("int t(double d, float f) { char c = d; unsigned char uc = f; short s = d; unsigned long ul = d; _Bool b = d; return c + uc + s + ul + b; }");
    lower_src("long p(int *q, void *v) { long a = (long)q; int b = (int)(long)v; char *c = (char *)a; return a + b + (c == 0) + (q != v); }");
    lower_src("int inc(void) { _Bool b = 0; b++; b--; char c = 0; c++; ++c; c--; float f = 0; f++; int *p = 0; p++; p--; return b + c + (int)f; }");
    lower_src("unsigned long sh(unsigned long x, int n) { x <<= n; x >>= 2; return x >> n; }");
}

#[test]
fn static_locals_and_function_pointers() {
    let m = lower_src("int counter(void) { static int n; return ++n; } int (*fp)(void) = counter; int main(void) { int (*g)(void) = fp; return g() + fp() + counter(); }");
    let s = print_module(&m);
    assert!(s.contains("global local @counter.n.1 size 4 align 4 = zero"), "{s}");
    assert!(s.contains("call_indirect.i32 sig0"), "{s}");
    assert!(s.contains("reloc +0 -> @counter"), "{s}");
}

#[test]
fn printed_ir_round_trips_through_the_parser() {
    let m = lower_src(
        "struct P { int x; char c; long l; }; struct P gp = {1, 'a', 3}; int arr[4] = {1, 2, 3, 4}; const char *s = \"hi\"; int *ip = &arr[1];\nint puts(const char *);\nint f(int (*g)(void)) { return g(); }\nint main(void) { volatile int v = 1; struct P p = gp; p.l += v; switch (p.x) { case 1: arr[2] = *ip; break; default: puts(s); } return p.x && v ? 1 : 2; }",
    );
    let text = print_module(&m);
    let parsed = frc_ir::parser::parse_module(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(print_module(&parsed), text);
    assert!(frc_ir_verifier::verify_module(&parsed).is_empty());
    assert!(text.contains("store volatile"), "{text}");
    assert!(text.contains("load.i32 volatile"), "{text}");
}

/// G11: an `asm` statement is one `asm` instruction — a register output
/// through a stack slot, a memory operand by address, the `+` input after
/// the explicit ones, an immediate without a value, `asm goto` with an
/// `i32` result and a `switch` — with its source location; the text
/// round-trips through the FIR parser.
#[test]
fn inline_asm_lowering() {
    let m = lower_src(
        "int f(int a, int *p) {\n  int r;\n  __asm__ volatile(\"addl %2, %0\" : \"=r\"(r), \"+m\"(*p) : \"r\"(a), \"i\"(5) : \"cc\", \"rbx\", \"xmm1\", \"memory\");\n  __asm__ goto(\"jmp %l0\" :::: out);\n  __asm__(\"nop\");\n  return r;\nout:\n  return -1;\n}",
    );
    let s = print_module(&m);
    // (Sema takes the clobbered rbx out of the masks; gcc's x86 `asm`
    // always clobbers the flags, a basic one also memory.)
    assert!(s.contains("asm \"addl %2, %0\" [out gpr:0xffc7 4, out mem 4, in gpr:0xffc7 4, in imm:5 0 noarg, in tied:1 4 noarg] ("), "{s}");
    assert!(s.contains("clobber(gpr 0x0008, xmm 0x0002, memory, cc) labels 0"), "{s}");
    assert!(s.contains("= asm.i32 \"jmp %l0\" [] () clobber(gpr 0x0000, xmm 0x0000, cc) labels 1"), "{s}");
    assert!(s.contains("asm basic \"nop\" [] () clobber(gpr 0x0000, xmm 0x0000, memory, cc) labels 0"), "{s}");
    assert!(s.contains("switch "), "{s}");
    let f = &m.functions[0];
    let asms: Vec<_> = f.layout.iter().flat_map(|&b| f.block(b).insts.iter()).filter(|&&i| matches!(f.inst(i).kind, frc_ir::InstKind::Asm(_))).collect();
    assert_eq!(asms.len(), 3);
    let lines: Vec<u32> = asms.iter().map(|i| f.inst_locs[*i].start).collect();
    assert!(lines.windows(2).all(|w| w[0] < w[1]), "every asm has its own location: {lines:?}");
    let parsed = frc_ir::parser::parse_module(&s).unwrap_or_else(|e| panic!("{e}\n{s}"));
    assert_eq!(print_module(&parsed), s);
    assert!(frc_ir_verifier::verify_module(&parsed).is_empty());
}

/// G11: an operand printed with `%h` is allocated among the legacy
/// registers (rax–rdi; gcc refuses r8–r15 there), the clobbered ones out.
#[test]
fn asm_high_byte_operand_is_a_legacy_register() {
    let m = lower_src("int f(int x) { int r; __asm__(\"movzbl %h1, %0\" : \"=r\"(r) : \"r\"(x) : \"rax\", \"rcx\", \"rdx\", \"rsi\", \"rdi\"); return r; }");
    let s = print_module(&m);
    assert!(s.contains("[out gpr:0xff08 4, in gpr:0x0008 4]"), "{s}");
}

/// G11: operands that do not fit together (each alone does: sema's check)
/// are reported by irgen with gcc's message at the statement (the backends
/// use the same allocation).
#[test]
fn asm_operands_that_do_not_fit() {
    let ins: Vec<String> = (0..15).map(|k| format!("\"r\"(a + {k})")).collect();
    let src = format!("int f(int a) {{ __asm__(\"\" : : {}); return a; }}", ins.join(", "));
    let src = src.as_str();
    let mut sm = SourceMap::new();
    let mut d = Diagnostics::new();
    let toks = preprocess_str(&mut sm, &mut d, &Options::new(), "t.c", src);
    let mut interner = Interner::new();
    let tu = frc_parser::parse_translation_unit(&toks, &sm, &mut d, &mut interner);
    let a = frc_sema::analyze(&tu, &mut interner, &mut d);
    assert!(!d.has_errors());
    let (_, stats) = crate::lower(&a, "t.c");
    assert_eq!(stats.asm, 1);
    assert_eq!(stats.errors.len(), 1);
    assert_eq!(stats.errors[0].1, frc_ir::asm::IMPOSSIBLE);
    assert_eq!(stats.errors[0].0.start as usize, src.find("__asm__").unwrap());
}

/// G11: `asm` labels on declarations (glibc's `__REDIRECT`): a declaration
/// under another name is the function of that symbol, also when the
/// definition comes first or later; a renamed definition is emitted under
/// its label.
#[test]
fn asm_labels_name_the_symbol() {
    let m = lower_src(
        "int times7(int x) { return 7 * x; }\nextern int by_label(int) __asm__(\"times7\");\nint renamed(void) __asm__(\"impl\");\nint renamed(void) { return 3; }\nextern int again(void) __asm__(\"impl\");\nextern int g __asm__(\"real_g\");\nint r(void) { return by_label(3) + renamed() + again() + g; }",
    );
    let s = print_module(&m);
    let names: Vec<&str> = m.functions.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names.iter().filter(|n| **n == "times7").count(), 1, "{s}");
    assert_eq!(names.iter().filter(|n| **n == "impl").count(), 1, "{s}");
    assert!(!names.contains(&"by_label") && !names.contains(&"renamed") && !names.contains(&"again"), "{s}");
    assert!(s.contains("call.i32 @times7(") && s.contains("call.i32 @impl("), "{s}");
    assert!(s.contains("global import @real_g size 4 align 4"), "{s}");
}

#[test]
fn unreachable_code_is_removed() {
    let m = lower_src("int f(void) { return 1; return 2; }");
    let f = &m.functions[0];
    assert_eq!(f.layout.len(), 1);
}

#[test]
fn local_initializers() {
    let m = lower_src("struct P { int a; int b; }; int main(void) { int x[3] = {1, 2}; struct P p = {.b = 2}; struct P q = {1, 2}; int z[2] = {0}; return x[0] + p.b + q.a + z[1]; }");
    let s = print_module(&m);
    // x[3] = {1,2} partially covered → memset; q fully covered → no memset for q.
    assert!(s.matches("memset").count() >= 2, "{s}");
}

/// Signature line of function `name` in the printed module.
fn sig_of(printed: &str, name: &str) -> String {
    let needle = format!("@{name}(");
    printed.lines().find(|l| l.starts_with("func ") && l.contains(&needle)).unwrap_or_else(|| panic!("no function {name} in:\n{printed}")).to_string()
}

#[test]
fn aggregates_follow_the_sysv_classification() {
    let m = lower_src(
        "struct P { int x, y; }; struct W { long a, b; }; struct V { double x, y; }; struct F3 { float a, b, c; };
         struct M { double d; long n; }; struct Big { long v[3]; }; struct C3 { char c[3]; }; struct E { char c[13]; };
         struct P p1(struct P p) { return p; }
         struct W w1(struct W w) { return w; }
         struct V v1(struct V v) { return v; }
         struct F3 f3(struct F3 f) { return f; }
         struct M m1(struct M m) { return m; }
         struct Big b1(struct Big b) { return b; }
         struct C3 c3(struct C3 c) { return c; }
         struct E e1(int k, struct E e) { e.c[0] = (char)k; return e; }
         long ex(long a, long b, long c, long d, long e, struct W w, long last, struct P p) { return a + b + c + d + e + w.a + last + p.x; }
         double exf(double a, double b, double c, double d, double e, double f, double g, struct V v, struct M m) { return a + b + c + d + e + f + g + v.x + m.d; }",
    );
    let s = print_module(&m);
    assert_eq!(sig_of(&s, "p1"), "func export @p1(i64) -> i64 {");
    assert_eq!(sig_of(&s, "w1"), "func export @w1(i64, i64) -> i64, i64 {");
    assert_eq!(sig_of(&s, "v1"), "func export @v1(f64, f64) -> f64, f64 {");
    assert_eq!(sig_of(&s, "f3"), "func export @f3(f64, f32) -> f64, f32 {");
    assert_eq!(sig_of(&s, "m1"), "func export @m1(f64, i64) -> f64, i64 {");
    // MEMORY: byval argument, hidden return pointer (also returned).
    assert_eq!(sig_of(&s, "b1"), "func export @b1(ptr, ptr byval(24)) -> ptr {");
    assert_eq!(sig_of(&s, "c3"), "func export @c3(i64) -> i64 {");
    assert_eq!(sig_of(&s, "e1"), "func export @e1(i32, i64, i64) -> i64, i64 {");
    // `w` needs two integer registers but only one is left: it goes to
    // memory whole, and `last` / `p` still get registers.
    assert_eq!(sig_of(&s, "ex"), "func export @ex(i64, i64, i64, i64, i64, ptr byval(16), i64, ptr byval(8)) -> i64 {");
    // Same for SSE registers: `v` needs two but one is left, so it goes to
    // memory without consuming it; `m` (SSE + INTEGER) then still fits.
    assert_eq!(sig_of(&s, "exf"), "func export @exf(f64, f64, f64, f64, f64, f64, f64, ptr byval(16), f64, i64) -> f64 {");
}

#[test]
fn aggregate_calls_and_rvalues_verify() {
    let m = lower_src(
        "struct P { int x, y; }; struct Big { long v[9]; char tail[3]; }; struct M { long n; double d; };
         struct P mkp(int a); struct Big mkb(long k); struct M mkm(void); long use(struct Big b, struct P p, struct M m);
         int vf(int n, ...);
         long f(int c, struct Big (*fp)(long)) {
             struct Big b = c ? mkb(1) : fp(2);
             struct P p = mkp(3);
             b = (p.x++, mkb(p.y));
             vf(2, p, b, mkm());
             return use(b, mkp(mkp(4).y), mkm()) + mkb(5).v[8] + mkm().n + (long)mkm().d + fp(6).tail[2];
         }",
    );
    let s = print_module(&m);
    assert!(s.contains("result2.f64 "), "{s}");
    // An object whose size is not a multiple of 8 is padded before the
    // backend copies whole eightbytes of it.
    assert!(s.contains("byval(80)"), "{s}");
    // A by-value stack argument to a variadic function needs a call-site
    // signature carrying the attribute of the extra argument.
    assert!(s.contains("(i32, ...) -> i32") && s.contains("call_indirect.i32 sig"), "{s}");
}

/// A transparent union (docs/COMPAT_AUDIT.md §34) is passed as its first
/// member: a `short` one extended as a `short` parameter is (gcc as the
/// caller does not extend it, so an frcc callee must not rely on it:
/// `transparent_unions_between_frcc_and_gcc`), and one passed through
/// `...` is an extra value, not a fixed parameter of the call's signature.
#[test]
fn transparent_unions_are_passed_as_their_first_member() {
    let m = lower_src(
        "typedef union { short s; unsigned short u; } SH __attribute__((transparent_union));
         typedef union { int *pi; long *pl; } PA __attribute__((transparent_union));
         long fSH(SH x) { return x.s; }
         long call(long (*vf)(int, ...), int *p, short s) { PA u = { p }; return vf(1, u, 2) + fSH(s); }",
    );
    let s = print_module(&m);
    assert_eq!(sig_of(&s, "fSH"), "func export @fSH(i16 sext) -> i64 {");
    assert!(s.contains("(i32, ...) -> i64") && !s.contains("(i32, ptr, ...)"), "{s}");
}

#[test]
fn unprototyped_declarations_are_variadic() {
    let m = lower_src("int g(); int main(void) { return g(1, 2.0); }");
    let s = print_module(&m);
    assert!(s.contains("func import @g(...) -> i32;"), "{s}");
}

/// Regression: a prototype mentioning an aggregate that cannot be passed by
/// value (incomplete, or larger than a stack frame) panicked in irgen even
/// though the function was never called.
#[test]
fn uncallable_prototypes_do_not_panic() {
    let m = lower_src(
        "struct H { char a[2000000000]; char b[2000000000]; char c[2000000000]; }; struct I;
         void take(struct H x, int n); struct H give(void); void inc(struct I i); struct I ginc(void);
         struct E {}; struct E empty(struct E e, int k) { return e; }
         int main(void) { struct E e; empty(e, 1); return 0; }",
    );
    let s = print_module(&m);
    assert_eq!(sig_of(&s, "empty"), "func export @empty(i32) {");
}

/// `&&`, `||` and `!` in conditions become branches: no 0/1 value is
/// merged and tested again (no `zext` of an `i1`), and the tests are laid
/// out in evaluation order, before the code they guard; in a value context
/// the 0/1 result is still made.
#[test]
fn short_circuit_conditions_branch_directly_in_evaluation_order() {
    let m = lower_src(
        "int g(int);
         int f(int a, int b, int c) {
             while (a > 10 && (b > 20 || !(c > 30))) a = g(1);
             if (a > 40 && b > 50 && c > 60) return g(2);
             do a--; while (a > 70 || b > 80);
             return a > 90 ? g(3) : g(4);
         }
         int v(int a, int b) { return a > 1 && b > 2; }",
    );
    let s = print_module(&m);
    let f = &s[s.find("@f(").unwrap()..s.find("@v(").unwrap()];
    assert!(!f.contains("zext.i32"), "{f}");
    // Each constant of a test comes before the next one and before the call
    // it guards.
    let pos = |pat: &str| f.find(pat).unwrap_or_else(|| panic!("{pat} not found in {f}"));
    let order = ["iconst.i32 10", "iconst.i32 20", "iconst.i32 30", "iconst.i32 1\n", "iconst.i32 40", "iconst.i32 50", "iconst.i32 60", "iconst.i32 2\n", "iconst.i32 70", "iconst.i32 80", "iconst.i32 90"];
    for w in order.windows(2) {
        assert!(pos(w[0]) < pos(w[1]), "{} after {}:\n{f}", w[0], w[1]);
    }
    let v = &s[s.find("@v(").unwrap()..];
    assert!(v.contains("zext.i32"), "{v}");
}

/// G7 builtins lower to the FIR operations made for them: bit operations to
/// `clz`/`ctz`/`popcnt`/`bswap` on the operand's width, `alloca` and the frame
/// and return address to their instructions, `__builtin_trap` and
/// `__builtin_unreachable` to terminators; and the text form round-trips.
#[test]
fn builtins_lower_to_fir_operations() {
    let m = lower_src(
        "int a(unsigned x) { return __builtin_clz(x) + __builtin_ctz(x) + __builtin_popcount(x) + __builtin_parity(x); }
         int b(long long x) { return __builtin_clzll(x) + __builtin_ffsll(x) + __builtin_clrsbll(x); }
         unsigned short c(unsigned short x) { return __builtin_bswap16(x); }
         void *d(unsigned long n) { return __builtin_alloca(n); }
         void *e(void) { return (char *)__builtin_frame_address(0) + (long)__builtin_return_address(0); }
         void *e2(void) { return __builtin_return_address(1); }
         int g(int x) { if (x) __builtin_trap(); __builtin_unreachable(); }",
    );
    let s = print_module(&m);
    for needle in ["clz.i32 ", "ctz.i32 ", "popcnt.i32 ", "clz.i64 ", "ctz.i64 ", "bswap.i16 ", "alloca.ptr ", "frame_addr.ptr", "return_addr.ptr", "\n  trap\n", "\n  unreachable\n"] {
        assert!(s.contains(needle), "missing {needle:?}:\n{s}");
    }
    // `__builtin_return_address(1)`: one step up the chain of saved frame
    // pointers, then the word above that frame pointer.
    let e2 = &s[s.find("func export @e2").unwrap()..s.find("func export @g").unwrap()];
    assert_eq!(e2.matches("load.ptr ").count(), 2, "{e2}");
    assert!(e2.contains("+8"), "{e2}");
    let m3 = lower_src("void *up3(void) { return __builtin_frame_address(3); }");
    let s3 = print_module(&m3);
    assert_eq!(s3.matches("load.ptr ").count(), 3, "{s3}");
    assert_eq!(s3.matches("frame_addr.ptr").count(), 1, "{s3}");
    let parsed = frc_ir::parser::parse_module(&s).unwrap_or_else(|e| panic!("{e}\n{s}"));
    assert_eq!(print_module(&parsed), s);
}

/// The overflow builtins expand to straight-line integer code: no calls, no
/// branches; a 64-bit multiplication divides back to detect the overflow.
#[test]
fn overflow_builtins_expand_inline() {
    let m = lower_src(
        "int a(int x, int y, int *r) { return __builtin_add_overflow(x, y, r); }
         int b(unsigned long x, long y, unsigned *r) { return __builtin_mul_overflow(x, y, r); }
         int c(int x, int y) { return __builtin_sub_overflow_p(x, y, (short)0); }",
    );
    for name in ["a", "b", "c"] {
        let f = m.functions.iter().find(|f| f.name == name).expect("function");
        assert_eq!(f.layout.len(), 1, "{name}: straight-line code");
        assert!(f.layout.iter().flat_map(|&bl| f.block(bl).insts.iter()).all(|&i| !matches!(f.inst(i).kind, frc_ir::InstKind::Call { .. })), "{name}");
    }
    let s = print_module(&m);
    let b = &s[s.find("func export @b").unwrap()..];
    assert!(b.contains("udiv.i64"), "{b}");
    // Narrow operands need no division.
    let a = &s[s.find("func export @a").unwrap()..s.find("func export @b").unwrap()];
    assert!(!a.contains("div"), "{a}");
}
/// `__int128` (G8) has no FIR type: values are 16-byte temporaries handled
/// in two `i64` halves; division and the floating conversions call libgcc;
/// arguments and results follow the SysV classification INTEGER, INTEGER
/// (two registers; `ret` of two values), the 7th eightbyte goes in memory
/// (`byval(16, 16)`).
#[test]
fn int128_lowers_to_halves_and_libgcc_calls() {
    let m = lower_src(
        "__int128 add(__int128 a, __int128 b) { return a + b; }
         unsigned __int128 mul(unsigned __int128 a, unsigned __int128 b) { return a * b; }
         __int128 div(__int128 a, __int128 b) { return a / b + a % b; }
         unsigned __int128 udiv(unsigned __int128 a, unsigned __int128 b) { return a / b + a % b; }
         double tod(__int128 a) { return (double)a; }
         unsigned __int128 fromld(long double x) { return (unsigned __int128)x; }
         __int128 stack(long a, long b, long c, long d, long e, __int128 x) { return x; }
         int cmp(__int128 a, __int128 b) { return a < b; }
         long low(__int128 a) { return (long)a; }",
    );
    let s = print_module(&m);
    for name in ["__divti3", "__modti3", "__udivti3", "__umodti3", "__floattidf", "__fixunsxfti"] {
        assert!(s.contains(&format!("func import @{name}(")), "missing {name}:\n{s}");
    }
    assert!(s.contains("func export @add(i64, i64, i64, i64) -> i64, i64 {"), "{s}");
    assert!(s.contains("func import @__divti3(i64, i64, i64, i64) -> i64, i64;"), "{s}");
    assert!(s.contains("func import @__fixunsxfti(f80) -> i64, i64;"), "{s}");
    assert!(s.contains("func export @stack(i64, i64, i64, i64, i64, ptr byval(16, 16)) -> i64, i64 {"), "{s}");
    assert!(s.contains("func export @low(i64, i64) -> i64 {"), "{s}");
    // No 128-bit FIR type anywhere, and the module verifies (lower_src checks).
    assert!(!s.contains("i128"), "{s}");
}
/// G9: `_Atomic` objects are accessed with sequentially consistent atomic
/// instructions (an RMW for `+= -= &= |= ^=` and `++`/`--` on integers and
/// pointers, a compare-exchange loop otherwise); the GNU builtins lower to
/// the instruction of their order.
#[test]
fn atomics_lower_to_fir_atomic_instructions() {
    let m = lower_src(
        "_Atomic int a; _Atomic double d; int *_Atomic p; int arr[4];
         int f(void) { a = 1; int x = a; a += 2; a++; a *= 3; return x; }
         double g(void) { d += 1.5; return d; }
         int *h(void) { p += 2; return p++; }
         int b(int *q) { __atomic_store_n(q, 1, __ATOMIC_RELEASE); __atomic_thread_fence(__ATOMIC_SEQ_CST); __atomic_signal_fence(__ATOMIC_SEQ_CST);
                         return __atomic_fetch_nand(q, 3, __ATOMIC_RELAXED) + __sync_val_compare_and_swap(q, 1, 2) + __atomic_load_n(q, __ATOMIC_ACQUIRE); }",
    );
    let s = print_module(&m);
    let func = |name: &str| {
        let at = s.find(&format!("func export @{name}(")).unwrap();
        let end = s[at..].find("\n}\n").map_or(s.len(), |e| at + e);
        s[at..end].to_string()
    };
    let f = func("f");
    assert!(f.contains("atomic_store seq_cst") && f.contains("atomic_load.i32 seq_cst"), "{f}");
    assert!(f.contains("atomic_rmw.i32 add seq_cst"), "{f}");
    assert!(f.contains("atomic_cas.i32 seq_cst seq_cst"), "`*=` is a loop:\n{f}");
    let g = func("g");
    assert!(g.contains("atomic_cas.i64 seq_cst seq_cst") && g.contains("fadd.f64"), "{g}");
    let h = func("h");
    assert!(h.contains("atomic_rmw.i64 add seq_cst") && h.contains("iconst.i64 4"), "scaled by sizeof(int):\n{h}");
    let b = func("b");
    for needle in ["atomic_store release", "fence seq_cst", "compiler_fence seq_cst", "atomic_rmw.i32 nand relaxed", "atomic_cas.i32 seq_cst seq_cst", "atomic_load.i32 acquire"] {
        assert!(b.contains(needle), "missing {needle}:\n{b}");
    }
    let parsed = frc_ir::parser::parse_module(&s).unwrap_or_else(|e| panic!("{e}\n{s}"));
    assert_eq!(print_module(&parsed), s);
}
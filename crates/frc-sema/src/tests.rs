use crate::hir::{ExprKind, Initializer, StmtKind};
use crate::types::TypeKind;
use crate::{analyze, Analysis};
use frc_ast::Interner;
use frc_diagnostics::{Diagnostics, Severity, SourceMap};
use frc_preprocessor::{preprocess_str, Options};

fn run(src: &str) -> (Analysis, Vec<(Severity, String)>) {
    let mut sm = SourceMap::new();
    let mut d = Diagnostics::new();
    let toks = preprocess_str(&mut sm, &mut d, &Options::new(), "t.c", src);
    let mut interner = Interner::new();
    let tu = frc_parser::parse_translation_unit(&toks, &sm, &mut d, &mut interner);
    assert!(!d.has_errors(), "parse errors: {:?}", d.iter().map(|x| &x.message).collect::<Vec<_>>());
    let a = analyze(&tu, &mut interner, &mut d);
    let msgs = d.iter().map(|x| (x.severity, x.message.clone())).collect();
    (a, msgs)
}

/// The first error of preprocessing, parsing or analysis (the parser
/// reports some `E0900`s itself).
fn any_err(src: &str) -> String {
    let mut sm = SourceMap::new();
    let mut d = Diagnostics::new();
    let toks = preprocess_str(&mut sm, &mut d, &Options::new(), "t.c", src);
    let mut interner = Interner::new();
    let tu = frc_parser::parse_translation_unit(&toks, &sm, &mut d, &mut interner);
    if !d.has_errors() {
        analyze(&tu, &mut interner, &mut d);
    }
    let first = d.iter().find(|x| x.severity == Severity::Error).map(|x| x.message.clone());
    first.unwrap_or_else(|| panic!("expected an error for {src:?}"))
}

fn ok(src: &str) -> Analysis {
    let (a, msgs) = run(src);
    let errs: Vec<_> = msgs.iter().filter(|(s, _)| *s == Severity::Error).collect();
    assert!(errs.is_empty(), "unexpected errors: {errs:?}");
    a
}

fn ok_no_warnings(src: &str) -> Analysis {
    let (a, msgs) = run(src);
    assert!(msgs.is_empty(), "unexpected diagnostics: {msgs:?}");
    a
}

fn err(src: &str) -> String {
    let (_, msgs) = run(src);
    let errs: Vec<_> = msgs.iter().filter(|(s, _)| *s == Severity::Error).map(|(_, m)| m.clone()).collect();
    assert!(!errs.is_empty(), "expected an error for {src:?}; got {msgs:?}");
    errs[0].clone()
}

fn warn(src: &str) -> String {
    let (_, msgs) = run(src);
    assert!(!msgs.iter().any(|(s, _)| *s == Severity::Error), "unexpected errors: {msgs:?}");
    let w: Vec<_> = msgs.iter().filter(|(s, _)| *s == Severity::Warning).map(|(_, m)| m.clone()).collect();
    assert!(!w.is_empty(), "expected a warning for {src:?}");
    w[0].clone()
}

#[test]
fn hello_world_shape() {
    let a = ok_no_warnings("int printf(const char *fmt, ...);\nint main(void) { printf(\"hi %d\\n\", 42); return 0; }");
    assert_eq!(a.module.functions.len(), 2);
    assert!(a.module.functions[0].body.is_none());
    assert_eq!(a.module.functions[0].name, "printf");
    let main = &a.module.functions[1];
    assert_eq!(main.name, "main");
    assert_eq!(a.module.strings, vec![b"hi %d\n".to_vec()]);
    let StmtKind::Block(items) = &main.body.as_ref().unwrap().kind else { panic!() };
    let StmtKind::Expr(call) = &items[0].kind else { panic!("{items:?}") };
    // printf(...) returns int, discarded → Cast(ToVoid, Call)
    let ExprKind::Cast(crate::hir::CastKind::ToVoid, inner) = &call.kind else { panic!("{call:?}") };
    let ExprKind::Call { args, fn_ty, .. } = &inner.kind else { panic!() };
    assert!(fn_ty.variadic);
    assert_eq!(args.len(), 2);
    // "hi" decays to char*, converted to const char*: Cast(PtrToPtr, Decay(StringLit))
    assert!(matches!(&args[0].kind, ExprKind::Cast(crate::hir::CastKind::PtrToPtr, d) if matches!(d.kind, ExprKind::Decay(_))));
}

#[test]
fn locals_params_and_arithmetic() {
    let a = ok_no_warnings("int add(int a, int b) { int c = a + b; return c; }");
    let f = &a.module.functions[0];
    assert_eq!(f.params.len(), 2);
    assert_eq!(f.locals.len(), 3);
    let StmtKind::Block(items) = &f.body.as_ref().unwrap().kind else { panic!() };
    let StmtKind::LocalInit { init: Initializer::Scalar(e), .. } = &items[0].kind else { panic!("{:?}", items[0]) };
    assert!(matches!(e.kind, ExprKind::Binary { op: frc_ast::BinaryOp::Add, class: crate::hir::ArithClass::Signed, .. }));
}

#[test]
fn conversions() {
    let a = ok_no_warnings("long f(char c, unsigned u, float x) { return c + u + x; }");
    let f = &a.module.functions[0];
    let StmtKind::Block(items) = &f.body.as_ref().unwrap().kind else { panic!() };
    let StmtKind::Return(Some(e)) = &items[0].kind else { panic!() };
    // (c + u) is unsigned int, + x gives float, converted to long on return.
    assert!(matches!(e.kind, ExprKind::Cast(crate::hir::CastKind::FloatToInt, _)));
    assert_eq!(a.types.kind(e.type_id()), &TypeKind::Int(crate::types::IntKind::Long));
}

#[test]
fn pointers_and_arrays() {
    ok_no_warnings("int sum(int *p, int n) { int s = 0; for (int i = 0; i < n; i++) s += p[i]; return s; }\nint main(void) { int a[3] = {1, 2, 3}; return sum(a, 3) + *(a + 1) + (int)(&a[2] - a); }");
    ok_no_warnings("void f(void) { char buf[16]; char *p = buf; p += 2; p++; --p; *p = 'x'; buf[p - buf] = 0; }");
    assert!(err("void f(void) { int x; x[1] = 2; }").contains("not an array or pointer"));
    assert!(err("void f(void) { int *p; double *q; long d = p - q; }").contains("compatible types"));
    assert!(err("void f(struct S *p) { p++; }").contains("incomplete type"));
    assert!(err("void f(void) { void *p; *p = 1; }").contains("void"));
}

#[test]
fn structs() {
    let a = ok_no_warnings(
        "struct P { int x; char c; double d; };\nint main(void) { struct P p; struct P *q = &p; p.x = 1; q->c = 'a'; p.d = 2.5; struct P r = p; r = *q; return r.x + sizeof(struct P); }",
    );
    // The last record (the first is the builtin `struct __va_list_tag`).
    let rec = a.types.records.last().unwrap();
    assert_eq!(rec.size, 16);
    assert_eq!(rec.fields.as_ref().unwrap()[2].offset, 8);
    assert!(err("struct S { int a; int a; };").contains("duplicate member"));
    assert!(err("struct S { int a; }; struct S { int b; };").contains("redefinition"));
    assert!(err("void f(void) { struct S s; }").contains("incomplete type"));
    assert!(err("struct S { int a; }; void f(void) { struct S s; s.b = 1; }").contains("no member named 'b'"));
    assert!(err("struct S { int a; }; void f(struct S *p) { p.a = 1; }").contains("did you mean"));
    ok_no_warnings("struct S { int a : 3; unsigned b : 5; _Bool c : 1; int : 0; long d : 40; }; int f(struct S *s) { s->a = 1; s->b += 2; s->c++; return s->a + s->d; }");
    // Structs by value: parameters, returns, rvalue member access,
    // struct-valued conditional/comma/assignment expressions.
    ok_no_warnings("struct S { int a; }; struct S f(void);  int main(void) { f(); return f().a; }");
    ok_no_warnings("struct S { int a; long b[3]; }; struct S id(struct S s) { return s; } long g(struct S x, struct S y, int c) { struct S z = id(c ? x : y); z = id(z); return (c, z).b[1] + (x = y).a + id(x).b[2]; }");
    ok_no_warnings("union U { int i; double d; }; union U mk(double d) { union U u; u.d = d; return u; } double h(union U (*fp)(double)) { return fp(1.0).d; }");
    // A member of a struct rvalue is not an lvalue.
    assert!(err("struct S { int a; }; struct S f(void); void g(void) { f().a = 1; }").contains("not assignable"));
    assert!(err("struct S { int a; }; struct S f(void); int *g(void) { return &f().a; }").contains("address of an rvalue"));
    assert!(err("struct S { int a; }; struct S f(void); void g(void) { f().a++; }").contains("not assignable"));
    assert!(err("struct S { int a; }; struct S x, y; void g(int c) { (c ? x : y).a = 1; }").contains("not assignable"));
    // ... but a member of an lvalue still is.
    ok_no_warnings("struct S { int a; struct { int b; } in; }; void g(struct S *p, struct S s) { p->in.b = 1; s.in.b = 2; (*p).a = s.in.b; int *q = &s.in.b; *q = 3; }");
    // Aggregates beyond the stack-frame limit cannot travel by value (a
    // declaration alone is fine).
    let huge = "struct H { char a[2000000000]; char b[2000000000]; }; extern struct H h; void take(struct H x); struct H give(void);";
    ok_no_warnings(huge);
    assert!(err(&format!("{huge} void f(void) {{ take(h); }}")).contains("too large to pass or return by value"));
    assert!(err(&format!("{huge} void f(void) {{ give(); }}")).contains("too large to pass or return by value"));
    assert!(err(&format!("{huge} void f(struct H x) {{ }}")).contains("too large to pass or return by value"));
    assert!(err(&format!("{huge} struct H f(void) {{ return h; }}")).contains("too large to pass or return by value"));
    // Incomplete types cannot be passed, returned or defined as parameters.
    assert!(err("struct S; struct S f(void); void g(void) { f(); }").contains("incomplete return type"));
    assert!(err("struct S; void f(struct S s) { }").contains("incomplete type"));
    assert!(err("struct S { int a; }; struct T { int a; }; void f(struct S s); void g(struct T t) { f(t); }").contains("struct"));
    assert!(err("struct S { int a; }; struct T { int a; }; struct S f(struct T t) { return t; }").contains("struct"));
    ok_no_warnings("typedef struct Node { struct Node *next; int v; } Node; int len(Node *n) { int k = 0; while (n) { k++; n = n->next; } return k; }");
    ok_no_warnings("union U { int i; float f; }; int f(void) { union U u; u.f = 1.0f; return u.i; }");
}

#[test]
fn enums_and_typedefs() {
    ok_no_warnings("enum Color { RED, GREEN = 5, BLUE }; int f(void) { enum Color c = BLUE; return c + RED + GREEN; }");
    assert!(err("enum E { A, A };").contains("redefinition of 'A'"));
    ok_no_warnings("typedef int I; typedef I J; J f(J x) { return x; } typedef int I;");
    assert!(err("typedef int I; typedef long I;").contains("redefinition"));
    assert!(err("typedef int I; int f(void) { return I; }").contains("unexpected type name"));
}

#[test]
fn globals() {
    let a = ok_no_warnings("int x; int x = 5; extern int y; static int z = 3; int arr[] = {1, 2, 3}; const char *s = \"abc\"; int *px = &x; int f(void); int (*fp)(void) = f; int f(void) { return x + y + z; }");
    let g = &a.module.globals;
    assert_eq!(g.len(), 7);
    assert_eq!(g[0].name, "x");
    assert!(matches!(g[0].init, Some(Initializer::Scalar(_))));
    assert_eq!(g[1].name, "y");
    assert!(g[1].is_extern && g[1].init.is_none());
    assert_eq!(g[2].linkage, crate::hir::Linkage::Internal);
    assert_eq!(a.types.kind(g[3].ty.ty), &TypeKind::Array(crate::types::QualType::new(a.types.int), Some(3)));
    assert!(err("int x = 1; int x = 2;").contains("redefinition"));
    assert!(err("int x; long x;").contains("conflicting types"));
    assert!(err("static int x; int x;").contains("non-static declaration"));
    assert!(err("int f(void) { return 0; } int f(void) { return 1; }").contains("redefinition"));
    assert!(err("int f(int); int f(long);").contains("conflicting types"));
    assert!(err("int v = 1; int w = v;").contains("compile-time constant"));
    assert!(err("void f(void) { int x; int x; }").contains("redefinition"));
    let a = ok("int a[]; int a[4];");
    let int = a.types.int;
    assert_eq!(a.types.kind(a.module.globals[0].ty.ty), &TypeKind::Array(crate::types::QualType::new(int), Some(4)));
    assert!(warn("int a[];").contains("one element"));
}

#[test]
fn static_locals_hoisted() {
    let a = ok_no_warnings("int counter(void) { static int n = 0; return n++; }");
    assert_eq!(a.module.globals.len(), 1);
    assert_eq!(a.module.globals[0].name, "counter.n.1");
    assert_eq!(a.module.globals[0].linkage, crate::hir::Linkage::Internal);
    assert_eq!(a.module.functions[0].locals.len(), 0);
}

#[test]
fn control_flow_checks() {
    ok_no_warnings("int f(int x) { switch (x) { case 1: return 1; case 2: case 3: return 2; default: break; } return 0; }");
    assert!(err("int f(int x) { switch (x) { case 1: case 1: return 1; } return 0; }").contains("duplicate case"));
    assert!(err("int f(int x) { case 1: return 1; }").contains("not in switch"));
    assert!(err("int f(int x) { switch (x) { default: default: return 1; } }").contains("multiple default"));
    assert!(err("void f(void) { break; }").contains("not in loop or switch"));
    assert!(err("void f(int x) { switch (x) { case 1: continue; } }").contains("not in loop"));
    ok_no_warnings("void f(void) { int i = 0; again: i++; if (i < 3) goto again; }");
    assert!(err("void f(void) { goto nowhere; }").contains("undeclared label"));
    assert!(err("void f(void) { a: ; a: ; }").contains("redefinition of label"));
    assert!(err("int f(void) { return; }").contains("should return a value"));
    assert!(err("void f(void) { return 1; }").contains("should not return a value"));
    assert!(err("struct S { int a; }; void f(void) { struct S s; if (s) ; }").contains("scalar type"));
}

#[test]
fn calls() {
    assert!(err("int main(void) { return foo(1); }").contains("undeclared function"));
    assert!(err("int f(int a); int main(void) { return f(1, 2); }").contains("too many arguments"));
    assert!(err("int f(int a, int b); int main(void) { return f(1); }").contains("too few arguments"));
    assert!(err("int main(void) { int x = 1; return x(2); }").contains("not a function"));
    ok_no_warnings("int f(); int main(void) { return f(1, 2.0f, 'c'); }");
    ok_no_warnings("int printf(const char *, ...); int main(void) { float f = 1.5f; printf(\"%f %f\", 1.5, f); return 0; }");
    // Variadic definitions are supported (see `stdarg_builtins`).
    ok_no_warnings("int f(int n, ...) { return n; }");
    ok_no_warnings("int apply(int (*fn)(int), int v) { return fn(v) + (*fn)(v); } int inc(int x) { return x + 1; } int main(void) { return apply(inc, 1) + apply(&inc, 2); }");
}

#[test]
fn assignment_checks() {
    assert!(err("void f(void) { const int x = 1; x = 2; }").contains("const-qualified"));
    assert!(err("void f(void) { int a[2], b[2]; a = b; }").contains("array type is not assignable"));
    assert!(err("void f(void) { 1 = 2; }").contains("not assignable"));
    assert!(err("void f(void) { int x; &x; &(&x); }").contains("address of an rvalue"));
    assert!(err("struct S { int a; }; void f(void) { struct S s; s = 1; }").contains("incompatible types"));
    assert!(warn("void f(void) { int *p = 1; }").contains("integer to pointer"));
    assert!(warn("void f(void) { int *p; long x = p; }").contains("pointer to integer"));
    assert!(warn("void f(void) { int *p; double *q = p; }").contains("incompatible pointer types"));
    assert!(warn("void f(void) { const int *p; int *q = p; }").contains("discards qualifiers"));
    ok_no_warnings("void f(void) { int *p = 0; void *v = p; p = v; char *c = (char *)p; _Bool b = p; if (p == 0 && p != v) ; }");
}

/// `void *` and pointers to functions convert both ways without a warning,
/// as in gcc without `-Wpedantic` (gcc 15.2, measured; ISO C has no such
/// conversion). Qualifiers on `void` are not checked against a function;
/// a qualified function type may not be gained.
#[test]
fn void_pointer_and_function_pointer() {
    ok_no_warnings(
        "#define NULL ((void *)0)\n\
         void *v; const void *cv; volatile void *vv; void (*f)(void) = 0;\n\
         void (*h)(void) = (void *)0; int (*k)(int) = NULL; void (*h2)(void) = (void *)(1 - 1);\n\
         void (*h3)(void) = (const void *)0; void (*h4)(void) = (void *)(void *)0;\n\
         void take(void (*p)(void));\n\
         void *ret(void (*p)(void)) { return p; }\n\
         void (*ret2(void *q))(void) { return q; }\n\
         void g(int c) { f = v; v = f; f = cv; cv = f; vv = f; f = vv; take(v); take((void *)0); v = c ? v : f; c = (cv == f) + (f == cv); }\n\
         typedef void F(void); const F *cf; void q(void) { f = cf; }",
    );
    let w = warn("typedef void F(void); const F *cf; void (*f)(void); void q(void) { cf = f; }");
    assert!(w.contains("makes a qualified function pointer from an unqualified one"), "{w}");
    assert!(warn("void *v; void (*f)(void); int q(void) { return v < f; }").contains("comparison of distinct pointer types"));
    assert!(warn("int *p; void (*f)(void); void q(void) { f = p; }").contains("incompatible pointer types"));
}

#[test]
fn integer_literal_types() {
    let a = ok_no_warnings("unsigned long a = 4294967296; int b = 0xFFFFFFFF; long c = 2147483648; unsigned d = 10u;");
    let tys: Vec<_> = a.module.globals.iter().map(|g| {
        let Some(Initializer::Scalar(e)) = &g.init else { panic!() };
        // The initializer is converted to the global's type; look through casts.
        let mut e = e;
        while let ExprKind::Cast(_, inner) = &e.kind {
            e = inner;
        }
        a.types.kind(e.type_id()).clone()
    }).collect();
    use crate::types::IntKind::*;
    assert_eq!(tys, vec![TypeKind::Int(Long), TypeKind::Int(UInt), TypeKind::Int(Long), TypeKind::Int(UInt)]);
}

/// The bounds of every integer kind (`min_value` of the 64-bit kinds once
/// overflowed: a panic in debug builds, the right value only by wrapping).
#[test]
fn integer_kind_bounds() {
    use crate::types::IntKind::*;
    let b: Vec<(i128, u128)> = [Bool, Char, SChar, UChar, Short, UShort, Int, UInt, Long, ULong, LongLong, ULongLong, Int128, UInt128].iter().map(|k| (k.min_value(), k.max_value())).collect();
    let w = |(a, b): (i64, u64)| (i128::from(a), u128::from(b));
    let mut want: Vec<(i128, u128)> = [(0, 1), (-128, 127), (-128, 127), (0, 255), (-32768, 32767), (0, 65535), (i32::MIN.into(), i32::MAX as u64), (0, u32::MAX.into()), (i64::MIN, i64::MAX as u64), (0, u64::MAX), (i64::MIN, i64::MAX as u64), (0, u64::MAX)].into_iter().map(w).collect();
    want.extend([(i128::MIN, i128::MAX as u128), (0, u128::MAX)]);
    assert_eq!(b, want);
    // `__int128` (G8): 16 bytes, aligned to 16, rank above `long long`;
    // `wrap` keeps the 128-bit pattern.
    assert_eq!((Int128.size(), Int128.bits(), Int128.rank() > LongLong.rank(), Int128.to_unsigned()), (16, 128, true, UInt128));
    assert!(Int128.is_signed() && !UInt128.is_signed() && Int128.is_wide() && !LongLong.is_wide());
    assert_eq!((UInt128.wrap(-1), Int128.wrap(i128::MIN), LongLong.wrap(1i128 << 64)), (-1, i128::MIN, 0));
}

/// GNU spellings of keywords, `__alignof__` with an expression and
/// `__extension__` (docs/COMPAT_AUDIT.md §18), with their semantics.
#[test]
fn gnu_keyword_spellings() {
    ok_no_warnings(
        "__signed__ char a = -1; __signed b; _Static_assert((__signed__ char)200 < 0 && (__signed)-1 < 0, \"s\");
         __const__ int k = 1; __const int k2 = 2; __volatile__ int v; __volatile int v2;
         int *__restrict__ p; int *__restrict p2;
         static __inline__ int f(void) { return k + k2; } static __inline int g(void) { return f(); } int h(void) { return g() + v + v2; }",
    );
    assert!(err("void f(void) { __const__ int k = 1; k = 2; }").contains("const"));
    assert!(err("void f(void) { __const int k = 1; k = 2; }").contains("const"));
    ok_no_warnings(
        "struct D { char c; double d; } dd; char c; double arr[4];
         _Static_assert(__alignof__(double) == 8 && __alignof(long double) == 16 && __alignof__(struct D) == 8 && __alignof__(int[3]) == 4, \"t\");
         _Static_assert(__alignof__ c == 1 && __alignof__(dd.d) == 8 && __alignof__(arr) == 8 && _Alignof(dd) == 8 && __alignof__ dd.c == 1, \"e\");",
    );
    assert!(err("struct B { int x : 3; } b; unsigned long a = __alignof__(b.x);").contains("bit-field"));
    ok_no_warnings(
        "__extension__ typedef long long LL; struct S { __extension__ int a; __extension__ union { int b; float c; }; };
         int f(void) { __extension__ int x = __extension__ (3 + 4); __extension__ (void)x; return x + (int)sizeof(LL); }",
    );
}

/// Zero-length arrays (GNU): size 0, the element's alignment, anywhere in
/// a record; subtracting pointers to zero-sized objects is an error, as
/// with gcc (it compiled into a division by zero).
#[test]
fn zero_length_arrays() {
    ok_no_warnings(
        "struct Z1 { int n; char d[0]; }; struct Z2 { char c; int z[0]; }; struct Z3 { int a; char z[0]; int b; };
         struct Z4 { char d[0]; }; union Z5 { int a; char d[0]; }; struct Z6 { struct Z1 inner; long after; }; int g0[0];
         _Static_assert(sizeof(struct Z1) == 4 && sizeof(struct Z2) == 4 && _Alignof(struct Z2) == 4 && sizeof(struct Z3) == 8, \"a\");
         _Static_assert(sizeof(struct Z4) == 0 && sizeof(union Z5) == 4 && sizeof(struct Z6) == 16 && sizeof g0 == 0 && sizeof(int[0]) == 0 && sizeof(int[3][0]) == 0, \"b\");
         int f(struct Z1 *z) { return z->d[3]; } struct Z1 one = { 1 }; struct Z3 three = { 1, {}, 2 };
         int (*pz)[0]; int (*next(void))[0] { return pz + 1; }",
    );
    assert!(err("struct E {} *a, *b; long d(void) { return b - a; }").contains("empty aggregate"));
    assert!(err("int (*p)[0], (*q)[0]; long d(void) { return q - p; }").contains("empty aggregate"));
}

/// Enumerations have gcc 13's types (C23's rules in every mode; §18): the
/// enumerated type from the range of the values, the enumerators `int`
/// when all fit, else all of the enumerated type; values beyond 64 bits
/// (gcc: `__int128`) are E0900.
#[test]
fn enumerations_are_typed_as_gcc_types_them() {
    ok_no_warnings(
        "enum U { U1 = 1, U2 }; enum Big { BG = 1u << 31 }; enum Mix { MX1 = -1, MX2 = 0x80000000 };
         enum UL { UL1 = 0xFFFFFFFFFFFFFFFFul }; enum Neg { NG = -5 }; enum Body { BD1 = 0x80000000, BD2 = sizeof(BD1), BD3 = -1 };
         enum A1 { AA = 2147483647, AB }; enum A8 { IA = (char)5, IC = 3000000000L };
         _Static_assert(sizeof(enum U) == 4 && (enum U)-1 > 0 && U1 - 2 < 0, \"u\");
         _Static_assert(sizeof(enum Big) == 4 && sizeof(BG) == 4 && BG > 0, \"big\");
         _Static_assert(sizeof(enum Mix) == 8 && sizeof(MX1) == 8 && MX1 < 0 && MX2 == 2147483648, \"mix\");
         _Static_assert(sizeof(enum UL) == 8 && UL1 > 0, \"ul\");
         _Static_assert((enum Neg)-1 < 0 && sizeof(NG) == 4, \"neg\");
         _Static_assert(BD2 == 4 && sizeof(BD1) == 8, \"body\");
         _Static_assert(sizeof(enum A1) == 4 && AB == 2147483648u && AA - 2147483648u > 0, \"a1\");
         _Static_assert(sizeof(enum A8) == 4 && IA - 6 > 0, \"a8\");
         int f(enum U u) { switch (u) { case U1: return 1; case U2: return 2; } return 0; }",
    );
    assert!(err("enum E { A = -1, B = 0xFFFFFFFFFFFFFFFFul };").contains("more than 64 bits"));
    assert!(err("enum E { A = 0xFFFFFFFFFFFFFFFFul, B };").contains("more than 64 bits"));
    assert!(err("enum E { A }; enum E { B };").contains("redefinition"));
}

/// `packed`, `aligned`, `_Alignas`, `#pragma pack` lay records out as
/// gcc 13 does (docs/COMPAT_AUDIT.md §20; values measured with gcc).
/// `aligned` on a typedef: gcc's variant types (docs/COMPAT_AUDIT.md §35).
/// Every number is gcc 15.2's (x86-64), measured on the same declarations.
#[test]
fn aligned_typedef_variants() {
    ok_no_warnings(
        "typedef unsigned long size_t_aX __attribute((__aligned__(1)));
         typedef int i16a __attribute__((aligned(16))); typedef short s2 __attribute__((aligned(2)));
         typedef double d4 __attribute__((aligned(4))); typedef char c8 __attribute__((aligned(8)));
         struct S { int a, b; };
         typedef struct S S16 __attribute__((aligned(16))); typedef struct S S1 __attribute__((aligned(1)));
         _Static_assert(sizeof(size_t_aX) == 8 && _Alignof(size_t_aX) == 1 && sizeof(i16a) == 4 && _Alignof(i16a) == 16, \"a\");
         _Static_assert(sizeof(s2) == 2 && _Alignof(s2) == 2 && sizeof(d4) == 8 && _Alignof(d4) == 4 && sizeof(c8) == 1 && _Alignof(c8) == 8, \"b\");
         _Static_assert(sizeof(S16) == 8 && _Alignof(S16) == 16 && sizeof(S1) == 8 && _Alignof(S1) == 1, \"c\");
         struct A { char c; size_t_aX x; }; struct B { char c; i16a x; }; struct C { char c; S16 s; };
         struct D { char c; S1 s; }; struct E { char c; d4 d; }; struct F { char c; c8 x; char d; };
         union U { char c; size_t_aX x; };
         _Static_assert(sizeof(struct A) == 9 && _Alignof(struct A) == 1 && __builtin_offsetof(struct A, x) == 1, \"A\");
         _Static_assert(sizeof(struct B) == 32 && _Alignof(struct B) == 16 && __builtin_offsetof(struct B, x) == 16, \"B\");
         _Static_assert(sizeof(struct C) == 32 && _Alignof(struct C) == 16 && __builtin_offsetof(struct C, s) == 16, \"C\");
         _Static_assert(sizeof(struct D) == 9 && _Alignof(struct D) == 1 && __builtin_offsetof(struct D, s) == 1, \"D\");
         _Static_assert(sizeof(struct E) == 12 && _Alignof(struct E) == 4 && __builtin_offsetof(struct E, d) == 4, \"E\");
         _Static_assert(sizeof(struct F) == 16 && _Alignof(struct F) == 8 && __builtin_offsetof(struct F, x) == 8 && __builtin_offsetof(struct F, d) == 9, \"F\");
         _Static_assert(sizeof(union U) == 8 && _Alignof(union U) == 1, \"U\");
         _Static_assert(__builtin_types_compatible_p(size_t_aX, unsigned long) && __builtin_types_compatible_p(S16, struct S), \"compat\");
         _Static_assert(__builtin_types_compatible_p(size_t_aX *, unsigned long *), \"compat ptr\");
         _Static_assert(_Alignof(size_t_aX[2]) == 1 && sizeof(size_t_aX[3]) == 24, \"array\");
         typedef size_t_aX T2 __attribute__((aligned(8))); typedef size_t_aX T3; typedef size_t_aX const CX;
         _Static_assert(_Alignof(T2) == 8 && _Alignof(T3) == 1 && _Alignof(CX) == 1, \"chain\");
         typedef int A4[4] __attribute__((aligned(32))); typedef int *P __attribute__((aligned(1)));
         struct W { char c; P p; A4 a; };
         _Static_assert(sizeof(A4) == 16 && _Alignof(A4) == 32 && _Alignof(P) == 1, \"W1\");
         _Static_assert(__builtin_offsetof(struct W, p) == 1 && __builtin_offsetof(struct W, a) == 32 && sizeof(struct W) == 64, \"W2\");
         typedef struct { int a; } T1 __attribute__((aligned(16))); typedef struct X3 { int a; } TX3 __attribute__((aligned(16)));
         typedef struct { int a; char c; } T4 __attribute__((aligned(2))); typedef union { int a; } T5 __attribute__((aligned(16)));
         _Static_assert(sizeof(T1) == 4 && _Alignof(T1) == 16 && sizeof(TX3) == 4 && _Alignof(TX3) == 16, \"T1\");
         _Static_assert(sizeof(struct X3) == 4 && _Alignof(struct X3) == 4 && sizeof(T4) == 8 && _Alignof(T4) == 2, \"T4\");
         _Static_assert(sizeof(T5) == 4 && _Alignof(T5) == 16, \"T5\");
         typedef unsigned long R1; typedef unsigned long R1 __attribute__((aligned(1)));
         typedef unsigned long R2 __attribute__((aligned(1))); typedef unsigned long R2;
         _Static_assert(_Alignof(R1) == 8 && _Alignof(R2) == 1, \"redefinition keeps the first\");
         typedef struct { int a, b; } T8 __attribute__((aligned(4))); T8 ok8[2];
         typedef struct { } EM __attribute__((aligned(8))); EM e0[2];
         unsigned long *f1(size_t_aX *p) { return p; } size_t_aX *f2(unsigned long *p) { return p; }
         extern unsigned long ext; extern size_t_aX ext;
         void (*fp)(size_t_aX); void h(unsigned long); void h2(void) { fp = h; }
         i16a gi; size_t_aX gx;
         _Static_assert(__alignof__(gi) == 16 && __alignof__(gx) == 1, \"globals\");
         extern int rm; extern i16a rm; int rm; extern size_t_aX rv; extern unsigned long rv;
         static int rs; static i16a rs; extern A4 ra; extern int ra[4];
         _Static_assert(__alignof__(rm) == 16 && __alignof__(rv) == 8 && __alignof__(rs) == 16 && __alignof__(ext) == 8 && __alignof__(ra) == 32, \"redeclarations: the largest\");
         extern int rb[4]; extern A4 rb; extern A4 rc; extern int rc[]; extern int rd[]; extern A4 rd;
         _Static_assert(__alignof__(__typeof__(ra)) == 32 && __alignof__(__typeof__(rb)) == 4 && __alignof__(__typeof__(rm)) == 4
                        && __alignof__(__typeof__(rc)) == 32 && __alignof__(__typeof__(rd)) == 32 && sizeof(rd) == 16, \"the composite type: gcc's\");
         struct O { struct S s; int k; }; struct O16 { S16 s; int k; };
         int g(int c) {
             size_t_aX x = 3; unsigned long y = x; size_t_aX *px = &x;
             S16 s16 = { 1, 2 }; struct S s = s16; S16 t = s; s = t; t = s;
             struct O o = { s16, 4 }; struct O16 o16 = { s, 5 }; struct O o2 = { .s = t };
             struct S r = c ? s16 : s; S16 r2 = c ? s : t;
             return (int)(y + *px) + s.a + t.b + (int)__alignof__(x) + (int)__alignof__(s16) + o.s.a + o16.s.b + o2.k + r.a + r2.b;
         }",
    );
    // A variant typedef keeps the typedef's qualifiers.
    assert!(err("typedef const int CI __attribute__((aligned(8))); CI ci = 1; void set(void) { ci = 2; }").contains("const-qualified"));
    // Arrays: gcc's two errors, whatever declares them (an object, a
    // typedef, a type name, a parameter).
    assert!(err("typedef char c8 __attribute__((aligned(8))); c8 a[2];").contains("alignment of array elements is greater than element size"));
    assert!(err("typedef char c8 __attribute__((aligned(8))); typedef c8 A3[3];").contains("alignment of array elements is greater than element size"));
    assert!(err("typedef char c8 __attribute__((aligned(8))); int f(void) { return sizeof(c8[3]); }").contains("alignment of array elements is greater than element size"));
    assert!(err("typedef char c8 __attribute__((aligned(8))); void h(c8 p[]);").contains("alignment of array elements is greater than element size"));
    assert!(err("typedef struct { int a, b, c; } T12 __attribute__((aligned(8))); T12 arr12[2];").contains("size of array element is not a multiple of its alignment"));
    // A typedef of `void` or of a function type: still E0900 (gcc accepts
    // it; nothing needs it).
    assert!(err("typedef void V __attribute__((aligned(8)));").contains("'aligned' on a typedef of 'void' or of a function type"));
}

#[test]
fn layout_attributes_as_gcc() {
    ok_no_warnings(
        "struct __attribute__((packed)) P1 { char c; int i; }; struct P2 { char c; int i; } __attribute__((packed));
         struct P3 { char c; int i __attribute__((packed)); short s; }; struct __attribute__((packed, aligned(4))) P4 { char c; int i; };
         struct A1 { char c; } __attribute__((aligned(16))); struct A2 { char c; int i __attribute__((aligned(8))); };
         struct A3 { char c; int i __attribute__((aligned(2))); }; struct A4 { char c; int i __attribute__((packed, aligned(2))); };
         struct A7 { char c; } __attribute__((aligned)); struct Q4 { char c; int x; } __attribute__((aligned(2)));
         union __attribute__((packed)) U1 { char c; int i; }; struct N1 { char c; struct P1 p; };
         struct X2 { char c; _Alignas(8) int i; }; struct X3 { char c; _Alignas(double) char d; };
         struct __attribute__((packed)) Q3 { char c; int : 0; char d; }; struct __attribute__((packed)) Q5 { char c; long l : 60; };
         _Static_assert(sizeof(struct P1) == 5 && _Alignof(struct P1) == 1 && sizeof(struct P2) == 5 && sizeof(struct P3) == 8 && _Alignof(struct P3) == 2, \"p\");
         _Static_assert(sizeof(struct P4) == 8 && _Alignof(struct P4) == 4 && sizeof(struct A1) == 16 && _Alignof(struct A1) == 16, \"q\");
         _Static_assert(sizeof(struct A2) == 16 && sizeof(struct A3) == 8 && sizeof(struct A4) == 6 && _Alignof(struct A4) == 2, \"r\");
         _Static_assert(sizeof(struct A7) == 16 && sizeof(struct Q4) == 8 && _Alignof(struct Q4) == 4 && sizeof(union U1) == 4 && _Alignof(union U1) == 1, \"s\");
         _Static_assert(sizeof(struct N1) == 6 && sizeof(struct X2) == 16 && sizeof(struct X3) == 16 && sizeof(struct Q3) == 5 && sizeof(struct Q5) == 9, \"t\");
         #pragma pack(push, 2)
         struct PP1 { char c; int i; double d; }; struct R1 { char c; int a : 3; int b : 30; char d; };
         #pragma pack(pop)
         #pragma pack(4)
         struct PP4 { char c; double d; struct A1 a; };
         #pragma pack()
         struct PP3 { char c; long l; };
         _Static_assert(sizeof(struct PP1) == 14 && _Alignof(struct PP1) == 2 && sizeof(struct R1) == 8 && sizeof(struct PP4) == 28 && _Alignof(struct PP4) == 4 && sizeof(struct PP3) == 16, \"u\");
         int gv __attribute__((aligned(32))); _Alignas(64) char gbuf[3];
         _Static_assert(__alignof__(gv) == 32 && __alignof__(gbuf) == 64 && _Alignof(int) == 4, \"v\");
         typedef struct { void *p[13]; } Buf __attribute__((__aligned__)); typedef unsigned long U64 __attribute__((aligned(8)));
         _Static_assert(sizeof(Buf) == 104 && _Alignof(Buf) == 16 && sizeof(U64) == 8, \"w\");
         void f(void) __attribute__((noreturn, cold)); int g(const char *, ...) __attribute__((format(printf, 1, 2), nonnull(1)));
         int h(int x __attribute__((unused))) { int y __attribute__((aligned(32))) = x; _Alignas(64) char b[3]; return y + b[0] + (int)__alignof__(y); }",
    );
    // A bit-field no window of the record holds; attributes frcc does not
    // implement; constraints of `aligned`/`_Alignas`.
    assert!(err("struct __attribute__((packed)) B1 { char c; int a : 3; int b : 30; char d; };").contains("packed record"));
    // (`weak` and `section` are implemented since G4, §22.)
    assert!(err("int f(void) __attribute__((returns_twice));").contains("attribute 'returns_twice' on a function"));
    assert!(err("int x __attribute__((tls_model(\"local-exec\")));").contains("attribute 'tls_model' on a variable"));
    // (`mode` is implemented since G12: `mode_attribute`.)
    assert!(err("enum __attribute__((packed)) E { A };").contains("on an enumeration"));
    assert!(err("void f(void) __attribute__((aligned(16)));").contains("attribute 'aligned' on a function"));
    assert!(err("int x __attribute__((aligned(3)));").contains("power of 2"));
    assert!(err("_Alignas(2) int x;").contains("less than minimum"));
    assert!(err("struct S { int a : 3 __attribute__((aligned(8))); };").contains("bit-field"));
    // `aligned` on a typedef makes a variant type (§35; was E0900 before):
    // `aligned_typedef_variants`.
    ok_no_warnings("typedef int T16 __attribute__((aligned(16))); _Static_assert(sizeof(T16) == 4 && _Alignof(T16) == 16, \"\");");
    assert!(err("typedef struct { char c; int i; } TA __attribute__((aligned(16))); TA arr[2];").contains("alignment of array elements"));
    assert!(err("struct A8 { long a; } __attribute__((aligned(32))); long f(struct A8 a) { return a.a; }").contains("aligned to more than 16 bytes"));
    assert!(err("typedef _Alignas(8) int T;").contains("_Alignas cannot be applied"));
    assert!(err("void f(_Alignas(8) int x);").contains("_Alignas cannot be applied"));
    // gcc: a warning, no effect.
    assert!(warn("int x __attribute__((packed));").contains("'packed' attribute ignored"));
    assert!(warn("typedef struct { char c; int i; } T4 __attribute__((packed)); _Static_assert(sizeof(T4) == 8, \"\");").contains("'packed' attribute ignored"));
    // An over-aligned struct may still be returned (in memory).
    ok_no_warnings("struct A8 { long a; } __attribute__((aligned(32))); struct A8 g(long a) { struct A8 x = { a }; return x; } _Static_assert(sizeof(struct A8) == 32, \"\");");
}

/// GNU attributes are read wherever gcc accepts them; where frcc gives
/// none a meaning (enumerators, statements, labels, pointer declarators)
/// hints pass and anything else is `E0900`.
#[test]
fn attribute_positions() {
    ok("enum E { A __attribute__((deprecated)) = 1, B } __attribute__((unused));
        int f(int x) { switch (x) { case 1: x++; __attribute__((fallthrough)); case 2: break; }
          l: __attribute__((unused)); int * __attribute__((nonnull)) const p = &x; __attribute__((unused)) int z = 0;
          int __attribute__((unused)) w = 1, __attribute__((unused)) v = 2; return x + *p + z + w + v + (int)sizeof(int __attribute__((unused))); }
        struct S { int a, __attribute__((unused)) b; int c : 3 __attribute__((unused)); };");
    assert!(any_err("int f(void) { __attribute__((weak)); return 0; }").contains("on a statement"));
    assert!(any_err("int * __attribute__((aligned(8))) p;").contains("pointer declarator"));
    assert!(any_err("enum E { A __attribute__((section(\"x\"))) };").contains("an enumerator"));
    assert!(any_err("struct S { char c; \n#pragma pack(1)\n int i; };").contains("inside a struct"));
    assert!(any_err("#pragma pack(push, id, 2)\nint x;").contains("identifier"));
    assert!(warn("#pragma pack(3)\nstruct S { char c; int i; }; _Static_assert(sizeof(struct S) == 8, \"\");").contains("power of two"));
    assert!(warn("#pragma pack(pop)\nint x;").contains("without matching"));
}

/// Symbol attributes (docs/COMPAT_AUDIT.md §22): merged over the
/// declarations, `#pragma weak` and `#pragma GCC visibility`, and gcc's
/// checks.
#[test]
fn symbol_attributes() {
    use crate::hir::Visibility;
    let a = ok_no_warnings(
        "int wfun(void) __attribute__((weak)); int wfun(void) { return 1; }
         int target(void) { return 2; } int al(void) __attribute__((alias(\"target\"))); int wal(void) __attribute__((weak, alias(\"target\")));
         int tv = 3; extern int av __attribute__((alias(\"tv\")));
         int hid __attribute__((visibility(\"hidden\"))) = 4; int sec __attribute__((section(\".my\"))) = 5;
         static int kept __attribute__((used)) = 6; static void c(void) __attribute__((constructor(101))); static void c(void) {}
         void d(void) __attribute__((destructor)); void d(void) {}
         #pragma weak pw
         int pw = 7;
         #pragma weak pwa = target
         #pragma GCC visibility push(protected)
         int pv = 8; extern int pvx;
         #pragma GCC visibility pop
         int after = 9; int f(void) { static int s __attribute__((section(\".mys\"), used)) = 1; return s + pvx; }",
    );
    let m = &a.module;
    let f = |n: &str| m.functions.iter().find(|f| f.name == n).unwrap();
    let g = |n: &str| m.globals.iter().find(|g| g.name == n).unwrap();
    assert!(f("wfun").sym.weak && f("al").sym.alias.as_deref() == Some("target") && f("wal").sym.weak);
    assert!(g("av").sym.alias.as_deref() == Some("tv") && g("av").is_extern && g("av").init.is_none());
    assert_eq!((g("hid").sym.visibility, g("sec").sym.section.as_deref()), (Some(Visibility::Hidden), Some(".my")));
    assert!(g("kept").sym.used && f("c").sym.ctor == Some(101) && f("d").sym.dtor == Some(65535));
    assert!(g("pw").sym.weak && m.weak_aliases == [("pwa".to_string(), "target".to_string())]);
    assert_eq!((g("pv").sym.visibility, g("pvx").sym.visibility, g("after").sym.visibility), (Some(Visibility::Protected), Some(Visibility::Protected), None));
    assert!(m.globals.iter().any(|g| g.name.starts_with("f.s.") && g.sym.used && g.sym.section.as_deref() == Some(".mys")));
    // gcc's checks.
    assert!(err("static int s __attribute__((weak));").contains("external linkage"));
    assert!(err("int t(void) { return 0; } int a(void) __attribute__((alias(\"nope\")));").contains("aliased to undefined symbol 'nope'"));
    assert!(err("int v = 1; int a(void) __attribute__((alias(\"v\")));").contains("alias between function and variable"));
    assert!(err("int t = 1; int a __attribute__((alias(\"t\"))) = 2;").contains("defined both normally and as 'alias'"));
    assert!(err("int t(void) { return 0; } int a(void) __attribute__((alias(\"t\"))); int a(void) { return 1; }").contains("defined both normally and as 'alias'"));
    assert!(err("int x __attribute__((visibility(\"secret\")));").contains("must be one of"));
    assert!(err("void f(void) { int x __attribute__((section(\".s\"))) = 1; (void)x; }").contains("local variable"));
    assert!(err("void c(void) __attribute__((constructor(70000)));").contains("from 0 to 65535"));
    assert!(err("int x __attribute__((section(1)));").contains("one string argument"));
    assert!(err("#pragma weak a = nowhere\nint x;").contains("aliased to undefined symbol"));
    assert!(err("int x __attribute__((constructor));").contains("attribute 'constructor' on a variable"));
}

#[test]
fn sizeof_and_constants() {
    ok_no_warnings("_Static_assert(sizeof(int) == 4, \"int\"); _Static_assert(sizeof(long) == 8, \"long\"); _Static_assert(sizeof(char[3][5]) == 15, \"arr\"); _Static_assert(sizeof(void *) == 8, \"ptr\");");
    ok_no_warnings("struct S { char c; int i; }; _Static_assert(sizeof(struct S) == 8, \"s\"); _Static_assert(_Alignof(struct S) == 4, \"a\");");
    assert!(err("_Static_assert(1 + 1 == 3, \"math\");").contains("math"));
    ok_no_warnings("void f(void) { int a[3]; int b = sizeof(a[0] = 1); (void)b; }");
    ok_no_warnings("int a[sizeof(int) * 2]; _Static_assert(sizeof(a) == 32, \"\");");
    assert!(err("void f(int n) { int a[n]; }").contains("variable length arrays"));
    // A zero-length array is GNU C, as gcc accepts it (`zero_length_arrays`).
    ok_no_warnings("int a[0]; _Static_assert(sizeof a == 0, \"\");");
    assert!(err("int a[-1];").contains("negative"));
    ok_no_warnings("enum { N = 4 }; int a[N + 1]; _Static_assert(sizeof(a) == 20, \"\");");
    ok_no_warnings("_Static_assert((1 ? 2 : 3) == 2 && (0 || 5) == 1 && (-1 < 0) && (1u << 31) == 2147483648u && (char)300 == 44 && !0, \"\");");
}

#[test]
fn initializers() {
    let a = ok_no_warnings("struct P { int x, y; }; struct Q { struct P p; int z[3]; };\nstruct Q q = { {1, 2}, {3, 4, 5} };\nstruct Q r = { 1, 2, 3, 4, 5 };\nstruct Q s = { .z = {[2] = 9}, .p.y = 7 };\nint m[2][3] = { {1}, 4, 5, 6 };\nchar str[8] = \"abc\"; char str2[] = \"hello\"; char str3[] = {\"ab\"};\nint zero[4] = {0};");
    let g = &a.module.globals;
    fn strip_spans(s: &str) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(i) = rest.find("span: Span") {
            out.push_str(&rest[..i]);
            let after = &rest[i..];
            let end = after.find('}').map_or(after.len(), |e| e + 1);
            rest = &after[end..];
        }
        out.push_str(rest);
        out
    }
    let dump = |i: &Initializer| strip_spans(&format!("{i:?}"));
    let q = dump(g[0].init.as_ref().unwrap());
    let r = dump(g[1].init.as_ref().unwrap());
    // Braced and brace-elided forms produce the same layout.
    assert_eq!(q.replace(' ', ""), r.replace(' ', ""));
    let Some(Initializer::Fields(sf)) = &g[2].init else { panic!() };
    assert_eq!(sf.len(), 2);
    assert_eq!(sf[0].offset, 8); // .z at offset 8
    assert_eq!(sf[1].offset, 0); // .p
    let Some(Initializer::Fields(mf)) = &g[3].init else { panic!() };
    assert_eq!(mf.len(), 2);
    assert_eq!(mf[1].offset, 12);
    assert!(matches!(&g[4].init, Some(Initializer::Bytes(b)) if b == b"abc\0\0\0\0\0"));
    assert!(matches!(&g[5].init, Some(Initializer::Bytes(b)) if b == b"hello\0"));
    assert_eq!(a.types.size_of(g[5].ty.ty), Some(6));
    assert!(matches!(&g[6].init, Some(Initializer::Bytes(b)) if b == b"ab\0"));
    assert!(err("char s[2] = \"abc\";").contains("too long"));
    assert!(warn("int a[2] = {1, 2, 3};").contains("excess elements"));
    assert!(err("struct P { int x; }; struct P p = { .y = 1 };").contains("does not refer to any field"));
    assert!(err("int a[3] = {[5] = 1};").contains("exceeds array bounds"));
    assert!(warn("int x = {1, 2};").contains("excess elements"));
    ok_no_warnings("void f(void) { int x = {1}; int a[2] = {}; struct P { int x; } p = {}; }");
}

#[test]
fn local_struct_copy_init() {
    ok_no_warnings("struct P { int x; }; void f(void) { struct P a = {1}; struct P b = a; struct P c[2] = {a, b}; }");
}

/// G10: thread-local objects. Which objects are thread-local, and gcc's
/// rules (and wording) for the declarations that are not allowed.
#[test]
fn thread_local_rules() {
    let a = ok_no_warnings(
        "__thread int a; static _Thread_local int b = 2; extern __thread int c; _Thread_local int d[4] = {1, 2};\n\
         int g;\n\
         int f(void) { static __thread int s = 7; extern __thread int c; return a + b + c + s + d[1] + g; }\n\
         int *pa(void) { static __thread int *p; int *q = &a; p = q; return p; }\n\
         __thread __auto_type au = 5;",
    );
    let tl = |n: &str| a.module.globals.iter().find(|g| g.name == n).unwrap_or_else(|| panic!("no global {n}")).thread_local;
    assert!(tl("a") && tl("b") && tl("c") && tl("d") && tl("au"));
    assert!(!tl("g"));
    let local = |prefix: &str| a.module.globals.iter().find(|g| g.name.starts_with(prefix)).unwrap_or_else(|| panic!("no static local {prefix}")).thread_local;
    assert!(local("f.s.") && local("pa.p."));
    // Redeclarations must agree (C11 6.7.1p3), a block-scope `extern` too.
    assert_eq!(err("__thread int x; extern int x;"), "non-thread-local declaration of 'x' follows thread-local declaration");
    assert_eq!(err("int x; extern __thread int x;"), "thread-local declaration of 'x' follows non-thread-local declaration");
    assert_eq!(err("__thread int x; void f(void) { extern int x; }"), "non-thread-local declaration of 'x' follows thread-local declaration");
    assert_eq!(err("void f(void) { extern __thread int x; } int x;"), "non-thread-local declaration of 'x' follows thread-local declaration");
    // Functions and automatic objects cannot be thread-local.
    assert_eq!(err("__thread int fn(void);"), "invalid storage class for function 'fn'");
    assert_eq!(err("_Thread_local int fn(void) { return 0; }"), "invalid storage class for function 'fn'");
    assert_eq!(err("void f(void) { __thread int x; }"), "function-scope 'x' implicitly auto and declared '__thread'");
    assert_eq!(err("void f(void) { _Thread_local int x; }"), "function-scope 'x' implicitly auto and declared '_Thread_local'");
    // A thread-local object's address is not an address constant.
    assert!(err("__thread int t; int *p = &t;").contains("thread-local 't'"));
    assert!(err("__thread int t[3]; int *p = &t[1];").contains("thread-local 't'"));
    assert!(err("__thread int t; __thread int *p = &t;").contains("thread-local 't'"));
    assert!(err("__thread int t; void f(void) { static int *p = &t; }").contains("thread-local 't'"));
    assert!(err("void f(void) { static __thread void *p = &p; }").contains("thread-local"));
    // An alias is thread-local exactly when its target is.
    ok_no_warnings("__thread int t = 1; extern __thread int a __attribute__((alias(\"t\"))); int g(void) { return a; }");
    assert_eq!(err("__thread int t = 1; extern int a __attribute__((alias(\"t\"))); int g(void) { return a; }"), "alias 'a' is not thread-local but its target 't' is");
    assert_eq!(err("int t = 1; extern __thread int a __attribute__((alias(\"t\")));"), "alias 'a' is thread-local but its target 't' is not");
    // `tls_model` (a choice of access sequence) is not implemented.
    assert!(err("__thread int t __attribute__((tls_model(\"initial-exec\")));").contains("tls_model"));
}

#[test]
fn unsupported_constructs_are_errors() {
    // `long double` is fully supported now (see `long_double_*` below).
    ok("long double x = 1; double f(void) { return x; }");
    // `_Complex` is supported since G13 (`complex_types` below);
    // `_Complex int` (a GNU extension) is still E0900.
    assert!(err("_Complex int z;").contains("complex integer types"));
    // `_Thread_local` / `__thread` are supported since G10 (`thread_local_rules`).
    // `_Atomic` (G9): supported for scalars; a struct is still E0900.
    ok_no_warnings("_Atomic int a;");
    assert!(err("_Atomic struct S { int x; } s;").contains("_Atomic struct or union"));
    ok_no_warnings("struct S { int a; struct { int b; union { int c; float d; }; }; }; int f(struct S *s) { return s->a + s->b + s->c; } struct S g = { .c = 1, .a = 2 };");
    ok_no_warnings("struct S { int n; int d[]; }; int f(struct S *s) { return s->d[s->n]; } _Static_assert(sizeof(struct S) == 4, \"fam\");");
    ok_no_warnings("int f(void) { int *p = (int[]){1, 2, 3}; struct P { int x; } *q = &(struct P){5}; return p[2] + q->x; } int *g = (int[]){4};");
    assert!(err("int main(void) { int x = L'a'; return x; }").contains("wide character"));
}

#[test]
fn bitfield_and_member_errors() {
    assert!(err("struct S { float f : 3; };").contains("non-integral type"));
    assert!(err("struct S { int a : 33; };").contains("exceeds the width of its type"));
    assert!(err("struct S { int a : -1; };").contains("negative width"));
    assert!(err("struct S { int a : 0; };").contains("zero width"));
    assert!(err("struct S { _Bool b : 2; };").contains("exceeds the width"));
    assert!(err("struct S { int a : 3; }; int *f(struct S *s) { return &s->a; }").contains("address of bit-field"));
    assert!(err("struct S { int a : 3; }; int f(struct S *s) { return sizeof(s->a); }").contains("sizeof"));
    assert!(err("struct S { int a; struct { int a; }; };").contains("duplicate member 'a'"));
    assert!(err("struct S { int d[]; int n; };").contains("not at the end"));
    assert!(err("struct S { int d[]; };").contains("otherwise empty"));
    assert!(err("union U { int n; int d[]; };").contains("in a union"));
    assert!(err("struct S { int n; int d[]; }; struct S arr[2];").contains("flexible array member"));
    assert!(err("struct S { int n; int d[]; }; struct T { struct S s; };").contains("flexible array member"));
    assert!(err("struct S { int n; int d[]; }; struct S s = {1, {2}};").contains("flexible array member"));
    assert!(warn("struct S { int a; struct T; };").contains("does not declare anything"));
}

#[test]
fn main_without_int_return_warns() {
    assert!(warn("void main(void) { }").contains("'main'"));
}

#[test]
fn implicit_int_const_expr_in_if_directive_style() {
    ok_no_warnings("int f(int a, int b) { return a && b || !a ^ b; }");
}

#[test]
fn stdarg_builtins() {
    ok_no_warnings(
        "struct P { int a; double b; };\n\
         int vsum(int n, __builtin_va_list ap) { int s = 0; while (n--) s += __builtin_va_arg(ap, int); return s; }\n\
         double f(int n, ...) {\n\
             __builtin_va_list ap, aq;\n\
             __builtin_va_start(ap, n);\n\
             __builtin_va_copy(aq, ap);\n\
             double d = __builtin_va_arg(ap, double);\n\
             struct P p = __builtin_va_arg(ap, struct P);\n\
             char *s = __builtin_va_arg(ap, char *);\n\
             int k = vsum(n, aq);\n\
             __builtin_va_end(aq);\n\
             __builtin_va_end(ap);\n\
             return d + p.b + s[0] + k;\n\
         }",
    );
    assert!(err("void f(int n) { __builtin_va_list ap; __builtin_va_start(ap, n); }").contains("fixed arguments"));
    assert!(err("void f(int n, ...) { int ap; __builtin_va_start(ap, n); }").contains("expected a 'va_list'"));
    assert!(err("void f(int n, ...) { __builtin_va_list ap; __builtin_va_start(ap, n); __builtin_va_arg(ap, void); }").contains("not a complete object type"));
    assert!(err("void f(int n, ...) { __builtin_va_list ap; __builtin_va_start(ap); }").contains("takes 2 arguments"));
    assert!(err("void f(int n, ...) { __builtin_va_list ap; __builtin_va_end(ap, n); }").contains("takes 1 argument"));
    // sizeof(va_list): the 24-byte x86-64 SysV structure, as an array.
    ok("_Static_assert(sizeof(__builtin_va_list) == 24, \"va_list\");");
}

#[test]
fn declared_object_is_in_scope_in_its_initializer() {
    // C11 6.2.1p7: the scope begins just after the declarator.
    ok_no_warnings("void *malloc(unsigned long); struct S { int x; }; int f(void) { struct S *p = malloc(sizeof(*p)); void *q = &q; return p != 0 && q != 0; }");
    ok_no_warnings("struct N { struct N *next; }; struct N *f(void) { static struct N self = { &self }; return self.next; }");
    // The array is completed only by the initializer: not yet in it.
    assert!(err("int f(void) { int a[] = { sizeof a }; return a[0]; }").contains("incomplete type"));
    // The same at file scope (OpenSSL's `NON_EMPTY_TRANSLATION_UNIT`).
    let m = ok_no_warnings("static void *dummy = &dummy; struct N { struct N *next; } head = { &head }; int x = sizeof x; int *after = &x;");
    assert_eq!(m.module.globals.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["dummy", "head", "x", "after"]);
    assert!(m.module.globals.iter().all(|g| g.init.is_some() && !g.is_extern));
    assert!(err("int a[] = { sizeof a };").contains("incomplete type"));
    // Declared before in a block only: the same object.
    let m = ok_no_warnings("int f(void) { extern int g; return g; } int g = sizeof &g;");
    assert_eq!(m.module.globals.len(), 1);
    // Redeclarations are still checked after the initializer.
    assert!(err("int y = 1; int y = (int)sizeof y;").contains("redefinition"));
    assert!(err("extern long z; int z = 1;").contains("conflicting types"));
    assert!(err("extern int w[2]; int w[] = { 1, 2, 3 };").contains("conflicting types"));
}

#[test]
fn struct_with_flexible_array_member_in_a_union() {
    ok_no_warnings("struct S { int n; int d[]; }; union U { struct S s; char space[sizeof(struct S) + 16]; }; int f(union U *u) { return u->s.d[3]; }");
    assert!(err("struct S { int n; int d[]; }; struct T { struct S s; int after; };").contains("flexible array member"));
}

/// `long double` is its own type with the x86-64 SysV layout (as gcc 13:
/// size 16, alignment 16), never `double`.
#[test]
fn long_double_is_a_distinct_type_with_gcc_layout() {
    let a = ok_no_warnings(
        "typedef long double LD;
         struct A { char c; long double x; };
         struct B { long double x; int i; };
         union U { long double ld; int i[5]; };
         struct C { int i; struct A a[2]; LD tail; };
         _Static_assert(sizeof(long double) == 16 && _Alignof(long double) == 16, \"ld\");
         _Static_assert(sizeof(LD[3]) == 48, \"array\");
         _Static_assert(sizeof(struct A) == 32 && _Alignof(struct A) == 16, \"A\");
         _Static_assert(sizeof(struct B) == 32, \"B\");
         _Static_assert(sizeof(union U) == 32 && _Alignof(union U) == 16, \"U\");
         _Static_assert(sizeof(struct C) == 96, \"C\");
         long double g; double d; LD *gp = &g;
         extern long double sinl(long double);
         long double (*fp)(long double) = sinl;
         long f(long double *p, long double *q) { struct A a, b; a = b; return (q + 1) - p; }",
    );
    let ty_of = |name: &str| a.module.globals.iter().find(|g| g.name == name).unwrap().ty.ty;
    assert_eq!(a.types.kind(ty_of("g")), &TypeKind::Float(crate::types::FloatKind::LongDouble));
    assert_ne!(ty_of("g"), ty_of("d"));
}

/// `long double` values (step L4): constants, reading, arithmetic,
/// conversions, assignments, calls with `long double` parameters and
/// results (also variadic), `va_arg` and definitions are accepted; an `L`
/// literal is a `long double` constant, not a `double`.
#[test]
fn long_double_values_are_accepted() {
    let srcs = [
        "int f(void) { return sizeof(1.0L) == 16; }",
        "long double x; double f(void) { return x; }",
        "int f(long double *p, long double *q) { return *p < *q; }",
        "void f(void) { long double y = 0; static long double z; }",
        "void f(void) { long double *p = &(long double){0}; }",
        "void f(void) { long double a = 1, b; b = a; }",
        "void f(long double *p) { *p += 1; (*p)++; *p = -*p / 3.0L; }",
        "long double f(long double a) { return a; }",
        "long double sinl(long double); double f(void) { return sinl(1); }",
        "long double g(void); void f(void) { g(); }",
        "int printf(const char *, ...); void f(long double *p) { printf(\"%Lg\", *p); }",
        "void f(__builtin_va_list ap) { long double x = __builtin_va_arg(ap, long double); }",
        "struct S { int i; long double x; }; void f(struct S *p, struct S *q) { *p = *q; p->x = q->x * 2; }",
        "unsigned long f(long double x) { return x; } long double g(unsigned long u) { return u; }",
        // By-value structs and unions with a `long double` (step L6).
        "struct S { long double x; }; void h(struct S s) { }",
        "struct S { char c[3]; struct { long double x; } in; }; struct S h(void) { struct S s; return s; }",
        "struct S { long double x; }; struct S g(void); void f(void) { g(); }",
        "struct S { int i; long double x; }; void h(struct S); void f(struct S *p) { h(*p); }",
        "struct S { long double x; }; int printf(const char *, ...); void f(struct S *p) { printf(\"\", *p); }",
        "struct S { long double x; }; void f(__builtin_va_list ap) { struct S s = __builtin_va_arg(ap, struct S); }",
    ];
    for src in srcs {
        ok(src);
    }
    let a = ok("long double f(void) { return 0.1L; }");
    let text = format!("{:?}", a.module);
    assert!(text.contains("LongDoubleConst") && !text.contains("FloatConst"), "{text}");
}

/// `long double` in constant expressions (step L7): static initializers,
/// integer constant expressions, array sizes, case labels, computed with
/// x87 precision and rounding (`frc_float`), never through `double`; out of
/// range conversions to integers give the bound, as gcc folds them.
#[test]
fn long_double_constant_expressions() {
    ok("long double x = 1.0L; long double y = 1; static int k = (int)(long double)2; static double d = 1.0L;
        struct S { int i; long double x; }; struct S s = {1, 2};
        void f(void) { static long double z = 2; }
        int a[(int)(long double)3]; int b[(int)1.0L];
        enum { E = (int)(long double)1 };
        int g(int x) { switch (x) { case (int)2.0L: return 1; } return 0; }");
    // Values: x87 precision (2^-63 survives), one rounding to narrower
    // types, saturation, exact 64-bit integers, comparisons, conditions.
    ok("_Static_assert(1 + 0x1p-63L != 1, \"64-bit significand\");
        _Static_assert((double)(1 + 0x1p-63L) == 1, \"rounded to double\");
        _Static_assert((float)(1 + 0x1p-24L + 0x1p-60L) == 1 + 0x1p-23f, \"one rounding to float\");
        _Static_assert((int)1e30L == 2147483647 && (int)-1e30L == -2147483647 - 1, \"saturating\");
        _Static_assert((unsigned long)(long double)18446744073709551615UL == 18446744073709551615UL, \"exact u64\");
        _Static_assert((long)(1.0L / 3 * 3) == 1 && (int)(-2.75L) == -2, \"truncation\");
        _Static_assert(0.1L != 0.1 && (long double)0.1 == 0.1, \"literals\");
        _Static_assert(sizeof(int[(int)4.5L]) == 4 * sizeof(int), \"array size\");
        _Static_assert((0.0L / 0.0L != 0.0L / 0.0L) && !(1.0L / 0.0L < 0), \"NaN, infinity\");
        _Static_assert(-0.0L == 0.0L && (1 ? 2.5L : 3) == 2.5L && !0.0L && (5.0L && 1), \"misc\");");
    // Not an *integer* constant expression (gcc rejects it too).
    assert!(err("_Static_assert((long double)1, \"x\");").contains("not an integer constant expression"));
}

/// All warnings, in order.
fn warnings(src: &str) -> Vec<String> {
    let (_, msgs) = run(src);
    assert!(!msgs.iter().any(|(s, _)| *s == Severity::Error), "unexpected errors: {msgs:?}");
    msgs.into_iter().filter(|(s, _)| *s == Severity::Warning).map(|(_, m)| m).collect()
}

/// Function attributes (docs/COMPAT_AUDIT.md §24): what sema records,
/// merged over the declarations.
#[test]
fn function_attributes_are_recorded() {
    use crate::hir::{Effect, FormatKind};
    let a = ok_no_warnings(
        "void die(void) __attribute__((noreturn)); _Noreturn void die2(void); __attribute__((__noreturn__)) void die3(void);
         int ni(int) __attribute__((noinline)); static inline int ai(int) __attribute__((always_inline));
         static inline int ai(int x) { return x; }
         int c(int) __attribute__((const)); int p(const int *) __attribute__((__pure__)); int cp(void) __attribute__((pure, const));
         int pc(void) __attribute__((const)); int pc(void) __attribute__((pure));
         int pf(const char *, ...) __attribute__((format(printf, 1, 2))); int sf(const char *, ...) __attribute__((__format__(__scanf__, 1, 2)));
         int vf(int, const char *, void *) __attribute__((format(gnu_printf, 2, 0))); int tf(const char *) __attribute__((format(strftime, 1, 0)));
         int nn(void *, void *) __attribute__((nonnull(2))); int nall(void *) __attribute__((nonnull));
         int must(void) __attribute__((warn_unused_result)); int must2(void) __attribute__((nodiscard));
         int use(void) { return ai(1); }",
    );
    let m = &a.module;
    let f = |n: &str| &m.functions.iter().find(|f| f.name == n).unwrap().sym;
    assert!(f("die").noreturn && f("die2").noreturn && f("die3").noreturn && !f("ni").noreturn);
    assert!(f("ni").noinline && f("ai").always_inline);
    assert_eq!([f("c").effect, f("p").effect, f("cp").effect, f("pc").effect, f("ni").effect], [Some(Effect::Const), Some(Effect::Pure), Some(Effect::Const), Some(Effect::Const), None]);
    assert_eq!([f("pf").format, f("sf").format, f("vf").format], [Some((FormatKind::Printf, 1, 2)), Some((FormatKind::Scanf, 1, 2)), Some((FormatKind::Printf, 2, 0))]);
    // strftime & co. are not checked.
    assert_eq!(f("tf").format, Some((FormatKind::Printf, 0, 0)));
    assert_eq!((f("nn").nonnull.as_deref(), f("nall").nonnull.as_deref()), (Some(&[2][..]), Some(&[][..])));
    assert!(f("must").warn_unused_result && f("must2").warn_unused_result);
    // gcc's checks of the arguments.
    assert!(err("int f(const char *, ...) __attribute__((format(printf, 1)));").contains("archetype and two parameter numbers"));
    assert!(err("int f(const char *, ...) __attribute__((format(printf, 0, 2)));").contains("out of range"));
}

/// The diagnostics of §24, as gcc gives them by default.
#[test]
fn function_attribute_diagnostics() {
    // deprecated / unavailable: at each use, with the message.
    assert_eq!(warnings("int old(void) __attribute__((deprecated(\"use new\"))); int ov __attribute__((deprecated)); int f(void) { return old() + ov; }"), ["'old' is deprecated: use new", "'ov' is deprecated"]);
    assert!(err("int gone(void) __attribute__((unavailable(\"removed\"))); int f(void) { return gone(); }").contains("'gone' is unavailable: removed"));
    ok_no_warnings("int old(void) __attribute__((deprecated)); int gone(void) __attribute__((unavailable)); int f(void) { return 0; }");
    // warn_unused_result: a discarded result, also through `(void)` (gcc).
    assert_eq!(
        warnings("int must(void) __attribute__((warn_unused_result)); int f(void) { must(); (void)must(); int x = must(); return x + must(); }"),
        ["ignoring return value of 'must' declared with attribute 'warn_unused_result'"; 2]
    );
    // nonnull: a null pointer constant for a listed parameter (all
    // pointer parameters when none is listed).
    assert_eq!(
        warnings("void nn(char *, char *) __attribute__((nonnull(2))); void na(char *, int, char *) __attribute__((nonnull));
                  void f(char *p) { nn(0, (void *)0); na(0, 0, p); nn(p, p); na(p, 0, \"\"); }"),
        ["argument 2 null where non-null expected", "argument 1 null where non-null expected"]
    );
    // format: number and kind of the arguments of a literal format.
    assert_eq!(
        warnings(
            "int pf(const char *, ...) __attribute__((format(printf, 1, 2))); int sf(const char *, ...) __attribute__((format(scanf, 1, 2)));
             void f(void) { pf(\"%d %s\\n\", 1L, 2); pf(\"%d\\n\"); pf(\"%d\\n\", 1, 2); pf(\"%f\", 1); pf(\"%Lf\", 1.0); pf(\"%p\", 1); int i; sf(\"%d\", i); }"
        ),
        [
            "format '%d' does not match argument 2 of type 'long'",
            "format '%s' does not match argument 3 of type 'int'",
            "too few arguments for format '%d'",
            "too many arguments for format",
            "format '%f' does not match argument 2 of type 'int'",
            "format '%Lf' does not match argument 2 of type 'double'",
            "format '%p' does not match argument 2 of type 'int'",
            "format '%d' does not match argument 2 of type 'int'",
        ]
    );
    ok_no_warnings(
        "typedef unsigned long size_t; typedef int wchar_t;
         int pf(const char *, ...) __attribute__((format(printf, 1, 2))); int sf(const char *, ...) __attribute__((format(scanf, 1, 2)));
         int vf(const char *, void *) __attribute__((format(printf, 1, 0)));
         void f(const char *fmt) {
           char c = 'a'; short sh = 1; long l = 2; float fl = 1; long double ld = 1; wchar_t *ws = 0; char buf[8]; int i; _Bool b = 1;
           pf(\"%c %hhd %hd %ld %lu %lld %f %Lf %e %g %a %ls %lc %p %zu %x %o %% %s %d %m\", c, c, sh, l, l, 1LL, fl, ld, 1.0, 1.0, 1.0, ws, 65, (void *)0, sizeof c, 1u, 2u, \"s\", b);
           pf(\"%*d %-.*f %5.2f %'d %#x %Ld %qd\", 3, 4, 2, 1.0, 2.0, 5, 6, 1LL, 2LL);
           pf(\"%1$d %1$d\", 5); pf(fmt, 1, 2); vf(\"%d %s\", 0);
           sf(\"%d %7s %[^]x] %*d %c %ld %lf\", &i, buf, buf, &c, &l, (double *)0);
         }",
    );
}

/// `unused` / `maybe_unused` silence the unused lints of `frcc analyze`;
/// `used` too for file-scope entities.
#[test]
fn unused_attribute_silences_lints() {
    let lints = |src: &str| -> Vec<String> {
        let mut sm = SourceMap::new();
        let mut d = Diagnostics::new();
        let toks = preprocess_str(&mut sm, &mut d, &Options::new(), "t.c", src);
        let mut interner = Interner::new();
        let tu = frc_parser::parse_translation_unit(&toks, &sm, &mut d, &mut interner);
        crate::analyze_with(&tu, &mut interner, &mut d, crate::LintOptions { unused: true, conversions: false });
        d.iter().map(|x| x.message.clone()).collect()
    };
    assert!(lints(
        "static int q1 __attribute__((unused)); static int q2 __attribute__((used)); static void qf(void) __attribute__((unused)); static void qf(void) {}
         int f(int p __attribute__((unused)), int __attribute__((maybe_unused)) p2) { int l __attribute__((unused)); __attribute__((unused)) int l2 = 1; return 0; }"
    )
    .is_empty());
    assert_eq!(
        lints("static int q1; static void qf(void) {} int f(int p) { int l; int l2 = 1; return 0; }"),
        ["unused parameter 'p'", "unused variable 'l'", "variable 'l2' is set but never read", "function 'qf' is defined but never used", "static variable 'q1' is defined but never used"]
    );
}

/// `cleanup` (§24): gcc's checks of the function and of jumps into the
/// variable's scope.
#[test]
fn cleanup_checks() {
    let base = "void rel(char **p);\n";
    ok_no_warnings(&format!("{base}int f(int n) {{ char *p __attribute__((cleanup(rel))) = 0; if (n) return 1; for (;;) {{ char *q __attribute__((cleanup(rel))) = 0; if (n) break; continue; }} return 0; }}"));
    assert!(err(&format!("{base}int x; void f(void) {{ char *p __attribute__((cleanup(x))) = 0; }}")).contains("not a function"));
    assert!(err("void two(char **, int); void f(void) { char *p __attribute__((cleanup(two))) = 0; }").contains("exactly one argument"));
    assert!(err(&format!("{base}void f(int n) {{ goto in; {{ char *p __attribute__((cleanup(rel))) = 0; in: ; }} }}")).contains("jump into the scope"));
    assert!(err(&format!("{base}void f(int n) {{ switch (n) {{ char *p __attribute__((cleanup(rel))); case 1: break; }} }}")).contains("switch jumps into the scope"));
    assert!(any_err(&format!("{base}void f(void) {{ for (char *p __attribute__((cleanup(rel))) = 0; p; ) ; }}")).contains("for"));
}

/// `#pragma weak` / `#pragma GCC visibility` inside a function are
/// `E0900`, reported where the pragma was written (the keyword the
/// preprocessor passes on is synthesized).
#[test]
fn symbol_pragmas_in_a_function() {
    for (src, col) in [("void f(void) {\n#pragma weak x\n}\n", 14), ("void f(void) {\n  #pragma GCC visibility push(hidden)\n}\n", 26)] {
        let mut sm = SourceMap::new();
        let mut d = Diagnostics::new();
        let toks = preprocess_str(&mut sm, &mut d, &Options::new(), "t.c", src);
        let mut interner = Interner::new();
        let _ = frc_parser::parse_translation_unit(&toks, &sm, &mut d, &mut interner);
        let e = d.iter().find(|x| x.severity == Severity::Error).expect("an error");
        assert!(e.message.contains("inside a function") && e.code == Some("E0900"), "{}", e.message);
        let span = e.span.expect("located");
        let file = sm.file(span.file);
        assert_eq!((file.name.as_str(), file.line_col(span.start).line, file.line_col(span.start).col), ("t.c", 2, col), "{src}");
    }
}

// --- GNU expressions (docs/COMPAT_AUDIT.md G6) ------------------------------

/// `typeof` of a type and of an expression (not evaluated, qualifiers kept,
/// arrays and functions do not decay) and `__auto_type` (the type after
/// lvalue conversion).
#[test]
fn gnu_typeof_and_auto_type() {
    ok("struct S { int a; char b; }; typedef int arr3[3]; int twice(int);
        _Static_assert(sizeof(typeof(int)) == 4, \"t\");
        _Static_assert(sizeof(__typeof__(1L)) == 8 && sizeof(__typeof(1.5f)) == 4, \"e\");
        _Static_assert(sizeof(typeof(int[4])) == 16 && sizeof(typeof(arr3)) == 12, \"a\");
        int g; typeof(g) *gp = &g; typeof(struct S) s; typeof(twice) *fp;
        _Static_assert(sizeof(typeof(g + 1L)) == 8, \"p\");
        __auto_type ga = 3; __auto_type gb = 'x';
        int h(typeof(int) x, typeof(g) *y) { typeof(x) z = x; __auto_type w = y; return z + *w; }
        void f(void) { int a[4]; __auto_type p = a; typeof(a) b; const int c = 1; __auto_type d = c; d = 2; (void)p; (void)b; }",
    );
}

#[test]
fn gnu_typeof_keeps_qualifiers_and_auto_type_drops_them() {
    assert!(err("void f(void) { const int c = 1; typeof(c) e = 3; e = 4; }").contains("const-qualified"));
    ok("void f(void) { const int c = 1; __auto_type d = c; d = 2; const __auto_type k = 3; (void)k; }");
    assert!(err("void f(void) { const __auto_type k = 3; k = 4; }").contains("const-qualified"));
    // `typeof(int)` cannot be combined with another type specifier.
    assert!(err("typeof(int) int x;").contains("invalid combination"));
    assert!(err("typeof(int) typeof(long) x;").contains("two or more data types"));
    // An array keeps its type under `typeof` and decays under `__auto_type`.
    ok("void f(void) { int a[4]; _Static_assert(sizeof(typeof(a)) == 16, \"a\"); __auto_type p = a; _Static_assert(sizeof(p) == 8, \"p\"); }");
}

#[test]
fn gnu_typeof_and_auto_type_errors() {
    assert!(err("void f(void) { __auto_type x; }").contains("requires an initializer expression"));
    assert!(err("void f(void) { __auto_type x = { 1 }; }").contains("initializer expression"));
    assert!(err("void f(void) { __auto_type a = 1, b = 2; }").contains("exactly one declarator"));
    assert!(err("void f(void) { __auto_type *p = 0; }").contains("plain identifier"));
    assert!(err("void f(void) { __auto_type v = (void)0; }").contains("type 'void'"));
    assert!(err("int g(__auto_type x);").contains("needs a declaration with an initializer"));
    // (The parser already refuses an initializer on a typedef.)
    assert!(any_err("typedef __auto_type T = 1;").contains("illegal initializer"));
    assert!(err("typedef __auto_type T;").contains("cannot be used with 'typedef'"));
    assert!(err("void f(void) { __auto_type long x = 1; }").contains("cannot be combined"));
    assert!(err("struct B { int b : 3; }; void f(struct B s) { typeof(s.b) y; }").contains("bit-field"));
    assert!(err("int f(void); __auto_type x = f();").contains("not a compile-time constant"));
    // Constants are fine at file scope.
    ok("__auto_type x = 5; static __auto_type s = 2.5; void f(void) { static __auto_type k = 'a'; }");
}

/// Statement expressions: the type of the last expression statement; `void`
/// otherwise; an error outside a function.
#[test]
fn gnu_statement_expressions() {
    ok("int f(int a) { int r = ({ int t = a; t * 2; }); return ({ r; }) + ({ 1; }); }");
    ok("void f(void) {
          _Static_assert(sizeof(({ char c = 1; c; })) == 1, \"c\");
          _Static_assert(sizeof(({ long q = 1; q; })) == 8, \"l\");
          _Static_assert(sizeof(({ int a[3] = { 1, 2, 3 }; a; })) == 8, \"decay\");
          ({ int a = 1; if (a) a = 2; });
        }");
    assert!(err("void f(void) { int x = ({ int a = 1; if (a) a = 2; }); }").contains("void"));
    assert!(err("int x = ({ 1; });").contains("braced-group within expression allowed only inside a function"));
    // A `goto` out of one, a label inside one.
    ok("int f(int n) { int r = ({ if (n) goto out; 5; }); return r; out: return -1; }");
    ok("int f(void) { return ({ int k = 0; again: k++; if (k < 3) goto again; k; }); }");
    // Variables with `cleanup` inside: the value is read before they run.
    ok("void c(int *p); int f(void) { return ({ int a __attribute__((cleanup(c))) = 1; a + 1; }); }");
}

#[test]
fn gnu_conditional_with_omitted_operand() {
    ok("int f(int a, int b) { return a ?: b; } long g(int *p, long d) { return (p ? 1 : 0) ?: d; }");
    ok("_Static_assert((1 ?: 2) == 1 && (0 ?: 2) == 2 && sizeof(1 ?: 2L) == 8 && sizeof(1 ?: 2) == 4, \"c\");");
    ok("int g; int *f(int *p) { return p ?: &g; } double h(int a, double d) { return a ?: d; }");
    assert!(err("struct S { int a; } s; void f(void) { s ?: s; }").contains("used type"));
    assert!(err("int x; int y = x ?: 1;").contains("not a compile-time constant"));
    // A constant first operand is repeated, not stored: usable in a constant.
    ok("int a[(3 ?: 4)]; int b = 7 ?: 1;");
}

/// `case lo ... hi:` (inclusive; ranges and values may not overlap).
#[test]
fn gnu_case_ranges() {
    ok("int f(int x) { switch (x) { case 1 ... 3: return 1; case 5: return 2; case 7 ... 9: return 3; default: return 0; } }");
    let m = ok("int f(int x) { switch (x) { case 10 ... 20: return 1; case 1: return 2; default: return 0; } }");
    let body = m.module.functions[0].body.as_ref().unwrap();
    let mut found = None;
    fn find(s: &crate::hir::Stmt, out: &mut Option<(usize, Vec<(i64, i64)>)>) {
        match &s.kind {
            StmtKind::Switch { cases, ranges, .. } => *out =Some((cases.len(), ranges.iter().map(|r| (r.0, r.1)).collect())),
            StmtKind::Block(v) => v.iter().for_each(|x| find(x, out)),
            _ => {}
        }
    }
    find(body, &mut found);
    assert_eq!(found, Some((1, vec![(10, 20)])));
    assert!(err("int f(int x) { switch (x) { case 1 ... 5: return 1; case 3: return 2; } return 0; }").contains("duplicate case value '3'"));
    assert!(err("int f(int x) { switch (x) { case 3: return 2; case 1 ... 5: return 1; } return 0; }").contains("overlaps"));
    assert!(err("int f(int x) { switch (x) { case 1 ... 5: return 1; case 4 ... 9: return 2; } return 0; }").contains("overlaps"));
    assert!(warn("int f(int x) { switch (x) { case 5 ... 1: return 1; } return 0; }").contains("empty case range"));
    // Unsigned conditions order by their own type.
    ok("int f(unsigned u) { switch (u) { case 0 ... 4294967295u: return 1; } return 0; }");
    ok("int f(unsigned u) { switch (u) { case 3000000000u ... 4000000000u: return 1; case 0 ... 5: return 2; } return 0; }");
    assert!(err("int f(unsigned u) { switch (u) { case 0 ... 5: return 1; case 3 ... 4: return 2; } return 0; }").contains("overlaps"));
    // Not in a switch.
    assert!(err("int f(int x) { case 1 ... 2: return 0; }").contains("not in switch"));
}

/// `[lo ... hi] = value` in array initializers.
#[test]
fn gnu_designator_ranges() {
    let m = ok("int a[8] = { [0 ... 3] = 1, [6 ... 7] = 2 };");
    let Some(Initializer::Fields(fs)) = &m.module.globals[0].init else { panic!("fields") };
    let offsets: Vec<u64> = fs.iter().map(|f| f.offset).collect();
    assert_eq!(offsets, [0, 4, 8, 12, 24, 28]);
    let m = ok("int b[][2] = { [1 ... 2][0] = 5 }; struct P { int x, y; } p[3] = { [0 ... 2] = { .x = 1, .y = 2 } };");
    assert_eq!(m.module.globals.len(), 2);
    ok("int a[4] = { [0 ... 3] = 1, [2] = 5 }; char s[3][2] = { [0 ... 2] = { 'a', 'b' } };");
    assert!(err("int a[3] = { [2 ... 5] = 1 };").contains("exceeds array bounds"));
    assert!(err("int a[5] = { [3 ... 1] = 1 };").contains("empty index range"));
    assert!(err("int a[3] = { [-1 ... 1] = 0 };").contains("negative"));
    assert!(err("struct S { int a; } s = { [0 ... 1] = 1 };").contains("array designator cannot initialize"));
    // A value that is not a constant is evaluated once: the first element
    // stores it in a temporary, the others read that.
    ok("int g(void); void f(void) { int a[4] = { [0 ... 3] = g() }; struct { int x; } t[2] = { [0 ... 1] = { g() } }; }");
    assert!(err("int g(void); int a[2] = { [0 ... 1] = g() };").contains("not a compile-time constant"));
}

#[test]
fn gnu_cast_to_union() {
    ok("union U { int i; double d; }; void f(int x, double y, union U v) { union U a = (union U)x; union U b = (union U)y; union U c = (union U)v; (void)a; (void)b; (void)c; }");
    ok("union U { int i; double d; char *p; }; union U f(char *s) { return (union U)s; }");
    assert!(err("union U { int i; double d; }; void f(float x) { union U u = (union U)x; }").contains("not present in union"));
    assert!(err("union U { int i; double d; }; union U g = (union U)1;").contains("outside a function"));
    // Not an extension for structures.
    assert!(err("struct S { int a; }; void f(int x) { struct S s = (struct S)x; }").contains("non-scalar"));
}

/// Arithmetic on `void *` and function pointers moves in bytes (`sizeof` of
/// `void` and of a function is 1); incomplete types are still errors.
#[test]
fn gnu_void_pointer_arithmetic() {
    ok_no_warnings(
        "int fn(int); _Static_assert(sizeof(void) == 1 && sizeof(fn) == 1, \"v\");
         void *f(void *p, long n) { void *q = p + n; q -= 2; q++; --q; q += 1; return q + 1; }
         long d(void *a, void *b) { return a - b; }
         int (*g(int (*fp)(int)))(int) { return fp + 1; }",
    );
    assert!(err("struct I; void f(struct I *p) { p + 1; }").contains("incomplete type"));
    assert!(err("void f(void *p) { *p; }").contains("void"));
    assert!(err("void f(void *p, void *q) { p + q; }").contains("invalid operands"));
}

/// `&&label` and `goto *expr`.
#[test]
fn gnu_labels_as_values() {
    let m = ok("int f(int i) { void *t[2] = { &&a, &&b }; goto *t[i]; a: return 1; b: return 2; }");
    assert_eq!(m.module.functions[0].addr_labels.len(), 2);
    ok("int f(int i) { static const void *const t[] = { &&a, &&b }; static const int off[] = { &&a - &&a, &&b - &&a }; goto *(&&a + off[i]); a: return 1; b: return t != 0 ? 2 : 3; }");
    assert!(err("int f(void) { void *p = &&nowhere; return p != 0; }").contains("undeclared label"));
    assert!(err("void *p = &&x;").contains("only meaningful inside a function"));
    assert!(err("int f(int i) { goto *i; a: return 0; }").contains("is not a pointer"));
    assert!(err("void c(int *p); int f(void *p) { int v __attribute__((cleanup(c))) = 0; goto *p; }").contains("computed 'goto'"));
}

/// Nested functions are a precise error from the parser.
#[test]
fn gnu_nested_functions_are_an_error() {
    let e = any_err("int f(int a) { int g(int b) { return a + b; } return g(1); }");
    assert!(e.contains("nested functions (a GNU C extension) are not supported"), "{e}");
    // The error does not cascade into the rest of the file.
    let (_, msgs) = {
        let mut sm = SourceMap::new();
        let mut d = Diagnostics::new();
        let toks = preprocess_str(&mut sm, &mut d, &Options::new(), "t.c", "int f(int a) { int g(int b) { return b; } return 1; } int h(void) { return 2; }");
        let mut interner = Interner::new();
        let _ = frc_parser::parse_translation_unit(&toks, &sm, &mut d, &mut interner);
        ((), d.iter().map(|x| x.message.clone()).collect::<Vec<_>>())
    };
    assert_eq!(msgs.len(), 1, "{msgs:?}");
}
/// GNU bit builtins (docs/COMPAT_AUDIT.md G7): the argument is converted to
/// the builtin's type, the value is an `int` (`bswap`: the operand's type),
/// and constants fold, also in constant expressions.
#[test]
fn gnu_bit_builtins() {
    ok_no_warnings(
        "enum { A = __builtin_clz(1u), B = __builtin_ctzll(1ull << 40), C = __builtin_popcount(0xffu), D = __builtin_ffs(0), E = __builtin_parityl(3ul), F = __builtin_clrsb(-1), G = __builtin_bswap16(0x0102) };
         _Static_assert(A == 31 && B == 40 && C == 8 && D == 0 && E == 0 && F == 31 && G == 0x0201, \"folded\");
         _Static_assert(__builtin_bswap32(0x01020304u) == 0x04030201u && __builtin_bswap64(1) == 0x0100000000000000ull, \"bswap\");
         _Static_assert(__builtin_clzl(0) == 64 && __builtin_ctz(0) == 32 && __builtin_ffsll(1ll << 62) == 63, \"zero\");
         _Static_assert(sizeof(__builtin_clz(1u)) == 4 && sizeof(__builtin_bswap16(1)) == 2 && sizeof(__builtin_bswap64(1)) == 8, \"types\");
         static const int s = __builtin_popcountll(~0ull);
         int f(long x, char c, float g) { return __builtin_clzl(x) + __builtin_ctz(c) + __builtin_popcount((unsigned)g) + __builtin_ffs(x) + __builtin_clrsbl(x); }",
    );
    assert!(err("int f(void) { return __builtin_clz(); }").contains("too few arguments to function '__builtin_clz'"));
    assert!(err("int f(void) { return __builtin_popcount(1, 2); }").contains("too many arguments to function '__builtin_popcount'"));
    assert!(err("struct S { int a; }; int f(struct S s) { return __builtin_clz(s); }").contains("passing argument to parameter of type"));
    // A call of a declared function of that name is an ordinary call.
    ok_no_warnings("int __builtin_clz(int, int); int f(void) { return __builtin_clz(1, 2); }");
}

/// `__builtin_{add,sub,mul}_overflow`, the `_p` and the typed forms.
#[test]
fn gnu_overflow_builtins() {
    ok_no_warnings(
        "_Static_assert(__builtin_add_overflow_p(2147483647, 1, (int)0) && !__builtin_add_overflow_p(2147483647, 1, 0L), \"p\");
         _Static_assert(__builtin_sub_overflow_p(0u, 1u, 0u) && __builtin_mul_overflow_p(1ull << 40, 1ull << 40, 0ull), \"p\");
         _Static_assert(sizeof(__builtin_add_overflow_p(1, 1, 0)) == 1, \"_Bool\");
         _Static_assert(!__builtin_add_overflow_p(2147483646, 1, (int)0) && !__builtin_sub_overflow_p(-2147483647, 1, (int)0) && __builtin_sub_overflow_p(-2147483647, 2, (int)0), \"the edges of int\");
         _Static_assert(!__builtin_add_overflow_p(254, 1, (unsigned char)0) && __builtin_add_overflow_p(255, 1, (unsigned char)0), \"the edges of unsigned char\");
         int f(int a, long b, unsigned char c) {
             int r; long s; unsigned char u; unsigned long long w;
             int o = __builtin_add_overflow(a, b, &r) + __builtin_sub_overflow(b, c, &s) + __builtin_mul_overflow(c, c, &u) + __builtin_mul_overflow(a, a, &w);
             o += __builtin_sadd_overflow(a, 1, &r) + __builtin_ssubl_overflow(b, 1, &s) + __builtin_umulll_overflow(c, c, &w);
             return o + __builtin_add_overflow_p(a, b, (short)0);
         }",
    );
    assert!(err("void f(int a) { _Bool r; __builtin_add_overflow(a, a, &r); }").contains("has pointer to boolean type"));
    assert!(err("void f(_Bool a) { int r; __builtin_add_overflow(a, 1, &r); }").contains("argument 1 in call to function '__builtin_add_overflow' has boolean type"));
    assert!(err("void f(double a) { int r; __builtin_mul_overflow(a, 1, &r); }").contains("does not have integral type"));
    assert!(err("void f(int a) { const int r = 0; __builtin_add_overflow(a, a, &r); }").contains("'const'"));
    assert!(err("void f(int a, int r) { __builtin_add_overflow(a, a, r); }").contains("does not have pointer to integral type"));
    assert!(err("void f(int a) { int r; __builtin_add_overflow(a, &r); }").contains("too few arguments"));
    assert!(err("void f(int a) { __builtin_add_overflow_p(a, a, 1.5); }").contains("does not have integral type"));
}

/// `alloca`, `__builtin_frame_address`, `__builtin_return_address`,
/// `__builtin_unreachable` and `__builtin_trap`.
#[test]
fn gnu_frame_and_control_builtins() {
    ok_no_warnings(
        "void *f(unsigned long n) { void *a = __builtin_alloca(n); void *b = __builtin_alloca_with_align(n, 256); return a ? b : __builtin_frame_address(0); }
         void *g(void) { return __builtin_return_address(0); }
         void *h(void) { return __builtin_return_address(2); }
         int k(int x) { if (x) return 1; __builtin_unreachable(); }
         void t(void) { __builtin_trap(); }
         _Static_assert(sizeof(__builtin_frame_address(0)) == 8, \"ptr\");",
    );
    assert!(err("void *f(int n) { return __builtin_return_address(n); }").contains("must be a constant"));
    assert!(err("void *f(void) { return __builtin_frame_address(-1); }").contains("invalid argument"));
    assert!(err("void *f(unsigned long n) { return __builtin_alloca_with_align(n, 12); }").contains("power of two"));
    assert!(err("void *f(unsigned long n) { return __builtin_alloca(n, n); }").contains("too many arguments"));
    assert!(err("int f(void) { return __builtin_trap(); }").contains("void"));
}

/// The side effects of builtin arguments happen once, in order, and the
/// operand of `__builtin_constant_p` and the `_p` third argument are not evaluated.
#[test]
fn gnu_builtin_arguments_are_evaluated_once() {
    let a = ok_no_warnings("int g(void); int f(void) { return __builtin_popcount(g()) + __builtin_constant_p(g()); }");
    // `g()` is called once (by the popcount); the constant_p operand is dropped.
    let body = format!("{:?}", a.module.functions[1].body);
    assert_eq!(body.matches("FuncRef").count(), 1, "{body}");
}
/// GNU `__int128` (docs/COMPAT_AUDIT.md G8): the type names, layout, the
/// usual arithmetic conversions (rank above `long long`), constants folded
/// at 128 bits (also `unsigned __int128` values of 2^127 and more), and the
/// precise errors for what is not supported.
#[test]
fn gnu_int128_types() {
    ok_no_warnings(
        "typedef __int128 i128; typedef unsigned __int128 u128;
         _Static_assert(sizeof(i128) == 16 && _Alignof(u128) == 16 && sizeof(__int128_t) == 16 && sizeof(__uint128_t) == 16, \"layout\");
         _Static_assert(sizeof(signed __int128) == 16 && sizeof(__int128 unsigned) == 16, \"spellings\");
         _Static_assert(sizeof(1LL + (i128)1) == 16 && sizeof((u128)1 + 1LL) == 16 && sizeof(1ULL + (i128)1) == 16, \"conversions\");
         _Static_assert((u128)-1 > 0 && (i128)-1 < 0 && (u128)-1 / 3 == ((u128)0x5555555555555555ull << 64 | 0x5555555555555555ull), \"unsigned 128-bit constants\");
         _Static_assert((((u128)1 << 127) >> 127) == 1 && (((i128)-1) >> 100) == -1 && ((u128)1 << 127) % 10 == 8, \"shifts and remainders\");
         _Static_assert((double)((u128)1 << 127) == 0x1p127 && (long double)(~(u128)0) == 0x1p128L && (u128)0x1p100 == (u128)1 << 100, \"floating conversions\");
         _Static_assert((i128)0xffffffffffffffffull * 0xffffffffffffffffull == ((i128)0xfffffffffffffffeull << 64) + 1, \"64x64 product\");
         struct S { char c; __int128 x; }; _Static_assert(sizeof(struct S) == 32 && _Alignof(struct S) == 16, \"member\");
         static const unsigned __int128 big = ~(unsigned __int128)0;
         __int128 f(__int128 a, unsigned long b) { return a * b + (a >> 3) - (__int128)big; }",
    );
    // `__int128` takes only `signed` / `unsigned`.
    assert!(err("long __int128 x;").contains("invalid combination"));
    assert!(err("__int128 int x;").contains("invalid combination"));
    assert!(err("__int128 __int128 x;").contains("invalid combination"));
    // Not supported (precise errors): bit-fields, case values beyond 64 bits,
    // overflow builtins on 128-bit types.
    assert!(err("struct B { __int128 x : 70; };").contains("a bit-field of type '__int128'"));
    assert!(err("int f(__int128 v) { switch (v) { case (__int128)1 << 64: return 1; } return 0; }").contains("beyond 64 bits"));
    ok("int f(__int128 v) { switch (v) { case -1: return 1; case 0x7fffffffffffffffLL: return 2; case 1 ... 9: return 3; } return 0; }");
    assert!(err("int f(__int128 a) { int r; return __builtin_add_overflow(a, 1, &r); }").contains("__int128"));
    assert!(err("int f(int a) { __int128 r; return __builtin_mul_overflow(a, a, &r); }").contains("__int128"));
}
/// GNU atomic builtins (G9): result types, the object types gcc accepts,
/// memory orders (a constant; invalid ones warn and become seq_cst), and the
/// precise errors.
#[test]
fn gnu_atomic_builtins() {
    ok_no_warnings(
        "int i; long l; char c; unsigned long long u; _Bool b; int *p; struct P { int a, b; } s, t;
         _Static_assert(sizeof(__atomic_load_n(&c, 0)) == 1 && sizeof(__atomic_fetch_add(&l, 1, 5)) == 8, \"types\");
         _Static_assert(sizeof(__atomic_compare_exchange_n(&i, &i, 1, 0, 5, 5)) == 1 && sizeof(__sync_val_compare_and_swap(&u, 1, 2)) == 8, \"types\");
         _Static_assert(__atomic_always_lock_free(8, 0) && !__atomic_always_lock_free(16, 0) && __atomic_is_lock_free(1, &c), \"lock-free\");
         void f(void) {
             __atomic_store_n(&i, __atomic_load_n(&i, __ATOMIC_ACQUIRE) + 1, __ATOMIC_RELEASE);
             int *q = __atomic_exchange_n(&p, p, __ATOMIC_SEQ_CST); (void)q;
             p = __atomic_fetch_add(&p, 4, __ATOMIC_SEQ_CST);
             __atomic_load(&s, &t, __ATOMIC_SEQ_CST); __atomic_store(&s, &t, __ATOMIC_RELAXED);
             _Bool ok = __atomic_compare_exchange(&s, &t, &s, 1, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE); (void)ok;
             b = __atomic_test_and_set(&c, __ATOMIC_SEQ_CST); __atomic_clear(&c, __ATOMIC_RELEASE);
             __atomic_thread_fence(__ATOMIC_SEQ_CST); __atomic_signal_fence(__ATOMIC_ACQUIRE);
             __sync_synchronize(); __sync_lock_release(&i); i = __sync_lock_test_and_set(&i, 1);
             l = __sync_add_and_fetch(&l, 1) + __sync_fetch_and_nand(&l, 3) + __sync_bool_compare_and_swap(&l, 1, 2);
             __atomic_store_n(&b, 1, __ATOMIC_SEQ_CST);
         }",
    );
    // Invalid orders: a warning and seq_cst.
    assert!(warn("int i; int f(void) { return __atomic_load_n(&i, __ATOMIC_RELEASE); }").contains("invalid memory model for '__atomic_load_n'"));
    assert!(warn("int i; void f(void) { __atomic_store_n(&i, 1, __ATOMIC_ACQUIRE); }").contains("invalid memory model for '__atomic_store_n'"));
    assert!(warn("int i, e; int f(void) { return __atomic_compare_exchange_n(&i, &e, 1, 0, __ATOMIC_RELAXED, __ATOMIC_SEQ_CST); }").contains("cannot be stronger"));
    assert!(warn("int i; void f(void) { __atomic_store_n(&i, 1, 9); }").contains("invalid memory model argument"));
    // Errors.
    assert!(err("void f(int i) { __atomic_load_n(i, 0); }").contains("must be a pointer"));
    assert!(err("double d; void f(void) { __atomic_fetch_add(&d, 1, 0); }").contains("incompatible with argument 1"));
    assert!(err("_Bool b; void f(void) { __atomic_fetch_add(&b, 1, 0); }").contains("incompatible with argument 1"));
    assert!(err("int *p; void f(void) { __atomic_fetch_and(&p, 1, 0); }").contains("incompatible with argument 1"));
    assert!(err("__int128 x; void f(void) { __atomic_load_n(&x, 0); }").contains("16-byte object"));
    assert!(err("struct T { char c[3]; } x, y; void f(void) { __atomic_load(&x, &y, 0); }").contains("3 bytes"));
    assert!(err("long l; int i; void f(void) { __atomic_load(&l, &i, 0); }").contains("size mismatch in argument 2"));
    assert!(err("int i; void f(void) { __atomic_load_n(&i); }").contains("too few arguments to function '__atomic_load_n'"));
    // A program's own function of that name is called.
    ok_no_warnings("int __sync_synchronize(int); int f(void) { return __sync_synchronize(1); }");
}
/// C11 `_Atomic` (G9): the qualifier and the `_Atomic(T)` specifier on
/// scalar types, what may not be atomic, and that `__STDC_NO_ATOMICS__` is
/// gone.
#[test]
fn c11_atomic_types() {
    ok_no_warnings(
        "_Atomic int a; int _Atomic b; _Atomic(long) c; _Atomic(int *) p; int *_Atomic q; _Atomic double d; _Atomic _Bool f;
         typedef _Atomic unsigned atomic_uint_t; atomic_uint_t u;
         _Static_assert(sizeof(_Atomic(char)) == 1 && sizeof(c) == 8 && _Alignof(_Atomic long long) == 8, \"layout\");
         struct S { _Atomic int n; _Atomic(short) arr[3]; };
         int g(void) { a = 1; a += 2; ++a; c--; p = &a + 0 ? 0 : 0; q++; d *= 2; f = !f; return a + (int)c + (int)d; }
         _Static_assert(!__builtin_types_compatible_p(int, _Atomic int) || 1, \"\");",
    );
    assert!(err("_Atomic(int[3]) x;").contains("_Atomic cannot be applied"));
    assert!(err("_Atomic(const int) x;").contains("_Atomic cannot be applied"));
    assert!(err("typedef int A[3]; _Atomic A x;").contains("array type"));
    assert!(err("_Atomic void *v; _Atomic void w;").contains("'void'"));
    assert!(err("_Atomic long double x;").contains("_Atomic long double"));
    assert!(err("_Atomic __int128 x;").contains("_Atomic __int128"));
    assert!(err("_Atomic(struct T { int x; }) x;").contains("_Atomic struct or union"));
}
/// G11: gcc's checks of an `asm` flag output's type (its machine mode,
/// probed with gcc 15: docs/COMPAT_AUDIT.md §33) and of `%h`, and the
/// refusals before any code is made.
#[test]
fn asm_flag_output_types_and_high_byte_operands() {
    let flag = |ty: &str| format!("typedef {ty} T; int f(int a) {{ T z; __asm__(\"testl %1, %1\" : \"=@ccz\"(z) : \"r\"(a)); return sizeof z; }}");
    for ty in [
        "_Bool", "short", "long", "int *", "enum e { E0 }", "struct { int x; }", "struct { float a, b; }", "struct { char c[4]; }", "union { float f; }",
        "union { double d; int i; }", "union { float f; char c[2]; }", "struct { int x; float f[0]; }", "struct { struct { float a, b; } in; }",
        "struct { long a : 40; }", "struct { char c; } __attribute__((aligned(8)))",
    ] {
        ok(&flag(ty));
    }
    for ty in [
        "float", "double", "long double", "struct { float f; }", "struct { double d[1]; }", "struct { char c[3]; }", "struct __attribute__((packed)) { char c; int i; }",
        "union { char c[3]; int i; }", "struct { struct { float f; } in; }", "struct { int : 0; float f; }", "struct { short s[3]; short t; }",
        "struct { float f; char c[0]; }", "struct { char c[5]; } __attribute__((aligned(8)))",
    ] {
        assert_eq!(err(&flag(ty)), "invalid type for 'asm' flag output", "{ty}");
    }
    // gcc stores 16 bytes; frcc's backends store at most 8.
    for ty in ["__int128", "struct { char c[16]; }"] {
        let e = err(&flag(ty));
        assert!(e.starts_with("an 'asm' flag output of 16 bytes") && e.ends_with("is not supported by this version of frcc"), "{ty}: {e}");
    }
    // %h: any legacy register (gcc prints `%si` for rsi), not r8-r15.
    ok("int f(int x) { __asm__(\"movb %h0, %%al\" : : \"S\"(x) : \"rax\"); return x; }");
    assert_eq!(err("void f(long x) { register long r __asm__(\"r8\") = x; __asm__ volatile(\"# %h0\" : : \"r\"(r)); }"), "extended registers have no high halves");
    // An input tied to a memory output: only that output's own object (gcc
    // takes `a[i]`, `p->x` from -O1; frcc at every level).
    let tied = |out: &str, input: &str| format!("struct s {{ int x, y; }}; int g; int f(int v, int i, struct s *p) {{ int m = 1; int a[2] = {{v, 0}}; __asm__(\"incl %0\" : \"=m\"({out}) : \"0\"({input})); return m + a[0] + p->x + g; }}");
    for (out, input) in [("m", "m"), ("m", "(int)m"), ("a[1]", "a[1]"), ("a[i]", "a[i]"), ("p->x", "p->x"), ("g", "g")] {
        let (_, msgs) = run(&tied(out, input));
        assert_eq!(msgs, vec![(Severity::Warning, "matching constraint does not allow a register".to_string())], "{out} {input}");
    }
    for (out, input) in [("m", "v"), ("a[1]", "a[0]"), ("a[i]", "a[v]"), ("p->x", "p->y"), ("m", "g"), ("m", "(int)g")] {
        assert_eq!(err(&tied(out, input)), "inconsistent operand constraints in an 'asm'", "{out} {input}");
    }
    for input in ["41", "v + 1"] {
        assert_eq!(err(&tied("m", input)), "memory input 1 is not directly addressable", "{input}");
    }
    // `asm goto` cannot leave the scope of a cleanup yet.
    let e = err("void g(int *p); int f(void) { int x __attribute__((cleanup(g))) = 1; __asm__ goto(\"jmp %l0\" :::: out); return x; out: return 0; }");
    assert_eq!(e, "'asm goto' in the scope of a variable with 'cleanup' is not supported by this version of frcc");
}

/// G12: gcc's `mode` attribute (docs/COMPAT_AUDIT.md §34), as measured
/// with gcc 15: the declared type gets the mode's type (an integer mode
/// gives the first standard type of that size with the declared
/// signedness), wherever gcc reads the attribute, and gcc's errors.
#[test]
fn mode_attribute() {
    ok_no_warnings(
        "#define SAME(a, b) __builtin_types_compatible_p(a, b)
         typedef int QI_t __attribute__((mode(QI))); typedef unsigned HI_t __attribute__((__mode__(__HI__)));
         typedef int SI_t __attribute__((mode(SI))); typedef unsigned DI_t __attribute__((mode(DI)));
         typedef int TI_t __attribute__((mode(TI))); typedef int W_t __attribute__((__mode__(__word__)));
         typedef unsigned B_t __attribute__((mode(byte))); typedef int P_t __attribute__((mode(pointer)));
         typedef int UW_t __attribute__((mode(unwind_word))); typedef unsigned C_t __attribute__((mode(libgcc_cmp_return)));
         typedef int S_t __attribute__((mode(libgcc_shift_count)));
         _Static_assert(SAME(QI_t, signed char) && SAME(HI_t, unsigned short) && SAME(SI_t, int) && SAME(DI_t, unsigned long), \"a\");
         _Static_assert(SAME(TI_t, __int128) && SAME(W_t, long) && SAME(B_t, unsigned char) && SAME(P_t, long), \"b\");
         _Static_assert(SAME(UW_t, long) && SAME(C_t, unsigned long) && SAME(S_t, long) && !SAME(W_t, long long), \"c\");
         typedef char CH_t __attribute__((mode(SI))); typedef long long LL_t __attribute__((mode(HI)));
         typedef unsigned __int128 U_t __attribute__((mode(DI))); typedef unsigned long UL_t __attribute__((mode(TI)));
         _Static_assert(SAME(CH_t, int) && SAME(LL_t, short) && SAME(U_t, unsigned long) && SAME(UL_t, unsigned __int128), \"d\");
         typedef float F1 __attribute__((mode(DF))); typedef double F2 __attribute__((mode(SF))); typedef float F3 __attribute__((mode(XF)));
         _Static_assert(SAME(F1, double) && SAME(F2, float) && SAME(F3, long double), \"e\");
         typedef int *PTR __attribute__((mode(DI))); typedef int *PTR2 __attribute__((mode(pointer)));
         _Static_assert(SAME(PTR, int *) && SAME(PTR2, int *), \"f\");
         typedef int T1; typedef T1 T2 __attribute__((mode(DI))); typedef T2 T3 __attribute__((mode(QI)));
         _Static_assert(SAME(T2, long) && SAME(T3, signed char), \"g\");
         int __attribute__((mode(QI))) c1, c2; int e1 __attribute__((mode(QI))), e2;
         __attribute__((mode(DI))) int s1; const unsigned __attribute__((mode(HI))) k = 7;
         _Static_assert(sizeof c1 == 1 && sizeof c2 == 1 && sizeof e1 == 1 && sizeof e2 == 4 && sizeof s1 == 8 && SAME(__typeof__(k), unsigned short), \"h\");
         int * __attribute__((mode(DI))) pp; int (*fp)(void) __attribute__((mode(DI)));
         _Static_assert(sizeof pp == 8 && sizeof(int __attribute__((mode(QI)))) == 1 && sizeof (int __attribute__((mode(QI)))){5} == 1, \"i\");
         struct M { char c; int a __attribute__((mode(QI))); int b __attribute__((mode(DI))); unsigned d __attribute__((mode(HI))); };
         _Static_assert(sizeof(struct M) == 24 && __builtin_offsetof(struct M, b) == 8 && __builtin_offsetof(struct M, d) == 16, \"j\");
         struct BF { int a : 7 __attribute__((mode(QI))); int b : 20 __attribute__((mode(DI))); unsigned c : 5 __attribute__((mode(HI))); };
         _Static_assert(sizeof(struct BF) == 8 && _Alignof(struct BF) == 8, \"k\");
         union U { int a __attribute__((mode(QI))); char b; };
         _Static_assert(sizeof(union U) == 1, \"l\");
         long f(long p); long f(int p __attribute__((mode(DI)))) { return p; }
         long f2(long p, signed char q); long f2(__attribute__((mode(DI))) int p, __attribute__((unused, mode(QI))) int q) { return p + q; }
         long g(int __attribute__((mode(QI)))); long g(signed char p) { return p; }
         long h(int p[2] __attribute__((mode(DI)))) { return sizeof p; }
         extern long ext; int ext __attribute__((mode(DI))) = 7;
         enum __attribute__((mode(HI))) E1 { X1, Y1 }; enum E2 { X2 = -1 } __attribute__((mode(QI)));
         enum __attribute__((mode(DI))) E3 { X3 = 0x100000000 };
         _Static_assert(sizeof(enum E1) == 2 && SAME(enum E2, signed char) && SAME(__typeof__(X2), int) && SAME(__typeof__(X3), unsigned long), \"m\");
         typedef enum __attribute__((mode(QI))) { Q = 200 } EQ; typedef enum { R = 1 } __attribute__((mode(HI))) ER;
         _Static_assert(sizeof(EQ) == 1 && (EQ)-1 > 0 && SAME(EQ, unsigned char) && SAME(ER, unsigned short), \"n\");
         _Atomic int __attribute__((mode(QI))) at; __thread int tl __attribute__((mode(DI)));
         _Static_assert(sizeof at == 1 && sizeof tl == 8, \"o\");
         int lf(void) { int l __attribute__((mode(HI))) = 70000; __auto_type x __attribute__((mode(QI))) = 300; return l + x + (int)(int __attribute__((mode(QI))))300; }
         __attribute__((mode(DI))) struct NS { int a; };
         _Static_assert(sizeof(struct NS) == 4, \"p\");",
    );
    // gcc's errors (its wording), and gcc's warning for an argument that
    // is not a name.
    let inappropriate = [
        "typedef _Bool B __attribute__((mode(SI)));",
        "typedef int T __attribute__((mode(SF)));",
        "typedef float T __attribute__((mode(SI)));",
        "typedef int T __attribute__((mode(SC)));",
        "typedef int A[2] __attribute__((mode(DI)));",
        "int __attribute__((mode(QI))) a[4];",
        "typedef struct { int a; } S __attribute__((mode(SI)));",
        "struct __attribute__((mode(SI))) S { int a; };",
        "typedef void V __attribute__((mode(SI)));",
        "int f(void) __attribute__((mode(DI)));",
        "int __attribute__((mode(QI))) f(void) { return 1; }",
        "typedef int F(void) __attribute__((mode(DI)));",
        "struct S { struct { int a; } __attribute__((mode(SI))); };",
    ];
    for src in inappropriate {
        assert!(err(src).contains("applied to inappropriate type"), "{src}: {}", err(src));
    }
    assert_eq!(err("typedef struct { int a; } S __attribute__((__mode__(__SI__)));"), "mode 'SI' applied to inappropriate type");
    assert_eq!(err("typedef int T __attribute__((mode(BOGUS)));"), "unknown machine mode 'BOGUS'");
    assert_eq!(err("typedef int T __attribute__((mode(di)));"), "unknown machine mode 'di'");
    assert_eq!(err("typedef int T __attribute__((mode(V3SI)));"), "unknown machine mode 'V3SI'");
    assert_eq!(err("typedef int T __attribute__((mode(OI)));"), "unable to emulate 'OI'");
    assert_eq!(err("typedef int T __attribute__((mode(CCZ)));"), "unable to emulate 'CCZ'");
    assert_eq!(err("typedef int T __attribute__((mode));"), "wrong number of arguments specified for 'mode' attribute");
    assert_eq!(err("typedef int *P __attribute__((mode(SI)));"), "invalid pointer mode 'SI'");
    assert_eq!(err("typedef int *P __attribute__((mode(DF)));"), "invalid pointer mode 'DF'");
    assert_eq!(any_err("int * __attribute__((mode(QI))) p;"), "invalid pointer mode 'QI'");
    assert_eq!(err("typedef enum { X } E __attribute__((mode(SF)));"), "cannot use mode 'SF' for enumerated types");
    assert_eq!(err("enum F { X }; enum F x __attribute__((mode(SF)));"), "cannot use mode 'SF' for enumerated types");
    assert_eq!(err("enum F { X }; typedef enum F G; G x __attribute__((mode(TF)));"), "cannot use mode 'TF' for enumerated types");
    assert_eq!(err("enum __attribute__((mode(SF))) E { X };"), "cannot use mode 'SF' for enumerated types");
    assert_eq!(err("enum __attribute__((mode(QI))) E { X = 1000 };"), "specified mode too small for enumerated values");
    assert_eq!(err("enum __attribute__((mode(QI))) E { X = 200, Y = -1 };"), "specified mode too small for enumerated values");
    assert_eq!(err("const int __attribute__((mode(QI))) c = 5; void f(void) { c = 1; }"), "cannot assign to a variable with const-qualified type 'const signed char'");
    assert_eq!(err("typedef int R __attribute__((mode(DI))); extern long long ext; R ext;").split(';').next().unwrap(), "conflicting types for 'ext'");
    assert!(warn("typedef int T __attribute__((mode(\"DI\"))); _Static_assert(sizeof(T) == 4, \"\");").contains("'mode' attribute ignored"));
    assert!(warn("typedef int T __attribute__((mode(8)));").contains("'mode' attribute ignored"));
    // Types frcc does not have, and what gcc keeps but frcc cannot.
    let unsupported = |src: &str, what: &str| {
        let e = err(src);
        assert!(e.contains(what) && e.contains("not supported"), "{src}: {e}");
    };
    unsupported("typedef float T __attribute__((mode(TF)));", "'__float128'");
    unsupported("typedef float T __attribute__((mode(HF)));", "'_Float16'");
    unsupported("typedef float T __attribute__((mode(BF)));", "'__bf16'");
    unsupported("typedef float T __attribute__((mode(V4SF)));", "vector mode 'V4SF'");
    unsupported("typedef int T __attribute__((mode(V4SI)));", "vector mode 'V4SI'");
    unsupported("struct S { int a : 9 __attribute__((mode(QI))); };", "a bit-field of 9 bits");
    unsupported("struct S { int a : 9 __attribute__((mode(TI))); };", "a bit-field of type '__int128'");
    unsupported("enum __attribute__((mode(QI))) E;", "without its list");
    // On a declaration of an enumerated type (not its definition) gcc
    // gives a new integer type, compatible with no other (measured).
    for src in [
        "typedef enum { X } E __attribute__((mode(QI)));",
        "__attribute__((mode(QI))) typedef enum { X } E;",
        "enum F { X }; enum F x __attribute__((mode(QI)));",
        "enum F { X }; typedef enum F G; G x __attribute__((mode(QI)));",
        "enum F { X }; typedef enum F G; typedef G H; H x __attribute__((mode(HI)));",
        "enum F { X }; int f(enum F p __attribute__((mode(QI))));",
        "enum F { X }; int n = sizeof(enum F __attribute__((mode(QI))));",
        "enum F { X }; struct S { enum F m __attribute__((mode(QI))); };",
        "enum F { X }; struct S { enum F m : 2 __attribute__((mode(QI))); };",
        "void f(void) { typedef enum { X } L; L l __attribute__((mode(DI))); }",
    ] {
        unsupported(src, "attribute 'mode' on a declaration of an enumerated type");
    }
    // A derivation, or a typedef name declared with one, is not the
    // enumerated type.
    ok_no_warnings(
        "enum F { X }; typedef enum F G; typedef G *P; P p __attribute__((mode(DI))); G *q __attribute__((mode(DI)));
         typedef enum F A[1]; int g(A a __attribute__((mode(DI))));",
    );
    // gcc checks a bit-field's width against the type as declared.
    assert!(err("struct T { int a : 40 __attribute__((mode(DI))); };").contains("exceeds the width of its type"));
}

/// G12 (docs/COMPAT_AUDIT.md §34), as measured with gcc 15: the names of
/// the enclosing function. Inside one, `__func__`, `__FUNCTION__` and
/// `__PRETTY_FUNCTION__` are a `const char[]` holding its name; outside,
/// `""`, `""` and `"top level"`, `__func__` with gcc's warning. None can
/// be declared or written through.
#[test]
fn function_name_identifiers() {
    ok_no_warnings(
        "_Static_assert(sizeof __PRETTY_FUNCTION__ == 10 && sizeof __FUNCTION__ == 1, \"top\");\n\
         const char *top = __PRETTY_FUNCTION__, *empty = __FUNCTION__;\n\
         static int inner(void) {\n\
             _Static_assert(sizeof __func__ == 6 && sizeof __FUNCTION__ == 6 && sizeof __PRETTY_FUNCTION__ == 6, \"inner\");\n\
             _Static_assert(__builtin_types_compatible_p(__typeof__(__PRETTY_FUNCTION__), const char[6]), \"type\");\n\
             _Static_assert(__builtin_types_compatible_p(__typeof__(__func__), const char[6]), \"func\");\n\
             const char (*p)[6] = &__FUNCTION__;\n\
             return (*p)[0] + __func__[1];\n\
         }\n\
         int main(void) { return inner(); }",
    );
    assert_eq!(warn("const char *t = __func__;"), "'__func__' is not defined outside of function scope");
    // Read-only, as gcc's own `const char[]` variables.
    for name in ["__func__", "__FUNCTION__", "__PRETTY_FUNCTION__"] {
        assert!(err(&format!("void f(void) {{ {name}[0] = 'a'; }}")).contains("const-qualified"), "{name}");
        assert!(warn(&format!("void f(void) {{ char *p = {name}; (void)p; }}")).contains("discards qualifiers"), "{name}");
        assert_eq!(any_err(&format!("int {name} = 1;")), format!("'{name}' names the enclosing function and cannot be declared"));
        assert_eq!(any_err(&format!("void f(int {name});")), format!("'{name}' names the enclosing function and cannot be declared"));
        assert_eq!(any_err(&format!("enum e {{ A, {name} }};")), format!("'{name}' names the enclosing function and cannot be declared"));
        assert_eq!(any_err(&format!("void f(void) {{ {name}: ; }}")), format!("'{name}' names the enclosing function and cannot be declared"));
        assert_eq!(any_err(&format!("struct s {{ int {name} : 3; }};")), format!("'{name}' names the enclosing function and cannot be declared"));
    }
    // Another identifier is still undeclared.
    assert_eq!(err("void f(void) { (void)__FUNCTION_NAME__; }"), "use of undeclared identifier '__FUNCTION_NAME__'");
}

/// G12: gcc's `transparent_union` (docs/COMPAT_AUDIT.md §34), as measured
/// with gcc 15: which declarations make a union transparent (its
/// definition; a typedef, which names a distinct duplicate), the mode
/// check with gcc's two warnings, where gcc ignores it (with its warning,
/// or without a word), the argument conversions with gcc's warning and
/// error, and what frcc refuses.
#[test]
fn transparent_union_attribute() {
    ok_no_warnings(
        "#define SAME(a, b) __builtin_types_compatible_p(a, b)
         struct a { int x; }; struct b { long y; };
         typedef union { struct a *__restrict pa; struct b *__restrict pb; } ARG __attribute__((__transparent_union__));
         typedef union { const struct a *pa; const int *pi; } CARG __attribute__((transparent_union));
         long get(ARG); int cget(const CARG);
         union in1 { int *pi; long *pl; } __attribute__((transparent_union));
         union __attribute__((transparent_union)) in2 { int *pi; long *pl; };
         union in3; union in3 { int *pi; long *pl; } __attribute__((transparent_union));
         typedef union { int *pi; long *pl; } __attribute__((transparent_union)) AB;
         __attribute__((transparent_union)) typedef union { int *pi; long *pl; } PF;
         typedef union { short s; unsigned short u; } SH __attribute__((transparent_union));
         typedef union { _Bool b; char c; } BO __attribute__((transparent_union));
         typedef union { int (*fp)(void); void *v; } FP __attribute__((transparent_union));
         typedef union { struct { float a, b; } s; long l; } FF __attribute__((transparent_union));
         typedef union { char c[8]; long l; } CA __attribute__((transparent_union));
         typedef union { __int128 i; long double ld; } IL __attribute__((transparent_union));
         typedef const union { int *pi; long *pl; } KT __attribute__((transparent_union));
         int f1(union in1); int f2(union in2); int f3(union in3); int fab(AB); int fpf(PF); int fsh(SH); int fbo(BO);
         int ffp(FP); int fff(FF); int fca(CA); int fil(IL); int fkt(KT);
         int one(void);
         union u { int *pi; long *pl; };
         typedef union u T __attribute__((transparent_union));
         typedef T T2;
         typedef union t { int *pi; long *pl; } TT __attribute__((transparent_union));
         typedef union { int *pi; long *pl; } T1, TB __attribute__((transparent_union));
         _Static_assert(!SAME(T, union u) && SAME(T, T2) && !SAME(TT, union t) && !SAME(T1, TB) && sizeof(T) == 8, \"distinct\");
         int ft(T); int ftb(TB);
         long use(void) {
             struct a A = { 1 }; struct b B = { 2 }; void *v = &B; const struct a *ca = &A; int i = 0; long l = 0; short s = -1;
             unsigned short us = 1; _Bool t = 1; struct { float a, b; } *sp = 0; ARG whole = { &A };
             return get(&A) + get(&B) + get(v) + get(0) + get(0L) + get((void *)0) + get(whole) + cget(&A) + cget(ca) + cget(&i)
                  + f1(&i) + f1(&l) + f2(&i) + f3(&l) + fab(&i) + fpf(&l) + fsh(s) + fsh(us) + fbo(t) + fbo((char)7) + ffp(one) + ffp(v)
                  + fca(5L) + fil((__int128)1) + fil(2.5L) + fkt(&i) + ft(&i) + ftb(&l) + (sp != 0) + fff(5L);
         }",
    );
    // gcc's warnings where the attribute has no effect: the mode check
    // (on a typedef, and on a union being defined), and anything that is
    // not a complete union.
    let ignored = [
        "typedef union { int i; long l; } U __attribute__((transparent_union));",
        "typedef union { float f; int i; } U __attribute__((transparent_union));",
        "typedef union { int i; int *p; } U __attribute__((transparent_union));",
        "union u; typedef union u T __attribute__((transparent_union));",
        "typedef union { int *p; } *T __attribute__((transparent_union));",
        "struct s { int *p; } __attribute__((transparent_union));",
        "typedef struct { int *p; } S __attribute__((transparent_union));",
        "int x __attribute__((transparent_union));",
        "union u { int *pi; long *pl; }; int f(union u x __attribute__((transparent_union)));",
        "struct s { union { int *pi; long *pl; } m __attribute__((transparent_union)); };",
        "int f(void) __attribute__((transparent_union));",
        "enum __attribute__((transparent_union)) e { A };",
    ];
    for src in ignored {
        assert_eq!(warnings(src), ["'transparent_union' attribute ignored"], "{src}");
    }
    // Once in a function definition too (its parameter list used to be
    // analyzed twice).
    assert_eq!(
        warnings("union u { int *pi; long *pl; }; int f(union u x __attribute__((transparent_union))) { return *x.pi; }"),
        ["'transparent_union' attribute ignored"]
    );
    assert_eq!(warnings("int f(int x __attribute__((mode(\"DI\")))) { return x; }"), ["'mode' attribute ignored"]);
    // A struct defined in the parameter list of a definition has one type.
    ok("int f(struct s { int a; } x) { return x.a; } int g(struct t { long b; } *p) { return p ? (int)p->b : 0; }");
    for src in ["union u { int i; long l; } __attribute__((transparent_union));", "union __attribute__((transparent_union)) u { int i; long l; };"] {
        assert_eq!(warnings(src), ["union cannot be made transparent"], "{src}");
    }
    // Ignored without a word: on a union named without its definition,
    // and before the keyword when nothing is declared.
    for src in [
        "union __attribute__((transparent_union)) u; union u { int *pi; long *pl; }; int f(union u); int g(void) { int i; return f(&i); }",
        "union u { int *pi; long *pl; }; int f(union __attribute__((transparent_union)) u x); int g(void) { int i; return f(&i); }",
        "__attribute__((transparent_union)) union u { int *pi; long *pl; }; int f(union u); int g(void) { int i; return f(&i); }",
    ] {
        assert!(err(src).starts_with("incompatible types passing argument"), "{src}: {}", err(src));
        let (_, msgs) = run(src);
        assert!(!msgs.iter().any(|(s, _)| *s == Severity::Warning), "{src}: {msgs:?}");
    }
    // Only a typedef's duplicate is transparent, not the union it copies.
    assert!(err("union u { int *pi; long *pl; }; typedef union u T __attribute__((transparent_union)); int g(union u); int h(void) { int i; return g(&i); }")
        .starts_with("incompatible types passing argument"));
    assert!(err("typedef union { int *pi; long *pl; } T1, T2 __attribute__((transparent_union)); int g(T1); int h(void) { int i; return g(&i); }")
        .starts_with("incompatible types passing argument"));
    // The argument conversions: gcc's warning for a member whose target
    // lacks qualifiers of the argument's, gcc's error for no member; only
    // arguments convert (not initializers, assignments, returns).
    let tdef = "typedef union { int *pi; long *pl; } T __attribute__((transparent_union)); int f(T); ";
    assert_eq!(warnings(&format!("{tdef}int g(void) {{ const int c = 1; return f(&c); }}")), ["passing argument 1 of 'f' discards 'const' qualifier from pointer target type"]);
    assert_eq!(
        warnings("typedef union { int *pi; volatile int *vp; } T __attribute__((transparent_union)); int f(T); int g(void) { const volatile int c = 1; return f(&c); }"),
        ["passing argument 1 of 'f' discards 'const volatile' qualifier from pointer target type"]
    );
    assert!(warnings("typedef union { int *pi; const int *cp; } T __attribute__((transparent_union)); int f(T); int g(void) { const int c = 1; return f(&c); }").is_empty());
    assert_eq!(err(&format!("{tdef}int g(void) {{ short s; return f(&s); }}")), "incompatible type for argument 1 of 'f'");
    assert_eq!(err(&format!("{tdef}int g(void) {{ return f(1.5); }}")), "incompatible type for argument 1 of 'f'");
    assert_eq!(err(&format!("{tdef}int (*fp)(T); int g(void) {{ long *x = 0; return fp(x) + fp(1.5); }}")), "incompatible type for argument 1 of 'fp'");
    assert_eq!(err("typedef union { int i; unsigned u; } U __attribute__((transparent_union)); int f(U); int g(long l) { return f(l); }"), "incompatible type for argument 1 of 'f'");
    assert!(err(&format!("{tdef}int g(void) {{ int i; T t = &i; return 0; }}")).contains("incompatible type"));
    assert!(err(&format!("{tdef}int g(void) {{ int i; T t; t = &i; return 0; }}")).contains("incompatible types assigning"));
    assert!(err(&format!("{tdef}T g(int *p) {{ return p; }}")).contains("incompatible types returning"));
    assert_eq!(err("typedef union { int *pi; long *pl; } T __attribute__((transparent_union(1)));"), "wrong number of arguments specified for 'transparent_union' attribute");
    // The typedef's qualifiers stay (gcc: "assignment of member 'pi' in
    // read-only object").
    assert!(err("typedef const union { int *pi; long *pl; } T __attribute__((transparent_union)); void g(void) { T t = { 0 }; t.pi = 0; }").contains("const-qualified"));
    // What frcc refuses: gcc gives a bit-field member the mode of its
    // width, and a union of no integer mode's size may have a smaller
    // first member; a call outside a function.
    let unsupported = |src: &str, what: &str| {
        let e = err(src);
        assert!(e.contains(what) && e.contains("not supported"), "{src}: {e}");
    };
    unsupported("typedef union { long a : 64; int *p; } U __attribute__((transparent_union));", "with a bit-field member");
    unsupported("typedef union { int : 32; int *p; long l; } U __attribute__((transparent_union));", "with a bit-field member");
    unsupported("typedef union { char a[3]; char b[5]; } U __attribute__((transparent_union));", "a union of 5 bytes");
    unsupported(&format!("{tdef}static int i; int k = sizeof(f(&i));"), "a transparent union argument outside a function");
    unsupported("union u { int *pi; }; int g(void *p) { return sizeof((union u __attribute__((transparent_union)))p); }", "on a type name");
}

/// Found in G12: `sizeof (T){…}` and `_Alignof (T){…}` take the compound
/// literal (and its postfix operators) as their operand, as gcc does.
#[test]
fn sizeof_of_a_compound_literal() {
    ok_no_warnings(
        "struct P { char c; long l; };
         _Static_assert(sizeof (int){5} == 4 && sizeof (int[3]){1, 2, 3} == 12 && sizeof (int[3]){1, 2, 3}[1] == 4, \"a\");
         _Static_assert(sizeof (struct P){1, 2}.c == 1 && _Alignof (long){5} == 8 && __alignof__ (struct P){0} == 8, \"b\");
         unsigned long f(void) { return sizeof (char[7]){0} + sizeof(int); }",
    );
}

#[test]
fn complex_types() {
    // G13: sizes and alignments of the SysV complex types; plain `_Complex`
    // is `_Complex double`; `__complex__` is gcc's spelling.
    ok_no_warnings(
        "_Static_assert(sizeof(_Complex float) == 8 && _Alignof(_Complex float) == 4, \"f\");
         _Static_assert(sizeof(_Complex double) == 16 && _Alignof(_Complex double) == 8, \"d\");
         _Static_assert(sizeof(_Complex long double) == 32 && _Alignof(_Complex long double) == 16, \"ld\");
         _Static_assert(sizeof(_Complex) == 16 && sizeof(__complex__ float) == 8, \"plain\");
         _Static_assert(sizeof(1.0if) == 8 && sizeof(2.0i) == 16 && sizeof(3.0il) == 32, \"literals\");",
    );
    // The usual arithmetic conversions: the complex type of the common real type.
    ok_no_warnings(
        "_Static_assert(sizeof(1 + (_Complex float)0) == 8, \"int\");
         _Static_assert(sizeof(1.0 + (_Complex float)0) == 16, \"double\");
         _Static_assert(sizeof((_Complex double)0 * 1.0L) == 32, \"ld\");
         _Static_assert(sizeof(__real__ (_Complex long double)0) == 16 && sizeof(__imag__ 1.0if) == 4, \"parts\");",
    );
    // Operators, conversions, parts as lvalues, the library functions.
    ok_no_warnings(
        "double creal(_Complex double); float cimagf(_Complex float); _Complex double conj(_Complex double);
         double f(_Complex double z, _Complex float w, double x) {
           _Complex double a = z * w + x / z - 2.0i;
           a += 1; a *= w; a /= 3; ++a; a--;
           __real__ a = 5; __real__ x += 1;
           int i = a; _Bool b = a; float g = w;
           if (a && !w || z == w || a != 1.0) i++;
           return creal(~a) + cimagf(w) + creal(conj(z)) + i + b + g + __imag__ x;
         }",
    );
    ok_no_warnings("_Complex double z = 1.0 + 2.0i; _Complex float w = 3; double d = 2.0i * 3.0 + 4.0i / 2; _Complex double p = 2.0 * (1.0 + 2.0i) - 1;");
    ok_no_warnings("_Complex double f(void) { return __builtin_complex(1.0, 2.0); } int c = __builtin_constant_p(1.0i);");
    // Errors (gcc's wording where it has one).
    assert!(err("int f(_Complex double z) { return z < 1; }").contains("invalid operands"));
    assert!(err("int f(_Complex double z) { return z % 2; }").contains("invalid operands"));
    assert!(err("int f(_Complex double z) { return (int)z << 1 | (z & 1); }").contains("invalid operands"));
    assert!(err("void *f(_Complex double z) { return (void *)z; }").contains("pointer and complex"));
    assert!(err("_Complex double f(void) { return __builtin_complex(1, 2.0); }").contains("operand not of real binary floating-point type"));
    assert!(err("_Complex double f(void) { return __builtin_complex(1.0f, 2.0); }").contains("operands of different types"));
    assert!(err("int f(int *p) { return __real__ p; }").contains("wrong type argument to __real__"));
    // As in gcc, `__imag__` of a real operand is the value 0, not an lvalue.
    assert!(err("void f(double x) { __imag__ x = 0; }").contains("not assignable"));
    assert!(err("_Complex _Bool b;").contains("invalid combination"));
    assert!(err("_Complex void v;").contains("invalid combination"));
    // Not implemented: a precise E0900 each.
    assert!(err("_Complex long l;").contains("complex integer types"));
    assert!(err("int f(void) { return __imag__ 2i; }").contains("imaginary integer constants"));
    assert!(err("_Atomic _Complex double z;").contains("_Atomic complex"));
    assert!(any_err("_Imaginary double z;").contains("_Imaginary"));
    assert!(err("_Atomic double x; void f(_Complex double z) { x += z; }").contains("_Atomic object"));
    // Stage C2: `_Complex long double` results (`%st0`, `%st1`), and the
    // `__mulxc3` / `__divxc3` products and quotients that return one.
    ok_no_warnings("_Complex long double cexpl(_Complex long double); _Complex long double f(_Complex long double z, long double x) { z = z + x * z - z / x; z *= 2; return cexpl(z); }");
    ok_no_warnings("_Complex long double f(_Complex long double z, _Complex double w) { z = z * z; z = 1 / z; z /= w; return z * w; }");
    // gcc folds a constant complex product or quotient with correct
    // rounding (MPC); frcc does not reproduce that.
    assert!(err("_Complex double z = (1.0 + 2.0i) * (3.0 + 4.0i);").contains("constant folding of a complex multiplication"));
    assert!(err("_Complex double z = 1.0 / (1.0 + 2.0i);").contains("constant folding of a complex multiplication"));
    // …but inside a function the product is computed at run time.
    ok_no_warnings("_Complex double f(void) { _Complex double z = (1.0 + 2.0i) * (3.0 + 4.0i); return z; }");
}

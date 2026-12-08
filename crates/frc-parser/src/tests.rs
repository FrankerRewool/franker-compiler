use crate::parse_translation_unit;
use frc_ast::{dump_tu, Interner};
use frc_diagnostics::{Diagnostics, SourceMap};
use frc_preprocessor::{preprocess_str, Options};

fn parse(src: &str) -> (String, Vec<String>) {
    let mut sm = SourceMap::new();
    let mut d = Diagnostics::new();
    let opts = Options::new();
    let toks = preprocess_str(&mut sm, &mut d, &opts, "t.c", src);
    let mut interner = Interner::new();
    let tu = parse_translation_unit(&toks, &sm, &mut d, &mut interner);
    let dump = dump_tu(&tu, &interner);
    let msgs = d.iter().map(|x| format!("{}: {}", sm.location_string(x.span.unwrap()), x.message)).collect();
    (dump.trim_end().to_string(), msgs)
}

fn ok(src: &str) -> String {
    let (d, msgs) = parse(src);
    assert!(msgs.is_empty(), "unexpected diagnostics: {msgs:?}\n{d}");
    d
}

fn errs(src: &str) -> Vec<String> {
    let (_, msgs) = parse(src);
    assert!(!msgs.is_empty(), "expected errors for {src:?}");
    msgs
}

#[test]
fn simple_function() {
    assert_eq!(ok("int main(void) { return 0; }"), "(fn int main:() {(return 0)})");
    assert_eq!(ok("int f() { }"), "(fn int f:(?) {})");
}

#[test]
fn declarators() {
    assert_eq!(ok("int *a[10];"), "(decl int a:[10]*)");
    assert_eq!(ok("int (*a)[10];"), "(decl int a:*[10])");
    assert_eq!(ok("int (*fp)(int, char *);"), "(decl int fp:*(int _, char _:*))");
    assert_eq!(ok("int *const *volatile p;"), "(decl int p:*(volatile)*(const))");
    assert_eq!(ok("char *(*(*x)[3])(void);"), "(decl char x:*[3]*()*)");
    assert_eq!(ok("void f(int a, int (*cb)(void), ...);"), "(decl void f:(int a, int cb:*(), ...))");
    assert_eq!(ok("int a, *b, c[2][3];"), "(decl int a b:* c:[2][3])");
    assert_eq!(ok("void g(int n, int arr[static n]);"), "(decl void g:(int n, int arr:[static n]))");
    assert_eq!(ok("int x = 1, y = x + 1;"), "(decl int (x = 1) (y = (+ x 1)))");
}

#[test]
fn specifiers() {
    assert_eq!(ok("static const unsigned long long int x;"), "(decl static const unsigned long long int x)");
    assert_eq!(ok("extern _Thread_local int t;"), "(decl extern _Thread_local int t)");
    assert_eq!(ok("inline _Noreturn void die(void);"), "(decl inline _Noreturn void die:())");
    assert_eq!(ok("typedef unsigned int u32; u32 v;"), "(decl typedef unsigned int u32)\n(decl u32 v)");
}

/// G10: the thread storage specifiers, with gcc's ordering rules (C11
/// `_Thread_local` anywhere among the specifiers, GNU `__thread` only after
/// `static`/`extern`) and wording.
#[test]
fn thread_specifiers() {
    assert_eq!(ok("__thread int a;"), "(decl __thread int a)");
    assert_eq!(ok("static __thread int b;"), "(decl static __thread int b)");
    assert_eq!(ok("extern __thread int c;"), "(decl extern __thread int c)");
    assert_eq!(ok("_Thread_local static int d;"), "(decl static _Thread_local int d)");
    assert_eq!(ok("_Thread_local extern int e;"), "(decl extern _Thread_local int e)");
    assert_eq!(ok("static _Thread_local int f;"), "(decl static _Thread_local int f)");
    assert_eq!(ok("void g(void) { static __thread int x; }"), "(fn void g:() {(decl static __thread int x)})");
    let first = |src: &str| errs(src)[0].clone();
    assert!(first("__thread static int x;").contains("'__thread' before 'static'"));
    assert!(first("__thread extern int x;").contains("'__thread' before 'extern'"));
    assert!(first("__thread _Thread_local int x;").contains("duplicate '_Thread_local' or '__thread'"));
    assert!(first("__thread __thread int x;").contains("duplicate '_Thread_local' or '__thread'"));
    assert!(first("_Thread_local _Thread_local int x;").contains("duplicate '_Thread_local' or '__thread'"));
    assert!(first("typedef __thread int T;").contains("'__thread' used with 'typedef'"));
    assert!(first("__thread typedef int T;").contains("'__thread' used with 'typedef'"));
    assert!(first("register _Thread_local int r;").contains("'_Thread_local' used with 'register'"));
    assert!(first("auto __thread int x;").contains("'__thread' used with 'auto'"));
    assert!(first("void p(__thread int x);").contains("'__thread' specified for a parameter"));
    // No specifier of storage starts a type name (an error, as for `static`).
    assert!(!errs("int s = sizeof(_Thread_local int);").is_empty());
    assert!(!errs("int s = sizeof(__thread int);").is_empty());
    assert!(!errs("int s = (__thread int)1;").is_empty());
    assert!(first("struct S { __thread int x; };").contains("__thread"));
}

#[test]
fn typedef_scoping_and_shadowing() {
    // Inside the block, T is a variable, so `T * x` is multiplication.
    assert_eq!(
        ok("typedef int T; void f(void) { int T; T * x; } T * y;"),
        "(decl typedef int T)\n(fn void f:() {(decl int T) (expr (* T x))})\n(decl T y:*)"
    );
    // A parameter named like a typedef shadows it in the body.
    assert_eq!(ok("typedef int T; void f(int T) { T = 1; }"), "(decl typedef int T)\n(fn void f:(int T) {(expr (= T 1))})");
}

#[test]
fn structs_unions_enums() {
    assert_eq!(
        ok("struct P { int x, y; unsigned f : 3; }; struct P p; union U { int i; float f; } u;"),
        "(decl (struct P { (int x y); (unsigned f:3); }))\n(decl (struct P) p)\n(decl (union U { (int i); (float f); }) u)"
    );
    assert_eq!(ok("enum E { A, B = 5, C }; enum E e = B;"), "(decl (enum E { A B=5 C }))\n(decl (enum E) (e = B))");
    assert_eq!(ok("struct { int a; } anon;"), "(decl (struct { (int a); }) anon)");
    assert_eq!(ok("typedef struct Node { struct Node *next; } Node;"), "(decl typedef (struct Node { ((struct Node) next:*); }) Node)");
}

#[test]
fn expressions_precedence() {
    assert_eq!(ok("int x = 1 + 2 * 3 - 4 / 2 % 3;"), "(decl int (x = (- (+ 1 (* 2 3)) (% (/ 4 2) 3))))");
    assert_eq!(ok("int x = a || b && c | d ^ e & f == g < h << i + j * k;"), "(decl int (x = (|| a (&& b (| c (^ d (& e (== f (< g (<< h (+ i (* j k))))))))))))");
    assert_eq!(ok("int x = a = b += c ? d : e;"), "(decl int (x = (= a (+= b (?: c d e)))))");
    assert_eq!(ok("int x = -a++ + ++b;"), "(decl int (x = (+ (- (post++ a)) (++pre b))))");
    assert_eq!(ok("int x = *p->q[1].r;"), "(decl int (x = (* (. (index (-> p q) 1) r))))");
    assert_eq!(ok("int x = f(1, g(2), 3);"), "(decl int (x = (call f 1 (call g 2) 3)))");
    assert_eq!(ok("int x = (a, b), y;"), "(decl int (x = (, a b)) y)");
    assert_eq!(ok("int x = sizeof x + sizeof(int) + sizeof(x) + _Alignof(long);"), "(decl int (x = (+ (+ (+ (sizeof x) (sizeof-type int)) (sizeof x)) (alignof long))))");
    assert_eq!(ok("typedef int T; int x = sizeof(T) + sizeof (T*) + (T)1.5;"), "(decl typedef int T)\n(decl int (x = (+ (+ (sizeof-type T) (sizeof-type T _:*)) (cast T 1.5))))");
    assert_eq!(ok("int x = (int)(char)-1;"), "(decl int (x = (cast int (cast char (- 1)))))");
    assert_eq!(ok("int x = !~-+a;"), "(decl int (x = (! (~ (- (+ a))))))");
    assert_eq!(ok("int x = a ? b : c ? d : e;"), "(decl int (x = (?: a b (?: c d e))))");
}

#[test]
fn literals() {
    assert_eq!(ok("int x = 10u + 0x10L + 'a' + 077ULL;"), "(decl int (x = (+ (+ (+ 10u 16l) '97') 63ull)))");
    assert_eq!(ok("double d = 1.5e2;"), "(decl double (d = 150.0))");
    assert_eq!(ok("char *s = \"ab\" \"cd\" \"\\n\";"), "(decl char (s:* = \"abcd\\n\"))");
    assert_eq!(ok("int *p = (int[]){1, 2};"), "(decl int (p:* = (compound int _:[] {1, 2})))");
}

#[test]
fn initializers() {
    assert_eq!(ok("int a[3] = {1, 2, 3};"), "(decl int (a:[3] = {1, 2, 3}))");
    assert_eq!(ok("int a[] = {[2] = 5, [0] = 1,};"), "(decl int (a:[] = {[2]=5, [0]=1}))");
    assert_eq!(ok("struct P p = {.x = 1, .y = {2, 3}};"), "(decl (struct P) (p = {.x=1, .y={2, 3}}))");
    assert_eq!(ok("int m[2][2] = {{1,2},{3,4}};"), "(decl int (m:[2][2] = {{1, 2}, {3, 4}}))");
}

#[test]
fn statements() {
    assert_eq!(
        ok("void f(int n) { int i; for (i = 0; i < n; i++) { if (i == 2) continue; else if (i > 5) break; } while (n) n--; do n++; while (0); }"),
        "(fn void f:(int n) {(decl int i) (for (= i 0) (< i n) (post++ i) {(if (== i 2) (continue) (if (> i 5) (break)))}) (while n (expr (post-- n))) (do (expr (post++ n)) 0)})"
    );
    assert_eq!(ok("void f(void) { for (int i = 0;;) ; }"), "(fn void f:() {(for (decl int (i = 0)) _ _ (;))})");
    assert_eq!(
        ok("int f(int x) { switch (x) { case 1: return 1; case 2: case 3: return 2; default: break; } return 0; }"),
        "(fn int f:(int x) {(switch x {(case 1 (return 1)) (case 2 (case 3 (return 2))) (default (break))}) (return 0)})"
    );
    assert_eq!(ok("void f(void) { top: goto top; }"), "(fn void f:() {(label top (goto top))})");
    assert_eq!(ok("void f(void) { ; {} }"), "(fn void f:() {(;) {}})");
    assert_eq!(ok("void f(void) { if (a) if (b) x; else y; }"), "(fn void f:() {(if a (if b (expr x) (expr y)))})");
}

#[test]
fn static_assert_and_misc() {
    assert_eq!(ok("_Static_assert(1, \"ok\"); void f(void) { _Static_assert(2 > 1, \"m\"); }"), "(static_assert 1)\n(fn void f:() {(static_assert)})");
    assert_eq!(ok("int main(void) { int a[3]; a[0] = 1; return a[0]; }"), "(fn int main:() {(decl int a:[3]) (expr (= (index a 0) 1)) (return (index a 0))})");
}

#[test]
fn error_recovery_reports_once_and_continues() {
    let (dump, msgs) = parse("int f(void) { int x = ; int y = 2; return y; } int g(void) { return 1; }");
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].contains("expected expression"), "{msgs:?}");
    // The rest of the function and the next function still parse.
    assert!(dump.contains("(decl int (y = 2))"), "{dump}");
    assert!(dump.contains("(fn int g:() {(return 1)})"), "{dump}");
}

#[test]
fn error_recovery_in_block_items() {
    let (dump, msgs) = parse("int f(void) { foo bar; return 1; }");
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(dump.contains("(return 1)"));
    let (dump, msgs) = parse("int f(void) { if (x { return 1; } return 2; } int h;");
    assert!(!msgs.is_empty());
    assert!(dump.contains("(decl int h)"), "{dump}");
}

#[test]
fn various_errors() {
    assert_eq!(ok("int;"), "(decl int)"); // syntactically valid; sema warns
    assert!(errs("x = 1;")[0].contains("expected declaration specifiers"));
    assert!(errs("int f(a, b) { }")[0].contains("K&R"));
    assert!(errs("int f(int a) int b; { }")[0].contains("K&R"));
    assert!(errs("static extern int x;")[0].contains("multiple storage classes"));
    assert!(errs("typedef int T = 1;")[0].contains("illegal initializer"));
    assert!(errs("int main(void) { return 0;")[0].contains("unterminated compound"));
    assert!(errs("int main(void) { else; }")[0].contains("'else' without"));
    assert!(errs("int x = _Generic(1, int: 2);")[0].contains("_Generic"));
    assert!(errs("enum E {};")[0].contains("empty enum"));
    assert!(errs("int x = 99999999999999999999;")[0].contains("too large"));
    assert!(errs("int f(static int x);")[0].contains("storage class"));
}

#[test]
fn eof_error_points_at_last_token() {
    let msgs = errs("int x = 1");
    assert!(msgs[0].starts_with("t.c:1:9:"), "{msgs:?}");
}

#[test]
fn stray_semicolon_warns() {
    let (dump, msgs) = parse("int x;;");
    assert_eq!(dump, "(decl int x)");
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].contains("extra ';'"));
}

// --- nesting limit ----------------------------------------------------------

/// Deep inputs are parsed on a thread with the stack the driver gives a
/// compiler thread (test threads have 2 MiB).
fn on_compiler_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new().stack_size(64 << 20).spawn(f).unwrap().join().unwrap()
}

/// One program per way of nesting, `n` levels deep.
fn nesting_shapes(n: usize) -> Vec<(&'static str, String)> {
    let rep = |s: &str, n: usize| s.repeat(n);
    let join = |s: &str, sep: &str, n: usize| vec![s; n].join(sep);
    vec![
        ("parens", format!("int f(int x){{return {}x{};}}", rep("(", n), rep(")", n))),
        ("unary minus", format!("int f(int x){{return {}x;}}", rep("- ", n))),
        ("not", format!("int f(int x){{return {}x;}}", rep("!", n))),
        ("pre-increment", format!("int f(int x){{return {}x;}}", rep("++ ", n))),
        ("sizeof", format!("int f(int x){{return {}x;}}", rep("sizeof ", n))),
        ("cast", format!("int f(int x){{return {}x;}}", rep("(int)", n))),
        ("left-deep binary", format!("int f(int x){{return {};}}", join("x", "+", n))),
        ("right-deep binary", format!("int f(int x){{return {}x{};}}", rep("x+(", n), rep(")", n))),
        ("logical and", format!("int f(int x){{return {};}}", join("x", "&&", n))),
        ("assignment", format!("int f(int x){{return {}1;}}", rep("x=", n))),
        ("conditional", format!("int f(int x){{return {}2;}}", rep("x?1:", n))),
        ("conditional middle", format!("int f(int x){{return {}2{};}}", rep("x?", n), rep(":3", n))),
        ("comma", format!("int f(int x){{return ({});}}", join("x", ",", n))),
        ("member", format!("int f(struct S*p){{return p{}->v;}}", rep("->n", n))),
        ("index", format!("int f(int *x){{return x{};}}", rep("[0]", n))),
        ("nested index", format!("int f(int *x){{return x{}[0]{};}}", rep("[x", n), rep("]", n))),
        ("call chain", format!("int f(int x){{return g{};}}", rep("()", n))),
        ("nested call", format!("int f(int x){{return {}x{};}}", rep("g(", n), rep(")", n))),
        ("post-increment", format!("int f(int x){{return x{};}}", rep("++", n))),
        ("blocks", format!("int f(int x){{{}x++;{}return x;}}", rep("{", n), rep("}", n))),
        ("if", format!("int f(int x){{{}x++; return x;}}", rep("if(x)", n))),
        ("else if", format!("int f(int x){{{}x=0; return x;}}", rep("if(x)x++; else ", n))),
        ("while", format!("int f(int x){{{}x--; return x;}}", rep("while(x)", n))),
        ("for", format!("int f(int x){{{}x--; return x;}}", rep("for(;;)", n))),
        ("do", format!("int f(int x){{{}x--;{} return x;}}", rep("do ", n), rep("while(x);", n))),
        ("switch", format!("int f(int x){{{}x--; return x;}}", rep("switch(x)", n))),
        ("case labels", format!("int f(int x){{switch(x){{{}x=1;}} return x;}}", rep("case 1: ", n))),
        ("labels", format!("int f(int x){{{}x=1; return x;}}", rep("l: ", n))),
        ("pointers", format!("int {}p;", rep("*", n))),
        ("arrays", format!("int a{};", rep("[1]", n))),
        ("declarator parens", format!("int {}p{};", rep("(", n), rep(")", n))),
        ("function pointers", format!("int {}p{};", rep("(*", n), rep(")(void)", n))),
        ("parameter lists", format!("int f{}(int x){};", rep("(int (*)", n), rep(")", n))),
        ("initializer", format!("int a = {}1{};", rep("{", n), rep("}", n))),
        ("structs", format!("{}int x;{}", rep("struct{", n), rep("}m;", n))),
        ("compound literal", format!("int f(int x){{return {}x{};}}", rep("(int){", n), rep("}", n))),
        ("array size", format!("int a[{}1{}];", rep("sizeof(int[", n), rep("])", n))),
    ]
}

#[test]
fn nesting_below_the_limit_is_accepted() {
    // Every shape costs at most two levels per repetition.
    let n = crate::MAX_NESTING_DEPTH as usize / 2 - 50;
    on_compiler_stack(move || {
        for (what, src) in nesting_shapes(n) {
            let (_, msgs) = parse(&src);
            assert!(msgs.is_empty(), "{what} x {n}: {:?}", &msgs[..msgs.len().min(3)]);
        }
    });
}

#[test]
fn nesting_beyond_the_limit_is_an_error_not_a_stack_overflow() {
    // Far more levels than any stack could hold if they were recursed into.
    for n in [crate::MAX_NESTING_DEPTH as usize + 100, 200_000] {
        on_compiler_stack(move || {
            for (what, src) in nesting_shapes(n) {
                let (_, msgs) = parse(&src);
                assert_eq!(msgs.len(), 1, "{what} x {n}: {:?}", &msgs[..msgs.len().min(3)]);
                assert!(msgs[0].contains("nesting is too deep here (the limit is 2048 levels)") || msgs[0].contains("declarator is too complex"), "{what} x {n}: {}", msgs[0]);
            }
        });
    }
}

#[test]
fn the_nesting_limit_counts_tree_levels_of_chains() {
    // A left-deep chain does not recurse in the parser, but the tree it
    // builds is as deep as the chain is long.
    let chain = |n: usize| format!("int f(int x){{return {};}}", vec!["x"; n].join("+"));
    let limit = crate::MAX_NESTING_DEPTH as usize;
    on_compiler_stack(move || {
        assert!(parse(&chain(limit - 16)).1.is_empty());
        assert_eq!(parse(&chain(limit + 16)).1.len(), 1);
        // The length of the chain adds to the depth it starts at ...
        let nested = |blocks: usize, terms: usize| format!("int f(int x){{{}return {};{}}}", "{".repeat(blocks), vec!["x"; terms].join("+"), "}".repeat(blocks));
        assert!(parse(&nested(limit / 2, limit / 2 - 16)).1.is_empty());
        assert_eq!(parse(&nested(limit / 2, limit / 2 + 16)).1.len(), 1);
        // ... and to the depth of its first operand.
        let first = |parens: usize, terms: usize| format!("int f(int x){{return {}x{}{};}}", "(".repeat(parens), ")".repeat(parens), "+x".repeat(terms));
        assert!(parse(&first(limit / 2, limit / 2 - 16)).1.is_empty());
        assert_eq!(parse(&first(limit / 2, limit / 2 + 16)).1.len(), 1);
        // Long but flat code is not nested: no limit applies.
        let flat = format!("int f(int x){{{}return x;}}", "x = x + 1; ".repeat(20_000));
        assert!(parse(&flat).1.is_empty());
        let many = "int g(int x){return (x);}\n".repeat(5_000);
        assert!(parse(&many).1.is_empty());
    });
}

#[test]
fn parsing_stops_at_the_nesting_limit() {
    on_compiler_stack(|| {
        // The functions before the error are kept, nothing after it is
        // parsed (and nothing after it is reported).
        let src = format!("int a(void){{return 1;}}\nint b(void){{return {}1{};}}\nint c(void){{return +;}}\n", "(".repeat(5000), ")".repeat(5000));
        let (dump, msgs) = parse(&src);
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].starts_with("t.c:2:"), "{}", msgs[0]);
        assert!(dump.starts_with("(fn int a:() {(return 1)})"), "{}", &dump[..dump.len().min(80)]);
        assert!(!dump.contains("int c"));
    });
}

/// GNU expressions of docs/COMPAT_AUDIT.md G6: the syntax and its AST.
#[test]
fn gnu_expression_syntax() {
    assert_eq!(ok("typeof(1 + 2) x;"), "(decl (typeof (+ 1 2)) x)");
    assert_eq!(ok("__typeof__(x) y; int x;").lines().next().unwrap(), "(decl (typeof x) y)");
    assert!(ok("__typeof(int *) p;").starts_with("(decl (typeof "));
    assert_eq!(ok("void f(void) { __auto_type a = 1; }"), "(fn void f:(void) {(decl __auto_type (a = 1))})".replace("(void)", "()"));
    // `({ ... })` is an expression, also as an operand and a statement.
    assert!(ok("int f(void) { return ({ int a = 1; a; }) + 1; }").contains("(stmt-expr {"));
    assert!(ok("void f(void) { ({ g(); }); }").contains("(expr (stmt-expr {"));
    // `x ?: y`.
    assert_eq!(ok("int f(int a, int b) { return a ?: b; }"), "(fn int f:(int a, int b) {(return (?: a _ b))})");
    assert_eq!(ok("int f(int a, int b, int c) { return a ?: b ?: c; }"), "(fn int f:(int a, int b, int c) {(return (?: a _ (?: b _ c)))})");
    // Ranges.
    assert!(ok("void f(int x) { switch (x) { case 1 ... 3: break; } }").contains("(case 1 ... 3 "));
    assert!(ok("int a[8] = { [0 ... 3] = 1, [5] = 2 };").contains("[0 ... 3]=1"));
    // Labels as values and computed goto.
    let d = ok("void f(void *p) { p = &&done; goto *p; done: ; }");
    assert!(d.contains("(&& done)") && d.contains("(goto* p)"), "{d}");
    // `&&` stays the binary operator between operands.
    assert_eq!(ok("int f(int a, int b) { return a && b; }"), "(fn int f:(int a, int b) {(return (&& a b))})");
    // A cast of a parenthesized `typeof`.
    assert!(ok("int f(long l) { return (typeof(int))l; }").contains("(cast "));
}

/// G11: an `asm` label comes right after the declarator, before its
/// attributes; after them gcc 15.2 refuses it (measured, every form).
#[test]
fn asm_label_comes_before_the_declarators_attributes() {
    for src in [
        "int x __asm__(\"y\") __attribute__((used)) = 1;",
        "extern int foo(int) __asm__(\"bar\") __attribute__((nothrow));",
        "int a __asm__(\"aa\"), b __asm__(\"bb\") __attribute__((used));",
        "__attribute__((used)) int c __asm__(\"cc\");",
        "int (__attribute__((unused)) *p) __asm__(\"pp\");",
        "void t(void) { extern int z __asm__(\"zz\") __attribute__((used)); }",
    ] {
        ok(src);
    }
    for (src, msg) in [
        ("int x __attribute__((used)) __asm__(\"y\") = 1;", "t.c:1:29: expected ',' or ';' before '__asm__'"),
        ("extern int foo(int) __attribute__((nothrow)) __asm__(\"bar\");", "t.c:1:46: expected ',' or ';' before '__asm__'"),
        ("int a __asm__(\"aa\"), b __attribute__((used)) asm(\"bb\");", "t.c:1:46: expected ',' or ';' before 'asm'"),
        ("void t(void) { extern int z __attribute__((used)) __asm__(\"zz\"); }", "t.c:1:51: expected ',' or ';' before '__asm__'"),
        ("int x __attribute__((used)) __attribute__((unused)) __asm(\"y\");", "t.c:1:53: expected ',' or ';' before '__asm'"),
    ] {
        let e = errs(src);
        assert_eq!(e[0], msg, "{src}: {e:?}");
    }
}

/// G12: a bit-field's width comes right after the declarator, before its
/// attributes; after them gcc 15.2 refuses it (measured, every form).
#[test]
fn bit_field_width_comes_before_the_declarators_attributes() {
    for src in [
        "struct S { unsigned a : 3 __attribute__((mode(QI))); unsigned b : 3; };",
        "struct S { __attribute__((unused)) unsigned a : 3; };",
        "struct S { unsigned __attribute__((unused)) a : 3; };",
        "struct S { unsigned (__attribute__((unused)) a) : 3; };",
        "struct S { unsigned : 3 __attribute__((unused)), b __attribute__((unused)); };",
    ] {
        ok(src);
    }
    for (src, msg) in [
        ("struct S { unsigned a __attribute__((mode(QI))) : 3; };", "t.c:1:49: expected ',', ';' or '}' before ':' token"),
        ("struct S { unsigned a : 3, b __attribute__((unused)) : 2; };", "t.c:1:54: expected ',', ';' or '}' before ':' token"),
        ("struct S { unsigned a __attribute__((unused)) __attribute__((packed)) : 3; };", "t.c:1:71: expected ',', ';' or '}' before ':' token"),
    ] {
        let e = errs(src);
        assert_eq!(e[0], msg, "{src}: {e:?}");
    }
}

/// G12: GNU attributes may start a parameter declaration (OpenSSL's
/// `ossl_unused void *vctx` once `__GNUC__` is defined); what follows must
/// be declaration specifiers, as gcc 15.2 says (measured).
#[test]
fn attributes_may_start_a_parameter_declaration() {
    for src in [
        "static int f(__attribute__((unused)) void *p, int n) { return n; }",
        "int g(__attribute__((unused)) int a, __attribute__((unused)) const char *b);",
        "int n(int a, __attribute__((unused)) register int b);",
        "typedef int T; int q(__attribute__((unused)) T t, __attribute__((mode(DI))) int w);",
        "void s(void) { int (*fp)(__attribute__((unused)) int) = 0; (void)fp; }",
        "int k(__attribute__((unused)));",
    ] {
        ok(src);
    }
    // gcc reads `k()` (no prototype); the parameters are as without them.
    assert_eq!(ok("int k(__attribute__((unused)));"), ok("int k();"));
    assert_eq!(ok("int g(__attribute__((unused)) const int a, __attribute__((cold)) char *);"), ok("int g(const int a, char *);"));
    for (src, msg) in [
        ("int h(__attribute__((unused)) x);", "t.c:1:31: unknown type name 'x'"),
        ("int m(__attribute__((unused)) ...);", "t.c:1:31: expected declaration specifiers or '...' before '...' token"),
        ("int m(int a, __attribute__((unused)) ...);", "t.c:1:38: expected declaration specifiers or '...' before '...' token"),
    ] {
        let e = errs(src);
        assert_eq!(e[0], msg, "{src}: {e:?}");
    }
}

#[test]
fn gnu_nested_function_error_does_not_cascade() {
    let e = errs("int f(int a) { int g(int b) { return a + b; } return g(1); }\nint h(void) { return 2; }");
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(e[0].contains("nested functions"), "{e:?}");
}
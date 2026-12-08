use super::*;

fn pp(src: &str) -> (String, Diagnostics) {
    let mut sm = SourceMap::new();
    let mut d = Diagnostics::new();
    let opts = Options::new();
    let toks = preprocess_str(&mut sm, &mut d, &opts, "t.c", src);
    (tokens_to_string(&sm, &toks), d)
}

fn pp_ok(src: &str) -> String {
    let (s, d) = pp(src);
    let msgs: Vec<_> = d.iter().map(|x| x.message.clone()).collect();
    assert!(!d.has_errors(), "unexpected errors: {msgs:?}");
    s
}

#[test]
fn object_macro() {
    assert_eq!(pp_ok("#define N 10\nint a[N];"), "int a[10];");
}

#[test]
fn function_macro_and_nested() {
    assert_eq!(pp_ok("#define ADD(a,b) ((a)+(b))\n#define TWICE(x) ADD(x,x)\nTWICE(1+2)"), "((1+2)+(1+2))");
}

#[test]
fn function_macro_without_parens_is_not_expanded() {
    assert_eq!(pp_ok("#define F(x) x\nint F = 1; F(2)"), "int F = 1; 2");
}

#[test]
fn recursion_is_blocked() {
    assert_eq!(pp_ok("#define foo foo\nfoo"), "foo");
    assert_eq!(pp_ok("#define a b\n#define b a\na b"), "a b");
    // Classic: painted token stays painted after re-scan.
    assert_eq!(pp_ok("#define f(x) x f\nf(1)(2)"), "1 f(2)");
}

#[test]
fn stringify_and_paste() {
    assert_eq!(pp_ok("#define S(x) #x\nS(a + b)"), "\"a + b\"");
    assert_eq!(pp_ok("#define S(x) #x\nS(\"q\")"), "\"\\\"q\\\"\"");
    assert_eq!(pp_ok("#define CAT(a,b) a##b\nCAT(foo,bar) CAT(1,2)"), "foobar 12");
    assert_eq!(pp_ok("#define CAT(a,b) a##b\n#define X 9\nCAT(X,) CAT(,X)"), "9 9");
    // Argument to ## is not pre-expanded.
    assert_eq!(pp_ok("#define X 9\n#define CAT(a,b) a##b\nCAT(X,X)"), "XX");
    // Argument to # is not pre-expanded.
    assert_eq!(pp_ok("#define X 9\n#define S(x) #x\nS(X)"), "\"X\"");
    // Two-level indirection expands.
    assert_eq!(pp_ok("#define X 9\n#define S_(x) #x\n#define S(x) S_(x)\nS(X)"), "\"9\"");
}

#[test]
fn invalid_paste_is_error() {
    let (_, d) = pp("#define CAT(a,b) a##b\nCAT(+,/)");
    assert!(d.has_errors());
}

#[test]
fn variadic() {
    assert_eq!(pp_ok("#define P(fmt, ...) printf(fmt, __VA_ARGS__)\nP(\"%d %d\", 1, 2)"), "printf(\"%d %d\", 1, 2)");
    assert_eq!(pp_ok("#define P(...) f(__VA_ARGS__)\nP() P(1) P(1,2)"), "f() f(1) f(1,2)");
    assert_eq!(pp_ok("#define P(args...) f(args)\nP(1,2)"), "f(1,2)");
}

#[test]
fn arg_count_errors() {
    let (_, d) = pp("#define F(a,b) a\nF(1)");
    assert!(d.has_errors());
    let (_, d) = pp("#define F(a) a\nF(1,2)");
    assert!(d.has_errors());
    let (_, d) = pp("#define F(a) a\nF(1");
    assert!(d.has_errors());
}

#[test]
fn zero_arg_macro() {
    assert_eq!(pp_ok("#define F() 42\nF() F( )"), "42 42");
}

#[test]
fn args_can_span_lines_and_contain_parens() {
    assert_eq!(pp_ok("#define F(a,b) a-b\nF((1,2),\n 3)"), "(1,2)-3");
}

#[test]
fn conditionals() {
    assert_eq!(pp_ok("#define A\n#ifdef A\nyes\n#else\nno\n#endif"), "yes");
    assert_eq!(pp_ok("#ifndef A\nyes\n#else\nno\n#endif"), "yes");
    assert_eq!(pp_ok("#if 0\nno\n#elif 1\nyes\n#else\nno2\n#endif"), "yes");
    assert_eq!(pp_ok("#if 1\n#if 0\nno\n#endif\nyes\n#endif"), "yes");
    assert_eq!(pp_ok("#if 0\n#if 1\nno\n#else\nno\n#endif\n#else\nyes\n#endif"), "yes");
    assert_eq!(pp_ok("#if 0\n#error not evaluated\n#endif\nok"), "ok");
    assert_eq!(pp_ok("#if 1\nyes\n#elif 1/0\nno\n#endif"), "yes");
}

#[test]
fn if_expressions() {
    assert_eq!(pp_ok("#define N 5\n#if N > 3 && defined(N) && defined N && !defined M\nyes\n#endif"), "yes");
    assert_eq!(pp_ok("#if 2 + 3 * 4 == 14\nyes\n#endif"), "yes");
    assert_eq!(pp_ok("#if (1 ? 2 : 3) == 2 && -1 < 0 && -1 > 0u\nyes\n#endif"), "yes");
    assert_eq!(pp_ok("#if 'A' == 65 && 0x10 == 16 && 010 == 8\nyes\n#endif"), "yes");
    assert_eq!(pp_ok("#if UNDEFINED_THING == 0\nyes\n#endif"), "yes");
    assert_eq!(pp_ok("#if __STDC_VERSION__ >= 201112L && __x86_64__\nyes\n#endif"), "yes");
    // C11 6.10.8.3: frcc does not implement VLAs (E0900), so it must say
    // so; code such as OpenSSL's `internal/refcount.h` chooses its path by
    // these macros. Atomics (G9: `_Atomic`, <stdatomic.h>) and complex
    // types (G13: `_Complex`, <complex.h>) are implemented:
    // `__STDC_NO_ATOMICS__` and `__STDC_NO_COMPLEX__` are not defined.
    assert_eq!(pp_ok("__STDC_NO_VLA__"), "1");
    assert_eq!(pp_ok("#ifdef __STDC_NO_ATOMICS__\nno\n#else\nyes\n#endif"), "yes");
    assert_eq!(pp_ok("#ifdef __STDC_NO_COMPLEX__\nno\n#else\nyes\n#endif"), "yes");
    // G12 (§34): gcc 4.2.1, as clang claims; glibc's `__GNUC_PREREQ`
    // then takes the paths of gcc 2.7 to 4.2, not those of 4.3 and later.
    // `__OPTIMIZE__` (glibc's `extern inline` and fortify paths) is not
    // defined, nor `__clang__`; `-U__GNUC__` takes it away.
    assert_eq!(pp_ok("__GNUC__ __GNUC_MINOR__ __GNUC_PATCHLEVEL__ __GNUC_STDC_INLINE__"), "4 2 1 1");
    assert_eq!(
        pp_ok("#define PREREQ(maj, min) ((__GNUC__ << 16) + __GNUC_MINOR__ >= ((maj) << 16) + (min))\n#if PREREQ(2, 7) && PREREQ(4, 2) && !PREREQ(4, 3)\nyes\n#endif"),
        "yes"
    );
    assert_eq!(pp_ok("#if defined __OPTIMIZE__ || defined __clang__ || defined __GNUC_GNU_INLINE__ || defined __NO_INLINE__\nno\n#else\nyes\n#endif"), "yes");
    let mut sm = SourceMap::new();
    let mut d = Diagnostics::new();
    let mut opts = Options::new();
    opts.undefines.push("__GNUC__".into());
    let toks = preprocess_str(&mut sm, &mut d, &opts, "t.c", "#ifdef __GNUC__\nno\n#else\nyes\n#endif");
    assert_eq!(tokens_to_string(&sm, &toks), "yes");
    // gcc's <float.h> is written in terms of these (x86-64, x87 long double).
    assert_eq!(pp_ok("#if __SIZEOF_LONG_DOUBLE__ == 16 && __LDBL_MANT_DIG__ == 64 && __LDBL_MAX_EXP__ == 16384 && __DBL_MANT_DIG__ == 53 && __FLT_MANT_DIG__ == 24 && __FLT_EVAL_METHOD__ == 0 && __DECIMAL_DIG__ == 21 && __FLT_RADIX__ == 2\nyes\n#endif"), "yes");
    assert_eq!(pp_ok("__DBL_MAX__ __FLT_MIN__ __LDBL_EPSILON__"), "1.79769313486231570814527423731704357e+308 1.17549435082228750796873653722224568e-38F 1.08420217248550443400745280086994171e-19L");
    assert_eq!(pp_ok("#if 1 || 1/0\nyes\n#endif"), "yes");
    assert_eq!(pp_ok("#if 0 && 1/0\nno\n#else\nyes\n#endif"), "yes");
}

/// Pragmas gcc gives a meaning frcc does not implement are `E0900`, not
/// silently ignored. `pack` is implemented (G3): passed on to the parser
/// as `__frc_pragma_pack(…)`, its arguments macro-expanded.
#[test]
fn pragmas_with_a_meaning_in_gcc_are_errors() {
    assert_eq!(pp_ok("#define N 2\n#pragma pack(push, N)\nint x;\n#pragma pack(pop)\n#pragma pack\n_Pragma(\"pack(1)\") int y;"), "__frc_pragma_pack(push, 2)\nint x;\n__frc_pragma_pack(pop)\n__frc_pragma_pack()\n__frc_pragma_pack(1) int y;");
    // `weak` and `GCC visibility` too (G4), as names (not macro-expanded).
    assert_eq!(pp_ok("#define foo bar\n#pragma weak foo\n#pragma weak a = foo\n#pragma GCC visibility push(hidden)\n#pragma GCC visibility pop"), "__frc_pragma_weak( foo)\n__frc_pragma_weak( a = foo)\n__frc_pragma_visibility( push(hidden))\n__frc_pragma_visibility( pop)");
    for p in ["push_macro(\"X\")", "pop_macro(\"X\")", "redefine_extname a b", "scalar_storage_order big-endian"] {
        let (_, d) = pp(&format!("#pragma {p}\nint x;"));
        let errs: Vec<_> = d.iter().filter(|x| x.severity == frc_diagnostics::Severity::Error).collect();
        assert_eq!(errs.len(), 1, "{p}");
        assert_eq!(errs[0].code, Some("E0900"), "{p}");
        assert!(errs[0].message.contains("not supported"), "{p}");
    }
    // Hints, diagnostics control and `STDC` stay accepted; skipped groups
    // are not looked at.
    assert_eq!(pp_ok("#pragma GCC diagnostic push\n#pragma STDC FP_CONTRACT ON\n#pragma omp parallel\n#if 0\n#pragma pack(1)\n#endif\nint x;"), "int x;");
}

/// glibc's `<sys/cdefs.h>` defines `__attribute__(xyz)` as nothing when
/// `__GNUC__` is not defined. The attributes frcc implements (`packed`,
/// `aligned`, G3; `mode`, G12) and the hints it acts on (`noreturn`,
/// `format`, …, G5) are passed on to the parser; removing another one with
/// a meaning (`may_alias`, an unknown one) is `E0900`, removing the other
/// hints is not.
#[test]
fn attributes_with_a_meaning_are_not_silently_erased() {
    const CDEFS: &str = "#define __attribute__(xyz) /* Ignore */\n";
    let errs = |src: &str| -> Vec<String> {
        let (_, d) = pp(&format!("{CDEFS}{src}"));
        d.iter().filter(|x| x.severity == frc_diagnostics::Severity::Error).inspect(|x| assert_eq!(x.code, Some("E0900"))).map(|x| x.message.clone()).collect()
    };
    assert_eq!(pp_ok(&format!("{CDEFS}struct __attribute__((packed)) S {{ char c; int i; }};")), "struct __attribute__((packed)) S { char c; int i; };");
    assert_eq!(
        errs("struct rseq_cs { int v; } __attribute__ ((__aligned__ (32))); int x __attribute__((section(\".x\"), __used__, nonnull(1), __mode__(DI), weird));"),
        ["attribute 'weird' is not supported by this version of frcc"]
    );
    // glibc's `register_t` (`<sys/types.h>`) keeps its mode (§34).
    assert_eq!(
        pp_ok(&format!("{CDEFS}typedef int register_t __attribute__ ((__mode__ (__word__)));")),
        "typedef int register_t __attribute__((__mode__ (__word__)));"
    );
    // So does a transparent union (§34).
    assert_eq!(
        pp_ok(&format!("{CDEFS}typedef union {{ int *a; long *b; }} T __attribute__ ((__transparent_union__));")),
        "typedef union { int *a; long *b; } T __attribute__((__transparent_union__));"
    );
    // Only the implemented ones and the hints frcc uses are kept, other
    // hints dropped.
    assert_eq!(pp_ok(&format!("{CDEFS}struct s {{ int v; }} __attribute__ ((__aligned__ (32), __unused__, __cold__, packed));")), "struct s { int v; } __attribute__((__aligned__ (32), __unused__, packed));");
    assert_eq!(errs("typedef int A __attribute__((__may_alias__));").len(), 1);
    // Hints, also in glibc's spelling with arguments; `const` is a keyword.
    assert_eq!(pp_ok(&format!("{CDEFS}void f(void) __attribute__ ((__leaf__, __nothrow__)) __attribute__((cold, hot, malloc, alloc_size(1), returns_nonnull));")), "void f(void);");
    // The hints of G5 survive in either spelling, with their arguments.
    assert_eq!(
        pp_ok(&format!("{CDEFS}void f(const char *, ...) __attribute__ ((__format__ (__printf__, 1, 2), __nonnull__ (1), __noreturn__, __leaf__)) __attribute__((const, cold, pure, deprecated(\"x\"), warn_unused_result, noinline, always_inline, unavailable, maybe_unused, nodiscard));")),
        "void f(const char *, ...) __attribute__((__format__ (__printf__, 1, 2), __nonnull__ (1), __noreturn__)) __attribute__((const, pure, deprecated(\"x\"), warn_unused_result, noinline, always_inline, unavailable, maybe_unused, nodiscard));"
    );
    assert_eq!(pp_ok(&format!("{CDEFS}void g(void) {{ char *p __attribute__((__cleanup__(release))) = 0; }}")), "void g(void) { char *p __attribute__((__cleanup__(release))) = 0; }");
    // Only an empty macro removes attributes; without the macro the parser
    // sees them (and reports what it does not support).
    assert_eq!(pp_ok("#define __attribute__(x) x\n__attribute__((packed))"), "(packed)");
    assert_eq!(pp_ok("struct __attribute__((packed)) S;"), "struct __attribute__((packed)) S;");
}

/// Attributes written in system headers are left to glibc's promise that
/// omitting them is fine (`<pthread.h>`: `aligned` on
/// `__pthread_unwind_buf_t`, `weak` on `__pthread_unwind_next`), except
/// `packed`, for which it does not hold (`struct epoll_event`); the same
/// header found through `-I` is the program's own code: `E0900`. A macro
/// defined in a system header and used by the program counts where its
/// tokens are written.
#[test]
fn erased_attributes_of_system_headers_follow_glibc() {
    let dir = std::env::temp_dir().join(format!("frc_pp_attr_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sys")).unwrap();
    std::fs::create_dir_all(dir.join("own")).unwrap();
    let header = "#define __attribute__(xyz)\ntypedef struct { void *p[4]; } buf_t __attribute__ ((__aligned__));\nvoid next(buf_t *) __attribute__ ((__weak__, __returns_twice__));\n#define PACKED __attribute__ ((__packed__))\n#include \"more.h\"\n";
    for d in ["sys", "own"] {
        std::fs::write(dir.join(d).join("h.h"), header).unwrap();
        std::fs::write(dir.join(d).join("more.h"), "struct m { int a; } __attribute__((aligned(32)));\n").unwrap();
    }
    let errors = |system: bool, src: &str| -> Vec<String> {
        let mut sm = SourceMap::new();
        let mut d = Diagnostics::new();
        let mut opts = Options::new();
        if system {
            // Also named by `-I`: still a system directory, as with gcc.
            opts.include_dirs.push(dir.join("sys"));
            opts.system_include_dirs.push(dir.join("sys"));
        } else {
            opts.include_dirs.push(dir.join("own"));
        }
        preprocess_str(&mut sm, &mut d, &opts, "main.c", src);
        d.iter().filter(|x| x.severity == frc_diagnostics::Severity::Error).map(|x| x.message.clone()).collect()
    };
    // `packed`, `aligned` (G3) and `weak` (G4) are kept: no error anywhere;
    // `returns_twice` is removed in a system header (glibc's promise),
    // `E0900` in the program's own.
    assert_eq!(errors(true, "#include <h.h>"), Vec::<String>::new());
    assert_eq!(errors(true, "#include <h.h>\nstruct e { char c; } PACKED;"), Vec::<String>::new());
    assert_eq!(errors(true, "#include <h.h>\nstruct s { char c; } __attribute__((packed));"), Vec::<String>::new());
    assert_eq!(errors(false, "#include <h.h>"), ["attribute 'returns_twice' is not supported by this version of frcc"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `_Pragma("…")` (C11 6.10.9): destringized and executed as `#pragma`
/// where it appears after macro expansion, also from macro arguments;
/// nothing of it reaches the output.
#[test]
fn pragma_operator() {
    assert_eq!(pp_ok("a _Pragma(\"GCC diagnostic push\") b _Pragma(L\"message(\\\"x \\\\\\\\ y\\\")\") c"), "a b c");
    assert_eq!(pp_ok("#define DIAG(x) _Pragma(#x)\n#define ID(x) x\nDIAG(GCC diagnostic pop) ID(_Pragma(\"omp parallel\") int q;)"), "int q;");
    for src in ["_Pragma(\"push_macro(\\\"X\\\")\")", "#define P _Pragma(\"redefine_extname a b\")\nP", "#define ID(x) x\nID(_Pragma(\"pop_macro(\\\"w\\\")\"))"] {
        let (_, d) = pp(src);
        let errs: Vec<_> = d.iter().filter(|x| x.severity == frc_diagnostics::Severity::Error).collect();
        assert_eq!(errs.len(), 1, "{src}");
        assert_eq!(errs[0].code, Some("E0900"), "{src}");
    }
    for src in ["_Pragma(1)", "_Pragma \"x\"", "_Pragma(\"x\" \"y\")"] {
        assert!(pp(src).1.has_errors(), "{src}");
    }
    // Not executed in skipped groups.
    assert_eq!(pp_ok("#if 0\n_Pragma(\"pack(1)\")\n#endif\nz"), "z");
}

/// `__has_include` / `__has_include_next` in `#if` (with `"…"`, `<…>` or a
/// macro); `#ifdef __has_include` holds; a found file is a dependency.
#[test]
fn has_include() {
    let dir = std::env::temp_dir().join(format!("frc_pp_has_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    std::fs::write(dir.join("here.h"), "").unwrap();
    std::fs::write(dir.join("a/x.h"), "#if __has_include_next(<x.h>)\nnext_x\n#endif\n#if !__has_include_next(<only_a.h>)\nno_next_only_a\n#endif\n").unwrap();
    std::fs::write(dir.join("a/only_a.h"), "").unwrap();
    std::fs::write(dir.join("b/x.h"), "").unwrap();
    let main = "#ifdef __has_include\nhas\n#endif\n#if defined(__has_include) && __has_include(\"here.h\") && __has_include(<only_a.h>) && !__has_include(<nope.h>) && !__has_include(\"nope.h\")\nyes\n#endif\n#define H <x.h>\n#define Q \"here.h\"\n#if __has_include(H) && __has_include(Q)\nmacro\n#endif\n#include <x.h>\n";
    std::fs::write(dir.join("main.c"), main).unwrap();
    let mut sm = SourceMap::new();
    let mut d = Diagnostics::new();
    let mut opts = Options::new();
    opts.include_dirs.push(dir.join("a"));
    opts.include_dirs.push(dir.join("b"));
    let file = sm.add_file(dir.join("main.c").to_string_lossy().into_owned(), main.to_string());
    let (toks, deps) = Preprocessor::new(&mut sm, &mut d, &opts).preprocess_with_dependencies(file, &dir.join("main.c"));
    assert!(!d.has_errors(), "{:?}", d.iter().map(|x| &x.message).collect::<Vec<_>>());
    assert_eq!(tokens_to_string(&sm, &toks), "has\nyes\nmacro\nnext_x\nno_next_only_a");
    assert!(deps.files.iter().any(|(p, _)| p.ends_with("here.h")), "{:?}", deps.files);
    assert!(deps.missing.iter().any(|p| p.ends_with("nope.h")), "{:?}", deps.missing);
    // Only in `#if`; malformed operands.
    for src in ["int x = __has_include(<stdio.h>);", "#if __has_include\n#endif", "#if __has_include(\n#endif", "#if __has_include()\n#endif"] {
        assert!(pp(src).1.has_errors(), "{src}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn if_errors() {
    for src in ["#if\n#endif", "#if 1/0\n#endif", "#if 1 +\n#endif", "#if (1\n#endif", "#if 1.5\n#endif", "#endif", "#else", "#if 1\n#else\n#else\n#endif", "#if 1"] {
        let (_, d) = pp(src);
        assert!(d.has_errors(), "expected error for {src:?}");
    }
}

#[test]
fn undef_and_redefine() {
    assert_eq!(pp_ok("#define A 1\n#undef A\nA"), "A");
    let (s, d) = pp("#define A 1\n#define A 2\nA");
    assert_eq!(s, "2");
    assert_eq!(d.warning_count(), 1);
    let (_, d) = pp("#define A 1\n#define A 1\nA");
    assert_eq!(d.warning_count(), 0);
}

#[test]
fn error_directive() {
    let (_, d) = pp("#error something bad\n");
    assert!(d.has_errors());
    assert!(d.iter().any(|x| x.message.contains("something bad")));
}

#[test]
fn builtins() {
    let s = pp_ok("__LINE__\n__LINE__ __FILE__ __COUNTER__ __COUNTER__");
    assert_eq!(s, "1\n2 \"t.c\" 0 1");
}

#[test]
fn line_of_macro_use() {
    assert_eq!(pp_ok("#define L __LINE__\n\nL"), "3");
}

#[test]
fn includes() {
    let dir = std::env::temp_dir().join(format!("frc_pp_test_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.h"), "#pragma once\n#define FROM_A 1\n#include \"sub/b.h\"\n").unwrap();
    std::fs::write(dir.join("sub/b.h"), "#ifndef B_H\n#define B_H\n#define FROM_B 2\n#endif\n").unwrap();
    std::fs::write(dir.join("main.c"), "#include \"a.h\"\n#include \"a.h\"\n#include <sys.h>\nFROM_A FROM_B FROM_SYS").unwrap();
    std::fs::create_dir_all(dir.join("inc")).unwrap();
    std::fs::write(dir.join("inc/sys.h"), "#define FROM_SYS 3\n").unwrap();

    let mut sm = SourceMap::new();
    let mut d = Diagnostics::new();
    let mut opts = Options::new();
    opts.system_include_dirs.push(dir.join("inc"));
    let src = std::fs::read_to_string(dir.join("main.c")).unwrap();
    let file = sm.add_file(dir.join("main.c").to_string_lossy().into_owned(), src);
    let pp = Preprocessor::new(&mut sm, &mut d, &opts);
    let toks = pp.preprocess(file, &dir.join("main.c"));
    let s = tokens_to_string(&sm, &toks);
    assert!(!d.has_errors(), "{:?}", d.iter().map(|x| &x.message).collect::<Vec<_>>());
    assert_eq!(s, "1 2 3");

    let mut d2 = Diagnostics::new();
    let toks = preprocess_str(&mut sm, &mut d2, &opts, "x.c", "#include \"nope.h\"\n");
    assert!(d2.has_errors());
    assert_eq!(toks.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn command_line_defines() {
    let mut sm = SourceMap::new();
    let mut d = Diagnostics::new();
    let mut opts = Options::new();
    opts.defines.push(("FOO".into(), "7".into()));
    opts.defines.push(("BAR".into(), "1".into()));
    opts.undefines.push("BAR".into());
    let toks = preprocess_str(&mut sm, &mut d, &opts, "t.c", "FOO BAR");
    assert_eq!(tokens_to_string(&sm, &toks), "7 BAR");
}

#[test]
fn hash_not_at_bol_is_not_directive() {
    assert_eq!(pp_ok("a # define"), "a # define");
}

#[test]
fn unknown_directive() {
    let (_, d) = pp("#frobnicate\n");
    assert!(d.has_errors());
    // Line markers are tolerated.
    let (_, d) = pp("# 1 \"x.c\"\nint");
    assert!(!d.has_errors());
}

#[test]
fn expansion_within_expansion_keeps_spacing() {
    assert_eq!(pp_ok("#define E\nint E x;"), "int x;");
    assert_eq!(pp_ok("#define F(x) (x)\nint y = F(a)+F(b);"), "int y = (a)+(b);");
}

#[test]
fn date_time_format() {
    std::env::set_var("SOURCE_DATE_EPOCH", "1700000000");
    let (date, time) = now_strings();
    assert_eq!(date, "Nov 14 2023");
    assert_eq!(time, "22:13:20");
    std::env::remove_var("SOURCE_DATE_EPOCH");
}

#[test]
fn painted_tokens_stay_painted_in_arguments() {
    // C11 6.10.3.4p2 / GCC: M expands to `M_ M` where the inner M is painted;
    // passing the result through id() must not expand it again.
    assert_eq!(pp_ok("#define M M_ M\n#define id(x) x\nid(M)"), "M_ M");
    assert_eq!(pp_ok("#define f(a) a*g\n#define g(a) f(a)\nf(2)(9)"), "2*9*g");
}

/// Preprocess `main` (a file in `dir`) with the given include directories.
fn dependencies_of(dir: &Path, main: &str, include_dirs: &[&str], system: &[&str]) -> (String, Dependencies, SourceMap, Diagnostics) {
    let mut sm = SourceMap::new();
    let mut diags = Diagnostics::new();
    let mut opts = Options::new();
    opts.include_dirs = include_dirs.iter().map(|d| dir.join(d)).collect();
    opts.system_include_dirs = system.iter().map(|d| dir.join(d)).collect();
    let path = dir.join(main);
    let file = sm.add_file(path.display().to_string(), std::fs::read_to_string(&path).unwrap());
    let (toks, deps) = Preprocessor::new(&mut sm, &mut diags, &opts).preprocess_with_dependencies(file, &path);
    let text = tokens_to_string(&sm, &toks);
    (text, deps, sm, diags)
}

#[test]
fn dependencies_list_files_read_and_files_looked_for() {
    let dir = std::env::temp_dir().join(format!("frc-pp-deps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for d in ["src", "inc1", "inc2", "sys"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write("src/main.c", "#include \"local.h\"\n#include \"second.h\"\n#include <system.h>\n#include \"local.h\"\n#include \"once.h\"\n#include \"../src/once.h\"\nint x = LOCAL + SECOND + SYSTEM + ONCE;\n");
    write("src/local.h", "#ifndef LOCAL\n#define LOCAL 1\n#include \"nested.h\"\n#endif\n");
    write("inc1/nested.h", "#define NESTED 5\n");
    write("inc2/second.h", "#define SECOND 2\n");
    write("sys/system.h", "#define SYSTEM 3\n");
    write("src/once.h", "#pragma once\n#define ONCE 4\n");
    let (text, deps, sm, diags) = dependencies_of(&dir, "src/main.c", &["inc1", "inc2"], &["sys"]);
    assert!(diags.is_empty(), "{:?}", diags.iter().collect::<Vec<_>>());
    assert_eq!(text, "int x = 1 + 2 + 3 + 4;");
    assert!(!deps.time_dependent && !deps.changed_while_reading);
    // Files, in the order of first use, each spelling once, with the
    // content that was used.
    let names: Vec<PathBuf> = deps.files.iter().map(|(p, _)| p.clone()).collect();
    assert_eq!(
        names,
        [dir.join("src/local.h"), dir.join("inc1/nested.h"), dir.join("inc2/second.h"), dir.join("sys/system.h"), dir.join("src/once.h"), dir.join("src/../src/once.h")],
        "{names:?}"
    );
    for (path, id) in &deps.files {
        let id = id.unwrap_or_else(|| panic!("{} has no content", path.display()));
        assert_eq!(sm.source(id), std::fs::read_to_string(path).unwrap(), "{}", path.display());
    }
    // Every place that was searched before the file was found: a file
    // created there would change the meaning of the directive.
    assert_eq!(
        deps.missing,
        [
            // "nested.h" from src/local.h, in the directory local.h was found by.
            dir.join("src/nested.h"),
            // "second.h": next to main.c, then inc1.
            dir.join("src/second.h"),
            dir.join("inc1/second.h"),
            // <system.h>: not next to the file; inc1, inc2.
            dir.join("inc1/system.h"),
            dir.join("inc2/system.h"),
        ],
        "{:?}",
        deps.missing
    );
    // A header that does not exist anywhere: every candidate is recorded.
    write("src/missing.c", "#include \"nowhere.h\"\n#include <nowhere.h>\nint y;\n");
    let (_, deps, _, diags) = dependencies_of(&dir, "src/missing.c", &["inc1"], &["sys"]);
    assert_eq!(diags.error_count(), 2);
    assert!(deps.files.is_empty());
    assert_eq!(deps.missing, [dir.join("src/nowhere.h"), dir.join("inc1/nowhere.h"), dir.join("sys/nowhere.h")]);
    // The clock.
    write("src/clock.c", "const char *built = __DATE__ \" \" __TIME__;\n");
    assert!(dependencies_of(&dir, "src/clock.c", &[], &[]).1.time_dependent);
    write("src/noclock.c", "int __DATE = __LINE__ + __COUNTER__;\n");
    assert!(!dependencies_of(&dir, "src/noclock.c", &[], &[]).1.time_dependent);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The text of the token stream (`frcc preprocess`, `frcc-cc -E`) reads
/// back as the same tokens: tokens of different expansions or arguments
/// that would otherwise run together get a space, as with gcc's `-E`;
/// tokens next to each other in the file stay together.
#[test]
fn text_output_does_not_paste_tokens_of_different_expansions() {
    let src = "#define NEG -1\n#define PLUS +x\n#define ID(a) a\n#define E\nint x = -NEG;\nint y = +PLUS;\nint z = ID(-)ID(-)1;\nint w = ID(a)ID(b);\nint v = a+b-1;\nint u = -E-1;\nint t = ID(/)ID(*)c;\nint s = ID(1)ID(.5);\nint r = ID(<)ID(<=)2;";
    assert_eq!(pp_ok(src), "int x = - -1;\nint y = + +x;\nint z = - -1;\nint w = a b;\nint v = a+b-1;\nint u = - -1;\nint t = / *c;\nint s = 1 .5;\nint r = < <=2;");
}

/// A header found next to the header that included it is named through the
/// directory that header was opened by, as spelt, not resolved (gcc does
/// the same, and does not resolve symbolic links there either):
/// `src/../inc/h.h` after `src/../inc/g.h`, in `__FILE__` and in the
/// dependencies.
#[test]
fn headers_next_to_their_includer_are_named_through_its_directory() {
    let dir = std::env::temp_dir().join(format!("frc-pp-spelt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for d in ["src", "inc"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write("src/main.c", "#include \"../inc/g.h\"\nconst char *m = __FILE__;\n");
    write("inc/g.h", "#include \"h.h\"\nconst char *g = __FILE__;\n");
    write("inc/h.h", "const char *h = __FILE__;\n");
    let (text, deps, _, diags) = dependencies_of(&dir, "src/main.c", &[], &[]);
    assert!(diags.is_empty(), "{:?}", diags.iter().collect::<Vec<_>>());
    // The main file is `<dir>/src/main.c`; its directory, as text, `<dir>/src/`.
    let src = dir.join("src/");
    let g = PathBuf::from(format!("{}../inc/g.h", src.display()));
    let h = PathBuf::from(format!("{}../inc/h.h", src.display()));
    assert_eq!(deps.included, [(g.clone(), false), (h.clone(), false)]);
    let c = |p: &Path| format!("{:?}", p.display().to_string());
    assert_eq!(text, format!("const char *h = {};\nconst char *g = {};\nconst char *m = {};", c(&h), c(&g), c(&dir.join("src/main.c"))));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A header reached through a symbolic link searches the link's directory
/// for its quoted includes, not the target's (gcc: `inc/near.h`, which only
/// exists next to the link).
#[cfg(unix)]
#[test]
fn a_linked_header_searches_the_directory_of_the_link() {
    let dir = std::env::temp_dir().join(format!("frc-pp-link-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for d in ["src", "inc", "other"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write("src/main.c", "#include \"link.h\"\nint x = NEAR;\n");
    write("other/real.h", "#include \"near.h\"\n");
    write("inc/near.h", "#define NEAR 1\n");
    std::os::unix::fs::symlink("../other/real.h", dir.join("inc/link.h")).unwrap();
    let (text, deps, _, diags) = dependencies_of(&dir, "src/main.c", &["inc"], &[]);
    assert!(diags.is_empty(), "{:?}", diags.iter().collect::<Vec<_>>());
    assert_eq!(text, "int x = 1;");
    assert_eq!(deps.included, [(dir.join("inc/link.h"), false), (dir.join("inc/near.h"), false)]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The files `#include` read, for make dependencies (gcc's `-MD`, `-MMD`):
/// in the order of first inclusion, each spelling once (also when an
/// include guard or `#pragma once` skips it later); another spelling of a
/// file is listed again — `src/../src/local.h` behind its include guard —
/// unless `#pragma once` skips it (`src/../src/once.h`), as gcc lists them
/// (measured with gcc 15.2); with the system headers marked —
/// found in a system directory, or next to a system header that included
/// them. A file only `__has_include` found is not one.
#[test]
fn included_files_for_make_dependencies() {
    let dir = std::env::temp_dir().join(format!("frc-pp-included-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for d in ["src", "inc1", "sys"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    let write = |name: &str, text: &str| std::fs::write(dir.join(name), text).unwrap();
    write(
        "src/main.c",
        "#include \"local.h\"\n#include <system.h>\n#include \"once.h\"\n#include \"local.h\"\n#include \"../src/local.h\"\n#include \"once.h\"\n#include \"../src/once.h\"\n#if __has_include(\"probe.h\")\nint probed;\n#endif\nint x = LOCAL + SYSTEM + NEXT + ONCE;\n",
    );
    write("src/local.h", "#ifndef LOCAL\n#define LOCAL 1\n#include \"nested.h\"\n#endif\n");
    write("inc1/nested.h", "#define NESTED 5\n");
    write("sys/system.h", "#define SYSTEM 3\n#include \"sysnext.h\"\n");
    write("sys/sysnext.h", "#define NEXT 6\n");
    write("src/once.h", "#pragma once\n#define ONCE 4\n");
    write("src/probe.h", "\n");
    let (text, deps, _, diags) = dependencies_of(&dir, "src/main.c", &["inc1"], &["sys"]);
    assert!(diags.is_empty(), "{:?}", diags.iter().collect::<Vec<_>>());
    assert_eq!(text, "int probed;\nint x = 1 + 3 + 6 + 4;");
    // `sysnext.h`, found next to `system.h`, is named through the directory
    // `system.h` was found by, as gcc names it.
    assert_eq!(
        deps.included,
        [(dir.join("src/local.h"), false), (dir.join("inc1/nested.h"), false), (dir.join("sys/system.h"), true), (dir.join("sys/sysnext.h"), true), (dir.join("src/once.h"), false), (dir.join("src/../src/local.h"), false)],
        "{:?}",
        deps.included
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `gcc -dM -E`: every macro defined at the end of the unit (predefined,
/// `-D`, the file's own; not one `#undef` removed), one `#define` line
/// each, parameters without spaces, `...` for `__VA_ARGS__`, GNU named
/// variadics, a space after the name also for an empty body; no built-in
/// macro (`__FILE__`, `__LINE__`, `__has_include`…); sorted.
#[test]
fn macro_definitions_as_gcc_dm_prints_them() {
    let mut sm = SourceMap::new();
    let mut d = Diagnostics::new();
    let mut opts = Options::new();
    opts.defines.push(("FROM_CMD".to_string(), "1".to_string()));
    opts.undefines.push("__FRC__".to_string());
    let src = "#define OBJ 1 + 2\n#define EMPTY\n#define FN(a, b) ((a) * (b))\n#define VA(fmt, ...) printf(fmt, __VA_ARGS__)\n#define GNU(args...) g(args)\n#define ONLY(...) __VA_ARGS__\n#define GONE 1\n#undef GONE\n#define STR(x) #x\n#define CAT(a,b) a ## b\nint code_is_not_printed;\n";
    let file = sm.add_file("t.c".to_string(), src.to_string());
    let text = Preprocessor::new(&mut sm, &mut d, &opts).preprocess_macro_definitions(file, Path::new("t.c"));
    assert!(!d.has_errors());
    let lines: Vec<&str> = text.lines().collect();
    for want in [
        "#define OBJ 1 + 2",
        "#define EMPTY ",
        "#define FN(a,b) ((a) * (b))",
        "#define VA(fmt,...) printf(fmt, __VA_ARGS__)",
        "#define GNU(args...) g(args)",
        "#define ONLY(...) __VA_ARGS__",
        "#define STR(x) #x",
        "#define CAT(a,b) a ## b",
        "#define FROM_CMD 1",
        "#define __GNUC__ 4",
        "#define __STDC_VERSION__ 201112L",
        "#define __x86_64__ 1",
        "#define __USER_LABEL_PREFIX__ ",
    ] {
        assert!(lines.contains(&want), "missing {want:?} in:\n{text}");
    }
    for absent in ["GONE", "__FRC__ ", "__FILE__", "__LINE__", "__COUNTER__", "__DATE__", "__has_include", "__has_attribute", "code_is_not_printed"] {
        assert!(!text.contains(absent), "{absent:?} in:\n{text}");
    }
    assert!(lines.iter().all(|l| l.starts_with("#define ")), "{text}");
    let mut sorted = lines.clone();
    sorted.sort_unstable();
    assert_eq!(lines, sorted);
    assert!(text.ends_with('\n'));
}

/// A fresh temporary directory for one `#include_next` test, with a
/// function writing files into it.
fn include_next_dir(tag: &str) -> (PathBuf, impl Fn(&str, &str)) {
    let dir = std::env::temp_dir().join(format!("frc-pp-include-next-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = dir.clone();
    let write = move |name: &str, text: &str| {
        let p = root.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    (dir, write)
}

fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn messages(diags: &Diagnostics) -> Vec<String> {
    diags.iter().map(|d| d.message.clone()).collect()
}

#[test]
fn include_next_in_a_wrapper_reaches_the_header_of_the_same_name_in_a_later_directory() {
    let (dir, write) = include_next_dir("wrapper");
    write("a/w.h", "#define WRAPPED 1\n#include_next <w.h>\n");
    write("b/w.h", "#define REAL 2\n");
    write("src/angled.c", "#include <w.h>\nWRAPPED REAL\n");
    write("src/quoted.c", "#include \"w.h\"\nWRAPPED REAL\n");
    for main in ["src/angled.c", "src/quoted.c"] {
        let (text, deps, _, diags) = dependencies_of(&dir, main, &["a", "b"], &[]);
        assert!(diags.is_empty(), "{main}: {:?}", messages(&diags));
        assert_eq!(words(&text), "1 2", "{main}");
        assert_eq!(deps.files.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(), [dir.join("a/w.h"), dir.join("b/w.h")], "{main}");
        // The `#include_next` searched nothing before b: only the quoted
        // `#include` looked next to the main file.
        let expected: Vec<PathBuf> = if main.ends_with("quoted.c") { vec![dir.join("src/w.h")] } else { Vec::new() };
        assert_eq!(deps.missing, expected, "{main}");
    }
    // The same directory twice on the search path is one entry: the
    // wrapper does not find itself again.
    let (text, _, _, diags) = dependencies_of(&dir, "src/angled.c", &["a", "a", "b", "a"], &["a"]);
    assert!(diags.is_empty(), "{:?}", messages(&diags));
    assert_eq!(words(&text), "1 2");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn include_next_chains_across_three_directories_and_into_the_system_directories() {
    let (dir, write) = include_next_dir("chain");
    write("a/c.h", "first\n#include_next <c.h>\n");
    write("b/c.h", "second\n#include_next \"c.h\"\n");
    write("sys/c.h", "third\n");
    write("src/main.c", "#include <c.h>\nend\n");
    // `x` has no c.h: the search from b goes through it into `sys`.
    let (text, deps, _, diags) = dependencies_of(&dir, "src/main.c", &["a", "b", "x"], &["sys"]);
    assert!(diags.is_empty(), "{:?}", messages(&diags));
    assert_eq!(words(&text), "first second third end");
    assert_eq!(deps.files.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(), [dir.join("a/c.h"), dir.join("b/c.h"), dir.join("sys/c.h")]);
    // A c.h created in `x` would change the result; nothing before b was
    // searched by the `#include_next` in b (and the quoted form there did
    // not look next to b/c.h).
    assert_eq!(deps.missing, [dir.join("x/c.h")]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn include_next_from_a_header_found_next_to_its_includer_searches_the_whole_path() {
    let (dir, write) = include_next_dir("relative");
    write("src/main.c", "#include \"local.h\"\n");
    write("src/local.h", "local\n#include_next \"local.h\"\n");
    write("a/local.h", "from_a\n");
    write("b/local.h", "from_b\n");
    let (text, deps, _, diags) = dependencies_of(&dir, "src/main.c", &["a", "b"], &[]);
    assert!(diags.is_empty(), "{:?}", messages(&diags));
    // GCC: the search continues at the start of the search path (not in
    // the includer's directory, which would find src/local.h again).
    assert_eq!(words(&text), "local from_a");
    assert_eq!(deps.files.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(), [dir.join("src/local.h"), dir.join("a/local.h")]);
    assert!(deps.missing.is_empty(), "{:?}", deps.missing);
    // A file named by an absolute path: `#include_next` there is an
    // `#include` (GCC), so it searches from the start of the path too.
    let abs = std::fs::canonicalize(&dir).unwrap().join("elsewhere/local.h");
    write("elsewhere/local.h", "absolute\n#include_next <local.h>\n");
    write("src/abs.c", &format!("#include \"{}\"\n", abs.display()));
    let (text, _, _, diags) = dependencies_of(&dir, "src/abs.c", &["a", "b"], &[]);
    assert!(diags.is_empty(), "{:?}", messages(&diags));
    assert_eq!(words(&text), "absolute from_a");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn include_next_in_the_main_file_is_an_include_with_a_warning() {
    let (dir, write) = include_next_dir("primary");
    write("src/main.c", "#include_next \"here.h\"\n#include_next <w.h>\n");
    write("src/here.h", "here\n");
    write("a/w.h", "wrapper\n#include_next <w.h>\n");
    write("b/w.h", "real\n");
    let (text, _, _, diags) = dependencies_of(&dir, "src/main.c", &["a", "b"], &[]);
    assert_eq!(diags.error_count(), 0, "{:?}", messages(&diags));
    assert_eq!(messages(&diags), ["#include_next in primary source file", "#include_next in primary source file"]);
    assert_eq!(words(&text), "here wrapper real");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn include_next_with_pragma_once_and_include_guards() {
    let (dir, write) = include_next_dir("once");
    // `#pragma once` belongs to the file, not to the name: the wrapper and
    // the header it wraps are both included once.
    write("a/p.h", "#pragma once\nwrap_p\n#include_next <p.h>\n");
    write("b/p.h", "#pragma once\nreal_p\n");
    // A guarded header behind an unguarded wrapper: the wrapper's text
    // repeats, the guarded one does not.
    write("a/g.h", "wrap_g\n#include_next <g.h>\n");
    write("b/g.h", "#ifndef G_H\n#define G_H\nreal_g\n#endif\n");
    write("src/main.c", "#include <p.h>\n#include <p.h>\n#include \"../b/p.h\"\n#include <g.h>\n#include <g.h>\n#include \"../b/g.h\"\nend\n");
    let (text, deps, _, diags) = dependencies_of(&dir, "src/main.c", &["a", "b"], &[]);
    assert!(diags.is_empty(), "{:?}", messages(&diags));
    assert_eq!(words(&text), "wrap_p real_p wrap_g real_g wrap_g end");
    // Every spelling that resolved is a dependency, also when it was skipped.
    let names: Vec<PathBuf> = deps.files.iter().map(|(p, _)| p.clone()).collect();
    assert_eq!(names, [dir.join("a/p.h"), dir.join("b/p.h"), dir.join("src/../b/p.h"), dir.join("a/g.h"), dir.join("b/g.h"), dir.join("src/../b/g.h")]);
    assert!(deps.files.iter().all(|(_, id)| id.is_some()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn include_next_without_a_next_header_is_an_error() {
    let (dir, write) = include_next_dir("missing");
    write("a/m.h", "before\n#include_next <m.h>\nafter\n");
    write("src/main.c", "#include <m.h>\nend\n");
    let (text, deps, sm, diags) = dependencies_of(&dir, "src/main.c", &["a", "b"], &["sys"]);
    assert_eq!(messages(&diags), ["'m.h' file not found"]);
    assert_eq!(diags.error_count(), 1);
    // Reported at the directive, in the wrapper.
    let span = diags.iter().next().unwrap().span.expect("span");
    // (Compared as paths: the separators of the file name are the host's.)
    assert_eq!(PathBuf::from(&sm.file(span.file).name), dir.join("a/m.h"));
    assert_eq!(sm.line_col(span).line, 2);
    assert_eq!(words(&text), "before after end");
    // Every later entry was looked in: creating m.h in one of them fixes
    // the unit, so the cache has to know.
    assert_eq!(deps.missing, [dir.join("b/m.h"), dir.join("sys/m.h")]);
    // The directive's operand is checked like `#include`'s.
    write("a/bad.h", "#include_next\n");
    write("src/bad.c", "#include <bad.h>\n");
    let (_, _, _, diags) = dependencies_of(&dir, "src/bad.c", &["a"], &[]);
    assert_eq!(messages(&diags), ["#include_next expects \"FILENAME\" or <FILENAME>"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn include_next_is_ignored_in_skipped_regions() {
    let (dir, write) = include_next_dir("skipped");
    write("a/s.h", "#if 0\n#include_next <s.h>\n#endif\nonly_a\n");
    write("src/main.c", "#include <s.h>\n");
    let (text, deps, _, diags) = dependencies_of(&dir, "src/main.c", &["a", "b"], &[]);
    assert!(diags.is_empty(), "{:?}", messages(&diags));
    assert_eq!(words(&text), "only_a");
    assert!(deps.missing.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `__has_builtin(name)` and `__has_attribute(name)` in `#if`
/// (docs/COMPAT_AUDIT.md G7): the answers come from the tables sema uses.
#[test]
fn has_builtin_and_has_attribute() {
    let answer = |cond: &str| pp_ok(&format!("#if {cond}\nyes\n#else\nno\n#endif"));
    assert_eq!(answer("__has_builtin(__builtin_expect)"), "yes");
    assert_eq!(answer("__has_builtin(__builtin_clzll) && __has_builtin(__builtin_add_overflow)"), "yes");
    assert_eq!(answer("__has_builtin(__builtin_offsetof) && __has_builtin(__builtin_va_arg)"), "yes");
    assert_eq!(answer("__has_builtin(__builtin_memcpy) && __has_builtin(memcpy)"), "yes");
    assert_eq!(answer("__has_builtin(__builtin_fmaf)"), "yes");
    assert_eq!(answer("__has_builtin(__builtin_no_such_thing)"), "no");
    assert_eq!(answer("__has_builtin(printf)"), "yes");
    assert_eq!(answer("__has_builtin(not_a_builtin)"), "no");
    assert_eq!(answer("__has_attribute(noreturn) && __has_attribute(__noreturn__)"), "yes");
    assert_eq!(answer("__has_attribute(packed) && __has_attribute(weak) && __has_attribute(cleanup)"), "yes");
    assert_eq!(answer("__has_attribute(cold) && __has_attribute(format)"), "yes");
    // Attributes frcc rejects are not "had".
    assert_eq!(answer("__has_attribute(may_alias)"), "no");
    assert_eq!(answer("__has_attribute(vector_size)"), "no");
    assert_eq!(answer("__has_attribute(no_such_attribute)"), "no");
    // `#ifdef`, the usual fallbacks, a macro named like an attribute (not
    // expanded), and use in arithmetic.
    assert_eq!(pp_ok("#ifdef __has_builtin\nyes\n#endif"), "yes");
    assert_eq!(pp_ok("#define noreturn _Noreturn\n#if __has_attribute(noreturn)\nyes\n#endif"), "yes");
    assert_eq!(answer("__has_builtin(__builtin_trap) + __has_attribute(unused) == 2"), "yes");
    // Not an operand of #if: an error, and a missing operand is one too.
    assert!(pp("int x = __has_builtin(__builtin_trap);").1.has_errors());
    assert!(pp("#if __has_builtin\n#endif").1.has_errors());
    assert!(pp("#if __has_builtin(1 + 2)\n#endif").1.has_errors());
    // Produced by a macro in a `#if` (glibc's `<sys/cdefs.h>`: `#define
    // __glibc_has_attribute(attr) __has_attribute (attr)`, then `#if
    // __glibc_has_attribute (__fallthrough__)`): evaluated as gcc does.
    let glibc = "#define __glibc_has_attribute(attr) __has_attribute (attr)\n#define HB(x) __has_builtin(x)\n";
    assert_eq!(pp_ok(&format!("{glibc}#if __glibc_has_attribute (__noreturn__)\nyes\n#else\nno\n#endif")), "yes");
    assert_eq!(pp_ok(&format!("{glibc}#if __glibc_has_attribute (__no_such_attribute__)\nyes\n#else\nno\n#endif")), "no");
    assert_eq!(pp_ok(&format!("{glibc}#if HB(__builtin_clz) && !HB(__builtin_nope)\nyes\n#else\nno\n#endif")), "yes");
    // Outside a `#if` the macro still gives an error.
    assert!(pp(&format!("{glibc}int x = __glibc_has_attribute(packed);")).1.has_errors());
}
//! `long double` (FIR `f80`) code generation, checked against gcc.
//!
//! A hand-written FIR module uses every `f80` operation — arithmetic,
//! compares, select, every conversion, loads and stores, constants, block
//! parameters (including cycles of copies), calls in both directions with
//! the SysV X87 convention (memory arguments at 16-byte aligned offsets,
//! results in `st0`), variadic calls — and is linked with a gcc-compiled
//! harness that checks every result bit for bit. This tests the backends
//! directly, independent of the C frontend. franker-native implements
//! x87 code; Cranelift refuses the module (step L5), which is checked too.

use frc_driver::stats::CompileStats;
use frc_driver::{codegen, BackendKind, Options};
use frc_optimizer::{OptLevel, PassManager};
use std::path::PathBuf;
use std::process::Command;

mod common;
use common::cross_check;

fn gcc_available() -> bool {
    Command::new("gcc").arg("--version").output().is_ok_and(|o| o.status.success())
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frcc-x87-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

const FIR: &str = r#"module "x87"

func import @c_scale(f80, i64) -> f80;
func import @c_mix7(i64, i64, i64, i64, i64, i64, i64, f80, i64) -> f80;
func import @c_vsum(i32, ...) -> f80;
func import @c_vmix(i32, ...) -> f80;
func import @c_tick() -> f80;

func export @k_add(f80, f80) -> f80 {
bb0(v0: f80, v1: f80):
  v2 = fadd.f80 v0, v1
  ret v2
}

func export @k_sub(f80, f80) -> f80 {
bb0(v0: f80, v1: f80):
  v2 = fsub.f80 v0, v1
  ret v2
}

func export @k_mul(f80, f80) -> f80 {
bb0(v0: f80, v1: f80):
  v2 = fmul.f80 v0, v1
  ret v2
}

func export @k_div(f80, f80) -> f80 {
bb0(v0: f80, v1: f80):
  v2 = fdiv.f80 v0, v1
  ret v2
}

func export @k_neg(f80) -> f80 {
bb0(v0: f80):
  v1 = fneg.f80 v0
  ret v1
}

func export @k_cmp(f80, f80) -> i32 {
bb0(v0: f80, v1: f80):
  v2 = fcmp.i1 lt v0, v1
  v3 = fcmp.i1 le v0, v1
  v4 = fcmp.i1 gt v0, v1
  v5 = fcmp.i1 ge v0, v1
  v6 = fcmp.i1 eq v0, v1
  v7 = fcmp.i1 ne v0, v1
  v8 = zext.i32 v2
  v9 = zext.i32 v3
  v10 = zext.i32 v4
  v11 = zext.i32 v5
  v12 = zext.i32 v6
  v13 = zext.i32 v7
  v14 = iconst.i32 1
  v15 = iconst.i32 2
  v16 = iconst.i32 3
  v17 = iconst.i32 4
  v18 = iconst.i32 5
  v19 = shl.i32 v9, v14
  v20 = shl.i32 v10, v15
  v21 = shl.i32 v11, v16
  v22 = shl.i32 v12, v17
  v23 = shl.i32 v13, v18
  v24 = or.i32 v8, v19
  v25 = or.i32 v24, v20
  v26 = or.i32 v25, v21
  v27 = or.i32 v26, v22
  v28 = or.i32 v27, v23
  ret v28
}

func export @k_sel(i32, f80, f80) -> f80 {
bb0(v0: i32, v1: f80, v2: f80):
  v3 = iconst.i32 0
  v4 = icmp.i1 ne v0, v3
  v5 = select.f80 v4, v1, v2
  ret v5
}

func export @k_max(f80, f80) -> f80 {
bb0(v0: f80, v1: f80):
  v2 = fcmp.i1 gt v0, v1
  v3 = select.f80 v2, v0, v1
  ret v3
}

func export @k_from_i8(i8 sext) -> f80 {
bb0(v0: i8):
  v1 = sitofp.f80 v0
  ret v1
}

func export @k_from_i16(i16 sext) -> f80 {
bb0(v0: i16):
  v1 = sitofp.f80 v0
  ret v1
}

func export @k_from_i32(i32) -> f80 {
bb0(v0: i32):
  v1 = sitofp.f80 v0
  ret v1
}

func export @k_from_i64(i64) -> f80 {
bb0(v0: i64):
  v1 = sitofp.f80 v0
  ret v1
}

func export @k_from_u8(i8 zext) -> f80 {
bb0(v0: i8):
  v1 = uitofp.f80 v0
  ret v1
}

func export @k_from_u16(i16 zext) -> f80 {
bb0(v0: i16):
  v1 = uitofp.f80 v0
  ret v1
}

func export @k_from_u32(i32) -> f80 {
bb0(v0: i32):
  v1 = uitofp.f80 v0
  ret v1
}

func export @k_from_u64(i64) -> f80 {
bb0(v0: i64):
  v1 = uitofp.f80 v0
  ret v1
}

func export @k_to_i8(f80) -> i64 {
bb0(v0: f80):
  v1 = fptosi.i8 v0
  v2 = sext.i64 v1
  ret v2
}

func export @k_to_i16(f80) -> i64 {
bb0(v0: f80):
  v1 = fptosi.i16 v0
  v2 = sext.i64 v1
  ret v2
}

func export @k_to_i32(f80) -> i64 {
bb0(v0: f80):
  v1 = fptosi.i32 v0
  v2 = sext.i64 v1
  ret v2
}

func export @k_to_i64(f80) -> i64 {
bb0(v0: f80):
  v1 = fptosi.i64 v0
  ret v1
}

func export @k_to_u8(f80) -> i64 {
bb0(v0: f80):
  v1 = fptoui.i8 v0
  v2 = zext.i64 v1
  ret v2
}

func export @k_to_u16(f80) -> i64 {
bb0(v0: f80):
  v1 = fptoui.i16 v0
  v2 = zext.i64 v1
  ret v2
}

func export @k_to_u32(f80) -> i64 {
bb0(v0: f80):
  v1 = fptoui.i32 v0
  v2 = zext.i64 v1
  ret v2
}

func export @k_to_u64(f80) -> i64 {
bb0(v0: f80):
  v1 = fptoui.i64 v0
  ret v1
}

func export @k_i1s(f80) -> i32 {
bb0(v0: f80):
  v1 = fptosi.i1 v0
  v2 = zext.i32 v1
  ret v2
}

func export @k_i1u(f80) -> i32 {
bb0(v0: f80):
  v1 = fptoui.i1 v0
  v2 = zext.i32 v1
  ret v2
}

func export @k_di1s(f64) -> i32 {
bb0(v0: f64):
  v1 = fptosi.i1 v0
  v2 = zext.i32 v1
  ret v2
}

func export @k_di1u(f64) -> i32 {
bb0(v0: f64):
  v1 = fptoui.i1 v0
  v2 = zext.i32 v1
  ret v2
}

func export @k_di8s(f64) -> i64 {
bb0(v0: f64):
  v1 = fptosi.i8 v0
  v2 = sext.i64 v1
  ret v2
}

func export @k_di16u(f64) -> i64 {
bb0(v0: f64):
  v1 = fptoui.i16 v0
  v2 = zext.i64 v1
  ret v2
}

func export @k_i1c() -> i32 {
bb0:
  v0 = fconst.f80 x87:bfff:8000000000000000
  v1 = fptosi.i1 v0
  v2 = zext.i32 v1
  v3 = fconst.f64 -1.0
  v4 = fptosi.i1 v3
  v5 = zext.i32 v4
  v6 = iconst.i32 1
  v7 = shl.i32 v5, v6
  v8 = or.i32 v2, v7
  ret v8
}

func export @k_from_f32(f32) -> f80 {
bb0(v0: f32):
  v1 = fpromote.f80 v0
  ret v1
}

func export @k_from_f64(f64) -> f80 {
bb0(v0: f64):
  v1 = fpromote.f80 v0
  ret v1
}

func export @k_to_f32(f80) -> f32 {
bb0(v0: f80):
  v1 = fdemote.f32 v0
  ret v1
}

func export @k_to_f64(f80) -> f64 {
bb0(v0: f80):
  v1 = fdemote.f64 v0
  ret v1
}

func export @k_load(ptr) -> f80 {
bb0(v0: ptr):
  v1 = load.f80 v0
  ret v1
}

func export @k_store(ptr, f80) {
bb0(v0: ptr, v1: f80):
  store v1, v0
  ret
}

func export @k_const() -> f80 {
bb0:
  v0 = fconst.f80 x87:3ffb:cccccccccccccccd
  ret v0
}

func export @k_mix(i64, i64, i64, i64, i64, i64, i64, f80, i64, f64) -> f80 {
bb0(v0: i64, v1: i64, v2: i64, v3: i64, v4: i64, v5: i64, v6: i64, v7: f80, v8: i64, v9: f64):
  v10 = iconst.i64 1000
  v11 = mul.i64 v6, v10
  v12 = add.i64 v11, v8
  v13 = add.i64 v12, v0
  v14 = sitofp.f80 v13
  v15 = fadd.f80 v7, v14
  v16 = fpromote.f80 v9
  v17 = fadd.f80 v15, v16
  ret v17
}

func export @k_call(f80) -> f80 {
bb0(v0: f80):
  v1 = iconst.i64 1
  v2 = iconst.i64 2
  v3 = iconst.i64 3
  v4 = iconst.i64 4
  v5 = iconst.i64 5
  v6 = iconst.i64 6
  v7 = iconst.i64 7
  v8 = iconst.i64 9
  v9 = call.f80 @c_mix7(v1, v2, v3, v4, v5, v6, v7, v0, v8)
  v10 = call.f80 @c_scale(v9, v3)
  ret v10
}

func export @k_vcall(f80, f80) -> f80 {
bb0(v0: f80, v1: f80):
  v2 = iconst.i32 2
  v3 = call.f80 @c_vsum(v2, v0, v1)
  ret v3
}

func export @k_vmix(f64, f80, i32, f80) -> f80 {
bb0(v0: f64, v1: f80, v2: i32, v3: f80):
  v4 = iconst.i32 4
  v5 = call.f80 @c_vmix(v4, v0, v1, v2, v3)
  ret v5
}

func export @k_drop() {
bb0:
  v0 = iconst.i64 0
  br bb1(v0)
bb1(v1: i64):
  v2 = call.f80 @c_tick()
  v3 = iconst.i64 1
  v4 = add.i64 v1, v3
  v5 = iconst.i64 20
  v6 = icmp.i1 slt v4, v5
  condbr v6, bb1(v4), bb2
bb2:
  ret
}

func export @k_swap(f80, f80, i64) -> f80 {
bb0(v0: f80, v1: f80, v2: i64):
  v3 = iconst.i64 0
  br bb1(v0, v1, v3)
bb1(v4: f80, v5: f80, v6: i64):
  v7 = icmp.i1 slt v6, v2
  condbr v7, bb2, bb3
bb2:
  v8 = iconst.i64 1
  v9 = add.i64 v6, v8
  br bb1(v5, v4, v9)
bb3:
  v10 = fsub.f80 v4, v5
  ret v10
}

func export @k_rot(f80, f80, f80, i64) -> f80 {
bb0(v0: f80, v1: f80, v2: f80, v3: i64):
  v4 = iconst.i64 0
  br bb1(v0, v1, v2, v4)
bb1(v5: f80, v6: f80, v7: f80, v8: i64):
  v9 = icmp.i1 slt v8, v3
  condbr v9, bb2, bb3
bb2:
  v10 = iconst.i64 1
  v11 = add.i64 v8, v10
  br bb1(v6, v7, v5, v11)
bb3:
  v12 = fconst.f80 x87:4000:8000000000000000
  v13 = fmul.f80 v6, v12
  v14 = fmul.f80 v13, v12
  v15 = fmul.f80 v7, v12
  v16 = fmul.f80 v15, v12
  v17 = fmul.f80 v16, v12
  v18 = fmul.f80 v17, v12
  v19 = fadd.f80 v5, v14
  v20 = fadd.f80 v19, v18
  ret v20
}

func export @k_fib(i64) -> f80 {
bb0(v0: i64):
  v1 = fconst.f80 x87:0000:0000000000000000
  v2 = fconst.f80 x87:3fff:8000000000000000
  v3 = iconst.i64 0
  br bb1(v1, v2, v3)
bb1(v4: f80, v5: f80, v6: i64):
  v7 = icmp.i1 slt v6, v0
  condbr v7, bb2, bb3
bb2:
  v8 = fadd.f80 v4, v5
  v9 = iconst.i64 1
  v10 = add.i64 v6, v9
  br bb1(v5, v8, v10)
bb3:
  ret v4
}

func export @k_dup(f80, f80, i64) -> f80 {
bb0(v0: f80, v1: f80, v2: i64):
  v3 = iconst.i64 0
  br bb1(v0, v1, v3)
bb1(v4: f80, v5: f80, v6: i64):
  v7 = icmp.i1 slt v6, v2
  condbr v7, bb2, bb3
bb2:
  v8 = iconst.i64 1
  v9 = add.i64 v6, v8
  v10 = fadd.f80 v4, v5
  br bb1(v10, v10, v9)
bb3:
  v11 = fsub.f80 v4, v5
  v12 = fadd.f80 v4, v11
  ret v12
}
"#;

const HARNESS: &str = r#"
#include <math.h>
#include <stdarg.h>
#include <string.h>

typedef long double LD;
LD k_add(LD, LD); LD k_sub(LD, LD); LD k_mul(LD, LD); LD k_div(LD, LD); LD k_neg(LD);
int k_cmp(LD, LD); LD k_sel(int, LD, LD); LD k_max(LD, LD);
LD k_from_i8(signed char); LD k_from_i16(short); LD k_from_i32(int); LD k_from_i64(long);
LD k_from_u8(unsigned char); LD k_from_u16(unsigned short); LD k_from_u32(unsigned); LD k_from_u64(unsigned long);
long k_to_i8(LD); long k_to_i16(LD); long k_to_i32(LD); long k_to_i64(LD);
unsigned long k_to_u8(LD); unsigned long k_to_u16(LD); unsigned long k_to_u32(LD); unsigned long k_to_u64(LD);
LD k_from_f32(float); LD k_from_f64(double); float k_to_f32(LD); double k_to_f64(LD);
int k_i1s(LD); int k_i1u(LD); int k_di1s(double); int k_di1u(double); int k_i1c(void); long k_di8s(double); unsigned long k_di16u(double);
LD k_load(const LD *); void k_store(LD *, LD); LD k_const(void);
LD k_mix(long, long, long, long, long, long, long, LD, long, double);
LD k_call(LD); LD k_vcall(LD, LD); LD k_vmix(double, LD, int, LD); void k_drop(void);
LD k_swap(LD, LD, long); LD k_rot(LD, LD, LD, long); LD k_fib(long); LD k_dup(LD, LD, long);

LD c_scale(LD x, long k) { return x * k; }
LD c_mix7(long a1, long a2, long a3, long a4, long a5, long a6, long a7, LD x, long b) {
    return x + (LD)(a1 + a2 + a3 + a4 + a5 + a6) + a7 * 1000 + b;
}
LD c_vsum(int n, ...) {
    va_list ap; va_start(ap, n);
    LD s = 0;
    for (int i = 0; i < n; i++) s += va_arg(ap, LD);
    va_end(ap);
    return s;
}
LD c_vmix(int n, ...) {
    va_list ap; va_start(ap, n);
    double d = va_arg(ap, double);
    LD a = va_arg(ap, LD);
    int i = va_arg(ap, int);
    LD b = va_arg(ap, LD);
    va_end(ap);
    return (a - b) * n + d + i;
}
static int ticks;
LD c_tick(void) { return ++ticks; }

/* Registers in use on the x87 stack (0 between calls). */
static int x87_depth(void) {
    unsigned short sw, env[14];
    __asm__ volatile("fnstsw %0" : "=m"(sw));
    __asm__ volatile("fnstenv %0; fldenv %0" : "=m"(env));
    int tags = env[4], used = 0;
    for (int r = 0; r < 8; r++) used += ((tags >> (2 * r)) & 3) != 3;
    (void)sw;
    return used;
}

static int same(LD a, LD b) { return memcmp(&a, &b, 10) == 0; }
static LD bits(unsigned short se, unsigned long m) { LD x = 0; memcpy(&x, &m, 8); memcpy((char *)&x + 8, &se, 2); return x; }

int main(void) {
    volatile LD one = 1, three = 3, tiny = 0x1p-63L, big = 1e30L, nan = NAN, inf = INFINITY;
    LD a = one + tiny; /* 1 + 2^-63: not a double */
    if (!same(k_add(a, one), 2 + tiny)) return 1;
    if (!same(k_sub(a, one), tiny)) return 2;
    if (!same(k_mul(a, a), a * a)) return 3;
    if (!same(k_div(one, three), one / three)) return 4;
    if (!same(k_neg(a), -a) || !same(k_neg(0.0L), -0.0L)) return 5;
    LD cs[] = {1, 2, -0.0L, 0.0L, NAN, INFINITY, -INFINITY, 1 + 0x1p-63L};
    for (int i = 0; i < 8; i++)
        for (int j = 0; j < 8; j++) {
            LD x = cs[i], y = cs[j];
            int want = (x < y) | (x <= y) << 1 | (x > y) << 2 | (x >= y) << 3 | (x == y) << 4 | (x != y) << 5;
            if (k_cmp(x, y) != want) return 6;
        }
    if (!same(k_sel(1, a, one), a) || !same(k_sel(0, a, one), one)) return 7;
    if (!same(k_max(one, a), a) || !same(k_max(a, one), a) || !same(k_max(nan, one), one)) return 8;
    if (!same(k_from_i8(-128), -128.0L) || !same(k_from_i16(-32768), -32768.0L) || !same(k_from_i32(-2147483647 - 1), -2147483648.0L)) return 9;
    if (!same(k_from_i64(-9223372036854775807L - 1), -0x1p63L) || !same(k_from_i64(4611686018427387905L), 4611686018427387905.0L)) return 10;
    if (!same(k_from_u8(255), 255.0L) || !same(k_from_u16(65535), 65535.0L) || !same(k_from_u32(4294967295u), 4294967295.0L)) return 11;
    if (!same(k_from_u64(18446744073709551615UL), 18446744073709551615.0L) || !same(k_from_u64(0x8000000000000001UL), 9223372036854775809.0L) || !same(k_from_u64(5), 5.0L)) return 12;
    /* Saturating conversions (FIR semantics), NaN -> 0. */
    if (k_to_i8(200) != 127 || k_to_i8(-200) != -128 || k_to_i8(-2.9L) != -2 || k_to_i8(nan) != 0) return 13;
    if (k_to_i16(1e9L) != 32767 || k_to_i16(-1e9L) != -32768 || k_to_i16(-32768.9L) != -32768) return 14;
    if (k_to_i32(big) != 2147483647 || k_to_i32(-big) != -2147483647 - 1 || k_to_i32(2.9L) != 2 || k_to_i32(-inf) != -2147483647 - 1) return 15;
    if (k_to_i64(0x1p63L) != 9223372036854775807L || k_to_i64(-0x1p63L) != -9223372036854775807L - 1 || k_to_i64(-0x1p63L - 1) != -9223372036854775807L - 1) return 16;
    if (k_to_i64(4611686018427387905.0L) != 4611686018427387905L || k_to_i64(9223372036854775807.0L) != 9223372036854775807L || k_to_i64(nan) != 0) return 17;
    if (k_to_u8(300) != 255 || k_to_u8(-1) != 0 || k_to_u8(-0.5L) != 0 || k_to_u16(65535.9L) != 65535 || k_to_u32(4294967296.0L) != 4294967295u) return 18;
    if (k_to_u64(0x1p64L) != 18446744073709551615UL || k_to_u64(9223372036854775809.0L) != 9223372036854775809UL || k_to_u64(-1) != 0 || k_to_u64(inf) != 18446744073709551615UL) return 19;
    if (k_to_u64(18446744073709551615.0L) != 18446744073709551615UL || k_to_u64(0x1p63L) != 0x8000000000000000UL || k_to_u64(nan) != 0 || k_to_u64(12345.75L) != 12345) return 20;
    /* To i1 (FIR: saturated to [-1, 0] / [0, 1], then the low bit). */
    if (k_i1s(-1) != 1 || k_i1s(-0.5L) != 0 || k_i1s(0.5L) != 0 || k_i1s(5) != 0 || k_i1s(-5) != 1 || k_i1s(nan) != 0) return 38;
    if (k_i1u(1.5L) != 1 || k_i1u(5) != 1 || k_i1u(-3) != 0 || k_i1u(0.75L) != 0) return 39;
    if (k_di1s(-1) != 1 || k_di1s(-0.5) != 0 || k_di1s(5) != 0 || k_di1s(-5) != 1 || k_di1u(1.5) != 1 || k_di1u(5) != 1 || k_di1u(-3) != 0) return 40;
    if (k_i1c() != 3) return 41;
    if (k_di8s(200) != 127 || k_di8s(-200) != -128 || k_di8s(-2.5) != -2 || k_di16u(70000) != 65535 || k_di16u(-1) != 0 || k_di16u(65535.5) != 65535) return 42;
    if (!same(k_from_f64(0.1), (LD)0.1) || !same(k_from_f32(0.1f), (LD)0.1f)) return 21;
    LD third = one / three;
    if (k_to_f64(third) != (double)third || k_to_f32(third) != (float)third) return 22;
    /* One rounding: 1 + 2^-24 + 2^-60 is above the f32 midpoint (via f64
       it would be a tie, rounded to even: 1). */
    if (k_to_f32(1 + 0x1p-24L + 0x1p-60L) != 1 + 0x1p-23f) return 23;
    LD snan = bits(0x7fff, 0xa000000000000000UL), m[2] = {0, 0};
    if (!same(k_load(&snan), snan)) return 24;
    k_store(&m[1], snan);
    if (!same(m[1], snan) || !same(m[0], 0)) return 25;
    if (!same(k_const(), 0.1L)) return 26;
    if (!same(k_mix(100, 2, 3, 4, 5, 6, 7, a, 9, 0.5), a + (7 * 1000 + 9 + 100) + 0.5)) return 27;
    if (!same(k_call(a), c_scale(c_mix7(1, 2, 3, 4, 5, 6, 7, a, 9), 3))) return 28;
    if (!same(k_vcall(a, tiny), a + tiny)) return 29;
    if (!same(k_vmix(0.25, a, 7, one), (a - one) * 4 + 0.25 + 7)) return 30;
    if (x87_depth() != 0) return 31;
    k_drop();
    if (ticks != 20 || x87_depth() != 0) return 32;
    if (!same(k_swap(a, one, 4), a - one) || !same(k_swap(a, one, 5), one - a)) return 33;
    for (long n = 0; n < 7; n++) {
        LD r[3] = {1, 3, 7};
        for (long k = 0; k < n; k++) { LD t = r[0]; r[0] = r[1]; r[1] = r[2]; r[2] = t; }
        if (!same(k_rot(1, 3, 7, n), r[0] + r[1] * 4 + r[2] * 16)) return 34;
    }
    if (!same(k_fib(90), 2880067194370816120.0L)) return 35; /* not a double */
    if (!same(k_dup(1, 2, 3), 12) || !same(k_dup(1, 2, 0), 0)) return 36;
    if (x87_depth() != 0) return 37;
    return 0;
}
"#;

#[test]
fn long_double_code_matches_gcc() {
    if !gcc_available() {
        eprintln!("skipping: gcc not available");
        return;
    }
    let tmp = tmp_dir("fir");
    let harness_c = tmp.join("harness.c");
    let harness_o = tmp.join("harness.o");
    std::fs::write(&harness_c, HARNESS).unwrap();
    let g = Command::new("gcc").args(["-std=gnu11", "-O1", "-c", "-o"]).arg(&harness_o).arg(&harness_c).output().unwrap();
    assert!(g.status.success(), "{}", String::from_utf8_lossy(&g.stderr));

    let parsed = frc_ir::parser::parse_module(FIR).unwrap_or_else(|e| panic!("line {}: {}", e.line, e.message));
    let errs = frc_ir_verifier::verify_module(&parsed);
    assert!(errs.is_empty(), "{errs:#?}");

    for opt in [OptLevel::O0, OptLevel::O1, OptLevel::O2, OptLevel::O3] {
        let mut module = parsed.clone();
        let mut pm = PassManager::for_level(opt);
        pm.verify = true;
        pm.run(&mut module);
        for backend in [BackendKind::Native, BackendKind::Cranelift] {
            let opts = Options { backend, opt_level: opt, verify_ir: true, ..Options::default() };
            let mut stats = CompileStats::new("x87.fir".into(), opt, &opts.target);
            let obj = codegen(&module, &opts, &mut stats).unwrap_or_else(|e| panic!("{backend:?} -{}: {e}", opt.name()));
            let obj_path = tmp.join("x87.o");
            std::fs::write(&obj_path, &obj.bytes).unwrap();
            let exe = tmp.join("x87");
            frc_codegen::link::link_executable(&[harness_o.clone(), obj_path], &exe, &frc_codegen::link::LinkOptions::new()).unwrap();
            let status = Command::new(&exe).status().unwrap();
            assert_eq!(status.code(), Some(0), "check #{:?} failed with {backend:?} at -{}", status.code(), opt.name());
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Callee side of the C-level calling-convention test: `long double`
/// parameters among integer, float and double ones (registers and stack,
/// 16-byte alignment holes, XMM registers exhausted), results in `st0`,
/// variadic functions reading `long double` with `va_arg`.
const ABI_LIB: &str = r#"
#include <stdarg.h>
typedef long double LD;
LD ld_mix(int a, LD x, double d, LD y, long b, float f, LD z) { return x * a + d + y * 2 + b + f + z * 4; }
LD ld_stack(long a1, long a2, long a3, long a4, long a5, long a6, LD x, long a7, LD y,
            double d1, double d2, double d3, double d4, double d5, double d6, double d7, double d8, double d9, LD w) {
    return x + a7 * 1000 + y * 3 + w * 5 + (a1 + a2 + a3 + a4 + a5 + a6) * 0.5L + (d1 + d2 + d3 + d4 + d5 + d6 + d7 + d8) + d9 * 0x1p-40L;
}
LD ld_va(int n, ...) {
    va_list ap; va_start(ap, n);
    LD s = 0;
    for (int i = 0; i < n; i++) {
        switch (i % 3) {
        case 0: s = s * 3 + va_arg(ap, LD); break;
        case 1: s += va_arg(ap, double); break;
        default: s -= va_arg(ap, int); break;
        }
    }
    va_end(ap);
    return s;
}
/* Integers overflow to the stack first: the long doubles after them are
   at 16-byte aligned offsets of the overflow area, after holes. */
LD ld_vstack(int n, ...) {
    va_list ap; va_start(ap, n);
    long s = 0;
    for (int i = 0; i < n; i++) s = s * 10 + va_arg(ap, int);
    LD x = va_arg(ap, LD);
    int k = va_arg(ap, int);
    LD y = va_arg(ap, LD);
    va_end(ap);
    return x * 1000 + y + s + k * 0x1p-20L;
}
LD ld_ptr(LD *p, LD k) { *p *= k; return *p + 0x1p-63L; }
double ld_to_d(LD x) { return x; }
float ld_to_f(LD x) { return x; }
LD d_to_ld(double d, float f) { return (LD)d + f; }
unsigned long ld_to_u(LD x) { return x; }
long ld_to_l(LD x) { return x; }
LD u_to_ld(unsigned long u) { return u; }
int ld_cmp(LD a, LD b) { return (a < b) | (a == b) << 1 | (a > b) << 2 | (a != a) << 3; }
/* Results in two registers, and structs passed by value in memory next to
   a long double in the same call. */
struct DD { double a, b; };
struct DD ld_split(LD x) { struct DD r = { (double)x, (double)(x - (double)x) }; return r; }
struct LI { long a; double b; };
struct LI ld_li(int k, LD x) { struct LI r = { (long)(x * k), (double)(x / k) }; return r; }
struct BIG { long v[5]; };
LD ld_big(struct BIG b, LD x, long k, struct BIG c) { return x * (b.v[0] + b.v[4]) + k + c.v[2]; }
struct LL { long a, b; };
struct LL ld_ll(LD x, long k) { struct LL r = { (long)x, (long)(x * k) }; return r; }
"#;

/// Caller side: prints every result exactly (`%La`).
const ABI_MAIN: &str = r#"
#include <stdio.h>
typedef long double LD;
LD ld_mix(int, LD, double, LD, long, float, LD);
LD ld_stack(long, long, long, long, long, long, LD, long, LD, double, double, double, double, double, double, double, double, double, LD);
LD ld_va(int, ...);
LD ld_vstack(int, ...);
LD ld_ptr(LD *, LD);
double ld_to_d(LD); float ld_to_f(LD); LD d_to_ld(double, float);
unsigned long ld_to_u(LD); long ld_to_l(LD); LD u_to_ld(unsigned long);
int ld_cmp(LD, LD);
struct DD { double a, b; };
struct DD ld_split(LD);
struct LI { long a; double b; };
struct LI ld_li(int, LD);
struct BIG { long v[5]; };
LD ld_big(struct BIG, LD, long, struct BIG);
struct LL { long a, b; };
struct LL ld_ll(LD, long);
int main(void) {
    LD a = 1 + 0x1p-63L, t = 1.0L / 3;
    printf("%La\n", ld_mix(3, a, 0.5, t, -7, 0.25f, a));
    printf("%La\n", ld_stack(1, 2, 3, 4, 5, 6, a, 7, t, 1, 2, 3, 4, 5, 6, 7, 8, 9, a));
    printf("%La\n", ld_va(7, a, 2.5, 3, t, 0.125, -4, 1.0L));
    printf("%La\n", ld_va(2, t, 1e300));
    printf("%La %La\n", ld_vstack(6, 1, 2, 3, 4, 5, 6, a, 7, t), ld_vstack(5, 1, 2, 3, 4, 5, t, 9, a));
    LD m = 1.5L;
    LD r = ld_ptr(&m, a);
    printf("%La %La\n", r, m);
    printf("%a %a %La\n", ld_to_d(t), (double)ld_to_f(1 + 0x1p-24L + 0x1p-60L), d_to_ld(0.1, 0.1f));
    printf("%lu %ld %La\n", ld_to_u(18446744073709551615.0L), ld_to_l(-4611686018427387905.0L), u_to_ld(0x8000000000000001UL));
    printf("%d %d %d %d\n", ld_cmp(1, a), ld_cmp(a, a), ld_cmp(a, 1), ld_cmp(0.0L / 0.0L, 1));
    struct DD dd = ld_split(t);
    struct LI li = ld_li(3, a * 1e6L);
    printf("%a %a %ld %a\n", dd.a, dd.b, li.a, li.b);
    struct BIG b1 = {{1, 2, 3, 4, 5}}, b2 = {{6, 7, 8, 9, 10}};
    printf("%La\n", ld_big(b1, a, 7, b2));
    struct LL ll = ld_ll(a * 1e6L, 3);
    printf("%ld %ld\n", ll.a, ll.b);
    return 0;
}
"#;

/// The C frontend and each backend, against gcc on both sides of every
/// call: (frcc callee, gcc caller), (gcc callee, frcc caller), frcc alone
/// and the two backends with each other print exactly what gcc alone
/// prints, at -O0 and -O2.
#[test]
fn long_double_calls_between_frcc_and_gcc() {
    cross_check("abi", ABI_LIB, ABI_MAIN, 12);
}

/// Structs and unions with a `long double` passed and returned by value
/// (step L6), as gcc 13 does it: exactly one `long double` (`struct A`,
/// `union V`, nested `struct W`) is returned in `%st0`; with an integer
/// in the same eightbytes it is INTEGER (`union L`: `rax`:`rdx`); `union U`
/// (`long double` + `int`) and larger ones are MEMORY (hidden pointer);
/// every one of them is an argument in memory at a 16-byte aligned offset,
/// after holes; `va_arg` reads them from the overflow area aligned to 16.
#[test]
fn long_double_aggregates_between_frcc_and_gcc() {
    cross_check("agg", AGG_LIB, AGG_MAIN, 8);
}

const AGG_LIB: &str = r#"
#include <stdarg.h>
typedef long double LD;
struct A { LD x; };
struct B { char c; LD x; };
union U { LD x; int i; };
union V { LD x; LD y; };
struct W { struct { LD x[1]; } in; };
struct E { long a[3]; };
union L { LD x; long a[2]; };
/* A 16-byte aligned struct after an odd number of stack eightbytes, in a
   signature without any long double scalar (Cranelift: entry adapter),
   and read with va_arg after an int on the stack. */
/* A member that is MEMORY on its own (union U) makes the whole MEMORY;
   one of class X87 (struct A) merges with the ints: INTEGER, INTEGER. */
union N1 { int i[4]; void *p; union U u; };
union N2 { int i[4]; struct A a; };
union N1 mk_n1(int k) { union N1 r; r.i[0] = k; r.i[1] = 2 * k; r.i[2] = 3; r.i[3] = 4; return r; }
union N2 mk_n2(int k) { union N2 r; r.i[0] = k; r.i[1] = -k; r.i[2] = 5; r.i[3] = 6; return r; }
long use_n(union N1 a, long x, union N2 b) { return a.i[0] + a.i[1] * 10 + a.i[3] + x + b.i[1] * 100 + b.i[2]; }
/* A flexible array member is not part of the value, even when its element
   type is MEMORY on its own: both are INTEGER (rdi, rax) with gcc. */
struct Big3 { long a, b, c; };
struct F1 { long n; struct Big3 fam[]; };
struct F2 { long n; struct B fam[]; };
long take_f(struct F1 s, long k, struct F2 t) { return s.n * 10 + k + t.n * 100; }
struct F1 give_f(long n) { struct F1 s; s.n = n; return s; }
long ab(long r1, long r2, long r3, long r4, long r5, long r6, long s0, struct A a, int k) { return (long)(a.x * 4) + s0 * 100 + k + r1 + r6; }
long vab(int n, ...) {
    va_list ap; va_start(ap, n);
    long s = 0;
    for (int i = 0; i < 6; i++) s = s * 10 + va_arg(ap, int);
    struct A a = va_arg(ap, struct A);
    int k = va_arg(ap, int);
    struct B b = va_arg(ap, struct B);
    va_end(ap);
    return s + (long)(a.x * 4) * 1000000 + k + b.c + (long)(b.x * 8);
}
union L mk_l(LD x, long k) { union L r; r.a[0] = k; r.a[1] = -k; (void)x; return r; }
LD use_l(union L l, LD x) { return l.a[0] + l.a[1] * 2 + x; }
struct A mk_a(LD x) { struct A r = {x * 2}; return r; }
struct B mk_b(char c, LD x) { struct B r = {c, x + 1}; return r; }
union U mk_u(LD x) { union U r; r.x = x / 4; return r; }
union V mk_v(LD x) { union V r; r.y = x - 3; return r; }
struct W mk_w(LD x) { struct W r; r.in.x[0] = -x; return r; }
LD take(long s0, long r2, long r3, long r4, long r5, long r6, long s1, struct A a, long s2, struct B b, struct E e, union U u, long s3, LD x, struct A a2, union V v, struct W w) {
    return a.x * 1 + b.x * 10 + b.c + u.x * 100 + x * 1000 + a2.x * 10000 + v.y + w.in.x[0] + s0 + s1 * 2 + s2 * 3 + s3 * 4 + e.a[0] + e.a[2] * 5 + r6;
}
LD vtake(int n, ...) {
    va_list ap; va_start(ap, n);
    LD s = 0;
    for (int i = 0; i < n; i++) {
        long k = va_arg(ap, long);
        struct A a = va_arg(ap, struct A);
        struct B b = va_arg(ap, struct B);
        union U u = va_arg(ap, union U);
        s = s * 3 + k + a.x + b.c + b.x * 2 + u.x * 7;
    }
    va_end(ap);
    return s;
}
"#;

const AGG_MAIN: &str = r#"
#include <stdio.h>
typedef long double LD;
struct A { LD x; };
struct B { char c; LD x; };
union U { LD x; int i; };
union V { LD x; LD y; };
struct W { struct { LD x[1]; } in; };
struct E { long a[3]; };
union L { LD x; long a[2]; };
union N1 { int i[4]; void *p; union U u; };
union N2 { int i[4]; struct A a; };
union N1 mk_n1(int); union N2 mk_n2(int); long use_n(union N1, long, union N2);
struct Big3 { long a, b, c; };
struct F1 { long n; struct Big3 fam[]; };
struct F2 { long n; struct B fam[]; };
long take_f(struct F1, long, struct F2); struct F1 give_f(long);
long ab(long, long, long, long, long, long, long, struct A, int);
long vab(int, ...);
union L mk_l(LD, long); LD use_l(union L, LD);
struct A mk_a(LD); struct B mk_b(char, LD); union U mk_u(LD); union V mk_v(LD); struct W mk_w(LD);
LD take(long, long, long, long, long, long, long, struct A, long, struct B, struct E, union U, long, LD, struct A, union V, struct W);
LD vtake(int, ...);
int main(void) {
    LD t = 1.0L / 3;
    struct A a = mk_a(t); struct B b = mk_b('q', t); union U u = mk_u(t); union V v = mk_v(t); struct W w = mk_w(t);
    printf("%La %d %La %La %La %La\n", a.x, b.c, b.x, u.x, v.y, w.in.x[0]);
    struct E e = {{5, 6, 7}};
    printf("%La\n", take(1, 2, 3, 4, 5, 6, 7, a, 8, b, e, u, 9, t, a, v, w));
    printf("%La\n", vtake(2, 11L, a, b, u, 12L, a, b, u));
    printf("%La\n", vtake(1, 13L, mk_a(5), mk_b('z', 2), mk_u(9)));
    union L l = mk_l(t, 41);
    printf("%ld %ld %La\n", l.a[0], l.a[1], use_l(l, t));
    struct A h = {2.25L};
    printf("%ld %ld\n", ab(1, 2, 3, 4, 5, 6, 7, h, 8), vab(0, 1, 2, 3, 4, 5, 6, h, 9, mk_b('k', 1.5L)));
    union N1 n1 = mk_n1(7);
    union N2 n2 = mk_n2(9);
    printf("%d %d %d %ld\n", n1.i[1], n2.i[0], n2.i[1], use_n(n1, 1000, n2));
    struct F1 f1 = give_f(4);
    struct F2 f2;
    f2.n = 6;
    printf("%ld %ld\n", f1.n, take_f(f1, 5, f2));
    return 0;
}
"#;

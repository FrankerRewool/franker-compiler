# Optimizer (milestone 4: optimizer depth)

The optimizer works on FIR (`docs/FIR.md`). It has **function passes**
(one function at a time, run on several threads — `docs/PARALLEL.md`) and
**module passes** (the whole module, one thread). `PassManager::for_level`
builds the pipeline of an optimization level; `frcc fir FILE --passes
a,b,c` runs any list of passes once each, in order (`frcc fir
--list-passes`).

## Pipelines

| Level | Pipeline |
|-------|----------|
| `-O0` | nothing |
| `-O1` | builtins (once) → globaldce → scalar cleanup ×2 → inline (≤ 12 instructions), ipcp, globaldce → scalar cleanup ×2 on changed functions |
| `-O2` | builtins (once) → globaldce → scalar cleanup ×4 → inline (≤ 40), ipcp, globaldce → scalar cleanup ×4 on changed functions → licm, strength-reduce, unroll (≤ 16 iterations, ≤ 160 instructions) → scalar cleanup ×4 on changed functions → iv-widen, unroll-partial, vectorize (128-bit vectors; 256-bit with `-m avx2`) → rotate (every loop with `--backend cranelift`), licm, promote → scalar cleanup + licm ×4 on changed functions |
| `-O3` | as `-O2`; inline ≤ 100, unroll ≤ 64 iterations / 600 instructions |
| `-Os`, `-Oz` | as `-O2` without strength reduction, partial unrolling and vectorization; inline ≤ 8, unroll ≤ 2 iterations / 16 instructions. The two levels are the same today (a smaller `-Oz` limit made code *bigger*, see below) |

*Scalar cleanup* = simplify-cfg, sroa, mem2reg, instcombine, const-fold,
sccp, simplify-cfg, dead-params, cse, select-form, dse (not at `-O1`),
dce, simplify-cfg. "×4" means the group repeats up to four times while it
changes something. The limits are `GrowthLimits::for_level`.

**Unreachable functions first.** `globaldce` runs right after
`builtins`, before the first cleanup: a function nothing can reach (an
unused `static inline` function of a header) is removed before any pass
works on it. A header-heavy unit is mostly such functions (OpenSSL's
`ssl/ssl_utst.c`: 1,079 functions lowered, none left after optimization),
and the first cleanup used to clean each of them up to four times
(`docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md` §5.1). It is safe because no
pass adds a reference to a function the module does not already reach:
`builtins` only rewrites the calls it finds, inlining copies the bodies of
reachable functions, and function passes cannot add functions. The
`globaldce` after `inline`/`ipcp` stays for the functions inlining leaves
unused. Dead callers no longer count when inlining and `ipcp` look at a
function's callers, so a `static` function called once by a live and once
by a dead function can now be inlined into its only remaining caller.
Test: `unreachable_functions_are_removed_before_the_first_cleanup`
(`frc-driver/tests/function_codegen.rs`).

**Changed functions only.** The cleanup after the module passes and the
one after the loop passes run only on the functions that something
changed since their last cleanup: a caller inlining wrote into, a
function `ipcp` rewrote, a function a loop pass transformed (LICM alone
does not count: moving instructions creates no new work), and a function
whose previous cleanup stopped at the iteration limit without reaching a
fixed point. The set is deterministic, so the result does not depend on
the number of threads. A test checks that no pass claims a change it did
not make at a fixed point
(`passes_at_a_fixed_point_report_no_change`): such a pass would keep every
function in the set.

**Inlining limits.** A callee is inlined when it has at most the level's
limit of instructions, or when it is `static`, called exactly once and its
address is not taken (inlining it removes it) and it has at most 20 times
the limit (not at `-O1`). Either way a caller grows at most to twice its
size plus 300 instructions and never beyond 3000 instructions through
inlining: later passes and both backends are superlinear in the size of a
function (measured: before this cap, inlining 300 small functions into
their caller made Cranelift take 3 s instead of 60 ms for that unit).

## Analyses (`crates/frc-optimizer/src/analysis/`)

* **Loops** (`loops.rs`): natural loops from back edges `t → h` with `h`
  dominating `t`; loops with the same header are one loop; innermost
  first. `ensure_preheaders` gives every loop a preheader (a block that
  only branches to the header, the header's only predecessor outside the
  loop), creating one when needed — also when the header is the entry
  block. Irreducible cycles are not loops for the passes.
* **Pointer provenance, escape and alias** (`alias.rs`): every pointer is
  traced to its base — a stack slot, a global or unknown (parameter,
  loaded pointer, call result, `inttoptr`) — with a constant byte offset
  when known. A stack slot **escapes** when a pointer into it is stored,
  passed to a call, returned, passed to a block, converted to an integer
  or selected. Two accesses do not alias when their bases differ (two
  slots, two globals, a slot and a global, an unknown pointer and a slot
  that does not escape) or when their constant ranges in the same object
  are disjoint. A call cannot touch a slot that does not escape; nothing
  may write a `const` global (doing so is undefined behaviour in C).
  The analysis of a function costs time in the size of that function
  only: what it needs of the module (whether a global is `const`, its
  size, the memory effect of a callee) is read from the module when
  asked. It used to copy three module-sized tables for every function,
  on every `cse` run, which made `cse` and `sroa` quadratic in the number
  of functions (`docs/FRANKER_NATIVE_OPTIMIZATION_AUDIT.md` §5.2;
  `benchmarks/tools/opt_scaling.py` checks it).
  Volatile accesses are barriers.

## Loop and memory optimizations after milestone 4

Audit before this work (what existed, on `1f19e01`):

| Item | Before | Now |
|---|---|---|
| Type-based alias analysis | none: base/escape analysis only (`alias.rs`) | `typed_accesses` from irgen, used by every alias query |
| Loop rotation | franker-native emitted loops rotated (block layout); FIR none | `rotate` (FIR), where it enables LICM/promotion |
| IV elimination | `strength-reduce` (mul/shift → additive IVs); no widening, no LFTR | `iv-widen`: the `i32` counter whose extension indexes memory becomes an `i64` counter (the extension and the old counter disappear) |
| Store promotion | none (`licm` hoisted loads only; `cse` forwarded within a block) | `promote` |
| Partial unrolling | `unroll` only unrolled completely | `unroll-partial` (×2) and interleaving of vector loops (×2) |
| Vectorization | none: FIR scalar only, backend scalar SSE only | `vectorize` (SSE2, 128 bits), vector types in FIR, both backends |

**TBAA** (`analysis/alias.rs`, irgen `lvalue_at`). irgen marks a load or
store "typed" when it accesses a scalar of a non-character type through
an lvalue of that type, not a bit-field, with no union member anywhere in
the lvalue expression (C allows reading another union member through the
union). Two typed accesses of different FIR types (vectors: lane types) do
not alias. Unmarked accesses (`memcpy`, character accesses, everything a
pass creates without copying the mark) alias anything — the safe default.
The inliner, rotation, unrolling and the vectorizer copy the mark.
`FRCC_DISABLE_PASSES=tbaa` drops the marks (like gcc's
`-fno-strict-aliasing`). The alias analysis also learnt to compare
constant offsets from the same unknown pointer (`s->sum` and `s->count`
through the same `s` do not overlap).

**`rotate`** turns `H: test; B: body; br H` into a guard in the preheader
and the test at the bottom of the body. The body then runs whenever the
loop is entered, so LICM may hoist its loads ("in the header") and stores
in it can be promoted. Only loops with one latch, one exit (the test) and
a header of at most 16 side-effect-free instructions, and only when the
body loads or stores a loop-invariant address — rotating other loops gains
nothing at FIR level (franker-native lays loops out rotated anyway) and
made `strings` slower: a rotated loop whose test and back edge both carry
values costs the native backend moves on both edges.

**`promote`** keeps a memory location (`p + off` of type `T`, `p`
invariant) in a loop variable: one load in the preheader, one store on the
exit edge. Every instruction of the loop that may touch the location (alias
analysis, TBAA included; calls, `memcpy`) must be a load or store of
exactly that location, all of them in blocks that run every iteration, at
least one a store (so the loop wrote it anyway, and the preheader load
cannot fault), and the loop must leave only from its latch (rotated loops).
At most 4 locations per loop.

**`iv-widen`**: an `i32` counter `i` with step +1 and test `i < n` (`ult`
with zero extension) cannot wrap on the back edge, so `ext(i)` is itself a
counter: `ext(i0)`, `+1`, `ext(i) < ext(n)`. The extensions become the new
`i64` counter, other uses of `i` read its `trunc`, and the old counter is
removed when only its increment used it. Removes the `movsxd` from every
loop indexing arrays with `int`.

**`unroll-partial`**: an innermost loop `H: i < n; B: body; i += s`
(constant `s > 0`, one body block of at most 16 instructions, no calls)
gets a loop of two copies of the body in front of it, run while `i <
i0 + ((n - i0) & -2s)`; the original loop does the remaining iteration.
Loop-carried values thread through the copies in order, so reductions are
unrolled exactly. Loops the vectorizer will take are left to it.

**`vectorize`** (module comment in `passes/vectorize.rs`): innermost loops
`H: i < n; B: body; i += 1` whose body addresses elements `a[i]` (unit
stride, `ext(i) << k` from an invariant base) of one lane size and does
lane-wise arithmetic (`fadd fsub fmul fdiv`, `add sub and or xor`, shifts
by constants) on them and on invariant scalars (splats). A vector loop of
`VF = 16 / size` lanes runs in front of the original, which does the rest.
Two copies of the vector body per iteration when it is small (≤ 12
instructions; `FRCC_DISABLE_PASSES=interleave` turns that off). Memory:
accesses through the same base must be the same element; different bases
must be proven independent (different objects, TBAA) or are checked at run
time — the vector loop runs only when every such pair is 0 or at least 16
bytes apart. Integer reductions, several element sizes with conversions,
conditional bodies and AVX2 came later (sections below); no float
reductions (they would reassociate roundings), no gathers.

**Results** (raw: `benchmarks/results/2026-11-17-loop-opt-x86_64-linux.md`;
median of 5 code layouts, ms, `-O2`, against `1f19e01`):

| Program | native before | after | Cranelift before | after | gcc -O2 |
|---|---:|---:|---:|---:|---:|
| `matmul` | 29.8 | 18.0 (−40 %) | 55.4 | 22.8 (−59 %) | 22.5 |
| `kernels` (new) | 238.4 | 83.6 (−65 %) | 373.2 | 106.3 (−72 %) | 72.5 |
| `nbody_int` | 200.1 | 195.5 (−2 %) | 132.9 | 130.7 | 125.2 |
| `struct_abi` | 215.5 | 214.7 | 190.6 | 192.6 | 414.7 |
| `sieve` | 443 | 439 | noise (±20 %) | | |
| `strings` | 65.0 | 69.8 (+7 %) | 67.4 | 66.3 | 41.2 |

`matmul`'s inner loop is a vector loop of two `f64x2` steps per iteration
without `movsxd` (native now faster than gcc -O2, which does not vectorize
it at -O2 on this compiler). `kernels`: `daxpy` and `iadd` (behind a
run-time check) are vectorized; `vscale` is not — when the vectorizer runs,
its `v->n` load is still in the loop header and `v->data` is loaded in the
body; rotation and LICM, which run after it, move both out of the loop
(TBAA + rotation), and `unroll-partial` doubles it (vectorized since
2026-11-18: the vectorizer hoists such loads itself); `accumulate`'s two
counters stay in registers (TBAA + promotion), `isum` (a widening
reduction) is unrolled. `strings` +7 %: the code of its hot loops is shorter, but
four of their branches now cross 32-byte boundaries (JCC erratum of this
CPU; evidence in the results file) — a placement effect, not fixed.
Contribution measured by turning passes off: `unroll-partial` −16 % on
`kernels` (nothing elsewhere), interleaving −6 % on `matmul`.

Cost: the optimizer takes 13–15 % longer on units with many loops (whole
`-O2` builds +10 %, +3 % without loops); `.text` +14 % at `-O2`
(vector loops come with a check and the scalar loop; `unroll-partial`
alone was +14 % with four copies, hence two), unchanged at `-Os`.

Correctness: `tests/fir/{tbaa,rotate,promote,ivwiden,unroll_partial,vectorize}.fir`
(positive and negative cases), `tests/programs/24_aliasing.c` (unions
locally and through pointers, character access, bit-field next to a
`short`, `memcpy`, same-type pointers), `25_loop_memory.c` (zero-trip
loops, `break`, aliasing accumulators, a call reading a promoted global),
`26_vectorize.c` (overlapping pointers 8 and 16 bytes apart, identical
pointers, trip counts and starts around the vector width, unsigned and
`long` counters, integer shifts, f32, invariant stores),
`27_induction.c` (counters ending at `INT_MAX`/`UINT_MAX`, negative
starts, `<=` loops, reductions of every length 0–9): every level, both
backends, against gcc. Mutations: without the union exclusion
`24_aliasing.c` fails; without the run-time alias check `26_vectorize.c`
fails. `cargo test --workspace` 237 passed; `frc-fuzz --mode diff --levels
all` 500 + 600, `--mode abi` 300 + 300, `--mode frontend` 1000 + 2000:
0 failures.

### Vector reductions (2026-11-17, after the loop optimizations)

Audit of the remaining M4 follow-ups on `a3972a0`, before this work (code,
tests and generated code inspected): none of the five was partly done.
Vector reductions — a loop-carried value made `vectorize` reject the loop
(`@reduce` in `vectorize.fir` checked that). Widening/narrowing — no vector
casts in FIR, a `Cast` in the body or two lane sizes rejected the loop.
Conditional bodies — only two-block loops, no vector compare/select in
FIR. AVX — FIR vectors are 128 bits, franker-native emits legacy SSE2
only and has no CPU-feature model; Cranelift uses the host's features
(VEX-encoded 128-bit instructions here), but Cranelift 0.135 has no
256-bit vector types. LFTR — only what `iv-widen` does. The differential
fuzzer did not reach the vectorizer at all (constant trip counts ≤ 6,
indices masked `& 7`).

**What is done now.** `vectorize` takes loops that carry, besides the
counter, integer reductions: a header parameter `s` (`i32`/`i64`, the lane
type) whose only use in the loop is its update `s' = s op x` — `op` one of
`add and or xor` with `s` on either side, or `s - x` — where `x` is a lane
value. The vector loop keeps a vector accumulator per reduction, started
as the identity (0; all ones for `and`) in every lane and updated lane-wise
(`s - x` accumulates `-x`); on leaving it, the new FIR instruction `reduce`
combines the lanes (`add` for subtraction) and the result is combined with
`s`'s value before the loop, which then enters the scalar loop for the
remaining iterations. In wrap-around arithmetic these operations are
associative and commutative, so the result is the scalar loop's exactly.
Interleaved copies chain the same accumulator. A loop may also store (the
memory rules above apply) and carry several reductions. Not taken: float
reductions (rounding order; gcc needs `-ffast-math` for them too), `x - s`,
multiplication (no `pmulld` in SSE2), min/max (no vector compares yet), a
reduction also read elsewhere in the loop (a scan such as a prefix sum),
widening reductions (`long += int`: widening is the next item).

Backends: Cranelift extracts the lanes and combines them; franker-native
folds the halves with `pshufd` + the lane operation (twice for four lanes)
and moves lane 0 out with `movd`/`movq`, and now moves 128-bit block
parameters on edges (`movups`; `docs/NATIVE_BACKEND.md`). A splat of 0 is
`pxor`. `unroll-partial` leaves the newly vectorizable loops to the
vectorizer (as before for the others).

**Results** (raw: `benchmarks/results/2026-11-17-vector-reductions-x86_64-linux.md`;
median of 5 code layouts, ms, `-O2`, against `a3972a0`; new benchmark
`reductions.c`: int/long sums, xor checksum, and/or masks, a copy that sums):

| Program | native before | after | Cranelift before | after | gcc -O2 |
|---|---:|---:|---:|---:|---:|
| `reductions` (new) | 171.3 | 52.4 (−69 %) | 298.7 | 86.4 (−71 %) | 81.8 |
| `matmul` | 18.1 | 18.0 | 22.8 | 22.9 | 22.6 |
| `kernels` | 83.8 | 82.6 | 105.7 | 105.8 | 71.5 |
| `nbody_int` | 195.0 | 196.4 | 130.8 | 130.5 | 125.3 |
| `strings` | 69.9 | 69.8 | 66.3 | 66.3 | 41.1 |
| `struct_abi` | 214.5 | 214.8 | 192.3 | 192.5 | 414.2 |
| `sieve` | 406.8 | 411.1 | 427.4 | 501.5 | 396.4 |

`nbody_int`: only its final checksum loop (run once) is vectorized.
`sieve`: its `.text` is byte-identical before and after (both backends);
the Cranelift median moved by machine/placement noise (ranges 418–446 and
480–580 ms). The other differences are within the ranges.
`kernels`: its reductions widen, nothing changed.

Cost: `.text` of `reductions` +24 % (native) / +16 % (Cranelift); a unit of
2000 functions that each contain a two-reduction loop +45 % (vector loop,
its check, the lane combination and the scalar loop instead of a loop
unrolled twice); unchanged elsewhere and at `-Os`/`-Oz` (no vectorization
there). Compile time (`-j1`, minimum of 15 interleaved runs): equal within
1 % on 5000 small functions with loops and on `compile_large.c`; on the
2000-reduction unit the optimizer is 33 % faster (621 → 418 ms) because the
vectorizer replaces the ×2 unrolling whose copies the cleanup passes then
processed.

Correctness: `tests/fir/vectorize_reduce.fir` (i32 sum, i64 subtraction
and xor with the accumulator on the right, `and` from all ones; float sum,
`x - s`, product and a sum also stored stay scalar),
`tests/fir/reduce_roundtrip.fir` (parse/print/dce of `reduce`), the
verifier test `checks_reductions`, `pshufd` immediates against GNU `as`,
`tests/programs/28_reductions.c` (trip counts 0–20 and odd starts, i32/i64/
unsigned with wrap-around, sub/xor/and/or, two reductions in one loop, a
reduction next to a store through an overlapping pointer, scan/product/
float sum that must stay scalar): every level, both backends, against gcc.
Mutations: identity 0 for `and`, combining a subtraction by `sub`, or not
chaining the accumulator between interleaved copies each make
`28_reductions.c` fail. `frc-fuzz` now generates array loops (reductions
into a local, element-wise stores through pointers at run-time offsets,
`int`/`unsigned`/`long` counters, run-time bounds); 40 generated programs
contain 145 vector reductions (`generated_programs_exercise_the_vectorizer`).
Bug found on the way, in the new generator code itself: its reductions first
added into the global `gacc`, which `main` updates with `gacc += fN(...)` —
whether that reads `gacc` before or after the call is unspecified in C (gcc
reads it after, frcc before), so 269 of 300 programs "failed" even at
`-O0`; they now add into a local. `cargo test --workspace` 239 passed;
`frc-fuzz --mode diff --levels all` 300 + 500, `--mode abi` 300,
`--mode frontend` 1000: 0 failures.

### Widening/narrowing, conditional bodies, AVX, LFTR (2026-11-18)

The rest of the M4 follow-ups (audit: `docs/OPTIMIZER.md` above — none
was partly implemented).

**Several element sizes in one loop.** `VF` comes from the narrowest
element type of the body (i8 i16 i32 i64 f32 f64; `16 / size` bytes, 32
with AVX2), and a value of a wider type takes several vectors ("parts", at
most 8): with i8 loads (`VF = 16`) an i32 value is four `i32x4`. Two FIR
instructions convert between lane widths: `widen OP lo|hi x` (the low or
high half of the lanes, twice as wide: `sext`, `zext`, `sitofp` i32 →
f64, `fpromote`) and `narrow OP x, y` (`trunc`, `fdemote`); longer chains
(u8 → i32) are repeated steps. FIR gained the `i8x16`/`i16x8` types. Run-time
alias checks between accesses of different element sizes compare the
accesses' whole ranges (`[base + i0·size, base + n·size)`), the vector
loop runs only when they are disjoint.

**Conditional bodies.** Compares give masks (vector `icmp`/`fcmp`: all ones
or zero per lane, as wide as the compared lanes; `and/or/xor/bnot` of
masks, `select` by a mask, `zext`/`sext` of a mask, `ineg`); unsigned
compares become signed compares of operands with the sign bit flipped
(SSE2 has only signed ones); ordered i64 compares need AVX2. Loop bodies
of several blocks (up to 8, no inner cycle, only the header exits) are
**if-converted** (`passes/ifconvert.rs`): blocks in topological order,
each guarded by a predicate, block parameters become `select` chains over
the incoming edges (also two edges from one `condbr` to one block with
different arguments, as in `x = x < lo ? lo : x`). A block that does not
run in every iteration may contain no store, call or division, and loads
only of addresses the iteration also accesses unconditionally (so
speculating them cannot fault). If-conversion is tried on a copy of the
function and done only when the loop then vectorizes; a cheap test first
(the counter used only for addressing and the test) keeps the cost of
failed attempts out of loop-heavy code. A reduction under a condition —
`s' = select(c, s op x, s)` — accumulates `select(c, x, identity)`.

**Loads hoisted out of the loop.** A load of a loop-invariant address
that no store of the loop may write (`v->data` in `kernels`' `vscale`) is
done once before the vector loop, behind a guard block that enters only
when the loop runs (`i0 < n`), so a pointer that is never dereferenced
when the loop runs zero times is never loaded (tested with `NULL`).

**AVX2 (`-m avx2`).** Opt-in, like gcc's `-mavx2`: the default stays the
x86-64 baseline (SSE2), which every x86-64 CPU runs. The option is part of
the incremental-cache key. The vectorizer then makes 256-bit vectors
(`OptConfig::vector_bytes`, `vectorize-avx` in `frcc fir --passes`), and
uses what AVX2 adds: i32 multiplication (`short * 3` is an int
multiplication in C) and ordered i64 compares. franker-native emits them
in VEX encoding (`docs/NATIVE_BACKEND.md`); Cranelift 0.135 has no 256-bit
vectors on x86-64, so its lowering splits every 256-bit value into two
128-bit halves (block parameters and branch arguments included) — correct
and still faster than SSE2 for some loops, but not 256-bit code.

**Results** (raw: `benchmarks/results/2026-11-18-vector-widen-cond-avx-x86_64-linux.md`;
median of 5 code layouts, ms, `-O2`, against `a3972a0`, i.e. including the
vector reductions):

| Program | native before | now | now `-m avx2` | Cranelift before | now | now `-m avx2` | gcc -O2 | gcc -O2 -mavx2 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `mixed` (new) | 333.0 | 123.7 (−63 %) | 59.7 | 430.7 | 108.6 (−75 %) | 107.8 | 103.6 | 72.8 |
| `reductions` | 170.6 | 51.9 (−70 %) | 39.0 | 299.1 | 86.4 (−71 %) | 55.1 | 81.6 | 47.3 |
| `kernels` | 82.5 | 83.8 | 68.9 | 105.4 | 100.2 (−5 %) | 94.9 | 71.2 | 42.1 |
| `matmul` | 18.1 | 18.2 | 13.5 | 23.0 | 23.0 | 17.1 | 22.7 | 10.0 |
| `nbody_int`, `strings`, `struct_abi`, `sieve` | | equal | equal | | equal | equal | | |

(`sieve` within its noise: ranges in the raw file.) `mixed` with SSE2:
every loop is vectorized; native is slower than Cranelift on it: its
`sad` loop (u8 into long: 8 vectors per value) has 42 stack accesses
(spills) and 72 vector register moves in the listing, Cranelift's 2 stack
accesses — the native allocator's limits (`docs/NATIVE_BACKEND.md`, M6). With AVX2 native is
faster than `gcc -O2 -mavx2` on `mixed` and `reductions`; gcc is faster
on `matmul` and `kernels` (not analysed further).

Cost: code size — a vectorized loop keeps its scalar loop and adds the
vector loop, its checks and conversions: `.text` of `mixed` 1718 → 6843
bytes (native), `sieve` 779 → 1998 (its count loop, u8 into long, in three
copies made by full unrolling of the enclosing loop), `kernels` +5 %,
`nbody_int` +2 %; `-Os`/`-Oz` do not vectorize. Compile time: equal on
5000 small functions with if/else loops (whose if-conversion the cheap
pre-test avoids: +4.4 % optimizer time before it) and `compile_large.c`;
−33 % on a reduction-heavy unit; with `-m avx2` Cranelift's whole
compilation of that unit is 6 % slower (two halves per vector).

Correctness: FileCheck `vectorize_widen.fir`, `vectorize_cond.fir`
(diamonds, conditional sum, unsigned compare, both edges to one block;
conditional store, unsafe conditional load and conditional division stay
scalar), `vectorize_avx.fir`, `vectorize_sse_limits.fir`,
`vector_forms.fir` (parse/print of every vector form); the verifier test
`checks_vector_conversions_and_masks`; `tests/programs/29_vector_widen_cond.c`
(functions called through volatile pointers, so the vectorized functions
themselves run, not inlined copies; NaNs, overlapping arrays of different
element sizes, a NULL pointer with zero trips) at every level and both
backends against gcc, and the vector programs with `-m avx2`; every new
SSE2/AVX encoding against GNU as. Mutations caught: an unguarded hoisted
load, no range check, unsigned compares done signed, the inverted masked
reduction, one edge of `condbr c, b(x), b(y)` dropped. `frc-fuzz`
generates u8–u64 array loops with conversions, selects and conditional
sums (120 programs clean under UBSan/ASan) and `--levels all` includes
-O2/-O3 with AVX2: 0 failures (counts in the raw file). Two test-tool bugs
were found and fixed on the way: an old generator statement
(`gs.d += (long)(...)`) could overflow a signed long (UBSan), and this
work's first test program hashed into a signed long (UB) and read past
what the functions wrote.

**LFTR beyond widening: evaluated, not done.** A counter that LFTR could
replace is a loop parameter used only by its test and its step
(`benchmarks/tools/lftr_candidates.py` lists them in optimized FIR). In
the benchmarks there is one, the 4-iteration `rep` loop of `strings`
(cold); in the end-to-end programs 12 (short loops); in 61 generated
programs none. The typical case — `a[i * 100]` after strength reduction —
has an i32 derived variable that FIR computes in wrap-around arithmetic, so
the rewritten test cannot be proven equivalent (C's no-overflow guarantee
is not in FIR), and x86-64 fuses `cmp`+`jcc`, so the remaining gain is one
`add` per iteration. Without a measurable benefit and without no-wrap
information in FIR, the pass was not written.

### Counted `do`-loops, loops walking down, saturating subtraction (2026-11-21)

Found by profiling zlib's compression (`minigzip -6`, `perf record` /
`perf stat`, both backends against gcc -O2; results in `BENCHMARKS.md`):
`slide_hash` was the largest gap. Its two loops are

```c
p = &s->head[n];
do { m = *--p; *p = (Pos)(m >= wsize ? m - wsize : NIL); } while (--n);
```

— a `do` loop (tested at the bottom), a counter going down to zero, a
pointer walking down — and the vectorizer took none of the three shapes
(it wanted `i < n` at the top, `i += 1` and `a[i]`). gcc -O2 does not
vectorize them either (8 scalar instructions per element).

* **Counted form** (`passes/counted.rs`). A loop whose only exit is the
  test at the end of its latch, on an i32 counter stepped by ±1 against an
  invariant bound (`icmp ne n', X`, or `eq` with the exit on the true edge),
  runs its body `T = zext64(D - 1) + 1` times, `D` the distance from the
  start to the bound in the counter's 32 bits (1 to 2^32 iterations; `D =
  0` is 2^32, as in C). It is rewritten into the top-tested form on an i64
  counter `i` from 0 to `T` that the vectorizer takes; the counter, the
  pointers stepped by constants (`p0 + i * k`) and other stepped integers
  are recomputed from `i` (exact wrap-around arithmetic), other header
  parameters (reductions) are carried. Nothing defined in the loop may be
  used after it and the exit edge passes no values (otherwise the loop is
  left alone). Like if-conversion it is tried on a copy of the function and
  kept only when the loop then vectorizes, so the scalar loop of a loop
  that is not vectorized is unchanged (`FRCC_DISABLE_PASSES=counted-loops`).
* **Negative strides.** An element address `base + ext(i) * -size` (a
  pointer walking down) is accepted when every access of the loop walks the
  same way. Copy `c` of the vector body then accesses the `VF` elements of
  iterations `vi + c*VF ..` at the lowest of their addresses, `size *
  (c*VF + VF - 1)` below the element of `vi`: the vectors hold the
  iterations in reverse lane order, the same order for every value of the
  body, whose operations work lane by lane (reductions do not depend on the
  lane order). The run-time distance check is symmetric and stays; pairs of
  accesses of different sizes that need the range check are not taken
  walking down.
* **Saturating subtraction.** `trunc.t(select(x >= w, x - w, 0))` with `x
  = zext(y)`, `y` lanes of i8/i16 and `w` invariant (also `x > w`, the
  negated compares with the arms swapped, and through `bnot` — the shapes
  if-conversion produces) is `usub_sat(y, min(w, max(t)))` in every lane:
  when the subtraction is taken `w <= x <= max(t)`, so it fits and equals
  `y - w`; otherwise the result is 0, and so is the saturating subtraction
  (`y < w`, or `w > max(t) >= y`). New FIR instruction `usub_sat` (vectors
  of i8/i16 only; `psubusb`/`psubusw`, VEX forms with `-m avx2`; Cranelift's
  `usub_sat`); `w` is clamped once before the loop. The widened compare,
  subtraction and select it replaces are left dead for DCE.

`slide_hash`'s loops become `load.i16x8; usub_sat.i16x8; store` per 8
elements (both backends). Tests: `tests/fir/vectorize_counted.fir`
(counted form, `usub_sat`, two arrays walking down with the distance check
and interleaving; a live-out sum and a counter tested before its update
stay scalar), `tests/programs/33_counted_loops.c` (the three subtraction
shapes on u16 and u8 with `w` 0, 1, 255, 256, 300, 40000, 65535, 65536,
70000, 2^32 - 1 and 1..40 elements; pointers walking up and down, overlapping
by 0, 1, 4 elements; u8 -> u16 walking down; checked with
`-fsanitize=undefined,address` under gcc). Mutations: without the clamp of
`w` and with the forward offsets used walking down the program's output
differs on both backends.

**Front end: short-circuit conditions.** irgen lowered `&&`/`||` as 0/1
values everywhere: `if (a && b)` became a block merging `0` and `zext(b)`
and a second test of the merged value. In a loop condition such as
`longest_match`'s `while (*++scan == *++match && ... && scan < strend)`
every byte compared paid `sete; movzx; cmp; jne` and the copies of both
pointers through the merge block. Conditions (`if`, `while`, `do`, `for`,
`?:`) now branch directly (`branch_on`: `&&`, `||`, `!`, `(_Bool)`, comma),
and blocks are laid out in the order code is emitted into them (they used
to follow creation order, which put an `if`'s blocks after the exit of the
loop around it; franker-native emits blocks in layout order). In value
contexts `a && b` is still a 0/1 `int`. Test:
`crates/frc-irgen/src/tests.rs`
(`short_circuit_conditions_branch_directly_in_evaluation_order`) and the
call-order log of `33_counted_loops.c`.

### Division by constants, `sqrt`, loops rotated for Cranelift (2026-11-21)

From the code-quality audit (`docs/CODEGEN_AUDIT.md`).

* **`divconst`** (inside `instcombine`): `sdiv`/`srem` by 2^k (i32, i64) as
  shifts with the rounding bias for negative dividends; i32
  `udiv`/`urem`/`sdiv`/`srem` by any other constant as the high half of a
  64-bit product with a "magic" multiplier, a shift and (signed) a
  correction, the remainder as `x - q * d` (Hacker's Delight 10-4/10-8;
  `magic_numbers_divide_exactly` checks the multipliers on divisors
  2..3000, 2^k±1 and 1000 random ones, both signs). Not rewritten:
  division by 0 (it traps), by -1, i64 by other constants (FIR has no
  `mulhi`). Cranelift did this itself; franker-native ran `div`/`idiv`
  (`nbody_int` 196.8 → 131.6 ms, `interp` −7 %, `ptrs` −9 %).
  `FRCC_DISABLE_PASSES=div-const`.
* **`builtins`** (`passes/builtins.rs`, once at the start of `-O1`+):
  calls of `sqrt`/`sqrtf` — declared, not defined in the module, with the
  standard prototype — become the new `fsqrt` instruction, with a slow
  path that calls the library only for a NaN result, which keeps `errno`
  exact (as gcc without `-fno-math-errno`). Cranelift `fp` 53 → 48 ms.
  Tests: `tests/fir/builtins_sqrt.fir`, `tests/programs/35_sqrt.c`
  (edges, negative operands and `errno`, an unused result, a hot loop).
* **`rotate-all`**: `OptConfig::rotate_all`, set by the driver for
  `--backend cranelift`, makes `rotate` take every loop it can: Cranelift
  lays blocks out as given, so a loop tested at the top ran a `jcc` and a
  taken `jmp` per iteration (`matmul` −23 %, `reductions` −17 %,
  `kernels` −17 %, `strings` −10 %; `fp` +5 %, within Cranelift's layout
  spread). franker-native keeps the old filter (it rotates in its own
  layout, and rotated FIR costs it moves on both edges).

### Loads across blocks (2026-11-21)

`cse` reused a loaded or stored value only inside its block. A forward
data flow now gives every block the memory locations (pointer, offset,
type) whose content is the same SSA value on every path to it, killed by
stores that may alias (TBAA included), calls/`memcpy`/`memset`/`va_start`
that may write, and volatile accesses (a call also forgets float and
vector values: no callee-saved XMM register, reloading is cheaper); loops
by the optimistic iteration to the fixed point. The value's definition then dominates the block, so a
load there is replaced by it. Functions over 4000 blocks keep the
block-local form. Details and measurements: `docs/CODEGEN_AUDIT.md` (N9).
`FRCC_DISABLE_PASSES=cse-blocks`.

### Select formation (2026-11-21)

`select-form` (`passes/selectform.rs`): a conditional branch whose two
sides reach the same join — directly or through a block with only that
predecessor and at most two instructions that cannot trap, read or write
memory, call or divide — becomes those instructions and at most two
`select`s of the join's integer/pointer arguments; a compare used only by
the branch moves right before its select (franker-native fuses the two
into `cmp; cmovcc`). Float joins are left as branches. Details and
measurements: `docs/CODEGEN_AUDIT.md` (N3). `FRCC_DISABLE_PASSES=select-form`.

### `f80` constants (2026-11-22, `docs/COMPAT_AUDIT.md` step L3)

`fold::eval` (shared by `sccp` and, for every instruction that produces or
reads an `f80`, by `const-fold`) computes `f80` arithmetic, comparisons
and conversions with `frc_float::F80`, which gives the x87 unit's results;
the older `f64` code of `const-fold` never sees an `f80` value. The SCCP
lattice has an `f80` constant. Tests: `tests/fir/f80_const_fold.fir`,
`f80_sccp.fir`, `f80_memory.fir` — every expected value differs from what
`f64` arithmetic would give; five deliberate mutations of the folding
(wrong operation, conversion through `f64`, the `f64` path, an `f64` zero
in `mem2reg`, `fdemote` precision) each fail them.

### Masks and constants (2026-12-06, audit R6)

`instcombine` (`passes/instcombine.rs`), with canonical constants
(`docs/FIR.md`):
* `zext.T (trunc.U x)`, `x` of type `T`, becomes `and.T x, 2^bits(U) - 1`:
  one instruction instead of two, and the mask may then go (next rule).
* `and x, 2^k - 1` is `x` when the bits from `k` up are known to be zero
  in `x` (`upper_bits_zero`, four levels deep): a constant that fits, a
  `zext` from at most `k` bits, an `and` with such an operand, an `ushr`
  by at least `width - k` (and less than the width), an `or`, `xor` or
  `select` of two such values. On `i64`, `(x >> 40) & 0xffffff` is
  `x >> 40`; `(x >> 8) & 0xffffffff` keeps its mask.
* `and x, -1` was removed before, but `0xffffffffu` arrived as the
  non-canonical `iconst.i32 4294967295` and did not match; it does now.
`strength-reduce` and the Cranelift `alloca` lowering create their
constants in canonical form too.

Both backends lower `and x, 0xff / 0xffff / 0xffffffff` on a wider type
as a zero-extending move (`movzx r32, r8/r16`, `mov r32, r32`):
franker-native in its emitter (`docs/NATIVE_BACKEND.md`), Cranelift
through `uextend(ireduce x)` (`FnLower::low_mask` in
`frc-backend-cranelift`). Cranelift's x64 backend lowers the `band`
itself as `and r, imm` (`and r32, 0xffff` takes 6 bytes, `movzx` 3); the
first validation round, before that lowering, gave Cranelift's libcrypto
500 more `and r, 0xff`, 95 more `and r, 0xffff`, 764 fewer `movzx` and
7,825 more bytes of functions (`docs/COMPAT_AUDIT.md` §41.2).

The same round found an overflow: the mask test computed `ku + 1`, which
overflows for `and.i64 x, -1` (a debug build panics; release wraps and
the rule did not fire). Three `frc-fuzz` smoke tests (debug) caught it;
the test is now `ku & (ku + 1) == 0` with wrapping, and
`tests/fir/canonical_masks.fir` has `@all_ones64`. Tests: `tests/fir/canonical_masks.fir`
(eight functions, two of them masks that must stay),
`tests/programs/72_masks_and_constants.c` (masks, round trips, narrow
constants through returns, arguments, memory and compares, checked
against gcc), `frc-ir-verifier::constants_must_be_canonical`.

### Loads from constant tables (2026-12-06, audit R7)

`instcombine` folds a load from a `const` global at a constant offset into
the constant it reads (`const_load` in `passes/instcombine.rs`). The
address is `global_addr @g`, or `ptr_add` of it and a constant, plus the
load's own offset; the value is read from the initializer (little-endian,
then put in canonical form; all zero for `= zero`). Keccak's
`ROL64(A[y][x], rhotates[y][x])` with constant indexes gets a constant
count, its `offset == 0` test folds, and a pair of constant shifts
remains (R1 turns it into `rol`). The load stays a load when:
* it is `volatile`;
* its type is not an integer (`ptr`, floating point; `i1` too);
* the global is not `local`: an exported one may be replaced by another
  definition at run time (the interposition rule of
  `docs/NATIVE_BACKEND.md`), and an imported one has no initializer here;
* the global is `weak` (another unit's definition may be the one linked),
  `thread_local` (each thread's copy starts from the same bytes and cannot
  be written, so this exclusion is caution, not a requirement), or not
  `const`;
* a byte it reads belongs to a relocation (an address known only when
  linking);
* the access does not lie inside the object.

The front end had to mark the tables first: it set `const` from the
object type's own qualifiers only, so an array of `const` elements (the
usual `static const unsigned char t[5][5]`) was a writable global, on
both backends in `.data`. It now follows C11 6.7.3p9 (`docs/FIR.md`):
such arrays are `const` and go to `.rodata` (`.data.rel.ro` with
pointers), as with gcc, and alias analysis treats them as read-only.
Tests: `tests/fir/const_table_loads.fir` (six loads that fold: a byte, a
word through `ptr_add`, a 64-bit word, a negative byte, a zero table, the
bytes after a pointer; nine that stay: volatile, inside the pointer,
exported, imported, weak, thread-local, writable, past the end, a
pointer), `tests/programs/74_const_tables.c` (checked against gcc), the
idiom probe `rol_count`.

### Compares of differences (2026-12-06, audit R8)

`instcombine` rewrites `icmp eq/ne (sub a, b), 0` as `icmp eq/ne a, b`
(subtraction wraps, so the two agree) when nothing else uses the
difference: the backends compare instead of copying and subtracting. A
difference that stays computed is left compared with zero, whose flags
its `sub` already sets (franker-native's peephole drops the `cmp`), and
ordered compares stay (`a - b < 0` is not `a < b`). The pass counts the
uses once when it starts (`use_counts`); a count that is stale by then
only decides whether the rewrite pays. A later pass can also find the
difference after all: in OpenSSL's `DES_ede3_cfb_encrypt`, `num % 8` is
computed four times on each path, twice only compared with zero (those
compares are rewritten and their `sub`s go) and twice as a shift amount;
`cse` then merges the four, and the remaining `sub v2, m` sits next to
`icmp ne v2, m` (seen with `FRCC_DISABLE_PASSES=cse`: four separate
computations). Both operands and the difference are then live at the
compare; on Cranelift the function grew by 136 bytes (one more spill
slot). Correct, but not the best code; turning `icmp a, b` back into a
compare of an available `sub a, b` is not implemented. The backend half of R8 (compares
recomputed at their branches) is in `docs/NATIVE_BACKEND.md`. Test:
`tests/fir/compare_of_difference.fir`.

### Rotates (2026-12-06, audit R1)

FIR has `rotl` and `rotr` (`docs/FIR.md`): `i8`–`i64` scalars rotated by
the second operand taken modulo the width, so every count is defined and
a count of 0 (or of the width) gives the operand. `instcombine` makes them
from the shift pairs C spells rotates with (`passes/instcombine.rs`,
section "Rotates"). Both backends already take a shift count modulo the
width (an out-of-range shift is left to them, not folded), so a rewrite is
made only where the shift pair and the rotate agree for **every** count,
not only for counts C defines; no undefined behaviour is relied on.

A count is read as a linear form `coef · base + off` modulo `2^bits`, with
an upper bound when one is known (`count_form`): constants, `add`, `sub`,
`ineg`, `zext`/`sext`/`trunc`, and `and` with `2^j - 1` (which keeps only
`j` bits). `shl X, a` and `ushr X, b` (in either order; `sshr` too when
X's sign bit is known to be zero) are a rotate of X when:
* the operation is `or` on the full width and `a + b ≡ 0` modulo the
  width: `n` and `w - n`, `n & (w-1)` and `-n & (w-1)`, `n` and `-n`,
  counts extended from `int` (`(x << n) | (x >> (64 - n))` on `uint64_t`).
  With `n ≡ 0` both shifts give `x`, and `x | x` is `x`;
* the operation is `^` or `+`, the counts are constants, and `a` is not a
  multiple of the width (at 0, `x ^ x` is 0 and `x + x` is `2x`);
* the value is narrow and promoted: `trunc.iN` of the operation on
  `zext.i32 x` with `x` of type `iN` (`(uint8_t)((x << 3) | (x >> 5))`).
  Constant counts must add up to exactly `N` (any of the three
  operations); variable counts only with `or` and both counts known below
  `N` (masked: `& 7`). Unmasked variable counts are left alone: `x >> (8 -
  n)` is a shift in range for `n` up to 8 + 31, where it is no longer a
  rotate of the 8 bits. Counts adding up to 32 on a promoted `uint8_t`
  are a 32-bit rotate of the extended value, not an 8-bit one, and become
  that.

The result is `rotl X, a`, or `rotr X, b` when `b` is the plain count and
`a` is derived from it; a constant count is then reduced modulo the width
and expressed as `rotl` (`rotr x, 8` on `i32` becomes `rotl x, 24`; by 0
the rotate is `x`). `rotl x, (and n, 2^j - 1)` drops the mask when `2^j`
is at least the width, `rotl x, -n` becomes `rotr x, n`, and `rotl x, k·w
- n` likewise. The guard OpenSSL's `ROL64` writes, `n == 0 ? x :
rotate(x, n)`, becomes the rotate (the rotate by 0 is `x`), also when the
compared value is the count before an extension.

Left alone (`tests/fir/rotates.fir` checks each): a signed shift of a
value whose sign bit may be set, counts that do not add up to the width,
shifts of two different values, `^`/`+` with variable counts, counts
masked to fewer bits than the width, narrow values with unmasked variable
counts.

`vectorize` handles `rotl`/`rotr` of `i16`, `i32` and `i64` lanes by a
constant: `shl`, `ushr` and `or` of the vector. A promoted `uint16_t`
rotate in a loop then stays in `i16x8` lanes (before R1 the loop
widened to `i32x4` and narrowed back, 8 elements per iteration; now 16 in
two vectors). Constant folding evaluates rotates by any count
(`rotates_fold_for_every_count` compares with Rust's `rotate_left`/`right`
for `i8`–`i64` and counts −70 to 139). `FRCC_DISABLE_PASSES=rotates`
turns the recognition off. Tests: `tests/fir/rotates.fir`,
`tests/programs/76_rotates.c` (every form on `u8`–`u64` against a bitwise
reference, loops, eight rotates live at once; checked against gcc), the
idiom probes `rot32` and `rol_tab`. Results: `docs/COMPAT_AUDIT.md` §42.1.

### Load combining (2026-12-07, audit R2b)

C reads multi-byte values in a fixed byte order one byte at a time:
`p[0] | p[1] << 8 | p[2] << 16 | (u32)p[3] << 24` (little-endian, ChaCha's
`U8TO32_LITTLE`), `(u32)p[0] << 24 | p[1] << 16 | p[2] << 8 | p[3]`
(big-endian, `HOST_c2l` of `md32_common.h`, AES's `GETU32` with `^`).
`instcombine` (`combine_loads` in `passes/instcombine.rs`) turns such an
`or`, `xor` or `add` of type `i16`, `i32` or `i64` into one load of the
bytes, followed by `bswap` for big-endian order, `zext` when the bytes
fill fewer bits than the type (`HOST_c2l` builds 32 bits in an `unsigned
long`), and `shl` when they do not start at bit 0. FIR's memory is
little-endian (`docs/FIR.md`). The value's pieces are read through
`or`/`xor`/`add`, `zext`, and `shl` by a multiple of 8 that loses no bit;
each piece is a load (or a `bswap` of one), so values combined before
count as pieces: `p[0] | p[1] << 8` is combined first into a 16-bit load,
and `(u64)be32(p) << 32 | be32(p + 4)` into one 64-bit load. The rule
applies when:
* every load is non-volatile, of 1, 2, 4 or 8 bytes, and its address is
  the same base value plus a constant (through `ptr_add` of constants);
* the pieces cover a run of 2, 4 or 8 bytes, each bit exactly once (then
  `|`, `^` and `+` agree), in little- or big-endian order: a byte at
  offset `k` from the first is at bit `8k`, or at bit `8(n - 1 - k)`;
  wider pieces must be in that order already (a `bswap`ed piece only in
  big-endian order);
* every load is in the same block as the combined value and before it, and
  every instruction from the first load on is pure: no store, call,
  `memcpy`/`memset`, atomic access, fence, `asm` or volatile access. The
  wide load then reads what the byte loads read. It covers exactly their
  bytes, so it cannot fault where they did not; it needs no alignment
  (`docs/FIR.md`). It carries no `!tbaa` mark (it may alias anything).

Left alone (`tests/fir/load_combining.fir` checks each): a store or a call
between the loads (only the bytes before it are combined), loads in
another block, volatile and sign-extended bytes, holes, overlapping bits,
shuffled bytes, two base addresses, three bytes (no 24-bit load). The pass
looks at each `or` in turn, so in a left-to-right tree only prefixes are
combined: with a store between `p[1]` and `p[2]`, `p[0]` and `p[1]` become
a 16-bit load and `p[2]`, `p[3]` stay byte loads. The wide load is placed
at the position of the `or`, after the byte loads; nothing between them
writes memory, so moving the read later changes nothing.
`FRCC_DISABLE_PASSES=load-combine` turns the rule off. Tests:
`tests/fir/load_combining.fir`, `tests/programs/77_load_combining.c`
(every form against the same expression read through a `volatile`
pointer: all 65,536 values of two bytes, every value of every byte at
offsets 0–7, random bytes, loops; checked against gcc), the idiom probes
`load_be32` and `load_le32`. Results: `docs/COMPAT_AUDIT.md` §42.2.

### Wide arithmetic (2026-12-07, audit R3a)

`__int128` values are two 64-bit halves (`crates/frc-irgen/src/wide.rs`).
The high half of a 64×64-bit product is FIR `umulhi.i64` (`docs/FIR.md`),
the low half `mul.i64`: irgen emits the two next to each other for every
`__int128` multiplication, `(ahi·2^64 + alo)(bhi·2^64 + blo)` being
`umulhi(alo, blo) + alo·bhi + ahi·blo` (high) and `alo·blo` (low). After
`sroa`/`mem2reg` the halves of `(unsigned __int128)a * b` are known: `bhi`
and `ahi` are 0 and the two cross products fold away. Before R3a FIR had
no high multiplication and irgen built it from four 32×32-bit products.
A signed `(__int128)a * b` keeps the correction terms (`ahi = a >> 63`):
`umulhi(a, b) + a·(b >> 63) + (a >> 63)·b` is the signed high half, so
FIR needs no `smulhi`; OpenSSL has no signed widening product (its signed
128-bit values, in curve448 and `ecp_nistp256.c`, are only added,
subtracted and shifted).

`umulhi` is commutative (`cse` merges `umulhi(a, b)` and `umulhi(b, a)`,
`instcombine` moves a constant to the right). Folded: two constants
(`const-fold`), a factor 0 or 1 (high half 0), a factor 2^k (`ushr` by
64 − k). Left alone: any other constant (`umulhi(x, 2^64 − 1)` is `x − 1`
for `x > 0`, not rewritten). `divconst` does not use `umulhi` yet: a
64-bit division by a constant other than a power of two stays a `div`.
The vectorizer does not take it. Tests: `tests/fir/umulhi.fir`, the
verifier test `high_multiplication_only_on_i64`,
`tests/programs/78_wide_arith.c` (every `__int128` operation against a
reference on two halves, checked against gcc), the idiom probe `mulhi`.

The carry of an addition stays a compare (`lo <u a`, `zext`, `add`) in
FIR: the optimizer has no carry operation. franker-native emits the
pattern as `adc`/`sbb` (audit R3b, `docs/NATIVE_BACKEND.md` "Carry
chains"); it needs the compare and the `zext` used only by the add, which
irgen's form gives.
Results: `docs/COMPAT_AUDIT.md` §43.1.

## Passes added in milestone 4

| Pass | Kind | What it does |
|------|------|--------------|
| `sroa` | function | Scalar replacement of aggregates: a slot that does not escape and is only loaded and stored at constant offsets (no `memcpy`/`memset`, no volatile, fields equal or disjoint — no type punning) is split into one slot per field; mem2reg then promotes them |
| `licm` | function | Loop-invariant code motion to the preheader: pure instructions that cannot trap (division only by a constant other than 0 and −1) and loads that nothing in the loop may write and that cannot fault there (address inside a known object, or the load is in the header) |
| `strength-reduce` | function | In innermost loops, an affine function of a basic induction variable (`i` with `i ± c` on the back edge) that contains a multiplication or a shift by more than 3 becomes a new loop variable, advanced by a constant. Sign/zero extension of `i` counts as linear only when the loop test proves `i` cannot wrap (`i < n` signed with step +1, `i > n` with −1, unsigned for zero extension). At most 4 new variables per loop |
| `unroll` | function | Full unrolling of counted loops: the header ends in `condbr (icmp i, C)`, `i` starts at a constant, no other block leaves the loop (no `break`, no `return`). The trip count is found by evaluating the test in `i`'s type with wrap-around, so it is exact also for unusual bounds; loops beyond the limits are left alone |
| `inline` | module | Inlines direct calls of defined, non-variadic, non-recursive functions (strongly connected components of the call graph are never inlined into each other), bottom-up so callers see the final callee bodies. Handles two return values (`result2`) and aggregates passed by value (the inlined code gets its own copy) |
| `ipcp` | module | Interprocedural constant propagation for `static` functions whose address is not taken: a parameter that every call passes the same constant becomes that constant; the result of a function that always returns the same constant becomes that constant at every call (the call stays, it may have side effects) |
| `globaldce` | module | Removes `static` functions nothing refers to any more and declarations of functions that are never called; exported functions and everything a global's initializer points to stay |

Changes to existing passes:

* `cse`: store-to-load forwarding uses the alias analysis — a store
  forgets only what it may overlap, a call or `memcpy`/`memset` only what
  it may write (a slot that does not escape survives a call).
* `dce` also removes stack slots no instruction takes the address of
  (SROA leaves the old aggregate slot behind).

## Results and limits that were measured

* Benchmarks: `BENCHMARKS.md` ("milestone 4"); reproduce with
  `benchmarks/runtime.sh` (run time across several code layouts, code
  size, against an older compiler and gcc). With Cranelift: −21 % on
  `struct_abi`, −6 % on `strings`, the others equal; with franker-native
  three programs were 1.5–15 % slower because of its register allocator
  (below) — fixed by the milestone 6 allocator work, after which every
  program is faster than before milestone 4 (`docs/NATIVE_BACKEND.md`).
* **Code layout dominates small differences.** The same `strings` binary
  takes 64–80 ms depending only on where its hot loop lands (a padding
  object linked in front of it); the first measurement of this milestone
  reported a 25 % "regression" that was such a layout effect. The
  benchmark script therefore builds every configuration in five layouts
  and reports the median.
* **Strength reduction and x86-64 addresses.** Reducing `a[i]`
  (`base + sext(i) << 3`) to a pointer variable made `matmul` 22 % slower
  with Cranelift, which folds that expression into one addressing mode;
  only multiplications and shifts by more than 3 are reduced.
* **Strength reduction and register pressure.** Reducing `k * 2048` in the
  middle loop of `matmul` made it 23 % slower with Cranelift: the new
  variable is live throughout the inner loop. Only innermost loops are
  reduced now. (franker-native happened to be faster with that variable,
  81 → 67 ms; its allocator is the subject of milestone 6.)
* **Inlining and franker-native.** Inlining `hash` into the loop of
  `strings`' `main` made franker-native 15 % slower (89 → 102 ms): its
  allocator spills by "interval ends last", not by how often a value is
  used in a loop, and the bigger function has more values than registers
  in the hot loop. Cranelift is unaffected. Kept: it is a backend problem
  (milestone 6), not a reason to inline less. After milestone 6:
  71.8 ms.
* **`-Oz`.** A 3-instruction inlining limit and no unrolling made
  `compile_large` 8 % bigger at `-Oz` than at `-Os` (small functions and
  two-iteration loops are smaller inlined/unrolled than called/looped), so
  `-Oz` uses the `-Os` limits.

## Compile time

Measured single-threaded (`-j1`, best of 3, release build) against the
compiler before milestone 4 (`b0f89c6`), `-O2`:

| Input | optimizer before | optimizer now | whole compilation before | now |
|-------|---:|---:|---:|---:|
| 5000 small functions with loops | 321 ms | 672 ms | 1051 ms (Cranelift) | 1325 ms |
| 300 small functions | 20 ms | 52 ms | 61 ms | 95 ms |
| 4 functions × 2500 branches | 657 ms | 566 ms | 2017 ms | 1817 ms |
| `compile_large.c` (80 functions, switch) | 4.7 ms | 16.7 ms | 15.0 ms | 25.2 ms |
| `19_struct_by_value.c` | 2.2 ms | 12.4 ms | 10.1 ms | 17.8 ms |

The deeper optimizer costs 1.5–2.5× the old optimizer time on inputs with
many functions and loops (every function is inlined into, unrolled or
strength-reduced and cleaned up again); on the input without loops it is
cheaper than before (CSE and DCE have less left to do). With the default
`-j` (one thread per CPU) the optimizer and code generation run in
parallel and whole compilations of large units are faster than before
milestone 4 (`BENCHMARKS.md`).

## Correctness checks

* `tests/fir/` (FileCheck, `crates/frc-optimizer/tests/filecheck.rs`):
  `sroa_struct.fir`, `licm.fir`, `strength_reduce.fir`, `unroll.fir`,
  `inline.fir`, `ipcp.fir`, `cse_alias.fir` — positive and negative cases
  (escaping and punned slots stay whole, a load the loop writes and a
  division by a variable stay in the loop, an `ne` test does not prove a
  sign extension linear, a variable bound is not unrolled, an `i8` counter
  that wraps is unrolled exactly three times, a recursive function is not
  inlined into itself, exported functions are not changed by `ipcp`).
* `tests/programs/21_optimizer_depth.c` and every other end-to-end program
  run at `-O0`, `-O1`, `-O2`, `-O3`, `-Os` and `-Oz` with both backends
  and are compared with the expected output and with gcc
  (`crates/frc-driver/tests/e2e.rs`).
* `frc-fuzz --mode diff --levels all`: generated programs at every level ×
  both backends against gcc; for every configuration the FIR and object
  of one thread and of four threads must be identical.
* Bugs found while doing this, each with a regression test (compile-time
  problems included): inlining every small callee into one caller made a
  unit 50 times slower to compile (caller growth cap; measured, see
  above); a one-block
  loop (header = latch) was unrolled into a loop that never ended (found by
  the fuzzer; `unroll.fir` `@self_loop`, verified to fail with the old
  code); strength reduction used a constant defined inside the loop in the
  preheader (`strength_reduce.fir`); `dce`/`mem2reg` renumbering of stack
  slots indexed out of bounds on stale instructions outside the layout
  (`21_optimizer_depth.c`).

## Debugging

`FRCC_DISABLE_PASSES=a,b` leaves the named passes out of the standard
pipelines (`frcc build`, `emit-ir`, …), without rebuilding the compiler:
the quickest way to find the pass responsible for a wrong result or a slow
program. The same variable turns off the optimizations of the
franker-native backend (`docs/NATIVE_BACKEND.md`). It is part of the
incremental-cache key. `--verify-ir` verifies FIR after every pass (on by
default in debug builds).

## Not done (limitations)

* No alias analysis across functions; globals are assumed to be reachable
  by any unknown pointer. TBAA classes are FIR types: `long` and
  `long long` (both `i64`), all pointer types, signed and unsigned share a
  class.
* `licm` does not sink code out of loops; `promote` needs the accesses in
  blocks that run every iteration (no conditional stores) and a loop that
  leaves only at its latch.
* Partial unrolling only for one-block bodies with a constant step, factor
  2; no unrolling of loops with several exits.
* Rotation only where it enables LICM/promotion (see above); no linear
  function test replacement beyond what `iv-widen` does (evaluated, not
  done: see "LFTR" below).
* Vectorization: 128-bit SSE2 by default — no i32 multiplication and no
  ordered i64 compares there (`-m avx2` has both); reductions only of
  integers with `add sub and or xor` (no float, product or min/max); no
  stores under a condition and no loads under a condition of addresses the
  iteration does not also access unconditionally; no strided or gathered
  accesses; at most 6 run-time checks; a value takes at most 8 vectors; an
  if-converted body has at most 8 blocks; bottom-tested loops only with an
  i32 counter stepped by one and nothing used after the loop; loops walking
  down only when every access does and without the range check of two
  element sizes; no narrowing of a computation to
  the width its result needs (`u8 + u8` is computed in `int`, four times
  the vectors); a reduction through memory (`s->sum += a[i]`, `accumulate`
  in `kernels`) is not vectorized (`promote` turns it into a register only
  after the vectorizer ran); `fptosi` and conversions from/to i64 floats
  are not vectorized (no SSE2/AVX2 instruction).
* `sroa` does not split slots used by `memcpy`/`memset` (struct copies).
* `inline` does not inline indirect calls or variadic functions; there is
  no profile information.
* Differential testing is against gcc only: clang is not installed on the
  reference machine.
* The vectorizer's and unroller's main loops come with a run-time check
  and a remainder loop: code grows (see the results).

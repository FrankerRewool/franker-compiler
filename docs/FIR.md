# Franker IR (FIR)

FIR is the typed SSA intermediate representation shared by the optimizer and
every backend. It is defined in `crates/frc-ir`, verified by
`crates/frc-ir-verifier`, and printed by `frcc emit-ir`.

## Model
* A **module** has globals and functions. Globals have a size, alignment,
  linkage (`export`, `local`, `import`), optional `thread_local` and `const`
  (in that order, after `align`), and an initializer: `zero` or bytes plus
  pointer-sized relocations (`reloc +off -> @sym+addend`). A
  `thread_local` global (C `_Thread_local`/`__thread`, G10) has one
  instance per thread, each a copy of the initializer; `global_addr` of it
  is the current thread's instance (the same value everywhere in one
  function, since a function runs on one thread; backends compute it, ELF
  general dynamic on x86-64). Its address is not a link-time constant: no
  initializer may refer to it (verifier). A `const` global is never
  written (in C, writing it is undefined): alias analysis treats it as
  read-only, `instcombine` folds loads from `local` ones at constant
  offsets (`docs/OPTIMIZER.md`, audit R7), and the backends place it in
  `.rodata`, or `.data.rel.ro` when it holds relocations. The front end
  marks a C object `const` when its type is const-qualified or an array
  (of arrays) of const-qualified elements (C11 6.7.3p9: `static const
  unsigned char t[5][5]`); a structure with a `const` member is not.
* A **function** has a signature (`(i32, ptr) -> i64`, optional `...`),
  linkage, stack slots (`ssN = stack_slot size S align A`), indirect-call
  signatures (`sigN`), and blocks in layout order; the first block is the entry
  and its parameters are the function parameters.
* **Blocks** have parameters instead of phi nodes: `bb3(v6: i32)`. Branches
  pass arguments: `br bb3(v8)`, `condbr v5, bb1, bb2(v9)`.
* **Values** are scalars: `i1 i8 i16 i32 i64 f32 f64 ptr`. Aggregates exist
  only in memory. A ninth scalar type, `f80`, is the x87 80-bit extended
  precision (C `long double`), see "`f80`" below. Signedness is in the instruction (`sdiv`/`udiv`, `sext`/`zext`,
  `icmp slt`/`icmp ult`). `i1` is the result of comparisons and the operand of
  `condbr`/`select`; in memory, C `_Bool` is `i8`.
* **Vectors** are made only by the vectorizer (`docs/OPTIMIZER.md`):
  128 bits (`i8x16 i16x8 i32x4 i64x2 f32x4 f64x2`) and, with `-m avx2`,
  256 bits (`i8x32 i16x16 i32x8 i64x4 f32x8 f64x4`); in the IR a vector
  type is a lane type and a lane count (`Type::Vector`). Lane-wise `fadd
  fsub fmul fdiv`, integer `add sub and or xor`, `mul` of 16- and 32-bit
  lanes, `usub_sat` (unsigned saturating subtraction `a > b ? a - b : 0`)
  of 8- and 16-bit lanes — on vectors only (`psubusb`/`psubusw`), shifts by
  a scalar amount, `load`/`store` (no alignment
  required), `splat`, `reduce` (an integer vector's lanes combined by
  `add`/`and`/`or`/`xor` into one scalar), lane conversions (`widen`,
  `narrow`, and `sitofp` from i32 to f32 lanes of the same count), and
  compares: `icmp`/`fcmp` of vectors give a **mask**, the integer vector of
  the operands' shape (`fcmp` of `f64x2` gives `i64x2`) with every lane all
  ones or zero, and `select` by a mask chooses bit by bit. Vectors may be
  block parameters (a reduction's accumulator), never call arguments or
  results. Scalar passes leave vector instructions alone.
* **Type-based alias information**: a load or store marked `!tbaa` (after
  its address) accesses an object through a C lvalue of its own scalar type
  (`Function::typed_accesses`, set by irgen: not a character type, not a
  bit-field, no union member on the access path). Two marked accesses of
  different types (vectors: of their lane types) do not alias (C11 6.5p7).
  An unmarked access may alias anything.
* **Memory is little-endian**: a value of `n` bytes is stored with its
  least significant byte at the lowest address. The front end lays out
  initializers that way for every target, and the optimizer relies on it
  (R7's folding of constant tables, R2b's load combining,
  `docs/OPTIMIZER.md`). A plain (non-atomic) `load`/`store` needs no
  alignment: franker-native uses `mov`, and the Cranelift lowering marks
  no access `aligned`.

## Text format and tools
Every instruction with a result spells the result type as a suffix
(`v2 = add.i32 v0, v1`, `v4 = icmp.i1 slt v2, v3`). Signatures carry the
calling-convention attributes: argument extension (`(i8 sext, i32) -> i16
zext`), by-value stack arguments (`ptr byval(24)`) and an optional second
return value (`-> f64, i64`); see "Aggregates" below. Stack slots may carry a source name (`ss0 = stack_slot size 4 align
4 name "x"`), memory accesses may be `volatile`. `frc_ir::parser` reads this
format back with exact round-tripping (entity numbers are preserved).
`frcc fir file.fir --passes mem2reg,sccp` runs passes on a file;
`tests/fir/*.fir` are FileCheck-style pass tests.

## Instructions
```
v = iconst.T imm            v = fconst.T 1.5   v = fconst.f80 x87:SSSS:MMMMMMMMMMMMMMMM
v = add|sub|mul|sdiv|udiv|srem|urem|and|or|xor|shl|sshr|ushr a, b
v = rotl|rotr a, b          T = i8 i16 i32 i64 (scalars): a rotated by b modulo the width (audit R1)
v = umulhi.i64 a, b         the high 64 bits of the unsigned 128-bit product a·b (i64 scalars only; audit R3a)
v = usub_sat.VT a, b        VT = i8x16|i16x8|i8x32|i16x16: lane-wise a > b ? a - b : 0
v = fadd|fsub|fmul|fdiv a, b
v = fsqrt a                 IEEE square root (correctly rounded; NaN for a < 0); made by the `builtins` pass from calls of sqrt/sqrtf
v = ineg a | bnot a | fneg a
v = icmp CC a, b            CC ∈ eq ne slt sle sgt sge ult ule ugt uge   (→ i1)
v = fcmp CC a, b            CC ∈ eq ne lt le gt ge                       (→ i1)
v = sext.T a | zext.T a | trunc.T a | sitofp.T | uitofp.T | fptosi.T | fptoui.T
v = fpromote.T a | fdemote.T a   to a wider / narrower float type (f32 < f64 < f80)
v = inttoptr.ptr a | ptrtoint.i64 a
v = select c, a, b
v = ptr_add p, off          off: i64 byte offset
v = load.T [volatile] p[+imm] [!tbaa]  store [volatile] v, p[+imm] [!tbaa]
v = stack_addr ssN | global_addr @g | func_addr @f
v = call @f(args)           v = call_indirect sigN, p(args)
v = result2.T c             second result of the call that defined c
v = splat.VT s              every lane of the vector type VT = scalar s
v = reduce.T OP x           OP ∈ add and or xor over the lanes of integer vector x (T = lane type)
v = widen.VT OP lo|hi x     the low/high half of x's lanes converted to lanes twice as wide:
                            OP ∈ sext zext (integers), sitofp (i32 -> f64), fpromote (f32 -> f64)
v = narrow.VT OP x, y       the lanes of x, then of y, converted to lanes half as wide:
                            OP ∈ trunc (integers), fdemote (f64 -> f32)
v = icmp.MT CC x, y         vectors: a mask MT (all ones / zero per lane); select.VT m, a, b by a mask
memcpy dst, src, size       memset dst, byte, size
va_start ap                 initialize the 24-byte SysV va_list at ap (variadic functions only)
v = clz.T a | ctz.T a | popcnt.T a | bswap.T a   T = i8 i16 i32 i64 (bswap: not i8), result of type T:
                            leading / trailing zero bits (the width for 0), one bits, bytes reversed
v = frame_addr.ptr          the frame pointer of this function; v = return_addr.ptr  its return address
v = alloca.ptr n, A         n: i64 bytes of stack, aligned to A (a power of two up to 4096), freed at return
v = atomic_load.T ORDER p                 atomic_store ORDER v, p
v = atomic_rmw.T OP ORDER p, x           OP ∈ add sub and or xor nand xchg; the old value
v = atomic_cas.T ORDER FAIL p, e, d      store d if *p == e; the old value either way
fence ORDER | compiler_fence ORDER       ORDER ∈ relaxed acquire release acq_rel seq_cst
[v = ]asm[.i32] [basic] "template" [operands] (args) clobber(gpr 0xM, xmm 0xM[, memory][, cc]) labels N
                            inline assembly (G11, see "Inline assembly" below)
```
Terminators: `ret [v]`, `ret v, w`, `br bb(args)`, `condbr c, bbT(args), bbF(args)`,
`switch v, default bbD [k1: bb1, k2: bb2]`, `unreachable`, `trap` (abnormal
termination: `ud2`).

**Integer constants are canonical** (2026-12-06, audit R6a). `iconst.T k`
holds the low bits of `k` in `T`'s width, sign-extended to 64 bits
(`Type::canonical_int`); an `i1` is 0 or 1. So `iconst.i32 -1`, never
`iconst.i32 4294967295`, and `iconst.i8 -56`, never `200`. The builder
(`InsBuilder::iconst`) and the parser convert any other form (the parser
reads `iconst.i32 4294967295` as -1), and the verifier rejects one made
any other way. The optimizer compares constants as 64-bit numbers
(`and x, -1` is the identity, two equal constants are one value), which is
right only with one form per value. Before this, `0xffffffffu` reached
the optimizer as `iconst.i32 4294967295` and `and x, 0xffffffffu` stayed
(an `and edi, -1` in the 32-bit rotate probe of
`crates/frc-driver/tests/idioms.rs`).

The bit operations, `frame_addr` and `return_addr` are pure (`alloca` is not:
two of them are two blocks). The optimizer folds the bit operations of
constants (`IntUnOp::eval`) and never inlines a function that has
`frame_addr`, `return_addr` or `alloca`. franker-native expands `clz`,
`ctz` and `popcnt` before register allocation into baseline integer
operations (`legalize.rs`: no `popcnt`/`lzcnt` on the x86-64 baseline) and
emits `bswap` as `bswap` (`rol r16, 8` for 16 bits), and `alloca`
moves `rsp` below the outgoing-argument area (the epilogue restores it from
`rbp`); the Cranelift backend lowers the bit operations, `frame_addr`,
`return_addr` and `trap`, and refuses `alloca` with a precise error
(`frc_codegen::refuse_alloca`, "use --backend franker-native (or --backend
auto)").

`i1` supports only `and`/`or`/`xor`, `bnot`, comparisons, casts and
`select` (the verifier rejects other arithmetic on `i1`, whose result would
not stay 0/1). `fptosi`/`fptoui` saturate on overflow (C leaves it undefined; the backend
uses saturating conversions so no trap occurs). Integer division by zero
traps. Shift amounts ≥ width are target-defined (x86 masks them).

## `f80`

The x87 double-extended format of C `long double` on x86-64: sign, 15-bit
exponent, 64-bit significand with an explicit integer bit.

* **Constants**: `fconst.f80 x87:SSSS:MMMMMMMMMMMMMMMM` (hex sign and
  exponent, hex significand), `InstKind::F80const(frc_float::F80)`; the
  `f64`-valued `Fconst` is never of type `f80` (verifier).
* **Operations**: `fadd fsub fmul fdiv fneg fcmp select`, `sitofp`/`uitofp`
  from any integer (exact), `fptosi`/`fptoui` (truncate, saturate, NaN →
  0, as for the other float types), `fpromote` from `f32`/`f64` (exact),
  `fdemote` to `f64`/`f32` (rounded once, to nearest even), block
  parameters, call arguments and results, `load`/`store`. Results are those
  of the x87 unit with 64-bit precision and round to nearest even
  (`frc_float::F80`, checked against the hardware). No `fsqrt` on `f80`,
  no `f80` vector lanes.
* **Memory**: an `f80` occupies 16 bytes (`Type::bytes`), 16-byte aligned
  in C objects. A `store.f80` writes the 10 significant bytes; the other 6
  have unspecified contents afterwards (a backend writes 10, the optimizer
  may treat the store as covering 16). Store-to-load forwarding needs the
  same type, so the bytes of an `f80` are never reinterpreted.
* **Calling convention** (x86-64 SysV, class X87): an `f80` argument is
  passed in memory, in a 16-byte stack slot aligned to 16; an `f80` result
  is returned in `%st0`.
* **Code generation** (x86-64): franker-native implements every `f80`
  operation with the x87 unit (`frc-backend-native/src/emit/x87.rs`: values
  in 16-byte frame homes, the x87 stack empty between instructions); the
  Cranelift backend represents `f80` as `i128` and calls x87 helper
  functions, with a trampoline for calls and entry adapters for
  definitions (`frc-backend-cranelift/src/x87.rs`). For other targets
  Cranelift refuses `f80` code (`frc_codegen::refuse_f80`).
* **Optimizer**: `const-fold` and `sccp` fold `f80` with `frc_float` (the
  `f64` paths never see an `f80`); `mem2reg` reads an uninitialized `f80`
  as the `f80` zero; `cse` merges equal `f80` constants; `ipcp` propagates
  them. Algebraic identities on floats are not applied to `f80`.

## Inline assembly

A GNU `asm` statement (G11, docs/COMPAT_AUDIT.md §33) is one instruction,
`InstKind::Asm(Box<AsmData>)` (`frc-ir/src/asm.rs`), after semantic
analysis has decided where each operand is:

```
asm basic "nop" [] () clobber(gpr 0x0000, xmm 0x0000, memory, cc) labels 0
asm "addl %2, %0" [out gpr:0xffc7 4, in tied:0 4, in gpr:0xffc7 4] (v3, v1, v2) clobber(gpr 0x0008, xmm 0x0000, cc) labels 0
v9 = asm.i32 "subl $1, %0\n\tjz %l2" [out gpr:0xffcf 4, in tied:0 4] (v7, v8) clobber(gpr 0x0000, xmm 0x0000, cc) labels 1
```

* **Template**: gcc's, normalized: the only `%` sequences of an extended
  template are `%%`, `%=` and `%` + optional operand code + operand
  number (named operands and labels are numbers by then). A `basic` asm
  has the template verbatim, no operands and no labels.
* **Operands** in gcc's numbering (outputs, inputs, then the inputs that
  `+` outputs add); each `in|out[&] KIND SIZE [noarg]` with KIND one of
  `gpr:0xMASK` / `xmm:0xMASK` (the registers it may get), `mem` (memory at
  an address held in a register), `imm:V`, `flag:CC` (a flag output, the
  x86 condition code as in `setcc`), `tied:N` (an input in the place of
  output N); SIZE is what `%N` prints (`%al`, `%eax`, …). `&`: early
  clobber.
* **Values** (`args`, in operand order, for the operands without
  `noarg`): a register or flag output's value is the address of a
  temporary stack slot (`stack_addr`) where the backend stores the
  register (a flag as 0 or 1 in SIZE bytes) after the template — irgen
  then copies it to the real place, so a bit-field, a `volatile` object or
  a struct of 1, 2, 4 or 8 bytes works like any assignment; a memory
  operand's value is the address; a register input's value is the value
  (a struct's bytes as an integer); a tied input's value goes into its
  output's register first (`noarg` when that output is memory: sema
  accepts only the output's own object there, as gcc does, so the input
  is already in place and nothing is stored); an immediate has none.
* **Labels**: `asm goto` with N labels has an `i32` result — 0 when the
  template fell through, k + 1 when it jumped to label k — and irgen puts
  a `switch` on it after the outputs' copies, so outputs are copied on
  every way out.
* **Registers**: `frc_ir::asm::allocate` gives every register operand its
  register, deterministically (caller-saved registers first, never a
  clobbered one, `rsp` or `rbp`; inputs, memory addresses, early-clobber
  outputs and outputs with a tied input get registers of their own; any
  other output may share an input's register when none is left, as gcc
  allows). irgen reports an `asm` whose operands do not fit (gcc's message)
  and both backends use the same answer.
* **Optimizer**: an `asm` is never removed (`is_pure` is false), merged,
  moved or duplicated by a partial unroll; for the alias analysis and CSE
  it is a call (`Effect::Call`: it may read and write any escaped memory —
  its memory operands' addresses escape like call arguments); `licm`,
  `rotate` and `ifconvert` leave it in place. The inliner copies it with
  its source location (the assembler's errors are reported there).
* **Machine code**: `frc_codegen::asm::assemble` expands every template of
  a module with its registers and runs the GNU assembler once on all of
  them (each in its own section `.text.frcc_asm_K`); `asm goto` labels are
  undefined symbols whose relocations become jumps to the backend's stubs.
  The driver runs it after optimization, so its errors are reported at the
  statements, and the backends reuse that run (a cache keyed by the
  assembler command and its input). franker-native splices the bytes into
  the function; Cranelift calls a trampoline (docs/NATIVE_BACKEND.md,
  "Inline asm"; docs/COMPAT_AUDIT.md §33).

## Invariants (checked by the verifier)
* Every block in the layout has exactly one terminator; branch argument
  counts and types match the target's parameters; entry parameters match the
  signature; `ret` matches the return type.
* Each value is defined once; every use is dominated by its definition
  (dominators are computed with the Cooper–Harvey–Kennedy algorithm).
* Instruction operand/result types follow the table above; calls match the
  callee signature (variadic callees accept extra arguments); `va_start`
  takes a `ptr` and appears only in variadic functions.
* Atomic instructions (G9) work on `i8`…`i64` at a `ptr`; an atomic load cannot
  be `release`/`acq_rel`, a store not `acquire`/`acq_rel`, nor can the
  failure order of `atomic_cas`. They are never removed, merged or moved
  across another memory access (`Effect::Barrier` in the alias analysis);
  `compiler_fence` (C11 `atomic_signal_fence`) emits no instruction. On
  x86-64 (TSO) franker-native emits a plain `mov` for loads and for
  relaxed/release stores, `xchg` for `seq_cst` stores, `mfence` for
  `seq_cst` fences, `lock xadd`/`xchg` and a `lock cmpxchg` loop for the
  read-modify-writes, `lock cmpxchg` for `atomic_cas`; Cranelift's atomics are
  all sequentially consistent (stronger than asked).
* No global's initializer has a relocation against a `thread_local`
  global (G10). A global header has nothing between `align N` /
  `thread_local` / `const` and the initializer: an unknown word is a parse
  error, not ignored.
* An `asm` (G11) has an `i32` result exactly when it has labels; a basic
  one has no operands and no labels; outputs come before inputs; the value
  indices are 0, 1, 2, … in operand order and cover `args`; a register
  operand's mask is not empty and leaves out `rsp`/`rbp`, with a size of
  1, 2, 4 or 8 (`xmm`: 4 or 8); an output's and a memory operand's value
  is a `ptr`, a register input's value has the operand's size; an
  immediate has no value, a tied input names an output (no value when it
  is memory); a register or flag output's value is a `stack_addr` result.
* `clz`/`ctz`/`popcnt`/`bswap` have an operand of 8, 16, 32 or 64 bits
  (`bswap`: at least 16) and a result of the same type; `frame_addr` and
  `return_addr` have a `ptr` result; the size of an `alloca` is an `i64`
  and its alignment a power of two up to 4096.
* `byval(N)` / `byval(N, A)` appears only on `ptr` parameters, with `N` a
  non-zero multiple of 8 and `A` 8 or 16; a second return type requires a first; `ret v, w` is used exactly
  in functions with two return types; the operand of `result2` is the
  first result of a call whose signature has a second return type of the
  same type.

## Aggregates in the calling convention
FIR values are scalars, so structs and unions passed or returned by value
are expressed with three small extensions (semantics: x86-64 SysV, see
`docs/ABI.md`):

* **`ptr byval(N)` parameter** — an aggregate passed in memory. The
  argument is a pointer to at least `N` bytes; the caller's backend copies
  `N` bytes into the outgoing argument area (at a multiple of 8, or of 16
  with `byval(N, 16)` — an aggregate with a `long double` — in argument
  order with other stack arguments). In the callee the parameter value is
  the address of that copy, which the callee owns.
* **Two return values** (`-> T, U`, `ret v, w`) — the first value is
  returned in the first return register of its class, the second in the
  next free register of its own class.
* **`result2`** — reads the second return value of a call. It is a
  projection of the call: it has no side effects, may be placed anywhere
  the call's first result is available, and is removed when unused.

The signature of a variadic *call site* (`call_indirect`) may list more
attributes than parameters; the extra entries describe that call's
variadic arguments (needed when one of them is `byval`).

## Lowering conventions (frc-irgen)
* Every C object lives in memory: locals and parameters are stack slots at
  `-O0`; `mem2reg` (from `-O1`) turns scalar locals whose address is never
  taken into SSA values.
* `&&`, `||`, `?:` produce block parameters; `switch` becomes a `switch`
  terminator whose case constants are compared in the width of the operand.
* Struct values are represented by their address and copied with `memcpy`.
* Struct/union parameters and return values are lowered to the SysV
  convention here: register-class aggregates become one scalar per
  eightbyte, memory-class arguments become `byval` pointers, memory-class
  returns use a hidden first pointer parameter that is also returned
  (`docs/ABI.md`). The result of a struct-returning call lives in a fresh
  stack temporary.
* String literals are `local const` globals named `.str.N`; static locals are
  hoisted to `fn.name.N` globals.
* GNU `__int128` / `unsigned __int128` have no FIR type (G8, `wide.rs`): a
  value is the address of 16 bytes (low half at 0, high at 8), like a
  struct; operations load the two `i64` halves and store their result in a
  fresh 16-byte temporary (add/sub with a carry, multiplication from
  32-bit partial products, shifts with a `select` between the "< 64" and
  "≥ 64" cases); division, remainder and floating conversions are calls of
  the libgcc functions gcc uses (`__divti3`, `__fixdfti`, …), with the
  signature `(i64, i64, …) -> i64, i64`. Both backends therefore need
  nothing for them.

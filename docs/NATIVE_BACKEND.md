# franker-native: code quality (milestone 6, backend optimization)

`frc-backend-native` is Franker's own x86-64 code generator (SysV ABI,
ELF64). This document describes the parts of milestone 6 that are done:
better register allocation (live ranges with holes, move coalescing,
splitting around calls, rematerialization-aware spilling),
addressing-mode selection, short branches, a peephole pass, and unwind
information (`.eh_frame`). The other items of milestone 6 (DWARF debug
information, other architectures and object formats, a linker) are not
done yet.

## Pipeline of one function

0. `legalize::run` (only for a function that has them) — the FIR bit
   operations `clz`/`ctz`/`popcnt` become baseline integer code
   (the x86-64 baseline has no `popcnt`/`lzcnt`; GNU builtins, G7);
   `bswap` is emitted as `bswap r32/r64`, or `rol r16, 8` for 16 bits,
   as gcc does (2026-12-06, audit R2a; before, it was expanded into
   shifts and masks too: `bswap64` took 20 instructions, four of them
   `movabs`; with the frame, the probe functions `bswap16/32/64` went
   from 12/16/26 instructions to 8/7/7). The
   defining instruction keeps its identity, so no use is rewritten. `alloca`
   is emitted as `sub rsp, size` (rounded to 16) with the block above the
   outgoing-argument area, which such a function rounds up to 16 bytes;
   `frame_addr` is `rbp` and `return_addr` is `[rbp + 8]`. Then
   `compares::run` gives the branches on a compare their own copy of it
   (below, "Compares at their branches").
1. `regalloc::fold_addresses` — addressing-mode selection — and
   `regalloc::fuse_loads` — load + extension fusion — and
   `regalloc::alu_loads` — loads as memory operands of ALU instructions
   and compares (below).
2. `regalloc::allocate` — liveness, live ranges with holes, linear scan,
   splitting around calls, spill slots; natural loops and the order of
   emission (`layout.rs`, loop rotation).
3. `emit::emit_function` — instruction selection from FIR into a list of
   `x64::Inst`, with the allocation in hand.
4. `peephole::run` — local rewrites of that list.
5. `x64::Code::assemble` — encoding with branch relaxation.
6. `unwind::cfi_program` — call frame information from the encoded
   list; `elf.rs` writes the object with `.eh_frame`.

Functions are compiled independently (on several threads); the object is
the same for every number of threads (`docs/PARALLEL.md`).

## Register allocation (`regalloc.rs`)

**Registers.** Allocatable: `rsi rdi r8 r9 r10 rdx rcx` (caller-saved),
`rbx r12–r15` (callee-saved), `xmm0–xmm13`. Reserved as scratch for the
emitter: `rax r11 xmm14 xmm15` (materializing operands, results of
spilled values, the dividend and quotient of `div`, cycle breaking in
parallel moves); `r11` also holds values where the code of the function
leaves it alone ("Values in `r11`" below). `rcx` and `rdx` have *fixed intervals* at the
instructions that write them: no value live at a variable shift may be in
`rcx` except the shift's own count (32- and 64-bit shifts; a narrower one
masks `ecx`), which prefers `rcx` before any other hint (an extension
or truncation computing it — a C shift by an `int` — may share its
operand's register, so an operand that had to take `rcx` does not keep
the count out of it); no value live at a
division or remainder may be in `rdx` (`cqo`/`xor edx` comes before `div`
reads the divisor) except the dividend if it dies there (copied to `rax`
first, and not also the divisor) and the result (written last); the same
holds at a high multiplication (`umulhi`: `mul` writes `rdx:rax`). An
interval's ranges are checked against two positions of each such
instruction, each with the values it allows: `2p` (operands read; every
value live through is live there too) and `2p+1` (what stays live after
it, and the result). Every other use of `rcx`/`rdx` by the emitter was
removed (N6, 2026-11-22: `docs/CODEGEN_AUDIT.md`); `FRCC_DISABLE_PASSES=
alloc-rcx-rdx` restores the 10-register pool.

**Order (2026-12-07, audit S4).** A value without a hint takes the first
free register of `rsi rdi rdx rcx r8 r9 r10 rbx r12–r15`: `rdx` and `rcx`
come before `r8`–`r10`, which need a REX prefix even in a 32-bit
instruction (`mov eax, r8d` is 3 bytes, `mov eax, edx` 2). The order is
only a preference: the fixed intervals above keep values out of `rcx`/`rdx`
at the shifts, divisions and high multiplications that need them, in
either order. Before S4 the order was `rsi rdi r8 r9 r10 rdx rcx rbx …`
(the constrained registers last); `FRCC_DISABLE_PASSES=rex-order` restores
it. Three other variants were measured and not taken
(`docs/COMPAT_AUDIT.md` §44.4): the new order only in functions with no
shift, division or high multiplication (smaller gain); `rbx` before `r8`
(a callee-saved register costs a frame: 273 more `push rbp` and 3,887 more
instructions in libcrypto); and argument registers of a call that another
argument needs taken last (fewer argument-move cycles through `rax`, but
more values in REX registers: libcrypto 896 B larger). Linear scan gives
the first free register to the value whose interval starts first, not to
the one used most: a hot value can still end up in `r9` (`BF_encrypt`).
Tests: `tests/register_order.rs` (three live values need no REX register;
a variable shift's count still gets `cl`).

**Live ranges with holes.** Positions are doubled: an instruction at
position `p` reads its operands at `2p` and writes its result at `2p`.
Liveness is a backward bit-set data flow over blocks; every value gets a
sorted list of ranges, so a value that is live in one branch of an `if`
and dead in the other has a hole there that another value can use. Linear
scan keeps *active* intervals (covering the current position) and
*inactive* ones (in a hole, resuming later), as in Wimmer & Franz,
"Linear Scan Register Allocation on SSA Form" (CGO 2010): a register is
free for an interval when no active interval holds it and no inactive one
holding it meets the interval again. Before this milestone every value
had one interval from its first to its last position.

**Spill choice.** Every use and definition weighs `10^depth` (loop depth
from natural loops, at most 4). When no register is free, the active
interval with the lowest *density* (weight ÷ length) is spilled if it is
lower than the new interval's; otherwise the new one is. Spilling is
still per whole value: a spilled value lives in its stack slot everywhere
(load before each use, store after the definition). Before: the interval
that ends last was spilled, however hot it was.

**Move coalescing.**
* *Two-address instructions* (`add sub and or xor mul shl sar shr`, float
  arithmetic, `ptr_add`, `neg`, `not`): the result is defined at `2p+1`
  and the operands other than the first stay live until `2p+1`, so only
  the first operand can end where the result begins. The result prefers
  that operand's register; the emitter then needs no `mov`.
* *Commutative operations* (`add mul and or xor`, `fadd fmul`): when the
  first operand stays live and the second dies, the second is treated as
  the first; the emitter computes `rhs op lhs`.
* *Block parameters and arguments* prefer each other's registers, which
  removes most moves on CFG edges (loop variables).
* *Integer extensions, truncations and pointer casts* (`sext zext trunc
  inttoptr ptrtoint` of an integer or pointer) are treated like
  two-address results: the result prefers the register of an operand that
  ends there. A `movsx`/`movzx`/`mov r32` then reads and writes one
  register, and a truncation, which is a 64-bit copy, emits nothing
  (2026-12-06, audit R6c; in the `load_be32`/`load_le32` probes the copy
  of the truncated word went). For a cast this hint comes after the ABI
  register and block-parameter hints: an extension writes any register
  at the same cost and a pointer cast or truncation is one copy wherever
  it goes, so a compare's `zext` passed as the fourth argument is `movzx
  ecx, sil`, not `movzx esi, sil; mov rcx, rsi`
  (`a_cast_passed_as_an_argument_takes_the_argument_register`). With the
  operand's register first, OpenSSL's test programs were 32 KB larger
  (`docs/COMPAT_AUDIT.md` §41.2). `FRCC_DISABLE_PASSES=coalesce-casts`
  turns it off.
Coalescing alone makes the native code 10.9 % smaller (table below).

**Splitting around calls.** A value live across a call either gets a
callee-saved register (if one is free), or — when the saves cost less than
memory accesses at every use — keeps a caller-saved register and is stored
to its home slot before each call it crosses and reloaded after it
(`Allocation::call_saves`, `homes`). Cost model: two accesses, weighted by
the call's loop depth, per call crossed, against the value's use weight.
This is what floats get instead of always living in memory (SysV has no
callee-saved XMM register). Library calls of `memcpy`/`memset` count as
calls. No other splitting is done (see limitations).

**Rematerialization-aware spilling.** Integer constants up to 32 bits,
stack-slot addresses and symbol addresses are never allocated: every
instruction can take them as an immediate, a `lea` or a RIP-relative
operand. Float constants and integer constants beyond 32 bits cost a
`movabs` (plus a `movq` for floats) at each use; they now compete for
registers when a register saves work (used more than once, or inside a
loop their definition is outside of), at half the weight of their uses:
losing the register costs a recomputation at each use but no store, no
memory access and no stack slot. A spilled constant is rematerialized,
never stored; a constant live across a call is recomputed after it.
The 64-bit constant `0xffffffff` whose every use is an `and` does not
compete: the emitter turns those `and`s into `mov r32, r32` (below).

## Addressing modes (`fold_addresses`)

A `ptr_add` whose every use is the address of a load or store in the same
block is not computed: its loads and stores use `[base + index*scale +
disp]`. The offset can be a constant (into `disp`, together with the
access's own offset, kept within ±2^30 so that stack-slot offsets still
fit), a value (index, scale 1), or `x << k` (k ≤ 3) / `x * {1,2,4,8}` with
an `i64` `x` (index `x`, scale `2^k`) when every use of that offset is
such a folded address. A base that is a stack slot becomes `[rbp + slot +
disp]`, a symbol `[rip + sym + disp]` (one reached through the GOT, next
section: its address loaded into a register, then `[reg + disp]`). The
folded values have no location; their base and index are live where the
access is.

## Symbol references: executables and shared libraries (`--shared-pic`, 2026-12-05)

The address of a symbol is either RIP-relative (`lea`, `[rip + sym +
disp]`: `R_X86_64_PC32`) or loaded from the GOT (`mov r, [rip +
sym@GOTPCREL]`: `R_X86_64_REX_GOTPCRELX`); a call is always `call sym@PLT`
(`R_X86_64_PLT32`). The register allocator decides once per symbol
(`regalloc::global_via_got`, `func_via_got`), the emitter follows its
`Loc::Sym { got }`:

| Symbol | executable (default; gcc `-fPIE`) | `--shared-pic` (gcc `-fPIC`) |
|---|---|---|
| defined, `static`, `hidden`, `internal` | direct | direct |
| defined, global, default visibility (weak, tentative too) | direct | GOT |
| defined data, `protected` | direct | GOT (an executable's copy relocation moves it) |
| address of a defined `protected` function | direct | direct |
| not defined in the unit (also an alias, a declaration in FIR) | GOT | GOT |

The `--shared-pic` column is gcc 15.2's `-fPIC` (measured, COMPAT_AUDIT
§37) except for an undefined `hidden` symbol, which gcc refers to
directly; through the GOT it is valid too. Without `--shared-pic`, `ld
-shared` refuses the object ("relocation R_X86_64_PC32 against symbol …
can not be used when making a shared object; recompile with -fPIC"), as
it refuses gcc's `-fPIE` objects. In an executable the linker turns a GOT
load of a symbol the executable defines back into a `lea`
(`GOTPCRELX` relaxation), so `--shared-pic` code costs little there.
Everything else is the same in both modes and valid in a shared library:
thread-local accesses are general dynamic (above), data relocations are
`R_X86_64_64` (dynamic relocations in a library; `const` data with
pointers goes to `.data.rel.ro`, and in a GNU `section("s")` makes that
section `WA`, as gcc -fPIC and Cranelift do, so that no relocation lands
in read-only memory; such data may share a section with read-only data,
not with writable data: `Object::custom_data_section`), jump tables are
in `.text` and relative. The optimizer does not assume interposition, as
clang's default (`-fno-semantic-interposition`): a function of default
visibility may be inlined into its callers in the unit; `weak` and
`noinline` ones never are, and no exported global's initializer is
folded (loads from `local` `const` ones are, audit R7:
`docs/OPTIMIZER.md`).

**Load + extension fusion** (`fuse_loads`). A load of an `i8`, `i16` or
`i32` whose only use is a `sext`/`zext` right after it becomes one
`movsx`/`movzx` (or `mov r32`, `movsxd`) from memory into the
extension's register; the load gets no register. It stays one access of
the same width at the same place, so volatile loads qualify; an unused
extension (which emits nothing) does not, or the load would disappear.
In the programs above it removed 47 of 54 `load; extend` pairs (C
promotes every `char` and `short` it reads), among them three in the hot
loops of `strings`.

**Loads in ALU instructions** (`alu_loads`, 2026-12-07, audit R5). A
non-volatile load whose only use is the next instruction of its block
(only `iconst`s may stand between) is that instruction's memory operand
when it is an `add`, `sub`, `and`, `or`, `xor` or `imul` of 32 or 64 bits
reading the load as its second operand (`add r, [m]`), or as the first of
a commutative one (the operands are swapped; the allocator never makes the
load the two-address instruction's first operand), and when it is a
compare of any integer width that reads the load on either side (`cmp r,
[m]`, `cmp [m], r`, `cmp [m], imm`). Not: an operation with a constant
operand (the other operand is loaded into the result's register anyway),
narrower operations (done in 32-bit registers), `sub` with the load first
(that would be `sub [m], r`, a store), carry chains (their operands stay
in registers). The read happens where the load stood, with nothing but
constants between, so no store, call or atomic operation moves across
it. The load gets no register; its address operands are live up to the
user. The emitter forms the memory operand before it writes the
destination; when both the base and the index of the address are spilled
(two scratch registers for the address), it loads the value into the
other scratch register and the instruction reads that. A path that asks
for such a load in a register fails the function with an internal error
instead of reading a register that was never set. OpenSSL libcrypto:
10,425 fewer instructions, `.text` −25.5 KB (`docs/COMPAT_AUDIT.md`
§45.1).

## Narrow constants and masks (2026-12-06, audit R6)

* A constant of a type of 32 bits or fewer is written with `mov r32,
  imm32` (5 bytes), whatever its sign: the upper half of such a value is
  never read, so `int` -1 no longer costs the 7-byte sign-extending `mov
  r64, -1` (`Emitter::mov_value_imm`, and `MSrc::Low32` for moves of a
  constant into a register or a 64-bit slot).
* `and x, 0xff`, `and x, 0xffff` and `and x, 0xffffffff` on a wider type
  become `movzx r32, r8`, `movzx r32, r16` and `mov r32, r32` (from a
  register or straight from memory): no copy into the destination first
  and no immediate; for `0xffffffff` on `i64` no 64-bit constant in a
  register either.
* Not done: treating the `zext` of a 32-bit result as free. That needs an
  invariant that 32-bit values have a zero upper half, and franker-native
  has none: a truncation is a 64-bit copy, and parameters and call
  results come with an undefined upper half (SysV). Every `zext.i64` of
  an `i32` stays a `mov r32, r32`.
Tests: `tests/programs/72_masks_and_constants.c` on both backends and
every level (e2e, against gcc), FileCheck `tests/fir/canonical_masks.fir`.

## Rotates (2026-12-06, audit R1)

FIR's `rotl`/`rotr` (made by `instcombine`, `docs/OPTIMIZER.md`
"Rotates") become `rol`/`ror` at the value's own width (`r8`, `r16`,
`r32`, `r64`). A constant count is reduced modulo the width; by 0 only the
copy into the destination remains. A variable count goes in `cl`
(`regalloc.rs` fixes it to `rcx`, as for shifts) with no mask: the
processor takes the count modulo 32 (64 for `r64`), and since a rotate is
cyclic, a count modulo 32 rotates an 8- or 16-bit value as the count
modulo 8 or 16 does, which is FIR's meaning. Before R1 every rotate was a
`shl`, a `shr`, an `or` and a copy, with the second count computed by a
`neg`/`sub` when variable. Cranelift's `rotl`/`rotr` have the same
meaning and lower to the same instructions. The encodings of `rol`/`ror`
at every size, register and count form are among the instructions
`x64::tests` compares with the system assembler. Results:
`docs/COMPAT_AUDIT.md` §42.1.

## Wide multiplication (2026-12-07, audit R3a)

FIR's `umulhi.i64 a, b` (the high half of the 128-bit product; irgen makes
it for `__int128` multiplication, `docs/OPTIMIZER.md` "Wide arithmetic")
is `mov rax, a; mul b; mov dst, rdx`. `mul` has no immediate form: a
constant factor goes to `r11`. `regalloc.rs` gives `rdx` a fixed interval
at the instruction, as at a division: no value live through it may be in
`rdx`, except the first operand when it dies there (copied to `rax`
first) and the result. An `i64` `umulhi` and `mul` of the same two
operands (in either order) next to each other in their block share one
`mul` (feature `mul-pairs`): the first of the two emits it and moves its
own half out of `rax` (low) or `rdx` (high); the second only moves its
half. Nothing between them writes `rax` or `rdx`: a spilled result is
stored through `r11`, `rax` is never allocated, and when the low half
comes first, the high half waits in `rdx`, which the `umulhi`'s fixed
interval keeps free of live values, and which the low half's own result
is not given (checked; the emitter falls back to two multiplications if
it were). irgen emits the two next to each other (`umulhi`, then `mul`);
a pair that the optimizer separates keeps the `imul` for its low half.
`x64::tests` compares the encodings of one-operand `mul`/`imul` at every
size with the system assembler. Before R3a a 64×64→128-bit product was
four 32×32-bit `imul`s with masks, shifts and additions for the high half
and one `imul` for the low half. Results: `docs/COMPAT_AUDIT.md` §43.1.

## Carry chains (2026-12-07, audit R3b)

An `add` or `sub` (`i32`, `i64`) of a carry, `f = v ± zext(icmp ult x,
y)` (`ugt y, x` too; for an `add`, the carry on either side), with the
`zext` and the compare used only there, is `adc`/`sbb` reading CF
(feature `carry-chains`). irgen writes every `__int128` addition so
(`lo = a + b`, carry `lo <u a`, `hi = ah + bh + carry`), the subtraction
with the borrow `a <u b`, and C code writes `c += l < t` (OpenSSL's no-asm
`bn_add_words`). `Emitter::carry_chain` decides per block where CF comes
from, with no code emitted in between:

* the low half: the last instruction emitted before `f` is `add` with
  result `x` and operand `y` (its carry is `x <u y`), or `sub x, y` (its
  borrow); its result emitted, not itself an `adc`/`sbb`. Nothing comes
  between: the compare and the `zext` emit nothing, nor do instructions
  whose results are unused or rematerialized, and a spilled result is
  stored with `mov`;
* otherwise the compare, when no code is emitted from it to `f`: `f`
  emits `cmp x, y` itself (both still where they were).

When `v` is `ah + bh` (`ah - bh` for `sbb`) used only by `f` and computed
inside that window, it is merged: `mov d, ah; adc d, bh` (`adc d, ah`
when `d` already holds `bh`; `sbb` then goes through `rax`). Nothing is
emitted from `v` to `f`, so `ah` and `bh` are still in their registers
even if the allocator gave a register to another value after they died;
a `v` computed before the low half is emitted on its own (the low `add`
could reuse its operands' registers), then `adc d, 0`. The peephole's
zero idiom and its `cmp r, 0` removal treat `adc`/`sbb` as readers of the
flags. `x64::tests` compares the encodings of `adc`/`sbb` (register,
memory and immediate forms, every size) with the system assembler;
`tests/wide_arith.rs` checks the forms and the cases left as
`setb`/`movzx` (a signed compare, a carry used twice, code in between,
a carry minus a value, 16 bits). Results: `docs/COMPAT_AUDIT.md` §43.2.

## Epilogues (2026-12-07, audit S1a)

A function with an `rbp` frame (functions that need none have none since
S1b, "Functions without a frame" below) has two changes that shorten its
returns:

* **Short epilogues** (feature `short-epilogues`). The `lea rsp, [rbp-8k]`
  (or `mov rsp, rbp`) that puts rsp back on the callee-saved registers is
  left out when rsp is already there: the function has no `alloca` and the
  prologue subtracted nothing from rsp (`Frame::rsp_fixed`, `sub == 0`;
  a call or inline `asm` leaves rsp where it was). When only rbp was
  pushed and rsp may differ, `leave` (`C9`, 1 byte) replaces
  `mov rsp, rbp; pop rbp` (4 bytes). The epilogue is then `pop rbp; ret`,
  `leave; ret`, or `[lea rsp, [rbp-8k];] pop …; pop rbp; ret`.
* **One shared epilogue** (feature `shared-epilogues`). When a function
  has two or more returns and its epilogue takes 6 bytes or more
  (`lea rsp, [rbp-8]; pop rbx; pop rbp; ret` is 7, `pop r13; pop r12;
  pop rbp; ret` is 6, `pop r12; pop rbx; pop rbp; ret` is 5), the last
  return in the layout emits it, behind a label,
  and every other return moves its value to `rax`/`xmm0`/st0 as before and
  jumps there (2 bytes when the jump is short, 5 otherwise). Shorter
  epilogues stay at each return, as gcc keeps them: a jump would not be
  shorter.

`unwind.rs` knows `leave` (rsp from rbp, then `pop rbp`); the shared
epilogue is an ordinary mid-function epilogue to it, bracketed by
`DW_CFA_remember_state`/`restore_state` when code follows it. The
`check` probe (`crates/frc-driver/tests/idioms.rs`) still has three
returns, `pop rbp; ret` each (2 bytes, not shared): its check passes
with S1b, when the frame goes. Results:
`docs/COMPAT_AUDIT.md` §44.1.

## Tail calls (2026-12-07, audit S2)

A block that ends in a call whose result the function returns unchanged
ends in `jmp callee` after the epilogue instead (feature `tail-calls`;
`Emitter::find_tail_calls`, `tail_call`). The arguments are set up as for
the call (in rdi … r9, xmm0–7, `al` for a variadic callee, the pointer in
r11), the epilogue restores the callee-saved registers and rbp without
touching them, and `jmp sym` (`E9`, `R_X86_64_PLT32` like a call, so a
preemptible symbol goes through its PLT entry) or `jmp r11` follows
(`Inst::TailSym`, `Inst::TailR`). The callee returns to this function's
caller. Conditions, all checked:

* the result is returned unchanged: `ret v` of the call's result, the
  same type and the same return extension (`ret_ext`) in both signatures;
  or the function returns nothing (then any result but `long double` is
  dropped); either directly or through an empty block that only returns
  its parameter;
* every argument is in a register (no stack arguments: they would go
  where the return address is), none is a vector or `long double`, and
  the callee has one result;
* the call saves nothing around itself (nothing is live after it);
* the function cannot have handed out its frame: no stack slot's address
  escapes (`stack_escapes`: a slot address, or one made from it with
  `ptr_add`, used other than as the address of a load, store or block
  copy or in a compare — as a call argument, a stored value, a block
  argument, a returned value, in a cast, a select, inline `asm` or an
  atomic operation), no `alloca`, no `va_start`, and no call to a
  function that returns twice (`setjmp`, `_setjmp`, `__sigsetjmp`,
  `vfork`, `getcontext`, `savectx`, `qsetjmp`, by name as gcc does: a
  `longjmp` from the callee would return into the popped frame);
* the code gets no longer. The jump replaces the call and the `ret` (and
  the move of the result) but repeats the epilogue without its `ret`.
  That pays when the epilogue (with its `ret`) is shorter than 6 bytes,
  as it stays at every return then (S1a), and when the call ends the
  function's only return (or `shared-epilogues` is off) and that block
  returns directly. A longer epilogue is otherwise shared, the call is
  followed by a 2-byte jump to it or to the return block, and the tail
  call would cost the epilogue's size minus 3 to 6 bytes: without this
  rule libcrypto got 3,662 new tail jumps but its `.text` shrank by only
  9,696 bytes, and 1,685 functions of the OpenSSL objects grew (§44.2).

A tail call leaves the caller's frame out of the `rbp` chain, as gcc's
sibling calls do: `__builtin_frame_address(1)` in the callee is the frame
of the caller's caller. `tests/programs/58_alloca_frame_trap.c` expected
otherwise (gcc -O2 `-fno-omit-frame-pointer` printed the same "not two
up: 0" as franker-native); its call is now out of tail position.

Not at `-O0` (`CodegenOptLevel::None`), as gcc only does sibling calls
from `-O2`: the caller stays in backtraces. A tail call leaves the caller
out of backtraces, as with gcc. A function with `ymm` values gets
`vzeroupper` before the jump as before a call or `ret`. The unwind rows
treat the jump like `ret` (CFA = rsp+8 there); the peephole treats it as
the end of the function (flags dead). `tests/programs/23_unwind.c`
single-steps two tail calls (callee-saved restores before `jmp work`, and
`jmp r11`) and unwinds at every instruction; `tests/tail_calls.rs` checks
the conditions on FIR, `tests/programs/79_tail_calls.c` runs them. Not
done: two results (`Ret2`, a struct returned in two registers), and
callees whose stack arguments would fit in the caller's own incoming
argument area. Results: `docs/COMPAT_AUDIT.md` §44.2.

## Functions without a frame (2026-12-07, audit S1b)

A function that needs no frame gets none (feature `frameless`; not at
`-O0`, where gcc keeps `rbp` too): no `push rbp; mov rbp, rsp`, every
return a bare `ret`, every tail call a bare `jmp` after its arguments
(`Emitter::needs_no_frame`, `only_tail_calls`). Conditions, all checked:

* nothing lives in the frame: no stack slot, no spill slot, no
  `long double` value (their homes and the x87 scratch area are in the
  frame), not variadic with `va_start` (the register save area), no inline
  `asm` (its area, and the template may expect `rbp`);
* no callee-saved register is written (it would be pushed);
* rsp stays where the call left it: no `alloca`, no outgoing stack
  arguments, and no call but tail calls (a call needs rsp 16-byte aligned,
  which it is only after `push rbp`); a `memcpy`/`memset` over 128 bytes
  and a thread-local access (`__tls_get_addr`) are calls;
* no parameter is on the stack (they are addressed from rbp);
* nothing reads the frame pointer: no `__builtin_frame_address`,
  `__builtin_return_address`.

The tail calls are found first with the frameless epilogue (a 1-byte
`ret`, so the size rule of S2 always holds); if a call remains that is not
a tail call, the function gets its frame and the tail calls are found
again with the real epilogue. The red zone is never used. rbp keeps the
caller's value, so `__builtin_frame_address(1)` in a callee skips nothing
(a frameless function has no callee but tail callees). After the peephole
pass `check_frameless` rejects (as an error of code generation) any
`push`, `pop`, `leave`, call or `asm` blob in such a function and any
instruction whose listing names rbp or rsp: a case `needs_no_frame`
missed cannot become wrong code.

Unwinding: the CIE's row (CFA = rsp+8, return address at CFA−8) holds at
every instruction, so the FDE has no instructions; `unwind.rs` accepts a
`ret` or tail jump in the middle of such a function (nothing was set up, so
there is nothing to restore). `tests/programs/23_unwind.c` single-steps a
frameless leaf with two returns and a frameless `jmp r11` wrapper and
unwinds with `backtrace()` at every instruction; `tests/frameless.rs`
checks the conditions on FIR; the `get_b` and `check` probes are `Done`.
Results: `docs/COMPAT_AUDIT.md` §44.3.

## Values in `r11` (2026-12-08, audit R4c)

`r11` is the emitter's second scratch register: results computed before
they are stored to a spill slot, addresses of spilled pointers, the callee
of an indirect call or tail call, a jump table's index, 64-bit constants,
struct copies, conversions. Which of these a function's code needs is only
known once it is emitted, so the allocator cannot tell in advance where
`r11` is free. With `alloc-r11` (`lib.rs` `with_r11`), a function whose
allocation spilled an integer value or used a callee-saved register is
allocated again with `r11` in the pool (`regalloc::allocate_r11`, after
`r10`, before `rbx`), emitted, and the emitted code checked
(`emit.rs` `R11Check`):

* The code of each instruction (with what it emits for the positions
  before it: compares, carries, a call's argument moves) is a *span*. If
  an instruction in a span may write `r11` (`x64::Inst::may_write`,
  exhaustive over the instruction forms; calls, tail calls and inline
  `asm` always may), every value in `r11` live in the span is banned —
  except:
  * the span's own result in `r11`: it is emitted as if spilled to a slot
    that does not exist (the code of a spilled result computes it in
    `r11` and stores it last; a load writes `r11` directly). That store
    must be the slot's only use, after every write of `r11`, with no
    label or jump after it; it then becomes `mov r11, src`, or goes;
  * a value in `r11` that dies in the span, when nothing after the
    span's first write of `r11` reads `r11` (`x64::Inst::may_read`): `r11`
    holds it until that write, which may read it — `add r11, rsi` with
    the operand dying in `r11` and the result kept there;
  * the destinations of parallel moves (incoming parameters, block
    parameters, call results): a parallel move reads every source before
    it writes the destination. A move between two memory locations goes
    through `xmm14` instead of `r11` where a value in `r11` is live in the
    span or a move already wrote `r11` there (`movsd` is 2 bytes longer
    than `mov r11`: done everywhere in such a function, `cms_main` grew by
    18 KB).
* A write of `r11` outside every span bans every value in `r11`.
* Bans, and the spans whose code wrote `r11` (as fixed positions of
  `r11` that allow only the value kept and the value that died there),
  go into the next allocation; at most 6 tries, then the function keeps
  the allocation without `r11`. A value whose two-address result (which
  may share its register) is kept out of `r11` takes `r11` last: in
  `r11`, it would cost a copy there. (Keeping whole chains of such
  results out of `r11` saved more copies but left `r11` idle where
  registers are scarce: more spills, `sha256_block_data_order` among
  them; §45.3.)

`FRCC_DISABLE_PASSES=alloc-r11` turns it off; `r11-order` off puts `r11`
first in the pool, which makes nearly every function try it (a stress
test of the check; for R4c it was run by hand on every end-to-end program
at `-O0`–`-O3` and with `frc-fuzz`, §45.3).
`tests/programs/82_r11_values.c` keeps many values live around every
construct above; with the check's main ban removed it crashes, with the
dying-value rule ignoring later reads it prints wrong results.
Results: `docs/COMPAT_AUDIT.md` §45.3.

## Short branches (`x64::Code::assemble`)

Branch relaxation: all `jmp`/`jcc` start long (5/6 bytes); repeatedly,
every branch whose target is within −128..127 bytes of its end with the
current sizes becomes `rel8` (2 bytes). Shortening only moves code closer,
so a branch that fits stays fitting and the iteration ends (two or three
rounds in practice). Jump tables keep `rel32` entries. The result is
byte-for-byte what GNU `as` produces for the same listing
(`x64/tests.rs::branch_relaxation_matches_gnu_as`, branches over gaps of
100–200 bytes in both directions).

## Branch alignment (JCC erratum; `x64::Code::assemble_aligned`)

On Skylake-derived cores with the microcode fix for the "jump conditional
code" erratum (this project's i5-9400 included), a 32-byte block of code
that holds a jump crossing or ending at its end is not kept in the
decoded-uop cache: every pass through it is decoded again by the legacy
decoders (MITE). Measured on zlib's compression (`perf stat -e
idq.mite_uops,idq.dsb_uops`, five code layouts): gcc -O2 runs 220 M uops
from MITE in its good layouts and 965 M in its bad ones (+10 % cycles);
Cranelift-generated code 230 M / 2 800 M (+40 % cycles); franker-native
410–550 M in every layout before this change.

In the blocks of loops (loop depth > 0, `layout::loops`), every `jcc` and
`jmp` — with the instruction before a `jcc` when the decoders fuse the two
(`cmp`, `test`, ALU operations) — that would cross or end at a 32-byte
boundary is moved to the next boundary by NOPs in front of it (as GNU as
does with `-mbranches-within-32B-boundaries`; it pads with prefixes where
it can, this backend with NOPs only: the forms Intel recommends, up to 9
bytes, and GNU as's 10- and 11-byte forms). Offsets are taken from the
function's start, so a function with loops is placed at a multiple of 32
bytes (16 otherwise). Padding moves code apart: a short branch that no
longer reaches becomes long and the padding is computed again (branches
only grow, so this ends). An instruction's offset for the unwind tables is
where its NOPs start, so the CFI rows stay exact at every instruction
boundary. `FRCC_DISABLE_PASSES=branch-align` turns it off. Not done:
calls, `ret` and indirect jumps (rare in loops), prefix padding.

Result on zlib (`minigzip -6`, five layouts): MITE uops 410–550 M → 40–44
M, cycles −3 %, and the spread between layouts gone (1159–1165 M); `.text`
+1.2 %. Tests: `x64/tests.rs::branch_alignment_keeps_loop_jumps_off_32_byte_boundaries`
(loops with 0–39 bytes before them and bodies of 1–140 bytes: no unit
crosses or ends at a boundary, nothing moves outside loops, and the bytes
equal GNU as's for the same list with the NOPs and the chosen branch sizes
(`{disp8}`/`{disp32}`) inserted), `nop_sequences_are_nops` (objdump decodes
every padding of 1–40 bytes as NOPs only).

## False dependencies of scalar float code (2026-11-21)

`movsd xmm6, xmm14` writes only the low 64 bits of `xmm6`; the processor
must wait for the last write of `xmm6` before it can merge. In `fp`'s
Horner loop that last write was the end of the previous iteration's
multiply-add chain, so the iterations, otherwise independent, ran one
after the other: ~116 cycles per call (15 × 4-cycle `mulsd` + 4-cycle
`addsd`) instead of overlapping. gcc copies registers with `movapd` and
clears the destination of `cvtsi2sd` with `pxor`. Now every float
register copy is `movaps` (whole register, removed at register renaming)
and the instructions that write only the low lane without reading their
destination get an `xorps` in front (peephole). `fp`: 102.7 → 44.3 ms
(gcc -O2 35.9). Tests: the encoder's GNU as comparison (copies print as
`movaps`), `peephole::tests::writes_of_the_low_lane_get_their_register_cleared_first`.

## Conditional moves (2026-11-21)

An integer `select` whose condition is a single-use `icmp` right before it
is emitted `cmp a, b; mov dst, els; cmovcc dst, then` — the compare at the
select, its operands read before the select's result is written (the
result may take a register an operand of the compare left), and only
`mov`/`lea`/loads between `cmp` and `cmov` (the peephole's zero idiom
keeps `mov r, 0` when flags are live). Other selects keep `test c, c;
cmovne`. Float selects stay branches. Before, every select was `setcc`
+ `test` + `cmov`.

## Compares at their branches (2026-12-06, audit R8)

A conditional branch on an `icmp` that is the last instruction of the
branch's block and has no other use is `cmp a, b; jcc` (fused). Any other
compare is `cmp; setcc r8`, and each branch on it was `test r8, r8; jcc`:
in OpenSSL's `wpacket_intern_close`, `sub r14, rdi; sete dil; test dil,
dil; je …` and later `test dil, dil; je` on the same byte. Three changes:

* `compares::run`, on FIR before allocation: when every use of an `icmp`
  is a branch condition, each branch that cannot fuse it gets a copy,
  last in its block, if both operands are available there anyway
  (constants, or values live at the end of the block); the original
  then fuses into its own block's branch or, unused, goes. All or
  nothing per compare: if one branch cannot get a copy, the `setcc`
  stays. No live range of a non-constant value grows.
* The emitter: a compare that ends its block and is also used as a value
  (stored, extended, selected) keeps its `setcc`, and the block's branch
  reads the flags of its `cmp` instead of testing the byte (nothing in
  between writes the flags: `setcc`, a store to a spill slot).
* The peephole drops `cmp r, 0` after an instruction that set the flags
  from `r` when only ZF/SF/PF are read; a label no longer stops the walk
  over the readers (every block starts with one, and after a fused
  branch the next block's label came first).

With `instcombine`'s `(a - b) == 0` → `a == b` for a difference nothing
else uses (`docs/OPTIMIZER.md`), the probe (`two_branches` in
`crates/frc-driver/tests/idioms.rs`) is `mov r10, r8; sub r10, r9; jne`,
then `test r10, r10; jne` in the second block, with no `setcc`.
`FRCC_DISABLE_PASSES=remat-compares` and `branch-flags` turn the first two
off.

Limit: "live at the end of the block" is FIR liveness, decided before
allocation. An operand that is live there may be spilled, and then each
recomputed compare reloads it (`mov r11, [rbp-x]; test r11, r11` where
`test r12b, r12b` was): in OpenSSL a handful of functions grow this way
(`docs/COMPAT_AUDIT.md` §41.5). A compare with a memory operand would
avoid the reload; the emitter does not form one yet.

## Parameters in their ABI registers (2026-11-21)

The allocator's hints were value-to-value (two-address operands, block
parameters and arguments). A function parameter now prefers the register
it arrives in, a call argument the register it leaves in — when that
register is in the value's pool and free (`rdx` and `rcx` too since N6,
except across shifts and divisions). Before, the pool order (`rsi` first) gave a two-parameter
function `mov rax,rsi; mov rsi,rdi; mov rdi,rax` at its entry (74 of ~180
zlib functions began with register copies). `FRCC_DISABLE_PASSES=abi-hints`.

## Loop layout (`layout.rs`)

FIR from `for` and `while` loops has the test at the top (`H: cmp; jcc
exit`, body, latch `jmp H`): every iteration runs a not-taken `jcc` and a
taken `jmp`. `layout::block_order` emits the header after the loop's last
block when that block is a latch that only jumps back to it, so the latch
falls into the test and the test branches back into the body (`jcc B`,
taken while looping); the block before the loop jumps to the test once.
Conditions: the header ends in a conditional branch with one successor in
the loop and one outside; it is not the entry block. The number of taken
branches is never higher (a `jmp` on entry replaces the taken `jcc` on
exit) and the code is not larger. Only the order of emission changes: FIR,
the allocation and the moves on every edge are the same. Natural loops come
from the same analysis that gives the spill weights their loop depth
(`layout::loops`).

**Inner loops first, exits after the test.** Loops are rotated innermost
first. After a rotation the loop's exit block moves right after the test
when the test is its only predecessor and it does not fall through where it
is (moving it would cost a `jmp`). irgen places the increment of an outer
`for` before the inner loop; moved after the inner loop's test, it becomes
the outer loop's last block, and the outer loop rotates too: in a nest of
three `for` loops (`matmul`) no iteration of any level runs a `jmp`.

**Loop alignment: tried, not enabled.** Padding the first block of every
loop to 16 bytes (GNU `.p2align 4,,10`, `nop`s placed only after an
unconditional jump so they never run; relaxation counting each padding at
its largest) was implemented and measured against rotation alone (8 code
layouts, best of 7): `nbody_int` −2 %, `matmul` 0 %, `strings` +5 %, `.text`
+3 %. The `strings` loss is the placement of one macro-fused `cmp; jne` of
its hot loop across a 32-byte boundary (the JCC erratum of this
Skylake-derived CPU), the `nbody_int` gain likewise a placement effect: no
gain that holds beyond this machine, so it was removed.

## Peephole (`peephole.rs`)

Applied to the instruction list until nothing changes:
* remove `mov r, r` (64-bit; the 32-bit form clears the upper half and is
  kept);
* remove a `jmp` to the label right after it;
* `jcc A; jmp B; A:` → `jncc B; A:`;
* jump threading: a branch to a label followed only by `jmp C` goes to
  `C` (cycles are left alone);
* store-to-load and load-to-load forwarding **for spill slots only**: an
  access to a C object may be `volatile`, which the instruction list does
  not record, so such accesses are never merged
  (`accesses_to_c_objects_are_never_merged`);
* `mov r, 0` → `xor r32, r32` when the flags are dead (traced forward to
  the next instruction that sets them; `adc` and `sbb` read CF, audit
  R3b; the trace goes on past a label — other paths joining there do not
  make the flags live here — so the `xor` is also used before the shared
  epilogue, audit S1a; inline `asm` stops it);
* a `mov a, b` that repeats one before it in straight-line code is removed
  when neither register was written since (writes of every instruction
  form are listed; anything else, a call, a label or a `jmp` forgets all
  copies). The case it was written for: the count of a variable shift
  copied into `cl` again for every shift by the same amount (zlib's
  `crc32_z` shifts five words by `k << 3` per iteration). The same
  bookkeeping removes the 64-bit `mov b, a` after a 64-bit `mov a, b`:
  both registers already hold the same 64 bits. The case: a call result
  copied out of `rax` and back (`call; mov r8, rax; mov rax, r8`), 3,667
  times in OpenSSL's libcrypto. A 32-bit move on either side clears an
  upper half, so such a pair stays
  (`copy_back_goes_only_for_64_bit_pairs`; audit S3a, `docs/COMPAT_AUDIT.md`
  §41).
* reloads reused (`reused_reloads`, feature `reload-reuse`, 2026-12-07,
  audit R4a, `docs/COMPAT_AUDIT.md` §45.2): through straight-line code
  the pass knows which registers hold what a load of a spill slot would
  give — loaded from the slot, stored to it with a 64-bit store, or copied
  from such a register (a 32-bit load or copy: the low half,
  zero-extended). A later load of the slot is removed (same register) or
  becomes `mov r, r'` (a 32-bit load may use a register holding all 64
  bits, not the reverse), and a store of such a register to its own slot
  is removed. The knowledge of a register ends at its write (the
  instruction forms whose writes are listed; anything else, a call,
  inline `asm`, `jmp` and `ret` forget everything); of a slot at a store
  that may overlap it (an `rbp`-relative store forgets the slots its bytes
  meet; an `rbp`-indexed or `rsp`-based store or a `push` forgets all; a
  store through another register cannot reach a spill slot, whose address
  is never taken — the allocator relies on that too); of everything at a
  label something jumps to: a branch, an `asm goto`, or a jump table
  (`emit.rs` passes the labels its tables reach, `Code::table_targets`,
  which the instruction list does not show). A conditional branch keeps
  it on the fall-through path, and a label nothing refers to is reached
  only from above. The case: sha256's eight reloads of `ctx` for
  `ctx->h[i] += …` (`no-asm` stack loads 152 → 121). Tests:
  `peephole::reload_tests`, `tests/programs/81_reload_reuse.c`.

* `cmp r, 0` → `test r, r` (same flags, shorter), or nothing when the
  instruction before computed `r` with `and`/`or`/`xor` (same flags), or
  with `add`/`sub` and every reader of the flags (followed into a branch
  target, one level) tests only ZF/SF/PF. zlib: 882 such compares before,
  ~64 removed, the rest `test`.
* `xorps x, x` in front of `cvtsi2sd`/`ss`, `cvtss2sd`/`cvtsd2ss` and
  `sqrtss`/`sqrtsd` that do not read `x` (they keep its upper bits and so
  depend on its last write). Register-to-register copies of floats are
  encoded `movaps` instead of `movss`/`movsd` (which merge into the
  destination) — see "False dependencies" below.

**Variable shift counts.** The processor masks the count in `cl` to 5 bits
(32-bit shifts) or 6 bits (64-bit): exactly FIR's `count mod bits` for
`i32`/`i64`, so the `and ecx, 31|63` before such a shift was dropped; 8-
and 16-bit values are shifted as 32-bit registers and keep it.

## Vectors (SSE2)

The vectorizer (`docs/OPTIMIZER.md`) makes FIR values of 128-bit vector
types. They are allocated in the XMM class like floats; a function with
vector values gets 16-byte spill slots (`Allocation::wide_spills`); a
vector live across a call is never "split around it" (those saves are 8
bytes) but spilled. Instruction selection (`emit.rs::vector_inst`):
`movups` loads, stores and register moves (no alignment needed),
`addps/pd subps/pd mulps/pd divps/pd`, `paddd/q psubd/q pand por pxor`,
`pslld psrld psrad psllq psrlq` by an immediate, splats with `shufps` (f32),
`movlhps` (f64, i64 after `movq`) and `pshufd` (i32 after `movd`); a
splat of the constant 0 is `pxor`. `reduce` folds the upper half onto the
lower one (`pshufd 0x4E` + the lane operation), for four lanes once more
with `pshufd 0xB1`, then moves lane 0 out (`movd`/`movq`). Operands of
arithmetic are always registers: an SSE instruction with a memory operand
needs 16-byte alignment, which spill slots do not have. Vector block
parameters (a reduction's accumulator) are moved on edges with `movups`
(registers and 16-byte spill slots; a cycle goes through `xmm15`, a
memory-to-memory move through `xmm14`). The encodings are checked against
GNU `as` with the other instruction forms (`x64/tests.rs`).

Lane types i8 and i16 (`paddb/w psubb/w pmullw`, word shifts), compares
(`pcmpeq/pcmpgt` b/w/d; `ne`, `sle`, `sge` by inverting with all ones;
i64 lanes only `==`/`!=`, as `pcmpeqd` plus a swap of the dword halves —
ordered i64 compares need SSE4.2 and are not made; unsigned compares
arrive as signed ones, the vectorizer flips the sign bits), `cmpps/cmppd`
for floats (gt/ge with the operands swapped), `select` as `e ^ ((e ^ t) &
m)` (one scratch register per step), and the lane conversions:
`widen` — `punpckl/h` with zero (zext), `pcmpgtd` sign mask (i32 sext),
unpack with itself plus an arithmetic shift (i8/i16 sext), `cvtdq2pd` /
`cvtps2pd` after `movhlps` for the high half; `narrow` — `shufps 0x88`
(i64 → i32), sign-extending shifts then `packssdw`/`packsswb` (the
saturating pack then keeps the truncated value), `cvtpd2ps` twice plus
`movlhps`; `cvtdq2ps`. Splats of i8/i16 duplicate the low byte/word with
`punpcklbw/punpcklwd` before `pshufd`.

## AVX2 (`-m avx2`)

With `-m avx2` the vectorizer makes 256-bit vectors, which franker-native
emits in VEX encoding (`encode_vex`: two-byte form when it fits, as GNU
`as` chooses — also for `vmovups ymm, ymm` with the operands swapped):
three-operand arithmetic `dst = src1 op src2`, so no two-address copies;
`vpmulld` (i32 multiplication) and `vpcmpgtq`/`vpcmpeqq` (i64 compares)
exist here. Lane-crossing details: `widen` takes the low half of a ymm
register as its xmm register, the high half through `vextracti128`, then
`vpmovsx/vpmovzx`, `vcvtdq2pd`, `vcvtps2pd`; `narrow` packs within the
128-bit halves (`vpackssdw`, `vshufps 0x88`) and puts the quadwords in
order with `vpermq 0xD8`, or demotes each half (`vcvtpd2ps`) and joins
them with `vinserti128`; `reduce` adds the two halves (`vextracti128`)
before the 128-bit reduction; splats are `vpbroadcastb/w/d/q` and
`vbroadcastss/sd`. A function with 256-bit values has 32-byte spill slots
(`Allocation::ymm`) and executes `vzeroupper` before every call and
return (SSE code after dirty upper halves is slower). Every AVX form is in
the GNU `as` comparison test.

## `long double`: x87 code (`emit/x87.rs`, 2026-11-22)

FIR `f80` (C `long double`) is computed with the x87 unit; SSE has no
80-bit format. The x87 register stack is not allocated: every used `f80`
value has a 16-byte home in the frame (16-aligned; a parameter's home is
its incoming stack slot) and the allocator gives it no location. An
instruction loads its operands (`fld tbyte`), computes on the x87 stack
and pops the result to its home (`fstp tbyte`, or `fstp st(0)` when the
value is unused), so the stack is empty between FIR instructions — at
every call, branch and return (`%st0` holds only a returned value).
`fld`/`fstp` of the 80-bit format copy any bit pattern unchanged, so a
signalling NaN or a non-canonical encoding survives every move.

* Arithmetic `faddp/fsubp/fmulp/fdivp st(1), st`, `fchs`; compares
  `fcomip` (relational, as gcc) or `fucomip` (equality) giving the flags
  of `ucomisd`, then the same `setcc` code as SSE compares; `select` is a
  `cmov` between the two homes' addresses and one `fld`.
* Conversions: integers through the scratch slot (`fild qword`, plus 2^64
  from an f32 constant for `u64` with the top bit set); to integers
  saturating as FIR specifies (NaN → 0, comparisons with ±2^k before a
  `fistp qword` under a round-toward-zero control word restored after, a
  subtraction of 2^63 for `u64`; an `i1` keeps its low bit), matching
  `fold::sat_x87_to_int`. These sequences live in `x87seq.rs`, shared
  with the Cranelift backend's x87 helpers;
  `fpromote` by `fld dword/qword`, `fdemote` by `fstp dword/qword` (one
  rounding).
* Block parameters: a parallel copy of homes, cycles broken by keeping
  one value on the x87 stack (at most two registers in use).
* Calls: arguments at 16-aligned offsets of the outgoing area
  (`regalloc::stack_args` counts the holes), results popped from `%st0`.
* `_Complex long double` (class COMPLEX_X87, G13 C2, 2026-12-05): a FIR
  `ret2` of two `f80` values loads the imaginary part, then the real
  part (`%st0` = real, `%st1` = imaginary). After a call returning
  two `f80` values the code pops `%st0` to the call's home and `%st1` to
  the home of its `result2` (copied to every further `result2` of the
  same call; `fstp st(0)` when there is none), so the stack is empty
  again. `result2` itself emits nothing. A return of one `f80` together
  with a value of another type is rejected with an error (irgen never
  produces one: no other SysV class pairs X87 with another eightbyte).
* Encodings: `X87M` (16 memory forms) and `X87` (13 register-stack forms)
  in `x64.rs`, all in the GNU `as` comparison test. The peephole knows the
  x87 compares set the flags and that x87 code writes no GPR.

Cost: memory-bound code (like gcc -O0 for `long double`), one home per
SSA value (frames grow with the number of `long double` temporaries).
Functions without `f80` values are unaffected (identical objects).

## Atomics (G9)

x86-64 is TSO: a plain load is an acquire (and a sequentially consistent)
load, a plain store a release store. So `atomic_load` is a `mov`
(`movzx` for 8/16 bits), `atomic_store` a `mov` unless it is `seq_cst`,
then `xchg`; `fence seq_cst` is `mfence` and the other fences emit nothing;
`atomic_rmw` is `lock xadd` (add; sub negates first), `xchg`, or for
and/or/xor/nand a `lock cmpxchg` retry loop (`rax` = old, `rdx` = new);
`atomic_cas` is `lock cmpxchg` with the expected value in `rax`. The
allocator keeps every value but the instruction's result out of `rdx` at an
atomic instruction (fixed intervals, as for `div`), so `rax` and `rdx` are
free for these sequences; the address comes from `mem_operand_no_rax`.
The encodings (`xchg`, `lock xadd`, `lock cmpxchg`, `mfence`, every size)
are checked against GNU `as` (`x64/tests.rs`), the choice per memory order
by `tests/atomics.rs`, the semantics by `tests/programs/60`–`62` (threads,
and the store-buffering litmus test: relaxed shows the both-zero outcome,
`seq_cst` and the `seq_cst` fence never do). A 16-bit locked instruction
puts the operand-size prefix before LOCK (`66 F0 0F C1 …`), GNU `as`'s
order; the processor accepts either.

## Thread-local storage (G10)

A `thread_local` global's symbol is `STT_TLS` (an undefined one too, as GNU
`as` marks it: the linker checks that TLS relocations refer to TLS
symbols); its data goes to `.tdata` (`PROGBITS`) or, when zero, `.tbss`
(`NOBITS`), both `SHF_ALLOC | SHF_WRITE | SHF_TLS` (`WAT`), a `const` one
too; with GNU `section("s")` to that section, `PROGBITS` and `WAT` whatever
its initializer (gcc's rule). `global_addr` of it is the general-dynamic
sequence of the x86-64 TLS ABI (`Inst::TlsGd`), exactly the 16 bytes the
linker recognizes:

```
66 48 8d 3d <R_X86_64_TLSGD var-4>       data16 lea rdi, [rip + var@tlsgd]
66 66 48 e8 <R_X86_64_PLT32 __tls_get_addr-4>   data16 data16 rex.W call
```

leaving the address of the current thread's instance in `rax`. In an
executable the linker rewrites it to local exec (`mov rax, fs:0; lea rax,
[rax + var@tpoff]`) or initial exec (the variable in a shared library);
in a shared library it stays a call, valid for a library loaded with
`dlopen` too. The allocator treats such a `global_addr` as a call: its
result gets a register (never a RIP-relative operand), the caller-saved
registers are clobbered and values live across it are split around it
(`call_saves`), `vzeroupper` comes before it in AVX code, and the peephole
pass knows it writes the flags. An unused one emits nothing. The listing
prints it as GNU `as` reads it (`data16 lea …`, `.value 0x6666`, `rex64
call …@PLT`, since `as` refuses a second `data16`); `x64/tests.rs`
compares the bytes. Local-exec, initial-exec and local-dynamic sequences
are not generated (`tls_model` is `E0900`): the linker's relaxation gives
an executable the short forms anyway.

## Inline asm (G11)

The machine code of every template of a module comes from one run of the
GNU assembler (`frc_codegen::asm::assemble`: each statement expanded with
its registers into a section `.text.frcc_asm_K`, the object read back
section by section; docs/FIR.md "Inline assembly"). `emit/asm.rs` puts it
into the function as `Inst::Blob` — the bytes, their relocations (raw ELF
types, `RelocKind::Raw`, moved by the blob's position) and the `asm goto`
label references (fixups to labels of this function). For the code around
it an `asm` is a call: `regalloc.rs` makes it a clobber point (no value
lives in a caller-saved or SSE register across it; values live across are
split around it as around a call), and the peephole pass never looks past a
blob (it may read or set any flag). The sequence:

1. the callee-saved registers the template may change (its clobbers and
   operand registers among `rbx`, `r12`–`r15`) are stored to the first five
   words of the frame's *asm area* (rbp-relative, sized for the `asm` of
   the function with the most operand values);
2. every operand value goes to its word of the asm area, from wherever the
   allocator put it, and then each operand register is loaded from there in
   the operand's size (`movzx` for 1 and 2 bytes) — so no load overwrites a
   value another operand still needs, whatever registers the values were
   in;
3. the template;
4. on every way out (the fall-through, and a stub per `asm goto` label) the
   register outputs are stored to their stack slots (rbp-relative: no
   register needed for the address), then the flag outputs as 0/1
   (`setcc al; movzx eax, al`, then a store in the output's size), and for
   `asm goto` `eax` gets the way's number and jumps to a common join;
5. the saved callee-saved registers are loaded back; the `asm goto`
   result moves from `eax` to its register.

The template runs in the function's own frame: `rbp` is the frame pointer
(sema refuses an `rbp` clobber at every level, as gcc does whenever it
keeps a frame pointer — `-O0`, `-fno-omit-frame-pointer`; a template must
not change it), there is no red zone to protect (frcc never uses one), and `rsp` is
16-byte aligned at the template only by accident, as with gcc. The FDE of
the function stays valid (its CFA is `rbp`-based). The listing shows a
blob as `; inline asm (N bytes): <template lines joined by " | ">` (the
bytes themselves are not disassembled).

**Cranelift** cannot put foreign code inside a function: every statement
becomes a local function `__frcc_asm.N` (a *trampoline*, built from the same
assembler bytes with this backend's encoder: `frc-backend-cranelift/src/asm.rs`)
that the function calls with the address of a block of its frame holding
the operand values (8 bytes each). The trampoline pushes `rbp` and `rbx`,
`r12`–`r15`, keeps the block address and the outputs in its frame (`rsp`
16-byte aligned), loads the operand registers (`rdi`, the block's address,
last), runs the template and its `asm goto` stubs, stores the outputs
through the addresses in the block, restores the registers and returns the
way's number. For the caller it is a call. Its relocations are added to
the object after `cranelift-object` wrote it (`symbols::add_asm_relocs`).
A template that names `rsp` or `rbp` itself would see the trampoline's
frame, so the Cranelift backend refuses it with a precise error ("code
generation failed: … names 'rsp' or 'rbp' itself … use --backend
franker-native (or --backend auto)"; `--backend auto` falls back to
franker-native); the trampolines have no unwind information (like the x87
helpers).

## Unwind information (`unwind.rs`)

Every function has an FDE in `.eh_frame` (DWARF call frame information,
as gcc emits by default with `-fasynchronous-unwind-tables`). Without it,
`backtrace()`, profilers and debuggers stopped at the first frame compiled
by frcc, and a C++ exception thrown through such a frame (a callback
called from C) terminated the program.

**Rows from the final code.** `unwind::cfi_program` walks the instruction
list after the peephole pass with the byte offset the assembler gave each
instruction (`Code::inst_offsets`) and follows the frame:

| After | CFA | Saved |
|---|---|---|
| (entry) | `rsp+8` | return address at CFA−8 (CIE) |
| `push rbp` | `rsp+16` | `rbp` at CFA−16 |
| `mov rbp, rsp` | `rbp+16` | |
| `push rbx` … `push r15` | | each at CFA−24, CFA−32, … |
| `pop r15` … `pop rbx` (epilogue) | | restored |
| `pop rbp`, or `leave` | `rsp+8` | `rbp` restored |
| `ret` or a tail call's `jmp` (audit S2) followed by code | rows of the body again | |
| (a function without a frame, audit S1b) | `rsp+8` throughout: the FDE has no instructions | |

The rows are exact at every instruction boundary, not only at calls: a
signal can arrive anywhere. An epilogue in the middle of a function (a
`return` with a short epilogue has its own, the shared one may be followed
by other blocks; audit S1a) is bracketed by `DW_CFA_remember_state` and
`DW_CFA_restore_state`. Any instruction that changes `rsp` or `rbp`
otherwise (other than `sub rsp, N` in the prologue, which does not move the
CFA once `rbp` is the frame pointer) is an error of code generation, not
silently wrong unwind data.

**Layout.** One CIE (`zR`, code alignment 1, data alignment −8, return
address column 16, FDE pointers `pcrel|sdata4`), one FDE per function, 8-byte
aligned, `pc_begin` relocated (`R_X86_64_PC32`) against the `.text`
section symbol plus the function's offset, as GNU `as` does: valid in
executables, PIEs and shared objects. The section type is
`SHT_X86_64_UNWIND`; `ld --eh-frame-hdr` builds the lookup table from it.

## Turning parts off: `FRCC_DISABLE_PASSES`

The variable that leaves optimizer passes out also turns off the backend
optimizations: `peephole`, `short-branches`, `fold-addresses`,
`fuse-loads`, `remat`, `split-calls`, `coalesce`, `loop-rotation`,
`branch-align`, `abi-hints`, `alloc-rcx-rdx`, `coalesce-casts`,
`remat-compares`, `branch-flags`, `mul-pairs`, `carry-chains`,
`short-epilogues`, `shared-epilogues`, `tail-calls`, `frameless`,
`rex-order`, `alu-loads`, `reload-reuse`, `alloc-r11`, `r11-order`
(`frc_backend_native::Features`; `r11-order` off is a stress test, not an
optimization), and `unwind` leaves out `.eh_frame`
(to measure its cost; the code itself is the same). Each one alone
and all together were checked to give programs with the same output
(every end-to-end program, `-O2`). The set of disabled names is part of
the incremental-cache key (it was not before — see "Bugs").

## Results

Reference machine (i5-9400, Linux), release build, `-O2`, measured with
nothing else running. Raw tables:
`benchmarks/results/2026-11-17-m6-native-x86_64-linux.md`.

**Run time** (`benchmarks/runtime.sh`: median over 5 code layouts of the
best of 5 runs, ms):

| Program | before M4 (`b0f89c6`) | M4 | now | now vs M4 | Cranelift | gcc -O2 |
|---|---:|---:|---:|---:|---:|---:|
| `matmul` | 78.6 | 81.4 | 33.2 | −59 % | 55.4 | 22.5 |
| `nbody_int` | 213.0 | 216.6 | 197.4 | −9 % | 132.9 | 125.1 |
| `sieve` | 592.7 | 573.0 | 467–561 | −2…−18 % | 493.5 | 415.0 |
| `strings` | 89.0 | 102.0 | 71.8 | −30 % | 67.3 | 41.1 |
| `struct_abi` | 260.1 | 232.6 | 214.7 | −8 % | 191.0 | 414.8 |

The slowdowns that milestone 4's inlining caused with this backend
(`strings` +15 %, `matmul` +4 %, `nbody_int` +1.5 % against `b0f89c6`)
are gone: every program is faster than before milestone 4. `sieve` is
memory-bound and its layouts spread by ±15 % (two runs gave medians of
467 and 561 ms), so only "not slower" is claimed for it. `matmul` is now
faster than with Cranelift: its inner loop is ten instructions — two
loads and a store with `[base + index*8]` operands, no register move, no
spill (the test at the top, a `jmp` back and the `movsxd` of `j` remain:
the optimizer does no loop rotation or induction-variable widening).

**Code size** (`.text` of the 6 benchmark and 22 end-to-end programs,
`-O2`, bytes): milestone 4 39 475, now 31 766 (**−19.5 %**). With one
optimization turned off (`FRCC_DISABLE_PASSES`):

| Turned off | `.text` | larger by |
|---|---:|---:|
| (none) | 31 766 | |
| `coalesce` | 35 712 | +12.4 % |
| `short-branches` | 33 355 | +5.0 % |
| `peephole` | 32 546 | +2.5 % |
| `fold-addresses` | 32 125 | +1.1 % |
| `fuse-loads` | 31 964 | +0.6 % |
| `remat` | 31 837 | +0.2 % |
| `split-calls` | 31 797 | +0.1 % |
| all seven | 38 680 | +21.8 % |

(All seven off is still 2 % smaller than milestone 4: the spill choice by
loop-weighted density and the live ranges with holes.)

## Compile time

`benchmarks/function_codegen.sh` against the milestone 4 compiler (best of
5, ms, one thread; the raw tables with `-j1`…`-j6` are in the results
file):

| Unit | native code generation M4 | now | whole compilation M4 | now |
|---|---:|---:|---:|---:|
| 300 small functions, `-O2` | 4.1 | 6.6 | 73.0 | 75.5 |
| 5000 small functions, `-O2` | 74.0 | 120.1 | 1003.9 | 1051.5 |
| 5000 small functions, `-O0` | 69.4 | 130.6 | 335.2 | 385.7 |
| 4 functions × 2500 branches, `-O2` | 809.4 | 160.2 | 1604.1 | 1068.3 |
| 4 functions × 2500 branches, `-O0` | 555.0 | 172.5 | 774.6 | 394.6 |

Large functions are compiled 3–5× faster than before (the old liveness
was quadratic in practice: blocks × values); small functions cost about
1.6–1.9× (25 µs instead of 14 µs per function: loop depths, folding,
fusion, two passes of hints, the peephole pass and relaxation, each a few
microseconds). For a whole `-O2` build of 5000 functions that is +5 % on
one thread and nothing measurable with `-j6` (474 vs 510 ms, within
noise). Code generation with Cranelift is unchanged.

## Results: unwind information and loop layout

Against the previous commit (`2c2b330`), same machine; raw tables in
`benchmarks/results/2026-11-17-m6-unwind-layout-x86_64-linux.md`.

| Program | run ms before | now | change |
|---|---:|---:|---:|
| `matmul` | 33.2 | 29.8 | −10 % |
| `strings` | 72.1 | 65.3 | −9 % |
| `nbody_int` | 197.4 | 200.7 | +1.7 % median, best layouts equal |
| `struct_abi` | 214.8 | 216.4 | within noise |
| `sieve` | 711 | 587 | layout noise (±15 %) |

Rotation removes an instruction per iteration of every rotated loop; the
`nbody_int` median moved with code placement (its listing differs only by
rotated loops, its best layout is 196.0 vs 195.9 ms). `.text` at `-O2`:
−0.7 %. `.eh_frame` adds 4 904 bytes to the 28 objects at `-O2` (about 18 %
of `.text`, 43 bytes per function on average; it is not read unless
something unwinds). Code generation: +0.9 µs per function for the unwind
information (+5.7 % of native code generation for 5000 small functions,
+0.6 % of the whole build), rotation not measurable, large functions
unchanged.

## Correctness checks

* Unit tests (`regalloc.rs`): two-address results take the dying first
  operand's register; commutative results take the dying second
  operand's; a float used often after a call is split around it (saved,
  home slot), one used once lives in memory; repeated constants get
  registers, single ones and those across calls are rematerialized, under
  pressure a constant loses its register without a spill slot; scaled
  indices fold, an offset also used elsewhere becomes a plain index; a
  load followed by its extension is fused (volatile too), not with a
  second use, something in between or an unused extension. Mutation
  checks (by hand): disabling remat candidates, splitting, the commutative
  swap or the unused-extension guard each makes its test fail.
* `peephole.rs`: every rule, the zero idiom only where flags are dead,
  threading stops at cycles, accesses to C objects never merged.
* `x64/tests.rs::branch_relaxation_matches_gnu_as`.
* `tests/programs/22_backend_regalloc.c` (all levels, both backends,
  against gcc): values across real (indirect) calls, pressure, every
  element size of scaled indexing, volatile accesses, commutative
  operations, long and short branches, narrow loads of every type
  extended to `int`/`long` (also volatile, and a volatile read whose value
  is unused), float and 64-bit constants in loops.
* Every end-to-end and benchmark program with each optimization turned off
  alone and all together: same output.
* `frc-fuzz --mode diff --levels all` (12 configurations per program,
  against gcc, also one vs four threads): 600 + 600 + 500 programs on the
  successive final versions, 0 failures; `--mode abi` 300 + 300 + 300, 0
  failures; `--mode frontend` 2000 + 1000, 0 panics.
* Unwind information: `tests/programs/23_unwind.c` single-steps its own
  code (a SIGUSR1 handler sets the trap flag in the interrupted context)
  and at every one of several thousand instruction boundaries — inside
  prologues, between pushes, in epilogues, after a `ret` in the middle of
  a function — unwinds with glibc's `backtrace()` and compares the frames
  of `main` and its callers with a synchronous backtrace; every level, both
  compilers. `crates/frc-driver/tests/unwind.rs`: a C++ exception thrown in
  a callback crosses a frame compiled by frcc (g++ links both); `readelf`
  decodes the CFI of every end-to-end object without a warning, with one
  FDE per function covering exactly the function; the rows of a function
  with two returns. Mutations: CFA not reset after `pop rbp` (194 bad
  unwinds), no `restore_state`, rows of pushes one instruction early (both:
  the unwinder crashes) — each fails `23_unwind.c`. `unwind.rs` unit tests:
  LEB128, register numbers, the exact bytes for a prologue/epilogue, the
  bracketing of a mid-function epilogue, rejection of unknown `rsp`/`rbp`
  changes, the `.eh_frame` layout.
* Loop layout: `layout.rs` unit tests (a counting loop, a `do`/`while`
  that stays, an exit with another predecessor that stays, a nest whose
  outer increment lies before the inner loop: `[entry, b1, b2, h2, l1, h1,
  e1]`). Every end-to-end and benchmark program at `-O2` with
  `loop-rotation`, with `unwind`, and with all backend features off: same
  output as gcc (except `23_unwind.c` without `unwind`, which is what it
  tests). With rotation off, `.text` is byte-for-byte the previous
  commit's for all 28 programs at `-O0` and `-O2`.
* On the successive versions: `cargo test --workspace` (237 tests on the
  final one), `frc-fuzz --mode diff --levels all` 400 + 500 + 600
  programs, `--mode abi` 300 × 3, `--mode frontend` 1000 + 1000 + 2000:
  0 failures.
* Compile-time changes (below) were checked to give byte-identical objects
  and listings for every end-to-end and benchmark program and both
  generated units.

## Bugs found during this work

* Branch relaxation first did not count that a forward target comes
  closer by the bytes the branch itself loses when it becomes short, so it
  kept some branches long that GNU `as` makes short (correct, but bigger
  code; e.g. a `je` over 120 bytes): caught by
  `branch_relaxation_matches_gnu_as` before any program ran.
* A fused load whose extension is unused would vanish with it (the
  emitter drops unused pure instructions) — a lost volatile read; found
  in review, guarded and tested.
* The first version of `alu_loads` (audit R5) fused a load followed by a
  compare without checking that the compare reads the load: the load's
  real use came later, so it either failed with the internal error above
  (45 OpenSSL objects) or, with a store before that use, read memory after
  the store (wrong code). Found by the OpenSSL build, fixed, and both
  shapes are tests (`alu_loads.rs`, `tests/programs/80`).
* `frcc build --incremental` did not key on `FRCC_DISABLE_PASSES` (an M4
  bug): regression test in `crates/frc-driver/tests/incremental.rs`.
* Compile time: the first version of this work made native code
  generation of one function of 68 000 instructions take 590 ms (M4: 200):
  sizing instructions for relaxation encoded each into a fresh buffer with
  its own label table (250 ms, quadratic), the bit-vector liveness was
  blocks × values (160 ms; now SSA path exploration, 3 ms), the cost of
  saves around calls looked at every call for every interval (now prefix
  sums), register availability tested every inactive interval per
  candidate register (now once per interval), and the loop-depth analysis
  walked the dominator tree for every edge (now only for retreating
  edges): 40 ms now.

**Unwind information and loop layout.** The first version of rotation
moved only innermost loops in `matmul`: irgen puts the outer increment
before the inner loop, so the outer loop's last block was the inner latch
(fixed by placing the exit after the rotated test, inner loops first). It
also computed the predecessors a second time (+1 µs per function). The
`backtrace()` check through recursion first passed with gcc only at `-O0`:
gcc turned the recursion into a loop; the test now calls through a
`volatile` function pointer.

## Not done (limitations)

* Splitting only around calls. A value spilled because of pressure lives
  in memory over its whole lifetime (load at every use, store after the
  definition); no splitting at loop boundaries, no second-chance
  allocation.
* Spill code is not moved out of loops; rematerialization covers only
  constants (not, e.g., `lea` of a slot plus offset kept in a register).
* Block layout is loop rotation only (with the exit placed after the
  rotated test). No profile- or probability-driven layout, cold blocks
  stay where FIR puts them, and a conditional branch with neither
  successor next still costs `jcc` + `jmp` outside loops.
* Unwind information only for this backend: Cranelift objects have no
  `.eh_frame` (`frc-backend-cranelift` does not enable it). No DWARF
  debug information (`.debug_line`/`.debug_info`) yet.
* The peephole pass has no liveness: copy chains like `mov a, b; mov c,
  a` stay (10 occurrences in all the programs above).
* SysV has no callee-saved XMM register, so floats across calls are
  either split (a store and a load per call) or in memory.
* `long double` values are never kept in x87 registers across FIR
  instructions and their homes are not shared between values whose
  lifetimes do not overlap.
* Code generation of small functions costs more than in milestone 4 (more
  analyses per function; see "Compile time").
* Inline `asm` (G11) costs what a call costs around it (no value in a
  caller-saved register across it, operands through the frame), whatever
  the template clobbers; templates are x86-64 ELF only and need the GNU
  assembler at compile time.

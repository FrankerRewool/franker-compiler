//! Where the arguments of an x86-64 System V call go (`docs/ABI.md`).
//!
//! One implementation for both backends and for both sides of a call:
//! franker-native's calls, prologue and register allocation, and the
//! Cranelift backend's x87 trampoline, entry adapters, `va_start` and `%al`
//! thunks lay out arguments with [`layout`].

use frc_ir::{ArgExt, Type};

/// Integer / SSE argument registers.
pub const INT_ARG_REGS: u32 = 6;
pub const SSE_ARG_REGS: u32 = 8;

/// Where one argument goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgPlace {
    /// Integer argument register: index into rdi, rsi, rdx, rcx, r8, r9.
    Gp(u8),
    /// SSE argument register (xmm0 … xmm7).
    Xmm(u8),
    /// The stack, this many eightbytes into the argument area.
    Stack(u32),
}

/// The places of a call's arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgLayout {
    pub places: Vec<ArgPlace>,
    /// Eightbytes of the argument area, holes included (not rounded up).
    pub stack_words: u32,
    /// Integer and SSE registers used (`%al` of a variadic call is `sse`).
    pub gp: u32,
    pub sse: u32,
}

/// Lay out arguments of FIR types with their attributes, in order: a
/// `byval` aggregate takes whole eightbytes of the stack at a multiple of
/// its alignment; a `long double` (`f80`, class X87) two eightbytes at a
/// 16-byte aligned offset; `f32`/`f64` the next SSE register, or the stack
/// when they are used up; anything else the next integer register, or the
/// stack. A later argument of one class still takes a register when the
/// other class's are used up.
pub fn layout(args: impl IntoIterator<Item = (Type, ArgExt)>) -> ArgLayout {
    fn on_stack(words: u32, align16: bool, stack: &mut u32) -> ArgPlace {
        if align16 {
            *stack = stack.next_multiple_of(2);
        }
        let p = ArgPlace::Stack(*stack);
        *stack += words;
        p
    }
    let (mut gp, mut sse, mut stack) = (0u32, 0u32, 0u32);
    let places = args
        .into_iter()
        .map(|(t, ext)| {
            if let ArgExt::ByVal { size, align } = ext {
                on_stack(size.div_ceil(8), align > 8, &mut stack)
            } else if t == Type::F80 {
                on_stack(2, true, &mut stack)
            } else if t.is_float() {
                if sse < SSE_ARG_REGS {
                    sse += 1;
                    ArgPlace::Xmm(sse as u8 - 1)
                } else {
                    on_stack(1, false, &mut stack)
                }
            } else if gp < INT_ARG_REGS {
                gp += 1;
                ArgPlace::Gp(gp as u8 - 1)
            } else {
                on_stack(1, false, &mut stack)
            }
        })
        .collect();
    ArgLayout { places, stack_words: stack, gp, sse }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As gcc 13: holes before 16-byte aligned arguments, registers kept
    /// for later arguments of the other class, aggregates in whole
    /// eightbytes.
    #[test]
    fn arguments_are_placed_like_gcc() {
        let mut args: Vec<(Type, ArgExt)> = vec![(Type::I64, ArgExt::None); 7];
        args.extend([(Type::F80, ArgExt::None), (Type::I64, ArgExt::None), (Type::F64, ArgExt::None), (Type::F80, ArgExt::None)]);
        let l = layout(args);
        assert_eq!(&l.places[5..], &[ArgPlace::Gp(5), ArgPlace::Stack(0), ArgPlace::Stack(2), ArgPlace::Stack(4), ArgPlace::Xmm(0), ArgPlace::Stack(6)]);
        assert_eq!((l.stack_words, l.gp, l.sse), (8, 6, 1));
        // (long, struct{long double} byval 16-aligned, long, 24-byte byval,
        // 9 doubles): offsets 0, 2 (after a hole), 4, 5; the ninth double
        // after the eightbytes of the aggregates.
        let mut args = vec![(Type::Ptr, ArgExt::ByVal { size: 8, align: 8 }), (Type::Ptr, ArgExt::ByVal { size: 16, align: 16 }), (Type::Ptr, ArgExt::ByVal { size: 8, align: 8 }), (Type::Ptr, ArgExt::ByVal { size: 24, align: 8 })];
        args.extend(std::iter::repeat_n((Type::F64, ArgExt::None), 9));
        let l = layout(args);
        assert_eq!(&l.places[..4], &[ArgPlace::Stack(0), ArgPlace::Stack(2), ArgPlace::Stack(4), ArgPlace::Stack(5)]);
        assert_eq!(l.places[12], ArgPlace::Stack(8));
        assert_eq!((l.stack_words, l.gp, l.sse), (9, 0, 8));
    }
}

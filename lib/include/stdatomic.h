/* <stdatomic.h> (C11 7.17) for frcc, over the GNU __atomic builtins
   (docs/COMPAT_AUDIT.md G9). Atomic objects of 1, 2, 4 and 8 bytes
   (integers, pointers, float, double) are lock-free; _Atomic structs and
   16-byte objects are not supported (E0900). As with gcc's header, the
   generic atomic_fetch_add/sub on an atomic pointer add bytes (they are the
   __atomic builtins), while `p += n` on an _Atomic pointer is scaled. */
#ifndef _STDATOMIC_H
#define _STDATOMIC_H 1

#include <stddef.h>
#include <stdint.h>

typedef enum {
    memory_order_relaxed = __ATOMIC_RELAXED,
    memory_order_consume = __ATOMIC_CONSUME,
    memory_order_acquire = __ATOMIC_ACQUIRE,
    memory_order_release = __ATOMIC_RELEASE,
    memory_order_acq_rel = __ATOMIC_ACQ_REL,
    memory_order_seq_cst = __ATOMIC_SEQ_CST
} memory_order;

typedef _Atomic _Bool atomic_bool;
typedef _Atomic char atomic_char;
typedef _Atomic signed char atomic_schar;
typedef _Atomic unsigned char atomic_uchar;
typedef _Atomic short atomic_short;
typedef _Atomic unsigned short atomic_ushort;
typedef _Atomic int atomic_int;
typedef _Atomic unsigned int atomic_uint;
typedef _Atomic long atomic_long;
typedef _Atomic unsigned long atomic_ulong;
typedef _Atomic long long atomic_llong;
typedef _Atomic unsigned long long atomic_ullong;
typedef _Atomic uint_least16_t atomic_char16_t;
typedef _Atomic uint_least32_t atomic_char32_t;
typedef _Atomic int atomic_wchar_t;
typedef _Atomic int_least8_t atomic_int_least8_t;
typedef _Atomic uint_least8_t atomic_uint_least8_t;
typedef _Atomic int_least16_t atomic_int_least16_t;
typedef _Atomic uint_least16_t atomic_uint_least16_t;
typedef _Atomic int_least32_t atomic_int_least32_t;
typedef _Atomic uint_least32_t atomic_uint_least32_t;
typedef _Atomic int_least64_t atomic_int_least64_t;
typedef _Atomic uint_least64_t atomic_uint_least64_t;
typedef _Atomic int_fast8_t atomic_int_fast8_t;
typedef _Atomic uint_fast8_t atomic_uint_fast8_t;
typedef _Atomic int_fast16_t atomic_int_fast16_t;
typedef _Atomic uint_fast16_t atomic_uint_fast16_t;
typedef _Atomic int_fast32_t atomic_int_fast32_t;
typedef _Atomic uint_fast32_t atomic_uint_fast32_t;
typedef _Atomic int_fast64_t atomic_int_fast64_t;
typedef _Atomic uint_fast64_t atomic_uint_fast64_t;
typedef _Atomic intptr_t atomic_intptr_t;
typedef _Atomic uintptr_t atomic_uintptr_t;
typedef _Atomic size_t atomic_size_t;
typedef _Atomic ptrdiff_t atomic_ptrdiff_t;
typedef _Atomic intmax_t atomic_intmax_t;
typedef _Atomic uintmax_t atomic_uintmax_t;

#define ATOMIC_BOOL_LOCK_FREE __GCC_ATOMIC_BOOL_LOCK_FREE
#define ATOMIC_CHAR_LOCK_FREE __GCC_ATOMIC_CHAR_LOCK_FREE
#define ATOMIC_CHAR16_T_LOCK_FREE __GCC_ATOMIC_CHAR16_T_LOCK_FREE
#define ATOMIC_CHAR32_T_LOCK_FREE __GCC_ATOMIC_CHAR32_T_LOCK_FREE
#define ATOMIC_WCHAR_T_LOCK_FREE __GCC_ATOMIC_WCHAR_T_LOCK_FREE
#define ATOMIC_SHORT_LOCK_FREE __GCC_ATOMIC_SHORT_LOCK_FREE
#define ATOMIC_INT_LOCK_FREE __GCC_ATOMIC_INT_LOCK_FREE
#define ATOMIC_LONG_LOCK_FREE __GCC_ATOMIC_LONG_LOCK_FREE
#define ATOMIC_LLONG_LOCK_FREE __GCC_ATOMIC_LLONG_LOCK_FREE
#define ATOMIC_POINTER_LOCK_FREE __GCC_ATOMIC_POINTER_LOCK_FREE

#define ATOMIC_VAR_INIT(value) (value)
/* Initialization is not an atomic operation. */
#define atomic_init(obj, value) __atomic_store_n((obj), (value), __ATOMIC_RELAXED)
#define kill_dependency(y) (y)

#define atomic_thread_fence(order) __atomic_thread_fence(order)
#define atomic_signal_fence(order) __atomic_signal_fence(order)
#define atomic_is_lock_free(obj) __atomic_is_lock_free(sizeof(*(obj)), (obj))

/* Load, store, exchange and compare-exchange work on any atomic type of a
   lock-free size (float and double included) through the generic
   __atomic builtins; `(void)0, *p` gives the object's type without its
   qualifiers. */
#define atomic_store_explicit(obj, desired, order) \
    __extension__({ \
        __auto_type __frc_st_p = (obj); \
        __typeof__((void)0, *__frc_st_p) __frc_st_v = (desired); \
        __atomic_store(__frc_st_p, &__frc_st_v, (order)); \
    })
#define atomic_store(obj, desired) atomic_store_explicit(obj, desired, __ATOMIC_SEQ_CST)
#define atomic_load_explicit(obj, order) \
    __extension__({ \
        __auto_type __frc_ld_p = (obj); \
        __typeof__((void)0, *__frc_ld_p) __frc_ld_v; \
        __atomic_load(__frc_ld_p, &__frc_ld_v, (order)); \
        __frc_ld_v; \
    })
#define atomic_load(obj) atomic_load_explicit(obj, __ATOMIC_SEQ_CST)
#define atomic_exchange_explicit(obj, desired, order) \
    __extension__({ \
        __auto_type __frc_ex_p = (obj); \
        __typeof__((void)0, *__frc_ex_p) __frc_ex_v = (desired), __frc_ex_r; \
        __atomic_exchange(__frc_ex_p, &__frc_ex_v, &__frc_ex_r, (order)); \
        __frc_ex_r; \
    })
#define atomic_exchange(obj, desired) atomic_exchange_explicit(obj, desired, __ATOMIC_SEQ_CST)
#define __frc_compare_exchange(obj, expected, desired, weak, success, failure) \
    __extension__({ \
        __auto_type __frc_ce_p = (obj); \
        __typeof__((void)0, *__frc_ce_p) __frc_ce_v = (desired); \
        __atomic_compare_exchange(__frc_ce_p, (expected), &__frc_ce_v, (weak), (success), (failure)); \
    })
#define atomic_compare_exchange_strong_explicit(obj, expected, desired, success, failure) \
    __frc_compare_exchange(obj, expected, desired, 0, success, failure)
#define atomic_compare_exchange_strong(obj, expected, desired) \
    __frc_compare_exchange(obj, expected, desired, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST)
#define atomic_compare_exchange_weak_explicit(obj, expected, desired, success, failure) \
    __frc_compare_exchange(obj, expected, desired, 1, success, failure)
#define atomic_compare_exchange_weak(obj, expected, desired) \
    __frc_compare_exchange(obj, expected, desired, 1, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST)

/* Arithmetic: integers and pointers (bytes, not scaled, as with gcc). */#define atomic_fetch_add_explicit(obj, operand, order) __atomic_fetch_add((obj), (operand), (order))
#define atomic_fetch_add(obj, operand) __atomic_fetch_add((obj), (operand), __ATOMIC_SEQ_CST)
#define atomic_fetch_sub_explicit(obj, operand, order) __atomic_fetch_sub((obj), (operand), (order))
#define atomic_fetch_sub(obj, operand) __atomic_fetch_sub((obj), (operand), __ATOMIC_SEQ_CST)
#define atomic_fetch_or_explicit(obj, operand, order) __atomic_fetch_or((obj), (operand), (order))
#define atomic_fetch_or(obj, operand) __atomic_fetch_or((obj), (operand), __ATOMIC_SEQ_CST)
#define atomic_fetch_xor_explicit(obj, operand, order) __atomic_fetch_xor((obj), (operand), (order))
#define atomic_fetch_xor(obj, operand) __atomic_fetch_xor((obj), (operand), __ATOMIC_SEQ_CST)
#define atomic_fetch_and_explicit(obj, operand, order) __atomic_fetch_and((obj), (operand), (order))
#define atomic_fetch_and(obj, operand) __atomic_fetch_and((obj), (operand), __ATOMIC_SEQ_CST)

/* The lock-free flag: one byte, used only through the functions below. */
typedef struct {
    unsigned char __val;
} atomic_flag;
#define ATOMIC_FLAG_INIT {0}
#define atomic_flag_test_and_set_explicit(obj, order) __atomic_test_and_set(&(obj)->__val, (order))
#define atomic_flag_test_and_set(obj) __atomic_test_and_set(&(obj)->__val, __ATOMIC_SEQ_CST)
#define atomic_flag_clear_explicit(obj, order) __atomic_clear(&(obj)->__val, (order))
#define atomic_flag_clear(obj) __atomic_clear(&(obj)->__val, __ATOMIC_SEQ_CST)

#endif

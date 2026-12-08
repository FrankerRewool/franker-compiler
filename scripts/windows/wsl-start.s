	# A C runtime start-up for linking frcc's ELF objects with GNU ld alone
	# (no gcc, no crt1.o), used by wsl-run-corpus.ps1: calls
	# __libc_start_main(main, argc, argv, 0, 0, rtld_fini, stack_end).
	# `.cfi_undefined rip` ends the call chain for the unwinder, as in crt1.o.
	.text
	.globl	_start
	.type	_start, @function
_start:
	.cfi_startproc
	.cfi_undefined rip
	xorl	%ebp, %ebp
	movq	%rdx, %r9
	popq	%rsi
	movq	%rsp, %rdx
	andq	$-16, %rsp
	pushq	%rax
	pushq	%rsp
	xorl	%r8d, %r8d
	xorl	%ecx, %ecx
	movq	$main, %rdi
	call	*__libc_start_main@GOTPCREL(%rip)
	hlt
	.cfi_endproc
	.section	.note.GNU-stack,"",@progbits

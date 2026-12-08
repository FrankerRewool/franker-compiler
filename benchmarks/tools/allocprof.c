/*
 * Allocation counter and sampling allocation profiler, loaded with
 * LD_PRELOAD into an unmodified process (frcc forbids unsafe Rust, so it
 * cannot count its own allocations).
 *
 * Build: gcc -O2 -shared -fPIC -o allocprof.so allocprof.c -ldl
 *
 * Environment:
 *   ALLOCPROF_OUT     file to write the report to (default: stderr)
 *   ALLOCPROF_SAMPLE  record the call stack of every Nth allocation
 *                     (default 0: count only)
 *
 * Report: one line "calls=N bytes=B peak_live=P frees=F", then for every
 * sampled allocation "stack <size> <offset> <offset> ..." with the return
 * addresses as offsets into the main executable (for addr2line).
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <execinfo.h>
#include <link.h>
#include <malloc.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <fcntl.h>

static void *(*real_malloc)(size_t);
static void *(*real_calloc)(size_t, size_t);
static void *(*real_realloc)(void *, size_t);
static void (*real_free)(void *);
static int (*real_posix_memalign)(void **, size_t, size_t);
static void *(*real_aligned_alloc)(size_t, size_t);

static unsigned long long calls, bytes, frees;
static long long live, peak;
static unsigned long long sample_every;
static int out_fd = 2;
static uintptr_t exe_base, exe_end;
static __thread int in_hook;

/* dlsym may allocate before the real functions are known. */
static char bootstrap[65536];
static size_t bootstrap_used;

static void init(void) {
    static int done;
    if (done) return;
    done = 1;
    real_malloc = dlsym(RTLD_NEXT, "malloc");
    real_calloc = dlsym(RTLD_NEXT, "calloc");
    real_realloc = dlsym(RTLD_NEXT, "realloc");
    real_free = dlsym(RTLD_NEXT, "free");
    real_posix_memalign = dlsym(RTLD_NEXT, "posix_memalign");
    real_aligned_alloc = dlsym(RTLD_NEXT, "aligned_alloc");
}

static int find_exe(struct dl_phdr_info *info, size_t size, void *data) {
    (void)size; (void)data;
    if (info->dlpi_name && info->dlpi_name[0] == '\0') {
        exe_base = info->dlpi_addr;
        uintptr_t end = 0;
        for (int i = 0; i < info->dlpi_phnum; i++) {
            const ElfW(Phdr) *p = &info->dlpi_phdr[i];
            if (p->p_type == PT_LOAD && p->p_vaddr + p->p_memsz > end) end = p->p_vaddr + p->p_memsz;
        }
        exe_end = exe_base + end;
        return 1;
    }
    return 0;
}

__attribute__((constructor)) static void start(void) {
    init();
    const char *s = getenv("ALLOCPROF_SAMPLE");
    sample_every = s ? strtoull(s, NULL, 10) : 0;
    const char *o = getenv("ALLOCPROF_OUT");
    if (o && *o) {
        int fd = open(o, O_WRONLY | O_CREAT | O_TRUNC | O_APPEND, 0644);
        if (fd >= 0) out_fd = fd;
    }
    dl_iterate_phdr(find_exe, NULL);
}

static void record(void *p, size_t n) {
    if (!p) return;
    unsigned long long c = __atomic_add_fetch(&calls, 1, __ATOMIC_RELAXED);
    __atomic_add_fetch(&bytes, n, __ATOMIC_RELAXED);
    long long now = __atomic_add_fetch(&live, (long long)malloc_usable_size(p), __ATOMIC_RELAXED);
    long long pk = __atomic_load_n(&peak, __ATOMIC_RELAXED);
    while (now > pk && !__atomic_compare_exchange_n(&peak, &pk, now, 1, __ATOMIC_RELAXED, __ATOMIC_RELAXED)) {}
    if (sample_every && c % sample_every == 0 && !in_hook) {
        in_hook = 1;
        void *frames[48];
        int k = backtrace(frames, 48);
        char line[48 * 20 + 64];
        int len = snprintf(line, sizeof line, "stack %zu", n);
        for (int i = 2; i < k && len < (int)sizeof line - 20; i++) {
            uintptr_t a = (uintptr_t)frames[i];
            if (a >= exe_base && a < exe_end) len += snprintf(line + len, sizeof line - len, " %lx", (unsigned long)(a - exe_base - 1));
        }
        line[len++] = '\n';
        (void)!write(out_fd, line, len);
        in_hook = 0;
    }
}

static void forget(void *p) {
    if (!p) return;
    __atomic_add_fetch(&frees, 1, __ATOMIC_RELAXED);
    __atomic_sub_fetch(&live, (long long)malloc_usable_size(p), __ATOMIC_RELAXED);
}

static int from_bootstrap(void *p) {
    return (char *)p >= bootstrap && (char *)p < bootstrap + sizeof bootstrap;
}

void *malloc(size_t n) {
    if (!real_malloc) {
        init();
        if (!real_malloc) {
            void *p = bootstrap + bootstrap_used;
            bootstrap_used += (n + 15) & ~(size_t)15;
            return p;
        }
    }
    void *p = real_malloc(n);
    record(p, n);
    return p;
}

void *calloc(size_t a, size_t b) {
    if (!real_calloc) {
        /* dlsym's own calloc during init */
        void *p = bootstrap + bootstrap_used;
        bootstrap_used += (a * b + 15) & ~(size_t)15;
        return p;
    }
    void *p = real_calloc(a, b);
    record(p, a * b);
    return p;
}

void *realloc(void *old, size_t n) {
    if (!real_realloc) init();
    if (from_bootstrap(old)) {
        void *p = malloc(n);
        if (p && old) memcpy(p, old, n);
        return p;
    }
    forget(old);
    void *p = real_realloc(old, n);
    record(p, n);
    return p;
}

void free(void *p) {
    if (!p || from_bootstrap(p)) return;
    if (!real_free) init();
    forget(p);
    real_free(p);
}

int posix_memalign(void **out, size_t align, size_t n) {
    if (!real_posix_memalign) init();
    int r = real_posix_memalign(out, align, n);
    if (r == 0) record(*out, n);
    return r;
}

void *aligned_alloc(size_t align, size_t n) {
    if (!real_aligned_alloc) init();
    void *p = real_aligned_alloc(align, n);
    record(p, n);
    return p;
}

__attribute__((destructor)) static void report(void) {
    char line[160];
    int len = snprintf(line, sizeof line, "calls=%llu bytes=%llu peak_live=%lld frees=%llu\n", calls, bytes, peak, frees);
    (void)!write(out_fd, line, len);
}

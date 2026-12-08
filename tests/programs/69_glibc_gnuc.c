// glibc's headers on their GNU paths (docs/COMPAT_AUDIT.md G12, §34): frcc
// defines `__GNUC__` (4.2.1), so with `_GNU_SOURCE` glibc declares the
// socket functions with its transparent `__SOCKADDR_ARG` (a `struct
// sockaddr_un *` or `struct sockaddr_in *` passed to `bind`, `connect`,
// `accept`, `getsockname`, `getpeername` without a cast), `strtoimax`,
// `strtoumax` and `wcstol` reach glibc's C23 `__isoc23_*` functions (`0b`
// prefixes) through asm labels (`__REDIRECT`), and `register_t` has gcc's
// 8 bytes (`mode(__word__)`). gcc's `__FUNCTION__` and
// `__PRETTY_FUNCTION__`; a failing `assert` (frcc's own `<assert.h>`)
// names the function. The values of the byte-order, `fd_set` and
// device-number macros, as glibc defines them for gcc 4.2. `<stdio.h>`,
// `<stdlib.h>`, `<string.h>` and `<assert.h>` are frcc's own
// (lib/include), not glibc's. Expected output: gcc.
// GCC: -std=gnu11
// OUT: sock 1 1 1 1 2 ping pong
// OUT: inet 1 16 1 0.0.0.0 1 10.1.2.3
// OUT: assert 1 6 1 1
// OUT: names names names names 6 1 [top level] []
// OUT: redirect 3 5 5 -255 1
// OUT: swap 0x3412 0x78563412 0x807060504030201 0x1000000 0x2301
// OUT: fdset 0 1 1 128 dev 8 1 2049 register_t 8
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <assert.h>
#include <byteswap.h>
#include <endian.h>
#include <inttypes.h>
#include <netinet/in.h>
#include <signal.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/sysmacros.h>
#include <sys/types.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <unistd.h>
#include <wchar.h>

// AF_UNIX in the abstract namespace: no file, no network interface.
static void unix_sockets(void) {
    struct sockaddr_un a;
    memset(&a, 0, sizeof a);
    a.sun_family = AF_UNIX;
    int n = snprintf(a.sun_path + 1, sizeof a.sun_path - 1, "frcc-g12-%ld", (long)getpid());
    socklen_t alen = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + 1 + n);
    int srv = socket(AF_UNIX, SOCK_STREAM, 0);
    int cli = socket(AF_UNIX, SOCK_STREAM, 0);
    if (srv < 0 || cli < 0 || bind(srv, &a, alen) != 0 || listen(srv, 1) != 0 || connect(cli, &a, alen) != 0) {
        perror("unix socket");
        exit(1);
    }
    struct sockaddr_un peer, self, other;
    socklen_t plen = sizeof peer, slen = sizeof self, olen = sizeof other;
    int acc = accept(srv, &peer, &plen);
    int got_self = getsockname(srv, &self, &slen);
    int got_other = getpeername(cli, &other, &olen);
    char buf[8] = { 0 };
    if (acc < 0 || write(cli, "ping", 4) != 4 || read(acc, buf, 4) != 4 || write(acc, "pong", 4) != 4 || read(cli, buf + 4, 4) != 4) {
        perror("unix io");
        exit(1);
    }
    printf("sock %d %d %d %d %d %.4s %.4s\n", got_self == 0 && self.sun_family == AF_UNIX, slen == alen,
           memcmp(self.sun_path, a.sun_path, alen - offsetof(struct sockaddr_un, sun_path)) == 0,
           got_other == 0 && olen == alen && memcmp(&other, &a, alen) == 0, (int)plen, buf, buf + 4);
    close(acc);
    close(cli);
    close(srv);
}

// An AF_INET socket bound to the wildcard address: also no interface.
static void inet_socket(void) {
    struct sockaddr_in sin;
    memset(&sin, 0, sizeof sin);
    sin.sin_family = AF_INET;
    sin.sin_addr.s_addr = htonl(INADDR_ANY);
    int fd = socket(AF_INET, SOCK_DGRAM, 0);
    if (fd < 0 || bind(fd, &sin, sizeof sin) != 0) {
        perror("inet socket");
        exit(1);
    }
    struct sockaddr_in got;
    socklen_t len = sizeof got;
    int r = getsockname(fd, &got, &len);
    char text[INET_ADDRSTRLEN], back[INET_ADDRSTRLEN];
    const char *bound = inet_ntop(AF_INET, &got.sin_addr, text, sizeof text);
    int parsed = inet_pton(AF_INET, "10.1.2.3", &got.sin_addr);
    printf("inet %d %d %d %s %d %s\n", r == 0 && got.sin_family == AF_INET, (int)len, ntohs(got.sin_port) != 0, bound, parsed,
           inet_ntop(AF_INET, &got.sin_addr, back, sizeof back));
    close(fd);
}

static int failing(int v) {
    assert(v == 2);
    return v;
}

// A failing `assert` in a child: SIGABRT, and glibc's message names the
// function (`__PRETTY_FUNCTION__`) and the expression.
static void asserts(int argc) {
    assert(argc > 0);
    int p[2];
    if (pipe(p) != 0) {
        perror("pipe");
        exit(1);
    }
    fflush(stdout);
    pid_t pid = fork();
    if (pid == 0) {
        dup2(p[1], 2);
        close(p[0]);
        signal(SIGABRT, SIG_DFL);
        failing(argc + 5);
        _exit(0);
    }
    close(p[1]);
    char msg[512] = { 0 };
    size_t have = 0;
    ssize_t k;
    while (have < sizeof msg - 1 && (k = read(p[0], msg + have, sizeof msg - 1 - have)) > 0)
        have += (size_t)k;
    close(p[0]);
    int status = 0;
    waitpid(pid, &status, 0);
    printf("assert %d %d %d %d\n", argc > 0, WIFSIGNALED(status) ? WTERMSIG(status) : -1,
           strstr(msg, ": failing: Assertion `v == 2' failed.") != NULL, strcmp(__PRETTY_FUNCTION__, "asserts") == 0);
}

static const char *top_pretty = __PRETTY_FUNCTION__, *top_plain = __FUNCTION__;

static void names(void) {
    const char (*p)[6] = &__PRETTY_FUNCTION__;
    printf("names %s %s %s %zu %d [%s] [%s]\n", __func__, __FUNCTION__, *p, sizeof __PRETTY_FUNCTION__,
           __builtin_types_compatible_p(__typeof__(__FUNCTION__), const char[6]), top_pretty, top_plain);
}

static void redirect(void) {
    wchar_t w[] = { '0', 'b', '1', '0', '1', 0 };
    wchar_t *end = 0;
    intmax_t i = strtoimax("0b11", NULL, 0);
    uintmax_t u = strtoumax("0B101", NULL, 0);
    long l = wcstol(w, &end, 0);
    printf("redirect %jd %ju %ld %jd %d\n", i, u, l, strtoimax("-0xff", NULL, 16), *end == 0);
}

static void bits(void) {
    printf("swap %#x %#x %#llx %#x %#x\n", bswap_16(0x1234), bswap_32(0x12345678), (unsigned long long)bswap_64(0x0102030405060708ULL),
           htobe32(1), le16toh(0x2301));
    fd_set s;
    FD_ZERO(&s);
    FD_SET(3, &s);
    FD_SET(FD_SETSIZE - 1, &s);
    FD_SET(64, &s);
    FD_CLR(3, &s);
    dev_t dev = makedev(8, 1);
    register_t reg = -1;
    printf("fdset %d %d %d %zu dev %u %u %lu register_t %zu\n", FD_ISSET(3, &s) != 0, FD_ISSET(FD_SETSIZE - 1, &s) != 0,
           FD_ISSET(64, &s) != 0, sizeof s, major(dev), minor(dev), (unsigned long)dev, sizeof reg + (reg + 1));
}

int main(int argc, char **argv) {
    (void)argv;
    unix_sockets();
    inet_socket();
    asserts(argc);
    names();
    redirect();
    bits();
    return 0;
}

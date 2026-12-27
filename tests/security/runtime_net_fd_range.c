#include "quill_rt.h"
#include <stdio.h>
#include <string.h>

/* Cycle 9: POSIX socket APIs take int64_t descriptors but the OS descriptor
   is int. Values above INT_MAX used to truncate (e.g. (1<<32)|fd aliases fd),
   allowing send/shutdown/close on an unrelated descriptor. */
#if defined(_WIN32)
int main(void) {
    printf("net fd range skipped on Windows\n");
    return 0;
}
#else
#include <fcntl.h>
#include <sys/socket.h>
#include <unistd.h>

static int failures = 0;
#define CHECK(cond, msg) do { \
    if (!(cond)) { fprintf(stderr, "FAIL: %s\n", msg); failures++; } \
} while (0)

int main(void) {
    int sv[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) != 0) {
        perror("socketpair");
        return 1;
    }
    int64_t real = (int64_t)sv[0];
    int64_t alias = real + (1LL << 32);
    QStr msg = q_str_new("trunc", 5);

    CHECK(fcntl(sv[0], F_GETFD) >= 0, "real fd open before");
    CHECK(q_net_send(alias, msg) == -1, "q_net_send rejects high alias");
    CHECK(q_net_send(1LL << 32, msg) == -1, "q_net_send rejects alias of fd 0");
    char drain[8];
    ssize_t got = recv(sv[1], drain, sizeof drain, MSG_DONTWAIT);
    CHECK(got < 0, "no bytes reached peer through alias");

    /* Make recv return EOF instead of blocking if the alias were truncated. */
    shutdown(sv[1], SHUT_WR);
    QStr err = NULL;
    QStr r = q_net_try_recv(alias, 16, &err);
    CHECK(r->len == 0 && err != NULL && strcmp(err->data, "invalid argument") == 0,
          "q_net_try_recv rejects high alias");
    q_str_release(r);
    q_str_release(err);

    CHECK(q_net_accept(alias) == -1, "q_net_accept rejects high alias");
    CHECK(!q_net_set_timeout(alias, 100), "q_net_set_timeout rejects high alias");
    CHECK(!q_net_shutdown(alias, 1), "q_net_shutdown rejects high alias");
    q_net_close(alias);
    CHECK(fcntl(sv[0], F_GETFD) >= 0, "real fd survives q_net_close(alias)");

    CHECK(q_net_send(real, msg) == 5, "real fd send still works");
    got = recv(sv[1], drain, sizeof drain, 0);
    CHECK(got == 5 && memcmp(drain, "trunc", 5) == 0, "peer receives real fd data");

    q_str_release(msg);
    close(sv[0]);
    close(sv[1]);
    if (failures != 0) {
        fprintf(stderr, "%d net fd failure(s)\n", failures);
        return 1;
    }
    printf("net fd range ok\n");
    return 0;
}
#endif

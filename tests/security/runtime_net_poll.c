#define _POSIX_C_SOURCE 200809L
#include "quill_rt.h"
#include <stdio.h>
#include <string.h>

/* Runtime tests for the nonblocking net primitives:
   set_nonblocking, try_send, poll_read and poll_write. */
#if defined(_WIN32)
int main(void) {
    printf("net poll skipped on Windows (covered on POSIX)\n");
    return 0;
}
#else
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static int failures = 0;
#define CHECK(cond, msg) do { \
    if (!(cond)) { fprintf(stderr, "FAIL: %s\n", msg); failures++; } \
} while (0)

static int64_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000 + (int64_t)(ts.tv_nsec / 1000000);
}

static QArr *make_fds(const int64_t *fds, size_t n) {
    QArr *a = q_arr_new((int64_t)sizeof(int64_t), QK_PLAIN);
    for (size_t i = 0; i < n; i++) q_arr_push_raw(a, &fds[i]);
    return a;
}

static bool arr_eq(QArr *a, const int64_t *want, size_t n) {
    if (!a || a->len != (int64_t)n || a->kind != QK_PLAIN ||
        a->esz != (int64_t)sizeof(int64_t)) {
        return false;
    }
    if (n == 0) return true;
    const int64_t *got = (const int64_t *)a->data;
    for (size_t i = 0; i < n; i++) {
        if (got[i] != want[i]) return false;
    }
    return true;
}

static void drain_all(int64_t fd) {
    for (;;) {
        QStr err = NULL;
        QStr v = q_net_try_recv(fd, 65536, &err);
        if (err) {
            q_str_release(err);
            q_str_release(v);
            return;
        }
        if (!v || v->len == 0) {
            q_str_release(v);
            return;
        }
        q_str_release(v);
    }
}

int main(void) {
    /* ---- invalid set_nonblocking arguments ---------------------------- */
    CHECK(!q_net_set_nonblocking(-1, true), "set_nonblocking(-1, true) is false");
    CHECK(!q_net_set_nonblocking(-2, false), "set_nonblocking(-2, false) is false");
    CHECK(!q_net_set_nonblocking(1 + (1LL << 32), true),
          "set_nonblocking rejects high POSIX alias");

    /* ---- invalid / empty / malformed poll input ----------------------- */
    QArr *empty = q_arr_new((int64_t)sizeof(int64_t), QK_PLAIN);
    int64_t t0 = now_ms();
    QArr *r = q_net_poll_read(empty, 5000);
    CHECK(arr_eq(r, NULL, 0), "poll_read(empty, 5000) is empty");
    CHECK(now_ms() - t0 < 1500, "poll_read(empty) does not block");
    q_arr_release(r);

    t0 = now_ms();
    r = q_net_poll_write(empty, 5000);
    CHECK(arr_eq(r, NULL, 0), "poll_write(empty, 5000) is empty");
    CHECK(now_ms() - t0 < 1500, "poll_write(empty) does not block");
    q_arr_release(r);

    t0 = now_ms();
    r = q_net_poll_read(NULL, 5000);
    CHECK(arr_eq(r, NULL, 0), "poll_read(NULL) is empty");
    CHECK(now_ms() - t0 < 1500, "poll_read(NULL) does not block");
    q_arr_release(r);
    r = q_net_poll_write(NULL, 5000);
    CHECK(arr_eq(r, NULL, 0), "poll_write(NULL) is empty");
    q_arr_release(r);

    int64_t bad_fds[3] = { -1, -2, 1 + (1LL << 32) };
    QArr *bad = make_fds(bad_fds, 3);
    t0 = now_ms();
    r = q_net_poll_read(bad, 5000);
    CHECK(arr_eq(r, NULL, 0), "poll_read(all invalid) is empty");
    CHECK(now_ms() - t0 < 1500, "poll_read(all invalid) does not block");
    q_arr_release(r);
    t0 = now_ms();
    r = q_net_poll_write(bad, 5000);
    CHECK(arr_eq(r, NULL, 0), "poll_write(all invalid) is empty");
    CHECK(now_ms() - t0 < 1500, "poll_write(all invalid) does not block");
    q_arr_release(r);

    QArr *midsized = q_arr_new((int64_t)sizeof(int32_t), QK_PLAIN);
    int32_t small = 7;
    q_arr_push_raw(midsized, &small);
    r = q_net_poll_read(midsized, 0);
    CHECK(arr_eq(r, NULL, 0), "poll_read(mis-sized esz) is empty");
    q_arr_release(r);
    r = q_net_poll_write(midsized, 0);
    CHECK(arr_eq(r, NULL, 0), "poll_write(mis-sized esz) is empty");
    q_arr_release(r);
    q_arr_release(midsized);

    QArr *wrongkind = q_arr_new((int64_t)sizeof(int64_t), QK_PLAIN);
    wrongkind->kind = QK_STR;
    r = q_net_poll_read(wrongkind, 0);
    CHECK(arr_eq(r, NULL, 0), "poll_read(wrong kind) is empty");
    q_arr_release(r);
    wrongkind->kind = QK_PLAIN;
    wrongkind->len = -1;
    r = q_net_poll_read(wrongkind, 0);
    CHECK(arr_eq(r, NULL, 0), "poll_read(negative len) is empty");
    q_arr_release(r);
    wrongkind->len = 0;
    q_arr_release(wrongkind);
    q_arr_release(bad);
    q_arr_release(empty);

    /* ---- loopback listener on an ephemeral port ----------------------- */
    int listener = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(listener >= 0, "listener socket created");
    if (listener < 0) return 1;
    int one = 1;
    setsockopt(listener, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof addr);
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = 0;
    CHECK(bind(listener, (struct sockaddr *)&addr, sizeof addr) == 0,
          "bind ephemeral loopback port");
    CHECK(listen(listener, 8) == 0, "listen");
    socklen_t alen = sizeof addr;
    CHECK(getsockname(listener, (struct sockaddr *)&addr, &alen) == 0,
          "getsockname listener");
    CHECK(ntohs(addr.sin_port) != 0, "ephemeral port assigned");

    int64_t listener64 = (int64_t)listener;
    CHECK(q_net_set_nonblocking(listener64, true), "listener nonblocking on");
    int fl = fcntl(listener, F_GETFL, 0);
    CHECK(fl >= 0 && (fl & O_NONBLOCK) != 0, "O_NONBLOCK set on listener");
    errno = 0;
    CHECK(q_net_accept(listener64) == -1 &&
              (errno == EAGAIN || errno == EWOULDBLOCK),
          "nonblocking accept returns -1/EAGAIN when empty");
    CHECK(q_net_set_nonblocking(listener64, false), "listener nonblocking off");
    fl = fcntl(listener, F_GETFL, 0);
    CHECK(fl >= 0 && (fl & O_NONBLOCK) == 0, "O_NONBLOCK cleared on listener");
    CHECK(q_net_set_nonblocking(listener64, true), "listener nonblocking on again");
    errno = 0;
    CHECK(q_net_accept(listener64) == -1 &&
              (errno == EAGAIN || errno == EWOULDBLOCK),
          "nonblocking accept still -1/EAGAIN");

    int client = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(client >= 0, "client socket created");
    CHECK(connect(client, (struct sockaddr *)&addr, sizeof addr) == 0,
          "loopback connect");
    int64_t client64 = (int64_t)client;
    CHECK(q_net_set_nonblocking(client64, true), "client nonblocking on");

    /* Listener becomes readable as soon as the connection is queued. */
    QArr *larr = make_fds(&listener64, 1);
    r = q_net_poll_read(larr, 0);
    int64_t want_listener = listener64;
    CHECK(arr_eq(r, &want_listener, 1), "listener poll_read ready");
    q_arr_release(r);
    q_arr_release(larr);

    int64_t server64 = q_net_accept(listener64);
    CHECK(server64 >= 0, "accept after poll");
    int64_t s = server64;
    if (s < 0) return 1;
    CHECK(q_net_set_nonblocking(s, true), "server nonblocking on");

    /* Idle socket: try_recv timeout, poll read/write behavior. */
    QStr err = NULL;
    QStr v = q_net_try_recv(s, 64, &err);
    CHECK(v && v->len == 0, "try_recv idle returns empty");
    CHECK(err != NULL && strcmp(err->data, "timeout") == 0,
          "try_recv idle reports timeout");
    q_str_release(v);
    if (err) q_str_release(err);

    int64_t sarr_in[1] = { s };
    QArr *sarr = make_fds(sarr_in, 1);
    r = q_net_poll_read(sarr, 0);
    CHECK(arr_eq(r, NULL, 0), "poll_read idle socket timeout 0 empty");
    q_arr_release(r);

    t0 = now_ms();
    r = q_net_poll_read(sarr, 60);
    CHECK(arr_eq(r, NULL, 0), "poll_read idle socket 60ms timeout empty");
    CHECK(now_ms() - t0 >= 30, "poll_read waited for timeout");
    q_arr_release(r);

    /* Idle connected sockets are writable. */
    int64_t carr_in[1] = { client64 };
    QArr *carr = make_fds(carr_in, 1);
    int64_t both[2] = { s, client64 };
    QArr *botharr = make_fds(both, 2);
    r = q_net_poll_write(botharr, 0);
    CHECK(arr_eq(r, both, 2), "poll_write ready on idle connected sockets");
    q_arr_release(r);
    int64_t wdup[3] = { client64, s, client64 };
    QArr *wduparr = make_fds(wdup, 3);
    r = q_net_poll_write(wduparr, 0);
    CHECK(arr_eq(r, wdup, 3), "poll_write preserves order and duplicates");
    q_arr_release(r);
    q_arr_release(wduparr);
    int64_t wmixed[4] = { -1, s, 1 + (1LL << 32), client64 };
    QArr *wmixedarr = make_fds(wmixed, 4);
    int64_t wmixed_want[2] = { s, client64 };
    r = q_net_poll_write(wmixedarr, 0);
    CHECK(arr_eq(r, wmixed_want, 2), "poll_write skips invalid fds");
    q_arr_release(r);
    q_arr_release(wmixedarr);

    /* ---- try_send / try_recv normal, empty, embedded NUL -------------- */
    QStr msg = q_str_new("hello", 5);
    QStr serr = NULL;
    int64_t sent = q_net_try_send(client64, msg, &serr);
    CHECK(sent == 5, "try_send sends all 5 bytes");
    CHECK(serr == NULL, "try_send success leaves err NULL");
    q_str_release(msg);

    r = q_net_poll_read(sarr, 100);
    CHECK(arr_eq(r, sarr_in, 1), "server poll_read ready after client send");
    q_arr_release(r);

    err = NULL;
    v = q_net_try_recv(s, 64, &err);
    CHECK(v && v->len == 5 && memcmp(v->data, "hello", 5) == 0,
          "try_recv gets sent bytes");
    CHECK(err == NULL, "try_recv data leaves err NULL");
    q_str_release(v);

    err = NULL;
    v = q_net_try_recv(s, 64, &err);
    CHECK(v && v->len == 0 && err != NULL && strcmp(err->data, "timeout") == 0,
          "try_recv drains to timeout");
    q_str_release(v);
    q_str_release(err);

    /* Empty payload on a valid descriptor is Ok(0), not an error. */
    QStr empty_str = q_str_new("", 0);
    serr = NULL;
    sent = q_net_try_send(client64, empty_str, &serr);
    CHECK(sent == 0 && serr == NULL, "try_send empty string returns Ok(0)");
    q_str_release(empty_str);

    /* Payload with embedded NULs is length-delimited. */
    const char nul_payload[6] = { 'a', '\0', 'b', '\0', 'c', '\0' };
    QStr nulstr = q_str_new(nul_payload, 6);
    serr = NULL;
    sent = q_net_try_send(client64, nulstr, &serr);
    CHECK(sent == 6 && serr == NULL, "try_send embedded NUL payload");
    q_str_release(nulstr);
    r = q_net_poll_read(sarr, 100);
    CHECK(arr_eq(r, sarr_in, 1), "embedded NUL data makes server readable");
    q_arr_release(r);
    err = NULL;
    v = q_net_try_recv(s, 32, &err);
    CHECK(v && v->len == 6 && memcmp(v->data, nul_payload, 6) == 0 &&
              err == NULL,
          "try_recv preserves embedded NULs");
    q_str_release(v);

    /* Invalid try_send arguments. */
    QStr small_msg = q_str_new("x", 1);
    serr = NULL;
    sent = q_net_try_send(-1, small_msg, &serr);
    CHECK(sent == 0 && serr != NULL &&
              strcmp(serr->data, "invalid argument") == 0,
          "try_send(-1) reports invalid argument");
    if (serr) q_str_release(serr);
    serr = NULL;
    sent = q_net_try_send(-1, q_empty_str, &serr);
    CHECK(sent == 0 && serr != NULL &&
              strcmp(serr->data, "invalid argument") == 0,
          "try_send(-1, empty) still reports invalid argument");
    if (serr) q_str_release(serr);
    serr = NULL;
    sent = q_net_try_send(s + (1LL << 32), small_msg, &serr);
    CHECK(sent == 0 && serr != NULL &&
              strcmp(serr->data, "invalid argument") == 0,
          "try_send rejects high POSIX alias");
    if (serr) q_str_release(serr);
    serr = NULL;
    sent = q_net_try_send(s, NULL, &serr);
    CHECK(sent == 0 && serr != NULL &&
              strcmp(serr->data, "invalid argument") == 0,
          "try_send(NULL data) reports invalid argument");
    if (serr) q_str_release(serr);

    /* ---- poll_read order, duplicates, negative timeout, POLLNVAL ----- */
    QStr xy = q_str_new("xy", 2);
    serr = NULL;
    sent = q_net_try_send(client64, xy, &serr);
    CHECK(sent == 2 && serr == NULL, "send xy for duplicate test");
    q_str_release(xy);

    int64_t dup_in[4] = { client64, s, client64, s };
    QArr *duparr = make_fds(dup_in, 4);
    r = q_net_poll_read(duparr, -1);
    int64_t dup_want[2] = { s, s };
    CHECK(arr_eq(r, dup_want, 2), "poll_read preserves order/duplicates with -1 timeout");
    q_arr_release(r);
    q_arr_release(duparr);
    drain_all(s);

    /* A closed descriptor produces POLLNVAL and must be skipped. */
    int tmp[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, tmp) == 0, "socketpair for closed fd");
    close(tmp[0]);
    QStr z = q_str_new("z", 1);
    serr = NULL;
    sent = q_net_try_send(client64, z, &serr);
    CHECK(sent == 1 && serr == NULL, "send z for POLLNVAL test");
    q_str_release(z);
    int64_t closed_mix[2] = { (int64_t)tmp[0], s };
    QArr *closedarr = make_fds(closed_mix, 2);
    r = q_net_poll_read(closedarr, 0);
    CHECK(arr_eq(r, sarr_in, 1), "poll_read skips POLLNVAL descriptor");
    q_arr_release(r);
    q_arr_release(closedarr);
    drain_all(s);
    close(tmp[1]);

    /* ---- orderly shutdown: HUP/read readiness and EOF ----------------- */
    CHECK(q_net_shutdown(client64, 1), "shutdown client write side");
    r = q_net_poll_read(sarr, 100);
    CHECK(arr_eq(r, sarr_in, 1), "poll_read reports peer HUP/EOF ready");
    q_arr_release(r);
    err = NULL;
    v = q_net_try_recv(s, 64, &err);
    CHECK(v && v->len == 0 && err == NULL, "try_recv EOF returns empty Ok");
    q_str_release(v);

    /* ---- many descriptors (150 read ends) ----------------------------- */
    enum { MANY = 150 };
    int pairs[MANY][2];
    int pair_ok = 1;
    for (int i = 0; i < MANY; i++) {
        if (socketpair(AF_UNIX, SOCK_STREAM, 0, pairs[i]) != 0) {
            pair_ok = 0;
            pairs[i][0] = pairs[i][1] = -1;
        }
    }
    CHECK(pair_ok, "created 150 socketpairs");
    if (pair_ok) {
        QArr *many = q_arr_new((int64_t)sizeof(int64_t), QK_PLAIN);
        for (int i = 0; i < MANY; i++) {
            int64_t fd = (int64_t)pairs[i][0];
            q_arr_push_raw(many, &fd);
        }
        int64_t expected[15];
        int expected_n = 0;
        for (int i = 0; i < MANY; i += 10) {
            char byte = (char)i;
            ssize_t sn = send(pairs[i][1], &byte, 1, 0);
            CHECK(sn == 1, "prime many-fd peer");
            expected[expected_n++] = (int64_t)pairs[i][0];
        }
        r = q_net_poll_read(many, 0);
        CHECK(r && r->len == expected_n, "poll_read many fds count");
        if (r && r->len == expected_n) {
            const int64_t *got = (const int64_t *)r->data;
            bool same = true;
            for (int i = 0; i < expected_n; i++) {
                if (got[i] != expected[i]) same = false;
            }
            CHECK(same, "poll_read many fds preserves order");
        }
        q_arr_release(r);
        q_arr_release(many);
    }
    for (int i = 0; i < MANY; i++) {
        if (pairs[i][0] >= 0) close(pairs[i][0]);
        if (pairs[i][1] >= 0) close(pairs[i][1]);
    }

    /* ---- partial send / full send buffer / poll_write ----------------- */
    int sndbuf = 4096, rcvbuf = 4096;
    setsockopt((int)s, SOL_SOCKET, SO_SNDBUF, &sndbuf, sizeof sndbuf);
    setsockopt((int)client64, SOL_SOCKET, SO_RCVBUF, &rcvbuf, sizeof rcvbuf);
    (void)sndbuf;
    (void)rcvbuf;

    enum { CHUNK = 65536 };
    char *big = (char *)malloc(CHUNK);
    CHECK(big != NULL, "allocated send chunk");
    if (big) {
        memset(big, 'A', CHUNK);
        QStr bigstr = q_str_new(big, CHUNK);
        free(big);
        int64_t total = 0;
        bool saw_partial = false;
        bool saw_timeout = false;
        for (int i = 0; i < 10000; i++) {
            QStr e = NULL;
            int64_t n = q_net_try_send(s, bigstr, &e);
            if (n > 0) {
                if (n < CHUNK) saw_partial = true;
                total += n;
                if (e) {
                    CHECK(false, "try_send returned bytes with error set");
                    q_str_release(e);
                }
                continue;
            }
            CHECK(n == 0, "try_send failed returns 0");
            CHECK(e != NULL && strcmp(e->data, "timeout") == 0,
                  "full send buffer reports timeout");
            if (e) q_str_release(e);
            saw_timeout = true;
            break;
        }
        q_str_release(bigstr);
        CHECK(total > 0, "try_send buffered some bytes");
        CHECK(saw_partial, "partial try_send observed");
        CHECK(saw_timeout, "send buffer filled and reported timeout");

        /* The full sender is not writable; the peer is readable. */
        r = q_net_poll_write(sarr, 0);
        CHECK(arr_eq(r, NULL, 0), "poll_write not ready on full buffer");
        q_arr_release(r);
        r = q_net_poll_read(carr, 0);
        CHECK(arr_eq(r, carr_in, 1), "peer readable while buffer full");
        q_arr_release(r);

        /* Drain the peer and verify all bytes accepted by try_send arrive. */
        int64_t drained = 0;
        for (int iter = 0; iter < 100 && drained < total; iter++) {
            r = q_net_poll_read(carr, 100);
            bool ready = arr_eq(r, carr_in, 1);
            q_arr_release(r);
            if (!ready) continue;
            for (;;) {
                QStr e = NULL;
                QStr chunk = q_net_try_recv(client64, CHUNK, &e);
                if (e) {
                    q_str_release(e);
                    q_str_release(chunk);
                    break;
                }
                if (!chunk || chunk->len == 0) {
                    q_str_release(chunk);
                    break;
                }
                drained += chunk->len;
                q_str_release(chunk);
                if (drained >= total) break;
            }
        }
        CHECK(drained == total, "all partially-sent bytes drained by peer");

        /* Space freed: sender becomes writable again. */
        r = q_net_poll_write(sarr, 500);
        CHECK(arr_eq(r, sarr_in, 1), "poll_write ready after draining");
        q_arr_release(r);
    }

    /* ---- peer close: try_send eventually reports an error, not timeout */
    q_net_close(client64);
    QStr tail = q_str_new("tail", 4);
    bool closed_err = false;
    for (int i = 0; i < 100; i++) {
        serr = NULL;
        sent = q_net_try_send(s, tail, &serr);
        if (serr) {
            if (sent == 0 && strncmp(serr->data, "send failed", 11) == 0) {
                closed_err = true;
            }
            q_str_release(serr);
            break;
        }
    }
    CHECK(closed_err, "try_send to closed peer reports send failed");
    q_str_release(tail);
    q_str_release(small_msg);

    q_arr_release(sarr);
    q_arr_release(carr);
    q_arr_release(botharr);
    q_net_close(s);
    q_net_close(listener64);

    if (failures != 0) {
        fprintf(stderr, "%d net poll failure(s)\n", failures);
        return 1;
    }
    printf("net poll ok\n");
    return 0;
}
#endif

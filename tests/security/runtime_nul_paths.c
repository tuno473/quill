/* Embedded-NUL path and host rejection across the runtime C APIs.
   QStr is length-prefixed and may hold binary data, but any API that hands a
   path/name/host to C must reject embedded NULs instead of silently operating
   on the truncated prefix. Also checks that "" keeps its existing semantics. */
#define _POSIX_C_SOURCE 200809L
#include "quill_rt.h"
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <unistd.h>

static int failures = 0;

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL line %d: %s\n", __LINE__, (msg)); \
        failures++; \
    } \
} while (0)

static QStr qstr_nul(const char *prefix, const char *suffix) {
    size_t plen = strlen(prefix), slen = strlen(suffix);
    char *buf = (char *)malloc(plen + 1 + slen);
    if (!buf) abort();
    memcpy(buf, prefix, plen);
    buf[plen] = '\0';
    memcpy(buf + plen + 1, suffix, slen);
    QStr s = q_str_new(buf, (int64_t)(plen + 1 + slen));
    free(buf);
    return s;
}

static bool raw_write_str(const char *path, const char *s, mode_t mode) {
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, mode);
    if (fd < 0) return false;
    size_t n = strlen(s), off = 0;
    while (off < n) {
        ssize_t w = write(fd, s + off, n - off);
        if (w < 0) {
            if (errno == EINTR) continue;
            close(fd);
            return false;
        }
        off += (size_t)w;
    }
    return close(fd) == 0;
}

static bool raw_equals_str(const char *path, const char *want) {
    FILE *f = fopen(path, "rb");
    if (!f) return false;
    char buf[256];
    size_t wlen = strlen(want), off = 0;
    bool ok = true;
    while (ok) {
        size_t got = fread(buf, 1, sizeof buf, f);
        if (got == 0) break;
        if (off + got > wlen || memcmp(buf, want + off, got) != 0) ok = false;
        off += got;
    }
    if (ferror(f)) ok = false;
    if (off != wlen) ok = false;
    char extra;
    if (ok && fread(&extra, 1, 1, f) != 0) ok = false;
    fclose(f);
    return ok;
}

static int make_listener(int *port_out) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return -1;
    int yes = 1;
    (void)setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof yes);
    struct sockaddr_in a;
    memset(&a, 0, sizeof a);
    a.sin_family = AF_INET;
    a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    a.sin_port = 0;
    if (bind(fd, (struct sockaddr *)&a, sizeof a) != 0 || listen(fd, 4) != 0) {
        close(fd);
        return -1;
    }
    socklen_t alen = sizeof a;
    if (getsockname(fd, (struct sockaddr *)&a, &alen) != 0) {
        close(fd);
        return -1;
    }
    *port_out = (int)ntohs(a.sin_port);
    return fd;
}

int main(void) {
    char dir[] = "/tmp/quill_nul_paths_XXXXXX";
    if (!mkdtemp(dir)) {
        fprintf(stderr, "FAIL: mkdtemp\n");
        return 1;
    }
    char victim[512], subdir[512], link[512], mkdir_path[512];
    char victim_suffix[512], mkdir_suffix[512];
    snprintf(victim, sizeof victim, "%s/victim.txt", dir);
    snprintf(subdir, sizeof subdir, "%s/subdir", dir);
    snprintf(link, sizeof link, "%s/link", dir);
    snprintf(mkdir_path, sizeof mkdir_path, "%s/mkdir_absent", dir);
    snprintf(victim_suffix, sizeof victim_suffix, "%s.ignored", victim);
    snprintf(mkdir_suffix, sizeof mkdir_suffix, "%s.ignored", mkdir_path);

    CHECK(raw_write_str(victim, "original-data", 0600), "create victim fixture");
    CHECK(mkdir(subdir, 0700) == 0, "create directory fixture");
    CHECK(symlink("victim.txt", link) == 0, "create symlink fixture");
    unlink(mkdir_path);
    unlink(victim_suffix);
    unlink(mkdir_suffix);

    QStr pv = qstr_nul(victim, ".ignored");
    QStr pd = qstr_nul(subdir, ".ignored");
    QStr pl = qstr_nul(link, ".ignored");
    QStr pm = qstr_nul(mkdir_path, ".ignored");
    QStr payload = q_str_new("overwritten", 11);

    /* Read APIs must not open the prefix file. */
    {
        bool ok = true;
        QStr got = q_read_file(pv, &ok);
        CHECK(!ok && got->len == 0, "q_read_file rejects embedded NUL");
        q_str_release(got);

        QStr err = NULL;
        QStr tr = q_try_read_file(pv, &err);
        CHECK(tr->len == 0 && err != NULL, "q_try_read_file rejects embedded NUL");
        q_str_release(tr);
        if (err) q_str_release(err);
    }

    /* Stat/predicate APIs must not see the prefix. */
    CHECK(!q_fs_exists(pv), "q_fs_exists rejects embedded NUL");
    CHECK(!q_fs_is_dir(pd), "q_fs_is_dir rejects embedded NUL");
    CHECK(!q_fs_is_symlink(pl), "q_fs_is_symlink rejects embedded NUL");

    /* Mutating APIs must not touch the prefix or create either suffix path. */
    CHECK(!q_write_file(pv, payload), "q_write_file rejects embedded NUL");
    CHECK(!q_fs_append(pv, payload), "q_fs_append rejects embedded NUL");
    CHECK(!q_write_file_atomic(pv, payload), "q_write_file_atomic rejects embedded NUL");
    CHECK(!q_fs_remove(pv), "q_fs_remove rejects embedded NUL");
    CHECK(!q_fs_mkdir(pm), "q_fs_mkdir rejects embedded NUL");
    CHECK(raw_equals_str(victim, "original-data"), "victim content unchanged");
    CHECK(access(victim, F_OK) == 0, "victim still exists after remove probe");
    CHECK(access(victim_suffix, F_OK) != 0, "NUL suffix file was not created");
    CHECK(access(mkdir_path, F_OK) != 0, "NUL mkdir prefix was not created");
    CHECK(access(mkdir_suffix, F_OK) != 0, "NUL mkdir suffix was not created");
    {
        struct stat st;
        CHECK(lstat(link, &st) == 0 && S_ISLNK(st.st_mode), "symlink fixture untouched");
    }

    /* Directory listing of a NUL path is an empty array, never the prefix. */
    {
        QArr *a = q_fs_list_dir(pd);
        CHECK(a->len == 0, "q_fs_list_dir rejects embedded NUL");
        q_arr_release(a);
    }

    /* getenv must not read the prefix environment variable. */
    CHECK(setenv("QUILL_NUL_PATH_TEST", "value", 1) == 0, "setenv fixture");
    {
        QStr exact = q_str_new("QUILL_NUL_PATH_TEST", (int64_t)strlen("QUILL_NUL_PATH_TEST"));
        QStr v = q_getenv(exact);
        CHECK(v->len == 5 && memcmp(v->data, "value", 5) == 0, "exact getenv still works");
        q_str_release(v);
        QStr nulname = qstr_nul("QUILL_NUL_PATH_TEST", "_EXTRA");
        QStr nv = q_getenv(nulname);
        CHECK(nv->len == 0, "q_getenv rejects embedded NUL");
        q_str_release(nv);
        q_str_release(nulname);
        q_str_release(exact);
    }
    unsetenv("QUILL_NUL_PATH_TEST");

    /* TCP host with an embedded NUL must be rejected before getaddrinfo;
       the prefix is a live loopback listener so old truncation would connect. */
    {
        int port = 0;
        int lfd = make_listener(&port);
        CHECK(lfd >= 0, "create loopback listener");
        if (lfd >= 0) {
            QStr host_nul = qstr_nul("127.0.0.1", ".ignored");
            int64_t c1 = q_tcp_connect(host_nul, port);
            CHECK(c1 < 0, "q_tcp_connect rejects embedded NUL host");
            if (c1 >= 0) q_net_close(c1);
            int64_t c2 = q_tcp_connect_timeout(host_nul, port, 500);
            CHECK(c2 < 0, "q_tcp_connect_timeout rejects embedded NUL host");
            if (c2 >= 0) q_net_close(c2);
            q_str_release(host_nul);

            QStr host_ok = q_str_new("127.0.0.1", 9);
            int64_t c3 = q_tcp_connect_timeout(host_ok, port, 1000);
            CHECK(c3 >= 0, "exact host still connects to the fixture listener");
            if (c3 >= 0) q_net_close(c3);
            q_str_release(host_ok);
            close(lfd);
        }
    }

    /* Existing "" semantics are preserved. */
    {
        QStr empty = q_str_new("", 0);
        bool ok = true;
        QStr r = q_read_file(empty, &ok);
        CHECK(!ok && r->len == 0, "read(\"\") stays failure/empty");
        q_str_release(r);
        QStr err = NULL;
        QStr tr = q_try_read_file(empty, &err);
        CHECK(tr->len == 0 && err != NULL, "try_read(\"\") reports error");
        q_str_release(tr);
        if (err) q_str_release(err);
        CHECK(!q_fs_exists(empty), "exists(\"\") stays false");
        CHECK(!q_fs_is_dir(empty), "is_dir(\"\") stays false");
        CHECK(!q_fs_is_symlink(empty), "is_symlink(\"\") stays false");
        CHECK(!q_fs_remove(empty), "remove(\"\") stays false");
        CHECK(!q_fs_mkdir(empty), "mkdir(\"\") stays false");
        CHECK(!q_fs_append(empty, payload), "append(\"\") stays false");
        CHECK(!q_write_file(empty, payload), "write(\"\") stays false");
        CHECK(!q_write_file_atomic(empty, payload), "write_atomic(\"\") stays false");
        QArr *a = q_fs_list_dir(empty);
        CHECK(a->len == 0, "list_dir(\"\") stays empty");
        q_arr_release(a);
        QStr ev = q_getenv(empty);
        CHECK(ev->len == 0, "getenv(\"\") stays empty");
        q_str_release(ev);
        q_str_release(empty);
    }

    q_str_release(pv);
    q_str_release(pd);
    q_str_release(pl);
    q_str_release(pm);
    q_str_release(payload);

    unlink(link);
    unlink(victim);
    unlink(victim_suffix);
    unlink(mkdir_suffix);
    rmdir(mkdir_path);
    rmdir(subdir);
    if (rmdir(dir) != 0) {
        fprintf(stderr, "FAIL: cleanup temp dir: %s\n", strerror(errno));
        failures++;
    }

    if (failures != 0) {
        fprintf(stderr, "%d NUL path failure(s)\n", failures);
        return 1;
    }
    return 0;
}

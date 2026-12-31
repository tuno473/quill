/* JSON nesting depth boundary: 400 levels accepted, 401 rejected by
   q_json_is_valid, q_json_try_parse and q_json_parse (which panics). */
#define _POSIX_C_SOURCE 200809L
#include "quill_rt.h"
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

static int failures = 0;

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL line %d: %s\n", __LINE__, (msg)); \
        failures++; \
    } \
} while (0)

/* Object form wraps the scalar in `depth` {"k": ...} layers; array form in
   `depth` [ ... ] layers. The scalar payload makes depth exact (entering an
   empty container would consume one layer without a child value). */
static char *build_nested(int depth, bool object, size_t *out_len) {
    if (depth < 0) return NULL;
    size_t cap = (size_t)depth * 5u + 1u + (size_t)depth + 1u;
    char *buf = (char *)malloc(cap);
    if (!buf) abort();
    size_t pos = 0;
    if (!object) {
        for (int i = 0; i < depth; i++) buf[pos++] = '[';
        buf[pos++] = '0';
        for (int i = 0; i < depth; i++) buf[pos++] = ']';
    } else {
        for (int i = 0; i < depth; i++) {
            memcpy(buf + pos, "{\"k\":", 5);
            pos += 5;
        }
        buf[pos++] = '0';
        for (int i = 0; i < depth; i++) buf[pos++] = '}';
    }
    *out_len = pos;
    return buf;
}

static void expect_depth(int depth, bool object, bool want_valid) {
    size_t len = 0;
    char *buf = build_nested(depth, object, &len);
    QStr s = q_str_new(buf, (int64_t)len);
    free(buf);
    const char *kind = object ? "object" : "array";

    bool valid = q_json_is_valid(s);
    if (valid != want_valid) {
        fprintf(stderr, "FAIL %s depth %d: is_valid=%d want=%d\n",
                kind, depth, (int)valid, (int)want_valid);
        failures++;
    }

    QStr err = NULL;
    QJson *j = q_json_try_parse(s, &err);
    if (want_valid) {
        if (!j) {
            fprintf(stderr, "FAIL %s depth %d: try_parse rejected: %s\n",
                    kind, depth, err ? err->data : "?");
            failures++;
        } else {
            q_json_release(j);
        }
        if (err) {
            fprintf(stderr, "FAIL %s depth %d: try_parse set error on success\n",
                    kind, depth);
            failures++;
            q_str_release(err);
        }
        QJson *j2 = q_json_parse(s);
        if (!j2) {
            fprintf(stderr, "FAIL %s depth %d: parse returned NULL\n", kind, depth);
            failures++;
        } else {
            q_json_release(j2);
        }
    } else {
        if (j) {
            fprintf(stderr, "FAIL %s depth %d: try_parse accepted\n", kind, depth);
            failures++;
            q_json_release(j);
        }
        if (!err) {
            fprintf(stderr, "FAIL %s depth %d: try_parse did not set error\n",
                    kind, depth);
            failures++;
        } else {
            q_str_release(err);
        }
    }
    q_str_release(s);
}

static bool parse_panics_for(QStr s) {
    int fds[2];
    if (pipe(fds) != 0) return false;
    pid_t pid = fork();
    if (pid < 0) {
        close(fds[0]);
        close(fds[1]);
        return false;
    }
    if (pid == 0) {
        close(fds[0]);
        dup2(fds[1], 2);
        close(fds[1]);
        QJson *j = q_json_parse(s);
        if (j) q_json_release(j);
        _exit(0);
    }
    close(fds[1]);
    char buf[512];
    size_t n = 0;
    ssize_t got;
    while (n + 1 < sizeof buf && (got = read(fds[0], buf + n, sizeof buf - 1 - n)) > 0) {
        n += (size_t)got;
    }
    buf[n] = '\0';
    close(fds[0]);
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) return false;
    if (WIFSIGNALED(status) && WTERMSIG(status) == SIGSEGV) return false;
    bool failed = !(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    return failed && strstr(buf, "nesting too deep") != NULL;
}

int main(void) {
    static const int accept_depths[] = { 0, 1, 399, 400 };
    static const int reject_depths[] = { 401, 402, 450 };

    for (int obj = 0; obj <= 1; obj++) {
        for (size_t i = 0; i < sizeof accept_depths / sizeof accept_depths[0]; i++) {
            expect_depth(accept_depths[i], obj != 0, true);
        }
        for (size_t i = 0; i < sizeof reject_depths / sizeof reject_depths[0]; i++) {
            expect_depth(reject_depths[i], obj != 0, false);
        }

        size_t len = 0;
        char *buf = build_nested(401, obj != 0, &len);
        QStr s = q_str_new(buf, (int64_t)len);
        free(buf);
        if (!parse_panics_for(s)) {
            fprintf(stderr, "FAIL %s depth 401: q_json_parse did not panic with nesting error\n",
                    obj ? "object" : "array");
            failures++;
        }
        q_str_release(s);
    }

    if (failures != 0) {
        fprintf(stderr, "%d JSON depth failure(s)\n", failures);
        return 1;
    }
    return 0;
}

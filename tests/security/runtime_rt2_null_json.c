#include "quill_rt.h"
#include <signal.h>
#include <stdio.h>
#include <string.h>
#if defined(_WIN32)
#include <process.h>
#else
#include <unistd.h>
#include <sys/wait.h>
#endif

/* RT2-01: C NULL is not a valid QJson child. A typed Quill JSON null is a
   non-NULL QJson with kind QJ_NULL. Both setters must reject NULL with a
   diagnostic panic instead of storing it and crashing later in stringify. */

static int expect_null_rejected(int array) {
#if defined(_WIN32)
    (void)array;
    return 1; /* covered by the POSIX panic path */
#else
    int fds[2];
    if (pipe(fds) != 0) return 0;
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(fds[0]);
        dup2(fds[1], 2);
        close(fds[1]);
        if (array) {
            QJson *a = q_json_arrv();
            q_json_arr_push(a, NULL);
            QStr s = q_json_stringify(a, false);
            q_str_release(s);
            q_json_release(a);
        } else {
            QJson *o = q_json_objv();
            QStr k = q_str_new("x", 1);
            q_json_obj_set(o, k, NULL);
            q_str_release(k);
            QStr s = q_json_stringify(o, false);
            q_str_release(s);
            q_json_release(o);
        }
        _exit(0);
    }
    close(fds[1]);
    char buf[512];
    size_t n = 0;
    ssize_t got;
    while (n + 1 < sizeof buf && (got = read(fds[0], buf + n, sizeof buf - 1 - n)) > 0)
        n += (size_t)got;
    buf[n] = 0;
    close(fds[0]);
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) return 0;
    /* The old bug: NULL was stored and stringify died with SIGSEGV and no
       diagnostic. That must never count as a clean rejection. */
    if (WIFSIGNALED(status) && WTERMSIG(status) == SIGSEGV) return 0;
    int failed = !(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    const char *needle = array ? "json array value must not be NULL"
                               : "json object value must not be NULL";
    return failed && strstr(buf, needle) != NULL;
#endif
}

static int failures = 0;

static void expect_stringify(QJson *j, const char *want) {
    QStr out = q_json_stringify(j, false);
    if (out->len != (int64_t)strlen(want) || memcmp(out->data, want, (size_t)out->len) != 0) {
        fprintf(stderr, "FAIL: expected %s, got %.*s\n", want, (int)out->len, out->data);
        failures++;
    }
    q_str_release(out);
    q_json_release(j);
}

int main(void) {
    if (!expect_null_rejected(0)) {
        fputs("FAIL: q_json_obj_set accepted C NULL (or did not reject it cleanly)\n", stderr);
        failures++;
    }
    if (!expect_null_rejected(1)) {
        fputs("FAIL: q_json_arr_push accepted C NULL (or did not reject it cleanly)\n", stderr);
        failures++;
    }
    /* Typed JSON null must still work in both containers. */
    QJson *o = q_json_objv();
    QStr k = q_str_new("x", 1);
    q_json_obj_set(o, k, q_json_nullv());
    q_str_release(k);
    expect_stringify(o, "{\"x\":null}");
    QJson *a = q_json_arrv();
    q_json_arr_push(a, q_json_nullv());
    expect_stringify(a, "[null]");
    if (failures != 0) return 1;
    puts("null json child rejection ok");
    return 0;
}

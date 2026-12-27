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

/* RT3-01 + native JSON API hardening: a C NULL container, key, string or
   value is rejected with a diagnostic panic, not dereferenced (SIGSEGV), and
   q_json_new initializes its union / rejects unknown kinds. A typed Quill
   JSON null is a non-NULL QJ_NULL node and must still work. */

#if defined(_WIN32)
int main(void) {
    puts("null json parent rejection ok (POSIX panic path covered on Unix)");
    return 0;
}
#else
static int expect_rejected(int which, const char *needle) {
    int fds[2];
    if (pipe(fds) != 0) return 0;
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(fds[0]);
        dup2(fds[1], 2);
        close(fds[1]);
        QStr k = q_str_new("x", 1);
        QJson *v = q_json_intv(1);
        QJson *o = q_json_objv();
        QJson *j = NULL;
        switch (which) {
            case 0: q_json_obj_set(NULL, k, v); break;
            case 1: q_json_arr_push(NULL, v); break;
            case 2: q_json_obj_set(o, NULL, v); break;
            case 3: q_json_get(NULL, k); break;
            case 4: q_json_has(NULL, k); break;
            case 5: q_json_get(o, NULL); break;
            case 6: q_json_has(o, NULL); break;
            case 7: q_json_at(NULL, 0); break;
            case 8: q_json_len(NULL); break;
            case 9: q_json_stringify(NULL, false); break;
            case 10: q_json_kind(NULL); break;
            case 11: q_json_is_null(NULL); break;
            case 12: q_json_kind_name(NULL); break;
            case 13: q_json_as_str(NULL); break;
            case 14: q_json_as_int(NULL); break;
            case 15: q_json_as_float(NULL); break;
            case 16: q_json_as_bool(NULL); break;
            case 17: q_json_parse(NULL); break;
            case 18: q_json_try_parse(NULL, NULL); break;
            case 19: q_json_is_valid(NULL); break;
            case 20: j = q_json_strv(NULL); break;
            case 21: j = q_json_new(99); break;
            default: break;
        }
        (void)j;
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
    if (WIFSIGNALED(status) && WTERMSIG(status) == SIGSEGV) return 0;
    int failed = !(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    return failed && strstr(buf, needle) != NULL;
}
#endif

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
#if !defined(_WIN32)
    static const struct { int which; const char *needle; const char *label; } cases[] = {
        { 0, "json object must not be NULL", "q_json_obj_set(NULL container)" },
        { 1, "json array must not be NULL", "q_json_arr_push(NULL container)" },
        { 2, "json object key must not be NULL", "q_json_obj_set(NULL key)" },
        { 3, "json value must not be NULL", "q_json_get(NULL container)" },
        { 4, "json value must not be NULL", "q_json_has(NULL container)" },
        { 5, "json key must not be NULL", "q_json_get(NULL key)" },
        { 6, "json key must not be NULL", "q_json_has(NULL key)" },
        { 7, "json value must not be NULL", "q_json_at(NULL)" },
        { 8, "json value must not be NULL", "q_json_len(NULL)" },
        { 9, "json value must not be NULL", "q_json_stringify(NULL)" },
        { 10, "json value must not be NULL", "q_json_kind(NULL)" },
        { 11, "json value must not be NULL", "q_json_is_null(NULL)" },
        { 12, "json value must not be NULL", "q_json_kind_name(NULL)" },
        { 13, "json value must not be NULL", "q_json_as_str(NULL)" },
        { 14, "json value must not be NULL", "q_json_as_int(NULL)" },
        { 15, "json value must not be NULL", "q_json_as_float(NULL)" },
        { 16, "json value must not be NULL", "q_json_as_bool(NULL)" },
        { 17, "json string must not be NULL", "q_json_parse(NULL)" },
        { 18, "json string must not be NULL", "q_json_try_parse(NULL)" },
        { 19, "json string must not be NULL", "q_json_is_valid(NULL)" },
        { 20, "json string must not be NULL", "q_json_strv(NULL)" },
        { 21, "invalid json kind", "q_json_new(invalid kind)" },
    };
    for (size_t i = 0; i < sizeof cases / sizeof cases[0]; i++) {
        if (!expect_rejected(cases[i].which, cases[i].needle)) {
            fprintf(stderr, "FAIL: %s did not reject cleanly\n", cases[i].label);
            failures++;
        }
    }
#endif
    /* Valid typed null and key/value ownership still work. */
    QJson *o = q_json_objv();
    QStr k = q_str_new("x", 1);
    q_json_obj_set(o, k, q_json_nullv());
    q_str_release(k);
    expect_stringify(o, "{\"x\":null}");
    QJson *a = q_json_arrv();
    q_json_arr_push(a, q_json_intv(7));
    q_json_arr_push(a, q_json_nullv());
    expect_stringify(a, "[7,null]");
    /* Constructors initialize their union instead of leaving NULL members. */
    expect_stringify(q_json_new(QJ_ARR), "[]");
    expect_stringify(q_json_new(QJ_OBJ), "{}");
    expect_stringify(q_json_new(QJ_STR), "\"\"");
    expect_stringify(q_json_new(QJ_NULL), "null");
    QJson *sv = q_json_strv(q_str_new("hi", 2));
    expect_stringify(sv, "\"hi\"");
    /* Missing-key lookup still returns NULL for guarded callers. */
    QJson *o2 = q_json_objv();
    QStr miss = q_str_new("missing", 7);
    QJson *got = q_json_get(o2, miss);
    if (got != NULL) {
        fputs("FAIL: q_json_get on missing key returned non-NULL\n", stderr);
        failures++;
        q_json_release(got);
    }
    q_str_release(miss);
    q_json_release(o2);
    if (failures != 0) return 1;
    puts("null json parent/key/receiver rejection ok");
    return 0;
}

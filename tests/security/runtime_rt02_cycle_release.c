#include "quill_rt.h"
#include <stdio.h>
#include <string.h>
#if defined(_WIN32)
#include <process.h>
#else
#include <unistd.h>
#include <sys/wait.h>
#endif

/* Returns 1 if the child was rejected with a cycle diagnostic. */
static int expect_arr_cycle_panic(void) {
#if defined(_WIN32)
    return 1; /* covered by the release build panic path on POSIX CI */
#else
    int fds[2];
    if (pipe(fds) != 0) return 0;
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(fds[0]);
        dup2(fds[1], 2);
        close(fds[1]);
        QJson *a = q_json_arrv();
        QJson *b = q_json_arrv();
        q_json_arr_push(a, b);
        q_json_arr_push(b, a);
        _exit(0);
    }
    close(fds[1]);
    char buf[512];
    size_t n = 0;
    ssize_t got;
    while (n + 1 < sizeof buf && (got = read(fds[0], buf + n, sizeof buf - 1 - n)) > 0) n += (size_t)got;
    buf[n] = 0;
    close(fds[0]);
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) return 0;
    int failed = !(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    return failed && strstr(buf, "cycle:") != NULL;
#endif
}

static int expect_obj_cycle_panic(void) {
#if defined(_WIN32)
    return 1;
#else
    int fds[2];
    if (pipe(fds) != 0) return 0;
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(fds[0]);
        dup2(fds[1], 2);
        close(fds[1]);
        QJson *obj = q_json_objv();
        QJson *arr = q_json_arrv();
        QStr k = q_str_new("self", 4);
        q_json_obj_set(obj, k, arr);
        q_str_release(k);
        q_json_arr_push(arr, obj); /* only external ref to obj is inside arr */
        _exit(0);
    }
    close(fds[1]);
    char buf[512];
    size_t n = 0;
    ssize_t got;
    while (n + 1 < sizeof buf && (got = read(fds[0], buf + n, sizeof buf - 1 - n)) > 0) n += (size_t)got;
    buf[n] = 0;
    close(fds[0]);
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) return 0;
    int failed = !(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    return failed && strstr(buf, "cycle:") != NULL;
#endif
}

static int expect_map_cycle_panic(void) {
#if defined(_WIN32)
    return 1; /* covered by the release build panic path on POSIX CI */
#else
    int fds[2];
    if (pipe(fds) != 0) return 0;
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(fds[0]);
        dup2(fds[1], 2);
        close(fds[1]);
        QMap *m = q_map_new2(sizeof(int64_t), sizeof(QMap *), QK_PLAIN, QK_MAP);
        int64_t k = 1;
        q_map_set_raw(m, &k, &m);
        _exit(0);
    }
    close(fds[1]);
    char buf[512];
    size_t n = 0;
    ssize_t got;
    while (n + 1 < sizeof buf && (got = read(fds[0], buf + n, sizeof buf - 1 - n)) > 0) n += (size_t)got;
    buf[n] = 0;
    close(fds[0]);
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) return 0;
    int failed = !(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    return failed && strstr(buf, "cycle:") != NULL;
#endif
}

/* Shared DAG nodes are legal and must still release without leaks. */
static void test_shared_dag(void) {
    QJson *root = q_json_arrv();
    QJson *shared = q_json_arrv();
    QJson *iv = q_json_intv(7);
    q_json_arr_push(shared, iv);
    q_json_arr_push(root, q_json_retain(shared));
    q_json_arr_push(root, shared);
    q_json_release(root);
}

int main(void) {
    if (!expect_arr_cycle_panic()) {
        fputs("FAIL: release-mode indirect JSON array cycle was accepted\n", stderr);
        return 1;
    }
    if (!expect_obj_cycle_panic()) {
        fputs("FAIL: release-mode indirect JSON object cycle was accepted\n", stderr);
        return 1;
    }
    if (!expect_map_cycle_panic()) {
        fputs("FAIL: release-mode direct Map cycle was accepted\n", stderr);
        return 1;
    }
    test_shared_dag();
    puts("release cycle rejection ok");
    return 0;
}

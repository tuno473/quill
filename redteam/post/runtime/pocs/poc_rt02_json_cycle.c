#include "quill_rt.h"
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <sys/wait.h>

/* RT-02: indirect cycles must panic in release builds; shared DAGs must release. */
static int expect_cycle(void (*build)(void), const char *needle) {
    int fds[2];
    if (pipe(fds) != 0) return 0;
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(fds[0]);
        dup2(fds[1], 2);
        close(fds[1]);
        build();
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
    int st = 0;
    if (waitpid(pid, &st, 0) < 0) return 0;
    int failed = !(WIFEXITED(st) && WEXITSTATUS(st) == 0);
    return failed && strstr(buf, needle) != NULL;
}

static void array_cycle(void) {
    QJson *a = q_json_arrv();
    QJson *b = q_json_arrv();
    q_json_arr_push(a, b);
    q_json_arr_push(b, a);
}

static void object_cycle(void) {
    QJson *obj = q_json_objv();
    QJson *arr = q_json_arrv();
    QStr k = q_str_new("self", 4);
    q_json_obj_set(obj, k, arr);
    q_str_release(k);
    q_json_arr_push(arr, obj);
}

int main(void) {
    if (!expect_cycle(array_cycle, "cycle:")) {
        fputs("RT02 FAIL: array cycle accepted\n", stderr);
        return 1;
    }
    if (!expect_cycle(object_cycle, "cycle:")) {
        fputs("RT02 FAIL: object cycle accepted\n", stderr);
        return 1;
    }
    QJson *root = q_json_arrv();
    QJson *shared = q_json_arrv();
    q_json_arr_push(shared, q_json_intv(7));
    q_json_arr_push(root, q_json_retain(shared));
    q_json_arr_push(root, shared);
    q_json_release(root);
    puts("RT02 PASS: indirect cycles rejected in release mode; shared DAG releases");
    return 0;
}

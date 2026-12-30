#include "quill_rt.h"
#include <stdio.h>
#include <string.h>
#if defined(_WIN32)
#include <process.h>
#else
#include <unistd.h>
#include <sys/wait.h>
#endif

typedef void (*child_fn)(void);

#if !defined(_WIN32)
/* Run fn() in a child with stderr captured; return 1 only if it aborted with
   a "cycle:" diagnostic. */
static int expect_cycle_panic(child_fn fn) {
    int fds[2];
    if (pipe(fds) != 0) return 0;
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(fds[0]);
        dup2(fds[1], 2);
        close(fds[1]);
        fn();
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
}
#endif

static void child_json_array_cycle(void) {
    QJson *a = q_json_arrv();
    QJson *b = q_json_arrv();
    q_json_arr_push(a, b);
    q_json_arr_push(b, a);
}

static void child_json_object_cycle(void) {
    QJson *obj = q_json_objv();
    QJson *arr = q_json_arrv();
    QStr k = q_str_new("self", 4);
    q_json_obj_set(obj, k, arr);
    q_str_release(k);
    q_json_arr_push(arr, obj); /* only external ref to obj is inside arr */
}

static void child_map_self_cycle(void) {
    QMap *m = q_map_new2(sizeof(int64_t), sizeof(QMap *), QK_PLAIN, QK_MAP);
    int64_t k = 1;
    q_map_set_raw(m, &k, &m);
}

static void child_array_self_push(void) {
    QArr *a = q_arr_new((int64_t)sizeof(QArr *), QK_ARR);
    q_arr_push_raw(a, &a);
}

static void child_array_self_insert(void) {
    QArr *a = q_arr_new((int64_t)sizeof(QArr *), QK_ARR);
    q_arr_insert_raw(a, 0, &a);
}

static void *hook_retain(void *p) {
    return q_arr_retain(*(QArr **)p);
}

static void hook_drop(void *p) {
    q_arr_release(*(QArr **)p);
}

/* Documented limitation (docs/MEMORY_MODEL.md): indirect Map cycles and
   cycles through user hooks are not detected and leak. Check that releasing
   the external references neither crashes nor recurses; the child uses _exit
   so the intentional leak is not reported by LSan (a documented limitation). */
static void child_documented_cycles(void) {
    QMap *m1 = q_map_new2(sizeof(int64_t), sizeof(QMap *), QK_PLAIN, QK_MAP);
    QMap *m2 = q_map_new2(sizeof(int64_t), sizeof(QMap *), QK_PLAIN, QK_MAP);
    int64_t k = 1;
    q_map_set_raw(m1, &k, &m2);
    q_map_set_raw(m2, &k, &m1);
    q_map_release(m1);
    q_map_release(m2);

    QArr *a = q_arr_new((int64_t)sizeof(QArr *), QK_PLAIN);
    QArr *b = q_arr_new((int64_t)sizeof(QArr *), QK_PLAIN);
    q_arr_set_hooks(a, hook_drop, hook_retain);
    q_arr_set_hooks(b, hook_drop, hook_retain);
    QArr *pb = q_arr_retain(b);
    q_arr_push_raw(a, &pb);
    QArr *pa = q_arr_retain(a);
    q_arr_push_raw(b, &pa);
    q_arr_release(a);
    q_arr_release(b);
}

static int expect_documented_cycle_survives(void) {
#if defined(_WIN32)
    return 1; /* covered by the release build path on POSIX CI */
#else
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        child_documented_cycles();
        _exit(0);
    }
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) return 0;
    return WIFEXITED(status) && WEXITSTATUS(status) == 0;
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
#if defined(_WIN32)
    if (!expect_cycle_panic(NULL)) return 1;
#else
    if (!expect_cycle_panic(child_json_array_cycle)) {
        fputs("FAIL: release-mode indirect JSON array cycle was accepted\n", stderr);
        return 1;
    }
    if (!expect_cycle_panic(child_json_object_cycle)) {
        fputs("FAIL: release-mode indirect JSON object cycle was accepted\n", stderr);
        return 1;
    }
    if (!expect_cycle_panic(child_map_self_cycle)) {
        fputs("FAIL: release-mode direct Map cycle was accepted\n", stderr);
        return 1;
    }
    if (!expect_cycle_panic(child_array_self_push)) {
        fputs("FAIL: release-mode direct array push cycle was accepted\n", stderr);
        return 1;
    }
    if (!expect_cycle_panic(child_array_self_insert)) {
        fputs("FAIL: release-mode direct array insert cycle was accepted\n", stderr);
        return 1;
    }
    if (!expect_documented_cycle_survives()) {
        fputs("FAIL: documented indirect Map/hook cycle crashed on release\n", stderr);
        return 1;
    }
#endif
    test_shared_dag();
    puts("release cycle rejection ok");
    return 0;
}

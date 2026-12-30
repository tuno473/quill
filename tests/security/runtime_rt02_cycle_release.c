#include "quill_rt.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if defined(_WIN32)
#include <fcntl.h>
#include <io.h>
#include <process.h>
#include <windows.h>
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

/* Opt-in guard (q_cycle_check_set): indirect cycles through built-in
   QArr/QMap values are rejected before the insertion. */
static void child_optin_array_cycle(void) {
    q_cycle_check_set(true);
    QArr *a = q_arr_new((int64_t)sizeof(QArr *), QK_ARR);
    QArr *b = q_arr_new((int64_t)sizeof(QArr *), QK_ARR);
    q_arr_push_raw(a, &b);
    q_arr_push_raw(b, &a);
}

static void child_optin_map_cycle(void) {
    q_cycle_check_set(true);
    QMap *m1 = q_map_new2(sizeof(int64_t), sizeof(QMap *), QK_PLAIN, QK_MAP);
    QMap *m2 = q_map_new2(sizeof(int64_t), sizeof(QMap *), QK_PLAIN, QK_MAP);
    int64_t k = 1;
    q_map_set_raw(m1, &k, &m2);
    q_map_set_raw(m2, &k, &m1);
}

static void child_optin_mixed_cycle(void) {
    q_cycle_check_set(true);
    QArr *a = q_arr_new((int64_t)sizeof(QMap *), QK_MAP);
    QMap *m = q_map_new2(sizeof(int64_t), sizeof(QArr *), QK_PLAIN, QK_ARR);
    int64_t k = 1;
    q_arr_push_raw(a, &m);
    q_map_set_raw(m, &k, &a);
}

/* Shared DAG nodes are legal: enabling the guard must not reject a container
   that appears twice but does not reach the destination. */
static void child_optin_shared_dag(void) {
    q_cycle_check_set(true);
    QArr *child = q_arr_new((int64_t)sizeof(QArr *), QK_ARR);
    QArr *a = q_arr_new((int64_t)sizeof(QArr *), QK_ARR);
    QArr *b = q_arr_new((int64_t)sizeof(QArr *), QK_ARR);
    QArr *c1 = q_arr_retain(child);
    q_arr_push_raw(a, &c1);
    QArr *c2 = q_arr_retain(child);
    q_arr_push_raw(b, &c2);
    QArr *rb = q_arr_retain(b);
    q_arr_push_raw(a, &rb);
    q_cycle_check_set(false);
    q_arr_release(a);
    q_arr_release(b);
    q_arr_release(child);
}

#if !defined(_WIN32)
static int expect_child_ok(child_fn fn) {
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        fn();
        _exit(0);
    }
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) return 0;
    return WIFEXITED(status) && WEXITSTATUS(status) == 0;
}
static int expect_documented_cycle_survives(void) {
    return expect_child_ok(child_documented_cycles);
}
#endif

#if defined(_WIN32)
enum {
    CHILD_JSON_ARRAY_CYCLE,
    CHILD_JSON_OBJECT_CYCLE,
    CHILD_MAP_SELF_CYCLE,
    CHILD_ARRAY_SELF_PUSH,
    CHILD_ARRAY_SELF_INSERT,
    CHILD_DOCUMENTED_CYCLES,
    CHILD_OPTIN_ARRAY_CYCLE,
    CHILD_OPTIN_MAP_CYCLE,
    CHILD_OPTIN_MIXED_CYCLE,
    CHILD_OPTIN_SHARED_DAG,
};

static int child_id_for(child_fn fn) {
    if (fn == child_json_array_cycle) return CHILD_JSON_ARRAY_CYCLE;
    if (fn == child_json_object_cycle) return CHILD_JSON_OBJECT_CYCLE;
    if (fn == child_map_self_cycle) return CHILD_MAP_SELF_CYCLE;
    if (fn == child_array_self_push) return CHILD_ARRAY_SELF_PUSH;
    if (fn == child_array_self_insert) return CHILD_ARRAY_SELF_INSERT;
    if (fn == child_documented_cycles) return CHILD_DOCUMENTED_CYCLES;
    if (fn == child_optin_array_cycle) return CHILD_OPTIN_ARRAY_CYCLE;
    if (fn == child_optin_map_cycle) return CHILD_OPTIN_MAP_CYCLE;
    if (fn == child_optin_mixed_cycle) return CHILD_OPTIN_MIXED_CYCLE;
    if (fn == child_optin_shared_dag) return CHILD_OPTIN_SHARED_DAG;
    return -1;
}

/* Re-run this executable as a child (Windows has no fork), forwarding its
   stderr through a pipe and returning the child's exit code. */
static int run_child_capture(child_fn fn, char *buf, size_t bufsz) {
    int id = child_id_for(fn);
    if (id < 0) return -1;
    int fds[2];
    if (_pipe(fds, 4096, _O_BINARY) != 0) return -1;
    fflush(stdout);
    fflush(stderr);
    int saved_err = _dup(2);
    if (saved_err < 0) {
        _close(fds[0]);
        _close(fds[1]);
        return -1;
    }
    if (_dup2(fds[1], 2) < 0) {
        _dup2(saved_err, 2);
        _close(saved_err);
        _close(fds[0]);
        _close(fds[1]);
        return -1;
    }
    _close(fds[1]);
    char self[MAX_PATH];
    DWORD n = GetModuleFileNameA(NULL, self, (DWORD)sizeof self);
    char id_str[16];
    snprintf(id_str, sizeof id_str, "%d", id);
    intptr_t rc = -1;
    if (n > 0 && n < sizeof self) {
        rc = _spawnl(_P_WAIT, self, self, "--cycle-child", id_str, (char *)NULL);
    }
    _dup2(saved_err, 2);
    _close(saved_err);
    size_t total = 0;
    int got;
    while (total + 1 < bufsz && (got = _read(fds[0], buf + total, (unsigned)(bufsz - 1 - total))) > 0) {
        total += (size_t)got;
    }
    buf[total] = 0;
    _close(fds[0]);
    return (int)rc;
}

static int expect_cycle_panic(child_fn fn) {
    char buf[512];
    int rc = run_child_capture(fn, buf, sizeof buf);
    /* On Windows abort() may terminate via a status code with the sign bit set
       (e.g. 0xC0000409), so any nonzero status means the child failed. */
    return rc != 0 && strstr(buf, "cycle:") != NULL;
}

static int expect_child_ok(child_fn fn) {
    char buf[512];
    return run_child_capture(fn, buf, sizeof buf) == 0;
}
static int expect_documented_cycle_survives(void) {
    return expect_child_ok(child_documented_cycles);
}
#endif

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

int main(int argc, char **argv) {
#if defined(_WIN32)
    /* Child mode used by expect_cycle_panic/expect_documented_cycle_survives. */
    if (argc == 3 && strcmp(argv[1], "--cycle-child") == 0) {
        int id = atoi(argv[2]);
        switch (id) {
        case CHILD_JSON_ARRAY_CYCLE: child_json_array_cycle(); break;
        case CHILD_JSON_OBJECT_CYCLE: child_json_object_cycle(); break;
        case CHILD_MAP_SELF_CYCLE: child_map_self_cycle(); break;
        case CHILD_ARRAY_SELF_PUSH: child_array_self_push(); break;
        case CHILD_ARRAY_SELF_INSERT: child_array_self_insert(); break;
        case CHILD_DOCUMENTED_CYCLES: child_documented_cycles(); break;
        case CHILD_OPTIN_ARRAY_CYCLE: child_optin_array_cycle(); break;
        case CHILD_OPTIN_MAP_CYCLE: child_optin_map_cycle(); break;
        case CHILD_OPTIN_MIXED_CYCLE: child_optin_mixed_cycle(); break;
        case CHILD_OPTIN_SHARED_DAG: child_optin_shared_dag(); break;
        default: _exit(2);
        }
        _exit(0);
    }
#else
    (void)argc;
    (void)argv;
#endif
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
    if (!expect_cycle_panic(child_optin_array_cycle)) {
        fputs("FAIL: opt-in guard accepted an indirect array cycle\n", stderr);
        return 1;
    }
    if (!expect_cycle_panic(child_optin_map_cycle)) {
        fputs("FAIL: opt-in guard accepted an indirect map cycle\n", stderr);
        return 1;
    }
    if (!expect_cycle_panic(child_optin_mixed_cycle)) {
        fputs("FAIL: opt-in guard accepted a mixed array/map cycle\n", stderr);
        return 1;
    }
    if (!expect_child_ok(child_optin_shared_dag)) {
        fputs("FAIL: opt-in guard rejected a shared DAG\n", stderr);
        return 1;
    }
    test_shared_dag();
    puts("release cycle rejection ok");
    return 0;
}

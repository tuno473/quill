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

/* Probe: native JSON setters reject C NULL children (RT2-01) but dereference
   a C NULL parent/container before any validation. Also probes a NULL-data,
   non-empty QStr key. Each case runs in a forked child. */
static void run_child(int which) {
    QJson *v = q_json_intv(1);
    if (which == 0) {
        QStr k = q_str_new("x", 1);
        q_json_obj_set(NULL, k, v);
    } else if (which == 1) {
        q_json_arr_push(NULL, v);
    } else if (which == 2) {
        QJson *o = q_json_objv();
        QStr bad = { NULL, 5 };
        q_json_obj_set(o, bad, v);
    } else if (which == 3) {
        QJson *a = q_json_arrv();
        q_json_arr_push(a, v);
        q_json_arr_push(a, v); /* same non-owned ptr pushed twice: API misuse */
        q_json_release(a);
    }
    _exit(0);
}

static int expect_sig(int which, const char *label) {
    pid_t pid = fork();
    if (pid == 0) { run_child(which); _exit(0); }
    int st = 0;
    waitpid(pid, &st, 0);
    if (WIFSIGNALED(st)) {
        printf("%s: child died signal %d (no clean validation)\n", label, WTERMSIG(st));
        return 0;
    }
    printf("%s: child exited %d\n", label, WIFEXITED(st) ? WEXITSTATUS(st) : -1);
    return 1;
}

int main(void) {
    int clean = 0;
    clean += expect_sig(0, "obj_set(NULL parent, valid child)");
    clean += expect_sig(1, "arr_push(NULL parent, valid child)");
    clean += expect_sig(2, "obj_set(valid parent, NULL-data key len=5)");
    clean += expect_sig(3, "arr_push same QJson* twice then release");
    printf("clean_validations=%d/4\n", clean);
    return 0;
}

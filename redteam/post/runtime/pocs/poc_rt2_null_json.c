#include "quill_rt.h"
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <sys/wait.h>

/* RT2-01: C-API misuse proof. A typed Quill JSON null is a non-NULL QJson
   with kind QJ_NULL; passing C NULL to the setter stores an invalid slot. */
int main(void) {
    int fds[2];
    if (pipe(fds) != 0) return 2;
    pid_t pid = fork();
    if (pid < 0) return 2;
    if (pid == 0) {
        close(fds[0]);
        dup2(fds[1], 2);
        close(fds[1]);
        QJson *o = q_json_objv();
        QStr k = q_str_new("x", 1);
        q_json_obj_set(o, k, NULL);
        q_str_release(k);
        QStr s = q_json_stringify(o, false);
        q_str_release(s);
        q_json_release(o);
        _exit(0);
    }
    close(fds[1]);
    char buf[256];
    size_t n = 0;
    ssize_t got;
    while (n + 1 < sizeof buf && (got = read(fds[0], buf + n, sizeof buf - 1 - n)) > 0)
        n += (size_t)got;
    buf[n] = 0;
    close(fds[0]);
    int st = 0;
    if (waitpid(pid, &st, 0) < 0) return 2;
    if (WIFSIGNALED(st)) {
        printf("RT2-01 confirmed: child died with signal %d (C NULL child accepted)\n", WTERMSIG(st));
        return 0;
    }
    printf("RT2-01 not reproduced: status=%d stderr=%s\n", st, buf);
    return 1;
}

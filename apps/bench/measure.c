/* Tiny process runner that reports wall time and child peak RSS as JSON.
 * Usage: measure OUT_FILE ERR_FILE TIMEOUT_SECONDS PROGRAM [ARGS...]
 * stdout/stderr go to OUT_FILE/ERR_FILE. ru_maxrss includes this launcher's own
 * resident pages (baseline_kb), so small runs have a floor of roughly that size. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static long read_vmhwm_kb(void)
{
    FILE *f = fopen("/proc/self/status", "r");
    if (!f) return -1;
    char line[256];
    long v = -1;
    while (fgets(line, sizeof(line), f)) {
        if (strncmp(line, "VmHWM:", 6) == 0) { sscanf(line + 6, "%ld", &v); break; }
    }
    fclose(f);
    return v;
}

static double ts_diff(const struct timespec *a, const struct timespec *b)
{
    return (double)(b->tv_sec - a->tv_sec) + (double)(b->tv_nsec - a->tv_nsec) / 1e9;
}

int main(int argc, char **argv)
{
    if (argc < 5) {
        fprintf(stderr, "usage: measure OUT ERR TIMEOUT_S PROGRAM [ARGS...]\n");
        return 2;
    }
    const char *outpath = argv[1], *errpath = argv[2];
    double timeout_s = atof(argv[3]);
    char **cmd = &argv[4];
    long baseline_kb = read_vmhwm_kb();

    sigset_t set, oldset;
    sigemptyset(&set);
    sigaddset(&set, SIGCHLD);
    sigprocmask(SIG_BLOCK, &set, &oldset);

    struct timespec t0, t1;
    clock_gettime(CLOCK_MONOTONIC, &t0);
    pid_t pid = fork();
    if (pid < 0) { perror("fork"); return 2; }
    if (pid == 0) {
        int fo = open(outpath, O_WRONLY | O_CREAT | O_TRUNC, 0644);
        int fe = open(errpath, O_WRONLY | O_CREAT | O_TRUNC, 0644);
        int dn = open("/dev/null", O_RDONLY);
        if (fo >= 0) dup2(fo, 1);
        if (fe >= 0) dup2(fe, 2);
        if (dn >= 0) dup2(dn, 0);
        sigprocmask(SIG_SETMASK, &oldset, NULL);
        execvp(cmd[0], cmd);
        _exit(127);
    }

    int status = 0, timed_out = 0;
    struct rusage ru;
    memset(&ru, 0, sizeof(ru));
    for (;;) {
        pid_t r = wait4(pid, &status, WNOHANG, &ru);
        if (r == pid) break;
        if (r < 0 && errno != EINTR) break;
        clock_gettime(CLOCK_MONOTONIC, &t1);
        double left = timeout_s - ts_diff(&t0, &t1);
        if (left <= 0) {
            kill(pid, SIGKILL);
            wait4(pid, &status, 0, &ru);
            timed_out = 1;
            break;
        }
        struct timespec rel = { .tv_sec = (time_t)left, .tv_nsec = (long)((left - (double)(time_t)left) * 1e9) };
        sigtimedwait(&set, NULL, &rel);
    }
    clock_gettime(CLOCK_MONOTONIC, &t1);
    double wall_ms = ts_diff(&t0, &t1) * 1000.0;
    int rc;
    if (WIFEXITED(status)) rc = WEXITSTATUS(status);
    else if (WIFSIGNALED(status)) rc = 128 + WTERMSIG(status);
    else rc = -1;

    printf("{\"rc\":%d,\"wall_ms\":%.3f,\"maxrss_kb\":%ld,\"baseline_kb\":%ld,\"timed_out\":%s}\n",
           rc, wall_ms, ru.ru_maxrss, baseline_kb, timed_out ? "true" : "false");
    return 0;
}

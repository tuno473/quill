#include "quill_rt.h"
#include <math.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#if defined(_WIN32)
#include <process.h>
#else
#include <unistd.h>
#include <sys/wait.h>
#endif

/* Cycle 9: str.to_float / json.as_float must validate the complete string as
   a decimal float before strtod. Embedded NUL, hex/hex-float and trailing
   junk used to be accepted because strtod stopped at the NUL/term. */

static int failures = 0;

static void expect_ok(const char *label, const char *text, int64_t len, double want) {
    QStr s = q_str_new(text, len);
    bool ok = false;
    double v = q_str_to_float(s, &ok);
    if (!ok || v != want) {
        fprintf(stderr, "FAIL accept %s: ok=%d v=%.17g\n", label, (int)ok, v);
        failures++;
    }
    q_str_release(s);
}

static void expect_bad(const char *label, const char *text, int64_t len) {
    QStr s = q_str_new(text, len);
    bool ok = true;
    double v = q_str_to_float(s, &ok);
    if (ok || v != 0.0) {
        fprintf(stderr, "FAIL reject %s: ok=%d v=%.17g\n", label, (int)ok, v);
        failures++;
    }
    q_str_release(s);
}

static int expect_json_as_float_panics(void) {
#if defined(_WIN32)
    return 1; /* panic path is shared; exercised on POSIX in this suite */
#else
    int fds[2];
    if (pipe(fds) != 0) return 0;
    pid_t pid = fork();
    if (pid < 0) return 0;
    if (pid == 0) {
        close(fds[0]);
        dup2(fds[1], 2);
        close(fds[1]);
        const char *src_text = "\"1.5\\u0000junk\"";
        QStr src = q_str_new(src_text, (int64_t)strlen(src_text));
        QJson *j = q_json_parse(src);
        q_str_release(src);
        if (!j) _exit(3);
        (void)q_json_as_float(j);
        q_json_release(j);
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
    int panicked = !(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    return panicked && strstr(buf, "not a valid float") != NULL;
#endif
}

int main(void) {
    expect_ok("3.5", "3.5", 3, 3.5);
    expect_ok("spaces and negative exponent", "  -2.5e2  ", 9, -250.0);
    expect_ok("leading plus", "+1.5", 4, 1.5);
    expect_ok("leading dot", ".5", 2, 0.5);
    expect_ok("trailing dot", "1.", 2, 1.0);
    expect_ok("integer text", "42", 2, 42.0);
    expect_ok("underflow to zero", "1e-400", 6, 0.0);

    QStr sub = q_str_new("1e-320", 6);
    bool ok = false;
    double sv = q_str_to_float(sub, &ok);
    if (!ok || !(sv > 0.0)) {
        fprintf(stderr, "FAIL accept subnormal 1e-320: ok=%d v=%.17g\n", (int)ok, sv);
        failures++;
    }
    q_str_release(sub);

    expect_bad("embedded NUL", "1.5\0junk", 8);
    expect_bad("leading NUL", "\0garbage", 8);
    expect_bad("hex integer", "0x10", 4);
    expect_bad("hex float", "0x1p2", 5);
    expect_bad("inf", "inf", 3);
    expect_bad("nan", "nan", 3);
    expect_bad("trailing junk", "1.5junk", 7);
    expect_bad("overflow", "1e400", 5);
    expect_bad("empty", "", 0);
    expect_bad("spaces only", "   ", 3);
    expect_bad("bare sign", "+", 1);
    expect_bad("bare dot", ".", 1);
    expect_bad("bare exponent", "1e", 2);
    expect_bad("exponent sign only", "1e+", 3);
    expect_bad("double dot", "1.2.3", 5);

    /* JSON string containing an escaped NUL must not be parsed as 1.5. */
    {
        const char *src_text = "\"1.5\"";
        QStr src = q_str_new(src_text, (int64_t)strlen(src_text));
        QJson *j = q_json_parse(src);
        q_str_release(src);
        if (!j || q_json_as_float(j) != 1.5) {
            fprintf(stderr, "FAIL json as_float valid decimal\n");
            failures++;
        }
        q_json_release(j);
    }
    if (!expect_json_as_float_panics()) {
        fprintf(stderr, "FAIL json as_float embedded NUL did not panic\n");
        failures++;
    }

    if (failures != 0) {
        fprintf(stderr, "%d float-syntax failure(s)\n", failures);
        return 1;
    }
    printf("float syntax ok\n");
    return 0;
}

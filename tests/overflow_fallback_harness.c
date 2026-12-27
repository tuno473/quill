/* Differential harness for the checked arithmetic helpers emitted by quillc.
 *
 * This file is compiled together with the *real* generated C file, whose main
 * is renamed away so this harness can provide its own. The static inline helpers
 * (q_add_i, q_sub_i, q_mul_i, q_wrapping_*, q_saturating_*, q_div_i, q_rem_i)
 * are therefore the exact prologue produced by the compiler, not a copy.
 *
 * Build it twice (default builtins and -DQ_OVERFLOW_BUILTINS=0), run both and
 * diff their output. Each call runs in-process; the real runtime panic path
 * prints its message and calls abort(), which is intercepted at link time
 * (-Wl,--wrap=abort) so the harness can capture the message, classify the
 * expected panic and continue. Every result/panic is checked against an
 * independent __int128 oracle, and the shell additionally compares builtin vs
 * portable line by line. Linker wrapping requires GNU ld or lld. */
#define _POSIX_C_SOURCE 200809L
#define main quill_generated_program_main
#include "generated.c"
#undef main

#include <errno.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* Line value passed by the harness to helpers that report their source line. */
#define HARNESS_LINE 4242

/* 23 boundary/sign/near-overflow values -> 23 * 23 = 529 operand pairs. */
static const int64_t VALUES[] = {
    INT64_MIN,
    INT64_MIN + 1,
    INT64_MIN + 2,
    INT64_MIN + 3,
    -4611686018427387904LL, /* -2^62 */
    -4611686018427387903LL, /* -(2^62 - 1) */
    -3037000500LL,
    -3037000499LL,
    -3,
    -2,
    -1,
    0,
    1,
    2,
    3,
    3037000499LL,
    3037000500LL,
    4611686018427387903LL,  /* 2^62 - 1 */
    4611686018427387904LL,  /* 2^62 */
    INT64_MAX - 3,
    INT64_MAX - 2,
    INT64_MAX - 1,
    INT64_MAX,
};
#define NVALUES ((int)(sizeof(VALUES) / sizeof(VALUES[0])))
#define NPAIRS (NVALUES * NVALUES)

enum Op {
    OP_ADD,
    OP_SUB,
    OP_MUL,
    OP_WRAP_ADD,
    OP_WRAP_SUB,
    OP_WRAP_MUL,
    OP_SAT_ADD,
    OP_SAT_SUB,
    OP_SAT_MUL,
    OP_DIV,
    OP_REM,
};
#define NOPS 11

static const char *OP_NAMES[NOPS] = {
    "add", "sub", "mul",
    "wrapping_add", "wrapping_sub", "wrapping_mul",
    "saturating_add", "saturating_sub", "saturating_mul",
    "div", "rem",
};

static int64_t apply_op(enum Op op, int64_t a, int64_t b) {
    switch (op) {
        case OP_ADD: return q_add_i(a, b, HARNESS_LINE);
        case OP_SUB: return q_sub_i(a, b, HARNESS_LINE);
        case OP_MUL: return q_mul_i(a, b, HARNESS_LINE);
        case OP_WRAP_ADD: return q_wrapping_add_i(a, b);
        case OP_WRAP_SUB: return q_wrapping_sub_i(a, b);
        case OP_WRAP_MUL: return q_wrapping_mul_i(a, b);
        case OP_SAT_ADD: return q_saturating_add_i(a, b);
        case OP_SAT_SUB: return q_saturating_sub_i(a, b);
        case OP_SAT_MUL: return q_saturating_mul_i(a, b);
        case OP_DIV: return q_div_i(a, b, HARNESS_LINE);
        case OP_REM: return q_rem_i(a, b, HARNESS_LINE);
    }
    return 0;
}

enum ExpectKind { EXP_VALUE, EXP_OVERFLOW, EXP_DIVZERO };
struct Expected {
    enum ExpectKind kind;
    int64_t value;
};

static struct Expected expected_op(enum Op op, int64_t a, int64_t b) {
    struct Expected e = { EXP_VALUE, 0 };
    __int128 p;
    switch (op) {
        case OP_ADD:
            p = (__int128)a + (__int128)b;
            if (p > INT64_MAX || p < INT64_MIN) { e.kind = EXP_OVERFLOW; e.value = 0; }
            else e.value = (int64_t)p;
            return e;
        case OP_SUB:
            p = (__int128)a - (__int128)b;
            if (p > INT64_MAX || p < INT64_MIN) { e.kind = EXP_OVERFLOW; e.value = 0; }
            else e.value = (int64_t)p;
            return e;
        case OP_MUL:
            p = (__int128)a * (__int128)b;
            if (p > INT64_MAX || p < INT64_MIN) { e.kind = EXP_OVERFLOW; e.value = 0; }
            else e.value = (int64_t)p;
            return e;
        case OP_WRAP_ADD:
            e.value = (int64_t)((uint64_t)a + (uint64_t)b);
            return e;
        case OP_WRAP_SUB:
            e.value = (int64_t)((uint64_t)a - (uint64_t)b);
            return e;
        case OP_WRAP_MUL:
            e.value = (int64_t)((uint64_t)a * (uint64_t)b);
            return e;
        case OP_SAT_ADD:
            p = (__int128)a + (__int128)b;
            e.value = p > INT64_MAX ? INT64_MAX : (p < INT64_MIN ? INT64_MIN : (int64_t)p);
            return e;
        case OP_SAT_SUB:
            p = (__int128)a - (__int128)b;
            e.value = p > INT64_MAX ? INT64_MAX : (p < INT64_MIN ? INT64_MIN : (int64_t)p);
            return e;
        case OP_SAT_MUL:
            p = (__int128)a * (__int128)b;
            e.value = p > INT64_MAX ? INT64_MAX : (p < INT64_MIN ? INT64_MIN : (int64_t)p);
            return e;
        case OP_DIV:
            if (b == 0) { e.kind = EXP_DIVZERO; return e; }
            if (a == INT64_MIN && b == -1) { e.kind = EXP_OVERFLOW; return e; }
            e.value = a / b;
            return e;
        case OP_REM:
            if (b == 0) { e.kind = EXP_DIVZERO; return e; }
            if (a == INT64_MIN && b == -1) { e.kind = EXP_OVERFLOW; return e; }
            e.value = a % b;
            return e;
    }
    return e;
}

/* 0 = not run, 'V' = value, 'O' = integer overflow panic,
   'D' = division-by-zero panic, 'E' = unexpected/bad. */
static char result_kind[NOPS][NPAIRS];
static int64_t result_value[NOPS][NPAIRS];
static char result_detail[NOPS][NPAIRS][256];

/* The real runtime panic path calls abort(). It is linked with --wrap=abort so
 * this wrapper can return control to the harness without generating a core
 * dump per case. The runtime still formats and prints its real message to
 * stderr, which is captured per call. */
static sigjmp_buf panic_env;
static volatile sig_atomic_t panic_expected_jump;

void __wrap_abort(void) {
    siglongjmp(panic_env, 1);
}

static void copy_trimmed(char *dst, size_t cap, const char *src) {
    size_t i = 0;
    while (src[i] && src[i] != '\n' && src[i] != '\r' && i + 1 < cap) {
        dst[i] = src[i];
        i++;
    }
    dst[i] = 0;
}

static void run_case(enum Op op, int n) {
    int64_t a = VALUES[n / NVALUES], b = VALUES[n % NVALUES];
    char tmpname[] = "/tmp/quill_panic_XXXXXX";
    int tmpfd = mkstemp(tmpname);
    if (tmpfd < 0) {
        result_kind[op][n] = 'E';
        snprintf(result_detail[op][n], sizeof result_detail[op][n],
                 "mkstemp failed: %s", strerror(errno));
        return;
    }
    unlink(tmpname);
    int saved_err = dup(STDERR_FILENO);
    if (saved_err < 0) {
        close(tmpfd);
        result_kind[op][n] = 'E';
        snprintf(result_detail[op][n], sizeof result_detail[op][n],
                 "dup failed: %s", strerror(errno));
        return;
    }
    fflush(stderr);
    dup2(tmpfd, STDERR_FILENO);
    panic_expected_jump = 0;
    int64_t r = 0;
    if (sigsetjmp(panic_env, 1) == 0) {
        r = apply_op(op, a, b);
    } else {
        panic_expected_jump = 1;
    }
    fflush(stderr);
    dup2(saved_err, STDERR_FILENO);
    close(saved_err);

    char errbuf[1024] = {0};
    if (lseek(tmpfd, 0, SEEK_SET) >= 0) {
        ssize_t got = read(tmpfd, errbuf, sizeof errbuf - 1);
        if (got > 0) errbuf[got] = 0;
    }
    close(tmpfd);

    if (!panic_expected_jump) {
        result_kind[op][n] = 'V';
        result_value[op][n] = r;
        return;
    }
    result_kind[op][n] = 'E';
    char linebuf[64];
    snprintf(linebuf, sizeof linebuf, "line %d)", HARNESS_LINE);
    if (!strstr(errbuf, linebuf)) {
        copy_trimmed(result_detail[op][n], sizeof result_detail[op][n],
                     errbuf[0] ? errbuf : "abort without panic message");
    } else if (strstr(errbuf, "integer overflow")) {
        result_kind[op][n] = 'O';
    } else if (strstr(errbuf, "division by zero")) {
        result_kind[op][n] = 'D';
    } else {
        copy_trimmed(result_detail[op][n], sizeof result_detail[op][n], errbuf);
    }
}

int main(void) {
    int failures = 0;
    int cases = 0;
    memset(result_kind, 0, sizeof result_kind);
    for (int op = 0; op < NOPS; op++)
        for (int n = 0; n < NPAIRS; n++) run_case((enum Op)op, n);

    for (int op = 0; op < NOPS; op++) {
        for (int n = 0; n < NPAIRS; n++) {
            int64_t a = VALUES[n / NVALUES], b = VALUES[n % NVALUES];
            struct Expected exp = expected_op((enum Op)op, a, b);
            char kind = result_kind[op][n];
            int64_t val = result_value[op][n];
            int ok = 1;
            if (kind == 'V') {
                if (exp.kind != EXP_VALUE || val != exp.value) ok = 0;
            } else if (kind == 'O') {
                if (exp.kind != EXP_OVERFLOW) ok = 0;
            } else if (kind == 'D') {
                if (exp.kind != EXP_DIVZERO) ok = 0;
            } else {
                ok = 0;
            }
            cases++;
            if (!ok) {
                failures++;
                const char *want = exp.kind == EXP_VALUE ? "value" :
                                   (exp.kind == EXP_OVERFLOW ? "panic:integer overflow" : "panic:division by zero");
                const char *got = kind == 'V' ? "value" :
                                  (kind == 'O' ? "panic:integer overflow" :
                                   (kind == 'D' ? "panic:division by zero" :
                                    (kind == 'E' ? result_detail[op][n] : "missing")));
                fprintf(stderr, "MISMATCH %s %lld %lld: expected %s", OP_NAMES[op],
                        (long long)a, (long long)b, want);
                if (exp.kind == EXP_VALUE) fprintf(stderr, " %lld", (long long)exp.value);
                fprintf(stderr, ", got %s", got);
                if (kind == 'V') fprintf(stderr, " %lld", (long long)val);
                fprintf(stderr, "\n");
                printf("%s %lld %lld = ERROR\n", OP_NAMES[op], (long long)a, (long long)b);
            } else if (kind == 'V') {
                printf("%s %lld %lld = %lld\n", OP_NAMES[op], (long long)a, (long long)b, (long long)val);
            } else if (kind == 'O') {
                printf("%s %lld %lld = panic:integer overflow\n", OP_NAMES[op], (long long)a, (long long)b);
            } else if (kind == 'D') {
                printf("%s %lld %lld = panic:division by zero\n", OP_NAMES[op], (long long)a, (long long)b);
            }
        }
    }
    fprintf(stderr, "coverage: %d values x %d values x %d ops = %d cases (checked add/sub/mul: %d)\n",
            NVALUES, NVALUES, NOPS, cases, 3 * NVALUES * NVALUES);
    if (failures) {
        fprintf(stderr, "FAIL: %d mismatches\n", failures);
        return 1;
    }
    return 0;
}

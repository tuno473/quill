/* Quill runtime: refcounted strings, arrays, maps, IO, cross-platform. */
#ifndef QUILL_RT_H
#define QUILL_RT_H

#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>

#ifdef _WIN32
#define QUILL_EXPORT __declspec(dllexport)
#define QUILL_NORETURN __declspec(noreturn)
#define QUILL_COLD QUILL_NORETURN
#define QUILL_NOIPA
#define QUILL_UNLIKELY(x) (x)
#else
#define QUILL_EXPORT __attribute__((visibility("default")))
#define QUILL_NORETURN __attribute__((noreturn))
#if defined(__GNUC__) || defined(__clang__)
#define QUILL_COLD __attribute__((cold, noinline, noreturn))
#if defined(__GNUC__) && !defined(__clang__)
#define QUILL_NOIPA __attribute__((noipa))
#else
#define QUILL_NOIPA
#endif
#define QUILL_UNLIKELY(x) __builtin_expect(!!(x), 0)
#else
#define QUILL_COLD QUILL_NORETURN
#define QUILL_UNLIKELY(x) (x)
#endif
#endif

/* ---------- unit ---------- */
/* One-byte unit value: avoids C `void` in generic positions (Option[()], Result[(), E]). */
typedef struct { uint8_t _0; } QUnit;
#define Q_UNIT ((QUnit){0})

/* ---------- strings ---------- */
#define Q_RC_IMMORTAL INT64_MAX

typedef struct QStrHdr {
    int64_t rc;
    int64_t len;
    int64_t cap; /* allocated bytes in data (excluding the terminator) */
    char data[];
} *QStr;

extern QStr q_empty_str;
QUILL_EXPORT QStr q_str_new(const char *data, int64_t len);
QUILL_EXPORT QStr q_str_lit(const char *data, int64_t len);
QUILL_EXPORT QStr q_str_retain(QStr s);
QUILL_EXPORT void q_str_release(QStr s);
QUILL_EXPORT QStr q_str_concat(QStr a, QStr b);
/* Append amortized in place when `a` is uniquely owned; otherwise return a new string.
   Contract: if the result differs from `a`, the caller still owns `a` and must release it;
   if it is equal, `a` was grown in place and must not be released separately. */
QUILL_EXPORT QStr q_str_append(QStr a, QStr b);
QUILL_EXPORT QStr q_str_append_move(QStr a, QStr b);
QUILL_EXPORT QStr q_str_slice(QStr s, int64_t start, int64_t end);
QUILL_EXPORT int64_t q_str_cmp(QStr a, QStr b);
QUILL_EXPORT bool q_str_eq(QStr a, QStr b);
QUILL_EXPORT int64_t q_str_find(QStr s, QStr needle);
QUILL_EXPORT bool q_str_starts(QStr s, QStr p);
QUILL_EXPORT bool q_str_ends(QStr s, QStr p);
QUILL_EXPORT QStr q_str_trim(QStr s);
QUILL_EXPORT QStr q_str_trim_start(QStr s);
QUILL_EXPORT QStr q_str_trim_end(QStr s);
QUILL_EXPORT QStr q_str_upper(QStr s);
QUILL_EXPORT QStr q_str_lower(QStr s);
QUILL_EXPORT QStr q_str_replace(QStr s, QStr from, QStr to);
QUILL_EXPORT QStr q_str_repeat(QStr s, int64_t n);
QUILL_EXPORT QStr q_str_char(QStr s, int64_t i);
QUILL_EXPORT int64_t q_str_char_len(QStr s);
QUILL_EXPORT QStr q_bool_to_str(bool v);
QUILL_EXPORT QStr q_int_to_str(int64_t v);
QUILL_EXPORT QStr q_float_to_str(double v);
QUILL_EXPORT int64_t q_str_to_int(QStr s, bool *ok);
QUILL_EXPORT double q_str_to_float(QStr s, bool *ok);
QUILL_EXPORT QStr q_str_join(QStr sep, void **items, int64_t n);

/* ---------- arrays ---------- */
enum { QK_PLAIN = 0, QK_STR = 1, QK_ARR = 2, QK_MAP = 3, QK_JSON = 4 };

/* Opt-in indirect cycle guard for built-in QArr/QMap values. Disabled by
   default: the normal path pays only one predictable branch per insertion.
   When enabled, inserting a container that already reaches the destination
   (directly or through nested QArr/QMap values) panics with "cycle:". User
   hooks and structs remain opaque, like the language-level contract. */
QUILL_EXPORT void q_cycle_check_set(bool enabled);

/* Optional element hooks for user-defined types, set by generated code. */
typedef void (*QDropFn)(void *);
typedef void *(*QRetainFn)(void *);
typedef uint64_t (*QHashFn)(const void *);
typedef bool (*QEqFn)(const void *, const void *);

typedef struct QArr {
    int64_t rc;
    int64_t len;
    int64_t cap;
    int64_t esz;
    int32_t kind;
    QDropFn drop;
    QRetainFn retain;
    void *data;
} QArr;

QUILL_EXPORT QArr *q_arr_new(int64_t esz, int32_t kind);
/* Custom hooks must be installed as a pair (both NULL or both non-NULL);
   an unpaired drop/retain hook panics rather than causing double frees or
   leaks on shallow copies. */
QUILL_EXPORT void q_arr_set_hooks(QArr *a, QDropFn drop, QRetainFn retain);
QUILL_EXPORT QArr *q_arr_retain(QArr *a);
/* Release is iterative (per-thread worklist shared with q_map_release), so
   deeply nested containers and generated struct drop hooks cannot overflow
   the C stack during destruction. */
QUILL_EXPORT void q_arr_release(QArr *a);
QUILL_EXPORT void q_arr_push_raw(QArr *a, const void *elem);
QUILL_EXPORT void q_arr_reserve(QArr *a, int64_t n);
QUILL_EXPORT void q_arr_pop_raw(QArr *a, void *out);
QUILL_EXPORT void q_arr_set_raw(QArr *a, int64_t i, const void *elem, bool retain_new);
QUILL_EXPORT void q_arr_get_raw(QArr *a, int64_t i, void *out);
QUILL_EXPORT void q_arr_clear(QArr *a);
QUILL_EXPORT void q_arr_sort_raw(QArr *a, int (*cmp)(const void *, const void *));
QUILL_EXPORT QArr *q_arr_copy(QArr *a);

static inline void *q_arr_at_raw(QArr *a, int64_t i) {
    if (!a) {
        fprintf(stderr, "quill panic: index %lld out of bounds (len 0)\n",
                (long long)i);
        abort();
    }
    if (i < 0) i += a->len;
    if (QUILL_UNLIKELY(i < 0 || i >= a->len)) {
        fprintf(stderr, "quill panic: index %lld out of bounds (len %lld)\n",
                (long long)i, (long long)a->len);
        abort();
    }
    return (char *)a->data + i * a->esz;
}
QUILL_EXPORT QArr *q_arr_slice(QArr *a, int64_t start, int64_t end);
static inline QStr q_arr_at_str(QArr *a, int64_t i) {
    return *(QStr *)q_arr_at_raw(a, i);
}
static inline QArr *q_arr_at_arr(QArr *a, int64_t i) {
    return *(QArr **)q_arr_at_raw(a, i);
}

/* typed inline helpers emitted into every program for speed */
static inline void q_push_str(QArr *a, QStr s) {
    QStr t = q_str_retain(s);
    q_arr_push_raw(a, &t);
}
static inline void q_push_arr(QArr *a, QArr *b) {
    QArr *t = q_arr_retain(b);
    q_arr_push_raw(a, &t);
}

/* ---------- maps ---------- */
typedef struct QMap QMap;
QUILL_EXPORT QMap *q_map_new(int64_t esz, int32_t kkind, int32_t vkind);
QUILL_EXPORT QMap *q_map_new2(int64_t ksz, int64_t vsz, int32_t kkind, int32_t vkind);
/* Like q_arr_set_hooks, drop and retain must be a pair. */
QUILL_EXPORT void q_map_set_hooks(QMap *m, QDropFn drop, QRetainFn retain);
QUILL_EXPORT void q_map_set_key_hooks(QMap *m, QHashFn hash, QEqFn eq, QDropFn drop, QRetainFn retain);
QUILL_EXPORT void q_map_reserve(QMap *m, int64_t n);

/* Hash/equality helpers used by generated key hooks. */
QUILL_EXPORT uint64_t q_hash_mix(uint64_t h, uint64_t v);
QUILL_EXPORT uint64_t q_hash_i64(int64_t v);
QUILL_EXPORT uint64_t q_hash_f64(double v);
QUILL_EXPORT uint64_t q_hash_bool(bool v);
QUILL_EXPORT uint64_t q_hash_str(QStr s);
QUILL_EXPORT bool q_eq_i64(int64_t a, int64_t b);
QUILL_EXPORT bool q_eq_f64(double a, double b);
QUILL_EXPORT bool q_eq_bool(bool a, bool b);
QUILL_EXPORT bool q_eq_str(QStr a, QStr b);
QUILL_EXPORT QMap *q_map_retain(QMap *m);
/* Iterative release, sharing the dropped-container worklist with
   q_arr_release. */
QUILL_EXPORT void q_map_release(QMap *m);
QUILL_EXPORT bool q_map_get_raw(QMap *m, const void *key, void *out);
QUILL_EXPORT bool q_map_has_raw(QMap *m, const void *key);
QUILL_EXPORT void q_map_set_raw(QMap *m, const void *key, const void *val);
QUILL_EXPORT bool q_map_del_raw(QMap *m, const void *key);
QUILL_EXPORT void q_map_set_ii(QMap *m, int64_t key, int64_t val);
QUILL_EXPORT bool q_map_get_ii(QMap *m, int64_t key, int64_t *out);
QUILL_EXPORT bool q_map_has_ii(QMap *m, int64_t key);
QUILL_EXPORT bool q_map_del_ii(QMap *m, int64_t key);
QUILL_EXPORT int64_t q_map_len(QMap *m);
QUILL_EXPORT void q_map_key_at(QMap *m, int64_t i, void *out);
QUILL_EXPORT void q_map_val_at(QMap *m, int64_t i, void *out);
QUILL_EXPORT void q_map_keys_into(QMap *m, QArr *out);
QUILL_EXPORT void q_map_vals_into(QMap *m, QArr *out);
QUILL_EXPORT void q_map_clear(QMap *m);

static inline bool q_map_get_str(QMap *m, QStr k, void *out) { return q_map_get_raw(m, &k, out); }
static inline void q_map_set_str(QMap *m, QStr k, const void *v) { q_map_set_raw(m, &k, v); }
static inline bool q_map_get_int(QMap *m, int64_t k, void *out) { return q_map_get_raw(m, &k, out); }
static inline void q_map_set_int(QMap *m, int64_t k, const void *v) { q_map_set_raw(m, &k, v); }

/* ---------- IO and system ---------- */
QUILL_EXPORT void q_print_str(QStr s);
QUILL_EXPORT void q_print_int(int64_t v);
QUILL_EXPORT void q_print_float(double v);
QUILL_EXPORT void q_print_bool(bool v);
QUILL_EXPORT void q_println(void);
QUILL_EXPORT void q_eprint_str(QStr s);
QUILL_EXPORT void q_eprint_int(int64_t v);
QUILL_EXPORT void q_eprint_float(double v);
QUILL_EXPORT void q_eprint_bool(bool v);
QUILL_EXPORT void q_eprintln(void);
QUILL_EXPORT QStr q_read_line(void);
QUILL_EXPORT QStr q_read_file(QStr path, bool *ok);
/* Fallible read: on success returns an owned string and sets *err = NULL;
   on failure returns q_empty_str and sets *err to an owned message. */
QUILL_EXPORT QStr q_try_read_file(QStr path, QStr *err);
QUILL_EXPORT bool q_write_file(QStr path, QStr data);
/* Atomically replaces path with data: writes a unique temporary file in the
   same directory, flushes it and renames it over path. Concurrent readers see
   either the old or the new complete contents, never a partial file. This is
   not a read-modify-write lock: concurrent writers still race and the last
   rename wins. A path with an embedded NUL, an empty path/basename, or a
   symbolic link (reparse point on Windows) as the destination is rejected.
   On POSIX the temporary file is created 0600 in the parent directory and all
   operations use that directory fd (openat/fstatat/renameat/unlinkat/fsync).
   An existing destination's permission bits are preserved and its ownership
   is restored when permitted; a new destination keeps 0600 if the umask
   cannot be queried without racing, or on Linux is given 0666 & ~umask by
   reading /proc/self/status. The parent directory is fsynced after rename.
   On Windows a 0600-equivalent temp file is used and ReplaceFile/MoveFileEx
   replace the destination: replacement can fail if another handle holds the
   destination open, so the POSIX durability and always-replace guarantees are
   not identical there. */
QUILL_EXPORT bool q_write_file_atomic(QStr path, QStr data);
QUILL_EXPORT QStr q_getenv(QStr name);
QUILL_EXPORT void q_exit(int64_t code);
QUILL_EXPORT QUILL_COLD void q_panic(QStr msg, int64_t line);
QUILL_EXPORT QUILL_COLD void q_panic_c(const char *msg, int64_t line);
/* Arithmetic panic used by inline checked operators. It is deliberately not
   cold/inlineable (noipa under GCC): letting GCC see the cold noreturn callee
   makes it insert a loop-carried flag test in every hot arithmetic loop. */
QUILL_EXPORT QUILL_NOIPA QUILL_NORETURN void q_panic_arith(const char *msg, int64_t line);
QUILL_EXPORT int64_t q_clock_ms(void);
/* Deterministic per-thread PRNG: returns a value in [lo, hi); returns lo when
   hi <= lo. The main thread's sequence is fixed. Threads created with
   q_thread_spawn get a deterministic seed derived from their spawner and
   spawn order, so different workers do not repeat the same sequence and no
   global lock is needed. Threads created outside q_thread_spawn (e.g. raw
   pthreads) start from the same default sequence. Not cryptographic. */
QUILL_EXPORT int64_t q_random_i64(int64_t lo, int64_t hi);
QUILL_EXPORT QStr q_float_fmt(double v, int64_t decimals);

typedef struct QArgs { int64_t argc; QStr *argv; } QArgs;
QUILL_EXPORT QArgs q_args(int argc, char **argv);
QUILL_EXPORT void q_args_init(int argc, char **argv);
QUILL_EXPORT QArr *q_args_arr(void);
QUILL_EXPORT QArr *q_str_split(QStr s, QStr sep);
QUILL_EXPORT QArr *q_str_chars(QStr s);
QUILL_EXPORT QStr q_str_join_arr(QStr sep, QArr *a);
QUILL_EXPORT void q_arr_remove_raw(QArr *a, int64_t i, void *out);
QUILL_EXPORT void q_arr_insert_raw(QArr *a, int64_t i, const void *elem);

/* ---------- json ---------- */
/* Ownership: q_json_obj_set consumes `val` and retains `key` (the caller
   keeps its reference to `key`); q_json_arr_push transfers `val` without
   consuming its own reference (the array owns it afterwards). Both reject
   direct and indirect cycles in every build mode (never compiled out). */
typedef struct QJson QJson;
enum { QJ_NULL = 0, QJ_BOOL = 1, QJ_INT = 2, QJ_FLOAT = 3, QJ_STR = 4, QJ_ARR = 5, QJ_OBJ = 6 };
QUILL_EXPORT QJson *q_json_new(int32_t kind);
QUILL_EXPORT QJson *q_json_retain(QJson *j);
QUILL_EXPORT void q_json_release(QJson *j);
QUILL_EXPORT QJson *q_json_nullv(void);
QUILL_EXPORT QJson *q_json_boolv(bool v);
QUILL_EXPORT QJson *q_json_intv(int64_t v);
QUILL_EXPORT QJson *q_json_floatv(double v);
QUILL_EXPORT QJson *q_json_strv(QStr v);
QUILL_EXPORT QJson *q_json_arrv(void);
QUILL_EXPORT QJson *q_json_objv(void);
QUILL_EXPORT QJson *q_json_parse(QStr s);
/* Recoverable parse: on success returns the owned value and sets *err = NULL;
   on failure returns NULL and sets *err to an owned message. */
QUILL_EXPORT QJson *q_json_try_parse(QStr s, QStr *err);
/* Grammar, Unicode and depth validation: checks JSON grammar, rejects
   ill-formed UTF-8 and unpaired \u surrogate escapes, and enforces the same
   400-level nesting limit as q_json_try_parse/q_json_parse. It does not
   enforce the parser's numeric limits (number length, integer/float range).
   For untrusted input that will be parsed, use q_json_try_parse instead. */
QUILL_EXPORT bool q_json_is_valid(QStr s);
/* Values parsed or validated from text are limited to 400 levels of nesting.
   q_json_stringify applies the same limit and panics on deeper trees (which
   can only be built programmatically). q_json_release is iterative and does
   not recurse, so releasing a deep tree cannot overflow the stack. */
QUILL_EXPORT QStr q_json_stringify(QJson *j, bool pretty);
QUILL_EXPORT int32_t q_json_kind(QJson *j);
QUILL_EXPORT bool q_json_is_null(QJson *j);
QUILL_EXPORT int64_t q_json_as_int(QJson *j);
QUILL_EXPORT double q_json_as_float(QJson *j);
QUILL_EXPORT bool q_json_as_bool(QJson *j);
QUILL_EXPORT QStr q_json_as_str(QJson *j);
QUILL_EXPORT QJson *q_json_get(QJson *j, QStr key);
QUILL_EXPORT bool q_json_has(QJson *j, QStr key);
QUILL_EXPORT QJson *q_json_at(QJson *j, int64_t i);
QUILL_EXPORT int64_t q_json_len(QJson *j);
QUILL_EXPORT void q_json_obj_set(QJson *j, QStr key, QJson *val);
QUILL_EXPORT void q_json_arr_push(QJson *j, QJson *val);
QUILL_EXPORT QStr q_json_kind_name(QJson *j);

/* ---------- fs / os / time helpers ---------- */
QUILL_EXPORT bool q_fs_exists(QStr path);
QUILL_EXPORT bool q_fs_is_dir(QStr path);
/* Does not follow the final component: true only for a symbolic link
   (or, on Windows, a reparse point). */
QUILL_EXPORT bool q_fs_is_symlink(QStr path);
QUILL_EXPORT bool q_fs_remove(QStr path);
QUILL_EXPORT bool q_fs_mkdir(QStr path);
QUILL_EXPORT QArr *q_fs_list_dir(QStr path);
QUILL_EXPORT bool q_fs_append(QStr path, QStr data);
QUILL_EXPORT QStr q_os_cwd(void);
QUILL_EXPORT QStr q_os_platform(void);
QUILL_EXPORT void q_sleep_ms(int64_t ms);
QUILL_EXPORT int64_t q_now_unix(void);

/* ---------- threads / net ---------- */
/* Threads: spawn runs a nullary unit function on an OS thread and returns an
   opaque handle (>0) or -1 on failure. join blocks until completion, frees the
   thread, and consumes the handle: invalid or already-joined handles are
   ignored, so a repeated join is a safe no-op. A thread joining its own handle
   is also a no-op (it does not consume the slot and never deadlocks).
   Concurrent joins of the same handle are supported: one caller performs the
   OS join while the others wait until it completes. */
QUILL_EXPORT int64_t q_thread_spawn(QUnit (*fn)(void));
QUILL_EXPORT void q_thread_join(int64_t handle);
/* Sockets: file descriptors are int64_t; negative results mean failure.
   Descriptors are created close-on-exec on POSIX and non-inheritable on
   Windows, and Apple sockets disable SIGPIPE via SO_NOSIGPIPE. send retries
   on EINTR and sends in chunks (at most INT_MAX bytes per OS call), so
   payloads larger than 2 GiB are not truncated. */
QUILL_EXPORT int64_t q_tcp_connect(QStr host, int64_t port);
/* Connect with a bounded wait (milliseconds); negative timeout falls back to
   q_tcp_connect. Returns a connected socket or -1 on error/timeout. */
QUILL_EXPORT int64_t q_tcp_connect_timeout(QStr host, int64_t port, int64_t timeout_ms);
QUILL_EXPORT int64_t q_tcp_listen(int64_t port);
/* Like q_tcp_listen, but safe to call from several worker threads in one
   process: on POSIX they share one listening socket (dup of the same kernel
   queue), so accept() balances connections across workers. Not a
   multi-process listener: a second process binding the same port fails.
   Windows currently has no SO_REUSEPORT/cache equivalent: each call creates
   its own listening socket with SO_REUSEADDR, so the multi-process exclusion
   and single-queue behavior are only guaranteed on POSIX. */
QUILL_EXPORT int64_t q_tcp_listen_shared(int64_t port);
/* Socket calls taking fd reject negative values and, on POSIX, values above
   INT_MAX (they would truncate to int and alias another descriptor) without
   touching any descriptor. */
QUILL_EXPORT int64_t q_net_accept(int64_t listen_fd);
QUILL_EXPORT int64_t q_net_send(int64_t fd, QStr data);
QUILL_EXPORT QStr q_net_recv(int64_t fd, int64_t max_bytes);
/* Recoverable receive: on data returns the bytes and *err = NULL; on orderly
   close returns q_empty_str and *err = NULL; on timeout *err = "timeout"; on
   other errors *err is an owned "recv failed: ..." string. Allocates up to
   max_bytes per call (clamped to 1 GiB); allocation failure reports "out of
   memory" via *err. */
QUILL_EXPORT QStr q_net_try_recv(int64_t fd, int64_t max_bytes, QStr *err);
/* Nonblocking helpers for event-loop style servers. q_net_set_nonblocking
   toggles O_NONBLOCK (Winsock FIONBIO on Windows) and returns false for an
   invalid descriptor or failed fcntl/ioctlsocket call. */
QUILL_EXPORT bool q_net_set_nonblocking(int64_t fd, bool on);
/* One nonblocking send call (MSG_NOSIGNAL where available), retrying EINTR.
   Empty data on a valid fd returns 0 with *err = NULL. On success returns
   bytes sent (1..INT_MAX, possibly partial) with *err = NULL. On
   EAGAIN/EWOULDBLOCK/ETIMEDOUT (Winsock equivalent on Windows) *err is the
   owned string "timeout"; invalid fd/data yields "invalid argument"; n == 0
   or any other error yields an owned "send failed..." message. */
QUILL_EXPORT int64_t q_net_try_send(int64_t fd, QStr data, QStr *err);
/* Level-triggered poll over a QArr of int64_t descriptors (QK_PLAIN, esz 8).
   Returns a new QArr of int64_t containing input fds ready for reading
   (POLLIN/POLLHUP/POLLERR) or writing (POLLOUT/POLLHUP/POLLERR) in input
   order, preserving duplicates. Negative/invalid descriptors and POLLNVAL
   results are skipped. Missing, empty or mis-sized input returns an empty
   array without blocking. timeout_ms < 0 waits indefinitely, 0 polls without
   blocking, and large positive timeouts are clamped to INT_MAX. POSIX poll()
   EINTR is retried up to 16 times within the original deadline, then returns
   an empty array. Windows uses WSAPoll when the headers provide it, otherwise
   a bounded select() whose fd_sets never exceed FD_SETSIZE entries (fds that
   do not fit are skipped). */
QUILL_EXPORT QArr *q_net_poll_read(QArr *fds, int64_t timeout_ms);
QUILL_EXPORT QArr *q_net_poll_write(QArr *fds, int64_t timeout_ms);
/* Set SO_RCVTIMEO/SO_SNDTIMEO (ms <= 0 disables the timeout). */
QUILL_EXPORT bool q_net_set_timeout(int64_t fd, int64_t ms);
/* how: 0 = read, 1 = write, 2 = both. Returns false on invalid fd/mode. */
QUILL_EXPORT bool q_net_shutdown(int64_t fd, int64_t how);
QUILL_EXPORT void q_net_close(int64_t fd);

#endif

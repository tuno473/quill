/* Quill runtime implementation. */
#if !defined(_WIN32)
/* _GNU_SOURCE exposes SO_REUSEPORT (and keeps POSIX.1-2008 declarations) on
   glibc; without it -std=c11 + _POSIX_C_SOURCE hides the socket option. */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#define _POSIX_C_SOURCE 200809L
#endif
#include "quill_rt.h"
#include <errno.h>
#include <limits.h>
#include <math.h>
#include <stdatomic.h>
#include <string.h>
#include <time.h>
#if defined(_WIN32)
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <fcntl.h>
typedef SOCKET q_sock_t;
#define Q_INVALID_SOCK INVALID_SOCKET
#define Q_CLOSE_SOCK closesocket
#else
#include <pthread.h>
#include <sys/types.h>
/* glibc 2.32+ flips this flag to false before the first pthread_create and
   never restores it, so plain refcount ops are race-free only while it is
   true. Other C libraries keep the atomic path. */
#if defined(__GLIBC__) && (__GLIBC__ > 2 || (__GLIBC__ == 2 && __GLIBC_MINOR__ >= 32))
#include <sys/single_threaded.h>
#define Q_GLIBC_SINGLE_THREADED 1
#endif
#include <sys/socket.h>
#include <sys/select.h>
#include <poll.h>
#include <fcntl.h>
#include <netdb.h>
#include <unistd.h>
#if defined(__linux__)
#include <sys/mman.h>
#endif
#include <netinet/in.h>
#include <arpa/inet.h>
typedef int q_sock_t;
#define Q_INVALID_SOCK (-1)
#define Q_CLOSE_SOCK close
#endif
#if defined(__SSE2__)
#include <emmintrin.h>
#endif

/* Runtime pools (QStr/QMap/QJson free lists) are per-thread. Each thread owns
   a bounded cache of recently freed blocks and touches it without any lock,
   so allocation-heavy workloads scale with the number of workers. A thread
   registers its cache with an OS thread-exit destructor (pthread key on
   POSIX, FLS on Windows) so the cached blocks are returned to the allocator
   when the thread ends, including threads created outside q_thread_spawn. */
#if defined(_MSC_VER)
#define Q_THREAD_LOCAL __declspec(thread)
#else
#define Q_THREAD_LOCAL _Thread_local
#endif

#if defined(__GNUC__) || defined(__clang__)
#define Q_NOINLINE __attribute__((noinline))
#elif defined(_MSC_VER)
#define Q_NOINLINE __declspec(noinline)
#else
#define Q_NOINLINE
#endif

#if defined(__GNUC__) || defined(__clang__)
#define Q_ALWAYS_INLINE static inline __attribute__((always_inline))
#else
#define Q_ALWAYS_INLINE static inline
#endif

Q_ALWAYS_INLINE int q_ctz32(unsigned x) {
#if defined(__GNUC__) || defined(__clang__)
    return __builtin_ctz(x);
#else
    int n = 0;
    while ((x & 1u) == 0u) { x >>= 1; n++; }
    return n;
#endif
}

/* Copy `n` non-overlapping bytes. Short runs become fixed-size moves so
   split/join/replace avoid a variable-length libc memcpy call per piece. */
Q_ALWAYS_INLINE void q_copy_nc(char *dst, const char *src, int64_t n) {
    if (n <= 0) return;
    if (n >= 32) {
        memcpy(dst, src, (size_t)n);
        return;
    }
    if (n >= 16) {
        if (n == 16) {
            char a[16];
            memcpy(a, src, 16);
            memcpy(dst, a, 16);
        } else {
            char a[16], b[16];
            memcpy(a, src, 16);
            memcpy(b, src + n - 16, 16);
            memcpy(dst, a, 16);
            memcpy(dst + n - 16, b, 16);
        }
    } else if (n >= 8) {
        if (n == 8) {
            char a[8];
            memcpy(a, src, 8);
            memcpy(dst, a, 8);
        } else {
            char a[8], b[8];
            memcpy(a, src, 8);
            memcpy(b, src + n - 8, 8);
            memcpy(dst, a, 8);
            memcpy(dst + n - 8, b, 8);
        }
    } else if (n >= 4) {
        if (n == 4) {
            char a[4];
            memcpy(a, src, 4);
            memcpy(dst, a, 4);
        } else {
            char a[4], b[4];
            memcpy(a, src, 4);
            memcpy(b, src + n - 4, 4);
            memcpy(dst, a, 4);
            memcpy(dst + n - 4, b, 4);
        }
    } else if (n >= 2) {
        char a = src[0], b = src[1], c = src[n - 1];
        dst[0] = a; dst[1] = b; dst[n - 1] = c;
    } else {
        dst[0] = src[0];
    }
}

#define Q_STR_POOL_CLASSES 9
#define Q_MAP16_POOL_MAX 128
#define Q_ARR_POOL_MAX 128
#define Q_ARR8_POOL_MAX 256
#define Q_JOBJ_POOL_MAX 256
#define Q_JARR_POOL_MAX 256
struct QMap;
struct QJson;
QUILL_EXPORT void *q_map_retain_void(void *m);
QUILL_EXPORT void q_map_release_void(void *m);

#define Q_STR_INTERN_SLOTS 128
#define Q_STR_INTERN_CAP 64
#define Q_STR_INTERN_MAX_LEN 4
typedef struct QPoolTLS {
    QStr str_pool[Q_STR_POOL_CLASSES];
    int64_t str_pool_len[Q_STR_POOL_CLASSES];
    QStr str_intern[Q_STR_INTERN_SLOTS];
    int64_t str_intern_len;
    struct QMap *map_pool;
    int64_t map_pool_len;
    void *map16_pool;      /* cap-16 storage blocks (ctrl+slots+links) */
    int64_t map16_pool_len;
    void *arr_pool;        /* QArr headers */
    int64_t arr_pool_len;
    void *arr8_pool;       /* 8-slot, 8-byte-element QArr data blocks */
    int64_t arr8_pool_len;
    struct QJson *json_pool;
    int64_t json_pool_len;
    void *jobj_pool;       /* compact JSON object blocks */
    int64_t jobj_pool_len;
    void *jarr_pool;       /* compact JSON array blocks (Q_JSON_ARR_INLINE entries) */
    int64_t jarr_pool_len;
    bool registered;
    /* True only when a thread-exit destructor is registered for this TLS
       block. Pools are used only when caching is confirmed safe. */
    bool cache_ok;
} QPoolTLS;

static Q_THREAD_LOCAL QPoolTLS q_pool_tls;
static void q_pool_tls_cleanup(QPoolTLS *t);

#if defined(_WIN32)
static DWORD q_pool_fls = FLS_OUT_OF_INDEXES;
static INIT_ONCE q_pool_fls_once = INIT_ONCE_STATIC_INIT;
static void WINAPI q_pool_fls_destroy(PVOID p) { q_pool_tls_cleanup((QPoolTLS *)p); }
static BOOL CALLBACK q_pool_fls_init(PINIT_ONCE once, PVOID param, PVOID *ctx) {
    (void)once; (void)param; (void)ctx;
    q_pool_fls = FlsAlloc(q_pool_fls_destroy);
    return TRUE;
}
static
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
void q_pool_register(QPoolTLS *t) {
    InitOnceExecuteOnce(&q_pool_fls_once, q_pool_fls_init, NULL, NULL);
    bool ok = q_pool_fls != FLS_OUT_OF_INDEXES && FlsSetValue(q_pool_fls, t) != 0;
    t->cache_ok = ok;
    t->registered = true;
}
#else
static pthread_key_t q_pool_key;
static bool q_pool_key_ok;
static pthread_once_t q_pool_key_once = PTHREAD_ONCE_INIT;
static void q_pool_key_destroy(void *p) { q_pool_tls_cleanup((QPoolTLS *)p); }
static void q_pool_key_init(void) {
    q_pool_key_ok = pthread_key_create(&q_pool_key, q_pool_key_destroy) == 0;
}
static
#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
void q_pool_register(QPoolTLS *t) {
    pthread_once(&q_pool_key_once, q_pool_key_init);
    /* If key creation or setspecific failed, never touch key 0: leave the
       pools disabled for this thread so nothing is cached without a
       destructor to reclaim it. */
    bool ok = q_pool_key_ok && pthread_setspecific(q_pool_key, t) == 0;
    t->cache_ok = ok;
    t->registered = true;
}
#endif
static inline QPoolTLS *q_pool_get(void) {
    QPoolTLS *t = &q_pool_tls;
    if (QUILL_UNLIKELY(!t->registered)) q_pool_register(t);
    return t;
}

static void oom(void) {
    fputs("quill panic: out of memory\n", stderr);
    abort();
}

/* Overflow-checked size arithmetic: allocate nothing on wrap. */
static int64_t q_add_checked(int64_t a, int64_t b) {
#if defined(__GNUC__) || defined(__clang__)
    int64_t r;
    if (__builtin_add_overflow(a, b, &r)) oom();
    return r;
#else
    if (b > 0 ? a > INT64_MAX - b : a < INT64_MIN - b) oom();
    return a + b;
#endif
}
static int64_t q_mul_checked(int64_t a, int64_t b) {
#if defined(__GNUC__) || defined(__clang__)
    int64_t r;
    if (__builtin_mul_overflow(a, b, &r)) oom();
    return r;
#else
    if (a > 0 ? (b > 0 ? a > INT64_MAX / b : b < INT64_MIN / a)
              : (b > 0 ? a < INT64_MIN / b : a != 0 && b < INT64_MAX / a))
        oom();
    return a * b;
#endif
}

/* shortcut: best-effort hint only for large Linux blocks that are fully
   written right after allocation; revisit if another platform dominates. */
static inline void q_prefault_write(void *p, int64_t bytes) {
#if defined(__linux__) && defined(MADV_POPULATE_WRITE)
    if (!p || bytes < 65536) return;
    long ps = sysconf(_SC_PAGESIZE);
    size_t page = ps > 0 ? (size_t)ps : 4096;
    uintptr_t lo = (uintptr_t)p;
    uintptr_t hi = lo + (uintptr_t)bytes;
    lo &= ~(uintptr_t)(page - 1);
    hi &= ~(uintptr_t)(page - 1);
    if (hi > lo) (void)madvise((void *)lo, (size_t)(hi - lo), MADV_POPULATE_WRITE);
#else
    (void)p; (void)bytes;
#endif
}

/* ---------- iterative container release worklist ---------- */
/* q_arr_release and q_map_release share this per-thread worklist. A release
   whose refcount reaches zero submits the container to the worklist; only the
   outermost release drains it. While draining, generated struct drop hooks
   call q_arr_release/q_map_release on their fields, which merely enqueue the
   newly-zeroed child instead of recursing through the C stack. This keeps
   destruction of arbitrarily deep recursive types (e.g. struct Node {
   child: [Node] }) bounded in stack space. */
enum { Q_REL_ARR = 1, Q_REL_MAP = 2 };
typedef struct {
    int32_t kind;
    void *p;
} QRelItem;
typedef struct {
    bool active;
    QRelItem *items;
    int64_t len;
    int64_t cap;
} QRelCtx;
static Q_THREAD_LOCAL QRelCtx q_rel_tls;

static void q_rel_process_item(QRelItem it);

static void q_rel_push(QRelCtx *c, int32_t kind, void *p) {
    if (c->len == c->cap) {
        int64_t ncap = c->cap ? q_mul_checked(c->cap, 2) : 64;
        QRelItem *ni = (QRelItem *)realloc(c->items, (size_t)q_mul_checked(ncap, (int64_t)sizeof(QRelItem)));
        if (!ni) oom(); /* abort cleanly; never fall back to recursion */
        c->items = ni;
        c->cap = ncap;
    }
    c->items[c->len].kind = kind;
    c->items[c->len].p = p;
    c->len++;
}

static void q_rel_submit(int32_t kind, void *p) {
    QRelCtx *c = &q_rel_tls;
    bool owner = !c->active;
    if (owner) c->active = true;
    q_rel_push(c, kind, p);
    if (!owner) return;
    while (c->len > 0) {
        QRelItem it = c->items[--c->len];
        q_rel_process_item(it);
    }
    c->active = false;
    free(c->items);
    c->items = NULL;
    c->cap = 0;
}

/* ---------- internal string builder (amortized output) ---------- */
/* Writes directly into a pooled QStr block so JSON serialization needs no
   temporary heap buffer plus final copy. */
static QStr q_str_alloc_raw(int64_t cap);
static inline int q_str_pool_class(int64_t bytes);
typedef struct { QStr buf; int64_t len; } QSB;
static void qsb_grow(QSB *b, int64_t need) {
    int64_t want = q_add_checked(b->len, need);
    if (!b->buf) {
        int64_t nc = want < 96 ? 96 : want;
        b->buf = q_str_alloc_raw(nc);
        b->buf->len = 0;
        return;
    }
    int64_t nc = b->buf->cap > 0 ? q_add_checked(b->buf->cap, b->buf->cap / 2) : 96;
    if (nc < want) nc = want;
    // Large builders own a non-pooled block, so realloc can extend it in
    // place instead of copying the whole serialized payload on each double.
    int64_t hdr = (int64_t)sizeof(struct QStrHdr) + 1;
    int64_t old_bytes = q_add_checked(b->buf->cap, hdr);
    int64_t new_bytes = q_add_checked(nc, hdr);
    if (b->buf->cap >= 0 && q_str_pool_class(old_bytes) < 0
        && q_str_pool_class(new_bytes) < 0) {
        QStr ns = (QStr)realloc(b->buf, (size_t)new_bytes);
        if (!ns) oom();
        ns->cap = nc;
        b->buf = ns;
        return;
    }
    QStr ns = q_str_alloc_raw(nc);
    if (b->len > 0) memcpy(ns->data, b->buf->data, (size_t)b->len);
    ns->len = 0;
    q_str_release(b->buf);
    b->buf = ns;
}
static inline void qsb_init(QSB *b) { b->buf = NULL; b->len = 0; }
static inline void qsb_put(QSB *b, const char *p, int64_t n) {
    if (n <= 0) return;
    if (QUILL_UNLIKELY(!b->buf || b->len + n > b->buf->cap)) qsb_grow(b, n);
    memcpy(b->buf->data + b->len, p, (size_t)n);
    b->len += n;
}
static inline void qsb_ch(QSB *b, char c) {
    if (QUILL_UNLIKELY(!b->buf || b->len >= b->buf->cap)) qsb_grow(b, 1);
    b->buf->data[b->len++] = c;
}
static void qsb_i64(QSB *b, int64_t v) {
    if (v >= 0 && v < 10) { qsb_ch(b, (char)('0' + v)); return; }
    char t[24];
    int i = 0;
    uint64_t u = v < 0 ? (uint64_t)0 - (uint64_t)v : (uint64_t)v;
    do { t[i++] = (char)('0' + (u % 10)); u /= 10; } while (u);
    if (v < 0) t[i++] = '-';
    char o[24];
    for (int k = 0; k < i; k++) o[k] = t[i - 1 - k];
    qsb_put(b, o, i);
}
static QStr qsb_finish(QSB *b) {
    QStr s = b->buf;
    if (!s) return q_empty_str;
    s->len = b->len;
    s->data[b->len] = 0;
    b->buf = NULL;
    b->len = 0;
    return s;
}

/* ---------- atomic reference counts ---------- */
/* Shared objects may be retained/released from several threads (for example
   read-only JSON accessors on a graph shared between workers). Access is
   through helpers so every refcount update is race-free. */
#if defined(_WIN32)
static inline int64_t q_rc_load(const int64_t *p) { return (int64_t)InterlockedCompareExchange64((volatile LONG64 *)p, 0, 0); }
static inline void q_rc_store(int64_t *p, int64_t v) { (void)InterlockedExchange64((volatile LONG64 *)p, v); }
static inline int64_t q_rc_inc(int64_t *p) { return (int64_t)InterlockedIncrement64((volatile LONG64 *)p); }
static inline int64_t q_rc_dec(int64_t *p) { return (int64_t)InterlockedDecrement64((volatile LONG64 *)p); }
#elif defined(__GNUC__) || defined(__clang__)
#if defined(Q_GLIBC_SINGLE_THREADED)
static inline int64_t q_rc_load(const int64_t *p) {
    if (__libc_single_threaded) return *p;
    return __atomic_load_n(p, __ATOMIC_ACQUIRE);
}
static inline void q_rc_store(int64_t *p, int64_t v) {
    if (__libc_single_threaded) { *p = v; return; }
    __atomic_store_n(p, v, __ATOMIC_RELEASE);
}
static inline int64_t q_rc_inc(int64_t *p) {
    if (__libc_single_threaded) return ++*p;
    return __atomic_add_fetch(p, 1, __ATOMIC_RELAXED);
}
static inline int64_t q_rc_dec(int64_t *p) {
    if (__libc_single_threaded) return --*p;
    return __atomic_sub_fetch(p, 1, __ATOMIC_ACQ_REL);
}
#else
static inline int64_t q_rc_load(const int64_t *p) { return __atomic_load_n(p, __ATOMIC_ACQUIRE); }
static inline void q_rc_store(int64_t *p, int64_t v) { __atomic_store_n(p, v, __ATOMIC_RELEASE); }
static inline int64_t q_rc_inc(int64_t *p) { return __atomic_add_fetch(p, 1, __ATOMIC_RELAXED); }
static inline int64_t q_rc_dec(int64_t *p) { return __atomic_sub_fetch(p, 1, __ATOMIC_ACQ_REL); }
#endif
#else
static inline int64_t q_rc_load(const int64_t *p) { return *p; }
static inline void q_rc_store(int64_t *p, int64_t v) { *p = v; }
static inline int64_t q_rc_inc(int64_t *p) { return ++*p; }
static inline int64_t q_rc_dec(int64_t *p) { return --*p; }
#endif

/* ---------- strings ---------- */
static struct QStrHdr q_empty_storage = { Q_RC_IMMORTAL, 0, 0, {0} };
QStr q_empty_str = &q_empty_storage;

/* Small QStr free lists, one per total-block size class. JSON parsing and
   stringifying create and drop many short strings; reusing their blocks
   avoids a malloc/free pair per string. Each list is bounded. */
#define Q_STR_POOL_MAX 512
static const int64_t q_str_pool_sizes[Q_STR_POOL_CLASSES] = { 32, 48, 64, 96, 128, 192, 256, 384, 512 };

static inline int q_str_pool_class(int64_t bytes) {
    for (int i = 0; i < Q_STR_POOL_CLASSES; i++) {
        if (bytes <= q_str_pool_sizes[i]) return i;
    }
    return -1;
}

/* Allocate a QStr header with room for at least `cap` bytes of payload.
   Pooled blocks are always allocated at their class size, so a released
   block's class always matches the real allocation. */
/* Split parts of at most 16 bytes share one slab allocation. Each part still
   has its own refcount (`rc`) and can be retained/released independently; the
   slab is freed when its last part is released. `cap` is negative for slab
   parts, encoding (entry index << 2) | stride_code, and such parts are never
   appended in place. */
#define Q_STR_SLAB_MAX_PART 16
#define Q_STR_SLAB_STRIDE_MIN 32
#define Q_STR_SLAB_STRIDE_STEP 8
#define Q_STR_SLAB_STRIDE_MAX 48
typedef struct {
    int64_t remaining;
} QStrSlabHdr;
#define Q_STR_SLAB_HDR_SIZE ((int64_t)sizeof(QStrSlabHdr))
_Static_assert(Q_STR_SLAB_STRIDE_MIN >= (int64_t)sizeof(struct QStrHdr) + 2,
               "minimum slab entry must hold header, one byte and NUL");
_Static_assert(Q_STR_SLAB_STRIDE_MAX >= (int64_t)sizeof(struct QStrHdr) + Q_STR_SLAB_MAX_PART + 1,
               "maximum slab entry must hold header, max part and NUL");
_Static_assert(Q_STR_SLAB_STRIDE_STEP % 8 == 0 && Q_STR_SLAB_STRIDE_MIN % 8 == 0,
               "slab entries must stay 8-byte aligned");
_Static_assert((Q_STR_SLAB_STRIDE_MAX - Q_STR_SLAB_STRIDE_MIN) / Q_STR_SLAB_STRIDE_STEP <= 3,
               "slab stride code must fit in the two low cap bits");

Q_ALWAYS_INLINE int64_t q_str_slab_stride_for(int64_t maxlen) {
    int64_t need = (int64_t)sizeof(struct QStrHdr) + maxlen + 1;
    int64_t stride = Q_STR_SLAB_STRIDE_MIN;
    while (stride < need) stride += Q_STR_SLAB_STRIDE_STEP;
    return stride;
}

static char *q_str_slab_alloc(int64_t count, int64_t stride) {
    int64_t bytes = q_add_checked(Q_STR_SLAB_HDR_SIZE, q_mul_checked(count, stride));
    char *base = (char *)malloc((size_t)bytes);
    if (!base) oom();
    q_prefault_write(base, bytes);
    q_rc_store(&((QStrSlabHdr *)base)->remaining, count);
    return base;
}

Q_ALWAYS_INLINE QStr q_str_slab_part(char *slab, int64_t idx, int64_t stride,
                                     const char *data, int64_t len) {
    QStr s = (QStr)(slab + Q_STR_SLAB_HDR_SIZE + idx * stride);
    q_rc_store(&s->rc, 1);
    s->len = len;
    s->cap = -(((idx << 2) | ((stride - Q_STR_SLAB_STRIDE_MIN) / Q_STR_SLAB_STRIDE_STEP)) + 1);
    if (len > 0) q_copy_nc(s->data, data, len);
    s->data[len] = 0;
    return s;
}

static QStr q_str_alloc_raw(int64_t cap) {
    int64_t bytes = q_add_checked(cap, (int64_t)sizeof(struct QStrHdr) + 1);
    int cls = q_str_pool_class(bytes);
    if (cls >= 0) {
        /* A thread can only find blocks it previously pushed, and pushing
           registered this thread's exit cleanup; no registration check is
           needed on the allocation path. */
        QPoolTLS *t = &q_pool_tls;
        QStr s = NULL;
        if (t->cache_ok && t->str_pool[cls]) {
            s = t->str_pool[cls];
            QStr next;
            memcpy(&next, (const void *)s, sizeof next);
            t->str_pool[cls] = next;
            t->str_pool_len[cls]--;
        }
        if (!s) {
            s = (QStr)malloc((size_t)q_str_pool_sizes[cls]);
            if (!s) oom();
        }
        q_rc_store(&s->rc, 1);
        s->cap = q_str_pool_sizes[cls] - (int64_t)sizeof(struct QStrHdr) - 1;
        return s;
    }
    QStr s = (QStr)malloc((size_t)bytes);
    if (!s) oom();
    q_rc_store(&s->rc, 1);
    s->cap = cap;
    return s;
}

static QStr q_str_alloc(int64_t len) {
    QStr s = q_str_alloc_raw(len);
    s->len = len;
    return s;
}

QUILL_EXPORT QStr q_str_new(const char *data, int64_t len) {
    if (len <= 0) return q_empty_str;
    QStr s = q_str_alloc(len);
    if (data) {
        q_prefault_write(s->data, len);
        q_copy_nc(s->data, data, len);
    }
    s->data[len] = 0;
    return s;
}

QUILL_EXPORT QStr q_str_lit(const char *data, int64_t len) {
    QStr s = q_str_new(data, len);
    /* Literals are process-wide: never freed and never mutated in place. */
    if (s != q_empty_str) q_rc_store(&s->rc, Q_RC_IMMORTAL);
    return s;
}

QUILL_EXPORT QStr q_str_retain(QStr s) {
    if (s && q_rc_load(&s->rc) != Q_RC_IMMORTAL) q_rc_inc(&s->rc);
    return s;
}

#if defined(__GNUC__) || defined(__clang__)
__attribute__((noinline))
#endif
static void q_str_release_slow(QStr s) {
    int64_t bytes = q_add_checked(s->cap, (int64_t)sizeof(struct QStrHdr) + 1);
    int cls = q_str_pool_class(bytes);
    if (cls >= 0) {
        QPoolTLS *t = q_pool_get();
        if (t->cache_ok && t->str_pool_len[cls] < Q_STR_POOL_MAX) {
            QStr next = t->str_pool[cls];
            memcpy((void *)s, &next, sizeof next);
            t->str_pool[cls] = s;
            t->str_pool_len[cls]++;
            return;
        }
    }
    free(s);
}

Q_ALWAYS_INLINE void q_str_release_zero(QStr s) {
    if (s->cap < 0) {
        uint64_t packed = 0u - (uint64_t)s->cap - 1u;
        int64_t stride = Q_STR_SLAB_STRIDE_MIN + (int64_t)((packed & 3u) * Q_STR_SLAB_STRIDE_STEP);
        int64_t idx = (int64_t)(packed >> 2);
        char *base = (char *)s - Q_STR_SLAB_HDR_SIZE - idx * stride;
        if (q_rc_dec(&((QStrSlabHdr *)base)->remaining) == 0) free(base);
        return;
    }
    q_str_release_slow(s);
}

QUILL_EXPORT void q_str_release(QStr s) {
    if (!s || q_rc_load(&s->rc) == Q_RC_IMMORTAL) return;
    if (q_rc_dec(&s->rc) > 0) return;
    q_str_release_zero(s);
}

static QStr q_str_concat_n(QStr a, QStr b) {
    int64_t n = q_add_checked(a->len, b->len);
    if (n == 0) return q_empty_str;
    QStr s = q_str_alloc_raw(n);
    s->len = n;
    q_copy_nc(s->data, a->data, a->len);
    q_copy_nc(s->data + a->len, b->data, b->len);
    s->data[n] = 0;
    return s;
}

QUILL_EXPORT QStr q_str_concat(QStr a, QStr b) {
    /* Strings are immutable values: concatenating with an empty string is the
       other operand (retained so the caller still owns one reference). */
    if (a->len == 0) return q_str_retain(b);
    if (b->len == 0) return q_str_retain(a);
    return q_str_concat_n(a, b);
}

QUILL_EXPORT QStr q_str_append(QStr a, QStr b) {
    if (!a) return q_str_retain(b);
    if (b->len == 0) return a;
    int64_t rc0 = q_rc_load(&a->rc);
    if (rc0 == Q_RC_IMMORTAL || rc0 != 1) {
        int64_t need = q_add_checked(a->len, b->len);
        if (need == 0) return q_empty_str;
        int64_t nc = need < 32 ? 32 : need;
        QStr na = q_str_alloc_raw(nc);
        na->len = need;
        q_copy_nc(na->data, a->data, a->len);
        q_copy_nc(na->data + a->len, b->data, b->len);
        na->data[need] = 0;
        return na;
    }
    int64_t need = q_add_checked(a->len, b->len);
    if (a->cap < 0 || need > a->cap) {
        /* Grow into a NEW block: the caller still owns `a` and releases it if
           the returned pointer differs. Never realloc here. */
        int64_t nc = a->cap > 0 ? q_mul_checked(a->cap, 2) : 16;
        if (nc < need) nc = need;
        QStr na = q_str_alloc_raw(nc);
        na->len = need;
        q_copy_nc(na->data, a->data, a->len);
        q_copy_nc(na->data + a->len, b->data, b->len);
        na->data[need] = 0;
        return na;
    }
    q_copy_nc(a->data + a->len, b->data, b->len);
    a->len = need;
    a->data[need] = 0;
    return a;
}

/* Consumes the caller's reference to `a`. Used by codegen only for
   `s = s + rhs` / `s += rhs` where the RHS cannot mention `s`: a unique heap
   block can then realloc in place; any other case allocates a new block and
   releases the caller's reference. */
QUILL_EXPORT QStr q_str_append_move(QStr a, QStr b) {
    if (!a) return q_str_retain(b);
    if (b->len == 0) return a;
    int64_t rc0 = q_rc_load(&a->rc);
    int64_t need = q_add_checked(a->len, b->len);
    if (rc0 == 1 && a->cap >= 0) {
        if (need <= a->cap) {
            q_copy_nc(a->data + a->len, b->data, b->len);
            a->len = need;
            a->data[need] = 0;
            return a;
        }
        int64_t hdr = (int64_t)sizeof(struct QStrHdr) + 1;
        int cls = q_str_pool_class(q_add_checked(need, hdr));
        int64_t cap;
        size_t bytes;
        if (cls >= 0) {
            cap = q_str_pool_sizes[cls] - hdr;
            bytes = (size_t)q_str_pool_sizes[cls];
        } else {
            cap = a->cap >= 1024 ? q_add_checked(a->cap, a->cap / 3)
                                 : q_mul_checked(a->cap, 2);
            if (cap < need) cap = need;
            bytes = (size_t)q_add_checked(cap, hdr);
        }
        QStr na = (QStr)realloc(a, bytes);
        if (!na) oom();
        na->cap = cap;
        q_copy_nc(na->data + na->len, b->data, b->len);
        na->len = need;
        na->data[need] = 0;
        return na;
    }
    int64_t nc = need < 32 ? 32 : need;
    QStr na = q_str_alloc_raw(nc);
    na->len = need;
    q_copy_nc(na->data, a->data, a->len);
    q_copy_nc(na->data + a->len, b->data, b->len);
    na->data[need] = 0;
    if (rc0 != Q_RC_IMMORTAL) q_str_release(a);
    return na;
}

QUILL_EXPORT QStr q_str_slice(QStr s, int64_t start, int64_t end) {
    if (start < 0) start += s->len;
    if (end < 0) end += s->len;
    if (start < 0) start = 0;
    if (end > s->len) end = s->len;
    if (end <= start) return q_empty_str;
    if (start == 0 && end == s->len) return q_str_retain(s);
    return q_str_new(s->data + start, end - start);
}

QUILL_EXPORT int64_t q_str_cmp(QStr a, QStr b) {
    int64_t n = a->len < b->len ? a->len : b->len;
    int c = n ? memcmp(a->data, b->data, (size_t)n) : 0;
    if (c != 0) return c;
    if (a->len < b->len) return -1;
    if (a->len > b->len) return 1;
    return 0;
}

QUILL_EXPORT bool q_str_eq(QStr a, QStr b) {
    return a == b || (a->len == b->len && memcmp(a->data, b->data, (size_t)a->len) == 0);
}

QUILL_EXPORT int64_t q_str_find(QStr s, QStr needle) {
    if (needle->len == 0) return 0;
    if (needle->len > s->len) return -1;
    const char *p = s->data;
    const char *end = s->data + (s->len - needle->len + 1);
    unsigned char first = (unsigned char)needle->data[0];
    while (p < end) {
        const char *hit = (const char *)memchr(p, first, (size_t)(end - p));
        if (!hit) return -1;
        if (needle->len == 1 || memcmp(hit + 1, needle->data + 1, (size_t)(needle->len - 1)) == 0) {
            return (int64_t)(hit - s->data);
        }
        p = hit + 1;
    }
    return -1;
}

QUILL_EXPORT bool q_str_starts(QStr s, QStr p) {
    return p->len <= s->len && memcmp(s->data, p->data, (size_t)p->len) == 0;
}

QUILL_EXPORT bool q_str_ends(QStr s, QStr p) {
    return p->len <= s->len && memcmp(s->data + s->len - p->len, p->data, (size_t)p->len) == 0;
}

QUILL_EXPORT QStr q_str_trim(QStr s) {
    int64_t a = 0, b = s->len;
    while (a < b && (s->data[a] == ' ' || s->data[a] == '\t' || s->data[a] == '\n' || s->data[a] == '\r')) a++;
    while (b > a && (s->data[b - 1] == ' ' || s->data[b - 1] == '\t' || s->data[b - 1] == '\n' || s->data[b - 1] == '\r')) b--;
    return q_str_slice(s, a, b);
}

QUILL_EXPORT QStr q_str_trim_start(QStr s) {
    int64_t a = 0, b = s->len;
    while (a < b && (s->data[a] == ' ' || s->data[a] == '\t' || s->data[a] == '\n' || s->data[a] == '\r')) a++;
    return q_str_slice(s, a, b);
}

QUILL_EXPORT QStr q_str_trim_end(QStr s) {
    int64_t a = 0, b = s->len;
    while (b > a && (s->data[b - 1] == ' ' || s->data[b - 1] == '\t' || s->data[b - 1] == '\n' || s->data[b - 1] == '\r')) b--;
    return q_str_slice(s, a, b);
}

/* Unicode-aware case mapping (Unicode 16.0.0 tables generated by
   scripts/gen_unicode_case.py). Invalid UTF-8 bytes are preserved as-is. */
/* Generated from Unicode 16.0.0 by scripts/gen_unicode_case.py. DO NOT EDIT. */
#define Q_UNI_VER "16.0.0"

/* Single mappings are encoded as runs: lo plus info =
   (24-bit signed delta << 8) | (run length - 1). Multi mappings pack
   the byte count in bits 21.. of cp_n (cp fits in 21 bits). */
typedef struct { uint32_t lo; uint32_t info; } QUniRun;
typedef struct { uint32_t cp_n; uint32_t dst[3]; } QUniMulti;
typedef struct { uint32_t lo; uint32_t hi; } QUniRange;

static const QUniRun q_uni_lower_tbl[] = {
    {0x0041, 0x00002019}, {0x00C0, 0x00002016},
    {0x00D8, 0x00002006}, {0x0100, 0x00000100},
    {0x0102, 0x00000100}, {0x0104, 0x00000100},
    {0x0106, 0x00000100}, {0x0108, 0x00000100},
    {0x010A, 0x00000100}, {0x010C, 0x00000100},
    {0x010E, 0x00000100}, {0x0110, 0x00000100},
    {0x0112, 0x00000100}, {0x0114, 0x00000100},
    {0x0116, 0x00000100}, {0x0118, 0x00000100},
    {0x011A, 0x00000100}, {0x011C, 0x00000100},
    {0x011E, 0x00000100}, {0x0120, 0x00000100},
    {0x0122, 0x00000100}, {0x0124, 0x00000100},
    {0x0126, 0x00000100}, {0x0128, 0x00000100},
    {0x012A, 0x00000100}, {0x012C, 0x00000100},
    {0x012E, 0x00000100}, {0x0132, 0x00000100},
    {0x0134, 0x00000100}, {0x0136, 0x00000100},
    {0x0139, 0x00000100}, {0x013B, 0x00000100},
    {0x013D, 0x00000100}, {0x013F, 0x00000100},
    {0x0141, 0x00000100}, {0x0143, 0x00000100},
    {0x0145, 0x00000100}, {0x0147, 0x00000100},
    {0x014A, 0x00000100}, {0x014C, 0x00000100},
    {0x014E, 0x00000100}, {0x0150, 0x00000100},
    {0x0152, 0x00000100}, {0x0154, 0x00000100},
    {0x0156, 0x00000100}, {0x0158, 0x00000100},
    {0x015A, 0x00000100}, {0x015C, 0x00000100},
    {0x015E, 0x00000100}, {0x0160, 0x00000100},
    {0x0162, 0x00000100}, {0x0164, 0x00000100},
    {0x0166, 0x00000100}, {0x0168, 0x00000100},
    {0x016A, 0x00000100}, {0x016C, 0x00000100},
    {0x016E, 0x00000100}, {0x0170, 0x00000100},
    {0x0172, 0x00000100}, {0x0174, 0x00000100},
    {0x0176, 0x00000100}, {0x0178, 0xFFFF8700},
    {0x0179, 0x00000100}, {0x017B, 0x00000100},
    {0x017D, 0x00000100}, {0x0181, 0x0000D200},
    {0x0182, 0x00000100}, {0x0184, 0x00000100},
    {0x0186, 0x0000CE00}, {0x0187, 0x00000100},
    {0x0189, 0x0000CD01}, {0x018B, 0x00000100},
    {0x018E, 0x00004F00}, {0x018F, 0x0000CA00},
    {0x0190, 0x0000CB00}, {0x0191, 0x00000100},
    {0x0193, 0x0000CD00}, {0x0194, 0x0000CF00},
    {0x0196, 0x0000D300}, {0x0197, 0x0000D100},
    {0x0198, 0x00000100}, {0x019C, 0x0000D300},
    {0x019D, 0x0000D500}, {0x019F, 0x0000D600},
    {0x01A0, 0x00000100}, {0x01A2, 0x00000100},
    {0x01A4, 0x00000100}, {0x01A6, 0x0000DA00},
    {0x01A7, 0x00000100}, {0x01A9, 0x0000DA00},
    {0x01AC, 0x00000100}, {0x01AE, 0x0000DA00},
    {0x01AF, 0x00000100}, {0x01B1, 0x0000D901},
    {0x01B3, 0x00000100}, {0x01B5, 0x00000100},
    {0x01B7, 0x0000DB00}, {0x01B8, 0x00000100},
    {0x01BC, 0x00000100}, {0x01C4, 0x00000200},
    {0x01C5, 0x00000100}, {0x01C7, 0x00000200},
    {0x01C8, 0x00000100}, {0x01CA, 0x00000200},
    {0x01CB, 0x00000100}, {0x01CD, 0x00000100},
    {0x01CF, 0x00000100}, {0x01D1, 0x00000100},
    {0x01D3, 0x00000100}, {0x01D5, 0x00000100},
    {0x01D7, 0x00000100}, {0x01D9, 0x00000100},
    {0x01DB, 0x00000100}, {0x01DE, 0x00000100},
    {0x01E0, 0x00000100}, {0x01E2, 0x00000100},
    {0x01E4, 0x00000100}, {0x01E6, 0x00000100},
    {0x01E8, 0x00000100}, {0x01EA, 0x00000100},
    {0x01EC, 0x00000100}, {0x01EE, 0x00000100},
    {0x01F1, 0x00000200}, {0x01F2, 0x00000100},
    {0x01F4, 0x00000100}, {0x01F6, 0xFFFF9F00},
    {0x01F7, 0xFFFFC800}, {0x01F8, 0x00000100},
    {0x01FA, 0x00000100}, {0x01FC, 0x00000100},
    {0x01FE, 0x00000100}, {0x0200, 0x00000100},
    {0x0202, 0x00000100}, {0x0204, 0x00000100},
    {0x0206, 0x00000100}, {0x0208, 0x00000100},
    {0x020A, 0x00000100}, {0x020C, 0x00000100},
    {0x020E, 0x00000100}, {0x0210, 0x00000100},
    {0x0212, 0x00000100}, {0x0214, 0x00000100},
    {0x0216, 0x00000100}, {0x0218, 0x00000100},
    {0x021A, 0x00000100}, {0x021C, 0x00000100},
    {0x021E, 0x00000100}, {0x0220, 0xFFFF7E00},
    {0x0222, 0x00000100}, {0x0224, 0x00000100},
    {0x0226, 0x00000100}, {0x0228, 0x00000100},
    {0x022A, 0x00000100}, {0x022C, 0x00000100},
    {0x022E, 0x00000100}, {0x0230, 0x00000100},
    {0x0232, 0x00000100}, {0x023A, 0x002A2B00},
    {0x023B, 0x00000100}, {0x023D, 0xFFFF5D00},
    {0x023E, 0x002A2800}, {0x0241, 0x00000100},
    {0x0243, 0xFFFF3D00}, {0x0244, 0x00004500},
    {0x0245, 0x00004700}, {0x0246, 0x00000100},
    {0x0248, 0x00000100}, {0x024A, 0x00000100},
    {0x024C, 0x00000100}, {0x024E, 0x00000100},
    {0x0370, 0x00000100}, {0x0372, 0x00000100},
    {0x0376, 0x00000100}, {0x037F, 0x00007400},
    {0x0386, 0x00002600}, {0x0388, 0x00002502},
    {0x038C, 0x00004000}, {0x038E, 0x00003F01},
    {0x0391, 0x00002010}, {0x03A3, 0x00002008},
    {0x03CF, 0x00000800}, {0x03D8, 0x00000100},
    {0x03DA, 0x00000100}, {0x03DC, 0x00000100},
    {0x03DE, 0x00000100}, {0x03E0, 0x00000100},
    {0x03E2, 0x00000100}, {0x03E4, 0x00000100},
    {0x03E6, 0x00000100}, {0x03E8, 0x00000100},
    {0x03EA, 0x00000100}, {0x03EC, 0x00000100},
    {0x03EE, 0x00000100}, {0x03F4, 0xFFFFC400},
    {0x03F7, 0x00000100}, {0x03F9, 0xFFFFF900},
    {0x03FA, 0x00000100}, {0x03FD, 0xFFFF7E02},
    {0x0400, 0x0000500F}, {0x0410, 0x0000201F},
    {0x0460, 0x00000100}, {0x0462, 0x00000100},
    {0x0464, 0x00000100}, {0x0466, 0x00000100},
    {0x0468, 0x00000100}, {0x046A, 0x00000100},
    {0x046C, 0x00000100}, {0x046E, 0x00000100},
    {0x0470, 0x00000100}, {0x0472, 0x00000100},
    {0x0474, 0x00000100}, {0x0476, 0x00000100},
    {0x0478, 0x00000100}, {0x047A, 0x00000100},
    {0x047C, 0x00000100}, {0x047E, 0x00000100},
    {0x0480, 0x00000100}, {0x048A, 0x00000100},
    {0x048C, 0x00000100}, {0x048E, 0x00000100},
    {0x0490, 0x00000100}, {0x0492, 0x00000100},
    {0x0494, 0x00000100}, {0x0496, 0x00000100},
    {0x0498, 0x00000100}, {0x049A, 0x00000100},
    {0x049C, 0x00000100}, {0x049E, 0x00000100},
    {0x04A0, 0x00000100}, {0x04A2, 0x00000100},
    {0x04A4, 0x00000100}, {0x04A6, 0x00000100},
    {0x04A8, 0x00000100}, {0x04AA, 0x00000100},
    {0x04AC, 0x00000100}, {0x04AE, 0x00000100},
    {0x04B0, 0x00000100}, {0x04B2, 0x00000100},
    {0x04B4, 0x00000100}, {0x04B6, 0x00000100},
    {0x04B8, 0x00000100}, {0x04BA, 0x00000100},
    {0x04BC, 0x00000100}, {0x04BE, 0x00000100},
    {0x04C0, 0x00000F00}, {0x04C1, 0x00000100},
    {0x04C3, 0x00000100}, {0x04C5, 0x00000100},
    {0x04C7, 0x00000100}, {0x04C9, 0x00000100},
    {0x04CB, 0x00000100}, {0x04CD, 0x00000100},
    {0x04D0, 0x00000100}, {0x04D2, 0x00000100},
    {0x04D4, 0x00000100}, {0x04D6, 0x00000100},
    {0x04D8, 0x00000100}, {0x04DA, 0x00000100},
    {0x04DC, 0x00000100}, {0x04DE, 0x00000100},
    {0x04E0, 0x00000100}, {0x04E2, 0x00000100},
    {0x04E4, 0x00000100}, {0x04E6, 0x00000100},
    {0x04E8, 0x00000100}, {0x04EA, 0x00000100},
    {0x04EC, 0x00000100}, {0x04EE, 0x00000100},
    {0x04F0, 0x00000100}, {0x04F2, 0x00000100},
    {0x04F4, 0x00000100}, {0x04F6, 0x00000100},
    {0x04F8, 0x00000100}, {0x04FA, 0x00000100},
    {0x04FC, 0x00000100}, {0x04FE, 0x00000100},
    {0x0500, 0x00000100}, {0x0502, 0x00000100},
    {0x0504, 0x00000100}, {0x0506, 0x00000100},
    {0x0508, 0x00000100}, {0x050A, 0x00000100},
    {0x050C, 0x00000100}, {0x050E, 0x00000100},
    {0x0510, 0x00000100}, {0x0512, 0x00000100},
    {0x0514, 0x00000100}, {0x0516, 0x00000100},
    {0x0518, 0x00000100}, {0x051A, 0x00000100},
    {0x051C, 0x00000100}, {0x051E, 0x00000100},
    {0x0520, 0x00000100}, {0x0522, 0x00000100},
    {0x0524, 0x00000100}, {0x0526, 0x00000100},
    {0x0528, 0x00000100}, {0x052A, 0x00000100},
    {0x052C, 0x00000100}, {0x052E, 0x00000100},
    {0x0531, 0x00003025}, {0x10A0, 0x001C6025},
    {0x10C7, 0x001C6000}, {0x10CD, 0x001C6000},
    {0x13A0, 0x0097D04F}, {0x13F0, 0x00000805},
    {0x1C89, 0x00000100}, {0x1C90, 0xFFF4402A},
    {0x1CBD, 0xFFF44002}, {0x1E00, 0x00000100},
    {0x1E02, 0x00000100}, {0x1E04, 0x00000100},
    {0x1E06, 0x00000100}, {0x1E08, 0x00000100},
    {0x1E0A, 0x00000100}, {0x1E0C, 0x00000100},
    {0x1E0E, 0x00000100}, {0x1E10, 0x00000100},
    {0x1E12, 0x00000100}, {0x1E14, 0x00000100},
    {0x1E16, 0x00000100}, {0x1E18, 0x00000100},
    {0x1E1A, 0x00000100}, {0x1E1C, 0x00000100},
    {0x1E1E, 0x00000100}, {0x1E20, 0x00000100},
    {0x1E22, 0x00000100}, {0x1E24, 0x00000100},
    {0x1E26, 0x00000100}, {0x1E28, 0x00000100},
    {0x1E2A, 0x00000100}, {0x1E2C, 0x00000100},
    {0x1E2E, 0x00000100}, {0x1E30, 0x00000100},
    {0x1E32, 0x00000100}, {0x1E34, 0x00000100},
    {0x1E36, 0x00000100}, {0x1E38, 0x00000100},
    {0x1E3A, 0x00000100}, {0x1E3C, 0x00000100},
    {0x1E3E, 0x00000100}, {0x1E40, 0x00000100},
    {0x1E42, 0x00000100}, {0x1E44, 0x00000100},
    {0x1E46, 0x00000100}, {0x1E48, 0x00000100},
    {0x1E4A, 0x00000100}, {0x1E4C, 0x00000100},
    {0x1E4E, 0x00000100}, {0x1E50, 0x00000100},
    {0x1E52, 0x00000100}, {0x1E54, 0x00000100},
    {0x1E56, 0x00000100}, {0x1E58, 0x00000100},
    {0x1E5A, 0x00000100}, {0x1E5C, 0x00000100},
    {0x1E5E, 0x00000100}, {0x1E60, 0x00000100},
    {0x1E62, 0x00000100}, {0x1E64, 0x00000100},
    {0x1E66, 0x00000100}, {0x1E68, 0x00000100},
    {0x1E6A, 0x00000100}, {0x1E6C, 0x00000100},
    {0x1E6E, 0x00000100}, {0x1E70, 0x00000100},
    {0x1E72, 0x00000100}, {0x1E74, 0x00000100},
    {0x1E76, 0x00000100}, {0x1E78, 0x00000100},
    {0x1E7A, 0x00000100}, {0x1E7C, 0x00000100},
    {0x1E7E, 0x00000100}, {0x1E80, 0x00000100},
    {0x1E82, 0x00000100}, {0x1E84, 0x00000100},
    {0x1E86, 0x00000100}, {0x1E88, 0x00000100},
    {0x1E8A, 0x00000100}, {0x1E8C, 0x00000100},
    {0x1E8E, 0x00000100}, {0x1E90, 0x00000100},
    {0x1E92, 0x00000100}, {0x1E94, 0x00000100},
    {0x1E9E, 0xFFE24100}, {0x1EA0, 0x00000100},
    {0x1EA2, 0x00000100}, {0x1EA4, 0x00000100},
    {0x1EA6, 0x00000100}, {0x1EA8, 0x00000100},
    {0x1EAA, 0x00000100}, {0x1EAC, 0x00000100},
    {0x1EAE, 0x00000100}, {0x1EB0, 0x00000100},
    {0x1EB2, 0x00000100}, {0x1EB4, 0x00000100},
    {0x1EB6, 0x00000100}, {0x1EB8, 0x00000100},
    {0x1EBA, 0x00000100}, {0x1EBC, 0x00000100},
    {0x1EBE, 0x00000100}, {0x1EC0, 0x00000100},
    {0x1EC2, 0x00000100}, {0x1EC4, 0x00000100},
    {0x1EC6, 0x00000100}, {0x1EC8, 0x00000100},
    {0x1ECA, 0x00000100}, {0x1ECC, 0x00000100},
    {0x1ECE, 0x00000100}, {0x1ED0, 0x00000100},
    {0x1ED2, 0x00000100}, {0x1ED4, 0x00000100},
    {0x1ED6, 0x00000100}, {0x1ED8, 0x00000100},
    {0x1EDA, 0x00000100}, {0x1EDC, 0x00000100},
    {0x1EDE, 0x00000100}, {0x1EE0, 0x00000100},
    {0x1EE2, 0x00000100}, {0x1EE4, 0x00000100},
    {0x1EE6, 0x00000100}, {0x1EE8, 0x00000100},
    {0x1EEA, 0x00000100}, {0x1EEC, 0x00000100},
    {0x1EEE, 0x00000100}, {0x1EF0, 0x00000100},
    {0x1EF2, 0x00000100}, {0x1EF4, 0x00000100},
    {0x1EF6, 0x00000100}, {0x1EF8, 0x00000100},
    {0x1EFA, 0x00000100}, {0x1EFC, 0x00000100},
    {0x1EFE, 0x00000100}, {0x1F08, 0xFFFFF807},
    {0x1F18, 0xFFFFF805}, {0x1F28, 0xFFFFF807},
    {0x1F38, 0xFFFFF807}, {0x1F48, 0xFFFFF805},
    {0x1F59, 0xFFFFF800}, {0x1F5B, 0xFFFFF800},
    {0x1F5D, 0xFFFFF800}, {0x1F5F, 0xFFFFF800},
    {0x1F68, 0xFFFFF807}, {0x1F88, 0xFFFFF807},
    {0x1F98, 0xFFFFF807}, {0x1FA8, 0xFFFFF807},
    {0x1FB8, 0xFFFFF801}, {0x1FBA, 0xFFFFB601},
    {0x1FBC, 0xFFFFF700}, {0x1FC8, 0xFFFFAA03},
    {0x1FCC, 0xFFFFF700}, {0x1FD8, 0xFFFFF801},
    {0x1FDA, 0xFFFF9C01}, {0x1FE8, 0xFFFFF801},
    {0x1FEA, 0xFFFF9001}, {0x1FEC, 0xFFFFF900},
    {0x1FF8, 0xFFFF8001}, {0x1FFA, 0xFFFF8201},
    {0x1FFC, 0xFFFFF700}, {0x2126, 0xFFE2A300},
    {0x212A, 0xFFDF4100}, {0x212B, 0xFFDFBA00},
    {0x2132, 0x00001C00}, {0x2160, 0x0000100F},
    {0x2183, 0x00000100}, {0x24B6, 0x00001A19},
    {0x2C00, 0x0000302F}, {0x2C60, 0x00000100},
    {0x2C62, 0xFFD60900}, {0x2C63, 0xFFF11A00},
    {0x2C64, 0xFFD61900}, {0x2C67, 0x00000100},
    {0x2C69, 0x00000100}, {0x2C6B, 0x00000100},
    {0x2C6D, 0xFFD5E400}, {0x2C6E, 0xFFD60300},
    {0x2C6F, 0xFFD5E100}, {0x2C70, 0xFFD5E200},
    {0x2C72, 0x00000100}, {0x2C75, 0x00000100},
    {0x2C7E, 0xFFD5C101}, {0x2C80, 0x00000100},
    {0x2C82, 0x00000100}, {0x2C84, 0x00000100},
    {0x2C86, 0x00000100}, {0x2C88, 0x00000100},
    {0x2C8A, 0x00000100}, {0x2C8C, 0x00000100},
    {0x2C8E, 0x00000100}, {0x2C90, 0x00000100},
    {0x2C92, 0x00000100}, {0x2C94, 0x00000100},
    {0x2C96, 0x00000100}, {0x2C98, 0x00000100},
    {0x2C9A, 0x00000100}, {0x2C9C, 0x00000100},
    {0x2C9E, 0x00000100}, {0x2CA0, 0x00000100},
    {0x2CA2, 0x00000100}, {0x2CA4, 0x00000100},
    {0x2CA6, 0x00000100}, {0x2CA8, 0x00000100},
    {0x2CAA, 0x00000100}, {0x2CAC, 0x00000100},
    {0x2CAE, 0x00000100}, {0x2CB0, 0x00000100},
    {0x2CB2, 0x00000100}, {0x2CB4, 0x00000100},
    {0x2CB6, 0x00000100}, {0x2CB8, 0x00000100},
    {0x2CBA, 0x00000100}, {0x2CBC, 0x00000100},
    {0x2CBE, 0x00000100}, {0x2CC0, 0x00000100},
    {0x2CC2, 0x00000100}, {0x2CC4, 0x00000100},
    {0x2CC6, 0x00000100}, {0x2CC8, 0x00000100},
    {0x2CCA, 0x00000100}, {0x2CCC, 0x00000100},
    {0x2CCE, 0x00000100}, {0x2CD0, 0x00000100},
    {0x2CD2, 0x00000100}, {0x2CD4, 0x00000100},
    {0x2CD6, 0x00000100}, {0x2CD8, 0x00000100},
    {0x2CDA, 0x00000100}, {0x2CDC, 0x00000100},
    {0x2CDE, 0x00000100}, {0x2CE0, 0x00000100},
    {0x2CE2, 0x00000100}, {0x2CEB, 0x00000100},
    {0x2CED, 0x00000100}, {0x2CF2, 0x00000100},
    {0xA640, 0x00000100}, {0xA642, 0x00000100},
    {0xA644, 0x00000100}, {0xA646, 0x00000100},
    {0xA648, 0x00000100}, {0xA64A, 0x00000100},
    {0xA64C, 0x00000100}, {0xA64E, 0x00000100},
    {0xA650, 0x00000100}, {0xA652, 0x00000100},
    {0xA654, 0x00000100}, {0xA656, 0x00000100},
    {0xA658, 0x00000100}, {0xA65A, 0x00000100},
    {0xA65C, 0x00000100}, {0xA65E, 0x00000100},
    {0xA660, 0x00000100}, {0xA662, 0x00000100},
    {0xA664, 0x00000100}, {0xA666, 0x00000100},
    {0xA668, 0x00000100}, {0xA66A, 0x00000100},
    {0xA66C, 0x00000100}, {0xA680, 0x00000100},
    {0xA682, 0x00000100}, {0xA684, 0x00000100},
    {0xA686, 0x00000100}, {0xA688, 0x00000100},
    {0xA68A, 0x00000100}, {0xA68C, 0x00000100},
    {0xA68E, 0x00000100}, {0xA690, 0x00000100},
    {0xA692, 0x00000100}, {0xA694, 0x00000100},
    {0xA696, 0x00000100}, {0xA698, 0x00000100},
    {0xA69A, 0x00000100}, {0xA722, 0x00000100},
    {0xA724, 0x00000100}, {0xA726, 0x00000100},
    {0xA728, 0x00000100}, {0xA72A, 0x00000100},
    {0xA72C, 0x00000100}, {0xA72E, 0x00000100},
    {0xA732, 0x00000100}, {0xA734, 0x00000100},
    {0xA736, 0x00000100}, {0xA738, 0x00000100},
    {0xA73A, 0x00000100}, {0xA73C, 0x00000100},
    {0xA73E, 0x00000100}, {0xA740, 0x00000100},
    {0xA742, 0x00000100}, {0xA744, 0x00000100},
    {0xA746, 0x00000100}, {0xA748, 0x00000100},
    {0xA74A, 0x00000100}, {0xA74C, 0x00000100},
    {0xA74E, 0x00000100}, {0xA750, 0x00000100},
    {0xA752, 0x00000100}, {0xA754, 0x00000100},
    {0xA756, 0x00000100}, {0xA758, 0x00000100},
    {0xA75A, 0x00000100}, {0xA75C, 0x00000100},
    {0xA75E, 0x00000100}, {0xA760, 0x00000100},
    {0xA762, 0x00000100}, {0xA764, 0x00000100},
    {0xA766, 0x00000100}, {0xA768, 0x00000100},
    {0xA76A, 0x00000100}, {0xA76C, 0x00000100},
    {0xA76E, 0x00000100}, {0xA779, 0x00000100},
    {0xA77B, 0x00000100}, {0xA77D, 0xFF75FC00},
    {0xA77E, 0x00000100}, {0xA780, 0x00000100},
    {0xA782, 0x00000100}, {0xA784, 0x00000100},
    {0xA786, 0x00000100}, {0xA78B, 0x00000100},
    {0xA78D, 0xFF5AD800}, {0xA790, 0x00000100},
    {0xA792, 0x00000100}, {0xA796, 0x00000100},
    {0xA798, 0x00000100}, {0xA79A, 0x00000100},
    {0xA79C, 0x00000100}, {0xA79E, 0x00000100},
    {0xA7A0, 0x00000100}, {0xA7A2, 0x00000100},
    {0xA7A4, 0x00000100}, {0xA7A6, 0x00000100},
    {0xA7A8, 0x00000100}, {0xA7AA, 0xFF5ABC00},
    {0xA7AB, 0xFF5AB100}, {0xA7AC, 0xFF5AB500},
    {0xA7AD, 0xFF5ABF00}, {0xA7AE, 0xFF5ABC00},
    {0xA7B0, 0xFF5AEE00}, {0xA7B1, 0xFF5AD600},
    {0xA7B2, 0xFF5AEB00}, {0xA7B3, 0x0003A000},
    {0xA7B4, 0x00000100}, {0xA7B6, 0x00000100},
    {0xA7B8, 0x00000100}, {0xA7BA, 0x00000100},
    {0xA7BC, 0x00000100}, {0xA7BE, 0x00000100},
    {0xA7C0, 0x00000100}, {0xA7C2, 0x00000100},
    {0xA7C4, 0xFFFFD000}, {0xA7C5, 0xFF5ABD00},
    {0xA7C6, 0xFF75C800}, {0xA7C7, 0x00000100},
    {0xA7C9, 0x00000100}, {0xA7CB, 0xFF5A9900},
    {0xA7CC, 0x00000100}, {0xA7D0, 0x00000100},
    {0xA7D6, 0x00000100}, {0xA7D8, 0x00000100},
    {0xA7DA, 0x00000100}, {0xA7DC, 0xFF59BF00},
    {0xA7F5, 0x00000100}, {0xFF21, 0x00002019},
    {0x10400, 0x00002827}, {0x104B0, 0x00002823},
    {0x10570, 0x0000270A}, {0x1057C, 0x0000270E},
    {0x1058C, 0x00002706}, {0x10594, 0x00002701},
    {0x10C80, 0x00004032}, {0x10D50, 0x00002015},
    {0x118A0, 0x0000201F}, {0x16E40, 0x0000201F},
    {0x1E900, 0x00002221},
};

static const QUniMulti q_uni_lower_multi[] = {
    {0x400130, {0x0069, 0x0307, 0x0000}},
};

static const QUniRun q_uni_upper_tbl[] = {
    {0x0061, 0xFFFFE019}, {0x00B5, 0x0002E700},
    {0x00E0, 0xFFFFE016}, {0x00F8, 0xFFFFE006},
    {0x00FF, 0x00007900}, {0x0101, 0xFFFFFF00},
    {0x0103, 0xFFFFFF00}, {0x0105, 0xFFFFFF00},
    {0x0107, 0xFFFFFF00}, {0x0109, 0xFFFFFF00},
    {0x010B, 0xFFFFFF00}, {0x010D, 0xFFFFFF00},
    {0x010F, 0xFFFFFF00}, {0x0111, 0xFFFFFF00},
    {0x0113, 0xFFFFFF00}, {0x0115, 0xFFFFFF00},
    {0x0117, 0xFFFFFF00}, {0x0119, 0xFFFFFF00},
    {0x011B, 0xFFFFFF00}, {0x011D, 0xFFFFFF00},
    {0x011F, 0xFFFFFF00}, {0x0121, 0xFFFFFF00},
    {0x0123, 0xFFFFFF00}, {0x0125, 0xFFFFFF00},
    {0x0127, 0xFFFFFF00}, {0x0129, 0xFFFFFF00},
    {0x012B, 0xFFFFFF00}, {0x012D, 0xFFFFFF00},
    {0x012F, 0xFFFFFF00}, {0x0131, 0xFFFF1800},
    {0x0133, 0xFFFFFF00}, {0x0135, 0xFFFFFF00},
    {0x0137, 0xFFFFFF00}, {0x013A, 0xFFFFFF00},
    {0x013C, 0xFFFFFF00}, {0x013E, 0xFFFFFF00},
    {0x0140, 0xFFFFFF00}, {0x0142, 0xFFFFFF00},
    {0x0144, 0xFFFFFF00}, {0x0146, 0xFFFFFF00},
    {0x0148, 0xFFFFFF00}, {0x014B, 0xFFFFFF00},
    {0x014D, 0xFFFFFF00}, {0x014F, 0xFFFFFF00},
    {0x0151, 0xFFFFFF00}, {0x0153, 0xFFFFFF00},
    {0x0155, 0xFFFFFF00}, {0x0157, 0xFFFFFF00},
    {0x0159, 0xFFFFFF00}, {0x015B, 0xFFFFFF00},
    {0x015D, 0xFFFFFF00}, {0x015F, 0xFFFFFF00},
    {0x0161, 0xFFFFFF00}, {0x0163, 0xFFFFFF00},
    {0x0165, 0xFFFFFF00}, {0x0167, 0xFFFFFF00},
    {0x0169, 0xFFFFFF00}, {0x016B, 0xFFFFFF00},
    {0x016D, 0xFFFFFF00}, {0x016F, 0xFFFFFF00},
    {0x0171, 0xFFFFFF00}, {0x0173, 0xFFFFFF00},
    {0x0175, 0xFFFFFF00}, {0x0177, 0xFFFFFF00},
    {0x017A, 0xFFFFFF00}, {0x017C, 0xFFFFFF00},
    {0x017E, 0xFFFFFF00}, {0x017F, 0xFFFED400},
    {0x0180, 0x0000C300}, {0x0183, 0xFFFFFF00},
    {0x0185, 0xFFFFFF00}, {0x0188, 0xFFFFFF00},
    {0x018C, 0xFFFFFF00}, {0x0192, 0xFFFFFF00},
    {0x0195, 0x00006100}, {0x0199, 0xFFFFFF00},
    {0x019A, 0x0000A300}, {0x019B, 0x00A64100},
    {0x019E, 0x00008200}, {0x01A1, 0xFFFFFF00},
    {0x01A3, 0xFFFFFF00}, {0x01A5, 0xFFFFFF00},
    {0x01A8, 0xFFFFFF00}, {0x01AD, 0xFFFFFF00},
    {0x01B0, 0xFFFFFF00}, {0x01B4, 0xFFFFFF00},
    {0x01B6, 0xFFFFFF00}, {0x01B9, 0xFFFFFF00},
    {0x01BD, 0xFFFFFF00}, {0x01BF, 0x00003800},
    {0x01C5, 0xFFFFFF00}, {0x01C6, 0xFFFFFE00},
    {0x01C8, 0xFFFFFF00}, {0x01C9, 0xFFFFFE00},
    {0x01CB, 0xFFFFFF00}, {0x01CC, 0xFFFFFE00},
    {0x01CE, 0xFFFFFF00}, {0x01D0, 0xFFFFFF00},
    {0x01D2, 0xFFFFFF00}, {0x01D4, 0xFFFFFF00},
    {0x01D6, 0xFFFFFF00}, {0x01D8, 0xFFFFFF00},
    {0x01DA, 0xFFFFFF00}, {0x01DC, 0xFFFFFF00},
    {0x01DD, 0xFFFFB100}, {0x01DF, 0xFFFFFF00},
    {0x01E1, 0xFFFFFF00}, {0x01E3, 0xFFFFFF00},
    {0x01E5, 0xFFFFFF00}, {0x01E7, 0xFFFFFF00},
    {0x01E9, 0xFFFFFF00}, {0x01EB, 0xFFFFFF00},
    {0x01ED, 0xFFFFFF00}, {0x01EF, 0xFFFFFF00},
    {0x01F2, 0xFFFFFF00}, {0x01F3, 0xFFFFFE00},
    {0x01F5, 0xFFFFFF00}, {0x01F9, 0xFFFFFF00},
    {0x01FB, 0xFFFFFF00}, {0x01FD, 0xFFFFFF00},
    {0x01FF, 0xFFFFFF00}, {0x0201, 0xFFFFFF00},
    {0x0203, 0xFFFFFF00}, {0x0205, 0xFFFFFF00},
    {0x0207, 0xFFFFFF00}, {0x0209, 0xFFFFFF00},
    {0x020B, 0xFFFFFF00}, {0x020D, 0xFFFFFF00},
    {0x020F, 0xFFFFFF00}, {0x0211, 0xFFFFFF00},
    {0x0213, 0xFFFFFF00}, {0x0215, 0xFFFFFF00},
    {0x0217, 0xFFFFFF00}, {0x0219, 0xFFFFFF00},
    {0x021B, 0xFFFFFF00}, {0x021D, 0xFFFFFF00},
    {0x021F, 0xFFFFFF00}, {0x0223, 0xFFFFFF00},
    {0x0225, 0xFFFFFF00}, {0x0227, 0xFFFFFF00},
    {0x0229, 0xFFFFFF00}, {0x022B, 0xFFFFFF00},
    {0x022D, 0xFFFFFF00}, {0x022F, 0xFFFFFF00},
    {0x0231, 0xFFFFFF00}, {0x0233, 0xFFFFFF00},
    {0x023C, 0xFFFFFF00}, {0x023F, 0x002A3F01},
    {0x0242, 0xFFFFFF00}, {0x0247, 0xFFFFFF00},
    {0x0249, 0xFFFFFF00}, {0x024B, 0xFFFFFF00},
    {0x024D, 0xFFFFFF00}, {0x024F, 0xFFFFFF00},
    {0x0250, 0x002A1F00}, {0x0251, 0x002A1C00},
    {0x0252, 0x002A1E00}, {0x0253, 0xFFFF2E00},
    {0x0254, 0xFFFF3200}, {0x0256, 0xFFFF3301},
    {0x0259, 0xFFFF3600}, {0x025B, 0xFFFF3500},
    {0x025C, 0x00A54F00}, {0x0260, 0xFFFF3300},
    {0x0261, 0x00A54B00}, {0x0263, 0xFFFF3100},
    {0x0264, 0x00A56700}, {0x0265, 0x00A52800},
    {0x0266, 0x00A54400}, {0x0268, 0xFFFF2F00},
    {0x0269, 0xFFFF2D00}, {0x026A, 0x00A54400},
    {0x026B, 0x0029F700}, {0x026C, 0x00A54100},
    {0x026F, 0xFFFF2D00}, {0x0271, 0x0029FD00},
    {0x0272, 0xFFFF2B00}, {0x0275, 0xFFFF2A00},
    {0x027D, 0x0029E700}, {0x0280, 0xFFFF2600},
    {0x0282, 0x00A54300}, {0x0283, 0xFFFF2600},
    {0x0287, 0x00A52A00}, {0x0288, 0xFFFF2600},
    {0x0289, 0xFFFFBB00}, {0x028A, 0xFFFF2701},
    {0x028C, 0xFFFFB900}, {0x0292, 0xFFFF2500},
    {0x029D, 0x00A51500}, {0x029E, 0x00A51200},
    {0x0345, 0x00005400}, {0x0371, 0xFFFFFF00},
    {0x0373, 0xFFFFFF00}, {0x0377, 0xFFFFFF00},
    {0x037B, 0x00008202}, {0x03AC, 0xFFFFDA00},
    {0x03AD, 0xFFFFDB02}, {0x03B1, 0xFFFFE010},
    {0x03C2, 0xFFFFE100}, {0x03C3, 0xFFFFE008},
    {0x03CC, 0xFFFFC000}, {0x03CD, 0xFFFFC101},
    {0x03D0, 0xFFFFC200}, {0x03D1, 0xFFFFC700},
    {0x03D5, 0xFFFFD100}, {0x03D6, 0xFFFFCA00},
    {0x03D7, 0xFFFFF800}, {0x03D9, 0xFFFFFF00},
    {0x03DB, 0xFFFFFF00}, {0x03DD, 0xFFFFFF00},
    {0x03DF, 0xFFFFFF00}, {0x03E1, 0xFFFFFF00},
    {0x03E3, 0xFFFFFF00}, {0x03E5, 0xFFFFFF00},
    {0x03E7, 0xFFFFFF00}, {0x03E9, 0xFFFFFF00},
    {0x03EB, 0xFFFFFF00}, {0x03ED, 0xFFFFFF00},
    {0x03EF, 0xFFFFFF00}, {0x03F0, 0xFFFFAA00},
    {0x03F1, 0xFFFFB000}, {0x03F2, 0x00000700},
    {0x03F3, 0xFFFF8C00}, {0x03F5, 0xFFFFA000},
    {0x03F8, 0xFFFFFF00}, {0x03FB, 0xFFFFFF00},
    {0x0430, 0xFFFFE01F}, {0x0450, 0xFFFFB00F},
    {0x0461, 0xFFFFFF00}, {0x0463, 0xFFFFFF00},
    {0x0465, 0xFFFFFF00}, {0x0467, 0xFFFFFF00},
    {0x0469, 0xFFFFFF00}, {0x046B, 0xFFFFFF00},
    {0x046D, 0xFFFFFF00}, {0x046F, 0xFFFFFF00},
    {0x0471, 0xFFFFFF00}, {0x0473, 0xFFFFFF00},
    {0x0475, 0xFFFFFF00}, {0x0477, 0xFFFFFF00},
    {0x0479, 0xFFFFFF00}, {0x047B, 0xFFFFFF00},
    {0x047D, 0xFFFFFF00}, {0x047F, 0xFFFFFF00},
    {0x0481, 0xFFFFFF00}, {0x048B, 0xFFFFFF00},
    {0x048D, 0xFFFFFF00}, {0x048F, 0xFFFFFF00},
    {0x0491, 0xFFFFFF00}, {0x0493, 0xFFFFFF00},
    {0x0495, 0xFFFFFF00}, {0x0497, 0xFFFFFF00},
    {0x0499, 0xFFFFFF00}, {0x049B, 0xFFFFFF00},
    {0x049D, 0xFFFFFF00}, {0x049F, 0xFFFFFF00},
    {0x04A1, 0xFFFFFF00}, {0x04A3, 0xFFFFFF00},
    {0x04A5, 0xFFFFFF00}, {0x04A7, 0xFFFFFF00},
    {0x04A9, 0xFFFFFF00}, {0x04AB, 0xFFFFFF00},
    {0x04AD, 0xFFFFFF00}, {0x04AF, 0xFFFFFF00},
    {0x04B1, 0xFFFFFF00}, {0x04B3, 0xFFFFFF00},
    {0x04B5, 0xFFFFFF00}, {0x04B7, 0xFFFFFF00},
    {0x04B9, 0xFFFFFF00}, {0x04BB, 0xFFFFFF00},
    {0x04BD, 0xFFFFFF00}, {0x04BF, 0xFFFFFF00},
    {0x04C2, 0xFFFFFF00}, {0x04C4, 0xFFFFFF00},
    {0x04C6, 0xFFFFFF00}, {0x04C8, 0xFFFFFF00},
    {0x04CA, 0xFFFFFF00}, {0x04CC, 0xFFFFFF00},
    {0x04CE, 0xFFFFFF00}, {0x04CF, 0xFFFFF100},
    {0x04D1, 0xFFFFFF00}, {0x04D3, 0xFFFFFF00},
    {0x04D5, 0xFFFFFF00}, {0x04D7, 0xFFFFFF00},
    {0x04D9, 0xFFFFFF00}, {0x04DB, 0xFFFFFF00},
    {0x04DD, 0xFFFFFF00}, {0x04DF, 0xFFFFFF00},
    {0x04E1, 0xFFFFFF00}, {0x04E3, 0xFFFFFF00},
    {0x04E5, 0xFFFFFF00}, {0x04E7, 0xFFFFFF00},
    {0x04E9, 0xFFFFFF00}, {0x04EB, 0xFFFFFF00},
    {0x04ED, 0xFFFFFF00}, {0x04EF, 0xFFFFFF00},
    {0x04F1, 0xFFFFFF00}, {0x04F3, 0xFFFFFF00},
    {0x04F5, 0xFFFFFF00}, {0x04F7, 0xFFFFFF00},
    {0x04F9, 0xFFFFFF00}, {0x04FB, 0xFFFFFF00},
    {0x04FD, 0xFFFFFF00}, {0x04FF, 0xFFFFFF00},
    {0x0501, 0xFFFFFF00}, {0x0503, 0xFFFFFF00},
    {0x0505, 0xFFFFFF00}, {0x0507, 0xFFFFFF00},
    {0x0509, 0xFFFFFF00}, {0x050B, 0xFFFFFF00},
    {0x050D, 0xFFFFFF00}, {0x050F, 0xFFFFFF00},
    {0x0511, 0xFFFFFF00}, {0x0513, 0xFFFFFF00},
    {0x0515, 0xFFFFFF00}, {0x0517, 0xFFFFFF00},
    {0x0519, 0xFFFFFF00}, {0x051B, 0xFFFFFF00},
    {0x051D, 0xFFFFFF00}, {0x051F, 0xFFFFFF00},
    {0x0521, 0xFFFFFF00}, {0x0523, 0xFFFFFF00},
    {0x0525, 0xFFFFFF00}, {0x0527, 0xFFFFFF00},
    {0x0529, 0xFFFFFF00}, {0x052B, 0xFFFFFF00},
    {0x052D, 0xFFFFFF00}, {0x052F, 0xFFFFFF00},
    {0x0561, 0xFFFFD025}, {0x10D0, 0x000BC02A},
    {0x10FD, 0x000BC002}, {0x13F8, 0xFFFFF805},
    {0x1C80, 0xFFE79200}, {0x1C81, 0xFFE79300},
    {0x1C82, 0xFFE79C00}, {0x1C83, 0xFFE79E01},
    {0x1C85, 0xFFE79D00}, {0x1C86, 0xFFE7A400},
    {0x1C87, 0xFFE7DB00}, {0x1C88, 0x0089C200},
    {0x1C8A, 0xFFFFFF00}, {0x1D79, 0x008A0400},
    {0x1D7D, 0x000EE600}, {0x1D8E, 0x008A3800},
    {0x1E01, 0xFFFFFF00}, {0x1E03, 0xFFFFFF00},
    {0x1E05, 0xFFFFFF00}, {0x1E07, 0xFFFFFF00},
    {0x1E09, 0xFFFFFF00}, {0x1E0B, 0xFFFFFF00},
    {0x1E0D, 0xFFFFFF00}, {0x1E0F, 0xFFFFFF00},
    {0x1E11, 0xFFFFFF00}, {0x1E13, 0xFFFFFF00},
    {0x1E15, 0xFFFFFF00}, {0x1E17, 0xFFFFFF00},
    {0x1E19, 0xFFFFFF00}, {0x1E1B, 0xFFFFFF00},
    {0x1E1D, 0xFFFFFF00}, {0x1E1F, 0xFFFFFF00},
    {0x1E21, 0xFFFFFF00}, {0x1E23, 0xFFFFFF00},
    {0x1E25, 0xFFFFFF00}, {0x1E27, 0xFFFFFF00},
    {0x1E29, 0xFFFFFF00}, {0x1E2B, 0xFFFFFF00},
    {0x1E2D, 0xFFFFFF00}, {0x1E2F, 0xFFFFFF00},
    {0x1E31, 0xFFFFFF00}, {0x1E33, 0xFFFFFF00},
    {0x1E35, 0xFFFFFF00}, {0x1E37, 0xFFFFFF00},
    {0x1E39, 0xFFFFFF00}, {0x1E3B, 0xFFFFFF00},
    {0x1E3D, 0xFFFFFF00}, {0x1E3F, 0xFFFFFF00},
    {0x1E41, 0xFFFFFF00}, {0x1E43, 0xFFFFFF00},
    {0x1E45, 0xFFFFFF00}, {0x1E47, 0xFFFFFF00},
    {0x1E49, 0xFFFFFF00}, {0x1E4B, 0xFFFFFF00},
    {0x1E4D, 0xFFFFFF00}, {0x1E4F, 0xFFFFFF00},
    {0x1E51, 0xFFFFFF00}, {0x1E53, 0xFFFFFF00},
    {0x1E55, 0xFFFFFF00}, {0x1E57, 0xFFFFFF00},
    {0x1E59, 0xFFFFFF00}, {0x1E5B, 0xFFFFFF00},
    {0x1E5D, 0xFFFFFF00}, {0x1E5F, 0xFFFFFF00},
    {0x1E61, 0xFFFFFF00}, {0x1E63, 0xFFFFFF00},
    {0x1E65, 0xFFFFFF00}, {0x1E67, 0xFFFFFF00},
    {0x1E69, 0xFFFFFF00}, {0x1E6B, 0xFFFFFF00},
    {0x1E6D, 0xFFFFFF00}, {0x1E6F, 0xFFFFFF00},
    {0x1E71, 0xFFFFFF00}, {0x1E73, 0xFFFFFF00},
    {0x1E75, 0xFFFFFF00}, {0x1E77, 0xFFFFFF00},
    {0x1E79, 0xFFFFFF00}, {0x1E7B, 0xFFFFFF00},
    {0x1E7D, 0xFFFFFF00}, {0x1E7F, 0xFFFFFF00},
    {0x1E81, 0xFFFFFF00}, {0x1E83, 0xFFFFFF00},
    {0x1E85, 0xFFFFFF00}, {0x1E87, 0xFFFFFF00},
    {0x1E89, 0xFFFFFF00}, {0x1E8B, 0xFFFFFF00},
    {0x1E8D, 0xFFFFFF00}, {0x1E8F, 0xFFFFFF00},
    {0x1E91, 0xFFFFFF00}, {0x1E93, 0xFFFFFF00},
    {0x1E95, 0xFFFFFF00}, {0x1E9B, 0xFFFFC500},
    {0x1EA1, 0xFFFFFF00}, {0x1EA3, 0xFFFFFF00},
    {0x1EA5, 0xFFFFFF00}, {0x1EA7, 0xFFFFFF00},
    {0x1EA9, 0xFFFFFF00}, {0x1EAB, 0xFFFFFF00},
    {0x1EAD, 0xFFFFFF00}, {0x1EAF, 0xFFFFFF00},
    {0x1EB1, 0xFFFFFF00}, {0x1EB3, 0xFFFFFF00},
    {0x1EB5, 0xFFFFFF00}, {0x1EB7, 0xFFFFFF00},
    {0x1EB9, 0xFFFFFF00}, {0x1EBB, 0xFFFFFF00},
    {0x1EBD, 0xFFFFFF00}, {0x1EBF, 0xFFFFFF00},
    {0x1EC1, 0xFFFFFF00}, {0x1EC3, 0xFFFFFF00},
    {0x1EC5, 0xFFFFFF00}, {0x1EC7, 0xFFFFFF00},
    {0x1EC9, 0xFFFFFF00}, {0x1ECB, 0xFFFFFF00},
    {0x1ECD, 0xFFFFFF00}, {0x1ECF, 0xFFFFFF00},
    {0x1ED1, 0xFFFFFF00}, {0x1ED3, 0xFFFFFF00},
    {0x1ED5, 0xFFFFFF00}, {0x1ED7, 0xFFFFFF00},
    {0x1ED9, 0xFFFFFF00}, {0x1EDB, 0xFFFFFF00},
    {0x1EDD, 0xFFFFFF00}, {0x1EDF, 0xFFFFFF00},
    {0x1EE1, 0xFFFFFF00}, {0x1EE3, 0xFFFFFF00},
    {0x1EE5, 0xFFFFFF00}, {0x1EE7, 0xFFFFFF00},
    {0x1EE9, 0xFFFFFF00}, {0x1EEB, 0xFFFFFF00},
    {0x1EED, 0xFFFFFF00}, {0x1EEF, 0xFFFFFF00},
    {0x1EF1, 0xFFFFFF00}, {0x1EF3, 0xFFFFFF00},
    {0x1EF5, 0xFFFFFF00}, {0x1EF7, 0xFFFFFF00},
    {0x1EF9, 0xFFFFFF00}, {0x1EFB, 0xFFFFFF00},
    {0x1EFD, 0xFFFFFF00}, {0x1EFF, 0xFFFFFF00},
    {0x1F00, 0x00000807}, {0x1F10, 0x00000805},
    {0x1F20, 0x00000807}, {0x1F30, 0x00000807},
    {0x1F40, 0x00000805}, {0x1F51, 0x00000800},
    {0x1F53, 0x00000800}, {0x1F55, 0x00000800},
    {0x1F57, 0x00000800}, {0x1F60, 0x00000807},
    {0x1F70, 0x00004A01}, {0x1F72, 0x00005603},
    {0x1F76, 0x00006401}, {0x1F78, 0x00008001},
    {0x1F7A, 0x00007001}, {0x1F7C, 0x00007E01},
    {0x1FB0, 0x00000801}, {0x1FBE, 0xFFE3DB00},
    {0x1FD0, 0x00000801}, {0x1FE0, 0x00000801},
    {0x1FE5, 0x00000700}, {0x214E, 0xFFFFE400},
    {0x2170, 0xFFFFF00F}, {0x2184, 0xFFFFFF00},
    {0x24D0, 0xFFFFE619}, {0x2C30, 0xFFFFD02F},
    {0x2C61, 0xFFFFFF00}, {0x2C65, 0xFFD5D500},
    {0x2C66, 0xFFD5D800}, {0x2C68, 0xFFFFFF00},
    {0x2C6A, 0xFFFFFF00}, {0x2C6C, 0xFFFFFF00},
    {0x2C73, 0xFFFFFF00}, {0x2C76, 0xFFFFFF00},
    {0x2C81, 0xFFFFFF00}, {0x2C83, 0xFFFFFF00},
    {0x2C85, 0xFFFFFF00}, {0x2C87, 0xFFFFFF00},
    {0x2C89, 0xFFFFFF00}, {0x2C8B, 0xFFFFFF00},
    {0x2C8D, 0xFFFFFF00}, {0x2C8F, 0xFFFFFF00},
    {0x2C91, 0xFFFFFF00}, {0x2C93, 0xFFFFFF00},
    {0x2C95, 0xFFFFFF00}, {0x2C97, 0xFFFFFF00},
    {0x2C99, 0xFFFFFF00}, {0x2C9B, 0xFFFFFF00},
    {0x2C9D, 0xFFFFFF00}, {0x2C9F, 0xFFFFFF00},
    {0x2CA1, 0xFFFFFF00}, {0x2CA3, 0xFFFFFF00},
    {0x2CA5, 0xFFFFFF00}, {0x2CA7, 0xFFFFFF00},
    {0x2CA9, 0xFFFFFF00}, {0x2CAB, 0xFFFFFF00},
    {0x2CAD, 0xFFFFFF00}, {0x2CAF, 0xFFFFFF00},
    {0x2CB1, 0xFFFFFF00}, {0x2CB3, 0xFFFFFF00},
    {0x2CB5, 0xFFFFFF00}, {0x2CB7, 0xFFFFFF00},
    {0x2CB9, 0xFFFFFF00}, {0x2CBB, 0xFFFFFF00},
    {0x2CBD, 0xFFFFFF00}, {0x2CBF, 0xFFFFFF00},
    {0x2CC1, 0xFFFFFF00}, {0x2CC3, 0xFFFFFF00},
    {0x2CC5, 0xFFFFFF00}, {0x2CC7, 0xFFFFFF00},
    {0x2CC9, 0xFFFFFF00}, {0x2CCB, 0xFFFFFF00},
    {0x2CCD, 0xFFFFFF00}, {0x2CCF, 0xFFFFFF00},
    {0x2CD1, 0xFFFFFF00}, {0x2CD3, 0xFFFFFF00},
    {0x2CD5, 0xFFFFFF00}, {0x2CD7, 0xFFFFFF00},
    {0x2CD9, 0xFFFFFF00}, {0x2CDB, 0xFFFFFF00},
    {0x2CDD, 0xFFFFFF00}, {0x2CDF, 0xFFFFFF00},
    {0x2CE1, 0xFFFFFF00}, {0x2CE3, 0xFFFFFF00},
    {0x2CEC, 0xFFFFFF00}, {0x2CEE, 0xFFFFFF00},
    {0x2CF3, 0xFFFFFF00}, {0x2D00, 0xFFE3A025},
    {0x2D27, 0xFFE3A000}, {0x2D2D, 0xFFE3A000},
    {0xA641, 0xFFFFFF00}, {0xA643, 0xFFFFFF00},
    {0xA645, 0xFFFFFF00}, {0xA647, 0xFFFFFF00},
    {0xA649, 0xFFFFFF00}, {0xA64B, 0xFFFFFF00},
    {0xA64D, 0xFFFFFF00}, {0xA64F, 0xFFFFFF00},
    {0xA651, 0xFFFFFF00}, {0xA653, 0xFFFFFF00},
    {0xA655, 0xFFFFFF00}, {0xA657, 0xFFFFFF00},
    {0xA659, 0xFFFFFF00}, {0xA65B, 0xFFFFFF00},
    {0xA65D, 0xFFFFFF00}, {0xA65F, 0xFFFFFF00},
    {0xA661, 0xFFFFFF00}, {0xA663, 0xFFFFFF00},
    {0xA665, 0xFFFFFF00}, {0xA667, 0xFFFFFF00},
    {0xA669, 0xFFFFFF00}, {0xA66B, 0xFFFFFF00},
    {0xA66D, 0xFFFFFF00}, {0xA681, 0xFFFFFF00},
    {0xA683, 0xFFFFFF00}, {0xA685, 0xFFFFFF00},
    {0xA687, 0xFFFFFF00}, {0xA689, 0xFFFFFF00},
    {0xA68B, 0xFFFFFF00}, {0xA68D, 0xFFFFFF00},
    {0xA68F, 0xFFFFFF00}, {0xA691, 0xFFFFFF00},
    {0xA693, 0xFFFFFF00}, {0xA695, 0xFFFFFF00},
    {0xA697, 0xFFFFFF00}, {0xA699, 0xFFFFFF00},
    {0xA69B, 0xFFFFFF00}, {0xA723, 0xFFFFFF00},
    {0xA725, 0xFFFFFF00}, {0xA727, 0xFFFFFF00},
    {0xA729, 0xFFFFFF00}, {0xA72B, 0xFFFFFF00},
    {0xA72D, 0xFFFFFF00}, {0xA72F, 0xFFFFFF00},
    {0xA733, 0xFFFFFF00}, {0xA735, 0xFFFFFF00},
    {0xA737, 0xFFFFFF00}, {0xA739, 0xFFFFFF00},
    {0xA73B, 0xFFFFFF00}, {0xA73D, 0xFFFFFF00},
    {0xA73F, 0xFFFFFF00}, {0xA741, 0xFFFFFF00},
    {0xA743, 0xFFFFFF00}, {0xA745, 0xFFFFFF00},
    {0xA747, 0xFFFFFF00}, {0xA749, 0xFFFFFF00},
    {0xA74B, 0xFFFFFF00}, {0xA74D, 0xFFFFFF00},
    {0xA74F, 0xFFFFFF00}, {0xA751, 0xFFFFFF00},
    {0xA753, 0xFFFFFF00}, {0xA755, 0xFFFFFF00},
    {0xA757, 0xFFFFFF00}, {0xA759, 0xFFFFFF00},
    {0xA75B, 0xFFFFFF00}, {0xA75D, 0xFFFFFF00},
    {0xA75F, 0xFFFFFF00}, {0xA761, 0xFFFFFF00},
    {0xA763, 0xFFFFFF00}, {0xA765, 0xFFFFFF00},
    {0xA767, 0xFFFFFF00}, {0xA769, 0xFFFFFF00},
    {0xA76B, 0xFFFFFF00}, {0xA76D, 0xFFFFFF00},
    {0xA76F, 0xFFFFFF00}, {0xA77A, 0xFFFFFF00},
    {0xA77C, 0xFFFFFF00}, {0xA77F, 0xFFFFFF00},
    {0xA781, 0xFFFFFF00}, {0xA783, 0xFFFFFF00},
    {0xA785, 0xFFFFFF00}, {0xA787, 0xFFFFFF00},
    {0xA78C, 0xFFFFFF00}, {0xA791, 0xFFFFFF00},
    {0xA793, 0xFFFFFF00}, {0xA794, 0x00003000},
    {0xA797, 0xFFFFFF00}, {0xA799, 0xFFFFFF00},
    {0xA79B, 0xFFFFFF00}, {0xA79D, 0xFFFFFF00},
    {0xA79F, 0xFFFFFF00}, {0xA7A1, 0xFFFFFF00},
    {0xA7A3, 0xFFFFFF00}, {0xA7A5, 0xFFFFFF00},
    {0xA7A7, 0xFFFFFF00}, {0xA7A9, 0xFFFFFF00},
    {0xA7B5, 0xFFFFFF00}, {0xA7B7, 0xFFFFFF00},
    {0xA7B9, 0xFFFFFF00}, {0xA7BB, 0xFFFFFF00},
    {0xA7BD, 0xFFFFFF00}, {0xA7BF, 0xFFFFFF00},
    {0xA7C1, 0xFFFFFF00}, {0xA7C3, 0xFFFFFF00},
    {0xA7C8, 0xFFFFFF00}, {0xA7CA, 0xFFFFFF00},
    {0xA7CD, 0xFFFFFF00}, {0xA7D1, 0xFFFFFF00},
    {0xA7D7, 0xFFFFFF00}, {0xA7D9, 0xFFFFFF00},
    {0xA7DB, 0xFFFFFF00}, {0xA7F6, 0xFFFFFF00},
    {0xAB53, 0xFFFC6000}, {0xAB70, 0xFF68304F},
    {0xFF41, 0xFFFFE019}, {0x10428, 0xFFFFD827},
    {0x104D8, 0xFFFFD823}, {0x10597, 0xFFFFD90A},
    {0x105A3, 0xFFFFD90E}, {0x105B3, 0xFFFFD906},
    {0x105BB, 0xFFFFD901}, {0x10CC0, 0xFFFFC032},
    {0x10D70, 0xFFFFE015}, {0x118C0, 0xFFFFE01F},
    {0x16E60, 0xFFFFE01F}, {0x1E922, 0xFFFFDE21},
};

static const QUniMulti q_uni_upper_multi[] = {
    {0x4000DF, {0x0053, 0x0053, 0x0000}},
    {0x400149, {0x02BC, 0x004E, 0x0000}},
    {0x4001F0, {0x004A, 0x030C, 0x0000}},
    {0x600390, {0x0399, 0x0308, 0x0301}},
    {0x6003B0, {0x03A5, 0x0308, 0x0301}},
    {0x400587, {0x0535, 0x0552, 0x0000}},
    {0x401E96, {0x0048, 0x0331, 0x0000}},
    {0x401E97, {0x0054, 0x0308, 0x0000}},
    {0x401E98, {0x0057, 0x030A, 0x0000}},
    {0x401E99, {0x0059, 0x030A, 0x0000}},
    {0x401E9A, {0x0041, 0x02BE, 0x0000}},
    {0x401F50, {0x03A5, 0x0313, 0x0000}},
    {0x601F52, {0x03A5, 0x0313, 0x0300}},
    {0x601F54, {0x03A5, 0x0313, 0x0301}},
    {0x601F56, {0x03A5, 0x0313, 0x0342}},
    {0x401F80, {0x1F08, 0x0399, 0x0000}},
    {0x401F81, {0x1F09, 0x0399, 0x0000}},
    {0x401F82, {0x1F0A, 0x0399, 0x0000}},
    {0x401F83, {0x1F0B, 0x0399, 0x0000}},
    {0x401F84, {0x1F0C, 0x0399, 0x0000}},
    {0x401F85, {0x1F0D, 0x0399, 0x0000}},
    {0x401F86, {0x1F0E, 0x0399, 0x0000}},
    {0x401F87, {0x1F0F, 0x0399, 0x0000}},
    {0x401F88, {0x1F08, 0x0399, 0x0000}},
    {0x401F89, {0x1F09, 0x0399, 0x0000}},
    {0x401F8A, {0x1F0A, 0x0399, 0x0000}},
    {0x401F8B, {0x1F0B, 0x0399, 0x0000}},
    {0x401F8C, {0x1F0C, 0x0399, 0x0000}},
    {0x401F8D, {0x1F0D, 0x0399, 0x0000}},
    {0x401F8E, {0x1F0E, 0x0399, 0x0000}},
    {0x401F8F, {0x1F0F, 0x0399, 0x0000}},
    {0x401F90, {0x1F28, 0x0399, 0x0000}},
    {0x401F91, {0x1F29, 0x0399, 0x0000}},
    {0x401F92, {0x1F2A, 0x0399, 0x0000}},
    {0x401F93, {0x1F2B, 0x0399, 0x0000}},
    {0x401F94, {0x1F2C, 0x0399, 0x0000}},
    {0x401F95, {0x1F2D, 0x0399, 0x0000}},
    {0x401F96, {0x1F2E, 0x0399, 0x0000}},
    {0x401F97, {0x1F2F, 0x0399, 0x0000}},
    {0x401F98, {0x1F28, 0x0399, 0x0000}},
    {0x401F99, {0x1F29, 0x0399, 0x0000}},
    {0x401F9A, {0x1F2A, 0x0399, 0x0000}},
    {0x401F9B, {0x1F2B, 0x0399, 0x0000}},
    {0x401F9C, {0x1F2C, 0x0399, 0x0000}},
    {0x401F9D, {0x1F2D, 0x0399, 0x0000}},
    {0x401F9E, {0x1F2E, 0x0399, 0x0000}},
    {0x401F9F, {0x1F2F, 0x0399, 0x0000}},
    {0x401FA0, {0x1F68, 0x0399, 0x0000}},
    {0x401FA1, {0x1F69, 0x0399, 0x0000}},
    {0x401FA2, {0x1F6A, 0x0399, 0x0000}},
    {0x401FA3, {0x1F6B, 0x0399, 0x0000}},
    {0x401FA4, {0x1F6C, 0x0399, 0x0000}},
    {0x401FA5, {0x1F6D, 0x0399, 0x0000}},
    {0x401FA6, {0x1F6E, 0x0399, 0x0000}},
    {0x401FA7, {0x1F6F, 0x0399, 0x0000}},
    {0x401FA8, {0x1F68, 0x0399, 0x0000}},
    {0x401FA9, {0x1F69, 0x0399, 0x0000}},
    {0x401FAA, {0x1F6A, 0x0399, 0x0000}},
    {0x401FAB, {0x1F6B, 0x0399, 0x0000}},
    {0x401FAC, {0x1F6C, 0x0399, 0x0000}},
    {0x401FAD, {0x1F6D, 0x0399, 0x0000}},
    {0x401FAE, {0x1F6E, 0x0399, 0x0000}},
    {0x401FAF, {0x1F6F, 0x0399, 0x0000}},
    {0x401FB2, {0x1FBA, 0x0399, 0x0000}},
    {0x401FB3, {0x0391, 0x0399, 0x0000}},
    {0x401FB4, {0x0386, 0x0399, 0x0000}},
    {0x401FB6, {0x0391, 0x0342, 0x0000}},
    {0x601FB7, {0x0391, 0x0342, 0x0399}},
    {0x401FBC, {0x0391, 0x0399, 0x0000}},
    {0x401FC2, {0x1FCA, 0x0399, 0x0000}},
    {0x401FC3, {0x0397, 0x0399, 0x0000}},
    {0x401FC4, {0x0389, 0x0399, 0x0000}},
    {0x401FC6, {0x0397, 0x0342, 0x0000}},
    {0x601FC7, {0x0397, 0x0342, 0x0399}},
    {0x401FCC, {0x0397, 0x0399, 0x0000}},
    {0x601FD2, {0x0399, 0x0308, 0x0300}},
    {0x601FD3, {0x0399, 0x0308, 0x0301}},
    {0x401FD6, {0x0399, 0x0342, 0x0000}},
    {0x601FD7, {0x0399, 0x0308, 0x0342}},
    {0x601FE2, {0x03A5, 0x0308, 0x0300}},
    {0x601FE3, {0x03A5, 0x0308, 0x0301}},
    {0x401FE4, {0x03A1, 0x0313, 0x0000}},
    {0x401FE6, {0x03A5, 0x0342, 0x0000}},
    {0x601FE7, {0x03A5, 0x0308, 0x0342}},
    {0x401FF2, {0x1FFA, 0x0399, 0x0000}},
    {0x401FF3, {0x03A9, 0x0399, 0x0000}},
    {0x401FF4, {0x038F, 0x0399, 0x0000}},
    {0x401FF6, {0x03A9, 0x0342, 0x0000}},
    {0x601FF7, {0x03A9, 0x0342, 0x0399}},
    {0x401FFC, {0x03A9, 0x0399, 0x0000}},
    {0x40FB00, {0x0046, 0x0046, 0x0000}},
    {0x40FB01, {0x0046, 0x0049, 0x0000}},
    {0x40FB02, {0x0046, 0x004C, 0x0000}},
    {0x60FB03, {0x0046, 0x0046, 0x0049}},
    {0x60FB04, {0x0046, 0x0046, 0x004C}},
    {0x40FB05, {0x0053, 0x0054, 0x0000}},
    {0x40FB06, {0x0053, 0x0054, 0x0000}},
    {0x40FB13, {0x0544, 0x0546, 0x0000}},
    {0x40FB14, {0x0544, 0x0535, 0x0000}},
    {0x40FB15, {0x0544, 0x053B, 0x0000}},
    {0x40FB16, {0x054E, 0x0546, 0x0000}},
    {0x40FB17, {0x0544, 0x053D, 0x0000}},
};

static const QUniRange q_uni_cased_ranges[] = {
    {0x0041, 0x005A}, {0x0061, 0x007A}, {0x00AA, 0x00AA}, {0x00B5, 0x00B5},
    {0x00BA, 0x00BA}, {0x00C0, 0x00D6}, {0x00D8, 0x00F6}, {0x00F8, 0x01BA},
    {0x01BC, 0x01BF}, {0x01C4, 0x0293}, {0x0295, 0x02AF}, {0x0370, 0x0373},
    {0x0376, 0x0377}, {0x037B, 0x037D}, {0x037F, 0x037F}, {0x0386, 0x0386},
    {0x0388, 0x038A}, {0x038C, 0x038C}, {0x038E, 0x03A1}, {0x03A3, 0x03F5},
    {0x03F7, 0x0481}, {0x048A, 0x052F}, {0x0531, 0x0556}, {0x0560, 0x0588},
    {0x10A0, 0x10C5}, {0x10C7, 0x10C7}, {0x10CD, 0x10CD}, {0x10D0, 0x10FA},
    {0x10FD, 0x10FF}, {0x13A0, 0x13F5}, {0x13F8, 0x13FD}, {0x1C80, 0x1C8A},
    {0x1C90, 0x1CBA}, {0x1CBD, 0x1CBF}, {0x1D00, 0x1D2B}, {0x1D6B, 0x1D77},
    {0x1D79, 0x1D9A}, {0x1E00, 0x1F15}, {0x1F18, 0x1F1D}, {0x1F20, 0x1F45},
    {0x1F48, 0x1F4D}, {0x1F50, 0x1F57}, {0x1F59, 0x1F59}, {0x1F5B, 0x1F5B},
    {0x1F5D, 0x1F5D}, {0x1F5F, 0x1F7D}, {0x1F80, 0x1FB4}, {0x1FB6, 0x1FBC},
    {0x1FBE, 0x1FBE}, {0x1FC2, 0x1FC4}, {0x1FC6, 0x1FCC}, {0x1FD0, 0x1FD3},
    {0x1FD6, 0x1FDB}, {0x1FE0, 0x1FEC}, {0x1FF2, 0x1FF4}, {0x1FF6, 0x1FFC},
    {0x2102, 0x2102}, {0x2107, 0x2107}, {0x210A, 0x2113}, {0x2115, 0x2115},
    {0x2119, 0x211D}, {0x2124, 0x2124}, {0x2126, 0x2126}, {0x2128, 0x2128},
    {0x212A, 0x212D}, {0x212F, 0x2134}, {0x2139, 0x2139}, {0x213C, 0x213F},
    {0x2145, 0x2149}, {0x214E, 0x214E}, {0x2160, 0x217F}, {0x2183, 0x2184},
    {0x24B6, 0x24E9}, {0x2C00, 0x2C7B}, {0x2C7E, 0x2CE4}, {0x2CEB, 0x2CEE},
    {0x2CF2, 0x2CF3}, {0x2D00, 0x2D25}, {0x2D27, 0x2D27}, {0x2D2D, 0x2D2D},
    {0xA640, 0xA66D}, {0xA680, 0xA69B}, {0xA722, 0xA76F}, {0xA771, 0xA787},
    {0xA78B, 0xA78E}, {0xA790, 0xA7CD}, {0xA7D0, 0xA7D1}, {0xA7D3, 0xA7D3},
    {0xA7D5, 0xA7DC}, {0xA7F5, 0xA7F6}, {0xA7FA, 0xA7FA}, {0xAB30, 0xAB5A},
    {0xAB60, 0xAB68}, {0xAB70, 0xABBF}, {0xFB00, 0xFB06}, {0xFB13, 0xFB17},
    {0xFF21, 0xFF3A}, {0xFF41, 0xFF5A}, {0x10400, 0x1044F}, {0x104B0, 0x104D3},
    {0x104D8, 0x104FB}, {0x10570, 0x1057A}, {0x1057C, 0x1058A}, {0x1058C, 0x10592},
    {0x10594, 0x10595}, {0x10597, 0x105A1}, {0x105A3, 0x105B1}, {0x105B3, 0x105B9},
    {0x105BB, 0x105BC}, {0x10C80, 0x10CB2}, {0x10CC0, 0x10CF2}, {0x10D50, 0x10D65},
    {0x10D70, 0x10D85}, {0x118A0, 0x118DF}, {0x16E40, 0x16E7F}, {0x1D400, 0x1D454},
    {0x1D456, 0x1D49C}, {0x1D49E, 0x1D49F}, {0x1D4A2, 0x1D4A2}, {0x1D4A5, 0x1D4A6},
    {0x1D4A9, 0x1D4AC}, {0x1D4AE, 0x1D4B9}, {0x1D4BB, 0x1D4BB}, {0x1D4BD, 0x1D4C3},
    {0x1D4C5, 0x1D505}, {0x1D507, 0x1D50A}, {0x1D50D, 0x1D514}, {0x1D516, 0x1D51C},
    {0x1D51E, 0x1D539}, {0x1D53B, 0x1D53E}, {0x1D540, 0x1D544}, {0x1D546, 0x1D546},
    {0x1D54A, 0x1D550}, {0x1D552, 0x1D6A5}, {0x1D6A8, 0x1D6C0}, {0x1D6C2, 0x1D6DA},
    {0x1D6DC, 0x1D6FA}, {0x1D6FC, 0x1D714}, {0x1D716, 0x1D734}, {0x1D736, 0x1D74E},
    {0x1D750, 0x1D76E}, {0x1D770, 0x1D788}, {0x1D78A, 0x1D7A8}, {0x1D7AA, 0x1D7C2},
    {0x1D7C4, 0x1D7CB}, {0x1DF00, 0x1DF09}, {0x1DF0B, 0x1DF1E}, {0x1DF25, 0x1DF2A},
    {0x1E900, 0x1E943}, {0x1F130, 0x1F149}, {0x1F150, 0x1F169}, {0x1F170, 0x1F189},
};

static const QUniRange q_uni_ign_ranges[] = {
    {0x0027, 0x0027}, {0x002E, 0x002E}, {0x003A, 0x003A}, {0x005E, 0x005E},
    {0x0060, 0x0060}, {0x00A8, 0x00A8}, {0x00AD, 0x00AD}, {0x00AF, 0x00AF},
    {0x00B4, 0x00B4}, {0x00B7, 0x00B8}, {0x02B0, 0x036F}, {0x0374, 0x0375},
    {0x037A, 0x037A}, {0x0384, 0x0385}, {0x0387, 0x0387}, {0x0483, 0x0489},
    {0x0559, 0x0559}, {0x055F, 0x055F}, {0x0591, 0x05BD}, {0x05BF, 0x05BF},
    {0x05C1, 0x05C2}, {0x05C4, 0x05C5}, {0x05C7, 0x05C7}, {0x05F4, 0x05F4},
    {0x0600, 0x0605}, {0x0610, 0x061A}, {0x061C, 0x061C}, {0x0640, 0x0640},
    {0x064B, 0x065F}, {0x0670, 0x0670}, {0x06D6, 0x06DD}, {0x06DF, 0x06E8},
    {0x06EA, 0x06ED}, {0x070F, 0x070F}, {0x0711, 0x0711}, {0x0730, 0x074A},
    {0x07A6, 0x07B0}, {0x07EB, 0x07F5}, {0x07FA, 0x07FA}, {0x07FD, 0x07FD},
    {0x0816, 0x082D}, {0x0859, 0x085B}, {0x0888, 0x0888}, {0x0890, 0x0891},
    {0x0897, 0x089F}, {0x08C9, 0x0902}, {0x093A, 0x093A}, {0x093C, 0x093C},
    {0x0941, 0x0948}, {0x094D, 0x094D}, {0x0951, 0x0957}, {0x0962, 0x0963},
    {0x0971, 0x0971}, {0x0981, 0x0981}, {0x09BC, 0x09BC}, {0x09C1, 0x09C4},
    {0x09CD, 0x09CD}, {0x09E2, 0x09E3}, {0x09FE, 0x09FE}, {0x0A01, 0x0A02},
    {0x0A3C, 0x0A3C}, {0x0A41, 0x0A42}, {0x0A47, 0x0A48}, {0x0A4B, 0x0A4D},
    {0x0A51, 0x0A51}, {0x0A70, 0x0A71}, {0x0A75, 0x0A75}, {0x0A81, 0x0A82},
    {0x0ABC, 0x0ABC}, {0x0AC1, 0x0AC5}, {0x0AC7, 0x0AC8}, {0x0ACD, 0x0ACD},
    {0x0AE2, 0x0AE3}, {0x0AFA, 0x0AFF}, {0x0B01, 0x0B01}, {0x0B3C, 0x0B3C},
    {0x0B3F, 0x0B3F}, {0x0B41, 0x0B44}, {0x0B4D, 0x0B4D}, {0x0B55, 0x0B56},
    {0x0B62, 0x0B63}, {0x0B82, 0x0B82}, {0x0BC0, 0x0BC0}, {0x0BCD, 0x0BCD},
    {0x0C00, 0x0C00}, {0x0C04, 0x0C04}, {0x0C3C, 0x0C3C}, {0x0C3E, 0x0C40},
    {0x0C46, 0x0C48}, {0x0C4A, 0x0C4D}, {0x0C55, 0x0C56}, {0x0C62, 0x0C63},
    {0x0C81, 0x0C81}, {0x0CBC, 0x0CBC}, {0x0CBF, 0x0CBF}, {0x0CC6, 0x0CC6},
    {0x0CCC, 0x0CCD}, {0x0CE2, 0x0CE3}, {0x0D00, 0x0D01}, {0x0D3B, 0x0D3C},
    {0x0D41, 0x0D44}, {0x0D4D, 0x0D4D}, {0x0D62, 0x0D63}, {0x0D81, 0x0D81},
    {0x0DCA, 0x0DCA}, {0x0DD2, 0x0DD4}, {0x0DD6, 0x0DD6}, {0x0E31, 0x0E31},
    {0x0E34, 0x0E3A}, {0x0E46, 0x0E4E}, {0x0EB1, 0x0EB1}, {0x0EB4, 0x0EBC},
    {0x0EC6, 0x0EC6}, {0x0EC8, 0x0ECE}, {0x0F18, 0x0F19}, {0x0F35, 0x0F35},
    {0x0F37, 0x0F37}, {0x0F39, 0x0F39}, {0x0F71, 0x0F7E}, {0x0F80, 0x0F84},
    {0x0F86, 0x0F87}, {0x0F8D, 0x0F97}, {0x0F99, 0x0FBC}, {0x0FC6, 0x0FC6},
    {0x102D, 0x1030}, {0x1032, 0x1037}, {0x1039, 0x103A}, {0x103D, 0x103E},
    {0x1058, 0x1059}, {0x105E, 0x1060}, {0x1071, 0x1074}, {0x1082, 0x1082},
    {0x1085, 0x1086}, {0x108D, 0x108D}, {0x109D, 0x109D}, {0x10FC, 0x10FC},
    {0x135D, 0x135F}, {0x1712, 0x1714}, {0x1732, 0x1733}, {0x1752, 0x1753},
    {0x1772, 0x1773}, {0x17B4, 0x17B5}, {0x17B7, 0x17BD}, {0x17C6, 0x17C6},
    {0x17C9, 0x17D3}, {0x17D7, 0x17D7}, {0x17DD, 0x17DD}, {0x180B, 0x180F},
    {0x1843, 0x1843}, {0x1885, 0x1886}, {0x18A9, 0x18A9}, {0x1920, 0x1922},
    {0x1927, 0x1928}, {0x1932, 0x1932}, {0x1939, 0x193B}, {0x1A17, 0x1A18},
    {0x1A1B, 0x1A1B}, {0x1A56, 0x1A56}, {0x1A58, 0x1A5E}, {0x1A60, 0x1A60},
    {0x1A62, 0x1A62}, {0x1A65, 0x1A6C}, {0x1A73, 0x1A7C}, {0x1A7F, 0x1A7F},
    {0x1AA7, 0x1AA7}, {0x1AB0, 0x1ACE}, {0x1B00, 0x1B03}, {0x1B34, 0x1B34},
    {0x1B36, 0x1B3A}, {0x1B3C, 0x1B3C}, {0x1B42, 0x1B42}, {0x1B6B, 0x1B73},
    {0x1B80, 0x1B81}, {0x1BA2, 0x1BA5}, {0x1BA8, 0x1BA9}, {0x1BAB, 0x1BAD},
    {0x1BE6, 0x1BE6}, {0x1BE8, 0x1BE9}, {0x1BED, 0x1BED}, {0x1BEF, 0x1BF1},
    {0x1C2C, 0x1C33}, {0x1C36, 0x1C37}, {0x1C78, 0x1C7D}, {0x1CD0, 0x1CD2},
    {0x1CD4, 0x1CE0}, {0x1CE2, 0x1CE8}, {0x1CED, 0x1CED}, {0x1CF4, 0x1CF4},
    {0x1CF8, 0x1CF9}, {0x1D2C, 0x1D6A}, {0x1D78, 0x1D78}, {0x1D9B, 0x1DFF},
    {0x1FBD, 0x1FBD}, {0x1FBF, 0x1FC1}, {0x1FCD, 0x1FCF}, {0x1FDD, 0x1FDF},
    {0x1FED, 0x1FEF}, {0x1FFD, 0x1FFE}, {0x200B, 0x200F}, {0x2018, 0x2019},
    {0x2024, 0x2024}, {0x2027, 0x2027}, {0x202A, 0x202E}, {0x2060, 0x2064},
    {0x2066, 0x206F}, {0x2071, 0x2071}, {0x207F, 0x207F}, {0x2090, 0x209C},
    {0x20D0, 0x20F0}, {0x2C7C, 0x2C7D}, {0x2CEF, 0x2CF1}, {0x2D6F, 0x2D6F},
    {0x2D7F, 0x2D7F}, {0x2DE0, 0x2DFF}, {0x2E2F, 0x2E2F}, {0x3005, 0x3005},
    {0x302A, 0x302D}, {0x3031, 0x3035}, {0x303B, 0x303B}, {0x3099, 0x309E},
    {0x30FC, 0x30FE}, {0xA015, 0xA015}, {0xA4F8, 0xA4FD}, {0xA60C, 0xA60C},
    {0xA66F, 0xA672}, {0xA674, 0xA67D}, {0xA67F, 0xA67F}, {0xA69C, 0xA69F},
    {0xA6F0, 0xA6F1}, {0xA700, 0xA721}, {0xA770, 0xA770}, {0xA788, 0xA78A},
    {0xA7F2, 0xA7F4}, {0xA7F8, 0xA7F9}, {0xA802, 0xA802}, {0xA806, 0xA806},
    {0xA80B, 0xA80B}, {0xA825, 0xA826}, {0xA82C, 0xA82C}, {0xA8C4, 0xA8C5},
    {0xA8E0, 0xA8F1}, {0xA8FF, 0xA8FF}, {0xA926, 0xA92D}, {0xA947, 0xA951},
    {0xA980, 0xA982}, {0xA9B3, 0xA9B3}, {0xA9B6, 0xA9B9}, {0xA9BC, 0xA9BD},
    {0xA9CF, 0xA9CF}, {0xA9E5, 0xA9E6}, {0xAA29, 0xAA2E}, {0xAA31, 0xAA32},
    {0xAA35, 0xAA36}, {0xAA43, 0xAA43}, {0xAA4C, 0xAA4C}, {0xAA70, 0xAA70},
    {0xAA7C, 0xAA7C}, {0xAAB0, 0xAAB0}, {0xAAB2, 0xAAB4}, {0xAAB7, 0xAAB8},
    {0xAABE, 0xAABF}, {0xAAC1, 0xAAC1}, {0xAADD, 0xAADD}, {0xAAEC, 0xAAED},
    {0xAAF3, 0xAAF4}, {0xAAF6, 0xAAF6}, {0xAB5B, 0xAB5F}, {0xAB69, 0xAB6B},
    {0xABE5, 0xABE5}, {0xABE8, 0xABE8}, {0xABED, 0xABED}, {0xFB1E, 0xFB1E},
    {0xFBB2, 0xFBC2}, {0xFE00, 0xFE0F}, {0xFE13, 0xFE13}, {0xFE20, 0xFE2F},
    {0xFE52, 0xFE52}, {0xFE55, 0xFE55}, {0xFEFF, 0xFEFF}, {0xFF07, 0xFF07},
    {0xFF0E, 0xFF0E}, {0xFF1A, 0xFF1A}, {0xFF3E, 0xFF3E}, {0xFF40, 0xFF40},
    {0xFF70, 0xFF70}, {0xFF9E, 0xFF9F}, {0xFFE3, 0xFFE3}, {0xFFF9, 0xFFFB},
    {0x101FD, 0x101FD}, {0x102E0, 0x102E0}, {0x10376, 0x1037A}, {0x10780, 0x10785},
    {0x10787, 0x107B0}, {0x107B2, 0x107BA}, {0x10A01, 0x10A03}, {0x10A05, 0x10A06},
    {0x10A0C, 0x10A0F}, {0x10A38, 0x10A3A}, {0x10A3F, 0x10A3F}, {0x10AE5, 0x10AE6},
    {0x10D24, 0x10D27}, {0x10D4E, 0x10D4E}, {0x10D69, 0x10D6D}, {0x10D6F, 0x10D6F},
    {0x10EAB, 0x10EAC}, {0x10EFC, 0x10EFF}, {0x10F46, 0x10F50}, {0x10F82, 0x10F85},
    {0x11001, 0x11001}, {0x11038, 0x11046}, {0x11070, 0x11070}, {0x11073, 0x11074},
    {0x1107F, 0x11081}, {0x110B3, 0x110B6}, {0x110B9, 0x110BA}, {0x110BD, 0x110BD},
    {0x110C2, 0x110C2}, {0x110CD, 0x110CD}, {0x11100, 0x11102}, {0x11127, 0x1112B},
    {0x1112D, 0x11134}, {0x11173, 0x11173}, {0x11180, 0x11181}, {0x111B6, 0x111BE},
    {0x111C9, 0x111CC}, {0x111CF, 0x111CF}, {0x1122F, 0x11231}, {0x11234, 0x11234},
    {0x11236, 0x11237}, {0x1123E, 0x1123E}, {0x11241, 0x11241}, {0x112DF, 0x112DF},
    {0x112E3, 0x112EA}, {0x11300, 0x11301}, {0x1133B, 0x1133C}, {0x11340, 0x11340},
    {0x11366, 0x1136C}, {0x11370, 0x11374}, {0x113BB, 0x113C0}, {0x113CE, 0x113CE},
    {0x113D0, 0x113D0}, {0x113D2, 0x113D2}, {0x113E1, 0x113E2}, {0x11438, 0x1143F},
    {0x11442, 0x11444}, {0x11446, 0x11446}, {0x1145E, 0x1145E}, {0x114B3, 0x114B8},
    {0x114BA, 0x114BA}, {0x114BF, 0x114C0}, {0x114C2, 0x114C3}, {0x115B2, 0x115B5},
    {0x115BC, 0x115BD}, {0x115BF, 0x115C0}, {0x115DC, 0x115DD}, {0x11633, 0x1163A},
    {0x1163D, 0x1163D}, {0x1163F, 0x11640}, {0x116AB, 0x116AB}, {0x116AD, 0x116AD},
    {0x116B0, 0x116B5}, {0x116B7, 0x116B7}, {0x1171D, 0x1171D}, {0x1171F, 0x1171F},
    {0x11722, 0x11725}, {0x11727, 0x1172B}, {0x1182F, 0x11837}, {0x11839, 0x1183A},
    {0x1193B, 0x1193C}, {0x1193E, 0x1193E}, {0x11943, 0x11943}, {0x119D4, 0x119D7},
    {0x119DA, 0x119DB}, {0x119E0, 0x119E0}, {0x11A01, 0x11A0A}, {0x11A33, 0x11A38},
    {0x11A3B, 0x11A3E}, {0x11A47, 0x11A47}, {0x11A51, 0x11A56}, {0x11A59, 0x11A5B},
    {0x11A8A, 0x11A96}, {0x11A98, 0x11A99}, {0x11C30, 0x11C36}, {0x11C38, 0x11C3D},
    {0x11C3F, 0x11C3F}, {0x11C92, 0x11CA7}, {0x11CAA, 0x11CB0}, {0x11CB2, 0x11CB3},
    {0x11CB5, 0x11CB6}, {0x11D31, 0x11D36}, {0x11D3A, 0x11D3A}, {0x11D3C, 0x11D3D},
    {0x11D3F, 0x11D45}, {0x11D47, 0x11D47}, {0x11D90, 0x11D91}, {0x11D95, 0x11D95},
    {0x11D97, 0x11D97}, {0x11EF3, 0x11EF4}, {0x11F00, 0x11F01}, {0x11F36, 0x11F3A},
    {0x11F40, 0x11F40}, {0x11F42, 0x11F42}, {0x11F5A, 0x11F5A}, {0x13430, 0x13440},
    {0x13447, 0x13455}, {0x1611E, 0x16129}, {0x1612D, 0x1612F}, {0x16AF0, 0x16AF4},
    {0x16B30, 0x16B36}, {0x16B40, 0x16B43}, {0x16D40, 0x16D42}, {0x16D6B, 0x16D6C},
    {0x16F4F, 0x16F4F}, {0x16F8F, 0x16F9F}, {0x16FE0, 0x16FE1}, {0x16FE3, 0x16FE4},
    {0x1AFF0, 0x1AFF3}, {0x1AFF5, 0x1AFFB}, {0x1AFFD, 0x1AFFE}, {0x1BC9D, 0x1BC9E},
    {0x1BCA0, 0x1BCA3}, {0x1CF00, 0x1CF2D}, {0x1CF30, 0x1CF46}, {0x1D167, 0x1D169},
    {0x1D173, 0x1D182}, {0x1D185, 0x1D18B}, {0x1D1AA, 0x1D1AD}, {0x1D242, 0x1D244},
    {0x1DA00, 0x1DA36}, {0x1DA3B, 0x1DA6C}, {0x1DA75, 0x1DA75}, {0x1DA84, 0x1DA84},
    {0x1DA9B, 0x1DA9F}, {0x1DAA1, 0x1DAAF}, {0x1E000, 0x1E006}, {0x1E008, 0x1E018},
    {0x1E01B, 0x1E021}, {0x1E023, 0x1E024}, {0x1E026, 0x1E02A}, {0x1E030, 0x1E06D},
    {0x1E08F, 0x1E08F}, {0x1E130, 0x1E13D}, {0x1E2AE, 0x1E2AE}, {0x1E2EC, 0x1E2EF},
    {0x1E4EB, 0x1E4EF}, {0x1E5EE, 0x1E5EF}, {0x1E8D0, 0x1E8D6}, {0x1E944, 0x1E94B},
    {0x1F3FB, 0x1F3FF}, {0xE0001, 0xE0001}, {0xE0020, 0xE007F}, {0xE0100, 0xE01EF},
};

static inline bool q_uni_in_ranges(const QUniRange *r, size_t n, uint32_t cp) {
    size_t lo = 0, hi = n;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        if (cp < r[mid].lo) {
            hi = mid;
        } else if (cp > r[mid].hi) {
            lo = mid + 1;
        } else {
            return true;
        }
    }
    return false;
}

static inline bool q_uni_is_cased(uint32_t cp) {
    return q_uni_in_ranges(q_uni_cased_ranges,
                           sizeof q_uni_cased_ranges / sizeof q_uni_cased_ranges[0],
                           cp);
}

static inline bool q_uni_is_ign(uint32_t cp) {
    return q_uni_in_ranges(q_uni_ign_ranges,
                           sizeof q_uni_ign_ranges / sizeof q_uni_ign_ranges[0],
                           cp);
}

static inline int q_uni_lookup(const QUniRun *tbl, size_t n,
                               const QUniMulti *mtbl, size_t mn,
                               uint32_t cp, uint32_t out[3]) {
    size_t lo = 0, hi = mn;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        uint32_t mcp = mtbl[mid].cp_n & 0x1FFFFFu;
        if (cp < mcp) {
            hi = mid;
        } else if (cp > mcp) {
            lo = mid + 1;
        } else {
            uint8_t cnt = (uint8_t)(mtbl[mid].cp_n >> 21);
            for (uint8_t i = 0; i < cnt; i++) {
                out[i] = mtbl[mid].dst[i];
            }
            return (int)cnt;
        }
    }
    /* Runs are sorted by start codepoint: find the last run with lo <= cp. */
    lo = 0;
    hi = n;
    while (lo < hi) {
        size_t mid = lo + (hi - lo) / 2;
        if (tbl[mid].lo <= cp) {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if (lo > 0) {
        const QUniRun *r = &tbl[lo - 1];
        uint32_t count = (r->info & 0xFFu) + 1;
        if (cp - r->lo < count) {
            uint32_t ud = r->info >> 8;
            int32_t delta = (ud & 0x00800000u)
                                ? -(int32_t)(0x01000000u - ud)
                                : (int32_t)ud;
            out[0] = (uint32_t)((int64_t)cp + delta);
            return 1;
        }
    }
    return 0;
}

#define Q_UNI_LOWER(cp, out) \
    q_uni_lookup(q_uni_lower_tbl, \
                 sizeof q_uni_lower_tbl / sizeof q_uni_lower_tbl[0], \
                 q_uni_lower_multi, \
                 sizeof q_uni_lower_multi / sizeof q_uni_lower_multi[0], \
                 (cp), (out))

#define Q_UNI_UPPER(cp, out) \
    q_uni_lookup(q_uni_upper_tbl, \
                 sizeof q_uni_upper_tbl / sizeof q_uni_upper_tbl[0], \
                 q_uni_upper_multi, \
                 sizeof q_uni_upper_multi / sizeof q_uni_upper_multi[0], \
                 (cp), (out))


static int q_utf8_decode_one(const unsigned char *p, int64_t len, uint32_t *cp) {
    if (len <= 0) return -1;
    unsigned char b0 = p[0];
    if (b0 < 0x80) { *cp = b0; return 1; }
    if (b0 >= 0xC2 && b0 <= 0xDF) {
        if (len < 2 || (p[1] & 0xC0) != 0x80) return -1;
        *cp = ((uint32_t)(b0 & 0x1F) << 6) | (uint32_t)(p[1] & 0x3F);
        return 2;
    }
    if (b0 >= 0xE0 && b0 <= 0xEF) {
        if (len < 3 || (p[1] & 0xC0) != 0x80 || (p[2] & 0xC0) != 0x80) return -1;
        if (b0 == 0xE0 && p[1] < 0xA0) return -1;
        if (b0 == 0xED && p[1] > 0x9F) return -1;
        *cp = ((uint32_t)(b0 & 0x0F) << 12) | ((uint32_t)(p[1] & 0x3F) << 6)
            | (uint32_t)(p[2] & 0x3F);
        return 3;
    }
    if (b0 >= 0xF0 && b0 <= 0xF4) {
        if (len < 4 || (p[1] & 0xC0) != 0x80 || (p[2] & 0xC0) != 0x80
            || (p[3] & 0xC0) != 0x80)
            return -1;
        if (b0 == 0xF0 && p[1] < 0x90) return -1;
        if (b0 == 0xF4 && p[1] > 0x8F) return -1;
        *cp = ((uint32_t)(b0 & 0x07) << 18) | ((uint32_t)(p[1] & 0x3F) << 12)
            | ((uint32_t)(p[2] & 0x3F) << 6) | (uint32_t)(p[3] & 0x3F);
        return 4;
    }
    return -1;
}

static int q_utf8_encode_one(uint32_t cp, unsigned char out[4]) {
    if (cp < 0x80) {
        out[0] = (unsigned char)cp;
        return 1;
    }
    if (cp < 0x800) {
        out[0] = (unsigned char)(0xC0 | (cp >> 6));
        out[1] = (unsigned char)(0x80 | (cp & 0x3F));
        return 2;
    }
    if (cp < 0x10000) {
        out[0] = (unsigned char)(0xE0 | (cp >> 12));
        out[1] = (unsigned char)(0x80 | ((cp >> 6) & 0x3F));
        out[2] = (unsigned char)(0x80 | (cp & 0x3F));
        return 3;
    }
    out[0] = (unsigned char)(0xF0 | (cp >> 18));
    out[1] = (unsigned char)(0x80 | ((cp >> 12) & 0x3F));
    out[2] = (unsigned char)(0x80 | ((cp >> 6) & 0x3F));
    out[3] = (unsigned char)(0x80 | (cp & 0x3F));
    return 4;
}

static void q_casemap_put(unsigned char **buf, int64_t *len, int64_t *cap,
                          const unsigned char *bytes, int n) {
    if (*len + n > *cap) {
        int64_t nc = *cap;
        while (nc < *len + n) nc = q_mul_checked(nc, 2);
        unsigned char *nb = (unsigned char *)realloc(*buf, (size_t)nc);
        if (!nb) { free(*buf); oom(); }
        *buf = nb;
        *cap = nc;
    }
    memcpy(*buf + *len, bytes, (size_t)n);
    *len += n;
}

static void q_casemap_put_cp(unsigned char **buf, int64_t *len, int64_t *cap,
                             uint32_t cp) {
    unsigned char tmp[4];
    int n = q_utf8_encode_one(cp, tmp);
    q_casemap_put(buf, len, cap, tmp, n);
}

/* True when the next non-case-ignorable code point is cased. Invalid UTF-8
   stops the scan and behaves as an uncased boundary. */
static bool q_uni_following_cased(const unsigned char *p, const unsigned char *end) {
    while (p < end) {
        uint32_t cp = 0;
        int n = q_utf8_decode_one(p, (int64_t)(end - p), &cp);
        if (n <= 0) return false;
        if (q_uni_is_ign(cp)) { p += n; continue; }
        return q_uni_is_cased(cp);
    }
    return false;
}

/* Short values repeat heavily in structured data (enum labels, flags,
   small group names). A bounded per-thread table shares one immutable
   string among all holders instead of copying it per value. */
static inline uint64_t q_str_intern_hash(const char *p, int64_t n) {
    uint64_t h = 1469598103934665603ULL;
    for (int64_t i = 0; i < n; i++) {
        h ^= (unsigned char)p[i];
        h *= 1099511628211ULL;
    }
    return h;
}

static inline QStr q_str_intern_find_short(QPoolTLS *t, const char *p, int64_t n) {
    uint64_t mask = Q_STR_INTERN_SLOTS - 1;
    uint64_t h = q_str_intern_hash(p, n) & mask;
    for (int64_t i = 0; i < Q_STR_INTERN_SLOTS; i++) {
        QStr k = t->str_intern[h];
        if (!k) return NULL;
        if (k->len == n && memcmp(k->data, p, (size_t)n) == 0) return k;
        h = (h + 1) & mask;
    }
    return NULL;
}

/* Takes ownership of s's reference and returns an owned reference to the
   shared value (the table keeps one reference of its own). */
static QStr q_str_intern_short(QStr s) {
    QPoolTLS *t = q_pool_get();
    if (!t->cache_ok) return s;
    int64_t n = s->len;
    QStr k = q_str_intern_find_short(t, s->data, n);
    if (k) {
        if (k == s) return s;
        q_str_release(s);
        return q_str_retain(k);
    }
    if (t->str_intern_len < Q_STR_INTERN_CAP) {
        uint64_t mask = Q_STR_INTERN_SLOTS - 1;
        uint64_t h = q_str_intern_hash(s->data, n) & mask;
        while (t->str_intern[h]) h = (h + 1) & mask;
        t->str_intern[h] = s;
        t->str_intern_len++;
        return q_str_retain(s);
    }
    return s;
}

static QStr q_str_casemap(QStr s, bool upper) {
    int64_t n = s->len;
    bool ascii = true;
    for (int64_t i = 0; i < n; i++) {
        if ((unsigned char)s->data[i] >= 0x80) { ascii = false; break; }
    }
    if (ascii) {
        bool changed = false;
        for (int64_t i = 0; i < n; i++) {
            char c = s->data[i];
            if (upper ? (c >= 'a' && c <= 'z') : (c >= 'A' && c <= 'Z')) {
                changed = true;
                break;
            }
        }
        if (!changed) return q_str_retain(s);
        QStr r = q_str_new(s->data, n);
        for (int64_t i = 0; i < n; i++) {
            char c = r->data[i];
            if (upper) {
                if (c >= 'a' && c <= 'z') r->data[i] = (char)(c - 32);
            } else {
                if (c >= 'A' && c <= 'Z') r->data[i] = (char)(c + 32);
            }
        }
        if (n <= Q_STR_INTERN_MAX_LEN) return q_str_intern_short(r);
        return r;
    }
    int64_t cap = n + 16;
    if (cap < 16) cap = 16;
    unsigned char *out = (unsigned char *)malloc((size_t)cap);
    if (!out) oom();
    int64_t len = 0;
    const unsigned char *p = (const unsigned char *)s->data;
    const unsigned char *end = p + n;
    bool prev_cased = false;
    while (p < end) {
        uint32_t cp = 0;
        int adv = q_utf8_decode_one(p, (int64_t)(end - p), &cp);
        if (adv <= 0) {
            q_casemap_put(&out, &len, &cap, p, 1);
            p += 1;
            prev_cased = false;
            continue;
        }
        uint32_t cps[3];
        int m;
        if (!upper && cp == 0x03A3) {
            bool next_cased = q_uni_following_cased(p + adv, end);
            cps[0] = (prev_cased && !next_cased) ? 0x03C2 : 0x03C3;
            m = 1;
        } else {
            m = upper ? Q_UNI_UPPER(cp, cps) : Q_UNI_LOWER(cp, cps);
            if (m == 0) { cps[0] = cp; m = 1; }
        }
        for (int k = 0; k < m; k++) q_casemap_put_cp(&out, &len, &cap, cps[k]);
        if (!q_uni_is_ign(cp)) prev_cased = q_uni_is_cased(cp);
        p += adv;
    }
    QStr r = q_str_new((const char *)out, len);
    free(out);
    return r;
}

QUILL_EXPORT QStr q_str_upper(QStr s) { return q_str_casemap(s, true); }

QUILL_EXPORT QStr q_str_lower(QStr s) { return q_str_casemap(s, false); }

Q_ALWAYS_INLINE bool q_sub_eq(const char *a, const char *b, int64_t n) {
    if (n == 4) {
        uint32_t x, y;
        memcpy(&x, a, 4);
        memcpy(&y, b, 4);
        return x == y;
    }
    if (n <= 8) {
        for (int64_t i = 1; i < n; i++) if (a[i] != b[i]) return false;
        return true;
    }
    return memcmp(a, b, (size_t)n) == 0;
}

/* First offset in [base, limit) starting a `needle` match, or NULL. SSE2
   filters candidate first bytes 16 at a time; the scalar tail and non-x86
   builds still check every start exactly once. */
static const char *q_find_sub_first(const char *base, const char *limit, QStr needle) {
    unsigned char first = (unsigned char)needle->data[0];
    int64_t n = needle->len;
    const char *p = base;
#if defined(__SSE2__)
    __m128i vfirst = _mm_set1_epi8((char)first);
    while (p + 16 <= limit) {
        int m = _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_loadu_si128((const void *)p), vfirst));
        while (m) {
            const char *cand = p + q_ctz32((unsigned)m);
            m &= m - 1;
            if (n == 1 || q_sub_eq(cand, needle->data, n)) return cand;
        }
        p += 16;
    }
#endif
    while (p < limit) {
        if ((unsigned char)*p == first && (n == 1 || q_sub_eq(p, needle->data, n))) return p;
        p++;
    }
    return NULL;
}

QUILL_EXPORT QStr q_str_replace(QStr s, QStr from, QStr to) {
    if (from->len == 0 || from->len > s->len) return q_str_retain(s);
    unsigned char first = (unsigned char)from->data[0];
    const char *base = s->data;
    const char *limit = base + (s->len - from->len + 1);

    /* Fast single-pass path when replacement has identical byte length. */
    if (from->len == to->len) {
        if (!q_find_sub_first(base, limit, from)) return q_str_retain(s);
        QStr r = q_str_new(base, s->len);
        const char *p = base;
        const char *next_ok = base;
        int64_t n = from->len;
        char *dst = r->data;
#if defined(__SSE2__)
        __m128i vfirst = _mm_set1_epi8((char)first);
        while (p + 16 <= limit) {
            int m = _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_loadu_si128((const void *)p), vfirst));
            while (m) {
                const char *cand = p + q_ctz32((unsigned)m);
                m &= m - 1;
                if (cand < next_ok) continue;
                if (n != 1 && !q_sub_eq(cand, from->data, n)) continue;
                q_copy_nc(dst + (cand - base), to->data, n);
                next_ok = cand + n;
            }
            p += 16;
        }
#endif
        while (p < limit) {
            if ((unsigned char)*p == first && p >= next_ok &&
                (n == 1 || q_sub_eq(p, from->data, n))) {
                q_copy_nc(dst + (p - base), to->data, n);
                next_ok = p + n;
            }
            p++;
        }
        return r;
    }

    int64_t count = 0;
    const char *p = base;
    while (p < limit) {
        const char *cand = (const char *)memchr(p, first, (size_t)(limit - p));
        if (!cand) break;
        if (from->len == 1 || memcmp(cand + 1, from->data + 1, (size_t)(from->len - 1)) == 0) {
            count++;
            p = cand + from->len;
        } else {
            p = cand + 1;
        }
    }
    if (count == 0) return q_str_retain(s);
    int64_t delta = q_mul_checked(count, to->len - from->len);
    int64_t n = q_add_checked(s->len, delta);
    if (n < 0) oom();
    if (n == 0) return q_empty_str;
    QStr r = q_str_alloc_raw(n);
    r->len = n; r->data[n] = 0;
    q_prefault_write(r->data, n);
    const char *src = base;
    char *dst = r->data;
    p = base;
    while (p < limit) {
        const char *cand = (const char *)memchr(p, first, (size_t)(limit - p));
        if (!cand) break;
        if (from->len == 1 || memcmp(cand + 1, from->data + 1, (size_t)(from->len - 1)) == 0) {
            size_t span = (size_t)(cand - src);
            if (span) { q_copy_nc(dst, src, (int64_t)span); dst += span; }
            if (to->len) { q_copy_nc(dst, to->data, to->len); dst += to->len; }
            src = cand + from->len;
            p = src;
        } else {
            p = cand + 1;
        }
    }
    size_t tail = (size_t)((base + s->len) - src);
    if (tail) q_copy_nc(dst, src, (int64_t)tail);
    return r;
}

QUILL_EXPORT QStr q_str_repeat(QStr s, int64_t n) {
    if (n <= 0 || s->len == 0) return q_empty_str;
    if (n == 1) return q_str_retain(s);
    int64_t total = q_mul_checked(s->len, n);
    QStr r = q_str_alloc_raw(total);
    r->len = total; r->data[total] = 0;
    for (int64_t i = 0; i < n; i++) memcpy(r->data + i * s->len, s->data, (size_t)s->len);
    return r;
}

/* UTF-8: strings store bytes; char_* operate on whole code points. */
static int64_t q_utf8_seq_len(unsigned char b) {
    if (b < 0x80) return 1;
    if ((b >> 5) == 0x6) return 2;
    if ((b >> 4) == 0xE) return 3;
    if ((b >> 3) == 0x1E) return 4;
    return 1; /* invalid lead byte: consume one */
}

typedef struct QAsciiChar {
    int64_t rc, len, cap;
    char data[2];
} QAsciiChar;
static QAsciiChar q_ascii_chars[128] = {
    { Q_RC_IMMORTAL, 1, 0, { (char)0, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)1, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)2, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)3, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)4, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)5, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)6, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)7, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)8, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)9, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)10, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)11, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)12, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)13, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)14, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)15, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)16, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)17, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)18, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)19, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)20, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)21, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)22, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)23, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)24, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)25, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)26, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)27, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)28, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)29, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)30, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)31, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)32, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)33, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)34, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)35, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)36, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)37, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)38, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)39, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)40, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)41, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)42, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)43, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)44, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)45, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)46, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)47, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)48, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)49, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)50, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)51, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)52, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)53, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)54, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)55, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)56, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)57, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)58, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)59, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)60, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)61, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)62, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)63, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)64, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)65, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)66, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)67, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)68, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)69, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)70, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)71, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)72, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)73, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)74, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)75, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)76, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)77, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)78, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)79, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)80, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)81, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)82, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)83, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)84, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)85, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)86, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)87, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)88, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)89, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)90, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)91, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)92, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)93, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)94, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)95, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)96, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)97, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)98, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)99, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)100, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)101, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)102, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)103, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)104, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)105, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)106, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)107, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)108, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)109, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)110, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)111, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)112, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)113, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)114, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)115, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)116, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)117, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)118, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)119, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)120, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)121, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)122, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)123, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)124, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)125, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)126, 0 } },
    { Q_RC_IMMORTAL, 1, 0, { (char)127, 0 } }
};

QUILL_EXPORT QStr q_str_char(QStr s, int64_t i) {
    if (i < 0) i += s->len;
    if (i < 0 || i >= s->len) {
        fprintf(stderr, "quill panic: string index %lld out of bounds (len %lld)\n",
                (long long)i, (long long)s->len);
        abort();
    }
    int64_t start = i;
    while (start > 0 && ((unsigned char)s->data[start] & 0xC0) == 0x80) start--;
    unsigned char b = (unsigned char)s->data[start];
    if (b < 0x80) return (QStr)&q_ascii_chars[b];
    int64_t n = q_utf8_seq_len(b);
    if (n > s->len - start) n = s->len - start;
    return q_str_new(s->data + start, n);
}

QUILL_EXPORT QArr *q_str_chars(QStr s) {
    QArr *a = q_arr_new((int64_t)sizeof(QStr), QK_STR);
    for (int64_t i = 0; i < s->len;) {
        int64_t n = q_utf8_seq_len((unsigned char)s->data[i]);
        if (n > s->len - i) n = s->len - i;
        unsigned char b = (unsigned char)s->data[i];
        QStr c = (b < 0x80) ? (QStr)&q_ascii_chars[b] : q_str_new(s->data + i, n);
        q_arr_push_raw(a, &c);
        i += n;
    }
    return a;
}

QUILL_EXPORT int64_t q_str_char_len(QStr s) {
    int64_t n = 0;
    for (int64_t i = 0; i < s->len; n++) {
        int64_t l = q_utf8_seq_len((unsigned char)s->data[i]);
        int64_t rem = s->len - i;
        if (l > rem) l = rem; /* truncated sequence: consume the remainder, like q_str_chars */
        if (l < 1) l = 1;
        i += l;
    }
    return n;
}

QUILL_EXPORT QStr q_int_to_str(int64_t v) {
    char buf[32];
    int n = snprintf(buf, sizeof buf, "%lld", (long long)v);
    return q_str_new(buf, n);
}

QUILL_EXPORT QStr q_float_to_str(double v) {
    char buf[64];
    int n = snprintf(buf, sizeof buf, "%.17g", v);
    if (n < 0) return q_empty_str;
    /* ensure there is a decimal point for floats */
    bool has_dot = false;
    for (int i = 0; i < n; i++) if (buf[i] == '.' || buf[i] == 'e' || buf[i] == 'E' || buf[i] == 'n' || buf[i] == 'i') has_dot = true;
    if (!has_dot) { buf[n++] = '.'; buf[n++] = '0'; }
    return q_str_new(buf, n);
}

QUILL_EXPORT QStr q_float_fmt(double v, int64_t decimals) {
    if (decimals < 0) decimals = 0;
    if (decimals > 17) decimals = 17;
    char fmt[16];
    int fn = snprintf(fmt, sizeof fmt, "%%.%lldf", (long long)decimals);
    if (fn < 0 || (size_t)fn >= sizeof fmt) return q_empty_str;
    int n = snprintf(NULL, 0, fmt, v);
    if (n < 0) return q_empty_str;
    /* %f can expand 1e308 to ~327 digits; size the buffer from snprintf's
       own count instead of truncating to a fixed stack buffer. */
    char *buf = (char *)malloc((size_t)n + 1);
    if (!buf) oom();
    int m = snprintf(buf, (size_t)n + 1, fmt, v);
    if (m != n) { free(buf); return q_empty_str; }
    QStr s = q_str_new(buf, (int64_t)n);
    free(buf);
    return s;
}

QUILL_EXPORT int64_t q_str_to_int(QStr s, bool *ok) {
    QStr t = q_str_trim(s);
    int64_t out = 0;
    bool good = t->len > 0 && t->len < 64;
    char buf[64];
    int64_t start = 0;
    if (good && (t->data[0] == '-' || t->data[0] == '+')) start = 1;
    if (start >= t->len) good = false;
    for (int64_t i = start; i < t->len && good; i++) {
        if (t->data[i] < '0' || t->data[i] > '9') good = false;
    }
    if (good) {
        memcpy(buf, t->data, (size_t)t->len); buf[t->len] = 0;
        char *end = NULL;
        errno = 0;
        long long v = strtoll(buf, &end, 10);
        if (!end || *end != 0 || errno == ERANGE) good = false;
        else out = (int64_t)v;
    }
    q_str_release(t);
    if (ok) *ok = good;
    return good ? out : 0;
}

/* Validate the whole string as an ASCII decimal float before strtod so
   embedded NUL, hex floats, inf/nan and trailing junk cannot pass. At
   least one mantissa digit is required; leading '+' and trailing/leading
   '.' decimal forms remain accepted like strtod. */
static bool q_float_syntax_ok(const char *d, int64_t n) {
    int64_t i = 0, mantissa_digits = 0;
    if (i < n && (d[i] == '+' || d[i] == '-')) i++;
    while (i < n && d[i] >= '0' && d[i] <= '9') { i++; mantissa_digits++; }
    if (i < n && d[i] == '.') {
        i++;
        while (i < n && d[i] >= '0' && d[i] <= '9') { i++; mantissa_digits++; }
    }
    if (mantissa_digits == 0) return false;
    if (i < n && (d[i] == 'e' || d[i] == 'E')) {
        i++;
        if (i < n && (d[i] == '+' || d[i] == '-')) i++;
        int64_t exp_digits = 0;
        while (i < n && d[i] >= '0' && d[i] <= '9') { i++; exp_digits++; }
        if (exp_digits == 0) return false;
    }
    return i == n;
}

QUILL_EXPORT double q_str_to_float(QStr s, bool *ok) {
    QStr t = q_str_trim(s);
    double v = 0.0;
    bool good = t->len > 0 && t->len < 120 && q_float_syntax_ok(t->data, t->len);
    char buf[128];
    if (good) {
        memcpy(buf, t->data, (size_t)t->len); buf[t->len] = 0;
        char *end = NULL;
        errno = 0;
        v = strtod(buf, &end);
        /* Reject overflow/NaN/Inf; valid IEEE-754 subnormals may set ERANGE. */
        good = end && *end == 0 && isfinite(v);
    }
    q_str_release(t);
    if (ok) *ok = good;
    return good ? v : 0.0;
}

QUILL_EXPORT QStr q_str_join(QStr sep, void **items, int64_t n) {
    if (n <= 0) return q_empty_str;
    int64_t total = (n > 1 && sep->len > 0) ? q_mul_checked(n - 1, sep->len) : 0;
    for (int64_t i = 0; i < n; i++) {
        QStr part = (QStr)items[i];
        total = q_add_checked(total, part->len);
    }
    if (total == 0) return q_empty_str;
    QStr out = q_str_alloc_raw(total);
    out->len = total;
    char *dst = out->data;
    q_prefault_write(dst, total);
    if (sep->len == 1) {
        char sc = sep->data[0];
        for (int64_t i = 0; i < n; i++) {
            if (i) *dst++ = sc;
            QStr part = (QStr)items[i];
            if (part->len > 0) {
                q_copy_nc(dst, part->data, part->len);
                dst += part->len;
            }
        }
        *dst = 0;
        return out;
    }
    for (int64_t i = 0; i < n; i++) {
        if (i) {
            q_copy_nc(dst, sep->data, sep->len);
            dst += sep->len;
        }
        QStr part = (QStr)items[i];
        if (part->len > 0) {
            q_copy_nc(dst, part->data, part->len);
            dst += part->len;
        }
    }
    *dst = 0;
    return out;
}

/* ---------- arrays ---------- */
static void q_elem_release(int32_t kind, void *p, QDropFn drop) {
    if (drop) drop(p);
    else if (kind == QK_STR) q_str_release(*(QStr *)p);
    else if (kind == QK_ARR) q_arr_release(*(QArr **)p);
    else if (kind == QK_MAP) { q_map_release_void(*(void **)p); }
    else if (kind == QK_JSON) { extern void q_json_release(QJson *); q_json_release(*(QJson **)p); }
}

QUILL_EXPORT QArr *q_arr_new(int64_t esz, int32_t kind) {
    QArr *a = NULL;
    QPoolTLS *t = &q_pool_tls;
    if (t->cache_ok && t->arr_pool) {
        a = (QArr *)t->arr_pool;
        t->arr_pool = a->data;
        t->arr_pool_len--;
    } else {
        a = (QArr *)malloc(sizeof(QArr));
        if (!a) oom();
    }
    q_rc_store(&a->rc, 1);
    a->len = 0;
    a->cap = 0;
    a->esz = esz;
    a->kind = kind;
    a->drop = NULL;
    a->retain = NULL;
    a->data = NULL;
    return a;
}

static void q_check_hooks(QDropFn drop, QRetainFn retain) {
    /* Element hooks must be a pair: without retain, shallow copies would
       share an element that the drop hook frees twice; without drop, the
       retain hook leaks every element. NULL/NULL (plain elements) is fine. */
    if ((drop == NULL) != (retain == NULL)) {
        q_panic_c("element hooks must be set as a drop/retain pair", 0);
    }
}

QUILL_EXPORT void q_arr_set_hooks(QArr *a, QDropFn drop, QRetainFn retain) {
    q_check_hooks(drop, retain);
    a->drop = drop;
    a->retain = retain;
}

QUILL_EXPORT QArr *q_arr_retain(QArr *a) {
    if (a) q_rc_inc(&a->rc);
    return a;
}

/* Return an already-empty array's data block and header to the per-thread
   pools. Element release (if any) is the caller's responsibility. */
static void q_arr_recycle(QPoolTLS *t, QArr *a) {
    if (t->cache_ok && a->esz == 8 && a->cap == 8 && a->data &&
        t->arr8_pool_len < Q_ARR8_POOL_MAX) {
        *(void **)a->data = t->arr8_pool;
        t->arr8_pool = a->data;
        t->arr8_pool_len++;
    } else {
        free(a->data);
    }
    if (t->cache_ok && t->arr_pool_len < Q_ARR_POOL_MAX) {
        a->data = t->arr_pool;
        t->arr_pool = a;
        t->arr_pool_len++;
    } else {
        free(a);
    }
}

static void q_arr_free_zero(QArr *a) {
    if (a->kind == QK_STR && !a->drop) {
        char *p = (char *)a->data;
        for (int64_t i = 0; i < a->len; i++, p += a->esz) {
            QStr s = *(QStr *)p;
            if (s && q_rc_load(&s->rc) != Q_RC_IMMORTAL && q_rc_dec(&s->rc) == 0)
                q_str_release_zero(s);
        }
    } else if (a->kind != QK_PLAIN || a->drop) {
        char *p = (char *)a->data;
        for (int64_t i = 0; i < a->len; i++, p += a->esz) q_elem_release(a->kind, p, a->drop);
    }
    q_arr_recycle(q_pool_get(), a);
}

QUILL_EXPORT void q_arr_release(QArr *a) {
    if (!a) return;
    if (q_rc_dec(&a->rc) > 0) return;
    q_rel_submit(Q_REL_ARR, a);
}

static void q_elem_retain(int32_t kind, void *p, QRetainFn retain) {
    if (retain) retain(p);
    else if (kind == QK_STR) q_str_retain(*(QStr *)p);
    else if (kind == QK_ARR) q_arr_retain(*(QArr **)p);
    else if (kind == QK_MAP) { q_map_retain_void(*(void **)p); }
    else if (kind == QK_JSON) { extern QJson *q_json_retain(QJson *); q_json_retain(*(QJson **)p); }
}

static inline void *q_arr_take8(void) {
    QPoolTLS *t = &q_pool_tls;
    if (t->cache_ok && t->arr8_pool) {
        void *p = t->arr8_pool;
        t->arr8_pool = *(void **)p;
        t->arr8_pool_len--;
        return p;
    }
    return NULL;
}

QUILL_EXPORT void q_arr_reserve(QArr *a, int64_t n) {
    if (n <= a->cap) return;
    /* Reserve exactly what was asked for: callers that pre-size a whole
       array (split, copy, deserialize) would otherwise waste up to ~2x. */
    int64_t nc = n;
    if (nc < 8) nc = 8;
    void *nd = NULL;
    if (a->cap == 0 && nc == 8 && a->esz == 8) nd = q_arr_take8();
    if (!nd) {
        nd = realloc(a->data, (size_t)q_mul_checked(nc, a->esz));
        if (!nd) oom();
    }
    a->data = nd;
    a->cap = nc;
}

static _Atomic bool q_cycle_check_enabled = false;
static void q_cycle_check_arr_put(QArr *a, const void *elem);
static void q_cycle_check_map_put(QMap *m, const void *val);

/* Most container elements are one pointer or one int64; avoid a PLT memcpy
   call for those while keeping the generic path for larger values. */
static inline void q_copy_elem(void *dst, const void *src, int64_t esz) {
    if (esz == 8) {
        uint64_t v;
        memcpy(&v, src, sizeof v);
        memcpy(dst, &v, sizeof v);
        return;
    }
    memcpy(dst, src, (size_t)esz);
}

QUILL_EXPORT void q_arr_push_raw(QArr *a, const void *elem) {
    if (a->kind == QK_ARR && *(QArr **)elem == a) q_panic_c("cycle: array contains itself", 0);
    if (atomic_load_explicit(&q_cycle_check_enabled, memory_order_relaxed)) q_cycle_check_arr_put(a, elem);
    if (a->len == a->cap) {
        int64_t nc = a->cap ? q_mul_checked(a->cap, 2) : 8;
        void *nd = NULL;
        if (a->cap == 0 && nc == 8 && a->esz == 8) nd = q_arr_take8();
        if (!nd) {
            nd = realloc(a->data, (size_t)q_mul_checked(nc, a->esz));
            if (!nd) oom();
        }
        a->data = nd;
        a->cap = nc;
    }
    q_copy_elem((char *)a->data + a->len * a->esz, elem, a->esz);
    a->len++;
}

QUILL_EXPORT void q_arr_pop_raw(QArr *a, void *out) {
    if (a->len == 0) {
        fputs("quill panic: pop on empty array\n", stderr);
        abort();
    }
    a->len--;
    q_copy_elem(out, (char *)a->data + a->len * a->esz, a->esz);
}

QUILL_EXPORT void q_arr_set_raw(QArr *a, int64_t i, const void *elem, bool retain_new) {
    if (a->kind == QK_ARR && *(QArr **)elem == a) q_panic_c("cycle: array contains itself", 0);
    if (atomic_load_explicit(&q_cycle_check_enabled, memory_order_relaxed)) q_cycle_check_arr_put(a, elem);
    void *slot = q_arr_at_raw(a, i);
    if (slot == elem) return; /* self-assignment must not change the refcount */
    if (retain_new && (a->kind != QK_PLAIN || a->retain)) q_elem_retain(a->kind, (void *)elem, a->retain);
    if (a->kind != QK_PLAIN || a->drop) q_elem_release(a->kind, slot, a->drop);
    q_copy_elem(slot, elem, a->esz);
}

QUILL_EXPORT void q_arr_get_raw(QArr *a, int64_t i, void *out) {
    q_copy_elem(out, q_arr_at_raw(a, i), a->esz);
}

QUILL_EXPORT void q_arr_clear(QArr *a) {
    if (a->kind != QK_PLAIN || a->drop) {
        char *p = (char *)a->data;
        for (int64_t i = 0; i < a->len; i++, p += a->esz) q_elem_release(a->kind, p, a->drop);
    }
    a->len = 0;
}

QUILL_EXPORT void q_arr_sort_raw(QArr *a, int (*cmp)(const void *, const void *)) {
    if (a->len > 1) qsort(a->data, (size_t)a->len, (size_t)a->esz, cmp);
}

QUILL_EXPORT QArr *q_arr_copy(QArr *a) {
    QArr *b = q_arr_new(a->esz, a->kind);
    b->drop = a->drop;
    b->retain = a->retain;
    if (a->len > 0) {
        b->cap = a->len;
        b->len = a->len;
        b->data = malloc((size_t)q_mul_checked(a->len, a->esz));
        if (!b->data) oom();
        memcpy(b->data, a->data, (size_t)q_mul_checked(a->len, a->esz));
        if (a->kind != QK_PLAIN || a->retain || a->drop) {
            char *p = (char *)b->data;
            for (int64_t i = 0; i < b->len; i++, p += b->esz) q_elem_retain(b->kind, p, b->retain);
        }
    }
    return b;
}

QUILL_EXPORT QArr *q_arr_slice(QArr *a, int64_t start, int64_t end) {
    if (start < 0) start += a->len;
    if (end < 0) end += a->len;
    if (start < 0) start = 0;
    if (end > a->len) end = a->len;
    QArr *b = q_arr_new(a->esz, a->kind);
    b->drop = a->drop;
    b->retain = a->retain;
    if (end > start) {
        int64_t n = end - start;
        b->cap = n; b->len = n;
        b->data = malloc((size_t)q_mul_checked(n, a->esz));
        if (!b->data) oom();
        memcpy(b->data, (char *)a->data + start * a->esz, (size_t)q_mul_checked(n, a->esz));
        if (a->kind != QK_PLAIN || a->retain || a->drop) {
            char *p = (char *)b->data;
            for (int64_t i = 0; i < n; i++, p += b->esz) q_elem_retain(b->kind, p, b->retain);
        }
    }
    return b;
}

/* ---------- maps (SwissTable-style control-byte open addressing) ---------- */
#define Q_CTRL_EMPTY   0x80u
#define Q_CTRL_DELETED 0xFEu
#define Q_CTRL_GROUP   16

typedef struct {
    int64_t key;
    int64_t val;
} QMapSlotII;

struct QMap {
    int64_t rc;
    int64_t cap;      /* 0 or power of two >= 16 */
    int64_t len;
    int64_t used;     /* len + tombstones */
    int64_t ksz;
    int64_t vsz;
    int64_t stride;   /* (store_hash ? 8 : 0) + align8(ksz) + vsz, aligned to 8 */
    int32_t kkind;
    int32_t vkind;
    bool store_hash;  /* false for plain 8-byte scalar keys without custom hooks */
    QDropFn vdrop;
    QRetainFn vretain;
    QHashFn khash;
    QEqFn keq;
    QDropFn kdrop;
    QRetainFn kretain;
    uint8_t *ctrl;    /* cap + 16 control bytes; ctrl[cap..cap+15] mirrors ctrl[0..15] */
    char *slots;      /* packed entry array: [opt uint64 hash][key][value] */
    uint32_t order_head; /* first occupied slot in insertion order; UINT32_MAX if empty */
    uint32_t order_tail; /* last occupied slot in insertion order; UINT32_MAX if empty */
    void *links;         /* [next cap][prev cap]: uint8_t when cap <= 128, else uint32_t */
    struct QMap *pool_next;
};

#define Q_MAP_LINK_END_U8 0xFFu

static inline uint32_t q_map_link_get(const QMap *m, int64_t idx, bool prev) {
    int64_t pos = (prev ? m->cap : 0) + idx;
    if (m->cap <= 128) {
        uint8_t v = ((const uint8_t *)m->links)[pos];
        return v == Q_MAP_LINK_END_U8 ? UINT32_MAX : (uint32_t)v;
    }
    return ((const uint32_t *)m->links)[pos];
}

static inline void q_map_link_set(QMap *m, int64_t idx, bool prev, uint32_t val) {
    int64_t pos = (prev ? m->cap : 0) + idx;
    if (m->cap <= 128) {
        ((uint8_t *)m->links)[pos] = val == UINT32_MAX ? Q_MAP_LINK_END_U8 : (uint8_t)val;
    } else {
        ((uint32_t *)m->links)[pos] = val;
    }
}

static inline uint32_t q_map_next_idx(const QMap *m, int64_t idx) {
    return q_map_link_get(m, idx, false);
}

static inline void q_map_update_layout(QMap *m) {
    m->store_hash = !(m->kkind == QK_PLAIN && m->ksz == (int64_t)sizeof(int64_t) && !m->khash && !m->keq);
    int64_t hdr = m->store_hash ? (int64_t)sizeof(uint64_t) : 0;
    int64_t kaligned = (m->ksz + 7) & ~INT64_C(7);
    m->stride = (hdr + kaligned + m->vsz + 7) & ~INT64_C(7);
}

static inline uint8_t q_ctrl_h2(uint64_t h) {
    return (uint8_t)(h >> 57); /* 0x00..0x7F (high bit 0) */
}

static inline void q_ctrl_set(QMap *m, int64_t idx, uint8_t tag) {
    m->ctrl[idx] = tag;
    if (idx < Q_CTRL_GROUP) m->ctrl[m->cap + idx] = tag;
}

static inline uint64_t *q_map_hash_ptr(const QMap *m, int64_t i) {
    return (uint64_t *)(m->slots + i * m->stride);
}
static inline void *q_map_key_ptr(const QMap *m, int64_t i) {
    return (void *)(m->slots + i * m->stride + (m->store_hash ? 8 : 0));
}
static inline void *q_map_val_ptr(const QMap *m, int64_t i) {
    return (void *)(m->slots + i * m->stride + (m->store_hash ? 8 : 0) + ((m->ksz + 7) & ~INT64_C(7)));
}

/* Opt-in cycle diagnosis: iterative DFS over built-in QArr/QMap values.
   Only reached when q_cycle_check_enabled is set by the caller; the normal
   path never walks the graph. Hooks and user structs stay opaque. */
QUILL_EXPORT void q_cycle_check_set(bool enabled) {
    atomic_store_explicit(&q_cycle_check_enabled, enabled, memory_order_relaxed);
}

typedef struct {
    void *p;
    int32_t kind;
} QCycleNode;

static inline uint64_t q_cycle_node_hash(const void *p, int32_t kind) {
    uint64_t x = (uint64_t)(uintptr_t)p ^ ((uint64_t)(uint32_t)kind * 0x9e3779b97f4a7c15ULL);
    x ^= x >> 33;
    x *= 0xff51afd7ed558ccdULL;
    x ^= x >> 33;
    return x;
}

static void q_cycle_push(QCycleNode **pstack, int64_t *pcap, QCycleNode *local,
                         int64_t *psp, void *p, int32_t kind) {
    if (*psp == *pcap) {
        int64_t ncap = *pcap * 2;
        QCycleNode *ns = (QCycleNode *)malloc((size_t)ncap * sizeof(QCycleNode));
        if (!ns) oom();
        memcpy(ns, *pstack, (size_t)*psp * sizeof(QCycleNode));
        if (*pstack != local) free(*pstack);
        *pstack = ns;
        *pcap = ncap;
    }
    (*pstack)[(*psp)++] = (QCycleNode){ p, kind };
}

static void q_cycle_seen_grow(QCycleNode **pseen, int64_t *pcap, QCycleNode *local) {
    int64_t ncap = *pcap * 2;
    QCycleNode *ns = (QCycleNode *)calloc((size_t)ncap, sizeof(QCycleNode));
    if (!ns) oom();
    uint64_t mask = (uint64_t)(ncap - 1);
    for (int64_t i = 0; i < *pcap; i++) {
        QCycleNode node = (*pseen)[i];
        if (!node.p) continue;
        uint64_t h = q_cycle_node_hash(node.p, node.kind) & mask;
        while (ns[h].p) h = (h + 1) & mask;
        ns[h] = node;
    }
    if (*pseen != local) free(*pseen);
    *pseen = ns;
    *pcap = ncap;
}

static bool q_cycle_reaches(void *start, int32_t start_kind, void *target, int32_t target_kind) {
    if (!start) return false;
    if (start == target && start_kind == target_kind) return true;
    if (start_kind != QK_ARR && start_kind != QK_MAP) return false;
    QCycleNode local_stack[64];
    QCycleNode *stack = local_stack;
    int64_t sp = 0, stack_cap = 64;
    QCycleNode local_seen[64];
    memset(local_seen, 0, sizeof local_seen);
    QCycleNode *seen = local_seen;
    int64_t seen_cap = 64, seen_len = 0;
    q_cycle_push(&stack, &stack_cap, local_stack, &sp, start, start_kind);
    bool found = false;
    while (sp > 0 && !found) {
        QCycleNode cur = stack[--sp];
        if (cur.p == target && cur.kind == target_kind) { found = true; break; }
        if ((seen_len + 1) * 4 >= seen_cap * 3) q_cycle_seen_grow(&seen, &seen_cap, local_seen);
        uint64_t mask = (uint64_t)(seen_cap - 1);
        uint64_t h = q_cycle_node_hash(cur.p, cur.kind) & mask;
        bool duplicate = false;
        while (seen[h].p) {
            if (seen[h].p == cur.p && seen[h].kind == cur.kind) { duplicate = true; break; }
            h = (h + 1) & mask;
        }
        if (duplicate) continue;
        seen[h] = cur;
        seen_len++;
        if (cur.kind == QK_ARR) {
            QArr *a = (QArr *)cur.p;
            if (a->esz != (int64_t)sizeof(void *) ||
                (a->kind != QK_ARR && a->kind != QK_MAP)) continue;
            for (int64_t i = 0; i < a->len; i++) {
                void *c = *(void **)((char *)a->data + i * a->esz);
                if (!c) continue;
                if (c == target && a->kind == target_kind) { found = true; break; }
                q_cycle_push(&stack, &stack_cap, local_stack, &sp, c, a->kind);
            }
        } else {
            QMap *m = (QMap *)cur.p;
            if (m->vsz != (int64_t)sizeof(void *) ||
                (m->vkind != QK_ARR && m->vkind != QK_MAP)) continue;
            for (int64_t i = 0; i < m->cap; i++) {
                if (m->ctrl[i] >= Q_CTRL_EMPTY) continue;
                void *c = *(void **)q_map_val_ptr(m, i);
                if (!c) continue;
                if (c == target && m->vkind == target_kind) { found = true; break; }
                q_cycle_push(&stack, &stack_cap, local_stack, &sp, c, m->vkind);
            }
        }
    }
    if (stack != local_stack) free(stack);
    if (seen != local_seen) free(seen);
    return found;
}

static void q_cycle_check_arr_put(QArr *a, const void *elem) {
    if ((a->kind != QK_ARR && a->kind != QK_MAP) || !elem) return;
    if (a->esz != (int64_t)sizeof(void *)) return;
    void *child = *(void *const *)elem;
    if (!child || child == a) return;
    if (q_cycle_reaches(child, a->kind, a, QK_ARR))
        q_panic_c("cycle: array would contain itself indirectly", 0);
}

static void q_cycle_check_map_put(QMap *m, const void *val) {
    if ((m->vkind != QK_ARR && m->vkind != QK_MAP) || !val) return;
    if (m->vsz != (int64_t)sizeof(void *)) return;
    void *child = *(void *const *)val;
    if (!child || child == m) return;
    if (q_cycle_reaches(child, m->vkind, m, QK_MAP))
        q_panic_c("cycle: map would contain itself indirectly", 0);
}

static inline uint64_t q_hash_i64_fast(int64_t k) {
    uint64_t x = (uint64_t)k * 0x9e3779b97f4a7c15ULL;
    return x ^ (x >> 32);
}

static uint64_t q_hash_bytes(const void *p, int64_t n) {
    const uint8_t *b = (const uint8_t *)p;
    uint64_t h = 1469598103934665603ULL;
    for (int64_t i = 0; i < n; i++) { h ^= b[i]; h *= 1099511628211ULL; }
    return h ? h : 1;
}

/* Chunked variant for short map keys: multiplies once per 8/4/2/1-byte
   chunk instead of once per byte. Never reads past the key's length. */
static inline uint64_t q_hash_str_key(const char *p, int64_t n) {
    uint64_t h = 1469598103934665603ULL ^ (uint64_t)n;
    while (n >= 8) {
        uint64_t w;
        memcpy(&w, p, 8);
        h ^= w;
        h *= 1099511628211ULL;
        p += 8;
        n -= 8;
    }
    if (n >= 4) {
        uint32_t w;
        memcpy(&w, p, 4);
        h ^= (uint64_t)w;
        h *= 1099511628211ULL;
        p += 4;
        n -= 4;
    }
    if (n >= 2) {
        uint16_t w;
        memcpy(&w, p, 2);
        h ^= (uint64_t)w;
        h *= 1099511628211ULL;
        p += 2;
        n -= 2;
    }
    if (n >= 1) {
        h ^= (uint8_t)*p;
        h *= 1099511628211ULL;
    }
    return h ? h : 1;
}

static uint64_t q_key_hash(QMap *m, const void *key) {
    if (m->khash) return m->khash(key);
    if (m->kkind == QK_STR) {
        QStr s = *(QStr *)key;
        return q_hash_str_key(s->data, s->len);
    }
    if (m->ksz == (int64_t)sizeof(int64_t)) {
        return q_hash_i64_fast(*(const int64_t *)key);
    }
    return q_hash_bytes(key, m->ksz);
}

static bool q_key_eq(QMap *m, const void *a, const void *b) {
    if (m->keq) return m->keq(a, b);
    if (m->kkind == QK_STR) return q_str_eq(*(QStr *)a, *(QStr *)b);
    if (m->ksz == (int64_t)sizeof(int64_t)) return *(const int64_t *)a == *(const int64_t *)b;
    return memcmp(a, b, (size_t)m->ksz) == 0;
}

#if !defined(__SSE2__)
static inline uint64_t q_swar_match(uint64_t word, uint8_t byte) {
    uint64_t x = word ^ (0x0101010101010101ULL * (uint64_t)byte);
    return (x - 0x0101010101010101ULL) & ~x & 0x8080808080808080ULL;
}
static inline int q_ctz64(uint64_t x) {
#if defined(__GNUC__) || defined(__clang__)
    return __builtin_ctzll(x);
#else
    int n = 0;
    while ((x & 1ULL) == 0) { x >>= 1; n++; }
    return n;
#endif
}
#endif

static inline int64_t q_map_find_empty_slot(QMap *m, uint64_t h) {
    int64_t mask = m->cap - 1;
    int64_t g = (int64_t)(h & (uint64_t)mask);
#if defined(__SSE2__)
    __m128i empty_v = _mm_set1_epi8((char)Q_CTRL_EMPTY);
    for (;;) {
        __m128i ctrl = _mm_loadu_si128((const __m128i *)(m->ctrl + g));
        unsigned em = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, empty_v));
        if (em) return (g + __builtin_ctz(em)) & mask;
        g = (g + 16) & mask;
    }
#else
    for (;;) {
        uint64_t w;
        memcpy(&w, m->ctrl + g, 8);
        uint64_t em = q_swar_match(w, Q_CTRL_EMPTY);
        if (em) return (g + (q_ctz64(em) >> 3)) & mask;
        g = (g + 8) & mask;
    }
#endif
}

#define Q_MAP_POOL_MAX 256

QUILL_EXPORT QMap *q_map_new2(int64_t ksz, int64_t vsz, int32_t kkind, int32_t vkind) {
    QMap *m = NULL;
    QPoolTLS *t = &q_pool_tls;
    if (t->cache_ok && t->map_pool) {
        m = t->map_pool;
        t->map_pool = m->pool_next;
        t->map_pool_len--;
    }
    if (m) {
        memset(m, 0, sizeof(QMap));
    } else {
        m = (QMap *)calloc(1, sizeof(QMap));
        if (!m) oom();
    }
    q_rc_store(&m->rc, 1);
    m->ksz = ksz;
    m->vsz = vsz;
    m->kkind = kkind;
    m->vkind = vkind;
    m->order_head = UINT32_MAX;
    m->order_tail = UINT32_MAX;
    q_map_update_layout(m);
    return m;
}

QUILL_EXPORT QMap *q_map_new(int64_t esz, int32_t kkind, int32_t vkind) {
    return q_map_new2((kkind == QK_STR) ? (int64_t)sizeof(QStr) : (int64_t)sizeof(int64_t), esz, kkind, vkind);
}

QUILL_EXPORT void q_map_set_key_hooks(QMap *m, QHashFn hash, QEqFn eq, QDropFn drop, QRetainFn retain) {
    if (m->cap != 0) q_panic_c("cannot change map key hooks after allocation", 0);
    q_check_hooks(drop, retain);
    m->khash = hash;
    m->keq = eq;
    m->kdrop = drop;
    m->kretain = retain;
    q_map_update_layout(m);
}

QUILL_EXPORT void q_map_set_hooks(QMap *m, QDropFn drop, QRetainFn retain) {
    q_check_hooks(drop, retain);
    m->vdrop = drop;
    m->vretain = retain;
}

QUILL_EXPORT QMap *q_map_retain(QMap *m) {
    if (m) q_rc_inc(&m->rc);
    return m;
}

QUILL_EXPORT void *q_map_retain_void(void *m) { return q_map_retain((QMap *)m); }

/* Cap-16 storage blocks are by far the most common for small objects, so
   keep a few per thread instead of freeing and re-allocating them on every
   parse/release cycle. Only the 448-byte layout (stride 24, hashed keys) is
   pooled; all other sizes use malloc/free as before. */
static inline void *q_map_take16(void) {
    QPoolTLS *t = &q_pool_tls;
    if (t->cache_ok && t->map16_pool) {
        void *p = t->map16_pool;
        t->map16_pool = *(void **)p;
        t->map16_pool_len--;
        return p;
    }
    return NULL;
}

static inline void q_map_give16(QPoolTLS *t, void *ctrl) {
    if (t->cache_ok && t->map16_pool_len < Q_MAP16_POOL_MAX) {
        *(void **)ctrl = t->map16_pool;
        t->map16_pool = ctrl;
        t->map16_pool_len++;
    } else {
        free(ctrl);
    }
}

static void q_map_rehash(QMap *m, int64_t newcap) {
    if (newcap > (int64_t)UINT32_MAX) oom();
    QMap old = *m;
    int64_t stride = m->stride;
    bool store_hash = m->store_hash;
    bool small = newcap <= 128;

    m->cap = newcap;
    /* One allocation holds the control bytes (cap + group), the slot array
       and the insertion-order links. cap is a multiple of 16, so all
       sections stay aligned. Small maps (cap <= 128) use 1-byte links. */
    int64_t link_width = small ? (int64_t)sizeof(uint8_t) : (int64_t)sizeof(uint32_t);
    int64_t storage = q_add_checked(q_add_checked(newcap, Q_CTRL_GROUP), q_mul_checked(newcap, stride));
    storage = q_add_checked(storage, q_mul_checked(newcap, 2 * link_width));
    m->ctrl = NULL;
    if (newcap == 16 && store_hash && stride == 24) m->ctrl = (uint8_t *)q_map_take16();
    if (!m->ctrl) {
        m->ctrl = (uint8_t *)malloc((size_t)storage);
        if (!m->ctrl) oom();
    }
    memset(m->ctrl, Q_CTRL_EMPTY, (size_t)newcap + Q_CTRL_GROUP);
    m->slots = (char *)(m->ctrl + newcap + Q_CTRL_GROUP);
    m->links = (void *)(m->slots + newcap * stride);
    m->len = 0;
    m->used = 0;
    m->order_head = UINT32_MAX;
    m->order_tail = UINT32_MAX;

    if (old.cap > 0) {
        for (uint32_t oldidx = old.order_head; oldidx != UINT32_MAX;
             oldidx = q_map_next_idx(&old, (int64_t)oldidx)) {
            uint8_t tag = old.ctrl[oldidx];
            char *os = old.slots + (int64_t)oldidx * stride;
            uint64_t h = store_hash ? *(const uint64_t *)os : q_hash_i64_fast(*(const int64_t *)os);
            int64_t idx = q_map_find_empty_slot(m, h);
            q_ctrl_set(m, idx, tag);
            memcpy(m->slots + idx * stride, os, (size_t)stride);
            q_map_link_set(m, idx, true, m->order_tail);
            q_map_link_set(m, idx, false, UINT32_MAX);
            if (m->order_tail != UINT32_MAX) q_map_link_set(m, (int64_t)m->order_tail, false, (uint32_t)idx);
            else m->order_head = (uint32_t)idx;
            m->order_tail = (uint32_t)idx;
            m->len++;
            m->used++;
        }
        if (old.cap == 16 && store_hash && stride == 24) q_map_give16(&q_pool_tls, old.ctrl);
        else free(old.ctrl); /* slots/links live inside the same block as ctrl */
    }
}

static inline void q_map_maybe_grow(QMap *m) {
    if (m->cap == 0 || (m->used + 1) * 8 > m->cap * 7) {
        int64_t nc;
        if (m->cap == 0) nc = 16;
        else if (m->len * 2 < m->cap) nc = m->cap; /* clear tombstones without doubling */
        else nc = q_mul_checked(m->cap, 2);
        q_map_rehash(m, nc);
    }
}

QUILL_EXPORT void q_map_reserve(QMap *m, int64_t n) {
    if (!m || n <= 0) return;
    if (n > INT64_MAX / 16) oom();
    int64_t want = m->cap ? m->cap : 16;
    while (want * 7 < n * 8) want = q_mul_checked(want, 2);
    if (want > m->cap) q_map_rehash(m, want);
}

static int64_t q_map_find_slot(QMap *m, const void *key, uint64_t h, int64_t *first_tomb, int64_t *empty_at) {
    if (m->cap == 0) return -1;
    uint8_t h2 = q_ctrl_h2(h);
    int64_t mask = m->cap - 1;
    int64_t g = (int64_t)(h & (uint64_t)mask);
    int64_t tomb = -1;
#if defined(__SSE2__)
    __m128i match_v = _mm_set1_epi8((char)h2);
    __m128i empty_v = _mm_set1_epi8((char)Q_CTRL_EMPTY);
    __m128i del_v = _mm_set1_epi8((char)Q_CTRL_DELETED);
    for (;;) {
        __m128i ctrl = _mm_loadu_si128((const __m128i *)(m->ctrl + g));
        unsigned mm = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, match_v));
        while (mm) {
            int bit = __builtin_ctz(mm);
            int64_t idx = (g + bit) & mask;
            if ((!m->store_hash || *q_map_hash_ptr(m, idx) == h) &&
                q_key_eq(m, q_map_key_ptr(m, idx), key)) {
                if (first_tomb) *first_tomb = tomb;
                return idx;
            }
            mm &= mm - 1;
        }
        unsigned em = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, empty_v));
        if (em) {
            if (empty_at) *empty_at = (g + __builtin_ctz(em)) & mask;
            if (first_tomb) {
                if (tomb < 0) {
                    unsigned dm = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, del_v));
                    if (dm) tomb = (g + __builtin_ctz(dm)) & mask;
                }
                *first_tomb = tomb;
            }
            return -1;
        }
        if (first_tomb && tomb < 0) {
            unsigned dm = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, del_v));
            if (dm) tomb = (g + __builtin_ctz(dm)) & mask;
        }
        g = (g + 16) & mask;
    }
#else
    for (;;) {
        uint64_t w;
        memcpy(&w, m->ctrl + g, 8);
        uint64_t mm = q_swar_match(w, h2);
        while (mm) {
            int bit = q_ctz64(mm) >> 3;
            int64_t idx = (g + bit) & mask;
            if ((!m->store_hash || *q_map_hash_ptr(m, idx) == h) &&
                q_key_eq(m, q_map_key_ptr(m, idx), key)) {
                if (first_tomb) *first_tomb = tomb;
                return idx;
            }
            mm &= mm - 1;
        }
        uint64_t em = q_swar_match(w, Q_CTRL_EMPTY);
        if (em) {
            if (empty_at) *empty_at = (g + (q_ctz64(em) >> 3)) & mask;
            if (first_tomb) {
                if (tomb < 0) {
                    uint64_t dm = q_swar_match(w, Q_CTRL_DELETED);
                    if (dm) tomb = (g + (q_ctz64(dm) >> 3)) & mask;
                }
                *first_tomb = tomb;
            }
            return -1;
        }
        if (first_tomb && tomb < 0) {
            uint64_t dm = q_swar_match(w, Q_CTRL_DELETED);
            if (dm) tomb = (g + (q_ctz64(dm) >> 3)) & mask;
        }
        g = (g + 8) & mask;
    }
#endif
}

QUILL_EXPORT bool q_map_get_raw(QMap *m, const void *key, void *out) {
    if (!m) return false;
    uint64_t h = q_key_hash(m, key);
    int64_t idx = q_map_find_slot(m, key, h, NULL, NULL);
    if (idx < 0) return false;
    if (out) memcpy(out, q_map_val_ptr(m, idx), (size_t)m->vsz);
    return true;
}

QUILL_EXPORT bool q_map_has_raw(QMap *m, const void *key) {
    if (!m) return false;
    return q_map_find_slot(m, key, q_key_hash(m, key), NULL, NULL) >= 0;
}

/* retain_new=true implements q_map_set_raw (caller keeps its references).
   retain_new=false transfers fresh key/value ownership into the map. */
static void q_map_set_impl(QMap *m, const void *key, const void *val, bool retain_new) {
    if (m->vkind == QK_MAP && val != NULL && *(QMap *const *)val == m)
        q_panic_c("cycle: map contains itself", 0);
    if (atomic_load_explicit(&q_cycle_check_enabled, memory_order_relaxed)) q_cycle_check_map_put(m, val);
    q_map_maybe_grow(m);
    uint64_t h = q_key_hash(m, key);
    int64_t tomb = -1, empty_at = -1;
    int64_t idx = q_map_find_slot(m, key, h, &tomb, &empty_at);
    if (idx >= 0) {
        void *slot = q_map_val_ptr(m, idx);
        if (slot == val) {
            if (!retain_new && (m->kkind != QK_PLAIN || m->kdrop)) q_elem_release(m->kkind, (void *)key, m->kdrop);
            return; /* self-assignment must not change the refcount */
        }
        if (retain_new && (m->vkind != QK_PLAIN || m->vretain)) q_elem_retain(m->vkind, (void *)val, m->vretain);
        if (m->vkind != QK_PLAIN || m->vdrop) q_elem_release(m->vkind, slot, m->vdrop);
        if (!retain_new && (m->kkind != QK_PLAIN || m->kdrop)) q_elem_release(m->kkind, (void *)key, m->kdrop);
        memcpy(slot, val, (size_t)m->vsz);
        return;
    }
    if (tomb >= 0) idx = tomb;
    else { idx = empty_at; m->used++; }
    q_ctrl_set(m, idx, q_ctrl_h2(h));
    if (m->store_hash) *q_map_hash_ptr(m, idx) = h;
    void *kp = q_map_key_ptr(m, idx);
    void *vp = q_map_val_ptr(m, idx);
    memcpy(kp, key, (size_t)m->ksz);
    if (retain_new && (m->kkind != QK_PLAIN || m->kretain)) q_elem_retain(m->kkind, kp, m->kretain);
    memcpy(vp, val, (size_t)m->vsz);
    if (retain_new && (m->vkind != QK_PLAIN || m->vretain)) q_elem_retain(m->vkind, vp, m->vretain);
    q_map_link_set(m, idx, true, m->order_tail);
    q_map_link_set(m, idx, false, UINT32_MAX);
    if (m->order_tail != UINT32_MAX) q_map_link_set(m, (int64_t)m->order_tail, false, (uint32_t)idx);
    else m->order_head = (uint32_t)idx;
    m->order_tail = (uint32_t)idx;
    m->len++;
}

QUILL_EXPORT void q_map_set_raw(QMap *m, const void *key, const void *val) {
    q_map_set_impl(m, key, val, true);
}

static inline void q_map_unlink(QMap *m, int64_t idx) {
    uint32_t p = q_map_link_get(m, idx, true);
    uint32_t n = q_map_link_get(m, idx, false);
    if (p != UINT32_MAX) q_map_link_set(m, (int64_t)p, false, n);
    else m->order_head = n;
    if (n != UINT32_MAX) q_map_link_set(m, (int64_t)n, true, p);
    else m->order_tail = p;
}

QUILL_EXPORT bool q_map_del_raw(QMap *m, const void *key) {
    uint64_t h = q_key_hash(m, key);
    int64_t idx = q_map_find_slot(m, key, h, NULL, NULL);
    if (idx < 0) return false;
    if (m->kkind != QK_PLAIN || m->kdrop) q_elem_release(m->kkind, q_map_key_ptr(m, idx), m->kdrop);
    if (m->vkind != QK_PLAIN || m->vdrop) q_elem_release(m->vkind, q_map_val_ptr(m, idx), m->vdrop);
    q_ctrl_set(m, idx, Q_CTRL_DELETED);
    q_map_unlink(m, idx);
    m->len--;
    return true;
}

/* Specialized fast path for Map[int, int]: 16-byte slots, no hooks, no memcpy. */
QUILL_EXPORT void q_map_set_ii(QMap *m, int64_t key, int64_t val) {
    q_map_maybe_grow(m);
    uint64_t h = q_hash_i64_fast(key);
    uint8_t h2 = q_ctrl_h2(h);
    int64_t mask = m->cap - 1;
    int64_t g = (int64_t)(h & (uint64_t)mask);
    int64_t tomb = -1;
    QMapSlotII *slots = (QMapSlotII *)m->slots;
    if (m->ctrl[g] == h2 && slots[g].key == key) {
        slots[g].val = val;
        return;
    }
#if defined(__SSE2__)
    __m128i match_v = _mm_set1_epi8((char)h2);
    __m128i empty_v = _mm_set1_epi8((char)Q_CTRL_EMPTY);
    __m128i del_v = _mm_set1_epi8((char)Q_CTRL_DELETED);
    for (;;) {
        __m128i ctrl = _mm_loadu_si128((const __m128i *)(m->ctrl + g));
        unsigned mm = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, match_v));
        while (mm) {
            int64_t idx = (g + __builtin_ctz(mm)) & mask;
            if (slots[idx].key == key) {
                slots[idx].val = val;
                return;
            }
            mm &= mm - 1;
        }
        unsigned em = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, empty_v));
        if (em) {
            int64_t idx;
            if (tomb >= 0) {
                idx = tomb;
            } else {
                unsigned dm = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, del_v));
                if (dm) idx = (g + __builtin_ctz(dm)) & mask;
                else { idx = (g + __builtin_ctz(em)) & mask; m->used++; }
            }
            q_ctrl_set(m, idx, h2);
            slots[idx].key = key;
            slots[idx].val = val;
            q_map_link_set(m, idx, true, m->order_tail);
            q_map_link_set(m, idx, false, UINT32_MAX);
            if (m->order_tail != UINT32_MAX) q_map_link_set(m, (int64_t)m->order_tail, false, (uint32_t)idx);
            else m->order_head = (uint32_t)idx;
            m->order_tail = (uint32_t)idx;
            m->len++;
            return;
        }
        if (tomb < 0) {
            unsigned dm = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, del_v));
            if (dm) tomb = (g + __builtin_ctz(dm)) & mask;
        }
        g = (g + 16) & mask;
    }
#else
    for (;;) {
        uint64_t w;
        memcpy(&w, m->ctrl + g, 8);
        uint64_t mm = q_swar_match(w, h2);
        while (mm) {
            int64_t idx = (g + (q_ctz64(mm) >> 3)) & mask;
            if (slots[idx].key == key) {
                slots[idx].val = val;
                return;
            }
            mm &= mm - 1;
        }
        uint64_t em = q_swar_match(w, Q_CTRL_EMPTY);
        if (em) {
            int64_t idx;
            if (tomb >= 0) {
                idx = tomb;
            } else {
                uint64_t dm = q_swar_match(w, Q_CTRL_DELETED);
                if (dm) idx = (g + (q_ctz64(dm) >> 3)) & mask;
                else { idx = (g + (q_ctz64(em) >> 3)) & mask; m->used++; }
            }
            q_ctrl_set(m, idx, h2);
            slots[idx].key = key;
            slots[idx].val = val;
            q_map_link_set(m, idx, true, m->order_tail);
            q_map_link_set(m, idx, false, UINT32_MAX);
            if (m->order_tail != UINT32_MAX) q_map_link_set(m, (int64_t)m->order_tail, false, (uint32_t)idx);
            else m->order_head = (uint32_t)idx;
            m->order_tail = (uint32_t)idx;
            m->len++;
            return;
        }
        if (tomb < 0) {
            uint64_t dm = q_swar_match(w, Q_CTRL_DELETED);
            if (dm) tomb = (g + (q_ctz64(dm) >> 3)) & mask;
        }
        g = (g + 8) & mask;
    }
#endif
}

QUILL_EXPORT bool q_map_get_ii(QMap *m, int64_t key, int64_t *out) {
    if (m->cap == 0) return false;
    uint64_t h = q_hash_i64_fast(key);
    uint8_t h2 = q_ctrl_h2(h);
    int64_t mask = m->cap - 1;
    int64_t g = (int64_t)(h & (uint64_t)mask);
    const QMapSlotII *slots = (const QMapSlotII *)m->slots;
    if (m->ctrl[g] == h2 && slots[g].key == key) {
        if (out) *out = slots[g].val;
        return true;
    }
#if defined(__SSE2__)
    __m128i match_v = _mm_set1_epi8((char)h2);
    __m128i empty_v = _mm_set1_epi8((char)Q_CTRL_EMPTY);
    for (;;) {
        __m128i ctrl = _mm_loadu_si128((const __m128i *)(m->ctrl + g));
        unsigned mm = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, match_v));
        while (mm) {
            int64_t idx = (g + __builtin_ctz(mm)) & mask;
            if (slots[idx].key == key) {
                if (out) *out = slots[idx].val;
                return true;
            }
            mm &= mm - 1;
        }
        if (_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, empty_v))) return false;
        g = (g + 16) & mask;
    }
#else
    for (;;) {
        uint64_t w;
        memcpy(&w, m->ctrl + g, 8);
        uint64_t mm = q_swar_match(w, h2);
        while (mm) {
            int64_t idx = (g + (q_ctz64(mm) >> 3)) & mask;
            if (slots[idx].key == key) {
                if (out) *out = slots[idx].val;
                return true;
            }
            mm &= mm - 1;
        }
        if (q_swar_match(w, Q_CTRL_EMPTY)) return false;
        g = (g + 8) & mask;
    }
#endif
}

QUILL_EXPORT bool q_map_has_ii(QMap *m, int64_t key) {
    return q_map_get_ii(m, key, NULL);
}

QUILL_EXPORT bool q_map_del_ii(QMap *m, int64_t key) {
    if (m->cap == 0) return false;
    uint64_t h = q_hash_i64_fast(key);
    uint8_t h2 = q_ctrl_h2(h);
    int64_t mask = m->cap - 1;
    int64_t g = (int64_t)(h & (uint64_t)mask);
    const QMapSlotII *slots = (const QMapSlotII *)m->slots;
#if defined(__SSE2__)
    __m128i match_v = _mm_set1_epi8((char)h2);
    __m128i empty_v = _mm_set1_epi8((char)Q_CTRL_EMPTY);
    for (;;) {
        __m128i ctrl = _mm_loadu_si128((const __m128i *)(m->ctrl + g));
        unsigned mm = (unsigned)_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, match_v));
        while (mm) {
            int64_t idx = (g + __builtin_ctz(mm)) & mask;
            if (slots[idx].key == key) {
                q_ctrl_set(m, idx, Q_CTRL_DELETED);
                q_map_unlink(m, idx);
                m->len--;
                return true;
            }
            mm &= mm - 1;
        }
        if (_mm_movemask_epi8(_mm_cmpeq_epi8(ctrl, empty_v))) return false;
        g = (g + 16) & mask;
    }
#else
    for (;;) {
        uint64_t w;
        memcpy(&w, m->ctrl + g, 8);
        uint64_t mm = q_swar_match(w, h2);
        while (mm) {
            int64_t idx = (g + (q_ctz64(mm) >> 3)) & mask;
            if (slots[idx].key == key) {
                q_ctrl_set(m, idx, Q_CTRL_DELETED);
                q_map_unlink(m, idx);
                m->len--;
                return true;
            }
            mm &= mm - 1;
        }
        if (q_swar_match(w, Q_CTRL_EMPTY)) return false;
        g = (g + 8) & mask;
    }
#endif
}

QUILL_EXPORT int64_t q_map_len(QMap *m) { return m ? m->len : 0; }

static int64_t q_map_nth(QMap *m, int64_t n) {
    if (!m || n < 0 || n >= m->len) return -1;
    uint32_t idx = m->order_head;
    while (n > 0 && idx != UINT32_MAX) {
        idx = q_map_next_idx(m, (int64_t)idx);
        n--;
    }
    return idx == UINT32_MAX ? -1 : (int64_t)idx;
}

QUILL_EXPORT void q_map_key_at(QMap *m, int64_t i, void *out) {
    int64_t idx = q_map_nth(m, i);
    if (idx < 0) return;
    memcpy(out, q_map_key_ptr(m, idx), (size_t)m->ksz);
    if (m->kkind != QK_PLAIN || m->kretain) q_elem_retain(m->kkind, out, m->kretain);
}

QUILL_EXPORT void q_map_val_at(QMap *m, int64_t i, void *out) {
    int64_t idx = q_map_nth(m, i);
    if (idx < 0) return;
    memcpy(out, q_map_val_ptr(m, idx), (size_t)m->vsz);
    if (m->vkind != QK_PLAIN || m->vretain) q_elem_retain(m->vkind, out, m->vretain);
}

/* Keys in insertion order. */
QUILL_EXPORT void q_map_keys_into(QMap *m, QArr *out) {
    if (!m || m->len == 0) return;
    q_arr_reserve(out, q_add_checked(out->len, m->len));
    char *dst = (char *)out->data + out->len * out->esz;
    bool need_ret = (m->kkind != QK_PLAIN || m->kretain);
    for (uint32_t i = m->order_head; i != UINT32_MAX; i = q_map_next_idx(m, (int64_t)i)) {
        void *k = q_map_key_ptr(m, (int64_t)i);
        memcpy(dst, k, (size_t)m->ksz);
        if (need_ret) q_elem_retain(m->kkind, dst, m->kretain);
        dst += out->esz;
    }
    out->len += m->len;
}

QUILL_EXPORT void q_map_vals_into(QMap *m, QArr *out) {
    if (!m || m->len == 0) return;
    q_arr_reserve(out, q_add_checked(out->len, m->len));
    char *dst = (char *)out->data + out->len * out->esz;
    bool need_ret = (m->vkind != QK_PLAIN || m->vretain);
    for (uint32_t i = m->order_head; i != UINT32_MAX; i = q_map_next_idx(m, (int64_t)i)) {
        void *v = q_map_val_ptr(m, (int64_t)i);
        memcpy(dst, v, (size_t)m->vsz);
        if (need_ret) q_elem_retain(m->vkind, dst, m->vretain);
        dst += out->esz;
    }
    out->len += m->len;
}

QUILL_EXPORT void q_map_clear(QMap *m) {
    if (!m || m->cap == 0) return;
    if (m->kdrop || m->vdrop || m->kkind != QK_PLAIN || m->vkind != QK_PLAIN) {
        for (int64_t i = 0; i < m->cap; i++) {
            if (m->ctrl[i] < Q_CTRL_EMPTY) {
                if (m->kkind != QK_PLAIN || m->kdrop) q_elem_release(m->kkind, q_map_key_ptr(m, i), m->kdrop);
                if (m->vkind != QK_PLAIN || m->vdrop) q_elem_release(m->vkind, q_map_val_ptr(m, i), m->vdrop);
            }
        }
    }
    memset(m->ctrl, Q_CTRL_EMPTY, (size_t)m->cap + Q_CTRL_GROUP);
    m->len = 0;
    m->used = 0;
    m->order_head = UINT32_MAX;
    m->order_tail = UINT32_MAX;
}

static void q_map_free_zero(QMap *m) {
    q_map_clear(m);
    QPoolTLS *t = q_pool_get();
    if (m->cap == 16 && m->store_hash && m->stride == 24 && m->ctrl) {
        q_map_give16(t, m->ctrl);
    } else {
        free(m->ctrl); /* slots live inside the same block as ctrl */
    }
    if (t->cache_ok && t->map_pool_len < Q_MAP_POOL_MAX) {
        memset(m, 0, sizeof(QMap));
        m->pool_next = t->map_pool;
        t->map_pool = m;
        t->map_pool_len++;
        return;
    }
    free(m);
}

static void q_rel_process_item(QRelItem it) {
    if (it.kind == Q_REL_ARR) q_arr_free_zero((QArr *)it.p);
    else q_map_free_zero((QMap *)it.p);
}

QUILL_EXPORT void q_map_release(QMap *m) {
    if (!m) return;
    if (q_rc_dec(&m->rc) > 0) return;
    q_rel_submit(Q_REL_MAP, m);
}

QUILL_EXPORT void q_map_release_void(void *m) { q_map_release((QMap *)m); }

/* ---------- hash helpers for generated key hooks ---------- */
QUILL_EXPORT uint64_t q_hash_mix(uint64_t h, uint64_t v) {
    h ^= v + 0x9e3779b97f4a7c15ULL + (h << 6) + (h >> 2);
    return h ? h : 1;
}
QUILL_EXPORT uint64_t q_hash_i64(int64_t v) { return q_hash_mix(1469598103934665603ULL, (uint64_t)v); }
QUILL_EXPORT uint64_t q_hash_f64(double v) { if (v == 0.0) v = 0.0; uint64_t b; memcpy(&b, &v, sizeof b); return q_hash_mix(1469598103934665603ULL, b); }
QUILL_EXPORT uint64_t q_hash_bool(bool v) { return q_hash_mix(1469598103934665603ULL, v ? 1 : 0); }
QUILL_EXPORT uint64_t q_hash_str(QStr s) { return q_hash_mix(q_hash_bytes(s->data, s->len), (uint64_t)s->len); }
QUILL_EXPORT bool q_eq_i64(int64_t a, int64_t b) { return a == b; }
QUILL_EXPORT bool q_eq_f64(double a, double b) { return a == b; }
QUILL_EXPORT bool q_eq_bool(bool a, bool b) { return a == b; }
QUILL_EXPORT bool q_eq_str(QStr a, QStr b) { return q_str_eq(a, b); }

/* ---------- IO and system ---------- */
QUILL_EXPORT void q_print_str(QStr s) { fwrite(s->data, 1, (size_t)s->len, stdout); }
QUILL_EXPORT void q_print_int(int64_t v) { printf("%lld", (long long)v); }
QUILL_EXPORT void q_print_float(double v) { QStr s = q_float_to_str(v); fwrite(s->data, 1, (size_t)s->len, stdout); q_str_release(s); }
QUILL_EXPORT void q_print_bool(bool v) { fputs(v ? "true" : "false", stdout); }
QUILL_EXPORT void q_println(void) { fputc('\n', stdout); }
QUILL_EXPORT void q_eprint_str(QStr s) { fwrite(s->data, 1, (size_t)s->len, stderr); }
QUILL_EXPORT void q_eprint_int(int64_t v) { fprintf(stderr, "%lld", (long long)v); }
QUILL_EXPORT void q_eprint_float(double v) { QStr s = q_float_to_str(v); fwrite(s->data, 1, (size_t)s->len, stderr); q_str_release(s); }
QUILL_EXPORT void q_eprint_bool(bool v) { fputs(v ? "true" : "false", stderr); }
QUILL_EXPORT void q_eprintln(void) { fputc('\n', stderr); }

QUILL_EXPORT QStr q_read_line(void) {
    size_t cap = 128, len = 0;
    char *buf = (char *)malloc(cap);
    if (!buf) oom();
    int c;
    while ((c = fgetc(stdin)) != EOF && c != '\n') {
        if (len + 1 >= cap) { cap = (size_t)q_mul_checked((int64_t)cap, 2); buf = (char *)realloc(buf, cap); if (!buf) oom(); }
        buf[len++] = (char)c;
    }
    if (len > 0 && buf[len - 1] == '\r') len--;
    if (c == EOF && len == 0) { free(buf); return q_empty_str; }
    QStr s = q_str_new(buf, (int64_t)len);
    free(buf);
    return s;
}

/* Runtime strings may contain embedded NULs (binary data is legal
   elsewhere), but C path/host APIs would silently stop at the first NUL and
   operate on a different target. Reject those before calling libc; an empty
   string remains valid so existing "" semantics are unchanged. */
static inline bool q_str_cstr_ok(QStr s) {
    return s != NULL && memchr(s->data, '\0', (size_t)s->len) == NULL;
}

QUILL_EXPORT QStr q_read_file(QStr path, bool *ok) {
    if (!q_str_cstr_ok(path)) { if (ok) *ok = false; return q_empty_str; }
    FILE *f = fopen(path->data, "rb");
    if (!f) { if (ok) *ok = false; return q_empty_str; }
    int64_t cap = 4096;
    int64_t len = 0;
    char *buf = (char *)malloc((size_t)cap);
    if (!buf) { fclose(f); oom(); }
    for (;;) {
        if (len == cap) {
            cap = q_mul_checked(cap, 2);
            char *nb = (char *)realloc(buf, (size_t)cap);
            if (!nb) { free(buf); fclose(f); oom(); }
            buf = nb;
        }
        size_t got = fread(buf + len, 1, (size_t)(cap - len), f);
        len += (int64_t)got;
        if (got == 0) {
            if (ferror(f)) {
                free(buf);
                fclose(f);
                if (ok) *ok = false;
                return q_empty_str;
            }
            break;
        }
    }
    fclose(f);
    QStr s = q_str_new(buf, len);
    free(buf);
    if (ok) *ok = true;
    return s;
}

static QStr q_io_error_str(const char *what, int e) {
    char buf[256];
    const char *msg = e ? strerror(e) : "unknown error";
    int n = snprintf(buf, sizeof buf, "%s: %s", what, msg);
    if (n < 0) n = 0;
    if (n > (int)sizeof buf - 1) n = (int)sizeof buf - 1;
    return q_str_new(buf, (int64_t)n);
}

QUILL_EXPORT QStr q_try_read_file(QStr path, QStr *err) {
    if (err) *err = NULL;
    if (!q_str_cstr_ok(path)) {
        if (err) *err = q_io_error_str("invalid path", EINVAL);
        return q_empty_str;
    }
    errno = 0;
    FILE *f = fopen(path->data, "rb");
    if (!f) {
        if (err) *err = q_io_error_str("cannot open file", errno);
        return q_empty_str;
    }
    int64_t cap = 4096;
    int64_t len = 0;
    char *buf = (char *)malloc((size_t)cap);
    if (!buf) { fclose(f); oom(); }
    for (;;) {
        if (len == cap) {
            cap = q_mul_checked(cap, 2);
            char *nb = (char *)realloc(buf, (size_t)cap);
            if (!nb) { free(buf); fclose(f); oom(); }
            buf = nb;
        }
        size_t got = fread(buf + len, 1, (size_t)(cap - len), f);
        len += (int64_t)got;
        if (got == 0) {
            if (ferror(f)) {
                int e = errno;
                free(buf);
                fclose(f);
                if (err) *err = q_io_error_str("cannot read file", e);
                return q_empty_str;
            }
            break;
        }
    }
    fclose(f);
    QStr s = q_str_new(buf, len);
    free(buf);
    return s;
}

QUILL_EXPORT bool q_write_file(QStr path, QStr data) {
    if (!q_str_cstr_ok(path)) return false;
    FILE *f = fopen(path->data, "wb");
    if (!f) return false;
    size_t w = fwrite(data->data, 1, (size_t)data->len, f);
    fclose(f);
    return w == (size_t)data->len;
}

QUILL_EXPORT QStr q_getenv(QStr name) {
    if (!q_str_cstr_ok(name)) return q_empty_str;
    const char *v = getenv(name->data);
    return v ? q_str_new(v, (int64_t)strlen(v)) : q_empty_str;
}

QUILL_EXPORT void q_exit(int64_t code) { exit((int)code); }

QUILL_EXPORT void q_panic(QStr msg, int64_t line) {
    fputs("quill panic (line ", stderr);
    fprintf(stderr, "%lld): ", (long long)line);
    fwrite(msg->data, 1, (size_t)msg->len, stderr);
    fputc('\n', stderr);
    abort();
}

QUILL_EXPORT void q_panic_c(const char *msg, int64_t line) {
    fprintf(stderr, "quill panic (line %lld): %s\n", (long long)line, msg);
    abort();
}

QUILL_EXPORT void q_panic_arith(const char *msg, int64_t line) {
    q_panic_c(msg, line);
}

QUILL_EXPORT int64_t q_clock_ms(void) {
#if defined(_WIN32)
    /* Monotonic wall clock; clock() only counts CPU time and would stall
       while a thread is blocked in a socket operation. */
    return (int64_t)GetTickCount64();
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
#endif
}

#define Q_RNG_SEED_INIT 0x853c49e6748fea9bULL
static Q_THREAD_LOCAL uint64_t q_rng_state = Q_RNG_SEED_INIT;
static Q_THREAD_LOCAL uint64_t q_rng_base = Q_RNG_SEED_INIT;
static Q_THREAD_LOCAL uint64_t q_rng_child_seq = 0;

/* SplitMix64 finalizer used only to derive deterministic per-thread seeds. */
static uint64_t q_rng_mix(uint64_t x) {
    x += 0x9e3779b97f4a7c15ULL;
    x = (x ^ (x >> 30)) * 0xbf58476d1ce4e5b9ULL;
    x = (x ^ (x >> 27)) * 0x94d049bb133111ebULL;
    return x ^ (x >> 31);
}

/* Deterministic child seed from the spawner's stream base and spawn ordinal.
   No shared state: each parent thread owns its own counter, and siblings get
   distinct seeds regardless of scheduling order. */
static uint64_t q_rng_next_child_seed(void) {
    q_rng_child_seq++;
    uint64_t s = q_rng_mix(q_rng_base ^ (q_rng_child_seq * 0x9e3779b97f4a7c15ULL));
    return s ? s : 1;
}

/* Called by the runtime thread trampoline before user code runs. */
static void q_rng_enter_thread(uint64_t seed) {
    q_rng_base = seed;
    q_rng_state = seed;
    q_rng_child_seq = 0;
}

QUILL_EXPORT int64_t q_random_i64(int64_t lo, int64_t hi) {
    if (hi <= lo) return lo;
    q_rng_state ^= q_rng_state << 13;
    q_rng_state ^= q_rng_state >> 7;
    q_rng_state ^= q_rng_state << 17;
    uint64_t span = (uint64_t)hi - (uint64_t)lo;
    return (int64_t)((uint64_t)lo + (q_rng_state % span));
}

QUILL_EXPORT QArgs q_args(int argc, char **argv) {
    QArgs a;
    a.argc = argc;
    a.argv = (QStr *)malloc(sizeof(QStr) * (size_t)(argc ? argc : 1));
    if (!a.argv) oom();
    for (int i = 0; i < argc; i++) a.argv[i] = q_str_new(argv[i], (int64_t)strlen(argv[i]));
    return a;
}

/* ---------- args and split ---------- */
static int q_argc_g = 0;
static char **q_argv_g = NULL;
QUILL_EXPORT void q_args_init(int argc, char **argv) { q_argc_g = argc; q_argv_g = argv; }
QUILL_EXPORT QArr *q_args_arr(void) {
    QArr *a = q_arr_new((int64_t)sizeof(QStr), QK_STR);
    for (int i = 0; i < q_argc_g; i++) {
        QStr s = q_str_new(q_argv_g[i], (int64_t)strlen(q_argv_g[i]));
        q_arr_push_raw(a, &s);
    }
    return a;
}
/* Count single-byte separators and track the longest non-empty part. SSE2
   tests 16 bytes per step (exact match mask); other targets take the scalar
   loop, which is still one byte walk instead of a memchr call per part. */
static void q_byte_stats(const char *base, const char *end, unsigned char c,
                         int64_t *count_out, int64_t *nonempty_out, int64_t *maxlen_out) {
    int64_t count = 1, nonempty = 0, maxlen = 0;
    const char *start = base;
    const char *p = base;
#if defined(__SSE2__)
    __m128i vc = _mm_set1_epi8((char)c);
    while (p + 16 <= end) {
        int m = _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_loadu_si128((const void *)p), vc));
        while (m) {
            const char *hit = p + q_ctz32((unsigned)m);
            m &= m - 1;
            int64_t len = (int64_t)(hit - start);
            count++;
            if (len > 0) {
                nonempty++;
                if (len > maxlen) maxlen = len;
            }
            start = hit + 1;
        }
        p += 16;
    }
#endif
    while (p < end) {
        if ((unsigned char)*p == c) {
            int64_t len = (int64_t)(p - start);
            count++;
            if (len > 0) {
                nonempty++;
                if (len > maxlen) maxlen = len;
            }
            start = p + 1;
        }
        p++;
    }
    int64_t tail = (int64_t)(end - start);
    if (tail > 0) {
        nonempty++;
        if (tail > maxlen) maxlen = tail;
    }
    *count_out = count;
    *nonempty_out = nonempty;
    *maxlen_out = maxlen;
}

/* Repeated split tokens (enum flags, fixed columns, tag lists) are common.
   Share identical immutable values through a small bounded cache instead of
   copying them all; once it fills, unique tokens go to the slab as before. */
#define Q_STR_SPLIT_CACHE_CAP 32
#define Q_STR_SPLIT_CACHE_SLOTS 64
typedef struct {
    QStr slots[Q_STR_SPLIT_CACHE_SLOTS];
    int64_t used;
    int64_t nonempty_left;
    int64_t stride;
    char *slab;
    int64_t si;
} QStrSplitCache;

static inline void q_str_split_put_cached(QStrSplitCache *st, QStr *dst,
                                          int64_t *out_n, const char *p,
                                          int64_t len) {
    if (len == 0) {
        dst[(*out_n)++] = q_empty_str;
        return;
    }
    if (st->used >= 0) {
        uint64_t mask = Q_STR_SPLIT_CACHE_SLOTS - 1;
        uint64_t h = q_hash_str_key(p, len) & mask;
        for (;;) {
            QStr k = st->slots[h];
            if (!k) {
                if (st->used < Q_STR_SPLIT_CACHE_CAP) {
                    QStr s = q_str_new(p, len);
                    st->slots[h] = s;
                    st->used++;
                    st->nonempty_left--;
                    dst[(*out_n)++] = s;
                    return;
                }
                st->used = -1; /* cache full: switch to the bulk slab path */
                if (st->stride != 0 && st->nonempty_left > 0)
                    st->slab = q_str_slab_alloc(st->nonempty_left, st->stride);
                break;
            }
            if (k->len == len && memcmp(k->data, p, (size_t)len) == 0) {
                st->nonempty_left--;
                dst[(*out_n)++] = q_str_retain(k);
                return;
            }
            h = (h + 1) & mask;
        }
    }
    st->nonempty_left--;
    if (st->stride != 0 && st->slab)
        dst[(*out_n)++] = q_str_slab_part(st->slab, st->si++, st->stride, p, len);
    else
        dst[(*out_n)++] = q_str_new(p, len);
}

QUILL_EXPORT QArr *q_str_split(QStr s, QStr sep) {
    QArr *a = q_arr_new((int64_t)sizeof(QStr), QK_STR);
    if (sep->len == 0) {
        q_arr_reserve(a, s->len);
        QStr *dst = (QStr *)a->data;
        q_prefault_write(dst, q_mul_checked(s->len, (int64_t)sizeof(QStr)));
        if (s->len > 0) {
            int64_t stride = q_str_slab_stride_for(1);
            char *slab = q_str_slab_alloc(s->len, stride);
            for (int64_t i = 0; i < s->len; i++)
                dst[i] = q_str_slab_part(slab, i, stride, s->data + i, 1);
        }
        a->len = s->len;
        return a;
    }
    const char *base = s->data;
    const char *end = base + s->len;
    if (sep->len == 1) {
        unsigned char c = (unsigned char)sep->data[0];
        int64_t count, nonempty, maxlen;
        q_byte_stats(base, end, c, &count, &nonempty, &maxlen);
        q_arr_reserve(a, count);
        QStr *dst = (QStr *)a->data;
        q_prefault_write(dst, q_mul_checked(count, (int64_t)sizeof(QStr)));
        int64_t stride = maxlen <= Q_STR_SLAB_MAX_PART ? q_str_slab_stride_for(maxlen) : 0;
        QStrSplitCache sc;
        memset(&sc, 0, sizeof sc);
        sc.used = 0;
        sc.nonempty_left = nonempty;
        sc.stride = stride;
        int64_t out_n = 0;
        const char *start = base;
        const char *p = base;
#if defined(__SSE2__)
        __m128i vc = _mm_set1_epi8((char)c);
        while (p + 16 <= end) {
            int m = _mm_movemask_epi8(_mm_cmpeq_epi8(_mm_loadu_si128((const void *)p), vc));
            while (m) {
                const char *hit = p + q_ctz32((unsigned)m);
                m &= m - 1;
                q_str_split_put_cached(&sc, dst, &out_n, start, (int64_t)(hit - start));
                start = hit + 1;
            }
            p += 16;
        }
#endif
        while (p < end) {
            if ((unsigned char)*p == c) {
                q_str_split_put_cached(&sc, dst, &out_n, start, (int64_t)(p - start));
                start = p + 1;
            }
            p++;
        }
        q_str_split_put_cached(&sc, dst, &out_n, start, (int64_t)(end - start));
        a->len = out_n;
        return a;
    }
    if (sep->len > s->len) {
        QStr whole = q_str_new(s->data, s->len);
        q_arr_push_raw(a, &whole);
        return a;
    }
    unsigned char first = (unsigned char)sep->data[0];
    const char *limit = end - sep->len + 1;
    const char *start = base;
    const char *p = base;
    while (p < limit) {
        const char *cand = (const char *)memchr(p, first, (size_t)(limit - p));
        if (!cand) break;
        if (memcmp(cand + 1, sep->data + 1, (size_t)(sep->len - 1)) == 0) {
            QStr part = q_str_new(start, (int64_t)(cand - start));
            q_arr_push_raw(a, &part);
            start = cand + sep->len;
            p = start;
        } else {
            p = cand + 1;
        }
    }
    QStr last = q_str_new(start, (int64_t)(end - start));
    q_arr_push_raw(a, &last);
    return a;
}

QUILL_EXPORT QStr q_bool_to_str(bool v) {
    return v ? q_str_new("true", 4) : q_str_new("false", 5);
}

QUILL_EXPORT QStr q_str_join_arr(QStr sep, QArr *a) {
    if (a->len == 0) return q_empty_str;
    return q_str_join(sep, (void **)a->data, a->len);
}
QUILL_EXPORT void q_arr_remove_raw(QArr *a, int64_t i, void *out) {
    if (i < 0) i += a->len;
    if (i < 0 || i >= a->len) {
        fprintf(stderr, "quill panic: index %lld out of bounds (len %lld)\n",
                (long long)i, (long long)a->len);
        abort();
    }
    void *slot = (char *)a->data + i * a->esz;
    memcpy(out, slot, (size_t)a->esz);
    int64_t n = (a->len - i - 1) * a->esz;
    if (n > 0) memmove(slot, (char *)slot + a->esz, (size_t)n);
    a->len--;
}
QUILL_EXPORT void q_arr_insert_raw(QArr *a, int64_t i, const void *elem) {
    if (i < 0) i += a->len;
    if (i < 0) i = 0;
    if (i > a->len) i = a->len;
    /* Copy `elem` before growing so self-insertion cannot dangle after realloc. */
    char stack_tmp[64];
    void *saved = stack_tmp;
    bool heap_tmp = false;
    if (a->esz > (int64_t)sizeof(stack_tmp)) {
        saved = malloc((size_t)a->esz);
        if (!saved) oom();
        heap_tmp = true;
    }
    memcpy(saved, elem, (size_t)a->esz);
    q_arr_push_raw(a, saved); /* ensures capacity; appends temporary copy */
    a->len--;
    void *slot = (char *)a->data + i * a->esz;
    if (i < a->len) memmove((char *)slot + a->esz, slot, (size_t)((a->len - i) * a->esz));
    memcpy(slot, saved, (size_t)a->esz);
    a->len++;
    if (heap_tmp) free(saved);
}

/* ---------- json ---------- */
#define Q_JSON_OBJ_INLINE 6
#define Q_JSON_ARR_INLINE 4
/* Small objects/arrays stay in compact pooled blocks with linear lookup;
   larger ones are promoted to QMap/QArr. Six keys cover common flat records
   without promoting them to a hash table. */
typedef struct QJObj {
    QStr keys[Q_JSON_OBJ_INLINE];
    QJson *vals[Q_JSON_OBJ_INLINE];
    int32_t len;
} QJObj;
typedef struct QJArr {
    QJson *vals[Q_JSON_ARR_INLINE];
    int32_t len;
} QJArr;
struct QJson {
    int64_t rc;
    int32_t kind;
    int32_t compact;
    union {
        bool b;
        int64_t i;
        double f;
        QStr s;
        QArr *a;
        QMap *m;
        QJObj *o;
        QJArr *r;
        struct QJson *next; /* free-list link */
    } u;
};

/* Bounded free list so parse/release cycles reuse hot node memory instead of
   bouncing through malloc/free. The cap bounds retained memory per thread. */
#define Q_JSON_POOL_MAX 4096

static void q_pool_tls_cleanup(QPoolTLS *t) {
    if (!t) return;
    t->cache_ok = false;
    for (int i = 0; i < Q_STR_INTERN_SLOTS; i++) {
        QStr s = t->str_intern[i];
        t->str_intern[i] = NULL;
        if (s) q_str_release(s);
    }
    t->str_intern_len = 0;
    for (int cls = 0; cls < Q_STR_POOL_CLASSES; cls++) {
        QStr s = t->str_pool[cls];
        t->str_pool[cls] = NULL;
        t->str_pool_len[cls] = 0;
        while (s) {
            QStr next;
            memcpy(&next, (const void *)s, sizeof next);
            free(s);
            s = next;
        }
    }
    QMap *m = t->map_pool;
    t->map_pool = NULL;
    t->map_pool_len = 0;
    while (m) {
        QMap *next = m->pool_next;
        free(m);
        m = next;
    }
    void *v = t->map16_pool;
    t->map16_pool = NULL;
    t->map16_pool_len = 0;
    while (v) {
        void *next = *(void **)v;
        free(v);
        v = next;
    }
    v = t->arr8_pool;
    t->arr8_pool = NULL;
    t->arr8_pool_len = 0;
    while (v) {
        void *next = *(void **)v;
        free(v);
        v = next;
    }
    QArr *a = (QArr *)t->arr_pool;
    t->arr_pool = NULL;
    t->arr_pool_len = 0;
    while (a) {
        QArr *next = (QArr *)a->data;
        free(a);
        a = next;
    }
    QJson *j = t->json_pool;
    t->json_pool = NULL;
    t->json_pool_len = 0;
    while (j) {
        QJson *next = j->u.next;
        free(j);
        j = next;
    }
    v = t->jobj_pool;
    t->jobj_pool = NULL;
    t->jobj_pool_len = 0;
    while (v) {
        void *next = *(void **)v;
        free(v);
        v = next;
    }
    v = t->jarr_pool;
    t->jarr_pool = NULL;
    t->jarr_pool_len = 0;
    while (v) {
        void *next = *(void **)v;
        free(v);
        v = next;
    }
    /* After the thread destructor runs, the TLS block may still be touched
       by late atexit/destructor code: disable caching and allow a fresh
       registration (and cleanup) if the runtime is used again. */
    t->registered = false;
    t->cache_ok = false;
}

/* Internal allocator: callers initialize the union themselves, so no
   zero-fill or redundant empty-string retain is needed per node. */
static inline QJson *q_json_alloc_kind(int32_t kind) {
    QJson *j = NULL;
    QPoolTLS *t = &q_pool_tls;
    if (t->cache_ok && t->json_pool) {
        j = t->json_pool;
        t->json_pool = j->u.next;
        t->json_pool_len--;
    } else {
        j = (QJson *)malloc(sizeof(QJson));
        if (!j) oom();
    }
    q_rc_store(&j->rc, 1);
    j->kind = kind;
    j->compact = 0;
    return j;
}

static inline QJObj *q_jobj_take(void) {
    QPoolTLS *t = &q_pool_tls;
    if (t->cache_ok && t->jobj_pool) {
        QJObj *o = (QJObj *)t->jobj_pool;
        t->jobj_pool = *(void **)o;
        t->jobj_pool_len--;
        return o;
    }
    QJObj *o = (QJObj *)malloc(sizeof(QJObj));
    if (!o) oom();
    return o;
}
static inline void q_jobj_give(QPoolTLS *t, QJObj *o) {
    if (t->cache_ok && t->jobj_pool_len < Q_JOBJ_POOL_MAX) {
        *(void **)o = t->jobj_pool;
        t->jobj_pool = o;
        t->jobj_pool_len++;
    } else {
        free(o);
    }
}
static inline QJArr *q_jarr_take(void) {
    QPoolTLS *t = &q_pool_tls;
    if (t->cache_ok && t->jarr_pool) {
        QJArr *r = (QJArr *)t->jarr_pool;
        t->jarr_pool = *(void **)r;
        t->jarr_pool_len--;
        return r;
    }
    QJArr *r = (QJArr *)malloc(sizeof(QJArr));
    if (!r) oom();
    return r;
}
static inline void q_jarr_give(QPoolTLS *t, QJArr *r) {
    if (t->cache_ok && t->jarr_pool_len < Q_JARR_POOL_MAX) {
        *(void **)r = t->jarr_pool;
        t->jarr_pool = r;
        t->jarr_pool_len++;
    } else {
        free(r);
    }
}
static void q_json_promote_obj(QJson *j) {
    QJObj *o = j->u.o;
    QMap *m = q_map_new(sizeof(QJson *), QK_STR, QK_JSON);
    for (int32_t i = 0; i < o->len; i++) {
        QStr k = o->keys[i];
        QJson *v = o->vals[i];
        q_map_set_impl(m, &k, &v, false);
    }
    q_jobj_give(q_pool_get(), o);
    j->u.m = m;
    j->compact = 0;
}
static void q_json_promote_arr(QJson *j) {
    QJArr *r = j->u.r;
    QArr *a = q_arr_new(sizeof(QJson *), QK_JSON);
    for (int32_t i = 0; i < r->len; i++) q_arr_push_raw(a, &r->vals[i]);
    q_jarr_give(q_pool_get(), r);
    j->u.a = a;
    j->compact = 0;
}
static void q_json_obj_set_impl(QJson *j, QStr key, QJson *val, bool retain_new) {
    if (!j->compact) {
        q_map_set_impl(j->u.m, &key, &val, retain_new);
        return;
    }
    QJObj *o = j->u.o;
    for (int32_t i = 0; i < o->len; i++) {
        if (!q_str_eq(o->keys[i], key)) continue;
        if (o->vals[i] == val) {
            if (!retain_new) q_str_release(key);
            return;
        }
        if (retain_new) q_json_retain(val);
        q_json_release(o->vals[i]);
        if (!retain_new) q_str_release(key);
        o->vals[i] = val;
        return;
    }
    if (o->len == Q_JSON_OBJ_INLINE) {
        q_json_promote_obj(j);
        q_map_set_impl(j->u.m, &key, &val, retain_new);
        return;
    }
    if (retain_new) {
        q_str_retain(key);
        q_json_retain(val);
    }
    o->keys[o->len] = key;
    o->vals[o->len] = val;
    o->len++;
}
static inline void q_json_arr_append_owned(QJson *j, QJson *val) {
    if (!j->compact) {
        q_arr_push_raw(j->u.a, &val);
        return;
    }
    QJArr *r = j->u.r;
    if (r->len == Q_JSON_ARR_INLINE) {
        q_json_promote_arr(j);
        q_arr_push_raw(j->u.a, &val);
        return;
    }
    r->vals[r->len++] = val;
}
QUILL_EXPORT QJson *q_json_new(int32_t kind) {
    if (kind < QJ_NULL || kind > QJ_OBJ) q_panic_c("invalid json kind", 0);
    QJson *j = q_json_alloc_kind(kind);
    memset(&j->u, 0, sizeof j->u);
    if (kind == QJ_STR) j->u.s = q_str_retain(q_empty_str);
    else if (kind == QJ_ARR) { j->u.r = q_jarr_take(); j->u.r->len = 0; j->compact = 1; }
    else if (kind == QJ_OBJ) { j->u.o = q_jobj_take(); j->u.o->len = 0; j->compact = 1; }
    return j;
}
QUILL_EXPORT QJson *q_json_retain(QJson *j) { if (j) q_rc_inc(&j->rc); return j; }
static inline bool q_json_maybe_drop_leaf(QJson *c, QPoolTLS *t) {
    if (c->kind >= QJ_ARR) return false;
    if (c->kind == QJ_STR) q_str_release(c->u.s);
    if (t->cache_ok && t->json_pool_len < Q_JSON_POOL_MAX) {
        c->u.next = t->json_pool;
        t->json_pool = c;
        t->json_pool_len++;
    } else {
        free(c);
    }
    return true;
}
/* Iterative release: an explicit work stack replaces recursion so a deep
   programmatically built tree cannot overflow the C stack. An allocation
   failure aborts through oom() instead of silently leaking child subtrees. */
static QJson **q_json_stack_push(QJson **stack, QJson **local, int64_t *sp, int64_t *cap, QJson *c) {
    if (*sp == *cap) {
        int64_t nc = *cap * 2;
        QJson **ns = (QJson **)realloc(stack == local ? NULL : stack,
                                       (size_t)nc * sizeof(QJson *));
        if (!ns) oom();
        if (stack == local) memcpy(ns, local, (size_t)(*sp) * sizeof(QJson *));
        stack = ns;
        *cap = nc;
    }
    stack[(*sp)++] = c;
    return stack;
}
QUILL_EXPORT void q_json_release(QJson *j) {
    if (!j) return;
    if (q_rc_dec(&j->rc) > 0) return;
    QJson *local[128];
    QJson **stack = local;
    int64_t sp = 0;
    int64_t cap = 128;
    QPoolTLS *t = q_pool_get();
    stack[sp++] = j;
    while (sp > 0) {
        QJson *n = stack[--sp];
        switch (n->kind) {
            case QJ_STR:
                q_str_release(n->u.s);
                break;
            case QJ_ARR: {
                if (n->compact) {
                    QJArr *r = n->u.r;
                    for (int32_t i = 0; i < r->len; i++) {
                        QJson *c = r->vals[i];
                        if (!c || q_rc_dec(&c->rc) > 0) continue;
                        if (q_json_maybe_drop_leaf(c, t)) continue;
                        stack = q_json_stack_push(stack, local, &sp, &cap, c);
                    }
                    q_jarr_give(t, r);
                    break;
                }
                QArr *a = n->u.a;
                char *p = (char *)a->data;
                for (int64_t i = 0; i < a->len; i++, p += a->esz) {
                    QJson *c = *(QJson **)p;
                    if (!c || q_rc_dec(&c->rc) > 0) continue;
                    if (q_json_maybe_drop_leaf(c, t)) continue;
                    stack = q_json_stack_push(stack, local, &sp, &cap, c);
                }
                q_arr_recycle(t, a);
                break;
            }
            case QJ_OBJ: {
                if (n->compact) {
                    QJObj *o = n->u.o;
                    for (int32_t i = 0; i < o->len; i++) {
                        q_str_release(o->keys[i]);
                        QJson *c = o->vals[i];
                        if (!c || q_rc_dec(&c->rc) > 0) continue;
                        if (q_json_maybe_drop_leaf(c, t)) continue;
                        stack = q_json_stack_push(stack, local, &sp, &cap, c);
                    }
                    q_jobj_give(t, o);
                    break;
                }
                QMap *m = n->u.m;
                for (int64_t i = 0; i < m->cap; i++) {
                    if (m->ctrl[i] >= Q_CTRL_EMPTY) continue;
                    q_str_release(*(QStr *)q_map_key_ptr(m, i));
                    QJson *c = *(QJson **)q_map_val_ptr(m, i);
                    if (!c || q_rc_dec(&c->rc) > 0) continue;
                    if (q_json_maybe_drop_leaf(c, t)) continue;
                    stack = q_json_stack_push(stack, local, &sp, &cap, c);
                }
                if (m->cap == 16 && m->store_hash && m->stride == 24 && m->ctrl) {
                    q_map_give16(t, m->ctrl);
                } else {
                    free(m->ctrl);
                }
                if (t->cache_ok && t->map_pool_len < Q_MAP_POOL_MAX) {
                    memset(m, 0, sizeof(QMap));
                    m->pool_next = t->map_pool;
                    t->map_pool = m;
                    t->map_pool_len++;
                } else {
                    free(m);
                }
                break;
            }
            default:
                break;
        }
        if (t->cache_ok && t->json_pool_len < Q_JSON_POOL_MAX) {
            n->u.next = t->json_pool;
            t->json_pool = n;
            t->json_pool_len++;
        } else {
            free(n);
        }
    }
    if (stack != local) free(stack);
}
QUILL_EXPORT QJson *q_json_nullv(void) {
    QJson *j = q_json_alloc_kind(QJ_NULL);
    memset(&j->u, 0, sizeof j->u);
    return j;
}
QUILL_EXPORT QJson *q_json_boolv(bool v) {
    QJson *j = q_json_alloc_kind(QJ_BOOL);
    memset(&j->u, 0, sizeof j->u);
    j->u.b = v;
    return j;
}
QUILL_EXPORT QJson *q_json_intv(int64_t v) { QJson *j = q_json_alloc_kind(QJ_INT); j->u.i = v; return j; }
QUILL_EXPORT QJson *q_json_floatv(double v) { QJson *j = q_json_alloc_kind(QJ_FLOAT); j->u.f = v; return j; }
QUILL_EXPORT QJson *q_json_strv(QStr v) {
    if (v == NULL) q_panic_c("json string must not be NULL", 0);
    if (v->len > 0 && v->len <= Q_STR_INTERN_MAX_LEN) v = q_str_intern_short(v);
    QJson *j = q_json_alloc_kind(QJ_STR);
    j->u.s = v;
    return j;
}
QUILL_EXPORT QJson *q_json_arrv(void) {
    QJson *j = q_json_alloc_kind(QJ_ARR);
    j->u.r = q_jarr_take();
    j->u.r->len = 0;
    j->compact = 1;
    return j;
}
QUILL_EXPORT QJson *q_json_objv(void) {
    QJson *j = q_json_alloc_kind(QJ_OBJ);
    j->u.o = q_jobj_take();
    j->u.o->len = 0;
    j->compact = 1;
    return j;
}

/* Shared nesting limit for parsing, validation and serialization. */
#define Q_JSON_MAX_DEPTH 400

/* Recoverable parser state: errors record a message and make the parser
   return NULL after releasing any partially built value, so callers can
   surface failures without aborting the process. */
typedef struct {
    const char *p;
    const char *start;
    const char *end;
    bool failed;
    char err[200];
    QStr *keys;
    int64_t keys_cap;
    int64_t keys_len;
    /* Bounded intern cache for short string values: repeated enum/flag/tag
       values share one immutable QStr instead of allocating one per token. */
    QStr vals[64];
    int64_t vals_len;
    uint64_t vals_mask;
    /* Key dedup table for ordinary documents: keep the first 16 slots on
       the parser frame so parse/free does not malloc a table per call. */
    QStr keys_inline[16];
    bool keys_heap;
} QJP;

static void qjp_keys_free(QJP *s) {
    uint32_t lo = (uint32_t)s->vals_mask;
    uint32_t hi = (uint32_t)(s->vals_mask >> 32);
    while (lo) { int i = q_ctz32(lo); lo &= lo - 1; if (s->vals[i]) q_str_release(s->vals[i]); s->vals[i] = NULL; }
    while (hi) { int i = 32 + q_ctz32(hi); hi &= hi - 1; if (s->vals[i]) q_str_release(s->vals[i]); s->vals[i] = NULL; }
    s->vals_mask = 0;
    s->vals_len = 0;
    if (!s->keys) return;
    for (int64_t i = 0; i < s->keys_cap; i++)
        if (s->keys[i]) q_str_release(s->keys[i]);
    if (s->keys_heap) free(s->keys);
    s->keys = NULL;
    s->keys_cap = 0;
    s->keys_len = 0;
    s->keys_heap = false;
}

static void qjp_keys_grow(QJP *s) {
    if (!s->keys) {
        s->keys = s->keys_inline;
        s->keys_cap = 16;
        return;
    }
    int64_t ncap = q_mul_checked(s->keys_cap, 2);
    QStr *nt = (QStr *)calloc((size_t)ncap, sizeof(QStr));
    if (!nt) oom();
    uint64_t mask = (uint64_t)(ncap - 1);
    for (int64_t i = 0; i < s->keys_cap; i++) {
        QStr k = s->keys[i];
        if (!k) continue;
        uint64_t h = q_hash_str_key(k->data, k->len) & mask;
        while (nt[h]) h = (h + 1) & mask;
        nt[h] = k;
    }
    if (s->keys_heap) free(s->keys);
    s->keys = nt;
    s->keys_cap = ncap;
    s->keys_heap = true;
}

static QStr qjp_key_raw(QJP *s, const char *data, int64_t len) {
    if ((s->keys_len + 1) * 4 >= s->keys_cap * 3) qjp_keys_grow(s);
    uint64_t mask = (uint64_t)(s->keys_cap - 1);
    uint64_t h = q_hash_str_key(data, len) & mask;
    while (s->keys[h]) {
        QStr k = s->keys[h];
        if (k->len == len && (len == 0 || memcmp(k->data, data, (size_t)len) == 0))
            return k;
        h = (h + 1) & mask;
    }
    QStr k = q_str_new(data, len);
    s->keys[h] = k;
    s->keys_len++;
    return k;
}

static QStr qjp_key_take(QJP *s, QStr key) {
    if ((s->keys_len + 1) * 4 >= s->keys_cap * 3) qjp_keys_grow(s);
    uint64_t mask = (uint64_t)(s->keys_cap - 1);
    uint64_t h = q_hash_str_key(key->data, key->len) & mask;
    while (s->keys[h]) {
        QStr k = s->keys[h];
        if (q_str_eq(k, key)) {
            q_str_release(key);
            return k;
        }
        h = (h + 1) & mask;
    }
    s->keys[h] = key;
    s->keys_len++;
    return key;
}

static QJson *qjp_fail(QJP *s, const char *msg, const char *p) {
    if (!s->failed) {
        s->failed = true;
        snprintf(s->err, sizeof s->err, "invalid JSON at offset %lld: %s",
                 (long long)(p - s->start), msg);
    }
    return NULL;
}

static void qjp_ws(QJP *s) {
    while (s->p < s->end && (*s->p == ' ' || *s->p == '\n' || *s->p == '\r' || *s->p == '\t')) s->p++;
}
static QStr qjp_string(QJP *s) {
    if (s->p >= s->end || *s->p != '"') { qjp_fail(s, "expected string", s->p); return NULL; }
    s->p++;
    /* Fast path: plain string with no escapes or control characters can be
       copied straight into its QStr without a temporary buffer. */
    const char *fast_start = s->p;
    const char *q = fast_start;
    while (q < s->end) {
        unsigned char c = (unsigned char)*q;
        if (c == '"') {
            QStr out = q_str_new(fast_start, (int64_t)(q - fast_start));
            s->p = q + 1;
            return out;
        }
        if (c == '\\' || c < 0x20) break;
        if (c >= 0x80) {
            uint32_t cp = 0;
            int k = q_utf8_decode_one((const unsigned char *)q, (int64_t)(s->end - q), &cp);
            if (k <= 0) break; /* fall to slow path, which reports the error */
            q += k;
            continue;
        }
        q++;
    }
    s->p = fast_start;
    size_t cap = 32;
    char *buf = (char *)malloc(cap);
    if (!buf) oom();
#define QJP_SFAIL(msg, at) do { free(buf); qjp_fail(s, (msg), (at)); return NULL; } while (0)
    size_t n = 0;
    while (s->p < s->end && *s->p != '"') {
        unsigned char c = (unsigned char)*s->p++;
        if (n + 8 >= cap) { cap = (size_t)q_mul_checked((int64_t)cap, 2); buf = (char *)realloc(buf, cap); if (!buf) oom(); }
        if (c == '\\') {
            if (s->p >= s->end) QJP_SFAIL("unterminated escape", s->p);
            char e = *s->p++;
            switch (e) {
                case '"': buf[n++] = '"'; break;
                case '\\': buf[n++] = '\\'; break;
                case '/': buf[n++] = '/'; break;
                case 'b': buf[n++] = '\b'; break;
                case 'f': buf[n++] = '\f'; break;
                case 'n': buf[n++] = '\n'; break;
                case 'r': buf[n++] = '\r'; break;
                case 't': buf[n++] = '\t'; break;
                case 'u': {
                    unsigned cp = 0;
                    for (int k = 0; k < 4; k++) {
                        if (s->p >= s->end) QJP_SFAIL("bad \\u escape", s->p);
                        char h = *s->p++;
                        cp <<= 4;
                        if (h >= '0' && h <= '9') cp |= (unsigned)(h - '0');
                        else if (h >= 'a' && h <= 'f') cp |= (unsigned)(h - 'a' + 10);
                        else if (h >= 'A' && h <= 'F') cp |= (unsigned)(h - 'A' + 10);
                        else QJP_SFAIL("bad \\u escape", s->p);
                    }
                    if (cp >= 0xDC00 && cp <= 0xDFFF) {
                        QJP_SFAIL("unexpected low surrogate", s->p);
                    }
                    if (cp >= 0xD800 && cp <= 0xDBFF) {
                        if (s->end - s->p < 6 || s->p[0] != '\\' || s->p[1] != 'u') {
                            QJP_SFAIL("lone high surrogate", s->p);
                        }
                        s->p += 2;
                        unsigned lo = 0;
                        for (int k = 0; k < 4; k++) {
                            char h = *s->p++;
                            lo <<= 4;
                            if (h >= '0' && h <= '9') lo |= (unsigned)(h - '0');
                            else if (h >= 'a' && h <= 'f') lo |= (unsigned)(h - 'a' + 10);
                            else if (h >= 'A' && h <= 'F') lo |= (unsigned)(h - 'A' + 10);
                            else QJP_SFAIL("bad \\u escape", s->p);
                        }
                        if (lo < 0xDC00 || lo > 0xDFFF) {
                            QJP_SFAIL("invalid low surrogate", s->p);
                        }
                        cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                    }
                    if (cp < 0x80) buf[n++] = (char)cp;
                    else if (cp < 0x800) { buf[n++] = (char)(0xC0 | (cp >> 6)); buf[n++] = (char)(0x80 | (cp & 0x3F)); }
                    else if (cp < 0x10000) { buf[n++] = (char)(0xE0 | (cp >> 12)); buf[n++] = (char)(0x80 | ((cp >> 6) & 0x3F)); buf[n++] = (char)(0x80 | (cp & 0x3F)); }
                    else { buf[n++] = (char)(0xF0 | (cp >> 18)); buf[n++] = (char)(0x80 | ((cp >> 12) & 0x3F)); buf[n++] = (char)(0x80 | ((cp >> 6) & 0x3F)); buf[n++] = (char)(0x80 | (cp & 0x3F)); }
                    break;
                }
                default: QJP_SFAIL("bad escape", s->p);
            }
        } else {
            if (c < 0x20) QJP_SFAIL("unescaped control character in string", s->p - 1);
            if (c < 0x80) {
                buf[n++] = (char)c;
            } else {
                uint32_t cp = 0;
                const char *at = s->p - 1;
                int k = q_utf8_decode_one((const unsigned char *)at, (int64_t)(s->end - at), &cp);
                if (k <= 0) QJP_SFAIL("invalid UTF-8 in string", at);
                memcpy(buf + n, at, (size_t)k);
                n += (size_t)k;
                s->p += k - 1;
            }
        }
    }
    if (s->p >= s->end || *s->p != '"') QJP_SFAIL("unterminated string", s->p);
#undef QJP_SFAIL
    s->p++;
    QStr r = q_str_new(buf, (int64_t)n);
    free(buf);
    return r;
}

static QStr qjp_intern_short(QJP *s, QStr v) {
    if (v->len <= 0 || v->len > 4) return v;
    if (s->vals_len >= 48) return v; /* stop probing once the cache is mostly full */
    uint64_t mask = 63;
    uint64_t h = q_hash_str_key(v->data, v->len) & mask;
    while (s->vals[h]) {
        QStr k = s->vals[h];
        if (k->len == v->len && memcmp(k->data, v->data, (size_t)v->len) == 0) {
            q_str_release(v);
            return q_str_retain(k);
        }
        h = (h + 1) & mask;
    }
    s->vals[h] = v; /* cache owns this reference until parse cleanup */
    s->vals_mask |= 1ULL << h;
    s->vals_len++;
    return q_str_retain(v);
}

static QStr qjp_key(QJP *s) {
    if (s->p >= s->end || *s->p != '"') { qjp_fail(s, "expected string", s->p); return NULL; }
    const char *start = s->p + 1;
    const char *q = start;
    while (q < s->end) {
        unsigned char c = (unsigned char)*q;
        if (c == '"') {
            int64_t len = (int64_t)(q - start);
            s->p = q + 1;
            return q_str_retain(qjp_key_raw(s, start, len));
        }
        if (c == '\\' || c < 0x20) break;
        if (c >= 0x80) {
            uint32_t cp = 0;
            int k = q_utf8_decode_one((const unsigned char *)q, (int64_t)(s->end - q), &cp);
            if (k <= 0) break;
            q += k;
            continue;
        }
        q++;
    }
    QStr key = qjp_string(s);
    if (!key) return NULL;
    return q_str_retain(qjp_key_take(s, key));
}

static QJson *qjp_value(QJP *s, int depth);
static QJson *qjp_value(QJP *s, int depth) {
    if (depth > Q_JSON_MAX_DEPTH) { qjp_fail(s, "nesting too deep", s->p); return NULL; }
    qjp_ws(s);
    if (s->p >= s->end) { qjp_fail(s, "unexpected end of input", s->p); return NULL; }
    char c = *s->p;
    if (c == '"') {
        QStr str = qjp_string(s);
        if (!str) return NULL;
        return q_json_strv(qjp_intern_short(s, str));
    }
    if (c == '{') {
        s->p++;
        QJson *j = q_json_objv();
        qjp_ws(s);
        if (s->p < s->end && *s->p == '}') { s->p++; return j; }
        for (;;) {
            qjp_ws(s);
            QStr key = qjp_key(s);
            if (!key) { q_json_release(j); return NULL; }
            qjp_ws(s);
            if (s->p >= s->end || *s->p != ':') {
                q_str_release(key);
                q_json_release(j);
                qjp_fail(s, "expected ':'", s->p);
                return NULL;
            }
            s->p++;
            QJson *v = qjp_value(s, depth + 1);
            if (!v) {
                q_str_release(key);
                q_json_release(j);
                return NULL;
            }
            q_json_obj_set_impl(j, key, v, false);
            qjp_ws(s);
            if (s->p < s->end && *s->p == ',') { s->p++; continue; }
            if (s->p < s->end && *s->p == '}') { s->p++; return j; }
            q_json_release(j);
            qjp_fail(s, "expected ',' or '}'", s->p);
            return NULL;
        }
    }
    if (c == '[') {
        s->p++;
        QJson *j = q_json_arrv();
        qjp_ws(s);
        if (s->p < s->end && *s->p == ']') { s->p++; return j; }
        for (;;) {
            QJson *v = qjp_value(s, depth + 1);
            if (!v) { q_json_release(j); return NULL; }
            q_json_arr_append_owned(j, v);
            qjp_ws(s);
            if (s->p < s->end && *s->p == ',') { s->p++; continue; }
            if (s->p < s->end && *s->p == ']') { s->p++; return j; }
            q_json_release(j);
            qjp_fail(s, "expected ',' or ']'", s->p);
            return NULL;
        }
    }
    if (s->end - s->p >= 4 && memcmp(s->p, "true", 4) == 0) { s->p += 4; return q_json_boolv(true); }
    if (s->end - s->p >= 5 && memcmp(s->p, "false", 5) == 0) { s->p += 5; return q_json_boolv(false); }
    if (s->end - s->p >= 4 && memcmp(s->p, "null", 4) == 0) { s->p += 4; return q_json_nullv(); }
    if (c == '-' || (c >= '0' && c <= '9')) {
        const char *st = s->p;
        bool is_float = false;
        if (s->p < s->end && *s->p == '-') s->p++;
        if (s->p >= s->end || *s->p < '0' || *s->p > '9') { qjp_fail(s, "invalid number", s->p); return NULL; }
        if (*s->p == '0') {
            s->p++;
            if (s->p < s->end && *s->p >= '0' && *s->p <= '9') { qjp_fail(s, "leading zero in number", s->p); return NULL; }
        } else {
            while (s->p < s->end && *s->p >= '0' && *s->p <= '9') s->p++;
        }
        if (s->p < s->end && *s->p == '.') {
            is_float = true;
            s->p++;
            if (s->p >= s->end || *s->p < '0' || *s->p > '9') { qjp_fail(s, "expected digit after '.'", s->p); return NULL; }
            while (s->p < s->end && *s->p >= '0' && *s->p <= '9') s->p++;
        }
        if (s->p < s->end && (*s->p == 'e' || *s->p == 'E')) {
            is_float = true;
            s->p++;
            if (s->p < s->end && (*s->p == '+' || *s->p == '-')) s->p++;
            if (s->p >= s->end || *s->p < '0' || *s->p > '9') { qjp_fail(s, "expected digit in exponent", s->p); return NULL; }
            while (s->p < s->end && *s->p >= '0' && *s->p <= '9') s->p++;
        }
        if (!is_float) {
            /* Small integers fit comfortably in int64 and are by far the
               common case; parse them directly and keep strtoll for the
               long/overflowing forms. */
            const char *q = st;
            bool neg = false;
            if (*q == '-') { neg = true; q++; }
            if (s->p - q <= 18) {
                int64_t iv = 0;
                while (q < s->p) { iv = iv * 10 + (*q - '0'); q++; }
                if (neg) iv = -iv;
                return q_json_intv(iv);
            }
        }
        size_t len = (size_t)(s->p - st);
        char tmp[80];
        if (len >= sizeof tmp) { qjp_fail(s, "number too long", s->p); return NULL; }
        memcpy(tmp, st, len); tmp[len] = 0;
        if (is_float) {
            errno = 0;
            double dv = strtod(tmp, NULL);
            /* Reject overflow/NaN/Inf; valid IEEE-754 subnormals may set ERANGE. */
            if (!isfinite(dv)) { qjp_fail(s, "float out of range", st); return NULL; }
            return q_json_floatv(dv);
        }
        errno = 0;
        long long iv = strtoll(tmp, NULL, 10);
        if (errno == ERANGE) { qjp_fail(s, "integer out of range", st); return NULL; }
        return q_json_intv((int64_t)iv);
    }
    qjp_fail(s, "unexpected character", s->p);
    return NULL;
}


static const char *qjv_ws(const char *p, const char *end) {
    while (p < end && (*p == ' ' || *p == '\t' || *p == '\n' || *p == '\r')) p++;
    return p;
}
static const char *qjv_value(const char *p, const char *end, int depth);
static const char *qjv_string(const char *p, const char *end) {
    if (p >= end || *p != '"') return NULL;
    p++;
    while (p < end) {
        unsigned char c = (unsigned char)*p;
        if (c == '"') return p + 1;
        if (c < 0x20) return NULL;
        if (c == '\\') {
            p++;
            if (p >= end) return NULL;
            char e = *p++;
            if (e == '"' || e == '\\' || e == '/' || e == 'b' || e == 'f' || e == 'n' || e == 'r' || e == 't') continue;
            if (e != 'u') return NULL;
            unsigned cp = 0;
            for (int i = 0; i < 4; i++) {
                if (p >= end) return NULL;
                char h = *p++;
                cp <<= 4;
                if (h >= '0' && h <= '9') cp |= (unsigned)(h - '0');
                else if (h >= 'a' && h <= 'f') cp |= (unsigned)(h - 'a' + 10);
                else if (h >= 'A' && h <= 'F') cp |= (unsigned)(h - 'A' + 10);
                else return NULL;
            }
            if (cp >= 0xD800 && cp <= 0xDBFF) {
                /* High surrogate must be immediately followed by a low one. */
                if (end - p < 6 || p[0] != '\\' || p[1] != 'u') return NULL;
                p += 2;
                unsigned lo = 0;
                for (int i = 0; i < 4; i++) {
                    char h = p[i];
                    lo <<= 4;
                    if (h >= '0' && h <= '9') lo |= (unsigned)(h - '0');
                    else if (h >= 'a' && h <= 'f') lo |= (unsigned)(h - 'a' + 10);
                    else if (h >= 'A' && h <= 'F') lo |= (unsigned)(h - 'A' + 10);
                    else return NULL;
                }
                if (lo < 0xDC00 || lo > 0xDFFF) return NULL;
                p += 4;
            } else if (cp >= 0xDC00 && cp <= 0xDFFF) {
                return NULL; /* lone low surrogate */
            }
            continue;
        }
        if (c < 0x80) {
            p++;
            continue;
        }
        uint32_t cp = 0;
        int k = q_utf8_decode_one((const unsigned char *)p, (int64_t)(end - p), &cp);
        if (k <= 0) return NULL;
        p += k;
    }
    return NULL;
}
static const char *qjv_number(const char *p, const char *end) {
    if (p < end && *p == '-') p++;
    if (p >= end) return NULL;
    if (*p == '0') {
        p++;
    } else if (*p >= '1' && *p <= '9') {
        p++;
        while (p < end && *p >= '0' && *p <= '9') p++;
    } else {
        return NULL;
    }
    if (p < end && *p == '.') {
        p++;
        if (p >= end || *p < '0' || *p > '9') return NULL;
        while (p < end && *p >= '0' && *p <= '9') p++;
    }
    if (p < end && (*p == 'e' || *p == 'E')) {
        p++;
        if (p < end && (*p == '+' || *p == '-')) p++;
        if (p >= end || *p < '0' || *p > '9') return NULL;
        while (p < end && *p >= '0' && *p <= '9') p++;
    }
    return p;
}
static const char *qjv_value(const char *p, const char *end, int depth) {
    /* Must match qjp_value's limit so json.is_valid can never accept a
       document that json.parse/try_parse rejects. */
    if (depth > Q_JSON_MAX_DEPTH) return NULL;
    p = qjv_ws(p, end);
    if (p >= end) return NULL;
    char c = *p;
    if (c == '"') return qjv_string(p, end);
    if (c == '{') {
        p++;
        p = qjv_ws(p, end);
        if (p < end && *p == '}') return p + 1;
        for (;;) {
            p = qjv_ws(p, end);
            p = qjv_string(p, end);
            if (!p) return NULL;
            p = qjv_ws(p, end);
            if (p >= end || *p != ':') return NULL;
            p = qjv_value(p + 1, end, depth + 1);
            if (!p) return NULL;
            p = qjv_ws(p, end);
            if (p >= end) return NULL;
            if (*p == ',') { p++; continue; }
            if (*p == '}') return p + 1;
            return NULL;
        }
    }
    if (c == '[') {
        p++;
        p = qjv_ws(p, end);
        if (p < end && *p == ']') return p + 1;
        for (;;) {
            p = qjv_value(p, end, depth + 1);
            if (!p) return NULL;
            p = qjv_ws(p, end);
            if (p >= end) return NULL;
            if (*p == ',') { p++; continue; }
            if (*p == ']') return p + 1;
            return NULL;
        }
    }
    if (c == 't' && end - p >= 4 && memcmp(p, "true", 4) == 0) return p + 4;
    if (c == 'f' && end - p >= 5 && memcmp(p, "false", 5) == 0) return p + 5;
    if (c == 'n' && end - p >= 4 && memcmp(p, "null", 4) == 0) return p + 4;
    return qjv_number(p, end);
}

QUILL_EXPORT bool q_json_is_valid(QStr s) {
    if (s == NULL) q_panic_c("json string must not be NULL", 0);
    const char *p = s->data;
    const char *end = s->data + s->len;
    p = qjv_value(p, end, 0);
    if (!p) return false;
    p = qjv_ws(p, end);
    return p == end;
}

Q_NOINLINE QUILL_EXPORT QJson *q_json_try_parse(QStr s, QStr *err) {
    if (err) *err = NULL;
    if (s == NULL) q_panic_c("json string must not be NULL", 0);
    QJP p = { s->data, s->data, s->data + s->len, false, {0}, NULL, 0, 0, {0}, 0, 0, {0}, false };
    QJson *j = qjp_value(&p, 0);
    if (!j) {
        qjp_keys_free(&p);
        if (err) *err = q_str_new(p.err, (int64_t)strlen(p.err));
        return NULL;
    }
    qjp_ws(&p);
    if (p.p < p.end) {
        q_json_release(j);
        qjp_fail(&p, "trailing characters", p.p);
        qjp_keys_free(&p);
        if (err) *err = q_str_new(p.err, (int64_t)strlen(p.err));
        return NULL;
    }
    qjp_keys_free(&p);
    return j;
}

Q_NOINLINE QUILL_EXPORT QJson *q_json_parse(QStr s) {
    QStr err = NULL;
    QJson *j = q_json_try_parse(s, &err);
    if (!j) {
        char buf[200];
        const char *msg = err ? err->data : "invalid JSON";
        snprintf(buf, sizeof buf, "%s", msg);
        q_str_release(err);
        q_panic_c(buf, 0);
    }
    return j;
}

static const unsigned char q_json_esc_tbl[256] = {
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
};
static inline int q_json_esc_class(unsigned char c) {
    return (int)q_json_esc_tbl[c] | (int)(c >> 7);
}
Q_ALWAYS_INLINE void qsb_json_escape(QSB *b, const char *p, int64_t n) {
    int64_t start = 0;
    for (int64_t i = 0; i < n;) {
        unsigned char c = (unsigned char)p[i];
        if (!q_json_esc_class(c)) { i++; continue; }
        if (c < 0x80) {
            if (i > start) qsb_put(b, p + start, i - start);
            switch (c) {
                case '"': qsb_put(b, "\\\"", 2); break;
                case '\\': qsb_put(b, "\\\\", 2); break;
                case '\n': qsb_put(b, "\\n", 2); break;
                case '\r': qsb_put(b, "\\r", 2); break;
                case '\t': qsb_put(b, "\\t", 2); break;
                default: {
                    char ubuf[8];
                    int un = snprintf(ubuf, sizeof ubuf, "\\u%04x", c);
                    qsb_put(b, ubuf, un);
                    break;
                }
            }
            i++;
            start = i;
        } else {
            uint32_t cp = 0;
            int k = q_utf8_decode_one((const unsigned char *)p + i, n - i, &cp);
            if (k <= 0) {
                if (i > start) qsb_put(b, p + start, i - start);
                qsb_put(b, "\\ufffd", 6);
                i++;
                start = i;
            } else {
                i += k;
            }
        }
    }
    if (n > start) qsb_put(b, p + start, n - start);
}

static void qsb_indent(QSB *b, int depth) {
    for (int i = 0; i < depth; i++) qsb_put(b, "  ", 2);
}

static inline QJson *q_json_arr_item(QJson *j, int64_t i) {
    if (j->compact) {
        QJArr *r = j->u.r;
        if (i < 0) i += r->len;
        if (QUILL_UNLIKELY(i < 0 || i >= r->len)) {
            fprintf(stderr, "quill panic: index %lld out of bounds (len %lld)\n",
                    (long long)i, (long long)r->len);
            abort();
        }
        return r->vals[i];
    }
    return *(QJson **)q_arr_at_raw(j->u.a, i);
}

static void q_json_ser(QSB *b, QJson *j, bool pretty, int depth) {
    if (depth > Q_JSON_MAX_DEPTH) q_panic_c("json nesting too deep", 0);
    switch (j->kind) {
        case QJ_NULL: qsb_put(b, "null", 4); break;
        case QJ_BOOL: { const char *t = j->u.b ? "true" : "false"; qsb_put(b, t, j->u.b ? 4 : 5); break; }
        case QJ_INT: qsb_i64(b, j->u.i); break;
        case QJ_FLOAT: {
            if (!isfinite(j->u.f)) {
                qsb_put(b, "null", 4);
                break;
            }
            char buf[64];
            int n = snprintf(buf, sizeof buf, "%.17g", j->u.f);
            if (!strchr(buf, '.') && !strchr(buf, 'e') && !strchr(buf, 'E')) { buf[n++] = '.'; buf[n++] = '0'; buf[n] = 0; }
            qsb_put(b, buf, n);
            break;
        }
        case QJ_STR:
            qsb_ch(b, '"');
            qsb_json_escape(b, j->u.s->data, j->u.s->len);
            qsb_ch(b, '"');
            break;
        case QJ_ARR: {
            int64_t n = j->compact ? j->u.r->len : j->u.a->len;
            if (n == 0) {
                qsb_put(b, "[]", 2);
                break;
            }
            qsb_ch(b, '[');
            if (pretty) qsb_ch(b, '\n');
            for (int64_t i = 0; i < n; i++) {
                if (i) { qsb_ch(b, ','); if (pretty) qsb_ch(b, '\n'); }
                if (pretty) qsb_indent(b, depth + 1);
                q_json_ser(b, q_json_arr_item(j, i), pretty, depth + 1);
            }
            if (pretty) { qsb_ch(b, '\n'); qsb_indent(b, depth); }
            qsb_ch(b, ']');
            break;
        }
        case QJ_OBJ: {
            int64_t n = j->compact ? j->u.o->len : j->u.m->len;
            if (n == 0) {
                qsb_put(b, "{}", 2);
                break;
            }
            qsb_ch(b, '{');
            if (pretty) qsb_ch(b, '\n');
            uint32_t mi = j->compact ? 0 : j->u.m->order_head;
            for (int64_t k = 0; k < n; k++) {
                QStr key;
                QJson *val;
                if (j->compact) {
                    key = j->u.o->keys[k];
                    val = j->u.o->vals[k];
                } else {
                    QMap *m = j->u.m;
                    key = *(QStr *)q_map_key_ptr(m, (int64_t)mi);
                    val = *(QJson **)q_map_val_ptr(m, (int64_t)mi);
                    mi = q_map_next_idx(m, (int64_t)mi);
                }
                if (k) { qsb_ch(b, ','); if (pretty) qsb_ch(b, '\n'); }
                if (pretty) qsb_indent(b, depth + 1);
                qsb_ch(b, '"');
                qsb_json_escape(b, key->data, key->len);
                qsb_put(b, pretty ? "\": " : "\":", pretty ? 3 : 2);
                q_json_ser(b, val, pretty, depth + 1);
            }
            if (pretty) { qsb_ch(b, '\n'); qsb_indent(b, depth); }
            qsb_ch(b, '}');
            break;
        }
        default: break;
    }
}

Q_NOINLINE QUILL_EXPORT QStr q_json_stringify(QJson *j, bool pretty) {
    if (j == NULL) q_panic_c("json value must not be NULL", 0);
    QSB b; qsb_init(&b); q_json_ser(&b, j, pretty, 0); return qsb_finish(&b);
}
QUILL_EXPORT int32_t q_json_kind(QJson *j) {
    if (j == NULL) q_panic_c("json value must not be NULL", 0);
    return j->kind;
}
QUILL_EXPORT bool q_json_is_null(QJson *j) {
    if (j == NULL) q_panic_c("json value must not be NULL", 0);
    return j->kind == QJ_NULL;
}
QUILL_EXPORT int64_t q_json_as_int(QJson *j) {
    if (j == NULL) q_panic_c("json value must not be NULL", 0);
    if (j->kind == QJ_INT) return j->u.i;
    if (j->kind == QJ_FLOAT) {
        if (!(j->u.f >= -9223372036854775808.0 && j->u.f < 9223372036854775808.0)) {
            q_panic_c("json float out of range for int", 0);
        }
        return (int64_t)j->u.f;
    }
    if (j->kind == QJ_BOOL) return j->u.b ? 1 : 0;
    if (j->kind == QJ_STR) {
        bool ok = false;
        int64_t v = q_str_to_int(j->u.s, &ok);
        if (!ok) q_panic_c("json string is not a valid integer", 0);
        return v;
    }
    q_panic_c("json value is not a number", 0);
    return 0;
}
QUILL_EXPORT double q_json_as_float(QJson *j) {
    if (j == NULL) q_panic_c("json value must not be NULL", 0);
    if (j->kind == QJ_FLOAT) return j->u.f;
    if (j->kind == QJ_INT) return (double)j->u.i;
    if (j->kind == QJ_STR) {
        bool ok = false;
        double v = q_str_to_float(j->u.s, &ok);
        if (!ok) q_panic_c("json string is not a valid float", 0);
        return v;
    }
    q_panic_c("json value is not a number", 0);
    return 0.0;
}
QUILL_EXPORT bool q_json_as_bool(QJson *j) {
    if (j == NULL) q_panic_c("json value must not be NULL", 0);
    if (j->kind == QJ_BOOL) return j->u.b;
    if (j->kind == QJ_INT) return j->u.i != 0;
    q_panic_c("json value is not a bool", 0);
    return false;
}
QUILL_EXPORT QStr q_json_as_str(QJson *j) {
    if (j == NULL) q_panic_c("json value must not be NULL", 0);
    if (j->kind == QJ_STR) return q_str_retain(j->u.s);
    if (j->kind == QJ_INT) return q_int_to_str(j->u.i);
    if (j->kind == QJ_FLOAT) return q_float_to_str(j->u.f);
    if (j->kind == QJ_BOOL) return q_bool_to_str(j->u.b);
    if (j->kind == QJ_NULL) return q_str_retain(q_empty_str);
    return q_json_stringify(j, false);
}
QUILL_EXPORT QJson *q_json_get(QJson *j, QStr key) {
    if (j == NULL) q_panic_c("json value must not be NULL", 0);
    if (key == NULL) q_panic_c("json key must not be NULL", 0);
    if (j->kind != QJ_OBJ) q_panic_c("json value is not an object", 0);
    QJson *out = NULL;
    if (j->compact) {
        QJObj *o = j->u.o;
        for (int32_t i = 0; i < o->len; i++) {
            if (q_str_eq(o->keys[i], key)) { out = o->vals[i]; break; }
        }
        if (!out) return NULL;
    } else if (!q_map_get_raw(j->u.m, &key, &out)) {
        return NULL;
    }
    return q_json_retain(out);
}
QUILL_EXPORT bool q_json_has(QJson *j, QStr key) {
    if (j == NULL) q_panic_c("json value must not be NULL", 0);
    if (key == NULL) q_panic_c("json key must not be NULL", 0);
    if (j->kind != QJ_OBJ) return false;
    if (j->compact) {
        QJObj *o = j->u.o;
        for (int32_t i = 0; i < o->len; i++) if (q_str_eq(o->keys[i], key)) return true;
        return false;
    }
    return q_map_has_raw(j->u.m, &key);
}
QUILL_EXPORT QJson *q_json_at(QJson *j, int64_t i) {
    if (j == NULL) q_panic_c("json value must not be NULL", 0);
    if (j->kind != QJ_ARR) q_panic_c("json value is not an array", 0);
    QJson *el = q_json_arr_item(j, i);
    return q_json_retain(el);
}
QUILL_EXPORT int64_t q_json_len(QJson *j) {
    if (j == NULL) q_panic_c("json value must not be NULL", 0);
    if (j->kind == QJ_ARR) return j->compact ? j->u.r->len : j->u.a->len;
    if (j->kind == QJ_OBJ) return j->compact ? j->u.o->len : q_map_len(j->u.m);
    if (j->kind == QJ_STR) return j->u.s->len;
    return 0;
}
/* Visited set local to one cycle-check call. Keeping the marks out of QJson
   makes concurrent checks on a shared read-only DAG race-free and avoids
   stale or colliding generation numbers across threads. Small graphs stay on
   the stack; larger ones use an open-addressing table freed before return. */
typedef struct {
    QJson **slots;
    QJson *inline_slots[32];
    int64_t cap;
    int64_t len;
} QJsonSeen;

static uint64_t q_ptr_hash(const void *p) {
    uint64_t x = (uint64_t)(uintptr_t)p;
    x ^= x >> 33;
    x *= 0xff51afd7ed558ccdULL;
    x ^= x >> 33;
    return x;
}

static void q_json_seen_init(QJsonSeen *s) {
    memset(s->inline_slots, 0, sizeof s->inline_slots);
    s->slots = s->inline_slots;
    s->cap = (int64_t)(sizeof s->inline_slots / sizeof s->inline_slots[0]);
    s->len = 0;
}

static void q_json_seen_free(QJsonSeen *s) {
    if (s->slots != s->inline_slots) free(s->slots);
}

static void q_json_seen_grow(QJsonSeen *s) {
    int64_t ncap = s->cap * 2;
    QJson **n = (QJson **)calloc((size_t)ncap, sizeof(QJson *));
    if (!n) oom();
    uint64_t mask = (uint64_t)(ncap - 1);
    for (int64_t i = 0; i < s->cap; i++) {
        QJson *p = s->slots[i];
        if (!p) continue;
        uint64_t h = q_ptr_hash(p) & mask;
        while (n[h]) h = (h + 1) & mask;
        n[h] = p;
    }
    if (s->slots != s->inline_slots) free(s->slots);
    s->slots = n;
    s->cap = ncap;
}

/* Returns true when p was newly inserted, false if already present. */
static bool q_json_seen_add(QJsonSeen *s, QJson *p) {
    if ((s->len + 1) * 4 >= s->cap * 3) q_json_seen_grow(s);
    uint64_t mask = (uint64_t)(s->cap - 1);
    uint64_t h = q_ptr_hash(p) & mask;
    while (s->slots[h]) {
        if (s->slots[h] == p) return false;
        h = (h + 1) & mask;
    }
    s->slots[h] = p;
    s->len++;
    return true;
}

static void q_json_stack_reserve(QJson ***pstack, int64_t *pcap, QJson **local,
                                int64_t used, int64_t need) {
    if (need <= *pcap) return;
    int64_t ncap = *pcap;
    while (ncap < need) ncap = q_mul_checked(ncap, 2);
    QJson **ns = (QJson **)realloc(*pstack == local ? NULL : *pstack,
                                   (size_t)q_mul_checked(ncap, (int64_t)sizeof(QJson *)));
    if (!ns) oom();
    if (*pstack == local) memcpy(ns, local, (size_t)used * sizeof(QJson *));
    *pstack = ns;
    *pcap = ncap;
}

static inline void q_json_reaches_push(QJson ***pstack, int64_t *pcap, QJson **local,
                                       int64_t *psp, QJson *c) {
    if (*psp == *pcap) q_json_stack_reserve(pstack, pcap, local, *psp, q_add_checked(*psp, 1));
    (*pstack)[(*psp)++] = c;
}

/* Always-compiled iterative DFS. The explicit stack and the per-call seen set
   keep deep graphs from overflowing the C stack, preserve shared-DAG
   visit-once semantics, and avoid mutating QJson nodes during concurrent
   checks on a shared read-only graph. */
static bool q_json_reaches(QJson *from, QJson *target) {
    if (!from) return false;
    if (from == target) return true;
    /* Scalars are leaves and can only be reached as a direct child of a
       container, which the child check below covers. */
    if (from->kind < QJ_ARR) return false;
    QJsonSeen seen;
    q_json_seen_init(&seen);
    QJson *local[64];
    QJson **stack = local;
    int64_t sp = 0;
    int64_t cap = 64;
    bool found = false;
    stack[sp++] = from;
    while (sp > 0 && !found) {
        QJson *cur = stack[--sp];
        if (!cur) continue;
        if (cur == target) { found = true; break; }
        if (!q_json_seen_add(&seen, cur)) continue; /* shared DAG: visit once */
        if (cur->kind == QJ_ARR) {
            if (cur->compact) {
                QJArr *r = cur->u.r;
                for (int32_t i = 0; i < r->len; i++) {
                    QJson *c = r->vals[i];
                    if (c == target) { found = true; break; }
                    if (c && c->kind >= QJ_ARR) q_json_reaches_push(&stack, &cap, local, &sp, c);
                }
            } else {
                QArr *a = cur->u.a;
                for (int64_t i = 0; i < a->len; i++) {
                    QJson *c = *(QJson **)q_arr_at_raw(a, i);
                    if (c == target) { found = true; break; }
                    if (c && c->kind >= QJ_ARR) q_json_reaches_push(&stack, &cap, local, &sp, c);
                }
            }
        } else if (cur->kind == QJ_OBJ) {
            if (cur->compact) {
                QJObj *o = cur->u.o;
                for (int32_t i = 0; i < o->len; i++) {
                    QJson *c = o->vals[i];
                    if (c == target) { found = true; break; }
                    if (c && c->kind >= QJ_ARR) q_json_reaches_push(&stack, &cap, local, &sp, c);
                }
            } else {
                QMap *m = cur->u.m;
                for (int64_t i = 0; i < m->cap; i++) {
                    if (m->ctrl[i] >= Q_CTRL_EMPTY || m->vkind != QK_JSON) continue;
                    QJson *c = *(QJson **)q_map_val_ptr(m, i);
                    if (c == target) { found = true; break; }
                    if (c && c->kind >= QJ_ARR) q_json_reaches_push(&stack, &cap, local, &sp, c);
                }
            }
        }
    }
    if (stack != local) free(stack);
    q_json_seen_free(&seen);
    return found;
}

QUILL_EXPORT void q_json_obj_set(QJson *j, QStr key, QJson *val) {
    if (j == NULL) q_panic_c("json object must not be NULL", 0);
    if (key == NULL) q_panic_c("json object key must not be NULL", 0);
    if (j->kind != QJ_OBJ) q_panic_c("json value is not an object", 0);
    /* A typed Quill JSON null is a QJ_NULL node; C NULL is never a valid child. */
    if (val == NULL) q_panic_c("json object value must not be NULL", 0);
    if (val == j) q_panic_c("cycle: json object contains itself", 0);
    if (q_json_reaches(val, j))
        q_panic_c("cycle: json object would contain itself indirectly", 0);
    q_json_obj_set_impl(j, key, val, true);
    q_json_release(val); /* transfer ownership into the object */
}
QUILL_EXPORT void q_json_arr_push(QJson *j, QJson *val) {
    if (j == NULL) q_panic_c("json array must not be NULL", 0);
    if (j->kind != QJ_ARR) q_panic_c("json value is not an array", 0);
    if (val == NULL) q_panic_c("json array value must not be NULL", 0);
    if (val == j) q_panic_c("cycle: json array contains itself", 0);
    if (q_json_reaches(val, j))
        q_panic_c("cycle: json array would contain itself indirectly", 0);
    q_json_arr_append_owned(j, val);
}
#define Q_JSON_KIND_STR(id, lit, n) \
    static struct { int64_t rc, len, cap; char data[(n) + 1]; } q_jkind_##id = \
        { Q_RC_IMMORTAL, (n), (n), lit }
Q_JSON_KIND_STR(null, "null", 4);
Q_JSON_KIND_STR(bool, "bool", 4);
Q_JSON_KIND_STR(int, "int", 3);
Q_JSON_KIND_STR(float, "float", 5);
Q_JSON_KIND_STR(str, "str", 3);
Q_JSON_KIND_STR(array, "array", 5);
Q_JSON_KIND_STR(object, "object", 6);
#undef Q_JSON_KIND_STR
QUILL_EXPORT QStr q_json_kind_name(QJson *j) {
    if (j == NULL) q_panic_c("json value must not be NULL", 0);
    switch (j->kind) {
        case QJ_NULL: return (QStr)&q_jkind_null;
        case QJ_BOOL: return (QStr)&q_jkind_bool;
        case QJ_INT: return (QStr)&q_jkind_int;
        case QJ_FLOAT: return (QStr)&q_jkind_float;
        case QJ_STR: return (QStr)&q_jkind_str;
        case QJ_ARR: return (QStr)&q_jkind_array;
        case QJ_OBJ: return (QStr)&q_jkind_object;
        default: return q_empty_str;
    }
}

/* ---------- fs / os / time ---------- */
#include <sys/stat.h>
#ifdef _WIN32
#include <windows.h>
#include <direct.h>
#include <io.h>
#else
#include <unistd.h>
#include <dirent.h>
#endif

QUILL_EXPORT bool q_fs_exists(QStr path) {
    if (!q_str_cstr_ok(path)) return false;
    struct stat st;
    return stat(path->data, &st) == 0;
}
QUILL_EXPORT bool q_fs_is_dir(QStr path) {
    if (!q_str_cstr_ok(path)) return false;
    struct stat st;
    if (stat(path->data, &st) != 0) return false;
#ifdef _WIN32
    return (st.st_mode & _S_IFDIR) != 0;
#else
    return S_ISDIR(st.st_mode);
#endif
}
QUILL_EXPORT bool q_fs_is_symlink(QStr path) {
    if (!q_str_cstr_ok(path)) return false;
#ifdef _WIN32
    DWORD attr = GetFileAttributesA(path->data);
    return attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
#else
    struct stat st;
    return lstat(path->data, &st) == 0 && S_ISLNK(st.st_mode);
#endif
}
QUILL_EXPORT bool q_fs_remove(QStr path) {
    if (!q_str_cstr_ok(path)) return false;
    return remove(path->data) == 0;
}
QUILL_EXPORT bool q_fs_mkdir(QStr path) {
    if (!q_str_cstr_ok(path)) return false;
#ifdef _WIN32
    return _mkdir(path->data) == 0;
#else
    return mkdir(path->data, 0755) == 0;
#endif
}
QUILL_EXPORT QArr *q_fs_list_dir(QStr path) {
    QArr *a = q_arr_new(sizeof(QStr), QK_STR);
    if (!q_str_cstr_ok(path)) return a;
#ifdef _WIN32
    (void)path;
#else
    DIR *d = opendir(path->data);
    if (d) {
        struct dirent *e;
        while ((e = readdir(d)) != NULL) {
            if (strcmp(e->d_name, ".") == 0 || strcmp(e->d_name, "..") == 0) continue;
            QStr s = q_str_new(e->d_name, (int64_t)strlen(e->d_name));
            q_arr_push_raw(a, &s);
        }
        closedir(d);
    }
#endif
    return a;
}
#if defined(__linux__)
/* Snapshot the process umask without calling umask(0)/umask(old), which
   would briefly clear process-wide protection for other threads.
   /proc/self/status reports it as an octal value (e.g. "Umask:\t0022"). */
static bool q_atomic_read_umask(unsigned *out) {
    FILE *f = fopen("/proc/self/status", "r");
    if (!f) return false;
    char line[256];
    bool found = false;
    while (fgets(line, sizeof line, f)) {
        if (strncmp(line, "Umask:", 6) != 0) continue;
        const char *p = line + 6;
        while (*p == ' ' || *p == '\t') p++;
        if (*p < '0' || *p > '7') break;
        unsigned v = 0;
        while (*p >= '0' && *p <= '7') {
            if (v > 0777u) { v = 01000u; break; }
            v = (v << 3) | (unsigned)(*p - '0');
            p++;
        }
        if (v <= 0777u && (*p == '\n' || *p == '\r' || *p == '\0')) {
            *out = v;
            found = true;
        }
        break;
    }
    fclose(f);
    return found;
}
#endif

#if !defined(_WIN32)
/* Discover the mode a new regular file gets (0666 & ~umask) without
   toggling the process-wide umask: create a zero-byte probe in the target
   directory, read its mode, and unlink it immediately. The probe name avoids
   the ".tmp." prefix so it is never confused with a temp payload file. */
static bool q_atomic_probe_mode(int dfd, const char *base, int64_t base_len,
                                unsigned long pid, int64_t seq, mode_t *out) {
    int pn = snprintf(NULL, 0, ".umask.%lu.%lld", pid, (long long)seq);
    if (pn < 0) return false;
    char *probe = (char *)malloc((size_t)base_len + (size_t)pn + 1);
    if (!probe) oom();
    memcpy(probe, base, (size_t)base_len);
    snprintf(probe + (size_t)base_len, (size_t)pn + 1, ".umask.%lu.%lld",
             pid, (long long)seq);
    int pflags = O_WRONLY | O_CREAT | O_EXCL;
#ifdef O_CLOEXEC
    pflags |= O_CLOEXEC;
#endif
#ifdef O_NOFOLLOW
    pflags |= O_NOFOLLOW;
#endif
    int pfd = openat(dfd, probe, pflags, 0666);
    if (pfd < 0) { free(probe); return false; }
    struct stat pst;
    bool ok = fstat(pfd, &pst) == 0;
    if (close(pfd) != 0) ok = false;
    if (unlinkat(dfd, probe, 0) != 0) ok = false;
    free(probe);
    if (ok) *out = (mode_t)(pst.st_mode & 0777);
    return ok;
}
#endif

QUILL_EXPORT bool q_write_file_atomic(QStr path, QStr data) {
    if (!q_str_cstr_ok(path) || path->len == 0) return false;
    if (path->data[path->len - 1] == '/'
#ifdef _WIN32
        || path->data[path->len - 1] == '\\'
#endif
    ) return false;
    /* Unique sibling temp file: one per process and call, so concurrent
       writers never share a temp name. */
    static int64_t q_atomic_seq = 0;
    int64_t seq = q_rc_inc(&q_atomic_seq);
#ifdef _WIN32
    unsigned long pid = (unsigned long)GetCurrentProcessId();
    size_t plen = (size_t)path->len;
    int suffix = snprintf(NULL, 0, ".tmp.%lu.%lld", pid, (long long)seq);
    if (suffix < 0) return false;
    char *tmp = (char *)malloc(plen + (size_t)suffix + 1);
    if (!tmp) oom();
    memcpy(tmp, path->data, plen);
    snprintf(tmp + plen, (size_t)suffix + 1, ".tmp.%lu.%lld", pid, (long long)seq);
    /* Replacing a symlink (or reparse point) would silently overwrite its
       target or the link itself; reject instead. */
    if (q_fs_is_symlink(path)) { free(tmp); return false; }
    int fd = _open(tmp, _O_WRONLY | _O_CREAT | _O_EXCL | _O_BINARY, _S_IREAD | _S_IWRITE);
    if (fd < 0) { free(tmp); return false; }
    bool ok = true;
    size_t off = 0;
    while (off < (size_t)data->len) {
        size_t chunk = (size_t)data->len - off;
        if (chunk > 0x40000000u) chunk = 0x40000000u;
        int w = _write(fd, data->data + off, (unsigned int)chunk);
        if (w <= 0) { ok = false; break; }
        off += (size_t)w;
    }
    if (ok && _commit(fd) != 0) ok = false;
    if (_close(fd) != 0) ok = false;
    if (ok) {
        /* ReplaceFile preserves the destination's ACLs and streams where the
           filesystem supports it; MoveFileEx is the fallback for new files. */
        if (!ReplaceFileA(path->data, tmp, NULL, REPLACEFILE_IGNORE_MERGE_ERRORS, NULL, NULL)) {
            if (!MoveFileExA(tmp, path->data, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)) {
                ok = false;
            }
        }
    }
    if (!ok) DeleteFileA(tmp);
    free(tmp);
#else
    unsigned long pid = (unsigned long)getpid();
    /* Split using the QStr's exact length: C string helpers would stop at an
       embedded NUL, and q_str_cstr_ok rejected those above. */
    int64_t slash = -1;
    for (int64_t i = path->len - 1; i >= 0; i--) {
        if (path->data[i] == '/') { slash = i; break; }
    }
    const char *base = slash < 0 ? path->data : path->data + slash + 1;
    int64_t base_len = path->len - (slash + 1);
    char *dirbuf = NULL;
    const char *dirpath;
    if (slash < 0) {
        dirpath = ".";
    } else if (slash == 0) {
        dirpath = "/";
    } else {
        dirbuf = (char *)malloc((size_t)slash + 1);
        if (!dirbuf) oom();
        memcpy(dirbuf, path->data, (size_t)slash);
        dirbuf[slash] = 0;
        dirpath = dirbuf;
    }
    int dflags = O_RDONLY;
#ifdef O_CLOEXEC
    dflags |= O_CLOEXEC;
#endif
#ifdef O_DIRECTORY
    dflags |= O_DIRECTORY;
#endif
    int dfd = open(dirpath, dflags);
    free(dirbuf);
    if (dfd < 0) return false;

    int suffix = snprintf(NULL, 0, ".tmp.%lu.%lld", pid, (long long)seq);
    if (suffix < 0) { close(dfd); return false; }
    char *tmp = (char *)malloc((size_t)base_len + (size_t)suffix + 1);
    if (!tmp) { close(dfd); oom(); }
    memcpy(tmp, base, (size_t)base_len);
    snprintf(tmp + (size_t)base_len, (size_t)suffix + 1, ".tmp.%lu.%lld", pid, (long long)seq);

    /* Reject a symlink at the destination itself without following it; all
       later operations stay relative to the already-open parent dirfd. */
    struct stat st;
    int sr = fstatat(dfd, base, &st, AT_SYMLINK_NOFOLLOW);
    if (sr == 0 && S_ISLNK(st.st_mode)) { free(tmp); close(dfd); return false; }
    if (sr != 0 && errno != ENOENT) { free(tmp); close(dfd); return false; }
    bool have_stat = sr == 0;

    int oflags = O_WRONLY | O_CREAT | O_EXCL;
#ifdef O_CLOEXEC
    oflags |= O_CLOEXEC;
#endif
#ifdef O_NOFOLLOW
    oflags |= O_NOFOLLOW;
#endif
    /* Born 0600: the sibling temp name is discoverable while data is being
       written. The final mode is applied only after the write completes. */
    int fd = openat(dfd, tmp, oflags, 0600);
    if (fd < 0) { free(tmp); close(dfd); return false; }
    bool ok = true;
    size_t off = 0;
    while (off < (size_t)data->len) {
        ssize_t w = write(fd, data->data + off, (size_t)data->len - off);
        if (w < 0) {
            if (errno == EINTR) continue;
            ok = false;
            break;
        }
        off += (size_t)w;
    }
    /* Apply ownership/mode after the write: write() clears setuid/setgid on
       unprivileged writes and fchown() may clear them as well. */
    if (ok && have_stat) {
        if (fchown(fd, st.st_uid, st.st_gid) != 0) {
            struct stat now;
            if (fstat(fd, &now) != 0 || now.st_uid != st.st_uid || now.st_gid != st.st_gid)
                ok = false;
        }
        if (ok && fchmod(fd, st.st_mode & 07777) != 0) ok = false;
    } else if (ok) {
        unsigned um = 0;
        bool have_um = false;
#if defined(__linux__)
        have_um = q_atomic_read_umask(&um);
#endif
        if (have_um) {
            if (fchmod(fd, (mode_t)(0666u & ~um)) != 0) ok = false;
        } else {
            mode_t pm = 0;
            if (q_atomic_probe_mode(dfd, base, base_len, pid, seq, &pm)) {
                if (fchmod(fd, pm) != 0) ok = false;
            }
            /* If /proc and the probe both fail, keep the safe 0600 rather
               than toggling the process-wide umask. */
        }
    }
    if (ok && fsync(fd) != 0) ok = false;
    if (close(fd) != 0) ok = false;
    if (ok && renameat(dfd, tmp, dfd, base) != 0) ok = false;
    if (ok) {
        /* Make the rename itself durable: fsync the parent directory. Some
           filesystems refuse fsync on directories, which is safe to ignore. */
        (void)fsync(dfd);
    } else {
        (void)unlinkat(dfd, tmp, 0);
    }
    close(dfd);
    free(tmp);
#endif
    return ok;
}

QUILL_EXPORT bool q_fs_append(QStr path, QStr data) {
    if (!q_str_cstr_ok(path)) return false;
    FILE *f = fopen(path->data, "ab");
    if (!f) return false;
    bool ok = fwrite(data->data, 1, (size_t)data->len, f) == (size_t)data->len;
    fclose(f);
    return ok;
}
QUILL_EXPORT QStr q_os_cwd(void) {
    char buf[4096];
#ifdef _WIN32
    if (_getcwd(buf, sizeof buf)) return q_str_new(buf, (int64_t)strlen(buf));
#else
    if (getcwd(buf, sizeof buf)) return q_str_new(buf, (int64_t)strlen(buf));
#endif
    return q_empty_str;
}
QUILL_EXPORT QStr q_os_platform(void) {
#ifdef _WIN32
    return q_str_new("windows", 7);
#elif defined(__APPLE__)
    return q_str_new("macos", 5);
#else
    return q_str_new("linux", 5);
#endif
}
QUILL_EXPORT void q_sleep_ms(int64_t ms) {
#ifdef _WIN32
    Sleep((DWORD)(ms > 0 ? ms : 0));
#else
    struct timespec ts;
    ts.tv_sec = ms / 1000;
    ts.tv_nsec = (ms % 1000) * 1000000L;
    nanosleep(&ts, NULL);
#endif
}
QUILL_EXPORT int64_t q_now_unix(void) { return (int64_t)time(NULL); }

/* ---------- threads / net ---------- */
typedef struct QThreadCtx {
    QUnit (*fn)(void);
    uint64_t rng_seed;
    bool joining;
#if defined(_WIN32)
    HANDLE thread;
#else
    pthread_t thread;
#endif
} QThreadCtx;

/* Handles are opaque values encoding a slot index and a generation:
   ((slot + 1) << 32) | gen, always positive. The registry lets a repeated or
   stale join be a safe no-op instead of dereferencing freed memory. The lock
   is taken only by spawn and join, never by user threads at runtime. */
typedef struct QThreadSlot {
    QThreadCtx *ctx;
    uint32_t gen;
} QThreadSlot;

static QThreadSlot *q_thread_slots = NULL;
static int64_t q_thread_slot_count = 0;
static int64_t q_thread_slot_cap = 0;
#if defined(_WIN32)
static SRWLOCK q_thread_lock = SRWLOCK_INIT;
static CONDITION_VARIABLE q_thread_cond = CONDITION_VARIABLE_INIT;
#define Q_THREAD_LOCK() AcquireSRWLockExclusive(&q_thread_lock)
#define Q_THREAD_UNLOCK() ReleaseSRWLockExclusive(&q_thread_lock)
#define Q_THREAD_WAIT() SleepConditionVariableSRW(&q_thread_cond, &q_thread_lock, INFINITE, 0)
#define Q_THREAD_BROADCAST() WakeAllConditionVariable(&q_thread_cond)
#else
static pthread_mutex_t q_thread_lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t q_thread_cond = PTHREAD_COND_INITIALIZER;
#define Q_THREAD_LOCK() pthread_mutex_lock(&q_thread_lock)
#define Q_THREAD_UNLOCK() pthread_mutex_unlock(&q_thread_lock)
#define Q_THREAD_WAIT() pthread_cond_wait(&q_thread_cond, &q_thread_lock)
#define Q_THREAD_BROADCAST() pthread_cond_broadcast(&q_thread_cond)
#endif

static int64_t q_thread_encode(int64_t slot, uint32_t gen) {
    return (int64_t)(((uint64_t)(slot + 1) << 32) | (uint64_t)gen);
}

static bool q_thread_decode(int64_t handle, int64_t *slot_out, uint32_t *gen_out) {
    if (handle <= 0) return false;
    uint64_t u = (uint64_t)handle;
    uint64_t idx = u >> 32;
    uint32_t gen = (uint32_t)(u & 0xffffffffULL);
    if (idx == 0 || gen == 0) return false;
    int64_t slot = (int64_t)(idx - 1);
    if (slot < 0 || slot >= q_thread_slot_count) return false;
    *slot_out = slot;
    *gen_out = gen;
    return true;
}

#if defined(_WIN32)
static DWORD WINAPI q_thread_trampoline(LPVOID arg) {
    QThreadCtx *c = (QThreadCtx *)arg;
    q_rng_enter_thread(c->rng_seed);
    c->fn();
    return 0;
}
#else
static void *q_thread_trampoline(void *arg) {
    QThreadCtx *c = (QThreadCtx *)arg;
    q_rng_enter_thread(c->rng_seed);
    c->fn();
    return NULL;
}
#endif

QUILL_EXPORT int64_t q_thread_spawn(QUnit (*fn)(void)) {
    QThreadCtx *c = (QThreadCtx *)malloc(sizeof(QThreadCtx));
    if (!c) return -1;
    c->fn = fn;
    c->rng_seed = q_rng_next_child_seed();
    c->joining = false;
    /* Create the OS thread before publishing its context in the slot
       registry. If the slot were published first, a concurrent join using a
       guessed handle could free the context while pthread_create is still
       initializing c->thread. The trampoline never waits on the registry, so
       starting it before publication is safe. */
#if defined(_WIN32)
    c->thread = CreateThread(NULL, 0, q_thread_trampoline, c, 0, NULL);
    if (!c->thread) {
        free(c);
        return -1;
    }
#else
    if (pthread_create(&c->thread, NULL, q_thread_trampoline, c) != 0) {
        free(c);
        return -1;
    }
#endif
    int64_t slot = -1;
    uint32_t gen = 1;
    Q_THREAD_LOCK();
    for (int64_t i = 0; i < q_thread_slot_count; i++) {
        if (!q_thread_slots[i].ctx) {
            slot = i;
            gen = q_thread_slots[i].gen ? q_thread_slots[i].gen : 1;
            q_thread_slots[i].gen = gen;
            q_thread_slots[i].ctx = c;
            break;
        }
    }
    if (slot < 0) {
        if (q_thread_slot_count == q_thread_slot_cap) {
            int64_t ncap = q_thread_slot_cap ? q_thread_slot_cap * 2 : 16;
            QThreadSlot *n = (QThreadSlot *)realloc(q_thread_slots, (size_t)ncap * sizeof(QThreadSlot));
            if (!n) {
                Q_THREAD_UNLOCK();
                /* Slot publication failed after the thread started: reap it
                   before returning the spawn failure. */
#if defined(_WIN32)
                WaitForSingleObject(c->thread, INFINITE);
                CloseHandle(c->thread);
#else
                pthread_join(c->thread, NULL);
#endif
                free(c);
                return -1;
            }
            memset(n + q_thread_slot_cap, 0, (size_t)(ncap - q_thread_slot_cap) * sizeof(QThreadSlot));
            q_thread_slots = n;
            q_thread_slot_cap = ncap;
        }
        slot = q_thread_slot_count++;
        gen = 1;
        q_thread_slots[slot].gen = gen;
        q_thread_slots[slot].ctx = c;
    }
    int64_t handle = q_thread_encode(slot, gen);
    Q_THREAD_UNLOCK();
    return handle;
}

QUILL_EXPORT void q_thread_join(int64_t handle) {
    QThreadCtx *c = NULL;
    Q_THREAD_LOCK();
    for (;;) {
        int64_t slot;
        uint32_t gen;
        if (!q_thread_decode(handle, &slot, &gen) ||
            !q_thread_slots[slot].ctx || q_thread_slots[slot].gen != gen) {
            Q_THREAD_UNLOCK();
            return;
        }
        QThreadCtx *cand = q_thread_slots[slot].ctx;
#if defined(_WIN32)
        bool self = GetCurrentThreadId() == GetThreadId(cand->thread);
#else
        bool self = pthread_equal(pthread_self(), cand->thread) != 0;
#endif
        if (self) {
            /* Joining oneself would deadlock on Windows and fail with EDEADLK
               while leaking resources on POSIX; leave the slot intact. */
            Q_THREAD_UNLOCK();
            return;
        }
        if (!cand->joining) {
            /* Exactly one caller performs the OS join. Concurrent joiners of
               the same handle wait on the condition variable until the slot
               has been retired, so every join observes worker completion. */
            cand->joining = true;
            c = cand;
            break;
        }
        Q_THREAD_WAIT();
    }
    Q_THREAD_UNLOCK();
#if defined(_WIN32)
    WaitForSingleObject(c->thread, INFINITE);
    CloseHandle(c->thread);
#else
    pthread_join(c->thread, NULL);
#endif
    Q_THREAD_LOCK();
    for (int64_t i = 0; i < q_thread_slot_count; i++) {
        if (q_thread_slots[i].ctx == c) {
            q_thread_slots[i].ctx = NULL;
            uint32_t next = q_thread_slots[i].gen + 1;
            if (next == 0) next = 1;
            q_thread_slots[i].gen = next;
            break;
        }
    }
    Q_THREAD_BROADCAST();
    Q_THREAD_UNLOCK();
    free(c);
}
#if defined(_WIN32)
static BOOL CALLBACK q_net_init_once(PINIT_ONCE once, PVOID param, PVOID *ctx) {
    (void)once; (void)param; (void)ctx;
    WSADATA w;
    return WSAStartup(MAKEWORD(2, 2), &w) == 0;
}
#endif
static void q_net_init(void) {
#if defined(_WIN32)
    static INIT_ONCE once = INIT_ONCE_STATIC_INIT;
    InitOnceExecuteOnce(&once, q_net_init_once, NULL, NULL);
#endif
}

/* Create a socket that is not inherited by child processes (and, on Apple
   platforms, never raises SIGPIPE on a closed peer). */
static q_sock_t q_sock_setup(q_sock_t fd) {
#if defined(_WIN32)
    if (fd != Q_INVALID_SOCK) {
        (void)SetHandleInformation((HANDLE)(uintptr_t)fd, HANDLE_FLAG_INHERIT, 0);
    }
#else
    if (fd >= 0) {
        (void)fcntl(fd, F_SETFD, FD_CLOEXEC);
#if defined(__APPLE__) && defined(SO_NOSIGPIPE)
        int yes = 1;
        (void)setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, (const char *)&yes, sizeof yes);
#endif
    }
#endif
    return fd;
}

static q_sock_t q_sock_create(int family, int type, int proto) {
#if !defined(_WIN32) && defined(SOCK_CLOEXEC)
    q_sock_t fd = socket(family, type | SOCK_CLOEXEC, proto);
    if (fd < 0 && errno == EINVAL) fd = socket(family, type, proto);
    return q_sock_setup(fd);
#else
    return q_sock_setup(socket(family, type, proto));
#endif
}

#if !defined(_WIN32) && defined(F_DUPFD_CLOEXEC)
static q_sock_t q_sock_dup(q_sock_t fd) {
    int d = fcntl(fd, F_DUPFD_CLOEXEC, 0);
    if (d < 0) return -1;
    return q_sock_setup(d);
}
#elif !defined(_WIN32)
static q_sock_t q_sock_dup(q_sock_t fd) {
    return q_sock_setup(dup(fd));
}
#endif

static int64_t q_tcp_connect_impl(QStr host, int64_t port, int64_t timeout_ms, bool timed) {
    if (port < 0 || port > 65535) return -1;
    if (!q_str_cstr_ok(host)) return -1;
    q_net_init();
    char *h = (char *)malloc((size_t)host->len + 1);
    if (!h) return -1;
    if (host->len > 0) memcpy(h, host->data, (size_t)host->len);
    h[host->len] = 0;
    char portbuf[32];
    snprintf(portbuf, sizeof portbuf, "%lld", (long long)port);
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    int gai = getaddrinfo(h, portbuf, &hints, &res);
    free(h);
    if (gai != 0) return -1;
    if (timeout_ms > 2147483647LL) timeout_ms = 2147483647LL;
    for (struct addrinfo *ai = res; ai; ai = ai->ai_next) {
        q_sock_t fd = q_sock_create(ai->ai_family, ai->ai_socktype, ai->ai_protocol);
        if (fd == Q_INVALID_SOCK) continue;
        if (!timed) {
            if (connect(fd, ai->ai_addr, (int)ai->ai_addrlen) == 0) {
                freeaddrinfo(res);
                return (int64_t)fd;
            }
            Q_CLOSE_SOCK(fd);
            continue;
        }
#if defined(_WIN32)
        u_long nb = 1;
        if (ioctlsocket(fd, FIONBIO, &nb) != 0) { Q_CLOSE_SOCK(fd); continue; }
        int cr = connect(fd, ai->ai_addr, (int)ai->ai_addrlen);
        int wsaerr = (cr == 0) ? 0 : WSAGetLastError();
        bool pending = cr != 0 && wsaerr == WSAEWOULDBLOCK;
#else
        int flags = fcntl(fd, F_GETFL, 0);
        if (flags < 0) { Q_CLOSE_SOCK(fd); continue; }
        if (fcntl(fd, F_SETFL, flags | O_NONBLOCK) != 0) { Q_CLOSE_SOCK(fd); continue; }
        int cr = connect(fd, ai->ai_addr, (int)ai->ai_addrlen);
        int cerr = errno;
        bool pending = cr != 0 && (cerr == EINPROGRESS || cerr == EWOULDBLOCK);
#endif
        bool ok = (cr == 0);
        if (pending) {
#if defined(_WIN32)
            /* WSAPoll has no FD_SETSIZE cap (select silently ignores sockets
               >= 64 in a fd_set and turns a completed connect into a false
               timeout). Retry on interruption within one deadline. */
            struct pollfd pfd;
            pfd.fd = (q_sock_t)fd;
            pfd.events = POLLOUT;
            pfd.revents = 0;
            bool ready = false;
            int64_t start = q_clock_ms();
            for (;;) {
                int64_t elapsed = q_clock_ms() - start;
                int64_t wait = timeout_ms - elapsed;
                if (wait <= 0) break;
                int pr = WSAPoll(&pfd, 1, (int)(wait > 2147483647LL ? 2147483647LL : wait));
                if (pr < 0) {
                    if (WSAGetLastError() == WSAEINTR) continue;
                    break;
                }
                if (pr == 0) break;
                if (pfd.revents & POLLNVAL) break;
                ready = (pfd.revents & (POLLOUT | POLLERR | POLLHUP)) != 0;
                break;
            }
#else
            /* poll() has no FD_SETSIZE limit: select() corrupts the stack
               when fd >= 1024. Retry on EINTR within the same deadline. */
            struct pollfd pfd;
            pfd.fd = fd;
            pfd.events = POLLOUT;
            pfd.revents = 0;
            bool ready = false;
            int64_t start = q_clock_ms();
            for (;;) {
                int64_t elapsed = q_clock_ms() - start;
                int64_t wait = timeout_ms - elapsed;
                if (wait <= 0) break;
                int pr = poll(&pfd, 1, (int)(wait > 2147483647LL ? 2147483647LL : wait));
                if (pr < 0) {
                    if (errno == EINTR) continue;
                    break;
                }
                if (pr == 0) break;
                if (pfd.revents & POLLNVAL) break;
                ready = (pfd.revents & (POLLOUT | POLLERR | POLLHUP)) != 0;
                break;
            }
#endif
            if (ready) {
                int soerr = 0;
#if defined(_WIN32)
                int sl = (int)sizeof soerr;
#else
                socklen_t sl = (socklen_t)sizeof soerr;
#endif
                if (getsockopt(fd, SOL_SOCKET, SO_ERROR, (char *)&soerr, &sl) == 0 && soerr == 0) ok = true;
            }
        }
#if defined(_WIN32)
        u_long block = 0;
        ioctlsocket(fd, FIONBIO, &block);
#else
        (void)fcntl(fd, F_SETFL, flags);
#endif
        if (ok) {
            freeaddrinfo(res);
            return (int64_t)fd;
        }
        Q_CLOSE_SOCK(fd);
    }
    freeaddrinfo(res);
    return -1;
}

QUILL_EXPORT int64_t q_tcp_connect(QStr host, int64_t port) {
    return q_tcp_connect_impl(host, port, 0, false);
}

QUILL_EXPORT int64_t q_tcp_connect_timeout(QStr host, int64_t port, int64_t timeout_ms) {
    if (timeout_ms < 0) return q_tcp_connect_impl(host, port, 0, false);
    return q_tcp_connect_impl(host, port, timeout_ms, true);
}

static int64_t q_tcp_listen_impl(int64_t port, bool shared) {
    if (port < 0 || port > 65535) return -1;
    q_net_init();
    q_sock_t fd = q_sock_create(AF_INET, SOCK_STREAM, 0);
    if (fd == Q_INVALID_SOCK) return -1;
    int yes = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, (const char *)&yes, sizeof yes);
#if defined(SO_REUSEPORT) && !defined(_WIN32)
    if (shared) setsockopt(fd, SOL_SOCKET, SO_REUSEPORT, (const char *)&yes, sizeof yes);
#else
    (void)shared;
#endif
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof addr);
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_ANY);
    addr.sin_port = htons((uint16_t)port);
    if (bind(fd, (struct sockaddr *)&addr, sizeof addr) != 0) {
        Q_CLOSE_SOCK(fd);
        return -1;
    }
#ifdef SOMAXCONN
    if (listen(fd, SOMAXCONN) != 0) {
#else
    if (listen(fd, 128) != 0) {
#endif
        Q_CLOSE_SOCK(fd);
        return -1;
    }
    return (int64_t)fd;
}

QUILL_EXPORT int64_t q_tcp_listen(int64_t port) { return q_tcp_listen_impl(port, false); }

/* Shared listener: every caller for the same port gets a dup() of one
   process-wide listening socket, so all worker threads accept from the same
   queue. SO_REUSEPORT would give each worker a private queue, letting a busy
   worker hold connections that an idle worker could have served. The cached
   listening fd stays open for the lifetime of the process. */
#if !defined(_WIN32)
#define Q_LISTEN_CACHE_MAX 16
struct QListenCacheEntry { int64_t port; int64_t fd; };
static pthread_mutex_t q_listen_cache_mu = PTHREAD_MUTEX_INITIALIZER;
static struct QListenCacheEntry q_listen_cache[Q_LISTEN_CACHE_MAX];
static int q_listen_cache_n = 0;
#endif

QUILL_EXPORT int64_t q_tcp_listen_shared(int64_t port) {
#if defined(_WIN32)
    /* Winsock: several threads may accept() on the same listening socket. */
    return q_tcp_listen_impl(port, true);
#else
    if (port < 0 || port > 65535) return -1;
    /* Port 0 asks the kernel for a fresh ephemeral port on every call and
       must never be cached: caching it would hand later callers a listener
       on the first caller's port instead of their own. */
    if (port == 0) return q_tcp_listen_impl(0, false);
    pthread_mutex_lock(&q_listen_cache_mu);
    for (int i = 0; i < q_listen_cache_n; i++) {
        if (q_listen_cache[i].port == port) {
            int64_t fd = q_listen_cache[i].fd;
            int64_t dup_fd = (int64_t)q_sock_dup((q_sock_t)fd);
            pthread_mutex_unlock(&q_listen_cache_mu);
            return dup_fd;
        }
    }
    int64_t fd = q_tcp_listen_impl(port, false);
    if (fd < 0) {
        pthread_mutex_unlock(&q_listen_cache_mu);
        return -1;
    }
    if (q_listen_cache_n < Q_LISTEN_CACHE_MAX) {
        q_listen_cache[q_listen_cache_n].port = port;
        q_listen_cache[q_listen_cache_n].fd = fd;
        q_listen_cache_n++;
        int64_t dup_fd = (int64_t)q_sock_dup((q_sock_t)fd);
        pthread_mutex_unlock(&q_listen_cache_mu);
        return dup_fd;
    }
    int64_t dup_fd = (int64_t)q_sock_dup((q_sock_t)fd);
    pthread_mutex_unlock(&q_listen_cache_mu);
    /* Not cached: the original listener is ours alone, so release it once
       the caller has its own descriptor. */
    Q_CLOSE_SOCK((q_sock_t)fd);
    return dup_fd;
#endif
}

static bool q_net_fd_valid(int64_t fd) {
    if (fd < 0) return false;
#if !defined(_WIN32)
    /* POSIX sockets are int; reject values that would truncate (and alias
       another descriptor) before any cast to q_sock_t/int. */
    if (fd > (int64_t)INT_MAX) return false;
#endif
    return true;
}

QUILL_EXPORT int64_t q_net_accept(int64_t listen_fd) {
    if (!q_net_fd_valid(listen_fd)) return -1;
    struct sockaddr_storage ss;
    socklen_t sl = sizeof ss;
    q_sock_t fd = Q_INVALID_SOCK;
    for (;;) {
#if defined(__linux__) && defined(SOCK_CLOEXEC)
        fd = accept4((q_sock_t)listen_fd, (struct sockaddr *)&ss, &sl, SOCK_CLOEXEC);
        if (fd == Q_INVALID_SOCK && errno == ENOSYS) {
            fd = accept((q_sock_t)listen_fd, (struct sockaddr *)&ss, &sl);
        }
#else
        fd = accept((q_sock_t)listen_fd, (struct sockaddr *)&ss, &sl);
#endif
        if (fd != Q_INVALID_SOCK) break;
#if defined(_WIN32)
        if (WSAGetLastError() == WSAEINTR) continue;
#else
        if (errno == EINTR) continue;
#endif
        return -1;
    }
    return (int64_t)q_sock_setup(fd);
}

QUILL_EXPORT int64_t q_net_send(int64_t fd, QStr data) {
    if (!q_net_fd_valid(fd)) return -1;
    int64_t total = 0;
#if defined(MSG_NOSIGNAL)
    const int flags = MSG_NOSIGNAL;
#else
    const int flags = 0;
#endif
    while (total < data->len) {
        int64_t remaining = data->len - total;
        int chunk = remaining > 2147483647LL ? 2147483647 : (int)remaining;
        int n = (int)send((q_sock_t)fd, (const char *)(data->data + total),
                          chunk, flags);
        if (n == 0) return -1;
        if (n < 0) {
#if defined(_WIN32)
            if (WSAGetLastError() == WSAEINTR) continue;
#else
            if (errno == EINTR) continue;
#endif
            return -1;
        }
        total += n;
    }
    return total;
}

static QStr q_net_try_recv_impl(int64_t fd, int64_t max_bytes, QStr *err) {
    if (err) *err = NULL;
    if (!q_net_fd_valid(fd) || max_bytes <= 0) {
        if (err) *err = q_str_new("invalid argument", 16);
        return q_empty_str;
    }
    if (max_bytes > 1073741824LL) max_bytes = 1073741824LL;
    char *buf = (char *)malloc((size_t)max_bytes);
    if (!buf) {
        if (err) *err = q_str_new("out of memory", 13);
        return q_empty_str;
    }
#if defined(_WIN32)
    for (;;) {
        int n = recv((q_sock_t)fd, buf, (int)max_bytes, 0);
        if (n > 0) {
            QStr out = q_str_new(buf, (int64_t)n);
            free(buf);
            return out;
        }
        if (n == 0) { free(buf); return q_empty_str; }
        int e = WSAGetLastError();
        free(buf);
        if (err) {
            if (e == WSAEWOULDBLOCK || e == WSAETIMEDOUT) {
                *err = q_str_new("timeout", 7);
            } else {
                char msg[64];
                int m = snprintf(msg, sizeof msg, "recv failed: winsock error %d", e);
                if (m < 0) m = 0;
                if (m > (int)sizeof msg - 1) m = (int)sizeof msg - 1;
                *err = q_str_new(msg, (int64_t)m);
            }
        }
        return q_empty_str;
    }
#else
    for (;;) {
        ssize_t n = recv((q_sock_t)fd, buf, (size_t)max_bytes, 0);
        if (n > 0) {
            QStr out = q_str_new(buf, (int64_t)n);
            free(buf);
            return out;
        }
        if (n == 0) { free(buf); return q_empty_str; } /* orderly peer close */
        int e = errno;
        if (e == EINTR) continue;
        free(buf);
        if (err) {
            if (e == EAGAIN || e == EWOULDBLOCK) {
                *err = q_str_new("timeout", 7);
            } else {
                *err = q_io_error_str("recv failed", e);
            }
        }
        return q_empty_str;
    }
#endif
}

QUILL_EXPORT QStr q_net_try_recv(int64_t fd, int64_t max_bytes, QStr *err) {
    return q_net_try_recv_impl(fd, max_bytes, err);
}

QUILL_EXPORT QStr q_net_recv(int64_t fd, int64_t max_bytes) {
    QStr err = NULL;
    QStr out = q_net_try_recv_impl(fd, max_bytes, &err);
    if (err) {
        q_str_release(err);
        return q_empty_str;
    }
    return out;
}

QUILL_EXPORT bool q_net_set_timeout(int64_t fd, int64_t ms) {
    if (!q_net_fd_valid(fd)) return false;
    if (ms < 0) ms = 0;
    if (ms > 2147483647LL) ms = 2147483647LL;
#if defined(_WIN32)
    DWORD tv = (DWORD)ms;
    return setsockopt((SOCKET)fd, SOL_SOCKET, SO_RCVTIMEO, (const char *)&tv, sizeof tv) == 0
        && setsockopt((SOCKET)fd, SOL_SOCKET, SO_SNDTIMEO, (const char *)&tv, sizeof tv) == 0;
#else
    struct timeval tv;
    tv.tv_sec = (time_t)(ms / 1000);
    tv.tv_usec = (suseconds_t)((ms % 1000) * 1000);
    return setsockopt((int)fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv) == 0
        && setsockopt((int)fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv) == 0;
#endif
}

QUILL_EXPORT bool q_net_shutdown(int64_t fd, int64_t how) {
    if (!q_net_fd_valid(fd) || how < 0 || how > 2) return false;
#if defined(_WIN32)
    int sh = how == 0 ? SD_RECEIVE : (how == 1 ? SD_SEND : SD_BOTH);
    return shutdown((SOCKET)fd, sh) == 0;
#else
    int sh = how == 0 ? SHUT_RD : (how == 1 ? SHUT_WR : SHUT_RDWR);
    return shutdown((int)fd, sh) == 0;
#endif
}

QUILL_EXPORT void q_net_close(int64_t fd) {
    if (q_net_fd_valid(fd)) Q_CLOSE_SOCK((q_sock_t)fd);
}

QUILL_EXPORT bool q_net_set_nonblocking(int64_t fd, bool on) {
    if (!q_net_fd_valid(fd)) return false;
#if defined(_WIN32)
    q_net_init();
    u_long nb = on ? 1UL : 0UL;
    return ioctlsocket((q_sock_t)fd, FIONBIO, &nb) == 0;
#else
    int flags = fcntl((int)fd, F_GETFL, 0);
    if (flags < 0) return false;
    int nflags = on ? (flags | O_NONBLOCK) : (flags & ~O_NONBLOCK);
    return fcntl((int)fd, F_SETFL, nflags) == 0;
#endif
}

QUILL_EXPORT int64_t q_net_try_send(int64_t fd, QStr data, QStr *err) {
    if (err) *err = NULL;
    if (!q_net_fd_valid(fd) || !data || data->len < 0) {
        if (err) *err = q_str_new("invalid argument", 16);
        return 0;
    }
    if (data->len == 0) return 0;
    int chunk = data->len > 2147483647LL ? 2147483647 : (int)data->len;
#if defined(MSG_NOSIGNAL)
    const int flags = MSG_NOSIGNAL;
#else
    const int flags = 0;
#endif
    for (;;) {
        int n = (int)send((q_sock_t)fd, (const char *)data->data, chunk, flags);
        if (n > 0) return (int64_t)n;
        if (n == 0) {
            if (err) *err = q_str_new("send failed: connection closed", 30);
            return 0;
        }
#if defined(_WIN32)
        int e = WSAGetLastError();
        if (e == WSAEINTR) continue;
        if (err) {
            if (e == WSAEWOULDBLOCK || e == WSAETIMEDOUT) {
                *err = q_str_new("timeout", 7);
            } else {
                char msg[64];
                int m = snprintf(msg, sizeof msg, "send failed: winsock error %d", e);
                if (m < 0) m = 0;
                if (m > (int)sizeof msg - 1) m = (int)sizeof msg - 1;
                *err = q_str_new(msg, (int64_t)m);
            }
        }
#else
        int e = errno;
        if (e == EINTR) continue;
        if (err) {
            if (e == EAGAIN || e == EWOULDBLOCK || e == ETIMEDOUT) {
                *err = q_str_new("timeout", 7);
            } else {
                *err = q_io_error_str("send failed", e);
            }
        }
#endif
        return 0;
    }
}

static QArr *q_net_poll_empty(void) {
    return q_arr_new((int64_t)sizeof(int64_t), QK_PLAIN);
}

static int q_net_poll_wait_ms(int64_t timeout_ms, int64_t start) {
    if (timeout_ms < 0) return -1;
    int64_t elapsed = q_clock_ms() - start;
    int64_t remaining = timeout_ms - elapsed;
    if (remaining < 0) remaining = 0;
    if (remaining > 2147483647LL) remaining = 2147483647LL;
    return (int)remaining;
}

#if defined(_WIN32)
/* WSAPoll is declared by Winsock2 headers for Windows Vista+; older header
   targets fall back to a bounded select(). */
#if defined(_WIN32_WINNT) && (_WIN32_WINNT >= 0x0600)
#define Q_NET_POLL_USE_WSAPOLL 1
#else
#define Q_NET_POLL_USE_WSAPOLL 0
#endif
#if !Q_NET_POLL_USE_WSAPOLL
/* Winsock fd_set is an array of SOCKET handles capped by fd_count. Add only
   while there is capacity so the set can never overflow FD_SETSIZE. */
static bool q_net_fdset_add(fd_set *set, q_sock_t s) {
    if (FD_ISSET(s, set)) return true;
    if (set->fd_count >= FD_SETSIZE) return false;
    FD_SET(s, set);
    return true;
}
#endif
#else
#define Q_NET_POLL_USE_WSAPOLL 0
#endif

static QArr *q_net_poll_impl(QArr *fds, int64_t timeout_ms, bool want_write) {
    if (!fds || fds->len <= 0 || fds->len > fds->cap || fds->kind != QK_PLAIN ||
        fds->esz != (int64_t)sizeof(int64_t) || !fds->data) {
        return q_net_poll_empty();
    }
    uint64_t un = (uint64_t)fds->len;
    if (un > (uint64_t)SIZE_MAX / (uint64_t)sizeof(struct pollfd) ||
        un > (uint64_t)SIZE_MAX / (uint64_t)sizeof(int64_t)) {
        return q_net_poll_empty();
    }
    size_t n = (size_t)un;
    struct pollfd *pfds = (struct pollfd *)malloc(n * sizeof *pfds);
    int64_t *orig = (int64_t *)malloc(n * sizeof *orig);
    if (!pfds || !orig) {
        free(pfds);
        free(orig);
        return q_net_poll_empty();
    }
    short ev = want_write ? POLLOUT : POLLIN;
    const int64_t *in = (const int64_t *)fds->data;
    size_t m = 0;
    for (size_t i = 0; i < n; i++) {
        int64_t fd = in[i];
        if (!q_net_fd_valid(fd)) continue;
        pfds[m].fd = (q_sock_t)fd;
        pfds[m].events = ev;
        pfds[m].revents = 0;
        orig[m] = fd;
        m++;
    }
    if (m == 0) {
        free(pfds);
        free(orig);
        return q_net_poll_empty();
    }
    int rc = 0;
    int attempts = 0;
    int64_t start = q_clock_ms();
    for (;;) {
        int wait = q_net_poll_wait_ms(timeout_ms, start);
#if defined(_WIN32) && !Q_NET_POLL_USE_WSAPOLL
        fd_set rfds, wfds, efds;
        FD_ZERO(&rfds);
        FD_ZERO(&wfds);
        FD_ZERO(&efds);
        fd_set *target = want_write ? &wfds : &rfds;
        bool any = false;
        for (size_t j = 0; j < m; j++) {
            q_sock_t s = pfds[j].fd;
            if (!q_net_fdset_add(target, s)) continue;
            (void)q_net_fdset_add(&efds, s);
            any = true;
        }
        if (!any) { rc = 0; break; }
        struct timeval tv;
        struct timeval *tvp = NULL;
        if (timeout_ms >= 0) {
            int ms = wait < 0 ? 0 : wait;
            tv.tv_sec = (long)(ms / 1000);
            tv.tv_usec = (long)((ms % 1000) * 1000);
            tvp = &tv;
        }
        int sr = select(0, &rfds, &wfds, &efds, tvp);
        if (sr < 0) {
            if (WSAGetLastError() == WSAEINTR && attempts < 16) {
                attempts++;
                continue;
            }
            rc = -1;
            break;
        }
        if (sr == 0 && timeout_ms >= 0 && q_clock_ms() - start < timeout_ms) {
            continue;
        }
        if (sr == 0) { rc = 0; break; }
        for (size_t j = 0; j < m; j++) {
            pfds[j].revents = 0;
            q_sock_t s = pfds[j].fd;
            if ((want_write ? FD_ISSET(s, &wfds) : FD_ISSET(s, &rfds))) {
                pfds[j].revents = (short)(pfds[j].revents | ev);
            }
            if (FD_ISSET(s, &efds)) {
                pfds[j].revents = (short)(pfds[j].revents | POLLERR);
            }
        }
        rc = 1;
        break;
#elif defined(_WIN32)
        if (m > (size_t)ULONG_MAX) { rc = -1; break; }
        rc = WSAPoll(pfds, (ULONG)m, wait);
        if (rc < 0) {
            if (WSAGetLastError() == WSAEINTR && attempts < 16) {
                attempts++;
                continue;
            }
        } else if (rc == 0 && timeout_ms >= 0 && q_clock_ms() - start < timeout_ms) {
            continue;
        }
        break;
#else
        rc = poll(pfds, (nfds_t)m, wait);
        if (rc < 0) {
            if (errno == EINTR && attempts < 16) {
                attempts++;
                continue;
            }
        } else if (rc == 0 && timeout_ms >= 0 && q_clock_ms() - start < timeout_ms) {
            continue;
        }
        break;
#endif
    }
    QArr *out = q_net_poll_empty();
    if (rc > 0) {
        short ready = (short)(ev | POLLERR | POLLHUP);
        for (size_t j = 0; j < m; j++) {
            short rv = pfds[j].revents;
            if (rv & POLLNVAL) continue;
            if (rv & ready) {
                int64_t v = orig[j];
                q_arr_push_raw(out, &v);
            }
        }
    }
    free(pfds);
    free(orig);
    return out;
}

QUILL_EXPORT QArr *q_net_poll_read(QArr *fds, int64_t timeout_ms) {
    return q_net_poll_impl(fds, timeout_ms, false);
}

QUILL_EXPORT QArr *q_net_poll_write(QArr *fds, int64_t timeout_ms) {
    return q_net_poll_impl(fds, timeout_ms, true);
}

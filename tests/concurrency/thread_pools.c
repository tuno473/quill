/* Concurrency, thread-exit cleanup and cross-thread ownership harness for
   runtime/quill_rt.c. Built by scripts/check_concurrency.sh with
   ASan+UBSan+LSan and (when available) ThreadSanitizer. */
#define _POSIX_C_SOURCE 200809L
#include "quill_rt.h"
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sched.h>
#include <signal.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>
#include <dirent.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <arpa/inet.h>
#include <fcntl.h>
#include <sys/stat.h>

static int failures = 0;
#define EXPECT(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL line %d: %s\n", __LINE__, msg); \
        failures++; \
    } \
} while (0)

static const int STR_LENS[8] = { 18, 34, 66, 98, 162, 226, 354, 482 };
static char PATTERN[640];

static void init_pattern(void) {
    for (int i = 0; i < 640; i++) PATTERN[i] = (char)('a' + (i % 26));
}

static uint64_t mix(uint64_t h, const unsigned char *p, size_t n) {
    for (size_t i = 0; i < n; i++) {
        h ^= (uint64_t)p[i];
        h *= 1099511628211ULL;
    }
    return h;
}

static const char *JSON_DOC =
    "{\"title\":\"concurrency\",\"n\":42,\"ok\":true,"
    "\"tags\":[\"a\",\"b\",\"c\"],\"nested\":{\"x\":[1,2,3],\"y\":\"zz\"}}";

/* ---------- 1. parallel pool stress (pthread workers) ---------- */
typedef struct {
    pthread_t tid;
    uint64_t checksum;
} StressWorker;

static void *stress_worker(void *arg) {
    StressWorker *w = (StressWorker *)arg;
    uint64_t h = 1469598103934665603ULL;

    for (int it = 0; it < 200; it++) {
        for (int k = 0; k < 8; k++) {
            int len = STR_LENS[k];
            int off = (it + k) % 32;
            QStr s = q_str_new(PATTERN + off, len);
            if (s->len != len || memcmp(s->data, PATTERN + off, (size_t)len) != 0) {
                fprintf(stderr, "FAIL: string content corrupted (class %d)\n", k);
                failures++;
            }
            h = mix(h, (const unsigned char *)s->data, (size_t)len);
            q_str_release(s);
        }

        QStr a = q_str_new(PATTERN, 24);
        QStr b = q_str_new(PATTERN + 5, 40);
        QStr c = q_str_concat(a, b);
        if (c->len != 64 || memcmp(c->data, PATTERN, 24) != 0 ||
            memcmp(c->data + 24, PATTERN + 5, 40) != 0) {
            fprintf(stderr, "FAIL: concat content corrupted\n");
            failures++;
        }
        h = mix(h, (const unsigned char *)c->data, 64);
        q_str_release(c);
        q_str_release(a);
        q_str_release(b);

        QMap *m = q_map_new(8, QK_PLAIN, QK_PLAIN);
        for (int j = 0; j < 16; j++) q_map_set_ii(m, (int64_t)(it * 31 + j), (int64_t)(j * 7 + 1));
        for (int j = 0; j < 16; j++) {
            int64_t v = 0;
            if (!q_map_get_ii(m, (int64_t)(it * 31 + j), &v) || v != (int64_t)(j * 7 + 1)) {
                fprintf(stderr, "FAIL: map value mismatch\n");
                failures++;
            }
            h = (h ^ (uint64_t)v) * 1099511628211ULL;
        }
        for (int j = 0; j < 8; j++) q_map_del_ii(m, (int64_t)(it * 31 + j));
        if (q_map_len(m) != 8) {
            fprintf(stderr, "FAIL: map length after delete\n");
            failures++;
        }
        q_map_release(m);

        QMap *sm = q_map_new(8, QK_STR, QK_STR);
        for (int j = 0; j < 8; j++) {
            QStr key = q_str_new(PATTERN + j, 10 + j);
            QStr val = q_str_new(PATTERN + 32 + j, 20 + j);
            q_map_set_raw(sm, &key, &val);
            q_str_release(key);
            q_str_release(val);
        }
        for (int j = 0; j < 8; j++) {
            QStr key = q_str_new(PATTERN + j, 10 + j);
            QStr out = NULL;
            int vlen = 20 + j;
            if (!q_map_get_raw(sm, &key, &out) || !out || out->len != vlen ||
                memcmp(out->data, PATTERN + 32 + j, (size_t)vlen) != 0) {
                fprintf(stderr, "FAIL: string map content mismatch\n");
                failures++;
            } else {
                h = mix(h, (const unsigned char *)out->data, (size_t)vlen);
            }
            q_str_release(key);
        }
        q_map_release(sm);

        QStr doc = q_str_new(JSON_DOC, (int64_t)strlen(JSON_DOC));
        QJson *root = q_json_parse(doc);
        q_str_release(doc);
        if (!root) {
            fprintf(stderr, "FAIL: json parse\n");
            failures++;
        } else {
            QStr enc = q_json_stringify(root, (it & 1) != 0);
            QJson *again = q_json_parse(enc);
            if (!again || q_json_len(again) != q_json_len(root)) {
                fprintf(stderr, "FAIL: json roundtrip\n");
                failures++;
            }
            h = mix(h, (const unsigned char *)enc->data, (size_t)enc->len);
            q_str_release(enc);
            q_json_release(again);
            q_json_release(root);
        }

        /* Debug builds run q_json_reaches on every set; exercise it in parallel. */
        QJson *o1 = q_json_objv();
        QJson *o2 = q_json_objv();
        QStr k1 = q_str_new("x", 1);
        q_json_obj_set(o1, k1, q_json_intv(it));
        q_str_release(k1);
        QStr k2 = q_str_new("y", 1);
        q_json_obj_set(o2, k2, q_json_retain(o1));
        q_str_release(k2);
        q_json_release(o2);
        q_json_release(o1);

        int64_t r = q_random_i64(-1000, 1000);
        if (r < -1000 || r > 1000) {
            fprintf(stderr, "FAIL: random out of range\n");
            failures++;
        }
    }
    w->checksum = h;
    return NULL;
}

static void test_parallel_stress(void) {
    enum { N = 8 };
    StressWorker ws[N];
    for (int i = 0; i < N; i++) {
        if (pthread_create(&ws[i].tid, NULL, stress_worker, &ws[i]) != 0) {
            fprintf(stderr, "FAIL: pthread_create\n");
            failures++;
            return;
        }
    }
    for (int i = 0; i < N; i++) pthread_join(ws[i].tid, NULL);
    for (int i = 1; i < N; i++) {
        EXPECT(ws[i].checksum == ws[0].checksum, "worker checksum differs across threads");
    }
    printf("ok   parallel pool stress (8 threads, deterministic checksum)\n");
}

/* ---------- 2. cross-thread ownership transfer ---------- */
typedef struct {
    QStr s;
    QMap *m;
    QJson *j;
} Bundle;

static pthread_mutex_t xfer_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t xfer_cv = PTHREAD_COND_INITIALIZER;
static Bundle xfer_slot;
static int xfer_ready = 0;
static int xfer_consumed = 0;
static int xfer_stop = 0;

static void *xfer_consumer(void *arg) {
    (void)arg;
    for (;;) {
        pthread_mutex_lock(&xfer_mu);
        while (!xfer_ready && !xfer_stop) pthread_cond_wait(&xfer_cv, &xfer_mu);
        if (xfer_ready) {
            Bundle b = xfer_slot;
            xfer_ready = 0;
            pthread_mutex_unlock(&xfer_mu);
            q_json_release(b.j);
            q_map_release(b.m);
            q_str_release(b.s);
            pthread_mutex_lock(&xfer_mu);
            xfer_consumed = 1;
            pthread_cond_broadcast(&xfer_cv);
            pthread_mutex_unlock(&xfer_mu);
        } else if (xfer_stop) {
            pthread_mutex_unlock(&xfer_mu);
            break;
        }
    }
    return NULL;
}

static void test_cross_thread_transfer(void) {
    pthread_t tid;
    if (pthread_create(&tid, NULL, xfer_consumer, NULL) != 0) {
        fprintf(stderr, "FAIL: transfer pthread_create\n");
        failures++;
        return;
    }
    for (int i = 0; i < 500; i++) {
        Bundle b;
        b.s = q_str_new(PATTERN + (i % 64), 300);
        b.m = q_map_new(8, QK_PLAIN, QK_PLAIN);
        q_map_set_ii(b.m, i, i * 2);
        QStr doc = q_str_new(JSON_DOC, (int64_t)strlen(JSON_DOC));
        b.j = q_json_parse(doc);
        q_str_release(doc);
        pthread_mutex_lock(&xfer_mu);
        xfer_slot = b;
        xfer_ready = 1;
        xfer_consumed = 0;
        pthread_cond_broadcast(&xfer_cv);
        while (!xfer_consumed) pthread_cond_wait(&xfer_cv, &xfer_mu);
        pthread_mutex_unlock(&xfer_mu);
    }
    pthread_mutex_lock(&xfer_mu);
    xfer_stop = 1;
    pthread_cond_broadcast(&xfer_cv);
    pthread_mutex_unlock(&xfer_mu);
    pthread_join(tid, NULL);

    /* The producer keeps allocating/reusing its own pools after the consumer
       thread (and its TLS cache) is gone. */
    for (int i = 0; i < 200; i++) {
        QStr s = q_str_new(PATTERN, (int64_t)STR_LENS[i % 8]);
        EXPECT(s->len == STR_LENS[i % 8], "post-transfer string length");
        q_str_release(s);
        QMap *m = q_map_new(8, QK_PLAIN, QK_PLAIN);
        q_map_set_ii(m, i, i);
        q_map_release(m);
    }
    printf("ok   cross-thread ownership transfer (500 bundles + consumer exit)\n");
}

/* ---------- 3. TLS cleanup on every thread exit path ---------- */
static atomic_int exit_counter = 0;

static void fill_caches(void) {
    QStr strs[520];
    for (int k = 0; k < 8; k++) {
        int len = STR_LENS[k];
        for (int i = 0; i < 520; i++) strs[i] = q_str_new(PATTERN, len);
        for (int i = 0; i < 520; i++) q_str_release(strs[i]);
    }
    QJson *js[4200];
    for (int i = 0; i < 4200; i++) js[i] = q_json_nullv();
    for (int i = 0; i < 4200; i++) q_json_release(js[i]);
    QMap *ms[300];
    for (int i = 0; i < 300; i++) ms[i] = q_map_new(8, QK_PLAIN, QK_PLAIN);
    for (int i = 0; i < 300; i++) q_map_release(ms[i]);
}

static void *cleanup_worker(void *arg) {
    int mode = (int)(intptr_t)arg;
    fill_caches();
    atomic_fetch_add(&exit_counter, 1);
    if (mode & 1) pthread_exit(NULL);
    return NULL;
}

static QUnit spawn_cleanup0(void) { fill_caches(); return Q_UNIT; }
static QUnit spawn_cleanup1(void) { fill_caches(); return Q_UNIT; }
static QUnit spawn_cleanup2(void) { fill_caches(); return Q_UNIT; }
static QUnit spawn_cleanup3(void) { fill_caches(); return Q_UNIT; }

static void test_tls_cleanup(void) {
    enum { N = 16 };
    pthread_t tids[N];
    atomic_store(&exit_counter, 0);
    /* Joined threads using return and pthread_exit; if the TLS destructor did
       not free cached blocks, LSan reports them as leaks after thread exit. */
    for (int i = 0; i < N; i++) {
        if (pthread_create(&tids[i], NULL, cleanup_worker, (void *)(intptr_t)(i & 1)) != 0) {
            fprintf(stderr, "FAIL: cleanup pthread_create\n");
            failures++;
            return;
        }
    }
    for (int i = 0; i < N; i++) pthread_join(tids[i], NULL);

    /* Detached threads with full caches. */
    enum { D = 8 };
    for (int i = 0; i < D; i++) {
        pthread_t t;
        pthread_attr_t attr;
        pthread_attr_init(&attr);
        pthread_attr_setdetachstate(&attr, PTHREAD_CREATE_DETACHED);
        if (pthread_create(&t, NULL, cleanup_worker, (void *)0) != 0) {
            fprintf(stderr, "FAIL: detached pthread_create\n");
            failures++;
        }
        pthread_attr_destroy(&attr);
    }
    while (atomic_load(&exit_counter) < N + D) sched_yield();

    /* Threads created through the Quill runtime trampoline. */
    int64_t h[4];
    h[0] = q_thread_spawn(spawn_cleanup0);
    h[1] = q_thread_spawn(spawn_cleanup1);
    h[2] = q_thread_spawn(spawn_cleanup2);
    h[3] = q_thread_spawn(spawn_cleanup3);
    for (int i = 0; i < 4; i++) {
        EXPECT(h[i] > 0, "q_thread_spawn");
        q_thread_join(h[i]);
    }

    /* Main thread's cache is still usable after all workers exited. */
    QStr s = q_str_new(PATTERN, 100);
    EXPECT(s->len == 100 && memcmp(s->data, PATTERN, 100) == 0, "main pool after workers");
    q_str_release(s);
    printf("ok   TLS cleanup on return / pthread_exit / detached / q_thread_spawn\n");
}

/* ---------- 4. per-thread RNG seeds and main-thread sequence ---------- */
static int64_t rng_child_first[4];
static int64_t rng_child_sum[4];

static QUnit rng_job0(void) {
    for (int i = 0; i < 64; i++) {
        int64_t v = q_random_i64(0, 1000000);
        if (i == 0) rng_child_first[0] = v;
        rng_child_sum[0] += v;
    }
    return Q_UNIT;
}
static QUnit rng_job1(void) {
    for (int i = 0; i < 64; i++) {
        int64_t v = q_random_i64(0, 1000000);
        if (i == 0) rng_child_first[1] = v;
        rng_child_sum[1] += v;
    }
    return Q_UNIT;
}
static QUnit rng_job2(void) {
    for (int i = 0; i < 64; i++) {
        int64_t v = q_random_i64(0, 1000000);
        if (i == 0) rng_child_first[2] = v;
        rng_child_sum[2] += v;
    }
    return Q_UNIT;
}
static QUnit rng_job3(void) {
    for (int i = 0; i < 64; i++) {
        int64_t v = q_random_i64(0, 1000000);
        if (i == 0) rng_child_first[3] = v;
        rng_child_sum[3] += v;
    }
    return Q_UNIT;
}

static void test_rng(void) {
    /* Main-thread sequence must stay byte-for-byte compatible with the
       original fixed seed 0x853c49e6748fea9b (xorshift64). */
    static const int64_t main_expected[5] = {
        440590, 618985, 407621, 748131, 116094
    };
    for (int i = 0; i < 5; i++) {
        int64_t v = q_random_i64(0, 1000000);
        EXPECT(v == main_expected[i], "main-thread RNG sequence changed");
    }
    /* Range contract: [lo, hi), lo returned when hi <= lo. */
    EXPECT(q_random_i64(5, 5) == 5, "empty range returns lo");
    EXPECT(q_random_i64(7, 3) == 7, "inverted range returns lo");

    /* First child of the main thread gets the deterministic seed
       mix(base ^ 0x9e3779b97f4a7c15) and its stream is independent. */
    int64_t h[4];
    h[0] = q_thread_spawn(rng_job0);
    h[1] = q_thread_spawn(rng_job1);
    h[2] = q_thread_spawn(rng_job2);
    h[3] = q_thread_spawn(rng_job3);
    for (int i = 0; i < 4; i++) {
        EXPECT(h[i] > 0, "rng spawn");
        q_thread_join(h[i]);
    }
    EXPECT(rng_child_first[0] == 204304, "first child seed/sequence not reproducible");
    for (int i = 0; i < 4; i++) {
        for (int j = i + 1; j < 4; j++) {
            EXPECT(rng_child_sum[i] != rng_child_sum[j], "two child threads share RNG stream");
            EXPECT(rng_child_first[i] != rng_child_first[j], "two child threads same first value");
        }
    }
    /* Spawning children must not disturb the main thread's own stream
       (the two empty/inverted range calls above return lo without advancing). */
    EXPECT(q_random_i64(0, 1000000) == 843945, "main RNG stream disturbed by spawn");
    for (int i = 0; i < 1000; i++) {
        int64_t v = q_random_i64(-1000, 1000);
        EXPECT(v >= -1000 && v < 1000, "RNG out of [lo, hi)");
    }
    printf("ok   per-thread RNG seeds, deterministic main sequence and ranges\n");
}

/* ---------- 5. shared read-only JSON graph traversed concurrently ---------- */
static QJson *shared_s;
static QJson *shared_n[4];

static QUnit json_shared_job0(void) {
    QStr k = q_str_new("v", 1);
    for (int i = 0; i < 200; i++) {
        QJson *o = q_json_objv();
        q_json_obj_set(o, k, q_json_retain(shared_n[0]));
        q_json_release(o);
    }
    q_str_release(k);
    return Q_UNIT;
}
static QUnit json_shared_job1(void) {
    QStr k = q_str_new("v", 1);
    for (int i = 0; i < 200; i++) {
        QJson *o = q_json_objv();
        q_json_obj_set(o, k, q_json_retain(shared_n[1]));
        q_json_release(o);
    }
    q_str_release(k);
    return Q_UNIT;
}
static QUnit json_shared_job2(void) {
    QStr k = q_str_new("v", 1);
    for (int i = 0; i < 200; i++) {
        QJson *o = q_json_objv();
        q_json_obj_set(o, k, q_json_retain(shared_n[2]));
        q_json_release(o);
    }
    q_str_release(k);
    return Q_UNIT;
}
static QUnit json_shared_job3(void) {
    QStr k = q_str_new("v", 1);
    for (int i = 0; i < 200; i++) {
        QJson *o = q_json_objv();
        q_json_obj_set(o, k, q_json_retain(shared_n[3]));
        q_json_release(o);
    }
    q_str_release(k);
    return Q_UNIT;
}

static void test_json_shared_readonly(void) {
    shared_s = q_json_objv();
    QStr leaf = q_str_new("leaf", 4);
    q_json_obj_set(shared_s, leaf, q_json_intv(7));
    q_str_release(leaf);
    /* The nodes the workers retain are created (and S is retained) on the
       main thread before any worker starts, so only the read-only traversal
       of shared_s crosses threads. */
    QStr sk = q_str_new("s", 1);
    for (int i = 0; i < 4; i++) {
        shared_n[i] = q_json_objv();
        q_json_obj_set(shared_n[i], sk, q_json_retain(shared_s));
    }
    q_str_release(sk);

    int64_t h[4];
    h[0] = q_thread_spawn(json_shared_job0);
    h[1] = q_thread_spawn(json_shared_job1);
    h[2] = q_thread_spawn(json_shared_job2);
    h[3] = q_thread_spawn(json_shared_job3);
    for (int i = 0; i < 4; i++) {
        EXPECT(h[i] > 0, "json shared spawn");
        q_thread_join(h[i]);
    }
    QStr ks = q_str_new("leaf", 4);
    EXPECT(q_json_has(shared_s, ks), "shared JSON intact after traversal");
    q_str_release(ks);
    for (int i = 0; i < 4; i++) q_json_release(shared_n[i]);
    q_json_release(shared_s);
    printf("ok   shared read-only JSON graph (4 workers, local visited set)\n");
}

/* ---------- 5a. shared read-only QStr/QArr/QMap across workers ---------- */
static QStr sh_str;
static QArr *sh_arr;
static QMap *sh_map;
static QMap *sh_smap;
static atomic_int sh_failures;

static QUnit shared_leaf_job(void) {
    for (int i = 0; i < 1000; i++) {
        QStr s = q_str_retain(sh_str);
        if (s->len != 11 || memcmp(s->data, "shared-data", 11) != 0)
            atomic_fetch_add(&sh_failures, 1);
        q_str_release(s);

        QArr *a = q_arr_retain(sh_arr);
        if (a->len != 32) atomic_fetch_add(&sh_failures, 1);
        for (int64_t j = 0; j < a->len; j++) {
            int64_t v = *(int64_t *)q_arr_at_raw(a, j);
            if (v != j * 3 + 1) atomic_fetch_add(&sh_failures, 1);
        }
        q_arr_release(a);

        QMap *m = q_map_retain(sh_map);
        for (int64_t k = 0; k < 16; k++) {
            int64_t v = -1;
            if (!q_map_get_ii(m, k, &v) || v != k * 7 + 2)
                atomic_fetch_add(&sh_failures, 1);
        }
        if (q_map_len(m) != 16) atomic_fetch_add(&sh_failures, 1);
        q_map_release(m);

        QMap *sm = q_map_retain(sh_smap);
        char key[16];
        int kl = snprintf(key, sizeof key, "k%d", i & 7);
        QStr k = q_str_new(key, kl);
        int64_t sv = -1;
        if (!q_map_get_str(sm, k, &sv) || sv != (i & 7) * 5 + 3)
            atomic_fetch_add(&sh_failures, 1);
        q_str_release(k);
        q_map_release(sm);
    }
    return Q_UNIT;
}

static void test_shared_leaf_containers(void) {
    sh_str = q_str_new("shared-data", 11);
    sh_arr = q_arr_new(sizeof(int64_t), QK_PLAIN);
    for (int64_t j = 0; j < 32; j++) {
        int64_t v = j * 3 + 1;
        q_arr_push_raw(sh_arr, &v);
    }
    sh_map = q_map_new(8, QK_PLAIN, QK_PLAIN);
    for (int64_t k = 0; k < 16; k++) q_map_set_ii(sh_map, k, k * 7 + 2);
    sh_smap = q_map_new(8, QK_STR, QK_PLAIN);
    for (int64_t i = 0; i < 8; i++) {
        char key[8];
        int kl = snprintf(key, sizeof key, "k%lld", (long long)i);
        QStr k = q_str_new(key, kl);
        int64_t v = i * 5 + 3;
        q_map_set_str(sh_smap, k, &v);
        q_str_release(k);
    }
    int64_t h[4];
    for (int i = 0; i < 4; i++) h[i] = q_thread_spawn(shared_leaf_job);
    for (int i = 0; i < 4; i++) {
        EXPECT(h[i] > 0, "shared leaf spawn");
        q_thread_join(h[i]);
    }
    EXPECT(sh_failures == 0, "shared QStr/QArr/QMap reads returned wrong values");
    q_str_release(sh_str);
    q_arr_release(sh_arr);
    q_map_release(sh_map);
    q_map_release(sh_smap);
    printf("ok   shared read-only QStr/QArr/QMap (4 workers, atomic retain/release)\n");
}

/* ---------- 5b. retained JSON accessors on a shared graph ---------- */
static QJson *acc_root;
static atomic_int acc_failures;

static QUnit json_accessor_job(void) {
    QStr ka = q_str_new("a", 1);
    QStr ks = q_str_new("s", 1);
    for (int i = 0; i < 2000; i++) {
        QJson *a = q_json_get(acc_root, ka);
        if (!a) { acc_failures++; continue; }
        QJson *e0 = q_json_at(a, 0);
        QJson *e1 = q_json_at(a, 1);
        QJson *s = q_json_get(e0, ks);
        QStr sv = q_json_as_str(s);
        if (sv->len != 5 || memcmp(sv->data, "hello", 5) != 0) acc_failures++;
        if (q_json_as_int(e1) != 42) acc_failures++;
        q_str_release(sv);
        q_json_release(s);
        q_json_release(e1);
        q_json_release(e0);
        q_json_release(a);
    }
    q_str_release(ks);
    q_str_release(ka);
    return Q_UNIT;
}

static void test_json_shared_accessors(void) {
    acc_root = q_json_objv();
    QJson *arr = q_json_arrv();
    QJson *node = q_json_objv();
    QStr ks = q_str_new("s", 1);
    QStr kh = q_str_new("hello", 5);
    q_json_obj_set(node, ks, q_json_strv(kh));
    q_json_arr_push(arr, node);
    q_json_arr_push(arr, q_json_intv(42));
    QStr ka = q_str_new("a", 1);
    q_json_obj_set(acc_root, ka, arr);
    q_str_release(ka);
    q_str_release(ks);

    int64_t h[4];
    for (int i = 0; i < 4; i++) h[i] = q_thread_spawn(json_accessor_job);
    for (int i = 0; i < 4; i++) {
        EXPECT(h[i] > 0, "json accessor spawn");
        q_thread_join(h[i]);
    }
    EXPECT(acc_failures == 0, "shared JSON accessors returned wrong values");
    q_json_release(acc_root);
    printf("ok   shared JSON get/at/as_str retained across 4 workers\n");
}

/* ---------- 5c. atomic file replacement under concurrent readers ---------- */
static QStr atomic_path;
static atomic_int atomic_bad;
static atomic_int atomic_done;

static void *atomic_writer(void *arg) {
    char fill = (char)('A' + (intptr_t)arg);
    char *buf = (char *)malloc(4096);
    if (!buf) abort();
    memset(buf, fill, 4096);
    QStr data = q_str_new(buf, 4096);
    for (int i = 0; i < 300; i++) {
        if (!q_write_file_atomic(atomic_path, data)) atomic_fetch_add(&atomic_bad, 1);
    }
    q_str_release(data);
    free(buf);
    atomic_fetch_add(&atomic_done, 1);
    return NULL;
}

static void *atomic_reader(void *arg) {
    (void)arg;
    while (atomic_load(&atomic_done) < 4) {
        bool ok = false;
        QStr s = q_read_file(atomic_path, &ok);
        bool good = ok && s && s->len == 4096;
        if (good) {
            char c = s->data[0];
            if (c < 'A' || c > 'D') good = false;
            for (int i = 1; good && i < 4096; i++) {
                if (s->data[i] != c) good = false;
            }
        }
        if (!good) atomic_fetch_add(&atomic_bad, 1);
        q_str_release(s);
    }
    return NULL;
}

static void test_atomic_write_shared(void) {
    atomic_path = q_str_new("quill_atomic_harness.tmp", 24);
    char *buf = (char *)malloc(4096);
    if (!buf) abort();
    memset(buf, 'A', 4096);
    QStr init = q_str_new(buf, 4096);
    EXPECT(q_write_file_atomic(atomic_path, init), "initial atomic write failed");
    q_str_release(init);
    free(buf);
    atomic_store(&atomic_bad, 0);
    atomic_store(&atomic_done, 0);
    pthread_t w[4], rd[2];
    for (intptr_t i = 0; i < 4; i++) pthread_create(&w[i], NULL, atomic_writer, (void *)i);
    for (int i = 0; i < 2; i++) pthread_create(&rd[i], NULL, atomic_reader, NULL);
    for (int i = 0; i < 4; i++) pthread_join(w[i], NULL);
    for (int i = 0; i < 2; i++) pthread_join(rd[i], NULL);
    EXPECT(atomic_load(&atomic_bad) == 0, "atomic write exposed a partial or corrupt file");
    bool ok = false;
    QStr fin = q_read_file(atomic_path, &ok);
    EXPECT(ok && fin && fin->len == 4096, "final atomically written file is incomplete");
    q_str_release(fin);
    EXPECT(q_fs_remove(atomic_path), "could not remove atomic write test file");
    q_str_release(atomic_path);
    printf("ok   write_file_atomic: 1200 replacements with concurrent readers\n");
}

/* ---------- 6. stale visited marks across threads (regression) ---------- */
static QJson *cyc_w, *cyc_j;
static QUnit cyc_worker(void) {
    QStr back = q_str_new("back", 4);
    q_json_obj_set(cyc_j, back, q_json_retain(cyc_w));
    q_str_release(back);
    return Q_UNIT;
}

static void test_cycle_across_thread(void) {
#if defined(__SANITIZE_THREAD__)
    /* fork() with TSan is unreliable and not needed for this regression. */
    printf("skip cycle-across-thread under TSan\n");
#else
    fflush(NULL);
    pid_t pid = fork();
    if (pid < 0) {
        fprintf(stderr, "FAIL: fork for cycle regression\n");
        failures++;
        return;
    }
    if (pid == 0) {
        cyc_w = q_json_objv();
        QJson *r = q_json_objv();
        cyc_j = q_json_objv();
        QStr kj = q_str_new("j", 1), kr = q_str_new("r", 1);
        q_json_obj_set(cyc_w, kr, r); /* W -> R (empty) */
        q_json_obj_set(r, kj, cyc_j); /* R -> J */
        int64_t h = q_thread_spawn(cyc_worker); /* would create W -> R -> J -> W */
        q_thread_join(h);
        _exit(0); /* reaching here means the cycle was NOT detected */
    }
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) {
        fprintf(stderr, "FAIL: waitpid for cycle regression\n");
        failures++;
        return;
    }
    EXPECT(WIFSIGNALED(status) && WTERMSIG(status) == SIGABRT,
           "indirect cycle across a new thread was not rejected");
    printf("ok   indirect cycle across threads rejected (no stale visited mark)\n");
#endif
}

/* ---------- 7. thread handles: double join, invalid handles, reuse ---------- */
static QUnit noop_job(void) { return Q_UNIT; }
static QUnit slow_job(void) {
    q_sleep_ms(300);
    return Q_UNIT;
}

static atomic_llong self_join_handle;
static atomic_int self_join_go;
static atomic_int self_join_returned;
static atomic_int self_join_done;

static QUnit self_join_job(void) {
    while (!atomic_load(&self_join_go)) sched_yield();
    q_thread_join(atomic_load(&self_join_handle));
    atomic_store(&self_join_returned, 1);
    q_sleep_ms(150);
    atomic_store(&self_join_done, 1);
    return Q_UNIT;
}

static void test_thread_handles(void) {
    int64_t h = q_thread_spawn(noop_job);
    EXPECT(h > 0, "handle spawn");
    q_thread_join(h);
    q_thread_join(h); /* must be a no-op */
    q_thread_join(1);
    q_thread_join(INT64_MAX);
    q_thread_join(-5);
    q_thread_join(0);

    /* A stale handle must not join a later thread that reuses its slot. */
    int64_t slow = q_thread_spawn(slow_job);
    EXPECT(slow > 0, "slow spawn");
    int64_t t0 = q_clock_ms();
    q_thread_join(h);
    int64_t dt = q_clock_ms() - t0;
    EXPECT(dt < 200, "stale handle blocked on an unrelated thread");
    q_thread_join(slow);
    q_thread_join(slow);

    /* A thread joining itself must return without consuming its slot, so a
       later join from the owner still waits for actual completion. */
    atomic_store(&self_join_handle, 0);
    atomic_store(&self_join_go, 0);
    atomic_store(&self_join_returned, 0);
    atomic_store(&self_join_done, 0);
    int64_t sh = q_thread_spawn(self_join_job);
    EXPECT(sh > 0, "self-join spawn");
    atomic_store(&self_join_handle, sh);
    atomic_store(&self_join_go, 1);
    int64_t deadline = q_clock_ms() + 2000;
    while (!atomic_load(&self_join_returned) && q_clock_ms() < deadline) sched_yield();
    EXPECT(atomic_load(&self_join_returned) == 1, "self-join did not return (deadlock)");
    q_thread_join(sh);
    EXPECT(atomic_load(&self_join_done) == 1, "join after self-join returned before the thread finished");
    printf("ok   thread handles: double join, invalid and stale handles are no-ops\n");
}

#if !defined(_WIN32)
static void test_connect_timeout_high_fd(void) {
    /* select()/fd_set overflows the stack for fd >= FD_SETSIZE (1024); the
       runtime must use a wait primitive without that limit. */
    int opened[1100];
    int n = 0;
    int fd = -1;
    while (n < 1100) {
        fd = dup(STDOUT_FILENO);
        if (fd < 0) break;
        opened[n++] = fd;
        if (fd >= 1030) break;
    }
    if (fd < 1030) {
        for (int i = 0; i < n; i++) close(opened[i]);
        printf("skip connect-timeout high-fd test (RLIMIT_NOFILE too low)\n");
        return;
    }
    QStr host = q_str_new("192.0.2.1", 9);
    int64_t t0 = q_clock_ms();
    int64_t c = q_tcp_connect_timeout(host, 81, 100);
    int64_t dt = q_clock_ms() - t0;
    q_str_release(host);
    EXPECT(c == -1, "unexpected connection to TEST-NET");
    EXPECT(dt >= 50 && dt < 1500, "connect timeout did not respect its bound");
    for (int i = 0; i < n; i++) close(opened[i]);
    printf("ok   tcp_connect_timeout with fd >= 1024 (fd=%d, %lld ms)\n", fd, (long long)dt);
}

static int count_open_fds(void) {
    DIR *d = opendir("/proc/self/fd");
    if (!d) return -1;
    int n = 0;
    while (readdir(d)) n++;
    closedir(d);
    return n;
}

static int64_t listener_port(int64_t fd) {
    struct sockaddr_in sa;
    socklen_t len = (socklen_t)sizeof sa;
    memset(&sa, 0, sizeof sa);
    if (getsockname((int)fd, (struct sockaddr *)&sa, &len) != 0) return -1;
    return (int64_t)ntohs(sa.sin_port);
}

static void test_listen_port_validation(void) {
    EXPECT(q_tcp_listen(-1) == -1, "tcp_listen accepted negative port");
    EXPECT(q_tcp_listen(65536) == -1, "tcp_listen accepted port > 65535");
    EXPECT(q_tcp_listen_shared(65536) == -1, "tcp_listen_shared accepted port > 65535");
    QStr host = q_str_new("127.0.0.1", 9);
    EXPECT(q_tcp_connect_timeout(host, -1, 100) == -1, "tcp_connect accepted negative port");
    EXPECT(q_tcp_connect_timeout(host, 65536, 100) == -1, "tcp_connect accepted port > 65535");
    q_str_release(host);
    /* Port 0 asks for a fresh ephemeral port per call: two shared listeners
       must not receive the same port from the cache. */
    int64_t a = q_tcp_listen_shared(0);
    int64_t b = q_tcp_listen_shared(0);
    EXPECT(a >= 0 && b >= 0, "tcp_listen_shared(0) failed");
    if (a >= 0 && b >= 0) {
        int64_t pa = listener_port(a);
        int64_t pb = listener_port(b);
        EXPECT(pa > 0 && pb > 0, "listener port 0 was not assigned");
        EXPECT(pa != pb, "tcp_listen_shared(0) cached and reused an ephemeral port");
    }
    if (a >= 0) q_net_close(a);
    if (b >= 0) q_net_close(b);
    printf("ok   net: out-of-range ports rejected and port 0 never cached\n");
}

static void test_listen_cache_fd_leak(void) {
    int before = count_open_fds();
    if (before < 0) {
        printf("skip listen cache fd test (/proc/self/fd unavailable)\n");
        return;
    }
    int64_t fds[20];
    int opened = 0;
    for (int i = 0; i < 20; i++) {
        fds[i] = q_tcp_listen_shared(47100 + i);
        if (fds[i] >= 0) opened++;
    }
    int after_open = count_open_fds();
    for (int i = 0; i < 20; i++) {
        if (fds[i] >= 0) q_net_close(fds[i]);
    }
    int after_close = count_open_fds();
    EXPECT(opened > 16, "expected more listeners than the cache capacity");
    /* Only the cached originals (max 16) may stay open, plus one fd per dup
       before closing. Uncached listeners must be closed by the runtime. */
    EXPECT(after_open - before == opened + (opened < 16 ? opened : 16),
           "unexpected fd count after listen_shared calls");
    EXPECT(after_close - before == (opened < 16 ? opened : 16),
           "q_tcp_listen_shared leaked an uncached listener fd");
    printf("ok   tcp_listen_shared: uncached listeners do not leak fds\n");
}
#endif

static void test_deep_json_release(void) {
    /* A deep, programmatically built tree must release iteratively (no C
       stack recursion) and must not leave leaks under ASan/LSan. */
    QJson *root = q_json_arrv();
    QJson *cur = root;
    for (int i = 0; i < 20000; i++) {
        QJson *child = q_json_arrv();
        q_json_arr_push(cur, child);
        cur = child;
    }
    q_json_release(root);
    printf("ok   json: deep tree released iteratively\n");
}

static void test_wide_json_release(void) {
    /* More than the 128-entry inline work stack: growing it must not free
       the reallocated block twice (ASan/UBSan catch it). */
    QJson *arr = q_json_arrv();
    for (int i = 0; i < 1000; i++) {
        QJson *child = q_json_arrv();
        q_json_arr_push(child, q_json_intv(i));
        q_json_arr_push(arr, child);
    }
    q_json_release(arr);
    QJson *obj = q_json_objv();
    for (int i = 0; i < 1000; i++) {
        char key[32];
        int kn = snprintf(key, sizeof key, "k%d", i);
        if (kn < 0) kn = 0;
        QStr k = q_str_new(key, (int64_t)kn);
        q_json_obj_set(obj, k, q_json_intv(i));
        q_str_release(k);
    }
    q_json_release(obj);
    printf("ok   json: wide tree release grows work stack safely\n");
}

/* ---------- regressions for the independent audit ---------- */
static atomic_int cj_go, cj_done, cj_early;
static int64_t cj_handle;
static QUnit cj_worker(void) {
    while (!atomic_load(&cj_go)) sched_yield();
    q_sleep_ms(300);
    atomic_store(&cj_done, 1);
    return Q_UNIT;
}
static void *cj_joiner(void *arg) {
    (void)arg;
    q_thread_join(cj_handle);
    if (!atomic_load(&cj_done)) atomic_store(&cj_early, 1);
    return NULL;
}

static void test_concurrent_join(void) {
    /* Two joiners on the same handle: the one that does not call
       pthread_join must still wait for real completion, not return early. */
    atomic_store(&cj_go, 0);
    atomic_store(&cj_done, 0);
    atomic_store(&cj_early, 0);
    cj_handle = q_thread_spawn(cj_worker);
    EXPECT(cj_handle > 0, "concurrent join spawn");
    pthread_t jt;
    EXPECT(pthread_create(&jt, NULL, cj_joiner, NULL) == 0, "concurrent join pthread");
    q_sleep_ms(50); /* let the first joiner block on the worker */
    atomic_store(&cj_go, 1);
    q_thread_join(cj_handle);
    EXPECT(atomic_load(&cj_done) == 1, "second join returned before worker finished");
    pthread_join(jt, NULL);
    EXPECT(atomic_load(&cj_early) == 0, "concurrent joiner returned before worker finished");
    printf("ok   thread join: concurrent joiners wait for completion\n");
}

static void test_json_float_roundtrip(void) {
    double vals[] = { 1.2345678901234567, 0.1, 9007199254740993.0, 1e-300,
                      1.7976931348623157e308, 3.141592653589793 };
    for (size_t i = 0; i < sizeof vals / sizeof vals[0]; i++) {
        QJson *j = q_json_floatv(vals[i]);
        QStr s = q_json_stringify(j, false);
        QJson *parsed = q_json_try_parse(s, NULL);
        EXPECT(parsed != NULL, "float roundtrip parse failed");
        if (parsed) {
            EXPECT(q_json_as_float(parsed) == vals[i], "float roundtrip changed value");
            q_json_release(parsed);
        }
        q_str_release(s);
        q_json_release(j);
    }
    printf("ok   json: float stringify/parse roundtrip is exact\n");
}

static void test_json_surrogate_contract(void) {
    /* Both is_valid and try_parse enforce strict Unicode scalar values:
       lone/malformed surrogates are rejected; a valid pair is accepted. */
    const char *bad[] = { "\"\\uD800\"", "\"\\uDC00\"", "\"\\uD800\\uD800\"",
                          "\"\\uD800x\"", "[\"\\uD800\"]", "{\"a\":\"\\uDC00\"}" };
    for (size_t i = 0; i < sizeof bad / sizeof bad[0]; i++) {
        QStr s = q_str_new(bad[i], (int64_t)strlen(bad[i]));
        EXPECT(!q_json_is_valid(s), "lone surrogate should be invalid");
        QStr err = NULL;
        QJson *j = q_json_try_parse(s, &err);
        EXPECT(j == NULL, "try_parse accepted a lone surrogate");
        EXPECT(err != NULL && strstr(err->data, "surrogate") != NULL,
               "try_parse error should mention the lone surrogate");
        if (j) q_json_release(j);
        if (err) q_str_release(err);
        q_str_release(s);
    }
    QStr pair = q_str_new("\"\\uD83D\\uDE00\"", 14);
    EXPECT(q_json_is_valid(pair), "valid surrogate pair should be valid");
    QStr err = NULL;
    QJson *pj = q_json_try_parse(pair, &err);
    EXPECT(pj != NULL, "valid surrogate pair should parse");
    if (pj) q_json_release(pj);
    if (err) q_str_release(err);
    q_str_release(pair);
    QStr ok = q_str_new("\"ok\"", 4);
    EXPECT(q_json_is_valid(ok), "plain string should be valid");
    err = NULL;
    QJson *j = q_json_try_parse(ok, &err);
    EXPECT(j != NULL, "plain string should parse");
    if (j) q_json_release(j);
    if (err) q_str_release(err);
    q_str_release(ok);
    printf("ok   json: is_valid and try_parse enforce strict surrogate policy\n");
}

#if !defined(_WIN32)
static void test_atomic_write_metadata(void) {
    char path[128];
    snprintf(path, sizeof path, "/tmp/quill_rt_perm_%ld", (long)getpid());
    unlink(path);
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    EXPECT(fd >= 0, "create atomic-write fixture");
    if (fd >= 0) { close(fd); }
    chmod(path, 0600);
    QStr p = q_str_new(path, (int64_t)strlen(path));
    QStr d = q_str_new("replacement-content", 19);
    EXPECT(q_write_file_atomic(p, d), "q_write_file_atomic failed");
    struct stat st;
    EXPECT(stat(path, &st) == 0, "stat after atomic write");
    EXPECT((st.st_mode & 0777) == 0600, "atomic write widened destination mode");
    q_str_release(p);
    q_str_release(d);
    unlink(path);
    printf("ok   fs: atomic write preserves destination permissions\n");
}

static void test_socket_cloexec(void) {
    int64_t lfd = q_tcp_listen(0);
    EXPECT(lfd >= 0, "tcp_listen for cloexec test");
    if (lfd < 0) return;
    EXPECT((fcntl((int)lfd, F_GETFD) & FD_CLOEXEC) != 0, "listener missing FD_CLOEXEC");
    int64_t sfd = q_tcp_listen_shared(0);
    EXPECT(sfd >= 0, "tcp_listen_shared for cloexec test");
    if (sfd >= 0) {
        EXPECT((fcntl((int)sfd, F_GETFD) & FD_CLOEXEC) != 0, "shared listener missing FD_CLOEXEC");
        q_net_close(sfd);
    }
    q_net_close(lfd);
    printf("ok   net: sockets are created close-on-exec\n");
}

static void test_atomic_write_special_mode(void) {
    char path[128];
    snprintf(path, sizeof path, "/tmp/quill_rt_special_%ld", (long)getpid());
    unlink(path);
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    EXPECT(fd >= 0, "create setuid-mode fixture");
    if (fd >= 0) { close(fd); }
    (void)chmod(path, 04755);
    struct stat before;
    EXPECT(stat(path, &before) == 0 && (before.st_mode & 07777) == 04755,
           "setuid-mode fixture not applied");
    QStr p = q_str_new(path, (int64_t)strlen(path));
    QStr d = q_str_new("new-content", 11);
    EXPECT(q_write_file_atomic(p, d), "atomic overwrite with setuid mode failed");
    struct stat after;
    EXPECT(stat(path, &after) == 0, "stat after setuid overwrite");
    EXPECT((after.st_mode & 07777) == 04755, "atomic write lost setuid/setgid bits");
    q_str_release(p);
    q_str_release(d);
    unlink(path);
    printf("ok   fs: atomic write preserves setuid/setgid mode bits\n");
}

static int hook_drop_calls = 0;
static void hook_drop(void *p) {
    (void)p;
    hook_drop_calls++;
}

static void test_hooks_must_be_paired(void) {
#if defined(__SANITIZE_THREAD__)
    printf("skip hooks-pair under TSan\n");
#else
    fflush(NULL);
    pid_t pid = fork();
    if (pid < 0) {
        fprintf(stderr, "FAIL: fork for hooks regression\n");
        failures++;
        return;
    }
    if (pid == 0) {
        QArr *a = q_arr_new(sizeof(int64_t), QK_PLAIN);
        q_arr_set_hooks(a, hook_drop, NULL); /* drop without retain: abort */
        _exit(0);
    }
    int status = 0;
    if (waitpid(pid, &status, 0) < 0) {
        fprintf(stderr, "FAIL: waitpid for hooks regression\n");
        failures++;
        return;
    }
    EXPECT(WIFSIGNALED(status) && WTERMSIG(status) == SIGABRT,
           "asymmetric element hooks were not rejected");
    printf("ok   array hooks: drop/retain must be a pair\n");
#endif
}

static void test_fs_is_symlink(void) {
    char target[160], linkp[160], missing[160];
    snprintf(target, sizeof target, "/tmp/quill_rt_sym_target_%ld", (long)getpid());
    snprintf(linkp, sizeof linkp, "/tmp/quill_rt_sym_link_%ld", (long)getpid());
    snprintf(missing, sizeof missing, "/tmp/quill_rt_sym_missing_%ld", (long)getpid());
    unlink(target);
    unlink(linkp);
    unlink(missing);
    int fd = open(target, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    if (fd >= 0) { close(fd); }
    EXPECT(symlink(target, linkp) == 0, "create symlink fixture");
    QStr t = q_str_new(target, (int64_t)strlen(target));
    QStr l = q_str_new(linkp, (int64_t)strlen(linkp));
    QStr m = q_str_new(missing, (int64_t)strlen(missing));
    EXPECT(!q_fs_is_symlink(t), "regular file reported as symlink");
    EXPECT(q_fs_is_symlink(l), "symlink not detected");
    EXPECT(!q_fs_is_symlink(m), "missing path reported as symlink");
    q_str_release(t);
    q_str_release(l);
    q_str_release(m);
    unlink(linkp);
    unlink(target);
    printf("ok   fs: is_symlink detects links and rejects regular/missing paths\n");
}
#endif

int main(void) {
    init_pattern();
    test_rng();
    test_deep_json_release();
    test_wide_json_release();
#if !defined(_WIN32)
    test_atomic_write_metadata();
    test_atomic_write_special_mode();
    test_hooks_must_be_paired();
    test_fs_is_symlink();
    test_socket_cloexec();
#endif
    test_thread_handles();
#if !defined(_WIN32)
    test_listen_cache_fd_leak();
    test_listen_port_validation();
    test_connect_timeout_high_fd();
#endif
    test_json_shared_readonly();
    test_json_shared_accessors();
    test_shared_leaf_containers();
    test_atomic_write_shared();
    test_concurrent_join();
    test_json_float_roundtrip();
    test_json_surrogate_contract();
    test_cycle_across_thread();
    test_parallel_stress();
    test_cross_thread_transfer();
    test_tls_cleanup();
    if (failures != 0) {
        fprintf(stderr, "concurrency harness: %d failure(s)\n", failures);
        return 1;
    }
    printf("concurrency harness: OK\n");
    return 0;
}

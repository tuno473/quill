/* Thread-local runtime pool cleanup: every worker allocates enough strings,
   arrays, maps and JSON nodes to fill its TLS caches, then exits via a normal
   return or pthread_exit (and through q_thread_spawn). LSan must report no
   leaks after the joined threads have exited; TSan can run the same harness. */
#define _POSIX_C_SOURCE 200809L
#include "quill_rt.h"
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sched.h>

static int failures = 0;

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL line %d: %s\n", __LINE__, (msg)); \
        failures++; \
    } \
} while (0)

static const int STR_LENS[8] = { 18, 34, 66, 98, 162, 226, 354, 482 };
static char PATTERN[640];

static void fill_caches(unsigned seed) {
    QStr strs[520];
    for (int k = 0; k < 8; k++) {
        int len = STR_LENS[k];
        for (int i = 0; i < 520; i++) {
            strs[i] = q_str_new(PATTERN + ((seed + (unsigned)i) % 32u), len);
        }
        for (int i = 0; i < 520; i++) q_str_release(strs[i]);
    }

    QStr acc = q_str_new("pool", 4);
    for (int i = 0; i < 600; i++) {
        QStr s = q_int_to_str((int64_t)seed * 1000 + i);
        acc = q_str_append_move(acc, s);
        q_str_release(s);
    }
    q_str_release(acc);

    QJson *js[4200];
    for (int i = 0; i < 4200; i++) js[i] = q_json_nullv();
    for (int i = 0; i < 4200; i++) q_json_release(js[i]);

    QJson *objs[300];
    QStr key = q_str_new("k", 1);
    for (int i = 0; i < 300; i++) {
        objs[i] = q_json_objv();
        q_json_obj_set(objs[i], key, q_json_intv(i));
    }
    for (int i = 0; i < 300; i++) q_json_release(objs[i]);
    q_str_release(key);

    QMap *ms[300];
    for (int i = 0; i < 300; i++) {
        ms[i] = q_map_new(8, QK_PLAIN, QK_PLAIN);
        q_map_set_ii(ms[i], i, i * 3);
    }
    for (int i = 0; i < 300; i++) q_map_release(ms[i]);

    QArr *as[300];
    for (int i = 0; i < 300; i++) {
        as[i] = q_arr_new((int64_t)sizeof(int64_t), QK_PLAIN);
        for (int j = 0; j < 8; j++) q_arr_push_raw(as[i], &(int64_t){ j });
    }
    for (int i = 0; i < 300; i++) q_arr_release(as[i]);
}

static void *worker(void *arg) {
    unsigned seed = (unsigned)(uintptr_t)arg;
    fill_caches(seed);
    if ((seed & 1u) != 0) pthread_exit(NULL);
    return NULL;
}

static QUnit spawn0(void) { fill_caches(100); return Q_UNIT; }
static QUnit spawn1(void) { fill_caches(101); return Q_UNIT; }
static QUnit spawn2(void) { fill_caches(102); return Q_UNIT; }
static QUnit spawn3(void) { fill_caches(103); return Q_UNIT; }

int main(void) {
    for (int i = 0; i < 640; i++) PATTERN[i] = (char)('a' + (i % 26));

    enum { RAW = 8 };
    pthread_t tids[RAW];
    int made = 0;
    for (int i = 0; i < RAW; i++) {
        if (pthread_create(&tids[i], NULL, worker, (void *)(uintptr_t)i) != 0) {
            fprintf(stderr, "FAIL: pthread_create %d\n", i);
            failures++;
            break;
        }
        made++;
    }
    for (int i = 0; i < made; i++) pthread_join(tids[i], NULL);

    int64_t h[4];
    h[0] = q_thread_spawn(spawn0);
    h[1] = q_thread_spawn(spawn1);
    h[2] = q_thread_spawn(spawn2);
    h[3] = q_thread_spawn(spawn3);
    for (int i = 0; i < 4; i++) {
        CHECK(h[i] > 0, "q_thread_spawn");
        q_thread_join(h[i]);
    }

    /* Main-thread pools remain usable after all worker destructors ran. */
    fill_caches(7);
    QStr s = q_str_new(PATTERN, 200);
    CHECK(s->len == 200 && memcmp(s->data, PATTERN, 200) == 0, "main thread pool after cleanup");
    q_str_release(s);

    if (failures != 0) {
        fprintf(stderr, "%d TLS pool cleanup failure(s)\n", failures);
        return 1;
    }
    printf("ok   TLS pool cleanup across pthreads and q_thread_spawn\n");
    return 0;
}

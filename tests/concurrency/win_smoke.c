#include "quill_rt.h"
#include <stdio.h>
static int failures = 0;
#define CHECK(x) do { if (!(x)) { printf("FAIL %s:%d %s\n", __FILE__, __LINE__, #x); failures++; } } while (0)

static QJson *shared_s;
static QJson *out[2];
static int64_t rng_first[2];
static int64_t rng_sum[4];

static QJson *shared_get_x(void) {
    QStr k = q_str_new("x", 1);
    QJson *v = q_json_get(shared_s, k);
    q_str_release(k);
    return v;
}
static QUnit job0(void) {
    int i;
    QJson *o = q_json_objv();
    QJson *g = shared_get_x();
    CHECK(g != NULL);
    q_json_obj_set(o, q_str_new("v", 1), g); /* consumes g */
    out[0] = o;
    for (i = 0; i < 64; i++) {
        int64_t r = q_random_i64(0, 1000000);
        if (i == 0) rng_first[0] = r;
        rng_sum[0] += r;
    }
    QStr s = q_str_new("abc", 3);
    q_str_release(s);
    return Q_UNIT;
}
static QUnit job1(void) {
    int i;
    QJson *o = q_json_objv();
    QJson *g = shared_get_x();
    CHECK(g != NULL);
    q_json_obj_set(o, q_str_new("v", 1), g);
    out[1] = o;
    for (i = 0; i < 64; i++) {
        int64_t r = q_random_i64(0, 1000000);
        if (i == 0) rng_first[1] = r;
        rng_sum[1] += r;
    }
    return Q_UNIT;
}
static QUnit job2(void) {
    int i;
    for (i = 0; i < 64; i++) rng_sum[2] += q_random_i64(0, 1000000);
    return Q_UNIT;
}
static QUnit job3(void) {
    int i;
    for (i = 0; i < 64; i++) rng_sum[3] += q_random_i64(0, 1000000);
    return Q_UNIT;
}

int main(void) {
    shared_s = q_json_objv();
    q_json_obj_set(shared_s, q_str_new("x", 1), q_json_intv(42));
    int64_t h0 = q_thread_spawn(job0);
    int64_t h1 = q_thread_spawn(job1);
    int64_t h2 = q_thread_spawn(job2);
    int64_t h3 = q_thread_spawn(job3);
    CHECK(h0 > 0 && h1 > 0 && h2 > 0 && h3 > 0);
    q_thread_join(h0);
    q_thread_join(h1);
    q_thread_join(h2);
    q_thread_join(h3);
    q_thread_join(h0); /* double join */
    q_thread_join(h1);
    q_thread_join(1);
    q_thread_join(INT64_MAX);
    q_thread_join(-5);
    q_thread_join(0);
    CHECK(rng_first[0] != rng_first[1]);
    CHECK(rng_sum[0] != rng_sum[1]);
    CHECK(rng_sum[0] != rng_sum[2]);
    CHECK(rng_sum[1] != rng_sum[2]);
    CHECK(rng_sum[2] != rng_sum[3]);
    CHECK(out[0] != NULL && out[1] != NULL);
    QJson *xv = shared_get_x();
    CHECK(xv != NULL && q_json_as_int(xv) == 42);
    q_json_release(xv);
    q_json_release(out[0]);
    q_json_release(out[1]);
    q_json_release(shared_s);
    for (int i = 0; i < 4; i++) {
        int64_t h = q_thread_spawn(job2);
        CHECK(h > 0);
        q_thread_join(h);
        q_thread_join(h);
    }
    printf("win_smoke: failures=%d\n", failures);
    return failures ? 1 : 0;
}

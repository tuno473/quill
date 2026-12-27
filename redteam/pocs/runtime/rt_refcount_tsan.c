#include "quill_rt.h"
#include <pthread.h>
#include <stdio.h>

typedef struct {
    QStr s;
    QArr *a;
    QMap *m;
    QJson *j;
    int iters;
} Shared;

static void *worker(void *vp) {
    Shared *x = (Shared *)vp;
    for (int i = 0; i < x->iters; i++) {
        q_str_retain(x->s);
        q_str_release(x->s);
        q_arr_retain(x->a);
        q_arr_release(x->a);
        q_map_retain(x->m);
        q_map_release(x->m);
        q_json_retain(x->j);
        q_json_release(x->j);
    }
    /* Exercise this thread's TLS object pools and their destructor cleanup. */
    for (int i = 0; i < 2000; i++) {
        QStr s = q_str_new("pooled", 6);
        q_str_release(s);
        QJson *j = q_json_arrv();
        q_json_release(j);
        QMap *m = q_map_new(sizeof(int64_t), QK_PLAIN, QK_PLAIN);
        q_map_set_ii(m, i, i);
        q_map_release(m);
    }
    return NULL;
}

int main(void) {
    enum { N = 8, ITERS = 20000 };
    QStr s = q_str_new("shared", 6);
    QArr *a = q_arr_new(sizeof(int64_t), QK_PLAIN);
    int64_t one = 1;
    q_arr_push_raw(a, &one);
    QMap *m = q_map_new(sizeof(int64_t), QK_PLAIN, QK_PLAIN);
    q_map_set_ii(m, 1, 2);
    QJson *j = q_json_arrv();
    QJson *iv = q_json_intv(7);
    q_json_arr_push(j, iv);
    Shared x = { s, a, m, j, ITERS };
    pthread_t th[N];
    for (int i = 0; i < N; i++) pthread_create(&th[i], NULL, worker, &x);
    for (int i = 0; i < N; i++) pthread_join(th[i], NULL);
    q_str_release(s);
    q_arr_release(a);
    q_map_release(m);
    q_json_release(j);
    puts("refcount stress complete");
    return 0;
}

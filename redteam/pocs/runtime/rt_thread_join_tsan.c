#include "quill_rt.h"
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>

static atomic_int gate;
static atomic_int done;

static QUnit worker(void) {
    while (!atomic_load(&gate)) q_sleep_ms(1);
    atomic_store(&done, 1);
    return Q_UNIT;
}

typedef struct {
    int64_t handle;
    pthread_barrier_t *bar;
    atomic_int *bad;
} JoinArg;

static void *joiner(void *vp) {
    JoinArg *a = (JoinArg *)vp;
    pthread_barrier_wait(a->bar);
    q_thread_join(a->handle);
    if (!atomic_load(&done)) atomic_fetch_add(a->bad, 1);
    return NULL;
}

int main(void) {
    enum { N = 4, ROUNDS = 50 };
    atomic_int bad = 0;
    for (int r = 0; r < ROUNDS; r++) {
        atomic_store(&gate, 0);
        atomic_store(&done, 0);
        int64_t h = q_thread_spawn(worker);
        if (h <= 0) { fprintf(stderr, "spawn failed\n"); return 2; }
        pthread_barrier_t bar;
        pthread_barrier_init(&bar, NULL, N + 1);
        pthread_t th[N];
        JoinArg args[N];
        for (int i = 0; i < N; i++) {
            args[i].handle = h;
            args[i].bar = &bar;
            args[i].bad = &bad;
            pthread_create(&th[i], NULL, joiner, &args[i]);
        }
        pthread_barrier_wait(&bar);
        q_sleep_ms(10); /* let joiners enter q_thread_join and park */
        atomic_store(&gate, 1);
        for (int i = 0; i < N; i++) pthread_join(th[i], NULL);
        pthread_barrier_destroy(&bar);
        q_thread_join(h); /* stale/repeated join must be a no-op */
    }
    printf("rounds=%d premature=%d\n", ROUNDS, atomic_load(&bad));
    return atomic_load(&bad) != 0;
}

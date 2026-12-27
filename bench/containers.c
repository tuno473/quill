/* Equivalent to containers.quill: dynamic array, open-addressing map, string buffer. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>

typedef struct { int64_t *data; int64_t len, cap; } Vec;
typedef struct { int64_t key, val, state; } Slot;
typedef struct { Slot *slots; int64_t cap, len; } Map;

static void vec_push(Vec *v, int64_t x) {
    if (v->len == v->cap) { v->cap = v->cap ? v->cap * 2 : 8; v->data = realloc(v->data, (size_t)v->cap * sizeof(int64_t)); }
    v->data[v->len++] = x;
}
static int64_t vec_pop(Vec *v) { return v->data[--v->len]; }
static void map_set(Map *m, int64_t k, int64_t v) {
    if ((m->len + 1) * 10 >= m->cap * 7) {
        int64_t nc = m->cap ? m->cap * 2 : 16;
        Slot *ns = calloc((size_t)nc, sizeof(Slot));
        for (int64_t i = 0; i < m->cap; i++) if (m->slots[i].state) {
            int64_t j = (int64_t)((uint64_t)m->slots[i].key & (uint64_t)(nc - 1));
            while (ns[j].state) j = (j + 1) & (nc - 1);
            ns[j] = m->slots[i];
        }
        free(m->slots); m->slots = ns; m->cap = nc;
    }
    int64_t j = (int64_t)((uint64_t)k & (uint64_t)(m->cap - 1));
    while (m->slots[j].state && m->slots[j].key != k) j = (j + 1) & (m->cap - 1);
    if (!m->slots[j].state) { m->slots[j].state = 1; m->slots[j].key = k; m->len++; }
    m->slots[j].val = v;
}
static int map_has(Map *m, int64_t k) {
    int64_t j = (int64_t)((uint64_t)k & (uint64_t)(m->cap - 1));
    while (m->slots[j].state) { if (m->slots[j].key == k) return 1; j = (j + 1) & (m->cap - 1); }
    return 0;
}
static int64_t map_get(Map *m, int64_t k) {
    int64_t j = (int64_t)((uint64_t)k & (uint64_t)(m->cap - 1));
    while (m->slots[j].state) { if (m->slots[j].key == k) return m->slots[j].val; j = (j + 1) & (m->cap - 1); }
    return 0;
}

typedef struct { int64_t x, y; } P;
enum { EA, EB, EC };

int main(void) {
    Vec arr = {0};
    Map m = {0};
    char s[65]; s[0] = 0;
    int64_t slen = 0, acc = 0;
    P p = {1, 2};
    for (int64_t i = 0; i < 2000000; i++) {
        vec_push(&arr, i);
        if (arr.len > 16) acc += vec_pop(&arr);
        map_set(&m, i % 1000, i);
        if (map_has(&m, i % 1000)) acc += map_get(&m, i % 1000);
        if (i % 10 == 0) {
            s[slen++] = 'x';
            if (slen > 64) slen = 0; /* same reset as the Quill/Rust versions */
            s[slen] = 0;
        }
        p.x += 1;
        int kind = EA, ev = (int)i;
        int64_t t = kind == EA ? ev % 3 : (kind == EB ? slen : 0);
        acc += t;
    }
    printf("%lld %lld %lld %lld %lld\n", (long long)acc, (long long)slen, (long long)arr.len, (long long)m.len, (long long)p.x);
    free(arr.data); free(m.slots);
    return 0;
}

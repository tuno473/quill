/* Random-operation fuzzer for the Quill runtime containers.
 * Build and run under ASan+UBSan (see scripts/fuzz.sh); must end leak-free.
 * usage: fuzz_runtime [iterations] [seed]
 */
#include "quill_rt.h"
#include <assert.h>

static uint64_t g_state = 88172645463325252ULL;
static uint64_t rnd(void) {
    g_state ^= g_state << 13;
    g_state ^= g_state >> 7;
    g_state ^= g_state << 17;
    return g_state;
}
static int64_t pick(int64_t n) { return (int64_t)(rnd() % (uint64_t)n); }

static void fuzz_str(void) {
    QStr a = q_int_to_str((int64_t)rnd());
    QStr b = q_str_upper(a);
    QStr c = q_str_concat(a, b);
    QStr d = q_str_slice(c, pick(4) - 2, c->len - pick(3));
    QStr e = q_str_replace(d, a, b);
    QStr f = q_str_trim(e);
    QStr g = q_str_repeat(f, pick(4));
    QStr h = g->len > 0 ? q_str_char(g, pick(g->len)) : q_str_retain(q_empty_str);
    QArr *cs = q_str_chars(g);
    assert(cs->len == q_str_char_len(g));
    QStr j = q_str_join(a, (void **)cs->data, cs->len);
    bool ok;
    (void)q_str_to_int(a, &ok);
    (void)q_str_to_float(a, &ok);
    QStr k = q_float_fmt((double)rnd() / 7.0, pick(20));
    QStr l = q_str_find(k, a) >= 0 ? q_str_lower(k) : q_str_upper(k);
    q_arr_release(cs);
    q_str_release(a); q_str_release(b); q_str_release(c); q_str_release(d);
    q_str_release(e); q_str_release(f); q_str_release(g); q_str_release(h);
    q_str_release(j); q_str_release(k); q_str_release(l);
}

static void fuzz_arr(void) {
    QArr *a = q_arr_new((int64_t)sizeof(QStr), QK_STR);
    int64_t n = pick(20);
    for (int64_t i = 0; i < n; i++) {
        QStr s = q_int_to_str(i * pick(1000));
        q_arr_push_raw(a, &s);
    }
    assert(a->len == n);
    QArr *b = q_arr_copy(a);
    QArr *c = q_arr_slice(a, pick(n + 1) - 1, pick(n + 1) - 1);
    if (a->len > 0) {
        QStr out = NULL;
        q_arr_pop_raw(a, &out);
        q_str_release(out);
    }
    if (a->len > 1) {
        QStr v = q_str_new("x", 1);
        q_arr_insert_raw(a, pick(a->len), &v);
        QStr got = NULL;
        q_arr_remove_raw(a, pick(a->len), &got);
        q_str_release(got);
    }
    if (a->len > 0) q_arr_set_raw(a, pick(a->len), &(QStr){ q_str_new("y", 1) }, false);
    q_arr_clear(a);
    q_arr_release(a); q_arr_release(b); q_arr_release(c);
}

static void fuzz_map(void) {
    QMap *m = q_map_new((int64_t)sizeof(QStr), QK_STR, QK_STR);
    int64_t n = pick(30);
    for (int64_t i = 0; i < n; i++) {
        QStr k = q_int_to_str(pick(10));
        QStr v = q_int_to_str(i);
        q_map_set_raw(m, &k, &v);
        q_str_release(k); q_str_release(v);
    }
    QStr probe = q_int_to_str(pick(10));
    QStr out = NULL;
    // get returns a borrow: read it, never release it
    if (q_map_get_raw(m, &probe, &out)) (void)out->len;
    (void)q_map_del_raw(m, &probe);
    q_str_release(probe);
    QArr *ks = q_arr_new((int64_t)sizeof(QStr), QK_STR);
    QArr *vs = q_arr_new((int64_t)sizeof(QStr), QK_STR);
    q_map_keys_into(m, ks);
    q_map_vals_into(m, vs);
    assert(ks->len == q_map_len(m) && vs->len == q_map_len(m));
    q_arr_release(ks); q_arr_release(vs);
    q_map_clear(m);
    q_map_release(m);
}

static void fuzz_map_ii(void) {
    QMap *m = q_map_new((int64_t)sizeof(int64_t), QK_PLAIN, QK_PLAIN);
    enum { DOM = 64 };
    int64_t oracle_val[DOM];
    bool oracle_has[DOM];
    memset(oracle_val, 0, sizeof oracle_val);
    memset(oracle_has, 0, sizeof oracle_has);
    int64_t expected_len = 0;

    if (pick(2) == 0) q_map_reserve(m, pick(200));
    int64_t ops = pick(250);
    for (int64_t i = 0; i < ops; i++) {
        int64_t k = pick(DOM);
        int64_t v = (int64_t)rnd();
        switch (pick(4)) {
            case 0:
            case 1:
                q_map_set_ii(m, k, v);
                if (!oracle_has[k]) { oracle_has[k] = true; expected_len++; }
                oracle_val[k] = v;
                break;
            case 2: {
                bool d = q_map_del_ii(m, k);
                assert(d == oracle_has[k]);
                if (oracle_has[k]) { oracle_has[k] = false; expected_len--; }
                break;
            }
            default: {
                int64_t out = -1;
                bool g = q_map_get_ii(m, k, &out);
                assert(g == oracle_has[k]);
                assert(q_map_has_ii(m, k) == oracle_has[k]);
                if (g) assert(out == oracle_val[k]);
                break;
            }
        }
        assert(q_map_len(m) == expected_len);
    }
    QArr *ks = q_arr_new((int64_t)sizeof(int64_t), QK_PLAIN);
    QArr *vs = q_arr_new((int64_t)sizeof(int64_t), QK_PLAIN);
    q_map_keys_into(m, ks);
    q_map_vals_into(m, vs);
    assert(ks->len == expected_len && vs->len == expected_len);
    for (int64_t i = 0; i < ks->len; i++) {
        int64_t k = ((int64_t *)ks->data)[i];
        int64_t v = ((int64_t *)vs->data)[i];
        assert(k >= 0 && k < DOM && oracle_has[k] && oracle_val[k] == v);
    }
    q_arr_release(ks);
    q_arr_release(vs);
    q_map_clear(m);
    assert(q_map_len(m) == 0);
    q_map_release(m);
}

static void fuzz_json(void) {
    QJson *o = q_json_objv();
    QJson *arr = q_json_arrv();
    for (int i = 0; i < (int)pick(8); i++) {
        QJson *v;
        switch (pick(4)) {
            case 0: v = q_json_intv((int64_t)rnd()); break;
            case 1: v = q_json_strv(q_int_to_str((int64_t)rnd())); break;
            case 2: v = q_json_boolv(rnd() & 1); break;
            default: v = q_json_floatv((double)rnd() / 3.0); break;
        }
        QStr k = q_int_to_str(i);
        q_json_obj_set(o, k, v);
        q_str_release(k);
        v = q_json_intv(i);
        q_json_arr_push(arr, v);
    }
    QStr enc = q_json_stringify(o, false);
    QJson *dec = q_json_parse(enc);
    QStr enc2 = q_json_stringify(dec, true);
    QStr kind = q_json_kind_name(dec);
    (void)q_json_len(dec);
    QJson *first = q_json_get(dec, kind);
    if (first) q_json_release(first);
    q_str_release(enc); q_str_release(enc2); q_str_release(kind);
    q_json_release(dec);
    q_json_release(o);
    q_json_release(arr);
}

int main(int argc, char **argv) {
    int64_t iters = argc > 1 ? atoll(argv[1]) : 100000;
    if (argc > 2) g_state = (uint64_t)atoll(argv[2]) | 1;
    for (int64_t i = 0; i < iters; i++) {
        switch (rnd() % 5) {
            case 0: fuzz_str(); break;
            case 1: fuzz_arr(); break;
            case 2: fuzz_map(); break;
            case 3: fuzz_map_ii(); break;
            default: fuzz_json(); break;
        }
    }
    printf("fuzz ok: %lld iterations, seed end %llu\n", (long long)iters, (unsigned long long)g_state);
    return 0;
}

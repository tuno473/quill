#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef enum { J_NULL, J_BOOL, J_INT, J_FLOAT, J_STR, J_ARR, J_OBJ } JKind;

typedef struct JVal JVal;
typedef struct JField { char *key; JVal *val; } JField;

struct JVal {
    JKind kind;
    union {
        int b;
        int64_t i;
        double f;
        char *s;
        struct { JVal **items; size_t len, cap; } arr;
        struct { JField *items; size_t len, cap; } obj;
    } u;
};

static void jfree(JVal *v) {
    if (!v) return;
    if (v->kind == J_STR) free(v->u.s);
    else if (v->kind == J_ARR) {
        for (size_t i = 0; i < v->u.arr.len; i++) jfree(v->u.arr.items[i]);
        free(v->u.arr.items);
    } else if (v->kind == J_OBJ) {
        for (size_t i = 0; i < v->u.obj.len; i++) {
            free(v->u.obj.items[i].key);
            jfree(v->u.obj.items[i].val);
        }
        free(v->u.obj.items);
    }
    free(v);
}

static void skip_ws(const char **p) {
    while (**p == ' ' || **p == '\n' || **p == '\r' || **p == '\t') (*p)++;
}

static char *parse_str(const char **p) {
    if (**p != '"') abort();
    (*p)++;
    const char *st = *p;
    while (**p && **p != '"') {
        if (**p == '\\') (*p)++;
        (*p)++;
    }
    size_t n = (size_t)(*p - st);
    char *s = (char *)malloc(n + 1);
    if (!s) abort();
    memcpy(s, st, n);
    s[n] = '\0';
    if (**p == '"') (*p)++;
    return s;
}

static JVal *parse_val(const char **p) {
    skip_ws(p);
    JVal *v = (JVal *)calloc(1, sizeof(JVal));
    if (!v) abort();
    char c = **p;
    if (c == '"') {
        v->kind = J_STR;
        v->u.s = parse_str(p);
        return v;
    }
    if (c == '{') {
        v->kind = J_OBJ;
        (*p)++;
        skip_ws(p);
        if (**p == '}') { (*p)++; return v; }
        for (;;) {
            skip_ws(p);
            char *k = parse_str(p);
            skip_ws(p);
            if (**p != ':') abort();
            (*p)++;
            JVal *val = parse_val(p);
            if (v->u.obj.len == v->u.obj.cap) {
                v->u.obj.cap = v->u.obj.cap ? v->u.obj.cap * 2 : 4;
                v->u.obj.items = (JField *)realloc(v->u.obj.items, v->u.obj.cap * sizeof(JField));
                if (!v->u.obj.items) abort();
            }
            v->u.obj.items[v->u.obj.len++] = (JField){ k, val };
            skip_ws(p);
            if (**p == ',') { (*p)++; continue; }
            if (**p == '}') { (*p)++; return v; }
            abort();
        }
    }
    if (c == '[') {
        v->kind = J_ARR;
        (*p)++;
        skip_ws(p);
        if (**p == ']') { (*p)++; return v; }
        for (;;) {
            JVal *el = parse_val(p);
            if (v->u.arr.len == v->u.arr.cap) {
                v->u.arr.cap = v->u.arr.cap ? v->u.arr.cap * 2 : 4;
                v->u.arr.items = (JVal **)realloc(v->u.arr.items, v->u.arr.cap * sizeof(JVal *));
                if (!v->u.arr.items) abort();
            }
            v->u.arr.items[v->u.arr.len++] = el;
            skip_ws(p);
            if (**p == ',') { (*p)++; continue; }
            if (**p == ']') { (*p)++; return v; }
            abort();
        }
    }
    if (strncmp(*p, "true", 4) == 0) { *p += 4; v->kind = J_BOOL; v->u.b = 1; return v; }
    if (strncmp(*p, "false", 5) == 0) { *p += 5; v->kind = J_BOOL; v->u.b = 0; return v; }
    if (strncmp(*p, "null", 4) == 0) { *p += 4; v->kind = J_NULL; return v; }
    char *end = NULL;
    v->kind = J_INT;
    v->u.i = strtoll(*p, &end, 10);
    if (end == *p) abort();
    *p = end;
    return v;
}

static const JVal *jget(const JVal *obj, const char *key) {
    if (!obj || obj->kind != J_OBJ) return NULL;
    for (size_t i = 0; i < obj->u.obj.len; i++) {
        if (strcmp(obj->u.obj.items[i].key, key) == 0) return obj->u.obj.items[i].val;
    }
    return NULL;
}

typedef struct { char *data; size_t len, cap; } SB;
static void sb_put(SB *b, const char *s, size_t n) {
    if (b->len + n + 1 > b->cap) {
        size_t nc = b->cap ? b->cap * 2 : 128;
        while (nc < b->len + n + 1) nc *= 2;
        b->data = (char *)realloc(b->data, nc);
        if (!b->data) abort();
        b->cap = nc;
    }
    memcpy(b->data + b->len, s, n);
    b->len += n;
    b->data[b->len] = '\0';
}

static void jser(SB *b, const JVal *v) {
    char tmp[64];
    switch (v->kind) {
        case J_NULL: sb_put(b, "null", 4); break;
        case J_BOOL: sb_put(b, v->u.b ? "true" : "false", v->u.b ? 4 : 5); break;
        case J_INT: { int n = snprintf(tmp, sizeof tmp, "%lld", (long long)v->u.i); sb_put(b, tmp, (size_t)n); break; }
        case J_FLOAT: { int n = snprintf(tmp, sizeof tmp, "%.15g", v->u.f); sb_put(b, tmp, (size_t)n); break; }
        case J_STR: sb_put(b, "\"", 1); sb_put(b, v->u.s, strlen(v->u.s)); sb_put(b, "\"", 1); break;
        case J_ARR:
            sb_put(b, "[", 1);
            for (size_t i = 0; i < v->u.arr.len; i++) {
                if (i) sb_put(b, ",", 1);
                jser(b, v->u.arr.items[i]);
            }
            sb_put(b, "]", 1);
            break;
        case J_OBJ:
            sb_put(b, "{", 1);
            for (size_t i = 0; i < v->u.obj.len; i++) {
                if (i) sb_put(b, ",", 1);
                sb_put(b, "\"", 1);
                sb_put(b, v->u.obj.items[i].key, strlen(v->u.obj.items[i].key));
                sb_put(b, "\":", 2);
                jser(b, v->u.obj.items[i].val);
            }
            sb_put(b, "}", 1);
            break;
    }
}

int main(void) {
    const char *doc = "{\"name\":\"quill\",\"version\":1,\"items\":[1,2,3,4,5],\"meta\":{\"ok\":true,\"tags\":[\"sys\",\"ai\"]}}";
    int64_t total = 0;
    size_t last_len = 0;
    for (int i = 0; i < 10000; i++) {
        const char *p = doc;
        JVal *j = parse_val(&p);
        const JVal *ver = jget(j, "version");
        const JVal *items = jget(j, "items");
        total += ver->u.i + (int64_t)items->u.arr.len;
        SB sb = {0};
        jser(&sb, j);
        last_len = sb.len;
        free(sb.data);
        jfree(j);
    }
    printf("%lld %zu\n", (long long)total, last_len);
    return 0;
}

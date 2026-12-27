#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    char *data;
    size_t len;
    size_t cap;
} Buf;

static void buf_reserve(Buf *b, size_t need) {
    if (need <= b->cap) return;
    size_t nc = b->cap ? b->cap * 2 : 64;
    while (nc < need) nc *= 2;
    char *nd = (char *)realloc(b->data, nc);
    if (!nd) abort();
    b->data = nd;
    b->cap = nc;
}

static void buf_append(Buf *b, const char *s, size_t n) {
    buf_reserve(b, b->len + n + 1);
    memcpy(b->data + b->len, s, n);
    b->len += n;
    b->data[b->len] = '\0';
}

typedef struct {
    char *ptr;
    size_t len;
} Slice;

static Slice *split_char(const Buf *s, char sep, size_t *out_n) {
    size_t count = 1;
    const char *p = s->data;
    const char *end = s->data + s->len;
    while (p < end) {
        const char *hit = (const char *)memchr(p, (unsigned char)sep, (size_t)(end - p));
        if (!hit) break;
        count++;
        p = hit + 1;
    }
    Slice *parts = (Slice *)malloc(count * sizeof(Slice));
    if (!parts) abort();
    size_t i = 0;
    p = s->data;
    while (p < end) {
        const char *hit = (const char *)memchr(p, (unsigned char)sep, (size_t)(end - p));
        if (!hit) break;
        size_t len = (size_t)(hit - p);
        char *copy = (char *)malloc(len + 1);
        if (!copy) abort();
        memcpy(copy, p, len);
        copy[len] = '\0';
        parts[i].ptr = copy;
        parts[i].len = len;
        i++;
        p = hit + 1;
    }
    size_t len = (size_t)(end - p);
    char *copy = (char *)malloc(len + 1);
    if (!copy) abort();
    memcpy(copy, p, len);
    copy[len] = '\0';
    parts[i].ptr = copy;
    parts[i].len = len;
    *out_n = count;
    return parts;
}

static Buf replace_all(const Buf *s, const char *from, size_t flen, const char *to, size_t tlen) {
    Buf out = {0};
    buf_reserve(&out, s->len + 1);
    const char *p = s->data;
    const char *limit = s->data + s->len - flen + 1;
    const char *src = s->data;
    while (p < limit) {
        const char *hit = (const char *)memchr(p, (unsigned char)from[0], (size_t)(limit - p));
        if (!hit) break;
        if (memcmp(hit + 1, from + 1, flen - 1) == 0) {
            buf_append(&out, src, (size_t)(hit - src));
            buf_append(&out, to, tlen);
            src = hit + flen;
            p = src;
        } else {
            p = hit + 1;
        }
    }
    buf_append(&out, src, (size_t)((s->data + s->len) - src));
    return out;
}

int main(void) {
    Buf s = {0};
    const char *chunk = "alpha,beta,gamma;";
    size_t clen = strlen(chunk);
    for (int i = 0; i < 20000; i++) {
        buf_append(&s, chunk, clen);
    }
    size_t nparts = 0;
    Slice *parts = split_char(&s, ';', &nparts);
    Buf replaced = replace_all(&s, "beta", 4, "BETA", 4);
    Buf joined = {0};
    size_t total = nparts > 1 ? (nparts - 1) : 0;
    for (size_t i = 0; i < nparts; i++) total += parts[i].len;
    buf_reserve(&joined, total + 1);
    for (size_t i = 0; i < nparts; i++) {
        if (i) buf_append(&joined, ":", 1);
        buf_append(&joined, parts[i].ptr, parts[i].len);
    }
    printf("%zu %zu %zu\n", nparts, replaced.len, joined.len);
    for (size_t i = 0; i < nparts; i++) free(parts[i].ptr);
    free(parts);
    free(s.data);
    free(replaced.data);
    free(joined.data);
    return 0;
}

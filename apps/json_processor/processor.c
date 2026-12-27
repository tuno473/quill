/*
 * JSON processor.
 *
 * Build: gcc -O3 -DNDEBUG processor.c -ljson-c -o processor
 * Usage: ./processor <input.json> <output.json> [min_score]   (default 50)
 *
 * Input: JSON array of objects {"id":int,"name":str,"group":str,"score":int,"tags":[str]}.
 * Keeps records with score >= min_score, normalizes name/group/tags (trim ASCII
 * space, tab, CR, LF only; ASCII A-Z/a-z case folding; all non-ASCII unchanged),
 * doubles the score, and writes a compact JSON report.
 *
 * Exit codes: 1 usage error, 2 I/O error, 3 invalid JSON or schema.
 */
#define _POSIX_C_SOURCE 200809L

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <json-c/json.h>
#include <limits.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

/* ------------------------------------------------------------------ */
/* File and JSON helpers                                               */
/* ------------------------------------------------------------------ */

/* Write data atomically through a sibling temp file: the destination is
   either fully replaced or left untouched, and no partial file is visible. */
static int write_atomic(const char *path, const char *data, size_t len)
{
    static unsigned long seq = 0;
    size_t plen = strlen(path);
    char *tmp = malloc(plen + 64);
    if (tmp == NULL)
        return -1;
    snprintf(tmp, plen + 64, "%s.tmp.%ld.%lu", path, (long)getpid(), ++seq);
    int fd = open(tmp, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0666);
    if (fd < 0) {
        free(tmp);
        return -1;
    }
    struct stat st;
    int have_st = stat(path, &st) == 0;
    if (have_st)
        (void)fchown(fd, st.st_uid, st.st_gid);
    int ok = 1;
    size_t off = 0;
    while (off < len) {
        ssize_t w = write(fd, data + off, len - off);
        if (w < 0) {
            if (errno == EINTR)
                continue;
            ok = 0;
            break;
        }
        off += (size_t)w;
    }
    if (ok && fsync(fd) != 0)
        ok = 0;
    if (ok && have_st)
        (void)fchmod(fd, st.st_mode & 07777);
    if (close(fd) != 0)
        ok = 0;
    if (ok && rename(tmp, path) != 0)
        ok = 0;
    if (!ok)
        (void)unlink(tmp);
    free(tmp);
    return ok ? 0 : -1;
}


static int read_entire_file(const char *path, char **out, size_t *out_len)
{
    FILE *f = fopen(path, "rb");
    if (f == NULL)
        return 1;

    size_t cap = 65536;
    size_t len = 0;
    char *buf = malloc(cap);
    if (buf == NULL) {
        fclose(f);
        return 1;
    }

    for (;;) {
        if (len == cap) {
            if (cap > SIZE_MAX / 2 - 1) {
                free(buf);
                fclose(f);
                return 1;
            }
            size_t ncap = cap * 2;
            char *nbuf = realloc(buf, ncap);
            if (nbuf == NULL) {
                free(buf);
                fclose(f);
                return 1;
            }
            buf = nbuf;
            cap = ncap;
        }
        size_t n = fread(buf + len, 1, cap - len, f);
        len += n;
        if (n == 0) {
            if (ferror(f)) {
                free(buf);
                fclose(f);
                return 1;
            }
            break;
        }
    }
    if (fclose(f) != 0) {
        free(buf);
        return 1;
    }
    if (len == cap) {
        if (cap > SIZE_MAX - 1) {
            free(buf);
            return 1;
        }
        char *nbuf = realloc(buf, cap + 1);
        if (nbuf == NULL) {
            free(buf);
            return 1;
        }
        buf = nbuf;
    }
    buf[len] = '\0';
    *out = buf;
    *out_len = len;
    return 0;
}

static int has_nonfinite_number(json_object *obj)
{
    if (obj == NULL)
        return 0;
    switch (json_object_get_type(obj)) {
    case json_type_double:
        return !isfinite(json_object_get_double(obj));
    case json_type_array: {
        size_t n = json_object_array_length(obj);
        for (size_t i = 0; i < n; i++) {
            if (has_nonfinite_number(json_object_array_get_idx(obj, i)))
                return 1;
        }
        return 0;
    }
    case json_type_object: {
        json_object_object_foreach(obj, key, val)
        {
            (void)key;
            if (has_nonfinite_number(val))
                return 1;
        }
        return 0;
    }
    default:
        return 0;
    }
}

/* Reject lone surrogate escapes (and malformed \\u escapes) anywhere in a
   JSON string, matching the strict Unicode scalar-value policy of the Quill and
   Rust implementations. Raw UTF-8 well-formedness is enforced by json-c's
   JSON_TOKENER_VALIDATE_UTF8. */
static int scan_json_strings_strict(const char *buf, size_t len, char *err, size_t err_sz)
{
    size_t i = 0;
    while (i < len) {
        if ((unsigned char)buf[i] != '"') {
            i++;
            continue;
        }
        i++;
        while (i < len) {
            unsigned char ch = (unsigned char)buf[i++];
            if (ch == '"')
                break;
            if (ch >= 0x80) {
                /* Strict UTF-8: reject overlong forms, UTF-8 encoded
                   surrogates, truncated sequences and code points above
                   U+10FFFF (json-c's own validator accepts some of these). */
                size_t need;
                unsigned char lo = 0x80, hi = 0xBF;
                if (ch >= 0xC2 && ch <= 0xDF) {
                    need = 2;
                } else if (ch >= 0xE0 && ch <= 0xEF) {
                    need = 3;
                    if (ch == 0xE0)
                        lo = 0xA0;
                    else if (ch == 0xED)
                        hi = 0x9F;
                } else if (ch >= 0xF0 && ch <= 0xF4) {
                    need = 4;
                    if (ch == 0xF0)
                        lo = 0x90;
                    else if (ch == 0xF4)
                        hi = 0x8F;
                } else {
                    snprintf(err, err_sz, "invalid UTF-8 in string");
                    return 0;
                }
                if (len - i < need - 1) {
                    snprintf(err, err_sz, "truncated UTF-8 in string");
                    return 0;
                }
                unsigned char second = (unsigned char)buf[i];
                if (second < lo || second > hi) {
                    snprintf(err, err_sz, "invalid UTF-8 in string");
                    return 0;
                }
                for (size_t k = 1; k < need - 1; k++) {
                    unsigned char cc = (unsigned char)buf[i + k];
                    if (cc < 0x80 || cc > 0xBF) {
                        snprintf(err, err_sz, "invalid UTF-8 in string");
                        return 0;
                    }
                }
                i += need - 1;
                continue;
            }
            if (ch != '\\')
                continue;
            if (i >= len) {
                snprintf(err, err_sz, "truncated escape in string");
                return 0;
            }
            unsigned char esc = (unsigned char)buf[i++];
            if (esc != 'u')
                continue;
            if (len - i < 4) {
                snprintf(err, err_sz, "truncated unicode escape in string");
                return 0;
            }
            unsigned int v = 0;
            for (int k = 0; k < 4; k++) {
                unsigned char h = (unsigned char)buf[i + (size_t)k];
                unsigned int d;
                if (h >= '0' && h <= '9')
                    d = (unsigned int)(h - '0');
                else if (h >= 'a' && h <= 'f')
                    d = (unsigned int)(h - 'a' + 10);
                else if (h >= 'A' && h <= 'F')
                    d = (unsigned int)(h - 'A' + 10);
                else {
                    snprintf(err, err_sz, "invalid unicode escape in string");
                    return 0;
                }
                v = (v << 4) | d;
            }
            i += 4;
            if (v >= 0xD800 && v <= 0xDBFF) {
                if (len - i < 6 || buf[i] != '\\' || buf[i + 1] != 'u') {
                    snprintf(err, err_sz, "lone high surrogate escape in string");
                    return 0;
                }
                unsigned int low = 0;
                for (int k = 0; k < 4; k++) {
                    unsigned char h = (unsigned char)buf[i + 2 + (size_t)k];
                    unsigned int d;
                    if (h >= '0' && h <= '9')
                        d = (unsigned int)(h - '0');
                    else if (h >= 'a' && h <= 'f')
                        d = (unsigned int)(h - 'a' + 10);
                    else if (h >= 'A' && h <= 'F')
                        d = (unsigned int)(h - 'A' + 10);
                    else {
                        snprintf(err, err_sz, "invalid unicode escape in string");
                        return 0;
                    }
                    low = (low << 4) | d;
                }
                if (low < 0xDC00 || low > 0xDFFF) {
                    snprintf(err, err_sz, "invalid surrogate pair in string");
                    return 0;
                }
                i += 6;
            } else if (v >= 0xDC00 && v <= 0xDFFF) {
                snprintf(err, err_sz, "lone low surrogate escape in string");
                return 0;
            }
        }
    }
    return 1;
}

static json_object *parse_json_strict(const char *buf, size_t len, char *err, size_t err_sz)
{
    if (len == 0) {
        snprintf(err, err_sz, "empty input");
        return NULL;
    }
    if (memchr(buf, '\0', len) != NULL) {
        snprintf(err, err_sz, "NUL byte in input");
        return NULL;
    }
    if (len > (size_t)INT_MAX - 1) {
        snprintf(err, err_sz, "input too large");
        return NULL;
    }
    {
        char uerr[128];
        if (!scan_json_strings_strict(buf, len, uerr, sizeof(uerr))) {
            snprintf(err, err_sz, "%s", uerr);
            return NULL;
        }
    }

    struct json_tokener *tok = json_tokener_new_ex(400);
    if (tok == NULL) {
        snprintf(err, err_sz, "out of memory");
        return NULL;
    }
    json_tokener_set_flags(tok, JSON_TOKENER_STRICT | JSON_TOKENER_VALIDATE_UTF8);

    json_object *root = json_tokener_parse_ex(tok, buf, (int)len + 1);
    enum json_tokener_error jerr = json_tokener_get_error(tok);
    size_t parsed = json_tokener_get_parse_end(tok);

    int bad = 0;
    if (jerr != json_tokener_success || root == NULL) {
        snprintf(err, err_sz, "%s", json_tokener_error_desc(jerr));
        bad = 1;
    } else {
        for (size_t i = parsed; i < len; i++) {
            char ch = buf[i];
            if (ch != ' ' && ch != '\t' && ch != '\r' && ch != '\n') {
                snprintf(err, err_sz, "trailing characters after JSON value");
                bad = 1;
                break;
            }
        }
        if (!bad && has_nonfinite_number(root)) {
            snprintf(err, err_sz, "non-finite number is not valid JSON");
            bad = 1;
        }
    }

    json_tokener_free(tok);
    if (bad) {
        if (root != NULL)
            json_object_put(root);
        return NULL;
    }
    return root;
}

/* ------------------------------------------------------------------ */
/* ASCII normalization                                                 */
/* ------------------------------------------------------------------ */

static int is_trim_space(unsigned char c)
{
    return c == ' ' || c == '\t' || c == '\r' || c == '\n';
}

/* Documented normalization policy shared by all three processors:
   trim only ASCII space, tab, CR and LF at both ends; fold only ASCII A-Z/a-z;
   leave every non-ASCII byte/code point unchanged. */
static char *transform_string(const char *s, size_t len, int upper, size_t *out_len)
{
    while (len > 0 && is_trim_space((unsigned char)*s)) {
        s++;
        len--;
    }
    while (len > 0 && is_trim_space((unsigned char)s[len - 1]))
        len--;

    char *res = malloc(len + 1);
    if (res == NULL)
        return NULL;
    for (size_t i = 0; i < len; i++) {
        unsigned char c = (unsigned char)s[i];
        if (upper) {
            if (c >= 'a' && c <= 'z')
                c = (unsigned char)(c - 'a' + 'A');
        } else {
            if (c >= 'A' && c <= 'Z')
                c = (unsigned char)(c - 'A' + 'a');
        }
        res[i] = (char)c;
    }
    res[len] = '\0';
    *out_len = len;
    return res;
}

/* ------------------------------------------------------------------ */
/* JSON builders                                                       */
/* ------------------------------------------------------------------ */

static int set_i64(json_object *obj, const char *key, int64_t value)
{
    json_object *v = json_object_new_int64(value);
    if (v == NULL)
        return -1;
    json_object_object_add(obj, key, v);
    return 0;
}

static int set_strn(json_object *obj, const char *key, const char *s, size_t len)
{
    if (len > (size_t)INT_MAX)
        return -1;
    json_object *v = json_object_new_string_len(s, (int)len);
    if (v == NULL)
        return -1;
    json_object_object_add(obj, key, v);
    return 0;
}

static int parse_i64(const char *s, int64_t *out)
{
    if (s == NULL || *s == '\0')
        return 0;
    const char *p = s;
    int neg = 0;
    if (*p == '+' || *p == '-') {
        neg = (*p == '-');
        p++;
    }
    if (*p == '\0')
        return 0;
    uint64_t limit = neg ? (uint64_t)INT64_MAX + 1u : (uint64_t)INT64_MAX;
    uint64_t acc = 0;
    for (; *p; p++) {
        if (*p < '0' || *p > '9')
            return 0;
        uint64_t digit = (uint64_t)(*p - '0');
        if (acc > (limit - digit) / 10u)
            return 0;
        acc = acc * 10u + digit;
    }
    if (neg) {
        if (acc == (uint64_t)INT64_MAX + 1u)
            *out = INT64_MIN;
        else
            *out = -(int64_t)acc;
    } else {
        *out = (int64_t)acc;
    }
    return 1;
}

/* ------------------------------------------------------------------ */
/* Main processing                                                     */
/* ------------------------------------------------------------------ */

int main(int argc, char **argv)
{
    if (argc != 3 && argc != 4) {
        fprintf(stderr, "error: usage: %s <input.json> <output.json> [min_score]\n", argv[0]);
        return 1;
    }
    const char *input_path = argv[1];
    const char *output_path = argv[2];
    int64_t min_score = 50;
    if (argc == 4 && !parse_i64(argv[3], &min_score)) {
        fprintf(stderr, "error: invalid min_score '%s'\n", argv[3]);
        return 1;
    }

    char *buf = NULL;
    size_t buflen = 0;
    if (read_entire_file(input_path, &buf, &buflen) != 0) {
        fprintf(stderr, "error: cannot read input '%s'\n", input_path);
        return 2;
    }

    char errmsg[256];
    json_object *root_in = parse_json_strict(buf, buflen, errmsg, sizeof(errmsg));
    free(buf);
    if (root_in == NULL) {
        fprintf(stderr, "error: invalid json: %s\n", errmsg);
        return 3;
    }
    if (json_object_get_type(root_in) != json_type_array) {
        fprintf(stderr, "error: invalid schema: root must be an array\n");
        json_object_put(root_in);
        return 3;
    }

    json_object *root = json_object_new_object();
    json_object *items = json_object_new_array();
    json_object *groups = json_object_new_object();
    int exit_code = 2;
    const char *fail_msg = "out of memory";
    if (root == NULL || items == NULL || groups == NULL) {
        if (root != NULL)
            json_object_put(root);
        else {
            if (items != NULL)
                json_object_put(items);
            if (groups != NULL)
                json_object_put(groups);
        }
        fprintf(stderr, "error: %s\n", fail_msg);
        json_object_put(root_in);
        return 2;
    }
    json_object_object_add(root, "groups", groups);
    json_object_object_add(root, "items", items);

    size_t total = json_object_array_length(root_in);
    int64_t kept = 0;
    int64_t sum_score = 0;

    for (size_t idx = 0; idx < total; idx++) {
        json_object *rec = json_object_array_get_idx(root_in, idx);
        if (rec == NULL || json_object_get_type(rec) != json_type_object) {
            fprintf(stderr, "error: invalid schema: record at index %zu is not an object\n", idx);
            exit_code = 3;
            goto done;
        }

        json_object *jid = NULL, *jname = NULL, *jgroup = NULL, *jscore = NULL, *jtags = NULL;
        if (!json_object_object_get_ex(rec, "id", &jid) ||
            !json_object_object_get_ex(rec, "name", &jname) ||
            !json_object_object_get_ex(rec, "group", &jgroup) ||
            !json_object_object_get_ex(rec, "score", &jscore) ||
            !json_object_object_get_ex(rec, "tags", &jtags)) {
            fprintf(stderr, "error: invalid schema: record at index %zu is missing a field\n", idx);
            exit_code = 3;
            goto done;
        }
        if (json_object_get_type(jid) != json_type_int ||
            json_object_get_type(jname) != json_type_string ||
            json_object_get_type(jgroup) != json_type_string ||
            json_object_get_type(jscore) != json_type_int ||
            json_object_get_type(jtags) != json_type_array) {
            fprintf(stderr, "error: invalid schema: record at index %zu has a field with wrong type\n", idx);
            exit_code = 3;
            goto done;
        }

        int64_t id = json_object_get_int64(jid);
        int64_t score = json_object_get_int64(jscore);
        const char *name = json_object_get_string(jname);
        size_t name_len = (size_t)json_object_get_string_len(jname);
        const char *group = json_object_get_string(jgroup);
        size_t group_len = (size_t)json_object_get_string_len(jgroup);
        size_t tags_len = json_object_array_length(jtags);

        for (size_t t = 0; t < tags_len; t++) {
            json_object *tag = json_object_array_get_idx(jtags, t);
            if (tag == NULL || json_object_get_type(tag) != json_type_string) {
                fprintf(stderr, "error: invalid schema: record at index %zu has a non-string tag\n", idx);
                exit_code = 3;
                goto done;
            }
        }

        if (score < min_score)
            continue;

        int64_t dscore = 0;
        int64_t new_sum = 0;
        if (__builtin_mul_overflow(score, (int64_t)2, &dscore) ||
            __builtin_add_overflow(sum_score, dscore, &new_sum)) {
            fprintf(stderr, "error: integer overflow while doubling scores\n");
            exit_code = 3;
            goto done;
        }

        size_t tname_len = 0, tgroup_len = 0;
        char *tname = transform_string(name, name_len, 0, &tname_len);
        char *tgroup = transform_string(group, group_len, 1, &tgroup_len);
        if (tname == NULL || tgroup == NULL) {
            free(tname);
            free(tgroup);
            fprintf(stderr, "error: out of memory\n");
            exit_code = 2;
            goto done;
        }
        /* json-c object keys are C strings; reject a NUL inside the group key. */
        if (memchr(tgroup, '\0', tgroup_len) != NULL) {
            free(tname);
            free(tgroup);
            fprintf(stderr, "error: invalid schema: group at index %zu contains NUL\n", idx);
            exit_code = 3;
            goto done;
        }

        /* Update group aggregate (or create it) before committing the item. */
        json_object *gobj = NULL;
        if (json_object_object_get_ex(groups, tgroup, &gobj)) {
            json_object *jc = NULL, *js = NULL, *jm = NULL;
            if (!json_object_object_get_ex(gobj, "count", &jc) ||
                !json_object_object_get_ex(gobj, "sum_score", &js) ||
                !json_object_object_get_ex(gobj, "max_score", &jm)) {
                free(tname);
                free(tgroup);
                fprintf(stderr, "error: internal group aggregate error\n");
                exit_code = 2;
                goto done;
            }
            int64_t new_count = 0, new_group_sum = 0;
            if (__builtin_add_overflow(json_object_get_int64(jc), (int64_t)1, &new_count) ||
                __builtin_add_overflow(json_object_get_int64(js), dscore, &new_group_sum)) {
                free(tname);
                free(tgroup);
                fprintf(stderr, "error: integer overflow in group aggregate\n");
                exit_code = 3;
                goto done;
            }
            int64_t old_max = json_object_get_int64(jm);
            int64_t new_max = dscore > old_max ? dscore : old_max;
            json_object *ncj = json_object_new_int64(new_count);
            json_object *nsj = json_object_new_int64(new_group_sum);
            json_object *nmj = json_object_new_int64(new_max);
            if (ncj == NULL || nsj == NULL || nmj == NULL) {
                if (ncj != NULL)
                    json_object_put(ncj);
                if (nsj != NULL)
                    json_object_put(nsj);
                if (nmj != NULL)
                    json_object_put(nmj);
                free(tname);
                free(tgroup);
                fprintf(stderr, "error: out of memory\n");
                exit_code = 2;
                goto done;
            }
            json_object_object_add(gobj, "count", ncj);
            json_object_object_add(gobj, "sum_score", nsj);
            json_object_object_add(gobj, "max_score", nmj);
        } else {
            gobj = json_object_new_object();
            if (gobj == NULL || set_i64(gobj, "count", 1) != 0 ||
                set_i64(gobj, "sum_score", dscore) != 0 ||
                set_i64(gobj, "max_score", dscore) != 0) {
                if (gobj != NULL)
                    json_object_put(gobj);
                free(tname);
                free(tgroup);
                fprintf(stderr, "error: out of memory\n");
                exit_code = 2;
                goto done;
            }
            json_object_object_add(groups, tgroup, gobj);
        }

        json_object *item = json_object_new_object();
        json_object *out_tags = json_object_new_array();
        if (item == NULL || out_tags == NULL) {
            if (item != NULL)
                json_object_put(item);
            if (out_tags != NULL)
                json_object_put(out_tags);
            free(tname);
            free(tgroup);
            fprintf(stderr, "error: out of memory\n");
            exit_code = 2;
            goto done;
        }
        if (set_i64(item, "id", id) != 0 ||
            set_strn(item, "name", tname, tname_len) != 0 ||
            set_strn(item, "group", tgroup, tgroup_len) != 0 ||
            set_i64(item, "score", dscore) != 0) {
            json_object_put(item);
            json_object_put(out_tags);
            free(tname);
            free(tgroup);
            fprintf(stderr, "error: out of memory\n");
            exit_code = 2;
            goto done;
        }
        free(tname);
        free(tgroup);

        int tags_ok = 1;
        for (size_t t = 0; t < tags_len; t++) {
            json_object *tag = json_object_array_get_idx(jtags, t);
            const char *s = json_object_get_string(tag);
            size_t slen = (size_t)json_object_get_string_len(tag);
            size_t tlen = 0;
            char *tt = transform_string(s, slen, 0, &tlen);
            if (tt == NULL || tlen > (size_t)INT_MAX) {
                free(tt);
                tags_ok = 0;
                break;
            }
            json_object *jtag = json_object_new_string_len(tt, (int)tlen);
            free(tt);
            if (jtag == NULL || json_object_array_add(out_tags, jtag) != 0) {
                if (jtag != NULL)
                    json_object_put(jtag);
                tags_ok = 0;
                break;
            }
        }
        if (!tags_ok || set_strn(item, "tags", "", 0) != 0) {
            json_object_put(item);
            json_object_put(out_tags);
            fprintf(stderr, "error: out of memory\n");
            exit_code = 2;
            goto done;
        }
        /* Replace the placeholder "tags" value with the real array. */
        json_object_object_add(item, "tags", out_tags);
        if (set_i64(item, "tag_count", (int64_t)tags_len) != 0) {
            json_object_put(item);
            fprintf(stderr, "error: out of memory\n");
            exit_code = 2;
            goto done;
        }
        if (json_object_array_add(items, item) != 0) {
            json_object_put(item);
            fprintf(stderr, "error: out of memory\n");
            exit_code = 2;
            goto done;
        }

        kept++;
        sum_score = new_sum;
    }

    if (set_i64(root, "total", (int64_t)total) != 0 ||
        set_i64(root, "kept", kept) != 0 ||
        set_i64(root, "sum_score", sum_score) != 0) {
        fprintf(stderr, "error: out of memory\n");
        exit_code = 2;
        goto done;
    }

    {
        const char *serialized = json_object_to_json_string_ext(root, JSON_C_TO_STRING_PLAIN);
        if (serialized == NULL) {
            fprintf(stderr, "error: failed to serialize output\n");
            exit_code = 2;
            goto done;
        }
        if (write_atomic(output_path, serialized, strlen(serialized)) != 0) {
            fprintf(stderr, "error: cannot write output '%s'\n", output_path);
            exit_code = 2;
            goto done;
        }
        printf("total=%" PRId64 " kept=%" PRId64 " sum=%" PRId64 "\n",
               (int64_t)total, kept, sum_score);
        exit_code = 0;
    }

done:
    json_object_put(root);
    json_object_put(root_in);
    return exit_code;
}
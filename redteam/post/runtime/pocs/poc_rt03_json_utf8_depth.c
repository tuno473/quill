#include "quill_rt.h"
#include <stdio.h>
#include <string.h>

/* RT-03: malformed UTF-8/surrogates and depth >400 must be rejected. */
static int invalid(const unsigned char *bytes, int64_t len) {
    QStr s = q_str_new((const char *)bytes, len);
    QStr err = NULL;
    QJson *j = q_json_try_parse(s, &err);
    int ok = !q_json_is_valid(s) && j == NULL;
    if (j) q_json_release(j);
    if (err) q_str_release(err);
    q_str_release(s);
    return ok;
}

int main(void) {
    static const unsigned char overlong[] = { '"', 0xC0, 0x80, '"' };
    static const unsigned char surrogate[] = { '"', 0xED, 0xA0, 0x80, '"' };
    static const unsigned char lone_escape[] = { '"', '\\', 'u', 'd', '8', '0', '0', '"' };
    static const unsigned char truncated[] = { '"', 0xE2, 0x82, '"' };
    static const unsigned char ctrl[] = { '"', 0x01, '"' };
    if (!invalid(overlong, sizeof overlong)) return 1;
    if (!invalid(surrogate, sizeof surrogate)) return 1;
    if (!invalid(lone_escape, sizeof lone_escape)) return 1;
    if (!invalid(truncated, sizeof truncated)) return 1;
    if (!invalid(ctrl, sizeof ctrl)) return 1;

    char deep[1024];
    size_t n = 0;
    for (int i = 0; i < 450; i++) deep[n++] = '[';
    for (int i = 0; i < 450; i++) deep[n++] = ']';
    if (!invalid((const unsigned char *)deep, (int64_t)n)) return 1;

    static const unsigned char good[] = { '"', 0xF0, 0x9F, 0x98, 0x80, '"' };
    QStr g = q_str_new((const char *)good, sizeof good);
    if (!q_json_is_valid(g)) return 1;
    QJson *j = q_json_try_parse(g, NULL);
    if (!j) return 1;
    q_json_release(j);
    q_str_release(g);
    puts("RT03 PASS: invalid UTF-8/surrogates/control chars and excessive depth rejected");
    return 0;
}

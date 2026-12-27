#include "quill_rt.h"
#include <stdio.h>

static void probe(const char *label, const unsigned char *bytes, int64_t len) {
    QStr s = q_str_new((const char *)bytes, len);
    printf("%s is_valid=%d ", label, (int)q_json_is_valid(s));
    QStr err = NULL;
    QJson *j = q_json_try_parse(s, &err);
    if (j) {
        printf("parse=OK stringify=");
        QStr out = q_json_stringify(j, false);
        fwrite(out->data, 1, (size_t)out->len, stdout);
        printf("\n");
        q_str_release(out);
        q_json_release(j);
    } else {
        printf("parse=ERR err=%s\n", err ? err->data : "(none)");
        if (err) q_str_release(err);
    }
    q_str_release(s);
}

int main(void) {
    static const unsigned char lone[3] = { '"', 0xFF, '"' };
    static const unsigned char overlong[4] = { '"', 0xC0, 0x80, '"' };
    static const unsigned char ascii[3] = { '"', 0x41, '"' };
    probe("ascii", ascii, sizeof ascii);
    probe("lone_ff", lone, sizeof lone);
    probe("overlong_c0_80", overlong, sizeof overlong);
    return 0;
}

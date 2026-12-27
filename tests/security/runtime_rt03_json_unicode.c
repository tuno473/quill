#include "quill_rt.h"
#include <stdio.h>
#include <string.h>

static int failures = 0;

static void fail(const char *what) {
    fprintf(stderr, "FAIL: %s\n", what);
    failures++;
}

static void expect_bytes_eq(const char *what, const unsigned char *got, int64_t glen,
                            const unsigned char *want, int64_t wlen) {
    if (glen != wlen || memcmp(got, want, (size_t)wlen) != 0) {
        fprintf(stderr, "FAIL: %s (got %lld bytes, want %lld)\n",
                what, (long long)glen, (long long)wlen);
        failures++;
    }
}

static void expect_valid(const char *label, const unsigned char *bytes, int64_t len) {
    QStr s = q_str_new((const char *)bytes, len);
    if (!q_json_is_valid(s)) fail(label);
    QStr err = NULL;
    QJson *j = q_json_try_parse(s, &err);
    if (!j) {
        fprintf(stderr, "FAIL: %s (parse rejected: %s)\n", label, err ? err->data : "?");
        failures++;
    } else {
        q_json_release(j);
    }
    if (err) q_str_release(err);
    q_str_release(s);
}

static void expect_invalid(const char *label, const unsigned char *bytes, int64_t len) {
    QStr s = q_str_new((const char *)bytes, len);
    if (q_json_is_valid(s)) {
        fprintf(stderr, "FAIL: %s (validator accepted)\n", label);
        failures++;
    }
    QStr err = NULL;
    QJson *j = q_json_try_parse(s, &err);
    if (j) {
        fprintf(stderr, "FAIL: %s (parser accepted)\n", label);
        failures++;
        q_json_release(j);
    }
    if (err) q_str_release(err);
    q_str_release(s);
}

/* Wrap raw payload bytes between JSON quotes. */
static void expect_invalid_payload(const char *label, const unsigned char *payload, int64_t n) {
    unsigned char buf[64];
    if (n + 2 > (int64_t)sizeof buf) return;
    buf[0] = '"';
    memcpy(buf + 1, payload, (size_t)n);
    buf[n + 1] = '"';
    expect_invalid(label, buf, n + 2);
}

static void expect_valid_payload(const char *label, const unsigned char *payload, int64_t n) {
    unsigned char buf[64];
    if (n + 2 > (int64_t)sizeof buf) return;
    buf[0] = '"';
    memcpy(buf + 1, payload, (size_t)n);
    buf[n + 1] = '"';
    expect_valid(label, buf, n + 2);
}

static void test_valid_multibyte(void) {
    static const unsigned char p2[] = { 0xC3, 0xA9 };                   /* U+00E9 */
    static const unsigned char p3[] = { 0xE2, 0x82, 0xAC };             /* U+20AC */
    static const unsigned char p4[] = { 0xF0, 0x9F, 0x98, 0x80 };       /* U+1F600 */
    static const unsigned char ascii[] = { 'A' };
    expect_valid_payload("valid 2-byte UTF-8", p2, (int64_t)sizeof p2);
    expect_valid_payload("valid 3-byte UTF-8", p3, (int64_t)sizeof p3);
    expect_valid_payload("valid 4-byte UTF-8", p4, (int64_t)sizeof p4);
    expect_valid_payload("valid ASCII", ascii, (int64_t)sizeof ascii);

    /* Valid UTF-8 must round-trip byte-for-byte through parse + stringify. */
    unsigned char json[16];
    json[0] = '"';
    memcpy(json + 1, p4, 4);
    json[5] = '"';
    QStr in = q_str_new((const char *)json, 6);
    QStr err = NULL;
    QJson *j = q_json_try_parse(in, &err);
    if (!j) {
        fail("round-trip valid UTF-8 parse");
    } else {
        QStr out = q_json_stringify(j, false);
        expect_bytes_eq("round-trip valid UTF-8 stringify", (const unsigned char *)out->data, out->len,
                        json, 6);
        q_str_release(out);
        q_json_release(j);
    }
    if (err) q_str_release(err);
    q_str_release(in);

    /* Programmatically constructed valid UTF-8 strings also serialize unchanged. */
    QStr p4s = q_str_new((const char *)p4, 4);
    QJson *js = q_json_strv(q_str_retain(p4s));
    QStr jsout = q_json_stringify(js, false);
    unsigned char want[6] = { '"', p4[0], p4[1], p4[2], p4[3], '"' };
    expect_bytes_eq("stringify programmatic valid UTF-8", (const unsigned char *)jsout->data,
                    jsout->len, want, 6);
    q_str_release(jsout);
    q_json_release(js);
    q_str_release(p4s);
}

static void test_invalid_utf8_bytes(void) {
    static const unsigned char lone_cont[] = { 0x80 };
    static const unsigned char lone_cont_bf[] = { 0xBF };
    static const unsigned char ff[] = { 0xFF };
    static const unsigned char c0[] = { 0xC0 };
    static const unsigned char overlong2[] = { 0xC0, 0x80 };
    static const unsigned char overlong3[] = { 0xE0, 0x80, 0x80 };
    static const unsigned char overlong4[] = { 0xF0, 0x80, 0x80, 0x80 };
    static const unsigned char trunc2[] = { 0xC3 };
    static const unsigned char trunc3[] = { 0xE2, 0x82 };
    static const unsigned char trunc4[] = { 0xF0, 0x9F, 0x98 };
    static const unsigned char bad_cont[] = { 0xC3, 0x28 };
    static const unsigned char surrogate_hi[] = { 0xED, 0xA0, 0x80 };
    static const unsigned char surrogate_lo[] = { 0xED, 0xBF, 0xBF };
    static const unsigned char out_range[] = { 0xF4, 0x90, 0x80, 0x80 };
    static const unsigned char f5[] = { 0xF5, 0x80, 0x80, 0x80 };
    static const unsigned char fe[] = { 0xFE };
    expect_invalid_payload("lone continuation 0x80", lone_cont, 1);
    expect_invalid_payload("lone continuation 0xBF", lone_cont_bf, 1);
    expect_invalid_payload("0xFF", ff, 1);
    expect_invalid_payload("0xC0", c0, 1);
    expect_invalid_payload("overlong C0 80", overlong2, 2);
    expect_invalid_payload("overlong E0 80 80", overlong3, 3);
    expect_invalid_payload("overlong F0 80 80 80", overlong4, 4);
    expect_invalid_payload("truncated 2-byte", trunc2, 1);
    expect_invalid_payload("truncated 3-byte", trunc3, 2);
    expect_invalid_payload("truncated 4-byte", trunc4, 3);
    expect_invalid_payload("bad continuation C3 28", bad_cont, 2);
    expect_invalid_payload("surrogate-encoded U+D800", surrogate_hi, 3);
    expect_invalid_payload("surrogate-encoded U+DFFF", surrogate_lo, 3);
    expect_invalid_payload("out-of-range F4 90 80 80", out_range, 4);
    expect_invalid_payload("out-of-range F5 80 80 80", f5, 4);
    expect_invalid_payload("invalid 0xFE", fe, 1);

    /* Invalid bytes in keys must be rejected too. */
    static const unsigned char key_bad[] = { '"', 0xFF, '"', ':', '1' };
    expect_invalid("invalid UTF-8 object key", key_bad, (int64_t)sizeof key_bad);
}

static void test_surrogates(void) {
    static const unsigned char lone_hi[] = { '"', '\\', 'u', 'D', '8', '0', '0', '"' };
    static const unsigned char lone_lo[] = { '"', '\\', 'u', 'D', 'C', '0', '0', '"' };
    static const unsigned char hi_nonlow[] = { '"', '\\', 'u', 'D', '8', '3', 'D', '\\', 'u', '0', '0', '4', '1', '"' };
    static const unsigned char hi_hi[] = { '"', '\\', 'u', 'D', '8', '3', 'D', '\\', 'u', 'D', '8', '3', 'D', '"' };
    static const unsigned char pair[] = { '"', '\\', 'u', 'D', '8', '3', 'D', '\\', 'u', 'D', 'E', '0', '0', '"' };
    expect_invalid("lone high surrogate", lone_hi, (int64_t)sizeof lone_hi);
    expect_invalid("lone low surrogate", lone_lo, (int64_t)sizeof lone_lo);
    expect_invalid("high surrogate followed by non-low escape", hi_nonlow, (int64_t)sizeof hi_nonlow);
    expect_invalid("high surrogate followed by high surrogate", hi_hi, (int64_t)sizeof hi_hi);
    expect_valid("valid surrogate pair", pair, (int64_t)sizeof pair);

    QStr in = q_str_new((const char *)pair, (int64_t)sizeof pair);
    QStr err = NULL;
    QJson *j = q_json_try_parse(in, &err);
    if (!j) {
        fail("valid surrogate pair parse");
    } else {
        QStr out = q_json_stringify(j, false);
        static const unsigned char utf8[] = { '"', 0xF0, 0x9F, 0x98, 0x80, '"' };
        expect_bytes_eq("surrogate pair decodes to UTF-8", (const unsigned char *)out->data,
                        out->len, utf8, 6);
        /* And the emitted UTF-8 must validate and re-parse unchanged. */
        if (!q_json_is_valid(out)) fail("surrogate pair stringify revalidates");
        QJson *j2 = q_json_try_parse(out, NULL);
        if (!j2) fail("surrogate pair stringify reparses");
        else q_json_release(j2);
        q_str_release(out);
        q_json_release(j);
    }
    if (err) q_str_release(err);
    q_str_release(in);
}

static void test_serializer_never_emits_invalid_bytes(void) {
    static const unsigned char bad[] = { 'A', 0xFF, 'B', 0xC0, 0x80, 'C' };
    QStr s = q_str_new((const char *)bad, (int64_t)sizeof bad);
    QJson *j = q_json_strv(q_str_retain(s));
    QStr out = q_json_stringify(j, false);
    if (!q_json_is_valid(out)) fail("stringify of invalid bytes must be valid JSON");
    for (int64_t i = 0; i < out->len; i++) {
        if ((unsigned char)out->data[i] >= 0x80) {
            fail("stringify re-emitted non-ASCII byte for invalid input");
            break;
        }
    }
    QStr err = NULL;
    QJson *j2 = q_json_try_parse(out, &err);
    if (!j2) fail("stringify of invalid bytes must reparse");
    else q_json_release(j2);
    if (err) q_str_release(err);
    q_str_release(out);
    q_json_release(j);
    q_str_release(s);
}

int main(void) {
    test_valid_multibyte();
    test_invalid_utf8_bytes();
    test_surrogates();
    test_serializer_never_emits_invalid_bytes();
    if (failures) {
        fprintf(stderr, "%d unicode JSON test(s) failed\n", failures);
        return 1;
    }
    puts("json unicode tests ok");
    return 0;
}

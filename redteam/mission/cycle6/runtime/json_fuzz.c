/* Cycle 6 JSON parser/validator differential fuzz harness.
   Checks:
   - q_json_is_valid is a grammar/Unicode superset of q_json_try_parse
     acceptance (parser may reject semantic limits such as number range).
   - stringify(parse(x)) is valid JSON and reparses (when parse succeeds).
   - no sanitizer errors for malformed bytes, escapes, depth, numbers.
*/
#include "quill_rt.h"
#include <stdio.h>
#include <string.h>
#include <stdint.h>

static uint64_t rng_state = 0x9e3779b97f4a7c15ULL;
static uint64_t rng_next(void) {
    uint64_t x = rng_state;
    x ^= x << 13; x ^= x >> 7; x ^= x << 17;
    rng_state = x;
    return x;
}

static int failures = 0;

static void check_input(const unsigned char *bytes, int64_t len, const char *label) {
    QStr s = q_str_new((const char *)bytes, len);
    bool valid = q_json_is_valid(s);
    QStr err = NULL;
    QJson *j = q_json_try_parse(s, &err);
    if (j) {
        if (!valid) {
            fprintf(stderr, "FAIL %s: parser accepted but validator rejected\n", label);
            failures++;
        }
        QStr out = q_json_stringify(j, false);
        if (!q_json_is_valid(out)) {
            fprintf(stderr, "FAIL %s: stringify output invalid\n", label);
            failures++;
        }
        QStr err2 = NULL;
        QJson *j2 = q_json_try_parse(out, &err2);
        if (!j2) {
            fprintf(stderr, "FAIL %s: stringify output failed to reparse: %s\n", label,
                    err2 ? err2->data : "?");
            failures++;
        } else {
            q_json_release(j2);
        }
        if (err2) q_str_release(err2);
        QStr pretty = q_json_stringify(j, true);
        if (!q_json_is_valid(pretty)) {
            fprintf(stderr, "FAIL %s: pretty stringify output invalid\n", label);
            failures++;
        }
        q_str_release(pretty);
        q_str_release(out);
        q_json_release(j);
    } else {
        if (valid) {
            /* Grammatically valid but semantically rejected: allowed for
               numbers out of range, over-long numbers, and depth. */
            if (!strstr(err ? err->data : "", "nesting too deep") &&
                !strstr(err ? err->data : "", "out of range") &&
                !strstr(err ? err->data : "", "number too long")) {
                fprintf(stderr, "FAIL %s: validator accepted but parser rejected: %s\n",
                        label, err ? err->data : "?");
                failures++;
            }
        }
        if (!err) {
            fprintf(stderr, "FAIL %s: parser failure with NULL error\n", label);
            failures++;
        }
    }
    if (err) q_str_release(err);
    q_str_release(s);
}

int main(void) {
    /* Curated edge cases. */
    static const char *corpus[] = {
        "null", "true", "false", "0", "-0", "1", "-1",
        "9223372036854775807", "-9223372036854775808",
        "9223372036854775808", "-9223372036854775809",
        "1.0", "-0.0", "1e308", "1e309", "1e-400", "01", "-01",
        "1.", ".1", "1e", "1e+", "1e-", "+1", "--1",
        "\"\"", "\"\\u0000\"", "\"\\uD83D\\uDE00\"", "\"\\uD800\"",
        "\"\\uDC00\"", "\"\\uD800\\u0041\"", "\"\\uD800\\uD800\"",
        "\"\\uD800x\"", "\"\\uD800\\u\"", "\"\\uD800\\uDE0\"",
        "\"\\ud83d\\ude00\"", "\"\\uD83D\\UDE00\"",
        "\"a\\u0000b\"", "\"a\\tb\\n\\r\\b\\f\\/\\\\\\\"\"",
        "\"\\x\"", "\"\\\"", "\"unterminated", "\"\t\"",
        "[]", "{}", "[1,2,3]", "{\"a\":1,\"a\":2}",
        "{\"a\":1,}", "[1,]", "{\"a\":1 \"b\":2}",
        "{\"a\":[1,{\"b\":null}]}",
        "{\"\":0}", "{\"\\u0000\":1}",
        "[truefalse]", "[true false]", "truex", "nul",
        "[1]x", " /*x*/ 1", "\xef\xbb\xbf" "1",
        "\"a\x80" "b\"", "\"a\xc0\x80" "b\"", "\"a\xed\xa0\x80" "b\"",
        "\"a\xf4\x90\x80\x80" "b\"", "\"a\xf0\x9f\x98\x80" "b\"",
        "[\"\\uD83D\\uDE00\",\"" "\xd8\x83\xdd\xe0" "\"]",
        NULL
    };
    for (size_t i = 0; corpus[i]; i++) {
        char label[32];
        snprintf(label, sizeof label, "corpus[%zu]", i);
        check_input((const unsigned char *)corpus[i], (int64_t)strlen(corpus[i]), label);
    }

    /* Depth boundary. */
    for (int depth = 398; depth <= 402; depth++) {
        int n = depth * 2 + 1;
        char *buf = (char *)malloc((size_t)n + 1);
        for (int i = 0; i < depth; i++) { buf[i] = '['; buf[n - 1 - i] = ']'; }
        buf[depth] = '0';
        buf[n] = 0;
        char label[32];
        snprintf(label, sizeof label, "depth[%d]", depth);
        check_input((const unsigned char *)buf, n, label);
        free(buf);
    }

    /* Structured random JSON-ish bytes. */
    static const char alphabet[] =
        "{}[],:\"\\/+-eE.0123456789truefalsn \t\r\n"
        "\x00\x01\x1f\x7f\x80\xc0\xc3\xdf\xe0\xed\xf0\xf4\xff";
    for (uint64_t iter = 0; iter < 200000; iter++) {
        unsigned char buf[96];
        uint64_t r = rng_next();
        int len = (int)(r % 80) + 1;
        for (int i = 0; i < len; i++) {
            uint64_t x = rng_next();
            if ((x & 7) == 0) {
                buf[i] = (unsigned char)(x >> 8);
            } else {
                buf[i] = (unsigned char)alphabet[(x >> 8) % (sizeof(alphabet) - 1)];
            }
        }
        char label[32];
        snprintf(label, sizeof label, "rand[%llu]", (unsigned long long)iter);
        check_input(buf, len, label);
        if (failures > 20) break;
    }

    /* Random valid-ish values built from small grammar. */
    for (uint64_t iter = 0; iter < 50000; iter++) {
        unsigned char buf[128];
        int len = 0;
        uint64_t x = rng_next();
        switch (x % 8) {
            case 0: len = snprintf((char *)buf, sizeof buf, "\"%s\"",
                                   (x & 1) ? "\\uD83D\\uDE00" : "plain"); break;
            case 1: len = snprintf((char *)buf, sizeof buf, "%lld",
                                   (long long)(rng_next() % 2000000) - 1000000); break;
            case 2: len = snprintf((char *)buf, sizeof buf, "[%s]",
                                   (x & 1) ? "1,true,null,\"x\"" : ""); break;
            case 3: len = snprintf((char *)buf, sizeof buf, "{\"a\":%lld,\"b\":[true,false]}",
                                   (long long)(rng_next() % 100)); break;
            case 4: len = snprintf((char *)buf, sizeof buf, "\"a\\u0000b\""); break;
            case 5: len = snprintf((char *)buf, sizeof buf, "%s", "1e-400"); break;
            case 6: len = snprintf((char *)buf, sizeof buf, "[[[[[[[[[[0]]]]]]]]]]"); break;
            default: len = snprintf((char *)buf, sizeof buf, "{\"\":\"\"}"); break;
        }
        char label[32];
        snprintf(label, sizeof label, "gen[%llu]", (unsigned long long)iter);
        check_input(buf, len, label);
        if (failures > 20) break;
    }

    if (failures) {
        fprintf(stderr, "json fuzz: %d failure(s)\n", failures);
        return 1;
    }
    puts("json fuzz ok");
    return 0;
}

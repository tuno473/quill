/*
 * Concurrent HTTP server (C11 / POSIX, pthreads).
 *
 * Build: gcc -O3 -DNDEBUG -pthread server.c -o server
 * Usage: ./server [port]            (default port: 8080)
 *
 * Four worker threads share one listening socket and accept connections in a
 * loop. A single request is read per connection; every response carries
 * "Connection: close" and the connection is closed afterwards.
 * Limits: request headers <= 8192 bytes, body (Content-Length) <= 8192 bytes.
 */
#define _POSIX_C_SOURCE 200809L

#include <arpa/inet.h>
#include <ctype.h>
#include <errno.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>

#define WORKERS 4
#define MAX_HEADER 8192
#define MAX_BODY 8192
#define JSON_MAX_DEPTH 400
#define READ_TIMEOUT_SECONDS 5

static int g_listen_fd = -1;

/* ------------------------------------------------------------------ */
/* Minimal strict RFC 8259 JSON validator (json-c is not required).    */
/* ------------------------------------------------------------------ */

typedef struct {
    const unsigned char *p;
    const unsigned char *end;
    int depth;
} json_cursor;

static void json_skip_ws(json_cursor *c)
{
    while (c->p < c->end) {
        unsigned char ch = *c->p;
        if (ch == ' ' || ch == '\t' || ch == '\r' || ch == '\n')
            c->p++;
        else
            break;
    }
}

static int json_parse_value(json_cursor *c);

static int json_hex4(const unsigned char *p, size_t avail, unsigned int *out)
{
    if (avail < 4)
        return 0;
    unsigned int v = 0;
    for (int i = 0; i < 4; i++) {
        unsigned char ch = p[i];
        unsigned int d;
        if (ch >= '0' && ch <= '9')
            d = (unsigned int)(ch - '0');
        else if (ch >= 'a' && ch <= 'f')
            d = (unsigned int)(ch - 'a' + 10);
        else if (ch >= 'A' && ch <= 'F')
            d = (unsigned int)(ch - 'A' + 10);
        else
            return 0;
        v = (v << 4) | d;
    }
    *out = v;
    return 1;
}

/* Length of a valid UTF-8 sequence starting at p, or 0 if invalid. Rejects
   overlong encodings, surrogates and code points above U+10FFFF. */
static size_t json_utf8_seq_len(const unsigned char *p, size_t avail)
{
    if (avail == 0)
        return 0;
    unsigned char b0 = p[0];
    if (b0 < 0x80)
        return 1;
    size_t need;
    unsigned char lo = 0x80, hi = 0xBF;
    if (b0 >= 0xC2 && b0 <= 0xDF) {
        need = 2;
    } else if (b0 >= 0xE0 && b0 <= 0xEF) {
        need = 3;
        if (b0 == 0xE0)
            lo = 0xA0;
        else if (b0 == 0xED)
            hi = 0x9F;
    } else if (b0 >= 0xF0 && b0 <= 0xF4) {
        need = 4;
        if (b0 == 0xF0)
            lo = 0x90;
        else if (b0 == 0xF4)
            hi = 0x8F;
    } else {
        return 0;
    }
    if (avail < need)
        return 0;
    if (p[1] < lo || p[1] > hi)
        return 0;
    for (size_t i = 2; i < need; i++) {
        if (p[i] < 0x80 || p[i] > 0xBF)
            return 0;
    }
    return need;
}

static int json_parse_string(json_cursor *c)
{
    if (c->p >= c->end || *c->p != '"')
        return 0;
    c->p++;
    while (c->p < c->end) {
        unsigned char ch = *c->p;
        if (ch == '"') {
            c->p++;
            return 1;
        }
        if (ch < 0x20)
            return 0;
        if (ch == '\\') {
            c->p++;
            if (c->p >= c->end)
                return 0;
            unsigned char esc = *c->p++;
            switch (esc) {
            case '"':
            case '\\':
            case '/':
            case 'b':
            case 'f':
            case 'n':
            case 'r':
            case 't':
                break;
            case 'u': {
                unsigned int u = 0;
                if (!json_hex4(c->p, (size_t)(c->end - c->p), &u))
                    return 0;
                c->p += 4;
                if (u >= 0xD800 && u <= 0xDBFF) {
                    /* High surrogate must be followed by a low surrogate escape. */
                    if (c->end - c->p < 6 || c->p[0] != '\\' || c->p[1] != 'u')
                        return 0;
                    unsigned int low = 0;
                    if (!json_hex4(c->p + 2, (size_t)(c->end - (c->p + 2)), &low))
                        return 0;
                    if (low < 0xDC00 || low > 0xDFFF)
                        return 0;
                    c->p += 6;
                } else if (u >= 0xDC00 && u <= 0xDFFF) {
                    return 0; /* lone low surrogate */
                }
                break;
            }
            default:
                return 0;
            }
        } else if (ch < 0x80) {
            c->p++;
        } else {
            size_t n = json_utf8_seq_len(c->p, (size_t)(c->end - c->p));
            if (n == 0)
                return 0;
            c->p += n;
        }
    }
    return 0;
}

static int json_parse_number(json_cursor *c)
{
    if (c->p < c->end && *c->p == '-')
        c->p++;
    if (c->p >= c->end)
        return 0;
    if (*c->p == '0') {
        c->p++;
    } else if (*c->p >= '1' && *c->p <= '9') {
        c->p++;
        while (c->p < c->end && *c->p >= '0' && *c->p <= '9')
            c->p++;
    } else {
        return 0;
    }
    if (c->p < c->end && *c->p == '.') {
        c->p++;
        if (c->p >= c->end || *c->p < '0' || *c->p > '9')
            return 0;
        while (c->p < c->end && *c->p >= '0' && *c->p <= '9')
            c->p++;
    }
    if (c->p < c->end && (*c->p == 'e' || *c->p == 'E')) {
        c->p++;
        if (c->p < c->end && (*c->p == '+' || *c->p == '-'))
            c->p++;
        if (c->p >= c->end || *c->p < '0' || *c->p > '9')
            return 0;
        while (c->p < c->end && *c->p >= '0' && *c->p <= '9')
            c->p++;
    }
    return 1;
}

static int json_parse_array(json_cursor *c)
{
    if (c->depth >= JSON_MAX_DEPTH)
        return 0;
    c->depth++;
    c->p++; /* '[' */
    json_skip_ws(c);
    if (c->p < c->end && *c->p == ']') {
        c->p++;
        c->depth--;
        return 1;
    }
    for (;;) {
        if (!json_parse_value(c))
            return 0;
        json_skip_ws(c);
        if (c->p >= c->end)
            return 0;
        if (*c->p == ',') {
            c->p++;
            json_skip_ws(c);
            continue;
        }
        if (*c->p == ']') {
            c->p++;
            c->depth--;
            return 1;
        }
        return 0;
    }
}

static int json_parse_object(json_cursor *c)
{
    if (c->depth >= JSON_MAX_DEPTH)
        return 0;
    c->depth++;
    c->p++; /* '{' */
    json_skip_ws(c);
    if (c->p < c->end && *c->p == '}') {
        c->p++;
        c->depth--;
        return 1;
    }
    for (;;) {
        if (!json_parse_string(c))
            return 0;
        json_skip_ws(c);
        if (c->p >= c->end || *c->p != ':')
            return 0;
        c->p++;
        json_skip_ws(c);
        if (!json_parse_value(c))
            return 0;
        json_skip_ws(c);
        if (c->p >= c->end)
            return 0;
        if (*c->p == ',') {
            c->p++;
            json_skip_ws(c);
            continue;
        }
        if (*c->p == '}') {
            c->p++;
            c->depth--;
            return 1;
        }
        return 0;
    }
}

static int json_parse_value(json_cursor *c)
{
    json_skip_ws(c);
    if (c->p >= c->end)
        return 0;
    switch (*c->p) {
    case '{':
        return json_parse_object(c);
    case '[':
        return json_parse_array(c);
    case '"':
        return json_parse_string(c);
    case 't':
        if (c->end - c->p >= 4 && memcmp(c->p, "true", 4) == 0) {
            c->p += 4;
            return 1;
        }
        return 0;
    case 'f':
        if (c->end - c->p >= 5 && memcmp(c->p, "false", 5) == 0) {
            c->p += 5;
            return 1;
        }
        return 0;
    case 'n':
        if (c->end - c->p >= 4 && memcmp(c->p, "null", 4) == 0) {
            c->p += 4;
            return 1;
        }
        return 0;
    default:
        return json_parse_number(c);
    }
}

static int json_is_valid(const unsigned char *data, size_t len)
{
    json_cursor c;
    c.p = data;
    c.end = data + len;
    c.depth = 0;
    json_skip_ws(&c);
    if (c.p >= c.end)
        return 0;
    if (!json_parse_value(&c))
        return 0;
    json_skip_ws(&c);
    return c.p == c.end;
}

/* ------------------------------------------------------------------ */
/* HTTP helpers                                                        */
/* ------------------------------------------------------------------ */

static int ascii_casecmp_n(const char *a, size_t alen, const char *b)
{
    size_t blen = strlen(b);
    if (alen != blen)
        return -1;
    for (size_t i = 0; i < alen; i++) {
        unsigned char ca = (unsigned char)a[i];
        unsigned char cb = (unsigned char)b[i];
        if (ca >= 'A' && ca <= 'Z')
            ca = (unsigned char)(ca - 'A' + 'a');
        if (cb >= 'A' && cb <= 'Z')
            cb = (unsigned char)(cb - 'A' + 'a');
        if (ca != cb)
            return -1;
    }
    return 0;
}

static int is_tchar(unsigned char ch)
{
    if ((ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') ||
        (ch >= '0' && ch <= '9'))
        return 1;
    switch (ch) {
    case '!':
    case '#':
    case '$':
    case '%':
    case '&':
    case '\'':
    case '*':
    case '+':
    case '-':
    case '.':
    case '^':
    case '_':
    case '`':
    case '|':
    case '~':
        return 1;
    default:
        return 0;
    }
}

static void send_all(int fd, const char *data, size_t len)
{
    size_t sent = 0;
    while (sent < len) {
        ssize_t n = send(fd, data + sent, len - sent, MSG_NOSIGNAL);
        if (n < 0) {
            if (errno == EINTR)
                continue;
            return;
        }
        if (n == 0)
            return;
        sent += (size_t)n;
    }
}

static void send_response(int fd, int code, const char *reason, const char *type,
                          const char *body, size_t body_len)
{
    char header[512];
    int hlen = snprintf(header, sizeof(header),
                        "HTTP/1.1 %d %s\r\n"
                        "Content-Type: %s\r\n"
                        "Content-Length: %zu\r\n"
                        "Connection: close\r\n"
                        "\r\n",
                        code, reason, type, body_len);
    if (hlen < 0)
        return;
    if ((size_t)hlen >= sizeof(header))
        hlen = (int)(sizeof(header) - 1);
    send_all(fd, header, (size_t)hlen);
    if (body_len > 0)
        send_all(fd, body, body_len);
}

static void send_json_error(int fd, int code, const char *reason, const char *json)
{
    send_response(fd, code, reason, "application/json", json, strlen(json));
}

/* Locate the first "\r\n\r\n"; returns the index of its first byte or -1. */
static ssize_t find_header_end(const char *buf, size_t len)
{
    if (len < 4)
        return -1;
    for (size_t i = 0; i + 3 < len; i++) {
        if (buf[i] == '\r' && buf[i + 1] == '\n' && buf[i + 2] == '\r' &&
            buf[i + 3] == '\n')
            return (ssize_t)i;
    }
    return -1;
}

static int has_bare_lf_pair(const char *buf, size_t len)
{
    for (size_t i = 0; i + 1 < len; i++) {
        if (buf[i] == '\n' && buf[i + 1] == '\n')
            return 1;
    }
    return 0;
}

typedef enum {
    REQ_OK = 0,
    REQ_BAD = 1,
    REQ_TOO_LARGE = 2,
    REQ_NOT_IMPLEMENTED = 3
} req_status;

typedef struct {
    const char *method;
    size_t method_len;
    const char *path;
    size_t content_length;
} http_request;

/*
 * Parse the request line and headers. "hdr" is a mutable NUL-terminated copy
 * of header_len bytes that end with "\r\n\r\n" (the NUL is after those bytes).
 */
static req_status parse_request(char *hdr, size_t header_len, http_request *req)
{
    memset(req, 0, sizeof(*req));

    if (header_len < 4 || memchr(hdr, '\0', header_len) != NULL)
        return REQ_BAD;

    char *line_end = strstr(hdr, "\r\n");
    if (line_end == NULL || line_end == hdr)
        return REQ_BAD;

    /* METHOD SP PATH SP HTTP/1.x with no extra spaces. */
    char *sp1 = memchr(hdr, ' ', (size_t)(line_end - hdr));
    if (sp1 == NULL || sp1 == hdr)
        return REQ_BAD;
    char *sp2 = memchr(sp1 + 1, ' ', (size_t)(line_end - (sp1 + 1)));
    if (sp2 == NULL || sp2 == sp1 + 1)
        return REQ_BAD;
    if (memchr(sp2 + 1, ' ', (size_t)(line_end - (sp2 + 1))) != NULL)
        return REQ_BAD;

    size_t method_len = (size_t)(sp1 - hdr);
    for (size_t i = 0; i < method_len; i++) {
        if (!is_tchar((unsigned char)hdr[i]))
            return REQ_BAD;
    }

    size_t target_len = (size_t)(sp2 - (sp1 + 1));
    if (target_len == 0 || sp1[1] != '/')
        return REQ_BAD;
    for (size_t i = 0; i < target_len; i++) {
        unsigned char ch = (unsigned char)sp1[1 + i];
        if (ch <= 0x20 || ch >= 0x7f)
            return REQ_BAD;
    }

    size_t version_len = (size_t)(line_end - (sp2 + 1));
    if (version_len != 8 || memcmp(sp2 + 1, "HTTP/1.", 7) != 0 ||
        (sp2[8] != '0' && sp2[8] != '1'))
        return REQ_BAD;

    *sp1 = '\0';
    *sp2 = '\0';
    req->method = hdr;
    req->method_len = method_len;
    req->path = sp1 + 1;

    int saw_content_length = 0;
    int saw_transfer_encoding = 0;
    int te_empty = 0;
    int te_non_identity = 0;
    int content_too_large = 0;
    char *cur = line_end + 2;
    for (;;) {
        char *le = strstr(cur, "\r\n");
        if (le == NULL)
            return REQ_BAD;
        if (le == cur)
            break; /* empty line: end of headers */

        char *colon = memchr(cur, ':', (size_t)(le - cur));
        if (colon == NULL || colon == cur)
            return REQ_BAD;
        for (char *p = cur; p < colon; p++) {
            if (!is_tchar((unsigned char)*p))
                return REQ_BAD;
        }

        char *val = colon + 1;
        char *vend = le;
        for (char *p = cur; p < le; p++) {
            unsigned char ch = (unsigned char)*p;
            if (ch == '\r' || ch == '\n' || ch == '\0' || ch == 0x7f)
                return REQ_BAD;
        }
        for (char *p = val; p < vend; p++) {
            unsigned char ch = (unsigned char)*p;
            if (ch < 0x20 && ch != '\t')
                return REQ_BAD;
        }
        while (val < vend && (*val == ' ' || *val == '\t'))
            val++;
        while (vend > val && (vend[-1] == ' ' || vend[-1] == '\t'))
            vend--;

        if (ascii_casecmp_n(cur, (size_t)(colon - cur), "transfer-encoding") == 0) {
            if (saw_transfer_encoding)
                return REQ_BAD;
            saw_transfer_encoding = 1;
            size_t vlen = (size_t)(vend - val);
            if (vlen == 0)
                te_empty = 1;
            else if (!(vlen == 8 && ascii_casecmp_n(val, vlen, "identity") == 0))
                te_non_identity = 1;
        }
        if (ascii_casecmp_n(cur, (size_t)(colon - cur), "content-length") == 0) {
            if (saw_content_length)
                return REQ_BAD;
            saw_content_length = 1;
            if (val == vend)
                return REQ_BAD;
            size_t value = 0;
            int over = 0;
            for (char *p = val; p < vend; p++) {
                if (*p < '0' || *p > '9')
                    return REQ_BAD;
                size_t digit = (size_t)(*p - '0');
                if (!over) {
                    if (value > (MAX_BODY - digit) / 10)
                        over = 1;
                    else
                        value = value * 10 + digit;
                }
            }
            if (over)
                content_too_large = 1;
            else
                req->content_length = value;
        }
        cur = le + 2;
    }

    /* Transfer-Encoding must never accompany Content-Length: a proxy could
       frame the body differently from this server (request smuggling). */
    if (saw_transfer_encoding && saw_content_length)
        return REQ_BAD;
    if (saw_transfer_encoding) {
        if (te_empty)
            return REQ_BAD;
        if (te_non_identity)
            return REQ_NOT_IMPLEMENTED;
    }
    /* Size limits are applied only after all syntax/framing checks so malformed
       requests consistently get 400 even when Content-Length is huge. */
    if (content_too_large || req->content_length > MAX_BODY)
        return REQ_TOO_LARGE;

    return REQ_OK;
}

static int method_is(const http_request *req, const char *name)
{
    size_t n = strlen(name);
    return req->method_len == n && memcmp(req->method, name, n) == 0;
}

/* Routes match the request target exactly (any query string makes it unknown). */
static int path_is(const char *path, const char *route)
{
    return strcmp(path, route) == 0;
}

static void route_request(int fd, const http_request *req, const unsigned char *body,
                          size_t body_len)
{
    const char *path = req->path;
    int is_get = method_is(req, "GET");
    int is_post = method_is(req, "POST");

    if (path_is(path, "/health")) {
        if (!is_get) {
            send_json_error(fd, 405, "Method Not Allowed",
                            "{\"error\":\"method not allowed\"}\n");
            return;
        }
        const char *b = "{\"status\":\"ok\"}\n";
        send_response(fd, 200, "OK", "application/json", b, strlen(b));
        return;
    }
    if (path_is(path, "/json")) {
        if (!is_get) {
            send_json_error(fd, 405, "Method Not Allowed",
                            "{\"error\":\"method not allowed\"}\n");
            return;
        }
        const char *b = "{\"ok\":true,\"service\":\"http-server\"}\n";
        send_response(fd, 200, "OK", "application/json", b, strlen(b));
        return;
    }
    if (path_is(path, "/hello")) {
        if (!is_get) {
            send_json_error(fd, 405, "Method Not Allowed",
                            "{\"error\":\"method not allowed\"}\n");
            return;
        }
        const char *b = "hello\n";
        send_response(fd, 200, "OK", "text/plain", b, strlen(b));
        return;
    }
    if (path_is(path, "/echo")) {
        if (!is_post) {
            send_json_error(fd, 405, "Method Not Allowed",
                            "{\"error\":\"method not allowed\"}\n");
            return;
        }
        if (!json_is_valid(body, body_len)) {
            send_json_error(fd, 400, "Bad Request",
                            "{\"error\":\"invalid json\"}\n");
            return;
        }
        send_response(fd, 200, "OK", "application/json", (const char *)body,
                      body_len);
        return;
    }

    send_json_error(fd, 404, "Not Found", "{\"error\":\"not found\"}\n");
}

#define READ_DEADLINE_MS 2000

static int64_t now_ms(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

/* Returns bytes read, 0 on EOF, -1 on error, -2 on deadline expiry. The
   SO_RCVTIMEO alone bounds only a single recv, so a peer trickling one byte
   at a time could hold a worker forever. */
static ssize_t recv_deadline(int fd, void *buf, size_t len, int64_t deadline)
{
    for (;;) {
        int64_t remaining = deadline - now_ms();
        if (remaining <= 0)
            return -2;
        struct pollfd pfd;
        pfd.fd = fd;
        pfd.events = POLLIN;
        pfd.revents = 0;
        int pr = poll(&pfd, 1, (int)remaining);
        if (pr < 0) {
            if (errno == EINTR)
                continue;
            return -1;
        }
        if (pr == 0)
            return -2;
        ssize_t n = recv(fd, buf, len, 0);
        if (n < 0) {
            if (errno == EINTR)
                continue;
            return -1;
        }
        return n;
    }
}

static void handle_client(int fd)
{
    char buf[MAX_HEADER];
    char hdr[MAX_HEADER + 1];
    unsigned char body[MAX_BODY + 1];

    size_t used = 0;
    ssize_t hpos = -1;
    int64_t deadline = now_ms() + READ_DEADLINE_MS;
    while (used < MAX_HEADER) {
        ssize_t n = recv_deadline(fd, buf + used, MAX_HEADER - used, deadline);
        if (n == -2) {
            send_json_error(fd, 408, "Request Timeout", "{\"error\":\"request timeout\"}\n");
            return;
        }
        if (n < 0) {
            /* Socket error: reject like a truncated request. */
            send_json_error(fd, 400, "Bad Request", "{\"error\":\"bad request\"}\n");
            return;
        }
        if (n == 0)
            break;
        used += (size_t)n;
        hpos = find_header_end(buf, used);
        if (hpos >= 0)
            break;
        /* Headers terminated with bare LF are malformed; do not wait for more. */
        if (has_bare_lf_pair(buf, used)) {
            send_json_error(fd, 400, "Bad Request", "{\"error\":\"bad request\"}\n");
            return;
        }
    }

    if (hpos < 0) {
        if (used >= MAX_HEADER)
            send_json_error(fd, 413, "Payload Too Large",
                            "{\"error\":\"payload too large\"}\n");
        else
            send_json_error(fd, 400, "Bad Request",
                            "{\"error\":\"bad request\"}\n");
        return;
    }

    size_t header_len = (size_t)hpos + 4;
    memcpy(hdr, buf, header_len);
    hdr[header_len] = '\0';

    http_request req;
    req_status st = parse_request(hdr, header_len, &req);
    if (st == REQ_TOO_LARGE) {
        send_json_error(fd, 413, "Payload Too Large",
                        "{\"error\":\"payload too large\"}\n");
        return;
    }
    if (st == REQ_NOT_IMPLEMENTED) {
        send_json_error(fd, 501, "Not Implemented",
                        "{\"error\":\"transfer encoding not supported\"}\n");
        return;
    }
    if (st != REQ_OK) {
        send_json_error(fd, 400, "Bad Request", "{\"error\":\"bad request\"}\n");
        return;
    }

    size_t clen = req.content_length;
    size_t have = 0;
    size_t initial = used - header_len;
    if (initial > 0 && clen > 0) {
        size_t take = initial < clen ? initial : clen;
        memcpy(body, buf + header_len, take);
        have = take;
    }
    while (have < clen) {
        ssize_t n = recv_deadline(fd, body + have, clen - have, deadline);
        if (n == -2) {
            send_json_error(fd, 408, "Request Timeout", "{\"error\":\"request timeout\"}\n");
            return;
        }
        if (n < 0) {
            send_json_error(fd, 400, "Bad Request", "{\"error\":\"bad request\"}\n");
            return;
        }
        if (n == 0) {
            send_json_error(fd, 400, "Bad Request", "{\"error\":\"bad request\"}\n");
            return;
        }
        have += (size_t)n;
    }
    body[have] = '\0';

    route_request(fd, &req, body, have);
}

/*
 * Send FIN and briefly drain unread request bytes. Closing a socket that still
 * has unread data queued makes the kernel send RST, which can make clients
 * lose the response we just wrote (notably on 413 responses).
 */
static void finish_connection(int fd)
{
    shutdown(fd, SHUT_WR);
    char tmp[4096];
    int64_t deadline = now_ms() + 300;
    size_t drained = 0;
    while (drained < 1048576) {
        int64_t remaining = deadline - now_ms();
        if (remaining <= 0)
            break;
        struct pollfd pfd;
        pfd.fd = fd;
        pfd.events = POLLIN;
        pfd.revents = 0;
        int pr = poll(&pfd, 1, (int)remaining);
        if (pr <= 0)
            break;
        if (pfd.revents & (POLLERR | POLLNVAL))
            break;
        ssize_t n = recv(fd, tmp, sizeof(tmp), 0);
        if (n < 0) {
            if (errno == EINTR)
                continue;
            break;
        }
        if (n == 0)
            break;
        drained += (size_t)n;
    }
}

static void *worker_main(void *arg)
{
    (void)arg;
    for (;;) {
        int fd = accept(g_listen_fd, NULL, NULL);
        if (fd < 0) {
            if (errno == EINTR)
                continue;
            continue;
        }
        {
            int one = 1;
            struct timeval tv;
            tv.tv_sec = READ_TIMEOUT_SECONDS;
            tv.tv_usec = 0;
            setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one));
            setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
        }
        handle_client(fd);
        finish_connection(fd);
        close(fd);
    }
    return NULL;
}

static int parse_port(const char *s, int *out)
{
    if (s == NULL || *s == '\0')
        return 0;
    long value = 0;
    for (const char *p = s; *p; p++) {
        if (*p < '0' || *p > '9')
            return 0;
        value = value * 10 + (*p - '0');
        if (value > 65535)
            return 0;
    }
    if (value < 1)
        return 0;
    *out = (int)value;
    return 1;
}

int main(int argc, char **argv)
{
    int port = 8080;
    if (argc > 2) {
        fprintf(stderr, "usage: %s [port]\n", argv[0]);
        return 1;
    }
    if (argc == 2 && !parse_port(argv[1], &port)) {
        fprintf(stderr, "error: invalid port\n");
        return 1;
    }

    signal(SIGPIPE, SIG_IGN);

    int listen_fd = socket(AF_INET, SOCK_STREAM, 0);
    if (listen_fd < 0) {
        perror("socket");
        return 1;
    }

    int yes = 1;
    if (setsockopt(listen_fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes)) < 0) {
        perror("setsockopt");
        close(listen_fd);
        return 1;
    }

    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_ANY);
    addr.sin_port = htons((uint16_t)port);

    if (bind(listen_fd, (struct sockaddr *)&addr, sizeof(addr)) < 0) {
        perror("bind");
        close(listen_fd);
        return 1;
    }
    if (listen(listen_fd, SOMAXCONN) < 0) {
        perror("listen");
        close(listen_fd);
        return 1;
    }
    g_listen_fd = listen_fd;

    pthread_t threads[WORKERS];
    for (int i = 0; i < WORKERS; i++) {
        if (pthread_create(&threads[i], NULL, worker_main, NULL) != 0) {
            fprintf(stderr, "error: failed to create worker thread\n");
            close(listen_fd);
            return 1;
        }
    }
    for (int i = 0; i < WORKERS; i++)
        pthread_join(threads[i], NULL);

    close(listen_fd);
    return 0;
}
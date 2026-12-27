/* Minimal HTTP/1.1 load generator: one TCP connection per request (the
 * servers answer Connection: close). Reports throughput and latency
 * percentiles as JSON on stdout. Build: gcc -O2 -pthread loadgen.c -o loadgen */
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

#define MAX_SCEN 4
#define MAX_RESP 131072

typedef struct {
    char *req;
    size_t req_len;
    char *exp_body;
    size_t exp_len;
} Req;

static Req g_reqs[MAX_SCEN];
static int g_nreqs = 0;
static int g_port = 0;
static long g_total = 0, g_warm = 0;

typedef struct {
    int id;
    long count;
    int ok;
    int err;
    double *lat; /* microseconds */
} Worker;

static char *dup_bytes(const char *s, size_t n)
{
    char *p = malloc(n + 1);
    if (!p) { perror("malloc"); exit(2); }
    memcpy(p, s, n);
    p[n] = '\0';
    return p;
}

static void add_req(const char *method, const char *path,
                    const char *req_body, size_t req_body_len,
                    const char *exp_body, size_t exp_len)
{
    Req *r = &g_reqs[g_nreqs++];
    char head[512];
    int hl;
    if (req_body) {
        hl = snprintf(head, sizeof(head),
                      "%s %s HTTP/1.1\r\nHost: localhost\r\nContent-Length: %zu\r\n\r\n",
                      method, path, req_body_len);
    } else {
        hl = snprintf(head, sizeof(head),
                      "%s %s HTTP/1.1\r\nHost: localhost\r\n\r\n", method, path);
    }
    r->req_len = (size_t)hl + req_body_len;
    r->req = malloc(r->req_len);
    if (!r->req) { perror("malloc"); exit(2); }
    memcpy(r->req, head, (size_t)hl);
    if (req_body) memcpy(r->req + hl, req_body, req_body_len);
    r->exp_len = exp_len;
    r->exp_body = dup_bytes(exp_body, exp_len);
}

#define ADD_REQ(m, p, exp) do { \
        size_t _n = strlen(exp); \
        add_req((m), (p), NULL, 0, (exp), _n); \
    } while (0)

static void setup_scenario(const char *name)
{
    if (strcmp(name, "health") == 0) {
        ADD_REQ("GET", "/health", "{\"status\":\"ok\"}\n");
    } else if (strcmp(name, "json") == 0) {
        ADD_REQ("GET", "/json", "{\"ok\":true,\"service\":\"http-server\"}\n");
    } else if (strcmp(name, "hello") == 0) {
        ADD_REQ("GET", "/hello", "hello\n");
    } else if (strcmp(name, "echo_small") == 0) {
        const char *b = "{\"i\":1,\"s\":\"hello\"}";
        add_req("POST", "/echo", b, strlen(b), b, strlen(b));
    } else if (strcmp(name, "echo_4k") == 0) {
        size_t n = 4096;
        char *b = malloc(n + 1);
        memcpy(b, "{\"x\":\"", 6);
        memset(b + 6, 'a', n - 8);
        memcpy(b + n - 2, "\"}", 2);
        b[n] = '\0';
        add_req("POST", "/echo", b, n, b, n);
    } else if (strcmp(name, "mixed") == 0) {
        ADD_REQ("GET", "/health", "{\"status\":\"ok\"}\n");
        ADD_REQ("GET", "/json", "{\"ok\":true,\"service\":\"http-server\"}\n");
        ADD_REQ("GET", "/hello", "hello\n");
        const char *e = "{\"i\":1,\"s\":\"hello\"}";
        add_req("POST", "/echo", e, strlen(e), e, strlen(e));
    } else {
        fprintf(stderr, "unknown scenario %s\n", name);
        exit(2);
    }
}

static double now_us(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (double)ts.tv_sec * 1e6 + (double)ts.tv_nsec / 1e3;
}

/* 1 = valid response, 0 = error */
static int one_request(const Req *rq)
{
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return 0;
    int one = 1;
    setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one));
    struct timeval tv = { .tv_sec = 10, .tv_usec = 0 };
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
    setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));

    struct sockaddr_in sa;
    memset(&sa, 0, sizeof(sa));
    sa.sin_family = AF_INET;
    sa.sin_port = htons((uint16_t)g_port);
    sa.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (connect(fd, (struct sockaddr *)&sa, sizeof(sa)) != 0) {
        close(fd);
        return 0;
    }

    size_t off = 0;
    while (off < rq->req_len) {
        ssize_t w = send(fd, rq->req + off, rq->req_len - off, MSG_NOSIGNAL);
        if (w <= 0) { close(fd); return 0; }
        off += (size_t)w;
    }

    char buf[MAX_RESP];
    size_t got = 0;
    for (;;) {
        ssize_t r = recv(fd, buf + got, sizeof(buf) - 1 - got, 0);
        if (r < 0) {
            if (errno == EINTR) continue;
            close(fd);
            return 0;
        }
        if (r == 0) break;
        got += (size_t)r;
        if (got >= sizeof(buf) - 1) { close(fd); return 0; }
    }
    close(fd);
    buf[got] = '\0';
    if (got < 12 || strncmp(buf, "HTTP/1.1 200 OK\r\n", 17) != 0) return 0;
    char *sep = strstr(buf, "\r\n\r\n");
    if (!sep) return 0;
    size_t body_len = got - (size_t)(sep + 4 - buf);
    if (body_len != rq->exp_len) return 0;
    if (body_len && memcmp(sep + 4, rq->exp_body, body_len) != 0) return 0;
    return 1;
}

static void *worker_fn(void *arg)
{
    Worker *w = arg;
    for (long i = 0; i < w->count; i++) {
        const Req *rq = &g_reqs[(int)((i + w->id) % g_nreqs)];
        double t0 = now_us();
        int ok = one_request(rq);
        double t1 = now_us();
        w->lat[i] = t1 - t0;
        if (ok) w->ok++; else w->err++;
    }
    return NULL;
}

static int cmp_double(const void *a, const void *b)
{
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

int main(int argc, char **argv)
{
    if (argc != 6) {
        fprintf(stderr, "usage: loadgen PORT SCENARIO CONCURRENCY TOTAL WARMUP\n");
        return 2;
    }
    g_port = atoi(argv[1]);
    const char *scen = argv[2];
    int conc = atoi(argv[3]);
    g_total = atol(argv[4]);
    g_warm = atol(argv[5]);
    if (conc < 1 || conc > 256 || g_total < 1) {
        fprintf(stderr, "bad arguments\n");
        return 2;
    }
    setup_scenario(scen);

    /* warmup (sequential, not measured) */
    for (long i = 0; i < g_warm; i++) {
        if (!one_request(&g_reqs[(int)(i % g_nreqs)])) {
            fprintf(stderr, "warmup request failed\n");
            return 3;
        }
    }

    pthread_t *th = calloc((size_t)conc, sizeof(*th));
    Worker *ws = calloc((size_t)conc, sizeof(*ws));
    if (!th || !ws) { perror("calloc"); return 2; }
    long base = g_total / conc, rem = g_total % conc;
    for (int i = 0; i < conc; i++) {
        ws[i].id = i;
        ws[i].count = base + (i < rem ? 1 : 0);
        ws[i].lat = malloc(sizeof(double) * (size_t)ws[i].count);
        if (!ws[i].lat) { perror("malloc"); return 2; }
    }

    double t0 = now_us();
    for (int i = 0; i < conc; i++) {
        if (pthread_create(&th[i], NULL, worker_fn, &ws[i]) != 0) {
            fprintf(stderr, "pthread_create failed\n");
            return 2;
        }
    }
    long ok = 0, err = 0;
    size_t n = 0;
    double *all = malloc(sizeof(double) * (size_t)g_total);
    if (!all) { perror("malloc"); return 2; }
    for (int i = 0; i < conc; i++) {
        pthread_join(th[i], NULL);
        ok += ws[i].ok;
        err += ws[i].err;
        for (long j = 0; j < ws[i].count; j++) all[n++] = ws[i].lat[j];
    }
    double t1 = now_us();
    double dur_s = (t1 - t0) / 1e6;

    qsort(all, n, sizeof(double), cmp_double);
    double sum = 0;
    for (size_t i = 0; i < n; i++) sum += all[i];
    double mean = n ? sum / (double)n : 0;
    double p50 = all[(size_t)(0.50 * (double)(n - 1) + 0.5)];
    double p95 = all[(size_t)(0.95 * (double)(n - 1) + 0.5)];
    double p99 = all[(size_t)(0.99 * (double)(n - 1) + 0.5)];

    printf("{\"ok\":%ld,\"errors\":%ld,\"total\":%ld,\"concurrency\":%d,"
           "\"duration_s\":%.6f,\"rps\":%.1f,"
           "\"min_ms\":%.4f,\"mean_ms\":%.4f,\"p50_ms\":%.4f,"
           "\"p95_ms\":%.4f,\"p99_ms\":%.4f,\"max_ms\":%.4f}\n",
           ok, err, g_total, conc, dur_s, dur_s > 0 ? (double)g_total / dur_s : 0.0,
           all[0] / 1000.0, mean / 1000.0, p50 / 1000.0,
           p95 / 1000.0, p99 / 1000.0, all[n - 1] / 1000.0);
    return (err == 0) ? 0 : 1;
}

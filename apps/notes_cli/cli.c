/*
 * tasks - task manager CLI (C11, json-c).
 *
 * Build: gcc -O3 -DNDEBUG cli.c -ljson-c -o tasks
 * Usage: tasks [--file PATH] [--config PATH] <command> [args]
 *
 * Global options --file and --config MUST appear before the command.
 * Commands:
 *   add <title> [--priority N] [--tag T]
 *   list [--pending] [--json]
 *   done <id>
 *   remove <id>
 *   stats
 *   validate
 *   export <path>
 *
 * Config precedence: --config PATH, else env TASKS_CONFIG, else
 * ./tasks.config.json if it exists, else built-in defaults.
 * Exit codes: 1 usage/validation error, 2 I/O error or missing file for
 * validate/export, 3 invalid JSON/schema/config, 4 task not found.
 */
#define _POSIX_C_SOURCE 200809L

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <json-c/json.h>
#include <limits.h>
#include <math.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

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


#define EXIT_USAGE 1
#define EXIT_IO 2
#define EXIT_INVALID 3
#define EXIT_NOT_FOUND 4

typedef struct {
    char *file;
    int default_priority;
    int max_title;
} Config;

typedef struct {
    int64_t id;
    char *title;
    size_t title_len;
    int priority;
    int done;
    char *tag;
    size_t tag_len;
} Task;

typedef struct {
    Task *items;
    size_t n;
    size_t cap;
} TaskList;

/* ------------------------------------------------------------------ */
/* Error handling                                                      */
/* ------------------------------------------------------------------ */

static void die(int code, const char *fmt, ...)
{
    va_list ap;
    fputs("error: ", stderr);
    va_start(ap, fmt);
    vfprintf(stderr, fmt, ap);
    va_end(ap);
    fputc('\n', stderr);
    exit(code);
}

/* ------------------------------------------------------------------ */
/* File and JSON helpers                                               */
/* ------------------------------------------------------------------ */

/* Returns 0 on success, 1 if the file does not exist, 2 on any other error. */
static int read_entire_file(const char *path, char **out, size_t *out_len)
{
    FILE *f = fopen(path, "rb");
    if (f == NULL)
        return errno == ENOENT ? 1 : 2;

    size_t cap = 4096;
    size_t len = 0;
    char *buf = malloc(cap);
    if (buf == NULL) {
        fclose(f);
        return 2;
    }

    for (;;) {
        if (len == cap) {
            if (cap > SIZE_MAX / 2 - 1) {
                free(buf);
                fclose(f);
                return 2;
            }
            size_t ncap = cap * 2;
            char *nbuf = realloc(buf, ncap);
            if (nbuf == NULL) {
                free(buf);
                fclose(f);
                return 2;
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
                return 2;
            }
            break;
        }
    }
    if (fclose(f) != 0) {
        free(buf);
        return 2;
    }
    if (len == cap) {
        if (cap > SIZE_MAX - 1) {
            free(buf);
            return 2;
        }
        char *nbuf = realloc(buf, cap + 1);
        if (nbuf == NULL) {
            free(buf);
            return 2;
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

/* Strict parser for a complete JSON document. Returns NULL when invalid. */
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

    struct json_tokener *tok = json_tokener_new_ex(JSON_TOKENER_DEFAULT_DEPTH);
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

static char *dup_bytes(const char *s, size_t len)
{
    char *res = malloc(len + 1);
    if (res == NULL)
        die(EXIT_IO, "out of memory");
    if (len > 0)
        memcpy(res, s, len);
    res[len] = '\0';
    return res;
}

/* ------------------------------------------------------------------ */
/* Configuration                                                       */
/* ------------------------------------------------------------------ */

static void load_config(const char *explicit_path, Config *cfg)
{
    cfg->file = dup_bytes("tasks.json", strlen("tasks.json"));
    cfg->default_priority = 2;
    cfg->max_title = 80;

    const char *path = NULL;
    int required = 0;
    if (explicit_path != NULL) {
        path = explicit_path;
        required = 1;
    } else {
        const char *env = getenv("TASKS_CONFIG");
        if (env != NULL && env[0] != '\0') {
            path = env;
            required = 1;
        } else {
            path = "tasks.config.json";
            required = 0;
        }
    }

    char *buf = NULL;
    size_t buflen = 0;
    int rc = read_entire_file(path, &buf, &buflen);
    if (rc == 1) {
        if (!required)
            return;
        die(EXIT_INVALID, "config file '%s' not found", path);
    }
    if (rc != 0)
        die(EXIT_INVALID, "cannot read config file '%s'", path);

    char errmsg[256];
    json_object *root = parse_json_strict(buf, buflen, errmsg, sizeof(errmsg));
    free(buf);
    if (root == NULL)
        die(EXIT_INVALID, "invalid config '%s': %s", path, errmsg);
    if (json_object_get_type(root) != json_type_object)
        die(EXIT_INVALID, "invalid config '%s': root must be an object", path);

    json_object *val = NULL;
    if (json_object_object_get_ex(root, "file", &val)) {
        if (json_object_get_type(val) != json_type_string)
            die(EXIT_INVALID, "invalid config '%s': 'file' must be a string", path);
        const char *s = json_object_get_string(val);
        size_t slen = (size_t)json_object_get_string_len(val);
        if (slen == 0)
            die(EXIT_INVALID, "invalid config '%s': 'file' must be a non-empty string", path);
        if (memchr(s, '\0', slen) != NULL)
            die(EXIT_INVALID, "invalid config '%s': 'file' must not contain NUL", path);
        if (slen > (size_t)INT_MAX)
            die(EXIT_INVALID, "invalid config '%s': 'file' is too long", path);
        free(cfg->file);
        cfg->file = dup_bytes(s, slen);
    }
    if (json_object_object_get_ex(root, "default_priority", &val)) {
        if (json_object_get_type(val) != json_type_int)
            die(EXIT_INVALID, "invalid config '%s': 'default_priority' must be an integer", path);
        int64_t p = json_object_get_int64(val);
        if (p < 1 || p > 5)
            die(EXIT_INVALID, "invalid config '%s': 'default_priority' must be in 1..5", path);
        cfg->default_priority = (int)p;
    }
    if (json_object_object_get_ex(root, "max_title", &val)) {
        if (json_object_get_type(val) != json_type_int)
            die(EXIT_INVALID, "invalid config '%s': 'max_title' must be an integer", path);
        int64_t m = json_object_get_int64(val);
        if (m < 1 || m > 500)
            die(EXIT_INVALID, "invalid config '%s': 'max_title' must be in 1..500", path);
        cfg->max_title = (int)m;
    }
    json_object_put(root);
}

/* ------------------------------------------------------------------ */
/* Data file                                                           */
/* ------------------------------------------------------------------ */

static int cmp_task_id(const void *a, const void *b)
{
    int64_t x = ((const Task *)a)->id;
    int64_t y = ((const Task *)b)->id;
    return (x > y) - (x < y);
}

static void list_reserve(TaskList *list, size_t need)
{
    if (need <= list->cap)
        return;
    size_t ncap = list->cap ? list->cap : 16;
    while (ncap < need) {
        if (ncap > SIZE_MAX / 2 / sizeof(Task))
            die(EXIT_IO, "out of memory");
        ncap *= 2;
    }
    Task *nitems = realloc(list->items, ncap * sizeof(Task));
    if (nitems == NULL)
        die(EXIT_IO, "out of memory");
    list->items = nitems;
    list->cap = ncap;
}

/*
 * Load and validate a data file. Returns 0 if loaded, 1 if the file does not
 * exist. On read errors, invalid JSON or invalid schema it terminates with
 * exit code 2 or 3 respectively (stderr message included).
 */
static int load_data(const char *path, TaskList *list)
{
    memset(list, 0, sizeof(*list));

    char *buf = NULL;
    size_t buflen = 0;
    int rc = read_entire_file(path, &buf, &buflen);
    if (rc == 1)
        return 1;
    if (rc != 0)
        die(EXIT_IO, "cannot read data file '%s'", path);

    char errmsg[256];
    json_object *root = parse_json_strict(buf, buflen, errmsg, sizeof(errmsg));
    free(buf);
    if (root == NULL)
        die(EXIT_INVALID, "invalid data file '%s': %s", path, errmsg);
    if (json_object_get_type(root) != json_type_array)
        die(EXIT_INVALID, "invalid data file '%s': root must be an array", path);

    size_t total = json_object_array_length(root);
    list_reserve(list, total > 0 ? total : 1);

    for (size_t i = 0; i < total; i++) {
        json_object *el = json_object_array_get_idx(root, i);
        if (el == NULL || json_object_get_type(el) != json_type_object)
            die(EXIT_INVALID, "invalid data file '%s': task %zu is not an object", path, i);

        json_object *jid = NULL, *jtitle = NULL, *jpriority = NULL, *jdone = NULL, *jtag = NULL;
        if (!json_object_object_get_ex(el, "id", &jid) ||
            !json_object_object_get_ex(el, "title", &jtitle) ||
            !json_object_object_get_ex(el, "priority", &jpriority) ||
            !json_object_object_get_ex(el, "done", &jdone) ||
            !json_object_object_get_ex(el, "tag", &jtag))
            die(EXIT_INVALID, "invalid data file '%s': task %zu is missing a field", path, i);

        if (json_object_get_type(jid) != json_type_int ||
            json_object_get_type(jtitle) != json_type_string ||
            json_object_get_type(jpriority) != json_type_int ||
            json_object_get_type(jdone) != json_type_boolean ||
            json_object_get_type(jtag) != json_type_string)
            die(EXIT_INVALID, "invalid data file '%s': task %zu has a field with wrong type", path, i);

        int64_t id = json_object_get_int64(jid);
        if (id < 1)
            die(EXIT_INVALID, "invalid data file '%s': task %zu has invalid id", path, i);
        int64_t priority = json_object_get_int64(jpriority);
        if (priority < 1 || priority > 5)
            die(EXIT_INVALID, "invalid data file '%s': task %zu has priority outside 1..5", path, i);

        const char *title = json_object_get_string(jtitle);
        size_t title_len = (size_t)json_object_get_string_len(jtitle);
        if (title_len == 0)
            die(EXIT_INVALID, "invalid data file '%s': task %zu has an empty title", path, i);
        const char *tag = json_object_get_string(jtag);
        size_t tag_len = (size_t)json_object_get_string_len(jtag);

        Task *t = &list->items[list->n++];
        t->id = id;
        t->title = dup_bytes(title, title_len);
        t->title_len = title_len;
        t->priority = (int)priority;
        t->done = json_object_get_boolean(jdone) ? 1 : 0;
        t->tag = dup_bytes(tag, tag_len);
        t->tag_len = tag_len;
    }
    json_object_put(root);

    if (list->n > 1)
        qsort(list->items, list->n, sizeof(Task), cmp_task_id);
    for (size_t i = 1; i < list->n; i++) {
        if (list->items[i - 1].id == list->items[i].id)
            die(EXIT_INVALID, "invalid data file '%s': duplicate id %" PRId64, path,
                list->items[i].id);
    }
    return 0;
}

static int add_str_field(json_object *obj, const char *key, const char *s, size_t len)
{
    if (len > (size_t)INT_MAX)
        return -1;
    json_object *v = json_object_new_string_len(s, (int)len);
    if (v == NULL)
        return -1;
    json_object_object_add(obj, key, v);
    return 0;
}

static int add_i64_field(json_object *obj, const char *key, int64_t value)
{
    json_object *v = json_object_new_int64(value);
    if (v == NULL)
        return -1;
    json_object_object_add(obj, key, v);
    return 0;
}

static json_object *task_to_json(const Task *t)
{
    json_object *obj = json_object_new_object();
    if (obj == NULL)
        die(EXIT_IO, "out of memory");
    if (add_i64_field(obj, "id", t->id) != 0 ||
        add_str_field(obj, "title", t->title, t->title_len) != 0 ||
        add_i64_field(obj, "priority", t->priority) != 0) {
        die(EXIT_IO, "out of memory");
    }
    json_object *done = json_object_new_boolean(t->done ? 1 : 0);
    if (done == NULL)
        die(EXIT_IO, "out of memory");
    json_object_object_add(obj, "done", done);
    if (add_str_field(obj, "tag", t->tag, t->tag_len) != 0)
        die(EXIT_IO, "out of memory");
    return obj;
}

/* Write a compact JSON representation of the task list (fs write). */
static void save_data(const char *path, const TaskList *list)
{
    json_object *arr = json_object_new_array();
    if (arr == NULL)
        die(EXIT_IO, "out of memory");
    for (size_t i = 0; i < list->n; i++) {
        json_object *obj = task_to_json(&list->items[i]);
        if (json_object_array_add(arr, obj) != 0) {
            json_object_put(obj);
            die(EXIT_IO, "out of memory");
        }
    }
    const char *serialized = json_object_to_json_string_ext(arr, JSON_C_TO_STRING_PLAIN);
    if (serialized == NULL)
        die(EXIT_IO, "failed to serialize data");

    if (write_atomic(path, serialized, strlen(serialized)) != 0)
        die(EXIT_IO, "cannot write data file '%s': %s", path, strerror(errno));
    json_object_put(arr);
}

static Task *find_task(TaskList *list, int64_t id)
{
    for (size_t i = 0; i < list->n; i++) {
        if (list->items[i].id == id)
            return &list->items[i];
        if (list->items[i].id > id)
            break;
    }
    return NULL;
}

/* ------------------------------------------------------------------ */
/* Commands                                                            */
/* ------------------------------------------------------------------ */

static void cmd_add(int argc, char **argv, const Config *cfg, TaskList *list)
{
    const char *title = NULL;
    const char *tag = "";
    int priority = cfg->default_priority;
    int end_opts = 0;

    for (int i = 0; i < argc; i++) {
        const char *a = argv[i];
        if (!end_opts && strcmp(a, "--") == 0) {
            end_opts = 1;
            continue;
        }
        if (!end_opts && (strcmp(a, "--priority") == 0 || strncmp(a, "--priority=", 11) == 0)) {
            const char *v = NULL;
            if (strncmp(a, "--priority=", 11) == 0) {
                v = a + 11;
            } else {
                if (i + 1 >= argc)
                    die(EXIT_USAGE, "--priority requires a value");
                v = argv[++i];
            }
            int64_t p = 0;
            if (!parse_i64(v, &p) || p < 1 || p > 5)
                die(EXIT_USAGE, "invalid priority '%s' (expected 1..5)", v);
            priority = (int)p;
            continue;
        }
        if (!end_opts && (strcmp(a, "--tag") == 0 || strncmp(a, "--tag=", 6) == 0)) {
            if (strncmp(a, "--tag=", 6) == 0) {
                tag = a + 6;
            } else {
                if (i + 1 >= argc)
                    die(EXIT_USAGE, "--tag requires a value");
                tag = argv[++i];
            }
            continue;
        }
        if (!end_opts && a[0] == '-' && a[1] != '\0')
            die(EXIT_USAGE, "unknown option '%s'", a);
        if (title != NULL)
            die(EXIT_USAGE, "add expects exactly one title argument");
        title = a;
    }

    if (title == NULL)
        die(EXIT_USAGE, "add requires a title");
    size_t title_len = strlen(title);
    if (title_len == 0)
        die(EXIT_USAGE, "title must not be empty");
    if (title_len > (size_t)cfg->max_title)
        die(EXIT_USAGE, "title exceeds max_title (%d)", cfg->max_title);

    int64_t new_id = 1;
    if (list->n > 0) {
        int64_t last = list->items[list->n - 1].id;
        if (last == INT64_MAX)
            die(EXIT_USAGE, "task id overflow");
        new_id = last + 1;
    }

    list_reserve(list, list->n + 1);
    Task *t = &list->items[list->n++];
    t->id = new_id;
    t->title = dup_bytes(title, title_len);
    t->title_len = title_len;
    t->priority = priority;
    t->done = 0;
    t->tag = dup_bytes(tag, strlen(tag));
    t->tag_len = strlen(tag);

    save_data(cfg->file, list);
    printf("added %" PRId64 "\n", new_id);
}

static void cmd_list(int argc, char **argv, const Config *cfg, TaskList *list)
{
    (void)cfg;
    int pending_only = 0;
    int as_json = 0;

    for (int i = 0; i < argc; i++) {
        if (strcmp(argv[i], "--pending") == 0) {
            pending_only = 1;
        } else if (strcmp(argv[i], "--json") == 0) {
            as_json = 1;
        } else if (argv[i][0] == '-' && argv[i][1] != '\0') {
            die(EXIT_USAGE, "unknown option '%s'", argv[i]);
        } else {
            die(EXIT_USAGE, "list takes no positional arguments");
        }
    }

    if (as_json) {
        json_object *arr = json_object_new_array();
        if (arr == NULL)
            die(EXIT_IO, "out of memory");
        for (size_t i = 0; i < list->n; i++) {
            Task *t = &list->items[i];
            if (pending_only && t->done)
                continue;
            json_object *obj = task_to_json(t);
            if (json_object_array_add(arr, obj) != 0) {
                json_object_put(obj);
                die(EXIT_IO, "out of memory");
            }
        }
        const char *serialized = json_object_to_json_string_ext(arr, JSON_C_TO_STRING_PLAIN);
        if (serialized == NULL)
            die(EXIT_IO, "failed to serialize task list");
        printf("%s\n", serialized);
        json_object_put(arr);
        return;
    }

    for (size_t i = 0; i < list->n; i++) {
        Task *t = &list->items[i];
        if (pending_only && t->done)
            continue;
        printf("#%" PRId64 " [%c] p%d ", t->id, t->done ? 'x' : ' ', t->priority);
        if (t->tag_len == 0)
            fputc('-', stdout);
        else
            fwrite(t->tag, 1, t->tag_len, stdout);
        fputc(' ', stdout);
        fwrite(t->title, 1, t->title_len, stdout);
        fputc('\n', stdout);
    }
}

static int64_t parse_id_arg(const char *cmd, int argc, char **argv)
{
    if (argc != 1)
        die(EXIT_USAGE, "%s requires exactly one task id", cmd);
    int64_t id = 0;
    if (!parse_i64(argv[0], &id) || id <= 0)
        die(EXIT_USAGE, "invalid task id '%s'", argv[0]);
    return id;
}

static void cmd_done(int argc, char **argv, const Config *cfg, TaskList *list)
{
    int64_t id = parse_id_arg("done", argc, argv);
    Task *t = find_task(list, id);
    if (t == NULL)
        die(EXIT_NOT_FOUND, "task %" PRId64 " not found", id);
    if (t->done) {
        printf("already done %" PRId64 "\n", id);
        return;
    }
    t->done = 1;
    save_data(cfg->file, list);
    printf("done %" PRId64 "\n", id);
}

static void cmd_remove(int argc, char **argv, const Config *cfg, TaskList *list)
{
    int64_t id = parse_id_arg("remove", argc, argv);
    size_t pos = 0;
    int found = 0;
    for (; pos < list->n; pos++) {
        if (list->items[pos].id == id) {
            found = 1;
            break;
        }
        if (list->items[pos].id > id)
            break;
    }
    if (!found)
        die(EXIT_NOT_FOUND, "task %" PRId64 " not found", id);

    free(list->items[pos].title);
    free(list->items[pos].tag);
    for (size_t j = pos + 1; j < list->n; j++)
        list->items[j - 1] = list->items[j];
    list->n--;
    save_data(cfg->file, list);
    printf("removed %" PRId64 "\n", id);
}

static void cmd_stats(int argc, char **argv, const Config *cfg, TaskList *list)
{
    (void)cfg;
    (void)argv;
    if (argc != 0)
        die(EXIT_USAGE, "stats takes no arguments");
    int64_t total = (int64_t)list->n;
    int64_t pending = 0, done = 0;
    int64_t p[6] = {0, 0, 0, 0, 0, 0};
    for (size_t i = 0; i < list->n; i++) {
        Task *t = &list->items[i];
        if (t->done)
            done++;
        else
            pending++;
        p[t->priority]++;
    }
    printf("total=%" PRId64 " pending=%" PRId64 " done=%" PRId64
           " p1=%" PRId64 " p2=%" PRId64 " p3=%" PRId64 " p4=%" PRId64
           " p5=%" PRId64 "\n",
           total, pending, done, p[1], p[2], p[3], p[4], p[5]);
}

static void cmd_export(int argc, char **argv, const Config *cfg, TaskList *list)
{
    (void)cfg;
    if (argc != 1)
        die(EXIT_USAGE, "export requires exactly one output path");
    const char *out_path = argv[0];

    json_object *arr = json_object_new_array();
    if (arr == NULL)
        die(EXIT_IO, "out of memory");
    for (size_t i = 0; i < list->n; i++) {
        json_object *obj = task_to_json(&list->items[i]);
        if (json_object_array_add(arr, obj) != 0) {
            json_object_put(obj);
            die(EXIT_IO, "out of memory");
        }
    }
    const char *serialized = json_object_to_json_string_ext(arr, JSON_C_TO_STRING_PRETTY);
    if (serialized == NULL)
        die(EXIT_IO, "failed to serialize task list");

    if (write_atomic(out_path, serialized, strlen(serialized)) != 0)
        die(EXIT_IO, "cannot write export file '%s': %s", out_path, strerror(errno));
    json_object_put(arr);
    printf("exported %s\n", out_path);
}

/* ------------------------------------------------------------------ */
/* Entry point                                                         */
/* ------------------------------------------------------------------ */

int main(int argc, char **argv)
{
    const char *file_opt = NULL;
    const char *config_opt = NULL;

    int i = 1;
    while (i < argc) {
        const char *a = argv[i];
        if (strcmp(a, "--file") == 0) {
            if (i + 1 >= argc)
                die(EXIT_USAGE, "--file requires a path");
            file_opt = argv[i + 1];
            i += 2;
        } else if (strncmp(a, "--file=", 7) == 0) {
            file_opt = a + 7;
            i += 1;
        } else if (strcmp(a, "--config") == 0) {
            if (i + 1 >= argc)
                die(EXIT_USAGE, "--config requires a path");
            config_opt = argv[i + 1];
            i += 2;
        } else if (strncmp(a, "--config=", 9) == 0) {
            config_opt = a + 9;
            i += 1;
        } else if (a[0] == '-' && a[1] != '\0') {
            die(EXIT_USAGE, "unknown global option '%s'", a);
        } else {
            break;
        }
    }
    if (i >= argc)
        die(EXIT_USAGE, "missing command (usage: tasks [--file PATH] [--config PATH] <command> [args])");

    const char *cmd = argv[i];
    int cmd_argc = argc - i - 1;
    char **cmd_argv = argv + i + 1;

    Config cfg;
    load_config(config_opt, &cfg);
    if (file_opt != NULL) {
        free(cfg.file);
        cfg.file = dup_bytes(file_opt, strlen(file_opt));
    }

    int known = strcmp(cmd, "add") == 0 || strcmp(cmd, "list") == 0 ||
                strcmp(cmd, "done") == 0 || strcmp(cmd, "remove") == 0 ||
                strcmp(cmd, "stats") == 0 || strcmp(cmd, "validate") == 0 ||
                strcmp(cmd, "export") == 0;
    if (!known)
        die(EXIT_USAGE, "unknown command '%s'", cmd);

    /* Usage errors take precedence over data-file existence. */
    if (strcmp(cmd, "validate") == 0 && cmd_argc != 0)
        die(EXIT_USAGE, "validate takes no arguments");
    if (strcmp(cmd, "export") == 0 && cmd_argc != 1)
        die(EXIT_USAGE, "export requires exactly one output path");

    TaskList list;
    int missing = load_data(cfg.file, &list);

    if (strcmp(cmd, "validate") == 0) {
        if (missing)
            die(EXIT_IO, "data file '%s' not found", cfg.file);
        printf("ok\n");
        return 0;
    }
    if (strcmp(cmd, "export") == 0) {
        /* Exporting a missing data file is an I/O error, like validate. */
        if (missing)
            die(EXIT_IO, "data file '%s' not found", cfg.file);
        cmd_export(cmd_argc, cmd_argv, &cfg, &list);
        return 0;
    }

    /* add, list, done, remove, stats: a missing data file is an empty list. */
    if (strcmp(cmd, "add") == 0)
        cmd_add(cmd_argc, cmd_argv, &cfg, &list);
    else if (strcmp(cmd, "list") == 0)
        cmd_list(cmd_argc, cmd_argv, &cfg, &list);
    else if (strcmp(cmd, "done") == 0)
        cmd_done(cmd_argc, cmd_argv, &cfg, &list);
    else if (strcmp(cmd, "remove") == 0)
        cmd_remove(cmd_argc, cmd_argv, &cfg, &list);
    else if (strcmp(cmd, "stats") == 0)
        cmd_stats(cmd_argc, cmd_argv, &cfg, &list);
    return 0;
}
/* Adversarial checks for q_write_file_atomic on POSIX:
   - new targets get 0666 & ~umask (via /proc on Linux, zero-byte probe
     elsewhere; only a failed probe falls back to 0600)
   - the sibling temp file is born 0600 and never wider while data is written
   - existing mode (including setuid) and ownership are preserved
   - directory replacements happen via rename (new inode)
   - symlink destinations (live and dangling) are rejected
   - rename failures leave no temp file behind
   - empty and multi-megabyte writes round-trip exactly
   - empty, trailing-slash, root and missing-parent paths are rejected */
#define _POSIX_C_SOURCE 200809L
#include "quill_rt.h"
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <unistd.h>

static int failures = 0;

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL line %d: %s\n", __LINE__, (msg)); \
        failures++; \
    } \
} while (0)

static QStr qpath(const char *s) {
    return q_str_new(s, (int64_t)strlen(s));
}

static bool raw_write(const char *path, const void *data, size_t n, mode_t mode) {
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, mode);
    if (fd < 0) return false;
    const char *p = (const char *)data;
    size_t off = 0;
    while (off < n) {
        ssize_t w = write(fd, p + off, n - off);
        if (w < 0) {
            if (errno == EINTR) continue;
            close(fd);
            return false;
        }
        off += (size_t)w;
    }
    bool ok = close(fd) == 0;
    if (ok && chmod(path, mode) != 0) ok = false;
    return ok;
}

static bool raw_write_str(const char *path, const char *s, mode_t mode) {
    return raw_write(path, s, strlen(s), mode);
}

static bool raw_equals(const char *path, const void *want, size_t n) {
    FILE *f = fopen(path, "rb");
    if (!f) return false;
    char buf[4096];
    const char *w = (const char *)want;
    size_t off = 0;
    bool ok = true;
    while (ok) {
        size_t got = fread(buf, 1, sizeof buf, f);
        if (got == 0) break;
        if (off + got > n || memcmp(buf, w + off, got) != 0) ok = false;
        off += got;
    }
    if (ferror(f)) ok = false;
    if (off != n) ok = false;
    char extra;
    if (ok && fread(&extra, 1, 1, f) != 0) ok = false;
    fclose(f);
    return ok;
}

static bool raw_equals_str(const char *path, const char *s) {
    return raw_equals(path, s, strlen(s));
}

static int count_tmp_entries(const char *dir) {
    DIR *d = opendir(dir);
    if (!d) return -1;
    int count = 0;
    struct dirent *e;
    while ((e = readdir(d)) != NULL) {
        if (strstr(e->d_name, ".tmp.") != NULL) count++;
    }
    closedir(d);
    return count;
}

static void test_new_target_modes(const char *dir) {
    const mode_t masks[] = { 0, 0027, 0077 };
    const char *text = "mode-check";
    QStr data = q_str_new(text, (int64_t)strlen(text));
    mode_t saved = umask(0);
    umask(saved);

    for (size_t i = 0; i < sizeof masks / sizeof masks[0]; i++) {
        (void)umask(masks[i]);
        char path[1024];
        snprintf(path, sizeof path, "%s/new_%03o", dir, (unsigned)masks[i]);
        unlink(path);
        QStr p = qpath(path);
        CHECK(q_write_file_atomic(p, data), "atomic write of new target");
        struct stat st;
        CHECK(stat(path, &st) == 0, "stat new target");
        mode_t want = (mode_t)(0666u & ~(unsigned)masks[i]);
        if ((st.st_mode & 0777) != want) {
            fprintf(stderr, "FAIL new target mode with umask %03o: got %04o want %04o\n",
                    (unsigned)masks[i], (unsigned)(st.st_mode & 0777), (unsigned)want);
            failures++;
        }
        CHECK(raw_equals(path, text, strlen(text)), "new target content");
        CHECK(count_tmp_entries(dir) == 0, "no temp left after new target write");
        q_str_release(p);
    }
    umask(saved);
    q_str_release(data);
}

static void test_existing_preserve(const char *dir) {
    char path[1024];
    snprintf(path, sizeof path, "%s/existing", dir);
    CHECK(raw_write_str(path, "old-data", 04755), "create setuid mode fixture");
    struct stat before;
    CHECK(stat(path, &before) == 0, "stat fixture before replace");
    CHECK((before.st_mode & 07777) == 04755, "fixture has setuid mode bits");

    QStr p = qpath(path);
    QStr data = q_str_new("replacement", 11);
    CHECK(q_write_file_atomic(p, data), "atomic replace existing");
    struct stat after;
    CHECK(stat(path, &after) == 0, "stat replaced target");
    CHECK(after.st_uid == before.st_uid && after.st_gid == before.st_gid,
          "owner preserved");
    CHECK((after.st_mode & 07777) == 04755, "setuid/permission bits preserved");
    CHECK(after.st_ino != before.st_ino, "destination replaced by rename");
    CHECK(raw_equals_str(path, "replacement"), "existing content replaced");
    CHECK(count_tmp_entries(dir) == 0, "no temp left after replace");
    q_str_release(p);
    q_str_release(data);
}

static void test_symlink_destination(const char *dir) {
    char target[1024], link[1024], dangling[1024], missing[1024];
    snprintf(target, sizeof target, "%s/sym_target", dir);
    snprintf(link, sizeof link, "%s/sym_link", dir);
    snprintf(dangling, sizeof dangling, "%s/sym_dangling", dir);
    snprintf(missing, sizeof missing, "%s/sym_missing_target", dir);
    CHECK(raw_write_str(target, "sym-original", 0600), "create symlink target fixture");
    unlink(link);
    unlink(dangling);
    unlink(missing);
    CHECK(symlink("sym_target", link) == 0, "create live symlink fixture");
    CHECK(symlink("sym_missing_target", dangling) == 0, "create dangling symlink fixture");

    QStr data = q_str_new("new", 3);
    QStr lp = qpath(link);
    CHECK(!q_write_file_atomic(lp, data), "live symlink destination rejected");
    struct stat st;
    CHECK(lstat(link, &st) == 0 && S_ISLNK(st.st_mode), "live symlink preserved");
    CHECK(raw_equals_str(target, "sym-original"), "live symlink target unchanged");
    CHECK(count_tmp_entries(dir) == 0, "no temp left after symlink rejection");

    QStr dp = qpath(dangling);
    CHECK(!q_write_file_atomic(dp, data), "dangling symlink destination rejected");
    CHECK(lstat(dangling, &st) == 0 && S_ISLNK(st.st_mode), "dangling symlink preserved");
    CHECK(lstat(missing, &st) != 0 && errno == ENOENT, "dangling target not created");
    CHECK(count_tmp_entries(dir) == 0, "no temp left after dangling symlink rejection");

    q_str_release(lp);
    q_str_release(dp);
    q_str_release(data);
}

static void test_rename_failure_cleanup(const char *dir) {
    char target[1024], inner[1024], slash[1024], missing_parent[1024];
    snprintf(target, sizeof target, "%s/dir_target", dir);
    snprintf(inner, sizeof inner, "%s/dir_target/keep", dir);
    snprintf(slash, sizeof slash, "%s/dir_target/", dir);
    snprintf(missing_parent, sizeof missing_parent, "%s/no_such_dir/file", dir);
    CHECK(mkdir(target, 0700) == 0, "create directory destination");
    CHECK(raw_write_str(inner, "keep", 0600), "create file inside directory destination");

    QStr data = q_str_new("not-a-dir", 9);
    QStr tp = qpath(target);
    CHECK(!q_write_file_atomic(tp, data), "directory destination fails rename");
    struct stat st;
    CHECK(stat(target, &st) == 0 && S_ISDIR(st.st_mode), "directory destination intact");
    CHECK(raw_equals_str(inner, "keep"), "directory destination contents intact");
    CHECK(count_tmp_entries(dir) == 0, "rename failure leaves no temp");

    QStr sp = qpath(slash);
    CHECK(!q_write_file_atomic(sp, data), "trailing-slash path rejected");
    CHECK(count_tmp_entries(dir) == 0, "trailing-slash rejection leaves no temp");

    QStr rp = qpath("/");
    CHECK(!q_write_file_atomic(rp, data), "root path rejected");
    QStr ep = q_str_new("", 0);
    CHECK(!q_write_file_atomic(ep, data), "empty path rejected");
    QStr mp = qpath(missing_parent);
    CHECK(!q_write_file_atomic(mp, data), "missing parent path rejected");
    CHECK(count_tmp_entries(dir) == 0, "rejected paths leave no temp");

    q_str_release(tp);
    q_str_release(sp);
    q_str_release(rp);
    q_str_release(ep);
    q_str_release(mp);
    q_str_release(data);
}

static void test_empty_and_large(const char *dir) {
    char epath[1024], lpath[1024];
    snprintf(epath, sizeof epath, "%s/empty_new", dir);
    snprintf(lpath, sizeof lpath, "%s/large", dir);

    QStr ep = qpath(epath);
    QStr empty = q_str_new("", 0);
    CHECK(q_write_file_atomic(ep, empty), "atomic write of empty data");
    struct stat st;
    CHECK(stat(epath, &st) == 0 && st.st_size == 0, "empty target has size 0");
    bool ok = false;
    QStr er = q_read_file(ep, &ok);
    CHECK(ok && er->len == 0, "empty target reads back empty");
    q_str_release(er);
    QStr err = NULL;
    QStr tr = q_try_read_file(ep, &err);
    CHECK(tr->len == 0 && err == NULL, "try_read_file reads empty file as success");
    q_str_release(tr);
    if (err) q_str_release(err);
    CHECK(count_tmp_entries(dir) == 0, "empty write leaves no temp");
    q_str_release(ep);
    q_str_release(empty);

    size_t n = 5u * 1024u * 1024u;
    char *buf = (char *)malloc(n);
    if (!buf) {
        CHECK(false, "malloc large payload");
        return;
    }
    for (size_t i = 0; i < n; i++) buf[i] = (char)((i * 131u + 17u) & 0xffu);
    QStr lp = qpath(lpath);
    QStr data = q_str_new(buf, (int64_t)n);
    CHECK(q_write_file_atomic(lp, data), "atomic write of large payload");
    CHECK(stat(lpath, &st) == 0 && st.st_size == (off_t)n, "large target size matches");
    ok = false;
    QStr got = q_read_file(lp, &ok);
    CHECK(ok && got->len == (int64_t)n && memcmp(got->data, buf, n) == 0,
          "large target reads back exactly");
    q_str_release(got);
    CHECK(count_tmp_entries(dir) == 0, "large write leaves no temp");
    q_str_release(lp);
    q_str_release(data);
    free(buf);
}

typedef struct WatchCtx {
    const char *dir;
    const char *base;
    atomic_bool done;
    atomic_int seen;
    atomic_int bad;
} WatchCtx;

static void *watch_temp_mode(void *arg) {
    WatchCtx *w = (WatchCtx *)arg;
    size_t blen = strlen(w->base);
    while (!atomic_load_explicit(&w->done, memory_order_relaxed)) {
        DIR *d = opendir(w->dir);
        if (!d) {
            atomic_fetch_add_explicit(&w->bad, 1, memory_order_relaxed);
            sched_yield();
            continue;
        }
        struct dirent *e;
        while ((e = readdir(d)) != NULL) {
            if (strncmp(e->d_name, w->base, blen) != 0) continue;
            if (strstr(e->d_name + blen, ".tmp.") == NULL) continue;
            char full[1024];
            int n = snprintf(full, sizeof full, "%s/%s", w->dir, e->d_name);
            if (n <= 0 || (size_t)n >= sizeof full) continue;
            struct stat st;
            if (lstat(full, &st) == 0 && S_ISREG(st.st_mode)) {
                atomic_fetch_add_explicit(&w->seen, 1, memory_order_relaxed);
                if ((st.st_mode & 0777) != 0600) {
                    atomic_fetch_add_explicit(&w->bad, 1, memory_order_relaxed);
                }
            }
        }
        closedir(d);
        sched_yield();
    }
    return NULL;
}

static void test_temp_is_0600(const char *dir) {
    char path[1024];
    snprintf(path, sizeof path, "%s/watched", dir);
    CHECK(raw_write_str(path, "old", 0600), "create watched destination");

    size_t n = 16u * 1024u * 1024u;
    char *buf = (char *)malloc(n);
    if (!buf) {
        CHECK(false, "malloc watcher payload");
        return;
    }
    for (size_t i = 0; i < n; i++) buf[i] = (char)((i * 37u + 11u) & 0xffu);
    QStr p = qpath(path);
    QStr data = q_str_new(buf, (int64_t)n);
    free(buf);

    WatchCtx w;
    w.dir = dir;
    w.base = "watched";
    atomic_init(&w.done, false);
    atomic_init(&w.seen, 0);
    atomic_init(&w.bad, 0);
    pthread_t tid;
    int pr = pthread_create(&tid, NULL, watch_temp_mode, &w);
    CHECK(pr == 0, "start temp mode watcher");
    if (pr != 0) {
        q_str_release(p);
        q_str_release(data);
        return;
    }

    mode_t saved = umask(0);
    for (int i = 0; i < 8; i++) {
        if (!q_write_file_atomic(p, data)) {
            fprintf(stderr, "FAIL line %d: watched atomic write %d\n", __LINE__, i);
            failures++;
            break;
        }
    }
    umask(saved);
    atomic_store(&w.done, true);
    pthread_join(tid, NULL);

    CHECK(atomic_load(&w.seen) > 0, "watcher observed the temp file during writes");
    if (atomic_load(&w.bad) != 0) {
        fprintf(stderr, "FAIL: temp observed with mode wider than 0600 (%d times)\n",
                atomic_load(&w.bad));
        failures++;
    }
    CHECK(raw_equals(path, data->data, (size_t)data->len), "watched final content");
    CHECK(count_tmp_entries(dir) == 0, "watched writes leave no temp");
    q_str_release(p);
    q_str_release(data);
}

int main(void) {
    mode_t orig_umask = umask(0);
    umask(orig_umask);

    char dir[] = "/tmp/quill_atomic_XXXXXX";
    if (!mkdtemp(dir)) {
        fprintf(stderr, "FAIL: mkdtemp\n");
        return 1;
    }

    test_new_target_modes(dir);
    test_existing_preserve(dir);
    test_symlink_destination(dir);
    test_rename_failure_cleanup(dir);
    test_empty_and_large(dir);
    test_temp_is_0600(dir);

    char p[1024];
    static const char *files[] = {
        "new_000", "new_027", "new_077", "existing",
        "sym_target", "sym_link", "sym_dangling",
        "empty_new", "large", "watched", NULL
    };
    for (int i = 0; files[i]; i++) {
        snprintf(p, sizeof p, "%s/%s", dir, files[i]);
        unlink(p);
    }
    snprintf(p, sizeof p, "%s/dir_target/keep", dir);
    unlink(p);
    snprintf(p, sizeof p, "%s/dir_target", dir);
    rmdir(p);
    umask(orig_umask);
    if (rmdir(dir) != 0) {
        fprintf(stderr, "FAIL: cleanup temp dir: %s\n", strerror(errno));
        failures++;
    }

    if (failures != 0) {
        fprintf(stderr, "%d atomic write failure(s)\n", failures);
        return 1;
    }
    return 0;
}

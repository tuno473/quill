#!/usr/bin/env bash
# Cycle 9 PoC (RT9-02): POSIX net functions cast int64_t fds to int without
# range validation, so (1<<32)|real_fd aliased a real descriptor and could
# send, shutdown or close an unrelated socket.
set -u
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
CC="${CC:-cc}"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/quill-net9.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
cat > "$WORK/probe.c" <<'EOF'
#include "quill_rt.h"
#include <fcntl.h>
#include <stdio.h>
#include <sys/socket.h>
#include <unistd.h>
int main(void) {
    int sv[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) != 0) return 2;
    int64_t alias = (int64_t)sv[0] + (1LL << 32);
    QStr msg = q_str_new("trunc", 5);
    int64_t r = q_net_send(alias, msg);
    q_str_release(msg);
    char buf[8];
    ssize_t got = recv(sv[1], buf, sizeof buf, MSG_DONTWAIT);
    int fd_survived = fcntl(sv[0], F_GETFD) >= 0;
    close(sv[0]); close(sv[1]);
    if (r >= 0 || got > 0) {
        printf("alias send rc=%lld peer_read=%zd\n", (long long)r, got);
        return 0;
    }
    return fd_survived ? 1 : 0;
}
EOF
"$CC" -std=c11 -O1 -I "$ROOT/runtime" "$ROOT/runtime/quill_rt.c" "$WORK/probe.c" \
    -pthread -lm -o "$WORK/probe" || exit 2
if "$WORK/probe"; then
    echo "VULNERABLE: fd alias reached the real socket"
    exit 0
fi
echo "NOT REPRODUCED: out-of-range fd rejected, real socket untouched"
exit 1

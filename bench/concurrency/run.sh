#!/usr/bin/env bash
# Concurrent runtime benchmark matrix (1/2/4/8 threads).
# Builds bench_rt against runtime/quill_rt.c unless BIN is set, runs each
# configuration REPS times and prints median rows as TSV.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT"

CC="${CC:-cc}"
OUT_DIR="${OUT_DIR:-${TMPDIR:-/tmp}/quill-bench-concurrency}"
mkdir -p "$OUT_DIR"
BIN="${BIN:-}"
if [ -z "$BIN" ]; then
    "$CC" -std=c11 -O3 -c runtime/quill_rt.c -o "$OUT_DIR/quill_rt.o"
    rustc -O bench/concurrency/bench_rt.rs \
        -C "link-arg=$OUT_DIR/quill_rt.o" -C link-arg=-lm -C link-arg=-lpthread \
        -o "$OUT_DIR/bench_rt"
    BIN="$OUT_DIR/bench_rt"
fi

MODES="${MODES:-str map json alloc mixed}"
THREADS="${THREADS:-1 2 4 8}"
REPS="${REPS:-3}"

iters_for() {
    case "$1" in
        str) echo "${ITERS_STR:-200000}" ;;
        map) echo "${ITERS_MAP:-50000}" ;;
        json) echo "${ITERS_JSON:-10000}" ;;
        alloc) echo "${ITERS_ALLOC:-200000}" ;;
        mixed) echo "${ITERS_MIXED:-20000}" ;;
        *) echo "unknown mode: $1" >&2; exit 2 ;;
    esac
}

echo "# concurrent runtime benchmark (medians of $REPS runs)"
echo "# binary: $BIN"
echo "mode	threads	iters_per_thread	wall_ms	user_ms	sys_ms	maxrss_kb	iter_per_s	checksum	workers_equal"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
for mode in $MODES; do
    iters="$(iters_for "$mode")"
    for t in $THREADS; do
        : > "$tmp/runs.tsv"
        for rep in $(seq 1 "$REPS"); do
            "$BIN" "$mode" "$t" "$iters" >> "$tmp/runs.tsv"
        done
        if ! awk -F '	' 'NR==1{c=$9;e=$10} {if($9!=c||$10!=e) bad=1} END{exit bad}' "$tmp/runs.tsv"; then
            echo "checksum mismatch across repetitions for $mode t=$t" >&2
            cat "$tmp/runs.tsv" >&2
            exit 1
        fi
        awk -F '	' -v mode="$mode" -v t="$t" -v it="$iters" '
            function isort(a, n,    i, j, v) {
                for (i = 2; i <= n; i++) {
                    v = a[i]; j = i - 1;
                    while (j >= 1 && a[j] > v) { a[j+1] = a[j]; j-- }
                    a[j+1] = v;
                }
            }
            { wall[NR]=$4+0; user[NR]=$5+0; sys[NR]=$6+0; rss[NR]=$7+0; rate[NR]=$8+0;
              c=$9; e=$10; n=NR }
            END {
                isort(wall, n); isort(user, n); isort(sys, n); isort(rss, n); isort(rate, n);
                m=int((n+1)/2);
                printf "%s	%s	%s	%.2f	%.2f	%.2f	%d	%.1f	%s	%s\n", mode, t, it, wall[m], user[m], sys[m], rss[m], rate[m], c, e
            }' "$tmp/runs.tsv"
    done
done

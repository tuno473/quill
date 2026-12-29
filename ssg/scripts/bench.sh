#!/usr/bin/env bash
# Reproducible benchmark driver for quill-ssg.
# Usage: ssg/scripts/bench.sh
# Env: BENCH_SIZES="100 500 1000 2000"  BENCH_JOBS="1 2 4 8"  BENCH_OUT=results.tsv  BENCH_KEEP=1
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
QUILL="$ROOT/target/release/quill"
BIN="$ROOT/ssg/src/.quill/main"
GEN="$ROOT/ssg/src/.quill/gen_site"
MEASURE_SRC="$ROOT/ssg/tools/measure.rs"
TMPBASE="${TMPDIR:-/tmp/quill}"
mkdir -p "$TMPBASE"
WORK="$(mktemp -d "$TMPBASE/ssg-bench.XXXXXX")"
if [ "${BENCH_KEEP:-0}" = "1" ]; then echo "keeping work dir: $WORK" >&2; else trap 'rm -rf "$WORK"' EXIT; fi

if [ ! -x "$QUILL" ]; then echo "quill binary not found at $QUILL" >&2; exit 1; fi
(cd "$ROOT" && "$QUILL" build ssg/src/main.quill >/dev/null && "$QUILL" build ssg/src/gen_site.quill >/dev/null)
rustc -O "$MEASURE_SRC" -o "$WORK/measure"

SIZES="${BENCH_SIZES:-100 500 1000 2000}"
JOBS="${BENCH_JOBS:-1 2 4 8}"
OUT="${BENCH_OUT:-$WORK/results.tsv}"
: > "$OUT"
{
    echo "# quill-ssg benchmark results"
    echo "# date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "# kernel: $(uname -srm)"
    echo "# cpus: $(nproc)"
    echo "# rustc: $(rustc --version 2>/dev/null | head -1)"
    echo "# binary: $("$BIN" version 2>/dev/null | head -1)"
} >> "$OUT"
printf 'scenario\tn\tjobs\twall_ms\tuser_ms\tsys_ms\tmaxrss_kb\texit\tsummary\n' >> "$OUT"

measure_run() {
    # measure_run SCENARIO N JOBS DIR ARGS...
    local scenario="$1" n="$2" jobs="$3" dir="$4"; shift 4
    local combined rc line wall user sys rss ex summary
    set +e
    combined="$(cd "$dir" && "$WORK/measure" "$BIN" "$@" 2>&1)"
    rc=$?
    set -e
    line="$(printf '%s\n' "$combined" | grep '^MEASURE ' | tail -1)"
    wall="$(printf '%s' "$line" | sed -n 's/.*wall_ms=\([0-9-]*\).*/\1/p')"
    user="$(printf '%s' "$line" | sed -n 's/.*user_ms=\([0-9-]*\).*/\1/p')"
    sys="$(printf '%s' "$line" | sed -n 's/.*sys_ms=\([0-9-]*\).*/\1/p')"
    rss="$(printf '%s' "$line" | sed -n 's/.*maxrss_kb=\([0-9-]*\).*/\1/p')"
    ex="$(printf '%s' "$line" | sed -n 's/.*exit=\([0-9-]*\).*/\1/p')"
    summary="$(printf '%s\n' "$combined" | grep -E '^(build|check) (ok|failed):' | tail -1 | tr '\t' ' ')"
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$scenario" "$n" "$jobs" "${wall:-NA}" "${user:-NA}" "${sys:-NA}" "${rss:-NA}" "${ex:-NA}" "$summary" >> "$OUT"
    echo "[$scenario n=$n jobs=$jobs] wall=${wall:-NA}ms user=${user:-NA}ms sys=${sys:-NA}ms rss=${rss:-NA}KB rc=$rc" >&2
}

bench_fail=0
for N in $SIZES; do
    site="$WORK/site-$N"
    "$GEN" "$site" "$N" --seed 7 --force >/dev/null

    # Full builds without cache: baseline (jobs=1) and parallel configurations.
    for J in $JOBS; do
        rm -rf "$site/dist" "$site/.quill-ssg"
        measure_run "full" "$N" "$J" "$site" build --config site.json --no-incremental --jobs "$J"
    done

    # Incremental pipeline with jobs=1 (best configuration for this runtime) and jobs=4.
    for J in 1 4; do
        rm -rf "$site/dist" "$site/.quill-ssg" "$site/dist-det1" "$site/dist-det4"
        measure_run "inc-init" "$N" "$J" "$site" build --config site.json --jobs "$J"
        measure_run "inc-unchanged" "$N" "$J" "$site" build --config site.json --jobs "$J"
        printf '\nBenchmark edit line.\n' >> "$site/content/about.md"
        measure_run "inc-1doc" "$N" "$J" "$site" build --config site.json --jobs "$J"
        printf '\n<!-- benchmark template edit -->' >> "$site/templates/partials/footer.html"
        measure_run "inc-template" "$N" "$J" "$site" build --config site.json --jobs "$J"
    done

    # Determinism: fresh full builds with different worker counts must match byte for byte.
    rm -rf "$site/.quill-ssg" "$site/dist-det1" "$site/dist-det4"
    measure_run "det-j1" "$N" 1 "$site" build --config site.json --no-incremental --jobs 1 --out dist-det1
    measure_run "det-j4" "$N" 4 "$site" build --config site.json --no-incremental --jobs 4 --out dist-det4
    if diff -r "$site/dist-det1" "$site/dist-det4" >/dev/null 2>&1; then
        det="identical"
        echo "ok"
    else
        det="DIFFERENT"
        echo "FAIL"
        bench_fail=1
    fi
    printf 'determinism\t%s\t-\t-\t-\t-\t-\t-\t%s\n' "$N" "$det" >> "$OUT"
    echo "[determinism n=$N] $det" >&2
done

echo "results: $OUT" >&2
if [ "$bench_fail" -ne 0 ]; then
    echo "benchmark FAILED: builds with different job counts are not byte-identical" >&2
    exit 1
fi

#!/usr/bin/env bash
# Compara Quill (--release) con C (-O3) y Rust (-O) en bench.quill / bench.c / bench.rs.
set -e
cd "$(dirname "$0")/.."
QUILL=${QUILL:-./target/release/quill}
[ -x "$QUILL" ] || QUILL=./target/debug/quill
$QUILL build bench/bench.quill --release >/dev/null
gcc -O3 bench/bench.c -o bench/bench_c
rustc -O bench/bench.rs -o bench/bench_rs
run() {
    echo "--- $1"
    for i in 1 2 3; do
        local out rc
        out=$( { time "$2"; } 2>&1 ); rc=$?
        echo "$out" | grep -E "real|^[0-9-]"
        [ $rc -eq 0 ] || { echo "BENCH FAILED: $2 (exit $rc)"; exit 1; }
    done
}
run "Quill (C -O3)" ./bench/.quill/bench
run "C (gcc -O3)" ./bench/bench_c
run "Rust (rustc -O)" ./bench/bench_rs

# Memory-management workload: refcounting vs manual ownership vs Rc.
echo "== mem bench (3M push/pop of shared strings)"
$QUILL build bench/mem.quill --release >/dev/null
gcc -O3 bench/mem.c -o bench/mem_c
rustc -O bench/mem.rs -o bench/mem_rs
run "Quill (refcount)" ./bench/.quill/mem
run "C (strdup/free)" ./bench/mem_c
run "Rust (Rc)" ./bench/mem_rs

# Granular Map profile (prints per-operation timings).
echo "== map ops profile"
$QUILL run bench/map_ops.quill --release
rustc -O bench/map_ops.rs -o bench/map_ops_rs 2>/dev/null && ./bench/map_ops_rs

# Containers, strings, structs and enums.
echo "== containers bench (2M iterations)"
$QUILL build bench/containers.quill --release >/dev/null
gcc -O3 bench/containers.c -o bench/containers_c
rustc -O bench/containers.rs -o bench/containers_rs
run "Quill" ./bench/.quill/containers
run "C (gcc -O3)" ./bench/containers_c
run "Rust (rustc -O)" ./bench/containers_rs

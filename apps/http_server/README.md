# Example HTTP server (NOT production-ready)

`server.quill` (Quill), `server.c` (C11), `rust_server.rs` (Rust), and
`go/main.go` (Go) are small example HTTP/1.1 servers used to exercise the
language, stdlib and runtime. They are **not** production HTTP servers.

## Build

```bash
# Quill (from the repository root; produces apps/http_server/.quill/server)
./target/release/quill build --release apps/http_server/server.quill

# C
gcc -O3 -DNDEBUG -pthread apps/http_server/server.c -o apps/http_server/server

# Rust
rustc -O --edition 2021 apps/http_server/rust_server.rs -o apps/http_server/server_rs

# Go (benchmark comparison; see strictness note below)
go build -o apps/http_server/server_go apps/http_server/go/main.go
```

The Go port exists for the application benchmarks. It uses Go's `encoding/json`
syntax validator, which accepts invalid UTF-8 and lone surrogate escapes
instead of rejecting them, so it is intentionally not part of
`apps/tests/test_security_apps.py` and does not claim parity with the strict
JSON policy enforced by the Quill, C and Rust examples.

Usage: `server [port]` (default `8080`). Bind address is `0.0.0.0`.

## Concurrency and availability limitation (NET-05)

The C and Rust implementations use four blocking worker threads; the Quill
implementation uses a fixed pool of 64 blocking workers. All accept and process
one connection inline, with `Connection: close` after one request:

| Server | Per-request deadline | Read behavior |
|---|---|---|
| C | ~2 s total (`READ_DEADLINE_MS`) | `poll` + `recv` until deadline |
| Rust | ~2 s total (`READ_DEADLINE`) | `set_read_timeout` per read, checked against a total deadline |
| Quill | 500 ms per-recv inactivity, ~2 s total | `net.set_timeout` + `SO_RCVTIMEO`, total deadline check |

Each connection is bounded in time (a stalled or trickling request gets a
`408 Request Timeout` and the worker is released), and header/body sizes are
bounded (8 KiB each). **C and Rust remain vulnerable to queue-based delay:**
slow or partial connections queued ahead of a legitimate request occupy their
four workers one batch at a time, so a legitimate request waits roughly
`ceil(N/4) * timeout`. With Quill's 64-worker pool, up to 63 simultaneous slow
connections are absorbed while a free worker serves fast requests; at **64 or
more concurrent slow connections** the pool is exhausted and new requests wait
for a worker, exactly as with any fixed-size blocking pool. A client that keeps
replenishing slow connections can therefore still cause denial of service once
it holds all 64 workers. There is no event-driven or nonblocking I/O loop and no
per-client rate limiting.

Loopback slow-client probe (`apps/bench/run_bench.py`, 4 half-sent requests
then one `/health` with a 1.5 s timeout, plus a 16-slow-connection mixed load;
2026-12-30 diagnostic run on the shared host):

| Server | fast request during 4 stalled clients | mixed load with 16 slow connections | detection (idle / trickle) |
|---|---|---|---|
| C | timed out (1.502 s) | 0/8 fast requests, 1001 ms p99 | 2.00 s / 2.00 s |
| Rust | timed out (1.502 s) | 0/8 fast requests, 1001 ms p99 | 2.01 s / 2.00 s |
| Quill | served (`< 0.001 s`) | ~24–30k rps, 0 errors, ~0.25 ms p99 | 0.50 s / 2.00 s |
| Go | served (`< 0.001 s`) | ~23–27k rps, 0 errors, ~0.29 ms p99 | 0.50 s / 2.10 s |

This is a loopback diagnostic, not a WAN or production capacity claim. Do not
expose these examples to untrusted networks when availability matters; for
production use an event-driven server or put a hardened reverse proxy in front.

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

## Concurrency model (NET-05)

The C and Rust implementations use four blocking worker threads and accept
one connection inline with `Connection: close` after one request:

| Server | Per-request deadline | Read behavior |
|---|---|---|
| C | ~2 s total (`READ_DEADLINE_MS`) | `poll` + `recv` until deadline |
| Rust | ~2 s total (`READ_DEADLINE`) | `set_read_timeout` per read, checked against a total deadline |
| Quill | 2 s total read, 2 s write, 100 ms / 1 MiB drain | nonblocking `poll_read`/`poll_write` + `try_send` |
| Go | 2 s total, 500 ms per read | goroutine per connection with `SetReadDeadline` |

Each connection is bounded in time and size: headers and bodies are capped at
8 KiB, a stalled or trickling request receives `408 Request Timeout`, and after
a response Quill half-closes and drains up to 1 MiB for 100 ms before closing.

**C and Rust remain vulnerable to queue-based delay:** slow or partial
connections queued ahead of a legitimate request occupy their four workers one
batch at a time, so a legitimate request waits roughly `ceil(N/4) * timeout`.

Quill (`server.quill`) now runs four nonblocking event loops. Each loop owns a
shared listening socket (listen backlog `SOMAXCONN`) and a `Map[int, Conn]` of
connection state (read buffer, queued output, deadline, drain counter); sockets
are set nonblocking, accepts are drained in a loop, partial writes are buffered
until `poll_write` reports writability, and up to 4096 connections per loop are
tracked. Slow clients therefore consume connection state, not worker threads,
so they no longer delay fast requests or exhaust a fixed pool. A client that
keeps replenishing connections is still bounded by memory, deadlines and the
per-loop connection cap; there is no per-client rate limiting.

Loopback diagnostics on the shared host (2026-12-30 phase 17 values for C,
Rust, Quill, Go; Quill event loop re-measured 2027-01-01 with 4 half-sent
requests then one `/health` with a 1.5 s timeout, a 16-slow-connection mixed
load, plus 200 slow clients):

| Server | fast request during 4 stalled clients | mixed load with 16 slow connections | 200 slow clients |
|---|---|---|---|
| C | timed out (1.502 s) | 0/8 fast requests, 1001 ms p99 | — |
| Rust | timed out (1.502 s) | 0/8 fast requests, 1001 ms p99 | — |
| Quill | served (`< 0.001 s`) | ~24–30k rps, 0 errors, ~0.25 ms p99 | 100/100 fast requests in 31 ms (~3.2k rps), 2.3 MB RSS, 200/200 bounded 408 |
| Go | served (`< 0.001 s`) | ~23–27k rps, 0 errors, ~0.29 ms p99 | — |

This is a loopback diagnostic, not a WAN or production capacity claim. These
examples are still not production HTTP servers; for production use a hardened
reverse proxy in front and keep read/write limits and deadlines explicit.

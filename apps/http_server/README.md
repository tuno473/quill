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

All three implementations use four blocking worker threads that accept and
process one connection inline, with `Connection: close` after one request:

| Server | Per-request deadline | Read behavior |
|---|---|---|
| C | ~2 s total (`READ_DEADLINE_MS`) | `poll` + `recv` until deadline |
| Rust | ~2 s total (`READ_DEADLINE`) | `set_read_timeout` per read, checked against a total deadline |
| Quill | 500 ms per-recv inactivity, ~2 s total | `net.set_timeout` + `SO_RCVTIMEO`, total deadline check |

Each connection is bounded in time (a stalled or trickling request gets a
`408 Request Timeout` and the worker is released), and header/body sizes are
bounded (8 KiB each). However, per-connection timeouts do **not** prevent
queue-based delay: slow or partial connections queued ahead of a legitimate
request occupy the four workers one batch at a time, so a legitimate request
waits roughly `ceil(N/4) * timeout`. A client that keeps replenishing slow
connections can therefore keep all workers busy and cause new requests to wait
or time out for as long as the traffic continues. There is no event-driven or
nonblocking I/O loop, no concurrency limit beyond the 4 workers, and no
per-client rate limiting.

Measured on loopback (16 slow connections ahead of one `/health` request,
2026-12-27, see `redteam/post/net05/evidence/net05_bounded.log`):

| Server | slow mode | burst `/health` delay | sustained probes (2 s client timeout) |
|---|---|---:|---|
| C | idle partial | 7.96 s | 0/3 succeeded |
| C | trickled | 7.96 s | 0/3 succeeded |
| Rust | idle partial | 8.06 s | 0/3 succeeded |
| Rust | trickled | 7.96 s | 0/3 succeeded |
| Quill | idle partial | 1.98 s | 2/3 succeeded |
| Quill | trickled | 8.02 s | 0/3 succeeded |

After the slow flood stopped, all three servers served `/health` again
immediately. Do not expose these examples to untrusted networks when
availability matters; for production use an event-driven server or put a
hardened reverse proxy in front.

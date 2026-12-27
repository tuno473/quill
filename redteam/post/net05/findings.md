# NET-05 empirical assessment (lead)

**Status:** Confirmed, unresolved design limitation (prior NET-05). Availability only; no memory corruption or unbounded allocation found.

## Mechanism

All three example HTTP servers use a fixed pool of four blocking workers that accept and process one connection inline:

- C: `apps/http_server/server.c` — `WORKERS 4` (line 32), `READ_DEADLINE_MS 2000` (line 680), per-request deadline from `now_ms() + 2000` (line 728), ~300 ms / 1 MiB drain (lines 822-824), `listen(fd, SOMAXCONN)` (line 930).
- Rust: `apps/http_server/rust_server.rs` — `WORKERS = 4` (line 19), `READ_DEADLINE = 2000 ms` (line 23), per-request deadline (line 166), ~300 ms / 1 MiB drain (lines 326-330), runtime listener backlog from std (not explicitly overridden).
- Quill: `apps/http_server/server.quill` — 4 `thread.spawn` workers (lines 400-403), per-recv inactivity timeout `net.set_timeout(c, 500)` (line 378), total deadline `+2000` ms (line 141), ~300 ms / 1 MiB drain (lines 108-111). Runtime listener backlog is `listen(fd, 64)` (`runtime/quill_rt.c:4617`).

Each connection's read time is bounded, but a slow or partial request still occupies a worker until its deadline. Connections queued before a legitimate client are accepted one at a time by those workers, so queueing N slow connections ahead of a legitimate request delays it by roughly `ceil(N/4) * timeout` (or by the per-read inactivity timeout when no trickle occurs).

## Reproduction

Servers must be built from the current sources first:

```bash
# C (existing binary in the assessment tree: apps/http_server/server)
./target/release/quill build apps/http_server/server.quill   # -> apps/http_server/.quill/server
# Rust binary: apps/http_server/server_rs
```

Run from the repository root, binding only to loopback clients:

```bash
python3 redteam/post/net05/pocs/net05_queue.py 18101 4 apps/http_server/server
python3 redteam/post/net05/pocs/net05_queue.py 18101 16 apps/http_server/server
python3 redteam/post/net05/pocs/net05_queue.py 18102 16 apps/http_server/server_rs
python3 redteam/post/net05/pocs/net05_queue.py 18103 16 apps/http_server/.quill/server
```

`net05_queue.py` opens N connections, sends a single partial request byte on each, then sends a complete `/health` request on a new connection and measures the response delay. `net05_probe.py` additionally tests trickled headers and staggered replacement.

Evidence logs (`redteam/post/net05/evidence/`) are excluded from this public copy; regenerate them with `net05_queue.py` and `net05_probe.py`.

## Measured results (2026-12-27, localhost)

| Server | Slow connections | Legitimate request delay |
|---|---:|---:|
| C | 4 | 2.30 s (probe variant: 2.202 s) |
| C | 16 | 9.21 s |
| Rust | 4 | 2.07 s (probe variant: 1.999 s) |
| Rust | 16 | 8.42 s |
| Quill | 4 | 0.56 s (probe variant: 0.453 s) |
| Quill | 16 | 2.21 s |

The Quill server is faster for non-trickling clients because its 500 ms inactivity timeout fires before the 2 s total deadline; a peer that trickles bytes within 500 ms can hold each worker up to the 2 s total deadline, approaching the C/Rust behavior.

The staggered replacement probe did not produce indefinite failure in its 5 s window (max observed delay 1.2 s, zero failed probes), because the probe's replacement loop leaves gaps; this does **not** establish that sustained slow traffic is harmless. The queueing behavior above establishes linear delay, and filling the listener backlog with slow connections produces delay/failure for new clients proportional to the number of queued connections.

## Release assessment

- **Not a memory-safety issue.** Per-request deadlines and bounded drain windows prevent unbounded connection occupancy; no unbounded allocation was found.
- **Not purely temporary if examples are deployed as network services.** Slow-client traffic can delay legitimate clients by seconds and, with enough queued connections, effectively starve the four workers for the duration of the attack. This is an availability/DoS limitation of the example servers, not of the Quill language/runtime itself.
- **Severity:** Low as a documented limitation of example applications; Medium for any deployment that exposes these example servers as production HTTP services and relies on their availability.
- **Recommendation:** Either (a) keep the examples clearly labeled as non-production and document the four-worker slow-client availability limitation loudly (including the fact that per-connection timeouts do not prevent queue-based starvation), or (b) if production use is intended, replace the blocking worker model with nonblocking/event-driven or bounded accept-queue handling plus a per-client concurrency limit. Do not describe the issue as fully mitigated by reduced drain time.

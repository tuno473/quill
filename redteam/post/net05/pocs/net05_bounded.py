#!/usr/bin/env python3
"""NET-05 bounded slow-client test (loopback only).

Starts one example HTTP server on an ephemeral loopback port, then:
  1. burst: opens N slow partial/trickled connections, sends one legitimate
     GET /health, and measures how long it waits (bounded timeout);
  2. sustained: keeps N slow connections alive (replacing them as the server
     times them out) for a bounded duration while legitimate probes run with a
     short client timeout, then verifies the server recovers once the slow
     flood stops.

Usage: net05_bounded.py SERVER_BIN [slow_count] [idle|trickle] [duration_s]
Defaults: slow_count=16, mode=idle, duration_s=6

The script is bounded in time, closes all sockets, and terminates/kills the
server it started. It always binds clients to 127.0.0.1.
"""
import select
import socket
import subprocess
import sys
import threading
import time

PARTIAL = b"GET /health HTTP/1.1\r\nHost: x\r\nX-Fill: "
LEGIT = b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n"


def free_port():
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def probe(port, timeout):
    """One legitimate /health request. Returns (ok, delay_s, detail)."""
    t0 = time.monotonic()
    s = None
    try:
        s = socket.create_connection(("127.0.0.1", port), timeout=timeout)
        s.settimeout(timeout)
        s.sendall(LEGIT)
        data = b""
        while b"\r\n" not in data:
            left = t0 + timeout - time.monotonic()
            if left <= 0:
                break
            s.settimeout(left)
            chunk = s.recv(4096)
            if not chunk:
                break
            data += chunk
        dt = time.monotonic() - t0
        line = data.split(b"\r\n", 1)[0].decode("latin1", "replace")
        return line.startswith("HTTP/1.1 200"), dt, line or "no-response"
    except OSError as e:
        return False, time.monotonic() - t0, f"{type(e).__name__}"
    finally:
        if s is not None:
            try:
                s.close()
            except OSError:
                pass


class SlowPool:
    def __init__(self, port, count, trickle):
        self.port = port
        self.count = count
        self.trickle = trickle
        self.socks = []
        self.next_send = []
        self.replacements = 0
        self.connect_failures = 0

    def _open_one(self):
        try:
            s = socket.create_connection(("127.0.0.1", self.port), timeout=1.0)
            s.sendall(PARTIAL)
            self.socks.append(s)
            self.next_send.append(time.monotonic() + 0.2)
        except OSError:
            self.connect_failures += 1

    def fill(self, bounded_seconds=5.0):
        end = time.monotonic() + bounded_seconds
        while len(self.socks) < self.count and time.monotonic() < end:
            before = len(self.socks)
            self._open_one()
            if len(self.socks) == before:
                time.sleep(0.02)

    def tick(self):
        kept, kept_next = [], []
        for s, ns in zip(self.socks, self.next_send):
            dead = False
            try:
                r, _, _ = select.select([s], [], [], 0)
                if r:
                    try:
                        s.recv(4096)
                    except OSError:
                        pass
                    dead = True  # readable: server answered (408) or closed
            except OSError:
                dead = True
            if dead:
                self.replacements += 1
                try:
                    s.close()
                except OSError:
                    pass
            else:
                kept.append(s)
                kept_next.append(ns)
        self.socks, self.next_send = kept, kept_next
        if self.trickle:
            now = time.monotonic()
            for i, s in enumerate(self.socks):
                if now >= self.next_send[i]:
                    try:
                        s.sendall(b"a")
                        self.next_send[i] = now + 0.2
                    except OSError:
                        pass
        self.fill()

    def close(self):
        for s in self.socks:
            try:
                s.close()
            except OSError:
                pass
        self.socks, self.next_send = [], []


def wait_ready(port, proc):
    end = time.monotonic() + 5.0
    while time.monotonic() < end:
        if proc.poll() is not None:
            raise RuntimeError(f"server exited early rc={proc.returncode}")
        ok, _, _ = probe(port, 0.3)
        if ok:
            return True
    return False


def main():
    if len(sys.argv) < 2:
        print(__doc__)
        return 2
    server = sys.argv[1]
    slow_n = int(sys.argv[2]) if len(sys.argv) > 2 else 16
    mode = sys.argv[3] if len(sys.argv) > 3 else "idle"
    duration = float(sys.argv[4]) if len(sys.argv) > 4 else 6.0
    if mode not in ("idle", "trickle") or slow_n < 1 or duration <= 0:
        print("invalid arguments")
        return 2
    trickle = mode == "trickle"
    port = free_port()
    proc = subprocess.Popen([server, str(port)], stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL)
    pool = None
    try:
        if not wait_ready(port, proc):
            print("server did not become ready")
            return 1
        ok, base, detail = probe(port, 2.0)
        print(f"server={server} port={port} slow={slow_n} mode={mode} "
              f"duration={duration:.1f}s baseline_ok={ok} baseline_delay={base:.3f}s {detail}")

        # ---- burst: all workers busy, one legitimate probe behind them ----
        pool = SlowPool(port, slow_n, trickle)
        pool.fill()
        time.sleep(0.1)
        stop = threading.Event()

        def maintain():
            while not stop.is_set():
                pool.tick()
                time.sleep(0.02)

        m = threading.Thread(target=maintain, daemon=True)
        m.start()
        ok, dt, detail = probe(port, 30.0)
        stop.set()
        m.join(timeout=2.0)
        print(f"burst: slow={slow_n} mode={mode} legit_ok={ok} legit_delay={dt:.3f}s "
              f"resp={detail} slow_replacements={pool.replacements}")
        pool.close()
        pool = None
        wait_ready(port, proc)

        # ---- sustained: keep N slow connections alive for `duration` ----
        pool = SlowPool(port, slow_n, trickle)
        pool.fill()
        attack_stop = threading.Event()
        probes = []

        def attack():
            end = time.monotonic() + duration
            while time.monotonic() < end and not attack_stop.is_set():
                pool.tick()
                time.sleep(0.02)
            attack_stop.set()

        def legit_loop():
            while not attack_stop.is_set():
                ok, dt, detail = probe(port, 2.0)
                probes.append((ok, dt, detail))
                time.sleep(0.3)

        ta = threading.Thread(target=attack, daemon=True)
        tp = threading.Thread(target=legit_loop, daemon=True)
        ta.start()
        tp.start()
        ta.join(timeout=duration + 5.0)
        attack_stop.set()
        tp.join(timeout=5.0)
        repl = pool.replacements
        slow_cf = pool.connect_failures
        pool.close()
        pool = None
        attack_stop.set()
        ok_n = sum(1 for o, _, _ in probes if o)
        fail_n = len(probes) - ok_n
        delays = sorted(d for _, d, _ in probes)
        max_d = max((d for _, d, _ in probes), default=0.0)
        med_d = delays[len(delays) // 2] if delays else 0.0
        print(f"sustained: duration={duration:.1f}s probes={len(probes)} ok={ok_n} "
              f"failed={fail_n} max_delay={max_d:.3f}s median={med_d:.3f}s "
              f"slow_replacements={repl} slow_connect_failures={slow_cf}")

        # ---- recovery after the flood stops ----
        t0 = time.monotonic()
        rec_ok = False
        while time.monotonic() - t0 < 10.0:
            ok, dt, detail = probe(port, 2.0)
            if ok:
                rec_ok = True
                print(f"recovery: ok after {time.monotonic() - t0:.3f}s (probe delay {dt:.3f}s)")
                break
            time.sleep(0.1)
        if not rec_ok:
            print("recovery: FAILED within 10s")
        return 0 if rec_ok else 1
    finally:
        if pool is not None:
            pool.close()
        try:
            proc.terminate()
            proc.wait(timeout=2.0)
        except Exception:
            try:
                proc.kill()
                proc.wait(timeout=2.0)
            except Exception:
                pass


if __name__ == "__main__":
    sys.exit(main())

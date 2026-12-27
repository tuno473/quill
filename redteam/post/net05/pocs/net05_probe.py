import socket, subprocess, sys, time, threading
port = int(sys.argv[1])
srv = subprocess.Popen([sys.argv[2], str(port)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    for _ in range(100):
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=0.5); s.close(); break
        except OSError: time.sleep(0.05)
    slow = []
    for i in range(4):
        s = socket.create_connection(("127.0.0.1", port), timeout=2)
        s.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n")
        slow.append(s)
    time.sleep(0.1)
    t0 = time.time()
    s5 = socket.create_connection(("127.0.0.1", port), timeout=10)
    s5.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n")
    data = s5.recv(4096)
    dt = time.time() - t0
    print(f"legit request with 4 slow clients: {dt:.3f}s first-line={data.splitlines()[0] if data else b'NONE'}")
    s5.close()
    # now test sustained starvation: replace slow clients as they expire for 5s
    stop = time.time() + 5
    delays = []
    def legit_probe():
        while time.time() < stop:
            t = time.time()
            try:
                c = socket.create_connection(("127.0.0.1", port), timeout=10)
                c.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n")
                r = c.recv(4096); c.close()
                delays.append((time.time()-t, bool(r)))
            except Exception as e:
                delays.append((time.time()-t, False))
            time.sleep(0.3)
    th = threading.Thread(target=legit_probe); th.start()
    deadline_swap = time.time() + 4.5
    while time.time() < deadline_swap:
        time.sleep(1.2)
        for i in range(len(slow)):
            try: slow[i].close()
            except Exception: pass
        slow = []
        for i in range(4):
            try:
                s = socket.create_connection(("127.0.0.1", port), timeout=2)
                s.sendall(b"G")
                slow.append(s)
            except Exception: pass
    th.join()
    for s in slow: s.close()
    print(f"sustained slow-client probes={len(delays)} max_delay={max(d for d,_ in delays):.3f}s failed={sum(1 for _,ok in delays if not ok)} median={sorted(d for d,_ in delays)[len(delays)//2]:.3f}s")
finally:
    srv.terminate()
    try: srv.wait(timeout=2)
    except Exception: srv.kill()

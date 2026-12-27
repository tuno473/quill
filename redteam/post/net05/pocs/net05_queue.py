import socket, subprocess, sys, time
port = int(sys.argv[1]); n = int(sys.argv[2])
srv = subprocess.Popen([sys.argv[3], str(port)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    for _ in range(100):
        try:
            s = socket.create_connection(("127.0.0.1", port), timeout=0.5); s.close(); break
        except OSError: time.sleep(0.05)
    slow = []
    for i in range(n):
        s = socket.create_connection(("127.0.0.1", port), timeout=2)
        s.sendall(b"G")
        slow.append(s)
    t0 = time.time()
    legit = socket.create_connection(("127.0.0.1", port), timeout=60)
    legit.sendall(b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n")
    data = legit.recv(4096)
    print(f"n_slow={n} legit_delay={time.time()-t0:.2f}s resp={data.splitlines()[0] if data else b'NONE'}")
    legit.close()
finally:
    for s in slow: s.close()
    srv.terminate()
    try: srv.wait(timeout=2)
    except Exception: srv.kill()

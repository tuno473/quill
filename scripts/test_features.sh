#!/usr/bin/env bash
# Tests for phase-2 language features: macros, generics, traits, closures,
# threads and TCP sockets. Exit codes: 0 PASS, 1 FAIL, 77 SKIP.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
Q="$ROOT/target/release/quill"
[ -x "$Q" ] || { echo "error: build the compiler first (cargo build --release)"; exit 2; }
TIMEOUT="${TEST_TIMEOUT:-120}"
if ! command -v timeout >/dev/null 2>&1; then
    echo "SKIP feature tests: timeout(1) is required"
    exit 77
fi
if ! command -v python3 >/dev/null 2>&1; then
    echo "SKIP feature tests: python3 is required"
    exit 77
fi
run_bounded() { timeout -k 5 "$TIMEOUT" "$@"; }
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cd "$work"
fail=0
pass() { echo "ok   $1"; }
bad()  { echo "FAIL $1"; fail=1; }

# --- 1. macros (basic and nested) -------------------------------------------
cat > macro.quill <<'QEOF'
macro double(x) { x + x }
macro quad(x) { double!(double!(x)) }
fn main() {
    println(double!(21));
    println(quad!(3));
}
QEOF
out="$(run_bounded "$Q" run macro.quill 2>&1)" || { bad "macro run"; echo "$out"; }
if [ "$out" = $'42\n12' ]; then pass "macros (basic + nested)"; else bad "macros: got '$out'"; fi

# --- 2. generics: fn, struct, enum, explicit args and inference -------------
cat > gen.quill <<'QEOF'
fn id[T](x: T) -> T { x }
struct Box[T] { value: T }
enum Maybe[T] { Just(T), Nothing }
fn main() {
    println(id[int](5));
    println(id(7));
    let b = Box[int] { value: 9 };
    println(b.value);
    let m: Maybe[int] = Maybe[int].Just(3);
    match m {
        Maybe.Just(v) => println(v),
        Maybe.Nothing => println(0),
    }
    let n: Maybe[int] = Maybe[int].Nothing;
    match n {
        Maybe.Just(v) => println(v),
        Maybe.Nothing => println(1),
    }
}
QEOF
out="$(run_bounded "$Q" run gen.quill 2>&1)" || { bad "generics run"; echo "$out"; }
if [ "$out" = $'5\n7\n9\n3\n1' ]; then pass "generics (fn/struct/enum, explicit + inferred)"; else bad "generics: got '$out'"; fi

# --- 3. traits and bounds ---------------------------------------------------
cat > trait.quill <<'QEOF'
trait Show { fn show(self) -> str; }
struct Point { x: int, y: int }
impl Show for Point {
    fn show(self) -> str { "Point" }
}
fn render[T: Show](v: T) -> str { v.show() }
fn main() {
    let p = Point { x: 1, y: 2 };
    println(render(p));
    println(p.show());
}
QEOF
out="$(run_bounded "$Q" run trait.quill 2>&1)" || { bad "traits run"; echo "$out"; }
if [ "$out" = $'Point\nPoint' ]; then pass "traits and generic bounds"; else bad "traits: got '$out'"; fi

# --- 4. closures: capture and passing to a function -------------------------
cat > closure.quill <<'QEOF'
fn apply(f: fn(int) -> int, x: int) -> int { f(x) }
fn main() {
    let k = 10;
    let addk = |x: int| -> int { x + k };
    println(addk(5));
    println(apply(addk, 7));
}
QEOF
out="$(run_bounded "$Q" run closure.quill 2>&1)" || { bad "closures run"; echo "$out"; }
if [ "$out" = $'15\n17' ]; then pass "closures (capture + passed to fn)"; else bad "closures: got '$out'"; fi

# --- 5. threads -------------------------------------------------------------
cat > thread.quill <<'QEOF'
fn work() { println("thread ran"); }
fn main() {
    let h = thread.spawn(|| { println("thread ran"); });
    thread.join(h);
    println("done");
}
QEOF
out="$(run_bounded "$Q" run thread.quill 2>&1)" || { bad "threads run"; echo "$out"; }
if [ "$out" = $'thread ran\ndone' ]; then pass "thread.spawn + thread.join"; else bad "threads: got '$out'"; fi

# --- 6. TCP client/server (single process, thread server) -------------------
PORT="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')"
cat > net.quill <<QEOF
fn server(port: int) {
    let l = net.tcp_listen(port);
    let c = net.accept(l);
    let msg = net.recv(c, 64);
    println(msg);
    net.send(c, "pong");
    net.close(c);
    net.close(l);
}
fn main() {
    let h = thread.spawn(|| { server($PORT); });
    time.sleep_ms(100);
    let c = net.tcp_connect("127.0.0.1", $PORT);
    net.send(c, "ping");
    let r = net.recv(c, 64);
    println(r);
    net.close(c);
    thread.join(h);
}
QEOF
out="$(run_bounded "$Q" run net.quill 2>&1)" || { bad "net run"; echo "$out"; }
if [ "$out" = $'ping\npong' ]; then pass "TCP client/server (listen/accept/connect/send/recv)"; else bad "net: got '$out'"; fi

# --- 6b. shared TCP listener across threads (tcp_listen_shared) -------------
PORT2="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')"
cat > net_shared.quill <<QEOF
fn serve(port: int) {
    let l = net.tcp_listen_shared(port);
    let c = net.accept(l);
    let msg = net.recv(c, 64);
    net.send(c, "echo:" + msg);
    net.close(c);
}
fn main() {
    let h1 = thread.spawn(|| { serve($PORT2); });
    let h2 = thread.spawn(|| { serve($PORT2); });
    time.sleep_ms(100);
    let c1 = net.tcp_connect("127.0.0.1", $PORT2);
    net.send(c1, "one");
    let r1 = net.recv(c1, 64);
    net.close(c1);
    let c2 = net.tcp_connect("127.0.0.1", $PORT2);
    net.send(c2, "two");
    let r2 = net.recv(c2, 64);
    net.close(c2);
    thread.join(h1);
    thread.join(h2);
    println(r1);
    println(r2);
}
QEOF
out="$(run_bounded "$Q" run net_shared.quill 2>&1)" || { bad "net shared listener run"; echo "$out"; }
if [ "$out" = $'echo:one\necho:two' ]; then pass "TCP shared listener (tcp_listen_shared across threads)"; else bad "net shared listener: got '$out'"; fi

# --- 6c. bounded network I/O, half-close and connect timeout ---------------
PORT3="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')"
PORT4="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')"
cat > net_timeout.quill <<QEOF
fn server(port: int) {
    let l = net.tcp_listen(port);
    let c = net.accept(l);
    let st = net.set_timeout(c, 100);
    let t0 = time.clock_ms();
    let timed = net.recv(c, 64);
    let t1 = time.clock_ms();
    let bounded = (t1 - t0) >= 70 && (t1 - t0) < 2000;
    println("timeout:" + (st && timed.len() == 0 && bounded).to_str());
    net.set_timeout(c, 0);
    let msg = net.recv(c, 64);
    let eof = net.recv(c, 64);
    println("half:" + msg + ":" + eof.len().to_str());
    net.send(c, "reply");
    net.shutdown(c, 1);
    net.close(c);
    net.close(l);
}
fn main() {
    let h = thread.spawn(|| { server($PORT3); });
    time.sleep_ms(100);
    let c = net.tcp_connect_timeout("127.0.0.1", $PORT3, 1000);
    println("connected:" + (c >= 0).to_str());
    time.sleep_ms(250);
    net.send(c, "bye");
    net.shutdown(c, 1);
    println("got:" + net.recv(c, 64));
    net.close(c);
    let t0 = time.clock_ms();
    let bad = net.tcp_connect_timeout("127.0.0.1", $PORT4, 150);
    let dt = time.clock_ms() - t0;
    println("refused:" + (bad < 0 && dt < 1500).to_str());
    let t1 = time.clock_ms();
    let unreachable = net.tcp_connect_timeout("192.0.2.1", 81, 150);
    let dt2 = time.clock_ms() - t1;
    println("unreachable:" + (unreachable < 0 && dt2 < 1500).to_str());
    println("invalid:" + (!net.set_timeout(-1, 10) && !net.shutdown(c, 5)).to_str());
    thread.join(h);
}
QEOF
out="$(run_bounded "$Q" run net_timeout.quill 2>&1)" || { bad "net timeout run"; echo "$out"; }
want=$'connected:true\ntimeout:true\nhalf:bye:0\ngot:reply\nrefused:true\nunreachable:true\ninvalid:true'
if [ "$out" = "$want" ]; then pass "TCP timeout, half-close and connect timeout"; else bad "net timeout: got '$out'"; fi

# --- 6d. recoverable recv: data / EOF / timeout / error ---------------------
PORT5="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()')"
cat > net_try_recv.quill <<QEOF
fn server(port: int) {
    let l = net.tcp_listen(port);
    let c = net.accept(l);
    let st = net.set_timeout(c, 100);
    let first = net.try_recv(c, 64);
    println("data:" + first.unwrap());
    let t0 = time.clock_ms();
    let timed = net.try_recv(c, 64);
    let dt = time.clock_ms() - t0;
    println("timeout:" + (st && timed.is_err() && timed.unwrap_err() == "timeout" && dt >= 70 && dt < 2000).to_str());
    // Timeout is recoverable: clear it and receive the next bytes.
    net.set_timeout(c, 0);
    let second = net.try_recv(c, 64);
    println("retry:" + second.unwrap());
    // Peer half-closed its write side: clean EOF, not an error.
    let eof = net.try_recv(c, 64);
    println("eof:" + (eof.is_ok() && eof.unwrap().len() == 0).to_str());
    net.send(c, "answer");
    net.shutdown(c, 1);
    net.close(c);
    net.close(l);
}
fn main() {
    let h = thread.spawn(|| { server($PORT5); });
    time.sleep_ms(100);
    let c = net.tcp_connect_timeout("127.0.0.1", $PORT5, 1000);
    net.send(c, "hello");
    time.sleep_ms(250);
    net.send(c, "again");
    net.shutdown(c, 1);
    let reply = net.try_recv(c, 64);
    println("reply:" + reply.unwrap());
    net.close(c);
    let bad = net.try_recv(-1, 16);
    let zero = net.try_recv(c, 16);
    println("invalid:" + (bad.is_err() && bad.unwrap_err() == "invalid argument" && zero.is_err()).to_str());
    println("legacy:" + net.recv(-1, 16).len().to_str());
    thread.join(h);
}
QEOF
out="$(run_bounded "$Q" run net_try_recv.quill 2>&1)" || { bad "net try_recv run"; echo "$out"; }
want=$'data:hello
timeout:true
retry:again
eof:true
reply:answer
invalid:true
legacy:0'
if [ "$out" = "$want" ]; then pass "TCP try_recv (data, EOF, timeout, error, recovery)"; else bad "net try_recv: got '$out'"; fi

# --- 6e. compiler regressions: mangle, inference, macro budget --------------
cat > collide.quill <<'QEOF'
struct arr_int { x: int }
struct Box[T] { value: T }
trait Show { fn show(self) -> str; }
impl Show for arr_int { fn show(self) -> str { return "S:" + self.x.to_str(); } }
impl Show for [int] { fn show(self) -> str { return "A:" + self.len().to_str(); } }
fn main() {
    let a = Box[arr_int] { value: arr_int { x: 1 } };
    let b = Box[[int]] { value: [1, 2] };
    println(a.value.x.to_str());
    println(b.value.len().to_str());
    let x = arr_int { x: 3 };
    let y = [1, 2, 3, 4];
    println(x.show());
    println(y.show());
}
QEOF
out="$(run_bounded "$Q" run collide.quill 2>&1)" || { bad "mangle collisions run"; echo "$out"; }
if [ "$out" = $'1\n2\nS:3\nA:4' ]; then pass "mangled type names do not collide (user name vs array/generic)"; else bad "mangle collisions: got '$out'"; fi

cat > geninfer.quill <<'QEOF'
struct Box[T] { value: T }
enum Maybe[T] { Just(T), Nothing }
trait Show { fn show(self) -> str; }
impl Show for Box[int] { fn show(self) -> str { return self.value.to_str(); } }
fn id[T](x: T) -> T { return x; }
fn get[T](b: Box[T]) -> T { return b.value; }
fn mk[T](v: T) -> Box[T] { return Box[T] { value: v }; }
fn make() -> Box[int] { return Box[int] { value: 7 }; }
fn first[T](m: Maybe[T], d: T) -> T {
    match m { Maybe.Just(v) => { return v; }, Maybe.Nothing => { return d; } }
}
fn main() {
    var a: [str] = ["hi"];
    println(id(a.remove(0)));
    println(id("x".upper()));
    var b: [str] = ["yo"];
    println(id(b.pop()));
    let bx = Box { value: 5 };
    println(get(bx));
    println(get(mk(9)));
    println(make().show());
    println(first(Maybe[str].Just("m"), "d"));
    let m: Map[str, int] = Map.new();
    m.set("k", 4);
    println(id(m.get_or("k", 3)));
}
QEOF
out="$(run_bounded "$Q" run geninfer.quill 2>&1)" || { bad "generic inference run"; echo "$out"; }
if [ "$out" = $'hi\nX\nyo\n5\n9\n7\nm\n4' ]; then pass "inference: array methods, generic struct/enum, concrete trait dispatch"; else bad "generic inference: got '$out'"; fi

cat > regmod.quill <<'QEOF'
fn f() -> str { return "a".upper(); }
QEOF
cat > modclosure.quill <<'QEOF'
import regmod;
fn main() {
    let k = regmod.f() + "x";
    let g = |z: str| -> str { k + z };
    println(g("y"));
}
QEOF
out="$(run_bounded "$Q" run modclosure.quill 2>&1)" || { bad "module call closure run"; echo "$out"; }
if [ "$out" = "Axy" ]; then pass "module call result captured by closure"; else bad "module call closure: got '$out'"; fi

cat > jsonclosure.quill <<'QEOF'
import json;
fn main() {
    let j = json.parse("{\"a\": 1}");
    let k = j.get("a").as_int();
    let f = |z: int| -> int { k + z };
    println(f(1));
}
QEOF
out="$(run_bounded "$Q" run jsonclosure.quill 2>&1)" || { bad "json closure run"; echo "$out"; }
if [ "$out" = "2" ]; then pass "json module result captured by closure"; else bad "json closure: got '$out'"; fi

# Exponential macro expansion must fail fast with E260 instead of hanging/OOM.
cat > macrobudget.quill <<'QEOF'
macro d(x) { x + x }
QEOF
nested="1"
for _ in $(seq 1 20); do nested="d!($nested)"; done
printf 'fn main() { let a = %s; println(a); }\n' "$nested" >> macrobudget.quill
out="$(run_bounded "$Q" check macrobudget.quill 2>&1)" && rc=0 || rc=$?
if [ "$rc" -ne 0 ] && [ "$(printf '%s' "$out" | grep -c 'E260')" -eq 1 ] && printf '%s' "$out" | grep -q 'node budget'; then
    pass "macro expansion is bounded by a node budget (E260, reported once)"
else
    bad "macro node budget: rc=$rc output=$out"
fi
cat > macrorec.quill <<'QEOF'
macro f(x) { f!(x) + f!(x) }
fn main() { println(f!(1)); }
QEOF
out="$(run_bounded "$Q" check macrorec.quill 2>&1)" && rc=0 || rc=$?
if [ "$rc" -ne 0 ] && [ "$(printf '%s' "$out" | grep -c 'exceeded depth')" -eq 1 ]; then
    pass "recursive macro reports depth error once (E260)"
else
    bad "recursive macro depth: rc=$rc output=$out"
fi

# --- 7. diagnostics ---------------------------------------------------------
expect_code() {
    local name="$1" code="$2" file="$3"
    local out rc=0
    out="$(run_bounded "$Q" check "$file" 2>&1)" || rc=$?
    if [ "$rc" -ne 0 ] && printf '%s' "$out" | grep -q "error\[$code\]"; then
        pass "$name ($code)"
    else
        bad "$name: expected $code, rc=$rc output=$out"
    fi
}
cat > err_bound.quill <<'QEOF'
trait Show { fn show(self) -> str; }
struct P { x: int }
fn render[T: Show](v: T) -> str { v.show() }
fn main() { let p = P { x: 1 }; println(render(p)); }
QEOF
expect_code "missing trait impl/bound" E270 err_bound.quill
cat > err_thread.quill <<'QEOF'
fn main() { let k = 1; let h = thread.spawn(|| { println(k); }); thread.join(h); }
QEOF
expect_code "capture in thread.spawn" E267 err_thread.quill
cat > err_lambda.quill <<'QEOF'
fn main() { let f = |x| x + 1; println(f(1)); }
QEOF
expect_code "untyped lambda parameter" E266 err_lambda.quill
cat > err_nested.quill <<'QEOF'
fn main() {
    let f = |x: int| -> int { let g = |y: int| -> int { y }; g(x) };
    println(f(1));
}
QEOF
expect_code "nested closure" E269 err_nested.quill

exit "$fail"

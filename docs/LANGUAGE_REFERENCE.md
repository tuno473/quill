# Quill Language Reference (v0.1.0 Experimental Release)

This reference describes the language and toolchain as implemented and verified
for the **experimental v0.1.0 release** on the primary validated environment:
**Arch Linux and Arch-based distributions (x86_64)**, validated on CachyOS
Linux. Other Linux distributions, macOS and Windows have not received
equivalent native validation and are not guaranteed to work; see
[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md). Older documents in `docs/` describe
earlier milestones; where they conflict, this reference,
[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md) and
[RELEASE_READINESS_REPORT.md](RELEASE_READINESS_REPORT.md) take precedence.

## 1. Source and execution model

Quill source files use the `.quill` extension. A program's entry point is
`fn main()` (optionally `fn main() -> Result[(), E]`). The compiler is written in
Rust, emits C, and invokes a C compiler (`gcc` or `clang`) plus the runtime
`runtime/quill_rt.{h,c}` to produce a native executable.

Two backends exist:

- **Typed-HIR backend** (default for `build`/`run`/`test`, and the only backend
  for `check`/`verify`). Supports `Option`/`Result`/`?`.
- **Legacy backend**, selected with `QUILL_BACKEND=legacy` for `build`/`run`/
  `test`. Frozen; no `Option`/`Result`/`?`.

`quill check` runs lexing, parsing, typechecking and codegen preparation without
invoking C.

## 2. Types

| Type | Meaning |
|---|---|
| `int` | signed 64-bit integer (`int64_t`) |
| `float` | IEEE-754 double (`f64`) |
| `bool` | `true` / `false` |
| `str` | immutable UTF-8 string value (reference-counted; byte-indexed) |
| `()` | unit type |
| `[T]` | growable array of `T` |
| `Map[K, V]` | hash map; `K` must be hashable: `int`, `str`, `bool`, `()`, or a struct/enum of those (no `float`) |
| `Json` | dynamic JSON value |
| `Option[T]` | `Some(v)` or `None` |
| `Result[T, E]` | `Ok(v)` or `Err(e)` |
| struct / enum | user-defined nominal types, optionally generic |
| `fn(T1, ...) -> R` | function value type (closures and named functions) |

Strings: `len()`, indexing and `slice` use **bytes**; `char_at`, `chars()` and
`char_len()` use **Unicode code points**. `upper`/`lower` fold full Unicode
(Unicode 16 case tables with an ASCII fast path); grapheme clusters are not
supported.

## 3. Variables and bindings

```quill
let x = 10;              // immutable
var y = 0;               // mutable
let n: int = 5;          // explicit type
var list: [str] = [];    // empty array needs a type
var m: Map[str, int] = Map.new();
```

Fields, array indices and map entries can be assigned when the base binding is
`var`: `p.x = 1; list[0] = "a"; m["k"] = 2;`.

## 4. Operators and checked arithmetic

- Arithmetic: `+ - * / %`, unary `-`; `+` concatenates strings.
- Comparison: `== != < <= > >=`; logical: `&& || !`.
- Compound assignment: `+= -= *= /=`.
- Casts: `as` between `int` and `float`.
- Ranges: `a..b` (exclusive end), `a..=b` (inclusive end), usable in `for`.

`int` arithmetic has **defined semantics, identical in debug and release**:
`+ - *`, unary negation and `abs` panic with `"integer overflow"` on overflow;
`/` and `%` panic on a zero divisor and on `MIN / -1` / `MIN % -1`. Constant
overflow or division by zero is a compile-time diagnostic (`E143`/`E144`).
`float as int` and `to_int` panic for non-finite or out-of-range values; `int
as float` is the standard IEEE conversion.

For intentional wrapping or saturation, `int` has `wrapping_add`,
`wrapping_sub`, `wrapping_mul`, `saturating_add`, `saturating_sub`,
`saturating_mul`.

## 5. Control flow

```quill
if cond { ... } else if other { ... } else { ... }
let v = if cond { 1 } else { 2 };    // if as an expression

while cond { ... }
loop { break; }
for i in 0..10 { ... }
for i in 0..=10 { ... }
for x in array { ... }
```

`break`, `continue` and `return` are supported. `return` with no value returns
`()`.

`for` iterates ranges and arrays. It does not iterate `Map` or `str` directly:
use `map.keys()`/`map.values()` or `str.chars()`/`str.lines()`.

## 6. Functions and contracts

```quill
fn add(a: int, b: int) -> int {
    a + b                    // implicit return of the last expression
}

fn fact(n: int) -> int
    requires { n >= 0 }
    ensures { result >= 1 }
{
    if n <= 1 { return 1; }
    return n * fact(n - 1)
}
```

- A function without `->` returns `()`.
- `requires { cond }` is checked on entry; `ensures { cond }` is checked before
  each `return` with `result` bound to the returned value. Both are **runtime**
  checks today. There is no static/formal verifier.
- Functions can recurse and be generic (`fn id[T](x: T) -> T { x }`).

## 7. Structs, enums and `match`

```quill
struct Point { x: int, y: int }

enum Shape {
    Circle(float),
    Rect { w: float, h: float },
    Dot,
}

fn area(s: Shape) -> float {
    return match s {
        Shape.Circle(r) => 3.0 * r * r,
        Shape.Rect { w, h } => w * h,
        Shape.Dot => 0.0,
    };
}
```

- Struct literals: `Point { x: 1, y: 2 }`; fields via `p.x`.
- Enum variants: unit (`Shape.Dot`), tuple (`Op.Add(a, b)`) or named fields
  (`Shape.Rect { w, h }`); construct as `Shape.Circle(2.0)`.
- `match` supports literal patterns (`int`, `str`, `bool`), `_`, `if` guards,
  and enum/variant patterns. Enum/variant coverage is checked statically
  (`E187`, non-exhaustive match); include all variants or a `_` arm.
- Nested enum patterns such as `Some(Some(x))` are not supported; bind the
  field and `match` again.
- Generic structs/enums: `struct Box[T] { value: T }`,
  `enum Maybe[T] { Just(T), Nothing }`, used as `Box[int]`,
  `Maybe[str].Just("x")`; type arguments are often inferred (`Box { value: 5 }`).

## 8. Macros, traits and closures

Macros (token substitution, bounded expansion):

```quill
macro double(x) { x + x }
macro quad(x) { double!(double!(x)) }

fn main() {
    println(double!(21));   // 42
    println(quad!(3));      // 12
}
```

Expansion is limited by a node budget and recursion depth; violations report
`E260` once instead of hanging.

Traits and generic bounds:

```quill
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
```

Traits can be implemented for concrete user types, arrays (`[int]`) and generic
instantiations (`Box[int]`).

Closures capture by value and can be stored, called and passed to functions:

```quill
fn apply(f: fn(int) -> int, x: int) -> int { f(x) }

fn main() {
    let k = 10;
    let addk = |x: int| -> int { x + k };
    println(addk(5));       // 15
    println(apply(addk, 7)); // 17
}
```

## 9. Option, Result and `?`

```quill
fn half(n: int) -> Result[int, str] {
    if n % 2 == 0 { return Ok(n / 2); }
    return Err("odd");
}

fn chain(n: int) -> Result[int, str] {
    let a = half(n)?;
    let b = half(a)?;
    return Ok(b + 10);
}

fn first_pair(xs: [Option[int]]) -> Option[int] {
    let a = xs[0]?;
    let b = xs[1]?;
    return Some(a + b);
}
```

- Constructors: `Some(v)` / `None` / `Option.Some(v)` / `Option.None`;
  `Ok(v)` / `Err(e)` / `Result.Ok(v)` / `Result.Err(e)`.
- `Option` methods: `is_some is_none unwrap expect(msg) unwrap_or(default)
  ok_or(err)`.
- `Result` methods: `is_ok is_err unwrap expect(msg) unwrap_err unwrap_or(default)
  ok() err()`.
- Postfix `?` propagates `None` or `Err(e)` from a function whose return type
  matches (`Option[T]` or `Result[T, E]`). Inside `fn main() -> Result[(), E]`,
  `?` returns early with the error.
- `unwrap`/`expect` panic on the wrong variant.

## 10. Modules

```quill
import json;
import helper;
import helper as h;
```

A local module `helper.quill` is resolved next to the importing file or under
`src/`. Call as `helper.fn_name()`; alias with `import helper as h;`.
A dependency cycle or missing module is a compile error.

## 11. Standard library

### Global builtins

`print(...)`, `println(...)`, `eprint(...)`, `len(x)`,
`str(x)`/`to_str(x)`, `int(x)`, `float(x)`, `abs`, `min`, `max`, `sqrt`, `pow`,
`floor`, `ceil`, `round`, `sin`, `cos`, `tan`, `log`, `exp`,
`panic(msg)`, `assert(cond)`, `read_line()`, `read_file(path)` (returns
`""` on error), `write_file(path, data) -> bool`, `args()`, `clock_ms()`,
`random(lo, hi)`, `exit(code)`.

### `json`

```quill
import json;
let cfg = json.parse(raw);          // panics on invalid JSON
let res = json.try_parse(raw);      // Result[Json, str]
let ok = json.is_valid(raw);        // strict syntactic check, never panics
let s = json.stringify(cfg);
```

Constructors: `json.null()`, `json.bool(b)`, `json.int(n)`, `json.float(x)`,
`json.str(s)`, `json.object()`, `json.array()`.

`Json` methods: `kind() is_null() len() as_int() as_float() as_bool() as_str()
get(k) get_or(k, default) has(k) at(i) set(k, v) push(v) stringify() pretty()`.
Accessors panic on a type mismatch. `get` on a missing key returns a JSON
null-like value; use `has`/`get_or`. Parsing depth is limited to 400.

JSON refcounts are atomic, so a shared graph may be **read** concurrently from
several threads (`get`/`at`/`as_*`). Mutating the same graph from more than one
thread is unsupported.

### `fs`

`fs.read(path) -> str` (returns `""` on error), `fs.try_read(path) ->
Result[str, str]`, `fs.write(path, data) -> bool`, `fs.write_atomic(path, data)
-> bool`, `fs.append(path, data) -> bool`, `fs.exists(path) -> bool`,
`fs.is_dir(path) -> bool`, `fs.is_symlink(path) -> bool`,
`fs.remove(path) -> bool`, `fs.mkdir(path) -> bool`, `fs.list_dir(path) ->
[str]` (alias `fs.list`).

`fs.write_atomic` writes a temp file in the same directory, `fsync`s and
replaces via `rename` (POSIX) or `_commit` + `MoveFileExA` (Windows). It is not
a lock: concurrent read-modify-write can lose updates.

### `os` (alias `cli`)

`os.args() -> [str]` (program name at index 0), `os.env(name) -> str` (alias
`os.getenv`; empty if unset), `os.cwd() -> str`, `os.platform() -> str`, `os.exit(code)` (returns
`never`), `os.sleep_ms(ms)`.

### `time`

`time.clock_ms() -> int` (monotonic milliseconds), `time.unix()`/`time.now() ->
int` (Unix seconds), `time.sleep_ms(ms)`.

### `math`

`math.pi()`, `math.e()`, `math.abs(x)`, `math.min(a, b)`, `math.max(a, b)`,
`math.sqrt/pow/floor/ceil/round/sin/cos/tan/log/log2/log10/exp/atan2`.

### `thread`

```quill
let h = thread.spawn(|| { work(); });
// ...
thread.join(h);
```

`thread.spawn` takes a closure literal with no parameters and returns a handle
(int) for `thread.join`. Closures passed to `thread.spawn` cannot capture
variables (`E267`) and nested closures are rejected (`E269`); there are no
channels. `spawn` does not accept a function value other than a closure literal.

### `net`

Blocking TCP over integer file descriptors (POSIX sockets on Linux; Windows
cross-compile uses Winsock). Functions:

- `net.tcp_connect(host, port) -> int`
- `net.tcp_connect_timeout(host, port, ms) -> int` (POSIX `poll`, negative on
  failure)
- `net.tcp_listen(port) -> int`
- `net.tcp_listen_shared(port) -> int` (reuse-address style shared listener)
- `net.accept(listen_fd) -> int`
- `net.send(fd, str) -> int`
- `net.recv(fd, max_bytes) -> str` (returns `""` on timeout/EOF/error in the
  blocking wrapper)
- `net.try_recv(fd, max_bytes) -> Result[str, str]` (data / EOF / timeout as
  `Err("timeout")` etc.; invalid args are `Err("invalid argument")`)
- `net.set_nonblocking(fd, on) -> bool` (POSIX `O_NONBLOCK` via `fcntl`;
  Winsock `FIONBIO`). Returns `false` for an invalid fd or failed call.
- `net.try_send(fd, data) -> Result[int, str]` (one nonblocking send with
  `MSG_NOSIGNAL` where available, retrying `EINTR`; returns `Ok(bytes_sent)`
  for `1..INT_MAX`, possibly partial, and `Ok(0)` for an empty string. Returns
  `Err("timeout")` on `EAGAIN`/`EWOULDBLOCK`/`ETIMEDOUT`, `Err("invalid
  argument")` for an invalid fd/argument, and `Err("send failed: ...")` on
  other errors. `data` is length-delimited, so embedded NUL bytes are sent.)
- `net.poll_read(fds, timeout_ms) -> [int]`
- `net.poll_write(fds, timeout_ms) -> [int]` (`poll`-based, level-triggered;
  return a new `[int]` of ready fds in input order, preserving duplicates.
  Read readiness is readable, HUP or error; write readiness is writable, HUP
  or error. Negative/invalid fds and `POLLNVAL` are skipped. An empty or
  malformed `fds` array returns an empty array without blocking. A negative
  timeout waits indefinitely, `0` polls without blocking, and large positive
  timeouts are clamped. POSIX `poll` interruptions (`EINTR`) are retried up to
  16 times within the original deadline, then return an empty array. On
  Windows this uses `WSAPoll` when the headers provide it, otherwise a
  bounded `select` that never exceeds `FD_SETSIZE`.)
- `net.set_timeout(fd, ms) -> bool`
- `net.shutdown(fd, how) -> bool`
- `net.close(fd)`

`net` is blocking by default; the nonblocking helpers above allow an event
loop built around `poll_read`/`poll_write`, `try_recv`, `try_send` and
nonblocking `accept` (which returns `-1` with `EAGAIN` when no connection is
pending). There is no async runtime.

### String methods

`len is_empty trim trim_start trim_end upper/to_upper lower/to_lower
find/index_of contains starts_with ends_with replace repeat slice/substr
char_at split chars char_len/chars_count lines to_int/parse_int
to_float/parse_float to_str`.

`to_int`/`to_float` panic on invalid input (leading/trailing spaces are
accepted for `to_int`); use `json` or explicit validation for untrusted data.

### Array methods

`len is_empty push pop get first last clear copy slice join sort reverse
contains index_of remove insert reserve`. `join` is available on `[str]` and
takes a separator; `sort` supports int/float/str arrays. `get`/`first`/`last`
return `T` and panic on an out-of-range index.

### Map methods

`len is_empty has get get_or set remove keys values clear reserve` and `m[k]`.
`get` returns `V` and panics with `"key not found"` when the key is absent;
`get_or(k, default)` returns the default instead.
Key types must be hashable (`int`, `str`, `bool`, `()`, or a struct/enum of
those; `float` is rejected); otherwise `E103`.

### Number and bool methods

- `int`: `abs to_str to_float min max wrapping_add wrapping_sub wrapping_mul
  saturating_add saturating_sub saturating_mul`
- `float`: `abs to_int to_str round floor ceil fmt(dec)`
- `bool`: `to_str`

## 12. Memory model

- `str`, `[T]`, `Map`, `Json` (and structs/enums containing them) are
  reference-counted; codegen inserts `retain`/`release`. There is no GC.
- Reference counts are atomic (`q_rc_*`), so values can be retained/released
  across threads and a `Json` graph can be read concurrently. Mutating a shared
  graph concurrently is not supported.
- Reference **cycles are not collected**. Direct array self-insertion
  (`a.push(a)`, `a[i] = a`) and direct `Map` self-insertion (`m[k] = m`) are
  rejected with a panic, as are direct or indirect `Json` cycles
  (`q_arr_push_raw`, `q_map_set_raw`, `q_json_obj_set`, `q_json_arr_push`).
  Indirect `Map` cycles and struct/enum cycles are not detected and leak until
  `Weak[T]` / cycle collection exists.
- Bindings are released at scope exit; temporaries at statement end, including
  `return`, `break` and `continue`. Structs/enums own their refcounted fields
  through generated retain/drop hooks.
- Borrowing a container element is safe for the duration of the statement;
  mutating the container invalidates outstanding borrows, and the codegen
  retains consumed values and method receivers.

## 13. C interoperability

```quill
extern fn c_double(a: int) -> int;       // declare a C function
extern fn quill_export(a: int) -> int {  // export with C ABI
    return a * 2;
}
```

Link extra objects, archives, C/C++ sources or libraries with repeatable
`--link` flags on `quill build`/`run`:

```bash
quill build app.quill --link helper.c --link -lm
```

`--link` forwards compiler/linker options and `CPATH` selects headers; both are
caller-trusted inputs and are not symbol-probed.

## 14. CLI

See the [README](../README.md#cli) and `quill --help`. Notable points:

- Commands: `new`, `run`, `build`, `check`, `test`, `fmt`, `ast`, `symbols`,
  `verify`, `lsp`, `clean`.
- `run [file] -- args...` passes arguments to the program.
- `--release` = `-O3 -DNDEBUG` (clang adds `-flto=thin` across runtime and user
  modules; gcc keeps runtime-only `-flto`); default is `-O2 -flto` (LTO is
  skipped by default when cross-compiling to Windows). Checked arithmetic and
  runtime assertions stay active in both modes (`NDEBUG` only affects C-level
  asserts).
- `--native` adds `-march=native` to both runtime and generated code; the
  resulting binary is tuned for the build host and is not portable.
- `--debug` emits DWARF with `#line` mapping to `.quill`.
- `--json` produces machine-readable diagnostics.
- `quill verify` reports unused locals and unreachable code; `--deny-warnings`
  makes it exit 1 on lints.
- `QUILL_BACKEND=legacy` selects the frozen legacy backend.

`quill help <command>` and `quill <command> --help` print focused help.

## 15. Error handling conventions

- Recoverable failures return `bool`, `""`, a sentinel, or `Result[T, E]`.
- Unrecoverable conditions panic with a message (and file/line for `assert`).
- `Option`/`Result` and `?` are implemented in the Typed-HIR backend; the
  standard library has not been fully migrated to `Result` yet (for example
  `fs.read` returns `""` on error while `fs.try_read` returns a `Result`;
  `read_file` builtin returns `""` on error).

## 16. Limitations

- Reference cycle collection / `Weak[T]` is not implemented (see Memory model).
- No static/formal contract verification.
- `thread.spawn` cannot capture variables or accept nested closures; no
  channels; `net` is blocking by default (use the nonblocking helpers in
  section 11 for event loops).
- Nested enum patterns unsupported; enum `match` coverage is static (`E187`).
- String indexing is bytes; `upper`/`lower` fold full Unicode (Unicode 16
  tables); grapheme clusters unsupported.
- Native Windows and macOS are not validated (Windows is cross-compiled from
  Linux only).
- Security: see the accepted TOCTOU, `--link`/`CPATH`, NET-05 and platform
  boundaries in `PERSISTENT_SECURITY_MISSION_REPORT.md`.

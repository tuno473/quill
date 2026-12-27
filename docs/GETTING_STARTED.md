# Getting Started with Quill

Quill v0.1.0 is an **experimental release**. Primary validated environment:
Arch Linux and Arch-based distributions (x86_64), validated on CachyOS Linux.
Other Linux distributions, macOS and Windows have not received equivalent
native validation; compatibility outside Arch Linux is experimental. See
[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md) for the exact scope and
[RELEASE_READINESS_REPORT.md](RELEASE_READINESS_REPORT.md) for accepted
limitations.

## 1. Prerequisites

| Tool | Notes |
|---|---|
| Rust 1.85+ (edition 2024) | builds the compiler |
| `gcc` or `clang` | backend for generated C |
| `python3` | validation / app scripts (optional for plain use) |
| `make` | some scripts and apps |
| `zig` | optional, for the Windows cross-compile validation step |
| `wine` | optional, to execute Windows cross-compiled binaries |

The compiler crate itself has **zero** crate dependencies (`Cargo.lock` contains
only `quill`). Example Rust apps use crates.io crates; the C apps link the
system `json-c` library.

## 2. Build and install

From the repository root:

```bash
cargo build --release
./target/release/quill --version   # quill 0.1.0
```

Put the binary on `PATH`, or install it into a prefix:

```bash
export PATH="$PWD/target/release:$PATH"
# or
cargo install --path . --root "$HOME/.local"
```

`cargo build` (debug) also works. `cargo test --release` does **not** build
`target/release/quill`; build the binary first (or run `scripts/validate.sh`,
which does it for you).

## 3. Your first project

```bash
quill new hello_app
cd hello_app
quill run          # compiles and runs src/main.quill
quill test         # runs tests/basic_test.quill
quill build        # binary at .quill/main
quill build --release
```

`quill new` creates `quill.toml`, `src/main.quill` and
`tests/basic_test.quill`. Without a file argument, commands default to
`./src/main.quill`.

## 4. A single source file

Create `hello.quill`:

```quill
import os;

fn main() {
    let args = os.args();
    println("args: ", args.len());
}
```

Run it:

```bash
quill run hello.quill            # compile + run
quill run hello.quill -- a b     # pass arguments after --
quill build hello.quill          # .quill/hello
quill build hello.quill --release --cc clang
quill check hello.quill          # fast typecheck, no C compiler
quill verify hello.quill         # typecheck + static lints
quill fmt hello.quill            # rewrite formatted source in place
quill ast hello.quill            # JSON AST
quill symbols hello.quill        # JSON symbol index
```

`quill build` writes the binary to `.quill/<file-stem>`. `quill clean` removes
`.quill/`.

## 5. Examples in this repository

```bash
quill run examples/hello.quill
quill run examples/fibonacci.quill
quill run examples/json_config.quill     # writes config_out.json in cwd
quill run examples/wordcount.quill
```

See [../examples/README.md](../examples/README.md) for expected output.

## 6. Standard library modules

```quill
import json;
import fs;
import os;
import time;
import math;
import thread;
import net;
```

See the module reference in
[LANGUAGE_REFERENCE.md](LANGUAGE_REFERENCE.md#standard-library). Key facts:

- `fs.read(path)` returns `""` on error; `fs.try_read(path)` returns a
  `Result[str, str]`.
- `fs.write(path, data)` returns `bool`; `fs.write_atomic(path, data)` writes a
  temp file in the same directory, `fsync`s and renames (no lock).
- `os.args()` includes the program name at index 0 (so user arguments start at
  index 1).
- `json.parse` panics on invalid input; use `json.try_parse` or
  `json.is_valid` for untrusted input. Nesting depth is limited to 400.

## 7. Option, Result and `?`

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

fn main() {
    println(chain(8).unwrap());
    println(chain(3).unwrap_err());
}
```

This requires the default Typed-HIR backend. `QUILL_BACKEND=legacy` selects the
frozen legacy backend, which lacks `Option`/`Result`/`?`.

## 8. Building standalone binaries and FFI

`--link` forwards extra objects, archives, C/C++ sources or `-l` libraries to
the C compiler/linker:

```bash
quill build app.quill --link helper.c --link -lm
```

`extern fn` declares a C function. The compiler/runtime APIs are exposed in
`runtime/quill_rt.h`. Because `--link` forwards compiler/linker options and
`CPATH` selects headers, both are **caller-trusted** inputs; do not pass
untrusted values.

## 9. Validation

From the repository root (full run, requires `zig`):

```bash
bash scripts/validate.sh           # exits 0 on full PASS
bash scripts/validate.sh --fast    # skips fuzz + mutation; exits 77
```

Useful individual checks:

```bash
cargo test --release               # build target/release/quill first
quill test tests/
scripts/check_memory.sh            # ASan/UBSan/LSan (CC=gcc or clang)
scripts/check_concurrency.sh
scripts/test_features.sh
bash bench/run.sh
```

`validate.sh` exits `77` when any step is skipped (including the two
`--fast` skips); it is not a PASS.

## 10. Troubleshooting

| Symptom | Cause / fix |
|---|---|
| `target/release/quill not found; build the compiler first` in a Rust test | run `cargo build --release` first (or use `scripts/validate.sh`) |
| `error[E...]: ...` on `import json;` | module must be imported; built-ins are not global |
| `expected int, found str` | use `as` for explicit numeric conversion |
| `panic: integer overflow` | checked arithmetic; use `.wrapping_*`/`.saturating_*` if wrap is intended |
| Lua-like map iteration fails | use `.keys()` / `.values()`; `for` does not iterate maps |
| `E267` on `thread.spawn` | `thread.spawn(|| { ... })` takes no parameters and captures no variables |
| `E103` on `Map` key | key type must be hashable (`int`/`str`/`bool`/`()` or struct/enum of those; `float` is rejected) |
| Windows cross-compile skipped | install `zig`; `wine` is optional for execution |

Known limitations are listed in the [README](../README.md#known-limitations-v01)
and in [LANGUAGE_REFERENCE.md](LANGUAGE_REFERENCE.md#limitations).

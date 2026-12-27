# Quill Examples

All examples are single-file Quill programs. Run one from the repository root
with the release compiler:

```bash
quill run examples/hello.quill
quill check examples/hello.quill
```

They were verified with the v0.1.0 experimental compiler on the primary
validated environment (Arch-based CachyOS Linux x86_64) using both `gcc` and
`clang`, in default and `--release` mode. See
[`docs/PLATFORM_SUPPORT.md`](../docs/PLATFORM_SUPPORT.md) for platform scope.

| File | Demonstrates | Expected output |
|---|---|---|
| `hello.quill` | `println`, string literal | `Hello from Quill!` |
| `fibonacci.quill` | recursion, `if`/`else`, arithmetic | `fib(0) = 0 (iter 0)` … `fib(10) = 55 (iter 55)` |
| `json_config.quill` | `import json; import fs;`, JSON parse/get/set/stringify, file write | `app: quill-app`, `port: 8080`, `debug: false`, `saved: cli,json` |
| `wordcount.quill` | `Map`, `str.split/trim/lower`, `os.args`, `fs.read` | word counts for the built-in sentence, ending `unique words: 9` |

Notes:

- `json_config.quill` writes `config_out.json` into the current working
  directory and overwrites it on each run.
- `wordcount.quill` reads a file passed as the first argument (`os.args()[1]`)
  or counts a built-in sentence when no argument is given. `os.args()` includes
  the program name at index 0.
- `quill build examples/<name>.quill` places the binary at
  `.quill/<name>` and, with default options, may create `.quill/` in the
  repository root. Use `quill clean` to remove it.

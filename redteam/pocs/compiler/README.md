# Compiler red-team PoCs

All PoCs target the Quill compiler built from HEAD `91db288` (branch
`exp/concurrency-runtime`). Use the release binary:

```
/path/to/quill/target/release/quill
```

| ID | PoC | Command |
|----|-----|---------|
| CMP-01 | `cmp01-module-name-injection/hyphen/main.quill` | `quill build main.quill --emit-c` (expected to fail C compilation on `qf_7_he-lper_twice`) |
| CMP-01 | `cmp01-module-name-injection/newline/repro.py` | `python3 repro.py` |
| CMP-02 | `cmp02-macro-hygiene/capture.quill` | `quill run capture.quill` (prints `pick=100`) |
| CMP-03 | `cmp03-export-symbol-names/export_keyword.quill` | `quill build export_keyword.quill --emit-c` |
| CMP-03 | `cmp03-export-symbol-names/export_prologue_collision.quill` | `quill build export_prologue_collision.quill --emit-c` |
| CMP-04 | `cmp04-debug-line-injection/repro.py` | `python3 repro.py` |

The Python repro scripts create their files (including filenames containing
newlines) in a fresh directory under `/tmp/quill`, invoke the compiler
with a timeout, assert the injected directive appears in the compiler output,
and clean up. They never write to the repository.

# Cycle 8 — SSG config symlink read (SSG-07)

**Base commit:** `5ac982e`^ (`46626f8`, after Cycles 6–7). **Fix commit:** `5ac982e`. **Branch:** `exp/concurrency-runtime`.
**Protected original `/path/to/quill-baseline`:** unchanged (HEAD `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`, aggregate hash `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c`).

## Finding — SSG-07: symlinked `site.json` / `--config` read and published (High)

`load_config` normalized the config path lexically and read it with
`util.read_text` without checking for symlinked components. A site shipping
`site.json` as a symlink to an external JSON file (e.g. `site.json ->
../outside/site.json`, or `--config cfgdir/site.json` with `cfgdir` a
symlink) caused:

- `quill-ssg check` to accept the symlinked config (rc=0, `check ok` on the
  example site).
- `quill-ssg build` to read the external JSON and render its `title` into
  published pages (reproduced on the example site: external
  `TOPSECRET_TITLE_9876` appeared in 10 files under `dist/`).

This close the Cycle 6 open limitation ("`site.json`/`--config` symlinks are
read by SSG config parse").

**Root cause:** the config path was not passed through the same
component-wise symlink confinement as templates/sources, and the config's
lexical parent becomes the site root, so a symlinked config also shifts
`root` to the link's lexical directory.

**Fix (`ssg/src/config.quill`, `5ac982e`):** in `load_config`, reject an
empty normalized path and walk every component of the normalized config
path from `/` (absolute) or relative to cwd, rejecting any prefix for which
`fs.is_symlink(prefix)` is true before reading. Error message:
`refusing symbolic link in config path '<path>'`. Config load errors return
exit code 2, consistent with invalid-config handling (`error[E001]`).
`derive_work_root` in the worker path calls the same `load_config`, so
workers fail closed the same way.

## Permanent regression coverage

`scripts/security_ssg_regression.sh` section SSG-07 (16 new checks, suite
now **133 passed, 0 failed**):
- symlinked `site.json` refused by `check`, `build` and `clean`; message
  contains `symbolic link`; no external config content echoed; no `dist/`
  output written.
- symlinked config ancestor (`cfgdir -> outside`, `--config cfgdir/site.json`)
  refused by build; no output written.
- explicit `--config` symlink refused from a parent cwd.
- positive: real `--config site.json` builds; parent-cwd
  `--config site/site.json` builds and checks.

PoC: `redteam/mission/cycle8/ssg/config_symlink_read.sh` — on the fixed
tree returns `NOT REPRODUCED` (check rc=2, build rc=2, no external title
published).

## Validation on `5ac982e`

- `./target/release/quill build ssg/src/main.quill` — rc 0.
- `bash scripts/security_ssg_regression.sh` — 133 passed, 0 failed.
- `bash ssg/scripts/test.sh` — 208 passed, 0 failed, `INTEGRATION OK`.
- `bash redteam/mission/cycle8/ssg/config_symlink_read.sh` — `NOT
  REPRODUCED`, rc=1.

## Limitations

- The component check refuses absolute config paths whose prefix is a system
  symlink (e.g. `/tmp` on macOS if `/tmp -> /private/tmp`); on Linux `/tmp`
  and the tested project paths are real directories. Explicit config paths
  through benign system symlinks are therefore a portability limitation, not
  a security bypass.
- Check-then-use (lstat between components and `read_text`) is not atomic
  against a concurrent writer in a shared directory (same TOCTOU boundary as
  Cycles 6–7).
- Hardlinked config files are not symlinks and are not rejected.
- Unix-tested; Windows build/smoke only (cross-compile/Wine).

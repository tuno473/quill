# verify_cmp2 — HIR monomorphized type-name codegen injection via module filename

## Verdict

**CONFIRMED.** The current (`exp/concurrency-runtime`) compiler emits attacker-controlled preprocessor directives into generated C through the **HIR monomorphized `Option[T]` / `Result[T, E]` Polish-mangled type name**. The injected lines are active C preprocessor directives, not merely syntax-erroring tokens.

- Compiler commit inspected: `02885b9` (`exp/concurrency-runtime`)
- Compiler binary tested: `target/release/quill`
- Binary SHA-256: `4f54f550c07853394a9870e9eeecad33b9b6b15b0219140e19e26833ae096bec`

## Root cause and exact source locations

1. **Module identity is the raw import path stem** (`src/main.rs:295-316`):
   - line 299: `let mut cand = dir.join(format!("{}.quill", path));`
   - line 315: `let stem = path.rsplit('/').next().unwrap_or(path).trim_end_matches(".quill").to_string();`
   - line 316: that raw stem is pushed as the module name.

2. **The HIR module stores that raw name unchanged** (`src/hir/collect.rs:100-106`): `HirModule { name: input.name.to_string(), ... }`.

3. **HIR monomorphization does not sanitize names in its Polish mangler** (`src/hir/mono.rs:386-395`):
   ```rust
   TyKind::Struct(sid) => {
       let s = &prog.structs[*sid];
       let m = &prog.modules[s.module].name;
       let _ = write!(out, "N{}_{}_{}_{}_", m.len(), m, s.name.len(), s.name);
   }
   TyKind::Enum(eid) => {
       let e = &prog.enums[*eid];
       let m = &prog.modules[e.module].name;
       let _ = write!(out, "E{}_{}_{}_{}_", m.len(), m, e.name.len(), e.name);
   }
   ```
   The raw module string `m` is written directly into the identifier. The length prefix is not an escape, so any byte in `m` (including `\n` and `#`) is emitted verbatim. `mangle_type_polish_bounded` is called by `alloc_mono_adt` (`src/hir/mono.rs:318-331`), whose result becomes `MonoAdt.c_name`.

4. **Generated C uses `MonoAdt.c_name` verbatim as a C identifier** (`src/codegen/hir_gen.rs:883-885` and `919`):
   ```rust
   fn emit_mono_adt_typedef(&mut self, mid: MonoAdtId) {
       let m = &self.prog.mono_adts[mid];
       self.line(&format!("typedef struct {} {{", m.c_name));
       ...
       self.line(&format!("}} {};", m.c_name));
   }
   ```
   The same raw name is interpolated repeatedly into typedefs, helper prototypes (`src/codegen/hir_gen.rs:788-801`), definitions, and call sites, producing many injected directive lines.

5. **Contrast with the existing safe encoder**: `src/codegen/mod.rs:24-46` (`encode_c_ident_fragment` / `c_type_name`) hex-escapes non-alphanumeric bytes (including `\n`, `#`, spaces, and `_`) and emits only `[A-Za-z0-9_]`. Ordinary struct/enum names use that path (for example the hostile module's ordinary struct C name was `Q_22_m_0a_23error_20PWNED_5fBY_5fMONO_S`), but the HIR monomorphized `Option`/`Result` c_name path bypasses it.

## Minimal reproduction

PoC script: `redteam/post/verify_cmp2/pocs/poc_mono_filename_directive.py`

```bash
python3 /path/to/quill/redteam/post/verify_cmp2/pocs/poc_mono_filename_directive.py
```

The script creates these files under `/tmp/quill/redteam/verify_cmp2/poc_run/`:

- A module file whose literal filename is `m\n#error PWNED_BY_MONO.quill` (contains a newline and a leading `#error` on the second line), containing:
  ```quill
  struct S { x: int }
  fn make_s() -> S { return S { x: 42 }; }
  ```
- `main.quill`:
  ```quill
  import "m\n#error PWNED_BY_MONO" as h;
  fn main() {
      let s = h.make_s();
      let o = Some(s);
      match o {
          Some(v) => println(v.x),
          None => println(0),
      };
  }
  ```
  The inferred type of `o` is `Option[h.S]`; `Option[h.S]` cannot be spelled directly in type syntax, so inference through `Some(s)` is the viable path.

Then it runs:

```bash
cd /tmp/quill/redteam/verify_cmp2/poc_run
/path/to/quill/target/release/quill build main.quill --emit-c
```

## Expected vs actual

**Expected:** the monomorphized name for `Option[helper.S]` is an inert C identifier, as observed for an ordinary module named `helper`:

```c
typedef struct Q_GON6_helper_1_S_ {
...
} Q_GON6_helper_1_S_;
```

That benign build succeeds and prints `42`.

**Actual (hostile filename):** the compiler exits 1 with `error: C backend failed (this is a compiler bug)` and emits in `.quill/main.c`:

```c
/* line 145 (ordinary struct name is safely encoded) */
typedef struct Q_22_m_0a_23error_20PWNED_5fBY_5fMONO_S {
    int64_t f_x;
} Q_22_m_0a_23error_20PWNED_5fBY_5fMONO_S;

/* lines 148-157 */
typedef struct Q_GON22_m
#error PWNED_BY_MONO_1_S_ {
    int64_t tag;
    union {
        struct {
            Q_22_m_0a_23error_20PWNED_5fBY_5fMONO_S _0;
        } v1;
    } data;
} Q_GON22_m
#error PWNED_BY_MONO_1_S_;
```

The system C compiler reports the injected directive itself as its first diagnostic:

```text
error: C backend failed (this is a compiler bug):
.quill/main.c:149:2: error: #error PWNED_BY_MONO_1_S_ {
  149 | #error PWNED_BY_MONO_1_S_ {
      |  ^~~~~
```

There are **49 generated lines** containing `#error PWNED_BY_MONO` in `.quill/main.c` for this PoC (typedef, helper prototypes, definitions, and use sites).

## Active directives vs. syntax errors

This is **not just syntax error generation**:

- The emitted `#error` lines begin at column 1 after the raw newline embedded in the module name.
- `cc` processes them as active C preprocessor directives; its diagnostic names `#error PWNED_BY_MONO_1_S_` (a preprocessor error), and preprocessing aborts.
- The raw token stream also contains structural C syntax errors after the directive (e.g. `expected '=' ... before 'tag'` and `expected identifier ... before '}' token`), but the `#error` directives are actively processed.
- The same mechanism can emit arbitrary directive keywords via a crafted filename newline (e.g. `#define`, `#include`, `#pragma`), because the raw module name is inserted after a column-1 newline. This PoC uses `#error` only to make the active preprocessing effect unambiguous and avoid side effects.

## Severity rationale

**High for compiler/codegen integrity.** An attacker who can supply a module file name (e.g. in an untrusted source tree/package imported by a developer) controls C preprocessor directives in the compiler's generated `.c` file, which is handed to the host C compiler. This bypasses the compiler's existing identifier encoder and creates a code-generation injection primitive (at minimum deterministic build failure/DoS, and potentially arbitrary directive-driven build behavior such as `#define`/`#include`).

**Caveat:** this PoC demonstrates active directive injection and compilation failure; it does **not** demonstrate a successfully compiling malicious C file or runtime code execution. The surrounding `typedef struct <...>` grammar is broken by the injected newline, so compilation fails even without `#error`.

## Artifacts

- `redteam/post/verify_cmp2/findings.md` (this file)
- `redteam/post/verify_cmp2/pocs/poc_mono_filename_directive.py` (self-contained reproduction)
- Scratch working copy: `/tmp/quill/redteam/verify_cmp2/poc_run/`

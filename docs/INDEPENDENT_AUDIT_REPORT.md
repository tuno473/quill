# Informe de auditoría independiente de Quill

**Rama auditada:** `exp/concurrency-runtime`  
**Base de partida:** `fa24e1e` (`docs: add autonomous hardening report and final benchmark results`)  
**HEAD de correcciones:** `039ac18` (los commits de corrección van de `84fa3a8` a `039ac18`; la documentación de este informe se añade en un commit posterior)  
**Fecha:** 26 de diciembre de 2026  
**Checkout protegido:** `/path/to/quill-baseline`, comprobado en `8ef6d49` y sin cambios. Todo el trabajo se realizó en `/path/to/quill`.

## 0. Veredicto breve

Quill queda **sustancialmente endurecido y verificado con reproducciones antes/después**, pero **no se declara Stable**. Se corrigieron defectos confirmados de permisos en escrituras atómicas, carrera en `thread.join` concurrente, hooks desparejados con doble drop, redondeo lossy de floats JSON, inferencia genérica, colisiones de nombres generados, fuga por symlinks en SSG, work root dependiente del cwd, divergencias de parsing HTTP, validación semántica JSON en apps y escrituras no atómicas en apps. Las suites y sanitizers pasan en Linux x86_64; siguen abiertos, entre otros, la divergencia de validadores JSON en `/echo`, las macros sin higiene, la ausencia de validación nativa en Windows/macOS y varios riesgos estructurales ya documentados.

## 1. Qué se inspeccionó y cómo

Se auditaron por inspección de código y con reproducción los componentes con mayor riesgo de la rama:

- **Compilador Rust:** inferencia y transformación (`src/transform.rs`, `src/hir/check.rs`, `src/hir/verify.rs`, `src/hir/mod.rs`, `src/codegen/expr.rs`, `src/codegen/hir_gen.rs`), nombres generados y primitivos de sistema de ficheros.
- **Runtime C:** `runtime/quill_rt.c` y `runtime/quill_rt.h` (JSON, floats, escritura atómica, hilos, hooks de contenedores, red, filesystem).
- **SSG:** `ssg/src/builder.quill`, `ssg/src/util.quill` y su batería `ssg/scripts/test.sh`.
- **Apps:** servidores HTTP Quill/C/Rust, procesador JSON y CLI de notas en Quill/C/Rust, y la suite compartida `apps/tests/run_tests.py`.
- **Pruebas y validación:** `tests/regression_test.quill`, `tests/concurrency/thread_pools.c`, `scripts/validate.sh`, `scripts/check_concurrency.sh`, `scripts/check_memory.sh`, `scripts/fuzz.sh`, `scripts/mutation_check.sh` y `bench/run.sh`.

Método:

1. Se construyó un checkout limpio de la base `fa24e1e` en un worktree temporal (`/tmp/quill/quill_fa24`) con `cargo build --release --offline`.
2. Cada hallazgo se reprodujo con el binario/compilador/runtime de `fa24e1e` y se comparó con el HEAD corregido. Los programas de repro se conservan en `/tmp/quill/audit_indep/` y `/tmp/quill/audit_repro.c`.
3. Cada corrección se acompañó de una prueba de regresión en la suite correspondiente (Quill, harness C de concurrencia, suite de apps o suite del SSG).
4. Se ejecutó la validación completa del proyecto desde el árbol corregido, además de las suites de apps y SSG, y se repitió la validación en una segunda pasada.
5. No se dio por cierto ningún informe previo: los números y comportamientos se comprobaron contra el código y los binarios de la base.

Entorno de ejecución: Linux x86_64 (`cachyos-x8664`, kernel 7.3.5), 12 CPUs, 15 GiB de RAM; GCC 16.2.1, Clang 23.1.5, rustc/cargo 1.99.1, Python 3.14.10, zig 0.17.1. Windows solo se validó por compilación cruzada con zig y Wine (cuando el paso del script lo permite); macOS no estuvo disponible.

## 2. Hallazgos confirmados, correcciones y evidencia

Gravedades: **Alta** = seguridad, integridad de datos o memoria/concurrencia; **Media** = corrección funcional o robustez; **Baja** = caso límite.

| ID | Área | Gravedad | Problema y causa raíz | Corrección (commit) | Evidencia antes → después |
| --- | --- | --- | --- | --- | --- |
| A-01 | Runtime / FS | Alta | `q_write_file_atomic` restauraba el modo antes de escribir; `write()` y `fchown()` pueden limpiar setuid/setgid, así que reemplazar un fichero 4755 lo dejaba 0755 | `7a841f3`: `fchown` antes de escribir y `fchmod` después de `write+fsync` | `audit_repro_fa24 mode`: `before_mode=4755 after_mode=0755`; HEAD: `before_mode=4755 after_mode=4755` |
| A-02 | Runtime / Hilos | Alta | Dos `q_thread_join` concurrentes sobre el mismo handle: el segundo devolvía sin esperar al worker y consumía el slot, pudiendo liberar el contexto mientras el primero seguía uniendo | `7a841f3`: un solo joiner hace el join del SO; los demás esperan en variable de condición hasta que el slot se retira; broadcast al terminar | `audit_repro_fa24 join`: `second_handler_join_ms=0 ... worker_done_at_return=0`; HEAD: `second_handler_join_ms=301 ... worker_done_at_return=1` |
| A-03 | Runtime / Memoria | Alta | Hooks `drop`/`retain` desparejados en arrays/mapas: copias superficiales compartían elementos y ambos propietarios ejecutaban drop (doble drop) o se fugaban si faltaba drop | `7a841f3`: `q_check_hooks` exige ambos NULL o ambos no NULL y panica si no | `audit_repro_fa24 hooks`: `drop_only: after_release_a=1 after_release_b=2` (un elemento, dos drops); HEAD: `element hooks must be set as a drop/retain pair`, rc=134 |
| A-04 | Runtime / JSON | Media | `q_float_to_str` y el serializador JSON usaban `%.15g`: pérdida de precisión, round-trip no exacto y el máximo double se serializaba a un valor no parseable | `7a841f3`: `%.17g` en ambos | `float_fa24`: 4 de 6 casos `equal=0` (p. ej. `1.2345678901234567` → `1.23456789012346`, máximo double `back=0`); HEAD: 6/6 `equal=1` |
| A-05 | Runtime / Contrato JSON | Media | `q_json_is_valid` es sintáctico (acepta surrogates sueltos y `1e999`), pero no estaba documentado y las apps lo usaban como si validara semánticamente antes de parsear | `7a841f3`: contrato documentado en `quill_rt.h`; `e21eda0`: procesadores y CLIs usan `try_parse` | `valid` (base y HEAD): `"\uD800"` → `is_valid=1`, `try_parse=NULL`, error `lone high surrogate`; `"ok"` → OK. Regresiones Quill y de apps |
| A-06 | Runtime / Red | Media | `q_net_send` pasaba `data->len - total` a un `int`: payloads > `INT_MAX` se truncaban o convertían a tamaño negativo | `7a841f3`: envío por trozos de como máximo `INT_MAX` bytes | Confirmado por inspección; prueba de ejecución >2 GiB **no ejecutada** (ver limitaciones) |
| A-07 | SSG / Seguridad | Alta | `walk_files` seguía symlinks en `content/`, `templates/` y `static/`: un enlace dentro del proyecto podía leer y publicar ficheros externos | `84fa3a8` añade `fs.is_symlink` (POSIX `lstat`, Windows reparse point); `8d83718` lo usa en `walk_files` y rechaza enlaces | SSG base: `rc=0`, `LEAK=YES`, `evil page rendered=YES`; HEAD: `rc=1`, `symbolic link is not allowed: 'evil.md'`, `LEAK=NO` |
| A-08 | SSG / Fiabilidad | Media | El work root se tomaba como `.quill-ssg-work` relativo al cwd y los workers lo usaban relativo a su propio cwd: un build desde otro directorio (p. ej. cwd sin permiso de escritura) fallaba o ensuciaba árboles ajenos al proyecto | `8d83718`: work root derivado de `cfg.root`; los workers rederivan la raíz desde argv/config | Cwd ajeno de solo lectura: base `rc=1` (`E211 ... worker 0 did not produce results`, sin `dist/index.html`); HEAD `rc=0`, build OK en el proyecto |
| A-09 | Apps HTTP | Alta | Divergencias entre servidores Quill/C/Rust en parsing de peticiones, plazos, `Transfer-Encoding`/`Content-Length`, drenaje al cerrar (reset que perdía respuestas 413) y cabeceras `obs-text` (Rust exigía UTF-8) | `e21eda0` y `ad72068`: parsing estricto alineado, 408 por deadline total, TE solo `identity` y nunca con CL, drenaje antes de cerrar, 413 sin reset; Rust parsea cabeceras como bytes con `split_crlf_lines`/`trim_http_ws` | Sonda `X-Obs: a\x80b`: base Quill 200 / C 200 / Rust 400; HEAD los tres 200. Suite compartida: antes 919 checks, tras ampliar 1026/1026 |
| A-10 | Apps / JSON y escritura | Media | Procesadores y CLI hacían `json.is_valid` + `json.parse` (dejando pasar surrogates sueltos) y reemplazaban ficheros con escritura directa (un lector podía ver el fichero truncado) | `e21eda0`: `json.try_parse` en Quill/C/Rust y escritura atómica con fichero temporal, `fsync` y `rename`, preservando modo | Tests nuevos verifican cambio de inodo, modo `0640` preservado, directorio intacto si falla la salida y ausencia de temporales |
| A-11 | Compilador / Genéricos | Media | `unwrap_err` se infería con el tipo `T` del Result en lugar de `E`; `ok_or` no infería el tipo de error desde su argumento (fallaba al cruzar una función genérica); `os.args` se tipaba `str` en vez de `[str]` | `84fa3a8`: reglas de retorno para `ok_or`/`unwrap_err` y tipo de `os.args` | Base: `error[E274]: cannot infer type arguments for generic function 'id_gen'`; HEAD: build rc=0, `GENERIC_OK` |
| A-12 | Compilador / Nombres | Media | Los nombres generados `__Closure_<params>_<ret>` y `__thread_fn_N` podían chocar con declaraciones del usuario | `84fa3a8`: sufijo desambiguador para enums de closures sin reutilizar nombres de usuario; búsqueda de nombre libre para wrappers de hilo | Base: `E023 type '__Closure_int_to_int' is defined twice` y `E022 function '__thread_fn_0' is defined twice`; HEAD: build rc=0, `COLLIDE_OK` |
| A-13 | Apps / HTTP | Media | Regresión introducida en `e21eda0` durante esta auditoría: `recv_chunk` reintentaba tras el timeout de inactividad de 500 ms hasta el deadline total de 2 s; cuatro conexiones estancadas (una por worker) bloqueaban una petición rápida ~2 s | `039ac18`: 408 ante timeout de inactividad, manteniendo el deadline total para clientes que gotean bytes; test Quill-only con cuatro clientes estancados | Benchmark de apps: Quill `slow_fast_ok=False` (fast_elapsed 1.502 s) → `True` (0.302 s); sonda tras el fix: `fast_ok=True, fast_elapsed_s=0.302`; `apps/tests/run_tests.py quill`: 343 passed |

### 2.1 Detalle de la evidencia principal

**Compilador (A-11, A-12).** Se compiló el mismo `main.quill` con el compilador de `fa24e1e` y con el de HEAD. El caso genérico contenía `id_gen(r.unwrap_err())`, `id_gen(o.ok_or("missing").unwrap_err())` y `id_gen(os.args())`; el caso de colisiones declaraba `struct __Closure_int_to_int`, `fn __thread_fn_0`, un closure y un `thread.spawn`. Resultado base: E274 en genéricos; E023, E022, E126, E138 y E312 en colisiones. Resultado HEAD: ambos compilan y ejecutan imprimiendo `GENERIC_OK` y `COLLIDE_OK`.

**Runtime (A-01 a A-06).** Los repros C se enlazaron contra `runtime/quill_rt.c` de `fa24e1e` y de HEAD con GCC y se ejecutaron en el mismo host:

```text
fa24e1e:
ok=1 stat=0 before_mode=4755 after_mode=0755 before_uid=1000 after_uid=1000
second_handler_join_ms=0 early_second_return=0 worker_done_at_return=0
drop_only: after_release_a=1 after_release_b=2 (one element, two owners => double drop)
in="\uD800" is_valid=1 try_parse=NULL err=invalid JSON at offset 7: lone high surrogate
float: in=1.2345678901234567 out=1.23456789012346 back=1.23456789012346 equal=0
float: in=1.7976931348623157e+308 out=1.79769313486232e+308 back=0 equal=0

HEAD:
ok=1 stat=0 before_mode=4755 after_mode=4755 before_uid=1000 after_uid=1000
second_handler_join_ms=301 early_second_return=0 worker_done_at_return=1
quill panic (line 0): element hooks must be set as a drop/retain pair   [rc=134]
float: in=1.2345678901234567 out=1.2345678901234567 back=1.2345678901234567 equal=1
float: in=1.7976931348623157e+308 out=1.7976931348623157e+308 back=1.7976931348623157e+308 equal=1
```

El contrato de `json.is_valid` se mantuvo deliberadamente: los tests existentes fijan `json.is_valid("1e999") == true` y `json.try_parse` rechaza los surrogates sueltos. El cambio de las apps a `try_parse` evita depender del validador sintáctico para datos que después se parsean.

**SSG (A-07, A-08).** Con el SSG compilado por `fa24e1e`, un enlace `content/evil.md` y otro `static/evil.txt` apuntando a un fichero con `SECRET-LEAK-MARKER` produjeron salida con la marca y la página `evil/index.html`. Con HEAD el build devuelve rc=1, informa `symbolic link is not allowed` y no hay fuga ni página. En un cwd ajeno de solo lectura, el SSG base falla con `E211 ... worker 0 did not produce results` y no genera `dist/index.html` en el proyecto; HEAD termina rc=0 y escribe la salida en el proyecto.

**Apps (A-09, A-10, A-13).** La suite compartida se amplió en `apps/tests/run_tests.py` con casos de parsing malformado, versiones HTTP, `Transfer-Encoding`/`Content-Length`, `413` sin reset, deadline total con clientes que envían byte a byte, cabeceras `HTAB` y `obs-text`, escritura atómica (cambio de inodo y modo) y ausencia de temporales. La sonda de cabecera `obs-text` pasó de Quill 200 / C 200 / Rust 400 a 200 en las tres implementaciones.

**Regresión A-13.** Al ejecutar el benchmark de apps tras `e21eda0`, `slow_fast_ok` de Quill pasó de `True` a `False` (`fast_elapsed_s=1.502`): `recv_chunk` hacía bucle ante el timeout de inactividad de 500 ms hasta el deadline total de 2 s, de modo que cuatro conexiones estancadas —una por cada worker— mantenían ocupados a todos hasta el deadline. La suite funcional no lo detectaba porque su prueba usaba 2 clientes lentos (quedaban 2 workers libres) y la de 4 clientes que gotean esperaba 4 s. `039ac18` devuelve 408 en cuanto vence la inactividad de 500 ms y conserva el deadline total para los que gotean bytes; la sonda del benchmark pasó a `fast_ok=True, fast_elapsed_s=0.302` y se añadió la prueba Quill-only "fast request not starved by four stalled clients" (antes fallaba, después pasa). C y Rust mantienen el comportamiento de solo-deadline-total y siguen dando `slow_fast_ok=False` en ese benchmark.

## 3. Pruebas, sanitizers y resultados exactos

### 3.1 Regresiones añadidas

- `tests/regression_test.quill`: nuevos tests `test_generic_inference_builtins`, `test_generated_name_collisions`, `test_json_float_roundtrip_exact`, `test_json_try_parse_rejects_lone_surrogates` y `test_fs_is_symlink_basic`.
- `tests/concurrency/thread_pools.c`: 169 líneas añadidas; cubre modo setuid/setgid en escritura atómica, hooks desparejados (panic), `fs.is_symlink`, join concurrente, round-trip exacto de floats y contrato `is_valid`/`try_parse`.
- `ssg/scripts/test.sh`: pruebas de build desde cwd ajeno y rechazo de symlinks en fichero, directorio, raíz de contenido, plantillas y estáticos; la suite pasa de 181 a 207 checks.
- `apps/tests/run_tests.py`: pruebas nuevas de HTTP, escritura atómica, `try_parse`, modos y la regresión A-13; la suite pasa de 919 a **1027 checks** (Quill 343, C 342, Rust 342).

### 3.2 Concurrencia y sanitizers

- `scripts/check_concurrency.sh`: 22 checks bajo ASan+UBSan+LSan, todos OK. Bajo ThreadSanitizer, 20 ejecutados y 2 omitidos deliberadamente (`hooks-pair` y `cycle-across-thread` no son válidos bajo TSan); sin carreras.
- `scripts/check_memory.sh`: PASS con GCC y con Clang (ASan+UBSan+LSan).
- `scripts/test_arith_panics.sh`: PASS con `-O0` y `-O3 -DNDEBUG`.
- `scripts/test_overflow_fallback.sh`: PASS con `CC=cc` y sin prefijo.
- `scripts/check_windows_cross.sh`: PASS (zig cc + Wine según disponibilidad); no sustituye una prueba nativa de Windows.
- `scripts/test_tooling.sh`, `scripts/test_features.sh`, `scripts/test_validation_scripts.sh` (18 checks): PASS.

### 3.3 Pasada 1 de validación completa (`fa24e1e..ad72068`)

Nota: esta pasada se ejecutó en `ad72068`, antes de detectar y corregir A-13 (`039ac18`); por eso apps muestra 1026 checks. La pasada 2 valida el HEAD final `039ac18`.

Ejecución desde árbol limpio en HEAD `ad72068` con `scripts/validate.sh` completo (sin `--fast`) y, a continuación, las suites de apps, SSG y regresiones. Log íntegro: `/tmp/quill/audit_validation_pass1.log`. Resultado: **VALIDATE_RC=0, APPS_RC=0, SSG_RC=0, REGRESSION_RC=0**, **18 líneas `PASS`, 0 `FAIL`, 0 `SKIP`, 0 `TIMEOUT`**, `VALIDATION OK`.

| Paso | Resultado exacto |
| --- | --- |
| `cargo tests` (con `QUILL_REQUIRE_SANITIZERS=1`) | PASS — 138 passed, 0 failed |
| `quill tests` | PASS — 34 passed, 0 failed, 3 skipped |
| `memory suite` GCC (ASan+UBSan+LSan) | PASS |
| `memory suite` Clang (ASan+UBSan+LSan) | PASS |
| `check_concurrency.sh` | PASS — ASan+UBSan+LSan: 22 checks; TSan: 20 ejecutados + 2 omitidos justificados (`hooks-pair`, `cycle-across-thread`); `concurrency harness: OK` |
| `test_arith_panics.sh` (`-O0` y `-O3 -DNDEBUG`) | PASS |
| `test_overflow_fallback.sh` (`CC=cc` y por defecto) | PASS (dos pasos) |
| `check_windows_cross.sh` (zig cc; Wine si disponible) | PASS |
| `M5 main Result contract probe` | PASS |
| `test_tooling.sh` (verify, lsp, dwarf, ffi) | PASS (dos pasos) |
| `test_features.sh` (macros, genéricos, traits, closures, hilos, net) | PASS |
| `test_validation_scripts.sh` | PASS — 18 checks |
| Fuzzing | PASS — frontend: 20 000 casos, 1 passed; runtime: 100 000 iteraciones, seed 12345 (`seed end 236426043618196090`) |
| Mutation testing | PASS — **17/17 mutantes detectados** con la firma esperada |
| `bench/run.sh` (benchmarks del proyecto) | PASS |
| `apps/tests/run_tests.py` | PASS — Quill 342/342, C 342/342, Rust 342/342; `TOTAL checks=1026 passed=1026 failed=0` |
| `ssg/scripts/test.sh` | PASS — `207 passed, 0 failed`, `INTEGRATION OK` |
| `quill test tests/regression_test.quill` | PASS — 1 passed, 0 failed |

### 3.4 Pasada 2 de validación

Ejecución desde árbol limpio en HEAD final `039ac18` con `scripts/validate.sh` completo (sin `--fast`) y, a continuación, las suites de apps, SSG y regresiones. Log íntegro: `/tmp/quill/audit_validation_pass2.log`. Resultado: **VALIDATE_RC=0, APPS_RC=0, SSG_RC=0, REGRESSION_RC=0**, **18 líneas `PASS`, 0 `FAIL`, 0 `SKIP`, 0 `TIMEOUT`**, `VALIDATION OK`.

| Paso | Resultado exacto |
| --- | --- |
| `cargo tests` (con `QUILL_REQUIRE_SANITIZERS=1`) | PASS — 138 passed, 0 failed |
| `quill tests` | PASS — 34 passed, 0 failed, 3 skipped |
| `memory suite` GCC (ASan+UBSan+LSan) | PASS |
| `memory suite` Clang (ASan+UBSan+LSan) | PASS |
| `check_concurrency.sh` | PASS — ASan+UBSan+LSan: 22 checks; TSan: 20 ejecutados + 2 omitidos justificados; sin carreras |
| `test_arith_panics.sh` (`-O0` y `-O3 -DNDEBUG`) | PASS |
| `test_overflow_fallback.sh` (`CC=cc` y por defecto) | PASS (dos pasos) |
| `check_windows_cross.sh` (zig cc; Wine si disponible) | PASS |
| `M5 main Result contract probe` | PASS |
| `test_tooling.sh` (verify, lsp, dwarf, ffi) | PASS (dos pasos) |
| `test_features.sh` (macros, genéricos, traits, closures, hilos, net) | PASS |
| `test_validation_scripts.sh` | PASS — 18 checks |
| Fuzzing | PASS — frontend: 20 000 casos, 1 passed; runtime: 100 000 iteraciones, seed 12345 (`seed end 236426043618196090`) |
| Mutation testing | PASS — **17/17 mutantes detectados** con la firma esperada |
| `bench/run.sh` (benchmarks del proyecto) | PASS |
| `apps/tests/run_tests.py` | PASS — Quill 343/343, C 342/342, Rust 342/342; `TOTAL checks=1027 passed=1027 failed=0` |
| `ssg/scripts/test.sh` | PASS — `207 passed, 0 failed`, `INTEGRATION OK` |
| `quill test tests/regression_test.quill` | PASS — 1 passed, 0 failed |

Esta pasada valida el HEAD final con la corrección A-13 y su prueba de regresión; coincide con la pasada 1 salvo en los checks añadidos de apps (1026 → 1027). No hubo fallos que corregir tras ella. Los benchmarks de la sección 4 se tomaron después, en exclusiva y sin otra validación concurrente.

## 4. Benchmarks

Mediciones tomadas en exclusiva (sin otra validación concurrente) en el mismo host Linux x86_64, 12 CPUs, 15 GiB, GCC 16.2.1 / Clang 23.1.5 / rustc 1.99.1 / Python 3.14.10. Logs: `/tmp/quill/audit_apps_bench_final.log`, `/tmp/quill/audit_ssg_bench_pass.log`; JSON: `apps/bench/results/bench_20261226_235606.json`. Son **medidas orientativas de una sola ejecución por escenario** (el harness hace medianas internas), no garantías universales.

### 4.1 Apps (`apps/bench/run_bench.py`, implementación completa)

**Procesador JSON (mediana ms / RSS máximo kB):**

| Registros | Quill | C | Rust |
| ---: | ---: | ---: | ---: |
| 1 000 | 3,29 ms / 4 904 kB | 3,49 ms / 5 336 kB | 1,10 ms / 3 060 kB |
| 10 000 | 34,51 ms / 29 704 kB | 34,94 ms / 30 556 kB | 5,91 ms / 7 156 kB |
| 100 000 | 346,56 ms / 274 476 kB | 347,98 ms / 285 368 kB | 52,80 ms / 50 660 kB |

**CLI de notas 10k (mediana ms / RSS kB):** Quill 20,13 list / 29,40 list_json / 18,33 stats / 17,22 validate / 29,62 export / 29,35 done / 29,69 add (17 344–18 616 kB); C 18,40 / 25,97 / 16,65 / 16,56 / 25,78 / 24,85 / 25,32 (15 928–17 080 kB); Rust 10,36 / 12,66 / 8,96 / 8,76 / 12,85 / 12,72 / 12,33 (13 440–14 260 kB). Arranque: Quill 0,362 ms, C 0,350 ms, Rust 0,432 ms.

**HTTP (rps mediana, p99 ms):**

| Perfil | Quill | C | Rust |
| --- | --- | --- | --- |
| health_c1 | 35 458 rps (p99 0,041) | 34 089 (0,043) | 34 338 (0,042) |
| health_c8 | 154 115 (0,073) | 148 539 (0,076) | 146 512 (0,077) |
| health_c32 | 146 530 (0,256) | 138 983 (0,279) | 139 963 (0,265) |
| health_c64 | 139 882 (0,514) | 132 263 (0,560) | 135 862 (0,520) |
| json_c8 | 151 725 (0,073) | 146 129 (0,076) | 146 770 (0,076) |
| hello_c8 | 152 995 (0,075) | 145 727 (0,076) | 146 296 (0,075) |
| echo_small_c8 | 141 098 (0,076) | 144 382 (0,076) | 143 948 (0,078) |
| echo_4k_c8 | 121 215 (0,092) | 131 373 (0,083) | 119 855 (0,087) |
| mixed_c8 | 148 111 (0,080) | 143 522 (0,078) | 147 490 (0,075) |

- Errores: **0** en todos los perfiles; equivalencia de salida: **19/19 MATCH**.
- Servidor: Quill arranque 1,366 ms, RSS idle 2 420 kB, pico 2 496 kB, tras carga 2 496 kB, `slow_fast_ok=True`; C idle 2 108 kB, `slow_fast_ok=False`; Rust idle 2 704 kB, `slow_fast_ok=False` (A-13 y su corrección).
- Comparación orientativa con la medición previa registrada en `docs/AUTONOMOUS_HARDENING_REPORT.md`/log anterior: Quill `health_c8` 183 686 → 154 115 rps y procesador 10k 32,78 → 34,51 ms. Son ejecuciones separadas de un solo host y sin A/B controlado, así que la diferencia de HTTP no permite concluir una regresión atribuible a las correcciones; queda como observación pendiente de repetir con más muestras. Las correcciones de `try_parse`/escritura atómica no muestran un coste apreciable en estas cifras.

### 4.2 SSG (`BENCH_SIZES="100 500 1000" bash ssg/scripts/bench.sh`)

Tiempos de build completo (wall mediana, ms) y RSS:

| N docs | j=1 | j=2 | j=4 | j=8 | RSS j1 | RSS j2–j8 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 52 ms | 34 ms | 21 ms | 18 ms | 4 196 kB | 5,2–6,5 MB |
| 500 | 244 ms | 154 ms | 105 ms | 82 ms | 9 848 kB | 13,8–14,5 MB |
| 1000 | 480 ms | 309 ms | 200 ms | 162 ms | 17 012 kB | 24,9–26,3 MB |

- Incremental N=1000: sin cambios 81 ms (j1) / 68 ms (j4); 1 documento 82 / 71 ms; cambio de plantilla 497 / 205 ms.
- Determinismo: `identical` en N=100, 500 y 1000 (j1 y j4).
- Escalado j8/j4 sobre j1 en N=1000: 3,0× / 2,4×. Sin regresión apreciable frente a la tabla anterior de 2026-12-26T19:49Z (481/305/198/158 ms), dentro del ruido de una sola muestra.
- El SSG ahora rechaza symlinks y resuelve el work root desde `cfg.root`; esas comprobaciones no cambian el rendimiento medido (dentro de las variaciones de muestra).

## 5. Problemas abiertos, sospechas y limitaciones

### 5.1 Problemas abiertos confirmados (no corregidos en esta auditoría)

1. **Divergencia de validación JSON en `POST /echo` entre implementaciones.** La sonda con los tres servidores del árbol actual dio:

   | Caso | Quill | C | Rust |
   | --- | --- | --- | --- |
   | `lone_surrogate` (`"\\uD800"`) | 200 | 200 | 400 |
   | `raw_ff` (bytes `0xff` sin UTF-8) | 200 | 200 | 400 |
   | `deep_500` (anidamiento 500) | 400 | 200 | 400 |
   | `max_float` (`1.79769313486232e+308`) | 200 | 200 | 200 |
   | `ok` (`"ok"`) | 200 | 200 | 200 |

   Causa: cada implementación usa un validador distinto (Quill mantiene `json.is_valid` sintáctico; C y Rust usan su propio parser/validador). No se unificó porque requiere decidir el contrato HTTP de validación JSON y alinear los tres validadores; queda como limitación abierta.
2. **Macros sin higiene y con doble evaluación.** Comportamiento confirmado en la rama: `shadow!(1)` devuelve 1, `addt!(t)` evalúa el argumento dos veces y `dup!(bump(0))` ejecuta `bump(0)` dos veces. Corregirlo exige una decisión de diseño sobre la semántica de macros; no se cambió a ciegas y queda documentado.
3. **Riesgos estructurales heredados que esta auditoría no corrigió** (documentados en `docs/ECOSYSTEM_MATURITY_REPORT.md`, no re-reproducidos aquí): falta de lock read-modify-write en la CLI (dos `add` concurrentes pueden perder una actualización aunque el fichero quede íntegro); salidas y caché del SSG no atómicas, sin borrado de huérfanos sin caché e invalidación global de plantillas; RNG no criptográfico y comportamiento de hilos creados fuera de `q_thread_spawn`/`fork()`; TLS con fallos ignorados; ciclos indirectos de JSON solo detectados sin `NDEBUG`; coste de refcounts atómicos (~2× en SSG intensivo en strings).
4. **HTTP:** no hay parada ordenada del proceso servidor (el drenaje por conexión sí se añadió); `net.send` con `sendstall` no tiene cota estricta de tiempo de envío.
5. **`q_net_send` > 2 GiB:** el clamp está implementado y revisado, pero no se ejecutó una prueba real de más de 2 GiB; la evidencia es solo por inspección.
6. **Servidores C y Rust con clientes estancados:** con 4 conexiones medio enviadas (una por worker), una petición rápida espera al deadline total de 2 s y el benchmark da `slow_fast_ok=False`. Es comportamiento preexistente en esas dos implementaciones (Quill se corrigió en `039ac18`); no se cambió por quedar fuera del objetivo de alineación de parsing y por no haber sido reportado como defecto antes.

### 5.2 Sospechas

No quedaron sospechas nuevas sin reproducir: todo lo observado en esta auditoría o se reprodujo y corrigió (sección 2) o se clasificó como limitación/riesgo abierto (sección 5.1). Los riesgos heredados de la sección 5.1.3 no se reauditaron en profundidad y por eso se listan como abiertos, no como confirmados en esta pasada.

### 5.3 Limitaciones de la auditoría

- **Plataforma:** validación real solo en Linux x86_64. Windows solo cross-compile con `zig cc` y Wine cuando el paso lo permite; `fs.is_symlink` en Windows (reparse points) no se probó nativo. macOS no disponible (incluida la ruta `SO_NOSIGPIPE`).
- **Alcance temporal:** una auditoría dirigida sobre los cambios y los componentes de riesgo; no es una verificación formal ni una campaña prolongada de estrés. El fuzzing y la mutación son los del script del proyecto, con las semillas y el conjunto de mutantes existentes.
- **Sin inyección de fallos:** no se probaron disco lleno, cortes de energía, señales externas ni fallos de asignación de memoria en todos los caminos.
- **Benchmarks:** un solo host, una sola ejecución por escenario (salvo las repeticiones internas del harness); son orientativos y no garantías universales.
- **Base y artefactos:** la base se reconstruyó desde `fa24e1e`; los repros y logs se conservan en `/tmp/quill/`, fuera del repositorio.
- **`q_json_is_valid`:** su semántica sintáctica se mantiene por contrato y tests existentes; la auditoría no la cambió.

## 6. Evaluación honesta del estado de Quill

Lo que sostiene la evidencia:

- Las correcciones cubren defectos **confirmados con reproducción** en permisos de escritura atómica, concurrencia de hilos, doble drop de hooks, precisión de floats JSON, SSG (symlinks y cwd), HTTP (parsing, plazos, drenaje, 413, obs-text), apps (validación y escritura atómica) y compilador (inferencia y colisiones de nombres).
- Las suites ampliadas pasan: apps 1027/1027 (Quill 343, C 342, Rust 342), SSG 207/207, regresiones Quill, harness de concurrencia con ASan/UBSan/LSan y TSan, memory suites GCC/Clang y la validación completa del proyecto en dos pasadas (ver resultados en la sección 3).
- No se detectaron regresiones en las pruebas ejecutadas ni fugas/carreras en los escenarios cubiertos.

Lo que impide declarar Stable:

- La divergencia de validadores JSON en `/echo` sigue existiendo entre Quill, C y Rust.
- Las macros carecen de higiene y evalúan argumentos múltiples veces.
- No hay validación nativa en Windows ni en macOS; `q_net_send` > 2 GiB no se ejecutó.
- Persisten riesgos estructurales del ecosistema (concurrencia de CLI sin lock, escrituras no atómicas/caché del SSG, RNG, TLS, ciclos JSON en release, coste de refcounts).
- La validación es de un único host y con los arneses del proyecto; no sustituye una campaña prolongada de estrés, inyección de fallos ni pruebas de plataforma.

Conclusión: **Quill está en un estado de endurecimiento sustancial y verificable, apto para las apps y escenarios probados con las limitaciones documentadas, pero no listo para declarar Stable general.** La decisión sobre Stable debe esperar a cerrar los problemas abiertos, validar plataformas nativas y ampliar el estrés.

## 7. Commits de la auditoría

| Commit | Área | Contenido |
| --- | --- | --- |
| `84fa3a8` | Compilador | Inferencia de `unwrap_err`/`ok_or`/`os.args`, colisiones de nombres generados, primitivo `fs.is_symlink` en HIR/verifier/codegen |
| `7a841f3` | Runtime | Metadatos en escritura atómica, floats `%.17g`, hooks emparejados, join concurrente con condvar, clamp de `q_net_send`, `q_fs_is_symlink`, contratos documentados |
| `8d83718` | SSG | Work root bajo `cfg.root`, workers rederivan la raíz, rechazo de symlinks y tests de integración |
| `e21eda0` | Apps | Parsing HTTP y plazos alineados, TE/CL, drenaje y 413, `try_parse` y escritura atómica en procesadores/CLI, suite compartida ampliada |
| `ba4f5c6` | Pruebas | Regresiones Quill y harness C de concurrencia |
| `ad72068` | Apps HTTP | Parser Rust basado en bytes: acepta valores de cabecera `obs-text` (0x80-0xff) como Quill y C; regresión compartida |
| `039ac18` | Apps HTTP | Quill responde 408 al timeout de inactividad y libera el worker; test de regresión con cuatro clientes estancados (A-13) |

Los binarios y artefactos de build no se versionan (están ignorados por git). El árbol de trabajo queda limpio tras el commit de documentación.

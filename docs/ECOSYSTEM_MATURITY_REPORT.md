# Informe de madurez del ecosistema Quill

**Rama:** `exp/concurrency-runtime` · **HEAD funcional:** `039ac18` (documentación y benchmarks en commits posteriores) · **Fecha:** 2026-12-26
**Ámbito:** `<repo>` (el repo Stable `<baseline-repo>`
permanece intacto en `8ef6d49`).
**Método:** revisión de código, auditorías reproducibles sobre apps reales y
SSG, ejecución de suites (sanitizers, TSan, tests de apps y SSG), benchmarks
comparativos contra C y Rust, y validación completa con `scripts/validate.sh`.
Las cifras marcadas como **medido** proceden de ejecuciones registradas; las
marcadas como **estimación** son inferencias o valores no reproducidos en esta
misión.

Documentos relacionados: [`INDEPENDENT_AUDIT_REPORT.md`](INDEPENDENT_AUDIT_REPORT.md),
[`CONCURRENCY_RUNTIME_REPORT.md`](CONCURRENCY_RUNTIME_REPORT.md),
[`CONCURRENCY_AUDIT_REPORT.md`](CONCURRENCY_AUDIT_REPORT.md),
[`QUILL_PROJECT_STATE.md`](QUILL_PROJECT_STATE.md),
[`../ssg/docs/BENCHMARKS.md`](../ssg/docs/BENCHMARKS.md),
[`../ssg/docs/LIMITATIONS.md`](../ssg/docs/LIMITATIONS.md),
[`../ssg/docs/EVALUATION.md`](../ssg/docs/EVALUATION.md).

---

## 1. Apps y escenarios evaluados

El ecosistema del repo contiene una app de servidor HTTP, un procesador JSON,
una CLI de notas, un generador de sitios estáticos (SSG) y el harness de
benchmarks/apps:

| App | Qué hace | Escenarios probados | Resultado (medido) |
| --- | --- | --- | --- |
| `apps/http_server` | Servidor HTTP/1.1 con hilos | Carga: health c8/c32, echo 4 KB c8, mixed c8; cliente lento (slowloris); deadline por petición | 178,130–212,523 rps health; 0 errores; slow_fast_ok=True; petición lenta respondida con 408 (test Quill-only) |
| `apps/json_processor` | Procesa JSONL y escribe salida | Bench 1k/10k/100k con equivalencia de salida; 16 escritores × 10 rondas; 60 reescrituras + 4 lectores concurrentes | Equivalencia MATCH en todos los tamaños; 10/10 parse_ok sin corrupción; 60/60 escritores rc 0 y 1,019 lecturas sin errores |
| `apps/notes_cli` | CLI de notas con JSON | Bench 10k (list/list_json/stats/...); 32 `add` concurrentes × 5 rondas; add + lectores | Bench correcto; lectores 2,163 sin errores; `add` concurrentes pierden actualizaciones (3–4/32 retenidos; limitación documentada) |
| `ssg` (Quill) | Generador de sitios estáticos | Determinismo j1/j2/j4/j8; builds concurrentes del mismo proyecto; benchmark 100–2000 docs; RSS e incremental | Determinismo `identical`; 407 ficheros con digest `0dc352cbaf27c906`; builds concurrentes `rcs=[0,0]` y digest igual al build único (`b60003db608e2c2c`) |
| `ssg` suite | Autotests del SSG | `ssg/scripts/test.sh` (incluye fuzzer, symlinks, cwd ajeno y builds concurrentes) | **207 passed, 0 failed** |
| Apps suite | Tests de integración de apps (Quill/C/Rust) | `python3 apps/tests/run_tests.py` | **1027 passed, 0 failed** (Quill 343, C 342, Rust 342) |
| Runtime | Pools, transferencia entre hilos, join concurrente, hooks, JSON compartido, RNG, handles, net, fds, LSan/ASan/TSan | `scripts/check_concurrency.sh` | ASan+UBSan+LSan OK (22 checks); TSan OK (20 ejecutados, 2 omitidos justificados) |
| Stdlib y regresiones | Contratos de stdlib y regresiones de la auditoría | `quill test tests/` y `quill test tests/regression_test.quill` | **34 passed, 0 failed, 3 skipped**; regresión 1 passed |

Escenarios de auditoría adicionales (scripts en
`<tmp>/eco-audit/apps/`): `atomic_audit.py` (escritura concurrente
de processor y CLI, incluidas lecturas concurrentes y `temp_left`),
`ssg_audit.py` (determinismo, concurrencia y tiempos del SSG) y el benchmark de
apps (`apps/bench/run_bench.py`; raw machine-specific outputs are excluded
from this public copy and can be regenerated locally).

El benchmark de apps no solo mide tiempos: compara la salida de Quill, C y Rust
para el procesador y para la CLI. En esta ejecución **todas las equivalencias
fueron `True`** (19 comprobaciones). El servidor se probó con el mismo
generador de carga para las tres implementaciones.

---

## 2. Fallos encontrados, gravedad y reproducción

Solo se corrigieron fallos reproducibles con evidencia. La columna «Repro»
indica el escenario o test que lo demuestra.

| ID | Gravedad | Área | Fallo | Repro | Estado |
| --- | --- | --- | --- | --- | --- |
| E1 | **Alta** | JSON compartido | `rc` de `QStr/QArr/QMap/QJson` no atómico: `retain`/`release` concurrentes pierden incrementos y pueden liberar antes de tiempo (UAF). TSan: 15 carreras con 4 hilos. | `tests/concurrency/thread_pools.c` (`test_json_shared_accessors`), TSan; auditoría F1 | **Corregido** en `eda209f` (refcounts atómicos `q_rc_*`). Mutación concurrente del mismo grafo sigue no soportada |
| E2 | **Alta** | JSON | `q_json_reaches` escribía `visit` en nodos compartidos; falso negativo determinista con marcas obsoletas al transferir un grafo a otro hilo | `tests/concurrency` (`stale_visit.c` en auditoría; `test_json_cycle_marks`), TSan | **Corregido** en `ba7e96c` (hash set local por llamada) |
| E3 | **Alta** | Hilos | Doble `join` producía UAF/doble free; un handle arbitrario se desreferenciaba como puntero | `thread_pools.c` (doble join y handles inválidos) bajo ASan | **Corregido** en `ba7e96c` (handles con generación, `join` consume el handle) |
| E4 | **Alta** | Runtime | Pools globales de `QStr/QMap/QJson` protegidos por un mutex que se activaba con el primer hilo (`q_mt_mode`/`q_pool_lock`): serializaba la ejecución multihilo | `bench/concurrency`; SSG con `jobs=4` (~4× más lento) | **Corregido** en `b5dc651` (pools TLS por hilo con limpieza al salir) |
| E5 | **Alta** (RSS) | SSG | RSS con `jobs>1` era ~3× el de 1 hilo porque cada worker parseaba y retenía el array `jobs.json` completo | `ssg_audit.py`, `ssg/scripts/bench.sh` | **Corregido** en `1da6646` (`jobs.jsonl`, un job por línea; −52 % de pico) |
| E6 | **Alta** | HTTP server | Sin deadline total por petición: un cliente lento o goteando (slowloris) retenía un worker indefinidamente | `apps/bench` slow client (C/Rust `fast_ok=False`); test Quill-only en `apps/tests/run_tests.py` | **Corregido** en `ccf8dc3` (deadline 2 s, respuesta 408) |
| E7 | **Media** | Processor/CLI | Escritura directa de JSON: lectores concurrentes podían observar JSON truncado o corrupto | `atomic_audit.py`: 60 reescrituras + 4 lectores; 16 escritores × 10 | **Corregido** en `a5d1e85` (usan `fs.write_atomic`); lectores sin errores y sin `.tmp` residuales |
| E8 | **Media** | Net (POSIX) | `q_tcp_connect_timeout` usaba `select()` y fallaba con fds ≥ `FD_SETSIZE` | `test_connect_timeout_high_fd` con fd=1030 | **Corregido** en `eda209f` (`poll()` con `EINTR` y deadline; Windows conserva `select()` sin validar nativo) |
| E9 | **Media** | Net | Listener compartido no cacheado filtraba el fd original tras `dup` | Test de contabilidad de fds en `check_concurrency.sh` | **Corregido** en `492a366` (cierra el descriptor original) |
| E10 | **Media** | Windows | No compilaba con `zig cc`: `QUILL_NOIPA` sin definir, `dllexport` en declaraciones internas, callback FLS sin `WINAPI` en 32 bits; `q_clock_ms` sin ruta robusta | `scripts/check_windows_cross.sh` (cross + Wine x86_64/x86) | **Corregido** en `ba7e96c` y `eda209f` (`GetTickCount64()`); validado solo cross+Wine |
| E11 | **Media** | RNG | Todos los hilos nuevos arrancaban con la misma semilla fija | Test de RNG en 4 hilos (`thread_pools.c`) | **Corregido** en `ba7e96c` (semilla derivada del padre + contador TLS) |
| E12 | **Media** | SSG | Dos builds concurrentes del mismo proyecto compartían `.quill-ssg-work` y podían corromperse (E211/ficheros mezclados) | Test concurrente en `ssg/scripts/test.sh` | **Corregido** en `b74182e`; lock movido a la raíz del proyecto y extendido a `clean` en `c647008` (espera 120 s, E100 si es viejo) |
| E13 | Baja | Windows | `q_clock_ms` dependía de una ruta no robusta | Revisión y cross-compile | **Corregido** en `eda209f` (`GetTickCount64()`) |
| E14 | Rendimiento (trade-off) | Runtime | Hacer atómicos los refcounts cuesta ~2× en el SSG y ~6–8 % en apps JSON/CLI | A/B mismo `main.c` N=400 (97 → 191 ms) y bench de apps | **Coste aceptado** y documentado; optimización futura |
| E15 | Limitación | CLI | `add` concurrente pierde actualizaciones (sin lock read-modify-write) | 32 adds concurrentes × 5 rondas: 3–4/32 retenidos | **No corregido** (decisión de alcance); el JSON queda íntegro con `write_atomic` |
| E16 | Limitación | JSON | Mutar el mismo grafo JSON desde varios hilos no está soportado | Contrato documentado | **No soportado** por diseño actual |

### Detalle de reproducción de los casos clave

- **JSON compartido (E1/E2):** `scripts/check_concurrency.sh` ejecuta
  `tests/concurrency/thread_pools.c` con ASan+UBSan+LSan y TSan. Incluye
  `test_json_shared_accessors` (lectura compartida con `get/at/as_str` y
  retención), ciclo con marcas obsoletas, RNG por hilo, doble join y handles
  inválidos.
- **Escritura concurrente (E7):** `atomic_audit.py` lanza 16 procesos del
  procesador sobre el mismo fichero 10 rondas: resultado
  `parse_ok=10/10 corrupt=0 mismatched=0 temp_left=0`; después 60 reescrituras
  con 4 lectores: `writers_rc0=60/60 reads_ok=1019 read_errors=0`. Para la CLI,
  `add` + lectores: `reads_ok=2163 reads_err=0`.
- **Slowloris (E6):** en `apps/bench` Quill responde `slow_fast_ok=True` con 4
  conexiones lentas; C y Rust bloquean un worker (`fast_ok=False`). En
  `apps/tests/run_tests.py` hay un test Quill-only de goteo que recibe 408.
- **Concurrencia del SSG (E12):** `ssg/scripts/test.sh` lanza dos builds del
  mismo proyecto; ambos rc 0 y el digest del árbol coincide con el build único.
- **Timeout de conexión (E8):** `test_connect_timeout_high_fd` abre fds hasta
  ~1030 y comprueba que el timeout (~100 ms) funciona sin fallar por
  `FD_SETSIZE`.

---

## 3. Correcciones y commits

Commits relevantes de la rama desde la base estable de trabajo
(`mission01-maturation`, con `8ef6d49` como ancestro):

| Commit | Cambio | Verificación |
| --- | --- | --- |
| `1ce251b` | Stdlib: errores recuperables, timeouts de net, mayúsculas Unicode, orden de Map | Tests de stdlib y apps |
| `0065cc5` | `net.try_recv`, Map compacto, runs Unicode | Tests de stdlib |
| `f9c09d4` | Compilador: fuga M-1, falso E145, NUL/Unicode del lexer | `cargo test`, memoria |
| `6a4e9a3` | Cierre de huecos M-5 y clasificación M-3/M-6/M-7 | Suite estable |
| `6d1f1ed` | Núcleo del SSG en Quill | `ssg/scripts/test.sh` |
| `c453567` | Tests del SSG: self-tests, fixtures, fuzzer, suite de integración y `bench.sh` | 167 checks iniciales |
| `edfd4e6`, `b50da2b` | Sitio demo y documentación del SSG | Docs |
| `b5dc651` | **Pools TLS por hilo con limpieza al salir**; elimina el mutex global | `check_concurrency.sh`; bench SSG |
| `fcffd6b` | Harness Rust de concurrencia del runtime (matriz 1–8 hilos) | `scripts/check_concurrency.sh` |
| `9b01049` | Informe de concurrencia y actualización del SSG | Docs |
| `ba7e96c` | **Ciclo JSON sin marcas compartidas, RNG por hilo, handles consumibles; arreglos Windows** | ASan/UBSan/LSan, TSan, cross+Wine |
| `429d639` | Tests de JSON compartido, marcas obsoletas, RNG, doble join; smoke Windows | Suite de concurrencia |
| `1da6646` | **SSG: `jobs.jsonl` por worker**, −52 % RSS paralelo | Bench y determinismo |
| `ca97784`, `655e47a` | Auditoría de concurrencia/memoria/determinismo y validación completa registrada | Docs |
| `492a366` | Cierra el listener compartido no cacheado tras `dup`; test de fds | `check_concurrency.sh` |
| `eda209f` | **Refcounts atómicos** (`q_rc_load/store/inc/dec`), `poll()` en `q_tcp_connect_timeout` POSIX, `q_clock_ms` Windows (`GetTickCount64`), `q_write_file_atomic`; tests en `tests/concurrency/thread_pools.c` | ASan/UBSan/LSan+TSan; 1200 reemplazos atómicos |
| `ccf8dc3` | **HTTP server: deadline total 2 s por petición (408)**; test slowloris Quill-only | `apps/tests/run_tests.py` (303) |
| `a5d1e85` | **`fs.write_atomic` público** en HIR/codegen y uso en `json_processor` y `notes_cli` | `tests/stdlib_test.quill`; auditoría de apps |
| `b74182e` | **SSG: lock de builds concurrentes** con `fs.mkdir`, espera 120 s, E100 si es viejo | `ssg/scripts/test.sh` (172) |
| `f77ab3e`, `b9fafe5`, `1421590`, `500b116`, `6292047`, `6635f70`, `1039989`, `c647008`, `563f962`, `ee14d35`, `79da68d`, `ff01ebd`, `0e7ece7`, `4fb1d8a`, `f0583dd`, `96d45d1`, `3e37f7c` | Misión de endurecimiento autónomo previa (memoria/concurrencia, parser, SSG, build, validación); detalle en `AUTONOMOUS_HARDENING_REPORT.md` | Suites de memoria, TSan, features, apps y SSG |
| `84fa3a8` | **Compilador: inferencia genérica, colisiones de nombres y `fs.is_symlink`** | `tests/regression_test.quill`; repros antes/después |
| `7a841f3` | **Runtime: modo en escritura atómica, floats `%.17g`, hooks emparejados, join concurrente, clamp de `q_net_send`, `q_fs_is_symlink`** | ASan/UBSan/LSan+TSan y regresiones |
| `8d83718` | **SSG: rechazo de symlinks y work root bajo `cfg.root`** | `ssg/scripts/test.sh` (207) |
| `e21eda0` | **Apps: HTTP alineado, drenaje y 413, `try_parse`, escritura atómica** | `apps/tests/run_tests.py` (1026) |
| `ba4f5c6` | Regresiones Quill y harness C de concurrencia | `quill test`; `check_concurrency.sh` (22) |
| `ad72068` | **HTTP Rust: cabeceras `obs-text` (0x80–0xff) como Quill y C** | Suite compartida de apps |
| `039ac18` | **HTTP Quill: 408 al timeout de inactividad, sin inanición de workers** (regresión A-13 detectada en benchmark) | Benchmark `slow_fast_ok=True`; suite de apps (1027) |

Los commits de documentación/benchmarks de esta misión (correcciones de
documentación desactualizada, tablas nuevas y este informe) se añaden encima
de `039ac18` sin tocar código funcional.

### 3.1 Hallazgos de la auditoría independiente (A-01..A-13)

La auditoría independiente posterior a `fa24e1e` confirmó y corrigió estos
defectos; cada uno tiene reproducción antes/después y regresión (detalle y
comandos en [`INDEPENDENT_AUDIT_REPORT.md`](INDEPENDENT_AUDIT_REPORT.md)):

| ID | Área | Gravedad | Hallazgo | Commit |
| --- | --- | --- | --- | --- |
| A-01 | Runtime/FS | Alta | `q_write_file_atomic` perdía bits setuid/setgid al escribir tras restaurar modo | `7a841f3` |
| A-02 | Runtime/Hilos | Alta | `q_thread_join` concurrente: el segundo devolvía sin esperar y liberaba el slot | `7a841f3` |
| A-03 | Runtime/Memoria | Alta | Hooks `drop`/`retain` desparejados: doble drop o fuga en copias superficiales | `7a841f3` |
| A-04 | Runtime/JSON | Media | Floats con `%.15g`: round-trip no exacto; máximo double no reparseable | `7a841f3` |
| A-05 | Runtime/JSON | Media | `json.is_valid` sintáctico usado como semántico por apps; contrato sin documentar | `7a841f3`, `e21eda0` |
| A-06 | Runtime/Red | Media | `q_net_send` truncaba/convierte a negativo payloads > `INT_MAX` | `7a841f3` (prueba >2 GiB no ejecutada) |
| A-07 | SSG/Seguridad | Alta | `walk_files` seguía symlinks y publicaba ficheros externos | `84fa3a8`, `8d83718` |
| A-08 | SSG/Fiabilidad | Media | Work root relativo al cwd; fallaba desde cwd ajeno de solo lectura | `8d83718` |
| A-09 | Apps/HTTP | Alta | Divergencias de parsing, plazos, TE/CL, drenaje/413 y `obs-text` entre Quill/C/Rust | `e21eda0`, `ad72068` |
| A-10 | Apps/JSON y escritura | Media | `is_valid`+`parse` dejaba pasar surrogates; reemplazo directo no atómico | `e21eda0` |
| A-11 | Compilador/Genéricos | Media | `unwrap_err`/`ok_or`/`os.args` inferidos mal al cruzar genéricos | `84fa3a8` |
| A-12 | Compilador/Nombres | Media | `__Closure_*` y `__thread_fn_N` chocaban con declaraciones del usuario | `84fa3a8` |
| A-13 | Apps/HTTP | Media | Regresión de la propia auditoría (`e21eda0`): `recv_chunk` esperaba al deadline total de 2 s aunque hubiera timeout de inactividad; 4 conexiones estancadas bloqueaban una petición rápida | `039ac18` |

---

## 4. Benchmarks frente a referencias

**Entorno medido:** Linux 7.3.5-2-cachyos x86_64, 12 CPUs lógicas, `gcc`
16.2.1, `clang` 23.1.5, `rustc 1.99.1`, `Python 3.14.10`, `zig cc 0.17.1`.
Cifras de una ejecución local de `apps/bench/run_bench.py` y
`ssg/scripts/bench.sh` (raw machine-specific outputs and logs are excluded
from this public copy). Son mediciones de esta máquina,
una sola ejecución por escenario (con medianas internas del harness); las
diferencias de pocos ms no son significativas.

### 4.1 Procesador JSON (`apps/bench`, mediana / RSS máximo)

| N | Quill wall / RSS | C wall / RSS | Rust wall / RSS |
| ---: | --- | --- | --- |
| 1,000 | 3.29 ms / 4,904 KB | 3.49 ms / 5,336 KB | 1.10 ms / 3,060 KB |
| 10,000 | 34.51 ms / 29,704 KB | 34.94 ms / 30,556 KB | 5.91 ms / 7,156 KB |
| 100,000 | 346.56 ms / 274,476 KB | 347.98 ms / 285,368 KB | 52.80 ms / 50,660 KB |

- Quill y C están prácticamente igualados en tiempo (Quill ligeramente por
  delante) y RSS; Rust es ~6× más rápido en este parseo. **Medido.**
- La equivalencia de salida (stdout y digest) es `MATCH` en 1k/10k/100k.
- Frente a la medición previa de la rama (32,78 ms en 10k), la diferencia
  (~5 %) entra en la variación de una sola muestra; no se atribuye a un cambio
  concreto.

### 4.2 CLI de notas (`apps/bench`, 10k notas)

| Operación | Quill | C | Rust |
| --- | ---: | ---: | ---: |
| `list` | 20.13 ms | 18.40 ms | 10.36 ms |
| `list --json` | 29.40 ms | 25.97 ms | 12.66 ms |
| `stats` | 18.33 ms | 16.65 ms | 8.96 ms |
| `validate` | 17.22 ms | 16.56 ms | 8.76 ms |
| `export` | 29.62 ms | 25.78 ms | 12.85 ms |
| `done` | 29.35 ms | 24.85 ms | 12.72 ms |
| `add` | 29.69 ms | 25.32 ms | 12.33 ms |

RSS de Quill ~17.3 MB (17,344–18,616 KB según operación); C ~16–17 MB; Rust
~13.5–14.3 MB. Arranque: Quill 0.362 ms, C 0.350 ms, Rust 0.432 ms. Quill
queda en el orden de C (~5–15 % por encima); Rust es ~1.8–2.4× más rápido.
**Medido.**

### 4.3 Servidor HTTP (`apps/bench`, rps mediana; p99 en ms)

| Perfil | Quill | C | Rust |
| --- | --- | --- | --- |
| `health_c1` | 35,458 rps (p99 0.041) | 34,089 (0.043) | 34,338 (0.042) |
| `health_c8` | 154,115 (0.073) | 148,539 (0.076) | 146,512 (0.077) |
| `health_c32` | 146,530 (0.256) | 138,983 (0.279) | 139,963 (0.265) |
| `health_c64` | 139,882 (0.514) | 132,263 (0.560) | 135,862 (0.520) |
| `json_c8` | 151,725 (0.073) | 146,129 (0.076) | 146,770 (0.076) |
| `hello_c8` | 152,995 (0.075) | 145,727 (0.076) | 146,296 (0.075) |
| `echo_small_c8` | 141,098 (0.076) | 144,382 (0.076) | 143,948 (0.078) |
| `echo_4k_c8` | 121,215 (0.092) | 131,373 (0.083) | 119,855 (0.087) |
| `mixed_c8` | 148,111 (0.080) | 143,522 (0.078) | 147,490 (0.075) |

- **Medido:** 0 errores en todos los perfiles; equivalencia de salida 19/19
  `MATCH`; p50/p95/p99 de Quill en ~0.03–0.51 ms según perfil; arranque hasta
  aceptar 1.366 ms; RSS idle 2,420 KB, HWM y tras carga 2,496 KB.
- **Cliente lento:** `slow_fast_ok=True` en Quill (0.302 s con 4 conexiones
  estancadas) y `False` en C y Rust, que conservan el comportamiento
  solo-deadline-total. Fue una regresión introducida en `e21eda0` y corregida
  en `039ac18` (A-13).
- **Cautela:** la medición previa de la rama dio 183,686 rps en `health_c8` y
  212,523 en `health_c32`; al ser ejecuciones separadas de un solo host sin A/B
  controlado, la diferencia no permite concluir una regresión de rendimiento
  atribuible a las correcciones. Queda pendiente repetir con más muestras.

### 4.4 SSG (Quill puro; `ssg/scripts/bench.sh`)

El script recompila el SSG con el modo por defecto (`-O2`, sin `--release`).
Datos de esta pasada (`BENCH_SIZES="100 500 1000"`):

| N docs | j=1 | j=2 | j=4 | j=8 | RSS j1 | RSS j2–j8 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 52 ms | 34 ms | 21 ms | 18 ms | 4,196 KB | 5.2–6.5 MB |
| 500 | 244 ms | 154 ms | 105 ms | 82 ms | 9,848 KB | 13.8–14.5 MB |
| 1000 | 480 ms | 309 ms | 200 ms | 162 ms | 17,012 KB | 24.9–26.3 MB |

- Escalado `jobs>1` sobre `jobs=1`: N=1000 2,4× (j4) y 3,0× (j8); N=500
  2,3× y 3,0×. Fracción secuencial implícita ~25–30 % (Amdahl, **estimación**
  a partir de los tiempos medidos). Riesgo de medición: una sola muestra por
  escenario; cada dato es **medido**, la inferencia es **estimada**.
- Incremental (N=1000): sin cambios 81 ms (j1) / 68 ms (j4); un documento
  editado 82 / 71 ms; cambio de plantilla reconstruye todo (497 / 205 ms).
  **Medido.**
- Determinismo: `identical` en 100/500/1000 (j1 y j4). **Medido.**
- Sin diferencia apreciable frente a la tabla previa (481/305/198/158 ms en
  N=1000), dentro del ruido de una sola muestra. El rechazo de symlinks y el
  work root bajo `cfg.root` no cambian el rendimiento medido.

### 4.4 SSG (Quill puro; `ssg/scripts/bench.sh`)

El script recompila el SSG con el modo por defecto (`-O2`, sin `--release`).
Datos de una ejecución local con `./ssg/scripts/bench.sh` (2026-12-26T19:49:16Z;
raw output excluded from this public copy):

| N docs | j=1 | j=2 | j=4 | j=8 | RSS j1 | RSS j4/j8 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 51 ms | 33 ms | 21 ms | 16 ms | 4.1 MB | 5.6–6.4 MB |
| 500 | 241 ms | 156 ms | 105 ms | 88 ms | 9.6 MB | 13.5–14.4 MB |
| 1000 | 481 ms | 305 ms | 198 ms | 158 ms | 16.7 MB | 24.5–25.0 MB |
| 2000 | 973 ms | 603 ms | 393 ms | 316 ms | 30.5 MB | 46.3–47.5 MB |

- Escalado `jobs>1` sobre `jobs=1`: N=1000 2,4× (j4) y 3,0× (j8); N=2000
  2,5× y 3,1×. Fracción secuencial implícita ~25–30 % (Amdahl, **estimación**
  a partir de los tiempos medidos). Riesgo de medición: una sola muestra por
  escenario; cada dato es **medido**, la inferencia de la fracción secuencial
  es **estimada**.
- Incremental (j1): sin cambios 81 ms (N=1000) y 167 ms (N=2000), ~5,9× y
  ~5,8× más rápido que el full; un documento editado 83/163 ms; cambio de
  plantilla reconstruye todo (498/1002 ms). **Medido.**
- Determinismo: `identical` en 100/500/1000/2000; builds concurrentes con la
  misma salida que uno único. **Medido.**

**A/B de refcounts atómicos:** mismo `main.c` generado, N=400, `-O3`:
runtime de `492a366` 97 ms (jobs=1) y 42 ms (jobs=8); runtime actual 191 ms
(jobs=1) y 62 ms (jobs=8). Es un ~2× en este workload intensivo en strings
(**medido**); en el procesador JSON el coste observado es ~6–7 % y en la CLI
~8 % (**medido** por comparación de benchmarks). Reducir este coste (préstamos
sin retain en lecturas o rc no atómico para nodos privados) queda como trabajo
futuro (**estimación** de que recuperaría buena parte del ~2×, no validada).

### 4.5 Runtime: concurrencia (harness Rust)

`bench/concurrency` (matriz 1–8 hilos) forma parte de la validación; el
runtime TLS escala en el workload de strings hasta ~5× con 8 hilos, con RSS
acotado (~+7 % en la prueba de estabilidad: 2,756–2,884 KB frente a 2,692 KB,
mismo checksum). **Medido** en la misión de concurrencia.

---

## 5. Memoria y estabilidad

- **Sanitizers (medido):** `scripts/check_concurrency.sh` ejecuta
  ASan+UBSan+LSan (22 checks, todos OK) y TSan (20 ejecutados + 2 omitidos
deliberadamente: `hooks-pair` y `cycle-across-thread` no son válidos bajo
TSan). `scripts/validate.sh` incluye además la suite de memoria con GCC y
Clang (`scripts/check_memory.sh`), `test_arith_panics.sh`,
  `test_overflow_fallback.sh`, `check_windows_cross.sh`, `test_tooling.sh`,
  `test_features.sh`, `test_validation_scripts.sh`, fuzzing, mutación y
  benchmarks. Resultados exactos de las dos pasadas en
  [`INDEPENDENT_AUDIT_REPORT.md`](INDEPENDENT_AUDIT_REPORT.md).
- **Escritura atómica bajo carga (medido):** 1,200 reemplazos atómicos
  concurrentes con lectores en `check_concurrency.sh` (sin lecturas
  corruptas); en apps, 60 reescrituras + 4 lectores y 16 escritores × 10
  rondas con `parse_ok=10/10`, `corrupt=0`, `temp_left=0`.
- **Estabilidad de memoria (medido):** el servidor HTTP mantiene RSS idle
  2,356 KB y tras la carga 2,420 KB; el SSG con JSONL queda en ~1,5× el RSS
  del modo de 1 hilo; el procesador JSON 10k usa ~29 MB (vs ~31 MB antes);
  la CLI ~17.3 MB (vs ~18.2 MB antes).
- **Tests de apps:** **1027 passed, 0 failed** (Quill 343, C 342, Rust 342). **SSG:** **207 checks, 0 failed**. **Regresiones Quill:**
  `quill test tests/regression_test.quill` 1 passed; `quill test tests/`
  34 passed, 0 failed, 3 skipped. **Validación completa:** dos pasadas de
  `scripts/validate.sh`: resultados exactos en
  [`INDEPENDENT_AUDIT_REPORT.md`](INDEPENDENT_AUDIT_REPORT.md) (§3.3–3.4).
- **Riesgos de memoria conocidos (no reproducidos como fallo en las pruebas):**
  los ciclos de referencias no se liberan en release; los ciclos indirectos de
  `Json` solo se detectan sin `NDEBUG`; handles de hilo nunca unidos
  retienen la estructura del hilo; fallos de creación de clave TLS se ignoran.

---

## 6. Cobertura de ownership y concurrencia

**Ownership y refcounts**
- `QStr`, `QArr`, `QMap` y `QJson` usan refcounts atómicos
  (`q_rc_load/store/inc/dec`); los campos `int64_t` no cambiaron. El codegen
  retiene/libera en asignaciones, returns, breaks y temporales.
- Structs y enums del usuario son dueños de sus campos refcounted
  (`q_ret_<T>`/`q_drop_<T>` y hooks de contenedores).
- `Result[T, E]`/`Option[T]` y `?` limpian recursos en retorno temprano
  (cubierto por `tests/memory/` y la suite de memoria de
  `scripts/validate.sh`).
- `fs.write_atomic` añade una operación de escritura segura: temporal en el
  mismo directorio, `fsync`, `rename` (POSIX) o `_commit`+`MoveFileExA`
  (Windows). No es un lock read-modify-write.

**Concurrencia**
- Pools TLS por hilo con limpieza al salir; sin mutex global.
- `thread.spawn`/`join` con handles consumibles; RNG con semilla derivada
  por hilo (los pthreads crudos fuera de `q_thread_spawn` repiten secuencia:
  limitación).
- `net`: TCP bloqueante con `tcp_listen_shared` (listener dup y cierre del
  original), `accept`, `send`, `recv`, `try_recv`, `set_timeout`,
  `shutdown`, `close` y `tcp_connect_timeout` (`poll()` en POSIX).
- Contrato de JSON compartido: la lectura con `get/at/as_str` es segura entre
  hilos tras `eda209f`; la mutación del mismo grafo no está soportada y la
  detección de ciclos indirectos es solo debug.
- Límites del lenguaje: `thread.spawn` no captura variables (`E267`) ni
  acepta closures anidadas (`E269`); no hay canales. `scripts/test_features.sh`
  valida macros, genéricos, traits, closures, hilos y TCP.
- Cobertura de pruebas de concurrencia: **22 checks** en
  `check_concurrency.sh` (pools, transferencia entre hilos, limpieza TLS,
  JSON compartido, 1,200 reemplazos atómicos con lectores, timeout con fd
  alto, contabilidad de fds, RNG por hilo, doble join/handles, join
  concurrente, hooks desparejados, ciclo JSON, modo setuid/setgid en escritura
  atómica, round-trip de floats) + tests de apps (1027) + SSG concurrente
  (207) + regresiones Quill (34 tests).
- **No cubierto:** mutación concurrente de JSON, read-modify-write concurrente
  de ficheros (CLI), señales/fallos de disco durante escrituras, Windows nativo
  con red, propiedad a través de FFI C más allá de lo documentado.

---

## 7. Compatibilidad y limitaciones

- **Plataformas:** validado en Linux x86_64. Windows solo se comprueba con
  `zig cc` (0.17.1 en la validación actual; 0.15.x en la auditoría original) y
  ejecución bajo Wine (x86_64 y x86) del smoke test; **no hay Windows nativo,
  MSVC ni mingw gcc**, y el smoke no cubre sockets ni `q_fs_list_dir` (stub
  preexistente). No debe afirmarse soporte Windows probado.
- **Contratos públicos:** no se cambió ningún contrato existente sin necesidad.
  APIs nuevas: `fs.write_atomic` (HIR `FsWriteAtomic`, runtime
  `q_write_file_atomic`) y `fs.is_symlink` (POSIX `lstat`, Windows reparse
  point; el camino Windows no se probó nativo). `q_tcp_connect_timeout`
  cambia a `poll()` en POSIX; en Windows conserva `select()` sin probar
  nativo. Los getters JSON retienen con refcount atómico. `json.is_valid`
  sigue siendo **sintáctico** (documentado en `runtime/quill_rt.h`;
  `json.is_valid("1e999") == true`); las apps usan `try_parse` para validar
  semánticamente antes de parsear.
- **Rendimiento:** los refcounts atómicos cuestan ~2× en el SSG y ~6–8 % en
  apps JSON/CLI (medido). Es un intercambio deliberado por corrección.
- **SSG:** `jobs=1` por defecto; `--jobs 4/8` recomendado en builds grandes
  (RSS ~1,5×). El lock de build serializa instancias del mismo proyecto
  (espera máxima 120 s; E100 si el lock viejo). El SSG **rechaza symlinks** en
  `content/`, `templates/` y `static/` (E200/E210) y deriva el work root de
  `cfg.root`, por lo que funciona desde un cwd ajeno de solo lectura. Aún
  escribe páginas y caché de forma directa (no usa `fs.write_atomic`), la
  caché no tiene alcance por `--out` y la invalidación por plantilla es global.
- **HTTP:** deadline total de 2 s y 408; parsing estricto alineado entre
  Quill/C/Rust, `Transfer-Encoding`/`Content-Length` validados, drenaje de la
  conexión tras la respuesta y 413 sin reset; cabeceras `obs-text` aceptadas en
  las tres implementaciones. No hay parada ordenada del proceso servidor
  (drenaje por conexión sí) y `net.send` con `sendstall` no tiene cota
  estricta de tiempo de envío.
- **Lenguaje:** `thread.spawn` sin captura ni closures anidadas, sin canales;
  `net` bloqueante; sin `Weak[T]` ni colector de ciclos; ciclos `Json`
  detectados solo en debug; sin verificación estática de contratos; sin LSP/REPL
  ni build nativo Windows en esta rama. Las macros carecen de higiene y pueden
  evaluar sus argumentos más de una vez (limitación conocida, no corregida).

---

## 8. Riesgos pendientes

Riesgos conocidos que no se corrigieron en esta misión (por alcance,
complejidad o falta de reproducción en las pruebas aplicadas):

1. **`q_thread_spawn`:** resuelto en la misión de endurecimiento (commit
   `ff01ebd`: publicación del slot tras crear el hilo, self-join no-op) y
   cubierto por `check_concurrency.sh`. El join concurrente sobre un mismo
   handle se corrigió después en `7a841f3` (un solo joiner del SO, el resto
   espera en condvar).
2. **`q_tcp_listen_shared(0)` (obsoleto):** el puerto 0 ya no se cachea; cada
   llamada crea un listener efímero nuevo. En Windows no hay caché ni
   `dup`: cada llamada crea un socket nuevo con `SO_REUSEADDR` y no se ha
   validado nativo (solo cross-compile).
3. **`dup()` en `q_tcp_listen_shared` (parcial):** el resultado de
   `q_sock_dup` no se comprueba en todos los caminos; si falla, la función
   devuelve -1 sin fuga del listener cacheado (en el camino no cacheado cierra
   el original antes de devolver). Revisar antes de uso intensivo.
4. **HTTP server:** el drenaje por conexión y el 413 sin reset se añadieron en
   `e21eda0`/`ad72068`, pero **no hay parada ordenada del proceso servidor**
   (un cierre del proceso puede cortar respuestas en curso) ni half-close
   ordenado configurable.
5. **`net.send` con `sendstall`:** no hay cota estricta de tiempo de envío.
6. **RNG:** hilos creados fuera de `q_thread_spawn` (pthreads crudos) repiten
   la secuencia por defecto; `fork()` duplica el estado TLS; el generador no
   es criptográfico y el rango es semiabierto con sesgo de módulo.
7. **TLS:** fallos de `pthread_key_create`/`pthread_setspecific` se ignoran;
   `q_pool_tls_cleanup` no reinicia `registered`.
8. **JSON:** mutar el mismo grafo entre hilos no está soportado; ciclos
   indirectos solo detectados sin `NDEBUG` (en release fugan y pueden
   desbordar la pila al serializar).
9. **CLI / processor:** sin lock read-modify-write; la CLI puede perder
   actualizaciones con `add` concurrente aunque el fichero quede íntegro.
10. **SSG:** caché y salidas no atómicas; sin borrado de huérfanos sin caché;
    página fallida conserva su salida previa; invalidación global de plantillas.
11. **Coste de rendimiento:** ~2× en el SSG por refcounts atómicos; sin
    optimización implementada.
12. **Validación:** la validación se ejecutó en dos pasadas completas (ver
    `INDEPENDENT_AUDIT_REPORT.md`); no hay prueba en Windows nativo ni con
    fallos de disco/señales, y `q_net_send` >2 GiB no se ejecutó (solo
    inspección del clamp a `INT_MAX`).
13. **Validadores JSON en `POST /echo`:** las tres implementaciones divergen en
    entradas límite: `lone_surrogate` y `raw_ff` (bytes `0xff`) dan Quill 200 /
    C 200 / Rust 400; `deep_500` da Quill 400 / C 200 / Rust 400; `max_float`
    y `ok` dan 200 en las tres. Quill conserva `json.is_valid` sintáctico en
    `/echo`; unificar exige decidir el contrato HTTP de validación JSON.
14. **Macros:** sin higiene ni evaluación única (`shadow!(1)` devuelve 1,
    `dup!(bump(0))` ejecuta el argumento dos veces); corregirlo requiere una
    decisión de diseño semántico y no se cambió a ciegas.
15. **SSG/CLI concurrente y fallos de E/S:** la CLI no tiene lock
    read-modify-write (dos `add` concurrentes pueden perder una actualización
    aunque el fichero quede íntegro); las salidas/caché del SSG no usan
    `fs.write_atomic`; RNG no criptográfico y TLS con fallos ignorados siguen
    como riesgos heredados.

---

## 9. Evaluación honesta de madurez

**Veredicto: apta para aplicaciones reales con límites documentados;
experimental en concurrencia y NO lista para declarar Stable general.**

Lo que **sí** sostiene la evidencia (medido):
- **1027** checks de apps (Quill 343, C 342, Rust 342), **207** checks del SSG,
  34 tests Quill y 22 checks de concurrencia pasan; sanitizers
  (ASan/UBSan/LSan) y TSan en verde (20 ejecutados, 2 omitidos justificados);
  fuzzing y mutación pasan dentro de `scripts/validate.sh`, ejecutado en **dos
  pasadas** (resultados en `INDEPENDENT_AUDIT_REPORT.md`).
- La auditoría independiente corrigió 12 defectos confirmados adicionales
  (A-01..A-13: permisos en escritura atómica, join concurrente, hooks
  desparejados, floats, SSG symlinks/cwd, HTTP, apps, genéricos y nombres
  generados y la regresión HTTP A-13) con reproducción antes/después y
  regresión.
- Las apps reales (procesador JSON, CLI, servidor HTTP y SSG) son correctas en
  los escenarios de carga y escritura concurrente probados; el SSG es
  determinista byte a byte y ya paraleliza con speedup 2,4–3,1× y RSS ~1,5×.
- El servidor HTTP aguanta slowloris con 408 y mantiene 0 errores en los
  perfiles de carga; su rendimiento es competitivo con C y Rust.
- La corrección de carreras/UAF en JSON compartido, handles de hilo, RNG,
  pools globales y escritura directa está verificada con pruebas reproducibles.

Lo que **no** permite llamarla Stable:
- Hay riesgos pendientes sin cerrar (§8): comportamiento de `dup()`,
  `tcp_listen_shared(0)`, drenaje/parada del HTTP, RNG de pthreads crudos,
  ciclos JSON en release, TLS, ausencia de lock read-modify-write,
  divergencia de validadores JSON en `/echo` y macros sin higiene/doble
  evaluación.
- Windows solo está validado por compilación cruzada + Wine; no hay prueba
  nativa ni de red en Windows.
- La concurrencia del lenguaje está limitada (sin captura en `thread.spawn`,
  sin canales) y la mutación concurrente de JSON no está soportada.
- Los refcounts atómicos imponen una regresión de ~2× en el SSG; es un coste
  de corrección aceptado, pero afecta la viabilidad de cargas intensivas en
  strings.
- La validación se ejecutó en dos pasadas en un único host Linux x86_64;
  faltan pruebas de propiedades formales, fallos de disco y señales,
  plataformas nativas y repeticiones de benchmarks en más hosts.

**Qué faltaría para una recomendación sin reservas:** cerrar los riesgos
§8 (empezando por HTTP y `tcp_listen_shared`), validar en Windows nativo,
recuperar parte del coste de los refcounts atómicos, añadir captura/canales a
hilos y ampliar el estrés con fallos inyectados y repeticiones de benchmark.
Hasta entonces, Quill es utilizable para las apps del repo y proyectos
similares si se aceptan las limitaciones documentadas, pero no debe
presentarse como listo para Stable.

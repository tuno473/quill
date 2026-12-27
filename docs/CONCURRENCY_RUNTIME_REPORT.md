# Concurrencia real y escalabilidad del runtime

Informe de la misión `exp/concurrency-runtime` (rama experimental sobre
`<repo>`). Objetivo: eliminar la contención global del
runtime de Quill para que hilos reales escalen en strings, mapas, JSON y
asignaciones, sin sacrificar seguridad de memoria, determinismo ni el
rendimiento de un hilo.

---

## 1. Diagnóstico

Auditoría de `runtime/quill_rt.c` antes del cambio:

- **Mutex global de pools.** `QStr`, `QMap` y `QJson` tenían free lists
  globales del proceso (`q_str_pool`, `q_map_pool`, `q_json_pool`).
  Mientras el programa no creaba hilos se accedía sin sincronizar; al lanzar el
  primer hilo, `q_thread_spawn` activaba `q_mt_mode` y toda operación de
  allocate/release adquiría `q_pool_lock` (pthread mutex o SRW lock). Un SSG o
  cualquier carga con hilos quedaba serializado y el tiempo de sistema se
  disparaba por la contención del futex.
- **Estado global compartido.** `q_rng_state` (PRNG), el contador `gen` de
  `q_json_reaches` y `started` en `q_net_init` (Windows) eran variables
  globales sin sincronización: carreras de datos reales en cuanto había hilos,
  incluso sin tocar los pools.
- **Sin liberación de cachés por hilo.** Con pools por hilo hace falta un
  destructor de hilo real; de lo contrario los bloques retenidos se filtran al
  terminar cada hilo.

El benchmark concurrente (`bench/concurrency/bench_rt.rs`, en Rust) confirmó
el diagnóstico: con 8 hilos, strings pasaba de ~16 ms a 4,5 s, y el tiempo de
sistema medido era ~24 s por el mutex.

## 2. Cambios en `runtime/quill_rt.c`

- **Pools por hilo (TLS).** `QPoolTLS` contiene `str_pool[Q_STR_POOL_CLASSES]`
  y sus contadores, `map_pool`/`map_pool_len` y `json_pool`/`json_pool_len`.
  Es una variable `_Thread_local` (POSIX) / `__declspec(thread)` (Windows), y
  sustituye por completo al mutex global, a `q_mt_mode` y a las free lists
  globales, que se eliminan.
- **Registro perezoso y limpieza al salir del hilo.** El primer `push` (en
  `q_pool_get`) registra el bloque TLS en un destructor de hilo: en POSIX
  `pthread_key_create` + `pthread_setspecific` (una sola vez vía
  `pthread_once`); en Windows FLS + `InitOnceExecuteOnce`. El destructor
  `q_pool_tls_cleanup` recorre las tres listas y devuelve todos los bloques a
  `free`. El registro vive en una función `noinline` marcada como improbable;
  las rutas calientes de allocate usan directamente `&q_pool_tls` (un hilo solo
  encuentra un bloque si antes hizo push, lo que ya lo registró) y las de
  release/push usan `q_pool_get()`.
- **Caps sin cambios**: `Q_STR_POOL_MAX 512` por clase (8 clases),
  `Q_MAP_POOL_MAX 256`, `Q_JSON_POOL_MAX 4096`, ahora por hilo. Memoria TLS
  peor caso por hilo ≈ 0,86 MB (strings) + 128 KB (JSON) + ~25–50 KB (mapas);
  medido ~2,8 MB RSS total con 8 hilos en el benchmark.
- **RNG y generación JSON por hilo.** `q_rng_state` y `gen` pasan a
  `Q_THREAD_LOCAL` con semilla fija. En esta rama los checksums del benchmark
  son iguales entre hilos porque las cargas son deterministas y no usan RNG;
  no se usó el RNG para compararlos. La auditoría posterior (ver
  `docs/CONCURRENCY_AUDIT_REPORT.md`) corrigió dos defectos de este diseño:
  todos los hilos repetían la misma secuencia (ahora cada hilo creado con
  `q_thread_spawn` deriva una semilla determinista de su padre) y `visit` en
  `QJson` era compartido (ahora `q_json_reaches` usa un conjunto local).
- **Inicialización de red en Windows.** `q_net_init` usa
  `InitOnceExecuteOnce` en lugar de un flag `started` sin proteger.

Sin cambios en la API pública (`runtime/quill_rt.h`) ni en el compilador; el
runtime embebido se actualiza al recompilar `quill`.

## 3. Benchmarks del runtime

Metodología: `bench/concurrency/run.sh` compila `bench_rt.rs` contra el
objeto C del runtime (antes desde `git show HEAD:runtime/quill_rt.c`, después
el actual) y toma la mediana de 3 ejecuciones de cargas idénticas por hilo.
Cada trabajador debe producir el mismo checksum; la columna `workers_equal`
comprueba que los 8 hilos coinciden y el script falla si una repetición difiere.
Los checksums son idénticos antes/después y entre 1/2/4/8 hilos en todos los
modos, porque las cargas son deterministas (no interviene el RNG).

Tiempo de pared (ms, mediana) y `sys` (ms). **La columna «Mejora» es
Antes/Después con el mismo número de hilos** (régimen anterior con mutex global
frente a pools TLS), no un speedup frente a 1 hilo; los speedups frente a 1
hilo se indican debajo:

| Modo | Hilos | Antes wall | Después wall | Antes sys | Después sys | Mejora |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| str | 1 | 16,06 | 17,12 | 0 | 0 | ~1,0× (sin regresión significativa) |
| str | 2 | 809,68 | 17,63 | 733,38 | 0,47 | 45,9× |
| str | 4 | 1775,13 | 18,32 | 3390,32 | 0,39 | 96,9× |
| str | 8 | 4536,39 | 28,18 | 24423,24 | 0,45 | 161,0× |
| map | 1 | 33,84 | 32,25 | 0 | 0 | 1,05× |
| map | 2 | 483,46 | 33,18 | 361,02 | 0 | 14,6× |
| map | 4 | 1197,91 | 39,49 | 2299,13 | 0,26 | 30,3× |
| map | 8 | 2834,46 | 69,62 | 14862,45 | 0 | 40,7× |
| json | 1 | 32,69 | 31,14 | 0 | 0 | 1,05× |
| json | 2 | 375,30 | 31,68 | 271,41 | 0,35 | 11,8× |
| json | 4 | 977,29 | 32,71 | 1793,70 | 0 | 29,9× |
| json | 8 | 2535,01 | 69,49 | 13191,62 | 0 | 36,5× |
| alloc | 1 | 33,07 | 32,83 | 0 | 0 | 1,01× |
| alloc | 2 | 1263,12 | 33,69 | 1120,11 | 0 | 37,5× |
| alloc | 4 | 2997,62 | 35,27 | 5958,96 | 0 | 85,0× |
| alloc | 8 | 7363,22 | 53,18 | 39480,78 | 0,23 | 138,5× |
| mixed | 1 | 28,17 | 27,35 | 0 | 0 | 1,03× |
| mixed | 2 | 443,60 | 27,48 | 361,13 | 0,42 | 16,1× |
| mixed | 4 | 1085,01 | 29,59 | 2037,93 | 0 | 36,7× |
| mixed | 8 | 2916,02 | 55,96 | 15295,75 | 0 | 52,1× |

- **Un hilo:** las diferencias (~±5 %) están dentro del ruido; tras sacar el
  registro TLS de las rutas calientes no hay regresión sistemática.
- **Escalabilidad (throughput, iter/s, después):** str 11,7M → 22,7M (2) →
  43,7M (4) → 56,8M (8); map 1,55M → 3,01M → 5,06M → 5,75M; json 0,32M →
  0,63M → 1,22M → 1,15M; alloc 6,09M → 11,9M → 22,7M → 30,1M; mixed 0,73M →
  1,46M → 2,70M → 2,86M. El speedup a 8 hilos es 4,9× (str), 3,7× (map), 3,6×
  (json), 4,9× (alloc), 3,9× (mixed) sobre un núcleo.
- **Límite observado:** a partir de 4 hilos la ganancia se satura (no 8×):
  cargas con mucha asignación/liberación compiten por ancho de banda de memoria
  y el asignador del sistema; además cada hilo arranca y termina en el proceso
  de medida. Es esperable y no indica contención del runtime (sys ≈ 0).
- **Memoria:** RSS máximo ~2,7–2,9 MB en todas las configuraciones; el
  crecimiento con el número de hilos es acotado (prueba de estabilidad: 10
  ejecuciones de `str 8 hilos` con 8M iteraciones y 5 de `mixed 8 hilos` con
  1,6M iteraciones mantienen RSS 2756–2884 KB, ~+7 % desde 2692 KB, y el mismo
  checksum). No es «sin crecimiento», pero está acotado por los topes de los
  pools por hilo (~1,03 MB/hilo en el peor caso teórico).

## 4. Impacto en el SSG

Se recompiló el compilador con el runtime nuevo y se ejecutaron
`ssg/scripts/test.sh` (167 checks en esta misión; 172 tras los tests posteriores + fuzzer, OK) y `ssg/scripts/bench.sh`
completo (raw output excluded from this public copy; regenerate locally).

Build completo (`full`, una muestra por escenario). **Esta tabla compara el
mismo número de hilos antes y después del cambio de pools TLS**: «Antes» es el
runtime con mutex global y «Después» el runtime TLS de esta misión, todavía con
el protocolo `jobs.json` anterior a JSONL. **La columna «Mejora» es
Antes/Después con el mismo `jobs`**, no un speedup frente a 1 hilo:

| N docs | jobs | Antes (ms) | Después TLS (ms) | Mejora vs runtime antiguo | RSS antes → después TLS |
| ---: | ---: | ---: | ---: | ---: | --- |
| 100 | 1 | 30 | 29 | ~1,0× | 4,3 → 4,3 MB |
| 100 | 2 | 95 | 22 | 4,3× | 8,8 → 8,7 MB |
| 100 | 4 | 130 | 14 | 9,3× | 8,9 → 9,0 MB |
| 100 | 8 | 165 | 13 | 12,7× | 9,0 → 9,7 MB |
| 500 | 1 | 147 | 140 | 1,05× | 10,5 → 10,6 MB |
| 500 | 2 | 460 | 101 | 4,6× | 30,4 → 30,3 MB |
| 500 | 4 | 597 | 71 | 8,4× | 29,9 → 30,0 MB |
| 500 | 8 | 830 | 60 | 13,8× | 30,0 → 30,4 MB |
| 1000 | 1 | 280 | 272 | 1,03× | 18,6 → 18,4 MB |
| 1000 | 2 | 926 | 200 | 4,6× | 57,4 → 57,3 MB |
| 1000 | 4 | 1245 | 133 | 9,4× | 56,4 → 56,4 MB |
| 1000 | 8 | 1708 | 116 | 14,7× | 56,2 → 56,2 MB |
| 2000 | 1 | 658 | 551 | 1,19× | 34,0 → 34,1 MB |
| 2000 | 2 | 1996 | 395 | 5,1× | 111,2 → 111,8 MB |
| 2000 | 4 | 2721 | 272 | 10,0× | 109,7 → 109,2 MB |
| 2000 | 8 | 3216 | 239 | 13,5× | 108,8 → 108,6 MB |

- **Speedup frente a `jobs=1` (no frente al runtime antiguo):** con el runtime
  TLS, a N=1000 `jobs=2` es 1,36× (272/200), `jobs=4` 2,04× (272/133) y
  `jobs=8` 2,34× (272/116); a N=2000, 1,39× (551/395), 2,03× (551/272) y
  2,31× (551/239). El speedup ~2,3× con 8 hilos implica una fracción
  secuencial de ~32 % (Amdahl): el render se paraleliza, pero lectura,
  frontmatter, índices, assets y caché siguen en el hilo principal.
- **Un hilo no se degrada de forma fiable:** 272 vs 280 ms en N=1000 es
  consistente con el ruido (±5 %); el 551 vs 658 ms de N=2000 es una única
  muestra y no debe citarse como mejora fiable (el driver toma una muestra por
  escenario). El tiempo de sistema con hilos cae de miles de ms a decenas.
- **Determinismo intacto:** `determinism` = `identical` en 100/500/1000/2000
  (`diff -r` entre `dist-det1` y `dist-det4`), y el test de determinismo de
  `ssg/scripts/test.sh` pasa.
- **RSS (pre-JSONL):** en esta misión el coste de memoria con `jobs>1` seguía
  en ~3× (57,3 MB con 2–8 workers frente a 18,4 MB con 1 a N=1000; 108–112 MB
  frente a 34,1 a N=2000). No venía del mutex sino de que cada worker parseaba
  y retenía el modelo completo de su partición (ver la auditoría siguiente).
- **Auditoría posterior (misma rama):** el protocolo `jobs.jsonl` (un job por
  línea) bajó el pico a N=1000 de 57,3 → 26,0 MB (j2), 56,4 → 26,2 MB (j4) y
  56,2 → 27,0 MB (j8): −55 % / −54 % / −52 % (−52 % global), sin regresión de
  tiempo y con salida idéntica.
  Con JSONL, a N=1000 el speedup frente a `jobs=1` es 1,47× (j2), 2,17× (j4)
  y 2,48× (j8); a N=2000, 1,52×, 2,29× y 2,48×. El RSS queda en ~1,5× el de 1
  hilo. Detalles en `docs/CONCURRENCY_AUDIT_REPORT.md` y
  `ssg/docs/BENCHMARKS.md`.
- **Decisión:** el valor por defecto de `jobs` sigue siendo 1; con el protocolo
  JSONL ya es recomendable `--jobs 4` u 8 en builds grandes (RSS ~1,5×, no
  ~3×). El SSG sí se modificó en la auditoría (JSONL).

## 5. Pruebas y seguridad

- `bench/concurrency/bench_rt.rs` + `run.sh`: benchmark reproducible,
  checksums por trabajador y comprobación de igualdad entre hilos.
- `tests/concurrency/thread_pools.c` + `scripts/check_concurrency.sh`:
  - **ASan + UBSan + LSan**: 8 hilos de estrés sobre strings (8 clases),
    concatenación, mapas enteros y de strings, JSON (parse/stringify con y sin
    pretty), `q_json_reaches` en construcción compartida, y `q_random_i64`;
    transferencia de ownership entre hilos (500 bundles construidos en un hilo
    y liberados en otro); limpieza TLS en salida normal, `pthread_exit`,
    hilos detached y `q_thread_spawn` (16 + 8 + 4 hilos con cachés llenas).
    LSan no reporta fugas: el destructor libera todo.
  - **ThreadSanitizer**: mismo harness; sin carreras ni use-after-free. El
    chequeo de `thread leak` de TSan se desactiva solo porque los hilos
    detached no se unen a propósito (las fugas de memoria reales las cubre
    LSan).
- `tests/memory/thread_pools.quill`: test Quill con 4 `thread.spawn` que
  ejecutan strings, mapas y JSON en paralelo; pasa bajo la suite de memoria
  (GCC y Clang, ASan+UBSan+LSan).
- `scripts/validate.sh` incluye ahora el paso `concurrency harness (pools,
  cross-thread transfer, TLS cleanup, TSan)`.
- La auditoría posterior amplió `tests/concurrency/thread_pools.c` con RNG por
  hilo, grafo JSON compartido, ciclo indirecto entre hilos y handles/doble
  join; añadió `tests/concurrency/win_smoke.c` y
  `scripts/check_windows_cross.sh` (compilación cruzada con `zig cc` para
  `x86_64-windows-gnu` y `x86-windows-gnu`, ejecución bajo Wine). No es una
  prueba en Windows nativo.

## 6. Limitaciones y próximos cuellos de botella

- **Escalado sublineal a 8 hilos** en el runtime por ancho de banda de memoria
  y asignador; no hay contención de locks. No se intentó un asignador propio
  ni arenas por CPU; sería el siguiente paso si se necesita más de ~5×.
- **Cachés por hilo no se comparten.** Un patrón productor/consumidor extremo
  puede dejar hasta el tope (≈1 MB/hilo) retenido hasta que el hilo termine; se
  libera en su salida. El tope acota el peor caso.
- **Windows:** no hay Windows nativo ni MSVC/mingw gcc en esta máquina. La
  auditoría corrigió tres errores de compilación (QUILL_NOIPA, dllexport en
  declaraciones internas y WINAPI en el callback FLS) y validó por compilación
  cruzada con `zig cc` + ejecución bajo Wine (x86_64 y x86, smoke test sin
  pthread). No debe afirmarse como probado en Windows nativo.
- **SSG:** el pipeline previo/posterior al render sigue siendo secuencial (~32 %
  del tiempo, límite de Amdahl), y el reparto por tamaño de cuerpo puede
  desequilibrar plantillas muy dispares. El protocolo JSONL resolvió el RSS
  ~3× (queda ~1,5×); quedan como mejoras futuras la ruta inline para pocas
  tareas y no retener `Task.job` en el padre.
- **Determinismo del RNG:** cada hilo creado con `q_thread_spawn` deriva ahora
  una semilla determinista de su padre; la secuencia del hilo principal no
  cambia. Los hilos creados fuera de `q_thread_spawn` (pthreads crudos)
  repiten la secuencia por defecto. El generador es determinista y no
  criptográfico; ver `docs/CONCURRENCY_AUDIT_REPORT.md`.

---

## 7. Actualización posterior (rama `exp/concurrency-runtime`, HEAD `b74182e`)

Esta sección resume el trabajo posterior a este informe, que revisa y extiende
algunas de sus afirmaciones. El estado de madurez completo está en
[`docs/ECOSYSTEM_MATURITY_REPORT.md`](ECOSYSTEM_MATURITY_REPORT.md).

- **`492a366` — listener fd:** `q_tcp_listen_shared` cierra el descriptor
  original tras `dup` (si el `dup` falla, no se filtra) y el test de
  concurrencia comprueba el contador de fds.
- **`eda209f` — refcounts atómicos y más:**
  `q_rc_load/store/inc/dec` atómicos para `QStr/QArr/QMap/QJson` (campos
  `int64_t` intactos). Corrige la carrera F1 de la auditoría: los accesores
  públicos `q_json_get/at/as_str` retienen con `q_json_retain` y ya son seguros
  en lectura concurrente. Mutar el mismo grafo desde varios hilos sigue sin
  soportarse. `q_tcp_connect_timeout` en POSIX usa `poll()` con reintento
  `EINTR` y deadline (evita el límite `FD_SETSIZE` de `select()`); Windows
  conserva `select()`. `q_clock_ms` en Windows usa `GetTickCount64()`.
  `q_write_file_atomic` (temporal en el mismo directorio + `fsync` +
  `rename`/`_commit`+`MoveFileExA`). Tests nuevos en
  `tests/concurrency/thread_pools.c`.
- **`ccf8dc3` — HTTP server:** deadline total de 2 s por petición con
  `time.clock_ms()`; responde `408` y cierra. Test Quill-only de slowloris por
  goteo en `apps/tests/run_tests.py`.
- **`a5d1e85` — `fs.write_atomic` público:** en HIR
  (`src/hir/{mod,check,verify}.rs`, `src/codegen/hir_gen.rs`), test en
  `tests/stdlib_test.quill`, y uso en `apps/json_processor/processor.quill` y
  `apps/notes_cli/cli.quill`.
- **`b74182e` — SSG builds concurrentes:** `ssg/src/builder.quill` toma el
  lock de directorio `.quill-ssg-work.lock` con `fs.mkdir`, espera hasta
  120 s, libera al final y da E100 si el lock es viejo. Test concurrente en
  `ssg/scripts/test.sh`.

**Validación actual:** `apps/tests/run_tests.py quill` 303 passed, 0 failed;
`quill test tests/stdlib_test.quill` 1 passed; `scripts/check_concurrency.sh`
OK con ASan+UBSan+LSan y TSan (12 checks); `ssg/scripts/test.sh` 172 passed,
0 failed; benchmark de apps con equivalencia de salida en todos los checks
(raw outputs excluded from this public copy); benchmark SSG regenerable con
`ssg/scripts/bench.sh` (raw output excluded).

**Regresión medida de los refcounts atómicos:** A/B del mismo `main.c` del SSG
(`-O3`, N=400): 97 ms con el runtime de `492a366` frente a 191 ms con el
actual (jobs=1; 42 vs 62 ms con jobs=8). En el procesador JSON de
`apps/bench` el coste es ~6–7 % y en la CLI ~8 %. Es el intercambio por
corrección; la optimización queda pendiente (préstamos sin retain en accesos de
solo lectura o rc no atómico para nodos privados).

**Escalado actual del SSG:** N=1000: 481/305/198/158 ms (j1/2/4/8, 2,4×/3,0×);
N=2000: 973/603/393/316 ms (1,6×/2,5×/3,1×); RSS N=1000 16,7 → 24,6–25,0 MB
(~1,5×); incremental sin cambios 81 ms (N=1000) y 167 ms (N=2000), ~5,8–5,9×
mejor que el full; determinismo `identical` en 100/500/1000/2000.

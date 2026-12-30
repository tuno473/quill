# Auditoría de concurrencia, memoria y determinismo

Informe de la misión de auditoría sobre `exp/concurrency-runtime`
(`/path/to/quill`), posterior a los commits `b5dc651`, `fcffd6b`
y `9b01049` del runtime TLS. Se auditaron RNG y determinismo, JSON
compartido, RSS del SSG con `jobs>1` y el soporte Windows. Solo se corrigieron
problemas reales y medibles; las mejoras sin beneficio comprobado se dejaron
documentadas.

> **Actualización (2026-12-26, HEAD `b74182e`):** los hallazgos de este informe
> son los de la misión de auditoría. Después, en la misma rama:
> - **F1 (rc no atómico) está resuelto** en `eda209f`: los refcounts de
>   `QStr/QArr/QMap/QJson` usan `q_rc_load/store/inc/dec` atómicos y los
>   accesores `q_json_get/at/as_str` retienen con `q_json_retain`, por lo que
>   la lectura concurrente de un grafo JSON compartido es segura. Mutar el
>   mismo grafo desde varios hilos no está soportado. Coste medido: ~2× en el
>   SSG (A/B N=400, 97 → 191 ms), ~6–7 % en el procesador JSON y ~8 % en la CLI.
> - `492a366` cerró el fd del listener tras `dup`; `ccf8dc3`
>   añadió deadline HTTP con 408; `a5d1e85` expuso `fs.write_atomic`;
>   `b74182e` serializa builds concurrentes del SSG con lock.
> - Los recuentos actuales son **172 checks** en `ssg/scripts/test.sh`,
>   **12 checks** en `scripts/check_concurrency.sh` y **303** tests de apps
>   `quill`. `zig cc` usado en la validación posterior es **0.17.1** (la
>   auditoría original usó 0.15.x). La fase 14 corrigió los ciclos en release
>   (F3); el resto de limitaciones (RNG de pthreads crudos, Windows solo
>   cross+Wine, TLS, ciclos por tipos/hooks de usuario) sigue como se describe
>   abajo. Ver `docs/ECOSYSTEM_MATURITY_REPORT.md`.

---

## 1. Problemas encontrados y gravedad

| ID | Gravedad | Área | Hallazgo | Estado |
| --- | --- | --- | --- | --- |
| F1 | **Alta** | JSON | `rc` de `QStr`/`QArr`/`QMap`/`QJson` no es atómico: un grafo compartido con `retain`/`release` concurrentes pierde incrementos y puede liberar antes de tiempo (UAF). TSan: 15 carreras con 4 hilos usando `q_json_obj_set(o,k,q_json_retain(S))`. | **Resuelto en `eda209f`** (actualización posterior): refcounts atómicos `q_rc_load/store/inc/dec`; los accesores `q_json_get/at/as_str` son seguros en lectura compartida y mutar el mismo grafo entre hilos sigue sin soportarse. Coste: ~2× en el SSG, ~6–8 % en apps JSON/CLI. Texto original: «No se hizo atómico...» (histórico). |
| F2 | **Alta** | JSON | `q_json_reaches` escribía la marca `visit` en nodos compartidos: carrera con hilos concurrentes y falso negativo determinista por `visit` obsoleto al transferir un grafo a un hilo nuevo (repro `stale_visit.c`: `cycle_created=1`, exit 0). | **Corregido.** Eliminado `visit` de `QJson`; `q_json_reaches` usa un hash set local a la llamada (32 slots en pila, heap si crece, liberado antes de retornar). Sin escrituras en nodos compartidos. |
| F3 | Media | JSON | Con `-DNDEBUG` (incluido `--release`) desaparecía toda detección de ciclos indirectos; un ciclo creado en release fuga memoria y desborda la pila al serializar. | **Corregido en fase 14.** `q_json_reaches` se ejecuta siempre, también con `-DNDEBUG` (`a.set("b", b); b.set("a", a)` → panic en release, RT-02). Los ciclos indirectos entre `QArr`/`QMap` built-in tienen guard opt-in (`q_cycle_check_set(true)`) sin coste con el guard apagado. Los ciclos a través de structs/hooks de usuario siguen documentados como limitación. |
| F4 | Media | RNG | Todos los hilos nuevos arrancaban con la misma semilla fija y repetían la misma secuencia. | **Corregido.** En `q_thread_spawn` se deriva una semilla determinista hija (SplitMix64 de la base TLS del padre y contador TLS de hijos); los hijos tienen secuencias distintas entre sí y el flujo del hilo principal no cambia. |
| F5 | Baja | RNG | Sesgo de módulo, rango semiabierto `[lo, hi)`, `hi <= lo` devuelve `lo`, estado duplicado tras `fork()`, sin contrato de seguridad. | **Documentado** en `quill_rt.h`. No se cambió la distribución ni el rango para conservar la secuencia del hilo principal y evitar sesgo con rechazo en rutas calientes sin datos de uso. |
| F6 | **Alta** | Hilos | `q_thread_join` no validaba handles ni consumía el handle: doble join producía UAF/doble `free` (ASan); un handle positivo arbitrario se desreferenciaba como puntero. | **Corregido.** Registro de slots con generación y handle opaco `((slot+1)<<32)|gen` (>0); `join` consume el handle bajo lock; handles inválidos, obsoletos o ya unidos son no-op. |
| W1 | Alta | Windows | La compilación con `zig cc` fallaba: `QUILL_NOIPA` no definido en `_WIN32`; `extern` local de `q_map_retain_void`/`q_map_release_void` sin `dllexport` chocaba con la definición exportada; callback FLS sin `WINAPI` en 32 bits. | **Corregido** y validado por compilación cruzada x86_64 y x86 + ejecución bajo Wine (no Windows nativo). |
| S1 | **Alta** (RSS) | SSG | El RSS con `jobs>1` era ~3× el de 1 hilo: `builder` serializa un array `jobs.json` con todos los jobs de la partición y cada worker parseaba y retenía el array completo durante todo el render. Desglose a N=1000: ~79 % modelos parseados, ~14–16 % protocolo/buffers, ~4–8 % resultados/caché; pools TLS <5 %. | **Corregido** con `jobs.jsonl` (un job por línea): el worker parsea, renderiza y libera uno a uno. Pico N=1000 −52 %, tiempo igual/mejor, salida idéntica. |
| D1 | Media (documentación) | Informes | `CONCURRENCY_RUNTIME_REPORT.md` y `ssg/docs/BENCHMARKS.md` presentaban la mejora frente al runtime antiguo (9,4×/14,7×) como speedup frente a `jobs=1`; atribuían los checksums al RNG (el benchmark no usa RNG); daban N=2000 j1 658→551 ms como mejora fiable con una sola muestra; afirmaban RSS «sin crecimiento» (era +7 %, acotado) y mezclaban cifras históricas. | **Corregido** en ambos documentos y en `EVALUATION.md`, `LIMITATIONS.md` y `ARCHITECTURE.md`. |

Problemas menores de TLS (no corregidos por bajo impacto): `pthread_key_create`/
`pthread_setspecific` ignoran el fallo y marcan `registered` igualmente (riesgo
si la clave 0 es de otra librería); `q_pool_tls_cleanup` no reinicia
`registered`; un handle nunca unido deja viva la estructura del hilo (no hay
API de detach).

---

## 2. Cambios y justificación

### Runtime (`runtime/quill_rt.c`, `runtime/quill_rt.h`)

- **`QJsonSeen` local en `q_json_reaches`.** Se elimina el campo `visit` de
  `QJson`. La detección de ciclos indirectos (activa también con `-DNDEBUG`)
  usa un conjunto de punteros por llamada, con 32 slots inline en pila y
  crecimiento open-addressing si hace falta, liberado antes de retornar. Motivo:
  elimina a la vez la carrera, la colisión de generaciones y el estado obsoleto
  entre hilos sin tocar nodos compartidos. El guard opt-in
  `q_cycle_check_set(true)` extiende la detección a ciclos indirectos entre
  `QArr`/`QMap` built-in; apagado por defecto solo añade una rama predecible
  en cada inserción.
- **Semillas RNG por hilo.** `Q_RNG_SEED_INIT` se mantiene para el hilo
  principal; `q_rng_base` y `q_rng_child_seq` son TLS. `q_rng_next_child_seed()`
  mezcla la base del padre con el ordinal de hijo mediante SplitMix64 (sin
  locks); el trampolín llama a `q_rng_enter_thread(seed)` antes de `c->fn()`.
  Los hijos no repiten secuencia, el flujo del hilo principal no se altera y
  no hay estado global compartido. Limitación: hilos creados fuera de
  `q_thread_spawn` (pthreads crudos) usan la semilla por defecto.
- **Handles de hilo opacos y consumibles.** `q_thread_spawn` reserva un slot en
  un registro dinámico protegido por mutex/SRWLOCK (solo en `spawn`/`join`),
  guarda el `QThreadCtx` y devuelve `((slot+1)<<32)|gen`. `q_thread_join`
  valida índice y generación, extrae el contexto y lo marca libre (incrementa
  la generación) antes de `pthread_join`/`WaitForSingleObject`; un segundo join
  o un handle inventado es no-op. Si la creación del hilo falla, el slot se
  libera y se devuelve `-1`.
- **Contrato RNG y join documentado** en `quill_rt.h`: rango `[lo, hi)`,
  `hi <= lo` devuelve `lo`, no criptográfico, secuencias por hilo, join de un
  solo uso.
- **Arreglos Windows:** `#define QUILL_NOIPA` vacío en `_WIN32`; prototipos
  file-scope `QUILL_EXPORT` de `q_map_retain_void`/`q_map_release_void`
  (eliminados los `extern` locales); `q_pool_fls_destroy` declarado `WINAPI`.

### Pruebas y script

- `tests/concurrency/thread_pools.c` ampliado con: secuencia fija del hilo
  principal (primeros valores 440590, 618985, 407621, 748131, 116094, 843945),
  rangos, semilla reproducible del primer hijo y 4 hijos con secuencias
  distintas; grafo JSON compartido recorrido por 4 workers sin `retain`/`release`
  sobre nodos compartidos; regresión de ciclo indirecto entre hilos con
  `fork()` (debe abortar con SIGABRT; se omite bajo TSan); doble join, handles
  inválidos y handle obsoleto que no debe bloquear al reutilizar el slot.
- `tests/concurrency/win_smoke.c` y `scripts/check_windows_cross.sh`:
  compilación cruzada `x86_64-windows-gnu` y `x86-windows-gnu` con `zig cc`
  (`-lws2_32`) y ejecución bajo Wine si está disponible. El smoke test cubre
  `q_thread_spawn`/`join`, doble join, handles inválidos, RNG distinto entre
  hilos, JSON compartido y reutilización de slots.

### SSG (`ssg/src/builder.quill`, `ssg/src/worker.quill`)

- `builder` escribe `jobs.jsonl` con `task.job.stringify()` por línea.
- `worker` divide por líneas, hace `json.try_parse` + `render_job` y libera
  cada job por iteración en lugar de retener el array completo.
- Motivo: ataque directo a la causa dominante del pico de RSS (~79 % del
  exceso) con cambio local y bajo riesgo. No se tocaron los pools TLS ni se
  introdujo asignador/arenas.

---

## 3. Resultados antes/después

### Runtime y determinismo

| Prueba | Antes | Después |
| --- | --- | --- |
| TSan con grafo JSON compartido (4 hilos, `retain`/`release` sobre nodos compartidos) | 15 carreras en `q_json_retain`/`q_json_release`/`q_json_reaches` | En la auditoría, el recorrido de solo lectura no reportaba carreras en `q_json_reaches`; tras `eda209f` (rc atómicos) el test `test_json_shared_accessors` pasa también bajo TSan |
| `stale_visit.c` (grafo W→R→J; un hilo nuevo intenta J.back=W) | `cycle_created=1 back_is_W=1`, exit 0 | El proceso aborta con `cycle: json object would contain itself indirectly` |
| `double_join.c` bajo ASan | Heap-use-after-free en `q_thread_join` | Sin error; segundo join no-op; `join(1)`, `join(INT64_MAX)`, `join(-5)` no-op |
| RNG en 4 hilos nuevos | Misma secuencia en todos | Secuencias distintas; primer hijo reproducible (`204304` en `[0,1000000)`); hilo principal intacto |
| `scripts/check_concurrency.sh` | (versión anterior) | ASan+UBSan+LSan OK; TSan OK sin carreras |
| `scripts/check_windows_cross.sh` | No compilaba para Windows | Compila y ejecuta bajo Wine x86_64 y x86 con `failures=0` |

### SSG: benchmark integrado con JSONL

Build completo, una muestra por escenario (misma máquina Linux x86_64, 12 CPUs;
datos en `ssg/docs/bench-results.tsv`):

| N | jobs | Pre-JSONL wall / RSS | Post-JSONL wall / RSS | Δ RSS | Speedup vs `jobs=1` post |
| ---: | ---: | --- | --- | ---: | ---: |
| 100 | 1 | 29 ms / 4,2 MB | 29 ms / 4,2 MB | — | 1,00× |
| 100 | 2 | 22 ms / 8,7 MB | 20 ms / 5,4 MB | −38 % | 1,45× |
| 100 | 4 | 14 ms / 9,0 MB | 14 ms / 5,8 MB | −36 % | 2,07× |
| 100 | 8 | 13 ms / 9,7 MB | 12 ms / 6,5 MB | −33 % | 2,42× |
| 500 | 1 | 140 ms / 10,6 MB | 142 ms / 10,4 MB | — | 1,00× |
| 500 | 2 | 101 ms / 30,3 MB | 95 ms / 14,4 MB | −52 % | 1,49× |
| 500 | 4 | 71 ms / 30,0 MB | 66 ms / 14,2 MB | −53 % | 2,15× |
| 500 | 8 | 60 ms / 30,4 MB | 57 ms / 14,7 MB | −52 % | 2,49× |
| 1000 | 1 | 272 ms / 18,4 MB | 273 ms / 17,9 MB | — | 1,00× |
| 1000 | 2 | 200 ms / 57,3 MB | 186 ms / 26,0 MB | −55 % | 1,47× |
| 1000 | 4 | 133 ms / 56,4 MB | 126 ms / 26,2 MB | −54 % | 2,17× |
| 1000 | 8 | 116 ms / 56,2 MB | 110 ms / 27,0 MB | −52 % | 2,48× |
| 2000 | 1 | 551 ms / 34,1 MB | 570 ms / 33,3 MB | — | 1,00× |
| 2000 | 2 | 395 ms / 111,8 MB | 374 ms / 49,1 MB | −56 % | 1,52× |
| 2000 | 4 | 272 ms / 109,2 MB | 249 ms / 49,2 MB | −55 % | 2,29× |
| 2000 | 8 | 239 ms / 108,6 MB | 230 ms / 50,6 MB | −53 % | 2,48× |

- El speedup frente a `jobs=1` (~1,5× con 2 y ~2,3–2,5× con 4–8) se mantiene
  y en las mediciones integradas es igual o ligeramente mejor. Un speedup ~2,5×
  con 8 hilos corresponde a una fracción secuencial de ~31–32 % (Amdahl).
- La mejora frente al **runtime antiguo con el mismo número de hilos** es otra
  métrica: a N=1000, con 4 hilos 1245 → 126 ms (~9,9×) y con 8 hilos 1708 →
  110 ms (~15,5×). No debe presentarse como speedup frente a 1 hilo.
- Determinismo: `identical` en 100/500/1000/2000 (`diff -r dist-det1 dist-det4`)
  y test del SSG OK.
- Incremental con JSONL: `inc-unchanged` N=1000 52 ms j1 / 48 ms j4; N=2000
  105 ms j1 / 98 ms j4. La ruta inline para pocas tareas y dejar de retener
  `Task.job` en el padre quedan como mejoras futuras no implementadas (no hay
  beneficio medido aún en el caso completo; la ruta inline ayudaría sobre todo
  a incrementales, que no eran el objetivo de esta misión).

---

## 4. Pruebas y resultados exactos

Entorno: Linux `7.3.5-2-cachyos` x86_64, 12 CPUs; `gcc` del sistema;
`zig cc` (0.15.x en esta auditoría; 0.17.1 en la validación posterior) y `wine` para Windows; `rustc 1.99.1` para el medidor.

1. `bash scripts/check_concurrency.sh`:
   - ASan+UBSan+LSan: las 7 secciones nuevas/antiguas OK, `concurrency
     harness: OK`.
   - TSan: `concurrency harness: OK` sin `WARNING: ThreadSanitizer: data race`.
2. `bash scripts/check_windows_cross.sh`:
   - `ok windows cross-compile (x86_64-windows-gnu)`
   - `ok windows smoke under Wine (x86_64-windows-gnu)`
   - `ok windows cross-compile (x86-windows-gnu)`
   - `ok windows smoke under Wine (x86-windows-gnu)`
   - `win_smoke: failures=0` en ambos.
3. `cd ssg && bash scripts/test.sh`: `RESULTS: 167 passed, 0 failed` (167 en esta auditoría; 172 tras los tests posteriores),
   `INTEGRATION OK` (incluye determinismo j4 vs j1).
4. `cd ssg && BENCH_OUT=ssg/docs/bench-results.tsv bash scripts/bench.sh`:
   rc 0; `[determinism n=100..2000] identical`.
5. `scripts/validate.sh`: **`VALIDATION OK`**, rc 0, 17 pasos `PASS`, ningún
   `FAIL`/`SKIP`/`TIMEOUT` (log `/tmp/quill/audit/validate.log`);
   incluye tests, memoria, concurrencia, fuzzing, mutación y benchmarks.

---

## 5. Limitaciones y cosas no verificadas

- **`rc` no atómico (F1): resuelto en `eda209f`** (actualización posterior).
  Los refcounts son atómicos y la lectura compartida de JSON es segura; mutar
  el mismo grafo desde varios hilos sigue sin soportarse. El texto siguiente
  conserva el estado de la auditoría: no había `retain`/`release` concurrente
  seguro sobre un grafo compartido, y solo se garantizaba lectura sin mutación
  (`stringify`, `has`, `len`, `kind`) o nodos privados por hilo.
- **Ciclos en release (F3):** corregido para `Json` (el chequeo corre también con
  `-DNDEBUG`) y disponible opt-in para `QArr`/`QMap` built-in con
  `q_cycle_check_set(true)`. Queda como limitación documentada: los ciclos
  indirectos que pasan por structs/enums o hooks de usuario no se detectan y
  filtran memoria; no existe `Weak[T]`. Con el guard opt-in activo, cada
  inserción en un contenedor built-in paga O(subgrafo) además de la rama.
- **Windows:** la validación es compilación cruzada con `zig cc` y ejecución
  bajo Wine. No hay prueba en Windows nativo ni con MSVC/mingw gcc; el smoke
  test no cubre red (sockets) ni `q_fs_list_dir` (stub preexistente en
  Windows). No se afirma probado en Windows real.
- **RNG:** hilos creados fuera de `q_thread_spawn` (pthreads crudos o hijos de
  estos) repiten la secuencia por defecto; `fork()` duplica el estado TLS;
  `% span` tiene sesgo de módulo; el rango es semiabierto y no es criptográfico.
- **TLS:** fallos de `pthread_key_create`/`pthread_setspecific` ignorados;
  `q_pool_tls_cleanup` no reinicia `registered`; handles nunca unidos filtran
  la estructura del hilo.
- **SSG:** JSONL reduce el pico pero el texto completo y los resultados siguen
  en memoria; el padre aún materializa y retiene `Task.job` (~10 MB a N=1000);
  ~32 % del build es secuencial. El benchmark toma una muestra por escenario,
  sin mediana ni desviación; diferencias de pocos ms no son significativas.
- **No se implementó:** asignador propio/arenas por CPU (pools TLS no eran la
  causa del RSS y el runtime ya no tiene contención de locks); reducción de
  topes de pools; ruta inline del SSG; cambios al compilador.

---

## 6. Recomendaciones

1. **Corregir F3** (detección de ciclos independiente de `NDEBUG`) o hacer
   explícito el contrato de release en la documentación del lenguaje.
   *Hecho en fase 14: `Json` siempre activo; `QArr`/`QMap` con guard opt-in.*
2. Si se quiere compartir JSON con `retain`/`release`, usar contadores atómicos
   o una API de solo lectura sin contadores; mientras no exista, documentar el
   contrato en `QUILL_PROJECT_STATE`/docs de `json`.
   *Hecho: contadores atómicos y accesores de lectura compartida seguros; mutar
   el mismo grafo entre hilos sigue sin soportarse.*
3. Añadir CI en Windows nativo (o al menos `zig cc` + Wine) para evitar
   regresiones de compilación como W1.
4. En el SSG: probar la ruta inline cuando `tasks.len()` sea pequeño y dejar de
   retener `Task.job` en el padre (beneficio estimado ~10 MB a N=1000, no
   medido aún); repetir benchmarks con varias muestras y mediana.
5. Endurecer TLS (comprobar retorno de clave/registro, permitir re-registro tras
   cleanup) y añadir `detach` o documentar la fuga de handles no unidos.
6. Si la uniformidad del RNG importa, usar rechazo para eliminar el sesgo de
   módulo; si se necesita reproducibilidad global, exponer un generador
   explícito con semilla.

---

## 7. Commits

Misión previa (base de la auditoría):
- `b5dc651` runtime: pools TLS por hilo con limpieza al salir; elimina el mutex global
- `fcffd6b` bench: harness Rust de concurrencia del runtime con matriz 1-8 hilos
- `9b01049` docs: informe de concurrencia y actualizacion del SSG

Auditoría actual (sobre `exp/concurrency-runtime`):
- `ba7e96c` runtime: race-free JSON cycle check, per-thread RNG seeds, consumable thread handles; fix Windows build
- `429d639` tests: cover shared JSON traversal, stale cycle marks, RNG per thread, double join; add Windows cross smoke
- `1da6646` ssg: stream worker jobs as JSONL to cut parallel RSS by ~52%
- commit de documentación que añade este informe y corrige las métricas de los informes anteriores.

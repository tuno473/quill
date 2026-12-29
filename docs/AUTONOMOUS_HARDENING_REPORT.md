# Informe de auditoría autónoma y endurecimiento del ecosistema Quill

- Repositorio de trabajo: `/path/to/quill`
- Rama: `exp/concurrency-runtime`
- Base de la misión: `9b24e59` (copia intacta en `/path/to/quill-baseline`, `8ef6d49`)
- Fecha: 2026-12-26
- Alcance: runtime C embebido, compilador Rust (`src/`), SSG, apps, scripts de validación y documentación.
- Preferencia aplicada: toda herramienta nueva o modificada dentro del compilador/tooling es Rust; el runtime y las apps Quill siguen en C/Quill.

> Este informe separa deliberadamente **problemas confirmados y corregidos**, **riesgos parcialmente demostrados**, **hipótesis descartadas**, **limitaciones conocidas** y **áreas no verificadas**. Nada de lo aquí escrito debe leerse como una declaración de que Quill está listo para Stable.
>
> **Actualización (auditoría independiente posterior):** este documento describe la misión que llegó hasta `fa24e1e`. Una auditoría independiente posterior, con el HEAD funcional en `ad72068`, corrigió nuevos defectos y revalidó el árbol. Se conserva este informe como registro histórico; el estado vigente, la evidencia antes/después y los riesgos que siguen abiertos están en [`INDEPENDENT_AUDIT_REPORT.md`](INDEPENDENT_AUDIT_REPORT.md) y en el resumen de la sección 15.

---

## 1. Resumen ejecutivo

Se auditó el ecosistema completo (runtime, compilador, SSG, apps, scripts) con reproducciones y validación adversarial (ASan/UBSan/LSan/TSan, GCC/Clang, entradas malformadas, concurrencia repetida, fuzzing, mutación y benchmarks). Los hallazgos de mayor impacto corregidos en esta rama son:

1. **Runtime y memoria**: carreras de refcounts en JSON compartido, doble join/UAF de hilos, publicación temprana de slots, fuga y corrupción en sockets, UB en `q_str_split`, profundidad JSON sin cota consistente, escrituras no atómicas y paradas/errores de `accept` sin backoff.
2. **Compilador**: expansión de macros sin cota de trabajo (colgada/OOM con macros exponenciales), mangling de tipos no inyectivo (colisiones entre `arr_int` y `[int]`), inferencia AST demasiado gruesa que perdía capturas de closures y tipaba mal métodos de arrays/módulos, columnas de diagnóstico en bytes UTF-8 y un espacio perdido por el formateador.
3. **Build**: carrera de `quill build` concurrente sobre `.quill` y objetos de runtime cacheados por mtime.
4. **SSG**: traversal de plantillas/parciales, borrado de árboles siguiendo symlinks, recursión Markdown sin cota, `first_heading` dentro de fences, lock de build fuera de la raíz del proyecto y sin cubrir `clean`.
5. **Apps/HTTP**: overflow de `int64`, export no atómico de notas, `Transfer-Encoding` no soportado aceptado, bucle de `accept` en error.
6. **Validación honesta**: TSan omitido ya no cuenta como PASS (exit 77), benchmarks SSG no deterministas fallan, y se añadió el paso de cross-compile Windows a `validate.sh`.

Lo que **no** se corrigió se documenta como limitación o riesgo en las secciones 7, 10 y 11: higiene de macros, doble evaluación de argumentos de macro, genéricos/closures a través de módulos, Windows nativo/macOS sin validar, y riesgos residuales del servidor HTTP.

---

## 2. Arquitectura y componentes auditados

| Componente | Ruta | Tecnología | Qué se revisó |
| --- | --- | --- | --- |
| Runtime | `runtime/quill_rt.c`, `quill_rt.h` | C11 embebido con `include_str!` | refcounts atómicos, strings/arrays/mapas/JSON, hilos, TLS, sockets TCP, `fs`, escritura atómica |
| Compilador | `src/` (lexer, parser, transform, HIR, codegen) | Rust | macros, genéricos, traits, closures, inferencia AST, diagnósticos, formateador, toolchain de build |
| Toolchain | `src/main.rs` | Rust | caché de runtime, lock de build, escritura atómica de artefactos |
| SSG | `ssg/src/*.quill` | Quill | Markdown, plantillas, recorrido de ficheros, locks, determinismo |
| Apps | `apps/json_processor`, `notes_cli`, `http_server` | Quill/C/Rust | overflow, export atómico, parsing HTTP, deadlines |
| Validación | `scripts/`, `tests/`, `bench/` | Bash/Python/C | suites, sanitizers, concurrencia, fuzz, mutación, benchmarks |

---

## 3. Problemas encontrados (incluidos los no previstos)

### 3.1 Confirmados y corregidos

**Runtime**

- `q_str_split` calculaba el puntero de fin con un `sep->len` mayor que `s->len` (UB de lectura fuera de rango) — `ee14d35`.
- `q_net_accept` no reintentaba en `EINTR` y ante error de `accept` hacía bucle caliente — `ee14d35`, `1039989`.
- Refcounts no atómicos en `QStr/QArr/QMap/QJson` con lectura compartida entre hilos (UAF potencial) — `eda209f` (base previa de la rama).
- `q_json_reaches` con marcas obsoletas en grafos compartidos; `q_json_release` recursivo con profundidades grandes — `ba7e96c`, `f0583dd`, `79da68d`.
- Profundidad JSON distinta entre parser y `json.is_valid` (512 vs 400) — `f0583dd`; límite unificado a 400 y liberación iterativa.
- Doble `join` de hilo con UAF/doble free; handle inválido desreferenciado; slot publicado antes de crear el hilo — `ba7e96c`, `ff01ebd`.
- Puertos TCP fuera de rango aceptados y puerto 0 cacheado en `q_tcp_listen_shared` — `3e37f7c`.
- Semilla RNG repetida en hilos, mutex global de pools serializando multihilo — `ba7e96c`, `b5dc651` (base previa de la rama).
- TLS: fallos de `pthread_key_create/setspecific` ignorados y fugas de recursos — `79da68d`.
- `fs.write_atomic` no expuesto o poco usado para exportaciones — `0e7ece7`, `79da68d`.
- **Doble `free` al crecer la pila de liberación iterativa de JSON** (introducido por `79da68d`, detectado al ejecutar el benchmark SSG tras la primera pasada de validación): tras `realloc` con movimiento del bloque se llamaba además `free(stack)`. Se disparaba con JSON de más de 128 nodos pendientes (el cache JSON del SSG con 500 páginas); `q_json_release` abortaba con `double free or corruption` y el SSG dejaba el lock de build huérfano. Corregido en `f77ab3e` y cubierto por el nuevo test `test_wide_json_release` (1000 hijos en array y en objeto, ASan/UBSan/LSan y TSan).

**Compilador (hallazgos no previstos en el plan inicial)**

- **Expansión exponencial de macros sin cota de trabajo** (solo había límite de profundidad 64): `macro f(x) { f!(x) + f!(x) }` colgaba/OOM; `macro d(x) { x + x }` anidada 20 veces producía ~2^20 nodos. Corregido con presupuesto global de 100 000 nodos AST y diagnóstico E260 único — `500b116`.
- **`mangle_ty` no inyectivo**: un struct `arr_int` colisionaba con `[int]`, `Box[arr_int]` con `Box[[int]]`, y `impl Show for arr_int` con `impl Show for [int]`. Corregido con etiquetas y nombres con prefijo de longitud — `500b116`.
- **Inferencia AST errónea**: métodos de array `remove/pop/get/first/last` se tipaban como `Unit` (o caían al fallback), binarios con un operando desconocido se adivinaban `Int`, llamadas a módulos (`json.parse`, `math.*`, `time.*`, `fs.*`, `os.*`) devolvían `None`, y tipos genéricos concretos devueltos por funciones (`make() -> Box[int]`) no se canonicalizaban para el despacho de traits. Efectos: capturas de closures perdidas (E100/E135), `id(a.remove(0))` fallaba y `"hi".upper().show()` no resolvía. Corregido en `500b116`.
- **Columnas de diagnóstico en bytes UTF-8**: `let s = "áéí"; let x: int = "ñ";` reportaba columna 19 en vez de 18 (y casos mayores con más caracteres multibyte). Corregido contando escalares Unicode en `src/lexer.rs` — `1421590`.
- **Formateador**: `normalize_line` suprimía el espacio previo a un literal de cadena (`let s ="x"`). Corregido — `1421590`.
- **Build concurrente**: dos `quill build` del mismo proyecto competían por `.quill` (C generado, objeto de runtime, binario) y la caché del runtime dependía de mtime. Corregido con lock de fichero por raíz `.quill/build.lock` (`File::lock`), escritura atómica temporal+`rename` y objeto direccionado por hash FNV-1a del runtime — `6292047`.

**SSG**

- Recorrido de plantillas/parciales sin validar `..` (path traversal) y borrado de árboles siguiendo symlinks — `96d45d1`, `4fb1d8a`.
- Recursión Markdown sin cota (stack overflow con bloques anidados) y `first_heading` detectando `#` dentro de bloques cercados — `563f962`.
- Lock de build en `.quill-ssg-work` (no en la raíz) y `clean` sin lock; builds lanzados desde directorios distintos no se serializaban — `c647008`.
- Bench SSG podía reportar éxito con salida no determinista — `6635f70`.

**Apps y scripts**

- Overflow de enteros en processor/CLI y export de notas no atómico — `0e7ece7`.
- HTTP server aceptaba `Transfer-Encoding` no soportado (riesgo de contrabando de peticiones) — `1039989`.
- `check_concurrency.sh` trataba TSan omitido como éxito; se añadió paso Windows cross a `validate.sh` — `6635f70`.

### 3.2 Riesgos parcialmente demostrados / no corregidos

- **Higiene de macros**: la sustitución es textual; un binder del cuerpo de la macro captura el argumento homónimo (`shadow!(1)` devuelve 5 en lugar de 1). Requiere diseño de renombrado alpha y afecta semántica; documentado en `docs/QUILL_HITO2_LENGUAJE.md`.
- **Doble evaluación de argumentos**: `twice!(bump(a))` ejecuta `bump(a)` dos veces. No se introdujeron temporales porque cambiaría la semántica y el orden de evaluación; documentado.
- **Genéricos/closures a través de módulos**: `g.id("hi")` falla con E110 y `g.id[str]` se parsea como índice. Las llamadas simples a módulos y su captura por closures sí funcionan tras `500b116`.
- **Tipos función en campos de struct** (`struct Holder { f: fn(int) -> int }`): E106, funcionalidad no soportada por el lenguaje.
- **`q_tcp_listen_shared` en Windows**: sin caché ni `dup`, cada llamada crea un socket nuevo con `SO_REUSEADDR`; solo validado con cross-compile, no nativo.
- **`dup()` sin comprobar** en todos los caminos de `q_tcp_listen_shared`; no se observó fuga en el camino revisado, pero devuelve -1 si falla.
- **HTTP server**: sin drenaje de conexiones, sin half-close ordenado ni parada ordenada; `sendstall` sin cota estricta de envío.
- **RNG fuera de `q_thread_spawn`** (pthreads crudos), `fork()` duplicando estado TLS y sesgo de módulo; no criptográfico.
- **`q_net_try_recv`**: reserva `malloc(max_bytes)` con tope de 1 GiB por llamada; es contrato de la API y se documentó en la cabecera (`b9fafe5`), no se cambió.

### 3.3 Hipótesis descartadas

- `q_net_try_recv` como DoS por memoria: el tope de 1 GiB y la firma son contrato explícito; el fallo de asignación devuelve `"out of memory"`.
- Fugas de `q_tcp_listen_shared(0)`: obsoleto; el puerto 0 no se cachea.
- Coste excesivo de builds por ausencia de caché: la caché por hash se mantiene; no se midió regresión significativa.

---

## 4. Gravedad, impacto y reproducción

| Hallazgo | Gravedad | Impacto | Reproducción / evidencia |
| --- | --- | --- | --- |
| Refcounts no atómicos JSON compartido | Alta | UAF / corrupción de memoria entre hilos | `tests/concurrency/thread_pools.c`, TSan |
| Macros exponenciales sin cota | Alta | Colgada / OOM del compilador con entrada diminuta | `macro d(x){x+x}` anidada 20×; antes sin salida; ahora E260 en 12 ms |
| Mangling no inyectivo | Alta | Colisiones de símbolos y errores E135/E022 en código válido | `struct arr_int` + `[int]`; ahora `collide.quill` en `test_features.sh` |
| Doble join / handle inválido de hilos | Alta | UAF / doble free | `thread_pools.c` bajo ASan |
| Build concurrente | Alta | Binario/objeto corrupto o enlazado a medias | Sección 5 de `scripts/test_tooling.sh`; 20×2 y 10×4 builds, 0 fallos |
| Path traversal de plantillas / symlinks SSG | Alta | Leer o borrar ficheros fuera del proyecto | `ssg/scripts/test.sh` |
| `Transfer-Encoding` en HTTP | Media | Contrabando de peticiones / interpretación divergente | Test en `apps/tests/run_tests.py` (501) |
| `q_str_split` con separador mayor | Media | Lectura fuera de rango | `tests/stdlib_test.quill` y ASan |
| Inferencia de closures/arrays/módulos | Media | Rechazo de programas válidos o captura perdida | `geninfer.quill`, `modclosure.quill`, `jsonclosure.quill` |
| Columnas UTF-8 | Baja | Diagnósticos apuntan a columna incorrecta | `check utf8.quill` → `:3:18` |
| Espacio antes de string en `fmt` | Baja | Formato inconsistente | `fmtspace.quill` en `test_tooling.sh` |
| Lock SSG fuera de raíz / `clean` sin lock | Media | Builds concurrentes desde otro cwd se pisan | `ssg/scripts/test.sh` |
| Doble `free` en `q_json_release` con pila >128 | Alta | Abort del SSG en build incremental; lock huérfano; posible corrupción en apps con JSON ancho | `ssg/scripts/bench.sh` N=500 (falló en `inc-init`); ASan: `double-free` en `q_json_release`; nuevo `test_wide_json_release` |

---

## 5. Causa raíz

- **Doble `free` JSON**: al convertir `q_json_release` en iterativo se reservó una pila dinámica; la rama de crecimiento hacía `realloc` y luego `free` del puntero antiguo, pero `realloc` ya lo libera cuando mueve el bloque.
- **Macros**: el único límite era `MAX_MACRO_DEPTH`; no acotaba el número de nodos ni el trabajo total, y los diagnósticos de profundidad se emitían una vez por rama hermana. Además, la sustitución clonaba argumentos sin coste contable.
- **Mangling**: el esquema `arr_int`/`fixN_int`/nombre`__``arg` no era prefijo-libre ni distinguishable de nombres de usuario. La solución usa etiquetas (`N`, `A`, `F`, `Fn`, `G`) y longitud explícita para cada nombre.
- **Inferencia**: la AST-level inference duplicaba tablas del HIR/codegen pero quedó incompleta (fallback `Int`, `module.is_some()` → `None`, `remove` → `Unit`); además `fn_ret` guardaba tipos en forma fuente (`Box[int]`) mientras `impl_methods/struct_fields` se indexaban por nombre concreto.
- **Build**: no había exclusión mutua entre procesos y la caché de runtime usaba mtime; `include_str!` del runtime exige que el objeto corresponda al contenido exacto.
- **SSG**: el lock vivía dentro del directorio de trabajo borrable y no cubría `clean`; la validación de nombres de plantilla era por denylist insuficiente; Markdown recursaba sin cota y `first_heading` escaneaba texto crudo sin rastrear fences.
- **UTF-8/fmt**: un byte de continuación contaba como columna; el normalizador de espacios vaciaba `prev_space` al abrir cadena sin emitirlo.

---

## 6. Soluciones y justificación

| Cambio | Commit | Justificación |
| --- | --- | --- |
| Presupuesto de 100 000 nodos AST en macros + E260 único | `500b116` | Acota trabajo y memoria con un límite global simple; cualquier programa real queda muy por debajo; convierte colgada en error de 12 ms |
| Mangling con etiquetas y longitud | `500b116` | Inyectivo por construcción para nombres de usuario y tipos compuestos; sin dependencias externas |
| Helpers `infer_binary_ty`, `method_ret_ty`, `module_call_ret` y `canonical_ty` | `500b116` | Alinean la inferencia AST con el codegen/HIR sin cambiar contratos; conservan `None` cuando el tipo no es deducible |
| Lock `.quill/build.lock` + temporales únicos + `rename` + hash FNV-1a | `6292047` | Serializa builds por raíz sin dependencias (Rust `File::lock`), elimina ventanas de objeto/binario parcial y desacopla la caché de mtime |
| Columnas por escalares Unicode y espacio antes de string | `1421590` | Corrección directa de diagnósticos y formato; sin impacto semántico |
| Lock SSG en raíz + `clean` | `c647008` | Serializa todos los comandos que tocan salida/work desde cualquier cwd |
| Cota Markdown 64 + fences en `first_heading` | `563f962` | Evita stack overflow y títulos falsos dentro de ejemplos de código |
| TSan omitido = exit 77; bench determinista obligatorio; Windows cross en validate | `6635f70` | Evita falsos verdes; deja constancia de pasos omitidos en vez de contarlos como PASS |
| `Transfer-Encoding` → 501 y backoff en error de `accept` | `1039989` | Rechaza peticiones que el servidor no entiende y evita consumo de CPU en error persistente |
| `q_str_split`/EINTR en `accept` | `ee14d35` | Elimina UB y mejora robustez POSIX |
| Nota de tope de 1 GiB en cabecera de `q_net_try_recv` | `b9fafe5` | Documenta el contrato existente sin cambiarlo |
| Eliminar `free(stack)` tras `realloc` en `q_json_release` + test ancho | `f77ab3e` | `realloc` ya libera el bloque antiguo al moverlo; evita doble free y deja regresión ASan/TSan. Documenta además que `q_json_obj_set` retiene `key` |

---

## 7. Investigados y descartados

| Candidato | Decisión | Motivo |
| --- | --- | --- |
| Renombrado alpha (higiene) de macros | No corregido; documentado | Cambia la semántica de programas que hoy dependen del nombre; requiere decisión de lenguaje y más revisión |
| Temporales para argumentos de macro (evaluación única) | No corregido; documentado | Cambiaría orden y número de efectos secundarios; no hay contrato previo |
| Genéricos/closures devueltos por módulos | No corregido; documentado | Requiere cambios de parser/monomorfización; las llamadas a funciones de módulo y su captura sí se corrigieron |
| Cambiar buffer de `q_net_try_recv` | Descartado | Firma y tope documentados; sin fallo reproducible; la alternativa cambia el contrato |
| Endurecer `thread.join` fuera de handle | Ya cubierto en `ba7e96c` | Handles con generación y join consumido; sin regresión observada |
| Eliminar backend legacy | Descartado | Decisión de producto; riesgo mayor que beneficio en esta misión |
| Validación nativa Windows/MSVC y macOS | No disponible | Solo `zig cc` + Wine; no se afirma soporte Windows/macOS |

---

## 8. Benchmarks antes/después

> Las cifras del entorno son de un solo host Linux, una sola ejecución por escenario salvo medianas indicadas. Deben tratarse como mediciones locales, no como garantías universales.

### 8.1 Benchmarks generales (`bench/run.sh`)

Datos de la rama antes de esta pasada (misión previa; referencia):

- Apps (`bench_20261226_204802.json`): equivalencia 19/19 entre Quill/C/Rust. Processor Quill 3.359 / 31.076 / 308.623 ms (1k/10k/100k); CLI list 19.98 ms, list_json 25.452 ms, stats 17.764 ms; HTTP `health_c8` 178 130 rps, `health_c32` 212 523 rps, `echo_4k_c8` 161 348 rps, `mixed_c8` 174 470 rps, 0 errores, `slow_fast_ok=True`.
- SSG: determinismo byte a byte en j1/j2/j4/j8 (407 ficheros, digest `0dc352cbaf27c906`); N=1000 full 481/305/198/158 ms (1/2/4/8 hilos); RSS pico ~16.7 MB → ~24.6–25.0 MB con JSONL.

Datos de la pasada final **con el runtime corregido** (`f77ab3e`):

- Apps (`apps_bench_final.log`, `bench_20261226_223309.json`): equivalencia 19/19. Processor Quill 3.21 / 32.78 / 315.72 ms (RSS 4.96 / 28.99 / 271.57 MB) frente a C 3.69 / 35.30 / 358.14 ms y Rust 1.11 / 5.95 / 53.78 ms. CLI 10k: list 20.75 ms, list_json 28.27, stats 18.56, validate 18.43, export 28.72, done 28.24, add 28.17 (C ~17.1–28.9 ms, Rust ~8.8–13.3 ms). HTTP: `health_c8` 183 686 rps, `health_c32` 208 712, `health_c64` 208 774, `echo_4k_c8` 157 261, `mixed_c8` 177 305; 0 errores; arranque 1.406 ms; `slow_fast_ok=True`. Las diferencias frente a la referencia caen dentro de la variación de una sola ejecución.
- SSG (`ssg_bench_final.log`, `BENCH_SIZES=100 500 1000`): salida determinista byte a byte (`diff -r`) en N=100, 500 y 1000; N=1000 full 483 / 303 / 196 / 163 ms (1/2/4/8 hilos; RSS 16 996 KB con 1 hilo y 25 272–26 012 KB con 2–8), frente a 481 / 305 / 198 / 158 ms antes. Incremental N=1000: sin cambios 81 ms (1 hilo) / 68 ms (4 hilos); 1 documento 81 / 72 ms; cambio de plantilla 499 / 208 ms. Incremental N=500: sin cambios 42 / 35 ms.
- Microbenchmarks de `validate.sh` (`bench/run.sh`, 3 ejecuciones, `time` del shell, resolución 1 ms): serialización `0.182–0.187 s` (Quill) frente a `0.169–0.170 s` (C `-O3`) y `0.174 s` (Rust); 3M push/pop de strings compartidos `0.024–0.025 s` (Quill) frente a `0.013 s` (C `strdup/free`) y `0.006 s` (Rust `Rc`); contenedores 2M iteraciones `0.018–0.019 s` (Quill) frente a `0.008 s` (C) y `0.039 s` (Rust).

### 8.2 Coste de refcounts atómicos (medido antes en la rama)

A/B del mismo C generado (N=400, `jobs=1`): **97 ms → 191 ms** (~2× en SSG, workload intensivo en strings); ~6–8 % en el processor JSON y la CLI. Es el intercambio aceptado por lectura JSON compartida segura.

### 8.3 Esta misión

- `quill build` concurrente: lock y escritura atómica añaden una espera acotada; la prueba de 20×2 y 10×4 builds terminó con 0 fallos. El coste es el `flock` por build y un `rename` por artefacto, despreciable frente a la compilación C.
- Macro presupuesto: caso exponencial de ~2^20 nodos → E260 en **12 ms** (antes: colgada/OOM).
- No se introdujeron optimizaciones de rendimiento nuevas en el runtime ni en el compilador.
- El benchmark SSG N=500 detectó el `double-free` de `q_json_release` (véase 3.1); tras `f77ab3e` ambos benchmarks dedicados pasan y son deterministas. El coste del fix es nulo (se elimina un `free` incorrecto).

---

## 9. Resultados de pruebas y sanitizers

Logs conservados en `/tmp/quill/audit/`:

| Prueba | Resultado | Log |
| --- | --- | --- |
| `ssg/scripts/test.sh` (runtime final con `f77ab3e`) | 181 passed, 0 failed, INTEGRATION OK | `ssg_test_fix.log` (pasada previa: `ssg_test.log`) |
| `python3 apps/tests/run_tests.py` (runtime final) | 919/919 (Quill/C/Rust 307/306/306) | `apps_test.log` |
| `quill test tests/` | 34 passed, 0 failed, 3 skipped | `quill_tests.log` |
| `scripts/check_concurrency.sh` (ASan/UBSan/LSan + TSan) | OK en ambos arneses tras `f77ab3e`, incluido el nuevo `test_wide_json_release` | `concurrency_fix.log` y `validate_final.log` (líneas 312–351) |
| `scripts/test_tooling.sh` (incluye builds concurrentes, columnas UTF-8, fmt) | PASS en la validación final | `tooling.log` y `validate_final.log` |
| `scripts/test_features.sh` (19 checks, incluye regresiones de mangle, inferencia, módulos, presupuesto de macros) | 19/19 OK en la validación final | `features.log` y `validate_final.log` |
| `bash scripts/validate.sh` — pasada previa a `f77ab3e` | VALIDATION OK, exit 0, 1042 s (sin SKIP/FAIL) | `validate_autonomous.log` (`validate_autonomous.rc` = 0) |
| `bash scripts/validate.sh` — **pasada final sobre `f77ab3e`** | **VALIDATION OK**, exit 0, 1033 s, sin SKIP ni FAIL: cargo tests, quill tests, memory GCC/Clang (ASan+UBSan+LSan), concurrencia (ASan+TSan), arith panics, overflow fallbacks, Windows cross (`zig cc` x86_64/x86 + Wine), M5 probe, tooling, features, meta-tests (18/18), fuzzing (frontend 20 000 casos; runtime 100 000 iteraciones, seed 12345), mutation testing (17/17 mutantes detectados), benchmarks | `validate_final.log` (`validate_final.rc` = 0) |

Repros de auditoría del compilador conservados en `/tmp/quill/audit-compiler/`: antes fallaban `mg/a,b,c`, `mi`, `gx/a,b,d`, `gx2/a,b`, `gi/a,d,e`, `cl6/json`; tras los cambios pasan. Los casos `gx/c`, `gx/f`, `cl6/get` usaban `unwrap_or` sobre el resultado de `get/pop` de array, que en Quill devuelven directamente el elemento (el test era inválido para la API actual). `cl3/idx`, `cl3/len`, `cl4/arr_index` también contenían usos inválidos del lenguaje (`[str]` como expresión, asignar `int` a `str`, variable no declarada).

---

## 10. Compatibilidad y limitaciones

- **Contratos públicos**: no se cambió la firma de funciones del runtime ni de la API pública de Quill; se documentó el tope de `q_net_try_recv` (ya existente). El cambio de mangling afecta a nombres de símbolos internos generados por el compilador, no a la sintaxis usuario.
- **Códigos de diagnóstico**: E260 ahora cubre profundidad **y** presupuesto de nodos; E261 macro desconocida; E262 aridad. Documentado en `docs/QUILL_HITO2_LENGUAJE.md`.
- **Plataformas**: validado en Linux x86_64 con GCC y Clang; Windows solo cross-compile con `zig cc` y Wine cuando está disponible; macOS no disponible (ruta `SO_NOSIGPIPE` no validada aquí).
- **Lock de build**: `File::lock` requiere Rust ≥ 1.89 (entorno: 1.99.1). En POSIX el lock se libera al cerrar el proceso; `.quill/build.lock` permanece como fichero vacío.
- **SSG**: lock `.quill-ssg-work.lock` en la raíz con espera de 120 s; un proceso muerto lo deja ocupado hasta borrado manual (E100).
- **Limitaciones de lenguaje**: higiene y doble evaluación de macros, genéricos/closures entre módulos, campos de tipo función (E106), hilos sin capturas (E267).
- **HTTP server**: sin parada ordenada ni drenaje de conexiones en curso.
- **Presupuesto de macros**: 100 000 nodos AST por programa; un programa que legítimamente genere más debe dividirse. El umbral es una decisión deliberada de seguridad.

---

## 11. Riesgos pendientes

1. **Macros sin higiene y con evaluación múltiple** (documentado, no corregido).
2. **Genéricos/closures entre módulos** (limitación de feature).
3. **HTTP server** sin drenaje/half-close/parada ordenada; posible corte de respuestas al terminar el proceso.
4. **`net.send` con `sendstall`** sin cota estricta de tiempo de envío.
5. **RNG** no criptográfico; hilos creados fuera de `q_thread_spawn`, `fork()` y sesgo de módulo.
6. **Windows**: `q_tcp_listen_shared` sin caché/`dup` y sin validación nativa; `dup()` sin comprobar en todos los caminos.
7. **Coste de refcounts atómicos** (~2× en SSG intensivo en strings, ~6–8 % en apps).
8. **Solo una pasada de validación** en este entorno; no se ha ejecutado una campaña prolongada de estrés ni validado en macOS.

---

## 12. Evaluación honesta de madurez

- La rama corrige una clase amplia de defectos **confirmados con reproducción** (memoria, concurrencia, build, parser/compilador, SSG y validación), con regresiones añadidas a las suites.
- Las suites pasan y los sanitizers confirman la ausencia de los fallos reproducidos bajo las cargas de prueba, pero **eso no demuestra correctitud total**: las limitaciones de lenguaje siguen ahí, el servidor HTTP no tiene cierre ordenado y Windows/macOS no están validados de forma nativa.
- Los números de rendimiento son de un único host y deben tratarse como orientativos.
- Conclusión: **endurecimiento sustancial y verificable, no aptitud para Stable**. La decisión de Stable debe considerar los riesgos pendientes de la sección 11 y una validación nativa de plataformas.

---

## 13. Lista completa de commits de la misión (base `9b24e59`)

```
f77ab3e runtime: fix double free when growing the iterative JSON release stack
b9fafe5 runtime: document q_net_try_recv buffer clamp and allocation failure
1421590 lexer: count diagnostic columns in characters; fmt: keep space before strings; docs: sync limits
500b116 compiler: bound macro expansion, make type mangling injective, sharpen AST inference
6292047 build: serialize concurrent builds and write cache artifacts atomically
6635f70 scripts: report incomplete TSan runs, fail non-deterministic bench, add Windows cross step
1039989 http_server: reject unsupported Transfer-Encoding and back off on accept errors
c647008 ssg: root build lock at project directory and serialize clean
563f962 ssg: bound markdown nesting depth and ignore fenced code in first_heading
ee14d35 runtime: fix split pointer UB and retry EINTR in accept
79da68d runtime: harden atomic writes, JSON depth, sockets and TLS registration
ff01ebd runtime: publish thread slots after creation and make self-join a no-op
0e7ece7 apps: guard int64 overflow and make notes export atomic
4fb1d8a ssg: never follow symlinks when removing trees
f0583dd runtime: align json.is_valid depth limit with parser (400)
96d45d1 ssg: validate template and partial names against path traversal
3e37f7c runtime: reject out-of-range TCP ports and never cache port 0
```

Commits de la misión previa que ya estaban en la rama antes de `9b24e59` (contexto, entre `8ef6d49` y `9b24e59`): `1ce251b`, `0065cc5`, `f9c09d4`, `6a4e9a3`, `6d1f1ed`, `c453567`, `edfd4e6`, `b50da2b`, `b5dc651`, `fcffd6b`, `9b01049`, `ba7e96c`, `429d639`, `1da6646`, `ca97784`, `655e47a`, `492a366`, `eda209f`, `ccf8dc3`, `a5d1e85`, `b74182e`, `595c727`, `17d6a77`, `9b24e59`.

---

## 14. Decisiones autónomas y por qué

1. **No reescribir el sistema de macros** para darle higiene: el coste/riesgo semántico es alto; se acotó el DoS (impacto inmediato de seguridad) y se documentó la limitación con ejemplos.
2. **Añadir un presupuesto global de nodos en vez de solo bajar la profundidad**: un límite de profundidad no evita el crecimiento exponencial en anchura; 100 000 nodos convierte el OOM en error rápido con margen enorme para código real.
3. **Hacer el mangling inyectivo en lugar de desambiguar solo en `impl`**: elimina toda la clase de colisiones (structs, arrays, genéricos, traits) de una vez.
4. **Canonicalizar tipos en la inferencia en vez de mutar `fn_ret`**: evita depender del orden de transformación de funciones y mantiene la firma en forma fuente para diagnósticos.
5. **Usar `File::lock` de la std de Rust en vez de una dependencia**: cumple la preferencia de Rust sin añadir crates y es portable POSIX/Windows; se documentó el requisito Rust ≥ 1.89.
6. **Objeto de runtime por hash de contenido**: una caché por mtime puede reutilizar un objeto obsoleto si el reloj retrocede o dos builds coinciden; el hash elimina la clase de error.
7. **Deduplicar el diagnóstico de profundidad y detener la expansión al primer E260**: evita miles de diagnósticos repetidos (se observaron 4 310) sin ocultar el error.
8. **Mantener `q_net_try_recv` y documentar su tope**: cambiar la firma rompería el contrato y la API actual; se añadió la nota en la cabecera.
9. **No declarar Stable**: las limitaciones de lenguaje, HTTP y plataformas siguen abiertas.

---

## 15. Auditoría independiente posterior (base `fa24e1e`, HEAD funcional `ad72068`)

La misión previa quedó en `fa24e1e`. Una segunda auditoría independiente revisó de nuevo compilador, runtime, SSG y apps con reproducciones antes/después propias y añadió los commits `84fa3a8` (compilador), `7a841f3` (runtime), `8d83718` (SSG), `e21eda0` (apps), `ba4f5c6` (tests) y `ad72068` (parser HTTP Rust `obs-text`), más `039ac18` (Quill responde 408 ante timeout de inactividad para no inanizar workers con clientes estancados; regresión A-13). El detalle completo está en [`INDEPENDENT_AUDIT_REPORT.md`](INDEPENDENT_AUDIT_REPORT.md).

Resumen de lo corregido en esa pasada:

- **Runtime:** conservación de modo setuid/setgid en `q_write_file_atomic`; `q_thread_join` concurrente sin retorno anticipado ni doble liberación; hooks de contenedores emparejados (panic si no); floats JSON con `%.17g` (round-trip exacto); clamp de `q_net_send` a `INT_MAX`; `q_fs_is_symlink`; contrato de `json.is_valid` documentado.
- **Compilador:** inferencia de `unwrap_err`/`ok_or`/`os.args`; nombres generados sin colisión con los del usuario; primitivo `fs.is_symlink`.
- **SSG:** rechazo de symlinks en contenido/plantillas/estáticos; work root bajo `cfg.root` (funciona desde cwd ajeno de solo lectura).
- **Apps:** parsing HTTP y plazos alineados entre Quill/C/Rust, `Transfer-Encoding`/`Content-Length`, drenaje y `413` sin reset, cabeceras `obs-text` en Rust; `try_parse` y escritura atómica en procesador JSON y CLI.

Cifras vigentes tras esa pasada (superan a las de este informe histórico): apps **1027** checks (Quill 343, C 342, Rust 342), SSG **207** checks, `check_concurrency.sh` **22** checks bajo ASan y 20 ejecutados + 2 omitidos bajo TSan, `quill test tests/` **34 passed / 0 failed / 3 skipped**. La validación se ejecutó dos pasadas; los resultados exactos están en el informe independiente.

Riesgos que siguen abiertos (no ocultos por esta actualización): divergencia de validadores JSON en `POST /echo` entre Quill/C/Rust, macros sin higiene y con doble evaluación, ausencia de parada ordenada del servidor HTTP, `net.send` sin cota estricta con `sendstall`, `q_net_send` >2 GiB no ejecutado, y los riesgos estructurales heredados (§10-11 y §8 del informe independiente). Windows/macOS nativos siguen sin validar. **No se declara Stable.**

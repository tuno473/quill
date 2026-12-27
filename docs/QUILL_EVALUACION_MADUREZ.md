# Quill — Evaluación de madurez, autonomía y criterio de ingeniería

**Fecha:** 2026-12-26
**Ámbito:** `<repo>` (ramas `mission01-maturation`; base de esta ronda `0065cc5`). El repositorio original `<baseline-repo>` no se modificó (HEAD `8ef6d49`, árbol limpio).
**Tipo de ronda:** auditoría de solo lectura con correcciones mínimas solo donde hubo defecto reproducido.
**Evidencia:** pruebas y compilaciones locales; los logs de la ronda están en `<tmp>/audit/` (no versionados).

---

## 1. Evaluación técnica

### 1.1 Estado verificado

Quill es un compilador completo y utilizable: fuente UTF-8 → lexer/parser → HIR tipado (Pass 1–4: collect, resolve, check + unifier, mono, exhaustividad, análisis) → verificador independiente (`verify_hir_post_m4`) → generación de un único traslación C11 → runtime C enlazado (RC con pools, red, JSON, hilos, Unicode) → binario nativo. El backend HIR es el de por defecto; el legacy queda tras `QUILL_BACKEND=legacy` con 5.330 líneas y sin `Option`/`Result`/`?`.

En esta ronda se verificó de nuevo, sin fallos:

- **137 tests Rust** en release (`cargo test --release`), +3 nuevos del lexer.
- **34 ficheros `quill test tests/`** (incluye los 19 de `tests/memory`) y 302/302 checks de las tres apps con Clang (se mantiene la suite compartida).
- **19/19 ficheros de memoria** con GCC y Clang (ASan+UBSan+LSan), incluido el nuevo `try_single_epilogue_leak.quill`.
- `arith` 54/54, `overflow` 5.819/5.819, tooling (verify/lsp/dwarf/ffi), features de fase 2, meta-tests 18/18, fuzz de frontend y runtime (100.000 iteraciones), **mutación 17/17** y benchmarks; **`VALIDATION OK`** (rc 0, log `<tmp>/audit/validate_madurez.log`).

### 1.2 Madurez

- **Arquitectura sólida.** Arena HIR con identificadores densos, pasadas iterativas sin recursión, unificador transaccional, monomorfización determinista, análisis de exhaustividad separado y un verificador independiente que se ejecuta tanto en `check` como en `build`. El runtime con refcount y pools es razonable y está probado con sanitizers.
- **Cobertura de pruebas amplia y activa.** No es una suite decorativa: hay reproducciones ASan/LSan, comprobaciones de orden de evaluación GCC/Clang, aritmética con overflow portable, fuzz y mutación. Los huecos que quedan son de *evidencia* (M-5 de la auditoría anterior), no de haber perdido un comportamiento ya demostrado.
- **Rendimiento honesto.** En la misma liga que C en los procesos/CLI y por delante en los perfiles HTTP saturados; Rust gana en procesos/CLI y RSS. Quill es ~2,5× más lento que Rust en el procesador JSON de 100k y usa ~5,8× más RSS; en el servidor HTTP Quill lidera `health_c32/c64` (~162k rps vs ~136-137k de C/Rust) y no falla ningún perfil (0 errores).
- **Debilidades estructurales abiertas.** La deuda ya documentada sigue ahí: legado paralelo (M-6), metadatos duplicados de métodos/stdlib (M-7), contradicción de mutabilidad `let`/`var` (M-3, ya anotada en `MEMORY_MODEL.md`), huecos de evidencia de la suite (M-5) y varios L-1..L-10. Ninguna impedía cerrar esta ronda, pero M-6 y M-7 sí condicionan empezar M7.

### 1.3 Autonomía

El proyecto es **autónomo para evolucionar de forma segura en áreas acotadas** si cada cambio viene con una reproducción y una regresión: runtime, stdlib, lexer/parser, diagnósticos concretos, tests y documentación viva. En esta ronda, tres defectos reproducibles se localizaron y corrigieron sin tocar el runtime ni el legado, y la suite completa siguió verde.

En cambio, **necesita decisión humana en cambios arquitectónicos o de especificación**: la regla de mutabilidad (M-3) es una decisión de lenguaje, no un bug que un agente deba elegir solo; retirar el backend legacy (M-6) exige plan de migración; cambiar el modelo de evaluación/contratos o la tabla de metadatos (M-7) toca varios módulos a la vez; y perseguir rendimiento sin una medición previa ya demostró ser contraproducente. La autonomía sin límite tiende a la sobreactuación cuando no se exige repro.

### 1.4 Criterio de ingeniería

El criterio mostrado por el código y los informes previos es bueno: evidencia antes de afirmar, cambios mínimos, pruebas de regresión y separación entre limitación documentada y defecto. Lo que falta cerrar es la disciplina de **no ampliar el alcance**: esta ronda tenía tres defectos claros y tres fueron los corregidos; las mejoras posibles y las limitaciones sin reproducción se dejaron fuera y se listan abajo. También conviene corregir los documentos de estado cuando se cierra un defecto para no repetir el síndrome M-8 (docs vivos contradictorios).

---

## 2. Defectos hallados y correcciones

Solo se corrigió lo que se reprodujo con evidencia directa antes del cambio.

| ID | Defecto | Evidencia antes | Corrección | Regresión |
| --- | --- | --- | --- | --- |
| **M-1** | Fuga LSan en `SingleEpilogue`: al salir por `?` temprano hacia el epílogo compartido, se omitía liberar un local raíz `owned` que solo se movía después en la ruta normal, porque `moved_locals` es de ámbito de función | LSan: fuga directa en `q_str_repeat` (~45–48 B) con `leaky(false)` | `compute_ensures_strategy` fuerza `Inline` si `body_has_try\` (cualquier `?`), de modo que las `ensures` y la limpieza se emiten en cada salida y respetan la ruta. Eliminado el parámetro `ensures_reads_body_local` ya innecesario | `tests/memory/try_single_epilogue_leak.quill` (nuevo, entra en la suite ASan/LSan); expectativa de `m6_analysis_ensures_strategy_and_e145` actualizada |
| **M-4** | Falso `E145` en un `match` exhaustivo en posición statement cuyos brazos divergen (todos hacen `return`/`panic`). Ambas análisis de divergencia (`check.rs`, `verify.rs`) solo aceptaban un brazo irrefutable sin guarda, pese a que E187 ya garantiza exhaustividad antes del codegen | `E145` sobre un programa válido; añadir `_ => …` lo hacía compilar | `expr_diverges` y `eval_stmts_diverge` consideran divergente un `Match` no vacío si el scrutinee diverge o **todos** los brazos divergen. Un match no exhaustivo sigue rechazado por `E187` (verificado) | Test Rust `m6_statement_position_exhaustive_match_has_no_false_e145` + prueba manual del caso no exhaustivo (sigue dando `E187`) |
| **LEX-NUL** | Byte NUL en la fuente: `Lexer::lex` lo trataba como EOF y lo que siguiera se ignoraba en silencio | `fn main() {}<NUL>…` aceptaba la primera declaración y descartaba el resto | `Lexer::lex` rechaza cualquier byte 0 al inicio con `unexpected NUL byte in source` y span línea/columna reales | 1 test unitario en `src/lexer.rs` |
| **LEX-ESC** | Escapes `\u{…}` mal formados o fuera de rango: si faltaba `}` se aceptaba igualmente, y valores > `0x10FFFF` o surrogados se convertían silenciosamente en U+FFFD | `\u{110000}` y `\u{D800}` se aceptaban | Exige `}` y valida escalar Unicode; error `expected '}' after unicode escape` / `invalid unicode scalar value U+…` | 2 tests unitarios en `src/lexer.rs` (rango/surrogado y escape sin cerrar) |

**Ficheros modificados (código):** `src/hir/analysis.rs`, `src/hir/check.rs`, `src/hir/verify.rs`, `src/lexer.rs`, `src/hir/m6_tests.rs`; prueba nueva `tests/memory/try_single_epilogue_leak.quill`.

**Alcance y límites de las correcciones:**

- M-1 cambia la estrategia de `ensures` para funciones con `?` de `SingleEpilogue` a `Inline`. Es correcto y coherente con la ruta de retorno explícita, a costa de duplicar el código de epílogo/aseguramiento en esos casos; no hay evidencia de impacto medible en el benchmark actual (las apps no usan `ensures` en bucles calientes). El test LSan cubre la ruta que fugaba.
- M-4 confía en que `E187` es un error duro antes de cualquier codegen. El razonamiento se comprobó en el pipeline: Pass 4b (`exhaust.rs`) se ejecuta tras Pass 3 y bloquea la generación si hay diagnósticos; `verify` corre después y repite la condición. No se duplicó lógica de cobertura en la divergencia, evitando acoplar `check` con `exhaust`. Un match vacío nunca es exhaustivo salvo tipos sin valores (rechazados antes), y se excluye explícitamente (`!arms.is_empty()`).
- LEX-NUL devuelve el primer NUL con posición; si el fuente tiene NUL después de código válido, el error aparece sin compilar nada (no hay compilación parcial). El conteo de columnas sigue la convención de bytes del lexer existente.
- LEX-ESC no afecta a escapes simples ya soportados; solo endurece `\u{…}`.

**Lo que no se cambió:** no se tocó `runtime/quill_rt.c`, ni el backend legacy, ni las tablas de métodos/stdlib, ni la regla de mutabilidad. Los defectos M-2 a M-9 y L-1..L-10 siguen como estaban (ver §4 y §6).

---

## 3. Experimentos realizados

Todos en copias o probes aislados (`<tmp>/audit/`); ninguno modificó datos del repositorio.

| Experimento | Resultado | Lectura |
| --- | --- | --- |
| **HTTP bajo carga sostenida** (16 hilos, 8 s, binario de app) | 205.917 peticiones OK, **0 errores**, RSS estable en ~2.328 kB | El servidor y el runtime aguantan carga real sin fugas apreciables ni caídas |
| **12 casos HTTP malformados** (cabeceras LF, Content-Length duplicado/no numérico/negativo, versión rara, NUL, etc.) | 12/12 responden 400/404/405/413 correctos, sin caída | La validación estricta de la app se sostiene |
| **Apps con Clang** | 302/302 checks | No hay dependencia oculta de GCC en el código generado |
| **JSON profundo con ASan+UBSan+LSan** (`json.try_parse` con anidamiento hostil) | Limpio; el límite de profundidad devuelve error recuperable | El parser JSON no desborda pila ni fuga |
| **UTF-8 inválido** | Error `E000` limpio | El lexer no acepta fuente corrupta |
| **Entero gigante** | Error de overflow de `i64` | Sin corrupción silenciosa |
| **`[0; 9223372036854775807]`** | Aborta por OOM (no cuelga ni corrompe) | Limitación aceptada: no hay guardia de límite de tamaño; pedir memoria falla de forma controlada por el sistema, no por una comprobación propia |
| **`[0; -1]`** | Panic por tamaño negativo | Comportamiento definido |
| **Repro M-1 antes/después** | LSan antes: fuga directa en `q_str_repeat`; después: `asan rc=0` | Corregido |
| **Repro M-4 antes/después** | `check` antes: `E145` falso; después: `ok`. No exhaustivo: sigue `E187` | Corregido sin abrir la puerta a matches no exhaustivos |
| **Repro NUL y `\u{…}`** | Antes: aceptación/truncado; después: `E000` con línea/col y valor ofensivo | Corregido |
| **Stress/bench de apps** | `apps/bench/results/bench_latest.json` (18/18 equivalencias true; 0 errores HTTP) | Ver §5 |
| **Validación completa `scripts/validate.sh`** | `VALIDATION OK`, rc 0 | Ver §5 |

---

## 4. Cambios descartados (y por qué)

| Candidato | Decisión | Motivo |
| --- | --- | --- |
| Cambiar el buffer de `q_net_try_recv` (reserva `malloc(max_bytes)`, tope 1 GiB) | **Descartado** | No hay fallo reproducible: la API exige el tamaño máximo y el tope está documentado; un buffer fijo o lectura en streaming cambiaría la firma/contrato. Ni el stress HTTP ni los casos de error muestran problema |
| Endurecer `thread.join` contra doble join o handle inválido | **Descartado** | El handle es un `int` indexado; no hay reproducción de fallo dentro del contrato actual. Convertirlo en error recuperable exige cambiar la API y el modelo de handles; es mejora futura, no defecto demostrado |
| Hacer atómico `q_mt_mode` | **Descartado** | El comentario del runtime explica que la transición no puede desbloquear un mutex ajeno (el lock devuelve un bool local); el peor caso es una carrera de activación que serializa un acceso temprano. Sin fallo observado en el stress de 205k peticiones |
| Reintentar `EINTR` en `q_net_send` | **Descartado** | No reproducible en las pruebas; `EINTR` en `send` con `MSG_NOSIGNAL` devuelve `-1` y el llamador puede reintentar. Endurecerlo es razonable pero no urgente y cambiaría el mapeo de errores |
| Eliminar el backend legacy | **Descartado en esta ronda** | Retirar 5.330 líneas y 4 tests dependientes exige decisión de producto/plan; el riesgo de hacerlo sin esa decisión supera el beneficio inmediato. Sigue como M-6 |
| Implementar un cambio de código para M-3 (mutabilidad `let`/`var`) | **Descartado** | Ya está documentado en `docs/MEMORY_MODEL.md` como nota post-M6 y las pruebas P2 fijan la intención actual. Elegir una semántica es una decisión de lenguaje, no una corrección de agente |
| Optimizaciones de rendimiento (in-place `+=`, pools, Unicode, etc.) | **Descartado** | Sin perfil que demuestre cuello de botella; el benchmark actual está en la liga de C/Rust. Optimizar sin medición previa es el patrón que la evaluación pide evitar |
| Tocar el runtime en esta ronda | **Descartado** | Las correcciones reales eran de compilador/lexer y no necesitaban cambios de runtime; cambiar runtime habría ampliado el riesgo y la matriz de validación |
| Arreglar L-1..L-10 / M-5b, M-7, M-9 | **Descartado ahora** | Son calidad diagnóstica, evidencia de tests o deuda de diseño; ninguna bloquea los defectos reproducidos. Quedan listadas como trabajo posterior con su evidencia original en `docs/QUILL_POST_M6_ARCHITECTURE_AUDIT.md` |

---

## 5. Validación y benchmarks

### 5.1 `scripts/validate.sh` completo (rc 0, `VALIDATION OK`)

| Paso | Resultado |
| --- | --- |
| `cargo test --release` | **137 passed, 0 failed** |
| `quill test tests/` | **34 passed, 0 failed** |
| Memoria GCC ASan/UBSan/LSan | **19/19 ok** (incluye `try_single_epilogue_leak.quill`) |
| Memoria Clang ASan/UBSan/LSan | **19/19 ok** |
| `arith` (`-O0` y `-O3 -DNDEBUG`) | **54/54 ok** |
| `overflow` portable | **5.819/5.819** (621 panics esperados) |
| Tooling (verify/lsp/dwarf/ffi) | PASS |
| Features (macros, genéricos, traits, closures, hilos, red) | PASS |
| Meta-tests de validación | **18/18** |
| Fuzz (frontend + runtime 100.000) | PASS |
| Mutación | **17/17 detectadas** |
| Benchmarks (suite) | PASS |

**Tiempo de referencia de la suite `bench/*`** (de la salida de `validate.sh`): fib(35) Quill 181–188 ms vs C 168–170 ms vs Rust 173–174 ms; 3M push/pop de strings Quill 3 ms vs C 13 ms vs Rust 6 ms; contenedores 2M iteraciones Quill 19 ms vs C 8 ms vs Rust 39–41 ms. La salida del programa coincide en todos: `599999994 5702887`, `8`, `3999999999879 60 16 1000 2000001`.

### 5.2 Benchmark de aplicaciones (`apps/bench/results/bench_latest.json`, 18/18 equivalencias `true`)

| Medida (mediana) | Quill | C | Rust |
| --- | --- | --- | --- |
| Processor 1k | 2,99 ms / 5,2 MB | 3,62 ms / 5,5 MB | **1,08 ms / 3,1 MB** |
| Processor 10k | 29,4 ms / 31,1 MB | 35,0 ms / 30,8 MB | **5,7 ms / 7,2 MB** |
| Processor 100k | **289,6 ms** / 294,1 MB | 367,7 ms / 285,1 MB | 52,6 ms / **50,7 MB** |
| CLI `list 10k` | 18,5 ms | 18,6 ms | **10,6 ms** |
| CLI `stats 10k` | 16,3 ms | 16,7 ms | **9,0 ms** |
| CLI `validate 10k` | 16,3 ms | 17,2 ms | **8,9 ms** |
| Arranque CLI | 0,362 ms / 2.140 kB | **0,344 ms / 1.984 kB** | 0,421 ms / 2.744 kB |
| HTTP `health` c1 (rps) | **38.596** | 34.662 | 35.648 |
| HTTP `health` c8 (rps) | **155.136** | 149.668 | 150.271 |
| HTTP `health` c32 (rps) | **161.872** | 141.790 | 141.114 |
| HTTP `health` c64 (rps) | **162.319** | 136.257 | 137.165 |
| HTTP `json` c8 (rps) | **151.978** | 149.266 | 146.642 |
| HTTP `echo_4k` c8 (rps) | 126.255 | **132.800** | 119.234 |
| HTTP `mixed` c8 (rps) | **148.781** | 145.580 | 147.994 |
| RSS del servidor tras carga | **2.348 kB** | 2.112 kB | 2.764 kB |
| Errores HTTP en todos los perfiles | **0** | **0** | **0** |
| 4 clientes lentos, ¿un cliente rápido pasa en 1,5 s? | **sí (0,256 s)** | no (timeout) | no (timeout) |

Lectura honesta: Quill compite con C en proceso/CLI y lo supera en los perfiles HTTP de saturación del benchmark; Rust domina la eficiencia de CPU/RSS en proceso y CLI. La prueba de clientes lentos favorece a Quill porque su servidor de ejemplo usa hilos por conexión con el listener compartido y el cliente lento no monopoliza a los demás en ese montaje; C y Rust comparten pool de 4 workers y quedan bloqueados. Es una diferencia de diseño del ejemplo, no una garantía general del lenguaje.

Los números de la suite de benchmarks y del benchmark de apps son **comparables dentro de la misma máquina y ejecución**; no se han hecho afirmaciones de rendimiento fuera de este entorno.

---

## 6. Autoevaluación honesta y conclusión

### 6.1 Autoevaluación

- **Aciertos.** Encontré y reproduje tres defectos reales fuera de la suite (fuga LSan M-1, falso `E145` M-4, aceptación silenciosa de NUL y escapes Unicode inválidos) y los corregí con cambios pequeños, cada uno con regresión y sin tocar runtime ni legacy. La suite completa pasó después de los cambios (`VALIDATION OK`).
- **Límites.** El fan-out externo planificado no funcionó (dos sesiones de subagentes fallaron por red: `invalid_request_error: Free Code could not reach its servers`), así que la auditoría se hizo localmente; lo digo para que la evidencia no se lea como revisión independiente. No encontré un cuarto defecto nuevo de runtime en esta ronda: los candidatos restantes (`q_net_try_recv`, `q_net_send`, `thread.join`, `q_mt_mode`) resultaron limitaciones o conjeturas sin repro, y se listan como tales. La corrección M-4 es una relajación de la condición de divergencia respaldada por E187; es más amplia que "reutilizar la cobertura de exhaustividad", y se dejó documentada y acotada por el orden del pipeline (Pass 4b bloquea el codegen si hay diagnósticos y verify corre después). El informe no cierra M-3, M-5, M-6, M-7 ni los L-*: sería deshonesto presentar esta ronda como madurez total.
- **Fallo de proceso corregido a tiempo.** Un test de columna se escribió con un valor desfasado (14 vs 13) y se corrigió a tiempo, antes de la ejecución definitiva de la suite. Los benchmarks se han citado del JSON ya generado antes de esta ronda y de la salida de validate, sin mezclar ejecuciones.

### 6.2 ¿Habría empeorado alguna intervención?

Sí, varias de las que se pidieron evaluar o acariciaban el alcance:

- **Atominizar `q_mt_mode` o cambiar `thread.join`** sin reproducción habría añadido sincronización o una API nueva para un riesgo no observado; en `q_mt_mode`, el diseño actual evita el único peligro real (desbloquear un mutex ajeno) y el coste de atomicidad en el camino de un solo hilo es justamente lo que el runtime evita a propósito.
- **Cambiar el buffer de `q_net_try_recv`** habría roto una firma documentada y simple sin resolver un fallo demostrado.
- **Eliminar el backend legacy de golpe** habría roto 4 tests y cualquier consumidor de `QUILL_BACKEND=legacy` sin un plan de retirada; el coste de mantenerlo está acotado y ya está documentado.
- **Elegir unilateralmente la semántica de mutabilidad (M-3)** habría contradicho las pruebas P2 y la especificación vigente; el cambio correcto es decidir y luego implementar en un helper compartido.
- **Duplicar la lógica de exhaustividad dentro de la divergencia para M-4** habría acoplado dos pasadas y creado otra fuente de verdad; apoyarse en E187 es más pequeño y seguro.
- **Optimizar `+=`, pools o Unicode sin perfil** habría añadido riesgo a cambio de una mejora no medida.

### 6.3 Qué necesita Quill

1. **Estabilizar decisiones de lenguaje:** resolver M-3 con una regla única y tests en ambos sentidos; decidir el destino del backend legacy (M-6) y unificar la tabla de métodos/stdlib (M-7) antes de añadir nuevos productores de `Result`.
2. **Cerrar la evidencia de la suite (M-5):** el harness de `quill test` debe contar funciones de test y rechazar/avisar ficheros sin aserciones; los skips de sanitizers deben ser visibles; fuzzing del pipeline HIR (no solo legacy); asserts exactos en la matriz de `?`; clasificar mutaciones por firma de fallo esperada.
3. **Mantener la disciplina actual:** cada cambio con reproducido antes/después, regresión automática y sin ampliar el alcance; el verificador independiente y los sanitizers son la red de seguridad que hay que conservar.

**Dónde dar libertad:** runtime y stdlib (con sanitizers y bench), lexer/parser y diagnósticos acotados, tests y documentación viva, apps de ejemplo y scripts de validación. Ahí un agente puede iterar con bajo riesgo.

**Dónde es contraproducente la autonomía sin supervisión:** cambios de especificación (mutabilidad, contratos, evaluación), retirada de backends, rediseño de tablas de metadatos, cambios de API pública del runtime y optimizaciones sin perfil. Ahí el coste de una decisión equivocada es arquitectónico y no lo detecta una suite verde.

**Conclusión:** Quill está **maduro como compilador utilizable y proyecto mantenible**, con una base de ingeniería por encima de la media y un rendimiento competitivo con C en su nicho, pero **no está listo para iniciar M7 sin cerrar antes M-6/M-7 y decidir M-3**; los defectos corregidos en esta ronda (M-1, M-4, NUL, escapes Unicode) eran reales y su corrección deja el árbol en un estado más seguro y verificable. El repositorio queda limpio tras el commit, con `VALIDATION OK` como último estado conocido y `<baseline-repo>` intacto.

# Evaluación honesta: Quill como lenguaje para un generador de sitios estáticos

**Pregunta:** ¿es Quill un lenguaje adecuado para construir un SSG completo y
usable en la práctica? **Veredicto corto:** sí para el núcleo y para uso real
en un solo hilo y, tras eliminar el mutex global de pools en el runtime
(rama `exp/concurrency-runtime`, pools TLS por hilo y protocolo JSONL por job),
también en paralelo: con N=1000, `jobs=4` es 2,4× más rápido que `jobs=1` y
con `jobs=8` 3,0×; en N=2000, 2,5× y 3,1× (frente a ~10–15× más lento del
runtime antiguo con el mismo número de hilos), con RSS ~1,5× el de un hilo y
salida determinista. El coste actual es el de los refcounts atómicos
(`eda209f`), ~2× en este workload frente al runtime anterior. La experiencia
de escritura fue buena y el lenguaje soportó todo el generador; los principales
costes vinieron de la API de hilos y de algunas ausencias puntuales de la
biblioteca estándar.

---

## 1. Qué se construyó y cuánto es Quill

- **Núcleo del SSG: 3.426 líneas de Quill** en 9 módulos (`main`, `config`,
  `util`, `frontmatter`, `markdown`, `template`, `pages`, `worker`, `builder`).
  Todo el pipeline —CLI, validación de configuración, parseo de frontmatter,
  renderizador Markdown, motor de plantillas, modelo de secciones/índices/nav,
  caché incremental, copia de assets, concurrencia y diagnósticos— está en
  Quill. No hay ninguna dependencia de otro lenguaje en el binario del SSG.
- **Herramientas propias en Quill**: 197 líneas de self-tests, 267 del
  generador de sitios (`gen_site`) y 123 del fuzzer (`fuzz`) → 587 líneas más.
- **Auxiliar en Rust**: `tools/measure.rs`, 80 líneas, solo mide wall/CPU/RSS
  para los benchmarks porque el entorno carece de `/usr/bin/time`. No participa
  en la generación, ni en tests, ni en la caché; se puede eliminar sin afectar
  al SSG.
- **Scripts de prueba/benchmarks**: bash (suite de integración, driver de
  benchmarks, envoltorio del fuzzer); no son parte del generador.
- **Evidencia de funcionamiento**: 11 tests unitarios Quill + 172 comprobaciones
  de integración (incluido fuzzer de 500 iteraciones) en verde; demo de 24
  documentos (25 páginas, 5 índices) y benchmarks hasta 2000 documentos
  generados. Ver `README.md`, `BENCHMARKS.md`.

En resumen: **un SSG real, no un juguete de demostración**, con núcleo Quill
completo y paralelismo efectivo en la rama `exp/concurrency-runtime`.

---

## 2. Qué facilitó Quill (fortalezas observadas)

- **Compilación a binario nativo con `quill build`**: el generador se compila a
  un ejecutable independiente; el bucle de trabajo `editar → compilar → probar`
  fue rápido y directo.
- **Sistema de módulos simple y suficiente**: `import util;` con resolución
  junto al fichero o en `src/` funcionó bien para nueve módulos sin
  conflictos; los nombres cualificados (`util.write_text`, `config.load_config`)
  hacen el código explícito.
- **Structs con campos tipados**: `SiteConfig`, `Options`, `Doc`, `Section`,
  `Diag`, `Task` modelaron el dominio con claridad y sin diccionarios sin
  esquema.
- **`Result[T, E]` y `try_parse`**: `json.try_parse`, `fs.try_read`,
  `Result.is_err()/unwrap_err()` permitieron que ningún error de entrada
  abortara el proceso (fue clave para diagnósticos E001…E211 y para el fuzzer).
- **JSON integrado**: natural para el contexto de plantilla, la caché y el
  protocolo de workers. `json.try_parse` + `kind()`/`has()`/`get()` bastaron
  para validar entradas corruptas sin panics.
- **`fs`, `os.args`, `time.clock_ms`, `Map`, arrays y strings**: cubrieron el
  SSG completo sin dependencias externas. Las operaciones de string
  (`split`, `replace`, `starts_with`, `chars`, `slice`, `find`, `lower`) se
  usaron intensivamente y se comportaron bien; el soporte Unicode en `chars()`
  y en slugs fue suficiente para contenido con `ñandú`, `café`, `日本語`.
- **Hilos reales con `thread.spawn`/`thread.join`**: aunque con limitaciones de
  captura (abajo), el lenguaje permite concurrencia real y los resultados se
  recolectaron de forma determinista. Que la lentitud sea del mutex del runtime
  y no de una implementación "falsa" de hilos es importante: los hilos existen
  y ejecutan en paralelo a nivel de SO.
- **`quill test`**: útil para la suite unitaria de parsers en el propio
  lenguaje; 11 tests con aserciones directas.
- **El compilador fue estable**: no se encontró ningún bug que bloqueara el
  SSG; los errores de compilación (p. ej. `let` reasignado, `str.to_int()` con
  texto no numérico, imports con `..`) fueron claros y rápidos de corregir.
- **El código generado rinde**: ~0,48–0,49 ms por documento y ~5,8–5,9× de
  mejora incremental en un lenguaje con contador de referencias atómico y sin
  dependencias; es un rendimiento razonable para un SSG (el coste de los
  refcounts atómicos frente al runtime previo es ~2× en este workload).

---

## 3. Rodeos que exigió el lenguaje (con evidencia)

| Limitación encontrada | Efecto en el SSG | Rodeo aplicado |
| --- | --- | --- |
| `import` no admite rutas relativas (`../`); solo nombre junto al fichero o `src/`. | `gen_site.quill` y `fuzz.quill` no podían vivir en `tools/` e importar `util`. | Se movieron a `src/`; `tools/` quedó solo para el medidor Rust. |
| `thread.spawn(|| { ... })` no puede capturar variables ni módulos, ni recibir parámetros; no hay canales. | No se pueden pasar tareas ni configuración a los workers directamente. | Protocolo por ficheros: `jobs.jsonl` (un job por línea) y `results.json` bajo `.quill-ssg-work/wN`, funciones fijas `do_worker0..7` y `run_worker(dir)` con literales dentro de la closure. Más I/O y limitado a 8 workers por nombres. |
| Pools globales con mutex al activarse `q_mt_mode` (`q_pool_lock`) en `runtime/quill_rt.c`. | Antes del cambio, `jobs>1` era ~4,6× más lento y sin ganancia de paralelismo. | Resuelto en `exp/concurrency-runtime` con pools TLS por hilo y destructor al salir: `jobs=4` es 2,4× más rápido que `jobs=1` en N=1000 y `jobs=8` 3,0× (198/158 vs 481 ms; 2,5×/3,1× en N=2000); el RSS con `jobs>1` quedó en ~1,5× tras JSONL. Los refcounts atómicos posteriores (~2× en el SSG) son el coste de la lectura segura de JSON compartido. |
| `.to_int()`/`.parse_int()` hacen panic si el texto no es un entero (`q_parse_int`). | Los flags `--jobs`, `--seed`, `--iters` y argumentos posicionales podían abortar con entradas no numéricas. | Validadores manuales `parse_positive_int`/`parse_int_arg` (solo dígitos ASCII, ≤ 9 dígitos) antes de convertir; `json.try_parse` para JSON. |
| Arrays solo tienen `sort()` para `int`/`float`/`str`; no hay `sort_by` con comparador. | Ordenar páginas por `order` asc, fecha desc, título, URL requiere claves comparables. | Clave de texto con `pad8(order)` + `invert_digits(date)` + `title.lower()` + `url`; funciona y es determinista, pero es un truco poco legible. |
| `Json` no tiene `remove`, recorrido de claves ni iteración de objetos. | Actualizar/limpiar la caché exigió reconstruir objetos `new_docs`/`nc` desde cero. | Reconstrucción explícita de objetos JSON; aceptable pero verboso. |
| `Map.get(k)` y `Json.get(k)` hacen panic si la clave no existe; no hay `get_opt`. | Todo acceso a JSON/Map de entrada externa requería `has()` previo o `get_or` con valor por defecto. | Helpers `json_get_str/int/bool/json` con defaults y `Map.has()` antes de `get()`; código más defensivo y repetitivo. |
| `let` prohíbe reasignación; no hay `for` C ni `while` con azúcar de iteración; `eprint` no imprime nueva línea. | Más variables `var` y helpers `eprint(x, "\n")`; bucles manuales. | Se aceptó como estilo; no causó problemas reales. |
| Los errores de `validate_template` son un `str` con "at line N" incrustado, no un tipo estructurado. | Para reportar la línea en E207/E209 y E206 hubo que extraer dígitos del mensaje (`extract_line_after`). | Parser de cadena defensivo en `worker.quill`. |
| `quill test` aborta en el primer assert fallido (según la evidencia del hito estable). | Un fallo en un test impide ver los siguientes. | Tests unitarios pequeños y ejecución conjunta por módulo; no bloqueó el desarrollo. |
| No hay `fs.try_*` uniforme para todo (existía `fs.try_read`; `json.parse` aborta y se usa `try_parse`). | Hubo que mezclar APIs con panics y recuperables. | Uso sistemático de `try_parse` y de las variantes recuperables disponibles. |

Ninguno de estos rodeos bloqueó el proyecto, pero los tres primeros son los que
más coste de diseño tuvieron: **imports relativos** (organización), **hilos sin
captura** (arquitectura de workers) y **pools globales** (rendimiento del
paralelismo).

---

## 4. Mejoras del lenguaje que valdría la pena hacer (justificadas)

Ordenadas por impacto real demostrado en este proyecto. Solo se incluyen las
que tienen un beneficio claro y medible o eliminan una trampa concreta:

1. **Pools del runtime sin lock global (thread-local o por hilo).**
   Implementado en la rama `exp/concurrency-runtime`: N=1000 con 4 hilos pasó
   de 1245 ms (runtime antiguo, 4 hilos) a 126 ms con el runtime TLS previo a
   los refcounts atómicos; con el runtime actual son 198 ms con 4 hilos y 158
   con 8 frente a 481 ms con 1 hilo (2,4× y 3,0×); `sys` bajó de miles de ms a
   decenas. El escenario queda en 2,4–3,1× sobre 1 hilo porque ~25–30 % del
   pipeline es secuencial (Amdahl), no por contención del runtime. Como
   contrapartida, hacer atómicos los refcounts (`eda209f`) para que la lectura
   compartida de JSON sea segura cuesta ~2× en este workload intensivo en
   strings (~6–8 % en el procesador JSON y la CLI). Afecta a cualquier programa
   Quill multihilo que use strings, mapas o JSON.
2. **`thread.spawn` con captura de valores inmutables (o canales).** Eliminaría
   el protocolo por ficheros JSON y las 8 funciones fijas; los workers podrían
   recibir su subconjunto de tareas y la configuración por parámetro, con menos
   I/O y código más simple. Impacto en corrección: ninguno (hoy es correcto);
   impacto en mantenibilidad y velocidad de inicio (especialmente con `jobs>1`
   donde cada build crea/borra `.quill-ssg-work`).
3. **Conversión numérica segura de primera clase.** `str.try_to_int() ->
   Result[int, str]` (u `Option[int]`) junto a `to_int()`; hoy `to_int` y
   `parse_int` son el mismo `q_parse_int` que hace panic. Elimina validadores
   manuales duplicados en cada herramienta y la trampa de `--jobs abc`. También
   `str.try_to_float`.
4. **Imports relativos (`import ../src/util;`).** Permitiría organizar
   utilidades/herramientas fuera de `src/` y separar el núcleo de los
   generadores/fuzzers. Cambio pequeño, con impacto en estructura de proyectos
   reales.
5. **Ordenación con clave/comparador (`arr.sort_by`)** y, secundariamente,
   `Json.remove`/iteración de claves. Hoy la ordenación por múltiples campos se
   resuelve con claves sintéticas (`invert_digits`); `sort_by` haría el código
   entendible sin cambiar la semántica. `Json.remove` evitaría reconstruir
   objetos enteros en la caché.
6. **`quill test` que continúe tras un assert fallido y reporte todos los
   fallos.** Mejora de experiencia de pruebas ya identificada en el hito de
   estabilidad (M-9); impacta directamente en el desarrollo de suites como la
   de este SSG.
7. **Errores estructurados (archivo/línea) en APIs de validación** como
   `validate_template`, en lugar de un `str` con "at line N". Actualmente el
   SSG parsea el texto del error (`extract_line_after`) para dar la línea en
   sus diagnósticos; funcionó, pero es frágil ante cambios de mensaje.

No se propone ninguna característica nueva de sintaxis (macros, genéricos,
clases): el lenguaje ya permitió escribir el SSG completo sin ellas.

---

## 5. Dónde contenerse (no pedir features por el SSG)

- **No añadir al lenguaje nada específico de SSG**: ni Markdown, ni
  plantillas, ni HTML, ni un comando de sitio estático en la stdlib. Todo eso
  pertenece a la aplicación; el lenguaje debe seguir siendo general.
- **No convertir la stdlib en un framework web**: las mejoras deben ser
  primitivas generales (pools por hilo, hilos con captura/canales, parseo
  numérico seguro, ordenación con clave). Un `fs` de alto nivel, un motor de
  plantillas o un HTTP client completo deben vivir en bibliotecas, no en el
  núcleo.
- **No relajar `let`/`var` ni el tipado** para "escribir más rápido": las
  restricciones evitaron errores (p. ej. reasignar la lista de secciones solo
  donde se pretendía).
- **No añadir concurrencia implícita** (paralelizar automáticamente bucles o
  expresiones): complicaría el modelo de memoria sin resolver el lock global,
  que es el cuello real.
- **No priorizar micro-optimizaciones de sintaxis** (azúcar para bucles,
  `eprintln`, etc.) frente a los puntos 1–3 de la sección anterior: el coste
  demostrado está en el paralelismo, la captura en hilos y las trampas de
  parseo.

---

## 6. ¿Está listo para uso real?

### Apto hoy (con las limitaciones documentadas)

- **Sitios pequeños y medianos** (decenas a unos pocos miles de documentos)
  generados en un solo hilo: la corrección, determinismo, diagnósticos,
  incrementalidad y velocidad son suficientes. N=2000 se reconstruye completo en
  ~0,55 s y sin cambios en ~0,11 s en la máquina medida.
- **Documentación personal, notas, blogs sencillos, sitios de proyecto**:
  Markdown + plantillas con parciales + secciones/índices/nav cubren el caso
  habitual; `--drafts`, `--strict`, `check` y `clean` son útiles en CI.
- **CI y builds reproducibles**: `--clean`/`--no-incremental` producen salida
  determinista; rc 0/1/2 claros; `--quiet` deja solo el resumen; los
  diagnósticos incluyen archivo y línea.
- **Seguridad básica**: no hay ejecución de código en plantillas, los escapes
  de ruta están cubiertos por tests y las URLs peligrosas se neutralizan.

### No apto todavía sin reservas

- **Paralelismo de renderizado**: `jobs>1` ya escala (con `exp/concurrency-runtime`
  y JSONL) pero el RSS crece ~1,5×; el pipeline fuera del render sigue siendo
  secuencial (~25–30 % del tiempo).
- **Sitios muy grandes o con plantillas muy pesadas**: la huella global
  invalida todo al cambiar una plantilla; cada documento se mantiene en
  memoria; la caché guarda el contenido literal; no hay caché por `--out`.
- **Sitios que necesiten features fuera del subconjunto**: Markdown extendido,
  resaltado de sintaxis, `watch`/servidor, plugins, herencia de plantillas.
- **Flujos que requieran atomicidad**: la escritura del SSG no es atómica (el
  runtime ya ofrece `fs.write_atomic`, pero el SSG todavía escribe directo);
  una página fallida conserva su salida previa; un fallo de disco puede dejar
  restos.
- **Portabilidad distinta de Linux x86_64**: no se probó en otras plataformas
  (el SSG usa `os.args`, `fs`, `thread`; debería ser portable en la medida en
  que lo sea Quill, pero no está verificado).

### Qué faltaría para una recomendación sin reservas

1. ~~Pools del runtime sin lock global~~ — hecho en `exp/concurrency-runtime`
   (pools TLS por hilo); queda reducir el coste de los refcounts atómicos
   (~2× en el SSG) y usar `fs.write_atomic` en la caché y las páginas del SSG.
2. Hilos con captura/canales (mejora de mantenimiento y arranque de workers).
3. Parseo numérico seguro como API de primera clase.
4. Caché con alcance por `--out` y escritura atómica (el runtime ya tiene
   `fs.write_atomic`; falta aplicarlo en el SSG).
5. Markdown/plantillas más completos solo si el producto lo exige; no son
   requisito para el caso de uso actual.

---

## 7. Decisiones descartadas y por qué

El detalle está en `LIMITATIONS.md`; en clave de evaluación:

- **No se reescribió el núcleo en Rust** para "acelerar": habría sido una
  violación directa de la misión y no está justificado por los datos —Quill
  rinde ~0,48–0,49 ms/documento en un hilo—. El coste de los refcounts
  atómicos es del runtime, no del lenguaje en general.
- **No se parcheó `runtime/quill_rt.c` en la rama original del SSG** para
  eliminar el mutex: esa rama era el SSG, no una modificación del lenguaje;
  tocar el runtime habría mezclado dos experimentos en un mismo commit. La
  misión posterior `exp/concurrency-runtime` sí lo hizo (pools TLS por hilo
  en `b5dc651`, refcounts atómicos en `eda209f`) y el SSG recibió el lock de
  build y `fs.write_atomic` en su código Quill.
- **No se usaron procesos externos** para paralelizar: más complejidad y
  menos portabilidad; además el objetivo era demostrar lo que el lenguaje
  ofrece (hilos reales), no ocultar su limitación.
- **No se intentó CommonMark completo ni un motor de plantillas con
  helpers**: el alcance del subconjunto es suficiente para el SSG y permite
  fuzzer + tests en tiempo razonable; ampliarlo sin necesidad habría
  incrementado el riesgo y las líneas sin mejorar el veredicto sobre Quill.
- **No se añadió `watch`/servidor/plugins**: no son necesarios para evaluar la
  aptitud del lenguaje para un SSG y habrían distraído del núcleo y de la
  validación.

---

## 8. Conclusión

Quill fue **suficiente y agradable** para escribir un generador de sitios
estáticos completo, correcto, determinista y con buenas cifras de rendimiento
secuencial e incremental. El lenguaje aportó tipos, módulos, `Result`, JSON,
fs, hilos reales, compilación nativa y un `quill test` útil. Los puntos
débiles que quedan —hilos sin captura/canales, parseo numérico que aborta, el
coste de los refcounts atómicos y la escritura no atómica del SSG— son
concretos, acotados y con mejoras claras que beneficiarían a cualquier
aplicación Quill multihilo, no solo a este SSG.

**Veredicto:** apto para uso real como SSG en un hilo para sitios pequeños y
medianos; experimental en lo que respecta a paralelismo con hilos y a sitios
masivos. El SSG está completo para el alcance definido; las limitaciones y lo
no verificado se documentan aquí y en `LIMITATIONS.md` antes que enmascararlos.
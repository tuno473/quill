# Limitaciones conocidas y decisiones descartadas

Este documento enumera lo que `quill-ssg` **no** hace o hace con reservas,
verificado contra el código y las pruebas. La evaluación del lenguaje está en
[`EVALUATION.md`](EVALUATION.md).

---

## 1. Rendimiento y concurrencia

- **`jobs>1` ya escala, con un RSS ~1,5×.** El runtime de Quill usa pools
  por hilo (`runtime/quill_rt.c`, rama `exp/concurrency-runtime`), así que la
  serialización global por mutex de `QStr`/`QMap`/`QJson` desapareció, y los
  workers consumen `jobs.jsonl` job a job (sin retener el modelo completo).
  Con el binario actual (compilado por `bench.sh` con `-O2`) y N=1000:
  481 ms con 1 hilo, 305 ms con 2, 198 ms con 4 y 158 ms con 8; la salida
  sigue siendo determinista byte a byte. El pico de RSS con JSONL es
  ~16,7 MB → ~24,6–25,0 MB a N=1000 (~1,5×; antes del cambio era ~56 MB,
  ~3×), y ~46,3–47,5 MB a N=2000. El ~25–30 % secuencial del pipeline limita
  el speedup a ~2,4–3,1×. `jobs` sigue valiendo 1 por defecto; para builds
  grandes se recomienda `--jobs 4` u 8. Detalles en
  [`docs/CONCURRENCY_AUDIT_REPORT.md`](../../docs/CONCURRENCY_AUDIT_REPORT.md).
- **Coste de los refcounts atómicos.** `QStr/QArr/QMap/QJson` usan `q_rc_*`
  atómicos (`eda209f`) para que la lectura compartida de JSON sea segura. En
  una A/B del mismo C generado (N=400, `jobs=1`), el runtime anterior tarda
  97 ms y el actual 191 ms (~2× en este workload intensivo en strings; ~6–8 %
  en el procesador JSON y la CLI). Es el intercambio deliberado por corrección;
  reducir ese coste queda como trabajo futuro.
- **Builds concurrentes serializados.** Dos builds del mismo proyecto se
  serializan con el lock de directorio `.quill-ssg-work.lock` en la **raíz del
  proyecto** (mismo directorio base que la salida, adquirido con `fs.mkdir`);
  así `build` y `clean` lanzados desde directorios distintos también se
  serializan. El segundo espera hasta 120 s. Si el lock es viejo (> 120 s) se
  reporta E100 en vez de esperar indefinidamente. Un proceso que muera sin
  liberar el lock deja ese error hasta que el directorio se borre.
- **No hay paralelismo de I/O ni de copia de estáticos**: solo el render de
  tareas se reparte; el resto del pipeline (lectura, parseo de frontmatter,
  índices, assets, caché) es secuencial.
- **Reparto basado en tamaño del cuerpo**, no en coste real de plantilla ni de
  Markdown; un sitio con plantillas muy dispares puede desbalancearse.
- **Sin cancelación ni timeouts**: una tarea lenta bloquea el build; si un
  worker muere abruptamente (panic), el proceso lo reporta o termina según el
  caso, pero no hay recuperación parcial diseñada. Los ficheros de trabajo no
  se escriben de forma atómica.
- **Coste de la concurrencia cuando no hay trabajo**: con `jobs>1` y pocas
  tareas se crean directorios/ficheros y se lanzan hilos aunque el trabajo sea
  mínimo (p. ej. `basic` con 6 páginas pasa de 2 ms a 5–9 ms).
- Los benchmarks son de **una sola ejecución** por escenario (sin repeticiones
  ni intervalos de confianza) y usan un sitio sintético (`gen_site`), no sitios
  reales con imágenes/configuraciones variadas. Ver `BENCHMARKS.md`.

---

## 2. Incrementalidad y caché

- **Una sola caché por proyecto**: no está separada por `--out`. Si se alterna
  `--out dist-a` y `--out dist-b` con incrementalidad activada, la segunda
  ejecución reinterpreta `outputs` de la caché contra el otro directorio: las
  salidas ya no esperadas pueden borrarse o no encontrarse y los documentos
  pueden considerarse "unchanged" aunque en el nuevo directorio no existan (en
  ese caso sí se rehacen porque se comprueba que la salida exista, pero la
  lista de obsoletos queda incorrecta). Recomendación: usar `--no-incremental`
  o borrar `.quill-ssg` al alternar destinos.
- **Granularidad gruesa**: cambiar **cualquier** plantilla, parcial o
  configuración reconstruye todos los documentos. No hay invalidación por
  parcial ni por sección. Cambiar un documento reconstruye ese documento y
  todos los índices (que siempre se regeneran), pero ningún otro documento,
  aunque su navegación o listado cambie (los índices y `nav` se recalculan
  siempre en memoria y los índices se reescriben).
- **Los estáticos no son incrementales**: se copian en cada build.
- **Salidas obsoletas sin caché**: si no hay caché previa (primer build,
  `--no-incremental`, `--clean`, caché corrupta), no se borra ninguna salida
  antigua que ya no se espera. Quedan ficheros huérfanos en `output_dir`.
- **Página fallida conserva salida previa**: si una página que antes se generó
  correctamente falla ahora, su HTML anterior permanece en disco. El rc es 1 y
  la página se reporta, pero el árbol de salida no es "todo o nada".
- **Caché no atómica**: la escritura es directa; una interrupción puede dejarla
  corrupta (se detecta como W202 y se reinicia, con fallo en `--strict`). El
  runtime ya ofrece `fs.write_atomic` (temporal + fsync + rename/_commit), pero
  el SSG aún no lo usa en la caché ni en las páginas.
- **La caché guarda el contenido literal** de cada `.md`: para sitios con
  documentos muy grandes el fichero de caché crece proporcionalmente (más
  memoria y I/O). En N=2000 el RSS del build incremental es ~21–42 MB.
- `check` no usa ni escribe la caché y no renderiza plantillas con contenido,
  por lo que no detecta errores de render condicional (E207) ni problemas de
  salida; para eso hay que ejecutar `build`.

---

## 3. Markdown

Subconjunto deliberado; no es CommonMark completo. No soporta:

- encabezados Setext (`Título\n===`), enlaces de referencia `[texto][id]` y
  sus definiciones, listas de tareas (`- [ ]`), definiciones/notas al pie,
  tablas sin fila de separación, bloque indentado de 4 espacios como código;
- HTML inline: las etiquetas dentro de un párrafo **se escapan**; solo las
  líneas que empiezan por etiqueta se emiten crudas (bloque). Esto difiere de
  CommonMark, donde el HTML inline se permite;
- anidamiento complejo de listas/citas más allá de la indentación de 2 espacios
  que reconoce el renderizador; listas perezosas con múltiples niveles
  irregulares pueden no coincidir con otros renderizadores;
- resaltado de sintaxis en el código cercado (solo añade `class`), numeración
  de líneas, ecuaciones, diagramas, admoniciones, etc.;
- escapado de entidades con nombre más allá de las que genera el renderizador;
  no se decodifican entidades HTML en el texto de entrada;
- límite de recursión inline 16: estructuras más profundas se aplanan a texto.

Además:

- `excerpt`/`plain_text` son heurísticas: no eliminan HTML crudo, dejan
  `texto(url)` en enlaces, y el corte a 180 caracteres se hace por caracteres
  Unicode, no por palabras.
- `first_heading` solo busca un `#` H1 fuera de bloques de código cercados; un
  documento que empiece con HTML o Setext necesita `title` en frontmatter.
- La recursión Markdown (bloques anidados) está limitada a 64 niveles; más
  profundidad devuelve el error `markdown nesting too deep`.
- Un fence sin cerrar es error E206 (no se "cierra" implícitamente al final).
- Las tablas usan `align="..."` en celdas en lugar de `style`/clases.

---

## 4. Plantillas

- Lenguaje de expresiones mínimo: solo rutas con puntos y `../`; sin
  operadores (`==`, `&&`, `!`), sin literales, sin llamadas a funciones, sin
  filtros/helpers (`default`, `date`, `json`...), sin comparaciones en `#if`.
- `#each` itera arrays; no hay iteración sobre mapas ni `#each` con clave/valor.
  `#with`, `#if`/`#unless`, parciales y comentarios son las únicas estructuras.
- Valores ausentes o con tipo incorrecto renderizan vacío; no hay error por
  variable inexistente, lo que puede ocultar erratas (la validación `check` no
  conoce el contexto real).
- Sin herencia de plantillas (`extends`/bloques sobrescribibles); se emula con
  parciales.
- Los parciales se resuelven por nombre dentro de `templates_dir`, sin
  parámetros ni ámbito propio; `../` sube contexto pero no cambia el contexto
  al que se aplica el parcial de forma aislada.
- La validación sintáctica (`check` y prebuild) usa un contexto vacío: un
  parcial roto incluido solo dentro de una rama condicional que no se ejecuta
  nunca no se detectará; uno que se ejecute falla como E207 en render.
- Profundidad máxima 64 (error). No hay límite de tamaño de plantilla más allá
  de la memoria.
- La interpolación segura solo escapa `& < > " '`; el contexto HTML (atributos
  sin comillas, JS embebido) queda bajo responsabilidad de la plantilla.

---

## 5. Contenido, URLs y secciones

- Solo `.md`; no hay soporte para `.markdown`, MDX, HTML como fuente ni
  extractos separados.
- **Un documento = un fichero**; no hay colecciones tipo data/csv/json como
  contenido.
- Frontmatter con subconjunto YAML: `clave: valor` por línea, sin anidamiento,
  sin listas de objetos, sin multilínea (`|`, `>`), sin comentarios al final de
  la línea (se tratan como parte del valor), sin escape de comillas internas.
  Los valores de `date` son cadenas libres, sin validación de formato.
- `order: 0` se trata como "sin orden" (al final), no como primer elemento.
- No se resuelven fechas ausentes para ordenar; las páginas sin fecha van al
  final dentro de su bloque de `order`.
- El slug por defecto se deriva del nombre del fichero; renombrar un fichero
  cambia su URL y deja obsoleta la salida anterior (que se borra solo si hay
  caché). No hay redirecciones ni alias.
- Los ficheros y directorios ocultos se ignoran en contenido (no así en
  estáticos, que se copian tal cual).
- Las secciones son planas por directorio: no hay secciones anidadas con
  página de índice propia más allá de que cada directorio con documentos tenga
  su índice; los títulos de sección se buscan por ruta de directorio completa
  en `section_titles`.
- `pretty_urls: false` cambia URLs y salidas de páginas, pero no genera
  redirecciones entre ambos modos.
- No hay soporte para `base_url` distinto de `/` en la generación de enlaces:
  `base_url` se expone en `site.base_url` pero el SSG no prefija las URLs que
  producen la navegación, los índices ni los enlaces Markdown.

---

## 6. CLI y configuración

- Comandos limitados a `build`, `check`, `clean`, `version`, `help`. No hay
  `watch`, servidor de desarrollo, `serve`, `deploy`, `new`, plugins, temas ni
  hooks.
- Configuración solo en JSON (sin YAML/TOML), un único fichero; sin variables
  de entorno ni perfiles.
- `--out` debe ser relativo al root de la configuración; no se permiten rutas
  absolutas para la salida.
- Sin opción para limitar/ajustar la caché (`--cache-dir`, `--cache=false` no
  existen; se usan `--no-incremental` o borrar `.quill-ssg`).
- `--quiet` suprime warnings en pantalla, pero `--strict --quiet` puede fallar
  (rc 1) por warnings no mostrados; el resumen indica el recuento de warnings.
- Los mensajes de error de CLI no llevan código `E###` (solo los de
  configuración/construcción); los detalles de parseo JSON provienen del
  runtime.
- `--jobs` acepta solo enteros 1–8; no se validan números con signos o
  espacios raros (se rechazan).
- No hay `--version` con más detalle (solo `quill-ssg 0.1.0`).

---

## 7. Límites numéricos y de recursos

| Límite | Valor | Dónde |
| --- | --- | --- |
| Profundidad de directorios (walk) | 32 | `util.walk_files_rec` (E200) |
| Anidamiento de plantillas/parciales | 64 | `template.quill` (E209/E207) |
| Recursión inline Markdown | 16 | `markdown.render_inline_depth` |
| Workers | 1–8 | `config.max_jobs` (E001/CLI) |
| Dígitos en flags numéricos | ≤ 9 | `parse_positive_int` / `parse_int_arg` |
| Profundidad JSON (entradas y salidas) | 400 (runtime) | `Q_JSON_MAX_DEPTH` en `runtime/quill_rt.c` |
| Profundidad Markdown (bloques) | 64 | `markdown.render_blocks` |
| Extracto | 180 caracteres | `pages.build_pages` → `markdown.excerpt` |

Otros recursos: no hay límite explícito de tamaño de documento, número de
páginas ni de assets; todo se carga en memoria por build (el contenido de cada
documento se mantiene en `Doc.raw`/`body` y los jobs de render incluyen el
cuerpo), por lo que sitios de decenas de miles de documentos grandes pueden
consumir mucha RAM. El fuzzer/benchmarks cubren hasta 1000 párrafos en un
documento y una línea de ~20k caracteres, no documentos de cientos de MB.

---

## 8. Otras limitaciones observadas

- **Escritura no atómica**: tanto las páginas como la caché se escriben
  directamente; un fallo a mitad de escritura deja un fichero parcial. El
  runtime ya expone `fs.write_atomic` (temporal en el mismo directorio + fsync
  + rename/_commit), pero el SSG todavía no lo aplica a páginas ni caché.
- **Borrado no atómico**: las salidas obsoletas se borran una a una; un fallo
  intermedio deja un estado mezclado y emite W211.
- **Diagnósticos sin span de columna**: solo archivo y línea (a veces 0 o 1
  cuando no aplica). Para errores de plantilla la línea reportada es la de la
  plantilla, no la del Markdown.
- **`gen_site` no escapa el título** para JSON: rechaza comillas y barras
  invertidas en `--title`, pero no otros caracteres de control.
- **`fuzz.quill`** no cubre el pipeline completo de build (I/O, plantillas con
  parciales reales, frontmatter con ficheros, concurrencia); es un fuzzer de
  los tres parsers principales con semilla determinista. En el caso de
  plantillas usa un contexto fijo con `items: []` para evitar expansión
  exponencial de `#each`.
- **El binario depende del runtime generado**: usa las funciones estándar de
  Quill (`fs`, `os`, `json`, `time`, `thread`); no hay un binario estático
  independiente más allá de lo que produce `quill build`.
- **Falta de pruebas de propiedad formales**: los tests son de integración y
  aserciones; el fuzzer busca panics, no correcciones semánticas contra un
  oráculo CommonMark.

---

## 9. Decisiones descartadas (resumen)

| Idea | Por qué se descartó |
| --- | --- |
| Escribir el núcleo en Rust y usar Quill solo como CLI | Contradice la misión; además Quill demostró ser suficiente para el núcleo completo. |
| Workers como procesos externos (`fork`/`exec`) | Más complejidad, portabilidad y sobrecarga; los hilos de Quill ya son reales, deterministas y escalan con pools TLS. Además `thread.spawn` no captura variables ni hay canales, lo que complica el paso de datos. |
| Modificar `runtime/quill_rt.c` para quitar el mutex global | Se hizo en la rama `exp/concurrency-runtime`: pools TLS por hilo con destructor al salir (`b5dc651`) y después refcounts atómicos (`eda209f`); ver `docs/CONCURRENCY_RUNTIME_REPORT.md` y `docs/ECOSYSTEM_MATURITY_REPORT.md`. |
| Pasarse datos entre hilos con variables capturadas o canales propios en el SSG | `thread.spawn` no captura variables y no hay canales en la stdlib; el protocolo por ficheros JSON es suficiente y verificable. |
| Invalidación fina de caché por parcial/plantilla | Requiere grafo de dependencias y análisis de contexto; la huella global es correcta, barata de razonar y suficiente para el alcance. |
| Caché por `--out` | Se dejó fuera por tiempo/alcance; documentado como limitación con mitigación. |
| Markdown CommonMark completo y extensiones | El subconjunto elegido cubre el caso de uso y es auditable; CommonMark completo es un proyecto en sí. |
| Motor de plantillas tipo Handlebars con helpers | Se priorizó un núcleo pequeño y seguro; los helpers abren superficie de ejecución y pruebas. |
| Resaltado de sintaxis embebido | Añadiría dependencias o tablas de gramáticas grandes; se expone `language-...` para CSS/JS externo. |
| `watch`/servidor/plugins | No son necesarios para un SSG correcto y verificable; quedan fuera del hito. |
| `jobs` por defecto = CPUs | Aumenta ~1,5× el RSS en N=2000 y con sitios pequeños el coste de lanzar hilos no compensa; se mantiene 1 por defecto y se recomienda subirlo en builds grandes (ver `BENCHMARKS.md`). |
| Borrar `dist` por completo en cada build | Perdería la incrementalidad y el comportamiento ante errores; se prefiere borrado selectivo con `--clean`/`clean` explícitos. |

---

## 10. Qué se verificó y qué no

- **Verificado por pruebas**: 11 tests unitarios (`quill test
  ssg/src/selftest.quill`), 172 comprobaciones de integración
  (`ssg/scripts/test.sh`), fuzzer determinista de 500 iteraciones en la suite
  (y ejecuciones sueltas de 100–2000), determinismo byte a byte con 1 vs 4
  hilos, builds concurrentes del mismo proyecto serializados por lock con la
  misma salida que un build único, límites de profundidad/longitud, CLI y
  seguridad de rutas, y benchmarks completos de N=100..2000 (regenerables
  localmente con `./ssg/scripts/bench.sh`; raw output excluded from this
  public copy).
- **No verificado**: sitios reales de terceros, documentos de gran tamaño
  (centenares de MB), concurrencia con fallos de disco o señales, y ejecución
  en plataformas distintas de Linux x86_64. Las cifras de benchmarks son de
  una máquina y una ejecución.
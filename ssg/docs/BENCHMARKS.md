# Benchmarks de quill-ssg

Resultados y metodología de los benchmarks reproducibles del SSG. Los datos
crudos (una fila por ejecución, con resumen completo del build) se regeneran
localmente con `./ssg/scripts/bench.sh`; el TSV crudo (que incluye metadatos
del host) no se incluye en esta copia pública.

> **Resumen (2026-12-26T19:49:16Z):** el build completo escala de forma lineal
> con el número de documentos en un hilo (~0,49 ms/documento). La
> incrementalidad reduce el build sin cambios de 481 ms a 81 ms en N=1000
> (~5,9×) y de 973 ms a 167 ms en N=2000 (~5,8×). **Con el runtime de pools
> TLS por hilo y el protocolo JSONL por job, `jobs>1` acelera el render**: a
> N=1000, 481 ms con 1 hilo, 305 ms con 2, 198 ms con 4 y 158 ms con 8
> (2,4× y 3,0× sobre 1 hilo); a N=2000, 973 → 603/393/316 ms (1,6×, 2,5× y
> 3,1×). El pico de RSS con `jobs>1` queda en ~1,5× el de 1 hilo (~16,7 MB →
> ~24,6 MB), no ~3×. El resultado es determinista byte a byte con cualquier
> número de workers. `jobs=1` sigue siendo el valor por defecto; para builds
> grandes se recomienda `--jobs 4` u 8.
>
> **Nota de regresión (refcounts atómicos):** esta tabla se regeneró después
> de hacer atómicos los refcounts de `QStr/QArr/QMap/QJson` (`eda209f`),
> necesario para que los accesores públicos de JSON sean seguros en lectura
> concurrente. En una A/B del mismo C generado (N=400, `jobs=1`), el runtime
> anterior (`492a366`) tarda 97 ms y el actual 191 ms (~2× más lento) en este
> workload intensivo en strings; a `jobs=8` es 42 vs 62 ms. En el procesador
> JSON de `apps/bench` el coste medido es ~6–7 % y en la CLI ~8 %. Es un
> intercambio deliberado de rendimiento por corrección; reducir ese coste
> (p. ej. préstamos sin retain en accesos de solo lectura o refcounts no
> atómicos para nodos privados) queda como trabajo futuro.

---

## 1. Entorno y método

- **Fecha (UTC):** 2026-12-26T19:49:16Z.
- **Máquina:** Linux `7.3.5-2-cachyos` x86_64, 12 CPUs lógicas.
- **Binario:** `quill-ssg 0.1.0`, compilado por `ssg/scripts/bench.sh` con
  `./target/release/quill build ssg/src/main.quill` (modo por defecto,
  `-O2`, sin `--release`). El script recompila el binario en cada ejecución.
- **Medidor:** `ssg/tools/measure.rs` (Rust, sin dependencias), compilado con
  `rustc -O`. Ejecuta el binario del SSG como hijo y mide:
  - `wall_ms`: tiempo de reloj de pared alrededor de la espera del proceso
    (`Instant`),
  - `user_ms` / `sys_ms`: tiempo de CPU de usuario y de sistema del hijo
    (`getrusage(RUSAGE_CHILDREN)`),
  - `maxrss_kb`: pico de RSS del hijo en KiB (`ru_maxrss`),
  - `exit`: código de salida.
  Se usa este medidor porque el entorno no tiene `/usr/bin/time`. **Rust solo
  se emplea aquí como herramienta de medición independiente; no forma parte del
  SSG.**
- **Muestras:** una ejecución por escenario (sin calentamiento ni repeticiones);
  las cifras son orientativas y sirven para comparar órdenes de magnitud y
  tendencias entre configuraciones sobre la misma máquina.
- **Reproducción:** `./ssg/scripts/bench.sh` (compila `main`, `gen_site`,
  `fuzz` y el medidor; escribe TSV con cabeceras de entorno). Variables:
  `BENCH_SIZES="100 500 1000 2000"`, `BENCH_JOBS="1 2 4 8"`,
  `BENCH_OUT=ruta.tsv`, `BENCH_KEEP=1` (conserva el directorio temporal con los
  sitios generados). Los datos de este informe se generaron con
  `BENCH_OUT=ssg/docs/bench-results.tsv ./ssg/scripts/bench.sh`.

### Sitio de prueba

Generado con `gen_site <dir> N --seed 7 --force --title "Quill Demo"`:

- N documentos de contenido repartidos en 4 secciones: `blog` (2/5 de N),
  `guides` (3/10), `reference` (1/5, plantilla `reference.html`) y `notes`
  (resto; índice automático, sin `index.md`).
- 1 página raíz (`index.md`), `about.md`, índices explícitos de `blog` y
  `guides`, índices automáticos de `reference` y `notes` → **5 índices**.
- 1 borrador (`draft: true`) omitido por defecto.
- 1 asset estático (`style.css`).
- Plantillas con parciales (cabecera, nav, pie), condicionales, bucles, filtros
  de escape/raw, tablas, listas, citas, fences, enlaces, Unicode y etiquetas.
- Tamaño de cada documento: título, fecha, descripción, tags y cuerpo variable
  (uno de 6 estilos + fence ocasional).

Con N documentos, el build completo produce `N+1` páginas y 5 índices
(`N+6` ficheros HTML más el asset).

### Escenarios

| Escenario | Descripción |
| --- | --- |
| `full` | `build --no-incremental --jobs J` con `dist/` y caché borrados antes. |
| `inc-init` | Primer build incremental (`build --jobs J`, sin caché previa). |
| `inc-unchanged` | Segundo build seguido, sin cambios. |
| `inc-1doc` | Se añade una línea a `content/about.md` y se reconstruye. |
| `inc-template` | Se añade un comentario al parcial `footer.html` y se reconstruye. |
| `det-j1` / `det-j4` | Builds completos en `dist-det1` y `dist-det4`; se comparan con `diff -r`. |

---

## 2. Build completo (`full`)

Tiempo de pared (ms) y pico de RSS (MB, `maxrss_kb/1024`) por tamaño y workers:

Datos de una ejecución local con `./ssg/scripts/bench.sh` (binario actual,
runtime con refcounts atómicos y lock de build; raw output excluded from this
public copy).

| N docs | jobs | wall (ms) | RSS (MB) |
| ---: | ---: | ---: | ---: |
| 100 | 1 | 51 | 4,1 |
| 100 | 2 | 33 | 5,1 |
| 100 | 4 | 21 | 5,6 |
| 100 | 8 | **16** | 6,4 |
| 500 | 1 | 241 | 9,6 |
| 500 | 2 | 156 | 13,5 |
| 500 | 4 | 105 | 13,5 |
| 500 | 8 | **88** | 14,4 |
| 1000 | 1 | 481 | 16,7 |
| 1000 | 2 | 305 | 24,6 |
| 1000 | 4 | 198 | 24,5 |
| 1000 | 8 | **158** | 25,0 |
| 2000 | 1 | 973 | 30,5 |
| 2000 | 2 | 603 | 46,3 |
| 2000 | 4 | 393 | 46,3 |
| 2000 | 8 | **316** | 47,5 |

### Pico de RSS con `jobs>1` y protocolo JSONL

Antes del protocolo JSONL, el RSS a N=1000 era ~56 MB con 2, 4 u 8 workers
(~3,1× el de 1 hilo) y ~109 MB a N=2000. El análisis (ver
`docs/CONCURRENCY_AUDIT_REPORT.md`) mostró que ~79 % de ese exceso eran los
modelos JSON completos que cada worker parseaba y retenía durante todo el
render: `jobs.json` era un array con todos los jobs de la partición. Ahora
`builder` escribe `jobs.jsonl` (un job por línea) y el worker parsea, renderiza
y libera uno a uno. Resultado medido entonces: 57,3 → 26,0 MB (j2), 56,4 →
26,2 MB (j4) y 56,2 → 27,0 MB (j8), −55/−54/−52 % respectivamente (−52 % global).
Con el binario actual el RSS queda en 24,6 / 24,5 / 25,0 MB a N=1000 (~1,5× el
de 1 hilo) y 46,3–47,5 MB a N=2000. Los pools TLS del runtime (<5 % del exceso;
techo teórico ~1,03 MB/hilo) no son la causa dominante.

### Escalabilidad con `jobs=1`

| N docs | wall (ms) | Δ vs N=100 | ms/doc (aprox.) |
| ---: | ---: | ---: | ---: |
| 100 | 51 | 1,0× | 0,51 |
| 500 | 241 | 4,7× | 0,48 |
| 1000 | 481 | 9,4× | 0,48 |
| 2000 | 973 | 19,1× | 0,49 |

El crecimiento es **lineal** (20× documentos → 19,1× tiempo). El pico de RSS
también crece de forma aproximadamente lineal (~4,1 → 30,5 MB).

### Coste de CPU y sistema con hilos

Tiempo de usuario y de sistema (ms) para N=1000 y N=2000:

| N docs | jobs | user (ms) | sys (ms) | wall (ms) |
| ---: | ---: | ---: | ---: | ---: |
| 1000 | 1 | 459 | 20 | 481 |
| 1000 | 2 | 498 | 37 | 305 |
| 1000 | 4 | 510 | 47 | 198 |
| 1000 | 8 | 633 | 36 | 158 |
| 2000 | 1 | 907 | 63 | 973 |
| 2000 | 2 | 994 | 70 | 603 |
| 2000 | 4 | 1056 | 62 | 393 |
| 2000 | 8 | 1229 | 82 | 316 |

Con el runtime de pools TLS el tiempo de sistema con hilos es de decenas de ms
(antes miles). El tiempo de pared baja de 481 a 198 ms con 4 hilos en N=1000
(2,4×) y a 158 ms con 8 (3,0×); en N=2000, de 973 a 393 ms con 4 (2,5×) y a
316 ms con 8 (3,1×). El reparto por cuerpo deja fuera del render la lectura, el
frontmatter, los índices y la caché, así que el speedup no es lineal (fracción
secuencial aproximada ~25–30 %). El pico de RSS con `jobs>1` es ~1,5× el de 1
hilo con JSONL.

### Contexto histórico: por qué antes `jobs>1` era más lento

Hasta la rama `exp/concurrency-runtime`, `runtime/quill_rt.c` usaba pools
globales (`QStr`, `QMap`, `QJson`) con un mutex que se activaba al lanzar el
primer hilo (`q_mt_mode`/`q_pool_lock`). Eso serializaba todas las operaciones
sobre strings/mapas/JSON: con el runtime antiguo, N=1000 tardaba 280 ms con 1
hilo frente a 926 ms con 2, 1245 ms con 4 y 1708 ms con 8 (datos
`bench-before` de esta rama). El cambio a pools TLS por hilo con destructor al
salir eliminó la contención (ver `docs/CONCURRENCY_RUNTIME_REPORT.md`). El
protocolo de trabajos cambió después a JSONL para bajar el RSS. Los refcounts
atómicos posteriores aumentaron el tiempo absoluto de este workload (ver la
nota de regresión al inicio) sin cambiar el escalado relativo.

---

## 3. Construcción incremental

Comparación de tiempos de pared (ms) con `jobs=1`:

| N docs | full (`--no-incremental`) | inc-init | inc-unchanged | inc-1doc | inc-template |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 100 | 51 | 51 | **10** | 10 | 53 |
| 500 | 241 | 243 | **42** | 43 | 249 |
| 1000 | 481 | 484 | **81** | 83 | 498 |
| 2000 | 973 | 969 | **167** | 163 | 1002 |

Pico de RSS (MB) con `jobs=1`:

| N docs | inc-init | inc-unchanged | inc-1doc | inc-template |
| ---: | ---: | ---: | ---: | ---: |
| 100 | 4,2 | 3,4 | 3,5 | 4,4 |
| 500 | 10,6 | 6,9 | 6,9 | 11,5 |
| 1000 | 18,6 | 11,2 | 11,2 | 20,5 |
| 2000 | 34,6 | 20,0 | 20,0 | 38,5 |

Observaciones:

- **Primer build incremental (`inc-init`) ≈ build completo**: no hay caché y
  además se lee/escribe el JSON de caché. La diferencia (p. ej. 484 vs 481 ms)
  está dentro del ruido de una sola muestra.
- **Sin cambios**: el build omite los N documentos (solo regenera los 5
  índices, copia el asset y lee la caché). Mejora de **~5,9×** en N=1000
  (81 vs 481 ms) y **~5,8×** en N=2000 (167 vs 973 ms). El RSS baja de 30,5 a
  20,0 MB en N=2000 porque no se construyen los jobs de render ni se cargan los
  cuerpos en el pipeline de render (solo se parsea frontmatter y metadatos).
- **Un documento editado (`inc-1doc`)**: ~1 documento + 5 índices. Prácticamente
  igual que "sin cambios" (83 vs 81 ms en N=1000): el coste dominante es
  escanear y parsear los N documentos y regenerar índices, no renderizar uno.
- **Cambio de plantilla (`inc-template`)**: la huella global incluye todas las
  plantillas, así que se reconstruye todo; el tiempo coincide con el build
  completo (498 vs 481 ms en N=1000; 1002 vs 973 ms en N=2000). Es el
  comportamiento documentado, no un fallo.
- `--clean` y `--no-incremental` desactivan la caché; `inc-init` mide el coste
  de crear la caché en un árbol limpio.

### Incremental con `jobs=4` (referencia)

| N docs | inc-init | inc-unchanged | inc-1doc | inc-template |
| ---: | ---: | ---: | ---: | ---: |
| 100 | 21 | 8 | 9 | 23 |
| 500 | 103 | 36 | 37 | 106 |
| 1000 | 203 | 69 | 72 | 207 |
| 2000 | 414 | 136 | 145 | 414 |

Con pools TLS, `jobs=4` ya no penaliza el incremental: "sin cambios" tarda 69 ms
frente a 81 ms con 1 hilo en N=1000, y cuando hay que renderizar es ~2,4× más
rápido (203 vs 484 ms en `inc-init` de N=1000; 414 vs 969 ms en N=2000). El RSS
con 4 hilos sigue siendo mayor: ~47,2 MB en `inc-init` de N=2000 frente a
34,6 MB con 1 hilo (con JSONL; antes del cambio era ~107 MB).

---

## 4. Determinismo

Para cada tamaño se comparó `dist-det1` (build completo con `jobs=1`) y
`dist-det4` (`jobs=4`):

| N docs | `diff -r dist-det1 dist-det4` |
| ---: | --- |
| 100 | idénticos |
| 500 | idénticos |
| 1000 | idénticos |
| 2000 | idénticos |

Además, `ssg/scripts/test.sh` comprueba determinismo byte a byte con 60
documentos y `jobs=4` vs `jobs=1`, el incremental (mismos ficheros tras dos
builds) y builds concurrentes del mismo proyecto (serializados por lock)
producen la misma salida que un build único. El reparto por hilos no cambia ni
un byte de la salida.

---

## 5. Comparación "inicial vs mejoras"

| Aspecto | Línea base | Estado actual | Cambio |
| --- | --- | --- | --- |
| Build completo N=1000, 1 hilo | 288 ms / 18,0 MB | 481 ms / 16,7 MB | ~1,7× más lento por refcounts atómicos; RSS ligeramente menor |
| Build sin cambios N=1000 | 288 ms | 81 ms / 11,2 MB | **~5,9× más rápido que el full actual**, ~33 % menos RSS |
| Build con 1 doc editado N=1000 | 288 ms | 83 ms | **~5,8× más rápido que el full actual** |
| Build sin cambios N=2000 | 553 ms | 167 ms / 20,0 MB | **~5,8× más rápido que el full actual**, ~34 % menos RSS |
| Cambio de plantilla N=1000 | 288 ms | 498 ms | sin mejora (invalidación total deliberada) |
| Build completo N=1000 con 4 hilos | 1245 ms (runtime antiguo, 4 hilos) vs 280 ms (1 hilo) | 198 ms vs 481 ms (1 hilo) | **2,4× más rápido que 1 hilo**; 6,3× frente al runtime antiguo con 4 hilos |
| Build completo N=2000 con 4 hilos | 2721 ms (runtime antiguo, 4 hilos) vs 658 ms (1 hilo) | 393 ms vs 973 ms (1 hilo) | **2,5× más rápido que 1 hilo**; 6,9× frente al runtime antiguo con 4 hilos |
| RSS build completo N=1000 con 4 hilos | 56,4 MB | 24,5 MB | **−57 %** (JSONL + runtime actual) |
| Determinismo 1 vs 4 hilos | — | idénticos en todos los N | correcto |

Las mejoras con valor medible son la **incrementalidad** (≈5,8–5,9× en builds
sin cambios o con un documento tocado), la **eliminación del mutex global de
pools en el runtime** (rama `exp/concurrency-runtime`), que hace que `jobs>1`
escale de verdad (2,4–3,1× sobre `jobs=1`), el **protocolo JSONL**, que reduce
el pico de RSS paralelo ~52 % (de ~3× a ~1,5× sobre `jobs=1`), y el **lock de
build**, que serializa builds concurrentes del mismo proyecto sin corromper el
work dir. El coste actual es el de los refcounts atómicos (~2× en este workload
intensivo en strings; ~6–8 % en las apps JSON/CLI), necesario para que la
lectura/retain compartida de JSON sea segura. El speedup de `jobs>1` no es
lineal porque ~25–30 % del build es secuencial (Amdahl). El coste restante es un
RSS ~1,5× con `jobs>1`; por eso `jobs=1` sigue siendo el predeterminado.

---

## 6. Validez y amenazas

- **Una ejecución por escenario**: no hay repeticiones, mediana ni desviación;
  las diferencias de pocos ms (p. ej. `inc-init` vs `full`) no son
  significativas. Las diferencias de ~5× y ~2–3× sí son consistentes con el
  diseño y se reprodujeron en pruebas exploratorias previas.
- **Contenido sintético**: generado por `gen_site`, con documentos pequeños y
  homogéneos. Sitios con documentos muy grandes o plantillas costosas
  desplazarían el cuello de botella (y el reparto greedy por tamaño de cuerpo
  sería menos preciso).
- **Sistema**: máquina de 12 CPUs, sin carga controlada; el tiempo de reloj
  puede variar con la carga del sistema. Los tiempos de CPU (`user`/`sys`) y el
  RSS son más estables para comparar. La comparación con tablas anteriores de
  otra sesión debe hacerse con cautela: además del runtime, cambió el binario
  compilado; la A/B de la nota inicial controla esa variable recompilando el
  mismo `main.c` contra ambos runtimes.
- **Medida del RSS**: `ru_maxrss` es el pico del proceso hijo; en Linux se
  expresa en KiB. El cálculo en MB es KiB/1024.
- **Sin red, sin caché de disco del sistema**: los sitios se generan en un
  directorio temporal local (`<tmp>/ssg-bench.*`) y se borran al
  terminar (salvo `BENCH_KEEP=1`).
- **El medidor no altera el SSG**: es un proceso padre que espera y consulta
  `getrusage`; no inyecta código ni variables en el binario.

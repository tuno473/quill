# Arquitectura de quill-ssg

## 1. Principios

1. **Núcleo 100 % Quill.** Todo el generador (CLI, configuración, Markdown,
   plantillas, modelo de páginas, caché, concurrencia) está escrito en Quill.
   No hay binarios, scripts ni wrappers de otro lenguaje en el camino de
   construcción. La única pieza en Rust (`tools/measure.rs`) es un medidor
   externo de benchmarks que no forma parte del SSG.
2. **Núcleo en Quill, sin features ad hoc.** El SSG no añade features al
   lenguaje para su beneficio. La rama `exp/static-site` no tocaba el runtime;
   la misión posterior `exp/concurrency-runtime` sí lo hizo (pools TLS, rc
   atómicos, `fs.write_atomic`) por corrección general. Las limitaciones del
   SSG se documentan y se rodean en su código Quill.
3. **Determinismo por construcción.** Toda ordenación es explícita; los hilos
   no comparten estado mutable y los resultados se recolectan por id de tarea.
4. **Errores aislados por página.** Un documento roto no impide generar el
   resto; se acumulan diagnósticos con código, archivo y línea, y el build
   termina con rc 1.
5. **Salida segura.** Nada se escribe fuera del proyecto configurado, y las
   rutas derivadas de contenido se validan antes de usarse.

---

## 2. Mapa de módulos

```
ssg/src/
├── main.quill          (25)   Punto de entrada: parsea args, despacha a builder
├── config.quill       (307)   Options, SiteConfig, parseo de site.json, validación de rutas
├── util.quill         (371)   Diag, walk_files, remove_tree, escape HTML, JSON helpers, URLs
├── frontmatter.quill  (191)   Parseo de frontmatter → {meta, body, body_start_line, diags}
├── markdown.quill     (847)   Bloques + inline + plain_text/excerpt/first_heading
├── template.quill     (353)   Validación y render de plantillas (incluye parciales)
├── pages.quill        (453)   Doc, Section, ordenación, URLs, nav, índices
├── worker.quill       (125)   Render de un job (Markdown + plantilla + escritura)
├── builder.quill      (754)   build/check/clean, huella global, caché, tareas, hilos, diagnósticos
├── selftest.quill     (197)   11 pruebas unitarias (`quill test`)
├── gen_site.quill     (267)   Generador determinista de sitios demo/bench/problemas
└── fuzz.quill         (123)   Fuzzer determinista de parsers
```

Total núcleo: **3.426 líneas** en 9 módulos (`main`…`builder`). Quill resuelve
`import nombre;` buscando `nombre.quill` junto al fichero o en `src/`; por eso
`gen_site.quill` y `fuzz.quill` viven en `src/` (el parser no admite imports
relativos tipo `../`). Los módulos no tienen estado global mutable; el estado
fluye como parámetros y valores de retorno.

Dependencias entre módulos:

```
main → config, builder
builder → config, util, pages, worker, (json, os, fs, time)
pages → util, frontmatter, markdown, config
worker → util, markdown, template
markdown → util
template → util, json
frontmatter → util, json
config → util, json, os, fs
util → fs, os, json
```

---

## 3. Pipeline de `build`

```
cwd + --config
     │
     ▼
config.parse_options ──► error CLI (rc 2)
     │
     ▼
config.load_config (site.json) ──► E001 (rc 2)
     │
     ▼
validate_output (--out) ──► E100 (rc 2)
     │
     ├──► --clean: remove_tree(out_abs); inc = false
     │
     ▼
pages.build_pages(cfg, opt)
   ├─ walk_files(content_dir) (ocultos y no-.md ignorados)
   ├─ leer + parse_frontmatter (E200/E201/E202)
   ├─ draft sin --drafts → skipped_drafts
   ├─ slug/URL/output (E204/E205); plantilla (E208)
   ├─ secciones, índices, orden de páginas, títulos, nav, excerpt
   └─ PagesResult {docs, sections, nav, diags, skipped_drafts}
     │
     ▼
validate_templates(cfg, pr) ──► E208/E209 (registra plantillas rotas)
     │
     ▼
load_cache(cfg) ──► W202 si ilegible/corrupta; si no, fresh_cache()
     │
     ▼
templates_bundle + site ctx + nav + sections ──► global_str
     │
     ▼
expected = salidas de docs válidos ∪ índices de secciones ∪ static_rel_list
   └─ borrar salidas de prev_outputs que no estén en expected (W211, poda)
     │
     ▼
Decidir tareas:
   ├─ índices (explícitos o automáticos): siempre tarea (si plantilla ok)
   ├─ docs no índice: dirty si global cambió, no hay entrada, cambian
   │   raw/url/output/template o falta la salida en disco
   └─ dirty → task de render; si no → unchanged_count++
     │
     ▼
Ejecutar tareas
   ├─ nworkers == 1 → worker.render_job inline (cache de plantillas en memoria)
   └─ nworkers >  1 → reparto greedy por tamaño → jobs.jsonl por worker →
                      thread.spawn/thread.join → results.json → resultados por id
     │
     ▼
Procesar resultados → E206/E207/E208/E209 (por tarea) o E211 (worker)
     │
     ▼
copy_static (tras páginas; W210 si pisa salida; E210)
     │
     ▼
errors == 0 && inc ? escribir cache.json (W203 si falla) : no escribir
     │
     ▼
Imprimir diagnósticos (--quiet filtra warnings) + resumen
rc = 1 si errors > 0 o (--strict y warnings > 0); si no 0
```

`check` es un pipeline reducido: parsea config, construye `pages`, valida
plantillas, renderiza el Markdown de cada documento para detectar E206 y cuenta
errores/warnings. **No** renderiza plantillas con contenido real, no copia
assets y no toca la caché ni la salida. `clean` valida `--out`, borra el
directorio de salida y nada más (la caché permanece).

---

## 4. Modelo de datos

- **`Diag`** (`util.quill`): `{severity, code, file, line, message}`. Se formatea
  como `error[E206] ruta:línea: mensaje`.
- **`Doc`** (`pages.quill`): fuente (`source_rel`, `source_path`, `raw`, `body`,
  `body_start_line`, `meta`), flags (`is_index`, `is_draft`, `valid`), campos
  derivados (`title`, `section`, `slug`, `url`, `output_rel`, `template`,
  `order`, `date`, `description`, `excerpt`, `tags`).
- **`Section`**: `dir`, `title`, `url`, `output_rel`, `index_doc` (-1 si no hay
  índice explícito), `pages` (índices en `docs`), `explicit`.
- **`PagesResult`**: `docs`, `sections`, `nav`, `diags`, `skipped_drafts`.
  `docs` conserva un flag `valid`; los documentos con E204/E205/E208
  invalidados no generan tarea pero sí diagnósticos.
- **`Task`** (`builder.quill`): `{id, doc_idx, section_idx, output_rel,
  template, job}`. `doc_idx == -1` identifica un índice automático.
- **`job`** (JSON serializable): `{id, file, body, body_start_line, output,
  templates_dir, template, context}`.
- **`result`** (JSON): éxito `{id, ok:true, output, bytes}` o fallo
  `{id, ok:false, code, file, line, message}`.

El `job` es autocontenido: el worker no necesita `pages.quill` ni la
configuración. Esto es lo que permite el reparto por hilos pese a que
`thread.spawn` no puede capturar variables del contexto.

---

## 5. Render de una página (`worker.quill`)

1. `markdown.render_markdown(body)` → HTML o error E206. Si el error indica
   `starting at line N` (relativo al cuerpo), se suma `body_start_line - 1`
   para reportar la línea del fichero `.md`.
2. Se lee la plantilla (con caché por nombre dentro de cada worker) → E208 si
   no existe.
3. Se copia el contexto del job, se inyecta `content = html` y se llama
   `template.render_template(texto, ctx, templates_dir)` → E207 con línea.
4. Se escribe la salida con `util.write_text` (crea directorios) → E209 si falla.

Los índices usan exactamente la misma ruta: se construye un contexto con
`page` sintético y `pages` de la sección, con `body` vacío.

---

## 6. Caché incremental

Fichero `<root>/.quill-ssg/cache.json`:

```json
{
  "version": 1,
  "global": "<huella global>",
  "docs": {
    "<source_rel>": {
      "raw": "<contenido literal del .md>",
      "url": "<url>",
      "output": "<ruta relativa dentro de out>",
      "template": "<nombre de plantilla>"
    }
  },
  "outputs": ["<rutas relativas esperadas>"]
}
```

- **Huella global** (`global_str`): versión de formato + `site.json` literal +
  concatenación ordenada de todos los ficheros de `templates_dir`
  (`ruta\ncontenido\n===\n`) + JSON de `nav` + JSON de `sections`. Es
  deliberadamente gruesa: cualquier cambio de plantilla o configuración invalida
  todos los documentos. Evita invalidaciones finas por dependencias de parciales,
  que exigirían un grafo de inclusión y análisis de contexto.
- **Entrada por documento**: coincidencia exacta de `raw`, `url`, `output` y
  `template`, y existencia de la salida. No se usan mtime/hash: el contenido
  literal del fuente y de las plantillas ya está en disco cada build.
- **Índices**: nunca se cachean; dependen de `pages` y de la configuración y
  son baratos comparados con el render.
- **Salidas obsoletas**: almacenadas como array ordenado. Solo se borra lo que
  estaba en la caché previa y ya no se espera. Un build sin caché no puede
  saber qué sobra y no borra nada.
- **Escritura**: solo si `errors == 0` y la incrementalidad está activa. La
  escritura es directa, no atómica (el runtime ya ofrece `fs.write_atomic`,
  pero el SSG aún no lo usa); si el proceso muere a mitad, el siguiente build
  detecta JSON corrupto (W202) y empieza de cero.
- **Aislamiento de `--out`**: no hay. La caché es una sola por root de
  configuración; se documenta como limitación.

---

## 7. Concurrencia

Quill ofrece `thread.spawn(|| { ... })` + `thread.join(id)`, pero la closure
**no puede capturar variables del entorno** (ni módulos). El SSG lo resuelve
con un patrón de **workers por ficheros**:

0. Antes de tocar el work dir, el principal adquiere el lock de directorio
   `.quill-ssg-work.lock` con `fs.mkdir` (`acquire_build_lock`): si otro build
   del mismo proyecto lo tiene, espera hasta 120 s; un lock viejo produce E100.
   Se libera al terminar (`release_build_lock`), también en error.
1. El hilo principal crea `.quill-ssg-work/w{i}/jobs.jsonl` (un job JSON por
   línea) para `i` en `0..nworkers` (se borra el work dir al empezar y al
   terminar).
2. Reparto **greedy por tamaño**: coste estimado `body.len() + 2048`; cada tarea
   se asigna al worker con menos carga acumulada. No se conoce el coste real
   de render (plantilla), pero el tamaño del cuerpo es un proxy razonable.
3. `spawn_pool(n)` lanza hasta 8 closures fijas `do_worker0..7`, cada una llama
   a `worker.run_worker(".quill-ssg-work/wN")`, que lee su `jobs.jsonl` y
   parsea, renderiza y libera un job por línea (sin retener el modelo completo
   de la partición), en orden, y escribe `results.json`.
4. El principal hace `thread.join` de todos, lee cada `results.json`, valida el
   JSON y coloca cada resultado en `results[id]`. Un worker caído o con JSON
   inválido produce E211; una tarea sin resultado produce E211.
5. `nworkers = min(jobs_eff, tasks.len())`; con `nworkers == 1` no se usan
   hilos ni ficheros intermedios.

**Determinismo**: las tareas tienen ids asignados en orden canónico (docs en
orden de fichero, luego índices por sección); el reparto no afecta al orden de
procesamiento de diagnósticos porque los resultados se leen por id, no por
llegada. Los tests comparan `dist` byte a byte entre `jobs=1` y `jobs=4` para
N=100..2000 (ver `BENCHMARKS.md`).

**Rendimiento (runtime actual)**: con el runtime anterior, `jobs>1` era ~4×
más lento porque los pools globales de `QStr`/`QMap`/`QJson` usaban un mutex
que se activaba al lanzar el primer hilo (`q_mt_mode`/`q_pool_lock`). En la
rama `exp/concurrency-runtime` el runtime usa pools TLS por hilo con
destructor al salir, refcounts atómicos y los workers consumen `jobs.jsonl`
job a job: `jobs>1` ya escala (N=1000: 481 ms con 1 hilo, 305 con 2, 198 con
4 y 158 con 8; 2,4×/3,0×; N=2000: 973/603/393/316 ms, 2,5×/3,1×) y mantiene
el determinismo. El protocolo JSONL bajó el pico de RSS paralelo de ~3× a
~1,5× el de un hilo (16,7 → 24,6–25,0 MB a N=1000). Los refcounts atómicos
cuestan ~2× en este workload frente al runtime de `492a366` (A/B N=400:
97 → 191 ms), el precio de la lectura segura de JSON compartido. Las builds
concurrentes del mismo proyecto se serializan con el lock de build. El valor
por defecto de `jobs` sigue siendo **1** por ese RSS ~1,5× y el coste de
lanzar hilos en sitios pequeños; para builds grandes se recomienda
`--jobs 4` u 8. Ver `docs/CONCURRENCY_AUDIT_REPORT.md`,
`docs/CONCURRENCY_RUNTIME_REPORT.md` y `docs/ECOSYSTEM_MATURITY_REPORT.md`.

---

## 8. Modelo de ordenación y determinismo

- `walk_files` ordena las entradas de cada directorio antes de recorrer.
- Los ficheros de contenido se procesan en orden lexicográfico (ruta relativa).
- Las secciones se ordenan por ruta de directorio; la raíz `""` queda primero.
- Las páginas de cada sección se ordenan con una clave de texto:
  `pad8(order o 99999999) | invert_digits(date) | title.lower() | url | idx`.
  `invert_digits` transforma cada dígito `d` en `9-d` para que un `sort`
  ascendente dé fechas descendentes sin necesitar comparadores personalizados
  (el `sort` de Quill solo existe para `int`/`float`/`str`).
- `nav` automático sigue el orden de secciones; los elementos del array se
  serializan de forma estable.
- Los assets se copian en orden de ruta ordenado.
- El reparto por hilos no altera la salida: cada tarea escribe un fichero
  distinto y los resultados se indexan por id.
- Los tests de determinismo (60 docs y N=100–2000) hacen `diff -r` entre
  builds con `jobs=1` y `jobs=4` y comparan el cuerpo byte a byte.

---

## 9. Seguridad y robustez

- **Rutas**: `is_safe_rel_path` rechaza vacío, `.`, rutas absolutas y cualquier
  segmento `..`; `normalize_path` colapsa `//`, `./`, barras finales pero
  **no** resuelve `..` (se rechaza antes). `paths_overlap` impide que la salida
  pise contenido/plantillas/estáticos.
- **Slugs**: validación por caracteres; se rechazan separadores y espacios;
  `..` queda excluido. Las salidas se construyen con `output_dir` + sección +
  slug ya validado.
- **Parciales**: validación de nombre y resolución dentro de `templates_dir`.
- **HTML/URLs**: escape en interpolación `{{ }}` y en HTML inline; esquema de
  URL restringido (`is_safe_url`); `javascript:` y similares → `#`.
- **Profundidad**: walk 32, plantillas 64, inline 16; `gen_site`/`fuzz`
  normalizan semillas.
- **Hilos**: los workers solo leen su `jobs.jsonl` y escriben su `results.json`;
  el principal valida tipos antes de usar resultados (E211).
- **Fallo de un documento**: se aisla; el resto se genera; los códigos no se
  ocultan y el resumen siempre se imprime (incluso con `--quiet`).
- **Caché**: versión comprobada; datos corruptos → W202 (fallo con `--strict`);
  nunca se escribe con errores pendientes.

---

## 10. Decisiones de diseño relevantes

| Decisión | Alternativa descartada | Motivo |
| --- | --- | --- |
| Núcleo en Quill | Núcleo en Rust/C con CLI Quill | La misión exige el SSG en Quill; se comprobó que es viable. |
| Caché por fichero JSON con versión | Directorio con un fichero por documento | Menos I/O y una sola escritura; el JSON es manejable para miles de docs. |
| Huella global gruesa | Invalidación fina por dependencias de plantillas/parciales | Correcta y simple; el coste es rehacer todo al cambiar una plantilla. |
| Índices siempre regenerados | Cachear índices | Dependen de páginas y configuración; regenerarlos evita invalidaciones erróneas. |
| Workers por ficheros | Variables capturadas / canales | `thread.spawn` no captura variables y no hay canales en el lenguaje. |
| `jobs` por defecto 1 | `jobs = nº CPUs` | Más hilos aumenta ~1,5× el RSS (con JSONL) y no compensa en sitios pequeños; ya escala cuando se sube explícitamente. |
| `sort` de textos con clave sintética | Comparador personalizado | El `sort` estándar no acepta comparadores. |
| Markdown/plantillas como subconjuntos | CommonMark/Handlebars completos | Alcance acotado y verificable; documentado en `LIMITATIONS.md`. |
| Medidor en Rust (`getrusage`) | `/usr/bin/time` | No existe en el entorno; es solo herramienta de medición. |

---

## 11. Extensión y mantenimiento

- **Tests**: `quill test ssg/src/selftest.quill` (unitarios),
  `ssg/scripts/test.sh` (integración + fuzzer), `ssg/scripts/fuzz.sh`.
- **Añadir una opción CLI**: `Options` y `parse_options` en `config.quill`;
  pasar a `builder` a través de `opt`; documentar en `USAGE.md`.
- **Añadir un diagnóstico**: usar `util.diag_error`/`diag_warning` con un
  código libre; actualizar la tabla de `USAGE.md` y un test en `test.sh`.
- **Añadir sintaxis Markdown**: `markdown.quill` (bloques en `render_blocks`,
  inline en `render_inline_depth`), añadir caso en `selftest.quill` o fuzzer y
  actualizar `USAGE.md`/`LIMITATIONS.md`.
- **Caché**: si se cambia el formato, incrementar `version` en `fresh_cache` y
  `load_cache` (las cachés antiguas se ignoran limpiamente).
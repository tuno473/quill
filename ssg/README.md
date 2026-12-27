# quill-ssg — generador de sitios estáticos escrito en Quill

`quill-ssg` es un generador de sitios estáticos (SSG) completo cuyo núcleo está
escrito **íntegramente en Quill**. Vive en la rama de trabajo
`exp/concurrency-runtime` de `<repo>`; el SSG no modifica
el lenguaje. Los cambios de runtime de esa rama (pools TLS por hilo, refcounts
atómicos) se documentan en `docs/CONCURRENCY_RUNTIME_REPORT.md` y
`docs/ECOSYSTEM_MATURITY_REPORT.md`.

Versión: **quill-ssg 0.1.0** · Estado: funcional, con limitaciones documentadas
en [`docs/LIMITATIONS.md`](docs/LIMITATIONS.md).

## Qué hace

- **Markdown** (subconjunto pragmático tipo CommonMark): encabezados ATX,
  párrafos, código cercado con lenguaje, listas ordenadas y no ordenadas,
  citas, reglas horizontales, tablas, bloques HTML crudos, énfasis, tachado,
  enlaces, imágenes, autolinks, escapes y saltos duros.
- **Plantillas** con `{{ }}` escapado, `{{{ }}}`/`{{& }}` crudo, `#if`/`#unless`,
  `#each` (con `@index`, `@first`, `@last`), `#with`, parciales, comentarios,
  rutas con puntos y `../`.
- **Frontmatter** tipo YAML ligero: `title`, `date`, `template`, `draft`,
  `description`, `tags`, `order`, `slug`.
- **Secciones, índices y navegación** automáticos; `index.md` explícito o
  índice generado para cada sección; URLs bonitas o planas.
- **Assets estáticos** copiados al directorio de salida.
- **Construcción incremental** con caché por documento y huella global
  (configuración, plantillas, navegación y secciones).
- **Hilos reales** (`jobs` 1–8) con resultado determinista byte a byte.
- **Diagnósticos** con códigos `E###`/`W###`, archivo y línea; modo `--strict`.
- **CLI** con `build`, `check`, `clean`, `version`, `help`; caminos de salida
  validados para no escapar del proyecto.
- **Suite propia**: 11 pruebas unitarias en Quill, 172 comprobaciones de
  integración (incluye builds concurrentes del mismo proyecto serializados por
  lock), fuzzer determinista, generador de sitios de prueba y benchmarks
  reproducibles.

## Inicio rápido

Desde la raíz del repositorio (`<repo>`):

```sh
# 1. Compilar el generador (genera ssg/src/.quill/main; por defecto -O2)
./target/release/quill build ssg/src/main.quill

# 2. Construir el ejemplo básico
( cd ssg/examples/basic && ../../src/.quill/main build )

# 3. Construir el sitio demo generado (24 documentos + 1 borrador)
( cd ssg/demo && ../src/.quill/main build )

# 4. Ver ayuda
./ssg/src/.quill/main help
```

El binario `.quill/main` se ejecuta con el directorio del proyecto como
directorio de trabajo; las rutas de configuración son relativas a ese cwd.
Los resultados aparecen en `dist/` (o en el `output_dir` configurado).

### Pruebas y benchmarks

```sh
./ssg/scripts/test.sh                       # suite completa (172 checks + fuzzer)
./ssg/scripts/fuzz.sh --iters 2000 --seed 1 # fuzzer determinista
./ssg/scripts/bench.sh                      # benchmarks reproducibles
```

Última ejecución de la suite: **172 passed, 0 failed** (incluye fuzzer de 500
iteraciones con semilla 12345). Los resultados de referencia se resumen en
[`docs/BENCHMARKS.md`](docs/BENCHMARKS.md); el TSV crudo se regenera localmente
con `./ssg/scripts/bench.sh` (`BENCH_OUT=...`) y no se incluye en esta copia
pública porque contiene metadatos del host. `bench.sh` recompila el binario con
modo por defecto (`-O2`).

> **Rendimiento honesto:** con el runtime actual (pools TLS por hilo, protocolo
> JSONL y refcounts atómicos) `jobs>1` escala: N=1000 tarda 481 ms con 1 hilo,
> 305 con 2, 198 con 4 y 158 con 8 (2,4× y 3,0×); N=2000, 973 → 603/393/316 ms
> (2,5× y 3,1×). El RSS con `jobs>1` es ~1,5× el de 1 hilo (~16,7 → 24,6 MB),
> y la salida es determinista byte a byte. `jobs=1` sigue siendo el valor por
> defecto. Los refcounts atómicos cuestan ~2× en este workload frente al
> runtime anterior; las builds concurrentes del mismo proyecto se serializan
> con `.quill-ssg-work.lock` (espera hasta 120 s, E100 si el lock está viejo).
> Ver [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md).

## Estructura del proyecto

```
ssg/
├── src/                 # Núcleo del SSG, todo en Quill (3.426 líneas)
│   ├── main.quill       # Punto de entrada y despacho de CLI
│   ├── config.quill     # site.json, opciones, validación de rutas
│   ├── util.quill       # Diagnósticos, rutas, fs, escape HTML, JSON helpers
│   ├── frontmatter.quill# Parseo del bloque ---
│   ├── markdown.quill   # Renderizador Markdown → HTML
│   ├── template.quill   # Motor de plantillas
│   ├── pages.quill      # Modelo Doc/Section, índices, navegación, URLs
│   ├── worker.quill     # Render de un job (inline o hilo)
│   ├── builder.quill    # Orquestación build/check/clean, caché, concurrencia
│   ├── selftest.quill   # 11 pruebas unitarias Quill
│   ├── gen_site.quill   # Generador determinista de sitios (demo/bench/problemas)
│   └── fuzz.quill       # Fuzzer determinista de parsers
├── tools/
│   └── measure.rs       # Medidor auxiliar en Rust (wall/CPU/RSS) — solo benchmarks
├── scripts/
│   ├── test.sh          # Suite de integración
│   ├── fuzz.sh          # Envoltorio del fuzzer
│   └── bench.sh         # Driver de benchmarks
├── examples/
│   ├── basic/           # Fixture limpio con todas las funciones principales
│   └── problems/        # Fixture con 7 errores (E201/E202/E204/E205/E206/E208/E209)
├── demo/                # Sitio demo curado (24 docs + 1 draft) y su dist/
└── docs/
    ├── USAGE.md         # Configuración, CLI, contenido, plantillas, diagnósticos
    ├── ARCHITECTURE.md  # Pipeline, módulos, caché, concurrencia, determinismo
    ├── BENCHMARKS.md    # Metodología, tablas y análisis de resultados
    ├── LIMITATIONS.md   # Limitaciones conocidas y decisiones descartadas
    └── EVALUATION.md    # Evaluación honesta de Quill para este SSG
```

`ssg/demo/dist` se versiona como muestra del sitio generado; el resto de
directorios `dist/`, cachés `.quill-ssg/` y binarios `.quill/` se ignoran
(ver [`ssg/.gitignore`](.gitignore)).

## Documentación

- **[Uso](docs/USAGE.md)**: configuración, CLI, frontmatter, Markdown,
  plantillas, secciones, caché incremental, diagnósticos y seguridad de rutas.
- **[Arquitectura](docs/ARCHITECTURE.md)**: mapa de módulos, pipeline, formato
  de caché, concurrencia, determinismo y decisiones de diseño.
- **[Benchmarks](docs/BENCHMARKS.md)**: entorno, escenarios, tablas completas y
  análisis del escalado con hilos, JSONL y el coste de los refcounts atómicos.
- **[Limitaciones](docs/LIMITATIONS.md)**: qué no cubre el SSG, límites
  numéricos, comportamiento ante errores y decisiones descartadas.
- **[Evaluación](docs/EVALUATION.md)**: qué tan apto es Quill para un SSG, qué
  facilitó el lenguaje, qué rodeos exigió, mejoras de lenguaje que valdrían la
  pena y veredicto de uso real.

## Alcance y contexto

- El núcleo SSG es 100 % Quill, como exige la misión. Rust solo se usa en
  `tools/measure.rs` como medidor independiente de benchmarks (`getrusage`),
  porque el entorno no trae `/usr/bin/time`; no forma parte del SSG.
- `<baseline-repo>` permanece intacto. La rama estable de trabajo es
  `mission01-maturation`; esta rama (`exp/concurrency-runtime`) es experimental.
  Dentro de ella, `eda209f`..`b74182e` sí tocaron el runtime (refcounts
  atómicos, `fs.write_atomic`) y el SSG (lock de build, `write_atomic`).
- No se añadieron características al lenguaje para beneficio del SSG. Los
  rodeos y mejoras potenciales se documentan en `docs/EVALUATION.md`.
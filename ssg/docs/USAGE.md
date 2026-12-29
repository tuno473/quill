# Guía de uso de quill-ssg

Esta guía describe la CLI, la configuración, el formato del contenido, las
plantillas, Markdown, la construcción incremental, los diagnósticos y las
garantías de seguridad de rutas. Para el diseño interno ver
[`ARCHITECTURE.md`](ARCHITECTURE.md); para límites y decisiones descartadas,
[`LIMITATIONS.md`](LIMITATIONS.md).

---

## 1. Compilar y ejecutar

Desde `/path/to/quill`:

```sh
./target/release/quill build ssg/src/main.quill
```

El binario resultante es `ssg/src/.quill/main`. Se ejecuta con el directorio
del proyecto como **cwd**; las rutas de configuración y salida son relativas a
ese directorio:

```sh
cd ssg/examples/basic
../../src/.quill/main build            # lee ./site.json y escribe ./dist
../../src/.quill/main check            # valida sin escribir
../../src/.quill/main clean            # borra el directorio de salida
```

También se puede invocar desde la raíz con `--config`, pero el `root` de la
configuración es el directorio que contiene `site.json`; el cwd solo afecta a
la ubicación de `.quill-ssg-work/` durante builds con `jobs>1`.

> Nota sobre `quill run`: `quill run script args...` **no** reenvía argumentos.
> Para pasar argumentos usa `quill run script -- args...` o compila con
> `quill build` y ejecuta el binario directamente (como se hace aquí).

Dependencia de ejecución: el binario compilado de Quill enlaza con la librería
del runtime que genera el propio `quill build`; no requiere Quill en tiempo de
ejecución una vez compilado.

---

## 2. CLI

```
quill-ssg build [opciones]     construye el sitio
quill-ssg check [opciones]     valida configuración, contenido y plantillas
quill-ssg clean [opciones]     elimina el directorio de salida
quill-ssg version              imprime la versión
quill-ssg help                 muestra la ayuda
```

Si el primer argumento es una opción (empieza por `-`), el comando implícito es
`build`. Sin argumentos se muestra la ayuda.

### Opciones

| Opción | Efecto |
| --- | --- |
| `--config PATH` | Fichero de configuración (por defecto `site.json`, relativo al cwd). |
| `--out DIR` | Sobrescribe `output_dir`. Debe ser una ruta relativa segura dentro del proyecto y no solaparse con `content_dir`, `templates_dir` ni `static_dir`. |
| `--jobs N` | Hilos trabajadores para renderizar páginas (`1..8`). Sobrescribe `jobs` de la configuración. |
| `--clean` | Elimina el directorio de salida antes de construir y **desactiva** la incrementalidad en esa ejecución (no lee ni escribe caché). |
| `--no-incremental` | Ignora la caché y reconstruye todo; no lee ni escribe `.quill-ssg/cache.json`. |
| `--drafts` | Incluye documentos con `draft: true` (por defecto se omiten y se cuentan como `drafts skipped`). |
| `--strict` | Trata los warnings como errores (rc 1). |
| `--quiet` | Suprime el listado de diagnósticos y mensajes informativos; **siempre** imprime el resumen final. |
| `-h`, `--help` | Ayuda. |
| `--version`, `-V` | Versión. |

### Códigos de salida

| rc | Significado |
| --- | --- |
| `0` | Éxito. |
| `1` | Build o check fallidos: hay errores, o hay warnings con `--strict`; fallo al borrar la salida (`clean`/`--clean`). |
| `2` | Error de CLI o configuración: opción desconocida, valor inválido, `--jobs` fuera de rango, JSON de configuración inválido, `--out` peligroso, campos obligatorios ausentes. |

Errores de CLI se imprimen como `error: ...` seguido de la ayuda. Los errores
de configuración se imprimen como `error[E001] ...`. Los de `--out` como
`error[E100] ...`.

### Salida de un build correcto

```
build ok: 25 pages, 5 indexes, 0 unchanged, 1 assets, 0 removed, 1 drafts skipped (0 errors, 0 warnings, jobs=2, incremental=on, 25 ms)
```

Campos: páginas renderizadas (no índices), índices regenerados, documentos
omitidos por caché, assets estáticos copiados, salidas obsoletas eliminadas,
borradores omitidos, recuento de errores/warnings, nº de workers usados, modo
incremental y tiempo medido en el propio proceso.

---

## 3. Configuración (`site.json`)

JSON con un objeto. El `root` del proyecto es el directorio que contiene el
fichero de configuración. Los campos desconocidos se ignoran.

| Campo | Tipo | Defecto | Descripción |
| --- | --- | --- | --- |
| `title` | string | **obligatorio** | Título del sitio; no vacío. |
| `description` | string | `""` | Descripción del sitio (disponible en `site.description`). |
| `base_url` | string | `"/"` | Valor informativo en `site.base_url`; el SSG no reescribe URLs. |
| `content_dir` | string | `"content"` | Directorio de Markdown; debe existir. |
| `templates_dir` | string | `"templates"` | Directorio de plantillas y parciales; debe existir. |
| `static_dir` | string | `"static"` | Assets estáticos; opcional (si no existe, se omite). |
| `output_dir` | string | `"dist"` | Directorio de salida. |
| `default_template` | string | `"page.html"` | Plantilla para páginas no índice. |
| `index_template` | string | `"index.html"` | Plantilla para índices explícitos y automáticos. |
| `pretty_urls` | bool | `true` | `true`: `/seccion/slug/` → `seccion/slug/index.html`; `false`: `/seccion/slug.html` → `seccion/slug.html`. |
| `incremental` | bool | `true` | Activa la caché incremental. |
| `jobs` | int | `1` | Workers de renderizado, `1..8`. |
| `nav` | array | `[]` (automático) | Elementos `{ "title": "...", "url": "..." }`; si está vacío o ausente, se genera desde las secciones. |
| `params` | object | `{}` | Datos arbitrarios disponibles como `params.*` y `site.params.*`. |
| `section_titles` | object | `{}` | Mapa `dir → título` para secciones; tiene prioridad sobre el título del índice. |

### Reglas de validación (si fallan → E001, rc 2)

- `title` debe ser una cadena no vacía tras `trim`.
- `content_dir`, `templates_dir`, `static_dir` y `output_dir` deben ser rutas
  **relativas**, sin `..`, sin segmento inicial `/`, y no pueden ser `.` ni
  vacías. Se normalizan (`./a//b/` → `a/b`).
- `output_dir` no puede solaparse con `content_dir`, `templates_dir` ni
  `static_dir` (igualdad, prefijo con `/`, o contenerlos).
- `content_dir` y `templates_dir` deben ser directorios distintos y existir.
- `jobs` debe estar entre 1 y 8.
- `default_template` e `index_template` deben ser cadenas no vacías.
- `nav`, si está presente, debe ser un array de objetos con `title` y `url`
  ambos strings.

`--out` aplica las mismas reglas que `output_dir` y se valida antes de construir.

### Ejemplo mínimo

```json
{
  "title": "Mi sitio",
  "description": "Notas y guías",
  "pretty_urls": true,
  "incremental": true,
  "jobs": 1,
  "params": { "author": "Ana" },
  "section_titles": { "blog": "Blog" }
}
```

---

## 4. Contenido y frontmatter

- Se recorren todos los `*.md` bajo `content_dir` (orden lexicográfico,
  recursivo). Se ignoran ficheros y directorios ocultos (segmento que empieza
  por `.`) y cualquier extensión distinta de `.md` (comparación sin distinguir
  mayúsculas).
- La profundidad máxima de directorios es 32 niveles (E200 si se supera).
- `index.md` en un directorio es el índice explícito de esa sección; su URL es
  la del directorio. El directorio raíz de `content/` siempre tiene una sección
  (aunque no tenga `index.md`, en cuyo caso se genera un índice automático en
  `/`).

### Frontmatter

Bloque opcional entre la primera línea `---` y una línea de cierre `---` (o
`...`). Si no hay cierre → **E201**. El cuerpo es todo lo que sigue a la línea
de cierre.

| Clave | Tipo | Uso |
| --- | --- | --- |
| `title` | string | Título de la página. Si falta: primer encabezado `#` (H1) del cuerpo; si tampoco hay, se humaniza el slug (o el título de la sección para índices). |
| `date` | string | Fecha libre (ISO recomendado); ordena de más reciente a más antigua. |
| `description` | string | Descripción (metadatos y plantillas). |
| `template` | string | Nombre de plantilla relativo a `templates_dir`; por defecto `default_template` (o `index_template` para `index.md`). |
| `draft` | bool | `true`/`yes`/`1` o `false`/`no`/`0`. Borrador omitido salvo `--drafts`. |
| `tags` | array | `[a, b]`, `a, b` o lista en bloque con líneas `- item` bajo `tags:`. |
| `order` | int | Entero no negativo; ordena ascendente. `0`/ausente significa "sin orden" (al final). |
| `slug` | string | Slug explícito para páginas no índice. |

- Las claves solo admiten `[A-Za-z0-9_-]`. Clave duplicada, línea sin `:`,
  `draft` no booleano u `order` no entero no negativo → **E202**.
- Claves desconocidas se aceptan y se conservan como strings en `meta` (no se
  exponen en la plantilla).
- Las comillas simples o dobles alrededor del valor se eliminan.

### Slugs, URLs y salida

- Para páginas no índice, el slug explícito debe cumplir: no vacío, no `.`/`..`,
  no empezar por `.` o `-`, sin `/`, `\` ni espacios; permite letras ASCII,
  dígitos, `-`, `_`, `.` y caracteres Unicode. Si falta, se deriva del nombre
  del fichero con `sanitize_slug` (minúsculas, no alfanuméricos → `-`,
  colapsa guiones). Slug inválido → **E204**.
- Dos documentos que produzcan la misma URL o la misma ruta de salida →
  **E205** (gana el primero en orden lexicográfico; el duplicado no se genera).
- URL y salida con `pretty_urls: true`:

  | Documento | URL | Fichero |
  | --- | --- | --- |
  | `content/index.md` | `/` | `index.html` |
  | `content/about.md` (`slug: about`) | `/about/` | `about/index.html` |
  | `content/blog/post.md` | `/blog/post/` | `blog/post/index.html` |
  | `content/blog/index.md` | `/blog/` | `blog/index.html` |

- Con `pretty_urls: false`, las páginas no índice usan `/seccion/slug.html` y
  `seccion/slug.html` (o `/slug.html` en la raíz). Los índices no cambian.
- El fichero de salida se escribe en `output_dir` (o `--out`). Los directorios
  intermedios se crean automáticamente.

### Secciones y orden de páginas

- Cada directorio con documentos (o índices) es una sección; las secciones se
  ordenan por su ruta de directorio (la raíz `""` primero).
- Título de sección, por prioridad: `section_titles[dir]` →
  título del índice explícito → para la raíz, `title` del sitio → nombre del
  directorio humanizado (`my_notes` → `My notes`).
- Las páginas de una sección (sin contar el índice) se ordenan por:
  1. `order` ascendente (`0`/ausente al final),
  2. `date` descendente (sin fecha al final),
  3. título sin distinguir mayúsculas,
  4. URL.
- El índice de sección (explícito o automático) recibe `pages` con las páginas
  hijas en ese orden. Un `index.md` puede tener cuerpo Markdown; también
  siempre se regenera (los índices no se cachean).

### Extracto y texto plano

`page.excerpt` se calcula con `plain_text` sobre el Markdown y se trunca a 180
caracteres (`...`). `plain_text` elimina fence de código, encabezados (`#`),
listas, citas, HR, separadores de tabla y los marcadores `*`, `_`, `~~`, `` ` ``,
`[`, `]`; **no** elimina HTML crudo ni transforma enlaces (deja `texto(url)`).
Es una aproximación deliberada, no un renderizador completo.

---

## 5. Plantillas

Sintaxis y comportamiento del motor (`templates_dir`):

| Sintaxis | Significado |
| --- | --- |
| `{{ page.title }}` | Interpolación escapada para HTML (& < > " '). |
| `{{{ content }}}` o `{{& content }}` | Interpolación sin escapar. |
| `{{#if path}}...{{else}}...{{/if}}` | Condicional según `json_truthy`. |
| `{{#unless path}}...{{else}}...{{/unless}}` | Negación de `#if`. |
| `{{#each array}}...{{else}}...{{/each}}` | Itera un array; dentro, `{{ this }}`, `@index`, `@first`, `@last`; `else` si está vacío o no es array. |
| `{{#with object}}...{{/with}}` | Cambia el contexto a `object`. |
| `{{> partials/head.html }}` | Incluye un parcial (relativo a `templates_dir`). Si el nombre no lleva extensión y no existe, se prueba `.html`. |
| `{{! comentario }}` | Comentario (se elimina de la salida). |

- Rutas con puntos (`page.title`, `site.params.author`). `../` sube un nivel
  de contexto. Los valores ausentes o de tipo incorrecto renderizan cadena
  vacía.
- Verdad lógica (`json_truthy`): `null`, `false`, `0`, `0.0`, `""`, array u
  objeto vacíos son falsos; el resto verdaderos.
- Nombres de parcial: solo `[A-Za-z0-9_\-/.]`, sin empezar por `/`, sin `\`,
  sin segmentos vacíos, `.` ni `..`. No se puede escapar de `templates_dir`.
- Hay una profundidad máxima de anidamiento de **64** niveles (parciales y
  bloques). Un bloque sin cerrar, cierre desparejado, `#` desconocido o tag
  vacío produce error con número de línea.
- `{{ }}` solo admite expresiones de ruta; no hay llamadas a funciones,
  filtros ni aritmética. Una expresión no soportada es error de plantilla.

### Contexto de plantilla

| Clave | Contenido |
| --- | --- |
| `site` | `title`, `description`, `base_url`, `nav`, `params`. |
| `nav` | Array `{title, url}` (explícito de `site.json` o automático por secciones). |
| `sections` | Array de `{title, url, dir, output, pages (nº), explicit}`. |
| `section` | Sección actual: `dir`, `title`, `url`, `output`. |
| `page` | Página actual (ver abajo). |
| `pages` | En índices: páginas hijas de la sección en orden; en páginas normales: array vacío. |
| `params` | `params` de la configuración. |
| `content` | HTML renderizado del cuerpo Markdown (solo en render; vacío al validar). |

Campos de `page`:

- En páginas de documento: `title`, `date`, `description`, `excerpt`, `tags`,
  `order`, `draft`, `template`, `slug`, `url`, `output`, `source`, `section`,
  `is_index`.
- En índices automáticos: mismos campos con `date`, `description`, `excerpt`,
  `slug` y `source` vacíos, `tags: []`, `order: 0`, `template: index_template`,
  `url`/`output` de la sección, `is_index: true`.

Cada elemento de `pages` es un objeto de listado: `title`, `url`, `date`,
`description`, `excerpt`, `tags`, `order`, `slug`, `section`, `source`.

### Validación de plantillas

- `build` y `check` validan sintácticamente todas las plantillas usadas por
  documentos válidos y por índices automáticos. Plantilla inexistente, nombre
  inválido o ilegible → **E208**. Error de sintaxis → **E209** (con línea).
- La validación sintáctica usa un contexto vacío; errores que solo ocurrirían
  al renderizar (por ejemplo, un parcial roto incluido condicionalmente) se
  detectan durante el render como **E207**.
- Una plantilla rota invalida **solo** las páginas que la usan (no se generan
  esas páginas; sus errores se reportan); el resto del sitio se construye y el
  rc es 1.

---

## 6. Markdown

Subconjunto pragmático inspirado en CommonMark. Todo el HTML generado se
escapa salvo donde se indica.

### Bloques

- **Encabezados ATX** (`#` a `######`).
- **Párrafos**; los saltos de línea simples se conservan como `\n`; dos espacios
  o `\` al final de línea producen `<br>`.
- **Código cercado** con ```` ``` ```` o `~~~`; el texto de info de la primera
  línea se usa como `class="language-..."` (escapado). Un fence sin cerrar es
  **E206** con la línea inicial.
- **Listas** no ordenadas (`-`, `*`, `+`) y ordenadas (`1.`), con soporte de
  sangría; listas anidadas mediante indentación.
- **Citas** (`>`), con bloques recursivos y párrafos internos.
- **Reglas horizontales** (`---`, `***`, `___`).
- **Tablas** tipo GFM con fila de separación (`|---|:--:|`) y alineación
  `left`/`right`/`center` vía `align`.
- **HTML crudo en bloque**: una línea que empieza por una etiqueta HTML se
  emite tal cual (hasta el cierre del bloque). Las etiquetas inline dentro de
  párrafos **se escapan**.

### Inline

- Escapes con `\`; code spans con backticks; énfasis `*`/`_`, strong `**`/`__`;
  tachado `~~...~~`; enlaces `[texto](url "título")` e imágenes
  `![alt](url "título")`; autolinks `<https://...>` y `<mailto:...>`; también
  URLs/email sueltos en ángulo.
- URLs peligrosas: cualquier URL que no sea relativa, `http://`, `https://`,
  `mailto:`, `tel:` o fragmento `#` se sustituye por `#` (por ejemplo
  `javascript:`). Los atributos se escapan.
- La recursión inline está limitada a 16 niveles (los niveles extra se
  renderizan como texto).

No incluye (ver `LIMITATIONS.md`): encabezados Setext, enlaces de referencia,
listas de tareas, notas al pie, tablas sin fila de separación, resaltado de
sintaxis, extensiones tipo HTML embebido en párrafos, matemáticas, etc.

---

## 7. Assets estáticos

- Todos los ficheros bajo `static_dir` se copian a `output_dir` conservando su
  ruta relativa, tras renderizar las páginas. Si no existe `static_dir`, no se
  hace nada y `has_static` es falso.
- Un asset que coincide con la salida de una página **sobrescribe** la página y
  emite **W210** (se copia después de renderizar).
- Error al leer o escribir un asset → **E210**.
- Los assets se copian en cada build (no hay caché incremental para estáticos).
- Los ficheros estáticos aparecen en la lista de salidas esperadas, por lo que
  la caché no los considera obsoletos.

---

## 8. Construcción incremental

La caché vive en `<root>/.quill-ssg/cache.json` (donde `<root>` es el
directorio de la configuración), con este formato:

```json
{
  "version": 1,
  "global": "v1\n...",
  "docs": {
    "about.md": { "raw": "...", "url": "/about/", "output": "about/index.html", "template": "page.html" }
  },
  "outputs": ["about/index.html", "index.html", "style.css"]
}
```

### Cuándo un documento se omite

1. La incrementalidad debe estar activa (`incremental: true`, sin
   `--no-incremental` y sin `--clean`).
2. El documento no es un índice (`index.md` y los índices automáticos **siempre**
   se regeneran).
3. La huella global coincide con la de la caché. La huella incluye:
   - el contenido literal de `site.json`,
   - el contenido de **todas** las plantillas (ordenadas por ruta),
   - la navegación resultante y el listado de secciones,
   - una versión de formato (`v1`).
   En la práctica, cambiar cualquier plantilla o la configuración rehace **todo**
   el sitio; cambiar solo un documento rehace solo ese documento y los índices.
4. Existe una entrada previa para el fichero fuente y coinciden `raw`, `url`,
   `output` y `template`.
5. El fichero de salida previo sigue existiendo en disco.

Los documentos omitidos cuentan como `unchanged`.

### Salidas obsoletas y errores

- **Solo se escriben en disco las salidas de las tareas que tienen éxito.** Las
  páginas que fallan no se escriben; si existía una salida previa de esa página,
  permanece en disco (no se borra).
- Se eliminan las salidas de la caché previa que ya no se esperan (documentos
  borrados, borradores, assets eliminados). Tener en cuenta:
  - sin caché previa (primer build, `--no-incremental`, `--clean`, o caché
    corrupta/ilegible) **no se borran salidas obsoletas**;
  - los directorios vacíos resultantes se podan;
  - si un fichero no se puede borrar se emite **W211**.
- La caché **solo se escribe si el build termina con 0 errores y la
  incrementalidad está activa**. Con errores no se actualiza, de modo que un
  build posterior tras corregir parte del contenido sigue siendo correcto.
- Caché ilegible o JSON corrupto → **W202** y se empieza de cero (con
  `--strict` es fallo, rc 1). `W203` si no se puede escribir la caché.
- `check` no lee ni escribe la caché.
- Limitación conocida: la caché es una sola por proyecto; si se alternan
  distintos `--out` con incrementalidad activa, las salidas esperadas se
  reinterpretan contra la última caché (ver `LIMITATIONS.md`).

---

## 9. Diagnósticos

Formato de una línea de diagnóstico:

```
error[E206] content/unclosed-fence.md:12: markdown: unclosed fenced code block starting at line 8
```

(El número tras `:` es la línea del fichero fuente afectado, cuando se conoce;
los diagnósticos de configuración/estado usan `0` o la línea de configuración.)

### Errores

| Código | Origen | Significado |
| --- | --- | --- |
| `E001` | config / CLI | Configuración ausente, JSON inválido o campo inválido; comando desconocido. |
| `E100` | `--out` / `clean` / `--clean` | `--out` inválido o en solapamiento; no se puede eliminar el directorio de salida. |
| `E200` | contenido | Error al recorrer o leer `content_dir` (p. ej. profundidad > 32, fichero ilegible). |
| `E201` | frontmatter | Bloque `---` sin línea de cierre. |
| `E202` | frontmatter | Línea sin `key: value`, clave inválida, clave duplicada, `draft` no booleano u `order` no entero no negativo. |
| `E204` | páginas | Slug explícito inválido o imposible derivar un slug del nombre de fichero. |
| `E205` | páginas | URL duplicada o ruta de salida duplicada entre documentos. |
| `E206` | Markdown | Bloque de código cercado sin cerrar. |
| `E207` | render | Error de plantilla durante el renderizado (p. ej. parcial roto incluido en una rama). |
| `E208` | plantillas | Directorio de plantillas ilegible, plantilla no encontrada, ilegible, nombre inválido o error de recorrido. |
| `E209` | plantillas | Error de sintaxis en plantilla (bloque sin cerrar, etiqueta desparejada, desconocida, vacía...), con línea. También error al escribir la salida renderizada. |
| `E210` | estáticos | Error al recorrer, leer o escribir `static_dir`. |
| `E211` | concurrencia | Un worker no produjo resultados, produjo JSON inválido o faltó el resultado de una tarea. |

### Warnings

| Código | Significado |
| --- | --- |
| `W201` | No se encontró ningún documento Markdown válido en `content_dir`. |
| `W202` | Caché ilegible o JSON corrupto; se ignora (fallo con `--strict`). |
| `W203` | No se pudo escribir la caché; el build continúa. |
| `W210` | Un asset estático sobrescribe la salida generada de una página. |
| `W211` | No se pudo borrar una salida obsoleta. |

Se imprimen todos los diagnósticos acumulados (errores y warnings), en el
orden en que se generaron; con `--quiet` solo se imprimen los errores. `--strict`
convierte cualquier warning en fallo (rc 1) sin cambiar el texto del resumen.

---

## 10. Seguridad de rutas y límites de recursos

- **Rutas de configuración y `--out`**: relativas, normalizadas, sin `..`, sin
  inicio `/`; salida no solapada con contenido/plantillas/estáticos. No se usa
  la ruta absoluta ni el cwd para resolver escapes.
- **Salidas de páginas**: se derivan de `output_dir` + sección + slug validado;
  un slug con `/` o `..` se rechaza (E204). Las salidas obsoletas solo se borran
  si constan en la caché previa y pasan `is_safe_rel_path`.
- **Parciales**: nombres restringidos y sin `..`, resueltos dentro de
  `templates_dir`.
- **URLs**: esquema permitido reducido; todo lo demás cae a `#`.
- **Límites**: profundidad de directorios 32 (walk), anidamiento de plantillas
  64, recursión inline Markdown 16, `jobs` 1–8, longitud de flags numéricos ≤ 9
  dígitos (para evitar desbordamientos).
- **Sin red ni ejecución de código**: el SSG solo lee/escribe ficheros dentro
  de los directorios configurados y el work dir temporal de workers.

---

## 11. Flujos recomendados

- **Desarrollo**: `--jobs 1` (mejor rendimiento real; ver `BENCHMARKS.md`),
  incremental activado, `--drafts` si se están redactando borradores.
- **CI**: `check --strict` primero; luego `build --no-incremental` o `--clean`
  para artefactos reproducibles; comparar hashes si se necesita verificar
  determinismo.
- **Limpiar**: `clean` elimina solo el directorio de salida; la caché en
  `.quill-ssg/` permanece (usar `rm -rf .quill-ssg` para borrarla).
- **Problemas**: ejecutar `build --no-incremental --jobs 1` para descartar
  caché y concurrencia; usar `check` para aislar errores de contenido/plantilla.

---

## 12. Herramientas de apoyo

- `ssg/src/gen_site.quill` → `gen_site <out_dir> [count] [--seed N] [--problems] [--force] [--title "Nombre"]`.
  Genera un sitio determinista con secciones `blog`, `guides`, `reference` y
  `notes`, un borrador y, con `--problems`, un conjunto de entradas que produce
  E201/E202/E204/E205/E206/E208/E209. Se usa para demo, pruebas y benchmarks.
- `ssg/src/fuzz.quill` → `fuzz [--seed N] [--iters N] [--last FILE]`. Fuzzer
  determinista de `frontmatter.parse_frontmatter`,
  `markdown.render_markdown` y `template.render_template`; guarda el último
  caso antes de cada llamada para reproducir un fallo.
- `ssg/scripts/test.sh`: compila, ejecuta los self-tests, prueba fixtures,
  determinismo, incremental, diagnósticos, CLI, límites y fuzzer (500
  iteraciones, semilla 12345).
- `ssg/scripts/bench.sh`: compila el medidor Rust `tools/measure.rs` y ejecuta
  los escenarios de `BENCHMARKS.md`; variables `BENCH_SIZES`, `BENCH_JOBS`,
  `BENCH_OUT`, `BENCH_KEEP=1`.
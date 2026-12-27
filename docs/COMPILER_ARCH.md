# Arquitectura del compilador y rendimiento

Documento de la Fase 3 (`docs/AUDIT.md` y `docs/MEMORY_MODEL.md` son las fases previas).
Rama `phase3-perf`; checkpoints anteriores intactos.

Nota de método: la búsqueda web no está disponible en esta sesión (HTTP 402), así que
las referencias al estado del arte se describen de memoria y sin citas verificables online.

---

## 1. Mapa del pipeline

```
texto
  └─ lexer.rs      tokens con Span {start,end,line,col}
      └─ parser.rs AST (ast.rs: Program { fns, structs, enums, imports })
          └─ codegen/mod.rs   tipos QT, scopes, ownership, typedefs, ownership_fns
             codegen/expr.rs  expresiones, métodos, stdlib
             codegen/stmt.rs  sentencias, match, asignación
             └─ C (4.2 MB en un programa de 22k líneas Quill)
                 └─ cc -O2 | -O3 -DNDEBUG -flto  → binario
                     runtime/quill_rt.{h,c} (se compila una vez y se cachea)
```

No hay IR ni fase semántica separada: el chequeo de tipos ocurre durante el codegen.
Diagnósticos en texto o JSON (`--json`), AST en JSON (`quill ast`, `--full`).

## 2. Profiling (medido en esta máquina)

Programa sintético: 22.003 líneas, 2.000 funciones, 2 structs/enums, 4.2 MB de C generado.

| Fase | Tiempo |
|---|---|
| `quill check` (lex+parse+tipos+codegen, sin C) | ~90 ms |
| `gcc -O0` del C generado | 3.2 s |
| `gcc -O2` del C generado | 8.4 s |
| `gcc -O3` del C generado | 8.7 s |
| `gcc -O2 -flto` del C generado | 2.0 s |
| `quill build` total (-O2) | ~8.6 s |
| `quill build --release` total (-O3+LTO) | ~2.6 s |

Conclusión: **el cuello de botella de compilación es el compilador C, no el frontend**
(90 ms vs segundos). LTO reduce el tiempo total en este caso porque gcc hace menos
trabajo por unidad de traducción y lo difiere al linker. El frontend es lineal para
22k líneas; el hash de símbolos y scopes no aparece como coste dominante.

## 3. Optimización de ejecución

### 3.1 Reference counting (bench/mem: 3M push/pop de strings compartidas)

| Configuración | Tiempo |
|---|---|
| Inicial (Fase 2, workload no equivalente) | 43 ms |
| Retención selectiva del receptor (workload no equivalente) | 22 ms |
| Workload equivalente, sin LTO | 12 ms |
| Workload equivalente, + LTO en release | **6 ms** |
| C equivalente (strdup/free) | 13 ms |
| Rust `Rc` | 6 ms |

(Workload equivalente en los tres lenguajes: un push o un pop por iteración, 3M
iteraciones.) Las dos primeras filas son históricas y se midieron con un workload
distinto; no son comparables directamente con el resto.

Causa del overhead inicial: cada operación de contenedor emitía llamadas externas
`q_*_retain/release` (sin inlining entre TUs) y varios retains de receptor redundantes.
Con LTO esas funciones se inlinean y el RC queda a la altura de `Rc`.

### 3.2 Benchmarks multi-dominio (bench/containers: 2M iteraciones)

| Lenguaje | Tiempo | Nota |
|---|---|---|
| Quill | ~66 ms |  |
| Rust | ~39 ms | `Vec`/`HashMap`/`String` |
| C | ~9 ms | array dinámico + hash abierto simple |

Quill ~1.7× Rust y ~7× C. Causas identificadas, no misterios:
- `s = s + "x"` asigna una cadena nueva cada vez (sin reutilización in-place); Rust
  `String + &str` reutiliza el buffer. Es la optimización de mayor retorno pendiente.
- El hash de claves es FNV genérico sobre bytes, no un hash especializado.
- El enum `E` con variante `str` pasa por `q_ret_/q_drop_` por iteración (LTO lo mitiga).

### 3.3 Bench escalar (bench/bench: bucle de 200M + fib(34))

Quill 0.169–0.174 s ≈ C -O3 ≈ Rust -O. `-march=native`, LTO y PGO no cambian nada
(171–173 ms, ruido): el código ya está en el óptimo del optimizador y el workload no
tiene llamadas al runtime. Son técnicas sin retorno aquí y se mantienen como opción.

## 4. ¿IR propio? ¿LLVM? ¿múltiples backends?

Comparación con evidencia:

1. **Quill → C → cc** (actual): código máquina al nivel de C/Rust en escalar; el
   optimizador es maduro; el coste es el tiempo de compilación del C y el volumen.
2. **Quill → IR propio → C**: no mejora el código máquina salvo que el IR habilite
   transformaciones que gcc no puede hacer (p.ej. eliminación de retains guiada por
   ownership/alias). Ese es el único argumento fuerte, y se puede atacar con análisis
   en el codegen actual sin IR completo (como se hizo con la retención selectiva).
3. **Quill → IR propio → LLVM**: máximo control y JIT posible, pero coste de
   implementación enorme y sin evidencia de que supere a gcc -O3 en estos workloads.
4. **IR propio → múltiples backends**: útil para WASM/otros targets, pero prematuro
   sin un IR validado.

**Decisión**: mantener C como backend único. Un IR SSA se justifica cuando haya un
conjunto de optimizaciones demostrablemente imposibles sin él (RC elimination global,
escape analysis, especialización). Hoy el mayor retorno está en optimizaciones
locales del codegen (concat in-place, hash especializado, elisión de retains) que no
requieren IR. El diseño del IR queda documentado como camino para cuando esas
optimizaciones se agoten, con criterios de aceptación en `docs/ROADMAP.md`.

## 5. Velocidad de compilación

- Frontend 90 ms/22k líneas: no es el problema.
- `quill build` reutiliza el objeto cacheado direccionado por contenido:
  `quill_rt_obj_<cc>_<hash>.o` en debug y `quill_rt_lto_<cc>_<hash>.o` en
  release, donde `<hash>` es FNV-1a de los fuentes embebidos del runtime y su
  cabecera (LTO y no-LTO no se mezclan, los objetos LTO no se comparten entre
  compiladores distintos y un cambio de runtime produce un objeto nuevo sin
  depender de la resolución de mtime).
- Los builds del mismo proyecto se serializan con un lock de fichero
  (`.quill/build.lock`, `File::lock` de la std de Rust) y el runtime, el C
  generado, el objeto y el binario se escriben a temporales únicos y se
  renombran atómicamente.
- LTO en release: en este repo reduce el tiempo total; en proyectos grandes puede
  aumentar el link, por eso es solo en `--release`.
- Futuro: caché por hash de contenido del C generado, compilación incremental por
  módulo, paralelizar la compilación de módulos independientes.

## 6. Herramientas AI-first

- `quill ast --full`: AST completo en JSON (`schema: quill-ast/1`) con sentencias,
  expresiones, patrones y spans por nodo (byte `start`/`end`, línea y columna).
  Los brazos de `match` aún no emiten su span propio (gap conocido del esquema v1).
  Es la base para refactors verificados.
- `quill check --json`: diagnósticos estructurados.
- Pendiente (roadmap): índices de símbolos, información de ownership/préstamos por
  nodo, consultas ("¿por qué hay un retain aquí?"), refactor con verificación previa.

## 7. Límites y riesgos

- El bench de contenedores muestra que Quill aún está a 1.7× de Rust: el modelo de
  memoria no es el único coste, también el codegen de concatenación y el hash.
- LTO aumenta el tiempo de link en proyectos grandes.
- No hay IR: las optimizaciones interprocedurales quedan limitadas a lo que gcc haga
  sobre el C generado.
- Los benchmarks son de una sola máquina y un solo compilador (gcc 16).

---

# Fase 8 · Optimización de ownership, temporales e identidad (rama `phase8-perf`)

Experimentos secuenciales e independientes sobre el codegen y el runtime, con baseline
reproducible (10 workloads × 21 rondas intercaladas) y paridad de salida verificada.
Nada cambia la semántica ni el modelo de memoria; las unidades aceptadas son análisis
locales conservadores en el codegen actual (sin IR).

## 1. Baseline y método

- `runtime/quill_rt.c`: RC no atómico con ganchos `retain/release`; literales
  inmortales (`rc = INT64_MAX/2`).
- Baseline medido (ms, mediana intercalada): scalar 185.5, calls 27.0, recursion 2.4,
  arrays 2.2, maps 29.5, strings 5.4, shared 5.9, temporaries 96.7, temporaries2 23.8,
  ownership 10.7. Compilación sintética ~15 ms de frontend + ~563 ms de `cc` (97 %).
- Inspección del C generado: guards `retain/release` alrededor de literales inmortales,
  retains de más al final del uso de variables locales, y un **UAF preexistente** de
  orden de liberación al evaluar expresiones de retorno (confirmado con ASan).

## 2. Unidades evaluadas

### A · Fundamento del análisis de ownership (aceptado)
Base del análisis conservador de uso/escape ya existente en el codegen; sin IR nuevo.

### B · Optimización estática de ownership (aceptado)
- **B1**: elisión de guards de literales inmortales (`q_lit_N`) en binarios, métodos,
  `one` y `retain_if_later_mutates`.
- **B2**: movimiento de último uso conservador (`move_candidates`/`try_move_marked`):
  solo variables declaradas en sentencias directas en línea recta, con una única
  mención, sin menciones posteriores, fuera de `ensures` y con ramas/loops excluidos
  del marcado. Solo consume en `take()`, donde la propiedad cambia de mano.
- **Corrección de UAF preexistente**: `emit_return_value` materializa el valor de
  retorno no owned antes de liberar locales/temporales; los `ensures` evalúan con los
  candidatos a move suspendidos.
- Resultado intercalado vs baseline: temporaries −8.0 %, ownership −40.6 %, strings
  −3.5 %, recursion −5.4 %, resto dentro de ruido; C generado y compilación sin cambios.

### C · Optimización de temporales e identidad de strings (aceptado)
Rutas de identidad en `runtime/quill_rt.c`: `q_str_concat` con cadena vacía devuelve el
otro operando retenido, `q_str_slice` de rango completo retiene el original,
`q_str_repeat(1)` retiene, y `q_str_trim` sin cambios hereda la ruta de `slice`.
Siempre incrementan el RC, así que `q_str_append` (que solo muta con `rc == 1`) sigue
copiando ante cualquier alias. Resultado vs B: temporaries −3.9 %, resto en ruido.

### D · Análisis de escape para parámetros (aceptado)
`FnSig.borrow` / `param_escapes_in_fn`: un parámetro se pasa por préstamo solo si el
callee no lo almacena, retorna (incluida la tail expression), asigna, pasa a calls,
usa como default de `get_or`, ni en `requires`/`ensures`. El caller conserva la
propiedad; si el argumento no es una raíz local (campo/índice/temporal) el call-site
lo retiene durante la llamada. Resultado vs C: temporaries −1.3 %, ownership −1.7 %,
resto en ruido.

### E · Contenedores / copy-on-write (rechazado)
Prototipo de aliasing observable: `let b = a; b.push(2)` muestra `2 2` (los
contenedores son mutables compartidos). Introducir COW cambiaría la semántica del
lenguaje (decisión de la Fase 2: aliasing mutuo visible). Queda como dirección de largo
plazo para concurrencia, no como optimización local.

### F · Representación intermedia / IR (diferido)
Medición: ~97 % del tiempo de compilación es `cc` (563 ms de 579 ms; frontend ~15 ms).
Un IR propio solo se justifica por optimizaciones que el C no pueda expresar (RC global
tipo Perceus, escape interprocedural). Las optimizaciones locales con retorno ya se
capturaron en B–D sin IR. Se mantiene el backend C.

### G · Compilación incremental (diferido, prototipo medido)
Prototipo descartable de caché por hash de contenido del C generado + compilador +
flags: build sin cambios 579 ms → 23.5 ms (medido con un `cc` no-op para aislar el
frontend). No se integra aún: falta invalidación robusta de módulos importados,
runtime/objetos cacheados, flags y limpieza; el trabajo de integración es mayor que el
riesgo actual. Criterio de aceptación futuro documentado en `docs/ROADMAP.md`.

### Rechazado previo: alternativas de aritmética checked
`__builtin_add_overflow` ya es óptimo/tied frente a manual/xor/i128/volatile/asm
(GCC 184.6 ms vs variantes más lentas); `q_panic` ya está marcado `QUILL_NORETURN`.
Se mantiene el builtin.

## 3. Resultado acumulado (baseline → final, 21 rondas intercaladas)

| Workload | Baseline (ms) | Final (ms) | Δ |
|---|---:|---:|---:|
| temporaries | 97.22 | 84.69 | −12.89 % |
| ownership | 10.63 | 6.24 | −41.33 % |
| recursion | 2.39 | 2.32 | −2.77 % |
| temporaries2 | 23.86 | 23.58 | −1.17 % |
| strings | 5.33 | 5.28 | −0.94 % |
| arrays | 2.23 | 2.22 | −0.72 % |
| calls | 26.82 | 26.74 | −0.29 % |
| scalar/maps/shared | — | — | ≤ +0.6 % (ruido) |

Paridad de salida OK en los 10 workloads. Compilación sintética y tamaño del C/binaro
sin cambios apreciables.

## 4. Verificación y riesgos

- `cargo test --release`, `quill test tests/` (16), ASan+UBSan+LSan con GCC y Clang
  (7 tests de memoria, incluidos `move_opt`, `string_identity`, `borrow_params`),
  aritmética GCC/Clang, overflow fallback GCC/Clang, fuzz 100k, mutation testing (7/7),
  `scripts/validate.sh` completo.
- Revisión independiente estática (agente revisor, modelo distinto al implementador):
  APROBADO con observaciones; se corrigieron la tail-expression como escape y el
  argumento default de `get_or`, y se añadió test de tail-return.
- Límites: el análisis de préstamo de parámetros es intraprocedural y conservador; no
  promete inmutabilidad del receptor (un contenedor prestado sigue siendo mutable
  compartido). El UAF de orden de retorno era preexistente y queda cubierto por test.

---

# Fase 6 · Corrección del compilador, construcción de Maps y optimización semántica

Rama `phase6-compiler-construction` (baseline `phase5-map-runtime`).
Lo marcado como **medido** se ejecutó en esta máquina; lo demás se indica.

## 1. Coste de construcción de Maps

**Medido** (`bench/map_ops.quill`, 3M inserciones de claves nuevas, Quill vs Rust `HashMap`):

| Configuración | Tiempo |
|---|---|
| Crecimiento automático (baseline) | 304 ms |
| · tras reserva explícita (`Map.reserve(3M)`) | 191 ms |
| · tras búsqueda de hueco en una sola pasada | 292 ms total / 168 ms reservado |
| Rust | 109 ms |

Descomposición (medida por diferencia): el crecimiento y rehash cuestan ~113 ms de los 304
(~37 %); el resto es el camino de inserción (hash + probing + copia + hooks).

Cambios adoptados:
- `q_map_reserve` y método `Map.reserve(n)` (cap manteniendo load ≤ 0.7).
- `q_map_find_slot` devuelve además el primer hueco de la sonda: la inserción ya no recorre
  el cluster dos veces.

No adoptados (con motivo):
- **Load factor 0.85** (fase 5): inserción algo mejor pero lookups mucho peores (miss 103 → 240 ms).
- **Crecimiento 1.5×**: menos memoria final pero más rehashes; el rehash ya es el 37 % del coste.
- **Rehash incremental**: complejidad alta (slots partidos, lecturas durante migración) sin
  ventaja demostrada frente a reserva + rehash monótono.
- **Especialización de Map por tipo de clave** (map de int con tabla directa): posible, pero
  cambia la semántica de memoria y el tamaño del runtime; pendiente de prototipo con evidencia.

## 2. keys() y values()

**Medido**: `keys()` de 3M claves: ~32–36 ms; Rust ~6 ms. La escritura directa en el buffer de
salida no cambió el tiempo: el coste es recorrer la tabla (8M slots × stride 24 = 192 MB,
mientras Rust usa ~68 MB), no la llamada por elemento. Con load 0.7 y potencia de dos el
cap real queda al 37,5 % de ocupación. Reducirlo exigiría `fastmod` (capacidad no potencia
de dos) o un load factor peor para lookups: no se adopta sin evidencia. `values()` es
idéntico. Limitación documentada.

## 3. Límites numéricos e i64::MIN

Reglas del lenguaje (documentadas e implementadas):
- Un literal decimal que no cabe en i64 se tokeniza como magnitud (`BigInt(u64)`).
- `-9223372036854775808` es válido: el parser aplica el signo sobre la magnitud exacta de
  i64::MIN (no es una excepción textual: es el tratamiento coherente del signo).
- Cualquier otra magnitud fuera de rango (positiva o negativa) es error de compilación.
- La negación de un int en runtime está comprobada (`q_neg_i`): `-i64::MIN` panica.
- La aritmética `+ - *` de int sigue el modelo de C (overflow es comportamiento indefinido):
  es la regla actual, documentada como deuda; la propuesta es aritmética comprobada con
  `__builtin_*_overflow` en debug (pendiente de medir el impacto en el bench escalar).
- Floats: literales no finitos se rechazan (`1e400`).

## 4. Reglas de nombres

Reglas implementadas (mismo módulo): dos funciones no pueden compartir nombre (`E022`), dos
tipos tampoco (`E023`) y un nombre no puede ser función y tipo a la vez (`E024`).
Entre módulos los nombres son independientes (mangle `Q_mod__T` / `qf_mod_f`) y el uso sin
cualificar se resuelve por: módulo propio → único módulo importado → raíz; ambigüedad = `E104`.
El namespace de tipos y el de funciones son independientes en C, pero compartir nombre en
Quill se diagnostica para evitar ambigüedad en expresiones como `E.V` frente a `E(...)`.

## 5. Limitaciones de expresiones

`Map.new()` necesita el tipo K,V, que solo existe en la anotación: es una consecuencia de la
inferencia unidireccional del codegen (no un caso aislado). `return Map.new();` o
`S { m: Map.new() }` no tienen tipo esperado propagado. Alternativas:
(a) propagación de tipo esperado (inferencia bidireccional) en todo el codegen: correcta pero
refactor grande y con riesgo; (b) sintaxis explícita `Map[int, int].new()`: cambio de parser;
(c) mantener la restricción. Se mantiene (c) por ahora; la opción (a) queda en el roadmap.
No se reformó la sintaxis.

## 6. Optimizaciones del compilador y soundness

La fusión `has`+`[k]` (fase 5) tiene condiciones explícitas y casos negativos en tests.
Otras optimizaciones (CSE, constant folding, DCE, inlining) ya las realiza `gcc` sobre el C
generado; duplicarlas en Quill no aporta sin un IR que permita algo que gcc no puede ver
(eliminación de RC guiada por ownership, escape analysis). Conclusión: no se añaden pases
frágiles; el valor está en las transformaciones que el C no puede hacer, que es donde está
la fusión. Un IR propio sigue justificándose solo por esas optimizaciones (ver §4 arriba).

## 7. Herramientas AI-first

- `quill ast --full` (fase 3): AST completo versionado con spans.
- `quill symbols --json` (nueva): índice por módulo con imports, funciones (firma y
  referencias con línea), structs y enums. Es información de símbolos, no de tipos
  resueltos: los tipos resueltos quedan en el roadmap.

## 8. Auditoría del frontend

Defectos encontrados y resueltos en esta fase: literal i64::MIN, colisión silenciosa de
nombres, y los de fases anteriores (orden de módulos, ambigüedad, unidad en campos).
Pendientes: `Map.new()` no como inicializador, atribución del archivo por diagnóstico,
`quill ast` sin tipos resueltos.

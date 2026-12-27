# Roadmap técnico de Quill

Derivado de `docs/AUDIT.md`. Cada propuesta incluye problema, estado, alternativas,
arquitectura recomendada, impactos, archivos, riesgos, tests y criterios de aceptación.

---

## Fase A · Seguridad de memoria (crítica, bloqueante)

### A1. Liberación y retención de campos en structs/enums (M4)

- **Problema**: `Q_Named` se copia por bits sin retener ni liberar sus campos refcounted. Cada copia comparte `QStr/QArr/QMap/QJson` con un solo rc → leaks garantizados y double-free en cuanto se implemente la liberación sin retain.
- **Estado**: no se libera nada (leak documentado en el README). 11.7 MB/100k en un match sobre enum.
- **Alternativas**: (a) seguir copiando por valor y no liberar (hoy, inseguro a largo plazo); (b) mover estricto: los valores Named se consumen al pasarse, prohibido aliasar; (c) ownership field-wise con retain en copia y drop en el fin de vida (recomendado); (d) borrow checking completo (fuera de alcance ahora).
- **Arquitectura recomendada**: generar por tipo `q_ret_Q_T(T v) -> T` y `q_drop_Q_T(T *v)` (structs: campo a campo; enums: `switch (tag)` sobre la variante activa; anidados: llamadas a los tipos internos; tolerantes a `NULL`/`{0}`). El codegen: `take()` retiene Named, `release_call()` invoca el drop, los literales de struct/enum pasan a ser temps con ownership, los bindings de match son préstamos y el scrutinee es dueño hasta el final del match.
- **Rendimiento**: un retain/drop por copia de struct (barato: pocos campos). Se mitiga con elisión cuando el valor es un temp único (moved).
- **Seguridad**: cierra leaks y evita el double-free latente.
- **Archivos**: `src/codegen/mod.rs` (QT, Var/Temp, scopes, typedefs, generate), `expr.rs` (take, struct/enum lit, index), `stmt.rs` (match, for, asignación de campo).
- **Riesgos**: doble drop en caminos `return/break/continue`, bindings que escapan del match, params que se liberan y luego se usan. Mitigación: tests ASan de todos los caminos.
- **Tests**: `tests/memory/*.quill` compilados con ASan; casos: struct con str en variable/return/param/match/array; enum con str; anidados; asignación de campo; break/continue.
- **Aceptación**: 0 errores ASan/LSan en la suite de memoria; los 3 tests existentes siguen pasando; el bench no regresa más de un 5 %.
- **Limitación que queda documentada**: arrays/maps de structs con campos ref (el `QArr` no conoce los drops de tipos del programa). Se resuelve en A2.

### A2. Destructores para contenedores de tipos del usuario

- **Problema**: `QArr`/`QMap` solo saben liberar elementos de kind primitivo/str/arr/map/json. Un `[Person]` no libera los campos de cada Person.
- **Alternativas**: (a) añadir `void (*drop)(void*)` al `QArr`/`QMap` y pasarlo desde el codegen; (b) registrar el kind en un tabla global del runtime; (c) no soportarlo y prohibir structs con refs en arrays.
- **Recomendación**: (a) con un puntero de drop opcional por contenedor; coste de 8 bytes y una llamada indirecta solo cuando existe.
- **Aceptación**: ASan limpio en `[Person]` y `Map[str, Person]` creados/liberados 100k veces.

### A3. Préstamos bien definidos en contenedores (M7)

- **Problema**: `map.get/index` devuelven un valor sin retener mientras `get_or/keys/values` retienen. Cualquier mutación del contenedor mientras se usa el préstamo es UAF.
- **Recomendación**: documentar "accesos a contenedor devuelven préstamo válido mientras el contenedor no se mute", y hacer que `take()` retenga siempre en la asignación (ya ocurre) + retener antes de liberar en `q_map_set_raw/q_arr_set_raw` (A4). Corto plazo: no prometer más.
- **Aceptación**: `m[k] = m[k]`, `m.set(k, m.get(k))`, `a[0] = a[0]` sin ASan.

### A4. Retener antes de liberar en runtime (M2, M14)

- **Archivos**: `runtime/quill_rt.c` (`q_map_set_raw`, `q_arr_set_raw`).
- **Riesgo**: bajo; mismo número de retain/release neto.

### A5. Overflow aritmético en allocations (M5)

- **Archivos**: `runtime/quill_rt.c` (`q_str_repeat`, `q_str_concat_n`, `q_str_replace`, `q_arr_push_raw`).
- **Arquitectura**: helper `q_check_mul/add` que detecte overflow y llame a `oom()`/panic en lugar de asignar de menos.
- **Aceptación**: ASan+UBSan limpio con `repeat(2^61)`, concatenaciones gigantes, `replace` que encoge.

### A6. Binding de `for` (M3)

- **Arquitectura**: el elemento se toma prestado con retain (para tipos managed) y se libera al final de cada iteración. Alternativa más barata: iterar sobre una copia del array (O(n) memoria) — descartada por coste.
- **Rendimiento**: +1 retain/release por elemento en arrays de refs.
- **Aceptación**: el caso `for s in a { a.clear(); s.len() }` es seguro (valor estable) o se detecta como error; ASan limpio.

### A7. Codegen inválido de `[v; n]` como expresión (M6)

- **Archivos**: `src/codegen/expr.rs` (ArrayRepeat).
- **Aceptación**: `sum([0; 5])` compila y da 15.

---

## Fase B · Rendimiento

### B1. Iteración de map O(n) (M8)
Añadir `q_map_keys_into/q_map_vals_into` que recorran el map una vez. Aceptación: 50k claves < 50 ms.

### B2. StringBuilder en runtime
Un `QStrBuilder` para `q_str_join`, `q_str_join_arr`, escape y serialización JSON. Aceptación: serializar un JSON de 1 MB no es cuadrático.

### B3. Elisión de retains
Cuando un valor es un temp recién creado y único, `take()` no debe retener. Métrica: contar retain/release en el C generado de los tests; objetivo -30 % en código típico.

### B4. Benchmark honesto
Ampliar `bench/` con workloads de strings, maps y structs (donde el RC pesa), medir RSS y usar `hyperfine` si está. Aceptación: el README reporta por workload y no solo el bucle escalar.

---

## Fase C · Corrección y tipos

### C1. Namespacing de tipos por módulo
Mangle de typedefs `Q_mod_Type` y tablas por (módulo, nombre). Riesgo: tocar todos los sitios de `QT::Named`. Aceptación: dos módulos con `struct Config` compilan y no colisionan.

### C2. Detección de duplicados
Error de compilación si dos struct/enum comparten nombre en el mismo módulo, o si colisionan con el runtime (`QStr`, `QArr`, `QMap`, `QJson`).

### C3. UTF-8 correcto
`char_at`/índice de string por code point o por byte documentado; `len` unificado. Aceptación: tests con "ñ", emoji, y combinaciones.

### C4. `read_file` sin fseek
Leer en streaming para pipes.

---

## Fase D · Herramientas AI-first

### D1. AST JSON v1 completo
Esquema versionado: `{"schema":"quill-ast/1","kind":"program",...,"expr":{"id":..,"kind":..,"span":{"start":..,"end":..,"line":..,"col":..},"ty":".."}}`. Cuerpos completos, ids estables por nodo, tipos resueltos opcionales (`--types`). Aceptación: un agente puede localizar cada nodo por id y span; test golden de esquema.

### D2. Índice de símbolos
`quill symbols --json`: definiciones, referencias, imports, exports, tipos. Aceptación: navegar el repo entero y clasificar cada identificador.

### D3. Refactor verificado
`quill apply <json-patch> --verify`: parsea, aplica, recompila y ejecuta tests en un directorio temporal; solo escribe si todo pasa; devuelve diff y diagnóstico JSON. Alternativa más simple: `quill fmt --check` + diff textual con recompilación. Aceptación: un refactor con error de tipos no toca el archivo.

### D4. Contratos estáticos
Anotaciones de invariantes y comprobación por rangos/flujo simple (no un SMT completo al principio). Aceptación: `requires { n >= 0 }` + `fact(n)` demuestra `result >= 1` para el caso del test.

### D5. Servidor MCP
`quill mcp` exponiendo ast/symbols/check/apply a agentes. Aceptación: round-trip con un cliente MCP.

---

## Fase E · Lenguaje

### E1. Genéricos
Monomorphization con límites; sintaxis `fn id[T](x: T) -> T`, structs y enums genéricos. Impacto: code bloat; mitigar con límites y especializaciones.

### E2. Traits
`trait`, `impl`, métodos estáticos (monomorphized) y `dyn` con vtable. Interacciona con genéricos.

### E3. Errores
`Result[T, E]` como enum predefinido + `?` con conversión de errores. Sin excepciones.

### E4. Concurrencia
Hilos con `spawn`, canales, y la regla "no compartir valores RC entre hilos" (RC no atómico). `Send`/`Sync`-like en el checker. Antes de esto hay que decidir si el RC se vuelve atómico bajo `Arc`.

### E5. Networking
TCP/UDP en la stdlib con `Result`; TLS externo.

### E6. Interop
Documentar el contrato de ownership en `extern fn` (quién libera cada QStr) y permitir `extern type`.

---

## Orden recomendado

```
A (memoria) → B1/B2/B4 (rendimiento medible) → C1/C2 (tipos por módulo) →
D1/D2 (AST y símbolos) → D3 (refactor verificado) → E3 (errores) →
E1/E2 (genéricos y traits) → E4/E5 (concurrencia y red) → D4/D5
```

## Cambios realizados en esta sesión

Rama `fix/memory-safety` (baseline intacto en `audit-baseline`): A1 completo, A2 completo
(incluidos `copy`/`slice`), A3 parcial (préstamo documentado + retain antes de
liberar), A4, A5, A6, A7 y B1. Ver la tabla de validación en `docs/AUDIT.md`.

## Fase 2 · Memoria (rama `phase2-memory`)

Modelo y decisión: `docs/MEMORY_MODEL.md`.

- **Contrato de préstamo**: el receptor prestado de un método se retiene durante la
  llamada. Documentado formalmente.
- **Claves de Map de tipos propios**: hash/eq generados, kretain/kdrop, tamaño de
  clave correcto, error estático si el tipo no es hasheable.
- **UTF-8**: `char_at`/`chars()`/`char_len()` por code points; almacenamiento en bytes.
- **Namespacing**: tipos por `mod::Tipo`, mangle C, resolución determinista por imports,
  errores de ambigüedad y de módulo duplicado. El harness de tests compila junto al
  archivo para que los imports relativos funcionen.
- **Ciclos**: auto-inserción rechazada siempre; ciclos indirectos de `Json` detectados
  en debug. `Weak[T]` y colector de trial-deletion: diseñados, no implementados.
- **Verificación**: fuzz determinista (frontend + runtime), mutation checking,
  benchmark de RC (Quill vs C vs Rust Rc).

## Fase 4 · Contenedores y stdlib (rama `phase4-stdlib`)

Auditoría y decisiones: `docs/STDLIB.md`.

- Descomposición del bench: el Map era el 92 % del tiempo.
- Map: fast path de hash/igualdad para claves de 8 bytes y layout entrelazado por
  slot (churn 78 → 65 ms; benches 65 → 46 ms).
- Strings: capacidad amortizada y append in-place para `s = s + x`/`s += x`;
  `json.stringify` + `join` de 100k: 5.265 → 10 ms.
- Evaluado y no adoptado: SSO, Robin Hood/SwissTable, iteradores lazy (sin
  closures/genéricos), bounds-check elimination.

## Fase 5 · Map y runtime (rama `phase5-map-runtime`)

Auditoría y perfil: `docs/STDLIB.md` §9.

- Perfil granular por operación (Quill vs Rust) en `bench/map_ops.{quill,rs}`.
- Prototipo aislado: probing y load factor no son el cuello (Robin Hood descartado).
- Fusión `has`+`[k]` en el compilador cuando es semánticamente seguro.
- `q_arr_reserve` + `array.reserve(n)`; `clear()` rápido.
- Auditoría de casos límite del Map (`tests/map_edge_test.quill`).

## Fase 6 · Corrección y semántica (rama `phase6-compiler-construction`)

Detalle en `docs/COMPILER_ARCH.md` (sección Fase 6).

- Inserción de Map: reserva + búsqueda de hueco en una pasada (304 → 292 ms total,
  168 ms con reserva); crecimiento/ rehash ~37 % del coste, identificado.
- i64::MIN representable; literales fuera de rango rechazados; negación comprobada.
- Reglas y diagnósticos de nombres duplicados (E022/E023/E024).
- `quill symbols --json`.
- Limitación de `Map.new()` documentada como inferencia unidireccional (no reformada).

## Deuda prioritaria M1 · Conversión de strings a números (saturante en silencio)

Estado: **integradas U1 y su validación; M1 pendiente**.

Rutas afectadas (todas usan `strtoll`/`strtod` sin comprobar `errno == ERANGE`):

| Ruta | Ubicación | Ejemplo reproducido |
|---|---|---|
| `str.to_int`, `int(str)` | `q_str_to_int`, `runtime/quill_rt.c:298` (strtoll :312) | `"9223372036854775808".to_int()` → `9223372036854775807` |
| `str.to_float`, `float(str)` | `q_str_to_float`, `runtime/quill_rt.c:320` (strtod :328) | `"1e400".to_float()` → `inf` con `ok=true` |
| parseo numérico de JSON | `qjp_value`, `runtime/quill_rt.c` (`strtoll`/`strtod`) | un entero JSON gigante satura; un float gigante da `inf` |

Underflow: `"-9223372036854775809".to_int()` → `i64::MIN`; `"-1e400".to_float()` → `-inf`.
También afecta a `q_json_as_int`/`q_json_as_float` cuando el valor JSON es string.

Requisitos de la corrección (unidad propia, antes de `Result[T,E]` porque `?` se apoyará en
`to_int`):

- Definir una semántica coherente para: conversión inválida (caracteres), overflow,
  underflow, NaN textual y `inf` representable.
- `ERANGE` con resultado finito saturado → error de conversión (`ok=false`), no saturación.
- `ERANGE` con `±inf` de `strtod`: decidir explícitamente si `inf` es un valor válido o un
  error (no confundir "infinito representable" con "overflow de conversión").
- Propagar a `q_parse_int`/`q_parse_float` (que hoy panican si `!ok`, correcto una vez
  `ok` sea fiable) y al parser JSON.
- Tests de límites: `±(2^63-1)`, `±2^63`, `±(2^63+1)`, 40 dígitos, `"1e400"`, `"-1e400"`,
  `"inf"`, `"nan"`, `""`, `" 42 "`.

No se implementa en esta integración (instrucción explícita).

## Próxima unidad U2 · Mangling inyectivo

Estado: **no implementada; plan preparado**.

- Problema: `qf_{mod}__{name}` colisiona (`a__foo` en raíz vs `foo` en módulo `a`) y las
  `extern fn` con cuerpo comparten el nombre C entre módulos.
- Archivos: `src/codegen/mod.rs` (`register_program`, construcción de `mangle`, prototipos
  en `generate`).
- Reglas propuestas: mangle con longitud-prefijo (`qf_{len(mod)}_{mod}_{name}`, raíz
  `qf_0_{name}`) para tipos y funciones internas; las funciones `export` conservan su
  nombre ABI y dos módulos con la misma export deben diagnosticarse, no manglearse.
- Tests: `a` con `fn b__f` vs `a__b` con `fn f` deben manglear distinto; export duplicado
  debe ser error.
- Rollback: un commit; los artefactos `.quill/` se regeneran.

### Pendiente inmediato

- A3 completo: checker estático de exclusividad.
- `Weak[T]` y colector de ciclos para contenedores built-in.
- B2 (StringBuilder), B3 (elisión de retains; base local implementada en Fase 8,
  ver `docs/COMPILER_ARCH.md`), B4 (benchmarks de memoria).
- C3 completo: tablas Unicode (upper/lower, graphemes).
- D (herramientas AI-first), E (genéricos, traits, errores, concurrencia, red).
- Fase 8: caché de compilación incremental por hash (prototipo medido: 579 ms →
  23,5 ms en build sin cambios) pendiente de invalidación robusta de módulos, runtime,
  objetos y flags; IR propio diferido (el frontend es ~3 % del tiempo de build);
  COW de contenedores rechazado por cambio de semántica.

## Fase 3 · Arquitectura del compilador y rendimiento (rama `phase3-perf`)

Análisis y decisión: `docs/COMPILER_ARCH.md`.

- Perfilado: frontend ~90 ms/22k líneas; el cuello de compilación es `gcc` sobre el
  C generado (2.0–8.7 s según flags). Decisión: mantener el backend C.
- LTO en `--release`: bench de RC 6 ms (igual que Rust `Rc`); bench escalar sin cambio.
- Retención selectiva del receptor: elimina retains redundantes del bench de RC.
- Benchmarks multi-dominio añadidos (contenedores, strings, structs, enums) en
  Quill, C y Rust; `quill ast --full` (AST JSON completo con spans).
- Evaluado y descartado por ahora: IR propio/LLVM (sin evidencia de mejora en el
  código máquina; se justificaría para RC elimination global).


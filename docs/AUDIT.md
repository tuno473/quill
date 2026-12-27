# Auditoría arquitectónica de Quill

Estado del arte, hallazgos verificados y conclusiones. Realizada sobre `quill` v0.1.0
(compilador Rust → C, runtime C con reference counting).

Todo hallazgo marcado **verificado** se reprodujo en esta máquina con AddressSanitizer +
UndefinedBehaviorSanitizer sobre el C generado (`cc -fsanitize=address,undefined -O1 -g`).
Las cifras de rendimiento se midieron 2–3 veces y se repiten.

---

## Fase 1 · Arquitectura real (mapa)

Compilador de 7.4 klíneas, sin dependencias externas (`Cargo.toml` vacío).

```
src/main.rs        CLI, resolución de módulos, cache .quill/, invocación del C compiler
src/lexer.rs       UTF-8 -> tokens con spans (byte, línea, columna)
src/parser.rs      tokens -> AST (Program { fns, structs, enums, imports })
src/ast.rs         AST + Ty
src/codegen/mod.rs tipos QT, scopes/vars/temps, refcount, typedefs, PROLOGUE, generate()
src/codegen/expr.rs expresiones, métodos, stdlib, inferencia local
src/codegen/stmt.rs  sentencias, asignación, match
src/fmt.rs         formateador por líneas (indentación por llaves)
runtime/quill_rt.h/.c  runtime C: QStr/QArr/QMap/QJson, IO, fs, os, time, math
```

No existe una fase semántica separada ni IR: el chequeo de tipos ocurre dentro del
codegen (`Gen::resolve_ty`, `gen_expr` con diagnósticos E1xx/E3xx). El pipeline real es:

```
texto → lexer → parser → codegen (tipos + ownership + C) → cc -O2/-O3 → binario
                              ↘ diagnósticos (human | --json)
```

El modelo de memoria es **reference counting manual insertado por el codegen**:
`Var`/`Temp` llevan `owned`/`moved`/`released`, los scopes emiten `release` al salir y
los caminos de salida (`return`, `break`, `continue`) emiten releases explícitos.
Solo `str`, `[T]`, `Map`, `Json` son refcounted; structs y enums son copias por valor.

Módulos: archivos planos (`import foo;` → `foo.quill`) con mangle de funciones por módulo
(`qf_mod_fn`), pero **los tipos no están namespaced** (`HashMap<String, ...>` global).
Contratos (`requires`/`ensures`) se comprueban en runtime.

---

## Fase 2 · Seguridad de memoria

### Hallazgos verificados

| # | Sev. | Defecto | Evidencia |
|---|------|---------|-----------|
| M1 | **crítico** | UAF: `json.get_or(clave, <temporal>)` devuelve un puntero al temporal, que se libera al final de la sentencia | ASan `heap-use-after-free` en `q_json_as_int`; liberado por `q_json_release`. Causa: `get_or` de `Json` en `expr.rs` no toma el ownership del default |
| M2 | **crítico** | UAF: `m[k] = m[k]` (autoasignación a map). `q_map_set_raw` libera el valor viejo y solo después copia/retiene el nuevo | ASan `heap-use-after-free` en `q_str_retain` ← `q_elem_retain` ← `q_map_set_raw` |
| M3 | **crítico** | UAF: binding de `for x in arr` no retiene el elemento; si el cuerpo muta el array (`clear`, `pop`, `[]=`), `x` queda colgando | ASan `heap-use-after-free` en `qf_main`; liberado por `q_arr_clear` |
| M4 | alto | Structs/enums nunca liberan campos `str/[T]/Map/Json`; además se copian por valor compartiendo punteros con **un solo rc** para varios dueños lógicos | LeakSanitizer: 9.7 MB/100k iteraciones (struct), 11.7 MB/100k (enum en match) |
| M5 | **crítico** | Overflow aritmético en `q_str_repeat` (`len*n`), `q_str_concat_n` (`a+b`), `q_str_replace` (`s + count*(to-from)`) y `q_arr_push_raw` (`cap*2*esz`) → `malloc` pequeño + escritura fuera de rango | ASan `heap-buffer-overflow` en `q_str_repeat` con `"abcdefgh".repeat(2^61)` |
| M6 | alto | `[v; n]` como expresión (no como inicializador anotado) genera C inválido: `(INT64_C(5))->len` | error de `gcc` en el C generado |
| M7 | medio | `q_map_get_raw` copia el valor **sin retener**; `get_or`, `keys`, `values` sí retienen. El contrato de préstamo no está definido ni documentado | M2 es su materialización |
| M8 | medio | `keys()`/`values()` son O(n²): `q_map_nth` escanea el map entero para cada índice | 8.7 s para 50k claves (2 ejecuciones) |
| M14 | medio | `q_arr_set_raw(..., retain_new=true)` tiene el mismo patrón liberar-antes-de-retener (hoy no se usa desde el codegen) | análisis de código |

### Defectos de corrección (no de memoria)

- `char_at`/`s[i]` indexan **bytes**, no caracteres UTF-8: `"ñ".char_at(0)` devuelve un byte inválido. `len()` también es en bytes (semántica inconsistente).
- Dos `struct`/`enum` con el mismo nombre en módulos distintos colisionan en silencio (el último gana) o generan `typedef` duplicado.
- `q_read_file` usa `fseek/ftell`: falla en pipes/dispositivos (devuelve "").
- El `for` sobre un array no define qué pasa si el cuerpo lo muta (hoy: UAF).

### ¿Es reference counting la arquitectura correcta?

Evaluación honesta de las alternativas, sin asumir Rust:

- **RC (actual)**: determinista, simple de razonar, coste por copia, no rompe ciclos, no es thread-safe. El modelo de "ownership de valores + préstamo implícito" es lo que está a medias y causa M1–M3.
- **Ownership estático + borrow checking (Rust)**: elimina todos los retain/release en compilación y los UAF de raíz, pero exige reglas de préstamo en todo el lenguaje; la sintaxis ya es Rust-like, así que es menos ajeno de lo que parece. Coste: rediseño completo del checker y fricción para los usuarios.
- **Regiones / arena**: muy rápido y simple para compiladores y pipelines, pero no para programas con datos de vida arbitraria.
- **ARC mejorado (Swift/Obj-C)**: atómico, con optimizaciones (elisión de retains, ownership transfer), sigue sin resolver ciclos y paga atomicidad.
- **Híbrido pragmático**: RC propietario (como hoy) **con** un checker de préstamos opcional que en modo estricto pruebe exclusividad; en modo normal, préstamos documentados y seguros.

**Recomendación**: no sustituir RC ahora. Primero cerrar los agujeros del modelo de ownership actual (campos de struct/enum, préstamos de contenedores, mutación durante iteración), que es donde están los UAF reales. A medio plazo, un modo `--strict` con análisis de préstamos que en el código limpio elimine retains redundantes. Un cambio a ownership estático puro solo tiene sentido si se acepta romper la semántica actual de copia por valor.

---

## Fase 3 · Rendimiento

- El benchmark actual (`bench/run.sh`, bucle de 200M + `fib(34)`) empata: Quill ≈ C -O3 ≈ Rust -O (0.169–0.188 s). Es un bench honesto pero **no ejercita refcounting ni asignación**: solo mide la calidad del C emitido para código escalar. La afirmación del README es correcta pero incompleta.
- Coste del RC, aislado en un bucle de 3M push/pop de `str`: ~21 ms frente a ~2 ms del equivalente C con punteros simples (≈10×, ~7 ns por operación). No es representativo de todo programa, pero demuestra que el RC no es gratis.
- `keys()`/`values()`: O(n²), 8.7 s con 50k entradas (debería ser milisegundos).
- `q_str_join` y la serialización JSON son O(n²) por concatenación incremental.
- `fib` no tiene tail-call y el codegen no hace inlining especial: se delega todo en `gcc -O3`. Es una buena decisión de coste/beneficio: el backend C hereda el optimizador maduro.
- `q_str_find` es O(n·m) (búsqueda ingenua).

**Recomendación**: mantener el backend C (portable, optimiza bien, coste de mantenimiento bajo) y concentrar el esfuerzo en el **codegen QC**: elisión de retains, no retener argumentos que se consumen, evitar copias de structs en cada acceso, y arreglar las complejidades algorítmicas. Un IR propio o LLVM solo se justifica cuando el codegen C sea el cuello de botella demostrado.

---

## Fase 4 · Arquitectura AI-first

Estado actual: existe `quill ast` (JSON de items: nombres, líneas, firmas, contadores de contratos) y diagnósticos JSON con `code/severity/file/line/col/message/hint`. Es un buen cimiento, pero insuficiente para modificar con seguridad:

1. **`quill ast` no expone cuerpos** (expresiones/sentencias), spans completos, tipos resueltos ni símbolos. Un agente no puede razonar sobre el programa completo.
2. No hay índice de símbolos/dependencias entre módulos.
3. No hay refactors estructurales ni verificación previa a aplicar un cambio.
4. Los contratos existen pero solo se comprueban en runtime.

Propuestas priorizadas (detalle en `ROADMAP.md`):

- AST JSON completo y estable (nodos tipados, spans, `id`), con versión de esquema.
- `quill check --json` con tipos resueltos por expresión y símbolos (no solo errores).
- Índice de símbolos: `quill symbols --json` (definiciones, referencias, imports).
- Refactor verificado: `quill apply <patch>` que parsea, transforma, recompila y solo escribe si el resultado compila y pasa tests; o `quill diff --check` que devuelve el diff semántico.
- Diagnósticos con `span`, `end_line/end_col`, notas relacionadas, y código de error documentado.
- Un servidor MCP (`quill mcp`) exponiendo estas herramientas a agentes.

La prioridad real es **estructura semántica + verificación antes de aplicar**, no "más comandos".

---

## Fase 5 · Evolución del lenguaje (comparación de diseños)

- **Genéricos**: monomorphization (C++/Rust; rápido, code bloat) vs type erasure + diccionario (Swift; compacto, indirecto) vs "genérico sobre layouts" (Zig; encaja con el backend C, sin inferencia). Recomendación: monomorphization para funciones acotadas y, si se introduce un sistema de traits, diccionarios solo para objetos dinámicos (`dyn`).
- **Traits**: interfaces estáticas monomorphizadas + vtables para `dyn`. Alternativa: duck typing estructural puro (menos seguro para IA). Recomendación: traits nominales con `impl`, que ya encaja con la sintaxis de métodos actual.
- **Inferencia**: inferencia local bidireccional (como la actual, un poco más completa). Evitar HM global: la inferencia local da mejores errores y menos sorpresas.
- **Concurrencia**: el RC actual **no es atómico** → no es thread-safe. Opciones: (a) atómicos en todo (coste alto), (b) ownership híbrido: los valores no se comparten entre hilos salvo con `Send`-like transferencia (como Rust), (c) GC por hilo. Recomendación: (b): hilos con paso de mensajes y canales, y RC por hilo sin atómicos; compartir solo vía `Arc` explícito o canales.
- **Networking**: TCP/UDP en la stdlib + TLS como dependencia opcional (no reimplementar TLS).
- **Errores**: `Result[T, E]` sobre los enums existentes + `?`; los panics quedan para errores irrecuperables (el runtime ya hace abort).
- **Multiplataforma**: el backend C ya ayuda; hace falta CI en Windows/macOS y no asumir `fseek`/POSIX.
- **Interop**: `extern fn` ya da ABI C; falta definir ownership en la frontera (quién libera un QStr devuelto por C) y documentarlo.

---

## Fase 6 · Plan de evolución

Separado en críticos (bloqueantes) y mejoras. El plan completo con criterios de aceptación está en `ROADMAP.md`. Resumen:

**Críticos** (seguridad de memoria): M1, M2, M3, M5, M6 + M4 (liberación de campos) y el contrato de préstamo de M7.

**Alto rendimiento**: M8 (keys/values), string builder para join/JSON, elisión de retains.

**Arquitectura**: namespacing de tipos por módulo, AST JSON completo, refactor verificado, luego genéricos/traits, luego concurrencia.

**Opcionales**: UTF-8 correcto en char_at, optimización de `q_str_find`, TLS, `dyn`.

---

## Fase 7 · Implementado en esta sesión

Rama `fix/memory-safety` (baseline intacto en `audit-baseline`). Todo lo siguiente está verificado:

| Área | Cambio | Verificación |
|------|--------|--------------|
| M1 | `json.get_or` toma ownership del default | caso ASan limpio |
| M2/M14 | `q_map_set_raw`/`q_arr_set_raw` retienen antes de liberar y tratan la autoasignación | casos ASan limpios |
| M3 | el binding de `for` retiene el elemento y lo libera por iteración | `for s in a { a.clear(); s.len() }` estable |
| M4 | retain/drop field-wise por struct/enum (`q_ret_<T>`/`q_drop_<T>`), literales como temporales con ownership, params, scrutinee de match y asignación de campo | LSan: 0 leaks (antes 9.7/11.7 MB por 100k) |
| A2 | hooks de retain/drop en `QArr`/`QMap` para tipos del usuario | `[P]`, `Map[str, P]`, copy/slice ASan limpios |
| M5 | aritmética de tamaños con comprobación de overflow en `str_new/concat/repeat/replace/push` | `repeat(2^61)` → panic controlado |
| M6 | `[v; n]` como expresión genera C válido | `sum([7; 3]) == 21` |
| M8 | `keys()`/`values()` en una pasada O(n) | 50k claves: 8736 ms → 11 ms |
| extra | orden topológico de typedefs, registro de tipos en dos pasadas, `extern fn` con cuerpo | tests y ejemplos |
| revisión | 5 críticos del reviewer senior: bounds de `for` de rango, `[v; n]` como expresión con tipos del usuario, hooks en `q_arr_copy/slice`, `ksz` de claves int en maps, clamp de `q_float_fmt` | reproducciones ASan limpias |
| revisión | fugas menores: `get_or` en hit, `pop/remove` de tipos del usuario, `to_int/to_float`, `eprint`; include guard del header | LSan limpio |
| revisión 2 | checks de `ensures` materializados antes de liberar sus temporales; crecimiento de map con aritmética comprobada; `let` de tipo `()` evaluado por efectos | caso ASan limpio |
| revisión 3 | llamadas a funciones que devuelven `()` como sentencia se descartaban (los `test_*();` de los `main` no se ejecutaban); `fs.read` devuelve `""` en error | la suite ahora sí ejecuta: 7/7 |
| revisión 4 | los sumideros `return f();` y `let _ = f();` también descartaban llamadas de tipo `()` | tests ampliados, 7/7 |

### Validación

- `quill test tests/`: 7/7 (incluye la nueva suite de regresión).
- `scripts/check_memory.sh` (ASan+UBSan+LSan): 3/3 suites limpias.
- Bench: 0.169–0.175 s en los tres lenguajes (sin regresión).
- Ejemplos: los 4 ejecutan correctamente.

### No hecho (en el roadmap)

- Contrato de préstamo explícito/checker de préstamos (A3 completo, Fase A/B).
- Multiplexación de benchmark con workloads de memoria (B4).
- Namespacing de tipos por módulo (C1), UTF-8 (C3).
- AST JSON completo, símbolos y refactor verificado (Fase D).
- Genéricos, traits, errores, concurrencia y red (Fase E).

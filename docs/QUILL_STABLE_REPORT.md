# Quill Stable — Informe del primer hito de estabilidad técnica

**Fecha:** 2026-12-26
**Rama:** `mission01-maturation` (base `f9c09d4`)
**Ámbito:** `/path/to/quill`; `/path/to/quill-baseline` permanece intacto.
**Objetivo:** resolver o clasificar con evidencia M-3, M-5, M-6 y M-7; corregir solo lo justificado; dejar documentado qué garantiza Quill y qué queda pendiente.

---

## 1. Resumen ejecutivo

| Hallazgo | Estado | Resultado |
| --- | --- | --- |
| **M-3** mutabilidad `let`/`var` vs `MEMORY_MODEL.md` | **Clasificado — decisión de especificación pendiente** | No se cambió semántica. Se documentan regla actual, alternativas y consecuencias para decisión humana (§3) |
| **M-5** huecos de evidencia de la suite | **Resuelto** | Corregidos a–f; la matriz M6 resultó tener además 4 plantillas que no parseaban (§4) |
| **M-6** backend legacy duplicado | **Clasificado — limitación aceptada** | Backend congelado de compatibilidad, no objetivo estable; `QUILL_BACKEND=legacy` documentado en `--help` (§5) |
| **M-7** metadatos duplicados / plan M7 erróneo | **Clasificado — deuda de diseño + plan corregido** | Plan M7/M8 corregido factualmente; refactor a tabla declarativa requiere decisión (§6) |
| M-1, M-4, lexer (NUL / `\u{...}`) | Cerrados en ronda anterior | Commit `f9c09d4` |

**Recomendación:** Quill es **estable** para construir y ejecutar programas en el backend HIR por defecto con los límites documentados (§8). M-3 (semántica de mutabilidad), M-7 (tabla declarativa de metadatos) y M-9 (clasificación AST en `quill test`) requieren decisión o refactor planificado y quedan **fuera del alcance de este hito**; L-1..L-10 quedan como limpieza posterior.

---

## 2. Qué no se tocó (invariantes respetadas)

- Cero cambios en `runtime/quill_rt.{h,c}`, backend legacy `src/codegen/{mod,expr,stmt}.rs`, parser, lexer y análisis de tipos.
- Ninguna prueba existente fue debilitada ni eliminada.
- No se retiraron backends, no se cambiaron especificaciones y no se añadieron funcionalidades.
- Pruebas: se añadieron únicamente cobertura y asserts (ver §4).

---

## 3. M-3 — Regla de mutabilidad `let`/`var` (decisión pendiente)

### 3.1 Comportamiento actual (intencional, P2)

La regla vigente se implementa en `src/hir/check.rs` y `src/hir/verify.rs` y está fijada por `check_tests::p2_indexed_assignment_mutability_rules`:

- `var arr: [S]; arr[0].x = 5` y `arr[0].x += 1` se **aceptan** (cadena de campos hasta una raíz local `var`).
- `let arr: [S]; arr[0].x = 5` se **rechaza** con `E307`.
- Elemento de `Map` como destino de campo se **rechaza** con `E307` (no es dirección estable).
- Bases que no son identificador (`let s = S { arr: [1, 2] }; s.arr[0] = 9;`, `get_arr()[0] = 8;`, `get_arr()[0].x = 9;`) se **aceptan** porque mutan el contenedor compartido, no reasignan la variable.
- `var` no participa en la mutabilidad de un contenedor compartido: `let s = S { a: [1,2] }; s.a[0] = 9` muta el array interno.

Esto ya está anotado en `docs/MEMORY_MODEL.md` (nota post-M6). La contradicción es entre esa nota y la frase general histórica "Los campos e índices requieren base `var` para asignarse", que no distingue "reaplicar la variable" de "mutar un contenedor compartido".

### 3.2 Alternativas y consecuencias

| Opción | Semántica propuesta | Consecuencias | Riesgo |
| --- | --- | --- | --- |
| **A. Mantener la regla actual (recomendada a corto plazo)** | Base `var` obligatoria solo para reasignar el binding; contenedores compartidos se pueden mutar | Conserva P2 y todos los tests; actualizar la frase de `MEMORY_MODEL.md` para que no contradiga la nota; asimetría `var arr: [S]; arr[0].x` vs `let arr` documentada | Bajo. No cambia código ni rompe programas |
| **B. Exigir `var` en toda la base* | Recorrer la raíz del lvalue en un helper compartido checker/verifier; `let s = S { a: [1,2] }; s.a[0] = 9` y `get_arr()[0] = 8` pasarían a `E307` | Modelo más simple de explicar; rompe tests P2 y programas existentes (`tests/array_field_assign_test.quill`), requiere decidir qué hacer con `get_arr()[0]` | Medio: cambio de especificación y de código |
| **C. Mutabilidad por lugar**** | Marcar el binding como mutable si se toma una referencia mutable a un contenedor; el checker/verifier podrían aceptar temporalmente `let s` si solo se muta un contenedor interno | Más permisivo y consistente con "contenedor compartido"; permisos más difusos, revisión exhaustiva de tests y docs | Medio: cambio de lenguaje |

* Requiere un helper de recorrido de lvalue raíz en checker y verifier.
** Requiere análisis de alias/ownership; probablemente desproporcionado para un hito de estabilidad.

**Recomendación:** mantener la opción **A** como semántica estable de este hito y corregir solo la frase general de `MEMORY_MODEL.md` cuando el responsable del lenguaje decida. El agente no debe elegir unilateralmente B/C: cambian especificación y comportamiento observable. Pruebas actuales: `tests/array_field_assign_test.quill` y `check_tests::p2_indexed_assignment_mutability_rules`.

---

## 4. M-5 — Cierre de huecos de evidencia

### 4.1 M-5a — Matriz M6 (`src/hir/m6_tests.rs`)

- **Hallazgo adicional durante la corrección:** 4 de las 10 plantillas (`if`, `match`, `for`, `while`) contenían llaves dobles `{{...}}` literales (no eran plantillas de `format!`), por lo que **nunca parseaban** y el bucle las saltaba con `continue`. La matriz "800 combos" solo ejercitaba 6 plantillas.
- Corregidas esas plantillas a llaves simples y hecho obligatorio el parseo: `parsed == total`.
- Conteos reales observados tras la corrección: **800 total / 800 parseados / 293 aceptados / 507 rechazados**. Cada aceptado pasa `verify_hir`, `verify_hir_post_m4` y `hir_gen::generate_c` sin errores.
- Asserts de guarda: `accepted >= 280`, `rejected >= 500`, `accepted + rejected == parsed`.
- Bucle de contratos: ya no descarta diagnósticos; exige `E185` (y ausencia de `E186`) si la expresión contiene `?`, y prohíbe `E185` si no lo contiene.

### 4.2 M-5b — `quill test` no cuenta ficheros vacíos (`src/main.rs`)

- Un fichero sin `main` ni funciones `test_*` (módulo auxiliar) ahora se reporta como `skip <path> (no main or test_* functions)` y suma a `skipped`, en lugar de anexar un `main` vacío y contar como aprobado.
- Los ficheros basados en `test_*` muestran el número de funciones: `ok <path> (N tests)`.
- Resultado en `tests/`: **33 passed, 0 failed, 3 skipped** (skips esperados: `tests/modules/a.quill`, `tests/modules/b.quill`, `tests/try_helper_mod.quill`). Los dos módulos vacíos ya no inflan el recuento.

### 4.3 M-5c — Sanitizers estrictos

- `sanitizers_supported()` en `src/hir/m5_tests.rs` y `src/hir/m6_tests.rs` ya no se limita a compilar: **ejecuta** el binario instrumentado con `ASAN_OPTIONS=detect_leaks=1` y `UBSAN_OPTIONS=halt_on_error=1`.
- Si el probe falla y `QUILL_REQUIRE_SANITIZERS=1`, el test entra en pánico en vez de saltarse silenciosamente.
- `scripts/validate.sh` ejecuta `cargo test --release` con `QUILL_REQUIRE_SANITIZERS=1`.

### 4.4 M-5d — Firmas de fallo en mutaciones (`scripts/mutation_check.sh`)

- Cada mutación declara ahora la **firma de fallo esperada** (`quill panic`, `FAIL fallback:`, `FAIL err_`, regex de `FAIL` exacto, `LeakSanitizer|detected memory leaks`, etc.). Un código de salida distinto de cero sin esa firma se reporta como `BAD` (no como detectado).
- La mutación LSan de memoria ejecuta `check_memory.sh` con **GCC y Clang** y exige informe de LeakSanitizer.
- **17 mutaciones** definidas (no 12/8 como dicen documentos históricos).

### 4.5 M-5e — Fuzz del pipeline HIR (`src/main.rs`)

- Eliminado el assert tautológico `assert!(i < 20000)`.
- `fuzz_frontend_never_panics` ejecuta ahora sobre programas parseados tanto el backend legacy (se conserva) como el pipeline HIR completo: `ModuleInput::from_loaded`, `lower_check_and_analyze`, `verify_hir`, `verify_hir_post_m4` y `hir_gen::generate_c`.
- Conteos reales: **20.000 casos, 498 parseados, 496 aceptados** por HIR. Aserta `parsed > 0` y `accepted > 0`. La semilla determinista fija el corpus.

### 4.6 M-5f — Interacciones de `?` y asserts exactos

- `tests/try_test.quill`: asserts exactos en payloads owned, asignación compuesta y `ensures`; nuevo `test_try_interactions` (módulos, límite de `for`, índice, scrutinee de `match`, operandos binarios, `Ok(f()?)`, cadena `r??`); nuevo `test_try_in_result_returning_test() -> Result[(), str]`.
- `tests/try_helper_mod.quill`: módulo auxiliar para propagación entre módulos (se salta como helper, no cuenta).
- `tests/try_main_result_test.quill`: `main() -> Result[(), str]` con `?` en camino Ok.
- `tests/memory/try_propagation.quill`: asserts a valores exactos (strings, structs, arrays, mapas, `ensures`, `mem_early_map` -> `"a:21"`).
- `src/hir/m6_tests.rs`: nuevos asserts exactos en `m6_owned_payloads_args_containers_runtime` y `m6_compound_assignment_try_runtime`; nuevo test Rust `m6_main_result_try_failure_contract` (exit 1, stdout vacío, stderr `error: main-fail\n`).
- `scripts/validate.sh` añade el paso `m5_main_result_probe.sh`.

---

## 5. M-6 — Backend legacy: clasificación

**Clasificación: limitación aceptada. No es objetivo de Quill Stable.**

- El backend HIR tipado es el backend por defecto para `build`/`run`/`test` desde M4 y el único que soporta `Option`/`Result`/`?`.
- `QUILL_BACKEND=legacy` sigue disponible como oráculo de compatibilidad congelado (5.330 líneas en `src/codegen/{mod,expr,stmt}.rs`), sin desarrollo activo.
- `quill check` valida **siempre** el backend HIR, independientemente de `QUILL_BACKEND`; es intencional y ahora está documentado.
- `quill --help` incluye la sección `ENVIRONMENT` con `QUILL_BACKEND=legacy`, advirtiendo que no soporta `Option`/`Result`/`?` y que `check` siempre valida HIR.
- Retirarlo no se hace en este hito: exige decisión de producto/plan de migración (varios tests legacy dependen de él). Queda documentado como deuda de eliminación futura.

---

## 6. M-7 — Metadatos duplicados y plan M7

### 6.1 Clasificación

**Deuda de diseño; requiere decisión humana antes de M7.** `MethodOp`, `StdlibOp` y `BuiltinOp` se despachan de forma independiente en:

- `src/hir/check.rs` (`check_method`, `check_stdlib`),
- `src/hir/verify.rs` (`verify_method_call`, `verify_stdlib_call`),
- `src/hir/analysis.rs` (`method_is_read_only` y clasificación de efectos),
- `src/codegen/hir_gen.rs` (`gen_method`, `gen_stdlib`, `gen_builtin`).

Añadir un método o función stdlib exige editar las cuatro ubicaciones de forma sincronizada; una omisión produce divergencia checker/verifier/análisis/codegen. El refactor correcto es una **tabla declarativa única** (nombre, op, aridad, tipo de receptor, mutabilidad, construcción de firma, fallibilidad) consumida por los cuatro sitios, con un test de cobertura exhaustiva. No se hizo en este hito porque es un refactor arquitectónico multi-módulo que requiere decisión.

### 6.2 Correcciones factuales aplicadas al plan

`docs/QUILL_PHASE10B_IMPLEMENTATION_PLAN.md`:

- **M7 — Files:** corregido de `src/codegen/expr.rs` (legacy) a `src/hir/{mod,check,verify,analysis}.rs` + `src/codegen/hir_gen.rs` + `tests/stdlib_test.quill`; se advierte de la duplicación de metadatos y que legacy está congelado.
- **M8 — mutación:** corregido de `8/8` a `17/17` (era `12/12` en M6); se aclara que legacy no es objetivo estable y que `check` siempre usa HIR.

---

## 7. Limitaciones abiertas (fuera de este hito)

- **M-3:** decisión de semántica de mutabilidad (§3).
- **M-7:** tabla declarativa de metadatos; M7 funcional (productores fallibles de stdlib) no iniciado.
- **M-9:** `quill test` clasifica formas de retorno `test_*` desde el AST crudo e independientemente en HIR, y escribe fuentes temporales en el árbol de tests. Sin contraejemplo positivo observado; pendiente de unificar.
- **L-1..L-10:** calidad diagnóstica y limpieza (ver `docs/QUILL_POST_M6_ARCHITECTURE_AUDIT.md` §11.4). Incluye L-6 (limpieza duplicada en ramas divergentes de `match`), L-7 (orden `ensures`/temp en `return;`), L-10 (asserts débiles y sin timeouts en `stress_test.sh`, `--fast` sale 77 honestamente).
- **Sin cambios:** el estrés y los benchmarks no son criterio de este hito y no se tocaron los scripts de estrés.

---

## 8. Recomendación estable / fuera de alcance

**Estable (recomendado usar y congelar como base):**

- Backend HIR por defecto con `Option[()]`, `Result[T, E]`, `?`, contratos `requires`/`ensures`, RC y runtime actuales.
- Suite de validación con `QUILL_REQUIRE_SANITIZERS=1`, memoria GCC+Clang, aritmética, overflow portable, meta-tests, fuzz HIR+legacy, mutación con firmas y probe de `main -> Result`.
- `quill check` = validación HIR. `QUILL_BACKEND=legacy` = oráculo congelado, no soporte.

**Fuera de alcance de este hito (requiere decisión/plan):**

- Cambiar la semántica de mutabilidad M-3.
- Retirar el backend legacy M-6.
- Refactor de tabla declarativa M-7.
- Unificar la clasificación de tests M-9.
- L-1..L-10 y M7 funcional.

---

## 9. Validación y benchmarks

**Validación completa (2026-12-26, `scripts/validate.sh`, log `/tmp/quill/audit/validate_stable.log`): `VALIDATION OK` (rc 0).**

| Paso | Resultado |
| --- | --- |
| `QUILL_REQUIRE_SANITIZERS=1 cargo test --release` | **138/138** (incluye matriz M6 800/800 parseados, 293 aceptados / 507 rechazados; fuzz HIR 20.000 → 498/496; `m6_main_result_try_failure_contract`) |
| `quill test tests/` | **33 passed, 0 failed, 3 skipped** (helpers `modules/a`, `modules/b`, `try_helper_mod`) |
| Memoria GCC ASan+UBSan+LSan | **19/19** |
| Memoria Clang ASan+UBSan+LSan | **19/19** |
| Aritmética (`-O0` y `-O3 -DNDEBUG`) | **54/54** |
| Overflow portable | **5.819/5.819** (621 pánicos esperados) |
| `m5_main_result_probe.sh` | **PASS** |
| Tooling (verify, lsp, dwarf, ffi) | **PASS** |
| Features fase 2 | **PASS** |
| Meta-tests de validación | **18/18** |
| Fuzz | **PASS** (frontend HIR+legacy; runtime 100.000 iteraciones) |
| Mutación (firmas de fallo esperadas; LSan GCC+Clang) | **17/17** |
| Benchmarks | **PASS** |

No hubo pasos SKIP ni TIMEOUT. `--fast` sigue saliendo 77 de forma honesta (omite fuzz y mutación).

**Benchmark vigente (`apps/bench/results/bench_latest.json`, 2026-12-26T02:18:06+0100):** 18/18 equivalencias `true`, 0 errores HTTP. Quill 100k: 289.6 ms / 294 MB; C: 367.7 ms / 285.1 MB; Rust: 52.6 ms / 50.7 MB. En HTTP, Quill lidera c32/c64 (~162k rps). Sin regresión respecto a la ronda anterior; no se modificó el runtime ni el codegen.

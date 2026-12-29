# Hito 1 — Herramientas e interop (LSP, verificador estático, DWARF y FFI)

Fecha: 2026-12-25  
Estado: implementado y verificado con tests reales; el resto de la petición
(genéricos, traits, closures, hilos/red, macros, FFI completo, DWARF avanzado)
queda planificado en la sección 7.

## 1. Qué se ha añadido

| Área | Estado | Superficie pública |
| --- | --- | --- |
| LSP | Nuevo | `quill lsp` (JSON-RPC 2.0 por stdio, sin dependencias) |
| Verificador estático | Nuevo, opt-in | `quill verify [--json] [--deny-warnings]` (W001–W003) |
| DWARF | Nuevo, opt-in | `quill build --debug` / `-g` (`#line` + `cc -g`) |
| FFI | Endurecido | `extern fn f(...) -> T;` sin cuerpo emite prototipo `extern` en C; `--link` enlaza la implementación |
| RC sin ciclos | Sin cambio (modelo actual) | Documentado en la sección 6 |

El camino por defecto no cambia: sin `--debug` no se emite `#line` ni `-g`,
y `quill check`/`quill test`/`quill build` mantienen su comportamiento y su
rendimiento.

### 1.1 LSP (`src/lsp.rs`)

- Transporte `Content-Length` + JSON-RPC 2.0 sobre stdin/stdout; parser JSON
  mínimo propio (cero crates externos).
- `initialize` anuncia `textDocumentSync: 1` (full), `hoverProvider`,
  `completionProvider` (`.`, `:`).
- `didOpen`/`didChange`/`didSave`: diagnostica el buffer sin guardar mediante
  `load_programs_overlay`, reutilizando lexer, parser, HIR, `verify_hir_post_m4`
  y los lints de `verify`.
- `didClose`: limpia diagnósticos.
- `publishDiagnostics`: errores del compilador con `severity: 1` y avisos
  `W00x` con `severity: 2`, rangos 0-based.
- `hover`: documentación de palabras clave y tipos; firma de funciones,
  structs y enums declarados en el documento.
- `completion`: palabras clave, tipos y funciones/structs/enums del documento.
- `shutdown`/`exit` respetan el código de salida del protocolo; nada se
  escribe a stdout salvo frames LSP.

Limitaciones actuales: sincronización completa (no incremental), hover sobre
locales/métodos y diagnósticos de módulos importados solo si están abiertos
como documento actual; no hay `definition`/`references`/`rename`.

### 1.2 Verificador estático (`src/lint.rs`)

Opt-in para no alterar `quill check` ni los tests existentes:

| Código | Aviso |
| --- | --- |
| `W001` | Variable local o de bucle sin usar |
| `W002` | Sentencia inalcanzable tras `return`/`break`/`continue` |
| `W003` | Parámetro sin usar |

- Los nombres que empiezan por `_` silencian el aviso.
- Los usos en contratos `requires`/`ensures` cuentan como uso.
- Análisis conservador: un nombre usado en cualquier punto de la función
  cuenta como usado; nunca produce falsos positivos en código que el
  typechecker acepta.
- Salida humana o `--json` (`severity: "warning"`); `--deny-warnings` devuelve
  exit 1 si hay avisos. Los errores de sintaxis/tipo/HIR siguen siendo exit 1.

Limitaciones: no hay análisis de flujo por rama (solo alcance de función para
"usado"), no hay lints de estilo ni de contratos, y no se analizan shadowings
de forma fina.

### 1.3 DWARF (`--debug` / `-g`)

- `generate_c_with_debug(prog, debug)` conserva la firma de `generate_c`.
- Con `debug = true`, `emit_fn` y `gen_stmt` emiten `#line <linea> "<archivo>"`
  a partir de `HirFn.span`/`HirStmt.span`, deduplicado por línea, y tras cada
  función se restablece `#line 1 "quill_generated.c"` para que el glue C no
  herede líneas falsas del `.quill`.
- El comando `cc` recibe `-g`; el binario resultante contiene DWARF con las
  líneas reales del `.quill` (comprobado con `readelf --debug-dump=decodedline`
  y `addr2line`).
- Sin `--debug`: el C generado no contiene `#line` y el binario no contiene
  secciones `debug`; los benchmarks no cambian.

Limitaciones: DWARF básico (línea/archivo); no se emiten variables locales,
tipos de Quill ni scopes en `DW_TAG_variable`, y el código runtime/C de glue
aparece como `quill_generated.c`. El mapeo es por sentencia, no por expresión.

### 1.4 FFI (`extern fn` + `--link`)

- Las `extern fn` sin cuerpo ahora generan un prototipo `extern <ret> <nombre>(<params>);`
  en el C emitido (incluido `(void)` para cero parámetros), de modo que el
  código generado compila sin cabeceras manuales y `--link add.c` aporta la
  definición.
- Se mantiene la prohibición transitiva de `Option`/`Result` en firmas
  `extern fn` (E188) y la comprobación de `extern fn main` (E031).

Limitaciones: sigue sin haber contrato de ownership documentado para `QStr`
devuelto por C, `extern type`, varargs ni cabeceras generadas; ver roadmap.

## 2. Uso

```bash
quill verify src/main.quill
quill verify --json --deny-warnings src/main.quill
quill lsp                        # conectar desde el editor por stdio
quill build --debug --emit-c app.quill
quill build --link helper.c app.quill
```

Ejemplo FFI:

```quill
extern fn add_ints(a: int, b: int) -> int;

fn main() {
    println(add_ints(40, 2));
}
```

```c
/* helper.c */
long long add_ints(long long a, long long b) { return a + b; }
```

## 3. Impacto en rendimiento y seguridad

- **Rendimiento**: el backend por defecto (`debug = false`) no emite `#line`
  ni `-g`; el único cambio en el C por defecto es el prototipo `extern` para
  `extern fn` sin cuerpo, que antes no compilaba. No se toca el runtime ni las
  optimizaciones H-1..H-4. El coste de `quill verify`/`quill lsp` es de
  compilador (opt-in), no del binario generado.
- **Seguridad**: los lints no cambian la aceptación de programas; el LSP solo
  lee buffers y escribe frames en stdout; `extern fn` mantiene las
  restricciones de ABI (E188/E031) y ahora produce prototipos tipados en vez
  de depender de declaraciones implícitas de C (que GCC 16 rechaza).

## 4. Verificación

`scripts/test_tooling.sh` (integrado en `scripts/validate.sh`) comprueba:

1. `quill verify`: W001/W002/W003, `--json`, `--deny-warnings`, archivo limpio
   (`ok`) y error de sintaxis (exit 1).
2. `quill lsp`: initialize, didOpen con error de tipo, didChange a documento con
   aviso (overlay sin guardar), hover de palabra clave y función, completion,
   didClose limpia diagnósticos, shutdown/exit con rc=0 y stderr vacío.
3. DWARF: `--debug` emite `#line`, `readelf --debug-dump=decodedline` muestra
   solo líneas reales 1..5 de `clean.quill`; el build por defecto no tiene
   `#line` ni secciones `debug`.
4. FFI: `extern fn` con y sin parámetros enlazadas con `--link add.c`,
   ejecución con salida `42` y `7`, y `quill verify` limpio.

Tests unitarios nuevos en `src/lint.rs` (4 tests: W001–W003, programa limpio,
`_` y contratos, forma JSON/LSP). `cargo test --release`: 133 tests OK.

Validación completa: `./scripts/validate.sh` terminó con **VALIDATION OK**
(rc=0): cargo tests, quill tests, memoria GCC y Clang con ASan/UBSan/LSan,
panics aritméticos, fallbacks portables, tooling tests, meta-tests, fuzzing,
mutación 17/17 y benchmarks. Log en `/var/tmp/qprof/validate_hito1.log`.

## 5. Archivos tocados

- Nuevos: `src/lint.rs`, `src/lsp.rs`, `scripts/test_tooling.sh`, este documento.
- Modificados: `src/main.rs` (comandos `verify`/`lsp`, flags, overlay,
  `check_loaded`, `--debug`, `--deny-warnings`),
  `src/codegen/hir_gen.rs` (`generate_c_with_debug`, `#line`, prototipos
  `extern`), `scripts/validate.sh` (paso de tooling).

`/path/to/quill-baseline` permanece intacto.

## 6. Modelo RC sin gestión de ciclos

Quill usa conteo de referencias determinista sin recolector de ciclos: los
valores con dueño liberan al salir de ámbito o de sus temporales y las copias
retienen; un ciclo creado con referencias mutuas no se libera y se filtra por
diseño. Los tests de memoria (ASan/LSan) validan que los programas acíclicos no
filtran y que los caminos de error/`?`/pánicos liberan correctamente. Este
hito no cambia ese modelo.

## 7. Hoja de ruta del resto de la petición

| Fase | Contenido | Prerrequisitos |
| --- | --- | --- |
| 2 | Genéricos monomorfizados (funciones, structs, enums) y traits con despacho estático | Parser/AST con parámetros de tipo, HIR `Param`/`GenericStruct`/`GenericEnum` ya reservados, mono en `hir/mono.rs` |
| 3 | Closures (ambientes capturados por valor/RC, `fn(...) -> T`) | Parser de tipos función y expresiones lambda; representación en HIR |
| 4 | Hilos y red en runtime (`thread.spawn` con ownership, TCP/UDP con RAII y errores tipados) | API de stdlib y modelo de datos `Send`-like |
| 5 | Macros (expansión sintáctica acotada) y FFI completo (`extern type`, ownership de `QStr`, cabeceras) | AST de macros, contrato de memoria en frontera C |
| 6 | Verificador más profundo (flujo por ramas, inicialización, contratos) y DWARF avanzado (variables/scopes) | Lints con CFG sobre HIR; mapa de locales a `DW_TAG_variable` |

Estas fases tocan parser, HIR y codegen de forma profunda; se entregarán como
hitos verificables y medidos para no degradar el rendimiento ya medido.
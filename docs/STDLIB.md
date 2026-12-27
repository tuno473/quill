# Biblioteca estándar y contenedores

> **Nota de vigencia (2026-12-26):** este documento es histórico salvo por las
> notas marcadas. El runtime actual (`runtime/quill_rt.c`, 4,393 líneas)
> incluye módulos `thread` y `net` (TCP; `net.tcp_listen_shared`,
> `net.set_timeout`, `net.try_recv`), `fs.write_atomic` (temporal + fsync +
> rename/_commit) y refcounts atómicos (`q_rc_*`) para `QStr/QArr/QMap/QJson`.
> Leer JSON compartido con los getters (`get/at/as_str`) es seguro entre hilos;
> mutar el mismo grafo concurrentemente no lo es. `Result[T, E]`/`Option[T]` y
> `?` están implementados en el compilador (Typed-HIR), aunque la API de la
> stdlib no se ha migrado entera a `Result`. Ver `docs/ECOSYSTEM_MATURITY_REPORT.md`.

Documento de la Fase 4. Complementa `docs/AUDIT.md`, `docs/MEMORY_MODEL.md` y
`docs/COMPILER_ARCH.md`. Rama `phase4-stdlib`.

Nota de método: la búsqueda web no está disponible en esta sesión (HTTP 402), así
que las referencias al estado del arte se describen de memoria.

---

## 1. Descomposición del benchmark de contenedores

El bench mezcla strings, arrays, maps, structs y enums. Desactivando una parte cada vez
(mismo número de iteraciones):

| Variante | Tiempo |
|---|---|
| completo | 65 ms |
| sin concat | 57 ms |
| **sin map** | **5 ms** |
| sin array | 65 ms |
| sin enum | 65 ms |
| vacío | 1 ms |

Conclusión: el **Map explica ~60 de los 65 ms**; arrays y enums no son medibles en
este workload. Se optimiza el map, no lo demás.

## 2. Maps y hashing

Trabajo realizado:

- **Fast path para claves de 8 bytes**: hash multiplicativo de una operación en vez de
  FNV byte a byte; igualdad por comparación directa en vez de `memcmp`.
- **Layout entrelazado por slot** (`[hash u64][clave][valor]`): una línea de caché sirve
  una sonda. Una sola allocation por map en vez de cinco.

Resultados medidos:

| Medida | Antes | Después |
|---|---|---|
| bench de contenedores | 65 ms | 49 ms |
| creación/destrucción de 1M maps de 3 claves | 78 ms | 65 ms |
| map con 1M claves (6M ops) | 175 ms | 180 ms (sin cambio, ruido) |

Honestidad sobre el resto de la diferencia con C: el `containers.c` manual permite a
gcc hacer CSE de `has` + `get` tras `set` (colapsa tres búsquedas en una). Frente a
Rust (`HashMap`, SipHash) Quill está a 49 vs 39 ms (~1.25×), que es la comparación
justa de un map genérico real. Mantener el layout nuevo se justifica por el churn
(17 %), no por los lookups (sin diferencia medible).

No adoptado: Robin Hood / SwissTable con control bytes. El layout actual ya agrupa
metadata y clave; el load factor 0.7 y los tombstones no aparecen como cuello en los
benches. Queda como experimento futuro si un workload lo justifica.

## 3. Strings

Trabajo realizado:

- **Capacidad en la cabecera** (`cap`) y `q_str_append` con crecimiento amortizado.
- **Append in-place seguro** para `s = s + x` y `s += x` cuando el string es único
  (`rc == 1`): si el string es compartido o es un literal, se crea uno nuevo. El
  codegen libera el valor anterior solo si el puntero cambió (crecimiento en bloque
  nuevo, nunca `realloc` del bloque del dueño).
- Los literales se marcan con rc estático (nunca se liberan ni mutan in-place).

Resultados: `json.stringify` + `join` de 100k elementos: **5.265 ms → 10 ms** (~500×).
Un bucle de 20k concatenaciones es lineal (test de regresión).

No adoptado: **SSO**. Costaría 8+ bytes por string y complicaría toda la API del
header; el append amortizado ya elimina el comportamiento cuadrático, y la memoria por
string no aparece como problema en los workloads medidos.

## 4. Arrays

Sin cambios de representación: `QArr` ya es O(1) amortizado en push/pop, con capacidad
y hooks de ownership. Los bounds checks se mantienen: eliminarlos exigiría demostrar
que el índice está en rango y el cuerpo puede mutar el array (el `for` lo permite).
`insert`/`remove` son O(n) por definición.

## 5. JSON, join e iteración

- `json.stringify` y `str.join` se reescribieron sobre un builder interno (`QSB`) con
  capacidad amortizada; antes eran cuadráticos.
- La iteración de map (`keys()`/`values()`) es O(cap) en una pasada (Fase 2).
- No se añade `filter/map/reduce` a la stdlib: exigiría closures o un sistema de
  genéricos prematuro. `for` sobre arrays no asigna memoria y cubre el caso común.
  Está en el roadmap (Fase E).

## 6. Arquitectura de la stdlib

Auditoría de módulos (`json`, `fs`, `os`, `time`, `math`, `cli`, más builtins):

- `json`: parse/stringify correctos tras los builders; los getters devuelven valores
  con ownership o préstamos documentados (`get` retiene). Con los refcounts
  atómicos (`eda209f`), `get/at/as_str` son seguros sobre un grafo JSON
  compartido en lectura; mutarlo entre hilos no está soportado.
- `fs`: `read` devuelve `""` en error, `write/append/exists/...` devuelven bool;
  `fs.write_atomic` escribe un temporal en el mismo directorio, hace `fsync` y
  reemplaza con `rename` (POSIX) o `_commit`+`MoveFileExA` (Windows). No
  implementa lock read-modify-write.
- `thread/net`: `thread.spawn`/`join` (sin captura de variables, E267; sin
  closures anidadas, E269; sin canales), `net` TCP bloqueante con
  `tcp_listen_shared`, `accept/send/recv/try_recv/set_timeout/shutdown/close`
  y `tcp_connect_timeout` (con `poll()` en POSIX).
- `os/time/math`: funciones puras sin ownership.
- Inconsistencia conocida: `read_file` builtin panica en error mientras `fs.read`
  devuelve `""` (intencional y documentado).

Convenciones aplicadas en todo lo tocado:

- Un valor de retorno de tipo refcounted es **owned** (el llamador lo libera).
- Un valor obtenido de un contenedor es **prestado** hasta que el contenedor mute.
- Los errores recuperables devuelven `bool`/`""`/valor especial; los irrecuperables
  panican. `Result[T, E]` existe en el lenguaje (Typed-HIR), pero no se ha
  migrado la API de la stdlib entera a `Result`.

## 7. Benchmarks

`bench/run.sh` ejecuta escalar, RC y contenedores en Quill, C y Rust. Todos los
programas realizan el mismo trabajo y el script falla si un benchmark falla.

Resultados en esta máquina (gcc 16, rustc 1.99):

| Benchmark | Quill | Rust | C |
|---|---|---|---|
| Escalar | 0.169–0.174 s | ~0.174 s | ~0.169 s |
| RC | 6 ms | 6 ms | 13 ms |
| Contenedores | 49 ms | 39 ms | 8 ms* |

\* con CSE del compilador entre operaciones equivalentes: no es la misma cuenta de búsquedas.

## 8. Defectos encontrados en la revisión y corregidos

La revisión independiente del diff encontró dos defectos en el nuevo layout del map,
ambos corregidos y con test de regresión:

- La palabra de hash `1` se usaba como marcador de tombstone, y el hash de la clave
  `0` (y otros) valía exactamente `1`: `Map[int, V]` con clave `0` quedaba inaccesible
  (`has/get/remove` fallaban aunque `set` actualizaba). Ahora el hash se normaliza a
  `>= 2` en un único sitio (`q_key_hash`).
- `clear()` no borraba los tombstones pero reiniciaba `used`: un map reutilizado tras
  `clear()` podía llenarse de tombstones y colgar `q_map_find_slot` en un bucle
  infinito. Ahora `clear()` reinicia todos los slots.
- Además, `stride` se redondea a múltiplo de 8 para que la carga de 64 bits del hash
  esté alineada (UBSan).

## 9. Fase 5 · Perfil granular y optimizaciones de acceso

Perfil por operación (`bench/map_ops.quill`, 3M operaciones por fase, Quill vs Rust
`HashMap`):

| Operación | Quill | Rust |
|---|---|---|
| insert de claves nuevas | 301 ms | 109 ms |
| update de existentes | 142 ms | 140 ms |
| hit `has` + `[k]` | 102 ms | 237 ms |
| hit `get_or` | 88 ms | 158 ms |
| miss `has` | 105 ms | 59 ms |
| `keys()` | 32 ms | 6 ms |
| remove | 110 ms | 130 ms |
| clear | 5 ms | 0 ms |

Quill gana en lookups con hit, remove y update; pierde en inserción masiva (crecimiento
y rehash), miss y `keys()`.

Experimentos:
- **Probing**: prototipo aislado en C comparando linear probing 0.5/0.7/0.85 y Robin
  Hood. Todas ~8–9 ms en el mismo workload: el probing **no** es el cuello. Robin Hood
  fue el más lento por los swaps.
- **Load factor 0.8** (experimento negativo): inserción 302→288 ms pero miss 103→240 ms
  y hit 174→213 ms. Revertido.

Adoptado:
- **Fusión `if m.has(k) { ... m[k] ... }`** en el compilador: cuando la clave es pura
  (ident o literal) y el cuerpo no puede mutar el map (análisis conservador de
  mutaciones), se emite una sola búsqueda y se liga el valor en un scope prestado.
  `hit has+get`: 174 → 102 ms. La fusión exige clave pura no reasignada en el cuerpo,
  ausencia de mutaciones alcanzables (métodos no read-only, llamadas, asignación a
  índice/campo, aliases), ausencia de `return` (ensures) y que el cuerpo reutilice la
  búsqueda; el else no se fusiona. Regresiones en `tests/regression_test.quill`
  (hit, miss, else, rebinding de clave, aliasing).
- `q_arr_reserve` y método `array.reserve(n)`; `keys()`/`values()` reservan.
- `clear()` de maps sin elementos gestionados con un `memset` (16 → 5 ms).

API de acceso evaluada: `get_or_insert`/`get_mut`/`entry` no aportan sin tipos
opcionales ni referencias (Quill no las tiene); `get_or` ya existe y cubre el default;
la fusión del compilador cubre el patrón `has`+`[k]` sin cambiar la API. No se añaden
métodos nuevos salvo `reserve`.

## 10. Límites

- El map sigue a ~1.25× de Rust; eliminar esa diferencia exige optimizaciones de más
  calado (especialización por tipo de clave, evitar el doble lookup del patrón
  `has` + `get`).
- Los bounds checks no se eliminan.
- SSO e iteradores lazy quedan en el roadmap; `Result` ya existe en el lenguaje.
- Un benchmark de una máquina no decide arquitecturas: las conclusiones se apoyan en
  la descomposición y en la comparación por operación.
- La inserción masiva sigue a ~2.8× de Rust: es crecimiento/rehash, no lookups.
- i64::MIN no es escribible como literal (`-9223372036854775808` desborda en el lexer
  antes de aplicar el signo): deuda técnica del frontend (corregida en la Fase 6).

## 11. Aritmética checked (Fase 7, U1)

Semántica definida por Quill, independiente del compilador C y del modo de build:

- `+`, `-`, `*`, negación unaria y `abs`: checked; overflow → panic `"integer overflow"`.
- `/` y `%`: panic por divisor cero o por `MIN / -1` / `MIN % -1`.
- Conversiones `float -> int` (`as`, `to_int`, `int()`, `pow` con 3 args): validación
  previa de finitud y rango antes del cast; fuera de rango o NaN/Inf → panic.
- Constantes enteras: overflow o división por cero se detectan en Quill (`E143`/`E144`).
- Métodos explícitos en `int`: `wrapping_add/sub/mul` y `saturating_add/sub/mul`.

Implementación: helpers `static inline` en el prologue generado (`q_add_i`, `q_sub_i`,
`q_mul_i`, `q_div_i`, `q_rem_i`, `q_neg_i`, `q_abs_i`, `q_f2i`) con
`__builtin_*_overflow` cuando el compilador es GCC/Clang y comprobaciones portables en
otro caso. Medición del workload escalar de `bench/run.sh` (misma máquina, 3 corridas):
baseline 171–174 ms vs checked 186–195 ms (~+10.5 %, dentro del límite de +11 %).
Contenedores, RC y Map sin cambios significativos. Validación: `tests/arith_edge_test.quill`,
`tests/memory/arith_sanitized.quill` (ASan/UBSan/LSan) y
`scripts/test_arith_panics.sh` (panics en `-O0` y `-O3 -DNDEBUG` bajo UBSan, más 8
diagnósticos de constantes).

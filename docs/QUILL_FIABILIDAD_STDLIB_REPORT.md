# Endurecimiento de fiabilidad de la stdlib de Quill

Fecha: 2026-12-26. Árbol: `/path/to/quill` (el original `/path/to/quill-baseline` no se tocó).

Este documento cierra la misión de corrección de los problemas de fiabilidad detectados en
`docs/QUILL_EVALUACION_APPS.md` (§7.1 y §8.1). Todo el trabajo está en el runtime C embebido, la
biblioteca estándar, el compilador HIR/legacy y algunos ajustes de las apps de ejemplo.

## 1. Problemas resueltos

| Problema | Corrección | Pruebas |
| --- | --- | --- |
| `json.parse` abortaba el proceso ante JSON inválido o números fuera de rango | Nuevo `json.try_parse(str) -> Result[Json, str]`. El parser `QJP` acumula fallo/mensaje (`qjp_fail`) y libera parciales sin `q_panic_c`; `json.parse` se mantiene como envoltorio que hace panic con el mismo mensaje | `tests/stdlib_fallible_test.quill` |
| `fs.read` devolvía `""` tanto en error como en fichero vacío | Nuevo `fs.try_read(path) -> Result[str, str]`; en fallo devuelve error con `errno` limpio (`cannot open file` / `cannot read file`). `fs.read` intacto | `tests/stdlib_fallible_test.quill` |
| `eprint(a, b, ...)` solo imprimía el primer argumento | `eprint` imprime todos los argumentos concatenados y un único salto de línea, igual en HIR y legacy; el runtime expone `q_eprint_str`/`q_eprintln`/`q_eprint_int/float/bool` | `test_eprint_variadic` en `test_features.sh` |
| `net` sin timeouts ni half-close; 4 clientes lentos bloqueaban los 4 workers | `net.set_timeout(fd, ms)` (`SO_RCVTIMEO`/`SO_SNDTIMEO`, `ms<=0` desactiva), `net.shutdown(fd, how)` (0/1/2), `net.tcp_connect_timeout(host, port, ms)` (connect no bloqueante + `select` + `SO_ERROR`, timeout <0 delega en el connect bloqueante; en Windows vía `ioctlsocket`) | Bloque 6c de `scripts/test_features.sh`: timeout, half-close, refused, unreachable, argumentos inválidos |
| Asignación a campos de elementos de array daba E307 | El checker y el verificador aceptan `a[i].campo = x` cuando el array base es un local mutable (`assign_root_mutable` / `is_valid_assign_target` recursivos); HIR usa `gen_field_lvalue` evaluando base e índice una vez; legacy añade rama `Index` a `gen_lvalue`. Arrays inmutables y `Map` siguen dando E307. `docs/MEMORY_MODEL.md` M-3 actualizado | `tests/array_field_assign_test.quill` (HIR y legacy), `check_tests.rs::p2_indexed_assignment_mutability_rules` |
| `str.lower()/upper()` solo plegaban ASCII | Tablas Unicode 16 inline en el runtime (`scripts/gen_unicode_case.py`), decodificador/encoder UTF-8 estricto, plegado completo (incluida sigma final contextual, ß→SS, ﬁ→FI, İ→i+U+0307), bytes inválidos preservados uno a uno, fast path ASCII. Verificadas 0 discrepancias en 1.112.064 puntos de código | `tests/stdlib_test.quill::test_unicode_case` |
| `Map` no garantizaba orden de inserción | Lista doblemente enlazada interna en el mismo bloque `malloc` que `ctrl`+`slots`: inserción nueva O(1), update no mueve, delete O(1), rehash reconstruye el orden, clear lo resetea. `keys()`/`values()`/`keys_into`/`vals_into`, iteración y serialización JSON respetan orden, también en rutas `_ii` | `tests/map_order_test.quill` (HIR y legacy) |
| `net.recv` no distingue EOF, timeout y error | Nuevo `net.try_recv(fd, max) -> Result[str, str]` (solo HIR): `Ok(datos)`, `Ok("")` para EOF ordenado, `Err("timeout")` recuperable, `Err("invalid argument")` y `Err("recv failed: ...")`. Runtime `q_net_try_recv` POSIX/Windows con `EINTR` reintentado; `net.recv` conserva su contrato | Bloque 6d de `scripts/test_features.sh`: datos, timeout, reintento tras timeout, EOF, respuesta, argumentos inválidos |
| Hint engañoso en E267 (`thread.spawn`) | El diagnóstico sugiere ahora literales o comunicación por ficheros/sockets/canal explícito; se documenta por qué no se añade captura de entorno | `err_thread.quill` en `scripts/test_features.sh` |
| Servidor HTTP de ejemplo sin timeout de cliente ni drenaje | Tras `accept` fija 500 ms de timeout; si falla cierra; tras atender hace `net.shutdown(c, 1)` y `net.close(c)` | `slow_client_probe` del benchmark |
| Las tres implementaciones del procesador no coincidían en plegado Unicode | Quill ya lo hace; C usa `setlocale(LC_CTYPE, "C.UTF-8")` + `mbrtowc`/`towlower`/`towupper`/`wcrtomb` con fast path ASCII; Rust pasa a `to_lowercase()/to_uppercase()`. Test compartido restaurado a la expectativa correcta (`"ñandú"`, `"G"`, `["á"]`) | `apps/tests/run_tests.py` |

## 2. Validación ejecutada

- `cargo test --release`: 133 passed, 0 failed.
- `./target/release/quill test tests/`: 33 passed, 0 failed.
- `./scripts/test_features.sh`: rc 0 (incluidos red/timeout y eprint variádico), log `/tmp/quill/test_features_after.log`.
- `./scripts/validate.sh`: rc 0, `VALIDATION OK`, sin pasos omitidos (cargo tests 133/133, quill tests, ASan+UBSan+LSan GCC y Clang, arith, overflow, tooling, feature tests, meta-tests 18/18, fuzzing, mutation testing, benchmarks), revalidado tras la consolidación en `/tmp/quill/validate_full.log`.
- Suite compartida de apps (`python3 apps/tests/run_tests.py`): `[quill] 302`, `[c] 302`, `[rust] 302`, `906/906` y equivalencia de todas las salidas del benchmark (`MATCH`) con 0 errores HTTP.
- Benchmarks: `apps/bench/results/bench_20261226_015442.json` (estado de esta misión) y
  `apps/bench/results/bench_20261226_021806.json` (tras la consolidación); baseline original en
  `bench_20261226_002106.json`.

## 3. Benchmarks antes/después (Quill)

Tras la consolidación de 2026-12-26 los resultados vigentes están en
`apps/bench/results/bench_20261226_021806.json` y resumidos en `docs/QUILL_CONSOLIDACION_REPORT.md`.
Quill queda en processor 100k 289,602 ms / 294,05 MB (frente a 299,717 ms / 312,24 MB del estado
anterior), CLI startup 0,362 ms / 2140 kB, HTTP `health_c8` 155.136 rps y `mixed_c8` 148.781 rps,
con todas las salidas `MATCH` y 0 errores HTTP.

C/Rust no cambian de forma sustancial (solo el procesador adopta plegado Unicode). El coste
principal de Quill viene de las tablas Unicode (comprimidas por runs, ~+52 KB de datos en el
runtime y un parseo Unicode en el procesador) y de los enlaces de orden del `QMap` (1 byte por
enlace hasta cap 128, 4 bytes por encima; el sobrecoste de RSS en 100k queda en ~+3,3 % frente al
baseline); el throughput HTTP y el arranque se mantienen dentro del ruido de las repeticiones.

## 4. Decisiones técnicas

- **Sin cambios de lenguaje**: las funciones nuevas son operaciones de stdlib (`JsonTryParse`,
  `FsTryRead`, `NetSetTimeout`, `NetShutdown`, `NetTcpConnectTimeout`) y `eprint` mantiene su
  forma variádica.
- **Mantener `json.parse`/`fs.read` con su comportamiento** y añadir variantes `try_*` evita romper
  apps y tests existentes; las variantes devuelven `Result` con el error en `err` `owned`.
- **Orden de Map**: la lista doblemente enlazada va en el mismo bloque `malloc` que `ctrl/slots`, sin
  asignaciones extra por entrada y sin cambiar la API; `keys()`/`values()` recorren la lista (O(n),
  igual que antes) y el hash sigue siendo O(1).
- **Unicode**: tablas generadas offline e incrustadas (sin dependencias nuevas), fast path ASCII
  para no penalizar el caso común, y preservación de bytes inválidos para no romper datos binarios.
- **E307**: se generaliza el lvalue existente sin permitir mutar arrays inmutables ni `Map`; no
  requiere cambiar el modelo de memoria (documentado en M-3).
- **Red**: `net.set_timeout`/`shutdown`/`tcp_connect_timeout` son independientes del resto y
  portables (POSIX/Windows); el servidor de ejemplo los usa de forma explícita en lugar de
  activarlos por defecto en `accept`.

## 5. Limitaciones restantes

- `net.recv` sigue devolviendo `""` tanto en EOF/error como en timeout para no cambiar el
  contrato existente. Para distinguirlos está `net.try_recv(fd, max) -> Result[str, str]` (solo
  HIR): `Ok("")` es EOF ordenado, `Err("timeout")` es recuperable y los demás errores vienen
  descritos.
- `thread.spawn` sigue sin capturar variables del entorno ni parámetros; los objetos mutables
  compartidos entre hilos no son atómicos (solo los pools del runtime y el listener compartido
  están sincronizados). El hint de E267 ya no sugiere globals inexistentes.
- En C, el plegado Unicode del procesador usa el mapeo simple de `towlower/towupper` de libc
  (no expansiones multi-carácter como ß→SS o ﬁ→FI, que sí hacen Quill y Rust). El test compartido
  no cubre esas expansiones en C; sería un cambio de libc o usar ICU, descartado por dependencia.
- El `Map` de Quill añade ~+3,3 % de RSS en el caso de 100k entradas tras compactar los
  enlaces de orden; `keys()`/`values()` siguen creando un array nuevo (no hay iterador sin
  asignación).
- El servidor HTTP de las apps sigue siendo de 4 workers bloqueantes sin keep-alive; el benchmark
  abre una conexión por petición. C y Rust no tienen timeout de cabecera equivalente y por eso
  su `slow_client_probe` sigue siendo `False`.
- La validación de bytes UTF-8 inválidos en `str.lower/upper` se verificó con un arnés ad hoc del
  runtime y no con literales Quill, porque el lexer de Quill no admite bytes crudos en cadenas.

## 6. Reproducir

```bash
cargo test --release
./target/release/quill test tests/
./scripts/test_features.sh
./scripts/validate.sh
# apps y benchmark
./target/release/quill build --release apps/http_server/server.quill
./target/release/quill build --release apps/json_processor/processor.quill
./target/release/quill build --release apps/notes_cli/cli.quill
gcc -O3 -DNDEBUG -pthread apps/json_processor/processor.c -ljson-c -lm -o apps/json_processor/processor
python3 apps/tests/run_tests.py
python3 apps/bench/run_bench.py
```

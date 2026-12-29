# Consolidación de fiabilidad, stdlib y memoria de Quill

Fecha: 2026-12-26. Árbol: `/path/to/quill` (el original `/path/to/quill-baseline` no se tocó).

Este informe cierra la misión de consolidación sobre `docs/QUILL_FIABILIDAD_STDLIB_REPORT.md`:
resolver las tres limitaciones pendientes (resultado recuperable en `net`, captura de entorno en
`thread.spawn` y coste de memoria de tablas Unicode y `Map`) sin cambiar garantías ni comportamiento
existente.

## 1. Cambios

| Área | Cambio | Pruebas |
| --- | --- | --- |
| `net.try_recv` | Nueva operación HIR `net.try_recv(fd, max) -> Result[str, str]`: `Ok(datos)`, `Ok("")` = EOF ordenado, `Err("timeout")` recuperable, `Err("invalid argument")`, `Err("recv failed: ...")`. Runtime `q_net_try_recv` en POSIX y Windows con `EINTR` reintentado. `net.recv` queda intacto (devuelve `""` en EOF/timeout/error) | Bloque 6d de `scripts/test_features.sh`: datos, timeout acotado, recuperación tras timeout, EOF, respuesta, argumentos inválidos y `net.recv(-1, 16).len() == 0` |
| `thread.spawn` | Se mantiene la prohibición de capturas (E267) y se corrige el hint, que mencionaba globals inexistentes; ahora indica usar literales o comunicarse por ficheros/sockets/canal explícito. No se implementa captura de entorno | `err_thread.quill` verifica E267 y el nuevo hint |
| `Map` | Orden de inserción compactado: `order_head`/`order_tail` pasan a `uint32_t` (`UINT32_MAX`); enlaces `next`/`prev` en el mismo bloque `malloc` que `ctrl`+`slots`, con `uint8_t` (centinela `0xFF`) cuando `cap <= 128` y `uint32_t` para `cap > 128`. Sin campo extra de modo; helpers `q_map_link_get/set`, `q_map_next_idx`; `q_map_rehash` recorre el mapa antiguo por copia `QMap old = *m` | `tests/map_order_test.quill` ampliado con transición cap 128→256 con borrados/reinserción y objeto JSON de 140 campos |
| Unicode | Tablas comprimidas por rangos: `QUniRun {lo, info}` con delta con signo de 24 bits y longitud de run de 8 bits (673 runs lower, 684 upper) y `QUniMulti {cp_n, dst[3]}` con el número de codepoints en los bits 21+ (16 B/entrada). Búsqueda binaria del último run con `lo <= cp`; verificado exhaustivamente contra Python Unicode 16.0.0 en los 1.112.064 escalares (lower y upper, incluidas sigma final y expansiones multi) | `tests/stdlib_test.quill::test_unicode_case` con límites de runs y expansiones de 3 codepoints; arnés temporal de verificación exhaustiva |

## 2. Decisiones técnicas

- **`net.try_recv` solo HIR**: se añade como `StdlibOp::NetTryRecv` con semántica `Result`; el backend
  legacy no gana una API nueva y `net.recv` conserva su contrato. Así los programas existentes no
  cambian y el servidor de ejemplo puede migrar cuando le convenga.
- **`thread.spawn` sin captura**: soportar captura completa exige un modelo de ownership y
  contadores de referencia atómicos (`QStrHdr.rc`, `QArr.rc` y `QMap.rc` son `int64_t` planos).
  Una implementación parcial solo para escalares (~7–9 ficheros, 200–300 líneas) se consideró poco
  rentable frente al riesgo de compartir datos mutables entre hilos sin contrato; se prefiere
  documentar la limitación y corregir el hint. La alternativa completa queda en roadmap junto con
  RC atómico.
- **`Map` compacto**: el gasto extra de orden eran dos arrays `uint32_t` por capacidad. Los mapas
  pequeños usan 1 byte por enlace con `0xFF` como fin; el modo se deriva de `cap <= 128` (las
  capacidades son potencias de dos ≥ 16), sin añadir estado ni cambiar la API. El rehash lee los
  enlaces antiguos desde una copia de la cabecera antes de liberar el bloque viejo.
- **Unicode por runs**: los mapeos simples se agrupan en runs con delta constante y los multi se
  empaquetan en 16 bytes (antes 20–24). La sección generada baja de 67.628 a 52.339 bytes y el
  fast path ASCII no cambia; se mantiene la verificación exhaustiva frente a Unicode 16.0.0.

## 3. Benchmarks (Quill)

Resultados en `apps/bench/results/bench_20261226_021806.json`; baseline pre-misión
`bench_20261226_002106.json` y estado tras la misión anterior `bench_20261226_015442.json`.
Todas las salidas del benchmark son `MATCH` y los errores HTTP son 0.

| Medida | Baseline | Tras misión anterior | Ahora | Δ vs misión anterior |
| --- | --- | --- | --- | --- |
| Processor 100k wall | 293,222 ms | 299,717 ms | 289,602 ms | −3,4 % |
| Processor 100k RSS | 284,74 MB | 312,24 MB | 294,05 MB | −18,2 MB (−5,8 %) |
| Processor 10k wall / RSS | 29,076 ms / 30,34 MB | 30,484 ms / 32,93 MB | 29,444 ms / 31,09 MB | −3,4 % / −1,8 MB |
| Processor 1k wall / RSS | 3,080 ms / 4,90 MB | 2,978 ms / 5,48 MB | 2,986 ms / 5,20 MB | +0,3 % / −0,27 MB |
| CLI startup | 0,345 ms / 2112 kB | 0,359 ms / 2144 kB | 0,362 ms / 2140 kB | +0,003 ms / −4 kB |
| CLI `list_10k` | 17,474 ms | 18,739 ms | 18,462 ms | −1,5 % |
| CLI `list_json_10k` | 24,451 ms | 25,061 ms | 24,252 ms | −3,2 % |
| HTTP `health_c8` | 153.351 rps | 154.203 rps | 155.136 rps | +0,6 % |
| HTTP `health_c32` | 165.896 rps | 163.644 rps | 161.872 rps | −1,1 % |
| HTTP `health_c64` | 165.533 rps | 161.927 rps | 162.319 rps | +0,2 % |
| HTTP `echo_small_c8` | 131.767 rps | 128.075 rps | 131.648 rps | +2,8 % |
| HTTP `mixed_c8` | 147.361 rps | 148.403 rps | 148.781 rps | +0,3 % |
| Server startup / idle RSS | 1,343 ms / 2276 kB | 1,391 ms / 2284 kB | 1,501 ms / 2284 kB | +0,11 ms / 0 kB |

Tamaños de binario Quill (`cli`/`processor`/`server`): baseline 96.472 / 67.368 / 47.864 B;
tras misión anterior 104.624 / 100.536 / 68.696 B; ahora 100.480 / 84.104 / 64.744 B. La
compresión Unicode reduce el procesador en ~16 KB y el servidor en ~4 KB. Frente al baseline queda
un crecimiento residual por las funcionalidades añadidas (tablas Unicode y orden de `Map`) y
el `processor 100k` conserva ~+3,3 % de RSS; no se detecta regresión de CPU ni de concurrencia
fuera del ruido de las repeticiones.

## 4. Validación

- `cargo build --release`: OK.
- `./target/release/quill test tests/`: 33 passed, 0 failed.
- `./scripts/test_features.sh`: RC 0 (incluye bloque 6d de `net.try_recv` y E267).
- `python3 apps/tests/run_tests.py`: 906/906 (`[quill] 302`, `[c] 302`, `[rust] 302`).
- `python3 apps/bench/run_bench.py`: RC 0, todas las salidas `MATCH`, 0 errores HTTP.
- `./scripts/validate.sh`: RC 0, `VALIDATION OK`, sin pasos omitidos (cargo tests 133/133,
  quill tests, ASan+UBSan+LSan GCC y Clang, arith panics, overflow, tooling, feature tests,
  meta-tests 18/18, fuzzing, mutation testing y benchmarks); log
  `/tmp/quill/validate_full.log`.

## 5. Limitaciones restantes

- `thread.spawn` sigue sin capturar variables del entorno ni parámetros; los objetos mutables
  compartidos entre hilos no son atómicos. El hint de E267 ya no sugiere globals inexistentes.
- `net.try_recv` solo existe en HIR; el backend legacy mantiene `net.recv` y los errores como
  valores negativos. `net.recv` conserva `""` para EOF/timeout/error.
- Las tablas Unicode siguen añadiendo peso al binario y un coste de búsqueda binaria en el plegado
  no ASCII; el fast path ASCII y las expansiones multi se mantienen correctos.
- El `Map` compacto reduce el sobrecoste de orden pero no lo elimina; `keys()`/`values()` siguen
  creando un array nuevo.
- La validación de bytes UTF-8 inválidos en `str.lower/upper` sigue siendo un arnés ad hoc del
  runtime, no literales Quill.

## 6. Reproducir

```bash
cargo build --release
./target/release/quill test tests/
./scripts/test_features.sh
python3 apps/tests/run_tests.py
python3 apps/bench/run_bench.py
./scripts/validate.sh
```

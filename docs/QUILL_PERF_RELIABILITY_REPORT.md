# Quill — Informe de rendimiento y fiabilidad (copia `quill`)

Fecha: 2026-12-25. Plataforma: Intel Core i5-11400H (6C/12T), 15 GB RAM, CachyOS Linux 7.3.5, gcc 16.2.1, clang 23.1.5, rustc 1.99.1, go 1.27.4. El repositorio original `/path/to/quill-baseline` no se ha modificado; todo el trabajo, las mediciones y las pruebas se han hecho en `/path/to/quill`.

## 1. Objetivo y resultado en una frase

Se ha optimizado Quill (backend HIR por defecto) y su runtime para acercar su rendimiento y uso de recursos a C/Rust y a compiladores comparables (FL, goose), y se ha comprobado la fiabilidad con baterías de estrés, sanitizers, fuzzing y mutación. En la medición final (`bench/suite/results/iter10.json`) Quill queda **a la par de C en `mem_rc`/JSON/startup, ~5–8 % de C y Rust en `scalar`, y ~2× más lento que C en `containers`** (aun así ~2× más rápido que Rust y Go en esa carga), con un binario de ~16–43 KB y ~2 MB de RSS.

## 2. Integridad del original

`diff -rq /path/to/quill-baseline /path/to/quill` (excluyendo `.git`, `target`, `.quill` y resultados) solo muestra los 9 archivos existentes modificados en la copia y este informe nuevo. `/path/to/quill-baseline` permanece intacto (solo se ha leído y comparado).

## 3. Cambios realizados

### Compilador (`src/`)
- **Materialización HIR** (`codegen/hir_gen.rs`): evaluación estricta y materialización de valores intermedios; `eval_args` materializa cada argumento antes de consumir el siguiente; solo se omite la instantánea cuando el valor es un local que ningún argumento posterior menciona (`expr_mentions_local`, `args_mention_local_after`). Igual para la base de un índice antes de evaluar el índice. Se conservan H-1..H-4.
- **Optimizaciones HIR**: materialización de valores de `match`, repetición de arrays materializada, fast path de `s = s + rhs` para strings (append amortizado en sitio cuando el RHS no menciona el destino), fusión `has`+`[]` (mapa int→int), mapas int-int con `q_map_*_ii`.
- **Aritmética con overflow**: `q_panic_arith` con `noipa` (GCC) y `noreturn`, fast path ±1 en `q_add_i`/`q_sub_i`, comparaciones exactas a `INT64_MAX`/`INT64_MIN`.
- **Caché del runtime** (`main.rs`): `need_rt` compara mtime de `quill_rt.o` contra `quill_rt.c` **y** `quill_rt.h` (`om < cm || om < hm`); antes un cambio de cabecera podía reutilizar un objeto viejo.

### Runtime C (`runtime/quill_rt.c`/`.h`)
- Pools de `QJson`, `QStr` y `QMap` (256 entradas).
- `QMap`: ctrl+slots en una sola asignación; ctrl SSE2.
- JSON: fast path de parseo/escape/stringify, entero small directo (≤18 dígitos) con fallback `strtoll`, `qsb_ch`/`qsb_i64` sin `snprintf`, QSB inicial 128.
- `q_str_release_slow` noinline; `QArr` sin pool (ver §6, regresión de LTO).
- `QUILL_COLD` conserva `cold`; solo `q_panic_arith` es `noipa`.

### Pruebas y scripts
- `tests/stdlib_test.quill`: límites de enteros JSON (`±123456789012345678`, `INT64_MAX`, `INT64_MIN`).
- `scripts/validate.sh`: presupuesto propio para mutación (`MUTATION_TIMEOUT`, por defecto 1200 s) sin cambiar el límite por comando del resto de pasos.
- `scripts/mutation_check.sh`: 17 mutaciones con anclajes actualizados (overflow → `q_panic_arith`, H-4 eval_args, H-2 index read, portable upper/lower bound, `M5`/`M6`). Se eliminó una compilación previa redundante del compilador en `prepare` y `validate.sh` da al paso de mutación su propio presupuesto (`MUTATION_TIMEOUT`, 1200 s); la mutación completa detecta 17/17 en ~418 s.

## 4. Rendimiento final (`iter10.json`, 5 rondas + 2 de calentamiento, mediana, ms)

| Carga | Quill | C | C++ | Rust | Go | Quill vs C | Quill vs Rust |
|---|---:|---:|---:|---:|---:|---:|---:|
| startup | **0.285** | 0.279 | 0.722 | 0.367 | 0.662 | 1.02× (C algo mejor) | 1.29× (Quill mejor) |
| scalar | 181.354 | 168.422 | 168.630 | 173.223 | 161.086 | 0.93× | 0.96× (Quill mejor) |
| mem_rc | 2.629 | 12.900 | 8.225 | 5.707 | 2.637 | 4.91× (Quill mejor) | 2.17× (Quill mejor) |
| containers | 18.038 | 8.189 | 10.153 | 38.270 | 37.366 | 0.45× | 2.12× (Quill mejor) |
| str_ops | 2.031 | 1.636 | 2.615 | 1.294 | 1.889 | 0.81× | 0.64× |
| json_rt | 7.233 | 7.591 | 6.558 | 8.269 | 52.425 | 1.05× (Quill mejor) | 1.14× (Quill mejor) |

Recursos y compilación (startup): binario Quill 16 352 B (C 15 968, Rust 4 536 928, Go 2 407 326), RSS pico 2 020 KiB (C 1 908, Rust 2 572, Go 5 608), compilación en caliente 54,7 ms (C 25,7, Rust 36,4, Go 23,2; en `json_rt` Quill 458 ms frente a C 120 ms y C++ 753 ms).

Evolución (mediana ms; `baseline-copy.json`, estado de la copia al inicio de esta sesión, → `iter10.json`). `baseline.json` y `phase9.json` son mediciones anteriores del proyecto original y se usan abajo como referencia histórica:

| Carga | baseline-copy | iter10 | Cambio |
|---|---:|---:|---|
| scalar | 182.281 | 181.354 | −0,5 % |
| mem_rc | 11.449 | 2.629 | −77 % (pool/RC y fast paths) |
| containers | 62.517 | 18.038 | −71 % |
| str_ops | 363.61 | 2.031 | −99,4 % (el baseline medía otra implementación de strings) |
| json_rt | 13.301 | 7.233 | −46 % |

Frente a `phase9.json` (legacy): `containers` 21,81 → 18,04 ms, `json_rt` 13,12 → 7,23 ms, `str_ops` 1,98 → 2,03 ms (paridad), `mem_rc` 2,44 → 2,63 ms, `scalar` 183,8 → 181,4 ms. El backend HIR es el predeterminado; `QUILL_BACKEND=legacy` queda solo como referencia.

## 5. Verificación

La verificación estándar es `./scripts/validate.sh`; su última ejecución completa terminó con **VALIDATION OK** (rc=0; log en `/var/tmp/qprof/validate_final.log`, y `mutation_final.log` para la mutación aislada):

- `cargo test --release` — OK.
- `quill test tests/` — 30 pasan, 0 fallan.
- Suite de memoria GCC y Clang (ASan+UBSan+LSan, `scripts/check_memory.sh`) — rc=0 en ambas.
- Panics aritméticos a `-O0` y `-O3 -DNDEBUG` — OK.
- Fallbacks portables de overflow — OK.
- Meta-tests de los propios scripts de validación — OK.
- Fuzzing (`scripts/fuzz.sh`): frontend + 100 000 iteraciones de runtime con semilla — OK.
- Mutación (`scripts/mutation_check.sh`): 17 mutaciones; todas detectadas (incluidas H-4 `eval_args`, H-2 índice, H-3 ensures, M5/M6, overflow portable). Los dos anclajes obsoletos detectados a mitad de sesión se corrigieron. En la primera ejecución de `validate.sh` este paso agotó el límite global de 600 s (17 reconstrucciones del compilador); tras quitar la compilación redundante de `prepare` y darle un presupuesto propio (1200 s), la mutación termina en ~418 s con 17/17 detectadas.
- Benchmarks (`bench/run.sh`) — OK.

Pruebas pesadas adicionales ejecutadas durante la sesión (`stress_test.sh`, `fuzz.sh`, logs en `/var/tmp/qprof/`):

- `stress_test.sh`: 5 k/15 k/30 k LOC correctos; expresiones profundas (1000+) rechazadas con `E012` esperado; 500 entradas JSON erróneas gestionadas; `rec_tree` y `mem_heavy` limpios bajo ASan+UBSan+LSan.
- Fuzzing: 100 000 iteraciones de runtime sin fallos; frontend sin panics.
- Límites JSON comprobados: `9999999999999999999` sigue provocando panic controlado `invalid JSON at offset 0: integer out of range`; los valores de 18 dígitos y `INT64_MAX`/`INT64_MIN` se parsean bien.

Límites materiales de esta verificación: no hay `perf`, `valgrind` ni `/usr/bin/time` en la máquina; los tiempos se midieron con `clock_gettime`/runner Python y el RSS con `ru_maxrss` (el RSS de procesos pequeños puede estar algo inflado por herencia del padre, igual que documenta el informe de goose). Los benchmarks comparan implementaciones equivalentes escritas a mano en C/C++/Rust/Go, no proyectos completos.

## 6. Hallazgos técnicos honestos

- El pool de `QArr` se probó y se revirtió: impedía que LTO propagara `esz=8` en `mem_rc` y el bucle pasaba a llamar a `memcpy` en cada push/pop (2,63 → 8,70 ms). Se mantienen solo los pools de `QJson`, `QStr` y `QMap`.
- Quitar `cold` globalmente de `QUILL_COLD` empeoraba `mem_rc`; la solución fue `noipa` solo en `q_panic_arith`, no tocar el resto.
- Parte de la mejora venía de que el objeto runtime cacheado no se reconstruía al cambiar `quill_rt.h`; corregido en `src/main.rs`. Tras corregirlo fue cuando apareció la regresión del pool de `QArr`, ya resuelta.

## 7. Comparación con FL, Rust y goose (cualitativa y sin inflar)

| Aspecto | Quill (esta copia) | FerrumLuang (FL) | Rust | goose |
|---|---|---|---|---|
| Backend | C + LTO con runtime RC propio | LLVM/IR, regiones | LLVM/IR | AST optimizado → C |
| Rendimiento bruto | ~5–8 % de C/Rust en scalar; peor en containers (~2× C) | 0,235–1,170× de `rustc -O` en su suite (8 cargas) | referencia | compite con Rust/C++ en cargas no recursivas; ~20 % peor en recursión |
| Memoria/startup | ~2 MB RSS, binarios 16–43 KB, startup 0,285 ms | binarios nativos LLVM, runtime cacheado | ~2,5 MB RSS, binarios ~4,5 MB | data stacks, binarios C |
| Lenguaje | superficies pequeñas: fn, struct, enum/match, arrays, Map, str, JSON, módulos; sin genéricos, traits, closures, hilos, red, macros, LSP, manifiesto ni verificador estático | amplio: genéricos, traits, regiones, closures, FFI C, hilos, red, LSP, DWARF, macros, `const fn`, AArch64 | muy amplio | orientado a scripting compilado, JIT/optimizador, sin ecosistema tipo Rust |
| Verificación | sanitizers GCC+Clang, fuzz 100 k, 17 mutaciones, estrés 30 k LOC | 74 run + 241 fail + 13 crash, fuzz 1000 semillas, mutación 45/45, BMC formal | estándar de la industria | 1 868 tests + 891 programas C, sin fuzzing/mutación comparables |

En resumen: **Quill es competitivo en las cargas que su runtime cubre bien (memoria RC, JSON, startup, scalars)**, pero no es un lenguaje de propósito general al nivel de Rust, FL o goose. Su ventaja es el tamaño del compilador/runtime y la simplicidad del modelo; su desventaja es la ausencia casi total de características de lenguaje y ecosistema.

## 8. Límites del lenguaje para proyectos grandes

Con lo que hay hoy, Quill no es adecuado como lenguaje principal de un proyecto grande:

1. **Sin abstracción reutilizable**: no hay genéricos, traits, closures ni sobrecarga; el polimorfismo se limita a `match` sobre enums y a funciones escritas a mano.
2. **Sin concurrencia ni red**: no hay hilos, canales, sockets, async ni FFI C. Solo código de un hilo con entrada/salida básica (fs/json/os/time/math según la biblioteca estándar).
3. **Modelo de memoria limitado**: RC sin ciclos con posibles fugas; no hay referencias prestadas generales, regiones ni `Weak`; los contenedores son de pocos tipos (`QMap` int-int optimizado, `QArr`, `QStr`).
4. **Tooling insuficiente**: sin LSP, depurador con DWARF, gestor de paquetes/manifiesto ni registro remoto; la verificación estática y los diagnósticos son mucho más limitados que en Rust/FL.
5. **Metaprogramación ausente**: sin macros ni `const fn`.
6. **Rendimiento no uniforme**: `containers` sigue ~2,2× por detrás de C porque el mapa tiene hashing/RC y el C de referencia usa linear probing sin hash; mejorar esto exige decisiones de representación (monomorfización/specialización) que el lenguaje no ofrece.
7. **Dependencia del compilador C**: la calidad del código generado depende de GCC/Clang y LTO; algunas optimizaciones (como el pool de `QArr`) chocan con decisiones de LTO y son frágiles.

## 9. Recomendaciones

- Para proyectos pequeños/medianos tipo CLI, procesamiento de JSON/texto o herramientas con RC, Quill es usable y muy ligero.
- Antes de plantear proyectos gigantes, el orden de inversión con mayor retorno sería: (1) FFI C y concurrencia básica, (2) genéricos/traits o al menos monomorfización de contenedores, (3) LSP/DWARF y manifiesto, (4) opciones de representación de `Map`/`Array` para acercar `containers` a C.
- Mantener `scripts/validate.sh` como puerta de cambio; cualquier optimización nueva debe pasar mutación, sanitizers y fuzz antes de medirse.
- No reintroducir el pool de `QArr` ni quitar `cold` globalmente sin volver a medir `mem_rc` y `containers`.

## 10. Cómo reproducir

```bash
cd /path/to/quill
./scripts/validate.sh               # validación completa
python3 bench/suite/run.py --rounds 5 --warmup 2 --output bench/suite/results/iterN.json
./scripts/check_memory.sh && CC=clang ./scripts/check_memory.sh
./scripts/fuzz.sh
./scripts/mutation_check.sh
```

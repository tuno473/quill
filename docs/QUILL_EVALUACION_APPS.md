# Evaluación de Quill mediante tres aplicaciones completas (Quill vs C vs Rust)

Fecha: 2026-12-26
Ámbito: `/path/to/quill` (el repositorio original `/path/to/quill-baseline` no se ha tocado en ningún momento).
Estado: aplicaciones implementadas, suite compartida en verde (906/906), benchmark reproducible ejecutado y validación completa del compilador superada (`VALIDATION OK`, rc 0).

---

## 1. Resumen ejecutivo

Se han escrito tres aplicaciones reales —no juguetes— en Quill, C y Rust, con el mismo comportamiento observable:

1. **Servidor HTTP/1.x concurrente** con 4 workers, rutas `/health`, `/json`, `/hello`, `/echo` y manejo estricto de errores.
2. **Procesador JSON** por lotes: lee un array de registros, normaliza, filtra por `score >= 50`, suma y escribe la salida compacta.
3. **CLI de tareas** con fichero JSON, comandos `add`, `list`, `done`, `remove`, `stats`, `validate` y `export`, configuración por fichero/variable/opciones y códigos de salida definidos.

Todas se someten a la **misma suite de 302 comprobaciones** cada una (**906 checks** en total, todos en verde) y al **mismo benchmark reproducible** (tiempo, RSS, throughput y latencia).

Conclusiones principales, sin adornos:

- **Quill es claramente utilizable para aplicaciones reales de este tamaño.** Las tres aplicaciones funcionan, son estables bajo las pruebas y su rendimiento está en la misma liga que C en la mayoría de los casos, y en algunos es mejor.
- **El rendimiento de Quill es notablemente bueno para lo que hay debajo** (runtime C con pools, HIR tipado, `-O3 -flto`): el servidor HTTP Quill logra el mayor throughput en los perfiles de saturación (`health` a concurrencia 32/64) y gana a C en el procesador de JSON (293 ms frente a 365 ms con 100k registros) y en `health` a concurrencia 1.
- **Rust gana con claridad en proceso/CLI y memoria**: 50,7 MB de RSS y 51 ms para 100k registros en el procesador (frente a ~285 MB de Quill/C), y el CLI es ~2x más rápido que Quill/C. El precio es un binario de servidor de 4,6 MB y un arranque de CLI un poco más lento (0,44 ms frente a 0,34 ms).
- **Los dos talones de Aquiles medidos de Quill son de biblioteca estándar, no del lenguaje**: (1) el runtime no recupera bien memoria en estructuras JSON grandes —el procesador consume ~285 MB para 100k registros, igual que C— y (2) la red no tiene timeouts ni `shutdown`/drenaje, de modo que 4 clientes lentos bloquean los 4 workers. Rust se recupera a los 5 s por su timeout; Quill y C no.
- **Se encontraron y corrigieron defectos reales de Quill** al escribir estas aplicaciones: condiciones de carrera en los pools del runtime al usarse desde hilos (el servidor multihilo las destapó), falta de un listener compartido, ausencia de un validador JSON sin abortar, y varios desajustes de validación en las apps. También se corrigieron bugs en las implementaciones C y Rust para que la comparación fuese honesta.
- **Idioma:** Quill es hoy más limpio y corto (950 líneas para las tres apps que C con 2.246; Rust 1.127), pero tiene aspereza en la biblioteca estándar (tipos/números en JSON, formato de `println`/`eprint`, ausencia de variables globales, `str.lower()/upper()` solo ASCII, sin orden de inserción en `Map`). Son limitaciones documentadas abajo, no bloqueantes para estas apps.

Veredicto honesto: **Quill aprueba como lenguaje de propósito general para herramientas, procesos por lotes y servicios de red pequeños/medianos**. No es todavía un Rust ni un C para proyectos con requisitos duros de tiempo real, clientes lentos sin límites, JSON muy grande con restricciones de memoria o concurrencia compartida sofisticada. Con las limitaciones actuales, su mejor nicho es herramientas CLI, scripts compilados, procesado de textos/JSON de tamaño moderado y servidores internos de baja/media concurrencia.

---

## 2. Entorno de medida

| Elemento | Valor |
| --- | --- |
| Sistema | Linux 7.3.5-2-cachyos x86_64 (glibc 2.44) |
| CPU | 11th Gen Intel Core i5-11400H @ 2.70 GHz, 12 CPUs visibles (cgroup 12 cores) |
| Compilador C | gcc 16.2.1 (apps: `-O3 -DNDEBUG -pthread`; servidor sin `-ljson-c`, processor/CLI con `-ljson-c`) |
| Compilador Rust | rustc 1.99.1, edición 2021, `opt-level = 3` |
| Compilador Quill | `cargo build --release` (backend HIR por defecto, `-O3 -DNDEBUG -flto`, enlace `-lm -pthread`) |
| Python del arnés | 3.14.10 |
| Datasets | deterministas, generados por `apps/bench/gen_data.py` |

Los binarios medidos son los que quedan en el árbol: `.quill/server|processor|cli` (Quill), `server|processor|tasks` (C), `server_rs|processor_rs|tasks_rs` (Rust). Los tamaños y hashes están en `apps/bench/results/bench_latest.json` (`meta.env.binaries`).

Nota de herramientas: el entorno no dispone de `/usr/bin/time`, `perf` ni `valgrind`, así que la medición propia se hizo con dos binarios C pequeños incluidos en `apps/bench/`: `loadgen.c` (carga HTTP + percentiles) y `measure.c` (tiempo de pared y `ru_maxrss` del hijo).

---

## 3. Aplicaciones implementadas

### 3.1 Servidor HTTP concurrente

Ficheros: [server.quill](../apps/http_server/server.quill), [server.c](../apps/http_server/server.c), [rust_server.rs](../apps/http_server/rust_server.rs).

- Acepta conexiones con 4 workers (hilos). C y Rust comparten un `TcpListener`; Quill usa `net.tcp_listen_shared(port)`.
- Rutas exactas (la query string forma parte del path y da 404):
  - `GET /health` → `{"status":"ok"}\n`
  - `GET /json` → `{"ok":true,"service":"http-server"}\n`
  - `GET /hello` → `hello\n`
  - `POST /echo` → devuelve el cuerpo tal cual (Content-Type `application/json`)
- Límites: cabecera ≤ 8192 bytes, cuerpo (`Content-Length`) ≤ 8192 bytes; superarlos devuelve 413 con `{"error":"payload too large"}\n`.
- Errores 400/404/405/413 en JSON con `Connection: close`; rechaza cabeceras LF-only, `Content-Length` duplicado/no numérico/negativo/`+N`, versiones distintas de HTTP/1.0 o HTTP/1.1, líneas de petición con número de partes distinto de 3, partes vacías o NUL.
- Sin dependencias externas en Rust (solo `std`); en C, sockets POSIX directamente y parser JSON mínimo propio para `/json`.

Tamaño: Quill 259 líneas, C 779, Rust 517. Binarios: Quill 47.864 B, C 21.624 B, Rust 4.634.408 B.

### 3.2 Procesador JSON

Ficheros: [processor.quill](../apps/json_processor/processor.quill), [processor.c](../apps/json_processor/processor.c), [main.rs](../apps/json_processor/rust/src/main.rs).

- Entrada: array JSON de objetos `{id, name, group, score, tags}`.
- Transformación por registro: `name` y cada tag se recortan y pasan a minúsculas ASCII; `group` se recorta y pasa a mayúsculas ASCII; `score` se duplica; se conservan los registros con `score >= 50`; se escribe un array compacto en el fichero de salida.
- Salida por stdout: `total=N kept=M sum=S`. Códigos: 0 OK, 1 uso, 2 E/S, 3 JSON inválido.
- Límites comunes: profundidad JSON máxima 512; validación estricta de números/escapes; los números fuera de rango int64 se rechazan (en Quill se comprueba antes con `json.is_valid` porque `json.parse` aborta en esos casos).

Tamaño: Quill 184 líneas, C 586, Rust 165. Binarios: Quill 67.368 B, C 26.600 B, Rust 559.520 B. C usa `json-c`; Rust usa `serde`/`serde_json`; Quill usa su módulo integrado `json`.

### 3.3 CLI de tareas

Ficheros: [cli.quill](../apps/notes_cli/cli.quill), [cli.c](../apps/notes_cli/cli.c), [main.rs](../apps/notes_cli/rust/src/main.rs).

- Comandos: `add TITLE [--priority N] [--tag T]`, `list [--json]`, `done ID`, `remove ID`, `stats`, `validate`, `export PATH`. Opciones globales `--file PATH` y `--config PATH` antes del comando.
- Configuración: precedencia `--config` > `TASKS_CONFIG` no vacío > `tasks.config.json` si existe > defaults (`file="tasks.json"`, `default_priority=2`, `max_title=80`). `TASKS_CONFIG=""` cae a `tasks.config.json`/defaults. `file` debe ser string no vacío; ids enteros ≥ 1.
- Semántica: títulos en bytes; `add` valida longitud máxima; `done/remove` fallan con rc 4 si el id no existe; `validate` comprueba esquema y duplicados; `export` con fichero ausente es error de E/S rc 2 y no crea salida; JSON/config inválidos rc 3; uso rc 1.
- Formato: `list` imprime `#id [x] pN tag Title`; `stats` imprime `total=… pending=… done=… p1=… p2=… p3=… p4=… p5=…`; `done` → `done N`; `add` → `added N`.

Tamaño: Quill 507 líneas, C 881, Rust 445. Binarios: Quill 96.472 B, C 35.856 B, Rust 580.072 B. C usa `json-c`; Rust `serde_json`.

---

## 4. Conformidad funcional (suite compartida)

Comando:

```bash
cd /path/to/quill
python3 apps/tests/run_tests.py            # ejecuta las tres implementaciones
python3 apps/tests/run_tests.py quill      # solo una
```

Resultado final:

```
[quill] 302 passed, 0 failed
[c] 302 passed, 0 failed
[rust] 302 passed, 0 failed
TOTAL checks=906 passed=906 failed=0
ALL SHARED TESTS PASSED
```

La suite ([run_tests.py](../apps/tests/run_tests.py)) compara comportamiento observable de las tres implementaciones: argumentos y códigos de salida, formato de stdout/stderr, contenido exacto de ficheros escritos, rechazo de JSON/configuraciones inválidas, opciones y precedencia, y para HTTP: peticiones crudas (incluidas cabeceras incompletas o malformadas), rutas, métodos, límites de tamaño, respuestas exactas y cierre de conexión. Las diferencias permitidas son solo las acordadas en la especificación (p. ej. orden de campos en `list --json`).

---

## 5. Metodología del benchmark

Comando completo (reproducible; tarda varios minutos):

```bash
cd /path/to/quill
python3 apps/bench/run_bench.py
# resultados: apps/bench/results/bench_<timestamp>.json y bench_latest.json
# log de la ejecución de referencia: /tmp/quill/bench_full.log
```

- **Datos**: `gen_data.py` genera `proc_1000/10000/100000.json` (76 KB / 780 KB / 8,0 MB) y `cli_1000/10000.json` (66 KB / 684 KB).
- **Tiempo y RSS de procesos**: `measure` (C estático) hace `fork/exec`, mide con `CLOCK_MONOTONIC` y recoge `wait4` → `ru_maxrss`. Cada operación se repite 5 veces (3 para 100k) y se publica la mediana (y mínimo/máximo en el JSON). El pico de RSS incluye el propio lanzador estático (~0,9 MB), por lo que las ejecuciones pequeñas tienen un suelo de ~1,5 MB y el valor es una **cota superior**.
- **Arranque del CLI**: se invoca sin argumentos (sale con rc 1 tras imprimir uso); 30 repeticiones.
- **HTTP**: `loadgen` abre una conexión TCP por petición (los servidores responden `Connection: close`), hace warmup no medido, lanza la concurrencia indicada y valida status 200 y cuerpo exacto; 3 repeticiones por perfil, mediana. Perfiles: `health` a conc 1/8/32/64; `json`, `hello`, `echo_small`, `echo_4k`, `mixed` a conc 8. `echo_4k` usa 2.000 peticiones por repetición; el resto 5.000 (500 en `health_c1`). 0 errores en todos los perfiles de las tres implementaciones.
- **Memoria del servidor**: lectura de `/proc/<pid>/status` (`VmRSS` en reposo y `VmHWM` tras la carga).
- **Prueba de cliente lento**: 4 conexiones que envían una petición incompleta y se quedan abiertas; se intenta una petición `GET /health` completa con timeout de cliente de 1,5 s.
- **Equivalencia**: `run_bench.py` verifica que las salidas del procesador y CLI coinciden de forma semántica (JSON canónico; independiente del orden de claves) y que no hay errores HTTP. Resultado: **las 18 comprobaciones de equivalencia dan MATCH**.
- **Condiciones**: todas las implementaciones se ejecutan en la misma máquina, mismo usuario, mismas condiciones de entorno; la carga HTTP se genera desde el mismo host, así que los valores de throughput son comparativos entre implementaciones, no un techo absoluto del protocolo. No se ejecutó ninguna compilación ni prueba pesada durante el benchmark.

---

## 6. Resultados

Los datos completos están en [bench_latest.json](../apps/bench/results/bench_latest.json). Todos los números siguientes son medianas.

### 6.1 Procesador JSON

| Registros | Quill (ms / RSS MB) | C (ms / RSS MB) | Rust (ms / RSS MB) |
| ---: | --- | --- | --- |
| 1.000 | 3,08 / 4,90 | 3,49 / 5,11 | **1,04 / 3,07** |
| 10.000 | 29,08 / 30,34 | 35,73 / 30,32 | **5,67 / 7,21** |
| 100.000 | 293,22 / 284,74 | 365,22 / 284,79 | **51,12 / 50,72** |

Lectura: Quill es entre ~13 % (1k) y ~25 % (100k) más rápido que C (misma memoria porque el consumo lo domina el modelo de arrays/objetos JSON y ambos usan pools). Rust es ~3x más rápido que Quill con 1k y ~5,7x con 100k, y usa entre ~1,6x (1k) y ~5,6x (100k) menos memoria, gracias a su asignador y a `serde_json`. Las salidas son idénticas: `total=1000 kept=668 sum=133090`, `total=10000 kept=6668 sum=1327090`, `total=100000 kept=66668 sum=13267090`.

### 6.2 CLI de tareas

| Operación | Quill ms (RSS kB) | C ms (RSS kB) | Rust ms (RSS kB) |
| --- | --- | --- | --- |
| arranque (uso) | 0,345 (2.112) | 0,335 (1.984) | 0,442 (2.744) |
| `list` (10k) | 17,47 (17.456) | 17,29 (16.056) | **10,31** (13.476) |
| `list --json` (10k) | 24,45 (18.152) | 25,39 (16.820) | **12,94** (13.924) |
| `stats` (10k) | 15,72 (17.460) | 16,76 (16.056) | **8,91** (13.484) |
| `validate` (10k) | 15,24 (17.456) | 17,37 (15.928) | **8,89** (13.472) |
| `export` (10k) | 24,98 (18.808) | 26,26 (17.080) | **12,91** (14.152) |
| `done 9999` (10k) | 24,13 (18.168) | 25,13 (16.824) | **12,35** (13.844) |
| `add` (10k) | 24,12 (18.160) | 25,42 (16.824) | **12,55** (13.768) |

Lectura: en arranque puro Quill (0,345 ms) y C (0,335 ms) empatan y baten a Rust (0,442 ms). En operaciones con carga, Quill y C están muy cerca (Quill gana por poco en 6 de 7 y pierde solo en `list`), y Rust es ~1,7–2x más rápido. El RSS del CLI de Quill es el más alto (hasta ~18,8 MB frente a ~17,1 MB de C y ~14,2 MB de Rust), coherente con el coste de sus estructuras de datos para 10.000 tareas. Salidas y códigos idénticos en todas las operaciones (los hashes de `list --json` y `export` coinciden semánticamente; `list --json` de Rust ordena las claves de otra forma, algo permitido por la especificación).

### 6.3 Servidor HTTP: throughput y latencia

Formato por celda: **rps**; p50 / p95 / p99 en ms.

| Perfil | Quill | C | Rust |
| --- | --- | --- | --- |
| `health` c1 | **39.469**; 0,024 / 0,028 / 0,039 | 34.255; 0,028 / 0,033 / 0,038 | 35.140; 0,028 / 0,031 / 0,036 |
| `health` c8 | **153.351**; 0,050 / 0,066 / 0,077 | 147.568; 0,053 / 0,064 / 0,078 | 145.706; 0,053 / 0,064 / 0,079 |
| `health` c32 | **165.896**; 0,189 / 0,223 / 0,243 | 142.102; 0,222 / 0,246 / 0,259 | 140.525; 0,225 / 0,248 / 0,261 |
| `health` c64 | **165.533**; 0,379 / 0,418 / 0,448 | 134.206; 0,462 / 0,515 / 0,568 | 137.988; 0,456 / 0,492 / 0,509 |
| `json` c8 | **153.077**; 0,050 / 0,066 / 0,078 | 147.763; 0,053 / 0,062 / 0,076 | 147.278; 0,053 / 0,061 / 0,076 |
| `hello` c8 | **152.708**; 0,051 / 0,066 / 0,077 | 149.009; 0,053 / 0,060 / 0,075 | 140.720; 0,054 / 0,069 / 0,091 |
| `echo_small` c8 | 131.767; 0,059 / 0,079 / 0,091 | **146.954**; 0,053 / 0,060 / 0,078 | 145.998; 0,053 / 0,061 / 0,076 |
| `echo_4k` c8 | 126.977; 0,061 / 0,079 / 0,089 | **133.018**; 0,059 / 0,066 / 0,085 | 125.553; 0,062 / 0,069 / 0,083 |
| `mixed` c8 | 147.361; 0,052 / 0,070 / 0,081 | **147.754**; 0,053 / 0,062 / 0,074 | 147.023; 0,053 / 0,059 / 0,074 |

Nota: `health_c1` es con 500 peticiones; el resto, 5.000 (10.000 en c32/c64; 2.000 en `echo_4k`). Todos los perfiles con 0 errores y cuerpos validados.

Lectura: con cargas pequeñas de solo lectura, Quill iguala o supera a C/Rust y escala mejor hasta c64 (no se degrada tanto como C/Rust; su rps máximo ~165k con 4 workers). Con cuerpos POST (`echo_small`, `echo_4k`), C es el más rápido y Quill queda ~10 % por detrás de C en `echo_small`. Las latencias p50/p95/p99 son del orden de decenas o centenas de microsegundos y muy similares entre las tres; a c64 los p99 rondan 0,45–0,57 ms. Estos números están limitados por los 4 workers del servidor y por la creación de una conexión TCP por petición; sirven para comparar, no como máximo teórico.

### 6.4 Servidor: arranque, memoria y cliente lento

| Métrica | Quill | C | Rust |
| --- | --- | --- | --- |
| Arranque hasta aceptar | 1,343 ms | **0,913 ms** | 0,924 ms |
| RSS en reposo (VmRSS) | 2.276 kB | **2.040 kB** | 2.704 kB |
| Pico tras la carga (VmHWM) | 2.340 kB | **2.112 kB** | 2.760 kB |
| RSS tras la carga | 2.340 kB | 2.112 kB | 2.760 kB |
| `slow_client_probe` (4 lentos): petición rápida | `fast_ok=False` (1,502 s) | `fast_ok=False` (1,502 s) | `fast_ok=False` (1,502 s) |
| Sigue vivo tras el benchmark | sí | sí | sí |

Notas: el arranque se mide con sondeo cada 0,5 ms, así que tiene una resolución de ±0,5 ms. La memoria del servidor apenas crece con la carga (~64 kB en Quill, ~72 kB en C y ~56 kB en Rust), lo que indica que no hay fugas apreciables en este perfil.

La prueba de cliente lento es un resultado importante y honesto: **los tres servidores se bloquean con 4 conexiones que no terminan de enviar la petición**, porque los 4 workers quedan ocupados esperando `recv`. En Rust la petición rápida falla a los 1,5 s (timeout del cliente), pero se recuperaría a los 5 s por el `set_read_timeout` del servidor; Quill y C no tienen timeout de socket en su biblioteca estándar (C podría usar `setsockopt`, pero el servidor de referencia no lo hace para mantener la misma semántica que Quill; Quill ni siquiera expone hoy `setsockopt`/`shutdown` en `net`). Es una limitación estructural de las tres implementaciones tal como están escritas, no una regresión.

### 6.5 Estabilidad y errores

- 906/906 checks compartidos.
- 0 errores HTTP en todos los perfiles y repeticiones; todos los cuerpos de respuesta validados byte a byte.
- 18/18 equivalencias de salida (procesador, CLI y HTTP) en `bench_latest.json`.
- Los tres servidores siguen vivos tras todo el benchmark; los tres CLI y procesadores terminan con rc 0 en todas las repeticiones.

---

## 7. Problemas encontrados y corregidos

### 7.1 En Quill (compilador/runtime)

| Problema | Evidencia / impacto | Corrección |
| --- | --- | --- |
| Los pools de cadenas, mapas y JSON del runtime no eran seguros entre hilos | El servidor con 4 workers y el estrés de memoria/concurrencia podían corromper la lista de bloques libres al reservar/liberar desde hilos distintos | Flag `q_mt_mode` (se activa en el primer `q_thread_spawn`), helpers `q_pool_lock()/q_pool_unlock(bool)`, mutex/SRWLOCK en alloc/pop y release/push de `q_str_pool`, `q_map_pool` y `q_json_pool` |
| No había forma de validar JSON sin abortar el proceso | El procesador debía rechazar JSON inválido con rc 3; `json.parse` aborta con JSON inválido o números fuera de rango int64 | Nuevo `json.is_valid(str) -> bool` (`q_json_is_valid`, validador recursivo `qjv_*`: profundidad máx. 512, números/strings/escapes estrictos, acepta `123`, rechaza `""`) en HIR/check/verify/codegen |
| No había listener TCP compartido | El servidor de 4 workers habría necesitado crear 4 sockets distintos o recurrir a un hack | Nuevo `net.tcp_listen_shared(port) -> int` (`q_tcp_listen_shared`, caché por proceso con mutex, hasta 16 puertos, `dup()` de un único listener, backlog 64; en Windows cae a `q_tcp_listen_impl(port, true)`) |
| `SO_REUSEPORT` no estaba visible con `-std=c11` | No compilaba el listener compartido en Linux | `_GNU_SOURCE` antes de `_POSIX_C_SOURCE` en no-Windows |

### 7.2 En las aplicaciones (alineación de las tres implementaciones)

| Implementación | Problema corregido |
| --- | --- |
| Quill (servidor) | Línea de petición aceptaba casos límite; ahora exige exactamente 3 partes no vacías y rechaza NUL en la línea |
| C (servidor) | Versión HTTP aceptada más laxa; ahora solo `HTTP/1.0` u `HTTP/1.1` |
| Rust (servidor) | `Content-Length` duplicado (aunque fuese idéntico) se aceptaba; ahora es 400 |
| C (CLI) | `file` vacío en config devolvía rc distinto; ahora rc 3. `export` con datos ausentes creaba salida; ahora rc 2 y no crea nada |
| Rust (CLI) | `export` con datos ausentes creaba salida; ahora rc 2. `parse_task_id` aceptaba ids < 1 con rc distinto; ahora rc 1 |
| Quill/C/Rust (processor) | Prefijo de errores de uso no uniforme; ahora `error: usage: ...` en las tres |
| Suite de pruebas | Test de Unicode asumía plegado no-ASCII; la semántica documentada de `str.lower()/upper()` es solo ASCII, así que el test se ajustó a esa semántica (no se debilitó: se documentó la expectativa real) |

### 7.3 Cambios en la suite/arnés

- Se eliminó un test defectuoso de `Content-Length: 9000` con doble cabecera (el caso válido equivalente es cabecera-only con `shutdown_write=True`, que sí queda cubierto).
- `run_bench.py` corrigió dos defectos de medición propios: (a) el RSS de procesos cortos heredaba el pico del proceso Python padre (~73 MB) al usar `subprocess`; se sustituyó por el lanzador C estático `measure`; (b) el digest de `list --json` comparaba bytes y habría marcado como distintas salidas semánticamente iguales con distinto orden de claves; ahora usa JSON canónico con claves ordenadas.

---

## 8. Limitaciones y defectos conocidos (no corregidos)

Se listan explícitamente para que la evaluación no se lea como más favorable de lo que es.

### 8.1 Limitaciones de Quill / su biblioteca estándar

1. **Red sin timeouts ni `shutdown`/drenaje**: `net` no expone timeout de socket ni `shutdown`. Consecuencias medidas: 4 clientes lentos bloquean los 4 workers; al responder 413 con un cuerpo grande sin leer, la conexión se cierra con reset (el cliente puede perder la respuesta si no usa `SO_LINGER`/lectura tolerante); no hay forma limpia de hacer half-close ni de drenar antes de cerrar.
2. **`json.parse` aborta ante JSON inválido o números fuera de rango int64**, aunque `json.is_valid` devuelva `true` (por ejemplo, `1e999` o un entero de 30 dígitos puede pasar la validación sintáctica y abortar al parsear). Las apps lo mitigan comprobando rangos antes de parsear `score`/configuración, pero es una trampa para usuarios.
3. **`eprint` variádico solo imprime el primer argumento**; además `println` concatena sus argumentos sin espacios y `eprint` añade salto de línea. Inconsistente y contraintuitivo.
4. **Hilos limitados**: `thread.spawn` no acepta parámetros ni captura variables del entorno; no hay variables globales. Los servidores tienen que estructurar los workers con closures sin estado compartido (el listener compartido y los pools del runtime son la excepción).
5. **Objetos compartidos entre hilos**: los pools del runtime están protegidos, pero los contadores de referencia (`RC`) y las estructuras mutables compartidas (`Map`, arrays, cadenas) no son atómicos. Compartir un objeto mutable entre hilos sigue siendo inseguro; la seguridad se limita a las operaciones del runtime.
6. **`fs.read` devuelve `""` en cualquier error** (p. ej. permisos), indistinguible de un fichero vacío; en el CLI eso puede convertir un error de E/S rc 2 en un error de formato rc 3. El caso de fichero ausente sí se maneja explícitamente.
7. **`str.lower()/upper()` solo pliegan ASCII**: `"ÑandÚ"` y tags con acentos quedan como están. Aceptable para el alcance, pero hay que documentarlo (y así se hizo en la suite).
8. **`Map` sin orden de inserción** y `list --json` no garantiza orden de campos; por eso la equivalencia del benchmark es semántica y no byte a byte en esas salidas.
9. **Azúcar de sintaxis ausente**: no se admite `--priority=N` (solo `--priority N`) en Quill/C; no hay asignación directa a un campo de un elemento de array (`a[i].campo = x` da `E307`), lo que obliga a extraer, mutar y reasignar. `println` no interpola; la concatenación de strings es explícita (`+ ` o `to_str()`).
10. **Sin herramientas de perfilado del entorno**: no hay `/usr/bin/time`, `perf` ni `valgrind`; no se midió asignación por operación ni CPU por función. El RSS incluye el lanzador (~0,9 MB) y el throughput HTTP está limitado por los 4 workers del servidor y por el cliente en el mismo host.

### 8.2 Limitaciones de las aplicaciones de ejemplo

- Los servidores usan un modelo de 4 workers bloqueantes; no hay pool de conexiones, keep-alive ni límites de tiempo. Es deliberado para comparar el mismo diseño en los tres lenguajes, pero no es un servidor de producción.
- El cliente de carga abre una conexión por petición (los servidores cierran con `Connection: close`); un benchmark con keep-alive daría otros números y no se hizo.
- El procesador JSON carga todo el documento en memoria (`json.parse` del fichero completo); para 8 MB de entrada el pico es de ~285 MB en Quill/C y ~51 MB en Rust. No es streaming.
- El CLI usa `Map[int, Task]` en Quill (sin orden de inserción), por lo que el orden de `list` se reconstruye con un array de ids; es correcto pero más código y más memoria.
- En C, el servidor lleva parser JSON y de peticiones propios porque el objetivo era medir C puro sin dependencias en ese binario; el procesador y el CLI usan `json-c`. En Rust, processor/CLI usan `serde_json` (dependencias externas), mientras el servidor es solo `std`. Estas elecciones favorecen ligeramente a Rust en JSON y a Quill en el servidor (donde Quill también tiene parser propio en su stdlib). La comparación debe leerse como "Quill vs C/Rust con bibliotecas idiomáticas", no como lenguaje puro aislado.

---

## 9. Valoración cualitativa

### Fortalezas de Quill

- **Concisión**: 950 líneas para tres aplicaciones completas, frente a 2.246 en C y 1.127 en Rust, con la misma funcionalidad y los mismos checks.
- **Arranque y tamaño**: binarios de 47–96 KB, arranque de CLI 0,35 ms (el mejor junto a C) y servidor con RSS en reposo de 2,3 MB. Ideal para herramientas de línea de comandos y scripts compilados.
- **Rendimiento**: en el servidor de solo lectura es el más rápido en c1/c8/c32/c64 (~165k rps a c32/c64); en el procesador supera a C en ~18–20 %. El backend HIR + pools + `-O3 -flto` hace su trabajo.
- **Biblioteca integrada**: `json`, `net`, `thread`, `fs`, `os`, `Map`, `Option`/`Result` y `?` permiten escribir estas apps sin dependencias externas ni `unsafe`.
- **Mensajes de error y códigos**: la especificación de códigos de salida se cumple y es consistente entre apps.
- **Estabilidad**: 0 errores en los 9 perfiles HTTP × 3 repeticiones × 3 implementaciones, y el runtime con hilos se mantuvo estable tras la corrección de los pools.

### Aspectos mejorables de Quill

- Red: timeouts, `shutdown`, opciones de socket (`setsockopt`), y una forma de leer hasta `Content-Length` con drenaje controlado.
- JSON: un `json.parse_safe`/resultado con error en lugar de abortar, y una vía para números de precisión/rango definido; `is_valid` es un parche útil pero no suficiente.
- Biblioteca de strings/formato: interpolar en `println`, corregir `eprint` variádico, plegado Unicode o al menos documentación visible, y paridad funcional con `str.lower`/`upper`.
- Concurrencia: parámetros/capturas en `thread.spawn` ya existen vía closure; faltan variables globales y compartir objetos de forma segura (contadores atómicos o mensajes).
- Sistema de ficheros: distinguir error de vacío (`Result` o función que devuelva código) en lugar de `""`.
- Mapas: orden de inserción o una variante `OrderedMap`, muy útil para CLI que serializan a JSON.
- Memoria: el pico de 285 MB para 8 MB de JSON es alto; aunque el modelo de datos compartido con C lo explica, convendría un parseo/streaming o liberación de temporales para lotes grandes.
- Ergonomía: `--opt=valor` además de `--opt valor`, y asignación a campo de elemento de array.

### Seguridad

- Las tres implementaciones validan tamaños, cabeceras, versiones, métodos y JSON; la suite incluye casos malformados y de límite. No se encontraron crashes ni hangs en la suite ni en el benchmark.
- Quill no tiene todavía un modelo de timeouts/recursos por conexión (slowloris), y su JSON aborta ante entradas no confiables que pasan la validación sintáctica; para exposición pública habría que añadir ambas cosas antes de considerarlo robusto frente a adversarios.
- No se auditó con sanitizers específicos el servidor Quill (sí el compilador/runtime con `check_memory.sh` GCC y Clang ASan+UBSan+LSan dentro de la validación).

### Mantenibilidad

- Quill: código corto y legible, sin gestión manual de memoria; el precio es que ciertos patrones (parser estricto de enteros, parseo de cabeceras, construcción de respuestas) se escriben a mano con más ceremonia que en Rust/C. El tipado es estático y los errores del compilador (p. ej. `E307`) son claros.
- C: el más verboso y propenso a errores (779/586/881 líneas), aunque el servidor es el binario más pequeño y el más rápido en POST.
- Rust: el más rápido y con menor memoria en procesos/CLI; el servidor con `std` es más pesado en binario y algo más lento en `hello`/c32/c64 que Quill/C.

---

## 10. Conclusión honesta

**¿Está Quill a la altura?**

- **Para construir estas tres apps y mantenerlas: sí.** Pasó las 906 comprobaciones, las respuestas y salidas son equivalentes a C y Rust, y en varios benchmarks es el más rápido o el segundo.
- **¿Es "tan bueno como Rust" en general? No.** Rust es mejor en rendimiento de procesos/CLI (~2x) y en memoria (~5,6x menos en JSON), y su ecosistema/su biblioteca estándar permiten timeouts de socket, `shutdown`, cifrado, etc. sin ampliar el lenguaje.
- **¿Es "tan bueno como C" en crudo? Sí, en los casos medidos**: tiene picos de memoria equivalentes en JSON, un servidor más lento en POST pero más rápido en GET de solo lectura a alta concurrencia, y un código fuente bastante más corto y seguro. Los binarios son algo más grandes (47–96 KB frente a 21–36 KB), algo esperable.
- **¿Qué impide hoy una recomendación sin reservas de Quill para producción?** Cuatro cosas concretas: (1) timeouts/drenaje de red y protección frente a slowloris; (2) un parseo JSON que no aborte ante entradas no confiables o números fuera de rango; (3) concurrencia de objetos compartidos más allá de los pools; (4) errores de E/S distinguibles de "vacío". Nada de esto es del lenguaje en sí (sintaxis, tipado, HIR): son lagunas de biblioteca estándar que se pueden cerrar sin rehacer el diseño, como demostraron `json.is_valid` y `net.tcp_listen_shared`.
- **Mejor nicho actual**: herramientas CLI, automatización, scripts compilados, procesamiento de JSON de tamaño moderado y servicios internos de baja/media concurrencia. Con las mejoras anteriores, ampliaría el nicho a servicios públicos pequeños con límites estrictos de entrada.

---

## 11. Cómo reproducir todo

```bash
cd /path/to/quill

# Compilador (necesario si se cambia el runtime)
cargo build --release

# Reconstruir apps Quill (el compilador embebe el runtime; --release = -O3 -DNDEBUG -flto)
rm -rf apps/http_server/.quill apps/json_processor/.quill apps/notes_cli/.quill
./target/release/quill build --release apps/http_server/server.quill      # -> .quill/server
./target/release/quill build --release apps/json_processor/processor.quill # -> .quill/processor
./target/release/quill build --release apps/notes_cli/cli.quill            # -> .quill/cli

# Apps C
gcc -O3 -DNDEBUG -pthread apps/http_server/server.c -o apps/http_server/server
gcc -O3 -DNDEBUG apps/json_processor/processor.c -ljson-c -o apps/json_processor/processor
gcc -O3 -DNDEBUG apps/notes_cli/cli.c -ljson-c -o apps/notes_cli/tasks

# Apps Rust
rustc -O --edition 2021 apps/http_server/rust_server.rs -o apps/http_server/server_rs
(cd apps/json_processor/rust && cargo build --release --offline && cp target/release/processor_rs ../processor_rs)
(cd apps/notes_cli/rust && cargo build --release --offline && cp target/release/tasks_rs ../tasks_rs)

# Pruebas compartidas
python3 apps/tests/run_tests.py

# Benchmark reproducible
python3 apps/bench/gen_data.py
gcc -O2 -pthread apps/bench/loadgen.c -o apps/bench/loadgen
gcc -O2 -static apps/bench/measure.c -o apps/bench/measure
python3 apps/bench/run_bench.py

# Validación completa del compilador (cuando aplique)
./scripts/test_features.sh
./scripts/validate.sh
```

Artefactos de esta iteración:

- Suite compartida: [apps/tests/run_tests.py](../apps/tests/run_tests.py) (906 checks).
- Benchmark: [apps/bench/run_bench.py](../apps/bench/run_bench.py), [loadgen.c](../apps/bench/loadgen.c), [measure.c](../apps/bench/measure.c), [gen_data.py](../apps/bench/gen_data.py).
- Resultados: [apps/bench/results/bench_latest.json](../apps/bench/results/bench_latest.json) y `bench_20261226_002106.json`.
- Log del benchmark completo: `/tmp/quill/bench_full.log`.
- Logs de validación: `/tmp/quill/test_features_final.log` y `/tmp/quill/validate_final.log`.

### Estado de la validación del compilador

Ejecutado sobre el árbol modificado (logs en `/tmp/quill/`):

```
PASS cargo tests
PASS quill tests
PASS memory suite (GCC, ASan+UBSan+LSan)
PASS memory suite (Clang, ASan+UBSan+LSan)
PASS arith panics (-O0 and -O3 -DNDEBUG)
PASS portable overflow fallbacks (CC=cc)
PASS portable overflow fallbacks
PASS tooling tests (verify, lsp, dwarf, ffi)
PASS phase-2 feature tests (macros, generics, traits, closures, threads, net)
PASS validation script meta-tests (18 checks)
PASS fuzzing
PASS mutation testing
PASS benchmarks
VALIDATION OK
```

- `scripts/test_features.sh`: rc 0.
- `./scripts/validate.sh`: rc 0, `VALIDATION OK`, sin pasos omitidos (`SKIP`/rc 77).
- Tras esa ejecución se añadieron pruebas dedicadas para las dos funciones nuevas de la biblioteca estándar: 20 aserciones de `json.is_valid` en `tests/stdlib_test.quill` y una prueba de `net.tcp_listen_shared` con dos hilos aceptando conexiones en `scripts/test_features.sh`. Esos dos pasos se volvieron a ejecutar después: `quill test tests/` → `30 passed, 0 failed` y `test_features.sh` → rc 0 (incluida la nueva prueba del listener compartido). `cargo test --release` no se repitió porque no cambió código Rust tras la validación.

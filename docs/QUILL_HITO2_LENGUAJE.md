# Hito 2 — Lenguaje: macros, genéricos, traits, closures, hilos y red

Fecha: 2026-12-25
Estado: implementado y verificado con tests reales. `/path/to/quill-baseline` permanece intacto.

## 1. Qué se ha añadido

| Área | Superficie pública | Implementación |
| --- | --- | --- |
| Macros | `macro nombre(a, b) { <expr> }` y `nombre!(args)` | Expansión AST antes de HIR, profundidad máxima 64 |
| Genéricos | `fn id[T](x: T) -> T`, `struct Box[T]`, `enum Maybe[T]`, llamadas `id[int](x)` e inferencia básica | Monomorfización AST a `Nombre__tipo`; cotas `T: Show` |
| Traits | `trait Show { fn show(self) -> str; }`, `impl Show for Point { ... }` | Despacho estático a `__impl_Trait_for_Type__metodo` |
| Closures | `|x: int| -> int { expr }` y tipo `fn(int) -> int` | Defuncionalización a enum `__Closure_<params>_to_<ret>` con captura por valor; llamada reescrita a `__closure_call_<enum>` |
| Hilos | `thread.spawn(|| { ... })` y `thread.join(handle)` | Runtime con pthreads (POSIX) / CreateThread (Windows) |
| Red | Módulo integrado `net`: `tcp_connect`, `tcp_listen`, `accept`, `send`, `recv`, `close` | Runtime POSIX sockets (Winsock en Windows) |
| Runtime | `-pthread` en compilación del runtime y enlace (no Windows) | `runtime/quill_rt.h` / `.c` |

Sin dependencias Rust nuevas. Los programas que no usan estas características
pasan por la transformación sin cambios en el C generado.

## 2. Sintaxis y ejemplos

### Macros

```quill
macro double(x) { x + x }
fn main() {
    println(double!(21));   // 42
}
```

Sustitución AST con límite de profundidad 64 y presupuesto global de
100 000 nodos AST por programa (una macro con dos llamadas recursivas o un
argumento duplicado crece exponencialmente y sin el presupuesto agotaba
memoria antes de profundidad 64). Diagnósticos: E260 (profundidad excedida o
presupuesto de nodos agotado), E261 (macro desconocida), E262 (aridad
incorrecta).

La sustitución es textual sobre el AST y **no tiene higiene**: un parámetro
llamado igual que un local del cuerpo de la macro puede capturarlo (p. ej.
`macro shadow(x) { { let x = 5; x } }` devuelve 5). Tampoco introduce
temporales: cada aparición de un parámetro reevalúa el argumento, así que
`twice!(bump(a))` ejecuta `bump(a)` dos veces. No pasar argumentos con
efectos secundarios a macros que usen el parámetro más de una vez.

### Genéricos

```quill
fn id[T](x: T) -> T { x }
struct Box[T] { value: T }
enum Maybe[T] { Just(T), Nothing }

let a = id[int](5);       // explícito
let b = id(7);            // inferido
let c = Box[int] { value: 9 };
let m: Maybe[int] = Maybe[int].Just(3);
match m {
    Maybe.Just(v) => println(v),
    Maybe.Nothing => println(0),
}
```

Nota de sintaxis: en esta versión los valores de enum genérico usan punto
(`Maybe[int].Just(3)`) y los patrones usan `Maybe.Just(v)`; la forma
`Maybe[int]::Just` no es válida.

Diagnósticos E273–E275 (errores de instanciación/parámetros de tipo) y E270
(cota incumplida al instanciar).

### Traits y cotas

```quill
trait Show { fn show(self) -> str; }
struct Point { x: int, y: int }
impl Show for Point {
    fn show(self) -> str { "Point" }
}
fn render[T: Show](v: T) -> str { v.show() }

let p = Point { x: 1, y: 2 };
println(render(p));
println(p.show());
```

E271 (método/trait no implementado; puede acompañar a E270 si falta el
`impl`), E272 (implementación inválida).

### Closures

```quill
fn apply(f: fn(int) -> int, x: int) -> int { f(x) }
fn main() {
    let k = 10;
    let addk = |x: int| -> int { x + k };
    println(addk(5));       // 15
    println(apply(addk, 7)); // 17
}
```

Captura variables locales por valor. Diagnósticos E266 (parámetro sin tipo),
E268 (no existe implementación de closure para esa firma), E269 (closures
anidados no soportados).

### Hilos

```quill
fn main() {
    let h = thread.spawn(|| { println("thread ran"); });
    thread.join(h);   // "thread ran" y luego "done"
    println("done");
}
```

`thread.spawn` recibe una lambda sin parámetros ni capturas y retorno
unitario; devuelve un `int` (handle). `thread.join(handle)` espera y libera.
E267: captura de variables externas en `thread.spawn`.

### Red

```quill
fn server(port: int) {
    let l = net.tcp_listen(port);
    let c = net.accept(l);
    let msg = net.recv(c, 64);
    println(msg);
    net.send(c, "pong");
    net.close(c);
    net.close(l);
}
fn main() {
    let h = thread.spawn(|| { server(45678); });
    time.sleep_ms(100);
    let c = net.tcp_connect("127.0.0.1", 45678);
    net.send(c, "ping");
    let r = net.recv(c, 64);
    println(r);
    net.close(c);
    thread.join(h);
}
```

Firmas base: `tcp_connect(str, int) -> int`, `tcp_listen(int) -> int`,
`accept(int) -> int`, `send(int, str) -> int`, `recv(int, int) -> str`,
`close(int) -> ()`. Resultados negativos (fd/bytes) indican fallo.

Endurecimiento posterior (ver `QUILL_FIABILIDAD_STDLIB_REPORT.md`):
`set_timeout(fd, ms) -> bool`, `shutdown(fd, how) -> bool`,
`tcp_connect_timeout(host, port, ms) -> int` y, solo en HIR,
`try_recv(fd, max) -> Result[str, str]` (`Ok("")` = EOF, `Err("timeout")` recuperable).
Módulos integrados: `thread`, `net`.

## 3. Diseño

La fase 2 se implementa como transformación AST antes del HIR
(`src/transform.rs`), en este orden:

1. **Macros**: expansión por sustitución textual sobre el AST (sin renombrado
   alpha) con límite de profundidad 64 y presupuesto de 100 000 nodos.
2. **Genéricos y traits**: instanciación/monomorfización a funciones, structs
   y enums concretos; resolución de métodos de trait a funciones estáticas.
3. **Closures**: descubrimiento de lambdas, creación de un enum por firma y
   conversión de cada lambda en un valor variante que captura por valor.
4. **Hilos**: `thread.spawn(|| ...)` se eleva a una función `__thread_fn_N`
   sin parámetros y se reemplaza por `ExprKind::ThreadSpawn`.

Después, el HIR (`src/hir/check.rs`, `verify.rs`, `src/hir/mod.rs`) reconoce
`ThreadSpawn` y las operaciones `StdlibOp::ThreadJoin` y `StdlibOp::Net*`, y
el codegen (`src/codegen/hir_gen.rs`) emite las llamadas al runtime
(`q_thread_spawn`, `q_thread_join`, `q_tcp_*`, `q_net_*`).

Los nodos AST nuevos que llegasen sin transformar al HIR o al codegen producen
E900 (error interno), lo que permite detectar regresiones de la fase 2 en los
tests existentes.

## 4. Límites honestos

- **Closures**: solo un nivel (sin anidamiento), parámetros siempre tipados,
  captura por valor y sin captura entre módulos ni llamada a través de un
  campo. No hay lambdas de más de un nivel ni `move`/referencias.
- **Hilos**: `thread.spawn` solo acepta lambdas nulas sin capturas (E267); no hay
  variables globales, así que la comunicación debe hacerse con literales o mediante
  ficheros, sockets u otro canal explícito. El runtime no implementa un verificador
  `Send`-like y los objetos mutables compartidos no son atómicos.
- **Red**: TCP bloqueante, sin UDP, DNS básico vía `getaddrinfo`, sin RAII. Los
  handles son `int`; `net.try_recv` (solo HIR) devuelve `Result[str, str]` y el
  resto conserva resultados negativos o `""` en fallo.
- **Macros**: son macros sintácticas de un solo nivel de patrón (lista de
  parámetros), con sustitución AST; no hay macros por patrones ni generación de
  nuevos ítems. Sin higiene (captura de nombres del cuerpo) y sin
  temporales (los argumentos pueden evaluarse varias veces). Presupuesto de
  100 000 nodos además del límite de profundidad 64.
- **Módulos**: las llamadas a funciones de un módulo importado desde una
  closure ya se tipan e infieren (incluidos los módulos integrados `json`,
  `math`, `time`, `fs`, `os`), pero la monomorfización de genéricos y la
  devolución de closures a través de un módulo siguen sin soportarse
  (`g.id("hi")` falla con E110; `g.id[str]` se parsea como índice).
- **Genéricos**: monomorfización por nombre manglado; no hay genéricos de orden
  superior ni especialización; los enums genéricos usan la sintaxis con punto
  descrita arriba.
- **Traits**: despacho estático únicamente; no hay trait objects ni
  implementaciones genéricas de trait.
- **RC**: sin cambios respecto al hito 1; no gestiona ciclos.

## 5. Verificación

- `cargo test --release`: **133/133** tests OK.
- `./scripts/test_features.sh` (nuevo, integrado en `scripts/validate.sh`):
  **10/10** checks OK: macros básicas y anidadas, genéricos fn/struct/enum con
  argumentos explícitos e inferencia, traits y cotas, closures con captura y
  paso a función, `thread.spawn` + `thread.join`, TCP cliente/servidor en un
  proceso, y diagnósticos E270, E267, E266 y E269.
- `./scripts/validate.sh` completo: **VALIDATION OK** (rc=0), log en
  `/tmp/quill/validate_hito2.log`. Incluye cargo tests, quill tests,
  memoria GCC/Clang con ASan/UBSan/LSan, panics aritméticos, fallbacks,
  tooling tests, feature tests, meta-tests, fuzzing, mutación 17/17 y
  benchmarks.

### Rendimiento (sin cambios significativos)

Medición reproducible con `python3 bench/suite/run.py --out bench/suite/results/hito2.json`:

| Workload | Mediana Quill | RSS pico | Base (~) |
| --- | --- | --- | --- |
| `startup` | 0,285 ms | 1944 KiB | ~0,285 ms / ~2 MB |
| `mem_rc` | 2,687 ms | 2180 KiB | ~2,6 ms |
| `containers` | 18,235 ms | 2268 KiB | ~18 ms |
| `json_rt` | 7,371 ms | 2132 KiB | ~7,2 ms |
| `str_ops` | 2,118 ms | 4604 KiB | — |
| `scalar` | 181,204 ms | 2164 KiB | — |

Se mantienen `-O3 -DNDEBUG -flto` en runtime release y C generado, enlazado con
`-lm` (y `-pthread` en no-Windows), sin pool de `QArr` ni cambios en los
fast paths aritméticos.

## 6. Archivos tocados

- Nuevos: `src/transform.rs`, `scripts/test_features.sh`, este documento.
- Modificados: `src/lexer.rs` / `src/parser.rs` / `src/ast.rs` (tokens, tipos
  `fn`, lambdas, genéricos, traits, impls, macros, thread.spawn),
  `src/main.rs` (`transform_program`, módulos `thread`/`net`, `-pthread`),
  `src/hir/mod.rs`, `src/hir/check.rs`, `src/hir/verify.rs`,
  `src/hir/resolve.rs`, `src/codegen/mod.rs`, `src/codegen/expr.rs`,
  `src/codegen/hir_gen.rs`, `src/lint.rs`,
  `runtime/quill_rt.h`, `runtime/quill_rt.c`, `scripts/validate.sh`.

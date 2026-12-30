# Modelo de memoria de Quill

Documento de arquitectura de la Fase 2. Decide y formaliza el modelo de memoria
de Quill tras la auditoría (`docs/AUDIT.md`).

Nota de método: la búsqueda web no estaba disponible en esta sesión (HTTP 402), así
que el estado del arte se describe de memoria y sin citas verificables online.

---

## 1. Punto de partida (evidencia)

- RC manual insertado por el codegen: dueños por variable/temporal, liberación en
  ámbitos y caminos de salida.
- Tras la Fase 1: ownership field-wise en structs/enums, hooks en contenedores,
  retain-antes-de-release, UAF de `get_or`/`for`/receptor de método cerrados.
- Huecos que quedaban: ciclos, contrato de préstamo implícito, claves de Map de
  tipos propios, UTF-8, colisiones de tipos entre módulos, RC no atómico.

## 2. Criterios

1. Seguridad de memoria · 2. Corrección semántica · 3. Rendimiento ·
4. Predictibilidad · 5. Facilidad de uso · 6. Facilidad de análisis por IA ·
y además: coste de memoria, complejidad del compilador, concurrencia futura.

## 3. Modelos evaluados

| Modelo | Seguridad | Rendim. | Memoria | Compl. compilador | Compl. programador | Concurrencia | Análisis por IA |
|---|---|---|---|---|---|---|---|
| RC (actual) | media: UAF si se rompe el contrato, ciclos | buena, O(1)/copia | baja | baja | baja | requiere atómicos | alta |
| ARC | igual que RC | overhead atómico | baja | baja | baja | buena | alta |
| RC + colector de ciclos | alta (sin fugas) | pausas acotadas | media | media-alta | baja | atómicos | media |
| Weak refs | alta (ciclos rompibles) | buena | baja-media | media (tipos) | media | buena | alta |
| Ownership estático + borrow checking | muy alta, cero runtime | máxima | muy baja | **muy alta** | **alta** | excelente | **baja-media** |
| Regiones / arena | alta dentro de la región | excelente | media (retiene) | media | media | complicada | media |
| Inferencia de lifetimes | alta | máxima | baja | muy alta | alta | excelente | baja |
| Generational references (Vale) | alta (check dinámico) | buena | media (generación por objeto) | media | baja | media | alta |
| Perceus (Koka) | alta sin ciclos | muy buena (drop-en-uso) | baja | media | baja-media | atómicos | media |
| Value semantics + COW | muy alta (sin alias) | buena si no copia | media (copias) | media | baja | excelente (inmutable) | muy alta |

La tabla es cualitativa; las cifras de desempeño de la Fase 1 están en `docs/AUDIT.md`.

### Análisis

- **RC / ARC**: determinista, simple, predecible. No rompe ciclos; en ARC el coste es
  atómico. El UAF no desaparece solo: depende del contrato de copia/préstamo. Es lo
  que ya hay, y la auditoría demostró que sus fallos eran de *implementación* del
  ownership, no del modelo.
- **RC + colector de ciclos** (trial deletion estilo Bacon-Rajan): resuelve fugas
  cíclicas con pausas acotadas y algo de complejidad. Con tipos de usuario haría falta
  que el colector supiera recorrer sus campos (los hooks actuales no exponen eso).
- **Weak refs**: solución explícita para ciclos intencionados (padre↔hijo). Requiere
  soporte de tipos (p.ej. `Weak[T]`), un contador débil en la cabecera y reglas de
  promoción a fuerte. Coste bajo, semántica clara.
- **Borrow checking**: máxima seguridad y cero coste en runtime, pero es el modelo
  con mayor complejidad de compilador y de uso, y el peor para la meta AI-first: los
  errores de lifetimes son los que más le cuestan a un agente. Además Quill aún no
  tiene genéricos ni traits, que son prerrequisito para un checker útil.
- **Generacional references**: alternativa interesante (sin checker, check en runtime
  por acceso). Pero no evita ciclos y añade overhead por acceso; con el backend C
  sería un check por acceso a todos los valores.
- **Perceus**: compilación precisa de RC con reutilización; encaja con un IR propio
  que Quill no tiene (backend C). Es una dirección de optimización, no un cambio de
  modelo.
- **Value semantics + COW**: la más prometedora a largo plazo para concurrencia (los
  valores inmutables compartidos son seguros por construcción, y un valor no puede
  contenerse a sí mismo: los ciclos son imposibles). Pero exige cambiar la semántica
  de mutación de todo el lenguaje y penaliza patrones imperativos sin una buena COW.

## 4. Problemas pendientes y solución adoptada

### A. Ciclos de referencias

Estado: confirmado (auto-ciclo de `Json`: 32.8 MB filtrados en 100k iteraciones).

Decisiones:

1. **Prevención de auto-inserción directa** (implementado): `a.push(a)`,
   `a[i] = a`, `m[k] = m`, `j.set(k, j)`, `j.push(j)` y, en el runtime,
   `q_map_set_raw` cuando el valor es `QK_MAP` y apunta al propio mapa → panic
   controlado.
   **Guard opt-in de ciclos indirectos** (implementado): `q_cycle_check_set(true)`
   activa un DFS iterativo sobre valores built-in `QArr`/`QMap` antes de cada
   inserción (`push`, `insert`, `set`, `map[k] = v`); si el hijo ya alcanza al
   destino, panic `cycle:`. Apagado por defecto, el camino normal paga solo una
   rama predecible. Los DAG compartidos se aceptan (conjunto de visitados por
   llamada) y los ciclos que pasan por structs/enums o hooks de usuario siguen
   siendo opacos y responsabilidad del programador (cubiertos por
   `runtime_rt02_cycle_release.c`, que verifica que liberarlos no corrompe ni
   recursa).
2. **Detección de ciclos indirectos de `Json`** (implementado, siempre activa
   también con `NDEBUG`): DFS del subárbol insertado antes de insertar. Coste
   O(subárbol) en cada inserción. Verificado: `a.set("b", b); b.set("a", a)` →
   panic en debug y release.
3. **Solución general** (diseñada, no implementada): `Weak[T]` en el lenguaje para
   ciclos intencionados, y colector de trial-deletion opcional para contenedores
   puramente built-in (se puede garantizar que nunca libera un objeto vivo porque
   un contenedor con hooks se trata como raíz). La condición necesaria para el
   colector es que los hooks expongan el grafo de hijos de cada tipo, que hoy no
   lo hacen.

Garantía actual: la auto-inserción directa en `Array`/`Json`/`Map` runtime y los
ciclos `Json` directos o indirectos se rechazan siempre con panic, también en
release. Con `q_cycle_check_set(true)`, los ciclos indirectos entre `QArr`/`QMap`
built-in (incluidos arrays de maps, maps de arrays y su mezcla) se rechazan con
panic. Los ciclos que pasan por tipos de usuario o hooks son responsabilidad del
programador y filtran memoria hasta que exista `Weak[T]`.

### B. Préstamos de elementos de contenedores

Contrato formal (el que implementa hoy el codegen):

- **Qué es prestar**: obtener un valor que vive dentro de otro (índice, campo,
  binding de `match`/`for`, retorno de `get`).
- **Duración**: hasta el final de la sentencia C en que se obtiene, salvo que se
  consuma. Consumirlo (asignarlo a una variable, pasarlo a una función, llamar a un
  método sobre él) lo **retiene** y lo extiende hasta el final de su ámbito.
- **Qué invalida**: mutar el contenedor (`push/pop/clear/remove/[]=`, y liberarlo).
- **Detección**: el codegen retiene todo préstamo que se consume; el receptor de
  un método prestado se retiene durante la llamada. Un préstamo usado solo dentro
  de la misma sentencia sin mutar el contenedor es seguro.
- **Garantía**: no hay referencias colgantes en el subconjunto donde toda mutación
  pasa por el codegen; el aliasing con mutación en la misma expresión queda cubierto
  por la retención del receptor (verificado con ASan).

Lo que NO se garantiza estáticamente: mutaciones mutuamente excluyentes en la misma
expresión más allá del receptor. Es un contrato documentado, no un checker.

### C. Claves de Map de tipos propios

Implementado: claves de struct/enum con hash/eq generados campo a campo
(`q_hash_elem_*`, `q_eq_elem_*`), retención/liberación de claves (`kretain/kdrop`),
tamaño de clave correcto (`q_map_new2`) y error estático `E103` si un tipo no es
hasheable (contiene `[T]`, `Map` o `Json`). Hasheable = int, float, bool, str o
struct/enum compuesto de hasheables. Verificado con colisiones, sobrescritura,
`remove`, `keys()` y 2000 claves.

### D. UTF-8

Diseño: los strings almacenan bytes UTF-8; `len()` es en bytes (como Rust).
`char_at(i)`/`s[i]` devuelven el **code point completo** que contiene el byte `i`
(si cae en un byte de continuación, retrocede al inicio). `chars()` devuelve code
points y `char_len()` cuenta code points. `split/lines/find/slice` siguen siendo por
bytes: correcto porque los delimitadores son ASCII y los índices devueltos son offsets
de byte. `upper/lower` Unicode están implementados con tablas Unicode 16 generadas
offline y comprimidas por runs (`scripts/gen_unicode_case.py`); los grapheme clusters
siguen siendo roadmap.

### E. Namespacing de módulos

Implementado: los tipos se identifican por nombre cualificado (`mod::Tipo`, raíz
`::Tipo`); el nombre C se manglea (`Q_mod__Tipo`). Resolución determinista: módulo
propio → único módulo importado que lo define → raíz. Ambigüedad → error `E104`.
Dos archivos con el mismo nombre de módulo → error `E021`. Verificado con dos
módulos que definen `Config`.

## 5. Decisión arquitectónica

**Modelo: valores con ownership + RC para valores compartidos + capa estática de
préstamos incremental.** Justificación:

- RC ya funciona y su fallo era de contrato, ya cerrado; sustituirlo por completo
  no mejora la seguridad sin un checker estático, que hoy no cabe razonablemente.
- La meta AI-first penaliza fuertemente el borrow checking completo; un contrato
  explícito con retención conserva la predictibilidad.
- La concurrency futura se resuelve con "RC por hilo + transferencia de ownership +
  atómicos explícitos para compartir", no reescribiendo el modelo.
- Si en el futuro el rendimiento del RC se vuelve crítico, la ruta es Perceus-style
  optimización en un IR propio, no un cambio de modelo.
- La dirección de largo plazo es value semantics + COW para estructuras compartidas
  entre hilos, que elimina ciclos por construcción.

Alternativa descartada por ahora: borrow checking completo (máxima seguridad, pero
prerrequisito genéricos/traits y peor ergonomía para agentes); sustitución por
arena/regiones (no general).

## 6. Semántica del modelo

- **Ownership**: cada valor con dueño (str, [T], Map, Json, struct/enum) tiene un
  dueño lógico. Las copias por valor de structs comparten los campos RC reteniéndolos.
- **Borrowing**: contiene (no posee) hasta el final de la sentencia; consumir retiene.
- **Aliasing**: permitido entre valores compartidos; la mutación a través de un
  handle es visible por todos (los contenedores son mutables in situ).
- **Mutabilidad**: `let` no reasigna la variable; `var` sí. Los campos e índices
  requieren base `var` para asignarse.
  - *Nota M-3 (post-M6):* la regla de `var` se aplica recorriendo la base del lvalue: cadenas de campos hasta una raíz local, y un elemento de array cuyo contenedor es una raíz local (`var arr: [S]; arr[0].x = 5` y `arr[0].x += 1` se aceptan; con `let arr` dan `E307`). Un elemento de `Map` no es una dirección estable para un campo y se rechaza con `E307`. Se conserva la regla P2 para bases no-identificador: `let s = S { arr: [1, 2] }; s.arr[0] = 9;`, `get_arr()[0] = 8;` y `get_arr()[0].x = 9;` están permitidos porque mutan el contenedor compartido, no reasignan la variable. En codegen la base y el índice del elemento se evalúan una vez y se congelan en temporales antes del RHS. Pruebas: `tests/array_field_assign_test.quill`, `check_tests::p2_indexed_assignment_mutability_rules`. Decisión de especificación pendiente y alternativas: `docs/QUILL_STABLE_REPORT.md` §3 (no se cambió semántica en el hito Quill Stable).
- **Transferencia**: pasar a una función transfiere (el callee libera); retornar
  transfiere al llamador. Desde la Fase 8, si el análisis de escape demuestra que el
  callee no almacena ni devuelve el parámetro (y no aparece en `requires`/`ensures`),
  se pasa por préstamo: el caller conserva la propiedad y el call-site retiene los
  argumentos prestados que no sean raíces locales. Los contenedores prestados siguen
  siendo mutables compartidos.
- **Movimientos y literales (Fase 8)**: se omite el retain/release de literales
  inmortales y se mueve una variable local en su último uso directo en línea recta
  cuando no hay ramas, `ensures` ni más menciones. Las operaciones de identidad de
  strings (`repeat(1)`, `slice` completo, `concat` con vacío) retienen el original,
  de modo que `q_str_append` sigue copiando si hay algún alias (`rc > 1`).
- **Copias y movimientos**: los temporales se mueven; las copias de valores RC
  retienen; los escalares se copian.
- **Lifetimes**: no hay lifetimes explícitos; la vida útil coincide con la del
  dueño y los préstamos consumidos se extienden por retención.
- **Liberación determinista**: al salir de cada ámbito, en orden inverso; en
  `return/break/continue` se liberan exactamente los ámbitos que se abandonan.
- **Destrucción**: `q_drop_<T>` campo a campo; enums por tag; contenedores por hooks.
- **Seguridad**: sin doble liberación (RC), sin UAF en el subconjunto seguro
  (retención de préstamos consumidos); RC atómico y pools TLS, con lectura
  compartida de `Json` y transferencia entre hilos soportadas, pero sin
  `Send`/`Sync` checker ni soporte para mutar un grafo compartido (ver §8).
- **Errores**: `panic` aborta el proceso sin unwinding: no se ejecutan destructores;
  el SO reclama la memoria. No hay corrupción porque el aborto es el fin del proceso.

### 6.1 Orden de evaluación (post-M6 P0–P2)

El backend HIR por defecto evalúa **estrictamente de izquierda a derecha** en el orden de
aparición en el código fuente: argumentos de funciones, builtins, stdlib y métodos (eager,
incluidos los valores por defecto de `get_or`/`unwrap_or`/`ok_or`), operandos de binarios
no cortocircuitados, `value` y luego `count` en `[value; count]`, `from` y luego `to` en
`a..b`, base y luego índice en una lectura indexada, y componentes del lugar (base, luego
índice/clave) antes del RHS en una asignación. `&&`/`||` conservan el cortocircuito. Si un
`?` posterior falla, todos los subexpresiones anteriores ya se ejecutaron y sus temporales
pendientes se liberan antes de la salida anticipada.

### 6.2 Lugares de asignación (`H-1`/`H-2`)

El lugar se captura antes del RHS: la base (contenedor con dueño retenido en un temporal
registrado; valor no-propio copiado a un local `_mv_N`) y después la clave/índice (con
dueño retenido; escalar copiado). La escritura se hace a través de la instantánea, es
decir, al contenedor/clave **antiguo** aunque el RHS reasigne la base o la clave; la
asignación compuesta lee el valor viejo antes del RHS. La asignación simple a campo
(`p.f = rhs`) vuelve a resolver la raíz local en el momento de escribir (la dirección de
pila es estable): si el RHS reasigna `p`, se escribe el campo del struct actual. Esta
asimetría con los lugares indexados es intencional y documentada.

### 6.3 Contrato `ensures` y ceros válidos (`H-3`)

Los locales de raíz `let`/`var` referenciados por `ensures` se izan al inicio de la función
y se inicializan con un **cero válido** de su tipo: escalares `0`/`false`/unit; `str`
`q_empty_str`; `[T]` un `QArr*` vacío con hooks; `Map` un `QMap*` vacío con hooks; `Json`
`q_json_nullv()`; structs y ADTs recursivamente (tag 0 + variante 0: `Option` = `None`,
`Result` = `Ok(zero)`, enum de usuario = primera variante declarada). Al sobrescribir un
local izado (`let`), se libera primero el cero anterior (sin fugas). Las salidas sin `tail`
usan el mismo cero válido. El resto de slots internos (scratch, `rv` de SingleEpilogue,
slot de `?`) conserva el cero inerte `(T){0}` porque se leen solo tras comprobar el tag.

Regla del verificador (`verify.rs`): todo local referenciado por `ensures` debe ser un
parámetro, el binding `result`, un `let`/`var` de raíz, o un binder interno de la propia
cláusula (patrón de `match` / `let` anidado dentro de `ensures`); en otro caso
`verify_hir_post_m4` lo rechaza (`E999`: `ensures reads local ...`). Un `ensures` puede
mutar estado; sigue siendo seguro. En una salida anticipada, una cláusula que indexa un
contenedor vacío válido (p. ej. `xs.first()`) produce un pánico limpio de postcondición
(memoria segura), no UB.

## 7. Garantías: estáticas, dinámicas y del programador

| Garantía | Tipo |
|---|---|
| Aritmética de tamaños sin overflow | estática (checked) |
| Tipos, campos, variantes, aridad | estática |
| Claves de Map hasheables | estática |
| Índices, división por cero, claves ausentes, match no exhaustivo | dinámica (panic) |
| No doble liberación | dinámica (RC) |
| No UAF de préstamos consumidos | dinámica (retención) + contrato |
| Ciclos en release | programador (weak/colector en roadmap) |
| Mutación concurrente | no soportada (contrato, sin checker `Send`/`Sync`) |

## 8. Concurrencia

El RC es atómico (`q_rc_*`; en builds de un solo hilo hay un fast path no atómico)
y los pools de `QStr/QArr/QMap/QJson/QSB` son TLS con destructor. `thread.spawn`
transfiere ownership mediante handles consumibles y `join`; la lectura concurrente
de un grafo `Json` compartido es segura. Mutar concurrentemente un objeto
compartido no está soportado, no hay canales ni checker `Send`/`Sync`, y
`thread.spawn` no captura variables (`E267`) ni acepta closures anidadas
(`E269`). Evidencia y riesgos: `docs/CONCURRENCY_AUDIT_REPORT.md` y
`docs/ECOSYSTEM_MATURITY_REPORT.md`.

### 8.1 Tabla de seguridad concurrente

| Operación sobre un objeto compartido | Segura entre hilos | Notas |
|---|---|---|
| `q_*_retain` / `q_*_release` | Sí | Refcount atómico (`q_rc_inc/dec`); el último release libera una sola vez. |
| Leer `QStr` (`data`, `len`, comparar, hashear) | Sí | Siempre que nadie mutare la cadena (son inmutables una vez construidas). |
| Leer `QArr` (`len`, `q_arr_at_raw`, `q_arr_at_str`, `q_arr_at_arr`) | Sí | Solo si la longitud y los elementos no cambian durante la lectura. |
| Leer `QMap` (`q_map_get_*`, `q_map_has_*`, `q_map_len`) | Sí | Solo si nadie inserta, borra ni hace `clear` durante la lectura. |
| Leer `QJson` (`q_json_get/at/as_*`, `stringify`, recorrer) | Sí | Los accesores retornan referencias retenidas; usar `release` tras cada una. |
| `q_json_*_set/push`, `q_arr_push/set/pop/clear`, `q_map_set/del/clear` | No | Data race si otro hilo lee o escribe el mismo grafo; requiere sincronización externa. |
| Mutar un objeto mientras otro hilo lo retiene o libera | No | El contador es seguro, pero la estructura mutada no. |
| Liberar un objeto mientras otro hilo aún lo usa sin su propia retención | No | Cada hilo debe tener su propia referencia (o una garantía externa de vida). |
| `QPool`/TLS y RNG por hilo | Sí | Estado TLS independiente por hilo; el RNG toma semilla del padre al hacer spawn. |

Las pruebas `tests/concurrency/thread_pools.c` cubren: lectura concurrente de
`QStr`, `QArr` y `QMap` (int y claves `str`) con `retain`/`release` en 4 workers,
grafo `Json` compartido con accesores retenidos, transferencia de ownership,
limpieza TLS al salir el hilo y `join` concurrente. El harness se ejecuta con
ASan/UBSan/LSan y TSan (`scripts/check_concurrency.sh`).

## 9. Verificación

- `quill test tests/` y las pruebas de auditoría (`tests/scalar_u32_audit_test.quill`).
- `scripts/check_memory.sh`: ASan+UBSan+LSan limpio (20/20 con GCC y 20/20 con Clang en la auditoría de 2026-12-30).
- `scripts/check_concurrency.sh`: TSan sin carreras en los casos soportados.
- `scripts/fuzz.sh`: fuzz determinista del frontend (20k) y del runtime (100k operaciones) limpio.
- `scripts/mutation_check.sh`: la suite falla con defectos inyectados (17/17 detectados) → la suite verde es evidencia real.
- `bench/run.sh`: sin regresión en el bench escalar; bench de RC añadido
  (Quill 44 ms, C strdup/free 13 ms, Rust Rc 6 ms): el modelo es correcto pero hay
  margen de elisión de retains. (Medido antes de la remediación; el snapshot de `s +=` añade una copia — ver informe post-M6 P0–P2.)

## 10. Límites conocidos y riesgos

- Ciclos que pasan por `Map` o tipos de usuario: no se recolectan ni detectan
  (fuga documentada; auto-inserción directa en `Array`/`Json` y ciclos `Json`
  sí se rechazan).
- Mutación y préstamo en la misma expresión: contrato, no checker.
- `upper/lower`: Unicode completo (tablas Unicode 16 con fast path ASCII);
  los grapheme clusters no están soportados.
- Mutación concurrente de objetos compartidos, ausencia de `Send`/`Sync` checker
  y de canales: ver §8.
- El bench de RC muestra overhead frente a `Rc`; optimizarlo requiere IR propio.

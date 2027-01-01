# Quill diagnostics reference

Diagnostic codes are stable identifiers. This file documents every code the
compiler currently emits and
how to recover; `quill check --json` and `quill verify --json` print NDJSON
objects on stdout with `code`, `severity`, `file`, `line`, `col`, `message`
and optional `hint`. Exit codes: `0` clean, `1` diagnostics/check/operation
failure, `2` usage error.

Recovery loop: read the first error, apply its `hint` when present, look up
the code here, make the smallest fix, re-run `quill check --json`, then
`quill verify --json` and `quill test`. Do not disable or suppress a check to
make code compile.

Lexer and parser errors (`E000`-`E012`) carry a `hint` with the recovery for
that code; `let mut` is reported as `E001` with a hint to use `var`.

## Lexing and parsing

| Code | Meaning | Recovery |
|---|---|---|
| `E000` | lexer error or unreadable source file | Fix the invalid token/character or file path and encoding |
| `E001` | expected a token (`:`, `)`, `}`) or `:` after a parameter | Complete the syntax at the reported position |
| `E002` | expected an identifier | Provide a valid name |
| `E003` | expected module name after `import` | Write `import name;` or `import "path";` |
| `E004` | expected an item (`fn`, `struct`, `enum`, `import`, ...) | Move statements into `fn main` or add the missing item keyword |
| `E005` | expected array length in `[T; N]` | Use `[T]` (fixed-size arrays are not supported) |
| `E006` | expected a type | Use a type name such as `int`, `str`, `[T]`, `Option[T]` |
| `E007` | unclosed block at end of file | Balance `{` and `}` |
| `E008` | expected an expression | Fill in the missing expression |
| `E009` | expected a number after `-` in a pattern | Use a numeric literal or bind the value |
| `E010` | expected a pattern | Use a literal, identifier, `_`, variant or `()` |
| `E011` | integer literal out of range for `i64` | Use a smaller literal; `int` is signed 64-bit |
| `E012` | maximum nesting depth exceeded | Simplify deeply nested expressions/blocks |

## Modules, imports and entry point

| Code | Meaning | Recovery |
|---|---|---|
| `E020` | module not found, or import resolves outside the project root | Fix the import path; keep imports inside the project root |
| `E021` | module defined twice, or import alias already defined | Rename the file stem or use a unique `as` alias |
| `E022` | function is defined twice in the same module | Rename or remove one of the functions |
| `E023` | type is defined twice in the same module | Rename or remove one of the types |
| `E024` | name is both a function and a type in the same module | Rename one of them |
| `E025` | struct or enum variant defines a field twice | Rename or remove the duplicate field |
| `E026` | enum defines a variant twice | Rename or remove the duplicate variant |
| `E027` | function defines a parameter twice | Rename one of the parameters |
| `E028` | exported `extern fn` defined in multiple modules | Export unique C symbols; rename one |
| `E029` | module, import alias, type, function, parameter or variable shadows a reserved prelude name (`Option`, `Result`, `Some`, `None`, `Ok`, `Err`) | Rename it |
| `E030` | enum has no variants | Add at least one variant |
| `E031` | invalid `main` (missing body, bad params, bad return type, `extern fn main`) | Use `fn main()` or `fn main() -> Result[(), str]`/`Result[int, str]` |
| `E032` | exported symbol is not a valid/non-reserved C identifier | Rename the exported function |

## Names and types

| Code | Meaning | Recovery |
|---|---|---|
| `E100` | unknown identifier | Declare it, import its module, or fix the spelling |
| `E101` | unknown type | Check the type name and that its module is imported |
| `E102` | recursive type has infinite size | Break the cycle with `[T]` or `Map` |
| `E103` | type cannot be used as a `Map` key | Use `int`, `str`, `bool`, `()`, or a hashable struct/enum (not `float`) |
| `E104` | type name is ambiguous across imported modules | Qualify it or alias the imports |
| `E105` | arrays of `()` or fields of type `()` | Use a different element/field type |
| `E106` | type form is not implemented | Use documented types (`int`, `float`, `str`, `[T]`, `Map`, `Json`) |
| `E107` | wrong number of type arguments | Write `Map[K,V]`, `Option[T]`, `Result[T,E]`; `Json` takes none |
| `E108` | frozen legacy backend: `()` value or pattern is not supported | Use the default typed-HIR backend, or give the value/pattern a concrete type |
| `E109` | frozen legacy backend: `?` is not supported | Use the default typed-HIR backend, or handle `Option`/`Result` with `match` |

## Calls, operators and casts

| Code | Meaning | Recovery |
|---|---|---|
| `E110` | unknown function | Check the name and module import |
| `E111` | enum has no such variant | Fix the variant name |
| `E112` | type/variant misused (used as a value, called, or wrong constructor form) | Use a value or the correct constructor, e.g. `Option.Some(v)` or `Result.Ok(v)` |
| `E113` | wrong number of arguments | Pass the declared argument count |
| `E120` | condition is not `bool` | Compare explicitly (`x != 0`) or call a bool-returning function |
| `E121` | type mismatch in return/cast context | Return the declared type; cast numeric values with `as` |
| `E122` | cannot negate this type | Use a numeric value |
| `E123` | cannot apply `!` to this type | Use a `bool` |
| `E124` | cannot cast between these types | Only numeric `int` <-> `float` casts are supported |
| `E125` | type/struct has no such field | Check the field name and definition |
| `E126` | unknown struct or enum in a literal/constructor | Declare or import the type, or fix its spelling |
| `E127` | struct/variant literal has an unknown field or repeats a field | Use each declared field once with its exact name |
| `E128` | struct/variant literal is missing a required field | Provide every declared field |
| `E129` | cannot infer element type of empty array | Annotate: `let xs: [int] = [];` |
| `E130` | frozen legacy backend: block expression in an unsupported position | Use the default typed-HIR backend, or bind the block in a `let`/`var` initializer |
| `E131` | frozen legacy backend: `if` expression in an unsupported position | Use the default typed-HIR backend, or bind it in `let`/`var`/`return` |
| `E132` | frozen legacy backend: `match` expression in an unsupported position | Use the default typed-HIR backend, or use `match` as a `let`/`var` initializer or statement |
| `E133` | assignment used as an expression | Make the assignment its own statement |
| `E134` | `return` used as an expression, or inside a contract | Return from a statement; move checks out of `requires`/`ensures` |
| `E135` | type mismatch | Fix the value or annotation; use explicit `as` casts |
| `E136` | logical `&&`/`||` operand is not `bool` | Make both operands boolean expressions |
| `E137` | operator cannot be applied to these types | Use matching numeric types, or two `str` for `+` |
| `E138` | cannot compare these types | Make both sides the same type |
| `E139` | cannot order these types | Ordering supports `int`, `float` and `str` |
| `E140` | array/string index is not `int` | Use an `int` index |
| `E141` | codegen fallback: unsupported `Map` key type | Use `int`, `str`, or a hashable struct/enum; the typed-HIR check reports `E103` first |
| `E142` | cannot index a value of this type | Index only arrays, strings and maps with a valid index type |
| `E143` | integer overflow in a constant expression | Use a representable value or runtime arithmetic helpers |
| `E144` | division by zero in a constant expression | Guard the divisor or fix the constant |
| `E145` | not every path returns a value | Add a return or tail expression on every path |

## Builtins and methods

| Code | Meaning | Recovery |
|---|---|---|
| `E153` | `abs`/`min`/`max` applied to unsupported types | Pass numeric arguments |
| `E154` | `panic` argument is not `str` | Pass a string message |
| `E155` | `assert` expects one bool argument | Call `assert(condition)` with one bool expression |
| `E160` | `str` has no such method | Use the methods listed in the hint |
| `E162` | `sort` unsupported for this element type | Sort a comparable element type |
| `E163` | `contains`/`index_of` unsupported for this element type | Use an equatable element type or a loop |
| `E164` | array has no such method | Use the methods listed in the hint |
| `E165` | `Map` has no such method | Use `len`, `is_empty`, `has`, `get`, `get_or`, `set`, `remove`, `keys`, `values`, `clear`, `reserve` |
| `E166` | `int` has no such method | Use the methods listed in the hint |
| `E167` | `float` has no such method | Use the methods listed in the hint |
| `E168` | `bool` has no such method | Convert to a supported type first |
| `E169` | this type has no methods | Call functions instead of methods |
| `E170` | `Json` has no such method | Use the methods listed in the hint |
| `E171` | `Option` has no such method | Use `is_some`, `is_none`, `unwrap`, `expect`, `unwrap_or`, `ok_or` |
| `E172` | `Result` has no such method | Use `is_ok`, `is_err`, `unwrap`, `expect`, `unwrap_err`, `unwrap_or`, `ok`, `err` |

## Builtin value operations

| Code | Meaning | Recovery |
|---|---|---|
| `E150` | cannot print a value of this type | Convert it to `str`, or print `int`/`float`/`bool`/`str` |
| `E151` | cannot convert this type to `str`, `int` or `float` | Pass a source type accepted by the conversion (`int`/`float`/`bool`/`str`, as applicable) |
| `E152` | `len` is not defined for this type | Call `len` on `str`, an array or a `Map` |
| `E161` | `join` is only available on `[str]` | Convert elements to `str` or use `[str]` |

## Option, Result, `?` and `match`

| Code | Meaning | Recovery |
|---|---|---|
| `E180` | cannot infer type parameter for `None` | Add a type annotation, e.g. `let x: Option[int] = None;` |
| `E181` | cannot infer missing type parameter for `Ok`/`Err` | Annotate the `Result` type |
| `E182` | `?` in a function with an incompatible return type | Change the return type to `Option`/`Result` or use `match` |
| `E183` | propagating `Option` from a `Result` function (or vice versa) | Convert the value (`.ok_or(...)`, `.ok()`) or match |
| `E184` | incompatible propagated error types | Convert the error or unify error types |
| `E185` | `?` used inside a contract | Move it into the function body |
| `E186` | `?` applied to a non-`Option`/`Result` value | Use `match` or unwrap explicitly |
| `E187` | non-exhaustive `match` (missing pattern is shown) | Add the missing arm or `_` |
| `E188` | `extern fn` parameter/return contains `Option`/`Result` | Use a C-safe type across the `extern` boundary |

## Macros, generics, closures and traits

| Code | Meaning | Recovery |
|---|---|---|
| `E260` | macro expansion exceeded node budget or depth | Simplify the macro; check for recursive expansion |
| `E261` | unknown macro | Declare `macro name(...) { ... }` before use |
| `E262` | wrong number of macro arguments | Match the macro parameter count |
| `E266` | closure parameter needs a type annotation | Write `|x: int| ...` or provide an expected `fn` type |
| `E267` | `thread.spawn` needs a zero-parameter, unit-returning closure literal | Use `thread.spawn(|| { ... })` |
| `E268` | no closure implementation for this `fn(...) -> ...` type | Construct a closure with that exact signature or adjust the type |
| `E269` | nested closure | Lift the inner closure to a top-level function |
| `E270` | type does not implement a trait required by a generic bound | Implement the trait for the type |
| `E271` | type has no such method (trait) | Implement the trait or fix the method name |
| `E272` | `impl` for unknown trait or method not declared by the trait | Fix the trait name or declare the method in the trait |
| `E273` | generic type needs type arguments (or takes none) | Write `Box[int]`; omit arguments for non-generic types |
| `E274` | cannot infer type arguments for generic function/struct | Add a type annotation |
| `E275` | monomorphization did not terminate | Bound generic recursion |

## Statements, assignment and patterns

| Code | Meaning | Recovery |
|---|---|---|
| `E300` | cannot infer the type of a variable | Annotate: `let x: int = ...` |
| `E301` | `break` outside a loop | Add a loop or remove `break` |
| `E302` | `continue` outside a loop | Add a loop or remove `continue` |
| `E303` | range bounds are not `int` | Use `int` expressions in `a..b` / `a..=b` |
| `E304` | cannot iterate over this type | Iterate a range/array; use `.keys()`, `.chars()` or `.lines()` |
| `E305` | malformed `for` loop | Use `for x in iterable { ... }` |
| `E306` | `if`/`match` used as a value without the required branch | Add `else` / the missing arm or use it as a statement |
| `E307` | assignment through a `let` binding | Declare the binding `var` |
| `E308` | field/index assignment on a non-struct or non-place | Assign to a variable, field, or array/map element |
| `E309` | invalid assignment target | Assign to a variable, field, or array/map element |
| `E310` | operator cannot be applied to these operands | Match operand types |
| `E311` | pattern type does not match the matched value | Use a pattern of the value's type |
| `E312` | variant/`Option`/`Result` pattern on the wrong type | Match the variant to the enum you are matching |
| `E313` | enum has no such variant in a pattern | Fix the variant name |
| `E314` | variant pattern field count/kind mismatch | Match the variant's declared fields (or use a unit pattern) |
| `E315` | variant has no such field, or duplicate field in a pattern | Use declared field names once each |
| `E316` | nested pattern inside a variant field | Bind the field to a name and `match` again |
| `E317` | identifier bound more than once in one pattern | Rename one binding |
| `E319` | cannot bind a value of type `()` | Call the expression as a statement: `f();` |
| `E320` | cannot infer type of `Map.new()` | Annotate: `let m: Map[str, int] = Map.new();` |

## Internal errors

| Code | Meaning | Recovery |
|---|---|---|
| `E900` | unlowered construct reached HIR/codegen (compiler bug) | Reduce to a minimal repro; simplify the construct if possible |
| `E999` | internal monomorphization/verification error (compiler bug) | Reduce to a minimal repro; report the code and input |

## Lints (`quill verify`)

| Code | Meaning | Recovery |
|---|---|---|
| `W001` | unused local/loop variable | Use it, remove it, or prefix with `_` when intentional |
| `W002` | unreachable statement | Remove dead code after `return`, `break`, `continue` or a diverging call |
| `W003` | unused parameter | Use it, remove it, or prefix with `_` when intentional |

Warnings do not fail `quill verify` unless `--deny-warnings` is passed. In
`quill verify --json`, W001 and W003 carry an optional `hint`.

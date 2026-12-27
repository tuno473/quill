pub const BUILTIN_MODULE_NAMES: &[&str] = &["math", "json", "fs", "os", "time", "cli"];

pub mod expr;
pub mod hir_gen;
pub mod stmt;

use crate::ast::*;
use crate::lexer::Span;
use std::collections::HashMap;

/// Fully qualified type id: "::Name" for the root module, "mod::Name" otherwise.
pub fn qualify(module: &str, name: &str) -> String {
    if module.is_empty() { format!("::{}", name) } else { format!("{}::{}", module, name) }
}

/// Encode arbitrary bytes into an injective, inert C-identifier fragment.
///
/// ASCII alphanumerics are kept verbatim. Every other byte (including `_`,
/// used as the escape marker) becomes `_xx` with two lowercase hex digits.
/// The result contains only `[A-Za-z0-9_]`, never starts a new token or line,
/// and is uniquely decodable, so module filenames or names containing `-`,
/// spaces, newlines, `#`, quotes, backslashes, or non-ASCII bytes cannot
/// alter the generated C token stream.
pub fn encode_c_ident_fragment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() {
            out.push(b as char);
        } else {
            out.push_str(&format!("_{:02x}", b));
        }
    }
    out
}

/// Injective C identifier for a qualified type id: "::P" -> "0_P", "foo::P" -> "3_foo_P".
pub fn c_type_name(q: &str) -> String {
    match q.split_once("::") {
        Some((m, name)) => format!(
            "{}_{}_{}",
            m.len(),
            encode_c_ident_fragment(m),
            encode_c_ident_fragment(name)
        ),
        None => format!("0_{}", encode_c_ident_fragment(q)),
    }
}

/// C11/C17/C23 keywords plus common GNU extensions that cannot name a
/// user-exported C symbol.
const C_KEYWORDS: &[&str] = &[
    "auto", "break", "case", "char", "const", "continue", "default", "do",
    "double", "else", "enum", "extern", "float", "for", "goto", "if", "inline",
    "int", "long", "register", "restrict", "return", "short", "signed", "sizeof",
    "static", "struct", "switch", "typedef", "union", "unsigned", "void",
    "volatile", "while", "_Alignas", "_Alignof", "_Atomic", "_Bool", "_Complex",
    "_Generic", "_Imaginary", "_Noreturn", "_Static_assert", "_Thread_local",
    "alignas", "alignof", "bool", "constexpr", "false", "nullptr",
    "static_assert", "thread_local", "true", "typeof", "typeof_unqual", "asm",
    "__asm", "__asm__", "__attribute", "__attribute__", "__declspec",
    "__inline", "__inline__", "__restrict", "__restrict__", "__volatile__",
    "__typeof__",
];

/// Identifiers defined or reserved by the fixed runtime/Prologue or the C
/// headers included by generated C. Exporting one of these raw would collide
/// with an existing declaration, macro, or typedef.
const RESERVED_EXPORTED_SYMBOLS: &[&str] = &[
    // Runtime / generated C types and macros
    "QUnit", "QStr", "QArr", "QMap", "QJson", "QArgs", "QStrHdr",
    "QDropFn", "QRetainFn", "QHashFn", "QEqFn", "Q_UNIT", "Q_RC_IMMORTAL",
    "Q_OVERFLOW_BUILTINS", "QUILL_EXPORT", "QUILL_NORETURN", "QUILL_COLD",
    "QUILL_NOIPA", "QUILL_UNLIKELY",
    // Standard C library / headers included by generated C
    "abort", "abs", "acos", "asin", "atan", "atan2", "atexit", "atof", "atoi",
    "atol", "atoll", "bsearch", "calloc", "ceil", "clearerr", "clock", "cos",
    "cosh", "difftime", "div", "errno", "exit", "exp", "fabs", "fclose",
    "feof", "ferror", "fflush", "fgetc", "fgetpos", "fgets", "floor", "fmod",
    "fopen", "fprintf", "fputc", "fputs", "fread", "free", "freopen", "frexp",
    "fscanf", "fseek", "fsetpos", "ftell", "fwrite", "getc", "getchar",
    "getenv", "gets", "gmtime", "int8_t", "int16_t", "int32_t", "int64_t",
    "intptr_t", "isalnum", "isalpha", "iscntrl", "isdigit", "isgraph",
    "islower", "isnan", "isinf", "isprint", "ispunct", "isspace", "isupper",
    "isxdigit", "labs", "ldexp", "ldiv", "llabs", "lldiv", "localtime",
    "log", "log10", "longjmp", "malloc", "mblen", "mbstowcs", "mbtowc",
    "memchr", "memcmp", "memcpy", "memmove", "memset", "mktime", "modf",
    "perror", "pow", "printf", "putc", "putchar", "puts", "qsort", "raise",
    "rand", "realloc", "remove", "rename", "rewind", "scanf", "setbuf",
    "setjmp", "setlocale", "setvbuf", "signal", "sin", "sinh", "snprintf",
    "sprintf", "sqrt", "srand", "sscanf", "stderr", "stdin", "stdout",
    "strcat", "strchr", "strcmp", "strcoll", "strcpy", "strcspn", "strerror",
    "strftime", "strlen", "strncat", "strncmp", "strncpy", "strpbrk",
    "strrchr", "strspn", "strstr", "strtod", "strtof", "strtok", "strtol",
    "strtold", "strtoll", "strtoul", "strtoull", "strxfrm", "system", "tan",
    "tanh", "time", "tmpfile", "tmpnam", "tolower", "toupper", "ungetc",
    "uint8_t", "uint16_t", "uint32_t", "uint64_t", "uintptr_t", "vfprintf",
    "vprintf", "vsnprintf", "vsprintf", "wcstombs", "wctomb", "size_t",
    "ptrdiff_t", "wchar_t", "max_align_t", "nullptr_t", "bool", "NULL", "EOF",
    // C11/C99 header types and functions not in the C89 subset above
    "FILE", "fpos_t", "div_t", "ldiv_t", "lldiv_t", "intmax_t", "uintmax_t",
    "imaxdiv_t", "va_list", "int_least8_t", "int_least16_t", "int_least32_t",
    "int_least64_t", "uint_least8_t", "uint_least16_t", "uint_least32_t",
    "uint_least64_t", "int_fast8_t", "int_fast16_t", "int_fast32_t",
    "int_fast64_t", "uint_fast8_t", "uint_fast16_t", "uint_fast32_t",
    "uint_fast64_t", "vfscanf", "vscanf", "vsscanf", "_Exit", "strtoll",
    "strtoull", "strtof", "strtold", "acosh", "asinh", "atanh", "cbrt",
    "copysign", "erf", "erfc", "exp2", "expm1", "fdim", "fma", "fmax", "fmin",
    "hypot", "ilogb", "lgamma", "llrint", "llround", "log1p", "log2", "logb",
    "lrint", "lround", "nan", "nearbyint", "nextafter", "nexttoward",
    "remainder", "remquo", "rint", "round", "scalbln", "scalbn", "tgamma",
    "trunc", "float_t", "double_t", "aligned_alloc", "at_quick_exit",
    "quick_exit",
    // Macros from the standard headers included by generated C/runtime.
    "be16toh", "be32toh", "be64toh", "BIG_ENDIAN", "BUFSIZ", "BYTE_ORDER",
    "EXIT_FAILURE", "EXIT_SUCCESS", "FD_CLR", "FD_ISSET", "FD_SET",
    "FD_SETSIZE", "FD_ZERO", "FILENAME_MAX", "FOPEN_MAX", "fpclassify",
    "FP_ILOGB0", "FP_ILOGBNAN", "FP_INFINITE", "FP_INT_DOWNWARD",
    "FP_INT_TONEAREST", "FP_INT_TONEARESTFROMZERO", "FP_INT_TOWARDZERO",
    "FP_INT_UPWARD", "FP_LLOGB0", "FP_LLOGBNAN", "FP_NAN", "FP_NORMAL",
    "FP_SUBNORMAL", "FP_ZERO", "htobe16", "htobe32", "htobe64", "htole16",
    "htole32", "htole64", "HUGE_VAL", "HUGE_VALF", "HUGE_VALL", "INFINITY",
    "INT16_C", "INT16_MAX", "INT16_MIN", "INT16_WIDTH", "INT32_C", "INT32_MAX",
    "INT32_MIN", "INT32_WIDTH", "INT64_C", "INT64_MAX", "INT64_MIN",
    "INT64_WIDTH", "INT8_C", "INT8_MAX", "INT8_MIN", "INT8_WIDTH",
    "INT_FAST16_MAX", "INT_FAST16_MIN", "INT_FAST16_WIDTH", "INT_FAST32_MAX",
    "INT_FAST32_MIN", "INT_FAST32_WIDTH", "INT_FAST64_MAX", "INT_FAST64_MIN",
    "INT_FAST64_WIDTH", "INT_FAST8_MAX", "INT_FAST8_MIN", "INT_FAST8_WIDTH",
    "INT_LEAST16_MAX", "INT_LEAST16_MIN", "INT_LEAST16_WIDTH",
    "INT_LEAST32_MAX", "INT_LEAST32_MIN", "INT_LEAST32_WIDTH",
    "INT_LEAST64_MAX", "INT_LEAST64_MIN", "INT_LEAST64_WIDTH",
    "INT_LEAST8_MAX", "INT_LEAST8_MIN", "INT_LEAST8_WIDTH", "INTMAX_C",
    "INTMAX_MAX", "INTMAX_MIN", "INTMAX_WIDTH", "INTPTR_MAX", "INTPTR_MIN",
    "INTPTR_WIDTH", "iscanonical", "iseqsig", "isfinite", "isgreater",
    "isgreaterequal", "isless", "islessequal", "islessgreater", "isnormal",
    "issignaling", "issubnormal", "isunordered", "iszero", "L_ctermid",
    "le16toh", "le32toh", "le64toh", "LITTLE_ENDIAN", "L_tmpnam", "M_1_PI",
    "M_2_PI", "M_2_SQRTPI", "MATH_ERREXCEPT", "math_errhandling", "MATH_ERRNO",
    "MB_CUR_MAX", "M_E", "M_LN10", "M_LN2", "M_LOG10E", "M_LOG2E", "M_PI",
    "M_PI_2", "M_PI_4", "M_SQRT1_2", "M_SQRT2", "NAN", "NFDBITS", "offsetof",
    "ONCE_FLAG_INIT", "PDP_ENDIAN", "P_tmpdir", "PTRDIFF_MAX", "PTRDIFF_MIN",
    "PTRDIFF_WIDTH", "QUILL_RT_H", "RAND_MAX", "SEEK_CUR", "SEEK_END",
    "SEEK_SET", "SIG_ATOMIC_MAX", "SIG_ATOMIC_MIN", "SIG_ATOMIC_WIDTH",
    "signbit", "SIZE_MAX", "SIZE_WIDTH", "TMP_MAX", "UINT16_C", "UINT16_MAX",
    "UINT16_WIDTH", "UINT32_C", "UINT32_MAX", "UINT32_WIDTH", "UINT64_C",
    "UINT64_MAX", "UINT64_WIDTH", "UINT8_C", "UINT8_MAX", "UINT8_WIDTH",
    "UINT_FAST16_MAX", "UINT_FAST16_WIDTH", "UINT_FAST32_MAX",
    "UINT_FAST32_WIDTH", "UINT_FAST64_MAX", "UINT_FAST64_WIDTH",
    "UINT_FAST8_MAX", "UINT_FAST8_WIDTH", "UINT_LEAST16_MAX",
    "UINT_LEAST16_WIDTH", "UINT_LEAST32_MAX", "UINT_LEAST32_WIDTH",
    "UINT_LEAST64_MAX", "UINT_LEAST64_WIDTH", "UINT_LEAST8_MAX",
    "UINT_LEAST8_WIDTH", "UINTMAX_C", "UINTMAX_MAX", "UINTMAX_WIDTH",
    "UINTPTR_MAX", "UINTPTR_WIDTH", "WCHAR_MAX", "WCHAR_MIN", "WCHAR_WIDTH",
    "WCONTINUED", "WEXITED", "WEXITSTATUS", "WIFCONTINUED", "WIFEXITED",
    "WIFSIGNALED", "WIFSTOPPED", "WINT_MAX", "WINT_MIN", "WINT_WIDTH",
    "WNOHANG", "WNOWAIT", "WSTOPPED", "WSTOPSIG", "WTERMSIG", "WUNTRACED",
    // Runtime enum constants.
    "QJ_NULL", "QJ_BOOL", "QJ_INT", "QJ_FLOAT", "QJ_STR", "QJ_ARR", "QJ_OBJ",
    "QK_PLAIN", "QK_STR", "QK_ARR", "QK_MAP", "QK_JSON",
];

/// Return a user-facing diagnostic if `name` cannot safely be emitted as an
/// exported C symbol. Exported `extern fn` names are used verbatim as C ABI
/// symbols, so they must be valid, unreserved C identifiers and must not fall
/// in the Quill runtime/prologue namespaces.
pub fn exported_symbol_error(name: &str) -> Option<String> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Some("exported extern fn name cannot be empty".to_string());
    };
    let is_ident = (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !is_ident {
        return Some(format!(
            "exported extern fn '{}' is not a valid C identifier",
            name
        ));
    }
    if C_KEYWORDS.contains(&name) {
        return Some(format!(
            "exported extern fn '{}' is a C keyword and cannot be used as a C symbol",
            name
        ));
    }
    if name.starts_with('_') {
        return Some(format!(
            "exported extern fn '{}' is reserved in C (identifiers starting with '_' are reserved)",
            name
        ));
    }
    if name.starts_with("q_")
        || name.starts_with("Q_")
        || name.starts_with("qf_")
        || name.starts_with("qcmp_")
        || name.starts_with("QUILL_")
        || name.starts_with("quill_")
        || name.starts_with("QJ_")
        || name.starts_with("QK_")
    {
        return Some(format!(
            "exported extern fn '{}' is in a namespace reserved by the Quill runtime/prologue",
            name
        ));
    }
    if RESERVED_EXPORTED_SYMBOLS.contains(&name) {
        return Some(format!(
            "exported extern fn '{}' collides with a C or Quill runtime symbol",
            name
        ));
    }
    None
}

/// Injective C identifier for a function in `module`.
pub fn c_fn_name(module: &str, name: &str) -> String {
    if module.is_empty() {
        format!("qf_0_{}", encode_c_ident_fragment(name))
    } else {
        format!(
            "qf_{}_{}_{}",
            module.len(),
            encode_c_ident_fragment(module),
            encode_c_ident_fragment(name)
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum QT {
    Int,
    Float,
    Bool,
    Str,
    Unit,
    Arr(Box<QT>),
    Map(Box<QT>, Box<QT>),
    Json,
    Named(String),
}

impl QT {
    pub fn ctype(&self) -> String {
        match self {
            QT::Int => "int64_t".into(),
            QT::Float => "double".into(),
            QT::Bool => "bool".into(),
            QT::Str => "QStr".into(),
            QT::Unit => "void".into(),
            QT::Arr(_) => "QArr*".into(),
            QT::Map(_, _) => "QMap*".into(),
            QT::Json => "QJson*".into(),
            QT::Named(n) => format!("Q_{}", c_type_name(n)),
        }
    }
    pub fn kind(&self) -> i32 {
        match self {
            QT::Str => 1,
            QT::Arr(_) => 2,
            QT::Map(_, _) => 3,
            QT::Json => 4,
            _ => 0,
        }
    }
    pub fn is_ref(&self) -> bool {
        matches!(self, QT::Str | QT::Arr(_) | QT::Map(_, _) | QT::Json)
    }
    /// Values that need retain/release management, including user types by value.
    pub fn is_owned(&self) -> bool {
        self.is_ref() || matches!(self, QT::Named(_))
    }
    pub fn retain_expr(&self, e: &str) -> String {
        self.retain_call(e).unwrap_or_else(|| e.to_string())
    }
    pub fn retain_call(&self, e: &str) -> Option<String> {
        match self {
            QT::Str => Some(format!("q_str_retain({})", e)),
            QT::Arr(_) => Some(format!("q_arr_retain({})", e)),
            QT::Map(_, _) => Some(format!("q_map_retain({})", e)),
            QT::Json => Some(format!("q_json_retain({})", e)),
            QT::Named(n) => Some(format!("q_ret_{}({})", c_type_name(n), e)),
            _ => None,
        }
    }
    /// A complete C statement releasing `code`, or None for plain values.
    pub fn release_call(&self, code: &str) -> Option<String> {
        match self {
            QT::Str => Some(format!("q_str_release({});", code)),
            QT::Arr(_) => Some(format!("q_arr_release({});", code)),
            QT::Map(_, _) => Some(format!("q_map_release({});", code)),
            QT::Json => Some(format!("q_json_release({});", code)),
            QT::Named(n) => Some(format!("q_drop_{}(&({}));", c_type_name(n), code)),
            _ => None,
        }
    }
    pub fn esz(&self) -> String {
        match self {
            QT::Named(n) => format!("sizeof(Q_{})", c_type_name(n)),
            _ => format!("sizeof({})", self.ctype()),
        }
    }
    pub fn display(&self) -> String {
        match self {
            QT::Int => "int".into(),
            QT::Float => "float".into(),
            QT::Bool => "bool".into(),
            QT::Str => "str".into(),
            QT::Unit => "()".into(),
            QT::Arr(t) => format!("[{}]", t.display()),
            QT::Map(k, v) => format!("Map[{}, {}]", k.display(), v.display()),
            QT::Json => "Json".into(),
            QT::Named(n) => n.trim_start_matches("::").replace("::", "."),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Var {
    pub src: String,
    pub cname: String,
    pub ty: QT,
    pub owned: bool,
    pub released: bool,
    pub mutable: bool,
}

#[derive(Clone, Debug)]
pub struct Scope {
    pub vars: Vec<Var>,
}

#[derive(Clone, Debug)]
pub struct Temp {
    pub cname: String,
    pub ty: QT,
    pub moved: bool,
    pub released: bool,
}

#[derive(Clone, Debug)]
pub struct VariantInfo {
    pub name: String,
    pub tag: i64,
    pub fields: Vec<(String, QT)>,
    pub named: bool,
}

#[derive(Clone, Debug)]
pub struct FnSig {
    pub params: Vec<QT>,
    pub ret: QT,
    pub export: bool,
    /// Per-parameter: true when the function only reads the parameter and it
    /// is safe to pass it by borrow (caller keeps ownership, callee does not
    /// release it). Conservative escape analysis; see `param_is_borrowed`.
    pub borrow: Vec<bool>,
}

#[derive(Clone, Debug)]
pub struct ExprVal {
    pub code: String,
    pub ty: QT,
    pub owned: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub code: &'static str,
    pub msg: String,
    pub span: Span,
    pub hint: Option<String>,
    pub file: String,
}

impl Diagnostic {
    pub fn to_json(&self, file: &str) -> String {
        let f = if self.file.is_empty() { file } else { self.file.as_str() };
        let esc = |s: &str| -> String {
            let mut o = String::new();
            for c in s.chars() {
                match c {
                    '"' => o.push_str("\\\""),
                    '\\' => o.push_str("\\\\"),
                    '\n' => o.push_str("\\n"),
                    '\r' => o.push_str("\\r"),
                    '\t' => o.push_str("\\t"),
                    c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
                    c => o.push(c),
                }
            }
            o
        };
        let mut s = format!(
            "{{\"code\":\"{}\",\"severity\":\"error\",\"file\":\"{}\",\"line\":{},\"col\":{},\"message\":\"{}\"",
            self.code, esc(f), self.span.line, self.span.col, esc(&self.msg)
        );
        if let Some(h) = &self.hint {
            s.push_str(&format!(",\"hint\":\"{}\"", esc(h)));
        }
        s.push('}');
        s
    }
    pub fn to_human(&self, file: &str) -> String {
        let f = if self.file.is_empty() { file } else { self.file.as_str() };
        let mut s = format!("error[{}]: {} ({}:{}:{})\n", self.code, self.msg, f, self.span.line, self.span.col);
        if let Some(h) = &self.hint {
            s.push_str(&format!("  hint: {}\n", h));
        }
        s
    }
}

pub struct Gen {
    pub structs: HashMap<String, Vec<(String, QT)>>,
    pub enums: HashMap<String, Vec<VariantInfo>>,
    pub enums_raw: HashMap<String, EnumDecl>,
    pub fns: HashMap<String, FnSig>,
    pub mangle: HashMap<String, String>, // "module::name" -> C name, root uses "::name"
    pub out: String,
    pub protos: String,
    pub typedefs: String,
    pub literals: Vec<String>,
    pub lit_map: HashMap<String, usize>,
    pub scopes: Vec<Scope>,
    pub temps: Vec<Temp>,
    pub errors: Vec<Diagnostic>,
    pub loop_mark: Vec<usize>,
    /// `temps.len()` at the entry of each enclosing loop body; `break`/`continue`
    /// release temporaries created at or above it (parallel to `loop_mark`).
    pub loop_temp_mark: Vec<usize>,
    pub next_id: usize,
    pub current_ret: QT,
    pub current_fn: String,
    pub current_module: String,
    pub indent: usize,
    pub current_ensures: Vec<Expr>,
    pub aliases: HashMap<String, HashMap<String, String>>,
    pub module_files: HashMap<String, String>,
    pub exported_names: HashMap<String, String>,
    pub ownership_fns: String,
    pub struct_spans: HashMap<String, Span>,
    pub pending_key_checks: Vec<(QT, Span)>,
    /// Active `if m.has(k) { ... }` fusions: (map cname, key AST expr, value cname, value type).
    pub index_cache: Vec<(String, Expr, String, QT)>,
    /// Variables whose ownership may be moved into the statement currently being
    /// generated (conservative last-use analysis; see `gen_stmt_list`).
    pub move_candidates: Vec<String>,
}

impl Gen {
    pub fn new() -> Self {
        Gen {
            structs: HashMap::new(),
            enums: HashMap::new(),
            enums_raw: HashMap::new(),
            fns: HashMap::new(),
            mangle: HashMap::new(),
            out: String::new(),
            protos: String::new(),
            typedefs: String::new(),
            literals: Vec::new(),
            lit_map: HashMap::new(),
            scopes: Vec::new(),
            temps: Vec::new(),
            errors: Vec::new(),
            loop_mark: Vec::new(),
            loop_temp_mark: Vec::new(),
            next_id: 0,
            current_ret: QT::Unit,
            current_fn: String::new(),
            current_module: String::new(),
            indent: 1,
            current_ensures: Vec::new(),
            aliases: HashMap::new(),
            module_files: HashMap::new(),
            exported_names: HashMap::new(),
            ownership_fns: String::new(),
            struct_spans: HashMap::new(),
            pending_key_checks: Vec::new(),
            index_cache: Vec::new(),
            move_candidates: Vec::new(),
        }
    }

    pub fn fresh(&mut self, base: &str) -> String {
        self.next_id += 1;
        format!("{}_{}", base, self.next_id)
    }

    /// Attach user-type element hooks so the container releases/retains its elements.
    pub fn set_arr_hooks(&mut self, arr: &str, et: &QT) {
        if let QT::Named(n) = et {
            let n = c_type_name(n);
            self.line(&format!("q_arr_set_hooks({}, q_drop_elem_{}, q_ret_elem_{});", arr, n, n));
        }
    }

    pub fn set_map_hooks(&mut self, map: &str, vt: &QT) {
        if let QT::Named(n) = vt {
            let n = c_type_name(n);
            self.line(&format!("q_map_set_hooks({}, q_drop_elem_{}, q_ret_elem_{});", map, n, n));
        }
    }

    /// True if any `ensures` clause of the current function mentions `name`.
    /// Ensures run after the return value is transferred, so locals mentioned
    /// there must keep their own reference until after the checks.
    pub fn mentioned_in_ensures(&self, name: &str) -> bool {
        self.current_ensures.iter().any(|en| mentions_count_expr(en, name) > 0)
    }

    /// True for the C name of an interned immutable string literal (`q_lit_N`).
    /// Literals are never freed, so retaining/releasing them as temporary guards
    /// is unnecessary.
    pub fn is_lit_code(code: &str) -> bool {
        match code.strip_prefix("q_lit_") {
            Some(rest) => !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()),
            None => false,
        }
    }

    /// Retain a borrowed value if a later argument could mutate what it borrows.
    pub fn retain_if_later_mutates(&mut self, v: ExprVal, later: Option<&Expr>) -> ExprVal {
        if let Some(l) = later {
            if may_mutate(l) && v.owned.is_none() && v.ty.is_owned() && !Self::is_lit_code(&v.code) {
                let idx = self.new_temp(v.ty.clone(), &v.ty.retain_expr(&v.code));
                return ExprVal { code: self.temps[idx].cname.clone(), ty: v.ty.clone(), owned: None };
            }
        }
        v
    }

    /// Address of `code` as an argument for the raw container APIs.
    /// Named values are always lvalues in the codegen, so their address is taken directly;
    /// scalars and pointers use a compound literal.
    pub fn value_ptr(&mut self, vt: &QT, code: &str) -> String {
        if matches!(vt, QT::Named(_)) {
            format!("&({})", code)
        } else {
            format!("&({}){{ {} }}", vt.ctype(), code)
        }
    }

    pub fn error(&mut self, code: &'static str, msg: impl Into<String>, span: Span, hint: Option<&str>) {
        let file = self.module_files.get(&self.current_module).cloned().unwrap_or_default();
        self.errors.push(Diagnostic { code, msg: msg.into(), span, hint: hint.map(|s| s.to_string()), file });
    }

    pub fn resolve_ty(&mut self, t: &Ty, span: Span) -> QT {
        match t {
            Ty::Fn(_, _) => {
                self.error("E106", format!("type '{}' is not implemented yet", t), span, None);
                QT::Int
            }
            Ty::Int => QT::Int,
            Ty::Float => QT::Float,
            Ty::Bool => QT::Bool,
            Ty::Str => QT::Str,
            Ty::Unit => QT::Unit,
            Ty::I32 | Ty::U64 | Ty::U32 | Ty::U8 | Ty::F32 => {
                self.error(
                    "E106",
                    format!("type '{}' is not implemented yet", t),
                    span,
                    Some("use `int` or `float` instead"),
                );
                QT::Int
            }
            Ty::I64 => QT::Int,
            Ty::Array(inner) => {
                let it = self.resolve_ty(inner, span);
                if it == QT::Unit {
                    self.error("E105", "arrays of () are not supported", span, Some("use a different element type"));
                }
                QT::Arr(Box::new(it))
            }
            Ty::Fixed(_, _) => {
                self.error(
                    "E106",
                    format!("fixed-length array type '{}' is not implemented yet", t),
                    span,
                    Some("use a dynamic array `[T]` instead"),
                );
                QT::Arr(Box::new(QT::Int))
            }
            Ty::Named { name, args, .. } if name == "Map" && args.len() == 2 => {
                let kk = self.resolve_ty(&args[0], span);
                let vv = self.resolve_ty(&args[1], span);
                self.validate_map_types(&kk, &vv, span);
                QT::Map(Box::new(kk), Box::new(vv))
            }
            Ty::Named { name, args, span: tspan } if name == "Map" => {
                self.error(
                    "E107",
                    format!("type 'Map' expects 2 type arguments, found {}", args.len()),
                    *tspan,
                    Some("write `Map[K, V]`"),
                );
                QT::Int
            }
            Ty::Named { name, args, span: tspan } if !args.is_empty() => {
                self.error(
                    "E107",
                    format!("type '{}' does not take type arguments", name),
                    *tspan,
                    Some("generic types are not implemented yet"),
                );
                QT::Int
            }
            Ty::Named { name, .. } => {
                if name == "Json" {
                    QT::Json
                } else {
                    QT::Named(self.resolve_named(name, span))
                }
            }
        }
    }

    pub fn line(&mut self, s: &str) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
        self.out.push_str(s);
        self.out.push('\n');
    }

    pub fn emit(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push('\n');
    }

    /* ---------- scopes ---------- */
    pub fn push_scope(&mut self) {
        self.scopes.push(Scope { vars: Vec::new() });
    }

    pub fn declare_var(&mut self, src: &str, ty: QT, mutable: bool) -> String {
        let cname = self.fresh(&format!("v_{}", src));
        // A C variable cannot have type void; use int64_t as its carrier.
        let ct = if ty == QT::Unit { "int64_t".to_string() } else { ty.ctype() };
        self.line(&format!("{} {} = {{0}};", ct, cname));
        self.scopes.last_mut().unwrap().vars.push(Var { src: src.to_string(), cname: cname.clone(), ty, owned: true, released: false, mutable });
        cname
    }

    pub fn lookup_var(&self, name: &str) -> Option<(String, QT, bool, bool)> {
        for sc in self.scopes.iter().rev() {
            for v in sc.vars.iter().rev() {
                if v.src == name {
                    return Some((v.cname.clone(), v.ty.clone(), v.owned, v.mutable));
                }
            }
        }
        None
    }

    pub fn release_scope(&mut self, depth: usize) {
        // release all owned vars in scopes at index >= depth, top-down
        while self.scopes.len() > depth {
            let sc = self.scopes.pop().unwrap();
            for v in sc.vars.iter().rev() {
                if v.owned && !v.released {
                    if let Some(code) = v.ty.release_call(&v.cname) {
                        self.line(&code);
                    }
                }
            }
        }
    }

    pub fn release_until(&mut self, depth: usize) {
        // release vars in scopes deeper than depth, mark released, keep scopes
        let mut stmts = Vec::new();
        for sc in self.scopes.iter_mut().skip(depth).rev() {
            for v in sc.vars.iter_mut().rev() {
                if v.owned && !v.released {
                    if let Some(code) = v.ty.release_call(&v.cname) {
                        stmts.push(code);
                    }
                    v.released = true;
                }
            }
        }
        for s in stmts {
            self.line(&s);
        }
    }

    /// Emit releases for all owned, unreleased variables at or above `depth`
    /// without mutating compile-time state (safe for early returns inside branches).
    pub fn emit_return_releases(&mut self, depth: usize) {
        let mut stmts = Vec::new();
        for sc in self.scopes.iter().skip(depth).rev() {
            for v in sc.vars.iter().rev() {
                if v.owned && !v.released {
                    if let Some(code) = v.ty.release_call(&v.cname) {
                        stmts.push(code);
                    }
                }
            }
        }
        for s in stmts {
            self.line(&s);
        }
    }

    pub fn emit_releases_above(&mut self, depth: usize) {
        let mut stmts = Vec::new();
        for sc in self.scopes.iter().skip(depth).rev() {
            for v in sc.vars.iter().rev() {
                if v.owned && !v.released {
                    if let Some(code) = v.ty.release_call(&v.cname) {
                        stmts.push(code);
                    }
                }
            }
        }
        for s in stmts {
            self.line(&s);
        }
    }

    /* ---------- temps ---------- */
    pub fn new_temp(&mut self, ty: QT, init: &str) -> usize {
        let cname = self.fresh("t");
        self.line(&format!("{} {} = {};", ty.ctype(), cname, init));
        self.temps.push(Temp { cname, ty, moved: false, released: false });
        self.temps.len() - 1
    }

    pub fn new_temp_moved(&mut self, ty: QT, init: &str) -> usize {
        let cname = self.fresh("t");
        self.line(&format!("{} {} = {};", ty.ctype(), cname, init));
        self.temps.push(Temp { cname, ty, moved: true, released: false });
        self.temps.len() - 1
    }

    /// If `v` names a local variable that the current statement may consume as
    /// its last use (see `gen_stmt_list`), transfer ownership: mark the variable
    /// released and hand back its C name without a retain.
    fn try_move_marked(&mut self, v: &ExprVal) -> Option<String> {
        if self.move_candidates.is_empty() || v.owned.is_some() || !v.ty.is_owned() {
            return None;
        }
        for ci in (0..self.move_candidates.len()).rev() {
            let name = self.move_candidates[ci].clone();
            for sc in self.scopes.iter_mut().rev() {
                let mut shadowed = false;
                for var in sc.vars.iter_mut().rev() {
                    if var.src == name {
                        shadowed = true;
                        if var.owned && !var.released && var.cname == v.code {
                            var.released = true;
                            self.move_candidates.remove(ci);
                            return Some(var.cname.clone());
                        }
                        break;
                    }
                }
                if shadowed {
                    break;
                }
            }
        }
        None
    }

    pub fn take(&mut self, v: ExprVal) -> String {
        if let Some(i) = v.owned {
            self.temps[i].moved = true;
            self.temps[i].cname.clone()
        } else if v.ty.is_owned() {
            if let Some(cname) = self.try_move_marked(&v) {
                return cname;
            }
            let code = v.ty.retain_expr(&v.code);
            let i = self.new_temp_moved(v.ty.clone(), &code);
            self.temps[i].cname.clone()
        } else {
            v.code
        }
    }

    pub fn flush_temps(&mut self) {
        self.flush_temps_since(0);
    }

    pub fn flush_temps_since(&mut self, mark: usize) {
        let temps: Vec<Temp> = self.temps.drain(mark.min(self.temps.len())..).collect();
        for t in temps.into_iter().rev() {
            if !t.moved && !t.released {
                if let Some(code) = t.ty.release_call(&t.cname) {
                    self.line(&code);
                }
            }
        }
    }

    /// Emit releases for every live temporary at or above `mark` WITHOUT touching
    /// the compile-time temp list. This is the only correct way to release
    /// temporaries on a path that leaves the current expression early
    /// (`return`, `break`, `continue`, and later `?`): the fall-through path still
    /// owns those temporaries and releases them itself via `flush_temps_since`.
    /// Temps are released newest-first. Moved/already-released temps are skipped.
    pub fn emit_temp_releases_since(&mut self, mark: usize) {
        let mut stmts = Vec::new();
        for t in self.temps.iter().skip(mark).rev() {
            if !t.moved && !t.released {
                if let Some(code) = t.ty.release_call(&t.cname) {
                    stmts.push(code);
                }
            }
        }
        for s in stmts {
            self.line(&s);
        }
    }

    /// Forget temporaries at or above `mark` after emitting a terminator
    /// (`return`) that already released them via `emit_temp_releases_since`.
    /// Control never reaches the code that would otherwise release them again.
    pub fn discard_temps_since(&mut self, mark: usize) {
        self.temps.truncate(mark.min(self.temps.len()));
    }

    #[allow(dead_code)]
    pub fn release_temps_now(&mut self) {
        let mut stmts = Vec::new();
        for t in self.temps.iter().rev() {
            if !t.moved && !t.released {
                if let Some(code) = t.ty.release_call(&t.cname) {
                    stmts.push(code);
                }
            }
        }
        for t in self.temps.iter_mut() {
            t.released = true;
        }
        for s in stmts {
            self.line(&s);
        }
    }

    /* ---------- literals ---------- */
    pub fn intern_lit(&mut self, s: &str) -> String {
        if let Some(i) = self.lit_map.get(s) {
            return format!("q_lit_{}", i);
        }
        let idx = self.literals.len();
        self.literals.push(s.to_string());
        self.lit_map.insert(s.to_string(), idx);
        format!("q_lit_{}", idx)
    }

    /* ---------- program registration ---------- */
    pub fn register_program(&mut self, prog: &Program, module: &str) {
        // Name resolution rules inside one module: functions and types are unique,
        // and one name cannot be both. Across modules names are independent
        // (they are mangled) and unqualified use follows resolve_named/find_fn_key.
        let mut fn_names: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for f in &prog.fns {
            if !fn_names.insert(f.name.as_str()) {
                self.error("E022", format!("function '{}' is defined twice", f.name), f.span, Some("rename one of them"));
            }
        }
        let mut ty_names: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for s in &prog.structs {
            if !ty_names.insert(s.name.as_str()) {
                self.error("E023", format!("type '{}' is defined twice", s.name), s.span, Some("rename one of them"));
            }
        }
        for e in &prog.enums {
            if !ty_names.insert(e.name.as_str()) {
                self.error("E023", format!("type '{}' is defined twice", e.name), e.span, Some("rename one of them"));
            }
        }
        for f in &prog.fns {
            if ty_names.contains(f.name.as_str()) {
                self.error("E024", format!("'{}' is both a function and a type", f.name), f.span, Some("rename one of them"));
            }
        }
        // structs (may reference other structs/enums by value, in any order)
        for s in &prog.structs {
            let mut fields = Vec::new();
            let mut seen_fields: std::collections::HashSet<&str> = std::collections::HashSet::new();
            for (name, ty) in &s.fields {
                if !seen_fields.insert(name.as_str()) {
                    self.error("E025", format!("struct '{}' defines field '{}' twice", s.name, name), s.span, Some("rename or remove the duplicate field"));
                    continue;
                }
                let q = self.resolve_ty(ty, s.span);
                if q == QT::Unit {
                    self.error("E105", format!("field '{}' cannot have type ()", name), s.span, Some("use a different type"));
                }
                fields.push((name.clone(), q));
            }
            self.structs.insert(qualify(module, &s.name), fields);
        }
        for e in &prog.enums {
            let mut variants = Vec::new();
            let mut seen_variants: std::collections::HashSet<&str> = std::collections::HashSet::new();
            for (i, v) in e.variants.iter().enumerate() {
                if !seen_variants.insert(v.name.as_str()) {
                    self.error("E026", format!("enum '{}' defines variant '{}' twice", e.name, v.name), e.span, Some("rename or remove the duplicate variant"));
                    continue;
                }
                let mut fields = Vec::new();
                let mut named = false;
                match &v.fields {
                    VariantFields::Unit => {}
                    VariantFields::Tuple(tys) => {
                        for (j, t) in tys.iter().enumerate() {
                            let q = self.resolve_ty(t, e.span);
                            if q == QT::Unit {
                                self.error("E105", format!("variant field {} cannot have type ()", j), e.span, Some("use a different type"));
                            }
                            fields.push((format!("f{}", j), q));
                        }
                    }
                    VariantFields::Named(fs) => {
                        named = true;
                        let mut seen_vf: std::collections::HashSet<&str> = std::collections::HashSet::new();
                        for (fname, t) in fs {
                            if !seen_vf.insert(fname.as_str()) {
                                self.error("E025", format!("variant '{}.{}' defines field '{}' twice", e.name, v.name, fname), e.span, Some("rename or remove the duplicate field"));
                                continue;
                            }
                            let q = self.resolve_ty(t, e.span);
                            if q == QT::Unit {
                                self.error("E105", format!("variant field '{}' cannot have type ()", fname), e.span, Some("use a different type"));
                            }
                            fields.push((fname.clone(), q));
                        }
                    }
                }
                variants.push(VariantInfo { name: v.name.clone(), tag: i as i64, fields, named });
            }
            self.enums.insert(qualify(module, &e.name), variants);
            self.enums_raw.insert(qualify(module, &e.name), e.clone());
        }
        for f in &prog.fns {
            let mut params = Vec::new();
            let mut seen_params: std::collections::HashSet<&str> = std::collections::HashSet::new();
            for (pname, ty) in &f.params {
                if !seen_params.insert(pname.as_str()) {
                    self.error("E027", format!("function '{}' defines parameter '{}' twice", f.name, pname), f.span, Some("rename one of the parameters"));
                }
                let q = self.resolve_ty(ty, f.span);
                if q == QT::Unit {
                    self.error("E105", format!("parameter '{}' cannot have type ()", pname), f.span, Some("use a different type"));
                }
                params.push(q);
            }
            let ret = self.resolve_ty(&f.ret, f.span);
            let key = format!("{}::{}", module, f.name);
            let mut export_ok = f.export;
            if export_ok {
                if let Some(msg) = exported_symbol_error(&f.name) {
                    self.error(
                        "E032",
                        msg,
                        f.span,
                        Some("rename the exported function to a valid, non-reserved C identifier"),
                    );
                    export_ok = false;
                }
            }
            let cname = if export_ok {
                if let Some(prev_mod) = self.exported_names.get(&f.name) {
                    if prev_mod != module {
                        self.error(
                            "E028",
                            format!("exported extern fn '{}' is defined in multiple modules ('{}' and '{}')", f.name, prev_mod, module),
                            f.span,
                            Some("rename one of the exported functions so C ABI symbols are unique"),
                        );
                    }
                } else {
                    self.exported_names.insert(f.name.clone(), module.to_string());
                }
                f.name.clone()
            } else {
                c_fn_name(module, &f.name)
            };
            let borrow = f.params.iter().map(|(pname, _)| {
                !export_ok && f.body.as_ref().map(|b| !param_escapes_in_fn(f, pname, b)).unwrap_or(false)
            }).collect();
            self.fns.insert(key.clone(), FnSig { params, ret, export: export_ok, borrow });
            self.mangle.insert(key, cname);
        }
    }

    pub fn emit_typedefs(&mut self) {
        let structs = self.structs.clone();
        let enums = self.enums.clone();
        let enum_spans: HashMap<String, Span> = self.enums_raw.iter().map(|(k, v)| (k.clone(), v.span)).collect();
        let struct_spans = self.struct_spans.clone();
        let mut names: Vec<String> = structs.keys().chain(enums.keys()).cloned().collect();
        names.sort();
        // Dependency graph by value: a typedef must be emitted after every type it embeds.
        let mut adj: HashMap<String, Vec<String>> = HashMap::new();
        for n in &names {
            let mut deps = Vec::new();
            let mut add = |t: &QT| if let QT::Named(x) = t { deps.push(x.clone()) };
            if let Some(fs) = structs.get(n) { for (_, t) in fs { add(t) } }
            if let Some(vs) = enums.get(n) { for v in vs { for (_, t) in &v.fields { add(t) } } }
            adj.insert(n.clone(), deps);
        }
        let mut state: HashMap<String, u8> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        let mut cycle: Vec<String> = Vec::new();
        for n in &names {
            topo_visit(n, &adj, &mut state, &mut order, &mut cycle);
        }
        for n in cycle {
            let span = struct_spans.get(&n).or_else(|| enum_spans.get(&n)).copied().unwrap_or(Span { start: 0, end: 0, line: 1, col: 1 });
            self.error("E102", format!("recursive type '{}' has infinite size", n), span, Some("break the cycle with [{}] or Map"));
        }
        let mut td = String::new();
        for n in &order {
            if let Some(fields) = structs.get(n) {
                td.push_str(&format!("typedef struct Q_{} {{\n", c_type_name(n)));
                for (fname, fty) in fields {
                    td.push_str(&format!("    {} f_{};\n", fty.ctype(), fname));
                }
                if fields.is_empty() {
                    td.push_str("    char _dummy;\n");
                }
                td.push_str(&format!("}} Q_{};\n", c_type_name(n)));
            } else if let Some(variants) = enums.get(n) {
                td.push_str(&format!("typedef struct Q_{} {{\n    int64_t tag;\n    union {{\n", c_type_name(n)));
                for v in variants {
                    if v.fields.is_empty() {
                        td.push_str(&format!("        char u_{}[1];\n", v.name));
                    } else {
                        td.push_str("        struct {\n");
                        for (fname, fty) in &v.fields {
                            td.push_str(&format!("            {} f_{};\n", fty.ctype(), fname));
                        }
                        td.push_str(&format!("        }} u_{};\n", v.name));
                    }
                }
                td.push_str("    } u;\n");
                td.push_str(&format!("}} Q_{};\n", c_type_name(n)));
            }
        }
        self.typedefs = td;
    }

    /// Generate per-type retain/drop functions so user structs and enums own their
    /// refcounted fields like the builtin containers do. Prototypes first so mutually
    /// referencing types (by value) compile in any order.
    pub fn emit_ownership_fns(&mut self) {
        let mut snames: Vec<String> = self.structs.keys().cloned().collect();
        snames.sort();
        let mut enames: Vec<String> = self.enums.keys().cloned().collect();
        enames.sort();
        let mut o = String::new();
        for n in snames.iter().chain(enames.iter()) {
            let n = c_type_name(n);
            o.push_str(&format!("static Q_{0} q_ret_{0}(Q_{0} v);\n", n));
            o.push_str(&format!("static void q_drop_{0}(Q_{0} *v);\n", n));
            o.push_str(&format!("static void q_drop_elem_{0}(void *p) {{ q_drop_{0}((Q_{0} *)p); }}\n", n));
            o.push_str(&format!("static void *q_ret_elem_{0}(void *p) {{ Q_{0} *v = (Q_{0} *)p; *v = q_ret_{0}(*v); return p; }}\n", n));
            o.push_str(&format!("static uint64_t q_hash_elem_{0}(const void *p);\n", n));
            o.push_str(&format!("static bool q_eq_elem_{0}(const void *a, const void *b);\n", n));
        }
        for n in &snames {
            let fields = self.structs[n].clone();
            let n = c_type_name(n);
            o.push_str(&format!("\nstatic Q_{0} q_ret_{0}(Q_{0} v) {{\n", n));
            for (fname, fty) in &fields {
                if let Some(code) = fty.retain_call(&format!("v.f_{}", fname)) {
                    o.push_str(&format!("    v.f_{} = {};\n", fname, code));
                }
            }
            o.push_str("    return v;\n}\n");
            o.push_str(&format!("static void q_drop_{0}(Q_{0} *v) {{\n", n));
            for (fname, fty) in &fields {
                if let Some(code) = fty.release_call(&format!("v->f_{}", fname)) {
                    o.push_str(&format!("    {};\n", code));
                }
            }
            o.push_str("}\n");
            // hash/eq for use as Map keys
            o.push_str(&format!("static uint64_t q_hash_elem_{0}(const void *p) {{\n    const Q_{0} *v = (const Q_{0} *)p;\n    uint64_t h = 1469598103934665603ULL;\n", n));
            for (fname, fty) in &fields {
                o.push_str(&format!("    h = q_hash_mix(h, {});\n", self.hash_of(fty, &format!("v->f_{}", fname))));
            }
            o.push_str("    return h ? h : 1;\n}\n");
            o.push_str(&format!("static bool q_eq_elem_{0}(const void *a, const void *b) {{\n    const Q_{0} *x = (const Q_{0} *)a, *y = (const Q_{0} *)b;\n    return ", n));
            let eqs: Vec<String> = fields.iter().map(|(f, t)| self.eq_of(t, &format!("x->f_{}", f), &format!("y->f_{}", f))).collect();
            if eqs.is_empty() { o.push_str("true"); } else { o.push_str(&eqs.join(" && ")); }
            o.push_str(";\n}\n");
        }
        for n in &enames {
            let variants = self.enums[n].clone();
            let n = c_type_name(n);
            o.push_str(&format!("\nstatic Q_{0} q_ret_{0}(Q_{0} v) {{\n    switch (v.tag) {{\n", n));
            for vr in &variants {
                o.push_str(&format!("    case {}: {{\n", vr.tag));
                for (fname, fty) in &vr.fields {
                    if let Some(code) = fty.retain_call(&format!("v.u.u_{}.f_{}", vr.name, fname)) {
                        o.push_str(&format!("        v.u.u_{}.f_{} = {};\n", vr.name, fname, code));
                    }
                }
                o.push_str("        break;\n    }\n");
            }
            o.push_str("    }\n    return v;\n}\n");
            o.push_str(&format!("static void q_drop_{0}(Q_{0} *v) {{\n    switch (v->tag) {{\n", n));
            for vr in &variants {
                o.push_str(&format!("    case {}: {{\n", vr.tag));
                for (fname, fty) in &vr.fields {
                    if let Some(code) = fty.release_call(&format!("v->u.u_{}.f_{}", vr.name, fname)) {
                        o.push_str(&format!("        {};\n", code));
                    }
                }
                o.push_str("        break;\n    }\n");
            }
            o.push_str("    }\n}\n");
            // hash/eq for use as Map keys
            o.push_str(&format!("static uint64_t q_hash_elem_{0}(const void *p) {{\n    const Q_{0} *v = (const Q_{0} *)p;\n    uint64_t h = q_hash_mix(1469598103934665603ULL, q_hash_i64(v->tag));\n    switch (v->tag) {{\n", n));
            for vr in &variants {
                o.push_str(&format!("    case {}:\n", vr.tag));
                for (fname, fty) in &vr.fields {
                    o.push_str(&format!("        h = q_hash_mix(h, {});\n", self.hash_of(fty, &format!("v->u.u_{}.f_{}", vr.name, fname))));
                }
                o.push_str("        break;\n");
            }
            o.push_str("    }\n    return h ? h : 1;\n}\n");
            o.push_str(&format!("static bool q_eq_elem_{0}(const void *a, const void *b) {{\n    const Q_{0} *x = (const Q_{0} *)a, *y = (const Q_{0} *)b;\n    if (x->tag != y->tag) return false;\n    switch (x->tag) {{\n", n));
            for vr in &variants {
                let eqs: Vec<String> = vr.fields.iter().map(|(f, t)| self.eq_of(t, &format!("x->u.u_{}.f_{}", vr.name, f), &format!("y->u.u_{}.f_{}", vr.name, f))).collect();
                o.push_str(&format!("    case {}:\n        return {};\n", vr.tag, if eqs.is_empty() { "true".to_string() } else { eqs.join(" && ") }));
            }
            o.push_str("    }\n    return true;\n}\n");
        }
        self.ownership_fns = o;
    }

    /// Generate all functions in `prog` for the given module. Returns C source.
    pub fn generate(mut self, progs: &[(String, Program)], root_module: &str) -> (String, Vec<Diagnostic>) {
        for (m, p) in progs {
            let mut al = HashMap::new();
            for (path, alias, _) in &p.imports {
                let stem = path.rsplit('/').next().unwrap_or(path).trim_end_matches(".quill").to_string();
                al.insert(alias.clone(), stem.clone());
                al.insert(path.clone(), stem);
            }
            self.aliases.insert(m.clone(), al);
        }
        // Pre-register every type name of every program so cross-module
        // references resolve regardless of module order (and with import cycles).
        for (m, p) in progs {
            for s in &p.structs {
                let q = qualify(m, &s.name);
                self.structs.entry(q.clone()).or_default();
                self.struct_spans.insert(q, s.span);
            }
            for e in &p.enums {
                self.enums.entry(qualify(m, &e.name)).or_default();
            }
        }
        // then fill fields and signatures
        for (m, p) in progs {
            self.current_module = m.clone();
            self.register_program(p, m);
        }
        // register main wrapper? main is a user fn named "main"
        self.emit_typedefs();
        self.emit_ownership_fns();

        // prototypes
        let mut proto = String::new();
        for (m, p) in progs {
            for f in &p.fns {
                let key = format!("{}::{}", m, f.name);
                let sig = match self.fns.get(&key) {
                    Some(s) => s.clone(),
                    None => continue,
                };
                let cname = self.mangle[&key].clone();
                let params = if f.export {
                    sig.params
                        .iter()
                        .map(|q| q.ctype())
                        .collect::<Vec<_>>()
                        .join(", ")
                } else {
                    sig.params
                        .iter()
                        .enumerate()
                        .map(|(i, q)| format!("{} p_{}", q.ctype(), i))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                if f.export {
                    if f.body.is_none() {
                        proto.push_str(&format!("extern {} {}({});\n", sig.ret.ctype(), cname, if params.is_empty() { "void".to_string() } else { params }));
                    } else {
                        proto.push_str(&format!("{} {}({});\n", sig.ret.ctype(), cname, if params.is_empty() { "void".to_string() } else { params }));
                    }
                } else {
                    proto.push_str(&format!("{} {}({});\n", sig.ret.ctype(), cname, if params.is_empty() { "void".to_string() } else { params }));
                }
            }
        }
        self.protos = proto;

        // bodies
        for (m, p) in progs {
            self.current_module = m.clone();
            // aliases for calls
            for f in &p.fns {
                if f.body.is_some() {
                    self.gen_fn(f, m);
                }
            }
        }

        // Immortal compile-time string literals: zero startup malloc, never freed or mutated.
        let mut lit_decls = String::new();
        for (i, s) in self.literals.iter().enumerate() {
            let bytes = s.as_bytes();
            lit_decls.push_str(&format!(
                "static struct {{ int64_t rc; int64_t len; int64_t cap; char data[{}]; }} q_lit_s_{} = {{ Q_RC_IMMORTAL, {}, {}, \"{}\" }};\nstatic const QStr q_lit_{} = (QStr)&q_lit_s_{};\n",
                bytes.len() + 1,
                i,
                bytes.len(),
                bytes.len(),
                c_escape(bytes),
                i,
                i
            ));
        }

        let has_user_main = self.fns.contains_key(&format!("{}::main", root_module));
        let main_ret = if has_user_main { self.fns[&format!("{}::main", root_module)].ret.clone() } else { QT::Unit };
        let main_c = if has_user_main { self.mangle[&format!("{}::main", root_module)].clone() } else { String::new() };

        let mut src = String::new();
        src.push_str("/* Generated by quillc. Do not edit. */\n");
        src.push_str("#include \"quill_rt.h\"\n\n");
        src.push_str(PROLOGUE);
        src.push_str(&self.typedefs);
        src.push('\n');
        src.push_str(&self.ownership_fns);
        src.push('\n');
        src.push_str(&self.protos);
        src.push('\n');
        src.push_str(&lit_decls);
        src.push('\n');
        src.push_str(&self.out);
        src.push_str("\nint main(int argc, char **argv) {\n");
        src.push_str("    q_args_init(argc, argv);\n");
        if has_user_main {
            if main_ret == QT::Int {
                src.push_str(&format!("    int64_t r = {}();\n    return (int)r;\n", main_c));
            } else {
                src.push_str(&format!("    {}();\n    return 0;\n", main_c));
            }
        } else {
            src.push_str("    return 0;\n");
        }
        src.push_str("}\n");
        // Validate Map key types now that every type is fully registered.
        let checks = std::mem::take(&mut self.pending_key_checks);
        for (kt, sp) in checks {
            if !self.is_hashable(&kt) {
                self.error("E103", format!("type '{}' cannot be used as a Map key", kt.display()), sp, Some("keys need field types int, float, bool, str or structs/enums of those"));
            }
        }
        (src, self.errors)
    }

    /// Keys must be int, str or a hashable struct/enum; values cannot be ().
    pub fn validate_map_types(&mut self, kk: &QT, vv: &QT, span: Span) {
        match kk {
            QT::Int | QT::Str => {}
            QT::Named(_) => self.pending_key_checks.push((kk.clone(), span)),
            _ => self.error("E103", format!("type '{}' cannot be used as a Map key", kk.display()), span, Some("keys must be int, str or a hashable struct/enum")),
        }
        if *vv == QT::Unit {
            self.error("E105", "Map values of type () are not supported", span, Some("use a different value type"));
        }
    }

    /// Whether a value can be hashed and compared for Map keys.
    pub fn is_hashable(&self, ty: &QT) -> bool {
        self.is_hashable_rec(ty, &mut std::collections::HashSet::new())
    }

    fn is_hashable_rec(&self, ty: &QT, seen: &mut std::collections::HashSet<String>) -> bool {
        match ty {
            QT::Int | QT::Float | QT::Bool | QT::Str => true,
            QT::Named(n) => {
                if !seen.insert(n.clone()) {
                    return false; // recursive type: infinite size / not hashable
                }
                let r = if let Some(fs) = self.structs.get(n) {
                    fs.iter().all(|(_, t)| self.is_hashable_rec(t, seen))
                } else if let Some(vs) = self.enums.get(n) {
                    vs.iter().all(|v| v.fields.iter().all(|(_, t)| self.is_hashable_rec(t, seen)))
                } else {
                    false
                };
                seen.remove(n);
                r
            }
            _ => false,
        }
    }

    fn hash_of(&self, ty: &QT, code: &str) -> String {
        match ty {
            QT::Int => format!("q_hash_i64({})", code),
            QT::Float => format!("q_hash_f64({})", code),
            QT::Bool => format!("q_hash_bool({})", code),
            QT::Str => format!("q_hash_str({})", code),
            QT::Named(n) => format!("q_hash_elem_{}(&({}))", c_type_name(n), code),
            _ => "q_hash_unhashable()".to_string(),
        }
    }

    fn eq_of(&self, ty: &QT, a: &str, b: &str) -> String {
        match ty {
            QT::Int => format!("q_eq_i64({}, {})", a, b),
            QT::Float => format!("q_eq_f64({}, {})", a, b),
            QT::Bool => format!("q_eq_bool({}, {})", a, b),
            QT::Str => format!("q_eq_str({}, {})", a, b),
            QT::Named(n) => format!("q_eq_elem_{}(&({}), &({}))", c_type_name(n), a, b),
            _ => "false".to_string(),
        }
    }

    /// Resolve a bare type name in the current module: own module first, then a
    /// single imported module that defines it, then the root module.
    fn named_candidates(&self, name: &str) -> Vec<String> {
        let cur = qualify(&self.current_module, name);
        if self.structs.contains_key(&cur) || self.enums.contains_key(&cur) {
            return vec![cur];
        }
        let mut cands: Vec<String> = Vec::new();
        if let Some(al) = self.aliases.get(&self.current_module) {
            let mut stems: Vec<String> = al.values().cloned().collect();
            stems.sort();
            stems.dedup();
            for st in stems {
                let q = qualify(&st, name);
                if (self.structs.contains_key(&q) || self.enums.contains_key(&q)) && !cands.contains(&q) {
                    cands.push(q);
                }
            }
        }
        if cands.is_empty() {
            let root = qualify("", name);
            if self.structs.contains_key(&root) || self.enums.contains_key(&root) {
                cands.push(root);
            }
        }
        cands
    }

    pub fn resolve_named_quiet(&self, name: &str) -> Option<String> {
        self.named_candidates(name).into_iter().next()
    }

    /// Like resolve_named_quiet but reports ambiguity (used where the name must be a type).
    pub fn resolve_named_checked(&mut self, name: &str, span: Span) -> Option<String> {
        let cands = self.named_candidates(name);
        if cands.len() > 1 {
            self.error("E104", format!("type '{}' is ambiguous", name), span, Some("it is defined in several imported modules"));
        }
        cands.into_iter().next()
    }

    /// Resolve a bare type name in the current module: own module first, then a
    /// single imported module that defines it, then the root module.
    pub fn resolve_named(&mut self, name: &str, span: Span) -> String {
        let cands = self.named_candidates(name);
        match cands.len() {
            0 => {
                self.error("E101", format!("unknown type '{}'", name), span, Some("declare a struct or enum with that name"));
                qualify(&self.current_module, name)
            }
            1 => cands.into_iter().next().unwrap(),
            _ => {
                self.error("E104", format!("type '{}' is ambiguous", name), span, Some("it is defined in several imported modules"));
                cands.into_iter().next().unwrap()
            }
        }
    }

    pub fn resolve_ty_quiet(&self, t: &Ty) -> QT {
        match t {
            Ty::Int | Ty::I32 | Ty::I64 | Ty::U64 | Ty::U32 | Ty::U8 => QT::Int,
            Ty::Float | Ty::F32 => QT::Float,
            Ty::Bool => QT::Bool,
            Ty::Str => QT::Str,
            Ty::Unit => QT::Unit,
            Ty::Fn(_, _) => QT::Int,
            Ty::Array(inner) | Ty::Fixed(inner, _) => QT::Arr(Box::new(self.resolve_ty_quiet(inner))),
            Ty::Named { name, args, .. } if name == "Map" && args.len() == 2 => {
                QT::Map(Box::new(self.resolve_ty_quiet(&args[0])), Box::new(self.resolve_ty_quiet(&args[1])))
            }
            Ty::Named { name, .. } => if name == "Json" { QT::Json } else { QT::Named(name.clone()) },
        }
    }

    pub fn gen_fn(&mut self, f: &FnDecl, module: &str) {
        let key = format!("{}::{}", module, f.name);
        let cname = self.mangle[&key].clone();
        let sig = self.fns[&key].clone();
        self.current_fn = f.name.clone();
        self.current_ret = sig.ret.clone();
        self.current_ensures = f.ensures.clone();
        self.scopes.clear();
        self.temps.clear();
        self.loop_mark.clear();
        self.loop_temp_mark.clear();
        self.index_cache.clear();

        let params_c = if sig.params.is_empty() {
            "void".to_string()
        } else {
            sig.params.iter().enumerate().map(|(i, q)| format!("{} p_{}", q.ctype(), i)).collect::<Vec<_>>().join(", ")
        };
        let header = format!("\n{} {}({}) {{\n", sig.ret.ctype(), cname, params_c);

        let saved_out = std::mem::take(&mut self.out);
        let saved_indent = self.indent;
        self.indent = 1;
        self.out.push_str(&header);
        self.push_scope();
        for (i, (pname, _)) in f.params.iter().enumerate() {
            let ty = sig.params[i].clone();
            let vc = self.fresh(&format!("v_{}", pname));
            self.line(&format!("{} {} = p_{};", ty.ctype(), vc, i));
            // C callers do not participate in the refcount: borrowed, never released here.
            let borrowed = sig.borrow.get(i).copied().unwrap_or(false);
            self.scopes.last_mut().unwrap().vars.push(Var { src: pname.clone(), cname: vc, ty, owned: !f.export && !borrowed, released: false, mutable: false });
        }
        for req in &f.requires {
            self.gen_condition(req, &format!("requires failed in {}", f.name));
        }
        let mut body = f.body.clone().unwrap_or_default();
        let ret_ty = self.current_ret.clone();
        let mut tail: Option<Expr> = None;
        if let Some(Stmt::Expr { expr, semi: false }) = body.last() {
            if ret_ty != QT::Unit {
                tail = Some(expr.clone());
                body.pop();
            }
        }
        self.push_scope();
        let param_names: Vec<String> = f.params.iter().map(|(n, _)| n.clone()).collect();
        self.gen_stmt_list(&body, &param_names, tail.as_ref());
        if let Some(t) = tail {
            let mut cands: Vec<String> = Vec::new();
            if expr_is_straight_line(&t) {
                let mut names: Vec<String> = param_names.clone();
                for s in &body {
                    if let Stmt::Let { name, .. } = s {
                        names.push(name.clone());
                    }
                }
                for name in names {
                    if !cands.contains(&name)
                        && mentions_count_expr(&t, &name) == 1
                        && !self.mentioned_in_ensures(&name)
                    {
                        cands.push(name);
                    }
                }
            }
            let saved = std::mem::take(&mut self.move_candidates);
            self.move_candidates = cands;
            let v = self.gen_expr(&t);
            self.emit_return_value(Some(v), t.span);
            // The tail `return` released every live temporary on this path.
            self.discard_temps_since(0);
            self.move_candidates = saved;
        } else {
            self.flush_temps();
            self.release_until(0);
            if ret_ty == QT::Unit {
                self.line("return;");
            } else {
                if !block_always_returns(&body) {
                    self.error(
                        "E145",
                        format!("not all code paths in function '{}' return a value of type {}", f.name, ret_ty.display()),
                        f.span,
                        Some("add a return statement on every path"),
                    );
                }
                self.line("q_panic_c(\"unreachable: missing return\", 0);");
            }
        }
        self.release_scope(0);
        self.emit("}");

        let generated = std::mem::replace(&mut self.out, saved_out);
        self.out.push_str(&generated);
        self.indent = saved_indent;
        // Every path above released its temporaries before terminating; anything
        // left is compile-time bookkeeping from a failed compilation. Never emit
        // release code outside the function body.
        self.temps.clear();
    }
}

fn expr_has_break(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Block(b) => block_has_break(b),
        ExprKind::If { cond, then, else_ } => {
            expr_has_break(cond)
                || block_has_break(then)
                || else_.as_ref().map(|x| expr_has_break(x)).unwrap_or(false)
        }
        ExprKind::Match { scrutinee, arms } => {
            expr_has_break(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().map(expr_has_break).unwrap_or(false) || expr_has_break(&a.body)
                })
        }
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) | ExprKind::Try { expr: x, .. } => expr_has_break(x),
        ExprKind::Binary(_, l, r, _) => expr_has_break(l) || expr_has_break(r),
        ExprKind::Call { args, .. } => args.iter().any(expr_has_break),
        ExprKind::MethodCall { recv, args, .. } => expr_has_break(recv) || args.iter().any(expr_has_break),
        ExprKind::Index { base, index } => expr_has_break(base) || expr_has_break(index),
        ExprKind::Field { base, .. } => expr_has_break(base),
        ExprKind::StructLit { fields, .. } => fields.iter().any(|(_, x)| expr_has_break(x)),
        ExprKind::ArrayLit(xs) => xs.iter().any(expr_has_break),
        ExprKind::ArrayRepeat { value, count } => expr_has_break(value) || expr_has_break(count),
        ExprKind::Assign { target, value, .. } => expr_has_break(target) || expr_has_break(value),
        ExprKind::Return(v) => v.as_ref().map(|x| expr_has_break(x)).unwrap_or(false),
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Ident(_) => false,
        ExprKind::GenericCall { args, .. } | ExprKind::MacroCall { args, .. } => args.iter().any(expr_has_break),
        ExprKind::GenericStructLit { fields, .. } => fields.iter().any(|(_, x)| expr_has_break(x)),
        ExprKind::GenericValue { .. } | ExprKind::ThreadSpawn(_) => false,
        ExprKind::Lambda { body, .. } => block_has_break(body),
    }
}

fn block_has_break(b: &[Stmt]) -> bool {
    b.iter().any(|s| match s {
        Stmt::Break { .. } => true,
        Stmt::Let { init, .. } => expr_has_break(init),
        Stmt::Assign { target, value, .. } => expr_has_break(target) || expr_has_break(value),
        Stmt::Expr { expr, .. } => expr_has_break(expr),
        Stmt::Return { value, .. } => value.as_ref().map(expr_has_break).unwrap_or(false),
        Stmt::If { cond, then, else_, .. } => {
            expr_has_break(cond)
                || block_has_break(then)
                || else_.as_ref().map(|e| block_has_break(e)).unwrap_or(false)
        }
        Stmt::Block { body, .. } => block_has_break(body),
        // breaks inside nested loops target those inner loops, not the enclosing one.
        Stmt::While { .. } | Stmt::For { .. } | Stmt::Loop { .. } | Stmt::Continue { .. } => false,
    })
}

fn expr_always_returns(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Return(_) => true,
        ExprKind::Call { callee, module, .. } => {
            callee == "panic" || callee == "exit" || (module.as_deref() == Some("os") && callee == "exit")
        }
        ExprKind::MethodCall { recv, name, .. } => {
            name == "exit" && matches!(&recv.kind, ExprKind::Ident(m) if m == "os")
        }
        ExprKind::Block(b) => block_always_returns(b),
        ExprKind::If { then, else_: Some(eb), .. } => block_always_returns(then) && expr_always_returns(eb),
        ExprKind::Match { arms, .. } => !arms.is_empty() && arms.iter().all(|a| expr_always_returns(&a.body)),
        _ => false,
    }
}

pub fn block_always_returns(b: &[Stmt]) -> bool {
    for s in b {
        match s {
            Stmt::Return { .. } => return true,
            Stmt::Expr { expr, .. } if expr_always_returns(expr) => return true,
            Stmt::If { then, else_: Some(eb), .. }
                if block_always_returns(then) && block_always_returns(eb) =>
            {
                return true;
            }
            Stmt::Block { body, .. } if block_always_returns(body) => return true,
            Stmt::Loop { body, .. } if !block_has_break(body) => return true,
            _ => {}
        }
    }
    false
}

fn topo_visit(
    n: &str,
    adj: &HashMap<String, Vec<String>>,
    state: &mut HashMap<String, u8>,
    order: &mut Vec<String>,
    cycle: &mut Vec<String>,
) {
    match state.get(n).copied().unwrap_or(0) {
        2 => return,
        1 => {
            cycle.push(n.to_string());
            return;
        }
        _ => {}
    }
    state.insert(n.to_string(), 1);
    if let Some(ds) = adj.get(n) {
        for d in ds {
            topo_visit(d, adj, state, order, cycle);
        }
    }
    state.insert(n.to_string(), 2);
    order.push(n.to_string());
}

/// Conservative: could this block mutate the variable `name` (assign, call that may
/// mutate it, method with side effects on it, or loop over it)?
pub fn block_may_mutate_var(b: &Block, name: &str) -> bool {
    b.iter().any(|st| stmt_mutates_var(st, name))
}

pub fn block_mentions_ident(b: &Block, name: &str) -> bool {
    b.iter().any(|st| stmt_mentions_ident(st, name))
}

fn stmt_mentions_ident(s: &Stmt, name: &str) -> bool {
    match s {
        Stmt::Let { init, .. } => expr_mentions_ident(init, name),
        Stmt::Assign { target, value, .. } => expr_mentions_ident(target, name) || expr_mentions_ident(value, name),
        Stmt::Expr { expr, .. } => expr_mentions_ident(expr, name),
        Stmt::Return { value, .. } => value.as_ref().map(|x| expr_mentions_ident(x, name)).unwrap_or(false),
        Stmt::While { cond, body, .. } => expr_mentions_ident(cond, name) || block_mentions_ident(body, name),
        Stmt::For { from, to, iter, body, .. } => {
            expr_mentions_ident(from, name)
                || to.as_ref().map(|x| expr_mentions_ident(x, name)).unwrap_or(false)
                || iter.as_ref().map(|x| expr_mentions_ident(x, name)).unwrap_or(false)
                || block_mentions_ident(body, name)
        }
        Stmt::Loop { body, .. } => block_mentions_ident(body, name),
        Stmt::If { cond, then, else_, .. } => {
            expr_mentions_ident(cond, name)
                || block_mentions_ident(then, name)
                || else_.as_ref().map(|b| block_mentions_ident(b, name)).unwrap_or(false)
        }
        Stmt::Block { body, .. } => block_mentions_ident(body, name),
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
    }
}

fn expr_mentions_ident(e: &Expr, name: &str) -> bool {
    match &e.kind {
        ExprKind::Ident(n) => n == name,
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) | ExprKind::Try { expr: x, .. } => expr_mentions_ident(x, name),
        ExprKind::Binary(_, l, r, _) => expr_mentions_ident(l, name) || expr_mentions_ident(r, name),
        ExprKind::Call { args, .. } => args.iter().any(|a| expr_mentions_ident(a, name)),
        ExprKind::MethodCall { recv, args, .. } => expr_mentions_ident(recv, name) || args.iter().any(|a| expr_mentions_ident(a, name)),
        ExprKind::Index { base, index } => expr_mentions_ident(base, name) || expr_mentions_ident(index, name),
        ExprKind::Field { base, .. } => expr_mentions_ident(base, name),
        ExprKind::StructLit { fields, .. } => fields.iter().any(|(_, x)| expr_mentions_ident(x, name)),
        ExprKind::ArrayLit(xs) => xs.iter().any(|x| expr_mentions_ident(x, name)),
        ExprKind::ArrayRepeat { value, count } => expr_mentions_ident(value, name) || expr_mentions_ident(count, name),
        ExprKind::Match { scrutinee, arms } => {
            expr_mentions_ident(scrutinee, name)
                || arms.iter().any(|a| expr_mentions_ident(&a.body, name) || a.guard.as_ref().map(|g| expr_mentions_ident(g, name)).unwrap_or(false))
        }
        ExprKind::If { cond, then, else_ } => expr_mentions_ident(cond, name) || block_mentions_ident(then, name) || else_.as_ref().map(|x| expr_mentions_ident(x, name)).unwrap_or(false),
        ExprKind::Block(b) => block_mentions_ident(b, name),
        ExprKind::Assign { target, value, .. } => expr_mentions_ident(target, name) || expr_mentions_ident(value, name),
        ExprKind::Return(v) => v.as_ref().map(|x| expr_mentions_ident(x, name)).unwrap_or(false),
        _ => false,
    }
}

fn pat_mentions(p: &Pat, name: &str) -> usize {
    match p {
        Pat::Wildcard | Pat::Unit | Pat::Int(_) | Pat::Str(_) | Pat::Bool(_) => 0,
        Pat::Ident(n) => (n == name) as usize,
        Pat::Variant { fields, .. } => match fields {
            PatFields::None => 0,
            PatFields::Tuple(ps) => ps.iter().map(|p| pat_mentions(p, name)).sum(),
            PatFields::Named(fs) => fs.iter().map(|(_, p)| pat_mentions(p, name)).sum(),
        },
    }
}

/// Count textual occurrences of identifier `name` in an expression. Overcounting
/// (e.g. through shadowing) is harmless: it only disables a move optimization.
pub fn mentions_count_expr(e: &Expr, name: &str) -> usize {
    match &e.kind {
        ExprKind::Ident(n) => (n == name) as usize,
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) | ExprKind::Try { expr: x, .. } => mentions_count_expr(x, name),
        ExprKind::Binary(_, l, r, _) => mentions_count_expr(l, name) + mentions_count_expr(r, name),
        ExprKind::Call { args, .. } => args.iter().map(|a| mentions_count_expr(a, name)).sum(),
        ExprKind::MethodCall { recv, args, .. } => {
            mentions_count_expr(recv, name) + args.iter().map(|a| mentions_count_expr(a, name)).sum::<usize>()
        }
        ExprKind::Index { base, index } => mentions_count_expr(base, name) + mentions_count_expr(index, name),
        ExprKind::Field { base, .. } => mentions_count_expr(base, name),
        ExprKind::StructLit { fields, .. } => fields.iter().map(|(_, x)| mentions_count_expr(x, name)).sum(),
        ExprKind::ArrayLit(xs) => xs.iter().map(|x| mentions_count_expr(x, name)).sum(),
        ExprKind::ArrayRepeat { value, count } => mentions_count_expr(value, name) + mentions_count_expr(count, name),
        ExprKind::Match { scrutinee, arms } => {
            mentions_count_expr(scrutinee, name)
                + arms
                    .iter()
                    .map(|a| {
                        pat_mentions(&a.pat, name)
                            + a.guard.as_ref().map(|g| mentions_count_expr(g, name)).unwrap_or(0)
                            + mentions_count_expr(&a.body, name)
                    })
                    .sum::<usize>()
        }
        ExprKind::If { cond, then, else_ } => {
            mentions_count_expr(cond, name)
                + then.iter().map(|s| mentions_count_stmt(s, name)).sum::<usize>()
                + else_.as_ref().map(|x| mentions_count_expr(x, name)).unwrap_or(0)
        }
        ExprKind::Block(b) => b.iter().map(|s| mentions_count_stmt(s, name)).sum(),
        ExprKind::Assign { target, value, .. } => mentions_count_expr(target, name) + mentions_count_expr(value, name),
        ExprKind::Return(v) => v.as_ref().map(|x| mentions_count_expr(x, name)).unwrap_or(0),
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit => 0,
        ExprKind::GenericCall { args, .. } | ExprKind::MacroCall { args, .. } => {
            args.iter().map(|a| mentions_count_expr(a, name)).sum()
        }
        ExprKind::GenericStructLit { fields, .. } => {
            fields.iter().map(|(_, x)| mentions_count_expr(x, name)).sum()
        }
        ExprKind::GenericValue { .. } | ExprKind::ThreadSpawn(_) => 0,
        ExprKind::Lambda { body, .. } => body.iter().map(|s| mentions_count_stmt(s, name)).sum(),
    }
}

/// Conservative textual occurrence count for a statement. Declarations of the
/// same name count as occurrences so shadowing never enables an unsafe move.
pub fn mentions_count_stmt(s: &Stmt, name: &str) -> usize {
    match s {
        Stmt::Let { name: n, init, .. } => (n == name) as usize + mentions_count_expr(init, name),
        Stmt::Assign { target, value, .. } => mentions_count_expr(target, name) + mentions_count_expr(value, name),
        Stmt::Expr { expr, .. } => mentions_count_expr(expr, name),
        Stmt::Return { value, .. } => value.as_ref().map(|x| mentions_count_expr(x, name)).unwrap_or(0),
        Stmt::Break { .. } | Stmt::Continue { .. } => 0,
        Stmt::While { cond, body, .. } => {
            mentions_count_expr(cond, name) + body.iter().map(|s| mentions_count_stmt(s, name)).sum::<usize>()
        }
        Stmt::For { name: n, from, to, iter, body, .. } => {
            (n == name) as usize
                + mentions_count_expr(from, name)
                + to.as_ref().map(|x| mentions_count_expr(x, name)).unwrap_or(0)
                + iter.as_ref().map(|x| mentions_count_expr(x, name)).unwrap_or(0)
                + body.iter().map(|s| mentions_count_stmt(s, name)).sum::<usize>()
        }
        Stmt::Loop { body, .. } => body.iter().map(|s| mentions_count_stmt(s, name)).sum(),
        Stmt::If { cond, then, else_, .. } => {
            mentions_count_expr(cond, name)
                + then.iter().map(|s| mentions_count_stmt(s, name)).sum::<usize>()
                + else_.as_ref().map(|b| b.iter().map(|s| mentions_count_stmt(s, name)).sum::<usize>()).unwrap_or(0)
        }
        Stmt::Block { body, .. } => body.iter().map(|s| mentions_count_stmt(s, name)).sum(),
    }
}

/// True when evaluating this expression has no internal control flow that could
/// skip part of it. Short-circuit operators, `if`, `match` and blocks are
/// excluded; the remaining forms evaluate every subexpression exactly once.
pub fn expr_is_straight_line(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Ident(_) => true,
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) => expr_is_straight_line(x),
        // `?` can exit the function early, so it is never straight-line.
        ExprKind::Try { .. } => false,
        ExprKind::Binary(op, l, r, _) => {
            !matches!(op, BinOp::And | BinOp::Or) && expr_is_straight_line(l) && expr_is_straight_line(r)
        }
        ExprKind::Call { args, .. } => args.iter().all(expr_is_straight_line),
        ExprKind::MethodCall { recv, args, .. } => {
            expr_is_straight_line(recv) && args.iter().all(expr_is_straight_line)
        }
        ExprKind::Index { base, index } => expr_is_straight_line(base) && expr_is_straight_line(index),
        ExprKind::Field { base, .. } => expr_is_straight_line(base),
        ExprKind::StructLit { fields, .. } => fields.iter().all(|(_, x)| expr_is_straight_line(x)),
        ExprKind::ArrayLit(xs) => xs.iter().all(expr_is_straight_line),
        ExprKind::ArrayRepeat { value, count } => expr_is_straight_line(value) && expr_is_straight_line(count),
        ExprKind::Match { .. }
        | ExprKind::If { .. }
        | ExprKind::Block(_)
        | ExprKind::Assign { .. }
        | ExprKind::Return(_)
        | ExprKind::GenericCall { .. }
        | ExprKind::GenericStructLit { .. }
        | ExprKind::GenericValue { .. }
        | ExprKind::Lambda { .. }
        | ExprKind::MacroCall { .. }
        | ExprKind::ThreadSpawn(_) => false,
    }
}

/// A statement that is evaluated unconditionally and at most once per pass over
/// its enclosing statement list, with no internal control flow.
pub fn stmt_is_straight_line(s: &Stmt) -> bool {
    match s {
        Stmt::Let { init, .. } => expr_is_straight_line(init),
        Stmt::Assign { target, value, .. } => expr_is_straight_line(target) && expr_is_straight_line(value),
        Stmt::Expr { expr, .. } => expr_is_straight_line(expr),
        Stmt::Return { value, .. } => value.as_ref().map(expr_is_straight_line).unwrap_or(true),
        Stmt::Break { .. } | Stmt::Continue { .. } => true,
        Stmt::While { .. } | Stmt::For { .. } | Stmt::Loop { .. } | Stmt::If { .. } | Stmt::Block { .. } => false,
    }
}

/// Conservative escape analysis for function parameters.
///
/// Returns true if `name` is used in a way that requires the callee to own
/// the value (stored, returned as a value, passed to a call/method argument
/// that may retain it, assigned, or used as a scrutinee/iterator). When this
/// returns false, the callee never takes ownership of the value: uses are
/// field/index access, operators, read-only method receivers, conditions,
/// guards and loop conditions. The value may still be mutated through a
/// shared container reference; borrowing never changes that semantics.
fn param_escapes_in_fn(f: &FnDecl, name: &str, body: &Block) -> bool {
    if f.requires.iter().any(|e| expr_param_escapes(e, name, false)) {
        return true;
    }
    if f.ensures.iter().any(|e| expr_param_escapes(e, name, false)) {
        return true;
    }
    block_param_escapes(body, name)
}

fn block_param_escapes(b: &Block, name: &str) -> bool {
    b.iter().any(|s| stmt_param_escapes(s, name))
}

fn stmt_param_escapes(s: &Stmt, name: &str) -> bool {
    match s {
        Stmt::Let { init, .. } => expr_param_escapes(init, name, true),
        Stmt::Assign { target, value, .. } => {
            mentions_count_expr(target, name) > 0 || expr_param_escapes(value, name, true)
        }
        // A tail expression (no semicolon) is the block's returned value, so it
        // escapes exactly like `return expr`.
        Stmt::Expr { expr, semi } => expr_param_escapes(expr, name, !semi),
        Stmt::Return { value, .. } => value.as_ref().map(|v| expr_param_escapes(v, name, true)).unwrap_or(false),
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
        Stmt::While { cond, body, .. } => expr_param_escapes(cond, name, false) || block_param_escapes(body, name),
        Stmt::For { from, to, iter, body, .. } => {
            expr_param_escapes(from, name, false)
                || to.as_ref().map(|x| expr_param_escapes(x, name, false)).unwrap_or(false)
                || iter.as_ref().map(|x| expr_param_escapes(x, name, true)).unwrap_or(false)
                || block_param_escapes(body, name)
        }
        Stmt::Loop { body, .. } => block_param_escapes(body, name),
        Stmt::If { cond, then, else_, .. } => {
            expr_param_escapes(cond, name, false)
                || block_param_escapes(then, name)
                || else_.as_ref().map(|b| block_param_escapes(b, name)).unwrap_or(false)
        }
        Stmt::Block { body, .. } => block_param_escapes(body, name),
    }
}

/// `direct` means the expression's own value is consumed (stored, returned,
/// passed as a call argument). When false the expression is only read
/// (operand, receiver, condition, key, field base).
fn expr_param_escapes(e: &Expr, name: &str, direct: bool) -> bool {
    match &e.kind {
        ExprKind::Ident(n) => direct && n == name,
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit => false,
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) | ExprKind::Try { expr: x, .. } => expr_param_escapes(x, name, false),
        ExprKind::Binary(_, l, r, _) => {
            expr_param_escapes(l, name, false) || expr_param_escapes(r, name, false)
        }
        ExprKind::Call { args, .. } => args.iter().any(|a| expr_param_escapes(a, name, true)),
        ExprKind::MethodCall { recv, name: mname, args, .. } => {
            let recv_esc = expr_param_escapes(recv, name, false);
            let ro = method_is_read_only(mname);
            // `get_or` does not mutate its receiver, but it consumes its
            // default-value argument (retains on hit, moves on miss).
            recv_esc
                || args.iter().enumerate().any(|(i, a)| {
                    expr_param_escapes(a, name, !ro || (mname == "get_or" && i == 1))
                })
        }
        ExprKind::Index { base, index } => {
            expr_param_escapes(base, name, false) || expr_param_escapes(index, name, false)
        }
        ExprKind::Field { base, .. } => expr_param_escapes(base, name, false),
        ExprKind::StructLit { fields, .. } => {
            fields.iter().any(|(_, x)| expr_param_escapes(x, name, true))
        }
        ExprKind::ArrayLit(xs) => xs.iter().any(|x| expr_param_escapes(x, name, true)),
        ExprKind::ArrayRepeat { value, count } => {
            expr_param_escapes(value, name, true) || expr_param_escapes(count, name, false)
        }
        ExprKind::Match { scrutinee, arms } => {
            expr_param_escapes(scrutinee, name, true)
                || arms.iter().any(|a| {
                    a.guard.as_ref().map(|g| expr_param_escapes(g, name, false)).unwrap_or(false)
                        || expr_param_escapes(&a.body, name, direct)
                })
        }
        ExprKind::If { cond, then, else_ } => {
            expr_param_escapes(cond, name, false)
                || then.iter().any(|s| match s {
                    Stmt::Expr { expr, semi: false } => expr_param_escapes(expr, name, direct),
                    _ => stmt_param_escapes(s, name),
                })
                || else_.as_ref().map(|x| expr_param_escapes(x, name, direct)).unwrap_or(false)
        }
        ExprKind::Block(b) => b.iter().any(|s| match s {
            Stmt::Expr { expr, semi: false } => expr_param_escapes(expr, name, direct),
            _ => stmt_param_escapes(s, name),
        }),
        ExprKind::Assign { target, value, .. } => {
            mentions_count_expr(target, name) > 0 || expr_param_escapes(value, name, true)
        }
        ExprKind::Return(v) => v.as_ref().map(|x| expr_param_escapes(x, name, true)).unwrap_or(false),
        ExprKind::GenericCall { .. }
        | ExprKind::GenericStructLit { .. }
        | ExprKind::GenericValue { .. }
        | ExprKind::Lambda { .. }
        | ExprKind::MacroCall { .. }
        | ExprKind::ThreadSpawn(_) => true,
    }
}

/// Methods that only read their receiver and cannot invalidate it.
fn method_is_read_only(name: &str) -> bool {
    matches!(name,
        "len" | "is_empty" | "has" | "get" | "get_or" | "keys" | "values" | "index_of" | "contains" |
        "kind" | "is_null" | "as_int" | "as_float" | "as_bool" | "as_str" | "stringify" | "pretty" |
        "to_str" | "find" | "starts_with" | "ends_with" | "char_len" | "chars_count" | "to_int" | "to_float")
}

fn expr_mutates_var(e: &Expr, name: &str) -> bool {
    match &e.kind {
        ExprKind::Ident(_) => false, // reading is not mutating
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) | ExprKind::Try { expr: x, .. } => expr_mutates_var(x, name),
        ExprKind::Binary(_, l, r, _) => expr_mutates_var(l, name) || expr_mutates_var(r, name),
        ExprKind::Call { args, .. } => args.iter().any(|a| expr_mentions_ident(a, name) || expr_mutates_var(a, name)),
        ExprKind::MethodCall { recv, name: mname, args, .. } => {
            let mutates_recv = expr_mentions_ident(recv, name) && !method_is_read_only(mname);
            mutates_recv
                || expr_mutates_var(recv, name)
                || args.iter().any(|a| expr_mentions_ident(a, name) || expr_mutates_var(a, name))
        }
        ExprKind::Index { base, index } => expr_mutates_var(base, name) || expr_mutates_var(index, name),
        ExprKind::Field { base, .. } => expr_mutates_var(base, name),
        ExprKind::StructLit { fields, .. } => fields.iter().any(|(_, x)| expr_mutates_var(x, name)),
        ExprKind::ArrayLit(xs) => xs.iter().any(|x| expr_mutates_var(x, name)),
        ExprKind::ArrayRepeat { value, count } => expr_mutates_var(value, name) || expr_mutates_var(count, name),
        ExprKind::Match { scrutinee, arms } => {
            expr_mutates_var(scrutinee, name)
                || arms.iter().any(|a| expr_mutates_var(&a.body, name) || a.guard.as_ref().map(|g| expr_mutates_var(g, name)).unwrap_or(false))
        }
        ExprKind::If { cond, then, else_ } => expr_mutates_var(cond, name) || block_may_mutate_var(then, name) || else_.as_ref().map(|x| expr_mutates_var(x, name)).unwrap_or(false),
        ExprKind::Block(b) => block_may_mutate_var(b, name),
        ExprKind::Assign { target, value, .. } => expr_mentions_ident(target, name) || expr_mutates_var(value, name),
        ExprKind::Return(v) => v.as_ref().map(|x| expr_mutates_var(x, name)).unwrap_or(false),
        _ => false,
    }
}

fn stmt_mutates_var(s: &Stmt, name: &str) -> bool {
    match s {
        Stmt::Let { init, .. } => expr_mutates_var(init, name),
        Stmt::Assign { target, value, .. } => expr_mentions_ident(target, name) || expr_mutates_var(value, name),
        Stmt::Expr { expr, .. } => expr_mutates_var(expr, name),
        Stmt::Return { value, .. } => value.as_ref().map(|x| expr_mutates_var(x, name)).unwrap_or(false),
        Stmt::While { cond, body, .. } => expr_mutates_var(cond, name) || block_may_mutate_var(body, name),
        Stmt::For { from, to, iter, body, .. } => {
            expr_mutates_var(from, name)
                || to.as_ref().map(|x| expr_mutates_var(x, name)).unwrap_or(false)
                || iter.as_ref().map(|x| expr_mentions_ident(x, name) || expr_mutates_var(x, name)).unwrap_or(false)
                || block_may_mutate_var(body, name)
        }
        Stmt::Loop { body, .. } => block_may_mutate_var(body, name),
        Stmt::If { cond, then, else_, .. } => {
            expr_mutates_var(cond, name) || block_may_mutate_var(then, name)
                || else_.as_ref().map(|b| block_may_mutate_var(b, name)).unwrap_or(false)
        }
        Stmt::Block { body, .. } => block_may_mutate_var(body, name),
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
    }
}

/// Does the block contain an early `return`? (ensures would run with the fusion cache active)
pub fn block_has_return(b: &Block) -> bool {
    b.iter().any(|st| match st {
        Stmt::Return { .. } => true,
        Stmt::While { body, .. } | Stmt::Loop { body, .. } => block_has_return(body),
        Stmt::For { body, .. } => block_has_return(body),
        Stmt::If { then, else_, .. } => block_has_return(then) || else_.as_ref().map(|b| block_has_return(b)).unwrap_or(false),
        Stmt::Block { body, .. } => block_has_return(body),
        _ => false,
    })
}

/// Does the block read `m[idx]` (or `m.method`) anywhere? Only then is fusing a
/// get in place of a has worth it.
pub fn block_uses_map(b: &Block, mname: &str) -> bool {
    b.iter().any(|st| match st {
        Stmt::Let { init, .. } => expr_uses_map(init, mname),
        Stmt::Assign { target, value, .. } => expr_uses_map(target, mname) || expr_uses_map(value, mname),
        Stmt::Expr { expr, .. } => expr_uses_map(expr, mname),
        Stmt::Return { value, .. } => value.as_ref().map(|x| expr_uses_map(x, mname)).unwrap_or(false),
        Stmt::While { cond, body, .. } => expr_uses_map(cond, mname) || block_uses_map(body, mname),
        Stmt::For { from, to, iter, body, .. } => expr_uses_map(from, mname) || to.as_ref().map(|x| expr_uses_map(x, mname)).unwrap_or(false) || iter.as_ref().map(|x| expr_uses_map(x, mname)).unwrap_or(false) || block_uses_map(body, mname),
        Stmt::Loop { body, .. } => block_uses_map(body, mname),
        Stmt::If { cond, then, else_, .. } => expr_uses_map(cond, mname) || block_uses_map(then, mname) || else_.as_ref().map(|b| block_uses_map(b, mname)).unwrap_or(false),
        Stmt::Block { body, .. } => block_uses_map(body, mname),
        _ => false,
    })
}

fn expr_uses_map(e: &Expr, mname: &str) -> bool {
    match &e.kind {
        ExprKind::Index { base, index } => {
            (matches!(&base.kind, ExprKind::Ident(n) if n == mname)) || expr_uses_map(base, mname) || expr_uses_map(index, mname)
        }
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) | ExprKind::Try { expr: x, .. } => expr_uses_map(x, mname),
        ExprKind::Binary(_, l, r, _) => expr_uses_map(l, mname) || expr_uses_map(r, mname),
        ExprKind::Call { args, .. } => args.iter().any(|a| expr_uses_map(a, mname)),
        ExprKind::MethodCall { recv, args, .. } => expr_uses_map(recv, mname) || args.iter().any(|a| expr_uses_map(a, mname)),
        ExprKind::Field { base, .. } => expr_uses_map(base, mname),
        ExprKind::StructLit { fields, .. } => fields.iter().any(|(_, x)| expr_uses_map(x, mname)),
        ExprKind::ArrayLit(xs) => xs.iter().any(|x| expr_uses_map(x, mname)),
        ExprKind::ArrayRepeat { value, count } => expr_uses_map(value, mname) || expr_uses_map(count, mname),
        ExprKind::Match { scrutinee, arms } => expr_uses_map(scrutinee, mname) || arms.iter().any(|a| expr_uses_map(&a.body, mname)),
        ExprKind::If { cond, then, else_ } => expr_uses_map(cond, mname) || block_uses_map(then, mname) || else_.as_ref().map(|x| expr_uses_map(x, mname)).unwrap_or(false),
        ExprKind::Block(b) => block_uses_map(b, mname),
        ExprKind::Assign { target, value, .. } => expr_uses_map(target, mname) || expr_uses_map(value, mname),
        ExprKind::Return(v) => v.as_ref().map(|x| expr_uses_map(x, mname)).unwrap_or(false),
        _ => false,
    }
}

/// True if `e` is a side-effect-free key expression safe to cache across
/// `if m.has(k) { ... m[k] ... }` (literals, idents, unary, binary, casts).
pub fn expr_is_pure_key(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Ident(_) => true,
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) => expr_is_pure_key(x),
        ExprKind::Binary(_, l, r, _) => expr_is_pure_key(l) && expr_is_pure_key(r),
        _ => false,
    }
}

/// Collect all identifier names referenced in a pure key expression.
pub fn collect_expr_idents<'a>(e: &'a Expr, out: &mut Vec<&'a str>) {
    match &e.kind {
        ExprKind::Ident(n) => {
            if !out.contains(&n.as_str()) {
                out.push(n.as_str());
            }
        }
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) | ExprKind::Try { expr: x, .. } => collect_expr_idents(x, out),
        ExprKind::Binary(_, l, r, _) => {
            collect_expr_idents(l, out);
            collect_expr_idents(r, out);
        }
        _ => {}
    }
}

/// Structural AST equality ignoring source spans (for pure key expressions).
pub fn expr_structurally_eq(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (ExprKind::Int(x), ExprKind::Int(y)) => x == y,
        (ExprKind::Float(x), ExprKind::Float(y)) => x.to_bits() == y.to_bits(),
        (ExprKind::Str(x), ExprKind::Str(y)) => x == y,
        (ExprKind::Bool(x), ExprKind::Bool(y)) => x == y,
        (ExprKind::Unit, ExprKind::Unit) => true,
        (ExprKind::Ident(x), ExprKind::Ident(y)) => x == y,
        (ExprKind::Unary(op1, x), ExprKind::Unary(op2, y)) => op1 == op2 && expr_structurally_eq(x, y),
        (ExprKind::Binary(op1, l1, r1, _), ExprKind::Binary(op2, l2, r2, _)) => {
            op1 == op2 && expr_structurally_eq(l1, l2) && expr_structurally_eq(r1, r2)
        }
        (ExprKind::Cast(x, t1, _), ExprKind::Cast(y, t2, _)) => t1 == t2 && expr_structurally_eq(x, y),
        _ => false,
    }
}

fn pat_binds_any(p: &Pat, names: &[&str]) -> bool {
    match p {
        Pat::Wildcard | Pat::Unit | Pat::Int(_) | Pat::Str(_) | Pat::Bool(_) => false,
        Pat::Ident(n) => names.contains(&n.as_str()),
        Pat::Variant { fields, .. } => match fields {
            PatFields::None => false,
            PatFields::Tuple(ps) => ps.iter().any(|p| pat_binds_any(p, names)),
            PatFields::Named(fs) => fs.iter().any(|(_, p)| pat_binds_any(p, names)),
        },
    }
}

fn expr_shadows_any(e: &Expr, names: &[&str]) -> bool {
    match &e.kind {
        ExprKind::Block(b) => block_shadows_any(b, names),
        ExprKind::If { cond, then, else_ } => {
            expr_shadows_any(cond, names)
                || block_shadows_any(then, names)
                || else_.as_ref().map(|x| expr_shadows_any(x, names)).unwrap_or(false)
        }
        ExprKind::Match { scrutinee, arms } => {
            expr_shadows_any(scrutinee, names)
                || arms.iter().any(|a| {
                    pat_binds_any(&a.pat, names)
                        || a.guard.as_ref().map(|g| expr_shadows_any(g, names)).unwrap_or(false)
                        || expr_shadows_any(&a.body, names)
                })
        }
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) | ExprKind::Try { expr: x, .. } => expr_shadows_any(x, names),
        ExprKind::Binary(_, l, r, _) => expr_shadows_any(l, names) || expr_shadows_any(r, names),
        ExprKind::Call { args, .. } => args.iter().any(|a| expr_shadows_any(a, names)),
        ExprKind::MethodCall { recv, args, .. } => expr_shadows_any(recv, names) || args.iter().any(|a| expr_shadows_any(a, names)),
        ExprKind::Index { base, index } => expr_shadows_any(base, names) || expr_shadows_any(index, names),
        ExprKind::Field { base, .. } => expr_shadows_any(base, names),
        ExprKind::StructLit { fields, .. } => fields.iter().any(|(_, x)| expr_shadows_any(x, names)),
        ExprKind::ArrayLit(xs) => xs.iter().any(|x| expr_shadows_any(x, names)),
        ExprKind::ArrayRepeat { value, count } => expr_shadows_any(value, names) || expr_shadows_any(count, names),
        ExprKind::Assign { target, value, .. } => expr_shadows_any(target, names) || expr_shadows_any(value, names),
        ExprKind::Return(v) => v.as_ref().map(|x| expr_shadows_any(x, names)).unwrap_or(false),
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Ident(_) => false,
        ExprKind::GenericCall { args, .. } | ExprKind::MacroCall { args, .. } => args.iter().any(|a| expr_shadows_any(a, names)),
        ExprKind::GenericStructLit { fields, .. } => fields.iter().any(|(_, x)| expr_shadows_any(x, names)),
        ExprKind::GenericValue { .. } | ExprKind::ThreadSpawn(_) => false,
        ExprKind::Lambda { body, .. } => block_shadows_any(body, names),
    }
}

fn block_shadows_any(b: &Block, names: &[&str]) -> bool {
    if names.is_empty() {
        return false;
    }
    b.iter().any(|st| match st {
        Stmt::Let { name, init, .. } => names.contains(&name.as_str()) || expr_shadows_any(init, names),
        Stmt::For { name, from, to, iter, body, .. } => {
            names.contains(&name.as_str())
                || expr_shadows_any(from, names)
                || to.as_ref().map(|x| expr_shadows_any(x, names)).unwrap_or(false)
                || iter.as_ref().map(|x| expr_shadows_any(x, names)).unwrap_or(false)
                || block_shadows_any(body, names)
        }
        Stmt::Assign { target, value, .. } => expr_shadows_any(target, names) || expr_shadows_any(value, names),
        Stmt::Expr { expr, .. } => expr_shadows_any(expr, names),
        Stmt::Return { value, .. } => value.as_ref().map(|x| expr_shadows_any(x, names)).unwrap_or(false),
        Stmt::While { cond, body, .. } => expr_shadows_any(cond, names) || block_shadows_any(body, names),
        Stmt::Loop { body, .. } | Stmt::Block { body, .. } => block_shadows_any(body, names),
        Stmt::If { cond, then, else_, .. } => {
            expr_shadows_any(cond, names)
                || block_shadows_any(then, names)
                || else_.as_ref().map(|eb| block_shadows_any(eb, names)).unwrap_or(false)
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
    })
}

/// Conservative soundness gate for the has/get fusion. Because containers are
/// shared by reference (aliases!), any operation that could mutate the map
/// through *any* path disqualifies the body. Allowed: reads, assignments to plain
/// identifiers, read-only methods, no user calls, no index/field assignment,
/// no early return (ensures), no mutation or shadowing of any key variable.
pub fn block_unsafe_for_fusion(b: &Block, _mname: &str, key_idents: &[&str]) -> bool {
    if block_has_return(b) {
        return true;
    }
    for kn in key_idents {
        if block_may_mutate_var(b, kn) {
            return true;
        }
    }
    if block_shadows_any(b, key_idents) {
        return true;
    }
    b.iter().any(stmt_unsafe_for_fusion)
}

fn stmt_unsafe_for_fusion(s: &Stmt) -> bool {
    match s {
        Stmt::Let { init, .. } => expr_unsafe_for_fusion(init),
        Stmt::Assign { target, value, .. } => {
            matches!(target.kind, ExprKind::Index { .. } | ExprKind::Field { .. })
                || expr_unsafe_for_fusion(target)
                || expr_unsafe_for_fusion(value)
        }
        Stmt::Expr { expr, .. } => expr_unsafe_for_fusion(expr),
        Stmt::Return { value, .. } => value.as_ref().map(|x| expr_unsafe_for_fusion(x)).unwrap_or(false),
        Stmt::While { cond, body, .. } => expr_unsafe_for_fusion(cond) || body.iter().any(stmt_unsafe_for_fusion),
        Stmt::For { from, to, iter, body, .. } => {
            expr_unsafe_for_fusion(from)
                || to.as_ref().map(|x| expr_unsafe_for_fusion(x)).unwrap_or(false)
                || iter.as_ref().map(|x| expr_unsafe_for_fusion(x)).unwrap_or(false)
                || body.iter().any(stmt_unsafe_for_fusion)
        }
        Stmt::Loop { body, .. } => body.iter().any(stmt_unsafe_for_fusion),
        Stmt::If { cond, then, else_, .. } => {
            expr_unsafe_for_fusion(cond) || then.iter().any(stmt_unsafe_for_fusion)
                || else_.as_ref().map(|b| b.iter().any(stmt_unsafe_for_fusion)).unwrap_or(false)
        }
        Stmt::Block { body, .. } => body.iter().any(stmt_unsafe_for_fusion),
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
    }
}

fn expr_unsafe_for_fusion(e: &Expr) -> bool {
    match &e.kind {
        // Any user call is rejected: it could mutate the map through an alias.
        ExprKind::Call { .. } => true,
        ExprKind::MethodCall { recv, name, args, .. } => {
            if !method_is_read_only(name) {
                return true; // could mutate the map through an alias
            }
            expr_unsafe_for_fusion(recv) || args.iter().any(|a| expr_unsafe_for_fusion(a))
        }
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) => expr_unsafe_for_fusion(x),
        ExprKind::Binary(_, l, r, _) => expr_unsafe_for_fusion(l) || expr_unsafe_for_fusion(r),
        ExprKind::Index { base, index } => expr_unsafe_for_fusion(base) || expr_unsafe_for_fusion(index),
        ExprKind::Field { base, .. } => expr_unsafe_for_fusion(base),
        ExprKind::StructLit { fields, .. } => fields.iter().any(|(_, x)| expr_unsafe_for_fusion(x)),
        ExprKind::ArrayLit(xs) => xs.iter().any(expr_unsafe_for_fusion),
        ExprKind::ArrayRepeat { value, count } => expr_unsafe_for_fusion(value) || expr_unsafe_for_fusion(count),
        ExprKind::Match { scrutinee, arms } => {
            expr_unsafe_for_fusion(scrutinee)
                || arms.iter().any(|a| expr_unsafe_for_fusion(&a.body) || a.guard.as_ref().map(|g| expr_unsafe_for_fusion(g)).unwrap_or(false))
        }
        ExprKind::If { cond, then, else_ } => {
            expr_unsafe_for_fusion(cond) || then.iter().any(stmt_unsafe_for_fusion)
                || else_.as_ref().map(|x| expr_unsafe_for_fusion(x)).unwrap_or(false)
        }
        ExprKind::Block(b) => b.iter().any(stmt_unsafe_for_fusion),
        ExprKind::Assign { target, value, .. } => {
            matches!(target.kind, ExprKind::Index { .. } | ExprKind::Field { .. })
                || expr_unsafe_for_fusion(target) || expr_unsafe_for_fusion(value)
        }
        // A return or `?` in expression position would run ensures with the cache active.
        ExprKind::Return(_) | ExprKind::Try { .. } => true,
        _ => false,
    }
}

/// Address of a Map key argument, matching the key type's storage.
pub fn key_literal(kt: &QT, code: &str) -> String {
    match kt {
        QT::Str => format!("&(QStr){{ {} }}", code),
        QT::Named(_) => format!("&({})", code),
        _ => format!("&(int64_t){{ {} }}", code),
    }
}

/// Conservative: could evaluating this expression call code that mutates
/// state (thus invalidate a borrow taken earlier in the same expression)?
pub fn may_mutate(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Call { .. } | ExprKind::MethodCall { .. } | ExprKind::Assign { .. } | ExprKind::Try { .. } => true,
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) => may_mutate(x),
        ExprKind::Binary(_, l, r, _) => may_mutate(l) || may_mutate(r),
        ExprKind::Index { base, index } => may_mutate(base) || may_mutate(index),
        ExprKind::Field { base, .. } => may_mutate(base),
        ExprKind::StructLit { fields, .. } => fields.iter().any(|(_, x)| may_mutate(x)),
        ExprKind::ArrayLit(xs) => xs.iter().any(may_mutate),
        ExprKind::ArrayRepeat { value, count } => may_mutate(value) || may_mutate(count),
        ExprKind::Match { scrutinee, arms } => {
            may_mutate(scrutinee)
                || arms.iter().any(|a| may_mutate(&a.body) || a.guard.as_ref().map(may_mutate).unwrap_or(false))
        }
        ExprKind::If { cond, then, else_ } => {
            may_mutate(cond)
                || then.iter().any(stmt_may_mutate)
                || else_.as_ref().map(|x| may_mutate(x)).unwrap_or(false)
        }
        ExprKind::Block(b) => b.iter().any(stmt_may_mutate),
        _ => false,
    }
}

/// Does evaluating `e` contain an assignment whose target is rooted at `name`
/// (`name = ..`, `name.f = ..`, `name[i] = ..`, compound forms included)?
/// Looks through nested blocks, branches and statements.
pub fn expr_reassigns_var(e: &Expr, name: &str) -> bool {
    fn root(e: &Expr) -> Option<&str> {
        match &e.kind {
            ExprKind::Ident(n) => Some(n.as_str()),
            ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => root(base),
            ExprKind::Cast(x, _, _) => root(x),
            _ => None,
        }
    }
    let r = |x: &Expr| expr_reassigns_var(x, name);
    match &e.kind {
        ExprKind::Assign { target, value, .. } => root(target) == Some(name) || r(target) || r(value),
        ExprKind::Unary(_, x) | ExprKind::Cast(x, _, _) | ExprKind::Try { expr: x, .. } => r(x),
        ExprKind::Binary(_, l, rr, _) => r(l) || r(rr),
        ExprKind::Call { args, .. } => args.iter().any(r),
        ExprKind::MethodCall { recv, args, .. } => r(recv) || args.iter().any(r),
        ExprKind::Index { base, index } => r(base) || r(index),
        ExprKind::Field { base, .. } => r(base),
        ExprKind::StructLit { fields, .. } => fields.iter().any(|(_, x)| r(x)),
        ExprKind::ArrayLit(xs) => xs.iter().any(r),
        ExprKind::ArrayRepeat { value, count } => r(value) || r(count),
        ExprKind::Match { scrutinee, arms } => {
            r(scrutinee) || arms.iter().any(|a| r(&a.body) || a.guard.as_ref().map(r).unwrap_or(false))
        }
        ExprKind::If { cond, then, else_ } => r(cond) || stmts_reassign_var(then, name) || else_.as_ref().map(|x| r(x)).unwrap_or(false),
        ExprKind::Block(b) => stmts_reassign_var(b, name),
        ExprKind::Return(v) => v.as_ref().map(|x| r(x)).unwrap_or(false),
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Unit | ExprKind::Ident(_) => false,
        ExprKind::GenericCall { args, .. } | ExprKind::MacroCall { args, .. } => args.iter().any(r),
        ExprKind::GenericStructLit { fields, .. } => fields.iter().any(|(_, x)| r(x)),
        ExprKind::GenericValue { .. } | ExprKind::ThreadSpawn(_) => false,
        ExprKind::Lambda { body, .. } => stmts_reassign_var(body, name),
    }
}

fn stmts_reassign_var(b: &Block, name: &str) -> bool {
    b.iter().any(|s| stmt_reassigns_var(s, name))
}

fn stmt_reassigns_var(s: &Stmt, name: &str) -> bool {
    let r = |x: &Expr| expr_reassigns_var(x, name);
    match s {
        Stmt::Let { init, .. } => r(init),
        Stmt::Assign { target, value, .. } => {
            fn root(e: &Expr) -> Option<&str> {
                match &e.kind {
                    ExprKind::Ident(n) => Some(n.as_str()),
                    ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => root(base),
                    ExprKind::Cast(x, _, _) => root(x),
                    _ => None,
                }
            }
            root(target) == Some(name) || r(target) || r(value)
        }
        Stmt::Expr { expr, .. } => r(expr),
        Stmt::Return { value, .. } => value.as_ref().map(r).unwrap_or(false),
        Stmt::While { cond, body, .. } => r(cond) || stmts_reassign_var(body, name),
        Stmt::For { from, to, iter, body, .. } => {
            r(from) || to.as_ref().map(r).unwrap_or(false) || iter.as_ref().map(r).unwrap_or(false) || stmts_reassign_var(body, name)
        }
        Stmt::Loop { body, .. } | Stmt::Block { body, .. } => stmts_reassign_var(body, name),
        Stmt::If { cond, then, else_, .. } => {
            r(cond) || stmts_reassign_var(then, name) || else_.as_ref().map(|b| stmts_reassign_var(b, name)).unwrap_or(false)
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
    }
}

fn stmt_may_mutate(s: &Stmt) -> bool {
    match s {
        Stmt::Let { init, .. } => may_mutate(init),
        // An assignment always mutates state, whatever its right-hand side is.
        Stmt::Assign { .. } => true,
        Stmt::Expr { expr, .. } => may_mutate(expr),
        Stmt::Return { value, .. } => value.as_ref().map(may_mutate).unwrap_or(false),
        Stmt::While { cond, body, .. } => may_mutate(cond) || body.iter().any(stmt_may_mutate),
        Stmt::For { from, to, iter, body, .. } => {
            may_mutate(from)
                || to.as_ref().map(may_mutate).unwrap_or(false)
                || iter.as_ref().map(may_mutate).unwrap_or(false)
                || body.iter().any(stmt_may_mutate)
        }
        Stmt::Loop { body, .. } => body.iter().any(stmt_may_mutate),
        Stmt::If { cond, then, else_, .. } => {
            may_mutate(cond) || then.iter().any(stmt_may_mutate) || else_.as_ref().map(|b| b.iter().any(stmt_may_mutate)).unwrap_or(false)
        }
        Stmt::Block { body, .. } => body.iter().any(stmt_may_mutate),
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
    }
}

pub fn c_escape(bytes: &[u8]) -> String {
    let mut o = String::new();
    for &b in bytes {
        match b {
            b'\\' => o.push_str("\\\\"),
            b'"' => o.push_str("\\\""),
            b'\n' => o.push_str("\\n"),
            b'\r' => o.push_str("\\r"),
            b'\t' => o.push_str("\\t"),
            b'?' => o.push_str("\\?"),
            0x20..=0x7e => o.push(b as char),
            _ => o.push_str(&format!("\\{:03o}", b)),
        }
    }
    o
}

pub const PROLOGUE: &str = r#"
#include <math.h>
#ifndef Q_OVERFLOW_BUILTINS /* overridable with -DQ_OVERFLOW_BUILTINS=0 to test the portable path */
#if defined(__GNUC__) || defined(__clang__)
#define Q_OVERFLOW_BUILTINS 1
#else
#define Q_OVERFLOW_BUILTINS 0
#endif
#endif
static inline int64_t q_add_i(int64_t a, int64_t b, int64_t line) {
#if Q_OVERFLOW_BUILTINS
    /* Constant +/-1 is the common loop step: a direct compare avoids the
       overflow builtin and keeps GCC from pessimizing tight loops. */
    if (__builtin_constant_p(b) && b == 1) {
        if (QUILL_UNLIKELY(a == INT64_MAX)) q_panic_arith("integer overflow", line);
        return a + 1;
    }
    if (__builtin_constant_p(b) && b == -1) {
        if (QUILL_UNLIKELY(a == INT64_MIN)) q_panic_arith("integer overflow", line);
        return a - 1;
    }
    int64_t r;
    if (QUILL_UNLIKELY(__builtin_add_overflow(a, b, &r))) q_panic_arith("integer overflow", line);
    return r;
#else
    if (QUILL_UNLIKELY((b > 0 && a > INT64_MAX - b) || (b < 0 && a < INT64_MIN - b))) q_panic_arith("integer overflow", line);
    return a + b;
#endif
}
static inline int64_t q_sub_i(int64_t a, int64_t b, int64_t line) {
#if Q_OVERFLOW_BUILTINS
    if (__builtin_constant_p(b) && b == 1) {
        if (QUILL_UNLIKELY(a == INT64_MIN)) q_panic_arith("integer overflow", line);
        return a - 1;
    }
    if (__builtin_constant_p(b) && b == -1) {
        if (QUILL_UNLIKELY(a == INT64_MAX)) q_panic_arith("integer overflow", line);
        return a + 1;
    }
    int64_t r;
    if (QUILL_UNLIKELY(__builtin_sub_overflow(a, b, &r))) q_panic_arith("integer overflow", line);
    return r;
#else
    if (QUILL_UNLIKELY((b < 0 && a > INT64_MAX + b) || (b > 0 && a < INT64_MIN + b))) q_panic_arith("integer overflow", line);
    return a - b;
#endif
}
static inline int64_t q_mul_i(int64_t a, int64_t b, int64_t line) {
#if Q_OVERFLOW_BUILTINS
    int64_t r;
    if (QUILL_UNLIKELY(__builtin_mul_overflow(a, b, &r))) q_panic_arith("integer overflow", line);
    return r;
#else
    if (QUILL_UNLIKELY(a > 0 ? (b > 0 ? a > INT64_MAX / b : b < INT64_MIN / a)
                             : (b > 0 ? a < INT64_MIN / b : a != 0 && b < INT64_MAX / a)))
        q_panic_arith("integer overflow", line);
    return a * b;
#endif
}
static inline int64_t q_neg_i(int64_t x, int64_t line) { if (QUILL_UNLIKELY(x == INT64_MIN)) q_panic_arith("integer overflow", line); return -x; }
static inline int64_t q_abs_i(int64_t x, int64_t line) { return x < 0 ? q_neg_i(x, line) : x; }
static inline int64_t q_wrapping_add_i(int64_t a, int64_t b) {
#if Q_OVERFLOW_BUILTINS
    int64_t r; (void)__builtin_add_overflow(a, b, &r); return r;
#else
    return (int64_t)((uint64_t)a + (uint64_t)b);
#endif
}
static inline int64_t q_wrapping_sub_i(int64_t a, int64_t b) {
#if Q_OVERFLOW_BUILTINS
    int64_t r; (void)__builtin_sub_overflow(a, b, &r); return r;
#else
    return (int64_t)((uint64_t)a - (uint64_t)b);
#endif
}
static inline int64_t q_wrapping_mul_i(int64_t a, int64_t b) {
#if Q_OVERFLOW_BUILTINS
    int64_t r; (void)__builtin_mul_overflow(a, b, &r); return r;
#else
    return (int64_t)((uint64_t)a * (uint64_t)b);
#endif
}
static inline int64_t q_saturating_add_i(int64_t a, int64_t b) {
#if Q_OVERFLOW_BUILTINS
    int64_t r; if (__builtin_add_overflow(a, b, &r)) return a > 0 ? INT64_MAX : INT64_MIN; return r;
#else
    if (b > 0 && a > INT64_MAX - b) return INT64_MAX;
    if (b < 0 && a < INT64_MIN - b) return INT64_MIN;
    return a + b;
#endif
}
static inline int64_t q_saturating_sub_i(int64_t a, int64_t b) {
#if Q_OVERFLOW_BUILTINS
    int64_t r; if (__builtin_sub_overflow(a, b, &r)) return b > 0 ? INT64_MIN : INT64_MAX; return r;
#else
    if (b < 0 && a > INT64_MAX + b) return INT64_MAX;
    if (b > 0 && a < INT64_MIN + b) return INT64_MIN;
    return a - b;
#endif
}
static inline int64_t q_saturating_mul_i(int64_t a, int64_t b) {
#if Q_OVERFLOW_BUILTINS
    int64_t r;
    if (__builtin_mul_overflow(a, b, &r)) return ((a > 0) == (b > 0)) ? INT64_MAX : INT64_MIN;
    return r;
#else
    if (a > 0 ? (b > 0 ? a > INT64_MAX / b : b < INT64_MIN / a)
              : (b > 0 ? a < INT64_MIN / b : a != 0 && b < INT64_MAX / a))
        return ((a > 0) == (b > 0)) ? INT64_MAX : INT64_MIN;
    return a * b;
#endif
}
static inline double q_abs_f(double x) { return x < 0 ? -x : x; }
static inline int64_t q_min_i(int64_t a, int64_t b) { return a < b ? a : b; }
static inline int64_t q_max_i(int64_t a, int64_t b) { return a > b ? a : b; }
static inline double q_min_f(double a, double b) { return a < b ? a : b; }
static inline double q_max_f(double a, double b) { return a > b ? a : b; }
static inline int64_t q_parse_int(QStr s) { bool ok; int64_t v = q_str_to_int(s, &ok); if (!ok) q_panic_c("invalid integer", 0); return v; }
static inline double q_parse_float(QStr s) { bool ok; double v = q_str_to_float(s, &ok); if (!ok) q_panic_c("invalid float", 0); return v; }
static inline QStr q_read_file_p(QStr p) { bool ok; QStr s = q_read_file(p, &ok); if (!ok) q_panic_c("cannot read file", 0); return s; }
/* `line` is the Quill source line, passed by the codegen: __LINE__ here would
   always be this prologue line after inlining. */
static inline int64_t q_div_i(int64_t a, int64_t b, int64_t line) { if (QUILL_UNLIKELY(!b)) q_panic_arith("division by zero", line); if (QUILL_UNLIKELY(a == INT64_MIN && b == -1)) q_panic_arith("integer overflow", line); return a / b; }
static inline int64_t q_rem_i(int64_t a, int64_t b, int64_t line) { if (QUILL_UNLIKELY(!b)) q_panic_arith("division by zero", line); if (QUILL_UNLIKELY(a == INT64_MIN && b == -1)) q_panic_arith("integer overflow", line); return a % b; }
static inline int64_t q_f2i(double x, int64_t line) { if (QUILL_UNLIKELY(!(x >= -9223372036854775808.0 && x < 9223372036854775808.0))) q_panic_arith("float-to-int conversion out of range", line); return (int64_t)x; }
static int qcmp_i64(const void *a, const void *b) { int64_t x = *(const int64_t *)a, y = *(const int64_t *)b; return (x > y) - (x < y); }
static int qcmp_f64(const void *a, const void *b) { double x = *(const double *)a, y = *(const double *)b; return (x > y) - (x < y); }
static int qcmp_str(const void *a, const void *b) { return (int)q_str_cmp(*(const QStr *)a, *(const QStr *)b); }
static inline uint64_t q_hash_unhashable(void) { q_panic_c("this type is not hashable", 0); return 0; }
"#;

/// Unit tests for the temporary-lifetime invariants (Phase 10B M0).
/// See docs/QUILL_PHASE10B_M0_REPORT.md for the invariant table.
#[cfg(test)]
mod lifetime_tests {
    use super::*;

    fn last_let_init(src: &str) -> Expr {
        let prog = crate::lex_and_parse(src, "t.quill").expect("parse");
        let body = prog.fns[0].body.clone().expect("body");
        for st in body.into_iter().rev() {
            if let Stmt::Let { init, .. } = st {
                return init;
            }
        }
        panic!("no let");
    }

    fn gen_with_temps(n: usize) -> Gen {
        let mut g = Gen::new();
        for _ in 0..n {
            g.new_temp(QT::Str, "q_str_new(\"x\", 1)");
        }
        g
    }

    #[test]
    fn emit_temp_releases_is_non_destructive_and_newest_first() {
        let mut g = gen_with_temps(3);
        let names: Vec<String> = g.temps.iter().map(|t| t.cname.clone()).collect();
        g.out.clear();
        g.emit_temp_releases_since(0);
        assert_eq!(g.temps.len(), 3, "early-exit release must not drain the compile-time list");
        assert!(g.temps.iter().all(|t| !t.released && !t.moved));
        let p: Vec<usize> = names.iter().map(|n| g.out.find(&format!("q_str_release({})", n)).expect("released")).collect();
        assert!(p[2] < p[1] && p[1] < p[0], "newest temp must be released first");
        // The fall-through path still releases everything exactly once.
        g.out.clear();
        g.flush_temps_since(0);
        for n in &names {
            assert_eq!(g.out.matches(&format!("q_str_release({})", n)).count(), 1);
        }
    }

    #[test]
    fn emit_temp_releases_respects_mark_and_moved() {
        let mut g = gen_with_temps(3);
        g.temps[2].moved = true;
        let c0 = g.temps[0].cname.clone();
        let c1 = g.temps[1].cname.clone();
        let c2 = g.temps[2].cname.clone();
        g.out.clear();
        g.emit_temp_releases_since(1);
        assert!(!g.out.contains(&format!("q_str_release({})", c0)), "below mark belongs to the outer expression");
        assert!(g.out.contains(&format!("q_str_release({})", c1)));
        assert!(!g.out.contains(&format!("q_str_release({})", c2)), "moved temp has a new owner");
    }

    #[test]
    fn flush_since_leaves_outer_temps_untouched() {
        let mut g = gen_with_temps(2);
        let outer = g.temps[0].cname.clone();
        let inner = g.temps[1].cname.clone();
        g.out.clear();
        g.flush_temps_since(1);
        assert_eq!(g.temps.len(), 1);
        assert_eq!(g.temps[0].cname, outer);
        assert!(g.out.contains(&format!("q_str_release({})", inner)));
        assert!(!g.out.contains(&format!("q_str_release({})", outer)));
    }

    #[test]
    fn discard_since_emits_nothing() {
        let mut g = gen_with_temps(2);
        g.out.clear();
        g.discard_temps_since(1);
        assert_eq!(g.temps.len(), 1);
        assert!(g.out.is_empty());
        g.discard_temps_since(99); // out-of-range mark is a no-op, never a panic
        assert_eq!(g.temps.len(), 1);
    }

    #[test]
    fn stmt_assign_always_counts_as_mutation() {
        let e = last_let_init("fn f() { var s = \"a\"; let n = { s = \"b\"; 1 }; }");
        assert!(may_mutate(&e), "an assignment mutates regardless of its right-hand side");
    }

    #[test]
    fn mentions_ident_inspects_then_block() {
        let e = last_let_init("fn f() { let n = if c { s.len() } else { 0 }; }");
        assert!(expr_mentions_ident(&e, "s"), "then-block mention must be seen");
        assert!(!expr_mentions_ident(&e, "zzz"));
        let b = last_let_init("fn f() { let n = { let k = s.len(); k }; }");
        assert!(expr_mentions_ident(&b, "s"));
    }

    #[test]
    fn reassign_detection_sees_through_blocks_and_fields() {
        let e = last_let_init("fn f() { let n = { s = \"x\"; 1 }; }");
        assert!(expr_reassigns_var(&e, "s"));
        assert!(!expr_reassigns_var(&e, "t"));
        let f = last_let_init("fn f() { let n = { p.name = \"x\"; 1 }; }");
        assert!(expr_reassigns_var(&f, "p"));
        let g = last_let_init("fn f() { let n = if c { a[0] = 1; 2 } else { 3 }; }");
        assert!(expr_reassigns_var(&g, "a"));
        let h = last_let_init("fn f() { let n = g(s.len(), 2); }");
        assert!(!expr_reassigns_var(&h, "s"), "a read is not a reassignment");
    }
}

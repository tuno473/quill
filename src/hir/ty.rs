//! Canonical interned type representation (`TyInterner`) for Quill's Typed HIR.
//!
//! Design properties:
//! - Zero `unsafe` code, zero external dependencies.
//! - Types are stored in an append-only `Arena<TyId, TyKind>` owned by `HirProgram`.
//! - `TyKind` carries no `Span` values, so equality is strictly span-independent.
//! - Nested types reference children by dense `TyId(u32)` handles, so `Hash`/`Eq`
//!   are O(1) (or O(arity) for `Fn` / generic instantiations) and `Drop` is O(1)
//!   stack depth even for deeply nested types.
//! - Distinct nominal structs/enums carry distinct `StructId`/`EnumId` values,
//!   so structurally identical nominal types are never collapsed.
//! - Quill has no surface `&T`/`&mut T` reference types. Reference-counted
//!   runtime values (`Str`, `Array`, `Map`, `Json`) and owned aggregate values
//!   (`Struct`, `Enum`, `Option`, `Result`, `GenericStruct`, `GenericEnum`) are
//!   classified via `TyInterner::is_ref` and `TyInterner::is_owned`.
//! - `TyId` values are scoped to a single `TyInterner` / `HirProgram` instance
//!   and are never guaranteed to be stable across compiler sessions.

use super::{Arena, ArenaId, EnumId, InferVarId, StructId, TyId};
use std::collections::HashMap;
use std::mem;

/// Canonical structural/nominal type node stored inside `TyInterner`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TyKind {
    Int,
    Float,
    Bool,
    Str,
    Unit,
    Json,
    Array(TyId),
    Map(TyId, TyId),
    Option(TyId),
    Result(TyId, TyId),
    Struct(StructId),
    Enum(EnumId),
    /// Reserved for function values / Phase 11 closures.
    #[allow(dead_code)]
    Fn { params: Vec<TyId>, ret: TyId },
    /// Reserved for Phase 11 user-defined generic structs.
    #[allow(dead_code)]
    GenericStruct { id: StructId, args: Vec<TyId> },
    /// Reserved for Phase 11 user-defined generic enums.
    #[allow(dead_code)]
    GenericEnum { id: EnumId, args: Vec<TyId> },
    /// Diverging type (`return`, `break`, `continue`, `panic`).
    #[allow(dead_code)]
    Never,
    /// Reserved for Phase 11 user generic type parameters (unused in Phase 10B).
    #[allow(dead_code)]
    Param(u32),
    /// Exists only during Pass 3 bidirectional checking; forbidden after zonk.
    #[allow(dead_code)]
    Infer(InferVarId),
    /// Poison type for error recovery during checking; never reaches codegen.
    Error,
}

impl TyKind {
    /// Invoke `f` for every direct child `TyId` referenced by this type node.
    pub fn visit_children(&self, mut f: impl FnMut(TyId)) {
        match self {
            TyKind::Int
            | TyKind::Float
            | TyKind::Bool
            | TyKind::Str
            | TyKind::Unit
            | TyKind::Json
            | TyKind::Struct(_)
            | TyKind::Enum(_)
            | TyKind::Never
            | TyKind::Param(_)
            | TyKind::Infer(_)
            | TyKind::Error => {}
            TyKind::Array(t) | TyKind::Option(t) => f(*t),
            TyKind::Map(a, b) | TyKind::Result(a, b) => {
                f(*a);
                f(*b);
            }
            TyKind::Fn { params, ret } => {
                for p in params {
                    f(*p);
                }
                f(*ret);
            }
            TyKind::GenericStruct { args, .. } | TyKind::GenericEnum { args, .. } => {
                for a in args {
                    f(*a);
                }
            }
        }
    }
}

/// Telemetry collected by `TyInterner` for diagnostics and performance analysis.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct InternerStats {
    pub lookups: u64,
    pub hits: u64,
    pub misses: u64,
}

/// Per-`TyId` transitive bitflags maintained in `O(arity)` during interning.
/// Lets Pass 3 `zonk` and `verify_hir` check concreteness in `O(1)`.
pub const TY_FLAG_HAS_INFER: u8 = 1 << 0;
pub const TY_FLAG_HAS_ERROR: u8 = 1 << 1;
pub const TY_FLAG_HAS_PARAM: u8 = 1 << 2;
pub const TY_FLAG_HAS_NEVER: u8 = 1 << 3;

/// Hard character cap for `TyInterner::format_ty` to avoid exponential DAG unfolding.
pub const FORMAT_MAX_CHARS: usize = 65_536;

/// Canonical per-program type interner.
///
/// Primitive and sentinel types are pre-interned at construction into fixed
/// fields (`int`, `float`, `bool_`, `str_`, `unit`, `json`, `never`, `error`).
pub struct TyInterner {
    arena: Arena<TyId, TyKind>,
    /// Parallel transitive flags indexed by `TyId::index()`.
    flags: Vec<u8>,
    map: HashMap<TyKind, TyId>,
    stats: InternerStats,
    pub int: TyId,
    pub float: TyId,
    pub bool_: TyId,
    pub str_: TyId,
    pub unit: TyId,
    pub json: TyId,
    pub never: TyId,
    pub error: TyId,
}

impl Default for TyInterner {
    fn default() -> Self {
        Self::new()
    }
}

impl TyInterner {
    pub fn new() -> Self {
        let mut arena = Arena::new();
        let mut flags = Vec::new();
        let mut map = HashMap::new();
        let mut pre = |kind: TyKind, f: u8| -> TyId {
            let id = arena.alloc(kind.clone());
            flags.push(f);
            map.insert(kind, id);
            id
        };
        let int = pre(TyKind::Int, 0);
        let float = pre(TyKind::Float, 0);
        let bool_ = pre(TyKind::Bool, 0);
        let str_ = pre(TyKind::Str, 0);
        let unit = pre(TyKind::Unit, 0);
        let json = pre(TyKind::Json, 0);
        let never = pre(TyKind::Never, TY_FLAG_HAS_NEVER);
        let error = pre(TyKind::Error, TY_FLAG_HAS_ERROR);
        TyInterner {
            arena,
            flags,
            map,
            stats: InternerStats::default(),
            int,
            float,
            bool_,
            str_,
            unit,
            json,
            never,
            error,
        }
    }

    fn compute_flags(&self, kind: &TyKind) -> u8 {
        let mut f = match kind {
            TyKind::Infer(_) => TY_FLAG_HAS_INFER,
            TyKind::Error => TY_FLAG_HAS_ERROR,
            TyKind::Param(_) => TY_FLAG_HAS_PARAM,
            TyKind::Never => TY_FLAG_HAS_NEVER,
            _ => 0,
        };
        kind.visit_children(|child| {
            f |= self.flags[child.index()];
        });
        f
    }

    /// Intern `kind` and return its canonical `TyId`.
    ///
    /// Normalizes empty-arg `GenericStruct` / `GenericEnum` to `Struct` / `Enum`.
    /// All child `TyId`s must already belong to this interner.
    pub fn intern(&mut self, kind: TyKind) -> TyId {
        let kind = match kind {
            TyKind::GenericStruct { id, args } if args.is_empty() => TyKind::Struct(id),
            TyKind::GenericEnum { id, args } if args.is_empty() => TyKind::Enum(id),
            other => other,
        };
        kind.visit_children(|child| {
            assert!(
                self.arena.contains(child),
                "TyInterner::intern called with out-of-bounds child TyId {:?}",
                child
            );
        });
        self.stats.lookups += 1;
        if let Some(&existing) = self.map.get(&kind) {
            self.stats.hits += 1;
            return existing;
        }
        self.stats.misses += 1;
        let f = self.compute_flags(&kind);
        let id = self.arena.alloc(kind.clone());
        self.flags.push(f);
        self.map.insert(kind, id);
        id
    }

    /// Transitive `TyKind::Infer` flag in O(1).
    pub fn has_infer(&self, id: TyId) -> bool {
        (self.flags[id.index()] & TY_FLAG_HAS_INFER) != 0
    }

    /// Transitive `TyKind::Error` flag in O(1).
    pub fn has_error(&self, id: TyId) -> bool {
        (self.flags[id.index()] & TY_FLAG_HAS_ERROR) != 0
    }

    /// Transitive `TyKind::Param` flag in O(1).
    pub fn has_param(&self, id: TyId) -> bool {
        (self.flags[id.index()] & TY_FLAG_HAS_PARAM) != 0
    }

    /// Transitive `TyKind::Never` flag in O(1).
    pub fn has_never(&self, id: TyId) -> bool {
        (self.flags[id.index()] & TY_FLAG_HAS_NEVER) != 0
    }

    pub fn intern_array(&mut self, elem: TyId) -> TyId {
        self.intern(TyKind::Array(elem))
    }

    pub fn intern_map(&mut self, key: TyId, val: TyId) -> TyId {
        self.intern(TyKind::Map(key, val))
    }

    pub fn intern_option(&mut self, inner: TyId) -> TyId {
        self.intern(TyKind::Option(inner))
    }

    pub fn intern_result(&mut self, ok: TyId, err: TyId) -> TyId {
        self.intern(TyKind::Result(ok, err))
    }

    pub fn intern_struct(&mut self, id: StructId) -> TyId {
        self.intern(TyKind::Struct(id))
    }

    pub fn intern_enum(&mut self, id: EnumId) -> TyId {
        self.intern(TyKind::Enum(id))
    }

    #[allow(dead_code)]
    pub fn intern_fn(&mut self, params: Vec<TyId>, ret: TyId) -> TyId {
        self.intern(TyKind::Fn { params, ret })
    }

    #[allow(dead_code)]
    pub fn intern_param(&mut self, idx: u32) -> TyId {
        self.intern(TyKind::Param(idx))
    }

    #[allow(dead_code)]
    pub fn intern_infer(&mut self, var: InferVarId) -> TyId {
        self.intern(TyKind::Infer(var))
    }

    /// Normalize empty generic argument lists to `TyKind::Struct(id)`.
    #[allow(dead_code)]
    pub fn intern_generic_struct(&mut self, id: StructId, args: Vec<TyId>) -> TyId {
        if args.is_empty() {
            self.intern_struct(id)
        } else {
            self.intern(TyKind::GenericStruct { id, args })
        }
    }

    /// Normalize empty generic argument lists to `TyKind::Enum(id)`.
    #[allow(dead_code)]
    pub fn intern_generic_enum(&mut self, id: EnumId, args: Vec<TyId>) -> TyId {
        if args.is_empty() {
            self.intern_enum(id)
        } else {
            self.intern(TyKind::GenericEnum { id, args })
        }
    }

    pub fn get(&self, id: TyId) -> &TyKind {
        &self.arena[id]
    }

    #[allow(dead_code)]
    pub fn try_get(&self, id: TyId) -> Option<&TyKind> {
        self.arena.get(id)
    }

    pub fn contains(&self, id: TyId) -> bool {
        self.arena.contains(id)
    }

    pub fn len(&self) -> usize {
        self.arena.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.arena.is_empty()
    }

    #[allow(dead_code)]
    pub fn iter(&self) -> impl Iterator<Item = (TyId, &TyKind)> {
        self.arena.iter()
    }

    pub fn stats(&self) -> InternerStats {
        self.stats
    }

    /// Approximate heap bytes owned by the interner (arena + flags + dedup map).
    pub fn approx_heap_bytes(&self) -> usize {
        let mut bytes = self.arena.approx_heap_bytes();
        bytes += self.flags.capacity() * mem::size_of::<u8>();
        bytes += self.map.capacity() * (mem::size_of::<TyKind>() + mem::size_of::<TyId>() + 1);
        for (_, kind) in self.arena.iter() {
            match kind {
                TyKind::Fn { params, .. } => {
                    bytes += params.capacity() * mem::size_of::<TyId>();
                }
                TyKind::GenericStruct { args, .. } | TyKind::GenericEnum { args, .. } => {
                    bytes += args.capacity() * mem::size_of::<TyId>();
                }
                _ => {}
            }
        }
        bytes
    }

    /// True if `id` is a heap-allocated reference-counted runtime handle.
    #[allow(dead_code)]
    pub fn is_ref(&self, id: TyId) -> bool {
        matches!(
            self.get(id),
            TyKind::Str | TyKind::Array(_) | TyKind::Map(_, _) | TyKind::Json
        )
    }

    /// True if values of type `id` require retain/release ownership management
    /// (RC handles, structs, enums, `Option`, `Result`, and generic ADTs).
    #[allow(dead_code)]
    pub fn is_owned(&self, id: TyId) -> bool {
        matches!(
            self.get(id),
            TyKind::Str
                | TyKind::Array(_)
                | TyKind::Map(_, _)
                | TyKind::Json
                | TyKind::Struct(_)
                | TyKind::Enum(_)
                | TyKind::Option(_)
                | TyKind::Result(_, _)
                | TyKind::GenericStruct { .. }
                | TyKind::GenericEnum { .. }
        )
    }

    /// Check internal invariants of the interner:
    /// - `arena` and `map` have identical lengths and form an exact bijection.
    /// - All child `TyId`s are in bounds.
    /// - All `StructId` / `EnumId` references are `< struct_count` / `< enum_count`.
    /// - All pre-interned constant fields map to their expected `TyKind`.
    pub fn verify_invariants(&self, struct_count: usize, enum_count: usize) -> Result<(), Vec<String>> {
        let mut errs = Vec::new();
        if self.map.len() != self.arena.len() {
            errs.push(format!(
                "TyInterner bijection broken: map.len()={} != arena.len()={}",
                self.map.len(),
                self.arena.len()
            ));
        }
        if self.flags.len() != self.arena.len() {
            errs.push(format!(
                "TyInterner flags len mismatch: flags.len()={} != arena.len()={}",
                self.flags.len(),
                self.arena.len()
            ));
        }
        let check_pre = |id: TyId, expected: &TyKind, name: &str, errs: &mut Vec<String>| {
            match self.arena.get(id) {
                Some(actual) if actual == expected => {}
                other => errs.push(format!(
                    "TyInterner pre-interned `{}` ({:?}) has unexpected kind {:?}",
                    name, id, other
                )),
            }
        };
        check_pre(self.int, &TyKind::Int, "int", &mut errs);
        check_pre(self.float, &TyKind::Float, "float", &mut errs);
        check_pre(self.bool_, &TyKind::Bool, "bool", &mut errs);
        check_pre(self.str_, &TyKind::Str, "str", &mut errs);
        check_pre(self.unit, &TyKind::Unit, "unit", &mut errs);
        check_pre(self.json, &TyKind::Json, "json", &mut errs);
        check_pre(self.never, &TyKind::Never, "never", &mut errs);
        check_pre(self.error, &TyKind::Error, "error", &mut errs);

        for (id, kind) in self.arena.iter() {
            match self.map.get(kind) {
                Some(&mapped) if mapped == id => {}
                other => errs.push(format!(
                    "TyInterner map mismatch for {:?} ({:?}): got {:?}",
                    id, kind, other
                )),
            }
            kind.visit_children(|child| {
                if !self.arena.contains(child) {
                    errs.push(format!(
                        "TyInterner child {:?} in {:?} is out of bounds (len={})",
                        child,
                        id,
                        self.arena.len()
                    ));
                } else if child.index() >= id.index() {
                    errs.push(format!(
                        "TyInterner DAG order violated: {:?} references non-earlier child {:?}",
                        id, child
                    ));
                }
            });
            if id.index() < self.flags.len() {
                let mut expected_f = match kind {
                    TyKind::Infer(_) => TY_FLAG_HAS_INFER,
                    TyKind::Error => TY_FLAG_HAS_ERROR,
                    TyKind::Param(_) => TY_FLAG_HAS_PARAM,
                    TyKind::Never => TY_FLAG_HAS_NEVER,
                    _ => 0,
                };
                kind.visit_children(|child| {
                    if child.index() < self.flags.len() {
                        expected_f |= self.flags[child.index()];
                    }
                });
                if self.flags[id.index()] != expected_f {
                    errs.push(format!(
                        "TyInterner {:?} flags mismatch: stored={} expected={}",
                        id,
                        self.flags[id.index()],
                        expected_f
                    ));
                }
            }
            match kind {
                TyKind::Struct(sid) => {
                    if sid.0 as usize >= struct_count {
                        errs.push(format!(
                            "TyInterner {:?} references out-of-bounds {:?} (struct_count={})",
                            id, sid, struct_count
                        ));
                    }
                }
                TyKind::GenericStruct { id: sid, args } => {
                    if args.is_empty() {
                        errs.push(format!("TyInterner {:?} has uncanonicalized empty GenericStruct args", id));
                    }
                    if sid.0 as usize >= struct_count {
                        errs.push(format!(
                            "TyInterner {:?} references out-of-bounds {:?} (struct_count={})",
                            id, sid, struct_count
                        ));
                    }
                }
                TyKind::Enum(eid) => {
                    if eid.0 as usize >= enum_count {
                        errs.push(format!(
                            "TyInterner {:?} references out-of-bounds {:?} (enum_count={})",
                            id, eid, enum_count
                        ));
                    }
                }
                TyKind::GenericEnum { id: eid, args } => {
                    if args.is_empty() {
                        errs.push(format!("TyInterner {:?} has uncanonicalized empty GenericEnum args", id));
                    }
                    if eid.0 as usize >= enum_count {
                        errs.push(format!(
                            "TyInterner {:?} references out-of-bounds {:?} (enum_count={})",
                            id, eid, enum_count
                        ));
                    }
                }
                _ => {}
            }
        }
        if errs.is_empty() { Ok(()) } else { Err(errs) }
    }

    /// Deterministic iterative formatter (O(1) call stack depth on deeply nested types).
    pub fn format_ty(
        &self,
        id: TyId,
        fmt_struct: impl Fn(StructId) -> String,
        fmt_enum: impl Fn(EnumId) -> String,
    ) -> String {
        enum Frame {
            Visit(TyId),
            Emit(&'static str),
            EmitOwned(String),
        }
        let mut out = String::new();
        let mut stack = vec![Frame::Visit(id)];
        while let Some(frame) = stack.pop() {
            if out.len() >= FORMAT_MAX_CHARS {
                out.push_str("...");
                break;
            }
            match frame {
                Frame::Emit(s) => out.push_str(s),
                Frame::EmitOwned(s) => out.push_str(&s),
                Frame::Visit(tid) => match self.arena.get(tid) {
                    None => out.push_str(&format!("<invalid-ty:{}>", tid.0)),
                    Some(TyKind::Int) => out.push_str("int"),
                    Some(TyKind::Float) => out.push_str("float"),
                    Some(TyKind::Bool) => out.push_str("bool"),
                    Some(TyKind::Str) => out.push_str("str"),
                    Some(TyKind::Unit) => out.push_str("()"),
                    Some(TyKind::Json) => out.push_str("Json"),
                    Some(TyKind::Never) => out.push('!'),
                    Some(TyKind::Error) => out.push_str("<error>"),
                    Some(TyKind::Param(idx)) => out.push_str(&format!("T{}", idx)),
                    Some(TyKind::Infer(v)) => out.push_str(&format!("?{}", v.0)),
                    Some(TyKind::Struct(sid)) => out.push_str(&fmt_struct(*sid)),
                    Some(TyKind::Enum(eid)) => out.push_str(&fmt_enum(*eid)),
                    Some(TyKind::Array(inner)) => {
                        out.push('[');
                        stack.push(Frame::Emit("]"));
                        stack.push(Frame::Visit(*inner));
                    }
                    Some(TyKind::Option(inner)) => {
                        out.push_str("Option[");
                        stack.push(Frame::Emit("]"));
                        stack.push(Frame::Visit(*inner));
                    }
                    Some(TyKind::Map(k, v)) => {
                        out.push_str("Map[");
                        stack.push(Frame::Emit("]"));
                        stack.push(Frame::Visit(*v));
                        stack.push(Frame::Emit(", "));
                        stack.push(Frame::Visit(*k));
                    }
                    Some(TyKind::Result(t, e)) => {
                        out.push_str("Result[");
                        stack.push(Frame::Emit("]"));
                        stack.push(Frame::Visit(*e));
                        stack.push(Frame::Emit(", "));
                        stack.push(Frame::Visit(*t));
                    }
                    Some(TyKind::Fn { params, ret }) => {
                        out.push_str("fn(");
                        stack.push(Frame::Visit(*ret));
                        stack.push(Frame::Emit(") -> "));
                        for (i, p) in params.iter().enumerate().rev() {
                            stack.push(Frame::Visit(*p));
                            if i > 0 {
                                stack.push(Frame::Emit(", "));
                            }
                        }
                    }
                    Some(TyKind::GenericStruct { id: sid, args }) => {
                        let name = fmt_struct(*sid);
                        stack.push(Frame::Emit("]"));
                        for (i, a) in args.iter().enumerate().rev() {
                            stack.push(Frame::Visit(*a));
                            if i > 0 {
                                stack.push(Frame::Emit(", "));
                            }
                        }
                        stack.push(Frame::Emit("["));
                        stack.push(Frame::EmitOwned(name));
                    }
                    Some(TyKind::GenericEnum { id: eid, args }) => {
                        let name = fmt_enum(*eid);
                        stack.push(Frame::Emit("]"));
                        for (i, a) in args.iter().enumerate().rev() {
                            stack.push(Frame::Visit(*a));
                            if i > 0 {
                                stack.push(Frame::Emit(", "));
                            }
                        }
                        stack.push(Frame::Emit("["));
                        stack.push(Frame::EmitOwned(name));
                    }
                },
            }
        }
        out
    }

    /// Deterministic debug formatting using numeric nominal IDs (independent of module names).
    pub fn debug_ty(&self, id: TyId) -> String {
        self.format_ty(
            id,
            |sid| format!("struct#{}", sid.0),
            |eid| format!("enum#{}", eid.0),
        )
    }
}

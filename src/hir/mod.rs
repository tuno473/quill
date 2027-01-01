//! Quill Typed HIR core (Phase 10B M2).
//!
//! This module implements:
//! - Dense `u32` strongly-typed arena IDs and append-only `Arena<Id, T>` storage
//!   (O(1) stack depth on `Drop`, zero `unsafe` code, zero external deps).
//! - Canonical `TyInterner` and `TyKind` (`src/hir/ty.rs`).
//! - Top-level and per-body HIR node definitions matching `QUILL_TYPED_HIR_DESIGN.md`.
//! - Pass 1 (`src/hir/collect.rs`): module & item collection.
//! - Pass 2 (`src/hir/resolve.rs`): header & signature resolution.
//! - `verify_hir_headers`: dynamic invariant verification for Passes 1–2.
//!
//! Pass 3 (bidirectional type checking, local unification, body lowering) and
//! Pass 4 (monomorphization, exhaustiveness, borrow/move/fusion analysis) are
//! intentionally deferred to Milestones M3 and M4.

// M2 introduces `src/hir/` additively before M3/M4 wire it into `quill check`
// and C11 codegen; suppress dead-code warnings strictly within this module.
#![allow(dead_code)]

pub mod analysis;
pub mod check;
pub mod collect;
pub mod exhaust;
pub mod mono;
pub mod resolve;
pub mod ty;
pub mod verify;

#[cfg(test)]
mod check_tests;
#[cfg(test)]
mod compiler_security_tests;
#[cfg(test)]
mod m4_tests;
#[cfg(test)]
mod m5_tests;
#[cfg(test)]
mod m6_tests;
#[cfg(test)]
mod regression_tests;
#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use analysis::{analyze_program, method_is_read_only};
#[allow(unused_imports)]
pub use check::{check_bodies, CheckStats};
#[allow(unused_imports)]
pub use collect::{collect_items, is_reserved_prelude_name, CollectIndex, ModuleInput, RESERVED_PRELUDE_NAMES};
#[allow(unused_imports)]
pub use exhaust::{check_exhaustiveness, ExhaustResult, UnreachableArm};
#[allow(unused_imports)]
pub use mono::monomorphize;
#[allow(unused_imports)]
pub use resolve::{contains_option_or_result, is_equatable, is_hashable, resolve_headers};
#[allow(unused_imports)]
pub use ty::{InternerStats, TyInterner, TyKind};
#[allow(unused_imports)]
pub use verify::{verify_hir, verify_hir_post_m4, HirVerifyError};

use crate::ast::{BinOp, UnOp};
use crate::codegen::Diagnostic;
use crate::lexer::Span;
use std::collections::{HashMap, HashSet};
use std::fmt::{self, Write as _};
use std::hash::Hash;
use std::marker::PhantomData;
use std::mem;
use std::ops::{Index, IndexMut};

/// Marker trait for dense `u32` arena indices.
pub trait ArenaId: Copy + Eq + Hash + fmt::Debug {
    fn from_index(idx: usize) -> Self;
    fn index(self) -> usize;
}

macro_rules! define_id {
    ($($name:ident),* $(,)?) => {
        $(
            #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
            pub struct $name(pub u32);

            impl ArenaId for $name {
                #[inline]
                fn from_index(idx: usize) -> Self {
                    assert!(idx < u32::MAX as usize, "{} arena overflow", stringify!($name));
                    $name(idx as u32)
                }

                #[inline]
                fn index(self) -> usize {
                    self.0 as usize
                }
            }
        )*
    };
}

define_id!(
    ModuleId,
    FnId,
    StructId,
    EnumId,
    MonoAdtId,
    LocalId,
    TyId,
    ExprId,
    StmtId,
    PatId,
    InferVarId,
);

/// Append-only typed arena backed by a contiguous `Vec<T>`.
///
/// Guarantees:
/// - Allocated IDs remain valid and stable for the entire lifetime of the arena
///   (no removal or swap-remove operations exist).
/// - All memory is released deterministically when the arena is dropped.
/// - Flat storage guarantees O(1) Rust call-stack depth on `Drop`.
/// - Zero `unsafe` code.
#[derive(Clone, Debug)]
pub struct Arena<Id: ArenaId, T> {
    items: Vec<T>,
    _id: PhantomData<fn() -> Id>,
}

impl<Id: ArenaId, T> Default for Arena<Id, T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Id: ArenaId, T> Arena<Id, T> {
    pub fn new() -> Self {
        Arena { items: Vec::new(), _id: PhantomData }
    }

    #[allow(dead_code)]
    pub fn with_capacity(cap: usize) -> Self {
        Arena { items: Vec::with_capacity(cap), _id: PhantomData }
    }

    #[inline]
    pub fn alloc(&mut self, value: T) -> Id {
        let id = Id::from_index(self.items.len());
        self.items.push(value);
        id
    }

    #[inline]
    pub fn get(&self, id: Id) -> Option<&T> {
        self.items.get(id.index())
    }

    #[inline]
    #[allow(dead_code)]
    pub fn get_mut(&mut self, id: Id) -> Option<&mut T> {
        self.items.get_mut(id.index())
    }

    #[inline]
    pub fn contains(&self, id: Id) -> bool {
        id.index() < self.items.len()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[inline]
    #[allow(dead_code)]
    pub fn capacity(&self) -> usize {
        self.items.capacity()
    }

    /// Approximate heap bytes owned by the backing `Vec<T>` buffer (shallow).
    pub fn approx_heap_bytes(&self) -> usize {
        self.items.capacity() * mem::size_of::<T>()
    }

    pub fn iter(&self) -> impl Iterator<Item = (Id, &T)> {
        self.items.iter().enumerate().map(|(i, v)| (Id::from_index(i), v))
    }

    #[allow(dead_code)]
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (Id, &mut T)> {
        self.items.iter_mut().enumerate().map(|(i, v)| (Id::from_index(i), v))
    }

    #[allow(dead_code)]
    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.items.iter()
    }

    #[allow(dead_code)]
    pub fn as_slice(&self) -> &[T] {
        &self.items
    }
}

impl<Id: ArenaId, T> Index<Id> for Arena<Id, T> {
    type Output = T;

    #[inline]
    fn index(&self, id: Id) -> &Self::Output {
        &self.items[id.index()]
    }
}

impl<Id: ArenaId, T> IndexMut<Id> for Arena<Id, T> {
    #[inline]
    fn index_mut(&mut self, id: Id) -> &mut Self::Output {
        &mut self.items[id.index()]
    }
}

/* ---------- Top-level HIR items ---------- */

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum BuiltinModule {
    Math,
    Json,
    Fs,
    Os,
    Time,
    Cli,
    Thread,
    Net,
}

impl BuiltinModule {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "math" => Some(BuiltinModule::Math),
            "json" => Some(BuiltinModule::Json),
            "fs" => Some(BuiltinModule::Fs),
            "os" => Some(BuiltinModule::Os),
            "time" => Some(BuiltinModule::Time),
            "cli" => Some(BuiltinModule::Cli),
            "thread" => Some(BuiltinModule::Thread),
            "net" => Some(BuiltinModule::Net),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            BuiltinModule::Math => "math",
            BuiltinModule::Json => "json",
            BuiltinModule::Fs => "fs",
            BuiltinModule::Os => "os",
            BuiltinModule::Time => "time",
            BuiltinModule::Cli => "cli",
            BuiltinModule::Thread => "thread",
            BuiltinModule::Net => "net",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ImportTarget {
    User(ModuleId),
    Builtin(BuiltinModule),
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct HirImport {
    pub path: String,
    pub alias: String,
    pub target: ImportTarget,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct HirModule {
    pub id: ModuleId,
    pub name: String,
    pub file: String,
    pub imports: Vec<HirImport>,
    pub import_aliases: HashMap<String, ImportTarget>,
    /// Deduplicated, sorted list of imported user modules (used for deterministic lookup).
    pub imported_user_modules: Vec<ModuleId>,
    pub structs: Vec<StructId>,
    pub enums: Vec<EnumId>,
    pub fns: Vec<FnId>,
    pub struct_by_name: HashMap<String, StructId>,
    pub enum_by_name: HashMap<String, EnumId>,
    pub fn_by_name: HashMap<String, FnId>,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct HirField {
    pub name: String,
    pub ty: TyId,
    pub span: Span,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct HirStruct {
    pub id: StructId,
    pub module: ModuleId,
    pub name: String,
    pub c_name: String,
    pub fields: Vec<HirField>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum HirVariantFields {
    Unit,
    Tuple(Vec<TyId>),
    Named(Vec<HirField>),
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct HirVariant {
    pub name: String,
    pub tag: u32,
    pub fields: HirVariantFields,
    pub span: Span,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct HirEnum {
    pub id: EnumId,
    pub module: ModuleId,
    pub name: String,
    pub c_name: String,
    pub variants: Vec<HirVariant>,
    pub span: Span,
}

#[allow(dead_code)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum MonoAdtKind {
    UserEnum(EnumId),
    Option(TyId),
    Result(TyId, TyId),
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct MonoAdt {
    pub id: MonoAdtId,
    pub kind: MonoAdtKind,
    pub c_name: String,
    pub variants: Vec<HirVariant>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MainKind {
    None,
    Unit,
    Int,
    ResultUnitStr,
    ResultIntStr,
}

#[allow(dead_code)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EnsuresStrategy {
    None,
    SingleEpilogue,
    Inline,
}

#[derive(Clone, Debug)]
pub struct HirParamSig {
    pub name: String,
    pub ty: TyId,
    pub span: Span,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct HirFn {
    pub id: FnId,
    pub module: ModuleId,
    pub name: String,
    pub c_name: String,
    pub export: bool,
    pub has_body: bool,
    /// Resolved parameter signatures populated by Pass 2.
    pub param_sigs: Vec<HirParamSig>,
    /// Function parameter locals populated by Pass 3.
    pub params: Vec<LocalId>,
    pub ret: TyId,
    /// Computed by Pass 4 escape analysis.
    pub borrow: Vec<bool>,
    pub ensures_strategy: EnsuresStrategy,
    /// `None` before Pass 3 and for body-less `extern fn` declarations.
    pub body: Option<HirBody>,
    pub requires: Vec<ExprId>,
    pub ensures: Vec<ExprId>,
    pub span: Span,
}

/* ---------- Per-function HIR body arenas (populated in M3/M4) ---------- */

#[allow(dead_code)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum EmitType {
    Struct(StructId),
    MonoAdt(MonoAdtId),
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct FusionInfo {
    pub map_local: LocalId,
    pub key_expr: ExprId,
    pub val_ty: TyId,
}

#[derive(Clone, Debug)]
pub struct HirBody {
    pub locals: Arena<LocalId, LocalInfo>,
    pub exprs: Arena<ExprId, HirExpr>,
    pub stmts: Arena<StmtId, HirStmt>,
    pub pats: Arena<PatId, HirPat>,
    pub root_stmts: Vec<StmtId>,
    pub tail: Option<ExprId>,
    /// Distinct `LocalId` bound to `result` inside `ensures` clauses (set in M3).
    pub ensures_result: Option<LocalId>,
    pub move_plan: HashMap<StmtId, Vec<LocalId>>,
    pub tail_move_plan: Vec<LocalId>,
    pub fusion_plan: HashMap<StmtId, FusionInfo>,
}

impl Default for HirBody {
    fn default() -> Self {
        Self::new()
    }
}

impl HirBody {
    pub fn new() -> Self {
        HirBody {
            locals: Arena::new(),
            exprs: Arena::new(),
            stmts: Arena::new(),
            pats: Arena::new(),
            root_stmts: Vec::new(),
            tail: None,
            ensures_result: None,
            move_plan: HashMap::new(),
            tail_move_plan: Vec::new(),
            fusion_plan: HashMap::new(),
        }
    }

    /// Approximate heap bytes owned by the body arenas and plans.
    pub fn approx_heap_bytes(&self) -> usize {
        self.locals.approx_heap_bytes()
            + self.exprs.approx_heap_bytes()
            + self.stmts.approx_heap_bytes()
            + self.pats.approx_heap_bytes()
            + self.root_stmts.capacity() * mem::size_of::<StmtId>()
            + self.move_plan.capacity()
                * (mem::size_of::<StmtId>() + mem::size_of::<Vec<LocalId>>() + 1)
            + self.tail_move_plan.capacity() * mem::size_of::<LocalId>()
            + self.fusion_plan.capacity()
                * (mem::size_of::<StmtId>() + mem::size_of::<FusionInfo>() + 1)
    }
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct LocalInfo {
    pub id: LocalId,
    pub name: String,
    pub ty: TyId,
    pub mutable: bool,
    pub is_param: bool,
    pub borrowed: bool,
    pub span: Span,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct HirExpr {
    pub kind: HirExprKind,
    pub ty: TyId,
    pub span: Span,
}

#[allow(dead_code)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum BuiltinOp {
    Print,
    Println,
    Eprint,
    ReadLine,
    Args,
    ClockMs,
    Assert,
    Panic,
    Exit,
    Int,
    Float,
    Str,
    Len,
    Abs,
    Min,
    Max,
    Sqrt,
    Pow,
    Floor,
    Ceil,
    Round,
    Sin,
    Cos,
    Tan,
    Log,
    Exp,
    ReadFile,
    WriteFile,
    Random,
}

#[allow(dead_code)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum StdlibOp {
    // math
    MathPi,
    MathE,
    MathAbs,
    MathMin,
    MathMax,
    MathSqrt,
    MathPow,
    MathFloor,
    MathCeil,
    MathRound,
    MathSin,
    MathCos,
    MathTan,
    MathLog,
    MathLog2,
    MathLog10,
    MathExp,
    MathAtan2,
    // json
    JsonParse,
    JsonTryParse,
    JsonIsValid,
    JsonStringify,
    JsonNull,
    JsonBool,
    JsonInt,
    JsonFloat,
    JsonStr,
    JsonArray,
    JsonObject,
    // fs
    FsRead,
    FsTryRead,
    FsWrite,
    FsWriteAtomic,
    FsAppend,
    FsExists,
    FsIsDir,
    FsIsSymlink,
    FsRemove,
    FsMkdir,
    FsListDir,
    // os / cli
    OsArgs,
    OsEnv,
    OsCwd,
    OsPlatform,
    OsExit,
    OsSleepMs,
    // time
    TimeClockMs,
    TimeUnix,
    TimeSleepMs,
    // thread / net
    ThreadJoin,
    NetTcpConnect,
    NetTcpConnectTimeout,
    NetTcpListen,
    NetTcpListenShared,
    NetAccept,
    NetSend,
    NetRecv,
    NetTryRecv,
    NetSetNonblocking,
    NetTrySend,
    NetPollRead,
    NetPollWrite,
    NetSetTimeout,
    NetShutdown,
    NetClose,
}

#[allow(dead_code)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum MethodOp {
    // str
    StrLen,
    StrIsEmpty,
    StrTrim,
    StrTrimStart,
    StrTrimEnd,
    StrUpper,
    StrLower,
    StrFind,
    StrContains,
    StrStartsWith,
    StrEndsWith,
    StrReplace,
    StrRepeat,
    StrSlice,
    StrCharAt,
    StrSplit,
    StrChars,
    StrCharLen,
    StrLines,
    StrToInt,
    StrToFloat,
    StrToStr,
    // Array
    ArrLen,
    ArrIsEmpty,
    ArrPush,
    ArrPop,
    ArrGet,
    ArrFirst,
    ArrLast,
    ArrClear,
    ArrReserve,
    ArrCopy,
    ArrSlice,
    ArrJoin,
    ArrSort,
    ArrReverse,
    ArrIndexOf,
    ArrContains,
    ArrRemove,
    ArrInsert,
    // Map
    MapLen,
    MapIsEmpty,
    MapHas,
    MapGet,
    MapGetOr,
    MapSet,
    MapRemove,
    MapClear,
    MapReserve,
    MapKeys,
    MapValues,
    // Json
    JsonKind,
    JsonIsNull,
    JsonLen,
    JsonAsInt,
    JsonAsFloat,
    JsonAsBool,
    JsonAsStr,
    JsonGet,
    JsonGetOr,
    JsonHas,
    JsonAt,
    JsonSet,
    JsonPush,
    JsonStringify,
    JsonPretty,
    // int
    IntAbs,
    IntToStr,
    IntToFloat,
    IntMin,
    IntMax,
    IntWrappingAdd,
    IntWrappingSub,
    IntWrappingMul,
    IntSaturatingAdd,
    IntSaturatingSub,
    IntSaturatingMul,
    // float
    FloatAbs,
    FloatToInt,
    FloatToStr,
    FloatRound,
    FloatFloor,
    FloatCeil,
    FloatFmt,
    // bool
    BoolToStr,
    // Option
    OptIsSome,
    OptIsNone,
    OptUnwrap,
    OptExpect,
    OptUnwrapOr,
    OptOkOr,
    // Result
    ResIsOk,
    ResIsErr,
    ResUnwrap,
    ResExpect,
    ResUnwrapErr,
    ResUnwrapOr,
    ResOk,
    ResErr,
}

/// Identifies an enum-like ADT before M4 populates `MonoAdtTable`.
#[allow(dead_code)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum HirAdt {
    Enum(EnumId),
    Option,
    Result,
    Mono(MonoAdtId),
}

#[allow(dead_code)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TryKind {
    Option,
    Result,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct HirArm {
    pub pat: PatId,
    pub guard: Option<ExprId>,
    pub body: ExprId,
    pub span: Span,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum HirExprKind {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Unit,
    Local(LocalId),
    Unary { op: UnOp, expr: ExprId },
    Binary { op: BinOp, lhs: ExprId, rhs: ExprId, op_span: Span },
    /// Explicit implicit widening inserted only by Pass 3 coercion/LUB join.
    IntToFloat(ExprId),
    Cast { expr: ExprId, target: TyId, op_span: Span },
    FnCall { callee: FnId, args: Vec<ExprId> },
    ThreadSpawn { callee: FnId },
    BuiltinCall { op: BuiltinOp, args: Vec<ExprId> },
    StdlibCall { op: StdlibOp, args: Vec<ExprId> },
    MethodCall { recv: ExprId, op: MethodOp, args: Vec<ExprId>, name_span: Span },
    StructConstruct { struct_id: StructId, fields: Vec<(u32, ExprId)> },
    /// Unified constructor for user enums AND monomorphized Option[T] / Result[T, E].
    EnumConstruct { adt: HirAdt, variant_idx: u32, fields: Vec<(u32, ExprId)> },
    ArrayLit { elems: Vec<ExprId>, elem_ty: TyId },
    ArrayRepeat { value: ExprId, count: ExprId, elem_ty: TyId },
    MapNew { key_ty: TyId, val_ty: TyId },
    FieldAccess { base: ExprId, field_idx: u32 },
    Index { base: ExprId, index: ExprId },
    If {
        cond: ExprId,
        then_stmts: Vec<StmtId>,
        then_tail: Option<ExprId>,
        else_expr: Option<ExprId>,
    },
    Match { scrutinee: ExprId, arms: Vec<HirArm> },
    Block { stmts: Vec<StmtId>, tail: Option<ExprId> },
    Try { expr: ExprId, kind: TryKind, q_span: Span },
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct HirPat {
    pub kind: HirPatKind,
    pub ty: TyId,
    pub span: Span,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum HirPatKind {
    Wildcard,
    Unit,
    Bind(LocalId),
    Int(i64),
    Str(String),
    Bool(bool),
    Variant { adt: HirAdt, variant_idx: u32, fields: Vec<(u32, PatId)> },
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct HirStmt {
    pub kind: HirStmtKind,
    pub span: Span,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum HirStmtKind {
    Let { local: LocalId, init: ExprId },
    Assign { target: ExprId, op: Option<BinOp>, value: ExprId, op_span: Span },
    Expr(ExprId),
    Return(Option<ExprId>),
    Break,
    Continue,
    While { cond: ExprId, body: Vec<StmtId> },
    ForRange { local: LocalId, from: ExprId, to: ExprId, inclusive: bool, body: Vec<StmtId> },
    ForIter { local: LocalId, iter: ExprId, body: Vec<StmtId> },
    Loop { body: Vec<StmtId> },
    If { cond: ExprId, then_body: Vec<StmtId>, else_body: Option<Vec<StmtId>> },
    Block(Vec<StmtId>),
}

/* ---------- Program container & pipeline entry ---------- */

pub struct HirProgram {
    pub types: TyInterner,
    pub modules: Arena<ModuleId, HirModule>,
    pub structs: Arena<StructId, HirStruct>,
    pub enums: Arena<EnumId, HirEnum>,
    /// Populated in Pass 4 (M4).
    pub mono_adts: Arena<MonoAdtId, MonoAdt>,
    pub mono_adt_by_kind: HashMap<MonoAdtKind, MonoAdtId>,
    pub type_emit_order: Vec<EmitType>,
    pub fns: Arena<FnId, HirFn>,
    pub root_module: Option<ModuleId>,
    pub main_fn: Option<FnId>,
    pub main_kind: MainKind,
    pub module_by_name: HashMap<String, ModuleId>,
}

impl Default for HirProgram {
    fn default() -> Self {
        Self::new()
    }
}

impl HirProgram {
    pub fn new() -> Self {
        HirProgram {
            types: TyInterner::new(),
            modules: Arena::new(),
            structs: Arena::new(),
            enums: Arena::new(),
            mono_adts: Arena::new(),
            mono_adt_by_kind: HashMap::new(),
            type_emit_order: Vec::new(),
            fns: Arena::new(),
            root_module: None,
            main_fn: None,
            main_kind: MainKind::None,
            module_by_name: HashMap::new(),
        }
    }

    /// Format a resolved `TyId` using module-qualified nominal names.
    pub fn format_ty(&self, tid: TyId) -> String {
        let fmt_name = |mid: ModuleId, name: &str| -> String {
            let mname = &self.modules[mid].name;
            if mname.is_empty() {
                name.to_string()
            } else {
                format!("{}.{}", mname, name)
            }
        };
        self.types.format_ty(
            tid,
            |sid| {
                let s = &self.structs[sid];
                fmt_name(s.module, &s.name)
            },
            |eid| {
                let e = &self.enums[eid];
                fmt_name(e.module, &e.name)
            },
        )
    }

    /// Approximate heap bytes owned by the HIR program arenas and tables.
    pub fn approx_heap_bytes(&self) -> usize {
        let mut bytes = self.types.approx_heap_bytes();
        bytes += self.modules.approx_heap_bytes();
        bytes += self.structs.approx_heap_bytes();
        bytes += self.enums.approx_heap_bytes();
        bytes += self.mono_adts.approx_heap_bytes();
        bytes += self.mono_adt_by_kind.capacity()
            * (mem::size_of::<MonoAdtKind>() + mem::size_of::<MonoAdtId>() + 1);
        bytes += self.type_emit_order.capacity() * mem::size_of::<EmitType>();
        bytes += self.fns.approx_heap_bytes();
        bytes += self.module_by_name.capacity()
            * (mem::size_of::<String>() + mem::size_of::<ModuleId>() + 1);
        for (_, m) in self.modules.iter() {
            bytes += m.name.capacity() + m.file.capacity();
            bytes += m.imports.capacity() * mem::size_of::<HirImport>();
            bytes += m.imported_user_modules.capacity() * mem::size_of::<ModuleId>();
            bytes += m.structs.capacity() * mem::size_of::<StructId>();
            bytes += m.enums.capacity() * mem::size_of::<EnumId>();
            bytes += m.fns.capacity() * mem::size_of::<FnId>();
        }
        for (_, s) in self.structs.iter() {
            bytes += s.name.capacity() + s.c_name.capacity();
            bytes += s.fields.capacity() * mem::size_of::<HirField>();
        }
        for (_, e) in self.enums.iter() {
            bytes += e.name.capacity() + e.c_name.capacity();
            bytes += e.variants.capacity() * mem::size_of::<HirVariant>();
        }
        for (_, f) in self.fns.iter() {
            bytes += f.name.capacity() + f.c_name.capacity();
            bytes += f.param_sigs.capacity() * mem::size_of::<HirParamSig>();
            bytes += f.params.capacity() * mem::size_of::<LocalId>();
            bytes += f.borrow.capacity() * mem::size_of::<bool>();
            if let Some(body) = &f.body {
                bytes += body.approx_heap_bytes();
            }
        }
        bytes
    }

    /// Deterministic indented summary of module, type, and function headers.
    pub fn dump_headers(&self) -> String {
        let mut out = String::new();
        for (mid, m) in self.modules.iter() {
            let label = if m.name.is_empty() { "::" } else { m.name.as_str() };
            let _ = writeln!(out, "module {} ({})", label, mid.0);
            for imp in &m.imports {
                let target = match imp.target {
                    ImportTarget::Builtin(b) => format!("builtin:{}", b.as_str()),
                    ImportTarget::User(tmid) => format!("mod#{}", tmid.0),
                };
                let _ = writeln!(out, "  import {} as {} -> {}", imp.path, imp.alias, target);
            }
            for &sid in &m.structs {
                let s = &self.structs[sid];
                let fields: Vec<String> = s
                    .fields
                    .iter()
                    .map(|f| format!("{}: {}", f.name, self.format_ty(f.ty)))
                    .collect();
                let _ = writeln!(
                    out,
                    "  struct {} ({}) {{ {} }}",
                    s.name,
                    s.c_name,
                    fields.join(", ")
                );
            }
            for &eid in &m.enums {
                let e = &self.enums[eid];
                let vars: Vec<String> = e
                    .variants
                    .iter()
                    .map(|v| match &v.fields {
                        HirVariantFields::Unit => v.name.clone(),
                        HirVariantFields::Tuple(ts) => {
                            let inner: Vec<String> =
                                ts.iter().map(|&t| self.format_ty(t)).collect();
                            format!("{}({})", v.name, inner.join(", "))
                        }
                        HirVariantFields::Named(fs) => {
                            let inner: Vec<String> = fs
                                .iter()
                                .map(|f| format!("{}: {}", f.name, self.format_ty(f.ty)))
                                .collect();
                            format!("{} {{ {} }}", v.name, inner.join(", "))
                        }
                    })
                    .collect();
                let _ = writeln!(out, "  enum {} ({}) {{ {} }}", e.name, e.c_name, vars.join(", "));
            }
            for &fid in &m.fns {
                let f = &self.fns[fid];
                let params: Vec<String> = f
                    .param_sigs
                    .iter()
                    .map(|p| format!("{}: {}", p.name, self.format_ty(p.ty)))
                    .collect();
                let prefix = if f.export && !f.has_body {
                    "extern decl"
                } else if f.export {
                    "extern fn"
                } else {
                    "fn"
                };
                let _ = writeln!(
                    out,
                    "  {} {}({}) -> {} ({})",
                    prefix,
                    f.name,
                    params.join(", "),
                    self.format_ty(f.ret),
                    f.c_name
                );
            }
        }
        let _ = writeln!(
            out,
            "main: {:?} ({:?}), types: {}",
            self.main_fn,
            self.main_kind,
            self.types.len()
        );
        out
    }
}

/// Run Pass 1 followed by Pass 2 and return the resulting `HirProgram`,
/// AST-to-HIR `CollectIndex`, and all collected diagnostics.
pub fn lower_headers(inputs: &[ModuleInput<'_>]) -> (HirProgram, CollectIndex, Vec<Diagnostic>) {
    let (mut prog, index, mut diags) = collect_items(inputs);
    let resolve_diags = resolve_headers(&mut prog, inputs, &index);
    diags.extend(resolve_diags);
    (prog, index, diags)
}

/// Run Pass 1, Pass 2, and Pass 3 (bidirectional type checking, local
/// unification, and typed HIR lowering).
pub fn lower_and_check(inputs: &[ModuleInput<'_>]) -> (HirProgram, Vec<Diagnostic>) {
    let t = std::time::Instant::now();
    let (mut prog, index, mut diags) = collect_items(inputs);
    crate::prof::report("hir:collect", t);

    let t = std::time::Instant::now();
    let resolve_diags = resolve_headers(&mut prog, inputs, &index);
    diags.extend(resolve_diags);
    crate::prof::report("hir:resolve_headers", t);

    let t = std::time::Instant::now();
    diags.extend(resolve::check_by_value_cycles(&prog));
    diags.extend(resolve::check_map_key_hashability_in_headers(&prog));
    crate::prof::report("hir:header_checks", t);

    let t = std::time::Instant::now();
    let (check_diags, _stats) = check_bodies(&mut prog, inputs, &index);
    diags.extend(check_diags);
    crate::prof::report("hir:check_bodies", t);
    (prog, diags)
}

/// Run Passes 1–3 followed by Pass 4 (monomorphization, exhaustiveness
/// checking, and borrow/move/fusion analysis).
///
/// Only runs Pass 4 when Passes 1–3 produced zero diagnostics so Pass 4 never
/// operates on error-tainted HIR.
pub fn lower_check_and_analyze(inputs: &[ModuleInput<'_>]) -> (HirProgram, Vec<Diagnostic>) {
    let (mut prog, mut diags) = lower_and_check(inputs);
    if !diags.is_empty() {
        return (prog, diags);
    }
    let t = std::time::Instant::now();
    let mono_diags = mono::monomorphize(&mut prog);
    diags.extend(mono_diags);
    crate::prof::report("hir:monomorphize", t);
    if !diags.is_empty() {
        return (prog, diags);
    }
    let t = std::time::Instant::now();
    let exh = exhaust::check_exhaustiveness(&prog);
    diags.extend(exh.diagnostics);
    crate::prof::report("hir:exhaustiveness", t);
    if !diags.is_empty() {
        return (prog, diags);
    }
    let t = std::time::Instant::now();
    analysis::analyze_program(&mut prog);
    crate::prof::report("hir:analysis", t);
    (prog, diags)
}

/// Verify all dynamic invariants on a `HirProgram` after Pass 1 and Pass 2.
///
/// Expected to pass whenever `lower_headers` produced zero diagnostics.
pub fn verify_hir_headers(prog: &HirProgram) -> Result<(), Vec<String>> {
    let mut errs = Vec::new();

    // 1. Type interner bijection & bounds.
    if let Err(te) = prog.types.verify_invariants(prog.structs.len(), prog.enums.len()) {
        errs.extend(te);
    }

    // 2. Module tables and IDs.
    if prog.module_by_name.len() != prog.modules.len() {
        errs.push(format!(
            "module_by_name.len()={} != modules.len()={}",
            prog.module_by_name.len(),
            prog.modules.len()
        ));
    }
    for (mid, m) in prog.modules.iter() {
        if m.id != mid {
            errs.push(format!("module {:?} has mismatched self id {:?}", mid, m.id));
        }
        if prog.module_by_name.get(&m.name) != Some(&mid) {
            errs.push(format!("module {:?} ('{}') missing from module_by_name", mid, m.name));
        }
        for imp in &m.imports {
            if is_reserved_prelude_name(&imp.alias) {
                errs.push(format!("module {:?} import alias '{}' shadows prelude", mid, imp.alias));
            }
            if let ImportTarget::User(tmid) = imp.target {
                if !prog.modules.contains(tmid) {
                    errs.push(format!("module {:?} import target {:?} out of bounds", mid, tmid));
                }
            }
        }
        for (alias, target) in &m.import_aliases {
            if is_reserved_prelude_name(alias) {
                errs.push(format!("module {:?} import_aliases key '{}' shadows prelude", mid, alias));
            }
            if let ImportTarget::User(tmid) = target {
                if !prog.modules.contains(*tmid) {
                    errs.push(format!("module {:?} alias '{}' target {:?} out of bounds", mid, alias, tmid));
                }
            }
        }
        for &imp in &m.imported_user_modules {
            if !prog.modules.contains(imp) {
                errs.push(format!("module {:?} imports out-of-bounds {:?}", mid, imp));
            }
        }
        let mut seen_s = HashSet::new();
        for &sid in &m.structs {
            if !seen_s.insert(sid) {
                errs.push(format!("module {:?} lists duplicate struct {:?}", mid, sid));
            }
            if !prog.structs.contains(sid) || prog.structs[sid].module != mid {
                errs.push(format!("module {:?} owns invalid struct {:?}", mid, sid));
            } else if m.struct_by_name.get(&prog.structs[sid].name) != Some(&sid) {
                errs.push(format!("module {:?} struct_by_name missing {:?}", mid, sid));
            }
        }
        if m.struct_by_name.len() != m.structs.len() {
            errs.push(format!("module {:?} struct_by_name bijection broken", mid));
        }
        let mut seen_e = HashSet::new();
        for &eid in &m.enums {
            if !seen_e.insert(eid) {
                errs.push(format!("module {:?} lists duplicate enum {:?}", mid, eid));
            }
            if !prog.enums.contains(eid) || prog.enums[eid].module != mid {
                errs.push(format!("module {:?} owns invalid enum {:?}", mid, eid));
            } else if m.enum_by_name.get(&prog.enums[eid].name) != Some(&eid) {
                errs.push(format!("module {:?} enum_by_name missing {:?}", mid, eid));
            }
        }
        if m.enum_by_name.len() != m.enums.len() {
            errs.push(format!("module {:?} enum_by_name bijection broken", mid));
        }
        let mut seen_f = HashSet::new();
        for &fid in &m.fns {
            if !seen_f.insert(fid) {
                errs.push(format!("module {:?} lists duplicate fn {:?}", mid, fid));
            }
            if !prog.fns.contains(fid) || prog.fns[fid].module != mid {
                errs.push(format!("module {:?} owns invalid fn {:?}", mid, fid));
            } else {
                let fname = &prog.fns[fid].name;
                if m.fn_by_name.get(fname) != Some(&fid) {
                    errs.push(format!("module {:?} fn_by_name missing {:?}", mid, fid));
                }
                if m.struct_by_name.contains_key(fname) || m.enum_by_name.contains_key(fname) {
                    errs.push(format!("module {:?} fn/type collision on '{}'", mid, fname));
                }
            }
        }
        if m.fn_by_name.len() != m.fns.len() {
            errs.push(format!("module {:?} fn_by_name bijection broken", mid));
        }
    }

    // 3. Structs: valid owner module, non-reserved names, unique fields, valid concrete types.
    for (sid, s) in prog.structs.iter() {
        if s.id != sid {
            errs.push(format!("struct {:?} has mismatched self id {:?}", sid, s.id));
        }
        if !prog.modules.contains(s.module) {
            errs.push(format!("struct {:?} has invalid module {:?}", sid, s.module));
        }
        if is_reserved_prelude_name(&s.name) {
            errs.push(format!("struct {:?} uses reserved prelude name '{}'", sid, s.name));
        }
        let mut seen = HashSet::new();
        for f in &s.fields {
            if !seen.insert(f.name.as_str()) {
                errs.push(format!("struct '{}' has duplicate field '{}'", s.name, f.name));
            }
            check_header_ty(prog, f.ty, &format!("struct {}.{}", s.name, f.name), &mut errs);
        }
    }

    // 4. Enums: valid owner module, non-reserved names, non-empty, dense tags, unique variants/fields.
    for (eid, e) in prog.enums.iter() {
        if e.id != eid {
            errs.push(format!("enum {:?} has mismatched self id {:?}", eid, e.id));
        }
        if !prog.modules.contains(e.module) {
            errs.push(format!("enum {:?} has invalid module {:?}", eid, e.module));
        }
        if is_reserved_prelude_name(&e.name) {
            errs.push(format!("enum {:?} uses reserved prelude name '{}'", eid, e.name));
        }
        if e.variants.is_empty() {
            errs.push(format!("enum '{}' has zero variants", e.name));
        }
        let mut seen_v = HashSet::new();
        for (idx, v) in e.variants.iter().enumerate() {
            if v.tag != idx as u32 {
                errs.push(format!(
                    "enum '{}.{}' has non-dense tag {} (expected {})",
                    e.name, v.name, v.tag, idx
                ));
            }
            if !seen_v.insert(v.name.as_str()) {
                errs.push(format!("enum '{}' has duplicate variant '{}'", e.name, v.name));
            }
            match &v.fields {
                HirVariantFields::Unit => {}
                HirVariantFields::Tuple(ts) => {
                    for (j, &t) in ts.iter().enumerate() {
                        check_header_ty(
                            prog,
                            t,
                            &format!("enum {}.{}[{}]", e.name, v.name, j),
                            &mut errs,
                        );
                    }
                }
                HirVariantFields::Named(fs) => {
                    let mut seen_f = HashSet::new();
                    for f in fs {
                        if !seen_f.insert(f.name.as_str()) {
                            errs.push(format!(
                                "enum '{}.{}' has duplicate field '{}'",
                                e.name, v.name, f.name
                            ));
                        }
                        check_header_ty(
                            prog,
                            f.ty,
                            &format!("enum {}.{}.{}", e.name, v.name, f.name),
                            &mut errs,
                        );
                    }
                }
            }
        }
    }

    // 5. Functions: valid module, unique exports, unique params, concrete types, transitive extern ban.
    let mut seen_exports: HashSet<&str> = HashSet::new();
    let mut known_clean = vec![false; prog.types.len()];
    for (fid, f) in prog.fns.iter() {
        if f.id != fid {
            errs.push(format!("fn {:?} has mismatched self id {:?}", fid, f.id));
        }
        if !prog.modules.contains(f.module) {
            errs.push(format!("fn {:?} has invalid module {:?}", fid, f.module));
        }
        if is_reserved_prelude_name(&f.name) {
            errs.push(format!("fn {:?} uses reserved prelude name '{}'", fid, f.name));
        }
        if f.export && f.name == "main" {
            errs.push("extern fn 'main' is forbidden (collides with C entry point)".to_string());
        }
        if f.export && !seen_exports.insert(f.name.as_str()) {
            errs.push(format!("duplicate exported extern fn '{}'", f.name));
        }
        let mut seen_p = HashSet::new();
        for p in &f.param_sigs {
            if is_reserved_prelude_name(&p.name) {
                errs.push(format!("fn '{}' param '{}' uses reserved prelude name", f.name, p.name));
            }
            if !seen_p.insert(p.name.as_str()) {
                errs.push(format!("fn '{}' has duplicate param '{}'", f.name, p.name));
            }
            check_header_ty(prog, p.ty, &format!("fn {} param {}", f.name, p.name), &mut errs);
            if f.export && resolve::contains_option_or_result_memo(prog, p.ty, &mut known_clean) {
                errs.push(format!(
                    "extern fn '{}' param '{}' transitively contains Option/Result",
                    f.name, p.name
                ));
            }
        }
        check_header_ty(prog, f.ret, &format!("fn {} ret", f.name), &mut errs);
        if f.export && resolve::contains_option_or_result_memo(prog, f.ret, &mut known_clean) {
            errs.push(format!(
                "extern fn '{}' ret transitively contains Option/Result",
                f.name
            ));
        }
        if let Some(body) = &f.body {
            for &lp in &f.params {
                if !body.locals.contains(lp) {
                    errs.push(format!("fn '{}': param {:?} is out of bounds", f.name, lp));
                }
            }
            for &req in &f.requires {
                if !body.exprs.contains(req) {
                    errs.push(format!("fn '{}': requires {:?} is out of bounds", f.name, req));
                }
            }
            for &ens in &f.ensures {
                if !body.exprs.contains(ens) {
                    errs.push(format!("fn '{}': ensures {:?} is out of bounds", f.name, ens));
                }
            }
            verify_body_bounds(prog, body, &f.name, &mut errs);
        }
    }

    // 6. Entry-point consistency.
    if let Some(rmid) = prog.root_module {
        if !prog.modules.contains(rmid) {
            errs.push(format!("root_module {:?} is out of bounds", rmid));
        } else if !prog.modules[rmid].name.is_empty() {
            errs.push(format!("root_module {:?} has non-empty name", rmid));
        }
    }
    match (prog.main_fn, prog.main_kind) {
        (None, MainKind::None) => {}
        (Some(fid), kind) => {
            if !prog.fns.contains(fid) {
                errs.push(format!("main_fn {:?} is out of bounds", fid));
            } else {
                let mf = &prog.fns[fid];
                if Some(mf.module) != prog.root_module {
                    errs.push("main_fn does not belong to root_module".to_string());
                }
                if mf.export {
                    errs.push("main_fn must not be extern".to_string());
                }
                if !mf.has_body {
                    errs.push("main_fn has no body".to_string());
                }
                if !mf.param_sigs.is_empty() {
                    errs.push("main_fn must have zero parameters".to_string());
                }
                let expected = if mf.ret == prog.types.unit {
                    MainKind::Unit
                } else if mf.ret == prog.types.int {
                    MainKind::Int
                } else if matches!(
                    prog.types.get(mf.ret),
                    TyKind::Result(ok, err) if *ok == prog.types.unit && *err == prog.types.str_
                ) {
                    MainKind::ResultUnitStr
                } else if matches!(
                    prog.types.get(mf.ret),
                    TyKind::Result(ok, err) if *ok == prog.types.int && *err == prog.types.str_
                ) {
                    MainKind::ResultIntStr
                } else {
                    MainKind::None
                };
                if expected != kind || kind == MainKind::None {
                    errs.push(format!("main_kind {:?} does not match main_fn ret", kind));
                }
            }
        }
        (None, kind) => {
            errs.push(format!("main_fn is None but main_kind is {:?}", kind));
        }
    }

    if errs.is_empty() { Ok(()) } else { Err(errs) }
}

fn check_header_ty(prog: &HirProgram, tid: TyId, ctx: &str, errs: &mut Vec<String>) {
    if !prog.types.contains(tid) {
        errs.push(format!("{}: TyId {:?} is out of bounds", ctx, tid));
        return;
    }
    if prog.types.has_infer(tid) {
        errs.push(format!("{}: unexpected transitive TyKind::Infer", ctx));
    }
    if prog.types.has_error(tid) {
        errs.push(format!("{}: unexpected transitive TyKind::Error", ctx));
    }
    if prog.types.has_param(tid) {
        errs.push(format!("{}: unexpected transitive TyKind::Param", ctx));
    }
    if prog.types.has_never(tid) {
        errs.push(format!("{}: unexpected transitive TyKind::Never", ctx));
    }
}

fn verify_body_bounds(prog: &HirProgram, body: &HirBody, fn_name: &str, errs: &mut Vec<String>) {
    for (lid, info) in body.locals.iter() {
        if info.id != lid {
            errs.push(format!("fn '{}': local {:?} has mismatched id {:?}", fn_name, lid, info.id));
        }
        if !prog.types.contains(info.ty) {
            errs.push(format!("fn '{}': local {:?} has invalid {:?}", fn_name, lid, info.ty));
        }
    }
    for (eid, expr) in body.exprs.iter() {
        if !prog.types.contains(expr.ty) {
            errs.push(format!("fn '{}': expr {:?} has invalid {:?}", fn_name, eid, expr.ty));
        }
        match &expr.kind {
            HirExprKind::Local(l) => {
                if !body.locals.contains(*l) {
                    errs.push(format!("fn '{}': expr {:?} refs invalid {:?}", fn_name, eid, l));
                }
            }
            HirExprKind::Unary { expr: inner, .. }
            | HirExprKind::IntToFloat(inner)
            | HirExprKind::Cast { expr: inner, .. }
            | HirExprKind::FieldAccess { base: inner, .. }
            | HirExprKind::Try { expr: inner, .. } => {
                if !body.exprs.contains(*inner) {
                    errs.push(format!("fn '{}': expr {:?} refs invalid {:?}", fn_name, eid, inner));
                }
            }
            HirExprKind::Binary { lhs, rhs, .. }
            | HirExprKind::Index { base: lhs, index: rhs }
            | HirExprKind::ArrayRepeat { value: lhs, count: rhs, .. } => {
                if !body.exprs.contains(*lhs) || !body.exprs.contains(*rhs) {
                    errs.push(format!("fn '{}': expr {:?} refs invalid child expr", fn_name, eid));
                }
            }
            HirExprKind::FnCall { callee, args } => {
                if !prog.fns.contains(*callee) {
                    errs.push(format!("fn '{}': expr {:?} refs invalid {:?}", fn_name, eid, callee));
                }
                for a in args {
                    if !body.exprs.contains(*a) {
                        errs.push(format!("fn '{}': expr {:?} refs invalid arg {:?}", fn_name, eid, a));
                    }
                }
            }
            HirExprKind::ThreadSpawn { callee } => {
                if !prog.fns.contains(*callee) {
                    errs.push(format!("fn '{}': expr {:?} refs invalid {:?}", fn_name, eid, callee));
                }
            }
            HirExprKind::BuiltinCall { args, .. } | HirExprKind::StdlibCall { args, .. } => {
                for a in args {
                    if !body.exprs.contains(*a) {
                        errs.push(format!("fn '{}': expr {:?} refs invalid arg {:?}", fn_name, eid, a));
                    }
                }
            }
            HirExprKind::MethodCall { recv, args, .. } => {
                if !body.exprs.contains(*recv) {
                    errs.push(format!("fn '{}': expr {:?} refs invalid recv {:?}", fn_name, eid, recv));
                }
                for a in args {
                    if !body.exprs.contains(*a) {
                        errs.push(format!("fn '{}': expr {:?} refs invalid arg {:?}", fn_name, eid, a));
                    }
                }
            }
            HirExprKind::StructConstruct { struct_id, fields } => {
                if !prog.structs.contains(*struct_id) {
                    errs.push(format!("fn '{}': expr {:?} refs invalid {:?}", fn_name, eid, struct_id));
                }
                for (_, fe) in fields {
                    if !body.exprs.contains(*fe) {
                        errs.push(format!("fn '{}': expr {:?} refs invalid field expr {:?}", fn_name, eid, fe));
                    }
                }
            }
            HirExprKind::EnumConstruct { fields, .. } => {
                for (_, fe) in fields {
                    if !body.exprs.contains(*fe) {
                        errs.push(format!("fn '{}': expr {:?} refs invalid field expr {:?}", fn_name, eid, fe));
                    }
                }
            }
            HirExprKind::ArrayLit { elems, .. } => {
                for el in elems {
                    if !body.exprs.contains(*el) {
                        errs.push(format!("fn '{}': expr {:?} refs invalid elem {:?}", fn_name, eid, el));
                    }
                }
            }
            HirExprKind::If { cond, then_stmts, then_tail, else_expr } => {
                if !body.exprs.contains(*cond) {
                    errs.push(format!("fn '{}': expr {:?} refs invalid cond {:?}", fn_name, eid, cond));
                }
                for s in then_stmts {
                    if !body.stmts.contains(*s) {
                        errs.push(format!("fn '{}': expr {:?} refs invalid stmt {:?}", fn_name, eid, s));
                    }
                }
                if let Some(t) = then_tail {
                    if !body.exprs.contains(*t) {
                        errs.push(format!("fn '{}': expr {:?} refs invalid tail {:?}", fn_name, eid, t));
                    }
                }
                if let Some(el) = else_expr {
                    if !body.exprs.contains(*el) {
                        errs.push(format!("fn '{}': expr {:?} refs invalid else {:?}", fn_name, eid, el));
                    }
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                if !body.exprs.contains(*scrutinee) {
                    errs.push(format!("fn '{}': expr {:?} refs invalid scrutinee", fn_name, eid));
                }
                for arm in arms {
                    if !body.pats.contains(arm.pat) || !body.exprs.contains(arm.body) {
                        errs.push(format!("fn '{}': expr {:?} refs invalid match arm", fn_name, eid));
                    }
                    if let Some(g) = arm.guard {
                        if !body.exprs.contains(g) {
                            errs.push(format!("fn '{}': expr {:?} refs invalid guard", fn_name, eid));
                        }
                    }
                }
            }
            HirExprKind::Block { stmts, tail } => {
                for s in stmts {
                    if !body.stmts.contains(*s) {
                        errs.push(format!("fn '{}': expr {:?} refs invalid stmt {:?}", fn_name, eid, s));
                    }
                }
                if let Some(t) = tail {
                    if !body.exprs.contains(*t) {
                        errs.push(format!("fn '{}': expr {:?} refs invalid tail {:?}", fn_name, eid, t));
                    }
                }
            }
            HirExprKind::Int(_)
            | HirExprKind::Float(_)
            | HirExprKind::Str(_)
            | HirExprKind::Bool(_)
            | HirExprKind::Unit
            | HirExprKind::MapNew { .. } => {}
        }
    }
    for &s in &body.root_stmts {
        if !body.stmts.contains(s) {
            errs.push(format!("fn '{}': root_stmts refs invalid {:?}", fn_name, s));
        }
    }
    if let Some(t) = body.tail {
        if !body.exprs.contains(t) {
            errs.push(format!("fn '{}': body tail refs invalid {:?}", fn_name, t));
        }
    }
    if let Some(er) = body.ensures_result {
        if !body.locals.contains(er) {
            errs.push(format!("fn '{}': ensures_result {:?} is out of bounds", fn_name, er));
        }
    }
    for (sid, stmt) in body.stmts.iter() {
        match &stmt.kind {
            HirStmtKind::Let { local, init } => {
                if !body.locals.contains(*local) || !body.exprs.contains(*init) {
                    errs.push(format!("fn '{}': stmt {:?} refs invalid id", fn_name, sid));
                }
            }
            HirStmtKind::Assign { target, value, .. } => {
                if !body.exprs.contains(*target) || !body.exprs.contains(*value) {
                    errs.push(format!("fn '{}': stmt {:?} refs invalid expr", fn_name, sid));
                }
            }
            HirStmtKind::Expr(e) | HirStmtKind::Return(Some(e)) => {
                if !body.exprs.contains(*e) {
                    errs.push(format!("fn '{}': stmt {:?} refs invalid expr", fn_name, sid));
                }
            }
            HirStmtKind::While { cond, body: b } => {
                if !body.exprs.contains(*cond) || b.iter().any(|s| !body.stmts.contains(*s)) {
                    errs.push(format!("fn '{}': stmt {:?} refs invalid child", fn_name, sid));
                }
            }
            HirStmtKind::ForRange { local, from, to, body: b, .. } => {
                if !body.locals.contains(*local)
                    || !body.exprs.contains(*from)
                    || !body.exprs.contains(*to)
                    || b.iter().any(|s| !body.stmts.contains(*s))
                {
                    errs.push(format!("fn '{}': stmt {:?} refs invalid child", fn_name, sid));
                }
            }
            HirStmtKind::ForIter { local, iter, body: b } => {
                if !body.locals.contains(*local)
                    || !body.exprs.contains(*iter)
                    || b.iter().any(|s| !body.stmts.contains(*s))
                {
                    errs.push(format!("fn '{}': stmt {:?} refs invalid child", fn_name, sid));
                }
            }
            HirStmtKind::Loop { body: b } | HirStmtKind::Block(b) => {
                if b.iter().any(|s| !body.stmts.contains(*s)) {
                    errs.push(format!("fn '{}': stmt {:?} refs invalid child stmt", fn_name, sid));
                }
            }
            HirStmtKind::If { cond, then_body, else_body } => {
                if !body.exprs.contains(*cond)
                    || then_body.iter().any(|s| !body.stmts.contains(*s))
                    || else_body.as_ref().is_some_and(|eb| eb.iter().any(|s| !body.stmts.contains(*s)))
                {
                    errs.push(format!("fn '{}': stmt {:?} refs invalid child", fn_name, sid));
                }
            }
            HirStmtKind::Return(None) | HirStmtKind::Break | HirStmtKind::Continue => {}
        }
    }
    for (pid, pat) in body.pats.iter() {
        if !prog.types.contains(pat.ty) {
            errs.push(format!("fn '{}': pat {:?} has invalid {:?}", fn_name, pid, pat.ty));
        }
        match &pat.kind {
            HirPatKind::Bind(l) if !body.locals.contains(*l) => {
                errs.push(format!("fn '{}': pat {:?} refs invalid {:?}", fn_name, pid, l));
            }
            HirPatKind::Variant { fields, .. } => {
                for (_, fp) in fields {
                    if !body.pats.contains(*fp) {
                        errs.push(format!("fn '{}': pat {:?} refs invalid field pat {:?}", fn_name, pid, fp));
                    }
                }
            }
            _ => {}
        }
    }
}

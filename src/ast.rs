use crate::lexer::Span;
use std::fmt;

#[derive(Clone, Debug)]
pub enum Ty {
    Int,
    Float,
    Bool,
    Str,
    Unit,
    #[allow(dead_code)]
    I32,
    #[allow(dead_code)]
    U64,
    #[allow(dead_code)]
    U32,
    #[allow(dead_code)]
    U8,
    #[allow(dead_code)]
    I64,
    #[allow(dead_code)]
    F32,
    /// A named type with optional generic arguments: `Point`, `Map[str, int]`,
    /// `Option[T]`. Argument-less names (`Point`) have `args.is_empty()`.
    /// `span` covers the name token and is ignored by `PartialEq`/`Eq`.
    Named { name: String, args: Vec<Ty>, span: Span },
    Array(Box<Ty>),
    Fixed(Box<Ty>, usize),
    /// Function type `fn(A, B) -> R`. Lowered to a closure enum before HIR.
    Fn(Vec<Ty>, Box<Ty>),
}

impl PartialEq for Ty {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Ty::Int, Ty::Int)
            | (Ty::Float, Ty::Float)
            | (Ty::Bool, Ty::Bool)
            | (Ty::Str, Ty::Str)
            | (Ty::Unit, Ty::Unit)
            | (Ty::I32, Ty::I32)
            | (Ty::U64, Ty::U64)
            | (Ty::U32, Ty::U32)
            | (Ty::U8, Ty::U8)
            | (Ty::I64, Ty::I64)
            | (Ty::F32, Ty::F32) => true,
            (Ty::Named { name: n1, args: a1, .. }, Ty::Named { name: n2, args: a2, .. }) => {
                n1 == n2 && a1 == a2
            }
            (Ty::Array(t1), Ty::Array(t2)) => t1 == t2,
            (Ty::Fixed(t1, n1), Ty::Fixed(t2, n2)) => n1 == n2 && t1 == t2,
            (Ty::Fn(p1, r1), Ty::Fn(p2, r2)) => p1 == p2 && r1 == r2,
            _ => false,
        }
    }
}

impl Eq for Ty {}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ty::Int => write!(f, "int"),
            Ty::Float => write!(f, "float"),
            Ty::Bool => write!(f, "bool"),
            Ty::Str => write!(f, "str"),
            Ty::Unit => write!(f, "()"),
            Ty::I32 => write!(f, "i32"),
            Ty::U64 => write!(f, "u64"),
            Ty::U32 => write!(f, "u32"),
            Ty::U8 => write!(f, "u8"),
            Ty::I64 => write!(f, "i64"),
            Ty::F32 => write!(f, "f32"),
            Ty::Named { name, args, .. } => {
                write!(f, "{}", name)?;
                if !args.is_empty() {
                    write!(f, "[")?;
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 { write!(f, ", ")?; }
                        write!(f, "{}", a)?;
                    }
                    write!(f, "]")?;
                }
                Ok(())
            }
            Ty::Array(t) => write!(f, "[{}]", t),
            Ty::Fixed(t, n) => write!(f, "[{}; {}]", t, n),
            Ty::Fn(params, ret) => {
                write!(f, "fn(")?;
                for (i, p) in params.iter().enumerate() {
                    if i > 0 { write!(f, ", ")?; }
                    write!(f, "{}", p)?;
                }
                write!(f, ") -> {}", ret)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add, Sub, Mul, Div, Rem,
    Eq, NotEq, Lt, Le, Gt, Ge,
    And, Or,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp { Neg, Not }

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    /// The unit value `()`. Parsed only; not yet accepted by the backend.
    Unit,
    Ident(String),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>, Span),
    Cast(Box<Expr>, Ty, Span),
    Call { callee: String, module: Option<String>, args: Vec<Expr> },
    MethodCall { recv: Box<Expr>, name: String, args: Vec<Expr>, name_span: Span },
    Index { base: Box<Expr>, index: Box<Expr> },
    /// Postfix `?`. Parsed only; not yet accepted by the backend. `q_span` is the `?` token.
    Try { expr: Box<Expr>, q_span: Span },
    Field { base: Box<Expr>, name: String },
    StructLit { name: String, fields: Vec<(String, Expr)> },
    ArrayLit(Vec<Expr>),
    ArrayRepeat { value: Box<Expr>, count: Box<Expr> },
    Match { scrutinee: Box<Expr>, arms: Vec<Arm> },
    If { cond: Box<Expr>, then: Block, else_: Option<Box<Expr>> },
    Block(Block),
    #[allow(dead_code)]
    Assign { target: Box<Expr>, op: Option<BinOp>, value: Box<Expr> },
    #[allow(dead_code)]
    Return(Option<Box<Expr>>),
    /// `name[T, ...](args)` — generic call before monomorphization.
    GenericCall { callee: String, type_args: Vec<Ty>, args: Vec<Expr> },
    /// `Name[T, ...] { fields }` — generic struct/enum literal.
    GenericStructLit { name: String, type_args: Vec<Ty>, fields: Vec<(String, Expr)> },
    /// `Name[T, ...].Variant` — generic unit variant.
    GenericValue { name: String, type_args: Vec<Ty>, member: Option<String> },
    /// `|params| body` — anonymous function before closure conversion.
    Lambda { params: Vec<(String, Option<Ty>)>, ret: Option<Ty>, body: Block },
    /// `name!(args)` — macro invocation before expansion.
    MacroCall { name: String, args: Vec<Expr> },
    /// Lifted `thread.spawn(|| { .. })`; names the generated top-level function.
    ThreadSpawn(String),
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Arm {
    pub pat: Pat,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum Pat {
    Wildcard,
    Ident(String),
    Int(i64),
    Str(String),
    Bool(bool),
    /// The unit pattern `()`. Parsed only; not yet accepted by the backend.
    Unit,
    /// `qualifier` is the written `Enum.` prefix (`Enum.Variant(..)`), if any.
    Variant { qualifier: Option<String>, name: String, fields: PatFields },
}

#[derive(Clone, Debug)]
pub enum PatFields {
    None,
    Tuple(Vec<Pat>),
    Named(Vec<(String, Pat)>),
}

pub type Block = Vec<Stmt>;

#[derive(Clone, Debug)]
pub enum Stmt {
    Let { name: String, ty: Option<Ty>, mutable: bool, init: Expr, span: Span },
    Assign { target: Expr, op: Option<BinOp>, value: Expr, span: Span, op_span: Span },
    Expr { expr: Expr, semi: bool },
    Return { value: Option<Expr>, span: Span },
    Break { span: Span },
    Continue { span: Span },
    While { cond: Expr, body: Block, span: Span },
    For { name: String, from: Expr, to: Option<Expr>, inclusive: bool, iter: Option<Expr>, body: Block, span: Span },
    Loop { body: Block, span: Span },
    If { cond: Expr, then: Block, else_: Option<Block>, span: Span },
    Block { body: Block, span: Span },
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Derive { Eq }

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum Item {
    Fn(FnDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Import { path: String, alias: String, span: Span },
}

#[derive(Clone, Debug)]
pub struct TypeParam {
    pub name: String,
    pub bounds: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct FnDecl {
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub params: Vec<(String, Ty)>,
    pub ret: Ty,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub body: Option<Block>,
    pub span: Span,
    pub export: bool,
}

#[derive(Clone, Debug)]
pub struct StructDecl {
    pub name: String,
    pub type_params: Vec<String>,
    pub fields: Vec<(String, Ty)>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct VariantDecl {
    pub name: String,
    pub fields: VariantFields,
}

#[derive(Clone, Debug)]
pub enum VariantFields {
    Unit,
    Tuple(Vec<Ty>),
    Named(Vec<(String, Ty)>),
}

#[derive(Clone, Debug)]
pub struct EnumDecl {
    pub name: String,
    pub type_params: Vec<String>,
    pub variants: Vec<VariantDecl>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct TraitMethod {
    pub name: String,
    pub params: Vec<(String, Ty)>,
    pub ret: Ty,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct TraitDecl {
    pub name: String,
    pub methods: Vec<TraitMethod>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct ImplDecl {
    pub trait_name: String,
    pub for_ty: Ty,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct MacroDecl {
    pub name: String,
    pub params: Vec<String>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub fns: Vec<FnDecl>,
    pub structs: Vec<StructDecl>,
    pub enums: Vec<EnumDecl>,
    pub imports: Vec<(String, String, Span)>, // path, alias, span
    pub traits: Vec<TraitDecl>,
    pub impls: Vec<ImplDecl>,
    pub macros: Vec<MacroDecl>,
}

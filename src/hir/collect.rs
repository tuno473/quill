//! Pass 1 — Module & Item Collection.
//!
//! Responsibilities (strictly Pass 1 only):
//! - Assign dense `ModuleId`, `StructId`, `EnumId`, `FnId` across all loaded
//!   modules in an order-independent way (handling mutual import cycles).
//! - Resolve import targets (builtin modules and user modules) and build
//!   per-module import alias tables (`E020`, `E021`).
//! - Enforce single-module uniqueness: `E022` (duplicate fn), `E023` (duplicate
//!   type), `E024` (fn/type collision).
//! - Enforce cross-module `extern fn` export uniqueness: `E028`.
//! - Reserve prelude names (`Option`, `Result`, `Some`, `None`, `Ok`, `Err`)
//!   against shadowing by user structs, enums, functions, and import aliases (`E029`).
//!
//! Pass 1 MUST NOT resolve struct fields, enum variants, or function
//! parameter/return types — that is strictly Pass 2 (`resolve.rs`).

use super::{
    ArenaId, BuiltinModule, EnsuresStrategy, EnumId, FnId, HirEnum, HirFn, HirImport, HirModule,
    HirProgram, HirStruct, ImportTarget, ModuleId, StructId,
};
use crate::ast::Program;
use crate::codegen::{c_fn_name, c_type_name, exported_symbol_error, qualify, Diagnostic};
use std::collections::{HashMap, HashSet};

/// Reserved prelude names that user items, aliases, and parameters may not shadow (`E029`).
pub const RESERVED_PRELUDE_NAMES: &[&str] = &["Option", "Result", "Some", "None", "Ok", "Err"];

pub fn is_reserved_prelude_name(name: &str) -> bool {
    RESERVED_PRELUDE_NAMES.contains(&name)
}

/// Borrowed view of one loaded AST module passed into Pass 1 and Pass 2.
#[derive(Copy, Clone)]
pub struct ModuleInput<'a> {
    pub name: &'a str,
    pub file: &'a str,
    pub program: &'a Program,
}

impl<'a> ModuleInput<'a> {
    #[allow(dead_code)]
    pub fn from_loaded(loaded: &'a [(String, Program, String)]) -> Vec<ModuleInput<'a>> {
        loaded
            .iter()
            .map(|(name, program, file)| ModuleInput {
                name: name.as_str(),
                file: file.as_str(),
                program,
            })
            .collect()
    }
}

/// Side index mapping each allocated HIR ID back to its source AST declaration.
/// Produced by Pass 1 and consumed by Pass 2 (and later Pass 3).
#[derive(Clone, Debug, Default)]
pub struct CollectIndex {
    /// `ModuleId` -> index in `inputs`.
    pub module_input: Vec<usize>,
    /// `StructId` -> `(ModuleId, index in program.structs)`.
    pub struct_ast: Vec<(ModuleId, usize)>,
    /// `EnumId` -> `(ModuleId, index in program.enums)`.
    pub enum_ast: Vec<(ModuleId, usize)>,
    /// `FnId` -> `(ModuleId, index in program.fns)`.
    pub fn_ast: Vec<(ModuleId, usize)>,
}

/// Run Pass 1 over all loaded modules.
pub fn collect_items(inputs: &[ModuleInput<'_>]) -> (HirProgram, CollectIndex, Vec<Diagnostic>) {
    let mut prog = HirProgram::new();
    let mut index = CollectIndex::default();
    let mut diags = Vec::new();

    // Sub-pass 1a: Allocate dense ModuleId for every unique module.
    for (input_idx, input) in inputs.iter().enumerate() {
        if !input.name.is_empty() && is_reserved_prelude_name(input.name) {
            diags.push(Diagnostic {
                code: "E029",
                msg: format!("module '{}' shadows a reserved prelude name", input.name),
                span: crate::lexer::Span { start: 0, end: 0, line: 1, col: 1 },
                hint: Some("rename the module file".to_string()),
                file: input.file.to_string(),
            });
            continue;
        }
        if let Some(&prev_id) = prog.module_by_name.get(input.name) {
            let prev_file = prog.modules[prev_id].file.clone();
            diags.push(Diagnostic {
                code: "E021",
                msg: format!(
                    "module '{}' is defined twice: '{}' and '{}'",
                    input.name, prev_file, input.file
                ),
                span: crate::lexer::Span { start: 0, end: 0, line: 1, col: 1 },
                hint: Some("module identity is the file stem: rename one of the files".to_string()),
                file: input.file.to_string(),
            });
            continue;
        }
        let mid = prog.modules.alloc(HirModule {
            id: ModuleId(0),
            name: input.name.to_string(),
            file: input.file.to_string(),
            imports: Vec::new(),
            import_aliases: HashMap::new(),
            imported_user_modules: Vec::new(),
            structs: Vec::new(),
            enums: Vec::new(),
            fns: Vec::new(),
            struct_by_name: HashMap::new(),
            enum_by_name: HashMap::new(),
            fn_by_name: HashMap::new(),
        });
        prog.modules[mid].id = mid;
        prog.module_by_name.insert(input.name.to_string(), mid);
        index.module_input.push(input_idx);
        if input.name.is_empty() {
            prog.root_module = Some(mid);
        }
    }

    // Sub-pass 1b: Resolve imports and build per-module alias tables.
    // All ModuleIds exist before this loop, so import cycles resolve cleanly.
    let mod_count = prog.modules.len();
    for m_idx in 0..mod_count {
        let mid = ModuleId::from_index(m_idx);
        let input = inputs[index.module_input[m_idx]];
        let mut imports = Vec::new();
        let mut aliases: HashMap<String, ImportTarget> = HashMap::new();
        let mut user_mods: Vec<ModuleId> = Vec::new();

        for (path, alias, span) in &input.program.imports {
            if is_reserved_prelude_name(alias) {
                diags.push(Diagnostic {
                    code: "E029",
                    msg: format!("import alias '{}' shadows a reserved prelude name", alias),
                    span: *span,
                    hint: Some("choose a different alias for this import".to_string()),
                    file: input.file.to_string(),
                });
                continue;
            }
            if aliases.contains_key(alias) {
                diags.push(Diagnostic {
                    code: "E021",
                    msg: format!("import alias '{}' is already defined in this module", alias),
                    span: *span,
                    hint: Some("use `as <unique_name>` to give each import a distinct alias".to_string()),
                    file: input.file.to_string(),
                });
                continue;
            }
            let target = if let Some(bm) = BuiltinModule::from_name(path) {
                ImportTarget::Builtin(bm)
            } else {
                let stem = path.rsplit('/').next().unwrap_or(path).trim_end_matches(".quill");
                if stem.is_empty() {
                    diags.push(Diagnostic {
                        code: "E020",
                        msg: format!("cannot find module '{}'", path),
                        span: *span,
                        hint: Some(
                            "expected <name>.quill next to the importing file or in src/"
                                .to_string(),
                        ),
                        file: input.file.to_string(),
                    });
                    continue;
                }
                if let Some(&target_mid) = prog.module_by_name.get(stem) {
                    user_mods.push(target_mid);
                    ImportTarget::User(target_mid)
                } else {
                    diags.push(Diagnostic {
                        code: "E020",
                        msg: format!("cannot find module '{}'", path),
                        span: *span,
                        hint: Some(
                            "expected <name>.quill next to the importing file or in src/"
                                .to_string(),
                        ),
                        file: input.file.to_string(),
                    });
                    continue;
                }
            };
            aliases.insert(alias.clone(), target);
            imports.push(HirImport {
                path: path.clone(),
                alias: alias.clone(),
                target,
                span: *span,
            });
        }
        user_mods.sort();
        user_mods.dedup();
        let m = &mut prog.modules[mid];
        m.imports = imports;
        m.import_aliases = aliases;
        m.imported_user_modules = user_mods;
    }

    // Sub-pass 1c: Register struct, enum, and function headers (names & IDs only).
    let mut exported_names: HashMap<String, ModuleId> = HashMap::new();
    for m_idx in 0..mod_count {
        let mid = ModuleId::from_index(m_idx);
        let input = inputs[index.module_input[m_idx]];
        let mod_name = input.name;
        let file = input.file;

        let mut ty_names: HashSet<&str> = HashSet::new();
        let mut fn_names: HashSet<&str> = HashSet::new();

        for (s_idx, s) in input.program.structs.iter().enumerate() {
            if is_reserved_prelude_name(&s.name) {
                diags.push(Diagnostic {
                    code: "E029",
                    msg: format!("struct '{}' shadows a reserved prelude name", s.name),
                    span: s.span,
                    hint: Some("rename the struct".to_string()),
                    file: file.to_string(),
                });
                continue;
            }
            if !ty_names.insert(s.name.as_str()) {
                diags.push(Diagnostic {
                    code: "E023",
                    msg: format!("type '{}' is defined twice", s.name),
                    span: s.span,
                    hint: Some("rename one of them".to_string()),
                    file: file.to_string(),
                });
                continue;
            }
            let c_name = format!("Q_{}", c_type_name(&qualify(mod_name, &s.name)));
            let sid = prog.structs.alloc(HirStruct {
                id: StructId(0),
                module: mid,
                name: s.name.clone(),
                c_name,
                fields: Vec::new(),
                span: s.span,
            });
            prog.structs[sid].id = sid;
            let m = &mut prog.modules[mid];
            m.structs.push(sid);
            m.struct_by_name.insert(s.name.clone(), sid);
            index.struct_ast.push((mid, s_idx));
        }

        for (e_idx, e) in input.program.enums.iter().enumerate() {
            if is_reserved_prelude_name(&e.name) {
                diags.push(Diagnostic {
                    code: "E029",
                    msg: format!("enum '{}' shadows a reserved prelude name", e.name),
                    span: e.span,
                    hint: Some("rename the enum".to_string()),
                    file: file.to_string(),
                });
                continue;
            }
            if !ty_names.insert(e.name.as_str()) {
                diags.push(Diagnostic {
                    code: "E023",
                    msg: format!("type '{}' is defined twice", e.name),
                    span: e.span,
                    hint: Some("rename one of them".to_string()),
                    file: file.to_string(),
                });
                continue;
            }
            let c_name = format!("Q_{}", c_type_name(&qualify(mod_name, &e.name)));
            let eid = prog.enums.alloc(HirEnum {
                id: EnumId(0),
                module: mid,
                name: e.name.clone(),
                c_name,
                variants: Vec::new(),
                span: e.span,
            });
            prog.enums[eid].id = eid;
            let m = &mut prog.modules[mid];
            m.enums.push(eid);
            m.enum_by_name.insert(e.name.clone(), eid);
            index.enum_ast.push((mid, e_idx));
        }

        for (f_idx, f) in input.program.fns.iter().enumerate() {
            if is_reserved_prelude_name(&f.name) {
                diags.push(Diagnostic {
                    code: "E029",
                    msg: format!("function '{}' shadows a reserved prelude name", f.name),
                    span: f.span,
                    hint: Some("rename the function".to_string()),
                    file: file.to_string(),
                });
                continue;
            }
            if !fn_names.insert(f.name.as_str()) {
                diags.push(Diagnostic {
                    code: "E022",
                    msg: format!("function '{}' is defined twice", f.name),
                    span: f.span,
                    hint: Some("rename one of them".to_string()),
                    file: file.to_string(),
                });
                continue;
            }
            if ty_names.contains(f.name.as_str()) {
                diags.push(Diagnostic {
                    code: "E024",
                    msg: format!("'{}' is both a function and a type", f.name),
                    span: f.span,
                    hint: Some("rename one of them".to_string()),
                    file: file.to_string(),
                });
                continue;
            }
            let mut is_export = f.export;
            if is_export {
                if let Some(msg) = exported_symbol_error(&f.name) {
                    diags.push(Diagnostic {
                        code: "E032",
                        msg,
                        span: f.span,
                        hint: Some(
                            "rename the exported function to a valid, non-reserved C identifier"
                                .to_string(),
                        ),
                        file: file.to_string(),
                    });
                    is_export = false;
                }
            }
            let c_name = if is_export {
                if let Some(&prev_mid) = exported_names.get(&f.name) {
                    if prev_mid != mid {
                        let prev_name = prog.modules[prev_mid].name.clone();
                        diags.push(Diagnostic {
                            code: "E028",
                            msg: format!(
                                "exported extern fn '{}' is defined in multiple modules ('{}' and '{}')",
                                f.name, prev_name, mod_name
                            ),
                            span: f.span,
                            hint: Some(
                                "rename one of the exported functions so C ABI symbols are unique"
                                    .to_string(),
                            ),
                            file: file.to_string(),
                        });
                        // Keep the duplicate registered as non-exported so Pass 2/3 can
                        // still check its signature and local calls without cascading E110.
                        is_export = false;
                        c_fn_name(mod_name, &f.name)
                    } else {
                        f.name.clone()
                    }
                } else {
                    exported_names.insert(f.name.clone(), mid);
                    f.name.clone()
                }
            } else {
                c_fn_name(mod_name, &f.name)
            };
            let ret_placeholder = prog.types.unit;
            let fid = prog.fns.alloc(HirFn {
                id: FnId(0),
                module: mid,
                name: f.name.clone(),
                c_name,
                export: is_export,
                has_body: f.body.is_some(),
                param_sigs: Vec::new(),
                params: Vec::new(),
                ret: ret_placeholder,
                borrow: Vec::new(),
                ensures_strategy: EnsuresStrategy::None,
                body: None,
                requires: Vec::new(),
                ensures: Vec::new(),
                span: f.span,
            });
            prog.fns[fid].id = fid;
            let m = &mut prog.modules[mid];
            m.fns.push(fid);
            m.fn_by_name.insert(f.name.clone(), fid);
            index.fn_ast.push((mid, f_idx));
        }
    }

    (prog, index, diags)
}

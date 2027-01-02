//! Read-only Model Context Protocol server for Quill.
//!
//! Newline-delimited JSON-RPC 2.0 over stdio. Every tool is read-only: no
//! writes, no subprocesses and no network. Paths are confined to the workspace.

use crate::codegen::Diagnostic;
use crate::ast::Program;
use crate::lint::Lint;
use crate::lsp::{jstr, parse_json, J};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

const PROTOCOL_VERSIONS: &[&str] = &[
    "2026-07-28",
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];
const FALLBACK_VERSION: &str = "2025-11-25";
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_REPORT_BYTES: usize = 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 8;
const MAX_CYCLES: usize = 64;
const MAX_CYCLE_STEPS: usize = 250_000;
const TTL_MS: u64 = 86_400_000;
const SERVER_INFO_META: &str = "io.modelcontextprotocol/serverInfo";
const DEFAULT_ENTRY: &str = "src/main.quill";
const SKILL_NAMES: &[&str] = &["cli", "mcp", "errors", "testing", "projects", "language"];
const TOOL_NAMES: &[&str] = &[
    "quill_context",
    "quill_check",
    "quill_verify",
    "quill_symbols",
    "quill_ast",
    "quill_format",
    "quill_skills",
    "quill_dependencies",
    "quill_impact",
];
const INSTRUCTIONS: &str = "Quill read-only workspace tools: inspect project context, typecheck, verify with lints, symbols, AST, format preview, module dependencies, impact analysis and bundled skills. Paths are relative to the workspace root and confined to it. No tool writes files, runs programs or uses the network. Start with quill_context, fix the first diagnostic, then re-run quill_check or quill_verify.";

const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;

enum Line {
    Eof,
    Line(Vec<u8>),
    TooLong,
}

/// Reads one newline-terminated line while buffering at most `cap` bytes.
/// Oversized lines are drained to the next newline without being kept.
fn read_line_capped<R: BufRead>(r: &mut R, cap: usize) -> io::Result<Line> {
    let mut buf: Vec<u8> = Vec::new();
    let mut too_long = false;
    // One extra raw byte allows a CRLF terminator without counting its CR.
    let hard = cap.saturating_add(1);
    loop {
        let avail = r.fill_buf()?;
        if avail.is_empty() {
            if buf.is_empty() && !too_long {
                return Ok(Line::Eof);
            }
            if !too_long {
                if buf.last() == Some(&b'\r') {
                    buf.pop();
                }
                if buf.len() > cap {
                    too_long = true;
                    buf.clear();
                }
            }
            return Ok(if too_long { Line::TooLong } else { Line::Line(buf) });
        }
        if let Some(pos) = avail.iter().position(|&b| b == b'\n') {
            if !too_long {
                if buf.len() + pos > hard {
                    too_long = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(&avail[..pos]);
                    if buf.last() == Some(&b'\r') {
                        buf.pop();
                    }
                    if buf.len() > cap {
                        too_long = true;
                        buf.clear();
                    }
                }
            }
            r.consume(pos + 1);
            return Ok(if too_long { Line::TooLong } else { Line::Line(buf) });
        }
        let n = avail.len();
        if !too_long {
            if buf.len() + n > hard {
                too_long = true;
                buf.clear();
            } else {
                buf.extend_from_slice(avail);
            }
        }
        r.consume(n);
    }
}

fn rpc_result(id: &J, fields: &str) -> String {
    let mut inner = String::new();
    if !fields.is_empty() {
        inner.push_str(fields);
        inner.push(',');
    }
    inner.push_str(&format!(
        "\"resultType\":\"complete\",\"_meta\":{{\"{}\":{{\"name\":\"quill\",\"version\":\"{}\"}}}}",
        SERVER_INFO_META,
        crate::VERSION
    ));
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{{}}}}}", id.raw(), inner)
}

fn rpc_error(id: &J, code: i32, message: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":{},\"message\":{}}}}}",
        id.raw(),
        code,
        jstr(message)
    )
}

fn sanitize(root: &Path, s: &str) -> String {
    let r = root.to_string_lossy();
    if r.len() <= 1 {
        return s.to_string();
    }
    s.replace(&*r, ".")
}

fn clean_diags(ws: &Path, errs: &[Diagnostic]) -> Vec<Diagnostic> {
    errs.iter()
        .map(|d| Diagnostic {
            code: d.code,
            msg: sanitize(ws, &d.msg),
            span: d.span,
            hint: d.hint.as_ref().map(|h| sanitize(ws, h)),
            file: d.file.clone(),
        })
        .collect()
}

fn clean_lints(ws: &Path, lints: &[Lint]) -> Vec<Lint> {
    lints
        .iter()
        .map(|l| Lint {
            code: l.code,
            msg: sanitize(ws, &l.msg),
            span: l.span,
            file: l.file.clone(),
        })
        .collect()
}

/// Validate a relative workspace path and resolve it without following
/// symlinks. Rejects absolute paths, `..`, NUL and any symlinked component.
fn resolve_file(ws: &Path, raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("argument 'file' must not be empty".into());
    }
    if raw.contains('\0') {
        return Err("argument 'file' contains a NUL byte".into());
    }
    let p = Path::new(raw);
    if p.is_absolute() {
        return Err(format!("absolute path rejected: {}", raw));
    }
    let mut rel = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(c) => rel.push(c),
            Component::CurDir => {}
            Component::ParentDir => return Err(format!("path traversal rejected: {}", raw)),
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!("absolute path rejected: {}", raw))
            }
        }
    }
    if rel.as_os_str().is_empty() {
        return Err("argument 'file' must name a file".into());
    }
    let mut cur = ws.to_path_buf();
    let mut exists = true;
    for comp in rel.components() {
        cur.push(comp);
        if !exists {
            continue;
        }
        match fs::symlink_metadata(&cur) {
            Ok(md) => {
                if md.file_type().is_symlink() {
                    return Err(format!("symbolic link rejected: {}", raw));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => exists = false,
            Err(_) => return Err(format!("cannot inspect '{}'", raw)),
        }
    }
    if exists {
        // Single-open validation on the same kind of handle the reader uses:
        // rejects symlinks, FIFOs/devices, hard links, oversized files and
        // (on Linux) any fd whose real path leaves the workspace even if an
        // ancestor was swapped after the lstat walk above.
        match crate::open_source_in_root(&cur, ws) {
            Ok(opened) => return Ok(opened.real),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(cur),
            Err(e) => return Err(sanitize(ws, &e.to_string())),
        }
    }
    Ok(cur)
}

fn read_source(ws: &Path, entry: &Path) -> Result<String, String> {
    let rel = crate::relative_path(ws, &entry.to_string_lossy());
    match crate::read_source_in_root(entry, ws) {
        Ok((_, src)) => Ok(src),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            Err(format!("cannot read '{}': file not found", rel))
        }
        Err(e) => Err(format!("cannot read '{}': {}", rel, sanitize(ws, &e.to_string()))),
    }
}

/* ---------------- module graph, impact and load cache ---------------- */

struct CachedLoad {
    loaded: Vec<(String, Program, String)>,
    files: Vec<(PathBuf, String)>,
    imports: BTreeMap<(String, String), String>,
}

struct CacheEntry {
    ws: PathBuf,
    entry: PathBuf,
    data: Rc<CachedLoad>,
}

#[derive(Default)]
struct LoadCache {
    entries: Vec<CacheEntry>,
    hits: usize,
    misses: usize,
    evictions: usize,
}

#[derive(Default)]
struct ServerState {
    cache: LoadCache,
}

/// Resolve one import the same way `load_programs` does, using confined
/// single-open checks. `Ok(None)` means a builtin module.
fn resolve_import_target(ws: &Path, importer: &Path, path: &str) -> Result<Option<PathBuf>, ()> {
    if crate::BUILTIN_MODULES.contains(&path) {
        return Ok(None);
    }
    if crate::import_path_lexically_unsafe(path) {
        return Err(());
    }
    let root = crate::canonical_root(ws);
    let dir = importer.parent().unwrap_or(&root);
    let candidates = [
        dir.join(format!("{}.quill", path)),
        dir.join(path).join("mod.quill"),
        root.join("src").join(format!("{}.quill", path)),
    ];
    for c in candidates {
        match crate::open_source_in_root(&c, &root) {
            Ok(opened) => return Ok(Some(opened.real)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(()),
        }
    }
    Err(())
}

fn resolve_all_imports(
    ws: &Path,
    loaded: &[(String, Program, String)],
) -> Result<BTreeMap<(String, String), String>, ()> {
    let mut out = BTreeMap::new();
    for (_, prog, file) in loaded {
        let importer = Path::new(file);
        for (path, _, _) in &prog.imports {
            if let Some(real) = resolve_import_target(ws, importer, path)? {
                out.insert(
                    (file.clone(), path.clone()),
                    real.to_string_lossy().to_string(),
                );
            }
        }
    }
    Ok(out)
}

fn cache_entry_valid(e: &CacheEntry) -> bool {
    for (path, src) in &e.data.files {
        match crate::read_source_in_root(path, &e.ws) {
            Ok((real, current)) => {
                if real != *path || current != *src {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    match resolve_all_imports(&e.ws, &e.data.loaded) {
        Ok(imports) => imports == e.data.imports,
        Err(_) => false,
    }
}

/// Load the entry program graph, reusing a cached successful load only when
/// the workspace, entry, exact file contents and resolved imports all match.
fn load_cached(
    ws: &Path,
    entry: &Path,
    state: &mut ServerState,
) -> Result<Rc<CachedLoad>, Vec<Diagnostic>> {
    if let Some(pos) = state
        .cache
        .entries
        .iter()
        .position(|e| e.ws == ws && e.entry == entry)
    {
        if cache_entry_valid(&state.cache.entries[pos]) {
            state.cache.hits += 1;
            let e = state.cache.entries.remove(pos);
            let data = e.data.clone();
            state.cache.entries.push(e);
            return Ok(data);
        }
        state.cache.entries.remove(pos);
    }
    state.cache.misses += 1;
    let loaded = crate::load_programs(entry, ws)?;
    let mut files: Vec<(PathBuf, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut cacheable = true;
    for (_, _, file) in &loaded {
        if file.is_empty() || !seen.insert(file.clone()) {
            continue;
        }
        match crate::read_source_in_root(Path::new(file), ws) {
            Ok((real, src)) => files.push((real, src)),
            Err(_) => {
                cacheable = false;
                break;
            }
        }
    }
    let imports = match resolve_all_imports(ws, &loaded) {
        Ok(m) => m,
        Err(_) => {
            cacheable = false;
            BTreeMap::new()
        }
    };
    let data = Rc::new(CachedLoad { loaded, files, imports });
    if cacheable && !data.files.is_empty() {
        if state.cache.entries.len() >= MAX_CACHE_ENTRIES {
            state.cache.entries.remove(0);
            state.cache.evictions += 1;
        }
        state.cache.entries.push(CacheEntry {
            ws: ws.to_path_buf(),
            entry: entry.to_path_buf(),
            data: data.clone(),
        });
    }
    Ok(data)
}

#[derive(Clone)]
struct DeclInfo {
    name: String,
    kind: &'static str,
    line: u32,
    col: u32,
}

struct ModuleGraph {
    entry: String,
    files: Vec<String>,
    modules: BTreeMap<String, String>,
    file_paths: BTreeMap<String, String>,
    imports: BTreeMap<String, BTreeSet<String>>,
    dependents: BTreeMap<String, BTreeSet<String>>,
    functions: BTreeMap<String, usize>,
    structs: BTreeMap<String, usize>,
    enums: BTreeMap<String, usize>,
    exports: BTreeMap<String, usize>,
    decls: BTreeMap<String, Vec<DeclInfo>>,
}

fn build_graph(
    ws: &Path,
    entry: &Path,
    loaded: &[(String, Program, String)],
) -> ModuleGraph {
    let entry_rel = crate::relative_path(ws, &entry.to_string_lossy());
    let mut progs: BTreeMap<String, &Program> = BTreeMap::new();
    let mut file_paths: BTreeMap<String, String> = BTreeMap::new();
    let mut modules: BTreeMap<String, String> = BTreeMap::new();
    for (m, prog, file) in loaded {
        let rel = crate::relative_path(ws, file);
        if progs.contains_key(&rel) {
            continue;
        }
        progs.insert(rel.clone(), prog);
        file_paths.insert(rel.clone(), file.clone());
        modules.insert(rel, if m.is_empty() { "::".to_string() } else { m.clone() });
    }
    let files: Vec<String> = progs.keys().cloned().collect();
    let mut imports: BTreeMap<String, BTreeSet<String>> =
        files.iter().map(|f| (f.clone(), BTreeSet::new())).collect();
    let mut dependents: BTreeMap<String, BTreeSet<String>> =
        files.iter().map(|f| (f.clone(), BTreeSet::new())).collect();
    let mut functions = BTreeMap::new();
    let mut structs = BTreeMap::new();
    let mut enums = BTreeMap::new();
    let mut exports = BTreeMap::new();
    let mut decls = BTreeMap::new();
    for rel in &files {
        let prog = progs.get(rel).unwrap();
        functions.insert(rel.clone(), prog.fns.len());
        structs.insert(rel.clone(), prog.structs.len());
        enums.insert(rel.clone(), prog.enums.len());
        exports.insert(rel.clone(), prog.fns.iter().filter(|f| f.export).count());
        let mut list = Vec::new();
        for f in &prog.fns {
            list.push(DeclInfo {
                name: f.name.clone(),
                kind: "function",
                line: f.span.line,
                col: f.span.col,
            });
        }
        for s in &prog.structs {
            list.push(DeclInfo {
                name: s.name.clone(),
                kind: "struct",
                line: s.span.line,
                col: s.span.col,
            });
        }
        for e in &prog.enums {
            list.push(DeclInfo {
                name: e.name.clone(),
                kind: "enum",
                line: e.span.line,
                col: e.span.col,
            });
        }
        list.sort_by(|a, b| {
            (a.line, a.col, a.kind, &a.name).cmp(&(b.line, b.col, b.kind, &b.name))
        });
        decls.insert(rel.clone(), list);
        let importer = Path::new(&file_paths[rel]);
        for (path, _, _) in &prog.imports {
            if let Ok(Some(real)) = resolve_import_target(ws, importer, path) {
                let target_rel = crate::relative_path(ws, &real.to_string_lossy());
                if imports.contains_key(&target_rel) {
                    imports.get_mut(rel).unwrap().insert(target_rel.clone());
                    dependents.get_mut(&target_rel).unwrap().insert(rel.clone());
                }
            }
        }
    }
    ModuleGraph {
        entry: entry_rel,
        files,
        modules,
        file_paths,
        imports,
        dependents,
        functions,
        structs,
        enums,
        exports,
        decls,
    }
}

fn decl_json(d: &DeclInfo) -> String {
    format!(
        "{{\"name\":{},\"kind\":\"{}\",\"line\":{},\"col\":{}}}",
        jstr(&d.name),
        d.kind,
        d.line,
        d.col
    )
}

fn adjacency(g: &ModuleGraph) -> Vec<Vec<usize>> {
    let index: BTreeMap<&str, usize> = g
        .files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.as_str(), i))
        .collect();
    g.files
        .iter()
        .map(|rel| {
            g.imports
                .get(rel)
                .map(|tos| {
                    tos.iter()
                        .filter_map(|t| index.get(t.as_str()).copied())
                        .collect()
                })
                .unwrap_or_default()
        })
        .collect()
}

/// Enumerate elementary cycles with a deterministic bounded DFS: each cycle
/// starts at its lexicographically smallest node (in sorted file order).
fn find_cycles(adj: &[Vec<usize>], max_cycles: usize, max_steps: usize) -> (Vec<Vec<usize>>, bool) {
    let n = adj.len();
    let mut cycles: Vec<Vec<usize>> = Vec::new();
    let mut seen: BTreeSet<Vec<usize>> = BTreeSet::new();
    let mut steps = 0usize;
    let mut truncated = false;
    for start in 0..n {
        if truncated {
            break;
        }
        let mut path = vec![start];
        let mut on_path = vec![false; n];
        on_path[start] = true;
        let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
        while let Some((u, idx)) = stack.last().copied() {
            steps += 1;
            if steps > max_steps {
                truncated = true;
                break;
            }
            if idx >= adj[u].len() {
                stack.pop();
                let popped = path.pop().unwrap();
                on_path[popped] = false;
                continue;
            }
            stack.last_mut().unwrap().1 += 1;
            let v = adj[u][idx];
            if v == start {
                let cyc = path.clone();
                if seen.insert(cyc.clone()) {
                    cycles.push(cyc);
                    if cycles.len() >= max_cycles {
                        truncated = true;
                        break;
                    }
                }
            } else if v > start && !on_path[v] {
                path.push(v);
                on_path[v] = true;
                stack.push((v, 0));
            }
        }
    }
    cycles.sort();
    cycles.dedup();
    (cycles, truncated)
}

fn dependencies_json(entry: &Path, ws: &Path, loaded: &[(String, Program, String)]) -> String {
    let g = build_graph(ws, entry, loaded);
    let modules: Vec<String> = g
        .files
        .iter()
        .map(|rel| {
            let list = |set: Option<&BTreeSet<String>>| {
                set.map(|s| {
                    s.iter()
                        .map(|v| jstr(v))
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default()
            };
            format!(
                "{{\"file\":{},\"module\":{},\"imports\":[{}],\"dependents\":[{}],\"functions\":{},\"structs\":{},\"enums\":{},\"exports\":{}}}",
                jstr(rel),
                jstr(&g.modules[rel]),
                list(g.imports.get(rel)),
                list(g.dependents.get(rel)),
                g.functions.get(rel).copied().unwrap_or(0),
                g.structs.get(rel).copied().unwrap_or(0),
                g.enums.get(rel).copied().unwrap_or(0),
                g.exports.get(rel).copied().unwrap_or(0)
            )
        })
        .collect();
    let mut edges = Vec::new();
    for (from, tos) in &g.imports {
        for to in tos {
            edges.push(format!("{{\"from\":{},\"to\":{}}}", jstr(from), jstr(to)));
        }
    }
    let adj = adjacency(&g);
    let (cycles_idx, truncated) = find_cycles(&adj, MAX_CYCLES, MAX_CYCLE_STEPS);
    let cycles: Vec<String> = cycles_idx
        .iter()
        .map(|cyc| {
            let items: Vec<String> = cyc.iter().map(|&i| jstr(&g.files[i])).collect();
            format!("[{}]", items.join(","))
        })
        .collect();
    format!(
        "{{\"schema\":\"quill-dependencies/1\",\"entry\":{},\"modules\":[{}],\"edges\":[{}],\"cycles\":[{}],\"cyclesTruncated\":{}}}",
        jstr(&g.entry),
        modules.join(","),
        edges.join(","),
        cycles.join(","),
        truncated
    )
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_ident_boundary(line: &str, idx: usize, len: usize) -> bool {
    let before = line[..idx].chars().next_back();
    let after = line[idx + len..].chars().next();
    !before.map(is_ident_char).unwrap_or(false) && !after.map(is_ident_char).unwrap_or(false)
}

fn impact_json(
    entry: &Path,
    changed_file: &Path,
    ws: &Path,
    loaded: &[(String, Program, String)],
    symbol: Option<&str>,
) -> Result<String, ToolError> {
    let g = build_graph(ws, entry, loaded);
    let changed = crate::relative_path(ws, &changed_file.to_string_lossy());
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut queue: Vec<String> = vec![changed.clone()];
    seen.insert(changed.clone());
    while let Some(cur) = queue.pop() {
        if let Some(deps) = g.dependents.get(&cur) {
            for d in deps {
                if seen.insert(d.clone()) {
                    queue.push(d.clone());
                }
            }
        }
    }
    seen.remove(&changed);
    let affected_modules: Vec<String> = seen.into_iter().collect();
    let decls = g.decls.get(&changed).cloned().unwrap_or_default();
    let mut out = format!(
        "{{\"schema\":\"quill-impact/1\",\"entry\":{},\"changed\":{},\"affected_modules\":[{}],\"affected_symbols\":[{}]",
        jstr(&g.entry),
        jstr(&changed),
        affected_modules
            .iter()
            .map(|s| jstr(s))
            .collect::<Vec<_>>()
            .join(","),
        decls.iter().map(decl_json).collect::<Vec<_>>().join(",")
    );
    if let Some(sym) = symbol {
        let Some(decl) = decls.iter().find(|d| d.name == sym) else {
            return Err(ToolError::invalid(format!(
                "symbol '{}' is not declared in '{}'",
                sym, changed
            )));
        };
        let mut refs = Vec::new();
        for rel in &affected_modules {
            let Some(path) = g.file_paths.get(rel) else {
                continue;
            };
            let src = crate::read_source_in_root(Path::new(path), ws)
                .map_err(|e| {
                    ToolError::operation(format!(
                        "cannot read '{}': {}",
                        rel,
                        sanitize(ws, &e.to_string())
                    ))
                })?
                .1;
            for (lineno, line) in src.lines().enumerate() {
                for (idx, _) in line.match_indices(sym) {
                    if is_ident_boundary(line, idx, sym.len()) {
                        let col = line[..idx].chars().count() + 1;
                        refs.push(format!(
                            "{{\"file\":{},\"line\":{},\"col\":{}}}",
                            jstr(rel),
                            lineno + 1,
                            col
                        ));
                    }
                }
            }
        }
        out.push_str(&format!(
            ",\"symbol\":{},\"symbolImpact\":\"conservative-name-match\",\"references\":[{}]",
            decl_json(decl),
            refs.join(",")
        ));
    }
    out.push('}');
    Ok(out)
}

fn check_obj_keys(obj: &[(String, J)]) -> Result<(), String> {
    let mut seen = HashSet::new();
    for (k, _) in obj {
        if !seen.insert(k.as_str()) {
            return Err(format!("duplicate key '{}'", k));
        }
    }
    Ok(())
}

fn negotiate_version(requested: Option<&J>) -> &'static str {
    if let Some(s) = requested.and_then(|v| v.as_str()) {
        if let Some(found) = PROTOCOL_VERSIONS.iter().find(|v| **v == s) {
            return found;
        }
    }
    FALLBACK_VERSION
}

fn initialize_fields(params: &[(String, J)]) -> String {
    let requested = params
        .iter()
        .find(|(k, _)| k == "protocolVersion")
        .map(|(_, v)| v);
    format!(
        "\"protocolVersion\":\"{}\",\"capabilities\":{{\"tools\":{{}}}},\"serverInfo\":{{\"name\":\"quill\",\"version\":\"{}\"}},\"instructions\":{}",
        negotiate_version(requested),
        crate::VERSION,
        jstr(INSTRUCTIONS)
    )
}

fn discover_fields() -> String {
    let versions = PROTOCOL_VERSIONS
        .iter()
        .map(|v| format!("\"{}\"", v))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "\"supportedVersions\":[{}],\"capabilities\":{{\"tools\":{{}}}},\"instructions\":{},\"ttlMs\":{},\"cacheScope\":\"private\"",
        versions,
        jstr(INSTRUCTIONS),
        TTL_MS
    )
}

fn tool_def(name: &str, description: &str, props: &str) -> String {
    format!(
        "{{\"name\":\"{}\",\"description\":{},\"inputSchema\":{{\"type\":\"object\",\"properties\":{{{}}},\"additionalProperties\":false}},\"annotations\":{{\"readOnlyHint\":true,\"openWorldHint\":false}}}}",
        name,
        jstr(description),
        props
    )
}

fn tools_json() -> String {
    let file_prop = "\"file\":{\"type\":\"string\",\"minLength\":1,\"description\":\"Workspace-relative .quill file (default: src/main.quill)\"}";
    let ast_props = format!(
        "{},\"full\":{{\"type\":\"boolean\",\"description\":\"Include spans and function bodies (default: false)\"}}",
        file_prop
    );
    let skills_props = "\"reference\":{\"type\":\"string\",\"enum\":[\"cli\",\"mcp\",\"errors\",\"testing\",\"projects\",\"language\"],\"description\":\"Skill reference name; omit for the main skill\"}";
    let impact_props = format!(
        "{},\"symbol\":{{\"type\":\"string\",\"minLength\":1,\"description\":\"Optional declaration in the changed file; adds conservative name-match references\"}}",
        file_prop
    );
    [
        tool_def(
            "quill_context",
            "Return the project map (quill-context/1): manifest, modules, symbols, tests, examples and canonical commands. Read-only; paths are workspace-relative.",
            file_prop,
        ),
        tool_def(
            "quill_check",
            "Typecheck a Quill file and return quill-diagnostics/1 (command check). Read-only; does not invoke a C compiler.",
            file_prop,
        ),
        tool_def(
            "quill_verify",
            "Typecheck plus static lints (W001 unused local, W002 unreachable code, W003 unused parameter) and return quill-diagnostics/1 (command verify). ok is true when errors is 0, even with warnings. Read-only.",
            file_prop,
        ),
        tool_def(
            "quill_symbols",
            "Return the project symbol index (quill-symbols/1) for a file and its imports. Read-only.",
            file_prop,
        ),
        tool_def(
            "quill_ast",
            "Parse one Quill file and return its AST wrapped as quill-ast/1. Syntax only; imports are not loaded. Set full to include spans and bodies. Read-only.",
            &ast_props,
        ),
        tool_def(
            "quill_format",
            "Preview indentation formatting (quill-fmt/1). Never writes files: written is always false and formatted holds the indentation-normalized source.",
            file_prop,
        ),
        tool_def(
            "quill_skills",
            "Return the bundled Quill agent skill (quill-skills/1): the main skill by default or one reference (cli, mcp, errors, testing, projects, language).",
            skills_props,
        ),
        tool_def(
            "quill_dependencies",
            "Return the resolved module dependency graph (quill-dependencies/1): workspace-relative modules with imports, dependents, symbol counts, sorted edges and cycles. Read-only; load/parse failure returns quill-diagnostics/1 with command dependencies.",
            file_prop,
        ),
        tool_def(
            "quill_impact",
            "Return impact analysis for a changed file (quill-impact/1): reverse-transitive affected modules, declarations in the changed file, and with symbol the declaration plus conservative name-match references. Read-only; an unknown symbol is a tool-level error and load/parse failure returns quill-diagnostics/1 with command impact.",
            &impact_props,
        ),
    ]
    .join(",")
}

fn tools_list_fields() -> String {
    format!(
        "\"tools\":[{}],\"ttlMs\":{},\"cacheScope\":\"public\"",
        tools_json(),
        TTL_MS
    )
}

struct ToolArgs {
    file: Option<String>,
    full: Option<bool>,
    reference: Option<String>,
    symbol: Option<String>,
}

fn parse_tool_args(tool: &str, obj: &[(String, J)]) -> Result<ToolArgs, String> {
    let allowed: &[&str] = match tool {
        "quill_ast" => &["file", "full"],
        "quill_skills" => &["reference"],
        "quill_impact" => &["file", "symbol"],
        _ => &["file"],
    };
    let mut out = ToolArgs {
        file: None,
        full: None,
        reference: None,
        symbol: None,
    };
    check_obj_keys(obj)?;
    for (k, v) in obj {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("unknown argument '{}' for {}", k, tool));
        }
        match k.as_str() {
            "file" => match v.as_str() {
                Some(s) if !s.is_empty() => out.file = Some(s.to_string()),
                Some(_) => return Err("argument 'file' must not be empty".into()),
                None => return Err("argument 'file' must be a string".into()),
            },
            "full" => match v.as_bool() {
                Some(b) => out.full = Some(b),
                None => return Err("argument 'full' must be a boolean".into()),
            },
            "reference" => match v.as_str() {
                Some(s) if SKILL_NAMES.contains(&s) => out.reference = Some(s.to_string()),
                Some(s) => return Err(format!("unknown skill reference '{}'", s)),
                None => return Err("argument 'reference' must be a string".into()),
            },
            "symbol" => match v.as_str() {
                Some(s) if !s.is_empty() => out.symbol = Some(s.to_string()),
                Some(_) => return Err("argument 'symbol' must not be empty".into()),
                None => return Err("argument 'symbol' must be a string".into()),
            },
            _ => unreachable!(),
        }
    }
    Ok(out)
}

struct ToolError {
    exit_code: Option<i32>,
    message: String,
}

impl ToolError {
    fn operation(msg: impl Into<String>) -> Self {
        ToolError {
            exit_code: Some(1),
            message: msg.into(),
        }
    }

    fn invalid(msg: impl Into<String>) -> Self {
        ToolError {
            exit_code: None,
            message: msg.into(),
        }
    }
}

impl From<String> for ToolError {
    fn from(msg: String) -> Self {
        ToolError::operation(msg)
    }
}

fn tool_result(id: &J, sc: &str, is_error: bool) -> String {
    let fields = format!(
        "\"content\":[{{\"type\":\"text\",\"text\":{}}}],\"structuredContent\":{},\"isError\":{}",
        jstr(sc),
        sc,
        is_error
    );
    rpc_result(id, &fields)
}

fn tool_error(id: &J, exit_code: Option<i32>, message: &str) -> String {
    let sc = match exit_code {
        Some(c) => format!("{{\"exitCode\":{},\"stderr\":{}}}", c, jstr(message)),
        None => format!("{{\"exitCode\":null,\"stderr\":{}}}", jstr(message)),
    };
    tool_result(id, &sc, true)
}

fn tool_report(id: &J, exit_code: i32, report: &str) -> String {
    if report.len() > MAX_REPORT_BYTES {
        return tool_error(id, None, "output-too-large");
    }
    let sc = format!("{{\"exitCode\":{},\"report\":{}}}", exit_code, report);
    tool_result(id, &sc, exit_code != 0)
}

fn run_tool(
    ws: &Path,
    tool: &str,
    args: &ToolArgs,
    entry: &Path,
    state: &mut ServerState,
) -> Result<(i32, String), ToolError> {
    let rel = crate::relative_path(ws, &entry.to_string_lossy());
    match tool {
        "quill_context" => match load_cached(ws, entry, state) {
            Ok(c) => Ok((0, crate::context_json(entry, ws, &c.loaded))),
            Err(errs) => Ok((
                1,
                crate::diagnostics_report_json("context", &rel, ws, &clean_diags(ws, &errs), &[]),
            )),
        },
        "quill_check" => match load_cached(ws, entry, state) {
            Err(errs) => Ok((
                1,
                crate::diagnostics_report_json("check", &rel, ws, &clean_diags(ws, &errs), &[]),
            )),
            Ok(c) => match crate::check_loaded(&c.loaded) {
                Ok(_) => Ok((0, crate::diagnostics_report_json("check", &rel, ws, &[], &[]))),
                Err(errs) => Ok((
                    1,
                    crate::diagnostics_report_json("check", &rel, ws, &clean_diags(ws, &errs), &[]),
                )),
            },
        },
        "quill_verify" => match load_cached(ws, entry, state) {
            Err(errs) => Ok((
                1,
                crate::diagnostics_report_json("verify", &rel, ws, &clean_diags(ws, &errs), &[]),
            )),
            Ok(c) => match crate::check_loaded(&c.loaded) {
                Err(errs) => Ok((
                    1,
                    crate::diagnostics_report_json("verify", &rel, ws, &clean_diags(ws, &errs), &[]),
                )),
                Ok(_) => {
                    let mut lints = Vec::new();
                    for (_, prog, file) in &c.loaded {
                        lints.extend(crate::lint::lint_program(prog, file));
                    }
                    let lints = clean_lints(ws, &lints);
                    Ok((
                        0,
                        crate::diagnostics_report_json("verify", &rel, ws, &[], &lints),
                    ))
                }
            },
        },
        "quill_symbols" => match load_cached(ws, entry, state) {
            Ok(c) => Ok((0, crate::symbols_json(&c.loaded, ws))),
            Err(errs) => Ok((
                1,
                crate::diagnostics_report_json("symbols", &rel, ws, &clean_diags(ws, &errs), &[]),
            )),
        },
        "quill_dependencies" => match load_cached(ws, entry, state) {
            Ok(c) => Ok((0, dependencies_json(entry, ws, &c.loaded))),
            Err(errs) => Ok((
                1,
                crate::diagnostics_report_json(
                    "dependencies",
                    &rel,
                    ws,
                    &clean_diags(ws, &errs),
                    &[],
                ),
            )),
        },
        "quill_impact" => {
            let changed = entry.to_path_buf();
            let changed_rel = crate::relative_path(ws, &changed.to_string_lossy());
            let root = resolve_file(ws, DEFAULT_ENTRY)?;
            // Standalone files still get a graph rooted at the changed file.
            let root = match fs::symlink_metadata(&root) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => changed.clone(),
                _ => root,
            };
            let root_rel = crate::relative_path(ws, &root.to_string_lossy());
            let mut loaded = match load_cached(ws, &root, state) {
                Ok(c) => c.loaded.clone(),
                Err(errs) => {
                    return Ok((
                        1,
                        crate::diagnostics_report_json(
                            "impact",
                            &root_rel,
                            ws,
                            &clean_diags(ws, &errs),
                            &[],
                        ),
                    ))
                }
            };
            let present = loaded
                .iter()
                .any(|(_, _, f)| crate::relative_path(ws, f) == changed_rel);
            if !present {
                match load_cached(ws, &changed, state) {
                    Ok(c) => {
                        for item in &c.loaded {
                            let r = crate::relative_path(ws, &item.2);
                            if !loaded
                                .iter()
                                .any(|(_, _, f)| crate::relative_path(ws, f) == r)
                            {
                                loaded.push(item.clone());
                            }
                        }
                    }
                    Err(errs) => {
                        return Ok((
                            1,
                            crate::diagnostics_report_json(
                                "impact",
                                &changed_rel,
                                ws,
                                &clean_diags(ws, &errs),
                                &[],
                            ),
                        ))
                    }
                }
            }
            impact_json(&root, &changed, ws, &loaded, args.symbol.as_deref())
                .map(|report| (0, report))
        }
        "quill_ast" => {
            let src = match read_source(ws, entry) {
                Ok(s) => s,
                Err(msg) => {
                    let d = Diagnostic {
                        code: "E000",
                        msg,
                        span: crate::lexer::Span { start: 0, end: 0, line: 1, col: 1 },
                        hint: None,
                        file: String::new(),
                    };
                    return Ok((
                        1,
                        crate::diagnostics_report_json("ast", &rel, ws, &clean_diags(ws, &[d]), &[]),
                    ));
                }
            };
            let full = args.full.unwrap_or(false);
            let entry_str = entry.to_string_lossy().to_string();
            let prog = match crate::lex_and_parse(&src, &entry_str) {
                Ok(p) => p,
                Err(errs) => {
                    return Ok((
                        1,
                        crate::diagnostics_report_json("ast", &rel, ws, &clean_diags(ws, &errs), &[]),
                    ))
                }
            };
            let ast = if full {
                crate::ast_json_full_body(&prog)
            } else {
                crate::ast_json(&prog)
            };
            Ok((
                0,
                format!(
                    "{{\"schema\":\"quill-ast/1\",\"entry\":{},\"full\":{},\"ast\":{}}}",
                    jstr(&rel),
                    full,
                    ast
                ),
            ))
        }
        "quill_format" => {
            if entry.extension().and_then(|s| s.to_str()) != Some("quill") {
                return Err(ToolError::operation(format!(
                    "refusing to format non-Quill file '{}'",
                    rel
                )));
            }
            let src = read_source(ws, entry)?;
            if let Err(errs) = crate::lex_and_parse(&src, &entry.to_string_lossy()) {
                return Ok((
                    1,
                    crate::diagnostics_report_json("format", &rel, ws, &clean_diags(ws, &errs), &[]),
                ));
            }
            let formatted = crate::fmt::format_source(&src);
            let changed = formatted != src;
            Ok((
                0,
                format!(
                    "{{\"schema\":\"quill-fmt/1\",\"file\":{},\"changed\":{},\"written\":false,\"formatted\":{}}}",
                    jstr(&rel),
                    changed,
                    jstr(&formatted)
                ),
            ))
        }
        "quill_skills" => match args.reference.as_deref() {
            None => Ok((0, crate::skill_main_json())),
            Some(name) => match crate::resolve_skill_ref(name) {
                Some(r) => Ok((0, crate::skill_ref_json(r))),
                None => Err(ToolError::operation(format!(
                    "unknown skill reference '{}'",
                    name
                ))),
            },
        },
        _ => Err(ToolError::operation(format!("unknown tool '{}'", tool))),
    }
}

fn handle_tool_call(ws: &Path, id: &J, params: &[(String, J)], state: &mut ServerState) -> String {
    let name = match params.iter().find(|(k, _)| k == "name").map(|(_, v)| v) {
        Some(J::Str(s)) => s.as_str(),
        _ => return rpc_error(id, INVALID_PARAMS, "Invalid params: tools/call needs a tool name"),
    };
    if !TOOL_NAMES.contains(&name) {
        return rpc_error(id, INVALID_PARAMS, &format!("Unknown tool: {}", name));
    }
    let args_obj: &[(String, J)] =
        match params.iter().find(|(k, _)| k == "arguments").map(|(_, v)| v) {
            None | Some(J::Null) => &[],
            Some(J::Obj(o)) => o,
            Some(_) => {
                return rpc_error(id, INVALID_PARAMS, "Invalid params: tool arguments must be an object")
            }
        };
    let args = match parse_tool_args(name, args_obj) {
        Ok(a) => a,
        Err(msg) => return tool_error(id, None, &msg),
    };
    let entry = if name == "quill_skills" {
        PathBuf::new()
    } else {
        let raw = args.file.as_deref().unwrap_or(DEFAULT_ENTRY);
        match resolve_file(ws, raw) {
            Ok(p) => p,
            Err(msg) => return tool_error(id, None, &msg),
        }
    };
    match run_tool(ws, name, &args, &entry, state) {
        Ok((code, report)) => tool_report(id, code, &report),
        Err(e) => tool_error(id, e.exit_code, &e.message),
    }
}

/// Handles one incoming JSON-RPC line. Returns the response line, or `None`
/// when the message is a notification or a client response.
fn handle_message_with_state(ws: &Path, line: &str, state: &mut ServerState) -> Option<String> {
    let parsed = match parse_json(line) {
        Ok(v) => v,
        Err(e) => return Some(rpc_error(&J::Null, PARSE_ERROR, &format!("Parse error: {}", e))),
    };
    let Some(obj) = parsed.as_obj() else {
        return Some(rpc_error(
            &J::Null,
            INVALID_REQUEST,
            "Invalid Request: expected one JSON-RPC object",
        ));
    };
    if let Err(msg) = check_obj_keys(obj) {
        return Some(rpc_error(
            &J::Null,
            INVALID_REQUEST,
            &format!("Invalid Request: {}", msg),
        ));
    }
    let method = parsed.get("method");
    if method.is_none() && (parsed.get("result").is_some() || parsed.get("error").is_some()) {
        return None;
    }
    let Some(id) = parsed.get("id") else {
        return None;
    };
    let id = match id {
        J::Str(_) | J::Num(_) => id,
        _ => {
            return Some(rpc_error(
                &J::Null,
                INVALID_REQUEST,
                "Invalid Request: id must be a string or number",
            ))
        }
    };
    match parsed.get("jsonrpc") {
        Some(J::Str(s)) if s == "2.0" => {}
        _ => {
            return Some(rpc_error(
                id,
                INVALID_REQUEST,
                "Invalid Request: jsonrpc must be \"2.0\"",
            ))
        }
    }
    let Some(method) = method.and_then(|m| m.as_str()) else {
        return Some(rpc_error(
            id,
            INVALID_REQUEST,
            "Invalid Request: method must be a string",
        ));
    };
    let params: &[(String, J)] = match parsed.get("params") {
        None | Some(J::Null) => &[],
        Some(J::Obj(o)) => o,
        Some(_) => {
            return Some(rpc_error(
                id,
                INVALID_PARAMS,
                "Invalid params: params must be an object",
            ))
        }
    };
    if let Err(msg) = check_obj_keys(params) {
        return Some(rpc_error(
            id,
            INVALID_PARAMS,
            &format!("Invalid params: {}", msg),
        ));
    }
    Some(match method {
        "initialize" => rpc_result(id, &initialize_fields(params)),
        "server/discover" => rpc_result(id, &discover_fields()),
        "ping" => rpc_result(id, ""),
        "tools/list" => rpc_result(id, &tools_list_fields()),
        "tools/call" => handle_tool_call(ws, id, params, state),
        other => rpc_error(id, METHOD_NOT_FOUND, &format!("Method not found: {}", other)),
    })
}

#[cfg(test)]
fn handle_message(ws: &Path, line: &str) -> Option<String> {
    let mut state = ServerState::default();
    handle_message_with_state(ws, line, &mut state)
}

/// Runs the MCP server on stdio. Any argument is a usage error (exit 2).
pub fn run(args: &[String]) -> i32 {
    if !args.is_empty() {
        eprintln!("error: quill mcp takes no arguments");
        eprintln!("usage: quill mcp");
        return 2;
    }
    let ws = match fs::canonicalize(crate::find_root()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: cannot resolve workspace: {}", e);
            return 1;
        }
    };
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut state = ServerState::default();
    loop {
        match read_line_capped(&mut reader, MAX_LINE_BYTES) {
            Ok(Line::Eof) => break,
            Ok(Line::TooLong) => {
                let resp = rpc_error(
                    &J::Null,
                    INVALID_REQUEST,
                    "Invalid Request: message exceeds 4194304 bytes",
                );
                if writeln!(out, "{}", resp).is_err() || out.flush().is_err() {
                    break;
                }
            }
            Ok(Line::Line(bytes)) => {
                if bytes.iter().all(|b| b.is_ascii_whitespace()) {
                    continue;
                }
                let line = match String::from_utf8(bytes) {
                    Ok(s) => s,
                    Err(_) => {
                        let resp = rpc_error(&J::Null, PARSE_ERROR, "Parse error: invalid UTF-8");
                        if writeln!(out, "{}", resp).is_err() || out.flush().is_err() {
                            break;
                        }
                        continue;
                    }
                };
                if let Some(resp) = handle_message_with_state(&ws, &line, &mut state) {
                    if writeln!(out, "{}", resp).is_err() || out.flush().is_err() {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TMP: AtomicUsize = AtomicUsize::new(0);

    struct TempWs {
        path: PathBuf,
    }

    impl TempWs {
        fn new() -> Self {
            let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "quill_mcp_test_{}_{}",
                std::process::id(),
                n
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(path.join("src")).unwrap();
            fs::write(
                path.join("quill.toml"),
                "[package]\nname = \"mcp-fixture\"\nversion = \"7.3.1\"\n",
            )
            .unwrap();
            fs::write(
                path.join("src/main.quill"),
                "fn main() {\n    let x = 1;\n    println(x);\n}\n",
            )
            .unwrap();
            fs::write(
                path.join("warn.quill"),
                "fn helper(x: int) -> int {\n    return 1;\n}\nfn main() {\n    let unused_local = 3;\n    println(helper(1));\n}\n",
            )
            .unwrap();
            fs::write(path.join("src/broken.quill"), "fn main( {\n").unwrap();
            TempWs {
                path: fs::canonicalize(&path).unwrap(),
            }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempWs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn parse(s: &str) -> J {
        parse_json(s).unwrap_or_else(|e| panic!("invalid JSON ({e}): {s}"))
    }

    fn rpc(ws: &Path, line: &str) -> String {
        handle_message(ws, line).unwrap_or_else(|| panic!("expected response for {line}"))
    }

    fn rpc_json(ws: &Path, line: &str) -> J {
        parse(&rpc(ws, line))
    }

    fn tool_raw(ws: &Path, name: &str, args: &str) -> String {
        let line = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":{},\"arguments\":{}}}}}",
            jstr(name),
            args
        );
        rpc(ws, &line)
    }

    fn tool(ws: &Path, name: &str, args: &str) -> J {
        parse(&tool_raw(ws, name, args))
    }

    fn tool_state_raw(ws: &Path, state: &mut ServerState, name: &str, args: &str) -> String {
        let line = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":{},\"arguments\":{}}}}}",
            jstr(name),
            args
        );
        handle_message_with_state(ws, &line, state)
            .unwrap_or_else(|| panic!("expected response for {line}"))
    }

    fn result(resp: &J) -> &J {
        resp.get("result")
            .unwrap_or_else(|| panic!("missing result: {}", resp.raw()))
    }

    fn sc(resp: &J) -> &J {
        result(resp)
            .get("structuredContent")
            .unwrap_or_else(|| panic!("missing structuredContent: {}", resp.raw()))
    }

    fn assert_ok(resp: &J) -> &J {
        let r = result(resp);
        assert_eq!(r.get("isError").unwrap().as_bool(), Some(false), "{}", resp.raw());
        assert_eq!(r.get("resultType").unwrap().as_str(), Some("complete"));
        let meta = r
            .get("_meta")
            .unwrap()
            .get(SERVER_INFO_META)
            .unwrap();
        assert_eq!(meta.get("name").unwrap().as_str(), Some("quill"));
        assert_eq!(meta.get("version").unwrap().as_str(), Some(crate::VERSION));
        let content = r.get("content").unwrap().as_arr().unwrap();
        assert_eq!(content.len(), 1);
        let text = content[0].get("text").unwrap().as_str().unwrap();
        assert_eq!(parse(text).raw(), sc(resp).raw());
        let s = sc(resp);
        assert_eq!(s.get("exitCode").unwrap().as_i64(), Some(0), "{}", resp.raw());
        s.get("report").unwrap_or_else(|| panic!("missing report: {}", resp.raw()))
    }

    fn assert_tool_error(resp: &J, exit_code: Option<i64>, report_schema: Option<&str>) {
        let r = result(resp);
        assert_eq!(r.get("isError").unwrap().as_bool(), Some(true), "{}", resp.raw());
        let s = sc(resp);
        assert_eq!(s.get("exitCode").unwrap().as_i64(), exit_code, "{}", resp.raw());
        match report_schema {
            Some(schema) => {
                let report = s.get("report").unwrap_or_else(|| panic!("missing report: {}", resp.raw()));
                assert_eq!(report.get("schema").unwrap().as_str(), Some(schema));
            }
            None => {
                assert!(s.get("report").is_none(), "unexpected report: {}", resp.raw());
                assert!(s.get("stderr").unwrap().as_str().is_some(), "{}", resp.raw());
            }
        }
    }

    #[test]
    fn json_parser_is_strict() {
        assert_eq!(parse("{\"a\":[1,true,null,\"x\\n\\u00e1\"]}").get("a").unwrap().as_arr().unwrap().len(), 4);
        let emoji = parse("{\"id\":\"\\ud83d\\ude00\",\"nul\":\"\\u0000\"}");
        assert_eq!(emoji.get("id").unwrap().as_str(), Some("😀"));
        assert_eq!(emoji.get("nul").unwrap().as_str(), Some("\0"));
        for bad in [
            "{\"a\":1} trailing",
            "\"raw\nnewline\"",
            "[1,]",
            "{\"a\":01}",
            "{\"a\":1,}",
            "",
            "\"\\u+041\"",
            "\"\\ud83d\"",
            "\"\\ude00\"",
            "\"\\ud83dx\"",
        ] {
            assert!(parse_json(bad).is_err(), "accepted invalid JSON: {bad:?}");
        }
        let deep = format!("{}0{}", "[".repeat(129), "]".repeat(129));
        assert!(parse_json(&deep).is_err());
        assert!(parse(&("[".repeat(128) + &"]".repeat(128))).as_arr().is_some());
    }

    #[test]
    fn line_reader_enforces_cap_and_keeps_serving() {
        let mut r = Cursor::new(b"abc\n".to_vec());
        match read_line_capped(&mut r, 3).unwrap() {
            Line::Line(v) => assert_eq!(v, b"abc"),
            _ => panic!("expected exact-fit line"),
        }
        assert!(matches!(read_line_capped(&mut r, 3).unwrap(), Line::Eof));

        let mut r = Cursor::new(b"abcd\nef".to_vec());
        assert!(matches!(read_line_capped(&mut r, 3).unwrap(), Line::TooLong));
        match read_line_capped(&mut r, 3).unwrap() {
            Line::Line(v) => assert_eq!(v, b"ef"),
            _ => panic!("expected line after oversized line"),
        }
        assert!(matches!(read_line_capped(&mut r, 3).unwrap(), Line::Eof));

        let mut r = Cursor::new(b"abc\r\nabcd\r\nok\r\n".to_vec());
        match read_line_capped(&mut r, 3).unwrap() {
            Line::Line(v) => assert_eq!(v, b"abc"),
            _ => panic!("CRLF terminator must not count against the cap"),
        }
        assert!(matches!(read_line_capped(&mut r, 3).unwrap(), Line::TooLong));
        match read_line_capped(&mut r, 3).unwrap() {
            Line::Line(v) => assert_eq!(v, b"ok"),
            _ => panic!("expected line after CRLF oversized line"),
        }
    }

    #[test]
    fn protocol_methods_and_notifications() {
        let ws = TempWs::new();
        let init = rpc_json(
            ws.path(),
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{}}}",
        );
        let r = result(&init);
        assert_eq!(r.get("protocolVersion").unwrap().as_str(), Some("2025-06-18"));
        assert_eq!(r.get("serverInfo").unwrap().get("name").unwrap().as_str(), Some("quill"));
        assert!(r.get("capabilities").unwrap().get("tools").is_some());
        assert!(r.get("instructions").unwrap().as_str().unwrap().contains("quill_context"));

        let fallback = rpc_json(
            ws.path(),
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"1999-01-01\"}}",
        );
        assert_eq!(result(&fallback).get("protocolVersion").unwrap().as_str(), Some(FALLBACK_VERSION));

        let ping = rpc_json(ws.path(), "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}");
        assert_eq!(result(&ping).get("resultType").unwrap().as_str(), Some("complete"));
        let discover = rpc_json(ws.path(), "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"server/discover\"}");
        assert_eq!(result(&discover).get("supportedVersions").unwrap().as_arr().unwrap().len(), PROTOCOL_VERSIONS.len());

        let list_a = rpc(ws.path(), "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/list\"}");
        let list_b = rpc(ws.path(), "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/list\"}");
        assert_eq!(list_a, list_b);
        let tools = parse(&list_a);
        let arr = result(&tools).get("tools").unwrap().as_arr().unwrap();
        assert_eq!(arr.len(), TOOL_NAMES.len());
        for (tool, expected) in arr.iter().zip(TOOL_NAMES) {
            assert_eq!(tool.get("name").unwrap().as_str(), Some(*expected));
            let ann = tool.get("annotations").unwrap();
            assert_eq!(ann.get("readOnlyHint").unwrap().as_bool(), Some(true));
            assert_eq!(ann.get("openWorldHint").unwrap().as_bool(), Some(false));
            let schema = tool.get("inputSchema").unwrap();
            assert_eq!(schema.get("type").unwrap().as_str(), Some("object"));
            assert_eq!(schema.get("additionalProperties").unwrap().as_bool(), Some(false));
        }

        assert!(handle_message(ws.path(), "{\"jsonrpc\":\"2.0\",\"method\":\"ping\"}").is_none());
        let invalid = rpc_json(ws.path(), "{not json");
        assert_eq!(invalid.get("error").unwrap().get("code").unwrap().as_i64(), Some(PARSE_ERROR as i64));
        let request = rpc_json(ws.path(), "{\"jsonrpc\":\"1.0\",\"id\":7,\"method\":\"ping\"}");
        assert_eq!(request.get("error").unwrap().get("code").unwrap().as_i64(), Some(INVALID_REQUEST as i64));
        let dup = rpc_json(ws.path(), "{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"ping\",\"id\":9}");
        assert_eq!(dup.get("error").unwrap().get("code").unwrap().as_i64(), Some(INVALID_REQUEST as i64));
        let bad_params = rpc_json(ws.path(), "{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"ping\",\"params\":[]}");
        assert_eq!(bad_params.get("error").unwrap().get("code").unwrap().as_i64(), Some(INVALID_PARAMS as i64));
    }

    #[test]
    fn all_tools_are_valid_deterministic_and_read_only() {
        let ws = TempWs::new();
        let main_before = fs::read(ws.path().join("src/main.quill")).unwrap();
        let cases = [
            ("quill_context", "{}", "quill-context/1"),
            ("quill_check", "{}", "quill-diagnostics/1"),
            ("quill_verify", "{}", "quill-diagnostics/1"),
            ("quill_symbols", "{}", "quill-symbols/1"),
            ("quill_ast", "{}", "quill-ast/1"),
            ("quill_ast", "{\"full\":true}", "quill-ast/1"),
            ("quill_format", "{}", "quill-fmt/1"),
            ("quill_skills", "{}", "quill-skills/1"),
            ("quill_skills", "{\"reference\":\"cli\"}", "quill-skills/1"),
            ("quill_skills", "{\"reference\":\"language\"}", "quill-skills/1"),
            ("quill_dependencies", "{}", "quill-dependencies/1"),
            ("quill_impact", "{}", "quill-impact/1"),
        ];
        for (name, args, schema) in cases {
            let raw_a = tool_raw(ws.path(), name, args);
            let raw_b = tool_raw(ws.path(), name, args);
            assert_eq!(raw_a, raw_b, "non-deterministic {name} {args}");
            let resp = parse(&raw_a);
            let report = assert_ok(&resp);
            assert_eq!(report.get("schema").unwrap().as_str(), Some(schema), "{name} {args}");
            assert!(!raw_a.contains(&ws.path().to_string_lossy().to_string()), "workspace path leaked by {name}");
        }
        let ctx = parse(&tool_raw(ws.path(), "quill_context", "{}"));
        let report = assert_ok(&ctx);
        assert_eq!(report.get("project").unwrap().get("root").unwrap().as_str(), Some("."));
        assert_eq!(report.get("project").unwrap().get("entry").unwrap().as_str(), Some("src/main.quill"));
        // Non-default identity so this cannot pass on the fallback values.
        assert_eq!(report.get("project").unwrap().get("name").unwrap().as_str(), Some("mcp-fixture"));
        assert_eq!(report.get("project").unwrap().get("version").unwrap().as_str(), Some("7.3.1"));
        assert_eq!(report.get("tests").unwrap().as_arr().unwrap().len(), 0);

        let verify = tool(ws.path(), "quill_verify", "{\"file\":\"warn.quill\"}");
        let report = assert_ok(&verify);
        assert_eq!(report.get("ok").unwrap().as_bool(), Some(true));
        assert_eq!(report.get("errors").unwrap().as_i64(), Some(0));
        assert_eq!(report.get("warnings").unwrap().as_i64(), Some(2));
        let diags = report.get("diagnostics").unwrap().as_arr().unwrap();
        let codes: Vec<_> = diags.iter().map(|d| d.get("code").unwrap().as_str().unwrap()).collect();
        assert!(codes.contains(&"W001") && codes.contains(&"W003"));
        for d in diags {
            let hint = d.get("hint").unwrap().as_str().unwrap();
            assert!(hint.contains("prefix"));
        }

        let format = tool(ws.path(), "quill_format", "{}");
        let report = assert_ok(&format);
        assert_eq!(report.get("written").unwrap().as_bool(), Some(false));
        let skill = tool(ws.path(), "quill_skills", "{\"reference\":\"cli\"}");
        let report = assert_ok(&skill);
        assert_eq!(report.get("reference").unwrap().as_str(), Some("cli"));
        assert_eq!(report.get("path").unwrap().as_str(), Some("references/cli.md"));
        assert!(report.get("content").unwrap().as_str().unwrap().contains("quill"));

        assert!(fs::read(ws.path().join("src/main.quill")).unwrap() == main_before);
        assert!(!ws.path().join(".quill").exists());
    }

    #[test]
    fn errors_reports_argument_validation_and_confinement() {
        let ws = TempWs::new();
        let unknown = tool(ws.path(), "quill_build", "{}");
        assert_eq!(unknown.get("error").unwrap().get("code").unwrap().as_i64(), Some(INVALID_PARAMS as i64));

        let bad_arg = tool(ws.path(), "quill_format", "{\"file\":\"src/main.quill\",\"extra\":true}");
        assert_tool_error(&bad_arg, None, None);
        let bad_type = tool(ws.path(), "quill_ast", "{\"full\":\"yes\"}");
        assert_tool_error(&bad_type, None, None);
        let bad_ref = tool(ws.path(), "quill_skills", "{\"reference\":\"nope\"}");
        assert_tool_error(&bad_ref, None, None);
        let not_obj = rpc_json(
            ws.path(),
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"quill_check\",\"arguments\":[]}}",
        );
        assert_eq!(not_obj.get("error").unwrap().get("code").unwrap().as_i64(), Some(INVALID_PARAMS as i64));

        for bad_path in ["/etc/passwd", "../escape.quill", "src/../../escape.quill"] {
            let resp = tool(ws.path(), "quill_check", &format!("{{\"file\":{}}}", jstr(bad_path)));
            assert_tool_error(&resp, None, None);
        }
        let nul = tool(ws.path(), "quill_check", "{\"file\":\"src/main.quill\\u0000x\"}");
        assert_tool_error(&nul, None, None);

        let missing_ast = tool(ws.path(), "quill_ast", "{\"file\":\"src/missing.quill\"}");
        let report = assert_ok_or_diag(&missing_ast, "ast", "quill-diagnostics/1");
        assert_eq!(report.get("errors").unwrap().as_i64(), Some(1));
        let diags = report.get("diagnostics").unwrap().as_arr().unwrap();
        assert_eq!(diags[0].get("code").unwrap().as_str(), Some("E000"));
        assert_eq!(diags[0].get("file").unwrap().as_str(), Some("src/missing.quill"));
        let missing_format = tool(ws.path(), "quill_format", "{\"file\":\"src/missing.quill\"}");
        assert_tool_error(&missing_format, Some(1), None);

        for (name, command, schema) in [
            ("quill_ast", "ast", "quill-diagnostics/1"),
            ("quill_symbols", "symbols", "quill-diagnostics/1"),
            ("quill_check", "check", "quill-diagnostics/1"),
            ("quill_context", "context", "quill-diagnostics/1"),
            ("quill_dependencies", "dependencies", "quill-diagnostics/1"),
            ("quill_impact", "impact", "quill-diagnostics/1"),
        ] {
            let raw = tool_raw(ws.path(), name, "{\"file\":\"src/broken.quill\"}");
            assert!(!raw.contains(&ws.path().to_string_lossy().to_string()), "absolute path leaked: {raw}");
            let resp = parse(&raw);
            let report = assert_ok_or_diag(&resp, command, schema);
            let entry = report.get("entry").unwrap().as_str().unwrap();
            assert_eq!(entry, "src/broken.quill", "{name}");
            let diags = report.get("diagnostics").unwrap().as_arr().unwrap();
            assert!(!diags.is_empty(), "{name}");
            assert_eq!(diags[0].get("file").unwrap().as_str(), Some("src/broken.quill"));
            assert!(raw.starts_with("{\"jsonrpc\":\"2.0\""));
        }

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(ws.path().join("src/main.quill"), ws.path().join("src/link.quill")).unwrap();
            let link = tool(ws.path(), "quill_check", "{\"file\":\"src/link.quill\"}");
            assert_tool_error(&link, None, None);
            let msg = sc(&link).get("stderr").unwrap().as_str().unwrap();
            assert!(msg.contains("symbolic link rejected"), "{msg}");
        }
    }

    fn assert_ok_or_diag<'a>(resp: &'a J, command: &str, schema: &str) -> &'a J {
        let r = result(resp);
        assert_eq!(r.get("isError").unwrap().as_bool(), Some(true), "{}", resp.raw());
        let s = sc(resp);
        assert_eq!(s.get("exitCode").unwrap().as_i64(), Some(1), "{}", resp.raw());
        let report = s.get("report").unwrap_or_else(|| panic!("missing report: {}", resp.raw()));
        assert_eq!(report.get("schema").unwrap().as_str(), Some(schema));
        assert_eq!(report.get("command").unwrap().as_str(), Some(command));
        assert_eq!(report.get("ok").unwrap().as_bool(), Some(false));
        assert!(report.get("errors").unwrap().as_i64().unwrap() >= 1);
        report
    }

    #[test]
    fn oversized_report_becomes_tool_error() {
        let id = J::Num("1".into());
        let resp = tool_report(&id, 0, &"x".repeat(MAX_REPORT_BYTES + 1));
        let parsed = parse(&resp);
        assert_tool_error(&parsed, None, None);
        assert_eq!(sc(&parsed).get("stderr").unwrap().as_str(), Some("output-too-large"));
    }

    #[cfg(unix)]
    #[test]
    fn context_does_not_follow_symlinked_project_dirs() {
        let ws = TempWs::new();
        let outside = ws.path().parent().unwrap().join(format!(
            "quill_mcp_outside_{}_{}",
            std::process::id(),
            NEXT_TMP.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(outside.join("nested")).unwrap();
        fs::write(outside.join("outside.quill"), "fn main() {}\n").unwrap();
        fs::write(outside.join("nested/deep.quill"), "fn main() {}\n").unwrap();
        fs::write(
            outside.join("quill.toml"),
            "[package]\nname = \"outside-secret\"\nversion = \"9.9.9\"\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, ws.path().join("tests")).unwrap();
        std::os::unix::fs::symlink(&outside, ws.path().join("examples")).unwrap();
        let manifest = ws.path().join("quill.toml");
        fs::remove_file(&manifest).unwrap();
        std::os::unix::fs::symlink(outside.join("quill.toml"), &manifest).unwrap();
        let raw = tool_raw(ws.path(), "quill_context", "{}");
        assert!(!raw.contains(&outside.to_string_lossy().to_string()), "{raw}");
        assert!(!raw.contains("outside-secret"), "{raw}");
        assert!(!raw.contains("9.9.9"), "{raw}");
        let resp = parse(&raw);
        let report = assert_ok(&resp);
        assert_eq!(report.get("tests").unwrap().as_arr().unwrap().len(), 0);
        assert_eq!(report.get("examples").unwrap().as_arr().unwrap().len(), 0);
        assert_eq!(report.get("project").unwrap().get("version").unwrap().as_str(), Some("0.1.0"));
        // The fixture manifest says 7.3.1; only the ignored-manifest fallback
        // yields 0.1.0, and the symlinked name must not leak either.
        assert_ne!(report.get("project").unwrap().get("name").unwrap().as_str(), Some("mcp-fixture"));
        let _ = fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_hardlink_fifo_and_symlink_sources() {
        let ws = TempWs::new();
        let outside = ws.path().parent().unwrap().join(format!(
            "quill_mcp_outside_{}_{}",
            std::process::id(),
            NEXT_TMP.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&outside);
        fs::write(&outside, "fn leaked_secret_fn() -> int { return 42; }\n").unwrap();

        // Hard link to an external file must be rejected by every read tool.
        let hard = ws.path().join("src/hard.quill");
        fs::hard_link(&outside, &hard).unwrap();
        for name in ["quill_ast", "quill_format", "quill_check", "quill_context"] {
            let resp = tool(ws.path(), name, "{\"file\":\"src/hard.quill\"}");
            assert_tool_error(&resp, None, None);
            assert!(!resp.raw().contains("leaked_secret_fn"), "{}", resp.raw());
        }

        // Static symlink to an external file.
        let link = ws.path().join("src/link.quill");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        for name in ["quill_ast", "quill_format", "quill_check", "quill_context"] {
            let resp = tool(ws.path(), name, "{\"file\":\"src/link.quill\"}");
            assert_tool_error(&resp, None, None);
            assert!(!resp.raw().contains("leaked_secret_fn"), "{}", resp.raw());
        }
        let msg = sc(&tool(ws.path(), "quill_check", "{\"file\":\"src/link.quill\"}"))
            .get("stderr")
            .unwrap()
            .as_str()
            .unwrap()
            .to_string();
        assert!(msg.contains("symbolic link rejected"), "{msg}");

        // FIFO must be rejected promptly without blocking any tool.
        let fifo = ws.path().join("src/pipe.quill");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if made {
            for name in ["quill_ast", "quill_format", "quill_check", "quill_context"] {
                let (tx, rx) = std::sync::mpsc::channel();
                let ws_path = ws.path().to_path_buf();
                let tool_name = name.to_string();
                let handle = std::thread::spawn(move || {
                    let args = "{\"file\":\"src/pipe.quill\"}";
                    let _ = tx.send(tool_raw(&ws_path, &tool_name, args));
                });
                let raw = rx
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .unwrap_or_else(|_| panic!("{name} blocked on FIFO"));
                handle.join().unwrap();
                let resp = parse(&raw);
                assert_tool_error(&resp, None, None);
                assert!(!resp.raw().contains("leaked_secret_fn"), "{}", resp.raw());
            }
        }

        // context_json must not re-read a loaded path that is now an unsafe
        // hard link, even if the caller hands it directly.
        let prog = crate::lex_and_parse("fn main() {}\n", &hard.to_string_lossy()).unwrap();
        let loaded = vec![(String::new(), prog, hard.to_string_lossy().into_owned())];
        let json = crate::context_json(&ws.path().join("src/main.quill"), ws.path(), &loaded);
        assert!(!json.contains("leaked_secret_fn"), "{json}");
        let _ = fs::remove_dir_all(&outside);
    }

    fn graph_ws() -> TempWs {
        let ws = TempWs::new();
        fs::write(
            ws.path().join("src/main.quill"),
            "import a;\nimport math;\nfn main() {\n    println(1);\n}\n",
        )
        .unwrap();
        fs::write(
            ws.path().join("src/a.quill"),
            "import b;\nfn fa() -> int {\n    return fb();\n}\n",
        )
        .unwrap();
        fs::write(
            ws.path().join("src/b.quill"),
            "import a;\nimport math;\nfn fb() -> int {\n    return 1;\n}\n",
        )
        .unwrap();
        ws
    }

    #[test]
    fn dependencies_graph_and_cycles_are_deterministic() {
        let ws = graph_ws();
        let raw_a = tool_raw(ws.path(), "quill_dependencies", "{}");
        let raw_b = tool_raw(ws.path(), "quill_dependencies", "{}");
        assert_eq!(raw_a, raw_b);
        assert!(!raw_a.contains(&ws.path().to_string_lossy().to_string()));
        let resp = parse(&raw_a);
        let report = assert_ok(&resp);
        assert_eq!(report.get("schema").unwrap().as_str(), Some("quill-dependencies/1"));
        assert_eq!(report.get("entry").unwrap().as_str(), Some("src/main.quill"));
        assert_eq!(report.get("cyclesTruncated").unwrap().as_bool(), Some(false));

        let mods = report.get("modules").unwrap().as_arr().unwrap();
        let files: Vec<&str> = mods
            .iter()
            .map(|m| m.get("file").unwrap().as_str().unwrap())
            .collect();
        assert_eq!(files, vec!["src/a.quill", "src/b.quill", "src/main.quill"]);
        let strs = |v: &J| -> Vec<String> {
            v.as_arr()
                .unwrap()
                .iter()
                .map(|x| x.as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(mods[0].get("module").unwrap().as_str(), Some("a"));
        assert_eq!(mods[0].get("functions").unwrap().as_i64(), Some(1));
        assert_eq!(mods[0].get("exports").unwrap().as_i64(), Some(0));
        assert_eq!(strs(mods[0].get("imports").unwrap()), vec!["src/b.quill"]);
        assert_eq!(
            strs(mods[0].get("dependents").unwrap()),
            vec!["src/b.quill", "src/main.quill"]
        );
        assert_eq!(strs(mods[1].get("imports").unwrap()), vec!["src/a.quill"]);
        assert_eq!(strs(mods[1].get("dependents").unwrap()), vec!["src/a.quill"]);
        assert_eq!(mods[2].get("module").unwrap().as_str(), Some("::"));
        assert_eq!(strs(mods[2].get("imports").unwrap()), vec!["src/a.quill"]);
        assert!(strs(mods[2].get("dependents").unwrap()).is_empty());

        let edges: Vec<String> = report
            .get("edges")
            .unwrap()
            .as_arr()
            .unwrap()
            .iter()
            .map(|e| {
                format!(
                    "{}->{}",
                    e.get("from").unwrap().as_str().unwrap(),
                    e.get("to").unwrap().as_str().unwrap()
                )
            })
            .collect();
        assert_eq!(
            edges,
            vec![
                "src/a.quill->src/b.quill",
                "src/b.quill->src/a.quill",
                "src/main.quill->src/a.quill"
            ]
        );
        let cycles = report.get("cycles").unwrap().as_arr().unwrap();
        assert_eq!(cycles.len(), 1);
        assert_eq!(strs(&cycles[0]), vec!["src/a.quill", "src/b.quill"]);
    }

    #[test]
    fn impact_reports_reverse_closure_symbol_and_references() {
        let ws = graph_ws();
        let raw = tool_raw(ws.path(), "quill_impact", "{\"file\":\"src/b.quill\"}");
        let resp = parse(&raw);
        let report = assert_ok(&resp);
        assert_eq!(report.get("schema").unwrap().as_str(), Some("quill-impact/1"));
        assert_eq!(report.get("entry").unwrap().as_str(), Some("src/main.quill"));
        assert_eq!(report.get("changed").unwrap().as_str(), Some("src/b.quill"));
        let affected: Vec<&str> = report
            .get("affected_modules")
            .unwrap()
            .as_arr()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(affected, vec!["src/a.quill", "src/main.quill"]);
        let syms = report.get("affected_symbols").unwrap().as_arr().unwrap();
        assert_eq!(syms.len(), 1);
        assert_eq!(syms[0].get("name").unwrap().as_str(), Some("fb"));
        assert_eq!(syms[0].get("kind").unwrap().as_str(), Some("function"));
        assert_eq!(syms[0].get("line").unwrap().as_i64(), Some(3));
        assert_eq!(syms[0].get("col").unwrap().as_i64(), Some(1));
        assert!(report.get("symbol").is_none());
        assert!(report.get("symbolImpact").is_none());
        assert!(report.get("references").is_none());

        let raw_sym = tool_raw(
            ws.path(),
            "quill_impact",
            "{\"file\":\"src/b.quill\",\"symbol\":\"fb\"}",
        );
        assert!(!raw_sym.contains(&ws.path().to_string_lossy().to_string()));
        let resp_sym = parse(&raw_sym);
        let report = assert_ok(&resp_sym);
        assert_eq!(
            report.get("symbolImpact").unwrap().as_str(),
            Some("conservative-name-match")
        );
        let symbol = report.get("symbol").unwrap();
        assert_eq!(symbol.get("name").unwrap().as_str(), Some("fb"));
        assert_eq!(symbol.get("kind").unwrap().as_str(), Some("function"));
        assert_eq!(symbol.get("line").unwrap().as_i64(), Some(3));
        assert_eq!(symbol.get("col").unwrap().as_i64(), Some(1));
        let refs = report.get("references").unwrap().as_arr().unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].get("file").unwrap().as_str(), Some("src/a.quill"));
        assert_eq!(refs[0].get("line").unwrap().as_i64(), Some(3));
        assert_eq!(refs[0].get("col").unwrap().as_i64(), Some(12));

        // A symbol declared elsewhere but not in the changed file is rejected.
        for bad in ["fa", "no_such_symbol"] {
            let raw = tool_raw(
                ws.path(),
                "quill_impact",
                &format!("{{\"file\":\"src/b.quill\",\"symbol\":{}}}", jstr(bad)),
            );
            assert!(!raw.contains(&ws.path().to_string_lossy().to_string()));
            let resp = parse(&raw);
            assert_tool_error(&resp, None, None);
            let msg = sc(&resp).get("stderr").unwrap().as_str().unwrap();
            assert!(msg.contains("not declared"), "{msg}");
        }

        // Default changed file is the project entry; nothing depends on it.
        let entry = tool(ws.path(), "quill_impact", "{}");
        let report = assert_ok(&entry);
        assert_eq!(report.get("changed").unwrap().as_str(), Some("src/main.quill"));
        assert!(report.get("affected_modules").unwrap().as_arr().unwrap().is_empty());
        let syms = report.get("affected_symbols").unwrap().as_arr().unwrap();
        assert_eq!(syms.len(), 1);
        assert_eq!(syms[0].get("name").unwrap().as_str(), Some("main"));
    }

    #[test]
    fn impact_works_without_a_main_entry() {
        let ws = TempWs::new();
        fs::remove_file(ws.path().join("src/main.quill")).unwrap();
        fs::write(
            ws.path().join("lib.quill"),
            "fn helper(n: int) -> int {\n    return n + 1;\n}\n",
        )
        .unwrap();
        let resp = tool(
            ws.path(),
            "quill_impact",
            "{\"file\":\"lib.quill\",\"symbol\":\"helper\"}",
        );
        let report = assert_ok(&resp);
        assert_eq!(report.get("entry").unwrap().as_str(), Some("lib.quill"));
        assert_eq!(report.get("changed").unwrap().as_str(), Some("lib.quill"));
        assert!(report.get("affected_modules").unwrap().as_arr().unwrap().is_empty());
        assert_eq!(
            report.get("symbol").unwrap().get("name").unwrap().as_str(),
            Some("helper")
        );
        let deps = tool(ws.path(), "quill_dependencies", "{\"file\":\"lib.quill\"}");
        let report = assert_ok(&deps);
        assert_eq!(report.get("entry").unwrap().as_str(), Some("lib.quill"));
    }

    #[test]
    fn dependencies_and_impact_validate_arguments_and_confinement() {
        let ws = graph_ws();
        for name in ["quill_dependencies", "quill_impact"] {
            for bad_path in ["/etc/passwd", "../escape.quill", "src/../../escape.quill"] {
                let resp = tool(ws.path(), name, &format!("{{\"file\":{}}}", jstr(bad_path)));
                assert_tool_error(&resp, None, None);
            }
            let empty = tool(ws.path(), name, "{\"file\":\"\"}");
            assert_tool_error(&empty, None, None);
        }
        let empty_symbol = tool(ws.path(), "quill_impact", "{\"symbol\":\"\"}");
        assert_tool_error(&empty_symbol, None, None);
        let bad_symbol_type = tool(ws.path(), "quill_impact", "{\"symbol\":5}");
        assert_tool_error(&bad_symbol_type, None, None);
        let bad_arg = tool(ws.path(), "quill_dependencies", "{\"symbol\":\"fb\"}");
        assert_tool_error(&bad_arg, None, None);

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                ws.path().join("src/main.quill"),
                ws.path().join("src/link.quill"),
            )
            .unwrap();
            for name in ["quill_dependencies", "quill_impact"] {
                let resp = tool(ws.path(), name, "{\"file\":\"src/link.quill\"}");
                assert_tool_error(&resp, None, None);
                let msg = sc(&resp).get("stderr").unwrap().as_str().unwrap();
                assert!(msg.contains("symbolic link rejected"), "{msg}");
            }

            // Imported symlink escapes report diagnostics without leaking the
            // external target path or its contents.
            let outside = ws.path().parent().unwrap().join(format!(
                "quill_mcp_outside_{}_{}",
                std::process::id(),
                NEXT_TMP.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&outside);
            fs::write(&outside, "fn leaked_secret_fn() {}\n").unwrap();
            std::os::unix::fs::symlink(&outside, ws.path().join("src/evil.quill")).unwrap();
            fs::write(
                ws.path().join("src/main.quill"),
                "import evil;\nfn main() {}\n",
            )
            .unwrap();
            for (name, command) in [
                ("quill_dependencies", "dependencies"),
                ("quill_impact", "impact"),
            ] {
                let raw = tool_raw(ws.path(), name, "{}");
                assert!(!raw.contains("leaked_secret_fn"), "{raw}");
                assert!(!raw.contains(&outside.to_string_lossy().to_string()), "{raw}");
                let resp = parse(&raw);
                let report = assert_ok_or_diag(&resp, command, "quill-diagnostics/1");
                assert_eq!(report.get("entry").unwrap().as_str(), Some("src/main.quill"));
            }
            let _ = fs::remove_dir_all(&outside);
        }
    }

    #[test]
    fn load_cache_hits_invalidates_and_evicts() {
        let ws = TempWs::new();
        fs::write(
            ws.path().join("src/util.quill"),
            "fn util() -> int {\n    return 1;\n}\n",
        )
        .unwrap();
        fs::write(
            ws.path().join("src/main.quill"),
            "import util;\nfn main() {\n    println(util());\n}\n",
        )
        .unwrap();
        let mut state = ServerState::default();
        let raw_a = tool_state_raw(ws.path(), &mut state, "quill_symbols", "{}");
        assert_eq!(state.cache.misses, 1);
        assert_eq!(state.cache.hits, 0);
        assert_eq!(state.cache.entries.len(), 1);
        let raw_b = tool_state_raw(ws.path(), &mut state, "quill_symbols", "{}");
        assert_eq!(raw_a, raw_b);
        assert_eq!(state.cache.hits, 1);
        assert_eq!(state.cache.misses, 1);

        // Editing an imported module invalidates the cached entry.
        fs::write(
            ws.path().join("src/util.quill"),
            "fn util() -> int {\n    return 1;\n}\nfn extra() -> int {\n    return 2;\n}\n",
        )
        .unwrap();
        let raw_c = tool_state_raw(ws.path(), &mut state, "quill_symbols", "{}");
        assert_ne!(raw_a, raw_c);
        assert!(raw_c.contains("extra"));
        assert_eq!(state.cache.misses, 2);
        assert_eq!(state.cache.hits, 1);

        // Editing the entry itself invalidates the cached entry.
        fs::write(
            ws.path().join("src/main.quill"),
            "import util;\nfn main() {\n    println(util());\n}\nfn added() {}\n",
        )
        .unwrap();
        let raw_d = tool_state_raw(ws.path(), &mut state, "quill_symbols", "{}");
        assert_ne!(raw_c, raw_d);
        assert!(raw_d.contains("added"));
        assert_eq!(state.cache.misses, 3);
        assert_eq!(state.cache.hits, 1);

        // Failed loads are not cached.
        let _ = tool_state_raw(ws.path(), &mut state, "quill_symbols", "{\"file\":\"src/broken.quill\"}");
        assert_eq!(state.cache.misses, 4);
        let _ = tool_state_raw(ws.path(), &mut state, "quill_symbols", "{\"file\":\"src/broken.quill\"}");
        assert_eq!(state.cache.misses, 5);
        assert!(state.cache.entries.len() <= MAX_CACHE_ENTRIES);

        // Another workspace with the same relative entry must not reuse the cache.
        let ws2 = TempWs::new();
        fs::write(
            ws2.path().join("src/main.quill"),
            "fn other() -> int {\n    return 7;\n}\nfn main() {\n    println(other());\n}\n",
        )
        .unwrap();
        let raw_ws2 = tool_state_raw(ws2.path(), &mut state, "quill_symbols", "{}");
        assert!(raw_ws2.contains("other"));
        assert_eq!(state.cache.misses, 6);

        // The cache is bounded and evicts the least recently used entry.
        let mut ev = ServerState::default();
        for i in 0..MAX_CACHE_ENTRIES + 1 {
            fs::write(
                ws.path().join(format!("src/e{}.quill", i)),
                format!("fn f{}() -> int {{\n    return {};\n}}\n", i, i),
            )
            .unwrap();
            let raw = tool_state_raw(
                ws.path(),
                &mut ev,
                "quill_symbols",
                &format!("{{\"file\":\"src/e{}.quill\"}}", i),
            );
            assert!(raw.contains(&format!("f{}", i)));
            assert!(ev.cache.entries.len() <= MAX_CACHE_ENTRIES);
        }
        assert_eq!(ev.cache.misses, MAX_CACHE_ENTRIES + 1);
        assert_eq!(ev.cache.hits, 0);
        assert_eq!(ev.cache.evictions, 1);
        assert_eq!(ev.cache.entries.len(), MAX_CACHE_ENTRIES);
        let last = tool_state_raw(
            ws.path(),
            &mut ev,
            "quill_symbols",
            &format!("{{\"file\":\"src/e{}.quill\"}}", MAX_CACHE_ENTRIES),
        );
        assert!(last.contains(&format!("f{}", MAX_CACHE_ENTRIES)));
        assert_eq!(ev.cache.hits, 1);
        let evicted = tool_state_raw(
            ws.path(),
            &mut ev,
            "quill_symbols",
            "{\"file\":\"src/e0.quill\"}",
        );
        assert!(evicted.contains("f0"));
        assert_eq!(ev.cache.misses, MAX_CACHE_ENTRIES + 2);
        assert_eq!(ev.cache.evictions, 2);
        assert_eq!(ev.cache.entries.len(), MAX_CACHE_ENTRIES);
    }
}

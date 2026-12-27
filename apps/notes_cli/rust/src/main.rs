//! tasks_rs - small task manager CLI (Rust equivalent).
//!
//! Usage: tasks_rs [--file PATH] [--config PATH] <command> [args]
//!
//! Exit codes:
//!   0 -> success
//!   1 -> bad usage / argument validation (stderr: "error: ...")
//!   2 -> data/config/export I/O error, or "validate" on a missing data file
//!   3 -> invalid config or invalid/corrupt data file
//!   4 -> task id not found (done / remove)

use serde_json::{json, Value};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process;


// Atomically replace `path` through a sibling temp file: readers see either
// the old contents or the complete new contents, never a partial write.
fn write_atomic(path: &str, data: &[u8]) -> std::io::Result<()> {
    static TEMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = TEMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = format!("{}.tmp.{}.{}", path, std::process::id(), seq);
    let result = (|| -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        if let Ok(meta) = fs::metadata(path) {
            let _ = fs::set_permissions(&tmp, meta.permissions());
        }
        drop(f);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

const USAGE: &str = "usage: tasks_rs [--file PATH] [--config PATH] <command> [args]";

fn fail(code: i32, msg: &str) -> ! {
    eprintln!("error: {}", msg);
    process::exit(code);
}

#[derive(Clone)]
struct Task {
    id: i64,
    title: String,
    priority: i64,
    done: bool,
    tag: String,
}

impl Task {
    fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "priority": self.priority,
            "done": self.done,
            "tag": self.tag,
        })
    }
}

struct Config {
    file: String,
    default_priority: i64,
    max_title: i64,
}

fn load_config(explicit: Option<&str>) -> Config {
    let mut cfg = Config {
        file: "tasks.json".to_string(),
        default_priority: 2,
        max_title: 80,
    };

    let path: Option<String> = if let Some(p) = explicit {
        Some(p.to_string())
    } else {
        let env_path = env::var("TASKS_CONFIG").unwrap_or_default();
        if !env_path.is_empty() {
            Some(env_path)
        } else if Path::new("tasks.config.json").exists() {
            Some("tasks.config.json".to_string())
        } else {
            None
        }
    };

    let Some(path) = path else {
        return cfg;
    };

    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => fail(3, &format!("cannot read config '{}': {}", path, e)),
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => fail(3, &format!("invalid config '{}': {}", path, e)),
    };
    let obj = match value.as_object() {
        Some(o) => o,
        None => fail(3, &format!("invalid config '{}': expected a JSON object", path)),
    };

    if let Some(v) = obj.get("file") {
        match v.as_str() {
            Some(s) if !s.is_empty() => cfg.file = s.to_string(),
            Some(_) => fail(3, "invalid config: 'file' must be a non-empty path"),
            None => fail(3, "invalid config: 'file' must be a string"),
        }
    }
    if let Some(v) = obj.get("default_priority") {
        let n = match v.as_i64() {
            Some(n) => n,
            None => fail(3, "invalid config: 'default_priority' must be an integer"),
        };
        if !(1..=5).contains(&n) {
            fail(3, "invalid config: 'default_priority' must be between 1 and 5");
        }
        cfg.default_priority = n;
    }
    if let Some(v) = obj.get("max_title") {
        let n = match v.as_i64() {
            Some(n) => n,
            None => fail(3, "invalid config: 'max_title' must be an integer"),
        };
        if !(1..=500).contains(&n) {
            fail(3, "invalid config: 'max_title' must be between 1 and 500");
        }
        cfg.max_title = n;
    }
    cfg
}

fn parse_tasks(bytes: &[u8], path: &str) -> Vec<Task> {
    let value: Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(e) => fail(3, &format!("invalid data '{}': {}", path, e)),
    };
    let arr = match value.as_array() {
        Some(a) => a,
        None => fail(3, &format!("invalid data '{}': expected a JSON array", path)),
    };

    let mut seen: HashSet<i64> = HashSet::with_capacity(arr.len());
    let mut tasks: Vec<Task> = Vec::with_capacity(arr.len());
    for (idx, el) in arr.iter().enumerate() {
        let obj = match el.as_object() {
            Some(o) => o,
            None => fail(3, &format!("invalid data '{}': task {} is not an object", path, idx)),
        };
        let id = match obj.get("id").and_then(|v| v.as_i64()) {
            Some(v) if v >= 1 => v,
            _ => fail(3, &format!("invalid data '{}': task {}: 'id' must be an integer >= 1", path, idx)),
        };
        if !seen.insert(id) {
            fail(3, &format!("invalid data '{}': duplicate task id {}", path, id));
        }
        let title = match obj.get("title").and_then(|v| v.as_str()) {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => fail(3, &format!("invalid data '{}': task {}: 'title' must be a non-empty string", path, idx)),
        };
        let priority = match obj.get("priority").and_then(|v| v.as_i64()) {
            Some(v) if (1..=5).contains(&v) => v,
            _ => fail(3, &format!("invalid data '{}': task {}: 'priority' must be an integer between 1 and 5", path, idx)),
        };
        let done = match obj.get("done").and_then(|v| v.as_bool()) {
            Some(v) => v,
            None => fail(3, &format!("invalid data '{}': task {}: 'done' must be a boolean", path, idx)),
        };
        let tag = match obj.get("tag").and_then(|v| v.as_str()) {
            Some(s) => s.to_string(),
            None => fail(3, &format!("invalid data '{}': task {}: 'tag' must be a string", path, idx)),
        };
        tasks.push(Task { id, title, priority, done, tag });
    }
    tasks
}

/// Loads the data file. A missing file means an empty list unless `must_exist`.
fn load_tasks(path: &str, must_exist: bool) -> Vec<Task> {
    match fs::read(path) {
        Ok(bytes) => parse_tasks(&bytes, path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if must_exist {
                fail(2, &format!("cannot read '{}': {}", path, e));
            }
            Vec::new()
        }
        Err(e) => fail(2, &format!("cannot read '{}': {}", path, e)),
    }
}

fn save_tasks(path: &str, tasks: &[Task]) {
    let arr: Vec<Value> = tasks.iter().map(|t| t.to_value()).collect();
    let text = match serde_json::to_string(&Value::Array(arr)) {
        Ok(t) => t,
        Err(e) => fail(2, &format!("cannot encode tasks: {}", e)),
    };
    if let Err(e) = write_atomic(path, text.as_bytes()) {
        fail(2, &format!("cannot write '{}': {}", path, e));
    }
}

fn parse_task_id(raw: &str, command: &str) -> i64 {
    match raw.parse::<i64>() {
        Ok(v) if v >= 1 => v,
        _ => fail(1, &format!("invalid task id '{}' for '{}'", raw, command)),
    }
}

fn cmd_add(rest: &[String], cfg: &Config, data_path: &str) {
    let mut title: Option<String> = None;
    let mut priority: Option<i64> = None;
    let mut tag = String::new();

    let mut j = 0;
    while j < rest.len() {
        let a = &rest[j];
        if a == "--priority" || a.starts_with("--priority=") {
            let raw = if let Some(v) = a.strip_prefix("--priority=") {
                v.to_string()
            } else {
                j += 1;
                if j >= rest.len() {
                    fail(1, "missing value for --priority");
                }
                rest[j].clone()
            };
            let n = match raw.parse::<i64>() {
                Ok(n) => n,
                Err(_) => fail(1, &format!("invalid priority '{}'", raw)),
            };
            if !(1..=5).contains(&n) {
                fail(1, "priority must be between 1 and 5");
            }
            priority = Some(n);
            j += 1;
        } else if a == "--tag" || a.starts_with("--tag=") {
            if let Some(v) = a.strip_prefix("--tag=") {
                tag = v.to_string();
            } else {
                j += 1;
                if j >= rest.len() {
                    fail(1, "missing value for --tag");
                }
                tag = rest[j].clone();
            }
            j += 1;
        } else if a.starts_with("--") {
            fail(1, &format!("unknown option '{}' for 'add'", a));
        } else {
            if title.is_some() {
                fail(1, "unexpected extra argument for 'add'");
            }
            title = Some(a.clone());
            j += 1;
        }
    }

    let title = match title {
        Some(t) => t,
        None => fail(1, "missing title for 'add'"),
    };
    if title.is_empty() {
        fail(1, "title must not be empty");
    }
    if (title.len() as i64) > cfg.max_title {
        fail(1, &format!("title too long (max {} bytes)", cfg.max_title));
    }
    let priority = priority.unwrap_or(cfg.default_priority);

    let mut tasks = load_tasks(data_path, false);
    let max_id = tasks.iter().map(|t| t.id).max().unwrap_or(0);
    let next_id = max_id
        .checked_add(1)
        .unwrap_or_else(|| fail(1, "task id overflow"));
    tasks.push(Task {
        id: next_id,
        title,
        priority,
        done: false,
        tag,
    });
    save_tasks(data_path, &tasks);
    println!("added {}", next_id);
}

fn cmd_list(rest: &[String], data_path: &str) {
    let mut pending = false;
    let mut as_json = false;
    for a in rest {
        match a.as_str() {
            "--pending" => pending = true,
            "--json" => as_json = true,
            other => fail(1, &format!("unknown argument '{}' for 'list'", other)),
        }
    }

    let tasks = load_tasks(data_path, false);
    let mut list: Vec<&Task> = tasks
        .iter()
        .filter(|t| !pending || !t.done)
        .collect();
    list.sort_by_key(|t| t.id);

    if as_json {
        let arr: Vec<Value> = list.iter().map(|t| t.to_value()).collect();
        match serde_json::to_string(&Value::Array(arr)) {
            Ok(s) => println!("{}", s),
            Err(e) => fail(2, &format!("cannot encode tasks: {}", e)),
        }
    } else {
        let mut out = String::new();
        for t in list {
            let mark = if t.done { "x" } else { " " };
            let tag = if t.tag.is_empty() { "-" } else { t.tag.as_str() };
            out.push_str(&format!("#{} [{}] p{} {} {}\n", t.id, mark, t.priority, tag, t.title));
        }
        print!("{}", out);
    }
}

fn cmd_done(rest: &[String], data_path: &str) {
    if rest.len() != 1 {
        fail(1, "usage: tasks_rs done <id>");
    }
    let id = parse_task_id(&rest[0], "done");
    let mut tasks = load_tasks(data_path, false);
    let Some(task) = tasks.iter_mut().find(|t| t.id == id) else {
        fail(4, &format!("task {} not found", id));
    };
    if task.done {
        println!("already done {}", id);
        return;
    }
    task.done = true;
    save_tasks(data_path, &tasks);
    println!("done {}", id);
}

fn cmd_remove(rest: &[String], data_path: &str) {
    if rest.len() != 1 {
        fail(1, "usage: tasks_rs remove <id>");
    }
    let id = parse_task_id(&rest[0], "remove");
    let mut tasks = load_tasks(data_path, false);
    let Some(pos) = tasks.iter().position(|t| t.id == id) else {
        fail(4, &format!("task {} not found", id));
    };
    tasks.remove(pos);
    save_tasks(data_path, &tasks);
    println!("removed {}", id);
}

fn cmd_stats(rest: &[String], data_path: &str) {
    if !rest.is_empty() {
        fail(1, "usage: tasks_rs stats");
    }
    let tasks = load_tasks(data_path, false);
    let total = tasks.len();
    let done = tasks.iter().filter(|t| t.done).count();
    let pending = total - done;
    let mut per_priority = [0usize; 5];
    for t in &tasks {
        if (1..=5).contains(&t.priority) {
            per_priority[(t.priority - 1) as usize] += 1;
        }
    }
    println!(
        "total={} pending={} done={} p1={} p2={} p3={} p4={} p5={}",
        total, pending, done, per_priority[0], per_priority[1], per_priority[2], per_priority[3], per_priority[4]
    );
}

fn cmd_validate(rest: &[String], data_path: &str) {
    if !rest.is_empty() {
        fail(1, "usage: tasks_rs validate");
    }
    // Missing file -> exit 2, invalid JSON/schema -> exit 3 (both inside load/parse).
    let _ = load_tasks(data_path, true);
    println!("ok");
}

fn cmd_export(rest: &[String], data_path: &str) {
    if rest.len() != 1 {
        fail(1, "usage: tasks_rs export <path>");
    }
    let out_path = &rest[0];
    let mut tasks = load_tasks(data_path, true);
    tasks.sort_by_key(|t| t.id);
    let arr: Vec<Value> = tasks.iter().map(|t| t.to_value()).collect();
    let text = match serde_json::to_string_pretty(&Value::Array(arr)) {
        Ok(t) => t,
        Err(e) => fail(2, &format!("cannot encode tasks: {}", e)),
    };
    if let Err(e) = write_atomic(out_path, text.as_bytes()) {
        fail(2, &format!("cannot write '{}': {}", out_path, e));
    }
    println!("exported {}", out_path);
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();

    let mut file_opt: Option<String> = None;
    let mut config_opt: Option<String> = None;
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--file" || a.starts_with("--file=") {
            let v = if let Some(v) = a.strip_prefix("--file=") {
                v.to_string()
            } else {
                i += 1;
                if i >= args.len() {
                    fail(1, "missing value for --file");
                }
                args[i].clone()
            };
            file_opt = Some(v);
            i += 1;
        } else if a == "--config" || a.starts_with("--config=") {
            let v = if let Some(v) = a.strip_prefix("--config=") {
                v.to_string()
            } else {
                i += 1;
                if i >= args.len() {
                    fail(1, "missing value for --config");
                }
                args[i].clone()
            };
            config_opt = Some(v);
            i += 1;
        } else if a.starts_with("--") && a.len() > 2 {
            fail(1, &format!("unknown global option '{}'", a));
        } else {
            break;
        }
    }

    if i >= args.len() {
        eprintln!("error: missing command");
        eprintln!("{}", USAGE);
        process::exit(1);
    }
    let command = args[i].clone();
    let rest: Vec<String> = args[i + 1..].to_vec();

    let cfg = load_config(config_opt.as_deref());
    let data_path: String = file_opt.unwrap_or_else(|| cfg.file.clone());

    match command.as_str() {
        "add" => cmd_add(&rest, &cfg, &data_path),
        "list" => cmd_list(&rest, &data_path),
        "done" => cmd_done(&rest, &data_path),
        "remove" => cmd_remove(&rest, &data_path),
        "stats" => cmd_stats(&rest, &data_path),
        "validate" => cmd_validate(&rest, &data_path),
        "export" => cmd_export(&rest, &data_path),
        other => fail(1, &format!("unknown command '{}'", other)),
    }
}

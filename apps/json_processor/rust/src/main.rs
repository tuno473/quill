//! JSON processor (Rust equivalent).
//!
//! Usage: processor_rs <input.json> <output.json> [min_score]
//!
//! Exit codes:
//!   1 -> bad usage (stderr)
//!   2 -> input/output I/O error (stderr)
//!   3 -> invalid JSON or schema mismatch in input (stderr)

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::process;

// Shared normalization policy (identical in the Quill and C processors):
// trim only ASCII space, tab, CR and LF; fold only ASCII A-Z/a-z; leave all
// non-ASCII characters unchanged.
const JSON_DEPTH_LIMIT: usize = 400;

fn is_ascii_trim_byte(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn trim_ascii(s: &str) -> &str {
    let b = s.as_bytes();
    let mut a = 0usize;
    let mut z = b.len();
    while a < z && is_ascii_trim_byte(b[a]) {
        a += 1;
    }
    while z > a && is_ascii_trim_byte(b[z - 1]) {
        z -= 1;
    }
    &s[a..z]
}

fn lower_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        out.push(ch.to_ascii_lowercase());
    }
    out
}

fn upper_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        out.push(ch.to_ascii_uppercase());
    }
    out
}

// Pre-scan the input before serde_json:
//  - enforce the same 400-container nesting limit as the Quill runtime and the
//    C json-c tokenizer;
//  - rewrite a JSON integer token "-0" to "0" so it deserializes as an integer
//    (serde_json otherwise parses it as floating-point -0.0). Only an exact
//    "-0" token in value position is rewritten; "-0.0", "-0e1" and "-00" are
//    left untouched and rejected by the schema/integer checks.
fn normalize_json_input(input: &[u8]) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while i < input.len() {
        let b = input[i];
        if in_string {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => {
                in_string = true;
                out.push(b);
                i += 1;
            }
            b'[' | b'{' => {
                depth += 1;
                if depth > JSON_DEPTH_LIMIT {
                    return Err("nesting too deep");
                }
                out.push(b);
                i += 1;
            }
            b']' | b'}' => {
                if depth > 0 {
                    depth -= 1;
                }
                out.push(b);
                i += 1;
            }
            b'-' if i + 1 < input.len() && input[i + 1] == b'0' => {
                let after = input.get(i + 2).copied();
                let prev_ok = i == 0
                    || matches!(
                        input[i - 1],
                        b' ' | b'\t' | b'\r' | b'\n' | b'[' | b',' | b':'
                    );
                let after_ok = match after {
                    None => true,
                    Some(c) => matches!(
                        c,
                        b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}'
                    ),
                };
                if prev_ok && after_ok {
                    out.push(b'0');
                    i += 2;
                } else {
                    out.push(b);
                    i += 1;
                }
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    Ok(out)
}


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

#[derive(Deserialize)]
struct Record {
    id: i64,
    name: String,
    group: String,
    score: i64,
    tags: Vec<String>,
}

#[derive(Serialize)]
struct Item {
    id: i64,
    name: String,
    group: String,
    score: i64,
    tags: Vec<String>,
    tag_count: usize,
}

#[derive(Serialize)]
struct GroupAgg {
    count: u64,
    sum_score: i64,
    max_score: i64,
}

#[derive(Serialize)]
struct Output {
    total: usize,
    kept: usize,
    sum_score: i64,
    groups: BTreeMap<String, GroupAgg>,
    items: Vec<Item>,
}

fn fail(code: i32, msg: &str) -> ! {
    eprintln!("error: {}", msg);
    process::exit(code);
}

fn usage() -> ! {
    eprintln!("error: usage: processor_rs <input.json> <output.json> [min_score]");
    process::exit(1);
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 2 || args.len() > 3 {
        usage();
    }
    let input_path = &args[0];
    let output_path = &args[1];
    let min_score: i64 = if args.len() == 3 {
        match args[2].parse::<i64>() {
            Ok(v) => v,
            Err(_) => {
                eprintln!("error: invalid min_score '{}'", args[2]);
                usage();
            }
        }
    } else {
        50
    };

    let bytes = match fs::read(input_path) {
        Ok(b) => b,
        Err(e) => fail(2, &format!("cannot read '{}': {}", input_path, e)),
    };

    // BTreeMap<String, Value> is used by serde_json for objects, so the input is
    // fully parsed and every schema rule is checked before anything is written.
    // The nesting limit is enforced explicitly above, matching Quill and C.
    let normalized = match normalize_json_input(&bytes) {
        Ok(v) => v,
        Err(e) => fail(3, &format!("invalid input '{}': {}", input_path, e)),
    };
    let mut de = serde_json::Deserializer::from_slice(&normalized);
    de.disable_recursion_limit();
    let records: Vec<Record> = match Vec::<Record>::deserialize(&mut de) {
        Ok(r) => match de.end() {
            Ok(()) => r,
            Err(e) => fail(3, &format!("invalid input '{}': {}", input_path, e)),
        },
        Err(e) => fail(3, &format!("invalid input '{}': {}", input_path, e)),
    };

    let total = records.len();
    let mut items: Vec<Item> = Vec::new();
    let mut groups: BTreeMap<String, GroupAgg> = BTreeMap::new();
    let mut sum_score: i64 = 0;

    for rec in records {
        if rec.score < min_score {
            continue;
        }
        let doubled = match rec.score.checked_mul(2) {
            Some(v) => v,
            None => fail(3, "score out of range"),
        };
        let group = upper_ascii(trim_ascii(&rec.group));
        if group.as_bytes().contains(&0) {
            fail(3, "schema error: group contains NUL");
        }
        let name = lower_ascii(trim_ascii(&rec.name));
        let tags: Vec<String> = rec
            .tags
            .into_iter()
            .map(|t| lower_ascii(trim_ascii(&t)))
            .collect();
        let tag_count = tags.len();

        sum_score = match sum_score.checked_add(doubled) {
            Some(v) => v,
            None => fail(3, "sum_score out of range"),
        };

        let agg = groups.entry(group.clone()).or_insert(GroupAgg {
            count: 0,
            sum_score: 0,
            max_score: doubled,
        });
        agg.count += 1;
        agg.sum_score = match agg.sum_score.checked_add(doubled) {
            Some(v) => v,
            None => fail(3, "group sum_score out of range"),
        };
        if doubled > agg.max_score {
            agg.max_score = doubled;
        }

        items.push(Item {
            id: rec.id,
            name,
            group,
            score: doubled,
            tags,
            tag_count,
        });
    }

    let kept = items.len();
    let out = Output {
        total,
        kept,
        sum_score,
        groups,
        items,
    };

    let encoded = match serde_json::to_vec(&out) {
        Ok(v) => v,
        Err(e) => fail(2, &format!("cannot encode output: {}", e)),
    };
    if let Err(e) = write_atomic(output_path, &encoded) {
        fail(2, &format!("cannot write '{}': {}", output_path, e));
    }

    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = writeln!(lock, "total={} kept={} sum={}", total, kept, sum_score);
    let _ = lock.flush();
}

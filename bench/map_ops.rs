// Rust counterpart of bench/map_ops.quill, same operations and sizes.
use std::collections::HashMap;
use std::time::Instant;

fn phase(name: &str, t: Instant) {
    println!("{}: {} ms", name, t.elapsed().as_millis());
}

fn main() {
    let mut t = Instant::now();
    let mut m: HashMap<i64, i64> = HashMap::new();
    for i in 0..3_000_000i64 {
        m.insert(i, i);
    }
    phase("insert new (3M)", t);
    println!("  len={}", m.len());

    t = Instant::now();
    for i in 0..3_000_000i64 {
        m.insert(i, i + 1);
    }
    phase("update existing (3M)", t);

    t = Instant::now();
    let mut acc: i64 = 0;
    for i in 0..3_000_000i64 {
        if m.contains_key(&i) {
            acc += m[&i];
        }
    }
    phase("hit has+get (3M)", t);
    println!("  acc={}", acc);

    t = Instant::now();
    acc = 0;
    for i in 0..3_000_000i64 {
        acc += *m.get(&i).unwrap_or(&0);
    }
    phase("hit get_or (3M)", t);

    t = Instant::now();
    let mut misses = 0;
    for i in 3_000_000..6_000_000i64 {
        if !m.contains_key(&i) {
            misses += 1;
        }
    }
    phase("miss has (3M)", t);
    println!("  misses={}", misses);

    t = Instant::now();
    let ks: Vec<i64> = m.keys().cloned().collect();
    phase("keys()", t);
    println!("  keys={}", ks.len());

    t = Instant::now();
    for i in 0..3_000_000i64 {
        m.remove(&i);
    }
    phase("remove (3M)", t);
    println!("  len={}", m.len());

    t = Instant::now();
    m.clear();
    phase("clear", t);
}

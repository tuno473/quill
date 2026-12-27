use std::collections::HashMap;

struct P {
    x: i64,
    y: i64,
}

enum E {
    A(i64),
    B { s: String },
    C,
}

fn main() {
    let mut arr: Vec<i64> = Vec::new();
    let mut m: HashMap<i64, i64> = HashMap::new();
    let mut s = String::new();
    let mut acc: i64 = 0;
    let mut p = P { x: 1, y: 2 };
    for i in 0..2_000_000i64 {
        arr.push(i);
        if arr.len() > 16 {
            acc += arr.pop().unwrap();
        }
        m.insert(i % 1000, i);
        if m.contains_key(&(i % 1000)) {
            acc += m[&(i % 1000)];
        }
        if i % 10 == 0 {
            s.push('x');
            if s.len() > 64 {
                s.clear();
            }
        }
        p.x += 1;
        let e = E::A(i);
        acc += match e {
            E::A(v) => v % 3,
            E::B { s } => s.len() as i64,
            E::C => 0,
        };
    }
    println!("{} {} {} {} {}", acc, s.len(), arr.len(), m.len(), p.x);
}

#[inline]
fn next_div(d: i64) -> i64 {
    (d * 5 + 3) % 97 + 2
}

fn main() {
    let mut s: i64 = 0;
    let mut d: i64 = 3;
    for i in 0..20_000_000i64 {
        s += i % d;
        d = next_div(d);
    }
    println!("{}", s);
}

fn main() {
    let mut s: i64 = 0;
    for i in 0..30_000_000i64 {
        let x = 0 - i;
        s += x / 7 + x % 7;
    }
    println!("{}", s);
}

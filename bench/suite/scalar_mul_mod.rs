fn main() {
    let mut s: i64 = 1;
    for i in 0..20_000_000i64 {
        s = (s * 7 + i) % 1_000_000_007;
    }
    println!("{}", s);
}

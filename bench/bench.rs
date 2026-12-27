fn fib(n: i64) -> i64 {
    if n < 2 { return n; }
    fib(n - 1) + fib(n - 2)
}
fn main() {
    let mut s: i64 = 0;
    for i in 0..200_000_000i64 {
        s += i % 7;
    }
    let f = fib(34);
    println!("{} {}", s, f);
}

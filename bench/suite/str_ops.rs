fn main() {
    let mut s = String::new();
    for _ in 0..20000 {
        s.push_str("alpha,beta,gamma;");
    }
    let parts: Vec<&str> = s.split(';').collect();
    let replaced = s.replace("beta", "BETA");
    let joined = parts.join(":");
    println!("{} {} {}", parts.len(), replaced.len(), joined.len());
}

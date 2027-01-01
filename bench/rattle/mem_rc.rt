use std::rc::Rc;

fn main() {
    let base = Rc::new("abcdefghij".repeat(4));
    let mut slots: Vec<Rc<String>> = Vec::new();
    for _ in 0..3_000_000 {
        if slots.len() >= 8 {
            slots.pop();
        } else {
            slots.push(Rc::clone(&base));
        }
    }
    println!("{}", slots.len());
}

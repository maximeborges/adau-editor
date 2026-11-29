fn main() {
    let a: Vec<String> = std::env::args().collect();
    let b = sigma100::catalog::grown_body(&a[1], a[2].parse().unwrap()).expect("body");
    println!("{}\n----\n{}", b.layout, b.text);
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (lines, layout) = sigma100::optimise::shared_mux_lines(&a[1], a[2].parse().unwrap()).expect("body");
    println!("{layout}\n----");
    for l in lines {
        println!("{l}");
    }
}

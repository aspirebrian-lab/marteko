fn main() {
    let mut total = 0.0f64;
    let mut sign = 1.0f64;
    for k in 1..=200_000_000i64 {
        total += sign / (2 * k - 1) as f64;
        sign = -sign;
    }
    let pi = total * 4.0;
    println!("{}", (pi * 1e9).round() as i64);
}

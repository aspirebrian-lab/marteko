fn main() {
    let mut numbers: Vec<i64> = vec![1];
    for _ in 0..22 {
        let shift = numbers.len() as i64;
        for i in 0..numbers.len() {
            let y = numbers[i] + shift;
            numbers.push(y);
        }
    }
    let mut picked: Vec<i64> = numbers.into_iter().filter(|&x| x > 1000).collect();
    picked.sort_unstable_by(|a, b| b.cmp(a));
    picked.truncate(100_000);
    let picked: Vec<i64> = picked.iter().map(|x| x * 3).collect();
    println!("{}", picked.len());
    let total: i64 = picked.iter().sum();
    println!("{total}");
}

struct Person {
    id: i64,
    name: String,
    age: i64,
}

fn main() {
    let people: Vec<Person> = (1..=524_288)
        .map(|n: i64| Person { id: n, name: format!("person {n}"), age: n * 7 - n * 3 })
        .collect();
    match people.iter().find(|p| p.name == "person 99999") {
        Some(p) => println!("{}", p.age),
        None => {
            println!("not found");
            return;
        }
    }
    println!("{}", people.iter().filter(|p| p.age > 300_000).count());
    let mut first: Vec<&Person> = people.iter().filter(|p| p.age >= 100).collect();
    first.sort_by(|a, b| a.name.cmp(&b.name));
    for p in first.iter().take(3) {
        println!("{}", p.name);
    }
    let _ = people[0].id;
}

//! The graphs in the README, made from the files `results*.csv`. Everything in them was measured.

use std::fmt::Write;
use std::path::Path;

/// One line of `results.csv`.
#[derive(Clone, Debug)]
pub struct Row {
    pub task: String,
    pub visitors: usize,
    pub server: String,
    pub per_second: f64,
    /// In microseconds: half of the requests, 99% of them, and the longest.
    pub waits: [u32; 3],
    /// In MB, after all tasks with this many visitors.
    pub memory: u64,
}

const HEAD: &str = "task,visitors,server,requests per second,half waits (us),99% waits (us),longest wait (us),memory (MB)";

pub fn save(file: &Path, rows: &[Row]) -> std::io::Result<()> {
    let mut text = format!("{HEAD}\n");
    for r in rows {
        let [half, most, longest] = r.waits;
        writeln!(text, "{},{},{},{:.0},{half},{most},{longest},{}", r.task, r.visitors, r.server, r.per_second, r.memory)
            .expect("a text has room");
    }
    std::fs::write(file, text)
}

fn read(file: &Path) -> Option<Vec<Row>> {
    let text = std::fs::read_to_string(file).ok()?;
    let row = |line: &str| {
        let p: Vec<&str> = line.split(',').collect();
        Some(Row {
            task: p.first()?.to_string(),
            visitors: p.get(1)?.parse().ok()?,
            server: p.get(2)?.to_string(),
            per_second: p.get(3)?.parse().ok()?,
            waits: [p.get(4)?.parse().ok()?, p.get(5)?.parse().ok()?, p.get(6)?.parse().ok()?],
            memory: p.get(7)?.parse().ok()?,
        })
    };
    text.lines().skip(1).map(row).collect()
}

struct Look {
    name: &'static str,
    back: &'static str,
    text: &'static str,
    quiet: &'static str,
    grid: &'static str,
    /// The first and the second of the two that are compared.
    lines: [&'static str; 2],
}

const LOOKS: [Look; 2] = [
    Look { name: "light", back: "#ffffff", text: "#191919", quiet: "#666666", grid: "#e6e6e6", lines: ["#257de0", "#f47230"] },
    Look { name: "dark", back: "#191919", text: "#efefef", quiet: "#9c9c9c", grid: "#333333", lines: ["#338ced", "#e76624"] },
];

const SERVERS: [&str; 2] = ["Marteko", ".NET"];
const WIDTH: f64 = 960.0;
const ACROSS: usize = 3;
const PANEL: (f64, f64) = (WIDTH / ACROSS as f64, 250.0);
const TOP: f64 = 84.0;

type Panel<'a> = (&'a str, &'a str, &'a dyn Fn(&Row) -> f64);

/// Makes the pictures again.
pub fn draw(from: &Path, into: &Path) -> Result<(), String> {
    for (system, of) in [("Windows", ""), ("Linux", "-linux")] {
        let results = from.join(format!("results{of}.csv"));
        if results.exists() {
            let rows = read(&results).ok_or_else(|| format!("{} cannot be read", results.display()))?;
            pictures(&rows, into, system, of)?;
            // The website shows the same ones.
            pictures(&rows, &from.join("../website/public/graphs"), system, of)?;
        }
    }
    databases(from, into)?;
    databases(from, &from.join("../website/public/graphs"))
}

/// The other databases, only on Windows: Linux does not have all of them.
fn databases(from: &Path, into: &Path) -> Result<(), String> {
    let of = |kind: &str| -> Vec<Row> {
        let rows = read(&from.join(format!("results{kind}.csv"))).unwrap_or_default();
        rows.into_iter().map(|r| Row { task: format!("{}{kind}", r.task), ..r }).collect()
    };
    let kinds = ["-postgres", "-sql-server", "-mongodb"].map(of);
    let speed = |r: &Row| r.per_second;
    if kinds.iter().all(|k| !k.is_empty()) {
        let panels: [Panel; 6] = [
            ("Postgres: read", "db one-postgres", &speed),
            ("SQL Server: read", "db one-sql-server", &speed),
            ("MongoDB: read", "db one-mongodb", &speed),
            ("Postgres: store", "db store-postgres", &speed),
            ("SQL Server: store", "db store-sql-server", &speed),
            ("MongoDB: store", "db store-mongodb", &speed),
        ];
        both_looks(&kinds.concat(), into, "databases", "Windows: requests per second. Higher is better", SERVERS, &panels)?;
    }
    // Both are Marteko here: only the database is different.
    let mut own = Vec::new();
    for (kind, name) in [("-marteko", "MartekoDB"), ("", "SQLite")] {
        let rows = of(kind).into_iter().filter(|r| r.server == "Marteko");
        own.extend(rows.map(|r| Row { task: r.task.replace(kind, ""), server: name.to_string(), ..r }));
    }
    if own.iter().any(|r| r.server == "MartekoDB") {
        let panels: [Panel; 3] =
            [("Find one note", "db one", &speed), ("The last 20 of a shelf", "db 20", &speed), ("Store a note", "db store", &speed)];
        let title = "Windows: requests per second, both in Marteko. Higher is better";
        both_looks(&own, into, "martekodb", title, ["MartekoDB", "SQLite"], &panels)?;
    }
    Ok(())
}

fn both_looks(rows: &[Row], into: &Path, name: &str, title: &str, names: [&str; 2], panels: &[Panel]) -> Result<(), String> {
    for look in &LOOKS {
        let file = into.join(format!("{name}-{}.svg", look.name));
        std::fs::write(&file, picture(rows, title, names, panels, look)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn pictures(rows: &[Row], into: &Path, system: &str, of: &str) -> Result<(), String> {
    std::fs::create_dir_all(into).map_err(|e| e.to_string())?;
    let speed = |r: &Row| r.per_second;
    let most = |r: &Row| f64::from(r.waits[1]) / 1000.0;
    let memory = |r: &Row| r.memory as f64;
    let speeds: [Panel; 6] = [
        ("One word", "hello", &speed),
        ("100 items as JSON", "100 items", &speed),
        ("Receive and check JSON", "send", &speed),
        ("Read from the database", "db one", &speed),
        ("Store in the database", "db store", &speed),
        ("Ask another server", "far", &speed),
    ];
    let waits: [Panel; 3] = [
        ("99% wait less: one word (ms)", "hello", &most),
        ("99% wait less: another server (ms)", "far", &most),
        ("Memory of the server (MB)", "hello", &memory),
    ];
    both_looks(rows, into, &format!("speed{of}"), &format!("{system}: requests per second. Higher is better"), SERVERS, &speeds)?;
    both_looks(rows, into, &format!("waiting{of}"), &format!("{system}: waiting time and memory. Lower is better"), SERVERS, &waits)
}

fn picture(rows: &[Row], title: &str, names: [&str; 2], panels: &[Panel], look: &Look) -> String {
    let height = TOP + panels.len().div_ceil(ACROSS) as f64 * PANEL.1 + 8.0;
    let Look { back, text, quiet, lines, .. } = look;
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {WIDTH} {height}\" role=\"img\" aria-label=\"{title}\" font-family=\"-apple-system, 'Segoe UI', Helvetica, Arial, sans-serif\" font-size=\"12\">\n<rect width=\"{WIDTH}\" height=\"{height}\" fill=\"{back}\"/>\n<text x=\"20\" y=\"30\" font-size=\"18\" font-weight=\"600\" fill=\"{text}\">{title}</text>\n"
    );
    for (i, (server, colour)) in names.iter().zip(lines).enumerate() {
        let x = 20.0 + i as f64 * 104.0;
        writeln!(out, "<path d=\"M{x} 54h18\" stroke=\"{colour}\" stroke-width=\"2\" stroke-linecap=\"round\"/><circle cx=\"{}\" cy=\"54\" r=\"4\" fill=\"{colour}\"/><text x=\"{}\" y=\"58\" fill=\"{text}\">{server}</text>", x + 9.0, x + 25.0).expect("a text has room");
    }
    writeln!(out, "<text x=\"{}\" y=\"58\" text-anchor=\"end\" fill=\"{quiet}\">Across: how many visitors ask at the same time</text>", WIDTH - 20.0).expect("a text has room");
    for (i, panel) in panels.iter().enumerate() {
        let at = ((i % ACROSS) as f64 * PANEL.0, TOP + (i / ACROSS) as f64 * PANEL.1);
        one(&mut out, rows, names, panel, at, look);
    }
    out + "</svg>\n"
}

fn one(out: &mut String, rows: &[Row], names: [&str; 2], (title, task, value): &Panel, (x, y): (f64, f64), look: &Look) {
    let Look { back, text, quiet, grid, lines, .. } = look;
    let rows: Vec<&Row> = rows.iter().filter(|r| r.task == *task).collect();
    let (left, right) = (x + 52.0, x + PANEL.0 - 46.0);
    let (top, bottom) = (y + 34.0, y + PANEL.1 - 40.0);
    let (step, steps) = scale(rows.iter().map(|r| value(r)).fold(0.0, f64::max));
    // Every step to the right is twice as many visitors.
    let last = rows.iter().map(|r| r.visitors).max().unwrap_or(2) as f64;
    let across = |visitors: usize| left + (visitors as f64).log2() / last.log2() * (right - left);
    let up = |v: f64| bottom - v / (step * steps as f64) * (bottom - top);
    let mut put = |line: String| writeln!(out, "{line}").expect("a text has room");

    put(format!("<text x=\"{}\" y=\"{}\" font-size=\"13\" font-weight=\"600\" fill=\"{text}\">{title}</text>", x + 20.0, y + 14.0));
    for i in 0..=steps {
        let v = step * i as f64;
        put(format!("<path d=\"M{left} {0:.1}H{right}\" stroke=\"{grid}\"/><text x=\"{1}\" y=\"{2:.1}\" text-anchor=\"end\" fill=\"{quiet}\">{3}</text>", up(v), left - 8.0, up(v) + 4.0, short(v)));
    }
    let of = |i: usize| rows.iter().filter(move |r| r.server == names[i]);
    for r in of(0) {
        put(format!("<text x=\"{:.1}\" y=\"{}\" text-anchor=\"middle\" fill=\"{quiet}\">{}</text>", across(r.visitors), bottom + 18.0, r.visitors));
    }
    let mut ends = Vec::new();
    for (i, (server, colour)) in names.iter().zip(lines).enumerate() {
        let points: Vec<String> = of(i).map(|r| format!("{:.1},{:.1}", across(r.visitors), up(value(r)))).collect();
        put(format!("<polyline points=\"{}\" fill=\"none\" stroke=\"{colour}\" stroke-width=\"2\" stroke-linejoin=\"round\" stroke-linecap=\"round\"/>", points.join(" ")));
        for r in of(i) {
            put(format!("<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"4\" fill=\"{colour}\" stroke=\"{back}\" stroke-width=\"2\"><title>{server}, {} visitors: {}</title></circle>", across(r.visitors), up(value(r)), r.visitors, short(value(r))));
        }
        ends.extend(of(i).max_by_key(|r| r.visitors).map(|r| value(r)));
    }
    // The last value of both, unless they would be on top of each other.
    if let [a, b] = ends[..]
        && (up(a) - up(b)).abs() >= 13.0
    {
        for v in [a, b] {
            put(format!("<text x=\"{}\" y=\"{:.1}\" fill=\"{text}\">{}</text>", right + 9.0, up(v) + 4.0, short(v)));
        }
    }
}

/// Round steps from 0 to above the highest value: how large, and how many.
fn scale(most: f64) -> (f64, usize) {
    let rough = (most / 4.0).max(0.001);
    let ten = 10f64.powf(rough.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0].into_iter().map(|n| n * ten).find(|s| *s >= rough).unwrap_or(ten * 10.0);
    (step, (most / step).ceil().max(1.0) as usize)
}

fn short(v: f64) -> String {
    match v {
        v if v >= 1_000_000.0 => format!("{:.1}M", v / 1_000_000.0).replace(".0M", "M"),
        v if v >= 100_000.0 => format!("{:.0}K", v / 1000.0),
        v if v >= 1000.0 => format!("{:.1}K", v / 1000.0).replace(".0K", "K"),
        v if v >= 10.0 || v.fract() == 0.0 => format!("{v:.0}"),
        v => format!("{v:.1}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_steps() {
        assert_eq!(scale(351_000.0), (100_000.0, 4));
        assert_eq!(scale(8.0), (2.0, 4));
        assert_eq!([short(0.0), short(2.5), short(400.0), short(5723.0), short(125_400.0), short(1_500_000.0)], ["0", "2.5", "400", "5.7K", "125K", "1.5M"]);
    }
}

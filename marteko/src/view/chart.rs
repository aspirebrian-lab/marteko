//! Responsive charts and their exact values, rendered on the server and in the browser.

use super::{El, el, svg_el};

/// The axis label, numeric position, and each series' plotted and exact value.
type Row = (String, f64, Vec<(f64, String)>);

const LEFT: f64 = 65.0;
const RIGHT: f64 = 495.0;
const TOP: f64 = 12.0;
const BOTTOM: f64 = 188.0;

/// Draws a line or grouped bar chart and a keyboard-accessible data table.
#[doc(hidden)]
pub fn chart(bar: bool, axis: &str, names: Vec<String>, rows: Vec<Row>) -> El {
    let figure = el("figure").class("mk-chart");
    if rows.is_empty() {
        return figure.child(el("p").child("No data to chart."));
    }

    let mut legend = el("ul")
        .class("mk-chart-legend")
        .attr("aria-hidden", "true");
    for (i, name) in names.iter().enumerate() {
        let swatch = series(svg_el("line"), i)
            .attr("x1", 1)
            .attr("x2", 23)
            .attr("y1", 5)
            .attr("y2", 5);
        legend = legend.child(el("li").child((
            svg_el("svg").attr("viewBox", "0 0 24 10").child(swatch),
            name.as_str(),
        )));
    }

    let plot = plot(bar, axis, &names, &rows);
    let headers = el("tr")
        .child(el("th").attr("scope", "col").child(axis))
        .children(
            names
                .iter()
                .map(|name| el("th").attr("scope", "col").child(name.as_str())),
        );
    let body = el("tbody").children(rows.iter().map(|(label, _, values)| {
        el("tr")
            .child(el("th").attr("scope", "row").child(label.as_str()))
            .children(
                values
                    .iter()
                    .map(|(_, exact)| el("td").child(exact.as_str())),
            )
    }));

    figure.child(legend).child(plot).child(
        el("details")
            .child(el("summary").child("Chart data"))
            .child(
                el("div")
                    .class("mk-chart-data")
                    .attr("tabindex", "0")
                    .attr("role", "region")
                    .attr("aria-label", "Chart data")
                    .child(el("table").child(el("thead").child(headers)).child(body)),
            ),
    )
}

fn series(element: El, index: usize) -> El {
    element
        .class("mk-chart-series")
        .class(&format!("mk-chart-series-{}", index % 6))
}

/// Normalises before subtracting so even opposite large finite values fit.
fn position(value: f64, low: f64, high: f64) -> f64 {
    if low == high {
        return 0.5;
    }
    let scale = low.abs().max(high.abs());
    (value / scale - low / scale) / (high / scale - low / scale)
}

fn range(values: impl Iterator<Item = f64>) -> (f64, f64) {
    values
        .filter(|value| value.is_finite())
        .fold((0.0_f64, 0.0_f64), |(low, high), value| {
            (low.min(value), high.max(value))
        })
}

fn plot(bar: bool, axis: &str, names: &[String], rows: &[Row]) -> El {
    let (low, mut high) = range(
        rows.iter()
            .flat_map(|(_, _, values)| values.iter().map(|(value, _)| *value)),
    );
    if low == high {
        high = 1.0;
    }
    let y = |value| BOTTOM - position(value, low, high) * (BOTTOM - TOP);
    let mut plot = svg_el("svg")
        .class("mk-chart-plot")
        .attr("viewBox", "0 0 520 230")
        .attr("aria-hidden", "true")
        .attr("focusable", "false");
    for i in 0..=4 {
        let fraction = f64::from(i) / 4.0;
        let value = low * (1.0 - fraction) + high * fraction;
        let tick = BOTTOM - fraction * (BOTTOM - TOP);
        plot = plot.child(grid_line(LEFT, RIGHT, tick)).child(label(
            LEFT - 8.0,
            tick + 4.0,
            "end",
            tick_label(value),
        ));
    }
    plot = plot.child(grid_line(LEFT, RIGHT, y(0.0)).class("mk-chart-zero"));
    plot = if bar {
        bars(plot, rows, names, y)
    } else {
        lines(plot, rows, names, y)
    };
    plot.child(label(
        (LEFT + RIGHT) / 2.0,
        224.0,
        "middle",
        axis.to_owned(),
    ))
}

fn grid_line(left: f64, right: f64, y: f64) -> El {
    svg_el("line")
        .class("mk-chart-grid")
        .attr("x1", left)
        .attr("x2", right)
        .attr("y1", y)
        .attr("y2", y)
}

fn label(x: f64, y: f64, anchor: &str, text: String) -> El {
    svg_el("text")
        .attr("x", x)
        .attr("y", y)
        .attr("text-anchor", anchor)
        .child(text)
}

fn tick_label(value: f64) -> String {
    let magnitude = value.abs();
    if magnitude >= 1_000_000.0 || (magnitude > 0.0 && magnitude < 0.01) {
        return format!("{value:.1e}");
    }
    format!("{value:.2}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

fn bars(mut plot: El, rows: &[Row], names: &[String], y: impl Fn(f64) -> f64) -> El {
    let group = (RIGHT - LEFT) / rows.len() as f64;
    let width = group * 0.76 / names.len() as f64;
    let stride = rows.len().div_ceil(6);
    for (i, (name, _, values)) in rows.iter().enumerate() {
        let center = LEFT + (i as f64 + 0.5) * group;
        if i % stride == 0 {
            let mut short: String = name.chars().take(7).collect();
            if short.len() < name.len() {
                short.push('…');
            }
            plot = plot.child(label(center, 205.0, "middle", short));
        }
        for (j, (value, exact)) in values
            .iter()
            .enumerate()
            .filter(|(_, (value, _))| value.is_finite())
        {
            let baseline = y(0.0);
            let top = y(*value);
            let x = center - group * 0.38 + width * j as f64;
            plot = plot.child(
                series(svg_el("rect"), j)
                    .attr("x", x)
                    .attr("y", top.min(baseline))
                    .attr("width", width * 0.9)
                    .attr("height", (baseline - top).abs())
                    .child(svg_el("title").child(format!("{name}, {}: {exact}", names[j]))),
            );
        }
    }
    plot
}

fn lines(mut plot: El, rows: &[Row], names: &[String], y: impl Fn(f64) -> f64) -> El {
    let mut sorted: Vec<_> = rows.iter().filter(|row| row.1.is_finite()).collect();
    sorted.sort_by(|a, b| a.1.total_cmp(&b.1));
    let (Some(first), Some(last)) = (sorted.first(), sorted.last()) else {
        return plot;
    };
    let (low, high) = (first.1, last.1);
    let x = |value| LEFT + (RIGHT - LEFT) * position(value, low, high);
    for i in 0..=4 {
        if low == high && i != 2 {
            continue;
        }
        let fraction = f64::from(i) / 4.0;
        let value = low * (1.0 - fraction) + high * fraction;
        plot = plot.child(label(x(value), 205.0, "middle", tick_label(value)));
    }
    for (j, series_name) in names.iter().enumerate() {
        let mut path = String::new();
        let mut drawing = false;
        let mut points = Vec::new();
        for (name, at, values) in &sorted {
            let (value, exact) = &values[j];
            if !value.is_finite() {
                drawing = false;
                continue;
            }
            let (x, y) = (x(*at), y(*value));
            use std::fmt::Write as _;
            write!(path, "{}{x:.2},{y:.2}", if drawing { 'L' } else { 'M' }).unwrap();
            drawing = true;
            points.push(
                series(svg_el("circle"), j)
                    .attr("cx", x)
                    .attr("cy", y)
                    .attr("r", 3)
                    .child(svg_el("title").child(format!("{name}, {series_name}: {exact}"))),
            );
        }
        plot = plot
            .child(series(svg_el("path"), j).attr("d", path))
            .children(points);
    }
    plot
}

//! Responsive charts and their exact values, rendered on the server and in the browser.

use super::{El, el, svg_el};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The axis label, numeric position, and each series' plotted and exact value.
type Row = (String, f64, Vec<(f64, String)>);

const LEFT: f64 = 65.0;
const RIGHT: f64 = 495.0;
const TOP: f64 = 12.0;
const BOTTOM: f64 = 188.0;

/// Draws a line or grouped bar chart and a keyboard-accessible data table.
#[doc(hidden)]
pub fn chart(bar: bool, axis: &str, names: Vec<String>, rows: Vec<Row>) -> El {
    static NEXT_CHART_ID: AtomicUsize = AtomicUsize::new(1);
    let chart_id = NEXT_CHART_ID.fetch_add(1, Ordering::Relaxed);
    let figure = el("figure").class("mk-chart");
    if rows.is_empty() {
        return figure.child(el("p").child("No data to chart."));
    }

    let summary = summary(bar, axis, &names, &rows);
    let plot = plot(bar, axis, &names, &rows, chart_id);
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

    figure.child(summary).child(plot).child(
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

fn summary(bar: bool, axis: &str, names: &[String], rows: &[Row]) -> El {
    let latest = if bar {
        rows.iter().rev().find(|row| row.1.is_finite())
    } else {
        rows.iter()
            .filter(|row| row.1.is_finite())
            .max_by(|a, b| a.1.total_cmp(&b.1))
    };
    let mut summary = el("div")
        .class("mk-chart-summary")
        .attr("role", "group")
        .attr("aria-label", "Latest chart values");
    let Some((label, _, values)) = latest else {
        return summary;
    };
    summary = summary.child(
        el("span")
            .class("mk-chart-period")
            .child(format!("{axis}: {label}")),
    );
    for (index, (name, (_, value))) in names.iter().zip(values).enumerate() {
        summary = summary.child(
            el("div")
                .class("mk-chart-stat")
                .class(&format!("mk-chart-series-{}", index % 6))
                .child(el("span").class("mk-chart-stat-name").child(name.as_str()))
                .child(
                    el("strong")
                        .class("mk-chart-stat-value")
                        .child(grouped_number(value)),
                ),
        );
    }
    summary
}

fn grouped_number(value: &str) -> String {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let (sign, digits) = whole
        .strip_prefix('-')
        .map_or(("", whole), |digits| ("-", digits));
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) || digits.len() <= 3 {
        return value.to_owned();
    }
    let mut grouped = String::with_capacity(value.len() + digits.len() / 3);
    grouped.push_str(sign);
    let first = digits.len() % 3;
    if first != 0 {
        grouped.push_str(&digits[..first]);
    }
    for (index, chunk) in digits[first..].as_bytes().chunks(3).enumerate() {
        if first != 0 || index != 0 {
            grouped.push(',');
        }
        grouped.push_str(std::str::from_utf8(chunk).expect("ASCII digits"));
    }
    if !fraction.is_empty() {
        grouped.push('.');
        grouped.push_str(fraction);
    }
    grouped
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

fn plot(bar: bool, axis: &str, names: &[String], rows: &[Row], chart_id: usize) -> El {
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
    plot = plot.child(fill_gradients(chart_id, names.len(), bar));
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
        bars(plot, rows, names, y, chart_id)
    } else {
        lines(plot, rows, names, y, chart_id)
    };
    plot.child(label(
        (LEFT + RIGHT) / 2.0,
        224.0,
        "middle",
        axis.to_owned(),
    ))
}

fn fill_gradients(chart_id: usize, count: usize, bars: bool) -> El {
    let mut defs = svg_el("defs");
    for index in 0..count {
        let gradient = svg_el("linearGradient")
            .attr("id", format!("mk-chart-fill-{chart_id}-{index}"))
            .attr("x1", "0")
            .attr("y1", "0")
            .attr("x2", "0")
            .attr("y2", "1")
            .class(&format!("mk-chart-series-{}", index % 6))
            .child(
                svg_el("stop")
                    .attr("offset", "0%")
                    .attr("stop-color", "var(--mk-series)")
                    .attr("stop-opacity", if bars { "0.95" } else { "0.34" }),
            )
            .child(
                svg_el("stop")
                    .attr("offset", "100%")
                    .attr("stop-color", "var(--mk-series)")
                    .attr("stop-opacity", if bars { "0.42" } else { "0.01" }),
            );
        defs = defs.child(gradient);
    }
    defs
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

fn bars(
    mut plot: El,
    rows: &[Row],
    names: &[String],
    y: impl Fn(f64) -> f64,
    chart_id: usize,
) -> El {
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
                    .class("mk-chart-bar")
                    .attr("x", x)
                    .attr("y", top.min(baseline))
                    .attr("width", width * 0.9)
                    .attr("height", (baseline - top).abs())
                    .attr("rx", 5)
                    .attr("style", format!("fill: url(#mk-chart-fill-{chart_id}-{j})"))
                    .child(svg_el("title").child(format!("{name}, {}: {exact}", names[j]))),
            );
        }
    }
    plot
}

fn lines(
    mut plot: El,
    rows: &[Row],
    names: &[String],
    y: impl Fn(f64) -> f64,
    chart_id: usize,
) -> El {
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
        let mut runs: Vec<Vec<(f64, f64)>> = Vec::new();
        let mut run = Vec::new();
        let mut markers = Vec::new();
        for (name, at, values) in &sorted {
            let (value, exact) = &values[j];
            if !value.is_finite() {
                if !run.is_empty() {
                    runs.push(std::mem::take(&mut run));
                }
                continue;
            }
            let (x, y) = (x(*at), y(*value));
            run.push((x, y));
            markers.push(
                series(svg_el("circle"), j)
                    .attr("cx", x)
                    .attr("cy", y)
                    .attr("r", 3)
                    .child(svg_el("title").child(format!("{name}, {series_name}: {exact}"))),
            );
        }
        if !run.is_empty() {
            runs.push(run);
        }
        for points in runs {
            if points.len() > 1 {
                let area = area_path(&points);
                plot = plot.child(
                    series(svg_el("path"), j)
                        .class("mk-chart-area")
                        .attr("style", format!("fill: url(#mk-chart-fill-{chart_id}-{j})"))
                        .attr("d", area),
                );
            }
            plot = plot.child(series(svg_el("path"), j).attr("d", curve_path(&points)));
        }
        plot = plot.children(markers);
    }
    plot
}

fn curve_path(points: &[(f64, f64)]) -> String {
    let Some((first_x, first_y)) = points.first() else {
        return String::new();
    };
    let mut path = format!("M{first_x:.2},{first_y:.2}");
    curve_segments(&mut path, points);
    path
}

fn area_path(points: &[(f64, f64)]) -> String {
    let (first_x, first_y) = points[0];
    let (last_x, _) = points[points.len() - 1];
    let mut path = format!("M{first_x:.2},{BOTTOM:.2} L{first_x:.2},{first_y:.2}");
    curve_segments(&mut path, points);
    write!(path, " L{last_x:.2},{BOTTOM:.2} Z").unwrap();
    path
}

fn curve_segments(path: &mut String, points: &[(f64, f64)]) {
    for pair in points.windows(2) {
        let (x1, y1) = pair[0];
        let (x2, y2) = pair[1];
        let middle = (x1 + x2) / 2.0;
        write!(path, " C{middle:.2},{y1:.2} {middle:.2},{y2:.2} {x2:.2},{y2:.2}").unwrap();
    }
}

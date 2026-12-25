//! The interactive form of a chart: one file, no network, readable without a mouse or script.

use super::{Chart, ChartSpec, Kind, scale::with_unit};
use crate::svg::{FONT, escape, script_json};
use serde_json::json;
use std::fmt::Write as _;

const STYLE: &str = include_str!("chart.css");
const SCRIPT: &str = include_str!("chart.js");

pub(super) fn page(spec: &ChartSpec, chart: &Chart) -> String {
    let theme = spec.theme.theme();
    let switches = spec.series.len() > 1 && matches!(spec.kind, Kind::Line | Kind::Scatter);
    let mut buttons = String::new();
    if switches {
        buttons.push_str("<div class=\"switches\" role=\"group\" aria-label=\"Series shown\">");
        for (index, series) in spec.series.iter().enumerate() {
            let _ = write!(
                buttons,
                "<button type=\"button\" aria-pressed=\"true\" data-series=\"{index}\">{}</button>",
                escape(&series.name)
            );
        }
        buttons.push_str("</div>");
    }
    let marks: Vec<_> = chart
        .marks
        .iter()
        .map(|mark| {
            let name = spec
                .series
                .get(mark.series)
                .map_or("", |series| series.name.as_str());
            let mut text = with_unit(mark.value, &spec.y.unit);
            if let (Some(low), Some(high)) = (mark.low, mark.high) {
                let _ = write!(
                    text,
                    " ({} to {})",
                    with_unit(low, &spec.y.unit),
                    with_unit(high, &spec.y.unit)
                );
            }
            json!({"s": mark.series, "n": name, "l": mark.label, "v": text,
                "x": (mark.cx * 100.0).round() / 100.0, "y": (mark.cy * 100.0).round() / 100.0})
        })
        .collect();
    let data = script_json(&json!({"width": spec.width, "height": spec.height, "marks": marks}));
    let vars = format!(
        "--ground:{};--ink:{};--muted:{};--hairline:{};--wash:{};--accent:{};--font:{FONT}",
        theme.ground, theme.ink, theme.muted, theme.hairline, theme.wash, theme.series[0]
    );
    format!(
        concat!(
            "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n",
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n",
            "<title>{title}</title>\n<style>:root{{{vars}}}\n{style}</style>\n</head>\n<body>\n",
            "<main>\n<h1 class=\"hidden\">{title}</h1>\n{buttons}",
            "<div class=\"plot\" id=\"plot\" tabindex=\"0\" role=\"application\" ",
            "aria-label=\"{title}. Use the arrow keys to read each value.\">\n{svg}",
            "<div class=\"tip\" id=\"tip\" hidden></div>\n</div>\n",
            "<p class=\"hidden\" id=\"live\" aria-live=\"polite\"></p>\n{table}</main>\n",
            "<script type=\"application/json\" id=\"chart-data\">{data}</script>\n",
            "<script>\n{script}</script>\n</body>\n</html>\n"
        ),
        title = escape(&spec.title),
        vars = vars,
        style = STYLE,
        buttons = buttons,
        svg = chart.svg,
        table = table(spec, chart),
        data = data,
        script = SCRIPT,
    )
}

/// The numbers as a table, so nothing depends on reading the picture.
fn table(spec: &ChartSpec, chart: &Chart) -> String {
    let own_x = spec.series.iter().any(|series| !series.x.is_empty());
    let head = if spec.x.label.is_empty() {
        "Item"
    } else {
        spec.x.label.as_str()
    };
    let mut out = String::from(
        "<details>\n<summary>Data table</summary>\n<div class=\"scroll\"><table>\n<thead><tr>",
    );
    let value_name = |index: usize| {
        let name = &spec.series[index].name;
        if name.is_empty() {
            if spec.y.label.is_empty() {
                "Value"
            } else {
                &spec.y.label
            }
            .to_string()
        } else {
            name.clone()
        }
    };
    if own_x || spec.kind == Kind::Histogram {
        let _ = write!(
            out,
            "<th scope=\"col\">Series</th><th scope=\"col\">{}</th><th scope=\"col\">{}</th></tr></thead>\n<tbody>\n",
            escape(head),
            escape(if spec.y.label.is_empty() {
                "Value"
            } else {
                &spec.y.label
            })
        );
        for mark in &chart.marks {
            let _ = writeln!(
                out,
                "<tr><td>{}</td><th scope=\"row\">{}</th><td class=\"n\">{}</td></tr>",
                escape(&value_name(mark.series.min(spec.series.len() - 1))),
                escape(&mark.label),
                escape(&with_unit(mark.value, &spec.y.unit))
            );
        }
    } else {
        let _ = write!(out, "<th scope=\"col\">{}</th>", escape(head));
        for index in 0..spec.series.len() {
            let _ = write!(out, "<th scope=\"col\">{}</th>", escape(&value_name(index)));
        }
        out.push_str("</tr></thead>\n<tbody>\n");
        for (at, name) in spec.categories.iter().enumerate() {
            let _ = write!(out, "<tr><th scope=\"row\">{}</th>", escape(name));
            for series in &spec.series {
                let text = match series.values.get(at).copied().flatten() {
                    Some(value) => with_unit(value, &spec.y.unit),
                    None => "no data".into(),
                };
                let _ = write!(out, "<td class=\"n\">{}</td>", escape(&text));
            }
            out.push_str("</tr>\n");
        }
    }
    out.push_str("</tbody></table></div>\n</details>\n");
    out
}

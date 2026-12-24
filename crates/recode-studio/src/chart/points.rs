//! Lines and scatter plots.

use super::frame::{
    BODY, Frame, LABEL, MARGIN, axis_title, color_of, dashed, extent, interval, marker, thin,
};
use super::scale::{Scale, date_days, show, ticks, with_unit};
use super::{Chart, ChartError, ChartSpec, Kind, Mark, Paint, ScaleKind, readback};
use crate::svg::{TextStyle, num, text_width};
use std::fmt::Write as _;

/// Where each category or x value sits, and the labels along the axis.
struct Across {
    places: Vec<Vec<f64>>,
    ticks: Vec<(f64, String)>,
    numeric: bool,
}

fn across(spec: &ChartSpec, left: f64, right: f64) -> Across {
    let own_x = spec.series.iter().any(|series| !series.x.is_empty());
    let dates: Option<Vec<f64>> = spec.categories.iter().map(|text| date_days(text)).collect();
    if !own_x && let Some(days) = dates.filter(|days| days.len() > 1) {
        let lo = days.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = days
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max)
            .max(lo + 1.0);
        let scale = Scale::new(ScaleKind::Linear, lo, hi, left, right);
        let places: Vec<f64> = days.iter().map(|day| scale.place(*day)).collect();
        return Across {
            ticks: thin(&places, &spec.categories),
            places: vec![places; spec.series.len()],
            numeric: false,
        };
    }
    if own_x {
        let all = || {
            spec.series
                .iter()
                .flat_map(|series| series.x.iter().copied())
        };
        let ends = (
            all().fold(f64::INFINITY, f64::min),
            all().fold(f64::NEG_INFINITY, f64::max),
        );
        let (lo, hi, values) = ticks(spec.x.scale, ends, (spec.x.min, spec.x.max), false, 7.0);
        let scale = Scale::new(spec.x.scale, lo, hi, left, right);
        return Across {
            places: spec
                .series
                .iter()
                .map(|series| series.x.iter().map(|x| scale.place(*x)).collect())
                .collect(),
            ticks: values
                .iter()
                .map(|value| (scale.place(*value), show(*value)))
                .collect(),
            numeric: true,
        };
    }
    let count = spec.categories.len();
    let step = if count > 1 {
        (right - left) / (count as f64 - 1.0)
    } else {
        0.0
    };
    let places: Vec<f64> = (0..count).map(|index| left + step * index as f64).collect();
    Across {
        ticks: thin(&places, &spec.categories),
        places: vec![places; spec.series.len()],
        numeric: false,
    }
}

/// Lines and scatter plots.
pub(super) fn points(spec: &ChartSpec, paint: &Paint) -> Result<Chart, ChartError> {
    let theme = paint.theme;
    let several = spec.series.len() > 1;
    let line = spec.kind == Kind::Line;
    let mut frame = Frame::new(spec, paint, several && !line)?;
    let (lo, hi, tick_values) = ticks(
        spec.y.scale,
        extent(spec),
        (spec.y.min, spec.y.max),
        false,
        5.0,
    );
    let tick_width = tick_values
        .iter()
        .map(|value| text_width(&show(*value), LABEL))
        .fold(0.0, f64::max);
    let end_text = |index: usize| {
        let series = &spec.series[index];
        let last = series
            .values
            .iter()
            .flatten()
            .last()
            .copied()
            .unwrap_or(0.0);
        let value = with_unit(last, &spec.y.unit);
        if several {
            format!("{} {value}", series.name)
        } else {
            value
        }
    };
    let end_width = if line {
        (0..spec.series.len())
            .map(|index| text_width(&end_text(index), BODY))
            .fold(0.0, f64::max)
            .min(spec.width * 0.3)
            + 12.0
    } else {
        8.0
    };
    let left = MARGIN + tick_width + 14.0;
    let right = spec.width - MARGIN - end_width;
    let x_title = axis_title(&spec.x);
    let base = frame.bottom - if x_title.is_empty() { 22.0 } else { 42.0 };
    let top = frame.top;
    let scale = Scale::new(spec.y.scale, lo, hi, base, top);
    for value in &tick_values {
        let y = scale.place(*value);
        frame
            .canvas
            .line((left - 6.0, y), (right, y), theme.hairline, 1.0);
        frame.label(left - 12.0, y + 4.0, "end", &show(*value));
    }
    let title = axis_title(&spec.y);
    if !title.is_empty() {
        frame.label(MARGIN, top - 12.0, "start", &title);
    }
    let across = across(spec, left, right);
    for (x, text) in &across.ticks {
        frame
            .canvas
            .line((*x, base), (*x, base + 5.0), theme.muted, 1.0);
        frame.label(*x, base + 18.0, "middle", text);
    }
    frame
        .canvas
        .line((left - 6.0, base), (right, base), theme.muted, 1.0);
    if !x_title.is_empty() {
        frame.label((left + right) / 2.0, frame.bottom - 2.0, "middle", &x_title);
    }
    let mut marks: Vec<Mark> = Vec::new();
    let mut missing = 0usize;
    let mut ends: Vec<(usize, f64, f64)> = Vec::new();
    for (index, series) in spec.series.iter().enumerate() {
        let color = color_of(spec, paint, index, "");
        let places = &across.places[index];
        let mut order: Vec<usize> = (0..series.values.len()).collect();
        if line {
            order.sort_by(|a, b| places[*a].total_cmp(&places[*b]));
        }
        // Runs of known values: a missing one breaks the line instead of being bridged.
        let mut runs: Vec<Vec<usize>> = vec![Vec::new()];
        for at in &order {
            if series.values[*at].is_some() {
                if let Some(run) = runs.last_mut() {
                    run.push(*at);
                }
            } else {
                missing += 1;
                runs.push(Vec::new());
            }
        }
        if line {
            for run in runs.iter().filter(|run| !run.is_empty()) {
                let edge = |values: &[Option<f64>], at: usize| {
                    values
                        .get(at)
                        .copied()
                        .flatten()
                        .map(|v| (places[at], scale.place(v)))
                };
                let highs: Vec<_> = run
                    .iter()
                    .filter_map(|at| edge(&series.high, *at))
                    .collect();
                let lows: Vec<_> = run
                    .iter()
                    .rev()
                    .filter_map(|at| edge(&series.low, *at))
                    .collect();
                if highs.len() > 1 && highs.len() == lows.len() {
                    let path = path_of(highs.iter().chain(&lows));
                    frame.canvas.raw(&format!(
                        r#"<path d="{path}Z" fill="{color}" fill-opacity="0.16"/>"#
                    ));
                }
                let known: Vec<_> = run
                    .iter()
                    .filter_map(|at| edge(&series.values, *at))
                    .collect();
                let path = path_of(known.iter());
                frame.canvas.raw(&format!(
                    r#"<path data-line="{index}" d="{path}" fill="none" stroke="{color}" stroke-width="2.25" stroke-linejoin="round" stroke-linecap="round"/>"#
                ));
            }
        }
        for at in order {
            let Some(value) = series.values[at] else {
                continue;
            };
            let (cx, cy) = (places[at], scale.place(value));
            let (low, high) = interval(series, at);
            if !line && let (Some(low), Some(high)) = (low, high) {
                frame
                    .canvas
                    .line((cx, scale.place(low)), (cx, scale.place(high)), color, 1.5);
            }
            let id = marks.len();
            let radius = if line { 3.25 } else { 4.5 };
            if !line || series.values.len() <= 40 {
                let shape = marker(index, cx, cy, radius, color, spec.kind);
                let see = if line { "" } else { r#" fill-opacity="0.82""# };
                frame
                    .canvas
                    .raw(&format!(r#"<g data-mark="{id}"{see}>{shape}</g>"#));
            }
            let x_value = series.x.get(at).copied();
            let label = match x_value {
                Some(x) => with_unit(x, &spec.x.unit),
                None => spec.categories[at].clone(),
            };
            marks.push(Mark {
                series: index,
                label,
                value,
                low,
                high,
                x_value,
                cx,
                cy,
                at: value,
            });
            if line {
                ends.retain(|(known, _, _)| *known != index);
                ends.push((index, cx, cy));
            }
        }
    }
    if line {
        end_labels(&mut frame, ends, (top, base), right, &end_text);
    }
    for reference in &spec.reference_lines {
        let y = scale.place(reference.value);
        dashed(&mut frame.canvas, (left - 6.0, y), (right, y), theme.ink);
        frame.value_text(left, y - 6.0, "start", theme.ink, &reference.label);
    }
    let mut warnings = Vec::new();
    if missing > 0 {
        warnings.push(format!("{missing} missing values are drawn as gaps"));
    }
    if spec.y.scale == ScaleKind::Linear && lo > 0.0 {
        warnings.push(format!("the value axis starts at {}, not zero", show(lo)));
    }
    if !across.numeric && line && spec.categories.len() > across.ticks.len() {
        warnings.push(format!(
            "{} of {} x labels fit",
            across.ticks.len(),
            spec.categories.len()
        ));
    }
    let error = readback::error(&marks, &scale, |mark| mark.cy, |mark| mark.at);
    Ok(frame.finish(marks, error, warnings))
}

fn path_of<'a>(places: impl Iterator<Item = &'a (f64, f64)>) -> String {
    let mut path = String::new();
    for (index, (x, y)) in places.enumerate() {
        let _ = write!(
            path,
            "{}{} {}",
            if index == 0 { "M" } else { "L" },
            num(*x),
            num(*y)
        );
    }
    path
}

/// Names at the ends of lines, pushed apart until none touch, with a leader where one moved.
fn end_labels(
    frame: &mut Frame<'_>,
    mut ends: Vec<(usize, f64, f64)>,
    (top, base): (f64, f64),
    right: f64,
    text: &dyn Fn(usize) -> String,
) {
    const GAP: f64 = 17.0;
    ends.sort_by(|a, b| a.2.total_cmp(&b.2));
    let mut places: Vec<f64> = ends.iter().map(|end| end.2).collect();
    for index in 1..places.len() {
        places[index] = places[index].max(places[index - 1] + GAP);
    }
    let over = places.last().map_or(0.0, |last| (last - base).max(0.0));
    if over > 0.0 {
        let mut limit = base;
        for place in places.iter_mut().rev() {
            *place = place.min(limit);
            limit = *place - GAP;
        }
    }
    if let Some(first) = places.first_mut() {
        *first = first.max(top);
    }
    for ((series, x, y), place) in ends.into_iter().zip(places) {
        let color = color_of(frame.spec, frame.paint, series, "").to_string();
        if (place - y).abs() > 6.0 || x + 1.0 < right {
            frame
                .canvas
                .line((x + 5.0, y), (right + 7.0, place), &color, 0.75);
        }
        let style = TextStyle {
            size: BODY,
            fill: if color == frame.paint.theme.quiet {
                frame.paint.theme.muted
            } else {
                &color
            },
            weight: 600,
            anchor: "start",
        };
        frame
            .canvas
            .text(right + 10.0, place + 4.5, style, &text(series));
    }
}

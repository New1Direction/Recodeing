//! Lines and scatter plots.

use super::fit::Line;
use super::frame::{
    BODY, Frame, LABEL, MARGIN, TITLE_GAP, against, axis_title, color_of, dashed, extent, interval,
    marker, thin,
};
use super::scale::{Scale, date_days, date_label, decimals, show, show_to, ticks, with_unit};
use super::{Chart, ChartError, ChartSpec, Kind, Mark, Paint, ScaleKind, readback};
use crate::svg::{TextStyle, num, text_width};
use std::fmt::Write as _;

/// Where each category or x value sits, and the labels along the axis.
struct Across {
    places: Vec<Vec<f64>>,
    ticks: Vec<(f64, String)>,
    /// The year under the first date of each year.
    years: Vec<(f64, String)>,
    /// The scale of a numeric x axis.
    numeric: Option<Scale>,
}

/// Places along an axis and what is written there.
type Ticks = Vec<(f64, String)>;

/// `Mar` instead of `2024-03`, with the year once below.
fn date_ticks(places: &[f64], names: &[String]) -> (Ticks, Ticks) {
    let labels: Vec<_> = names.iter().filter_map(|name| date_label(name)).collect();
    if labels.len() != names.len() {
        return (thin(places, names), Vec::new());
    }
    let short: Vec<String> = labels.iter().map(|label| label.0.clone()).collect();
    let ticks = thin(places, &short);
    let mut years: Vec<(f64, String)> = Vec::new();
    for (x, _) in &ticks {
        let year = places
            .iter()
            .position(|place| place == x)
            .map_or("", |at| labels[at].1.as_str());
        if !year.is_empty() && years.last().is_none_or(|(_, last)| last != year) {
            years.push((*x, year.to_string()));
        }
    }
    (ticks, years)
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
        let (ticks, years) = date_ticks(&places, &spec.categories);
        return Across {
            ticks,
            years,
            places: vec![places; spec.series.len()],
            numeric: None,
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
        // A line stops at its last point, and few measured places are better marks than round
        // numbers between them.
        let mut measured: Vec<f64> = all().collect();
        measured.sort_by(f64::total_cmp);
        measured.dedup();
        let line = spec.kind == Kind::Line;
        let fixed = if line {
            (
                spec.x.min.or(Some(ends.0)),
                spec.x.max.or(Some(ends.1)).filter(|_| ends.1 > ends.0),
            )
        } else {
            (spec.x.min, spec.x.max)
        };
        let (lo, hi, mut values) = ticks(spec.x.scale, ends, fixed, false, 7.0);
        if line && measured.len() <= 12 {
            values = measured;
        }
        // Room for a point that lies on an end of the axis.
        let room = if line { 6.0 } else { 12.0 };
        let scale = Scale::new(spec.x.scale, lo, hi, left + room, right - room);
        return Across {
            places: spec
                .series
                .iter()
                .map(|series| series.x.iter().map(|x| scale.place(*x)).collect())
                .collect(),
            ticks: thin(
                &values.iter().map(|v| scale.place(*v)).collect::<Vec<_>>(),
                &values.iter().map(|v| show(*v)).collect::<Vec<_>>(),
            ),
            years: Vec::new(),
            numeric: Some(scale),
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
        years: Vec::new(),
        places: vec![places; spec.series.len()],
        numeric: None,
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
    // With few points a reader wants the numbers, not a guess from the grid.
    let known = spec.series[0].values.iter().flatten().count();
    let room = (spec.width - 2.0 * MARGIN) / spec.categories.len().max(1) as f64;
    let numbers = line && !several && known <= 16 && room >= 44.0 && spec.series[0].low.is_empty();
    let end_width = if numbers {
        text_width(&show(hi), LABEL) / 2.0 + 4.0
    } else if line {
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
    let dated = !spec.categories.is_empty()
        && spec
            .categories
            .iter()
            .all(|name| date_label(name).is_some_and(|(_, year)| !year.is_empty()));
    let base = frame.bottom
        - if x_title.is_empty() { 22.0 } else { 44.0 }
        - if dated { 16.0 } else { 0.0 };
    let top = frame.top;
    let inset = if line { 0.0 } else { 10.0 };
    let scale = Scale::new(spec.y.scale, lo, hi, base - inset, top + inset / 2.0);
    for value in &tick_values {
        let y = scale.place(*value);
        frame
            .canvas
            .line((left - 6.0, y), (right, y), theme.hairline, 1.0);
        frame.label(left - 12.0, y + 4.0, "end", &show(*value));
    }
    let title = axis_title(&spec.y);
    if !title.is_empty() {
        frame.label(MARGIN, top - TITLE_GAP, "start", &title);
    }
    let across = across(spec, left, right);
    for (x, text) in &across.ticks {
        frame
            .canvas
            .line((*x, base), (*x, base + 5.0), theme.muted, 1.0);
        frame.label(*x, base + 19.0, "middle", text);
        if across.numeric.is_some() && !line {
            frame
                .canvas
                .line((*x, top), (*x, base), theme.hairline, 1.0);
        }
    }
    for (x, year) in &across.years {
        frame.label(*x, base + 35.0, "middle", year);
    }
    if line && across.numeric.is_none() {
        unknown(&mut frame, spec, &across.places[0], &scale);
    }
    frame
        .canvas
        .line((left - 6.0, base), (right, base), theme.muted, 1.0);
    if !x_title.is_empty() {
        frame.label((left + right) / 2.0, frame.bottom - 2.0, "middle", &x_title);
    }
    let mut fits = Vec::new();
    if let (Some(kind), Some(over)) = (spec.fit, &across.numeric) {
        for (index, series) in spec.series.iter().enumerate() {
            let fit = Line::through(series, kind)?;
            if several {
                let color = color_of(spec, paint, index, "");
                fit.draw(&mut frame, series, (over, &scale), color);
            }
            fits.push(fit);
        }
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
                let see = if line {
                    String::new()
                } else {
                    // A rim of the ground colour keeps points that overlap apart.
                    format!(
                        r#" fill-opacity="0.85" stroke="{}" stroke-width="1""#,
                        theme.ground
                    )
                };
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
    // One line through one cloud: over the points and in a colour of its own, or they hide it.
    if let ([fit], false, Some(over)) = (fits.as_slice(), several, &across.numeric) {
        fit.draw(&mut frame, &spec.series[0], (over, &scale), against(paint));
    }
    for (index, fit) in fits.iter().enumerate() {
        let name = if several {
            spec.series[index].name.as_str()
        } else {
            ""
        };
        let color = if several {
            color_of(spec, paint, index, "")
        } else {
            against(paint)
        };
        fit.label(
            &mut frame,
            &marks,
            (left, right, top, base),
            (index, name, color),
        );
    }
    if numbers {
        values_beside(&mut frame, &marks, left - 4.0);
    } else if line {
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
    if across.numeric.is_none() && line && spec.categories.len() > across.ticks.len() {
        warnings.push(format!(
            "{} of {} x labels fit",
            across.ticks.len(),
            spec.categories.len()
        ));
    }
    let error = readback::error(&marks, &scale, |mark| mark.cy, |mark| mark.at);
    let mut chart = frame.finish(marks, error, warnings);
    for (series, fit) in spec.series.iter().zip(&fits) {
        let (equation, basis) = fit.words();
        let _ = write!(
            chart.description,
            " Fit{}{}: {equation} ({basis}).",
            if series.name.is_empty() { "" } else { " " },
            series.name
        );
    }
    Ok(chart)
}

/// Says "no data" where no series has a value, so a gap is not taken for a drawing fault.
fn unknown(frame: &mut Frame<'_>, spec: &ChartSpec, places: &[f64], scale: &Scale) {
    let mut order: Vec<usize> = (0..places.len()).collect();
    order.sort_by(|a, b| places[*a].total_cmp(&places[*b]));
    let known: Vec<(f64, f64)> = order
        .into_iter()
        .filter_map(|at| {
            let values: Vec<f64> = spec
                .series
                .iter()
                .filter_map(|series| series.values.get(at).copied().flatten())
                .collect();
            let mean = values.iter().sum::<f64>() / values.len() as f64;
            (!values.is_empty()).then_some((places[at], mean))
        })
        .collect();
    let gap = places.iter().any(|place| {
        !known.iter().any(|(x, _)| x == place)
            && known.first().is_some_and(|(x, _)| x < place)
            && known.last().is_some_and(|(x, _)| x > place)
    });
    if !gap {
        return;
    }
    for pair in known.windows(2) {
        let ((from, before), (to, after)) = (pair[0], pair[1]);
        let holds = places.iter().any(|place| *place > from && *place < to);
        if holds && to - from >= text_width("No data", LABEL) + 24.0 {
            let y = (scale.place(before) + scale.place(after)) / 2.0;
            frame.label((from + to) / 2.0, y + 4.0, "middle", "No data");
        }
    }
}

/// The value at each point of a single line, on the side the line leaves free and never over the
/// numbers of the axis, which end at `from`.
fn values_beside(frame: &mut Frame<'_>, marks: &[Mark], from: f64) {
    let ink = frame.paint.theme.ink;
    let places = decimals(marks.iter().map(|mark| &mark.value));
    for (at, mark) in marks.iter().enumerate() {
        let slope = |other: Option<&Mark>| {
            other.map(|other| (other.cy - mark.cy) / (other.cx - mark.cx).max(1.0))
        };
        let before = at.checked_sub(1).and_then(|at| marks.get(at));
        let rise = before.map(|other| (mark.cy - other.cy) / (mark.cx - other.cx).max(1.0));
        let next = slope(marks.get(at + 1));
        // On a slope the label stands to the side the line falls away from.
        let lean = match (rise, next) {
            (Some(a), Some(b)) => (a + b) / 2.0,
            (Some(only), None) | (None, Some(only)) => only,
            (None, None) => 0.0,
        };
        let valley = matches!((rise, next), (Some(a), Some(b)) if a > 0.0 && b < 0.0);
        let (x, y) = if valley {
            (mark.cx, mark.cy + 21.0)
        } else {
            (mark.cx + (lean * 18.0).clamp(-16.0, 16.0), mark.cy - 10.0)
        };
        let text = show_to(mark.value, places);
        let x = x.max(from + text_width(&text, LABEL) / 2.0);
        frame.over(x, y, "middle", ink, &text);
    }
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

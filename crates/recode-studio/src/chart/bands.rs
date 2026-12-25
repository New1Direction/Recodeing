//! Bars, stacked bars, dots and histograms.

use super::frame::{
    Frame, LABEL, MARGIN, TITLE_GAP, against, axis_title, both_ways, color_of, dashed, extent,
    interval, marker,
};
use super::scale::{Scale, beside_unit, decimals, show, show_to, ticks, with_unit};
use super::{Chart, ChartError, ChartSpec, Column, Kind, Mark, Paint, ScaleKind, readback};
use crate::svg::{TextStyle, num, text_width, wrap};

/// Bars, stacked bars, dots and histograms: one band per category.
pub(super) fn bands(spec: &ChartSpec, paint: &Paint) -> Result<Chart, ChartError> {
    let count = spec.categories.len();
    let several = spec.series.len() > 1;
    let mut frame = Frame::new(spec, paint, several)?;
    let widest = spec
        .categories
        .iter()
        .map(|name| text_width(name, LABEL))
        .fold(0.0, f64::max);
    let flat = spec.horizontal.unwrap_or_else(|| {
        let band = (spec.width - 110.0) / count as f64;
        spec.kind == Kind::Dot || widest > band * 1.9 || count > 14 || !spec.columns.is_empty()
    });
    let signed = both_ways(spec);
    // A gain says so: its colour is not the only sign.
    let written = |value: f64, places: usize| {
        let text = beside_unit(show_to(value, places), &spec.y.unit);
        match text.strip_prefix('-') {
            _ if !signed => text,
            Some(rest) => format!("−{rest}"),
            None if value > 0.0 => format!("+{text}"),
            None => text,
        }
    };
    let from_zero = spec.kind != Kind::Dot;
    let (lo, hi, tick_values) = ticks(
        spec.y.scale,
        extent(spec),
        (spec.y.min, spec.y.max),
        from_zero,
        5.0,
    );
    let title = axis_title(&spec.y);
    let tick_width = tick_values
        .iter()
        .map(|value| text_width(&show(*value), LABEL))
        .fold(0.0, f64::max);
    let last_label = text_width(&with_unit(hi, &spec.y.unit), LABEL);
    let column_widths: Vec<f64> = spec.columns.iter().map(column_width).collect();
    // Where the names end. A label left of a bar that reaches the end of the axis needs room too.
    let names = MARGIN + widest.min(spec.width * 0.34) + 12.0;
    let (left, right) = if flat {
        let before = if signed {
            text_width(&with_unit(lo, &spec.y.unit), LABEL) + 18.0
        } else {
            0.0
        };
        (
            names + before,
            spec.width - MARGIN - last_label - column_widths.iter().sum::<f64>(),
        )
    } else {
        (MARGIN + tick_width + 10.0, spec.width - MARGIN)
    };
    if right - left < 120.0 {
        return Err(ChartError::Spec(
            "names and `columns` leave no room for the bars; shorten them or raise `width`".into(),
        ));
    }
    let x_title = axis_title(&spec.x);
    let below = if flat {
        22.0
    } else {
        18.0 + 15.0 * f64::from(u8::from(widest > (right - left) / count as f64))
            + if x_title.is_empty() { 0.0 } else { 20.0 }
    };
    let (top, base) = (frame.top, frame.bottom - below);
    let scale = if flat {
        Scale::new(spec.y.scale, lo, hi, left, right)
    } else {
        Scale::new(spec.y.scale, lo, hi, base, top)
    };
    let theme = paint.theme;
    for value in &tick_values {
        let at = scale.place(*value);
        let text = if signed {
            show(*value).replace('-', "−")
        } else {
            show(*value)
        };
        if flat {
            frame
                .canvas
                .line((at, top), (at, base), theme.hairline, 1.0);
            frame.label(at, base + 16.0, "middle", &text);
        } else {
            frame
                .canvas
                .line((left, at), (right, at), theme.hairline, 1.0);
            frame.label(left - 8.0, at + 4.0, "end", &text);
        }
    }
    if !title.is_empty() {
        frame.label(
            if flat { left } else { MARGIN },
            top - TITLE_GAP,
            "start",
            &title,
        );
    }
    let mut edge = spec.width - MARGIN;
    for (column, wide) in spec.columns.iter().zip(&column_widths).rev() {
        frame.value_text(edge, top - TITLE_GAP, "end", theme.muted, &column.name);
        edge -= wide;
    }
    let along = if flat { base - top } else { right - left };
    let band = along / count as f64;
    let start = if flat { top } else { left };
    let stacked = spec.kind == Kind::StackedBar;
    let slots = if stacked { 1 } else { spec.series.len() };
    let fill_share = if spec.kind == Kind::Histogram {
        0.96
    } else {
        0.72
    };
    let slot = (band * fill_share / slots as f64).min(64.0);
    let group = slot * slots as f64;
    let every = if flat {
        1
    } else {
        // Thin the labels rather than let them touch.
        (1..=count)
            .find(|step| {
                let room = band * *step as f64 - 6.0;
                spec.categories.iter().step_by(*step).all(|name| {
                    wrap(name, LABEL, room)
                        .iter()
                        .all(|l| text_width(l, LABEL) <= room)
                        && wrap(name, LABEL, room).len() <= 2
                })
            })
            .unwrap_or(count)
    };
    let mut warnings = Vec::new();
    if every > 1 {
        warnings.push(format!("only every {every}th category label fits"));
    }
    let drawn = spec
        .series
        .iter()
        .flat_map(|series| series.values.iter().flatten())
        .count();
    let places = decimals(
        spec.series
            .iter()
            .flat_map(|one| one.values.iter().flatten()),
    );
    let mut marks = Vec::new();
    let mut missing = 0usize;
    for (at, name) in spec.categories.iter().enumerate() {
        let middle = start + band * (at as f64 + 0.5);
        if at % every == 0 {
            if flat {
                let lines = wrap(name, LABEL, names - MARGIN - 10.0);
                let first = middle + 4.0 - (lines.len() as f64 - 1.0) * 7.0;
                for (row, line) in lines.iter().enumerate() {
                    frame.canvas.text(
                        names - 10.0,
                        first + row as f64 * 14.0,
                        TextStyle {
                            size: LABEL,
                            fill: theme.ink,
                            weight: 400,
                            anchor: "end",
                        },
                        line,
                    );
                }
            } else {
                for (row, line) in wrap(name, LABEL, band * every as f64 - 6.0)
                    .iter()
                    .enumerate()
                {
                    frame.label(middle, base + 17.0 + row as f64 * 14.0, "middle", line);
                }
            }
        }
        let mut edge = spec.width - MARGIN;
        for (column, wide) in spec.columns.iter().zip(&column_widths).rev() {
            frame.canvas.text(
                edge,
                middle + 4.0,
                TextStyle {
                    size: LABEL,
                    fill: theme.ink,
                    weight: 400,
                    anchor: "end",
                },
                &column.values[at],
            );
            edge -= wide;
        }
        let mut total = 0.0;
        for (index, series) in spec.series.iter().enumerate() {
            let Some(value) = series.values[at] else {
                missing += 1;
                if !stacked {
                    let place = middle - group / 2.0 + slot * (index as f64 + 0.5);
                    let origin = scale.place(if from_zero { 0.0 } else { lo });
                    if flat {
                        frame.label(origin + 4.0, place + 4.0, "start", "no data");
                    } else if slot >= 44.0 {
                        frame.label(place, origin - 6.0, "middle", "no data");
                    }
                }
                continue;
            };
            let color = if signed && value < 0.0 && spec.highlight.is_empty() {
                against(paint)
            } else {
                color_of(spec, paint, index, name)
            };
            let centre = if stacked {
                middle
            } else {
                middle - group / 2.0 + slot * (index as f64 + 0.5)
            };
            let from = if stacked { total } else { 0.0 };
            let to = from + value;
            total = to;
            let end = scale.place(to);
            let (low, high) = interval(series, at);
            let thick = (slot - if slots > 1 { 2.0 } else { 0.0 }).max(1.0);
            let (cx, cy) = if flat { (end, centre) } else { (centre, end) };
            let id = marks.len();
            if spec.kind == Kind::Dot {
                if let (Some(low), Some(high)) = (low, high) {
                    let (a, b) = (scale.place(low), scale.place(high));
                    let (p, q) = if flat {
                        ((a, cy), (b, cy))
                    } else {
                        ((cx, a), (cx, b))
                    };
                    frame.canvas.line(p, q, color, 2.0);
                }
                let shape = marker(index, cx, cy, 5.0, color, spec.kind);
                frame
                    .canvas
                    .raw(&format!(r#"<g data-mark="{id}">{shape}</g>"#));
            } else {
                let origin = scale.place(from);
                let gap = if stacked && value > 0.0 { 1.0 } else { 0.0 };
                let length = ((end - origin).abs() - gap).max(0.0);
                let (x, y, w, h) = if flat {
                    (origin.min(end), centre - thick / 2.0, length, thick)
                } else {
                    (centre - thick / 2.0, origin.min(end) + gap, thick, length)
                };
                frame.canvas.raw(&format!(
                    r#"<rect data-mark="{id}" x="{}" y="{}" width="{}" height="{}" fill="{color}"/>"#,
                    num(x), num(y), num(w), num(h)
                ));
                if let (Some(low), Some(high)) = (low, high) {
                    whisker(
                        &mut frame,
                        flat,
                        centre,
                        (scale.place(low), scale.place(high)),
                    );
                }
            }
            // The number itself, where it fits without touching its neighbour.
            let text = written(value, places);
            let wide = text_width(&text, LABEL);
            let past = high.map_or(end, |high| scale.place(high));
            if stacked {
                let room = (end - scale.place(from)).abs();
                let fits = if flat {
                    wide + 8.0 <= room && thick >= 14.0
                } else {
                    room >= 16.0 && wide <= thick
                };
                if fits && drawn <= 40 {
                    let mid = (end + scale.place(from)) / 2.0;
                    let (x, y) = if flat {
                        (mid, centre + 4.0)
                    } else {
                        (centre, mid + 4.0)
                    };
                    frame.value_text(x, y, "middle", theme.ground, &text);
                }
            } else if drawn <= 40 {
                if flat && slot >= 13.0 {
                    let forward = value >= 0.0 || spec.kind == Kind::Dot;
                    let x = if forward { past + 8.0 } else { end - 8.0 };
                    frame.value_text(
                        x,
                        centre + 4.0,
                        if forward { "start" } else { "end" },
                        theme.ink,
                        &text,
                    );
                } else if !flat && wide <= slot + 4.0 {
                    let y = if value >= 0.0 { past - 6.0 } else { end + 14.0 };
                    frame.value_text(centre, y, "middle", theme.ink, &text);
                }
            }
            marks.push(Mark {
                series: index,
                label: name.clone(),
                value,
                low,
                high,
                x_value: None,
                cx,
                cy,
                at: to,
            });
        }
        if stacked && spec.series.len() > 1 && drawn <= 60 {
            let text = beside_unit(show_to(total, places), &spec.y.unit);
            let end = scale.place(total);
            if flat {
                frame.value_text(end + 8.0, middle + 4.0, "start", theme.ink, &text);
            } else if text_width(&text, LABEL) <= band {
                frame.value_text(middle, end - 6.0, "middle", theme.ink, &text);
            }
        }
    }
    let zero = scale.place(lo.max(0.0).min(hi));
    if from_zero {
        let (a, b) = if flat {
            ((zero, top), (zero, base))
        } else {
            ((left, zero), (right, zero))
        };
        frame.canvas.line(a, b, theme.muted, 1.0);
    }
    for reference in &spec.reference_lines {
        let at = scale.place(reference.value);
        let (a, b) = if flat {
            ((at, top), (at, base))
        } else {
            ((left, at), (right, at))
        };
        dashed(&mut frame.canvas, a, b, theme.ink);
        if flat {
            frame.value_text(at, top - 5.0, "middle", theme.ink, &reference.label);
        } else {
            frame.value_text(right, at - 6.0, "end", theme.ink, &reference.label);
        }
    }
    if !flat && !x_title.is_empty() {
        frame.label((left + right) / 2.0, frame.bottom - 2.0, "middle", &x_title);
    }
    if missing > 0 {
        warnings.push(format!(
            "{missing} missing values are left out, not drawn as zero"
        ));
    }
    if !from_zero && spec.y.scale == ScaleKind::Linear && lo > 0.0 {
        warnings.push(format!("the value axis starts at {}, not zero", show(lo)));
    }
    let error = if flat {
        readback::error(&marks, &scale, |mark| mark.cx, |mark| mark.at)
    } else {
        readback::error(&marks, &scale, |mark| mark.cy, |mark| mark.at)
    };
    Ok(frame.finish(marks, error, warnings))
}

/// How much room a column takes, the space before it included.
fn column_width(column: &Column) -> f64 {
    let entries = column.values.iter().map(|text| text_width(text, LABEL));
    entries.fold(text_width(&column.name, LABEL) * 1.09, f64::max) + 24.0
}

fn whisker(frame: &mut Frame<'_>, flat: bool, centre: f64, (a, b): (f64, f64)) {
    let ink = frame.paint.theme.ink;
    let mut line = |p: (f64, f64), q: (f64, f64)| {
        let turn = |(x, y): (f64, f64)| if flat { (y, x) } else { (x, y) };
        frame.canvas.line(turn(p), turn(q), ink, 1.25);
    };
    line((centre, a), (centre, b));
    for end in [a, b] {
        line((centre - 4.0, end), (centre + 4.0, end));
    }
}

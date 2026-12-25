//! Heatmaps.

use super::frame::{Frame, LABEL, MARGIN, TITLE_GAP, axis_title, extent, thin_evenly};
use super::scale::{Scale, show, ticks};
use super::{Chart, ChartError, ChartSpec, Mark, Paint};
use crate::svg::{num, text_width};

/// Between groups of rows or columns.
const SPLIT: f64 = 10.0;

/// Where each row or column starts, given that some start a group.
fn starts(names: &[&str], splits: &[String], from: f64, size: f64) -> Vec<f64> {
    let mut at = from;
    names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            if index > 0 && splits.iter().any(|split| split == name) {
                at += SPLIT;
            }
            at += size;
            at - size
        })
        .collect()
}

/// A grid of cells, one hue from light to dark. Few cells print their values; a wall of numbers
/// would hide the pattern the colours show.
pub(super) fn heatmap(spec: &ChartSpec, paint: &Paint) -> Result<Chart, ChartError> {
    use crate::color::{Rgba, contrast};
    let theme = paint.theme;
    let mut frame = Frame::new(spec, paint, false)?;
    let widest = spec
        .series
        .iter()
        .map(|series| text_width(&series.name, LABEL))
        .fold(0.0, f64::max);
    let left = MARGIN + widest.min(spec.width * 0.3) + 12.0;
    let right = spec.width - MARGIN;
    let (top, base) = (frame.top, frame.bottom - 48.0);
    let ends = extent(spec);
    let from_zero = ends.0 >= 0.0 && ends.0 < ends.1 * 0.3;
    // The darkest colour is the highest value, not the round number above it.
    let top_value = spec.y.max.unwrap_or(ends.1);
    let fixed = (spec.y.min, Some(top_value).filter(|top| *top > ends.0));
    let (lo, hi, mut key) = ticks(spec.y.scale, ends, fixed, from_zero, 3.0);
    let scale = Scale::new(spec.y.scale, lo, hi, 0.0, 1.0);
    let ground = Rgba::parse(theme.ground).unwrap_or(Rgba::solid(255, 255, 255));
    let hue = Rgba::parse(&paint.series[0]).unwrap_or(Rgba::solid(31, 95, 191));
    // From near the ground through the hue to near the ink, so the top stands out as much as
    // the bottom fades.
    let far = Rgba::parse(theme.ink).unwrap_or(hue);
    let shade = |share: f64| {
        let share = share.clamp(0.0, 1.0);
        if share <= 0.65 {
            Rgba {
                a: 0.07 + 0.93 * share / 0.65,
                ..hue
            }
            .over(ground)
        } else {
            Rgba {
                a: 0.55 * (share - 0.65) / 0.35,
                ..far
            }
            .over(hue)
        }
    };
    let ink_on = |cell: Rgba| {
        let (ink, paper) = (Rgba::parse(theme.ink).unwrap_or(hue), ground);
        if contrast(ink, cell) >= contrast(paper, cell) {
            theme.ink
        } else {
            theme.ground
        }
    };
    let columns: Vec<&str> = spec.categories.iter().map(String::as_str).collect();
    let rows: Vec<&str> = spec.series.iter().map(|one| one.name.as_str()).collect();
    let splits = |names: &[&str]| {
        let after_first = names.iter().skip(1);
        SPLIT
            * after_first
                .filter(|name| spec.split_before.iter().any(|split| split == **name))
                .count() as f64
    };
    let (wide, tall) = (
        (right - left - splits(&columns)) / columns.len() as f64,
        (base - top - splits(&rows)) / rows.len() as f64,
    );
    if wide < 6.0 || tall < 12.0 {
        return Err(ChartError::Spec(
            "the cells would be too small to read; raise `width` or `height`".into(),
        ));
    }
    let title = axis_title(&spec.y);
    let x_title = axis_title(&spec.x);
    if !x_title.is_empty() {
        frame.label(left, top - TITLE_GAP - 8.0, "start", &x_title);
    }
    let lefts = starts(&columns, &spec.split_before, left, wide);
    let tops = starts(&rows, &spec.split_before, top, tall);
    let places: Vec<f64> = lefts.iter().map(|x| x + wide / 2.0).collect();
    let printed = wide >= 40.0 && tall >= 20.0 && rows.len() * columns.len() <= 100;
    for (x, text) in thin_evenly(&places, &spec.categories) {
        frame.label(x, top - 8.0, "middle", &text);
    }
    let mut marks = Vec::new();
    let mut missing = 0usize;
    for (row, series) in spec.series.iter().enumerate() {
        let y = tops[row];
        frame.label(left - 10.0, y + tall / 2.0 + 4.0, "end", &series.name);
        for (at, value) in series.values.iter().enumerate() {
            let x = lefts[at];
            let (w, h) = (num(wide - 1.5), num(tall - 1.5));
            let Some(value) = value else {
                missing += 1;
                frame.canvas.raw(&format!(
                    r#"<rect x="{}" y="{}" width="{w}" height="{h}" fill="none" stroke="{}" stroke-dasharray="3 3"/>"#,
                    num(x), num(y), theme.hairline
                ));
                continue;
            };
            let share = scale.place(*value);
            let cell = shade(share);
            let id = marks.len();
            frame.canvas.raw(&format!(
                r#"<rect data-mark="{id}" x="{}" y="{}" width="{w}" height="{h}" fill="{}"/>"#,
                num(x),
                num(y),
                cell.hex()
            ));
            let text = show(*value);
            if printed && text_width(&text, LABEL) + 6.0 <= wide {
                frame.value_text(
                    x + wide / 2.0,
                    y + tall / 2.0 + 4.0,
                    "middle",
                    ink_on(cell),
                    &text,
                );
            }
            marks.push(Mark {
                series: row,
                label: spec.categories[at].clone(),
                value: *value,
                low: None,
                high: None,
                x_value: None,
                cx: x + wide / 2.0,
                cy: y + tall / 2.0,
                at: *value,
            });
        }
    }
    // The key: what is measured, the colours, and values along them.
    let key_y = base + 14.0;
    let mut key_x = left;
    if !title.is_empty() {
        frame.label(left, key_y + 11.0, "start", &title);
        key_x += text_width(&title, LABEL) + 16.0;
    }
    let long = 240.0f64.min(right - key_x - 20.0).max(80.0);
    for step in 0..48u32 {
        let cell = shade((f64::from(step) + 0.5) / 48.0);
        frame.canvas.raw(&format!(
            r#"<rect x="{}" y="{}" width="{}" height="13" fill="{}"/>"#,
            num(key_x + f64::from(step) * long / 48.0),
            num(key_y),
            num(long / 48.0 + 0.5),
            cell.hex()
        ));
    }
    // Round numbers only, unless they leave the dark end unnamed.
    key.retain(|value| scale.place(*value) <= 1.0);
    if key.last().is_none_or(|last| scale.place(*last) < 0.8) {
        key.push(hi);
    }
    for value in key {
        frame.label(
            key_x + scale.place(value) * long,
            key_y + 30.0,
            "middle",
            &show(value),
        );
    }
    let warnings = if missing > 0 {
        vec![format!(
            "{missing} missing cells are outlined, not coloured"
        )]
    } else {
        Vec::new()
    };
    // Colour carries the value here, so there is no position to read back.
    Ok(frame.finish(marks, 0.0, warnings))
}

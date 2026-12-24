//! Heatmaps.

use super::frame::{Frame, LABEL, MARGIN, axis_title, extent, thin};
use super::scale::{Scale, show, with_unit};
use super::{Chart, ChartError, ChartSpec, Mark, Paint};
use crate::svg::{num, text_width};

/// A grid of cells. One hue, light to dark, with the value printed where it fits.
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
    let (top, base) = (frame.top, frame.bottom - 44.0);
    let (lo, hi) = (
        spec.y.min.unwrap_or(extent(spec).0),
        spec.y.max.unwrap_or(extent(spec).1),
    );
    let scale = Scale::new(
        spec.y.scale,
        lo,
        if hi > lo { hi } else { lo + 1.0 },
        0.0,
        1.0,
    );
    let ground = Rgba::parse(theme.ground).unwrap_or(Rgba::solid(255, 255, 255));
    let hue = Rgba::parse(&paint.series[0]).unwrap_or(Rgba::solid(31, 95, 191));
    let shade = |share: f64| {
        Rgba {
            a: 0.08 + 0.92 * share.clamp(0.0, 1.0),
            ..hue
        }
        .over(ground)
    };
    let ink_on = |cell: Rgba| {
        let (ink, paper) = (Rgba::parse(theme.ink).unwrap_or(hue), ground);
        if contrast(ink, cell) >= contrast(paper, cell) {
            theme.ink
        } else {
            theme.ground
        }
    };
    let columns = spec.categories.len() as f64;
    let (wide, tall) = (
        (right - left) / columns,
        (base - top) / spec.series.len() as f64,
    );
    if wide < 6.0 || tall < 12.0 {
        return Err(ChartError::Spec(
            "the cells would be too small to read; raise `width` or `height`".into(),
        ));
    }
    let title = axis_title(&spec.y);
    let places: Vec<f64> = (0..spec.categories.len())
        .map(|at| left + wide * (at as f64 + 0.5))
        .collect();
    for (x, text) in thin(&places, &spec.categories) {
        frame.label(x, top - 8.0, "middle", &text);
    }
    let mut marks = Vec::new();
    let mut missing = 0usize;
    for (row, series) in spec.series.iter().enumerate() {
        let y = top + tall * row as f64;
        frame.label(left - 10.0, y + tall / 2.0 + 4.0, "end", &series.name);
        for (at, value) in series.values.iter().enumerate() {
            let x = left + wide * at as f64;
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
            if text_width(&text, LABEL) + 6.0 <= wide && tall >= 18.0 {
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
    // The key, with the ends written out.
    let key_y = base + 16.0;
    for step in 0..24u32 {
        let cell = shade(f64::from(step) / 23.0);
        frame.canvas.raw(&format!(
            r#"<rect x="{}" y="{}" width="8.5" height="10" fill="{}"/>"#,
            num(left + f64::from(step) * 8.0),
            num(key_y),
            cell.hex()
        ));
    }
    frame.label(left, key_y + 25.0, "start", &with_unit(lo, &spec.y.unit));
    frame.label(
        left + 192.0,
        key_y + 25.0,
        "end",
        &with_unit(hi, &spec.y.unit),
    );
    if !title.is_empty() {
        frame.label(left + 204.0, key_y + 9.0, "start", &title);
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

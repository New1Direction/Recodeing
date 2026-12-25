//! What every chart kind shares: title, legend, notes, colours, markers and labels.

use super::scale::with_unit;
use super::{Chart, ChartError, ChartSpec, Kind, Mark, Paint};
use crate::svg::{Canvas, TextStyle, escape, num, text_width, wrap};
use std::fmt::Write as _;

pub(super) const MARGIN: f64 = 24.0;
pub(super) const LABEL: f64 = 13.0;
pub(super) const BODY: f64 = 14.0;
/// How far above the plot the name of the value axis stands: clear of the top tick label.
pub(super) const TITLE_GAP: f64 = 18.0;

pub(super) struct Frame<'a> {
    pub(super) canvas: Canvas,
    pub(super) paint: &'a Paint,
    pub(super) spec: &'a ChartSpec,
    pub(super) top: f64,
    pub(super) bottom: f64,
}

impl<'a> Frame<'a> {
    /// Title, subtitle, legend and footer; what is left between `top` and `bottom` is the plot.
    pub(super) fn new(
        spec: &'a ChartSpec,
        paint: &'a Paint,
        legend: bool,
    ) -> Result<Self, ChartError> {
        let mut canvas = Canvas::default();
        let theme = paint.theme;
        let inner = spec.width - 2.0 * MARGIN;
        let style = |size, fill, weight| TextStyle {
            size,
            fill,
            weight,
            anchor: "start",
        };
        let mut y = MARGIN + 4.0;
        // Bold type runs wider than the estimate, which is for text of normal weight.
        for line in wrap(&spec.title, 22.0, inner / 1.09) {
            y += 18.0;
            canvas.text(MARGIN, y, style(22.0, theme.ink, 650), &line);
            y += 10.0;
        }
        for line in wrap(&spec.subtitle, 15.0, inner) {
            y += 12.0;
            canvas.text(MARGIN, y, style(15.0, theme.muted, 400), &line);
            y += 7.0;
        }
        if legend {
            y += 10.0;
            let mut x = MARGIN;
            for (index, series) in spec.series.iter().enumerate() {
                let width = 18.0 + text_width(&series.name, BODY) + 20.0;
                if x + width > spec.width - MARGIN && x > MARGIN {
                    x = MARGIN;
                    y += 20.0;
                }
                let color = color_of(spec, paint, index, "");
                canvas.raw(&marker(index, x + 6.0, y + 6.0, 5.0, color, spec.kind));
                canvas.text(
                    x + 18.0,
                    y + 10.5,
                    style(BODY, theme.ink, 400),
                    &series.name,
                );
                x += width;
            }
            y += 14.0;
        }
        let mut footer = Vec::new();
        footer.extend(wrap(&spec.note, LABEL, inner));
        if !spec.source.trim().is_empty() {
            footer.extend(wrap(&format!("Source: {}", spec.source), LABEL, inner));
        }
        let mut line_y = spec.height - MARGIN + 6.0 - (footer.len() as f64 - 1.0) * 18.0;
        let bottom = if footer.is_empty() {
            spec.height - MARGIN
        } else {
            line_y - 18.0
        };
        for line in &footer {
            canvas.text(MARGIN, line_y, style(LABEL, theme.muted, 400), line);
            line_y += 18.0;
        }
        let top = y + 38.0;
        if bottom - top < 120.0 {
            return Err(ChartError::Spec(format!(
                "the title, legend and notes leave {} px for the plot; raise `height` or shorten them",
                num((bottom - top).max(0.0))
            )));
        }
        Ok(Self {
            canvas,
            paint,
            spec,
            top,
            bottom,
        })
    }

    pub(super) fn label(&mut self, x: f64, y: f64, anchor: &str, text: &str) {
        let style = TextStyle {
            size: LABEL,
            fill: self.paint.theme.muted,
            weight: 400,
            anchor,
        };
        self.canvas.text(x, y, style, text);
    }

    pub(super) fn value_text(&mut self, x: f64, y: f64, anchor: &str, fill: &str, text: &str) {
        let style = TextStyle {
            size: LABEL,
            fill,
            weight: 600,
            anchor,
        };
        self.canvas.text(x, y, style, text);
    }

    /// A label drawn over lines or points, with a rim of the ground colour so it stays readable.
    pub(super) fn over(&mut self, x: f64, y: f64, anchor: &str, fill: &str, text: &str) {
        self.over_markup(x, y, anchor, fill, &escape(text));
    }

    /// The same for text that is already markup.
    pub(super) fn over_markup(&mut self, x: f64, y: f64, anchor: &str, fill: &str, inner: &str) {
        self.canvas.raw(&format!(
            r#"<text x="{}" y="{}" font-size="{}" fill="{fill}" font-weight="600" text-anchor="{anchor}" stroke="{}" stroke-width="4" stroke-linejoin="round" paint-order="stroke">{inner}</text>"#,
            num(x),
            num(y),
            num(LABEL),
            self.paint.theme.ground
        ));
    }

    pub(super) fn finish(
        self,
        marks: Vec<Mark>,
        readback_error: f64,
        warnings: Vec<String>,
    ) -> Chart {
        let description = describe(self.spec, &marks);
        Chart {
            svg: self.canvas.finish(
                self.spec.width,
                self.spec.height,
                self.paint.theme.ground,
                &self.spec.title,
                &description,
            ),
            marks,
            warnings,
            readback_error,
            description,
        }
    }
}

pub(super) fn axis_title(axis: &super::Axis) -> String {
    match (axis.label.trim(), axis.unit.trim()) {
        ("", "") => String::new(),
        ("", unit) => unit.to_string(),
        (label, "") => label.to_string(),
        (label, unit) => format!("{label} ({unit})"),
    }
}

pub(super) fn color_of<'a>(
    spec: &ChartSpec,
    paint: &'a Paint,
    series: usize,
    category: &str,
) -> &'a str {
    let own = paint
        .series
        .get(if spec.series.len() == 1 { 0 } else { series })
        .map_or(paint.theme.ink, String::as_str);
    if spec.highlight.is_empty() {
        return own;
    }
    let named = spec
        .series
        .get(series)
        .is_some_and(|one| one.name == spec.highlight);
    if named || category == spec.highlight {
        &paint.series[0]
    } else {
        paint.theme.quiet
    }
}

/// Whether the bars go both ways from zero, so that losses get a colour of their own.
pub(super) fn both_ways(spec: &ChartSpec) -> bool {
    let has = |side: fn(&f64) -> bool| {
        spec.series
            .iter()
            .any(|one| one.values.iter().flatten().any(side))
    };
    spec.kind == Kind::Bar
        && spec.series.len() == 1
        && has(|value| *value > 0.0)
        && has(|value| *value < 0.0)
}

/// The series colour that differs most from the first one: for what stands against it.
pub(super) fn against(paint: &Paint) -> &str {
    let parts = |text: &str| {
        let color = crate::color::Rgba::parse(text).unwrap_or(crate::color::Rgba::solid(0, 0, 0));
        [color.r, color.g, color.b].map(f64::from)
    };
    let first = parts(&paint.series[0]);
    let far = |text: &String| -> f64 {
        let other = parts(text);
        (0..3).map(|at| (first[at] - other[at]).powi(2)).sum()
    };
    // The second colour is made to go with the first; the others are for when it is too close.
    match paint.series.get(1) {
        Some(second) if far(second) > 14_000.0 => second,
        _ => paint.series[1..]
            .iter()
            .max_by(|a, b| far(a).total_cmp(&far(b)))
            .map_or(paint.theme.ink, String::as_str),
    }
}

/// A filled marker. Point charts give each series its own shape, so colour is never the only cue.
pub(super) fn marker(series: usize, x: f64, y: f64, r: f64, color: &str, kind: Kind) -> String {
    let shape = if matches!(kind, Kind::Scatter | Kind::Dot) {
        series % 4
    } else if kind == Kind::Line {
        0
    } else {
        1
    };
    match shape {
        0 => format!(
            r#"<circle cx="{}" cy="{}" r="{}" fill="{color}"/>"#,
            num(x),
            num(y),
            num(r)
        ),
        1 => format!(
            r#"<rect x="{}" y="{}" width="{w}" height="{w}" fill="{color}"/>"#,
            num(x - r * 0.9),
            num(y - r * 0.9),
            w = num(r * 1.8)
        ),
        2 => format!(
            r#"<path d="M{} {}L{} {}L{} {}Z" fill="{color}"/>"#,
            num(x),
            num(y - r * 1.15),
            num(x + r * 1.1),
            num(y + r * 0.85),
            num(x - r * 1.1),
            num(y + r * 0.85)
        ),
        _ => format!(
            r#"<path d="M{} {}L{} {}L{} {}L{} {}Z" fill="{color}"/>"#,
            num(x),
            num(y - r * 1.25),
            num(x + r * 1.25),
            num(y),
            num(x),
            num(y + r * 1.25),
            num(x - r * 1.25),
            num(y)
        ),
    }
}

/// The lowest and highest value drawn, intervals included.
pub(super) fn extent(spec: &ChartSpec) -> (f64, f64) {
    let mut ends = (f64::INFINITY, f64::NEG_INFINITY);
    let mut take = |value: f64| ends = (ends.0.min(value), ends.1.max(value));
    if spec.kind == Kind::StackedBar {
        for at in 0..spec.categories.len() {
            take(
                spec.series
                    .iter()
                    .filter_map(|series| series.values.get(at).copied().flatten())
                    .sum(),
            );
        }
    } else {
        for series in &spec.series {
            for value in series
                .values
                .iter()
                .chain(&series.low)
                .chain(&series.high)
                .flatten()
            {
                take(*value);
            }
        }
    }
    for line in &spec.reference_lines {
        take(line.value);
    }
    ends
}

pub(super) fn describe(spec: &ChartSpec, marks: &[Mark]) -> String {
    let what = match spec.kind {
        Kind::Bar => "Bar chart",
        Kind::StackedBar => "Stacked bar chart",
        Kind::Line => "Line chart",
        Kind::Scatter => "Scatter plot",
        Kind::Dot => "Dot plot",
        Kind::Histogram => "Histogram",
        Kind::Heatmap => "Heatmap",
    };
    let mut text = format!("{what}.");
    let unit = &spec.y.unit;
    for (index, series) in spec.series.iter().enumerate().take(super::MAX_SERIES) {
        let own = || marks.iter().filter(|mark| mark.series == index);
        let (Some(low), Some(high)) = (
            own().min_by(|a, b| a.value.total_cmp(&b.value)),
            own().max_by(|a, b| a.value.total_cmp(&b.value)),
        ) else {
            continue;
        };
        let name = if series.name.is_empty() {
            "Values"
        } else {
            &series.name
        };
        let _ = write!(
            text,
            " {name}: {} values, from {} ({}) to {} ({}).",
            own().count(),
            with_unit(low.value, unit),
            low.label,
            with_unit(high.value, unit),
            high.label
        );
    }
    text
}

pub(super) fn interval(series: &super::Series, at: usize) -> (Option<f64>, Option<f64>) {
    (
        series.low.get(at).copied().flatten(),
        series.high.get(at).copied().flatten(),
    )
}

/// The labels that fit side by side, from the first.
pub(super) fn thin(places: &[f64], names: &[String]) -> Vec<(f64, String)> {
    let mut out: Vec<(f64, String)> = Vec::new();
    let mut free = f64::NEG_INFINITY;
    let mut order: Vec<usize> = (0..places.len()).collect();
    order.sort_by(|a, b| places[*a].total_cmp(&places[*b]));
    for index in order {
        let half = text_width(&names[index], LABEL) / 2.0;
        if places[index] - half >= free {
            free = places[index] + half + 10.0;
            out.push((places[index], names[index].clone()));
        }
    }
    out
}

/// Every second, third or later label, at the same distance from each other.
pub(super) fn thin_evenly(places: &[f64], names: &[String]) -> Vec<(f64, String)> {
    let half = |at: usize| text_width(&names[at], LABEL) / 2.0;
    let fits = |step: usize| {
        (0..places.len())
            .step_by(step)
            .skip(1)
            .all(|at| places[at] - places[at - step] >= half(at) + half(at - step) + 12.0)
    };
    let step = (1..=places.len()).find(|step| fits(*step)).unwrap_or(1);
    (0..places.len())
        .step_by(step)
        .map(|at| (places[at], names[at].clone()))
        .collect()
}

pub(super) fn dashed(canvas: &mut Canvas, a: (f64, f64), b: (f64, f64), stroke: &str) {
    canvas.raw(&format!(
        r#"<line x1="{}" y1="{}" x2="{}" y2="{}" stroke="{stroke}" stroke-width="1.25" stroke-dasharray="5 4"/>"#,
        num(a.0), num(a.1), num(b.0), num(b.1)
    ));
}

//! Charts from data: a small JSON spec in, an SVG or a self-contained interactive page out.
//!
//! The renderer owns what models often get wrong by hand: scales, tick values, label collisions,
//! gaps for missing values and honest baselines. The same spec always gives the same bytes.
//!
//! # What it refuses
//!
//! It returns an error, never a quietly altered picture, when lengths disagree, a log axis would
//! hold a value at or below zero, a bar chart is asked to start above zero, a CSV cell is not a
//! number, or there are more series than can be told apart.
//!
//! # Limits
//!
//! One x axis and one y axis; there is no dual-axis form, on purpose. At most 8 series, 60
//! categories and 2,000 points a series. Dates are read as `YYYY`, `YYYY-MM` or `YYYY-MM-DD`.

mod bands;
mod fit;
mod frame;
mod heatmap;
mod html;
mod points;
mod readback;
mod scale;
mod table;

use crate::color::{DARK, LIGHT, Rgba, Theme, contrast};
use recode_core::Coded;
use serde::{Deserialize, Serialize};

pub use table::parse_csv;

pub const MAX_SERIES: usize = 8;
pub const MAX_CATEGORIES: usize = 60;
pub const MAX_POINTS: usize = 2_000;

/// Why a chart was not drawn.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ChartError {
    #[error("the chart spec is not valid: {0}")]
    Spec(String),
    #[error("the chart data is not usable: {0}")]
    Data(String),
}

impl Coded for ChartError {
    fn code(&self) -> &'static str {
        match self {
            Self::Spec(_) => "chart_spec",
            Self::Data(_) => "chart_data",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Bars from zero; several series are grouped side by side.
    Bar,
    StackedBar,
    Line,
    Scatter,
    /// One dot per category with an optional interval: benchmark scores and estimates.
    Dot,
    /// Bins the values of one series.
    Histogram,
    /// `series` are the rows, `categories` the columns.
    Heatmap,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaleKind {
    #[default]
    Linear,
    Log,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// `y = a + b x`.
    Linear,
    /// `y = a x^b`, fitted on the logarithms of both.
    Power,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeName {
    #[default]
    Light,
    Dark,
}

impl ThemeName {
    pub fn theme(self) -> &'static Theme {
        match self {
            Self::Light => &LIGHT,
            Self::Dark => &DARK,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Axis {
    pub label: String,
    /// Shown after the axis label and in value labels, for example `ms` or `%`.
    pub unit: String,
    pub scale: ScaleKind,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Series {
    pub name: String,
    /// `null` is a missing value and is drawn as a gap, never as zero.
    pub values: Vec<Option<f64>>,
    /// Lower and upper ends of an interval, one per value.
    pub low: Vec<Option<f64>>,
    pub high: Vec<Option<f64>>,
    /// Numeric x positions, when this series has its own.
    pub x: Vec<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    /// Where the line crosses the value axis.
    pub value: f64,
    pub label: String,
}

/// A column of text beside the bars, one entry per category.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Column {
    pub name: String,
    pub values: Vec<String>,
}

/// Where to read the data from instead of writing it in the spec.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct DataSource {
    /// A CSV file, relative to the project.
    pub csv: String,
    /// The column of categories, dates or x values.
    pub x: String,
    /// Value columns. Each is a series, unless `group` is set.
    pub y: Vec<String>,
    /// A column whose values name the series; then `y` holds one column.
    pub group: String,
    pub low: String,
    pub high: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChartSpec {
    pub kind: Kind,
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub x: Axis,
    #[serde(default)]
    pub y: Axis,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub series: Vec<Series>,
    #[serde(default)]
    pub data: Option<DataSource>,
    #[serde(default)]
    pub reference_lines: Vec<Reference>,
    /// Where the numbers come from. Printed under the chart.
    #[serde(default)]
    pub source: String,
    /// What the intervals mean, sample sizes, exclusions. Printed under the chart.
    #[serde(default)]
    pub note: String,
    /// The one series or category to emphasise; the others are drawn in grey.
    #[serde(default)]
    pub highlight: String,
    #[serde(default)]
    pub theme: ThemeName,
    /// Replaces the first series colour. Refused when it is hard to see on the ground.
    #[serde(default)]
    pub accent: String,
    /// Bars side by side (`vertical`) or lying down (`horizontal`). Chosen from the label
    /// lengths when left out.
    #[serde(default)]
    pub horizontal: Option<bool>,
    #[serde(default)]
    pub bins: Option<u32>,
    /// A least-squares line through a scatter plot, computed here and written on the chart.
    #[serde(default)]
    pub fit: Option<Fit>,
    /// Up to three columns of text to the right of lying bars or dots: counts, sample sizes, the
    /// values before and after.
    #[serde(default)]
    pub columns: Vec<Column>,
    /// Rows or columns of a heatmap that start a new group, such as the first day of a weekend.
    #[serde(default)]
    pub split_before: Vec<String>,
    #[serde(default = "default_width")]
    pub width: f64,
    #[serde(default = "default_height")]
    pub height: f64,
}

fn default_width() -> f64 {
    960.0
}

fn default_height() -> f64 {
    540.0
}

/// One drawn value and where it was put.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Mark {
    pub series: usize,
    pub label: String,
    pub value: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub high: Option<f64>,
    /// The x value, when the x axis is numeric.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x_value: Option<f64>,
    pub cx: f64,
    pub cy: f64,
    /// Where the mark sits on the value axis: the value itself, or the running total of a stack.
    #[serde(skip)]
    pub at: f64,
}

/// A drawn chart and what was checked about it.
#[derive(Clone, Debug)]
pub struct Chart {
    pub svg: String,
    pub marks: Vec<Mark>,
    pub warnings: Vec<String>,
    /// The largest difference between a value and the value its drawn position stands for, as a
    /// share of the axis. Rounding coordinates to two decimals keeps it near zero.
    pub readback_error: f64,
    /// What a reader who cannot see the chart is told.
    pub description: String,
}

/// Check a spec whose data is inline. A spec with `data` must be filled in first, with
/// [`ChartSpec::fill_from_csv`].
pub fn render(spec: &ChartSpec) -> Result<Chart, ChartError> {
    let warnings = check(spec)?;
    let paint = themed(spec)?;
    let mut chart = match spec.kind {
        Kind::Heatmap => heatmap::heatmap(spec, &paint),
        Kind::Histogram => {
            let binned = table::histogram(spec)?;
            bands::bands(&binned, &paint)
        }
        Kind::Bar | Kind::StackedBar | Kind::Dot => bands::bands(spec, &paint),
        Kind::Line | Kind::Scatter => points::points(spec, &paint),
    }?;
    chart.warnings.splice(0..0, warnings);
    Ok(chart)
}

/// A self-contained page: the same drawing with hover and keyboard reading, series switches and
/// the data as a table. It loads nothing from the network.
pub fn render_html(spec: &ChartSpec) -> Result<(String, Chart), ChartError> {
    let chart = render(spec)?;
    Ok((html::page(spec, &chart), chart))
}

impl ChartSpec {
    /// Read the series from CSV text, following `data`.
    pub fn fill_from_csv(&mut self, csv: &str) -> Result<(), ChartError> {
        let Some(source) = self.data.take() else {
            return Ok(());
        };
        if !self.series.is_empty() || !self.categories.is_empty() {
            return Err(ChartError::Spec(
                "give either `data` or `series` and `categories`, not both".into(),
            ));
        }
        let numeric_x = matches!(self.kind, Kind::Scatter);
        let filled = table::from_csv(csv, &source, numeric_x)?;
        self.categories = filled.0;
        self.series = filled.1;
        Ok(())
    }
}

/// The theme a chart is drawn in, with its series colours as text the spec may replace.
struct Paint {
    theme: &'static Theme,
    series: Vec<String>,
}

fn themed(spec: &ChartSpec) -> Result<Paint, ChartError> {
    let theme = spec.theme.theme();
    let mut series: Vec<String> = theme.series.iter().map(|text| text.to_string()).collect();
    if !spec.accent.is_empty() {
        let bad = |why: &str| ChartError::Spec(format!("`accent` {} {why}", spec.accent));
        let accent = Rgba::parse(&spec.accent).ok_or_else(|| bad("is not a #rrggbb colour"))?;
        let ground = Rgba::parse(theme.ground).unwrap_or(Rgba::solid(255, 255, 255));
        let ratio = contrast(accent, ground);
        if ratio < 3.0 {
            return Err(bad(&format!(
                "has a contrast of {ratio:.2}:1 on the ground; marks need 3:1"
            )));
        }
        series[0] = accent.hex();
    }
    Ok(Paint { theme, series })
}

fn finite(value: f64) -> bool {
    value.is_finite() && value.abs() < 1e300
}

fn check(spec: &ChartSpec) -> Result<Vec<String>, ChartError> {
    let spec_error = |text: String| Err(ChartError::Spec(text));
    let data_error = |text: String| Err(ChartError::Data(text));
    let mut warnings = Vec::new();
    if spec.title.trim().is_empty() {
        return spec_error("`title` is empty; say what the chart shows".into());
    }
    if spec.data.is_some() {
        return spec_error("`data` was not read yet".into());
    }
    if !(320.0..=2400.0).contains(&spec.width) || !(240.0..=1800.0).contains(&spec.height) {
        return spec_error("`width` must be 320 to 2400 and `height` 240 to 1800".into());
    }
    if spec.series.is_empty() {
        return data_error("there are no series".into());
    }
    let limit = if spec.kind == Kind::Heatmap {
        40
    } else {
        MAX_SERIES
    };
    if spec.series.len() > limit {
        return data_error(format!(
            "{} series cannot be told apart; draw at most {limit}, or several small charts",
            spec.series.len()
        ));
    }
    if spec.series.len() > 1 && spec.series.iter().any(|series| series.name.is_empty()) {
        return data_error("every series needs a `name` when there are several".into());
    }
    let banded = matches!(
        spec.kind,
        Kind::Bar | Kind::StackedBar | Kind::Dot | Kind::Heatmap
    );
    if banded && spec.categories.is_empty() {
        return data_error("this kind needs `categories`".into());
    }
    if spec.categories.len() > MAX_CATEGORIES && spec.kind != Kind::Line {
        return data_error(format!(
            "{} categories are too many to label; show at most {MAX_CATEGORIES}",
            spec.categories.len()
        ));
    }
    if !spec.columns.is_empty() {
        let beside = matches!(spec.kind, Kind::Bar | Kind::StackedBar | Kind::Dot);
        if !beside || spec.horizontal == Some(false) || spec.columns.len() > 3 {
            return spec_error(
                "`columns` go beside lying bars or dots (`horizontal: true`), at most 3".into(),
            );
        }
        if let Some(short) = spec
            .columns
            .iter()
            .find(|column| column.values.len() != spec.categories.len())
        {
            return data_error(format!(
                "column `{}` has {} entries for {} categories",
                short.name,
                short.values.len(),
                spec.categories.len()
            ));
        }
    }
    for series in &spec.series {
        let name = &series.name;
        let count = series.values.len();
        if count == 0 || count > MAX_POINTS {
            return data_error(format!(
                "`{name}` has {count} values; 1 to {MAX_POINTS} fit"
            ));
        }
        if series.values.iter().all(Option::is_none) {
            return data_error(format!("`{name}` has no known value"));
        }
        for (what, other) in [("low", &series.low), ("high", &series.high)] {
            if !other.is_empty() && other.len() != count {
                return data_error(format!(
                    "`{name}` has {count} values and {} in `{what}`",
                    other.len()
                ));
            }
        }
        if series.low.is_empty() != series.high.is_empty() {
            return data_error(format!("`{name}` needs both `low` and `high`, or neither"));
        }
        if spec.kind != Kind::Histogram && series.x.is_empty() && count != spec.categories.len() {
            return data_error(format!(
                "`{name}` has {count} values for {} categories",
                spec.categories.len()
            ));
        }
        if !series.x.is_empty() && series.x.len() != count {
            return data_error(format!(
                "`{name}` has {count} values and {} x positions",
                series.x.len()
            ));
        }
        let all = series
            .values
            .iter()
            .chain(&series.low)
            .chain(&series.high)
            .flatten()
            .chain(&series.x);
        if all.into_iter().any(|value| !finite(*value)) {
            return data_error(format!("`{name}` holds a value that is not finite"));
        }
        for (index, value) in series.values.iter().enumerate() {
            let low = series.low.get(index).copied().flatten();
            let high = series.high.get(index).copied().flatten();
            if let (Some(value), Some(low), Some(high)) = (value, low, high)
                && !(low <= *value && *value <= high)
            {
                return data_error(format!(
                    "`{name}` value {} is {value}, outside its interval {low} to {high}",
                    index + 1
                ));
            }
        }
        let lowest = series
            .values
            .iter()
            .chain(&series.low)
            .flatten()
            .copied()
            .fold(f64::INFINITY, f64::min);
        if spec.y.scale == ScaleKind::Log && lowest <= 0.0 {
            return data_error(format!(
                "`{name}` holds {lowest}, and a log axis has no place for zero or less"
            ));
        }
        if spec.x.scale == ScaleKind::Log && series.x.iter().any(|x| *x <= 0.0) {
            return data_error(format!(
                "`{name}` has an x at or below zero on a log x axis"
            ));
        }
        if spec.kind == Kind::StackedBar && lowest < 0.0 {
            return data_error("stacked bars cannot show negative parts of a whole".into());
        }
    }
    let bars = matches!(spec.kind, Kind::Bar | Kind::StackedBar | Kind::Histogram);
    if bars && spec.y.min.is_some_and(|min| min > 0.0) {
        return spec_error(
            "bars show value by length, so their axis starts at zero; use `dot` for a zoomed axis"
                .into(),
        );
    }
    if bars && spec.y.scale == ScaleKind::Log {
        return spec_error("bar lengths mean nothing on a log axis; use `dot`".into());
    }
    if spec
        .y
        .min
        .zip(spec.y.max)
        .is_some_and(|(min, max)| min >= max)
    {
        return spec_error("`y.min` must be below `y.max`".into());
    }
    let clipped = spec
        .series
        .iter()
        .flat_map(|series| series.values.iter().chain(&series.low).chain(&series.high))
        .flatten()
        .filter(|value| {
            spec.y.min.is_some_and(|min| **value < min)
                || spec.y.max.is_some_and(|max| **value > max)
        })
        .count();
    if clipped > 0 && spec.kind != Kind::StackedBar && spec.kind != Kind::Histogram {
        return data_error(format!(
            "{clipped} values fall outside `y.min` to `y.max` and would be cut off"
        ));
    }
    if spec.fit.is_some() && spec.kind != Kind::Scatter {
        return spec_error("`fit` needs `kind` `scatter`".into());
    }
    if let Some(unknown) = spec.split_before.iter().find(|name| {
        spec.kind != Kind::Heatmap
            || !(spec.categories.contains(name) || spec.series.iter().any(|s| s.name == **name))
    }) {
        return spec_error(format!(
            "`split_before` names `{unknown}`, which is not a row or column of a heatmap"
        ));
    }
    let intervals = spec.series.iter().any(|series| !series.low.is_empty());
    if intervals && spec.note.trim().is_empty() {
        warnings.push("intervals are drawn but `note` does not say what they mean".into());
    }
    if spec.source.trim().is_empty() {
        warnings.push("`source` is empty: say where the numbers come from".into());
    }
    if spec.y.label.trim().is_empty() && spec.y.unit.trim().is_empty() {
        warnings.push("the value axis has no label or unit".into());
    }
    if !spec.highlight.is_empty()
        && !spec.categories.contains(&spec.highlight)
        && !spec.series.iter().any(|s| s.name == spec.highlight)
    {
        return spec_error(format!(
            "`highlight` names `{}`, which is neither a series nor a category",
            spec.highlight
        ));
    }
    Ok(warnings)
}

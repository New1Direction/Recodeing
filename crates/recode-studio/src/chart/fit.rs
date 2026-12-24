//! Fitted lines for scatter plots: computed from the points, never typed in by the caller.

use super::frame::{Frame, LABEL};
use super::scale::{Scale, show};
use super::{ChartError, Fit, Mark, Series};
use crate::svg::{escape, num, text_width};
use std::fmt::Write as _;

/// A least-squares line and how well it holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Line {
    kind: Fit,
    /// The value at x = 0, or at x = 1 for a power law.
    start: f64,
    slope: f64,
    /// The share of the variation it explains, on the values it was fitted to.
    r2: f64,
    count: usize,
}

/// Three figures are as many as a fit deserves.
fn short(value: f64) -> String {
    if value == 0.0 || !value.is_finite() {
        return show(value);
    }
    let places = 2 - value.abs().log10().floor() as i32;
    let scale = 10f64.powi(places);
    show((value * scale).round() / scale)
}

impl Line {
    pub(super) fn through(series: &Series, kind: Fit) -> Result<Self, ChartError> {
        let known: Vec<(f64, f64)> = series
            .x
            .iter()
            .zip(&series.values)
            .filter_map(|(x, y)| y.map(|y| (*x, y)))
            .collect();
        let bad = |why: &str| ChartError::Data(format!("`{}` has no fit: {why}", series.name));
        if kind == Fit::Power && known.iter().any(|(x, y)| *x <= 0.0 || *y <= 0.0) {
            return Err(bad("a power law needs values above zero"));
        }
        let points: Vec<(f64, f64)> = match kind {
            Fit::Linear => known,
            Fit::Power => known.iter().map(|(x, y)| (x.ln(), y.ln())).collect(),
        };
        let count = points.len() as f64;
        if points.len() < 3 {
            return Err(bad("it needs three points or more"));
        }
        let mean = |of: &dyn Fn(&(f64, f64)) -> f64| points.iter().map(of).sum::<f64>() / count;
        let (mx, my) = (mean(&|p| p.0), mean(&|p| p.1));
        let xx: f64 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
        let xy: f64 = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
        let yy: f64 = points.iter().map(|p| (p.1 - my).powi(2)).sum();
        if xx <= 0.0 || yy <= 0.0 {
            return Err(bad("the points do not vary"));
        }
        let slope = xy / xx;
        let start = my - slope * mx;
        Ok(Self {
            kind,
            start: if kind == Fit::Power {
                start.exp()
            } else {
                start
            },
            slope,
            r2: xy * xy / (xx * yy),
            count: points.len(),
        })
    }

    pub(super) fn at(&self, x: f64) -> f64 {
        match self.kind {
            Fit::Linear => self.start + self.slope * x,
            Fit::Power => self.start * x.powf(self.slope),
        }
    }

    /// The equation, and what stands behind it.
    pub(super) fn words(&self) -> (String, String) {
        let equation = match self.kind {
            Fit::Linear => format!(
                "y = {} {} {} x",
                short(self.start),
                if self.slope < 0.0 { "−" } else { "+" },
                short(self.slope.abs())
            ),
            Fit::Power => format!("y = {} × x^{}", short(self.start), short(self.slope)),
        };
        let basis = match self.kind {
            Fit::Linear => "least squares",
            Fit::Power => "least squares on logarithms",
        };
        (
            equation,
            format!("R² = {:.3}, n = {}, {basis}", self.r2, self.count),
        )
    }

    /// The line under the points, drawn no further than the data.
    pub(super) fn draw(
        &self,
        frame: &mut Frame<'_>,
        series: &Series,
        (across, up): (&Scale, &Scale),
        color: &str,
    ) {
        let ends = series
            .x
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |ends, x| {
                (ends.0.min(*x), ends.1.max(*x))
            });
        let (from, to) = (across.place(ends.0), across.place(ends.1));
        let mut path = String::new();
        // Straight on matching axes, a curve on others.
        for step in 0..=48 {
            let x = from + (to - from) * f64::from(step) / 48.0;
            let y = up.place(self.at(across.read(x)));
            if y.is_finite() {
                let _ = write!(
                    path,
                    "{}{} {}",
                    if path.is_empty() { "M" } else { "L" },
                    num(x),
                    num(y)
                );
            }
        }
        frame.canvas.raw(&format!(
            r#"<path data-fit="{}" d="{path}" fill="none" stroke="{color}" stroke-width="1.75"/>"#,
            short(self.slope)
        ));
    }

    /// The words go in a corner the points leave free: beside a rising line that is at the
    /// bottom right.
    pub(super) fn label(
        &self,
        frame: &mut Frame<'_>,
        marks: &[Mark],
        (left, right, top, base): (f64, f64, f64, f64),
        (row, name, color): (usize, &str, &str),
    ) {
        let (equation, basis) = self.words();
        let first = if name.is_empty() {
            equation
        } else {
            format!("{name}: {equation}")
        };
        let wide = text_width(&first, LABEL).max(text_width(&basis, LABEL)) + 8.0;
        let down = 44.0 * row as f64;
        let low = base - 34.0 - down;
        let high = top + 14.0 + down;
        let rising = self.slope >= 0.0;
        let corners = [
            (true, if rising { low } else { high }),
            (false, if rising { high } else { low }),
        ];
        let free = |&(at_right, y): &(bool, f64)| {
            let (from, to) = if at_right {
                (right - wide, right)
            } else {
                (left, left + wide)
            };
            !marks.iter().any(|mark| {
                (from - 6.0..to + 6.0).contains(&mark.cx) && (y - 20.0..y + 26.0).contains(&mark.cy)
            })
        };
        let (at_right, y) = corners
            .iter()
            .copied()
            .find(|corner| free(corner))
            .unwrap_or(corners[0]);
        let (x, anchor) = if at_right {
            (right - 6.0, "end")
        } else {
            (left + 6.0, "start")
        };
        // `x^0.76` is for text; on the chart the exponent stands where a reader expects it.
        let shown = match first.split_once('^') {
            Some((base, power)) => format!(
                r#"{}<tspan dy="-5" font-size="{}">{}</tspan>"#,
                escape(base),
                num(LABEL * 0.8),
                escape(power)
            ),
            None => escape(&first),
        };
        frame.over_markup(x, y, anchor, color, &shown);
        let muted = frame.paint.theme.muted;
        frame.over(x, y + 18.0, anchor, muted, &basis);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(points: impl Iterator<Item = (f64, f64)>) -> Series {
        let (x, values): (Vec<f64>, Vec<Option<f64>>) = points.map(|(x, y)| (x, Some(y))).unzip();
        Series {
            x,
            values,
            ..Series::default()
        }
    }

    #[test]
    fn a_fit_finds_the_line_the_points_were_made_from() {
        let line = series((1..9).map(|i| (f64::from(i), 4.0 - 0.5 * f64::from(i))));
        let fit = Line::through(&line, Fit::Linear).unwrap();
        assert_eq!(fit.words().0, "y = 4 − 0.5 x");
        assert!((fit.at(10.0) + 1.0).abs() < 1e-9);
        let law = series((1..9).map(|i| (f64::from(i), 3.27 * f64::from(i).powf(0.76))));
        let fit = Line::through(&law, Fit::Power).unwrap();
        assert_eq!(fit.words().0, "y = 3.27 × x^0.76");
        assert!(fit.words().1.starts_with("R² = 1.000, n = 8"));
        assert!(Line::through(&series([(1.0, 1.0), (2.0, 2.0)].into_iter()), Fit::Linear).is_err());
        let zero = series((0..5).map(|i| (f64::from(i), 1.0 + f64::from(i))));
        assert!(Line::through(&zero, Fit::Power).is_err());
        assert!(Line::through(&zero, Fit::Linear).is_ok());
    }
}

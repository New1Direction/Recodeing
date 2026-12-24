//! Scales: from values to pixels, with readable ticks.

use super::ScaleKind;

/// A value axis over `lo..=hi`, drawn from `from` to `to` pixels.
#[derive(Clone, Copy, Debug)]
pub struct Scale {
    pub lo: f64,
    pub hi: f64,
    from: f64,
    to: f64,
    log: bool,
}

impl Scale {
    pub fn new(kind: ScaleKind, lo: f64, hi: f64, from: f64, to: f64) -> Self {
        Self {
            lo,
            hi,
            from,
            to,
            log: kind == ScaleKind::Log,
        }
    }

    pub fn place(&self, value: f64) -> f64 {
        let share = if self.log {
            (value.ln() - self.lo.ln()) / (self.hi.ln() - self.lo.ln())
        } else {
            (value - self.lo) / (self.hi - self.lo)
        };
        self.from + share * (self.to - self.from)
    }

    /// The value a pixel stands for: the inverse of [`Scale::place`].
    pub fn read(&self, pixel: f64) -> f64 {
        let share = (pixel - self.from) / (self.to - self.from);
        if self.log {
            (self.lo.ln() + share * (self.hi.ln() - self.lo.ln())).exp()
        } else {
            self.lo + share * (self.hi - self.lo)
        }
    }
}

fn nice_step(span: f64, count: f64) -> f64 {
    let raw = span / count;
    let power = 10f64.powf(raw.log10().floor());
    let share = raw / power;
    let nice = [1.0, 2.0, 2.5, 5.0, 10.0]
        .into_iter()
        .find(|step| share <= *step + 1e-9)
        .unwrap_or(10.0);
    nice * power
}

/// The ends of the axis and its tick values. `zero` makes a linear axis include zero. Ends the
/// caller fixed are kept exactly.
pub fn ticks(
    kind: ScaleKind,
    (lo, hi): (f64, f64),
    fixed: (Option<f64>, Option<f64>),
    zero: bool,
    count: f64,
) -> (f64, f64, Vec<f64>) {
    if kind == ScaleKind::Log {
        return log_ticks(fixed.0.unwrap_or(lo), fixed.1.unwrap_or(hi), fixed);
    }
    let mut lo = fixed.0.unwrap_or(lo);
    let mut hi = fixed.1.unwrap_or(hi);
    if zero {
        lo = lo.min(0.0);
        hi = hi.max(0.0);
    }
    if hi - lo < f64::EPSILON * hi.abs().max(1.0) {
        let pad = if hi == 0.0 { 1.0 } else { hi.abs() * 0.1 };
        lo -= pad;
        hi += pad;
    }
    let step = nice_step(hi - lo, count);
    let first = if fixed.0.is_some() {
        (lo / step).ceil()
    } else {
        lo = (lo / step + 1e-9).floor() * step;
        (lo / step).round()
    };
    if fixed.1.is_none() {
        hi = (hi / step - 1e-9).ceil() * step;
    }
    let mut values = Vec::new();
    let mut index = first;
    while index * step <= hi + step * 1e-6 && values.len() < 40 {
        // Rounding to the step's own decimals drops binary noise such as 0.30000000000000004.
        let decimals = (-step.log10().floor()).max(0.0) as i32 + 1;
        let scale = 10f64.powi(decimals);
        let value = (index * step * scale).round() / scale;
        values.push(if value == 0.0 { 0.0 } else { value });
        index += 1.0;
    }
    (lo, hi, values)
}

/// The nearest of 1, 2 and 5 times a power of ten that is not above `value`, or not below it.
fn round_log(value: f64, up: bool) -> f64 {
    let power = 10f64.powf(value.log10().floor());
    let steps = [1.0, 2.0, 5.0, 10.0].map(|step| step * power);
    if up {
        steps
            .into_iter()
            .find(|end| *end >= value * (1.0 - 1e-9))
            .unwrap_or(10.0 * power)
    } else {
        steps
            .into_iter()
            .rev()
            .find(|end| *end <= value * (1.0 + 1e-9))
            .unwrap_or(power)
    }
}

/// The axis ends near the data, not at the next power of ten: most of a decade may be empty.
fn log_ticks(lo: f64, hi: f64, fixed: (Option<f64>, Option<f64>)) -> (f64, f64, Vec<f64>) {
    let low_end = fixed.0.unwrap_or_else(|| round_log(lo, false));
    let mut high_end = fixed.1.unwrap_or_else(|| round_log(hi, true));
    if high_end < low_end * 5.0 && fixed.1.is_none() {
        high_end = round_log(low_end * 5.0, true);
    }
    let low_power = low_end.log10().floor();
    let high_power = high_end.log10().ceil();
    let decades = high_end.log10() - low_end.log10();
    let steps: &[f64] = if decades <= 1.0 {
        &[1.0, 2.0, 5.0]
    } else if decades < 2.5 {
        &[1.0, 3.0]
    } else {
        &[1.0]
    };
    let mut values = Vec::new();
    let mut power = low_power;
    while power <= high_power {
        for step in steps {
            let value = step * 10f64.powf(power);
            if value >= low_end * (1.0 - 1e-9) && value <= high_end * (1.0 + 1e-9) {
                values.push(value);
            }
        }
        power += 1.0;
    }
    (low_end, high_end, values)
}

/// A value as a reader wants it: grouped thousands and only the decimals it has, to at most four
/// significant digits past a thousand-fold range.
pub fn show(value: f64) -> String {
    let size = value.abs();
    if size != 0.0 && !(1e-4..1e15).contains(&size) {
        return format!("{value:e}");
    }
    let decimals = if size >= 1000.0 {
        0
    } else if size >= 100.0 {
        1
    } else if size >= 1.0 {
        2
    } else {
        4
    };
    let mut text = format!("{value:.decimals$}");
    // A value with more digits than the short form shows is written in full, not rounded away.
    if text
        .parse::<f64>()
        .is_ok_and(|shown| (shown - value).abs() > size * 5e-4)
    {
        text = format!("{value}");
    }
    if text.contains('.') {
        text = text.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) if rest != "0" => ("-", rest),
        Some(rest) => ("", rest),
        None => ("", text.as_str()),
    };
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if part.is_empty() {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}.{part}")
    }
}

/// How many decimals the values of one chart need, so that `36` beside `41.5` reads `36.0`.
pub fn decimals<'a>(values: impl Iterator<Item = &'a f64>) -> usize {
    values
        .map(|value| {
            show(*value)
                .split_once('.')
                .map_or(0, |(_, part)| part.len())
        })
        .max()
        .unwrap_or(0)
}

/// [`show`] with zeros added up to `decimals`.
pub fn show_to(value: f64, decimals: usize) -> String {
    let mut text = show(value);
    let has = text.split_once('.').map_or(0, |(_, part)| part.len());
    if decimals > has && decimals <= 3 && !text.contains('e') {
        if has == 0 {
            text.push('.');
        }
        text.push_str(&"0".repeat(decimals - has));
    }
    text
}

/// A value with its unit: `%` and `x` follow directly, currency signs go first, words get a space.
pub fn with_unit(value: f64, unit: &str) -> String {
    beside_unit(show(value), unit)
}

/// A number already written out, with its unit.
pub fn beside_unit(shown: String, unit: &str) -> String {
    match unit.trim() {
        "" => shown,
        "%" | "x" | "°" => format!("{shown}{}", unit.trim()),
        "$" | "€" | "£" => match shown.strip_prefix('-') {
            Some(rest) => format!("-{}{rest}", unit.trim()),
            None => format!("{}{shown}", unit.trim()),
        },
        word => format!("{shown} {word}"),
    }
}

/// Days since 0000-03-01 for `YYYY`, `YYYY-MM` or `YYYY-MM-DD`; `None` for anything else.
pub fn date_days(text: &str) -> Option<f64> {
    let parts: Vec<&str> = text.trim().split('-').collect();
    if parts.is_empty() || parts.len() > 3 || parts[0].len() != 4 {
        return None;
    }
    let number = |at: usize, fallback: i64| match parts.get(at) {
        None => Some(fallback),
        Some(part) if part.len() == if at == 0 { 4 } else { 2 } => part.parse().ok(),
        Some(_) => None,
    };
    let (year, month, day): (i64, i64, i64) = (number(0, 0)?, number(1, 1)?, number(2, 1)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Howard Hinnant's days-from-civil.
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let of_era = shifted - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year;
    Some(days as f64)
}

/// A date as a reader wants it beside others: `Mar` or `5 Mar`, and its year.
pub fn date_label(text: &str) -> Option<(String, String)> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    date_days(text)?;
    let mut parts = text.trim().split('-');
    let year = parts.next()?.to_string();
    let Some(month) = parts.next() else {
        return Some((year, String::new()));
    };
    let month = MONTHS.get(month.parse::<usize>().ok()?.checked_sub(1)?)?;
    Some(match parts.next() {
        Some(day) => (format!("{} {month}", day.trim_start_matches('0')), year),
        None => (month.to_string(), year),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_are_round_and_cover_the_data() {
        let (lo, hi, values) = ticks(ScaleKind::Linear, (3.0, 97.0), (None, None), true, 5.0);
        assert_eq!((lo, hi), (0.0, 100.0));
        assert_eq!(values, vec![0.0, 20.0, 40.0, 60.0, 80.0, 100.0]);
        let (lo, hi, values) = ticks(ScaleKind::Linear, (0.1, 0.42), (None, None), false, 5.0);
        assert!(lo <= 0.1 && hi >= 0.42);
        assert!(values.iter().all(|v| show(*v).len() <= 4), "{values:?}");
        let (_, _, values) = ticks(ScaleKind::Linear, (5.0, 5.0), (None, None), false, 5.0);
        assert!(values.len() >= 2);
        let (lo, hi, values) = ticks(ScaleKind::Log, (3.0, 4200.0), (None, None), false, 5.0);
        assert_eq!((lo, hi), (2.0, 5000.0));
        assert_eq!(values, vec![10.0, 100.0, 1000.0]);
        let (lo, hi, values) = ticks(ScaleKind::Log, (3.0, 4.0), (None, None), false, 5.0);
        assert_eq!((lo, hi), (2.0, 10.0));
        assert_eq!(values, vec![2.0, 5.0, 10.0]);
    }

    #[test]
    fn a_fixed_axis_end_is_kept() {
        let (lo, hi, values) = ticks(
            ScaleKind::Linear,
            (62.0, 91.0),
            (Some(55.0), Some(95.0)),
            false,
            5.0,
        );
        assert_eq!((lo, hi), (55.0, 95.0));
        assert!(values.iter().all(|v| (55.0..=95.0).contains(v)));
    }

    #[test]
    fn values_are_shown_without_losing_digits() {
        assert_eq!(show(1234567.0), "1,234,567");
        assert_eq!(show(0.1 + 0.2), "0.3");
        assert_eq!(show(-42.5), "-42.5");
        assert_eq!(show(-0.0), "0");
        assert_eq!(show(1999.96), "2,000");
        assert_eq!(show(1.005), "1.005");
        assert_eq!(with_unit(12.0, "ms"), "12 ms");
        assert_eq!(decimals([36.0, 41.5, 2.0].iter()), 1);
        assert_eq!(
            (show_to(36.0, 1), show_to(41.5, 1)),
            ("36.0".into(), "41.5".into())
        );
        assert_eq!(with_unit(-3.0, "$"), "-$3");
        assert_eq!(with_unit(41.0, "%"), "41%");
    }

    #[test]
    fn dates_are_spaced_by_days() {
        let gap = |a: &str, b: &str| date_days(b).unwrap() - date_days(a).unwrap();
        assert_eq!(gap("2024-02-28", "2024-03-01"), 2.0);
        assert_eq!(gap("2023-02-28", "2023-03-01"), 1.0);
        assert_eq!(gap("2020", "2021"), 366.0);
        assert_eq!(date_days("2024-13"), None);
        assert_eq!(date_days("Q1"), None);
        let label = |text: &str| date_label(text).unwrap();
        assert_eq!(label("2024-03"), ("Mar".into(), "2024".into()));
        assert_eq!(label("2024-03-05"), ("5 Mar".into(), "2024".into()));
        assert_eq!(label("2024"), ("2024".into(), String::new()));
        assert_eq!(date_label("Mar"), None);
    }

    #[test]
    fn placing_and_reading_are_inverse() {
        for kind in [ScaleKind::Linear, ScaleKind::Log] {
            let scale = Scale::new(kind, 1.0, 1000.0, 500.0, 20.0);
            for value in [1.0, 7.5, 999.0] {
                assert!((scale.read(scale.place(value)) - value).abs() < 1e-6 * value);
            }
        }
    }
}

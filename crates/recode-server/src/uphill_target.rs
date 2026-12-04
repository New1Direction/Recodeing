//! Setting one metric's target in Uphill's baseline file (`uphill.baseline.yaml`), the edit the
//! Climb panel makes when the person types a target. Only that metric's `target:` changes; every
//! other line, comment and accepted value stays as Uphill and the person wrote it.
//!
//! The editor reads the shapes Uphill writes and its documentation shows: a category at the left
//! margin, each metric under it as `name: { baseline: …, target: … }`, or as `name:` with item
//! lines under it, where `"*": { target: … }` is the default for every item. Anything else, such
//! as a quoted value or a multi-line mapping, is refused with a message to edit the file by hand.

use recode_core::Coded;

/// The longest target the page may send, such as `120µs` or `12.5MB`.
const MAX_TARGET_CHARS: usize = 32;
/// The longest category or metric name, as Uphill's own configurations use.
const MAX_NAME_CHARS: usize = 64;
/// Relative difference under which two targets in base units count as the same number.
const SAME_NUMBER: f64 = 1e-9;

/// What a metric measures, from `report.json`'s `kind`. Checks have no target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Size,
    Time,
    Count,
}

/// A target as it goes in the file, such as `150kB`, and the same number in base units (bytes,
/// nanoseconds or a count), as `report.json` gives it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Target {
    pub(crate) text: String,
    pub(crate) base: f64,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub(crate) enum TargetError {
    #[error("{0:?} is not a category or metric name: letters, digits, `-` and `_`, at most 64")]
    Name(String),
    #[error("{0:?} is not a target: a number above zero and a unit, such as 150kB, 1.5ms or 40")]
    Value(String),
    #[error("{value:?} is not a {kind} target: use {units}")]
    Unit {
        value: String,
        kind: &'static str,
        units: &'static str,
    },
    #[error(
        "the target in the baseline file is no longer the one the last report showed; run Uphill again, then set it"
    )]
    Changed,
    #[error(
        "the baseline file has {0} in a form this editor does not change; edit uphill.baseline.yaml by hand"
    )]
    Unsupported(String),
}

impl Coded for TargetError {
    fn code(&self) -> &'static str {
        match self {
            Self::Name(_) => "uphill_target_name",
            Self::Value(_) => "uphill_target_value",
            Self::Unit { .. } => "uphill_target_unit",
            Self::Changed => "uphill_target_changed",
            Self::Unsupported(_) => "uphill_target_unsupported",
        }
    }
}

// ---- values --------------------------------------------------------------------------------

/// Each unit Uphill reads, with its kind and its size in base units. Sizes are decimal.
const UNITS: [(&str, Kind, f64); 9] = [
    ("B", Kind::Size, 1.0),
    ("kB", Kind::Size, 1e3),
    ("MB", Kind::Size, 1e6),
    ("GB", Kind::Size, 1e9),
    ("ns", Kind::Time, 1.0),
    ("µs", Kind::Time, 1e3),
    ("ms", Kind::Time, 1e6),
    ("s", Kind::Time, 1e9),
    // `us` is how people type µs; it is written back as `µs`.
    ("us", Kind::Time, 1e3),
];

/// Splits `150kB` into its number and unit, the number in plain decimal digits.
fn split_quantity(text: &str) -> Option<(&str, &str)> {
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(end);
    let mut parts = number.split('.');
    let whole = parts.next()?;
    let fraction = parts.next();
    let digits_ok = !whole.is_empty()
        && whole.len() <= 12
        && fraction.is_none_or(|f| !f.is_empty() && f.len() <= 6)
        && parts.next().is_none();
    digits_ok.then_some((number, unit))
}

/// A value from the baseline file, such as `968741B` or `1.5ms`, in base units with its kind.
/// `None` for anything that is not a size, time or count, such as `pass`.
pub(crate) fn quantity(text: &str) -> Option<(f64, Kind)> {
    let (number, unit) = split_quantity(text.trim())?;
    let value: f64 = number.parse().ok()?;
    if unit.is_empty() {
        return Some((value, Kind::Count));
    }
    let (_, kind, scale) = UNITS.iter().find(|(name, _, _)| *name == unit)?;
    Some((value * scale, *kind))
}

/// The target the person typed, checked against the metric's kind and written the way Uphill
/// writes it: no space, `µs` for microseconds.
pub(crate) fn parse_target(input: &str, kind: Kind) -> Result<Target, TargetError> {
    let compact: String = input.trim().chars().filter(|c| *c != ' ').collect();
    let refuse = || TargetError::Value(input.chars().take(MAX_TARGET_CHARS).collect());
    if compact.is_empty() || compact.chars().count() > MAX_TARGET_CHARS {
        return Err(refuse());
    }
    let (number, unit) = split_quantity(&compact).ok_or_else(refuse)?;
    let (base, found) = quantity(&compact).ok_or_else(refuse)?;
    if base <= 0.0 || !base.is_finite() {
        return Err(refuse());
    }
    if found != kind {
        let (name, units) = match kind {
            Kind::Size => ("size", "B, kB, MB or GB"),
            Kind::Time => ("time", "ns, µs, ms or s"),
            Kind::Count => ("count", "a plain number, with no unit"),
        };
        return Err(TargetError::Unit {
            value: compact,
            kind: name,
            units,
        });
    }
    let unit = if unit == "us" { "µs" } else { unit };
    Ok(Target {
        text: format!("{number}{unit}"),
        base,
    })
}

pub(crate) fn check_name(name: &str) -> Result<(), TargetError> {
    let ok = !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric());
    if ok {
        Ok(())
    } else {
        Err(TargetError::Name(
            name.chars().take(MAX_NAME_CHARS).collect(),
        ))
    }
}

// ---- lines ---------------------------------------------------------------------------------

/// One `key: value` line of the file. Blank and comment lines are not entries.
struct Entry<'a> {
    index: usize,
    indent: usize,
    key: &'a str,
    /// The text after `key:`, trimmed, with any comment.
    value: &'a str,
}

fn entry(index: usize, line: &str) -> Result<Option<Entry<'_>>, TargetError> {
    let body = line.trim_start_matches(' ');
    if body.trim().is_empty() || body.starts_with('#') {
        return Ok(None);
    }
    if body.starts_with('\t') {
        return Err(TargetError::Unsupported(format!(
            "a tab on line {}",
            index + 1
        )));
    }
    let indent = line.len() - body.len();
    let (key, rest) = if let Some(quote @ ('"' | '\'')) = body.chars().next() {
        let close = body[1..].find(quote).ok_or_else(|| {
            TargetError::Unsupported(format!("a quoted key on line {}", index + 1))
        })?;
        (&body[1..=close], &body[close + 2..])
    } else {
        let colon = body
            .match_indices(':')
            .map(|(at, _)| at)
            .find(|&at| body[at + 1..].is_empty() || body[at + 1..].starts_with(' '))
            .ok_or_else(|| TargetError::Unsupported(format!("line {}", index + 1)))?;
        (&body[..colon], &body[colon..])
    };
    let value = rest
        .strip_prefix(':')
        .ok_or_else(|| TargetError::Unsupported(format!("line {}", index + 1)))?;
    Ok(Some(Entry {
        index,
        indent,
        key: key.trim(),
        value: value.trim(),
    }))
}

/// A one-line mapping such as `{ baseline: 968741B, target: 150kB }`, as pairs, and the comment
/// after it, if any. `None` when the value is not such a mapping or holds quotes or nesting.
fn flow_pairs(value: &str) -> Option<(Vec<(String, String)>, &str)> {
    let inner_start = value.strip_prefix('{')?;
    let close = inner_start.find('}')?;
    let inner = &inner_start[..close];
    let after = inner_start[close + 1..].trim();
    if !(after.is_empty() || after.starts_with('#'))
        || inner.contains(['"', '\'', '{', '[', '#', '\n'])
    {
        return None;
    }
    let mut pairs = Vec::new();
    for part in inner.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (key, val) = part.split_once(':')?;
        let (key, val) = (key.trim(), val.trim());
        if key.is_empty() || val.is_empty() {
            return None;
        }
        pairs.push((key.to_string(), val.to_string()));
    }
    Some((pairs, after))
}

fn render_flow(pairs: &[(String, String)], comment: &str) -> String {
    let body = pairs
        .iter()
        .map(|(key, value)| format!("{key}: {value}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mapping = if body.is_empty() {
        "{}".to_string()
    } else {
        format!("{{ {body} }}")
    };
    if comment.is_empty() {
        mapping
    } else {
        format!("{mapping} {comment}")
    }
}

/// The current target in a one-line mapping, and the line with `target` set to `new`.
fn edit_flow(
    line: &str,
    entry: &Entry<'_>,
    new: &str,
) -> Result<(Option<String>, String), TargetError> {
    let (mut pairs, comment) = flow_pairs(entry.value)
        .ok_or_else(|| TargetError::Unsupported(format!("line {}", entry.index + 1)))?;
    let current = pairs
        .iter()
        .find(|(key, _)| key == "target")
        .map(|(_, value)| value.clone());
    match pairs.iter_mut().find(|(key, _)| key == "target") {
        Some(pair) => pair.1 = new.to_string(),
        None => pairs.push(("target".to_string(), new.to_string())),
    }
    let colon = line.len() - line.trim_start().len() + key_width(line.trim_start());
    let head = &line[..colon];
    Ok((current, format!("{head}: {}", render_flow(&pairs, comment))))
}

/// The width of the key at the start of `body`, quotes included, up to its colon.
fn key_width(body: &str) -> usize {
    match body.chars().next() {
        Some(quote @ ('"' | '\'')) => body[1..].find(quote).map_or(0, |close| close + 2),
        _ => body
            .match_indices(':')
            .map(|(at, _)| at)
            .find(|&at| body[at + 1..].is_empty() || body[at + 1..].starts_with(' '))
            .unwrap_or(0),
    }
}

/// The entries of the block under the line at `start` with indent `indent`: every later line
/// until the first entry at that indent or less.
fn block_end(entries: &[Entry<'_>], start: usize, indent: usize) -> usize {
    entries[start + 1..]
        .iter()
        .position(|e| e.indent <= indent)
        .map_or(entries.len(), |offset| start + 1 + offset)
}

// ---- the edit ------------------------------------------------------------------------------

/// Where the metric's default target lives, or where it would go.
enum Place {
    /// `metric: { … }` on line `line`.
    MetricFlow(usize),
    /// `target: …` on its own line under the metric.
    TargetLine(usize),
    /// `"*": { … }` on line `line` under the metric.
    StarFlow(usize),
    /// A new `"*": { target: … }` line at `at`, with `indent`.
    NewStar { at: usize, indent: usize },
    /// A new `metric: { target: … }` line at `at`, with `indent`.
    NewMetric { at: usize, indent: usize },
    /// A new category with the metric at the end of the file.
    NewCategory,
}

fn locate(lines: &[&str], category: &str, metric: &str) -> Result<Place, TargetError> {
    let mut entries = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if let Some(found) = entry(index, line)? {
            entries.push(found);
        }
    }
    let Some(cat) = entries
        .iter()
        .position(|e| e.indent == 0 && e.key == category)
    else {
        return Ok(Place::NewCategory);
    };
    if !entries[cat].value.is_empty() && !entries[cat].value.starts_with('#') {
        return Err(TargetError::Unsupported(format!(
            "the category {category:?}"
        )));
    }
    let cat_end = block_end(&entries, cat, 0);
    let metric_indent = entries
        .get(cat + 1)
        .filter(|_| cat + 1 < cat_end)
        .map_or(2, |e| e.indent);
    let Some(found) = (cat + 1..cat_end)
        .find(|&i| entries[i].indent == metric_indent && entries[i].key == metric)
    else {
        let last = entries[cat_end - 1].index;
        return Ok(Place::NewMetric {
            at: last + 1,
            indent: metric_indent,
        });
    };
    let line_entry = &entries[found];
    if line_entry.value.starts_with('{') {
        return Ok(Place::MetricFlow(line_entry.index));
    }
    if !line_entry.value.is_empty() && !line_entry.value.starts_with('#') {
        return Err(TargetError::Unsupported(format!("the metric {metric:?}")));
    }
    let end = block_end(&entries, found, line_entry.indent);
    let child_indent = entries
        .get(found + 1)
        .filter(|_| found + 1 < end)
        .map_or(line_entry.indent + 2, |e| e.indent);
    let children = || (found + 1..end).filter(|&i| entries[i].indent == child_indent);
    if let Some(i) = children().find(|&i| entries[i].key == "target") {
        return Ok(Place::TargetLine(entries[i].index));
    }
    if let Some(i) = children().find(|&i| entries[i].key == "*") {
        return if entries[i].value.starts_with('{') {
            Ok(Place::StarFlow(entries[i].index))
        } else {
            Err(TargetError::Unsupported(format!(
                "the \"*\" line of {metric:?}"
            )))
        };
    }
    Ok(Place::NewStar {
        at: line_entry.index + 1,
        indent: child_indent,
    })
}

/// Sets `metric`'s default target in `category` to `target`. `expected` is the default target the
/// person saw, in base units (`report.json`'s `default`), or `None` when it showed none; a file
/// that no longer has that target is refused, so a save never undoes an edit made meanwhile.
pub(crate) fn set_target(
    text: &str,
    category: &str,
    metric: &str,
    target: &Target,
    expected: Option<f64>,
) -> Result<String, TargetError> {
    check_name(category)?;
    check_name(metric)?;
    if text.contains('\r') {
        return Err(TargetError::Unsupported("Windows line endings".to_string()));
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = lines.iter().map(|line| (*line).to_string()).collect();
    let new = target.text.as_str();
    let current = match locate(&lines, category, metric)? {
        Place::MetricFlow(at) | Place::StarFlow(at) => {
            let found = entry(at, lines[at])?
                .ok_or_else(|| TargetError::Unsupported(format!("line {}", at + 1)))?;
            let (current, line) = edit_flow(lines[at], &found, new)?;
            out[at] = line;
            current
        }
        Place::TargetLine(at) => {
            let found = entry(at, lines[at])?
                .ok_or_else(|| TargetError::Unsupported(format!("line {}", at + 1)))?;
            let (value, comment) = match found.value.split_once(" #") {
                Some((value, comment)) => (value.trim(), format!(" #{comment}")),
                None => (found.value, String::new()),
            };
            out[at] = format!("{}target: {new}{comment}", " ".repeat(found.indent));
            Some(value.to_string())
        }
        Place::NewStar { at, indent } => {
            out.insert(
                at,
                format!("{}\"*\": {{ target: {new} }}", " ".repeat(indent)),
            );
            None
        }
        Place::NewMetric { at, indent } => {
            out.insert(
                at,
                format!("{}{metric}: {{ target: {new} }}", " ".repeat(indent)),
            );
            None
        }
        Place::NewCategory => {
            while out.last().is_some_and(|line| line.trim().is_empty()) {
                out.pop();
            }
            if !out.is_empty() {
                out.push(String::new());
            }
            out.push(format!("{category}:"));
            out.push(format!("  {metric}: {{ target: {new} }}"));
            out.push(String::new());
            None
        }
    };
    if !same_target(current.as_deref(), expected) {
        return Err(TargetError::Changed);
    }
    Ok(out.join("\n"))
}

fn same_target(current: Option<&str>, expected: Option<f64>) -> bool {
    match (current.and_then(quantity), expected) {
        (None, None) => current.is_none(),
        (Some((now, _)), Some(seen)) => {
            (now - seen).abs() <= SAME_NUMBER * now.abs().max(seen.abs()).max(1.0)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape `uphill --update` writes, as in this repository.
    const BASELINE: &str = "\
# Each measurement's `baseline` and its `target`.

footprint:
  first-load: { baseline: 968741B, target: 150kB }
  page-file:
    \"*\": { target: 20kB }
    dashboard.js: { baseline: 106983B }
  dependencies: { baseline: 261 }

speed:
  cli-start: { target: 1.5ms } # spawn floor 0.9 ms
  request-time:
    target: 15µs
";

    fn size(text: &str) -> Target {
        parse_target(text, Kind::Size).unwrap()
    }

    #[test]
    fn reads_the_units_uphill_writes() {
        assert_eq!(quantity("968741B"), Some((968_741.0, Kind::Size)));
        assert_eq!(quantity("150kB"), Some((150_000.0, Kind::Size)));
        assert_eq!(quantity("1.5ms"), Some((1_500_000.0, Kind::Time)));
        assert_eq!(quantity("15µs"), Some((15_000.0, Kind::Time)));
        assert_eq!(quantity("261"), Some((261.0, Kind::Count)));
        assert_eq!(quantity("pass"), None);
        assert_eq!(quantity("1.2.3ms"), None);
    }

    #[test]
    fn a_typed_target_is_checked_and_written_as_uphill_writes_it() {
        assert_eq!(
            size(" 120 kB "),
            Target {
                text: "120kB".into(),
                base: 120_000.0
            }
        );
        assert_eq!(parse_target("40us", Kind::Time).unwrap().text, "40µs");
        assert_eq!(parse_target("12", Kind::Count).unwrap().base, 12.0);
        for bad in [
            "",
            "0kB",
            "kB",
            "1e3B",
            "-5kB",
            "5 KB",
            "5kB; rm",
            "99999999999999kB",
        ] {
            assert_eq!(
                parse_target(bad, Kind::Size).unwrap_err().code(),
                "uphill_target_value",
                "{bad:?}"
            );
        }
        assert_eq!(
            parse_target("5ms", Kind::Size).unwrap_err().code(),
            "uphill_target_unit"
        );
        assert_eq!(
            parse_target("5", Kind::Time).unwrap_err().code(),
            "uphill_target_unit"
        );
    }

    #[test]
    fn replaces_a_target_on_the_metric_line_and_keeps_everything_else() {
        let out = set_target(
            BASELINE,
            "footprint",
            "first-load",
            &size("120kB"),
            Some(150_000.0),
        )
        .unwrap();
        assert_eq!(
            out,
            BASELINE.replace(
                "first-load: { baseline: 968741B, target: 150kB }",
                "first-load: { baseline: 968741B, target: 120kB }"
            )
        );
    }

    #[test]
    fn replaces_the_star_default_and_a_target_line() {
        let out = set_target(
            BASELINE,
            "footprint",
            "page-file",
            &size("15kB"),
            Some(20_000.0),
        )
        .unwrap();
        assert!(
            out.contains("    \"*\": { target: 15kB }\n    dashboard.js: { baseline: 106983B }")
        );
        let time = parse_target("12µs", Kind::Time).unwrap();
        let out = set_target(BASELINE, "speed", "request-time", &time, Some(15_000.0)).unwrap();
        assert!(out.contains("  request-time:\n    target: 12µs\n"));
        let time = parse_target("1ms", Kind::Time).unwrap();
        let out = set_target(BASELINE, "speed", "cli-start", &time, Some(1_500_000.0)).unwrap();
        assert!(out.contains("  cli-start: { target: 1ms } # spawn floor 0.9 ms\n"));
    }

    #[test]
    fn adds_a_target_where_there_was_none() {
        let count = parse_target("200", Kind::Count).unwrap();
        let out = set_target(BASELINE, "footprint", "dependencies", &count, None).unwrap();
        assert!(out.contains("  dependencies: { baseline: 261, target: 200 }\n"));
        let out = set_target(BASELINE, "footprint", "binary-size", &size("20MB"), None).unwrap();
        assert!(out.contains(
            "  dependencies: { baseline: 261 }\n  binary-size: { target: 20MB }\n\nspeed:"
        ));
        let out = set_target(BASELINE, "memory", "peak", &size("80MB"), None).unwrap();
        assert!(out.ends_with("    target: 15µs\n\nmemory:\n  peak: { target: 80MB }\n"));
        let out = set_target("", "memory", "peak", &size("80MB"), None).unwrap();
        assert_eq!(out, "memory:\n  peak: { target: 80MB }\n");
        let items = "footprint:\n  page-file:\n    a.js: { baseline: 10B }\n";
        let out = set_target(items, "footprint", "page-file", &size("1kB"), None).unwrap();
        assert_eq!(
            out,
            "footprint:\n  page-file:\n    \"*\": { target: 1kB }\n    a.js: { baseline: 10B }\n"
        );
    }

    #[test]
    fn refuses_when_the_file_no_longer_has_the_target_the_person_saw() {
        for expected in [Some(100_000.0), None] {
            assert_eq!(
                set_target(BASELINE, "footprint", "first-load", &size("1kB"), expected),
                Err(TargetError::Changed)
            );
        }
        assert_eq!(
            set_target(
                BASELINE,
                "footprint",
                "binary-size",
                &size("1MB"),
                Some(20e6)
            ),
            Err(TargetError::Changed)
        );
    }

    #[test]
    fn refuses_names_and_shapes_it_does_not_edit() {
        assert_eq!(
            set_target(BASELINE, "foot print", "x", &size("1kB"), None)
                .unwrap_err()
                .code(),
            "uphill_target_name"
        );
        assert_eq!(
            set_target(BASELINE, "footprint", "a:b", &size("1kB"), None)
                .unwrap_err()
                .code(),
            "uphill_target_name"
        );
        for text in [
            "footprint:\n  first-load: { target: \"150kB\" }\n",
            "footprint:\n  first-load: 150kB\n",
            "footprint:\n  first-load:\n    \"*\":\n      target: 1kB\n",
            "footprint: {}\n",
            "footprint:\r\n  first-load: {}\r\n",
        ] {
            assert_eq!(
                set_target(text, "footprint", "first-load", &size("1kB"), None)
                    .unwrap_err()
                    .code(),
                "uphill_target_unsupported",
                "{text:?}"
            );
        }
    }
}
